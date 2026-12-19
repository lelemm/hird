// Cloning the caller's project onto a machine that lacks it, so a worker can start there
// (cross-machine-projects; docs/10-agent-mesh.md#cloning-the-project-onto-another-machine).
// The caller's side: `spawn_thread` makes a job and returns at once; the job asks the user when
// it must (the `meshPermission` prompt, with the clone in it), has the destination clone the
// project (`cloneStart` / `cloneStatus`), sends the repository as a bundle when the destination
// cannot reach `origin` (`cloneChunk`, through the hub), starts the worker once the project is
// there, and tells the agent how it went with a notice — through `wait` or its next turn.
//
// Jobs are written to `<home>/mesh/clone-jobs.json` before anything they start, and never time
// out (invariant 8). Every request to the destination carries the job's id as its operation
// id, so asking again reports the same clone instead of making a second one (invariant 10).
// The one request without an operation id — starting the worker — is never sent twice: when
// hirdd stops while it is out, the job says it cannot tell, and the agent and the user see it.

import * as fs from "node:fs";
import * as path from "node:path";
import type {
  Address, CloneCheckReply, CloneStatusReply, Item, MeshClonePhase, MeshPeer, MeshPermissionAnswer, MeshQuery,
  MeshProjectLabel, ModeInfo, ProjectIconRepoIdentity, TurnId, DashboardProject,
} from "../protocol/generated/types.js";
import { RpcError } from "../protocol/rpc.js";
import type { RaisedRequest } from "../providers/types.js";
import { ensureDir, nowIso, randomId, readJson, writeJsonAtomic } from "../util/fsx.js";

export const CLONE_CHUNK_MAX = 96 * 1024;
/** How often a job that waits on the destination asks again. */
export const POLL_MS = 2_000;

type Known = Extract<ProjectIconRepoIdentity, { state: "known" }>;

/** What the worker is started with once the project is there (`spawnThread`, less the place). */
export interface CloneSpawn {
  instance: string;
  model?: string;
  effort?: string;
  title: string;
  text: string;
  detached: boolean;
  reportReminder?: boolean;
  depth: number;
  ancestors: Address[];
  mode?: string;
  parentMode?: ModeInfo;
  callerPeer?: MeshPeer;
  callerProject?: MeshProjectLabel;
  /** The orchestration root's project, for the dashboards (see SpawnThreadQuery.rootProject). */
  rootProject?: DashboardProject;
}

export interface CloneJob {
  id: string;
  /** The caller's local thread. */
  thread: string;
  caller: Address;
  root: Address;
  target: string;
  targetName: string;
  project: string;
  identity: Known;
  url: string;
  /** The caller's checkout: the bundle's source. */
  source: string;
  folderName: string;
  /** The projects folder the user chose in the prompt, for the destination. */
  projectsFolder?: string;
  spawn: CloneSpawn;
  phase: MeshClonePhase;
  text: string;
  requestId?: string;
  /** `cloneStart` was sent (the destination dedups it by `id`). */
  started?: boolean;
  status?: CloneStatusReply;
  sent?: number;
  total?: number;
  /** The user cancelled; the destination has not been told yet. */
  cancelRequested?: boolean;
  /** The worker's start was sent (no operation id: never sent again). */
  spawnSent?: boolean;
  worker?: Address;
  /** Facts about the caller's checkout, for what the worker lacks. */
  facts: { branch: string | null; unpushed: number; lfs: boolean; submodules: boolean };
  itemId: string;
  turnId: string;
  told?: boolean;
  createdAt: string;
  updatedAt: string;
}

