import * as fs from "node:fs";
import * as path from "node:path";
import { TextDecoder } from "node:util";
import { DurableLog, Persistence, StorageBackpressure } from "../util/persist.js";
import { natural, recoveryJson, recoveryObject } from "../util/recovery.js";

const MIB = 1024 * 1024;
const SEGMENT_BYTES = 2 * MIB;
const RECORD_OVERHEAD = 256;
const KIND = "provider ingress";
const CURSOR_KIND = "provider ingress cursor";
const COVERAGE_KIND = "provider ingress coverage";
const SEGMENT_NAME = /^([1-9][0-9]*)\.jsonl$/;
const UNPUBLISHED_NAME = /^(?:[1-9][0-9]*\.jsonl|applied\.json|coverage\.json)\.tmp-[0-9]+-[a-f0-9]{8}$/;

export class IngressRecordTooLarge extends Error {}

export interface IngressIdentity {
  instance: string;
  store: string;
  generation: string;
  ordinal: number;
}

export interface IngressRecord<T> {
  source: IngressIdentity;
  observedAt: string;
  fact: T;
}

interface Coverage {
  instance: string;
  store: string;
  generation: string;
  openedAt: string;
  open: boolean;
  gapSince?: string;
}

export interface Positioned<T> extends IngressRecord<T> { position: number }

interface Segment {
  file: string;
  first: number;
  through: number;
  bytes: number;
  charge: number;
  open?: Promise<DurableLog>;
  largeWrite?: Promise<void>;
}

interface Location {
  segment: Segment;
  offset: number;
  bytes: number;
  observedAt: number;
}

interface IngressLimits {
  diskBytes: number;
  outstandingBytes: number;
  recordBytes: number;
  maximumCarrierRecordBytes?: number;
}

const defaults: IngressLimits = {
  diskBytes: 384 * MIB,
  outstandingBytes: 32 * MIB,
  recordBytes: 4 * MIB,
  maximumCarrierRecordBytes: 258 * MIB,
};

function fromDisk<T>(line: Buffer, file: string): Positioned<T> {
  let raw: unknown;
  try { raw = JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(line)); }
  catch (error) { throw new Error(`invalid provider ingress JSON or UTF-8 at ${file}`, { cause: error }); }
  if (!recoveryObject(raw) || !natural(raw.position) || raw.position === 0 ||
      !recoveryObject(raw.source) || !natural(raw.source.ordinal) || raw.source.ordinal === 0 ||
      typeof raw.source.instance !== "string" || !raw.source.instance ||
      typeof raw.source.store !== "string" || !raw.source.store ||
      typeof raw.source.generation !== "string" || !raw.source.generation ||
      typeof raw.observedAt !== "string" || !Number.isFinite(Date.parse(raw.observedAt)) ||
      !("fact" in raw)) throw new Error(`invalid provider ingress record at ${file}`);
  return raw as unknown as Positioned<T>;
}

/**
 * Stores facts independently from session application. A successful append has crossed its
 * own data and directory barriers. Only the application calls checkpoint, after all affected
 * stores commit. The index holds bounded byte offsets rather than copies of the facts.
 */
export class IngressLog<T> {
  private readonly writer: Persistence;
  private readonly segments: Segment[] = [];
  private readonly entries = new Map<number, Location>();
  private readonly directory: string;
  private readonly cursorFile: string;
  private readonly coverageFile: string;
  private coverage: Coverage[] = [];
  private readonly writes = new Set<Promise<unknown>>();
  private sealedThrough = 0;
  private assignedThrough = 0;
  private appliedThrough = 0;
  private storedBytes = 0;
  private diskCharge = 0;
  private outstandingBytes = 0;
  private largePending = false;
  private failure?: { error: unknown };
  private closed = false;
  private checkpointWork?: Promise<void>;
  private coverageWork?: Promise<void>;
  private pressureReclaim?: Promise<void>;
  private capacityWait?: { ready: Promise<void>; wake(): void };

  private constructor(home: string, private readonly limits: IngressLimits, private readonly log: (text: string) => void, writer?: Persistence) {
    this.directory = path.join(home, "provider-ingress");
    this.cursorFile = path.join(this.directory, "applied.json");
    this.coverageFile = path.join(this.directory, "coverage.json");
    this.writer = writer ?? new Persistence(log, undefined, limits.outstandingBytes);
  }

