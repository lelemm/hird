import type { QuestionReceipt } from "../mesh/question-receipt.js";
// The provider contract inside hirdd (docs/04-providers.md#the-contract).
//
// A provider translates one harness into the HIRD item model. It never sees the wire
// protocol, a client, a journal, or a protocol version: the session layer owns all of that.
// Wire value types (items, descriptors, capabilities, …) come from the generated bindings.

import type { Dictation, DictationEvents, DictationOptions, VoiceCall, VoiceCallEvents, VoiceCallOptions } from "../voice/types.js";
import type {
  AppliedSettings,
  CommandLogsResult,
  RunningCommand,
  BackendKind,
  BackendOrigin,
  Capability,
  ContextUsage,
  HarnessSubagent,
  DeltaField,
  EffortId,
  InputPart,
  Item,
  ItemId,
  ModeId,
  ModeInfo,
  ModelId,
  ModelInfo,
  OriginKind,
  ProviderInstanceConfig,
  ProviderStatus,
  RequestResponse,
  SkillsListResult,
  StoreIdentity,
  ThreadEffective,
  Timestamp,
  TokenUsage,
  TranscriptionOffer,
  HarnessMaintenance,
  TurnId,
  TurnOrigin,
  TurnStatus,
  ApprovalRequest,
  QuestionRequest,
  FormRequest,
  RequestId,
  MeshPermissionRequest,
  ScheduleProposalRequest,
  DashboardAccessRequest,
  BrowserPermissionRequest,
} from "../protocol/generated/types.js";
import type { EventSource } from "../util/emitter.js";
import type { RateLimitReport } from "./ratelimits.js";
import type { StoreToolImage } from "./tool-images.js";

/** Whatever the harness uses to resume that exact conversation (Codex: `Thread.id`). */
export type NativeId = string;

/** The harness may have compacted, but its connection or confirmation was lost. */
export class CompactionUnconfirmed extends Error {}

export interface PageRequest {
  cursor?: string | null;
  /** A hint; providers may return fewer or more. */
  limit?: number;
}

/**
 * A scan for the thread index under the discovery caps (docs/05-threads.md#discovery-is-capped-by-age-and-by-number).
 * With either cap set, a provider lists **newest first by last activity** and may stop early
 * (return no cursor) at the first conversation last active before `activeSince`, or once it
 * has returned `max` conversations of one listing (a provider with several listings, such as
 * active and archived, applies it to each). hirdd applies both caps itself, so a provider may
 * ignore them; it must never return a partial page as complete for another reason.
 */
export interface ScanRequest extends PageRequest {
  activeSince?: Timestamp | null;
  max?: number | null;
  /** A hint for "Search older threads": only conversations whose title contains this. */
  search?: string | null;
}

/** One conversation as the harness lists it. */
export interface NativeThreadInfo {
  native: NativeId;
  title?: string | null;
  preview?: string | null;
  cwd: string;
  model?: ModelId | null;
  createdAt: Timestamp;
  updatedAt: Timestamp;
  /**
   * How it came to exist as far as the harness can tell: `interactive` or `programmatic`.
   * `hird` is decided by hirdd from its own registry, never by the provider.
   */
  originKind: OriginKind;
  archived?: boolean;
  /** Native id of the conversation it was natively forked from, when the harness says. */
  forkedFrom?: NativeId | null;
  /**
   * Set when this conversation is one of the harness's **own** sub-agents (D151): the native
   * id of the conversation whose agent started it. hirdd lists it under that parent.
   */
  parent?: NativeId | null;
  /** What the harness says of it as a sub-agent; present exactly when `parent` is. */
  subagent?: HarnessSubagent | null;
}

/** Read-back for a native archive call. Every member listed here is within the
 * effect of a single call on the root, even if it is not in HIRD's thread index. */
export interface NativeArchiveMember {
  info: NativeThreadInfo & { archived: boolean };
  /** The selected native call that covers this member, if a transition is needed. */
  scopeRoot: NativeId;
  /** A fresh observation, never a native writer reservation. */
  openReason: string | null;
}

/** Native Delete scope and the independent observations it must reconcile. */
export interface NativeDeleteMember extends NativeArchiveMember {
  /** Null only for adapters whose authoritative store has no separate file footprint. */
  footprint: import("./delete-footprint.js").DeleteFootprint | null;
}

export interface NativeDeleteObservation {
  disposition: "removed" | "unchanged" | "partial";
  detail?: string;
}

