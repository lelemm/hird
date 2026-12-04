// Per-thread runtime state and its on-disk record.

import { fsyncSync } from "node:fs";
import * as path from "node:path";
import type {
  GeneratedArtifact,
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
  TurnId,
  TurnOrigin,
  WorktreeRef,
} from "../protocol/generated/types.js";
import type { ExternalControl, MeshInputMessage, NativeDeleteMember, NativeId, TurnOverrides } from "../providers/types.js";
import { Journal, type JournalOptions } from "./journal.js";
import type { Projection } from "./items.js";
import { PendingLedger } from "./pending-ledger.js";
import { fsio, readJson, sha256Hex, writeJsonAtomic } from "../util/fsx.js";

/** The immutable binding plus what YAAC itself knows about a thread (`thread.json`). */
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
  /**
   * A handoff fork's transcript file (in `~/.yaac/handoffs/`), pinned to this thread: kept
   * for its whole life, removed with it.
   */
  handoffTranscript?: string | null;
  title?: string | null;
  titleOverride?: string | null;
  /** YAAC sidebar title from the first user prompt. Native metadata can still refresh title. */
  generatedTitle?: string;
  /** The user's persistent orchestration mode selection. */
  selectedMode?: string;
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
  /** Where the working directory sits in a repository (null: not in one). */
  repo?: RepoLocation | null;
  /** Whether `repo` has been looked up. */
  repoResolved?: boolean;
  /** Immutable generated document/image references, projected in ancestor windows. */
  artifacts?: GeneratedArtifact[];
  /** The agent that started this thread (set by the mesh). */
  spawnedBy?: string | null;
  /** Existing children linked by a fork. Their original ownership stays with their parent. */
  linkedChildren?: string[];
  /**
   * One of the harness's own sub-agents (D151): the native id of its parent conversation on
   * the same instance, and what the harness last said of it. Never a mesh relation.
   */
  nativeParent?: NativeId | null;
  /** Historical YAAC parent ID for display, scoped by this child’s native parent, instance and store. */
  nativeParentThreadId?: string;
  subagent?: HarnessSubagent | null;
  /**
   * The key of the thread's attachment folder, fixed for its whole life. A thread started
   * with `thread/start` links its first message's attachments before its id exists, so its
   * folder is keyed by that operation; every other thread's by its id.
   */
  uploadsKey?: string | null;
  /** Archived from YAAC (the user touched it: never cut by the discovery caps). */
  userArchived?: boolean;
  /** Archive was observed natively, but a late blocker kept the thread visible in YAAC. */
  protectedArchive?: boolean;
  /** Preserve the journal when native removal was observed but YAAC did not commit Delete. */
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
   * Where the user moved the thread in YAAC (`thread/move`, D144): its project and, when the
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

/** A takeover (D140), kept with the thread record so it survives a yaacd restart. */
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
}

export interface Driver {
  source?: import("../protocol/generated/types.js").MessageSource;
  key: string;
  host: string | null;
}

/** A request's state, kept by yaacd (`requests.json`). Answers to secret questions are never kept. */
export interface RequestRecord {
  requestId: string;
  itemId: string;
  turnId: TurnId;
  requestKind: string;
  state: RequestState;
  /** Orders changes to this request independently of which file admitted them. */
  ledgerRevision?: number;
  secretQuestions: string[];
  /** Only stored when the original tool approval was eligible for P342. */
  approval?: Extract<import("../providers/types.js").RaisedRequest, { requestKind: "approval" }>;
  /** A question owned by yaacd. The body also repairs a crash before the journal append. */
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
  /** A native question that was still pending when yaacd restarted. */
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
  submittedBy?: Driver | null;
  /** Set while yaacd answers it itself (P342): the never-ask mode that made it automatic. */
  automatic?: AutomaticResolution | null;
  resolution?: RequestResolution | null;
}

const requestStateOrder: Record<RequestState, number> = { pending: 0, submitted: 1, unknown: 2, expired: 3, resolved: 4 };

