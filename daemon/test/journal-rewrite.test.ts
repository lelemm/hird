// Journal rewrites (compaction, trimming) on filesystems that refuse the swap: Windows does not
// replace a file that has an open handle, and libuv's rename has no POSIX semantics. A rewrite
// that fails must leave the journal whole and must never abort what called it.

import { test, afterEach } from "node:test";
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { once } from "node:events";
import * as fs from "node:fs";
import * as path from "node:path";
import { Journal, DEFAULT_JOURNAL_OPTIONS, type JournalOptions } from "../src/session/journal.js";
import { fsio } from "../src/util/fsx.js";
import { Persistence } from "../src/util/persist.js";
import { fenceRestoredHome, readLoadReport } from "../src/session/daemon.js";
import { client, fakeOf, opId, startDaemon, text, startThread, tmpHome, until, waitTurnDone } from "./helpers.js";
import { threadDirName } from "../src/session/thread.js";
import type { Item, ThreadEvent } from "../src/protocol/generated/types.js";

const real = { ...fsio };

test("journal subscribers see a single ordered prefix after each group crosses its barrier", async (t) => {
  const dir = tmpHome();
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const barriers: Array<{ release: () => void; count: number }> = [];
  const file = path.join(dir, "events.jsonl");
  const persistence = new Persistence(() => {}, {
    append: async () => assert.fail("journal event writes use the open replay inode"),
    sync: () => new Promise((release) => {
      barriers.push({ release, count: fs.readFileSync(file, "utf8").trim().split("\n").length });
    }),
  });
  const journal = Journal.open(dir, { ...DEFAULT_JOURNAL_OPTIONS, persistence }, true);
  const event = (value: string): ThreadEvent => ({ type: "itemDelta", itemId: "item", field: "text", delta: value });
  const seen: number[] = [];
  journal.onAppend((entry) => {
    seen.push(entry.seq);
    if (entry.seq === 1) journal.append(event("from a listener"));
  });
  try {
    const first = journal.appendDurable(event("one"));
    journal.append(event("two"));
    const third = journal.appendDurable(event("three"));
    const started = await until(() => barriers[0]);
    assert.equal(started.count, 3);
    const fourth = journal.appendDurable(event("four"));
    assert.deepEqual(journal.entries(), []);
    assert.equal(journal.canReplay(journal.epoch, 1), false);
    started.release();
    assert.deepEqual((await Promise.all([first, third])).map(({ seq }) => seq), [1, 3]);
    assert.deepEqual(seen, [1, 2, 3]);
    const next = await until(() => barriers[1]);
    assert.equal(next.count, 5);
    next.release();
    assert.equal((await fourth).seq, 4);
    assert.deepEqual(seen, [1, 2, 3, 4, 5]);
  } finally {
    for (const barrier of barriers) barrier.release();
    // A failure before the second sync was scheduled still lets it finish during cleanup.
    const draining = setInterval(() => { for (const barrier of barriers) barrier.release(); }, 1);
    try {
      await journal.drain();
      assert.equal(journal.close(), true);
      assert.equal(await persistence.close(), true);
    } finally {
      clearInterval(draining);
    }
  }
});

test("an unsuccessful journal barrier fences its uncommitted suffix", async (t) => {
  const dir = tmpHome();
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const error = Object.assign(new Error("could not sync the journal"), { code: "ENOSPC" });
  const persistence = new Persistence(() => {}, {
    append: async () => assert.fail("journal event writes use the open replay inode"),
    sync: async () => { throw error; },
  });
  const journal = Journal.open(dir, { ...DEFAULT_JOURNAL_OPTIONS, persistence }, true);
  const event: ThreadEvent = { type: "itemDelta", itemId: "item", field: "text", delta: "withheld" };
  try {
    const first = assert.rejects(journal.appendDurable(event), { code: "ENOSPC" });
    journal.append(event);
    const third = assert.rejects(journal.appendDurable(event), { code: "ENOSPC" });
    await Promise.all([first, third]);
    assert.equal(journal.headSeq, 0);
    assert.deepEqual(journal.entries(), []);
    assert.throws(() => journal.append(event), { code: "ENOSPC" });
  } finally {
    await journal.drain();
    assert.equal(journal.close(), false);
    assert.equal(await persistence.close(), false);
  }
});

afterEach(() => {
  Object.assign(fsio, real);
});

test("a verified unchanged journal keeps its append writer closed and reuses its seal", (t) => {
  const dir = path.join(tmpHome(), "journal");
  t.after(() => fs.rmSync(path.dirname(dir), { recursive: true, force: true }));
  const opts = { ...DEFAULT_JOURNAL_OPTIONS, deferCleanWriters: true };
  const original = Journal.open(dir, opts, true);
  fill(original);
  const now = Date.now();
  original.ack("slow", original.epoch, 1, now - 1000);
  assert.equal(original.close(), true);

  let directorySyncs = 0;
  fsio.syncJournalDirectory = (directory) => {
    directorySyncs++;
    real.syncJournalDirectory(directory);
  };
  const unchanged = Journal.open(dir, opts, false);
  assert.equal(unchanged.appendOpen, false);
  assert.equal(unchanged.entries().length, 6);
  assert.equal(unchanged.close(), true);
  assert.equal(directorySyncs, 0);

  const renewed = Journal.open(dir, opts, false);
  renewed.touch("slow", now);
  assert.equal(renewed.appendOpen, false);
  assert.equal(renewed.close(), true);
  const marker = JSON.parse(fs.readFileSync(path.join(dir, "meta.json"), "utf8"));
  assert.deepEqual(marker.acks.slow, { seq: 1, at: now });
  assert.equal(directorySyncs, 1);

  const reopened = Journal.open(dir, opts, false);
  assert.equal(reopened.appendOpen, false);
  reopened.append({ type: "itemDelta", itemId: "target", field: "text", delta: "new write" });
  assert.equal(reopened.appendOpen, true);
  assert.equal(reopened.close(), true);
});

