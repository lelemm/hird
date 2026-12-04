import { Troubleshooter } from "./troubleshoot.js";
import { chooseWorkerMode, exceeds, neverAsks } from "../mesh/modes.js";
import { scheduledWakeFrame } from "../mesh/format.js";
import { BRIDGE_DISCONNECTED } from "../mesh/link.js";
import { hasQuestionReceipt, recordQuestionReceipt } from "../mesh/question-receipt.js";
import { answersByQuestion, validateQuestionAnswers } from "../mesh/user-questions.js";
import type { ThreadSetModeParams } from "../protocol/generated/types.js";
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
  AutomaticResolution,
  ControlChangedEvent,
  DiagnosticsGetResult,
  InputPart,
  Item,
  JournalPosition,
  ModelId,
  ProviderDescriptor,
  QuestionRequest,
  RequestResolution,
  RequestResponse,
  ThreadEffective,
  ThreadEvent,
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
  RequestRespondParams,
  TurnSteerParams,
  TurnInterruptParams,
  UploadPresence,
  Capability,
  ItemReadResult,
  Project,
  RepoLocation,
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
import { canonical } from "../protocol/json.js";
import { RpcError } from "../protocol/rpc.js";
import { InputOutcomeUnknown, PeerInputDenied } from "../providers/types.js";
import type { ExternalControl, HarnessProvider, MeshInputMessage, MeshToolResult, RaisedRequest, NativeArchiveMember, NativeDeleteMember, NativeId, NativeThreadInfo, ProviderEvent, ProviderFactory, ProviderInput, StartThreadParams, TurnOverrides } from "../providers/types.js";
import { CompactionUnconfirmed } from "../providers/types.js";
import { ProviderRegistry, type Instance } from "../providers/registry.js";
import { withoutSkillCatalog } from "../providers/markup.js";
import { restoreGeneratedImage } from "../providers/codex/mapping.js";
import { Emitter } from "../util/emitter.js";
import { ensureDir, nowIso, randomId, readJson, sha256Hex, syncDirectory, writeJsonAtomic } from "../util/fsx.js";
import { OUTPUT_HEAD_BYTES, Projection, applyDelta, clone, utf8Head } from "./items.js";
import { generateThreadTitle } from "./thread-title.js";
import { CommandExplanations } from "./command-explanations.js";
import { lastSeqOf, type JournalEntry, type JournalOptions, type WakeNotice } from "./journal.js";
import { NotActed, OpLog, type Reconciler } from "./ops.js";
import { PendingWriteUncertain } from "./pending-ledger.js";
import { ThreadIndex, type Holder } from "./thread-index.js";
import type { MessageSource } from "../protocol/generated/types.js";
import { ThreadRuntime, threadDirName, type Driver, type PlacementRecord, type QueuedEntry, type RequestRecord, type ThreadRecord, type Work } from "./thread.js";
import { UploadStore } from "./uploads.js";
import { HANDOFF_ITEM_BYTES, boundTranscript, cutoffTurn, itemsThrough, preamble, previewOf, renderTranscript, type AttachmentLookup, type RenderedTranscript } from "./handoff.js";
import { expandHomeAlias, normaliseRemote } from "./fsinfo.js";
import { GitStatusStore, gitRunner, resolveRepo, type GitRunner } from "./git.js";
import { ProjectStore, matchProject, projectRefFor, userProjectRef } from "./projects.js";
import { FolderTrust } from "./trust.js";
import { Limiter } from "../util/exec.js";
import { loadLaunchHook, type LaunchIdentity } from "./worker-launch.js";

export const PAGE_MAX_BYTES = 64 * 1024;
export const ITEM_READ_MAX = 512 * 1024;
const SNAPSHOT_TTL_MS = 10 * 60 * 1000;
/** The longest a stop waits for git status computations in flight. */
const CLOSE_GIT_WAIT_MS = 2000;
/** The longest a stop waits for the providers to close. */
const CLOSE_DISPOSE_WAIT_MS = 5000;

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
const REQUEST_STORAGE_RETRY_MS = 500;
/** How long a `now` delivery waits for an interrupted turn to end before giving up. */
const NOW_INTERRUPT_WAIT_MS = 5000;
/** A running turn whose harness has no such turn (its process is gone), as it is ended. */
const LOST_TURN = "the harness is not running this turn: its process ended without saying so. YAAC ended the turn; nothing was sent again";
const LOST_TURN_STOPPED = "its harness was no longer running the turn (its process had ended), so YAAC ended it";
/** Summaries of older conversations handed out by `thread/older`, so their ids work. */
const OLDER_MEMO_MAX = 5000;
const DEFAULT_CAPS: DiscoveryCaps = { autoDiscover: true, enabled: true, maxAgeDays: 30, maxThreads: 50 };

export interface CoreOptions {
  home: string;
  env: NodeJS.ProcessEnv;
  factories: ProviderFactory[];
  log: (line: string) => void;
  /** Delta coalescing: flush after this long… */
  coalesceMs: number;
  /** …or once this many bytes are pending. */
  coalesceBytes: number;
  journal: JournalOptions;
  /** The previous daemon stopped cleanly. */
  cleanStart: boolean;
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

// ── Agent mesh wiring (WP7) ──────────────────────────────────────────────────────────────
/**
 * What the agent mesh (`../mesh/`) hears from the session core. Every call site is guarded
 * (`this.mesh?.…`): the core works the same without a mesh.
 */
export interface CoreMeshHooks {
  /** Attach bounded catalog discovery to provider input, leaving the visible message intact. */
  catalogInput?(threadKey: string, text: string, origin: TurnOrigin, continuation: boolean): Promise<string>;
  /** A turn began (journaled already). */
  turnStarted(rt: ThreadRuntime, turnId: TurnId, origin: TurnOrigin): void;
  /** Record which messages started a turn, before its opening is committed. */
  turnInput(rt: ThreadRuntime, turnId: TurnId, items: Item[]): void;
  /**
   * A person gave the thread input — a message (started, queued, sent now, steered) or an
   * answer to one of its requests — before it is acted on (D164).
   */
  humanInput?(rt: ThreadRuntime): void;
  /** A user message is saved in the composer queue. */
  userMessageQueued?(rt: ThreadRuntime): void;
  /** Store any automatic reports before closing the turn in the journal. */
  turnFinishing(rt: ThreadRuntime, turnId: TurnId, status: string, error: string | null): void;
  /** A turn ended (journaled already), before queued work is dispatched. */
  turnCompleted(rt: ThreadRuntime, turnId: TurnId, at: string): void;
  cancelWake?(rt: ThreadRuntime, wakeId?: string): void;
  checkWakeEligibility?(rt: ThreadRuntime): void;
  /** Supplies daemon-authored notices whose transcript entries have been trimmed. */
  transcriptNotices(rt: ThreadRuntime): Item[];
  /** An item reached its final state. */
  itemCompleted(rt: ThreadRuntime, item: Item): void;
  /** A request was raised and journaled. */
  requestRaised(rt: ThreadRuntime, rec: RequestRecord): void;
  /** Adds the mesh's relationships to a summary. */
  decorate(rt: ThreadRuntime, summary: ThreadSummary): void;
  /** Answers a request the mesh raised (`meshPermission`). */
  respond(rt: ThreadRuntime, rec: RequestRecord, response: RequestResponse, client: ClientLink): Promise<void>;
  /** The thread's summary changed. */
  stateChanged(rt: ThreadRuntime): void;
  /** The thread is about to be forgotten (deleted). */
  threadRemoved(rt: ThreadRuntime): void;
  /** Whether the thread is part of a live orchestration (never cut by the discovery caps). */
  keeps?(rt: ThreadRuntime): boolean;
  /** The thread's hold was released (a message from its stopper, or the user). */
  holdReleased?(rt: ThreadRuntime): void;
  /** How the mesh names the thread's machine and the thread itself (a handoff's preamble). */
  whereIs?(rt: ThreadRuntime): { target: string; address: string };
  selfName?(): string;
  /** The mesh address of a thread on this target (a harness sub-agent's `spawnedBy`, D151). */
  addressOf?(threadId: string): string;
  /** The source's direct mesh children, including children on other targets. */
  childrenOf?(rt: ThreadRuntime): readonly string[];
  /** Verified ownership, independent of display-only native parent attribution. */
  retentionParent?(rt: ThreadRuntime): string | null;
  /** Work already accepted by the mesh that would be affected by retention. */
  retentionBlocker?(rt: ThreadRuntime, unsettledSenders: ReadonlySet<string>): string | null;
  retentionUnsettledSenders?(): ReadonlySet<string>;
  standaloneDeleteBlocker?(): string | null;
  deleteAdmissionBlocker?(addresses: readonly string[]): string | null;
}

/**
 * Capabilities a harness's own sub-agent (D151) never has in YAAC while it is read-only:
 * everything that would make YAAC a second writer, or change it in the harness.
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

const METADATA_PENDING = "Codex thread metadata is not available yet.";

/** The thread state a sub-agent's harness status stands for while YAAC runs no turn of it. */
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
  onFailed?: (error: Error) => void;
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
      : { control: "otherClient", controlHolder: holder.driverHost ?? "another YAAC client" };
  }
  return { control: "free", controlHolder: null };
}

const NOW_WHILE_ASKING = "the agent is waiting for an answer to its question or approval; a message can only be queued now (answering the card is what moves it on)";

