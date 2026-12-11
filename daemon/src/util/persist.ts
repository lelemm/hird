// Ordered, bounded persistence. Each append file publishes a completed prefix only after its
// own fsync. A failure fences that file until restart, so later writes cannot acknowledge an
// uncertain earlier prefix or accidentally repeat an external operation.
import * as fs from "node:fs";
import * as path from "node:path";
import { createHash, randomBytes } from "node:crypto";
import { recordCount, recordTime } from "./load.js";
import { recoverFileLines } from "./recovery.js";
import { fsio, syncDirectory, writeAtomic } from "./fsx.js";
import { Generation } from "./generation.js";

const MAX_PENDING_BYTES = 64 * 1024 * 1024;
const MAX_INCOMING_BYTES = 64 * 1024 * 1024;
const MAX_RUNNING = 3;
// Provider ingress has a separate file owner. Leave one libuv worker available
// during simultaneous syncs across owners without increasing libuv's pool.
const UV_WORKERS = Number.parseInt(process.env.UV_THREADPOOL_SIZE ?? "4", 10) || 1;
const FSYNC_SLOTS = Math.max(1, Math.min(MAX_RUNNING, UV_WORKERS - 1));
// Bounded preference: queued foreground barriers can pass streaming work, but
// cannot starve it or preempt an in-flight sync. Each file keeps its own FIFO.
class FairQueue<T> {
  private readonly foreground: T[] = [];
  private readonly normal: T[] = [];
  private burst = 0;
  push(value: T, foreground: boolean): void {
    (foreground ? this.foreground : this.normal).push(value);
  }
  shift(): T | undefined {
    if (this.foreground.length && (!this.normal.length || this.burst < 4)) {
      if (this.normal.length) this.burst++;
      return this.foreground.shift();
    }
    this.burst = 0;
    return this.normal.shift();
  }
}
const waitingForSync = new FairQueue<() => void>();
let fsyncsRunning = 0;
const MAX_BATCH_BYTES = 256 * 1024;
const MAX_BATCH_RECORDS = 512;
const MAX_SNAPSHOT_CHUNK_BYTES = 64 * 1024;
const WRITE_OVERHEAD = 128;

export class UnknownPublication extends Error {
  constructor(file: string, cause: unknown) {
    super(`could not confirm durable publication of ${file}: ${(cause as Error).message}`, { cause });
  }
}

/** Refused before any file write. A producer that still owns the record may wait. */
export class StorageBackpressure extends Error {}

export interface InputAdmission {
  bytes: number;
  retained: boolean;
  ingress?: { id: string; position: number; store: string; replay: boolean };
}

export function incomingBytes(value: unknown): number {
  // Include the envelope and per-record bookkeeping in the admission charge.
  return Buffer.byteLength(JSON.stringify(value) ?? "") + 256;
}

function append(fd: number, bytes: Buffer): Promise<number> {
  return new Promise((resolve, reject) => {
    fs.write(fd, bytes, 0, bytes.length, null, (error, written) => {
      if (error) reject(error);
      else resolve(written);
    });
  });
}

async function fsync(fd: number): Promise<void> {
  await new Promise<void>((resolve, reject) => {
    fs.fsync(fd, (error) => error ? reject(error) : resolve());
  });
}

/** Injection points for correctness tests at write and fsync boundaries. */
export interface AppendIo {
  append(fd: number, bytes: Buffer): Promise<number>;
  sync(fd: number): Promise<void>;
}

const fileIo: AppendIo = { append, sync: fsync };

interface Task {
  run: () => Promise<void>;
}

type Replacement = string | Iterable<string> | ((chunkBytes: number) => AsyncIterable<Buffer>);

interface AppendOptions {
  /** An existing replayable prefix may still be in the previous process's page cache. */
  recoverExisting?: boolean;
  /** Any newly created ancestor directories a receipt will depend on. */
  ancestorDirectories?: readonly string[];
  /** Explicit user operations may pass queued ordinary persistence work. */
  foreground?: boolean;
}