function mergeRequestRecords(previous: RequestRecord, incoming: RequestRecord): RequestRecord {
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

function retainPendingRequest(record: RequestRecord): RequestRecord {
  if (record.state === "pending" && !record.meshQuestion && record.requestKind !== "meshPermission") {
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
  onFailed?: (error: Error) => void;
  /** Mesh (WP7): items journaled at the turn's start instead of a user message (`meshReceived`). */
  journalItems?: Item[];
  /** Mesh (WP7): the agent messages the turn carries, sender and body apart. */
  mesh?: MeshInputMessage[];
  /** The client's operation that sent it, stamped on the user message (D165). */
  opId?: string;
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
  bytes: number;
  headBytes: number;
  truncated: boolean;
}

export function threadDirName(id: string): string {
  return sha256Hex(id).slice(0, 32);
}

export class ThreadRuntime {
  private readonly requestLedger: PendingLedger<RequestRecord>;
  private requestLedgerRevision = 0;
  private readonly queueLedger: PendingLedger<QueuedEntry>;

  get requestLedgerUnknown(): boolean { return this.requestLedger.isUnknown; }
  get queueLedgerUnknown(): boolean { return this.queueLedger.isUnknown; }

  journal: Journal | null = null;
  projection: Projection | null = null;
  projectionLoading: Promise<Projection> | null = null;
  activeTurn: TurnId | null = null;
  runningCommands: RunningCommand[] = [];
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
  /** Set while yaacd waits for the harness to start a turn it asked for. */
  expectTurn: { origin: TurnOrigin; parts: InputPart[]; driver: Driver | null; items?: Item[]; opId?: string } | null = null;
  pendingDeltas = new Map<string, { itemId: string; field: "text" | "reasoning" | "output"; delta: string }>();
  pendingDeltaBytes = 0;
  flushTimer: NodeJS.Timeout | null = null;
  outputs = new Map<string, OutputTrack>();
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
  ) {
    this.requestLedger = new PendingLedger(path.join(dir, "requests.json"), (entry): entry is RequestRecord => {
      const request = entry as RequestRecord | null;
      return !!request && typeof request.requestId === "string" && typeof request.state === "string" &&
        Object.hasOwn(requestStateOrder, request.state) &&
        (request.ledgerRevision === undefined || (Number.isSafeInteger(request.ledgerRevision) && request.ledgerRevision > 0)) &&
        typeof request.itemId === "string" && typeof request.turnId === "string" && Array.isArray(request.secretQuestions);
    }, (entry) => entry.requestId, (entry) => JSON.stringify([entry.requestId, entry.turnId, entry.itemId]),
    mergeRequestRecords, path.join(dir, "journal"));
    this.queueLedger = new PendingLedger(path.join(dir, "queue.json"), (entry): entry is QueuedEntry => {
      const queued = entry as QueuedEntry | null;
      return !!queued && typeof queued.queueId === "string" && Array.isArray(queued.input);
    }, (entry) => entry.queueId, (entry) => entry.queueId, (previous) => previous);
  }

  get id(): string {
    return this.record.id;
  }

  openJournal(opts: JournalOptions, fresh: boolean): Journal {
    if (!this.journal) this.journal = Journal.open(path.join(this.dir, "journal"), opts, fresh);
    return this.journal;
  }

  saveRecord(durable = false): void {
    if (this.deleted) return;
    writeJsonAtomic(path.join(this.dir, "thread.json"), this.record);
    if (durable && process.platform !== "win32") {
      const dir = fsio.openSync(this.dir, "r");
      try { fsyncSync(dir); } finally { fsio.closeSync(dir); }
    }
  }

  saveRuntime(): void {
    if (this.deleted) return;
    const r: RuntimeFile = { activeTurn: this.activeTurn, driver: this.driver, turnOrigin: this.turnOrigin, lastStatus: this.lastStatus, context: this.context, tokens: this.tokens };
    writeJsonAtomic(path.join(this.dir, "runtime.json"), r);
  }

  loadRuntime(): RuntimeFile | undefined {
    try {
      return readJson<RuntimeFile>(path.join(this.dir, "runtime.json"));
    } catch {
      return undefined;
    }
  }

  saveRequests(changed: RequestRecord): void {
    if (this.deleted) return;
    changed.ledgerRevision = ++this.requestLedgerRevision;
    this.mergeRequests(this.requestLedger.record(changed, retainPendingRequest) ?? []);
  }

  get hasSpilledRequests(): boolean { return this.requestLedger.hasSpill; }

  spillRequest(changed: RequestRecord): void {
    this.requestLedger.spill(retainPendingRequest(changed));
  }

  retryRequestLedger(): void {
    this.mergeRequests(this.requestLedger.retryRecovery(), true);
  }

  private mergeRequests(records: RequestRecord[], recovering = false): void {
    for (const record of records) {
      this.requestLedgerRevision = Math.max(this.requestLedgerRevision, record.ledgerRevision ?? 0);
      // Keep live objects used by the original request's waiter.
      if (this.requests.has(record.requestId)) continue;
      if (recovering && record.state === "pending" && record.requestKind === "question") {
        if (record.meshQuestion) record.recoveredPending = true;
        else record.recoveredQuestion ??= {};
      }
      this.requests.set(record.requestId, record);
    }
  }

  loadRequests(): void {
    this.mergeRequests(this.requestLedger.load(retainPendingRequest), true);
  }

  saveQueue(prospective = this.userQueue, changes = prospective): void {
    if (this.deleted) return;
    const combined = this.queueLedger.save(prospective, changes);
    this.userQueue = combined ?? prospective;
  }

  loadQueue(): void {
    this.userQueue = this.queueLedger.load();
  }

  pendingRequestCount(): number {
    let n = 0;
    for (const r of this.requests.values()) if (r.state === "pending") n++;
    return n;
  }

  /** The key of the thread's attachment folder. */
  get uploadsKey(): string {
    return this.record.uploadsKey ?? this.record.id;
  }

  /** Held by yaacd and idle: the two conditions for dispatching (docs/10-agent-mesh.md). */
  canDispatch(): boolean {
    // Only positive evidence of another holder blocks dispatch; "uncertain" is free.
    // A held (stopped) thread starts nothing by itself; a claimed one waits for its `now` input.
    return !this.deleted && !this.record.metadataPending && !this.activeTurn && !this.dispatching && !this.external.external && !this.record.hold && !this.claimed;
  }
}
