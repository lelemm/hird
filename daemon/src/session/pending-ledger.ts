// Primary arrays stay compatible with earlier daemons. Requests are admitted
// through immutable recovery segments. Queued writes stage when recovering.

import { closeSync, fsyncSync, promises, readdirSync, unlinkSync } from "node:fs";
import { basename, dirname, join } from "node:path";
import { fsio, randomId, writeJsonAtomic } from "../util/fsx.js";
import { recoveryJson } from "../util/recovery.js";
import { type Persistence, StorageBackpressure, UnknownPublication } from "../util/persist.js";

export class PendingWriteUncertain extends Error {}

export class PendingLedger<Entry> {
  private readonly witness: string;
  private readonly prefix: string;
  private sequence = 0;
  private primarySeen = false;
  private primaryWasEmpty = false;
  private spilled = false;
  private unknown = false;
  private blocked: string | undefined;

  constructor(
    private readonly file: string,
    private readonly valid: (entry: unknown) => entry is Entry,
    private readonly key: (entry: Entry) => string,
    private readonly identity: (entry: Entry) => string = key,
    private readonly overlay: (previous: Entry, current: Entry) => Entry = (_previous, current) => current,
    private readonly spillDirectory?: string,
    private readonly requireOwner = () => {},
  ) {
    this.witness = `${file}.pending-recovery`;
    this.prefix = basename(this.witness) + ".";
  }

  get isUnknown(): boolean { return this.unknown; }
  get hasSpill(): boolean { return this.spilled; }

  private read(file: string): Entry[] | undefined {
    const entries = recoveryJson<unknown>(file);
    if (entries === undefined) return undefined;
    if (!Array.isArray(entries) || !entries.every(this.valid)) throw new Error(`Invalid pending-work ledger: ${file}`);
    return entries;
  }

  private merge(entries: Map<string, Entry>, incoming: Entry[]): boolean {
    let consistent = true;
    for (const entry of incoming) {
      const key = this.key(entry);
      const previous = entries.get(key);
      if (previous && this.identity(previous) !== this.identity(entry)) {
        consistent = false;
        continue;
      }
      entries.set(key, previous ? this.overlay(previous, entry) : entry);
    }
    return consistent;
  }

  private syncDirectory(file: string): void {
    this.requireOwner();
    if (process.platform === "win32") return;
    const directory = fsio.openSync(dirname(file), "r");
    try { fsyncSync(directory); } finally { closeSync(directory); }
  }

  private write(file: string, entries: Entry[]): void {
    this.requireOwner();
    try {
      writeJsonAtomic(file, entries);
    } catch (error) {
      let observed: unknown;
      try { observed = recoveryJson(file); }
      catch { throw new PendingWriteUncertain(`Could not verify the write to ${file}.`); }
      if (JSON.stringify(observed) !== JSON.stringify(entries)) throw error;
      // A reported rename failure can still have published the intended bytes.
    }
    try { this.syncDirectory(file); }
    catch { throw new PendingWriteUncertain(`Could not confirm that the write to ${file} reached storage.`); }
  }