export interface CloneHooks {
  home: string;
  log(line: string): void;
  selfName(): string;
  /** `mesh/query` through the hub. */
  query(caller: Address, target: string, query: MeshQuery): Promise<Record<string, unknown>>;
  /** Raises a permission prompt in a thread (journaled before it resolves). */
  raise(thread: string, requestId: string, body: RaisedRequest): Promise<void>;
  /** A prompt's state: pending, its answer, or not there (lost with a removed thread). */
  answer(thread: string, requestId: string): { state: "pending" } | { state: "answered"; answer: MeshPermissionAnswer } | { state: "missing" };
  /** The user allowed clones for the rest of `root`'s orchestration. */
  grantClone(root: Address): Promise<void>;
  /** Adds or updates the job's `meshClone` item in the thread's transcript. */
  publish(thread: string, item: Item, fresh: boolean): void;
  /** Tells the caller's agent (a passive notice: its next turn, or `wait`). */
  tell(thread: string, root: Address, text: string): void;
  /** The worker started: record it as the caller's child. */
  spawned(job: Readonly<CloneJob>, reply: { thread: MeshPeer; turnId: TurnId; modeNote?: string }): Promise<void>;
  /** Why the orchestration cannot start more turns now, or null. */
  exhausted(root: Address): string | null;
  /** git in the caller's checkout. */
  git(cwd: string, args: string[], timeoutMs?: number): Promise<{ ok: boolean; out: string; err: string }>;
  /** Whether the thread still exists here. */
  threadExists(thread: string): boolean;
}

const TERMINAL: ReadonlySet<MeshClonePhase> = new Set(["done", "failed", "cancelled", "uncertain"]);

/** `MB` with one decimal, for progress. */
function mb(n: number): string {
  return `${(n / (1024 * 1024)).toFixed(n < 10 * 1024 * 1024 ? 1 : 0)} MB`;
}

export function repoFolderName(url: string): string {
  let u = url.trim().replace(/[/\\]+$/, "");
  if (u.endsWith(".git")) u = u.slice(0, -4).replace(/[/\\]+$/, "");
  const last = u.split(/[/\\:]/).pop() ?? "";
  return last.includes("@") || last === "." || last === ".." ? "" : last;
}

export class CloneJobs {
  private readonly file: string;
  private readonly bundles: string;
  private jobs: Record<string, CloneJob> = {};
  private readonly busy = new Map<string, Promise<void>>();
  private lastPoll = new Map<string, number>();
  private lastPublish = new Map<string, number>();

  constructor(private readonly h: CloneHooks) {
    this.file = path.join(h.home, "mesh", "clone-jobs.json");
    this.bundles = path.join(h.home, "mesh", "clone-bundles");
    let loaded: { jobs?: Record<string, CloneJob> } | undefined;
    try {
      loaded = readJson<{ jobs?: Record<string, CloneJob> }>(this.file);
    } catch {
      loaded = undefined;
    }
    for (const [id, job] of Object.entries(loaded?.jobs ?? {})) {
      if (!job || typeof job !== "object") continue;
      this.jobs[id] = job;
      // A worker start that was out when hirdd stopped: it cannot be told whether it started.
      if (job.phase === "starting" && job.spawnSent && !job.worker) {
        this.set(job, "uncertain", `HIRD cannot tell whether the worker on ${job.targetName} started: hirdd stopped while asking. Look at ${job.targetName}'s threads before trying again.`, false);
      }
    }
  }

  private save(): void {
    ensureDir(path.dirname(this.file));
    // Finished jobs are kept a day, for a repeated cancel or a late answer.
    const now = Date.now();
    for (const [id, j] of Object.entries(this.jobs)) {
      if (TERMINAL.has(j.phase) && j.told && now - Date.parse(j.updatedAt) > 24 * 3600_000) delete this.jobs[id];
    }
    writeJsonAtomic(this.file, { jobs: this.jobs });
  }

  /** For tests and the cancel method. */
  get(id: string): Readonly<CloneJob> | undefined {
    return this.jobs[id];
  }

  /** The job a permission prompt belongs to. */
  byRequest(requestId: string): Readonly<CloneJob> | undefined {
    return Object.values(this.jobs).find((j) => j.requestId === requestId);
  }

  /** Every job not finished (tests). */
  open(): Readonly<CloneJob>[] {
    return Object.values(this.jobs).filter((j) => !TERMINAL.has(j.phase));
  }

  private item(job: CloneJob): Item {
    const sending = job.phase === "sending" && job.total ? { sent: job.sent ?? 0, total: job.total } : {};
    return {
      id: job.itemId, turnId: job.turnId, status: "completed", kind: "meshClone",
      cloneId: job.id, project: job.project, target: job.target, targetName: job.targetName,
      phase: job.phase, text: job.text, ...sending, cancellable: this.cancellable(job),
    } as unknown as Item;
  }

  private cancellable(job: CloneJob): boolean {
    return (job.phase === "cloning" || job.phase === "sending") && !job.spawnSent;
  }

