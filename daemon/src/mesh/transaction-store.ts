import type { Address, MeshMessage } from "../protocol/generated/types.js";
import { natural, recoveryObject } from "../util/recovery.js";
import { type Persistence, StorageBackpressure } from "../util/persist.js";
import { DEFAULT_POLICY, type MessageRecord, type StateFile, type ThreadMesh } from "./store.js";
import { MeshTransactions } from "./transactions.js";

const TABLES = ["threads", "roots", "remoteRoots", "tickets", "seqs", "labels"] as const;
type Table = (typeof TABLES)[number];
type Scalar = Exclude<keyof StateFile, Table>;
type Values = Pick<StateFile, Scalar>;
type InState = NonNullable<MessageRecord["inState"]>;
type RowChange = { [K in Table]: { kind: "row"; table: K; key: string; value: StateFile[K][string] | null } }[Table];
type Change = RowChange | { kind: "values"; values: Partial<Values> }
  | { kind: "put"; record: MessageRecord }
  | { kind: "update"; id: string; patch: Partial<MessageRecord>; clear?: Array<keyof MessageRecord> };

export type ReadOnly<T> = T extends object ? { readonly [K in keyof T]: ReadOnly<T[K]> } : T;
export type MeshStateView = ReadOnly<StateFile>;

function dictionary<T>(values?: Record<string, T>): Record<string, T> {
  return Object.assign(Object.create(null) as Record<string, T>, values);
}

function emptyState(): StateFile {
  return {
    self: null, roster: [], rosterAt: null, policy: structuredClone(DEFAULT_POLICY), noTimeLimitDefault: true,
    threads: dictionary(), roots: dictionary(), remoteRoots: dictionary(), tickets: dictionary(), seqs: dictionary(), labels: dictionary(),
  };
}

function pairKey(from: Address, to: Address): string { return `${from}\u0000${to}`; }

function validMessage(value: unknown): value is MeshMessage {
  return recoveryObject(value) && typeof value.id === "string" && typeof value.from === "string"
    && typeof value.to === "string" && natural(value.seq) && typeof value.text === "string";
}

function verifyRecord(record: unknown): asserts record is MessageRecord {
  if (!recoveryObject(record) || !validMessage(record.message) || typeof record.inbox !== "boolean"
    || typeof record.outbox !== "boolean" || !natural(record.storedAt)) throw new Error("invalid mesh message record");
}

function verifyRow(table: unknown, key: unknown, value: unknown): void {
  if (!TABLES.includes(table as Table) || typeof key !== "string" || !key
    || (value !== null && !(table === "seqs" ? natural(value) : recoveryObject(value)))) {
    throw new Error("invalid mesh state table entry");
  }
}

function verifyValues(values: unknown): asserts values is Partial<Values> {
  if (!recoveryObject(values)) throw new Error("invalid mesh state values");
  for (const [key, value] of Object.entries(values)) {
    if ((key === "self" && (value === null || (recoveryObject(value) && typeof value.id === "string" && typeof value.name === "string")))
      || (key === "roster" && Array.isArray(value)) || (key === "rosterAt" && (value === null || typeof value === "string"))
      || (key === "noTimeLimitDefault" && typeof value === "boolean")
      || (key === "policy" && recoveryObject(value) && typeof value.mode === "string" && typeof value.acceptFromOtherTargets === "boolean"
        && recoveryObject(value.budget) && recoveryObject(value.limits))) continue;
    throw new Error(`invalid mesh state field ${key}`);
  }
}

class Projection {
  readonly state: StateFile;
  readonly records: Map<string, MessageRecord>;

  constructor(from?: Projection) {
    const state = from?.state;
    this.state = state ? {
      ...state, threads: dictionary(state.threads), roots: dictionary(state.roots), remoteRoots: dictionary(state.remoteRoots),
      tickets: dictionary(state.tickets), seqs: dictionary(state.seqs), labels: dictionary(state.labels),
    } : emptyState();
    this.records = new Map(from?.records);
  }

