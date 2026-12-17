// The Antigravity (AGY) provider (kind `agy`): drives Antigravity CLI through `agy acp`
// (Agent Client Protocol v1 over stdio JSON-RPC).
//
// Verified against `agy` 1.5.30 (`Antigravity ACP Server`). Each provider instance manages one
// `agy acp --process-per-session` front process that multiplexes sessions by `sessionId` while
// isolating each session in its own worker process. When `agy` replaces its own executable
// (self-update), new sessions go to a fresh front and the old one closes after its last busy
// session (agy-fresh-front-after-update).

import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import type {
  AppliedSettings,
  Capability,
  Item,
  PlanStep,
  RunningCommand,
  ModeInfo,
  ModelInfo,
  RequestId,
  RequestResponse,
  SkillInfo,
  SkillsListResult,
  ThreadEffective,
  TokenUsage,
  TurnId,
} from "../../protocol/generated/types.js";
import { RpcError } from "../../protocol/rpc.js";
import { Emitter } from "../../util/emitter.js";
import { randomId, sha256Hex } from "../../util/fsx.js";
import { MESH_SERVER } from "../agentcalls.js";
import { COMMAND_EXPLANATION_INSTRUCTIONS } from "../command-explanation.js";
import type { RateLimitReport } from "../ratelimits.js";
import { nowIso, sameReport } from "../ratelimits.js";
import { scanSkillRoot } from "../skills.js";
import type { StoreToolImage } from "../tool-images.js";
import { bashMarkup, runUserShell } from "../user-shell.js";
import type {
  ExternalControl,
  ForkOptions,
  HarnessProvider,
  ItemPage,
  MeshAttachment,
  MeshHooks,
  NativeDeleteMember,
  NativeDeleteObservation,
  NativeId,
  NativeThreadInfo,
  PageRequest,
  ProbeResult,
  ProviderEvent,
  ProviderInput,
  ScanRequest,
  StartThreadParams,
  ThreadPage,
  TurnOverrides,
} from "../types.js";
import { NativeHistoryMissing } from "../types.js";
import {
  ACP_ERR_AUTH_REQUIRED,
  ACP_ERR_SESSION_NOT_FOUND,
  AcpRpcError,
  agyHomeArgs,
  realExec,
  StdioAcpClient,
  type AcpAgentCapabilities,
  type AcpAvailableCommand,
  type AcpClient,
  type AcpConfigOption,
  type AcpElicitationRequestParams,
  type AcpInitializeResult,
  type AcpMcpServerStdio,
  type AcpPermissionOption,
  type AcpPermissionRequestParams,
  type AcpPromptResult,
  type AcpServerRequest,
  type AcpSessionListResult,
  type AcpSessionOpenResult,
  type AcpSessionUpdate,
  type AcpToolCallPayload,
  type Exec,
} from "./acp.js";
import {
  AGY_BYPASS_MODE,
  AGY_IMAGE_FORMATS,
  buildPromptBlocks,
  extractAppliedSettings,
  extractEffortsFromConfig,
  HistoryReplayCollector,
  isHirdMeshToolPermission,
  mapContextUsage,
  mapElicitationRequest,
  mapElicitationResponse,
  mapModels,
  mapModes,
  mapPermissionOutcome,
  mapPermissionRequest,
  mapPlanItem,
  STEPS_TOOL,
  stepsToolPlan,
  toolCallName,
  mapSessionInfo,
  mapTokenUsage,
  mapToolCallItem,
  parseAgyUsage,
  pickAllowOnceOption,
  type MappedElicitation,
  type ModelEffortCatalog,
} from "./mapping.js";

export const AGY_KIND = "agy";
export const AGY_IDLE_MS_VAR = "HIRD_AGY_IDLE_MS";
export const AGY_MAX_LIVE_VAR = "HIRD_AGY_MAX_LIVE";
export const DEFAULT_AGY_IDLE_MS = 5 * 60 * 1000;
export const DEFAULT_AGY_MAX_LIVE = 4;

/** The harness name shown under the composer and in provider lists (owner, 2026-12-14). */
const AGY_DISPLAY_NAME = "Agy";
const PLAN_MODE = "plan";
const PROBE_TIMEOUT_MS = 15_000;
const RPC_TIMEOUT_MS = 30_000;
const RATE_LIMIT_TIMEOUT_MS = 20_000;
const RATE_LIMIT_MIN_INTERVAL_MS = 60_000;

export interface AgyProviderOptions {
  /** Resolved path to `agy` executable, or null when not installed. */
  executable: string | null;
  /** Child environment (already stripped of `HIRD_*` vars, with `PATH` augmented). */
  env: NodeJS.ProcessEnv;
  /** Effective AGY home directory (`~/.gemini/antigravity-cli` or configured home). */
  homeDir: string;
  /** Private provider state directory under `~/.hird/providers/<id>`. */
  stateDir?: string;
  /** Pass `--process-per-session` to `agy acp` (default true). */
  processPerSession?: boolean;
  /** Idle timeout before closing an unused ACP session. */
  idleMs?: number;
  /** Maximum number of concurrently open idle ACP sessions. */
  maxLive?: number;
  /** Store tool-result images on the target. */
  storeToolImage?: StoreToolImage;
  /** Injectable ACP client factory for tests. */
  connect?: () => Promise<AcpClient>;
  /** Injectable CLI runner for `agy conversations clean` and `agy usage`. */
  exec?: Exec;
  /** Injectable clock for tests. */
  now?: () => number;
  /** Diagnostic logger (never message content). */
  log(line: string): void;
}

interface PendingAcpRequest {
  requestId: RequestId;
  turnId: TurnId;
  kind: "permission" | "elicitation";
  serverReq: AcpServerRequest;
  options?: AcpPermissionOption[];
  elicitation?: MappedElicitation;
  settled: boolean;
}

interface ActiveTurnState {
  turnId: TurnId;
  aborted: boolean;
  /** Number of in-flight ACP `session/prompt` RPCs belonging to this turn (incremented by `steer` / `deliverPeer`). */
  inFlightPrompts: number;
  shell?: { stop: AbortController; phase: "running" | "answering" };
  openAgent: { id: string; key: string | null; text: string } | null;
  openThought: { id: string; key: string | null; text: string } | null;
  tools: Map<string, Item>;
  planId: string | null;
  /** Ids of this turn's `update_steps` calls, whose updates may omit the tool name. */
  stepsCalls: Set<string>;
  msgSeq: number;
  lastUsage: TokenUsage | null;
}

interface LiveSession {
  sessionId: NativeId;
  cwd: string;
  configOptions: AcpConfigOption[];
  applied: AppliedSettings;
  bypass: boolean;
  bypassBackingMode: string | null;
  meshAttached: boolean;
  activeTurn: ActiveTurnState | null;
  pendingRequests: Map<RequestId, PendingAcpRequest>;
  lastUsed: number;
  idleTimer: NodeJS.Timeout | null;
  /**
   * `run_command` calls still running when their turn ended: `agy acp` ends the turn and sends
   * the call's `completed` update only when the process exits (verified on 1.5.30).
   */
  background: Map<string, { item: Item; view: RunningCommand }>;
  /** The `agy acp` front process this session is open in. */
  client: AcpClient;
}

/** The shell input of a `run_command` tool call. */
function commandText(item: Item): string | null {
  if (item.kind !== "toolCall" || !item.input || typeof item.input !== "object" || Array.isArray(item.input)) return null;
  const line = (item.input as Record<string, unknown>).CommandLine;
  return typeof line === "string" && line.trim() ? line : null;
}

/** Stable store identity key for an AGY home directory. */
export function agyStoreKey(homeDir: string): string {
  return `agy:${sha256Hex(path.resolve(homeDir)).slice(0, 16)}`;
}

function isAuthError(err: unknown): boolean {
  if (err instanceof AcpRpcError && err.code === ACP_ERR_AUTH_REQUIRED) return true;
  if (err instanceof Error && /authentication required/i.test(err.message)) return true;
  return false;
}

/**
 * `agy acp` could not start a session worker because its own executable is gone. Its updater
 * renames the running binary to `agy.<n>.old`, installs the new one and later deletes the
 * `.old` file; a front process started before that still execs its old path for every new
 * worker (seen on 1.5.32: `starting worker: fork/exec …/agy.<n>.old: no such file or directory`).
 */
export function isWorkerExecutableMissing(err: unknown): boolean {
  const msg = err instanceof Error ? err.message : typeof err === "string" ? err : "";
  return /fork\/exec\s[^\n]*?:\s*(no such file or directory|the system cannot find the (file|path) specified)/i.test(msg);
}

/** Identity of the file at `p` (follows symlinks), or null when it cannot be read. */
function fileIdentity(p: string): string | null {
  try {
    const st = fs.statSync(p);
    return `${st.dev}:${st.ino}:${st.size}:${st.mtimeMs}`;
  } catch {
    return null;
  }
}

function sessionIsQuiet(live: LiveSession): boolean {
  return !live.activeTurn && live.pendingRequests.size === 0 && live.background.size === 0;
}

function mcpServerFromAttachment(att: MeshAttachment): AcpMcpServerStdio {
  const stdio = att.stdio();
  return {
    name: MESH_SERVER,
    command: stdio.command,
    args: stdio.args,
    env: Object.entries(stdio.env).map(([name, value]) => ({ name, value })),
  };
}

export class AgyProvider implements HarnessProvider {
  readonly events = new Emitter<ProviderEvent>();

  private readonly exec: Exec;
  private readonly now: () => number;
  private readonly idleMs: number;
  private readonly maxLive: number;
  private readonly processPerSession: boolean;

  private client: AcpClient | null = null;
  private clientOff: Array<() => void> = [];
  /** Identity of the `agy` executable when the current front process started. */
  private clientExe: string | null = null;
  /** The current front cannot start workers any more (its executable is gone). */
  private clientStale = false;
  /**
   * Front processes replaced after `agy` was updated, with their listener offs. Each keeps
   * serving the sessions that were busy on it and is closed when the last of them closes.
   */
  private readonly retired = new Map<AcpClient, Array<() => void>>();
  /** Front processes in use outside `live`: a session being opened, a probe, a one-shot. */
  private readonly borrowed = new Map<AcpClient, number>();
  private initResult: AcpInitializeResult | null = null;
  private connecting: Promise<AcpClient> | null = null;

