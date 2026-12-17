// The Codex provider: drives Codex through its app-server daemon, and nothing else
// (docs/04-providers.md#codex). One WebSocket connection per instance, reconnected when it
// drops. The conversation key is `Thread.id`, never `sessionId`.
//
// Facts this adapter is built on (checked against daemon 0.171.0, see the WP5 report):
// - thread lifecycle notifications (`thread/started`, `thread/status/changed`, rename, archive,
//   delete) reach every connection; turn and item events reach subscribed connections only;
// - `thread/start`, `thread/resume`, `thread/fork` subscribe this connection;
// - `turn/start` on a busy thread joins the running turn and returns its id;
// - pending server requests are re-sent to a connection that subscribes later, under a new
//   JSON-RPC id; `serverRequest/resolved` goes to every subscriber;
// - an idle thread nobody is subscribed to stays loaded for a while before Codex unloads it.

import { said } from "../../search/records.js";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { createHmac } from "node:crypto";
import type {
  Capability,
  Item,
  ItemStatus,
  ModeInfo,
  ModelInfo,
  RequestResponse,
  ThreadEffective,
  TurnId,
  TurnOrigin,
  SkillScope,
  SkillsListResult,
  SubagentStatus,
  TranscriptionOffer,
} from "../../protocol/generated/types.js";
import { RpcError } from "../../protocol/rpc.js";
import { SIDE_CHAT_SOURCE, codexSideChatCutoff, openCodexSideChat, supportsSideChat } from "./side-chat.js";
import { NativeHistoryMissing, SideChatRefused } from "../types.js";
import { hookGroupId } from "../hook-notices.js";
import { utf8Head } from "../../session/items.js";
import { Emitter } from "../../util/emitter.js";
import { PROJECT_ICON_SOURCE, imageGenerationBackend, generateProjectIcon, reapProjectIconOutput } from "./project-icon.js";
import { EXPLANATION_SOURCE, disabledMcpServers, explainCommand } from "./explanation.js";
import { CODEX_VOICE_FORMAT, VOICE_SOURCE, startCodexDictation, type CodexDictationTimings } from "./voice.js";
import type { Dictation, DictationEvents, DictationOptions, VoiceCall, VoiceCallEvents, VoiceCallOptions } from "../../voice/types.js";
import { startCodexVoiceCall } from "./voice-call.js";
import { randomId, sha256Hex } from "../../util/fsx.js";
import { incomingBytes, Persistence, StorageBackpressure } from "../../util/persist.js";
import type { IngressSource } from "../ingress.js";
import { recoveryJson, recoveryObject, RecoveryError } from "../../util/recovery.js";
import { sampleArchiveSpace, sampleCodexArchiveSpace } from "../../session/retention-space.js";
import { captureDeleteFootprint, classifyDelete } from "../delete-footprint.js";
import { QUESTION_INSTRUCTIONS, QUESTION_SERVER_NAME, QUESTION_TIMEOUT_SECS } from "../../mesh/user-questions.js";
import type {
  ExternalControl,
  TurnProbeScope,
  FolderTrustOutcome,
  ForkOptions,
  HarnessProvider,
  ItemPage,
  MeshHooks,
  NativeArchiveMember,
  NativeDeleteMember,
  NativeDeleteObservation,
  NativeId,
  PageRequest,
  ScanRequest,
  NativeThreadInfo,
  ProbeResult,
  ProviderContext,
  ProviderEvent,
  ProviderInput,
  StartThreadParams,
  ThreadPage,
  TurnOverrides,
} from "../types.js";
import { CompactionUnconfirmed } from "../types.js";
import { connectBackend, findCodexExecutable, planEndpoint, realExec, withBinOnPath, type EndpointPlan, type Exec } from "./backend.js";
import { newer, stepOf, type MaintenanceStepCommand } from "../maintenance.js";
import type { HarnessMaintenance, MaintenanceAction } from "../../protocol/generated/index.js";
import { collabStatus, fastTier, subagentStatusOf, mapItem, mapModel, mapServerRequest, planState, skillPathKey, threadInfo, tokenUsage, turnStatus, usageDelta, type MappedRequest } from "./mapping.js";
import { InputOutcomeUnknown } from "../types.js";
import { MESH_TOOLS_LOST_NOTICE, scheduledWakeId, peerXml, supportsPeerInput } from "../../mesh/format.js";
import { CodexConnection, CodexRpcError, type ServerRequest } from "./rpc.js";
import { CodexCommands } from "./commands.js";
import { CodexRateLimits, type CodexAccountResponse, type CodexRateLimitSnapshot, type CodexRateLimitsResponse } from "./ratelimits.js";
import type { RateLimitReport } from "../ratelimits.js";
import {
  THREAD_SOURCE_KINDS,
  type GetAccountResponse,
  type HookRunSummary,
  type InitializeResponse,
  type Model,
  type Paged,
  type Thread,
  type ThreadItem,
  type ThreadItemEntry,
  type ThreadStatus,
  type ThreadTokenUsage,
  type Turn,
  isUsageLimit,
  type UserInput,
} from "./wire.js";

// ── The mesh hook ──────────────────────────────────────────────────────────────────────────

/** The MCP server name the agent mesh is attached under. */
const MESH_SERVER = "hird";

/** Extra settings for one Codex thread (docs/10-agent-mesh.md#attaching-the-mcp-server). */
export interface CodexThreadSetup {
  /** Merged into `config` on `thread/start` / `thread/resume` / `thread/fork` (dotted keys allowed). */
  config?: Record<string, unknown> | null;
  /** Passed as `developerInstructions`. */
  developerInstructions?: string | null;
  /**
   * Called with the new thread's id as soon as Codex has assigned it (`start`, `fork`), before
   * its first turn: the mesh binds the thread's attachment ticket here.
   */
  bind?: ((native: NativeId) => void | Promise<void>) | null;
}

export interface CodexThreadSetupRequest {
  /** `start`: a new thread; `resume`: hirdd (re)subscribes an existing one; `fork`: a native fork. */
  phase: "start" | "resume" | "fork";
  /** The thread being resumed, or the fork's source; null for `start`. */
  thread: NativeId | null;
  cwd: string | null;
  /** `start` for `spawn_thread`: the parent's address (`StartThreadParams.spawnedBy`). */
  spawnedBy?: string | null;
}

export type CodexThreadSetupHook = (req: CodexThreadSetupRequest) => CodexThreadSetup | null | Promise<CodexThreadSetup | null>;

// ── Options and state ──────────────────────────────────────────────────────────────────────

export interface CodexOptions {
  /** Explicit socket from the instance configuration: connect-only. */
  socket?: string | null;
  /** The instance's environment for `codex` (CODEX_HOME, …). */
  env?: Record<string, string>;
  baseEnv?: NodeJS.ProcessEnv;
  codexBin?: string | null;
  exec?: Exec;
  /** Reconnect backoff bounds. */
  reconnectMinMs?: number;
  reconnectMaxMs?: number;
  /** Dictation timings (tests). */
  dictationTimings?: Partial<CodexDictationTimings>;
  clientName?: string;
  clientVersion?: string;
}

/**
 * Approval and sandbox modes, as Codex's own approval-policy and sandbox enumerations define
 * them (the presets Codex offers in its interfaces). These are harness settings, not model
 * data. A thread never starts in one unless it is chosen: with no mode, nothing is sent and the
 * thread follows the user's Codex configuration.
 *
 * `tier` (P437): Read only asks before editing or using the network ("Approval is required to
 * edit files or access the internet", codex-cli 0.172.0's preset text), so it is `ask`, not
 * `readOnly`; Auto acts inside the workspace on its own (`auto`); Full access never asks
 * (`fullAccess`).
 */
interface CodexMode extends ModeInfo {
  approvalPolicy: string;
  sandbox: string;
  sandboxPolicy: Record<string, unknown>;
}

export const CODEX_MODES: readonly CodexMode[] = [
  {
    id: "codex:read-only",
    displayName: "Read only",
    description: "Codex can read files; it asks before editing, running commands that need more, or using the network.",
    autonomy: "ask",
    tier: "ask",
    approvalPolicy: "on-request",
    sandbox: "read-only",
    sandboxPolicy: { type: "readOnly", networkAccess: false },
  },
  {
    id: "codex:auto",
    displayName: "Auto",
    description: "Codex can read and edit files in the working directory and run commands there; it asks before going beyond it.",
    autonomy: "workspace",
    tier: "auto",
    approvalPolicy: "on-request",
    sandbox: "workspace-write",
    sandboxPolicy: { type: "workspaceWrite", writableRoots: [], networkAccess: false, excludeTmpdirEnvVar: false, excludeSlashTmp: false },
  },
  {
    id: "codex:full-access",
    displayName: "Full access",
    description: "Codex edits files, runs commands, and uses the network anywhere, and never asks.",
    skipsApprovals: true,
    autonomy: "full",
    tier: "fullAccess",
    approvalPolicy: "never",
    sandbox: "danger-full-access",
    sandboxPolicy: { type: "dangerFullAccess" },
  },
];

function modeInfo(m: CodexMode): ModeInfo {
  const { approvalPolicy: _a, sandbox: _s, sandboxPolicy: _p, ...info } = m;
  void _a;
  void _s;
  void _p;
  return info;
}

function findMode(id: string | null | undefined): CodexMode | null {
  if (!id) return null;
  const m = CODEX_MODES.find((x) => x.id === id);
  if (!m) throw new Error(`"${id}" is not a Codex mode`);
  return m;
}

/** What `thread/start`, `thread/resume` and `thread/fork` report about a thread's settings. */
interface ReportedSettings {
  approvalPolicy?: unknown;
  approvalsReviewer?: unknown;
  sandbox?: unknown;
}

/**
 * The preset a thread is really in, from the settings Codex reports for it (`approvalPolicy`,
 * `approvalsReviewer`, `sandbox` on the `thread/start`, `thread/resume` and `thread/fork`
 * responses; verified against codex-cli 0.170.0 `generate-ts`). This is how a thread that
 * follows the user's own Codex configuration shows the mode it is in (D146). `undefined`: Codex
 * reported nothing (an older Codex); `null`: settings no preset describes — a reviewer other
 * than the user, a granular or `untrusted` policy, a network setting the preset lacks.
 */
export function reportedMode(r: ReportedSettings): string | null | undefined {
  if (r.approvalPolicy === undefined || r.sandbox === undefined) return undefined;
  if (r.approvalsReviewer !== undefined && r.approvalsReviewer !== null && r.approvalsReviewer !== "user") return null;
  const sb = r.sandbox as Record<string, unknown> | null;
  if (!sb || typeof sb !== "object") return null;
  for (const m of CODEX_MODES) {
    if (m.approvalPolicy !== r.approvalPolicy || m.sandboxPolicy.type !== sb.type) continue;
    if ("networkAccess" in m.sandboxPolicy && sb.networkAccess !== m.sandboxPolicy.networkAccess) continue;
    return m.id;
  }
  return null;
}

const CLIENT_NAME = "hirdd";
const DEFAULT_CLIENT_VERSION = "0.1.0";

/** The HIRD journal carries the attributable meshReceived item for these transport echoes. */
function isHirdPeerOutput(item: ThreadItem): boolean {
  return item.type === "functionCallOutput" && item.name === "send_message_to_thread" && item.namespace === "codex_app"
    && typeof item.output === "string" && /^<codex_delegation>\n  <source_thread_id>[^<]+<\/source_thread_id>\n  <input>\[HIRD peer message: m_[a-zA-Z0-9_-]+\]/.test(item.output);
}

interface ThreadState {
  native: NativeId;
  /** The turn the account's usage limit ended, from Codex's `error` notification (P630). */
  limitedTurn?: string;
  /** This connection is subscribed (we started, resumed, or forked it on this connection). */
  subscribed: boolean;
  status: ThreadStatus | null;
  /** The running turn hirdd started. */
  ownTurn: TurnId | null;
  ownOrigin: TurnOrigin;
  /** A running turn hirdd did not start. */
  foreignTurn: TurnId | null;
  /** Its ending is known and still waiting for the session journal. */
  finishing: Map<TurnId, Promise<boolean>>;
  nativeEnded?: TurnId;
  /** Native prompt admission, including user messages hidden as echoes of HIRD input. */
  promptAccepted?: TurnId;
  promptBlock?: { turnId: TurnId; reason: string };
  steerAdmission?: { turnId: TurnId; pending: number; accepted: boolean };
  /** This subscription has not recovered the native history ahead of its ending. */
  historyPending?: boolean;
  historyPage?: { connection: CodexConnection; turn: TurnId; cursor: string };
  historyRead?: { connection: CodexConnection; turn: TurnId; work: Promise<boolean> };
  /** A running history page carried provisional items that need a final reread. */
  recoveredWhileActive?: TurnId;
  /** Another client drove this thread; cleared only when Codex unloads it. */
  foreignSeen: boolean;
  /** A voice call HIRD started is live in this thread: turns that start meanwhile are its. */
  call?: boolean;
  /** The last turn another client started (names the holder for a takeover, D140). */
  lastForeignTurn: TurnId | null;
  /**
   * Turns hirdd drove in this thread, with the native roots of their chains. A turn Codex
   * starts by itself whose `rootTurnId` is one of them (its daemon restarted and continued the
   * interrupted work, `daemon_recovery`) continues HIRD's own work: it is not another client.
   */
  ownRoots: Set<TurnId>;
  /**
   * A continuation Codex started by itself from the thread's saved configuration, without the
   * per-thread HIRD MCP servers (verified on codex-cli 0.177.4: its `world_state` removes
   * `mcp__hird`). When it ends, HIRD lets Codex unload the thread so the next resume attaches them.
   */
  meshToolsLost?: TurnId;
  /** A continuation seen before the interrupted own turn's ending was journaled. */
  pendingContinuation?: Turn;
  /** That continuation's own ending, when it came before its adoption. */
  pendingContinuationEnd?: Turn;
  /** Continuations Codex ran before HIRD rejoined, oldest first, still to adopt. */
  pendingChain?: Turn[];
  /** The pending continuation was found running: its earlier items are read on adoption. */
  pendingContinuationListed?: boolean;
  /** The thread is being unloaded so its next resume reattaches the HIRD tools. */
  reattach?: Promise<void>;
  reattachDone?: () => void;
  /** turn/start or turn/steer in flight: events are held until we know whose turn it is. */
  starting: boolean;
  compact?: { item?: Item; legacy?: string; candidate?: Turn; finish: (error: Error | null) => void };
  held: Array<{ method: string; params: Record<string, unknown>; release(): void }>;
  flushing?: Promise<void>;
  /** Turn ids seen in `turn/started` (to detect `turn/start` joining a running turn). */
  turnsSeen: Set<TurnId>;
  /** `clientUserMessageId`s of input hirdd sent; their `userMessage` items are not re-emitted. */
  sentClientIds: Set<string>;
  /** Inputs sent in the running own turn, for servers that do not echo `clientId`. */
  ownInputsPending: number;
  model: string | null;
  effort: string | null;
  /** The collaboration mode reported by the app-server, separate from permissions. */
  collaborationMode: string | null;
  /** The mode hirdd last applied (null: the user's Codex configuration). */
  mode: string | null;
  /** Effort chosen at fork time, applied on the next turn (fork takes no effort). */
  pendingEffort: string | null;
  /** The working directory hirdd moved this thread to (D144): sent on `thread/resume` and `turn/start`. */
  cwd: string | null;
  usageAtStart: ThreadTokenUsage | undefined;
  lastUsage: ThreadTokenUsage | undefined;
  plan: Item | null;
  lastControl: string;
  /**
   * A `!command` (P344): Codex runs it in its own shell-only turn (`turn`), then HIRD starts
   * the turn that answers it (`answer`, `turn/start` with empty input). HIRD shows both as the
   * one turn `turn`: events of `answer` are reported under it.
   */
  shell?: { turn: TurnId; answer: TurnId | null; answering: boolean; stopped: boolean; overrides: TurnOverrides };
}

interface LiveRequest {
  requestId: string;
  rpcId: number | string;
  gen: number;
  mapped: MappedRequest;
  answered: RequestResponse | null;
  finishing?: boolean;
  deferred?: "resolved" | "expired";
  declineReceipt?: (confirmed: boolean) => void;
}

type TerminalInput = Extract<ProviderEvent, { type: "turnCompleted" | "requestResolved" | "requestExpired" }>;
type TerminalRefinement = (event: TerminalInput) => TerminalInput;

interface PersistedState {
  /** Running turns hirdd started, by thread: lets `runningTurn` adopt a turn after a restart. */
  ownTurns: Record<string, string>;
  storeKey?: string;
  /** Origin for client input IDs, including echoes after a cold restart. */
  inputOrigin?: string;
  /** Continuations running without the HIRD tools, by thread (`ThreadState.meshToolsLost`, P712). */
  toolsLost?: Record<string, string>;
  /** The origin of each running own turn, so a continuation keeps it across a restart (P712). */
  ownOrigins?: Record<string, string>;
}

export class ThreadInUseError extends Error {}

const REATTACH_UNLOAD_MS = 90_000;

// User-facing archive and delete review details (P612). The conversation's title precedes them.
const HISTORY_MISSING = "Codex no longer has this conversation's saved history, so it cannot archive, restore or delete it. You can remove it from HIRD.";
const CONVERSATION_UNKNOWN = "Codex no longer knows this conversation, so it cannot archive, restore or delete it. You can remove it from HIRD.";
const NOT_SAVED = "Codex has not saved this conversation to disk, so HIRD cannot check what Delete would remove. You can remove it from HIRD.";
const LOOKUP_MISMATCH = "Codex did not return this conversation when HIRD looked it up. Try again; nothing was changed.";
const UNLISTED = "Codex leaves this conversation out of its own list, so HIRD cannot check what the change would affect. Nothing was changed.";

export class CodexProvider implements HarnessProvider {
  readonly sideChatRequiresIdle = true;
  readonly events = new Emitter<ProviderEvent>();
  private readonly plan: EndpointPlan;
  private readonly exec: Exec;
  private conn: CodexConnection | null = null;
  private readonly commands = new CodexCommands((event) => this.emit(event));
  /** Whether the daemon of the current connection was found running or started by hirdd. */
  private backendOrigin: "foundRunning" | "startedByHird" | null = null;
  private connecting: Promise<CodexConnection> | null = null;
  private gen = 0;
  private init: InitializeResponse | null = null;
  private lastFailure: { status: ProbeResult["status"]; message: string } | null = null;
  private threads = new Map<NativeId, ThreadState>();
  private readonly explanationThreads = new Set<NativeId>();
  /** Whether the daemon answers the experimental `thread/realtime/*` methods (last probe). */
  private realtime = false;
  private readonly liveSideChats = new Set<NativeId>();
  private sideChatAvailable = false;
  private planModeAvailable = false;
  private troubleshootCwd?: string;
  private requests = new Map<string, LiveRequest>();
  private models: ModelInfo[] = [];
  /** Each listed model's fast service tier id (D125), by model id. */
  private fastTiers = new Map<string, string>();
  /** `SKILL.md` path → skill name, from the last `skills/list`: what makes a read "skill instructions". */
  private skillPaths = new Map<string, string>();
  private skillDiscovery = new Set<string>();
  /** Sign-in mode at the last probe (lower case); undefined before the first probe. */
  private authMode: string | null | undefined = undefined;
  private sourceKinds: string[] = [...THREAD_SOURCE_KINDS];
  /** Threads known to be sub-agents spawned by another thread (D151). */
  private readonly subagentIds = new Set<NativeId>();
  private readonly threadLookups = new Map<NativeId, Promise<NativeThreadInfo | null>>();
  /** A sub-agent's last state as its parent's collab tool calls reported it (`agentsStates`). */
  private readonly subagentStatus = new Map<NativeId, SubagentStatus>();
  private setupHook: CodexThreadSetupHook | null = null;
  /** The agent mesh is attached (the `meshTools` capability). */
  private meshAttached = false;
  private reconnectTimer: NodeJS.Timeout | null = null;
  private reconnectDelay: number;
  private disposed = false;
  private storeChanged = false;
  private readonly stateFile: string;
  private readonly persistence: Persistence;
  private publishAncestors = true;
  private backgroundSaveFailed: unknown;
  private persisted: PersistedState;
  private readonly recovering = new Map<NativeId, { conn: CodexConnection; turn: TurnId; done: Promise<void> }>();
  /** The account and its rate-limit windows (D161). */
  private readonly limits = new CodexRateLimits((report) => this.emit({ type: "rateLimitsChanged", report }));
  /** The rate-limit read on its way, if any: a second one waits for it. */
  private limitsRead: Promise<void> | null = null;

