// Journals on demand (lazy-journals, docs/decisions/lazy-journals.md): a cleanly sealed journal opens without
// its records, an idle one drops them, and either reads them again on use. Every state a caller
// can observe must be the same as with the journal kept in memory, and crashes around unloading,
// reloading and compaction must recover like any other crash.

import { test } from "node:test";
import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { promisify } from "node:util";
import * as fs from "node:fs";
import * as path from "node:path";
import { Journal, DEFAULT_JOURNAL_OPTIONS, type JournalOptions } from "../src/session/journal.js";
import type { Item, ThreadEvent } from "../src/protocol/generated/types.js";
import { client, opId, readAll, startDaemon, startThread, tmpHome, until, waitTurnDone, type TestClient } from "./helpers.js";
import type { Daemon } from "../src/session/daemon.js";

const OPTS: JournalOptions = { ...DEFAULT_JOURNAL_OPTIONS, ceilingBytes: 1 << 30, deferCleanWriters: true, trustPreviousSeal: true };

function rng(seed: number): () => number {
  let s = seed >>> 0;
  return () => {
    s = (s + 0x6d2b79f5) >>> 0;
    let t = s;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

/** Turns of messages with deltas, large tool outputs and approval requests; ids returned. */
function fill(j: Journal, r: () => number, turns: number, first = 0): string[] {
  const ids: string[] = [];
  for (let t = first; t < first + turns; t++) {
    const turnId = `turn-${t}`;
    j.append({ type: "turnStarted", turnId, origin: "user", at: "2026-01-01T00:00:00Z" } as ThreadEvent);
    for (let i = 0; i < 1 + Math.floor(r() * 4); i++) {
      const id = `m${t}-${i}`;
      ids.push(id);
      const item = { kind: "agentMessage" as const, id, turnId, status: "inProgress" as const, text: "" };
      j.append({ type: "itemStarted", item });
      for (let d = 0; d < Math.floor(r() * 6); d++) j.append({ type: "itemDelta", itemId: id, field: "text", delta: "word ".repeat(1 + Math.floor(r() * 30)) });
      j.append({ type: "itemCompleted", item: { ...item, status: "completed", text: `final ${id}` } });
    }
    if (r() < 0.3) {
      const id = `call${t}`;
      ids.push(id);
      const item = { kind: "toolCall", id, turnId, status: "completed", tool: "commandExecution", title: "make", command: "make", output: "x".repeat(Math.floor(r() * 90_000)) } as unknown as Item;
      j.append({ type: "itemCompleted", item });
    }
    if (r() < 0.4) {
      const id = `req${t}`;
      ids.push(id);
      const card = { kind: "request", id, turnId, status: "inProgress", requestId: `r${t}`, requestKind: "approval", state: "pending", title: "Run make?" } as unknown as Item;
      j.append({ type: "itemStarted", item: card }, undefined, true);
      if (r() < 0.6) j.append({ type: "requestChanged", itemId: id, requestId: `r${t}`, state: "resolved" } as unknown as ThreadEvent);
    }
    j.append({ type: "turnCompleted", turnId, status: "completed", error: null, at: "2026-01-01T00:00:01Z" } as ThreadEvent);
  }
  return ids;
}

/** Everything a caller can read from a journal. Reading it loads an unloaded journal. */
function observe(j: Journal, ids: readonly string[]): unknown {
  const head = j.headSeq;
  const seqs = [0, Math.floor(head / 3), Math.floor(head / 2), head - 1, head].filter((n) => n >= 0);
  return {
    epoch: j.epoch,
    headSeq: head,
    trimmedThrough: j.trimmedThrough,
    complete: j.complete,
    legacyReplaySafe: j.legacyReplaySafe,
    sizeBytes: j.sizeBytes,
    entries: JSON.parse(JSON.stringify(j.entries())),
    acknowledgedBytes: j.acknowledgedBytes,
    replay: seqs.map((seq) => [seq, j.canReplay(j.epoch, seq), j.indexAfter(seq)]),
    states: ids.map((id) => seqs.map((seq) => j.itemStateAt(id, seq))),
    retained: [...j.retainedRequestItems()],
    unresolved: [...j.unresolvedRequestItems()],
    unreadable: [...j.unreadableRequestIds()],
    outputs: [...j.outputReferences()],
  };
}

test("a sealed journal opened without its records reads as the full open does", (t) => {
  const dir = tmpHome("lazy-j-");
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  for (const seed of [1, 2, 3]) {
    const jd = path.join(dir, `j${seed}`);
    const r = rng(seed);
    let j = Journal.open(jd, OPTS, true);
    const ids = fill(j, r, 30);
    j.ack("client-a", j.epoch, Math.floor(j.headSeq / 2));
    // A trim leaves request checkpoints and a trimmed prefix behind.
    j.trimThrough(Math.floor(j.headSeq / 4));
    ids.push(...fill(j, r, 10, 30));
    assert.ok(j.close());
    j = Journal.open(jd, OPTS, false);
    const full = observe(j, ids);
    assert.ok(j.close());
    const lazy = Journal.openDeferred(jd, OPTS, false);
    assert.equal(lazy.resident, false, "a sealed journal opens without its records");
    assert.equal(lazy.headSeq, (full as { headSeq: number }).headSeq);
    assert.equal(lazy.epoch, (full as { epoch: number }).epoch);
    assert.deepEqual(observe(lazy, ids), full);
    assert.equal(lazy.resident, true);
    assert.ok(lazy.close());
  }
});

test("unloading and reading again gives the same journal, and appends continue the same file", (t) => {
  const dir = tmpHome("lazy-u-");
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const a = Journal.open(path.join(dir, "a"), OPTS, true);
  const b = Journal.open(path.join(dir, "b"), OPTS, true);
  const ra = rng(5);
  const rb = rng(5);
  const ids = fill(a, ra, 20);
  fill(b, rb, 20);
  a.ack("c", a.epoch, 10);
  b.ack("c", b.epoch, 10);
  const before = observe(a, ids);
  assert.ok(a.unload());
  assert.equal(a.resident, false);
  assert.equal(a.headSeq, (before as { headSeq: number }).headSeq);
  assert.deepEqual(observe(a, ids), before);
  // Appending to an unloaded journal reads it first; the kept-open twin gets the same events.
  assert.ok(a.unload());
  ids.push(...fill(a, ra, 5, 20));
  fill(b, rb, 5, 20);
  assert.ok(a.unload());
  assert.ok(a.compact() > 0);
  assert.ok(b.compact() > 0);
  assert.deepEqual(observe(a, ids), observe(b, ids));
  assert.ok(a.close());
  assert.ok(b.close());
  const reopened = Journal.open(path.join(dir, "a"), OPTS, false);
  const twin = Journal.open(path.join(dir, "b"), OPTS, false);
  assert.deepEqual(observe(reopened, ids), observe(twin, ids));
  reopened.close();
  twin.close();
});

test("a journal is not unloaded while a write or maintenance is in flight", async (t) => {
  const dir = tmpHome("lazy-p-");
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const { Persistence } = await import("../src/util/persist.js");
  const j = Journal.open(path.join(dir, "j"), { ...OPTS, persistence: new Persistence(() => {}) }, true);
  fill(j, rng(9), 3);
  const durable = j.appendDurable({ type: "turnStarted", turnId: "late", origin: "user", at: "2026-01-01T00:00:00Z" } as ThreadEvent);
  assert.equal(j.unload(), false, "a pending durable append keeps the records");
  await durable;
  await j.drain();
  assert.equal(j.unload(), true);
  await j.drain();
  j.close();
});

test("files changed while unloaded fence the epoch: clients rebuild instead of mixing histories", (t) => {
  const dir = tmpHome("lazy-c-");
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const j = Journal.open(path.join(dir, "j"), OPTS, true);
  fill(j, rng(3), 4);
  const epoch = j.epoch;
  const head = j.headSeq;
  assert.ok(j.unload());
  fs.appendFileSync(path.join(dir, "j", "events.jsonl"), JSON.stringify({ seq: head + 1, event: { type: "turnStarted", turnId: "outside", origin: "user" } }) + "\n");
  assert.equal(j.entries().at(-1)?.seq, head + 1);
  assert.notEqual(j.epoch, epoch);
  assert.equal(j.canReplay(epoch, head), false);
  j.close();
});

test("the last turn boundary read from the end of the file matches the loaded journal", (t) => {
  const dir = tmpHome("lazy-t-");
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const r = rng(17);
  for (let n = 0; n < 6; n++) {
    const jd = path.join(dir, `j${n}`);
    const j = Journal.open(jd, OPTS, true);
    fill(j, r, 3 + n * 2);
    // Some end inside a turn, with records larger than one read chunk after the start.
    if (n % 2 === 1) {
      j.append({ type: "turnStarted", turnId: `open-${n}`, origin: "mesh", at: "2026-01-01T00:00:00Z" } as ThreadEvent);
      for (let i = 0; i < n; i++) j.append({ type: "itemCompleted", item: { kind: "agentMessage", id: `big${i}`, turnId: `open-${n}`, status: "completed", text: "y".repeat(70_000 + i) } });
    }
    const predicates: Array<(event: ThreadEvent) => boolean> = [
      (event) => event.type === "turnCompleted" || event.type === "turnStarted",
      (event) => event.type === "turnStarted",
      (event) => event.type === "itemStarted",
      () => false,
    ];
    const expected = predicates.map((p) => j.entries().findLast(({ event }) => p(event)));
    assert.ok(j.close());
    const lazy = Journal.openDeferred(jd, OPTS, false);
    assert.equal(lazy.resident, false);
    for (const [i, p] of predicates.entries()) assert.deepEqual(lazy.findLastEvent(p), expected[i]);
    assert.equal(lazy.resident, false, "the tail was enough");
    lazy.close();
  }
});

// ── With the daemon ─────────────────────────────────────────────────────────────────────


async function itemsOf(c: TestClient, threadId: string): Promise<unknown[]> {
  return (await readAll(c, threadId)).flatMap((page) => page.items);
}

/**
 * Unloads until this thread's journal has left memory. A turn's end schedules compaction,
 * which can still be in flight once the journal has drained; `unload` refuses it then and the
 * next sweep takes it. (The count alone also includes the fake provider's seeded threads.)
 */
async function unloaded(d: Daemon, threadId: string): Promise<void> {
  const rt = d.core.thread(threadId)!;
  await until(() => {
    d.core.unloadIdleJournals(Date.now() + 3_600_000);
    return !rt.journal!.resident;
  }, "the journal to leave memory");
}

async function settle(d: Daemon, threadId: string): Promise<void> {
  const rt = d.core.thread(threadId)!;
  await until(() => !rt.activeTurn && rt.pendingDeltas.size === 0 && !rt.flushTimer, "the thread to be idle");
  await rt.journal!.drain();
}

test("an idle thread's journal leaves memory and reads back the same, before and after a restart", async (t) => {
  const home = tmpHome("lazy-d-");
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  let d = await startDaemon(home, { journalIdleMs: 50, journalResidentMax: 0 });
  let c = await client(d);
  const { threadId, turnId } = await startThread(c, "/fake say one two three four five six seven\n/fake tool ls => a b c");
  await c.request("thread/subscribe", { threadId, epoch: 1, afterSeq: 0 });
  await waitTurnDone(c, threadId, turnId);
  await c.request("thread/unsubscribe", { threadId });
  await settle(d, threadId);
  const before = await itemsOf(c, threadId);
  const rt = d.core.thread(threadId)!;
  await unloaded(d, threadId);
  assert.equal(rt.journal!.resident, false);
  assert.deepEqual(await itemsOf(c, threadId), before);
  // A new turn on the unloaded journal continues it.
  await unloaded(d, threadId);
  const next = await c.request("turn/start", { opId: opId(), threadId, input: [{ type: "text", text: "/fake say again" }] });
  await c.request("thread/subscribe", { threadId, epoch: rt.journal!.epoch, afterSeq: rt.journal!.headSeq });
  await waitTurnDone(c, threadId, next.turnId);
  await c.request("thread/unsubscribe", { threadId });
  await settle(d, threadId);
  const after = await itemsOf(c, threadId);
  assert.equal(after.length, before.length + 2);
  const replay = d.core.entriesAfter(threadId, 0).entries.map((e) => e.seq);
  assert.deepEqual(replay, [...replay].sort((x, y) => x - y));
  await c.close();
  await d.stop("test");
  d = await startDaemon(home, { journalIdleMs: 50, journalResidentMax: 0 });
  c = await client(d);
  try {
    assert.equal(d.core.thread(threadId)!.journal!.resident, false, "a sealed journal is not read at start");
    assert.deepEqual(await itemsOf(c, threadId), after);
  } finally {
    await c.close();
    await d.stop("test");
  }
});

test("a pending question keeps its journal in memory and survives a restart that opens it lazily", async (t) => {
  const home = tmpHome("lazy-q-");
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  let d = await startDaemon(home, { journalIdleMs: 50, journalResidentMax: 0 });
  let c = await client(d);
  const { threadId } = await startThread(c, "/fake ask Which decoder? | Patch decoder | Rewrite");
  await c.request("thread/subscribe", { threadId, epoch: 1, afterSeq: 0 });
  await until(() => c.events(threadId).find((e) => e.event.type === "itemStarted" && (e.event as { item: Item }).item.kind === "request"), "the question");
  const rt = d.core.thread(threadId)!;
  await c.request("thread/unsubscribe", { threadId });
  d.core.unloadIdleJournals(Date.now() + 3_600_000);
  assert.equal(rt.journal!.resident, true, "a pending request pins the journal");
  await c.close();
  await d.stop("test");
  d = await startDaemon(home, { journalIdleMs: 50, journalResidentMax: 0 });
  c = await client(d);
  try {
    const request = (await itemsOf(c, threadId)).find((item) => (item as Item).kind === "request") as Extract<Item, { kind: "request" }>;
    assert.equal(request.state, "pending", "the question is neither lost nor answered by a restart");
    d.core.unloadIdleJournals(Date.now() + 3_600_000);
    assert.equal(d.core.thread(threadId)!.journal!.resident, true);
  } finally {
    await c.close();
    await d.stop("test");
  }
});

/** Runs `body` in a child daemon on `home` that ends with SIGKILL; returns what it wrote out. */
async function killed(home: string, body: string): Promise<Record<string, unknown>> {
  const child = `
    import fs from "node:fs";
    import path from "node:path";
    import { client, opId, readAll, startDaemon, startThread, until, waitTurnDone } from ${JSON.stringify(new URL("./helpers.js", import.meta.url).href)};
    const home = process.argv[1];
    const out = {};
    const save = () => fs.writeFileSync(path.join(home, "child.json"), JSON.stringify(out));
    const d = await startDaemon(home, { journalIdleMs: 50, journalResidentMax: 0 });
    const c = await client(d);
    const items = async (threadId) => (await readAll(c, threadId)).flatMap((page) => page.items);
    const unloaded = (ids) => until(() => {
      d.core.unloadIdleJournals(Date.now() + 3600000);
      return ids.every((id) => !d.core.thread(id).journal.resident);
    }, "the journals to leave memory");
    const idle = async (threadId) => {
      const rt = d.core.thread(threadId);
      await until(() => !rt.activeTurn && rt.pendingDeltas.size === 0 && !rt.flushTimer, "idle");
      await rt.journal.drain();
    };
    ${body}
    save();
    process.kill(process.pid, "SIGKILL");`;
  await assert.rejects(promisify(execFile)(process.execPath, ["--input-type=module", "-e", child, home], { timeout: 30_000 }), { signal: "SIGKILL" });
  return JSON.parse(fs.readFileSync(path.join(home, "child.json"), "utf8"));
}

test("killed right after unloading, and with a turn running on a reloaded journal: recovery is complete", async (t) => {
  const home = tmpHome("lazy-k-");
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const out = await killed(home, `
    const first = await startThread(c, "/fake say before the unload");
    await c.request("thread/subscribe", { threadId: first.threadId, epoch: 1, afterSeq: 0 });
    await waitTurnDone(c, first.threadId, first.turnId);
    await c.request("thread/unsubscribe", { threadId: first.threadId });
    await idle(first.threadId);
    out.idle = first.threadId;
    out.idleItems = await items(first.threadId);
    const second = await startThread(c, "/fake say two");
    await c.request("thread/subscribe", { threadId: second.threadId, epoch: 1, afterSeq: 0 });
    await waitTurnDone(c, second.threadId, second.turnId);
    await c.request("thread/unsubscribe", { threadId: second.threadId });
    await idle(second.threadId);
    await unloaded([first.threadId, second.threadId]);
    // The second thread reloads for a new turn, which is running when the process dies.
    const running = await c.request("turn/start", { opId: opId(), threadId: second.threadId, input: [{ type: "text", text: "/fake stall" }] });
    await until(() => d.core.thread(second.threadId).activeTurn === running.turnId, "the turn running");
    out.running = second.threadId;
    out.turn = running.turnId;
  `);
  const d = await startDaemon(home);
  const c = await client(d);
  try {
    assert.deepEqual(await itemsOf(c, out.idle as string), out.idleItems, "the unloaded journal lost nothing");
    const rt = d.core.thread(out.running as string)!;
    await until(() => !rt.activeTurn, "the dead turn to be ended");
    const end = d.core.entriesAfter(rt.id, 0).entries.findLast((e) => e.event.type === "turnCompleted")!.event as Extract<ThreadEvent, { type: "turnCompleted" }>;
    assert.equal(end.turnId, out.turn);
    const seqs = d.core.entriesAfter(rt.id, 0).entries.map((e) => e.seq);
    assert.deepEqual(seqs, [...seqs].sort((x, y) => x - y));
  } finally {
    await c.close();
    await d.stop("test");
  }
});

test("killed while compacting a reloaded journal: the journal opens whole", async (t) => {
  const home = tmpHome("lazy-m-");
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const out = await killed(home, `
    const run = await startThread(c, "/fake say first turn");
    await c.request("thread/subscribe", { threadId: run.threadId, epoch: 1, afterSeq: 0 });
    await waitTurnDone(c, run.threadId, run.turnId);
    await c.request("thread/unsubscribe", { threadId: run.threadId });
    await idle(run.threadId);
    out.thread = run.threadId;
    out.items = await items(run.threadId);
    const rt = d.core.thread(run.threadId);
    await unloaded([run.threadId]);
    // The next turn reloads the journal; folding its deltas at the end of the turn dies
    // between writing the replacement and installing it.
    const persistence = d.core.opts.persistence;
    const replace = persistence.replaceReplay.bind(persistence);
    persistence.replaceReplay = (file, parts, install) => replace(file, parts, () => {
      fs.writeFileSync(path.join(home, "child.json"), JSON.stringify(out));
      process.kill(process.pid, "SIGKILL");
      return install();
    });
    await c.request("turn/start", { opId: opId(), threadId: run.threadId, input: [{ type: "text", text: "/fake say " + "many words to stream in several deltas ".repeat(20) }] });
    await new Promise(() => {});
  `);
  const d = await startDaemon(home);
  const c = await client(d);
  try {
    const items = await itemsOf(c, out.thread as string);
    // Newest first: the interrupted turn's items, then everything from before.
    assert.deepEqual(items.slice(-(out.items as unknown[]).length), out.items);
    const last = items[0] as Item;
    assert.equal(last.kind, "agentMessage");
    assert.match((last as Extract<Item, { kind: "agentMessage" }>).text, /many words to stream in several deltas/);
  } finally {
    await c.close();
    await d.stop("test");
  }
});
