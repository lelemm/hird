// The mesh's durable state on the target (docs/10-agent-mesh.md#durability-hop-by-hop).
//
//   <home>/mesh/messages.jsonl   every message this target holds — mailbox and outbox — as an
//                                append-only log of records and their changes, fsynced before
//                                any hop is acknowledged. Kept apart from the UI journal, so
//                                trimming a journal never erases what agents said.
//   <home>/mesh/state.json       relationships, roots and budgets, tickets, sequence numbers,
//                                the last roster. Written atomically.
//
// Deduplication by message id happens in the same synchronous step that stores a message:
// `put` refuses an id it already has, and hirdd is single-threaded, so there is no window
// between the check and the write.

import * as fs from "node:fs";
import * as path from "node:path";
import type { Address, MeshBudget, MeshLimits, MeshMessage, MeshPeer, Receipt, RosterEntry, SpawnedThread, ThreadState, TurnId, DashboardProject } from "../protocol/generated/types.js";
import { recordBytes, recordTime } from "../util/load.js";
import { natural, recoverFileLines, recoveryJson, RecoveryError, recoveryObject } from "../util/recovery.js";
import { ensureDir, fsyncMeasuredSync, syncDirectory, writeAtomic, writeCompleteSync } from "../util/fsx.js";
import { Persistence } from "../util/persist.js";

// Stable IDs also let the legacy dispatcher deduplicate a recovered passive report.
export const TURN_REPORT = "m_turn_report_";
/** A turn report that wakes its parent: the worker's harness started that turn on its own (worker-self-turn-wake). */
export const TURN_REPORT_WAKE = TURN_REPORT + "wake_";
export const SPAWN_RESULT = "m_spawn_result_";

/** A message's life on this target. */
export interface MessageRecord {
  message: MeshMessage;
  /** The recipient is a thread on this target: the message is in its mailbox. */
  inbox: boolean;
  /** The sender is a thread on this target (its `meshSent` item lives here). */
  outbox: boolean;
  /** Mailbox: pending → (dispatching →) consumed; or offered (handed to a `wait`) → consumed. */
  inState?: "pending" | "dispatching" | "offered" | "consumed" | "outcomeUnknown" | "failed";
  /** Outbox, other target: relayPending → relayed → done (a final receipt came back). */
  outState?: "local" | "relayPending" | "relayed" | "done";
  /** The sender's receipt, as far as this target knows. */
  receipt?: Receipt;
  /** The recipient owes its final harness receipt to the hub. */
  receiptPending?: boolean;
  /** The local recipient thread id. */
  recipient?: string;
  /** The local sender thread id. */
  sender?: string;
  /** The sender's turn when it sent the message. */
  sentTurn?: TurnId;
  /** Passive completion notice if a stored first-task result fails at the harness boundary. */
  fallbackNotice?: string;
  /** A daemon notice has been projected into the recipient's transcript. */
  noticeJournaled?: boolean;
  /** The cursor of the `wait` it was offered to. */
  offered?: string;
  /** The turn that consumed it. */
  turnId?: TurnId;
  /** When it was stored here (ms). */
  storedAt: number;
  /** The sender has been told it is overdue. */
  noticed?: boolean;
  /** Failed dispatch attempts (a refusal by the harness, not an uncertain outcome). */
  dispatchErrors?: number;
  /** A `now` message whose immediate delivery was decided (done, or degraded to queue). */
  nowHandled?: boolean;
}

/** What the mesh knows about one local thread. */
export interface ThreadMesh {
  spawnedBy?: Address | null;
  /** The orchestration root it was spawned under (its own address when a person started it). */
  spawnRoot?: Address | null;
  /**
   * The project of that root, fixed when the worker was spawned (stamped by the spawning
   * `hirdd`): dashboards count a worker as of this project, not of where it runs.
   */
  rootProject?: DashboardProject | null;
  depth: number;
  children: Address[];
  peers: Address[];
  /** Its first turn: the one whose answer returns to the parent once. */
  spawnTurn?: TurnId | null;
  detached?: boolean;
  resultSent?: boolean;
  /** The latest turn whose opening input came from this worker's parent. */
  parentTurn?: { id: TurnId; reportReminder: boolean } | null;
  /** The root of the turn now running (or last run). */
  currentRoot?: Address | null;
  notify: Array<{ to: Address; turnId: TurnId }>;
  /** Given the one-time HIRD introduction. */
  introduced?: boolean;
  /** `meshSpawn` items, by the turn that spawned. */
  spawnItems?: Record<string, { itemId: string; threads: SpawnedThread[] }>;
  /** Every thread above this one, nearest first (its parent, the parent's parent, …). */
  ancestors?: Address[];
}