export interface ThreadPage {
  threads: NativeThreadInfo[];
  /** Next page; absent or null on the last page. */
  cursor?: string | null;
  /** False when the harness could not give a complete listing (the instance is then stale). */
  complete?: boolean;
}

/** Items of a conversation's stored history, oldest first. */
export interface ItemPage {
  items: Item[];
  /** Next (newer) page; absent or null on the last page. */
  cursor?: string | null;
}

/** What the probe found. hirdd adds `instance`, `kind`, `name`, `revision`, and the " · name" suffix. */
export interface ProbeResult {
  /** Base display name of the kind ("Codex"). */
  displayName: string;
  backend: BackendKind;
  harnessVersion?: string | null;
  store: StoreIdentity;
  status: ProviderStatus;
  statusMessage?: string | null;
  capabilities: Capability[];
  /** From the harness. Never hardcoded (except inside the fake provider). */
  models: ModelInfo[];
  modelsComplete: boolean;
  modes: ModeInfo[];
  /** When `models` was read from the harness (default: now). */
  modelsReadAt?: Timestamp | null;
  /** For a backend that is a separate process: whether it was found running or started by hirdd. */
  backendOrigin?: BackendOrigin | null;
  /**
   * Dictation through this instance (docs/plan/voice.md, P392): the audio it takes when it
   * can transcribe now (the probe then also reports the `transcription` capability), or why
   * not. Absent: no voice surface at all.
   */
  transcription?: TranscriptionOffer | null;
  imageGenerationBackend?: string;
  /**
   * What the user can do to the harness from Settings (P633, *Proposed*), with the
   * `harnessSignIn` / `harnessUpdate` / `harnessDaemonRestart` capabilities that offer it.
   */
  maintenance?: HarnessMaintenance | null;
}

export interface StartThreadParams {
  cwd: string;
  /** Native collaboration Plan for the first prompt. */
  planMode?: boolean;
  model?: ModelId | null;
  effort?: EffortId | null;
  mode?: ModeId | null;
  /** Once the native IDs are known, await this before sending the first prompt. */
  beforeFirstPrompt?: (nativeThreadId: NativeId, sessionId: string) => Promise<void>;
  /**
   * The address of the agent that spawned this thread (`spawn_thread`), set by hirdd. The
   * provider hands it to `MeshHooks.open` for the new thread, whose identity names its parent
   * from the first turn (P442).
   */
  spawnedBy?: string | null;
  /**
   * Fast mode for this turn (D125), resolved by hirdd: `true` only when the model has
   * `fastMode`. The provider maps it to its harness's own option.
   */
  fast?: boolean | null;
  /** A confirmed Ultrafast selection, resolved against the selected model by hirdd. */
  ultrafast?: boolean | null;
}

export interface TurnOverrides {
  /** Native collaboration Plan; absent leaves the provider's selection alone. */
  planMode?: boolean;
  model?: ModelId | null;
  effort?: EffortId | null;
  mode?: ModeId | null;
  /**
   * Fast mode (D125). From a client: the choice for this and later turns (absent: the
   * thread's setting). Handed to a provider: resolved by hirdd for this turn — always
   * `true` or `false`, `true` only when the model has `fastMode`.
   */
  fast?: boolean | null;
  /** A confirmed Ultrafast selection, resolved against the selected model by hirdd. */
  ultrafast?: boolean | null;
  /**
   * The working directory for this and later turns (D144). Set by hirdd only for a thread a
   * `thread/move` moved, and only under `threadMoveWorkingDirectory`; a provider that declares
   * that capability applies it (and uses it when it resumes the conversation).
   */
  cwd?: string | null;
}

/**
 * A message as handed to the harness. `parts` are the original input parts (with upload ids);
 * `text` is the text parts joined, with the fixed "Attached files" block appended for file
 * parts (docs/06-attachments.md); `images` are image parts resolved to files on the target.
 */
export interface ProviderInput {
  parts: InputPart[];
  text: string;
  images: Array<{ uploadId: string; path: string; mediaType: string | null }>;
  files: Array<{ uploadId: string; path: string; name: string }>;
  /**
   * Further folders the harness must be able to read for this conversation from now on — a
   * handoff fork's transcript folder. A provider that confines reads (Claude Code) keeps them
   * for the conversation's whole life.
   */
  readable?: string[];
  /**
   * The thread's attachment folder on the target (created, possibly empty): every image and file
   * of this thread, now and later, lies in it. A provider that confines reads and fixes its
   * readable folders when it opens a conversation (Claude Code) makes it readable from the start,
   * so a later attachment needs no re-open (D160).
   */
  uploadsDir?: string;
  /** Who this input comes from; `mesh` input must never be presented as the user speaking. */
  origin: TurnOrigin;
  /**
   * For `mesh` input: the agent messages this turn carries, sender and body as separate
   * fields. `text` already holds them in the fixed frame (docs/10-agent-mesh.md#how-the-agent-sees-it),
   * for harnesses that cannot take agent input in a non-user role.
   */
  mesh?: MeshInputMessage[];
  /** Check eligibility and commit intent at transport send, including a fallback after an explicit refusal. May throw. */
  beforeSend?: () => void;
}