  private models: ModelInfo[] = [];
  private modes: ModeInfo[] = [];
  private contextWindow: number | null = null;
  private tierName: string | null = null;
  private tierId: string | null = null;
  private availableCommands: AcpAvailableCommand[] = [];
  private knownCwds = new Map<NativeId, string>();
  private live = new Map<NativeId, LiveSession>();
  private replayListeners = new Map<NativeId, (update: AcpSessionUpdate) => void>();
  private ephemeralSessions = new Set<NativeId>();
  private ephemeralListeners = new Map<NativeId, (update: AcpSessionUpdate) => void>();

  private meshHooks: MeshHooks | null = null;
  private lastRateLimits: RateLimitReport | null = null;
  private lastRateLimitsAt = 0;
  private inFlightRateLimits: Promise<RateLimitReport | null> | null = null;
  private disposing = false;
  private disposed = false;

  private isDefaultHome(): boolean {
    return agyHomeArgs(this.opts.homeDir, this.opts.env).length === 0;
  }

  constructor(private readonly opts: AgyProviderOptions) {
    this.exec = opts.exec ?? realExec;
    this.now = opts.now ?? Date.now;
    this.idleMs = opts.idleMs ?? DEFAULT_AGY_IDLE_MS;
    this.maxLive = Math.max(1, opts.maxLive ?? DEFAULT_AGY_MAX_LIVE);
    this.processPerSession = opts.processPerSession ?? true;
  }

  attachMesh(hooks: MeshHooks | null): void {
    this.meshHooks = hooks;
  }

  // ── Connection lifecycle ──────────────────────────────────────────────────────────────────

  private async ensureClient(): Promise<AcpClient> {
    if (this.disposed) throw new RpcError("provider_unavailable", "Antigravity provider is disposed");
    if (this.connecting) return this.connecting;
    const current = this.client && !this.client.closed ? this.client : null;
    if (current && !this.frontIsStale()) return current;

    this.connecting = (async () => {
      if (current) await this.retireClient(current);
      const fresh = await this.openClient();
      if (current) this.events.emit({ type: "descriptorChanged" });
      return fresh;
    })().finally(() => {
      this.connecting = null;
    });
    return this.connecting;
  }

  /**
   * The current front process was started from an `agy` executable that has since been
   * replaced (an update), or it has already failed to start a worker because of that. Either
   * way it cannot open new sessions; sessions already open in it keep working.
   */
  private frontIsStale(): boolean {
    if (this.clientStale) return true;
    if (this.clientExe === null || !this.opts.executable) return false;
    const now = fileIdentity(this.opts.executable);
    // A missing executable is not a reason to restart: a new front could not start either.
    return now !== null && now !== this.clientExe;
  }

  /**
   * Stops sending new sessions to `client`: its quiet sessions are closed (they resume in the
   * new front on next use) and its busy ones finish where they are. The process is closed
   * once its last session closes. Nothing running is interrupted.
   */
  private async retireClient(client: AcpClient): Promise<void> {
    if (this.client !== client) return;
    this.retired.set(client, this.clientOff);
    this.clientOff = [];
    this.client = null;
    this.initResult = null;
    this.clientExe = null;
    this.clientStale = false;
    const mine = [...this.live.values()].filter((l) => l.client === client);
    const quiet = mine.filter(sessionIsQuiet);
    this.opts.log(
      `agy acp: the agy executable was replaced; starting a fresh agy acp (${mine.length - quiet.length} busy session(s) finish in the old one)`,
    );
    await Promise.all(quiet.map((l) => this.closeLiveSession(l)));
    await this.closeRetiredIfDone(client);
  }

  /** Closes a retired front process once no session is open in it. */
  private async closeRetiredIfDone(client: AcpClient): Promise<void> {
    const offs = this.retired.get(client);
    if (!offs) return;
    if (this.borrowed.has(client)) return;
    for (const l of this.live.values()) if (l.client === client) return;
    this.retired.delete(client);
    for (const off of offs) off();
    await client.close().catch(() => {});
  }

  /**
   * Sends a session-opening request (`session/new`, `session/resume`, `session/load`,
   * `session/fork`) in the current front process. When the front cannot start the session's
   * worker because its executable is gone, nothing was opened, so the same request goes once
   * to a fresh front process.
   */
  private async openSession<T>(
    method: string,
    params: unknown,
    timeoutMs: number,
  ): Promise<{ client: AcpClient; result: T; release: () => void }> {
    const client = await this.ensureClient();
    const release = this.borrow(client);
    try {
      return { client, result: await client.request<T>(method, params, timeoutMs), release };
    } catch (e) {
      release();
      if (!isWorkerExecutableMissing(e)) throw e;
      if (this.client === client) this.clientStale = true;
      const fresh = await this.ensureClient();
      if (fresh === client) throw e;
      const releaseFresh = this.borrow(fresh);
      try {
        return { client: fresh, result: await fresh.request<T>(method, params, timeoutMs), release: releaseFresh };
      } catch (e2) {
        releaseFresh();
        throw e2;
      }
    }
  }

  /**
   * Keeps `client` open while it is used outside `live` (until the session is registered, or
   * for a probe or one-shot session). Call the returned function once when done.
   */
  private borrow(client: AcpClient): () => void {
    this.borrowed.set(client, (this.borrowed.get(client) ?? 0) + 1);
    let done = false;
    return () => {
      if (done) return;
      done = true;
      const n = (this.borrowed.get(client) ?? 1) - 1;
      if (n > 0) this.borrowed.set(client, n);
      else this.borrowed.delete(client);
      if (this.retired.has(client)) void this.closeRetiredIfDone(client);
    };
  }

  private async openClient(): Promise<AcpClient> {
    if (!this.opts.connect && !this.opts.executable) {
      throw new RpcError("provider_unavailable", "Antigravity CLI (agy) is not installed on this target");
    }
    const exe = this.opts.executable ? fileIdentity(this.opts.executable) : null;
    const client = this.opts.connect
      ? await this.opts.connect()
      : new StdioAcpClient({
          executable: this.opts.executable!,
          args: [
            "acp",
            ...(this.processPerSession ? ["--process-per-session"] : []),
            "--disable-telemetry",
            ...agyHomeArgs(this.opts.homeDir, this.opts.env),
          ],
          env: this.opts.env,
          log: this.opts.log,
        });

    const offs = [
      client.onNotification((method, params) => this.handleNotification(method, params)),
      client.onRequest((req) => this.handleServerRequest(req)),
      client.onClose((err) => this.handleClientClose(client, err)),
    ];

    try {
      const init = await client.request<AcpInitializeResult>(
        "initialize",
        {
          protocolVersion: 1,
          clientCapabilities: {
            fs: { readTextFile: false, writeTextFile: false },
            terminal: false,
            elicitation: { form: {} },
          },
          clientInfo: { name: "hird", version: "0.1.0" },
        },
        PROBE_TIMEOUT_MS,
      );
      this.client = client;
      this.clientOff = offs;
      this.initResult = init;
      this.clientExe = exe;
      this.clientStale = false;
      return client;
    } catch (e) {
      for (const off of offs) off();
      await client.close().catch(() => {});
      throw e;
    }
  }

  private handleClientClose(client: AcpClient, err?: Error): void {
    const retiredOffs = this.retired.get(client);
    if (retiredOffs) {
      // A retired front process died before its last busy session finished.
      this.retired.delete(client);
      for (const off of retiredOffs) off();
      const reason = err?.message ?? "Antigravity ACP server disconnected";
      for (const live of [...this.live.values()]) {
        if (live.client === client) this.teardownLiveSession(live, reason);
      }
      if (!this.disposing && !this.disposed) this.opts.log(`agy acp (retired) closed unexpectedly: ${reason}`);
      return;
    }
    if (this.client !== client) return;
    for (const off of this.clientOff) off();
    this.clientOff = [];
    this.client = null;
    this.initResult = null;
    this.clientExe = null;
    this.clientStale = false;

    const reason = err?.message ?? "Antigravity ACP server disconnected";
    for (const live of [...this.live.values()]) {
      if (live.client === client) this.teardownLiveSession(live, reason);
    }
    if (!this.disposing && !this.disposed) {
      this.opts.log(`agy acp closed unexpectedly: ${reason}`);
      this.events.emit({ type: "descriptorChanged" });
    }
  }

  private teardownLiveSession(live: LiveSession, reason: string): void {
    if (live.idleTimer) {
      clearTimeout(live.idleTimer);
      live.idleTimer = null;
    }
    for (const pending of live.pendingRequests.values()) {
      if (!pending.settled) {
        pending.settled = true;
        this.events.emit({ type: "requestExpired", thread: live.sessionId, requestId: pending.requestId });
      }
    }
    live.pendingRequests.clear();
    if (live.background.size > 0) {
      for (const [, b] of live.background) {
        this.events.emit({ type: "itemCompleted", thread: live.sessionId, item: { ...b.item, status: "failed" } });
      }
      live.background.clear();
      this.publishBackground(live);
    }
    if (live.activeTurn) {
      const turn = live.activeTurn;
      live.activeTurn = null;
      if (turn.shell?.phase === "running") turn.shell.stop.abort();
      this.flushOpenStreams(live.sessionId, turn);
      this.events.emit({
        type: "turnCompleted",
        thread: live.sessionId,
        turnId: turn.turnId,
        status: turn.aborted ? "interrupted" : "failed",
        error: turn.aborted ? null : reason,
        usage: turn.lastUsage,
      });
    }
    this.live.delete(live.sessionId);
  }

  // ── Probe ─────────────────────────────────────────────────────────────────────────────────

  /** Verified on agy cli-1.5.32 (2026-12-16): commands carry the ACP session id; a
   *  subagent's commands also carry its root conversation's. */
  processEnvKeys(): readonly string[] {
    return ["ANTIGRAVITY_CONVERSATION_ID", "ANTIGRAVITY_ROOT_CONVERSATION_ID"];
  }

