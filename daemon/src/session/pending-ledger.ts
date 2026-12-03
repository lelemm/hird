// Primary arrays stay compatible with earlier daemons. During an outage each
// change is committed in its own immutable segment beside the unreadable data.

import { closeSync, fsyncSync, readdirSync, unlinkSync } from "node:fs";
import { basename, dirname, join } from "node:path";
import { fsio, randomId, readJson, writeJsonAtomic } from "../util/fsx.js";

export class PendingWriteUncertain extends Error {}

export class PendingLedger<Entry> {
  private readonly witness: string;
  private readonly prefix: string;
  private sequence = 0;
  private unknown = false;
  private blocked: string | undefined;

  constructor(
    private readonly file: string,
    private readonly valid: (entry: unknown) => entry is Entry,
    private readonly key: (entry: Entry) => string,
    private readonly identity: (entry: Entry) => string = key,
    private readonly overlay: (previous: Entry, current: Entry) => Entry = (_previous, current) => current,
  ) {
    this.witness = `${file}.pending-recovery`;
    this.prefix = basename(this.witness) + ".";
  }

  get isUnknown(): boolean { return this.unknown; }

  private read(file: string): Entry[] | undefined {
    const entries = readJson<unknown>(file);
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

  private syncDirectory(): void {
    if (process.platform === "win32") return;
    const directory = fsio.openSync(dirname(this.file), "r");
    try { fsyncSync(directory); } finally { closeSync(directory); }
  }

  private write(file: string, entries: Entry[]): void {
    try {
      writeJsonAtomic(file, entries);
    } catch (error) {
      let observed: unknown;
      try { observed = readJson(file); }
      catch { throw new PendingWriteUncertain(`Could not verify the write to ${file}.`); }
      if (JSON.stringify(observed) !== JSON.stringify(entries)) throw error;
      // A reported rename failure can still have published the intended bytes.
    }
    try { this.syncDirectory(); }
    catch { throw new PendingWriteUncertain(`Could not confirm that the write to ${file} reached storage.`); }
  }

  private segments(): string[] {
    let names: string[];
    try { names = readdirSync(dirname(this.file)); }
    catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return [];
      throw error;
    }
    const segments: string[] = [];
    for (const name of names.sort()) {
      if (!name.startsWith(this.prefix)) continue;
      const suffix = name.slice(this.prefix.length);
      if (!/^\d{16}-[a-zA-Z0-9_-]+\.json$/.test(suffix)) continue;
      this.sequence = Math.max(this.sequence, Number(suffix.slice(0, 16)));
      segments.push(join(dirname(this.file), name));
    }
    return segments;
  }

  private stage(changes: Entry[]): void {
    const sequence = String(++this.sequence).padStart(16, "0");
    const file = join(dirname(this.file), this.prefix + sequence + "-" + randomId("") + ".json");
    this.write(file, changes);
  }

  private recover(allowWitness: boolean): Entry[] {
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
    try {
      // Discover names before reading old content so new segments follow all
      // existing generations, including one with unreadable bytes.
      const segments = this.segments();
      const base = read(this.file);
      const old = read(this.witness);
      if (old !== undefined) files.push(this.witness);
      if (base !== undefined) consistent = this.merge(entries, base) && consistent;
      if (old !== undefined) consistent = this.merge(entries, old) && consistent;
      for (const segment of segments) {
        const more = read(segment);
        files.push(segment);
        if (more === undefined) this.blocked ??= segment;
        else consistent = this.merge(entries, more) && consistent;
      }
      const recovered = [...entries.values()];
      if (this.blocked || !consistent) {
        if (allowWitness && this.blocked === this.file && !files.length) this.stage([]);
        return recovered;
      }
      if (files.length) {
        if (base === undefined) {
          // A segment is evidence of a ledger whose original contents are owed.
          this.blocked = this.file;
          return recovered;
        }
        this.write(this.file, recovered);
        // Retire an ordered prefix so the tail still replays idempotently if
        // recovery stops between removing two files.
        for (const file of files) {
          unlinkSync(file);
          this.syncDirectory();
        }
      } else if (confirming && base !== undefined) {
        // A previous rename without a directory acknowledgement can only be
        // reconciled after the current contents have reached stable storage.
        this.syncDirectory();
      }
      this.unknown = false;
    } catch { /* The original and any surviving segments still own recovery. */ }
    return [...entries.values()];
  }

  load(): Entry[] { return this.recover(true); }

  save(current: Entry[], changes: Entry[]): Entry[] | undefined {
    if (!this.unknown) {
      try { this.write(this.file, current); }
      catch (error) {
        if (error instanceof PendingWriteUncertain) this.unknown = true;
        throw error;
      }
      return undefined;
    }
    this.stage(changes);
    // During a long outage, avoid rereading the other segments while a known
    // unreadable component still prevents a complete merge.
    if (this.blocked) {
      try { if (this.read(this.blocked) === undefined) return undefined; }
      catch { return undefined; }
    }
    const combined = this.recover(false);
    return this.unknown ? undefined : combined;
  }
}
