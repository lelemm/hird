// The Claude provider (kind `claude`): drives Claude Code through the Claude Agent SDK, using the
// `claude` executable installed on the target (docs/04-providers.md#claude).
//
// One `query()` in streaming-input mode per live thread; the SDK runs Claude Code as a child of
// hirdd. A thread's id is the Claude session id, chosen up front for a new thread. Idle queries
// are closed and resumed on the next message, and only so many are kept open at once — but a
// query whose process runs background work (subagents, shells) is never closed (D160).

import { randomUUID } from "node:crypto";
import { spawn } from "node:child_process";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import type {
  ElicitationRequest,
  ElicitationResult,
  HookInput,
  HookJSONOutput,
  McpServerConfig,
  ModelInfo as SdkModelInfo,
  Options,
  PermissionMode,
  PermissionResult,
  SDKMessage,
  SDKHookResponseMessage,
  SDKUserMessage,
} from "@anthropic-ai/claude-agent-sdk";
import type {
  AppliedSettings,
  Capability,
  Item,
  ModeInfo,
  ModelInfo,
  RequestResponse,
  RunningCommand,
  SkillsListResult,
  SubagentStatus,
  ThreadEffective,
  TokenUsage,
  TurnId,
  TurnOrigin,
  TurnStatus,
  TranscriptionOffer,
} from "../../protocol/generated/types.js";
import { RpcError } from "../../protocol/rpc.js";
import { hookGroupId } from "../hook-notices.js";
import { utf8Head } from "../../session/items.js";
import { ClaudeCommands, claudeCommandLogs } from "./commands.js";
import { Emitter } from "../../util/emitter.js";
import { sha256Hex } from "../../util/fsx.js";
import { incomingBytes, Persistence } from "../../util/persist.js";
import { ClaudeStdoutInput, type DecodeBudget } from "../ingress-byte-stream.js";
import { recoveryJson, recoveryObject, RecoveryError } from "../../util/recovery.js";
import { allocatedBytes, sampleArchiveSpace } from "../../session/retention-space.js";
import { captureDeleteFootprint, classifyDelete } from "../delete-footprint.js";
import type {
  ExternalControl,
  ForkOptions,
  HarnessProvider,
  ItemPage,
  MeshHooks,
  NativeArchiveMember,
  NativeDeleteMember,
  NativeDeleteObservation,
  NativeId,
  SideChatSession,
  NativeThreadInfo,
  PageRequest,
  ScanRequest,
  ProbeResult,
  ProviderContext,
  ProviderEvent,
  ProviderFactory,
  ProviderInput,
  RaisedRequest,
  StartThreadParams,
  ThreadPage,
  TurnOverrides,
} from "../types.js";
import { CompactionUnconfirmed, InputOutcomeUnknown, PeerInputDenied, SideChatRefused, NativeHistoryMissing } from "../types.js";
import type { MaintenanceStepCommand } from "../maintenance.js";
import type { MaintenanceAction } from "../../protocol/generated/index.js";
import { peerXml, supportsPeerInput as harnessVersionAtLeast } from "../../mesh/format.js";
import { ASK_TOOL, answeredInput, approvalRequest, approvalResult, delegablePlanExit, normaliseQuestions, proposedPlan, type ToolPermissionContext } from "./questions.js";
import { EXECUTABLE_VAR, findExecutable, loadRealSdk, realCli, subagentFiles, type AgentEntry, type ClaudeCli, type ClaudeSdk, type SdkQuery, type SubagentFile } from "./sdk.js";
import { COMMAND_EXPLANATION_INSTRUCTIONS } from "../command-explanation.js";
import { LiveWorkflows, workflowHistory } from "./workflow.js";
import { flagsOf, historyItems, isToolResultMessage, LiveTranslator, type ItemEvent } from "./translate.js";
import { previewText } from "./markup.js";
import { bashMarkup, runUserShell } from "../user-shell.js";
import { claudeSkills } from "../skills.js";
import { ClaudeRateLimits, readWithOwnQuery } from "./ratelimits.js";
import { CLAUDE_VOICE_FORMAT, ClaudeDictationHost } from "./dictation.js";
import { openClaudeSideChat, readSideChatPolicy, sideChatSupported, type SideChatPolicy } from "./sidechat.js";
import { ClaudeVoiceStream, type VoiceStreamOptions } from "./voice-stream.js";
import { claudeAccessToken } from "./oauth.js";
import type { Dictation, DictationEvents, DictationOptions } from "../../voice/types.js";
import { ChildrenFile, inspectIdentity, systemProcesses, type ChildEntry, type ProcessTable } from "./children.js";
import type { RateLimitReport } from "../ratelimits.js";
import type { StoreToolImage } from "../tool-images.js";

/** A refresh of the rate limits starts a query only after this long without news (D161). */
const CLAUDE_LIMITS_QUIET_MS = 15 * 60 * 1000;

export const CLAUDE_KIND = "claude";

/** Instance-configuration variables read by hirdd (never passed on to Claude Code). */
export const IDLE_MS_VAR = "HIRD_CLAUDE_IDLE_MS";
export const MAX_LIVE_VAR = "HIRD_CLAUDE_MAX_LIVE";
export const DEFAULT_IDLE_MS = 5 * 60 * 1000;
export const DEFAULT_MAX_LIVE = 4;

/** Media types sent to Claude Code as image content blocks (docs/06-attachments.md). */
const IMAGE_FORMATS = ["image/png", "image/jpeg", "image/gif", "image/webp"];

/**
 * Permission modes hirdd offers. These are the SDK's `PermissionMode` values (an API enum, not
 * anything about models). `default` is the default because hirdd always passes a mode, so that
 * approvals reach the user through `canUseTool`; a thread never enters another mode on its own.
 *
 * `bypassPermissions` is offered, marked `skipsApprovals` (the only mode that never asks: the UI
 * confirms before switching to it). The SDK requires `allowDangerouslySkipPermissions` when the
 * query is created for that mode to be reachable at all. Verified (Claude Code 2.1.330, SDK
 * 0.3.329): with the option, a query opened in `default` still asks through `canUseTool`, and
 * `setPermissionMode` moves it into and out of bypass on the live query; without it,
 * `setPermissionMode("bypassPermissions")` is refused. So a query is opened with the option and
 * a mode change never re-opens the process (D160) — a re-open would kill the background work
 * running in it. The one exception: Claude Code exits at start-up when it runs as root outside a
 * sandbox and is given the option, so as root it is given only to a query opened in bypass (as
 * before; bypass is refused there anyway). In bypass, `AskUserQuestion` still reaches the user
 * as a question (`askQuestion`).
 */
export const BYPASS_MODE: PermissionMode = "bypassPermissions";
/** The mode in which Claude Code plans natively and asks to leave through `ExitPlanMode`. */
const PLAN_MODE: PermissionMode = "plan";
// `autonomy` (D146) restates the SDK's own description of each mode (sdk.d.ts, `PermissionMode`)
// on the scale every provider shares; the agent mesh compares modes on it. `dontAsk` acts on
// exactly what the user's rules allow, as `default` does without asking, so it is `ask` too.
// `tier` (P437) is the HIRD permission tier the mode belongs to (docs/04-providers.md#permission-
// tiers-p437-proposed): `plan` reads only; `default` and `dontAsk` never act on anything the
// user has not allowed; `acceptEdits` and `auto` let some actions proceed on their own; only
// `bypassPermissions` never asks, so it alone is `fullAccess`.
export const CLAUDE_MODES: ReadonlyArray<ModeInfo & { id: PermissionMode; needsAutoMode?: boolean }> = [
  { id: "default", displayName: "Ask before acting", isDefault: true, autonomy: "ask", tier: "ask" },
  { id: "acceptEdits", displayName: "Accept edits", description: "File edits are accepted; other actions still ask.", autonomy: "edits", tier: "auto" },
  { id: "plan", displayName: "Plan only", description: "Claude plans and does not change anything.", autonomy: "readOnly", tier: "readOnly" },
  { id: "dontAsk", displayName: "Don't ask", description: "Anything not already allowed by a rule is denied without asking.", autonomy: "ask", tier: "ask" },
  { id: "auto", displayName: "Auto", description: "A classifier approves or denies each action and asks when unsure.", needsAutoMode: true, autonomy: "judged", tier: "auto" },
  { id: BYPASS_MODE, displayName: "Bypass permissions", description: "Claude acts without asking for any approval.", skipsApprovals: true, autonomy: "full", tier: "fullAccess" },
];

// ── The mesh hook ────────────────────────────────────────────────────────────────────────

/** The MCP server name the agent mesh is attached under. */
const MESH_SERVER = "hird";

/** What a caller (the agent mesh) may add to one thread's query. */
export interface ClaudeThreadExtras {
  /** Extra MCP servers, by name. An in-process server (`type: "sdk"`, from `createSdkMcpServer`) is allowed. */
  mcpServers?: Record<string, McpServerConfig>;
  mcpServersDelivery?: Options["mcpServersDelivery"];
  /** Text appended to Claude Code's own system prompt (the identity block). */
  appendSystemPrompt?: string;
  /** Tool permission rules allowed without prompting (the mesh's own tools: `mcp__hird`). */
  allowedTools?: string[];
}

/**
 * Called every time a query is opened for a thread — when it is created, and on every resume
 * (including after idle eviction), so the extras are supplied again on a cold resume.
 */
export type ClaudeExtrasHook = (thread: { native: NativeId; cwd: string; resumed: boolean; spawnedBy?: string | null }) => ClaudeThreadExtras | undefined | Promise<ClaudeThreadExtras | undefined>;

// ── Internal state ───────────────────────────────────────────────────────────────────────

interface ThreadSettings {
  cwd: string;
  model?: string | null;
  effort?: string | null;
  mode?: string | null;
  /** Fast mode (D125): Claude Code's `fastMode` setting for this session's turns. */
  fast?: boolean;
  /** Whether Claude Code has stored the session (resume, rather than create, on the next open). */
  stored?: boolean;
  /** Folders kept readable for the session's whole life (a handoff fork's transcript). */
  readable?: string[];
  /** The thread's attachment folder: readable from the first open on, so attaching never re-opens. */
  uploads?: string;
}

/** One background task running in a live query's process (`background_tasks_changed`). */
interface BackgroundTask {
  type: string;
  description: string;
  subagentType?: string;
}

interface Pending {
  requestId: string;
  /** The thread it was raised on: the session's own, or one of its subagents' (D162). */
  thread: NativeId;
  /** The turn it belongs to; "" for one bound to no turn (it outlives turns, D162). */
  turnId: TurnId;
  request: RaisedRequest;
  answer(response: RequestResponse | null): void;
  expire(): void;
}

interface TurnState {
  turnId: TurnId;
  origin: TurnOrigin;
  interrupting: boolean;
  promptBlock?: string;
  promptHookNotice?: boolean;
  compact?: { confirmed: boolean; error: string | null; connectionLost: boolean };
  /**
   * A `!command` (P344): hirdd runs it (`running`), then hands Claude Code the record with
   * `shouldQuery: true` and the model answers in this same turn (`answering`).
   */
  shell?: { stop: AbortController; phase: "running" | "answering" };
  /** An assistant message of this turn said `error: "rate_limit"` (P630). */
  limited?: boolean;
  ended: Promise<void>;
  end: () => void;
}

class InputQueue implements AsyncIterable<SDKUserMessage> {
  private items: Array<{ message: SDKUserMessage; taken?: () => void }> = [];
  private waiters: Array<(r: IteratorResult<SDKUserMessage>) => void> = [];
  private ended = false;

  push(message: SDKUserMessage, taken?: () => void): boolean {
    if (this.ended) return false;
    const w = this.waiters.shift();
    if (w) {
      taken?.();
      w({ value: message, done: false });
    } else this.items.push({ message, taken });
    return true;
  }

  end(): void {
    this.ended = true;
    this.items = [];
    for (const w of this.waiters.splice(0)) w({ value: undefined, done: true });
  }

  [Symbol.asyncIterator](): AsyncIterator<SDKUserMessage> {
    return {
      next: () => {
        const m = this.items.shift();
        if (m) {
          m.taken?.();
          return Promise.resolve({ value: m.message, done: false });
        }
        if (this.ended) return Promise.resolve({ value: undefined, done: true });
        return new Promise((resolve) => this.waiters.push(resolve));
      },
      return: () => {
        this.end();
        return Promise.resolve({ value: undefined, done: true });
      },
    };
  }
}

class Live {
  query!: SdkQuery;
  stdoutGate?: ClaudeStdoutInput;
  readonly input = new InputQueue();
  pid: number | null = null;
  pidKnown!: Promise<void>;
  peerInput = false;
  cancelQueued = false;
  /** Native lifecycle acknowledgements and optional follow-on turns, by command uuid. */
  readonly peerCommands = new Map<string, { acknowledge: (error?: Error) => void; beforeFollowOn?: (turnId: TurnId) => void | Promise<void>; started?: boolean; expired?: boolean }>();
  prompt: { id: string; origin: TurnOrigin; taken: boolean; settle: (error?: Error) => void } | null = null;
  turn: TurnState | null = null;
  readonly requests = new Map<string, Pending>();
  readonly ours = new Set<string>();
  /** Questions in flight, by tool_use id: `canUseTool` and the PreToolUse hook share one. */
  readonly asking = new Map<string, Promise<Record<string, unknown> | null>>();
  /** Whether the query was created with `allowDangerouslySkipPermissions`. */
  bypassAllowed = false;
  /**
   * Background work running in the process (subagents, shells, workflows), by task id: Claude
   * Code's own level signal (`background_tasks_changed`, replace semantics), not paired edges.
   * Ambient tasks (housekeeping watchers) are left out. The process must not be closed while
   * any runs (D160): closing it kills them.
   */
  readonly background = new Map<string, BackgroundTask>();
  readonly commands = new ClaudeCommands();
  readonly workflows: LiveWorkflows;
  commandOwners = new Set<NativeId>();
  /** A re-open wanted once the background work ends (why, for the log), and folders it adds. */
  reopenWanted: string | null = null;
  readonly wantedDirs = new Set<string>();
  lastUsed = Date.now();
  idleTimer: NodeJS.Timeout | null = null;
  closing = false;
  /** Its event stream ended: the process is gone. */
  ended = false;
  /** Why it ended, when it ended on its own (the stream's error, or its last stderr line). */
  endedWhy: string | null = null;
  stderrTail = "";
  translator: LiveTranslator;
  /** The settings the query is running with. */
  model: string | null;
  effort: string | null;
  mode: string;
  /** The permission mode Claude Code last reported or confirmed; null before it has. */
  reportedMode: string | null = null;
  /** Fast mode as last given to the query (its `fastMode` flag setting). */
  fast: boolean;
  /** Subagents this query ran (D151), by agent id (= their task id), and by the Agent tool call. */
  readonly subagents = new Map<string, LiveSubagent>();
  readonly subagentByToolUse = new Map<string, string>();

  /**
   * How many of this query's subagents are running now (from its task events, D151): a
   * process with any is not idle. The one place that answers it, for the lifecycle code too.
   */
  runningSubagents(): number {
    let n = 0;
    for (const s of this.subagents.values()) if (s.running) n++;
    return n;
  }

  constructor(
    readonly native: NativeId,
    readonly cwd: string,
    readonly dirs: Set<string>,
    settings: ThreadSettings,
    emit: (ev: ItemEvent) => void,
    configDir: string,
    storeImage?: StoreToolImage,
  ) {
    this.model = settings.model ?? null;
    this.effort = settings.effort ?? null;
    this.mode = settings.mode ?? "default";
    this.fast = settings.fast === true;
    this.workflows = new LiveWorkflows(configDir, native, emit,
      async id => { await this.query.stopTask?.(id); },
      () => typeof this.query.stopTask === "function");
    this.translator = new LiveTranslator(event => {
      emit(event);
      this.workflows.observe(event);
    }, cwd, storeImage, () => this.commands.known());
  }

  hasQueuedPeer(): boolean {
    return [...this.peerCommands.values()].some((command) => !command.started && !command.expired);
  }

  busy(): boolean {
    return this.turn !== null || this.prompt !== null || this.requests.size > 0 || this.background.size > 0 || this.hasQueuedPeer();
  }

  /** Whether closing the process now would kill background work. */
  hasBackground(): boolean {
    return this.background.size > 0;
  }
}

export interface ClaudeProviderOptions {
  /** The SDK, or how to load it. Tests pass a stub. */
  sdk?: ClaudeSdk | (() => Promise<ClaudeSdk>);
  /** The `claude` command line. Tests pass a stub. */
  cli?: ClaudeCli;
  /** The installed `claude` (resolved), or null when none was found. */
  executable: string | null;
  /**
   * Finds `claude` again (the launcher may now point at another version): after the user's
   * update (P633), new queries use what it finds; running ones keep theirs.
   */
  resolveExecutable?: () => string | null;
  /** Environment for Claude Code processes. */
  env: NodeJS.ProcessEnv;
  /** Where the per-thread settings are kept. */
  stateDir: string;
  persistence?: Persistence;
  openIngress?: ProviderContext["openIngress"];
  decodeBudget?: DecodeBudget;
  storeToolImage?: StoreToolImage;
  /** Close a live query after this long without a turn, an open request, or background work. 0: never. */
  idleMs?: number;
  /** At most this many live queries; the least recently used idle one is closed first. */
  maxLive?: number;
  /** How long one `claude agents --json` answer is reused. */
  controlCacheMs?: number;
  /** A session's subagent files (D151). Tests pass a stub; default: read from the config folder. */
  subagentFiles?: (configDir: string, sessionId: string) => Map<string, SubagentFile>;
  log?: (line: string) => void;
  /**
   * Voice input (docs/04-providers.md#voice-input-claude): check at each probe whether Claude Code
   * takes dictation from hirdd, and offer it when it does. Off unless set (the factory sets it
   * unless `HIRD_CLAUDE_VOICE=0`).
   */
  voice?: boolean;
  /** Tests replace access to Claude Code's own OAuth source. */
  voiceAccessToken?: () => Promise<string | null>;
  /** Tests replace the direct WebSocket endpoint and timings. */
  voiceStream?: Omit<VoiceStreamOptions, "token" | "version">;
  /** How hirdd looks at and signals processes (P385). Tests pass a fake table. */
  processes?: ProcessTable;
  /** How often an orphan of a previous hirdd is looked at (P385). */
  orphanPollMs?: number;
}

const iso = (ms: number | undefined | null): string => new Date(typeof ms === "number" && Number.isFinite(ms) ? ms : Date.now()).toISOString();

// ── Subagents (D151) ─────────────────────────────────────────────────────────────────────

/** Why HIRD does not send to a Claude Code subagent (verified on 2.1.330, P192). */
export const CLAUDE_SUBAGENT_READ_ONLY =
  "Only the agent that started a Claude Code subagent can continue it (its SendMessage tool); Claude Code offers no way to message one from outside. Message that agent instead.";

/** A subagent stored without an ending is taken as still running while its transcript changed this recently. */
export const SUBAGENT_LIVE_MS = 2 * 60 * 1000;

/**
 * A subagent's native id: its parent session and its agent id, as Claude Code stores it
 * (`<sessionId>/subagents/agent-<agentId>.jsonl`). Stable for its whole life.
 */
export function subagentNative(sessionId: string, agentId: string): NativeId {
  return `${sessionId}/agent-${agentId}`;
}

/** The parts of a subagent's native id; null for a session. */
export function parseSubagentNative(native: NativeId): { sessionId: string; agentId: string } | null {
  const m = /^([^/]+)\/agent-([^/]+)$/.exec(native);
  return m ? { sessionId: m[1]!, agentId: m[2]! } : null;
}

/** What one live subagent of a running query is (from its task events). */
interface LiveSubagent {
  native: NativeId;
  agentId: string;
  toolUseId: string | null;
  agentType: string | null;
  description: string;
  prompt: string | null;
  turnId: TurnId;
  createdAt: string;
  translator: LiveTranslator;
  running: boolean;
}

