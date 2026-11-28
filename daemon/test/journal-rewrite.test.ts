// Journal rewrites (compaction, trimming) on filesystems that refuse the swap: Windows does not
// replace a file that has an open handle, and libuv's rename has no POSIX semantics. A rewrite
// that fails must leave the journal whole and must never abort what called it.

import { test, afterEach } from "node:test";
import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as path from "node:path";
import { Journal, DEFAULT_JOURNAL_OPTIONS, type JournalOptions } from "../src/session/journal.js";
import { fsio } from "../src/util/fsx.js";
import { client, opId, startDaemon, text, startThread, tmpHome, until, waitTurnDone } from "./helpers.js";
import { threadDirName } from "../src/session/thread.js";
import type { Item, ThreadEvent } from "../src/protocol/generated/types.js";

const real = { ...fsio };

afterEach(() => {
  Object.assign(fsio, real);
});

function eperm(from: string, to: string): Error {
  return Object.assign(new Error(`EPERM: operation not permitted, rename '${from}' -> '${to}'`), { code: "EPERM", errno: -4048, syscall: "rename" });
}

/** Windows semantics: a rename fails while the source or the target has an open handle. */
function emulateWindows(): void {
  const open = new Map<number, string>();
  fsio.openSync = (file, flags, mode) => {
    const fd = real.openSync(file, flags, mode);
    open.set(fd, path.resolve(file));
    return fd;
  };
  fsio.closeSync = (fd) => {
    open.delete(fd);
    real.closeSync(fd);
  };
  fsio.renameSync = (from, to) => {
    const held = new Set(open.values());
    if (held.has(path.resolve(from)) || held.has(path.resolve(to))) throw eperm(from, to);
    real.renameSync(from, to);
  };
}

/** Every rename onto an events file fails (something else holds it). */
function failEventsRenames(): { attempts: number } {
  const n = { attempts: 0 };
  fsio.renameSync = (from, to) => {
    if (to.endsWith("events.jsonl")) {
      n.attempts++;
      throw eperm(from, to);
    }
    real.renameSync(from, to);
  };
  return n;
}

const item = (id: string, text: string, status: "inProgress" | "completed"): Item =>
  ({ id, turnId: "t1", status, kind: "agentMessage", text }) as Item;

/** One item streamed in deltas and completed: compaction has a run to fold. */
function fill(j: Journal, id = "a"): void {
  j.append({ type: "itemStarted", item: item(id, "", "inProgress") } as ThreadEvent);
  for (const w of ["one ", "two ", "three ", "four"]) j.append({ type: "itemDelta", itemId: id, field: "text", delta: w } as ThreadEvent);
  j.append({ type: "itemCompleted", item: item(id, "one two three four", "completed") } as ThreadEvent);
}

function onDisk(dir: string): unknown[] {
  return fs.readFileSync(path.join(dir, "events.jsonl"), "utf8").split("\n").filter(Boolean).map((l) => JSON.parse(l));
}

function journalIn(dir: string, extra: Partial<JournalOptions> = {}): Journal {
  return Journal.open(dir, { ...DEFAULT_JOURNAL_OPTIONS, rewriteRetryMs: 0, ...extra }, true);
}

test("compaction works under Windows rename semantics (own append handle closed for the swap)", () => {
  emulateWindows();
  const dir = path.join(tmpHome(), "journal");
  const j = journalIn(dir);
  fill(j);
  assert.equal(j.compact(), 3);
  assert.deepEqual(onDisk(dir), JSON.parse(JSON.stringify(j.entries())));
  // Appends go on after the swap, into the new file.
  j.append({ type: "turnCompleted", turnId: "t1", status: "completed", at: "2026-01-01T00:00:00Z" } as ThreadEvent);
  assert.equal(onDisk(dir).length, j.entries().length);
  // A trim by acknowledgement swaps too.
  j.ack("c1", j.epoch, j.headSeq);
  assert.equal(j.entries().length, 0);
  assert.equal(onDisk(dir).length, 0);
  j.close();
});

test("a failed swap keeps the journal whole, does not throw, and is logged once", () => {
  const logs: string[] = [];
  const dir = path.join(tmpHome(), "journal");
  const j = journalIn(dir, { log: (l) => logs.push(l) });
  fill(j);
  const before = fs.readFileSync(path.join(dir, "events.jsonl"));
  const entries = j.entries().length;
  const n = failEventsRenames();
  assert.equal(j.compact(), 0);
  assert.equal(j.compact(), 0);
  assert.ok(n.attempts >= 2, "the held rename was retried");
  assert.deepEqual(fs.readFileSync(path.join(dir, "events.jsonl")), before, "the events file is untouched");
  assert.equal(j.entries().length, entries);
  assert.equal(fs.existsSync(path.join(dir, "events.jsonl.tmp")), false, "no temp file is left behind");
  // An acknowledgement that wants to trim does not throw either, and its position is kept.
  j.ack("c1", j.epoch, 3);
  assert.equal(JSON.parse(fs.readFileSync(path.join(dir, "meta.json"), "utf8")).acks.c1.seq, 3);
  // Appends still reach the disk.
  j.append({ type: "turnCompleted", turnId: "t1", status: "completed", at: "2026-01-01T00:00:00Z" } as ThreadEvent);
  assert.equal(onDisk(dir).length, entries + 1);
  assert.equal(logs.filter((l) => l.includes("could not rewrite")).length, 1, logs.join("\n"));
  // Once the file can be replaced again, the next rewrite catches up.
  Object.assign(fsio, real);
  j.ack("c1", j.epoch, 3);
  assert.equal(j.compact() > 0 || j.entries().every((e) => e.event.type !== "itemDelta"), true);
  assert.deepEqual(onDisk(dir), JSON.parse(JSON.stringify(j.entries())));
  assert.ok(logs.some((l) => l.includes("works again")), logs.join("\n"));
  j.close();
  // Reopened, the journal is what was in memory.
  const k = journalIn(dir);
  assert.deepEqual(JSON.parse(JSON.stringify(k.entries())), onDisk(dir));
  assert.equal(k.headSeq, entries + 1);
  k.close();
});