  constructor(
    private readonly ctx: ProviderContext,
    private readonly options: CodexOptions = {},
  ) {
    this.plan = planEndpoint({ socket: options.socket ?? null, env: options.env ?? {}, baseEnv: options.baseEnv ?? process.env, codexBin: options.codexBin ?? null });
    this.exec = options.exec ?? realExec;
    this.reconnectDelay = options.reconnectMinMs ?? 500;
    this.stateFile = path.join(ctx.stateDir, "codex-state.json");
    this.persistence = ctx.persistence ?? new Persistence(ctx.log);
    const persisted = recoveryJson<PersistedState>(this.stateFile);
    if (persisted !== undefined && (!recoveryObject(persisted) || !recoveryObject(persisted.ownTurns) ||
      (persisted.storeKey !== undefined && typeof persisted.storeKey !== "string") ||
      (persisted.inputOrigin !== undefined && (typeof persisted.inputOrigin !== "string" || !/^[\w-]{22}$/.test(persisted.inputOrigin))) ||
      Object.values(persisted.ownTurns).some((turn) => typeof turn !== "string") ||
      (persisted.toolsLost !== undefined && (!recoveryObject(persisted.toolsLost) || Object.values(persisted.toolsLost).some((turn) => typeof turn !== "string"))) ||
      (persisted.ownOrigins !== undefined && (!recoveryObject(persisted.ownOrigins) || Object.values(persisted.ownOrigins).some((o) => typeof o !== "string"))))) {
      throw new RecoveryError(this.stateFile, "invalid Codex ownership snapshot");
    }
    this.persisted = persisted ?? { ownTurns: {} };
  }

  /**
   * The mesh hook: lets a caller supply, per thread, extra `config` and `developerInstructions`
   * for `thread/start`, `thread/resume`, and `thread/fork`. Null removes it.
   */
  setThreadSetupHook(hook: CodexThreadSetupHook | null): void {
    this.setupHook = hook;
  }

  /**
   * The agent mesh (WP7): each thread gets a `mcp_servers.hird` entry launching the
   * `hirdd mcp` bridge by absolute path with its attachment ticket, an explicit tool timeout,
   * and the identity block as `developerInstructions` (docs/10-agent-mesh.md#attaching-the-mcp-server).
   */
  attachMesh(hooks: MeshHooks | null): void {
    this.meshAttached = !!hooks;
    if (!hooks) {
      this.setThreadSetupHook(null);
      return;
    }
    this.setThreadSetupHook(async (req) => {
      const att = await hooks.open({ native: req.phase === "resume" ? req.thread : null, cwd: req.cwd, phase: req.phase, spawnedBy: req.spawnedBy ?? null });
      if (!att) return null;
      const stdio = att.stdio();
      return {
        config: {
          // The hird tools are governed by the chat's own Agents toggle and budget (D51), so
          // Codex is told not to ask again for each call (verified live: without it, every
          // call raises "Allow the hird MCP server to run tool …?").
          [`mcp_servers.${MESH_SERVER}`]: { ...stdio, tool_timeout_sec: att.toolTimeoutSec, default_tools_approval_mode: "approve" },
          [`mcp_servers.${QUESTION_SERVER_NAME}`]: {
            ...stdio,
            env: { ...stdio.env, HIRD_MCP_QUESTIONS: "1" },
            tool_timeout_sec: QUESTION_TIMEOUT_SECS,
            default_tools_approval_mode: "approve",
          },
        },
        developerInstructions: `${QUESTION_INSTRUCTIONS}\n\n${att.identity}`,
        bind: (native) => att.bind(native),
      };
    });
  }

  async planningState(thread: NativeId): Promise<boolean | null> {
    const mode = this.threads.get(thread)?.collaborationMode;
    return mode === "plan" ? true : mode === "default" ? false : null;
  }

  nativeUserQuestionTool(thread: NativeId): string | null {
    return this.threads.get(thread)?.collaborationMode === "plan" ? "request_user_input" : null;
  }

  // ── Connection ───────────────────────────────────────────────────────────────────────────

  private inputInterrupted = false;
  private flushingInput = 0;
  private ingressSource?: IngressSource;
  private readonly ingressClosings = new Set<Promise<void>>();
  private readonly inputStop = new AbortController();
  private readonly terminalInput: Array<{ event: TerminalInput; bytes: number; refine?: TerminalRefinement }> = [];
  private readonly terminalWrites = new Set<Promise<boolean>>();
  private terminalDrain?: Promise<void>;

  private emit(ev: ProviderEvent): boolean {
    if (this.disposed && !this.flushingInput) return true;
    if (this.offerObservation(this.shellAlias(ev))) return true;
    if ("thread" in ev && (ev.type === "planProposed" || ev.type === "itemStarted" || ev.type === "itemUpdated" || ev.type === "itemDelta" || ev.type === "itemCompleted" || ev.type === "turnStarted")) {
      this.state(ev.thread).historyPending = true;
    }
    this.recoverInputOnReconnect();
    return false;
  }

  private offerObservation(event: ProviderEvent): boolean {
    if (this.ingressSource && event.type !== "descriptorChanged" && event.type !== "rateLimitsChanged") {
      return this.ingressSource.offer(event);
    }
    return this.events.emit(event);
  }

  private closeIngress(source: IngressSource, quiesced: boolean): void {
    const closed = source.close(quiesced).catch((error: unknown) => {
      this.backgroundSaveFailed ??= error;
      this.ctx.log(`could not close Codex ingress coverage: ${error}`);
    }).finally(() => this.ingressClosings.delete(closed));
    this.ingressClosings.add(closed);
  }

  private recoverInputOnReconnect(): void {
    if (!this.inputInterrupted) this.ctx.log("storage is behind on Codex input; rejoining the retained native turns when capacity returns");
    this.inputInterrupted = true;
    this.conn?.close();
  }

  private emitTerminal(event: TerminalInput, committed: () => void, recover: () => void, refine?: TerminalRefinement): Promise<boolean> {
    let resolve!: (confirmed: boolean) => void;
    const barrier = new Promise<boolean>((finish) => { resolve = finish; });
    this.terminalWrites.add(barrier);
    const persisted = (error?: unknown) => {
      if (!this.terminalWrites.delete(barrier)) return;
      try {
        if (error !== undefined) {
          this.backgroundSaveFailed ??= error;
          this.ctx.log(`could not journal Codex ${event.type}: ${error}`);
        } else committed();
      } finally {
        resolve(error === undefined);
      }
    };
    const input = { ...this.shellAlias(event), persisted } as TerminalInput;
    if (this.terminalInput.length === 0 && !this.waitsOnHistory(input) && this.sendTerminal(refine?.(input) ?? input)) return barrier;
    if (input.type === "turnCompleted") this.state(input.thread).historyPending = true;
    const bytes = Math.max(incomingBytes(input), refine ? incomingBytes(refine(input)) : 0);
    if (this.persistence.reserveReadAhead(bytes, true)) this.terminalInput.push({ event: input, bytes, ...(refine ? { refine } : {}) });
    else {
      this.terminalWrites.delete(barrier);
      recover();
      resolve(false);
    }
    this.recoverInputOnReconnect();
    return barrier;
  }

  private sendTerminal(event: TerminalInput): boolean {
    const accepted = this.offerObservation(event);
    // A standalone adapter has no owning session journal.
    if (accepted && !this.ctx.persistence) event.persisted?.();
    return accepted;
  }

  private waitsOnHistory(event: TerminalInput): boolean {
    return event.type === "turnCompleted" && this.threads.get(event.thread)?.historyPending === true;
  }

  private drainTerminalInput(): Promise<void> {
    return this.terminalDrain ??= (async () => {
      while (this.terminalInput.length) {
        const next = this.terminalInput.findIndex(({ event }) => !this.waitsOnHistory(event));
        if (next < 0) break;
        const { event, bytes, refine } = this.terminalInput[next]!;
        if (!this.sendTerminal(refine?.(event) ?? event)) await this.persistence.waitForCapacity();
        else {
          this.terminalInput.splice(next, 1);
          this.persistence.releaseReadAhead(bytes, true);
        }
      }
    })().finally(() => { this.terminalDrain = undefined; });
  }

  /** The answer turn of a `!command` is reported as the command's own turn (P344). */
  private shellAlias(ev: ProviderEvent): ProviderEvent {
    if (!("thread" in ev)) return ev;
    const sh = this.threads.get(ev.thread)?.shell;
    if (!sh?.answer) return ev;
    switch (ev.type) {
      case "turnCompleted":
      case "requestRaised":
        return ev.turnId === sh.answer ? { ...ev, turnId: sh.turn } : ev;
      case "itemStarted":
      case "itemUpdated":
      case "itemCompleted":
        return ev.item.turnId === sh.answer ? { ...ev, item: { ...ev.item, turnId: sh.turn } as Item } : ev;
      default:
        return ev;
    }
  }

  private save(): void {
    const ancestors = this.publishAncestors ? [path.dirname(this.ctx.stateDir), this.ctx.home] : [];
    this.persistence.replaceSync(this.stateFile, "codex-state.json", JSON.stringify(this.persisted), true, ancestors);
    this.publishAncestors = false;
  }

  private saveInNotification(): void {
    try {
      this.save();
    } catch (e) {
      this.backgroundSaveFailed = e;
      this.ctx.log(`could not save Codex state: ${(e as Error).message}`);
    }
  }

  private connectionStore(conn: CodexConnection, expected?: string): string | null {
    if (conn !== this.conn || !conn.isOpen) throw new Error("the Codex connection changed during recovery");
    const home = this.init?.codexHome;
    const actual = home ? storeKey(home) : null;
    if (expected !== undefined && actual !== expected) throw new Error("the current Codex store does not match the bound thread store");
    return actual;
  }

  private markOwned(native: NativeId, turn: TurnId): void {
    const actual = this.conn && this.connectionStore(this.conn);
    if (!actual) throw new Error("Codex did not identify its thread store");
    if (this.persisted.storeKey !== actual) this.persisted = { storeKey: actual, ownTurns: {}, inputOrigin: this.persisted.inputOrigin };
    this.persisted.ownTurns[native] = turn;
    const origin = this.threads.get(native)?.ownOrigin;
    if (origin) (this.persisted.ownOrigins ??= {})[native] = origin;
  }

  private async ensure(): Promise<CodexConnection> {
    if (this.disposed) throw new Error("the Codex provider was disposed");
    if (this.storeChanged) throw new Error("the connected Codex store changed; reconnect the provider instance to verify its store");
    if (this.inputInterrupted && this.persistence.inputIsSlow) throw new StorageBackpressure("storage is behind; Codex will rejoin when input can drain");
    if (this.conn?.isOpen) return this.conn;
    if (this.connecting) return this.connecting;
    this.connecting = this.connect().finally(() => {
      this.connecting = null;
    });
    return this.connecting;
  }

  private async connect(): Promise<CodexConnection> {
    const result = await connectBackend(this.plan, {
      exec: this.exec, mayStart: true, log: (l) => this.ctx.log(l), decodeBudget: this.ctx.decodeBudget,
    });
    if (!result.ok) {
      this.lastFailure = { status: result.status, message: result.message };
      throw new Error(result.message);
    }
    const conn = result.connection;
    this.backendOrigin = result.started ? "startedByHird" : "foundRunning";
    let init: InitializeResponse;
    let source: IngressSource | undefined;
    try {
      init = await conn.initialize(
        { name: this.options.clientName ?? CLIENT_NAME, title: "HIRD", version: this.options.clientVersion ?? DEFAULT_CLIENT_VERSION },
        // experimentalApi: needed for `availableDecisions` on approvals and for requestUserInput.
        { experimentalApi: true },
        async (reply) => {
          if (!reply.codexHome || !this.ctx.openIngress) return;
          const store = storeKey(reply.codexHome);
          const before = this.init?.codexHome;
          if (!before || storeKey(before) === store) source = await this.ctx.openIngress(store);
        },
      );
    } catch (e) {
      conn.close();
      this.lastFailure = { status: "unreachable", message: `the Codex daemon did not complete initialize: ${(e as Error).message}` };
      throw e;
    }
    if (this.disposed) {
      conn.close();
      if (source) this.closeIngress(source, false);
      throw new Error("the Codex provider was disposed");
    }
    const before = this.init;
    if (before?.codexHome && (!init.codexHome || storeKey(before.codexHome) !== storeKey(init.codexHome))) {
      this.storeChanged = true;
      const message = "the connected Codex store changed; reconnect the provider instance to verify its store";
      this.lastFailure = { status: "unreachable", message };
      conn.close();
      this.resubscribe.clear();
      this.emit({ type: "descriptorChanged" });
      throw new Error(message);
    }
    this.init = init;
    this.lastFailure = null;
    this.conn = conn;
    this.ingressSource = source;
    const ingress = source as IngressSource | undefined;
    if (ingress) conn.setReadGate((bytes, signal) => ingress.waitUntilReadable(bytes, signal));
    this.commands.connect(conn);
    this.gen += 1;
    this.reconnectDelay = this.options.reconnectMinMs ?? 500;
    conn.notifications.on((n) => this.onNotification(n.method, n.params, n.takeCredit));
    conn.requests.on((r) => this.onServerRequest(conn, r));
    conn.closed.on(() => this.onClosed(conn));
    if (before && (before.codexHome !== init.codexHome || before.userAgent !== init.userAgent)) this.emit({ type: "descriptorChanged" });
    if (before) void this.afterReconnect(conn).catch((error: unknown) => {
      this.backgroundSaveFailed ??= error;
      this.ctx.log(`could not recover Codex input: ${error}`);
    });
    return conn;
  }

  private onClosed(conn: CodexConnection): void {
    if (this.conn !== conn) return;
    this.conn = null;
    for (const live of this.requests.values()) live.declineReceipt?.(false);
    this.commands.disconnect();
    const subscribed: NativeId[] = [];
    for (const st of this.threads.values()) {
      if (st.subscribed || st.historyPending) subscribed.push(st.native);
      if (!this.disposed && this.ingressSource && st.subscribed && (st.ownTurn || st.foreignTurn)) st.historyPending = true;
      st.subscribed = false;
      st.collaborationMode = null;
      st.compact?.finish(new CompactionUnconfirmed("Lost the Codex connection before compaction was confirmed"));
    }
    this.resubscribe = new Set([...this.resubscribe, ...subscribed]);
    if (this.disposed) return;
    if (this.ingressSource) this.closeIngress(this.ingressSource, false);
    this.ingressSource = undefined;
    this.ctx.log("the connection to the Codex daemon closed; reconnecting");
    if (!this.inputInterrupted) for (const st of this.threads.values()) this.publishControl(st);
    this.scheduleReconnect();
  }

  /** Threads this process was subscribed to when the connection dropped: rejoined on reconnect. */
  private resubscribe = new Set<NativeId>();

  private scheduleReconnect(): void {
    if (this.disposed || this.storeChanged || this.reconnectTimer) return;
    const delay = this.reconnectDelay;
    this.reconnectDelay = Math.min(delay * 2, this.options.reconnectMaxMs ?? 10_000);
    this.reconnectTimer = setTimeout(() => {
      void this.reconnectWhenReadable();
    }, delay);
    this.reconnectTimer.unref?.();
  }

  private async reconnectWhenReadable(): Promise<void> {
    await this.persistence.waitForInput(this.inputStop.signal);
    this.reconnectTimer = null;
    if (this.disposed) return;
    try {
      const previous = this.conn;
      const conn = await this.ensure();
      // An already joined thread can still owe history. The backoff retries the
      // observation on the verified connection without repeating a subscription.
      if (conn === previous && this.resubscribe.size) await this.afterReconnect(conn);
    }
    catch { this.scheduleReconnect(); }
  }

  private async afterReconnect(conn: CodexConnection): Promise<void> {
    const recoverInput = this.inputInterrupted;
    this.inputInterrupted = false;
    const again = [...this.resubscribe];
    this.resubscribe.clear();
    for (const native of again) {
      const st = this.state(native);
      if (this.conn !== conn || !conn.isOpen) {
        this.resubscribe.add(native);
        continue;
      }
      try {
        if (!st.subscribed) await this.resume(native, null, conn);
        // A restarted Codex daemon ends the running own turn and may continue it as a new one:
        // then the own turn's ending is recovered first, and the continuation adopted after it.
        if (st.ownTurn && this.isActive(st.status) && !st.historyPending && !recoverInput && !st.pendingContinuation) {
          const running = await this.latestTurn(conn, st);
          if (running && running.id !== st.ownTurn && this.continuesOwnWork(st, running)) st.historyPending = true;
        }
        const turnId = st.ownTurn ?? st.foreignTurn;
        let recoveredOwn = false;
        if (turnId && (st.historyPending || recoverInput || !this.isActive(st.status))) {
          st.historyPending = true;
          if (!await this.recoverTurnHistory(conn, st, turnId)) {
            this.resubscribe.add(native);
            continue;
          }
          recoveredOwn = st.ownRoots.has(turnId);
        }
        // A restarted Codex daemon may be continuing HIRD's interrupted turn, or have done so
        // (once or more) before HIRD rejoined: every continuation is adopted in order.
        if (recoveredOwn && turnId) await this.adoptChain(conn, st, turnId);
        if (!st.pendingChain?.length) await this.adoptRunningContinuation(conn, st);
      } catch (e) {
        this.ctx.log(`could not rejoin a Codex thread after reconnecting: ${(e as Error).message}`);
        this.resubscribe.add(native);
      }
      this.publishControl(st);
    }
    if (this.conn !== conn || !conn.isOpen) return;
    if (this.terminalInput.length) await this.drainTerminalInput();
    for (const live of this.requests.values()) if (live.deferred) this.finishRequest(live, live.deferred);
    if (this.terminalInput.length) await this.drainTerminalInput();
    for (const st of this.threads.values()) this.publishControl(st);
    if (this.resubscribe.size) this.scheduleReconnect();
  }

  /** Re-read authoritative items before releasing a retained terminal observation. */
  private recoverTurnHistory(conn: CodexConnection, st: ThreadState, turnId: TurnId): Promise<boolean> {
    const current = st.historyRead;
    if (current?.connection === conn && current.turn === turnId) return current.work;
    const work = this.readRetainedTurn(conn, st, turnId).finally(() => {
      if (st.historyRead?.work === work) delete st.historyRead;
    });
    st.historyRead = { connection: conn, turn: turnId, work };
    return work;
  }

  private async readRetainedTurn(conn: CodexConnection, st: ThreadState, turnId: TurnId): Promise<boolean> {
    const store = this.connectionStore(conn);
    const verify = () => {
      this.connectionStore(conn, store ?? undefined);
      if (this.threads.get(st.native) !== st || (st.ownTurn ?? st.foreignTurn) !== turnId) {
        throw new Error("the Codex turn changed during history recovery");
      }
    };
    const checkpoint = st.historyPage;
    let cursor = checkpoint?.connection === conn && checkpoint.turn === turnId ? checkpoint.cursor : null;
    delete st.historyPage;
    let turn: Turn | undefined;
    for (let remaining = 4; remaining > 0; remaining -= 1) {
      verify();
      const page = (await conn.request("thread/turns/list", {
        threadId: st.native, limit: 5, sortDirection: "desc", itemsView: "full",
        ...(cursor ? { cursor } : {}),
      }, 4000)) as Paged<Turn>;
      verify();
      turn = page.data.find((item) => item.id === turnId);
      if (turn || !page.nextCursor || page.nextCursor === cursor) {
        cursor = null;
        break;
      }
      cursor = page.nextCursor;
    }
    if (!turn && cursor) {
      st.historyPage = { connection: conn, turn: turnId, cursor };
      return false;
    }
    if (!turn || ((st.nativeEnded === turnId || !this.isActive(st.status)) && turn.status === "inProgress")) {
      this.ctx.log(`could not verify the retained history of Codex turn ${turnId}`);
      return false;
    }
    const ended = turn.status !== "inProgress";
    for (const raw of turn.items ?? []) {
      if (isHirdPeerOutput(raw)) continue;
      if (admitsPrompt(raw)) this.admitPrompt(st, turnId);
      if (raw.type === "userMessage" && !this.externalHistoryInput(st, raw, turnId)) continue;
      verify();
      let resolve!: (ok: boolean) => void;
      const journaled = new Promise<boolean>((done) => { resolve = done; });
      if (raw.type === "plan") {
        if (turn.status !== "completed" || typeof raw.text !== "string" || !raw.text.trim()) continue;
        const accepted = this.emit({ type: "planProposed", thread: st.native, turnId,
          nativeId: raw.id, markdown: raw.text, persisted: (error?: unknown) => resolve(error === undefined) });
        if (!accepted || (this.ctx.persistence && !await journaled)) return false;
        continue;
      }
      const event = {
        type: ended ? "itemCompleted" : "itemUpdated",
        thread: st.native, item: mapItem(raw, turnId, ended ? "completed" : "inProgress", this.skillPaths, this.ctx.storeToolImage, st.cwd),
        persisted: (error?: unknown) => resolve(error === undefined),
      } as const;
      if (!this.emit(event) || (this.ctx.persistence && !await journaled)) return false;
    }
    verify();
    if (!ended && st.nativeEnded === turnId) return false;
    st.historyPending = false;
    if (ended) {
      if (st.recoveredWhileActive === turnId) delete st.recoveredWhileActive;
      this.finishTurn(st, turn, st.ownTurn === turnId ? "own" : "foreign");
    } else st.recoveredWhileActive = turnId;
    return true;
  }

  // ── Thread state ─────────────────────────────────────────────────────────────────────────

  private state(native: NativeId): ThreadState {
    let st = this.threads.get(native);
    if (!st) {
      st = {
        native,
        subscribed: false,
        status: null,
        ownTurn: null,
        ownOrigin: "user",
        foreignTurn: null,
        finishing: new Map(),
        foreignSeen: false,
        lastForeignTurn: null,
        ownRoots: new Set(),
        starting: false,
        held: [],
        turnsSeen: new Set(),
        sentClientIds: new Set(),
        ownInputsPending: 0,
        model: null,
        effort: null,
        mode: null,
        collaborationMode: null,
        pendingEffort: null,
        cwd: null,
        usageAtStart: undefined,
        lastUsage: undefined,
        plan: null,
        lastControl: "",
      };
      this.threads.set(native, st);
    }
    return st;
  }