/** Claude Code's per-model `supportsFastMode` as a three-valued support (absent: unknown). */
export function fastSupport(v: boolean | undefined): "supported" | "unsupported" | "unknown" {
  return v === true ? "supported" : v === false ? "unsupported" : "unknown";
}

function sniffImage(head: Buffer): string | null {
  if (head.length >= 8 && head.subarray(0, 8).equals(Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]))) return "image/png";
  if (head.length >= 3 && head[0] === 0xff && head[1] === 0xd8 && head[2] === 0xff) return "image/jpeg";
  if (head.length >= 6 && (head.subarray(0, 6).toString("latin1") === "GIF87a" || head.subarray(0, 6).toString("latin1") === "GIF89a")) return "image/gif";
  if (head.length >= 12 && head.subarray(0, 4).toString("latin1") === "RIFF" && head.subarray(8, 12).toString("latin1") === "WEBP") return "image/webp";
  return null;
}

function usageOf(u: unknown): TokenUsage | null {
  if (!u || typeof u !== "object") return null;
  const r = u as Record<string, unknown>;
  const n = (k: string) => (typeof r[k] === "number" ? (r[k] as number) : null);
  const input = n("input_tokens");
  const output = n("output_tokens");
  const cached = n("cache_read_input_tokens");
  const created = n("cache_creation_input_tokens");
  const totalIn = (input ?? 0) + (cached ?? 0) + (created ?? 0);
  return { input: totalIn, cachedInput: cached, output, total: totalIn + (output ?? 0) };
}

/** A Claude Code process a previous hirdd started that still runs (P385). */
interface Orphan {
  entry: ChildEntry;
  /** The turn it is finishing; null: it was idle (it ends once it sees its input closed). */
  turnId: TurnId | null;
  timer: NodeJS.Timeout | null;
  polling: boolean;
  /** The user asked to stop it. */
  stopping: boolean;
  noticed: boolean;
  inspectionFailures: number;
  /** The session's last write, as last imported. */
  lastModified: number | null;
  /** What was imported, by item id (serialised): only changes are emitted again. */
  emitted: Map<string, string>;
  exited: Promise<void>;
  markExited: () => void;
}

export const ORPHAN_BUSY = "this thread is still finishing a turn from before hirdd restarted; wait for it, or stop it";

export const ORPHAN_NOTICE =
  "Still finishing from before hirdd restarted: the Claude Code process running this turn kept going. Its work shows here as Claude Code saves it; Stop ends it. Messages sent now wait until it is done.";

export class ClaudeProvider implements HarnessProvider {
  readonly events = new Emitter<ProviderEvent>();
  private readonly inputStop = new AbortController();
  private readonly decodedInput: Array<{ event: ProviderEvent; bytes: number }> = [];
  private decodedInputWork?: Promise<void>;
  private readonly criticalInput = new Set<Promise<void>>();
  private inputFailure?: Error;
  private sdkPromise: Promise<ClaudeSdk> | null = null;
  private cli: ClaudeCli | null;
  /** A test's stub CLI is kept as given. */
  private readonly injectedCli: boolean;
  private readonly live = new Map<NativeId, Live>();
  private readonly consumers = new Set<Promise<void>>();
  private settings: Record<NativeId, ThreadSettings>;
  private readonly stateFile: string;
  private readonly idleMs: number;
  private readonly maxLive: number;
  private readonly controlCacheMs: number;
  private readonly log: (line: string) => void;
  private sdkModels: SdkModelInfo[] = [];
  private models: ModelInfo[] = [];
  private lastProbe: ProbeResult | null = null;
  private extrasHook: ClaudeExtrasHook | null = null;
  /** A thread `startThread` is starting for `spawn_thread`: its parent, for its first query's extras. */
  private readonly startingParents = new Map<NativeId, string>();
  /** The agent mesh is attached (the `meshTools` capability). */
  private meshAttached = false;
  /** Pids of Claude Code processes hirdd ran, kept a while after they end (their registry entry can linger). */
  private ownPids = new Map<number, number>();
  private agentsCache: { at: number; entries: Promise<AgentEntry[]> } | null = null;
  /** The Claude Code processes hirdd started, on disk (P385). */
  private readonly children: ChildrenFile;
  /** Processes a previous hirdd started that still run (P385), by thread. */
  private readonly orphans = new Map<NativeId, Orphan>();
  private readonly orphanCommandOwners = new Map<NativeId, Set<NativeId>>();
  private scanSnapshot: { id: string; threads: NativeThreadInfo[] } | null = null;
  private disposed = false;
  private disposing = false;
  /** Claude Code's configuration folder (where `projects/` is), as the last probe found it. */
  private configDir: string;
  /** The account and its rate-limit windows (D161). */
  private readonly limits = new ClaudeRateLimits((report) => this.emit({ type: "rateLimitsChanged", report }));
  /** Dictation-only Claude Code processes (voice input). */
  private readonly dictation: ClaudeDictationHost;
  private readonly directDictations = new Set<ClaudeVoiceStream>();
  private dictateAvailable = false;
  /** What the last probe's Claude Code process said of managed settings (`sidechat.ts`). */
  private sideChatPolicy: SideChatPolicy = "unknown";
  private directVoiceAvailable = false;
  private harnessVersion: string | null = null;
  private readonly persistence: Persistence;
  private ingressSource?: Awaited<ReturnType<NonNullable<ProviderContext["openIngress"]>>>;
  private ingressStore?: string;
  private ingressOpening?: Promise<void>;

  private async ensureIngress(): Promise<void> {
    if (!this.options.openIngress) return;
    const store = claudeStoreKey(this.configDir);
    if (this.ingressSource) {
      if (store !== this.ingressStore) throw new Error("the Claude store changed while provider ingress is open");
      return;
    }
    return this.ingressOpening ??= this.options.openIngress(store).then((source) => {
      this.ingressSource = source;
      this.ingressStore = store;
    }).finally(() => { this.ingressOpening = undefined; });
  }

  constructor(readonly options: ClaudeProviderOptions) {
    this.injectedCli = options.cli !== undefined;
    this.cli = options.cli ?? (options.executable ? realCli(options.executable, options.env) : null);
    this.idleMs = options.idleMs ?? DEFAULT_IDLE_MS;
    this.maxLive = Math.max(1, options.maxLive ?? DEFAULT_MAX_LIVE);
    this.controlCacheMs = options.controlCacheMs ?? 1000;
    this.log = options.log ?? (() => {});
    this.persistence = options.persistence ?? new Persistence(this.log);
    fs.mkdirSync(options.stateDir, { recursive: true, mode: 0o700 });
    this.stateFile = path.join(options.stateDir, "threads.json");
    const settings = recoveryJson<Record<NativeId, ThreadSettings>>(this.stateFile);
    if (settings !== undefined && (!recoveryObject(settings) || !Object.values(settings).every(recoveryObject))) {
      throw new RecoveryError(this.stateFile, "invalid Claude thread settings");
    }
    this.settings = settings ?? {};
    this.configDir = options.env.CLAUDE_CONFIG_DIR ?? path.join(options.env.HOME ?? os.homedir(), ".claude");
    this.dictation = new ClaudeDictationHost({
      sdk: () => this.sdk(),
      executable: () => this.options.executable,
      env: options.env,
      cwd: options.stateDir,
      log: this.log,
    });
    this.children = new ChildrenFile(path.join(options.stateDir, "children.json"), options.processes ?? systemProcesses, this.log, this.persistence);
    for (const e of this.children.load()) this.adoptOrphan(e);
  }

  // ── Hooks and test controls ────────────────────────────────────────────────────────────

  /** The mesh hook: extra MCP servers and system-prompt text, per thread, on every open. */
  setThreadExtras(hook: ClaudeExtrasHook | null): void {
    this.extrasHook = hook;
  }

  /**
   * Attach the mesh to every query. A Claude-owned stdio bridge can outlive hirdd along
   * with Claude's turn. Older CLIs keep the SDK server because they cannot receive private
   * stdio credentials over the initialize request.
   */
  nativeUserQuestionTool(): string {
    return ASK_TOOL;
  }

  attachMesh(hooks: MeshHooks | null): void {
    this.meshAttached = !!hooks;
    if (!hooks) {
      this.setThreadExtras(null);
      return;
    }
    this.setThreadExtras(async (t) => {
      const att = await hooks.open({ native: t.native, cwd: t.cwd, phase: t.resumed ? "resume" : "start", spawnedBy: t.spawnedBy ?? null });
      if (!att) return undefined;
      const version = this.harnessVersion ?? await this.cli?.version();
      // The pinned Agent SDK supports initialize delivery with its bundled CLI (2.1.329)
      // or newer. With default argv delivery the attachment ticket is visible in ps.
      const privateStdio = harnessVersionAtLeast(version, [2, 1, 329]);
      const timeout = att.toolTimeoutSec * 1000;
      const server: McpServerConfig = privateStdio
        ? { type: "stdio", ...att.stdio(), timeout }
        : { type: "sdk", name: MESH_SERVER, instance: att.inProcessServer(), timeout } as McpServerConfig;
      return {
        mcpServers: { [MESH_SERVER]: server },
        ...(privateStdio ? { mcpServersDelivery: "initialize" as const } : {}),
        appendSystemPrompt: att.identity,
        allowedTools: [`mcp__${MESH_SERVER}`],
      };
    });
  }

  /** Verified on Claude Code 2.1.332 (2026-12-16): the session id is the native conversation id. */
  processEnvKeys(): readonly string[] {
    return ["CLAUDE_CODE_SESSION_ID"];
  }

  processRoots(): { thread: NativeId; pid: number }[] {
    return [...this.live.values()].flatMap((l) => l.pid !== null && !l.ended ? [{ thread: l.native, pid: l.pid }] : []);
  }

  /** Native ids of the threads that have a live query now, least recently used first. */
  liveThreads(): NativeId[] {
    return [...this.live.values()].sort((a, b) => a.lastUsed - b.lastUsed).map((l) => l.native);
  }

  // ── Plumbing ───────────────────────────────────────────────────────────────────────────

  private sdk(): Promise<ClaudeSdk> {
    if (!this.sdkPromise) {
      const s = this.options.sdk;
      this.sdkPromise = typeof s === "function" ? s() : s ? Promise.resolve(s) : loadRealSdk(() => this.configDir);
      this.sdkPromise.catch(() => {
        this.sdkPromise = null;
      });
    }
    return this.sdkPromise;
  }

  private emit(event: ProviderEvent, producerKeepsEvent = false): boolean {
    if (this.disposed) return true;
    if (this.decodedInput.length === 0 && this.offerObservation(event)) return true;
    const bytes = incomingBytes(event);
    if (!this.persistence.reserveReadAhead(bytes)) {
      if (producerKeepsEvent) return false;
      // The bound includes output decoded from the current SDK message. A carrier that
      // exceeds it must not be mistaken for a clean transcript or a confirmed request.
      this.inputFailure ??= new Error(`Claude Code ${event.type} exceeded storage input capacity`);
      this.log(this.inputFailure.message);
      return false;
    }
    this.decodedInput.push({ event, bytes });
    this.scheduleDecodedInput();
    return true;
  }

  private offerObservation(event: ProviderEvent): boolean {
    if (this.ingressSource && event.type !== "descriptorChanged" && event.type !== "rateLimitsChanged") {
      return this.ingressSource.offer(event, true);
    }
    return this.events.emit(event);
  }

  private waitForObservationCapacity(): Promise<void> {
    return this.ingressSource?.waitForCapacity() ?? this.persistence.waitForCapacity();
  }

  private publishCritical(event: ProviderEvent): Promise<void> | undefined {
    if (this.emit(event, true)) return undefined;
    const publish = (async () => {
      do { await this.waitForObservationCapacity(); }
      while (!this.emit(event, true));
    })();
    this.criticalInput.add(publish);
    const finish = () => this.criticalInput.delete(publish);
    void publish.then(finish, (error: Error) => {
      finish();
      this.inputFailure ??= error;
      this.log(`could not preserve Claude Code ${event.type}: ${error.message}`);
    });
    return publish;
  }

  private scheduleDecodedInput(): void {
    this.decodedInputWork ??= this.drainDecodedInput().catch((error: Error) => {
      this.inputFailure ??= error;
      this.log(`could not drain Claude Code input: ${error.message}`);
    }).finally(() => {
      this.decodedInputWork = undefined;
      if (this.decodedInput.length && !this.inputFailure) this.scheduleDecodedInput();
    });
  }

  private async drainDecodedInput(): Promise<void> {
    for (let entry = this.decodedInput[0]; entry; entry = this.decodedInput[0]) {
      if (!this.ingressSource) await this.persistence.waitForInput();
      if (this.offerObservation(entry.event)) {
        this.decodedInput.shift();
        this.persistence.releaseReadAhead(entry.bytes);
      } else {
        await this.waitForObservationCapacity();
      }
    }
  }

  /**
   * Durable once the promise resolves. The write runs on the persistence queue, in submission
   * order for this file, so a slow disk does not stop the event loop at every turn start.
   */
  private save(): Promise<void> {
    return this.persistence.replace(this.stateFile, "claude/threads.json", JSON.stringify(this.settings));
  }

  /** For changes made where nothing can wait: the write is ordered with the others, a failure logged. */
  private saveLater(): void {
    void this.save().catch((e: unknown) => this.log(`could not save Claude Code thread settings: ${(e as Error).message}`));
  }

  private requireExecutable(): string {
    if (!this.options.executable) throw new Error("Claude Code (`claude`) is not installed on this target");
    return this.options.executable;
  }

  private async threadSettings(native: NativeId): Promise<ThreadSettings> {
    let s = this.settings[native];
    if (!s) {
      const info = await (await this.sdk()).getSessionInfo(native).catch(() => undefined);
      if (!info) throw new Error(`no Claude Code session ${native} on this target`);
      s = { cwd: info.cwd ?? os.homedir(), stored: true };
      this.settings[native] = s;
      await this.save();
    }
    return s;
  }

  // ── Probe ──────────────────────────────────────────────────────────────────────────────

  private baseCapabilities(): Capability[] {
    return [
      "threadList",
      "threadRead",
      "threadResume",
      "threadFork",
      "threadForkAtTurn",
      "threadRename",
      "threadArchive",
      "threadDelete",
      "threadTakeOver",
      "threadTakeOverInterrupt",
      "streamText",
      "streamReasoning",
      "interrupt",
      "compact",
      "approvals",
      "userQuestions",
      "modes",
      "modelSwitch",
      "effortSwitch",
      "imageInput",
      "reasoningSummary",
      "tokenUsage",
      "modelList",
      "plan",
      // Native Plan: the `plan` permission mode, left through `ExitPlanMode`.
      ...(CLAUDE_MODES.some((m) => m.id === PLAN_MODE) ? ["planMode" as const, "planModeOnStart" as const] : []),
      "subagents",
      "subagentThreads",
      "workflowCards",
      "webSearch",
      // `/name` at the start of a message runs a skill; the list is read from disk (`skills/list`).
      "skills",
      // `!command` from the composer (P344): hirdd runs it and sends Claude Code's own bash
      // markup with `shouldQuery: true` (docs/research/user-shell-commands-claude.md).
      "userShellCommand",
      ...(!runsAsRoot() ? ["modeChangeLive" as const] : []),
      "nativeFileMentions",
      // accountInfo(), the usage report, and the stream's rate_limit_event (D161).
      "rateLimits",
      // A turn the plan limit ended: the assistant message's `error: "rate_limit"`, and the
      // `rejected` rate_limit_event's `resetsAt` (P630; SDK 0.3.346, Claude Code 2.1.332).
      "limitReached",
    ];
  }

  private result(status: ProbeResult["status"], message: string | null, extra: Partial<ProbeResult> = {}): ProbeResult {
    return {
      displayName: "Claude",
      backend: "sdk",
      harnessVersion: null,
      store: { key: null },
      status,
      statusMessage: message,
      capabilities: [],
      models: [],
      modelsComplete: false,
      modes: [],
      ...extra,
    };
  }

  async troubleshoot(model: string, command: string, options: { cwd: string; effort: string; instructions: string }, signal: AbortSignal): Promise<string | null> {
    return this.oneShot(model, command, signal, options);
  }

  async completeEphemeral(model: string, input: string, options: { effort: string; instructions: string }, signal: AbortSignal): Promise<string | null> {
    return this.oneShot(model, input, signal, options);
  }

  async explainCommand(model: string, command: string, signal?: AbortSignal): Promise<string | null> {
    return this.oneShot(model, command, signal);
  }

  private async oneShot(model: string, command: string, signal?: AbortSignal, analysis?: { cwd?: string; effort: string; instructions: string }): Promise<string | null> {
    const exe = this.options.executable;
    if (!exe) return null;
    const sdk = await this.sdk();
    const abortController = new AbortController();
    const abort = () => abortController.abort();
    if (signal?.aborted) return null;
    signal?.addEventListener("abort", abort, { once: true });
    const timeout = setTimeout(() => abortController.abort(), analysis ? 95_000 : 20_000).unref();
    const input = new InputQueue();
    input.push({ type: "user", message: { role: "user", content: command }, parent_tool_use_id: null });
    let query: SdkQuery | undefined;
    try {
      query = sdk.query({
        prompt: input,
        options: {
          cwd: analysis?.cwd ?? this.options.stateDir,
          env: this.options.env,
          pathToClaudeCodeExecutable: exe,
          model,
          ...(analysis ? { effort: analysis.effort as NonNullable<Options["effort"]> } : {}),
          abortController,
          persistSession: false,
          maxTurns: 1,
          systemPrompt: analysis?.instructions ?? COMMAND_EXPLANATION_INSTRUCTIONS,
          settingSources: [],
          settings: { disableAllHooks: true },
          strictMcpConfig: true,
          tools: [],
          canUseTool: async () => ({ behavior: "deny", message: "This private completion uses no tools." }),
        },
      });
      for await (const message of query) {
        if (message.type === "result") return message.subtype === "success" ? message.result : null;
      }
      return null;
    } finally {
      clearTimeout(timeout);
      signal?.removeEventListener("abort", abort);
      input.end();
      query?.close();
    }
  }

  async probe(): Promise<ProbeResult> {
    const result = await this.probeHarness();
    // Maintenance on the user's click (P633, *Proposed*): Claude Code's own sign-in and updater.
    // It reports no newer version without installing it, so Update is offered without one.
    if (result.status === "notInstalled") {
      return { ...result, maintenance: { installHint: "Install Claude Code on this target the way its documentation says, then Refresh. HIRD does not install it." } };
    }
    if (!this.options.executable || result.status === "unreachable") return result;
    const extra = (["harnessSignIn", "harnessUpdate"] as const).filter((c) => !result.capabilities.includes(c));
    const version = result.harnessVersion ?? null;
    return { ...result, capabilities: [...result.capabilities, ...extra], maintenance: {
      ...(version ? { cliVersion: version } : {}),
      // One part, no known target version: `claude update` checks and installs (P675).
      updateParts: [{ part: "cli", command: "claude update", ...(version ? { from: version } : {}), interruptsWork: false }],
    } };
  }

  /**
   * The command for each button (verified on Claude Code 2.1.332, docs/research/harness-surfaces.md):
   * sign-in is `claude auth login`, which prints the address and then reads the code the page
   * shows ("Paste code here if prompted"); update is `claude update`, which checks and installs
   * a newer version if there is one (through the package manager for a package-manager install).
   * Claude Code has no daemon.
   */
  async maintenanceCommand(action: MaintenanceAction): Promise<MaintenanceStepCommand[] | null> {
    const exe = this.options.executable;
    if (!exe) return null;
    const env = { ...this.options.env };
    const from = this.harnessVersion ?? null;
    switch (action) {
      case "signIn":
        return [{ part: "cli", file: exe, args: ["auth", "login"], env, display: "claude auth login", timeoutMs: 15 * 60_000, signIn: { acceptsCode: true } }];
      case "update":
        return [{ part: "cli", file: exe, args: ["update"], env, display: "claude update", timeoutMs: 10 * 60_000, from }];
      default:
        return null;
    }
  }