  private publish(job: CloneJob, fresh = false, force = true): void {
    const now = Date.now();
    if (!force && now - (this.lastPublish.get(job.id) ?? 0) < 1_000) return;
    this.lastPublish.set(job.id, now);
    if (!this.h.threadExists(job.thread)) return;
    try {
      this.h.publish(job.thread, this.item(job), fresh);
    } catch (e) {
      this.h.log(`clone ${job.id}: the item could not be updated (${e instanceof Error ? e.message : String(e)})`);
    }
  }

  private set(job: CloneJob, phase: MeshClonePhase, text: string, save = true): void {
    job.phase = phase;
    job.text = text;
    job.updatedAt = nowIso();
    if (save) this.save();
    if (TERMINAL.has(phase)) this.dropBundle(job);
  }

  // ── Creating ───────────────────────────────────────────────────────────────────────

  /**
   * A new job, written to disk, its item shown; then it goes on by itself. `ask` is the
   * prompt to raise first, when the user must answer before anything is changed.
   */
  async create(p: Omit<CloneJob, "phase" | "text" | "itemId" | "createdAt" | "updatedAt" | "id">, ask: RaisedRequest | null): Promise<CloneJob> {
    const id = randomId("cl_", 16);
    const now = nowIso();
    const job: CloneJob = {
      ...p, id, itemId: `clone:${id}`,
      phase: ask ? "asking" : "cloning",
      text: ask ? `Cloning ${p.project} onto ${p.targetName} waits for your answer.` : `Preparing ${p.project} on ${p.targetName}…`,
      ...(ask ? { requestId: randomId("mp-", 12) } : {}),
      createdAt: now, updatedAt: now,
    };
    this.jobs[id] = job;
    this.save();
    this.publish(job, true);
    if (ask) {
      try {
        await this.h.raise(job.thread, job.requestId!, ask);
      } catch (e) {
        this.set(job, "failed", `The permission prompt could not be shown: ${e instanceof Error ? e.message : String(e)}`);
        this.publish(job);
        throw e;
      }
    }
    this.kick(job.id);
    return job;
  }

  /** Advances a job now (in the background), unless it is already being advanced. */
  kick(id: string): void {
    if (this.busy.has(id)) return;
    const p = this.advance(id)
      .catch((e: unknown) => this.h.log(`clone ${id}: ${e instanceof Error ? e.message : String(e)}`))
      .finally(() => this.busy.delete(id));
    this.busy.set(id, p);
  }

  /** Settles when no job is being advanced (tests). */
  async idle(): Promise<void> {
    while (this.busy.size) await Promise.all([...this.busy.values()]);
  }

  /** Every so often: jobs that wait on the destination ask again. */
  tick(now = Date.now()): void {
    for (const job of Object.values(this.jobs)) {
      if (TERMINAL.has(job.phase)) {
        if (!job.told) this.kick(job.id);
        continue;
      }
      if (now - (this.lastPoll.get(job.id) ?? 0) < POLL_MS) continue;
      this.lastPoll.set(job.id, now);
      this.kick(job.id);
    }
  }

  /** The user answered the job's prompt. */
  answered(requestId: string): void {
    const job = this.byRequest(requestId);
    if (job) this.kick(job.id);
  }

