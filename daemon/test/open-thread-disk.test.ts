// Opening a thread on a slow disk (`open-thread-slow-disk`, docs/decisions/open-thread-slow-disk.md): the first read
// waits only for the journal entries reserved when it arrived, not for a streaming turn's later
// syncs, and a cold journal's records are read off the event loop.

import { test } from "node:test";
import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as path from "node:path";
import { Journal, DEFAULT_JOURNAL_OPTIONS, type JournalOptions } from "../src/session/journal.js";
import { Persistence } from "../src/util/persist.js";
import type { ThreadEvent } from "../src/protocol/generated/types.js";
import { tmpHome } from "./helpers.js";

const OPTS: JournalOptions = { ...DEFAULT_JOURNAL_OPTIONS, ceilingBytes: 1 << 30, deferCleanWriters: true, trustPreviousSeal: true };
const delta = (value: string): ThreadEvent => ({ type: "itemDelta", itemId: "item", field: "text", delta: value });

function fill(j: Journal, turns: number, first = 0): void {
  for (let t = first; t < first + turns; t++) {
    const turnId = `turn-${t}`;
    j.append({ type: "turnStarted", turnId, origin: "user", at: "2026-01-01T00:00:00Z" } as ThreadEvent);
    const item = { kind: "agentMessage" as const, id: `m${t}`, turnId, status: "inProgress" as const, text: "" };
    j.append({ type: "itemStarted", item });
    for (let d = 0; d < 20; d++) j.append({ type: "itemDelta", itemId: item.id, field: "text", delta: "word ".repeat(40) });
    j.append({ type: "itemCompleted", item: { ...item, status: "completed", text: `final ${t}` } });
    j.append({ type: "turnCompleted", turnId, status: "completed", error: null, at: "2026-01-01T00:00:01Z" } as ThreadEvent);
  }
}

function snapshot(j: Journal): unknown {
  return { epoch: j.epoch, headSeq: j.headSeq, trimmedThrough: j.trimmedThrough, complete: j.complete, entries: JSON.parse(JSON.stringify(j.entries())) };
}

test("an opening read waits for the entries reserved when it came, not for a streaming turn's later syncs", async (t) => {
  const dir = tmpHome("open-drain-");
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const barriers: Array<() => void> = [];
  let entered!: () => void;
  let next = new Promise<void>((resolve) => { entered = resolve; });
  const persistence = new Persistence(() => {}, {
    append: async () => assert.fail("journal event writes use the open replay inode"),
    sync: () => new Promise<void>((release) => {
      barriers.push(release);
      entered();
    }),
  });
  const j = Journal.open(path.join(dir, "j"), { ...DEFAULT_JOURNAL_OPTIONS, persistence }, true);
  try {
    const first = j.appendDurable(delta("one"));
    await next;
    next = new Promise<void>((resolve) => { entered = resolve; });
    let reserved = false;
    let drained = false;
    const opening = j.drainReserved().then(() => { reserved = true; });
    void j.drain().then(() => { drained = true; });
    // The turn keeps streaming while the first sync is on the disk.
    const second = j.appendDurable(delta("two"));
    barriers.shift()!();
    await opening;
    await first;
    assert.equal(reserved, true);
    assert.ok(j.entries().some(({ event }) => event.type === "itemDelta" && event.delta === "one"),
      "everything reserved before the read is published when it returns");
    await next;
    assert.equal(drained, false, "a full drain still waits for the second sync");
    barriers.shift()!();
    await second;
    await j.drain();
    assert.equal(drained, true);
  } finally {
    for (const release of barriers.splice(0)) release();
    await j.drain();
    j.close();
  }
});

test("an opening read with nothing pending does not wait", async (t) => {
  const dir = tmpHome("open-idle-");
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const j = Journal.open(path.join(dir, "j"), { ...OPTS, persistence: new Persistence(() => {}) }, true);
  fill(j, 2);
  await j.drain();
  await j.drainReserved();
  await j.drain();
  j.close();
});