  /**
   * After a maintenance step finished (P633): an update may have repointed the launcher at
   * another version, so `claude` is found again for the probe and new queries. Queries already
   * running keep the executable they started with.
   */
  maintenanceDone(): void {
    const next = this.options.resolveExecutable?.();
    if (!next || next === this.options.executable) return;
    this.log(`claude: now ${next} (was ${this.options.executable ?? "none"})`);
    this.options.executable = next;
    if (!this.injectedCli) this.cli = realCli(next, this.options.env);
  }

  private async probeHarness(): Promise<ProbeResult> {
    const exe = this.options.executable;
    if (!exe || !this.cli) return this.result("notInstalled", "Claude Code (`claude`) was not found on this target");
    const version = await this.cli.version();
    if (!version) return this.result("unreachable", `Claude Code at ${exe} could not be run`);
    this.harnessVersion = version;
    const auth = await this.cli.authStatus();
    const configDir = auth?.configDirectory ?? this.options.env.CLAUDE_CONFIG_DIR ?? path.join(this.options.env.HOME ?? os.homedir(), ".claude");
    this.configDir = configDir;
    const store = { key: claudeStoreKey(configDir), home: configDir };
    if (auth && !auth.loggedIn) {
      return this.result("needsAuth", "Claude Code is not signed in on this target; run `claude auth login` there", { harnessVersion: version, store });
    }
    const sdk = await this.sdk();
    // In parallel with the model list: whether Claude Code takes dictation (no audio is sent).
    const voice = this.options.voice ? this.dictation.probe(30_000) : Promise.resolve({ available: false } as { available: boolean; detail?: string });
    voice.catch(() => {});
    const input = new InputQueue();
    const q = sdk.query({
      prompt: input,
      options: {
        cwd: this.options.stateDir,
        pathToClaudeCodeExecutable: exe,
        env: this.options.env,
        persistSession: false,
        permissionMode: "default",
        canUseTool: async () => ({ behavior: "deny", message: "hirdd is only reading the model list" }),
      },
    });
    const drain = (async () => {
      try {
        for await (const _ of q) void _;
      } catch {
        /* the probe query is closed below */
      }
    })();
    let models: SdkModelInfo[];
    let account: Awaited<ReturnType<SdkQuery["accountInfo"]>> | null = null;
    let applied: { model?: string | null; effort?: string | null } | null = null;
    let harnessVersion = version;
    // /btw: only where this SDK's queries take the guarded side question (docs/plan/btw.md).
    const sideChat = sideChatSupported(q);
    let sideChatPolicy: SideChatPolicy = "unknown";
    try {
      const timeout = new Promise<never>((_, reject) => setTimeout(() => reject(new Error("Claude Code did not answer within 60 s")), 60000).unref());
      models = await Promise.race([q.supportedModels(), timeout]);
      account = await Promise.race([q.accountInfo(), timeout]).catch(() => null);
      const init = await Promise.race([q.initializationResult(), timeout]).catch(() => null);
      if (typeof init?.claude_code_version === "string") harnessVersion = init.claude_code_version;
      if (typeof q.getSettings === "function") applied = (await Promise.race([q.getSettings(), timeout]).catch(() => null))?.applied ?? null;
      await this.limits.readFrom(q, 15000, this.log);
      if (sideChat) sideChatPolicy = await readSideChatPolicy(q);
    } catch (e) {
      return this.result("unreachable", `Claude Code did not report its models: ${(e as Error).message}`, { harnessVersion: version, store });
    } finally {
      input.end();
      q.close();
      await Promise.race([drain, new Promise((r) => setTimeout(r, 2000).unref())]);
    }
    this.sdkModels = models;
    // The model a thread gets when none is chosen: the one Claude Code says it applies by
    // default (matched by its value first, then by what an alias resolves to).
    const defaultModel = applied?.model
      ? (models.find((m) => m.value === applied!.model) ?? models.find((m) => m.resolvedModel === applied!.model) ?? null)
      : null;
    this.models = models.map((m) => {
      const efforts = (m.supportedEffortLevels ?? []).map((id) => ({ id: String(id) }));
      const isDefault = m === defaultModel;
      return {
        id: m.value,
        ...(m.resolvedModel ? { resolvedModel: m.resolvedModel } : {}),
        displayName: m.displayName,
        description: m.description ?? null,
        isDefault,
        // The SDK's model info has no image-input field. Claude Code takes images as content
        // blocks, so image input is reported as supported for every model: a statement about
        // the harness, and the only such default in this provider (docs/04-providers.md#claude).
        // Fast mode is what Claude Code reports per model (`supportsFastMode`); absent: unknown.
        capabilities: [{ capability: "imageInput", support: "supported" }, { capability: "fastMode", support: fastSupport(m.supportsFastMode) }],
        efforts,
        defaultEffort: isDefault && applied?.effort && efforts.some((e) => e.id === applied!.effort) ? applied.effort : null,
      } satisfies ModelInfo;
    });
    const capabilities = this.baseCapabilities();
    capabilities.push("troubleshoot");
    // Not offered where managed settings exist or could not be ruled out: their hooks cannot
    // be turned off, and one would run as soon as a side chat's process starts.
    this.sideChatPolicy = sideChatPolicy;
    if (sideChat && sideChatPolicy === "clear") capabilities.push("sideChat");
    // Voice input: Claude Code answers `dictate`, and its account is Anthropic's own (the
    // speech-to-text service takes only a claude.ai sign-in).
    const dictates = await voice;
    this.dictateAvailable = dictates.available && (!account?.apiProvider || account.apiProvider === "firstParty");
    this.directVoiceAvailable = !!this.options.voice
      && (!account?.apiProvider || account.apiProvider === "firstParty")
      && !!(await this.readVoiceAccessToken());
    const voiceAvailable = !!this.options.voice && (this.dictateAvailable || this.directVoiceAvailable);
    if (!dictates.available && dictates.detail) this.log(`voice input unavailable: ${dictates.detail}`);
    // Transcription is offered to every composer on every target, not only Claude threads (P392).
    if (voiceAvailable) capabilities.push("transcription");
    const transcription: TranscriptionOffer | null = !this.options.voice ? null
      : voiceAvailable ? { format: CLAUDE_VOICE_FORMAT }
      : { unavailable: account?.apiProvider && account.apiProvider !== "firstParty"
          ? "Claude transcribes only with a claude.ai sign-in."
          : `Claude Code's dictation is not available here${dictates.detail ? ` (${dictates.detail})` : ""}.` };
    if (this.meshAttached) capabilities.push("meshTools");
    if (this.models.some((m) => (m.efforts ?? []).length > 0)) capabilities.push("reasoning");
    const autoMode = models.some((m) => m.supportsAutoMode === true);
    const modes = CLAUDE_MODES.filter((m) => !m.needsAutoMode || autoMode).map(({ needsAutoMode: _n, ...m }) => m as ModeInfo);
    this.lastProbe = this.result("ready", null, {
      harnessVersion,
      store: { ...store, account: account?.email ?? account?.organization ?? null },
      capabilities,
      models: this.models,
      modelsComplete: true,
      modes,
      ...(transcription ? { transcription } : {}),
    });
    return this.lastProbe;
  }

  /** The skills Claude Code would find for this folder: its project's and the user's. */
  async skills(cwd: string): Promise<SkillsListResult> {
    return claudeSkills(cwd, this.configDir, this.options.env.HOME ?? this.options.env.USERPROFILE ?? os.homedir());
  }

  /**
   * The last account and windows. A refresh reads them with a short query of its own, but
   * only when Claude Code said nothing for 15 minutes: a turn's events keep them current.
   */
  async rateLimits(opts: { refresh: boolean }): Promise<RateLimitReport | null> {
    const exe = this.options.executable;
    if (opts.refresh && exe && Date.now() - this.limits.lastSeen >= CLAUDE_LIMITS_QUIET_MS && this.lastProbe?.status === "ready") {
      await readWithOwnQuery(await this.sdk(), { cwd: this.options.stateDir, pathToClaudeCodeExecutable: exe, env: this.options.env }, this.limits, this.log);
    }
    return this.limits.report();
  }

  // ── Thread index and history ───────────────────────────────────────────────────────────

  async scanThreads(page: ScanRequest): Promise<ThreadPage> {
    const sdk = await this.sdk();
    const size = Math.max(1, page.limit ?? 100);
    let snap = this.scanSnapshot;
    let offset = 0;
    if (page.cursor) {
      const [id, off] = page.cursor.split(":");
      if (!snap || snap.id !== id) throw new Error("the listing changed while it was being read; start again");
      offset = Number.parseInt(off ?? "0", 10) || 0;
    } else {
      // The SDK labels no session as programmatic; asking without them tells them apart.
      // Sessions come newest first (by last modification). Under the discovery caps only the
      // first `max` are asked for: the interactive ones among them are within the first `max`
      // of the interactive listing too, so the two listings still tell them apart.
      const limit = page.max && page.max > 0 ? { limit: page.max } : {};
      const [all, interactive] = await Promise.all([sdk.listSessions({ includeWorktrees: true, ...limit }), sdk.listSessions({ includeWorktrees: true, includeProgrammatic: false, ...limit })]);
      const human = new Set(interactive.map((s) => s.sessionId));
      snap = {
        id: randomUUID().slice(0, 8),
        threads: all.map((s) => ({
          native: s.sessionId,
          title: s.customTitle ?? s.summary ?? null,
          preview: previewText(s.firstPrompt),
          cwd: s.cwd ?? this.settings[s.sessionId]?.cwd ?? "",
          model: this.settings[s.sessionId]?.model ?? null,
          createdAt: iso(s.createdAt ?? s.lastModified),
          updatedAt: iso(s.lastModified),
          originKind: human.has(s.sessionId) ? "interactive" : "programmatic",
          archived: s.archived === true,
        })) as NativeThreadInfo[],
      };
      if (page.activeSince) snap.threads = snap.threads.filter((t) => t.updatedAt >= page.activeSince!);
      if (page.search) snap.threads = snap.threads.filter((t) => (t.title ?? "").toLowerCase().includes(page.search!.toLowerCase()));
      // Each listed session's subagents (D151), after the sessions: hirdd files them under
      // their parent and caps them by its own rules.
      if (!page.search) {
        const kids: NativeThreadInfo[] = [];
        for (const parent of snap.threads) kids.push(...(await this.storedSubagents(sdk, parent)));
        snap.threads.push(...kids);
      }
      this.scanSnapshot = snap;
    }
    const threads = snap.threads.slice(offset, offset + size);
    const next = offset + size < snap.threads.length ? `${snap.id}:${offset + size}` : null;
    return { threads, cursor: next, complete: true };
  }

  /** A session's stored subagents (D151), as conversations of their own under it. */
  private async storedSubagents(sdk: ClaudeSdk, parent: NativeThreadInfo): Promise<NativeThreadInfo[]> {
    if (typeof sdk.listSubagents !== "function") return [];
    let ids: string[];
    try {
      ids = await sdk.listSubagents(parent.native);
    } catch (e) {
      this.log(`listing the subagents of ${parent.native} failed: ${(e as Error).message}`);
      return [];
    }
    if (ids.length === 0) return [];
    const files = (this.options.subagentFiles ?? subagentFiles)(this.configDir, parent.native);
    return ids.map((agentId) => this.subagentInfo(parent, agentId, files.get(agentId) ?? null));
  }

  private subagentOutcome(parent: NativeId, agentId: string, file: SubagentFile | null): SubagentStatus | null {
    const live = this.live.get(parent)?.subagents.get(agentId);
    if (live) return live.running ? "running" : "completed";
    if (file?.meta?.finished || file?.outcome === "completed") return "completed";
    if (file?.outcome === "failed") return "failed";
    if (file?.meta?.stoppedByUser) return "stopped";
    return null;
  }

  /** What is known of one subagent: its live task when this query runs it, else its files. */
  private subagentInfo(parent: Pick<NativeThreadInfo, "native" | "cwd" | "updatedAt" | "archived">, agentId: string, file: SubagentFile | null): NativeThreadInfo {
    const native = subagentNative(parent.native, agentId);
    const live = this.live.get(parent.native)?.subagents.get(agentId);
    const meta = file?.meta ?? null;
    // The age heuristic is for display only. A stale transcript with no terminal
    // marker does not give the retention gate evidence of a stopped process.
    const status = this.subagentOutcome(parent.native, agentId, file) ??
      (file && Date.now() - file.modifiedMs < SUBAGENT_LIVE_MS ? "running" : "stopped");
    const agentType = live?.agentType ?? meta?.agentType ?? null;
    const title = live?.description ?? meta?.description ?? agentType ?? "Subagent";
    return {
      native,
      title,
      preview: live?.prompt ? previewText(live.prompt) : title,
      cwd: parent.cwd,
      model: meta?.model ?? null,
      createdAt: live?.createdAt ?? (file ? iso(file.createdMs) : parent.updatedAt),
      updatedAt: file ? iso(file.modifiedMs) : live ? new Date().toISOString() : parent.updatedAt,
      originKind: "programmatic",
      archived: parent.archived ?? false,
      parent: parent.native,
      subagent: { agentId, ...(agentType ? { agentType } : {}), status, readOnly: CLAUDE_SUBAGENT_READ_ONLY },
    };
  }

  /** The SDK returns messages, whereas our cursors count translated items. Translating
   * independent message pages loses cross-page tool results and turn identity. For a complete
   * scan, read and translate one native snapshot, then restore display metadata in batches. */
  private async historySnapshot(thread: NativeId): Promise<Item[]> {
    if (this.disposing) throw new Error("the Claude Code provider is stopping");
    const sdk = await this.sdk();
    const sub = parseSubagentNative(thread);
    const messages = sub ? await sdk.getSubagentMessages(sub.sessionId, sub.agentId) : await sdk.getSessionMessages(thread);
    if (this.disposing) throw new Error("the Claude Code provider is stopping");
    return historyItems(
      messages,
      this.settings[sub?.sessionId ?? thread]?.cwd ?? null,
      { subagent: !!sub, storeImage: this.options.storeToolImage },
    );
  }

  async readHistoryForIndex(thread: NativeId) {
    const sub = parseSubagentNative(thread);
    const session = sub?.sessionId ?? thread;
    return { configDir: this.configDir, session, agent: sub?.agentId, cwd: this.settings[session]?.cwd ?? null };
  }

  async *historyPages(thread: NativeId): AsyncIterable<Item[]> {
    const sub = parseSubagentNative(thread);
    const items = await this.historySnapshot(thread);
    for (let start = 0; start < items.length; start += 200) {
      if (this.disposing) throw new Error("the Claude Code provider is stopping");
      const page = items.slice(start, start + 200);
      yield sub ? page : await this.restoreWorkflows(thread, page);
      // Let interactive I/O run between pages.
      if (start + 200 < items.length) await new Promise<void>(resolve => setImmediate(resolve));
    }
  }

  async readThread(thread: NativeId, page: PageRequest): Promise<ItemPage> {
    if (this.disposing) throw new Error("the Claude Code provider is stopping");
    const sdk = await this.sdk();
    const sub = parseSubagentNative(thread);
    const messages = sub ? await sdk.getSubagentMessages(sub.sessionId, sub.agentId) : await sdk.getSessionMessages(thread);
    if (this.disposing) throw new Error("the Claude Code provider is stopping");
    const start = Math.max(0, Number.parseInt(page.cursor ?? "0", 10) || 0);
    const size = Math.max(1, page.limit ?? 200);
    const items = historyItems(messages, this.settings[sub?.sessionId ?? thread]?.cwd ?? null, {
      subagent: !!sub,
      storeImage: this.options.storeToolImage,
      imageRange: { start, end: start + size },
    });
    const pageItems = items.slice(start, start + size);
    return { items: sub ? pageItems : await this.restoreWorkflows(thread, pageItems), cursor: start + size < items.length ? String(start + size) : null };
  }

  async restoreWorkflows(native: NativeId, items: Item[]): Promise<Item[]> {
    return workflowHistory(this.configDir, native, items, this.live.get(native)?.workflows, this.orphans.has(native));
  }

  private async refreshInfo(native: NativeId): Promise<void> {
    try {
      const info = await (await this.sdk()).getSessionInfo(native);
      if (!info) return;
      const s = this.settings[native];
      this.emit({
        type: "threadChanged",
        info: {
          native,
          title: info.customTitle ?? info.summary ?? null,
          preview: previewText(info.firstPrompt),
          cwd: info.cwd ?? s?.cwd ?? "",
          model: s?.model ?? null,
          createdAt: iso(info.createdAt ?? info.lastModified),
          updatedAt: iso(info.lastModified),
          originKind: "programmatic",
          archived: info.archived === true,
        },
      });
    } catch {
      /* a listing will catch up */
    }
  }

  // ── Live queries ───────────────────────────────────────────────────────────────────────

  /**
   * The folders Claude Code must be able to read for this input. They are fixed when a query
   * opens, so the thread's attachment folder (`uploadsDir`, created by hirdd) is among them from
   * the first open on and is kept in the thread's settings: a later attachment then lies in a
   * folder the query already has, and never forces a re-open (D160).
   */
  private attachmentDirs(native: NativeId, input: ProviderInput): string[] {
    const s = this.settings[native];
    const real = (dir: string) => {
      try {
        return fs.realpathSync(dir);
      } catch {
        return path.resolve(dir);
      }
    };
    if (s && input.uploadsDir) {
      const up = real(input.uploadsDir);
      if (s.uploads !== up) {
        s.uploads = up;
        this.saveLater();
      }
    }
    const dirs = new Set<string>([...(s?.readable ?? []), ...(s?.uploads ? [s.uploads] : []), ...(input.readable ?? [])]);
    for (const p of [...input.images.map((i) => i.path), ...input.files.map((f) => f.path)]) dirs.add(real(path.dirname(p)));
    return [...dirs];
  }

  /**
   * Makes room under the cap: closes least recently used idle queries. One with a turn, an open
   * request or background work is never a victim (D160); when all are, the cap is exceeded.
   */
  private makeRoom(): void {
    while (this.live.size >= this.maxLive) {
      const victim = [...this.live.values()].filter((l) => !l.busy()).sort((a, b) => a.lastUsed - b.lastUsed)[0];
      if (!victim) {
        const bg = [...this.live.values()].filter((l) => l.hasBackground()).length;
        this.log(`${this.live.size} Claude Code processes are busy${bg > 0 ? ` (${bg} with background work)` : ""}; opening one more than the limit of ${this.maxLive}`);
        return;
      }
      this.closeLive(victim, "the limit of live Claude Code processes");
    }
  }

  private closeLive(live: Live, why: string): void {
    if (live.closing) return;
    this.log(`closing the query of ${live.native} (${why})`);
    live.closing = true;
    if (live.idleTimer) clearTimeout(live.idleTimer);
    live.idleTimer = null;
    this.live.delete(live.native);
    if (live.pid !== null) this.ownPids.set(live.pid, Date.now());
    live.input.end();
    try {
      live.query.close();
    } catch {
      /* already gone */
    }
  }

  private touch(live: Live): void {
    live.lastUsed = Date.now();
    if (live.idleTimer) clearTimeout(live.idleTimer);
    live.idleTimer = null;
    if (this.idleMs > 0 && !live.busy()) {
      live.idleTimer = setTimeout(() => {
        live.idleTimer = null;
        if (!live.busy() && this.live.get(live.native) === live) this.closeLive(live, "idle");
      }, this.idleMs);
      live.idleTimer.unref();
    }
  }