test("a legacy or copied journal must seal its replay before the root can say clean", { skip: process.platform === "win32" }, async (t) => {
  const home = tmpHome();
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const stateFile = path.join(home, "state.json");
  const state = () => JSON.parse(fs.readFileSync(stateFile, "utf8"));
  const seed = await startDaemon(home);
  const c = await client(seed);
  let threadId: string;
  try {
    ({ threadId } = await startThread(c, "/fake say hello"));
    await until(() => !seed.core.thread(threadId)?.activeTurn);
  } finally {
    await c.close();
    await seed.stop("seed");
  }
  const dir = path.join(home, "threads", threadDirName(threadId), "journal");
  const events = path.join(dir, "events.jsonl");
  const meta = path.join(dir, "meta.json");
  const simulateLegacyStop = () => {
    const prior = JSON.parse(fs.readFileSync(meta, "utf8"));
    const seq = prior.headSeq + 1;
    fs.appendFileSync(events, JSON.stringify({ seq, event: { type: "itemDelta", itemId: "legacy", field: "text", delta: "inherited tail" } }) + "\n");
    fs.writeFileSync(meta, JSON.stringify({ ...prior, headSeq: seq }));
    fs.writeFileSync(stateFile, JSON.stringify({ stateFormat: 1, clean: true }));
    return seq;
  };
  const tail = simulateLegacyStop();
  const inherited = await startDaemon(home);
  const example = inherited.core.thread(threadId)!.journal!;
  const inheritedCount = inherited.core.allThreads().filter(({ journal }) => journal?.needsInheritedSeal).length;
  const replay = fs.statSync(events);
  const sync = Persistence.prototype.syncOpenFile;
  let barriers = 0;
  let entered!: () => void;
  let release!: () => void;
  const waiting = new Promise<void>((resolve) => { entered = resolve; });
  const held = new Promise<void>((resolve) => { release = resolve; });
  Persistence.prototype.syncOpenFile = function (fd, kind, dir) {
    if (kind !== "journal inherited replay") return sync.call(this, fd, kind, dir);
    const opened = fs.fstatSync(fd);
    if (opened.dev !== replay.dev || opened.ino !== replay.ino) return sync.call(this, fd, kind, dir);
    barriers++;
    entered();
    return held.then(() => sync.call(this, fd, kind, dir));
  };
  try {
    assert.equal(example.needsInheritedSeal, true);
    assert.ok(example.entries().some(({ seq, event }) => seq === tail && event.type === "itemDelta" && event.delta === "inherited tail"));
    const stopping = inherited.stop("inherited journal");
    await waiting;
    assert.equal(state().clean, false);
    assert.equal(state().legacyCheckpoint, undefined);
    await until(() => readLoadReport(home).includes(`inherited journal seals processed: 0/${inheritedCount}`), "the offline progress report");
    assert.ok(readLoadReport(home).includes(`runtime: Node ${process.versions.node}`));
    // Release 1083 reconnects with backoff after a failed bridge. Each connection attempt
    // must leave ownership and the predecessor's current seal unchanged.
    const owner = fs.readFileSync(path.join(home, "run", "owner.json"));
    const dirty = fs.readFileSync(stateFile);
    const refusals: string[] = [];
    for (let i = 0; i < 2; i++) {
      await assert.rejects(startDaemon(home, { writerWaitMs: 10, sealWaitMs: 60 }), (error: Error) => {
        refusals.push(error.message);
        return error.message.includes(`one-time upgrade seal, 0 of ${inheritedCount} journals; connect again in a moment`);
      });
    }
    assert.equal(refusals[0], refusals[1]);
    assert.deepEqual(fs.readFileSync(path.join(home, "run", "owner.json")), owner);
    assert.deepEqual(fs.readFileSync(stateFile), dirty);
    assert.equal(barriers, 1);
    release();
    await stopping;
    assert.equal(state().journalSeal, 1);
    assert.equal(state().legacyCheckpoint, undefined, "format 2 requires rollback before using a format-1 reader");
  } finally {
    release();
    Persistence.prototype.syncOpenFile = sync;
    await inherited.stop("cleanup");
  }
  const unchanged = await startDaemon(home);
  try {
    assert.equal(unchanged.core.thread(threadId)!.journal!.needsInheritedSeal, false);
  } finally {
    await unchanged.stop("cleanup");
  }
  fs.copyFileSync(events, `${events}.copy`);
  fs.renameSync(`${events}.copy`, events);
  const copied = await startDaemon(home, { noSocket: true });
  try {
    assert.equal(copied.core.thread(threadId)!.journal!.needsInheritedSeal, true);
  } finally {
    await copied.stop("cleanup");
  }
  const nextTail = simulateLegacyStop();
  const reupgrade = await startDaemon(home, { noSocket: true });
  try {
    assert.equal(reupgrade.core.thread(threadId)!.journal!.needsInheritedSeal, true);
    assert.ok(reupgrade.core.thread(threadId)!.journal!.entries().some(({ seq, event }) => seq === nextTail && event.type === "itemDelta" && event.delta === "inherited tail"));
  } finally {
    await reupgrade.stop("cleanup");
  }
});