  static async open<T>(home: string, log: (text: string) => void, limits = defaults, writer?: Persistence): Promise<IngressLog<T>> {
    const store = new IngressLog<T>(home, limits, log, writer);
    try {
      await store.recover();
      return store;
    } catch (error) {
      await store.close();
      throw new Error(`cannot recover provider ingress in ${store.directory}: ${(error as Error).message}`, { cause: error });
    }
  }

  get progress() {
    return {
      applied: this.appliedThrough, committed: this.sealedThrough,
      pendingBytes: this.outstandingBytes, diskBytes: this.storedBytes,
      failure: this.failure && String(this.failure.error),
    };
  }

  ageAt(position: number): number | undefined {
    const observed = this.entries.get(position)?.observedAt;
    return observed === undefined || !Number.isFinite(observed) ? undefined : Math.max(0, Date.now() - observed);
  }

  hasCarrierSpace(payloadBytes: number): boolean {
    const max = this.limits.maximumCarrierRecordBytes ?? this.limits.recordBytes;
    const projected = Math.min(payloadBytes + 64 * 1024, max);
    if (this.diskCharge + projected + RECORD_OVERHEAD > this.limits.diskBytes) {
      this.reclaimAppliedForPressure();
      return false;
    }
    return !this.failure && !this.pressureReclaim && !this.largePending
      && (projected > this.limits.recordBytes || this.outstandingBytes + 4 * (projected + RECORD_OVERHEAD) <= this.limits.outstandingBytes);
  }

  waitForCapacity(): Promise<void> {
    if (this.closed) return Promise.reject(new Error("provider ingress is closed"));
    if (this.failure) return Promise.reject(this.failure.error);
    if (!this.capacityWait) {
      let wake!: () => void;
      const ready = new Promise<void>((done) => { wake = done; });
      this.capacityWait = { ready, wake };
    }
    return this.capacityWait.ready;
  }

  private capacityChanged(): void {
    this.capacityWait?.wake();
    this.capacityWait = undefined;
  }

  private async recover(): Promise<void> {
    let names: string[];
    try {
      const directory = await fs.promises.lstat(this.directory);
      if (!directory.isDirectory()) throw new Error("expected a directory for provider ingress");
      names = await fs.promises.readdir(this.directory);
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
      await this.writer.runMaintenance(() => fs.promises.mkdir(this.directory, { mode: 0o700 }));
      await this.writer.syncDirectory(path.dirname(this.directory));
      return;
    }
    // A dirtied predecessor may have created the directory without publishing its name.
    await this.writer.syncDirectory(path.dirname(this.directory));
    const unfinished = names.filter(name => UNPUBLISHED_NAME.test(name));
    if (unfinished.length) {
      await this.writer.runMaintenance(async () => {
        for (const name of unfinished) await fs.promises.unlink(path.join(this.directory, name));
      });
      await this.writer.syncDirectory(this.directory);
    }
    const cursor = recoveryJson<unknown>(this.cursorFile);
    if (cursor !== undefined) {
      if (!recoveryObject(cursor) || !natural(cursor.appliedThrough)) throw new Error("invalid applied ingress cursor");
      this.appliedThrough = cursor.appliedThrough;
    }
    this.sealedThrough = this.appliedThrough;
    const coverage = recoveryJson<unknown>(this.coverageFile);
    if (coverage !== undefined) {
      if (!Array.isArray(coverage) || !coverage.every((row: unknown) =>
        recoveryObject(row) && typeof row.instance === "string" && typeof row.store === "string" &&
        typeof row.generation === "string" && typeof row.open === "boolean" &&
        typeof row.openedAt === "string" && Number.isFinite(Date.parse(row.openedAt)) &&
        (row.gapSince === undefined || (typeof row.gapSince === "string" && Number.isFinite(Date.parse(row.gapSince)))))) {
        throw new Error("invalid provider ingress coverage marker");
      }
      this.coverage = coverage.map((row: Coverage) => row.open ? { ...row, open: false, gapSince: row.gapSince ?? row.openedAt } : row);
    }
    const files = names.filter((name) => SEGMENT_NAME.test(name)).map((name) => {
      const first = Number(SEGMENT_NAME.exec(name)![1]);
      if (!natural(first)) throw new Error(`invalid ingress segment name ${name}`);
      return { file: path.join(this.directory, name), first, through: first - 1, bytes: 0, charge: 0 };
    }).sort((a, b) => a.first - b.first);
    for (const segment of files) {
      await this.recoverSegment(segment, segment === files.at(-1));
      this.segments.push(segment);
      this.storedBytes += segment.bytes;
      this.diskCharge += segment.charge;
      if (this.diskCharge > this.limits.diskBytes) throw new Error("provider ingress exceeds its recovered disk bound");
    }
    this.assignedThrough = this.sealedThrough;
    await this.reclaim();
  }