test("a cold journal read off the event loop is the same journal", async (t) => {
  const dir = tmpHome("open-preload-");
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const jd = path.join(dir, "j");
  let j = Journal.open(jd, OPTS, true);
  fill(j, 30);
  j.ack("client-a", j.epoch, Math.floor(j.headSeq / 2));
  assert.ok(j.close());
  j = Journal.open(jd, OPTS, false);
  const full = snapshot(j);
  assert.ok(j.close());

  const lazy = Journal.openDeferred(jd, OPTS, false);
  assert.equal(lazy.resident, false);
  // Concurrent openings share one read.
  await Promise.all([lazy.preload(), lazy.preload()]);
  assert.equal(lazy.resident, true);
  assert.deepEqual(snapshot(lazy), full);
  await lazy.preload(); // already loaded: nothing to do
  assert.deepEqual(snapshot(lazy), full);

  // Unloaded again: append after reload continues the same file.
  assert.ok(lazy.unload());
  await lazy.preload();
  fill(lazy, 1, 30);
  assert.ok(lazy.close());
  const reopened = Journal.open(jd, OPTS, false);
  assert.equal(reopened.entries().at(-1)?.event.type, "turnCompleted");
  assert.equal(reopened.headSeq, (full as { headSeq: number }).headSeq + 24);
  reopened.close();
});

test("a journal loaded, appended, compacted and unloaded while its read was in flight is not built from stale bytes", async (t) => {
  const dir = tmpHome("open-race-");
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const jd = path.join(dir, "j");
  const j = Journal.open(jd, OPTS, true);
  fill(j, 10);
  assert.ok(j.unload());
  // Hold the asynchronous read after it has the old bytes.
  const readFile = fs.promises.readFile;
  let reading!: () => void;
  let release!: () => void;
  const started = new Promise<void>((resolve) => { reading = resolve; });
  const gate = new Promise<void>((resolve) => { release = resolve; });
  (fs.promises as { readFile: unknown }).readFile = async (...args: Parameters<typeof readFile>) => {
    const bytes = await readFile(...args);
    reading();
    await gate;
    return bytes;
  };
  let inFlight: Promise<void>;
  try {
    inFlight = j.preload();
    await started;
  } finally {
    (fs.promises as { readFile: unknown }).readFile = readFile;
  }
  // A synchronous use loads it, the turn continues, a trim rewrites the file and the journal
  // goes idle again, all while the old bytes are in flight.
  const before = j.headSeq;
  assert.equal(j.entries().length > 0, true);
  fill(j, 3, 10);
  j.trimThrough(Math.floor(before / 2));
  assert.ok(j.unload());
  const epoch = j.epoch;
  release();
  await inFlight;
  assert.equal(j.epoch, epoch, "the journal's own changes do not fence");
  assert.equal(j.trimmedThrough, Math.floor(before / 2));
  assert.equal(j.headSeq, before + 72);
  assert.equal(j.entries().at(-1)?.event.type, "turnCompleted");
  assert.equal(j.entries()[0]!.seq, Math.floor(before / 2) + 1);
  j.close();
});

test("a file changed by another program while unloaded still fences when read off the loop", async (t) => {
  const dir = tmpHome("open-fence-");
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const j = Journal.open(path.join(dir, "j"), OPTS, true);
  fill(j, 4);
  const epoch = j.epoch;
  const head = j.headSeq;
  assert.ok(j.unload());
  fs.appendFileSync(path.join(dir, "j", "events.jsonl"), JSON.stringify({ seq: head + 1, event: { type: "turnStarted", turnId: "outside", origin: "user" } }) + "\n");
  await j.preload();
  assert.equal(j.resident, true);
  assert.equal(j.entries().at(-1)?.seq, head + 1);
  assert.notEqual(j.epoch, epoch);
  assert.equal(j.canReplay(epoch, head), false);
  j.close();
});