/** An orchestration root owned by this target. */
export interface RootState {
  allowance: MeshBudget;
  agentTurns: number;
  threadsSpawned: number;
  /** Spending reported by other targets (cumulative, the highest seen per source). */
  remote: Record<string, { agentTurns: number; threadsSpawned: number }>;
  lastHumanAt: number;
  granted: boolean;
  /** The user allowed cloning the project onto other machines for this orchestration
   * (cross-machine-projects). */
  cloneGranted?: boolean;
  denied?: boolean;
  pendingRequest?: string | null;
  /** Last journal-backed permission decision applied to this root. */
  permissionSeq?: number;
  /** A budget notice is showing (until Continue). */
  exhaustedNoticed?: boolean;
}

/** A root that lives on another target: what this target spent against it. */
export interface RemoteRootState {
  agentTurns: number;
  threadsSpawned: number;
  /** Its target said it has run out. */
  paused: boolean;
  reportedAt?: number;
}

export interface Ticket {
  instance: string;
  native: string | null;
  createdAt: string;
}

export interface MeshPolicyState {
  /** `allow` (the per-chat toggle decides), `askFirst`, or `alwaysAsk`: only ever stricter than the chat's toggle. */
  mode: "allow" | "askFirst" | "alwaysAsk" | string;
  /** Whether agents on other targets may start or message threads here. */
  acceptFromOtherTargets: boolean;
  budget: MeshBudget;
  limits: MeshLimits;
}

export interface StateFile {
  self: { id: string; name: string } | null;
  roster: RosterEntry[];
  rosterAt?: string | null;
  policy: MeshPolicyState;
  threads: Record<string, ThreadMesh>;
  roots: Record<string, RootState>;
  remoteRoots: Record<string, RemoteRootState>;
  tickets: Record<string, Ticket>;
  /** Last sequence number per sender→recipient pair. */
  seqs: Record<string, number>;
  /** Labels of threads on other targets, as last seen. */
  labels: Record<string, MeshPeer & { state?: ThreadState | null; seenAt?: string }>;
  /** The old 12-hour default time limit has been made no time limit (P351), once. */
  noTimeLimitDefault?: boolean;
}

/** `wallClockSecs` meaning "no time limit" (P351); MeshBudget::NO_TIME_LIMIT in hird-protocol. */
export const NO_TIME_LIMIT = 4294967295;
/** The time limit every budget had by default before P351. */
const OLD_DEFAULT_WALL_CLOCK = 12 * 3600;

export const DEFAULT_POLICY: MeshPolicyState = {
  mode: "allow",
  acceptFromOtherTargets: true,
  // Keep the legacy threadsSpawned allowance on the wire. It does not gate spawning.
  // No time limit by default (P351): NO_TIME_LIMIT, the largest value every build reads.
  budget: { agentTurns: 100, threadsSpawned: 20, wallClockSecs: NO_TIME_LIMIT },
  // Keep workersPerThread and runningThreads in persisted and wire policy for older builds.
  limits: { workersPerThread: 8, spawnDepth: 3, runningThreads: 6, pairMessages: 30, pairWindowSecs: 600, undeliveredNoticeSecs: 900 },
};

type LogLine = { op: "put"; rec: MessageRecord } | { op: "upd"; id: string; patch: Partial<MessageRecord> };