  /**
   * The user's **Cancel**. A job that is no longer cancellable is left as it is, and the
   * answer says so; the destination is told to stop when it was asked to clone.
   */
  async cancel(thread: string, id: string): Promise<void> {
    const job = this.jobs[id];
    if (!job || job.thread !== thread) throw new RpcError("invalid_params", "no such clone in this thread");
    if (TERMINAL.has(job.phase)) return;
    if (!this.cancellable(job)) throw new RpcError("invalid_params", job.spawnSent ? "The worker is already being started." : "Answer the prompt to stop it.");
    // Recorded first: the bundle's sending loop stops at its next chunk, and nothing waits on a
    // multi-gigabyte transfer before the cancel is known (and kept across a restart).
    if (!job.cancelRequested) {
      job.cancelRequested = true;
      job.text = `Stopping: cloning ${job.project} onto ${job.targetName}…`;
      job.updatedAt = nowIso();
      this.save();
      this.publish(job);
    }
    await this.busy.get(id)?.catch(() => {});
    if (TERMINAL.has(job.phase)) return;
    if (this.cancelledBeforeStart(job)) return;
    if (!this.cancellable(job)) return;
    if (job.started) {
      let reply: CloneStatusReply;
      try {
        reply = await this.h.query(job.caller, job.target, { tool: "cloneStatus", opId: job.id, cancel: true } as MeshQuery) as unknown as CloneStatusReply;
      } catch (e) {
        // The destination will be asked again, and told, on the next try.
        this.set(job, job.phase, `Stopping: ${job.targetName} could not be told yet (${e instanceof Error ? e.message : String(e)}).`);
        this.publish(job);
        return;
      }
      if (reply.state === "done" && reply.folder) {
        // Too late to stop the clone: the project is there; only the worker is not started.
        job.status = reply;
        this.set(job, "cancelled", `You cancelled before the worker started; ${job.project} had already been cloned onto ${job.targetName} (${reply.folder}).`);
        this.publish(job);
        this.kick(id);
        return;
      }
      if (reply.state === "running" || reply.state === "needsBundle") {
        // Too late there (the clone is being added as a project): it is followed to its end,
        // and what happened is what is reported — never "cancelled" for a clone that finished.
        job.status = reply;
        this.set(job, job.phase, `Stopping: ${job.targetName} is finishing cloning ${job.project}…`);
        this.publish(job);
        this.kick(id);
        return;
      }
    }
    this.set(job, "cancelled", `You cancelled cloning ${job.project} onto ${job.targetName}.`);
    this.publish(job);
    this.kick(id);
  }

  /**
   * A cancel that arrived once the project was already there, before the worker's start was
   * sent: the worker is not started. True when it settled the job.
   */
  private cancelledBeforeStart(job: CloneJob): boolean {
    if (!job.cancelRequested || job.phase !== "starting" || job.spawnSent) return false;
    const where = job.status?.folder ? ` (${job.status.folder})` : "";
    this.set(job, "cancelled", `You cancelled before the worker started; ${job.project} had already been cloned onto ${job.targetName}${where}.`);
    this.publish(job);
    this.kick(job.id);
    return true;
  }

  // ── Advancing ──────────────────────────────────────────────────────────────────────

  private async advance(id: string): Promise<void> {
    const job = this.jobs[id];
    if (!job) return;
    for (let step = 0; step < 8 && !TERMINAL.has(job.phase); step++) {
      const before = `${job.phase}\n${job.text}`;
      switch (job.phase) {
        case "asking": await this.ask(job); break;
        case "cloning": await this.cloning(job); break;
        case "sending": await this.sending(job); break;
        case "starting": await this.starting(job); break;
        default: return;
      }
      if (`${job.phase}\n${job.text}` === before) break;
    }
    if (TERMINAL.has(job.phase) && !job.told) {
      job.told = true;
      this.save();
      this.publish(job);
      if (job.phase !== "done" && this.h.threadExists(job.thread)) this.h.tell(job.thread, job.root, this.failureText(job));
    }
  }

  private failureText(job: CloneJob): string {
    switch (job.phase) {
      case "cancelled": return job.status?.state === "done"
        ? `The user cancelled before the worker started. ${job.project} had already been cloned onto ${job.targetName}${job.status.folder ? ` (${job.status.folder})` : ""} and is there; the worker "${job.spawn.title}" was not started.`
        : `The user cancelled cloning ${job.project} onto ${job.targetName}. The worker "${job.spawn.title}" was not started.`;
      case "uncertain": return `The worker "${job.spawn.title}" on ${job.targetName} could not be started as planned: ${job.text}`;
      default: return `The worker "${job.spawn.title}" was not started on ${job.targetName}: ${job.text}`;
    }
  }

  private async ask(job: CloneJob): Promise<void> {
    const a = this.h.answer(job.thread, job.requestId!);
    if (a.state === "pending") return;
    if (a.state === "missing") {
      this.set(job, "failed", "The permission prompt is no longer there.");
      return;
    }
    if (a.answer.decision !== "allow") {
      this.set(job, "failed", `The user did not allow cloning ${job.project} onto ${job.targetName}. Carry on without a worker there.`);
      return;
    }
    if (a.answer.allowClone) await this.h.grantClone(job.root);
    if (a.answer.projectsFolder?.trim()) job.projectsFolder = a.answer.projectsFolder.trim();
    if (a.answer.folderName?.trim()) job.folderName = a.answer.folderName.trim();
    this.set(job, "cloning", `Preparing ${job.project} on ${job.targetName}…`);
    this.publish(job);
  }