/** One dispatcher for this daemon's persistence jobs, leaving room for ordinary libuv I/O. */
export class Persistence {
  private bytes = 0;
  private inputBytes = 0;
  private readAheadBytes = 0;
  private terminalBytes = 0;
  private peakInputBytes = 0;
  private inputRefusals = 0;
  private capacity?: { wait: Promise<void>; resume: () => void };
  private active = 0;
  private pending = new FairQueue<Task>();
  private replacements = new Map<string, Promise<boolean>>();
  private failures = new Map<string, unknown>();
  private recoveredTails = new Set<string>();
  private unpublishedReplacements = new Set<string>();
  private readonly descriptorBarriers = new Set<Promise<void>>();
  private logs = new Map<string, DurableLog>();
  private stopping = false;
  private readonly generation = new Generation();
  private closed?: Promise<boolean>;

  constructor(
    private readonly log: (line: string) => void,
    private readonly io: AppendIo = fileIo,
    private readonly maxPendingBytes = MAX_PENDING_BYTES,
    private readonly maxInputBytes = MAX_INCOMING_BYTES,
  ) {}

  /** Validates a recovered append log and removes only an interrupted final record. */
  recoverLog(file: string, visit: (record: unknown) => void, truncateTail = true): boolean {
    const name = path.resolve(file);
    if (this.stopping || this.logs.has(name) || this.replacements.has(name)) {
      throw new Error(`cannot recover ${name} while it has an active writer`);
    }
    return recoverFileLines(name, visit, () => {
      if (!truncateTail) throw new Error("a closed append segment has an incomplete record");
      this.recoveredTails.add(name);
    }, truncateTail);
  }

  openAppend(file: string, kind: string, options: AppendOptions = {}): DurableLog {
    file = path.resolve(file);
    if (this.stopping) throw new Error(`${kind}: persistence is stopping`);
    if (this.logs.has(file) || this.replacements.has(file)) throw new Error(`${kind}: file already has a writer`);
    if (this.failures.has(file)) throw this.failures.get(file);
    const found = fs.lstatSync(file, { throwIfNoEntry: false });
    if (found && !found.isFile()) throw new Error(`${kind}: expected a regular file at ${file}`);
    const append = fs.constants.O_WRONLY | fs.constants.O_APPEND;
    const fd = fs.openSync(file, found ? append : append | fs.constants.O_CREAT | fs.constants.O_EXCL, 0o600);
    const directories = [path.dirname(file), ...(options.ancestorDirectories ?? [])];
    const recoverExisting = found !== undefined && (options.recoverExisting === true || this.recoveredTails.has(file));
    const rotatedName = this.unpublishedReplacements.has(file);
    const log = new DurableLog(fd, file, kind, this, this.io, !found || recoverExisting || rotatedName ? directories : [],
      recoverExisting, rotatedName, this.generation, () => this.logs.delete(file), options.foreground === true);
    this.logs.set(file, log);
    return log;
  }

  reserve(bytes: number, generation = this.generation): boolean {
    if (!generation.current || this.stopping || this.bytes + bytes + WRITE_OVERHEAD > this.maxPendingBytes) return false;
    this.bytes += bytes + WRITE_OVERHEAD;
    return true;
  }

  fits(bytes: number): boolean {
    return bytes + WRITE_OVERHEAD <= this.maxPendingBytes;
  }

  published(file: string): void {
    this.unpublishedReplacements.delete(file);
  }

  assertWritable(kind: string): void {
    if (this.stopping) throw new Error(`${kind}: persistence is stopping`);
    this.generation.check(kind);
  }

  release(bytes: number): void {
    this.bytes -= bytes + WRITE_OVERHEAD;
    this.capacityChanged();
  }

  /** Input waiting for a writer has separate headroom so it cannot starve that writer. */
  fitsInput(bytes: number): boolean {
    return bytes <= this.maxInputBytes - this.readAheadLimit;
  }

  reserveInput(bytes: number): boolean {
    if (this.stopping || this.inputBytes + bytes > this.maxInputBytes - this.readAheadLimit) {
      this.inputRefusals++;
      return false;
    }
    this.inputBytes += bytes;
    this.measureInput();
    return true;
  }

  releaseInput(bytes: number): void {
    this.inputBytes -= bytes;
    this.capacityChanged();
  }

  private get readAheadLimit(): number {
    return Math.floor(this.maxInputBytes / 8);
  }

  private get terminalLimit(): number {
    return Math.floor(this.readAheadLimit / 8);
  }

