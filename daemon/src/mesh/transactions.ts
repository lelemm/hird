import * as fs from "node:fs";
import * as path from "node:path";
import { recordBytes } from "../util/load.js";
import { DurableLog, Persistence, StorageBackpressure } from "../util/persist.js";
import { natural, recoverFileLines, RecoveryError, recoveryObject } from "../util/recovery.js";

const SNAPSHOT = "snapshot.jsonl";
const SEGMENT = /^changes-([1-9][0-9]*)\.jsonl$/;
const TEMPORARY = /^(?:snapshot\.jsonl|changes-[1-9][0-9]*\.jsonl)\.tmp-[0-9]+-[a-f0-9]{8}$/;
const KIND = "mesh/transactions";
const MAX_TRANSACTION_BYTES = 4 * 1024 * 1024;
const CHECKPOINT_BYTES = 2 * 1024 * 1024;

interface Segment {
  file: string;
  first: number;
  through: number;
}

export function meshTransactionsDir(home: string): string {
  return path.join(home, "mesh", "transactions-v2");
}

function* snapshotLines(through: number, rows: Iterable<unknown>): Generator<string> {
  yield `${JSON.stringify({ kind: "mesh-snapshot", format: 2, through })}\n`;
  let count = 0;
  for (const row of rows) {
    yield `${JSON.stringify({ kind: "mesh-row", row })}\n`;
    count++;
  }
  yield `${JSON.stringify({ kind: "mesh-snapshot-end", count })}\n`;
}

function loadSnapshot(file: string, row: (value: unknown) => void): number {
  let through: number | undefined;
  let count = 0;
  let finished = false;
  const found = recoverFileLines(file, value => {
    if (!recoveryObject(value) || finished) throw new Error("invalid mesh snapshot record");
    if (through === undefined) {
      if (value.kind !== "mesh-snapshot" || value.format !== 2 || !natural(value.through)) throw new Error("invalid mesh snapshot header");
      through = value.through;
    } else if (value.kind === "mesh-row" && "row" in value) {
      row(value.row);
      count++;
    } else if (value.kind === "mesh-snapshot-end" && value.count === count) {
      finished = true;
    } else {
      throw new Error("invalid mesh snapshot row or footer");
    }
  }, () => { throw new Error("incomplete mesh snapshot"); }, false);
  if (!found || through === undefined || !finished) throw new RecoveryError(file, "missing complete mesh snapshot");
  return through;
}

/** The file-level order for mailbox and mesh state transactions. The caller owns their meaning. */
export class MeshTransactions<Change> {
  private log?: DurableLog;
  private readonly segments: Segment[] = [];
  private assigned = 0;
  private committed = 0;
  private covered = 0;
  private bytes = 0;
  private readonly pending = new Set<Promise<void>>();
  private rotation?: Promise<void>;
  private checkpointing?: Promise<void>;
  private checkpointFailed = false;
  private closed?: Promise<boolean>;
  private failure?: { error: unknown };

  private constructor(private readonly dir: string, private readonly owner: Persistence) {}