test("on a slow disk, opening a thread whose turn is streaming does not wait for the provider's backlog", async (t) => {
  const { startDaemon, client, startThread, waitTurnDone, until, readAll, norm, ClientModel } = await import("./helpers.js");
  const home = tmpHome("open-e2e-");
  const sync = Persistence.prototype.syncOpenFile;
  // Every journal sync takes 150 ms, as on a disk under pressure.
  Persistence.prototype.syncOpenFile = function (fd, kind, dir) {
    if (kind !== "journal/events.jsonl") return sync.call(this, fd, kind, dir);
    return new Promise<void>((resolve) => setTimeout(resolve, 150)).then(() => sync.call(this, fd, kind, dir));
  };
  const daemon = await startDaemon(home);
  t.after(async () => {
    Persistence.prototype.syncOpenFile = sync;
    await daemon.stop("test");
    fs.rmSync(home, { recursive: true, force: true });
  });
  const writer = await client(daemon, "c_writer");
  // A turn of many tool calls (durable item events), ~40 ms apart: each sync finds more queued.
  const steps = Array.from({ length: 80 }, (_, i) => `/fake tool echo ${i}\n/fake sleep 40`).join("\n");
  const { threadId, turnId } = await startThread(writer, steps);
  await writer.request("thread/subscribe", { threadId, epoch: 1, afterSeq: 0 });
  await until(() => writer.events(threadId).filter((e) => e.event.type === "itemCompleted").length >= 5, "the turn to stream", 20_000);
  const reader = await client(daemon, "c_reader", "other-host");
  const started = performance.now();
  const page = await reader.request("thread/read", { threadId, maxItems: 50 });
  const elapsed = performance.now() - started;
  const done = writer.events(threadId).some((e) => e.event.type === "turnCompleted");
  assert.equal(done, false, "the page arrived while the turn was still streaming");
  assert.ok(page.items.length > 0);
  if (!process.env.CI) assert.ok(elapsed < 2000, `the opening read took ${elapsed.toFixed(0)} ms`);

  // The seam: a full snapshot taken while provider events are still queued, then a subscription
  // from its position, must rebuild the finished turn with no gap, overlap or loss.
  const model = new ClientModel();
  model.loadSnapshot(await readAll(reader, threadId));
  reader.notifications.length = 0;
  await reader.request("thread/subscribe", { threadId, epoch: model.epoch, afterSeq: model.seq });
  await waitTurnDone(reader, threadId, turnId, 60_000);
  for (const e of reader.events(threadId)) model.apply(e);
  const fresh = new ClientModel();
  fresh.loadSnapshot(await readAll(writer, threadId));
  assert.equal(model.seq, fresh.seq);
  assert.deepEqual(norm(model.list()), norm(fresh.list()));
  assert.equal(model.list().filter((item) => item.kind === "toolCall").length, 80);
  await reader.close();
  await writer.close();
});

test("a reader that does not subscribe still gets the provider events handed to the thread before it read", async (t) => {
  const { startDaemon, client, startThread, until, fakeOf } = await import("./helpers.js");
  const home = tmpHome("open-current-");
  const daemon = await startDaemon(home);
  const c = await client(daemon);
  const syncBefore = Persistence.prototype.syncOpenFile;
  t.after(async () => {
    Persistence.prototype.syncOpenFile = syncBefore;
    await c.close();
    await daemon.stop("test");
    fs.rmSync(home, { recursive: true, force: true });
  });
  const { threadId, turnId } = await startThread(c, "/fake say ready");
  const rt = daemon.core.thread(threadId)!;
  await until(() => !rt.activeTurn);
  const native = rt.record.native;
  const tool = { id: "current-tool", kind: "toolCall", tool: "command", title: "fixture", turnId, status: "inProgress" } as const;
  // A slow disk while a tool streams 40 000 bytes of output and the harness then reports it:
  // each output write is synced before the event that carries it is journaled.
  const syncSpool = Persistence.prototype.syncOpenFile;
  Persistence.prototype.syncOpenFile = function (fd, kind, dir) {
    if (kind !== "tool output spool") return syncSpool.call(this, fd, kind, dir);
    return new Promise<void>((resolve) => setTimeout(resolve, 300)).then(() => syncSpool.call(this, fd, kind, dir));
  };
  rt.projection = null;
  fakeOf(daemon).events.emit({ type: "itemStarted", thread: native, item: tool });
  fakeOf(daemon).events.emit({ type: "itemDelta", thread: native, itemId: tool.id, field: "output", delta: "A".repeat(40000) });
  fakeOf(daemon).events.emit({ type: "itemUpdated", thread: native, item: tool });
  await until(() => rt.journal!.itemStateAt(tool.id, rt.journal!.headSeq)?.kind === "toolCall", "the tool to be journaled");
  // Opening the tool's whole output, as a window does, without subscribing to the thread.
  const read = await c.request("item/read", { threadId, itemId: tool.id, offset: 39998, maxBytes: 6 });
  assert.equal(read.totalBytes, 40000);
  assert.equal(read.data, "AA");
});