  /** A query to the destination; a transport failure leaves the job as it is (asked again later). */
  private async ask0<T>(job: CloneJob, query: MeshQuery): Promise<T | { offline: string } | { failed: RpcError }> {
    try {
      return (await this.h.query(job.caller, job.target, query)) as T;
    } catch (e) {
      // Every clone query is idempotent by its operation id: asking again later is safe.
      if (e instanceof RpcError && ["target_offline", "target_timeout", "timeout", "connection_closed", "not_initialized", "outcome_unknown"].includes(e.code)) {
        return { offline: e.message };
      }
      if (e instanceof RpcError) return { failed: e };
      return { offline: e instanceof Error ? e.message : String(e) };
    }
  }

  private waiting(job: CloneJob, why: string): void {
    const text = `Waiting for ${job.targetName}: ${why}`;
    if (job.text !== text) {
      job.text = text;
      job.updatedAt = nowIso();
      this.save();
      this.publish(job);
    }
  }

  private async cloning(job: CloneJob): Promise<void> {
    const cancel = job.cancelRequested === true;
    const r = job.started
      ? await this.ask0<CloneStatusReply>(job, { tool: "cloneStatus", opId: job.id, cancel } as MeshQuery)
      : await this.ask0<CloneStatusReply>(job, {
        tool: "cloneStart", opId: job.id, identity: job.identity, url: job.url, name: job.project, folderName: job.folderName,
        ...(job.projectsFolder ? { projectsFolder: job.projectsFolder } : {}),
      } as MeshQuery);
    if ("offline" in r) return this.waiting(job, r.offline);
    if ("failed" in r) {
      // `cloneStatus` for a clone the destination does not know: the start never arrived.
      if (job.started && /no such clone/.test(r.failed.message)) {
        job.started = false;
        this.save();
        return;
      }
      if (r.failed.code === "capability_missing") return this.set(job, "failed", `${job.targetName} cannot clone a project for a worker: its hirdd is older. Update it, or ask the user to add the project there.`);
      return this.set(job, "failed", r.failed.message);
    }
    if (!job.started) job.started = true;
    job.status = r;
    switch (r.state) {
      case "running":
        if (cancel) return;
        job.text = `Preparing ${job.project} on ${job.targetName}: ${r.step ?? "cloning…"}`;
        job.updatedAt = nowIso();
        this.save();
        this.publish(job, false, false);
        return;
      case "needsBundle":
        if (cancel) return;
        return this.set(job, "sending", `${job.targetName} cannot reach the repository's origin; sending it from ${this.h.selfName()}…`), this.publish(job);
      case "done":
        if (cancel) return this.set(job, "cancelled", `You cancelled before the worker started; ${job.project} had already been cloned onto ${job.targetName}${r.folder ? ` (${r.folder})` : ""}.`);
        if (!r.folder) return this.set(job, "failed", `${job.targetName} reported the clone done without a folder.`);
        this.set(job, "starting", `${job.project} is on ${job.targetName} (${r.folder}); starting the worker…`);
        return this.publish(job);
      case "cancelled":
        return this.set(job, "cancelled", `Cloning ${job.project} onto ${job.targetName} was cancelled.${r.error ? ` ${r.error}` : ""}`);
      case "uncertain":
        return this.set(job, "uncertain", r.error ?? `It cannot be told how far cloning onto ${job.targetName} got.`);
      default:
        return this.set(job, "failed", r.error ?? `Cloning onto ${job.targetName} failed.`);
    }
  }

  private bundleFile(job: CloneJob): string {
    return path.join(this.bundles, `${job.id}.bundle`);
  }

  private dropBundle(job: CloneJob): void {
    try { fs.rmSync(this.bundleFile(job), { force: true }); } catch { /* best effort */ }
  }

