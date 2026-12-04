// The per-thread journal (docs/03-protocol.md#journal-and-replay).
//
// An append-only JSON-lines file of events with `(epoch, seq)` positions, kept in memory as
// well (it is bounded by the ceiling). Events are appended whether or not a client is
// attached. Completed items' delta runs are compacted into one `itemUpdated` covering the run
// (`throughSeq`); events at or below the lowest acknowledged position are trimmed; a size
// ceiling trims the oldest as a last resort. A corrupt journal is started afresh in a new
// epoch, so clients holding the old epoch get a `reset`.
//
// Compaction and trimming rewrite the file (temp file, then rename over it). They are
// optimisations: a rewrite that fails is logged and leaves the journal whole and as it was, and
// it never throws into the caller (a turn's completion, an acknowledgement, an append).

import * as fs from "node:fs";
import * as path from "node:path";
import type { Item, ThreadEvent } from "../protocol/generated/types.js";
import { applyDelta, clone, eventItemId } from "./items.js";
import { ensureDir, fsio, readJson, removeQuietly, renameReplacing, syncDirectory, writeJsonAtomic } from "../util/fsx.js";

/** Who the event concerns for per-client rendering (control is relative to the receiver). */
export interface EntryMeta {
  /** The client key driving the thread, for `controlChanged`. */
  driver?: string | null;
  /** Another program holds the thread, for `controlChanged`. */
  external?: boolean;
}

export interface JournalEntry {
  seq: number;
  /** Last sequence number this entry covers (compacted runs); `seq` when absent. */
  through?: number;
  event: ThreadEvent;
  meta?: EntryMeta;
}

export type WakeNotice = Extract<Item, { kind: "notice" }>;

interface WakeHistory {
  item: WakeNotice;
  endedAt?: string;
}

export function lastSeqOf(e: JournalEntry): number {
  return e.through ?? e.seq;
}

interface MetaFile {
  epoch: number;
  headSeq: number;
  trimmedThrough: number;
  /** The journal holds the thread's whole life (nothing trimmed, started at creation). */
  complete: boolean;
  acks: Record<string, { seq: number; at: number }>;
}

export interface JournalOptions {
  /** Per-thread size cap in bytes; the oldest events are trimmed beyond it. */
  ceilingBytes: number;
  /** A client not seen for this long no longer holds the journal back. */
  ackRetentionMs: number;
  /** After a rewrite fails, the next one is not tried for this long. */
  rewriteRetryMs?: number;
  /** Where a failed rewrite is reported (once until one succeeds again). */
  log?: (line: string) => void;
}

export const DEFAULT_JOURNAL_OPTIONS: JournalOptions = {
  ceilingBytes: 8 * 1024 * 1024,
  ackRetentionMs: 7 * 24 * 3600 * 1000,
  rewriteRetryMs: 10_000,
};

export class Journal {
  private meta: MetaFile;
  private list: JournalEntry[] = [];
  private sizes: number[] = [];
  private bytes = 0;
  private fd: number | null = null;
  private readonly eventsFile: string;
  private readonly fallbackFile: string;
  private usingFallback = false;
  private retryAppend: ReturnType<typeof setTimeout> | undefined;
  private readonly metaFile: string;
  private readonly wakeFile: string;
  private wakes?: Map<string, WakeHistory>;
  private listeners = new Set<(entry: JournalEntry) => void>();
  /** No rewrite is tried before this time (one failed recently). */
  private rewriteRetryAt = 0;
  private rewriteFailing = false;
  private closed = false;

  private constructor(
    readonly dir: string,
    private readonly opts: JournalOptions,
    meta: MetaFile,
  ) {
    this.meta = meta;
    this.eventsFile = path.join(dir, "events.jsonl");
    this.fallbackFile = path.join(dir, "events.append.jsonl");
    this.metaFile = path.join(dir, "meta.json");
    this.wakeFile = path.join(dir, "wakes.json");
  }

