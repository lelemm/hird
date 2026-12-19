import { recordCount, recordTime } from "../util/load.js";
import { HistoryReader } from "./history-reader.js";
import { recoveryJson, RecoveryError, recoveryObject } from "../util/recovery.js";
import { incomingBytes, StorageBackpressure, type InputAdmission, type Persistence } from "../util/persist.js";
import { Troubleshooter } from "./troubleshoot.js";
import { HarnessMaintenance } from "./maintenance.js";
import { BtwBroker } from "./btw.js";
import type { BtwAccess, BtwPromoteParams, BtwPromoteResult, BtwSendParams, BtwSnapshot, BtwStartParams } from "../protocol/generated/types.js";

import { chooseWorkerMode, exceeds, neverAsks } from "../mesh/modes.js";
import { scheduledWakeFrame, scheduledWakeId } from "../mesh/format.js";
import { BRIDGE_DISCONNECTED } from "../mesh/link.js";
import { hasQuestionReceipt, saveQuestionReceipt } from "../mesh/question-receipt.js";
import { answersByQuestion, validateQuestionAnswers } from "../mesh/user-questions.js";
import type { ThreadPlanDecideParams, ThreadPlanReadParams, ThreadPlanSetParams, ThreadPlansResult, ThreadSetModeParams } from "../protocol/generated/types.js";
import { Terminals } from "./terminals.js";
import { VoiceSessions } from "../voice/sessions.js";
import { MAX_SDP_BYTES, VoiceCalls } from "../voice/calls.js";
import { isLanguageTag } from "../voice/language.js";
import { DeletedQuestions } from "./deleted-questions.js";
import { Channels } from "./channels.js";
import { RetentionJournal, type DeleteEvidence } from "./retention.js";
import type { HousekeepingCommandRef, HousekeepingReserveParams, HousekeepingStatusParams, HousekeepingStatusResult, ThreadFamilyApplyParams, ThreadFamilyApplyResult } from "../protocol/generated/types.js";
import { applyFamilyArchive, commitFamilyDelete, familyArchiveStatus, renewFamilyArchive, reserveFamilyArchive, type FamilyArchiveHooks } from "./retention-run.js";
import { windowsHostDiskUnmeasured } from "./retention-space.js";
import type { ConnectionView } from "../protocol/connection.js";
// The session core: threads, journals, requests, control, the dispatcher, and the index —
// everything between the providers and the connected clients. It knows no protocol version
// and no wire encoding; client.ts turns its results into responses.

import * as fs from "node:fs";
import * as path from "node:path";
import type {
  InterruptedTurn,
  AutomaticResolution,
  ControlChangedEvent,
  DiagnosticsGetResult,
  InputPart,
  Item,
  JournalPosition,
  ModelId,
  MessageSource,
  ProviderDescriptor,
  QuestionRequest,
  RequestResolution,
  RequestResponse,
  ThreadEffective,
  ThreadEvent,
  ThreadFamilyAction,
  ThreadFamilyForecastParams,
  ThreadFamilyForecastResult,
  ThreadFamilyMember,
  ThreadForkParams,
  ThreadForkPreviewParams,
  ThreadForkPreviewResult,
  ThreadForkResult,
  ThreadReadParams,
  ThreadReadResult,
  ThreadStartParams,
  ThreadCompactParams,
  ThreadStartResult,
  ThreadSubscribeResult,
  ThreadSummary,
  TurnId,
  TurnOrigin,
  TurnStartParams,
  TurnStartResult,
  RequestDismissParams,
  RequestRespondParams,
  TurnSteerParams,
  TurnInterruptParams,
  UploadPresence,
  Capability,
  ItemReadResult,
  Project,
  RepoLocation,
  WorktreeBranchesResult,
  WorktreeCreateResult,
  WorktreeListResult,
  TargetBrowserListResult,
  TargetBrowserPairResult,
  TargetBrowserThreadState,
  TargetBrowserCastParams,
  TargetBrowserSuggestParams,
  TargetBrowserSuggestResult,
  TargetBrowserInputParams,
  BrowserAction,
  ThreadForkOnlyParams,
  ThreadForkOnlyResult,
  ThreadUpdateParams,
  ThreadUpdateResult,
  ThreadMoveParams,
  ThreadMoveResult,
  ThreadPlacement,
  DiscoveryCaps,
  DiscoveryCapsParams,
  DiscoveryCapsResult,
  ThreadHold,
  ThreadLookupParams,
  ThreadLookupResult,
  ThreadOlderParams,
  ThreadOlderResult,
  QueuedMessage,
  QueueChange,
  TurnStartOutcome,
} from "../protocol/generated/types.js";
import { METHODS } from "../protocol/generated/constants.js";
import { canonical, cutUtf16 } from "../protocol/json.js";
import { RpcError } from "../protocol/rpc.js";
import { hirdOwnedRequest, InputOutcomeUnknown, PeerInputDenied } from "../providers/types.js";
import { NativeHistoryMissing, SideChatRefused } from "../providers/types.js";
import type { ExternalControl, HarnessProvider, MeshInputMessage, MeshToolResult, RaisedRequest, NativeArchiveMember, NativeDeleteMember, NativeId, NativeThreadInfo, ProviderEvent, ProviderFactory, ProviderInput, StartThreadParams, TurnOverrides } from "../providers/types.js";
import { CompactionUnconfirmed } from "../providers/types.js";
import { ProviderRegistry, type Instance, type ProviderEventBinding } from "../providers/registry.js";
import { ProviderIngress, type CoverageGap } from "../providers/ingress.js";
import { DecodeBudget } from "../providers/ingress-byte-stream.js";
import type { Positioned } from "../providers/ingress-log.js";
import { withoutSkillCatalog } from "../providers/markup.js";
import { restoreGeneratedImage } from "../providers/codex/mapping.js";
import { Emitter } from "../util/emitter.js";
import { ensureDir, nowIso, randomId, sha256Hex, syncDirectory, writeCompleteSync } from "../util/fsx.js";
import { GenerationClosed } from "../util/generation.js";
import { OUTPUT_HEAD_BYTES, Projection, applyDelta, clone, coversHookFeedback, hookCount, incrementHookCount, utf8Head, wakeScheduleAnchor } from "./items.js";
import { generateThreadTitle } from "./thread-title.js";
import { CommandExplanations } from "./command-explanations.js";
import { Journal, lastSeqOf, type JournalEntry, type JournalOptions, type WakeNotice, isWakeSchedule } from "./journal.js";
import { NotActed, OpLog, type Reconciler } from "./ops.js";
import { PendingWriteUncertain } from "./pending-ledger.js";
import { ThreadIndex, type Holder, type IndexCheckpoint } from "./thread-index.js";
import { ThreadRuntime, threadDirName, type Driver, type MeshPermissionDecision, type OutputTrack, type PlacementRecord, type QueuedEntry, type QuestionDismissStop, type RequestRecord, type ThreadRecord, type Work } from "./thread.js";
import { UploadStore } from "./uploads.js";
import { HANDOFF_ITEM_BYTES, boundTranscript, cutoffTurn, itemsThrough, preamble, previewOf, renderTranscript, type AttachmentLookup, type RenderedTranscript } from "./handoff.js";
import { iconRepoIdentity } from "./project-icon-identity.js";
import { normaliseRemote, projectFolder } from "./fsinfo.js";
import { GitStatusStore, gitRunner, resolveRepo, type GitRunner } from "./git.js";
import { createWorktree, listBranches, listWorktrees, WORKTREE_ADD_TIMEOUT_MS, type CreateFailure } from "./worktrees.js";
import { ProjectStore, isProjectDefaultTier, matchProject, projectRefFor, userProjectRef } from "./projects.js";
import { TargetBrowserService } from "../browser/service.js";
import { FolderTrust } from "./trust.js";
import { Limiter } from "../util/exec.js";
import { loadLaunchHook, type LaunchIdentity } from "./worker-launch.js";

export const PAGE_MAX_BYTES = 64 * 1024;
export const ITEM_READ_MAX = 512 * 1024;
const SNAPSHOT_TTL_MS = 10 * 60 * 1000;
/** A running turn's items refresh its last activity at most this often (sidebar age). */
const ACTIVITY_TOUCH_MS = 30_000;
/** The longest a stop waits for git status computations in flight. */
const CLOSE_GIT_WAIT_MS = 2000;
const PROVIDER_DISPOSE_WAIT_MS = 5000;

/** Whether `p` settled within `ms` (it is not cancelled either way). */
async function within(p: Promise<unknown>, ms: number): Promise<boolean> {
  let timer: NodeJS.Timeout | undefined;
  const late = new Promise<false>((resolve) => {
    // Not unref'd: the stop itself keeps the process alive until it has finished.
    timer = setTimeout(() => resolve(false), ms);
  });
  try {
    return await Promise.race([p.then(() => true as const), late]);
  } finally {
    clearTimeout(timer);
  }
}
const SNAPSHOT_MAX = 64;
/** An idle thread's journal records leave memory after this long unused (lazy-journals). */
export const DEFAULT_JOURNAL_IDLE_MS = 60_000;
/** At most this many idle journals keep their records in memory, the most recently used. */
export const DEFAULT_JOURNAL_RESIDENT_MAX = 16;
/** A journal used this recently is never unloaded, whatever the count. */
const JOURNAL_MIN_RESIDENT_MS = 2_000;
const REQUEST_STORAGE_RETRY_MS = 500;
/** How long a `now` delivery waits for an interrupted turn to end before giving up. */
const NOW_INTERRUPT_WAIT_MS = 5000;
/** A running turn whose harness has no such turn (its process is gone), as it is ended. */
const LOST_TURN = "the harness is not running this turn: its process ended without saying so. HIRD ended the turn; nothing was sent again";
const LOST_TURN_STOPPED = "its harness was no longer running the turn (its process had ended), so HIRD ended it";
/** Summaries of older conversations handed out by `thread/older`, so their ids work. */
const OLDER_MEMO_MAX = 5000;
const DEFAULT_CAPS: DiscoveryCaps = { autoDiscover: true, enabled: true, maxAgeDays: 30, maxThreads: 50 };

export interface CoreOptions {
  persistence: Persistence;
  home: string;
  env: NodeJS.ProcessEnv;
  factories: ProviderFactory[];
  log: (line: string) => void;
  /** Delta coalescing: flush after this long… */
  coalesceMs: number;
  /** …or once this many bytes are pending. */
  coalesceBytes: number;
  /** Overrides `ACTIVITY_TOUCH_MS`. */
  activityTouchMs?: number;
  journal: JournalOptions;
  /** Unload an unpinned journal's records after this long unused; 0 keeps every journal loaded. */
  journalIdleMs?: number;
  /** Idle journals kept loaded beyond that, most recently used first. */
  journalResidentMax?: number;
  /** The previous daemon stopped cleanly. */
  cleanStart: boolean;
  indexCheckpoint?: unknown;
  tempDir?: string;
  /** The slow git-status refresh for watched checkouts; 0 turns it off. */
  gitRefreshMs?: number;
  /**
   * How often a thread shown in use elsewhere (or, while a client watches it, of uncertain
   * holder) is asked about again (P386). 0: never.
   */
  controlRefreshMs?: number;
  /** How long "Interrupt and take over" waits for the holder to go idle (P387). */
  takeOverWaitMs?: number;
  /** At most this many git computations at once. */
  gitConcurrency?: number;
}

export const DEFAULT_GIT_REFRESH_MS = 120_000;
/** The in-use re-check (P386): a few seconds, so a holder leaving shows on its own. */
export const DEFAULT_CONTROL_REFRESH_MS = 3_000;
/**
 * The longest `ThreadSummary.preview`, in characters (P619). A harness's native preview can be
 * a whole first prompt (Codex: tens of kilobytes); the sidebar and the agent rows show one
 * line of it, and every index change carries the summary to every attached window.
 */
export const PREVIEW_MAX_CHARS = 200;

/** `text` cut to at most `PREVIEW_MAX_CHARS` characters (code points), never splitting one. */
export function capPreview(text: string): string {
  if (text.length <= PREVIEW_MAX_CHARS) return text;
  const chars = Array.from(text);
  return chars.length <= PREVIEW_MAX_CHARS ? text : chars.slice(0, PREVIEW_MAX_CHARS).join("").trimEnd();
}
/** "Interrupt and take over" waits this long for the holder's turn to end (P387). */
export const TAKE_OVER_WAIT_MS = 30_000;

/** What the core needs from a connected client. */
export interface ClientLink {
  readonly key: string;
  readonly host: string | null;
  notify(method: string, params: unknown): void;
  /** New journal entries exist for a thread. */
  wake(threadId: string): void;
  /** A snapshot of `threadId` valid at `position` was handed to this client. */
  onSnapshot(threadId: string, position: JournalPosition): void;
  /** Whether this client is subscribed to a thread (git status is refreshed only for those). */
  isSubscribed?(threadId: string): boolean;
}

interface Snapshot {
  id: string;
  threadId: string;
  items: Item[];
  position: JournalPosition;
  at: number;
}

interface CommittedThreadView {
  summary: ThreadSummary;
  holder: Holder;
  activeTurn: TurnId | null;
  takeOverBlocked?: string;
  effective: ThreadEffective | null;
  queued: QueuedMessage[];
}

// ── Dashboards wiring (docs/19-dashboards.md) ──────────────────────────────────────────
/** What the dashboards (`./dashboards.ts`) hear from the session core. */
export interface CoreDashboardHooks {
  /** The dashboard paragraph of the mesh block, sent with a dashboard thread's first message. */
  startText(): string;
  /** The user's answer to a `dashboardAccess` request (from a client only). */
  answerAccess(rt: ThreadRuntime, rec: RequestRecord, response: RequestResponse, client: ClientLink): Promise<void>;
  /** A dashboard thread was forked: the fork gets a copy of the spec and no values. */
  forked(src: ThreadRuntime, dest: ThreadRuntime): void;
  /** The thread was archived or deleted: its dashboard and values go. */
  threadRemoved(threadId: string): void;
}

// ── Agent mesh wiring (WP7) ──────────────────────────────────────────────────────────────
/**
 * What the agent mesh (`../mesh/`) hears from the session core. Every call site is guarded
 * (`this.mesh?.…`): the core works the same without a mesh.
 */
export interface CoreMeshHooks {
  /** Attach bounded catalog discovery to provider input, leaving the visible message intact. */
  catalogInput?(threadKey: string, text: string, origin: TurnOrigin, continuation: boolean): Promise<string>;
  /** A turn began (journaled already). */
  turnStarted(rt: ThreadRuntime, turnId: TurnId, origin: TurnOrigin): void | Promise<void>;
  /** Record which messages started a turn, before its opening is committed. */
  turnInput(rt: ThreadRuntime, turnId: TurnId, items: Item[]): void | Promise<void>;
  /**
   * A person gave the thread input — a message (started, queued, sent now, steered) or an
   * answer to one of its requests — before it is acted on (D164).
   */
  humanInput?(rt: ThreadRuntime): void | Promise<void>;
  /** A schedule's run continues `rt` (P627): its root gets the usual budget again. */
  scheduledRun?(rt: ThreadRuntime): void | Promise<void>;
  /** The user started `rt` to orchestrate these threads: record them as its contacts. */
  startPeers?(rt: ThreadRuntime, peers: string[]): Promise<void>;
  /** A committed composer queue change may unblock a waiting turn. */
  userMessageQueued?(rt: ThreadRuntime): void;
  /** Store any automatic reports before closing the turn in the journal. */
  turnFinishing(rt: ThreadRuntime, turnId: TurnId, status: string, error: string | null): Promise<void>;
  /** A turn ended (journaled already), before queued work is dispatched. */
  turnCompleted(rt: ThreadRuntime, turnId: TurnId, at: string): void | Promise<void>;
  cancelWake?(rt: ThreadRuntime, wakeId?: string): void;
  checkWakeEligibility?(rt: ThreadRuntime): void;
  /** The thread's turn stopped on its usage limit; wake it at `resetsAt` (ms, P630). */
  limitReached?(rt: ThreadRuntime, resetsAt: number): void;
  /** Recovers durable mesh items missing from the retained journal. */
  transcriptItems(rt: ThreadRuntime, includeNotices: boolean): Item[];
  /** An item reached its final state. */
  itemCompleted(rt: ThreadRuntime, item: Item): void;
  /** A request was raised and journaled. */
  requestRaised(rt: ThreadRuntime, rec: RequestRecord): void;
  /** Adds the mesh's relationships to a summary. */
  decorate(rt: ThreadRuntime, summary: ThreadSummary): void;
  /** Answers a `browserPermission` request (P680). */
  respondBrowser?(rt: ThreadRuntime, rec: RequestRecord, response: RequestResponse, client: ClientLink): Promise<void>;
  /** Answers a request the mesh raised (`meshPermission`). */
  respond(rt: ThreadRuntime, rec: RequestRecord, response: RequestResponse, client: ClientLink): Promise<void>;
  applyPermissionDecision?(rt: ThreadRuntime, decision: MeshPermissionDecision): void | Promise<void>;
  /** The thread's summary changed. */
  stateChanged(rt: ThreadRuntime): void;
  /** The thread is about to be forgotten (deleted). */
  threadRemoved(rt: ThreadRuntime): void | Promise<void>;
  /** Whether the thread is part of a live orchestration (never cut by the discovery caps). */
  keeps?(rt: ThreadRuntime): boolean;
  /** The thread's hold was released (a message from its stopper, or the user). */
  holdReleased?(rt: ThreadRuntime): void;
  /** How the mesh names the thread's machine and the thread itself (a handoff's preamble). */
  whereIs?(rt: ThreadRuntime): { target: string; address: string };
  selfName?(): string;
  /** The mesh address of a thread on this target (a harness sub-agent's `spawnedBy`, D151). */
  addressOf?(threadId: string): string;
  /** Durable direct mesh parent, if any. */
  planExitParent?(rt: ThreadRuntime): string | null;
  /** The source's direct mesh children, including children on other targets. */
  childrenOf?(rt: ThreadRuntime): readonly string[];
  /** Verified ownership, independent of display-only native parent attribution. */
  retentionParent?(rt: ThreadRuntime): string | null;
  /** Work already accepted by the mesh that would be affected by retention. */
  retentionBlocker?(rt: ThreadRuntime, unsettledSenders: ReadonlySet<string>, action: ThreadFamilyAction): string | null;
  retentionUnsettledSenders?(): ReadonlySet<string>;
  standaloneDeleteBlocker?(): string | null;
  deleteAdmissionBlocker?(addresses: readonly string[]): string | null;
}

/**
 * Capabilities a harness's own sub-agent (D151) never has in HIRD while it is read-only:
 * everything that would make HIRD a second writer, or change it in the harness.
 */
const SUBAGENT_WRITES: ReadonlySet<Capability> = new Set<Capability>([
  "voiceCall",
  "threadResume",
  "threadFork",
  "threadForkAtTurn",
  "threadRename",
  "threadArchive",
  "threadDelete",
  "threadTakeOver",
  "threadTakeOverInterrupt",
  "threadMove",
  "threadMoveWorkingDirectory",
  "interrupt",
  "steer",
  "compact",
  "rewindConversation",
  "rewindFiles",
  "modes",
  "modelSwitch",
  "effortSwitch",
  "fastMode",
  "ultrafastMode",
  "meshTools",
]);

/** How many threads one **Orchestrate these agents** start may name as contacts. */
const MAX_START_PEERS = 64;

const METADATA_PENDING = "Codex thread metadata is not available yet.";

/** The thread state a sub-agent's harness status stands for while HIRD runs no turn of it. */
function subagentState(status: string | undefined): ThreadSummary["state"] | null {
  if (status === "running") return "running";
  if (status === "completed") return "done";
  if (status === "failed") return "failed";
  return null;
}

/** Agent-originated input for the dispatcher (the mesh's entry point). */
export interface AgentDispatch {
  /** The input the turn starts with (e.g. a framed agent message). */
  input: InputPart[];
  overrides?: TurnOverrides;
  /** Durably record the intent before the harness is asked. */
  beforeStart?: () => void | Promise<void>;
  /** Check eligibility and persist intent immediately before calling the provider. */
  beforeHandoff?: () => void;
  /** The harness accepted the turn: record its id. */
  onStarted?: (turnId: TurnId) => void | Promise<void>;
  /** The harness refused or failed. The dispatch is not retried automatically. */
  onFailed?: (error: Error) => void | Promise<void>;
  /** Items journaled at the turn's start instead of a user message (`meshReceived`). */
  journalItems?: Item[];
  /** The agent messages, sender and body apart, for the provider. */
  mesh?: MeshInputMessage[];
}

export interface DispatchHandle {
  /** Resolves with the turn id once dispatched; rejects if the harness refused. */
  readonly started: Promise<TurnId>;
  /** Removes it from the queue if it has not been dispatched yet. */
  cancel(): boolean;
}

function controlFor(holder: Holder, clientKey: string): { control: ThreadSummary["control"]; controlHolder: string | null } {
  if (holder.external) return { control: "external", controlHolder: holder.external };
  if (holder.driver) {
    return holder.driver === clientKey
      ? { control: "mine", controlHolder: null }
      : { control: "otherClient", controlHolder: holder.driverHost ?? "another HIRD client" };
  }
  return { control: "free", controlHolder: null };
}

const NOW_WHILE_ASKING = "an approval or other request is waiting; a message can only be queued now";

/** The turn started and not ended, from the journal's last turn boundary (`Journal.findLastEvent`). */
function openTurnOf(last: JournalEntry | undefined): { turnId: TurnId; origin: TurnOrigin | null } | null {
  const ev = last?.event;
  if (ev?.type === "turnStarted") return { turnId: ev.turnId, origin: (ev.origin as TurnOrigin | undefined) ?? null };
  return null;
}

function sleepMs(ms: number): Promise<void> {
  return new Promise((r) => setTimeout(r, ms));
}

/**
 * The fixed note at the start of the first turn after a `thread/move` changed the working
 * directory (D144). Only the harness receives it; the transcript shows the message as sent.
 */
export function movedNote(from: string, to: string): string {
  return `[HIRD] Your working directory is now ${to}. It was ${from}; paths earlier in this conversation refer to that folder.\n\n---\n\n`;
}

/**
 * Threads by their harness id within an instance. Two stores of one instance (its home or
 * socket changed, P10/P300) may use the same harness id; the thread of the store the instance
 * leads to now wins, then one bound before its store was known.
 */
class NativeIndex {
  private map = new Map<string, Array<{ store: string | null; id: string }>>();

  private key(instance: string, native: string): string {
    return `${instance}\u0000${native}`;
  }

  set(instance: string, store: string | null, native: string, id: string): void {
    const k = this.key(instance, native);
    const list = (this.map.get(k) ?? []).filter((e) => e.id !== id && e.store !== store);
    list.push({ store, id });
    this.map.set(k, list);
  }

  /** With the instance's store unknown (`now` null), any; else only one of that store, or unbound. */
  get(instance: string, native: string, now: string | null, exact = false): string | undefined {
    const list = this.map.get(this.key(instance, native)) ?? [];
    if (exact) return list.find((e) => e.store === now)?.id;
    if (now === null) return list.at(-1)?.id;
    return (list.find((e) => e.store === now) ?? list.find((e) => e.store === null))?.id;
  }

  has(instance: string, native: string, now: string | null): boolean {
    return this.get(instance, native, now) !== undefined;
  }

  delete(instance: string, native: string, id: string): void {
    const k = this.key(instance, native);
    const list = (this.map.get(k) ?? []).filter((e) => e.id !== id);
    if (list.length > 0) this.map.set(k, list);
    else this.map.delete(k);
  }
}

export function threadIdFor(kind: string, storeKey: string | null, instance: string, native: string): string {
  const basis = storeKey ? ["s", kind, storeKey, native] : ["i", instance, native];
  return `t_${sha256Hex(JSON.stringify(basis)).slice(0, 32)}`;
}

function createdThreadId(legacyId: string): string {
  const hash = legacyId.slice(2);
  // A UUIDv8 derived from the same immutable binding as the legacy id.
  const variant = ((Number.parseInt(hash[16]!, 16) & 3) | 8).toString(16);
  return `hird-${hash.slice(0, 8)}-${hash.slice(8, 12)}-8${hash.slice(13, 16)}-${variant}${hash.slice(17, 20)}-${hash.slice(20)}`;
}

function rpc(code: string, message: string, data?: unknown): RpcError {
  return new RpcError(code, message, data);
}

function notActed(code: string, message: string, data?: unknown): NotActed {
  return new NotActed(new RpcError(code, message, data));
}

type QuestionDismissal = { kind: "local" } | { kind: "decline"; send(): void | Promise<void> } | { kind: "stop"; turnId: TurnId };

type MeshQuestionAnswer = {
  answer: RequestResponse;
  handoff?: NonNullable<MeshToolResult["questionHandoff"]>;
};

export class Core {
  textSearch?: import("../search/service.js").TextSearch;
  private readonly historyReader = new HistoryReader();
  private readonly btw = new BtwBroker();
  private readonly btwPromotions = new Map<string, Set<string>>();
  private admissionStopped = false;
  private closing = false;
  private readonly dispatches = new Set<Promise<void>>();
  private readonly providerEvents = new Set<Promise<void>>();
  private providerDetachIssue?: string;
  private readonly providerTails = new Map<string, Promise<void>>();
  private readonly attachedJournals = new WeakSet<ThreadRuntime>();
  private readonly journalsDue = new Set<ThreadRuntime>();
  private journalMaintenance?: Promise<void>;
  private journalMaintenanceReady = false;
  private readonly commandRecoveryRuns = new Map<Instance, Promise<void>>();
  private readonly threadViews = new WeakMap<ThreadRuntime, CommittedThreadView>();
  private readonly journalPreviews = new WeakMap<ThreadRuntime, { text: string }>();
  private readonly deferredIndex = new WeakSet<ThreadRuntime>();
  private readonly scheduledIndex = new WeakSet<ThreadRuntime>();
  private readonly spoolFilesSeen = new WeakSet<ThreadRuntime>();
  private readonly spoolSweepDue = new Set<ThreadRuntime>();
  private readonly spoolSweepDeferred = new Set<ThreadRuntime>();
  private readonly spoolSizes = new Map<string, number>();
  private readonly spoolMeasuredAt = new WeakMap<ThreadRuntime, number>();
  private spoolSweep?: Promise<void>;
  private readonly turnBegins = new WeakMap<ThreadRuntime, { turnId: TurnId; committed: Promise<void>; settled: boolean; published: boolean }>();
  private readonly requestWrites = new WeakMap<ThreadRuntime, Promise<unknown>>();
  private readonly queueWrites = new WeakMap<ThreadRuntime, Promise<unknown>>();
  private readonly queueDeliveries = new WeakSet<ThreadRuntime>();
  private readonly requestConfirmations = new WeakMap<RequestRecord, Promise<void>>();
  private quiescing?: Promise<boolean>;
  private providerInputFailed = false;
  readonly troubleshooter: Troubleshooter;
  /** Sign in, update, restart a harness's daemon — on the user's click only (P633). */
  readonly maintenance: HarnessMaintenance;
  readonly terminals = new Terminals(() => this.uploads.allocateStream(), () => this.activity.emit());
  /** Voice input streams (docs/plan/voice.md). */
  readonly voice = new VoiceSessions(() => this.uploads.allocateStream());
  /** Voice calls (docs/plan/voice-call.md). */
  readonly calls = new VoiceCalls();
  readonly registry: ProviderRegistry;
  readonly commandExplanations: CommandExplanations;
  private readonly titleJobs = new AbortController();
  readonly index: ThreadIndex;
  readonly ops: OpLog;
  readonly retention: RetentionJournal;
  readonly channels: Channels;
  private readonly deletedQuestions: DeletedQuestions;
  readonly uploads: UploadStore;
  readonly projects: ProjectStore;
  /** The user's own browsers on this target, through HIRD's extension (P638). */
  readonly targetBrowser: TargetBrowserService;
  readonly gitStatus: GitStatusStore;
  /** Folder trust in the harnesses (D147). */
  readonly folderTrust: FolderTrust;
  readonly clients = new Set<ClientLink>();
  /**
   * Answers a `scheduleProposal` (P627): set by the daemon to its schedules. Throws `NotActed`
   * when nothing was saved, so a corrected answer is not stuck behind the operation id.
   */
  scheduleProposalAnswerer: ((rt: ThreadRuntime, rec: RequestRecord, response: RequestResponse, client: ClientLink) => Promise<void>) | null = null;
  /** Fires when running turns or pending requests change (idle tracking, hand-over). */
  readonly activity = new Emitter<void>();
  /** Fires with a thread id whenever a thread becomes held by hirdd and idle. */
  readonly heldAndIdle = new Emitter<string>();
  /** Fires with a checkout root whenever its git status changed (a commit, a push; the forge refreshes on it). */
  readonly gitChanged = new Emitter<string>();
  /** The agent mesh, when one is attached (WP7). */
  mesh: CoreMeshHooks | null = null;
  /** Dashboards (docs/19-dashboards.md), when attached: set by the daemon. */
  dashboards: CoreDashboardHooks | null = null;
  private threads = new Map<string, ThreadRuntime>();
  private readonly retentionAdmissions = new Map<string, number>();
  private readonly legacyRetention = new Set<string>();
  private readonly legacyNativeDeletes = new Set<string>();
  private readonly dismissingQuestions = new WeakSet<RequestRecord>();
  private readonly questionWaiters = new Map<RequestRecord, (result: MeshQuestionAnswer | null) => void>();
  private readonly acknowledgedQuestionAnswers = new WeakSet<RequestRecord>();
  private readonly meshAnswerWork = new WeakMap<RequestRecord, Promise<string | null>>();
  private readonly stopTimings = new WeakMap<ThreadRuntime, { turn: TurnId; invoked: number }>();
  private readonly approvalTimings = new WeakMap<RequestRecord, number>();
  /** Only observed changes with no durable copy are retained in memory here. */
  private readonly requestStorage = new Map<ThreadRuntime, { pending?: {
    record: RequestRecord; resolve(): void; reject(error: unknown): void;
  } }>();
  private requestStorageTimer: NodeJS.Timeout | undefined;
  private requestStorageWork?: Promise<void>;
  private closingRequestStorage = false;
  private readonly projectionReaders = new WeakMap<ThreadRuntime, Set<() => void>>();
  private readonly familyWork = new Set<Promise<unknown>>();
  private readonly reconcilingQueues = new WeakSet<ThreadRuntime>();

  private byNative = new NativeIndex();
  /** Harness sub-agents (D151) of each parent, by `nativeKey(instance, parent native)`: thread ids. */
  private subagentKids = new Map<string, Set<string>>();
  private snapshots = new Map<string, Snapshot>();
  private pendingStarts = new Map<string, number>();
  private threadCreations = new Map<string, Promise<ThreadRuntime>>();
  private threadOpenings = new WeakMap<ThreadRuntime, { wait: Promise<void>; release: () => void }>();
  private readonly discoveryScans = new Map<string, Promise<void>>();
  private readonly ingressStarts = new Map<string, Set<() => void>>();
  private readonly providerGapNotices = new Set<string>();
  private providerIngress?: ProviderIngress;
  private readonly arrivingRequests = new WeakMap<ThreadRuntime, number>();
  private readonly providerDecode = new DecodeBudget();
  private buffered = new Map<string, Array<{ event: ProviderEvent; admission: InputAdmission; binding: ProviderEventBinding }>>();
  private readonly pressureReported = new Set<string>();
  private metadataReads = new WeakMap<ThreadRuntime, { pending: Promise<void> | null; failedAt?: number }>();
  private readonly threadsDir: string;
  private readonly git: GitRunner;
  /** For `git worktree add`, which checks out a whole tree. */
  private readonly longGit: GitRunner;
  private readonly gitLimiter: Limiter;
  private readonly repoLookups = new Map<string, Promise<RepoLocation | null>>();
  private gitTimer: NodeJS.Timeout | null = null;
  private controlTimer: NodeJS.Timeout | null = null;
  private journalIdleTimer: NodeJS.Timeout | null = null;
  private controlTicking = false;
  /** `thread/older` results, by thread id: what is needed to bring one in when it is opened. */
  private olderMemo = new Map<string, { instance: string; store: string | null | undefined; info: NativeThreadInfo }>();
  private caps: DiscoveryCaps;
  private readonly capsFile: string;
  /** Harness sessions the user deleted from HIRD only (D110): discovery leaves them out. */
  private readonly forgottenFile: string;
  private readonly standaloneDeleted = new Set<string>();
  private forgotten: Set<string>;
  /** Threads the host keeps (`thread/keep`): never cut by the discovery caps. */
  private kept = new Set<string>();
  private readonly keepFile: string;

  constructor(readonly opts: CoreOptions) {
    this.threadsDir = path.join(opts.home, "threads");
    ensureDir(this.threadsDir);
    syncDirectory(opts.home);
    this.uploads = new UploadStore(opts.tempDir, undefined, opts.persistence);
    this.registry = new ProviderRegistry(opts.home, opts.env, opts.log, (id) => this.clearInstanceCommands(id),
      (bytes, name) => this.storeToolImage(bytes, name), opts.persistence,
      (instance, store) => this.providerIngress!.source(instance, store), this.providerDecode);
    for (const f of opts.factories) this.registry.registerKind(f);
    this.index = new ThreadIndex(opts.home, opts.persistence);
    this.retention = new RetentionJournal(opts.home, opts.log, Date.now,
      () => opts.persistence.assertWritable("housekeeping/ops/thread-family.jsonl"));
    this.deletedQuestions = new DeletedQuestions(opts.home, request => {
      this.broadcast("inbox/updated", { request });
      this.activity.emit();
    }, opts.log, opts.persistence);
    this.channels = new Channels(opts.home, {
      thread: (id, nativeThreadId) => {
        const rt = id ? this.threads.get(id) : this.threadForDialog(nativeThreadId);
        return rt && !rt.deleted ? { id: rt.id, turnId: rt.activeTurn ?? "" } : undefined;
      },
      publishThread: async (threadId, item, started) => {
        const rt = this.threads.get(threadId)!;
        await this.appendDurable(rt, { type: started ? "itemStarted" : "itemUpdated", item });
      },
      threadChanged: (threadId) => {
        const rt = this.threads.get(threadId);
        if (rt && !rt.deleted) this.updateIndex(rt);
      },
      broadcast: (method, params) => this.broadcast(method, params),
      activity: () => setImmediate(() => this.activity.emit()),
      log: opts.log,
    }, opts.persistence, this.uploads);
    syncDirectory(opts.home);
    this.projects = new ProjectStore(path.join(opts.home, "projects.json"), opts.persistence);
    this.targetBrowser = new TargetBrowserService({ home: opts.home, env: opts.env, log: opts.log, broadcast: (m, p) => this.broadcast(m, p) });
    this.folderTrust = new FolderTrust(path.join(opts.home, "folder-trust.json"), opts.log, opts.persistence);
    this.git = gitRunner(opts.env);
    this.longGit = gitRunner(opts.env, WORKTREE_ADD_TIMEOUT_MS);
    this.gitLimiter = new Limiter(Math.max(1, opts.gitConcurrency ?? 2));
    this.gitStatus = new GitStatusStore(path.join(opts.home, "git-status.json"), this.git, this.gitLimiter, (root) => this.onGitChanged(root), opts.persistence);
    this.registry.onEvent((instance, event, binding) => this.onProviderEvent(instance, event, binding));
    this.commandExplanations = new CommandExplanations(this.registry);
    this.troubleshooter = new Troubleshooter(this.registry);
    this.maintenance = new HarnessMaintenance({
      registry: this.registry,
      interrupts: (instance) => this.maintenanceInterrupts(instance),
      broadcast: (method, params) => this.broadcast(method, params),
      reprobe: async (instance) => {
        await this.registry.probe(instance);
        const i = this.registry.get(instance);
        if (i) await this.scanInstance(i);
      },
      log: opts.log,
    });
    this.registry.onDescriptor((d) => {
      this.broadcast("provider/updated", { provider: d });
      if (this.journalMaintenanceReady && !this.admissionStopped) {
        const instance = this.registry.get(d.instance);
        if (instance) void this.recoverInstanceCommands(instance);
      }
      const hasCall = d.capabilities?.includes("voiceCall") === true;
      for (const rt of this.allThreads()) {
        if (rt.record.instance !== d.instance || !rt.effective
          || (rt.record.metadataPending || this.subagentReadOnly(rt))
          || (rt.effective.capabilities ?? []).includes("voiceCall") === hasCall) continue;
        void this.computeEffective(rt).then((effective) => {
          if (!this.closing && !rt.deleted) this.append(rt, { type: "settingsChanged", effective });
        });
      }
    });
    this.capsFile = path.join(opts.home, "discovery.json");
    const discovery = recoveryJson<{ caps?: Partial<DiscoveryCaps> }>(this.capsFile);
    if (discovery !== undefined && (!recoveryObject(discovery) || (discovery.caps !== undefined && !recoveryObject(discovery.caps)))) {
      throw new RecoveryError(this.capsFile, "invalid discovery settings");
    }
    this.caps = { ...DEFAULT_CAPS, ...discovery?.caps };
    this.forgottenFile = path.join(opts.home, "forgotten.json");
    const forgotten = recoveryJson<{ natives?: string[]; deleted?: string[] }>(this.forgottenFile);
    if (forgotten !== undefined && (!recoveryObject(forgotten)
      || [forgotten.natives, forgotten.deleted].some(ids => ids !== undefined
        && (!Array.isArray(ids) || ids.some(id => typeof id !== "string"))))) {
      throw new RecoveryError(this.forgottenFile, "invalid forgotten-thread list");
    }
    this.forgotten = new Set(forgotten?.natives);
    for (const key of forgotten?.deleted ?? []) this.standaloneDeleted.add(key);
    this.keepFile = path.join(opts.home, "keep.json");
    const keep = recoveryJson<{ threadIds: string[] }>(this.keepFile);
    if (keep !== undefined && (!recoveryObject(keep) || !Array.isArray(keep.threadIds) || keep.threadIds.some((id) => typeof id !== "string"))) {
      throw new RecoveryError(this.keepFile, "invalid retained thread list");
    }
    this.kept = new Set(keep?.threadIds);
    this.ops = new OpLog(path.join(opts.home, "ops.jsonl"), opts.persistence,
      (method, opId, previous) => this.reconcileQueueOperation(method, opId, previous), !opts.cleanStart);
  }

  // ── Start-up ───────────────────────────────────────────────────────────────────────────

  async start(): Promise<void> {
    await this.ops.ready;
    const ingress = await ProviderIngress.open(this.opts.home, (record, live) => this.applyIngress(record, live), this.opts.log,
      (gap) => this.showProviderGap(gap));
    this.providerIngress = ingress;
    this.opts.journal.appliedIngress = () => ingress.storage.progress.applied;
    this.loadThreads();
    for (const rt of this.threads.values()) this.enableJournalMaintenance(rt);
    if (![...this.threads.values()].some(rt => rt.journal?.needsInheritedSeal)) {
      await this.index.restore(this.opts.indexCheckpoint);
    }
    for (const id of this.index.ids()) if (!this.threads.has(id)) this.index.remove(id);
    for (const rt of this.threads.values()) await this.rememberSubagentParent(rt);
    this.registry.load();
    await ingress.drain();
    await this.registry.probe();
    await this.reconcileAfterRestart();
    for (const gap of ingress.gaps) this.showProviderGap(gap);
    await this.channels.restore();
    await this.targetBrowser.start().catch(error => this.opts.log(`target browser: ${(error as Error).message}`));
    await this.scanAll();
    // Recover independently of turn state; the provider's inventory is authoritative.
    await Promise.all(this.registry.all().map(instance => this.recoverInstanceCommands(instance, true)));
    await ingress.settleAdmitted();
    await this.index.publish();
    this.journalMaintenanceReady = true;
    this.runJournalMaintenance();
    for (const rt of this.threads.values()) this.scheduleOutputSweep(rt);
    // Queued user messages are delivered with no window attached.
    for (const rt of this.allThreads()) {
      this.resumeMeshAnswers(rt);
      if (rt.userQueue.length > 0) this.pump(rt);
    }
    void this.refreshProjectRepos().catch((error) => this.opts.log(`could not refresh project repositories: ${error}`));
    // Resolve older records and retry previous misses in the background.
    for (const rt of this.allThreads()) if (!rt.record.repoResolved || !rt.record.repo) this.refreshProjectInBackground(rt);
    const every = this.opts.gitRefreshMs ?? DEFAULT_GIT_REFRESH_MS;
    if (every > 0) {
      this.gitTimer = setInterval(() => this.refreshWatchedGit(), every);
      this.gitTimer.unref();
    }
    const controlEvery = this.opts.controlRefreshMs ?? DEFAULT_CONTROL_REFRESH_MS;
    if (controlEvery > 0) {
      this.controlTimer = setInterval(() => void this.refreshHeldThreads(), controlEvery);
      this.controlTimer.unref();
    }
    const idleMs = this.opts.journalIdleMs ?? DEFAULT_JOURNAL_IDLE_MS;
    if (idleMs > 0) {
      this.journalIdleTimer = setInterval(() => this.unloadIdleJournals(), Math.min(30_000, Math.max(JOURNAL_MIN_RESIDENT_MS, idleMs / 2)));
      this.journalIdleTimer.unref();
    }
  }

  /**
   * Journals on demand (lazy-journals): a thread's records stay in memory only while it is in
   * use. Unloading is invisible to callers: the records are exactly the replay file, read again
   * on the next use. Returns how many journals were unloaded.
   */
  unloadIdleJournals(now = Date.now()): number {
    const idleMs = this.opts.journalIdleMs ?? DEFAULT_JOURNAL_IDLE_MS;
    if (idleMs <= 0 || this.admissionStopped || this.closing) return 0;
    const max = this.opts.journalResidentMax ?? DEFAULT_JOURNAL_RESIDENT_MAX;
    const idle = [...this.threads.values()].filter((rt) => rt.journal?.resident && !this.journalPinned(rt))
      .sort((a, b) => a.journal!.lastUsedAt - b.journal!.lastUsedAt);
    let resident = idle.length;
    let unloaded = 0;
    for (const rt of idle) {
      const unused = now - rt.journal!.lastUsedAt;
      if (unused < JOURNAL_MIN_RESIDENT_MS || (unused < idleMs && resident <= max)) break;
      if (!rt.journal!.unload()) continue;
      resident--;
      unloaded++;
      // The projection is rebuilt from the journal (and harness history) when it is next read.
      if (!rt.projectionLoading && !this.isOpen(rt)) rt.projection = null;
    }
    return unloaded;
  }

  /** In use: a turn, an open request, a subscriber, a write or maintenance in flight. */
  private journalPinned(rt: ThreadRuntime): boolean {
    return rt.deleted || rt.opening || !!rt.activeTurn || rt.dispatching || !!rt.compactDriver || !!rt.projectionLoading
      || rt.pendingDeltas.size > 0 || rt.flushTimer !== null || rt.outputs.size > 0
      || [...rt.requests.values()].some((r) => r.state !== "resolved" && r.state !== "dismissed" && r.state !== "expired")
      || this.requestStorage.has(rt) || this.journalsDue.has(rt) || this.deferredIndex.has(rt)
      || this.providerTails.has(this.nativeKey(rt.record.instance, rt.record.native)) || this.isOpen(rt);
  }

  /**
   * The in-use re-check (P386): every thread shown in use elsewhere, and every watched one
   * whose holder was uncertain, is asked about again, so the banner clears and Take over
   * enables on its own once the holder leaves or goes idle. All are asked at once: a provider
   * answers them from one look at the harness (Claude Code: one `claude agents`).
   */
  async refreshHeldThreads(): Promise<void> {
    if (this.admissionStopped || this.controlTicking) return;
    this.controlTicking = true;
    try {
      const due = this.allThreads().filter((rt) => {
        if (rt.deleted || this.subagentReadOnly(rt)) return false;
        if (rt.external.external) return true;
        return !!rt.external.uncertain && [...this.clients].some((c) => c.isSubscribed?.(rt.id));
      });
      await Promise.all(due.map((rt) => this.refreshExternal(rt).catch(() => undefined)));
    } finally {
      this.controlTicking = false;
    }
  }

  private loadThreads(): void {
    for (const name of fs.readdirSync(this.threadsDir)) {
      const dir = path.join(this.threadsDir, name);
      const file = path.join(dir, "thread.json");
      const record = recoveryJson<ThreadRecord>(file);
      if (record === undefined) {
        if (["runtime.json", "requests.json", "queue.json", "journal"].some((name) => fs.lstatSync(path.join(dir, name), { throwIfNoEntry: false }))) {
          throw new RecoveryError(file, "thread recovery data exists without its binding record");
        }
        continue;
      }
      if (!recoveryObject(record) || typeof record.id !== "string" || typeof record.instance !== "string"
        || typeof record.native !== "string" || typeof record.cwd !== "string") {
        throw new RecoveryError(file, "invalid thread record");
      }
      const rt = new ThreadRuntime(record, dir, this.opts.persistence);
      rt.loadRequests();
      rt.loadQueue();
      const runtime = rt.loadRuntime();
      if (runtime) {
        rt.activeTurn = runtime.activeTurn;
        rt.driver = runtime.driver;
        rt.turnOrigin = runtime.turnOrigin;
        rt.lastStatus = runtime.lastStatus;
        rt.context = runtime.context ?? null;
        rt.tokens = runtime.tokens ?? null;
        rt.runningCommands = (runtime.runningCommands ?? []).map(c => ({ ...c, canStop: false }));
        rt.recoveringCommands = rt.runningCommands.length > 0;
        rt.commandController = runtime.commandController;
        rt.commandInventoryPosition = runtime.commandInventoryPosition;
      }
      rt.legacyCommandInventory = runtime?.runningCommands === undefined;
      this.threads.set(record.id, rt);
      this.byNative.set(record.instance, record.storeKey, record.native, record.id);
      this.linkSubagent(rt);
      this.linkBtwPromotion(rt);
    }
  }

  private linkBtwPromotion(rt: ThreadRuntime): void {
    const origin = rt.record.btwOrigin;
    if (!origin) return;
    let linked = this.btwPromotions.get(origin);
    if (!linked) this.btwPromotions.set(origin, (linked = new Set()));
    linked.add(rt.id);
  }

  // ── Harness sub-agents (D151) ──────────────────────────────────────────────────────────

  /** Files a harness sub-agent under its parent conversation. */
  private linkSubagent(rt: ThreadRuntime): void {
    const parent = rt.record.nativeParent;
    if (!parent) return;
    const key = this.nativeKey(rt.record.instance, parent);
    let kids = this.subagentKids.get(key);
    if (!kids) this.subagentKids.set(key, (kids = new Set()));
    kids.add(rt.id);
    // Read-only from the start: listed as held by its parent, not only once it is opened.
    const readOnly = rt.record.subagent?.readOnly;
    if (readOnly) rt.external = { external: true, holder: "the agent that started it", takeOverBlocked: readOnly };
  }

  /** The parent conversation of a harness sub-agent, when HIRD knows it. */
  private subagentParent(rt: ThreadRuntime, record = rt.record): ThreadRuntime | undefined {
    const parent = record.nativeParent;
    if (!parent) return undefined;
    const id = this.byNative.get(record.instance, parent, record.storeKey);
    const p = id ? this.threads.get(id) : undefined;
    return p && !p.deleted && !p.committedRecord.metadataPending && p.committedRecord.storeKey === record.storeKey ? p : undefined;
  }

  private async rememberSubagentParent(rt: ThreadRuntime): Promise<void> {
    const parent = this.subagentParent(rt);
    if (!parent?.record.storeKey || parent.record.instance !== rt.record.instance || rt.record.nativeParentThreadId === parent.id) return;
    rt.record.nativeParentThreadId = parent.id;
    try {
      await rt.saveRecord(true);
    } catch (error) {
      // Attribution is optional. Keep the usable history and let the next ordinary
      // record write carry the in-memory address.
      this.opts.log(`thread ${rt.id}: could not save subagent ancestry: ${(error as Error).message}`);
    }
  }

  /** How many listed harness sub-agents a thread has. */
  private subagentCount(rt: ThreadRuntime): number {
    const kids = this.subagentKids.get(this.nativeKey(rt.record.instance, rt.record.native));
    if (!kids) return 0;
    let n = 0;
    for (const id of kids) {
      const k = this.threads.get(id);
      if (k && !k.deleted && this.index.get(id)) n++;
    }
    return n;
  }

  /**
   * The read-only reason of a harness sub-agent, as the provider stated it. Every sub-agent
   * is read-only unless its provider says it can be continued from HIRD (no harness can yet).
   */
  private subagentReadOnly(rt: ThreadRuntime): string | null {
    const sub = rt.record.subagent;
    if (!sub) return null;
    return sub.readOnly ?? null;
  }

  /** The mesh address of a thread here; without a mesh, the local form. */
  private addressHere(threadId: string): string {
    return this.mesh?.addressOf?.(threadId) ?? `local/${threadId}`;
  }

  /** Re-publishes every harness sub-agent's summary (the target's mesh address changed). */
  refreshSubagents(): void {
    for (const rt of this.threads.values()) if (!rt.deleted && rt.record.nativeParent) this.updateIndex(rt);
  }

  /** Turns and requests that were live when the previous daemon stopped. */
  private async reconcileAfterRestart(): Promise<void> {
    for (const rt of this.threads.values()) {
      const journal = rt.openJournal(this.opts.journal, false);
      await this.recoverQuestionDismissals(rt);
      // The journal can know a running turn the runtime file lost: a crash of the whole
      // machine loses what had not reached the disk yet. Its last turn started and not ended.
      if (!rt.activeTurn) {
        // Read backwards from the end: an unloaded journal stays unloaded when its last turn ended.
        const open = openTurnOf(journal.findLastEvent((event) => event.type === "turnCompleted" || event.type === "turnStarted"));
        if (open) {
          rt.activeTurn = open.turnId;
          rt.turnOrigin = open.origin;
        }
      }
      const turn = rt.activeTurn;
      // A durable ending wins over the runtime file, which may have survived a crash
      // between journaling the ending and clearing the runner.
      const ending = () => turn ? journal.entries().findLast(({ event }) => event.type === "turnCompleted" && event.turnId === turn)?.event : undefined;
      let end = ending();
      const knownOwn = turn && journal.entries().some(({ event }) => event.type === "turnStarted" && event.turnId === turn &&
        (event.origin === "user" || event.origin === "mesh" || event.origin === "hird" || event.origin === "harness")) ? turn : undefined;
      // Without positive ownership evidence, leave a cold Codex turn unclassified. A
      // native id on a different store can name a completely different conversation.
      const canProbe = rt.record.kind !== "codex" || knownOwn !== undefined;
      const running = turn && !end && canProbe ? await this.probeRunningTurn(rt, NOW_INTERRUPT_WAIT_MS, knownOwn) : undefined;
      if (turn && !end && rt.record.kind === "codex") {
        // A verified history probe can feed the ending through the normal provider lane.
        end = ending();
        if (end) await this.providerTails.get(this.nativeKey(rt.record.instance, rt.record.native));
      }
      const ended = turn !== null && rt.activeTurn === turn && (!!end || running === null);
      let interrupted = end?.type === "turnCompleted" && end.status.startsWith("interrupted");
      if (ended && !end && turn && [...rt.requests.values()].some(r => r.meshQuestion && r.turnId === turn && r.state === "pending")) {
        const provider = this.registry.get(rt.record.instance)?.provider;
        interrupted = (await provider?.wasTurnInterrupted?.(rt.record.native, turn, rt.record.storeKey ?? undefined).catch(() => false)) === true;
      }
      // Read only when a request needs it: most threads have none.
      let endingSet: Set<string> | undefined;
      const endings = { has: (turnId: string) => (endingSet ??= new Set(journal.entries().flatMap(({ event }) =>
        event.type === "turnCompleted" ? [event.turnId] : []))).has(turnId) };
      // A saved answer or an accepted Stop can outlive the runtime and the
      // original turn's journal prefix. A definitive provider probe is evidence;
      // a missing local runner or a disconnected provider is not.
      const stranded = [...rt.requests.values()].filter(r => r.state === "pending" && r.turnId
        && (r.dismissStop ? r.turnId !== turn : !turn && r.meshQuestion?.answerIntent && !r.providerRequestGone)
        && !endings.has(r.turnId));
      const observed = stranded.length && !turn ? await this.probeRunningTurn(rt, NOW_INTERRUPT_WAIT_MS) : running;
      for (const r of stranded) {
        if (observed !== null && (!r.dismissStop || !observed || observed === r.turnId)) continue;
        await this.editRequests(rt, async () => {
          if (r.state !== "pending" || rt.activeTurn !== turn) return;
          if (r.dismissStop) {
            await this.settleQuestionDismissal(rt, r, r.dismissStop.resolution);
            return;
          }
          const next: RequestRecord = { ...r, providerRequestGone: true };
          await this.saveObservedRequest(rt, next);
          Object.assign(r, next);
        });
      }
      const endingDismissals = new Set([...rt.requests.values()].flatMap(r =>
        r.state === "pending" && r.dismissStop && endings.has(r.dismissStop.turnId) ? [r.dismissStop.turnId] : []));
      for (const turnId of endingDismissals) await this.settleStoppedQuestionDismissals(rt, turnId);
      if (turn && rt.activeTurn === turn && running !== turn && !ended) {
        this.noticeItem(rt, "warning", "HIRD could not verify whether the previous turn is still running. It remains open.");
      }
      for (const r of rt.requests.values()) {
        if (r.state === "resolved" && (r.meshQuestion?.answerOp || r.recoveredQuestion?.followup)) {
          const visible = journal.itemStateAt(r.itemId, journal.headSeq);
          if (visible?.kind === "request" && visible.state !== "resolved") {
            await this.appendDurable(rt, { type: "requestChanged", itemId: r.itemId, requestId: r.requestId,
              state: "resolved", ...(r.resolution ? { resolution: r.resolution } : {}) });
          }
        }
        if (r.permissionDecision) {
          // A crash can preserve the prepared snapshot without reaching the resolution
          // journal. That image still asks the user and gives no authority to the grant.
          const journaled = journal.entries().some(({ event }) => event.type === "requestChanged"
            && event.requestId === r.requestId && event.state === "resolved");
          if (r.state === "resolved" || journaled) {
            await this.mesh?.applyPermissionDecision?.(rt, r.permissionDecision);
            if (r.state !== "resolved") {
              const recovered = { ...r, state: "resolved" as const, resolution: r.permissionDecision.resolution };
              await rt.saveRequests(recovered);
              Object.assign(r, recovered);
            }
          }
          continue;
        }
        if (r.meshQuestion) {
          if (r.state === "pending" && !journal.hasRetainedRequest(r.itemId)
            && !journal.entries().some(({ event }) => event.type === "itemStarted" && event.item.id === r.itemId)) {
            await this.journalQuestion(rt, r);
          }
          if (ended && r.turnId === turn) await this.endMeshQuestion(rt, r, interrupted);
          else if (r.turnId !== rt.activeTurn) await this.endMeshQuestion(rt, r, false);
          continue;
        }
        if ((r.raised || r.openingItem) && !journal.hasRetainedRequest(r.itemId)
          && !journal.entries().some(({ event }) => event.type === "itemStarted" && event.item.id === r.itemId)) {
          if (r.automatic && r.state === "submitted" && journal.complete) {
            // The request snapshot can survive before its journal entry. With the complete
            // journal and no submitted item, the automatic answer could not have been sent.
            const pending: RequestRecord = { ...r, state: "pending", automatic: undefined, resolution: undefined };
            await this.appendDurable(rt, { type: "itemStarted", item: this.raisedRequestItem(pending) }, rt.saveRequests(pending));
            Object.assign(r, pending);
          } else {
            await this.appendDurable(rt, { type: "itemStarted", item: this.raisedRequestItem(r) });
          }
        }
        // An answer handed over but not confirmed: hirdd cannot tell whether it arrived.
        if (r.state === "submitted") await this.setRequestState(rt, r, "unknown", null);
        else if (r.state === "pending" && this.isQuestion(r)) {
          // The turn ending during downtime does not answer its question.
          if (r.requestKind === "question") r.recoveredQuestion ??= {};
          const turnEnded = (ended && r.turnId === turn) || endings.has(r.turnId);
          if (turnEnded && r.recoveredQuestion) r.recoveredQuestion.detached = true;
        }
        // An idle turn probe cannot settle a request recovered from staging.
        else if (r.state === "pending" && ended && r.turnId === turn && !hirdOwnRequest(r)
          && !r.recoveredPending && !rt.record.nativeDeleteInterrupted && !this.requestProtectedByDelete(rt.id)) {
          await this.setRequestState(rt, r, "expired", null);
        }
      }
      // A queued message handed over when the previous daemon stopped: hirdd cannot tell
      // whether the harness took it. It is shown, never re-sent.
      if (!rt.queueLedgerUnknown) {
        for (const q of rt.userQueue.filter((q) => q.dispatching)) {
          await this.uncertainQueued(rt, q, "hirdd stopped during delivery.");
        }
      }
      if (rt.activeTurn && !ended) await rt.saveRuntime();
      if (rt.activeTurn && ended) {
        const turnId = rt.activeTurn;
        const status = end?.type === "turnCompleted" ? end.status : "interrupted";
        const error = end?.type === "turnCompleted" ? end.error ?? null : "hirdd stopped while the turn was running";
        const at = end?.type === "turnCompleted" && end.at ? end.at : new Date().toISOString();
        if (!end) await this.appendDurable(rt, { type: "turnCompleted", turnId, status, error, at });
        await this.settleStoppedQuestionDismissals(rt, turnId);
        await this.mesh?.turnFinishing(rt, turnId, status, error);
        rt.activeTurn = null;
        rt.turnOrigin = null;
        rt.lastStatus = status;
        if (rt.driver) {
          rt.driver = null;
          this.appendControl(rt);
        }
        await rt.saveRuntime();
        await this.mesh?.turnCompleted(rt, turnId, at);
      }
      for (const r of rt.requests.values()) await this.enqueueQuestionFollowup(rt, r);
      if (rt.record.standaloneDeleteIntent) {
        // Only read the original native scope. No startup path can execute
        // Delete or remove HIRD history for an interrupted singleton.
        const observed = await this.readStandaloneDelete(rt).catch((error) => {
          this.opts.log(`Could not reconcile standalone Delete for ${rt.id}: ${(error as Error).message}`);
          return undefined;
        });
        try { await this.saveStandaloneDeleteObservation(rt, observed?.disposition); }
        catch (error) {
          this.opts.log(`Could not save standalone Delete reconciliation for ${rt.id}: ${(error as Error).message}`);
        }
      }
      this.updateIndex(rt);
      if (rt.hasSpilledRequests) this.watchRequestStorage(rt);
      await this.queueRecoveredAnswers(rt);
    }
  }

  async scanAll(): Promise<void> {
    await Promise.all(this.registry.all().map((i) => this.scanInstance(i)));
  }

  private refreshDiscovery(): void {
    void this.scanAll().catch((error: unknown) => this.opts.log(`discovery refresh could not be published: ${error}`));
  }

  /** A refresh waits for older scans before publishing a new result for the same instance. */
  async scanInstance(instance: Instance): Promise<void> {
    const id = instance.config.id;
    const before = this.discoveryScans.get(id) ?? Promise.resolve();
    const work = before.catch(() => {}).then(() => this.scanInstanceNow(instance));
    this.discoveryScans.set(id, work);
    try { await work; }
    finally { if (this.discoveryScans.get(id) === work) this.discoveryScans.delete(id); }
  }

  /**
   * Builds the index from one instance's listing, under the discovery caps
   * (docs/05-threads.md#discovery-is-capped-by-age-and-by-number): the harness is asked newest
   * first and stops early; a conversation HIRD did not create is indexed only within both caps,
   * unless something keeps it. An index that holds more than the caps is trimmed by the same
   * rules. A failed or partial scan removes and trims nothing. A conversation in a project
   * whose thread discovery is off (P428) is never within the caps, and does not use them up.
   */
  private async scanInstanceNow(instance: Instance): Promise<void> {
    const provider = instance.provider;
    if (this.closing || this.caps.autoDiscover === false || !provider || instance.descriptor.status !== "ready") return;
    if (!(instance.descriptor.capabilities ?? []).includes("threadList")) return;
    const id = instance.config.id;
    const caps = this.caps;
    const store = instance.descriptor.store.key;
    const current = () => !this.closing && this.caps === caps && instance.provider === provider && instance.descriptor.store.key === store;
    const ageCap = caps.enabled && caps.maxAgeDays > 0 ? new Date(Date.now() - caps.maxAgeDays * 86_400_000).toISOString() : null;
    const numCap = caps.enabled && caps.maxThreads > 0 ? caps.maxThreads : null;
    // Threads the caps never cut do not use up the number cap, so the harness is asked for
    // that many more: the top `numCap` capped ones are then always within what it lists.
    const kept = this.allThreads().filter((t) => t.record.instance === id && this.neverCut(t)).length;
    // With a project's discovery off (P428) the harness cannot tell which conversations count,
    // so it is not asked to stop at a number; the age cap still bounds the listing.
    const someOff = this.projects.discoveryOff().length > 0;
    let cursor: string | null | undefined = null;
    let complete = true;
    const seen: NativeThreadInfo[] = [];
    try {
      for (let pages = 0; pages < 10000; pages++) {
        const page = await provider.scanThreads({ cursor, limit: 100, ...(ageCap ? { activeSince: ageCap } : {}), ...(numCap && !someOff ? { max: numCap + kept } : {}) });
        if (!current()) return;
        seen.push(...page.threads.filter(info => !this.retiredBinding(id, store, info.native)));
        if (page.complete === false) complete = false;
        cursor = page.cursor;
        if (!cursor) break;
      }
    } catch (e) {
      this.opts.log(`scan of ${id} failed: ${(e as Error).message}`);
      complete = false;
    }
    if (!current()) return;
    // Which of the listed conversations are within the caps (hirdd applies them itself too).
    const keptNow = (info: NativeThreadInfo) => {
      const rt = this.threadByNative(id, info.native);
      return !!rt && this.neverCut(rt);
    };
    // A harness's own sub-agents (D151) do not use up the number cap: each is listed when its
    // parent is (within the caps or kept) and it is itself recent enough — at most `numCap`
    // of them per parent, newest first.
    const newestFirst = (a: NativeThreadInfo, b: NativeThreadInfo) => (a.updatedAt < b.updatedAt ? 1 : a.updatedAt > b.updatedAt ? -1 : 0);
    // In a project whose discovery is off (P428). A sub-agent follows its parent below.
    const off = new Set<string>();
    if (someOff) {
      for (const info of seen) {
        if (info.parent || keptNow(info)) continue;
        const known = this.threadByNative(id, info.native);
        if (known && !known.record.metadataPending) {
          if (this.discoveryOff(known)) off.add(info.native);
          continue;
        }
        const repo = info.cwd && fs.existsSync(info.cwd) ? await this.repoOf(info.cwd) : null;
        if (!current()) return;
        if (this.folderDiscoveryOff(info.cwd, repo)) off.add(info.native);
      }
    }
    const candidates = seen
      .filter((info) => !info.parent)
      .filter((info) => !keptNow(info))
      .filter((info) => !off.has(info.native))
      .filter((info) => !ageCap || info.updatedAt >= ageCap)
      .sort(newestFirst);
    const within = new Set((numCap ? candidates.slice(0, numCap) : candidates).map((i) => i.native));
    const parentListed = (native: NativeId) => {
      if (within.has(native)) return true;
      const p = this.threadByNative(id, native);
      return !!p && !p.deleted && (this.neverCut(p) || this.listed(p));
    };
    const perParent = new Map<string, number>();
    for (const info of seen.filter((i) => !!i.parent && !keptNow(i)).sort(newestFirst)) {
      if (!parentListed(info.parent!)) continue;
      if (ageCap && info.updatedAt < ageCap) continue;
      const n = perParent.get(info.parent!) ?? 0;
      if (numCap && n >= numCap) continue;
      perParent.set(info.parent!, n + 1);
      within.add(info.native);
    }
    // Parents first, so that a sub-agent's parent is known when it is filed.
    seen.sort((a, b) => Number(!!a.parent) - Number(!!b.parent));
    for (const info of seen) {
      if (this.isForgotten(id, info.native) || this.retiredBinding(id, store, info.native)
        || this.retention.deletedNative(id, store, info.native, info.createdAt)) continue;
      if (keptNow(info) || within.has(info.native)) {
        const rt = await this.discovered(instance, info, false, store ?? null);
        if (rt?.record.capped) await this.setCapped(rt, false);
      } else {
        // Repair existing records even if this scan would not bring them in.
        const rt = this.threadByNative(id, info.native);
        if (rt && this.needsMetadata(rt)) await this.discovered(instance, info, rt.record.capped, store ?? null);
      }
    }
    if (complete) {
      const listedNatives = new Set(seen.map((i) => i.native));
      for (const rt of this.allThreads()) {
        if (rt.record.instance !== id) continue;
        // A thread of another store (the instance's home or socket changed, P10/P300) is not
        // in this listing for that reason alone: it is kept, and shown unavailable.
        if (this.storeAway(rt)) continue;
        if (!listedNatives.has(rt.record.native) && this.needsMetadata(rt)) void this.recoverMetadata(instance, rt);
        const inCaps = within.has(rt.record.native) || (listedNatives.has(rt.record.native) && keptNow({ native: rt.record.native } as NativeThreadInfo));
        if (!inCaps && !this.neverCut(rt)) {
          if (!rt.record.capped) await this.setCapped(rt, true);
          // Brought in by id or an older page: kept only while open.
          if (rt.record.broughtIn && !this.isOpen(rt)) {
            rt.record.broughtIn = false;
            await rt.saveRecord();
          }
          this.updateIndex(rt);
        }
      }
    }
    this.index.setStale(id, !complete);
  }

  private async setCapped(rt: ThreadRuntime, capped: boolean): Promise<void> {
    rt.record.capped = capped;
    await rt.saveRecord();
    this.updateIndex(rt);
  }

  /**
   * Never cut by the discovery caps: started by HIRD or an agent; kept by the host
   * (`thread/keep`: pinned or muted there) or archived from HIRD; active now; part of a live
   * orchestration.
   */
  neverCut(rt: ThreadRuntime): boolean {
    const r = rt.committedRecord;
    return (
      r.originKind === "hird" ||
      !!r.spawnedBy ||
      this.kept.has(rt.id) ||
      this.requestProtectedByDelete(rt.id) ||
      !!r.nativeDeleteInterrupted ||
      !!r.userArchived ||
      !!r.protectedArchive ||
      !!r.hold ||
      !!rt.activeTurn ||
      rt.runningCommands.length > 0 ||
      rt.dispatching ||
      this.hasPendingUserWork(rt) ||
      rt.waiting.size > 0 ||
      rt.queue.length > 0 ||
      rt.userQueue.length > 0 ||
      r.subagent?.status === "running" ||
      !!this.mesh?.keeps?.(rt)
    );
  }

  private isOpen(rt: ThreadRuntime): boolean {
    for (const c of this.clients) if (c.isSubscribed?.(rt.id)) return true;
    return false;
  }

  /** Whether a thread is in the index (listed to clients). */
  private listed(rt: ThreadRuntime, depth = 0): boolean {
    const r = rt.committedRecord;
    if (this.removedNativeBinding(rt)) return false;
    if (this.hasPendingUserWork(rt)) return true;
    if (r.metadataPending) return false;
    if (this.neverCut(rt) || this.isOpen(rt)) return true;
    if (this.discoveryOff(rt, depth)) return false;
    return !r.capped || !!r.broughtIn;
  }

  /**
   * P428: a conversation HIRD did not start, in a project whose thread discovery is off, that
   * the user did not move there (D144) or bring in by id. A harness sub-agent (D151) follows
   * its parent: out of the index when its parent is. What `neverCut` keeps is decided before.
   */
  private discoveryOff(rt: ThreadRuntime, depth = 0): boolean {
    if (this.projects.discoveryOff().length === 0) return false;
    const r = rt.committedRecord;
    if (r.originKind === "hird" || r.spawnedBy || r.placement || r.broughtIn) return false;
    const parent = depth < 8 ? this.subagentParent(rt, r) : undefined;
    if (parent && parent !== rt) return !parent.deleted && !this.listed(parent, depth + 1);
    return this.folderDiscoveryOff(r.cwd, r.repo ?? null);
  }

  /** Whether the project a folder belongs to (the matching rule) has its discovery off (P428). */
  private folderDiscoveryOff(folder: string, repo: RepoLocation | null): boolean {
    if (!folder) return false;
    return matchProject(this.projects.byName(), { folder, repo })?.discovery === "disabled";
  }

  // ── Discovery caps, lookup by id, older threads ────────────────────────────────────────

  discoveryCaps(p: DiscoveryCapsParams): Promise<DiscoveryCapsResult> | DiscoveryCapsResult {
    if (!p.update) return { caps: { ...this.caps } };
    if (typeof p.opId !== "string") throw rpc("invalid_params", "opId is required with update");
    return this.ops.run("discovery/caps", p.opId, async () => {
      const u = p.update!;
      for (const k of ["maxAgeDays", "maxThreads"] as const) {
        const v = u[k];
        if (v !== undefined && v !== null && (typeof v !== "number" || !Number.isInteger(v) || v < 0)) throw notActed("invalid_params", `${k} must be a whole number, 0 for no cap`);
      }
      if (u.enabled !== undefined && u.enabled !== null && typeof u.enabled !== "boolean") throw notActed("invalid_params", "enabled must be true or false");
      if (u.autoDiscover != null && typeof u.autoDiscover !== "boolean") throw notActed("invalid_params", "autoDiscover must be true or false");
      const next = {
        autoDiscover: typeof u.autoDiscover === "boolean" ? u.autoDiscover : this.caps.autoDiscover,
        enabled: typeof u.enabled === "boolean" ? u.enabled : this.caps.enabled,
        maxAgeDays: typeof u.maxAgeDays === "number" ? u.maxAgeDays : this.caps.maxAgeDays,
        maxThreads: typeof u.maxThreads === "number" ? u.maxThreads : this.caps.maxThreads,
      };
      this.opts.persistence.replaceSync(this.capsFile, "discovery.json", JSON.stringify({ caps: next }));
      this.caps = next;
      this.broadcast("discovery/updated", { caps: { ...this.caps } });
      // Raised or switched off: more comes in; lowered: the index is trimmed.
      this.refreshDiscovery();
      return { caps: { ...this.caps } };
    });
  }

  /** A thread by id, bringing in one handed out by `thread/older` when it is used. */
  async findThread(id: unknown): Promise<ThreadRuntime | undefined> {
    if (typeof id !== "string") return undefined;
    const rt = this.threads.get(id);
    if (rt?.opening) await this.threadOpening(rt);
    if (rt && !rt.deleted && !this.removedNativeBinding(rt)
      && (!rt.record.metadataPending || this.metadataFailed(rt) || this.hasPendingUserWork(rt))) {
      if (!rt.record.metadataPending && !this.index.get(rt.id) && rt.record.capped) await this.bringIn(rt);
      return rt;
    }
    const memo = this.olderMemo.get(id);
    const inst = memo ? this.registry.get(memo.instance) : undefined;
    if (!memo || !inst || inst.descriptor.store.key !== memo.store) return undefined;
    const brought = await this.discovered(inst, memo.info, true, memo.store ?? null);
    if (brought) await this.bringIn(brought);
    return brought;
  }

  private async bringIn(rt: ThreadRuntime): Promise<void> {
    if (!rt.record.broughtIn) {
      rt.record.broughtIn = true;
      await rt.saveRecord();
    }
    this.updateIndex(rt);
  }

  /**
   * `thread/lookup`: by HIRD thread id or the harness's own id. Misses in the index ask each
   * harness directly, and what is found is brought into the index.
   */
  async lookup(client: ClientLink, p: ThreadLookupParams): Promise<ThreadLookupResult> {
    const id = typeof p.id === "string" ? p.id.trim() : "";
    if (!id) throw rpc("invalid_params", "id is required");
    const out: ThreadRuntime[] = [];
    const byId = await this.findThread(id);
    if (byId && (!p.instance || byId.record.instance === p.instance)) out.push(byId);
    const instances = this.registry.all().filter((i) => (!p.instance || i.config.id === p.instance) && i.provider && i.descriptor.status === "ready");
    for (const inst of instances) {
      const provider = inst.provider!;
      const store = inst.descriptor.store.key;
      if (this.retiredBinding(inst.config.id, store, id)) continue;
      const known = this.threadByNative(inst.config.id, id);
      if (known) {
        if (this.needsMetadata(known)) await this.recoverMetadata(inst, known, true);
        if (inst.provider !== provider || inst.descriptor.store.key !== store || known.deleted
          || this.removedNativeBinding(known) || (known.record.metadataPending && !this.listed(known))) continue;
        if (!out.includes(known)) out.push(known);
        if (known.record.capped) await this.bringIn(known);
        continue;
      }
      if (out.length > 0 || typeof provider.lookupThread !== "function") continue;
      let info: NativeThreadInfo | null = null;
      try {
        info = await provider.lookupThread(id);
      } catch (e) {
        this.opts.log(`lookup in ${inst.config.id} failed: ${(e as Error).message}`);
      }
      if (!info || inst.provider !== provider || inst.descriptor.store.key !== store
        || this.retiredBinding(inst.config.id, store, info.native)) continue;
      this.remember(inst.config.id, info.native);
      const rt = await this.discovered(inst, info, true, store ?? null);
      if (!rt) continue;
      await this.bringIn(rt);
      out.push(rt);
    }
    return { threads: out.filter(rt => !rt.deleted && !this.removedNativeBinding(rt)).map(rt => this.summaryFor(rt, client.key)) };
  }

  /**
   * `thread/older`: conversations not in the index (beyond the caps), newest first. They are
   * not indexed; using one's id (reading, subscribing, …) brings it in.
   */
  async older(client: ClientLink, p: ThreadOlderParams): Promise<ThreadOlderResult> {
    const limit = Math.max(1, Math.min(typeof p.limit === "number" ? p.limit : 20, 100));
    const instances = this.registry
      .all()
      .filter((i) => (!p.instance || i.config.id === p.instance) && i.provider && i.descriptor.status === "ready" && (i.descriptor.capabilities ?? []).includes("threadList"));
    let pos = { i: 0, c: null as string | null, s: 0 };
    if (p.cursor) {
      try {
        pos = { ...pos, ...(JSON.parse(Buffer.from(String(p.cursor), "base64url").toString("utf8")) as typeof pos) };
      } catch {
        throw rpc("invalid_params", "this cursor is not valid; ask for the first page again");
      }
    }
    const query = typeof p.query === "string" ? p.query.trim().toLowerCase() : "";
    const folder = typeof p.folder === "string" && p.folder ? p.folder : null;
    const out: ThreadSummary[] = [];
    let next: typeof pos | null = null;
    outer: for (let i = pos.i; i < instances.length; i++) {
      const inst = instances[i]!;
      const provider = inst.provider!;
      const store = inst.descriptor.store.key;
      const current = () => inst.provider === provider && inst.descriptor.store.key === store;
      let cursor: string | null = i === pos.i ? pos.c : null;
      let skip = i === pos.i ? pos.s : 0;
      for (let pages = 0; pages < 10000; pages++) {
        const page = await provider.scanThreads({ cursor, limit: 100 });
        if (!current()) break;
        const list = page.threads;
        for (let k = skip; k < list.length; k++) {
          const info = list[k]!;
          if (this.retiredBinding(inst.config.id, store, info.native)) continue;
          const legacyId = threadIdFor(inst.config.kind, inst.descriptor.store.key ?? null, inst.config.id, info.native);
          const known = this.threadByNative(inst.config.id, info.native) ?? this.boundThread(legacyId);
          if (known && this.index.get(known.id)) continue;
          if (query && !(info.title ?? "").toLowerCase().includes(query) && !info.native.toLowerCase().startsWith(query)) continue;
          const rt = known ?? this.transientThread(inst, info);
          if (!known && !rt.record.repoResolved && fs.existsSync(info.cwd)) {
            rt.record.repo = await this.repoOf(info.cwd);
            rt.record.repoResolved = true;
          }
          if (!current()) break;
          if (this.retiredBinding(inst.config.id, store, info.native)) continue;
          const { summary, holder } = this.committedThreadView(rt);
          if (folder && summary.project?.path !== folder) continue;
          if (out.length >= limit) {
            next = { i, c: cursor, s: k };
            break outer;
          }
          out.push(this.renderSummary(summary, holder, client.key));
          if (!known) this.rememberOlder(rt.id, inst.config.id, store, info);
        }
        if (!current()) break;
        skip = 0;
        if (!page.cursor) break;
        cursor = page.cursor;
      }
    }
    const result: ThreadOlderResult = { threads: out };
    if (next) result.cursor = Buffer.from(JSON.stringify(next), "utf8").toString("base64url");
    return result;
  }

  private rememberOlder(id: string, instance: string, store: string | null | undefined, info: NativeThreadInfo): void {
    this.olderMemo.delete(id);
    this.olderMemo.set(id, { instance, store, info });
    while (this.olderMemo.size > OLDER_MEMO_MAX) this.olderMemo.delete(this.olderMemo.keys().next().value!);
  }

  /** A summary-only runtime for a conversation that is not in the index (never saved). */
  private transientThread(instance: Instance, info: NativeThreadInfo): ThreadRuntime {
    const storeKey = instance.descriptor.store.key ?? null;
    const id = threadIdFor(instance.config.kind, storeKey, instance.config.id, info.native);
    const record: ThreadRecord = {
      id,
      instance: instance.config.id,
      storeKey,
      kind: instance.config.kind,
      native: info.native,
      cwd: info.cwd,
      originKind: info.originKind === "hird" ? "programmatic" : info.originKind,
      title: info.title ?? null,
      preview: info.preview ?? null,
      model: info.model ?? null,
      archived: info.archived ?? false,
      createdAt: info.createdAt,
      updatedAt: info.updatedAt,
      capped: true,
    };
    const rt = new ThreadRuntime(record, path.join(this.threadsDir, threadDirName(id)), this.opts.persistence);
    rt.deleted = true; // never saved, never journaled
    return rt;
  }

  /**
   * `thread/keep`: the threads the host keeps (pinned or muted there), never cut by the caps.
   * Replaces the previous set. A thread now kept that the caps had cut is listed again; one no
   * longer kept is trimmed at the next scan.
   */
  async keep(p: { threadIds?: unknown }): Promise<Record<string, never>> {
    const ids = Array.isArray(p.threadIds) ? p.threadIds.filter((x): x is string => typeof x === "string") : null;
    if (!ids) throw rpc("invalid_params", "threadIds must be a list of thread ids");
    const before = this.kept;
    const kept = new Set(ids);
    this.kept = kept;
    // Queued in order with earlier saves; durable before the answer, without stopping the loop.
    await this.opts.persistence.replace(this.keepFile, "keep.json", JSON.stringify({ threadIds: [...kept] }));
    for (const id of new Set([...before, ...kept])) {
      const rt = this.threads.get(id);
      if (rt && !rt.deleted && before.has(id) !== kept.has(id)) this.updateIndex(rt);
    }
    return {};
  }

  // ── Threads ────────────────────────────────────────────────────────────────────────────

  thread(id: string): ThreadRuntime | undefined {
    return this.threads.get(id);
  }

  private requireLoadedThread(id: unknown): ThreadRuntime {
    const rt = typeof id === "string" ? this.threads.get(id) : undefined;
    if (!rt || rt.deleted) throw rpc("thread_not_found", `no thread ${String(id)} on this target`);
    return rt;
  }

  async requireThread(id: unknown): Promise<ThreadRuntime> {
    const rt = await this.findThread(id);
    if (!rt || rt.deleted) throw rpc("thread_not_found", `no thread ${String(id)} on this target`);
    return rt;
  }

  allThreads(): ThreadRuntime[] {
    return [...this.threads.values()].filter(t => !t.deleted && !this.removedNativeBinding(t));
  }

  /** The store an instance leads to now, when known. */
  private storeNow(instance: string): string | null {
    return this.registry.get(instance)?.descriptor.store.key ?? null;
  }

  private observationBinding(instanceId: string, store?: string | null): ProviderEventBinding {
    const instance = this.registry.get(instanceId);
    return { instance, store: store === undefined ? instance?.descriptor.store.key ?? null : store };
  }

  private currentObservation(instanceId: string, binding: ProviderEventBinding): boolean {
    const current = this.registry.get(instanceId);
    return !!current && current === binding.instance && (current.descriptor.store.key ?? null) === binding.store;
  }

  private observedThreadId(instanceId: string, native: string, binding: ProviderEventBinding): string | undefined {
    return this.byNative.get(instanceId, native, binding.store, binding.store === null || !this.currentObservation(instanceId, binding));
  }

  private nativeKey(instance: string, native: string): string {
    return `${instance}\u0000${native}`;
  }

  private boundThread(legacyId: string): ThreadRuntime | undefined {
    const created = createdThreadId(legacyId);
    return [legacyId, created, created.replace(/^hird-/, "yaac-")].map(id => this.threads.get(id)).find(rt => rt && !rt.deleted);
  }

  private async createThread(instance: Instance, native: NativeId, fields: Partial<ThreadRecord> & { cwd: string; originKind: ThreadRecord["originKind"] }, fresh: boolean, storeKey = instance.descriptor.store.key ?? null, opening = false): Promise<ThreadRuntime> {
    const legacyId = threadIdFor(instance.config.kind, storeKey, instance.config.id, native);
    const existing = this.boundThread(legacyId);
    if (existing) {
      if (existing.record.instance !== instance.config.id) {
        const also = new Set(existing.record.alsoVisibleTo ?? []);
        also.add(instance.config.id);
        existing.record.alsoVisibleTo = [...also];
        await existing.saveRecord();
      }
      if (opening) this.holdThreadOpening(existing);
      this.byNative.set(instance.config.id, existing.record.storeKey, native, existing.id);
      return existing;
    }
    const creating = this.threadCreations.get(legacyId);
    if (creating) {
      await creating;
      return this.createThread(instance, native, fields, fresh, storeKey, opening);
    }
    const id = fields.originKind === "hird" ? createdThreadId(legacyId) : legacyId;
    const now = nowIso();
    const record: ThreadRecord = {
      id,
      instance: instance.config.id,
      storeKey,
      kind: instance.config.kind,
      native,
      createdAt: now,
      updatedAt: now,
      ...fields,
    };
    const dir = path.join(this.threadsDir, threadDirName(id));
    const rt = new ThreadRuntime(record, dir, this.opts.persistence);
    const creation = (async () => {
      await this.opts.persistence.runMaintenance(async () => {
        await fs.promises.mkdir(dir, { recursive: true, mode: 0o700 });
        if (fresh) await fs.promises.rm(path.join(dir, "journal"), { recursive: true, force: true });
      });
      // Recovery must never find a journal with no durable native binding.
      await rt.saveRecord();
      const [name, journal] = await Promise.allSettled([
        this.opts.persistence.syncDirectory(this.threadsDir),
        Journal.createIfAbsent(path.join(dir, "journal"), this.opts.journal, fresh, this.opts.persistence),
      ]);
      if (name.status === "rejected") throw name.reason;
      if (journal.status === "rejected") throw journal.reason;
      rt.journal = journal.value ?? rt.openJournal(this.opts.journal, fresh);
      if (opening) this.holdThreadOpening(rt);
      this.threads.set(id, rt);
      this.byNative.set(instance.config.id, storeKey, native, id);
      this.refreshProjectInBackground(rt);
      return rt;
    })();
    this.threadCreations.set(legacyId, creation);
    try { return await creation; }
    finally { this.threadCreations.delete(legacyId); }
  }

  /** The harness already accepted the start. A local recording failure cannot authorize another. */
  private async recordAcceptedConversation(instance: Instance, native: NativeId, fields: Parameters<Core["createThread"]>[2], fresh: boolean, storeKey?: string | null): Promise<ThreadRuntime> {
    try { return await this.createThread(instance, native, fields, fresh, storeKey, true); }
    catch (error) {
      this.finishPendingStart(instance.config.id);
      throw rpc("outcome_unknown", `the harness started the thread but its record could not be published: ${error}`);
    }
  }

  private async finishAcceptedStart(instance: string, rt: ThreadRuntime, record: () => Promise<void>): Promise<void> {
    try {
      try { await record(); }
      finally { this.finishPendingStart(instance, rt); }
    } catch (error) {
      throw rpc("outcome_unknown", `the harness started the conversation but HIRD could not record the result: ${(error as Error).message}`);
    }
  }

  // ── Repositories, git status, projects ───────────────────────────────────────────────

  /** Where a folder sits in a repository: one git query per distinct folder, cached. */
  private repoOf(folder: string, urgent = false): Promise<RepoLocation | null> {
    let p = this.repoLookups.get(folder);
    if (!p) {
      p = this.gitLimiter.run(() => resolveRepo(this.git, folder).catch(() => null), urgent);
      this.repoLookups.set(folder, p);
      const cached = p;
      void cached.then((repo) => {
        if (repo) return;
        const timer = setTimeout(() => {
          if (this.repoLookups.get(folder) === cached) this.repoLookups.delete(folder);
        }, 60_000);
        timer.unref();
      });
    }
    return p;
  }

  private refreshProjectInBackground(rt: ThreadRuntime, urgent = false): void {
    void this.resolveProject(rt, urgent).catch((error: unknown) => {
      this.opts.log(`thread ${rt.id}: repository metadata was not saved: ${error}`);
    });
  }

  /** Resolves a thread's repository location once; a vanished folder keeps what was known. */
  private async resolveProject(rt: ThreadRuntime, urgent = false): Promise<void> {
    if (rt.record.repoResolved && rt.record.repo) return;
    const cwd = rt.record.cwd;
    if (!fs.existsSync(cwd)) return;
    const repo = await this.repoOf(cwd, urgent);
    if (this.closing || rt.deleted || rt.record.cwd !== cwd) return;
    if (!repo) return;
    rt.record.repo = repo;
    rt.record.repoResolved = true;
    await rt.saveRecord();
    this.updateIndex(rt);
    // The first status of a checkout is computed once, in the background.
    if (repo && !this.gitStatus.has(repo.root)) void this.gitStatus.refresh(repo.root, urgent);
  }

  private onGitChanged(root: string): void {
    this.gitChanged.emit(root);
    for (const rt of this.threads.values()) if (!rt.deleted && (rt.record.repo?.root === root || rt.record.placement?.worktree === root)) this.updateIndex(rt);
  }

  /** The slow timer: only checkouts of threads some client is subscribed to, never the whole index. */
  refreshWatchedGit(): void {
    const roots = new Set<string>();
    for (const rt of this.threads.values()) {
      // A placed thread shows its placed checkout's status (agent-reported-worktree).
      const root = rt.record.placement?.worktree ?? rt.record.repo?.root;
      if (!root || rt.deleted) continue;
      for (const c of this.clients) if (c.isSubscribed?.(rt.id)) roots.add(root);
    }
    for (const root of roots) void this.gitStatus.refresh(root);
  }

  private async refreshProjectRepos(): Promise<void> {
    let changed = false;
    for (const p of this.projects.list()) {
      if (!fs.existsSync(p.folder)) {
        if (await this.projects.setIconIdentity(p.id, { state: "unavailable" }, p.folder)) changed = true;
        continue;
      }
      this.repoLookups.delete(p.folder);
      const repo = await this.repoOf(p.folder);
      if (this.admissionStopped) return;
      if (await this.projects.setRepo(p.id, repo, p.folder)) changed = true;
      if (await this.projects.setIconIdentity(p.id, await iconRepoIdentity(this.git, p.folder), p.folder)) changed = true;
    }
    if (changed && !this.admissionStopped) this.projectsChanged();
  }

  /** Every project changed: tell the clients, and move threads between projects. */
  private projectsChanged(): void {
    this.broadcast("project/updated", { projects: this.projects.list() });
    for (const rt of this.threads.values()) this.updateIndex(rt);
  }

  listProjects(): { projects: Project[] } {
    void this.refreshProjectRepos().catch(error => this.opts.log(`could not refresh project repositories: ${error}`));
    return { projects: this.projects.list() };
  }

  async projectCreate(p: { opId: string; folder: string; name: string }): Promise<{ project: Project }> {
    return this.ops.run("project/create", p.opId, () => this.createProjectAt(p.folder, p.name));
  }

  /**
   * Creates a project from an existing folder: the body of `project/create`, without its
   * operation record, so `project/clone` can finish with it under its own.
   */
  async createProjectAt(requestedFolder: unknown, name: unknown): Promise<{ project: Project }> {
    const resolved = projectFolder(requestedFolder);
    if ("error" in resolved) throw notActed("invalid_params", resolved.error);
    if (typeof name !== "string" || !name.trim()) throw notActed("invalid_params", "name is required");
    const folder = resolved.folder;
    const repo = await this.repoOf(folder, true);
    let key: string | null = null;
    if (repo) {
      const origin = await this.git(folder, ["config", "--get", "remote.origin.url"]);
      if (origin.ok && origin.out.trim()) key = normaliseRemote(origin.out.trim());
    }
    const project = await this.projects.create(folder, name.trim(), repo, key, await iconRepoIdentity(this.git, folder));
    this.projectsChanged();
    return { project };
  }

  async projectChangeFolder(p: { opId: string; projectId: string; folder: string }): Promise<{ project: Project }> {
    return this.ops.run("project/changeFolder", p.opId, async () => {
      const resolved = projectFolder(p.folder);
      if ("error" in resolved) throw notActed("invalid_params", resolved.error);
      const folder = resolved.folder;
      this.projects.require(p.projectId);
      this.repoLookups.delete(folder);
      const repo = await this.repoOf(folder, true);
      const origin = repo ? await this.git(folder, ["config", "--get", "remote.origin.url"]) : null;
      const project = await this.projects.changeFolder(p.projectId, folder, repo, origin?.ok ? normaliseRemote(origin.out.trim()) : null, await iconRepoIdentity(this.git, folder));
      this.projectsChanged();
      this.refreshDiscovery();
      return { project };
    });
  }

  /** The repository location of a project's folder, or an error naming why there is none. */
  private async projectRepo(projectId: unknown): Promise<RepoLocation> {
    const project = this.projects.require(projectId);
    const repo = fs.existsSync(project.folder) ? await this.repoOf(project.folder, true) : null;
    if (!repo) throw new RpcError("invalid_params", fs.existsSync(project.folder)
      ? "This project is not in a git repository."
      : `The project's folder ${project.folder} no longer exists.`);
    return repo;
  }

  /** `worktree/list` (P609): the checkouts of the project's repository. Read-only. */
  // ── The browser on the target (P638) ─────────────────────────────────────────────────────

  targetBrowserList(): Promise<TargetBrowserListResult> {
    return this.targetBrowser.list();
  }

  targetBrowserPair(p: { opId: string }): Promise<TargetBrowserPairResult> {
    return this.ops.run("targetBrowser/pair", p.opId, () => this.targetBrowser.pair());
  }

  targetBrowserUnpair(p: { opId: string; pairing: string }): Promise<Record<string, never>> {
    return this.ops.run("targetBrowser/unpair", p.opId, async () => {
      try { this.targetBrowser.unpair(String(p.pairing)); } catch (e) { throw e instanceof RpcError ? new NotActed(e) : e; }
      return {};
    });
  }

  targetBrowserRevoke(p: { opId: string; pairing: string; threadId: string }): Promise<Record<string, never>> {
    return this.ops.run("targetBrowser/revoke", p.opId, async () => {
      try { this.targetBrowser.revoke(String(p.pairing), String(p.threadId)); } catch (e) { throw e instanceof RpcError ? new NotActed(e) : e; }
      return {};
    });
  }

  targetBrowserOpen(p: { opId: string; browser: string; profileDir: string }): Promise<Record<string, never>> {
    return this.ops.run("targetBrowser/open", p.opId, async () => {
      try { await this.targetBrowser.open(String(p.browser), String(p.profileDir)); } catch (e) { throw e instanceof RpcError ? new NotActed(e) : e; }
      return {};
    });
  }

  targetBrowserTabs(p: { threadId: string }): Promise<TargetBrowserThreadState> {
    return this.targetBrowser.threadTabs(String(p.threadId));
  }

  targetBrowserUse(p: { opId: string; threadId: string; pairing?: string | null }): Promise<TargetBrowserThreadState> {
    return this.ops.run("targetBrowser/use", p.opId, async () => {
      try { return await this.targetBrowser.use(String(p.threadId), p.pairing ?? undefined); } catch (e) { throw e instanceof RpcError ? new NotActed(e) : e; }
    });
  }

  targetBrowserTab(p: { opId: string; threadId: string; action: BrowserAction }): Promise<TargetBrowserThreadState> {
    return this.ops.run("targetBrowser/tab", p.opId, async () => {
      try { return await this.targetBrowser.userTab(String(p.threadId), p.action); } catch (e) { throw e instanceof RpcError ? new NotActed(e) : e; }
    });
  }

  /** Not an operation: suggestions are answered to the asking client only and never kept (P737). */
  targetBrowserSuggest(p: TargetBrowserSuggestParams): Promise<TargetBrowserSuggestResult> {
    return this.targetBrowser.suggest(p);
  }

  async targetBrowserCast(p: TargetBrowserCastParams): Promise<Record<string, never>> {
    await this.targetBrowser.cast(p);
    return {};
  }

  async targetBrowserUncast(p: { cast: string }): Promise<Record<string, never>> {
    await this.targetBrowser.uncast(String(p.cast));
    return {};
  }

  targetBrowserCastLossless(p: { cast: string; lossless: boolean }): Record<string, never> {
    this.targetBrowser.castLossless(String(p.cast), p.lossless === true);
    return {};
  }

  async targetBrowserFrameAck(p: { cast: string; seq: number }): Promise<Record<string, never>> {
    await this.targetBrowser.frameAck(String(p.cast), Number(p.seq));
    return {};
  }

  async targetBrowserInput(p: TargetBrowserInputParams): Promise<Record<string, never>> {
    await this.targetBrowser.input(p);
    return {};
  }

  async targetBrowserAgentControl(p: { cast: string; take: boolean }): Promise<Record<string, never>> {
    await this.targetBrowser.agentControl(String(p.cast), p.take === true);
    return {};
  }

  async worktreeList(p: { projectId: string }): Promise<WorktreeListResult> {
    const project = this.projects.require(p.projectId);
    const repo = fs.existsSync(project.folder) ? await this.repoOf(project.folder, true) : null;
    if (!repo) return { worktrees: [] };
    return { worktrees: await listWorktrees(this.git, repo) };
  }

  /** `worktree/branches` (P613): the branches a new worktree can start from. Read-only. */
  async worktreeBranches(p: { projectId: string }): Promise<WorktreeBranchesResult> {
    const project = this.projects.require(p.projectId);
    const repo = fs.existsSync(project.folder) ? await this.repoOf(project.folder, true) : null;
    if (!repo) return { branches: [] };
    return listBranches(this.git, repo);
  }

  /** `worktree/create` (P609): `git worktree add` at `<checkout>/.wt/<name>`, from `base` (P613). */
  async worktreeCreate(p: { opId: string; projectId: string; name: string; branch?: string; base?: string }): Promise<WorktreeCreateResult> {
    return this.ops.run("worktree/create", p.opId, async () => {
      let repo: RepoLocation;
      try {
        repo = await this.projectRepo(p.projectId);
      } catch (error) {
        throw error instanceof RpcError ? new NotActed(error) : error;
      }
      try {
        const worktree = await createWorktree(this.git, this.longGit, repo, p.name, p.branch, p.base);
        this.repoLookups.delete(worktree.folder);
        return { worktree };
      } catch (error) {
        const f = error as CreateFailure;
        if (f && f.error instanceof RpcError) throw f.notActed ? new NotActed(f.error) : f.error;
        throw error;
      }
    });
  }

  async projectRename(p: { opId: string; projectId: string; name: string }): Promise<{ project: Project }> {
    return this.ops.run("project/rename", p.opId, async () => {
      if (typeof p.name !== "string" || !p.name.trim()) throw notActed("invalid_params", "name is required");
      if (!this.projects.get(p.projectId)) throw notActed("invalid_params", `no project ${String(p.projectId)} on this target`);
      const project = await this.projects.rename(p.projectId, p.name.trim());
      this.projectsChanged();
      return { project };
    });
  }

  /**
   * `project/setDiscovery` (P428): off, conversations HIRD did not start in the project leave
   * the index unless something keeps them (`neverCut`, open, moved there, brought in by id) —
   * nothing is deleted from the harness; on, they come back. Either way a scan follows: it
   * files what discovery cut as capped and fills the number cap, or brings the project's
   * conversations in again.
   */
  async projectSetDiscovery(p: { opId: string; projectId: string; enabled: boolean }): Promise<{ project: Project }> {
    return this.ops.run("project/setDiscovery", p.opId, async () => {
      if (typeof p.enabled !== "boolean") throw notActed("invalid_params", "enabled must be true or false");
      if (!this.projects.get(p.projectId)) throw notActed("invalid_params", `no project ${String(p.projectId)} on this target`);
      const changed = await this.projects.setDiscovery(p.projectId, p.enabled);
      const project = this.projects.list().find((x) => x.id === p.projectId)!;
      if (changed) {
        this.projectsChanged();
        this.refreshDiscovery();
      }
      return { project };
    });
  }

  /**
   * `project/setDefaultTier` (P628, proposed): the permission tier the project's new threads
   * start in. Only `harnessDefault`, `ask` and `auto`; a never-ask tier cannot be a project's
   * default. It changes nothing about running threads and answers no approval: the window picks
   * a new thread's mode from it, and the harness asks as that mode asks.
   */
  async projectSetDefaultTier(p: { opId: string; projectId: string; tier: unknown }): Promise<{ project: Project }> {
    return this.ops.run("project/setDefaultTier", p.opId, async () => {
      if (!isProjectDefaultTier(p.tier)) throw notActed("invalid_params", "tier must be harnessDefault, ask or auto");
      if (!this.projects.get(p.projectId)) throw notActed("invalid_params", `no project ${String(p.projectId)} on this target`);
      const changed = await this.projects.setDefaultTier(p.projectId, p.tier);
      const project = this.projects.list().find((x) => x.id === p.projectId)!;
      if (changed) this.projectsChanged();
      return { project };
    });
  }

  async projectDelete(p: { opId: string; projectId: string }): Promise<void> {
    await this.ops.run("project/delete", p.opId, async () => {
      const project = this.projects.get(p.projectId);
      if (!project) throw notActed("invalid_params", `no project ${String(p.projectId)} on this target`);
      const wasOff = project.discovery === "disabled";
      await this.projects.delete(p.projectId);
      // Threads moved into it (D144) go back to where their folders put them.
      for (const rt of this.threads.values()) {
        if (rt.record.placement?.projectId !== p.projectId) continue;
        delete rt.record.placement;
        await rt.saveRecord();
      }
      this.projectsChanged();
      // Its conversations fall to another project, whose discovery decides (P428).
      if (wasOff) this.refreshDiscovery();
      return {};
    });
  }

  /** `thread/update`: HIRD's own flags of a thread. Stored on the target; pushed as `thread/updated`. */
  async threadUpdate(client: ClientLink, p: ThreadUpdateParams): Promise<ThreadUpdateResult> {
    return this.ops.run("thread/update", p.opId, async () => {
      const rt = await this.findThread(p.threadId);
      if (!rt || rt.deleted) throw notActed("thread_not_found", `no thread ${String(p.threadId)} on this target`);
      if (p.agents !== undefined && p.agents !== null && typeof p.agents !== "string") throw notActed("invalid_params", "agents must be a string");
      if (p.held !== undefined && p.held !== null && typeof p.held !== "boolean") throw notActed("invalid_params", "held must be true or false");
      if (p.held === false && rt.record.hold) await this.releaseHold(rt);
      if (p.held === true && !rt.record.hold) await this.setHold(rt, { label: "the user", at: nowIso() });
      if (typeof p.agents === "string") {
        rt.record.agents = p.agents;
        rt.record.agentsUpdatedAt = Date.now();
      }
      await rt.saveRecord();
      this.updateIndex(rt);
      return { thread: this.summaryFor(rt, client.key) };
    });
  }

  /**
   * `thread/move` (D144): where HIRD lists a thread — a project on this target and, when it is
   * in git, one checkout of its repository — and, under the provider's
   * `threadMoveWorkingDirectory`, the folder the agent works in from its next turn: the
   * project's folder, or the same place in the chosen checkout. Without the capability only
   * the placement changes. A running thread may be moved; its turn goes on where it is.
   */
  async threadMove(client: ClientLink, p: ThreadMoveParams): Promise<ThreadMoveResult> {
    return this.ops.run("thread/move", p.opId, async () => {
      const rt = await this.findThread(p.threadId);
      if (!rt || rt.deleted) throw notActed("thread_not_found", `no thread ${String(p.threadId)} on this target`);
      if (rt.record.archived) throw notActed("invalid_params", "an archived thread cannot be moved; unarchive it first");
      if (p.project !== undefined && p.project !== null && typeof p.project !== "string") throw notActed("invalid_params", "project must be a project id");
      if (p.worktree !== undefined && p.worktree !== null && (typeof p.worktree !== "string" || !path.isAbsolute(p.worktree))) {
        throw notActed("invalid_params", "worktree must be an absolute path on this target");
      }
      await this.refreshExternal(rt);
      this.checkWriter(rt, client, true);
      if (p.project === undefined || p.project === null) {
        if (p.worktree) throw notActed("invalid_params", "a worktree needs a project");
        if (rt.record.placement) {
          delete rt.record.placement;
          await rt.saveRecord();
          this.updateIndex(rt);
          const back = this.summaryOf(rt).project?.displayName ?? rt.record.cwd;
          this.noticeItem(rt, "moved", `Moved back to ${back} in HIRD · working directory unchanged`);
        }
        return { thread: this.summaryFor(rt, client.key) };
      }
      const project = this.projects.get(p.project);
      if (!project) throw notActed("invalid_params", `no project ${String(p.project)} on this target`);
      // The checkout: the one asked for, else the project's own (when it is in git).
      const placement: PlacementRecord = { projectId: project.id };
      let cwd = project.folder;
      if (p.worktree) {
        if (!project.repo) throw notActed("invalid_params", `${project.name} is not in a git repository, so it has no worktrees`);
        const loc = await this.repoOf(path.resolve(p.worktree), true);
        if (!loc || loc.repo !== project.repo.repo) throw notActed("invalid_params", `${p.worktree} is not a checkout of ${project.name}'s repository on this target`);
        placement.worktree = loc.root;
        if (loc.worktreeName) placement.worktreeName = loc.worktreeName;
        cwd = project.repo.relative === "." ? loc.root : path.join(loc.root, ...project.repo.relative.split("/"));
      } else if (project.repo) {
        placement.worktree = project.repo.root;
        if (project.repo.worktreeName) placement.worktreeName = project.repo.worktreeName;
      }
      if (placement.worktree && !placement.worktreeName) {
        const head = await this.git(placement.worktree, ["rev-parse", "--abbrev-ref", "HEAD"]);
        const branch = head.ok ? head.out.trim() : "";
        if (branch && branch !== "HEAD") placement.branch = branch;
        if (!this.gitStatus.has(placement.worktree)) void this.gitStatus.refresh(placement.worktree, true);
      }
      const eff = await this.computeEffective(rt);
      const moveCwd = (eff.capabilities ?? []).includes("threadMoveWorkingDirectory");
      let workingDirectory: string | null = null;
      if (moveCwd && path.resolve(cwd) !== path.resolve(rt.record.cwd)) {
        let isDir = false;
        try {
          isDir = fs.statSync(cwd).isDirectory();
        } catch {
          isDir = false;
        }
        if (!isDir) throw notActed("invalid_params", `the folder ${cwd} does not exist on this target`);
        // Two moves before a turn: the note still names where the agent last worked.
        const from = rt.record.cwdNote?.from ?? rt.record.cwd;
        rt.record.cwd = cwd;
        rt.record.cwdMoved = true;
        if (path.resolve(from) === path.resolve(cwd)) delete rt.record.cwdNote;
        else rt.record.cwdNote = { from, to: cwd };
        rt.record.repo = null;
        rt.record.repoResolved = false;
        workingDirectory = cwd;
      }
      rt.record.placement = placement;
      await rt.saveRecord();
      if (workingDirectory) await this.resolveProject(rt, true);
      this.updateIndex(rt);
      const where = placement.worktree && p.worktree ? `${project.name} · ${placement.worktreeName ?? placement.branch ?? placement.worktree}` : project.name;
      const running = rt.activeTurn ? " (from its next turn; the running turn goes on where it is)" : "";
      this.noticeItem(
        rt,
        "moved",
        workingDirectory ? `Moved to ${where} · working directory now ${workingDirectory}${running}` : `Moved to ${where} in HIRD · working directory unchanged`,
      );
      // The agent works in a project's folder from its next turn: that folder, like a new thread's.
      const inst = this.registry.get(rt.record.instance);
      if (workingDirectory && inst) this.trustNotice(rt, await this.trustProjectFolder(inst, workingDirectory));
      const thread = this.summaryFor(rt, client.key);
      return workingDirectory ? { thread, workingDirectory } : { thread };
    });
  }

  /**
   * `set_worktree` (agent-reported-worktree): the agent says which checkout of its project's
   * repository it works in — typically a `.wt/<name>` it made after starting in the project's
   * own folder. Only where HIRD lists the thread changes (its placement, so the sidebar shows
   * that checkout's branch and counts); the working directory is the agent's own business.
   * `folder` is absolute or relative to the thread's working directory.
   */
  async agentSetWorktree(rt: ThreadRuntime, folder: string): Promise<{ root: string; label: string; branch: string | null }> {
    if (rt.deleted) throw new Error("This thread no longer exists in HIRD.");
    if (rt.record.archived) throw new Error("An archived thread cannot report a worktree.");
    const at = path.resolve(rt.record.cwd, folder);
    let isDir = false;
    try {
      isDir = fs.statSync(at).isDirectory();
    } catch {
      isDir = false;
    }
    if (!isDir) throw new Error(`The folder ${at} does not exist on this target.`);
    const loc = await this.repoOf(at, true);
    if (!loc) throw new Error(`${at} is not inside a git repository.`);
    // The project it is listed in: where the user placed it, else the one its folder belongs to.
    const s = this.summaryOf(rt);
    const project = s.project?.kind === "user" && s.project.id ? this.projects.get(s.project.id) : undefined;
    const ownRepo = project?.repo?.repo ?? rt.record.repo?.repo;
    if (!ownRepo) throw new Error("Your thread is not in a git repository HIRD knows, so it has no worktrees to choose from.");
    if (loc.repo !== ownRepo) throw new Error(`${at} is a checkout of another repository than your project's.`);
    const head = await this.git(loc.root, ["rev-parse", "--abbrev-ref", "HEAD"]);
    const named = head.ok ? head.out.trim() : "";
    const branch = named && named !== "HEAD" ? named : null;
    const label = loc.worktreeName ?? branch ?? path.basename(loc.root);
    if (!project) throw new Error("Your thread is not listed in a project, so HIRD cannot list it in another checkout.");
    const before = rt.record.placement;
    if (!this.gitStatus.has(loc.root)) void this.gitStatus.refresh(loc.root, true);
    if (before?.projectId === project.id && before.worktree === loc.root) return { root: loc.root, label, branch };
    const placement: PlacementRecord = { projectId: project.id, worktree: loc.root };
    if (loc.worktreeName) placement.worktreeName = loc.worktreeName;
    if (branch) placement.branch = branch;
    rt.record.placement = placement;
    await rt.saveRecord();
    this.updateIndex(rt);
    this.noticeItem(rt, "moved", `The agent reports working in ${label}${branch && branch !== label ? ` (${branch})` : ""} · listed there in HIRD`);
    return { root: loc.root, label, branch };
  }

  private async discovered(instance: Instance, info: NativeThreadInfo, capped?: boolean, store = this.storeNow(instance.config.id), observation?: ProviderEventBinding): Promise<ThreadRuntime | undefined> {
    if (this.retiredBinding(instance.config.id, store, info.native)) return undefined;
    const known = observation
      ? this.observedThreadId(instance.config.id, info.native, observation)
      : this.byNative.get(instance.config.id, info.native, store);
    let rt = known ? this.threads.get(known) : undefined;
    const metadataWasPending = !!rt?.record.metadataPending;
    const parentWasUnknown = !rt || rt.deleted || metadataWasPending;
    // Seen outside a scan (a harness event): only the age cap can be checked here.
    const ageCap = this.caps.enabled && this.caps.maxAgeDays > 0 ? new Date(Date.now() - this.caps.maxAgeDays * 86_400_000).toISOString() : null;
    const isCapped = capped ?? (!!ageCap && info.updatedAt < ageCap);
    if (!rt || rt.deleted) {
      rt = await this.createThread(
        instance,
        info.native,
        {
          cwd: info.cwd,
          originKind: info.originKind === "hird" ? "programmatic" : info.originKind,
          title: info.title ?? null,
          preview: info.preview ?? null,
          model: info.model ?? null,
          archived: info.archived ?? false,
          createdAt: info.createdAt,
          updatedAt: info.updatedAt,
          ...(instance.config.kind === "codex" ? { metadataPending: false } : {}),
          ...(isCapped ? { capped: true } : {}),
        },
        false, store,
      );
    } else {
      // Keep HIRD's working directory for threads it started or explicitly moved.
      const r = rt.record;
      if (this.needsMetadata(rt)) {
        r.metadataPending = false;
        r.createdAt = info.createdAt;
        if (metadataWasPending) r.capped = isCapped;
        if (r.originKind !== "hird") r.originKind = info.originKind === "hird" ? "programmatic" : info.originKind;
      }
      if (r.originKind !== "hird" && info.cwd && !r.cwdMoved && !r.placement && info.cwd !== r.cwd) {
        r.cwd = info.cwd;
        r.repo = null;
        r.repoResolved = false;
      }
      if (!r.repoResolved) this.refreshProjectInBackground(rt);
      // Discovery can read ahead of notifications still being written to this journal.
      const journalPreview = this.journalPreviews.get(rt);
      const useNativePreview = !rt.journal?.hasUncommittedEntries && info.preview != null;
      if (!rt.journal?.hasUncommittedEntries) {
        r.title = info.title ?? r.title ?? null;
        r.preview = info.preview ?? r.preview ?? null;
        if (info.updatedAt > r.updatedAt) {
          r.updatedAt = info.updatedAt;
          // History HIRD did not see (hirdd was stopped, or the conversation is external).
          this.textSearch?.nativeChanged(rt, info.updatedAt);
        }
      }
      r.model = info.model ?? r.model ?? null;
      r.archived = info.archived ?? r.archived ?? false;
      await rt.saveRecord();
      if (useNativePreview && this.journalPreviews.get(rt) === journalPreview) this.journalPreviews.delete(rt);
    }
    // A harness sub-agent (D151): filed under its parent, which now counts it.
    if (info.parent && info.subagent) {
      const r = rt.record;
      const changed = r.nativeParent !== info.parent || canonical(r.subagent ?? null) !== canonical(info.subagent);
      if (changed) {
        if (r.nativeParent !== info.parent) r.nativeParentThreadId = undefined;
        r.nativeParent = info.parent;
        r.subagent = { ...info.subagent };
        if (r.originKind !== "hird") r.originKind = info.originKind === "hird" ? "programmatic" : info.originKind;
        await rt.saveRecord();
        this.linkSubagent(rt);
      }
    }
    await this.rememberSubagentParent(rt);
    if (metadataWasPending) this.appendControl(rt);
    this.updateIndex(rt);
    const parent = this.subagentParent(rt);
    if (parent) this.updateIndex(parent);
    // Sub-agents filed before their parent was known name it now.
    if (parentWasUnknown) for (const kid of this.subagentKids.get(this.nativeKey(instance.config.id, info.native)) ?? []) {
      const k = this.threads.get(kid);
      if (k && !k.deleted) {
        await this.rememberSubagentParent(k);
        this.updateIndex(k);
      }
    }
    return rt;
  }

  private commandController(rt: ThreadRuntime): ThreadRuntime | undefined {
    if (rt.commandController) {
      const id = this.byNative.get(rt.record.instance, rt.commandController, this.storeNow(rt.record.instance));
      return id ? this.threads.get(id) : undefined;
    }
    return this.subagentReadOnly(rt) ? this.subagentParent(rt) : rt;
  }

  /**
   * What a thread is doing (`ThreadSummary.state`). A thread with no turn of its own whose
   * harness sub-agents still work (D151) — an orchestrator that ended its turn while its
   * background agents run — is waiting on them, as on mesh workers (D188), until they end
   * and the harness resumes it.
   */
  hasPendingUserWork(rt: ThreadRuntime): boolean {
    return rt.pendingRequestCount() > 0 || rt.pendingProposalCount() > 0 || this.requestStorage.has(rt) || this.channels.threadHasPending(rt.id)
      || this.journalHasUnverifiedRequest(rt);
  }

  private journalHasUnverifiedRequest(rt: ThreadRuntime): boolean {
    if (!rt.requestLedgerUnknown || !rt.journal) return false;
    if (rt.journal.unreadableRequestIds().size) return true;
    for (const item of rt.journal.unresolvedRequestItems()) if (item.state === "pending") return true;
    return false;
  }

  private stateOf(rt: ThreadRuntime, depth = 0): ThreadSummary["state"] {
    const r = rt.committedRecord;
    if (this.hasPendingUserWork(rt)) return "needsAttention";
    if (r.hold) return "stopped";
    if (rt.waiting.size > 0) return "waiting";
    if (this.publishedTurn(rt)) return "running";
    if (this.subagentsWorking(rt, depth)) return "waiting";
    if (rt.lastStatus === "failed") return "failed";
    return (r.subagent ? subagentState(r.subagent.status) : null) ??
      (rt.lastStatus === "completed" && (r.spawnedBy || r.subagent || r.resourceIncident) ? "done" : "idle");
  }

  private publishedTurn(rt: ThreadRuntime): TurnId | null {
    const pending = this.turnBegins.get(rt);
    return pending && pending.turnId === rt.activeTurn && !pending.published ? null : rt.activeTurn;
  }

  /** Whether any of a thread's harness sub-agents is running, waiting, or needs the user. */
  private subagentsWorking(rt: ThreadRuntime, depth: number): boolean {
    if (depth > 8 || !rt.record.native) return false;
    const kids = this.subagentKids.get(this.nativeKey(rt.record.instance, rt.record.native));
    if (!kids) return false;
    for (const id of kids) {
      const k = this.threads.get(id);
      if (!k || k.deleted || k === rt) continue;
      const st = k.journal?.hasUncommittedEntries ? this.threadViews.get(k)?.summary.state : this.stateOf(k, depth + 1);
      if (st === "running" || st === "waiting" || st === "needsAttention") return true;
    }
    return false;
  }

  /** The sidebar summary of a thread, with `control: "free"` (applied per client). */
  summaryOf(rt: ThreadRuntime): ThreadSummary {
    return this.committedThreadView(rt).summary;
  }

  private committedThreadView(rt: ThreadRuntime): CommittedThreadView {
    const previous = this.threadViews.get(rt);
    if (previous && rt.journal?.hasUncommittedEntries) return previous;
    return {
      summary: this.makeSummary(rt),
      holder: this.runtimeHolder(rt),
      activeTurn: this.publishedTurn(rt),
      takeOverBlocked: rt.committedRecord.metadataPending ? METADATA_PENDING : rt.external.takeOverBlocked ?? undefined,
      effective: rt.effective,
      queued: this.queuedOf(rt),
    };
  }

  private makeSummary(rt: ThreadRuntime): ThreadSummary {
    const r = rt.committedRecord;
    const state = this.stateOf(rt);
    const s: ThreadSummary = {
      id: r.id,
      instance: r.instance,
      nativeId: r.native,
      title: r.titleOverride ?? r.generatedTitle ?? r.title ?? "Untitled",
      preview: capPreview(this.journalPreviews.get(rt)?.text ?? r.preview ?? ""),
      cwd: r.cwd,
      state,
      control: "free",
      turnActive: !!this.publishedTurn(rt),
      permissionMode: r.selectedMode ?? rt.effective?.applied?.mode ?? null,
      originKind: r.originKind,
      createdAt: r.createdAt,
      updatedAt: r.updatedAt,
      archived: r.archived === true && !r.protectedArchive && state !== "needsAttention",
      agents: r.agents ?? "ask",
    };
    const away = this.nativeDeleteUnavailable(rt, r) ?? this.storeAway(rt, r) ?? (r.metadataPending ? METADATA_PENDING : null);
    if (away) s.unavailable = away;
    else if (rt.runningCommands.length) {
      const controller = this.commandController(rt);
      s.runningCommands = rt.runningCommands.map((c) => ({
        ...c, ...(controller && controller !== rt && { controller: controller.id }), canStop: c.canStop && !!controller,
      }));
    }
    if (r.hold) s.hold = r.hold;
    if (r.fast) s.fast = true;
    if (r.ultrafast) s.ultrafast = true;
    const model = this.modelOf(rt, r);
    if (model) {
      s.model = model;
      const instance = this.registry.get(r.instance);
      if (instance && this.registry.modelIsOff(instance, model)) s.modelOff = true;
    }
    if (r.forkedFrom) s.forkedFrom = r.forkedFrom;
    const promoted = this.btwPromotions.get(rt.id);
    if (r.related || promoted) {
      const related = [...new Set([...(r.related ?? []), ...(promoted ?? [])])]
        .filter(id => { const linked = this.threads.get(id); return linked && !linked.deleted; });
      if (related.length) s.related = related;
    }
    if (r.linkedChildren?.length) s.linkedChildren = r.linkedChildren;
    if (r.artifacts?.length) s.artifacts = [...r.artifacts];
    if (r.gist) s.gist = { ...r.gist };
    if (r.spawnedBy) s.spawnedBy = r.spawnedBy;
    if (r.resourceIncident) s.resourceIncident = r.resourceIncident;
    if (r.schedule) s.schedule = r.schedule;
    if (r.surface) s.surface = r.surface;
    this.mesh?.decorate(rt, s);
    // A harness's own sub-agent (D151) is listed under its parent like a worker; a parent
    // counts its sub-agents among its children.
    if (r.subagent) {
      s.subagent = { ...r.subagent };
      // The stored address only feeds display. Control, answers and native work use
      // subagentParent, which resolves the current runtime against its native binding.
      const historical = r.nativeParentThreadId;
      const parent = this.subagentParent(rt, r)?.id
        ?? (historical && !this.threads.has(historical) ? historical : undefined);
      if (parent) s.spawnedBy ??= this.addressHere(parent);
    }
    const subagents = this.subagentCount(rt);
    if (subagents > 0) s.children = (s.children ?? 0) + subagents;
    // Where the user moved it (D144) wins over the folder rule, while its project exists.
    const placed = r.placement ? this.projects.get(r.placement.projectId) : undefined;
    s.project = placed ? userProjectRef(placed) : projectRefFor(this.projects.byName(), { folder: r.cwd, repo: r.repo ?? null });
    if (placed && r.placement) {
      const pl: ThreadPlacement = { project: placed.id };
      const root = r.placement.worktree;
      if (root) {
        const branch = this.gitStatus.get(root)?.branch ?? r.placement.branch ?? null;
        pl.worktree = root;
        const name = r.placement.worktreeName ?? branch;
        if (name) pl.worktreeName = name;
        s.worktree = { path: root, ...(branch ? { branch } : {}) };
      }
      s.placement = pl;
    }
    if (r.repo) {
      s.repo = r.repo;
      const git = this.gitStatus.get(r.repo.root);
      if (git) s.git = git;
      if (!s.placement?.worktree) s.worktree = { path: r.repo.root, ...(git?.branch ? { branch: git.branch } : {}) };
      if (git?.branch) s.branch = git.branch;
    }
    // Placed in another checkout (a move, or the agent's `set_worktree`): the row's branch and
    // counts are that checkout's, not those of the folder it started in.
    const placedRoot = s.placement?.worktree;
    if (placedRoot && placedRoot !== r.repo?.root) {
      const git = this.gitStatus.get(placedRoot);
      if (git) {
        s.git = git;
        if (git.branch) s.branch = git.branch;
      } else {
        delete s.git;
        if (r.placement?.branch) s.branch = r.placement.branch;
      }
    }
    return s;
  }

  /**
   * Why the thread cannot be used while its instance leads to another store than the one it
   * is bound to (P10, P300), or null. Unknown keys on either side are not evidence.
   */
  storeAway(rt: ThreadRuntime, record = rt.record): string | null {
    const bound = record.storeKey;
    const inst = this.registry.get(record.instance);
    const now = inst?.descriptor.store.key ?? null;
    if (!bound || !now || bound === now) return null;
    return `${inst!.descriptor.displayName} now uses another store${inst!.descriptor.store.home ? ` (${inst!.descriptor.store.home})` : ""}. This thread belongs to the one it used before; change the instance's harness home back in Settings → Providers to use it.`;
  }

  /** Refuses to drive a thread of another store than its instance's now (P10, P300). */
  private checkStore(rt: ThreadRuntime): void {
    const away = this.nativeDeleteUnavailable(rt) ?? this.storeAway(rt);
    if (away) throw rpc("provider_unavailable", away);
  }

  private nativeDeleteUnavailable(rt: ThreadRuntime, record = rt.record): string | null {
    switch (record.nativeDeleteInterrupted) {
      case "removed": return "The session was deleted in the harness. HIRD kept its history.";
      case "reported": return "The harness reported this session deleted. HIRD kept its history.";
      case "unverified": return "HIRD could not verify whether the session is still available in the harness.";
      default: return null;
    }
  }

  private recoverInstanceCommands(instance: Instance, discover = false): Promise<void> {
    const provider = instance.provider;
    const store = instance.descriptor.store.key;
    if (!provider?.recoverCommands || !store || !["ready", "needsAuth"].includes(instance.descriptor.status)) return Promise.resolve();
    const existing = this.commandRecoveryRuns.get(instance);
    if (existing) return existing;
    // The journal fallback also covers an upgrade from a daemon predating runtime inventory.
    const owners = this.allThreads().filter(rt => rt.record.instance === instance.config.id && rt.record.storeKey === store
      && (rt.recoveringCommands || (rt.legacyCommandInventory && rt.journal?.entries().some(({ event }) => event.type === "itemCompleted"
        && event.item.kind === "notice" && event.item.id.startsWith("notice:command:")))));
    if (!discover && !owners.length) return Promise.resolve();
    const work = provider.recoverCommands(owners.map(rt => ({ thread: rt.record.native, controller: rt.commandController ?? rt.record.nativeParent ?? undefined })))
      .catch(error => this.opts.log(`command inventory recovery: ${error}`))
      .finally(() => this.commandRecoveryRuns.delete(instance));
    this.commandRecoveryRuns.set(instance, work);
    return work;
  }

  private async reconcileCommands(rt: ThreadRuntime, commands: import("../protocol/generated/types.js").RunningCommand[], confirmed: boolean, admission?: InputAdmission): Promise<void> {
    // The inventory and its ingress position share one durable replacement. If the
    // ingress cursor lagged a completed runtime write, an older replay cannot
    // manufacture an ending by replacing today's inventory with yesterday's.
    const replay = admission?.ingress?.replay === true;
    const ended = rt.recoveringCommands && confirmed ? rt.runningCommands.filter(c => !commands.some(next => next.id === c.id)) : [];
    for (const command of ended) {
      const item: Item = { id: `notice:command-ended:${command.id}`, turnId: "", kind: "notice", status: "completed", noticeKind: "info",
        text: `Background command is no longer running in the harness: ${command.command}` };
      if (!this.journalOf(rt).itemStateAt(item.id, this.journalOf(rt).headSeq)) await this.appendDurable(rt, { type: "itemCompleted", item });
    }
    const observations = confirmed ? commands : [...commands, ...rt.runningCommands.filter(c => !commands.some(next => next.id === c.id))];
    rt.runningCommands = observations.map(c => ({ ...c, ...((replay || !confirmed) && { canStop: false }), observedAt: rt.runningCommands.find(prev => prev.id === c.id)?.observedAt ?? c.observedAt }));
    rt.recoveringCommands = (replay || !confirmed) && rt.runningCommands.length > 0;
    rt.legacyCommandInventory = false;
    if (admission?.ingress) rt.commandInventoryPosition = admission.ingress.position;
    await rt.saveRuntime();
  }

  private clearInstanceCommands(id: string): void {
    for (const rt of this.allThreads()) {
      if (rt.record.instance !== id || !rt.runningCommands.length) continue;
      // A replacement adapter must confirm the same-store observation before
      // it can stop the process. Changing endpoints is not proof of an ending.
      rt.runningCommands = rt.runningCommands.map(c => ({ ...c, canStop: false }));
      rt.recoveringCommands = true;
      this.updateIndex(rt);
    }
    this.activity.emit();
  }

  /** After an instance's configuration changed: its threads' availability, then its listing. */
  async instanceChanged(id: string): Promise<void> {
    const inst = this.registry.get(id);
    if (!inst) return;
    for (const rt of this.allThreads()) if (rt.record.instance === id) this.updateIndex(rt);
    await this.scanInstance(inst);
  }

  setModelEnabled(instance: string, model: string, enabled: unknown): void {
    if (!this.registry.setModelEnabled(instance, model, enabled)) return;
    for (const rt of this.allThreads()) {
      if (rt.record.instance === instance && this.modelOf(rt) === model) this.updateIndex(rt);
    }
  }

  holderOf(rt: ThreadRuntime): Holder {
    return this.committedThreadView(rt).holder;
  }

  private runtimeHolder(rt: ThreadRuntime): Holder {
    // Read-only ownership requires positive evidence of an external writer.
    const ext = rt.external.external ? rt.external.holder ?? "another program" : null;
    const driver = (this.publishedTurn(rt) ? rt.driver : null) ?? rt.compactDriver;
    return { driver: driver?.key ?? null, driverHost: driver?.host ?? null, external: ext };
  }

  private summaryFor(rt: ThreadRuntime, key: string): ThreadSummary {
    const { summary, holder } = this.committedThreadView(rt);
    return this.renderSummary(summary, holder, key);
  }

  renderSummary(summary: ThreadSummary, holder: Holder, clientKey: string): ThreadSummary {
    const c = controlFor(holder, clientKey);
    const out: ThreadSummary = { ...summary, control: c.control };
    if (c.controlHolder) out.controlHolder = c.controlHolder;
    else delete out.controlHolder;
    return out;
  }

  /**
   * Work inside a running turn is activity: a long turn would otherwise show the age of its
   * start in the sidebar. Throttled so streaming items cost at most one record write and one
   * index update per `ACTIVITY_TOUCH_MS`.
   */
  private touchActivity(rt: ThreadRuntime): void {
    if (rt.deleted) return;
    const now = Date.now();
    const last = Date.parse(rt.record.updatedAt);
    if (Number.isFinite(last) && now - last < (this.opts.activityTouchMs ?? ACTIVITY_TOUCH_MS)) return;
    rt.record.updatedAt = nowIso();
    this.trackProviderEvent("thread activity could not be saved", rt.saveRecord().then(() => this.updateIndex(rt)));
  }

  updateIndex(rt: ThreadRuntime): void {
    if (rt.deleted) return;
    if (rt.opening || rt.journal?.hasUncommittedEntries) {
      this.deferredIndex.add(rt);
      return;
    }
    this.deferredIndex.delete(rt);
    this.textSearch?.observe(rt);
    this.mesh?.checkWakeEligibility?.(rt);
    // Active again: it is among the most recent now.
    if (rt.record.capped && rt.activeTurn) {
      rt.record.capped = false;
      this.trackProviderEvent("thread index activation could not be saved", rt.saveRecord().then(() => this.updateIndex(rt)));
    }
    if (!this.listed(rt)) {
      if (this.index.remove(rt.id)) {
        this.broadcast("thread/removed", { threadId: rt.id, token: this.index.token });
        // Its parent counts one sub-agent fewer (D151).
        const parent = this.subagentParent(rt);
        if (parent) this.updateIndex(parent);
      }
      return;
    }
    const view = this.committedThreadView(rt);
    this.threadViews.set(rt, view);
    const { summary, holder } = view;
    if (!this.index.upsert(summary, holder)) return;
    const token = this.index.token;
    for (const c of this.clients) c.notify("thread/updated", { thread: this.renderSummary(summary, holder, c.key), token });
    this.mesh?.stateChanged(rt);
    // A sub-agent's state decides whether its parent waits on it (D188).
    if (rt.record.subagent) {
      const parent = this.subagentParent(rt);
      if (parent && parent !== rt) this.updateIndex(parent);
    }
  }

  broadcast(method: string, params: unknown): void {
    for (const c of this.clients) c.notify(method, params);
  }

  /**
   * The turns a restart of this instance's daemon would interrupt (P633): every thread of an
   * instance on the same store (one daemon serves it) with a running turn in HIRD, or known to
   * be in use in another program. The confirmation lists them.
   */
  maintenanceInterrupts(instanceId: string): InterruptedTurn[] {
    const key = this.registry.get(instanceId)?.descriptor.store.key ?? null;
    const sameDaemon = new Set(this.registry.all()
      .filter((i) => i.config.id === instanceId || (key !== null && i.descriptor.store.key === key))
      .map((i) => i.config.id));
    const out: InterruptedTurn[] = [];
    for (const rt of this.threads.values()) {
      if (rt.deleted || !sameDaemon.has(rt.record.instance)) continue;
      const elsewhere = rt.external.external;
      if (!rt.activeTurn && !elsewhere) continue;
      // The title the thread list shows (the harness's own can start with HIRD's input blocks).
      const title = this.summaryOf(rt).title ?? null;
      out.push({ threadId: rt.id, ...(title ? { title } : {}), elsewhere });
    }
    return out;
  }

  hasRunningTurn(): boolean {
    for (const rt of this.threads.values()) {
      if (!rt.deleted && (rt.activeTurn || rt.compactDriver)) return true;
    }
    return false;
  }

  busy(forHandover = false): { runningTurns: number; pendingRequests: number; runningCommands: number } {
    let runningTurns = 0;
    let pendingRequests = this.channels.waiting + this.deletedQuestions.waiting;
    let runningCommands = this.terminals.list().length;
    for (const rt of this.threads.values()) {
      if (rt.deleted) continue;
      if (rt.activeTurn || rt.compactDriver) runningTurns++;
      const pending = forHandover
        ? [...rt.requests.values()].filter(r => r.state === "pending" && !this.requestCanSurviveHandover(rt, r)).length
        : rt.pendingRequestCount();
      pendingRequests += Math.max(pending, Number(this.requestStorage.has(rt) || this.journalHasUnverifiedRequest(rt)));
      runningCommands += rt.runningCommands.length;
    }
    return { runningTurns, pendingRequests, runningCommands };
  }

  /** A durable orphan is still user work, but does not need this daemon to stay alive.
   * Preserve unverified storage and any request with a live delivery channel. */
  private requestCanSurviveHandover(rt: ThreadRuntime, rec: RequestRecord): boolean {
    if (rt.requestLedgerUnknown || (rec.turnId && rt.activeTurn === rec.turnId)) return false;
    // HIRD-owned permission prompts and schedule proposals intentionally outlive their asking turn.
    if (hirdOwnRequest(rec)) return false;
    if (this.isQuestion(rec)) return this.questionDismissal(rt, rec)?.kind === "local";
    if (!rec.turnId) return false;
    const provider = this.registry.get(rt.record.instance)?.provider;
    if (provider?.hasPendingRequest?.(rt.record.native, rec.requestId)) return false;
    return this.journalOf(rt).entries().some(({ event }) =>
      event.type === "turnCompleted" && event.turnId === rec.turnId);
  }

  // ── Journal ────────────────────────────────────────────────────────────────────────────

  private journalOf(rt: ThreadRuntime) {
    const journal = rt.openJournal(this.opts.journal, false);
    if (!this.attachedJournals.has(rt)) {
      journal.enableMaintenance(() => this.scheduleJournalMaintenance(rt));
      journal.onAppend(({ event, meta }) => {
        rt.projection?.apply(event);
        this.applyJournalView(rt, event);
        if (meta?.output) {
          this.spoolFilesSeen.add(rt);
          this.measureOutputs(rt);
        }
        for (const client of this.clients) client.wake(rt.id);
        if (!journal.hasUncommittedEntries && this.deferredIndex.has(rt) && !this.scheduledIndex.has(rt)) {
          // Settle runtime state that belongs to the just-published batch before indexing.
          this.scheduledIndex.add(rt);
          setImmediate(() => {
            this.scheduledIndex.delete(rt);
            if (!this.deferredIndex.has(rt) || this.closing) return;
            try { this.updateIndex(rt); }
            catch (error) { this.threadBackgroundFailure(rt, "publishing the thread index", error); }
          });
        }
      });
      journal.onPublishedRewrite(() => {
        if (this.spoolFilesSeen.has(rt)) this.scheduleOutputSweep(rt);
      });
      this.attachedJournals.add(rt);
    }
    return journal;
  }

  private applyJournalView(rt: ThreadRuntime, event: ThreadEvent): void {
    switch (event.type) {
      case "itemStarted":
      case "itemUpdated":
      case "itemCompleted": {
        const { item } = event;
        const wasWaiting = rt.waiting.size > 0;
        if (item.kind === "meshWait" && item.status === "inProgress" && event.type !== "itemCompleted") rt.waiting.add(item.id);
        else rt.waiting.delete(item.id);
        if (wasWaiting !== (rt.waiting.size > 0)) this.deferredIndex.add(rt);
        if (event.type !== "itemCompleted") break;
        if (item.kind === "agentMessage" && item.text) {
          rt.record.preview = cutUtf16(item.text, 120);
          this.journalPreviews.set(rt, { text: rt.record.preview });
          this.deferredIndex.add(rt);
        }
        this.textSearch?.completed(rt, item);
        this.mesh?.itemCompleted(rt, item);
        break;
      }
      case "usageUpdated":
        if (event.tokens) rt.tokens = event.tokens;
        if (event.context) rt.context = event.context;
        break;
    }
  }

  private enableJournalMaintenance(rt: ThreadRuntime): Journal {
    const journal = rt.openJournal(this.opts.journal, false);
    journal.enableMaintenance(() => this.scheduleJournalMaintenance(rt));
    return journal;
  }

  private scheduleJournalMaintenance(rt: ThreadRuntime): void {
    if (this.admissionStopped || rt.deleted) return;
    this.journalsDue.add(rt);
    this.runJournalMaintenance();
  }

  private runJournalMaintenance(): void {
    if (this.admissionStopped || !this.journalMaintenanceReady || !this.journalsDue.size || this.journalMaintenance) return;
    this.journalMaintenance = (async () => {
      while (this.journalsDue.size && !this.admissionStopped) {
        await new Promise<void>(resume => setImmediate(resume));
        const thread = this.journalsDue.values().next().value;
        if (!thread || this.admissionStopped) break;
        this.journalsDue.delete(thread);
        if (thread.deleted || this.legacyRetention.has(thread.id) || this.requestProtectedByDelete(thread.id)) continue;
        try {
          await thread.journal?.maintain(!thread.activeTurn && !thread.opening && !thread.dispatching);
        } catch (error) {
          this.opts.log(`thread ${thread.id}: journal maintenance failed: ${(error as Error).message}`);
        }
      }
    })().finally(() => {
      this.journalMaintenance = undefined;
      this.runJournalMaintenance();
    });
  }

  private append(rt: ThreadRuntime, event: ThreadEvent, meta?: JournalEntry["meta"], admission?: InputAdmission): JournalEntry {
    if (event.type !== "itemDelta" && !this.flushDeltas(rt)) {
      throw rt.deltaWriteFailure?.error ?? new StorageBackpressure("earlier journal deltas are waiting for storage");
    }
    const entry = this.journalOf(rt).append(event, meta, false, admission?.retained ? 0 : admission?.bytes);
    if (admission) admission.retained = true;
    return entry;
  }

  private appendObserved(rt: ThreadRuntime, event: ThreadEvent, admission?: InputAdmission, meta?: JournalEntry["meta"]): void | Promise<void> {
    if (admission?.ingress) return this.appendDurable(rt, event, undefined, meta, undefined, admission).then(() => {});
    try {
      this.append(rt, event, meta, admission);
    } catch (error) {
      if (!(error instanceof StorageBackpressure) || !admission) throw error;
      // A pre-write refusal leaves the event in its already-accounted provider lane.
      return (rt.deltaWaiting ?? this.opts.persistence.waitForCapacity()).then(() => this.appendObserved(rt, event, admission, meta));
    }
  }

  private appendDurable(rt: ThreadRuntime, event: ThreadEvent, prerequisite?: Promise<void>, meta?: JournalEntry["meta"], beforePublish?: () => Promise<void>, admission?: InputAdmission): Promise<JournalEntry> {
    if (!this.flushDeltas(rt)) {
      void prerequisite?.catch(() => {});
      if (rt.deltaWriteFailure) return Promise.reject(rt.deltaWriteFailure.error);
      return rt.deltaWaiting!.then(() => this.appendDurable(rt, event, prerequisite, meta, beforePublish, admission));
    }
    const journal = this.journalOf(rt);
    if (!this.threadViews.has(rt)) this.threadViews.set(rt, this.committedThreadView(rt));
    if (admission?.ingress) {
      const { id, position } = admission.ingress;
      meta = { ...meta, ingress: { id, position } };
    }
    return journal.appendDurable(event, meta, prerequisite, beforePublish, admission);
  }

  private async waitForProjection(rt: ThreadRuntime, providerEvents: boolean): Promise<void> {
    if (this.requestStorage.has(rt)) return;
    const readers = this.projectionReaders.get(rt) ?? new Set<() => void>();
    this.projectionReaders.set(rt, readers);
    let stalled!: () => void;
    const storageStalled = new Promise<void>(resolve => { stalled = resolve; });
    readers.add(stalled);
    const completed = (async () => {
      // Provider events still being handled are journaled after the page's position and reach
      // the subscriber live. Only a projection that merges the harness's own history must wait
      // for them, so that an item is not taken from the harness while its event is in flight.
      if (providerEvents) await this.providerTails.get(this.nativeKey(rt.record.instance, rt.record.native));
      await this.requestWrites.get(rt);
      await this.turnBegins.get(rt)?.committed;
      // Only what was reserved by now: a streaming turn keeps appending, and waiting for the
      // queue to be empty would hold an opening read for as long as the turn produces events.
      await rt.journal?.drainReserved();
    })();
    try { await Promise.race([completed, storageStalled]); }
    finally {
      readers.delete(stalled);
      if (!readers.size) this.projectionReaders.delete(rt);
    }
  }

  private appendControl(rt: ThreadRuntime): void {
    const ev: ControlChangedEvent & { type: "controlChanged" } = { type: "controlChanged", control: "free" };
    if (rt.activeTurn) ev.activeTurn = rt.activeTurn;
    const driver = rt.driver ?? rt.compactDriver;
    const external = this.runtimeHolder(rt).external;
    const holder = external ?? driver?.host ?? null;
    if (holder) ev.holder = holder;
    const blocked = rt.record.metadataPending ? METADATA_PENDING : rt.external.takeOverBlocked;
    if (external && blocked) ev.takeOverBlocked = blocked;
    this.append(rt, ev, { driver: driver?.key ?? null, external: !!external });
  }

  private restoreJournalEvent(event: ThreadEvent): ThreadEvent {
    if (event.type !== "itemStarted" && event.type !== "itemCompleted") return event;
    const item = restoreGeneratedImage(event.item, (bytes, name) => this.storeToolImage(bytes, name));
    return item === event.item ? event : { ...event, item };
  }

  private storeToolImage(bytes: Buffer, name: string): { uploadId: string; name: string } | null {
    try {
      return this.uploads.storeToolImage(bytes, name);
    } catch (error) {
      this.providerInputFailed = true;
      this.opts.persistence.failed("tool image publication", error);
      throw error;
    }
  }

  /** Renders a journal entry's event for one client (control is relative to the receiver). */
  renderEvent(entry: JournalEntry, clientKey: string): ThreadEvent {
    if (entry.event.type !== "controlChanged" || !entry.meta) return this.restoreJournalEvent(entry.event);
    const c = controlFor({ driver: entry.meta.driver ?? null, external: entry.meta.external ? entry.event.holder ?? "another program" : null }, clientKey);
    const ev: ThreadEvent = { ...entry.event, control: c.control };
    return ev;
  }

  /** Coalesces a delta; sequence numbers are assigned only when it is flushed. */
  private delta(rt: ThreadRuntime, itemId: string, field: "text" | "reasoning" | "output", delta: string, admission?: InputAdmission): void {
    if (delta.length === 0) return;
    if (admission) admission.retained = true;
    const inputBytes = admission?.bytes ?? 0;
    const key = `${itemId}\u0000${field}`;
    const prev = rt.pendingDeltas.get(key);
    if (prev) {
      prev.delta += delta;
      prev.inputBytes += inputBytes;
    } else rt.pendingDeltas.set(key, { itemId, field, delta, inputBytes });
    rt.pendingDeltaBytes += delta.length;
    if (rt.pendingDeltaBytes >= this.opts.coalesceBytes) this.flushDeltas(rt);
    else if (!rt.flushTimer) rt.flushTimer = setTimeout(() => this.flushDeltas(rt), this.opts.coalesceMs);
  }

  flushDeltas(rt: ThreadRuntime): boolean {
    if (rt.flushTimer) {
      clearTimeout(rt.flushTimer);
      rt.flushTimer = null;
    }
    if (rt.pendingDeltas.size === 0) return true;
    if (rt.deltaWriteFailure) return false;
    try {
      const journal = this.journalOf(rt);
      for (const [key, d] of rt.pendingDeltas) {
        const ev: ThreadEvent = { type: "itemDelta", itemId: d.itemId, field: d.field, delta: d.delta };
        journal.append(ev, undefined, false, d.inputBytes);
        rt.pendingDeltas.delete(key);
        rt.pendingDeltaBytes -= d.delta.length;
      }
      return true;
    } catch (error) {
      if (error instanceof StorageBackpressure) {
        if (!rt.deltaWaiting) {
          recordCount("journal delta waits for storage");
          rt.deltaWaiting = this.opts.persistence.waitForCapacity().then(() => {
            rt.deltaWaiting = undefined;
            if (!rt.deleted && !this.closing) this.flushDeltas(rt);
          }, (failure: unknown) => {
            rt.deltaWaiting = undefined;
            rt.deltaWriteFailure = { error: failure };
          });
        }
      } else {
        // An uncertain file failure must stay visible. Do not retry it or discard the delta.
        rt.deltaWriteFailure = { error };
        this.threadBackgroundFailure(rt, "writing a journal delta", error);
      }
      return false;
    }
  }

  private threadBackgroundFailure(rt: ThreadRuntime, operation: string, error: unknown): void {
    this.providerInputFailed = true;
    recordCount("thread background storage fault");
    this.opts.log(`thread ${rt.id}: ${operation}: ${error}`);
  }

  // ── Projection and snapshots ───────────────────────────────────────────────────────────

  /** Resolve a cached running card after a daemon restart, before a client can replay it. */
  private async reconcileWorkflows(rt: ThreadRuntime): Promise<void> {
    const provider = this.registry.get(rt.record.instance)?.provider;
    if (!provider?.restoreWorkflows || this.storeAway(rt)) return;
    const journal = this.journalOf(rt);
    const entries = journal.entries();
    const candidates = new Map<string, Item>();
    const seen = new Set<string>();
    for (let i = entries.length - 1; i >= 0; i--) {
      const event = entries[i]!.event;
      if (event.type !== "itemStarted" && event.type !== "itemUpdated" && event.type !== "itemCompleted") continue;
      const item = event.item;
      if (item.kind !== "toolCall" || seen.has(item.id)) continue;
      seen.add(item.id);
      if (item.workflow?.state === "running") candidates.set(item.id, item);
    }
    if (!candidates.size) return;
    const head = journal.headSeq;
    const refreshed = await provider.restoreWorkflows(rt.record.native, [...candidates.values()]);
    // If a live update arrived while the files were being read, it has precedence.
    for (const { event } of journal.entries().slice(journal.indexAfter(head))) {
      if ("item" in event && event.item) candidates.delete(event.item.id);
    }
    for (const item of refreshed) {
      const previous = candidates.get(item.id);
      if (previous?.kind === "toolCall" && item.kind === "toolCall"
          && JSON.stringify(previous.workflow) !== JSON.stringify(item.workflow)) {
        const output = journal.outputReference(item.id);
        await this.appendDurable(rt, { type: "itemUpdated", item }, undefined, output ? { output } : undefined);
      }
    }
  }

  /**
   * Items of a thread: the harness's stored history overlaid with the journal. A projection
   * built here includes the provider events handed to the thread so far (`current`), as a
   * reader that does not subscribe never sees what follows. Only an opening `thread/read`,
   * which a subscription continues live, passes `current: false` (`open-thread-slow-disk`).
   */
  async ensureProjection(rt: ThreadRuntime, current = true): Promise<Projection> {
    if (rt.projection) return rt.projection;
    if (current) await this.providerTails.get(this.nativeKey(rt.record.instance, rt.record.native));
    if (rt.projection) return rt.projection;
    if (!rt.projectionLoading) {
      rt.projectionLoading = (async () => {
        const journal = this.journalOf(rt);
        await journal.preload();
        let base: Item[] = [];
        const wakeHistory = journal.wakeHistory();
        const openingIds = wakeHistory.size
          ? new Set(journal.entries().flatMap(({ event }) => event.type === "itemCompleted" ? [event.item.id] : []))
          : new Set<string>();
        const wakeWithoutOpening = [...wakeHistory.values()].some(({ item }) => item.noticeKind === "wake" && !item.turnId && !openingIds.has(item.id));
        const nativeHistoryNeeded = !journal.complete || this.hasProviderGap(rt);
        if ((nativeHistoryNeeded || wakeWithoutOpening) && !this.requestStorage.has(rt)) {
          const inst = this.registry.get(rt.record.instance);
          const provider = inst?.provider;
          // Not from another store than the thread's (P10, P300): what the journal has is shown.
          if (provider && (inst.descriptor.capabilities ?? []).includes("threadRead") && !this.storeAway(rt)) {
            try {
              await this.historyReader.readInto(provider, rt.record.native, base);
            } catch (e) {
              this.opts.log(`reading history of ${rt.id} failed: ${(e as Error).message}`);
            }
          }
        }
        await this.waitForProjection(rt, nativeHistoryNeeded || wakeWithoutOpening);
        this.flushDeltas(rt);
        const p = new Projection();
        const inJournal = new Set<string>();
        const wakes = new Map<string, WakeNotice>();
        const unconfirmedWakes = new Map<string, WakeNotice>();
        const schedules = new Map<string, Item[]>();
        const scheduleById = new Map<string, Item>();
        if (!journal.complete || wakeWithoutOpening) {
          for (const { item } of journal.wakeHistory().values()) {
            if (isWakeSchedule(item)) {
              const rows = schedules.get(item.turnId) ?? [];
              rows.push(item);
              scheduleById.set(item.id, item);
              schedules.set(item.turnId, rows);
            } else if (item.turnId) wakes.set(item.turnId, item);
            else unconfirmedWakes.set(item.id, item);
          }
        }
        for (const e of journal.entries()) {
          const ev = e.event as unknown as { item?: Item; itemId?: string };
          if (ev.item?.id) inJournal.add(ev.item.id);
          if (ev.item && isWakeSchedule(ev.item)) scheduleById.set(ev.item.id, ev.item);
          if (ev.item?.kind === "notice" && ev.item.noticeKind === "wake") {
            wakes.set(ev.item.turnId, ev.item);
            unconfirmedWakes.delete(ev.item.id);
          }
        }
        const wakeEchoes = new Set<string>();
        for (const item of base) {
          const text = item.kind === "userMessage"
            ? item.parts.flatMap(part => part.type === "text" ? [part.text] : [])
            : item.kind === "notice" && item.body ? [item.body] : [];
          const known = wakes.get(item.turnId);
          for (const body of text) {
            const marker = scheduledWakeId(body);
            const wake = known ?? (marker && unconfirmedWakes.get(marker));
            if (!wake || !body.includes(scheduledWakeFrame(wake.id, wake.text))) continue;
            if (!known) {
              wakes.set(item.turnId, { ...wake, turnId: item.turnId, startedAt: item.startedAt, completedAt: item.completedAt });
              unconfirmedWakes.delete(wake.id);
            }
            wakeEchoes.add(item.id);
            break;
          }
        }
        let nativeTurn: string | undefined;
        const insertSchedules = (turn: string | undefined, fallback = false) => {
          if (turn === undefined) return;
          const unresolved = [];
          for (const row of schedules.get(turn) ?? []) {
            if (p.has(row.id)) continue;
            const after = wakeScheduleAnchor(row)?.afterItemId;
            if (!fallback && after && !p.has(after)) unresolved.push(row);
            else p.upsert(row);
          }
          if (unresolved.length) schedules.set(turn, unresolved);
          else schedules.delete(turn);
        };
        for (const item of base) {
          if (nativeTurn !== item.turnId) {
            insertSchedules(nativeTurn);
            nativeTurn = item.turnId;
          }
          const wake = wakes.get(item.turnId);
          if (wake && !p.has(wake.id)) p.upsert(wake);
          if (!wakeEchoes.has(item.id) && (wake || nativeHistoryNeeded) && !inJournal.has(item.id)
              && !coversHookFeedback(item, (id) => inJournal.has(id))) {
            const copy = clone(item);
            if (copy.kind === "toolCall") {
              const version = await this.boundToolOutput(rt, copy);
              if (version) rt.nativeOutputVersions.set(copy.id, version);
            }
            p.upsert(copy);
          }
          // Native tool history identifies the original call even when its card was trimmed.
          if (nativeHistoryNeeded && item.kind === "toolCall" && item.tool === "mcp"
              && (item.title === "hird.wake_me_in" || item.title === "hird: wake_me_in")) {
            const id = /Wake schedule ID: ([0-9a-f-]+)/.exec(item.output ?? "")?.[1];
            const schedule = id ? scheduleById.get(`wake-schedule:${id}`) : undefined;
            if (schedule?.turnId === item.turnId && !p.has(schedule.id)) p.upsert(schedule, item.id);
          }
        }
        insertSchedules(nativeTurn);
        for (const wake of wakes.values()) if (!inJournal.has(wake.id) && !p.has(wake.id)) p.upsert(wake);
        const meshItems = this.mesh?.transcriptItems(rt, !journal.complete) ?? [];
        for (const item of meshItems) {
          if (!inJournal.has(item.id)) p.upsert(item);
        }
        const knownRequests = new Set<string>();
        const missingBodies = new Map<string, RequestRecord>();
        for (const r of rt.requests.values()) {
          if (inJournal.has(r.itemId) || (r.state !== "pending" && r.state !== "submitted")) {
            knownRequests.add(r.itemId);
            continue;
          }
          const card = this.requestCardFromLedger(r);
          if (card) {
            knownRequests.add(r.itemId);
            p.upsert(card);
          } else missingBodies.set(r.itemId, r);
        }
        // The request ledger and surviving replay remain authoritative. Only
        // use a checked trim body when neither can supply this opening.
        for (const item of journal.retainedRequestItems()) {
          if (!knownRequests.has(item.id) && !inJournal.has(item.id)
            && (rt.requestLedgerUnknown || missingBodies.has(item.id))) {
            missingBodies.delete(item.id);
            p.upsert(clone(item));
          }
        }
        for (const id of journal.unreadableRequestIds()) {
          if (rt.requestLedgerUnknown && !knownRequests.has(id) && !inJournal.has(id)
            && !missingBodies.has(id)) p.upsert(this.unreadableRequestCard(id));
        }
        for (const [id, request] of missingBodies) p.upsert(this.unreadableRequestCard(id, request));
        for (const e of journal.entries()) {
          if (e.event.type === "requestChanged" && missingBodies.has(e.event.itemId)) continue;
          if (e.event.type === "turnCompleted") insertSchedules(e.event.turnId);
          p.apply(this.restoreJournalEvent(e.event));
        }
        for (const turn of schedules.keys()) insertSchedules(turn, true);
        for (const item of meshItems) {
          const existing = p.get(item.id);
          if (existing?.kind === "meshSent" && item.kind === "meshSent") existing.receipt = item.receipt;
        }
        // Requests: hirdd's own records are the authority on their state.
        for (const r of rt.requests.values()) {
          if (missingBodies.has(r.itemId)) continue;
          const item = p.get(r.itemId) as (Item & { state?: string; resolution?: unknown }) | undefined;
          if (item && item.kind === "request") {
            item.state = r.state;
            if (r.state === "pending" && this.isQuestion(r)) {
              const capability = this.questionDismissal(rt, r);
              item.dismissible = capability !== null;
              item.dismissStopsTurn = capability?.kind === "stop" || r.dismissStop ? true : undefined;
            } else {
              delete item.dismissible;
              delete item.dismissStopsTurn;
            }
            if (r.resolution) item.resolution = r.resolution;
            else delete item.resolution;
          }
        }
        for (const item of this.channels.threadItems(rt.id)) p.upsert(item);
        rt.projection = p;
        return p;
      })().finally(() => {
        rt.projectionLoading = null;
      });
    }
    return rt.projectionLoading;
  }

  /** `thread/read`: newest first, bounded by bytes, from a snapshot bound to its position. */
  async read(client: ClientLink, p: ThreadReadParams): Promise<ThreadReadResult> {
    const rt = await this.requireThread(p.threadId);
    // A cold journal is read off the event loop before anything below needs its records.
    await this.journalOf(rt).preload();
    if (!p.cursor && this.hasProviderGap(rt)) rt.projection = null;
    if (!p.cursor || p.around) await this.waitForProjection(rt, false);
    const limit = Math.max(1024, Math.min(p.maxBytes ?? PAGE_MAX_BYTES, PAGE_MAX_BYTES));
    const maxItems = typeof p.maxItems === "number" && Number.isFinite(p.maxItems) ? Math.max(1, Math.min(200, Math.floor(p.maxItems))) : Infinity;
    const cursor = p.cursor ? String(p.cursor) : null;
    const newerPrefix = "history-newer:";
    const olderPrefix = "history:";
    const forward = p.around != null || cursor?.startsWith(newerPrefix);
    if (forward || cursor?.startsWith(olderPrefix) || (!cursor && maxItems !== Infinity)) {
      const projection = await this.ensureProjection(rt, false);
      this.flushDeltas(rt);
      const journal = this.journalOf(rt);
      const position = { epoch: journal.epoch, seq: journal.headSeq };
      const anchor = p.around ?? cursor?.slice(forward ? newerPrefix.length : olderPrefix.length);
      const offset = anchor == null ? projection.length : projection.offset(anchor);
      if (offset === undefined) {
        throw rpc("invalid_params", "this message is no longer in the thread");
      }
      const start = p.wholeTurns && p.around != null
        ? projection.turnStart(offset)
        : offset + (forward && p.around == null ? 1 : 0);
      const source = forward ? projection.historyFrom(start) : projection.historyBefore(anchor ?? undefined);
      const items: Item[] = [];
      let bytes = 0;
      let continuesTurn = false;
      for (const item of source) {
        // The saved startup page keeps message text only (P617): other items are not sent.
        if (p.messagesOnly && item.kind !== "userMessage" && item.kind !== "agentMessage") continue;
        const sameTurn = p.wholeTurns && items.at(-1)?.turnId === item.turnId;
        if (items.length >= maxItems && !sameTurn) break;
        const size = Buffer.byteLength(canonical(item));
        if (items.length && bytes + size > limit) {
          continuesTurn = sameTurn === true;
          break;
        }
        items.push(item);
        bytes += size;
      }
      if (forward) items.reverse();
      const result: ThreadReadResult = { items, position, ...(continuesTurn ? { continuesTurn } : {}) };
      const first = forward ? start : start - items.length;
      const end = forward ? start + items.length : start;
      if (first > 0 && items.length) result.cursor = `${olderPrefix}${items.at(-1)!.id}`;
      if (end < projection.length && items.length) result.newerCursor = `${newerPrefix}${items[0]!.id}`;
      if (!cursor && p.messagesOnly) client.onSnapshot(rt.id, position);
      else if (!cursor) {
        if (rt.context) result.context = rt.context;
        if (p.around == null) result.prompts = projection.timeline(!!rt.record.spawnedBy);
        const included = new Set(items.map((item) => item.id));
        const required = [...rt.requests.values()]
          .filter((r) => (r.state === "pending" || r.state === "submitted") && !included.has(r.itemId))
          .flatMap((r) => projection.get(r.itemId) ?? []);
        if (rt.requestLedgerUnknown) {
          for (const item of required) included.add(item.id);
          for (const item of journal.unresolvedRequestItems()) {
            if (included.has(item.id)) continue;
            const visible = projection.get(item.id);
            if (visible?.kind === "request" && (visible.state === "pending" || visible.state === "submitted")) {
              required.push(visible);
              included.add(item.id);
            }
          }
        }
        for (const id of journal.unreadableRequestIds()) {
          const marker = projection.get(this.unreadableRequestCardId(id));
          if (marker && !included.has(marker.id)) required.push(marker);
        }
        required.push(...this.channels.threadItems(rt.id).filter((item) => !included.has(item.id)));
        if (required.length) result.requiredItems = required;
        client.onSnapshot(rt.id, position);
      }
      const uploads = this.uploadPresence(items);
      if (uploads.length) result.uploads = uploads;
      return result;
    }
    let snap: Snapshot;
    let offset = 0;
    this.expireSnapshots();
    if (p.cursor) {
      const [id, off] = String(p.cursor).split(".");
      const found = id ? this.snapshots.get(id) : undefined;
      if (!found || found.threadId !== rt.id) {
        throw rpc("invalid_params", "this page cursor has expired; read the thread again from the first page");
      }
      snap = found;
      offset = Number(off) || 0;
    } else {
      const projection = await this.ensureProjection(rt, false);
      // Synchronous from here: the snapshot and its position belong together.
      this.flushDeltas(rt);
      const journal = this.journalOf(rt);
      snap = {
        id: randomId("s", 8),
        threadId: rt.id,
        items: projection.snapshot(),
        position: { epoch: journal.epoch, seq: journal.headSeq },
        at: Date.now(),
      };
      this.snapshots.set(snap.id, snap);
      client.onSnapshot(rt.id, snap.position);
    }
    const items: Item[] = [];
    let bytes = 0;
    let i = snap.items.length - 1 - offset;
    for (; i >= 0; i--) {
      const item = snap.items[i]!;
      const size = Buffer.byteLength(canonical(item));
      if (items.length > 0 && bytes + size > limit) break;
      items.push(item);
      bytes += size;
    }
    const nextOffset = offset + items.length;
    const result: ThreadReadResult = { items, position: snap.position };
    if (!p.cursor && rt.context) result.context = rt.context;
    if (nextOffset < snap.items.length) result.cursor = `${snap.id}.${nextOffset}`;
    const uploads = this.uploadPresence(items);
    if (uploads.length > 0) result.uploads = uploads;
    return result;
  }

  private expireSnapshots(): void {
    const now = Date.now();
    for (const [k, s] of this.snapshots) if (now - s.at > SNAPSHOT_TTL_MS) this.snapshots.delete(k);
    while (this.snapshots.size > SNAPSHOT_MAX) this.snapshots.delete(this.snapshots.keys().next().value!);
  }

  private uploadPresence(items: Item[]): UploadPresence[] {
    const ids = new Set<string>();
    for (const item of items) {
      if (item.kind === "toolCall") {
        for (const image of item.images ?? []) ids.add(image.uploadId);
      }
      if (item.kind !== "userMessage") continue;
      for (const part of item.parts ?? []) {
        const u = (part as { uploadId?: unknown }).uploadId;
        if (typeof u === "string") ids.add(u);
      }
    }
    return [...ids].map((uploadId) => ({ uploadId, present: this.uploads.present(uploadId) }));
  }

  /**
   * `item/read`: a byte range of one item's full output — from the file kept for a truncated
   * output, else from the item itself. A range never splits a UTF-8 character: its start moves
   * forward and its end back to a character boundary.
   */
  async itemRead(p: { threadId: string; itemId: string; offset?: number | null; maxBytes: number }): Promise<ItemReadResult> {
    const rt = await this.requireThread(p.threadId);
    if (typeof p.itemId !== "string" || !p.itemId) throw rpc("invalid_params", "itemId is required");
    if (typeof p.maxBytes !== "number" || p.maxBytes < 0) throw rpc("invalid_params", "maxBytes is required");
    let whole: Buffer | null = null;
    const journal = this.journalOf(rt);
    let reference = journal.outputReference(p.itemId);
    const projected = reference ? undefined : (await this.ensureProjection(rt)).get(p.itemId);
    reference ??= journal.outputReference(p.itemId);
    const item = projected?.kind === "toolCall" ? projected : undefined;
    const { file, spool, version, bytes } = this.toolOutputSource(rt, p.itemId, item, reference);
    let total = 0;
    if (spool) {
      total = bytes ?? spool.size;
      if (!spool.isFile() || spool.size < total) throw rpc("storage_error", "the saved tool output is shorter than its transcript record");
    } else if (version) {
      throw rpc("storage_error", "the saved tool output is missing");
    } else {
      if (!item) return { present: false };
      whole = Buffer.from(item.output ?? "", "utf8");
      total = whole.length;
    }
    const readAt = (start: number, n: number): Buffer => {
      if (whole) return whole.subarray(start, start + n);
      const buf = Buffer.alloc(n);
      const fd = fs.openSync(file, "r");
      try {
        const found = fs.fstatSync(fd);
        if (found.dev !== spool!.dev || found.ino !== spool!.ino || found.size < total) throw rpc("storage_error", "the saved tool output changed during read");
        for (let got = 0; got < n;) {
          const chunk = fs.readSync(fd, buf, got, n - got, start + got);
          if (chunk === 0) throw rpc("storage_error", "the saved tool output ended during read");
          got += chunk;
        }
        return buf;
      } finally {
        fs.closeSync(fd);
      }
    };
    let start = Math.max(0, Math.min(Math.floor(p.offset ?? 0), total));
    // Move a start inside a character forward to the next character (at most 3 bytes).
    const lead = readAt(start, Math.min(4, total - start));
    let skip = 0;
    while (skip < lead.length && (lead[skip]! & 0xc0) === 0x80) skip++;
    start += skip;
    const n = Math.max(0, Math.min(Math.floor(p.maxBytes), ITEM_READ_MAX, total - start));
    let buf = readAt(start, n);
    if (start + buf.length < total) {
      // Cut back to the start of the last character if it is incomplete.
      let i = buf.length - 1;
      while (i > 0 && (buf[i]! & 0xc0) === 0x80 && buf.length - i < 4) i--;
      const leadByte = buf[i] ?? 0;
      const need = leadByte >= 0xf0 ? 4 : leadByte >= 0xe0 ? 3 : leadByte >= 0xc0 ? 2 : 1;
      let end = i >= 0 && i + need > buf.length ? i : buf.length;
      // A range smaller than one character still makes progress: it returns that character.
      if (end === 0 && buf.length > 0) {
        buf = readAt(start, Math.min(need, total - start));
        end = buf.length;
      }
      buf = buf.subarray(0, Math.max(0, end));
    }
    const next = start + buf.length;
    return { present: true, data: buf.toString("utf8"), offset: start, nextOffset: next, totalBytes: total, more: next < total };
  }

  // ── Subscriptions ──────────────────────────────────────────────────────────────────────

  async subscribe(client: ClientLink, p: { threadId: string; epoch?: number | null; afterSeq?: number | null }, register: (cursor: number, mode: "replay" | "reset") => void, historyOnly = false): Promise<ThreadSubscribeResult> {
    const rt = await this.requireThread(p.threadId);
    await this.journalOf(rt).preload();
    const nativeUnavailable = this.nativeDeleteUnavailable(rt);
    const readOnly = historyOnly || nativeUnavailable !== null;
    if (!readOnly) {
      await this.refreshExternal(rt);
      await this.reconcileWorkflows(rt);
    }
    // A harness sub-agent (D151) HIRD is not streaming is read again from the harness when it
    // is opened, as its parent may have moved it on since (a session in a terminal).
    if (!readOnly && rt.record.subagent && !rt.activeTurn && !rt.projectionLoading) rt.projection = null;
    const effective = readOnly ? undefined : await this.computeEffective(rt);
    this.flushDeltas(rt);
    const journal = this.journalOf(rt);
    journal.touch(client.key);
    const view = this.committedThreadView(rt);
    const c = readOnly ? { control: "external" as const, controlHolder: historyOnly ? "Family Delete review" : "Harness session" }
      : controlFor(view.holder, client.key);
    const blocked = historyOnly ? "This history is read-only while Delete is under review."
      : nativeUnavailable ?? view.takeOverBlocked;
    const common = {
      control: c.control,
      ...(c.controlHolder ? { controlHolder: c.controlHolder } : {}),
      ...(c.control === "external" && blocked ? { takeOverBlocked: blocked } : {}),
      ...(view.activeTurn ? { activeTurn: view.activeTurn } : {}),
      effective: view.effective ?? effective,
      ...(rt.context ? { context: rt.context } : {}),
      ...(rt.tokens ? { tokens: rt.tokens } : {}),
      ...(view.queued.length > 0 ? { queued: view.queued } : {}),
      ...(view.summary.hold ? { hold: view.summary.hold } : {}),
    };
    // Someone is watching this thread: make sure its checkout's git status is known.
    if (!readOnly) {
      if (!rt.record.repoResolved || !rt.record.repo) this.refreshProjectInBackground(rt, true);
      else if (!this.gitStatus.has(rt.record.repo.root)) void this.gitStatus.refresh(rt.record.repo.root, true);
    }
    if (typeof p.epoch === "number" && typeof p.afterSeq === "number" && journal.canReplay(p.epoch, p.afterSeq)) {
      register(p.afterSeq, "replay");
      return { ...common, mode: "replay", epoch: journal.epoch, fromSeq: p.afterSeq + 1, headSeq: journal.headSeq };
    }
    register(journal.headSeq, "reset");
    return { ...common, mode: "reset", epoch: journal.epoch, headSeq: journal.headSeq };
  }

  /** Journal entries after `seq`, starting at index `from` (see Journal.indexAfter). */
  entriesAfter(threadId: string, seq: number): { entries: readonly JournalEntry[]; start: number; epoch: number; headSeq: number } {
    const rt = this.requireLoadedThread(threadId);
    const j = this.journalOf(rt);
    return { entries: j.entries(), start: j.indexAfter(seq), epoch: j.epoch, headSeq: j.headSeq };
  }

  itemStateAt(threadId: string, itemId: string, seq: number): Item | null {
    return this.journalOf(this.requireLoadedThread(threadId)).itemStateAt(itemId, seq);
  }

  ack(client: ClientLink, threadId: string, epoch: number, seq: number): void {
    const rt = this.requireLoadedThread(threadId);
    this.journalOf(rt).ack(client.key, epoch, seq);
  }

  // ── Effective capabilities and control ─────────────────────────────────────────────────

  async computeEffective(rt: ThreadRuntime): Promise<ThreadEffective> {
    const inst = this.registry.get(rt.record.instance);
    const provider = inst?.provider;
    if (!inst || !provider) return { imageInput: "unknown", capabilities: [] };
    let eff: ThreadEffective;
    try {
      eff = await provider.effective(rt.record.native);
    } catch {
      eff = { imageInput: "unknown", capabilities: [] };
    }
    const declared = new Set(inst.descriptor.capabilities ?? []);
    const needs: Partial<Record<Capability, keyof HarnessProvider>> = {
      modeChangeLive: "setModeLive",
      threadFork: "forkThread",
      steer: "steer",
      threadRename: "rename",
      threadArchive: "archive",
      threadDelete: "remove",
      voiceCall: "startVoiceCall",
      voiceCallLanguage: "startVoiceCall",
      threadTakeOverInterrupt: "interruptHolder",
    };
    eff.capabilities = (eff.capabilities ?? []).filter((c) => {
      if (declared.size > 0 && !declared.has(c)) return false;
      const method = needs[c];
      return !method || typeof provider[method] === "function";
    });
    // `threadMove` is hirdd's own (D144): any thread can be placed under another project.
    if (!eff.capabilities.includes("threadMove")) eff.capabilities.push("threadMove");
    // So is the in-use re-check (P388).
    if (!eff.capabilities.includes("threadCheckControl")) eff.capabilities.push("threadCheckControl");
    // Fast mode (D125) is a model-level capability: present when the thread's model has it.
    eff.capabilities = eff.capabilities.filter((c) => c !== "fastMode" && c !== "ultrafastMode");
    for (const cap of ["fastMode", "ultrafastMode"] as const) {
      if (this.modelSupportsSpeed(inst.descriptor, eff.applied?.model ?? this.modelOf(rt), cap)) eff.capabilities.push(cap);
    }
    // A read-only harness sub-agent (D151) can be read and watched, nothing more.
    if (rt.record.metadataPending || this.subagentReadOnly(rt)) eff.capabilities = eff.capabilities.filter((c) => !SUBAGENT_WRITES.has(c));
    if (rt.record.selectedMode) eff.applied = { ...eff.applied, mode: rt.record.selectedMode };
    // Transcription is the instance's, never the thread's (P392).
    eff.capabilities = eff.capabilities.filter((c) => c !== "transcription");
    rt.effective = eff;
    return eff;
  }

  /**
   * `voice/start` (docs/plan/voice.md, P392): one dictation through an instance that
   * transcribes. It need not be the instance of the composer's thread, and it never runs on a
   * thread: the words go back to `view` only; nothing reaches a conversation or the journal.
   * `threadId`, when given, is context only (the one-dictation-per-thread limit, a removed
   * thread ending its dictation).
   */
  async voiceStart(view: ConnectionView, p: { opId?: unknown; instance?: unknown; threadId?: unknown; language?: unknown }) {
    return this.ops.run("voice/start", p.opId, async () => {
      if (p.language !== undefined && p.language !== null && (typeof p.language !== "string" || p.language.length > 64)) {
        throw notActed("invalid_params", "language must be a code or name of at most 64 characters");
      }
      if (typeof p.instance !== "string" || !p.instance) throw notActed("invalid_params", "instance is required");
      const threadId = p.threadId === undefined || p.threadId === null ? undefined : (await this.requireThread(p.threadId)).id;
      const inst = this.registry.get(p.instance);
      if (!inst) throw notActed("invalid_params", `no instance ${p.instance} on this target`);
      const provider = inst.provider;
      const d = inst.descriptor;
      const format = d.transcription?.format;
      if (!provider?.startDictation || d.status !== "ready" || !(d.capabilities ?? []).includes("transcription") || !format) {
        throw notActed("capability_missing", d.transcription?.unavailable ?? `${d.displayName} cannot transcribe here`);
      }
      const language = typeof p.language === "string" && p.language ? p.language : undefined;
      try {
        return await this.voice.start(view, threadId, format, (events) => provider.startDictation!(language ? { language } : {}, events));
      } catch (e) {
        // Nothing changed anywhere (a refusal, a limit): the host may try again.
        if (e instanceof RpcError) throw notActed(e.code, e.message);
        throw e;
      }
    });
  }

  /**
   * `voiceCall/start` (docs/plan/voice-call.md): a speech-to-speech call with the thread from
   * the host's SDP offer. The call acts in the thread, so it is refused where HIRD is not the
   * thread's writer (invariant 9). Answer, state and transcripts go back to `view` only.
   */
  async voiceCallStart(view: ConnectionView, p: { opId?: unknown; threadId?: unknown; sdpOffer?: unknown; language?: unknown; parked?: unknown; callReason?: unknown }) {
    return this.ops.run("voiceCall/start", p.opId, async () => {
      if (typeof p.sdpOffer !== "string" || !p.sdpOffer.trim() || Buffer.byteLength(p.sdpOffer) > MAX_SDP_BYTES) {
        throw notActed("invalid_params", "sdpOffer must be an SDP offer of at most 64 KiB");
      }
      if (p.language !== undefined && p.language !== null && (typeof p.language !== "string" || !isLanguageTag(p.language))) {
        throw notActed("invalid_params", "language must be a BCP-47 language tag such as pt-BR");
      }
      const rt = await this.requireThread(p.threadId);
      const readOnly = rt.record.metadataPending ? METADATA_PENDING : this.subagentReadOnly(rt);
      if (readOnly) throw notActed("thread_in_use", readOnly);
      if (rt.external.external) {
        throw notActed("thread_in_use", `this thread is in use in ${rt.external.holder ?? "another program"}; take it over to call it`);
      }
      const away = this.storeAway(rt);
      if (away) throw notActed("provider_unavailable", away);
      const provider = this.registry.get(rt.record.instance)?.provider;
      const eff = await this.computeEffective(rt);
      if (!provider?.startVoiceCall || !eff.capabilities?.includes("voiceCall")) {
        throw notActed("capability_missing", "this thread's harness offers no voice call here");
      }
      if (p.callReason !== undefined && p.callReason !== null && (typeof p.callReason !== "string" ||
          !p.callReason.trim() || Buffer.byteLength(p.callReason) > 400 || /[\p{Cc}]/u.test(p.callReason))) {
        throw notActed("invalid_params", "callReason must be a nonempty reason of at most 400 bytes");
      }
      const native = rt.record.native;
      const offer = p.sdpOffer;
      // A language the harness cannot take is dropped, not refused: the call still works.
      const language = typeof p.language === "string" && eff.capabilities?.includes("voiceCallLanguage") ? p.language : undefined;
      try {
        return await this.calls.start(view, rt.id, (events) => provider.startVoiceCall!(native, offer, { language, parked: p.parked === true, callReason: typeof p.callReason === "string" ? p.callReason : undefined }, events));
      } catch (e) {
        if (e instanceof RpcError) throw notActed(e.code, e.message);
        throw e;
      }
    });
  }

  /** Asks the provider who holds the thread. Only a positive `external` makes it read-only. */
  async refreshExternal(rt: ThreadRuntime, fresh = false): Promise<ExternalControl> {
    // A read-only harness sub-agent (D151) is held by the agent that started it: positive
    // evidence of another writer, and nothing HIRD can take over.
    const readOnly = this.subagentReadOnly(rt);
    if (readOnly) {
      const sub: ExternalControl = { external: true, holder: "the agent that started it", takeOverBlocked: readOnly };
      this.setExternal(rt, sub);
      return sub;
    }
    const provider = this.registry.get(rt.record.instance)?.provider;
    if (!provider) return rt.external;
    let ext: ExternalControl;
    try {
      ext = await provider.control(rt.record.native, fresh ? { fresh: true } : undefined);
    } catch {
      ext = { external: false, uncertain: true, holder: "unknown (the harness did not say)" };
    }
    if (!this.closing) this.setExternal(rt, ext);
    return ext;
  }

  /**
   * What the provider reports, with a takeover (D140) applied: the holders the thread was
   * taken from no longer make it read-only. A holder it was not taken from ends the takeover
   * (and says so in the transcript); so does a harness that positively reports nobody else.
   * "Unsure" keeps it.
   */
  private applyTakeOver(rt: ThreadRuntime, ext: ExternalControl): ExternalControl {
    const t = rt.record.takenOver;
    if (!t) return ext;
    if (!ext.external) {
      if (!ext.uncertain) this.endTakeOver(rt, null);
      return ext;
    }
    const fresh = (ext.holderIds ?? []).some((id) => !t.holderIds.includes(id));
    if (fresh) {
      this.endTakeOver(rt, `${ext.holder ?? "Another program"} opened this thread after it was taken over; it is read-only here again.`);
      return ext;
    }
    return { external: false };
  }

  private endTakeOver(rt: ThreadRuntime, notice: string | null): void {
    if (!rt.record.takenOver) return;
    rt.record.takenOver = null;
    this.trackProviderEvent("ending thread takeover", rt.saveRecord().then(() => {
      if (notice) this.noticeItem(rt, "info", notice);
    }));
  }

  /**
   * `thread/takeOver` (D140): continue here a thread another program holds, without stopping
   * that program. Refused when the harness will not let go (`takeOverBlocked`).
   */
  /**
   * `thread/checkControl` (P388): ask the harness again, now, bypassing what it said a moment
   * ago. Changes nothing; a different answer reaches clients as `controlChanged`.
   */
  async threadCheckControl(p: { threadId: string }): Promise<Record<string, never>> {
    const rt = await this.findThread(p.threadId);
    if (!rt || rt.deleted) throw rpc("thread_not_found", `no thread ${String(p.threadId)}`);
    await this.refreshExternal(rt, true);
    return {};
  }

  /**
   * "Interrupt and take over" (P387): the holder's running turn is interrupted, on the user's
   * confirmed request, then hirdd waits (bounded) for the harness to report it idle or gone.
   * What it finds then is returned; a holder still busy refuses the takeover, and the request
   * is never sent again on its own (invariant 10).
   */
  private async interruptHolder(rt: ThreadRuntime, provider: HarnessProvider, raw: ExternalControl): Promise<ExternalControl> {
    if (!provider.interruptHolder) throw notActed("capability_missing", "this thread's harness cannot interrupt the program that holds it");
    try {
      await provider.interruptHolder(rt.record.native);
    } catch (e) {
      throw notActed("thread_in_use", `could not interrupt ${raw.holder ?? "the other program"}: ${(e as Error).message}`);
    }
    this.noticeItem(rt, "info", `Interrupted ${raw.holder ?? "the other program"} to take this thread over.`);
    const until = Date.now() + (this.opts.takeOverWaitMs ?? TAKE_OVER_WAIT_MS);
    for (;;) {
      let now: ExternalControl;
      try {
        now = await provider.control(rt.record.native, { fresh: true });
      } catch {
        now = raw;
      }
      if (!now.external || !now.takeOverBlocked || Date.now() >= until) return now;
      await new Promise((r) => setTimeout(r, 250));
    }
  }

  async threadTakeOver(p: { opId: string; threadId: string; interrupt?: boolean }): Promise<Record<string, never>> {
    return this.ops.run("thread/takeOver", p.opId, async () => {
      const rt = await this.findThread(p.threadId);
      if (!rt || rt.deleted) throw notActed("thread_not_found", `no thread ${String(p.threadId)}`);
      const eff = await this.computeEffective(rt);
      if (!(eff.capabilities ?? []).includes("threadTakeOver")) throw notActed("capability_missing", "this thread's harness cannot hand over a thread another program holds");
      const provider = this.provider(rt);
      let raw: ExternalControl;
      try {
        raw = await provider.control(rt.record.native);
      } catch (e) {
        throw notActed("provider_unavailable", `the harness did not say who holds the thread: ${(e as Error).message}`);
      }
      if (raw.external && raw.takeOverBlocked && p.interrupt === true) {
        if (!(eff.capabilities ?? []).includes("threadTakeOverInterrupt")) throw notActed("capability_missing", "this thread's harness cannot interrupt the program that holds it");
        raw = await this.interruptHolder(rt, provider, raw);
      }
      if (!raw.external) {
        // Nobody else holds it: there is nothing to take.
        this.setExternal(rt, raw);
        return {};
      }
      if (raw.takeOverBlocked) {
        this.setExternal(rt, raw);
        throw notActed("thread_in_use", raw.takeOverBlocked);
      }
      const from = raw.holder ?? "another program";
      rt.record.takenOver = { from, holderIds: [...(raw.holderIds ?? [])], at: nowIso() };
      await rt.saveRecord();
      this.noticeItem(rt, "takenOver", `Taken over from ${from} · the other program is still open and will not see these messages`);
      this.setExternal(rt, raw);
      return {};
    });
  }

  private setExternal(rt: ThreadRuntime, raw: ExternalControl): void {
    const readOnly = this.subagentReadOnly(rt);
    if (readOnly) raw = { external: true, holder: "the agent that started it", takeOverBlocked: readOnly };
    const ext = this.applyTakeOver(rt, raw);
    const before = canonical(rt.external);
    rt.external = {
      external: !!ext.external,
      ...(ext.uncertain ? { uncertain: true } : {}),
      ...(ext.holder ? { holder: ext.holder } : {}),
      ...(ext.external && ext.takeOverBlocked ? { takeOverBlocked: ext.takeOverBlocked } : {}),
    };
    if (canonical(rt.external) === before) return;
    this.appendControl(rt);
    this.updateIndex(rt);
    if (rt.canDispatch()) this.afterIdle(rt);
  }

  private checkWriter(rt: ThreadRuntime, client: Pick<ClientLink, "key"> | null, wrap: boolean, answeringRequest = false): void {
    const fail = (message: string, holder: string | null) => {
      const err = rpc("thread_in_use", message, holder ? { holder } : undefined);
      throw wrap ? new NotActed(err) : err;
    };
    if (rt.external.external) {
      fail(`this thread is in use in ${rt.external.holder ?? "another program"}; it can only be watched`, rt.external.holder ?? null);
    }
    if (rt.record.metadataPending && !answeringRequest) fail(METADATA_PENDING, null);
    const driver = rt.driver ?? rt.compactDriver;
    if (driver && (!client || driver.key !== client.key)) {
      fail(`this thread is being driven from ${driver.host ?? "another HIRD client"}; it can only be watched`, driver.host);
    }
  }

  // ── Input ──────────────────────────────────────────────────────────────────────────────

  private provider(rt: ThreadRuntime): HarnessProvider {
    this.checkStore(rt);
    return this.registry.usable(rt.record.instance).provider;
  }

  private checkModel(descriptor: ProviderDescriptor, model: ModelId | null | undefined): void {
    if (!model) return;
    const models = descriptor.models ?? [];
    if (descriptor.modelsComplete && !models.some((m) => m.id === model)) {
      throw notActed("model_unavailable", `${model} is not offered by ${descriptor.displayName} now`);
    }
  }

  private checkModelEnabled(instance: Instance, model: ModelId | null | undefined): void {
    if (model && this.registry.modelIsOff(instance, model)) {
      throw notActed("model_unavailable", `${model} is turned off for ${instance.descriptor.displayName} on ${this.mesh?.selfName?.() ?? "this target"}`);
    }
  }

  private newThreadModel(instance: Instance, model: ModelId | null | undefined): ModelId | null {
    this.checkModelEnabled(instance, model);
    this.checkModel(instance.descriptor, model);
    if (model) return model;
    try {
      return this.registry.defaultModelOverride(instance);
    } catch (e) {
      throw new NotActed(e as RpcError);
    }
  }

  /** The model a thread's turns run on, as far as hirdd knows (null: the harness default). */
  private modelOf(rt: ThreadRuntime, record = rt.record): ModelId | null {
    return rt.effective?.applied?.model ?? record.model ?? null;
  }

  /**
   * Whether a model offers fast mode (D125): a definite `supported` on its descriptor (the
   * default model when none is named). Unknown is not yes.
   */
  modelSupportsSpeed(descriptor: ProviderDescriptor, model: ModelId | null | undefined, speed: "fastMode" | "ultrafastMode"): boolean {
    const models = descriptor.models ?? [];
    const m = model ? models.find((x) => x.id === model) ?? descriptor.disabledModels?.find((x) => x.id === model)
      : models.find((x) => x.isDefault) ?? models[0];
    return m?.capabilities?.some((c) => c.capability === speed && c.support === "supported") ?? false;
  }

  private checkSpeed(descriptor: ProviderDescriptor, model: ModelId | null | undefined, speed: "fast" | "ultrafast", value: unknown): boolean {
    if (value === undefined || value === null) return false;
    if (typeof value !== "boolean") throw notActed("invalid_params", `${speed} must be true or false`);
    if (value && !this.modelSupportsSpeed(descriptor, model, speed === "fast" ? "fastMode" : "ultrafastMode")) {
      throw notActed("invalid_params", `${model ?? "the default model"} has no ${speed} mode on ${descriptor.displayName}`);
    }
    return value;
  }

  private modelImageSupport(descriptor: ProviderDescriptor, model: ModelId | null | undefined): "supported" | "unsupported" | "unknown" {
    const models = descriptor.models ?? [];
    const m = model ? models.find((x) => x.id === model) ?? descriptor.disabledModels?.find((x) => x.id === model)
      : models.find((x) => x.isDefault) ?? models[0];
    const s = m?.capabilities?.find((c) => c.capability === "imageInput")?.support;
    return s === "supported" || s === "unsupported" ? s : "unknown";
  }

  private validateParts(parts: unknown, imageSupport: string): InputPart[] {
    if (!Array.isArray(parts) || parts.length === 0) throw notActed("invalid_params", "input must be a non-empty list of parts");
    for (const p of parts as InputPart[]) {
      if (p?.type === "text") {
        if (typeof p.text !== "string") throw notActed("invalid_params", "a text part needs text");
      } else if (p?.type === "image" || p?.type === "file") {
        if (typeof p.uploadId !== "string") throw notActed("invalid_params", `an ${p.type} part needs an uploadId`);
        if (!this.uploads.present(p.uploadId)) throw notActed("upload_not_found", `upload ${p.uploadId} is not on this target`);
        if (p.type === "image" && imageSupport === "unsupported") {
          throw notActed("capability_missing", "the selected model cannot see images; send the image as a file instead");
        }
      } else if (p?.type === "skill") {
        // A provider without `inlineSkills` ignores it: the `$name` text still says it all.
        if (typeof p.name !== "string" || p.name === "" || typeof p.path !== "string" || p.path === "") throw notActed("invalid_params", "a skill part needs a name and a path");
      } else {
        throw notActed("invalid_params", `unsupported input part type ${String((p as { type?: unknown })?.type)}`);
      }
    }
    // The journaled parts carry the file's name and media type, so a transcript can show them.
    return (parts as InputPart[]).map((p) => {
      if (p.type !== "image" && p.type !== "file") return p;
      const meta = this.uploads.meta(p.uploadId);
      if (!meta) return p;
      const out = { ...p, name: p.name ?? meta.name };
      if (meta.mediaType && !p.mediaType) out.mediaType = meta.mediaType;
      return out;
    });
  }

  private async buildInput(threadKey: string, parts: InputPart[], origin: TurnOrigin, continuation = false): Promise<ProviderInput> {
    const texts: string[] = [];
    const images: ProviderInput["images"] = [];
    const files: ProviderInput["files"] = [];
    for (const p of parts) {
      if (p.type === "text") texts.push(p.text);
      else if (p.type === "image") {
        const l = this.uploads.linkForThread(threadKey, p.uploadId);
        images.push({ uploadId: p.uploadId, path: l.path, mediaType: l.meta.mediaType });
      } else if (p.type === "file") {
        const l = this.uploads.linkForThread(threadKey, p.uploadId);
        files.push({ uploadId: p.uploadId, path: l.path, name: l.meta.name });
      }
    }
    let text = texts.join("\n\n");
    if (files.length > 0) {
      text += `${text ? "\n\n" : ""}Attached files (on this machine):\n${files.map((f) => `- ${f.path}`).join("\n")}`;
    }
    if (this.mesh?.catalogInput) text += await this.mesh.catalogInput(threadKey, texts.join("\n\n"), origin, continuation);
    return { parts, text, images, files, origin, uploadsDir: this.uploads.threadDir(threadKey) };
  }

  // ── Starting work: thread/start and the per-thread dispatcher ─────────────────────────

  async threadStart(client: ClientLink, p: ThreadStartParams, source?: MessageSource): Promise<ThreadStartResult> {
    return this.ops.run("thread/start", p.opId, () =>
      this.startUserThread(p, { key: client.key, host: client.host, ...(source ? { source } : {}) }));
  }

  /**
   * A schedule's run (P627): a thread started with the user's own saved prompt, with no client
   * driving it. Its first turn has origin `user`; the schedule's divider is journaled before the
   * prompt, and the record names the schedule. Shares `thread/start`'s checks and launch.
   */
  async startThreadForSchedule(p: {
    instance: string; cwd: string; project?: string | null; model?: string | null; effort?: string | null;
    mode?: string | null; prompt: string; schedule: string; notice: Item; providerText?: string;
  }): Promise<ThreadStartResult> {
    const key = randomId("sched_", 12);
    try {
      return await this.startUserThread({
        opId: key, instance: p.instance, cwd: p.cwd, project: p.project ?? null, model: p.model ?? null,
        effort: p.effort ?? null, mode: p.mode ?? null, input: [{ type: "text", text: p.prompt }],
      }, null, { schedule: p.schedule, leading: [p.notice], stampOp: false, ...(p.providerText ? { providerText: p.providerText } : {}) });
    } catch (e) {
      throw e instanceof NotActed ? e.error : e;
    }
  }

  /**
   * A schedule's later run in the thread it continues (P627): the saved prompt as a user turn,
   * with no client driving it, only while the thread is idle and held here.
   */
  async runScheduledTurn(threadId: string, prompt: string, overrides: TurnOverrides, notice: Item, providerText?: string): Promise<TurnId> {
    const rt = await this.findThread(threadId);
    if (!rt || rt.deleted) throw rpc("thread_not_found", `no thread ${threadId} on this target`);
    this.checkStore(rt);
    const inst = this.registry.usable(rt.record.instance).instance;
    await this.refreshExternal(rt);
    if (!this.dispatchableNow(rt) || rt.record.hold || rt.compactDriver || rt.record.nativeDeleteInterrupted || this.retentionFencesThread(rt.id)) {
      throw rpc("thread_in_use", "The thread is busy, stopped, or in use elsewhere.");
    }
    if (overrides.model && overrides.model !== this.modelOf(rt)) {
      this.checkModelEnabled(inst, overrides.model);
      this.checkModel(inst.descriptor, overrides.model);
    }
    const eff = rt.effective ?? (await this.computeEffective(rt));
    const parts = this.validateParts([{ type: "text", text: prompt }], overrides.model ? this.modelImageSupport(inst.descriptor, overrides.model) : eff.imageInput);
    // Each run has the usual budget of an orchestration root (P627), as after the user's
    // Continue; a run that starts a new thread is a new root and has it already.
    if (this.mesh?.scheduledRun) await this.mesh.scheduledRun(rt);
    else await this.mesh?.humanInput?.(rt);
    try {
      return await this.submit(rt, { origin: "user", parts, overrides, driver: null, leadingItems: [notice], ...(providerText ? { providerText } : {}) }, "now");
    } catch (e) {
      throw e instanceof NotActed ? e.error : e;
    }
  }

  /** The mode the thread's next turn runs in, as far as HIRD knows. */
  threadModeNow(rt: ThreadRuntime): string | null {
    return rt.record.selectedMode ?? rt.effective?.applied?.mode ?? null;
  }

  private async startUserThread(
    p: ThreadStartParams, driver: Driver | null,
    extra: { schedule?: string; leading?: Item[]; stampOp?: boolean; providerText?: string } = {},
  ): Promise<ThreadStartResult> {
    {
      if (typeof p.instance !== "string") throw notActed("invalid_params", "instance is required");
      let usable;
      try {
        usable = this.registry.usable(p.instance);
      } catch (e) {
        throw new NotActed(e as RpcError);
      }
      const { instance, provider } = usable;
      if (p.planMode != null && typeof p.planMode !== "boolean") {
        throw notActed("invalid_params", "planMode must be a boolean");
      }
      if (p.planMode === true && !instance.descriptor.capabilities?.includes("planModeOnStart")) {
        throw notActed("capability_missing", "This harness cannot start in native Plan Mode.");
      }
      const planPermission = p.planMode === true ? provider.planningPermissionMode?.() : null;
      const resumeMode = planPermission && p.mode && p.mode !== planPermission
        && instance.descriptor.modes?.some((mode) => mode.id === p.mode) ? p.mode : null;
      // A thread started from HIRD starts in the root of its project's folder (D65).
      let cwd = p.cwd;
      if (p.project !== undefined && p.project !== null) {
        const project = this.projects.get(p.project);
        if (!project) throw notActed("invalid_params", `no project ${String(p.project)} on this target`);
        if (typeof cwd === "string" && cwd !== "" && path.resolve(cwd) !== project.folder) {
          throw notActed("invalid_params", `cwd must be empty or the project's folder (${project.folder})`);
        }
        cwd = project.folder;
      }
      if (typeof cwd !== "string" || !path.isAbsolute(cwd) || !fs.existsSync(cwd) || !fs.statSync(cwd).isDirectory()) {
        throw notActed("invalid_params", `the working directory ${String(cwd)} does not exist on this target`);
      }
      if (p.agents !== undefined && p.agents !== null && typeof p.agents !== "string") throw notActed("invalid_params", "agents must be a string");
      if (p.peers != null && (!Array.isArray(p.peers) || p.peers.length > MAX_START_PEERS || p.peers.some((x) => typeof x !== "string" || x.length === 0 || x.length > 512))) {
        throw notActed("invalid_params", `peers must be at most ${MAX_START_PEERS} thread addresses`);
      }
      let model = this.newThreadModel(instance, p.model);
      const ultrafast = this.checkSpeed(instance.descriptor, p.model, "ultrafast", p.ultrafast);
      const fast = this.checkSpeed(instance.descriptor, p.model, "fast", p.fast) && !ultrafast;
      const parts = this.validateParts(p.input, this.modelImageSupport(instance.descriptor, p.model));
      // The thread's id is not known until the harness has started it: its attachment
      // folder is keyed by this operation, for the thread's whole life.
      const uploadsKey = `start:${p.opId}`;
      const input = await this.buildInput(uploadsKey, parts, "user");
      if (extra.providerText) input.text = withProviderText(input.text, extra.providerText);
      const surface = p.surface === "dashboard" && this.dashboards ? "dashboard" as const : null;
      if (p.surface != null && p.surface !== "dashboard") throw notActed("invalid_params", `unknown surface ${String(p.surface)}`);
      if (p.surface === "dashboard" && !this.dashboards) throw notActed("capability_missing", "dashboards are not available on this target");
      // The dashboard paragraph of the mesh block, for the first turn (later turns get it in
      // the identity block when the thread is resumed).
      if (surface) input.text = withProviderText(input.text, this.dashboards!.startText());
      const trusted = await this.trustProjectFolder(instance, cwd);
      model = this.newThreadModel(instance, p.model);
      const advertisedModel = model ?? instance.descriptor.models?.find((m) => m.isDefault)?.id ?? null;
      const key = instance.config.id;
      this.pendingStarts.set(key, (this.pendingStarts.get(key) ?? 0) + 1);
      let started: { thread: NativeId; turn: TurnId };
      let launchStoreKey: string | null | undefined;
      try {
        const { beforeFirstPrompt, storeKey } = await this.firstPromptLaunch(instance, provider);
        launchStoreKey = storeKey;
        started = await provider.startThread({
          cwd, model, effort: p.effort ?? null, mode: planPermission ?? p.mode ?? null,
          ...(p.planMode === true && !planPermission ? { planMode: true } : {}),
          fast, ultrafast, beforeFirstPrompt,
        }, input);
      } catch (e) {
        this.finishPendingStart(key);
        if (e instanceof InputOutcomeUnknown) throw rpc("outcome_unknown", e.message);
        throw rpc("provider_unavailable", `${instance.descriptor.displayName} could not start the thread: ${(e as Error).message}`);
      }
      const firstText = parts.find((x) => x.type === "text") as { text?: string } | undefined;
      const rt = await this.recordAcceptedConversation(
        instance,
        started.thread,
        {
          cwd,
          originKind: "hird",
          title: cutUtf16((firstText?.text ?? "").split("\n")[0]!, 80) || "New thread",
          preview: cutUtf16(firstText?.text ?? "", 120),
          model: advertisedModel,
          ...(p.planMode === true
            ? planPermission
              ? { selectedMode: planPermission, ...(resumeMode ? { planningResumeMode: resumeMode } : {}) }
              : { planningEnabled: true }
            : {}),
          uploadsKey,
          ...(fast ? { fast: true } : {}),
          ...(ultrafast ? { ultrafast: true } : {}),
          ...(typeof p.agents === "string" ? { agents: p.agents } : {}),
          ...(extra.schedule ? { schedule: extra.schedule } : {}),
          ...(surface ? { surface } : {}),
        },
        true,
        launchStoreKey,
      );
      await this.finishAcceptedStart(key, rt, async () => {
        await this.turnBegan(rt, started.turn, "user", parts, driver, undefined, extra.stampOp === false ? undefined : p.opId, undefined, extra.leading);
        this.trustNotice(rt, trusted);
      });
      // The thread is running already: a failure to record its contacts must not fail the
      // start (they still form when it first messages them).
      if (p.peers?.length && this.mesh?.startPeers) {
        await this.mesh.startPeers(rt, p.peers).catch((e) => this.opts.log(`thread/start: recording contacts failed: ${(e as Error).message}`));
      }

      const prompt = withoutSkillCatalog(parts.flatMap((part) => part.type === "text" ? [part.text] : []).join("\n\n")).trim();
      if (prompt) void this.setGeneratedTitle(rt, prompt);
      return { threadId: rt.id, turnId: started.turn };
    }
  }

  private async setGeneratedTitle(rt: ThreadRuntime, prompt: string): Promise<void> {
    const signal = AbortSignal.any([this.titleJobs.signal, AbortSignal.timeout(30_000)]);
    try {
      const title = await generateThreadTitle(this.registry, prompt, signal);
      if (!title || signal.aborted || rt.deleted || rt.record.titleOverride != null) return;
      rt.record.generatedTitle = title;
      await rt.saveRecord();
      this.updateIndex(rt);
    } catch {
      // The chat is already running and has its ordinary title if the helper is unavailable.
    }
  }

  private finishPendingStart(instance: string, rt?: ThreadRuntime): void {
    if (rt) {
      const opening = this.threadOpenings.get(rt);
      this.threadOpenings.delete(rt);
      rt.opening = false;
      opening?.release();
      if (opening) this.updateIndex(rt);
    }
    const n = (this.pendingStarts.get(instance) ?? 1) - 1;
    if (n > 0) this.pendingStarts.set(instance, n);
    else this.pendingStarts.delete(instance);
    for (const wake of this.ingressStarts.get(instance) ?? []) wake();
    this.ingressStarts.delete(instance);
    const events = this.buffered.get(instance) ?? [];
    this.buffered.delete(instance);
    for (const { event, admission, binding } of events) {
      this.onProviderEvent(instance, event, binding, { bytes: admission.bytes, retained: false });
    }
  }

  /** Journals the start of a turn hirdd asked for: `turnStarted`, then the user's message. */
  private async turnBegan(rt: ThreadRuntime, turnId: TurnId, origin: TurnOrigin, parts: InputPart[], driver: Driver | null, items?: Item[], opId?: string, admission?: InputAdmission, leading?: Item[]): Promise<void> {
    const began = this.turnBegins.get(rt);
    if (began?.turnId === turnId) return began.committed;
    if (rt.activeTurn === turnId) return;
    this.threadViews.set(rt, this.committedThreadView(rt));
    rt.expectTurn = null;
    rt.activeTurn = turnId;
    rt.turnOrigin = origin;
    rt.driver = driver;
    const runtime = rt.saveRuntime();
    const at = nowIso();
    const writes = [this.appendDurable(rt, { type: "turnStarted", turnId, origin, at }, runtime, undefined, undefined, admission)];
    // What HIRD says about how the turn began (a schedule's divider, P627) comes before its input.
    for (const raw of leading ?? []) {
      const item = { ...raw, turnId, startedAt: raw.startedAt ?? at, completedAt: raw.completedAt ?? at } as Item;
      writes.push(this.appendDurable(rt, { type: "itemCompleted", item }));
    }
    if (items) {
      // Mesh input is journaled as what it is (`meshReceived`), never as a user message.
      // On disk before anything else (one fsync per turn): a crash of the machine right after
      // the start must not take the prompt with it — the harness may not have saved it either.
      for (const raw of items) {
        const item = { ...raw, turnId, startedAt: raw.startedAt ?? at, completedAt: raw.completedAt ?? at } as Item;
        writes.push(this.appendDurable(rt, { type: "itemStarted", item }));
        writes.push(this.appendDurable(rt, { type: "itemCompleted", item }));
      }
    } else {
      // The op id lets the window put this in place of its "Sending…" echo (D165).
      const user: Item = { id: `user:${turnId}`, turnId, status: "completed", kind: "userMessage", parts, ...(driver?.source ? { sentFrom: driver.source } : {}), ...(opId ? { opId } : {}), startedAt: at, completedAt: at };
      writes.push(this.appendDurable(rt, { type: "itemStarted", item: user }));
      writes.push(this.appendDurable(rt, { type: "itemCompleted", item: user }));
    }
    const committed = Promise.all(writes).then(async () => {
      status.published = true;
      rt.lastStatus = null;
      if (!admission?.ingress?.replay) await this.settleSupersededQuestionDismissals(rt, turnId);
      if (items) await this.mesh?.turnInput(rt, turnId, items);
      if (driver) this.appendControl(rt);
      rt.record.updatedAt = nowIso();
      await rt.saveRecord();
      await this.mesh?.turnStarted(rt, turnId, origin);
      this.updateIndex(rt);
      this.activity.emit();
    });
    const status = { turnId, committed, settled: false, published: false };
    const settled = () => { status.settled = true; };
    void committed.then(settled, settled);
    this.turnBegins.set(rt, status);
    return committed;
  }

  async threadPlans(threadId: string): Promise<ThreadPlansResult> {
    const rt = await this.requireThread(threadId);
    // The ledger remains readable even if the provider is not available.
    let provider: HarnessProvider | null = null;
    try { provider = this.provider(rt); } catch { /* this is a read of durable history */ }
    const native = await provider?.planningState?.(rt.record.native).catch(() => null) ?? null;
    const mode = provider?.planningPermissionMode?.() ?? null;
    const enabled = mode && !rt.activeTurn && rt.record.selectedMode
      ? rt.record.selectedMode === mode : mode ? native : rt.record.planningEnabled ?? native;
    const plans = await rt.plans.list();
    const revisions = plans.map(({ revision, turnId, requestId, status, at }) => {
      if (status === "submitted") status = "unknown";
      if (status === "proposed" && requestId) {
        const request = rt.requests.get(requestId);
        if (request?.state === "pending" && request.approval?.approvalKind === "workerPlanExit") status = "waitingForParent";
        else if (request?.state === "resolved") {
          const answer = request.resolution?.answer;
          status = answer?.requestKind === "approval" ? (answer.decision === "allow" ? "approved" : "changesRequested") : "expired";
        } else if (request?.state !== "pending" || provider?.hasPendingRequest?.(rt.record.native, requestId) !== true) status = "expired";
      }
      return { revision, turnId, status, at, ...(requestId ? { requestId } : {}) };
    });
    return { enabled, nextTurn: !mode, revisions };
  }

  async threadPlanRead(p: ThreadPlanReadParams): Promise<{ markdown: string }> {
    const rt = await this.requireThread(p.threadId);
    const plan = (await rt.plans.list())[p.revision - 1];
    if (!plan || plan.revision !== p.revision) throw rpc("invalid_params", "That plan revision is unavailable.");
    return { markdown: plan.markdown };
  }

  async threadPlanSet(client: ClientLink, p: ThreadPlanSetParams): Promise<Record<string, never>> {
    return this.ops.run("thread/plan/set", p.opId, async () => {
      if (typeof p.enabled !== "boolean") throw notActed("invalid_params", "The Plan selection must be a boolean.");
      const rt = await this.requireThread(p.threadId);
      const provider = this.provider(rt);
      const effect = await this.computeEffective(rt);
      if (!effect.capabilities?.includes("planMode")) throw notActed("capability_missing", "This thread does not support native Plan.");
      await this.refreshExternal(rt);
      this.checkWriter(rt, client, true);
      if (rt.claimed || rt.dispatching || rt.compactDriver || this.subagentReadOnly(rt)) {
        throw notActed("thread_in_use", "The thread cannot change Plan right now.");
      }
      if (rt.pendingRequestCount()) throw notActed("awaiting_user", "Answer the pending request before changing Plan.");
      rt.claimed = true;
      try {
        const plan = provider.planningPermissionMode?.();
        if (plan) {
          const current = rt.record.selectedMode ?? effect.applied?.mode ?? null;
          if (p.enabled && current && current !== plan) rt.record.planningResumeMode = current;
          const target = p.enabled ? plan : rt.record.planningResumeMode;
          if (!target || !effect.modes?.some(m => m.id === target)) {
            throw notActed("capability_missing", "The previous mode is not known. Choose an authorized mode from the Mode selector.");
          }
          if (rt.activeTurn) {
            if (!provider.setModeLive) throw notActed("turn_in_progress", "Wait for this turn to end before changing Plan.");
            await provider.setModeLive(rt.record.native, target);
          }
          rt.record.selectedMode = target;
          rt.record.modeSelectionId = p.opId;
          if (!p.enabled) delete rt.record.planningResumeMode;
        } else {
          rt.record.planningEnabled = p.enabled;
        }
        await rt.saveRecord();
        this.updateIndex(rt);
        return {};
      } finally { rt.claimed = false; }
    });
  }

  async threadPlanDecide(client: ClientLink, p: ThreadPlanDecideParams, source?: MessageSource): Promise<Record<string, never>> {
    return this.ops.run("thread/plan/decide", p.opId, async () => {
      if (typeof p.implement !== "boolean" || (!p.implement && (typeof p.feedback !== "string" || !p.feedback.trim()))) {
        throw notActed("invalid_params", "Provide explicit changes or choose Implement plan.");
      }
      const rt = await this.requireThread(p.threadId);
      const provider = this.provider(rt);
      await this.refreshExternal(rt);
      this.checkWriter(rt, client, true);
      if (this.subagentReadOnly(rt) || rt.claimed || rt.dispatching || rt.compactDriver) {
        throw notActed("thread_in_use", "Another change is in progress.");
      }
      const plans = await rt.plans.list();
      const plan = plans.at(-1);
      if (!plan || plan.revision !== p.revision || plan.status !== "proposed") {
        throw notActed("invalid_params", "Only the latest pending plan can be changed or implemented.");
      }
      if (plan.requestId) {
        const req = rt.requests.get(plan.requestId);
        if (req?.approval?.approvalKind === "workerPlanExit") throw notActed("policy_denied", "This plan is waiting for the worker's parent.");
        const details = req?.approval?.details;
        if (req?.state !== "pending" || !details || typeof details !== "object" || !("tool" in details) || details.tool !== "ExitPlanMode"
            || req.turnId !== rt.activeTurn || provider.hasPendingRequest?.(rt.record.native, plan.requestId) !== true) {
          throw notActed("request_not_pending", "The original plan request is no longer live.");
        }
      } else if (rt.activeTurn || rt.pendingRequestCount()) {
        throw notActed("turn_in_progress", "Wait until the planning turn has ended and its questions are answered.");
      }
      if (!await rt.plans.transition(plan.revision, "proposed", "submitted", true)) {
        throw notActed("request_not_pending", "The plan changed before the action started.");
      }
      const nested = `plan-${sha256Hex(p.opId).slice(0, 32)}`;
      const previous = rt.record.planningEnabled;
      try {
        if (plan.requestId) {
          await this.requestRespond(client, { opId: nested, threadId: rt.id, requestId: plan.requestId,
            response: p.implement ? { requestKind: "approval", decision: "allow" }
               : { requestKind: "approval", decision: "deny", reason: p.feedback } }, source);
          if (p.implement) {
            // Native acceptance returns to an asking mode. Never re-enable a wider previous
            // permission mode behind the user's back; it remains available in the Mode selector.
            delete rt.record.selectedMode;
            delete rt.record.planningResumeMode;
            await rt.saveRecord();
          }
        } else {
          rt.record.planningEnabled = !p.implement;
          await rt.saveRecord();
          const text = p.implement ? `Implement plan v${plan.revision}.

${plan.markdown}` : p.feedback!;
          await this.turnStart(client, { opId: nested, threadId: rt.id, input: [{ type: "text", text }] }, source);
        }
      } catch (e) {
        if (e instanceof NotActed && !plan.requestId) {
          rt.record.planningEnabled = previous;
          await rt.saveRecord();
        }
        await rt.plans.transition(plan.revision, "submitted", e instanceof NotActed ? "proposed" : "unknown");
        throw e;
      }
      const status = p.implement ? "approved" : "changesRequested";
      await rt.plans.transition(plan.revision, "submitted", status);
      const item: Item = { kind: "proposedPlan", id: `proposal:${plan.revision}`, turnId: plan.turnId, status: "completed", revision: plan.revision };
      await this.appendDurable(rt, { type: "itemCompleted", item });
      return {};
    });
  }

  async threadSetMode(client: ClientLink, p: ThreadSetModeParams): Promise<Record<string, never>> {
    return this.ops.run("thread/setMode", p.opId, async () => {
      const rt = await this.requireThread(p.threadId);
      const provider = this.provider(rt);
      const effective = await this.computeEffective(rt);
      await this.refreshExternal(rt);
      this.checkWriter(rt, client, true);
      if (this.subagentReadOnly(rt)) throw notActed("thread_in_use", "The harness controls this sub-agent's permissions.");
      if (rt.claimed || rt.dispatching || rt.compactDriver) throw notActed("turn_in_progress", "Another change is in progress.");
      const modes = effective.modes ?? [];
      const instance = rt.record.instance;
      const target = this.addressHere(rt.id).split("/")[0];
      const choice = chooseWorkerMode(
        { id: p.mode.id, info: p.mode, instance: p.sourceTarget === target ? p.sourceInstance : null },
        { instance, displayName: this.registry.require(instance).descriptor.displayName, modes }, null,
      );
      const mode = modes.find(m => m.id === choice.mode);
      if (!mode || exceeds(mode, p.mode)) throw notActed("capability_missing", "No equivalent permission mode is available.");
      const turn = rt.activeTurn;
      const live = effective.capabilities?.includes("modeChangeLive") && provider.setModeLive;
      const interrupt = !!turn && !live && mode.id !== effective.applied?.mode;
      if (interrupt && p.allowInterrupt !== true) throw notActed("turn_in_progress", "This worker started running after confirmation. Confirm its interruption first.");
      const notice = (text: string, turnId: string, suffix: string): Item => ({
        id: `notice:mode:${p.opId}:${suffix}`, turnId, status: "completed", kind: "notice", noticeKind: "info", text,
      });
      rt.claimed = true;
      let ownsClaim = true;
      try {
        if (interrupt && [...rt.requests.values()].some(r => (r.state === "pending" || r.state === "submitted") &&
            !(r.state === "pending" && r.approval && this.automaticApproval(rt, r.approval, mode.id, null)))) {
          throw notActed("awaiting_user", "Answer the outstanding request before interrupting this worker.");
        }
        if (turn && live && mode.id !== effective.applied?.mode) await live.call(provider, rt.record.native, mode.id);
        for (const r of rt.requests.values()) {
          if (!r.approval || r.state !== "pending") continue;
          const auto = this.automaticApproval(rt, r.approval, mode.id, null);
          if (!auto) continue;
          await this.setRequestState(rt, r, "submitted", { by: "hirdd", answer: auto.answer, automatic: auto.automatic, at: nowIso() }, { automatic: auto.automatic }, true);
          const refusal = await this.dispatchAutomatic(rt, r, auto.answer, provider);
          if (refusal) throw refusal;
        }
        let resume = false;
        if (interrupt && rt.activeTurn === turn) {
          if (rt.pendingRequestCount()) throw rpc("awaiting_user", "A request is still waiting. Confirm the change again after it is resolved.");
          const deadline = Date.now() + NOW_INTERRUPT_WAIT_MS;
          await Promise.race([provider.interrupt(rt.record.native, turn), sleepMs(NOW_INTERRUPT_WAIT_MS)]);
          while (rt.activeTurn === turn && Date.now() < deadline) await sleepMs(20);
          if (rt.activeTurn) throw rpc("outcome_unknown", "Interruption was requested but the worker has not confirmed it stopped.");
          resume = rt.lastStatus === "interrupted";
          if (resume) this.append(rt, { type: "itemCompleted", item: notice("Interrupted to change its mode", turn, "stop") });
        }
        rt.record.selectedMode = mode.id;
        rt.record.modeSelectionId = p.opId;
        await rt.saveRecord();
        rt.effective = { ...effective, applied: { ...effective.applied, mode: mode.id } };
        this.append(rt, { type: "settingsChanged", effective: rt.effective });
        this.append(rt, { type: "itemCompleted", item: notice(`Mode changed to ${mode.displayName} from ${p.sourceTitle} by you`, turn ?? "", "changed") });
        this.updateIndex(rt);
        if (resume) {
          const text = "[HIRD notice] Your permission mode changed. Continue where you left off.";
          rt.claimed = ownsClaim = false;
          try {
            await this.submit(rt, { origin: "hird", parts: [{ type: "text", text }], overrides: { mode: mode.id },
              driver: { key: client.key, host: client.host }, journalItems: [notice(text, "", "resume")] }, "now");
          } catch (e) {
            throw rpc("outcome_unknown", `Mode changed, but HIRD could not confirm the continuation: ${(e as Error).message}`);
          }
        }
        return {};
      } finally {
        if (ownsClaim) rt.claimed = false;
        if (rt.canDispatch()) this.afterIdle(rt);
      }
    });
  }

  /** Compact in place, using the same writer and dispatch checks as a message. */
  async threadCompact(client: ClientLink, p: ThreadCompactParams): Promise<Record<string, never>> {
    return this.ops.run("thread/compact", p.opId, async () => {
      const rt = await this.findThread(p.threadId);
      if (!rt || rt.deleted) throw notActed("thread_not_found", "the thread was not found");
      const away = this.storeAway(rt);
      if (away) throw notActed("provider_unavailable", away);
      const provider = this.registry.get(rt.record.instance)?.provider;
      const effective = rt.effective ?? (await this.computeEffective(rt));
      if (!provider?.compact || !effective.capabilities?.includes("compact")) {
        throw notActed("capability_missing", "this thread does not support context compaction");
      }
      await this.refreshExternal(rt);
      this.checkWriter(rt, client, true);
      if (rt.pendingRequestCount()) throw notActed("awaiting_user", "answer the pending request before compacting context");
      if (rt.record.hold) throw notActed("thread_held", "the thread is stopped and held");
      if (!rt.canDispatch()) throw notActed("turn_in_progress", "wait for the current turn to finish before compacting context");
      rt.dispatching = true;
      rt.compactDriver = { key: client.key, host: client.host };
      this.appendControl(rt);
      this.updateIndex(rt);
      this.activity.emit();
      try {
        await provider.compact(rt.record.native);
        return {};
      } catch (e) {
        throw rpc(e instanceof CompactionUnconfirmed ? "outcome_unknown" : "provider_unavailable", (e as Error).message);
      } finally {
        rt.compactDriver = null;
        rt.dispatching = false;
        this.appendControl(rt);
        this.updateIndex(rt);
        this.activity.emit();
        if (rt.canDispatch()) this.afterIdle(rt);
      }
    });
  }

  /**
   * `turn/start`: a client's message. With no turn running it starts one. With one running:
   * refused (no `delivery`, as before), queued (`queue`), or delivered now (`now`).
   */
  async turnStart(client: ClientLink, p: TurnStartParams, source?: MessageSource): Promise<TurnStartResult> {
    return this.ops.run("turn/start", p.opId, async () => {
      const rt = await this.findThread(p.threadId);
      if (!rt || rt.deleted) throw notActed("thread_not_found", `no thread ${String(p.threadId)} on this target`);
      let inst;
      try {
        this.checkStore(rt);
        inst = this.registry.usable(rt.record.instance).instance;
      } catch (e) {
        throw new NotActed(e as RpcError);
      }
      const delivery = p.delivery ?? null;
      if (delivery !== null && delivery !== "queue" && delivery !== "now") throw notActed("invalid_params", "delivery must be queue or now");
      await this.refreshExternal(rt);
      this.checkWriter(rt, client, true);
      if (rt.compactDriver && delivery !== "queue") throw notActed("turn_in_progress", "context is being compacted");
      const eff = rt.effective ?? (await this.computeEffective(rt));
      if (p.model !== this.modelOf(rt)) {
        this.checkModelEnabled(inst, p.model);
        this.checkModel(inst.descriptor, p.model);
      }
      this.checkSpeed(inst.descriptor, p.model ?? this.modelOf(rt), "fast", p.fast);
      this.checkSpeed(inst.descriptor, p.model ?? this.modelOf(rt), "ultrafast", p.ultrafast);
      const imageSupport = p.model ? this.modelImageSupport(inst.descriptor, p.model) : eff.imageInput;
      const parts = this.validateParts(p.input, imageSupport);
      const overrides = { model: p.model ?? null, effort: p.effort ?? null, mode: p.mode ?? null, fast: p.fast ?? null, ultrafast: p.ultrafast ?? null };
      const driver: Driver = { key: client.key, host: client.host, ...(source ? { source } : {}) };
      const busy = !!rt.activeTurn || rt.dispatching || rt.claimed;
      if (!busy || delivery !== null) await this.mesh?.humanInput?.(rt);
      if (!busy) {
        // The user sending a message is what starts a stopped thread again.
        if (rt.record.hold) await this.releaseHold(rt, false);
        rt.queuePaused = false;
        const turnId = await this.submit(rt, { origin: "user", parts, overrides, driver, opId: p.opId }, "now");
        return { turnId, outcome: "started" as TurnStartOutcome };
      }
      if (delivery === null) {
        throw notActed("turn_in_progress", "a turn is already running in this thread", rt.activeTurn ? { activeTurn: rt.activeTurn } : undefined);
      }
      if (delivery === "queue") {
        const entry = await this.enqueueUser(rt, parts, overrides, driver, p.opId);
        return { turnId: "", outcome: "queued" as TurnStartOutcome, queueId: entry.queueId };
      }
      if (this.composerBlockedByRequest(rt)) throw notActed("awaiting_user", NOW_WHILE_ASKING);
      return this.deliverNow(rt, parts, overrides, driver, "user", { opId: p.opId });
    });
  }

  /**
   * `turn/shellCommand` (P344): a `!command` typed in this thread's composer. It runs through
   * the provider (`shellCommand`), which records it as the harness's own `!` does and has the
   * agent answer it, in one turn. With a turn running it is queued (`delivery: queue`, D166);
   * there is no `now` for a command. Only a client reaches this: no agent tool or mesh
   * message can run a command, and an agent's message that starts with `!` is plain text.
   */
  async turnShellCommand(client: ClientLink, p: { opId: string; threadId: string; command: string; delivery?: string | null }, source?: MessageSource): Promise<TurnStartResult> {
    return this.ops.run("turn/shellCommand", p.opId, async () => {
      const rt = await this.findThread(p.threadId);
      if (!rt || rt.deleted) throw notActed("thread_not_found", `no thread ${String(p.threadId)} on this target`);
      try {
        this.checkStore(rt);
        this.registry.usable(rt.record.instance);
      } catch (e) {
        throw new NotActed(e as RpcError);
      }
      const command = typeof p.command === "string" ? p.command.trim() : "";
      if (!command) throw notActed("invalid_params", "the command is empty");
      const delivery = p.delivery ?? null;
      if (delivery !== null && delivery !== "queue") throw notActed("invalid_params", "a shell command can only be queued (delivery: queue)");
      const provider = this.provider(rt);
      const eff = rt.effective ?? (await this.computeEffective(rt));
      if (typeof provider.shellCommand !== "function" || !(eff.capabilities ?? []).includes("userShellCommand")) {
        throw notActed("capability_missing", "this thread cannot run shell commands from the composer");
      }
      await this.refreshExternal(rt);
      this.checkWriter(rt, client, true);
      if (rt.compactDriver && delivery !== "queue") throw notActed("turn_in_progress", "context is being compacted");
      const parts = shellParts(command);
      const driver: Driver = { key: client.key, host: client.host, ...(source ? { source } : {}) };
      const busy = !!rt.activeTurn || rt.dispatching || rt.claimed;
      await this.mesh?.humanInput?.(rt);
      if (!busy) {
        if (rt.record.hold) await this.releaseHold(rt, false);
        rt.queuePaused = false;
        const turnId = await this.submit(rt, { origin: "user", parts, overrides: {}, driver, opId: p.opId, shellCommand: command }, "now");
        return { turnId, outcome: "started" as TurnStartOutcome };
      }
      if (delivery === null) {
        throw notActed("turn_in_progress", "a turn is already running in this thread", rt.activeTurn ? { activeTurn: rt.activeTurn } : undefined);
      }
      const entry = await this.enqueueUser(rt, parts, {}, driver, p.opId, command);
      return { turnId: "", outcome: "queued" as TurnStartOutcome, queueId: entry.queueId };
    });
  }

  // ── Queued user messages, and `now` ────────────────────────────────────────────────────

  private publicEntry(e: QueuedEntry): QueuedMessage {
    const { driver: _d, dispatching: _x, opId: _o, modeSelectionId: _s, ...pub } = e;
    return clone(pub) as QueuedMessage;
  }

  private queueEvent(rt: ThreadRuntime, change: QueueChange, entry: QueuedEntry, turnId?: TurnId): Promise<JournalEntry> {
    const ev = { type: "queueChanged", change, entry: this.publicEntry(entry), ...(turnId ? { turnId } : {}) } as ThreadEvent;
    return this.appendDurable(rt, ev);
  }

  private editQueue<T>(rt: ThreadRuntime, edit: () => Promise<T>): Promise<T> {
    const before = this.queueWrites.get(rt) ?? Promise.resolve();
    const work = before.catch(() => {}).then(edit);
    this.queueWrites.set(rt, work);
    const finish = () => { if (this.queueWrites.get(rt) === work) this.queueWrites.delete(rt); };
    void work.then(finish, () => {
      finish();
      if (!rt.deleted && rt.queueLedgerUnknown) this.watchRequestStorage(rt);
    });
    return work;
  }

  private async reconcileQueueOperation(...[method, opId, previous]: Parameters<Reconciler>): ReturnType<Reconciler> {
    if (method === "request/dismiss") {
      for (const rt of this.threads.values()) {
        if ([...rt.requests.values()].some(rec => rec.state === "dismissed" && rec.dismissStop?.opId === opId)) {
          return { ok: true, result: {} };
        }
      }
      return null;
    }
    if (method === "request/respond") {
      const threadId = (previous?.data as { threadId?: string } | undefined)?.threadId;
      const known = threadId ? this.threads.get(threadId) : undefined;
      for (const rt of known ? [known] : this.threads.values()) {
        for (const request of rt.requests.values()) {
          if (request.meshQuestion?.answerOp === opId) return request.state === "dismissed"
            ? { ok: false, error: rpc("request_not_pending", "You dismissed this question. The saved answer will not be sent.", { opId, threadId: rt.id }).toObject() }
            : { ok: true, result: {} };
          if (request.meshQuestion?.answerIntent?.opId === opId) {
            const waiting = await this.deliverMeshAnswer(rt, request);
            if (!waiting) return { ok: true, result: {} };
            if (waiting === previous?.message) return null;
            return { ok: false, error: rpc("question_pending", waiting, { opId, threadId: rt.id }).toObject() };
          }
          const followup = request.recoveredQuestion?.followup;
          if (followup?.opId === opId && followup.queued) return { ok: true, result: {} };
        }
      }
      return null;
    }
    if (method !== "turn/start" && method !== "turn/shellCommand") return null;
    const data = previous?.data as { queueAdmission?: boolean; threadId?: string } | undefined;
    const knownThread = data?.queueAdmission && data.threadId ? this.threads.get(data.threadId) : undefined;
    if (knownThread?.queueLedgerUnknown) await this.editQueue(knownThread, async () => { knownThread.loadQueue(); });
    const threads = knownThread ? [knownThread] : this.threads.values();
    for (const rt of threads) {
      const queued = rt.userQueue.find((entry) => entry.opId === opId);
      if (queued && !rt.queueLedgerUnknown && !queued.dispatching) {
        return { ok: true, result: { turnId: "", outcome: "queued", queueId: queued.queueId } };
      }
    }
    // An echo proves delivery for a known queue admission. An ordinary
    // turn/start can instead have steered an existing turn.
    for (const { event } of knownThread?.journal?.entries() ?? []) {
      if ((event.type === "itemStarted" || event.type === "itemCompleted") && event.item.kind === "userMessage" && event.item.opId === opId) {
        return { ok: true, result: { turnId: event.item.turnId, outcome: "started" } };
      }
    }
    return null;
  }

  /** Queues a user message durably, ahead of queued agent input. */
  private async enqueueUser(rt: ThreadRuntime, parts: InputPart[], overrides: TurnOverrides, driver: Driver | null, opId?: string, shellCommand?: string, firstId?: string): Promise<QueuedEntry> {
    const entry: QueuedEntry = {
      ...(shellCommand ? { shellCommand } : {}),
      ...(rt.record.modeSelectionId ? { modeSelectionId: rt.record.modeSelectionId } : {}),
      queueId: firstId ?? randomId("q_", 10),
      input: parts,
      queuedAt: nowIso(),
      ...(overrides.model ? { model: overrides.model } : {}),
      ...(overrides.effort ? { effort: overrides.effort } : {}),
      ...(overrides.mode ? { mode: overrides.mode } : {}),
      ...(typeof overrides.fast === "boolean" ? { fast: overrides.fast } : {}),
      ...(typeof overrides.ultrafast === "boolean" ? { ultrafast: overrides.ultrafast } : {}),
      driver,
      ...(opId ? { opId } : {}),
    };
    const admitted = await this.editQueue(rt, async () => {
      const existing = firstId ? rt.userQueue.find(queued => queued.queueId === firstId) : undefined;
      if (existing) {
        if (existing.opId !== opId) throw rpc("pending_work_unknown", "The recovered queue entry belongs to another operation.");
        return existing;
      }
      this.threadViews.set(rt, this.committedThreadView(rt));
      const prospective = firstId ? [entry, ...rt.userQueue] : [...rt.userQueue, entry];
      try { await rt.saveQueue(prospective, [entry]); }
      catch (error) {
        if (error instanceof PendingWriteUncertain) {
          throw rpc("outcome_unknown", "HIRD could not confirm whether this message was queued. Check the original operation before sending again.", { opId, threadId: rt.id, queueAdmission: true });
        }
        throw rpc("queue_not_saved", `Could not save this queued message: ${(error as Error).message}`);
      }
      try {
        await this.queueEvent(rt, "added", entry);
        this.mesh?.userMessageQueued?.(rt);
      }
      catch {
        throw rpc("outcome_unknown", "The message was saved, but HIRD could not confirm its delivery. Check the original operation before sending again.", { opId, threadId: rt.id, queueAdmission: true });
      }
      return entry;
    });
    if (!firstId) this.pump(rt);
    return admitted;
  }

  /** The thread's queued user messages, in order. */
  queuedOf(rt: ThreadRuntime): QueuedMessage[] {
    return rt.userQueue.map((e) => this.publicEntry(e));
  }

  private queuedEntry(rt: ThreadRuntime, queueId: unknown): QueuedEntry {
    if (rt.queueLedgerUnknown) throw notActed("pending_work_unknown", "HIRD is holding queued messages until it can read and reconcile their ledger.");
    const e = rt.userQueue.find((q) => q.queueId === queueId);
    if (!e) throw notActed("queue_entry_not_found", `no queued message ${String(queueId)} in this thread (it may have been delivered)`);
    if (e.dispatching) throw notActed("queue_entry_not_found", "that message is being delivered now");
    if (this.answerHandoffPending(rt, e)) {
      throw notActed("pending_work_unknown", "HIRD is still saving the recovered answer. The message cannot be changed yet.");
    }
    return e;
  }

  async queueEdit(client: ClientLink, p: { opId: string; threadId: string; queueId: string; input: InputPart[] }): Promise<void> {
    await this.ops.run("turn/queueEdit", p.opId, async () => {
      const rt = await this.findThread(p.threadId);
      if (!rt || rt.deleted) throw notActed("thread_not_found", `no thread ${String(p.threadId)} on this target`);
      const eff = rt.effective ?? (await this.computeEffective(rt));
      await this.editQueue(rt, async () => {
        this.checkWriter(rt, client, true);
        const entry = this.queuedEntry(rt, p.queueId);
        const e = { ...entry, input: this.validateParts(p.input, eff.imageInput) };
        if (e.shellCommand) {
          // A queued `!command` stays a command while its text starts with `!` (P344).
          const only = e.input.length === 1 && e.input[0]!.type === "text" ? e.input[0].text : null;
          const command = only?.startsWith("!") ? only.slice(1).trim() : "";
          if (command) {
            e.shellCommand = command;
            e.input = shellParts(command);
          } else delete e.shellCommand;
        }
        this.threadViews.set(rt, this.committedThreadView(rt));
        await rt.saveQueue(rt.userQueue.map(q => q === entry ? e : q));
        await this.queueEvent(rt, "updated", e);
        rt.queuePaused = false;
        this.mesh?.userMessageQueued?.(rt);
      });
      this.pump(rt);
      return {};
    });
  }

  async commandLogs(threadId: string, commandId: string) {
    const rt = await this.findThread(threadId);
    if (!rt || rt.deleted) throw rpc("thread_not_found", "The command's thread is no longer available.");
    const provider = this.provider(rt);
    if (!provider.commandLogs) return { truncated: false };
    return provider.commandLogs(rt.record.native, commandId);
  }

  async commandStop(client: ClientLink, opId: string, threadId: string, commandId: string): Promise<void> {
    await this.ops.run("command/stop", opId, async () => {
      const rt = await this.findThread(threadId);
      if (!rt || rt.deleted || !rt.runningCommands.some((c) => c.id === commandId && c.canStop)) {
        throw notActed("command_unavailable", "This command no longer has a Stop action.");
      }
      const controller = this.commandController(rt);
      if (!controller || controller.deleted) throw notActed("command_unavailable", "The command's controlling thread is unavailable.");
      this.checkWriter(controller, client, true);
      const provider = this.provider(rt);
      if (!provider.stopCommand || !(await provider.stopCommand(rt.record.native, commandId))) {
        throw notActed("command_unavailable", "The harness could not stop this command.");
      }
      return {};
    });
  }

  async workflowStop(client: ClientLink, opId: string, threadId: string, itemId: string): Promise<void> {
    await this.ops.run("workflow/stop", opId, async () => {
      const rt = await this.findThread(threadId);
      if (!rt || rt.deleted) throw notActed("workflow_unavailable", "The workflow's thread is unavailable.");
      this.checkWriter(rt, client, true);
      const provider = this.provider(rt);
      if (!provider.stopWorkflow || !(await provider.stopWorkflow(rt.record.native, itemId))) {
        throw notActed("workflow_unavailable", "This workflow no longer has a Stop action.");
      }
      return {};
    });
  }

  async queueCancel(client: ClientLink, p: { opId: string; threadId: string; queueId: string }): Promise<void> {
    await this.ops.run("turn/queueCancel", p.opId, async () => {
      const rt = await this.findThread(p.threadId);
      if (!rt || rt.deleted) throw notActed("thread_not_found", `no thread ${String(p.threadId)} on this target`);
      await this.editQueue(rt, async () => {
        this.checkWriter(rt, client, true);
        const e = this.queuedEntry(rt, p.queueId);
        await this.removeQueueEntry(rt, e, "removed");
        rt.queuePaused = false;
        this.mesh?.userMessageQueued?.(rt);
      });
      this.pump(rt);
      return {};
    });
  }

  /** "Send now" on a queued message: out of the queue, with the `now` mechanics. */
  async queuePromote(client: ClientLink, p: { opId: string; threadId: string; queueId: string }): Promise<TurnStartResult> {
    return this.ops.run("turn/queuePromote", p.opId, async () => {
      const rt = await this.findThread(p.threadId);
      if (!rt || rt.deleted) throw notActed("thread_not_found", `no thread ${String(p.threadId)} on this target`);
      await this.refreshExternal(rt);
      if (this.queueDeliveries.has(rt)) throw notActed("turn_in_progress", "Another queued message is being handed over.");
      this.queueDeliveries.add(rt);
      let entry: QueuedEntry | undefined;
      let handedOver = false;
      try {
        entry = await this.editQueue(rt, async () => {
          this.checkWriter(rt, client, true);
          const queued = this.queuedEntry(rt, p.queueId);
          if (rt.compactDriver) throw notActed("turn_in_progress", "context is being compacted");
          if (this.composerBlockedByRequest(rt)) throw notActed("awaiting_user", NOW_WHILE_ASKING);
          if (queued.shellCommand && (rt.activeTurn || rt.dispatching || rt.claimed)) {
            throw notActed("turn_in_progress", "a shell command runs when the running turn ends; it stays queued");
          }
          return this.markQueueDispatch(rt, queued);
        });
        await this.mesh?.humanInput?.(rt);
        this.checkWriter(rt, client, true);
        if (this.composerBlockedByRequest(rt)) throw notActed("awaiting_user", NOW_WHILE_ASKING);
        if (rt.record.hold) await this.releaseHold(rt, false);
        const overrides = { model: entry.model ?? null, effort: entry.effort ?? null, mode: this.queuedMode(rt, entry), fast: entry.fast ?? null, ultrafast: entry.ultrafast ?? null };
        const driver: Driver = { key: client.key, host: client.host, ...(entry.driver?.source ? { source: entry.driver.source } : {}) };
        const identity = entry.opId ? { opId: entry.opId } : {};
        const result = entry.shellCommand
          ? { turnId: await this.submit(rt, { origin: "user", parts: entry.input, overrides, driver, shellCommand: entry.shellCommand, ...identity }, "now"), outcome: "started" as const }
          : await this.deliverNow(rt, entry.input, overrides, driver, "user", identity);
        const delivered = entry;
        handedOver = true;
        await this.editQueue(rt, () => this.removeQueueEntry(rt, delivered, "delivered", result.turnId));
        rt.queuePaused = false;
        return result;
      } catch (error) {
        if (!entry) throw error;
        // Only an uncertain handoff leaves the queue; every other failure means nothing was
        // handed over, so the message stays queued (as `runQueued`'s `onFailed` does).
        if (!handedOver && !(error instanceof RpcError && error.code === "outcome_unknown")) {
          await this.restoreQueued(rt, entry);
          throw error;
        }
        await this.uncertainQueued(rt, entry, (error as Error).message);
        throw rpc("outcome_unknown", "HIRD could not verify the queued message handoff. The operation will not be repeated automatically.");
      } finally {
        this.queueDeliveries.delete(rt);
        if (rt.canDispatch()) this.afterIdle(rt);
      }
    });
  }

  /** Whether `now` input for this thread is steered (else it interrupts the running turn). */
  async canSteer(rt: ThreadRuntime): Promise<boolean> {
    const provider = this.registry.get(rt.record.instance)?.provider;
    const eff = rt.effective ?? (await this.computeEffective(rt));
    return !!provider && typeof provider.steer === "function" && (eff.capabilities ?? []).includes("steer");
  }

  /**
   * Delivers input to a thread that is running a turn, at once: steered into the running turn
   * where the harness can steer (with the turn id as the precondition), otherwise the running
   * turn is interrupted and a new one starts with it. Chosen by capability, never by harness.
   */
  async deliverNow(
    rt: ThreadRuntime,
    parts: InputPart[],
    overrides: TurnOverrides,
    driver: Driver | null,
    origin: TurnOrigin,
    extra: { journalItems?: Item[]; mesh?: MeshInputMessage[]; onStarted?: (turnId: TurnId, outcome: TurnStartOutcome) => void | Promise<void>; beforeStart?: () => void | Promise<void>; opId?: string; resourceNotice?: boolean } = {},
  ): Promise<TurnStartResult> {
    if (origin === "mesh" && rt.dispatchHeld) throw notActed("thread_in_use", "the recipient is held or its hold is changing");
    if (rt.claimed) throw notActed("turn_in_progress", "another message is being handed to this thread");
    if (rt.compactDriver) throw notActed("turn_in_progress", "context is being compacted");
    const provider = this.provider(rt);
    const turn = rt.activeTurn;
    const requestBlocks = () => origin === "user" ? this.composerBlockedByRequest(rt)
      : extra.resourceNotice ? this.hasPendingUserWork(rt) : rt.pendingRequestCount() > 0;
    if (turn && (await this.canSteer(rt))) {
      if (rt.claimed || rt.activeTurn !== turn || requestBlocks()) throw notActed("turn_in_progress", "the recipient changed before the message could be delivered");
      const input = await this.buildInput(rt.uploadsKey, parts, origin, true);
      if (rt.claimed || rt.activeTurn !== turn || requestBlocks()) throw notActed("turn_in_progress", "the recipient changed before the message could be delivered");
      if (extra.mesh) input.mesh = extra.mesh;
      await extra.beforeStart?.();
      if (rt.claimed || rt.activeTurn !== turn || requestBlocks()
        || (origin === "mesh" && (rt.dispatchHeld || rt.deleted || rt.external.external))) {
        throw notActed("turn_in_progress", "the recipient changed before the message could be delivered");
      }
      try {
        await provider.steer!(rt.record.native, turn, input);
      } catch (e) {
        if (e instanceof InputOutcomeUnknown) {
          throw rpc("outcome_unknown", `The harness may have taken the message into the running turn: ${e.message}. It will not be sent again automatically.`);
        }
        throw rpc("provider_unavailable", `the harness did not take the message into the running turn: ${(e as Error).message}`);
      }
      // What was added is in the transcript, as what it is.
      const at = nowIso();
      const items = extra.journalItems ?? [this.steeredMessage(turn, parts, extra.opId, driver?.source)];
      const writes: Promise<JournalEntry>[] = [];
      for (const raw of items) {
        const item = { ...raw, turnId: turn, startedAt: raw.startedAt ?? at, completedAt: raw.completedAt ?? at } as Item;
        writes.push(this.appendDurable(rt, { type: "itemStarted", item }));
        writes.push(this.appendDurable(rt, { type: "itemCompleted", item }));
      }
      try { await Promise.all(writes); }
      catch (error) { throw rpc("outcome_unknown", `The harness took the input but HIRD could not publish its transcript: ${error}`); }
      await extra.onStarted?.(turn, "steered");
      return { turnId: turn, outcome: "steered" as TurnStartOutcome };
    }
    let interrupted = false;
    if (rt.activeTurn || rt.dispatching) {
      if (extra.resourceNotice) throw notActed("turn_in_progress", "this harness cannot steer; a resource notice never interrupts the turn");
      if (origin === "mesh" && rt.dispatchHeld) throw notActed("thread_in_use", "the recipient is held or its hold is changing");
      rt.claimed = true;
      try {
        if (rt.activeTurn) {
          interrupted = true;
          const t = rt.activeTurn;
          await Promise.race([provider.interrupt(rt.record.native, t).catch(() => {}), sleepMs(NOW_INTERRUPT_WAIT_MS)]);
        }
        const deadline = Date.now() + NOW_INTERRUPT_WAIT_MS;
        while ((rt.activeTurn || rt.dispatching) && Date.now() < deadline) await sleepMs(20);
      } finally {
        rt.claimed = false;
      }
      if (rt.activeTurn || rt.dispatching) {
        if (rt.canDispatch()) this.afterIdle(rt);
        throw rpc("turn_in_progress", "the running turn was asked to stop and has not stopped yet; the message was not sent");
      }
    }
    const outcome: TurnStartOutcome = interrupted ? "interruptedAndStarted" : "started";
    const turnId = await this.submit(rt, {
      origin, parts, overrides, driver, ...(extra.opId ? { opId: extra.opId } : {}),
      ...(extra.journalItems ? { journalItems: extra.journalItems } : {}), ...(extra.mesh ? { mesh: extra.mesh } : {}),
      ...(extra.onStarted ? { onStarted: (turnId: TurnId) => extra.onStarted!(turnId, outcome) } : {}),
      ...(extra.beforeStart ? { beforeStart: extra.beforeStart } : {}),
    }, "now");
    return { turnId, outcome };
  }

  /** Offer mail only to the same owned turn, with the ownership and approval checks repeated at handoff. */
  async deliverPeer(rt: ThreadRuntime, dispatch: AgentDispatch, beforeSend: () => boolean | Promise<boolean>,
    beforeFollowOn: (turnId: TurnId) => void | Promise<void>, resourceNotice = false): Promise<TurnId | null> {
    const provider = this.provider(rt);
    const turn = rt.activeTurn;
    const blocked = () => rt.activeTurn !== turn || rt.deleted || rt.dispatching || rt.compactDriver || rt.dispatchHeld || rt.external.external
      || (resourceNotice ? this.hasPendingUserWork(rt) : rt.pendingRequestCount() > 0);
    if (!provider.deliverPeer || !turn || rt.claimed || blocked()) return null;
    rt.claimed = true;
    try {
      const raw = await provider.control(rt.record.native).catch((): ExternalControl => ({ external: false, uncertain: true }));
      this.setExternal(rt, raw);
      if (blocked()) return null;
      const input = await this.buildInput(rt.uploadsKey, dispatch.input, "mesh", true);
      input.mesh = dispatch.mesh;
      let opened = false;
      const accepted = await provider.deliverPeer(rt.record.native, turn, input, async () => !blocked() && await beforeSend() && !blocked(), async (turnId) => {
        opened = true;
        rt.expectTurn = { origin: "mesh", parts: dispatch.input, driver: null, items: dispatch.journalItems ?? [] };
        await beforeFollowOn(turnId);
      });
      if (accepted && !opened) {
        for (const rawItem of dispatch.journalItems ?? []) {
          const at = nowIso();
          const item = { ...rawItem, turnId: accepted, startedAt: at, completedAt: at } as Item;
          this.append(rt, { type: "itemStarted", item });
          this.append(rt, { type: "itemCompleted", item });
        }
      }
      return accepted;
    } finally {
      rt.claimed = false;
      if (rt.canDispatch()) this.afterIdle(rt);
    }
  }

  private queuedMode(rt: ThreadRuntime, entry: QueuedEntry): string | null {
    return rt.record.modeSelectionId === entry.modeSelectionId ? entry.mode ?? null : rt.record.selectedMode ?? null;
  }

  private async markQueueDispatch(rt: ThreadRuntime, next: QueuedEntry): Promise<QueuedEntry> {
    const entry = { ...next, dispatching: true };
    await rt.saveQueue(rt.userQueue.map(q => q === next ? entry : q));
    return entry;
  }

  /** Called within a queue edit. The committed array stays visible until the event is ready. */
  private async removeQueueEntry(rt: ThreadRuntime, entry: QueuedEntry, change: "removed" | "delivered", turnId?: TurnId): Promise<void> {
    this.threadViews.set(rt, this.committedThreadView(rt));
    await rt.saveQueue(rt.userQueue.filter(q => q.queueId !== entry.queueId));
    await this.queueEvent(rt, change, entry, turnId);
  }

  private restoreQueued(rt: ThreadRuntime, entry: QueuedEntry, pause = true): Promise<void> {
    return this.editQueue(rt, async () => {
      if (!rt.userQueue.includes(entry)) return;
      const { dispatching: _, ...queued } = entry;
      await rt.saveQueue(rt.userQueue.map(q => q === entry ? queued : q));
      if (pause) rt.queuePaused = true;
    });
  }

  /** Dispatches the first queued user message (the queue goes ahead of agent input). */
  private dispatchQueued(rt: ThreadRuntime): void {
    this.queueDeliveries.add(rt);
    const running = this.runQueued(rt).catch((error: unknown) => {
      rt.queuePaused = true;
      if (rt.queueLedgerUnknown) this.watchRequestStorage(rt);
      this.opts.log(`thread ${rt.id}: queued delivery is waiting for storage: ${error}`);
    }).finally(() => {
      this.queueDeliveries.delete(rt);
      this.dispatches.delete(running);
      if (!rt.queuePaused && rt.canDispatch()) this.afterIdle(rt);
    });
    this.dispatches.add(running);
  }

  private async runQueued(rt: ThreadRuntime): Promise<void> {
    const entry = await this.editQueue(rt, async () => {
      const next = rt.userQueue[0];
      if (!next || !rt.canDispatch() || rt.queuePaused || rt.queueLedgerUnknown || this.admissionStopped || this.composerBlockedByRequest(rt)
        || this.answerHandoffPending(rt, next) || this.retentionFencesThread(rt.id)) return;
      return this.markQueueDispatch(rt, next);
    });
    if (!entry) return;
    if (!rt.canDispatch() || this.admissionStopped || this.composerBlockedByRequest(rt) || this.retentionFencesThread(rt.id)) {
      await this.restoreQueued(rt, entry, false);
      return;
    }
    await this.execute(rt, {
      origin: "user",
      parts: entry.input,
      overrides: { model: entry.model ?? null, effort: entry.effort ?? null, mode: this.queuedMode(rt, entry), fast: entry.fast ?? null, ultrafast: entry.ultrafast ?? null },
      driver: entry.driver ?? null,
      ...(entry.opId ? { opId: entry.opId } : {}),
      ...(entry.shellCommand ? { shellCommand: entry.shellCommand } : {}),
      beforeStart: async () => {
        if (this.admissionStopped || rt.dispatchHeld || rt.deleted || this.composerBlockedByRequest(rt) || this.retentionFencesThread(rt.id)) {
          throw notActed("thread_in_use", "The thread is no longer available to send the queued message.");
        }
      },
      onStarted: turnId => this.editQueue(rt, () => this.removeQueueEntry(rt, entry, "delivered", turnId)),
      onFailed: async (error) => {
        if (error instanceof RpcError && error.code === "outcome_unknown") {
          await this.uncertainQueued(rt, entry, error.message);
          return;
        }
        await this.restoreQueued(rt, entry);
        this.noticeItem(rt, "warning", `A queued message could not be delivered: ${error.message}. It is still queued; edit, send, or cancel it.`);
      },
      resolve: () => {},
      reject: () => {},
    });
  }

  private uncertainQueued(rt: ThreadRuntime, entry: QueuedEntry, reason: string): Promise<void> {
    return this.editQueue(rt, async () => {
      if (!rt.userQueue.includes(entry)) return;
      const preview = cutUtf16(entry.input.flatMap((part) => part.type === "text" ? [part.text] : []).join(" ").trim(), 200);
      const item: Item = {
        id: `notice:queued:${entry.queueId}`, turnId: "", status: "completed", kind: "notice", noticeKind: "warning",
        text: `Delivery of a queued message is uncertain. It may have arrived and will not be sent again automatically. ${reason}${preview ? `\n\n${preview}` : ""}`,
      };
      // A crash after this notice cannot cause the dispatch marker to be replayed.
      if (!this.journalOf(rt).entries().some(({ event }) => event.type === "itemCompleted" && event.item.id === item.id)) {
        await this.appendDurable(rt, { type: "itemCompleted", item });
      }
      await this.removeQueueEntry(rt, entry, "removed");
    });
  }

  /**
   * Folder trust (D147): before HIRD starts a conversation in `cwd`, marks that folder trusted
   * in the instance's harness — only when the folder belongs to a project the user created (by
   * the same rule that lists threads under projects), and once per folder (`FolderTrust`).
   * Resolves to the notice for the new thread, or null. Never throws: the thread starts anyway.
   */
  private async trustProjectFolder(instance: Instance, cwd: string): Promise<string | null> {
    if (!FolderTrust.applies(instance)) return null;
    try {
      const folder = path.resolve(cwd);
      if (!matchProject(this.projects.byName(), { folder, repo: await this.repoOf(folder, true) })) return null;
      return await this.folderTrust.ensure(instance, folder);
    } catch (e) {
      this.opts.log(`folder trust skipped: ${(e as Error).message}`);
      return null;
    }
  }

  private trustNotice(rt: ThreadRuntime, text: string | null): void {
    if (!text) return;
    this.noticeItem(rt, text.startsWith("Marked ") ? "folderTrust" : "warning", text);
  }

  /** A notice item in a thread's transcript (out of band). */
  noticeItem(rt: ThreadRuntime, kind: string, text: string): void {
    if (rt.deleted) return;
    const item = { id: `notice:${kind}:${randomId("", 8)}`, turnId: rt.activeTurn ?? "", status: "completed", kind: "notice", noticeKind: kind, text } as unknown as Item;
    this.append(rt, { type: "itemStarted", item });
    this.append(rt, { type: "itemCompleted", item });
  }

  // ── Stop and hold (docs/10-agent-mesh.md#stopping-workers) ─────────────────────────────

  async setHold(rt: ThreadRuntime, hold: ThreadHold): Promise<void> {
    this.threadViews.set(rt, this.committedThreadView(rt));
    rt.record.hold = hold;
    rt.holdEdits++;
    try {
      await this.appendDurable(rt, { type: "holdChanged", hold }, rt.saveRecord());
    } finally { rt.holdEdits--; }
    this.updateIndex(rt);
    this.activity.emit();
  }

  /** Releases a hold; `dispatch`: and lets queued input go now. */
  async releaseHold(rt: ThreadRuntime, dispatch = true): Promise<void> {
    if (!rt.record.hold) return;
    this.threadViews.set(rt, this.committedThreadView(rt));
    rt.record.hold = null;
    rt.holdEdits++;
    try {
      await this.appendDurable(rt, { type: "holdChanged" }, rt.saveRecord());
    } finally { rt.holdEdits--; }
    this.updateIndex(rt);
    this.mesh?.holdReleased?.(rt);
    if (dispatch && rt.canDispatch()) this.afterIdle(rt);
  }

  /**
   * Stops a thread and holds it. The outcome is real: `stopped` (its turn ended),
   * `wasNotRunning`, or `didNotRespond` (the turn had not ended after `waitMs`; then, where
   * hirdd owns the harness process, it attempts to end it).
   */
  async stopAndHold(rt: ThreadRuntime, hold: ThreadHold, waitMs: number, resource?: {
    expectedTurn: TurnId; reason: string; authorised(): boolean;
  }): Promise<{ outcome: "stopped" | "wasNotRunning" | "didNotRespond"; detail?: string }> {
    const stillEligible = () => !resource || (resource.authorised() && rt.activeTurn === resource.expectedTurn
      && !rt.external.external && !this.hasPendingUserWork(rt));
    if (!stillEligible()) return { outcome: "wasNotRunning", detail: "the incident or recipient turn changed before the stop" };
    await this.setHold(rt, hold);
    if (!stillEligible()) {
      if (rt.record.hold === hold) await this.releaseHold(rt);
      return { outcome: "wasNotRunning", detail: "the incident or recipient turn changed before the stop" };
    }
    const stopped = (detail?: string) => {
      this.noticeItem(rt, "stopped", `Stopped by ${hold.label}.${resource ? ` Reason: ${resource.reason}` : ""}`);
      return { outcome: "stopped" as const, detail };
    };
    const turn = rt.activeTurn;
    if (!turn) return { outcome: "wasNotRunning" };
    const provider = this.registry.get(rt.record.instance)?.provider;
    if (!provider) return { outcome: "didNotRespond", detail: "its provider is not available" };
    const deadline = Date.now() + waitMs;
    await Promise.race([provider.interrupt(rt.record.native, turn).catch(() => {}), sleepMs(waitMs)]);
    while (rt.activeTurn === turn && Date.now() < deadline) await sleepMs(20);
    if (rt.activeTurn !== turn) return stopped();
    // A turn the harness is not running at all (its process is gone) cannot answer a Stop.
    if (await this.endLostTurn(rt, turn, waitMs)) return stopped(LOST_TURN_STOPPED);
    if (rt.activeTurn !== turn) return stopped();
    if (resource) return { outcome: "didNotRespond", detail: "HIRD could not confirm that the turn ended; a resource coordinator never force-stops a harness" };
    if (typeof provider.forceStop === "function") {
      await Promise.race([provider.forceStop(rt.record.native).catch(() => {}), sleepMs(waitMs)]);
      const until = Date.now() + waitMs;
      while (rt.activeTurn === turn && Date.now() < until) await sleepMs(20);
      if (rt.activeTurn === turn) await this.endLostTurn(rt, turn, waitMs);
      if (rt.activeTurn !== turn) {
        this.noticeItem(rt, "stopped", `Stopped by ${hold.label}.`);
        return { outcome: "didNotRespond", detail: "its turn ended after force Stop" };
      }
      return { outcome: "didNotRespond", detail: "HIRD could not confirm that the turn ended and the thread remains held" };
    }
    return { outcome: "didNotRespond", detail: "HIRD does not own this shared harness process. It could not confirm that the turn ended, and the thread remains held" };
  }

  /**
   * Ends a running turn the harness itself says it is not running: its process is gone and
   * nothing said so (no completion will ever come). Only the harness's definite answer counts —
   * no way to ask, an error, or another turn running: nothing changes. The turn ends as
   * `failed`, with the reason, through the same path as a completion from the harness; nothing
   * is sent again (invariant 10).
   */
  private async endLostTurn(rt: ThreadRuntime, turn: TurnId, waitMs: number): Promise<boolean> {
    if (rt.activeTurn !== turn) return false;
    const running = await this.probeRunningTurn(rt, waitMs);
    if (running !== null || rt.activeTurn !== turn) return false;
    this.opts.log(`turn ${turn} of ${rt.id} is not running in its harness (its process is gone); ended as failed`);
    await this.onProviderEvent(rt.record.instance, { type: "turnCompleted", thread: rt.record.native, turnId: turn, status: "failed", error: LOST_TURN, usage: null, at: nowIso() },
      this.observationBinding(rt.record.instance, rt.record.storeKey));
    return rt.activeTurn !== turn;
  }

  private async probeRunningTurn(rt: ThreadRuntime, waitMs: number, expectedOwnedTurn?: TurnId): Promise<TurnId | null | undefined> {
    const provider = this.registry.get(rt.record.instance)?.provider;
    if (!provider?.runningTurn) return undefined;
    const storeKey = rt.record.storeKey;
    const currentStore = this.storeNow(rt.record.instance);
    if (storeKey && currentStore && storeKey !== currentStore) return undefined;
    if (rt.record.kind === "codex" && (!storeKey || storeKey !== currentStore)) return undefined;
    const scope = storeKey && storeKey === currentStore ? { storeKey, ownedTurn: expectedOwnedTurn } : undefined;
    let timer: ReturnType<typeof setTimeout> | undefined;
    try {
      return await Promise.race([
        provider.runningTurn(rt.record.native, scope),
        new Promise<undefined>((resolve) => { timer = setTimeout(() => resolve(undefined), waitMs); }),
      ]);
    } catch {
      return undefined;
    } finally {
      clearTimeout(timer);
    }
  }

  /**
   * Everything that can start work passes through here, one at a time per thread. "now": the
   * work must be dispatchable at once (a client's message), or it is rejected. "queue": it
   * waits until the thread is held by hirdd and idle (agent-originated input).
   */
  private submit(rt: ThreadRuntime, work: Omit<Work, "resolve" | "reject">, mode: "now" | "queue"): Promise<TurnId> {
    return new Promise<TurnId>((resolve, reject) => {
      const full: Work = { ...work, resolve, reject };
      if (mode === "now") {
        if (!rt.canDispatch()) {
          reject(rt.activeTurn || rt.dispatching || rt.claimed ? notActed("turn_in_progress", "a turn is already running in this thread") : rt.record.hold ? notActed("thread_held", "this thread is stopped and held") : notActed("thread_in_use", "this thread is in use elsewhere"));
          return;
        }
        // Straight to the harness: queued input (the user's or agents') waits behind it.
        this.dispatchWork(rt, full);
        return;
      } else {
        rt.queue.push(full);
      }
      this.pump(rt);
    });
  }

  private pump(rt: ThreadRuntime): void {
    if (this.admissionStopped || rt.record.nativeDeleteInterrupted || !rt.canDispatch() || this.retentionFencesThread(rt.id) || rt.queueLedgerUnknown
      || rt.requestLedgerUnknown || this.requestStorage.has(rt) || this.reconcilingQueues.has(rt)
      || this.queueWrites.has(rt) || this.queueDeliveries.has(rt)) return;
    // A queue recovered after startup can contain an older, unacknowledged
    // delivery. It has the same no-replay path as recovery during startup.
    const incomplete = rt.userQueue.find((entry) => entry.dispatching);
    if (incomplete) {
      this.reconcilingQueues.add(rt);
      this.trackProviderEvent("reconciling queued delivery", this.uncertainQueued(rt, incomplete,
        "HIRD recovered the queue without an acknowledgement for this delivery.")
        .finally(() => { this.reconcilingQueues.delete(rt); }).then(() => this.pump(rt)));
      return;
    }
    if (rt.userQueue.length > 0 && !rt.queuePaused) {
      if (!this.composerBlockedByRequest(rt) && !this.answerHandoffPending(rt, rt.userQueue[0]!)) this.dispatchQueued(rt);
      return;
    }
    if (rt.queue.length === 0) return;
    const work = rt.queue.shift()!;
    this.dispatchWork(rt, work);
  }

  private dispatchWork(rt: ThreadRuntime, work: Work): void {
    const running = this.execute(rt, work);
    this.dispatches.add(running);
    void running.then(() => this.dispatches.delete(running), (error) => {
      this.dispatches.delete(running);
      this.providerInputFailed = true;
      this.opts.log(`dispatch for ${rt.id} failed: ${error}`);
    });
  }

  private async execute(rt: ThreadRuntime, work: Work): Promise<void> {
    rt.dispatching = true;
    let handedOver = false;
    try {
      const provider = this.provider(rt);
      // Ownership must be shown, not assumed: ask the harness right before handing input over.
      // Only positive evidence of another holder stops it; "unsure" is free.
      const raw = await provider.control(rt.record.native).catch((): ExternalControl => ({ external: false, uncertain: true }));
      const ext = this.applyTakeOver(rt, raw);
      if (ext.external) {
        rt.dispatching = false;
        this.setExternal(rt, raw);
        if (work.origin !== "mesh") {
          const err = notActed("thread_in_use", `this thread is in use in ${ext.holder ?? "another program"}; it can only be watched`);
          await work.onFailed?.(err.error);
          work.reject(err);
        } else rt.queue.unshift(work);
        return;
      }
      if (work.origin === "mesh") {
        if (rt.pendingRequestCount() || rt.activeTurn || rt.dispatchHeld || rt.claimed || rt.deleted) {
          throw notActed("thread_in_use", "the recipient became unavailable before handoff");
        }
      }
      await work.beforeStart?.();
      const instance = this.registry.require(rt.record.instance);
      if (work.overrides.model !== this.modelOf(rt)) this.checkModelEnabled(instance, work.overrides.model);
      const input = await this.buildInput(rt.uploadsKey, work.parts, work.origin);
      if (work.providerText) input.text = withProviderText(input.text, work.providerText);
      if (work.origin === "mesh"
        && (rt.pendingRequestCount() || rt.activeTurn || rt.dispatchHeld || rt.claimed || rt.deleted || rt.external.external)) {
        throw notActed("thread_in_use", "the recipient became unavailable before handoff");
      }
      if (work.mesh) input.mesh = work.mesh;
      const beforeHandoff = work.beforeHandoff;
      if (beforeHandoff) input.beforeSend = () => {
        if (this.queueWrites.has(rt) || (rt.userQueue.length > 0 && !rt.queuePaused)) {
          throw notActed("composer_queue_pending", "A queued composer message has priority over the scheduled wake.");
        }
        if (rt.activeTurn || rt.claimed || rt.dispatchHeld || rt.external.external || rt.pendingRequestCount() > 0) {
          throw notActed("thread_in_use", "The recipient became unavailable before handoff.");
        }
        beforeHandoff();
      };
      rt.expectTurn = { origin: work.origin, parts: work.parts, driver: work.driver, ...(work.journalItems ? { items: work.journalItems } : {}), ...(work.opId ? { opId: work.opId } : {}), ...(work.leadingItems ? { leading: work.leadingItems } : {}) };
      const expected = rt.expectTurn;
      // A queued turn keeps its explicit choice; otherwise use the session's current speed.
      const descriptor = instance.descriptor;
      const model = work.overrides.model ?? this.modelOf(rt);
      const ultrafast = (work.overrides.ultrafast ?? (work.overrides.fast == null && rt.record.ultrafast)) === true
        && this.modelSupportsSpeed(descriptor, model, "ultrafastMode");
      const fast = !ultrafast && (work.overrides.fast ?? rt.record.fast) === true
        && this.modelSupportsSpeed(descriptor, model, "fastMode");
      // A thread a `thread/move` moved (D144): every turn names its folder, and the first one
      // after the move begins with a short fixed note saying so. Only the harness sees it.
      const overrides: TurnOverrides = { ...work.overrides, mode: work.overrides.mode ?? rt.record.selectedMode ?? null, fast, ultrafast };
      if (rt.record.planningEnabled !== undefined) overrides.planMode = rt.record.planningEnabled;
      if (rt.record.cwdMoved) overrides.cwd = rt.record.cwd;
      // A `!command` (P344) carries no text of the user's for the note: it waits for a message.
      const note = work.shellCommand === undefined ? rt.record.cwdNote : undefined;
      if (note) input.text = movedNote(note.from, note.to) + input.text;
      const btwContext = work.origin === "user" && work.shellCommand === undefined
        && rt.record.btwContextPending && rt.record.handoffTranscript;
      if (btwContext) {
        const carried = await fs.promises.readFile(btwContext, "utf8");
        // This is quoted conversation history, not new user instructions. JSON keeps
        // boundaries unambiguous even if the carried text contains heading delimiters.
        input.text = "Prior side conversation, carried as reference only (a JSON string):\n" +
          JSON.stringify(carried) + "\n\nNew user message:\n" + input.text;
      }
      let turnId: TurnId;
      try {
        if (work.shellCommand !== undefined) {
          if (work.origin !== "user" || !provider.shellCommand) throw notActed("capability_missing", "this thread cannot run shell commands from the composer");
          turnId = await provider.shellCommand(rt.record.native, work.shellCommand, overrides, work.opId ?? randomId("op_", 12));
        } else {
          turnId = await provider.startTurn(rt.record.native, input, overrides);
        }
        handedOver = true;
      } catch (e) {
        rt.expectTurn = null;
        if (e instanceof NotActed) throw e;
        if (e instanceof InputOutcomeUnknown) throw rpc("outcome_unknown", e.message);
        if (e instanceof PeerInputDenied) throw rpc("policy_denied", e.message);
        throw rpc("provider_unavailable", `the harness did not start the turn: ${(e as Error).message}`);
      }
      if (rt.record.selectedMode && overrides.mode && rt.record.selectedMode !== overrides.mode) {
        rt.record.selectedMode = overrides.mode;
        await rt.saveRecord();
      }
      if (note) delete rt.record.cwdNote;
      if (btwContext) {
        delete rt.record.btwContextPending;
        await rt.saveRecord();
      }
      const speedChanged = (rt.record.fast ?? false) !== fast || (rt.record.ultrafast ?? false) !== ultrafast;
      if (speedChanged) {
        if (fast) rt.record.fast = true;
        else delete rt.record.fast;
        if (ultrafast) rt.record.ultrafast = true;
        else delete rt.record.ultrafast;
        await rt.saveRecord();
      }
      // A provider can emit both start and completion before returning the turn id.
      if (rt.expectTurn === expected) await this.turnBegan(rt, turnId, work.origin, work.parts, work.driver, work.journalItems, work.opId, undefined, work.leadingItems);
      else if (this.turnBegins.get(rt)?.turnId === turnId) await this.turnBegins.get(rt)?.committed;
      else if (speedChanged) this.updateIndex(rt);
      rt.dispatching = false;
      await work.onStarted?.(turnId);
      work.resolve(turnId);
      if (rt.canDispatch()) this.afterIdle(rt);
    } catch (e) {
      rt.dispatching = false;
      const err = handedOver
        ? rpc("outcome_unknown", (e as Error).message)
        : e instanceof NotActed || e instanceof RpcError ? e : rpc("internal_error", (e as Error).message);
      try {
        await work.onFailed?.(err instanceof NotActed ? err.error : err);
      } catch (failure) {
        this.opts.log(`could not record delivery failure for ${rt.id}: ${(failure as Error).message}`);
      }
      work.reject(err);
      if (rt.canDispatch()) this.afterIdle(rt);
    }
  }

  /** The thread became held and idle: dispatch what is queued, and tell the mesh. */
  private afterIdle(rt: ThreadRuntime): void {
    this.pump(rt);
    if (rt.canDispatch()) this.heldAndIdle.emit(rt.id);
  }

  // ── The dispatcher API (for the agent mesh) ────────────────────────────────────────────

  /**
   * Queues agent-originated input for a thread. It is dispatched as a new turn (origin
   * `mesh`, never presented as the user) once the thread is idle and held by hirdd — never
   * spliced into a running turn, never handed to a thread another program has open.
   */
  enqueueAgentInput(threadId: string, dispatch: AgentDispatch): DispatchHandle {
    const rt = this.requireLoadedThread(threadId);
    let work: Work | null = null;
    const started = new Promise<TurnId>((resolve, reject) => {
      work = {
        origin: "mesh",
        parts: dispatch.input,
        overrides: dispatch.overrides ?? {},
        driver: null,
        resolve,
        reject,
        ...(dispatch.beforeStart ? { beforeStart: dispatch.beforeStart } : {}),
        ...(dispatch.beforeHandoff ? { beforeHandoff: dispatch.beforeHandoff } : {}),
        ...(dispatch.onStarted ? { onStarted: dispatch.onStarted } : {}),
        ...(dispatch.onFailed ? { onFailed: dispatch.onFailed } : {}),
        ...(dispatch.journalItems ? { journalItems: dispatch.journalItems } : {}),
        ...(dispatch.mesh ? { mesh: dispatch.mesh } : {}),
      };
    });
    rt.queue.push(work!);
    this.pump(rt);
    return {
      started,
      cancel: () => {
        const i = rt.queue.indexOf(work!);
        if (i < 0) return false;
        rt.queue.splice(i, 1);
        work!.reject(new Error("cancelled"));
        return true;
      },
    };
  }

  /** Whether the thread is idle and provably held by hirdd (asks the harness now). */
  async isHeldAndIdle(threadId: string): Promise<boolean> {
    const rt = await this.requireThread(threadId);
    await this.refreshExternal(rt);
    return rt.canDispatch() && rt.pendingRequestCount() === 0;
  }

  /** Agent input waiting in a thread's queue. */
  queuedInputs(threadId: string): number {
    return this.requireLoadedThread(threadId).queue.length;
  }

  // ── Agent mesh API (WP7) ───────────────────────────────────────────────────────────────

  /** Harness process pid → thread id, where one process serves one conversation. */
  harnessProcessRoots(): Map<number, string> {
    const roots = new Map<number, string>();
    for (const instance of this.registry.all()) {
      let listed: { thread: NativeId; pid: number }[] = [];
      try { listed = instance.provider?.processRoots?.() ?? []; } catch { continue; }
      for (const { thread, pid } of listed) {
        const rt = this.threadByNative(instance.config.id, thread);
        if (rt && Number.isInteger(pid) && pid > 1) roots.set(pid, rt.id);
      }
    }
    return roots;
  }

  /** Environment marks harnesses put on their commands, and the root HIRD thread a mark names
   *  (a native subagent's load belongs to the thread that runs it). */
  harnessProcessMarks(): { keys: string[]; threadOf(key: string, value: string): string | undefined } {
    const byKey = new Map<string, string[]>();
    for (const instance of this.registry.all()) {
      let keys: readonly string[] = [];
      try { keys = instance.provider?.processEnvKeys?.() ?? []; } catch { continue; }
      for (const key of keys) byKey.set(key, [...(byKey.get(key) ?? []), instance.config.id]);
    }
    return {
      keys: [...byKey.keys()],
      threadOf: (key, value) => {
        for (const instance of byKey.get(key) ?? []) {
          let rt = this.threadByNative(instance, value);
          for (let depth = 0; rt && depth < 8; depth++) {
            const parent = rt.committedRecord.subagent ? rt.committedRecord.nativeParent : null;
            if (!parent) return rt.id;
            rt = this.threadByNative(instance, parent);
          }
        }
        return undefined;
      },
    };
  }

  /** The thread a provider instance knows by this native id. */
  threadByNative(instance: string, native: NativeId): ThreadRuntime | undefined {
    const id = this.byNative.get(instance, native, this.storeNow(instance));
    const rt = id ? this.threads.get(id) : undefined;
    return rt && !rt.deleted && !this.removedNativeBinding(rt) ? rt : undefined;
  }

  /** A hook knows the native conversation key but may not know its HIRD thread id. */
  private threadForDialog(native: NativeId | undefined): ThreadRuntime | undefined {
    if (!native) return undefined;
    const matches = new Set(this.registry.all().flatMap(({ config }) => this.threadByNative(config.id, native) ?? []));
    return matches.size === 1 ? matches.values().next().value : undefined;
  }

  private holdThreadOpening(rt: ThreadRuntime): void {
    if (this.threadOpenings.has(rt)) return;
    let release!: () => void;
    const wait = new Promise<void>(resolve => { release = resolve; });
    rt.opening = true;
    this.threadOpenings.set(rt, { wait, release });
  }

  threadOpening(rt: ThreadRuntime): Promise<void> | undefined {
    return this.threadOpenings.get(rt)?.wait;
  }

  /** Journals an item hirdd itself produced (mesh items), through the provider-item path. */
  injectItem(threadId: string, type: "itemStarted" | "itemUpdated" | "itemCompleted", item: Item): void {
    const rt = this.requireLoadedThread(threadId);
    if (this.onProviderEvent(rt.record.instance, { type, thread: rt.record.native, item },
      this.observationBinding(rt.record.instance, rt.record.storeKey)) === false) {
      throw new StorageBackpressure("storage is behind on incoming transcript items");
    }
  }

  reserveMeshSent(rt: ThreadRuntime, item: Item): { publish(): void; cancel(): void } {
    const start = { type: "itemStarted", thread: rt.record.native, item } as const;
    const end = { type: "itemCompleted", thread: rt.record.native, item } as const;
    const bytes = incomingBytes(end);
    const first = { bytes, retained: false };
    const last = { bytes, retained: false };
    const credit = bytes * 2;
    if (!this.opts.persistence.reserveInput(credit)) {
      throw rpc("storage_error", "storage is behind on the sender's transcript; the message was not stored");
    }
    const binding = this.observationBinding(rt.record.instance, rt.record.storeKey);
    return {
      publish: () => {
        this.onProviderEvent(rt.record.instance, start, binding, first);
        this.onProviderEvent(rt.record.instance, end, binding, last);
      },
      cancel: () => this.opts.persistence.releaseInput(credit),
    };
  }

  async admitMeshInput<T>(body: unknown, work: () => T | Promise<T>): Promise<T> {
    const bytes = incomingBytes(body);
    if (!this.opts.persistence.reserveInput(bytes)) {
      throw rpc("storage_error", "storage is behind on incoming mesh work; this input was not admitted");
    }
    try { return await work(); }
    finally { this.opts.persistence.releaseInput(bytes); }
  }

  /** Records a passive mesh notice in the transcript before acknowledging its receipt. */
  async journalMeshNotice(rt: ThreadRuntime, item: Item): Promise<void> {
    if (this.journalOf(rt).entries().some(({ event }) => event.type === "itemCompleted" && event.item.id === item.id)) return;
    await this.appendDurable(rt, { type: "itemCompleted", item });
  }

  /** Remember the position observed at acceptance, even if the card write fails. */
  wakeScheduleAnchor(rt: ThreadRuntime): { afterItemId?: string } | undefined {
    const turnId = rt.activeTurn;
    if (!turnId) return;
    const after = rt.journal?.entries().findLast(({ event }) =>
      (event.type === "itemStarted" || event.type === "itemCompleted") && event.item.turnId === turnId)?.event;
    const afterItemId = after?.type === "itemStarted" || after?.type === "itemCompleted"
      ? after.item.id : rt.projection?.items().findLast(item => item.turnId === turnId)?.id;
    return { afterItemId };
  }

  /** Replay-safe upsert of a schedule card at its original transcript position. */
  async journalWakeSchedule(rt: ThreadRuntime, item: WakeNotice): Promise<void> {
    const journal = this.journalOf(rt);
    const latest = journal.entries().findLast(({ event }) => event.type === "itemCompleted" && event.item.id === item.id)?.event;
    const existing = latest?.type === "itemCompleted" ? latest.item : journal.wakeHistory().get(item.id)?.item;
    if (existing?.kind === "notice" && existing.text === item.text) return;
    await this.appendDurable(rt, { type: "itemCompleted", item });
  }

  /** A waiting agent cannot receive the reply until both transcript entries can replay. */
  async journalMeshOffer(rt: ThreadRuntime, item: Item): Promise<void> {
    if (this.journalOf(rt).entries().some(({ event }) => event.type === "itemCompleted" && event.item.id === item.id)) return;
    await Promise.all([
      this.appendDurable(rt, { type: "itemStarted", item }),
      this.appendDurable(rt, { type: "itemCompleted", item }),
    ]);
  }

  /** Reserve the transport identity so native history can recover attribution after a crash. */
  reserveWake(rt: ThreadRuntime, item: WakeNotice): void {
    this.journalOf(rt).reserveWake(item);
  }

  /** Recover a wake's opening and completion from the durable thread journal. */
  journalWake(rt: ThreadRuntime, id: string, knownTurn?: string): { turnId: string; endedAt?: string } | undefined {
    const journal = this.journalOf(rt);
    const entries = journal.entries();
    const archived = journal.wakeHistory().get(id);
    const opened = knownTurn ? undefined : entries.findLast(({ event }) =>
      event.type === "itemCompleted" && event.item.id === id);
    const turnId = knownTurn ?? (opened?.event.type === "itemCompleted" ? opened.event.item.turnId : archived?.item.turnId);
    if (!turnId) return;
    const done = entries.findLast(({ event }) => event.type === "turnCompleted" && event.turnId === turnId);
    return { turnId, endedAt: done?.event.type === "turnCompleted" ? done.event.at ?? archived?.endedAt : archived?.endedAt };
  }

  /** Recovers opening attribution for a turn started before the mesh saved it explicitly. */
  meshOpeningItems(rt: ThreadRuntime, turnId: TurnId): Item[] {
    const entries = this.journalOf(rt).entries();
    const start = entries.findLastIndex(({ event }) => event.type === "turnStarted" && event.turnId === turnId && event.origin === "mesh");
    const items: Item[] = [];
    if (start < 0) return items;
    for (let i = start + 1; i < entries.length; i++) {
      const ev = entries[i]!.event;
      if ((ev.type !== "itemStarted" && ev.type !== "itemCompleted") || ev.item.turnId !== turnId || ev.item.kind !== "meshReceived") break;
      if (ev.type === "itemCompleted") items.push(ev.item);
    }
    return items;
  }

  lastAgentText(rt: ThreadRuntime, turnId: TurnId, includePartial = false): string {
    const journal = this.journalOf(rt);
    const entry = journal.entries().findLast(({ event }) =>
      (event.type === "itemCompleted" || (includePartial && (event.type === "itemStarted" || event.type === "itemUpdated"))) &&
      event.item.kind === "agentMessage" && event.item.turnId === turnId);
    const event = entry?.event;
    if (event?.type === "itemCompleted" && event.item.kind === "agentMessage") return event.item.text;
    if (event?.type !== "itemStarted" && event?.type !== "itemUpdated") return "";
    const item = journal.itemStateAt(event.item.id, journal.headSeq);
    return item?.kind === "agentMessage" ? item.text : "";
  }

  /** Raises hirdd's own request (`meshPermission`): journaled durably, listed like any request. */
  async raiseMeshRequest(threadId: string, requestId: string, request: RaisedRequest): Promise<void> {
    const rt = await this.requireThread(threadId);
    // A schedule proposal and a browser permission hold nothing (P627, P680, P600): no turn waits on them.
    // A clone's permission prompt holds nothing either: spawn_thread returned at once (cross-machine-projects).
    const blocking = request.requestKind !== "scheduleProposal" && request.requestKind !== "browserPermission"
      && request.requestKind !== "dashboardAccess" && !(request.requestKind === "meshPermission" && !!(request as { clone?: unknown }).clone);
    await this.recordProviderRequest(rt, { type: "requestRaised", thread: rt.record.native, turnId: rt.activeTurn ?? "", requestId, request, blocking });
  }

  /** Opens a question, or reattaches the original call after its transport reconnects. */
  async askMeshQuestion(
    rt: ThreadRuntime, requestId: string, body: QuestionRequest | null, signal?: AbortSignal,
  ): Promise<MeshQuestionAnswer | null> {
    if (signal?.aborted) return Promise.resolve(null);
    let rec = rt.requests.get(requestId);
    if (!rec) {
      if (!body) throw rpc("request_not_found", "HIRD could not confirm that this question was recorded.");
      if (!rt.activeTurn) throw rpc("turn_not_running", "Ask the user from a running turn.");
      rec = {
        requestId, itemId: `request:${requestId}`, turnId: rt.activeTurn,
        requestKind: "question", state: "pending", secretQuestions: [],
        meshQuestion: { body, openedAt: nowIso() },
      };
      const question = rec;
      if (await this.recordRaisedRequest(rt, question, (snapshot) => this.journalQuestion(rt, question, snapshot))) {
        this.updateIndex(rt);
        this.activity.emit();
        this.mesh?.requestRaised(rt, question);
      }
      rec = rt.requests.get(requestId)!;
    }
    if (signal?.aborted) return null;
    const question = rec.meshQuestion;
    if (!question) throw rpc("request_not_found", "This is not a HIRD question.");
    if (rec.state === "expired" || rec.state === "dismissed") return Promise.resolve(null);
    if (question.detached) {
      const message = rec.state === "resolved"
        ? "The user answered after the tool call ended. Their answer is sent as their next message."
        : question.answerIntent?.liveOffered
          ? "The original tool may have received the answer. HIRD will not send it again without confirmation."
          : "The question stays open in HIRD. Its answer will be sent as the user's next message.";
      throw rpc("question_pending", message);
    }
    if (rec.state !== "pending") {
      return Promise.resolve(rec.resolution?.answer ? { answer: rec.resolution.answer } : null);
    }
    const pending = rec;
    return new Promise((resolve) => {
      // The socket can close before its previous listener observes a replacement connection.
      this.questionWaiters.get(pending)?.(null);
      const finish = (result: MeshQuestionAnswer | null) => {
        signal?.removeEventListener("abort", abort);
        this.questionWaiters.delete(pending);
        resolve(result);
      };
      const abort = () => {
        if (signal?.reason === BRIDGE_DISCONNECTED) {
          finish(null);
          this.trackProviderEvent("updating a disconnected question", this.editRequests(rt, () => this.publishQuestionDismissibility(rt, pending)));
        } else this.trackProviderEvent(`detaching question ${pending.requestId}`,
          this.endMeshQuestion(rt, pending, false, true).then(() => this.resumeMeshAnswers(rt)));
      };
      this.questionWaiters.set(pending, finish);
      this.trackProviderEvent("updating a reattached question", this.editRequests(rt, () => this.publishQuestionDismissibility(rt, pending)));
      signal?.addEventListener("abort", abort, { once: true });
      if (question.answerIntent) this.resumeMeshAnswers(rt);
    });
  }

  private recordRaisedRequest(rt: ThreadRuntime, rec: RequestRecord, append: (snapshot: Promise<void>) => Promise<unknown>): Promise<boolean> {
    return this.editRequests(rt, async () => {
      if (rt.requests.has(rec.requestId)) return false;
      await append(rt.saveRequests(rec));
      rt.requests.set(rec.requestId, rec);
      return true;
    });
  }

  private editRequests<T>(rt: ThreadRuntime, update: () => Promise<T>): Promise<T> {
    const previous = this.requestWrites.get(rt);
    const work = previous ? previous.catch(() => {}).then(update) : update();
    this.requestWrites.set(rt, work);
    const finish = () => {
      if (this.requestWrites.get(rt) === work) this.requestWrites.delete(rt);
    };
    void work.then(finish, finish);
    return work;
  }

  private meshQuestionItem(rec: RequestRecord): Item {
    const { body, openedAt } = rec.meshQuestion!;
    return {
      id: rec.itemId, turnId: rec.turnId, kind: "request", status: "inProgress", startedAt: openedAt,
      requestId: rec.requestId, requestKind: "question", state: rec.state, blocking: true, ...body,
      // The tool waiter is installed only after the opening is durable.
      ...(rec.state === "pending" ? { dismissible: false } : {}),
    };
  }

  private journalQuestion(rt: ThreadRuntime, rec: RequestRecord, prerequisite?: Promise<void>): Promise<JournalEntry> {
    return this.appendDurable(rt, { type: "itemStarted", item: this.meshQuestionItem(rec) }, prerequisite);
  }

  private async endMeshQuestion(rt: ThreadRuntime, rec: RequestRecord, interrupted: boolean, toolClosed = false): Promise<void> {
    if (rec.state !== "pending" || !rec.meshQuestion) return;
    if (interrupted && !rec.meshQuestion.answerIntent) await this.setRequestState(rt, rec, "expired", null);
    else if (!rec.meshQuestion.detached || (toolClosed && !rec.providerRequestGone)) {
      await this.editRequests(rt, async () => {
        if (rec.state !== "pending" || !rec.meshQuestion) return;
        const next: RequestRecord = {
          ...rec, meshQuestion: { ...rec.meshQuestion, detached: true },
          ...(toolClosed ? { providerRequestGone: true } : {}),
        };
        await rt.saveRequests(next);
        Object.assign(rec, next);
        if (toolClosed) await this.publishQuestionDismissibility(rt, rec);
      });
    }
    this.questionWaiters.get(rec)?.(null);
  }

  private answerHandoffPending(rt: ThreadRuntime, entry: QueuedEntry): boolean {
    if (!entry.opId || !entry.queueId.startsWith("q_")) return false;
    const request = rt.requests.get(entry.queueId.slice(2));
    const followup = request?.recoveredQuestion?.followup;
    return (followup?.opId === entry.opId && !followup.queued)
      || (request?.state === "pending" && request.meshQuestion?.answerIntent?.opId === entry.opId);
  }

  private resumeMeshAnswers(rt: ThreadRuntime): void {
    if (this.closingRequestStorage) return;
    for (const rec of rt.requests.values()) {
      if (rec.state !== "pending" || !rec.meshQuestion?.answerIntent || this.dismissingQuestions.has(rec)) continue;
      this.trackProviderEvent("delivering a saved mesh answer", this.deliverMeshAnswer(rt, rec).then(waiting => {
        if (waiting) this.notePendingMeshAnswer(rt, rec, waiting);
      }));
    }
  }

  private notePendingMeshAnswer(rt: ThreadRuntime, rec: RequestRecord, reason: string): void {
    if (this.closingRequestStorage || rt.deleted || rec.state !== "pending") return;
    try {
      const offered = rec.meshQuestion?.answerIntent?.liveOffered ? ":offered" : "";
      this.trackProviderEvent("recording a pending mesh answer", this.journalMeshNotice(rt, {
        id: `notice:mesh-answer-pending:${rec.requestId}${offered}`, turnId: rec.turnId,
        kind: "notice", status: "completed", noticeKind: "info", text: reason,
      }));
    } catch (error) {
      this.opts.log(`thread ${rt.id}: could not record why the mesh answer is pending: ${(error as Error).message}`);
    }
  }

  /** Returns the reason a saved answer remains pending, or null after durable handoff. */
  private deliverMeshAnswer(rt: ThreadRuntime, rec: RequestRecord): Promise<string | null> {
    const existing = this.meshAnswerWork.get(rec);
    if (existing) return existing;
    const waiter = this.questionWaiters.get(rec);
    const work = this.applyMeshAnswer(rt, rec).finally(() => {
      this.meshAnswerWork.delete(rec);
      const reattached = this.questionWaiters.get(rec);
      if (reattached && reattached !== waiter) this.resumeMeshAnswers(rt);
    });
    this.meshAnswerWork.set(rec, work);
    return work;
  }

  private async applyMeshAnswer(rt: ThreadRuntime, rec: RequestRecord): Promise<string | null> {
    const question = rec.meshQuestion;
    const intent = question?.answerIntent;
    if (rec.state === "resolved") return null;
    if (this.dismissingQuestions.has(rec)) return "The question is being dismissed.";
    const answer = intent?.resolution.answer;
    if (!question || !intent || !answer || rec.state !== "pending") return "The question is no longer pending.";
    const saved = "Your answer is saved, and the question is still pending.";
    const storage = `${saved} HIRD is recovering pending-work storage.`;
    const closing = `${saved} HIRD is shutting down.`;
    if (this.closingRequestStorage) return closing;
    const receiptId = { thread: threadDirName(rt.id), answer: sha256Hex(JSON.stringify([rec.requestId, intent.opId])) };
    const settleReceived = async () => {
      try {
        if (!this.acknowledgedQuestionAnswers.has(rec)) {
          if (!hasQuestionReceipt(this.opts.home, receiptId)) return undefined;
          await saveQuestionReceipt(this.opts.home, receiptId, this.opts.persistence);
        }
        return await this.commitMeshAnswer(rt, rec, "live") ? null : storage;
      } catch (error) {
        this.opts.log(`thread ${rt.id}: could not read the live answer receipt: ${(error as Error).message}`);
        return `${saved} HIRD could not verify whether the original tool received it.`;
      }
    };
    if (intent.liveOffered) {
      const settled = await settleReceived();
      if (settled !== undefined) return settled;
    }
    const unavailable = () => this.nativeDeleteUnavailable(rt) ?? this.storeAway(rt)
      ?? (rt.deleted || this.retention.deletedNative(rt.record.instance, rt.record.storeKey, rt.record.native, rt.record.createdAt)
        ? "The harness session was removed." : null);
    const unavailableSession = unavailable();
    if (unavailableSession) return `${saved} ${unavailableSession}`;
    if (rt.requestLedgerUnknown || this.requestStorage.has(rt)) return storage;

    const clientId = intent.resolution.clientId;
    const driver = rec.submittedBy ?? (clientId ? { key: clientId, host: intent.resolution.clientHost ?? null } : null);
    const waiter = !question.detached && rt.activeTurn === rec.turnId ? this.questionWaiters.get(rec) : undefined;
    if (waiter) {
      const writer = this.subagentReadOnly(rt) ? this.subagentParent(rt) : rt;
      try { if (writer) this.checkWriter(writer, driver, false, true); }
      catch (error) { return `${saved} ${(error as Error).message}`; }
      let acknowledged!: () => void;
      const receipt = new Promise<void>(resolve => { acknowledged = resolve; });
      waiter({ answer, handoff: {
        begin: () => this.beginMeshAnswerOffer(rt, rec),
        receipt: receiptId,
        acknowledge: () => this.trackProviderEvent("recording a live mesh answer receipt", (async () => {
          try {
            await saveQuestionReceipt(this.opts.home, receiptId, this.opts.persistence);
            this.acknowledgedQuestionAnswers.add(rec);
            if (!this.closingRequestStorage) await this.commitMeshAnswer(rt, rec, "live");
          } finally { acknowledged(); }
        })()),
      } });
      if (await within(receipt, NOW_INTERRUPT_WAIT_MS)) return rec.resolution ? null : storage;
      if (this.closingRequestStorage) return closing;
      const settled = await settleReceived();
      return settled === undefined ? `${saved} HIRD has not received the original tool's acknowledgement.` : settled;
    }

    if (intent.liveOffered) {
      return `${saved} The original tool may have received the answer. HIRD will not send it in a new turn without confirmation.`;
    }

    // Ending the tool normally (for example its deadline) allows the ordinary
    // queued reply. After a crash, require a recorded ending for its turn.
    const completed = this.journalOf(rt).entries().some(({ event }) =>
      event.type === "turnCompleted" && event.turnId === rec.turnId);
    if (!completed && (rec.recoveredPending || !question.detached)) {
      return `${saved} Waiting for the original question to reconnect or its turn to end.`;
    }
    if (this.subagentReadOnly(rt) || rt.record.metadataPending) {
      return `${saved} This thread cannot start a new turn.`;
    }
    if (rt.queueLedgerUnknown) {
      this.watchRequestStorage(rt);
      return storage;
    }
    const provider = this.registry.get(rt.record.instance)?.provider;
    if (!provider?.lookupThread) return `${saved} HIRD could not verify the original harness session.`;
    const lookup = provider.lookupThread(rt.record.native).catch(() => null);
    const current = await within(lookup, NOW_INTERRUPT_WAIT_MS) ? await lookup : null;
    if (current?.native !== rt.record.native) return `${saved} HIRD could not verify the original harness session.`;
    await this.refreshExternal(rt);
    // Another trigger can complete the same answer during the provider read.
    if (rec.state !== "pending") return rec.resolution ? null : "The question is no longer pending.";
    if (this.closingRequestStorage) return closing;
    if (rec.meshQuestion?.answerIntent?.liveOffered) {
      return `${saved} The original tool may have received the answer. HIRD will not send it in a new turn without confirmation.`;
    }
    if (this.questionWaiters.has(rec) && !rec.meshQuestion?.detached && rt.activeTurn === rec.turnId) {
      return `${saved} The original question reconnected.`;
    }
    const changed = unavailable();
    if (changed) return `${saved} ${changed}`;
    if (provider !== this.registry.get(rt.record.instance)?.provider) {
      return `${saved} HIRD could not verify the original harness session.`;
    }
    if (rt.requestLedgerUnknown || rt.queueLedgerUnknown || this.requestStorage.has(rt)) return storage;
    if (this.retentionFencesThread(rt.id)) return `${saved} The thread is reserved by a retention operation.`;
    try { this.checkWriter(rt, driver, false); }
    catch (error) { return `${saved} ${(error as Error).message}`; }

    try {
      const queueId = `q_${rec.requestId}`;
      if (!rt.userQueue.some(entry => entry.queueId === queueId && entry.opId === intent.opId)) {
        const answers = answersByQuestion(question.body, answer);
        const reply = Object.entries(answers).map(([prompt, value]) => `${prompt}\n${value}`).join("\n\n");
        await this.enqueueUser(rt, [{ type: "text", text: `Answers to your questions:\n\n${reply}` }], {}, driver, intent.opId, undefined, queueId);
      }
    } catch (error) {
      this.opts.log(`thread ${rt.id}: could not save the mesh answer in the queue: ${(error as Error).message}`);
      this.watchRequestStorage(rt);
      return storage;
    }
    if (rt.queueLedgerUnknown) {
      this.watchRequestStorage(rt);
      return storage;
    }
    if (!await this.commitMeshAnswer(rt, rec, "followup")) return storage;
    this.pump(rt);
    return null;
  }

  /** Before release the saved answer may take either route after a restart.
   * After release, a missing receipt is uncertain. Only the same call may recover. */
  private beginMeshAnswerOffer(rt: ThreadRuntime, rec: RequestRecord): Promise<boolean> {
    return this.editRequests(rt, async () => {
      const question = rec.meshQuestion;
      const intent = question?.answerIntent;
      if (this.closingRequestStorage || rt.deleted || rec.state !== "pending" || !question || !intent
        || question.detached || rt.activeTurn !== rec.turnId || rt.record.nativeDeleteInterrupted || this.storeAway(rt)
        || this.retention.deletedNative(rt.record.instance, rt.record.storeKey, rt.record.native, rt.record.createdAt)
        || rt.requestLedgerUnknown || this.requestStorage.has(rt)
        || rt.userQueue.some(entry => entry.opId === intent.opId)) return false;
      if (intent.liveOffered) return true;
      const meshQuestion: NonNullable<RequestRecord["meshQuestion"]> = { ...question, answerIntent: { ...intent, liveOffered: true } };
      try {
        await rt.saveRequests({ ...rec, meshQuestion });
        rec.meshQuestion = meshQuestion;
        return !this.closingRequestStorage && !rt.deleted;
      } catch (error) {
        this.opts.log(`thread ${rt.id}: could not record the live answer offer: ${(error as Error).message}`);
        this.watchRequestStorage(rt);
        return false;
      }
    });
  }

  private async commitMeshAnswer(rt: ThreadRuntime, rec: RequestRecord, route: "live" | "followup"): Promise<boolean> {
    if (rec.state === "resolved") return true;
    const question = rec.meshQuestion!;
    const { answerIntent, detached: _detached, ...saved } = question;
    if (rt.deleted || rec.state !== "pending" || !answerIntent || (route === "live" && !answerIntent.liveOffered)) return false;
    const resolution = answerIntent.resolution;
    const meshQuestion = { ...saved, answerOp: answerIntent.opId, ...(route === "followup" ? { detached: true } : {}) };
    try { await this.setRequestState(rt, rec, "resolved", resolution, { meshQuestion }); }
    catch (error) {
      this.opts.log(`thread ${rt.id}: could not commit the saved mesh answer: ${(error as Error).message}`);
      this.watchRequestStorage(rt);
      return false;
    }
    this.acknowledgedQuestionAnswers.delete(rec);
    return true;
  }

  private async enqueueQuestionFollowup(rt: ThreadRuntime, rec: RequestRecord): Promise<void> {
    const question = rec.meshQuestion;
    const opId = question?.followupOp;
    const resolution = rec.resolution;
    if (!question || !opId || !resolution?.answer) return;
    const id = `q_${rec.requestId}`;
    if (!rt.userQueue.some(q => q.queueId === id)) {
      const answers = answersByQuestion(question.body, resolution.answer);
      const reply = Object.entries(answers).map(([text, answer]) => `${text}\n${answer}`).join("\n\n");
      const driver = rec.submittedBy ?? (resolution.clientId ? { key: resolution.clientId, host: resolution.clientHost ?? null } : null);
      await this.enqueueUser(rt, [{ type: "text", text: `Answers to your questions:\n\n${reply}` }], {}, driver, opId, undefined, id);
    }
    // The queue owns delivery only after this recovery marker is cleared.
    await this.editRequests(rt, async () => {
      if (rec.meshQuestion !== question) return;
      const meshQuestion = { ...question, followupOp: undefined };
      await rt.saveRequests({ ...rec, meshQuestion });
      rec.meshQuestion = meshQuestion;
    });
  }

  /** Commit handoff to the ordinary user queue before it can dispatch the answer. */
  private queueRecoveredAnswers(rt: ThreadRuntime): Promise<boolean> {
    return this.editRequests(rt, () => this.commitRecoveredAnswers(rt));
  }

  private async commitRecoveredAnswers(rt: ThreadRuntime): Promise<boolean> {
    for (const rec of rt.requests.values()) {
      const question = rec.recoveredQuestion;
      const followup = question?.followup;
      const resolution = rec.resolution;
      if (!question?.body || !followup || followup.queued || resolution?.answer?.requestKind !== "question" || rec.state !== "resolved") continue;
      if (rt.record.nativeDeleteInterrupted) return false;
      if (rt.requestLedgerUnknown || rt.queueLedgerUnknown || this.requestStorage.has(rt)) {
        this.watchRequestStorage(rt);
        return false;
      }
      const queueId = `q_${rec.requestId}`;
      try {
        if (!rt.userQueue.some(entry => entry.queueId === queueId)) {
          const answers = resolution.answer.answers;
          const lines = question.body.questions.map(({ id, text }) => {
            const answer = answers[id]!;
            const content = [...(answer.selected ?? []), ...(answer.other ? [answer.other] : [])].join(", ");
            return `${text}\n${content}`;
          }).join("\n\n");
          const driver = rec.submittedBy ?? (resolution.clientId ? { key: resolution.clientId, host: resolution.clientHost ?? null } : null);
          const text = `Answer to the question from the previous turn:\n\n${lines}`;
          await this.enqueueUser(rt, [{ type: "text", text }], {}, driver, followup.opId, undefined, queueId);
        }
        const next: RequestRecord = { ...rec, recoveredQuestion: { ...question, followup: { ...followup, queued: true } } };
        await rt.saveRequests(next);
        Object.assign(rec, next);
      } catch (error) {
        this.opts.log(`thread ${rt.id}: could not queue the recovered answer: ${(error as Error).message}`);
        this.watchRequestStorage(rt);
        return false;
      }
      if (rt.requestLedgerUnknown || rt.queueLedgerUnknown) {
        this.watchRequestStorage(rt);
        return false;
      }
    }
    return true;
  }

  /**
   * Whether hirdd answers this request itself (P342), and with what: only a tool approval, only
   * while the thread's mode — as the provider says the harness was in when it asked — is in the
   * `fullAccess` tier (P437; a mode without a tier: one the provider marks `skipsApprovals`),
   * never one the user's own rule forced, never in a thread another program holds. Questions, forms, logins and mesh permissions always reach the user.
   */
  private automaticApproval(rt: ThreadRuntime, req: RaisedRequest, modeId: string | null, userRule: string | null): { answer: RequestResponse; automatic: AutomaticResolution } | null {
    if (req.requestKind !== "approval" || req.approvalKind === "workerPlanExit" || !modeId || userRule) return null;
    const descriptor = this.registry.get(rt.record.instance)?.descriptor;
    const mode = [...(rt.effective?.modes ?? []), ...(descriptor?.modes ?? [])].find((m) => m.id === modeId);
    if (!mode || !neverAsks(mode)) return null;
    const writer = this.subagentReadOnly(rt) ? this.subagentParent(rt) : rt;
    if (writer?.external.external) return null;
    // The narrowest grant on offer: allow once, else for the session; never "always".
    const decisions = req.decisions ?? [];
    const pick = decisions.find((d) => d.kind === "allow") ?? decisions.find((d) => d.kind === "allowSession");
    if (!pick) return null;
    return { answer: { requestKind: "approval", decision: pick.id }, automatic: { mode: mode.id, ...(mode.displayName ? { modeName: mode.displayName } : {}) } };
  }

  /**
   * Hands hirdd's own answer to a tool approval to the harness (P342); the request is already
   * journaled `submitted` by hirdd. The harness's confirmation records it resolved `by: hirdd`.
   * An answer that may have reached the harness remains uncertain until it confirms.
   */
  private approveAutomatically(rt: ThreadRuntime, rec: RequestRecord, answer: RequestResponse, source?: HarnessProvider | null): void {
    this.updateIndex(rt);
    this.activity.emit();
    this.trackProviderEvent(`automatic approval of ${rec.requestId}`, this.dispatchAutomatic(rt, rec, answer, source).then(() => {}));
  }

  private async dispatchAutomatic(rt: ThreadRuntime, rec: RequestRecord, answer: RequestResponse, source?: HarnessProvider | null): Promise<Error | undefined> {
    try {
      if (this.admissionStopped || !source || this.provider(rt) !== source) throw new GenerationClosed("automatic approval source");
    } catch (e) {
      return await this.automaticFailed(rt, rec, (e as Error).message, true) ? undefined : e as Error;
    }
    let responding: Promise<void>;
    try {
      responding = source.respond(rt.record.native, rec.requestId, answer);
    } catch (e) {
      return await this.automaticFailed(rt, rec, (e as Error).message, e instanceof GenerationClosed) ? undefined : e as Error;
    }
    try { await responding; }
    catch (e) { return await this.automaticFailed(rt, rec, (e as Error).message) ? undefined : e as Error; }
  }

  private async automaticFailed(rt: ThreadRuntime, rec: RequestRecord, why: string, neverSent = false): Promise<boolean> {
    if (await this.confirmedAnswer(rec)) return true;
    if (neverSent) {
      await this.setRequestState(rt, rec, "pending", null, { automatic: undefined });
      if (rec.state === "pending") this.mesh?.requestRaised(rt, rec);
    } else {
      await this.setRequestState(rt, rec, "unknown", null);
    }
    if (await this.confirmedAnswer(rec)) return true;
    this.opts.log(`automatic approval of ${rec.requestId} in ${rt.id}: ${why} (${rec.state})`);
    return false;
  }

  private async confirmedAnswer(rec: RequestRecord): Promise<boolean> {
    await this.requestConfirmations.get(rec);
    return rec.state === "resolved";
  }

  /** Records the answer to a request hirdd raised itself. */
  resolveOwnRequest(rt: ThreadRuntime, rec: RequestRecord, answer: RequestResponse, client: ClientLink | null,
    changes?: Partial<RequestRecord>, permission?: Omit<MeshPermissionDecision, "resolution">): Promise<void> {
    const resolution: RequestResolution = { by: client ? "client" : "elsewhere", at: nowIso(), answer };
    if (client) {
      resolution.clientId = client.key;
      if (client.host) resolution.clientHost = client.host;
    }
    if (permission) changes = { ...changes, permissionDecision: { ...permission, resolution } };
    return this.setRequestState(rt, rec, "resolved", resolution, changes, true);
  }

  /**
   * Starts a thread for an agent (`spawn_thread`): no client drives it, its first turn has
   * origin `mesh`, and it starts in the mode the mesh chose from its parent's (D146), or in the
   * harness's default mode when none is given (no mode is sent).
   */
  async startThreadForAgent(p: {
    instance: string;
    cwd: string;
    model?: string | null;
    effort?: string | null;
    /** The mode to start in (D146: the mesh's choice); null: the harness's default. */
    mode?: string | null;
    title: string;
    parts: InputPart[];
    journalItems: Item[];
    mesh: MeshInputMessage[];
    spawnedBy?: string;
    resourceIncident?: string;
    /** Resolved by the local mesh attachment. A caller on another target has no local runtime. */
    parent?: ThreadRuntime | null;
    /** Records the mesh relationship before buffered provider events are published. */
    onStarted?: (rt: ThreadRuntime, turnId: TurnId) => void | Promise<void>;
    agents?: ThreadRecord["agents"] | null;
  }): Promise<{ threadId: string; turnId: TurnId }> {
    const { instance, provider } = this.registry.usable(p.instance);
    if (!fs.existsSync(p.cwd) || !fs.statSync(p.cwd).isDirectory()) throw rpc("invalid_params", `the working directory ${p.cwd} does not exist on this target`);
    this.checkModelEnabled(instance, p.model);
    this.checkModel(instance.descriptor, p.model);
    const uploadsKey = `spawn:${randomId("s", 12)}`;
    const origin = p.resourceIncident ? "hird" : "mesh";
    // On the wire this is an attributed mesh frame, not the separate "mode changed"
    // provider continuation used by an existing HIRD-owned conversation.
    const input = await this.buildInput(uploadsKey, p.parts, "mesh");
    input.mesh = p.mesh;
    // Only a folder of a user's project: an agent's arbitrary path keeps the harness's behaviour.
    const trusted = await this.trustProjectFolder(instance, p.cwd);
    const key = instance.config.id;
    this.pendingStarts.set(key, (this.pendingStarts.get(key) ?? 0) + 1);
    let started: { thread: NativeId; turn: TurnId };
    let advertisedModel: ModelId | null;
    let launchStoreKey: string | null | undefined;
    try {
      const { beforeFirstPrompt, storeKey } = await this.firstPromptLaunch(instance, provider, p.parent);
      launchStoreKey = storeKey;
      const model = this.newThreadModel(instance, p.model);
      advertisedModel = model ?? instance.descriptor.models?.find((m) => m.isDefault)?.id ?? null;
      started = await provider.startThread({
        cwd: p.cwd, model, effort: p.effort ?? null, mode: p.mode ?? null,
        ...(p.spawnedBy ? { spawnedBy: p.spawnedBy } : {}),
        ...(beforeFirstPrompt ? { beforeFirstPrompt } : {}),
      }, input);
    } catch (e) {
      this.finishPendingStart(key);
      if (e instanceof NotActed) throw e.error;
      if (e instanceof InputOutcomeUnknown) {
        throw rpc("outcome_unknown", `${e.message} Check whether the worker started before trying again.`);
      }
      throw rpc("provider_unavailable", `${instance.descriptor.displayName} could not start the thread: ${(e as Error).message}`);
    }
    const rt = await this.recordAcceptedConversation(
      instance,
      started.thread,
      {
        cwd: p.cwd,
        originKind: "hird",
        title: p.title,
        preview: "",
        model: advertisedModel,
        uploadsKey,
        spawnedBy: p.spawnedBy,
        ...(p.resourceIncident ? { resourceIncident: p.resourceIncident, titleOverride: p.title,
          ...(p.mode ? { selectedMode: p.mode } : {}) } : {}),
        ...(p.agents ? { agents: p.agents } : {}),
      },
      true,
      launchStoreKey,
    );
    await this.finishAcceptedStart(key, rt, async () => {
      try {
        await p.onStarted?.(rt, started.turn);
      } finally {
        await this.turnBegan(rt, started.turn, origin, p.parts, null, p.journalItems);
      }
      this.trustNotice(rt, trusted);
    });
    return { threadId: rt.id, turnId: started.turn };
  }

  private async firstPromptLaunch(
    instance: Instance, provider: HarnessProvider, parent?: ThreadRuntime | null,
  ): Promise<{ beforeFirstPrompt?: StartThreadParams["beforeFirstPrompt"]; storeKey?: string | null }> {
    const hook = loadLaunchHook(this.opts.home, this.opts.env, parent ? "worker.beforeFirstPrompt" : "thread.beforeFirstPrompt");
    if (!hook) return {};
    const storeKey = instance.descriptor.store.key ?? null;
    let parentRef: LaunchIdentity | undefined;
    if (parent) {
      const source = this.provider(parent);
      if (!source.workerSessionId || !provider.workerSessionId) {
        throw new Error("The configured worker launch hook needs session identities from both providers.");
      }
      const sessionId = await source.workerSessionId(parent.record.native);
      parentRef = {
        harness: parent.record.kind, instanceId: parent.record.instance,
        hirdThreadId: parent.id, nativeThreadId: parent.record.native,
        ...(sessionId === parent.record.native ? {} : { sessionId }),
      };
    } else if (!provider.workerSessionId) {
      throw new Error("The configured thread launch hook needs a session identity from the provider.");
    }
    return {
      storeKey,
      beforeFirstPrompt: (nativeThreadId, sessionId) => {
        const legacyId = threadIdFor(instance.config.kind, storeKey, instance.config.id, nativeThreadId);
        const thread: LaunchIdentity = {
          harness: instance.config.kind, instanceId: instance.config.id,
          hirdThreadId: this.boundThread(legacyId)?.id ?? createdThreadId(legacyId),
          nativeThreadId,
          ...(sessionId === nativeThreadId ? {} : { sessionId }),
        };
        return hook(parentRef ? { event: "worker.beforeFirstPrompt", parent: parentRef, child: thread }
          : { event: "thread.beforeFirstPrompt", thread });
      },
    };
  }

  /** Interrupts a thread's running turn on an agent's behalf (`stop_thread`, own workers only). */
  async interruptForAgent(threadId: string): Promise<boolean> {
    const rt = await this.requireThread(threadId);
    const turn = rt.activeTurn;
    if (!turn) return false;
    await this.provider(rt).interrupt(rt.record.native, turn);
    if (rt.activeTurn === turn) void this.endIfLost(rt, turn);
    return true;
  }

  /** Whether the thread is idle and not known to be held elsewhere (no harness round trip). */
  dispatchableNow(rt: ThreadRuntime, allowPausedQueue = false): boolean {
    const queueAvailable = rt.userQueue.length === 0 || (allowPausedQueue && rt.queuePaused);
    return rt.canDispatch() && rt.queue.length === 0 && queueAvailable && rt.pendingRequestCount() === 0;
  }

  /** Asks the provider who holds the thread (public for the mesh). */
  async checkExternal(threadId: string): Promise<ExternalControl> {
    return this.refreshExternal(await this.requireThread(threadId));
  }

  // ── Turn control ───────────────────────────────────────────────────────────────────────

  async threadWakeStop(threadId: string, wakeId: string, opId: string): Promise<Record<string, never>> {
    return this.ops.run(METHODS.THREAD_WAKE_STOP, opId, async () => {
      this.mesh?.cancelWake?.(await this.requireThread(threadId), wakeId);
      return {};
    });
  }

  async turnInterrupt(client: ClientLink, p: TurnInterruptParams): Promise<void> {
    const received = performance.now();
    const rt = await this.requireThread(p.threadId);
    if (!rt.activeTurn || rt.activeTurn !== p.turnId) {
      throw rpc("turn_mismatch", `turn ${String(p.turnId)} is not the running turn`, rt.activeTurn ? { activeTurn: rt.activeTurn } : undefined);
    }
    this.checkWriter(rt, client, false);
    this.mesh?.cancelWake?.(rt);
    if (p.hold === true && !rt.record.hold) await this.setHold(rt, { label: "the user", at: nowIso() });
    const provider = this.provider(rt);
    recordTime("stop dispatch to provider invocation", received);
    const invoked = performance.now();
    this.stopTimings.set(rt, { turn: p.turnId, invoked });
    try {
      await provider.interrupt(rt.record.native, p.turnId);
    } finally {
      recordTime("stop provider invocation to RPC outcome", invoked);
    }
    if (rt.activeTurn === p.turnId) void this.endIfLost(rt, p.turnId);
  }

  /** After a Stop the turn has not answered: once it has had its time, is it running at all? */
  private async endIfLost(rt: ThreadRuntime, turn: TurnId): Promise<void> {
    const deadline = Date.now() + NOW_INTERRUPT_WAIT_MS;
    while (rt.activeTurn === turn && Date.now() < deadline) await sleepMs(50);
    if (this.closing || rt.activeTurn !== turn) return;
    await this.endLostTurn(rt, turn, NOW_INTERRUPT_WAIT_MS).catch(() => false);
    if (!this.closing && rt.activeTurn === turn && !rt.deleted) this.noticeItem(rt, "warning", "HIRD could not confirm that the turn ended after Stop. It remains open.");
  }

  private steeredMessage(turnId: TurnId, parts: InputPart[], opId?: string, source?: MessageSource): Item {
    const at = nowIso();
    return {
      id: `user:steer:${randomId("", 8)}`, turnId, status: "completed", kind: "userMessage", parts,
      startedAt: at, completedAt: at, ...(opId ? { opId } : {}), ...(source ? { sentFrom: source } : {}),
    };
  }

  async turnSteer(client: ClientLink, p: TurnSteerParams, source?: MessageSource): Promise<void> {
    await this.ops.run("turn/steer", p.opId, async () => {
      const rt = await this.findThread(p.threadId);
      if (!rt || rt.deleted) throw notActed("thread_not_found", `no thread ${String(p.threadId)} on this target`);
      await this.refreshExternal(rt);
      this.checkWriter(rt, client, true);
      if (rt.compactDriver) throw notActed("turn_in_progress", "context is being compacted");
      const away = this.storeAway(rt);
      if (away) throw notActed("provider_unavailable", away);
      const provider = this.registry.get(rt.record.instance)?.provider;
      const eff = rt.effective ?? (await this.computeEffective(rt));
      if (!provider?.steer || !(eff.capabilities ?? []).includes("steer")) throw notActed("capability_missing", "this thread cannot be steered");
      if (!rt.activeTurn || rt.activeTurn !== p.turnId) {
        throw notActed("turn_mismatch", `turn ${String(p.turnId)} is not the running turn`, rt.activeTurn ? { activeTurn: rt.activeTurn } : undefined);
      }
      const parts = this.validateParts(p.input, eff.imageInput);
      await this.mesh?.humanInput?.(rt);
      const input = await this.buildInput(rt.uploadsKey, parts, "user", true);
      if (rt.activeTurn !== p.turnId) throw notActed("turn_mismatch", `turn ${String(p.turnId)} is not the running turn`);
      await provider.steer(rt.record.native, p.turnId, input);
      const item = this.steeredMessage(p.turnId, parts, p.opId, source);
      try {
        await Promise.all([
          this.appendDurable(rt, { type: "itemStarted", item }),
          this.appendDurable(rt, { type: "itemCompleted", item }),
        ]);
      } catch (error) {
        throw rpc("outcome_unknown", `The harness took the input but HIRD could not publish its transcript: ${error}`);
      }
      return {};
    });
  }

  // ── Requests ───────────────────────────────────────────────────────────────────────────

  private redact(rec: RequestRecord, response: RequestResponse | null | undefined): RequestResponse | null {
    if (!response) return null;
    if (response.requestKind !== "question" || rec.secretQuestions.length === 0) return clone(response);
    const out = clone(response);
    for (const q of rec.secretQuestions) if (out.answers[q]) out.answers[q] = { redacted: true };
    return out;
  }

  private setRequestState(rt: ThreadRuntime, rec: RequestRecord, state: RequestRecord["state"], resolution: RequestResolution | null,
    changes?: Partial<RequestRecord>, mustBePending = false, admission?: InputAdmission): Promise<void> {
    return this.editRequests(rt, async () => {
      if (rec.dismissStop && rec.state === "pending") {
        if (mustBePending) throw notActed("request_not_pending", "The user already chose not to answer this question.");
        return;
      }
      if (mustBePending && rec.state !== "pending") throw notActed("request_not_pending", `the request is ${rec.state}`, { state: rec.state });
      // Decide using the state after all earlier request writes finished. In particular, a
      // transport error parked behind a confirmed answer cannot undo that answer.
      if (rec.state === "resolved" || rec.state === "dismissed" || rec.state === state) return;
      if ((state === "pending" || state === "unknown") && (rec.state !== "submitted" || this.requestConfirmations.has(rec))) return;
      if (state === "expired" && ((rec.state !== "pending" && rec.state !== "submitted") || rec.meshQuestion?.answerIntent)) return;
      const next = { ...rec, ...changes, state, resolution: resolution ?? undefined };
      const event: ThreadEvent = { type: "requestChanged", itemId: rec.itemId, requestId: rec.requestId, state,
        ...(resolution ? { resolution } : {}) };
      const permission = changes?.permissionDecision;
      if (permission) {
        await this.appendDurable(rt, event, rt.saveRequests({ ...rec, permissionDecision: permission }), undefined, async () => {
          // The journal now proves exactly which decision is recoverable. Finish the two
          // named stores before either the request resolution or the effective grant escapes.
          await rt.saveRequests(next);
          await this.mesh?.applyPermissionDecision?.(rt, permission);
          Object.assign(rec, next);
        }, admission);
      } else {
        const observed = state === "resolved" || state === "expired";
        if (observed) await this.saveObservedRequest(rt, next);
        await this.appendDurable(rt, event, observed ? undefined : rt.saveRequests(next), undefined, undefined, admission);
        Object.assign(rec, next);
      }
      this.updateIndex(rt);
      this.activity.emit();
      if (rt.pendingRequestCount() === 0) this.mesh?.holdReleased?.(rt);
    });
  }

  private watchRequestStorage(rt: ThreadRuntime) {
    const existing = this.requestStorage.get(rt);
    if (existing) return existing;
    const repair: NonNullable<ReturnType<typeof this.requestStorage.get>> = {};
    this.requestStorage.set(rt, repair);
    this.requestStorageNotice(rt, "Request storage is stalled. HIRD will keep the request and retry saving it.");
    for (const read of this.projectionReaders.get(rt) ?? []) read();
    this.scheduleRequestStorageRetry();
    return repair;
  }

  private requestStorageNotice(rt: ThreadRuntime, message: string, kind: "warning" | "info" = "warning"): void {
    try { this.noticeItem(rt, kind, message); }
    catch (error) { this.opts.log(`thread ${rt.id}: ${message} ${(error as Error).message}`); }
    this.updateIndex(rt);
    this.activity.emit();
  }

  private scheduleRequestStorageRetry(): void {
    if (this.requestStorageTimer || this.closingRequestStorage || !this.requestStorage.size) return;
    this.requestStorageTimer = setTimeout(() => {
      this.requestStorageTimer = undefined;
      this.trackProviderEvent("request storage recovery", this.retryRequestStorage());
    }, REQUEST_STORAGE_RETRY_MS);
    this.requestStorageTimer.unref();
  }

  /** An observed provider event retains its input charge until a copy is durable. */
  private async saveObservedRequest(rt: ThreadRuntime, rec: RequestRecord): Promise<void> {
    try { await rt.saveRequests(rec); }
    catch {
      const repair = this.watchRequestStorage(rt);
      try { rt.spillRequest(rec); }
      catch (error) {
        if (this.closingRequestStorage) throw error;
        await new Promise<void>((resolve, reject) => { repair.pending = { record: rec, resolve, reject }; });
      }
    }
  }

  private retryRequestStorage(): Promise<void> {
    return this.requestStorageWork ??= (async () => {
      for (const [rt, repair] of [...this.requestStorage]) {
        const pending = repair.pending;
        if (rt.deleted) {
          pending?.reject(new Error("thread was removed"));
          this.requestStorage.delete(rt);
          continue;
        }
        if (pending) {
          try {
            try { await rt.saveRequests(pending.record); }
            catch { rt.spillRequest(pending.record); }
            repair.pending = undefined;
            pending.resolve();
          } catch (error) {
            if (this.closingRequestStorage) {
              repair.pending = undefined;
              pending.reject(error);
            }
          }
        } else if (!this.requestWrites.has(rt)) {
          rt.retryRequestLedger();
          await this.recoverQuestionDismissals(rt);
          if (rt.queueLedgerUnknown) await this.editQueue(rt, async () => { rt.loadQueue(); });
        }
        if (!repair.pending && !rt.requestLedgerUnknown && !rt.hasSpilledRequests && !rt.queueLedgerUnknown) {
          this.requestStorage.delete(rt);
          if (this.hasProviderGap(rt) || rt.journal?.complete === false) rt.projection = null;
          this.requestStorageNotice(rt, "Request storage recovered.", "info");
          if (!this.closingRequestStorage) {
            this.resumeMeshAnswers(rt);
            if (rt.pendingRequestCount() === 0 && rt.canDispatch() && await this.queueRecoveredAnswers(rt)) this.afterIdle(rt);
          }
        }
      }
    })().finally(() => {
      this.requestStorageWork = undefined;
      this.scheduleRequestStorageRetry();
    });
  }

  private isQuestion(rec: RequestRecord): boolean {
    return rec.requestKind === "question" || rec.requestKind === "form";
  }

  private composerBlockedByRequest(rt: ThreadRuntime): boolean {
    // Questions, forms, a browser permission and a schedule proposal leave the composer free (P600, P627, P680).
    return [...rt.requests.values()].some(r => r.state === "pending" && !this.isQuestion(r) && r.requestKind !== "browserPermission" && r.requestKind !== "scheduleProposal" && r.requestKind !== "dashboardAccess");
  }

  /** No negative lookup of an unhydrated provider session proves a lost request. */
  private questionDismissal(rt: ThreadRuntime, rec: RequestRecord): QuestionDismissal | null {
    if (rec.state !== "pending" || !this.isQuestion(rec) || rec.dismissStop) return null;
    const provider = !this.storeAway(rt) && !this.nativeDeleteUnavailable(rt)
      ? this.registry.get(rt.record.instance)?.provider : undefined;
    const decline = provider?.questionDecline?.(rt.record.native, rec.requestId);
    if (decline) return { kind: "decline", send: decline };
    if (rec.meshQuestion && !rec.meshQuestion.detached && rt.activeTurn === rec.turnId) {
      const waiter = this.questionWaiters.get(rec);
      if (waiter) return { kind: "decline", send: () => this.questionWaiters.get(rec)?.(null) };
    }
    if (rec.turnId && rt.activeTurn === rec.turnId && !this.subagentReadOnly(rt)
      && provider?.questionDismissStopsTurn?.(rt.record.native, rec.requestId, rec.turnId)) {
      return { kind: "stop", turnId: rec.turnId };
    }
    if (provider?.hasPendingRequest?.(rt.record.native, rec.requestId)) return null;
    const removed = rt.record.nativeDeleteInterrupted === "removed" || rt.record.nativeDeleteInterrupted === "reported";
    if (rec.providerRequestGone || rec.recoveredQuestion?.detached || removed) return { kind: "local" };
    if (!rec.turnId) return null;
    const entries = this.journalOf(rt).entries();
    const opened = entries.findIndex(({ event }) => event.type === "itemStarted" && event.item.id === rec.itemId);
    const ended = entries.some(({ event }) => event.type === "turnCompleted" && event.turnId === rec.turnId);
    // A later top-level turn proves that a HIRD tool bound to the old turn
    // cannot reconnect, even if that turn's completion did not reach the log.
    const superseded = rec.meshQuestion && opened >= 0 && rt.activeTurn !== rec.turnId
      && entries.some(({ event }, at) => at > opened && event.type === "turnStarted" && event.turnId !== rec.turnId);
    return ended || superseded ? { kind: "local" } : null;
  }

  private dismissedQuestion(rec: RequestRecord, resolution: RequestResolution): RequestRecord {
    const q = rec.meshQuestion;
    const next: RequestRecord = { ...rec, state: "dismissed", resolution, submittedBy: undefined };
    if (q) next.meshQuestion = { ...q, answerIntent: undefined, answerOp: q.answerIntent?.opId, followupOp: undefined };
    return next;
  }

  /** The journal is the decision of record if a crash preceded the ledger rewrite.
   * Never replay the provider decline: there is no durable acknowledgement of its delivery. */
  private async recoverQuestionDismissals(rt: ThreadRuntime): Promise<void> {
    // Only a pending question can change; do not read the journal of a thread with none.
    if (![...rt.requests.values()].some((rec) => rec.state === "pending" && this.isQuestion(rec))) return;
    for (const { event, meta } of this.journalOf(rt).entries()) {
      if (event.type === "requestChanged" && meta?.dismissStop) {
        const rec = rt.requests.get(event.requestId);
        const stop = meta.dismissStop;
        if (rec?.state === "pending" && this.isQuestion(rec) && !rec.dismissStop && rec.turnId === stop.turnId) {
          const next = { ...rec, dismissStop: stop };
          await rt.saveRequests(next);
          Object.assign(rec, next);
        }
      }
      const change = event.type === "requestChanged" ? event
        : event.type === "itemCompleted" && event.item.kind === "request" ? event.item : null;
      if (change?.state !== "dismissed" || !change.resolution) continue;
      const rec = rt.requests.get(change.requestId);
      if (rec?.state !== "pending" || !this.isQuestion(rec)) continue;
      const next = this.dismissedQuestion(rec, change.resolution);
      // Called by storage recovery itself, so do not wait for another recovery
      // pass from inside this one.
      await rt.saveRequests(next);
      Object.assign(rec, next);
    }
  }

  /** Called with the request write lane held. */
  private async settleQuestionDismissal(rt: ThreadRuntime, rec: RequestRecord, resolution: RequestResolution): Promise<void> {
    const next = this.dismissedQuestion(rec, resolution);
    const journal = this.journalOf(rt);
    const journalItem = journal.itemStateAt(rec.itemId, journal.headSeq);
    const opening = journalItem ?? this.requestCardFromLedger(rec);
    if (opening?.kind !== "request") throw notActed("pending_work_unknown", "HIRD could not read the saved question.");
    const event: ThreadEvent = !journalItem || journal.hasRetainedRequest(rec.itemId)
      ? { type: "itemCompleted", item: { ...opening, state: "dismissed", status: "completed", dismissible: undefined, dismissStopsTurn: undefined, resolution } }
      : { type: "requestChanged", requestId: rec.requestId, itemId: rec.itemId, state: "dismissed", resolution };
    this.dismissingQuestions.add(rec);
    try {
      await this.appendDurable(rt, event, undefined, undefined, async () => {
        await this.saveObservedRequest(rt, next);
        Object.assign(rec, next);
      });
    } finally {
      this.dismissingQuestions.delete(rec);
    }
  }

  private async settleStoppedQuestionDismissals(rt: ThreadRuntime, turnId: TurnId): Promise<void> {
    if (![...rt.requests.values()].some(rec => rec.state === "pending" && rec.dismissStop?.turnId === turnId)) return;
    await this.editRequests(rt, async () => {
      for (const rec of rt.requests.values()) {
        if (rec.state === "pending" && rec.dismissStop?.turnId === turnId) {
          await this.settleQuestionDismissal(rt, rec, rec.dismissStop.resolution);
        }
      }
    });
  }

  /** There is only one current turn in the same provider conversation. */
  private async settleSupersededQuestionDismissals(rt: ThreadRuntime, currentTurn: TurnId): Promise<void> {
    const superseded = new Set([...rt.requests.values()].flatMap(rec =>
      rec.state === "pending" && rec.dismissStop && rec.dismissStop.turnId !== currentTurn ? [rec.dismissStop.turnId] : []));
    for (const turnId of superseded) await this.settleStoppedQuestionDismissals(rt, turnId);
  }

  async requestDismiss(client: ClientLink, p: RequestDismissParams): Promise<void> {
    await this.ops.run("request/dismiss", p.opId, async () => {
      const rt = await this.findThread(p.threadId);
      if (!rt || rt.deleted) throw notActed("thread_not_found", "This thread is no longer available.");
      // Mirror request/respond: a worker question is controlled by whoever may write to its parent.
      const writer = this.subagentReadOnly(rt) ? this.subagentParent(rt) : rt;
      if (writer) await this.refreshExternal(writer);
      const identity = { opId: p.opId, threadId: rt.id };
      const plan = await this.editRequests(rt, async () => {
        if (writer) this.checkWriter(writer, client, true, true);
        if (rt.requestLedgerUnknown || this.requestStorage.has(rt)) {
          throw notActed("pending_work_unknown", "HIRD is recovering the saved request. Try again after storage recovers.");
        }
        const rec = rt.requests.get(p.requestId);
        if (!rec || !this.isQuestion(rec) || rec.state !== "pending" || rec.dismissStop) {
          throw notActed("request_not_pending", "This question or form is no longer awaiting a decision.");
        }
        const available = this.questionDismissal(rt, rec);
        if (!available) throw notActed("capability_missing", "The original question may still be active but HIRD cannot decline it there.");
        if (available.kind === "stop" && p.stopTurnId !== available.turnId) {
          throw notActed("turn_mismatch", "Dismissing this question would stop its turn. Confirm that before continuing.");
        }
        if (rec.meshQuestion?.answerIntent && (this.meshAnswerWork.has(rec) || rt.queueLedgerUnknown
          || rt.userQueue.some(entry => entry.queueId === `q_${rec.requestId}`))) {
          throw notActed("question_pending", "HIRD is checking the saved answer's handoff. No dismissal was sent.");
        }
        const intent = rec.meshQuestion?.answerIntent;
        if (intent?.liveOffered && (this.acknowledgedQuestionAnswers.has(rec) || hasQuestionReceipt(this.opts.home, {
          thread: threadDirName(rt.id), answer: sha256Hex(JSON.stringify([rec.requestId, intent.opId])),
        }))) throw notActed("request_not_pending", "The original tool already acknowledged the saved answer.");
        const resolution: RequestResolution = { by: "client", at: nowIso(), clientId: client.key, ...(client.host ? { clientHost: client.host } : {}) };
        const stopAlreadyRequested = available.kind === "stop" && [...rt.requests.values()]
          .some(r => r.state === "pending" && r.dismissStop?.turnId === available.turnId);
        try {
          if (available.kind === "stop") {
            const dismissStop: QuestionDismissStop = { opId: p.opId, turnId: available.turnId, resolution };
            const next: RequestRecord = { ...rec, dismissStop };
            await this.appendDurable(rt, {
              type: "requestChanged", requestId: rec.requestId, itemId: rec.itemId, state: "pending",
              dismissible: false, dismissStopsTurn: true,
            }, undefined, { dismissStop }, async () => {
              await this.saveObservedRequest(rt, next);
              Object.assign(rec, next);
            });
          } else {
            await this.settleQuestionDismissal(rt, rec, resolution);
          }
        } catch (error) {
          if (error instanceof NotActed) throw error;
          throw rpc("outcome_unknown", "HIRD could not verify that the dismissal was recorded. It will not send it again.", identity);
        }
        return { available, rec, stopAlreadyRequested };
      });
      const { available, rec, stopAlreadyRequested } = plan;
      let declineReceipt: Promise<boolean> | undefined;
      if (available.kind === "stop") {
        const turnId = available.turnId;
        // A provider completion can beat the handoff. Stop always fences to
        // the exact confirmed turn, and the journal ending, not the RPC ack,
        // is what settles the card.
        if (this.turnEndingJournaled(rt, turnId)) await this.settleStoppedQuestionDismissals(rt, turnId);
        else if (!stopAlreadyRequested) {
          try { await this.turnInterrupt(client, { threadId: rt.id, turnId }); }
          catch { /* A simultaneous or uncertain ending still settles through the journal. */ }
        }
        const deadline = Date.now() + NOW_INTERRUPT_WAIT_MS;
        while (rec.state === "pending" && Date.now() < deadline) await sleepMs(25);
        if (rec.state !== "dismissed") {
          throw rpc("outcome_unknown", "HIRD recorded that you declined, but could not confirm that the asking turn stopped. It will not stop the turn again automatically.", identity);
        }
      } else if (available.kind === "decline") {
        try { declineReceipt = Promise.resolve(available.send()).then(() => true, () => false); }
        catch { declineReceipt = Promise.resolve(false); }
      }
      this.updateIndex(rt);
      this.activity.emit();
      if (!rt.pendingRequestCount()) this.mesh?.holdReleased?.(rt);
      if (rt.canDispatch()) this.afterIdle(rt);
      if (declineReceipt && !await declineReceipt) {
        throw rpc("outcome_unknown", "Your dismissal was recorded. HIRD could not confirm delivery to the harness and will not send it again.", identity);
      }
      return {};
    });
  }

  private turnEndingJournaled(rt: ThreadRuntime, turnId: TurnId): boolean {
    return this.journalOf(rt).entries().some(({ event }) => event.type === "turnCompleted" && event.turnId === turnId);
  }

  /** Called only through the mesh after verifying the direct parent on this daemon. */
  async decideWorkerPlan(rt: ThreadRuntime, requestId: string, opId: string, proceed: boolean): Promise<void> {
    await this.ops.run("mesh/workerPlanExit", opId, async () => {
      const rec = rt.requests.get(requestId);
      const body = rec?.raised?.request;
      if (!rec || body?.requestKind !== "approval" || body.approvalKind !== "workerPlanExit") {
        throw notActed("policy_denied", "This is not a delegated worker plan exit.");
      }
      if (rec.state !== "pending" || rt.turnOrigin !== "mesh" || !rec.turnId || rec.turnId !== rt.activeTurn) {
        throw notActed("request_not_pending", "The worker's plan exit is no longer pending.");
      }
      if (rt.deleted || rt.record.archived || rt.requestLedgerUnknown || this.requestStorage.has(rt) ||
          this.requestProtectedByDelete(rt.id) || rt.external.external) {
        throw notActed("policy_denied", "HIRD cannot safely answer this worker's plan exit.");
      }
      const provider = this.provider(rt);
      if (provider.hasPendingRequest?.(rt.record.native, requestId) !== true) {
        throw notActed("provider_unavailable", "The original plan-exit prompt is no longer live.");
      }
      const answer: RequestResponse = proceed ? { requestKind: "approval", decision: "allow" }
        : { requestKind: "approval", decision: "deny", reason: "Your parent agent asked you to keep planning." };
      await this.setRequestState(rt, rec, "submitted", { by: "parent", answer, at: nowIso() }, undefined, true);
      try {
        await provider.respond(rt.record.native, requestId, answer);
        await this.requestConfirmations.get(rec);
      } catch (e) {
        if (await this.confirmedAnswer(rec)) return {};
        await this.setRequestState(rt, rec, "unknown", null);
        throw rpc("outcome_unknown", `The harness did not confirm the plan decision: ${(e as Error).message}`);
      }
      return {};
    });
  }

  async requestRespond(client: ClientLink, p: RequestRespondParams, source?: MessageSource): Promise<void> {
    const approvalAt = p.response?.requestKind === "approval" ? performance.now() : undefined;
    await this.ops.run("request/respond", p.opId, async () => {
      if (this.channels.isDialogId(p.requestId)) {
        if (typeof p.threadId !== "string") throw notActed("invalid_params", "threadId is required");
        await this.channels.respond(p.threadId, p.requestId, p.response, client);
        return {};
      }
      const rt = await this.findThread(p.threadId);
      if (!rt || rt.deleted) throw notActed("thread_not_found", `no thread ${String(p.threadId)} on this target`);
      if (this.requestStorage.has(rt)) {
        throw notActed("pending_work_unknown", "HIRD is recovering request storage. Answer after storage recovers.");
      }
      if (rt.requestLedgerUnknown) {
        await this.editRequests(rt, async () => { rt.retryRequestLedger(); });
      }
      const rec = rt.requests.get(p.requestId);
      if (!rec) {
        if (rt.requestLedgerUnknown) throw notActed("pending_work_unknown", "HIRD is recovering request storage. Answer after storage recovers.");
        throw notActed("request_not_found", `no request ${String(p.requestId)} in this thread`);
      }
      // A read-only harness sub-agent's request (D162) is answered by whoever may write to its
      // parent: the sub-agent is held by the agent that started it, which is not the one asking
      // for its approval — the user is.
      const writer = this.subagentReadOnly(rt) ? this.subagentParent(rt) : rt;
      if (writer) {
        await this.refreshExternal(writer);
        this.checkWriter(writer, client, true, true);
      }
      if (rec.state !== "pending" || rec.dismissStop) throw notActed("request_not_pending", "The request is no longer awaiting an answer.", { state: rec.state });
      if (!this.requestCardFromLedger(rec)) {
        const journal = this.journalOf(rt);
        if (journal.itemStateAt(rec.itemId, journal.headSeq)?.kind !== "request") {
          throw notActed("pending_work_unknown", "HIRD could not read this saved request. Check its status before answering.");
        }
      }
      if (!p.response || p.response.requestKind !== rec.requestKind) {
        throw notActed("invalid_params", `the answer must be a ${rec.requestKind} answer`);
      }
      let questionAnswer: RequestResponse | null = null;
      if (rec.meshQuestion) {
        try {
          questionAnswer = validateQuestionAnswers(rec.meshQuestion.body, p.response);
        } catch (e) {
          throw new NotActed(e as RpcError);
        }
      }
      if (rec.requestKind === "meshPermission") {
        // hirdd's own request: answered by the mesh, never by the harness.
        if (!this.mesh) throw notActed("capability_missing", "the agent mesh is not available");
        await this.mesh.respond(rt, rec, p.response, client);
        return {};
      }
      if (rec.requestKind === "scheduleProposal") {
        // hirdd's own request for an agent's proposal: saved by the schedules, never by HIRD itself.
        if (!this.scheduleProposalAnswerer) throw notActed("capability_missing", "schedules are not available on this target");
        await this.scheduleProposalAnswerer(rt, rec, p.response, client);
        this.updateIndex(rt);
        return {};
      }
      if (rec.requestKind === "dashboardAccess") {
        // hirdd's own request (docs/19-dashboards.md): only the user allows another project's agent.
        if (!this.dashboards) throw notActed("capability_missing", "dashboards are not available on this target");
        await this.dashboards.answerAccess(rt, rec, p.response, client);
        this.updateIndex(rt);
        return {};
      }
      if (rec.requestKind === "browserPermission") {
        // hirdd's own request (P680): the user's answer for the thread and the profile.
        if (!this.mesh?.respondBrowser) throw notActed("capability_missing", "the agent mesh is not available");
        await this.mesh.respondBrowser(rt, rec, p.response, client);
        return {};
      }
      // A sub-agent's answer is its parent's orchestration acted on.
      await this.mesh?.humanInput?.(writer ?? rt);
      if (rec.meshQuestion && questionAnswer) {
        const resolution: RequestResolution = { by: "client", at: nowIso(), answer: questionAnswer, clientId: client.key };
        if (client.host) resolution.clientHost = client.host;
        const identity = { opId: p.opId, threadId: rt.id };
        await this.editRequests(rt, async () => {
          if (rec.state !== "pending" || !rec.meshQuestion) throw notActed("request_not_pending", `the request is ${rec.state}`);
          if (rec.meshQuestion.answerIntent) {
            throw notActed("question_pending", "An answer is already saved for this question. HIRD is waiting to deliver it.");
          }
          if (rt.requestLedgerUnknown || this.requestStorage.has(rt)) {
            throw notActed("pending_work_unknown", "HIRD is recovering request storage. Answer after storage recovers.");
          }
          const meshQuestion = { ...rec.meshQuestion, answerIntent: { opId: p.opId, resolution } };
          const submittedBy = { key: client.key, host: client.host, ...(source ? { source } : {}) };
          try { await this.saveObservedRequest(rt, { ...rec, meshQuestion, submittedBy }); }
          catch {
            throw rpc("outcome_unknown", "HIRD could not confirm that your answer was saved. Check the original operation before sending again.", identity);
          }
          Object.assign(rec, { meshQuestion, submittedBy });
        });
        const waiting = await this.deliverMeshAnswer(rt, rec);
        if (waiting) {
          this.notePendingMeshAnswer(rt, rec, waiting);
          throw rpc("question_pending", waiting, identity);
        }
        return {};
      }
      const verifiedRemoved = this.retention.deletedNative(rt.record.instance, rt.record.storeKey, rt.record.native, rt.record.createdAt);
      if (rt.record.nativeDeleteInterrupted || verifiedRemoved) {
        const detail = verifiedRemoved || rt.record.nativeDeleteInterrupted === "removed" ? "The harness session was removed."
          : rt.record.nativeDeleteInterrupted === "reported" ? "The harness reported this session deleted."
            : "HIRD could not verify that the harness session is still available.";
        throw notActed("provider_unavailable", `${detail} The request is preserved in HIRD's history.`);
      }
      let provider: HarnessProvider;
      try {
        provider = this.provider(rt);
      } catch (e) {
        throw new NotActed(e as RpcError);
      }
      if (this.requestStorage.has(rt) || (rec.recoveredQuestion && rt.requestLedgerUnknown)) {
        throw notActed("pending_work_unknown", "HIRD is recovering request storage. Answer after storage recovers.");
      }
      if (rec.recoveredQuestion) {
        const pendingInHarness = () => provider.hasPendingRequest?.(rt.record.native, rec.requestId);
        if (!rec.recoveredQuestion.detached && pendingInHarness() !== true) {
          if (rt.activeTurn === rec.turnId) await this.endLostTurn(rt, rec.turnId, NOW_INTERRUPT_WAIT_MS);
          else {
            const completed = this.journalOf(rt).entries().some(({ event }) =>
              event.type === "turnCompleted" && event.turnId === rec.turnId);
            if (completed || (!rt.activeTurn && (await this.probeRunningTurn(rt, NOW_INTERRUPT_WAIT_MS)) === null)) {
              rec.recoveredQuestion.detached = true;
            }
          }
        }
        if (rec.state !== "pending") throw notActed("request_not_pending", `the request is ${rec.state}`, { state: rec.state });
        const live = pendingInHarness();
        if (rec.recoveredQuestion.detached && live !== true) {
          await this.answerRecoveredQuestion(rt, rec, client, p, provider, source);
          return {};
        }
        if (live === false) {
          throw notActed("provider_unavailable", "The harness has not made this question available to HIRD again. It is still pending.");
        }
      }
      // Journaled (without the answer) before it is handed over.
      await this.setRequestState(rt, rec, "submitted", null, { submittedBy: { key: client.key, host: client.host, ...(source ? { source } : {}) } }, true);
      let invoked: number | undefined;
      if (approvalAt !== undefined) {
        invoked = performance.now();
        recordTime("approval dispatch to provider invocation", approvalAt);
        this.approvalTimings.set(rec, invoked);
      }
      try {
        let responding: Promise<void>;
        try { responding = provider.respond(rt.record.native, rec.requestId, p.response); }
        catch (e) {
          if (!(e instanceof GenerationClosed)) throw e;
          if (await this.confirmedAnswer(rec)) return {};
          await this.setRequestState(rt, rec, "pending", null, { submittedBy: undefined });
          throw notActed("provider_unavailable", e.message);
        }
        await responding;
      } catch (e) {
        this.approvalTimings.delete(rec);
        if (e instanceof NotActed) throw e;
        if (await this.confirmedAnswer(rec)) return {};
        await this.setRequestState(rt, rec, "unknown", null);
        if (await this.confirmedAnswer(rec)) return {};
        throw rpc("outcome_unknown", `the harness did not confirm the answer: ${(e as Error).message}`);
      } finally {
        if (invoked !== undefined) recordTime("approval provider invocation to RPC outcome", invoked);
      }
      await this.requestConfirmations.get(rec);
      return {};
    });
  }

  private async answerRecoveredQuestion(
    rt: ThreadRuntime, rec: RequestRecord, client: ClientLink, p: RequestRespondParams, provider: HarnessProvider, source?: MessageSource,
  ): Promise<void> {
    if (rec.secretQuestions.length) {
      throw notActed("provider_unavailable", "This secret question needs the original harness prompt. Its answer cannot be sent in a new turn.");
    }
    if (this.subagentReadOnly(rt) || rt.record.metadataPending) {
      throw notActed("provider_unavailable", "This thread cannot start a new turn. The question is still pending.");
    }
    if (provider.lookupThread) {
      const lookup = provider.lookupThread(rt.record.native).catch(() => null);
      const current = await within(lookup, NOW_INTERRUPT_WAIT_MS) ? await lookup : null;
      if (!current || current.native !== rt.record.native) {
        throw notActed("provider_unavailable", "HIRD could not verify the original harness session. The question is still pending.");
      }
    }
    const journal = this.journalOf(rt);
    const item = this.requestCardFromLedger(rec) ?? journal.itemStateAt(rec.itemId, journal.headSeq)
      ?? (await this.ensureProjection(rt)).get(rec.itemId);
    if (rec.state !== "pending") throw notActed("request_not_pending", `the request is ${rec.state}`, { state: rec.state });
    if (rt.deleted || rt.record.nativeDeleteInterrupted || this.storeAway(rt) || this.registry.get(rt.record.instance)?.provider !== provider) {
      throw notActed("provider_unavailable", "HIRD could not verify the harness session. The question is still pending.");
    }
    if (rt.requestLedgerUnknown || rt.queueLedgerUnknown || this.requestStorage.has(rt)) {
      throw notActed("pending_work_unknown", "HIRD is recovering pending work. Answer after storage recovers.");
    }
    this.checkWriter(rt, client, true);
    if (item?.kind !== "request" || item.requestKind !== "question") {
      throw notActed("provider_unavailable", "HIRD could not recover the original question. It is still pending.");
    }
    const body: QuestionRequest = { questions: item.questions };
    let answer: RequestResponse;
    try { answer = validateQuestionAnswers(body, p.response); }
    catch (error) { throw new NotActed(error as RpcError); }
    const resolution: RequestResolution = { by: "client", at: nowIso(), answer, clientId: client.key };
    if (client.host) resolution.clientHost = client.host;
    const recoveredQuestion: NonNullable<RequestRecord["recoveredQuestion"]> = { detached: true, body, followup: { opId: p.opId } };
    const submittedBy = { key: client.key, host: client.host, ...(source ? { source } : {}) };
    try {
      await this.setRequestState(rt, rec, "resolved", resolution, { recoveredQuestion, submittedBy }, true);
      if (await this.queueRecoveredAnswers(rt)) this.pump(rt);
    } catch (error) {
      if (error instanceof NotActed) throw error;
      this.opts.log(`thread ${rt.id}: could not publish the recovered answer: ${(error as Error).message}`);
      this.watchRequestStorage(rt);
    }
    if (!rec.recoveredQuestion?.followup?.queued) {
      throw rpc("outcome_unknown", "HIRD could not yet confirm the recovered answer was queued. Check the original operation before sending again.", { opId: p.opId });
    }
  }

  // ── Fork (docs/05-threads.md#fork) ───────────────────────────────────────────────────

  /**
   * Native or handoff, from the source and destination pair: native when the destination is
   * the same kind, shares the source's conversation store, and the source can fork natively.
   * Everything else is a handoff, which needs only that the source can read its history.
   */
  private forkPlan(src: ThreadRuntime, instanceId: string): { kind: "native"; dest: Instance } | { kind: "handoff"; dest: Instance; unavailable: string | null } {
    const dest = this.registry.get(instanceId);
    if (!dest) throw rpc("instance_not_found", `no provider instance ${instanceId} on this target`);
    if (src.record.metadataPending) return { kind: "handoff", dest, unavailable: METADATA_PENDING };
    const srcInst = this.registry.get(src.record.instance);
    const sameStore =
      !!srcInst &&
      dest.config.kind === srcInst.config.kind &&
      !!dest.descriptor.store.key &&
      dest.descriptor.store.key === (srcInst.descriptor.store.key ?? null) &&
      src.record.storeKey === dest.descriptor.store.key;
    const can = sameStore && typeof srcInst?.provider?.forkThread === "function" && (srcInst.descriptor.capabilities ?? []).includes("threadFork");
    if (can) return { kind: "native", dest };
    let unavailable: string | null = this.storeAway(src);
    if (unavailable) {
      // Its history is in a store the instance does not lead to now (P10, P300).
    } else if (!srcInst?.provider || !(srcInst.descriptor.capabilities ?? []).includes("threadRead")) {
      unavailable = "this thread's provider cannot read its history back, so HIRD will not fork it";
    } else if (!fs.existsSync(src.record.cwd)) {
      unavailable = `the working directory ${src.record.cwd} no longer exists on this target`;
    } else {
      try {
        this.registry.usable(instanceId);
      } catch (e) {
        unavailable = (e as Error).message;
      }
    }
    return { kind: "handoff", dest, unavailable };
  }

  private lastCompletedTurn(rt: ThreadRuntime): TurnId | null {
    const items = rt.projection?.items() ?? [];
    const turns = items.map((i) => i.turnId).filter((t) => t && t !== rt.activeTurn);
    return turns.at(-1) ?? null;
  }

  /**
   * The source's history from the harness's own store, cut at the last completed turn (or
   * `atTurn`), rendered to a transcript. `uploadsKey` (a fork, not a preview) links the
   * attachments still on the target into the new thread's folder so its agent can read them.
   */
  private async renderHandoff(src: ThreadRuntime, atTurn: TurnId | null, uploadsKey: string | null): Promise<{ cutoff: TurnId | null; rendered: RenderedTranscript; readable: string[] }> {
    const inst = this.registry.get(src.record.instance)!;
    const provider = inst.provider!;
    const items: Item[] = [];
    try {
      await this.historyReader.readInto(provider, src.record.native, items);
    } catch (e) {
      throw rpc("provider_unavailable", `${inst.descriptor.displayName} could not read the thread's history: ${(e as Error).message}`);
    }
    const running = [src.activeTurn, await provider.runningTurn?.(src.record.native).catch(() => null)];
    const cutoff = cutoffTurn(items, running, atTurn);
    if (atTurn && !cutoff) throw notActed("invalid_params", `turn ${atTurn} is not in the thread's history`);
    const journaled = (await this.ensureProjection(src)).items();
    const readable = new Set<string>();
    const look: AttachmentLookup = {
      upload: (id) => {
        if (!this.uploads.present(id)) return null;
        const meta = this.uploads.meta(id)!;
        if (!uploadsKey) return { path: meta.name, name: meta.name };
        const l = this.uploads.linkForThread(uploadsKey, id);
        readable.add(path.dirname(l.path));
        return { path: l.path, name: meta.name };
      },
      exists: (p) => fs.existsSync(p),
    };
    const where = this.mesh?.whereIs?.(src);
    const rendered = renderTranscript(
      itemsThrough(items, cutoff),
      { title: this.summaryOf(src).title, provider: inst.descriptor.displayName, target: where?.target ?? "this machine", threadId: src.id },
      look,
      journaled,
    );
    return { cutoff, rendered, readable: [...readable] };
  }

  async forkPreview(p: ThreadForkPreviewParams): Promise<ThreadForkPreviewResult> {
    const src = await this.requireThread(p.source);
    await this.ensureProjection(src);
    const plan = this.forkPlan(src, p.instance);
    const account = plan.dest.descriptor.store.account ?? null;
    if (plan.kind === "native") {
      const out: ThreadForkPreviewResult = { forkKind: "native", cutoffTurn: p.atTurn ?? this.lastCompletedTurn(src) };
      if (account) out.destinationAccount = account;
      return out;
    }
    if (plan.unavailable) return { forkKind: "handoff", unavailableReason: plan.unavailable };
    const { cutoff, rendered } = await this.renderHandoff(src, p.atTurn ?? null, null);
    const max = Math.max(256, Math.min(Number(p.maxPreviewBytes ?? 4096) || 4096, PAGE_MAX_BYTES));
    const out: ThreadForkPreviewResult = {
      forkKind: "handoff",
      transcriptBytes: Buffer.byteLength(rendered.markdown),
      transcriptPreview: previewOf(rendered.markdown, max),
      omittedAttachments: rendered.omitted,
    };
    if (cutoff) out.cutoffTurn = cutoff;
    else out.unavailableReason = "the thread has no completed turn to fork from yet";
    if (account) out.destinationAccount = account;
    return out;
  }

  async btwStart(p: BtwStartParams): Promise<BtwSnapshot> {
    this.btw.check(p);
    const source = await this.requireThread(p.threadId);
    const provider = this.provider(source);
    const effective = await this.computeEffective(source);
    if (this.admissionStopped || !provider.openSideChat || !provider.forkThread
      || !effective.capabilities?.includes("sideChat") || this.subagentReadOnly(source)) {
      throw rpc("capability_missing", "This thread does not support read-only BTW.");
    }
    const sourceBusy = () => provider.sideChatRequiresIdle &&
      (source.activeTurn || source.expectTurn || source.dispatching || source.claimed || source.compactDriver || source.opening);
    const waitMessage = "Wait until the source turn finishes before starting BTW.";
    if (sourceBusy()) throw rpc("turn_in_progress", waitMessage);
    await this.ensureProjection(source);
    if (sourceBusy()) throw rpc("turn_in_progress", waitMessage);
    let cutoff: TurnId | null;
    try {
      cutoff = provider.sideChatCutoff ? await provider.sideChatCutoff(source.record.native) : this.lastCompletedTurn(source);
    } catch (error) {
      if (error instanceof SideChatRefused) throw rpc("invalid_params", error.message);
      throw rpc("invalid_params", "The harness could not verify the source turn for BTW.");
    }
    if (sourceBusy()) throw rpc("turn_in_progress", waitMessage);
    if (!cutoff) throw rpc("invalid_params", "BTW needs one completed or stopped turn in the source.");
    const model = this.modelOf(source);
    const cwd = source.record.cwd;
    const native = source.record.native;
    return this.btw.start(p, { id: source.id, cutoff, model }, () =>
      provider.openSideChat!(native, { atTurn: cutoff, cwd, model }));
  }

  btwGet(p: BtwAccess): BtwSnapshot { return this.btw.get(p); }
  btwSend(p: BtwSendParams): BtwSnapshot { return this.btw.send(p, p.text); }
  btwInterrupt(p: BtwAccess): BtwSnapshot { return this.btw.interrupt(p); }
  btwClose(p: BtwAccess): Record<string, never> { this.btw.close(p); return {}; }

  async btwPromote(p: BtwPromoteParams): Promise<BtwPromoteResult> {
    this.btw.check(p);
    // An explicit repeat of the same operation after success returns the saved result.
    // No side text or owner token is written to the operation log.
    return this.ops.run("btw/promote", p.opId, async () => this.btw.promote(p, async (origin, entries) => {
      const src = await this.requireThread(origin.id);
      const first = entries.find(e => e.role === "user")?.text ?? "";
      const title = cutUtf16(first.trim().split(/\r?\n/, 1)[0]!.trim(), 80) || "Side conversation";
      const transcript = entries.map(e => `### ${e.role === "user" ? "You" : "Agent"} · carried from BTW\n\n${e.text}`).join("\n\n");
      const file = path.join(this.opts.home, "handoffs", sha256Hex(`btw:${p.opId}`).slice(0, 24), "transcript.md");
      ensureDir(path.dirname(file));
      await this.opts.persistence.replace(file, "BTW promotion transcript", transcript, true, false);
      try {
        const { rt } = await this.forkInto({ source: src.id, instance: src.record.instance, atTurn: origin.cutoff, input: [], opId: p.opId }, false,
          { file, title, transcript });
        src.record.related = [...new Set([...(src.record.related ?? []), rt.id])];
        await src.saveRecord();
        this.updateIndex(src);
        void this.setGeneratedTitle(rt, transcript.slice(0, 32_000));
        return { threadId: rt.id };
      } catch (e) {
        if (e instanceof NotActed) {
          await fs.promises.unlink(file).catch(() => {});
          await fs.promises.rmdir(path.dirname(file)).catch(() => {});
          throw e;
        }
        // A provider may have forked even if its reply did not arrive. Do not create another.
        throw rpc("outcome_unknown", "The HIRD thread may have been created. Check the thread list; do not retry automatically.");
      }
    }));
  }

  async threadFork(client: ClientLink, p: ThreadForkParams, source?: MessageSource): Promise<ThreadForkResult> {
    return this.ops.run("thread/fork", p.opId, async () => {
      const src = await this.findThread(p.source);
      if (!src || src.deleted) throw notActed("thread_not_found", `no thread ${String(p.source)} on this target`);
      let plan;
      try {
        plan = this.forkPlan(src, p.instance);
      } catch (e) {
        throw new NotActed(e as RpcError);
      }
      if (plan.kind === "handoff") return this.handoffFork(client, p, src, plan.dest, plan.unavailable, source);
      const { rt, parts } = await this.forkInto(p, true);
      const turnId = await this.submit(rt, {
        origin: "user",
        parts: parts!,
        overrides: { model: p.model ?? null, effort: p.effort ?? null, mode: p.mode ?? null },
        driver: { key: client.key, host: client.host, ...(source ? { source } : {}) },
      }, "now");
      return { threadId: rt.id, turnId, forkKind: "native" as const };
    });
  }

  /**
   * `thread/forkOnly`: the fork, idle, with no first message. Native only: a handoff creates
   * the destination conversation with its first message (the preamble goes in front of it),
   * so a handoff is `thread/fork`.
   */
  async threadForkOnly(p: ThreadForkOnlyParams): Promise<ThreadForkOnlyResult> {
    return this.ops.run("thread/forkOnly", p.opId, async () => {
      const { rt } = await this.forkInto({ ...p, input: [] }, false);
      return { threadId: rt.id, forkKind: "native" as const };
    });
  }

  private retainedForkChildren(src: ThreadRuntime, requested: unknown): string[] | undefined {
    if (requested == null || requested === false) return undefined;
    if (requested !== true) throw notActed("invalid_params", "keepChildren must be a boolean");
    const parent = this.addressHere(src.id);
    const linked = new Set([...(src.record.linkedChildren ?? []), ...(this.mesh?.childrenOf?.(src) ?? [])]);
    for (const thread of this.threads.values()) {
      if (thread.deleted || thread === src) continue;
      if (thread.record.spawnedBy === parent || this.subagentParent(thread) === src) {
        linked.add(this.addressHere(thread.id));
      }
    }
    linked.delete(parent);
    return linked.size > 0 ? [...linked] : undefined;
  }

  private async forkInto(p: ThreadForkParams, withInput: boolean,
    btw?: { file: string; title: string; transcript: string },
  ): Promise<{ rt: ThreadRuntime; parts: InputPart[] | null }> {
    const src = await this.findThread(p.source);
    if (!src || src.deleted) throw notActed("thread_not_found", `no thread ${String(p.source)} on this target`);
    let plan;
    try {
      plan = this.forkPlan(src, p.instance);
    } catch (e) {
      throw new NotActed(e as RpcError);
    }
    if (plan.kind === "handoff") {
      throw notActed("capability_missing", "a handoff fork starts with its first message: send it with thread/fork");
    }
    const srcInst = this.registry.get(src.record.instance)!;
    if (p.atTurn && !(srcInst.descriptor.capabilities ?? []).includes("threadForkAtTurn")) {
      throw notActed("capability_missing", "this provider forks only from the last completed turn");
    }
    const sourceModel = this.modelOf(src);
    const forkModel = () => {
      const model = this.newThreadModel(plan.dest, p.model);
      if (model || !sourceModel || !this.registry.modelIsOff(plan.dest, sourceModel)) return model;
      const models = plan.dest.descriptor.models ?? [];
      return models.find((m) => m.isDefault)?.id ?? models.find((m) => !m.hidden)?.id ?? null;
    };
    const parts = withInput ? this.validateParts(p.input, this.modelImageSupport(plan.dest.descriptor, forkModel())) : null;
    const linkedChildren = this.retainedForkChildren(src, p.keepChildren);
    const trusted = await this.trustProjectFolder(plan.dest, src.record.cwd);
    const model = forkModel();
    const key = srcInst.config.id;
    this.pendingStarts.set(key, (this.pendingStarts.get(key) ?? 0) + 1);
    let rt: ThreadRuntime | undefined;
    try {
      const provider = srcInst.provider!;
      const launch = await this.firstPromptLaunch(plan.dest, provider).catch(e => {
        throw rpc("provider_unavailable", (e as Error).message);
      });
      const native = await provider.forkThread!(src.record.native, {
        atTurn: p.atTurn ?? null,
        cwd: src.record.cwd,
        model,
        effort: p.effort ?? null,
        mode: p.mode ?? null,
        beforeFirstPrompt: launch.beforeFirstPrompt,
      }).catch(e => {
        throw rpc("provider_unavailable", `the harness did not fork the thread: ${(e as Error).message}`);
      });
      rt = await this.createThread(
        plan.dest,
        native,
        {
          cwd: src.record.cwd,
          originKind: "hird",
          forkedFrom: src.id,
          ...(linkedChildren && { linkedChildren }),
          // A fork of a dashboard thread is a dashboard thread (docs/19-dashboards.md).
          ...(src.record.surface && !btw ? { surface: src.record.surface } : {}),
          title: btw?.title ?? `${src.record.titleOverride ?? src.record.generatedTitle ?? src.record.title ?? "Thread"} (fork)`,
          ...(btw ? { handoffTranscript: btw.file, btwContextPending: true, related: [src.id],
            btwOrigin: src.id, generatedTitle: btw.title } : {}),
          model: model ?? sourceModel,
        },
        false,
        launch.storeKey,
        true,
      );
      if (src.record.surface && !btw) this.dashboards?.forked(src, rt);
      const cutoff = p.atTurn ?? this.lastCompletedTurn(src);
      const handoff: Item = { id: `fork:${src.id}`, turnId: cutoff ?? "", status: "completed", kind: "handoff", forkKind: "native", forkedFrom: src.id, cutoffTurn: cutoff, startedAt: nowIso(), completedAt: nowIso() };
      this.append(rt, { type: "itemStarted", item: handoff });
      this.append(rt, { type: "itemCompleted", item: handoff });
      if (btw) {
        const item: Item = { id: `btw:${src.id}`, turnId: cutoff ?? "", status: "completed",
          kind: "handoff", forkKind: "handoff", forkedFrom: src.id, cutoffTurn: cutoff,
          transcript: btw.transcript, transcriptPath: btw.file, startedAt: nowIso(), completedAt: nowIso() };
        await this.appendDurable(rt, { type: "itemCompleted", item });
        this.linkBtwPromotion(rt);
      }
      this.trustNotice(rt, trusted);
      return { rt, parts };
    } finally {
      this.finishPendingStart(key, rt);
    }
  }

  /**
   * A handoff fork: the transcript is rendered from the harness's store and written to
   * `~/.hird/handoffs/` before anything is sent; the destination conversation is created with
   * the fixed preamble in front of the user's first message; the new thread journals the
   * `handoff` item (the frozen transcript) before its first turn.
   */
  private async handoffFork(client: ClientLink, p: ThreadForkParams, src: ThreadRuntime, dest: Instance, unavailable: string | null, source?: MessageSource): Promise<ThreadForkResult> {
    if (unavailable) throw notActed("capability_missing", unavailable);
    const { provider } = this.registry.usable(dest.config.id);
    const parts = this.validateParts(p.input, this.modelImageSupport(dest.descriptor, this.newThreadModel(dest, p.model)));
    const linkedChildren = this.retainedForkChildren(src, p.keepChildren);
    // The new thread's attachment folder is keyed by this operation, for its whole life.
    const uploadsKey = `fork:${p.opId}`;
    const { cutoff, rendered, readable } = await this.renderHandoff(src, p.atTurn ?? null, uploadsKey);
    if (!cutoff) throw notActed("invalid_params", "the thread has no completed turn to fork from yet");
    const file = path.join(this.opts.home, "handoffs", sha256Hex(uploadsKey).slice(0, 24), "transcript.md");
    ensureDir(path.dirname(file));
    this.opts.persistence.replaceSync(file, "handoff transcript", rendered.markdown, true,
      [path.dirname(path.dirname(file)), this.opts.home]);
    const where = this.mesh?.whereIs?.(src);
    const meshTools = (dest.descriptor.capabilities ?? []).includes("meshTools");
    const input = await this.buildInput(uploadsKey, parts, "user");
    input.text = preamble(file, { target: where?.target ?? "this machine", threadId: src.id, address: where?.address ?? null }, meshTools) + input.text;
    input.readable = [path.dirname(file), ...readable];
    const trusted = await this.trustProjectFolder(dest, src.record.cwd);
    const model = this.newThreadModel(dest, p.model);
    const advertisedModel = model ?? dest.descriptor.models?.find((m) => m.isDefault)?.id ?? null;
    const key = dest.config.id;
    this.pendingStarts.set(key, (this.pendingStarts.get(key) ?? 0) + 1);
    let started: { thread: NativeId; turn: TurnId };
    let launchStoreKey: string | null | undefined;
    try {
      const { beforeFirstPrompt, storeKey } = await this.firstPromptLaunch(dest, provider);
      launchStoreKey = storeKey;
      started = await provider.startThread({ cwd: src.record.cwd, model, effort: p.effort ?? null, mode: p.mode ?? null, beforeFirstPrompt }, input);
    } catch (e) {
      this.finishPendingStart(key);
      if (e instanceof InputOutcomeUnknown) throw rpc("outcome_unknown", e.message);
      throw rpc("provider_unavailable", `${dest.descriptor.displayName} could not start the thread: ${(e as Error).message}`);
    }
    const title = `${this.summaryOf(src).title} (fork)`;
    const firstText = parts.find((x) => x.type === "text") as { text?: string } | undefined;
    const rt = await this.recordAcceptedConversation(
      dest,
      started.thread,
      {
        cwd: src.record.cwd,
        originKind: "hird",
        forkedFrom: src.id,
        ...(linkedChildren && { linkedChildren }),
        ...(src.record.surface ? { surface: src.record.surface } : {}),
        handoffTranscript: file,
        title,
        // The harness titles the conversation from its first message, which starts with the
        // preamble: HIRD names it after its source instead.
        titleOverride: title,
        preview: cutUtf16(firstText?.text ?? "", 120),
        model: advertisedModel,
        uploadsKey,
      },
      true,
      launchStoreKey,
    );
    if (src.record.surface) this.dashboards?.forked(src, rt);

    const at = nowIso();
    const handoff: Item = {
      id: `fork:${src.id}`,
      turnId: "",
      status: "completed",
      kind: "handoff",
      forkKind: "handoff",
      forkedFrom: src.id,
      cutoffTurn: cutoff,
      transcript: boundTranscript(rendered.markdown, HANDOFF_ITEM_BYTES, file),
      transcriptPath: file,
      startedAt: at,
      completedAt: at,
    };
    await this.finishAcceptedStart(key, rt, async () => {
      this.append(rt, { type: "itemStarted", item: handoff });
      this.append(rt, { type: "itemCompleted", item: handoff });
      await this.turnBegan(rt, started.turn, "user", parts, { key: client.key, host: client.host, ...(source ? { source } : {}) }, undefined, p.opId);
      this.trustNotice(rt, trusted);
    });
    if (typeof provider.rename === "function" && (dest.descriptor.capabilities ?? []).includes("threadRename")) {
      void provider.rename(started.thread, title).catch((e: Error) => this.opts.log(`naming the fork ${rt.id} failed: ${e.message}`));
    }
    return { threadId: rt.id, turnId: started.turn, forkKind: "handoff" as const };
  }

  // ── Rename, archive, delete ────────────────────────────────────────────────────────────

  retentionFencesThread(threadId: string, readOnly = false): boolean {
    const address = this.mesh?.addressOf?.(threadId);
    return this.legacyRetention.has(threadId) || (!readOnly && this.retention.admissionUncertain)
      || (!!address && this.retention.fenced(address, readOnly));
  }

  deleteAdmissionClosed(address: string): boolean {
    if (this.retention.admissionUncertain) throw rpc("retention_journal_unavailable", "The target could not verify Delete admission.");
    if (this.retention.deleteReservation(address) !== undefined) return true;
    const id = address.slice(address.indexOf("/") + 1);
    return this.legacyNativeDeletes.has(id) && this.mesh?.addressOf?.(id) === address;
  }

  deleteReservationFor(threadId: string): string | undefined {
    if (!this.retention.hasClosedDeletes) return undefined;
    const address = this.mesh?.addressOf?.(threadId);
    return address === undefined ? undefined : this.retention.deleteReservation(address);
  }

  requestProtectedByDelete(threadId: string): boolean {
    return this.legacyNativeDeletes.has(threadId) || this.deleteReservationFor(threadId) !== undefined
      || this.thread(threadId)?.record.standaloneDeleteIntent !== undefined;
  }

  deletedRecipient(address: string): boolean {
    return this.retention.retiredAddress(address);
  }

  async admitRetentionWork<T>(threadId: string, work: () => Promise<T>, readOnly = false): Promise<T> {
    if (!readOnly && this.retention.admissionUncertain) {
      throw rpc("retention_journal_unavailable", "The target could not verify which threads are reserved. Thread writes are paused.");
    }
    if (this.retentionFencesThread(threadId, readOnly)) throw rpc("family_reserved", "This thread is reserved for a family action.");
    this.retentionAdmissions.set(threadId, (this.retentionAdmissions.get(threadId) ?? 0) + 1);
    try {
      return await work();
    } finally {
      const count = (this.retentionAdmissions.get(threadId) ?? 1) - 1;
      if (count) this.retentionAdmissions.set(threadId, count);
      else this.retentionAdmissions.delete(threadId);
    }
  }

  private retentionWorkBlockers(rt: ThreadRuntime, unsettledSenders: ReadonlySet<string>, action: ThreadFamilyAction = "delete"): Array<{ code: string; detail: string }> {
    const blockers: Array<{ code: string; detail: string }> = [];
    if (rt.requestLedgerUnknown || rt.queueLedgerUnknown || this.requestStorage.has(rt) || this.requestWrites.has(rt) || this.queueWrites.has(rt)) {
      blockers.push({ code: "pending_work_unknown", detail: "HIRD could not reconcile this thread's pending-work ledger." });
    }
    if (this.arrivingRequests.has(rt) || this.providerIngress?.hasPendingRequest(rt.record.instance, rt.record.storeKey, rt.record.native)
      || [...rt.requests.values()].some(({ state }) => state !== "resolved" && state !== "expired" && state !== "dismissed")
      || this.channels.threadHasPending(rt.id)) {
      blockers.push({ code: "awaiting_user", detail: "This thread has a request waiting for you or still being settled." });
    }
    if (rt.waiting.size) blockers.push({ code: "worker_waiting", detail: "This thread is waiting for another agent." });
    if (rt.activeTurn || rt.expectTurn || rt.dispatching || rt.claimed || rt.compactDriver || rt.opening) {
      blockers.push({ code: "turn_in_progress", detail: "This thread is running." });
    }
    if (rt.queue.length || rt.userQueue.length) blockers.push({ code: "queued_work", detail: "This thread has queued work." });
    const meshReason = this.mesh?.retentionBlocker?.(rt, unsettledSenders, action);
    if (meshReason) blockers.push({ code: "queued_work", detail: meshReason });
    return blockers;
  }

  private assertRetentionWorkSettled(rt: ThreadRuntime, action: ThreadFamilyAction = "delete"): void {
    const unsettled = this.mesh?.retentionUnsettledSenders?.() ?? new Set<string>();
    const blocker = this.retentionWorkBlockers(rt, unsettled, action)[0];
    if (blocker) throw notActed(blocker.code, blocker.detail);
  }

  private assertStandaloneDeleteAdmission(rt: ThreadRuntime): void {
    const mesh = this.mesh;
    const address = mesh?.addressOf?.(rt.id);
    if (!address || !mesh?.standaloneDeleteBlocker || !mesh.deleteAdmissionBlocker) {
      throw notActed("admission_unavailable", "This target could not verify a standalone mesh outbox for Delete.");
    }
    const unavailable = mesh.standaloneDeleteBlocker();
    if (unavailable) throw notActed("admission_unavailable", unavailable);
    const queued = mesh.deleteAdmissionBlocker([address]);
    if (queued) throw notActed("queued_work", queued);
  }

  private async withLegacyRetention<T>(rt: ThreadRuntime, action: ThreadFamilyAction, work: () => Promise<T>, nativeDelete = false): Promise<T> {
    if (this.retentionFencesThread(rt.id) || (this.retentionAdmissions.get(rt.id) ?? 0) > 1) {
      throw notActed("thread_in_use", "This thread is already being changed.");
    }
    this.assertRetentionWorkSettled(rt, action);
    if (nativeDelete) {
      this.assertStandaloneDeleteAdmission(rt);
      this.legacyNativeDeletes.add(rt.id);
    }
    this.legacyRetention.add(rt.id);
    try {
      return await work();
    } finally {
      this.legacyRetention.delete(rt.id);
      if (nativeDelete) this.legacyNativeDeletes.delete(rt.id);
      if (!rt.deleted) {
        this.pump(rt);
        this.mesh?.holdReleased?.(rt);
      }
    }
  }

  private familyArchiveHooks(): FamilyArchiveHooks {
    return {
      home: this.opts.home,
      forecast: (params, deleted, evidence) => this.familyForecast(params, deleted, evidence),
      checkDeleteAdmission: (addresses) => {
        if (!this.mesh?.deleteAdmissionBlocker) throw rpc("capability_missing", "This target cannot verify its mesh outbox.");
        const blocker = this.mesh.deleteAdmissionBlocker(addresses);
        if (blocker) throw rpc("queued_work", blocker);
      },
      deleteWork: (address) => {
        const id = address.slice(address.indexOf("/") + 1);
        const rt = this.thread(id);
        if (!rt) return "no local record";
        const blocker = this.retentionWorkBlockers(rt, this.mesh?.retentionUnsettledSenders?.() ?? new Set())[0];
        if (blocker) throw rpc(blocker.code, blocker.detail);
        if (this.legacyRetention.has(id) || this.retentionAdmissions.has(id)
          || [...this.clients].some((client) => client.isSubscribed?.(id))) {
          throw rpc("thread_in_use", "This member gained a view or admitted work.");
        }
        return sha256Hex(JSON.stringify([rt.record.native, rt.record.storeKey, [...rt.requests.keys()], rt.record.updatedAt, rt.lastStatus]));
      },
      provider: (id, storeKey) => {
        const instance = this.registry.get(id);
        return instance?.descriptor.store.key === storeKey ? instance.provider : null;
      },
      isOpen: (address) => {
        const id = address.slice(address.indexOf("/") + 1);
        return this.legacyRetention.has(id) || this.retentionAdmissions.has(id) || [...this.clients].some((client) => client.isSubscribed?.(id));
      },
      publish: async (member, protect) => {
        const rt = this.thread(member.address.slice(member.address.indexOf("/") + 1));
        if (!rt || rt.deleted) return;
        if (rt.record.native !== member.nativeId || rt.record.storeKey !== member.storeKey) {
          throw rpc("family_changed", "The thread's bound record changed before the archive state could be saved.");
        }
        rt.record.archived = member.archived;
        rt.record.userArchived = member.archived;
        rt.record.protectedArchive = protect && member.archived ? true : undefined;
        await rt.saveRecord();
        this.updateIndex(rt);
      },
    };
  }

  reserveFamily(plan: HousekeepingReserveParams): Promise<void> {
    return this.trackFamilyWork(() => reserveFamilyArchive(this.retention, this.familyArchiveHooks(), plan));
  }

  renewFamily(command: HousekeepingCommandRef): Promise<void> {
    return this.trackFamilyWork(() => renewFamilyArchive(this.retention, this.familyArchiveHooks(), command));
  }

  applyFamily(params: ThreadFamilyApplyParams): Promise<ThreadFamilyApplyResult> {
    return this.trackFamilyWork(() => applyFamilyArchive(this.retention, this.familyArchiveHooks(), params));
  }

  familyStatus(params: HousekeepingStatusParams): Promise<HousekeepingStatusResult> {
    return this.trackFamilyWork(() => familyArchiveStatus(this.retention, this.familyArchiveHooks(), params));
  }

  commitFamilyDelete(command: HousekeepingCommandRef): Promise<void> {
    return this.trackFamilyWork(() => commitFamilyDelete(this.retention, this.familyArchiveHooks(), command,
      (evidence) => this.publishFamilyDelete(evidence)));
  }

  private async publishFamilyDelete(evidence: DeleteEvidence[]): Promise<void> {
    const entries = evidence.map((member) => ({ member, rt: this.thread(member.address.slice(member.address.indexOf("/") + 1)) }));
    const hooks = this.familyArchiveHooks();
    const check = ({ member, rt }: (typeof entries)[number]) => {
      if (!rt) return;
      if (hooks.deleteWork(member.address) !== member.work || rt.record.instance !== member.instance
        || rt.record.native !== member.observation.info.native || rt.record.storeKey !== member.storeKey) {
        throw rpc("outcome_unknown", "A reviewed thread changed before its HIRD history could be removed.");
      }
    };
    for (const entry of entries) check(entry);
    for (const entry of entries) if (entry.rt) await this.forget(entry.rt, () => check(entry));
  }

  releaseFamily(command: HousekeepingCommandRef): void {
    if (this.admissionStopped) throw rpc("internal_error", "hirdd is stopping");
    for (const address of this.retention.release(command)) {
      const rt = this.thread(address.slice(address.indexOf("/") + 1));
      if (!rt) continue;
      this.pump(rt);
      this.mesh?.holdReleased?.(rt);
    }
  }

  private trackFamilyWork<T>(run: () => Promise<T>): Promise<T> {
    if (this.admissionStopped) return Promise.reject(rpc("internal_error", "hirdd is stopping"));
    const work = Promise.resolve().then(run).finally(() => this.familyWork.delete(work));
    this.familyWork.add(work);
    return work;
  }

  /** Read the complete local branch without bringing a thread or a memo into sync. */
  async familyForecast(p: ThreadFamilyForecastParams, deleted: ReadonlySet<string> = new Set(),
    evidence?: Map<string, NativeDeleteMember>): Promise<ThreadFamilyForecastResult> {
    if (typeof p.root !== "string" || !["archive", "restore", "delete"].includes(p.action)) {
      throw rpc("invalid_params", "a family address and a supported retention action are required");
    }
    const mesh = this.mesh;
    if (!mesh?.addressOf || !mesh.childrenOf || !mesh.retentionParent || !mesh.retentionBlocker || !mesh.retentionUnsettledSenders) {
      throw rpc("family_confirmation_required", "This target cannot verify its mesh family.");
    }
    const local = (address: string) => {
      const slash = address.indexOf("/");
      const id = slash > 0 ? address.slice(slash + 1) : "";
      return id && mesh.addressOf!(id) === address ? id : null;
    };
    if (!local(p.root)) throw rpc("invalid_params", "the family branch is not on this target");
    const result: ThreadFamilyForecastResult = { root: p.root, action: p.action, members: [], remoteBranches: [], blockers: [],
      ...(windowsHostDiskUnmeasured() ? { windowsHostDiskUnmeasured: true } : {}) };
    const blockers = result.blockers;
    const block = (address: string, code: string, detail: string) => blockers.push({ address, code, detail });
    const members = new Map<string, ThreadFamilyMember>();
    const locals = new Map<string, ThreadRuntime>();
    const todo: Array<{ address: string; parent?: string }> = [{ address: p.root }];
    while (todo.length) {
      const { address, parent } = todo.pop()!;
      if (deleted.has(address) || this.retention.retiredAddress(address)) continue;
      if (members.has(address)) {
        block(address, "family_changed", "This thread's workers changed while HIRD was checking them. Try again.");
        continue;
      }
      const id = local(address)!;
      const rt = this.thread(id);
      const memo = rt ? undefined : this.olderMemo.get(id);
      const instanceId = rt?.record.instance ?? memo?.instance;
      const instance = instanceId ? this.registry.get(instanceId) : undefined;
      const provider = instance?.provider;
      const storeKey = instance?.descriptor.store.key;
      const native = rt?.record.native ?? memo?.info.native;
      if (instance && storeKey && native && this.retiredBinding(instance.config.id, storeKey, native)) continue;
      if (!instance || !storeKey || !native || rt?.deleted || rt?.record.metadataPending
        || (rt && rt.record.storeKey !== storeKey)
        || (!rt && memo?.store !== storeKey)
        || (!rt && threadIdFor(instance.config.kind, storeKey, instance.config.id, native) !== id)) {
        block(address, "identity_unverified", "HIRD could not match this thread to its conversation in the harness. Try again after the harness reconnects; you can also remove it from HIRD.");
        continue;
      }
      const meshParent = rt ? mesh.retentionParent(rt) : null;
      if (parent && meshParent !== parent) {
        block(address, "family_changed", "This worker no longer reports to the thread being checked. Try again.");
        continue;
      }
      const deleting = p.action === "delete";
      let scope: Array<NativeArchiveMember | NativeDeleteMember>;
      try {
        if (deleting && provider?.inspectDeleteScope && provider.observeDelete) scope = await provider.inspectDeleteScope(native);
        else if (!deleting && provider?.inspectArchiveScope) scope = await provider.inspectArchiveScope(native, p.action === "archive");
        else throw new Error("This harness cannot report which conversations the change would affect. Nothing was changed.");
      } catch (error) {
        block(address, error instanceof NativeHistoryMissing ? "history_missing"
          : deleting ? "delete_scope_unavailable" : "archive_scope_unavailable", (error as Error).message);
        continue;
      }
      if (instance.provider !== provider || instance.descriptor.store.key !== storeKey
        || (rt && (rt.deleted || this.thread(rt.id) !== rt || mesh.retentionParent(rt) !== meshParent))
        || scope.length > 10_000 || (members.size + scope.length) > 10_000) {
        block(address, "family_changed", "This thread or its workers changed while HIRD was checking them, or there are too many to check at once. Try again.");
        continue;
      }
      if (this.retiredBinding(instance.config.id, storeKey, native)) continue;
      scope = scope.filter(member => !this.retiredBinding(instance.config.id, storeKey, member.info.native));
      const byNative = new Map(scope.map((member) => {
        const current = this.threadByNative(instance.config.id, member.info.native);
        const threadId = member.info.native === native ? id
          : current?.id ?? threadIdFor(instance.config.kind, storeKey, instance.config.id, member.info.native);
        return [member.info.native, mesh.addressOf!(threadId)];
      }));
      if (byNative.size !== scope.length || byNative.get(native) !== address) {
        block(address, "archive_scope_unavailable", "The harness gave an inconsistent list of the conversations this change would affect. Try again; nothing was changed.");
        continue;
      }
      const canChange = deleting
        ? instance.descriptor.capabilities?.includes("threadDelete") && typeof provider.remove === "function"
        : instance.descriptor.capabilities?.includes("threadArchive")
          && (p.action === "archive" ? typeof provider.archive === "function" : typeof provider.unarchive === "function");
      for (const observation of scope) {
        const { info, scopeRoot, openReason } = observation;
        const memberAddress = byNative.get(info.native)!;
        if (deleted.has(memberAddress)) {
          block(memberAddress, "family_changed", "A conversation HIRD removed has reappeared in the harness. Try again.");
          continue;
        }
        const current = this.threadByNative(instance.config.id, info.native);
        const nativeParent = info.parent ? byNative.get(info.parent) : undefined;
        const relation = info.native === native ? meshParent ?? undefined : nativeParent;
        const nativeScope = byNative.get(scopeRoot);
        if (!nativeScope || members.has(memberAddress) || (!nativeParent && info.native !== native)
          || (current && current.record.storeKey !== storeKey)) {
          block(memberAddress, "family_changed", "HIRD could not tell which thread this conversation belongs to. Try again.");
          continue;
        }
        const member: ThreadFamilyMember = {
          address: memberAddress,
          ...(relation ? { parent: relation } : {}),
          title: current?.record.titleOverride ?? current?.record.generatedTitle ?? info.title ?? "Untitled",
          instance: instance.config.id,
          storeKey,
          nativeId: info.native,
          incarnation: info.createdAt,
          revision: sha256Hex(JSON.stringify([memberAddress, relation ?? null, storeKey, info.native, info.createdAt, info.updatedAt, info.archived,
            ...("footprint" in observation ? [observation.footprint] : [])])),
          archived: info.archived,
          nativeScope,
          blockers: [],
        };
        const protect = (code: string, detail: string) => member.blockers.push({ address: memberAddress, code, detail });
        if (info.subagent?.status === "running") protect("turn_in_progress", "This worker is running in its harness.");
        if (current) {
          locals.set(memberAddress, current);
          if (deleting && mesh.keeps?.(current)) protect("orchestration_live", "This thread is part of a live orchestration.");
        }
        if (openReason) protect("native_view", openReason);
        if (!canChange && (deleting || info.archived !== (p.action === "archive"))) {
          protect("capability_missing", "This thread's harness cannot make this change.");
        }
        if ("footprint" in observation) evidence?.set(memberAddress, observation);
        members.set(memberAddress, member);
        for (const worker of current ? new Set(mesh.childrenOf(current)) : []) {
          if (local(worker)) todo.push({ address: worker, parent: memberAddress });
          else result.remoteBranches.push({ parent: memberAddress, worker });
        }
      }
    }
    // All native reads have completed. One pass checks the current mesh inbox
    // and outgoing relay state, without scanning the journal once per member.
    const unsettledSenders = mesh.retentionUnsettledSenders();
    for (const [address, runtime] of locals) {
      const member = members.get(address)!;
      member.blockers = [
        ...this.retentionWorkBlockers(runtime, unsettledSenders, p.action).map((blocker) => ({ address, ...blocker })),
        ...member.blockers,
      ];
    }
    result.members = [...members.values()].sort((a, b) => a.address.localeCompare(b.address));
    result.remoteBranches.sort((a, b) => a.worker.localeCompare(b.worker));
    return result;
  }

  private async gated(rt: ThreadRuntime, cap: Capability, method: "rename" | "archive" | "remove"): Promise<HarnessProvider> {
    const readOnly = rt.record.metadataPending ? METADATA_PENDING : this.subagentReadOnly(rt);
    if (readOnly) throw notActed("thread_in_use", readOnly);
    const away = this.nativeDeleteUnavailable(rt) ?? this.storeAway(rt);
    if (away) throw notActed("provider_unavailable", away);
    const inst = this.registry.get(rt.record.instance);
    const provider = inst?.provider;
    if (!provider || typeof provider[method] !== "function" || !(inst!.descriptor.capabilities ?? []).includes(cap)) {
      throw notActed("capability_missing", `this thread's provider cannot ${method === "remove" ? "delete" : method} threads`);
    }
    return provider;
  }

  async threadRename(p: { opId: string; threadId: string; title: string }): Promise<void> {
    await this.ops.run("thread/rename", p.opId, async () => {
      const rt = await this.findThread(p.threadId);
      if (!rt || rt.deleted) throw notActed("thread_not_found", `no thread ${String(p.threadId)}`);
      if (typeof p.title !== "string" || !p.title.trim()) throw notActed("invalid_params", "title is required");
      const provider = await this.gated(rt, "threadRename", "rename");
      await provider.rename!(rt.record.native, p.title);
      rt.record.titleOverride = p.title;
      rt.record.updatedAt = nowIso();
      await rt.saveRecord();
      this.updateIndex(rt);
      return {};
    });
  }

  async threadArchive(p: { opId: string; threadId: string }): Promise<void> {
    await this.ops.run("thread/archive", p.opId, async () => {
      const rt = await this.findThread(p.threadId);
      if (!rt || rt.deleted) throw notActed("thread_not_found", `no thread ${String(p.threadId)}`);
      return this.withLegacyRetention(rt, "archive", async () => {
        await this.requireRetentionSingleton(rt, "archive");
        const provider = await this.gated(rt, "threadArchive", "archive");
        this.assertRetentionWorkSettled(rt, "archive");
        await provider.archive!(rt.record.native);
        let stopReason: string | undefined;
        try { this.assertRetentionWorkSettled(rt, "archive"); }
        catch (error) { stopReason = (error as Error).message; }
        rt.record.archived = true;
        rt.record.userArchived = true;
        rt.record.protectedArchive = stopReason ? true : undefined;
        await rt.saveRecord();
        this.dashboards?.threadRemoved(rt.id);
        this.updateIndex(rt);
        if (stopReason) throw rpc("retention_stopped", `${stopReason} The harness archived the session. HIRD kept it visible.`);
        return {};
      });
    });
  }

  /** `thread/unarchive`, with the harness's own unarchive (under `threadArchive`). */
  async threadUnarchive(p: { opId: string; threadId: string }): Promise<void> {
    await this.ops.run("thread/unarchive", p.opId, async () => {
      const rt = await this.findThread(p.threadId);
      if (!rt || rt.deleted) throw notActed("thread_not_found", `no thread ${String(p.threadId)}`);
      return this.withLegacyRetention(rt, "restore", async () => {
        await this.requireRetentionSingleton(rt, "restore");
        const away = this.storeAway(rt);
        if (away) throw notActed("provider_unavailable", away);
        const inst = this.registry.get(rt.record.instance);
        const provider = inst?.provider;
        if (!provider || typeof provider.unarchive !== "function" || !(inst!.descriptor.capabilities ?? []).includes("threadArchive")) {
          throw notActed("capability_missing", "this thread's provider cannot unarchive threads");
        }
        this.assertRetentionWorkSettled(rt, "restore");
        await provider.unarchive(rt.record.native);
        rt.record.archived = false;
        rt.record.userArchived = false;
        rt.record.protectedArchive = undefined;
        await rt.saveRecord();
        this.updateIndex(rt);
        return {};
      });
    });
  }

  private async requireRetentionSingleton(rt: ThreadRuntime, action: "archive" | "restore" | "delete",
    evidence?: Map<string, NativeDeleteMember>): Promise<void> {
    const root = this.mesh?.addressOf?.(rt.id);
    if (!root) throw notActed("family_confirmation_required", "HIRD could not verify that this thread has no workers.");
    const reviewed = await this.familyForecast({ root, action }, undefined, evidence);
    const blocker = reviewed.blockers[0] ?? reviewed.members.flatMap((member) => member.blockers)[0];
    if (blocker) throw notActed(blocker.code, blocker.detail);
    if (reviewed.remoteBranches.length || reviewed.members.length !== 1 || reviewed.members[0]?.address !== root
      || reviewed.members[0]?.nativeScope !== root) {
      const reason = action === "delete" ? "Deleting the harness session may affect its workers."
        : "Verify and confirm the entire family before archiving or restoring it.";
      throw notActed("family_confirmation_required", reason);
    }
  }

  private async readStandaloneDelete(rt: ThreadRuntime, invoked?: HarnessProvider) {
    const intent = rt.record.standaloneDeleteIntent;
    const instance = intent && this.registry.get(intent.instance);
    const provider = instance?.provider;
    const matches = () => !!intent && !rt.deleted && rt.record.standaloneDeleteIntent === intent
      && rt.record.instance === intent.instance && rt.record.storeKey === intent.storeKey
      && this.registry.get(intent.instance)?.provider === provider && instance?.descriptor.store.key === intent.storeKey
      && rt.record.native === intent.observation.info.native && rt.record.createdAt === intent.threadCreatedAt;
    if (!intent || !provider?.observeDelete || (invoked && provider !== invoked) || !matches()) {
      throw new Error("The reviewed thread or harness store changed during Delete.");
    }
    const probe = (async () => {
      const observed = await provider.observeDelete!(intent.observation);
      if (invoked || observed.disposition !== "partial" || !provider.lookupThread) return observed;
      // An arriving question may have grown the native rollout. A changed
      // footprint still prevents a removal claim. The same live native
      // session can be used to answer its question.
      const current = await provider.lookupThread(intent.observation.info.native);
      if (!current) return observed;
      const reviewed = intent.observation.info;
      if (current.native !== reviewed.native || current.createdAt !== reviewed.createdAt
        || (current.parent ?? null) !== (reviewed.parent ?? null)) {
        throw new Error("A different native session appeared during Delete recovery.");
      }
      return { disposition: "present" as const, detail: observed.detail };
    })();
    if (!invoked && !(await within(probe, NOW_INTERRUPT_WAIT_MS))) {
      throw new Error("The harness did not finish checking the interrupted Delete.");
    }
    const observed = await probe;
    if (!matches()) throw new Error("The reviewed thread or harness store changed during Delete.");
    return observed;
  }

  private async saveStandaloneDeleteObservation(rt: ThreadRuntime, disposition?: "unchanged" | "removed" | "partial" | "present"): Promise<void> {
    const present = disposition === "unchanged" || disposition === "present";
    rt.record.nativeDeleteInterrupted = disposition === "removed" ? "removed"
      : present ? undefined : "unverified";
    const intent = rt.record.standaloneDeleteIntent;
    // A request admitted during the call carries its own durable recovery
    // flag. An unreadable request ledger still needs the original fence.
    if (disposition === "removed" || (present && !rt.requestLedgerUnknown
      && !this.requestStorage.has(rt))) {
      delete rt.record.standaloneDeleteIntent;
    }
    try { await rt.saveRecord(); }
    catch (error) {
      rt.record.standaloneDeleteIntent = intent;
      throw error;
    }
  }

  /**
   * `thread/delete` (D110). The native call precedes local removal. If work
   * arrives inside that call, reconcile the native outcome and keep the HIRD
   * journal. Local-only deletion leaves the native session undiscovered.
   */
  async threadDelete(client: ClientLink, p: { opId: string; threadId: string; alsoInHarness?: boolean }): Promise<void> {
    await this.ops.run("thread/delete", p.opId, async () => {
      const rt = await this.findThread(p.threadId);
      if (!rt || rt.deleted) throw notActed("thread_not_found", `no thread ${String(p.threadId)}`);
      return this.withLegacyRetention(rt, "delete", async () => {
        await this.refreshExternal(rt);
        this.checkWriter(rt, client, true);
        let verifyNativeRemoval: (() => void) | undefined;
        if (p.alsoInHarness === true) {
          const provider = await this.gated(rt, "threadDelete", "remove");
          const evidence = new Map<string, NativeDeleteMember>();
          await this.requireRetentionSingleton(rt, "delete", evidence);
          const [reviewed] = evidence.values();
          if (!reviewed || !provider.observeDelete || provider !== this.provider(rt)) {
            throw notActed("capability_missing", "The harness cannot verify the native Delete footprint.");
          }
          const instance = rt.record.instance;
          const store = rt.record.storeKey;
          const nativeId = rt.record.native;
          if (!store) throw notActed("family_changed", "The harness store could not be verified for Delete.");
          this.assertRetentionWorkSettled(rt);
          this.assertStandaloneDeleteAdmission(rt);
          const earlierRequests = new Set(rt.requests.values());
          rt.record.standaloneDeleteIntent = {
            opId: p.opId, instance, storeKey: store, threadCreatedAt: rt.record.createdAt, observation: reviewed,
          };
          try { await rt.saveRecord(); }
          catch (error) {
            throw notActed("retention_journal_unavailable", `Could not save the native Delete intent: ${(error as Error).message}`);
          }
          let nativeError: string | undefined;
          try { await provider.remove!(nativeId); }
          catch (error) { nativeError = (error as Error).message; }
          let observed: Awaited<ReturnType<Core["readStandaloneDelete"]>> | undefined;
          let observationError: string | undefined;
          try { observed = await this.readStandaloneDelete(rt, provider); }
          catch (error) { observationError = (error as Error).message; }
          let workBlocker: string | undefined;
          try {
            this.assertRetentionWorkSettled(rt);
            this.assertStandaloneDeleteAdmission(rt);
            if ([...rt.requests.values()].some((request) => !earlierRequests.has(request))) {
              throw notActed("retention_stopped", "A request arrived while the harness was deleting this thread.");
            }
          } catch (error) { workBlocker = (error as Error).message; }
          if (workBlocker || observed?.disposition !== "removed") {
            const disposition = observed?.disposition;
            await this.saveStandaloneDeleteObservation(rt, disposition);
            const native = observed?.detail ?? observationError ?? (disposition === "removed" ? "The harness session was removed."
              : disposition === "unchanged" ? nativeError ?? "The harness session is still present."
                : "HIRD could not verify complete removal of the harness session.");
            const message = [workBlocker, native, "HIRD kept the thread and its history."].filter(Boolean).join(" ");
            this.noticeItem(rt, "warning", message);
            this.updateIndex(rt);
            throw rpc(workBlocker || disposition === "unchanged" ? "retention_stopped" : "outcome_unknown", message);
          }
          verifyNativeRemoval = () => {
            if ([...rt.requests.values()].some(request => !earlierRequests.has(request))) {
              throw rpc("outcome_unknown", "A request arrived while the harness was deleting this thread. HIRD kept the thread and its history.");
            }
            this.recordStandaloneRemoval(instance, store, nativeId);
          };
        }
        await this.forget(rt, () => {
          if (verifyNativeRemoval) {
            try { this.assertRetentionWorkSettled(rt); }
            catch (error) {
              const message = error instanceof NotActed ? error.error.message : (error as Error).message;
              throw rpc("outcome_unknown", `${message} HIRD kept the thread and its history.`);
            }
            verifyNativeRemoval();
          } else {
            this.assertRetentionWorkSettled(rt);
            const next = new Set(this.forgotten).add(this.nativeKey(rt.record.instance, rt.record.native));
            this.saveForgotten(next);
            this.forgotten = next;
          }
        });
        return {};
      }, p.alsoInHarness === true);
    });
  }

  private retiredBinding(instance: string, store: string | null | undefined, native: string): boolean {
    return this.retention.committedNativeDelete(instance, store, native)
      || this.standaloneDeleted.has(JSON.stringify([instance, store, native]));
  }

  private removedNativeBinding(rt: ThreadRuntime): boolean {
    const { instance, storeKey, native } = rt.record;
    return this.retiredBinding(instance, storeKey, native);
  }

  targetInbox(): ReturnType<Channels["inbox"]> {
    const inbox = this.channels.inbox();
    inbox.requests.push(...this.deletedQuestions.pending());
    return inbox;
  }

  async respondInbox(client: ClientLink, requestId: string, response: unknown): Promise<void> {
    if (this.deletedQuestions.owns(requestId)) {
      await this.deletedQuestions.respond(requestId, response, ({ instance, store }) => {
        const current = this.registry.get(instance);
        return current?.descriptor.store.key === store ? current.provider ?? undefined : undefined;
      });
    } else {
      await this.channels.respond(undefined, requestId, response, client);
    }
  }

  private saveForgotten(natives: ReadonlySet<string>, deleted: ReadonlySet<string> = this.standaloneDeleted): void {
    this.opts.persistence.replaceSync(this.forgottenFile, "forgotten.json", JSON.stringify({ natives: [...natives], deleted: [...deleted] }));
  }

  private recordStandaloneRemoval(instance: string, store: string, native: string): void {
    const key = JSON.stringify([instance, store, native]);
    const deleted = new Set(this.standaloneDeleted).add(key);
    try {
      this.saveForgotten(this.forgotten, deleted);
      this.standaloneDeleted.add(key);
    } catch (error) {
      throw rpc("outcome_unknown", `The harness removed the session but HIRD could not record the removal: ${(error as Error).message}`);
    }
  }

  private isForgotten(instanceId: string, native: string): boolean {
    return this.forgotten.has(this.nativeKey(instanceId, native));
  }

  /** An explicit lookup found a forgotten session: it is wanted again. */
  private remember(instanceId: string, native: string): void {
    const key = this.nativeKey(instanceId, native);
    if (this.forgotten.has(key)) {
      const next = new Set(this.forgotten);
      next.delete(key);
      this.saveForgotten(next);
      this.forgotten = next;
    }
  }

  private async forget(rt: ThreadRuntime, verify?: () => void): Promise<void> {
    await this.requestWrites.get(rt)?.catch(() => {});
    await this.queueWrites.get(rt)?.catch(() => {});
    await rt.journal?.drain();
    await rt.drainRecord(() => {
      // The final check, admission cutoff and local removal form one event-loop step.
      if (rt.journal?.hasUncommittedEntries) throw rpc("pending_work_unknown", "HIRD kept the thread while its journal has uncommitted work.");
      verify?.();
      this.opts.persistence.assertWritable("thread removal");
      rt.deleted = true;
      this.voice.endThread(rt.id, "The thread was removed.");
      this.calls.endThread(rt.id, "The thread was removed.");
      for (const rec of rt.requests.values()) this.questionWaiters.get(rec)?.(null);
      this.spoolSweepDue.delete(rt);
      this.spoolSweepDeferred.delete(rt);
      this.spoolSizes.delete(rt.id);
      for (const w of rt.queue.splice(0)) w.reject(rpc("thread_not_found", "the thread was deleted"));
      if (rt.flushTimer) clearTimeout(rt.flushTimer);
      for (const { inputBytes } of rt.pendingDeltas.values()) if (inputBytes) this.opts.persistence.releaseInput(inputBytes);
      rt.pendingDeltas.clear();
      rt.journal?.destroy();
      fs.rmSync(rt.dir, { recursive: true, force: true });
      this.threads.delete(rt.id);
      this.textSearch?.remove(rt.id);
      this.byNative.delete(rt.record.instance, rt.record.native, rt.id);
      this.uploads.removeThread(rt.uploadsKey);
      // A handoff transcript is pinned to its thread: it goes with it.
      if (rt.record.handoffTranscript) fs.rmSync(path.dirname(rt.record.handoffTranscript), { recursive: true, force: true });
    });
    // Only once the removal can no longer be refused: a thread that stays keeps its mail,
    // its wakes and waiters, and its open dialogs. The thread is gone either way, so a failure
    // here is reported and the removal still completes below.
    for (const [what, step] of [["dialogs", () => this.channels.threadRemoved(rt.id)], ["mesh mail", () => this.mesh?.threadRemoved(rt)], ["dashboard", () => this.dashboards?.threadRemoved(rt.id)]] as const) {
      try { await step(); }
      catch (error) { this.opts.log(`thread ${rt.id} was removed, but its ${what} could not be withdrawn: ${(error as Error).message}`); }
    }
    await this.opts.persistence.syncDirectory(this.threadsDir);
    if (!this.threads.has(rt.id) && this.index.remove(rt.id)) this.broadcast("thread/removed", { threadId: rt.id, token: this.index.token });
    this.activity.emit();
  }

  // ── Provider events ────────────────────────────────────────────────────────────────────

  private needsMetadata(rt: ThreadRuntime): boolean {
    const r = rt.record;
    // The old event fallback used the daemon home and no title for an interactive thread.
    return r.metadataPending ?? (r.kind === "codex" && r.originKind === "interactive" && r.cwd === this.opts.home && !r.title);
  }

  private metadataFailed(rt: ThreadRuntime): boolean {
    return this.metadataReads.get(rt)?.failedAt !== undefined;
  }

  private recoverMetadata(instance: Instance, rt: ThreadRuntime, force = false): Promise<void> | undefined {
    const provider = instance.provider;
    if (!provider?.lookupThread) return;
    const state = this.metadataReads.get(rt) ?? { pending: null };
    if (state.pending) return state.pending;
    // A notification can precede the initial rollout write. A later observation can retry a
    // failed read without issuing one RPC for every item or delta in the meantime.
    if (!force && state.failedAt !== undefined && Date.now() - state.failedAt < 1000) return;
    const store = instance.descriptor.store.key;
    const native = rt.record.native;
    const stillPending = () => !this.closing && !rt.deleted && instance.provider === provider && instance.descriptor.store.key === store && this.needsMetadata(rt);
    state.pending = Promise.resolve().then(async () => {
      if (!stillPending()) return;
      const info = await provider.lookupThread!(native);
      if (!stillPending()) return;
      if (info?.native === native && info.cwd) await this.discovered(instance, info);
      else {
        state.failedAt = Date.now();
        this.updateIndex(rt);
      }
    }).catch((e) => {
      this.opts.log(`metadata for ${native} from ${instance.config.id} failed: ${(e as Error).message}`);
      if (stillPending()) {
        state.failedAt = Date.now();
        this.updateIndex(rt);
      }
    }).finally(() => {
      state.pending = null;
    });
    this.metadataReads.set(rt, state);
    return state.pending;
  }

  private async applyIngress(record: Positioned<ProviderEvent>, live: boolean): Promise<void> {
    const { source, fact, position } = record;
    if (fact.type === "descriptorChanged" || fact.type === "rateLimitsChanged") return;
    const binding = this.observationBinding(source.instance, source.store);
    const native = "thread" in fact ? fact.thread : fact.type === "threadChanged" ? fact.info.native : undefined;
    while (native && this.pendingStarts.has(source.instance)) {
      const bound = this.observedThreadId(source.instance, native, binding);
      if (bound) {
        const rt = this.threads.get(bound);
        const opening = rt && this.threadOpening(rt);
        if (!opening) break;
        await opening;
        continue;
      }
      await new Promise<void>((wake) => {
        const listeners = this.ingressStarts.get(source.instance) ?? new Set();
        listeners.add(wake);
        this.ingressStarts.set(source.instance, listeners);
      });
    }
    if (this.closing) throw new Error("provider observation reached a closed session");
    const size = incomingBytes(fact);
    // The ingress reader owns the carrier workspace while a large tool result is spooled.
    // It cannot consume a second reservation larger than the session queue itself.
    const fits = this.opts.persistence.fitsInput(size);
    const toolBody = "item" in fact && fact.item.kind === "toolCall" && typeof fact.item.output === "string";
    if (!fits && !toolBody) throw new Error("the provider observation exceeds the session input bound");
    const bytes = fits ? size : 0;
    while (!this.opts.persistence.reserveInput(bytes)) await this.opts.persistence.waitForCapacity();
    const work = this.onProviderEvent(source.instance, fact, binding, {
      bytes, retained: false,
      ingress: { id: `${source.generation}:${source.ordinal}`, position, store: source.store, replay: !live },
    });
    if (work === false) throw new Error("could not apply an admitted provider observation");
    await work;
  }

  private hasProviderGap(rt: ThreadRuntime): boolean {
    return this.providerIngress?.gaps.some(gap => gap.instance === rt.record.instance && gap.store === rt.record.storeKey) ?? false;
  }

  private showProviderGap(gap: CoverageGap): void {
    const id = `provider-history-gap:${sha256Hex(JSON.stringify(gap)).slice(0, 32)}`;
    for (const rt of this.allThreads()) {
      if (rt.record.instance !== gap.instance || rt.record.storeKey !== gap.store) continue;
      const key = `${rt.id}:${id}`;
      if (this.providerGapNotices.has(key)) continue;
      const journal = this.journalOf(rt);
      if (journal.itemStateAt(id, journal.headSeq)) continue;
      const item: Item = {
        id, turnId: rt.activeTurn ?? "", kind: "notice", status: "completed", noticeKind: "warning",
        text: `History may be incomplete since ${gap.gapSince}. Reopen this thread to read the history the provider still has.`,
      };
      this.providerGapNotices.add(key);
      const work = this.appendDurable(rt, { type: "itemCompleted", item })
        .then(() => { rt.projection = null; })
        .finally(() => this.providerGapNotices.delete(key));
      this.trackProviderEvent("could not publish a provider history gap", work);
    }
  }

  private onProviderEvent(instanceId: string, ev: ProviderEvent, binding: ProviderEventBinding,
    reserved?: InputAdmission): void | Promise<void> | false {
    if (ev.type === "descriptorChanged" || ev.type === "rateLimitsChanged") return;
    let admission: InputAdmission;
    try { admission = reserved ?? { bytes: incomingBytes(ev), retained: false }; }
    catch (error) {
      this.providerInputFailed = true;
      this.opts.log(`[${instanceId}] could not account for ${ev.type} input: ${error}`);
      return false;
    }
    if (!reserved && !this.opts.persistence.reserveInput(admission.bytes)) {
      if (!this.pressureReported.has(instanceId)) {
        this.pressureReported.add(instanceId);
        this.opts.log(`[${instanceId}] storage is behind on provider input; the source must pause or recover its stream`);
      }
      recordCount("provider input backpressure");
      return false;
    }
    if (!this.opts.persistence.inputIsSlow) this.pressureReported.delete(instanceId);
    const native = "thread" in ev ? ev.thread : ev.type === "threadChanged" ? ev.info.native : undefined;
    const key = native === undefined ? undefined : this.nativeKey(instanceId, native);
    const ingress = admission.ingress;
    const id = native === undefined ? undefined : this.observedThreadId(instanceId, native, binding);
    const rt = id ? this.threads.get(id) : undefined;
    // Hold observations before creating an async tail. Otherwise a later event
    // can reach the new binding while the earlier event is still buffered.
    if (!ingress && native !== undefined && ((!rt && this.pendingStarts.has(instanceId)) || (rt && this.threadOpening(rt)))) {
      this.bufferEvent(instanceId, ev, admission, binding);
      return;
    }
    const arriving = ev.type === "requestRaised" ? rt : undefined;
    if (arriving) this.arrivingRequests.set(arriving, (this.arrivingRequests.get(arriving) ?? 0) + 1);
    const finish = () => {
      if (!admission.retained) this.opts.persistence.releaseInput(admission.bytes);
      if (arriving) {
        const remaining = this.arrivingRequests.get(arriving)! - 1;
        if (remaining) this.arrivingRequests.set(arriving, remaining);
        else this.arrivingRequests.delete(arriving);
      }
    };
    const starting = rt && this.turnBegins.get(rt);
    const previous = (key === undefined ? undefined : this.providerTails.get(key)) ?? (starting && !starting.settled
      // Wait for the turn's start to be saved, but do not drop the thread's later events
      // when that save fails: its failure is reported where it happens.
      ? starting.committed.catch(() => undefined) : undefined);
    try {
      const handle = () => this.handleProviderEvent(instanceId, ev, binding, admission);
      const work = previous ? previous.then(handle) : handle();
      if (!work) {
        finish();
        return;
      }
      if (ev.type === "requestResolved") {
        const rec = rt?.requests.get(ev.requestId);
        if (rec && !this.requestConfirmations.has(rec)) this.requestConfirmations.set(rec, work);
      }
      const confirm = "persisted" in ev ? ev.persisted : undefined;
      const handled = confirm ? work.catch((error: unknown) => {
        confirm(error);
        throw error;
      }) : work;
      const settled = handled.finally(finish);
      const background = this.trackProviderEvent(`provider event ${ev.type} from ${instanceId} failed`, settled);
      const pending = ingress ? settled : background;
      if (key !== undefined) {
        this.providerTails.set(key, pending);
        const clear = () => {
          if (this.providerTails.get(key) !== pending) return;
          this.providerTails.delete(key);
          if (rt?.journal?.mayReclaimOutputs && this.spoolSweepDeferred.has(rt)) this.scheduleOutputSweep(rt);
        };
        void pending.then(clear, clear);
      }
      return pending;
    } catch (e) {
      finish();
      if ("persisted" in ev) ev.persisted?.(e);
      this.providerInputFailed = true;
      this.opts.log(`provider event ${ev.type} from ${instanceId} failed: ${(e as Error).stack ?? e}`);
      if (ingress) return Promise.reject(e);
    }
  }

  private trackProviderEvent(label: string, settled: Promise<void>): Promise<void> {
    const pending = settled.catch((error) => {
      this.providerInputFailed = true;
      this.opts.log(`${label}: ${error}`);
    });
    this.providerEvents.add(pending);
    void pending.then(() => this.providerEvents.delete(pending));
    return pending;
  }

  private async handleProviderEvent(instanceId: string, ev: ProviderEvent, binding: ProviderEventBinding, admission?: InputAdmission): Promise<void> {
    if (this.closing) {
      if (admission?.ingress) throw new Error("provider observation reached a closed session");
      if ("persisted" in ev) ev.persisted?.(new Error("provider input arrived after shutdown drain"));
      return;
    }
    const { instance, store } = binding;
    if (!instance) {
      if (admission?.ingress) throw new Error(`provider ${instanceId} is unavailable for ingress recovery`);
      if ("persisted" in ev) ev.persisted?.(new Error("provider instance is no longer registered"));
      return;
    }
    // Not about a thread: the registry's listeners (re-probe; rate limits, session/ratelimits.ts) take these.
    if (ev.type === "descriptorChanged" || ev.type === "rateLimitsChanged") return;
    if (ev.type === "threadChanged") {
      if (this.retiredBinding(instanceId, store, ev.info.native)) return;
      const known = this.observedThreadId(instanceId, ev.info.native, binding);
      if (!known && (this.isForgotten(instanceId, ev.info.native)
        || this.retention.deletedNative(instanceId, store, ev.info.native, ev.info.createdAt))) return;
      if (!known && this.caps.autoDiscover === false
        && !(ev.info.parent && this.observedThreadId(instanceId, ev.info.parent, binding))) return;
      await this.discovered(instance, ev.info, undefined, store, binding);
      return;
    }
    if (ev.type === "threadRemoved") {
      const id = this.observedThreadId(instanceId, ev.thread, binding);
      const rt = id ? this.threads.get(id) : undefined;
      // Native events may arrive after a stopped Delete or after reconnect.
      // Only a reviewed commit can forget the local record.
      if (rt && !rt.deleted && !this.retentionFencesThread(rt.id)
        && rt.record.nativeDeleteInterrupted !== "removed") {
        if (rt.committedRecord.nativeDeleteInterrupted !== "reported") {
          rt.record.nativeDeleteInterrupted = "reported";
          await rt.saveRecord();
        }
        const noticeId = `notice:native-delete:${rt.id}`;
        const journal = this.journalOf(rt);
        if (!journal.itemStateAt(noticeId, journal.headSeq)) {
          const item: Item = { id: noticeId, turnId: "", kind: "notice", status: "completed", noticeKind: "warning",
            text: this.nativeDeleteUnavailable(rt, rt.committedRecord)! };
          await this.appendDurable(rt, { type: "itemCompleted", item }, undefined, undefined, undefined, admission);
        }
        this.updateIndex(rt);
      }
      return;
    }
    const id = this.observedThreadId(instanceId, ev.thread, binding);
    let rt = id ? this.threads.get(id) : undefined;
    if (store && this.retiredBinding(instanceId, store, ev.thread)) {
      if (ev.type === "requestRaised") {
        await this.deletedQuestions.observe({ instance: instanceId, store, native: ev.thread, requestId: ev.requestId }, ev.request);
      } else if (ev.type === "requestResolved") {
        await this.deletedQuestions.confirm({ instance: instanceId, store, native: ev.thread, requestId: ev.requestId });
      } else if (ev.type === "requestExpired") {
        await this.deletedQuestions.unavailable({ instance: instanceId, store, native: ev.thread, requestId: ev.requestId });
      }
      if ("persisted" in ev) ev.persisted?.();
      return;
    }
    if (!rt) {
      // An observation alone does not import new external sessions when discovery is off.
      if (ev.type === "threadObserved" && this.caps.autoDiscover === false) return;
      // A conversation the user deleted from HIRD only stays out.
      if (this.isForgotten(instanceId, ev.thread)) {
        if (ev.type !== "requestRaised") {
          if ("persisted" in ev) ev.persisted?.();
          return;
        }
        this.remember(instanceId, ev.thread);
      }
      if (instance.config.kind === "codex") {
        // Events and approvals must reach the journal even if we do not yet know how to file
        // the conversation. In particular an externally spawned sub-agent can arrive here.
        rt = await this.createThread(instance, ev.thread, { cwd: "", originKind: "programmatic", metadataPending: true }, false, store);
      } else {
        rt = await this.discovered(instance, { native: ev.thread, cwd: this.opts.home, createdAt: nowIso(), updatedAt: nowIso(), originKind: "interactive" }, undefined, store, binding);
      }
    }
    if (!rt || rt.deleted) {
      // Discovery can wait on local storage while Delete publishes the proof.
      if (ev.type === "requestRaised") {
        if (!store || !this.retiredBinding(instanceId, store, ev.thread)) {
          throw new Error("a provider request reached a removed thread binding");
        }
        await this.deletedQuestions.observe({ instance: instanceId, store, native: ev.thread, requestId: ev.requestId }, ev.request);
      }
      if ("persisted" in ev) ev.persisted?.();
      return;
    }
    if (this.needsMetadata(rt) && this.currentObservation(instanceId, binding) && !this.storeAway(rt)) void this.recoverMetadata(instance, rt);
    switch (ev.type) {
      case "threadObserved":
        return;
      case "runningCommands": {
        if (admission?.ingress && rt.commandInventoryPosition !== undefined
          && admission.ingress.position <= rt.commandInventoryPosition) return;
        const had = !!rt.runningCommands.length;
        rt.commandController = ev.controller;
        await this.reconcileCommands(rt, ev.commands, ev.confirmed !== false, admission);
        this.updateIndex(rt);
        if (had !== !!rt.runningCommands.length) this.activity.emit();
        return;
      }
      case "turnStarted": {
        if (rt.activeTurn === ev.turnId) {
          if (admission?.ingress?.replay && !this.journalOf(rt).entries().some(({ event }) => event.type === "turnStarted" && event.turnId === ev.turnId)) {
            return this.appendObserved(rt, { type: "turnStarted", turnId: ev.turnId, origin: ev.origin ?? "external", at: ev.at ?? nowIso() }, admission);
          }
          return;
        }
        if (rt.expectTurn && (!ev.origin || ev.origin === rt.expectTurn.origin)) {
          const x = rt.expectTurn;
          return this.turnBegan(rt, ev.turnId, x.origin, x.parts, x.driver, x.items, x.opId, admission, x.leading);
        }
        this.threadViews.set(rt, this.committedThreadView(rt));
        rt.activeTurn = ev.turnId;
        const origin = ev.origin ?? "external";
        rt.turnOrigin = origin;
        rt.driver = ev.origin === "user" ? rt.compactDriver : null;
        rt.lastStatus = null;
        const runtime = rt.saveRuntime();
        return this.appendDurable(rt, { type: "turnStarted", turnId: ev.turnId, origin, at: ev.at ?? nowIso() },
          runtime, undefined, undefined, admission).then(async () => {
          if (!admission?.ingress?.replay) await this.settleSupersededQuestionDismissals(rt, ev.turnId);
          if (rt.driver) this.appendControl(rt);
          await this.mesh?.turnStarted(rt, ev.turnId, origin);
          this.updateIndex(rt);
          this.activity.emit();
        });
      }
      case "turnCompleted":
        return this.completeTurn(rt, ev, admission);
      case "itemStarted":
      case "itemUpdated":
      case "itemCompleted": {
        if (admission?.ingress && this.journalOf(rt).hasIngress(admission.ingress.id)) return;
        if (ev.type !== "itemUpdated" && !admission?.ingress?.replay) this.touchActivity(rt);
        const item = clone(ev.item);
        // A provider has to identify an outside human prompt explicitly.
        if (item.kind === "userMessage" && (item.sentFrom?.type !== "outsideHird" || rt.record.subagent)) delete item.sentFrom;
        const final = ev.type === "itemCompleted";
        const confirm = "persisted" in ev ? ev.persisted : undefined;
        if (item.kind === "notice") {
          const journal = this.journalOf(rt);
          const lastNotice = (id: string) => journal.entries().findLast(({ event }) =>
            event.type === "itemCompleted" && event.item.kind === "notice" && event.item.id === id)?.event;
          if (coversHookFeedback(item, (id) => !!lastNotice(id))) {
            confirm?.();
            return;
          }
          if (final && hookCount(item)) {
            const last = lastNotice(item.id);
            incrementHookCount(item, last?.type === "itemCompleted" ? last.item : undefined);
            // Replay uses the ingress identity above, and the committed journal count
            // also survives replacing the adapter while the native turn keeps running.
            this.stampItem(rt, item, true);
            return this.appendDurable(rt, { type: "itemCompleted", item }, undefined, undefined, undefined, admission)
              .then(() => confirm?.());
          }
        }
        if (confirm && this.journalOf(rt).entries().some(({ event }) => event.type === "itemCompleted" && event.item.id === item.id)) {
          confirm();
          return;
        }
        const durable = (item.kind === "toolCall" && (item.workflow !== undefined || !!item.images?.length)) ||
          (item.kind === "notice" && item.id.startsWith("notice:command:")) ||
          (final && item.kind === "agentMessage" && !!rt.record.spawnedBy);
        const writer = item.kind === "toolCall" ? rt.outputs.get(item.id) : undefined;
        const suppliedOutput = item.kind === "toolCall" && typeof item.output === "string";
        const record = (outputVersion?: string) => {
          this.stampItem(rt, item, final);
          const meta = outputVersion && item.kind === "toolCall" ? { output: { version: outputVersion, bytes: item.outputBytes! } } : undefined;
          const closeWriter = writer && (final || (suppliedOutput && outputVersion !== writer.version));
          if (durable || meta || closeWriter || confirm) {
            return this.appendDurable(rt, { type: ev.type, item }, undefined, meta, undefined, admission).then(() => {
              if (closeWriter && rt.outputs.get(item.id) === writer) {
                rt.outputs.delete(item.id);
                this.scheduleOutputSweep(rt);
              }
              confirm?.();
            });
          }
          return this.appendObserved(rt, { type: ev.type, item }, admission);
        };
        if (item.kind === "toolCall") return this.boundToolOutput(rt, item).then(record);
        return record();
      }
      case "itemDelta": {
        if (admission?.ingress) return this.applyIngressDelta(rt, ev, admission);
        if (ev.field === "output") {
          const kept = this.trackOutput(rt, ev.itemId, ev.delta);
          if (kept) this.delta(rt, ev.itemId, "output", kept, admission);
          return;
        }
        if (ev.field === "text" || ev.field === "reasoning") this.delta(rt, ev.itemId, ev.field, ev.delta, admission);
        return;
      }
      case "planProposed": {
        return rt.plans.admit({ nativeId: ev.nativeId, turnId: ev.turnId, markdown: ev.markdown, at: nowIso(),
          ...(ev.requestId ? { requestId: ev.requestId } : {}) }).then(async plan => {
          if (!plan) { ev.persisted?.(); return; }
          const item: Item = { kind: "proposedPlan", id: `proposal:${plan.revision}`, turnId: plan.turnId, status: "completed", revision: plan.revision };
          if (!this.journalOf(rt).entries().some(({ event }) => event.type === "itemCompleted" && event.item.id === item.id)) {
            this.stampItem(rt, item, true);
            await this.appendDurable(rt, { type: "itemCompleted", item }, undefined, undefined, undefined, admission);
          }
          ev.persisted?.();
        }).catch(err => { ev.persisted?.(err); throw err; });
      }
      case "requestRaised":
        return this.recordProviderRequest(rt, ev, admission, binding).then(() => ev.persisted?.());
      case "requestResolved": {
        const rec = rt.requests.get(ev.requestId);
        if (!rec || rec.state === "resolved" || rec.state === "dismissed") {
          if (rec && admission?.ingress?.replay) return this.recoverIngressRequestChange(rt, rec, admission);
          ev.persisted?.();
          return;
        }
        const invoked = this.approvalTimings.get(rec);
        if (invoked !== undefined) {
          this.approvalTimings.delete(rec);
          if (ev.by === "client") recordTime("approval provider invocation to confirmation event", invoked);
        }
        const resolution: RequestResolution = { by: "elsewhere", at: nowIso() };
        if (ev.by === "client" && rec.automatic) {
          resolution.by = "hirdd";
          resolution.automatic = rec.automatic;
        } else if (ev.by === "client" && rec.resolution?.by === "parent") {
          resolution.by = "parent";
        } else if (ev.by === "client" && rec.submittedBy) {
          resolution.by = "client";
          resolution.clientId = rec.submittedBy.key;
          if (rec.submittedBy.host) resolution.clientHost = rec.submittedBy.host;
        }
        const answer = this.redact(rec, ev.answer) ?? (ev.by === "client" ? rec.resolution?.answer : undefined);
        if (answer) resolution.answer = answer;
        return this.setRequestState(rt, rec, "resolved", resolution, undefined, false, admission).then(() => ev.persisted?.());
      }
      case "requestExpired": {
        const rec = rt.requests.get(ev.requestId);
        if (rec) this.approvalTimings.delete(rec);
        if (rec?.dismissStop && rec.state === "pending") {
          ev.persisted?.();
          return;
        }
        if (rec?.state === "pending" && (rec.recoveredQuestion || (this.isQuestion(rec) && rec.recoveredPending))) {
          await this.editRequests(rt, async () => {
            if (rec.state !== "pending" || rec.dismissStop) return;
            const next: RequestRecord = { ...rec, providerRequestGone: true };
            await this.saveObservedRequest(rt, next);
            Object.assign(rec, next);
            await this.publishQuestionDismissibility(rt, rec);
          });
          ev.persisted?.();
          return;
        }
        if (rec && (rec.state === "pending" || rec.state === "submitted")) {
          return this.setRequestState(rt, rec, "expired", null, undefined, false, admission).then(() => ev.persisted?.());
        }
        if (rec?.state === "expired" && admission?.ingress?.replay) return this.recoverIngressRequestChange(rt, rec, admission);
        ev.persisted?.();
        return;
      }
      case "controlChanged":
        this.setExternal(rt, ev.control);
        return;
      case "fastRefused": {
        // The harness would not run it fast: the setting goes off, so the toggle shows off
        // and the next turns are not asked for it again (D133). The notice says why.
        if (rt.record.fast) {
          delete rt.record.fast;
          await rt.saveRecord();
          this.updateIndex(rt);
        }
        return;
      }
      case "settingsChanged": {
        if (ev.applied.model) rt.record.model = ev.applied.model;
        return this.computeEffective(rt).then(async (effective) => {
          if (rt.deleted) return;
          await this.appendObserved(rt, { type: "settingsChanged", effective: { ...effective, applied: { ...effective.applied, ...ev.applied } } }, admission);
          this.updateIndex(rt);
        });
      }
      case "usageUpdated": {
        const u: ThreadEvent = { type: "usageUpdated" };
        if (ev.tokens) u.tokens = ev.tokens;
        if (ev.context) u.context = ev.context;
        return this.appendObserved(rt, u, admission);
      }
    }
  }

  private requestCardFromLedger(rec: RequestRecord): Item | undefined {
    if (rec.meshQuestion) return this.meshQuestionItem(rec);
    if (rec.raised || rec.openingItem) return this.raisedRequestItem(rec);
    return undefined;
  }

  private unreadableRequestCardId(checkpointId: string): string {
    return `unreadable-request:${sha256Hex(checkpointId).slice(0, 24)}`;
  }

  private unreadableRequestCard(checkpointId: string, request?: RequestRecord): Item {
    const id = request?.itemId ?? this.unreadableRequestCardId(checkpointId);
    return { id, turnId: request?.turnId ?? "", status: "inProgress", kind: "request", requestKind: "question", state: "unknown",
      requestId: request?.requestId ?? id, questions: [{ id: "unreadable", text: "HIRD could not read this saved request." }] };
  }

  private raisedRequestItem(rec: RequestRecord): Item {
    if (!rec.raised && rec.openingItem) {
      return { ...rec.openingItem, state: rec.state, ...(rec.resolution ? { resolution: rec.resolution } : {}) };
    }
    const { request, at, blocking } = rec.raised!;
    return {
      id: rec.itemId, turnId: rec.turnId, status: "inProgress", startedAt: at, kind: "request",
      requestId: rec.requestId, state: rec.state, ...(rec.resolution ? { resolution: rec.resolution } : {}),
      blocking, ...request,
    } as Item;
  }

  private async recordProviderRequest(rt: ThreadRuntime, ev: Extract<ProviderEvent, { type: "requestRaised" }>, admission?: InputAdmission,
    binding = this.observationBinding(rt.record.instance, rt.record.storeKey)): Promise<void> {
    const source = binding.instance?.provider;
    const req = clone(ev.request);
    if (req.requestKind === "approval" && ev.delegablePlanExit && !ev.userRule &&
        ev.turnId && rt.turnOrigin === "mesh" && !this.subagentReadOnly(rt) && this.mesh?.planExitParent?.(rt)) {
      req.approvalKind = "workerPlanExit";
      req.title = "Leave plan mode";
      req.decisions = req.decisions?.filter(d => d.id === "allow" || d.id === "deny")
        .map(d => ({ ...d, label: d.id === "allow" ? "Leave plan mode" : "Keep planning" }));
    }
    const secret = req.requestKind === "question" ? (req.questions ?? []).filter((q) => q.secret).map((q) => q.id) : [];
    const rec: RequestRecord = {
      requestId: ev.requestId, itemId: `request:${ev.requestId}`, turnId: ev.turnId, requestKind: req.requestKind,
      state: "pending", secretQuestions: secret, raised: { request: req, blocking: ev.blocking ?? true, at: nowIso() },
    };
    if (rt.record.standaloneDeleteIntent) rec.recoveredPending = true;
    if (req.requestKind === "approval" && !ev.userRule) rec.approval = req;
    const recorded = await this.editRequests(rt, async () => {
      if (rt.requests.has(rec.requestId)) return null;
      await this.saveObservedRequest(rt, rec);
      let auto: ReturnType<Core["automaticApproval"]> = null;
      if (!this.admissionStopped && this.currentObservation(rt.record.instance, binding)
        && !admission?.ingress?.replay && !this.requestStorage.has(rt) && !rt.requestLedgerUnknown
        && !this.requestProtectedByDelete(rt.id)) {
        auto = this.automaticApproval(rt, req, ev.mode ?? null, ev.userRule ?? null);
      }
      if (auto) {
        // Persist the admission and the intended automatic answer before it can leave HIRD.
        const submitted: RequestRecord = { ...rec, automatic: auto.automatic, state: "submitted",
          resolution: { by: "hirdd", automatic: auto.automatic, answer: auto.answer, at: nowIso() } };
        try {
          await rt.saveRequests(submitted);
          Object.assign(rec, submitted);
        } catch {
          auto = null;
          await this.saveObservedRequest(rt, rec);
        }
      }
      const item = this.raisedRequestItem(rec);
      if (item.kind === "request" && rec.state === "pending" && this.isQuestion(rec)) {
        const capability = this.questionDismissal(rt, rec);
        item.dismissible = capability !== null;
        if (capability?.kind === "stop") item.dismissStopsTurn = true;
      }
      await this.appendDurable(rt, { type: "itemStarted", item }, undefined, undefined, undefined, admission);
      rt.requests.set(rec.requestId, rec);
      return { auto };
    });
    if (!recorded) {
      const current = rt.requests.get(rec.requestId)!;
      if (admission?.ingress?.replay) await this.recoverIngressRequestStart(rt, current, admission);
      await this.editRequests(rt, () => this.publishQuestionDismissibility(rt, current));
      return;
    }
    if (recorded.auto) this.approveAutomatically(rt, rec, recorded.auto.answer, source);
    else {
      this.updateIndex(rt);
      this.activity.emit();
      this.mesh?.requestRaised(rt, rec);
    }
  }

  private recoverIngressRequestStart(rt: ThreadRuntime, rec: RequestRecord, admission: InputAdmission): Promise<void> {
    return this.editRequests(rt, async () => {
      const journal = this.journalOf(rt);
      if (!rec.raised || journal.itemStateAt(rec.itemId, journal.headSeq)) return;
      const unsubmitted = rec.automatic && rec.state === "submitted" && journal.complete;
      const restored: RequestRecord = unsubmitted ? { ...rec, state: "pending", automatic: undefined, resolution: undefined } : rec;
      const snapshot = unsubmitted ? rt.saveRequests(restored) : undefined;
      await this.appendDurable(rt, { type: "itemStarted", item: this.raisedRequestItem(restored) }, snapshot, undefined, undefined, admission);
      if (unsubmitted) Object.assign(rec, restored);
    });
  }

  private recoverIngressRequestChange(rt: ThreadRuntime, rec: RequestRecord, admission: InputAdmission): Promise<void> {
    return this.editRequests(rt, async () => {
      const journal = this.journalOf(rt);
      const current = journal.itemStateAt(rec.itemId, journal.headSeq);
      if (current?.kind === "request" && current.state === rec.state) return;
      await this.appendDurable(rt, {
        type: "requestChanged", requestId: rec.requestId, itemId: rec.itemId, state: rec.state,
        ...(rec.resolution ? { resolution: rec.resolution } : {}),
      }, undefined, undefined, undefined, admission);
    });
  }

  private async publishQuestionDismissibility(rt: ThreadRuntime, rec: RequestRecord): Promise<void> {
    if (rec.state !== "pending" || !this.isQuestion(rec)) return;
    const journal = this.journalOf(rt);
    const item = journal.itemStateAt(rec.itemId, journal.headSeq);
    const capability = this.questionDismissal(rt, rec);
    const dismissible = capability !== null;
    const dismissStopsTurn = capability?.kind === "stop" || rec.dismissStop !== undefined;
    if (item?.kind !== "request" || (item.dismissible === dismissible && (item.dismissStopsTurn ?? false) === dismissStopsTurn)) return;
    await this.appendDurable(rt, {
      type: "requestChanged", itemId: rec.itemId, requestId: rec.requestId, state: "pending", dismissible, dismissStopsTurn,
    });
  }

  private async completeTurn(rt: ThreadRuntime, ev: Extract<ProviderEvent, { type: "turnCompleted" }>, admission?: InputAdmission): Promise<void> {
    const at = rt.turnOrigin === "mesh" ? new Date().toISOString() : ev.at ?? nowIso();
    const stop = this.stopTimings.get(rt);
    if (stop?.turn === ev.turnId) {
      recordTime("stop provider invocation to completion event", stop.invoked);
      this.stopTimings.delete(rt);
    }
    this.flushDeltas(rt);
    for (const r of rt.requests.values()) {
      if (r.turnId !== ev.turnId) continue;
      if (r.meshQuestion) {
        await this.endMeshQuestion(rt, r, ev.status === "interrupted" && !r.recoveredPending);
        continue;
      }
      // A mesh or browser permission prompt or a schedule proposal is hirdd's own, not the harness's: it outlives the turn.
      if (hirdOwnRequest(r)) continue;
      if (r.state === "pending" && r.dismissStop) continue; // settle the explicit dismissal after the durable turn ending
      if (r.state === "pending" && (r.recoveredQuestion || (this.isQuestion(r) && r.recoveredPending))) {
        // Recovered requests remain visible until the user can settle them.
        if (r.recoveredQuestion) r.recoveredQuestion.detached = true;
      }
      else if (r.state === "pending" && !rt.record.nativeDeleteInterrupted && !this.requestProtectedByDelete(rt.id)) {
        await this.setRequestState(rt, r, "expired", null);
      }
      else if (r.state === "submitted") await this.setRequestState(rt, r, "unknown", null);
    }
    const status = rt.interruptReason === "update" && ev.status === "interrupted" ? "interruptedByUpdate" : ev.status;
    if (ev.status === "interrupted" && rt.effective?.capabilities?.includes("planMode")) {
      for (const plan of await rt.plans.list()) {
        if (plan.turnId === ev.turnId && plan.status === "proposed") {
          await rt.plans.transition(plan.revision, "proposed", "cancelled");
        }
      }
    }
    if (status === "interruptedByUpdate") {
      const notice: Item = { id: `notice:update:${ev.turnId}`, turnId: ev.turnId, status: "completed", kind: "notice", noticeKind: "interruptedByUpdate", text: "This turn was interrupted because hirdd was updated." };
      this.append(rt, { type: "itemStarted", item: notice });
      this.append(rt, { type: "itemCompleted", item: notice });
    }
    const done: ThreadEvent = { type: "turnCompleted", turnId: ev.turnId, status, at };
    if (ev.error) done.error = ev.error;
    if (ev.usage) done.usage = ev.usage;
    await this.appendDurable(rt, done, undefined, undefined, undefined, admission);
    // Scheduled with the ending, before it is acknowledged to the provider (P630).
    if (ev.limit) await this.resumeAtLimit(rt, ev.turnId, ev.limit.resetsAt ?? null);
    ev.persisted?.();
    await this.settleStoppedQuestionDismissals(rt, ev.turnId);
    for (const rec of rt.requests.values()) {
      if (rec.turnId === ev.turnId && rec.state === "pending" && this.isQuestion(rec)) {
        await this.editRequests(rt, () => this.publishQuestionDismissibility(rt, rec));
      }
    }
    await this.mesh?.turnFinishing(rt, ev.turnId, status, ev.error ?? null);
    const hadDriver = !!rt.driver;
    if (rt.activeTurn === ev.turnId) {
      rt.activeTurn = null;
      rt.turnOrigin = null;
      rt.driver = null;
    }
    rt.interruptReason = null;
    rt.lastStatus = status;
    rt.waiting.clear();
    const runtime = rt.saveRuntime();
    try {
      if (hadDriver) this.appendControl(rt);
      rt.record.updatedAt = nowIso();
      await rt.saveRecord();
    } finally {
      await runtime;
    }
    this.updateIndex(rt);
    this.journalOf(rt).requestCompaction();
    this.activity.emit();
    await this.mesh?.turnCompleted(rt, ev.turnId, at);
    this.resumeMeshAnswers(rt);
    if (rt.canDispatch()) this.afterIdle(rt);
    // A turn ended in this checkout: its git status may have changed.
    if (rt.record.repo) void this.gitStatus.refresh(rt.record.repo.root, true);
  }

  /**
   * The account's usage limit ended this turn (P630). Only an instance set to **Resume when it
   * resets**, and only a thread not waiting for an answer from the user, gets one wake at the
   * reset the harness reported. HIRD never answers a pending request for it.
   */
  private async resumeAtLimit(rt: ThreadRuntime, turnId: TurnId, resetsAt: string | null): Promise<void> {
    const inst = this.registry.get(rt.record.instance);
    if (inst?.config.onLimit !== "resumeAtReset" || !(inst.descriptor.capabilities ?? []).includes("limitReached")) return;
    if (rt.pendingRequestCount() > 0 || rt.deleted || rt.record.archived || rt.record.hold) return;
    const at = resetsAt ? Date.parse(resetsAt) : NaN;
    if (!Number.isFinite(at) || at <= Date.now()) {
      await this.journalMeshNotice(rt, {
        id: `notice:limit:${turnId}`, turnId, status: "completed", kind: "notice", noticeKind: "warning",
        text: "HIRD will not resume this thread by itself: the harness did not say when the limit resets.",
      });
      return;
    }
    try { this.mesh?.limitReached?.(rt, at); }
    catch (error) { this.opts.log(`limit wake for ${rt.id}: ${(error as Error).message}`); }
  }

  /** Item timestamps: when it appeared, and when it reached a final state ("Thought for 4s"). */
  private stampItem(rt: ThreadRuntime, item: Item, final: boolean): void {
    const now = nowIso();
    const known = rt.itemStarts.get(item.id) ?? (rt.projection?.get(item.id) as Item | undefined)?.startedAt ?? null;
    if (!item.startedAt) {
      if (known) item.startedAt = known;
      else if (!final) item.startedAt = now;
    }
    const finished = final || item.status === "completed" || item.status === "failed" || item.status === "declined";
    if (finished) {
      if (!item.completedAt) item.completedAt = now;
      rt.itemStarts.delete(item.id);
    } else if (item.startedAt) {
      rt.itemStarts.set(item.id, item.startedAt);
    }
  }

  private bufferEvent(instanceId: string, event: ProviderEvent, admission: InputAdmission, binding: ProviderEventBinding): void {
    admission.retained = true;
    const list = this.buffered.get(instanceId) ?? [];
    list.push({ event, admission, binding });
    this.buffered.set(instanceId, list);
  }

  // ── Bounded tool output ────────────────────────────────────────────────────────────────

  private outputFile(rt: ThreadRuntime, itemId: string, version?: string): string {
    const name = sha256Hex(itemId).slice(0, 32);
    return path.join(rt.dir, "outputs", `${name}${version ? `.${sha256Hex(version).slice(0, 32)}` : ""}.out`);
  }

  private toolOutputSource(rt: ThreadRuntime, itemId: string, item?: Extract<Item, { kind: "toolCall" }>, reference?: { version: string; bytes: number }) {
    const version = reference?.version ?? (item?.outputTruncated ? rt.nativeOutputVersions.get(itemId) : undefined);
    const file = this.outputFile(rt, itemId, version);
    const spool = version || !item || item.outputTruncated ? fs.lstatSync(file, { throwIfNoEntry: false }) : undefined;
    return { file, spool, version, bytes: reference?.bytes ?? item?.outputBytes ?? spool?.size };
  }

  get outputSpoolBytes(): number {
    let bytes = 0;
    for (const value of this.spoolSizes.values()) bytes += value;
    return bytes;
  }

  private measureOutputs(rt: ThreadRuntime): void {
    if (Date.now() - (this.spoolMeasuredAt.get(rt) ?? 0) >= 5000) this.scheduleOutputSweep(rt);
  }

  private scheduleOutputSweep(rt: ThreadRuntime): void {
    this.spoolSweepDue.add(rt);
    if (this.spoolSweep || this.admissionStopped) return;
    this.spoolSweep = new Promise<void>((resolve) => setImmediate(resolve)).then(async () => {
      for (const thread of this.spoolSweepDue) {
        if (this.admissionStopped) break;
        this.spoolSweepDue.delete(thread);
        await this.sweepOutputs(thread);
      }
    }).finally(() => { this.spoolSweep = undefined; });
  }

  private async sweepOutputs(rt: ThreadRuntime): Promise<void> {
    try {
      this.spoolMeasuredAt.set(rt, Date.now());
      await this.opts.persistence.runMaintenance(async () => {
        const dir = path.join(rt.dir, "outputs");
        const entries = await fs.promises.readdir(dir).catch((error: NodeJS.ErrnoException) => {
          if (error.code === "ENOENT") return [];
          throw error;
        });
        if (entries.length) this.spoolFilesSeen.add(rt);
        let bytes = 0;
        let deferred = false;
        for (let start = 0; start < entries.length; start += 64) {
          if (start) await new Promise<void>((resolve) => setImmediate(resolve));
          const journal = rt.journal;
          const mayReclaim = !rt.deleted && journal?.mayReclaimOutputs && !rt.projectionLoading
            && !this.providerTails.has(this.nativeKey(rt.record.instance, rt.record.native));
          const keep = new Set<string>();
          if (mayReclaim) {
            for (const [id, reference] of journal.outputReferences()) keep.add(this.outputFile(rt, id, reference.version));
            for (const [id, version] of rt.nativeOutputVersions) keep.add(this.outputFile(rt, id, version));
            for (const track of rt.outputs.values()) keep.add(track.file);
          }
          for (const name of entries.slice(start, start + 64)) {
            const file = path.join(dir, name);
            const stat = fs.lstatSync(file, { throwIfNoEntry: false });
            if (!stat?.isFile()) continue;
            // Legacy unversioned spools can be named implicitly by older transcript items.
            const versioned = /^[0-9a-f]{32}\.[0-9a-f]{32}\.out(?:\.tmp-\d+-[0-9a-f]{8})?$/.test(name);
            if (mayReclaim && versioned && !keep.has(file)) {
              this.opts.persistence.assertWritable("tool output reclamation");
              fs.unlinkSync(file);
            } else {
              bytes += stat.size;
              if (versioned && !mayReclaim) deferred = true;
            }
          }
        }
        if (bytes && !rt.deleted) this.spoolSizes.set(rt.id, bytes);
        else this.spoolSizes.delete(rt.id);
        if (deferred) this.spoolSweepDeferred.add(rt);
        else this.spoolSweepDeferred.delete(rt);
      });
    } catch (error) {
      this.opts.log(`thread ${rt.id}: could not inspect or reclaim output spools: ${error}`);
    }
  }

  /** Records streamed output; returns the part that still fits the inline head. */
  private async applyIngressDelta(rt: ThreadRuntime, ev: Extract<ProviderEvent, { type: "itemDelta" }>, admission: InputAdmission): Promise<void> {
    if (!ev.delta || this.journalOf(rt).hasIngress(admission.ingress!.id)) return;
    const event: ThreadEvent = { type: "itemDelta", itemId: ev.itemId, field: ev.field, delta: ev.delta };
    if (ev.field === "output") {
      event.delta = this.trackOutput(rt, ev.itemId, ev.delta);
      const track = rt.outputs.get(ev.itemId)!;
      await this.sealStreamOutput(rt, track);
      await this.appendDurable(rt, event, undefined, { output: { version: track.version, bytes: track.bytes } }, undefined, admission);
    } else if (ev.field === "text" || ev.field === "reasoning") {
      await this.appendDurable(rt, event, undefined, undefined, undefined, admission);
    }
  }

  private trackOutput(rt: ThreadRuntime, itemId: string, delta: string): string {
    this.opts.persistence.assertWritable("tool output spool");
    const t = rt.outputs.get(itemId) ?? this.resumeOutput(rt, itemId);
    if (t.failure) throw t.failure.error;
    const bytes = Buffer.from(delta);
    try {
      const fd = fs.openSync(t.file, fs.constants.O_WRONLY | fs.constants.O_APPEND);
      try {
        writeCompleteSync(fd, bytes, t.file);
      } finally {
        fs.closeSync(fd);
      }
    } catch (error) {
      t.failure = { error };
      this.opts.persistence.failed("tool output spool", error, t.file);
      throw error;
    }
    t.bytes += bytes.length;
    this.spoolFilesSeen.add(rt);
    this.measureOutputs(rt);
    if (t.headBytes >= OUTPUT_HEAD_BYTES) {
      t.truncated = true;
      return "";
    }
    const kept = utf8Head(delta, OUTPUT_HEAD_BYTES - t.headBytes);
    t.headBytes += Buffer.byteLength(kept);
    if (kept.length < delta.length) t.truncated = true;
    return kept;
  }

  private resumeOutput(rt: ThreadRuntime, itemId: string): OutputTrack {
    const journal = this.journalOf(rt);
    const confirmed = journal.outputReference(itemId);
    const continuing = confirmed?.version.startsWith("output_") === true;
    const version = continuing ? confirmed!.version : randomId("output_", 12);
    const file = this.outputFile(rt, itemId, version);
    const track: OutputTrack = { file, version, bytes: 0, sealedBytes: 0, headBytes: 0, truncated: false };
    rt.outputs.set(itemId, track);
    try {
      if (continuing) {
        const bytes = confirmed!.bytes;
        const fd = this.openOutput(file, bytes, "r+");
        try {
          // Surviving unadvertised bytes can be the same callback the harness replays.
          // Keep exactly the confirmed prefix before continuing this stream.
          if (fs.fstatSync(fd).size > bytes) fs.ftruncateSync(fd, bytes);
        } finally {
          fs.closeSync(fd);
        }
        track.bytes = track.sealedBytes = bytes;
      } else {
        ensureDir(path.dirname(file));
        const fd = fs.openSync(file, "wx", 0o600);
        try {
          const last = confirmed ? undefined : journal.itemStateAt(itemId, journal.headSeq) ?? rt.projection?.get(itemId);
          const tool = last?.kind === "toolCall" ? last : undefined;
          const source = this.toolOutputSource(rt, itemId, tool, confirmed);
          if (!source.spool && (source.version || (tool?.outputTruncated && source.bytes !== undefined))) {
            throw new Error(`cannot continue missing tool output ${source.file}`);
          }
          if (source.spool) {
            const bytes = source.bytes ?? source.spool.size;
            const input = this.openOutput(source.file, bytes, "r");
            try {
              const block = Buffer.allocUnsafe(64 * 1024);
              for (let left = bytes; left > 0;) {
                const count = Math.min(left, block.length);
                const read = fs.readSync(input, block, 0, count, null);
                if (read !== count) throw new Error(`short read while continuing tool output ${source.file}`);
                writeCompleteSync(fd, block.subarray(0, read), file);
                left -= read;
              }
            } finally {
              fs.closeSync(input);
            }
            track.bytes = bytes;
          } else if (tool?.output) {
            const prefix = Buffer.from(tool.output);
            writeCompleteSync(fd, prefix, file);
            track.bytes = prefix.length;
          }
        } finally {
          fs.closeSync(fd);
        }
      }
      track.headBytes = Math.min(track.bytes, OUTPUT_HEAD_BYTES);
      track.truncated = track.bytes > OUTPUT_HEAD_BYTES;
      return track;
    } catch (error) {
      track.failure = { error };
      this.opts.persistence.failed("tool output spool recovery", error, file);
      throw error;
    }
  }

  private openOutput(file: string, required: number, mode: "r" | "r+"): number {
    const found = fs.lstatSync(file);
    if (!found.isFile() || found.size < required) throw new Error(`cannot read committed tool output ${file}`);
    const fd = fs.openSync(file, mode);
    try {
      const opened = fs.fstatSync(fd);
      if (opened.dev === found.dev && opened.ino === found.ino && opened.size >= required) return fd;
      throw new Error(`committed tool output ${file} changed during open`);
    } catch (error) {
      fs.closeSync(fd);
      throw error;
    }
  }

  /** Bounds a tool call's output: a head, its true size, and the rest kept for reading on demand. */
  private async boundToolOutput(rt: ThreadRuntime, item: Extract<Item, { kind: "toolCall" }>): Promise<string | undefined> {
    const track = rt.outputs.get(item.id);
    const full = typeof item.output === "string" ? item.output : null;
    const size = full !== null ? Buffer.byteLength(full) : track?.bytes ?? 0;
    let version: string | undefined;
    if (full !== null && size > OUTPUT_HEAD_BYTES) {
      this.opts.persistence.assertWritable("tool output publication");
      version = sha256Hex(full);
      const file = this.outputFile(rt, item.id, version);
      const recorded = rt.journal?.outputReference(item.id)?.version ?? rt.nativeOutputVersions.get(item.id);
      if (recorded !== version || fs.lstatSync(file, { throwIfNoEntry: false })?.size !== size) {
        ensureDir(path.dirname(file));
        await this.opts.persistence.replaceStream(file, "tool output spool", [full]);
        await this.opts.persistence.syncDirectory(rt.dir);
      }
      item.output = utf8Head(full, OUTPUT_HEAD_BYTES);
      item.outputTruncated = true;
      item.outputBytes = size;
    } else if (full === null && track) {
      if (track.failure) throw track.failure.error;
      item.output = await this.toolOutputHead(track.file, track.bytes);
      item.outputTruncated = track.truncated;
      item.outputBytes = track.bytes;
    } else if (full === null) {
      const confirmed = rt.journal?.outputReference(item.id);
      if (confirmed) {
        version = confirmed.version;
        item.output = await this.toolOutputHead(this.outputFile(rt, item.id, version), confirmed.bytes);
        item.outputTruncated = true;
        item.outputBytes = confirmed.bytes;
      }
    } else if (full !== null && track && track.truncated) {
      // The final item carries less than was streamed: keep what was streamed.
      item.output = await this.toolOutputHead(track.file, track.bytes);
      item.outputTruncated = true;
      item.outputBytes = track.bytes;
    }
    if (!version && track && item.outputTruncated) {
      await this.sealStreamOutput(rt, track);
      version = track.version;
    }
    if (!version && item.outputTruncated) {
      const prior = rt.journal?.outputReference(item.id);
      if (prior && prior.bytes === item.outputBytes) version = prior.version;
    }
    return version;
  }

  private async sealStreamOutput(rt: ThreadRuntime, track: OutputTrack): Promise<void> {
    if (track.failure) throw track.failure.error;
    if (track.sealedBytes >= track.bytes) return;
    const file = await fs.promises.open(track.file, "r+");
    try {
      await this.opts.persistence.syncOpenFile(file.fd, "tool output spool", path.dirname(track.file));
      if (track.sealedBytes === 0) await this.opts.persistence.syncDirectory(rt.dir);
    } finally {
      await file.close();
    }
    track.sealedBytes = track.bytes;
  }

  private async toolOutputHead(name: string, bytes: number): Promise<string> {
    const file = await fs.promises.open(name, "r");
    try {
      const buffer = Buffer.alloc(Math.min(bytes, OUTPUT_HEAD_BYTES + 4));
      const { bytesRead } = await file.read(buffer, 0, buffer.length, 0);
      if (bytesRead !== buffer.length) throw new Error(`tool output spool ${name} ended during read`);
      return utf8Head(buffer.toString("utf8"), OUTPUT_HEAD_BYTES);
    } finally {
      await file.close();
    }
  }

  // ── Hand-over and shutdown ─────────────────────────────────────────────────────────────

  /** "Update now": interrupt every running turn, marked as interrupted by an update. */
  async interruptAllForUpdate(timeoutMs = 2000): Promise<void> {
    const running = this.allThreads().filter((rt) => rt.activeTurn);
    await Promise.all(
      running.map(async (rt) => {
        const turn = rt.activeTurn!;
        rt.interruptReason = "update";
        const provider = this.registry.get(rt.record.instance)?.provider;
        await Promise.race([provider?.interrupt(rt.record.native, turn).catch(() => {}), new Promise((r) => setTimeout(r, timeoutMs))]);
        if (rt.activeTurn === turn) {
          await this.handleProviderEvent(rt.record.instance, { type: "turnCompleted", thread: rt.record.native, turnId: turn, status: "interrupted" },
            this.observationBinding(rt.record.instance, rt.record.storeKey));
        }
      }),
    );
  }

  diagnostics(extra: Array<{ title: string; lines: string[] }>): DiagnosticsGetResult {
    const sections = [...extra];
    for (const inst of this.registry.all()) {
      const d = inst.descriptor;
      const threads = this.allThreads().filter((t) => t.record.instance === inst.config.id).length;
      sections.push({
        title: d.displayName,
        lines: [
          `instance: ${d.instance} (${d.kind})`,
          `status: ${d.status}${d.statusMessage ? ` — ${d.statusMessage}` : ""}`,
          `backend: ${d.backend}`,
          `harness version: ${d.harnessVersion ?? "unknown"}`,
          `models: ${(d.models ?? []).length}${d.modelsComplete ? "" : " (incomplete listing)"}`,
          `threads: ${threads}${this.index.staleInstances().includes(d.instance) ? " (last scan incomplete)" : ""}`,
          `revision: ${d.revision}`,
          ...(this.providerIngress?.gaps.filter(gap => gap.instance === d.instance)
            .map(gap => `History may be incomplete since ${gap.gapSince} for an affected provider store.`) ?? []),
        ],
      });
    }
    return { sections };
  }

  historyLoad(): string[] {
    let projections = 0;
    let items = 0;
    for (const rt of this.threads.values()) {
      if (rt.projection) { projections++; items += rt.projection.length; }
    }
    const { active, queued } = this.historyReader.load;
    return [`history scans active=${active} queued=${queued}; projections=${projections} items=${items}`];
  }

  providerIngressLoad(): string[] {
    if (!this.providerIngress) return [];
    const progress = this.providerIngress.storage.progress;
    const pressure = this.providerIngress.pressure;
    const application = this.providerIngress.applicationProgress;
    return [
      `provider ingress: disk bytes=${progress.diskBytes} queued bytes=${progress.pendingBytes} committed=${progress.committed} applied=${progress.applied}`,
      `provider ingress application: processed=${application.processed} unapplied=${application.unapplied} uncheckpointed=${application.uncheckpointed} oldest unapplied ms=${application.oldestUnappliedMs ?? "n/a"}`,
      `provider ingress ${pressure.blockedCarriers ? "behind" : "ready"}: retained bytes=${pressure.retainedBytes} blocked carriers=${pressure.blockedCarriers}`,
      `provider decode: reserved bytes=${this.providerDecode.progress.bytes} peak reserved bytes=${this.providerDecode.progress.peak} blocked=${this.providerDecode.progress.blocked}`,
      ...(this.providerDetachIssue ? [`provider shutdown: ${this.providerDetachIssue}`] : []),
      ...(progress.failure ? [`provider ingress stalled: ${progress.failure}`] : []),
      ...this.providerIngress.gaps.slice(0, 32).map(gap => `[${gap.instance}] History may be incomplete since ${gap.gapSince}.`),
    ];
  }

  /** Release files opened before recovery failed, without writing a clean checkpoint. */
  async abandonRecovery(): Promise<void> {
    await this.quiesce();
    await this.journalMaintenance;
    await this.spoolSweep;
    this.terminals.shutdown();
    void this.targetBrowser.close();
    this.voice.shutdown();
    await this.maintenance.dispose();
    this.calls.shutdown();
    await this.gitStatus.close();
    await this.index.close(false);
    for (const rt of this.threads.values()) {
      await rt.journal?.drain();
      rt.journal?.abandon();
    }
    await this.ops.close();
  }

  stopAdmission(): void {
    this.admissionStopped = true;
    this.journalsDue.clear();
    this.ops.stopAdmission();
    this.channels.stopAdmission();
    this.titleJobs.abort();
    this.closingRequestStorage = true;
    if (this.requestStorageTimer) clearTimeout(this.requestStorageTimer);
    this.requestStorageTimer = undefined;
    if (this.requestStorage.size) this.trackProviderEvent("request storage shutdown", this.retryRequestStorage());
    if (this.gitTimer) clearInterval(this.gitTimer);
    this.gitTimer = null;
    if (this.controlTimer) clearInterval(this.controlTimer);
    this.controlTimer = null;
    if (this.journalIdleTimer) clearInterval(this.journalIdleTimer);
    this.journalIdleTimer = null;
  }

  /** Drain effects first, then detach the providers while their journal sinks still exist. */
  quiesce(): Promise<boolean> {
    this.stopAdmission();
    return this.quiescing ??= (async () => {
      await this.retryRequestStorage();
      await this.ops.drain();
      await Promise.allSettled(this.familyWork);
      await this.channels.drain();
      await Promise.allSettled(this.dispatches);
      // All admitted starts have settled. Give any buffered observation its thread's
      // recovery route before an adapter waits for its terminal journal receipt.
      for (const instance of this.buffered.keys()) {
        this.pendingStarts.delete(instance);
        this.finishPendingStart(instance);
      }
      try {
        if (await within(this.registry.dispose(), PROVIDER_DISPOSE_WAIT_MS)) return true;
        this.providerDetachIssue = `disposal did not finish within ${PROVIDER_DISPOSE_WAIT_MS} ms`;
      } catch (error) {
        this.providerDetachIssue = "adapter disposal failed";
        this.opts.log(`stop: provider disposal failed: ${(error as Error).message}`);
      } finally {
        // At this point delivery through the registry has ended, but accepted
        // events can still drain into their journals and the native ingress log.
        this.registry.detach();
        this.providerIngress?.stopAdmission();
        await this.deletedQuestions.endRecovery();
        if (this.providerDetachIssue !== undefined) {
          this.opts.log(`stop: provider detach unverified, recovery required: ${this.providerDetachIssue}`);
        }
        if (this.providerIngress && !await this.providerIngress.close()) this.providerInputFailed = true;
        while (this.providerEvents.size) await Promise.allSettled(this.providerEvents);
        this.deletedQuestions.close();
        this.closing = true;
      }
      return false;
    })();
  }

  /**
   * Seals the stores after their sources have stopped. Git status is a cache.
   */
  async close(onInheritedProgress?: (done: number, total: number) => void): Promise<{
    clean: boolean; legacyReplaySafe: boolean; unmergedPendingWork: boolean; indexCheckpoint?: IndexCheckpoint;
  }> {
    this.btw.dispose();
    const providersQuiesced = await this.quiesce();
    await this.journalMaintenance;
    await this.spoolSweep;
    if (!(await within(this.gitStatus.idle().catch(() => {}), CLOSE_GIT_WAIT_MS))) {
      this.opts.log(`stop: git status still computing after ${CLOSE_GIT_WAIT_MS} ms; not waiting for it`);
    }
    this.terminals.shutdown();
    void this.targetBrowser.close();
    this.voice.shutdown();
    this.calls.shutdown();
    // A sign-in waiting in the browser does not outlive this daemon (its op has already answered).
    await this.maintenance.dispose();
    await this.gitStatus.close();
    let journalsSealed = providersQuiesced && !this.providerInputFailed;
    let legacyReplaySafe = true;
    let unmergedPendingWork = false;
    const ackCheckpoints: Promise<void>[] = [];
    const toSeal: Array<{ rt: ThreadRuntime; inherited: boolean }> = [];
    for (const rt of this.threads.values()) {
      if (!this.flushDeltas(rt)) journalsSealed = false;
      if (rt.requestLedgerUnknown || rt.queueLedgerUnknown || rt.hasSpilledRequests) unmergedPendingWork = true;
    }
    if (this.buffered.size) journalsSealed = false;
    await Promise.all([...this.threads.values()].map((rt) => rt.journal?.drain()));
    for (const rt of this.threads.values()) {
      if (rt.journal && !rt.journal.legacyReplaySafe) legacyReplaySafe = false;
      if (rt.journal?.needsSeal) {
        toSeal.push({ rt, inherited: rt.journal.needsInheritedSeal });
        continue;
      }
      if (rt.journal && !rt.journal.close()) journalsSealed = false;
      if (rt.journal) ackCheckpoints.push(rt.journal.waitForAckCheckpoint());
      try {
        if (!rt.deleted) syncDirectory(rt.dir);
      } catch (error) {
        this.opts.log(`stop: could not seal thread files: ${(error as Error).message}`);
        journalsSealed = false;
      }
    }
    if (toSeal.length) {
      let next = 0;
      let done = 0;
      const inheritedCount = toSeal.filter((entry) => entry.inherited).length;
      if (inheritedCount) onInheritedProgress?.(done, inheritedCount);
      const seal = async () => {
        for (let entry = toSeal[next++]; entry; entry = toSeal[next++]) {
          const { rt, inherited } = entry;
          if (!await rt.journal!.closeDurably(this.opts.persistence)) journalsSealed = false;
          await rt.journal!.waitForAckCheckpoint();
          try {
            if (!rt.deleted) await this.opts.persistence.syncDirectory(rt.dir);
          } catch (error) {
            this.opts.log(`stop: could not seal inherited thread files: ${(error as Error).message}`);
            journalsSealed = false;
          }
          if (inherited) {
            done++;
            if (done % 128 === 0 || done === inheritedCount) onInheritedProgress?.(done, inheritedCount);
          }
        }
      };
      await Promise.all([seal(), seal()]);
    }
    await Promise.all(ackCheckpoints);
    for (const rt of new Set([...this.spoolSweepDue, ...this.spoolSweepDeferred])) {
      if (this.spoolFilesSeen.has(rt) && !rt.deleted) await this.sweepOutputs(rt);
    }
    try {
      syncDirectory(this.threadsDir);
    } catch (error) {
      this.opts.log(`stop: could not seal the threads directory: ${(error as Error).message}`);
      journalsSealed = false;
    }
    let indexCheckpoint: IndexCheckpoint | undefined;
    try { indexCheckpoint = await this.index.close(true); }
    catch (error) {
      this.opts.log(`stop: could not seal the thread index: ${(error as Error).message}`);
      journalsSealed = false;
    }
    if (!await this.ops.close()) {
      this.opts.log("stop: an incomplete operation-log write prevented a clean checkpoint");
      journalsSealed = false;
    }
    return { clean: journalsSealed, legacyReplaySafe, unmergedPendingWork, indexCheckpoint };
  }

  /** Expose for tests: the last journal sequence of a thread. */
  position(threadId: string): JournalPosition {
    const j = this.journalOf(this.requireLoadedThread(threadId));
    return { epoch: j.epoch, seq: j.headSeq };
  }
}

export { lastSeqOf, applyDelta };

/** The user message a `!command` is journaled as (P344): the text `!command`, as a command. */
function shellParts(command: string): InputPart[] {
  return [{ type: "text", text: `!${command}`, role: "command" } as InputPart];
}

/** The provider's text with a block that is not part of the input's own words after it. */
function withProviderText(text: string, extra: string): string {
  return text ? `${text}\n\n${extra}` : extra;
}

/** A request hirdd raised itself, not the harness: it outlives its turn and only the user answers it. */
function hirdOwnRequest(r: RequestRecord): boolean {
  return hirdOwnedRequest(r.requestKind);
}