  private isActive(s: ThreadStatus | null): boolean {
    return s?.type === "active";
  }

  /** Who holds the thread, from what this connection knows right now. */
  private localControl(st: ThreadState): ExternalControl {
    if (!this.conn?.isOpen) return { external: false, uncertain: true, holder: "Codex (the daemon is not reachable)" };
    // Codex cannot name its clients: the holder is known by the turns it starts, so each turn
    // another client starts is a new holder (it ends a takeover, D140). While that turn runs
    // the thread cannot be taken over: input sent now would join it.
    const busy = "another Codex client is running a turn in it; it can be taken over when that turn ends";
    if (st.foreignTurn) return { external: true, holder: "another Codex client", holderIds: [`turn:${st.foreignTurn}`], takeOverBlocked: busy };
    if (this.isActive(st.status) && !st.ownTurn && !st.starting && !st.compact) return { external: true, holder: "another Codex client", holderIds: [st.lastForeignTurn ? `turn:${st.lastForeignTurn}` : "active"], takeOverBlocked: busy };
    if (st.status?.type === "notLoaded") return { external: false };
    if (st.foreignSeen) return { external: true, holder: "another Codex client", holderIds: [st.lastForeignTurn ? `turn:${st.lastForeignTurn}` : "seen"] };
    if (st.status === null) return { external: false, uncertain: true, holder: "Codex (state not known yet)" };
    if (st.subscribed) return { external: false };
    // Loaded on the daemon but not by this connection: it may be open in a terminal or another
    // app, or Codex has simply not unloaded it yet. It cannot be told apart, so: in use.
    return { external: false, uncertain: true, holder: "another Codex client (the thread is loaded on the Codex daemon)" };
  }

  private publishControl(st: ThreadState): void {
    const c = this.localControl(st);
    const key = JSON.stringify(c);
    if (key === st.lastControl) return;
    const first = st.lastControl === "";
    st.lastControl = key;
    if (first && !c.external && !c.uncertain) return;
    this.emit({ type: "controlChanged", thread: st.native, control: c });
  }

  private async readThreadMeta(native: NativeId, connection?: CodexConnection): Promise<Thread> {
    const conn = connection ?? await this.ensure();
    const r = (await conn.request("thread/read", { threadId: native })) as { thread: Thread };
    if (r.thread?.id !== native) throw new Error("Codex reported a different native thread id");
    const st = this.state(native);
    if (r.thread.status) st.status = r.thread.status;
    if (r.thread.model !== undefined && (!st.subscribed || !st.model)) st.model = r.thread.model ?? null;
    if (r.thread.reasoningEffort !== undefined && (!st.subscribed || !st.effort)) st.effort = r.thread.reasoningEffort ?? null;
    if (!this.isActive(st.status) && st.foreignTurn && !st.subscribed) st.foreignTurn = null;
    if (st.status?.type === "notLoaded") st.foreignSeen = false;
    return r.thread;
  }

  private async setup(req: CodexThreadSetupRequest): Promise<Record<string, unknown>> {
    return (await this.setupWithBind(req)).params;
  }

  private async setupWithBind(req: CodexThreadSetupRequest): Promise<{ params: Record<string, unknown>; bind: ((native: NativeId) => void | Promise<void>) | null }> {
    if (!this.setupHook) return { params: {}, bind: null };
    const s = await this.setupHook(req);
    const out: Record<string, unknown> = {};
    if (s?.config && Object.keys(s.config).length > 0) out.config = s.config;
    if (s?.developerInstructions) out.developerInstructions = s.developerInstructions;
    return { params: out, bind: s?.bind ?? null };
  }

  /** `thread/resume`: subscribes this connection (rejoins a loaded thread). */
  private async resume(native: NativeId, model: string | null, connection?: CodexConnection, released = false): Promise<Thread> {
    const conn = connection ?? await this.ensure();
    const st = this.state(native);
    // A resume of a loaded thread rejoins it and ignores the HIRD MCP config: wait for the
    // unload that lets it attach (see `meshToolsLost`).
    if (st.reattach) await st.reattach;
    const extras = await this.setup({ phase: "resume", thread: native, cwd: st.cwd });
    this.connectionStore(conn);
    // A moved thread (D144) is resumed in its new folder (`ThreadResumeParams.cwd`).
    const r = (await conn.request("thread/resume", { threadId: native, excludeTurns: true, ...(model ? { model } : {}), ...(st.cwd ? { cwd: st.cwd } : {}), ...extras })) as {
      thread: Thread;
      model?: string;
      reasoningEffort?: string | null;
      collaborationMode?: { mode: string } | null;
    } & ReportedSettings;
    this.connectionStore(conn);
    if (r.thread?.id !== native) throw new Error("Codex resumed a different native thread id");
    st.collaborationMode = r.collaborationMode?.mode ?? null;
    st.subscribed = true;
    const reported = reportedMode(r);
    if (reported !== undefined) st.mode = reported;
    if (r.thread.status) st.status = r.thread.status;
    st.model = r.model ?? r.thread.model ?? st.model;
    st.effort = r.reasoningEffort ?? r.thread.reasoningEffort ?? st.effort;
    // A continuation without the HIRD tools, recorded before hirdd restarted (P712).
    const lost = this.persisted.toolsLost?.[native];
    if (lost && !st.meshToolsLost && !released) {
      st.meshToolsLost = lost;
      if (!this.isActive(st.status)) {
        // It ended while hirdd was away and the thread may still be loaded without the tools:
        // let Codex unload it, then resume again so the tools attach.
        this.releaseForReattach(st);
        if (st.reattach) return this.resume(native, model, connection, true);
      }
    }
    return r.thread;
  }

  // ── Probe ────────────────────────────────────────────────────────────────────────────────

  /** Verified on Codex 0.178 (2026-12-16): commands carry the conversation's `Thread.id`. */
  processEnvKeys(): readonly string[] {
    return ["CODEX_THREAD_ID"];
  }

  async probe(): Promise<ProbeResult> {
    let conn: CodexConnection;
    try {
      conn = await this.ensure();
    } catch (e) {
      const f = this.lastFailure ?? { status: "unreachable" as const, message: (e as Error).message };
      return this.failed(f.status, f.message);
    }
    const init = this.init ?? {};
    const home = init.codexHome ?? null;
    let account: string | null = null;
    let status: ProbeResult["status"] = "ready";
    let statusMessage: string | null = null;
    try {
      const acc = (await conn.request("account/read", {})) as GetAccountResponse;
      this.limits.setAccount(acc as CodexAccountResponse);
      if (acc.account) void this.readRateLimits(conn);
      if (acc.account) {
        const a = acc.account as { type: string; email?: string | null };
        account = a.email ?? a.type;
        this.authMode = a.type.toLowerCase();
      } else if (acc.requiresOpenaiAuth !== false) {
        status = "needsAuth";
        statusMessage = "Codex is not signed in on this target · run `codex login` there";
        this.authMode = null;
      }
    } catch (e) {
      statusMessage = `could not read the Codex account: ${(e as Error).message}`;
    }
    // Feature detection, not a version check: the experimental realtime family answers or not.
    this.realtime = await conn.request("thread/realtime/listVoices", {}, 4_000).then(() => true, () => false);
    this.planModeAvailable = await conn.request("collaborationMode/list", {}, 4_000).then((result) => {
      const modes = (result as { data?: Array<{ mode?: string }> } | null)?.data;
      return Array.isArray(modes) && modes.some((mask) => mask?.mode === "plan");
    }, () => false);
    this.sideChatAvailable = status === "ready" && await supportsSideChat(conn, serverVersion(init.userAgent));
    const { models, complete } = await this.listModels(conn);
    if (complete || models.length > 0) this.models = complete ? models : this.models.length > 0 ? this.models : models;
    if (home) await reapProjectIconOutput(home, this.ctx.stateDir);
    const imageBackend = status === "ready" && home ? await imageGenerationBackend(conn) : undefined;
    const caps: Capability[] = [
      "troubleshoot",
      "threadList",
      "threadRead",
      "threadResume",
      "threadFork",
      "threadForkAtTurn",
      "threadRename",
      "threadArchive",
      "threadDelete",
      "threadTakeOver",
      "followExternal",
      "streamText",
      "streamReasoning",
      "interrupt",
      "steer",
      "compact",
      "approvals",
      "userQuestions",
      "userForms",
      "modelSwitch",
      "effortSwitch",
      "reasoning",
      "reasoningSummary",
      "tokenUsage",
      "contextUsage",
      "modelList",
      "plan",
      "subagents",
      "subagentThreads",
      "webSearch",
      "modes",
      // `turn/start` and `thread/resume` take `cwd` (D144, verified on codex-cli 0.170.0).
      "threadMoveWorkingDirectory",
      // `skills/list`, and a `skill` item in `turn/start` input (codex-cli 0.170.0 schema).
      "skills",
      "inlineSkills",
      // `config/read` and `config/value/write` keep `projects."<folder>".trust_level` (D147, codex-cli 0.170.0).
      "folderTrust",
      // `account/rateLimits/read` and `account/rateLimits/updated` (D161, codex-cli 0.170.0).
      "rateLimits",
      // A turn ended by the account's usage limit: `TurnError.codexErrorInfo` is
      // `usageLimitExceeded`, and the used-up window carries `resetsAt` (P630, codex-cli 0.172.0).
      "limitReached",
    ];
    // `thread/shellCommand` (P344, codex-cli 0.170.0 and 0.172.0).
    if (this.offersShellCommand()) caps.push("userShellCommand");
    if (models.some((m) => m.capabilities?.some((c) => c.capability === "imageInput" && c.support !== "unsupported"))) caps.push("imageInput");
    if (this.sideChatAvailable) caps.push("sideChat");
    if (this.planModeAvailable) caps.push("planMode", "planModeOnStart");
    if (imageBackend) caps.push("imageGeneration");
    if (this.meshAttached) caps.push("meshTools");
    // Transcription serves every composer on every target, not only Codex threads (P392).
    if (this.voiceUsable()) caps.push("transcription");
    // A voice call over WebRTC works with any sign-in: Codex creates the call with its own.
    // The call's language is a developer item in the v3 session's history (./voice-call.ts).
    if (this.realtime) caps.push("voiceCall", "voiceCallLanguage");
    const maintenance = await this.maintenanceFacts();
    caps.push(...maintenance.capabilities);
    const transcription: TranscriptionOffer | null = !this.realtime ? null
      : this.voiceUsable() ? { format: CODEX_VOICE_FORMAT }
      : { unavailable: "Codex transcribes only with an OpenAI API key sign-in." };
    return {
      displayName: "Codex",
      backend: "daemon",
      harnessVersion: serverVersion(init.userAgent),
      store: { key: home ? storeKey(home) : null, home, account },
      status,
      statusMessage,
      capabilities: caps,
      ...(maintenance.info ? { maintenance: maintenance.info } : {}),
      ...(imageBackend ? { imageGenerationBackend: imageBackend } : {}),
      models,
      modelsComplete: complete,
      modes: CODEX_MODES.map(modeInfo),
      ...(this.backendOrigin ? { backendOrigin: this.backendOrigin } : {}),
      ...(transcription ? { transcription } : {}),
    };
  }

  /** Reads the rate limits once (a background read: no reset-credit details). Failures are logged and dropped. */
  private readRateLimits(conn: CodexConnection): Promise<void> {
    if (this.limitsRead) return this.limitsRead;
    const read: Promise<void> = (async () => {
      try {
        this.limits.applyRead((await conn.request("account/rateLimits/read", { excludeResetCreditDetails: true }, 30_000)) as CodexRateLimitsResponse);
      } catch (e) {
        this.ctx.log(`could not read the Codex rate limits: ${(e as Error).message}`);
      }
    })().finally(() => {
      if (this.limitsRead === read) this.limitsRead = null;
    });
    this.limitsRead = read;
    return read;
  }

  async rateLimits(opts: { refresh: boolean }): Promise<RateLimitReport | null> {
    if (opts.refresh && this.conn?.isOpen && this.authMode) await this.readRateLimits(this.conn);
    // The probe's read may still be on its way: answer with its result, not with nothing yet
    // (a new thread's picker takes "no report" as "not at a limit").
    else if (this.limitsRead) await this.limitsRead;
    return this.limits.report();
  }

  private failed(status: ProbeResult["status"], message: string): ProbeResult {
    // Not installed stays a status with the harness's instructions: HIRD installs nothing (P633).
    const maintenance = status === "notInstalled"
      ? { installHint: "Install the Codex CLI on this target the way its documentation says, then Refresh. HIRD does not install it." } : null;
    return { displayName: "Codex", backend: "daemon", harnessVersion: null, store: { key: null }, status, statusMessage: message, capabilities: [], models: [], modelsComplete: false, modes: [], maintenance };
  }

  // ── Maintenance on the user's click (P633, *Proposed*) ──────────────────────────────────

  /** The `codex` this instance runs, with its environment; null for a connect-only instance. */
  private maintenanceBin(): { bin: string; env: NodeJS.ProcessEnv } | null {
    // An explicit socket is connect-only (P13): HIRD does not know what serves it.
    if (this.plan.explicit) return null;
    const bin = this.plan.codexBin ?? findCodexExecutable(this.plan.env);
    return bin ? { bin, env: withBinOnPath(this.plan.env, bin) } : null;
  }

  /**
   * The versions, read from Codex itself (codex-cli 0.172.0): `codex app-server daemon version`
   * prints the CLI's, the running app server's and the managed daemon package's as JSON
   * (read-only); `$CODEX_HOME/version.json` is Codex's own update check (`latest_version`).
   */
  private async maintenanceVersions(found: { bin: string; env: NodeJS.ProcessEnv }): Promise<{ running: boolean; cli: string | null; server: string | null; managed: string | null; latest: string | null }> {
    const out = { running: false, cli: null as string | null, server: null as string | null, managed: null as string | null, latest: null as string | null };
    try {
      const r = await this.exec(found.bin, ["app-server", "daemon", "version"], found.env, 20_000);
      const v = r.code === 0 ? JSON.parse(r.stdout) as { status?: string; cliVersion?: string; appServerVersion?: string; managedCodexVersion?: string } : null;
      const str = (x: unknown) => (typeof x === "string" && x ? x : null);
      out.cli = str(v?.cliVersion);
      out.managed = str(v?.managedCodexVersion);
      out.server = str(v?.appServerVersion);
      out.running = v?.status === "running" && out.server !== null;
    } catch {
      /* no versions */
    }
    const home = this.plan.env.CODEX_HOME || path.join(this.plan.env.HOME ?? os.homedir(), ".codex");
    try {
      const latest = (JSON.parse(fs.readFileSync(path.join(home, "version.json"), "utf8")) as { latest_version?: unknown }).latest_version;
      if (typeof latest === "string" && latest) out.latest = latest;
    } catch {
      /* Codex has not checked for updates here */
    }
    return out;
  }

  /**
   * What **Update…** runs (owner, 2026-12-12, P674: the CLI and the daemon's package on one
   * click), in order, leaving out a part that is already as new as Codex's own update check says:
   * `codex update`, then `codex app-server daemon update --yes` ("may interrupt running work";
   * `--yes` because HIRD's confirmation is the prompt). Without a known latest version, both run
   * and each updater decides. Never `--from-cli`, which pins the package and leaves the
   * production updates.
   */
  private updateSteps(found: { bin: string; env: NodeJS.ProcessEnv }, v: { cli: string | null; managed: string | null; latest: string | null }): MaintenanceStepCommand[] {
    const steps: MaintenanceStepCommand[] = [];
    const to = (from: string | null) => (v.latest && newer(v.latest, from) ? v.latest : null);
    if (!v.latest || !v.cli || newer(v.latest, v.cli)) {
      steps.push({ part: "cli", file: found.bin, args: ["update"], env: found.env, display: "codex update", timeoutMs: 10 * 60_000, from: v.cli, to: to(v.cli) });
    }
    if (v.managed && (!v.latest || newer(v.latest, v.managed))) {
      steps.push({ part: "daemon", file: found.bin, args: ["app-server", "daemon", "update", "--yes"], env: found.env,
        display: "codex app-server daemon update --yes", timeoutMs: 10 * 60_000, from: v.managed, to: to(v.managed), interruptsWork: true });
    }
    return steps;
  }

  /**
   * What the user can do from Settings. A restart runs the managed package, so it is offered only
   * when that package is newer than the running server (P674).
   */
  private async maintenanceFacts(): Promise<{ capabilities: Capability[]; info: HarnessMaintenance | null }> {
    const found = this.maintenanceBin();
    if (!found) return { capabilities: [], info: null };
    const v = await this.maintenanceVersions(found);
    const capabilities: Capability[] = ["harnessSignIn", "harnessUpdate"];
    const info: HarnessMaintenance = {
      ...(v.cli ? { cliVersion: v.cli } : {}),
      ...(v.managed ? { daemonPackage: v.managed } : {}),
      updateParts: this.updateSteps(found, v).map(stepOf),
    };
    if (v.latest && v.cli && newer(v.latest, v.cli)) info.updateAvailable = v.latest;
    if (v.running) {
      capabilities.push("harnessDaemonRestart");
      if (v.managed && newer(v.managed, v.server)) {
        info.daemonRunning = v.server!;
        info.daemonInstalled = v.managed;
      }
    }
    return { capabilities, info };
  }

  /**
   * The command for each button (verified on codex-cli 0.172.0, docs/research/harness-surfaces.md):
   * sign-in is the device-code flow (`codex login --device-auth`), which works when the browser
   * is on another machine; update is `codex update` then `codex app-server daemon update --yes`
   * (each only when not current); restart is `codex app-server daemon restart`.
   */
  async maintenanceCommand(action: MaintenanceAction): Promise<MaintenanceStepCommand[] | null> {
    const found = this.maintenanceBin();
    if (!found) return null;
    const { bin, env } = found;
    switch (action) {
      case "signIn":
        return [{ part: "cli", file: bin, args: ["login", "--device-auth"], env, display: "codex login --device-auth", timeoutMs: 15 * 60_000,
          signIn: { userCode: /\b([A-Z0-9]{4,5}-[A-Z0-9]{4,6})\b/, acceptsCode: false } }];
      case "update":
        return this.updateSteps(found, await this.maintenanceVersions(found));
      case "restartDaemon":
        return [{ part: "daemon", file: bin, args: ["app-server", "daemon", "restart"], env, display: "codex app-server daemon restart", timeoutMs: 2 * 60_000, interruptsWork: true }];
      default:
        return null;
    }
  }

  /** Every page of `model/list`, hidden models included. Partial on any failure. */
  private async listModels(conn: CodexConnection): Promise<{ models: ModelInfo[]; complete: boolean }> {
    const out: ModelInfo[] = [];
    const seen = new Set<string>();
    let cursor: string | null = null;
    for (let pages = 0; pages < 1000; pages++) {
      let page: Paged<Model>;
      try {
        page = (await conn.request("model/list", { includeHidden: true, ...(cursor ? { cursor } : {}) })) as Paged<Model>;
      } catch (e) {
        this.ctx.log(`model/list failed: ${(e as Error).message}`);
        return { models: out, complete: false };
      }
      for (const m of page.data ?? []) {
        const info = mapModel(m);
        if (seen.has(info.id)) continue;
        seen.add(info.id);
        out.push(info);
        const tier = fastTier(m);
        if (tier) this.fastTiers.set(info.id, tier);
        else this.fastTiers.delete(info.id);
      }
      cursor = page.nextCursor ?? null;
      if (!cursor) return { models: out, complete: true };
    }
    return { models: out, complete: false };
  }

  // ── Thread index ─────────────────────────────────────────────────────────────────────────

  async scanThreads(page: ScanRequest): Promise<ThreadPage> {
    const conn = await this.ensure();
    // Cursor: which listing (active, then archived), Codex's own cursor within it, and how
    // many of that listing were returned (for the discovery caps' `max`).
    const state = decodeCursor(page.cursor);
    const params: Record<string, unknown> = {
      limit: page.limit ?? 100,
      sourceKinds: this.sourceKinds,
      archived: state.archived,
      // Newest first by last activity, so the discovery caps can stop early.
      sortKey: "updated_at",
      sortDirection: "desc",
      ...(page.search ? { searchTerm: page.search } : {}),
      ...(state.cursor ? { cursor: state.cursor } : {}),
    };
    let res: Paged<Thread>;
    try {
      res = (await conn.request("thread/list", params)) as Paged<Thread>;
    } catch (e) {
      const allowed = acceptedKinds(e);
      if (!allowed) throw e;
      // An older daemon that does not know some of our source kinds: ask for the ones it has.
      this.sourceKinds = this.sourceKinds.filter((k) => allowed.includes(k));
      res = (await conn.request("thread/list", { ...params, sourceKinds: this.sourceKinds })) as Paged<Thread>;
    }
    let threads = (res.data ?? []).filter((t) => !this.isExplanationThread(t)).map((t) => {
      const st = this.state(t.id);
      if (t.status && !st.subscribed) st.status = t.status;
      const info = threadInfo(t, state.archived, this.subagentStatus.get(t.id) ?? null);
      if (info.parent) this.subagentIds.add(t.id);
      return info;
    });
    // The discovery caps: this listing ends at the first conversation too old, or at `max`.
    // Sub-agents (D151) do not count towards `max`: hirdd lists them with their parent.
    let ended = false;
    if (page.activeSince) {
      const i = threads.findIndex((t) => t.updatedAt < page.activeSince!);
      if (i >= 0) {
        threads = threads.slice(0, i);
        ended = true;
      }
    }
    let count = state.count ?? 0;
    if (page.max) {
      let cut = threads.length;
      for (let i = 0; i < threads.length; i++) {
        if (threads[i]!.parent) continue;
        if (count >= page.max) {
          cut = i;
          ended = true;
          break;
        }
        count++;
      }
      threads = threads.slice(0, cut);
      if (count >= page.max) ended = true;
    } else count += threads.filter((t) => !t.parent).length;
    let next: string | null = null;
    if (res.nextCursor && !ended) next = encodeCursor({ archived: state.archived, cursor: res.nextCursor, count });
    else if (!state.archived) next = encodeCursor({ archived: true, cursor: null, count: 0 });
    return { threads, cursor: next, complete: true };
  }