test("a parked trim cannot publish after journal close and ownership handover", async (t) => {
  const home = tmpHome();
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const dir = path.join(home, "journal");
  const oldOwner = new Persistence(() => {});
  const old = Journal.open(dir, { ...DEFAULT_JOURNAL_OPTIONS, owner: oldOwner }, true);
  fill(old);
  let release!: () => void;
  const held = new Promise<void>((resolve) => { release = resolve; });
  const trim = assert.rejects(held.then(() => old.trimThrough(2)), /journal .* is closed/);
  assert.equal(old.close(), true);
  assert.equal(await oldOwner.close(), true);

  const successorOwner = new Persistence(() => {});
  const successor = Journal.open(dir, { ...DEFAULT_JOURNAL_OPTIONS, owner: successorOwner }, false);
  const file = path.join(dir, "events.jsonl");
  try {
    successor.append({ type: "itemDelta", itemId: "successor", field: "text", delta: "successor data" }, undefined, true);
    const latest = fs.readFileSync(file);
    release();
    await trim;
    assert.throws(() => old.compact(), /journal .* is closed/);
    assert.throws(() => old.destroy(), /journal .* is closed/);
    assert.deepEqual(fs.readFileSync(file), latest);
  } finally {
    release();
    assert.equal(successor.close(), true);
    await successorOwner.close();
  }

  const abandonedOwner = new Persistence(() => {});
  const abandoned = Journal.open(dir, { ...DEFAULT_JOURNAL_OPTIONS, owner: abandonedOwner }, false);
  assert.equal(await abandonedOwner.close(), true);
  try {
    assert.throws(() => abandoned.trimThrough(2), /persistence is stopping/);
    assert.throws(() => abandoned.compact(), /persistence is stopping/);
    assert.throws(() => abandoned.ack("client", abandoned.epoch, abandoned.headSeq), /persistence is stopping/);
    assert.throws(() => abandoned.touch("client"), /persistence is stopping/);
    assert.throws(() => abandoned.destroy(), /persistence is stopping/);
  } finally {
    abandoned.abandon();
  }
});

test("a restored home resets an acknowledged cursor before assigning that sequence again", { skip: process.platform === "win32" }, async (t) => {
  const dir = tmpHome();
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const home = path.join(dir, "home"), backup = path.join(dir, "backup");
  let daemon = await startDaemon(home);
  let c = await client(daemon);
  const item = (text: string, turnId: string): Item => ({ id: "history", turnId, status: "completed", kind: "agentMessage", text });
  try {
    const { threadId, turnId } = await startThread(c, "/fake say seed");
    await until(() => !daemon.core.thread(threadId)?.activeTurn);
    await c.close();
    await daemon.stop("capture backup");
    fs.cpSync(home, backup, { recursive: true });
    daemon = await startDaemon(home);
    c = await client(daemon);
    const original = daemon.core.thread(threadId)!.journal!;
    const epoch = original.epoch;
    const a = original.append({ type: "itemCompleted", item: item("before restore", turnId) }, undefined, true);
    await c.request("thread/subscribe", { threadId, epoch, afterSeq: a.seq - 1 });
    await c.waitEvent((entry) => entry.seq === a.seq, "the old transcript event");
    await c.request("thread/ack", { threadId, epoch, seq: a.seq });
    await c.close();
    await daemon.stop("restore backup");
    fs.renameSync(home, path.join(dir, "retired"));
    fs.renameSync(backup, home);
    daemon = await startDaemon(home);
    c = await client(daemon);
    const restored = daemon.core.thread(threadId)!.journal!;
    const b = restored.append({ type: "itemCompleted", item: item("after restore", turnId) }, undefined, true);
    assert.equal(b.seq, a.seq);
    assert.notEqual(restored.epoch, epoch);
    assert.equal((await c.request("thread/subscribe", { threadId, epoch, afterSeq: a.seq })).mode, "reset");
    assert.ok((await c.request("thread/read", { threadId })).items.some((event: Item) => event.id === "history" && event.kind === "agentMessage" && event.text === "after restore"));
    await c.close();
    await daemon.stop("seal restored lineage");
    daemon = await startDaemon(home);
    c = await client(daemon);
    assert.equal(daemon.core.thread(threadId)!.journal!.epoch, restored.epoch);
    assert.equal((await c.request("thread/subscribe", { threadId, epoch, afterSeq: a.seq })).mode, "reset");
  } finally {
    await c.close();
    await daemon.stop("cleanup");
  }
});

test("an offline restore fence is idempotent and resets an unchanged journal before serving", async (t) => {
  const home = tmpHome();
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  let daemon = await startDaemon(home);
  let c = await client(daemon);
  const marker = path.join(home, "state.json");
  const state = () => JSON.parse(fs.readFileSync(marker, "utf8"));
  try {
    const { threadId } = await startThread(c, "/fake say seed");
    await until(() => !daemon.core.thread(threadId)?.activeTurn);
    const { epoch, headSeq: seq } = daemon.core.thread(threadId)!.journal!;
    await assert.rejects(fenceRestoredHome(home), /hirdd PID \d+ still owns/);
    assert.equal(state().restoreFence, undefined);
    await c.close();
    await daemon.stop("restore without inode changes");
    assert.equal(state().clean, true);
    assert.match(await fenceRestoredHome(home), /restore fence pending/);
    const pending = state();
    assert.equal(pending.clean, false);
    assert.match(readLoadReport(home), /restore fence: pending/);
    await fenceRestoredHome(home);
    assert.deepEqual(state(), pending);
    daemon = await startDaemon(home);
    c = await client(daemon);
    assert.match(readLoadReport(home), /restore fence: applied/);
    assert.equal((await c.request("thread/subscribe", { threadId, epoch, afterSeq: seq })).mode, "reset");
    await c.close();
    await daemon.stop("certify restored state");
    assert.equal(state().clean, true);
    assert.equal(state().restoreFence.requestedAt, pending.restoreFence.requestedAt);
    assert.match(readLoadReport(home), /restore fence: applied/);
  } finally {
    await c.close();
    await daemon.stop("cleanup");
  }
});

