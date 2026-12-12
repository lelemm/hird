// Harness maintenance on the user's click (P633, *Proposed*; docs/04-providers.md,
// docs/07-ui.md "Providers (per target)", docs/threat-model.md).
//
// `providerInstance/maintain` runs one of the harness's own commands — sign in, update, restart
// its daemon — that the instance's adapter names, with arguments HIRD builds. It is reached only
// through a client request carrying an operation id (the caller wraps it in the operation log,
// so a repeated id returns the first outcome and never runs the command again). Nothing here
// runs by itself, on a timer, from a schedule or from an agent: the agent mesh has no tool for
// it. An update or a restart runs only with `confirmed`, after the client has shown what it
// would interrupt. HIRD never installs a harness.

import { spawn, type ChildProcess } from "node:child_process";
import type {
  Capability,
  InterruptedTurn,
  MaintenanceAction,
  MaintenanceStep,
  ProviderInstanceMaintainParams,
  ProviderInstanceMaintainResult,
} from "../protocol/generated/index.js";
import { NOTIFICATIONS } from "../protocol/generated/index.js";
import { RpcError } from "../protocol/rpc.js";
import { readSignIn, stepOf, tail, type MaintenanceCommand } from "../providers/maintenance.js";
import type { ProviderRegistry } from "../providers/registry.js";

const CAPABILITY: Record<string, Capability> = {
  signIn: "harnessSignIn",
  update: "harnessUpdate",
  restartDaemon: "harnessDaemonRestart",
};

/** How long a sign-in may take to print its address before it counts as failed. */
const SIGN_IN_ADDRESS_MS = 60_000;
/** After the address, how long to wait for the one-time code a device sign-in prints with it. */
const SIGN_IN_CODE_GRACE_MS = 3_000;
const OUTPUT_LIMIT = 256 * 1024;

interface SignInRun {
  child: ChildProcess;
  started: ProviderInstanceMaintainResult;
}

export interface MaintenanceDeps {
  registry: ProviderRegistry;
  /** The turns a restart of this instance's daemon would interrupt (HIRD's and those in use elsewhere). */
  interrupts(instance: string): InterruptedTurn[];
  broadcast(method: string, params: unknown): void;
  /** After a command: read the instance again (sign-in state, versions, the daemon). */
  reprobe(instance: string): Promise<void>;
  log(line: string): void;
}

export class HarnessMaintenance {
  private readonly signIns = new Map<string, SignInRun>();
  private readonly running = new Set<string>();
  /** Sign-ins whose address is not printed yet, per instance: a second request shares the first. */
  private readonly starting = new Map<string, Promise<ProviderInstanceMaintainResult>>();
  /** Every sign-in process, until it exits. */
  private readonly signInChildren = new Set<ChildProcess>();
  /** The last plan shown for confirmation, per instance and action: what a confirmation covers. */
  private readonly offered = new Map<string, Set<string>>();
  private disposed = false;

  constructor(private readonly deps: MaintenanceDeps) {}

  async maintain(p: ProviderInstanceMaintainParams): Promise<ProviderInstanceMaintainResult> {
    const instance = this.deps.registry.require(String(p.instance));
    const action = String(p.action) as MaintenanceAction;
    const capability = CAPABILITY[action];
    if (!capability || !(instance.descriptor.capabilities ?? []).includes(capability)) {
      throw new RpcError("capability_missing", `${instance.descriptor.displayName} offers no ${action} from HIRD`);
    }
    const steps = (await instance.provider?.maintenanceCommand?.(action)) ?? null;
    if (!steps) throw new RpcError("capability_missing", `${instance.descriptor.displayName} has no command for ${action} here`);
    if (steps.length === 0) throw new RpcError("capability_missing", `${instance.descriptor.displayName} is already current: there is nothing to update`);
    const id = instance.config.id;
    if (action === "signIn") return this.signIn(id, steps[0]!);
    const plan = steps.map(stepOf);
    const display = steps.map((c) => c.display).join(", then ");
    const key = `${id}\u0000${action}`;
    const interrupting = action === "restartDaemon" || steps.some((c) => c.interruptsWork === true);
    // Nothing runs until the user has seen it. A confirmed request runs only what was shown:
    // a step that was not in the last plan offered (the versions changed since) asks again.
    const offered = this.offered.get(key);
    const seen = p.confirmed === true && offered !== undefined && plan.every((s) => offered.has(`${s.part}\u0000${s.command}`));
    if (!seen) {
      this.offered.set(key, new Set(plan.map((s) => `${s.part}\u0000${s.command}`)));
      return { outcome: "needsConfirmation", command: display, interrupts: interrupting ? this.deps.interrupts(id) : [], steps: plan, acceptsCode: false };
    }
    if (this.running.has(id) || this.signIns.has(id)) {
      throw new RpcError("limit_exceeded", `a maintenance command is already running for ${instance.descriptor.displayName}`);
    }
    this.offered.delete(key);
    this.running.add(id);
    try {
      // One step after the other; one that did not finish well stops the rest (never re-sent).
      const done: MaintenanceStep[] = [];
      let last: ProviderInstanceMaintainResult | null = null;
      for (const command of steps) {
        if (last && last.outcome !== "done") {
          done.push({ ...stepOf(command), outcome: "notStarted", reason: "the step before it did not finish" });
          continue;
        }
        this.deps.log(`maintenance: running \`${command.display}\` for ${id} on the user's request`);
        last = await this.runToEnd(command);
        done.push({ ...stepOf(command), outcome: last.outcome, ...(last.reason ? { reason: last.reason } : {}), ...(last.output ? { output: last.output } : {}) });
      }
      // An updater may have moved the harness (a launcher repointed): the adapter finds it again
      // before the probe below reads it.
      if (done.some((s) => s.outcome === "done")) instance.provider?.maintenanceDone?.();
      return { ...last!, command: display, steps: done };
    } finally {
      this.running.delete(id);
      await this.deps.reprobe(id).catch((e: unknown) => this.deps.log(`maintenance: re-probe of ${id} failed: ${(e as Error).message}`));
    }
  }

