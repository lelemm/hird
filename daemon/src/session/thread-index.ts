// The thread index (docs/03-protocol.md#the-thread-index).
//
// hirdd's own index of every thread on the target, with a change counter. A sync token is a
// position in that counter, `idx<generation>:<counter>` — HIRD's, not any harness's. A token
// from another generation (or from the future, after an unclean stop) gets a full listing.
// Threads are removed only when the harness positively reports them gone (or HIRD deletes
// them); a failed or incomplete scan marks the instance stale and keeps its threads.

import { createHash } from "node:crypto";
import { promises as fs } from "node:fs";
import * as path from "node:path";
import type { ThreadSummary, ThreadSyncResult } from "../protocol/generated/types.js";
import { canonical } from "../protocol/json.js";
import { randomId, sha256Hex } from "../util/fsx.js";
import { Persistence } from "../util/persist.js";
import { natural, recoveryObject } from "../util/recovery.js";

/** Who holds a thread, for rendering `control` relative to each client. */
export interface Holder {
  /** Client key driving the running turn. */
  driver?: string | null;
  driverHost?: string | null;
  /** Another program holds it. */
  external?: string | null;
}

interface Entry {
  changeSeq: number;
  /** The summary with `control: "free"`; the per-client control is applied when sent. */
  summary: ThreadSummary;
  holder: Holder;
}

interface IndexFile {
  generation: string;
  counter: number;
  entries: Record<string, Entry>;
  tombstones: Record<string, number>;
  stale: string[];
}

export interface IndexCheckpoint { digest: string; dev: string; ino: string }

export const SYNC_PAGE_MAX = 64 * 1024;
const MAX_TOMBSTONES = 10000;
const SAVE_MS = 2000;

export class ThreadIndex {
  private data: IndexFile = { generation: randomId("", 6), counter: 0, entries: {}, tombstones: {}, stale: [] };
  private readonly file: string;
  private saveTimer: NodeJS.Timeout | null = null;
  private saving?: Promise<void>;
  private closing?: Promise<IndexCheckpoint | undefined>;
  private dirty = false;
  /** Entries by ascending `changeSeq`; replaced entries stay until compacted (see `ordered`). */
  private order: Array<[string, Entry]> | null = null;
  /** Rows of `order` that no longer are the live entry of their thread. */
  private replaced = 0;
  private started = false;
  private closed = false;

  constructor(home: string, private readonly persistence = new Persistence(() => {})) {
    this.file = path.join(home, "index.json");
  }

  /** Cached tokens survive only a positively verified checkpoint from this inode. */
  async restore(seal: unknown): Promise<void> {
    if (!recoveryObject(seal) || typeof seal.digest !== "string" || !/^[a-f0-9]{64}$/.test(seal.digest)
      || typeof seal.dev !== "string" || typeof seal.ino !== "string") return;
    try {
      const handle = await fs.open(this.file, "r");
      let bytes: Buffer;
      try {
        const stat = await handle.stat({ bigint: true });
        if (!stat.isFile() || seal.dev !== String(stat.dev) || seal.ino !== String(stat.ino)) return;
        bytes = await handle.readFile();
        if (BigInt(bytes.length) !== stat.size || sha256Hex(bytes) !== seal.digest) return;
      } finally { await handle.close(); }
      const loaded: IndexFile = JSON.parse(bytes.toString("utf8"));
      if (!recoveryObject(loaded) || typeof loaded.generation !== "string" || !natural(loaded.counter)
        || !recoveryObject(loaded.entries) || !recoveryObject(loaded.tombstones) || !Array.isArray(loaded.stale)) return;
      // Process inventory needs a fresh observation after restart.
      for (const entry of Object.values(loaded.entries)) {
        if (!entry.summary.runningCommands?.length) continue;
        delete entry.summary.runningCommands;
        entry.changeSeq = ++loaded.counter;
      }
      if (!this.closed) {
        this.data = loaded;
        this.order = null;
      }
    } catch { /* The authoritative records rebuild an unavailable cache. */ }
  }

  get token(): string {
    return `idx${this.data.generation}:${this.data.counter}`;
  }

  get(id: string): { summary: ThreadSummary; holder: Holder } | undefined {
    return this.data.entries[id];
  }

  ids(): string[] {
    return Object.keys(this.data.entries);
  }

  /** Stores a summary; returns whether anything changed (and the counter moved). */
  upsert(summary: ThreadSummary, holder: Holder): boolean {
    const prev = this.data.entries[summary.id];
    const base = { ...summary, control: "free" as const, controlHolder: null };
    if (prev && canonical(prev.summary) === canonical(base) && canonical(prev.holder) === canonical(holder)) return false;
    this.data.counter += 1;
    const entry = { changeSeq: this.data.counter, summary: base, holder };
    this.data.entries[summary.id] = entry;
    // The counter only grows: appending keeps the order sorted.
    this.order?.push([summary.id, entry]);
    if (prev) this.replaced++;
    delete this.data.tombstones[summary.id];
    this.scheduleSave();
    return true;
  }

  remove(id: string): boolean {
    if (!this.data.entries[id]) return false;
    delete this.data.entries[id];
    this.replaced++;
    this.data.counter += 1;
    this.data.tombstones[id] = this.data.counter;
    const ids = Object.keys(this.data.tombstones);
    if (ids.length > MAX_TOMBSTONES) {
      ids.sort((a, b) => this.data.tombstones[a]! - this.data.tombstones[b]!);
      for (const old of ids.slice(0, ids.length - MAX_TOMBSTONES)) delete this.data.tombstones[old];
    }
    this.scheduleSave();
    return true;
  }