  /**
   * The live query of a thread, opened as needed. A query is re-opened (with `resume`) only while
   * it is not busy — no turn, no open request, no background work (D160) — for a readable folder
   * it lacks (rare: the attachment folder is there from the first open) or for a change that was
   * deferred while background work ran. Otherwise the query is kept as it is.
   */
  private async ensureLive(native: NativeId, dirs: string[]): Promise<Live> {
    const orphan = this.orphans.get(native);
    if (orphan && !orphan.turnId) {
      // Idle when the previous hirdd died: its input is closed, so it ends on its own. Never a
      // second process on the same session while it runs (invariant 9).
      void this.pollOrphan(orphan);
      await Promise.race([orphan.exited, new Promise((r) => setTimeout(r, 10000).unref())]);
    }
    if (this.orphans.has(native)) throw new Error(ORPHAN_BUSY);
    const existing = this.live.get(native);
    if (!existing) return this.openLive(native, new Set(dirs));
    const missing = dirs.filter((d) => !existing.dirs.has(d));
    if (missing.length === 0 && !existing.reopenWanted) return existing;
    if (existing.busy()) {
      if (missing.length > 0) {
        for (const d of missing) existing.wantedDirs.add(d);
        this.log(`not re-opening the query of ${native} for a new readable folder while it is busy (${existing.background.size} background task(s)); Claude Code asks before reading there`);
      }
      return existing;
    }
    const all = new Set([...existing.dirs, ...existing.wantedDirs, ...dirs]);
    this.closeLive(existing, missing.length > 0 ? "a new readable folder" : (existing.reopenWanted ?? "a deferred change"));
    return this.openLive(native, all);
  }

  private async openLive(native: NativeId, dirs: Set<string>): Promise<Live> {
    const exe = this.requireExecutable();
    const sdk = await this.sdk();
    const s = await this.threadSettings(native);
    this.makeRoom();
    const live = new Live(native, s.cwd, dirs, s, (ev) => this.emit({ ...ev, thread: native } as ProviderEvent), this.configDir, this.options.storeToolImage);
    const resumed = s.stored === true;
    const spawnedBy = this.startingParents.get(native) ?? null;
    const extras = (await this.extrasHook?.({ native, cwd: s.cwd, resumed, ...(spawnedBy ? { spawnedBy } : {}) })) ?? {};
    await this.ensureIngress();
    // Allowed (never entered unless the thread's mode is bypass), so that switching to bypass
    // later is `setPermissionMode` on the live query, not a re-open — except as root, where
    // Claude Code refuses to start with it (see BYPASS_MODE).
    live.bypassAllowed = live.mode === BYPASS_MODE || !runsAsRoot();
    const options: Options = {
      cwd: s.cwd,
      pathToClaudeCodeExecutable: exe,
      env: this.options.env,
      includePartialMessages: true,
      includeHookEvents: true,
      // Match the CLI's acknowledgement to the submitted UUID, including on older CLIs.
      extraArgs: { "replay-user-messages": null },
      // Subagents' own text and thinking too, so that each one's transcript streams (D151).
      forwardSubagentText: true,
      ...(resumed ? { resume: native } : { sessionId: native }),
      ...(live.model ? { model: live.model } : {}),
      ...(live.effort ? { effort: live.effort as NonNullable<Options["effort"]> } : {}),
      // Fast mode (D125) is Claude Code's `fastMode` setting; set in the flag layer it is also
      // the Agent SDK's opt-in to fast mode.
      ...(live.fast ? { settings: { fastMode: true } } : {}),
      permissionMode: live.mode as PermissionMode,
      ...(live.bypassAllowed ? { allowDangerouslySkipPermissions: true } : {}),
      // Acts only while the query is in bypass mode (`askHook`); hooks are fixed at open.
      hooks: { PreToolUse: [{ matcher: ASK_TOOL, hooks: [(h, id, o) => this.askHook(live, h, id, o.signal)] }] },
      additionalDirectories: [...dirs],
      systemPrompt: { type: "preset", preset: "claude_code", ...(extras.appendSystemPrompt ? { append: extras.appendSystemPrompt } : {}) },
      ...(extras.mcpServers && Object.keys(extras.mcpServers).length > 0 ? { mcpServers: extras.mcpServers } : {}),
      ...(extras.mcpServersDelivery ? { mcpServersDelivery: extras.mcpServersDelivery } : {}),
      ...(extras.allowedTools && extras.allowedTools.length > 0 ? { allowedTools: extras.allowedTools } : {}),
      canUseTool: (toolName, input, opts) => this.canUseTool(live, toolName, input, opts),
      onElicitation: (request, opts) => this.onElicitation(live, request, opts.signal),
      stderr: (data) => {
        live.stderrTail = (live.stderrTail + data).slice(-2000);
      },
    };
    const budget = this.options.decodeBudget;
    const ingress = this.ingressSource;
    if (budget && ingress) {
      options.spawnClaudeCodeProcess = ({ command, args, cwd, env, signal }) => {
        const child = spawn(command, args, { cwd, env, signal, windowsHide: true, stdio: ["pipe", "pipe", "pipe"] });
        const stdout = new ClaudeStdoutInput(child.stdout, budget, 256 * 1024 * 1024, (bytes, received) => ingress.waitUntilReadable(bytes, received));
        live.stdoutGate = stdout;
        Object.defineProperty(child, "stdout", { value: stdout.stream });
        child.stderr.setEncoding("utf8").on("data", (text: string) => options.stderr?.(text));
        return child;
      };
    }
    live.query = sdk.query({ prompt: live.input, options });
    this.live.set(native, live);
    let stored: Promise<void> | undefined;
    if (!resumed) {
      s.stored = true;
      stored = this.save();
    }
    live.pidKnown = live.query
      .initializationResult()
      .then((r) => {
        live.peerInput = harnessVersionAtLeast(r?.claude_code_version ?? this.lastProbe?.harnessVersion, [2, 1, 330]);
        if (typeof r?.pid === "number") {
          live.pid = r.pid;
          this.ownPids.set(r.pid, Number.POSITIVE_INFINITY);
          if (!this.disposing && !live.ended) {
            const identity = this.children.add(r.pid, native, live.turn?.turnId ?? null);
            if (identity.state === "unknown") this.log(`cannot verify Claude Code PID ${r.pid} at launch: ${identity.error}`);
          }
        }
      })
      .catch(() => {});
    const consuming = this.consume(live);
    this.consumers.add(consuming);
    void consuming.then(() => this.consumers.delete(consuming), (error) => {
      this.log(`could not finish query ${live.native}: ${error}`);
    });
    await stored;
    return live;
  }

  private async consume(live: Live): Promise<void> {
    let failure: string | null = null;
    try {
      for await (const m of live.query) {
        try { await this.onMessage(live, m); }
        finally { live.stdoutGate?.consumed(m.type); }
        if (this.decodedInputWork) await this.decodedInputWork;
        if (this.ingressSource) await this.ingressSource.waitUntilReadable();
        else if (this.persistence.inputIsSlow) await this.persistence.waitForInput(this.inputStop.signal);
      }
    } catch (e) {
      failure = (e as Error).message;
    } finally {
      live.stdoutGate?.close();
    }
    for (const command of live.peerCommands.values()) command.acknowledge(new InputOutcomeUnknown(failure ?? "the Claude Code process closed during peer delivery"));
    live.peerCommands.clear();
    live.ended = true;
    live.endedWhy = failure ?? (live.stderrTail.trim().split("\n").pop() || null);
    // Nothing more can be handed to it: a prompt pushed now would start a turn no process
    // runs, a turn that would never end (a resumed session Claude Code cannot find, say).
    live.input.end();
    const prompt = live.prompt;
    live.prompt = null;
    if (prompt) {
      const error = prompt.taken
        ? new InputOutcomeUnknown(`Claude Code ended without confirming the prompt${live.endedWhy ? `: ${live.endedWhy}` : ""}`)
        : this.notTaken(live);
      prompt.settle(error);
    }

    if (live.pid !== null) {
      this.ownPids.set(live.pid, Date.now());
      this.children.remove(live.pid);
    }
    const wasLive = this.live.get(live.native) === live;
    if (wasLive) this.live.delete(live.native);
    if (live.idleTimer) clearTimeout(live.idleTimer);
    live.workflows.close();
    // Its subagents end with it (D151).
    for (const sub of live.subagents.values()) if (sub.running) this.endSubagent(live, sub, "stopped", "the Claude Code process ended");
    // The process is gone: nothing it asked can be answered any more.
    for (const p of [...live.requests.values()]) p.expire();
    // So is any background work it ran: said in the thread, never lost silently (D160).
    if (live.background.size > 0) {
      const why = live.closing ? "was closed" : "ended";
      this.log(`the Claude Code process of ${live.native} ${why} with ${live.background.size} background task(s) running`);
      this.notice(live, "warning", `Claude Code's process ${why} while background work was running in it; this stopped: ${describeTasks([...live.background.values()])}.`);
      live.background.clear();
    }
    live.commands.active.clear();
    this.publishCommands(live);
    if (live.turn) {
      if (live.turn.compact && !live.turn.interrupting) live.turn.compact.connectionLost = true;
      const detail = live.endedWhy;
      const why = live.closing ? "the Claude Code process was closed" : "the Claude Code process ended";
      this.finishTurn(live, live.turn.interrupting ? "interrupted" : "failed", detail ? `${why}: ${detail}` : why, null);
    }
  }

  private beginTurn(live: Live, turnId: TurnId, origin: TurnOrigin): TurnState {
    let end!: () => void;
    const ended = new Promise<void>((r) => (end = r));
    const turn: TurnState = { turnId, origin, interrupting: false, ended, end };
    live.turn = turn;
    live.translator.begin(turnId);
    if (live.pid !== null) this.children.setTurn(live.pid, turnId);
    if (live.idleTimer) clearTimeout(live.idleTimer);
    live.idleTimer = null;
    this.emit({ type: "turnStarted", thread: live.native, turnId, origin, at: new Date().toISOString() });
    return turn;
  }

  /** Work Claude Code started on its own (a background task finishing, say) gets a turn of its own. */
  private ensureTurn(live: Live, turnId?: string): TurnState {
    return live.turn ?? this.beginTurn(live, turnId ?? `auto-${randomUUID()}`, "external");
  }

  private finishTurn(live: Live, status: TurnStatus, error: string | null, usage: TokenUsage | null): void {
    const turn = live.turn;
    if (!turn) return;
    if (turn.compact && status !== "completed") turn.compact.error = error ?? "Claude Code interrupted compaction";
    for (const p of [...live.requests.values()]) if (p.turnId === turn.turnId) p.expire();
    live.translator.finish(status === "completed");
    live.asking.clear();
    live.turn = null;
    if (live.pid !== null) this.children.setTurn(live.pid, null);
    // The plan limit ended it (P630): say so, with when the limit resets if Claude Code said.
    const limit = turn.limited && status !== "interrupted" ? { limit: { resetsAt: this.limits.limitReset() } } : {};
    this.emit({ type: "turnCompleted", thread: live.native, turnId: turn.turnId, status, error, usage, at: new Date().toISOString(), ...limit });
    turn.end();
    this.touch(live);
    void this.refreshInfo(live.native);
  }

  private confirmPrompt(live: Live, id: string): boolean {
    const prompt = live.prompt;
    if (!prompt || prompt.id !== id) return false;
    live.prompt = null;
    if (live.turn) {
      prompt.settle(new InputOutcomeUnknown("Claude Code took the prompt while a different turn was running"));
    } else {
      this.beginTurn(live, id, prompt.origin);
      prompt.settle();
    }
    return true;
  }

  private async onMessage(live: Live, m: SDKMessage): Promise<void> {
    // Emitted by the SDK on the streaming CLI's stdout, absent from SDKMessage.
    const lifecycle = m as unknown as { type: string; command_uuid: string; state: string };
    if (lifecycle.type === "command_lifecycle") {
      const { command_uuid: id, state } = lifecycle;
      if (live.prompt?.id === id) {
        if (state === "started") this.confirmPrompt(live, id);
        if (state === "refused" || state === "discarded" || state === "cancelled") {
          const prompt = live.prompt;
          live.prompt = null;
          live.ours.delete(id);
          prompt.settle(new Error(`Claude Code ${state} the prompt`));
        }
        return;
      }
      const command = live.peerCommands.get(id);
      if (!command) return;
      if (state === "refused" || state === "discarded" || state === "cancelled") {
        command.acknowledge(state === "cancelled"
          ? new InputOutcomeUnknown("Claude Code cancelled the queued peer command")
          : new PeerInputDenied("Claude Code declined the message under the recipient’s cross-session policy"));
        live.peerCommands.delete(id);
        if (!live.busy()) this.touch(live);
        return;
      }
      if (state === "started") {
        command.started = true;
        if (!live.turn) {
          try { await command.beforeFollowOn?.(id); }
          catch (error) {
            command.acknowledge(new InputOutcomeUnknown(`Claude Code started the peer turn while HIRD could not confirm its mesh state: ${error}`));
            this.log(`Claude Code peer turn ${id} started: ${error}`);
          }
          this.beginTurn(live, id, "mesh");
        }
      }
      if (state === "queued" || state === "started" || state === "completed") command.acknowledge();
      if (state === "completed") live.peerCommands.delete(id);
      return;
    }
    if (m.type === "system") {
      if (m.subtype === "hook_response") return this.onHookResponse(live, m);
      if (m.subtype === "informational") {
        const outcome = (m as { prompt_submit_outcome?: { kind?: unknown; reason?: unknown } }).prompt_submit_outcome;
        if (m.prevent_continuation && (outcome?.kind === "blocked_by_hook" || outcome?.kind === "stopped_by_hook")) {
          const reason = typeof outcome.reason === "string" ? outcome.reason.trim() : "";
          this.recordPromptBlock(live, reason);
          return;
        }
      }
      live.workflows.task(m as unknown as Record<string, unknown>);
    }
    if (live.commands.message(m)) this.publishCommands(live);
    if (m.type === "rate_limit_event") return this.limits.applyEvent(m.rate_limit_info);
    const msg = m as SDKMessage & { parent_tool_use_id?: string | null; uuid?: string };
    // Inside a subagent (D151): its own transcript, not this one's (the Agent tool call stands for it here).
    if (msg.parent_tool_use_id || (m as { agent_id?: unknown }).agent_id) {
      this.onSubagentMessage(live, m);
      return;
    }
    switch (m.type) {
      case "stream_event":
        this.ensureTurn(live);
        live.translator.stream(m.event as unknown as Record<string, unknown>);
        return;
      case "assistant": {
        const turn = this.ensureTurn(live);
        // Claude's local command refusal can arrive as a synthetic assistant message and
        // even be followed by a successful result. Keep its actual error for the reply.
        if (turn.compact && !turn.compact.confirmed && m.message.model === "<synthetic>") {
          const text = m.message.content.flatMap((block) => block.type === "text" ? [block.text] : []).join("\n").trim();
          if (text.startsWith("Error:")) {
            turn.compact.error = text;
            return;
          }
        }
        if (m.error === "rate_limit") turn.limited = true;
        live.translator.assistant(m.message as unknown as Record<string, unknown>, m.uuid, m.error ?? null);
        return;
      }
      case "user": {
        const content = (m.message as { content?: unknown }).content;
        const uuid = typeof msg.uuid === "string" ? msg.uuid : null;
        if (uuid && this.confirmPrompt(live, uuid)) return;
        if (uuid && live.ours.has(uuid)) return;
        if ((m as { isReplay?: boolean }).isReplay) return;
        this.ensureTurn(live, uuid ?? undefined);
        live.translator.user(content, uuid, (m as { origin?: unknown }).origin, (m as { tool_use_result?: unknown }).tool_use_result, flagsOf(m), true);
        return;
      }
      case "result": {
        // Some stream clients only get the zero-model-turn result carrying the hook's reason.
        if (m.num_turns === 0 && m.subtype === "success" && !live.turn?.promptBlock
          && m.result.startsWith("UserPromptSubmit operation blocked by hook:\n")) {
          const reason = m.result.split(/\n{2,}Original prompt:/, 1)[0]!
            .slice("UserPromptSubmit operation blocked by hook:\n".length).trim();
          this.recordPromptBlock(live, reason);
        }
        const turn = live.turn;
        if (!turn) return;
        // During the model answer, a zero-turn result can be either a context-only append
        // or an explicit refusal to answer the shell prompt.
        if (turn.shell && (turn.shell.phase === "running" || (m.num_turns === 0 && !turn.promptBlock))) return;
        const usage = usageOf(m.usage);
        // Asked for fast mode, and Claude Code says the turn did not get it (D125): said in
        // the transcript, with Claude Code's reason, never hidden.
        const fms = (m as { fast_mode_state?: string; fast_mode_disabled_reason?: string });
        if (live.fast && typeof fms.fast_mode_state === "string" && fms.fast_mode_state !== "on") {
          const why = fms.fast_mode_disabled_reason ? ` (${fms.fast_mode_disabled_reason})` : fms.fast_mode_state === "cooldown" ? " (cooling down after a rate limit)" : "";
          const item = { id: `notice:fast:${turn.turnId}`, turnId: turn.turnId, status: "completed", kind: "notice", noticeKind: "warning", text: `Claude Code did not run this turn in fast mode${why}.${fms.fast_mode_state === "cooldown" ? "" : " Fast mode is now off for this thread."}` } as const;
          this.emit({ type: "itemStarted", thread: live.native, item });
          this.emit({ type: "itemCompleted", thread: live.native, item });
          // A refusal (not a cooldown, which passes): fast mode goes off for this thread.
          // (`live.fast` stays as it is: the next turn, asked without fast mode, switches the
          // query's setting off through `applyFlagSettings`.)
          if (fms.fast_mode_state !== "cooldown") this.emit({ type: "fastRefused", thread: live.native });
        }
        if (turn.promptBlock && m.num_turns === 0 && !turn.interrupting) {
          this.finishTurn(live, "failed", utf8Head(turn.promptBlock, 4096), usage);
        } else if (m.subtype === "success" && !m.is_error && turn.compact && !turn.compact.confirmed) {
          this.finishTurn(live, "failed", turn.compact.error ?? "Claude Code did not confirm compaction", usage);
        } else if (m.subtype === "success" && !m.is_error) this.finishTurn(live, "completed", null, usage);
        else if (turn.interrupting) this.finishTurn(live, "interrupted", null, usage);
        else {
          const errors = "errors" in m && Array.isArray(m.errors) ? m.errors.join("; ") : "";
          this.finishTurn(live, "failed", errors || ("result" in m ? String(m.result) : m.subtype), usage);
        }
        return;
      }
      case "system": {
        const sys = m as {
          subtype?: string; model?: string; permissionMode?: string; uuid?: string; capabilities?: string[];
          message_uuid?: string; state?: string;
        };
        if (sys.subtype === "init") {
          live.cancelQueued = sys.capabilities?.includes("interrupt_cancel_queued_v1") === true;
          const applied: AppliedSettings = {};
          if (live.model) applied.model = live.model;
          else if (sys.model) applied.model = sys.model;
          if (sys.permissionMode) applied.mode = live.reportedMode = sys.permissionMode;
          if (live.effort) applied.effort = live.effort;
          this.emit({ type: "settingsChanged", thread: live.native, applied });
        } else if (sys.subtype === "status" && typeof sys.permissionMode === "string") {
          this.onReportedMode(live, sys.permissionMode);
        } else if (sys.subtype === "peer_message_hold" && sys.state === "held" && sys.message_uuid) {
          const command = live.peerCommands.get(sys.message_uuid);
          if (command) {
            command.expired = true;
            command.acknowledge(new InputOutcomeUnknown("Claude Code held the message for review under the recipient’s cross-session policy"));
          }
        } else if (sys.subtype === "background_tasks_changed") {
          this.onBackgroundTasks(live, (m as { tasks?: unknown }).tasks);
        } else if (sys.subtype === "compact_boundary" && live.turn) {
          const metadata = (m as { compact_metadata?: { trigger?: string } }).compact_metadata;
          if (live.turn.compact && metadata?.trigger === "manual") {
            live.turn.compact.confirmed = true;
            live.turn.compact.error = null;
          }
          const item = { id: `compact:${sys.uuid ?? randomUUID()}`, turnId: live.turn.turnId, status: "completed", kind: "notice", noticeKind: "compaction", text: "Context compacted" } as const;
          this.emit({ type: "itemStarted", thread: live.native, item });
          this.emit({ type: "itemCompleted", thread: live.native, item });
        } else if (sys.subtype === "local_command_output" && live.turn?.compact && !live.turn.compact.confirmed) {
          const content = (m as { content?: string }).content;
          if (content) live.turn.compact.error = content.trim();
        } else if (sys.subtype === "task_started" || sys.subtype === "task_updated" || sys.subtype === "task_notification") {
          this.onTask(live, m as unknown as Record<string, unknown>);
        }
        return;
      }
      default:
        return;
    }
  }