  lookupThread(native: NativeId): Promise<NativeThreadInfo | null> {
    if (this.liveSideChats.has(native) || this.explanationThreads.has(native)) return Promise.resolve(null);
    const pending = this.threadLookups.get(native);
    if (pending) return pending;
    const read = this.readThreadMeta(native).then((t) => {
      if (this.isExplanationThread(t)) return null;
      // `thread/read` does not say whether the thread is archived.
      const info = threadInfo(t, false, this.subagentStatus.get(native) ?? null);
      if (info.parent) this.subagentIds.add(native);
      delete info.archived;
      return info;
    }).catch(() => null).finally(() => this.threadLookups.delete(native));
    this.threadLookups.set(native, read);
    return read;
  }

  private requireSessionId(thread: Thread): string {
    if (typeof thread.sessionId !== "string" || !thread.sessionId) throw new Error("Codex did not report a session ID for the launch hook.");
    return thread.sessionId;
  }

  async workerSessionId(native: NativeId): Promise<string> {
    return this.requireSessionId(await this.readThreadMeta(native));
  }

  private async runLaunchHook(conn: CodexConnection, thread: Thread, beforeFirstPrompt: NonNullable<StartThreadParams["beforeFirstPrompt"]>): Promise<void> {
    try {
      await beforeFirstPrompt(thread.id, this.requireSessionId(thread));
    } catch (error) {
      // Leave the source conversation alone. Only the newly allocated thread had no prompt.
      await conn.request("thread/delete", { threadId: thread.id }).catch(() => {});
      throw error;
    }
  }

  // ── History ──────────────────────────────────────────────────────────────────────────────

  async readHistoryForIndex(thread: NativeId, view: "summary" | "full", cursor: string | null, fallback: number) {
    const conn = this.conn;
    if (!conn) throw new Error("Codex is offline");
    const store = this.connectionStore(conn);
    const page = await conn.request("thread/turns/list", {
      threadId: thread, sortDirection: "desc", limit: 5, itemsView: view, ...(cursor ? { cursor } : {}),
    }, 10000) as Paged<Turn>;
    this.connectionStore(conn, store ?? undefined);
    if (cursor && page.nextCursor === cursor) throw new Error("Codex history did not advance");
    const rows = [];
    // Do not translate large tool results or persist any images during indexing.
    for (const turn of [...page.data].reverse()) {
      if (turn.status === "inProgress") continue;
      for (const raw of turn.items ?? []) {
        if (!["userMessage", "agentMessage", "plan"].includes(raw.type)) continue;
        const time = raw.type === "userMessage" ? turn.startedAt : turn.completedAt ?? turn.startedAt;
        const ms = raw.completedAtMs ?? raw.startedAtMs;
        const at = typeof ms === "number" && Number.isSafeInteger(ms) ? ms : time == null ? fallback : time * 1000;
        const row = said(mapItem(raw, turn.id, "completed"), at);
        if (row && raw.type === "plan") row.kind = "plan";
        if (row) rows.push(row);
      }
    }
    return { rows, cursor: page.nextCursor ?? null, full: view === "full" };
  }

  private historyItem(raw: ThreadItem, turnId: TurnId, status: ItemStatus): Item[] {
    if (!isHirdPeerOutput(raw)) {
      return [mapItem(raw, turnId, status, this.skillPaths, this.ctx.storeToolImage)];
    }
    if (raw.type !== "functionCallOutput" || typeof raw.output !== "string") return [];
    const envelope = /^<codex_delegation>\n  <source_thread_id>hird<\/source_thread_id>\n  <input>\[HIRD peer message: (m_wake_[0-9a-f-]+_\d+)\]\n/.exec(raw.output);
    if (!envelope || scheduledWakeId(raw.output) !== envelope[1]) return [];
    // The core checks the original frame against its durable wake intent.
    return [{ id: raw.id, turnId, status, kind: "notice", noticeKind: "info", text: "HIRD peer input", body: raw.output }];
  }

  async readThread(thread: NativeId, page: PageRequest): Promise<ItemPage> {
    const conn = await this.ensure();
    try {
      const res = (await conn.request("thread/items/list", {
        threadId: thread,
        limit: page.limit ?? 100,
        sortDirection: "asc",
        ...(page.cursor ? { cursor: page.cursor } : {}),
      })) as Paged<ThreadItemEntry>;
      return { items: (res.data ?? []).flatMap(e => this.historyItem(e.item, e.turnId, "completed")), cursor: res.nextCursor ?? null };
    } catch (e) {
      if (page.cursor || !(e instanceof CodexRpcError) || e.code !== -32601) throw e;
      // Only an explicit method-not-found proves this server lacks item paging.
      const r = (await conn.request("thread/read", { threadId: thread, includeTurns: true })) as { thread: Thread };
      const items: Item[] = [];
      for (const turn of r.thread.turns ?? []) for (const raw of turn.items ?? []) {
        items.push(...this.historyItem(raw, turn.id, turn.status === "inProgress" ? "inProgress" : "completed"));
      }
      return { items, cursor: null };
    }
  }

  // ── Voice input ──────────────────────────────────────────────────────────────────────────

  /**
   * Dictation through Codex's realtime transcription (./voice.ts): the daemon has the
   * experimental realtime methods, and a key the websocket transport accepts — API-key sign-in,
   * or `OPENAI_API_KEY` in the environment hirdd gives the daemon. Codex 0.172.0 refuses a
   * ChatGPT-only sign-in on that transport ("realtime conversation requires API key auth").
   */
  private voiceUsable(): boolean {
    if (!this.realtime) return false;
    return this.authMode === "apikey" || !!this.plan.env.OPENAI_API_KEY;
  }

  /**
   * One dictation, for any composer (P392). It runs on a private ephemeral helper thread in
   * transcription mode, never on a user's thread: nothing is added to any conversation.
   */
  startDictation(opts: DictationOptions, events: DictationEvents): Dictation {
    if (!this.voiceUsable()) throw new RpcError("capability_missing", "voice input is not available for this Codex instance");
    return startCodexDictation({
      connection: () => this.ensure(),
      cwd: this.ctx.stateDir,
      quietConfig: (conn) => disabledMcpServers(conn, this.ctx.stateDir),
      remember: (id) => this.rememberExplanationThread(id),
      log: (l) => this.ctx.log(l),
      ...(this.options.dictationTimings ? { timings: this.options.dictationTimings } : {}),
    }, events, opts);
  }

  /**
   * A voice call with `thread` (./voice-call.ts): Codex's realtime session over WebRTC from the
   * host's offer, on the user's own thread, as Codex's `/voice` does.
   */
  startVoiceCall(thread: NativeId, sdpOffer: string, opts: VoiceCallOptions, events: VoiceCallEvents): VoiceCall {
    if (!this.realtime) throw new RpcError("capability_missing", "voice calls are not available for this Codex instance");
    const st = this.state(thread);
    return startCodexVoiceCall(thread, sdpOffer, {
      connection: () => this.ensure(),
      prepare: async () => {
        if (!st.subscribed) {
          const t = await this.resume(thread, null);
          if (this.isActive(t.status ?? null) && !st.ownTurn) {
            st.foreignSeen = true;
            this.publishControl(st);
            throw new RpcError("thread_in_use", "the Codex thread is running a turn started elsewhere");
          }
        }
      },
      live: (on) => { st.call = on; },
      log: (l) => this.ctx.log(l),
      ...(this.options.dictationTimings ? { timings: this.options.dictationTimings } : {}),
    }, events, opts);
  }

  // ── Turns ────────────────────────────────────────────────────────────────────────────────

  async generateProjectIcon(model: string, backendId: string | undefined, description: string, signal: AbortSignal): Promise<Buffer> {
    const conn = await this.ensure();
    const backend = await imageGenerationBackend(conn);
    if (!backend || backend !== backendId || !this.init?.codexHome)
      throw new RpcError("image_generation_tool_unavailable", "The selected native image generation backend is unavailable.");
    return generateProjectIcon(conn, this.init.codexHome, this.ctx.stateDir, model, backend, description,
      id => this.rememberExplanationThread(id), signal);
  }

  private isExplanationThread(thread: Thread): boolean {
    return thread.threadSource === SIDE_CHAT_SOURCE || this.liveSideChats.has(thread.id) || thread.threadSource === PROJECT_ICON_SOURCE || thread.threadSource === EXPLANATION_SOURCE || thread.threadSource === VOICE_SOURCE || this.explanationThreads.has(thread.id) ||
      (thread.ephemeral === true && (thread.cwd === this.ctx.stateDir || thread.cwd === this.troubleshootCwd));
  }

  private rememberExplanationThread(id: string): void {
    this.explanationThreads.add(id);
    if (this.explanationThreads.size > 256) this.explanationThreads.delete(this.explanationThreads.values().next().value!);
  }

  async troubleshoot(model: string, command: string, options: { cwd: string; effort: string; instructions: string }, signal: AbortSignal): Promise<string | null> {
    this.troubleshootCwd = options.cwd;
    try {
      const conn = await this.ensure();
      return await explainCommand(conn, options.cwd, model, command, id => this.rememberExplanationThread(id), signal, options);
    } finally {
      this.troubleshootCwd = undefined;
    }
  }

  async sideChatCutoff(native: NativeId): Promise<TurnId | null> {
    return await codexSideChatCutoff(await this.ensure(), native);
  }

  async openSideChat(native: NativeId, options: { atTurn: TurnId; cwd: string; model: string | null }) {
    const conn = await this.ensure();
    if (!await supportsSideChat(conn, serverVersion(this.init?.userAgent)))
      throw new SideChatRefused("This Codex instance could not verify the private side-chat controls.");
    let privateId: string | undefined;
    try {
      const session = await openCodexSideChat(conn, native, options, id => {
        privateId = id;
        this.liveSideChats.add(id);
        this.rememberExplanationThread(id);
      });
      return { ask: session.ask, close: async () => {
        try { await session.close(); } finally {
          if (privateId) { this.rememberExplanationThread(privateId); this.liveSideChats.delete(privateId); }
        }
      } };
    } catch (error) {
      if (privateId) this.liveSideChats.delete(privateId);
      throw error;
    }
  }

  async completeEphemeral(model: string, input: string, options: { effort: string; instructions: string }, signal: AbortSignal): Promise<string | null> {
    const conn = await this.ensure();
    return explainCommand(conn, this.ctx.stateDir, model, input, id => this.rememberExplanationThread(id), signal, options);
  }

  async explainCommand(model: string, command: string, signal?: AbortSignal): Promise<string | null> {
    const conn = await this.ensure();
    return explainCommand(conn, this.ctx.stateDir, model, command, (id) => this.rememberExplanationThread(id), signal);
  }

  async startThread(params: StartThreadParams, input: ProviderInput): Promise<{ thread: NativeId; turn: TurnId }> {
    const conn = await this.ensure();
    const mode = findMode(params.mode);
    const { params: extras, bind } = await this.setupWithBind({ phase: "start", thread: null, cwd: params.cwd, spawnedBy: params.spawnedBy ?? null });
    const r = (await conn.request("thread/start", {
      cwd: params.cwd,
      ...(params.model ? { model: params.model } : {}),
      ...(mode ? { approvalPolicy: mode.approvalPolicy, sandbox: mode.sandbox } : {}),
      ...extras,
    })) as {
      thread: Thread;
      model?: string;
      reasoningEffort?: string | null;
    } & ReportedSettings;
    const native = r.thread.id;
    if (params.beforeFirstPrompt) await this.runLaunchHook(conn, r.thread, params.beforeFirstPrompt);
    // The mesh's ticket is bound to the thread before its first turn runs.
    await bind?.(native);
    const st = this.state(native);
    st.subscribed = true;
    st.status = r.thread.status ?? { type: "idle" };
    st.model = r.model ?? r.thread.model ?? params.model ?? null;
    st.effort = r.reasoningEffort ?? null;
    // `null` is "Codex applied settings no preset describes": never the preset asked for,
    // whose never-ask mode would let HIRD approve what Codex itself asks about.
    { const reported = reportedMode(r); st.mode = reported !== undefined ? reported : mode?.id ?? null; }
    st.lastControl = JSON.stringify({ external: false });
    try {
      const turn = await this.beginTurn(st, input, { model: null, effort: params.effort ?? null, mode: null, fast: params.fast ?? null, ultrafast: params.ultrafast, planMode: params.planMode });
      return { thread: native, turn };
    } catch (e) {
      if (e instanceof InputOutcomeUnknown) {
        throw new InputOutcomeUnknown(`The first turn for Codex thread ${native} was not confirmed. ${e.message}`);
      }
      // Nothing was sent: do not leave an empty conversation behind.
      await conn.request("thread/delete", { threadId: native }).catch(() => {});
      throw e;
    }
  }

  async startTurn(thread: NativeId, input: ProviderInput, overrides: TurnOverrides): Promise<TurnId> {
    const st = this.state(thread);
    if (st.ownTurn || st.foreignTurn || st.starting) throw new Error("a turn is already running in this Codex thread");
    // The folder hirdd moved the thread to (D144): `turn/start.cwd` overrides it "for this turn
    // and subsequent turns"; a resume needed first uses it too.
    if (overrides.cwd) st.cwd = overrides.cwd;
    if (!st.subscribed) {
      const t = await this.resume(thread, null);
      if (this.isActive(t.status ?? null)) {
        if (await this.adoptRunningContinuation(await this.ensure(), st).catch(() => false)) {
          throw new ThreadInUseError("Codex is continuing this thread's interrupted turn");
        }
        st.foreignSeen = true;
        this.publishControl(st);
        throw new ThreadInUseError("the Codex thread is running a turn started elsewhere");
      }
    }
    if (this.isActive(st.status)) throw new ThreadInUseError("the Codex thread is busy");
    return this.beginTurn(st, input, { model: overrides.model ?? null, effort: overrides.effort ?? null, mode: findMode(overrides.mode), fast: overrides.fast ?? null, ultrafast: overrides.ultrafast, cwd: overrides.cwd ?? null, planMode: overrides.planMode });
  }

  async compact(thread: NativeId): Promise<void> {
    const conn = await this.ensure();
    const st = this.state(thread);
    if (!st.subscribed) await this.resume(thread, null);
    if (st.ownTurn || st.foreignTurn || st.starting || st.compact || this.isActive(st.status)) {
      throw new ThreadInUseError("the Codex thread is busy");
    }
    let finish!: (error: Error | null) => void;
    const finished = new Promise<Error | null>((resolve) => { finish = resolve; });
    const compact: NonNullable<ThreadState["compact"]> = { finish };
    st.compact = compact;
    const timer = setTimeout(() => {
      if (!st.ownTurn) compact.finish(new CompactionUnconfirmed("Codex did not confirm compaction"));
    }, 120_000);
    timer.unref();
    try {
      try {
        await conn.request("thread/compact/start", { threadId: thread });
      } catch (e) {
        if (!(e instanceof CodexRpcError) || e.code !== undefined) throw e;
        throw new CompactionUnconfirmed(e.message);
      }
      const error = await finished;
      if (error) throw error;
    } finally {
      clearTimeout(timer);
      const candidate = compact.candidate;
      delete st.compact;
      if (candidate) this.observedTurn(st, candidate, "external");
      this.publishControl(st);
    }
  }

  private userInput(input: ProviderInput): UserInput[] {
    const out: UserInput[] = [];
    if (input.text.length > 0 || input.images.length === 0) out.push({ type: "text", text: input.text, text_elements: [] });
    for (const img of input.images) out.push({ type: "localImage", path: img.path });
    // Skills the user named (`inlineSkills`): Codex's own reference, beside the `$name` text.
    for (const part of input.parts) if (part.type === "skill") out.push({ type: "skill", name: part.name, path: part.path });
    return out;
  }

  /**
   * The model's requested speed for this turn only. An explicit Standard selection uses
   * "default" on models with a faster tier.
   */
  serviceTierFor(model: string | null, fast: boolean | null, ultrafast = false): string | null {
    const id = model ?? (this.models.find((m) => m.isDefault) ?? this.models[0])?.id ?? null;
    const tier = id ? this.fastTiers.get(id) : undefined;
    const offersUltrafast = this.models.find((m) => m.id === id)?.capabilities
      ?.some((cap) => cap.capability === "ultrafastMode" && cap.support === "supported");
    if (ultrafast) {
      if (!offersUltrafast) throw new Error("The selected Codex model no longer advertises Ultrafast.");
      return "ultrafast";
    }
    if (fast === null || (!tier && !offersUltrafast)) return null;
    return fast && tier ? tier : "default";
  }

  private peerOutput(input: ProviderInput) {
    if (input.origin === "hird") {
      return { name: "mode_changed", namespace: "hird", output: input.text, retain: true };
    }
    const source = input.mesh?.find((m) => m.kind !== "notice") ?? input.mesh?.find((m) => m.wake);
    if (!source || input.mesh?.some((m) => m.task) || !supportsPeerInput(serverVersion(this.init?.userAgent), [0, 170, 0])) return null;
    const messages = input.mesh!;
    const from = !source.wake && messages.every((m) => m.kind === "notice" || m.from === source.from) ? source.from : "hird";
    return {
      name: "send_message_to_thread",
      namespace: "codex_app",
      output: `<codex_delegation>\n  <source_thread_id>${peerXml(from)}</source_thread_id>\n  <input>[HIRD peer message: ${peerXml(source.id)}]\n${peerXml(input.text)}</input>\n</codex_delegation>`,
      retain: true,
    };
  }

  async deliverPeer(thread: NativeId, turn: TurnId, input: ProviderInput, beforeSend: () => boolean | Promise<boolean>,
    beforeFollowOn?: (turnId: TurnId) => void | Promise<void>): Promise<TurnId | null> {
    const st = this.state(thread);
    await st.flushing;
    const conn = this.conn;
    const output = this.peerOutput(input);
    const ready = () => conn === this.conn && conn?.isOpen && st.ownTurn === turn && !st.starting && !this.disposed;
    if (!output || !conn || !ready() || !await beforeSend() || !ready()) return null;
    st.starting = true;
    try {
      const { turn: accepted } = (await conn.request("turn/start", { threadId: thread, input: [], toolOutput: output }, 5000)) as { turn: Turn };
      if (!accepted?.id) throw new Error("Codex did not return a turn id");
      if (accepted.id !== turn) {
        // The turn ended before Codex received the mail. Drain its events before adopting
        // the new turn, preserving turn order if the new one completed in the same reply.
        const later = st.held.filter((h) => this.turnOf(st, h.params) === accepted.id || (h.params.turn as Turn | undefined)?.id === accepted.id);
        st.held = st.held.filter((h) => !later.includes(h));
        try {
          await this.flushHeld(st);
          const ending = st.finishing.get(turn);
          if (ending) {
            if (!await ending) throw new Error("the previous Codex turn's ending could not be recorded");
            this.connectionStore(conn);
          }
          if (st.ownTurn || st.foreignTurn || st.turnsSeen.has(accepted.id)) {
            throw new Error("Codex returned a turn that HIRD could not claim");
          }
          try { await beforeFollowOn?.(accepted.id); }
          finally {
            this.connectionStore(conn);
            this.announceTurn(st, accepted.id, "mesh", 0);
          }
        } finally {
          st.held = [...later, ...st.held];
        }
      }
      return accepted.id;
    } catch (e) {
      // JSON-RPC explicitly rejected this input. Connection errors and missing replies
      // leave its acceptance unknown, so only the former permit mailbox fallback.
      if (e instanceof CodexRpcError && [-32600, -32601, -32602].includes(e.code ?? 0)) return null;
      throw new InputOutcomeUnknown((e as Error).message);
    } finally {
      st.starting = false;
      this.flushHeld(st);
    }
  }