  apply(change: Change): void {
    switch (change.kind) {
      case "values":
        Object.assign(this.state, change.values);
        break;
      case "row": {
        // Correlate the key and its value using the discriminant checked when the row was assembled.
        const table = this.state[change.table] as Record<string, unknown>;
        if (change.value === null) delete table[change.key];
        else table[change.key] = change.value;
        break;
      }
      case "put":
        this.put(change.record);
        break;
      case "update": {
        const previous = this.records.get(change.id);
        if (!previous) throw new Error("mesh update has no original message");
        const record = { ...previous, ...change.patch };
        for (const field of change.clear ?? []) Reflect.deleteProperty(record, field);
        verifyRecord(record);
        if (record.message.id !== change.id || record.message.seq !== previous.message.seq) throw new Error("mesh update changes its identity");
        this.put(record);
        break;
      }
    }
  }

  recover(value: unknown): void {
    if (!recoveryObject(value)) throw new Error("invalid mesh transaction edit");
    switch (value.kind) {
      case "values":
        verifyValues(value.values);
        this.apply({ kind: "values", values: value.values });
        break;
      case "row":
        verifyRow(value.table, value.key, value.value);
        this.apply(value as RowChange);
        break;
      case "put":
        verifyRecord(value.record);
        if (this.records.has(value.record.message.id)) throw new Error("duplicate mesh message put");
        this.put(value.record);
        break;
      case "update":
        if (typeof value.id !== "string" || !recoveryObject(value.patch)
          || (value.clear !== undefined && (!Array.isArray(value.clear) || value.clear.some(field => typeof field !== "string")))) {
          throw new Error("invalid mesh message update");
        }
        this.apply(value as Change);
        break;
      default:
        throw new Error("unknown mesh transaction edit");
    }
  }

  private put(record: MessageRecord): void {
    const { from, to, seq, id } = record.message;
    const pair = pairKey(from, to);
    this.state.seqs[pair] = Math.max(this.state.seqs[pair] ?? 0, seq);
    this.records.set(id, record);
  }
}

function* snapshotRows(state: StateFile, records: Iterable<MessageRecord>): Generator<Change> {
  const { self, roster, rosterAt, policy, noTimeLimitDefault } = state;
  yield { kind: "values", values: { self, roster, rosterAt: rosterAt ?? null, policy, noTimeLimitDefault: noTimeLimitDefault ?? true } };
  for (const table of TABLES) {
    for (const [key, value] of Object.entries(state[table])) yield { kind: "row", table, key, value } as RowChange;
  }
  for (const record of records) yield { kind: "put", record };
}

/** State changes assembled from the already admitted transactions, before a file append. */
export class MeshEdit {
  readonly changes: Change[] = [];
  private readonly rows = new Map<string, RowChange>();
  private readonly mailbox = new Map<string, MessageRecord>();
  private readonly pairSequences = new Map<string, number>();

  constructor(private readonly latest: Projection) {}

  get state(): MeshStateView { return this.latest.state; }

  row<K extends Table>(table: K, key: string): ReadOnly<StateFile[K][string]> | undefined {
    const changed = this.rows.get(`${table}\u0000${key}`);
    return (changed ? changed.value ?? undefined : this.latest.state[table][key]) as ReadOnly<StateFile[K][string]> | undefined;
  }

  editRow<K extends Table>(table: K, key: string, existing: () => StateFile[K][string]): StateFile[K][string] {
    const changed = this.rows.get(`${table}\u0000${key}`);
    if (changed && changed.value !== null) return changed.value as StateFile[K][string];
    const current = this.row(table, key);
    const value = current === undefined ? existing() : structuredClone(current) as StateFile[K][string];
    this.setRow(table, key, value);
    return value;
  }

  setRow<K extends Table>(table: K, key: string, value: StateFile[K][string] | null): void {
    const composite = `${table}\u0000${key}`;
    const existing = this.rows.get(composite);
    if (existing) existing.value = value;
    else {
      const change = { kind: "row", table, key, value } as RowChange;
      this.rows.set(composite, change);
      this.changes.push(change);
    }
  }

  editThread(id: string): ThreadMesh {
    return this.editRow("threads", id, () => ({ depth: 0, children: [], peers: [], notify: [] }));
  }

