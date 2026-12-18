import { PlanLedger } from "./planning.js";
// Per-thread runtime state and its on-disk record.

import * as path from "node:path";
import type {
  GeneratedArtifact,
  ThreadGist,
  AgentsPolicy,
  ContextUsage,
  HarnessSubagent,
  InputPart,
  Item,
  RepoLocation,
  TokenUsage,
  OriginKind,
  ProjectRef,
  AutomaticResolution,
  QuestionRequest,
  RequestResolution,
  RequestState,
  RunningCommand,
  QueuedMessage,
  ThreadEffective,
  ThreadHold,
  ThreadSurface,
  TurnId,
  TurnOrigin,
  WorktreeRef,
} from "../protocol/generated/types.js";
import { hirdOwnedRequest, type ExternalControl, type MeshInputMessage, type NativeDeleteMember, type NativeId, type RaisedRequest, type TurnOverrides } from "../providers/types.js";
import { Journal, type JournalOptions } from "./journal.js";
import type { Projection } from "./items.js";
import { sha256Hex } from "../util/fsx.js";
import { Persistence } from "../util/persist.js";
import { natural, recoveryJson, RecoveryError, recoveryObject } from "../util/recovery.js";
import { PendingLedger } from "./pending-ledger.js";

/** The immutable binding plus what HIRD itself knows about a thread (`thread.json`). */
export interface ThreadRecord {
  id: string;
  instance: string;
  /** The instance's store identity when the binding was made. */
  storeKey: string | null;
  kind: string;
  native: NativeId;
  cwd: string;
  createdAt: string;
  updatedAt: string;
  originKind: OriginKind;
  /** An event was journaled before the provider reported this thread's metadata. */
  metadataPending?: boolean;
  forkedFrom?: string | null;
  /** Explicit ordinary relations only; not mesh ancestry. */
  related?: string[];
  /** A promoted BTW has one pending context handoff into its first normal user turn. */
  btwContextPending?: boolean;
  /** Durable canonical edge, also used to recover a partially published reverse relation. */
  btwOrigin?: string;
  /**
   * A handoff fork's transcript file (in `~/.hird/handoffs/`), pinned to this thread: kept
   * for its whole life, removed with it.
   */
  handoffTranscript?: string | null;
  title?: string | null;
  titleOverride?: string | null;
  /** HIRD sidebar title from the first user prompt. Native metadata can still refresh title. */
  generatedTitle?: string;
  /** The user's persistent orchestration mode selection. */
  selectedMode?: string;
  /** For collaboration-based native planning: choice for subsequent turns. */
  planningEnabled?: boolean;
  /** A previously authorized permission mode, recorded before entering Plan. */
  planningResumeMode?: string;
  /** Queue entries created before the selection inherit it when dispatched. */
  modeSelectionId?: string;
  preview?: string | null;
  model?: string | null;
  archived?: boolean;
  project?: ProjectRef | null;
  worktree?: WorktreeRef | null;
  branch?: string | null;
  /** Other instances that see the same conversation (same kind and store). */
  alsoVisibleTo?: string[];
  /** The chat's agents policy (`ask` when absent). */
  agents?: AgentsPolicy;
  /** A newer explicit choice supersedes a recovered mesh permission grant. */
  agentsUpdatedAt?: number;
  /** Where the working directory sits in a repository (null: not in one). */
  repo?: RepoLocation | null;
  /** Whether `repo` has been looked up. */
  repoResolved?: boolean;
  /** Immutable generated document/image references, projected in ancestor windows. */
  artifacts?: GeneratedArtifact[];
  /** The agent's gist of its latest turn (updates-gist); cleared when a turn starts. */
  gist?: ThreadGist;
  /** The agent that started this thread (set by the mesh). */
  spawnedBy?: string | null;
  /** Target-local pressure incident for which hirdd started this coordinator. */
  resourceIncident?: string;
  /** The schedule that started this thread, or that continues it (P627). */
  schedule?: string;
  /** The thread's main view: `dashboard` for a dashboard thread (docs/19-dashboards.md). */
  surface?: ThreadSurface;
  /** Existing children linked by a fork. Their original ownership stays with their parent. */
  linkedChildren?: string[];
  /**
   * One of the harness's own sub-agents (D151): the native id of its parent conversation on
   * the same instance, and what the harness last said of it. Never a mesh relation.
   */
  nativeParent?: NativeId | null;
  /** Historical HIRD parent ID for display, scoped by this child’s native parent, instance and store. */
  nativeParentThreadId?: string;
  subagent?: HarnessSubagent | null;
  /**
   * The key of the thread's attachment folder, fixed for its whole life. A thread started
   * with `thread/start` links its first message's attachments before its id exists, so its
   * folder is keyed by that operation; every other thread's by its id.
   */
  uploadsKey?: string | null;
  /** Archived from HIRD (the user touched it: never cut by the discovery caps). */
  userArchived?: boolean;
  /** Archive was observed natively, but a late blocker kept the thread visible in HIRD. */
  protectedArchive?: boolean;
  /** Preserve the journal when native removal was observed but HIRD did not commit Delete. */
  nativeDeleteInterrupted?: "removed" | "unverified" | "reported";
  /** Durable pre-dispatch evidence for the standalone singleton RPC. */
  standaloneDeleteIntent?: {
    opId: string;
    instance: string;
    storeKey: string;
    threadCreatedAt: string;
    observation: NativeDeleteMember;
  };
  /** Outside the discovery caps at the last scan: not listed unless something keeps it. */
  capped?: boolean;
  /** Brought in by a lookup by id or an older-threads page; dropped again at a scan once nothing keeps it. */
  broughtIn?: boolean;
  /** Stopped and held (docs/10-agent-mesh.md#stopping-workers). */
  hold?: ThreadHold | null;
  /**
   * Taken over from another program (D140): while every holder the harness reports is one of
   * `holderIds`, that evidence does not make the thread read-only. Cleared when a different
   * holder appears or the harness reports nobody else.
   */
  takenOver?: TakenOver | null;
  /**
   * Fast mode (D125): the setting the last turn started with, and the next turns' unless a
   * `turn/start` changes it. Only ever true while the model has `fastMode`.
   */
  fast?: boolean;
  ultrafast?: boolean;
  /**
   * Where the user moved the thread in HIRD (`thread/move`, D144): its project and, when the
   * project is in git, the checkout. Apart from `cwd`; absent: the folder rule decides.
   */
  placement?: PlacementRecord | null;
  /**
   * A `thread/move` changed the working directory (`threadMoveWorkingDirectory`): every turn
   * from then on hands the harness `cwd` explicitly.
   */
  cwdMoved?: boolean;
  /**
   * The working directory changed since the last turn started: the next turn's input begins
   * with a short fixed note saying so (`from` is where the agent last worked).
   */
  cwdNote?: { from: string; to: string } | null;
}