  async probe(): Promise<ProbeResult> {
    const storeBase = {
      key: agyStoreKey(this.opts.homeDir),
      home: this.opts.homeDir,
    };

    if (!this.opts.connect && !this.opts.executable) {
      return {
        displayName: AGY_DISPLAY_NAME,
        backend: "acp",
        harnessVersion: null,
        store: storeBase,
        status: "notInstalled",
        statusMessage: "Antigravity CLI (`agy`) was not found on this target.",
        capabilities: [],
        models: [],
        modelsComplete: false,
        modes: [],
      };
    }

    let client: AcpClient;
    try {
      client = await this.ensureClient();
    } catch (e) {
      const msg = e instanceof Error ? e.message : String(e);
      return {
        displayName: AGY_DISPLAY_NAME,
        backend: "acp",
        harnessVersion: null,
        store: storeBase,
        status: "startFailed",
        statusMessage: `Could not start agy acp: ${msg}`,
        capabilities: [],
        models: [],
        modelsComplete: false,
        modes: [],
      };
    }

    const version = this.initResult?.agentInfo?.version ?? null;
    const agentCaps = this.initResult?.agentCapabilities;

    // Probe models, per-model efforts, modes, and auth by opening and closing a throwaway
    // session in a temporary directory. Verified on `agy` 1.5.30: an unprompted session is
    // not saved to `session/list`, and `-32000` is returned when not signed in.
    const releaseFront = this.borrow(client);
    const probeDir = fs.mkdtempSync(path.join(os.tmpdir(), "hird-agy-probe-"));
    let opened: AcpSessionOpenResult | null = null;
    const effortsByModel = new Map<string, ModelEffortCatalog>();
    let observedWindow: number | null = null;

    try {
      const tempOff = client.onNotification((method, params) => {
        if (method !== "session/update" || !params || typeof params !== "object") return;
        const p = params as { sessionId?: string; update?: AcpSessionUpdate };
        const u = p.update;
        if (!u) return;
        if (u.sessionUpdate === "usage_update" && typeof u.size === "number" && u.size > 0) {
          observedWindow = u.size;
        } else if (u.sessionUpdate === "available_commands_update" && Array.isArray(u.availableCommands)) {
          this.availableCommands = u.availableCommands;
        }
      });

      try {
        opened = await client.request<AcpSessionOpenResult>(
          "session/new",
          { cwd: probeDir, mcpServers: [] },
          PROBE_TIMEOUT_MS,
        );

        const modelOpt = opened.configOptions?.find((o) => o.id === "model" || o.category === "model");
        if (modelOpt?.currentValue) {
          effortsByModel.set(modelOpt.currentValue, extractEffortsFromConfig(opened.configOptions));
        }
        // Query each remaining model's `thought_level` options locally (no LLM calls).
        if (modelOpt?.options && modelOpt.options.length > 1) {
          for (const opt of modelOpt.options) {
            if (effortsByModel.has(opt.value)) continue;
            try {
              const res = await client.request<{ configOptions?: AcpConfigOption[] }>(
                "session/set_config_option",
                { sessionId: opened.sessionId, configId: modelOpt.id, value: opt.value },
                5_000,
              );
              effortsByModel.set(opt.value, extractEffortsFromConfig(res?.configOptions));
            } catch {
              // Best-effort per-model effort inspection.
            }
          }
        }
      } finally {
        tempOff();
        if (opened) {
          await client.request("session/close", { sessionId: opened.sessionId }, 5_000).catch(() => {});
          // Clean up the unprompted probe conversation so probing leaves no empty sessions on disk.
          // `agy conversations clean` only supports the default home (no `--gemini-dir` flag).
          if (this.opts.executable && this.isDefaultHome()) {
            await this.exec(this.opts.executable, ["conversations", "clean", "--yes", opened.sessionId], this.opts.env, 10_000).catch(() => {});
          }
        }
      }
    } catch (e) {
      if (isAuthError(e)) {
        return {
          displayName: AGY_DISPLAY_NAME,
          backend: "acp",
          harnessVersion: version,
          store: storeBase,
          status: "needsAuth",
          statusMessage: "Sign in to Antigravity on this target (`agy` or `agy acp --login`).",
          capabilities: [],
          models: [],
          modelsComplete: false,
          modes: [],
        };
      }
      const msg = e instanceof Error ? e.message : String(e);
      return {
        displayName: AGY_DISPLAY_NAME,
        backend: "acp",
        harnessVersion: version,
        store: storeBase,
        status: "unreachable",
        statusMessage: `Antigravity probe failed: ${msg}`,
        capabilities: [],
        models: [],
        modelsComplete: false,
        modes: [],
      };
    } finally {
      releaseFront();
      fs.rmSync(probeDir, { recursive: true, force: true });
    }

    if (observedWindow !== null) this.contextWindow = observedWindow;
    const tier = opened._meta?.antigravity?.tier;
    this.tierName = tier?.name ?? null;
    this.tierId = tier?.id ?? null;
    this.modes = mapModes(opened);
    this.models = mapModels(opened, effortsByModel, agentCaps, this.contextWindow);

    const capabilities = this.computeCapabilities(agentCaps);
    // Warm the rate-limit cache in the background (docs/04-providers.md#rate-limits).
    if (this.isDefaultHome()) void this.rateLimits({ refresh: true }).catch(() => {});
    return {
      displayName: AGY_DISPLAY_NAME,
      backend: "acp",
      harnessVersion: version,
      store: {
        ...storeBase,
        ...(this.tierName ? { account: this.tierName } : {}),
      },
      status: "ready",
      capabilities,
      models: this.models,
      modelsComplete: true,
      modes: this.modes,
    };
  }

  private computeCapabilities(agentCaps: AcpAgentCapabilities | undefined): Capability[] {
    const caps: Capability[] = [
      "streamText",
      "streamReasoning",
      "reasoningSummary",
      "interrupt",
      "steer",
      "approvals",
      "userQuestions",
      "userForms",
      "modelList",
      "modelSwitch",
      "tokenUsage",
      "contextUsage",
      "plan",
      "fileDiffs",
      "webSearch",
      "subagents",
      "slashCommands",
      "skills",
      "compact",
      "userShellCommand",
      "nativeFileMentions",
      "troubleshoot",
    ];
    // `agy usage --json` and `agy conversations clean` do not accept `--gemini-dir` / `--app-data-dir`
    // (verified on `agy` 1.5.30), so they only target the default AGY home.
    if (this.isDefaultHome()) {
      caps.push("rateLimits", "threadDelete");
    }
    const promptCaps = agentCaps?.promptCapabilities;
    if (promptCaps?.image === true) caps.push("imageInput");
    if (promptCaps?.audio === true) caps.push("audioInput");
    if (promptCaps?.embeddedContext === true) caps.push("documentInput");
    const sess = agentCaps?.sessionCapabilities;
    if (sess?.list !== undefined) caps.push("threadList");
    if (agentCaps?.loadSession || agentCaps?.load_session || sess?.load !== undefined) caps.push("threadRead");
    if (sess?.resume !== undefined || agentCaps?.loadSession || agentCaps?.load_session) caps.push("threadResume");
    if (sess?.fork !== undefined) caps.push("threadFork");
    if (this.modes.length > 0) {
      caps.push("modes", "modeChangeLive");
      if (this.modes.some((m) => m.id === PLAN_MODE)) {
        caps.push("planMode", "planModeOnStart");
      }
    }
    if (this.models.some((m) => (m.efforts?.length ?? 0) > 0)) {
      caps.push("effortSwitch", "reasoning");
    }
    if (this.meshHooks) caps.push("meshTools");
    return caps;
  }

  // ── Thread listing and history ────────────────────────────────────────────────────────────

  async scanThreads(page: ScanRequest): Promise<ThreadPage> {
    const client = await this.ensureClient();
    const params: Record<string, unknown> = {};
    if (page.cursor) params.cursor = page.cursor;
    const res = await client.request<AcpSessionListResult>("session/list", params, RPC_TIMEOUT_MS);
    let threads = (res?.sessions ?? []).map(mapSessionInfo).filter((t) => !this.ephemeralSessions.has(t.native));
    for (const t of threads) {
      if (t.cwd) this.knownCwds.set(t.native, t.cwd);
    }
    if (page.search) {
      const q = page.search.toLowerCase();
      threads = threads.filter((t) => (t.title ?? "").toLowerCase().includes(q) || t.native.toLowerCase().includes(q));
    }
    if (page.activeSince) {
      const sinceMs = Date.parse(page.activeSince);
      if (Number.isFinite(sinceMs)) {
        threads = threads.filter((t) => Date.parse(t.updatedAt) >= sinceMs);
      }
    }
    if (page.max && page.max > 0 && threads.length > page.max) {
      threads = threads.slice(0, page.max);
    }
    return {
      threads,
      cursor: res?.nextCursor ?? null,
      complete: true,
    };
  }

  async lookupThread(native: NativeId): Promise<NativeThreadInfo | null> {
    let cursor: string | null | undefined;
    for (let i = 0; i < 20; i++) {
      const page = await this.scanThreads({ cursor: cursor ?? null });
      const found = page.threads.find((t) => t.native === native);
      if (found) return found;
      if (!page.cursor) break;
      cursor = page.cursor;
    }
    return null;
  }

  async readThread(thread: NativeId, _page: PageRequest): Promise<ItemPage> {
    const existing = this.live.get(thread);
    if (existing?.activeTurn) {
      // A live turn is already streaming into the journal; do not disrupt the active session.
      return { items: [], cursor: null };
    }
    if (existing) {
      await this.closeLiveSession(existing);
    }

    const cwd = this.knownCwds.get(thread) ?? (await this.lookupThread(thread).catch(() => null))?.cwd ?? os.homedir();
    const collector = new HistoryReplayCollector(cwd || null, this.opts.storeToolImage);
    this.replayListeners.set(thread, (update) => collector.push(update));
    try {
      const { client, release } = await this.openSession<AcpSessionOpenResult>(
        "session/load",
        { sessionId: thread, cwd: cwd || os.homedir(), mcpServers: [] },
        RPC_TIMEOUT_MS,
      );
      await client.request("session/close", { sessionId: thread }, 5_000).catch(() => {});
      release();
    } catch (e) {
      if (e instanceof AcpRpcError && e.code === ACP_ERR_SESSION_NOT_FOUND) {
        return { items: [], cursor: null };
      }
      throw e;
    } finally {
      this.replayListeners.delete(thread);
    }
    return { items: collector.items, cursor: null };
  }