  setStale(instance: string, stale: boolean): void {
    const has = this.data.stale.includes(instance);
    if (has === stale) return;
    if (stale) this.data.stale.push(instance);
    else this.data.stale = this.data.stale.filter((s) => s !== instance);
    this.scheduleSave();
  }

  staleInstances(): string[] {
    return [...this.data.stale];
  }

  private parse(token: string | undefined): number | null {
    if (!token) return null;
    const m = /^idx([^:]+):(\d+)$/.exec(token);
    if (!m || m[1] !== this.data.generation) return null;
    const n = Number(m[2]);
    if (n > this.data.counter) return null;
    // Tombstones older than the oldest kept one are gone: such a token cannot be served.
    const oldest = Math.min(...Object.values(this.data.tombstones), Number.POSITIVE_INFINITY);
    if (Object.keys(this.data.tombstones).length >= MAX_TOMBSTONES && n < oldest) return null;
    return n;
  }

  /** `thread/sync`: incremental from a token, or a full listing; paged by bytes. */
  sync(token: string | undefined, maxBytes: number | null | undefined, render: (s: ThreadSummary, h: Holder) => ThreadSummary): ThreadSyncResult {
    const limit = Math.max(1024, Math.min(maxBytes ?? SYNC_PAGE_MAX, SYNC_PAGE_MAX));
    const since = this.parse(token);
    const full = since === null;
    const from = since ?? 0;
    const order = this.ordered();
    let lo = 0;
    let hi = order.length;
    while (lo < hi) {
      const mid = (lo + hi) >> 1;
      if (order[mid]![1].changeSeq > from) hi = mid;
      else lo = mid + 1;
    }
    const page: ThreadSummary[] = [];
    let bytes = 0;
    let last = from;
    let more = false;
    for (let i = lo; i < order.length; i++) {
      const [id, e] = order[i]!;
      // Replaced or removed since it was ordered.
      if (this.data.entries[id] !== e) continue;
      const s = render(e.summary, e.holder);
      const size = Buffer.byteLength(canonical(s));
      if (page.length > 0 && bytes + size > limit) {
        more = true;
        break;
      }
      page.push(s);
      bytes += size;
      last = e.changeSeq;
    }
    const removed = full
      ? []
      : Object.entries(this.data.tombstones)
          .filter(([, seq]) => seq > from && (!more || seq <= last))
          .map(([id]) => id);
    const result: ThreadSyncResult = {
      changed: page,
      removed,
      token: more ? `idx${this.data.generation}:${last}` : this.token,
      more,
      full,
    };
    if (this.data.stale.length > 0) result.staleInstances = [...this.data.stale];
    return result;
  }

  /**
   * The live entries in change order, built once and then appended to; a page starts with a
   * binary search instead of sorting every thread (which made a paged full listing quadratic).
   */
  private ordered(): Array<[string, Entry]> {
    if (this.order && this.replaced <= this.order.length / 2 + 64) return this.order;
    this.order = Object.entries(this.data.entries).sort(([, a], [, b]) => a.changeSeq - b.changeSeq);
    this.replaced = 0;
    return this.order;
  }

  private scheduleSave(): void {
    this.dirty = true;
    if (!this.started || this.closed || this.saveTimer || this.saving) return;
    this.saveTimer = setTimeout(() => {
      this.saveTimer = null;
      void this.saveCache();
    }, SAVE_MS);
    this.saveTimer.unref();
  }

  async publish(): Promise<void> {
    if (this.closed) return;
    this.started = true;
    await this.saveCache();
  }

  private saveCache(): Promise<void> {
    this.dirty = false;
    const work = this.persistence.replaceStream(this.file, "index.json", this.snapshot(), false)
      .catch((error: unknown) => this.persistence.failed("thread index cache", error))
      .finally(() => {
        this.saving = undefined;
        if (this.dirty) this.scheduleSave();
      });
    this.saving = work;
    return work;
  }

  close(persist: boolean): Promise<IndexCheckpoint | undefined> {
    this.closed = true;
    if (this.saveTimer) clearTimeout(this.saveTimer);
    this.saveTimer = null;
    return this.closing ??= this.seal(persist);
  }

  private async seal(persist: boolean): Promise<IndexCheckpoint | undefined> {
    await this.saving;
    if (!persist) return;
    const digest = createHash("sha256");
    const parts = this.snapshot();
    function* checked(): Generator<string> {
      for (const part of parts) { digest.update(part); yield part; }
    }
    await this.persistence.replaceStream(this.file, "index.json", checked());
    const stat = await fs.stat(this.file, { bigint: true });
    return { digest: digest.digest("hex"), dev: String(stat.dev), ino: String(stat.ino) };
  }

  private snapshot(): Iterable<string> {
    const { generation, counter } = this.data;
    const entries = Object.entries(this.data.entries);
    const tombstones = Object.entries(this.data.tombstones);
    const stale = JSON.stringify(this.data.stale);
    return (function* () {
      yield `{"generation":${JSON.stringify(generation)},"counter":${counter},"entries":{`;
      yield* indexRows(entries);
      yield '},"tombstones":{';
      yield* indexRows(tombstones);
      yield `},"stale":${stale}}`;
    })();
  }
}

function* indexRows(rows: ReadonlyArray<[string, unknown]>): Generator<string> {
  let separator = "";
  for (const [id, value] of rows) {
    yield `${separator}${JSON.stringify(id)}:${JSON.stringify(value)}`;
    separator = ",";
  }
}
