// Keep a readable recovery buffer beside a primary ledger we could not read.
// Primary arrays stay compatible with earlier daemons.

import { closeSync, fsyncSync, openSync, unlinkSync } from "node:fs";
import { dirname } from "node:path";
import { readJson, writeJsonAtomic } from "../util/fsx.js";

export class PendingLedger<Entry> {
  private readonly buffer: string;
  private unknown = false;

  constructor(
    private readonly file: string,
    private readonly valid: (entry: unknown) => entry is Entry,
    private readonly key: (entry: Entry) => string,
    private readonly identity: (entry: Entry) => string = key,
    private readonly overlay: (previous: Entry, current: Entry) => Entry = (_previous, current) => current,
  ) {
    this.buffer = `${file}.pending-recovery`;
  }

  get isUnknown(): boolean { return this.unknown; }

  private read(file: string): Entry[] | undefined {
    const entries = readJson<unknown>(file);
    if (entries === undefined) return undefined;
    if (!Array.isArray(entries) || !entries.every(this.valid)) throw new Error(`Invalid pending-work ledger: ${file}`);
    return entries;
  }

  private merge(base: Entry[], incoming: Entry[]): Entry[] {
    const entries = new Map<string, Entry>();
    for (const entry of [...base, ...incoming]) {
      const key = this.key(entry);
      const previous = entries.get(key);
      if (previous && this.identity(previous) !== this.identity(entry)) {
        throw new Error(`Conflicting pending-work ledger entries: ${this.file}`);
      }
      entries.set(key, previous ? this.overlay(previous, entry) : entry);
    }
    return [...entries.values()];
  }

  private syncDirectory(): void {
    if (process.platform === "win32") return;
    const directory = openSync(dirname(this.file), "r");
    try { fsyncSync(directory); } finally { closeSync(directory); }
  }

  private writeBuffer(entries: Entry[]): void {
    writeJsonAtomic(this.buffer, entries);
    this.syncDirectory();
  }

  /** Publish a successful merge before retiring its recovery witness. A crash
   * between the two is safe: merging is idempotent, and queue removals and
   * dispatch stay fenced while a buffer is outstanding. */
  private combine(base: Entry[], buffered: Entry[]): Entry[] {
    const combined = this.merge(base, buffered);
    writeJsonAtomic(this.file, combined);
    this.syncDirectory();
    unlinkSync(this.buffer);
    this.syncDirectory();
    this.unknown = false;
    return combined;
  }

  load(): Entry[] {
    let base: Entry[] | undefined;
    let buffered: Entry[] | undefined;
    let baseRead = false;
    this.unknown = true;
    try {
      base = this.read(this.file);
      baseRead = true;
    } catch { /* An unreadable primary is not an empty ledger. */ }
    try {
      buffered = this.read(this.buffer);
      if (!baseRead) {
        // The empty witness distinguishes an absent ledger from the loss
        // of one the daemon previously could not read.
        if (!buffered) this.writeBuffer([]);
      } else if (buffered === undefined) {
        this.unknown = false;
      } else if (base !== undefined) {
        return this.combine(base, buffered);
      }
    } catch { /* Preserve both files and keep reporting the unknown scope. */ }
    // Continue serving readable pending work while the unknown part stays fenced.
    try { return this.merge(base ?? [], buffered ?? []); }
    catch { return buffered ?? base ?? []; }
  }

  /** A buffered write is durable even when the primary still cannot be merged. */
  save(current: Entry[]): Entry[] | undefined {
    if (!this.unknown) {
      writeJsonAtomic(this.file, current);
      return undefined;
    }
    const buffered = this.read(this.buffer) ?? [];
    // Key by incarnation while buffering. If a native id was reused across
    // a restart, neither version is overwritten or merged automatically.
    const changes = new Map([...buffered, ...current].map((entry) => [this.identity(entry), entry]));
    const saved = [...changes.values()];
    this.writeBuffer(saved);
    try {
      const base = this.read(this.file);
      if (base !== undefined) return this.combine(base, saved);
    } catch { /* The buffer is the durable copy until the primary can be read. */ }
    return undefined;
  }
}