  /** Covers events already decoded by a producer when the input gate tells it to pause. */
  reserveReadAhead(bytes: number, terminal = false): boolean {
    if (this.stopping) return false;
    if (terminal) {
      if (this.terminalBytes + bytes > this.terminalLimit) return false;
      this.terminalBytes += bytes;
    } else {
      if (this.readAheadBytes + bytes > this.readAheadLimit - this.terminalLimit) return false;
      this.readAheadBytes += bytes;
    }
    this.measureInput();
    return true;
  }

  releaseReadAhead(bytes: number, terminal = false): void {
    if (terminal) this.terminalBytes -= bytes;
    else this.readAheadBytes -= bytes;
    this.capacityChanged();
  }

  private get incomingTotal(): number { return this.inputBytes + this.readAheadBytes + this.terminalBytes; }

  private measureInput(): void { this.peakInputBytes = Math.max(this.peakInputBytes, this.incomingTotal); }

  get inputLoad(): { queued: number; writers: number; peak: number; refusals: number; slow: boolean } {
    return { queued: this.incomingTotal, writers: this.bytes, peak: this.peakInputBytes,
      refusals: this.inputRefusals, slow: this.inputIsSlow || this.bytes >= this.maxPendingBytes };
  }

  get inputIsSlow(): boolean {
    return this.incomingTotal >= this.maxInputBytes / 2;
  }

  async waitForInput(signal?: AbortSignal): Promise<void> {
    while (this.inputIsSlow && !this.stopping && !signal?.aborted) await this.waitForCapacity(signal);
  }

  waitForCapacity(signal?: AbortSignal): Promise<void> {
    if (this.stopping) return Promise.reject(new StorageBackpressure("persistence is stopping"));
    if (signal?.aborted) return Promise.resolve();
    if (!this.capacity) {
      let resume!: () => void;
      const wait = new Promise<void>((resolve) => { resume = resolve; });
      this.capacity = { wait, resume };
    }
    const pending = this.capacity.wait;
    if (!signal) return pending;
    return new Promise<void>((resolve) => {
      const done = () => { signal.removeEventListener("abort", done); resolve(); };
      signal.addEventListener("abort", done, { once: true });
      void pending.then(done);
    });
  }

  private capacityChanged(): void {
    this.capacity?.resume();
    this.capacity = undefined;
  }

  perform<T>(run: () => Promise<T>, foreground = false): Promise<T> {
    return new Promise((resolve, reject) => {
      this.pending.push({ run: async () => {
        try {
          resolve(await run());
        } catch (error) {
          reject(error);
        }
      } }, foreground);
      this.pump();
    });
  }

  /** The journal keeps its descriptor stable while this generation is queued. */
  syncOpenFile(fd: number, kind: string, publishDirectory?: string): Promise<void> {
    if (this.stopping) return Promise.reject(new Error(`${kind}: persistence is stopping`));
    return this.trackBarrier(this.perform(async () => {
      await measuredSync(kind, () => this.io.sync(fd));
      if (publishDirectory) await syncDir(publishDirectory);
    }));
  }

  private trackBarrier(synced: Promise<void>): Promise<void> {
    this.descriptorBarriers.add(synced);
    const remove = () => this.descriptorBarriers.delete(synced);
    void synced.then(remove, remove);
    return synced;
  }

  syncDirectory(dir: string): Promise<void> {
    this.assertWritable("directory publication");
    return this.trackBarrier(this.perform(() => syncDir(dir)));
  }

  /** Retains the home for admitted maintenance, including cleanup of its temporary file. */
  runMaintenance(job: () => Promise<void>): Promise<void> {
    this.assertWritable("storage maintenance");
    return this.trackBarrier(this.perform(job));
  }

  private pump(): void {
    while (this.active < MAX_RUNNING) {
      const task = this.pending.shift();
      if (!task) return;
      this.active++;
      void task.run().finally(() => {
        this.active--;
        this.pump();
      });
    }
  }

  failed(kind: string, error: unknown, file?: string): void {
    if (file !== undefined) this.failures.set(file, error);
    recordCount(`storage failure ${kind}`);
    try {
      this.log(`storage: ${kind}: ${(error as Error)?.message ?? error}`);
    } catch {
      // Reporting a failed disk must never prevent rejection of the affected waiters.
    }
  }

  /** Replacements of the same path finish in submission order, even when other files write. */
  replace(file: string, kind: string, data: string, durable = true, recoverable = false): Promise<void> {
    return this.submitReplacement(file, kind, data, durable, false, recoverable).then(() => {});
  }