  private async beginTurn(st: ThreadState, input: ProviderInput, o: { planMode?: boolean; model: string | null; effort: string | null; mode: CodexMode | null; fast?: boolean | null; ultrafast?: boolean | null; cwd?: string | null }): Promise<TurnId> {
    await st.flushing;
    const conn = await this.ensure();
    this.primeSkills(o.cwd ?? st.cwd);
    const clientId = this.clientInputId(conn, st.native);
    let peer = this.peerOutput(input);
    const effort = o.effort ?? st.pendingEffort;
    const model = o.model ?? st.model;
    if (o.planMode !== undefined && (!this.planModeAvailable || !model)) {
      throw new Error("Codex requires an available Plan mode and a known thread model to switch collaboration modes");
    }
    const collaborationMode = o.planMode === undefined ? undefined : {
      mode: o.planMode ? "plan" : "default",
      settings: { model, reasoning_effort: effort ?? st.effort, developer_instructions: null },
    };
    const tier = this.serviceTierFor(o.model ?? st.model, o.fast ?? null, o.ultrafast === true);
    input.beforeSend?.();
    st.sentClientIds.add(clientId);
    st.starting = true;
    st.held = [];
    const seenBefore = new Set(st.turnsSeen);
    let turnId: TurnId;
    let checkingFallback = false;
    try {
      const params = {
        threadId: st.native,
        ...(collaborationMode ? { collaborationMode } : {}),
        ...(o.model ? { model: o.model } : {}),
        ...(effort ? { effort } : {}),
        ...(tier ? { serviceTierForTurn: tier } : {}),
        ...(o.cwd ? { cwd: o.cwd } : {}),
        ...(o.mode ? { approvalPolicy: o.mode.approvalPolicy, sandboxPolicy: o.mode.sandboxPolicy } : {}),
      };
      const send = (output: ReturnType<CodexProvider["peerOutput"]>) => conn.request("turn/start", {
        ...params,
        ...(output ? { input: [], toolOutput: output } : { input: this.userInput(input), clientUserMessageId: clientId }),
      });
      let response: unknown;
      try {
        response = await send(peer);
      } catch (e) {
        // Unsupported experimental fields can be explicitly rejected. No fallback after a
        // timeout or disconnect, which could have happened after acceptance.
        if (input.origin === "hird" || !peer || !(e instanceof CodexRpcError) || ![-32600, -32601, -32602].includes(e.code ?? 0)) throw e;
        checkingFallback = true;
        input.beforeSend?.();
        checkingFallback = false;
        peer = null;
        response = await send(null);
      }
      turnId = (response as { turn: Turn }).turn.id;
      if (!turnId) throw new Error("Codex did not return a turn id");
    } catch (e) {
      st.starting = false;
      st.sentClientIds.delete(clientId);
      this.flushHeld(st);
      if (checkingFallback) throw e;
      if (!(e instanceof CodexRpcError) || e.code === undefined || e.code === -32603 ||
          (input.mesh?.length && ![-32600, -32601, -32602].includes(e.code))) {
        throw new InputOutcomeUnknown((e as Error).message);
      }
      throw e;
    }
    st.starting = false;
    if (seenBefore.has(turnId) || st.foreignTurn === turnId) {
      // Codex spliced the input into a turn that was already running. The dispatcher should
      // have made that impossible; it is reported, not hidden.
      st.foreignTurn = turnId;
      st.lastForeignTurn = turnId;
      st.foreignSeen = true;
      this.flushHeld(st);
      this.publishControl(st);
      const detail = `Codex joined this input into turn ${turnId}, which was already running`;
      throw new InputOutcomeUnknown(detail);
    }
    st.pendingEffort = null;
    if (o.model) st.model = o.model;
    if (effort) st.effort = effort;
    if (o.mode) st.mode = o.mode.id;
    try {
      this.announceTurn(st, turnId, input.origin, peer ? 0 : 1);
      if (o.model || effort || o.mode) this.emit({ type: "settingsChanged", thread: st.native, applied: { model: st.model, effort: st.effort, mode: st.mode } });
      this.flushHeld(st);
    } catch (e) {
      throw new InputOutcomeUnknown((e as Error).message);
    }
    return turnId;
  }

  private announceTurn(st: ThreadState, turnId: TurnId, origin: TurnOrigin, inputsPending: number): void {
    st.ownTurn = turnId;
    st.ownRoots.add(turnId);
    st.ownOrigin = origin;
    st.ownInputsPending = inputsPending;
    st.turnsSeen.add(turnId);
    st.usageAtStart = st.lastUsage;
    st.plan = null;
    this.markOwned(st.native, turnId);
    this.save();
    this.emit({ type: "turnStarted", thread: st.native, turnId, origin, at: new Date().toISOString() });
  }

  private flushHeld(st: ThreadState): Promise<void> {
    if (st.flushing) return st.flushing;
    if (!st.held.length) return Promise.resolve();
    return st.flushing = this.drainHeld(st).catch((error: unknown) => {
      this.backgroundSaveFailed ??= error;
      this.ctx.log(`could not retain buffered Codex observations: ${(error as Error).message}`);
      this.recoverInputOnReconnect();
    }).finally(() => {
      st.flushing = undefined;
      if (!st.starting && st.held.length) void this.flushHeld(st);
    });
  }

  private async drainHeld(st: ThreadState): Promise<void> {
    do {
      const held = st.held.splice(0);
      let consumed = 0;
      try {
        for (const h of held) {
          if (this.ingressSource) await this.ingressSource.waitUntilReadable();
          consumed++;
          this.flushingInput++;
          try { this.onThreadNotification(st, h.method, h.params); }
          finally { this.flushingInput--; h.release(); }
        }
      } finally {
        for (let i = consumed; i < held.length; i++) held[i]!.release();
      }
    } while (!st.starting && st.held.length);
  }

  async interrupt(thread: NativeId, turn: TurnId): Promise<void> {
    const conn = await this.ensure();
    const sh = this.threads.get(thread)?.shell;
    if (sh && sh.turn === turn) {
      // Stop on a `!command`: the command's turn while it runs (Codex then aborts the command),
      // the answer turn once it has started; in between, the answer is not asked for.
      sh.stopped = true;
      if (sh.answering && !sh.answer) return;
      turn = sh.answer ?? turn;
    }
    await conn.request("turn/interrupt", { threadId: thread, turnId: turn });
  }

  async steer(thread: NativeId, turn: TurnId, input: ProviderInput): Promise<void> {
    const conn = await this.ensure();
    const st = this.state(thread);
    if (st.shell && st.shell.turn === turn) {
      // Input cannot join a `!command` while it runs; it can join the turn that answers it.
      if (!st.shell.answer) throw new Error("a shell command is running in this Codex thread");
      turn = st.shell.answer;
    }
    if (st.ownTurn !== turn) throw new Error(`turn ${turn} is not the turn hirdd is running in this thread`);
    const clientId = randomId("hird-", 12);
    st.sentClientIds.add(clientId);
    st.ownInputsPending += 1;
    if (st.steerAdmission?.turnId !== turn) st.steerAdmission = { turnId: turn, pending: 0, accepted: false };
    const steering = st.steerAdmission;
    steering.pending++;
    try {
      await conn.request("turn/steer", { threadId: thread, expectedTurnId: turn, input: this.userInput(input), clientUserMessageId: clientId });
      steering.accepted = true;
    } catch (e) {
      st.sentClientIds.delete(clientId);
      st.ownInputsPending = Math.max(0, st.ownInputsPending - 1);
      // Only a JSON-RPC error is Codex refusing the input. A dropped connection or a reply that
      // never came may follow its acceptance: that is not known, and never sent again.
      if (e instanceof CodexRpcError && e.code !== undefined) throw e;
      throw new InputOutcomeUnknown((e as Error).message);
    } finally {
      steering.pending--;
    }
  }

  /**
   * `!command` (P344): `thread/shellCommand` on the existing daemon connection. Codex runs it
   * in the thread's shell and folder, records the `<user_shell_command>` item itself and emits
   * its `commandExecution` item (`source: userShell`) in a shell-only turn. When that turn ends,
   * `answerShellCommand` starts the turn that answers it (verified mechanism:
   * docs/research/user-shell-commands-codex.md#making-the-model-answer-a--command-p344).
   */
  async shellCommand(thread: NativeId, command: string, overrides: TurnOverrides, _opId?: string): Promise<TurnId> {
    const st = this.state(thread);
    await st.flushing;
    if (st.ownTurn || st.foreignTurn || st.starting || st.compact) throw new Error("a turn is already running in this Codex thread");
    if (overrides.cwd) st.cwd = overrides.cwd;
    if (!st.subscribed) {
      const t = await this.resume(thread, null);
      if (this.isActive(t.status ?? null)) {
        if (await this.adoptRunningContinuation(await this.ensure(), st).catch(() => false)) {
          throw new ThreadInUseError("Codex is continuing this thread's interrupted turn");
        }
        st.foreignSeen = true;
        this.publishControl(st);
        throw new ThreadInUseError("the Codex thread is running a turn started elsewhere");
      }
    }
    if (this.isActive(st.status)) throw new ThreadInUseError("the Codex thread is busy");
    const conn = await this.ensure();
    const seenBefore = new Set(st.turnsSeen);
    st.starting = true;
    st.held = [];
    const started = (): TurnId | null => {
      for (const h of st.held) {
        const t = h.method === "turn/started" ? (h.params.turn as Turn | undefined) : undefined;
        if (t?.id && !seenBefore.has(t.id)) return t.id;
      }
      return null;
    };
    try {
      // The acknowledgement carries no turn or item id: the turn is the next one that starts.
      await conn.request("thread/shellCommand", { threadId: thread, command });
      const deadline = Date.now() + 10_000;
      while (!started() && Date.now() < deadline && conn.isOpen) await new Promise((r) => setTimeout(r, 10));
    } catch (e) {
      st.starting = false;
      this.flushHeld(st);
      // An explicit refusal (a JSON-RPC error code) ran nothing; a lost reply may have.
      if (e instanceof CodexRpcError && e.code !== undefined) throw e;
      throw new InputOutcomeUnknown((e as Error).message);
    }
    const turnId = started();
    if (!turnId) {
      st.starting = false;
      this.flushHeld(st);
      throw new InputOutcomeUnknown("Codex accepted the shell command but no turn was seen for it");
    }
    st.starting = false;
    st.shell = { turn: turnId, answer: null, answering: false, stopped: false, overrides: { ...overrides } };
    this.announceTurn(st, turnId, "user", 0);
    this.flushHeld(st);
    return turnId;
  }

  /**
   * The shell-only turn of a `!command` ended: unless it was stopped or failed, start the turn
   * that answers it — `turn/start` with empty input, so the model's input ends with the
   * command's record and nothing invented — and report it as the same turn. True when the
   * completion is held back for that.
   */
  private answerShellCommand(st: ThreadState, turn: Turn): boolean {
    const sh = st.shell;
    if (!sh || sh.turn !== turn.id || sh.answering) return false;
    if (sh.stopped || turnStatus(turn.status) !== "completed") return false;
    const conn = this.conn;
    if (!conn?.isOpen) return false;
    sh.answering = true;
    st.starting = true;
    st.held = [];
    const o = sh.overrides;
    let tier: string | null = null;
    try {
      tier = this.serviceTierFor(o.model ?? st.model, o.fast ?? null, o.ultrafast === true);
    } catch {
      tier = null;
    }
    const params = {
      threadId: st.native,
      input: [],
      ...(o.model ? { model: o.model } : {}),
      ...(o.effort ? { effort: o.effort } : {}),
      ...(tier ? { serviceTierForTurn: tier } : {}),
      ...(o.cwd ? { cwd: o.cwd } : {}),
    };
    void conn.request("turn/start", params).then(
      (response) => {
        const answer = (response as { turn?: Turn }).turn?.id;
        if (!answer) throw new Error("Codex did not return a turn id");
        sh.answer = answer;
        st.ownTurn = answer;
        st.ownRoots.add(answer);
        st.turnsSeen.add(answer);
        this.markOwned(st.native, answer);
        this.save();
        st.starting = false;
        this.flushHeld(st);
        if (sh.stopped) void conn.request("turn/interrupt", { threadId: st.native, turnId: answer }).catch(() => {});
      },
    ).catch((e: unknown) => {
      // The command ran and is recorded; only the answer is missing. Said, never re-sent.
      st.starting = false;
      this.notice(st, { turnId: turn.id }, "error", `Codex did not start the answer to the shell command: ${(e as Error).message}`, null);
      this.finishTurn(st, turn, "own");
      this.flushHeld(st);
    });
    return true;
  }

  async wasTurnInterrupted(thread: NativeId, turn: TurnId, expectedStore?: string): Promise<boolean> {
    const conn = await this.ensure();
    this.connectionStore(conn, expectedStore);
    const { data } = (await conn.request("thread/turns/list", {
      threadId: thread, limit: 5, sortDirection: "desc",
    }, 4000)) as Paged<Turn>;
    return data.some(t => t.id === turn && t.status === "interrupted");
  }

  async runningTurn(thread: NativeId, scope?: TurnProbeScope): Promise<TurnId | null> {
    const conn = await this.ensure();
    const actual = this.connectionStore(conn, scope?.storeKey);
    const recorded = actual && this.persisted.storeKey === actual ? this.persisted.ownTurns[thread] : undefined;
    const meta = await this.readThreadMeta(thread, conn);
    this.connectionStore(conn, scope?.storeKey);
    const status = meta.status?.type;
    if (status === "idle" || status === "notLoaded") {
      const st = this.threads.get(thread);
      if (recorded && (st?.finishing.has(recorded) || st?.historyPending)) throw new Error("the Codex turn's ending is waiting for its journal");
      if (recorded && scope?.ownedTurn === recorded) {
        const recovery = this.state(thread);
        recovery.ownTurn = recorded;
        recovery.nativeEnded = recorded;
        recovery.historyPending = true;
        try {
          // Codex may have continued and finished it while hirdd was down (P712). The chain is
          // read before the ending is recorded, so a failed read keeps the ownership to retry.
          recovery.ownRoots.add(recorded);
          await this.adoptChain(conn, recovery, recorded);
          if (!await this.recoverTurnHistory(conn, recovery, recorded)) {
            throw new Error("the Codex turn's completed history could not be recovered");
          }
        } catch (error) {
          this.resubscribe.add(thread);
          this.scheduleReconnect();
          throw error;
        }
        const ending = recovery.finishing.get(recorded);
        if (ending && !await ending) throw new Error("the Codex turn's ending could not be recorded");
        // The history recovery commits the ending before clearing retained ownership.
        return null;
      }
      if (recorded) {
        delete this.persisted.ownTurns[thread];
        this.save();
      }
      return null;
    }
    if (status !== "active") throw new Error("Codex did not report the thread's current status");
    const page = (await conn.request("thread/turns/list", { threadId: thread, limit: 1, sortDirection: "desc" })) as Paged<Turn>;
    this.connectionStore(conn, scope?.storeKey);
    const turn = page.data?.[0];
    if (!turn?.id || turn.status !== "inProgress") throw new Error("Codex reported an active thread without a running turn id");
    const owned = scope?.ownedTurn ?? recorded;
    if (actual && owned && owned !== turn.id && await this.rejoinInterruptedChain(conn, thread, owned, recorded === owned)) {
      // Codex restarted while hirdd was down and is continuing HIRD's turn (P712): the owned
      // turn stays open until its interrupted ending comes through the provider lane.
      return owned;
    }
    if (actual && owned === turn.id) {
      // Re-establish the ownership name when a verified HIRD journal supplies the same turn
      // that this backend reports running. That also repairs old directory-loss images.
      await this.recoverOwnedTurn(conn, thread, turn.id, recorded === turn.id, (turn as { rootTurnId?: string | null }).rootTurnId ?? null);
    }
    return turn.id;
  }

  /**
   * Cold start: the journal's open turn `owned` was interrupted by a Codex restart and continued.
   * Rejoin as its owner, then journal its ending and adopt the continuations in order.
   */
  private async rejoinInterruptedChain(conn: CodexConnection, native: NativeId, owned: TurnId, named: boolean): Promise<boolean> {
    const data = await this.turnsDownTo(conn, native, owned);
    const at = data.findIndex((t) => t.id === owned);
    if (at <= 0 || data[at]!.status === "inProgress") return false;
    const roots = new Set([owned, (data[at] as { rootTurnId?: string | null }).rootTurnId].filter((r): r is string => !!r));
    const continues = data.slice(0, at).some((t) => {
      const root = (t as { rootTurnId?: string | null }).rootTurnId;
      return !!root && roots.has(root);
    });
    if (!continues) return false;
    await this.recoverOwnedTurn(conn, native, owned, named, (data[at] as { rootTurnId?: string | null }).rootTurnId ?? null);
    const st = this.state(native);
    st.historyPending = true;
    void (async () => {
      if (!await this.recoverTurnHistory(conn, st, owned)) throw new Error("the interrupted turn's history could not be recovered");
      await this.adoptChain(conn, st, owned);
    })().catch((error: unknown) => {
      this.ctx.log(`could not recover the Codex continuation after a restart: ${(error as Error).message}`);
      this.resubscribe.add(native);
      this.scheduleReconnect();
    });
    return true;
  }

  private recoverOwnedTurn(conn: CodexConnection, native: NativeId, turn: TurnId, named: boolean, root: TurnId | null = null): Promise<void> {
    const st = this.state(native);
    if (st.subscribed && st.ownTurn === turn) return Promise.resolve();
    const current = this.recovering.get(native);
    if (current?.conn === conn && current.turn === turn) return current.done;
    const done = (async () => {
      if (!named) {
        this.markOwned(native, turn);
        this.save();
      }
      await this.resume(native, null, conn);
      st.ownTurn = turn;
      const origin = this.persisted.ownOrigins?.[native];
      if (origin === "user" || origin === "mesh" || origin === "hird") st.ownOrigin = origin;
      st.ownRoots.add(turn);
      // A continuation's chain keeps its first turn as root: a later continuation names it (P712).
      if (root) st.ownRoots.add(root);
      st.turnsSeen.add(turn);
      st.ownInputsPending = 0;
    })().finally(() => {
      if (this.recovering.get(native)?.done === done) this.recovering.delete(native);
    });
    this.recovering.set(native, { conn, turn, done });
    return done;
  }

  // ── Requests ─────────────────────────────────────────────────────────────────────────────

  private onServerRequest(conn: CodexConnection, r: ServerRequest): void {
    const target = (r.params as { threadId?: string } | null)?.threadId;
    if (target && this.liveSideChats.has(target)) {
      conn.replyError(r.id, -32601, "Interactive tools are disabled in side chat.");
      return;
    }
    const mapped = mapServerRequest(r.method, r.params);
    if (mapped && this.explanationThreads.has(mapped.threadId)) {
      conn.replyError(r.id, -32601, "Command explanations use no tools.");
      return;
    }
    if (!mapped) {
      // item/tool/call (hirdd registers no dynamic tools), auth refresh, attestation, or a
      // method newer than this adapter: not a question for the user.
      conn.replyError(r.id, -32601, `${r.method} is not supported by this client`);
      return;
    }
    const stable = mapped.key ?? `rpc:${this.gen}:${String(r.id)}`;
    const requestId = `codex-${sha256Hex(`${mapped.threadId}\u0000${stable}`).slice(0, 24)}`;
    const existing = this.requests.get(requestId);
    if (existing) {
      if (existing.finishing) return;
      // The same request re-sent after a reconnect or a new subscription: same request, new id.
      const reconnected = existing.gen !== this.gen;
      existing.rpcId = r.id;
      existing.gen = this.gen;
      existing.mapped = mapped;
      if (reconnected && (mapped.decline || mapped.dismissStopsTurn)) {
        const state = this.state(mapped.threadId);
        this.emit({ type: "requestRaised", thread: mapped.threadId, turnId: mapped.turnId || state.ownTurn || state.foreignTurn || "",
          requestId, request: mapped.request, blocking: mapped.blocking, mode: state.mode });
      }
      return;
    }
    this.requests.set(requestId, { requestId, rpcId: r.id, gen: this.gen, mapped, answered: null });
    const st = this.state(mapped.threadId);
    const turnId = mapped.turnId || st.ownTurn || st.foreignTurn || "";
    if (!this.emit({ type: "requestRaised", thread: mapped.threadId, turnId, requestId, request: mapped.request, blocking: mapped.blocking, mode: st.mode })) {
      // A request outside the admitted prefix must be reissued by Codex on subscription.
      this.requests.delete(requestId);
    }
  }

  hasPendingRequest(thread: NativeId, requestId: string): boolean {
    const live = this.requests.get(requestId);
    return live?.mapped.threadId === thread && live.gen === this.gen;
  }

  questionDismissStopsTurn(thread: NativeId, requestId: string, turn: TurnId): boolean {
    const live = this.requests.get(requestId);
    return !!this.conn?.isOpen && !!live && !live.finishing && live.gen === this.gen
      && live.mapped.threadId === thread && live.mapped.turnId === turn && live.mapped.dismissStopsTurn === true;
  }

  questionDecline(thread: NativeId, requestId: string): (() => Promise<void>) | undefined {
    const live = this.requests.get(requestId);
    const conn = this.conn;
    if (!live || live.finishing || live.mapped.threadId !== thread || live.gen !== this.gen
      || !conn?.isOpen || !live.mapped.decline) return undefined;
    const { rpcId, mapped } = live;
    return async () => {
      if (this.conn !== conn || !conn.isOpen || this.requests.get(requestId) !== live
        || live.finishing || live.rpcId !== rpcId || live.mapped !== mapped || live.declineReceipt) {
        throw new Error("The original Codex request closed or changed.");
      }
      if (this.ingressSource && !this.ingressSource.canAnswer()) throw new Error("Codex input storage is behind.");
      const receipt = new Promise<boolean>(resolve => { live.declineReceipt = resolve; });
      const timer = setTimeout(() => live.declineReceipt?.(false), 5000);
      timer.unref();
      try {
        conn.reply(rpcId, mapped.decline!());
        if (!await receipt) throw new Error("Codex did not confirm the decline.");
      } finally {
        clearTimeout(timer);
        delete live.declineReceipt;
      }
    };
  }