test("a briefly held file is retried within the swap", () => {
  const dir = path.join(tmpHome(), "journal");
  const j = journalIn(dir);
  fill(j);
  let fails = 2;
  fsio.renameSync = (from, to) => {
    if (to.endsWith("events.jsonl") && fails-- > 0) throw eperm(from, to);
    real.renameSync(from, to);
  };
  assert.equal(j.compact(), 3);
  assert.deepEqual(onDisk(dir), JSON.parse(JSON.stringify(j.entries())));
  j.close();
});

test("after a failure, rewrites wait out the retry period", () => {
  const dir = path.join(tmpHome(), "journal");
  const j = journalIn(dir, { rewriteRetryMs: 60_000 });
  fill(j);
  const n = failEventsRenames();
  assert.equal(j.compact(), 0);
  const attempts = n.attempts;
  Object.assign(fsio, real);
  assert.equal(j.compact(), 0, "not retried at once");
  assert.equal(n.attempts, attempts);
  j.close();
});

test("a stale temp file from a rewrite that did not happen is removed on open", () => {
  const dir = path.join(tmpHome(), "journal");
  const j = journalIn(dir);
  fill(j);
  j.close();
  const events = fs.readFileSync(path.join(dir, "events.jsonl"));
  fs.writeFileSync(path.join(dir, "events.jsonl.tmp"), "");
  const k = journalIn(dir);
  assert.equal(fs.existsSync(path.join(dir, "events.jsonl.tmp")), false);
  assert.deepEqual(fs.readFileSync(path.join(dir, "events.jsonl")), events);
  assert.equal(k.entries().length, 6);
  k.close();
});

test("a turn completes (thread record and index updated) when the journal cannot be compacted", async () => {
  const home = tmpHome();
  const logs: string[] = [];
  const daemon = await startDaemon(home, { coalesceMs: 0, coalesceBytes: 1, journal: { rewriteRetryMs: 0, log: (l) => logs.push(l) } });
  const c = await client(daemon);
  const n = failEventsRenames();
  const { threadId, turnId } = await startThread(c, "/fake say alpha beta gamma delta epsilon zeta eta theta");
  await c.request("thread/subscribe", { threadId, epoch: 1, afterSeq: 0 });
  await waitTurnDone(c, threadId, turnId);
  // Acknowledgements that would trim succeed as requests.
  const head = daemon.core.position(threadId);
  await c.request("thread/ack", { threadId, epoch: head.epoch, seq: 1 });
  assert.ok(n.attempts > 0, "compaction was attempted");
  const summary = await until(() => {
    const s = daemon.core.index.get(threadId)?.summary;
    return s && s.state !== "running" && !s.turnActive ? s : null;
  }, "the index shows the turn finished");
  assert.notEqual(summary.state, "running");
  const dir = path.join(home, "threads", threadDirName(threadId));
  const record = JSON.parse(fs.readFileSync(path.join(dir, "thread.json"), "utf8"));
  assert.equal(record.updatedAt, summary.updatedAt);
  const journal = daemon.core.thread(threadId)!.journal!;
  assert.ok(journal.entries().some((e) => e.event.type === "itemDelta"), "nothing was compacted");
  assert.ok(journal.entries().some((e) => e.event.type === "turnCompleted"));
  assert.deepEqual(onDisk(path.join(dir, "journal")), JSON.parse(JSON.stringify(journal.entries())), "the journal on disk is whole");
  assert.ok(!logs.some((l) => l.includes("turnCompleted") && l.includes("failed")), logs.join("\n"));
  // Once the swap works again, the next turn's compaction catches up.
  Object.assign(fsio, real);
  const second: any = await c.request("turn/start", { opId: opId(), threadId, input: text("/fake say again and again and again") });
  await waitTurnDone(c, threadId, second.turnId);
  assert.ok(!journal.entries().some((e) => e.event.type === "itemDelta"), "the delta runs were compacted");
  assert.deepEqual(onDisk(path.join(dir, "journal")), JSON.parse(JSON.stringify(journal.entries())));
  await c.close();
  await daemon.stop("test");
});