/** One agent message handed to a harness (docs/10-agent-mesh.md#how-the-agent-sees-it). */
export interface MeshInputMessage {
  id: string;
  kind: "message" | "result" | "notice" | string;
  /** The sender's address, stamped by hirdd. */
  from: string;
  /** "Codex agent \"Orchestrator\" on local". */
  fromLabel: string;
  senderSkipsApprovals?: boolean;
  text: string;
  /** The first message of a spawned worker: its task from the thread that started it. */
  task?: boolean;
  /**
   * The sender is the recipient's parent — the thread that spawned it, matched by hirdd on the
   * stamped address against the recipient's `spawnedBy`, on any target (P442). Never derived
   * from the text.
   */
  fromParent?: boolean;
  /** A daemon notice that can start a turn. */
  wake?: boolean;
  /**
   * HIRD's own fixed words, sent on the recipient's own behalf: its scheduled wake or its
   * limit-reset wake. The recipient asked for it (or its user did), so a harness that checks the
   * sender's permission class is given the recipient's own (wake-uncertain-continues).
   */
  ownWake?: boolean;
}

// ── The agent mesh: how a provider offers the `hird` tools to one thread ────────────────

export interface MeshToolCall {
  tool: string;
  args: Record<string, unknown>;
  /** What the harness itself says about the call (Codex: `_meta.threadId`). */
  meta?: Record<string, unknown> | null;
  signal?: AbortSignal;
  /** A bridge-generated identity. Reattaching uses the same identity but never creates a request. */
  question?: { id: string; resume: boolean };
  /** The link will acknowledge the delivery instead of the in-process consumer. */
  deferQuestionHandoff?: boolean;
}

export interface MeshToolResult {
  /** An image result; it replaces `text` for the harness. */
  image?: { type: "image"; mimeType: "image/png" | "image/jpeg"; data: string };
  /** Words sent with `image` (a picture's observation, P734). */
  caption?: string;
  text: string;
  isError: boolean;
  /** Internal transport callbacks, never serialized as part of the tool result. */
  questionHandoff?: {
    begin?: () => boolean | Promise<boolean>;
    acknowledge: () => void;
    receipt?: QuestionReceipt;
  };
}

/**
 * The `hird` tools for one thread (docs/10-agent-mesh.md#attaching-the-mcp-server). It carries
 * an attachment ticket: every call made through it acts as the thread the ticket is bound to.
 */
export interface MeshAttachment {
  readonly ticket: string;
  /** The identity block for the harness's instructions for this thread. */
  readonly identity: string;
  /** Tool-call timeout to configure for the server, in seconds. */
  readonly toolTimeoutSec: number;
  /** Binds the ticket to the harness's id for the thread — before its first turn runs. */
  bind(native: NativeId): void | Promise<void>;
  /** Calls a tool as this thread (in-process harnesses, and the fake). */
  call(call: MeshToolCall): Promise<MeshToolResult>;
  /** An in-process MCP server (an `McpServer`), for harnesses that host one (Claude Agent SDK). */
  inProcessServer(): unknown;
  /** How to launch the stdio bridge, for harnesses that start MCP servers themselves. */
  stdio(): { command: string; args: string[]; env: Record<string, string> };
}

/** What the mesh gives a provider instance (`HarnessProvider.attachMesh`). */
export interface MeshHooks {
  /**
   * A thread is being opened: started, resumed, or forked. `native` is null when the harness
   * has not assigned the id yet (then `bind` it as soon as it has). `spawnedBy`: the parent of a
   * thread being started for `spawn_thread` (`StartThreadParams.spawnedBy`). Null: no tools for it.
   */
  open(req: { native: NativeId | null; cwd: string | null; phase: "start" | "resume" | "fork"; spawnedBy?: string | null }): MeshAttachment | null | Promise<MeshAttachment | null>;
}

export interface ForkOptions extends TurnOverrides {
  /** Fork after this turn; the last completed turn when absent. */
  atTurn?: TurnId | null;
  cwd: string;
  /** Await this once the fork has its own native identity, before making it available. */
  beforeFirstPrompt?: StartThreadParams["beforeFirstPrompt"];
}