/** A thread's placement as `thread.json` keeps it. */
export interface PlacementRecord {
  projectId: string;
  /** The checkout's root, when the project is in git. */
  worktree?: string | null;
  /** A linked worktree's name (absent for the main checkout, which is named by its branch). */
  worktreeName?: string | null;
  /** The checkout's branch when the move was made (for the main checkout's label until git status is known). */
  branch?: string | null;
}

/** A takeover (D140), kept with the thread record so it survives a hirdd restart. */
export interface TakenOver {
  /** Where it was taken from ("another Claude Code session"). */
  from: string;
  /** The holders it was taken from (`ExternalControl.holderIds`); empty: not named. */
  holderIds: string[];
  at: string;
}

/** A user message waiting for the running turn to end (`queue.json`). */
export interface QueuedEntry extends QueuedMessage {
  modeSelectionId?: string;
  driver: Driver | null;
  /** The `turn/start` that queued it: stamped on the user message when it is delivered (D165). */
  opId?: string;
  /** Set (durably) just before it is handed to the harness. */
  dispatching?: boolean;
}

/** What must survive a restart to reconcile a turn that was running (`runtime.json`). */
export interface RuntimeFile {
  activeTurn: TurnId | null;
  driver: Driver | null;
  turnOrigin: TurnOrigin | null;
  lastStatus: string | null;
  /** Last known context-window and token usage. */
  context?: ContextUsage | null;
  tokens?: TokenUsage | null;
  runningCommands?: RunningCommand[];
  commandController?: NativeId;
  commandInventoryPosition?: number;
}

