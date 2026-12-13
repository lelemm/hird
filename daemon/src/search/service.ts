import type { Core } from "../session/core.js";
import type { ThreadRuntime } from "../session/thread.js";
import type { Item, TextSearchParams } from "../protocol/generated/types.js";
import { RpcError } from "../protocol/rpc.js";
import type { Progress } from "./indexer.js";
import { bundlePath, Reader, Writer } from "./processes.js";
import { validate } from "./query.js";
import { said, type JournalRead } from "./records.js";
import type { Said } from "./store.js";

function title(rt: ThreadRuntime) {
  const r = rt.committedRecord;
  return r.titleOverride ?? r.generatedTitle ?? r.title ?? "";
}

export class TextSearch {
  private writer?: Writer;
  private reader?: Reader;
  private stopping = false;
  private restart?: NodeJS.Timeout;
  private live?: NodeJS.Timeout;
  private pace?: NodeJS.Timeout;
  private pending = new Map<string, Said[]>();
  private deleted = new Set<string>();
  private titles = new Map<string, string>();
  private journals = new Set<string>();
  private summary = new Map<string, Progress>();
  private full = new Map<string, Progress>();
  private delayed = new Map<string, Progress>();
  private retryAt = 0;
  private paused?: () => void;
  private working = false;
  private flushing = false;

  constructor(private core: Core, private home: string, private log: (line: string) => void,
    private bundle = bundlePath) {}

  get available() { return !!this.reader; }

  async start() {
    let writer: Writer | undefined;
    try {
      writer = new Writer(this.bundle);
      this.writer = writer;
      const threads = this.core.allThreads().map(rt => rt.id);
      const timeout = setTimeout(() => writer!.child.kill("SIGKILL"), 5000);
      try { await writer.send({ op: "open", home: this.home, threads }); }
      finally { clearTimeout(timeout); }
      if (this.stopping) return;
      this.reader ??= new Reader(this.bundle, this.home);
      this.summary.clear();
      this.full.clear();
      this.delayed.clear();
      // Discovery and deletion can finish while the child opens the store.
      for (const rt of this.core.allThreads()) this.journals.add(rt.id);
      writer.child.once("close", () => {
        if (this.stopping) return;
        this.writer = undefined;
        this.log("search indexer exited, restarting");
        this.restart = setTimeout(() => void this.start(), 1000);
      });
      if (this.pending.size || this.deleted.size) void this.flush();
      this.schedule();
    } catch (error) {
      this.log("text search unavailable: " + (error as Error).message);
      await writer?.stop();
      this.writer = undefined;
      await this.reader?.stop();
      this.reader = undefined;
    }
  }

  query(p: TextSearchParams) {
    if (!this.reader) throw new RpcError("method_not_found", "text search unavailable");
    try { validate(p); }
    catch (e) { throw new RpcError("invalid_params", (e as Error).message); }
    return this.reader.query(p);
  }

  observe(rt: ThreadRuntime) {
    if (!this.available || this.stopping) return;
    const text = title(rt);
    if (!this.titles.has(rt.id)) {
      this.journals.add(rt.id);
      this.schedule();
    } else if (this.titles.get(rt.id) !== text) {
      this.enqueue(rt.id, { key: "", kind: "title", at: Date.now(), text });
    }
    this.titles.set(rt.id, text);
  }

  completed(rt: ThreadRuntime, item: Item) {
    if (!this.available || rt.deleted || this.stopping) return;
    if (item.kind === "proposedPlan") {
      this.journals.add(rt.id);
      this.schedule();
      return;
    }
    const row = said(item, Date.now());
    if (row) this.enqueue(rt.id, row);
  }

  /** Discovery found the harness's own history newer than HIRD's record of the thread. */
  nativeChanged(rt: ThreadRuntime, updatedAt: string) {
    const writer = this.writer;
    const at = Date.parse(updatedAt);
    if (!writer || !this.available || rt.deleted || this.stopping || !Number.isFinite(at)) return;
    void writer.send({ op: "native", thread: rt.id, at }).then(progress => {
      for (const p of progress) this.queue(p);
      if (progress.length) this.schedule();
    }, () => { /* the replacement child re-reads changed journals */ });
  }

  private enqueue(id: string, row: Said) {
    const rows = this.pending.get(id) ?? [];
    rows.push(row);
    this.pending.set(id, rows);
    this.live ??= setTimeout(() => void this.flush(), 1000);
  }

  remove(id: string) {
    this.pending.delete(id);
    this.titles.delete(id);
    this.journals.delete(id);
    this.summary.delete(id);
    this.full.delete(id);
    this.delayed.delete(id);
    this.deleted.add(id);
    void this.flush();
  }