/** Whether something other than hirdd is driving (or has open) a conversation. */
export interface ExternalControl {
  external: boolean;
  /** "a terminal", a program name, … for "In use in …". */
  holder?: string | null;
  /** The provider cannot tell. hirdd treats this as free: only positive evidence makes a thread read-only (D72). */
  uncertain?: boolean;
  /**
   * Stable identities of what holds it (a process, a background session, a turn another
   * client started), for take over (D140): a takeover lasts while every holder is one it was
   * taken from. Absent: the provider cannot name the holder, and a takeover is kept.
   */
  holderIds?: string[];
  /** The holder will not let HIRD continue the thread now (`thread/takeOver` is refused): why. */
  takeOverBlocked?: string | null;
}

/**
 * What became of `trustFolder` (D147). `marked`: the harness now has the folder trusted.
 * `trusted`: it already had. `declined`: the harness's configuration already says something
 * else about the folder (the user marked it untrusted there) — left as it is. `failed`: the
 * harness refused or could not be asked; `uncertain` when the write may have happened anyway
 * (no reply). hirdd never retries it.
 */
export type FolderTrustOutcome =
  | { outcome: "marked" }
  | { outcome: "trusted" }
  | { outcome: "declined"; level: string }
  | { outcome: "failed"; reason: string; uncertain?: boolean };

/** A request the harness raised: an approval, a question, or a form. */
export type RaisedRequest =
  | ({ requestKind: "approval" } & ApprovalRequest)
  | ({ requestKind: "question" } & QuestionRequest)
  | ({ requestKind: "form" } & FormRequest)
  /** Raised by hirdd itself (the agent mesh), never by a harness. */
  | ({ requestKind: "meshPermission" } & MeshPermissionRequest)
  /** Raised by hirdd itself when an agent asks to use a browser profile (P680). */
  | ({ requestKind: "browserPermission" } & BrowserPermissionRequest)
  /** Raised by hirdd itself for an agent's `propose_schedule` (P627), never by a harness. */
  | ({ requestKind: "scheduleProposal" } & ScheduleProposalRequest)
  /** Raised by hirdd itself in a dashboard's owner thread for another project's agent (docs/19-dashboards.md). */
  | ({ requestKind: "dashboardAccess" } & DashboardAccessRequest);

/**
 * A request hirdd raises itself (`meshPermission`, `browserPermission`, `scheduleProposal`): no
 * harness knows it, so the end of the turn that raised it neither expires nor cancels it, and
 * only a client answers.
 */
export function hirdOwnedRequest(kind: string): boolean {
  return kind === "meshPermission" || kind === "browserPermission" || kind === "scheduleProposal" || kind === "dashboardAccess";
}

/**
 * Normalised events. Every event names the native conversation it belongs to.
 *
 * Rules:
 * - `turnStarted` comes before anything else of a turn. For a turn hirdd asked for
 *   (`startThread`, `startTurn`), the provider must emit it — before or after the call
 *   resolves — with the same turn id the call returns.
 * - Do **not** emit `userMessage` items for input hirdd sent: hirdd journals the original
 *   input parts itself. Emit them only for messages that came from elsewhere.
 *   Set `sentFrom: { type: "outsideHird" }` only with evidence of human input from a native
 *   client. Agent-authored prompts and harness-injected user-role items carry no stamp.
 * - `requestRaised` must be emitted the moment the harness asks; hirdd journals it before
 *   anything else happens to it. Never answer or time out a request inside the provider.
 * - Item ids are unique within the conversation.
 */