export interface Driver {
  source?: import("../protocol/generated/types.js").MessageSource;
  key: string;
  host: string | null;
}

/** A request's state, kept by hirdd (`requests.json`). Answers to secret questions are never kept. */
export interface RequestRecord {
  requestId: string;
  itemId: string;
  turnId: TurnId;
  requestKind: string;
  /** Enough to rebuild the display item if the request snapshot outlived its journal append. */
  raised?: { request: RaisedRequest; blocking: boolean; at: string };
  state: RequestState;
  /** The durable image uses expired + this marker so legacy readers see a settled request. */
  dismissed?: true;
  /** Orders changes to this request independently of which file admitted them. */
  ledgerRevision?: number;
  secretQuestions: string[];
  /** Only stored when the original tool approval was eligible for P342. */
  approval?: Extract<import("../providers/types.js").RaisedRequest, { requestKind: "approval" }>;
  /** Prepared while pending. The root can apply it once the resolution reached the journal. */
  permissionDecision?: MeshPermissionDecision;
  /** A question owned by hirdd. The body also repairs a crash before the journal append. */
  meshQuestion?: {
    body: QuestionRequest;
    openedAt: string;
    detached?: boolean;
    /** Older daemons recorded the follow-up after already resolving the card. */
    followupOp?: string;
    /** Explicit answer awaiting a tool attachment or admission to the user queue. */
    answerIntent?: {
      opId: string;
      resolution: RequestResolution;
      /** A transport may have sent the original result. Only that call may retrieve it again. */
      liveOffered?: true;
    };
    /** Receipt for checking the original window operation after handoff. */
    answerOp?: string;
  };
  /** A native question that was still pending when hirdd restarted. */
  recoveredQuestion?: {
    detached?: true;
    body?: QuestionRequest;
    /** Retain the responding operation until the durable queue owns delivery. */
    followup?: { opId: string; queued?: true };
  };
  /** Repairs a crash between durable provider admission and transcript publication. */
  openingItem?: Extract<Item, { kind: "request" }>;
  /** An unsettled request was staged or admitted during Delete. An idle
   * startup probe cannot settle it. */
  recoveredPending?: true;
  /** The provider explicitly ended the original request, not just a disconnected lookup. */
  providerRequestGone?: true;
  /** User authorized stopping this turn. The stop is never retried after a crash. */
  dismissStop?: QuestionDismissStop;
  submittedBy?: Driver | null;
  /** Set while hirdd answers it itself (P342): the never-ask mode that made it automatic. */
  automatic?: AutomaticResolution | null;
  resolution?: RequestResolution | null;
}

export interface QuestionDismissStop {
  opId: string;
  turnId: TurnId;
  resolution: RequestResolution;
}

export interface MeshPermissionDecision {
  root: string;
  seq: number;
  actedAt: number;
  resolution: RequestResolution;
}

const requestStateOrder: Record<RequestState, number> = { pending: 0, submitted: 1, unknown: 2, expired: 3, resolved: 4, dismissed: 5 };