  setValues(values: Partial<Values>): void { this.changes.push({ kind: "values", values }); }

  get(id: string): ReadOnly<MessageRecord> | undefined { return this.mailbox.get(id) ?? this.latest.records.get(id); }

  nextSeq(from: Address, to: Address): number {
    const key = pairKey(from, to);
    return (this.pairSequences.get(key) ?? this.latest.state.seqs[key] ?? 0) + 1;
  }

  put(record: MessageRecord): boolean {
    verifyRecord(record);
    const { id } = record.message;
    if (this.get(id)) return false;
    this.mailbox.set(id, record);
    this.advancePair(record.message);
    this.changes.push({ kind: "put", record });
    return true;
  }

  update(id: string, patch: Partial<MessageRecord>): void {
    const previous = this.get(id);
    if (!previous) return;
    const record = { ...previous, ...patch } as MessageRecord;
    verifyRecord(record);
    if (record.message.id !== id || record.message.seq !== previous.message.seq) throw new Error("mesh update changes its identity");
    this.mailbox.set(id, record);
    if (patch.message) this.advancePair(record.message);
    const clear = (Object.keys(patch) as Array<keyof MessageRecord>).filter(key => patch[key] === undefined);
    this.changes.push({ kind: "update", id, patch, ...(clear.length ? { clear } : {}) });
  }

  private advancePair({ from, to, seq }: MeshMessage): void {
    const key = pairKey(from, to);
    this.pairSequences.set(key, Math.max(this.pairSequences.get(key) ?? this.latest.state.seqs[key] ?? 0, seq));
  }
}

/** Public mesh reads have exactly one source: the committed projection and its indexes. */
export class TransactionalMeshStore {
  private readonly latest: Projection;
  private readonly recipients = new Map<string, Map<InState, Set<string>>>();
  private readonly sent = new Map<string, Set<string>>();
  private readonly relays = new Set<string>();
  private readonly receipts = new Set<string>();
  private readonly arrival = new Map<string, number>();
  private latestBarrier = Promise.resolve();

  private constructor(private readonly view: Projection, private readonly journal: MeshTransactions<Change>) {
    this.latest = new Projection(view);
    for (const record of view.records.values()) this.addIndexes(record);
  }

  static seed(home: string, owner: Persistence, state: StateFile, records: Iterable<MessageRecord>): Promise<void> {
    return MeshTransactions.seed(home, owner, snapshotRows(state, records));
  }

  static async open(home: string, owner: Persistence, readOnly = false): Promise<TransactionalMeshStore> {
    const view = new Projection();
    const journal = await MeshTransactions.open<Change>(home, owner, row => view.recover(row),
      transaction => { for (const change of transaction) view.recover(change); }, readOnly);
    return new TransactionalMeshStore(view, journal);
  }

  get state(): MeshStateView { return this.view.state; }
  get writable(): boolean { return this.journal.writable; }
  get size(): number { return this.view.records.size; }

  /** Assembly can run again if capacity was refused. It must not perform external effects. */
  async edit<T>(assemble: (edit: MeshEdit) => T, admit?: (result: T) => void): Promise<T> {
    for (;;) {
      const edit = new MeshEdit(this.latest);
      const result = assemble(edit);
      if (!edit.changes.length) {
        // Even a duplicate can have observed a record still waiting for its first sync.
        await this.latestBarrier;
        return result;
      }
      let submitted: ReturnType<MeshTransactions<Change>["enqueue"]>;
      try { submitted = this.journal.enqueue(edit.changes, changes => this.publish(changes), admit && (() => admit(result))); }
      catch (error) {
        if (error instanceof StorageBackpressure) {
          await this.journal.waitForWriter();
          continue;
        }
        throw error;
      }
      this.latestBarrier = submitted.barrier;
      for (const change of submitted.changes) this.latest.apply(change);
      await submitted.barrier;
      return result;
    }
  }