  private async sending(job: CloneJob): Promise<void> {
    const file = this.bundleFile(job);
    if (!job.total || !fs.existsSync(file) || fs.statSync(file).size !== job.total) {
      ensureDir(this.bundles);
      job.text = `Packing ${job.project} on ${this.h.selfName()} to send it to ${job.targetName}…`;
      this.publish(job);
      // Every ref (branches, tags, HEAD): the worker gets the caller's branch with its commits.
      const r = await this.h.git(job.source, ["bundle", "create", file, "--all"], 60 * 60_000);
      if (!r.ok) return this.set(job, "failed", `The repository could not be packed on ${this.h.selfName()}: ${r.err || "git bundle failed"}`);
      job.total = fs.statSync(file).size;
      job.sent = job.status?.received ?? 0;
      this.save();
    }
    const fd = fs.openSync(file, "r");
    try {
      let offset = job.status?.received ?? 0;
      let saved = Date.now();
      const total = job.total;
      while (offset < total) {
        if (job.cancelRequested || TERMINAL.has(job.phase)) return;
        const n = Math.min(CLONE_CHUNK_MAX, total - offset);
        const buf = Buffer.alloc(n);
        fs.readSync(fd, buf, 0, n, offset);
        const r = await this.ask0<CloneStatusReply>(job, { tool: "cloneChunk", opId: job.id, offset, total, data: buf.toString("base64") } as MeshQuery);
        if ("offline" in r) return this.waiting(job, r.offline);
        if ("failed" in r) return this.set(job, "failed", r.failed.message);
        job.status = r;
        if (r.state !== "needsBundle") break;
        offset = r.received ?? 0;
        job.sent = offset;
        job.text = `Sending ${job.project} to ${job.targetName}: ${mb(offset)} of ${mb(total)}`;
        if (Date.now() - saved > 2_000) {
          saved = Date.now();
          job.updatedAt = nowIso();
          this.save();
        }
        this.publish(job, false, false);
      }
    } finally {
      fs.closeSync(fd);
    }
    this.dropBundle(job);
    this.set(job, "cloning", `Sent ${job.project} to ${job.targetName}; cloning it there…`);
    this.publish(job);
  }

  /** What the worker will not have, as the spawn result says it. */
  lacks(job: Readonly<CloneJob>): string[] {
    const out: string[] = [];
    const via = job.status?.via;
    if (via === "bundle") {
      out.push(`${job.targetName} has no access to origin (${job.url}) with its own credentials: the clone came from ${this.h.selfName()} as a bundle, so the worker cannot push or fetch there.`);
      if (job.facts.lfs) out.push("Git LFS files are only pointers: a bundle does not carry LFS objects.");
      if (job.facts.submodules) out.push("Submodules are not checked out: a bundle does not carry them.");
    } else {
      if (job.facts.unpushed > 0) {
        out.push(`${job.facts.unpushed} commit${job.facts.unpushed === 1 ? "" : "s"} of your branch${job.facts.branch ? ` ${job.facts.branch}` : ""} ${job.facts.unpushed === 1 ? "is" : "are"} not pushed to origin, so the checkout there does not have ${job.facts.unpushed === 1 ? "it" : "them"}.`);
      }
      if (job.facts.submodules) out.push("Submodules are not initialised there (git submodule update --init).");
    }
    return out;
  }

  /** The notice framed before the worker's task, when it cannot reach origin. */
  checkoutNote(job: Readonly<CloneJob>): string | null {
    if (job.status?.via !== "bundle") return null;
    return `This checkout of ${job.project} was copied from ${this.h.selfName()} as a git bundle, because ${job.targetName} cannot reach its origin (${job.url}) with its own credentials. Do not try git push or git fetch here: they will fail. Report what you changed to your parent instead (for example as a patch).`
      + (job.facts.lfs ? " Git LFS files are only pointers here." : "")
      + (job.facts.submodules ? " Submodules are not checked out." : "");
  }