function mergeRequestRecords(previous: RequestRecord, incoming: RequestRecord): RequestRecord {
  if (previous.state === "dismissed" || previous.dismissed) return previous;
  if (incoming.state === "dismissed" || incoming.dismissed) return incoming;
  if (previous.state === "resolved" && incoming.state !== "resolved") return previous;
  if (incoming.state === "resolved" && previous.state !== "resolved") return incoming;
  const previousOrder = requestStateOrder[previous.state];
  const incomingOrder = requestStateOrder[incoming.state];
  const previousSettled = previousOrder >= requestStateOrder.expired;
  const incomingSettled = incomingOrder >= requestStateOrder.expired;
  if (previousSettled !== incomingSettled) return previousSettled ? previous : incoming;
  // A refused automatic approval can legitimately go from submitted back to
  // pending. Revisions distinguish that write from an old pending snapshot.
  const previousRevision = previous.ledgerRevision ?? 0;
  const incomingRevision = incoming.ledgerRevision ?? 0;
  if (previousRevision !== incomingRevision) return previousRevision > incomingRevision ? previous : incoming;
  // Older builds recorded no revision. Keep the strongest state they recorded.
  return previousOrder > incomingOrder ? previous : incoming;
}

function requestDiskImage(record: RequestRecord): RequestRecord {
  return record.state === "dismissed" ? { ...record, state: "expired", dismissed: true } : record;
}

function retainPendingRequest(record: RequestRecord): RequestRecord {
  if (record.state === "pending" && !record.meshQuestion && !hirdOwnedRequest(record.requestKind)) {
    record.recoveredPending = true;
  }
  return record;
}

/** Something that can start work in a thread: the dispatcher's unit. */
export interface Work {
  origin: TurnOrigin;
  parts: InputPart[];
  overrides: TurnOverrides;
  driver: Driver | null;
  beforeStart?: () => void | Promise<void>;
  beforeHandoff?: () => void;
  onStarted?: (turnId: TurnId) => void | Promise<void>;
  onFailed?: (error: Error) => void | Promise<void>;
  /** Mesh (WP7): items journaled at the turn's start instead of a user message (`meshReceived`). */
  journalItems?: Item[];
  /** Mesh (WP7): the agent messages the turn carries, sender and body apart. */
  mesh?: MeshInputMessage[];
  /** The client's operation that sent it, stamped on the user message (D165). */
  opId?: string;
  /** Notices journaled at the turn's start, before the user message (a schedule's divider, P627). */
  leadingItems?: Item[];
  /**
   * Text the provider is handed after the input's own text, never journaled as the input (a
   * forge schedule's framed forge data, P627): not the user's words, so not in their message.
   */
  providerText?: string;
  /**
   * A `!command` from the thread's composer (P344): run through the provider's
   * `shellCommand`, never `startTurn`. Only `turn/shellCommand` sets it (origin `user`).
   */
  shellCommand?: string;
  resolve: (turnId: TurnId) => void;
  reject: (error: Error) => void;
}

export interface OutputTrack {
  file: string;
  version: string;
  bytes: number;
  sealedBytes: number;
  headBytes: number;
  truncated: boolean;
  failure?: { error: unknown };
}

export function threadDirName(id: string): string {
  return sha256Hex(id).slice(0, 32);
}

export class ThreadRuntime {
  private readonly requestLedger: PendingLedger<RequestRecord>;
  readonly plans: PlanLedger;
  private lastRecordWrite?: { body: string; barrier: Promise<void> };
  private publishedRecord: ThreadRecord;
  holdEdits = 0;
  opening = false;

  get committedRecord(): Readonly<ThreadRecord> { return this.publishedRecord; }

  /** Block autonomous input throughout a change to the durable hold. */
  get dispatchHeld(): boolean {
    return this.holdEdits > 0 || !!(this.record.hold || this.publishedRecord.hold);
  }
  private requestLedgerRevision = 0;
  private readonly queueLedger: PendingLedger<QueuedEntry>;

  get requestLedgerUnknown(): boolean { return this.requestLedger.isUnknown; }
  get queueLedgerUnknown(): boolean { return this.queueLedger.isUnknown; }