  get(id: string): ReadOnly<MessageRecord> | undefined { return this.view.records.get(id); }
  all(): ReadOnly<MessageRecord>[] { return [...this.view.records.values()]; }
  peekThread(id: string): ReadOnly<ThreadMesh> | undefined { return this.view.state.threads[id]; }
  sentBy(id: string): ReadOnly<MessageRecord>[] { return this.records(this.sent.get(id)).sort(this.arrivalOrder); }
  relayPending(): ReadOnly<MessageRecord>[] { return this.records(this.relays).sort(this.arrivalOrder); }
  receiptPending(): ReadOnly<MessageRecord>[] { return this.records(this.receipts).sort(this.arrivalOrder); }

  inbox(id: string, states: readonly InState[]): ReadOnly<MessageRecord>[] {
    const mailbox = this.recipients.get(id);
    if (!mailbox) return [];
    // Arrival order, then each sender's messages in sequence order within the places they
    // hold. (One comparator mixing the two orders is not transitive when relays from one
    // sender arrive out of order between another's, and the sort could break `seq` order.)
    const recs = states.flatMap(state => this.records(mailbox.get(state)))
      .sort((a, b) => a.storedAt - b.storedAt || this.arrivalOrder(a, b));
    const slots = new Map<string, number[]>();
    recs.forEach((r, i) => {
      const own = slots.get(r.message.from);
      if (own) own.push(i);
      else slots.set(r.message.from, [i]);
    });
    const ordered = recs.slice();
    for (const own of slots.values()) {
      if (own.length < 2) continue;
      const bySeq = own.map(i => recs[i]!).sort((a, b) => a.message.seq - b.message.seq);
      own.forEach((slot, k) => { ordered[slot] = bySeq[k]!; });
    }
    return ordered;
  }

  threadsWithMail(): string[] {
    return [...this.recipients].filter(([, states]) => states.has("pending")).map(([id]) => id);
  }

  maintenance(): Promise<void> {
    if (!this.journal.checkpointDue) return Promise.resolve();
    return this.journal.checkpoint(() => {
      const snapshot = new Projection(this.view);
      return snapshotRows(snapshot.state, snapshot.records.values());
    });
  }

  close(): Promise<boolean> { return this.journal.close(); }

  private records(ids: Set<string> | undefined): MessageRecord[] {
    return ids ? [...ids].map(id => this.view.records.get(id)!) : [];
  }

  private arrivalOrder = (a: MessageRecord, b: MessageRecord): number => this.arrival.get(a.message.id)! - this.arrival.get(b.message.id)!;

  private publish(changes: readonly Change[]): void {
    for (const change of changes) {
      if (change.kind === "put" || change.kind === "update") {
        const id = change.kind === "put" ? change.record.message.id : change.id;
        const previous = this.view.records.get(id);
        if (previous) this.removeIndexes(previous);
        this.view.apply(change);
        this.addIndexes(this.view.records.get(id)!);
      } else this.view.apply(change);
    }
  }

  private addIndexes(record: MessageRecord): void {
    const { message: { id }, inbox, recipient, inState, outbox, sender, sentTurn, outState, receiptPending } = record;
    if (!this.arrival.has(id)) this.arrival.set(id, this.arrival.size);
    if (inbox && recipient && inState) {
      let states = this.recipients.get(recipient);
      if (!states) this.recipients.set(recipient, states = new Map());
      let members = states.get(inState);
      if (!members) states.set(inState, members = new Set());
      members.add(id);
    }
    if (outbox && sender && sentTurn !== undefined) {
      let sent = this.sent.get(sender);
      if (!sent) this.sent.set(sender, sent = new Set());
      sent.add(id);
    }
    if (outbox && outState === "relayPending") this.relays.add(id);
    if (receiptPending) this.receipts.add(id);
  }

  private removeIndexes(record: MessageRecord): void {
    const { message: { id }, recipient, inState, sender } = record;
    if (recipient && inState) {
      const states = this.recipients.get(recipient);
      const members = states?.get(inState);
      if (members?.delete(id) && !members.size) states!.delete(inState);
      if (states?.size === 0) this.recipients.delete(recipient);
    }
    if (sender) this.sent.get(sender)?.delete(id);
    this.relays.delete(id);
    this.receipts.delete(id);
  }
}