  /** The caller owns its deferred input. Only active workers allocate an encoding buffer. */
  replaceStream(file: string, kind: string, parts: Exclude<Replacement, string>, durable = true): Promise<void> {
    return this.submitReplacement(file, kind, parts, durable, false).then(() => {});
  }

  /** Ledger recovery owns a separate immutable copy and verifies the primary before rewriting it. */
  replaceLedger(file: string, kind: string, parts: Iterable<string>): Promise<void> {
    return this.submitReplacement(file, kind, parts, true, false, true).then(() => {});
  }

  /** Publishes a bounded byte copy, then verifies the named file it wrote. */
  async copyVerified(source: string, file: string, kind: string, expectedBytes: bigint, prefixBytes = expectedBytes): Promise<string> {
    if (prefixBytes < 0n || prefixBytes > expectedBytes) throw new Error(`${kind}: invalid byte range for ${source}`);
    const from = createHash("sha256");
    await this.submitReplacement(file, kind, async function* (chunkBytes) {
      for await (const bytes of verifiedFileChunks(source, expectedBytes, chunkBytes, prefixBytes)) {
        from.update(bytes);
        yield bytes;
      }
    }, true, false);
    const expected = from.digest("hex");
    if (await checksumFile(file, prefixBytes) !== expected) throw new Error(`${kind}: copy of ${source} failed SHA-256 verification`);
    return expected;
  }

  /** Publication for call sites that still run synchronously, guarded by this owner's lifetime. */
  replaceSync(file: string, kind: string, data: string | Buffer, durable = true, ancestorDirectories: readonly string[] = [],
    bestEffort = false): void {
    file = path.resolve(file);
    this.assertWritable(kind);
    if (this.logs.has(file) || this.replacements.has(file)) throw new Error(`${kind}: file already has a writer`);
    if (this.failures.has(file)) throw this.failures.get(file);
    let installed = false;
    try {
      writeAtomic(file, data);
      installed = true;
      if (durable) {
        syncDirectory(path.dirname(file));
        for (const directory of ancestorDirectories) syncDirectory(directory);
        this.published(file);
      }
    } catch (error) {
      if (installed && durable && bestEffort) this.unpublishedReplacements.add(file);
      this.failed(kind, error, durable && !bestEffort ? file : undefined);
      throw installed && durable ? new UnknownPublication(file, error) : error;
    }
  }

  /** Optional pruning may keep the old inode. A renamed inode still owes publication. */
  rotateSnapshot(file: string, kind: string, parts: Iterable<string>): Promise<boolean> {
    return this.submitReplacement(file, kind, parts, true, true);
  }

  /** A replay writer yields its old descriptor only after the replacement inode is synced. */
  replaceReplay(file: string, parts: Iterable<string>, beforeRename: () => boolean): Promise<boolean> {
    return this.submitReplacement(file, "journal/rewrite", parts, true, false, true, beforeRename);
  }

  private submitReplacement(file: string, kind: string, data: Replacement, durable: boolean, maintenance: boolean,
    recoverable = false, beforeRename?: () => boolean): Promise<boolean> {
    file = path.resolve(file);
    if (this.stopping) return this.queueFull(kind);
    if (this.logs.has(file)) return Promise.reject(new Error(`${kind}: file already has an append writer`));
    if (this.failures.has(file)) return Promise.reject(this.failures.get(file));
    const materialized = typeof data === "string";
    const bytes = materialized ? Buffer.byteLength(data) : Math.max(6, Math.min(MAX_SNAPSHOT_CHUNK_BYTES, this.maxPendingBytes - WRITE_OVERHEAD));
    if (materialized && !this.fits(bytes)) {
      const error = new Error(`${kind}: replacement exceeds the persistence byte limit`);
      if (!maintenance) return Promise.reject(error);
      this.failed(kind, error);
      return Promise.resolve(false);
    }
    if (maintenance && !this.reserve(bytes)) {
      this.failed(kind, new Error("prune deferred while the persistence queue is full or stopping"));
      return Promise.resolve(false);
    }
    const inputCharge = materialized && !maintenance && !this.reserve(bytes) ? bytes + WRITE_OVERHEAD : 0;
    if (inputCharge && !this.reserveInput(inputCharge)) return this.queueFull(kind);
    const previous = this.replacements.get(file) ?? Promise.resolve();
    const done = previous.catch(() => {}).then(() => this.perform(() =>
      this.writeReplacement(file, kind, data, bytes, durable, maintenance, recoverable, beforeRename))).finally(() => {
      if (inputCharge) this.releaseInput(inputCharge);
      else if (materialized || maintenance) this.release(bytes);
      if (this.replacements.get(file) === done) this.replacements.delete(file);
    });
    this.replacements.set(file, done);
    return done;
  }