  /** Opens (or creates) the journal in `dir`. `fresh`: a newly created thread. */
  static open(dir: string, opts: JournalOptions, fresh: boolean): Journal {
    ensureDir(dir);
    const metaFile = path.join(dir, "meta.json");
    let meta: MetaFile | undefined;
    let metaBroken = false;
    try {
      meta = readJson<MetaFile>(metaFile);
      if (meta && (typeof meta.epoch !== "number" || typeof meta.headSeq !== "number")) {
        meta = undefined;
        metaBroken = true;
      }
    } catch {
      metaBroken = true;
    }
    const eventsFile = path.join(dir, "events.jsonl");
    // A rewrite's temp file is never the journal: the rename is the commit point, so a temp
    // file still here is from a rewrite that did not happen.
    removeQuietly(`${eventsFile}.tmp`);
    const hasEvents = fs.existsSync(eventsFile) && fs.statSync(eventsFile).size > 0;
    if (!meta) {
      if (metaBroken || hasEvents) {
        // The position bookkeeping is gone: start afresh in an epoch no client can hold.
        Journal.setAside(eventsFile);
        meta = { epoch: Math.floor(Date.now() / 1000), headSeq: 0, trimmedThrough: 0, complete: false, acks: {} };
      } else {
        meta = { epoch: 1, headSeq: 0, trimmedThrough: 0, complete: fresh, acks: {} };
      }
      writeJsonAtomic(metaFile, meta);
    }
    meta.acks ??= {};
    const j = new Journal(dir, opts, meta);
    j.load();
    return j;
  }

  private static setAside(file: string): void {
    if (fs.existsSync(file)) fs.renameSync(file, `${file}.corrupt-${Date.now()}`);
  }

  private load(): void {
    if (!this.loadEntries(this.eventsFile) || !this.loadEntries(this.fallbackFile)) {
      Journal.setAside(this.eventsFile);
      Journal.setAside(this.fallbackFile);
      this.list = [];
      this.sizes = [];
      this.bytes = 0;
      this.meta = { epoch: this.meta.epoch + 1, headSeq: 0, trimmedThrough: 0, complete: false, acks: {} };
      this.writeMeta();
    }
    const last = this.list.at(-1);
    if (last) this.meta.headSeq = Math.max(this.meta.headSeq, lastSeqOf(last));
    // The swap commits the trim. Recover the boundary if a crash kept the previous meta.
    this.meta.trimmedThrough = this.list[0] ? this.list[0].seq - 1 : this.meta.headSeq;
    if (this.meta.trimmedThrough > 0) this.meta.complete = false;
    try {
      if (fs.existsSync(this.fallbackFile)) {
        // The fallback may contain events beyond the primary file, even after a failed swap.
        this.fd = fsio.openSync(this.fallbackFile, "a", 0o600);
        this.usingFallback = true;
        this.scheduleAppendRecovery();
      } else {
        this.fd = fsio.openSync(this.eventsFile, "a", 0o600);
      }
    } catch (e) {
      if (fs.existsSync(this.fallbackFile)) throw e;
      this.fd = fsio.openSync(this.fallbackFile, "a", 0o600);
      this.usingFallback = true;
      this.scheduleAppendRecovery();
    }
  }

  private loadEntries(file: string): boolean {
    let text: string;
    try {
      text = fs.readFileSync(file, "utf8");
    } catch (e) {
      if ((e as NodeJS.ErrnoException).code !== "ENOENT") throw e;
      return true;
    }
    // Cut off a partial last line left by a crash mid-write.
    const cut = text.endsWith("\n") ? text.length : text.lastIndexOf("\n") + 1;
    const alreadyMerged = this.list.at(-1);
    for (const line of text.slice(0, cut).split("\n")) {
      if (!line) continue;
      try {
        const entry = JSON.parse(line) as JournalEntry;
        if (typeof entry.seq !== "number" || !entry.event) return false;
        // A crash can leave the fallback in place after successfully merging it.
        if (alreadyMerged && entry.seq <= lastSeqOf(alreadyMerged)) continue;
        const size = Buffer.byteLength(line, "utf8") + 1;
        this.list.push(entry);
        this.sizes.push(size);
        this.bytes += size;
      } catch {
        return false;
      }
    }
    if (cut < text.length) fs.truncateSync(file, Buffer.byteLength(text.slice(0, cut), "utf8"));
    return true;
  }

  get epoch(): number {
    return this.meta.epoch;
  }

  get headSeq(): number {
    return this.meta.headSeq;
  }