  journal: Journal | null = null;
  projection: Projection | null = null;
  projectionLoading: Promise<Projection> | null = null;
  activeTurn: TurnId | null = null;
  runningCommands: RunningCommand[] = [];
  recoveringCommands = false;
  legacyCommandInventory = false;
  commandInventoryPosition?: number;
  /** A harness subagent's commands can run in its parent's harness process. */
  commandController: NativeId | undefined;
  turnOrigin: TurnOrigin | null = null;
  driver: Driver | null = null;
  external: ExternalControl = { external: false };
  lastStatus: string | null = null;
  requests = new Map<string, RequestRecord>();

  queue: Work[] = [];
  dispatching = false;
  /** Owns the thread from the manual compaction request through native completion. */
  compactDriver: Driver | null = null;
  /** Set while hirdd waits for the harness to start a turn it asked for. */
  expectTurn: { origin: TurnOrigin; parts: InputPart[]; driver: Driver | null; items?: Item[]; opId?: string; leading?: Item[] } | null = null;
  pendingDeltas = new Map<string, { itemId: string; field: "text" | "reasoning" | "output"; delta: string; inputBytes: number }>();
  pendingDeltaBytes = 0;
  flushTimer: NodeJS.Timeout | null = null;
  deltaWaiting?: Promise<void>;
  deltaWriteFailure?: { error: unknown };
  outputs = new Map<string, OutputTrack>();
  nativeOutputVersions = new Map<string, string>();
  interruptReason: "update" | null = null;
  effective: ThreadEffective | null = null;
  deleted = false;
  /** `meshWait` items in progress: the thread is blocked on other agents. */
  waiting = new Set<string>();
  /** When in-progress items appeared, so their completion carries `startedAt`. */
  itemStarts = new Map<string, string>();
  context: ContextUsage | null = null;
  tokens: TokenUsage | null = null;
  /** Queued user messages, in order (durable: `queue.json`). */
  userQueue: QueuedEntry[] = [];
  /** A dispatch of a queued user message failed: the queue waits for the user. */
  queuePaused = false;
  /** Reserved for a `now` delivery waiting for the running turn to end: nothing else dispatches. */
  claimed = false;

  constructor(
    public record: ThreadRecord,
    readonly dir: string,
    private readonly persistence = new Persistence(() => {}),
  ) {
    this.plans = new PlanLedger(this.dir, this.persistence);
    this.publishedRecord = structuredClone(record);
    this.requestLedger = new PendingLedger(path.join(dir, "requests.json"), (entry): entry is RequestRecord => {
      const request = entry as RequestRecord | null;
      return !!request && typeof request.requestId === "string" && typeof request.state === "string" &&
        Object.hasOwn(requestStateOrder, request.state) &&
        (request.dismissed === undefined || (request.dismissed === true && request.state === "expired")) &&
        (request.ledgerRevision === undefined || (Number.isSafeInteger(request.ledgerRevision) && request.ledgerRevision > 0)) &&
         typeof request.itemId === "string" && typeof request.turnId === "string" && Array.isArray(request.secretQuestions)
         && (request.dismissStop === undefined || (recoveryObject(request.dismissStop)
           && (request.requestKind === "question" || request.requestKind === "form")
           && typeof request.dismissStop.opId === "string" && !!request.dismissStop.opId
           && request.dismissStop.turnId === request.turnId && !!request.turnId
           && recoveryObject(request.dismissStop.resolution) && request.dismissStop.resolution.by === "client"
           && request.dismissStop.resolution.answer === undefined))
         && (request.permissionDecision === undefined || (recoveryObject(request.permissionDecision)
           && typeof request.permissionDecision.root === "string" && Number.isSafeInteger(request.permissionDecision.seq)
           && request.permissionDecision.seq >= 1 && Number.isSafeInteger(request.permissionDecision.actedAt)
           && recoveryObject(request.permissionDecision.resolution)
           && request.permissionDecision.resolution.answer?.requestKind === "meshPermission"))
         && (request.raised === undefined || (recoveryObject(request.raised) && recoveryObject(request.raised.request)
           && request.raised.request.requestKind === request.requestKind && typeof request.raised.blocking === "boolean"
           && typeof request.raised.at === "string"));
    }, (entry) => entry.requestId, (entry) => JSON.stringify([entry.requestId, entry.turnId, entry.itemId]),
     mergeRequestRecords, path.join(dir, "journal"), () => this.persistence.assertWritable("thread/requests.json"));
    this.queueLedger = new PendingLedger(path.join(dir, "queue.json"), (entry): entry is QueuedEntry => {
      const queued = entry as QueuedEntry | null;
      return !!queued && typeof queued.queueId === "string" && Array.isArray(queued.input);
     }, (entry) => entry.queueId, (entry) => entry.queueId, (previous) => previous, undefined,
     () => this.persistence.assertWritable("thread/queue.json"));
  }