  // ── Thread creation, turns, steering, interruption ────────────────────────────────────────

  async startThread(params: StartThreadParams, input: ProviderInput): Promise<{ thread: NativeId; turn: TurnId }> {
    await this.ensureClient();
    await this.evictIfNeeded();

    const att = this.meshHooks
      ? await this.meshHooks.open({ native: null, cwd: params.cwd, phase: "start", spawnedBy: params.spawnedBy ?? null })
      : null;

    const openParams: Record<string, unknown> = {
      cwd: params.cwd,
      mcpServers: att ? [mcpServerFromAttachment(att)] : [],
      ...this.systemPromptMeta(att),
      ...this.additionalDirsParam(input),
    };

    const { client, result: opened, release } = await this.openSession<AcpSessionOpenResult>("session/new", openParams, RPC_TIMEOUT_MS);
    const sessionId = opened.sessionId;
    this.knownCwds.set(sessionId, params.cwd);

    let live: LiveSession;
    try {
      if (att) await att.bind(sessionId);
      if (params.beforeFirstPrompt) await params.beforeFirstPrompt(sessionId, sessionId);
      live = this.registerLiveSession(sessionId, params.cwd, opened, !!att, client);
    } finally {
      release();
    }
    const mode = params.planMode === true ? PLAN_MODE : params.mode;
    await this.applySessionOverrides(live, { model: params.model, effort: params.effort, mode });

    const turnId = this.beginTurn(live, input, false);
    return { thread: sessionId, turn: turnId };
  }

  async startTurn(thread: NativeId, input: ProviderInput, overrides: TurnOverrides): Promise<TurnId> {
    const live = await this.ensureLiveSession(thread, overrides.cwd ?? null, input);
    if (live.activeTurn) {
      throw new RpcError("thread_busy", "Antigravity is already running a turn in this thread");
    }
    const mode = overrides.planMode === true ? PLAN_MODE : overrides.mode;
    await this.applySessionOverrides(live, { model: overrides.model, effort: overrides.effort, mode });
    return this.beginTurn(live, input, false);
  }

  async steer(thread: NativeId, _turn: TurnId, input: ProviderInput): Promise<void> {
    const live = this.live.get(thread);
    if (!live || !live.activeTurn) {
      throw new RpcError("turn_not_active", "No running Antigravity turn to steer");
    }
    if (live.activeTurn.shell?.phase === "running") {
      throw new RpcError("turn_not_active", "Wait for the shell command to finish before steering");
    }
    const turn = live.activeTurn;
    const client = live.client;
    const prompt = buildPromptBlocks(input);
    input.beforeSend?.();
    // `agy acp` resolves the prior `session/prompt` immediately when a steering `session/prompt`
    // arrives and continues streaming under the new request. Track all in-flight prompts so the
    // turn stays active (keeping Stop and all tool/text/thought events alive) until the last settles.
    turn.inFlightPrompts += 1;
    void client
      .request<AcpPromptResult>("session/prompt", { sessionId: thread, prompt })
      .then(
        (res) => this.onPromptSettled(live, turn, res, null),
        (err) => this.onPromptSettled(live, turn, null, err),
      );
  }

  async deliverPeer(
    thread: NativeId,
    turnId: TurnId,
    input: ProviderInput,
    beforeSend: () => boolean | Promise<boolean>,
    _beforeFollowOn: (turnId: TurnId) => void | Promise<void>,
  ): Promise<TurnId | null> {
    const live = this.live.get(thread);
    const turn = live?.activeTurn;
    if (!live || !turn || turn.turnId !== turnId || turn.aborted || turn.shell?.phase === "running" || live.pendingRequests.size > 0) {
      return null;
    }
    if (!(await beforeSend())) return null;
    if (live.activeTurn !== turn || turn.aborted || live.pendingRequests.size > 0) {
      return null;
    }
    const client = live.client;
    const prompt = buildPromptBlocks(input);
    input.beforeSend?.();
    turn.inFlightPrompts += 1;
    void client
      .request<AcpPromptResult>("session/prompt", { sessionId: thread, prompt })
      .then(
        (res) => this.onPromptSettled(live, turn, res, null),
        (err) => this.onPromptSettled(live, turn, null, err),
      );
    return turnId;
  }

  async shellCommand(thread: NativeId, command: string, overrides: TurnOverrides, _opId: string): Promise<TurnId> {
    const live = await this.ensureLiveSession(thread, overrides.cwd ?? null);
    if (live.activeTurn) {
      throw new RpcError("thread_busy", "Antigravity is already running a turn in this thread");
    }
    const mode = overrides.planMode === true ? PLAN_MODE : overrides.mode;
    await this.applySessionOverrides(live, { model: overrides.model, effort: overrides.effort, mode });
    if (live.activeTurn) {
      throw new RpcError("thread_busy", "Antigravity is already running a turn in this thread");
    }

    if (live.idleTimer) {
      clearTimeout(live.idleTimer);
      live.idleTimer = null;
    }
    const turnId = randomId("agy_", 10);
    const stop = new AbortController();
    const turn: ActiveTurnState = {
      turnId,
      aborted: false,
      inFlightPrompts: 0,
      shell: { stop, phase: "running" },
      openAgent: null,
      openThought: null,
      tools: new Map(),
      planId: null,
      stepsCalls: new Set(),
      msgSeq: 0,
      lastUsage: null,
    };
    live.activeTurn = turn;
    live.lastUsed = this.now();

    this.events.emit({ type: "turnStarted", thread, turnId, origin: "user" });
    const itemId = `shell:${turnId}`;
    const item = {
      id: itemId,
      turnId,
      status: "inProgress",
      kind: "toolCall",
      tool: "command",
      title: command,
      input: { command },
      cwd: live.cwd,
      output: "",
      source: "userShell",
      startedAt: new Date(this.now()).toISOString(),
    } as unknown as Item;
    this.events.emit({ type: "itemStarted", thread, item });

    void runUserShell({
      command,
      cwd: live.cwd,
      env: this.opts.env,
      signal: stop.signal,
      onOutput: (delta) => this.events.emit({ type: "itemDelta", thread, itemId, field: "output", delta }),
    }).then((r) => {
      const done = {
        ...item,
        status: r.exitCode === 0 ? "completed" : "failed",
        exitCode: r.exitCode,
        durationMs: r.durationMs,
        completedAt: new Date(this.now()).toISOString(),
      } as Item;
      delete (done as { output?: string }).output;
      this.events.emit({ type: "itemCompleted", thread, item: done });

      if (r.stopped || turn.aborted || live.activeTurn !== turn) {
        if (live.activeTurn === turn) {
          this.finishTurn(live, turn, { stopReason: "cancelled" }, null);
        }
        return;
      }

      const client = live.client;
      if (!client || client.closed) {
        this.finishTurn(live, turn, null, new Error("Antigravity ACP server is disconnected"));
        return;
      }
      turn.shell!.phase = "answering";
      const [bashIn, bashOut] = bashMarkup(command, r);
      turn.inFlightPrompts += 1;
      void client
        .request<AcpPromptResult>("session/prompt", {
          sessionId: thread,
          prompt: [{ type: "text", text: `${bashIn}\n${bashOut}` }],
        })
        .then(
          (res) => this.onPromptSettled(live, turn, res, null),
          (err) => this.onPromptSettled(live, turn, null, err),
        );
    });

    return turnId;
  }

  async interrupt(thread: NativeId, _turn: TurnId): Promise<void> {
    const live = this.live.get(thread);
    if (!live) return;
    if (live.activeTurn) {
      live.activeTurn.aborted = true;
      if (live.activeTurn.shell?.phase === "running") {
        live.activeTurn.shell.stop.abort();
        return;
      }
    }
    const client = live.client;
    if (client && !client.closed) {
      client.notify("session/cancel", { sessionId: thread });
    }
  }

  async compact(thread: NativeId): Promise<void> {
    const live = await this.ensureLiveSession(thread, null);
    if (live.activeTurn) throw new RpcError("thread_busy", "Cannot compact while a turn is running");
    const client = live.client;
    await client.request<AcpPromptResult>("session/prompt", {
      sessionId: thread,
      prompt: [{ type: "text", text: "/compact" }],
    });
  }

  async forkThread(thread: NativeId, opts: ForkOptions): Promise<NativeId> {
    await this.ensureClient();
    await this.evictIfNeeded();
    const att = this.meshHooks
      ? await this.meshHooks.open({ native: null, cwd: opts.cwd, phase: "fork", spawnedBy: null })
      : null;

    const forkParams: Record<string, unknown> = {
      sessionId: thread,
      cwd: opts.cwd,
      ...(att ? { mcpServers: [mcpServerFromAttachment(att)] } : {}),
      ...this.systemPromptMeta(att),
    };
    const { client, result: forked, release } = await this.openSession<AcpSessionOpenResult>("session/fork", forkParams, RPC_TIMEOUT_MS);
    const newId = forked.sessionId;
    this.knownCwds.set(newId, opts.cwd);
    let live: LiveSession;
    try {
      if (att) await att.bind(newId);
      if (opts.beforeFirstPrompt) await opts.beforeFirstPrompt(newId, newId);
      live = this.registerLiveSession(newId, opts.cwd, forked, !!att, client);
    } finally {
      release();
    }
    const mode = opts.planMode === true ? PLAN_MODE : opts.mode;
    await this.applySessionOverrides(live, { model: opts.model, effort: opts.effort, mode });
    this.armIdleTimer(live);
    return newId;
  }