  /** An interrupted first use has no appended transactions before the root is selected. */
  static verifyUnselected(home: string): void {
    const dir = meshTransactionsDir(home);
    let files: string[];
    try { files = fs.readdirSync(dir); }
    catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return;
      throw new RecoveryError(dir, (error as Error).message, error);
    }
    for (const name of files) {
      const segment = SEGMENT.exec(name);
      if (!segment) continue;
      const file = path.join(dir, name);
      if (name !== "changes-1.jsonl" || fs.lstatSync(file).size !== 0) {
        throw new RecoveryError(file, "mesh transactions exist without an authoritative state format marker");
      }
    }
    if (files.includes(SNAPSHOT) && loadSnapshot(path.join(dir, SNAPSHOT), () => {}) !== 0) {
      throw new RecoveryError(dir, "mesh snapshot has a committed cut without an authoritative state format marker");
    }
  }

  /** Called before enabling format 2, and after the rollback copy has been published. */
  static async seed(home: string, owner: Persistence, rows: Iterable<unknown>): Promise<void> {
    const dir = meshTransactionsDir(home);
    await owner.runMaintenance(async () => {
      // Only a format-1 opener may discard an interrupted format-2 migration.
      await fs.promises.rm(dir, { force: true, recursive: true });
      await fs.promises.mkdir(dir, { recursive: true, mode: 0o700 });
    });
    await owner.replaceStream(path.join(dir, SNAPSHOT), "mesh snapshot", snapshotLines(0, rows));
    await owner.replace(path.join(dir, "changes-1.jsonl"), KIND, "");
    await owner.syncDirectory(path.dirname(dir));
    await owner.syncDirectory(home);
  }

  static async open<T>(home: string, owner: Persistence, row: (value: unknown) => void,
    transaction: (changes: unknown[], position: number) => void, readOnly = false): Promise<MeshTransactions<T>> {
    const store = new MeshTransactions<T>(meshTransactionsDir(home), owner);
    if (!fs.lstatSync(store.dir).isDirectory()) throw new RecoveryError(store.dir, "expected a mesh transaction directory");
    const snapshot = path.join(store.dir, SNAPSHOT);
    store.covered = loadSnapshot(snapshot, row);
    store.committed = store.covered;
    const files = fs.readdirSync(store.dir);
    const names = files.flatMap(name => {
      const match = SEGMENT.exec(name);
      if (!match) return [];
      const first = Number(match[1]);
      if (!natural(first)) throw new RecoveryError(path.join(store.dir, name), "invalid first transaction position");
      return [{ file: path.join(store.dir, name), first, through: first - 1 }];
    }).sort((a, b) => a.first - b.first);
    for (const [index, segment] of names.entries()) {
      const next = names[index + 1];
      if (next && next.first <= store.covered + 1) {
        // Every record in a retired segment precedes the snapshot. It can have already
        // been reclaimed, and surviving obsolete bytes are not a recovery input.
        segment.through = next.first - 1;
      } else {
        if (segment.first > store.committed + 1) throw new RecoveryError(segment.file, "missing earlier mesh transactions");
        const found = owner.recoverLog(segment.file, value => {
          if (!recoveryObject(value) || value.kind !== "mesh-transaction" || !natural(value.position)
            || value.position !== segment.through + 1 || !Array.isArray(value.changes) || !value.changes.length) {
            throw new Error("invalid mesh transaction or position");
          }
          segment.through = value.position;
          if (segment.through <= store.covered) return;
          if (segment.through !== store.committed + 1) throw new Error("mesh transaction sequence has a gap or overlap");
          transaction(value.changes, segment.through);
          store.committed = segment.through;
        }, next === undefined && !readOnly);
        if (!found || (next && next.first !== segment.through + 1)) throw new RecoveryError(segment.file, "missing mesh records before the next segment");
        store.bytes += fs.statSync(segment.file).size;
      }
      store.segments.push(segment);
    }
    const active = store.segments.at(-1);
    if (!active || active.through < store.committed) throw new RecoveryError(store.dir, "missing active mesh transaction segment");
    store.assigned = store.committed;
    if (readOnly) return store;
    await owner.runMaintenance(async () => {
      for (const name of files) if (TEMPORARY.test(name)) await fs.promises.unlink(path.join(store.dir, name));
    });
    await owner.syncDirectory(store.dir);
    store.log = store.openSegment(active);
    try {
      await store.log.ready;
    } catch (error) {
      await store.close();
      throw error;
    }
    return store;
  }

  get position(): number { return this.committed; }
  get checkpointDue(): boolean { return !this.checkpointFailed && this.bytes >= CHECKPOINT_BYTES && this.committed > this.covered; }
  get writable(): boolean { return !!this.log && !this.closed && !this.failure; }

  enqueue(changes: readonly Change[], publish: (changes: readonly Change[]) => void, admit?: () => void): { changes: readonly Change[]; barrier: Promise<void> } {
    if (this.failure) throw this.failure.error;
    if (this.closed || !this.log) throw new Error("mesh transactions are not writable");
    if (this.rotation) throw new StorageBackpressure("mesh is rotating its transaction log");
    if (!changes.length) throw new Error("mesh transaction is empty");
    const position = this.assigned + 1;
    if (!natural(position)) throw new Error("mesh transaction positions are exhausted");
    const line = `${JSON.stringify({ kind: "mesh-transaction", position, changes })}\n`;
    const bytes = Buffer.byteLength(line);
    if (bytes > MAX_TRANSACTION_BYTES || !this.owner.fits(bytes)) throw new Error("mesh transaction exceeds the storage byte limit");
    const canonical = (JSON.parse(line) as { changes: Change[] }).changes;
    const write = this.log!.enqueue(line, admit);
    this.assigned = position;
    this.segments.at(-1)!.through = position;
    const barrier = write.then(() => {
      this.committed = position;
      this.bytes += bytes;
      publish(canonical);
    }).catch((error: unknown) => {
      this.failure ??= { error };
      throw error;
    }).finally(() => this.pending.delete(barrier));
    this.pending.add(barrier);
    recordBytes(KIND, bytes);
    return { changes: canonical, barrier };
  }

  waitForWriter(): Promise<void> {
    return this.rotation ?? this.owner.waitForCapacity();
  }

  /** Capture a stable view at the cut, before accepting new appends on the next segment. */
  checkpoint(capture: () => Iterable<unknown>): Promise<void> {
    if (this.closed || this.failure) return Promise.reject(this.failure?.error ?? new Error("mesh transactions are closed"));
    if (this.checkpointing || this.checkpointFailed || this.assigned === this.covered) return this.checkpointing ?? Promise.resolve();
    const old = this.log!;
    let through: number;
    let rows: Iterable<unknown>;
    let bytes: number;
    this.rotation = (async () => {
      if (!await old.close()) throw new Error("could not close the mesh transaction segment");
      await Promise.all(this.pending);
      through = this.committed;
      rows = capture();
      bytes = this.bytes;
      const first = through + 1;
      const file = path.join(this.dir, `changes-${first}.jsonl`);
      await this.owner.replace(file, KIND, "");
      const segment = { file, first, through };
      this.segments.push(segment);
      this.log = this.openSegment(segment);
      await this.log.ready;
    })().catch((error: unknown) => {
      this.failure ??= { error };
      throw error;
    }).finally(() => { this.rotation = undefined; });
    this.checkpointing = this.rotation.then(async () => {
      await this.owner.replaceStream(path.join(this.dir, SNAPSHOT), "mesh snapshot", snapshotLines(through, rows));
      this.covered = through;
      this.bytes = Math.max(0, this.bytes - bytes);
      while (this.segments.length > 1 && this.segments[0]!.through <= through) {
        await this.owner.runMaintenance(() => fs.promises.unlink(this.segments[0]!.file));
        this.segments.shift();
      }
      await this.owner.syncDirectory(this.dir);
    }).catch((error: unknown) => {
      this.checkpointFailed = true;
      throw error;
    }).finally(() => { this.checkpointing = undefined; });
    return this.checkpointing;
  }

  close(): Promise<boolean> {
    return this.closed ??= (async () => {
      await this.checkpointing?.catch(() => {});
      const sealed = await this.log?.close();
      await Promise.allSettled(this.pending);
      return sealed === true && !this.failure;
    })();
  }

  private openSegment(segment: Segment): DurableLog {
    return this.owner.openAppend(segment.file, KIND, { recoverExisting: true });
  }
}