test("a killed offline restore leaves a tagged lock the next writer can clear", { skip: process.platform !== "linux" }, async (t) => {
  const home = tmpHome();
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const stateFile = path.join(home, "state.json");
  fs.writeFileSync(stateFile, '{"stateFormat":1,"clean":true}\n');
  const preload = path.join(home, "kill-after-restore.mjs");
  fs.writeFileSync(preload, `
    import fs from 'node:fs';
    import { syncBuiltinESMExports } from 'node:module';
    const sync = fs.fsyncSync;
    fs.fsyncSync = (fd) => {
      sync(fd);
      if (fs.readlinkSync('/proc/self/fd/' + fd) === ${JSON.stringify(home)}) process.kill(process.pid, 'SIGKILL');
    };
    syncBuiltinESMExports();
  `);
  const command = new URL("../src/main.js", import.meta.url);
  const killed = spawnSync(process.execPath, ["--no-turbofan", "--import", preload, command.pathname, "restore", "--fence"], {
    env: { ...process.env, HIRD_HOME: home, HIRD_SOCKET: path.join(home, "run", "hirdd.sock") }, encoding: "utf8", timeout: 30_000,
  });
  assert.equal(killed.signal, "SIGKILL", killed.stderr);
  const lock = path.join(home, "run", "startup.lock");
  assert.ok(fs.lstatSync(lock).isFile());
  const pending = JSON.parse(fs.readFileSync(stateFile, "utf8"));
  assert.ok(pending.restoreFence.requestedAt);
  assert.equal(pending.clean, false);
  assert.match(readLoadReport(home), /restore lock: pending verification/);
  const d = await startDaemon(home);
  try {
    assert.equal(fs.existsSync(lock), false);
    assert.match(readLoadReport(home), /restore lock: cleared after an interrupted offline fence/);
    assert.match(readLoadReport(home), /restore fence: applied/);
  } finally {
    await d.stop("test cleanup");
  }
});

test("either same-epoch cursor ahead of a contiguous replay head forces a fresh epoch", async (t) => {
  const home = tmpHome();
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  for (const kind of ["advisory", "shutdown", "another epoch"] as const) {
    await t.test(kind, () => {
      const dir = path.join(home, kind);
      const opts = { ...DEFAULT_JOURNAL_OPTIONS, deferCleanWriters: true };
      const first = Journal.open(dir, opts, true);
      fill(first);
      const { epoch, headSeq } = first;
      assert.equal(first.close(), true);
      const acks = { hub: { seq: headSeq + 1, at: Date.now() } };
      if (kind === "shutdown") {
        const file = path.join(dir, "meta.json");
        fs.writeFileSync(file, JSON.stringify({ ...JSON.parse(fs.readFileSync(file, "utf8")), acks }));
      } else {
        fs.writeFileSync(path.join(dir, "acks.json"), JSON.stringify({ epoch: kind === "another epoch" ? epoch + 1 : epoch, acks }));
      }
      const recovered = Journal.open(dir, opts, false);
      try {
        assert.equal(recovered.epoch === epoch, kind === "another epoch");
        assert.equal(recovered.entries().length, 6);
      } finally {
        assert.equal(recovered.close(), true);
      }
    });
  }
});