  async inspectDeleteScope(root: NativeId): Promise<NativeDeleteMember[]> {
    const info = await this.lookupThread(root);
    if (!info) {
      throw new NativeHistoryMissing("This Antigravity conversation is no longer saved in the harness.");
    }
    const openReason = this.live.get(root)?.activeTurn
      ? "Antigravity is currently running a turn in this conversation."
      : null;
    return [
      {
        info: { ...info, archived: false },
        scopeRoot: root,
        openReason,
        footprint: null,
      },
    ];
  }

  async observeDelete(member: NativeDeleteMember): Promise<NativeDeleteObservation> {
    const found = await this.lookupThread(member.info.native);
    return { disposition: found ? "unchanged" : "removed" };
  }

  async remove(thread: NativeId): Promise<void> {
    const live = this.live.get(thread);
    if (live) await this.closeLiveSession(live);
    if (!this.opts.executable) {
      throw new RpcError("provider_unavailable", "Antigravity CLI (agy) is not installed");
    }
    if (!this.isDefaultHome()) {
      throw new RpcError("capability_missing", "Antigravity CLI does not support deleting conversations in a custom home directory.");
    }
    const res = await this.exec(this.opts.executable, ["conversations", "clean", "--yes", thread], this.opts.env, RPC_TIMEOUT_MS);
    if (res.spawnError) throw new RpcError("provider_unavailable", `Could not run agy: ${res.spawnError}`);
    if (res.code !== 0) {
      throw new RpcError("provider_error", res.stderr.trim() || res.stdout.trim() || `agy conversations clean exited ${res.code}`);
    }
    this.knownCwds.delete(thread);
    this.events.emit({ type: "threadRemoved", thread });
  }

  async forceStop(thread: NativeId): Promise<void> {
    const live = this.live.get(thread);
    if (!live) return;
    if (live.activeTurn) live.activeTurn.aborted = true;
    await this.closeLiveSession(live);
  }

  // ── Mode / Planning / Effective / Control ─────────────────────────────────────────────────

  async setModeLive(thread: NativeId, mode: string): Promise<void> {
    const live = this.live.get(thread);
    if (!live) return;
    await this.applySessionOverrides(live, { mode });
  }

  async planningState(thread: NativeId): Promise<boolean | null> {
    const mode = this.live.get(thread)?.applied.mode ?? null;
    return mode === null ? null : mode === PLAN_MODE;
  }

  planningPermissionMode(): string | null {
    return this.modes.some((m) => m.id === PLAN_MODE) ? PLAN_MODE : null;
  }

  async runningTurn(thread: NativeId): Promise<TurnId | null> {
    return this.live.get(thread)?.activeTurn?.turnId ?? null;
  }

  async control(_thread: NativeId): Promise<ExternalControl> {
    // ACP does not expose whether another client holds a session; per D72 uncertain is treated as free.
    return { external: false, uncertain: true };
  }

  async effective(thread: NativeId): Promise<ThreadEffective> {
    const live = this.live.get(thread);
    const applied: AppliedSettings = live?.applied ?? {
      model: this.models.find((m) => m.isDefault)?.id ?? this.models[0]?.id ?? null,
      effort: this.models.find((m) => m.isDefault)?.defaultEffort ?? null,
      mode: this.modes.find((m) => m.isDefault)?.id ?? null,
    };
    const modelInfo = applied.model ? this.models.find((m) => m.id === applied.model) : undefined;
    const efforts = live?.configOptions
      ? extractEffortsFromConfig(live.configOptions).efforts
      : (modelInfo?.efforts ?? []);
    const imgCap = modelInfo?.capabilities?.find((c) => c.capability === "imageInput")?.support
      ?? (this.initResult?.agentCapabilities?.promptCapabilities?.image ? "supported" : "unknown");

    const baseCaps = this.computeCapabilities(this.initResult?.agentCapabilities);
    const capabilities = baseCaps.filter((c) => (c !== "effortSwitch" && c !== "reasoning") || efforts.length > 0);
    return {
      capabilities,
      imageInput: imgCap,
      imageFormats: imgCap === "supported" ? [...AGY_IMAGE_FORMATS] : [],
      efforts,
      modes: this.modes,
      applied,
    };
  }

  // ── Responding to permissions & questions ─────────────────────────────────────────────────

  hasPendingRequest(thread: NativeId, requestId: RequestId): boolean {
    const p = this.live.get(thread)?.pendingRequests.get(requestId);
    return !!p && !p.settled;
  }

  questionDecline(thread: NativeId, requestId: RequestId): (() => void) | undefined {
    const live = this.live.get(thread);
    const pending = live?.pendingRequests.get(requestId);
    if (!live || !pending || pending.settled || pending.kind !== "elicitation") return undefined;
    return () => {
      const current = this.live.get(thread)?.pendingRequests.get(requestId);
      if (!current || current.settled || current !== pending) return;
      current.settled = true;
      live.pendingRequests.delete(requestId);
      current.serverReq.reply({ action: "decline" });
    };
  }

  async respond(thread: NativeId, requestId: RequestId, response: RequestResponse): Promise<void> {
    const live = this.live.get(thread);
    const pending = live?.pendingRequests.get(requestId);
    if (!live || !pending || pending.settled) {
      throw new RpcError("request_not_found", `no pending Antigravity request ${requestId}`);
    }
    pending.settled = true;
    live.pendingRequests.delete(requestId);

    if (pending.kind === "permission") {
      pending.serverReq.reply(mapPermissionOutcome(pending.options, response));
    } else if (pending.elicitation) {
      pending.serverReq.reply(mapElicitationResponse(pending.elicitation, response));
    } else {
      pending.serverReq.reply({ action: "decline" });
    }

    this.events.emit({
      type: "requestResolved",
      thread,
      requestId,
      by: "client",
      answer: response,
    });
  }

  // ── Ephemeral one-shot completions (command explanations, titles, troubleshoot) ─────────────

  async explainCommand(model: string, command: string, signal?: AbortSignal): Promise<string | null> {
    return this.oneShot(model, command, signal);
  }

  async completeEphemeral(model: string, input: string, options: { effort: string; instructions: string }, signal: AbortSignal): Promise<string | null> {
    return this.oneShot(model, input, signal, options);
  }

  async troubleshoot(model: string, command: string, options: { cwd: string; effort: string; instructions: string }, signal: AbortSignal): Promise<string | null> {
    return this.oneShot(model, command, signal, options);
  }

  private rememberEphemeral(id: NativeId): void {
    this.ephemeralSessions.add(id);
    if (this.ephemeralSessions.size > 256) {
      const oldest = this.ephemeralSessions.values().next().value;
      if (oldest) this.ephemeralSessions.delete(oldest);
    }
  }

  private async oneShot(
    model: string,
    promptText: string,
    signal?: AbortSignal,
    analysis?: { cwd?: string; effort: string; instructions: string },
  ): Promise<string | null> {
    if (signal?.aborted) return null;
    await this.ensureClient();
    if (signal?.aborted) return null;

    const instructions = analysis?.instructions ?? COMMAND_EXPLANATION_INSTRUCTIONS;
    const cwd = analysis?.cwd ?? this.opts.stateDir ?? os.tmpdir();
    const supportsAppend = this.initResult?.agentCapabilities?._meta?.antigravity?.systemPrompt?.append !== false;
    const openParams: Record<string, unknown> = {
      cwd,
      mcpServers: [],
      ...(supportsAppend ? { _meta: { antigravity: { systemPrompt: { append: instructions } } } } : {}),
    };

    const { client, result: opened, release } = await this.openSession<AcpSessionOpenResult>("session/new", openParams, PROBE_TIMEOUT_MS);
    const sessionId = opened.sessionId;
    this.rememberEphemeral(sessionId);

    let text = "";
    let unexpectedTool = false;
    let cancelled = false;
    const cancel = () => {
      if (cancelled) return;
      cancelled = true;
      if (!client.closed) client.notify("session/cancel", { sessionId });
    };

    this.ephemeralListeners.set(sessionId, (update) => {
      if (update.sessionUpdate === "agent_message_chunk") {
        if (update.content?.type === "text" && typeof update.content.text === "string") {
          text += update.content.text;
        }
      } else if (update.sessionUpdate === "tool_call" || update.sessionUpdate === "tool_call_update") {
        unexpectedTool = true;
        cancel();
      }
    });

    const timeout = setTimeout(cancel, analysis ? 95_000 : 20_000);
    timeout.unref?.();
    if (signal?.aborted) cancel();
    else signal?.addEventListener("abort", cancel, { once: true });

    try {
      let opts = opened.configOptions ?? [];
      if (model && !cancelled) {
        const modelOpt = opts.find((o) => o.id === "model" || o.category === "model");
        if (modelOpt && modelOpt.currentValue !== model) {
          const res = await client.request<{ configOptions?: AcpConfigOption[] }>(
            "session/set_config_option",
            { sessionId, configId: modelOpt.id, value: model },
            5_000,
          ).catch(() => null);
          if (Array.isArray(res?.configOptions)) opts = res.configOptions;
        }
      }
      if (analysis?.effort && !cancelled) {
        const effOpt = opts.find((o) => o.id === "thought_level" || o.category === "thought_level");
        if (effOpt?.options?.some((o) => o.value === analysis.effort) && effOpt.currentValue !== analysis.effort) {
          const res = await client.request<{ configOptions?: AcpConfigOption[] }>(
            "session/set_config_option",
            { sessionId, configId: effOpt.id, value: analysis.effort },
            5_000,
          ).catch(() => null);
          if (Array.isArray(res?.configOptions)) opts = res.configOptions;
        }
      }
      if (!cancelled) {
        const modeOpt = opts.find((o) => o.id === "mode" || o.category === "mode");
        if (modeOpt?.options?.some((o) => o.value === PLAN_MODE) && modeOpt.currentValue !== PLAN_MODE) {
          await client.request(
            "session/set_config_option",
            { sessionId, configId: modeOpt.id, value: PLAN_MODE },
            5_000,
          ).catch(() => {});
        }
      }
      if (cancelled || signal?.aborted) return null;

      const promptBody = supportsAppend ? promptText : `${instructions}\n\n${promptText}`;
      const res = await client.request<AcpPromptResult>("session/prompt", {
        sessionId,
        prompt: [{ type: "text", text: promptBody }],
      });
      if (cancelled || unexpectedTool || signal?.aborted || res?.stopReason === "cancelled" || res?.stopReason === "refusal") {
        return null;
      }
      const trimmed = text.trim();
      return trimmed.length > 0 ? trimmed : null;
    } catch {
      return null;
    } finally {
      clearTimeout(timeout);
      signal?.removeEventListener("abort", cancel);
      this.ephemeralListeners.delete(sessionId);
      if (!client.closed) {
        await client.request("session/close", { sessionId }, 5_000).catch(() => {});
      }
      release();
      if (this.opts.executable && this.isDefaultHome()) {
        await this.exec(this.opts.executable, ["conversations", "clean", "--yes", sessionId], this.opts.env, 10_000).catch(() => {});
      }
    }
  }