export type ProviderEvent =
  | { type: "planProposed"; thread: NativeId; turnId: TurnId; nativeId: string; markdown: string; requestId?: string; persisted?: (error?: unknown) => void }
  | { type: "runningCommands"; thread: NativeId; commands: RunningCommand[]; controller?: NativeId; confirmed?: boolean }
  | { type: "turnStarted"; thread: NativeId; turnId: TurnId; origin?: TurnOrigin; at?: Timestamp }
  | {
      type: "turnCompleted";
      thread: NativeId;
      turnId: TurnId;
      status: TurnStatus;
      error?: string | null;
      usage?: TokenUsage | null;
      at?: Timestamp;
      /**
       * The account's usage limit ended this turn (`limitReached`, P630), as the harness
       * reported it distinctly from other failures. `resetsAt`: when the limit resets, as the
       * harness reported it; absent when it did not say.
       */
      limit?: { resetsAt?: Timestamp | null };
      persisted?: (error?: unknown) => void;
    }
  | { type: "itemStarted"; thread: NativeId; item: Item }
  | { type: "itemDelta"; thread: NativeId; itemId: ItemId; field: DeltaField; delta: string }
  | { type: "itemUpdated"; thread: NativeId; item: Item; persisted?: (error?: unknown) => void }
  | { type: "itemCompleted"; thread: NativeId; item: Item; persisted?: (error?: unknown) => void }
  | {
      type: "requestRaised";
      thread: NativeId;
      turnId: TurnId;
      requestId: RequestId;
      request: RaisedRequest;
      blocking?: boolean;
      persisted?: (error?: unknown) => void;
      /**
       * The thread's mode when the harness asked, as the provider knows it. hirdd answers a
       * tool approval itself when this mode is in the `fullAccess` tier (P342, P437).
       */
      mode?: string | null;
      /**
       * The user's own configuration forced this prompt (Claude Code's `matchedAskRule`): the
       * user's stated intent is a human prompt, so it is never answered automatically.
       */
      userRule?: string | null;
      /** Native, unprivileged exit from a transient worker plan. */
      delegablePlanExit?: boolean;
    }
  | {
      type: "requestResolved";
      thread: NativeId;
      requestId: RequestId;
      /** `client`: the answer hirdd handed over took effect. `elsewhere`: someone else answered. */
      by: "client" | "elsewhere";
      answer?: RequestResponse | null;
      persisted?: (error?: unknown) => void;
    }
  | { type: "requestExpired"; thread: NativeId; requestId: RequestId; persisted?: (error?: unknown) => void }
  | { type: "controlChanged"; thread: NativeId; control: ExternalControl }
  | { type: "settingsChanged"; thread: NativeId; applied: AppliedSettings }
  /** The harness refused fast mode for this conversation (e.g. the account cannot have it):
   *  `hirdd` turns the thread's fast setting off (owner, D133). */
  | { type: "fastRefused"; thread: NativeId }
  | { type: "usageUpdated"; thread: NativeId; tokens?: TokenUsage | null; context?: ContextUsage | null }
  /** A conversation appeared or changed in the harness's listing (including outside HIRD). */
  | { type: "threadChanged"; info: NativeThreadInfo }
  /** Lifecycle activity without enough metadata to classify the conversation. */
  | { type: "threadObserved"; thread: NativeId }
  /** The harness positively reports a conversation gone. */
  | { type: "threadRemoved"; thread: NativeId }
  /** Anything in the descriptor changed (models, sign-in, …): hirdd re-probes. */
  | { type: "descriptorChanged" }
  /** The account or its rate-limit windows changed (`rateLimits`, D161). */
  | { type: "rateLimitsChanged"; report: RateLimitReport };

/** The harness may have accepted input before its response was lost. Never resend it. */
export class InputOutcomeUnknown extends Error {}

/** The harness explicitly declined peer input under the recipient’s policy. */
export class PeerInputDenied extends Error {}

/** What a provider implements inside hirdd. */
export interface TurnProbeScope {
  storeKey: string;
  ownedTurn?: TurnId;
}

/** A fixed, user-facing refusal for the side tab. Do not put provider output in this error. */
export class SideChatRefused extends Error {}

/** The harness no longer has a conversation's saved history, so it cannot archive or delete it
 * natively. HIRD can still remove its own record (P612). The message is user-facing. */
export class NativeHistoryMissing extends Error {}

export interface SideChatSession {
  ask(text: string, signal: AbortSignal): Promise<string>;
  close(): Promise<void> | void;
}

export interface HarnessProvider {
  /** Live harness processes that each serve one conversation, for resource-pressure
   *  attribution. A provider whose server is shared by many conversations leaves this out. */
  processRoots?(): { thread: NativeId; pid: number }[];
  /** Environment variables the harness sets on the commands it runs whose value is the native
   *  conversation id, most specific first (verified against the installed harness). */
  processEnvKeys?(): readonly string[];
  /** A bounded native page or a description of a whole-session read for the indexer process. */
  readHistoryForIndex?(thread: NativeId, view: "summary" | "full", cursor: string | null, fallback: number):
    Promise<import("../search/records.js").HistoryPage | import("../search/records.js").SessionRead>;
  /** Whether creating a side chat requires the source to be idle. */
  readonly sideChatRequiresIdle?: boolean;
  /** Resolve the last finalized native turn when the provider can verify it more reliably than the projection. */
  sideChatCutoff?(native: NativeId): Promise<TurnId | null>;
  /** A private tool-free or enforced read-only conversation fixed at one completed source turn. */
  openSideChat?(native: NativeId, options: { atTurn: TurnId; cwd: string; model: string | null }): Promise<SideChatSession>;