  // ── Live subagents (D151) ──────────────────────────────────────────────────────────────

  /**
   * A task event of the running query. A subagent task (`local_agent`, or one that names a
   * subagent type) is one of Claude Code's own subagents: it becomes a conversation of its
   * own under this one the moment it starts, runs a turn there while it works, and ends with
   * the harness's status. Its task id is its agent id (sdk.d.ts: `agent_id` is "the
   * `task_id` of its task events").
   */
  private onTask(live: Live, t: Record<string, unknown>): void {
    const taskId = typeof t.task_id === "string" ? t.task_id : null;
    if (!taskId) return;
    const str = (v: unknown) => (typeof v === "string" && v ? v : null);
    if (t.subtype === "task_started") {
      const isAgent = t.task_type === "local_agent" || typeof t.subagent_type === "string";
      if (!isAgent || t.skip_transcript === true) return;
      const known = live.subagents.get(taskId);
      const native = subagentNative(live.native, taskId);
      const sub: LiveSubagent = known ?? {
        native,
        agentId: taskId,
        toolUseId: str(t.tool_use_id),
        agentType: str(t.subagent_type),
        description: str(t.description) ?? str(t.subagent_type) ?? "Subagent",
        prompt: str(t.prompt),
        turnId: `task:${str(t.run_id) ?? taskId}`,
        createdAt: new Date().toISOString(),
        translator: new LiveTranslator((ev) => this.emit({ ...ev, thread: native } as ProviderEvent), live.cwd, this.options.storeToolImage),
        running: false,
      };
      if (known) {
        // A resumed subagent: a new run, the same conversation.
        known.turnId = `task:${str(t.run_id) ?? `${taskId}:${randomUUID().slice(0, 8)}`}`;
        if (str(t.prompt)) known.prompt = str(t.prompt);
      }
      live.subagents.set(taskId, sub);
      if (sub.toolUseId) {
        live.subagentByToolUse.set(sub.toolUseId, taskId);
        // The Agent call that started it names it, and opens its conversation (D164).
        live.translator.subagentStarted(sub.toolUseId, taskId, str(t.description), sub.agentType);
      }
      sub.running = true;
      this.emitSubagent(live, sub);
      this.publishCommands(live);
      sub.translator.begin(sub.turnId);
      this.emit({ type: "turnStarted", thread: native, turnId: sub.turnId, origin: "external", at: new Date().toISOString() });
      return;
    }
    const sub = live.subagents.get(taskId);
    if (!sub) return;
    if (t.subtype === "task_updated") {
      const status = (t.patch && typeof t.patch === "object" ? (t.patch as { status?: unknown }).status : undefined) ?? null;
      if (status === "completed") this.endSubagent(live, sub, "completed", null);
      else if (status === "failed") this.endSubagent(live, sub, "failed", str((t.patch as { error?: unknown }).error));
      else if (status === "killed") this.endSubagent(live, sub, "stopped", null);
      return;
    }
    // task_notification: the run settled.
    const status = t.status === "completed" ? "completed" : t.status === "failed" ? "failed" : "stopped";
    this.endSubagent(live, sub, status, status === "failed" ? str(t.summary) : null);
  }

  /** A message a subagent produced: into its own conversation. */
  private onSubagentMessage(live: Live, m: SDKMessage): void {
    const msg = m as SDKMessage & { parent_tool_use_id?: string | null; agent_id?: string; uuid?: string };
    const agentId = msg.agent_id ?? (msg.parent_tool_use_id ? live.subagentByToolUse.get(msg.parent_tool_use_id) : undefined);
    const sub = agentId ? live.subagents.get(agentId) : undefined;
    if (!sub || !sub.running) return; // not one shown as its own conversation, or already over
    if (m.type === "assistant") sub.translator.assistant(m.message as unknown as Record<string, unknown>, m.uuid, m.error ?? null);
    else if (m.type === "user") {
      const content = (m.message as { content?: unknown }).content;
      sub.translator.user(content, typeof msg.uuid === "string" ? msg.uuid : null, (m as { origin?: unknown }).origin, (m as { tool_use_result?: unknown }).tool_use_result, flagsOf(m));
    }
  }

  /** A subagent's run ended (or its process went away): its turn ends with that status. */
  private endSubagent(live: Live, sub: LiveSubagent, status: SubagentStatus, error: string | null): void {
    if (!sub.running) return;
    sub.running = false;
    // Its run is over: nothing waits on what it asked any more (D162).
    for (const p of [...live.requests.values()]) if (p.thread === sub.native && p.turnId === sub.turnId) p.expire();
    sub.translator.finish(status === "completed");
    const turnStatus: TurnStatus = status === "completed" ? "completed" : status === "failed" ? "failed" : "interrupted";
    this.emit({ type: "turnCompleted", thread: sub.native, turnId: sub.turnId, status: turnStatus, error, usage: null, at: new Date().toISOString() });
    this.emitSubagent(live, sub, status);
  }

  private emitSubagent(live: Live, sub: LiveSubagent, status?: SubagentStatus): void {
    const s = this.settings[live.native];
    const info = this.subagentInfo({ native: live.native, cwd: live.cwd ?? s?.cwd ?? "", updatedAt: new Date().toISOString(), archived: false }, sub.agentId, null);
    info.subagent = { ...info.subagent!, status: status ?? (sub.running ? "running" : "completed") };
    info.updatedAt = new Date().toISOString();
    this.emit({ type: "threadChanged", info });
  }

  /**
   * Claude Code's full set of live background tasks (replace semantics; verified: emitted on
   * every start and end, for the main thread's and subagents' tasks alike, and empty once all
   * end). While it is non-empty the query is busy: no idle timer runs and it is never chosen to
   * make room. When it empties, the idle clock starts.
   */
  private onBackgroundTasks(live: Live, tasks: unknown): void {
    if (!Array.isArray(tasks)) return;
    const had = live.background.size > 0;
    live.background.clear();
    for (const t of tasks) {
      const r = (t ?? {}) as { task_id?: unknown; task_type?: unknown; description?: unknown; subagent_type?: unknown; ambient?: unknown };
      if (typeof r.task_id !== "string" || r.ambient === true) continue;
      live.background.set(r.task_id, {
        type: typeof r.task_type === "string" ? r.task_type : "task",
        description: typeof r.description === "string" ? r.description : "",
        ...(typeof r.subagent_type === "string" ? { subagentType: r.subagent_type } : {}),
      });
    }
    live.commands.replace(tasks, typeof live.query.stopTask === "function");
    this.publishCommands(live);
    const has = live.background.size > 0;
    if (has && live.idleTimer) {
      clearTimeout(live.idleTimer);
      live.idleTimer = null;
    }
    if (had && !has && !live.busy()) this.touch(live);
  }

  private commandOwner(live: Live, parent?: string): NativeId {
    return (parent && live.subagents.get(parent)?.native) || live.native;
  }

  private publishCommands(live: Live): void {
    const owners = new Map<NativeId, RunningCommand[]>();
    for (const shell of live.commands.active.values()) {
      const owner = this.commandOwner(live, shell.parent);
      const command = live.commands.enrich(shell);
      if (command) {
        const turnId = (shell.parent && live.subagents.get(shell.parent)?.turnId) || live.turn?.turnId || "";
        const item = { id: `notice:command:${shell.view.id}`, turnId, status: "completed", kind: "notice", noticeKind: "info", text: "Started background command" } as const;
        this.emit({ type: "itemCompleted", thread: owner, item });
      }
      const views = owners.get(owner) ?? [];
      views.push(shell.view);
      owners.set(owner, views);
    }
    for (const owner of new Set([...live.commandOwners, ...owners.keys()])) {
      this.emit({ type: "runningCommands", thread: owner, commands: owners.get(owner) ?? [], ...(owner !== live.native ? { controller: live.native } : {}) });
    }
    live.commandOwners = new Set(owners.keys());
  }

  private findCommand(native: NativeId, id: string) {
    for (const live of this.live.values()) {
      if (live.closing) continue;
      for (const shell of live.commands.active.values()) {
        if (shell.view.id === id && this.commandOwner(live, shell.parent) === native) return { live, shell };
      }
    }
    return null;
  }

  async commandLogs(native: NativeId, id: string) {
    return claudeCommandLogs(this.findCommand(native, id)?.shell.outputPath);
  }

  async stopCommand(native: NativeId, id: string): Promise<boolean> {
    const found = this.findCommand(native, id);
    if (!found || typeof found.live.query.stopTask !== "function") return false;
    try {
      await found.live.query.stopTask(found.shell.taskId);
    } catch {
      throw new RpcError("outcome_unknown", "Claude Code did not confirm whether the command stopped.");
    }
    return true;
  }

  async stopWorkflow(native: NativeId, item: string): Promise<boolean> {
    const live = this.live.get(native);
    if (!live || live.closing || live.ended) return false;
    try {
      return await live.workflows.stop(item);
    } catch {
      throw new RpcError("outcome_unknown", "Claude Code did not confirm whether the workflow stopped.");
    }
  }

  private onHookResponse(live: Live, message: SDKHookResponseMessage): void {
    const label = message.hook_name || message.hook_event;
    if (!label) return;
    const promptHook = message.hook_event === "UserPromptSubmit";
    if (message.outcome === "error") {
      const blocked = message.exit_code === 2 && (promptHook || message.hook_event === "PreToolUse");
      const text = promptHook && blocked ? `${label} hook blocked the prompt` : `${label} hook ${blocked ? "blocked" : "failed"}`;
      const body = message.stderr?.trim() || message.output?.trim() || message.stdout?.trim()
        || (typeof message.exit_code === "number" ? `Hook exited with code ${message.exit_code}` : "");
      this.hookNotice(live, message.uuid, label, text, body, promptHook && blocked ? "error" : "warning");
      if (promptHook && blocked && live.turn) live.turn.promptHookNotice = true;
      return;
    }
    if (message.outcome !== "success" || promptHook || !message.stdout?.trimStart().startsWith("{")) return;
    // Exit zero can also return a blocking decision. UserPromptSubmit has a separate,
    // authoritative admission outcome. PreToolUse can deny in its event-specific output.
    let decision: { decision?: unknown; reason?: unknown; continue?: unknown; stopReason?: unknown;
      hookSpecificOutput?: { hookEventName?: unknown; permissionDecision?: unknown; permissionDecisionReason?: unknown } } | null;
    try { decision = JSON.parse(message.stdout); } catch { return; }
    if (!decision) return;
    const tool = decision.hookSpecificOutput;
    const deniedTool = message.hook_event === "PreToolUse" && tool?.hookEventName === "PreToolUse" && tool.permissionDecision === "deny";
    if (decision.continue !== false && decision.decision !== "block" && !deniedTool) return;
    const requestedStop = decision.continue === false;
    const reason = deniedTool ? tool?.permissionDecisionReason : requestedStop ? decision.stopReason : decision.reason;
    const body = typeof reason === "string" ? reason.trim() : "";
    if (message.hook_event === "SessionStart" || (requestedStop && !deniedTool && decision.decision !== "block")) {
      // A success frame describes the request in the hook's output. SessionStart can
      // return continue:false and the harness still runs the prompt.
      this.hookNotice(live, message.uuid, label, `${label} hook requested a stop`, body, "info");
      return;
    }
    this.hookNotice(live, message.uuid, label, `${label} hook blocked`, body, "warning", message.hook_event === "Stop");
  }

  private recordPromptBlock(live: Live, reason: string): void {
    // A prompt rejected before its user echo still belongs to this submitted turn.
    if (!live.turn && live.prompt?.taken) this.confirmPrompt(live, live.prompt.id);
    const turn = live.turn;
    const text = "UserPromptSubmit hook blocked the prompt";
    if (turn) turn.promptBlock = reason || text;
    if (!turn?.promptHookNotice) this.hookNotice(live, undefined, "UserPromptSubmit", text, reason, "error");
  }

  private hookNotice(live: Live, uuid: string | undefined, hookEvent: string, text: string, body: string,
    noticeKind: "warning" | "error" | "info", repeat = false): void {
    const turnId = live.turn?.turnId ?? "";
    const grouped = repeat && !!turnId;
    const id = grouped ? hookGroupId(turnId, hookEvent, body) : `notice:hook:${uuid ?? randomUUID()}`;
    const item: Item = { id, turnId, status: "completed", kind: "notice", noticeKind, text, ...(body ? { body } : {}),
      details: { hookEvent, ...(grouped ? { hookCount: 1 } : {}) } };
    this.emit({ type: "itemCompleted", thread: live.native, item });
  }

  /** A notice item in the thread's transcript, in its running turn if there is one. */
  private notice(live: Live, noticeKind: "warning" | "info", text: string): void {
    const item = { id: `notice:${randomUUID()}`, turnId: live.turn?.turnId ?? "", status: "completed", kind: "notice", noticeKind, text } as const;
    this.emit({ type: "itemStarted", thread: live.native, item });
    this.emit({ type: "itemCompleted", thread: live.native, item });
  }

  /**
   * A change that needs a re-open (with `resume`; the query opens with the thread's settings).
   * While background work runs it is kept for the first turn after the work ends (`ensureLive`)
   * and said in the transcript (D160); otherwise the query is re-opened now.
   */
  private async reopenFor(live: Live, why: string, deferredText: string): Promise<Live> {
    if (live.hasBackground()) {
      if (live.reopenWanted !== why) this.notice(live, "info", deferredText);
      live.reopenWanted = why;
      this.log(`deferring the re-open of ${live.native} (${why}): ${live.background.size} background task(s) run in it`);
      return live;
    }
    const dirs = new Set([...live.dirs, ...live.wantedDirs]);
    this.closeLive(live, why);
    return this.openLive(live.native, dirs);
  }

  // ── Requests ───────────────────────────────────────────────────────────────────────────

  /**
   * Where a request is raised (D162). One a subagent makes (`canUseTool`'s `agentID`, the
   * hook's `agent_id`: the subagent's task id, verified on 2.1.330) goes to that subagent's own
   * thread, in its running turn: the parent's turn is never opened or held for it. One from the
   * session's own conversation goes to its running turn. Any other — a subagent HIRD does not
   * show, or a request while no turn runs — stays on the parent bound to no turn: no turn is
   * opened for it, so the composer stays usable (Claude Code takes a new message while a
   * permission prompt is pending), and no turn's end withdraws it.
   */
  private requestHome(live: Live, agentId: string | undefined): { thread: NativeId; turnId: TurnId } {
    if (agentId) {
      const sub = live.subagents.get(agentId);
      if (sub?.running) return { thread: sub.native, turnId: sub.turnId };
      return { thread: live.native, turnId: "" };
    }
    return { thread: live.native, turnId: live.turn?.turnId ?? "" };
  }

  /**
   * Claude Code changed its own permission mode (`system/status`, verified on 2.1.332: an
   * allowed `ExitPlanMode` reports `default` at once; a denied one reports nothing and stays
   * in Plan). Leaving an assigned Plan is kept as the mode the harness chose — nothing is
   * restored here. A transient plan inside another mode only changes the reported state.
   */
  private onReportedMode(live: Live, mode: string): void {
    live.reportedMode = mode;
    if (live.mode !== PLAN_MODE || mode === PLAN_MODE) return;
    live.mode = mode;
    const settings = this.settings[live.native];
    if (settings) {
      settings.mode = mode;
      this.saveLater();
    }
    void this.applied(live).then((applied) => this.emit({ type: "settingsChanged", thread: live.native, applied }));
  }

  private raise(live: Live, agentId: string | undefined, requestId: string, request: RaisedRequest, signal: AbortSignal, settle: (response: RequestResponse | null) => void, userRule: string | null = null, planExit = false, plan: string | null = null): void {
    const home = this.requestHome(live, agentId);
    let open = true;
    let announcing: Promise<void> | undefined;
    const close = () => {
      open = false;
      live.requests.delete(requestId);
      signal.removeEventListener("abort", onAbort);
      if (!live.busy()) this.touch(live);
    };
    const pending: Pending = {
      requestId,
      thread: home.thread,
      turnId: home.turnId,
      request,
      answer: (response) => {
        if (!open) return;
        close();
        settle(response);
      },
      expire: () => {
        if (!open) return;
        close();
        const expired = { type: "requestExpired", thread: home.thread, requestId } as const;
        if (announcing) {
          const expiry = announcing.then(() => this.publishCritical(expired)).then(() => {});
          this.criticalInput.add(expiry);
          const settled = () => this.criticalInput.delete(expiry);
          void expiry.then(settled, settled);
        } else this.publishCritical(expired);
        settle(null);
      },
    };
    const onAbort = () => pending.expire();
    live.requests.set(requestId, pending);
    if (live.idleTimer) clearTimeout(live.idleTimer);
    live.idleTimer = null;
    signal.addEventListener("abort", onAbort, { once: true });
    // Raised at once, with the mode the query is in: hirdd answers a tool approval itself only
    // in a mode that never asks (P342); anything else stays pending for as long as the user takes.
    announcing = this.publishCritical({ type: "requestRaised", thread: home.thread, turnId: home.turnId, requestId, request, blocking: true, mode: live.mode, ...(userRule ? { userRule } : {}), ...(planExit && home.turnId ? { delegablePlanExit: true } : {}),
      // The proposal follows its own request, once that is durable: the same id, and the
      // Markdown the harness showed before anything answered it.
      ...(plan && home.turnId ? { persisted: (error?: unknown) => {
        if (!error) this.publishCritical({ type: "planProposed", thread: home.thread, turnId: home.turnId, nativeId: requestId, markdown: plan, requestId });
      } } : {}) });
    if (signal.aborted) pending.expire();
  }