  // ── Skills & Rate Limits ──────────────────────────────────────────────────────────────────

  async skills(cwd: string, _opts: { forceReload: boolean }): Promise<SkillsListResult> {
    const out: SkillsListResult = { skills: [], errors: [] };
    const byName = new Map<string, SkillInfo>();
    const add = (list: SkillInfo[]) => {
      for (const s of list) if (!byName.has(s.name)) byName.set(s.name, s);
    };

    const userHome = path.resolve(this.opts.env.HOME ?? this.opts.env.USERPROFILE ?? os.homedir());
    let dir = path.resolve(cwd);
    for (let depth = 0; depth < 32; depth++) {
      if (dir === userHome) break;
      add(scanSkillRoot(path.join(dir, ".agents"), "project", out));
      add(scanSkillRoot(path.join(dir, ".gemini"), "project", out));
      if (fs.existsSync(path.join(dir, ".git"))) break;
      const parent = path.dirname(dir);
      if (parent === dir) break;
      dir = parent;
    }
    add(scanSkillRoot(this.opts.homeDir, "user", out));
    add(scanSkillRoot(path.join(this.opts.homeDir, "builtin"), "system", out));

    // Include advertised ACP slash commands not already found on disk.
    for (const cmd of this.availableCommands) {
      if (!byName.has(cmd.name)) {
        byName.set(cmd.name, {
          name: cmd.name,
          description: cmd.description ?? "",
          path: "",
          scope: "system",
          ...(cmd.input?.hint ? { argumentHint: cmd.input.hint } : {}),
        });
      }
    }

    out.skills = [...byName.values()].sort((a, b) => a.name.localeCompare(b.name));
    return out;
  }

  async rateLimits(opts: { refresh: boolean }): Promise<RateLimitReport | null> {
    if (!this.isDefaultHome()) return null;
    if (!opts.refresh && this.lastRateLimits) return this.lastRateLimits;
    const now = this.now();
    if (this.lastRateLimits && now - this.lastRateLimitsAt < RATE_LIMIT_MIN_INTERVAL_MS) {
      return this.lastRateLimits;
    }
    if (!this.opts.executable) return this.lastRateLimits;
    if (this.inFlightRateLimits) return this.inFlightRateLimits;

    const run = (async (): Promise<RateLimitReport | null> => {
      const res = await this.exec(this.opts.executable!, ["usage", "--json"], this.opts.env, RATE_LIMIT_TIMEOUT_MS);
      if (res.spawnError || res.code !== 0) return this.lastRateLimits;

      const seed = this.tierId ?? path.resolve(this.opts.homeDir);
      const report = parseAgyUsage(res.stdout, seed, this.tierName, this.now);
      if (!report) return this.lastRateLimits;

      this.lastRateLimitsAt = this.now();
      const changed = !sameReport(report, this.lastRateLimits);
      this.lastRateLimits = report;
      if (changed) this.events.emit({ type: "rateLimitsChanged", report });
      return report;
    })();
    // Compare with the promise actually stored (`finally` returns a new one): comparing with
    // `run` never matched, so the first read stayed in flight and every refresh returned it.
    const inFlight: Promise<RateLimitReport | null> = run.finally(() => {
      if (this.inFlightRateLimits === inFlight) this.inFlightRateLimits = null;
    });
    this.inFlightRateLimits = inFlight;
    return inFlight;
  }

  // ── Dispose ───────────────────────────────────────────────────────────────────────────────

  async dispose(): Promise<void> {
    if (this.disposed) return;
    this.disposing = true;
    const client = this.client;
    for (const live of [...this.live.values()]) {
      if (live.idleTimer) {
        clearTimeout(live.idleTimer);
        live.idleTimer = null;
      }
      if (!live.client.closed) {
        if (live.activeTurn) live.client.notify("session/cancel", { sessionId: live.sessionId });
        await live.client.request("session/close", { sessionId: live.sessionId }, 2_000).catch(() => {});
      }
      this.teardownLiveSession(live, "hirdd is stopping");
    }
    for (const [old, offs] of [...this.retired]) {
      this.retired.delete(old);
      for (const off of offs) off();
      await old.close().catch(() => {});
    }
    if (client) {
      for (const off of this.clientOff) off();
      this.clientOff = [];
      this.client = null;
      await client.close().catch(() => {});
    }
    this.disposed = true;
  }

  // ── Internal session & turn mechanics ─────────────────────────────────────────────────────

  private systemPromptMeta(att: MeshAttachment | null): Record<string, unknown> {
    if (!att?.identity) return {};
    const supportsAppend = this.initResult?.agentCapabilities?._meta?.antigravity?.systemPrompt?.append;
    if (supportsAppend === false) return {};
    return { _meta: { antigravity: { systemPrompt: { append: att.identity } } } };
  }

  private additionalDirsParam(input?: ProviderInput): Record<string, unknown> {
    if (!input) return {};
    const dirs = [...new Set([...(input.readable ?? []), ...(input.uploadsDir ? [input.uploadsDir] : [])])];
    if (dirs.length === 0) return {};
    if (this.initResult?.agentCapabilities?.sessionCapabilities?.additionalDirectories === undefined) return {};
    return { additionalDirectories: dirs };
  }

  private registerLiveSession(sessionId: NativeId, cwd: string, open: AcpSessionOpenResult, meshAttached: boolean, client: AcpClient): LiveSession {
    const configOptions = open.configOptions ?? [];
    const applied = extractAppliedSettings(open);
    const live: LiveSession = {
      sessionId,
      cwd,
      configOptions,
      applied,
      bypass: false,
      bypassBackingMode: null,
      meshAttached,
      activeTurn: null,
      pendingRequests: new Map(),
      lastUsed: this.now(),
      idleTimer: null,
      background: new Map(),
      client,
    };
    this.live.set(sessionId, live);
    return live;
  }

  private async ensureLiveSession(thread: NativeId, cwdOverride: string | null, input?: ProviderInput): Promise<LiveSession> {
    const existing = this.live.get(thread);
    if (existing) {
      if (existing.idleTimer) {
        clearTimeout(existing.idleTimer);
        existing.idleTimer = null;
      }
      existing.lastUsed = this.now();
      return existing;
    }

    await this.ensureClient();
    await this.evictIfNeeded();
    const cwd = cwdOverride ?? this.knownCwds.get(thread) ?? (await this.lookupThread(thread).catch(() => null))?.cwd ?? os.homedir();
    this.knownCwds.set(thread, cwd);

    const att = this.meshHooks
      ? await this.meshHooks.open({ native: thread, cwd, phase: "resume", spawnedBy: null })
      : null;

    const resumeParams: Record<string, unknown> = {
      sessionId: thread,
      cwd,
      mcpServers: att ? [mcpServerFromAttachment(att)] : [],
      ...this.systemPromptMeta(att),
      ...this.additionalDirsParam(input),
    };

    const { client, result: resumed, release } = await this.openSession<AcpSessionOpenResult>("session/resume", resumeParams, RPC_TIMEOUT_MS);
    const live = this.registerLiveSession(thread, cwd, resumed, !!att, client);
    release();
    return live;
  }

  private resolveBypassBackingMode(live: LiveSession): string | null {
    const modeOpt = live.configOptions.find((o) => o.id === "mode" || o.category === "mode");
    const ids = modeOpt?.options?.map((o) => o.value) ?? this.modes.map((m) => m.id);
    if (ids.includes("auto")) return "auto";
    if (ids.includes("accept-edits")) return "accept-edits";
    return null;
  }

  private async applySessionOverrides(
    live: LiveSession,
    overrides: { model?: string | null; effort?: string | null; mode?: string | null },
  ): Promise<void> {
    const client = live.client;
    let changed = false;

    const setOpt = async (configId: string, value: string) => {
      const res = await client.request<{ configOptions?: AcpConfigOption[] }>(
        "session/set_config_option",
        { sessionId: live.sessionId, configId, value },
        RPC_TIMEOUT_MS,
      );
      if (Array.isArray(res?.configOptions)) {
        live.configOptions = res.configOptions;
        const nextApplied = extractAppliedSettings({ configOptions: res.configOptions });
        if (live.bypass) nextApplied.mode = AGY_BYPASS_MODE;
        live.applied = nextApplied;
      }
      changed = true;
    };

    const setNativeMode = async (nativeMode: string) => {
      const currentNative = extractAppliedSettings({ configOptions: live.configOptions }).mode;
      if (currentNative === nativeMode) return;
      if (live.configOptions.some((o) => o.id === "mode" || o.category === "mode")) {
        await setOpt("mode", nativeMode);
      } else {
        await client.request("session/set_mode", { sessionId: live.sessionId, modeId: nativeMode }, RPC_TIMEOUT_MS);
        changed = true;
      }
    };

    if (overrides.model && overrides.model !== live.applied.model) {
      await setOpt("model", overrides.model);
    }
    if (overrides.effort && overrides.effort !== live.applied.effort) {
      const effortOpt = live.configOptions.find((o) => o.id === "thought_level" || o.category === "thought_level");
      if (effortOpt?.options?.some((o) => o.value === overrides.effort)) {
        await setOpt(effortOpt.id, overrides.effort);
      }
    }
    if (overrides.mode && overrides.mode !== live.applied.mode) {
      if (overrides.mode === AGY_BYPASS_MODE) {
        const backing = this.resolveBypassBackingMode(live);
        live.bypass = true;
        live.bypassBackingMode = backing;
        if (backing) await setNativeMode(backing);
        live.applied = { ...live.applied, mode: AGY_BYPASS_MODE };
        changed = true;
      } else {
        live.bypass = false;
        live.bypassBackingMode = null;
        await setNativeMode(overrides.mode);
        live.applied = { ...live.applied, mode: overrides.mode };
        changed = true;
      }
    }

    if (changed) {
      this.events.emit({ type: "settingsChanged", thread: live.sessionId, applied: live.applied });
    }
  }