  generateProjectIcon?(model: string, backendId: string | undefined, description: string, signal: AbortSignal): Promise<Buffer>;
  /** A one-shot text explanation with no durable harness conversation. */
  troubleshoot?(model: string, command: string, options: { cwd: string; effort: string; instructions: string }, signal: AbortSignal): Promise<string | null>;
  /** One private, tool-free text completion, kept outside the conversation index. */
  completeEphemeral?(model: string, input: string, options: { effort: string; instructions: string }, signal: AbortSignal): Promise<string | null>;
  explainCommand?(model: string, command: string, signal?: AbortSignal): Promise<string | null>;
  /**
   * The harness's own command for a maintenance action on this instance (P633), or null when
   * it has none. Run by `hirdd` only on the user's click (`providerInstance/maintain`).
   */
  maintenanceCommand?: import("./maintenance.js").MaintenanceCommands;
  /** A maintenance step finished well (an update may have moved the harness): look again. */
  maintenanceDone?(): void;
  /** Install, sign-in, backend, models. Called at start, on `provider/refresh`, on `descriptorChanged`. */
  probe(): Promise<ProbeResult>;
  /** One page of the conversation listing, for the thread index (see `ScanRequest`). */
  scanThreads(page: ScanRequest): Promise<ThreadPage>;
  /**
   * One conversation by the harness's id, whether or not it is within the discovery caps
   * (a lookup by id that missed the index). Null: the harness has no such conversation.
   */
  lookupThread?(native: NativeId): Promise<NativeThreadInfo | null>;
  /** Session identity for a known conversation. Providers with this method also honor beforeFirstPrompt. */
  workerSessionId?(native: NativeId): Promise<string>;
  /** One page of a conversation's stored history, oldest first. */
  readThread(thread: NativeId, page: PageRequest): Promise<ItemPage>;
  /** Optional single-snapshot scan when the native store requires whole-history translation.
   * Each yielded page belongs to this scan only; callers must consume or close the iterator. */
  historyPages?(thread: NativeId): AsyncIterable<Item[]>;


  /** Creates a conversation and sends its first message, as one operation. */
  startThread(params: StartThreadParams, input: ProviderInput): Promise<{ thread: NativeId; turn: TurnId }>;
  /** Starts a turn on an idle conversation hirdd holds. */
  startTurn(thread: NativeId, input: ProviderInput, overrides: TurnOverrides): Promise<TurnId>;
  /**
   * A `!command` the user typed in the thread's composer (P344; present exactly when the
   * provider declares `userShellCommand`). Runs `command` on the target in the conversation's
   * folder, records it in the conversation as the harness's own `!` does, and has the agent
   * answer it — all as **one** turn, on an idle conversation, whose id this returns (emit
   * `turnStarted` with it, as for `startTurn`). The command is emitted as a `toolCall` item
   * (`tool: "command"`, `source: "userShell"`, the typed command as title) with streamed
   * output, exit code and duration. `interrupt` on the turn stops the command (and then no
   * answer is asked for), or stops the answer. `opId` identifies the operation to the harness
   * where it can deduplicate. hirdd itself journals the `!command` user message; only ever
   * called for input from the thread's own composer, never for an agent's message.
   */
  shellCommand?(thread: NativeId, command: string, overrides: TurnOverrides, opId: string): Promise<TurnId>;
  /**
   * Offer peer input without interrupting the turn. Null means no handoff was made (the
   * mailbox can wait for idle). Await beforeSend before handing it over;
   * a false result means the daemon no longer authorizes the handoff.
   */
  deliverPeer?(thread: NativeId, turn: TurnId, input: ProviderInput, beforeSend: () => boolean | Promise<boolean>, beforeFollowOn: (turnId: TurnId) => void | Promise<void>): Promise<TurnId | null>;
  /** Runs manual compaction and waits for native confirmation. */
  compact?(thread: NativeId): Promise<void>;
  /** Apply a permission mode to an already running turn. */
  setModeLive?(thread: NativeId, mode: string): Promise<void>;
  /** The native planning state, or null when the harness has not reported it. */
  planningState?(thread: NativeId): Promise<boolean | null>;
  /** Permission mode selector id for harnesses whose plan mode is a permission mode. */
  planningPermissionMode?(): string | null;
  interrupt(thread: NativeId, turn: TurnId): Promise<void>;
  /** Refresh the live shell inventory, including previously observed idle owners. */
  recoverCommands?(owners: { thread: NativeId; controller?: NativeId }[]): Promise<void>;
  commandLogs?(thread: NativeId, id: string): Promise<CommandLogsResult>;
  /** False when the command is no longer running or the harness refuses to stop it. */
  stopCommand?(thread: NativeId, id: string): Promise<boolean>;
  stopWorkflow?(thread: NativeId, itemId: string): Promise<boolean>;
  /** Reconcile cached workflow items with the harness's on-disk run records. */
  restoreWorkflows?(thread: NativeId, items: Item[]): Promise<Item[]>;
  /** Hands an answer to the harness. Confirm with `requestResolved { by: "client" }`. */
  respond(thread: NativeId, requestId: RequestId, response: RequestResponse): Promise<void>;