  private async flush() {
    clearTimeout(this.live);
    this.live = undefined;
    const writer = this.writer;
    if (!writer || (this.flushing && !this.stopping)) return;
    const batches = [...this.pending].map(([thread, rows]) => ({ thread, rows }));
    const deleted = [...this.deleted];
    this.pending.clear();
    this.deleted.clear();
    this.flushing = true;
    try { await writer.send({ op: "write", batches, deleted }); }
    catch {
      // On restart the inventory and changed journals recover lost messages.
      this.log("search write failed, rebuilding pending work from journals");
      writer.child.kill();
    } finally {
      this.flushing = false;
      if (!this.stopping && (this.pending.size || this.deleted.size)) this.live ??= setTimeout(() => void this.flush(), 1000);
    }
  }

  private schedule() {
    if (this.stopping || this.working || this.pace || !this.writer) return;
    const idle = !this.journals.size && !this.summary.size && !this.full.size;
    if (idle && !this.delayed.size || this.paused && !this.journals.size) return;
    const pause = this.journals.size ? 10 : idle ? 1000 : 100;
    this.pace = setTimeout(() => {
      this.pace = undefined;
      this.working = true;
      void this.step().catch(() => this.log("could not read a journal for text search")).finally(() => {
        this.working = false;
        this.schedule();
      });
    }, pause);
  }

  private queue(p: Progress) {
    if (p.stage < 3 && this.core.thread(p.thread)) (p.stage === 1 ? this.summary : this.full).set(p.thread, p);
  }

  private async step() {
    const writer = this.writer;
    if (!writer || this.stopping) return;
    if (this.journals.size) {
      const reads: JournalRead[] = [];
      for (const thread of this.journals) {
        this.journals.delete(thread);
        const rt = this.core.thread(thread);
        if (!rt || rt.deleted) continue;
        const at = Date.parse(rt.committedRecord.updatedAt) || Date.now();
        const mesh = this.core.mesh?.transcriptItems(rt, false).flatMap(item => said(item, at) ?? []) ?? [];
        this.titles.set(thread, title(rt));
        reads.push({ thread, dir: rt.dir, head: rt.journal?.headSeq, title: title(rt), at, mesh });
        if (reads.length === 8) break;
      }
      const indexed = await writer.send({ op: "journal", reads });
      for (const p of indexed) this.queue(p);
      if (indexed.length !== reads.length) this.log("a journal was unavailable for text search");
      return;
    }
    if (this.delayed.size && Date.now() >= this.retryAt) {
      for (const p of this.delayed.values()) this.queue(p);
      this.delayed.clear();
    }
    const queue = this.summary.size ? this.summary : this.full;
    const next = queue.values().next().value;
    if (!next) return;
    if (this.core.hasRunningTurn()) {
      this.paused ??= this.core.activity.on(() => {
        this.paused?.();
        this.paused = undefined;
        this.schedule();
      });
      return;
    }
    const { thread, stage, cursor } = next;
    queue.delete(thread);
    const rt = this.core.thread(thread);
    if (!rt || rt.deleted) return;
    const instance = this.core.registry.get(rt.record.instance);
    const provider = instance?.provider;
    if (!instance || (provider && !provider.readHistoryForIndex)) {
      // No native history to read: the instance was removed, or its provider keeps none. What
      // the journal held is all there is, so the thread counts as fully indexed rather than
      // being retried for ever (and every answer reporting a backfill that never ends).
      await writer.send({ op: "write", batches: [{ thread, rows: [], stage: 3, cursor: null }] });
      return;
    }
    try {
      // A disabled instance (or a harness not installed for now) has no provider yet still has
      // history: keep the thread pending and retry, never mark it complete.
      if (!provider) throw new Error("provider unavailable");
      if (this.core.storeAway(rt)) throw new Error("store unavailable");
      const at = Date.parse(rt.committedRecord.updatedAt) || Date.now();
      const page = await provider.readHistoryForIndex!(rt.record.native, stage === 1 ? "summary" : "full", cursor, at);
      if (this.stopping || this.writer !== writer || rt.deleted) return;
      if (this.core.hasRunningTurn() || this.core.storeAway(rt) || this.core.registry.get(rt.record.instance)?.provider !== provider) return this.queue(next);
      for (const p of await writer.send({ op: "history", thread, page, at })) this.queue(p);
    } catch {
      // A disconnected store must not block other threads or be marked complete.
      if (!this.delayed.size) this.retryAt = Date.now() + 60000;
      this.delayed.set(thread, next);
    }
  }

  async stop() {
    this.stopping = true;
    this.paused?.();
    clearTimeout(this.pace);
    clearTimeout(this.live);
    clearTimeout(this.restart);
    // IPC preserves order. Close goes behind the last live batch, with a bounded wait.
    if (this.pending.size || this.deleted.size) void this.flush();
    await Promise.all([this.writer?.stop(), this.reader?.stop()]);
    this.reader = undefined;
  }
}