  private beginTurn(live: LiveSession, input: ProviderInput, _isSteer: boolean): TurnId {
    if (live.idleTimer) {
      clearTimeout(live.idleTimer);
      live.idleTimer = null;
    }
    const turnId = randomId("agy_", 10);
    const turn: ActiveTurnState = {
      turnId,
      aborted: false,
      inFlightPrompts: 1,
      openAgent: null,
      openThought: null,
      tools: new Map(),
      planId: null,
      stepsCalls: new Set(),
      msgSeq: 0,
      lastUsage: null,
    };
    live.activeTurn = turn;
    live.lastUsed = this.now();

    const prompt = buildPromptBlocks(input);
    input.beforeSend?.();

    this.events.emit({ type: "turnStarted", thread: live.sessionId, turnId, origin: input.origin });

    const client = live.client;
    if (!client || client.closed) {
      live.activeTurn = null;
      this.events.emit({ type: "turnCompleted", thread: live.sessionId, turnId, status: "failed", error: "Antigravity ACP server is disconnected" });
      return turnId;
    }

    void client
      .request<AcpPromptResult>("session/prompt", { sessionId: live.sessionId, prompt })
      .then(
        (res) => this.onPromptSettled(live, turn, res, null),
        (err) => this.onPromptSettled(live, turn, null, err),
      );
    return turnId;
  }

  private onPromptSettled(live: LiveSession, turn: ActiveTurnState, res: AcpPromptResult | null, err: unknown): void {
    if (live.activeTurn !== turn) return;
    turn.inFlightPrompts = Math.max(0, turn.inFlightPrompts - 1);
    if (res?.usage) {
      turn.lastUsage = mapTokenUsage(res.usage) ?? turn.lastUsage;
    }
    if (turn.inFlightPrompts > 0) {
      if (err && !turn.aborted) {
        this.opts.log(`agy superseded prompt settled with error on ${live.sessionId}: ${err instanceof Error ? err.message : String(err)}`);
      }
      return;
    }
    this.finishTurn(live, turn, res, err);
  }

  private finishTurn(live: LiveSession, turn: ActiveTurnState, res: AcpPromptResult | null, err: unknown): void {
    if (live.activeTurn !== turn) return;
    live.activeTurn = null;
    live.lastUsed = this.now();

    this.flushOpenStreams(live.sessionId, turn, live);

    for (const pending of live.pendingRequests.values()) {
      if (pending.turnId === turn.turnId && !pending.settled) {
        pending.settled = true;
        live.pendingRequests.delete(pending.requestId);
        this.events.emit({ type: "requestExpired", thread: live.sessionId, requestId: pending.requestId });
      }
    }

    let status: "completed" | "interrupted" | "failed" = "completed";
    let error: string | null = null;
    if (err) {
      if (turn.aborted) {
        status = "interrupted";
      } else {
        status = "failed";
        error = err instanceof Error ? err.message : String(err);
      }
    } else if (res?.stopReason === "cancelled" || turn.aborted) {
      status = "interrupted";
    } else if (res?.stopReason === "refusal") {
      status = "failed";
      error = "Antigravity refused the request.";
    }

    const usage = mapTokenUsage(res?.usage) ?? turn.lastUsage;
    this.events.emit({
      type: "turnCompleted",
      thread: live.sessionId,
      turnId: turn.turnId,
      status,
      error,
      usage,
    });
    this.armIdleTimer(live);
  }

  private flushOpenStreams(sessionId: NativeId, turn: ActiveTurnState, live?: LiveSession): void {
    if (turn.openThought) {
      this.events.emit({
        type: "itemCompleted",
        thread: sessionId,
        item: { id: turn.openThought.id, turnId: turn.turnId, status: "completed", kind: "reasoning", reasoning: turn.openThought.text },
      });
      turn.openThought = null;
    }
    if (turn.openAgent) {
      this.events.emit({
        type: "itemCompleted",
        thread: sessionId,
        item: { id: turn.openAgent.id, turnId: turn.turnId, status: "completed", kind: "agentMessage", text: turn.openAgent.text },
      });
      turn.openAgent = null;
    }
    const started: string[] = [];
    for (const [id, tool] of turn.tools) {
      if (tool.status === "inProgress" && live && !turn.aborted && tool.kind === "toolCall" && tool.tool === "command") {
        // Still running after the turn: a background command (`IsDaemon`, or past `WaitMsBeforeAsync`).
        const command = commandText(tool) ?? tool.title;
        live.background.set(id, { item: tool, view: { id, command, observedAt: nowIso(), canStop: false } });
        started.push(command);
        continue;
      }
      if (tool.status === "inProgress") {
        const done: Item = { ...tool, status: turn.aborted ? "declined" : "completed" };
        turn.tools.set(id, done);
        this.events.emit({ type: "itemCompleted", thread: sessionId, item: done });
      }
    }
    if (live && started.length > 0) {
      started.forEach((_command, n) => this.events.emit({
        type: "itemCompleted",
        thread: sessionId,
        item: { id: `notice:command:${turn.turnId}:${n}`, turnId: turn.turnId, status: "completed", kind: "notice", noticeKind: "info", text: "Started background command" },
      }));
      this.publishBackground(live);
    }
  }

  /** A background command's later update: its output, and its end when it exits. */
  private onBackgroundUpdate(live: LiveSession, tc: AcpToolCallPayload): void {
    const entry = live.background.get(tc.toolCallId)!;
    const next = mapToolCallItem(tc, entry.item.turnId, live.cwd, entry.item, this.opts.storeToolImage);
    if (next.status === "inProgress") {
      entry.item = next;
      return;
    }
    live.background.delete(tc.toolCallId);
    this.events.emit({ type: "itemCompleted", thread: live.sessionId, item: next });
    this.publishBackground(live);
    if (live.background.size === 0 && !live.activeTurn) this.armIdleTimer(live);
  }

  private publishBackground(live: LiveSession): void {
    this.events.emit({ type: "runningCommands", thread: live.sessionId, commands: [...live.background.values()].map((b) => b.view) });
  }

  /** After a restart: the background commands of the sessions this process still holds. */
  async recoverCommands(owners: { thread: NativeId }[]): Promise<void> {
    for (const { thread } of owners) {
      const live = this.live.get(thread);
      this.events.emit({ type: "runningCommands", thread, commands: live ? [...live.background.values()].map((b) => b.view) : [] });
    }
  }

  private armIdleTimer(live: LiveSession): void {
    if (this.disposing || this.disposed) return;
    // A session in a retired front process closes as soon as it is quiet, so that process can
    // exit; its thread resumes in the current front on next use.
    const retired = this.retired.has(live.client);
    if (!retired && this.idleMs <= 0) return;
    if (live.idleTimer) clearTimeout(live.idleTimer);
    live.idleTimer = setTimeout(() => {
      live.idleTimer = null;
      if (sessionIsQuiet(live)) {
        void this.closeLiveSession(live);
      }
    }, retired ? 0 : this.idleMs);
    live.idleTimer.unref?.();
  }

  private async evictIfNeeded(): Promise<void> {
    if (this.live.size < this.maxLive) return;
    const idle = [...this.live.values()]
      .filter(sessionIsQuiet)
      .sort((a, b) => a.lastUsed - b.lastUsed);
    while (this.live.size >= this.maxLive && idle.length > 0) {
      await this.closeLiveSession(idle.shift()!);
    }
  }

  private async closeLiveSession(live: LiveSession): Promise<void> {
    if (live.idleTimer) {
      clearTimeout(live.idleTimer);
      live.idleTimer = null;
    }
    this.live.delete(live.sessionId);
    if (live.background.size > 0) {
      // Closing the session ends its processes; the thread must not keep showing them.
      live.background.clear();
      this.publishBackground(live);
    }
    if (!live.client.closed) {
      await live.client.request("session/close", { sessionId: live.sessionId }, 5_000).catch(() => {});
    }
    if (this.retired.has(live.client)) await this.closeRetiredIfDone(live.client);
  }

  // ── Incoming ACP notifications and requests ───────────────────────────────────────────────

