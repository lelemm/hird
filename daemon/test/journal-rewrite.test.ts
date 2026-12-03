// Journal rewrites (compaction, trimming) on filesystems that refuse the swap: Windows does not
// replace a file that has an open handle, and libuv's rename has no POSIX semantics. A rewrite
// that fails must leave the journal whole and must never abort what called it.

import { test, afterEach } from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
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

function onDisk(dir: string, file = "events.jsonl"): Array<{ seq: number }> {
  return fs.readFileSync(path.join(dir, file), "utf8").split("\n").filter(Boolean).map((l) => JSON.parse(l));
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
  // A trim swaps too.
  j.trimThrough(j.headSeq);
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
  // Appends still reach the disk.
  j.append({ type: "turnCompleted", turnId: "t1", status: "completed", at: "2026-01-01T00:00:00Z" } as ThreadEvent);
  assert.equal(onDisk(dir).length, entries + 1);
  assert.equal(logs.filter((l) => l.includes("could not rewrite")).length, 1, logs.join("\n"));
  // Once the file can be replaced again, the next rewrite catches up.
  Object.assign(fsio, real);
  j.trimThrough(3);
  assert.equal(j.trimmedThrough, 3);
  assert.equal(j.entries()[0]?.seq, 4);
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
  // Acknowledgements do not depend on the events file swap.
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

test("a question and its turn completion reach the client during an append reopen failure", async () => {
  const home = tmpHome("yaac-journal-");
  const daemon = await startDaemon(home, { coalesceMs: 0, coalesceBytes: 1, journal: { rewriteRetryMs: 60_000 } });
  const c = await client(daemon);
  try {
    const { threadId, turnId } = await startThread(c, "/fake say alpha beta gamma delta epsilon zeta eta theta");
    const rt = daemon.core.thread(threadId)!;
    const file = path.join(rt.journal!.dir, "events.jsonl");
    const renames = failEventsRenames();
    fsio.openSync = (name, flags, mode) => {
      if (name === file && flags === "a") throw eperm(name, name);
      return real.openSync(name, flags, mode);
    };
    await c.request("thread/subscribe", { threadId, epoch: 1, afterSeq: 0 });
    await waitTurnDone(c, threadId, turnId);
    assert.ok(renames.attempts > 0);

    const next = await c.request("turn/start", { opId: opId(), threadId, input: text("/fake ask Continue? | yes | no") });
    const question = await c.waitEvent(({ event }) => event.type === "itemStarted" && event.item.kind === "request", "question on fallback journal");
    assert.ok(question.event.type === "itemStarted" && question.event.item.kind === "request");
    await c.request("request/respond", { opId: opId(), threadId, requestId: question.event.item.requestId,
      response: { requestKind: "question", answers: { q1: { selected: ["yes"] } } } });
    await waitTurnDone(c, threadId, next.turnId);
    assert.equal(rt.activeTurn, null);
    const fallback = fs.readFileSync(path.join(rt.journal!.dir, "events.append.jsonl"), "utf8");
    assert.match(fallback, /"requestKind":"question"/);
    assert.match(fallback, /"type":"turnCompleted"/);
  } finally {
    await c.close();
    await daemon.stop("test");
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("events are durable when both the swap and the append reopen are denied", async () => {
  const dir = path.join(tmpHome(), "journal");
  const j = journalIn(dir);
  fill(j);
  const entries = j.entries().length;
  failEventsRenames();
  fsio.openSync = (file, flags, mode) => {
    if (file.endsWith("/events.jsonl") && flags === "a") throw eperm(file, file);
    return real.openSync(file, flags, mode);
  };
  assert.equal(j.compact(), 0);
  j.append({ type: "turnCompleted", turnId: "t1", status: "completed", at: "2026-01-01T00:00:00Z" });
  j.append({ type: "itemStarted", item: {
    id: "request:q", turnId: "t2", status: "inProgress", kind: "request",
    requestId: "q", state: "pending", requestKind: "question", questions: [],
  } }, undefined, true);
  assert.equal(onDisk(dir).length, entries);
  assert.deepEqual(onDisk(dir, "events.append.jsonl").map((e) => e.seq), [entries + 1, entries + 2]);
  const expected = JSON.parse(JSON.stringify(j.entries()));
  j.close();

  Object.assign(fsio, real);
  const reopened = journalIn(dir);
  try {
    assert.deepEqual(JSON.parse(JSON.stringify(reopened.entries())), expected, "both files replay in sequence");
    await until(() => !fs.existsSync(path.join(dir, "events.append.jsonl")), "the append recovery merge");
    assert.deepEqual(onDisk(dir), expected);
  } finally {
    reopened.close();
  }
});

test("acknowledgements checkpoint the latest position without rewriting events", async () => {
  const dir = path.join(tmpHome(), "journal");
  const j = journalIn(dir, { ackCheckpointMs: 0 });
  try {
    fill(j);
    const events = fs.readFileSync(path.join(dir, "events.jsonl"));
    const file = path.join(dir, "acks.json");
    j.ack("slow", j.epoch, 1);
    j.ack("c", j.epoch, 3);
    j.ack("c", j.epoch, 5);
    j.ack("c", j.epoch, 4);
    j.ack("oldEpoch", j.epoch + 1, 6);
    assert.equal(fs.existsSync(file), false, "nothing is written during ack");
    await until(() => fs.existsSync(file), "ack checkpoint");
    const { epoch, acks } = JSON.parse(fs.readFileSync(file, "utf8"));
    assert.equal(epoch, j.epoch);
    assert.deepEqual(Object.keys(acks), ["slow", "c"]);
    assert.equal(acks.c.seq, 5);
    assert.equal(j.trimmedThrough, 0);
    assert.deepEqual(fs.readFileSync(path.join(dir, "events.jsonl")), events);
  } finally {
    j.close();
    fs.rmSync(path.dirname(dir), { recursive: true, force: true });
  }
});

test("compaction reclaims a large acknowledged prefix in a single rewrite", async () => {
  const home = tmpHome();
  const dir = path.join(home, "journal");
  const j = journalIn(dir, { ackCheckpointMs: 0 });
  try {
    j.append({ type: "itemStarted", item: item("large", "x".repeat(1024 * 1024), "completed") });
    fill(j);
    let swaps = 0;
    fsio.renameSync = (from, to) => {
      if (to.endsWith("/events.jsonl")) swaps++;
      real.renameSync(from, to);
    };
    for (let i = 0; i < 1000; i++) j.ack("c", j.epoch, 5);
    assert.equal(swaps, 0);
    await until(() => fs.existsSync(path.join(dir, "acks.json")), "ack checkpoint");
    assert.equal(swaps, 0);
    j.compact();
    assert.equal(swaps, 1);
    assert.equal(j.trimmedThrough, 5);
    assert.equal(j.canReplay(j.epoch, 4), false);
    assert.equal(j.canReplay(j.epoch, 5), true);
    assert.deepEqual(onDisk(dir).map((e) => e.seq), [6, 7]);
  } finally {
    j.close();
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("an unclean resume fences a sequence the hub kept but the target lost", () => {
  const home = tmpHome();
  const dir = path.join(home, "journal");
  const file = path.join(dir, "events.jsonl");
  const original = journalIn(dir);
  original.append({ type: "itemStarted", item: item("a", "", "inProgress") }, undefined, true);
  original.close();
  try {
    const durable = fs.readFileSync(file);
    const module = new URL("../src/session/journal.js", import.meta.url).href;
    const crashed = spawnSync(process.execPath, ["--input-type=module", "-e", `
      import { Journal, DEFAULT_JOURNAL_OPTIONS } from ${JSON.stringify(module)};
      const journal = Journal.open(process.argv[1], DEFAULT_JOURNAL_OPTIONS, false);
      journal.append({ type: "itemDelta", itemId: "a", field: "text", delta: "lost tail" });
      journal.ack("hub", journal.epoch, journal.headSeq);
      process.kill(process.pid, "SIGKILL");
    `, dir], { encoding: "utf8" });
    assert.equal(crashed.signal, "SIGKILL", crashed.stderr);
    assert.equal(onDisk(dir).at(-1)?.seq, 2);

    // A process kill leaves OS cache intact. Construct the narrower power-loss image:
    // the durable prefix survived, along with the metadata from before the ordinary append.
    fs.writeFileSync(file, durable);
    const reopened = Journal.open(dir, { ...DEFAULT_JOURNAL_OPTIONS, uncleanStartAt: Date.now() }, false);
    try {
      assert.notEqual(reopened.epoch, original.epoch);
      assert.equal(reopened.append({ type: "itemDelta", itemId: "a", field: "text", delta: "replacement tail" }).seq, 2);
      assert.equal(reopened.canReplay(original.epoch, 2), false, "the hub must rebuild its old cached position");
      assert.equal(reopened.canReplay(reopened.epoch, 1), true);
      const state = reopened.itemStateAt("a", 2);
      assert.ok(state?.kind === "agentMessage" && state.text === "replacement tail");
    } finally {
      reopened.close();
    }
  } finally {
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("an unclean resume retains a slow client's uncheckpointed lease", () => {
  const home = tmpHome();
  const dir = path.join(home, "journal");
  const j = journalIn(dir);
  j.append({ type: "itemStarted", item: item("large", "x".repeat(1024 * 1024), "completed") });
  fill(j);
  j.close();
  try {
    const module = new URL("../src/session/journal.js", import.meta.url).href;
    const crashed = spawnSync(process.execPath, ["--input-type=module", "-e", `
      import { Journal, DEFAULT_JOURNAL_OPTIONS } from ${JSON.stringify(module)};
      const journal = Journal.open(process.argv[1], DEFAULT_JOURNAL_OPTIONS, false);
      journal.ack("slow", journal.epoch, 0);
      journal.ack("fast", journal.epoch, 5);
      process.kill(process.pid, "SIGKILL");
    `, dir], { encoding: "utf8" });
    assert.equal(crashed.signal, "SIGKILL", crashed.stderr);
    assert.equal(fs.existsSync(path.join(dir, "acks.json")), false);
    const start = Date.now();
    const retention = 7000;
    const reopened = Journal.open(dir, { ...DEFAULT_JOURNAL_OPTIONS, uncleanStartAt: start, ackRetentionMs: retention }, false);
    const epoch = reopened.epoch;
    try {
      reopened.ack("fast", epoch, 5, start);
      reopened.compact(start);
      assert.equal(reopened.trimmedThrough, 0);
      assert.equal(reopened.canReplay(epoch, 0), true);
    } finally {
      reopened.close();
    }
    // A subsequent clean restart does not erase the still-live retention fence.
    const again = journalIn(dir, { ackRetentionMs: retention });
    try {
      again.compact(start + retention - 1);
      assert.equal(again.trimmedThrough, 0);
      again.ack("fast", epoch, 5, start + retention + 1);
      again.compact(start + retention + 1);
      assert.ok(again.trimmedThrough >= 1);
      assert.ok(again.trimmedThrough <= 5);
    } finally {
      again.close();
    }
  } finally {
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("clean close syncs inherited primary and fallback tails before sealing the recovered epoch", () => {
  const home = tmpHome();
  const dir = path.join(home, "journal");
  const events = path.join(dir, "events.jsonl");
  const fallback = path.join(dir, "events.append.jsonl");
  const first = journalIn(dir);
  first.append({ type: "itemStarted", item: item("a", "", "inProgress") }, undefined, true);
  first.close();
  try {
    const durable = new Map([[events, fs.readFileSync(events)]]);
    const line = (seq: number, delta: string) => JSON.stringify({ seq, event: { type: "itemDelta", itemId: "a", field: "text", delta } }) + "\n";
    // The first process died, leaving its writes visible in cache. Its original disk image
    // covered only seq 1. The partial fallback line is truncated on recovery.
    fs.appendFileSync(events, line(2, "primary"));
    fs.writeFileSync(fallback, line(3, " fallback") + '{"seq":4');
    const handles = new Map<number, string>();
    fsio.openSync = (file, flags, mode) => {
      const fd = real.openSync(file, flags, mode);
      handles.set(fd, file);
      return fd;
    };
    fsio.syncJournal = (fd) => {
      real.syncJournal(fd);
      const file = handles.get(fd)!;
      durable.set(file, fs.readFileSync(file));
    };

    const recovered = Journal.open(dir, { ...DEFAULT_JOURNAL_OPTIONS, uncleanStartAt: Date.now() }, false);
    assert.equal(recovered.headSeq, 3);
    assert.equal(recovered.close(), true);
    assert.ok(durable.has(fallback), "the fallback inode was synced");
    assert.equal(durable.get(events)!.toString().split("\n").filter(Boolean).length, 2);
    // The second failure loses only work still outside the barriers reached during close.
    for (const [file, bytes] of durable) fs.writeFileSync(file, bytes);
    const sealed = Journal.open(dir, DEFAULT_JOURNAL_OPTIONS, false);
    try {
      assert.equal(sealed.epoch, recovered.epoch);
      assert.equal(sealed.canReplay(recovered.epoch, 1), true);
      assert.equal(sealed.append({ type: "itemDelta", itemId: "a", field: "text", delta: " new" }).seq, 4);
      assert.deepEqual(sealed.entries().map(({ seq }) => seq), [1, 2, 3, 4]);
    } finally {
      sealed.close();
    }
  } finally {
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("failure syncing a recovered data inode withholds clean sealing", () => {
  const home = tmpHome();
  const dir = path.join(home, "journal");
  const first = journalIn(dir);
  fill(first);
  first.close();
  try {
    const recovered = Journal.open(dir, { ...DEFAULT_JOURNAL_OPTIONS, uncleanStartAt: Date.now() }, false);
    fsio.syncJournal = () => { throw new Error("inherited data fsync failed"); };
    assert.equal(recovered.close(), false);
  } finally {
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("a clean downgrade exports the unexpired recovery fence as a legacy lease", () => {
  const home = tmpHome();
  const dir = path.join(home, "journal");
  const start = Date.now();
  const first = journalIn(dir);
  fill(first);
  first.close();
  try {
    const recovered = Journal.open(dir, { ...DEFAULT_JOURNAL_OPTIONS, uncleanStartAt: start }, false);
    recovered.ack("fast", recovered.epoch, 5, start);
    assert.equal(recovered.close(), true);

    const legacy = JSON.parse(fs.readFileSync(path.join(dir, "meta.json"), "utf8"));
    const leases = Object.values(legacy.acks) as Array<{ seq: number; at: number }>;
    const withinLease = start + DEFAULT_JOURNAL_OPTIONS.ackRetentionMs - 1;
    const retained = leases.filter(({ at }) => withinLease - at <= DEFAULT_JOURNAL_OPTIONS.ackRetentionMs);
    assert.equal(Math.min(...retained.map(({ seq }) => seq)), legacy.trimmedThrough);
    assert.equal(legacy.acks.fast.seq, 5);
  } finally {
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("a crash before an ack checkpoint preserves the original journal positions and replay", () => {
  const home = tmpHome();
  const dir = path.join(home, "journal");
  const j = journalIn(dir);
  fill(j);
  j.close();
  try {
    const module = new URL("../src/session/journal.js", import.meta.url).href;
    const result = spawnSync(process.execPath, ["--input-type=module", "-e", `
      import { Journal, DEFAULT_JOURNAL_OPTIONS } from ${JSON.stringify(module)};
      const journal = Journal.open(process.argv[1], DEFAULT_JOURNAL_OPTIONS, false);
      journal.ack("c", journal.epoch, 4);
      process.kill(process.pid, "SIGKILL");
    `, dir], { encoding: "utf8" });
    assert.equal(result.signal, "SIGKILL", result.stderr);
    assert.equal(fs.existsSync(path.join(dir, "acks.json")), false);
    const reopened = journalIn(dir);
    try {
      assert.equal(reopened.epoch, j.epoch);
      assert.equal(reopened.headSeq, j.headSeq);
      assert.equal(reopened.canReplay(j.epoch, 4), true);
      assert.deepEqual(reopened.entries().slice(reopened.indexAfter(4)).map((e) => e.seq), [5, 6]);
    } finally {
      reopened.close();
    }
  } finally {
    fs.rmSync(home, { recursive: true, force: true });
  }
});