  get gaps() {
    return this.coverage.flatMap(({ instance, store, gapSince }) => gapSince ? [{ instance, store, gapSince }] : []);
  }

  /** Persist coverage before a native connection can produce unrepeatable observations. */
  async beginCoverage(source: Omit<IngressIdentity, "ordinal">, openedAt: string): Promise<void> {
    return this.changeCoverage((rows) => {
      const previous = rows.find(row => row.instance === source.instance && row.store === source.store);
      if (previous?.open && previous.generation === source.generation) return rows;
      const gapSince = previous?.gapSince ?? (previous?.open ? previous.openedAt : undefined);
      const others = rows.filter(row => row !== previous);
      return [...others, { ...source, open: true, openedAt, ...(gapSince ? { gapSince } : {}) }];
    });
  }

  async endCoverage(source: Omit<IngressIdentity, "ordinal">, quiesced: boolean): Promise<void> {
    return this.changeCoverage((rows) => rows.flatMap((row) => {
      if (row.instance !== source.instance || row.store !== source.store || row.generation !== source.generation || !row.open) return [row];
      if (quiesced && !row.gapSince) return [];
      return [{ ...row, open: false, gapSince: row.gapSince ?? row.openedAt }];
    }));
  }

  private async changeCoverage(change: (current: Coverage[]) => Coverage[]): Promise<void> {
    while (this.coverageWork) await this.coverageWork;
    if (this.closed) throw new Error("provider ingress is closed");
    if (this.failure) throw this.failure.error;
    const next = change(this.coverage);
    if (next === this.coverage) return;
    const contents = `${JSON.stringify(next)}\n`;
    if (Buffer.byteLength(contents) > this.limits.recordBytes) throw new StorageBackpressure("provider ingress coverage is full");
    const work = this.writer.replace(this.coverageFile, COVERAGE_KIND, contents).then(() => { this.coverage = next; }, (error: unknown) => {
      this.fence(error);
      throw error;
    }).finally(() => { this.coverageWork = undefined; });
    this.coverageWork = work;
    return work;
  }