  /** Events at or below this have been dropped; a position below it gets a reset. */
  get trimmedThrough(): number {
    return this.meta.trimmedThrough;
  }

  /** Whether the journal holds the whole life of the thread. */
  get complete(): boolean {
    return this.meta.complete;
  }

  get sizeBytes(): number {
    return this.bytes;
  }

  entries(): readonly JournalEntry[] {
    return this.list;
  }

  onAppend(listener: (entry: JournalEntry) => void): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }

  /**
   * Appends one event. `durable`: fsync before returning (requests are journaled before any
   * client sees them, and must survive a crash).
   */
  append(event: ThreadEvent, meta?: EntryMeta, durable = false): JournalEntry {
    const entry: JournalEntry = { seq: this.meta.headSeq + 1, event };
    if (meta) entry.meta = meta;
    const line = `${JSON.stringify(entry)}\n`;
    if (this.fd === null) throw new Error("journal is closed");
    fs.writeFileSync(this.fd, line);
    if (durable || this.usingFallback) fs.fsyncSync(this.fd);
    this.meta.headSeq = entry.seq;
    this.list.push(entry);
    const size = Buffer.byteLength(line, "utf8");
    this.sizes.push(size);
    this.bytes += size;
    if (!this.usingFallback && this.bytes > this.opts.ceilingBytes) this.enforceCeiling();
    for (const l of [...this.listeners]) l(entry);
    return entry;
  }

  /** Index of the first entry covering a sequence number above `seq`. */
  indexAfter(seq: number): number {
    let lo = 0;
    let hi = this.list.length;
    while (lo < hi) {
      const mid = (lo + hi) >> 1;
      if (lastSeqOf(this.list[mid]!) > seq) hi = mid;
      else lo = mid + 1;
    }
    return lo;
  }

  /** Whether a client at `(epoch, afterSeq)` can be replayed to rather than reset. */
  canReplay(epoch: number, afterSeq: number): boolean {
    return epoch === this.meta.epoch && afterSeq >= this.meta.trimmedThrough && afterSeq <= this.meta.headSeq;
  }

  /** The item as it was after every event up to and including `seq`; null if unknown. */
  itemStateAt(itemId: string, seq: number): Item | null {
    let state: Item | null = null;
    for (const e of this.list) {
      if (e.seq > seq) break;
      if (eventItemId(e.event) !== itemId) continue;
      const ev = e.event as unknown as Record<string, unknown>;
      if (ev.item) state = clone(ev.item as Item);
      else if (e.event.type === "itemDelta" && state) applyDelta(state, e.event.field, e.event.delta);
      else if (e.event.type === "requestChanged" && state) {
        const s = state as unknown as Record<string, unknown>;
        s.state = ev.state;
        if (ev.resolution !== undefined) s.resolution = ev.resolution;
      }
    }
    return state;
  }

  /**
   * Replaces each completed item's contiguous runs of `itemDelta`/`itemUpdated` events with
   * one `itemUpdated` snapshot covering the run. Returns how many events were folded away
   * (0 when the rewrite failed: the journal is then left as it was).
   */
  compact(): number {
    if (this.usingFallback) return 0;
    const completed = new Set<string>();
    for (const e of this.list) if (e.event.type === "itemCompleted") completed.add(e.event.item.id);
    const out: JournalEntry[] = [];
    let folded = 0;
    for (let i = 0; i < this.list.length; ) {
      const e = this.list[i]!;
      const id = eventItemId(e.event);
      const foldable = (x: JournalEntry) =>
        (x.event.type === "itemDelta" || x.event.type === "itemUpdated") && eventItemId(x.event) === id;
      if (id && completed.has(id) && foldable(e)) {
        let j = i + 1;
        while (j < this.list.length && foldable(this.list[j]!)) j++;
        if (j - i >= 2) {
          const last = this.list[j - 1]!;
          const through = lastSeqOf(last);
          const state = this.itemStateAt(id, through);
          if (state) {
            out.push({ seq: e.seq, through, event: { type: "itemUpdated", item: state, throughSeq: through } });
            folded += j - i - 1;
            i = j;
            continue;
          }
        }
      }
      out.push(e);
      i++;
    }
    if (folded > 0 && !this.rewrite(out)) return 0;
    return folded;
  }

  /** Records a client's durable position and trims what every known client has. */
  ack(client: string, epoch: number, seq: number, now = Date.now()): void {
    if (epoch !== this.meta.epoch) return;
    const prev = this.meta.acks[client];
    this.meta.acks[client] = { seq: Math.min(Math.max(seq, prev?.seq ?? 0), this.meta.headSeq), at: now };
    this.trimToAcks(now);
    try {
      this.writeMeta();
    } catch (e) {
      this.rewriteFailed(e);
    }
  }

  /** Marks a client as seen, without moving its position. */
  touch(client: string, now = Date.now()): void {
    const prev = this.meta.acks[client];
    if (prev) prev.at = now;
  }

  private trimToAcks(now: number): void {
    const known = Object.entries(this.meta.acks).filter(([, a]) => now - a.at <= this.opts.ackRetentionMs);
    for (const [k, a] of Object.entries(this.meta.acks)) {
      if (now - a.at > this.opts.ackRetentionMs) delete this.meta.acks[k];
    }
    if (known.length === 0) return;
    const low = Math.min(...known.map(([, a]) => a.seq));
    if (low > this.meta.trimmedThrough) this.trimThrough(low);
  }

  /** Wake identities survive handoff, and their known turns and endings survive trimming. */
  wakeHistory(): ReadonlyMap<string, WakeHistory> {
    if (!this.wakes) {
      const rows = readJson<Array<WakeHistory | WakeNotice>>(this.wakeFile) ?? [];
      this.wakes = new Map(rows.map(row => {
        const record = "item" in row ? row : { item: row };
        return [record.item.id, record];
      }));
    }
    return this.wakes;
  }

  private saveWakeHistory(next: Map<string, WakeHistory>): void {
    writeJsonAtomic(this.wakeFile, [...next.values()]);
    syncDirectory(this.dir);
    this.wakes = next;
  }

  reserveWake(item: WakeNotice): void {
    const next = new Map(this.wakeHistory());
    // A refused handoff can be attempted again with the same transport identity.
    if (next.has(item.id)) return;
    next.set(item.id, { item });
    this.saveWakeHistory(next);
  }

  /** Drops every event at or below `seq`. */
  trimThrough(seq: number): void {
    if (this.usingFallback) return;
    const idx = this.indexAfter(seq);
    // A compacted entry straddling `seq` is kept whole; the trim point is what is really gone.
    const kept = this.list.slice(idx);
    const firstKept = kept[0];
    const trimmed = firstKept ? Math.min(seq, firstKept.seq - 1) : Math.min(seq, this.meta.headSeq);
    if (trimmed <= this.meta.trimmedThrough && idx === 0) return;
    // An ack can arrive while the scheduler is recovering from a failed advance
    // write. Preserve both facts, even if the opening was trimmed on an earlier ack.
    try {
      const history = this.wakeHistory();
      const byTurn = new Map([...history.values()].filter(row => row.item.turnId).map(row => [row.item.turnId, row.item.id]));
      const updates = new Map<string, WakeHistory>();
      for (let i = 0; i < idx; i++) {
        const event = this.list[i]!.event;
        if (event.type === "itemCompleted" && event.item.kind === "notice" && event.item.noticeKind === "wake") {
          byTurn.set(event.item.turnId, event.item.id);
          updates.set(event.item.id, { ...history.get(event.item.id), item: event.item });
        } else if (event.type === "turnCompleted" && event.at) {
          const id = byTurn.get(event.turnId);
          const row = id ? updates.get(id) ?? history.get(id) : undefined;
          if (id && row) updates.set(id, { ...row, endedAt: event.at });
        }
      }
      if (updates.size) this.saveWakeHistory(new Map([...history, ...updates]));
    } catch (error) {
      this.opts.log?.(`Could not preserve scheduled wake history: ${(error as Error).message}`);
      return;
    }
    if (this.rewrite(kept)) {
      this.meta.trimmedThrough = Math.max(this.meta.trimmedThrough, trimmed);
      this.meta.complete = false;
    }
  }

  private enforceCeiling(): void {
    let drop = 0;
    let bytes = this.bytes;
    while (drop < this.list.length - 1 && bytes > (this.opts.ceilingBytes * 3) / 4) {
      bytes -= this.sizes[drop]!;
      drop++;
    }
    if (drop === 0) return;
    const through = lastSeqOf(this.list[drop - 1]!);
    this.trimThrough(through);
  }

  /**
   * Replaces the events file. Keep a second, appendable file open across the swap so the
   * next event can be persisted even if Windows denies reopening the primary file.
   */
  private rewrite(entries: JournalEntry[]): boolean {
    if (Date.now() < this.rewriteRetryAt) return false;
    const lines = entries.map((e) => `${JSON.stringify(e)}\n`);
    const tmp = `${this.eventsFile}.tmp`;
    try {
      const fd = fsio.openSync(tmp, "w", 0o600);
      try {
        fs.writeFileSync(fd, lines.join(""));
        fs.fsyncSync(fd);
      } finally {
        fsio.closeSync(fd);
      }
      // Persist the head before a swap can remove its last entry.
      this.writeMeta();
      if (!this.usingFallback) {
        // A leftover fallback must be removed before this rewrite can trim its entries.
        fs.rmSync(this.fallbackFile, { force: true });
        const fallback = fsio.openSync(this.fallbackFile, "a", 0o600);
        this.closeFd();
        this.fd = fallback;
        this.usingFallback = true;
      }
    } catch (e) {
      removeQuietly(tmp);
      this.rewriteFailed(e);
      return false;
    }
    let swapped = false;
    try {
      renameReplacing(tmp, this.eventsFile);
      swapped = true;
    } catch (e) {
      removeQuietly(tmp);
      this.rewriteFailed(e);
    }
    if (swapped) {
      this.list = entries;
      this.sizes = lines.map((l) => Buffer.byteLength(l, "utf8"));
      this.bytes = this.sizes.reduce((a, b) => a + b, 0);
    }
    // After a failed recovery swap the fallback may still hold the only copy of events.
    try {
      if (swapped || (this.fd !== null && fs.fstatSync(this.fd).size === 0)) {
        const primary = fsio.openSync(this.eventsFile, "a", 0o600);
        this.closeFd();
        this.fd = primary;
        this.usingFallback = false;
        removeQuietly(this.fallbackFile);
      }
    } catch (e) {
      this.rewriteFailed(e);
    }
    if (this.usingFallback) this.scheduleAppendRecovery();
    else if (swapped && this.rewriteFailing) {
      this.rewriteFailing = false;
      this.opts.log?.(`journal ${this.dir}: rewriting works again`);
    }
    return swapped;
  }

  private scheduleAppendRecovery(): void {
    if (this.retryAppend || this.closed) return;
    this.retryAppend = setTimeout(() => {
      this.retryAppend = undefined;
      if (!this.usingFallback) return;
      this.rewrite(this.list);
      if (this.usingFallback) this.scheduleAppendRecovery();
      else {
        this.trimToAcks(Date.now());
        if (this.bytes > this.opts.ceilingBytes) this.enforceCeiling();
      }
    }, Math.max(20, this.rewriteRetryAt - Date.now()));
    this.retryAppend.unref();
  }

  private rewriteFailed(e: unknown): void {
    this.rewriteRetryAt = Date.now() + (this.opts.rewriteRetryMs ?? 0);
    if (this.rewriteFailing) return;
    this.rewriteFailing = true;
    this.opts.log?.(`journal ${this.dir}: could not rewrite the events file, kept it whole: ${(e as Error)?.message ?? e}`);
  }

  private closeFd(): void {
    if (this.fd === null) return;
    try {
      fsio.closeSync(this.fd);
    } catch {
      /* already unusable */
    }
    this.fd = null;
  }

  writeMeta(): void {
    writeJsonAtomic(this.metaFile, this.meta);
  }

  close(): void {
    if (this.closed) return;
    this.closed = true;
    clearTimeout(this.retryAppend);
    try {
      this.writeMeta();
    } catch {
      /* the directory may be gone (thread deleted) */
    }
    this.closeFd();
  }

  /** Deletes the journal's files (thread deleted). */
  destroy(): void {
    this.closed = true;
    clearTimeout(this.retryAppend);
    this.closeFd();
    fs.rmSync(this.dir, { recursive: true, force: true });
  }
}