  private async writeReplacement(file: string, kind: string, data: Replacement, bytes: number,
    durable: boolean, maintenance: boolean, recoverable: boolean, beforeRename?: () => boolean): Promise<boolean> {
    this.generation.check(kind);
    if (this.failures.has(file)) throw this.failures.get(file);
    const started = performance.now();
    const dir = path.dirname(file);
    // Replay recovery already removes this reserved name under the home claim.
    const temp = beforeRename ? `${file}.tmp` : `${file}.tmp-${process.pid}-${randomBytes(4).toString("hex")}`;
    let installed = false;
    try {
      const handle = await fs.promises.open(temp, "wx", 0o600).catch(async (error: NodeJS.ErrnoException) => {
        // The reserved name left by an attempt whose cleanup failed (Windows: a scanner held
        // it): rewrites of one file run one at a time, so it is stale. Without this, every
        // later rewrite of that file failed until a restart.
        if (!beforeRename || error.code !== "EEXIST") throw error;
        await fs.promises.rm(temp, { force: true });
        return fs.promises.open(temp, "wx", 0o600);
      });
      try {
        const chunks = typeof data === "string" ? [Buffer.from(data)] : typeof data === "function" ? data(bytes) : encodeChunks(data, bytes);
        for await (const chunk of chunks) {
          await completeWrite(chunk, remaining => handle.write(remaining).then(({ bytesWritten }) => bytesWritten), file);
        }
        if (durable) await measuredSync(kind, () => handle.sync());
      } finally {
        await handle.close();
      }
      if (beforeRename) {
        this.generation.check(kind);
        if (!beforeRename()) return false;
      }
      try {
        await renameReplacing(temp, file);
      } catch (error) {
        // A failed reply can follow a successful rename. Only a verified
        // surviving temp name proves the destination was left untouched.
        const stillTemporary = await fs.promises.lstat(temp).then(() => true, () => false);
        if (durable && !stillTemporary) {
          installed = true;
          this.unpublishedReplacements.add(file);
        }
        throw error;
      }
      installed = true;
      if (durable) {
        this.recoveredTails.delete(file);
        this.unpublishedReplacements.add(file);
        await syncDir(dir);
        this.published(file);
      }
      return true;
    } catch (error) {
      if (maintenance) {
        this.failed(kind, new Error(`prune ${installed ? "awaits directory publication" : "deferred"}: ${(error as Error).message}`));
        return installed;
      }
      this.failed(kind, error, durable && !recoverable ? file : undefined);
      throw installed && durable ? new UnknownPublication(file, error) : error;
    } finally {
      await fs.promises.rm(temp, { force: true }).catch(() => {});
      recordTime(`async replace ${kind}`, started);
    }
  }

  queueFull(kind: string): Promise<never> {
    return Promise.reject(this.fullError(kind));
  }

  fullError(kind: string): StorageBackpressure {
    recordCount(`storage queue rejected ${kind}`);
    return new StorageBackpressure(`${kind}: persistence queue is full or stopping`);
  }

  close(seal?: { file: string; contents: (sealed: boolean) => string }): Promise<boolean> {
    this.stopping = true;
    this.capacityChanged();
    return this.closed ??= (async () => {
      const logs = Promise.all([...this.logs.values()].map((log) => log.close()));
      const replacements = Promise.allSettled(this.replacements.values());
      const barriers = Promise.allSettled(this.descriptorBarriers);
      try {
        const [sealed] = await Promise.all([logs, replacements, barriers]);
        const clean = sealed.every(Boolean) && this.failures.size === 0 && this.unpublishedReplacements.size === 0;
        // With all other admission fenced, this is the final write of the owned generation.
        if (seal) {
          const contents = seal.contents(clean);
          const bytes = Buffer.byteLength(contents);
          if (!this.fits(bytes)) throw new Error("state.json: seal exceeds the persistence byte limit");
          await this.writeReplacement(path.resolve(seal.file), "state.json", contents, bytes, true, false, false);
        }
        return clean;
      } finally {
        this.generation.end();
      }
    })();
  }
}