  async respond(thread: NativeId, requestId: string, response: RequestResponse): Promise<void> {
    const live = this.requests.get(requestId);
    if (!live || live.finishing || live.mapped.threadId !== thread) throw new Error(`request ${requestId} is not pending in this Codex thread`);
    const conn = await this.ensure();
    if (live.finishing || this.requests.get(requestId) !== live) throw new Error(`request ${requestId} is no longer pending in Codex`);
    if (live.gen !== this.gen) throw new Error("the request has not been re-delivered since the Codex connection was re-established");
    if (this.ingressSource && !this.ingressSource.canAnswer()) throw new StorageBackpressure("storage is behind on Codex input; the answer was not sent");
    const body = live.mapped.encode(response);
    live.answered = response;
    conn.reply(live.rpcId, body);
    // Confirmed by `serverRequest/resolved` (or the turn ending).
  }

  private finishRequest(live: LiveRequest, state: "resolved" | "expired"): void {
    if (live.finishing && !live.deferred) return;
    const replay = live.deferred !== undefined;
    delete live.deferred;
    live.finishing = true;
    live.declineReceipt?.(true); // confirmed by the server resolving the request or ending its turn
    const identity = { thread: live.mapped.threadId, requestId: live.requestId };
    const event: TerminalInput = state === "expired" ? { type: "requestExpired", ...identity } : {
      type: "requestResolved", ...identity, by: live.answered ? "client" : "elsewhere",
      ...(!replay && live.answered ? { answer: live.answered } : {}),
    };
    this.emitTerminal(event, () => this.requests.delete(live.requestId), () => { live.deferred = state; });
  }

  /**
   * The skills Codex offers for a folder (`skills/list`, schema of codex-cli 0.170.0): the
   * enabled ones only. Remembers their paths so a later read of one is recognised.
   */
  private primeSkills(cwd: string | null): void {
    if (!cwd || this.skillDiscovery.has(cwd)) return;
    if (this.skillDiscovery.size >= 256) this.skillDiscovery.clear();
    this.skillDiscovery.add(cwd);
    void this.skills(cwd, { forceReload: false }).catch(() => this.skillDiscovery.delete(cwd));
  }

  async skills(cwd: string, opts: { forceReload: boolean }): Promise<SkillsListResult> {
    const conn = await this.ensure();
    const res = ((await conn.request("skills/list", { cwds: [cwd], forceReload: opts.forceReload })) ?? {}) as { data?: Array<{ skills?: Array<Record<string, unknown>>; errors?: Array<Record<string, unknown>> }> };
    const out: SkillsListResult = { skills: [], errors: [] };
    const seen = new Set<string>();
    for (const entry of res.data ?? []) {
      for (const s of entry.skills ?? []) {
        const name = typeof s.name === "string" ? s.name : null;
        const path = typeof s.path === "string" ? s.path : null;
        if (!name || !path || s.enabled === false || seen.has(path)) continue;
        seen.add(path);
        this.skillPaths.set(skillPathKey(path), name);
        const iface = (s.interface ?? {}) as Record<string, unknown>;
        const description = [iface.shortDescription, s.shortDescription, s.description].find((d) => typeof d === "string" && d.length > 0);
        out.skills.push({ name, description: typeof description === "string" ? description : "", path, scope: codexScope(s.scope) });
      }
      for (const e of entry.errors ?? []) out.errors?.push(`${typeof e.path === "string" ? e.path : "skill"}: ${typeof e.message === "string" ? e.message : "unreadable"}`);
    }
    out.skills.sort((a, b) => a.name.localeCompare(b.name));
    return out;
  }

  // ── Effective capabilities and control ──────────────────────────────────────────────────

  async effective(thread: NativeId): Promise<ThreadEffective> {
    const st = this.state(thread);
    if (!st.model) await this.readThreadMeta(thread).catch(() => null);
    const model = st.model ? this.models.find((m) => m.id === st.model) : this.models.find((m) => m.isDefault);
    const image = model?.capabilities?.find((c) => c.capability === "imageInput")?.support ?? "unknown";
    const efforts = model?.efforts ?? [];
    const base: Capability[] = [
      "threadList",
      "threadRead",
      "threadResume",
      "threadFork",
      "threadForkAtTurn",
      "threadRename",
      "threadArchive",
      "threadDelete",
      "threadTakeOver",
      "followExternal",
      "streamText",
      "streamReasoning",
      "interrupt",
      "steer",
      "compact",
      "approvals",
      "userQuestions",
      "userForms",
      "modelSwitch",
      "tokenUsage",
      "contextUsage",
      "modelList",
      "plan",
      "webSearch",
      "reasoningSummary",
      "modes",
      "threadMoveWorkingDirectory",
      "skills",
      "inlineSkills",
    ];
    if (this.sideChatAvailable) base.push("sideChat");
    if (this.planModeAvailable) base.push("planMode");
    if (efforts.length > 0) base.push("effortSwitch", "reasoning");
    if (image === "supported") base.push("imageInput");
    if (this.offersShellCommand()) base.push("userShellCommand");
    if (this.realtime) base.push("voiceCall", "voiceCallLanguage");
    return {
      capabilities: base,
      imageInput: image,
      imageFormats: [],
      efforts,
      modes: CODEX_MODES.map(modeInfo),
      applied: { model: st.model ?? model?.id ?? null, effort: st.effort ?? model?.defaultEffort ?? null, mode: st.mode },
    };
  }

  async control(thread: NativeId): Promise<ExternalControl> {
    const st = this.state(thread);
    try {
      await this.readThreadMeta(thread);
    } catch (e) {
      if (e instanceof CodexRpcError && /not loaded|no rollout|not found/i.test(e.message) && this.conn?.isOpen) {
        // Never materialised or gone from disk: nobody can be driving it.
        if (!st.ownTurn && !st.foreignTurn) return { external: false };
      }
      return { external: false, uncertain: true, holder: `Codex (${(e as Error).message})` };
    }
    const c = this.localControl(st);
    st.lastControl = JSON.stringify(c);
    return c;
  }

  // ── Fork and lifecycle ───────────────────────────────────────────────────────────────────

  async forkThread(thread: NativeId, opts: ForkOptions): Promise<NativeId> {
    const conn = await this.ensure();
    let lastTurnId = opts.atTurn ?? null;
    if (!lastTurnId) {
      // The MVP forks from the last completed turn, never through one in progress.
      const turns = (await conn.request("thread/turns/list", { threadId: thread, limit: 5, sortDirection: "desc" })) as Paged<Turn>;
      const running = (turns.data ?? []).some((t) => t.status === "inProgress");
      if (running) {
        const done = (turns.data ?? []).find((t) => t.status !== "inProgress");
        if (!done) throw new Error("the thread has no completed turn to fork from yet");
        lastTurnId = done.id;
      }
    }
    const mode = findMode(opts.mode);
    const { params: extras, bind } = await this.setupWithBind({ phase: "fork", thread, cwd: opts.cwd });
    const r = (await conn.request("thread/fork", {
      threadId: thread,
      excludeTurns: true,
      ...(lastTurnId ? { lastTurnId } : {}),
      ...(opts.model ? { model: opts.model } : {}),
      ...(opts.cwd ? { cwd: opts.cwd } : {}),
      ...(mode ? { approvalPolicy: mode.approvalPolicy, sandbox: mode.sandbox } : {}),
      ...extras,
    })) as { thread: Thread; model?: string; reasoningEffort?: string | null } & ReportedSettings;
    if (opts.beforeFirstPrompt) await this.runLaunchHook(conn, r.thread, opts.beforeFirstPrompt);
    await bind?.(r.thread.id);
    const st = this.state(r.thread.id);
    st.subscribed = true;
    st.status = r.thread.status ?? { type: "idle" };
    st.model = r.model ?? r.thread.model ?? null;
    st.effort = opts.effort ?? r.reasoningEffort ?? null;
    st.pendingEffort = opts.effort ?? null;
    // `null` is "Codex applied settings no preset describes": never the preset asked for,
    // whose never-ask mode would let HIRD approve what Codex itself asks about.
    { const reported = reportedMode(r); st.mode = reported !== undefined ? reported : mode?.id ?? null; }
    st.lastControl = JSON.stringify({ external: false });
    return r.thread.id;
  }

  async rename(thread: NativeId, title: string): Promise<void> {
    const conn = await this.ensure();
    await conn.request("thread/name/set", { threadId: thread, name: title });
  }

  async archive(thread: NativeId): Promise<void> {
    const conn = await this.ensure();
    await conn.request("thread/archive", { threadId: thread });
  }

  private async listRetentionThreads(conn: CodexConnection, archived: boolean, filter: Record<string, unknown>): Promise<Thread[]> {
    const threads: Thread[] = [];
    const cursors = new Set<string>();
    let cursor: string | null = null;
    do {
      const result: Paged<Thread> = await conn.request("thread/list", {
        archived, cursor, limit: 100, sourceKinds: THREAD_SOURCE_KINDS, ...filter,
      }) as Paged<Thread>;
      if (!Array.isArray(result.data)) throw new Error("Codex did not return its full list of conversations. Try again in a moment; nothing was changed.");
      threads.push(...result.data);
      cursor = result.nextCursor ?? null;
      if (threads.length > 10_000 || cursors.size >= 100 || (cursor && cursors.has(cursor))) {
        throw new Error("This conversation has too many related Codex conversations for HIRD to check at once. Nothing was changed.");
      }
      if (cursor) cursors.add(cursor);
    } while (cursor);
    return threads;
  }

  /** An active root Codex reads but does not list: accepted only when it has no messages. */
  private async readUnlistedArchiveRoot(conn: CodexConnection, root: NativeId): Promise<Thread> {
    const read = async (includeTurns: boolean) => (await conn.request("thread/read", { threadId: root, includeTurns }) as {
      thread?: Thread & { turns?: unknown[]; path?: string | null };
    }).thread;
    let thread: (Thread & { turns?: unknown[]; path?: string | null }) | undefined;
    try {
      thread = await read(true);
    } catch (error) {
      if (!(error instanceof CodexRpcError)) throw error;
      if (/missing source rollout|no rollout/i.test(error.message)) throw new NativeHistoryMissing(HISTORY_MISSING);
      if (/not found|not loaded/i.test(error.message)) throw new NativeHistoryMissing(CONVERSATION_UNKNOWN);
      // Codex 0.175.0 cannot list the turns of a conversation it has not saved yet (-32601,
      // "list_turns is not supported yet"); one without a saved file has no turns.
      if (error.code !== -32601) throw error;
      thread = await read(false);
      if (thread?.path && fs.existsSync(thread.path)) throw new Error(UNLISTED);
      if (thread) thread = { ...thread, turns: [] };
    }
    if (thread?.id !== root) throw new Error(LOOKUP_MISMATCH);
    if (thread.preview || !Array.isArray(thread.turns) || thread.turns.length) throw new Error(UNLISTED);
    return thread;
  }

  async inspectArchiveScope(root: NativeId, archive: boolean): Promise<NativeArchiveMember[]> {
    const conn = await this.ensure();
    const listed = (archived: boolean, filter: Record<string, unknown>) => this.listRetentionThreads(conn, archived, filter);
    const roots = await Promise.all([listed(false, { includedThreadIds: [root] }), listed(true, { includedThreadIds: [root] })]);
    if (roots.flat().length > 1 || roots.flat().some((thread) => thread.id !== root)) {
      throw new Error(LOOKUP_MISMATCH);
    }
    const rootArchived = roots[1].length !== 0;
    // Codex (verified on 0.175.0) leaves a conversation with no messages out of its active
    // listing, yet reads and archives it. Such a root cannot have spawned descendants; the
    // ancestry and attachment listings below still run and fail closed if a filter is ignored.
    const parent = roots.flat()[0] ?? await this.readUnlistedArchiveRoot(conn, root);
    if (parent.attachedToThreadId || parent.ephemeral) {
      throw new Error("This is a temporary Codex conversation, or one attached to another; Codex keeps it with the conversation it belongs to. Archive or delete that conversation instead.");
    }
    // Older servers can ignore unknown filters. The root is a known positive
    // match without the ancestry filter and must be excluded by it.
    const impossible = await Promise.all([
      listed(rootArchived, { ancestorThreadId: root, includedThreadIds: [root] }),
      listed(rootArchived, { attachedToThreadId: root, includedThreadIds: [root] }),
    ]);
    if (impossible.some((result) => result.length)) throw new Error("This version of Codex cannot report which conversations were started from this one, so HIRD cannot check what would be affected. Update Codex, then try again.");
    const descendants = await Promise.all([
      listed(false, { ancestorThreadId: root }),
      listed(true, { ancestorThreadId: root }),
    ]);
    const threads = new Map<string, { thread: Thread; archived: boolean }>([[root, { thread: parent, archived: rootArchived }]]);
    for (const [partition, items] of descendants.entries()) {
      for (const thread of items) {
        if (!thread.id || threads.has(thread.id) || !thread.parentThreadId || thread.attachedToThreadId || thread.ephemeral) {
          throw new Error("Codex gave an inconsistent list of the conversations started from this one. Try again; nothing was changed.");
        }
        threads.set(thread.id, { thread, archived: partition === 1 });
      }
    }
    const scopeRoots = new Map<string, string>();
    for (const { thread } of threads.values()) {
      const visited = new Set<string>();
      let current = thread;
      let scopeRoot = thread.id;
      while (current.id !== root) {
        const ancestor = current.parentThreadId && threads.get(current.parentThreadId);
        if (!ancestor || visited.has(current.id)) throw new Error("Codex gave an incomplete list of the conversations started from this one. Try again; nothing was changed.");
        visited.add(current.id);
        if (ancestor.archived !== archive) scopeRoot = ancestor.thread.id;
        current = ancestor.thread;
      }
      scopeRoots.set(thread.id, scopeRoot);
      const possibleAttachments = await Promise.all([
        listed(false, { attachedToThreadId: thread.id }),
        listed(true, { attachedToThreadId: thread.id }),
      ]);
      if (possibleAttachments.some((result) => result.length)) {
        throw new Error("Codex has other conversations attached to this one that HIRD cannot check. Nothing was changed.");
      }
    }
    const loaded = new Set<string>();
    const loadedCursors = new Set<string>();
    let cursor: string | null = null;
    do {
      const page: Paged<string> = await conn.request("thread/loaded/list", { cursor, limit: 100 }) as Paged<string>;
      if (!Array.isArray(page.data) || page.data.some((id) => typeof id !== "string")) {
        throw new Error("Codex did not say which conversations it has open. Try again in a moment; nothing was changed.");
      }
      for (const id of page.data) loaded.add(id);
      cursor = page.nextCursor ?? null;
      if (loadedCursors.size >= 100 || (cursor && loadedCursors.has(cursor))) {
        throw new Error("Codex did not finish listing the conversations it has open. Try again in a moment; nothing was changed.");
      }
      if (cursor) loadedCursors.add(cursor);
    } while (cursor);
    return [...threads.values()].map(({ thread, archived }) => ({
      info: { ...threadInfo(thread, archived), archived },
      scopeRoot: scopeRoots.get(thread.id)!,
      openReason: thread.status?.type === "active"
        ? "Codex reports an active turn or pending request."
        : loaded.has(thread.id) && this.threads.get(thread.id)?.foreignSeen
          ? "HIRD observed another Codex client using this conversation."
        : !["notLoaded", "idle"].includes(thread.status?.type ?? "") || (loaded.has(thread.id) && thread.status?.type === "notLoaded")
          ? "Codex could not verify that this conversation is idle."
          : null,
    }));
  }

  async inspectDeleteScope(root: NativeId): Promise<NativeDeleteMember[]> {
    const conn = await this.ensure();
    if (!this.init?.codexHome) throw new Error("Codex did not say where it keeps its conversations, so HIRD cannot check what Delete would remove. Try again later; nothing was changed.");
    const home = fs.realpathSync(this.init.codexHome);
    const members = await this.inspectArchiveScope(root, true);
    const result: NativeDeleteMember[] = [];
    for (const member of members) {
      const native = member.info.native;
      const { thread } = await conn.request("thread/read", { threadId: native, includeTurns: false }) as {
        thread: Thread & { path?: string | null };
      };
      if (thread?.id !== native || thread.parentThreadId !== member.info.parent
        && (thread.parentThreadId || member.info.parent)) {
        throw new Error("Codex reported a different conversation while HIRD checked what Delete would remove. Try again; nothing was changed.");
      }
      if (!thread.path || !fs.existsSync(thread.path)) throw new NativeHistoryMissing(NOT_SAVED);
      const relative = path.relative(home, thread.path);
      if (!/^(?:sessions|archived_sessions)[\\/]/.test(relative)) {
        throw new Error("The Codex rollout is outside the verified native store.");
      }
      const footprint = captureDeleteFootprint(home, [thread.path], path.join(home, relative.split(path.sep)[0]!));
      if (footprint.entries.length !== 1 || footprint.entries[0]?.identity?.kind !== "file") {
        throw new Error("Codex did not point to an ordinary saved file for this conversation, so HIRD cannot check what Delete would remove. Nothing was changed.");
      }
      // The Codex command can delete descendants with the root. The
      // coordinator must remove reviewed leaves first.
      result.push({ ...member, scopeRoot: native, footprint });
    }
    return result;
  }

  async observeDelete(member: NativeDeleteMember): Promise<NativeDeleteObservation> {
    const conn = await this.ensure();
    if (!member.footprint || !this.init?.codexHome || fs.realpathSync(this.init.codexHome) !== member.footprint.store) {
      throw new Error("The reviewed Codex store changed before read-back.");
    }
    const native = member.info.native;
    const filter = { includedThreadIds: [native],
      ...(member.info.parent ? { parentThreadId: member.info.parent } : {}) };
    const matches = (await Promise.all([false, true].map((archived) =>
      this.listRetentionThreads(conn, archived, filter)))).flat();
    if (matches.length > 1 || matches.some((thread) => thread.id !== native)) {
      throw new Error("Codex did not positively account for the deleted session in its index.");
    }
    if (matches[0] && (threadInfo(matches[0], false).createdAt !== member.info.createdAt
      || (matches[0].parentThreadId ?? null) !== (member.info.parent ?? null))) {
      throw new Error("A different Codex session or ancestry appeared during Delete read-back.");
    }
    if (!matches.length) {
      const descendants = (await Promise.all([false, true].map((archived) =>
        this.listRetentionThreads(conn, archived, { ancestorThreadId: native })))).flat();
      if (descendants.length) return { disposition: "partial", detail: "Codex still lists a native descendant." };
      // Codex leaves a conversation without messages out of its listing (0.175.0), so absence
      // from the listing is not removal: only a read that no longer finds it is.
      let unlisted: Thread | undefined;
      try {
        ({ thread: unlisted } = await conn.request("thread/read", { threadId: native, includeTurns: false }) as { thread: Thread });
      } catch (error) {
        if (!(error instanceof CodexRpcError) || error.code !== -32600 || error.message !== `thread not loaded: ${native}`) throw error;
      }
      if (unlisted) {
        if (unlisted.id !== native || unlisted.preview || threadInfo(unlisted, false).createdAt !== member.info.createdAt
          || (unlisted.parentThreadId ?? null) !== (member.info.parent ?? null)) {
          throw new Error("Codex still has a conversation with this id that differs from the one HIRD reviewed. HIRD kept its record.");
        }
        return classifyDelete(member.footprint, true);
      }
    }
    return classifyDelete(member.footprint, matches.length === 1);
  }

  async releaseArchiveViews(members: readonly NativeId[]): Promise<void> {
    const connection = await this.ensure();
    const requests = new Set([...this.requests.values()].map((request) => request.mapped.threadId));
    for (const native of members) {
      const state = this.threads.get(native);
      if (!state?.subscribed) continue;
      if (this.isActive(state.status) || state.ownTurn || state.foreignTurn || state.starting || state.compact || requests.has(native)) {
        throw new Error("Codex still has an active turn or pending request for a member of this family.");
      }
      const reply = await connection.request("thread/unsubscribe", { threadId: native }) as { status?: string };
      if (!["unsubscribed", "notSubscribed", "notLoaded"].includes(reply.status ?? "")) {
        throw new Error("Codex did not confirm releasing HIRD's native subscription.");
      }
      state.subscribed = false;
    }
  }

  deleteSpace(members: readonly NativeId[]) {
    return this.archiveSpace(members, true);
  }

  async archiveSpace(members: readonly NativeId[], deleting = false) {
    const connection = await this.ensure();
    const home = this.init?.codexHome;
    if (!home) throw new Error("Codex did not identify the archive store.");
    const { config } = await connection.request("config/read", { includeLayers: false }) as { config?: Record<string, unknown> };
    const configured = config?.sqlite_home;
    if (!config || (configured != null && (typeof configured !== "string" || !path.isAbsolute(configured)))) {
      throw new Error("Codex did not identify the native database volume.");
    }
    const sqliteHome = typeof configured === "string" ? configured : home;
    const database = sampleCodexArchiveSpace(sqliteHome, deleting);
    const rollouts = sampleArchiveSpace(home, 0);
    const volumes = database.device === rollouts.device ? [database] : [database, rollouts];
    for (const folder of ["sessions", "archived_sessions"]) {
      const location = path.join(home, folder);
      try {
        const metadata = fs.lstatSync(location);
        if (!metadata.isDirectory()) throw new Error("Codex did not expose an ordinary local rollout directory.");
        const volume = sampleArchiveSpace(location, 1024 * 1024);
        if (volume.device !== rollouts.device) {
          throw new Error("Codex rollout stores mounted on separate volumes are outside the measured archive envelope.");
        }
      } catch (error) {
        if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
      }
    }
    for (let i = 0; i < members.length; i += 16) {
      await Promise.all(members.slice(i, i + 16).map(async (native) => {
        const { thread } = await connection.request("thread/read", { threadId: native, includeTurns: false }) as {
          thread: Thread & { path?: string | null };
        };
        if (thread?.id !== native || !thread.path) throw new Error("Codex did not identify a reviewed rollout.");
        const file = fs.realpathSync(thread.path);
        const relative = path.relative(rollouts.directory, file);
        const metadata = fs.statSync(file);
        if (!/^(?:sessions|archived_sessions)[\\/]/.test(relative) || !metadata.isFile() || String(metadata.dev) !== rollouts.device) {
          throw new Error("A Codex rollout is on an unverified volume.");
        }
      }));
    }
    return volumes;
  }