  private async canUseTool(
    live: Live,
    toolName: string,
    input: Record<string, unknown>,
    opts: Parameters<NonNullable<Options["canUseTool"]>>[2],
  ): Promise<PermissionResult> {
    if (!this.ingressSource && this.persistence.inputIsSlow) await this.persistence.waitForInput(opts.signal);
    const extra = (opts as { decisionReasonType?: unknown }).decisionReasonType;
    const reasonType = typeof extra === "string" ? extra : null;
    const ctx: ToolPermissionContext = {
      toolName,
      input,
      cwd: live.cwd,
      ...(opts.suggestions ? { suggestions: opts.suggestions } : {}),
      ...(opts.blockedPath ? { blockedPath: opts.blockedPath } : {}),
      ...(opts.decisionReason ? { decisionReason: opts.decisionReason } : {}),
      ...(opts.title ? { title: opts.title } : {}),
      ...(opts.displayName ? { displayName: opts.displayName } : {}),
      ...(opts.description ? { description: opts.description } : {}),
      ...(opts.suppressAlwaysAllowRule ? { suppressAlwaysAllowRule: true } : {}),
      ...(opts.mcpServer ? { mcpServer: opts.mcpServer } : {}),
      ...(opts.agentID ? { agentID: opts.agentID } : {}),
      ...(opts.matchedAskRule ? { matchedAskRule: opts.matchedAskRule } : {}),
      ...(opts.defaultToNo ? { defaultToNo: true } : {}),
      // Sent by Claude Code 2.1.330 alongside `decisionReason`, not declared in sdk.d.ts.
      ...(reasonType ? { decisionReasonType: reasonType } : {}),
    };
    // The tool_use id, so that the request item has the same id in history.
    const requestId = opts.toolUseID || opts.requestId || randomUUID();
    if (toolName === ASK_TOOL) {
      return this.askQuestion(live, opts.agentID, requestId, input, opts.signal).then((answered) =>
        answered ? { behavior: "allow", updatedInput: answered } : { behavior: "deny", message: "The request was withdrawn before the user answered." },
      );
    }
    const request = approvalRequest(ctx);
    // Forced by the user's own `permissions.ask` rule: `matchedAskRule` per sdk.d.ts, but
    // 2.1.330 was seen (in bypass) to send only the undeclared `decisionReasonType: "rule"`.
    const rule = opts.matchedAskRule
      ? `${opts.matchedAskRule.toolName}${opts.matchedAskRule.ruleContent ? `(${opts.matchedAskRule.ruleContent})` : ""} (${opts.matchedAskRule.source})`
      : reasonType === "rule"
        ? "a permission rule in the user's settings"
        : null;
    return new Promise<PermissionResult>((resolve) => {
      this.raise(live, opts.agentID, requestId, request, opts.signal, (response) => {
        if (!response) resolve({ behavior: "deny", message: "The request was withdrawn before the user answered." });
        else resolve(approvalResult(ctx, response));
      }, rule, delegablePlanExit(ctx, live.mode, rule), proposedPlan(ctx, rule));
    });
  }

  /**
   * Raises an `AskUserQuestion` call as a question request, once per tool_use id, and resolves
   * with the tool input with the answers filled in (null when withdrawn). In bypass mode
   * Claude Code may not consult `canUseTool`, so a PreToolUse hook asks too; whichever comes
   * first raises the question and the other waits for the same answer.
   */
  private askQuestion(live: Live, agentId: string | undefined, requestId: string, input: Record<string, unknown>, signal: AbortSignal): Promise<Record<string, unknown> | null> {
    const inFlight = live.asking.get(requestId);
    if (inFlight) return inFlight;
    const raise = () => new Promise<Record<string, unknown> | null>((resolve) => {
      this.raise(live, agentId, requestId, { requestKind: "question", questions: normaliseQuestions(input) }, signal, (response) => {
        resolve(response ? answeredInput(input, response) : null);
      });
    });
    const answer = !this.ingressSource && this.persistence.inputIsSlow ? this.persistence.waitForInput(signal).then(raise) : raise();
    live.asking.set(requestId, answer);
    return answer;
  }

  /**
   * The PreToolUse hook for `AskUserQuestion`. Registered on every query (hooks are fixed at
   * open, and a query enters bypass with `setPermissionMode`); it acts only in bypass mode, where
   * Claude Code may not consult `canUseTool`.
   */
  private async askHook(live: Live, hook: HookInput, toolUseId: string | undefined, signal: AbortSignal): Promise<HookJSONOutput> {
    if (hook.hook_event_name !== "PreToolUse" || hook.tool_name !== ASK_TOOL || live.mode !== BYPASS_MODE) return {};
    const input = (hook.tool_input && typeof hook.tool_input === "object" ? hook.tool_input : {}) as Record<string, unknown>;
    const answered = await this.askQuestion(live, hook.agent_id, toolUseId || hook.tool_use_id || randomUUID(), input, signal);
    if (!answered) return { hookSpecificOutput: { hookEventName: "PreToolUse", permissionDecision: "deny", permissionDecisionReason: "The request was withdrawn before the user answered." } };
    return { hookSpecificOutput: { hookEventName: "PreToolUse", permissionDecision: "allow", updatedInput: answered } };
  }

  private async onElicitation(live: Live, request: ElicitationRequest, signal: AbortSignal): Promise<ElicitationResult> {
    if (!this.ingressSource && this.persistence.inputIsSlow) await this.persistence.waitForInput(signal);
    const raised: RaisedRequest = {
      requestKind: "form",
      message: request.message,
      source: request.serverName,
      schema: request.mode === "url" ? { url: request.url ?? null } : (request.requestedSchema ?? null),
    };
    return new Promise((resolve) => {
      // An MCP server's form does not say which agent asked: the session's own (D162).
      this.raise(live, undefined, `elicit-${randomUUID()}`, raised, signal, (response) => {
        if (!response) resolve({ action: "cancel" });
        else if (response.requestKind === "form") resolve({ action: "accept", content: response.values as NonNullable<ElicitationResult["content"]> });
        else resolve({ action: "decline" });
      });
    });
  }

  hasPendingRequest(thread: NativeId, requestId: string): boolean {
    const live = this.live.get(thread) ?? this.live.get(parseSubagentNative(thread)?.sessionId ?? "");
    return live?.requests.get(requestId)?.thread === thread;
  }

  questionDecline(thread: NativeId, requestId: string): (() => void) | undefined {
    const live = this.live.get(thread) ?? this.live.get(parseSubagentNative(thread)?.sessionId ?? "");
    const pending = live?.requests.get(requestId);
    if (!pending || pending.thread !== thread
      || (pending.request.requestKind !== "question" && pending.request.requestKind !== "form")) return undefined;
    return () => {
      if (live?.requests.get(requestId) !== pending) throw new Error("The original Claude Code request closed.");
      if (this.ingressSource && !this.ingressSource.canAnswer()) throw new Error("Claude Code input storage is behind.");
      // AskUserQuestion maps null to tool denial; elicitation maps it to cancel.
      pending.answer(null);
    };
  }

  async respond(thread: NativeId, requestId: string, response: RequestResponse): Promise<void> {
    if (this.ingressSource && !this.ingressSource.canAnswer()) throw new Error("storage is behind on Claude Code input; the answer was not sent");
    // A subagent's request is held by its session's query (D162).
    const live = this.live.get(thread) ?? this.live.get(parseSubagentNative(thread)?.sessionId ?? "");
    const pending = live?.requests.get(requestId);
    if (!live || !pending || pending.thread !== thread) throw new Error(`request ${requestId} is not pending in Claude Code`);
    if (response.requestKind !== pending.request.requestKind) {
      throw new Error(`request ${requestId} is a ${pending.request.requestKind}, not a ${response.requestKind}`);
    }
    pending.answer(response);
    await this.publishCritical({ type: "requestResolved", thread, requestId, by: "client", answer: response });
  }

  // ── Turns ──────────────────────────────────────────────────────────────────────────────

  private async userContent(input: ProviderInput): Promise<SDKUserMessage["message"]["content"]> {
    if (input.images.length === 0) return input.text;
    const blocks: Array<Record<string, unknown>> = [];
    if (input.text) blocks.push({ type: "text", text: input.text });
    for (const img of input.images) {
      const data = await fs.promises.readFile(img.path);
      const mediaType = img.mediaType && IMAGE_FORMATS.includes(img.mediaType) ? img.mediaType : sniffImage(data.subarray(0, 16));
      if (!mediaType) throw new Error(`${path.basename(img.path)} is not an image Claude Code accepts (${IMAGE_FORMATS.join(", ")})`);
      blocks.push({ type: "image", source: { type: "base64", media_type: mediaType, data: data.toString("base64") } });
    }
    return blocks as unknown as SDKUserMessage["message"]["content"];
  }

  private peerMessage(live: Live, input: ProviderInput, id: string): SDKUserMessage | null {
    const source = input.mesh?.find((m) => m.kind !== "notice") ?? input.mesh?.find((m) => m.wake);
    if (!live.peerInput || !source) return null;
    const sameSender = !source.wake && input.mesh!.every((m) => m.kind === "notice" || m.from === source.from);
    const from = sameSender ? source.from : "hird";
    const name = sameSender ? source.fromLabel : "HIRD";
    // A wake the thread asked for itself carries the session's own class. With none, Claude Code
    // holds it in a session that bypasses permissions (cause `no-mode-asserted`, verified on
    // 2.1.332) and lets it expire: the model never sees it (wake-uncertain-continues).
    const ownWake = !sameSender && input.mesh!.every((m) => m.ownWake === true);
    const fromMode = ownWake
      ? ((live.reportedMode ?? live.mode) === BYPASS_MODE ? "bypass" : "prompting")
      : sameSender && typeof source.senderSkipsApprovals === "boolean"
        ? (source.senderSkipsApprovals ? "bypass" : "prompting")
        : undefined;
    return {
      type: "user",
      message: { role: "user", content: `<cross-session-message from="${peerXml(from)}" from-name="${peerXml(name)}">\n${peerXml(input.text)}\n</cross-session-message>` },
      parent_tool_use_id: null,
      uuid: id as SDKUserMessage["uuid"],
      priority: "next",
      // The mailbox authenticates the sender's address. Its provider permission class
      // is unknown here, so leave it for Claude Code to handle under its inbound policy.
      origin: { kind: "peer", from, name, ...(fromMode ? { fromMode } : {}), body: input.text },
      isSynthetic: true,
      client_composed: true,
    };
  }

  private async enqueuePeer(live: Live, id: string, message: SDKUserMessage, beforeFollowOn?: (turnId: TurnId) => void | Promise<void>): Promise<boolean> {
    let acknowledge!: (error?: Error) => void;
    const ack = new Promise<void>((resolve, reject) => {
      acknowledge = (error) => error ? reject(error) : resolve();
    });
    live.peerCommands.set(id, { acknowledge, ...(beforeFollowOn ? { beforeFollowOn } : {}) });
    if (!live.input.push(message)) {
      live.peerCommands.delete(id);
      return false;
    }
    live.ours.add(id);
    const timer = setTimeout(() => {
      const command = live.peerCommands.get(id);
      if (command) command.expired = true;
      acknowledge(new InputOutcomeUnknown("Claude Code did not acknowledge the peer message"));
    }, 5000);
    timer.unref();
    try {
      await ack;
      return true;
    } finally {
      clearTimeout(timer);
    }
  }

  async deliverPeer(thread: NativeId, turn: TurnId, input: ProviderInput, beforeSend: () => boolean | Promise<boolean>,
    beforeFollowOn: (turnId: TurnId) => void | Promise<void>): Promise<TurnId | null> {
    const live = this.live.get(thread);
    if (!live || live.closing || live.turn?.turnId !== turn || live.turn.interrupting || live.requests.size > 0) return null;
    const id = randomUUID();
    const message = this.peerMessage(live, input, id);
    if (!message || !await beforeSend()) return null;
    if (live.closing || live.turn?.turnId !== turn || live.turn.interrupting || live.requests.size > 0) return null;
    return await this.enqueuePeer(live, id, message, beforeFollowOn) ? turn : null;
  }

  private async send(live: Live, input: ProviderInput): Promise<TurnId> {
    const content = await this.userContent(input);
    if (live.closing || live.ended) throw this.notTaken(live);
    if (live.turn || live.prompt || live.hasQueuedPeer()) throw new Error("a turn or prompt is already running in this Claude Code session");
    const turnId = randomUUID();
    // Spawn tasks use the first-prompt path. A mailbox wake on an existing session uses
    // the native peer command's uuid as the turn id when Claude reports it has started.
    const message = input.mesh?.some((m) => m.task) ? null : this.peerMessage(live, input, turnId);
    input.beforeSend?.();
    if (message) {
      if (!await this.enqueuePeer(live, turnId, message)) throw this.notTaken(live);
      if (!live.turn && live.peerCommands.has(turnId)) this.beginTurn(live, turnId, input.origin);
      // It queued the message and then its process ended: whether it ran is not known.
      else if (!live.turn && live.ended) throw new InputOutcomeUnknown(`Claude Code's process ended right after it queued the message${live.endedWhy ? `: ${live.endedWhy}` : ""}`);
      return turnId;
    }
    let settle!: (error?: Error) => void;
    const confirmed = new Promise<void>((resolve, reject) => {
      settle = (error) => error ? reject(error) : resolve();
    });
    const prompt = { id: turnId, origin: input.origin, taken: false, settle };
    live.prompt = prompt;
    live.ours.add(turnId);
    if (!live.input.push({ type: "user", message: { role: "user", content }, parent_tool_use_id: null, uuid: turnId as SDKUserMessage["uuid"] }, () => { prompt.taken = true; })) {
      live.prompt = null;
      live.ours.delete(turnId);
      throw this.notTaken(live);
    }
    const timer = setTimeout(() => {
      settle(new InputOutcomeUnknown("Claude Code did not confirm the prompt"));
    }, 30_000);
    timer.unref();
    try {
      await confirmed;
    } finally {
      clearTimeout(timer);
    }
    return turnId;
  }

  /** A prompt the process never took: its input was closed, or the process had ended. */
  private notTaken(live: Live): Error {
    if (!live.ended) return new Error("Claude Code closed its input stream");
    return new Error(`Claude Code's process ended before it took the prompt${live.endedWhy ? `: ${live.endedWhy}` : ""}`);
  }

  async workerSessionId(native: NativeId): Promise<string> {
    return parseSubagentNative(native)?.sessionId ?? native;
  }

  async startThread(params: StartThreadParams, input: ProviderInput): Promise<{ thread: NativeId; turn: TurnId }> {
    this.requireExecutable();
    const native = randomUUID();
    if (params.beforeFirstPrompt) await params.beforeFirstPrompt(native, native);
    this.settings[native] = {
      cwd: params.cwd,
      model: params.model ?? null,
      effort: params.effort ?? null,
      mode: params.mode ?? null,
      ...(params.fast ? { fast: true } : {}),
      ...(input.readable && input.readable.length > 0 ? { readable: [...input.readable] } : {}),
    };
    await this.save();
    if (params.spawnedBy) this.startingParents.set(native, params.spawnedBy);
    let live: Live;
    try {
      live = await this.ensureLive(native, this.attachmentDirs(native, input));
    } finally {
      this.startingParents.delete(native);
    }
    const turn = await this.send(live, input);
    return { thread: native, turn };
  }

  async startTurn(thread: NativeId, input: ProviderInput, overrides: TurnOverrides): Promise<TurnId> {
    const s = await this.threadSettings(thread);
    const current = this.live.get(thread);
    if (current?.turn || current?.prompt || current?.hasQueuedPeer()) throw new Error("a turn or peer command is already running in this Claude Code session");
    if (overrides.model) s.model = overrides.model;
    if (overrides.effort) s.effort = overrides.effort;
    if (overrides.mode) s.mode = overrides.mode;
    if (typeof overrides.fast === "boolean") s.fast = overrides.fast;
    await this.save();
    let live = await this.ensureLive(thread, this.attachmentDirs(thread, input));
    live = await this.applySettings(live, s);
    if (input.mesh?.length) await live.pidKnown;
    if (live.turn || live.prompt || live.hasQueuedPeer()) throw new Error("a turn or peer command is already running in this Claude Code session");
    return this.send(live, input);
  }

  /**
   * `!command` (P344). Claude Code has no programmatic `!`, so hirdd runs the command in the
   * session's folder with the target user's shell (120 s timeout, Stop), shows it live as a
   * `userShell` command item, then pushes **one** user message in Claude Code's own `!` markup
   * — `<bash-input>` and `<bash-stdout>…<bash-stderr>…<bash-exit-code>` as separate text
   * blocks — with `shouldQuery: true`, so the model answers in the same turn, as the CLI's
   * `!` does by default. Its uuid is derived from the operation id (the CLI skips a uuid it
   * has seen). Stopped: the record is still appended, as context only (`shouldQuery: false`,
   * `priority: "later"`), and no answer is asked for.
   */
  async shellCommand(thread: NativeId, command: string, overrides: TurnOverrides, opId: string): Promise<TurnId> {
    const s = await this.threadSettings(thread);
    const current = this.live.get(thread);
    if (current?.turn || current?.prompt || current?.hasQueuedPeer()) throw new Error("a turn or peer command is already running in this Claude Code session");
    if (overrides.model) s.model = overrides.model;
    if (overrides.effort) s.effort = overrides.effort;
    if (overrides.mode) s.mode = overrides.mode;
    if (typeof overrides.fast === "boolean") s.fast = overrides.fast;
    await this.save();
    let live = await this.ensureLive(thread, []);
    live = await this.applySettings(live, s);
    if (live.turn || live.prompt || live.hasQueuedPeer()) throw new Error("a turn or peer command is already running in this Claude Code session");
    const turnId = opUuid(opId);
    if (live.ours.has(turnId)) throw new InputOutcomeUnknown("this shell command was already handed to Claude Code");
    if (live.ended) throw this.notTaken(live);
    live.ours.add(turnId);
    const turn = this.beginTurn(live, turnId, "user");
    const stop = new AbortController();
    turn.shell = { stop, phase: "running" };
    const cwd = live.cwd ?? s.cwd;
    const item = { id: `shell:${turnId}`, turnId, status: "inProgress", kind: "toolCall", tool: "command", title: command, input: { command }, cwd, output: "", source: "userShell", startedAt: new Date().toISOString() } as unknown as Item;
    this.emit({ type: "itemStarted", thread, item });
    void runUserShell({
      command,
      cwd,
      env: this.options.env,
      signal: stop.signal,
      onOutput: (delta) => this.emit({ type: "itemDelta", thread, itemId: item.id, field: "output", delta }),
    }).then((r) => {
      const done = { ...item, status: r.exitCode === 0 ? "completed" : "failed", exitCode: r.exitCode, durationMs: r.durationMs, completedAt: new Date().toISOString() } as Item;
      delete (done as { output?: string }).output;
      this.emit({ type: "itemCompleted", thread, item: done });
      const [input, output] = bashMarkup(command, r);
      const content = [{ type: "text" as const, text: input }, { type: "text" as const, text: output }];
      if (r.stopped || live.turn !== turn) {
        // The record still joins the conversation, as context, like a stopped TUI `!`.
        live.input.push({ type: "user", message: { role: "user", content }, parent_tool_use_id: null, uuid: turnId as SDKUserMessage["uuid"], shouldQuery: false, priority: "later" } as SDKUserMessage);
        if (live.turn === turn) this.finishTurn(live, "interrupted", null, null);
        return;
      }
      turn.shell!.phase = "answering";
      turn.interrupting = false;
      if (!live.input.push({ type: "user", message: { role: "user", content }, parent_tool_use_id: null, uuid: turnId as SDKUserMessage["uuid"], shouldQuery: true } as SDKUserMessage)) {
        this.finishTurn(live, "failed", "Claude Code closed its input stream before the shell command's output could be given to it", null);
      }
    });
    return turnId;
  }

  async compact(thread: NativeId): Promise<void> {
    const live = await this.ensureLive(thread, []);
    if (live.turn) throw new Error("a turn is already running in this Claude Code session");
    if (live.ended) throw this.notTaken(live);
    const turnId = randomUUID();
    const turn = this.beginTurn(live, turnId, "user");
    const compact: NonNullable<TurnState["compact"]> = { confirmed: false, error: null, connectionLost: false };
    turn.compact = compact;
    live.ours.add(turnId);
    if (!live.input.push({ type: "user", message: { role: "user", content: "/compact" }, parent_tool_use_id: null, uuid: turnId as SDKUserMessage["uuid"] })) {
      this.finishTurn(live, "failed", this.notTaken(live).message, null);
      throw this.notTaken(live);
    }
    await turn.ended;
    if (compact.connectionLost && !compact.confirmed) throw new CompactionUnconfirmed(compact.error ?? "Claude Code ended before compaction was confirmed");
    if (compact.error || !compact.confirmed) throw new Error(compact.error ?? "Claude Code did not confirm compaction");
  }