  private async starting(job: CloneJob): Promise<void> {
    if (job.spawnSent) return;
    if (this.cancelledBeforeStart(job)) return;
    const why = this.h.exhausted(job.root);
    if (why) return this.waiting(job, `this orchestration's budget is used up (${why}); the user can choose Continue.`);
    const folder = job.status?.folder;
    if (!folder) return this.set(job, "failed", "The clone's folder is not known.");
    const note = this.checkoutNote(job);
    job.spawnSent = true;
    this.save();
    let reply: { thread: MeshPeer; turnId: TurnId; modeNote?: string };
    try {
      reply = (await this.h.query(job.caller, job.target, {
        tool: "spawnThread", instance: job.spawn.instance, cwd: folder,
        ...(job.spawn.model ? { model: job.spawn.model } : {}),
        ...(job.spawn.effort ? { effort: job.spawn.effort } : {}),
        title: job.spawn.title, text: job.spawn.text, detached: job.spawn.detached,
        ...(job.spawn.reportReminder ? { reportReminder: true } : {}),
        root: job.root, depth: job.spawn.depth, ancestors: job.spawn.ancestors,
        ...(job.spawn.mode ? { mode: job.spawn.mode } : {}),
        ...(job.spawn.parentMode ? { parentMode: job.spawn.parentMode } : {}),
        ...(job.spawn.callerPeer ? { callerPeer: job.spawn.callerPeer } : {}),
        ...(job.spawn.callerProject ? { callerProject: job.spawn.callerProject } : {}),
        ...(job.spawn.rootProject ? { rootProject: job.spawn.rootProject } : {}),
        ...(note ? { checkoutNote: note } : {}),
      } as MeshQuery)) as typeof reply;
    } catch (e) {
      // Not sent: the hub could not reach the destination, or this machine has no hub link.
      const offline = e instanceof RpcError && (e.code === "target_offline" || e.code === "not_initialized");
      if (offline) {
        // Never sent: the hub could not reach the destination. Asking again is not a retry.
        job.spawnSent = false;
        return this.waiting(job, (e as RpcError).message);
      }
      const unknown = !(e instanceof RpcError) || ["target_timeout", "outcome_unknown", "timeout", "connection_closed"].includes(e.code);
      return this.set(job, unknown ? "uncertain" : "failed", unknown
        ? `HIRD cannot tell whether the worker on ${job.targetName} started (${e instanceof Error ? e.message : String(e)}). Look at ${job.targetName}'s threads before trying again.`
        : `The project is on ${job.targetName} (${folder}), but the worker could not be started: ${(e as RpcError).message}`);
    }
    job.worker = reply.thread.address;
    await this.h.spawned(job, reply);
    const lacks = this.lacks(job);
    const how = job.status?.via === "registered" ? `registered the checkout already at ${folder}` : `cloned ${job.project} into ${folder}${job.status?.via ? ` (${job.status.via === "bundle" ? `from ${this.h.selfName()} as a bundle` : job.status.via === "git" ? "with that machine's git credentials" : `with its ${job.status.via} sign-in`})` : ""}`;
    this.set(job, "done", `Started on ${job.targetName} in ${folder}.`);
    this.h.tell(job.thread, job.root, [
      `HIRD ${how} on ${job.targetName} and started your worker "${job.spawn.title}" there. Address: ${reply.thread.address}`,
      reply.modeNote ?? "",
      lacks.length ? `What it does not have:\n${lacks.map((l) => `- ${l}`).join("\n")}` : "",
      // A clone done with a note (a second clone of the project was left in another folder).
      job.status?.error ? `Note from ${job.targetName}: ${job.status.error}` : "",
      job.spawn.detached ? "It is detached: you will get a passive turn notice." : "Its final answer to this task will come back to you once, as a result: call wait to receive it.",
    ].filter(Boolean).join("\n"));
  }

  /** The caller's checkout facts the spawn result reports (cheap git reads). */
  static async facts(git: CloneHooks["git"], cwd: string, root: string): Promise<CloneJob["facts"]> {
    const branch = await git(cwd, ["rev-parse", "--abbrev-ref", "HEAD"]);
    const ahead = await git(cwd, ["rev-list", "--count", "HEAD", "--not", "--remotes=origin"]);
    let lfs = false;
    try { lfs = /filter=lfs/.test(fs.readFileSync(path.join(root, ".gitattributes"), "utf8")); } catch { /* none */ }
    return {
      branch: branch.ok && branch.out.trim() && branch.out.trim() !== "HEAD" ? branch.out.trim() : null,
      unpushed: ahead.ok ? Number.parseInt(ahead.out.trim(), 10) || 0 : 0,
      lfs,
      submodules: fs.existsSync(path.join(root, ".gitmodules")),
    };
  }

  /** The check before a job: a readable error when the destination cannot be asked. */
  static checkFailure(e: unknown, targetName: string): string {
    if (e instanceof RpcError && e.code === "capability_missing") return `${targetName} cannot clone a project for a worker: its hirdd is older. Update it, or ask the user to add the project there.`;
    return `${targetName} could not be asked about the project: ${e instanceof Error ? e.message : String(e)}`;
  }
}

export type { CloneCheckReply };