/** Read the authoritative format-1 prefix without changing the originals during migration. */
export function readFormatOne(home: string, truncateTail = false) {
  const stateFile = path.join(home, "mesh", "state.json");
  const logFile = path.join(home, "mesh", "messages.jsonl");
  const loaded = readLegacyState(stateFile);
  const state: StateFile = {
    self: loaded.self ?? null,
    roster: loaded.roster ?? [],
    rosterAt: loaded.rosterAt ?? null,
    policy: {
      mode: typeof loaded.policy?.mode === "string" ? loaded.policy.mode : DEFAULT_POLICY.mode,
      acceptFromOtherTargets: typeof loaded.policy?.acceptFromOtherTargets === "boolean" ? loaded.policy.acceptFromOtherTargets : DEFAULT_POLICY.acceptFromOtherTargets,
      budget: { ...DEFAULT_POLICY.budget, ...(loaded.policy?.budget ?? {}) },
      limits: { ...DEFAULT_POLICY.limits, ...(loaded.policy?.limits ?? {}) },
    },
    threads: loaded.threads ?? {},
    roots: loaded.roots ?? {},
    remoteRoots: loaded.remoteRoots ?? {},
    tickets: loaded.tickets ?? {},
    seqs: loaded.seqs ?? {},
    labels: loaded.labels ?? {},
    noTimeLimitDefault: true,
  };
  // P351, once per state file: the old 12-hour default becomes no time limit, for the
  // target's default budget and for every root that took it from there (before P351 a
  // 12-hour limit cannot be told apart from the default). A 12-hour limit chosen later stays.
  if (!loaded.noTimeLimitDefault) {
    if (state.policy.budget.wallClockSecs === OLD_DEFAULT_WALL_CLOCK) state.policy.budget.wallClockSecs = NO_TIME_LIMIT;
    for (const rs of Object.values(state.roots)) {
      if (rs?.allowance?.wallClockSecs === OLD_DEFAULT_WALL_CLOCK) rs.allowance.wallClockSecs = NO_TIME_LIMIT;
    }
  }
  const records = new Map<string, MessageRecord>();
  let lines = 0;
  const existing = recoverFileLines(logFile, (line) => {
    if (!recoveryObject(line)) throw new Error("expected a mesh log record");
    if (line.op === "put") {
      if (!recoveryObject(line.rec)) throw new Error("missing message record");
      const rec = line.rec as unknown as MessageRecord;
      const message = recoverMessage(rec.message);
      if (records.has(message.id)) throw new Error("duplicate mesh message put");
      advancePair(state, message);
      records.set(message.id, rec);
    } else if (line.op === "upd") {
      if (typeof line.id !== "string" || !recoveryObject(line.patch)) throw new Error("invalid message update");
      const record = records.get(line.id);
      if (!record) throw new Error("message update has no original put");
      if (line.patch.message !== undefined) {
        const message = recoverMessage(line.patch.message);
        if (message.id !== line.id || message.seq !== record.message.seq) throw new Error("message update changes its ID or sequence");
        advancePair(state, message);
      }
      Object.assign(record, line.patch);
    } else {
      throw new Error("unknown mesh log record");
    }
    lines++;
  }, undefined, truncateTail);
  return { state, records, lines, existing };
}

function readLegacyState(stateFile: string): Partial<StateFile> {
  const state = recoveryJson<Partial<StateFile>>(stateFile);
  if (state === undefined) return {};
  if (!recoveryObject(state)) throw new RecoveryError(stateFile, "expected a state object");
  for (const key of ["threads", "roots", "remoteRoots", "tickets", "seqs", "labels", "policy"] as const) {
    if (state[key] !== undefined && !recoveryObject(state[key])) {
      throw new RecoveryError(stateFile, `invalid ${key} table`);
    }
  }
  if (state.roster !== undefined && !Array.isArray(state.roster)) {
    throw new RecoveryError(stateFile, "invalid roster");
  }
  if (Object.values(state.seqs ?? {}).some((seq) => !natural(seq))) {
    throw new RecoveryError(stateFile, "invalid pair sequence");
  }
  return state;
}

function recoverMessage(value: unknown): MeshMessage {
  if (!recoveryObject(value) || typeof value.id !== "string" || typeof value.from !== "string"
    || typeof value.to !== "string" || !natural(value.seq) || typeof value.text !== "string") {
    throw new Error("invalid mesh message");
  }
  return value as unknown as MeshMessage;
}

function advancePair(state: StateFile, { from, to, seq }: MeshMessage): void {
  const key = `${from}\u0000${to}`;
  state.seqs[key] = Math.max(state.seqs[key] ?? 0, seq);
}

export class MeshStore {
  readonly dir: string;
  state: StateFile;
  private readonly records = new Map<string, MessageRecord>();
  private readonly sent = new Map<string, MessageRecord[]>();
  private readonly logFile: string;
  private readonly stateFile: string;
  private fd: number;
  private lines = 0;
  private writeFailure: Error | undefined;
  private closed = false;

  constructor(home: string, private readonly persistence = new Persistence(() => {})) {
    this.dir = path.join(home, "mesh");
    ensureDir(this.dir);
    try {
      fs.chmodSync(this.dir, 0o700);
    } catch {
      /* best effort */
    }
    this.stateFile = path.join(this.dir, "state.json");
    this.logFile = path.join(this.dir, "messages.jsonl");
    const { state, records, lines, existing } = readFormatOne(home, true);
    this.state = state;
    for (const record of records.values()) this.remember(record);
    this.lines = lines;
    if (this.lines > 2 * this.records.size + 1000) this.compact();
    const append = fs.constants.O_WRONLY | fs.constants.O_APPEND;
    this.fd = fs.openSync(this.logFile, existing ? append : append | fs.constants.O_CREAT | fs.constants.O_EXCL, 0o600);
    try {
      // A prior process could have left a complete record in the page cache, or created
      // the name without syncing its parent. Duplicate puts must be durable as well.
      fsyncMeasuredSync(this.fd, "mesh/messages.jsonl");
      syncDirectory(this.dir);
      syncDirectory(home);
    } catch (error) {
      this.close();
      throw error;
    }
  }