  /** Whether a previously admitted request has a live answer channel on this connection. */
  hasPendingRequest?(thread: NativeId, requestId: RequestId): boolean;
  /** A native decline for this exact live question or form; absent means no verified path.
   * The returned action rechecks the captured provider request before handing the decline over. */
  questionDecline?(thread: NativeId, requestId: RequestId): (() => void | Promise<void>) | undefined;
  /** This exact live request has no decline response and can only end with its turn. */
  questionDismissStopsTurn?(thread: NativeId, requestId: RequestId, turn: TurnId): boolean;

  /** Capabilities and settings for one conversation, given its model and current state. */
  effective(thread: NativeId): Promise<ThreadEffective>;
  /** Whether another client or program is currently driving (or has open) this conversation. */
  control(thread: NativeId, opts?: { fresh?: boolean }): Promise<ExternalControl>;
  /**
   * "Interrupt and take over" (P387, `threadTakeOverInterrupt`): interrupt what the holders of
   * a thread are running — the user's explicit, confirmed request, never automatic. Resolves
   * once the harness was asked (not once it obeyed); the caller looks again with `control`.
   */
  interruptHolder?(thread: NativeId): Promise<void>;
  /**
   * The turn the harness is running in this conversation, if any. Used after a hirdd restart
   * to tell a turn that survived from one that died with the old process. Return null only
   * when the provider has confirmed no turn is running. Reject when the state is unknown.
   */
  runningTurn?(thread: NativeId, scope?: TurnProbeScope): Promise<TurnId | null>;
  /** Positive evidence of interruption for a turn that ended during daemon downtime. */
  wasTurnInterrupted?(thread: NativeId, turn: TurnId, expectedStore?: string): Promise<boolean>;

  // Optional — presence must match the declared capabilities.
  forkThread?(thread: NativeId, opts: ForkOptions): Promise<NativeId>;
  steer?(thread: NativeId, turn: TurnId, input: ProviderInput): Promise<void>;
  rename?(thread: NativeId, title: string): Promise<void>;
  archive?(thread: NativeId): Promise<void>;
  /** Inspect the native scope of archive and unarchive without publishing it. An
   * incomplete or unverifiable provider response rejects instead of truncating. */
  inspectArchiveScope?(root: NativeId, archive: boolean): Promise<NativeArchiveMember[]>;
  /** Complete native deletion membership, including immutable preflight file evidence. */
  inspectDeleteScope?(root: NativeId): Promise<NativeDeleteMember[]>;
  /** Independent native identity and artifact read-back. Failures throw and stay unknown. */
  observeDelete?(member: NativeDeleteMember): Promise<NativeDeleteObservation>;
  /** Sample the measured Delete layout, including volumes of already settled steps. */
  deleteSpace?(members: readonly NativeId[]): Promise<import("../session/retention-space.js").ArchiveSpaceSample[]>;
  /** Sample space on the exact volume(s) the native archive can write. */
  archiveSpace?(members: readonly NativeId[]): Promise<import("../session/retention-space.js").ArchiveSpaceSample[]>;
  /** Release only HIRD's own idle native views once the family is reserved. */
  releaseArchiveViews?(members: readonly NativeId[]): Promise<void>;
  /** The harness's own unarchive. */
  unarchive?(thread: NativeId): Promise<void>;
  /**
   * Ends the harness process serving this conversation, for a turn that did not stop when
   * interrupted. Only where hirdd owns that process (not a shared harness daemon).
   */
  forceStop?(thread: NativeId): Promise<void>;
  remove?(thread: NativeId): Promise<void>;
  /**
   * Marks a folder trusted in the harness's own configuration, through an interface the
   * harness supports (`folderTrust`, D147): read first, written only when the harness has no
   * word on the folder yet, never downgraded or removed. Bounded by `timeoutMs`.
   */
  trustFolder?(folder: string, opts: { timeoutMs: number }): Promise<FolderTrustOutcome>;
  /**
   * The agent mesh: offer the `hird` tools to this instance's threads. A provider that
   * implements it declares the `meshTools` capability once attached.
   */
  attachMesh?(hooks: MeshHooks | null): void;
  /** The usable native user-question tool in this thread's current mode, if any. */
  nativeUserQuestionTool?(thread: NativeId): string | null;
  /**
   * The account this instance runs as and its rate-limit windows (`rateLimits`, D161), as last
   * reported by the harness; null before anything was. `refresh`: read the harness again when
   * the provider's own interval allows (hirdd already holds five minutes between asks).
   */
  rateLimits?(opts: { refresh: boolean }): Promise<RateLimitReport | null>;