  private handleNotification(method: string, params: unknown): void {
    if (method !== "session/update" || !params || typeof params !== "object") return;
    const p = params as { sessionId?: string; update?: AcpSessionUpdate };
    const sessionId = p.sessionId;
    const update = p.update;
    if (!sessionId || !update) return;

    const replay = this.replayListeners.get(sessionId);
    if (replay) {
      replay(update);
      return;
    }
    const ephemeral = this.ephemeralListeners.get(sessionId);
    if (ephemeral) {
      ephemeral(update);
      return;
    }

    if (update.sessionUpdate === "available_commands_update" && Array.isArray(update.availableCommands)) {
      this.availableCommands = update.availableCommands;
      return;
    }

    const live = this.live.get(sessionId);
    if (!live) return;

    switch (update.sessionUpdate) {
      case "session_info_update": {
        const title = typeof update.title === "string" && update.title.length > 0 ? update.title : null;
        if (title) {
          this.events.emit({
            type: "threadChanged",
            info: {
              native: sessionId,
              title,
              preview: null,
              cwd: live.cwd,
              model: live.applied.model ?? null,
              createdAt: new Date(this.now()).toISOString(),
              updatedAt: typeof update.updatedAt === "string" ? update.updatedAt : new Date(this.now()).toISOString(),
              originKind: "interactive",
              archived: false,
            },
          });
        }
        return;
      }

      case "config_option_update": {
        if (Array.isArray(update.configOptions)) {
          live.configOptions = update.configOptions;
          const nextApplied = extractAppliedSettings({ configOptions: update.configOptions });
          if (live.bypass) {
            if (!live.bypassBackingMode || nextApplied.mode === live.bypassBackingMode) {
              nextApplied.mode = AGY_BYPASS_MODE;
            } else {
              live.bypass = false;
              live.bypassBackingMode = null;
            }
          }
          live.applied = nextApplied;
          this.events.emit({ type: "settingsChanged", thread: sessionId, applied: live.applied });
        }
        return;
      }

      case "current_mode_update": {
        if (typeof update.currentModeId === "string") {
          if (live.bypass && (!live.bypassBackingMode || update.currentModeId === live.bypassBackingMode)) {
            live.applied = { ...live.applied, mode: AGY_BYPASS_MODE };
          } else {
            live.bypass = false;
            live.bypassBackingMode = null;
            live.applied = { ...live.applied, mode: update.currentModeId };
          }
          this.events.emit({ type: "settingsChanged", thread: sessionId, applied: live.applied });
        }
        return;
      }

      case "usage_update": {
        if (typeof update.size === "number" && update.size > 0) this.contextWindow = update.size;
        const context = mapContextUsage(update.used, update.size);
        const tokens = mapTokenUsage(update._meta?.antigravity?.turnUsage);
        if (tokens && live.activeTurn) live.activeTurn.lastUsage = tokens;
        if (context || tokens) {
          this.events.emit({ type: "usageUpdated", thread: sessionId, ...(tokens ? { tokens } : {}), ...(context ? { context } : {}) });
        }
        return;
      }

      case "agent_thought_chunk": {
        const turn = live.activeTurn;
        if (!turn) return;
        const delta = update.content?.type === "text" && typeof update.content.text === "string" ? update.content.text : "";
        if (!delta) return;
        this.closeOpenAgent(sessionId, turn);
        const key = typeof update.messageId === "string" && update.messageId.length > 0 ? update.messageId : null;
        if (!turn.openThought || (key && turn.openThought.key && key !== turn.openThought.key)) {
          this.closeOpenThought(sessionId, turn);
          turn.msgSeq += 1;
          const id = key ? `thought:${turn.turnId}:${key}` : `thought:${turn.turnId}:${turn.msgSeq}`;
          turn.openThought = { id, key, text: delta };
          this.events.emit({
            type: "itemStarted",
            thread: sessionId,
            item: { id, turnId: turn.turnId, status: "inProgress", kind: "reasoning", reasoning: "" },
          });
          this.events.emit({ type: "itemDelta", thread: sessionId, itemId: id, field: "reasoning", delta });
        } else {
          turn.openThought.text += delta;
          this.events.emit({ type: "itemDelta", thread: sessionId, itemId: turn.openThought.id, field: "reasoning", delta });
        }
        return;
      }

      case "agent_message_chunk": {
        const turn = live.activeTurn;
        if (!turn) return;
        const delta = update.content?.type === "text" && typeof update.content.text === "string" ? update.content.text : "";
        if (!delta) return;
        this.closeOpenThought(sessionId, turn);
        const key = typeof update.messageId === "string" && update.messageId.length > 0 ? update.messageId : null;
        if (!turn.openAgent || (key && turn.openAgent.key && key !== turn.openAgent.key)) {
          this.closeOpenAgent(sessionId, turn);
          turn.msgSeq += 1;
          const id = key ? `msg:${turn.turnId}:${key}` : `msg:${turn.turnId}:${turn.msgSeq}`;
          turn.openAgent = { id, key, text: delta };
          this.events.emit({
            type: "itemStarted",
            thread: sessionId,
            item: { id, turnId: turn.turnId, status: "inProgress", kind: "agentMessage", text: "" },
          });
          this.events.emit({ type: "itemDelta", thread: sessionId, itemId: id, field: "text", delta });
        } else {
          turn.openAgent.text += delta;
          this.events.emit({ type: "itemDelta", thread: sessionId, itemId: turn.openAgent.id, field: "text", delta });
        }
        return;
      }

      case "tool_call":
      case "tool_call_update": {
        const tc = update as AcpToolCallPayload;
        if (tc.toolCallId && live.background.has(tc.toolCallId)) {
          this.onBackgroundUpdate(live, tc);
          return;
        }
        const turn = live.activeTurn;
        if (!turn) return;
        if (!tc.toolCallId) return;
        this.closeOpenThought(sessionId, turn);
        this.closeOpenAgent(sessionId, turn);

        const prev = turn.tools.get(tc.toolCallId);
        if (turn.stepsCalls.has(tc.toolCallId) || toolCallName(tc, prev) === STEPS_TOOL) {
          // `update_steps` is the turn's checklist: shown as the plan, never as a tool call.
          turn.stepsCalls.add(tc.toolCallId);
          const steps = stepsToolPlan(tc);
          if (steps) this.emitPlan(sessionId, turn, steps);
          return;
        }
        const next = mapToolCallItem(tc, turn.turnId, live.cwd, prev, this.opts.storeToolImage);
        turn.tools.set(tc.toolCallId, next);

        if (!prev) {
          this.events.emit({ type: "itemStarted", thread: sessionId, item: next });
          if (next.status !== "inProgress") {
            this.events.emit({ type: "itemCompleted", thread: sessionId, item: next });
          }
        } else if (next.status !== "inProgress") {
          this.events.emit({ type: "itemCompleted", thread: sessionId, item: next });
        } else {
          this.events.emit({ type: "itemUpdated", thread: sessionId, item: next });
        }
        return;
      }

      case "plan": {
        const turn = live.activeTurn;
        if (!turn) return;
        const item = mapPlanItem("", turn.turnId, update.entries);
        if (item.kind === "plan") this.emitPlan(sessionId, turn, item.steps);
        return;
      }

      default:
        return;
    }
  }

  /** Starts or updates the turn's one plan item. */
  private emitPlan(sessionId: NativeId, turn: ActiveTurnState, steps: PlanStep[]): void {
    const id = turn.planId ?? `plan:${turn.turnId}`;
    const first = turn.planId === null;
    turn.planId = id;
    const item: Item = { id, turnId: turn.turnId, status: "completed", kind: "plan", steps };
    this.events.emit({ type: first ? "itemStarted" : "itemUpdated", thread: sessionId, item });
  }

  private closeOpenThought(sessionId: NativeId, turn: ActiveTurnState): void {
    if (!turn.openThought) return;
    this.events.emit({
      type: "itemCompleted",
      thread: sessionId,
      item: { id: turn.openThought.id, turnId: turn.turnId, status: "completed", kind: "reasoning", reasoning: turn.openThought.text },
    });
    turn.openThought = null;
  }

  private closeOpenAgent(sessionId: NativeId, turn: ActiveTurnState): void {
    if (!turn.openAgent) return;
    this.events.emit({
      type: "itemCompleted",
      thread: sessionId,
      item: { id: turn.openAgent.id, turnId: turn.turnId, status: "completed", kind: "agentMessage", text: turn.openAgent.text },
    });
    turn.openAgent = null;
  }

  private handleServerRequest(req: AcpServerRequest): void {
    if (req.method === "session/request_permission") {
      const params = (req.params ?? {}) as AcpPermissionRequestParams;
      const sessionId = params.sessionId;
      if (sessionId && this.ephemeralSessions.has(sessionId)) {
        req.reply({ outcome: { outcome: "cancelled" } });
        return;
      }
      const live = sessionId ? this.live.get(sessionId) : undefined;
      if (!live) {
        req.reply({ outcome: { outcome: "cancelled" } });
        return;
      }
      // HIRD's own `hird` mesh tools are gated by HIRD's Agents toggle & meshPermission prompts.
      if (live.meshAttached && isHirdMeshToolPermission(params)) {
        const allowId = pickAllowOnceOption(params.options);
        if (allowId) {
          req.reply({ outcome: { outcome: "selected", optionId: allowId } });
          return;
        }
      }
      const turnId = live.activeTurn?.turnId ?? randomId("agy_", 8);
      const requestId = `agy-perm:${String(req.id)}`;
      const pending: PendingAcpRequest = {
        requestId,
        turnId,
        kind: "permission",
        serverReq: req,
        options: params.options ?? [],
        settled: false,
      };
      live.pendingRequests.set(requestId, pending);
      this.events.emit({
        type: "requestRaised",
        thread: sessionId,
        turnId,
        requestId,
        request: mapPermissionRequest(params, live.cwd),
        blocking: true,
        mode: live.applied.mode ?? null,
      });
      return;
    }

    if (req.method === "elicitation/create") {
      const params = (req.params ?? {}) as AcpElicitationRequestParams;
      const sessionId = params.sessionId;
      if (sessionId && this.ephemeralSessions.has(sessionId)) {
        req.reply({ action: "decline" });
        return;
      }
      const live = sessionId ? this.live.get(sessionId) : undefined;
      if (!live || !sessionId) {
        req.reply({ action: "cancel" });
        return;
      }
      const turnId = live.activeTurn?.turnId ?? randomId("agy_", 8);
      const requestId = params.toolCallId ? `agy-q:${params.toolCallId}` : `agy-q:${String(req.id)}`;
      const mapped = mapElicitationRequest(params);
      const pending: PendingAcpRequest = {
        requestId,
        turnId,
        kind: "elicitation",
        serverReq: req,
        elicitation: mapped,
        settled: false,
      };
      live.pendingRequests.set(requestId, pending);
      this.events.emit({
        type: "requestRaised",
        thread: sessionId,
        turnId,
        requestId,
        request: mapped.request,
        blocking: true,
        mode: live.applied.mode ?? null,
      });
      return;
    }

    req.fail(-32601, `HIRD does not handle ACP client method: ${req.method}`);
  }
}