  /**
   * The code the sign-in page showed, for the sign-in running on this instance. Never logged.
   * Answers once the code is written to the harness's input; an input it closed in the meantime
   * is a failed delivery, never a crash of `hirdd`.
   */
  async signInCode(instanceId: string, code: unknown): Promise<void> {
    const run = this.signIns.get(instanceId);
    const stdin = run?.child.stdin;
    if (!run || !run.started.acceptsCode || !stdin?.writable) {
      throw new RpcError("request_not_pending", "no sign-in is waiting for a code on this instance");
    }
    const text = typeof code === "string" ? code.trim() : "";
    if (!text || /[\r\n]/.test(text) || text.length > 4096) throw new RpcError("invalid_params", "the code is empty or not one line");
    await new Promise<void>((resolve, reject) => {
      stdin.write(`${text}\n`, (e) => (e
        ? reject(new RpcError("request_not_pending", "the sign-in stopped reading its input; the code was not delivered"))
        : resolve()));
    });
  }

  async dispose(): Promise<void> {
    this.disposed = true;
    // Every sign-in child, those still starting included: none outlives this daemon.
    for (const child of this.signInChildren) child.kill();
    this.signInChildren.clear();
    this.signIns.clear();
    this.starting.clear();
  }

  private runToEnd(command: MaintenanceCommand): Promise<ProviderInstanceMaintainResult> {
    return new Promise((resolve) => {
      let output = "";
      let timedOut = false;
      let child: ChildProcess;
      try {
        child = spawn(command.file, command.args, { env: command.env, stdio: ["ignore", "pipe", "pipe"], windowsHide: true });
      } catch (e) {
        resolve({ outcome: "failed", command: command.display, reason: `could not run it: ${(e as Error).message}`, acceptsCode: false });
        return;
      }
      const collect = (b: Buffer) => { if (output.length < OUTPUT_LIMIT) output += b.toString("utf8"); };
      child.stdout?.on("data", collect);
      child.stderr?.on("data", collect);
      const timer = setTimeout(() => { timedOut = true; child.kill(); }, command.timeoutMs);
      child.on("error", (e) => {
        clearTimeout(timer);
        resolve({ outcome: "failed", command: command.display, reason: `could not run it: ${e.message}`, acceptsCode: false });
      });
      child.on("close", (code, signal) => {
        clearTimeout(timer);
        const out = tail(output) || undefined;
        if (timedOut || (code === null && signal)) {
          // Cut off: it may have done its work, or part of it. Shown, never re-sent (invariant 10).
          resolve({ outcome: "uncertain", command: command.display, reason: timedOut ? `it did not finish within ${Math.round(command.timeoutMs / 1000)} s and was stopped` : `it was stopped (${signal})`, ...(out ? { output: out } : {}), acceptsCode: false });
        } else if (code === 0) {
          resolve({ outcome: "done", command: command.display, ...(out ? { output: out } : {}), acceptsCode: false });
        } else {
          resolve({ outcome: "failed", command: command.display, reason: `it exited with code ${String(code)}`, ...(out ? { output: out } : {}), acceptsCode: false });
        }
      });
    });
  }