test("a killed inherited seal resumes data barriers for only the unsealed replay inodes", { skip: process.platform !== "linux" }, async (t) => {
  const home = tmpHome();
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const seed = await startDaemon(home);
  const c = await client(seed);
  const ids: string[] = [];
  try {
    for (let i = 0; i < 4; i++) ids.push((await startThread(c, `/fake say worker ${i}`)).threadId);
    await until(() => ids.every((id) => !seed.core.thread(id)?.activeTurn));
  } finally {
    await c.close();
    await seed.stop("capture legacy state");
  }
  const state = path.join(home, "state.json");
  fs.writeFileSync(state, '{"stateFormat":1,"clean":true}\n');
  const workerMeta = ids.map(id => path.join(home, "threads", threadDirName(id), "journal", "meta.json"));
  for (const file of workerMeta) {
    const meta = JSON.parse(fs.readFileSync(file, "utf8"));
    delete meta.sealedInodes;
    fs.writeFileSync(file, JSON.stringify(meta));
  }
  const env = { HIRD_FAKE_PROVIDER: "0", HIRD_CODEX_PROVIDER: "0", HIRD_CLAUDE_PROVIDER: "0" };
  const child = spawnSync(process.execPath, ["--no-turbofan", "--no-maglev", "--input-type=module", "-e", `
    import fs from 'node:fs';
    import { startDaemon } from ${JSON.stringify(new URL("./helpers.js", import.meta.url).href)};
    import { Persistence } from ${JSON.stringify(new URL("../src/util/persist.js", import.meta.url).href)};
    const d = await startDaemon(${JSON.stringify(home)}, { noSocket: true, env: ${JSON.stringify(env)} });
    const publish = Persistence.prototype.replaceStream;
    const workerMeta = new Set(${JSON.stringify(workerMeta)});
    let sealing = false;
    Persistence.prototype.replaceStream = async function(file, kind, parts) {
      if (kind !== 'journal inherited metadata' || !workerMeta.has(file)) return publish.call(this, file, kind, parts);
      if (sealing) return new Promise(() => {});
      sealing = true;
      await publish.call(this, file, kind, parts);
      fs.writeSync(1, file);
      process.kill(process.pid, 'SIGKILL');
    };
    await d.stop('first upgrade');
  `], { encoding: "utf8", timeout: 30_000 });
  assert.equal(child.signal, "SIGKILL", child.stderr);
  assert.equal(JSON.parse(fs.readFileSync(state, "utf8")).clean, false);
  const sealed = path.join(path.dirname(child.stdout), "events.jsonl");
  const successor = await startDaemon(home, { noSocket: true, env });
  const sync = Persistence.prototype.syncOpenFile;
  const flushed = new Set<string>();
  Persistence.prototype.syncOpenFile = function (fd, kind, dir) {
    if (kind === "journal inherited replay") flushed.add(fs.readlinkSync(`/proc/self/fd/${fd}`));
    return sync.call(this, fd, kind, dir);
  };
  try {
    await successor.stop("resume incomplete upgrade seal");
    const workerReplay = workerMeta.map(file => path.join(path.dirname(file), "events.jsonl"));
    assert.ok(workerReplay.includes(sealed));
    assert.deepEqual(workerReplay.filter(file => flushed.has(file)), workerReplay.filter(file => file !== sealed));
    assert.equal(JSON.parse(fs.readFileSync(state, "utf8")).clean, true);
  } finally {
    Persistence.prototype.syncOpenFile = sync;
    await successor.stop("cleanup");
  }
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
  fsio.rename = async (from, to) => {
    if (to.endsWith("events.jsonl")) {
      n.attempts++;
      throw eperm(from, to);
    }
    await real.rename(from, to);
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

test("a held maintenance swap completes the turn and preserves a later question, ack and trim", async () => {
  const home = tmpHome("hird-journal-maintenance-");
  const daemon = await startDaemon(home, { coalesceMs: 0, coalesceBytes: 1 });
  const c = await client(daemon);
  let enter!: () => void;
  const installing = new Promise<void>(resolve => { enter = resolve; });
  let release!: () => void;
  const hold = new Promise<void>(resolve => { release = resolve; });
  let blocked = false;
  fsio.rename = async (from, to) => {
    if (!blocked && path.basename(to) === "events.jsonl") {
      blocked = true;
      enter();
      await hold;
    }
    await real.rename(from, to);
  };
  try {
    const { threadId, turnId } = await startThread(c, "/fake say One two three four five six seven eight.");
    await c.request("thread/subscribe", { threadId, epoch: 1, afterSeq: 0 });
    await waitTurnDone(c, threadId, turnId);
    await installing;
    await c.request("ping", {});
    const rt = daemon.core.thread(threadId)!;
    const journal = rt.journal!;
    assert.equal(rt.activeTurn, null);
    assert.ok(journal.entries().some(({ event }) => event.type === "turnCompleted" && event.turnId === turnId));
    const head = journal.headSeq;
    const trim = journal.entries()[0]!.seq;
    await c.request("thread/ack", { threadId, epoch: journal.epoch, seq: trim });
    journal.trimThrough(trim);
    let acknowledged = false;
    const requestId = "during-compaction";
    const receipt = new Promise<void>((resolve, reject) => {
      fakeOf(daemon).events.emit({ type: "requestRaised", thread: rt.record.native, turnId, requestId, blocking: true,
        request: { requestKind: "question", questions: [{ id: "q", text: "Keep this?", options: [] }] },
        persisted: error => { acknowledged = true; if (error) reject(error); else resolve(); } });
    });
    void receipt.catch(() => {});
    await until(() => fs.existsSync(path.join(rt.dir, "requests.json")) &&
      fs.readFileSync(path.join(rt.dir, "requests.json"), "utf8").includes(requestId));
    assert.equal(journal.headSeq, head);
    assert.equal(acknowledged, false);
    release();
    await receipt;
    await until(() => journal.trimmedThrough >= trim, "the queued trim");
    const run = journal.entries().find(entry => entry.through !== undefined)!;
    assert.equal(run.event.type, "itemUpdated");
    assert.equal(journal.indexAfter(run.seq - 1), journal.indexAfter(run.through! - 1));
    assert.ok(journal.indexAfter(run.through!) > journal.indexAfter(run.seq - 1));
    assert.equal(journal.headSeq, head + 1);
    assert.equal(journal.itemStateAt(`request:${requestId}`, journal.headSeq)?.kind, "request");
    assert.deepEqual(onDisk(journal.dir), JSON.parse(JSON.stringify(journal.entries())));
  } finally {
    release();
    await c.close();
    await daemon.stop("test");
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("maintenance retains a newly arrived slower lease before selecting the replacement name", async () => {
  const dir = tmpHome("hird-journal-lease-");
  const persistence = new Persistence(() => {});
  const journal = journalIn(dir, { persistence });
  journal.enableMaintenance(() => {});
  const open = fs.promises.open;
  let ready!: () => void;
  const staging = new Promise<void>(resolve => { ready = resolve; });
  let release!: () => void;
  const hold = new Promise<void>(resolve => { release = resolve; });
  try {
    const large = item("large", "L".repeat(1024 * 1024), "completed");
    journal.append({ type: "itemCompleted", item: large });
    fill(journal);
    journal.ack("fast", journal.epoch, 1);
    const before = journal.entries().length;
    fs.promises.open = (async (...args: Parameters<typeof open>) => {
      const handle = await open(...args);
      if (args[0] === path.join(dir, "events.jsonl.tmp")) {
        const sync = handle.sync.bind(handle);
        handle.sync = async () => { ready(); await hold; return sync(); };
      }
      return handle;
    }) as typeof open;
    const folding = journal.maintain(true);
    await staging;
    journal.ack("slow", journal.epoch, 0);
    release();
    await folding;
    assert.equal(journal.trimmedThrough, 0);
    assert.equal(journal.canReplay(journal.epoch, 0), true);
    assert.equal(onDisk(dir).length, before);
    assert.equal(journal.itemStateAt(large.id, 1)?.id, large.id);
  } finally {
    release();
    fs.promises.open = open;
    await journal.drain();
    await journal.closeDurably(persistence);
    await persistence.close();
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("the ceiling schedules a committed trim even while the turn remains active", async () => {
  const dir = tmpHome("hird-journal-active-ceiling-");
  const persistence = new Persistence(() => {});
  const journal = journalIn(dir, { persistence, ceilingBytes: 1024 });
  let scheduled = false;
  journal.enableMaintenance(() => { scheduled = true; });
  try {
    journal.append({ type: "itemStarted", item: item("active", "", "inProgress") });
    for (let index = 0; index < 6; index++) journal.append({ type: "itemDelta", itemId: "active", field: "text", delta: "x".repeat(200) });
    assert.equal(scheduled, true);
    const head = journal.headSeq;
    await journal.maintain(false);
    assert.ok(journal.trimmedThrough > 0 && journal.trimmedThrough < head);
    assert.equal(journal.headSeq, head);
    assert.ok(journal.sizeBytes <= 1024);
    assert.equal(journal.canReplay(journal.epoch, journal.trimmedThrough), true);
    assert.deepEqual(onDisk(dir), JSON.parse(JSON.stringify(journal.entries())));
  } finally {
    await journal.drain();
    await journal.closeDurably(persistence);
    await persistence.close();
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

for (const cut of ["before rename", "after rename", "directory rollback"] as const) {
  test(`a journal maintenance crash leaves complete replay ${cut}`, { skip: process.platform === "win32" }, async () => {
    const dir = tmpHome("hird-journal-held-swap-");
    const original = journalIn(dir);
    fill(original);
    assert.equal(original.close(), true);
    const file = path.join(dir, "events.jsonl");
    const oldInode = fs.readFileSync(file);
    const runner = `
      import { Journal, DEFAULT_JOURNAL_OPTIONS } from ${JSON.stringify(new URL("../src/session/journal.js", import.meta.url).href)};
      import { Persistence } from ${JSON.stringify(new URL("../src/util/persist.js", import.meta.url).href)};
      import { fsio } from ${JSON.stringify(new URL("../src/util/fsx.js", import.meta.url).href)};
      const journal = Journal.open(process.argv[1], { ...DEFAULT_JOURNAL_OPTIONS, persistence: new Persistence(() => {}) }, false);
      journal.enableMaintenance(() => {});
      const rename = fsio.rename;
      fsio.rename = async (from, to) => {
        if (!to.endsWith("events.jsonl")) return rename(from, to);
        if (process.argv[2] !== "before rename") await rename(from, to);
        void journal.appendDurable({ type: "itemStarted", item: {
          kind: "request", id: "request:held", requestId: "held", status: "inProgress", state: "pending",
          requestKind: "question", blocking: true, turnId: "t1", questions: []
        } }).then(() => process.stdout.write("acknowledged\\n"));
        process.stdout.write("parked\\n");
        await new Promise(() => setInterval(() => {}, 1000));
      };
      journal.requestCompaction();
      await journal.maintain(true);`;
    const child = spawn(process.execPath, ["--input-type=module", "-e", runner, dir, cut], { stdio: ["ignore", "pipe", "pipe"] });
    const exited = once(child, "exit");
    let stderr = "";
    child.stderr.on("data", bytes => { stderr += String(bytes); });
    try {
      const atCut = await Promise.race([once(child.stdout, "data").then(([data]) => String(data)), exited.then(() => stderr)]);
      assert.equal(atCut, "parked\n");
      child.kill("SIGKILL");
      assert.deepEqual(await exited, [null, "SIGKILL"]);
      if (cut === "directory rollback") fs.writeFileSync(file, oldInode);
      const recovered = Journal.open(dir, { ...DEFAULT_JOURNAL_OPTIONS, uncleanStartAt: Date.now() }, false);
      try {
        assert.equal(recovered.headSeq, 6);
        assert.equal(recovered.canReplay(recovered.epoch, 0), true);
        assert.equal(recovered.canReplay(original.epoch, 0), false);
        let expected = 1;
        for (const entry of recovered.entries()) {
          assert.equal(entry.seq, expected);
          expected = (entry.through ?? entry.seq) + 1;
        }
        assert.equal(expected, 7);
        assert.equal(recovered.itemStateAt("request:held", 6), null);
        assert.equal(recovered.itemStateAt("a", 6)?.status, "completed");
      } finally {
        recovered.close();
      }
    } finally {
      if (child.exitCode === null && child.signalCode === null) child.kill("SIGKILL");
      await exited;
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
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
  await until(() => n.attempts > 0, "the idle maintenance attempt");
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
  await until(() => !journal.entries().some((e) => e.event.type === "itemDelta"), "the delta runs to be compacted");
  assert.deepEqual(onDisk(path.join(dir, "journal")), JSON.parse(JSON.stringify(journal.entries())));
  await c.close();
  await daemon.stop("test");
});

test("a question and its turn completion reach the client during an append reopen failure", async () => {
  const home = tmpHome("hird-journal-");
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
    await until(() => renames.attempts > 0, "the journal compaction attempt");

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

function powerLossDisk(dir: string) {
  const primary = path.join(dir, "events.jsonl");
  const fallback = path.join(dir, "events.append.jsonl");
  const paths = new Map<number, string>();
  const synced = new Map<string, Buffer>();
  let pendingPrimary: Buffer | undefined;
  let publishedPrimary: Buffer | undefined;
  let publishedFallback: Buffer | undefined;
  let renamed = false;
  const faults = {
    tempSync: false,
    primarySync: false,
    fallbackSync: false,
    fallbackOpen: false,
    primaryOpen: false,
    rename: false,
    renameDirectory: false,
  };

  fsio.openSync = (file, flags, mode) => {
    if (flags === "a" && ((file === primary && faults.primaryOpen) || (file === fallback && faults.fallbackOpen))) {
      throw new Error(`append open failed for ${path.basename(file)}`);
    }
    const fd = real.openSync(file, flags, mode);
    paths.set(fd, file);
    return fd;
  };
  fsio.syncJournal = (fd) => {
    const file = paths.get(fd)!;
    if ((file === primary && faults.primarySync) || (file === fallback && faults.fallbackSync)) {
      throw new Error("journal data sync failed");
    }
    real.syncJournal(fd);
    const data = fs.readFileSync(file);
    synced.set(file, data);
    if (file === primary && !renamed) publishedPrimary = data;
    if (file === fallback && publishedFallback) publishedFallback = data;
  };
  fsio.syncJournalRewrite = (fd) => {
    if (faults.tempSync) throw new Error("temporary journal sync failed");
    real.syncJournalRewrite(fd);
    pendingPrimary = fs.readFileSync(paths.get(fd)!);
  };
  fsio.renameSync = (from, to) => {
    if (to === primary && faults.rename) throw new Error("journal rename failed");
    real.renameSync(from, to);
    if (to === primary) {
      renamed = true;
      synced.delete(primary);
    }
  };
  fsio.syncJournalDirectory = (file) => {
    if (renamed && faults.renameDirectory) throw new Error("journal directory sync failed");
    real.syncJournalDirectory(file);
    if (renamed) {
      publishedPrimary = synced.get(primary) ?? pendingPrimary;
      renamed = false;
    }
    if (fs.existsSync(fallback)) publishedFallback = synced.get(fallback) ?? Buffer.alloc(0);
    else {
      publishedFallback = undefined;
      synced.delete(fallback);
    }
  };

  return {
    primary, fallback, faults,
    image: () => [publishedPrimary, publishedFallback] as const,
    restore([primaryBytes, fallbackBytes]: readonly [Buffer | undefined, Buffer | undefined]) {
      Object.assign(fsio, real);
      if (primaryBytes) fs.writeFileSync(primary, primaryBytes);
      else fs.rmSync(primary, { force: true });
      if (fallbackBytes) fs.writeFileSync(fallback, fallbackBytes);
      else fs.rmSync(fallback, { force: true });
    },
  };
}

const textDelta = (delta: string): ThreadEvent => ({ type: "itemDelta", itemId: "a", field: "text", delta });

test("a request trim publishes its checkpoint before the replay name and retires it after settlement", (t) => {
  const dir = tmpHome();
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const disk = powerLossDisk(dir);
  const checkpointFile = path.join(dir, "requests.checkpoint.json");
  const item: Item = { kind: "request", requestKind: "question", id: "card", turnId: "turn",
    requestId: "request", status: "inProgress", state: "pending", questions: [{ id: "q", text: "Continue?" }] };
  const initial = Journal.open(dir, DEFAULT_JOURNAL_OPTIONS, true);
  let checkpoint: Buffer | undefined;
  let beforeSwap: ReturnType<typeof disk.image> | undefined;
  let afterSwap: ReturnType<typeof disk.image> | undefined;
  try {
    initial.append({ type: "itemStarted", item }, undefined, true);
    initial.append(textDelta("retained output"), undefined, true);
    beforeSwap = disk.image();
    const syncDirectory = fsio.syncJournalDirectory;
    fsio.syncJournalDirectory = file => {
      syncDirectory(file);
      if (!fs.existsSync(checkpointFile)) return;
      const bytes = fs.readFileSync(checkpointFile);
      if (JSON.parse(bytes.toString("utf8"))[item.id]) checkpoint = bytes;
    };
    const rename = fsio.renameSync;
    fsio.renameSync = (from, to) => {
      if (to === disk.primary) {
        const saved = JSON.parse(checkpoint!.toString("utf8"))[item.id];
        assert.equal(saved.seq, 1);
        assert.deepEqual(saved.item, item);
        assert.match(saved.checksum, /^[a-f0-9]{64}$/);
      }
      rename(from, to);
    };
    initial.trimThrough(1);
    assert.equal(initial.trimmedThrough, 1);
    afterSwap = disk.image();
  } finally { initial.close(); }

  for (const image of [beforeSwap!, afterSwap!]) {
    disk.restore(image);
    fs.writeFileSync(checkpointFile, checkpoint!);
    const reopened = Journal.open(dir, DEFAULT_JOURNAL_OPTIONS, false);
    try {
      assert.deepEqual([...reopened.unresolvedRequestItems()], [item]);
      assert.deepEqual(reopened.itemStateAt(item.id, reopened.headSeq), item);
    } finally { reopened.close(); }
  }
  // A power-loss image can retain the empty fallback directory entry. Retire
  // that image-only writer before testing a second ordinary trim.
  assert.equal(fs.statSync(disk.fallback, { throwIfNoEntry: false })?.size ?? 0, 0);
  fs.rmSync(disk.fallback, { force: true });
  const settled = Journal.open(dir, DEFAULT_JOURNAL_OPTIONS, false);
  try {
    const end = settled.append({ type: "requestChanged", requestId: item.requestId, itemId: item.id, state: "resolved" }, undefined, true);
    settled.append(textDelta("after the answer"), undefined, true);
    settled.trimThrough(end.seq);
    assert.equal(settled.trimmedThrough, end.seq);
    assert.deepEqual([...settled.unresolvedRequestItems()], []);
    assert.deepEqual([...settled.retainedRequestItems()], []);
  } finally { settled.close(); }
});

for (const [label, inject, retained] of [
  ["before the replacement file's fsync", { tempSync: true }, [1, 2, 3]],
  ["before opening the fallback writer", { fallbackOpen: true }, [1, 2, 3]],
  ["after the failed rename and a successful primary reopen", { rename: true }, [1, 2, 3]],
  ["after the failed rename and a failed primary reopen", { rename: true, primaryOpen: true }, [1, 2, 3]],
  ["after the published replacement and a failed primary reopen", { primaryOpen: true }, [2, 3]],
  ["after the published replacement and a successful reopen", {}, [2, 3]],
] as const) {
  test(`a seal preserves continuous replay ${label}`, () => {
    const home = tmpHome();
    const dir = path.join(home, "journal");
    const disk = powerLossDisk(dir);
    const j = journalIn(dir);
    try {
      j.append(textDelta("x".repeat(1024 * 1024)), undefined, true);
      j.append(textDelta("primary tail"));
      j.ack("hub", j.epoch, 1);
      Object.assign(disk.faults, inject);
      j.compact();
      Object.assign(disk.faults, { tempSync: false, rename: false, primaryOpen: false, fallbackOpen: false });
      j.append(textDelta("later acknowledged tail"), undefined, true);
      assert.equal(j.close(), true);

      disk.restore(disk.image());
      const sealed = Journal.open(dir, DEFAULT_JOURNAL_OPTIONS, false);
      try {
        assert.equal(sealed.epoch, j.epoch);
        assert.deepEqual(sealed.entries().map(({ seq }) => seq), retained);
        assert.equal(sealed.canReplay(j.epoch, retained[0] - 1), true);
      } finally {
        sealed.close();
      }
    } finally {
      j.close();
      fs.rmSync(home, { recursive: true, force: true });
    }
  });
}

test("a rename that has not crossed its directory barrier may roll back under a fresh epoch", () => {
  const home = tmpHome();
  const dir = path.join(home, "journal");
  const disk = powerLossDisk(dir);
  const j = journalIn(dir);
  try {
    j.append(textDelta("x".repeat(1024 * 1024)), undefined, true);
    j.append(textDelta("old file"), undefined, true);
    j.ack("hub", j.epoch, 1);
    disk.faults.renameDirectory = true;
    j.compact();
    assert.equal(j.close(), false);
    disk.restore(disk.image());
    const recovered = Journal.open(dir, { ...DEFAULT_JOURNAL_OPTIONS, uncleanStartAt: Date.now() }, false);
    try {
      assert.equal(recovered.canReplay(j.epoch, 1), false);
      assert.deepEqual(recovered.entries().map(({ seq }) => seq), [1, 2]);
    } finally {
      recovered.close();
    }
  } finally {
    j.close();
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("discarding the final retained entry still publishes the head before replacement", () => {
  const home = tmpHome();
  const dir = path.join(home, "journal");
  const journal = journalIn(dir);
  try {
    const previous = journal.append(textDelta("previous"), undefined, true).seq;
    journal.trimThrough(previous);
    journal.abandon();
    const recovered = Journal.open(dir, { ...DEFAULT_JOURNAL_OPTIONS, uncleanStartAt: Date.now() }, false);
    try {
      assert.notEqual(recovered.epoch, journal.epoch);
      assert.equal(recovered.entries().length, 0);
      assert.equal(recovered.headSeq, previous);
      assert.equal(recovered.append(textDelta("next")).seq, previous + 1);
    } finally {
      recovered.close();
    }
  } finally {
    journal.abandon();
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("a failed primary append barrier fences the old position until a dirty restart", () => {
  const home = tmpHome();
  const dir = path.join(home, "journal");
  const disk = powerLossDisk(dir);
  const j = journalIn(dir);
  try {
    j.append(textDelta("before"), undefined, true);
    disk.faults.primarySync = true;
    assert.throws(() => j.append(textDelta("failed"), undefined, true), /journal data sync failed/);
    assert.equal(j.headSeq, 1);
    assert.throws(() => j.append(textDelta("refused")), /journal data sync failed/);
    assert.equal(j.close(), false);
    disk.restore(disk.image());
    const recovered = Journal.open(dir, { ...DEFAULT_JOURNAL_OPTIONS, uncleanStartAt: Date.now() }, false);
    try {
      assert.equal(recovered.canReplay(j.epoch, 1), false);
      assert.deepEqual(recovered.entries().map(({ seq }) => seq), [1]);
    } finally {
      recovered.close();
    }
  } finally {
    j.close();
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("a sparse journal retains recoverable entries but rejects replay across its last gap", () => {
  const home = tmpHome();
  const dir = path.join(home, "journal");
  const j = journalIn(dir);
  try {
    j.append(textDelta("first"), undefined, true);
    const first = fs.readFileSync(path.join(dir, "events.jsonl"));
    j.append(textDelta("unsynced primary"));
    j.close();
    fs.writeFileSync(path.join(dir, "events.jsonl"), first);
    fs.writeFileSync(path.join(dir, "events.append.jsonl"), JSON.stringify({ seq: 3, event: textDelta("synced fallback") }) + "\n");
    const recovered = Journal.open(dir, { ...DEFAULT_JOURNAL_OPTIONS, uncleanStartAt: Date.now() }, false);
    const epoch = recovered.epoch;
    try {
      assert.notEqual(epoch, j.epoch);
      assert.equal(recovered.complete, false);
      assert.equal(recovered.legacyReplaySafe, false);
      assert.deepEqual(recovered.entries().map(({ seq }) => seq), [1, 3]);
      assert.equal(recovered.canReplay(epoch, 1), false);
      assert.equal(recovered.canReplay(epoch, 3), true);
    } finally {
      assert.equal(recovered.close(), true);
    }
    const clean = Journal.open(dir, DEFAULT_JOURNAL_OPTIONS, false);
    try {
      assert.equal(clean.epoch, epoch);
      assert.equal(clean.complete, false);
      assert.equal(clean.canReplay(epoch, 1), false);
      assert.equal(clean.canReplay(epoch, 3), true);
    } finally {
      clean.close();
    }
  } finally {
    j.close();
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("a failed fallback barrier retains the earlier primary prefix without certifying a clean stop", () => {
  const home = tmpHome();
  const dir = path.join(home, "journal");
  const disk = powerLossDisk(dir);
  const j = journalIn(dir);
  try {
    j.append(textDelta("x".repeat(1024 * 1024)), undefined, true);
    j.append(textDelta("primary tail"));
    j.ack("hub", j.epoch, 1);
    Object.assign(disk.faults, { rename: true, primaryOpen: true });
    j.compact();
    disk.faults.fallbackSync = true;
    assert.throws(() => j.append(textDelta("failed on fallback"), undefined, true), /journal data sync failed/);
    assert.equal(j.close(), false);
    disk.restore(disk.image());
    const recovered = Journal.open(dir, { ...DEFAULT_JOURNAL_OPTIONS, uncleanStartAt: Date.now() }, false);
    try {
      assert.equal(recovered.canReplay(j.epoch, 1), false);
      assert.deepEqual(recovered.entries().map(({ seq }) => seq), [1, 2]);
    } finally {
      recovered.close();
    }
  } finally {
    j.close();
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("the fallback recovery swap preserves both prefixes and later appends to the reopened primary", async () => {
  const home = tmpHome();
  const dir = path.join(home, "journal");
  const disk = powerLossDisk(dir);
  const j = journalIn(dir);
  try {
    j.append(textDelta("x".repeat(1024 * 1024)), undefined, true);
    j.append(textDelta("primary tail"));
    j.ack("hub", j.epoch, 1);
    Object.assign(disk.faults, { rename: true, primaryOpen: true });
    j.compact();
    j.append(textDelta("fallback tail"), undefined, true);
    Object.assign(disk.faults, { rename: false, primaryOpen: false });
    await until(() => !fs.existsSync(disk.fallback), "the merged fallback was retired");
    j.append(textDelta("reopened primary tail"));
    assert.equal(j.close(), true);

    disk.restore(disk.image());
    const sealed = Journal.open(dir, DEFAULT_JOURNAL_OPTIONS, false);
    try {
      assert.equal(sealed.epoch, j.epoch);
      assert.deepEqual(sealed.entries().map(({ seq }) => seq), [1, 2, 3, 4]);
    } finally {
      sealed.close();
    }
  } finally {
    j.close();
    fs.rmSync(home, { recursive: true, force: true });
  }
});