  get id(): string {
    return this.record.id;
  }

  openJournal(opts: JournalOptions, fresh: boolean): Journal {
    // A cleanly sealed journal is opened without its records; they are read on first use.
    if (!this.journal) this.journal = Journal.openDeferred(path.join(this.dir, "journal"), opts, fresh);
    return this.journal;
  }

  async saveRecord(bestEffort = false): Promise<void> {
    if (this.deleted) return;
    const body = JSON.stringify(this.record);
    if (this.lastRecordWrite?.body === body) return this.lastRecordWrite.barrier;
    const snapshot = structuredClone(this.record);
    const barrier = this.persistence.replace(path.join(this.dir, "thread.json"), "thread.json", body, true, bestEffort)
      .then(() => { this.publishedRecord = snapshot; });
    const write = { body, barrier };
    this.lastRecordWrite = write;
    try { await barrier; }
    catch (error) {
      if (this.lastRecordWrite === write) this.lastRecordWrite = undefined;
      throw error;
    }
  }

  async drainRecord(cutoff?: () => void): Promise<void> {
    let pending = this.lastRecordWrite;
    while (pending) {
      await pending.barrier.catch(() => {});
      if (pending === this.lastRecordWrite) break;
      pending = this.lastRecordWrite;
    }
    cutoff?.();
  }

  async saveRuntime(): Promise<void> {
    if (this.deleted) return;
    const r: RuntimeFile = { activeTurn: this.activeTurn, driver: this.driver, turnOrigin: this.turnOrigin, lastStatus: this.lastStatus, context: this.context, tokens: this.tokens, runningCommands: this.legacyCommandInventory ? undefined : this.runningCommands, commandController: this.commandController, commandInventoryPosition: this.commandInventoryPosition };
    await this.persistence.replace(path.join(this.dir, "runtime.json"), "thread/runtime.json", JSON.stringify(r));
  }

  loadRuntime(): RuntimeFile | undefined {
    const file = path.join(this.dir, "runtime.json");
    const runtime = recoveryJson<RuntimeFile>(file);
    if (runtime !== undefined && (!recoveryObject(runtime) || [runtime.activeTurn, runtime.turnOrigin, runtime.lastStatus]
      .some((value) => value !== null && value !== undefined && typeof value !== "string")
      || (runtime.commandInventoryPosition !== undefined && !natural(runtime.commandInventoryPosition))
      || (runtime.commandController !== undefined && typeof runtime.commandController !== "string")
      || (runtime.runningCommands !== undefined && (!Array.isArray(runtime.runningCommands)
        || runtime.runningCommands.some(c => !recoveryObject(c) || typeof c.id !== "string"
          || typeof c.command !== "string" || typeof c.observedAt !== "string" || typeof c.canStop !== "boolean"))))) {
      throw new RecoveryError(file, "invalid thread runtime");
    }
    return runtime;
  }