export async function checksumFile(file: string, size: bigint): Promise<string> {
  const sha = createHash("sha256");
  for await (const chunk of verifiedFileChunks(file, size, MAX_SNAPSHOT_CHUNK_BYTES)) sha.update(chunk);
  return sha.digest("hex");
}

async function* verifiedFileChunks(file: string, expectedBytes: bigint, chunkBytes: number,
  prefixBytes = expectedBytes): AsyncGenerator<Buffer> {
  const before = await fs.promises.lstat(file, { bigint: true });
  const sameFile = (found: fs.BigIntStats) => found.isFile() && found.size === expectedBytes
    && found.dev === before.dev && found.ino === before.ino && found.mtimeNs === before.mtimeNs && found.ctimeNs === before.ctimeNs;
  if (!sameFile(before)) throw new Error(`cannot copy ${file}: size or type changed`);
  const handle = await fs.promises.open(file, "r");
  try {
    if (!sameFile(await handle.stat({ bigint: true }))) throw new Error(`cannot copy ${file}: opened a different file`);
    const buffer = Buffer.allocUnsafe(chunkBytes);
    for (let remaining = prefixBytes; remaining > 0n;) {
      const count = remaining < BigInt(chunkBytes) ? Number(remaining) : chunkBytes;
      const { bytesRead } = await handle.read(buffer, 0, count, null);
      if (bytesRead !== count) throw new Error(`cannot copy ${file}: short read`);
      remaining -= BigInt(bytesRead);
      yield buffer.subarray(0, bytesRead);
    }
    if (!sameFile(await fs.promises.lstat(file, { bigint: true }))) throw new Error(`cannot copy ${file}: file changed during read`);
  } finally {
    await handle.close();
  }
}

function* encodeChunks(parts: Iterable<string>, maxBytes: number): Generator<Buffer> {
  // A UTF-16 code unit takes up to three UTF-8 bytes. Keep a surrogate pair together.
  const width = Math.floor(maxBytes / 3);
  for (const part of parts) {
    for (let offset = 0; offset < part.length;) {
      let end = Math.min(part.length, offset + width);
      const last = part.charCodeAt(end - 1);
      if (end < part.length && last >= 0xd800 && last <= 0xdbff) end--;
      yield Buffer.from(part.slice(offset, end));
      offset = end;
    }
  }
}

interface Write {
  bytes: Buffer;
  queuedAt: number;
  resolve(): void;
  reject(error: unknown): void;
}

export class DurableLog {
  private pending: Write[] = [];
  private scheduled = false;
  private busy = false;
  private closing = false;
  private failure?: { error: unknown };
  private drained?: () => void;
  private closed?: Promise<boolean>;
  readonly ready: Promise<void>;

  constructor(
    private readonly fd: number,
    private readonly file: string,
    private readonly kind: string,
    private readonly owner: Persistence,
    private readonly io: AppendIo,
    private directories: readonly string[],
    recoverExisting: boolean,
    private readonly sealNameOnClose: boolean,
    private readonly generation: Generation,
    private readonly onClose: () => void,
    private readonly foreground: boolean,
  ) {
    this.ready = recoverExisting ? owner.perform(() => this.barrier(), this.foreground).catch((error: unknown) => {
      this.fence(error);
      throw error;
    }) : Promise.resolve();
    void this.ready.catch(() => {});
  }

  append(data: string): Promise<void> {
    try { return this.enqueue(data); }
    catch (error) { return Promise.reject(error); }
  }

  /** Throws on admission failure before a caller reserves semantic state for this append. */
  enqueue(data: string, admit?: () => void): Promise<void> {
    if (this.failure) throw this.failure.error;
    if (this.closing) throw new Error(`${this.kind}: log is closed`);
    const size = Buffer.byteLength(data);
    if (!this.owner.reserve(size, this.generation)) throw this.owner.fullError(this.kind);
    let bytes: Buffer;
    try {
      bytes = Buffer.from(data);
      admit?.();
    } catch (error) {
      this.owner.release(size);
      throw error;
    }
    return new Promise((resolve, reject) => {
      this.pending.push({ bytes, resolve, reject, queuedAt: performance.now() });
      this.schedule();
    });
  }