  /** Brings a live query to the thread's settings: `setModel`, effort, `setPermissionMode`. */
  private async applySettings(live: Live, s: ThreadSettings): Promise<Live> {
    let changed = false;
    let effortDirty = false;
    if (s.model && s.model !== live.model) {
      await live.query.setModel(s.model);
      live.model = s.model;
      changed = true;
      // A model switch puts effort back to the new model's default.
      effortDirty = live.effort !== null;
      live.effort = null;
    }
    if (s.effort) {
      const offered = this.sdkModels.find((m) => m.value === live.model)?.supportedEffortLevels;
      const fits = !offered || !live.model || offered.map(String).includes(s.effort);
      if (fits && (s.effort !== live.effort || effortDirty)) {
        try {
          await live.query.applyFlagSettings({ effortLevel: s.effort });
          live.effort = s.effort;
          changed = true;
        } catch (e) {
          // Effort could not be set on the live query: re-open it, unless background work runs.
          this.log(`effort change on a live query failed (${(e as Error).message}); re-opening it`);
          return this.reopenFor(live, "an effort change", "The new effort applies once the background work in this thread finishes.");
        }
      } else if (!fits) {
        s.effort = null;
        await this.save();
      }
    }
    const fast = s.fast === true;
    if (fast !== live.fast) {
      try {
        await live.query.applyFlagSettings({ fastMode: fast });
        live.fast = fast;
      } catch (e) {
        // Fast mode could not be set on the live query: re-open it, unless background work runs.
        this.log(`fast mode change on a live query failed (${(e as Error).message}); re-opening it`);
        return this.reopenFor(live, "a fast mode change", `Fast mode turns ${fast ? "on" : "off"} once the background work in this thread finishes.`);
      }
    }
    const mode = s.mode ?? "default";
    if (mode !== live.mode) {
      // Every mode, bypass included, is set on the live query. Only when that cannot be done
      // (opened without `allowDangerouslySkipPermissions`, as root; or Claude Code refuses) is
      // the query re-opened in the mode — and then only once its background work ends (D160).
      let failure: string | null = mode === BYPASS_MODE && !live.bypassAllowed ? "the query was opened without allowDangerouslySkipPermissions" : null;
      if (!failure) {
        try {
          await live.query.setPermissionMode(mode as PermissionMode);
          live.mode = live.reportedMode = mode;
          changed = true;
        } catch (e) {
          failure = (e as Error).message;
        }
      }
      if (failure) {
        this.log(`permission mode change to ${mode} on a live query failed (${failure}); re-opening it`);
        const name = CLAUDE_MODES.find((m) => m.id === mode)?.displayName ?? mode;
        const reopened = await this.reopenFor(live, `a permission mode change to ${mode}`, `Switching to ${name} when the background work in this thread finishes.`);
        if (reopened !== live) {
          this.emit({ type: "settingsChanged", thread: reopened.native, applied: await this.applied(reopened) });
          return reopened;
        }
      }
    }
    if (changed) this.emit({ type: "settingsChanged", thread: live.native, applied: await this.applied(live) });
    return live;
  }

  /** What the harness reports it is using; what was asked for, where it reports nothing. */
  private async applied(live: Live): Promise<AppliedSettings> {
    const out: AppliedSettings = { model: live.model, effort: live.effort, mode: live.mode };
    if (typeof live.query.getSettings !== "function") return out;
    try {
      const a = (await live.query.getSettings()).applied;
      if (a?.effort !== undefined) out.effort = a.effort ?? null;
      if (a?.model) {
        const row = this.sdkModels.find((m) => m.value === live.model);
        // Keep the id the user chose when it is what the harness resolved it to.
        if (!live.model || (a.model !== live.model && a.model !== row?.resolvedModel)) out.model = a.model;
      }
    } catch {
      /* report what was asked for */
    }
    return out;
  }

  /** Whether Claude Code is planning now, as it last reported; null before it has. */
  async planningState(thread: NativeId): Promise<boolean | null> {
    const reported = this.live.get(thread)?.reportedMode ?? null;
    return reported === null ? null : reported === PLAN_MODE;
  }

  /** Native Plan is a permission mode here: its id, when this instance offers it. */
  planningPermissionMode(): string | null {
    return CLAUDE_MODES.some((m) => m.id === PLAN_MODE) ? PLAN_MODE : null;
  }

  async setModeLive(thread: NativeId, mode: string): Promise<void> {
    const live = this.live.get(thread);
    if (!live?.turn) throw new Error("The active turn has ended");
    const settings = await this.threadSettings(thread);
    await live.query.setPermissionMode(mode as PermissionMode);
    live.mode = live.reportedMode = settings.mode = mode;
    await this.save();
    this.emit({ type: "settingsChanged", thread, applied: await this.applied(live) });
  }

  async interrupt(thread: NativeId, turn: TurnId): Promise<void> {
    const orphan = this.orphans.get(thread);
    if (orphan && orphan.turnId === turn) return this.stopOrphan(orphan);
    const live = this.live.get(thread);
    if (!live?.turn || live.turn.turnId !== turn) return;
    const t = live.turn;
    t.interrupting = true;
    if (t.shell?.phase === "running") {
      // Stop on a running `!command`: the command ends; no answer is asked for.
      t.shell.stop.abort();
      await Promise.race([t.ended, new Promise((r) => setTimeout(r, 30000).unref())]);
      return;
    }
    for (const p of [...live.requests.values()]) if (p.turnId === turn) p.expire();
    try {
      await live.query.interrupt(live.cancelQueued && live.peerCommands.size ? { cancelQueued: true } : undefined);
    } catch (e) {
      this.log(`interrupt failed: ${(e as Error).message}`);
    }
    await Promise.race([t.ended, new Promise((r) => setTimeout(r, 30000).unref())]);
  }

  async effective(thread: NativeId): Promise<ThreadEffective> {
    const s = this.settings[thread];
    const live = this.live.get(thread);
    const model = live?.model ?? s?.model ?? null;
    const info = (model ? this.models.find((m) => m.id === model) : null) ?? this.models.find((m) => m.isDefault) ?? null;
    const caps = this.lastProbe?.capabilities ?? this.baseCapabilities();
    const efforts = info?.efforts ?? [];
    return {
      // Transcription is the instance's, never a thread's (P392).
      capabilities: caps.filter((c) => c !== "transcription" && ((c !== "effortSwitch" && c !== "reasoning") || efforts.length > 0)),
      imageInput: "supported",
      imageFormats: IMAGE_FORMATS,
      efforts,
      modes: this.lastProbe?.modes ?? [],
      applied: {
        model: model ?? info?.id ?? null,
        effort: live?.effort ?? s?.effort ?? info?.defaultEffort ?? null,
        mode: live?.mode ?? s?.mode ?? "default",
      },
    };
  }

  // ── Orphans of a previous hirdd (P385) ─────────────────────────────────────────────────

  private adoptOrphan(entry: ChildEntry): void {
    let markExited!: () => void;
    const exited = new Promise<void>((r) => (markExited = r));
    const o: Orphan = { entry, turnId: entry.turnId, timer: null, polling: false, stopping: false, noticed: false, inspectionFailures: 0, lastModified: null, emitted: new Map(), exited, markExited };
    this.orphans.set(entry.native, o);
    this.log(`Claude Code process ${entry.pid} of ${entry.native} outlived the previous hirdd (${entry.turnId ? `running turn ${entry.turnId}` : "idle"}); adopted`);
    this.scheduleOrphan(o, 0);
  }

  private scheduleOrphan(o: Orphan, ms = Math.min(30_000, (this.options.orphanPollMs ?? 3000) * 2 ** o.inspectionFailures)): void {
    if (this.disposing) return;
    if (o.timer) clearTimeout(o.timer);
    o.timer = setTimeout(() => {
      o.timer = null;
      void this.pollOrphan(o);
    }, ms);
    o.timer.unref();
  }

  private orphanCurrent(o: Orphan): boolean {
    return !this.disposing && this.orphans.get(o.entry.native) === o;
  }

  /** Looks at an orphan: imports what it saved since, and ends its turn once it has exited. */
  private async pollOrphan(o: Orphan): Promise<void> {
    if (!this.orphanCurrent(o) || o.polling) return;
    o.polling = true;
    try {
      const native = o.entry.native;
      const identity = this.children.inspect(o.entry.pid);
      if (identity.state === "unknown") {
        o.inspectionFailures = Math.min(16, o.inspectionFailures + 1);
        if (o.inspectionFailures === 1 || o.inspectionFailures === 3) {
          this.log(`Claude thread ${native} remains open: cannot verify process ${o.entry.pid}: ${identity.error}`);
        }
        return;
      }
      if (o.turnId && !o.noticed) {
        o.noticed = true;
        const item = { id: `notice:orphan:${o.turnId}`, turnId: o.turnId, status: "completed", kind: "notice", noticeKind: "info", text: ORPHAN_NOTICE } as Item;
        this.emit({ type: "itemStarted", thread: native, item });
        this.emit({ type: "itemCompleted", thread: native, item });
      }
      if (o.turnId) {
        try {
          await this.importOrphan(o, identity.state === "gone");
        } catch (error) {
          o.inspectionFailures = Math.min(16, o.inspectionFailures + 1);
          if (o.inspectionFailures === 1 || o.inspectionFailures === 3) this.log(`Claude thread ${native} remains open: cannot read its session: ${error}`);
          return;
        }
      }
      o.inspectionFailures = 0;
      if (!this.orphanCurrent(o) || identity.state === "alive") return;
      // It has exited: what it saved is imported; the thread is ours again.
      this.orphans.delete(native);
      for (const owner of this.orphanCommandOwners.get(native) ?? []) {
        this.emit({ type: "runningCommands", thread: owner, commands: [] });
      }
      this.orphanCommandOwners.delete(native);
      this.children.remove(o.entry.pid);
      if (identity.reason === "absent") this.ownPids.set(o.entry.pid, Date.now()); // its registry entry can linger
      this.agentsCache = null;
      this.log(`the Claude Code process ${o.entry.pid} of ${native} from before the restart has ended`);
      if (o.turnId) {
        this.emit({ type: "turnCompleted", thread: native, turnId: o.turnId, status: o.stopping ? "interrupted" : "completed", error: null, usage: null, at: new Date().toISOString() });
        void this.refreshInfo(native);
      }
      o.markExited();
    } finally {
      o.polling = false;
      if (this.orphans.get(o.entry.native) === o) this.scheduleOrphan(o);
    }
  }

  /**
   * Brings into the thread what the orphan's turn saved in the session: every item from the
   * turn's prompt on (a message delivered during the turn starts a new turn in the stored
   * transcript, not in HIRD's), under the turn HIRD knows. Prompts are already in the journal.
   */
  private async importOrphan(o: Orphan, final: boolean): Promise<void> {
    const sdk = await this.sdk();
    const native = o.entry.native;
    const info = await sdk.getSessionInfo(native).catch(() => undefined);
    if (!this.orphanCurrent(o)) return;
    const modified = typeof info?.lastModified === "number" ? info.lastModified : null;
    if (!final && modified !== null && modified === o.lastModified) return;
    const messages = await sdk.getSessionMessages(native);
    if (!this.orphanCurrent(o)) return;
    const translated = historyItems(messages, this.settings[native]?.cwd ?? null, { storeImage: this.options.storeToolImage });
    const items = await workflowHistory(this.configDir, native, translated, undefined, !final);
    if (!this.orphanCurrent(o)) return;
    o.lastModified = modified;
    const first = items.findIndex((i) => i.turnId === o.turnId);
    if (first < 0) return;
    for (const raw of items.slice(first)) {
      if (raw.id.startsWith("user:")) continue;
      const item = { ...raw, turnId: o.turnId } as Item;
      const key = JSON.stringify(item);
      if (o.emitted.get(item.id) === key) continue;
      o.emitted.set(item.id, key);
      this.emit({ type: "itemCompleted", thread: native, item });
    }
  }

  /** Stop on an orphan's turn: the user's explicit action, never automatic. */
  private async stopOrphan(o: Orphan): Promise<void> {
    const identity = this.children.inspect(o.entry.pid);
    if (identity.state === "unknown") throw new Error(`cannot verify the Claude Code process for this turn: ${identity.error}`);
    if (identity.state === "alive") {
      o.stopping = true;
      try {
        (this.options.processes ?? systemProcesses).kill(o.entry.pid, "SIGTERM");
        this.log(`stopped the Claude Code process ${o.entry.pid} of ${o.entry.native} from before the restart (the user's Stop)`);
      } catch (e) {
        this.log(`could not stop process ${o.entry.pid}: ${(e as Error).message}`);
      }
    }
    this.scheduleOrphan(o, 200);
    await Promise.race([o.exited, new Promise((r) => setTimeout(r, 30000).unref())]);
  }

  /** The turn running in a thread: a live one, or one an orphan is finishing (P385). */
  async runningTurn(thread: NativeId): Promise<TurnId | null> {
    return this.orphans.get(thread)?.turnId ?? this.live.get(thread)?.turn?.turnId ?? null;
  }

  // ── In use elsewhere ───────────────────────────────────────────────────────────────────

  private agents(fresh = false): Promise<AgentEntry[]> {
    const now = Date.now();
    if (!fresh && this.agentsCache && now - this.agentsCache.at < this.controlCacheMs) return this.agentsCache.entries;
    if (!this.cli) return Promise.reject(new Error("claude is not installed"));
    const entries = this.cli.agents();
    this.agentsCache = { at: now, entries };
    entries.catch(() => {
      if (this.agentsCache?.entries === entries) this.agentsCache = null;
    });
    return entries;
  }

  async control(thread: NativeId, opts: { fresh?: boolean } = {}): Promise<ExternalControl> {
    const holders = await this.holders(thread, opts.fresh === true);
    if (holders === null) return { external: false, uncertain: true };
    return holders.control;
  }

  /** Who else holds a thread, from `claude agents`; null when it cannot be told. */
  private async holders(thread: NativeId, fresh: boolean): Promise<{ control: ExternalControl; entries: AgentEntry[] } | null> {
    const live = this.live.get(thread);
    if (live && live.pid === null) await Promise.race([live.pidKnown, new Promise((r) => setTimeout(r, 10000).unref())]);
    let entries: AgentEntry[];
    try {
      entries = await this.agents(fresh);
    } catch {
      return null;
    }
    const now = Date.now();
    for (const [pid, until] of this.ownPids) if (until !== Number.POSITIVE_INFINITY && now - until > 60000) this.ownPids.delete(pid);
    let uncertain = false;
    const holders: AgentEntry[] = [];
    for (const e of entries) {
      if (typeof e.sessionId !== "string") {
        uncertain = true; // an entry we cannot place could be this thread
        continue;
      }
      if (e.sessionId !== thread) continue;
      const orphan = this.orphans.get(thread);
      if (typeof e.pid === "number" && (live?.pid === e.pid || orphan?.entry.pid === e.pid)) {
        const identity = this.children.inspect(e.pid);
        if (identity.state === "alive" || (identity.state === "gone" && identity.reason === "absent")) continue;
        if (identity.state === "unknown") {
          uncertain = true;
          continue;
        }
      } else if (typeof e.pid === "number" && this.ownPids.has(e.pid)) {
        const identity = inspectIdentity(this.options.processes ?? systemProcesses, e.pid);
        if (identity.state === "gone") continue; // a stale agent registry entry
        if (identity.state === "unknown") {
          uncertain = true;
          continue;
        }
      }
      if (live && live.pid === null && typeof e.pid === "number") {
        uncertain = true; // ours, probably, but not shown to be
        continue;
      }
      holders.push(e);
    }
    if (holders.length > 0) {
      const bg = holders.find((h) => h.kind === "background");
      const holderIds = holders.map(holderId);
      // Verified (Claude Code 2.1.330): resuming a session a background session holds is
      // refused at start-up (`session_held_by_background`); one an interactive `claude` holds
      // resumes, and that terminal does not see what is sent. A terminal mid-turn is not
      // interrupted by HIRD: it can be taken over once its turn ends.
      const takeOverBlocked = bg
        ? `Claude Code runs it as a background session; it cannot be continued elsewhere until that session is stopped there${typeof bg.id === "string" ? ` (claude stop ${bg.id})` : ""}`
        : holders.some((h) => h.status === "busy")
          ? "the other Claude Code session is running a turn; it can be taken over when that turn ends"
          : null;
      return { control: { external: true, holder: bg ? "a Claude Code background session" : "another Claude Code session", holderIds, ...(takeOverBlocked ? { takeOverBlocked } : {}) }, entries: holders };
    }
    return { control: uncertain ? { external: false, uncertain: true } : { external: false }, entries: [] };
  }

  /**
   * "Interrupt and take over" (P387): a busy interactive holder gets SIGINT, what Ctrl+C in its
   * terminal sends; a background session is stopped (`claude stop <id>`, its conversation is
   * kept). Only holders `claude agents` names for this thread now are touched.
   */
  async interruptHolder(thread: NativeId): Promise<void> {
    const found = await this.holders(thread, true);
    if (found === null) throw new Error("Claude Code did not say which sessions hold this thread");
    if (found.entries.length === 0) return;
    for (const h of found.entries) {
      if (h.kind === "background") {
        if (typeof h.id !== "string") throw new Error("Claude Code did not name the background session");
        if (!this.cli?.stop) throw new Error("claude stop is not available");
        await this.cli.stop(h.id);
        this.log(`stopped the Claude Code background session ${h.id} of ${thread} (the user's Interrupt and take over)`);
      } else if (h.status === "busy" && typeof h.pid === "number") {
        const processes = this.options.processes ?? systemProcesses;
        const identity = inspectIdentity(processes, h.pid);
        if (identity.state === "unknown") throw new Error(`cannot verify Claude Code PID ${h.pid}: ${identity.error}`);
        if (identity.state === "gone") continue;
        processes.kill(h.pid, "SIGINT");
        this.log(`interrupted Claude Code process ${h.pid} of ${thread} (the user's Interrupt and take over)`);
      }
    }
  }

  // ── Side chat (/btw) ───────────────────────────────────────────────────────────────────

  /**
   * A private snapshot of the conversation as it stood when `atTurn` completed, asked through
   * Claude Code's own side question (see `sidechat.ts`). Nothing is stored and this thread's
   * own query is not used: its turn, queue, settings and holders stay as they are.
   */
  async openSideChat(native: NativeId, options: { atTurn: TurnId; cwd: string; model: string | null }): Promise<SideChatSession> {
    const exe = this.options.executable;
    if (!exe) throw new Error("Claude Code (`claude`) is not installed on this target");
    const sdk = await this.sdk();
    if (this.live.get(native)?.turn?.turnId === options.atTurn) throw new SideChatRefused("A side chat starts from a completed turn; this turn is still running.");
    const messages = (await sdk.getSessionMessages(native)).filter((m) => !m.parent_tool_use_id);
    const starts = messages
      .map((m, i) => ({ m, i }))
      .filter(({ m }) => m.type === "user" && !flagsOf(m).meta && !isToolResultMessage((m.message as { content?: unknown } | null)?.content));
    const at = starts.findIndex(({ m }) => m.uuid === options.atTurn);
    if (at < 0) throw new Error(`turn ${options.atTurn} is not in the stored conversation`);
    const end = at + 1 < starts.length ? starts[at + 1]!.i - 1 : messages.length - 1;
    const resumeSessionAt = messages[end]?.uuid;
    if (!resumeSessionAt) throw new Error(`turn ${options.atTurn} has no stored end`);
    // Before any process is started: the probe's reading, and a fresh one from this thread's
    // own query when it is open (control requests only; its turn is not touched).
    const preflight: SideChatPolicy[] = [this.sideChatPolicy];
    const open = this.live.get(native)?.query;
    if (open) preflight.push(await readSideChatPolicy(open));
    return await openClaudeSideChat(sdk, {
      preflight,
      sessionId: native,
      resumeSessionAt,
      cwd: options.cwd,
      model: options.model,
      executable: exe,
      env: this.options.env,
      log: this.log,
    });
  }