  /**
   * The skills this instance offers for a folder (`skills`, `skills/list`): enabled ones only.
   * Never throws for an unreadable skill (that is one line in `errors`); throws when the
   * harness cannot be asked at all.
   */
  skills?(cwd: string, opts: { forceReload: boolean }): Promise<SkillsListResult>;

  /**
   * Transcription (`transcription`, docs/plan/voice.md, P392): one dictation through the
   * harness's own speech-to-text, for any composer — not bound to a thread of this instance,
   * so it never runs on one. Called only when the instance's descriptor has the
   * `transcription` capability; the audio is in its `transcription.format`. Never throws for
   * the harness refusing: that is `events.ended(error)` (or a rejected `accepted`). The words
   * go only to the host; nothing is sent to a conversation, and no audio is written anywhere.
   */
  startDictation?(opts: DictationOptions, events: DictationEvents): Dictation;

  /**
   * Voice call (`voiceCall`, docs/plan/voice-call.md): a speech-to-speech call with `thread`
   * from the host's SDP offer. The call acts in the thread: turns it starts are the thread's
   * own turns, reported as usual. Only SDP and transcript text pass through hirdd.
   * `opts.language` comes only where the thread's effective capabilities contain
   * `voiceCallLanguage`.
   */
  startVoiceCall?(thread: NativeId, sdpOffer: string, opts: VoiceCallOptions, events: VoiceCallEvents): VoiceCall;

  readonly events: EventSource<ProviderEvent>;
  dispose(): Promise<void>;
}

/** Context hirdd gives a provider instance. */
export interface ProviderContext {
  /**
   * The instance configuration, as the provider should apply it: the stored one, with its
   * harness home (P300) already put in `env` under the kind's own variable.
   */
  config: ProviderInstanceConfig;
  /** A private state directory for this instance, under the hirdd home. */
  stateDir: string;
  /** The target writer for authoritative provider state. */
  persistence?: import("../util/persist.js").Persistence;
  /** Opens durable observation coverage before the harness can publish to this adapter. */
  openIngress?: (store: string) => Promise<import("./ingress.js").IngressSource>;
  decodeBudget?: import("./ingress-byte-stream.js").DecodeBudget;
  /** The hirdd home directory (`~/.hird`, or `HIRD_HOME`). */
  home: string;
  /**
   * The daemon's configured environment — the base a provider builds a harness's environment
   * from (the instance's own `config.env` goes on top). Providers never read `process.env`.
   */
  env: NodeJS.ProcessEnv;
  /** Stores a harness result image on this target and supplies a transcript reference. */
  storeToolImage?: StoreToolImage;
  /** Diagnostic log. Never message content. */
  log(line: string): void;
}

/** One provider kind. Registered with `ProviderRegistry.registerKind`. */
export interface ProviderFactory {
  /** The open kind string (`codex`, `claude`, `fake`). */
  kind: string;
  /** Whether an implicit default instance of this kind exists without configuration. */
  implicit(env: NodeJS.ProcessEnv): boolean;
  create(ctx: ProviderContext): HarnessProvider;
  /**
   * The kind's harness home (P300), when it has one the user may set: the registry then
   * offers `configurableHome` and maps the instance's `home` to `variable`.
   */
  home?: HarnessHome;
}

/** Where a kind keeps its configuration, sessions and sign-in (P300). */
export interface HarnessHome {
  /** The environment variable that names it (Codex: `CODEX_HOME`). */
  variable: string;
  /** The harness's own default when nothing names it, from the given environment. */
  defaultHome(env: NodeJS.ProcessEnv): string;
  /** The store identity key a home leads to — the same key the provider's probe reports. */
  storeKey(home: string): string;
}