/** The journal's last turn that started and did not end, if any. */
function openTurnOf(entries: readonly JournalEntry[]): { turnId: TurnId; origin: TurnOrigin | null } | null {
  for (let i = entries.length - 1; i >= 0; i--) {
    const ev = entries[i]!.event;
    if (ev.type === "turnCompleted") return null;
    if (ev.type === "turnStarted") return { turnId: ev.turnId, origin: (ev.origin as TurnOrigin | undefined) ?? null };
  }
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
  return `[YAAC] Your working directory is now ${to}. It was ${from}; paths earlier in this conversation refer to that folder.\n\n---\n\n`;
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
  get(instance: string, native: string, now: string | null): string | undefined {
    const list = this.map.get(this.key(instance, native)) ?? [];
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
  return `yaac-${hash.slice(0, 8)}-${hash.slice(8, 12)}-8${hash.slice(13, 16)}-${variant}${hash.slice(17, 20)}-${hash.slice(20)}`;
}

function rpc(code: string, message: string, data?: unknown): RpcError {
  return new RpcError(code, message, data);
}

function notActed(code: string, message: string, data?: unknown): NotActed {
  return new NotActed(new RpcError(code, message, data));
}

type MeshQuestionAnswer = {
  answer: RequestResponse;
  handoff?: NonNullable<MeshToolResult["questionHandoff"]>;
};

export class Core {
  readonly troubleshooter: Troubleshooter;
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
  readonly gitStatus: GitStatusStore;
  /** Folder trust in the harnesses (D147). */
  readonly folderTrust: FolderTrust;
  readonly clients = new Set<ClientLink>();
  /** Fires when running turns or pending requests change (idle tracking, hand-over). */
  readonly activity = new Emitter<void>();
  /** Fires with a thread id whenever a thread becomes held by yaacd and idle. */
  readonly heldAndIdle = new Emitter<string>();
  /** Fires with a checkout root whenever its git status changed (a commit, a push; the forge refreshes on it). */
  readonly gitChanged = new Emitter<string>();
  /** The agent mesh, when one is attached (WP7). */
  mesh: CoreMeshHooks | null = null;
  private threads = new Map<string, ThreadRuntime>();
  private readonly retentionAdmissions = new Map<string, number>();
  private readonly legacyRetention = new Set<string>();
  private readonly legacyNativeDeletes = new Set<string>();
  private readonly questionWaiters = new Map<RequestRecord, (result: MeshQuestionAnswer | null) => void>();
  private readonly acknowledgedQuestionAnswers = new WeakSet<RequestRecord>();
  /** Only observed changes with no durable copy are retained in memory here. */
  private readonly requestStorage = new Map<ThreadRuntime, Map<string, RequestRecord>>();
  private requestStorageTimer: NodeJS.Timeout | undefined;
  private closingRequestStorage = false;

  private byNative = new NativeIndex();
  /** Harness sub-agents (D151) of each parent, by `nativeKey(instance, parent native)`: thread ids. */
  private subagentKids = new Map<string, Set<string>>();
  private snapshots = new Map<string, Snapshot>();
  private pendingStarts = new Map<string, number>();
  private buffered = new Map<string, ProviderEvent[]>();
  private metadataReads = new WeakMap<ThreadRuntime, { pending: Promise<void> | null; failedAt?: number }>();
  private readonly threadsDir: string;
  private readonly git: GitRunner;
  private readonly gitLimiter: Limiter;
  private readonly repoLookups = new Map<string, Promise<RepoLocation | null>>();
  private gitTimer: NodeJS.Timeout | null = null;
  private controlTimer: NodeJS.Timeout | null = null;
  private controlTicking = false;
  /** `thread/older` results, by thread id: what is needed to bring one in when it is opened. */
  private olderMemo = new Map<string, { instance: string; store: string | null | undefined; info: NativeThreadInfo }>();
  private caps: DiscoveryCaps;
  private readonly capsFile: string;
  /** Harness sessions the user deleted from YAAC only (D110): discovery leaves them out. */
  private readonly forgottenFile: string;
  private readonly standaloneDeleted = new Set<string>();
  private forgotten: Set<string>;
  /** Threads the host keeps (`thread/keep`): never cut by the discovery caps. */
  private kept = new Set<string>();
  private readonly keepFile: string;

  constructor(readonly opts: CoreOptions) {
    this.threadsDir = path.join(opts.home, "threads");
    ensureDir(this.threadsDir);
    this.uploads = new UploadStore(opts.tempDir);
    this.registry = new ProviderRegistry(opts.home, opts.env, opts.log, (id) => this.clearInstanceCommands(id),
      (bytes, name) => this.uploads.storeToolImage(bytes, name));
    for (const f of opts.factories) this.registry.registerKind(f);
    this.index = new ThreadIndex(opts.home, opts.cleanStart);
    this.ops = new OpLog(path.join(opts.home, "ops.jsonl"), (method, opId, previous) => this.reconcileQueueOperation(method, opId, previous));
    this.retention = new RetentionJournal(opts.home, opts.log);
    this.deletedQuestions = new DeletedQuestions(opts.home, request => {
      this.broadcast("inbox/updated", { request });
      this.activity.emit();
    }, opts.log);
    this.channels = new Channels(opts.home, {
      thread: (id, nativeThreadId) => {
        const rt = id ? this.threads.get(id) : this.threadForDialog(nativeThreadId);
        return rt && !rt.deleted ? { id: rt.id, turnId: rt.activeTurn ?? "" } : undefined;
      },
      publishThread: (threadId, item, started) => {
        const rt = this.threads.get(threadId)!;
        this.append(rt, { type: started ? "itemStarted" : "itemUpdated", item }, undefined, true);
        this.updateIndex(rt);
      },
      broadcast: (method, params) => this.broadcast(method, params),
      activity: () => setImmediate(() => this.activity.emit()),
      log: opts.log,
    });
    this.projects = new ProjectStore(path.join(opts.home, "projects.json"));
    this.folderTrust = new FolderTrust(path.join(opts.home, "folder-trust.json"), opts.log);
    this.git = gitRunner(opts.env);
    this.gitLimiter = new Limiter(Math.max(1, opts.gitConcurrency ?? 2));
    this.gitStatus = new GitStatusStore(path.join(opts.home, "git-status.json"), this.git, this.gitLimiter, (root) => this.onGitChanged(root));
    this.registry.onEvent((instance, event) => this.onProviderEvent(instance, event));
    this.commandExplanations = new CommandExplanations(this.registry);
    this.troubleshooter = new Troubleshooter(this.registry);
    this.registry.onDescriptor((d) => {
      this.broadcast("provider/updated", { provider: d });
      const hasCall = d.capabilities?.includes("voiceCall") === true;
      for (const rt of this.allThreads()) {
        if (rt.record.instance !== d.instance || !rt.effective
          || (rt.record.metadataPending || this.subagentReadOnly(rt))
          || (rt.effective.capabilities ?? []).includes("voiceCall") === hasCall) continue;
        void this.computeEffective(rt).then((effective) => {
          if (!rt.deleted) this.append(rt, { type: "settingsChanged", effective });
        });
      }
    });
    this.capsFile = path.join(opts.home, "discovery.json");
    let stored: Partial<DiscoveryCaps> | undefined;
    try {
      stored = readJson<{ caps?: Partial<DiscoveryCaps> }>(this.capsFile)?.caps;
    } catch {
      stored = undefined;
    }
    this.caps = { ...DEFAULT_CAPS, ...(stored ?? {}) };
    this.forgottenFile = path.join(opts.home, "forgotten.json");
    try {
      const stored = readJson<{ natives?: string[]; deleted?: string[] }>(this.forgottenFile);
      this.forgotten = new Set(stored?.natives ?? []);
      for (const key of stored?.deleted ?? []) this.standaloneDeleted.add(key);
    } catch {
      this.forgotten = new Set();
    }
    this.keepFile = path.join(opts.home, "keep.json");
    try {
      this.kept = new Set(readJson<{ threadIds?: string[] }>(this.keepFile)?.threadIds ?? []);
    } catch {
      this.kept = new Set();
    }
  }

  // ── Start-up ───────────────────────────────────────────────────────────────────────────

  async start(): Promise<void> {
    this.loadThreads();
    for (const rt of this.threads.values()) this.rememberSubagentParent(rt);
    this.registry.load();
    await this.registry.probe();
    await this.reconcileAfterRestart();
    this.channels.restore();
    await this.scanAll();
    // Queued user messages are delivered with no window attached.
    for (const rt of this.allThreads()) {
      this.resumeMeshAnswers(rt);
      if (rt.userQueue.length > 0) this.pump(rt);
    }
    void this.refreshProjectRepos();
    // Resolve older records and retry previous misses in the background.
    for (const rt of this.allThreads()) if (!rt.record.repoResolved || !rt.record.repo) void this.resolveProject(rt);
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
  }

  /**
   * The in-use re-check (P386): every thread shown in use elsewhere, and every watched one
   * whose holder was uncertain, is asked about again, so the banner clears and Take over
   * enables on its own once the holder leaves or goes idle. All are asked at once: a provider
   * answers them from one look at the harness (Claude Code: one `claude agents`).
   */
  async refreshHeldThreads(): Promise<void> {
    if (this.controlTicking) return;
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
      let record: ThreadRecord | undefined;
      try {
        record = readJson<ThreadRecord>(path.join(dir, "thread.json"));
      } catch {
        record = undefined;
      }
      if (!record) continue;
      const rt = new ThreadRuntime(record, dir);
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
      }
      this.threads.set(record.id, rt);
      this.byNative.set(record.instance, record.storeKey, record.native, record.id);
      this.linkSubagent(rt);
    }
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

  /** The parent conversation of a harness sub-agent, when YAAC knows it. */
  private subagentParent(rt: ThreadRuntime): ThreadRuntime | undefined {
    const parent = rt.record.nativeParent;
    if (!parent) return undefined;
    const id = this.byNative.get(rt.record.instance, parent, rt.record.storeKey);
    const p = id ? this.threads.get(id) : undefined;
    return p && !p.deleted && !p.record.metadataPending && p.record.storeKey === rt.record.storeKey ? p : undefined;
  }

  private rememberSubagentParent(rt: ThreadRuntime): void {
    const parent = this.subagentParent(rt);
    if (!parent?.record.storeKey || parent.record.instance !== rt.record.instance || rt.record.nativeParentThreadId === parent.id) return;
    rt.record.nativeParentThreadId = parent.id;
    try {
      rt.saveRecord();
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
   * is read-only unless its provider says it can be continued from YAAC (no harness can yet).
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
      // The journal can know a running turn the runtime file lost: a crash of the whole
      // machine loses what had not reached the disk yet. Its last turn started and not ended.
      if (!rt.activeTurn) {
        const open = openTurnOf(journal.entries());
        if (open) {
          rt.activeTurn = open.turnId;
          rt.turnOrigin = open.origin;
        }
      }
      const turn = rt.activeTurn;
      // A durable ending wins over the runtime file, which may have survived a crash
      // between journaling the ending and clearing the runner.
      const endings = new Map(journal.entries().flatMap(({ event }) =>
        event.type === "turnCompleted" ? [[event.turnId, event] as const] : []));
      const end = turn ? endings.get(turn) : undefined;
      const running = turn && !end ? await this.probeRunningTurn(rt, NOW_INTERRUPT_WAIT_MS) : undefined;
      const ended = turn !== null && rt.activeTurn === turn && (!!end || running === null);
      if (turn && rt.activeTurn === turn && running !== turn && !ended) {
        this.noticeItem(rt, "warning", "YAAC could not verify whether the previous turn is still running. It remains open.");
      }
      for (const r of rt.requests.values()) {
        if (r.meshQuestion) {
          if (r.state === "pending" && !journal.entries().some(({ event }) => event.type === "itemStarted" && event.item.id === r.itemId)) {
            this.journalQuestion(rt, r);
          }
          if ((ended && r.turnId === turn) || r.turnId !== rt.activeTurn) this.endMeshQuestion(rt, r, false);
          continue;
        }
        if (r.openingItem && !journal.entries().some(({ event }) => event.type === "itemStarted" && event.item.id === r.itemId)) {
          const item = { ...r.openingItem, state: r.state, ...(r.resolution ? { resolution: r.resolution } : {}) };
          this.append(rt, { type: "itemStarted", item }, undefined, true);
        }
        delete r.openingItem;
        // An answer handed over but not confirmed: yaacd cannot tell whether it arrived.
        if (r.state === "submitted") this.setRequestState(rt, r, "unknown", null);
        else if (r.state === "pending" && r.requestKind === "question") {
          // The turn ending during downtime does not answer its question.
          r.recoveredQuestion ??= {};
          const turnEnded = (ended && r.turnId === turn) || endings.has(r.turnId);
          if (turnEnded) r.recoveredQuestion.detached = true;
        }
        // An idle turn probe cannot settle a request recovered from staging.
        else if (r.state === "pending" && ended && r.turnId === turn && r.requestKind !== "meshPermission"
          && !r.recoveredPending && !rt.record.nativeDeleteInterrupted && !this.requestProtectedByDelete(rt.id)) {
          this.setRequestState(rt, r, "expired", null);
        }
      }
      // A queued message handed over when the previous daemon stopped: yaacd cannot tell
      // whether the harness took it. It is shown, never re-sent.
      if (!rt.queueLedgerUnknown) {
        for (const q of rt.userQueue.filter((q) => q.dispatching)) {
          this.uncertainQueued(rt, q, "yaacd stopped during delivery.");
        }
      }
      if (rt.activeTurn && !ended) rt.saveRuntime();
      if (rt.activeTurn && ended) {
        const turnId = rt.activeTurn;
        const status = end?.type === "turnCompleted" ? end.status : "interrupted";
        const error = end?.type === "turnCompleted" ? end.error ?? null : "yaacd stopped while the turn was running";
        this.mesh?.turnFinishing(rt, turnId, status, error);
        const at = end?.type === "turnCompleted" && end.at ? end.at : new Date().toISOString();
        if (!end) journal.append({ type: "turnCompleted", turnId, status, error, at }, undefined, true);
        rt.activeTurn = null;
        rt.turnOrigin = null;
        rt.lastStatus = status;
        if (rt.driver) {
          rt.driver = null;
          this.appendControl(rt);
        }
        rt.saveRuntime();
        this.mesh?.turnCompleted(rt, turnId, at);
      }
      for (const r of rt.requests.values()) this.enqueueQuestionFollowup(rt, r);
      if (rt.record.standaloneDeleteIntent) {
        // Only read the original native scope. No startup path can execute
        // Delete or remove YAAC history for an interrupted singleton.
        const observed = await this.readStandaloneDelete(rt).catch((error) => {
          this.opts.log(`Could not reconcile standalone Delete for ${rt.id}: ${(error as Error).message}`);
          return undefined;
        });
        try { this.saveStandaloneDeleteObservation(rt, observed?.disposition); }
        catch (error) {
          this.opts.log(`Could not save standalone Delete reconciliation for ${rt.id}: ${(error as Error).message}`);
        }
      }
      this.updateIndex(rt);
      if (rt.hasSpilledRequests) this.watchRequestStorage(rt);
      this.queueRecoveredAnswers(rt);
    }
  }

  async scanAll(): Promise<void> {
    await Promise.all(this.registry.all().map((i) => this.scanInstance(i)));
  }

  /**
   * Builds the index from one instance's listing, under the discovery caps
   * (docs/05-threads.md#discovery-is-capped-by-age-and-by-number): the harness is asked newest
   * first and stops early; a conversation YAAC did not create is indexed only within both caps,
   * unless something keeps it. An index that holds more than the caps is trimmed by the same
   * rules. A failed or partial scan removes and trims nothing. A conversation in a project
   * whose thread discovery is off (P428) is never within the caps, and does not use them up.
   */
  async scanInstance(instance: Instance): Promise<void> {
    const provider = instance.provider;
    if (this.caps.autoDiscover === false || !provider || instance.descriptor.status !== "ready") return;
    if (!(instance.descriptor.capabilities ?? []).includes("threadList")) return;
    const id = instance.config.id;
    const caps = this.caps;
    const store = instance.descriptor.store.key;
    const current = () => this.caps === caps && instance.provider === provider && instance.descriptor.store.key === store;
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
    // Which of the listed conversations are within the caps (yaacd applies them itself too).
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
        const rt = this.discovered(instance, info, false);
        if (rt?.record.capped) this.setCapped(rt, false);
      } else {
        // Repair existing records even if this scan would not bring them in.
        const rt = this.threadByNative(id, info.native);
        if (rt && this.needsMetadata(rt)) this.discovered(instance, info, rt.record.capped);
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
          if (!rt.record.capped) this.setCapped(rt, true);
          // Brought in by id or an older page: kept only while open.
          if (rt.record.broughtIn && !this.isOpen(rt)) {
            rt.record.broughtIn = false;
            rt.saveRecord();
          }
          this.updateIndex(rt);
        }
      }
    }
    this.index.setStale(id, !complete);
  }

  private setCapped(rt: ThreadRuntime, capped: boolean): void {
    rt.record.capped = capped;
    rt.saveRecord();
    this.updateIndex(rt);
  }

  /**
   * Never cut by the discovery caps: started by YAAC or an agent; kept by the host
   * (`thread/keep`: pinned or muted there) or archived from YAAC; active now; part of a live
   * orchestration.
   */
  neverCut(rt: ThreadRuntime): boolean {
    const r = rt.record;
    return (
      r.originKind === "yaac" ||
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
    if (this.removedNativeBinding(rt)) return false;
    if (this.hasPendingUserWork(rt)) return true;
    if (rt.record.metadataPending) return false;
    if (this.neverCut(rt) || this.isOpen(rt)) return true;
    if (this.discoveryOff(rt, depth)) return false;
    return !rt.record.capped || !!rt.record.broughtIn;
  }

  /**
   * P428: a conversation YAAC did not start, in a project whose thread discovery is off, that
   * the user did not move there (D144) or bring in by id. A harness sub-agent (D151) follows
   * its parent: out of the index when its parent is. What `neverCut` keeps is decided before.
   */
  private discoveryOff(rt: ThreadRuntime, depth = 0): boolean {
    if (this.projects.discoveryOff().length === 0) return false;
    const r = rt.record;
    if (r.originKind === "yaac" || r.spawnedBy || r.placement || r.broughtIn) return false;
    const parent = depth < 8 ? this.subagentParent(rt) : undefined;
    if (parent && parent !== rt) return !parent.deleted && !this.listed(parent, depth + 1);
    return this.folderDiscoveryOff(r.cwd, r.repo ?? null);
  }

  /** Whether the project a folder belongs to (the matching rule) has its discovery off (P428). */
  private folderDiscoveryOff(folder: string, repo: RepoLocation | null): boolean {
    if (!folder) return false;
    return matchProject(this.projects.list(), { folder, repo })?.discovery === "disabled";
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
      writeJsonAtomic(this.capsFile, { caps: next });
      this.caps = next;
      this.broadcast("discovery/updated", { caps: { ...this.caps } });
      // Raised or switched off: more comes in; lowered: the index is trimmed.
      void this.scanAll();
      return { caps: { ...this.caps } };
    });
  }

  /** A thread by id, bringing in one handed out by `thread/older` when it is used. */
  findThread(id: unknown): ThreadRuntime | undefined {
    if (typeof id !== "string") return undefined;
    const rt = this.threads.get(id);
    if (rt && !rt.deleted && !this.removedNativeBinding(rt)
      && (!rt.record.metadataPending || this.metadataFailed(rt) || this.hasPendingUserWork(rt))) {
      if (!rt.record.metadataPending && !this.index.get(rt.id) && rt.record.capped) this.bringIn(rt);
      return rt;
    }
    const memo = this.olderMemo.get(id);
    const inst = memo ? this.registry.get(memo.instance) : undefined;
    if (!memo || !inst || inst.descriptor.store.key !== memo.store) return undefined;
    const brought = this.discovered(inst, memo.info, true);
    if (brought) this.bringIn(brought);
    return brought;
  }

  private bringIn(rt: ThreadRuntime): void {
    if (!rt.record.broughtIn) {
      rt.record.broughtIn = true;
      rt.saveRecord();
    }
    this.updateIndex(rt);
  }

  /**
   * `thread/lookup`: by YAAC thread id or the harness's own id. Misses in the index ask each
   * harness directly, and what is found is brought into the index.
   */
  async lookup(client: ClientLink, p: ThreadLookupParams): Promise<ThreadLookupResult> {
    const id = typeof p.id === "string" ? p.id.trim() : "";
    if (!id) throw rpc("invalid_params", "id is required");
    const out: ThreadRuntime[] = [];
    const byId = this.findThread(id);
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
        if (known.record.capped) this.bringIn(known);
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
      const rt = this.discovered(inst, info, true);
      if (!rt) continue;
      this.bringIn(rt);
      out.push(rt);
    }
    return { threads: out.filter(rt => !rt.deleted && !this.removedNativeBinding(rt))
      .map(rt => this.renderSummary(this.summaryOf(rt), this.holderOf(rt), client.key)) };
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
          const summary = this.summaryOf(rt);
          if (folder && summary.project?.path !== folder) continue;
          if (out.length >= limit) {
            next = { i, c: cursor, s: k };
            break outer;
          }
          out.push(this.renderSummary(summary, this.holderOf(rt), client.key));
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
      originKind: info.originKind === "yaac" ? "programmatic" : info.originKind,
      title: info.title ?? null,
      preview: info.preview ?? null,
      model: info.model ?? null,
      archived: info.archived ?? false,
      createdAt: info.createdAt,
      updatedAt: info.updatedAt,
      capped: true,
    };
    const rt = new ThreadRuntime(record, path.join(this.threadsDir, threadDirName(id)));
    rt.deleted = true; // never saved, never journaled
    return rt;
  }

  /**
   * `thread/keep`: the threads the host keeps (pinned or muted there), never cut by the caps.
   * Replaces the previous set. A thread now kept that the caps had cut is listed again; one no
   * longer kept is trimmed at the next scan.
   */
  keep(p: { threadIds?: unknown }): Record<string, never> {
    const ids = Array.isArray(p.threadIds) ? p.threadIds.filter((x): x is string => typeof x === "string") : null;
    if (!ids) throw rpc("invalid_params", "threadIds must be a list of thread ids");
    const before = this.kept;
    this.kept = new Set(ids);
    writeJsonAtomic(this.keepFile, { threadIds: [...this.kept] });
    for (const id of new Set([...before, ...this.kept])) {
      const rt = this.threads.get(id);
      if (rt && !rt.deleted && before.has(id) !== this.kept.has(id)) this.updateIndex(rt);
    }
    return {};
  }

  // ── Threads ────────────────────────────────────────────────────────────────────────────

  thread(id: string): ThreadRuntime | undefined {
    return this.threads.get(id);
  }

  requireThread(id: unknown): ThreadRuntime {
    const rt = this.findThread(id);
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

  private nativeKey(instance: string, native: string): string {
    return `${instance}\u0000${native}`;
  }

  private boundThread(legacyId: string): ThreadRuntime | undefined {
    return [legacyId, createdThreadId(legacyId)].map(id => this.threads.get(id)).find(rt => rt && !rt.deleted);
  }

  private createThread(instance: Instance, native: NativeId, fields: Partial<ThreadRecord> & { cwd: string; originKind: ThreadRecord["originKind"] }, fresh: boolean, storeKey = instance.descriptor.store.key ?? null): ThreadRuntime {
    const legacyId = threadIdFor(instance.config.kind, storeKey, instance.config.id, native);
    const existing = this.boundThread(legacyId);
    if (existing) {
      if (existing.record.instance !== instance.config.id) {
        const also = new Set(existing.record.alsoVisibleTo ?? []);
        also.add(instance.config.id);
        existing.record.alsoVisibleTo = [...also];
        existing.saveRecord();
      }
      this.byNative.set(instance.config.id, existing.record.storeKey, native, existing.id);
      return existing;
    }
    const id = fields.originKind === "yaac" ? createdThreadId(legacyId) : legacyId;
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
    ensureDir(dir);
    if (fresh) fs.rmSync(path.join(dir, "journal"), { recursive: true, force: true });
    const rt = new ThreadRuntime(record, dir);
    rt.saveRecord();
    rt.openJournal(this.opts.journal, fresh);
    this.threads.set(id, rt);
    this.byNative.set(instance.config.id, storeKey, native, id);
    void this.resolveProject(rt);
    return rt;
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

  /** Resolves a thread's repository location once; a vanished folder keeps what was known. */
  private async resolveProject(rt: ThreadRuntime, urgent = false): Promise<void> {
    if (rt.record.repoResolved && rt.record.repo) return;
    const cwd = rt.record.cwd;
    if (!fs.existsSync(cwd)) return;
    const repo = await this.repoOf(cwd, urgent);
    if (rt.deleted || rt.record.cwd !== cwd) return;
    if (!repo) return;
    rt.record.repo = repo;
    rt.record.repoResolved = true;
    rt.saveRecord();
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
      const root = rt.record.repo?.root;
      if (!root || rt.deleted) continue;
      for (const c of this.clients) if (c.isSubscribed?.(rt.id)) roots.add(root);
    }
    for (const root of roots) void this.gitStatus.refresh(root);
  }

  private async refreshProjectRepos(): Promise<void> {
    let changed = false;
    for (const p of this.projects.list()) {
      if (!fs.existsSync(p.folder)) continue;
      const repo = await this.repoOf(p.folder);
      if (this.projects.setRepo(p.id, repo)) changed = true;
    }
    if (changed) this.projectsChanged();
  }

  /** Every project changed: tell the clients, and move threads between projects. */
  private projectsChanged(): void {
    this.broadcast("project/updated", { projects: this.projects.list() });
    for (const rt of this.threads.values()) this.updateIndex(rt);
  }

  listProjects(): { projects: Project[] } {
    return { projects: this.projects.list() };
  }

  async projectCreate(p: { opId: string; folder: string; name: string }): Promise<{ project: Project }> {
    return this.ops.run("project/create", p.opId, async () => {
      const requested = typeof p.folder === "string" ? expandHomeAlias(p.folder) : "";
      if (!path.isAbsolute(requested)) throw notActed("invalid_params", "folder must be an absolute path on this target");
      if (typeof p.name !== "string" || !p.name.trim()) throw notActed("invalid_params", "name is required");
      const folder = path.resolve(requested);
      let isDir = false;
      try {
        isDir = fs.statSync(folder).isDirectory();
      } catch {
        isDir = false;
      }
      if (!isDir) throw notActed("invalid_params", `${folder} is not a folder on this target`);
      const repo = await this.repoOf(folder, true);
      let key: string | null = null;
      if (repo) {
        const origin = await this.git(folder, ["config", "--get", "remote.origin.url"]);
        if (origin.ok && origin.out.trim()) key = normaliseRemote(origin.out.trim());
      }
      const project = this.projects.create(folder, p.name.trim(), repo, key);
      this.projectsChanged();
      return { project };
    });
  }

  async projectRename(p: { opId: string; projectId: string; name: string }): Promise<{ project: Project }> {
    return this.ops.run("project/rename", p.opId, async () => {
      if (typeof p.name !== "string" || !p.name.trim()) throw notActed("invalid_params", "name is required");
      if (!this.projects.get(p.projectId)) throw notActed("invalid_params", `no project ${String(p.projectId)} on this target`);
      const project = this.projects.rename(p.projectId, p.name.trim());
      this.projectsChanged();
      return { project };
    });
  }

  /**
   * `project/setDiscovery` (P428): off, conversations YAAC did not start in the project leave
   * the index unless something keeps them (`neverCut`, open, moved there, brought in by id) —
   * nothing is deleted from the harness; on, they come back. Either way a scan follows: it
   * files what discovery cut as capped and fills the number cap, or brings the project's
   * conversations in again.
   */
  async projectSetDiscovery(p: { opId: string; projectId: string; enabled: boolean }): Promise<{ project: Project }> {
    return this.ops.run("project/setDiscovery", p.opId, async () => {
      if (typeof p.enabled !== "boolean") throw notActed("invalid_params", "enabled must be true or false");
      if (!this.projects.get(p.projectId)) throw notActed("invalid_params", `no project ${String(p.projectId)} on this target`);
      const changed = this.projects.setDiscovery(p.projectId, p.enabled);
      const project = this.projects.list().find((x) => x.id === p.projectId)!;
      if (changed) {
        this.projectsChanged();
        void this.scanAll();
      }
      return { project };
    });
  }

  async projectDelete(p: { opId: string; projectId: string }): Promise<void> {
    await this.ops.run("project/delete", p.opId, async () => {
      const project = this.projects.get(p.projectId);
      if (!project) throw notActed("invalid_params", `no project ${String(p.projectId)} on this target`);
      const wasOff = project.discovery === "disabled";
      this.projects.delete(p.projectId);
      // Threads moved into it (D144) go back to where their folders put them.
      for (const rt of this.threads.values()) {
        if (rt.record.placement?.projectId !== p.projectId) continue;
        delete rt.record.placement;
        rt.saveRecord();
      }
      this.projectsChanged();
      // Its conversations fall to another project, whose discovery decides (P428).
      if (wasOff) void this.scanAll();
      return {};
    });
  }

  /** `thread/update`: YAAC's own flags of a thread. Stored on the target; pushed as `thread/updated`. */
  async threadUpdate(client: ClientLink, p: ThreadUpdateParams): Promise<ThreadUpdateResult> {
    return this.ops.run("thread/update", p.opId, async () => {
      const rt = this.findThread(p.threadId);
      if (!rt || rt.deleted) throw notActed("thread_not_found", `no thread ${String(p.threadId)} on this target`);
      if (p.agents !== undefined && p.agents !== null && typeof p.agents !== "string") throw notActed("invalid_params", "agents must be a string");
      if (p.held !== undefined && p.held !== null && typeof p.held !== "boolean") throw notActed("invalid_params", "held must be true or false");
      if (p.held === false && rt.record.hold) this.releaseHold(rt);
      if (p.held === true && !rt.record.hold) this.setHold(rt, { label: "the user", at: nowIso() });
      if (typeof p.agents === "string") rt.record.agents = p.agents;
      rt.saveRecord();
      this.updateIndex(rt);
      return { thread: this.renderSummary(this.summaryOf(rt), this.holderOf(rt), client.key) };
    });
  }

  /**
   * `thread/move` (D144): where YAAC lists a thread — a project on this target and, when it is
   * in git, one checkout of its repository — and, under the provider's
   * `threadMoveWorkingDirectory`, the folder the agent works in from its next turn: the
   * project's folder, or the same place in the chosen checkout. Without the capability only
   * the placement changes. A running thread may be moved; its turn goes on where it is.
   */
  async threadMove(client: ClientLink, p: ThreadMoveParams): Promise<ThreadMoveResult> {
    return this.ops.run("thread/move", p.opId, async () => {
      const rt = this.findThread(p.threadId);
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
          rt.saveRecord();
          this.updateIndex(rt);
          const back = this.summaryOf(rt).project?.displayName ?? rt.record.cwd;
          this.noticeItem(rt, "moved", `Moved back to ${back} in YAAC · working directory unchanged`);
        }
        return { thread: this.renderSummary(this.summaryOf(rt), this.holderOf(rt), client.key) };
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
      rt.saveRecord();
      if (workingDirectory) await this.resolveProject(rt, true);
      this.updateIndex(rt);
      const where = placement.worktree && p.worktree ? `${project.name} · ${placement.worktreeName ?? placement.branch ?? placement.worktree}` : project.name;
      const running = rt.activeTurn ? " (from its next turn; the running turn goes on where it is)" : "";
      this.noticeItem(
        rt,
        "moved",
        workingDirectory ? `Moved to ${where} · working directory now ${workingDirectory}${running}` : `Moved to ${where} in YAAC · working directory unchanged`,
      );
      // The agent works in a project's folder from its next turn: that folder, like a new thread's.
      const inst = this.registry.get(rt.record.instance);
      if (workingDirectory && inst) this.trustNotice(rt, await this.trustProjectFolder(inst, workingDirectory));
      const thread = this.renderSummary(this.summaryOf(rt), this.holderOf(rt), client.key);
      return workingDirectory ? { thread, workingDirectory } : { thread };
    });
  }

  private discovered(instance: Instance, info: NativeThreadInfo, capped?: boolean): ThreadRuntime | undefined {
    if (this.retiredBinding(instance.config.id, instance.descriptor.store.key, info.native)) return undefined;
    const known = this.byNative.get(instance.config.id, info.native, this.storeNow(instance.config.id));
    let rt = known ? this.threads.get(known) : undefined;
    const metadataWasPending = !!rt?.record.metadataPending;
    const parentWasUnknown = !rt || rt.deleted || metadataWasPending;
    // Seen outside a scan (a harness event): only the age cap can be checked here.
    const ageCap = this.caps.enabled && this.caps.maxAgeDays > 0 ? new Date(Date.now() - this.caps.maxAgeDays * 86_400_000).toISOString() : null;
    const isCapped = capped ?? (!!ageCap && info.updatedAt < ageCap);
    if (!rt || rt.deleted) {
      rt = this.createThread(
        instance,
        info.native,
        {
          cwd: info.cwd,
          originKind: info.originKind === "yaac" ? "programmatic" : info.originKind,
          title: info.title ?? null,
          preview: info.preview ?? null,
          model: info.model ?? null,
          archived: info.archived ?? false,
          createdAt: info.createdAt,
          updatedAt: info.updatedAt,
          ...(instance.config.kind === "codex" ? { metadataPending: false } : {}),
          ...(isCapped ? { capped: true } : {}),
        },
        false,
      );
    } else {
      // Keep YAAC's working directory for threads it started or explicitly moved.
      const r = rt.record;
      if (this.needsMetadata(rt)) {
        r.metadataPending = false;
        r.createdAt = info.createdAt;
        if (metadataWasPending) r.capped = isCapped;
        if (r.originKind !== "yaac") r.originKind = info.originKind === "yaac" ? "programmatic" : info.originKind;
      }
      if (r.originKind !== "yaac" && info.cwd && !r.cwdMoved && !r.placement && info.cwd !== r.cwd) {
        r.cwd = info.cwd;
        r.repo = null;
        r.repoResolved = false;
      }
      if (!r.repoResolved) void this.resolveProject(rt);
      r.title = info.title ?? r.title ?? null;
      r.preview = info.preview ?? r.preview ?? null;
      r.model = info.model ?? r.model ?? null;
      r.archived = info.archived ?? r.archived ?? false;
      if (info.updatedAt > r.updatedAt) r.updatedAt = info.updatedAt;
      rt.saveRecord();
    }
    // A harness sub-agent (D151): filed under its parent, which now counts it.
    if (info.parent && info.subagent) {
      const r = rt.record;
      const changed = r.nativeParent !== info.parent || canonical(r.subagent ?? null) !== canonical(info.subagent);
      if (changed) {
        if (r.nativeParent !== info.parent) r.nativeParentThreadId = undefined;
        r.nativeParent = info.parent;
        r.subagent = { ...info.subagent };
        if (r.originKind !== "yaac") r.originKind = info.originKind === "yaac" ? "programmatic" : info.originKind;
        rt.saveRecord();
        this.linkSubagent(rt);
      }
    }
    this.rememberSubagentParent(rt);
    if (metadataWasPending) this.appendControl(rt);
    this.updateIndex(rt);
    const parent = this.subagentParent(rt);
    if (parent) this.updateIndex(parent);
    // Sub-agents filed before their parent was known name it now.
    if (parentWasUnknown) for (const kid of this.subagentKids.get(this.nativeKey(instance.config.id, info.native)) ?? []) {
      const k = this.threads.get(kid);
      if (k && !k.deleted) {
        this.rememberSubagentParent(k);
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
  private hasPendingUserWork(rt: ThreadRuntime): boolean {
    return rt.pendingRequestCount() > 0 || this.requestStorage.has(rt) || this.channels.threadHasPending(rt.id);
  }

  private stateOf(rt: ThreadRuntime, depth = 0): ThreadSummary["state"] {
    const r = rt.record;
    if (this.hasPendingUserWork(rt)) return "needsAttention";
    if (r.hold) return "stopped";
    if (rt.waiting.size > 0) return "waiting";
    if (rt.activeTurn) return "running";
    if (this.subagentsWorking(rt, depth)) return "waiting";
    if (rt.lastStatus === "failed") return "failed";
    return (r.subagent ? subagentState(r.subagent.status) : null) ??
      (rt.lastStatus === "completed" && (r.spawnedBy || r.subagent) ? "done" : "idle");
  }

  /** Whether any of a thread's harness sub-agents is running, waiting, or needs the user. */
  private subagentsWorking(rt: ThreadRuntime, depth: number): boolean {
    if (depth > 8 || !rt.record.native) return false;
    const kids = this.subagentKids.get(this.nativeKey(rt.record.instance, rt.record.native));
    if (!kids) return false;
    for (const id of kids) {
      const k = this.threads.get(id);
      if (!k || k.deleted || k === rt) continue;
      const st = this.stateOf(k, depth + 1);
      if (st === "running" || st === "waiting" || st === "needsAttention") return true;
    }
    return false;
  }

  /** The sidebar summary of a thread, with `control: "free"` (applied per client). */
  summaryOf(rt: ThreadRuntime): ThreadSummary {
    const r = rt.record;
    const state = this.stateOf(rt);
    const s: ThreadSummary = {
      id: r.id,
      instance: r.instance,
      nativeId: r.native,
      title: r.titleOverride ?? r.generatedTitle ?? r.title ?? "Untitled",
      preview: r.preview ?? "",
      cwd: r.cwd,
      state,
      control: "free",
      turnActive: !!rt.activeTurn,
      permissionMode: r.selectedMode ?? rt.effective?.applied?.mode ?? null,
      originKind: r.originKind,
      createdAt: r.createdAt,
      updatedAt: r.updatedAt,
      archived: r.archived === true && !r.protectedArchive && state !== "needsAttention",
      agents: r.agents ?? "ask",
    };
    const away = this.nativeDeleteUnavailable(rt) ?? this.storeAway(rt) ?? (r.metadataPending ? METADATA_PENDING : null);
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
    const model = this.modelOf(rt);
    if (model) {
      s.model = model;
      const instance = this.registry.get(r.instance);
      if (instance && this.registry.modelIsOff(instance, model)) s.modelOff = true;
    }
    if (r.forkedFrom) s.forkedFrom = r.forkedFrom;
    if (r.linkedChildren?.length) s.linkedChildren = r.linkedChildren;
    if (r.artifacts?.length) s.artifacts = [...r.artifacts];
    if (r.spawnedBy) s.spawnedBy = r.spawnedBy;
    this.mesh?.decorate(rt, s);
    // A harness's own sub-agent (D151) is listed under its parent like a worker; a parent
    // counts its sub-agents among its children.
    if (r.subagent) {
      s.subagent = { ...r.subagent };
      // The stored address only feeds display. Control, answers and native work use
      // subagentParent, which resolves the current runtime against its native binding.
      const historical = r.nativeParentThreadId;
      const parent = this.subagentParent(rt)?.id
        ?? (historical && !this.threads.has(historical) ? historical : undefined);
      if (parent) s.spawnedBy ??= this.addressHere(parent);
    }
    const subagents = this.subagentCount(rt);
    if (subagents > 0) s.children = (s.children ?? 0) + subagents;
    // Where the user moved it (D144) wins over the folder rule, while its project exists.
    const placed = r.placement ? this.projects.get(r.placement.projectId) : undefined;
    s.project = placed ? userProjectRef(placed) : projectRefFor(this.projects.list(), { folder: r.cwd, repo: r.repo ?? null });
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
    return s;
  }

  /**
   * Why the thread cannot be used while its instance leads to another store than the one it
   * is bound to (P10, P300), or null. Unknown keys on either side are not evidence.
   */
  storeAway(rt: ThreadRuntime): string | null {
    const bound = rt.record.storeKey;
    const inst = this.registry.get(rt.record.instance);
    const now = inst?.descriptor.store.key ?? null;
    if (!bound || !now || bound === now) return null;
    return `${inst!.descriptor.displayName} now uses another store${inst!.descriptor.store.home ? ` (${inst!.descriptor.store.home})` : ""}. This thread belongs to the one it used before; change the instance's harness home back in Settings → Providers to use it.`;
  }

  /** Refuses to drive a thread of another store than its instance's now (P10, P300). */
  private checkStore(rt: ThreadRuntime): void {
    const away = this.nativeDeleteUnavailable(rt) ?? this.storeAway(rt);
    if (away) throw rpc("provider_unavailable", away);
  }

  private nativeDeleteUnavailable(rt: ThreadRuntime): string | null {
    switch (rt.record.nativeDeleteInterrupted) {
      case "removed": return "The session was deleted in the harness. YAAC kept its history.";
      case "reported": return "The harness reported this session deleted. YAAC kept its history.";
      case "unverified": return "YAAC could not verify whether the session is still available in the harness.";
      default: return null;
    }
  }

  private clearInstanceCommands(id: string): void {
    for (const rt of this.allThreads()) {
      if (rt.record.instance !== id || !rt.runningCommands.length) continue;
      rt.runningCommands = [];
      rt.commandController = undefined;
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
    // Read-only ownership requires positive evidence of an external writer.
    const ext = rt.external.external ? rt.external.holder ?? "another program" : null;
    const driver = rt.driver ?? rt.compactDriver;
    return { driver: driver?.key ?? null, driverHost: driver?.host ?? null, external: ext };
  }

  renderSummary(summary: ThreadSummary, holder: Holder, clientKey: string): ThreadSummary {
    const c = controlFor(holder, clientKey);
    const out: ThreadSummary = { ...summary, control: c.control };
    if (c.controlHolder) out.controlHolder = c.controlHolder;
    else delete out.controlHolder;
    return out;
  }

  updateIndex(rt: ThreadRuntime): void {
    if (rt.deleted) return;
    this.mesh?.checkWakeEligibility?.(rt);
    // Active again: it is among the most recent now.
    if (rt.record.capped && rt.activeTurn) {
      rt.record.capped = false;
      rt.saveRecord();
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
    const summary = this.summaryOf(rt);
    const holder = this.holderOf(rt);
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

  busy(): { runningTurns: number; pendingRequests: number; runningCommands: number } {
    let runningTurns = 0;
    let pendingRequests = this.channels.waiting + this.deletedQuestions.waiting;
    let runningCommands = this.terminals.list().length;
    for (const rt of this.threads.values()) {
      if (rt.deleted) continue;
      if (rt.activeTurn || rt.compactDriver) runningTurns++;
      pendingRequests += Math.max(rt.pendingRequestCount(), Number(this.requestStorage.has(rt)));
      runningCommands += rt.runningCommands.length;
    }
    return { runningTurns, pendingRequests, runningCommands };
  }

  // ── Journal ────────────────────────────────────────────────────────────────────────────

  private journalOf(rt: ThreadRuntime) {
    return rt.openJournal(this.opts.journal, false);
  }

  /** Folds completed items' delta runs; a failure is logged, never thrown. */
  private compactJournal(rt: ThreadRuntime): void {
    try {
      this.journalOf(rt).compact();
    } catch (e) {
      this.opts.log(`thread ${rt.id}: journal compaction failed, journal kept whole: ${(e as Error)?.message ?? e}`);
    }
  }

  private append(rt: ThreadRuntime, event: ThreadEvent, meta?: JournalEntry["meta"], durable = false): JournalEntry {
    if (event.type !== "itemDelta") this.flushDeltas(rt);
    const entry = this.journalOf(rt).append(event, meta, durable);
    rt.projection?.apply(event);
    for (const c of this.clients) c.wake(rt.id);
    return entry;
  }

  private appendControl(rt: ThreadRuntime): void {
    const ev: ControlChangedEvent & { type: "controlChanged" } = { type: "controlChanged", control: "free" };
    if (rt.activeTurn) ev.activeTurn = rt.activeTurn;
    const driver = rt.driver ?? rt.compactDriver;
    const external = this.holderOf(rt).external;
    const holder = external ?? driver?.host ?? null;
    if (holder) ev.holder = holder;
    const blocked = rt.record.metadataPending ? METADATA_PENDING : rt.external.takeOverBlocked;
    if (external && blocked) ev.takeOverBlocked = blocked;
    this.append(rt, ev, { driver: driver?.key ?? null, external: !!external });
  }

  private restoreJournalEvent(event: ThreadEvent): ThreadEvent {
    if (event.type !== "itemStarted" && event.type !== "itemCompleted") return event;
    const item = restoreGeneratedImage(event.item, (bytes, name) => this.uploads.storeToolImage(bytes, name));
    return item === event.item ? event : { ...event, item };
  }

  /** Renders a journal entry's event for one client (control is relative to the receiver). */
  renderEvent(entry: JournalEntry, clientKey: string): ThreadEvent {
    if (entry.event.type !== "controlChanged" || !entry.meta) return this.restoreJournalEvent(entry.event);
    const c = controlFor({ driver: entry.meta.driver ?? null, external: entry.meta.external ? entry.event.holder ?? "another program" : null }, clientKey);
    const ev: ThreadEvent = { ...entry.event, control: c.control };
    return ev;
  }

  /** Coalesces a delta; sequence numbers are assigned only when it is flushed. */
  private delta(rt: ThreadRuntime, itemId: string, field: "text" | "reasoning" | "output", delta: string): void {
    if (delta.length === 0) return;
    const key = `${itemId}\u0000${field}`;
    const prev = rt.pendingDeltas.get(key);
    if (prev) prev.delta += delta;
    else rt.pendingDeltas.set(key, { itemId, field, delta });
    rt.pendingDeltaBytes += delta.length;
    if (rt.pendingDeltaBytes >= this.opts.coalesceBytes) this.flushDeltas(rt);
    else if (!rt.flushTimer) rt.flushTimer = setTimeout(() => this.flushDeltas(rt), this.opts.coalesceMs);
  }

  flushDeltas(rt: ThreadRuntime): void {
    if (rt.flushTimer) {
      clearTimeout(rt.flushTimer);
      rt.flushTimer = null;
    }
    if (rt.pendingDeltas.size === 0) return;
    const pending = [...rt.pendingDeltas.values()];
    rt.pendingDeltas.clear();
    rt.pendingDeltaBytes = 0;
    const journal = this.journalOf(rt);
    for (const d of pending) {
      const ev: ThreadEvent = { type: "itemDelta", itemId: d.itemId, field: d.field, delta: d.delta };
      journal.append(ev);
      rt.projection?.apply(ev);
    }
    for (const c of this.clients) c.wake(rt.id);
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
        this.append(rt, { type: "itemUpdated", item }, undefined, true);
      }
    }
  }

  /** Items of a thread: the harness's stored history overlaid with the journal. */
  async ensureProjection(rt: ThreadRuntime): Promise<Projection> {
    if (rt.projection) return rt.projection;
    if (!rt.projectionLoading) {
      rt.projectionLoading = (async () => {
        const journal = this.journalOf(rt);
        let base: Item[] = [];
        const wakeHistory = journal.wakeHistory();
        const openingIds = wakeHistory.size
          ? new Set(journal.entries().flatMap(({ event }) => event.type === "itemCompleted" ? [event.item.id] : []))
          : new Set<string>();
        const wakeWithoutOpening = [...wakeHistory.values()].some(({ item }) => !item.turnId && !openingIds.has(item.id));
        if (!journal.complete || wakeWithoutOpening) {
          const inst = this.registry.get(rt.record.instance);
          const provider = inst?.provider;
          // Not from another store than the thread's (P10, P300): what the journal has is shown.
          if (provider && (inst.descriptor.capabilities ?? []).includes("threadRead") && !this.storeAway(rt)) {
            let cursor: string | null | undefined = null;
            try {
              for (let i = 0; i < 100000; i++) {
                const page = await provider.readThread(rt.record.native, { cursor });
                base.push(...page.items);
                cursor = page.cursor;
                if (!cursor) break;
              }
            } catch (e) {
              this.opts.log(`reading history of ${rt.id} failed: ${(e as Error).message}`);
            }
          }
        }
        this.flushDeltas(rt);
        const p = new Projection();
        const inJournal = new Set<string>();
        const wakes = new Map<string, WakeNotice>();
        const unconfirmedWakes = new Map<string, WakeNotice>();
        if (!journal.complete || wakeWithoutOpening) {
          for (const { item } of journal.wakeHistory().values()) {
            if (item.turnId) wakes.set(item.turnId, item);
            else unconfirmedWakes.set(item.id, item);
          }
        }
        for (const e of journal.entries()) {
          const ev = e.event as unknown as { item?: Item; itemId?: string };
          if (ev.item?.id) inJournal.add(ev.item.id);
          if (ev.item?.kind === "notice" && ev.item.noticeKind === "wake") {
            wakes.set(ev.item.turnId, ev.item);
            unconfirmedWakes.delete(ev.item.id);
          }
        }
        const wakeEchoes = new Set<string>();
        for (const item of base) {
          if (item.kind !== "userMessage") continue;
          const known = wakes.get(item.turnId);
          for (const part of item.parts) {
            if (part.type !== "text") continue;
            const marker = /\[YAAC scheduled wake: (m_wake_[0-9a-f-]+_\d+)\]/.exec(part.text);
            const wake = known ?? (marker && unconfirmedWakes.get(marker[1]!));
            if (!wake || !part.text.includes(scheduledWakeFrame(wake.id, wake.text))) continue;
            if (!known) {
              wakes.set(item.turnId, { ...wake, turnId: item.turnId, startedAt: item.startedAt, completedAt: item.completedAt });
              unconfirmedWakes.delete(wake.id);
            }
            wakeEchoes.add(item.id);
            break;
          }
        }
        for (const item of base) {
          const wake = wakes.get(item.turnId);
          if (wake && !p.has(wake.id)) p.upsert(wake);
          if (wakeEchoes.has(item.id) || (!wake && journal.complete) || inJournal.has(item.id)) continue;
          p.upsert(this.boundItem(rt, clone(item), false));
        }
        for (const wake of wakes.values()) if (!inJournal.has(wake.id) && !p.has(wake.id)) p.upsert(wake);
        if (!journal.complete) {
          for (const item of this.mesh?.transcriptNotices(rt) ?? []) {
            if (!inJournal.has(item.id)) p.upsert(item);
          }
        }
        for (const e of journal.entries()) p.apply(this.restoreJournalEvent(e.event));
        // Requests: yaacd's own records are the authority on their state.
        for (const r of rt.requests.values()) {
          const item = p.get(r.itemId) as (Item & { state?: string; resolution?: unknown }) | undefined;
          if (item && item.kind === "request") {
            item.state = r.state;
            if (r.resolution) item.resolution = r.resolution;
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
    const rt = this.requireThread(p.threadId);
    const limit = Math.max(1024, Math.min(p.maxBytes ?? PAGE_MAX_BYTES, PAGE_MAX_BYTES));
    const maxItems = typeof p.maxItems === "number" && Number.isFinite(p.maxItems) ? Math.max(1, Math.min(200, Math.floor(p.maxItems))) : Infinity;
    const cursor = p.cursor ? String(p.cursor) : null;
    const newerPrefix = "history-newer:";
    const olderPrefix = "history:";
    const forward = p.around != null || cursor?.startsWith(newerPrefix);
    if (forward || cursor?.startsWith(olderPrefix) || (!cursor && maxItems !== Infinity)) {
      const projection = await this.ensureProjection(rt);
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
      if (!cursor) {
        if (rt.context) result.context = rt.context;
        if (p.around == null) result.prompts = projection.timeline(!!rt.record.spawnedBy);
        const included = new Set(items.map((item) => item.id));
        const required = [...rt.requests.values()]
          .filter((r) => (r.state === "pending" || r.state === "submitted") && !included.has(r.itemId))
          .flatMap((r) => projection.get(r.itemId) ?? []);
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
      const projection = await this.ensureProjection(rt);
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
    const rt = this.requireThread(p.threadId);
    if (typeof p.itemId !== "string" || !p.itemId) throw rpc("invalid_params", "itemId is required");
    if (typeof p.maxBytes !== "number" || p.maxBytes < 0) throw rpc("invalid_params", "maxBytes is required");
    let whole: Buffer | null = null;
    const file = this.outputFile(rt, p.itemId);
    let total = 0;
    if (fs.existsSync(file)) {
      total = fs.statSync(file).size;
    } else {
      const projection = await this.ensureProjection(rt);
      const item = projection.get(p.itemId) as Item | undefined;
      if (!item || item.kind !== "toolCall") return { present: false };
      whole = Buffer.from(item.output ?? "", "utf8");
      total = whole.length;
    }
    const readAt = (start: number, n: number): Buffer => {
      if (whole) return whole.subarray(start, start + n);
      const buf = Buffer.alloc(n);
      const fd = fs.openSync(file, "r");
      try {
        const got = fs.readSync(fd, buf, 0, n, start);
        return buf.subarray(0, got);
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
    const rt = this.requireThread(p.threadId);
    const nativeUnavailable = this.nativeDeleteUnavailable(rt);
    const readOnly = historyOnly || nativeUnavailable !== null;
    if (!readOnly) {
      await this.refreshExternal(rt);
      await this.reconcileWorkflows(rt);
    }
    // A harness sub-agent (D151) YAAC is not streaming is read again from the harness when it
    // is opened, as its parent may have moved it on since (a session in a terminal).
    if (!readOnly && rt.record.subagent && !rt.activeTurn && !rt.projectionLoading) rt.projection = null;
    const effective = readOnly ? undefined : await this.computeEffective(rt);
    this.flushDeltas(rt);
    const journal = this.journalOf(rt);
    journal.touch(client.key);
    const holder = this.holderOf(rt);
    const c = readOnly ? { control: "external" as const, controlHolder: historyOnly ? "Family Delete review" : "Harness session" }
      : controlFor(holder, client.key);
    const blocked = historyOnly ? "This history is read-only while Delete is under review."
      : nativeUnavailable ?? (rt.record.metadataPending ? METADATA_PENDING : rt.external.takeOverBlocked);
    const common = {
      control: c.control,
      ...(c.controlHolder ? { controlHolder: c.controlHolder } : {}),
      ...(c.control === "external" && blocked ? { takeOverBlocked: blocked } : {}),
      ...(rt.activeTurn ? { activeTurn: rt.activeTurn } : {}),
      effective,
      ...(rt.context ? { context: rt.context } : {}),
      ...(rt.tokens ? { tokens: rt.tokens } : {}),
      ...(rt.userQueue.length > 0 ? { queued: this.queuedOf(rt) } : {}),
      ...(rt.record.hold ? { hold: rt.record.hold } : {}),
    };
    // Someone is watching this thread: make sure its checkout's git status is known.
    if (!readOnly) {
      if (!rt.record.repoResolved || !rt.record.repo) void this.resolveProject(rt, true);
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
    const rt = this.requireThread(threadId);
    const j = this.journalOf(rt);
    return { entries: j.entries(), start: j.indexAfter(seq), epoch: j.epoch, headSeq: j.headSeq };
  }

  itemStateAt(threadId: string, itemId: string, seq: number): Item | null {
    return this.journalOf(this.requireThread(threadId)).itemStateAt(itemId, seq);
  }

  ack(client: ClientLink, threadId: string, epoch: number, seq: number): void {
    const rt = this.requireThread(threadId);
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
    // `threadMove` is yaacd's own (D144): any thread can be placed under another project.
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
      const threadId = p.threadId === undefined || p.threadId === null ? undefined : this.requireThread(p.threadId).id;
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
   * the host's SDP offer. The call acts in the thread, so it is refused where YAAC is not the
   * thread's writer (invariant 9). Answer, state and transcripts go back to `view` only.
   */
  async voiceCallStart(view: ConnectionView, p: { opId?: unknown; threadId?: unknown; sdpOffer?: unknown; language?: unknown }) {
    return this.ops.run("voiceCall/start", p.opId, async () => {
      if (typeof p.sdpOffer !== "string" || !p.sdpOffer.trim() || Buffer.byteLength(p.sdpOffer) > MAX_SDP_BYTES) {
        throw notActed("invalid_params", "sdpOffer must be an SDP offer of at most 64 KiB");
      }
      if (p.language !== undefined && p.language !== null && (typeof p.language !== "string" || !isLanguageTag(p.language))) {
        throw notActed("invalid_params", "language must be a BCP-47 language tag such as pt-BR");
      }
      const rt = this.requireThread(p.threadId);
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
      const native = rt.record.native;
      const offer = p.sdpOffer;
      // A language the harness cannot take is dropped, not refused: the call still works.
      const language = typeof p.language === "string" && eff.capabilities?.includes("voiceCallLanguage") ? p.language : undefined;
      try {
        return await this.calls.start(view, rt.id, (events) => provider.startVoiceCall!(native, offer, language ? { language } : {}, events));
      } catch (e) {
        if (e instanceof RpcError) throw notActed(e.code, e.message);
        throw e;
      }
    });
  }

  /** Asks the provider who holds the thread. Only a positive `external` makes it read-only. */
  async refreshExternal(rt: ThreadRuntime, fresh = false): Promise<ExternalControl> {
    // A read-only harness sub-agent (D151) is held by the agent that started it: positive
    // evidence of another writer, and nothing YAAC can take over.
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
    this.setExternal(rt, ext);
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
    rt.saveRecord();
    if (notice) this.noticeItem(rt, "info", notice);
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
    const rt = this.findThread(p.threadId);
    if (!rt || rt.deleted) throw rpc("thread_not_found", `no thread ${String(p.threadId)}`);
    await this.refreshExternal(rt, true);
    return {};
  }

  /**
   * "Interrupt and take over" (P387): the holder's running turn is interrupted, on the user's
   * confirmed request, then yaacd waits (bounded) for the harness to report it idle or gone.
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
      const rt = this.findThread(p.threadId);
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
      rt.saveRecord();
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
      fail(`this thread is being driven from ${driver.host ?? "another YAAC client"}; it can only be watched`, driver.host);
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

  /** The model a thread's turns run on, as far as yaacd knows (null: the harness default). */
  private modelOf(rt: ThreadRuntime): ModelId | null {
    return rt.effective?.applied?.model ?? rt.record.model ?? null;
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
    return this.ops.run("thread/start", p.opId, async () => {
      if (typeof p.instance !== "string") throw notActed("invalid_params", "instance is required");
      let usable;
      try {
        usable = this.registry.usable(p.instance);
      } catch (e) {
        throw new NotActed(e as RpcError);
      }
      const { instance, provider } = usable;
      // A thread started from YAAC starts in the root of its project's folder (D65).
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
      let model = this.newThreadModel(instance, p.model);
      const ultrafast = this.checkSpeed(instance.descriptor, p.model, "ultrafast", p.ultrafast);
      const fast = this.checkSpeed(instance.descriptor, p.model, "fast", p.fast) && !ultrafast;
      const parts = this.validateParts(p.input, this.modelImageSupport(instance.descriptor, p.model));
      // The thread's id is not known until the harness has started it: its attachment
      // folder is keyed by this operation, for the thread's whole life.
      const uploadsKey = `start:${p.opId}`;
      const input = await this.buildInput(uploadsKey, parts, "user");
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
        started = await provider.startThread({ cwd, model, effort: p.effort ?? null, mode: p.mode ?? null, fast, ultrafast, beforeFirstPrompt }, input);
      } catch (e) {
        this.finishPendingStart(key);
        if (e instanceof InputOutcomeUnknown) throw rpc("outcome_unknown", e.message);
        throw rpc("provider_unavailable", `${instance.descriptor.displayName} could not start the thread: ${(e as Error).message}`);
      }
      const firstText = parts.find((x) => x.type === "text") as { text?: string } | undefined;
      const rt = this.createThread(
        instance,
        started.thread,
        {
          cwd,
          originKind: "yaac",
          title: (firstText?.text ?? "").split("\n")[0]!.slice(0, 80) || "New thread",
          preview: (firstText?.text ?? "").slice(0, 120),
          model: advertisedModel,
          uploadsKey,
          ...(fast ? { fast: true } : {}),
          ...(ultrafast ? { ultrafast: true } : {}),
          ...(typeof p.agents === "string" ? { agents: p.agents } : {}),
        },
        true,
        launchStoreKey,
      );
      const driver: Driver = { key: client.key, host: client.host, ...(source ? { source } : {}) };
      this.turnBegan(rt, started.turn, "user", parts, driver, undefined, p.opId);
      this.trustNotice(rt, trusted);
      this.finishPendingStart(key);
      const prompt = withoutSkillCatalog(parts.flatMap((part) => part.type === "text" ? [part.text] : []).join("\n\n")).trim();
      if (prompt) void this.setGeneratedTitle(rt, prompt);
      return { threadId: rt.id, turnId: started.turn };
    });
  }

  private async setGeneratedTitle(rt: ThreadRuntime, prompt: string): Promise<void> {
    const signal = AbortSignal.any([this.titleJobs.signal, AbortSignal.timeout(30_000)]);
    try {
      const title = await generateThreadTitle(this.registry, prompt, signal);
      if (!title || signal.aborted || rt.deleted || rt.record.titleOverride != null) return;
      rt.record.generatedTitle = title;
      rt.saveRecord();
      this.updateIndex(rt);
    } catch {
      // The chat is already running and has its ordinary title if the helper is unavailable.
    }
  }

  private finishPendingStart(instance: string): void {
    const n = (this.pendingStarts.get(instance) ?? 1) - 1;
    if (n > 0) this.pendingStarts.set(instance, n);
    else this.pendingStarts.delete(instance);
    const events = this.buffered.get(instance) ?? [];
    this.buffered.delete(instance);
    for (const ev of events) this.onProviderEvent(instance, ev);
  }

  /** Journals the start of a turn yaacd asked for: `turnStarted`, then the user's message. */
  private turnBegan(rt: ThreadRuntime, turnId: TurnId, origin: TurnOrigin, parts: InputPart[], driver: Driver | null, items?: Item[], opId?: string): void {
    if (rt.activeTurn === turnId) return;
    if (items) this.mesh?.turnInput(rt, turnId, items);
    rt.expectTurn = null;
    rt.activeTurn = turnId;
    rt.turnOrigin = origin;
    rt.driver = driver;
    rt.lastStatus = null;
    rt.saveRuntime();
    this.append(rt, { type: "turnStarted", turnId, origin, at: nowIso() }, undefined, items?.length === 0);
    const at = nowIso();
    if (items) {
      // Mesh input is journaled as what it is (`meshReceived`), never as a user message.
      // On disk before anything else (one fsync per turn): a crash of the machine right after
      // the start must not take the prompt with it — the harness may not have saved it either.
      items.forEach((raw, i) => {
        const item = { ...raw, turnId, startedAt: raw.startedAt ?? at, completedAt: raw.completedAt ?? at } as Item;
        this.append(rt, { type: "itemStarted", item });
        this.append(rt, { type: "itemCompleted", item }, undefined, i === items.length - 1);
      });
    } else {
      // The op id lets the window put this in place of its "Sending…" echo (D165).
      const user: Item = { id: `user:${turnId}`, turnId, status: "completed", kind: "userMessage", parts, ...(driver?.source ? { sentFrom: driver.source } : {}), ...(opId ? { opId } : {}), startedAt: at, completedAt: at };
      this.append(rt, { type: "itemStarted", item: user });
      this.append(rt, { type: "itemCompleted", item: user }, undefined, true);
    }
    if (driver) this.appendControl(rt);
    rt.record.updatedAt = nowIso();
    rt.saveRecord();
    this.updateIndex(rt);
    this.activity.emit();
    this.mesh?.turnStarted(rt, turnId, origin);
  }

  async threadSetMode(client: ClientLink, p: ThreadSetModeParams): Promise<Record<string, never>> {
    return this.ops.run("thread/setMode", p.opId, async () => {
      const rt = this.requireThread(p.threadId);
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
          r.automatic = auto.automatic;
          this.setRequestState(rt, r, "submitted", { by: "yaacd", answer: auto.answer, automatic: auto.automatic, at: nowIso() });
          try { await provider.respond(rt.record.native, r.requestId, auto.answer); }
          catch (e) { this.automaticFailed(rt, r, (e as Error).message); throw e; }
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
        rt.saveRecord();
        effective.applied = { ...effective.applied, mode: mode.id };
        rt.effective = effective;
        this.updateIndex(rt);
        this.append(rt, { type: "settingsChanged", effective });
        this.append(rt, { type: "itemCompleted", item: notice(`Mode changed to ${mode.displayName} from ${p.sourceTitle} by you`, turn ?? "", "changed") });
        if (resume) {
          const text = "[YAAC notice] Your permission mode changed. Continue where you left off.";
          rt.claimed = ownsClaim = false;
          try {
            await this.submit(rt, { origin: "yaac", parts: [{ type: "text", text }], overrides: { mode: mode.id },
              driver: { key: client.key, host: client.host }, journalItems: [notice(text, "", "resume")] }, "now");
          } catch (e) {
            throw rpc("outcome_unknown", `Mode changed, but YAAC could not confirm the continuation: ${(e as Error).message}`);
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
      const rt = this.findThread(p.threadId);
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
      const rt = this.findThread(p.threadId);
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
      if (!busy || delivery !== null) this.mesh?.humanInput?.(rt);
      if (!busy) {
        // The user sending a message is what starts a stopped thread again.
        if (rt.record.hold) this.releaseHold(rt, false);
        rt.queuePaused = false;
        const turnId = await this.submit(rt, { origin: "user", parts, overrides, driver, opId: p.opId }, "now");
        return { turnId, outcome: "started" as TurnStartOutcome };
      }
      if (delivery === null) {
        throw notActed("turn_in_progress", "a turn is already running in this thread", rt.activeTurn ? { activeTurn: rt.activeTurn } : undefined);
      }
      if (delivery === "queue") {
        const entry = this.enqueueUser(rt, parts, overrides, driver, p.opId);
        return { turnId: "", outcome: "queued" as TurnStartOutcome, queueId: entry.queueId };
      }
      if (rt.pendingRequestCount() > 0) throw notActed("awaiting_user", NOW_WHILE_ASKING);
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
      const rt = this.findThread(p.threadId);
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
      this.mesh?.humanInput?.(rt);
      if (!busy) {
        if (rt.record.hold) this.releaseHold(rt, false);
        rt.queuePaused = false;
        const turnId = await this.submit(rt, { origin: "user", parts, overrides: {}, driver, opId: p.opId, shellCommand: command }, "now");
        return { turnId, outcome: "started" as TurnStartOutcome };
      }
      if (delivery === null) {
        throw notActed("turn_in_progress", "a turn is already running in this thread", rt.activeTurn ? { activeTurn: rt.activeTurn } : undefined);
      }
      const entry = this.enqueueUser(rt, parts, {}, driver, p.opId, command);
      return { turnId: "", outcome: "queued" as TurnStartOutcome, queueId: entry.queueId };
    });
  }

  // ── Queued user messages, and `now` ────────────────────────────────────────────────────

  private publicEntry(e: QueuedEntry): QueuedMessage {
    const { driver: _d, dispatching: _x, opId: _o, modeSelectionId: _s, ...pub } = e;
    return clone(pub) as QueuedMessage;
  }

  private queueEvent(rt: ThreadRuntime, change: QueueChange, entry: QueuedEntry, turnId?: TurnId): void {
    const ev = { type: "queueChanged", change, entry: this.publicEntry(entry), ...(turnId ? { turnId } : {}) } as ThreadEvent;
    this.append(rt, ev, undefined, true);
  }

  private async reconcileQueueOperation(...[method, opId, previous]: Parameters<Reconciler>): ReturnType<Reconciler> {
    if (method === "request/respond") {
      const threadId = (previous?.data as { threadId?: string } | undefined)?.threadId;
      const known = threadId ? this.threads.get(threadId) : undefined;
      for (const rt of known ? [known] : this.threads.values()) {
        for (const request of rt.requests.values()) {
          if (request.meshQuestion?.answerOp === opId) return { ok: true, result: {} };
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
    if (knownThread?.queueLedgerUnknown) knownThread.loadQueue();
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
  private enqueueUser(rt: ThreadRuntime, parts: InputPart[], overrides: TurnOverrides, driver: Driver | null, opId?: string, shellCommand?: string, firstId?: string): QueuedEntry {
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
    const prospective = firstId ? [entry, ...rt.userQueue] : [...rt.userQueue, entry];
    try { rt.saveQueue(prospective, [entry]); }
    catch (error) {
      if (error instanceof PendingWriteUncertain) {
        throw rpc("outcome_unknown", "YAAC could not confirm whether this message was queued. Check the original operation before sending again.", { opId, threadId: rt.id, queueAdmission: true });
      }
      throw rpc("queue_not_saved", `Could not save this queued message: ${(error as Error).message}`);
    }
    try {
      this.mesh?.userMessageQueued?.(rt);
      this.queueEvent(rt, "added", entry);
      if (!firstId) this.pump(rt);
    } catch {
      throw rpc("outcome_unknown", "The message was saved, but YAAC could not confirm its delivery. Check the original operation before sending again.", { opId, threadId: rt.id, queueAdmission: true });
    }
    return entry;
  }

  /** The thread's queued user messages, in order. */
  queuedOf(rt: ThreadRuntime): QueuedMessage[] {
    return rt.userQueue.map((e) => this.publicEntry(e));
  }

  private queuedEntry(rt: ThreadRuntime, queueId: unknown): QueuedEntry {
    if (rt.queueLedgerUnknown) throw notActed("pending_work_unknown", "YAAC is holding queued messages until it can read and reconcile their ledger.");
    const e = rt.userQueue.find((q) => q.queueId === queueId);
    if (!e) throw notActed("queue_entry_not_found", `no queued message ${String(queueId)} in this thread (it may have been delivered)`);
    if (e.dispatching) throw notActed("queue_entry_not_found", "that message is being delivered now");
    if (this.answerHandoffPending(rt, e)) {
      throw notActed("pending_work_unknown", "YAAC is still saving the recovered answer. The message cannot be changed yet.");
    }
    return e;
  }

  async queueEdit(client: ClientLink, p: { opId: string; threadId: string; queueId: string; input: InputPart[] }): Promise<void> {
    await this.ops.run("turn/queueEdit", p.opId, async () => {
      const rt = this.findThread(p.threadId);
      if (!rt || rt.deleted) throw notActed("thread_not_found", `no thread ${String(p.threadId)} on this target`);
      this.checkWriter(rt, client, true);
      const e = this.queuedEntry(rt, p.queueId);
      const eff = rt.effective ?? (await this.computeEffective(rt));
      e.input = this.validateParts(p.input, eff.imageInput);
      if (e.shellCommand) {
        // A queued `!command` edited: still a command while its text starts with `!` (P344);
        // with the `!` removed it becomes an ordinary message.
        const only = e.input.length === 1 && e.input[0]!.type === "text" ? (e.input[0] as { text: string }).text : null;
        const command = only?.startsWith("!") ? only.slice(1).trim() : "";
        if (command) {
          e.shellCommand = command;
          e.input = shellParts(command);
        } else {
          delete e.shellCommand;
        }
      }
      rt.saveQueue();
      this.queueEvent(rt, "updated", e);
      rt.queuePaused = false;
      this.mesh?.userMessageQueued?.(rt);
      this.pump(rt);
      return {};
    });
  }

  async commandLogs(threadId: string, commandId: string) {
    const rt = this.findThread(threadId);
    if (!rt || rt.deleted) throw rpc("thread_not_found", "The command's thread is no longer available.");
    const provider = this.provider(rt);
    if (!provider.commandLogs) return { truncated: false };
    return provider.commandLogs(rt.record.native, commandId);
  }

  async commandStop(client: ClientLink, opId: string, threadId: string, commandId: string): Promise<void> {
    await this.ops.run("command/stop", opId, async () => {
      const rt = this.findThread(threadId);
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
      const rt = this.findThread(threadId);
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
      const rt = this.findThread(p.threadId);
      if (!rt || rt.deleted) throw notActed("thread_not_found", `no thread ${String(p.threadId)} on this target`);
      this.checkWriter(rt, client, true);
      const e = this.queuedEntry(rt, p.queueId);
      rt.userQueue = rt.userQueue.filter((q) => q !== e);
      rt.saveQueue();
      this.queueEvent(rt, "removed", e);
      rt.queuePaused = false;
      this.mesh?.userMessageQueued?.(rt);
      this.pump(rt);
      return {};
    });
  }

  /** "Send now" on a queued message: out of the queue, with the `now` mechanics. */
  async queuePromote(client: ClientLink, p: { opId: string; threadId: string; queueId: string }): Promise<TurnStartResult> {
    return this.ops.run("turn/queuePromote", p.opId, async () => {
      const rt = this.findThread(p.threadId);
      if (!rt || rt.deleted) throw notActed("thread_not_found", `no thread ${String(p.threadId)} on this target`);
      await this.refreshExternal(rt);
      this.checkWriter(rt, client, true);
      const e = this.queuedEntry(rt, p.queueId);
      if (rt.compactDriver) throw notActed("turn_in_progress", "context is being compacted");
      if (rt.pendingRequestCount() > 0) throw notActed("awaiting_user", NOW_WHILE_ASKING);
      if (e.shellCommand && (rt.activeTurn || rt.dispatching || rt.claimed)) {
        // A command never joins or interrupts a running turn (P344): it waits for the turn's end.
        throw notActed("turn_in_progress", "a shell command runs when the running turn ends; it stays queued");
      }
      this.mesh?.humanInput?.(rt);
      rt.userQueue = rt.userQueue.filter((q) => q !== e);
      rt.saveQueue();
      this.queueEvent(rt, "removed", e);
      rt.queuePaused = false;
      if (rt.record.hold) this.releaseHold(rt, false);
      const overrides = { model: e.model ?? null, effort: e.effort ?? null, mode: this.queuedMode(rt, e), fast: e.fast ?? null, ultrafast: e.ultrafast ?? null };
      const driver: Driver = { key: client.key, host: client.host, ...(e.driver?.source ? { source: e.driver.source } : {}) };
      if (e.shellCommand) {
        const turnId = await this.submit(rt, { origin: "user", parts: e.input, overrides, driver, shellCommand: e.shellCommand, ...(e.opId ? { opId: e.opId } : {}) }, "now");
        return { turnId, outcome: "started" as TurnStartOutcome };
      }
      if (!rt.activeTurn && !rt.dispatching && !rt.claimed) {
        const turnId = await this.submit(rt, { origin: "user", parts: e.input, overrides, driver, ...(e.opId ? { opId: e.opId } : {}) }, "now");
        return { turnId, outcome: "started" as TurnStartOutcome };
      }
      return this.deliverNow(rt, e.input, overrides, driver, "user", e.opId ? { opId: e.opId } : {});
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
    extra: { journalItems?: Item[]; mesh?: MeshInputMessage[]; onStarted?: (turnId: TurnId) => void | Promise<void>; beforeStart?: () => void | Promise<void>; opId?: string } = {},
  ): Promise<TurnStartResult> {
    if (rt.claimed) throw notActed("turn_in_progress", "another message is being handed to this thread");
    if (rt.compactDriver) throw notActed("turn_in_progress", "context is being compacted");
    const provider = this.provider(rt);
    const turn = rt.activeTurn;
    if (turn && (await this.canSteer(rt))) {
      if (rt.claimed || rt.activeTurn !== turn || rt.pendingRequestCount() > 0) throw notActed("turn_in_progress", "the recipient changed before the message could be delivered");
      const input = await this.buildInput(rt.uploadsKey, parts, origin, true);
      if (rt.claimed || rt.activeTurn !== turn || rt.pendingRequestCount() > 0) throw notActed("turn_in_progress", "the recipient changed before the message could be delivered");
      if (extra.mesh) input.mesh = extra.mesh;
      await extra.beforeStart?.();
      try {
        await provider.steer!(rt.record.native, turn, input);
      } catch (e) {
        throw rpc("provider_unavailable", `the harness did not take the message into the running turn: ${(e as Error).message}`);
      }
      // What was added is in the transcript, as what it is.
      const at = nowIso();
      const items = extra.journalItems ?? [this.steeredMessage(turn, parts, extra.opId, driver?.source)];
      for (const raw of items) {
        const item = { ...raw, turnId: turn, startedAt: raw.startedAt ?? at, completedAt: raw.completedAt ?? at } as Item;
        this.append(rt, { type: "itemStarted", item });
        this.append(rt, { type: "itemCompleted", item }, undefined, item.kind === "userMessage");
      }
      await extra.onStarted?.(turn);
      return { turnId: turn, outcome: "steered" as TurnStartOutcome };
    }
    let interrupted = false;
    if (rt.activeTurn || rt.dispatching) {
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
    const turnId = await this.submit(rt, { origin, parts, overrides, driver, ...(extra.opId ? { opId: extra.opId } : {}), ...(extra.journalItems ? { journalItems: extra.journalItems } : {}), ...(extra.mesh ? { mesh: extra.mesh } : {}), ...(extra.onStarted ? { onStarted: extra.onStarted } : {}), ...(extra.beforeStart ? { beforeStart: extra.beforeStart } : {}) }, "now");
    return { turnId, outcome: (interrupted ? "interruptedAndStarted" : "started") as TurnStartOutcome };
  }

  /** Offer mail only to the same owned turn, with the ownership and approval checks repeated at handoff. */
  async deliverPeer(rt: ThreadRuntime, dispatch: AgentDispatch, beforeSend: () => boolean, beforeFollowOn: () => void): Promise<TurnId | null> {
    const provider = this.provider(rt);
    const turn = rt.activeTurn;
    const blocked = () => rt.activeTurn !== turn || rt.deleted || rt.dispatching || rt.compactDriver || rt.record.hold || rt.external.external || rt.pendingRequestCount() > 0;
    if (!provider.deliverPeer || !turn || rt.claimed || blocked()) return null;
    rt.claimed = true;
    try {
      const raw = await provider.control(rt.record.native).catch((): ExternalControl => ({ external: false, uncertain: true }));
      this.setExternal(rt, raw);
      if (blocked()) return null;
      const input = await this.buildInput(rt.uploadsKey, dispatch.input, "mesh", true);
      input.mesh = dispatch.mesh;
      let opened = false;
      const accepted = await provider.deliverPeer(rt.record.native, turn, input, () => !blocked() && beforeSend(), () => {
        opened = true;
        rt.expectTurn = { origin: "mesh", parts: dispatch.input, driver: null, items: dispatch.journalItems ?? [] };
        beforeFollowOn();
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

  /** Dispatches the first queued user message (the queue goes ahead of agent input). */
  private dispatchQueued(rt: ThreadRuntime): void {
    const entry = rt.userQueue[0]!;
    entry.dispatching = true;
    rt.saveQueue();
    const work: Work = {
      origin: "user",
      parts: entry.input,
      overrides: { model: entry.model ?? null, effort: entry.effort ?? null, mode: this.queuedMode(rt, entry), fast: entry.fast ?? null, ultrafast: entry.ultrafast ?? null },
      driver: entry.driver ?? null,
      ...(entry.opId ? { opId: entry.opId } : {}),
      ...(entry.shellCommand ? { shellCommand: entry.shellCommand } : {}),
      onStarted: (turnId) => {
        rt.userQueue = rt.userQueue.filter((q) => q !== entry);
        rt.saveQueue();
        this.queueEvent(rt, "delivered", entry, turnId);
      },
      onFailed: (e) => {
        if (!rt.userQueue.includes(entry)) return;
        if (e instanceof RpcError && e.code === "outcome_unknown") {
          this.uncertainQueued(rt, entry, e.message);
          return;
        }
        // A definite refusal leaves the message queued for the user.
        delete entry.dispatching;
        rt.saveQueue();
        rt.queuePaused = true;
        this.noticeItem(rt, "warning", `A queued message could not be delivered: ${e.message}. It is still queued; edit, send, or cancel it.`);
      },
      resolve: () => {},
      reject: () => {},
    };
    void this.execute(rt, work);
  }

  private uncertainQueued(rt: ThreadRuntime, entry: QueuedEntry, reason: string): void {
    const preview = entry.input.flatMap((part) => part.type === "text" ? [part.text] : []).join(" ").trim().slice(0, 200);
    const item: Item = {
      id: `notice:queued:${entry.queueId}`, turnId: "", status: "completed", kind: "notice", noticeKind: "warning",
      text: `Delivery of a queued message is uncertain. It may have arrived and will not be sent again automatically. ${reason}${preview ? `\n\n${preview}` : ""}`,
    };
    // Record the outcome before removing the dispatch marker. Recovery never resends
    // a dispatching entry, including a crash between these writes.
    if (!this.journalOf(rt).entries().some(({ event }) => event.type === "itemCompleted" && event.item.id === item.id)) {
      this.append(rt, { type: "itemCompleted", item }, undefined, true);
    }
    this.queueEvent(rt, "removed", entry);
    rt.userQueue = rt.userQueue.filter((q) => q !== entry);
    rt.saveQueue();
  }

  /**
   * Folder trust (D147): before YAAC starts a conversation in `cwd`, marks that folder trusted
   * in the instance's harness — only when the folder belongs to a project the user created (by
   * the same rule that lists threads under projects), and once per folder (`FolderTrust`).
   * Resolves to the notice for the new thread, or null. Never throws: the thread starts anyway.
   */
  private async trustProjectFolder(instance: Instance, cwd: string): Promise<string | null> {
    if (!FolderTrust.applies(instance)) return null;
    try {
      const folder = path.resolve(cwd);
      if (!matchProject(this.projects.list(), { folder, repo: await this.repoOf(folder, true) })) return null;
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

  setHold(rt: ThreadRuntime, hold: ThreadHold): void {
    rt.record.hold = hold;
    rt.saveRecord();
    this.append(rt, { type: "holdChanged", hold } as ThreadEvent, undefined, true);
    this.updateIndex(rt);
    this.activity.emit();
  }

  /** Releases a hold; `dispatch`: and lets queued input go now. */
  releaseHold(rt: ThreadRuntime, dispatch = true): void {
    if (!rt.record.hold) return;
    rt.record.hold = null;
    rt.saveRecord();
    this.append(rt, { type: "holdChanged" } as ThreadEvent, undefined, true);
    this.updateIndex(rt);
    this.mesh?.holdReleased?.(rt);
    if (dispatch && rt.canDispatch()) this.afterIdle(rt);
  }

  /**
   * Stops a thread and holds it. The outcome is real: `stopped` (its turn ended),
   * `wasNotRunning`, or `didNotRespond` (the turn had not ended after `waitMs`; then, where
   * yaacd owns the harness process, it attempts to end it).
   */
  async stopAndHold(rt: ThreadRuntime, hold: ThreadHold, waitMs: number): Promise<{ outcome: "stopped" | "wasNotRunning" | "didNotRespond"; detail?: string }> {
    this.setHold(rt, hold);
    const stopped = (detail?: string) => {
      this.noticeItem(rt, "stopped", `Stopped by ${hold.label}.`);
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
    if (typeof provider.forceStop === "function") {
      await Promise.race([provider.forceStop(rt.record.native).catch(() => {}), sleepMs(waitMs)]);
      const until = Date.now() + waitMs;
      while (rt.activeTurn === turn && Date.now() < until) await sleepMs(20);
      if (rt.activeTurn === turn) await this.endLostTurn(rt, turn, waitMs);
      if (rt.activeTurn !== turn) {
        this.noticeItem(rt, "stopped", `Stopped by ${hold.label}.`);
        return { outcome: "didNotRespond", detail: "its turn ended after force Stop" };
      }
      return { outcome: "didNotRespond", detail: "YAAC could not confirm that the turn ended and the thread remains held" };
    }
    return { outcome: "didNotRespond", detail: "YAAC does not own this shared harness process. It could not confirm that the turn ended, and the thread remains held" };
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
    this.onProviderEvent(rt.record.instance, { type: "turnCompleted", thread: rt.record.native, turnId: turn, status: "failed", error: LOST_TURN, usage: null, at: nowIso() });
    return rt.activeTurn !== turn;
  }

  private async probeRunningTurn(rt: ThreadRuntime, waitMs: number): Promise<TurnId | null | undefined> {
    const provider = this.registry.get(rt.record.instance)?.provider;
    if (!provider?.runningTurn) return undefined;
    let timer: ReturnType<typeof setTimeout> | undefined;
    try {
      return await Promise.race([
        provider.runningTurn(rt.record.native),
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
   * waits until the thread is held by yaacd and idle (agent-originated input).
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
        void this.execute(rt, full);
        return;
      } else {
        rt.queue.push(full);
      }
      this.pump(rt);
    });
  }

  private pump(rt: ThreadRuntime): void {
    if (!rt.canDispatch() || rt.record.nativeDeleteInterrupted || this.retentionFencesThread(rt.id)
      || rt.queueLedgerUnknown || rt.requestLedgerUnknown || this.requestStorage.has(rt)) return;
    if (!this.queueRecoveredAnswers(rt)) return;
    // A queue recovered after startup can contain an older, unacknowledged
    // delivery. It has the same no-replay path as recovery during startup.
    for (const entry of rt.userQueue.filter((q) => q.dispatching)) {
      this.uncertainQueued(rt, entry, "YAAC recovered the queue without an acknowledgement for this delivery.");
    }
    if (rt.userQueue.length > 0 && !rt.queuePaused) {
      if (!this.answerHandoffPending(rt, rt.userQueue[0]!)) this.dispatchQueued(rt);
      return;
    }
    if (rt.queue.length === 0) return;
    const work = rt.queue.shift()!;
    void this.execute(rt, work);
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
          work.onFailed?.(err.error);
          work.reject(err);
        } else rt.queue.unshift(work);
        return;
      }
      if (work.origin === "mesh") {
        if (rt.pendingRequestCount() || rt.activeTurn || rt.record.hold || rt.claimed || rt.deleted) {
          throw notActed("thread_in_use", "the recipient became unavailable before handoff");
        }
      }
      await work.beforeStart?.();
      const instance = this.registry.require(rt.record.instance);
      if (work.overrides.model !== this.modelOf(rt)) this.checkModelEnabled(instance, work.overrides.model);
      const input = await this.buildInput(rt.uploadsKey, work.parts, work.origin);
      if (work.mesh) input.mesh = work.mesh;
      const beforeHandoff = work.beforeHandoff;
      if (beforeHandoff) input.beforeSend = () => {
        if (rt.userQueue.length > 0 && !rt.queuePaused) {
          throw notActed("composer_queue_pending", "A queued composer message has priority over the scheduled wake.");
        }
        if (rt.activeTurn || rt.claimed || rt.external.external || rt.pendingRequestCount() > 0) {
          throw notActed("thread_in_use", "The recipient became unavailable before handoff.");
        }
        beforeHandoff();
      };
      rt.expectTurn = { origin: work.origin, parts: work.parts, driver: work.driver, ...(work.journalItems ? { items: work.journalItems } : {}), ...(work.opId ? { opId: work.opId } : {}) };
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
      if (rt.record.cwdMoved) overrides.cwd = rt.record.cwd;
      // A `!command` (P344) carries no text of the user's for the note: it waits for a message.
      const note = work.shellCommand === undefined ? rt.record.cwdNote : undefined;
      if (note) input.text = movedNote(note.from, note.to) + input.text;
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
        rt.saveRecord();
      }
      if (note) delete rt.record.cwdNote;
      const speedChanged = (rt.record.fast ?? false) !== fast || (rt.record.ultrafast ?? false) !== ultrafast;
      if (speedChanged) {
        if (fast) rt.record.fast = true;
        else delete rt.record.fast;
        if (ultrafast) rt.record.ultrafast = true;
        else delete rt.record.ultrafast;
        rt.saveRecord();
      }
      // A provider can emit both start and completion before returning the turn id.
      if (rt.expectTurn === expected) this.turnBegan(rt, turnId, work.origin, work.parts, work.driver, work.journalItems, work.opId);
      else if (speedChanged) this.updateIndex(rt);
      rt.dispatching = false;
      try {
        await work.onStarted?.(turnId);
      } finally {
        work.resolve(turnId);
      }
      if (rt.canDispatch()) this.afterIdle(rt);
    } catch (e) {
      rt.dispatching = false;
      const err = handedOver
        ? rpc("outcome_unknown", (e as Error).message)
        : e instanceof NotActed || e instanceof RpcError ? e : rpc("internal_error", (e as Error).message);
      work.onFailed?.(err instanceof NotActed ? err.error : err);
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
   * `mesh`, never presented as the user) once the thread is idle and held by yaacd — never
   * spliced into a running turn, never handed to a thread another program has open.
   */
  enqueueAgentInput(threadId: string, dispatch: AgentDispatch): DispatchHandle {
    const rt = this.requireThread(threadId);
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

  /** Whether the thread is idle and provably held by yaacd (asks the harness now). */
  async isHeldAndIdle(threadId: string): Promise<boolean> {
    const rt = this.requireThread(threadId);
    await this.refreshExternal(rt);
    return rt.canDispatch() && rt.pendingRequestCount() === 0;
  }

  /** Agent input waiting in a thread's queue. */
  queuedInputs(threadId: string): number {
    return this.requireThread(threadId).queue.length;
  }

  // ── Agent mesh API (WP7) ───────────────────────────────────────────────────────────────

  /** The thread a provider instance knows by this native id. */
  threadByNative(instance: string, native: NativeId): ThreadRuntime | undefined {
    const id = this.byNative.get(instance, native, this.storeNow(instance));
    const rt = id ? this.threads.get(id) : undefined;
    return rt && !rt.deleted && !this.removedNativeBinding(rt) ? rt : undefined;
  }

  /** A hook knows the native conversation key but may not know its YAAC thread id. */
  private threadForDialog(native: NativeId | undefined): ThreadRuntime | undefined {
    if (!native) return undefined;
    const matches = new Set(this.registry.all().flatMap(({ config }) => this.threadByNative(config.id, native) ?? []));
    return matches.size === 1 ? matches.values().next().value : undefined;
  }

  /** Journals an item yaacd itself produced (mesh items), through the provider-item path. */
  injectItem(threadId: string, type: "itemStarted" | "itemUpdated" | "itemCompleted", item: Item): void {
    const rt = this.requireThread(threadId);
    this.handleProviderEvent(rt.record.instance, { type, thread: rt.record.native, item } as ProviderEvent);
  }

  /** Records a passive mesh notice in the transcript before acknowledging its receipt. */
  journalMeshNotice(rt: ThreadRuntime, item: Item): void {
    if (this.journalOf(rt).entries().some(({ event }) => event.type === "itemCompleted" && event.item.id === item.id)) return;
    this.append(rt, { type: "itemCompleted", item }, undefined, true);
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

  /** Raises yaacd's own request (`meshPermission`): journaled durably, listed like any request. */
  raiseMeshRequest(threadId: string, request: RaisedRequest): string {
    const rt = this.requireThread(threadId);
    const requestId = randomId("mp-", 12);
    this.handleProviderEvent(rt.record.instance, { type: "requestRaised", thread: rt.record.native, turnId: rt.activeTurn ?? "", requestId, request, blocking: true });
    return requestId;
  }

  /** Opens a question, or reattaches the original call after its transport reconnects. */
  askMeshQuestion(
    rt: ThreadRuntime, requestId: string, body: QuestionRequest | null, signal?: AbortSignal,
  ): Promise<MeshQuestionAnswer | null> {
    if (signal?.aborted) return Promise.resolve(null);
    let rec = rt.requests.get(requestId);
    if (!rec) {
      if (!body) throw rpc("request_not_found", "YAAC could not confirm that this question was recorded.");
      if (!rt.activeTurn) throw rpc("turn_not_running", "Ask the user from a running turn.");
      rec = {
        requestId, itemId: `request:${requestId}`, turnId: rt.activeTurn,
        requestKind: "question", state: "pending", secretQuestions: [],
        meshQuestion: { body, openedAt: nowIso() },
      };
      rt.requests.set(requestId, rec);
      rt.saveRequests(rec);
      this.journalQuestion(rt, rec);
      this.updateIndex(rt);
      this.activity.emit();
      this.mesh?.requestRaised(rt, rec);
    }
    const question = rec.meshQuestion;
    if (!question) throw rpc("request_not_found", "This is not a YAAC question.");
    if (rec.state === "expired") return Promise.resolve(null);
    if (question.detached) {
      const message = rec.state === "resolved"
        ? "The user answered after the tool call ended. Their answer is sent as their next message."
        : question.answerIntent?.liveOffered
          ? "The original tool may have received the answer. YAAC will not send it again without confirmation."
          : "The question stays open in YAAC. Its answer will be sent as the user's next message.";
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
        if (signal?.reason === BRIDGE_DISCONNECTED) finish(null);
        else {
          this.endMeshQuestion(rt, pending, false);
          this.resumeMeshAnswers(rt);
        }
      };
      this.questionWaiters.set(pending, finish);
      signal?.addEventListener("abort", abort, { once: true });
      if (question.answerIntent) this.resumeMeshAnswers(rt);
    });
  }

  private journalQuestion(rt: ThreadRuntime, rec: RequestRecord): void {
    const { body, openedAt } = rec.meshQuestion!;
    const item: Item = {
      id: rec.itemId, turnId: rec.turnId, kind: "request", status: "inProgress", startedAt: openedAt,
      requestId: rec.requestId, requestKind: "question", state: "pending", blocking: true, ...body,
    };
    this.append(rt, { type: "itemStarted", item }, undefined, true);
  }

  private endMeshQuestion(rt: ThreadRuntime, rec: RequestRecord, interrupted: boolean): void {
    if (rec.state !== "pending" || !rec.meshQuestion) return;
    if (interrupted && !rec.meshQuestion.answerIntent) this.setRequestState(rt, rec, "expired", null);
    else if (!rec.meshQuestion.detached) {
      rec.meshQuestion.detached = true;
      this.saveObservedRequest(rt, rec);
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
      if (rec.state !== "pending" || !rec.meshQuestion?.answerIntent) continue;
      void this.deliverMeshAnswer(rt, rec).then(waiting => {
        if (waiting) this.notePendingMeshAnswer(rt, rec, waiting);
      }).catch(error => this.opts.log(`thread ${rt.id}: could not resume the saved answer: ${(error as Error).message}`));
    }
  }

  private notePendingMeshAnswer(rt: ThreadRuntime, rec: RequestRecord, reason: string): void {
    if (this.closingRequestStorage || rt.deleted || rec.state !== "pending") return;
    try {
      const offered = rec.meshQuestion?.answerIntent?.liveOffered ? ":offered" : "";
      this.journalMeshNotice(rt, {
        id: `notice:mesh-answer-pending:${rec.requestId}${offered}`, turnId: rec.turnId,
        kind: "notice", status: "completed", noticeKind: "info", text: reason,
      });
    } catch (error) {
      this.opts.log(`thread ${rt.id}: could not record why the mesh answer is pending: ${(error as Error).message}`);
    }
  }

  /** Returns the reason a saved answer remains pending, or null after durable handoff. */
  private async deliverMeshAnswer(rt: ThreadRuntime, rec: RequestRecord): Promise<string | null> {
    const question = rec.meshQuestion;
    const intent = question?.answerIntent;
    if (rec.state === "resolved") return null;
    const answer = intent?.resolution.answer;
    if (!question || !intent || !answer || rec.state !== "pending") return "The question is no longer pending.";
    const saved = "Your answer is saved, and the question is still pending.";
    const storage = `${saved} YAAC is recovering pending-work storage.`;
    const closing = `${saved} YAAC is shutting down.`;
    if (this.closingRequestStorage) return closing;
    const receiptId = { thread: threadDirName(rt.id), answer: sha256Hex(JSON.stringify([rec.requestId, intent.opId])) };
    const settleReceived = () => {
      try {
        if (!this.acknowledgedQuestionAnswers.has(rec) && !hasQuestionReceipt(this.opts.home, receiptId)) return undefined;
        return this.commitMeshAnswer(rt, rec, "live") ? null : storage;
      } catch (error) {
        this.opts.log(`thread ${rt.id}: could not read the live answer receipt: ${(error as Error).message}`);
        return `${saved} YAAC could not verify whether the original tool received it.`;
      }
    };
    if (intent.liveOffered) {
      const settled = settleReceived();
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
        acknowledge: () => {
          this.acknowledgedQuestionAnswers.add(rec);
          try { recordQuestionReceipt(this.opts.home, receiptId); }
          catch (error) { this.opts.log(`thread ${rt.id}: could not save the live answer receipt: ${(error as Error).message}`); }
          if (!this.closingRequestStorage) this.commitMeshAnswer(rt, rec, "live");
          acknowledged();
        },
      } });
      if (await within(receipt, NOW_INTERRUPT_WAIT_MS)) return rec.resolution ? null : storage;
      if (this.closingRequestStorage) return closing;
      const settled = settleReceived();
      return settled === undefined ? `${saved} YAAC has not received the original tool's acknowledgement.` : settled;
    }

    if (intent.liveOffered) {
      return `${saved} The original tool may have received the answer. YAAC will not send it in a new turn without confirmation.`;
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
    if (!provider?.lookupThread) return `${saved} YAAC could not verify the original harness session.`;
    const lookup = provider.lookupThread(rt.record.native).catch(() => null);
    const current = await within(lookup, NOW_INTERRUPT_WAIT_MS) ? await lookup : null;
    if (current?.native !== rt.record.native) return `${saved} YAAC could not verify the original harness session.`;
    await this.refreshExternal(rt);
    // Another trigger can complete the same answer during the provider read.
    if (rec.state !== "pending") return rec.resolution ? null : "The question is no longer pending.";
    if (this.closingRequestStorage) return closing;
    if (rec.meshQuestion?.answerIntent?.liveOffered) {
      return `${saved} The original tool may have received the answer. YAAC will not send it in a new turn without confirmation.`;
    }
    const changed = unavailable();
    if (changed) return `${saved} ${changed}`;
    if (provider !== this.registry.get(rt.record.instance)?.provider) {
      return `${saved} YAAC could not verify the original harness session.`;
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
        this.enqueueUser(rt, [{ type: "text", text: `Answers to your questions:\n\n${reply}` }], {}, driver, intent.opId, undefined, queueId);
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
    if (!this.commitMeshAnswer(rt, rec, "followup")) return storage;
    this.pump(rt);
    return null;
  }

  /** Before release the saved answer may take either route after a restart.
   * After release, a missing receipt is uncertain. Only the same call may recover. */
  private beginMeshAnswerOffer(rt: ThreadRuntime, rec: RequestRecord): boolean {
    const question = rec.meshQuestion;
    const intent = question?.answerIntent;
    if (this.closingRequestStorage || rt.deleted || rec.state !== "pending" || !question || !intent
      || question.detached || rt.activeTurn !== rec.turnId || rt.record.nativeDeleteInterrupted || this.storeAway(rt)
      || this.retention.deletedNative(rt.record.instance, rt.record.storeKey, rt.record.native, rt.record.createdAt)
      || rt.requestLedgerUnknown || this.requestStorage.has(rt)
      || rt.userQueue.some(entry => entry.opId === intent.opId)) return false;
    if (intent.liveOffered) return true;
    const next: RequestRecord = {
      ...rec, meshQuestion: { ...question, answerIntent: { ...intent, liveOffered: true } },
    };
    try {
      rt.saveRequests(next);
      Object.assign(rec, next);
      return true;
    } catch (error) {
      this.opts.log(`thread ${rt.id}: could not record the live answer offer: ${(error as Error).message}`);
      this.watchRequestStorage(rt);
      return false;
    }
  }

  private commitMeshAnswer(rt: ThreadRuntime, rec: RequestRecord, route: "live" | "followup"): boolean {
    if (rec.state === "resolved") return true;
    const question = rec.meshQuestion!;
    const { answerIntent, detached: _detached, ...saved } = question;
    if (rt.deleted || rec.state !== "pending" || !answerIntent || (route === "live" && !answerIntent.liveOffered)) return false;
    const resolution = answerIntent.resolution;
    const next: RequestRecord = {
      ...rec, state: "resolved", resolution,
      meshQuestion: { ...saved, answerOp: answerIntent.opId, ...(route === "followup" ? { detached: true } : {}) },
    };
    try { rt.saveRequests(next); }
    catch (error) {
      this.opts.log(`thread ${rt.id}: could not commit the saved mesh answer: ${(error as Error).message}`);
      this.watchRequestStorage(rt);
      return false;
    }
    Object.assign(rec, next);
    this.acknowledgedQuestionAnswers.delete(rec);
    try { this.publishRequestState(rt, rec, resolution); }
    catch {
      this.watchRequestStorage(rt).set(rec.requestId, rec);
    }
    return true;
  }

  private enqueueQuestionFollowup(rt: ThreadRuntime, rec: RequestRecord): void {
    const question = rec.meshQuestion;
    const opId = question?.followupOp;
    const resolution = rec.resolution;
    if (!question || !opId || !resolution?.answer) return;
    const id = `q_${rec.requestId}`;
    if (!rt.userQueue.some(q => q.queueId === id)) {
      const answers = answersByQuestion(question.body, resolution.answer);
      const reply = Object.entries(answers).map(([text, answer]) => `${text}\n${answer}`).join("\n\n");
      const driver = rec.submittedBy ?? (resolution.clientId ? { key: resolution.clientId, host: resolution.clientHost ?? null } : null);
      this.enqueueUser(rt, [{ type: "text", text: `Answers to your questions:\n\n${reply}` }], {}, driver, opId, undefined, id);
    }
    // The queue owns delivery only after this recovery marker is cleared.
    delete question.followupOp;
    rt.saveRequests(rec);
  }

  /** Commit handoff to the ordinary user queue before it can dispatch the answer. */
  private queueRecoveredAnswers(rt: ThreadRuntime): boolean {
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
          this.enqueueUser(rt, [{ type: "text", text }], {}, driver, followup.opId, undefined, queueId);
        }
        const next: RequestRecord = { ...rec, recoveredQuestion: { ...question, followup: { ...followup, queued: true } } };
        rt.saveRequests(next);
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
   * Whether yaacd answers this request itself (P342), and with what: only a tool approval, only
   * while the thread's mode — as the provider says the harness was in when it asked — is in the
   * `fullAccess` tier (P437; a mode without a tier: one the provider marks `skipsApprovals`),
   * never one the user's own rule forced, never in a thread another program holds. Questions, forms, logins and mesh permissions always reach the user.
   */
  private automaticApproval(rt: ThreadRuntime, req: RaisedRequest, modeId: string | null, userRule: string | null): { answer: RequestResponse; automatic: AutomaticResolution } | null {
    if (req.requestKind !== "approval" || !modeId || userRule) return null;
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
   * Hands yaacd's own answer to a tool approval to the harness (P342); the request is already
   * journaled `submitted` by yaacd. The harness's confirmation records it resolved `by: yaacd`.
   * If the harness does not take it, the request goes back to the user — nothing is re-sent.
   */
  private approveAutomatically(rt: ThreadRuntime, rec: RequestRecord, answer: RequestResponse): void {
    this.updateIndex(rt);
    this.activity.emit();
    let provider: HarnessProvider;
    try {
      provider = this.provider(rt);
    } catch (e) {
      this.automaticFailed(rt, rec, (e as Error).message);
      return;
    }
    void provider.respond(rt.record.native, rec.requestId, answer).catch((e: Error) => this.automaticFailed(rt, rec, e.message));
  }

  private automaticFailed(rt: ThreadRuntime, rec: RequestRecord, why: string): void {
    this.opts.log(`automatic approval of ${rec.requestId} in ${rt.id} was not taken (${why}); asking the user`);
    if (rec.state !== "submitted") return;
    delete rec.automatic;
    delete rec.resolution;
    this.setRequestState(rt, rec, "pending", null);
    this.mesh?.requestRaised(rt, rec);
  }

  /** Records the answer to a request yaacd raised itself. */
  resolveOwnRequest(rt: ThreadRuntime, rec: RequestRecord, answer: RequestResponse, client: ClientLink | null): void {
    const resolution: RequestResolution = { by: client ? "client" : "elsewhere", at: nowIso(), answer };
    if (client) {
      resolution.clientId = client.key;
      if (client.host) resolution.clientHost = client.host;
    }
    this.setRequestState(rt, rec, "resolved", resolution);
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
    spawnedBy: string;
    /** Resolved by the local mesh attachment. A caller on another target has no local runtime. */
    parent?: ThreadRuntime | null;
    /** Records the mesh relationship before buffered provider events are published. */
    onStarted?: (rt: ThreadRuntime, turnId: TurnId) => void;
    agents?: ThreadRecord["agents"] | null;
  }): Promise<{ threadId: string; turnId: TurnId }> {
    const { instance, provider } = this.registry.usable(p.instance);
    if (!fs.existsSync(p.cwd) || !fs.statSync(p.cwd).isDirectory()) throw rpc("invalid_params", `the working directory ${p.cwd} does not exist on this target`);
    this.checkModelEnabled(instance, p.model);
    this.checkModel(instance.descriptor, p.model);
    const uploadsKey = `spawn:${randomId("s", 12)}`;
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
        cwd: p.cwd, model, effort: p.effort ?? null, mode: p.mode ?? null, spawnedBy: p.spawnedBy,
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
    const rt = this.createThread(
      instance,
      started.thread,
      {
        cwd: p.cwd,
        originKind: "yaac",
        title: p.title,
        preview: "",
        model: advertisedModel,
        uploadsKey,
        spawnedBy: p.spawnedBy,
        ...(p.agents ? { agents: p.agents } : {}),
      },
      true,
      launchStoreKey,
    );
    try {
      p.onStarted?.(rt, started.turn);
      this.turnBegan(rt, started.turn, "mesh", p.parts, null, p.journalItems);
      this.trustNotice(rt, trusted);
    } finally {
      this.finishPendingStart(key);
    }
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
        yaacThreadId: parent.id, nativeThreadId: parent.record.native,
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
          yaacThreadId: this.boundThread(legacyId)?.id ?? createdThreadId(legacyId),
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
    const rt = this.requireThread(threadId);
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
    return this.refreshExternal(this.requireThread(threadId));
  }

  // ── Turn control ───────────────────────────────────────────────────────────────────────

  async threadWakeStop(threadId: string, wakeId: string, opId: string): Promise<Record<string, never>> {
    return this.ops.run(METHODS.THREAD_WAKE_STOP, opId, async () => {
      this.mesh?.cancelWake?.(this.requireThread(threadId), wakeId);
      return {};
    });
  }

  async turnInterrupt(client: ClientLink, p: TurnInterruptParams): Promise<void> {
    const rt = this.requireThread(p.threadId);
    if (!rt.activeTurn || rt.activeTurn !== p.turnId) {
      throw rpc("turn_mismatch", `turn ${String(p.turnId)} is not the running turn`, rt.activeTurn ? { activeTurn: rt.activeTurn } : undefined);
    }
    this.checkWriter(rt, client, false);
    this.mesh?.cancelWake?.(rt);
    if (p.hold === true && !rt.record.hold) this.setHold(rt, { label: "the user", at: nowIso() });
    await this.provider(rt).interrupt(rt.record.native, p.turnId);
    if (rt.activeTurn === p.turnId) void this.endIfLost(rt, p.turnId);
  }

  /** After a Stop the turn has not answered: once it has had its time, is it running at all? */
  private async endIfLost(rt: ThreadRuntime, turn: TurnId): Promise<void> {
    const deadline = Date.now() + NOW_INTERRUPT_WAIT_MS;
    while (rt.activeTurn === turn && Date.now() < deadline) await sleepMs(50);
    if (rt.activeTurn !== turn) return;
    await this.endLostTurn(rt, turn, NOW_INTERRUPT_WAIT_MS).catch(() => false);
    if (rt.activeTurn === turn && !rt.deleted) this.noticeItem(rt, "warning", "YAAC could not confirm that the turn ended after Stop. It remains open.");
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
      const rt = this.findThread(p.threadId);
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
      this.mesh?.humanInput?.(rt);
      const input = await this.buildInput(rt.uploadsKey, parts, "user", true);
      if (rt.activeTurn !== p.turnId) throw notActed("turn_mismatch", `turn ${String(p.turnId)} is not the running turn`);
      await provider.steer(rt.record.native, p.turnId, input);
      const item = this.steeredMessage(p.turnId, parts, p.opId, source);
      this.append(rt, { type: "itemStarted", item });
      this.append(rt, { type: "itemCompleted", item }, undefined, true);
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

  private watchRequestStorage(rt: ThreadRuntime): Map<string, RequestRecord> {
    const existing = this.requestStorage.get(rt);
    if (existing) return existing;
    const waiting = new Map<string, RequestRecord>();
    this.requestStorage.set(rt, waiting);
    this.requestStorageNotice(rt, "Request storage is stalled. YAAC will keep the request and retry saving it.");
    this.scheduleRequestStorageRetry();
    return waiting;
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
      this.retryRequestStorage();
    }, REQUEST_STORAGE_RETRY_MS);
    this.requestStorageTimer.unref();
  }

  /** The provider event already happened. If the ledger is blocked, try the
   * separate recovery directory, then retain the full change for local retry. */
  private saveObservedRequest(rt: ThreadRuntime, rec: RequestRecord): boolean {
    try {
      rt.saveRequests(rec);
      this.requestStorage.get(rt)?.delete(rec.requestId);
      return true;
    } catch {
      const waiting = this.watchRequestStorage(rt);
      try {
        rt.spillRequest(rec);
        waiting.delete(rec.requestId);
        return true;
      } catch {
        waiting.set(rec.requestId, rec);
        return false;
      }
    }
  }

  private retryRequestStorage(): void {
    for (const [rt, waiting] of this.requestStorage) {
      if (rt.deleted) {
        this.requestStorage.delete(rt);
        continue;
      }
      if (rt.hasSpilledRequests || !waiting.size) rt.retryRequestLedger();
      if (!waiting.size && rt.queueLedgerUnknown) rt.loadQueue();
      for (const rec of [...waiting.values()]) {
        if (!this.saveObservedRequest(rt, rec)) continue;
        try {
          if (rec.openingItem) this.publishNativeRequest(rt, rec);
          else this.publishRequestState(rt, rec, rec.resolution);
        } catch (error) {
          waiting.set(rec.requestId, rec);
          this.opts.log(`thread ${rt.id}: could not publish the saved request: ${(error as Error).message}`);
        }
      }
      if (!waiting.size && !rt.requestLedgerUnknown && !rt.hasSpilledRequests && !rt.queueLedgerUnknown) {
        this.requestStorage.delete(rt);
        this.requestStorageNotice(rt, "Request storage recovered.", "info");
        if (!this.closingRequestStorage) this.resumeMeshAnswers(rt);
        if (!this.closingRequestStorage && rt.pendingRequestCount() === 0) {
          try { if (this.queueRecoveredAnswers(rt) && rt.canDispatch()) this.afterIdle(rt); }
          catch (error) { this.opts.log(`thread ${rt.id}: could not resume queued work: ${(error as Error).message}`); }
        }
      }
    }
    this.scheduleRequestStorageRetry();
  }

  private publishNativeRequest(rt: ThreadRuntime, rec: RequestRecord): void {
    const opening = rec.openingItem!;
    const item = { ...opening, state: rec.state, ...(rec.resolution ? { resolution: rec.resolution } : {}) };
    this.append(rt, { type: "itemStarted", item }, undefined, true);
    delete rec.openingItem;
    this.updateIndex(rt);
    this.activity.emit();
    if (rec.state === "pending") this.mesh?.requestRaised(rt, rec);
  }

  private publishRequestState(rt: ThreadRuntime, rec: RequestRecord, resolution?: RequestResolution | null): void {
    const ev: ThreadEvent = { type: "requestChanged", itemId: rec.itemId, requestId: rec.requestId, state: rec.state };
    if (resolution) ev.resolution = resolution;
    this.append(rt, ev, undefined, true);
    this.updateIndex(rt);
    this.activity.emit();
    if (rt.pendingRequestCount() === 0) this.mesh?.holdReleased?.(rt);
  }

  private setRequestState(
    rt: ThreadRuntime, rec: RequestRecord, state: RequestRecord["state"], resolution: RequestResolution | null,
    observed = false,
  ): boolean {
    const next = { ...rec, state, ...(resolution ? { resolution } : {}) };
    if (observed) {
      Object.assign(rec, next);
      if (!this.saveObservedRequest(rt, rec)) return false;
      if (rec.openingItem) {
        this.publishNativeRequest(rt, rec);
        return true;
      }
    } else {
      rt.saveRequests(next);
      Object.assign(rec, next);
    }
    this.publishRequestState(rt, rec, resolution);
    return true;
  }

  async requestRespond(client: ClientLink, p: RequestRespondParams, source?: MessageSource): Promise<void> {
    await this.ops.run("request/respond", p.opId, async () => {
      if (this.channels.isDialogId(p.requestId)) {
        if (typeof p.threadId !== "string") throw notActed("invalid_params", "threadId is required");
        this.channels.respond(p.threadId, p.requestId, p.response, client);
        return {};
      }
      const rt = this.findThread(p.threadId);
      if (!rt || rt.deleted) throw notActed("thread_not_found", `no thread ${String(p.threadId)} on this target`);
      const rec = rt.requests.get(p.requestId);
      if (!rec) throw notActed("request_not_found", `no request ${String(p.requestId)} in this thread`);
      // A read-only harness sub-agent's request (D162) is answered by whoever may write to its
      // parent: the sub-agent is held by the agent that started it, which is not the one asking
      // for its approval — the user is.
      const writer = this.subagentReadOnly(rt) ? this.subagentParent(rt) : rt;
      if (writer) {
        await this.refreshExternal(writer);
        this.checkWriter(writer, client, true, true);
      }
      if (rec.state !== "pending") throw notActed("request_not_pending", `the request is ${rec.state}`, { state: rec.state });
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
      // A sub-agent's answer is its parent's orchestration acted on.
      this.mesh?.humanInput?.(writer ?? rt);
      if (rec.requestKind === "meshPermission") {
        // yaacd's own request: answered by the mesh, never by the harness.
        if (!this.mesh) throw notActed("capability_missing", "the agent mesh is not available");
        await this.mesh.respond(rt, rec, p.response, client);
        return {};
      }
      if (rec.meshQuestion && questionAnswer) {
        if (rec.meshQuestion.answerIntent) {
          throw notActed("question_pending", "An answer is already saved for this question. YAAC is waiting to deliver it.");
        }
        if (rt.requestLedgerUnknown || this.requestStorage.has(rt)) {
          throw notActed("pending_work_unknown", "YAAC is recovering request storage. Answer after storage recovers.");
        }
        const resolution: RequestResolution = { by: "client", at: nowIso(), answer: questionAnswer, clientId: client.key };
        if (client.host) resolution.clientHost = client.host;
        rec.submittedBy = { key: client.key, host: client.host, ...(source ? { source } : {}) };
        rec.meshQuestion.answerIntent = { opId: p.opId, resolution };
        const identity = { opId: p.opId, threadId: rt.id };
        if (!this.saveObservedRequest(rt, rec)) {
          throw rpc("outcome_unknown", "YAAC could not confirm that your answer was saved. It will retry saving this answer.", identity);
        }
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
            : "YAAC could not verify that the harness session is still available.";
        throw notActed("provider_unavailable", `${detail} The request is preserved in YAAC's history.`);
      }
      let provider: HarnessProvider;
      try {
        provider = this.provider(rt);
      } catch (e) {
        throw new NotActed(e as RpcError);
      }
      if (this.requestStorage.has(rt) || (rec.recoveredQuestion && rt.requestLedgerUnknown)) {
        throw notActed("pending_work_unknown", "YAAC is recovering request storage. Answer after storage recovers.");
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
          throw notActed("provider_unavailable", "The harness has not made this question available to YAAC again. It is still pending.");
        }
      }
      rec.submittedBy = { key: client.key, host: client.host };
      // Journaled (without the answer) before it is handed over.
      this.setRequestState(rt, rec, "submitted", null);
      try {
        await provider.respond(rt.record.native, rec.requestId, p.response);
      } catch (e) {
        if ((rec.state as string) === "submitted") this.setRequestState(rt, rec, "unknown", null);
        throw rpc("provider_unavailable", `the harness did not take the answer: ${(e as Error).message}`);
      }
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
        throw notActed("provider_unavailable", "YAAC could not verify the original harness session. The question is still pending.");
      }
    }
    const journal = this.journalOf(rt);
    const item = journal.itemStateAt(rec.itemId, journal.headSeq) ?? (await this.ensureProjection(rt)).get(rec.itemId);
    if (rec.state !== "pending") throw notActed("request_not_pending", `the request is ${rec.state}`, { state: rec.state });
    if (rt.deleted || rt.record.nativeDeleteInterrupted || this.storeAway(rt) || this.registry.get(rt.record.instance)?.provider !== provider) {
      throw notActed("provider_unavailable", "YAAC could not verify the harness session. The question is still pending.");
    }
    if (rt.requestLedgerUnknown || rt.queueLedgerUnknown || this.requestStorage.has(rt)) {
      throw notActed("pending_work_unknown", "YAAC is recovering pending work. Answer after storage recovers.");
    }
    this.checkWriter(rt, client, true);
    if (item?.kind !== "request" || item.requestKind !== "question") {
      throw notActed("provider_unavailable", "YAAC could not recover the original question. It is still pending.");
    }
    const body: QuestionRequest = { questions: item.questions };
    let answer: RequestResponse;
    try { answer = validateQuestionAnswers(body, p.response); }
    catch (error) { throw new NotActed(error as RpcError); }
    const resolution: RequestResolution = { by: "client", at: nowIso(), answer, clientId: client.key };
    if (client.host) resolution.clientHost = client.host;
    rec.submittedBy = { key: client.key, host: client.host, ...(source ? { source } : {}) };
    rec.recoveredQuestion = { detached: true, body, followup: { opId: p.opId } };
    try {
      if (this.setRequestState(rt, rec, "resolved", resolution, true) && this.queueRecoveredAnswers(rt)) this.pump(rt);
    } catch (error) {
      this.opts.log(`thread ${rt.id}: could not publish the recovered answer: ${(error as Error).message}`);
      this.watchRequestStorage(rt).set(rec.requestId, rec);
    }
    if (!rec.recoveredQuestion.followup?.queued) {
      throw rpc("outcome_unknown", "YAAC could not yet confirm the recovered answer was queued. Check the original operation before sending again.", { opId: p.opId });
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
      unavailable = "this thread's provider cannot read its history back, so YAAC will not fork it";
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
    let cursor: string | null | undefined = null;
    try {
      for (let i = 0; i < 100000; i++) {
        const page = await provider.readThread(src.record.native, { cursor });
        items.push(...page.items);
        cursor = page.cursor;
        if (!cursor) break;
      }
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
    const src = this.requireThread(p.source);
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

  async threadFork(client: ClientLink, p: ThreadForkParams, source?: MessageSource): Promise<ThreadForkResult> {
    return this.ops.run("thread/fork", p.opId, async () => {
      const src = this.findThread(p.source);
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

  private async forkInto(p: ThreadForkParams, withInput: boolean): Promise<{ rt: ThreadRuntime; parts: InputPart[] | null }> {
    const src = this.findThread(p.source);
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
      const rt = this.createThread(
        plan.dest,
        native,
        {
          cwd: src.record.cwd,
          originKind: "yaac",
          forkedFrom: src.id,
          ...(linkedChildren && { linkedChildren }),
          title: `${src.record.titleOverride ?? src.record.generatedTitle ?? src.record.title ?? "Thread"} (fork)`,
          model: model ?? sourceModel,
        },
        false,
        launch.storeKey,
      );
      const cutoff = p.atTurn ?? this.lastCompletedTurn(src);
      const handoff: Item = { id: `fork:${src.id}`, turnId: cutoff ?? "", status: "completed", kind: "handoff", forkKind: "native", forkedFrom: src.id, cutoffTurn: cutoff, startedAt: nowIso(), completedAt: nowIso() };
      this.append(rt, { type: "itemStarted", item: handoff });
      this.append(rt, { type: "itemCompleted", item: handoff });
      this.trustNotice(rt, trusted);
      return { rt, parts };
    } finally {
      this.finishPendingStart(key);
    }
  }

  /**
   * A handoff fork: the transcript is rendered from the harness's store and written to
   * `~/.yaac/handoffs/` before anything is sent; the destination conversation is created with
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
    fs.writeFileSync(file, rendered.markdown, { mode: 0o600 });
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
    const rt = this.createThread(
      dest,
      started.thread,
      {
        cwd: src.record.cwd,
        originKind: "yaac",
        forkedFrom: src.id,
        ...(linkedChildren && { linkedChildren }),
        handoffTranscript: file,
        title,
        // The harness titles the conversation from its first message, which starts with the
        // preamble: YAAC names it after its source instead.
        titleOverride: title,
        preview: (firstText?.text ?? "").slice(0, 120),
        model: advertisedModel,
        uploadsKey,
      },
      true,
      launchStoreKey,
    );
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
    this.append(rt, { type: "itemStarted", item: handoff });
    this.append(rt, { type: "itemCompleted", item: handoff });
    this.turnBegan(rt, started.turn, "user", parts, { key: client.key, host: client.host, ...(source ? { source } : {}) }, undefined, p.opId);
    this.trustNotice(rt, trusted);
    this.finishPendingStart(key);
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

  private retentionWorkBlockers(rt: ThreadRuntime, unsettledSenders: ReadonlySet<string>): Array<{ code: string; detail: string }> {
    const blockers: Array<{ code: string; detail: string }> = [];
    if (rt.requestLedgerUnknown || rt.queueLedgerUnknown || this.requestStorage.has(rt)) {
      blockers.push({ code: "pending_work_unknown", detail: "YAAC could not reconcile this thread's pending-work ledger." });
    }
    if ([...rt.requests.values()].some((request) => request.state !== "resolved" && request.state !== "expired")
      || this.channels.threadHasPending(rt.id)) {
      blockers.push({ code: "awaiting_user", detail: "This thread has a request waiting for you or still being settled." });
    }
    if (rt.waiting.size) blockers.push({ code: "worker_waiting", detail: "This thread is waiting for another agent." });
    if (rt.activeTurn || rt.expectTurn || rt.dispatching || rt.claimed || rt.compactDriver) {
      blockers.push({ code: "turn_in_progress", detail: "This thread is running." });
    }
    if (rt.queue.length || rt.userQueue.length) blockers.push({ code: "queued_work", detail: "This thread has queued work." });
    const meshReason = this.mesh?.retentionBlocker?.(rt, unsettledSenders);
    if (meshReason) blockers.push({ code: "queued_work", detail: meshReason });
    return blockers;
  }

  private assertRetentionWorkSettled(rt: ThreadRuntime): void {
    const unsettled = this.mesh?.retentionUnsettledSenders?.() ?? new Set<string>();
    const blocker = this.retentionWorkBlockers(rt, unsettled)[0];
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

  private async withLegacyRetention<T>(rt: ThreadRuntime, work: () => Promise<T>, nativeDelete = false): Promise<T> {
    if (this.retentionFencesThread(rt.id) || (this.retentionAdmissions.get(rt.id) ?? 0) > 1) {
      throw notActed("thread_in_use", "This thread is already being changed.");
    }
    this.assertRetentionWorkSettled(rt);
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
      publish: (member, protect) => {
        const rt = this.thread(member.address.slice(member.address.indexOf("/") + 1));
        if (!rt || rt.deleted) return;
        if (rt.record.native !== member.nativeId || rt.record.storeKey !== member.storeKey) {
          throw rpc("family_changed", "The thread's bound record changed before the archive state could be saved.");
        }
        rt.record.archived = member.archived;
        rt.record.userArchived = member.archived;
        rt.record.protectedArchive = protect && member.archived ? true : undefined;
        rt.saveRecord();
        this.updateIndex(rt);
      },
    };
  }

  reserveFamily(plan: HousekeepingReserveParams): Promise<void> {
    return reserveFamilyArchive(this.retention, this.familyArchiveHooks(), plan);
  }

  renewFamily(command: HousekeepingCommandRef): Promise<void> {
    return renewFamilyArchive(this.retention, this.familyArchiveHooks(), command);
  }

  applyFamily(params: ThreadFamilyApplyParams): Promise<ThreadFamilyApplyResult> {
    return applyFamilyArchive(this.retention, this.familyArchiveHooks(), params);
  }

  familyStatus(params: HousekeepingStatusParams): Promise<HousekeepingStatusResult> {
    return familyArchiveStatus(this.retention, this.familyArchiveHooks(), params);
  }

  commitFamilyDelete(command: HousekeepingCommandRef): Promise<void> {
    return commitFamilyDelete(this.retention, this.familyArchiveHooks(), command, (evidence) => this.publishFamilyDelete(evidence));
  }

  private publishFamilyDelete(evidence: DeleteEvidence[]): void {
    const entries = evidence.map((member) => ({ member, rt: this.thread(member.address.slice(member.address.indexOf("/") + 1)) }));
    const hooks = this.familyArchiveHooks();
    for (const { member, rt } of entries) {
      if (!rt) continue;
      if (hooks.deleteWork(member.address) !== member.work || rt.record.instance !== member.instance
        || rt.record.native !== member.observation.info.native || rt.record.storeKey !== member.storeKey) {
        throw rpc("outcome_unknown", "A reviewed thread changed before its YAAC history could be removed.");
      }
    }
    for (const { rt } of entries) if (rt) this.forget(rt);
  }

  releaseFamily(command: HousekeepingCommandRef): void {
    for (const address of this.retention.release(command)) {
      const rt = this.thread(address.slice(address.indexOf("/") + 1));
      if (!rt) continue;
      this.pump(rt);
      this.mesh?.holdReleased?.(rt);
    }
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
        block(address, "family_changed", "The family has a duplicate or cyclic ownership edge.");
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
        block(address, "identity_unverified", "The conversation or its bound store could not be verified.");
        continue;
      }
      const meshParent = rt ? mesh.retentionParent(rt) : null;
      if (parent && meshParent !== parent) {
        block(address, "family_changed", "The worker does not confirm the parent's ownership edge.");
        continue;
      }
      const deleting = p.action === "delete";
      let scope: Array<NativeArchiveMember | NativeDeleteMember>;
      try {
        if (deleting && provider?.inspectDeleteScope && provider.observeDelete) scope = await provider.inspectDeleteScope(native);
        else if (!deleting && provider?.inspectArchiveScope) scope = await provider.inspectArchiveScope(native, p.action === "archive");
        else throw new Error("The harness cannot verify the requested native scope.");
      } catch (error) {
        block(address, deleting ? "delete_scope_unavailable" : "archive_scope_unavailable", (error as Error).message);
        continue;
      }
      if (instance.provider !== provider || instance.descriptor.store.key !== storeKey
        || (rt && (rt.deleted || this.thread(rt.id) !== rt || mesh.retentionParent(rt) !== meshParent))
        || scope.length > 10_000 || (members.size + scope.length) > 10_000) {
        block(address, "family_changed", "The reviewed branch changed or exceeds the supported size.");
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
        block(address, "archive_scope_unavailable", "The harness returned an inconsistent scope.");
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
          block(memberAddress, "family_changed", "A verified removed participant is present again.");
          continue;
        }
        const current = this.threadByNative(instance.config.id, info.native);
        const nativeParent = info.parent ? byNative.get(info.parent) : undefined;
        const relation = info.native === native ? meshParent ?? undefined : nativeParent;
        const nativeScope = byNative.get(scopeRoot);
        if (!nativeScope || members.has(memberAddress) || (!nativeParent && info.native !== native)
          || (current && current.record.storeKey !== storeKey)) {
          block(memberAddress, "family_changed", "Two scopes overlap, or a native member's ancestry is unverified.");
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
          protect("capability_missing", "The harness cannot make the requested change.");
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
        ...this.retentionWorkBlockers(runtime, unsettledSenders).map((blocker) => ({ address, ...blocker })),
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
      const rt = this.findThread(p.threadId);
      if (!rt || rt.deleted) throw notActed("thread_not_found", `no thread ${String(p.threadId)}`);
      if (typeof p.title !== "string" || !p.title.trim()) throw notActed("invalid_params", "title is required");
      const provider = await this.gated(rt, "threadRename", "rename");
      await provider.rename!(rt.record.native, p.title);
      rt.record.titleOverride = p.title;
      rt.record.updatedAt = nowIso();
      rt.saveRecord();
      this.updateIndex(rt);
      return {};
    });
  }

  async threadArchive(p: { opId: string; threadId: string }): Promise<void> {
    await this.ops.run("thread/archive", p.opId, async () => {
      const rt = this.findThread(p.threadId);
      if (!rt || rt.deleted) throw notActed("thread_not_found", `no thread ${String(p.threadId)}`);
      return this.withLegacyRetention(rt, async () => {
        await this.requireRetentionSingleton(rt, "archive");
        const provider = await this.gated(rt, "threadArchive", "archive");
        this.assertRetentionWorkSettled(rt);
        await provider.archive!(rt.record.native);
        let stopReason: string | undefined;
        try { this.assertRetentionWorkSettled(rt); }
        catch (error) { stopReason = (error as Error).message; }
        rt.record.archived = true;
        rt.record.userArchived = true;
        rt.record.protectedArchive = stopReason ? true : undefined;
        rt.saveRecord();
        this.updateIndex(rt);
        if (stopReason) throw rpc("retention_stopped", `${stopReason} The harness archived the session. YAAC kept it visible.`);
        return {};
      });
    });
  }

  /** `thread/unarchive`, with the harness's own unarchive (under `threadArchive`). */
  async threadUnarchive(p: { opId: string; threadId: string }): Promise<void> {
    await this.ops.run("thread/unarchive", p.opId, async () => {
      const rt = this.findThread(p.threadId);
      if (!rt || rt.deleted) throw notActed("thread_not_found", `no thread ${String(p.threadId)}`);
      return this.withLegacyRetention(rt, async () => {
        await this.requireRetentionSingleton(rt, "restore");
        const away = this.storeAway(rt);
        if (away) throw notActed("provider_unavailable", away);
        const inst = this.registry.get(rt.record.instance);
        const provider = inst?.provider;
        if (!provider || typeof provider.unarchive !== "function" || !(inst!.descriptor.capabilities ?? []).includes("threadArchive")) {
          throw notActed("capability_missing", "this thread's provider cannot unarchive threads");
        }
        this.assertRetentionWorkSettled(rt);
        await provider.unarchive(rt.record.native);
        rt.record.archived = false;
        rt.record.userArchived = false;
        rt.record.protectedArchive = undefined;
        rt.saveRecord();
        this.updateIndex(rt);
        return {};
      });
    });
  }

  private async requireRetentionSingleton(rt: ThreadRuntime, action: "archive" | "restore" | "delete",
    evidence?: Map<string, NativeDeleteMember>): Promise<void> {
    const root = this.mesh?.addressOf?.(rt.id);
    if (!root) throw notActed("family_confirmation_required", "YAAC could not verify that this thread has no workers.");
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

  private saveStandaloneDeleteObservation(rt: ThreadRuntime, disposition?: "unchanged" | "removed" | "partial" | "present"): void {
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
    try { rt.saveRecord(true); }
    catch (error) {
      rt.record.standaloneDeleteIntent = intent;
      throw error;
    }
  }

  /**
   * `thread/delete` (D110). The native call precedes local removal. If work
   * arrives inside that call, reconcile the native outcome and keep the YAAC
   * journal. Local-only deletion leaves the native session undiscovered.
   */
  async threadDelete(client: ClientLink, p: { opId: string; threadId: string; alsoInHarness?: boolean }): Promise<void> {
    await this.ops.run("thread/delete", p.opId, async () => {
      const rt = this.findThread(p.threadId);
      if (!rt || rt.deleted) throw notActed("thread_not_found", `no thread ${String(p.threadId)}`);
      return this.withLegacyRetention(rt, async () => {
        await this.refreshExternal(rt);
        this.checkWriter(rt, client, true);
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
          try { rt.saveRecord(true); }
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
            this.saveStandaloneDeleteObservation(rt, disposition);
            const native = observed?.detail ?? observationError ?? (disposition === "removed" ? "The harness session was removed."
              : disposition === "unchanged" ? nativeError ?? "The harness session is still present."
                : "YAAC could not verify complete removal of the harness session.");
            const message = [workBlocker, native, "YAAC kept the thread and its history."].filter(Boolean).join(" ");
            this.noticeItem(rt, "warning", message);
            this.updateIndex(rt);
            throw rpc(workBlocker || disposition === "unchanged" ? "retention_stopped" : "outcome_unknown", message);
          }
          this.recordStandaloneRemoval(instance, store, nativeId);
        } else {
          this.assertRetentionWorkSettled(rt);
          this.forgotten.add(this.nativeKey(rt.record.instance, rt.record.native));
          this.saveForgotten();
        }
        this.forget(rt);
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
      this.channels.respond(undefined, requestId, response, client);
    }
  }

  private saveForgotten(deleted: ReadonlySet<string> = this.standaloneDeleted): void {
    writeJsonAtomic(this.forgottenFile, { natives: [...this.forgotten], deleted: [...deleted] });
  }

  private recordStandaloneRemoval(instance: string, store: string, native: string): void {
    const key = JSON.stringify([instance, store, native]);
    const deleted = new Set(this.standaloneDeleted).add(key);
    try {
      this.saveForgotten(deleted);
      syncDirectory(this.opts.home);
      this.standaloneDeleted.add(key);
    } catch (error) {
      throw rpc("outcome_unknown", `The harness removed the session but YAAC could not record the removal: ${(error as Error).message}`);
    }
  }

  private isForgotten(instanceId: string, native: string): boolean {
    return this.forgotten.has(this.nativeKey(instanceId, native));
  }

  /** An explicit lookup found a forgotten session: it is wanted again. */
  private remember(instanceId: string, native: string): void {
    if (this.forgotten.delete(this.nativeKey(instanceId, native))) this.saveForgotten();
  }

  private forget(rt: ThreadRuntime): void {
    this.channels.threadRemoved(rt.id);
    this.mesh?.threadRemoved(rt);
    this.voice.endThread(rt.id, "The thread was removed.");
    this.calls.endThread(rt.id, "The thread was removed.");
    for (const rec of rt.requests.values()) this.questionWaiters.get(rec)?.(null);
    rt.deleted = true;
    for (const w of rt.queue.splice(0)) w.reject(rpc("thread_not_found", "the thread was deleted"));
    if (rt.flushTimer) clearTimeout(rt.flushTimer);
    rt.journal?.destroy();
    fs.rmSync(rt.dir, { recursive: true, force: true });
    this.uploads.removeThread(rt.uploadsKey);
    // A handoff transcript is pinned to its thread: it goes with it.
    if (rt.record.handoffTranscript) fs.rmSync(path.dirname(rt.record.handoffTranscript), { recursive: true, force: true });
    this.threads.delete(rt.id);
    this.byNative.delete(rt.record.instance, rt.record.native, rt.id);
    if (this.index.remove(rt.id)) this.broadcast("thread/removed", { threadId: rt.id, token: this.index.token });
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
    const stillPending = () => !rt.deleted && instance.provider === provider && instance.descriptor.store.key === store && this.needsMetadata(rt);
    state.pending = Promise.resolve().then(async () => {
      if (!stillPending()) return;
      const info = await provider.lookupThread!(native);
      if (!stillPending()) return;
      if (info?.native === native && info.cwd) this.discovered(instance, info);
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

  private onProviderEvent(instanceId: string, ev: ProviderEvent): void {
    try {
      this.handleProviderEvent(instanceId, ev);
    } catch (e) {
      this.opts.log(`provider event ${ev.type} from ${instanceId} failed: ${(e as Error).stack ?? e}`);
    }
  }

  private handleProviderEvent(instanceId: string, ev: ProviderEvent): void {
    const instance = this.registry.get(instanceId);
    if (!instance) return;
    // Not about a thread: the registry's listeners (re-probe; rate limits, session/ratelimits.ts) take these.
    if (ev.type === "descriptorChanged" || ev.type === "rateLimitsChanged") return;
    if (ev.type === "threadChanged") {
      if (this.retiredBinding(instanceId, instance.descriptor.store.key, ev.info.native)) return;
      if (this.pendingStarts.has(instanceId) && !this.byNative.has(instanceId, ev.info.native, this.storeNow(instanceId))) {
        this.bufferEvent(instanceId, ev);
        return;
      }
      const known = this.threadByNative(instanceId, ev.info.native);
      if (!known && (this.isForgotten(instanceId, ev.info.native)
        || this.retention.deletedNative(instanceId, instance.descriptor.store.key, ev.info.native, ev.info.createdAt))) return;
      if (!known && this.caps.autoDiscover === false
        && !(ev.info.parent && this.threadByNative(instanceId, ev.info.parent))) return;
      this.discovered(instance, ev.info);
      return;
    }
    if (ev.type === "threadRemoved") {
      const id = this.byNative.get(instanceId, ev.thread, this.storeNow(instanceId));
      const rt = id ? this.threads.get(id) : undefined;
      // Native events may arrive after a stopped Delete or after reconnect.
      // Only a reviewed commit can forget the local record.
      if (rt && !rt.deleted && !this.retentionFencesThread(rt.id)
        && rt.record.nativeDeleteInterrupted !== "removed" && rt.record.nativeDeleteInterrupted !== "reported") {
        rt.record.nativeDeleteInterrupted = "reported";
        rt.saveRecord();
        this.noticeItem(rt, "warning", this.nativeDeleteUnavailable(rt)!);
        this.updateIndex(rt);
      }
      return;
    }
    const store = this.storeNow(instanceId);
    const id = this.byNative.get(instanceId, ev.thread, store);
    let rt = id ? this.threads.get(id) : undefined;
    if (store && this.retiredBinding(instanceId, store, ev.thread)) {
      if (ev.type === "requestRaised") {
        this.deletedQuestions.observe({ instance: instanceId, store, native: ev.thread, requestId: ev.requestId }, ev.request);
      } else if (ev.type === "requestResolved") {
        this.deletedQuestions.confirm({ instance: instanceId, store, native: ev.thread, requestId: ev.requestId });
      } else if (ev.type === "requestExpired") {
        this.deletedQuestions.unavailable({ instance: instanceId, store, native: ev.thread, requestId: ev.requestId });
      }
      return;
    }
    if (!rt) {
      if (this.pendingStarts.has(instanceId)) {
        this.bufferEvent(instanceId, ev);
        return;
      }
      // An observation alone does not import new external sessions when discovery is off.
      if (ev.type === "threadObserved" && this.caps.autoDiscover === false) return;
      // A conversation the user deleted from YAAC only stays out.
      if (this.isForgotten(instanceId, ev.thread)) return;
      if (instance.config.kind === "codex") {
        // Events and approvals must reach the journal even if we do not yet know how to file
        // the conversation. In particular an externally spawned sub-agent can arrive here.
        rt = this.createThread(instance, ev.thread, { cwd: "", originKind: "programmatic", metadataPending: true }, false);
      } else {
        rt = this.discovered(instance, { native: ev.thread, cwd: this.opts.home, createdAt: nowIso(), updatedAt: nowIso(), originKind: "interactive" });
      }
    }
    if (!rt || rt.deleted) return;
    if (this.needsMetadata(rt)) void this.recoverMetadata(instance, rt);
    switch (ev.type) {
      case "threadObserved":
        return;
      case "runningCommands": {
        const changed = !!rt.runningCommands.length !== !!ev.commands.length;
        rt.runningCommands = ev.commands;
        rt.commandController = ev.controller;
        this.updateIndex(rt);
        if (changed) this.activity.emit();
        return;
      }
      case "turnStarted": {
        if (rt.activeTurn === ev.turnId) return;
        if (rt.expectTurn && (!ev.origin || ev.origin === rt.expectTurn.origin)) {
          const x = rt.expectTurn;
          this.turnBegan(rt, ev.turnId, x.origin, x.parts, x.driver, x.items, x.opId);
          return;
        }
        rt.activeTurn = ev.turnId;
        rt.turnOrigin = ev.origin ?? "external";
        rt.driver = ev.origin === "user" ? rt.compactDriver : null;
        rt.lastStatus = null;
        rt.saveRuntime();
        this.append(rt, { type: "turnStarted", turnId: ev.turnId, origin: rt.turnOrigin, at: ev.at ?? nowIso() });
        if (rt.driver) this.appendControl(rt);
        this.updateIndex(rt);
        this.activity.emit();
        this.mesh?.turnStarted(rt, ev.turnId, rt.turnOrigin);
        return;
      }
      case "turnCompleted": {
        this.flushDeltas(rt);
        for (const r of rt.requests.values()) {
          if (r.turnId !== ev.turnId) continue;
          if (r.meshQuestion) {
            this.endMeshQuestion(rt, r, ev.status === "interrupted" && !r.recoveredPending);
            continue;
          }
          // A mesh permission prompt is yaacd's own, not the harness's: it outlives the turn.
          if (r.requestKind === "meshPermission") continue;
          if (r.state === "pending" && r.recoveredQuestion) r.recoveredQuestion.detached = true;
          else if (r.state === "pending" && !rt.record.nativeDeleteInterrupted && !this.requestProtectedByDelete(rt.id)) this.setRequestState(rt, r, "expired", null, true);
          else if (r.state === "submitted") this.setRequestState(rt, r, "unknown", null, true);
        }
        const status = rt.interruptReason === "update" && ev.status === "interrupted" ? "interruptedByUpdate" : ev.status;
        if (status === "interruptedByUpdate") {
          const notice: Item = { id: `notice:update:${ev.turnId}`, turnId: ev.turnId, status: "completed", kind: "notice", noticeKind: "interruptedByUpdate", text: "This turn was interrupted because yaacd was updated." };
          this.append(rt, { type: "itemStarted", item: notice });
          this.append(rt, { type: "itemCompleted", item: notice });
        }
        // Mesh repeats anchor to the daemon's observation at millisecond precision.
        const at = rt.turnOrigin === "mesh" ? new Date().toISOString() : ev.at ?? nowIso();
        const done: ThreadEvent = { type: "turnCompleted", turnId: ev.turnId, status, at };
        if (ev.error) done.error = ev.error;
        if (ev.usage) done.usage = ev.usage;
        this.mesh?.turnFinishing(rt, ev.turnId, status, ev.error ?? null);
        this.append(rt, done, undefined, true);
        const hadDriver = !!rt.driver;
        if (rt.activeTurn === ev.turnId || rt.activeTurn) {
          rt.activeTurn = null;
          rt.turnOrigin = null;
          rt.driver = null;
        }
        rt.interruptReason = null;
        rt.lastStatus = status;
        rt.waiting.clear();
        rt.saveRuntime();
        if (hadDriver) this.appendControl(rt);
        rt.record.updatedAt = nowIso();
        rt.saveRecord();
        this.updateIndex(rt);
        // Last of the bookkeeping, and never fatal: compaction is an optimisation, and a failed
        // one leaves the journal whole (on Windows it once aborted the turn's completion here).
        this.compactJournal(rt);
        this.activity.emit();
        this.mesh?.turnCompleted(rt, ev.turnId, at);
        this.resumeMeshAnswers(rt);
        if (rt.canDispatch()) this.afterIdle(rt);
        // A turn ended in this checkout: its git status may have changed.
        if (rt.record.repo) void this.gitStatus.refresh(rt.record.repo.root, true);
        return;
      }
      case "itemStarted":
      case "itemUpdated":
      case "itemCompleted": {
        const item = this.boundItem(rt, clone(ev.item), ev.type === "itemCompleted");
        if (item.kind === "agentMessage" && ev.type === "itemCompleted" && item.text) {
          rt.record.preview = item.text.slice(0, 120);
        }
        // User-role items can be instructions from a parent agent or harness metadata.
        // A provider must specifically identify a human prompt before we attribute it.
        if (item.kind === "userMessage" && (item.sentFrom?.type !== "outsideYaac" || rt.record.subagent)) {
          delete item.sentFrom;
        }
        this.stampItem(rt, item, ev.type === "itemCompleted");
        const wasWaiting = rt.waiting.size > 0;
        if (item.kind === "meshWait" && item.status === "inProgress" && ev.type !== "itemCompleted") rt.waiting.add(item.id);
        else rt.waiting.delete(item.id);
        const durable = (item.kind === "userMessage" && item.status === "completed") ||
          (item.kind === "toolCall" && item.workflow !== undefined) ||
          (item.kind === "notice" && item.id.startsWith("notice:command:")) ||
          (ev.type === "itemCompleted" && item.kind === "agentMessage" && !!rt.record.spawnedBy);
        this.append(rt, { type: ev.type, item }, undefined, durable);
        if (wasWaiting !== rt.waiting.size > 0) this.updateIndex(rt);
        if (ev.type === "itemCompleted") this.mesh?.itemCompleted(rt, item);
        return;
      }
      case "itemDelta": {
        if (ev.field === "output") {
          const kept = this.trackOutput(rt, ev.itemId, ev.delta);
          if (kept) this.delta(rt, ev.itemId, "output", kept);
          return;
        }
        if (ev.field === "text" || ev.field === "reasoning") this.delta(rt, ev.itemId, ev.field, ev.delta);
        return;
      }
      case "requestRaised": {
        const req = ev.request;
        // The new transport may deliver the same question again. It now owns
        // the native callback, while the existing record owns the card and answer.
        if (req.requestKind === "question" && rt.requests.get(ev.requestId)?.requestKind === "question") return;
        const itemId = `request:${ev.requestId}`;
        const secret = req.requestKind === "question" ? (req.questions ?? []).filter((q) => q.secret).map((q) => q.id) : [];
        const rec: RequestRecord = { requestId: ev.requestId, itemId, turnId: ev.turnId, requestKind: req.requestKind, state: "pending", secretQuestions: secret };
        // This question can outlive a Delete that was stopped or interrupted.
        // Even a later idle probe is not evidence that it was settled.
        if (rt.record.standaloneDeleteIntent) rec.recoveredPending = true;
        if (req.requestKind === "approval" && !ev.userRule) rec.approval = req;
        const opening = { id: itemId, turnId: ev.turnId, status: "inProgress", startedAt: nowIso(),
          kind: "request", requestId: ev.requestId, state: "pending", blocking: ev.blocking ?? true, ...req } as Extract<Item, { kind: "request" }>;
        rec.openingItem = opening;
        rt.requests.set(ev.requestId, rec);
        // Preserve the entire question before publishing it or handing it an answer.
        if (!this.saveObservedRequest(rt, rec)) return;
        const auto = this.requestStorage.has(rt) || this.requestProtectedByDelete(rt.id)
          ? null : this.automaticApproval(rt, req, ev.mode ?? null, ev.userRule ?? null);
        if (auto) {
          // A tool approval in a never-ask thread (P342): yaacd answers it. The hand-over is
          // journaled (`submitted`, by yaacd) before it is made, and the item enters the
          // transcript in that state — no window shows it as waiting for the user.
          const submitted: RequestRecord = { ...rec, automatic: auto.automatic, state: "submitted",
            resolution: { by: "yaacd", automatic: auto.automatic, answer: auto.answer, at: nowIso() } };
          try { rt.saveRequests(submitted); }
          catch {
            // The automatic answer has not been sent. Preserve the still-open
            // request without scheduling an automatic answer on recovery.
            if (this.saveObservedRequest(rt, rec)) this.publishNativeRequest(rt, rec);
            return;
          }
          Object.assign(rec, submitted);
        }
        this.publishNativeRequest(rt, rec);
        if (auto) this.approveAutomatically(rt, rec, auto.answer);
        return;
      }
      case "requestResolved": {
        const rec = rt.requests.get(ev.requestId);
        if (!rec || rec.state === "resolved" || rec.state === "expired") return;
        const resolution: RequestResolution = { by: "elsewhere", at: nowIso() };
        if (ev.by === "client" && rec.automatic) {
          resolution.by = "yaacd";
          resolution.automatic = rec.automatic;
        } else if (ev.by === "client" && rec.submittedBy) {
          resolution.by = "client";
          resolution.clientId = rec.submittedBy.key;
          if (rec.submittedBy.host) resolution.clientHost = rec.submittedBy.host;
        }
        const answer = this.redact(rec, ev.answer);
        if (answer) resolution.answer = answer;
        this.setRequestState(rt, rec, "resolved", resolution, true);
        return;
      }
      case "requestExpired": {
        const rec = rt.requests.get(ev.requestId);
        if (rec?.state === "pending" && rec.recoveredQuestion) return;
        if (rec && (rec.state === "pending" || rec.state === "submitted")) this.setRequestState(rt, rec, "expired", null, true);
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
          rt.saveRecord();
          this.updateIndex(rt);
        }
        return;
      }
      case "settingsChanged": {
        if (ev.applied.model) rt.record.model = ev.applied.model;
        void this.computeEffective(rt).then((effective) => {
          if (rt.deleted) return;
          this.append(rt, { type: "settingsChanged", effective: { ...effective, applied: { ...effective.applied, ...ev.applied } } });
          this.updateIndex(rt);
        });
        return;
      }
      case "usageUpdated": {
        const u: ThreadEvent = { type: "usageUpdated" };
        if (ev.tokens) u.tokens = rt.tokens = ev.tokens;
        if (ev.context) u.context = rt.context = ev.context;
        this.append(rt, u);
        return;
      }
    }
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

  private bufferEvent(instanceId: string, ev: ProviderEvent): void {
    const list = this.buffered.get(instanceId) ?? [];
    list.push(ev);
    this.buffered.set(instanceId, list);
  }

  // ── Bounded tool output ────────────────────────────────────────────────────────────────

  private outputFile(rt: ThreadRuntime, itemId: string): string {
    return path.join(rt.dir, "outputs", `${sha256Hex(itemId).slice(0, 32)}.out`);
  }

  /** Records streamed output; returns the part that still fits the inline head. */
  private trackOutput(rt: ThreadRuntime, itemId: string, delta: string): string {
    let t = rt.outputs.get(itemId);
    if (!t) {
      const file = this.outputFile(rt, itemId);
      ensureDir(path.dirname(file));
      fs.writeFileSync(file, "", { mode: 0o600 });
      t = { file, bytes: 0, headBytes: 0, truncated: false };
      rt.outputs.set(itemId, t);
    }
    fs.appendFileSync(t.file, delta);
    t.bytes += Buffer.byteLength(delta);
    if (t.headBytes >= OUTPUT_HEAD_BYTES) {
      t.truncated = true;
      return "";
    }
    const kept = utf8Head(delta, OUTPUT_HEAD_BYTES - t.headBytes);
    t.headBytes += Buffer.byteLength(kept);
    if (kept.length < delta.length) t.truncated = true;
    return kept;
  }

  /** Bounds a tool call's output: a head, its true size, and the rest kept for reading on demand. */
  private boundItem(rt: ThreadRuntime, item: Item, final: boolean): Item {
    if (item.kind !== "toolCall") return item;
    const track = rt.outputs.get(item.id);
    const full = typeof item.output === "string" ? item.output : null;
    const size = full !== null ? Buffer.byteLength(full) : track?.bytes ?? 0;
    if (full !== null && size > OUTPUT_HEAD_BYTES) {
      const file = this.outputFile(rt, item.id);
      ensureDir(path.dirname(file));
      fs.writeFileSync(file, full, { mode: 0o600 });
      item.output = utf8Head(full, OUTPUT_HEAD_BYTES);
      item.outputTruncated = true;
      item.outputBytes = size;
    } else if (full === null && track) {
      const head = fs.readFileSync(track.file, "utf8");
      item.output = utf8Head(head, OUTPUT_HEAD_BYTES);
      item.outputTruncated = track.truncated;
      item.outputBytes = track.bytes;
    } else if (full !== null && track && track.truncated) {
      // The final item carries less than was streamed: keep what was streamed.
      item.outputTruncated = true;
      item.outputBytes = Math.max(size, track.bytes);
    }
    if (final) {
      rt.outputs.delete(item.id);
      if (!item.outputTruncated) fs.rmSync(this.outputFile(rt, item.id), { force: true });
    }
    return item;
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
          this.handleProviderEvent(rt.record.instance, { type: "turnCompleted", thread: rt.record.native, turnId: turn, status: "interrupted" });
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
        ],
      });
    }
    return { sections };
  }

  /**
   * Stops: journals flushed and closed, the index saved, providers disposed. Bounded: nothing
   * here may keep the process from exiting (idle exit, a signal). What must not be lost is on
   * disk before the waits that can be cut short — git status is only a cache, and a provider
   * that does not finish disposing has nothing yaacd still needs.
   */
  async close(): Promise<void> {
    this.closingRequestStorage = true;
    if (this.requestStorageTimer) clearTimeout(this.requestStorageTimer);
    this.retryRequestStorage();
    this.titleJobs.abort();
    if (this.gitTimer) clearInterval(this.gitTimer);
    this.gitTimer = null;
    if (this.controlTimer) clearInterval(this.controlTimer);
    this.controlTimer = null;
    if (!(await within(this.gitStatus.idle().catch(() => {}), CLOSE_GIT_WAIT_MS))) {
      this.opts.log(`stop: git status still computing after ${CLOSE_GIT_WAIT_MS} ms; not waiting for it`);
    }
    this.terminals.shutdown();
    this.voice.shutdown();
    this.calls.shutdown();
    this.gitStatus.close();
    for (const rt of this.threads.values()) {
      this.flushDeltas(rt);
      rt.journal?.close();
    }
    this.index.save();
    this.ops.close();
    if (!(await within(this.registry.dispose().catch(() => {}), CLOSE_DISPOSE_WAIT_MS))) {
      this.opts.log(`stop: a provider had not finished closing after ${CLOSE_DISPOSE_WAIT_MS} ms; not waiting for it`);
    }
    this.deletedQuestions.close();
  }

  /** Expose for tests: the last journal sequence of a thread. */
  position(threadId: string): JournalPosition {
    const j = this.journalOf(this.requireThread(threadId));
    return { epoch: j.epoch, seq: j.headSeq };
  }
}

export { lastSeqOf, applyDelta };

/** The user message a `!command` is journaled as (P344): the text `!command`, as a command. */
function shellParts(command: string): InputPart[] {
  return [{ type: "text", text: `!${command}`, role: "command" } as InputPart];
}