  async unarchive(thread: NativeId): Promise<void> {
    const conn = await this.ensure();
    await conn.request("thread/unarchive", { threadId: thread });
  }

  async remove(thread: NativeId): Promise<void> {
    const conn = await this.ensure();
    await conn.request("thread/delete", { threadId: thread });
  }

  /**
   * Folder trust (D147), through the app-server's own configuration methods — never by editing
   * `config.toml`. Codex keeps it as `[projects."<folder>"] trust_level`. Read first
   * (`config/read` with its layers, for the user file's version); a folder Codex already has a
   * word on is left alone. The write is an `upsert` of `projects` with the folder as a key of
   * the value — a dotted `keyPath` would split a path at its dots — and carries the version
   * read, so a file changed in between is refused (`configVersionConflict`), not overwritten.
   * Verified on codex-cli 0.170.0.
   */
  async trustFolder(folder: string, opts: { timeoutMs: number }): Promise<FolderTrustOutcome> {
    let conn: CodexConnection;
    try {
      conn = await this.ensure();
    } catch (e) {
      return { outcome: "failed", reason: `Codex could not be reached (${(e as Error).message})` };
    }
    let read: { config?: { projects?: Record<string, { trust_level?: unknown } | null> | null }; layers?: Array<{ name?: { type?: string }; version?: string }> | null };
    try {
      read = ((await conn.request("config/read", { includeLayers: true }, opts.timeoutMs)) ?? {}) as typeof read;
    } catch (e) {
      return { outcome: "failed", reason: `Codex did not give its configuration (${(e as Error).message})` };
    }
    const level = read.config?.projects?.[folder]?.trust_level;
    if (level === "trusted") return { outcome: "trusted" };
    if (typeof level === "string") return { outcome: "declined", level };
    const version = read.layers?.find((l) => l?.name?.type === "user")?.version;
    try {
      await conn.request(
        "config/value/write",
        { keyPath: "projects", value: { [folder]: { trust_level: "trusted" } }, mergeStrategy: "upsert", ...(typeof version === "string" ? { expectedVersion: version } : {}) },
        opts.timeoutMs,
      );
      return { outcome: "marked" };
    } catch (e) {
      const err = e as CodexRpcError;
      // An error reply is a refusal; no reply (timeout, a dropped connection) is not knowing.
      const refused = err instanceof CodexRpcError && err.code !== undefined;
      const code = (err.data as { config_write_error_code?: unknown } | undefined)?.config_write_error_code;
      const reason = code === "configVersionConflict" ? "its configuration changed while HIRD was writing" : err.message;
      return refused ? { outcome: "failed", reason } : { outcome: "failed", reason, uncertain: true };
    }
  }

  async recoverCommands(owners: { thread: NativeId }[]): Promise<void> {
    const threads = owners.map(owner => owner.thread);
    this.commands.remember(threads);
    await this.ensure();
    await this.commands.recover(threads);
  }

  async commandLogs(native: NativeId, id: string) {
    return this.commands.logs(native, id);
  }

  async stopCommand(native: NativeId, id: string): Promise<boolean> {
    try {
      return await this.commands.stop(native, id);
    } catch (error) {
      if (error instanceof CodexRpcError && error.code === undefined) {
        throw new RpcError("outcome_unknown", "Codex did not confirm whether the command stopped.");
      }
      throw error;
    }
  }

  async dispose(): Promise<void> {
    this.inputStop.abort();
    this.commands.disconnect();
    this.disposed = true;
    if (this.reconnectTimer) clearTimeout(this.reconnectTimer);
    this.reconnectTimer = null;
    // Closing our connection unsubscribes us; it never stops the Codex daemon.
    this.conn?.close();
    this.conn = null;
    await Promise.all([...this.threads.values()].map((st) => this.flushHeld(st)));
    await this.drainTerminalInput();
    for (const { event, bytes } of this.terminalInput.splice(0)) {
      event.persisted?.(new Error("Codex native history is still incomplete"));
      this.persistence.releaseReadAhead(bytes, true);
    }
    if ([...this.requests.values()].some((live) => live.deferred)) {
      await this.persistence.waitForInput();
      for (const live of this.requests.values()) if (live.deferred) this.finishRequest(live, live.deferred);
      await this.drainTerminalInput();
    }
    while (this.terminalWrites.size) await Promise.all(this.terminalWrites);
    if (this.ingressSource) this.closeIngress(this.ingressSource, !this.inputInterrupted);
    this.ingressSource = undefined;
    while (this.ingressClosings.size) await Promise.all(this.ingressClosings);
    if ([...this.threads.values()].some((st) => st.historyPending) || [...this.requests.values()].some((live) => live.deferred)) {
      this.backgroundSaveFailed ??= new Error("Codex provider observations still need native reconciliation");
    }
    if (this.backgroundSaveFailed !== undefined) throw this.backgroundSaveFailed;
  }

  // ── Notifications ────────────────────────────────────────────────────────────────────────

  /**
   * A parent's collab tool call (`spawn_agent`, `wait`, `close_agent`, …) names sub-agents
   * and their last known state (D151): each one named is (re)reported, a spawned one as soon
   * as the call starts.
   */
  private onCollab(item: Record<string, unknown>): void {
    const receivers = Array.isArray(item.receiverThreadIds) ? (item.receiverThreadIds as unknown[]).filter((x): x is string => typeof x === "string") : [];
    const states = (item.agentsStates && typeof item.agentsStates === "object" ? item.agentsStates : {}) as Record<string, { status?: unknown } | undefined>;
    for (const id of receivers) {
      const s = collabStatus(states[id]?.status);
      if (s) this.subagentStatus.set(id, s);
      this.subagentIds.add(id);
      this.refreshSubagent(id);
    }
  }

  /** Re-reads a sub-agent's thread and reports it with its current status. */
  private refreshSubagent(id: NativeId): void {
    if (this.threadLookups.has(id)) return;
    void this.lookupThread(id).then((info) => {
      if (info?.parent) this.emit({ type: "threadChanged", info });
    });
  }

  private onNotification(method: string, raw: unknown, takeCredit?: () => (() => void) | undefined): void {
    try {
      this.handleNotification(method, raw, takeCredit);
    } catch (e) {
      this.ctx.log(`Codex notification ${method} could not be handled: ${(e as Error).message}`);
    }
  }

  private handleNotification(method: string, raw: unknown, takeCredit?: () => (() => void) | undefined): void {
    const p = (raw && typeof raw === "object" ? raw : {}) as Record<string, unknown>;
    const thread = p.thread as Thread | undefined;
    if (thread?.id && this.isExplanationThread(thread)) {
      this.rememberExplanationThread(thread.id);
      return;
    }
    if (typeof p.threadId === "string" && (this.liveSideChats.has(p.threadId) || this.explanationThreads.has(p.threadId))) return;
    switch (method) {
      case "skills/changed":
        this.skillDiscovery.clear();
        this.skillPaths.clear();
        return;
      case "thread/started": {
        const t = p.thread as Thread | undefined;
        if (!t?.id) return;
        const st = this.state(t.id);
        if (t.status && !st.status) st.status = t.status;
        const info = threadInfo(t, false, this.subagentStatus.get(t.id) ?? null);
        if (info.parent) this.subagentIds.add(t.id);
        this.emit({ type: "threadChanged", info });
        return;
      }
      case "thread/settings/updated": {
        if (typeof p.threadId !== "string") return;
        const settings = p.threadSettings as { model?: string; effort?: string | null; collaborationMode?: { mode?: unknown } } | undefined;
        const mode = settings?.collaborationMode?.mode;
        const st = this.state(p.threadId);
        if (typeof mode === "string") st.collaborationMode = mode;
        if (typeof settings?.model === "string") st.model = settings.model;
        if (settings?.effort !== undefined) st.effort = settings.effort;
        return;
      }
      case "thread/status/changed": {
        const id = p.threadId as string | undefined;
        if (!id) return;
        const st = this.state(id);
        st.status = (p.status as ThreadStatus) ?? null;
        // A sub-agent's status is its state in HIRD (D151): running while active.
        if (this.subagentIds.has(id)) {
          this.subagentStatus.set(id, subagentStatusOf(st.status));
          this.refreshSubagent(id);
        } else this.emit({ type: "threadObserved", thread: id });
        if (st.status?.type === "notLoaded") {
          st.foreignSeen = false;
          st.subscribed = false;
          st.reattachDone?.();
        }
        if (!this.isActive(st.status) && st.foreignTurn && !st.subscribed) st.foreignTurn = null;
        this.publishControl(st);
        return;
      }
      case "thread/closed": {
        const id = p.threadId as string | undefined;
        if (!id) return;
        const st = this.state(id);
        st.status = { type: "notLoaded" };
        st.subscribed = false;
        st.foreignSeen = false;
        st.reattachDone?.();
        this.publishControl(st);
        return;
      }
      case "thread/name/updated":
      case "thread/archived":
      case "thread/unarchived": {
        const id = p.threadId as string | undefined;
        if (!id) return;
        const archived = method === "thread/archived";
        void this.readThreadMeta(id)
          .then((t) => this.emit({ type: "threadChanged", info: threadInfo(t, method === "thread/name/updated" ? false : archived) }))
          .catch(() => {});
        return;
      }
      case "thread/deleted": {
        const id = p.threadId as string | undefined;
        if (!id) return;
        this.threads.delete(id);
        this.emit({ type: "threadRemoved", thread: id });
        return;
      }
      case "serverRequest/resolved": {
        const rid = p.requestId as number | string | undefined;
        for (const live of this.requests.values()) {
          if (live.gen === this.gen && live.rpcId === rid && live.mapped.threadId === p.threadId) {
            this.finishRequest(live, "resolved");
            return;
          }
        }
        return;
      }
      case "account/rateLimits/updated":
        this.limits.applyUpdate(p as { rateLimits?: CodexRateLimitSnapshot | null });
        return;
      case "account/updated": {
        // Sign-in changed since the last probe: hirdd re-probes.
        const mode = typeof p.authMode === "string" ? p.authMode.toLowerCase() : null;
        if (this.authMode !== undefined && mode !== this.authMode) {
          this.authMode = mode;
          this.emit({ type: "descriptorChanged" });
        }
        return;
      }
      default: {
        const id = typeof p.threadId === "string" ? p.threadId : null;
        if (!id) return; // account, MCP, fs, … notifications: not about a thread
        const st = this.state(id);
        if (st.starting || st.flushing) {
          const inherited = takeCredit?.();
          if (inherited) {
            st.held.push({ method, params: p, release: inherited });
            return;
          }
          const bytes = incomingBytes(p);
          if (this.persistence.reserveReadAhead(bytes)) st.held.push({ method, params: p, release: () => this.persistence.releaseReadAhead(bytes) });
          else { st.historyPending = true; this.recoverInputOnReconnect(); }
          return;
        }
        this.onThreadNotification(st, method, p);
      }
    }
  }

  /** `thread/shellCommand` exists from codex-cli 0.170.0 (verified on 0.170.0 and 0.172.0). */
  private offersShellCommand(): boolean {
    return supportsPeerInput(serverVersion(this.init?.userAgent), [0, 170, 0]);
  }

  private turnOf(st: ThreadState, p: Record<string, unknown>): TurnId {
    return (typeof p.turnId === "string" && p.turnId) || st.ownTurn || st.foreignTurn || "";
  }

  private observedTurn(st: ThreadState, turn: Turn, origin: TurnOrigin): void {
    st.usageAtStart = st.lastUsage;
    st.plan = null;
    if (origin !== "external") {
      st.ownTurn = turn.id;
      st.ownOrigin = origin;
      st.ownRoots.add(turn.id);
      try {
        this.markOwned(st.native, turn.id);
        this.saveInNotification();
      } catch (error) {
        this.backgroundSaveFailed = error;
        this.ctx.log(`could not record Codex turn ownership: ${error}`);
      }
    } else {
      st.foreignTurn = turn.id;
      st.lastForeignTurn = turn.id;
      st.foreignSeen = true;
    }
    this.emit({ type: "turnStarted", thread: st.native, turnId: turn.id, origin, at: new Date().toISOString() });
    this.publishControl(st);
  }

  /**
   * Codex started `turn` by itself to continue a chain of work HIRD started: its daemon
   * restarted mid-turn and resumed the interrupted work (`daemon_recovery`, codex-cli 0.177).
   * `Turn.rootTurnId` names the chain's first turn; it is positive evidence that no other
   * client is involved, so the thread stays HIRD's (P111, D72).
   */
  private continuesOwnWork(st: ThreadState, turn: Turn): boolean {
    const root = (turn as { rootTurnId?: string | null }).rootTurnId;
    if (typeof root !== "string" || !root || root === turn.id) return false;
    return st.ownRoots.has(root) || this.persisted.ownTurns[st.native] === root;
  }

  private adoptContinuation(st: ThreadState, turn: Turn, listed = false): void {
    const ended = st.pendingContinuationEnd?.id === turn.id ? st.pendingContinuationEnd : undefined;
    const recover = listed || (st.pendingContinuation?.id === turn.id && st.pendingContinuationListed === true);
    delete st.pendingContinuation;
    delete st.pendingContinuationEnd;
    delete st.pendingContinuationListed;
    st.turnsSeen.add(turn.id);
    const root = (turn as { rootTurnId?: string | null }).rootTurnId;
    this.ctx.log(`Codex continued turn ${root} as ${turn.id} after its daemon restarted; HIRD keeps the thread`);
    this.observedTurn(st, turn, st.ownOrigin === "external" ? "user" : st.ownOrigin);
    if (!this.meshAttached) {
      if (recover) this.recoverContinuationItems(st, turn.id);
      else if (ended) this.finishTurn(st, ended, "own");
      return;
    }
    // The continuation runs on the configuration Codex saved, without HIRD's per-thread MCP
    // servers. Say so in the transcript; the mesh tells the worker's parent (P442).
    st.meshToolsLost = turn.id;
    (this.persisted.toolsLost ??= {})[st.native] = turn.id;
    this.saveInNotification();
    const item: Item = { id: `${MESH_TOOLS_LOST_NOTICE}${turn.id}`, turnId: turn.id, status: "completed", kind: "notice", noticeKind: "warning",
      text: "Codex restarted and continued this turn without HIRD's tools: until it ends, this agent cannot send messages, wait for or spawn agents. HIRD attaches them again when this turn ends." };
    this.emit({ type: "itemStarted", thread: st.native, item });
    this.emit({ type: "itemCompleted", thread: st.native, item });
    if (recover) this.recoverContinuationItems(st, turn.id);
    else if (ended) this.finishTurn(st, ended, "own");
  }

  /**
   * The continuations Codex ran after the interrupted own turn `interrupted` before HIRD rejoined,
   * found in its list: each is adopted in order, with its history (and ending) journaled.
   */
  private async adoptChain(conn: CodexConnection, st: ThreadState, interrupted: TurnId): Promise<void> {
    const data = await this.turnsDownTo(conn, st.native, interrupted);
    const at = data.findIndex((t) => t.id === interrupted);
    if (at <= 0 || st.foreignTurn || st.pendingContinuation) return;
    const root = (data[at] as { rootTurnId?: string | null }).rootTurnId;
    st.ownRoots.add(interrupted);
    if (root) st.ownRoots.add(root);
    const chain = data.slice(0, at).filter((t) => !st.turnsSeen.has(t.id) && this.continuesOwnWork(st, t)).reverse();
    if (!chain.length) return;
    st.pendingChain = chain;
    if (!st.ownTurn) this.adoptNextInChain(st);
  }

  /**
   * The thread's turns, newest first, paged down to `anchor` (included). Without the anchor in
   * Codex's history it is the whole list; a history too long to page through is an error, so the
   * caller keeps what it owns and tries again.
   */
  private async turnsDownTo(conn: CodexConnection, native: NativeId, anchor: TurnId): Promise<Turn[]> {
    const turns: Turn[] = [];
    let cursor: string | null = null;
    for (let pages = 0; pages < 20; pages++) {
      const page = (await conn.request("thread/turns/list", { threadId: native, limit: 20, sortDirection: "desc", itemsView: "notLoaded", ...(cursor ? { cursor } : {}) }, 4000)) as Paged<Turn>;
      turns.push(...(page.data ?? []));
      if (turns.some((t) => t.id === anchor) || !page.nextCursor || page.nextCursor === cursor) return turns;
      cursor = page.nextCursor;
    }
    throw new Error("the Codex history is too long to find the interrupted turn");
  }

  private adoptNextInChain(st: ThreadState): void {
    const turn = st.pendingChain?.shift();
    if (!turn) return;
    if (turn.status !== "inProgress") st.pendingContinuationEnd = turn;
    this.adoptContinuation(st, turn, true);
  }

  /** A continuation found already running may have produced items HIRD has not journaled. */
  private recoverContinuationItems(st: ThreadState, turnId: TurnId): void {
    const conn = this.conn;
    if (!conn?.isOpen) return;
    st.historyPending = true;
    void this.recoverTurnHistory(conn, st, turnId).then((ok) => {
      if (ok) return;
      this.resubscribe.add(st.native);
      this.scheduleReconnect();
    }, (error: unknown) => {
      this.ctx.log(`could not read the Codex continuation's history: ${(error as Error).message}`);
      this.resubscribe.add(st.native);
      this.scheduleReconnect();
    });
  }

  /** The thread's running turn, as Codex lists it. */
  private async latestTurn(conn: CodexConnection, st: ThreadState): Promise<Turn | null> {
    const page = (await conn.request("thread/turns/list", { threadId: st.native, limit: 1, sortDirection: "desc", itemsView: "notLoaded" }, 4000)) as Paged<Turn>;
    const turn = page.data?.[0];
    return turn?.id && turn.status === "inProgress" ? turn : null;
  }

  /** After a resume finds the thread running a turn HIRD has not seen start. */
  private async adoptRunningContinuation(conn: CodexConnection, st: ThreadState): Promise<boolean> {
    if (st.foreignTurn || !this.isActive(st.status)) return false;
    // An own turn still running, not one whose ending is being journaled, is the running turn.
    if (st.ownTurn && !st.finishing.has(st.ownTurn)) return false;
    const turn = st.pendingContinuation ?? await this.latestTurn(conn, st);
    if (!turn || st.foreignTurn || st.turnsSeen.has(turn.id) || turn.id === st.ownTurn) return false;
    if (st.pendingChain?.some((t) => t.id === turn.id)) return false;
    if (!this.continuesOwnWork(st, turn)) return false;
    // Adopted once the interrupted own turn's ending is journaled (`finishTurn`).
    if (st.ownTurn) {
      st.pendingContinuation = turn;
      st.pendingContinuationListed = true;
    } else this.adoptContinuation(st, turn, true);
    return true;
  }

  /**
   * The continuation that ran without the HIRD tools has ended: unsubscribe so Codex unloads
   * the thread, because a resume of a loaded thread rejoins it without applying new config.
   * The next resume waits for the unload (Codex unloads about 60 s after the last subscriber leaves; at most 90 s) and attaches the tools again.
   */
  private releaseForReattach(st: ThreadState): void {
    delete st.meshToolsLost;
    // The saved marker stays until Codex has unloaded the thread (or HIRD gave up waiting), so a
    // hirdd restart during the wait still releases it again.
    const forget = () => {
      if (this.persisted.toolsLost?.[st.native] === undefined) return;
      delete this.persisted.toolsLost[st.native];
      this.saveInNotification();
    };
    const conn = this.conn;
    if (!st.subscribed || !conn?.isOpen) return;
    st.subscribed = false;
    let done!: () => void;
    const unloaded = new Promise<void>((resolve) => { done = resolve; });
    const finish = (unloadedOrGaveUp = true) => {
      clearTimeout(timer);
      // A refused unsubscribe leaves the obligation saved: the next resume releases it again.
      if (unloadedOrGaveUp) forget();
      if (st.reattach === unloaded) { delete st.reattach; delete st.reattachDone; }
      done();
    };
    const timer = setTimeout(() => {
      this.ctx.log(`Codex did not unload thread ${st.native} within 90 seconds; HIRD resumes it anyway, and its tools may still be missing`);
      finish();
    }, REATTACH_UNLOAD_MS);
    timer.unref?.();
    st.reattach = unloaded;
    st.reattachDone = finish;
    void conn.request("thread/unsubscribe", { threadId: st.native }).then((r) => {
      const status = (r as { status?: string } | null)?.status;
      if (status === "notLoaded" || status === "notSubscribed") finish();
    }, (error: unknown) => {
      this.ctx.log(`Codex refused to release thread ${st.native} for its HIRD tools: ${(error as Error).message}; HIRD tries again at its next resume`);
      finish(false);
    });
  }