  async saveRequests(changed: RequestRecord): Promise<void> {
    if (this.deleted) throw new Error("thread was removed");
    changed.ledgerRevision = ++this.requestLedgerRevision;
    this.mergeRequests(await this.requestLedger.recordAsync(requestDiskImage(changed), requestSnapshot(this.requests, changed), this.persistence,
      retainPendingRequest) ?? [], false, changed.requestId);
  }

  get hasSpilledRequests(): boolean { return this.requestLedger.hasSpill; }

  spillRequest(changed: RequestRecord): void {
    this.requestLedger.spill(retainPendingRequest(requestDiskImage(changed)));
  }

  retryRequestLedger(): void {
    this.mergeRequests(this.requestLedger.retryRecovery(), true);
  }

  private mergeRequests(records: RequestRecord[], recovering = false, pendingId?: string): void {
    for (const saved of records) {
      const record = saved.dismissed ? { ...saved, state: "dismissed" as const, dismissed: undefined } : saved;
      this.requestLedgerRevision = Math.max(this.requestLedgerRevision, record.ledgerRevision ?? 0);
      // Keep live objects used by the original request's waiter.
      if (record.requestId === pendingId || this.requests.has(record.requestId)) continue;
      if (recovering && record.state === "pending") {
        if (record.requestKind === "form" || record.meshQuestion) record.recoveredPending = true;
        else if (record.requestKind === "question") record.recoveredQuestion ??= {};
      }
      this.requests.set(record.requestId, record);
    }
  }

  loadRequests(): void {
    this.mergeRequests(this.requestLedger.load(retainPendingRequest), true);
  }

  async saveQueue(prospective: QueuedEntry[], additions?: QueuedEntry[]): Promise<void> {
    if (this.deleted) throw new Error("thread was removed");
    const combined = await this.queueLedger.saveAsync(prospective, additions, this.persistence);
    this.userQueue = combined ?? prospective;
  }

  loadQueue(): void {
    const wasUnknown = this.queueLedger.isUnknown;
    this.userQueue = this.queueLedger.load();
    if (wasUnknown && !this.queueLedger.isUnknown) this.persistence.published(path.join(this.dir, "queue.json"));
  }

  /**
   * Pending requests that hold the thread: everything but a schedule proposal (P627), which
   * nothing waits on — messages, wakes and the user's own sends go ahead while it is open, as
   * with a question (P600). It still needs the user ([`pendingProposalCount`]).
   */
  pendingRequestCount(): number {
    let n = 0;
    for (const r of this.requests.values()) if (r.state === "pending" && r.requestKind !== "scheduleProposal") n++;
    return n;
  }

  /** Open schedule proposals: they count in Needs you and hold nothing. */
  pendingProposalCount(): number {
    let n = 0;
    for (const r of this.requests.values()) if (r.state === "pending" && r.requestKind === "scheduleProposal") n++;
    return n;
  }

  /** The key of the thread's attachment folder. */
  get uploadsKey(): string {
    return this.record.uploadsKey ?? this.record.id;
  }

  /** Held by hirdd and idle: the two conditions for dispatching (docs/10-agent-mesh.md). */
  canDispatch(): boolean {
    // Only positive evidence of another holder blocks dispatch; "uncertain" is free.
    // A held (stopped) thread starts nothing by itself; a claimed one waits for its `now` input.
    return !this.deleted && !this.opening && !this.record.metadataPending && !this.activeTurn && !this.dispatching && !this.external.external && !this.dispatchHeld && !this.claimed;
  }
}

function* requestSnapshot(records: ReadonlyMap<string, RequestRecord>, next: RequestRecord): Generator<string> {
  yield "[";
  let separator = "";
  for (const record of records.values()) {
    if (record.requestId === next.requestId) continue;
    yield separator + JSON.stringify(requestDiskImage(record));
    separator = ",";
  }
  yield separator + JSON.stringify(requestDiskImage(next)) + "]\n";
}