  private remember(rec: MessageRecord): void {
    advancePair(this.state, rec.message);
    this.records.set(rec.message.id, rec);
    if (rec.outbox && rec.sender && rec.sentTurn !== undefined) {
      const earlier = this.sent.get(rec.sender);
      if (earlier) earlier.push(rec);
      else this.sent.set(rec.sender, [rec]);
    }
  }

  private append(line: LogLine): void {
    this.requireWritable();
    const started = performance.now();
    const data = `${JSON.stringify(line)}\n`;
    try {
      writeCompleteSync(this.fd, data, this.logFile);
      fsyncMeasuredSync(this.fd, "mesh/messages.jsonl");
    } catch (error) {
      this.writeFailure = error as Error;
      throw error;
    }
    recordBytes(`mesh ${line.op}`, Buffer.byteLength(data));
    recordTime(`mesh ${line.op}`, started);
    this.lines++;
  }

  /** Rewrites the log with one line per record, before opening the writer. */
  private compact(): void {
    function* puts(records: Iterable<MessageRecord>): Generator<string> {
      for (const rec of records) yield `${JSON.stringify({ op: "put", rec } satisfies LogLine)}\n`;
    }
    writeAtomic(this.logFile, puts(this.records.values()));
    this.lines = this.records.size;
  }

  private requireWritable(): void {
    if (this.writeFailure) throw this.writeFailure;
    if (this.closed) throw new Error("mesh store is closed");
  }

  get writable(): boolean {
    return !this.closed && !this.writeFailure;
  }

  get(id: string): MessageRecord | undefined {
    return this.records.get(id);
  }

  /** Stores a new message durably. Returns false (and changes nothing) when the id is known. */
  put(rec: MessageRecord): boolean {
    this.requireWritable();
    if (this.records.has(rec.message.id)) return false;
    this.append({ op: "put", rec });
    this.remember(rec);
    return true;
  }

  update(id: string, patch: Partial<MessageRecord>): MessageRecord | undefined {
    const r = this.records.get(id);
    if (!r) return undefined;
    this.append({ op: "upd", id, patch });
    if (patch.message) advancePair(this.state, patch.message);
    Object.assign(r, patch);
    return r;
  }

  get size(): number {
    return this.records.size;
  }

  all(): MessageRecord[] {
    return [...this.records.values()];
  }

  sentBy(threadId: string): readonly MessageRecord[] {
    return this.sent.get(threadId) ?? [];
  }

  /** A thread's mailbox entries in a given state, in arrival order. */
  inbox(threadId: string, states: Array<NonNullable<MessageRecord["inState"]>>): MessageRecord[] {
    const out: MessageRecord[] = [];
    for (const r of this.records.values()) if (r.inbox && r.recipient === threadId && r.inState && states.includes(r.inState)) out.push(r);
    // Arrival order, and within a sender-recipient pair, sequence order.
    out.sort((a, b) => (a.message.from === b.message.from ? a.message.seq - b.message.seq : a.storedAt - b.storedAt));
    return out;
  }

  save(state = this.state): void {
    this.requireWritable();
    try {
      this.persistence.replaceSync(this.stateFile, "mesh/state.json", JSON.stringify(state));
    } catch (error) {
      this.writeFailure = error as Error;
      throw error;
    }
  }

  /** Publish recovered pair sequences before allowing a return to a pre-log-recovery build. */
  saveForDowngrade(): void {
    this.requireWritable();
    fsyncMeasuredSync(this.fd, "mesh/messages.jsonl");
    this.save();
  }

  thread(id: string): ThreadMesh {
    let t = this.state.threads[id];
    if (!t) {
      t = { depth: 0, children: [], peers: [], notify: [] };
      this.state.threads[id] = t;
    }
    return t;
  }

  peekThread(id: string): ThreadMesh | undefined {
    return this.state.threads[id];
  }

  nextSeq(from: Address, to: Address): number {
    const key = this.pairKey(from, to);
    return (this.state.seqs[key] ?? 0) + 1;
  }

  private pairKey(from: Address, to: Address): string {
    return `${from}\u0000${to}`;
  }

  close(): void {
    if (this.closed) return;
    this.closed = true;
    try {
      fs.closeSync(this.fd);
    } catch {
      /* already closed */
    }
  }
}