  private async recoverSegment(segment: Segment, last: boolean): Promise<void> {
    const handle = await fs.promises.open(segment.file, fs.constants.O_RDWR | (fs.constants.O_NOFOLLOW ?? 0));
    try {
      const before = await handle.stat({ bigint: true });
      if (!before.isFile()) throw new Error(`expected a regular ingress segment at ${segment.file}`);
      const size = Number(before.size);
      const recordLimit = this.limits.maximumCarrierRecordBytes ?? this.limits.recordBytes;
      if (!natural(size) || size > Math.max(SEGMENT_BYTES, recordLimit)) {
        throw new Error(`ingress segment exceeds its size bound at ${segment.file}`);
      }
      const buffer = Buffer.allocUnsafe(size);
      await this.readComplete(handle, buffer, 0);
      const after = await handle.stat({ bigint: true });
      const named = await fs.promises.lstat(segment.file, { bigint: true });
      if (after.size !== before.size || after.mtimeNs !== before.mtimeNs || after.ctimeNs !== before.ctimeNs) {
        throw new Error(`ingress segment changed during recovery at ${segment.file}`);
      }
      if (named.dev !== before.dev || named.ino !== before.ino) throw new Error(`ingress name changed at ${segment.file}`);
      let offset = 0;
      for (let end = buffer.indexOf(10); end !== -1; end = buffer.indexOf(10, offset)) {
        const bytes = end + 1 - offset;
        if (bytes > recordLimit) throw new Error(`ingress record exceeds its size bound at ${segment.file}`);
        const record = fromDisk<T>(buffer.subarray(offset, end), segment.file);
        if (record.position !== segment.through + 1) throw new Error(`nonconsecutive ingress positions at ${segment.file}`);
        segment.through = record.position;
        if (record.position > this.appliedThrough) {
          if (record.position !== this.sealedThrough + 1) throw new Error(`missing ingress position before ${record.position}`);
          this.entries.set(record.position, { segment, offset, bytes, observedAt: Date.parse(record.observedAt) });
          this.sealedThrough = record.position;
        }
        segment.charge += bytes + RECORD_OVERHEAD;
        offset = end + 1;
      }
      if (!offset && (!last || segment.first > this.sealedThrough + 1)) throw new Error(`unexpected empty ingress segment at ${segment.file}`);
      if (offset !== size) {
        if (!last) throw new Error(`incomplete interior ingress segment at ${segment.file}`);
        await this.writer.runMaintenance(() => handle.truncate(offset));
      }
      segment.bytes = offset;
      if (segment.through > this.appliedThrough) await this.writer.syncOpenFile(handle.fd, KIND, this.directory);
    } finally {
      await handle.close();
    }
  }

  /** The caller holds the source/decode reservation until this promise settles. */
  append(record: IngressRecord<T>): Promise<number> {
    if (this.closed) throw new Error("provider ingress is closed");
    if (this.failure) throw this.failure.error;
    const position = this.assignedThrough + 1;
    if (!natural(position)) throw new Error("provider ingress positions exhausted");
    const line = `${JSON.stringify({ ...record, position })}\n`;
    const bytes = Buffer.byteLength(line);
    const charge = bytes + RECORD_OVERHEAD;
    const workspace = 4 * charge;
    const large = bytes > this.limits.recordBytes;
    if (bytes > (this.limits.maximumCarrierRecordBytes ?? this.limits.recordBytes) || charge > this.limits.diskBytes ||
        (!large && workspace > this.limits.outstandingBytes)) {
      throw new IngressRecordTooLarge("provider observation exceeds the ingress record bound");
    }
    if (this.diskCharge + charge > this.limits.diskBytes) this.reclaimAppliedForPressure();
    if (this.diskCharge + charge > this.limits.diskBytes || this.pressureReclaim || this.largePending ||
        (!large && this.outstandingBytes + workspace > this.limits.outstandingBytes)) {
      throw new StorageBackpressure("storage is behind on provider ingress");
    }
    let segment = this.segments.at(-1);
    if (large || !segment?.open || segment.bytes + bytes > SEGMENT_BYTES) {
      const previous = segment;
      // A brand-new or recovered empty segment has the same first position.
      if (!segment || segment.first !== position) {
        segment = { file: path.join(this.directory, `${position}.jsonl`), first: position, through: position - 1, bytes: 0, charge: 0 };
        this.segments.push(segment);
      }
      const file = segment.file;
      const switchTo = async () => {
        if (previous?.open && !(await (await previous.open).close())) throw new Error("could not seal the previous ingress segment");
        await previous?.largeWrite;
        if (this.failure) throw this.failure.error;
      };
      if (large) {
        this.largePending = true;
        segment.largeWrite = switchTo().then(() => this.writer.replaceStream(file, KIND, [line]));
      } else {
        segment.open = switchTo().then(() => this.writer.openAppend(file, KIND));
      }
    }
    const offset = segment.bytes;
    segment.bytes += bytes;
    segment.charge += charge;
    segment.through = position;
    this.storedBytes += bytes;
    this.diskCharge += charge;
    this.outstandingBytes += workspace;
    this.assignedThrough = position;
    const write = large ? segment.largeWrite! : segment.open!.then(writer => writer.append(line));
    const saved = write.then(() => {
      this.entries.set(position, { segment, offset, bytes, observedAt: Date.parse(record.observedAt) });
      while (this.entries.has(this.sealedThrough + 1)) this.sealedThrough++;
      return position;
    }, (error: unknown) => {
      this.fence(error);
      throw error;
    }).finally(() => {
      this.outstandingBytes -= workspace;
      if (large) this.largePending = false;
      this.writes.delete(saved);
      this.capacityChanged();
    });
    this.writes.add(saved);
    return saved;
  }