  private segments(directory: string): string[] {
    let names: string[];
    try { names = readdirSync(directory); }
    catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return [];
      throw error;
    }
    const segments: string[] = [];
    for (const name of names.sort()) {
      if (!name.startsWith(this.prefix)) continue;
      const suffix = name.slice(this.prefix.length);
      if (!/^\d{16}-[a-zA-Z0-9_-]+(?:\.initial)?\.json$/.test(suffix)) continue;
      this.sequence = Math.max(this.sequence, Number(suffix.slice(0, 16)));
      segments.push(join(directory, name));
    }
    return segments;
  }

  private nextSegment(initializesPrimary: boolean, directory = dirname(this.file)): string {
    const sequence = String(++this.sequence).padStart(16, "0");
    // This segment can reconstruct a primary whose absence was verified before
    // its first request. Other segments still depend on the older primary.
    const suffix = initializesPrimary ? ".initial.json" : ".json";
    return join(directory, this.prefix + sequence + "-" + randomId("") + suffix);
  }

  private stage(changes: Entry[], initializesPrimary = false, directory = dirname(this.file)): void {
    this.write(this.nextSegment(initializesPrimary, directory), changes);
  }

  private recover(
    allowWitness: boolean, onStaged = (entry: Entry) => entry, admit?: Entry,
  ): { entries: Entry[]; installed: boolean } {
    const confirming = this.unknown;
    this.unknown = true;
    this.blocked = undefined;
    const read = (file: string) => {
      try { return this.read(file); }
      catch {
        this.blocked ??= file;
        return undefined;
      }
    };
    const files: string[] = [];
    const entries = new Map<string, Entry>();
    let consistent = true;
    let installed = false;
    try {
      // Discover names before reading old content so new segments follow all
      // existing generations, including one with unreadable bytes.
      const spill = this.spillDirectory ? this.segments(this.spillDirectory) : [];
      this.spilled = spill.length > 0;
      const segments = [...this.segments(dirname(this.file)), ...spill]
        .sort((a, b) => {
          const left = basename(a);
          const right = basename(b);
          return left === right ? 0 : left < right ? -1 : 1;
        });
      const base = read(this.file);
      if (base === undefined && this.primarySeen) this.blocked ??= this.file;
      this.primarySeen ||= base !== undefined;
      const old = read(this.witness);
      if (old !== undefined) files.push(this.witness);
      if (base !== undefined) consistent = this.merge(entries, base) && consistent;
      if (old !== undefined) consistent = this.merge(entries, old) && consistent;
      for (const segment of segments) {
        const more = read(segment);
        files.push(segment);
        if (more === undefined) this.blocked ??= segment;
        else consistent = this.merge(entries, more.map(onStaged)) && consistent;
      }
      if (admit !== undefined) consistent = this.merge(entries, [admit]) && consistent;
      const recovered = [...entries.values()];
      if (this.blocked || !consistent) {
        if (allowWitness && this.blocked === this.file && !files.length) this.stage([]);
        return { entries: recovered, installed };
      }
      if (files.length || admit !== undefined) {
        const initializesPrimary = !this.primarySeen && old === undefined &&
          (segments[0]?.endsWith(".initial.json") || (!files.length && this.primaryWasEmpty));
        if (base === undefined && !initializesPrimary) {
          // Without recorded evidence of an empty origin, the older primary
          // must be recovered before we can authorize writes or retention.
          this.blocked = this.file;
          return { entries: recovered, installed };
        }
        this.write(this.file, recovered);
        installed = true;
        this.primarySeen = true;
        // Retire an ordered prefix so the tail still replays idempotently if
        // recovery stops between removing two files.
        for (const file of files) {
          this.requireOwner();
          unlinkSync(file);
          this.syncDirectory(file);
        }
        this.spilled = false;
      } else if (confirming && base !== undefined) {
        // A previous rename without a directory acknowledgement can only be
        // reconciled after the current contents have reached stable storage.
        this.syncDirectory(this.file);
      }
      this.unknown = false;
    } catch { /* The original and any surviving segments still own recovery. */ }
    return { entries: [...entries.values()], installed };
  }

  load(onStaged?: (entry: Entry) => Entry): Entry[] { return this.recover(true, onStaged).entries; }

  retryRecovery(): Entry[] {
    return this.recover(false).entries;
  }

  /** A native request has already arrived. Commit the full change before any
   * primary replacement, so a held file cannot prevent acknowledgement. */
  record(change: Entry, onPrimaryFallback = (entry: Entry) => entry): Entry[] | undefined {
    if (!this.unknown && !this.primarySeen) {
      try {
        this.primarySeen = this.read(this.file) !== undefined;
        this.primaryWasEmpty = !this.primarySeen;
      } catch {
        this.blocked = this.file;
      }
    }
    this.unknown = true;
    try {
      return this.saveStaged([change], !this.primarySeen && this.primaryWasEmpty);
    } catch (error) {
      // If a segment may have landed, reconcile it by identity alongside the
      // incoming record. The primary is writable only after all evidence reads.
      const recovered = this.recover(false, undefined, onPrimaryFallback(change));
      if (recovered.installed) return recovered.entries;
      throw error;
    }
  }

  /** The request edit lane owns the primary until its durable segment has been retired. */
  async recordAsync(change: Entry, snapshot: Iterable<string>, owner: Persistence, onPrimaryFallback: (entry: Entry) => Entry): Promise<Entry[] | undefined> {
    if (this.unknown) return this.record(change, onPrimaryFallback);
    if (!this.primarySeen) {
      try {
        this.primarySeen = this.read(this.file) !== undefined;
        this.primaryWasEmpty = !this.primarySeen;
      } catch {
        return this.record(change, onPrimaryFallback);
      }
    }
    const segment = this.nextSegment(!this.primarySeen && this.primaryWasEmpty);
    try {
      await owner.replaceLedger(segment, "thread/request recovery segment", [`${JSON.stringify([change])}\n`]);
    } catch (error) {
      if (error instanceof StorageBackpressure) throw error;
      const recovered = this.recover(false, undefined, onPrimaryFallback(change));
      if (recovered.installed) return recovered.entries;
      throw error;
    }
    try {
      await owner.replaceLedger(this.file, "thread/requests.json", snapshot);
      this.primarySeen = true;
      await owner.runMaintenance(() => promises.unlink(segment));
      await owner.syncDirectory(dirname(segment));
      this.unknown = false;
    } catch {
      // Recovery sees the same change in the durable segment even if publication of
      // the primary or retirement of the segment could not be confirmed.
      this.unknown = true;
    }
    return undefined;
  }

  /** Retain an unavoidable provider event independently of the ledger paths. */
  spill(change: Entry): void {
    if (!this.spillDirectory) throw new Error("No fallback directory for this ledger");
    this.unknown = true;
    this.stage([change], !this.primarySeen && this.primaryWasEmpty, this.spillDirectory);
    this.spilled = true;
  }

  async saveAsync(current: readonly Entry[], additions: Entry[] | undefined, owner: Persistence): Promise<Entry[] | undefined> {
    if (this.unknown) {
      if (!additions) throw new PendingWriteUncertain(`Could not reconcile the queued work in ${this.file}.`);
      const recovered = this.saveStaged(additions);
      if (!this.unknown) owner.published(this.file);
      return recovered;
    }
    try {
      await owner.replaceLedger(this.file, "thread/queue.json", serializeEntries(current));
      this.primarySeen = true;
    } catch (error) {
      if (error instanceof UnknownPublication) {
        this.primarySeen = true;
        this.unknown = true;
        throw new PendingWriteUncertain(error.message);
      }
      throw error;
    }
    return undefined;
  }

  private saveStaged(changes: Entry[], initializesPrimary = false): Entry[] | undefined {
    this.stage(changes, initializesPrimary);
    // During a long outage, avoid rereading the other segments while a known
    // unreadable component still prevents a complete merge.
    if (this.blocked) {
      try { if (this.read(this.blocked) === undefined) return undefined; }
      catch { return undefined; }
    }
    const combined = this.recover(false);
    return this.unknown ? undefined : combined.entries;
  }
}

function* serializeEntries<Entry>(entries: readonly Entry[]): Generator<string> {
  yield "[";
  let separator = "";
  for (const entry of entries) {
    yield separator + JSON.stringify(entry);
    separator = ",";
  }
  yield "]\n";
}