  // ── Fork, rename, archive, delete ──────────────────────────────────────────────────────

  async forkThread(thread: NativeId, opts: ForkOptions): Promise<NativeId> {
    const sdk = await this.sdk();
    const src = await this.threadSettings(thread);
    let upToMessageId: string | undefined;
    const live = this.live.get(thread);
    const cut = opts.atTurn ?? null;
    if (cut || live?.turn) {
      // Up to the last message of the chosen turn (or of the last finished one, when a turn runs).
      const messages = (await sdk.getSessionMessages(thread)).filter((m) => !m.parent_tool_use_id);
      const starts = messages
        .map((m, i) => ({ m, i }))
        .filter(({ m }) => m.type === "user" && !flagsOf(m).meta && !isToolResultMessage((m.message as { content?: unknown } | null)?.content));
      const target = cut ?? live?.turn?.turnId;
      const at = starts.findIndex(({ m }) => m.uuid === target);
      if (cut) {
        if (at < 0) throw new Error(`turn ${cut} is not in the stored conversation`);
        const end = at + 1 < starts.length ? starts[at + 1]!.i - 1 : messages.length - 1;
        upToMessageId = messages[end]?.uuid;
      } else if (at > 0) {
        upToMessageId = messages[starts[at]!.i - 1]?.uuid;
      }
    }
    const res = await sdk.forkSession(thread, { ...(upToMessageId ? { upToMessageId } : {}) });
    if (opts.beforeFirstPrompt) {
      try {
        await opts.beforeFirstPrompt(res.sessionId, res.sessionId);
      } catch (error) {
        await sdk.deleteSession(res.sessionId).catch(() => {});
        throw error;
      }
    }
    // A native fork stays in the conversation's own project folder.
    this.settings[res.sessionId] = {
      cwd: src.cwd,
      model: opts.model ?? src.model ?? null,
      effort: opts.effort ?? src.effort ?? null,
      mode: opts.mode ?? src.mode ?? null,
      stored: true,
    };
    await this.save();
    void this.refreshInfo(res.sessionId);
    return res.sessionId;
  }

  async rename(thread: NativeId, title: string): Promise<void> {
    await (await this.sdk()).renameSession(thread, title);
    await this.refreshInfo(thread);
  }

  async archive(thread: NativeId): Promise<void> {
    await (await this.sdk()).archiveSession(thread);
    await this.refreshInfo(thread);
  }

  async inspectArchiveScope(root: NativeId): Promise<NativeArchiveMember[]> {
    if (parseSubagentNative(root)) throw new Error("Claude Code keeps this subagent with the conversation that started it. Archive that conversation instead.");
    const info = await this.lookupThread(root);
    if (!info) {
      throw new NativeHistoryMissing("Claude Code has no saved transcript for this conversation, so it cannot archive, restore or delete it. You can remove it from HIRD.");
    }
    if (!info.cwd || typeof info.archived !== "boolean") {
      throw new Error("Claude Code did not report whether this conversation is archived. Try again; nothing was changed.");
    }
    const sdk = await this.sdk();
    const [ids, agents] = await Promise.all([
      sdk.listSubagents(root, { dir: info.cwd }),
      this.agents(true),
    ]);
    if (!Array.isArray(ids) || ids.length > 10_000 || new Set(ids).size !== ids.length) {
      throw new Error("Claude Code gave an invalid list of this conversation's subagents. Try again; nothing was changed.");
    }
    const openReason = this.live.has(root) || this.orphans.has(root) || agents.some((entry) => entry.sessionId === root)
      ? "This conversation is open in Claude Code."
      : agents.some((entry) => typeof entry.sessionId !== "string")
        ? "Claude Code could not identify all open conversations."
        : null;
    const archived = info.archived;
    const files = (this.options.subagentFiles ?? subagentFiles)(this.configDir, root);
    return [
      { info: { ...info, archived }, scopeRoot: root, openReason },
      ...ids.map((id) => {
        const file = files.get(id);
        if (!file) throw new Error("Claude Code lists a subagent of this conversation whose transcript HIRD cannot find. Nothing was changed.");
        const child = this.subagentInfo(info, id, file);
        const outcome = this.subagentOutcome(root, id, file);
        return {
          info: { ...child, archived },
          scopeRoot: root,
          openReason: outcome === "running" ? "This subagent is still working."
            : outcome === null ? "Claude Code could not verify that this subagent finished."
            : openReason,
        };
      }),
    ];
  }

  private deleteTranscriptPath(projects: string, session: string): string {
    if (!/^[0-9a-f-]{36}$/i.test(session)) throw new Error("Claude Code did not identify a native local session.");
    const paths: string[] = [];
    for (const directory of fs.readdirSync(projects, { withFileTypes: true })) {
      if (!directory.isDirectory()) continue;
      const transcript = path.join(projects, directory.name, `${session}.jsonl`);
      try {
        if (!fs.lstatSync(transcript).isFile()) throw new Error("A Claude Code transcript is not an ordinary file.");
        paths.push(transcript);
      } catch (error) {
        if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
      }
    }
    if (!paths.length) {
      throw new NativeHistoryMissing("Claude Code has no saved transcript for this conversation, so HIRD cannot check what Delete would remove. You can remove it from HIRD.");
    }
    if (paths.length !== 1) throw new Error("Claude Code has more than one saved transcript for this conversation, so HIRD cannot tell which one Delete would remove. Nothing was changed.");
    return paths[0]!;
  }

  async inspectDeleteScope(root: NativeId): Promise<NativeDeleteMember[]> {
    if (parseSubagentNative(root)) throw new Error("Claude Code deletes this subagent only together with the conversation that started it. Delete that conversation instead.");
    const members = await this.inspectArchiveScope(root);
    const projects = fs.realpathSync(path.join(this.configDir, "projects"));
    const transcript = this.deleteTranscriptPath(projects, root);
    const sessionDirectory = path.join(path.dirname(transcript), root);
    const parentFootprint = captureDeleteFootprint(projects, [transcript, sessionDirectory], path.dirname(transcript));
    const listed = new Map(members.flatMap((member) => {
      const child = parseSubagentNative(member.info.native);
      return child ? [[child.agentId, member] as const] : [];
    }));
    const observed = new Map<string, string>();
    for (const file of parentFootprint.entries) {
      if (file.identity?.kind !== "file") continue;
      const agent = /^agent-(.+)\.jsonl$/.exec(path.basename(file.name))?.[1];
      if (!agent) continue;
      if (observed.has(agent) || !listed.has(agent)) {
        throw new Error("Claude Code has subagent files for this conversation that HIRD did not expect, so it cannot check what Delete would remove. Nothing was changed.");
      }
      observed.set(agent, path.join(projects, file.name));
    }
    if (observed.size !== listed.size) throw new Error("Claude Code could not map every subagent to this session's native files.");
    return members.map((member) => {
      const child = parseSubagentNative(member.info.native);
      const file = child ? observed.get(child.agentId)! : null;
      const footprint = file ? captureDeleteFootprint(projects, [file, file.replace(/\.jsonl$/, ".meta.json")], path.dirname(transcript)) : parentFootprint;
      // The SDK only supports deleting the native root. It takes the
      // subagent directory with it, so this is one reviewed cascade.
      return { ...member, footprint };
    });
  }

  async observeDelete(member: NativeDeleteMember): Promise<NativeDeleteObservation> {
    if (!member.footprint || fs.realpathSync(path.join(this.configDir, "projects")) !== member.footprint.store) {
      throw new Error("The reviewed Claude Code store changed before read-back.");
    }
    const native = await this.lookupThread(member.info.native);
    if (native && (native.native !== member.info.native || native.createdAt !== member.info.createdAt
      || (native.parent ?? null) !== (member.info.parent ?? null))) {
      throw new Error("A different Claude Code session or ancestry appeared during Delete read-back.");
    }
    return classifyDelete(member.footprint, native !== null);
  }

  deleteSpace(members: readonly NativeId[]) {
    return this.archiveSpace(members);
  }

  async archiveSpace(members: readonly NativeId[]) {
    const projects = path.join(this.configDir, "projects");
    const sample = sampleArchiveSpace(projects, 16 * 1024);
    const directories = fs.readdirSync(projects, { withFileTypes: true }).filter((entry) => entry.isDirectory());
    for (const session of new Set(members.map((member) => parseSubagentNative(member)?.sessionId ?? member))) {
      if (!/^[0-9a-f-]{36}$/i.test(session)) throw new Error("Claude Code did not supply a local native session id.");
      const paths: string[] = [];
      for (const directory of directories) {
        const project = path.join(projects, directory.name);
        try {
          const transcript = fs.lstatSync(path.join(project, `${session}.jsonl`));
          if (!transcript.isFile() || String(transcript.dev) !== sample.device) {
            throw new Error("A Claude Code transcript is on an unverified volume.");
          }
          paths.push(project);
        } catch (error) {
          if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
        }
      }
      if (paths.length !== 1) throw new Error("Claude Code did not expose exactly one local store for a reviewed session.");
      const sessionDirectory = path.join(paths[0]!, session);
      try {
        const directory = fs.lstatSync(sessionDirectory);
        if (!directory.isDirectory() || String(directory.dev) !== sample.device) {
          throw new Error("A Claude Code session directory is on an unverified volume.");
        }
        const marker = fs.lstatSync(path.join(sessionDirectory, "archived.json"));
        if (!marker.isFile() || String(marker.dev) !== sample.device) {
          throw new Error("A Claude Code archive marker is on an unverified volume.");
        }
        // The observed local SDK format writes a 60-byte archive marker.
        // Change of layout or allocation must stop before another native write.
        if (marker.size > 60 || allocatedBytes(marker) > 4096) {
          throw new RpcError("archive_store_uncalibrated", "The Claude archive marker is outside the measured store envelope.");
        }
        sample.allocated += allocatedBytes(marker);
      } catch (error) {
        if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
      }
    }
    return [sample];
  }

  async unarchive(thread: NativeId): Promise<void> {
    await (await this.sdk()).unarchiveSession(thread);
    await this.refreshInfo(thread);
  }

  async lookupThread(native: NativeId): Promise<NativeThreadInfo | null> {
    const sub = parseSubagentNative(native);
    if (sub) {
      // A subagent (D151): known when its session lists it.
      const sdk = await this.sdk();
      const parent = await sdk.getSessionInfo(sub.sessionId);
      if (!parent || typeof sdk.listSubagents !== "function" || !(await sdk.listSubagents(sub.sessionId)).includes(sub.agentId)) return null;
      const files = (this.options.subagentFiles ?? subagentFiles)(this.configDir, sub.sessionId);
      return this.subagentInfo(
        { native: sub.sessionId, cwd: parent.cwd ?? this.settings[sub.sessionId]?.cwd ?? "", updatedAt: iso(parent.lastModified), archived: parent.archived === true },
        sub.agentId,
        files.get(sub.agentId) ?? null,
      );
    }
    const info = await (await this.sdk()).getSessionInfo(native);
    if (!info) return null;
    const s = this.settings[native];
    return {
      native,
      title: info.customTitle ?? info.summary ?? null,
      preview: previewText(info.firstPrompt),
      cwd: info.cwd ?? s?.cwd ?? "",
      model: s?.model ?? null,
      createdAt: iso(info.createdAt ?? info.lastModified),
      updatedAt: iso(info.lastModified),
      // One session alone cannot be told apart; the listing says interactive or not.
      originKind: "interactive",
      archived: info.archived === true,
    };
  }

  /** hirdd owns the Claude Code process of a live thread: a turn that ignores the interrupt ends with it. */
  async forceStop(thread: NativeId): Promise<void> {
    const live = this.live.get(thread);
    if (!live) return;
    const turn = live.turn;
    if (!turn) return;
    await live.pidKnown;
    if (live.ended || live.turn !== turn || this.live.get(thread) !== live) return;
    const pid = live.pid;
    if (pid === null) throw new Error("Claude Code did not report its process ID");
    const processes = this.options.processes ?? systemProcesses;
    const identity = this.children.inspect(pid);
    if (identity.state === "unknown") throw new Error(`cannot verify the Claude Code process for this turn: ${identity.error}`);
    if (identity.state === "alive") {
      // Keep tracking the query until its stream actually ends, even if the signal throws.
      processes.kill(pid, "SIGKILL");
    }
  }

  async remove(thread: NativeId): Promise<void> {
    const live = this.live.get(thread);
    if (live) this.closeLive(live, "the thread was deleted");
    await (await this.sdk()).deleteSession(thread);
    delete this.settings[thread];
    await this.save();
  }

  /** Prefer a dictation-only Claude Code process when its control request is available. */
  startDictation(opts: DictationOptions, events: DictationEvents): Dictation {
    if (this.dictateAvailable) return this.dictation.start(opts, events);
    if (!this.directVoiceAvailable) throw new Error("Claude voice input is not available");
    const stream = new ClaudeVoiceStream({
      token: () => this.readVoiceAccessToken(),
      version: () => this.harnessVersion,
      env: this.options.env,
      ...this.options.voiceStream,
    }, opts, {
      transcript: (text, final) => events.transcript(text, final),
      ended: (error) => {
        this.directDictations.delete(stream);
        events.ended(error);
      },
    });
    this.directDictations.add(stream);
    return stream;
  }

  /** Let Claude Code check its login, then read its current access token without copying it. */
  private async readVoiceAccessToken(): Promise<string | null> {
    if (this.options.voiceAccessToken) return this.options.voiceAccessToken();
    await this.cli?.authStatus().catch(() => null);
    return claudeAccessToken(this.options.env);
  }

  async recoverCommands(owners: { thread: NativeId; controller?: NativeId }[]): Promise<void> {
    // SDK-local tasks belong to the old query, not to a resumable session.
    // An adopted query may still be alive; retain the last (non-stoppable)
    // observation until its process has positively exited.
    for (const { thread, controller = thread } of owners) {
      if (this.orphans.has(controller)) {
        const watched = this.orphanCommandOwners.get(controller) ?? new Set();
        watched.add(thread);
        this.orphanCommandOwners.set(controller, watched);
      } else if (!this.live.has(controller)) {
        this.emit({ type: "runningCommands", thread, commands: [] });
      }
    }
  }

  async dispose(): Promise<void> {
    this.inputStop.abort();
    this.disposing = true;
    this.dictation.dispose();
    for (const stream of this.directDictations) stream.cancel();
    for (const live of [...this.live.values()]) this.closeLive(live, "hirdd is stopping");
    for (const o of this.orphans.values()) if (o.timer) clearTimeout(o.timer);
    const sdk = await this.sdkPromise?.catch(() => null);
    try {
      sdk?.dispose?.();
      await Promise.all(this.consumers);
      while (this.decodedInputWork) await this.decodedInputWork;
      while (this.criticalInput.size) await Promise.allSettled(this.criticalInput);
      if (this.inputFailure) throw this.inputFailure;
    } finally {
      this.disposed = true;
      await this.ingressOpening;
      await this.ingressSource?.close(!this.inputFailure);
    }
  }
}

/** Background tasks as one readable list: `subagent "sleeper", shell "npm test"`. */
function describeTasks(tasks: BackgroundTask[]): string {
  const kind = (t: BackgroundTask) => (t.type === "local_agent" ? "subagent" : t.type === "local_bash" ? "shell" : t.type.replace(/^local_/, ""));
  const shown = tasks.slice(0, 5).map((t) => `${kind(t)}${t.subagentType && t.subagentType !== "general-purpose" ? ` (${t.subagentType})` : ""}${t.description ? ` "${t.description}"` : ""}`);
  return shown.join(", ") + (tasks.length > shown.length ? ` and ${tasks.length - shown.length} more` : "");
}

/** hirdd (and so Claude Code, its child) runs as root. Tests set the override. */
let rootOverride: boolean | null = null;
export function setRunsAsRootForTests(v: boolean | null): void {
  rootOverride = v;
}
function runsAsRoot(): boolean {
  return rootOverride ?? (typeof process.getuid === "function" && process.getuid() === 0);
}

// ── The factory ──────────────────────────────────────────────────────────────────────────

/** The environment for Claude Code: hirdd's, plus the instance's, without hirdd's own variables. */
function childEnv(base: NodeJS.ProcessEnv, extra: Record<string, string> | undefined): NodeJS.ProcessEnv {
  const env: NodeJS.ProcessEnv = { ...base, ...(extra ?? {}) };
  for (const k of Object.keys(env)) if (k.startsWith("HIRD_")) delete env[k];
  return env;
}

function intVar(v: string | undefined, fallback: number): number {
  const n = v === undefined ? Number.NaN : Number.parseInt(v, 10);
  return Number.isFinite(n) && n >= 0 ? n : fallback;
}

/**
 * Names the holder of a session for a takeover (D140): a background session by its id (its
 * pid is the shared background host's), an interactive one by its process.
 */
function holderId(e: AgentEntry): string {
  if (e.kind === "background" && typeof e.id === "string") return `bg:${e.id}`;
  if (typeof e.pid === "number") return `pid:${e.pid}`;
  if (typeof e.id === "string") return `id:${e.id}`;
  return `session:${String(e.sessionId)}`;
}

/**
 * The Claude kind. An implicit default instance exists when `claude` can be found from the
 * daemon's environment (and `HIRD_CLAUDE_PROVIDER` is not `0`).
 */
export const claudeProviderFactory: ProviderFactory = {
  kind: CLAUDE_KIND,
  implicit: (env) => env.HIRD_CLAUDE_PROVIDER !== "0" && findExecutable(env) !== null,
  create(ctx: ProviderContext): ClaudeProvider {
    const cfg = ctx.config.env ?? {};
    const base = ctx.env;
    return new ClaudeProvider({
      executable: findExecutable({ ...base, ...cfg }, cfg[EXECUTABLE_VAR] ?? null),
      resolveExecutable: () => findExecutable({ ...base, ...cfg }, cfg[EXECUTABLE_VAR] ?? null),
      env: childEnv(base, cfg),
      stateDir: ctx.stateDir,
      persistence: ctx.persistence,
      openIngress: ctx.openIngress,
      decodeBudget: ctx.decodeBudget,
      storeToolImage: ctx.storeToolImage,
      idleMs: intVar(cfg[IDLE_MS_VAR] ?? base[IDLE_MS_VAR], DEFAULT_IDLE_MS),
      maxLive: intVar(cfg[MAX_LIVE_VAR] ?? base[MAX_LIVE_VAR], DEFAULT_MAX_LIVE) || DEFAULT_MAX_LIVE,
      voice: (cfg.HIRD_CLAUDE_VOICE ?? base.HIRD_CLAUDE_VOICE) !== "0",
      log: ctx.log,
    });
  },
  // The harness home (P300) is `CLAUDE_CONFIG_DIR`: sessions, settings and sign-in follow it.
  home: {
    variable: "CLAUDE_CONFIG_DIR",
    defaultHome: (env) => path.join(env.HOME ?? env.USERPROFILE ?? os.homedir(), ".claude"),
    storeKey: claudeStoreKey,
  },
};

/** The store identity key of a Claude Code configuration folder (as the probe reports it). */
export function claudeStoreKey(configDir: string): string {
  return `claude:${sha256Hex(path.resolve(configDir)).slice(0, 16)}`;
}

/**
 * The SDK message uuid for an operation (P344): a UUID derived from the operation id, so the
 * same operation always carries the same uuid and Claude Code skips a repeat.
 */
export function opUuid(opId: string): string {
  const h = sha256Hex(`hird-op\u0000${opId}`);
  return `${h.slice(0, 8)}-${h.slice(8, 12)}-5${h.slice(13, 16)}-${((parseInt(h.slice(16, 17), 16) & 0x3) | 0x8).toString(16)}${h.slice(17, 20)}-${h.slice(20, 32)}`;
}