  /**
   * Starts the harness's sign-in and answers once it has printed its address (and, for a device
   * sign-in, the one-time code). The sign-in goes on until the user finishes it in the browser;
   * when it ends, `providerInstance/maintenance` says so and the instance is read again. A second
   * click while one is waiting returns the same address: one sign-in per instance.
   */
  private signIn(id: string, command: MaintenanceCommand): Promise<ProviderInstanceMaintainResult> {
    const waiting = this.signIns.get(id);
    if (waiting) return Promise.resolve(waiting.started);
    // A sign-in still starting (its address not printed yet) is reserved: a second request
    // shares it instead of starting another process.
    const pending = this.starting.get(id);
    if (pending) return pending;
    if (this.running.has(id)) throw new RpcError("limit_exceeded", "a maintenance command is already running for this instance");
    const start = this.startSignIn(id, command);
    this.starting.set(id, start);
    const release = () => { if (this.starting.get(id) === start) this.starting.delete(id); };
    start.then(release, release);
    return start;
  }

  private startSignIn(id: string, command: MaintenanceCommand): Promise<ProviderInstanceMaintainResult> {
    const acceptsCode = command.signIn?.acceptsCode ?? false;
    return new Promise((resolve) => {
      let output = "";
      let answered = false;
      let child: ChildProcess;
      const answer = (r: ProviderInstanceMaintainResult) => {
        if (answered) return;
        answered = true;
        clearTimeout(addressTimer);
        clearTimeout(codeTimer);
        resolve(r);
      };
      let codeTimer: NodeJS.Timeout | undefined;
      const addressTimer = setTimeout(() => {
        child.kill();
        answer({ outcome: "failed", command: command.display, reason: "it printed no sign-in address", ...(tail(output) ? { output: tail(output) } : {}), acceptsCode: false });
      }, SIGN_IN_ADDRESS_MS);
      try {
        child = spawn(command.file, command.args, { env: command.env, stdio: [acceptsCode ? "pipe" : "ignore", "pipe", "pipe"], windowsHide: true });
      } catch (e) {
        clearTimeout(addressTimer);
        resolve({ outcome: "failed", command: command.display, reason: `could not run it: ${(e as Error).message}`, acceptsCode: false });
        return;
      }
      this.signInChildren.add(child);
      // The harness may close its input (it finished, or stopped reading): an error there is
      // reported when a code is sent, never left to end the daemon.
      child.stdin?.on("error", (e) => this.deps.log(`maintenance: sign-in input for ${id}: ${e.message}`));
      const started = (url: string, userCode: string | null): ProviderInstanceMaintainResult => ({
        outcome: "signInStarted", command: command.display, url, ...(userCode ? { userCode } : {}), acceptsCode,
      });
      const look = () => {
        const { url, userCode } = readSignIn(output, command.signIn?.userCode);
        if (!url || answered) return;
        const run = { child, started: started(url, userCode) };
        if (!command.signIn?.userCode || userCode) {
          this.signIns.set(id, run);
          answer(run.started);
        } else if (!codeTimer) {
          codeTimer = setTimeout(() => {
            const r = { child, started: started(url, readSignIn(output, command.signIn?.userCode).userCode) };
            this.signIns.set(id, r);
            answer(r.started);
          }, SIGN_IN_CODE_GRACE_MS);
        }
      };
      const collect = (b: Buffer) => {
        if (output.length < OUTPUT_LIMIT) output += b.toString("utf8");
        look();
      };
      child.stdout?.on("data", collect);
      child.stderr?.on("data", collect);
      const overall = setTimeout(() => child.kill(), command.timeoutMs);
      child.on("error", (e) => {
        clearTimeout(overall);
        answer({ outcome: "failed", command: command.display, reason: `could not run it: ${e.message}`, acceptsCode: false });
      });
      child.on("close", (code, signal) => {
        clearTimeout(overall);
        this.signInChildren.delete(child);
        const wasWaiting = this.signIns.get(id)?.child === child;
        if (wasWaiting) this.signIns.delete(id);
        const out = tail(output) || undefined;
        if (!answered) {
          answer(code === 0
            ? { outcome: "done", command: command.display, ...(out ? { output: out } : {}), acceptsCode: false }
            : { outcome: "failed", command: command.display, reason: `it exited with code ${String(code ?? signal)}`, ...(out ? { output: out } : {}), acceptsCode: false });
        } else if (wasWaiting && !this.disposed) {
          this.deps.broadcast(NOTIFICATIONS.PROVIDER_INSTANCE_MAINTENANCE, {
            instance: id, action: "signIn", outcome: code === 0 ? "done" : "failed",
            ...(code === 0 ? {} : { reason: code === null ? "the sign-in was not finished in time" : `it exited with code ${String(code)}` }),
          });
        }
        if (!this.disposed) void this.deps.reprobe(id).catch((e: unknown) => this.deps.log(`maintenance: re-probe of ${id} failed: ${(e as Error).message}`));
      });
    });
  }
}