  private schedule(): void {
    if (this.scheduled || this.busy) return;
    this.scheduled = true;
    setImmediate(() => {
      this.scheduled = false;
      void this.flush();
    });
  }

  private async flush(): Promise<void> {
    this.busy = true;
    const batch = this.takeBatch();
    try {
      await this.ready;
      await this.owner.perform(async () => {
        recordTime(`persist queue ${this.kind}`, batch[0]!.queuedAt);
        const bytes = batch.length === 1 ? batch[0]!.bytes : Buffer.concat(batch.map((write) => write.bytes));
        await completeWrite(bytes, (rest) => this.io.append(this.fd, rest), this.file);
        await this.barrier();
      }, this.foreground);
      for (const write of batch) {
        this.owner.release(write.bytes.length);
        write.resolve();
      }
    } catch (error) {
      this.fence(error);
      for (const write of [...batch, ...this.pending]) {
        this.owner.release(write.bytes.length);
        write.reject(error);
      }
      this.pending = [];
    } finally {
      this.busy = false;
      if (this.pending.length) this.schedule();
      else this.drained?.();
    }
  }

  private takeBatch(): Write[] {
    let count = 1;
    let bytes = this.pending[0]!.bytes.length;
    while (count < this.pending.length && count < MAX_BATCH_RECORDS) {
      const next = this.pending[count]!.bytes.length;
      if (bytes + next > MAX_BATCH_BYTES) break;
      bytes += next;
      count++;
    }
    return this.pending.splice(0, count);
  }

  private async barrier(): Promise<void> {
    await measuredSync(this.kind, () => this.io.sync(this.fd), this.foreground);
    for (const dir of this.directories) await syncDir(dir, this.foreground);
    this.directories = [];
    this.owner.published(this.file);
  }

  private fence(error: unknown): void {
    if (this.failure) return;
    this.failure = { error };
    this.owner.failed(this.kind, error, this.file);
  }

  close(): Promise<boolean> {
    this.closing = true;
    return this.closed ??= this.ready.catch(() => {}).then(() => new Promise<void>((resolve) => {
      if (this.busy || this.scheduled) this.drained = resolve;
      else resolve();
    })).then(async () => {
      if (this.sealNameOnClose && this.directories.length && !this.failure) {
        try {
          await this.owner.perform(() => this.barrier());
        } catch (error) {
          this.fence(error);
        }
      }
    }).then(() => new Promise<boolean>((resolve) => {
      fs.close(this.fd, (error) => {
        if (error) this.fence(error);
        this.onClose();
        resolve(!this.failure);
      });
    }));
  }
}

async function completeWrite(bytes: Buffer, write: (remaining: Buffer) => Promise<number>, file: string): Promise<void> {
  let offset = 0;
  while (offset < bytes.length) {
    const written = await write(bytes.subarray(offset));
    if (written <= 0 || written > bytes.length - offset) throw new Error(`write to ${file} made invalid progress at byte ${offset}`);
    offset += written;
  }
}

async function measuredSync(kind: string, sync: () => Promise<void>, foreground = false): Promise<void> {
  if (fsyncsRunning < FSYNC_SLOTS) {
    fsyncsRunning++;
  } else {
    const queued = performance.now();
    await new Promise<void>(resume => { waitingForSync.push(resume, foreground); });
    recordTime("persist fsync queue", queued);
  }
  const started = performance.now();
  try {
    await sync();
  } finally {
    recordTime(`async fsync ${kind}`, started);
    const next = waitingForSync.shift();
    if (next) next();
    else fsyncsRunning--;
  }
}

async function syncDir(dir: string, foreground = false): Promise<void> {
  if (process.platform === "win32") return; // Node cannot open a Windows directory for fsync.
  const handle = await fs.promises.open(dir, "r");
  try {
    await measuredSync("directory", () => handle.sync(), foreground);
  } finally {
    await handle.close();
  }
}

async function renameReplacing(from: string, to: string): Promise<void> {
  const waits = [10, 20, 40, 80];
  for (let attempt = 0; ; attempt++) {
    try {
      await fsio.rename(from, to);
      return;
    } catch (error) {
      const code = (error as NodeJS.ErrnoException).code;
      if ((code !== "EPERM" && code !== "EBUSY" && code !== "EACCES") || attempt === waits.length) throw error;
      await new Promise((resolve) => setTimeout(resolve, waits[attempt]));
    }
  }
}