  private onThreadNotification(st: ThreadState, method: string, p: Record<string, unknown>): void {
    const native = st.native;
    const compact = st.compact;
    const candidate = compact?.candidate;
    if (candidate && compact) {
      // The RPC returns no turn id. A racing external turn must not be claimed as ours.
      // Native manual compaction opens with a compaction item; a user prompt belongs elsewhere.
      const item = method === "item/started" || method === "item/completed" ? p.item as ThreadItem | undefined : undefined;
      const end = method === "turn/completed" ? p.turn as Turn | undefined : undefined;
      if ((item && p.turnId === candidate.id) || end?.id === candidate.id || (method === "thread/compacted" && p.turnId === candidate.id)) {
        delete compact.candidate;
        if (item && item.type !== "contextCompaction") {
          this.observedTurn(st, candidate, "external");
          compact.finish(new ThreadInUseError("another Codex client started a turn before compaction"));
        } else {
          this.observedTurn(st, candidate, "user");
        }
      }
    }
    switch (method) {
      case "turn/started": {
        const turn = p.turn as Turn | undefined;
        if (!turn?.id) return;
        st.turnsSeen.add(turn.id);
        if (turn.id === st.ownTurn) return; // announced when turn/start returned
        if (st.compact && !st.compact.candidate && !st.ownTurn && !st.foreignTurn) {
          st.compact.candidate = turn;
        } else if (st.call && !st.ownTurn) {
          // The voice call handed work to the thread: the user's own turn (docs/plan/voice-call.md).
          this.observedTurn(st, turn, "user");
        } else if (this.continuesOwnWork(st, turn)) {
          // The interrupted own turn's ending is journaled first (`afterReconnect`).
          if (st.ownTurn && st.ownTurn !== turn.id) st.pendingContinuation = turn;
          else this.adoptContinuation(st, turn);
        } else {
          this.observedTurn(st, turn, "external");
        }
        return;
      }
      case "turn/completed": {
        const turn = p.turn as Turn | undefined;
        if (!turn?.id) return;
        this.commands.turnCompleted(native, turn.id);
        // A continuation that ends before it is adopted ends right after its adoption.
        if (st.pendingContinuation?.id === turn.id && turn.id !== st.ownTurn) {
          st.pendingContinuationEnd = turn;
          return;
        }
        const whose = turn.id === st.ownTurn ? "own" : turn.id === st.foreignTurn ? "foreign" : null;
        if (!whose) return;
        if (whose === "own" && this.answerShellCommand(st, turn)) return;
        this.finishTurn(st, turn, whose);
        return;
      }
      case "item/started":
      case "item/completed": {
        const item = p.item as ThreadItem | undefined;
        if (!item?.id || isHirdPeerOutput(item)) return;
        const turnId = this.turnOf(st, p);
        if (item.type === "plan") {
          if (method === "item/completed" && typeof item.text === "string" && item.text.trim()) {
            this.emit({ type: "planProposed", thread: native, turnId, nativeId: item.id, markdown: item.text });
          }
          return;
        }
        if (admitsPrompt(item)) this.admitPrompt(st, turnId);
        if (item.type === "userMessage" && this.isOwnInput(st, item, turnId, method === "item/completed")) return;
        if (item.type === "commandExecution") {
          const output = typeof item.aggregatedOutput === "string" ? item.aggregatedOutput : undefined;
          this.commands.item(native, item.id, turnId, method === "item/started", output);
        }
        const mapped = mapItem(item, turnId, method === "item/started" ? "inProgress" : "completed", this.skillPaths, this.ctx.storeToolImage, st.cwd);
        // The native client supplied an input ID and is not this adapter (isOwnInput above).
        // Session origin or user-role content alone also occurs on generated prompts.
        if (mapped.kind === "userMessage" && typeof item.clientId === "string" && item.clientId
          && (st.foreignTurn === turnId || st.lastForeignTurn === turnId) && !this.subagentIds.has(native)) {
          mapped.sentFrom = { type: "outsideHird" };
        }
        if (st.compact && item.type === "contextCompaction") {
          // The composer already shows progress. Wait for the native turn outcome before
          // journaling success, as a completed item may arrive during a failed turn.
          if (method === "item/started") return;
          st.compact.item = mapped;
          if (st.ownTurn) return;
          // Older notification sequences may lack the native turn events.
          st.compact.finish(null);
        }
        this.emit({ type: method === "item/started" ? "itemStarted" : "itemCompleted", thread: native, item: mapped });
        if (item.type === "collabAgentToolCall") this.onCollab(item as unknown as Record<string, unknown>);
        return;
      }
      case "thread/compacted": {
        // Older Codex sends this after compaction. Modern Codex sends the item above.
        if (st.compact && !st.compact.item) {
          st.compact.legacy = this.turnOf(st, p);
          if (!st.ownTurn) {
            st.compact.item = this.legacyCompactionNotice(st.compact.legacy);
            this.emit({ type: "itemCompleted", thread: native, item: st.compact.item });
            st.compact.finish(null);
          }
        }
        return;
      }
      case "item/agentMessage/delta":
        if (typeof p.delta === "string" && p.delta) this.admitPrompt(st, this.turnOf(st, p));
        return this.delta(st, p, "text");
      case "item/reasoning/textDelta":
      case "item/reasoning/summaryTextDelta":
        if (typeof p.delta === "string" && p.delta) this.admitPrompt(st, this.turnOf(st, p));
        return this.delta(st, p, "reasoning");
      case "item/reasoning/summaryPartAdded":
        if (typeof p.summaryIndex === "number" && p.summaryIndex > 0 && typeof p.itemId === "string") {
          this.emit({ type: "itemDelta", thread: native, itemId: p.itemId, field: "reasoning", delta: "\n\n" });
        }
        return;
      case "item/commandExecution/outputDelta":
        if (typeof p.itemId === "string" && typeof p.delta === "string") this.commands.delta(native, p.itemId, p.delta);
        return this.delta(st, p, "output");
      case "item/fileChange/outputDelta":
        return this.delta(st, p, "output");
      case "turn/plan/updated": {
        const turnId = this.turnOf(st, p);
        const steps = (Array.isArray(p.plan) ? p.plan : []).map((s) => {
          const o = (s ?? {}) as Record<string, unknown>;
          return { text: String(o.step ?? ""), state: planState(o.status) };
        });
        const item: Item = { id: `plan:${turnId}`, turnId, status: "inProgress", kind: "plan", steps, explanation: typeof p.explanation === "string" ? p.explanation : null };
        this.emit({ type: st.plan ? "itemUpdated" : "itemStarted", thread: native, item });
        st.plan = item;
        return;
      }
      case "thread/tokenUsage/updated": {
        const usage = p.tokenUsage as ThreadTokenUsage | undefined;
        if (!usage) return;
        const turnId = typeof p.turnId === "string" ? p.turnId : "";
        if (turnId && (usage.last?.totalTokens ?? 0) > 0) this.admitPrompt(st, turnId);
        st.lastUsage = usage;
        this.emit({
          type: "usageUpdated",
          thread: native,
          tokens: tokenUsage(usage.total),
          context: { used: usage.last?.totalTokens ?? null, window: usage.modelContextWindow ?? null },
        });
        return;
      }
      case "model/rerouted": {
        const to = typeof p.toModel === "string" ? p.toModel : null;
        this.notice(st, p, "modelRerouted", `Codex switched this turn from ${String(p.fromModel ?? "the requested model")} to ${String(to ?? "another model")}.`, { reason: p.reason ?? null });
        if (to) {
          st.model = to;
          this.emit({ type: "settingsChanged", thread: native, applied: { model: to, effort: st.effort } });
        }
        return;
      }
      case "hook/completed":
        this.onHookCompleted(st, p);
        return;
      case "error": {
        const err = (p.error ?? {}) as Record<string, unknown>;
        const retry = p.willRetry === true;
        if (!retry && isUsageLimit(err) && typeof p.turnId === "string") st.limitedTurn = p.turnId;
        this.notice(st, p, retry ? "warning" : "error", String(err.message ?? "Codex reported an error"), { willRetry: retry, details: err.additionalDetails ?? null });
        return;
      }
      case "warning":
      case "guardianWarning":
      case "configWarning":
        if (typeof p.message === "string") this.notice(st, p, "warning", p.message, null);
        return;
      default:
        return; // diffs, moderation, goals, realtime, … : nothing the item model needs
    }
  }

  private clientInputId(conn: CodexConnection, native: NativeId): string {
    const store = this.connectionStore(conn);
    if (!store) throw new Error("Codex did not identify its thread store");
    if (!this.persisted.inputOrigin) {
      this.persisted.inputOrigin = randomId("", 16);
      try { this.save(); }
      catch (error) { delete this.persisted.inputOrigin; throw error; }
    }
    const nonce = randomId("", 12);
    return `hird-v1-${nonce}.${this.inputTag(store, native, nonce)}`;
  }

  private inputTag(store: string, native: NativeId, nonce: string): string {
    return createHmac("sha256", this.persisted.inputOrigin!)
      .update(JSON.stringify([store, native, nonce])).digest("hex").slice(0, 32);
  }

  private isMarkedOwnInput(st: ThreadState, clientId: string): boolean {
    if (st.sentClientIds.has(clientId)) return true;
    const match = /^hird-v1-([\w-]{16})\.([0-9a-f]{32})$/.exec(clientId);
    const store = this.init?.codexHome && storeKey(this.init.codexHome);
    return !!(match && store && this.persisted.inputOrigin && this.inputTag(store, st.native, match[1]!) === match[2]);
  }

  private externalHistoryInput(st: ThreadState, item: ThreadItem, turnId: TurnId): boolean {
    if (typeof item.clientId === "string" && this.isMarkedOwnInput(st, item.clientId)) return false;
    if (turnId !== st.ownTurn) return true;
    // An old owned-turn record might echo no ID or an indistinguishable legacy HIRD ID.
    // Preserve only positively identifiable external input when replaying such a turn.
    return typeof item.clientId === "string" && !/^hird-[\w-]{16}$/.test(item.clientId);
  }

  private isOwnInput(st: ThreadState, item: ThreadItem, turnId: TurnId, completed: boolean): boolean {
    const clientId = typeof item.clientId === "string" ? item.clientId : null;
    if (clientId) return st.sentClientIds.has(clientId);
    if (turnId !== st.ownTurn || st.ownInputsPending <= 0) return false;
    if (completed) st.ownInputsPending -= 1;
    return true;
  }

  private delta(st: ThreadState, p: Record<string, unknown>, field: "text" | "reasoning" | "output"): void {
    if (typeof p.itemId !== "string" || typeof p.delta !== "string" || p.delta.length === 0) return;
    this.emit({ type: "itemDelta", thread: st.native, itemId: p.itemId, field, delta: p.delta });
  }

  private notice(st: ThreadState, p: Record<string, unknown>, noticeKind: "error" | "warning" | "modelRerouted", text: string, details: unknown): void {
    const turnId = this.turnOf(st, p);
    // Codex gives these notifications no item ID. Allocate it once, before ingress records
    // the item, so replay reuses it and a later notice after a restart has a different ID.
    const item: Item = { id: randomId("notice:", 16), turnId, status: "completed", kind: "notice", noticeKind, text, ...(details ? { details } : {}) };
    this.emit({ type: "itemStarted", thread: st.native, item });
    this.emit({ type: "itemCompleted", thread: st.native, item });
  }

  private admitPrompt(st: ThreadState, turnId: TurnId): void {
    st.promptAccepted = turnId;
    if (st.promptBlock?.turnId === turnId) delete st.promptBlock;
  }

  private onHookCompleted(st: ThreadState, p: Record<string, unknown>): void {
    const run = p.run as HookRunSummary | undefined;
    if (typeof run?.eventName !== "string" || !run.eventName) return;
    const blocked = run.status === "blocked" || run.status === "stopped";
    const failed = run.status === "failed";
    const entries = (Array.isArray(run.entries) ? run.entries : []).flatMap((entry) =>
      typeof entry?.text === "string" && entry.text.trim() ? [{ kind: entry.kind, text: entry.text.trim() }] : []);
    // A continued failure can be a warning entry even when the hook's status is completed.
    const diagnostics = entries.filter(({ kind }) => kind === "warning" || kind === "error" || kind === "feedback" || kind === "stop");
    if (!blocked && !failed && !diagnostics.some(({ kind }) => kind === "warning" || kind === "error")) return;

    const turnId = this.turnOf(st, p);
    const label = run.eventName[0]!.toUpperCase() + run.eventName.slice(1);
    const promptBlocked = blocked && run.eventName === "userPromptSubmit";
    const title = promptBlocked ? `${label} hook blocked the prompt` : `${label} hook ${blocked ? "blocked" : failed ? "failed" : "warning"}`;
    const reason = diagnostics.map(({ text }) => text).join("\n") || run.statusMessage?.trim() || "";
    const steering = st.steerAdmission;
    const steered = steering?.turnId === turnId && (steering.accepted || steering.pending > 0);
    const unadmittedBlock = promptBlocked && !!turnId && st.promptAccepted !== turnId;
    // A steer reply acknowledges queuing only. It can label a diagnostic as a steer,
    // but all submitted prompts can still be blocked before the model sees any input.
    if (unadmittedBlock) st.promptBlock = { turnId, reason: reason || title };
    const initialPromptBlocked = unadmittedBlock && !steered && !st.historyPending;
    const body = reason && (!blocked && typeof run.sourcePath === "string")
      ? `${reason}\n\nHook configuration: ${run.sourcePath}`
      : reason;

    const grouped = run.status === "blocked" && run.eventName === "stop" && !!turnId && typeof run.id === "string";
    const id = grouped ? hookGroupId(turnId, run.id!, body) : randomId("notice:hook:", 16);
    const item: Item = { id, turnId, status: "completed", kind: "notice", noticeKind: initialPromptBlocked ? "error" : "warning",
      text: title, ...(body ? { body } : {}), details: { hookEvent: label, ...(grouped ? { hookCount: 1 } : {}) } };
    this.emit({ type: "itemCompleted", thread: st.native, item });
  }

  private legacyCompactionNotice(turnId: string): Item {
    return { id: `compact:${turnId}`, turnId, status: "completed", kind: "notice", noticeKind: "compaction", text: "Context compacted" };
  }

  private finishTurn(st: ThreadState, turn: Turn, whose: "own" | "foreign"): void {
    const native = st.native;
    const turnId = turn.id;
    if (st.finishing.has(turnId)) return;
    st.nativeEnded = turnId;
    if (st.recoveredWhileActive === turnId) st.historyPending = true;
    if (turn.items?.some(admitsPrompt)) this.admitPrompt(st, turnId);
    const block = st.promptBlock?.turnId === turnId ? st.promptBlock : undefined;
    const nativeStatus = turnStatus(turn.status);
    if (st.plan?.turnId === turnId) {
      if (this.emit({ type: "itemCompleted", thread: native, item: { ...st.plan, status: "completed" } as Item })) st.plan = null;
    }
    for (const live of [...this.requests.values()]) {
      if (live.finishing || live.mapped.threadId !== native || (live.mapped.turnId && live.mapped.turnId !== turnId)) continue;
      this.finishRequest(live, live.answered ? "resolved" : "expired");
    }
    const reason = turn.error?.message ?? (nativeStatus === "failed" ? block?.reason ?? null : null);
    const error = codexErrorPreview(reason);
    const blockedError = block ? codexErrorPreview(turn.error?.message ?? block.reason) : null;
    // A queued ending is published only after native history recovery. Classify at that
    // barrier so a recovered user item or model output can establish admission first.
    const refine: TerminalRefinement | undefined = block && nativeStatus === "completed" ? (event) =>
      event.type === "turnCompleted" && st.promptAccepted !== turnId
        ? { ...event, status: "failed", error: blockedError } : event : undefined;
    const usage = usageDelta(st.lastUsage, st.usageAtStart);
    if (whose === "own" && st.compact) {
      const raw = turn.items?.find((item) => item.type === "contextCompaction");
      const item = st.compact.item ?? (raw ? mapItem(raw, turnId, "completed") : null)
        ?? (st.compact.legacy === turnId ? this.legacyCompactionNotice(turnId) : null);
      if (nativeStatus === "completed" && item) {
        this.emit({ type: "itemCompleted", thread: native, item });
        st.compact.finish(null);
      } else {
        st.compact.finish(new Error(error ?? "Codex did not confirm compaction"));
      }
    }
    let recoverFromNative = false;
    const limited = nativeStatus === "failed" && (isUsageLimit(turn.error) || st.limitedTurn === turnId);
    if (st.limitedTurn === turnId) delete st.limitedTurn;
    const resetsAt = limited ? this.limits.exhaustedReset() : null;
    const completion = this.emitTerminal({ type: "turnCompleted", thread: native, turnId, status: nativeStatus, error, usage, at: new Date().toISOString(),
      ...(limited ? { limit: { resetsAt } } : {}) }, () => {
      if (st.promptBlock?.turnId === turnId) delete st.promptBlock;
      if (st.promptAccepted === turnId) delete st.promptAccepted;
      if (st.steerAdmission?.turnId === turnId) delete st.steerAdmission;
      if (st.nativeEnded === turnId) delete st.nativeEnded;
      st.finishing.delete(turnId);
      if (whose === "own" && st.ownTurn === turnId) {
        st.ownTurn = null;
        st.ownInputsPending = 0;
        st.sentClientIds.clear();
        if (this.persisted.ownTurns[native] === turnId) {
          delete this.persisted.ownTurns[native];
          this.saveInNotification();
        }
        const next = st.pendingContinuation && st.pendingContinuation.id !== turnId ? st.pendingContinuation : undefined;
        const chained = !next && !!st.pendingChain?.length;
        // The chain goes on: stay subscribed to see the next continuation; it is released when it ends.
        if (st.meshToolsLost === turnId) {
          if (next || chained) delete st.meshToolsLost;
          else this.releaseForReattach(st);
        }
        if (next) this.adoptContinuation(st, next);
        else if (chained) this.adoptNextInChain(st);
      } else if (whose === "foreign" && st.foreignTurn === turnId) {
        st.foreignTurn = null;
        if (st.subscribed && this.conn?.isOpen) {
          // Let Codex unload the foreign conversation when its other driver lets go.
          st.subscribed = false;
          void this.conn.request("thread/unsubscribe", { threadId: native }).catch(() => {});
        }
      }
      if (st.shell && (st.shell.turn === turnId || st.shell.answer === turnId)) delete st.shell;
      this.publishControl(st);
    }, () => { recoverFromNative = true; }, refine);
    if (!recoverFromNative && (whose === "own" ? st.ownTurn : st.foreignTurn) === turnId) st.finishing.set(turnId, completion);
  }
}

// ── Helpers ────────────────────────────────────────────────────────────────────────────────

function codexErrorPreview(reason: string | null): string | null {
  const preview = reason && utf8Head(reason.slice(0, 4096).replace(/[\uD800-\uDBFF]$/u, ""), 4096);
  return preview !== reason ? `${preview}\n[Codex error truncated]` : reason;
}

/** The native prompt item and model-produced work both establish prompt admission. */
function admitsPrompt(item: ThreadItem): boolean {
  switch (item.type) {
    case "userMessage":
    case "agentMessage":
    case "reasoning":
    case "mcpToolCall":
    case "dynamicToolCall":
      return true;
    case "commandExecution":
      return item.source !== "userShell";
    default:
      return false;
  }
}

/** The server's own version, from its user agent (`<client>/<version> (…)`). */
export function serverVersion(userAgent: string | undefined): string | null {
  if (!userAgent) return null;
  const m = /^[^/\s]+\/(\S+)/.exec(userAgent);
  return m ? m[1]! : null;
}

function codexScope(scope: unknown): SkillScope | null {
  switch (scope) {
    case "user":
      return "user";
    case "repo":
      return "project";
    case "system":
    case "admin":
      return "system";
    default:
      return null;
  }
}

/** The store identity key: the server's CODEX_HOME. Sign-in is not part of it (it can change). */
export function storeKey(codexHome: string): string {
  let real = codexHome;
  try {
    real = fs.realpathSync(codexHome);
  } catch {
    /* a remote or vanished path: use it as reported */
  }
  return `codex:${sha256Hex(real).slice(0, 16)}`;
}

interface ScanCursor {
  archived: boolean;
  cursor: string | null;
  count?: number;
}

function encodeCursor(c: ScanCursor): string {
  return JSON.stringify(c);
}

function decodeCursor(s: string | null | undefined): ScanCursor {
  if (!s) return { archived: false, cursor: null };
  try {
    const c = JSON.parse(s) as ScanCursor;
    return { archived: !!c.archived, cursor: typeof c.cursor === "string" ? c.cursor : null, count: typeof c.count === "number" ? c.count : 0 };
  } catch {
    return { archived: false, cursor: null };
  }
}

/** From "unknown variant `x`, expected one of `a`, `b`": the kinds the daemon accepts. */
export function acceptedKinds(e: unknown): string[] | null {
  const msg = e instanceof Error ? e.message : "";
  const m = /unknown variant `[^`]*`, expected one of (.*)$/s.exec(msg);
  if (!m) return null;
  const kinds = [...m[1]!.matchAll(/`([^`]+)`/g)].map((x) => x[1]!);
  return kinds.length > 0 ? kinds : null;
}