  sizeAt(position: number): number {
    return this.entries.get(position)?.bytes ?? 0;
  }

  async read(position: number): Promise<Positioned<T> | undefined> {
    if (position <= this.appliedThrough || position > this.sealedThrough) return undefined;
    const location = this.entries.get(position);
    if (!location) throw new Error(`missing committed provider ingress position ${position}`);
    const handle = await fs.promises.open(location.segment.file, fs.constants.O_RDONLY | (fs.constants.O_NOFOLLOW ?? 0));
    try {
      const buffer = Buffer.allocUnsafe(location.bytes);
      await this.readComplete(handle, buffer, location.offset);
      if (buffer.at(-1) !== 10) throw new Error("short provider ingress record");
      const record = fromDisk<T>(buffer.subarray(0, -1), location.segment.file);
      if (record.position !== position) throw new Error("provider ingress position changed");
      return record;
    } finally {
      await handle.close();
    }
  }

  private async readComplete(handle: fs.promises.FileHandle, buffer: Buffer, position: number): Promise<void> {
    for (let read = 0; read < buffer.length;) {
      const { bytesRead } = await handle.read(buffer, read, buffer.length - read, position + read);
      if (!bytesRead) throw new Error("short provider ingress read");
      read += bytesRead;
    }
  }

  async checkpoint(position: number): Promise<void> {
    if (this.closed) throw new Error("provider ingress is closed");
    if (this.failure) throw this.failure.error;
    if (!natural(position) || position > this.sealedThrough) throw new Error("cannot apply uncommitted provider ingress");
    while (this.checkpointWork || this.pressureReclaim) await (this.checkpointWork ?? this.pressureReclaim);
    if (position <= this.appliedThrough) return;
    const work = this.writer.replace(this.cursorFile, CURSOR_KIND, `${JSON.stringify({ appliedThrough: position })}\n`)
      .then(async () => {
        for (let applied = this.appliedThrough + 1; applied <= position; applied++) this.entries.delete(applied);
        this.appliedThrough = position;
        await this.reclaim();
      }).catch((error: unknown) => {
        this.fence(error);
        throw error;
      }).finally(() => {
        this.checkpointWork = undefined;
        this.capacityChanged();
      });
    this.checkpointWork = work;
    return work;
  }

  private reclaimAppliedForPressure(): void {
    const first = this.segments[0];
    if (this.checkpointWork || this.pressureReclaim || !first || first.through > this.appliedThrough) return;
    this.pressureReclaim = this.reclaim(true).catch((error: unknown) => this.fence(error))
      .finally(() => {
        this.pressureReclaim = undefined;
        this.capacityChanged();
      });
  }

  private async reclaim(includeActive = false): Promise<void> {
    while (this.segments[0] && this.segments[0].through <= this.appliedThrough) {
      const segment = this.segments[0];
      if (segment === this.segments.at(-1) && segment.open && !includeActive) return;
      if (segment.open && !await (await segment.open).close()) throw new Error("could not close the applied ingress segment");
      await this.writer.runMaintenance(() => fs.promises.unlink(segment.file));
      await this.writer.syncDirectory(this.directory);
      this.segments.shift();
      this.storedBytes -= segment.bytes;
      this.diskCharge -= segment.charge;
      this.capacityChanged();
    }
  }

  private fence(error: unknown): void {
    if (this.failure) return;
    this.failure = { error };
    this.capacityChanged();
    this.log(`provider ingress stalled: ${(error as Error).message}`);
  }

  async close(): Promise<boolean> {
    this.closed = true;
    this.capacityChanged();
    const work = [this.checkpointWork, this.coverageWork, this.pressureReclaim].filter(pending => pending !== undefined);
    await Promise.allSettled([...this.writes, ...work]);
    return (await this.writer.close()) && !this.failure;
  }
}
