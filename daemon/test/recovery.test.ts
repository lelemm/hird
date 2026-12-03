import assert from "node:assert/strict";
import fs from "node:fs";
import { syncBuiltinESMExports } from "node:module";
import path from "node:path";
import { test } from "node:test";
import { MeshStore, type MessageRecord } from "../src/mesh/store.js";
import { readLoadReport } from "../src/session/daemon.js";
import { OpLog } from "../src/session/ops.js";
import { listenExclusive, socketPathFor, WriterBusy } from "../src/session/server.js";
import { threadDirName } from "../src/session/thread.js";
import { writeAtomic } from "../src/util/fsx.js";
import { recoveryBytes } from "../src/util/recovery.js";
import { client, startDaemon, startThread, tmpHome, waitTurnDone } from "./helpers.js";

type Fault = "EIO" | "EACCES" | "EMFILE" | "short" | "changed";

async function withReadFault(file: string, fault: Fault, use: () => Promise<void>): Promise<void> {
  const read = fs.readFileSync;
  const readSync = fs.readSync;
  const target = fs.statSync(file);
  let hit = false;
  fs.readFileSync = ((...args: Parameters<typeof read>) => {
    if (args[0] !== file || hit) return read(...args);
    hit = true;
    if (fault === "short") return read(file).subarray(0, -1);
    if (fault === "changed") {
      const result = read(file);
      fs.appendFileSync(file, "\n");
      return result;
    }
    throw Object.assign(new Error(`injected ${fault}`), { code: fault });
  }) as typeof read;
  fs.readSync = ((fd: number, buffer: Buffer, offset: number, length: number, position: number | null) => {
    const actual = fs.fstatSync(fd);
    if (hit || actual.dev !== target.dev || actual.ino !== target.ino) return readSync(fd, buffer, offset, length, position);
    hit = true;
    throw Object.assign(new Error(`injected ${fault}`), { code: fault });
  }) as typeof readSync;
  syncBuiltinESMExports();
  try {
    await use();
    assert.ok(hit, `recovery read ${file}`);
  } finally {
    fs.readFileSync = read;
    fs.readSync = readSync;
    syncBuiltinESMExports();
  }
}

const from = "local/a";
const to = "local/b";

function put(store: MeshStore, id: string): void {
  const rec: MessageRecord = {
    message: { id, from, to, seq: store.nextSeq(from, to), kind: "message", text: id, sentAt: new Date().toISOString() },
    inbox: true, outbox: true, storedAt: Date.now(),
  };
  assert.equal(store.put(rec), true);
}

test("absence is distinct from short, changing and unreadable recovery data", async (t) => {
  const home = tmpHome();
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const file = path.join(home, "record.json");
  assert.equal(recoveryBytes(file), undefined);
  fs.writeFileSync(file, "{}\n");
  for (const fault of ["EIO", "EACCES", "EMFILE", "short", "changed"] as const) {
    await withReadFault(file, fault, async () => {
      assert.throws(() => recoveryBytes(file), /cannot recover .*record\.json/);
    });
  }
});

test("recovery refuses an unreadable mailbox and does not certify a stale pair sequence", async (t) => {
  const home = tmpHome();
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const file = path.join(home, "mesh", "messages.jsonl");
  const first = await startDaemon(home, { noSocket: true });
  try {
    put(first.mesh.store, "first");
  } finally {
    await first.stop("test");
  }
  const dirty = new MeshStore(home);
  try {
    put(dirty, "second");
  } finally {
    dirty.close();
  }
  fs.writeFileSync(path.join(home, "state.json"), '{"stateFormat":1,"clean":false}\n');
  await withReadFault(file, "EIO", async () => {
    await assert.rejects(startDaemon(home, { noSocket: true }), /cannot recover .*messages\.jsonl.*injected EIO/);
  });
  assert.match(readLoadReport(home), /requires a verified clean stop[\s\S]*messages\.jsonl.*injected EIO/);
  const good = await startDaemon(home, { noSocket: true });
  try {
    assert.equal(good.mesh.store.get("second")?.message.seq, 2);
    put(good.mesh.store, "third");
    assert.equal(good.mesh.store.get("third")?.message.seq, 3);
  } finally {
    await good.stop("test");
  }
  assert.match(readLoadReport(home), /clean stop verified/);
});

test("recovery refuses bad complete log records and cuts an interrupted final append", async (t) => {
  const home = tmpHome();
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const file = path.join(home, "mesh", "messages.jsonl");
  const store = new MeshStore(home);
  try {
    put(store, "first");
  } finally {
    store.close();
  }
  const original = fs.readFileSync(file, "utf8");
  const corrupt = `${original}{"op":\n`;
  fs.writeFileSync(file, corrupt);
  assert.throws(() => new MeshStore(home), /messages\.jsonl.*line 2/);
  assert.equal(fs.readFileSync(file, "utf8"), corrupt);
  fs.writeFileSync(file, `${original}{"op":`);
  const recovered = new MeshStore(home);
  try {
    assert.equal(fs.readFileSync(file, "utf8"), original);
    put(recovered, "second");
    assert.equal(recovered.get("second")?.message.seq, 2);
  } finally {
    recovered.close();
  }
});

test("a mailbox log record and its UTF-8 can cross recovery chunk boundaries", (t) => {
  const home = tmpHome();
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const text = "😀".repeat(75_000);
  const first = new MeshStore(home);
  try {
    put(first, text);
  } finally {
    first.close();
  }
  const loaded = new MeshStore(home);
  try {
    assert.equal(loaded.get(text)?.message.text, text);
  } finally {
    loaded.close();
  }
});

async function withWriteFault(file: string, failRemainder: boolean, use: () => Promise<void>, temporary = false): Promise<void> {
  const write = fs.writeSync;
  let hits = 0;
  fs.writeSync = ((fd: number, data: Buffer, offset: number, length: number) => {
    const writtenFile = temporary
      ? fs.readdirSync(path.dirname(file)).filter((name) => name.startsWith(`${path.basename(file)}.tmp-`))
        .map((name) => path.join(path.dirname(file), name))[0]
      : file;
    if (writtenFile) {
      const active = fs.fstatSync(fd);
      const target = fs.statSync(writtenFile);
      if (active.dev === target.dev && active.ino === target.ino) {
        hits++;
        if (hits === 1) return write(fd, data, offset, 8);
        if (failRemainder) throw Object.assign(new Error("injected disk full"), { code: "ENOSPC" });
      }
    }
    return write(fd, data, offset, length);
  }) as typeof write;
  syncBuiltinESMExports();
  try {
    await use();
    assert.ok(hits >= 2, `write continued after eight bytes in ${file}`);
  } finally {
    fs.writeSync = write;
    syncBuiltinESMExports();
  }
}

test("mailbox delivery completes known short writes and withholds receipts on a full disk", async (t) => {
  const home = tmpHome();
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const d = await startDaemon(home);
  const c = await client(d);
  const file = path.join(home, "mesh", "messages.jsonl");
  try {
    const { threadId, turnId } = await startThread(c, "/fake say hello", { agents: "allow" });
    await c.request("thread/subscribe", { threadId, epoch: 1, afterSeq: 0 });
    await waitTurnDone(c, threadId, turnId);
    const message = { id: "short", from: "other/remote", to: d.mesh.addressOf(threadId), kind: "message",
      text: "/fake say accepted", sentAt: new Date().toISOString(), seq: 1 };
    await withWriteFault(file, false, async () => {
      const result = await c.request<{ receipt: { status: string } }>("mesh/deliver", { message });
      assert.equal(result.receipt.status, "delivered");
    });
    await withWriteFault(file, true, async () => {
      await assert.rejects(c.request("mesh/deliver", { message: { ...message, id: "partial", seq: 2 } }), /injected disk full/);
      const partial = fs.readFileSync(file);
      await assert.rejects(c.request("mesh/deliver", { message: { ...message, id: "later", seq: 3 } }), /injected disk full/);
      assert.deepEqual(fs.readFileSync(file), partial);
    });
  } finally {
    await c.close();
    await d.stop("test");
  }
  assert.match(readLoadReport(home), /requires a verified clean stop/);
  const recovered = new MeshStore(home);
  try {
    assert.ok(recovered.get("short"));
    assert.equal(recovered.get("partial"), undefined);
    assert.equal(recovered.get("later"), undefined);
  } finally {
    recovered.close();
  }
});

test("failed atomic replacements preserve their original and an incomplete operation begin has no effect", async (t) => {
  const home = tmpHome();
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const snapshot = path.join(home, "snapshot.json");
  writeAtomic(snapshot, '{"previous":true}\n');
  await withWriteFault(snapshot, true, async () => {
    assert.throws(() => writeAtomic(snapshot, '{"published":true}\n'), { code: "ENOSPC" });
    assert.deepEqual(fs.readdirSync(home), ["snapshot.json"]);
    assert.equal(fs.readFileSync(snapshot, "utf8"), '{"previous":true}\n');
  }, true);
  const file = path.join(home, "ops.jsonl");
  const ops = new OpLog(file);
  try {
    await withWriteFault(file, true, async () => {
      const effect = async () => assert.fail("operation was not durable");
      await assert.rejects(ops.run("test", "torn", effect), { code: "ENOSPC" });
      await assert.rejects(ops.run("test", "later", effect), { code: "ENOSPC" });
    });
  } finally {
    assert.equal(ops.close(), false);
  }
  const recovered = new OpLog(file);
  try {
    assert.equal(recovered.has("torn"), false);
    assert.equal(recovered.has("later"), false);
  } finally {
    recovered.close();
  }
});

test("a mailbox constructor waits for its directory barrier on creation and after rotation", (t) => {
  const home = tmpHome();
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const directory = path.join(home, "mesh");
  const log = path.join(directory, "messages.jsonl");
  if (process.platform === "win32") return t.skip("Node cannot fsync directories on Windows");
  const sync = fs.fsyncSync;
  const rejectDirectoryBarrier = () => {
    fs.fsyncSync = (fd: number) => {
      const target = fs.statSync(directory);
      const current = fs.fstatSync(fd);
      if (target.dev === current.dev && target.ino === current.ino) throw Object.assign(new Error("injected directory barrier"), { code: "EIO" });
      sync(fd);
    };
    syncBuiltinESMExports();
    try {
      assert.throws(() => new MeshStore(home), /injected directory barrier/);
    } finally {
      fs.fsyncSync = sync;
      syncBuiltinESMExports();
    }
  };
  rejectDirectoryBarrier();
  const created = new MeshStore(home);
  try {
    put(created, "first");
  } finally {
    created.close();
  }
  fs.appendFileSync(log, `${JSON.stringify({ op: "upd", id: "first", patch: { inState: "consumed" } })}\n`.repeat(1_004));
  const original = fs.statSync(log).ino;
  rejectDirectoryBarrier();
  assert.notEqual(fs.statSync(log).ino, original);
  const rotated = new MeshStore(home);
  try {
    assert.equal(rotated.get("first")?.inState, "consumed");
    put(rotated, "second");
    assert.equal(rotated.get("second")?.message.seq, 2);
  } finally {
    rotated.close();
  }
});

test("existing recovery files are never treated as missing after EIO or corruption", async (t) => {
  const home = tmpHome();
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const first = await startDaemon(home);
  const connection = await client(first);
  let id: string;
  try {
    id = (await startThread(connection, "/fake say hello")).threadId;
  } finally {
    await connection.close();
    await first.stop("test");
  }
  const thread = path.join(home, "threads", threadDirName(id));
  const journal = path.join(thread, "journal");
  const state = path.join(home, "state.json");
  const meta = path.join(journal, "meta.json");
  const fallback = path.join(journal, "events.append.jsonl");
  const cursors = path.join(journal, "acks.json");
  const snapshot = path.join(home, "mesh", "state.json");
  const anchor = fs.readFileSync(state);
  const journalAnchor = fs.readFileSync(meta);
  const withoutCursors = JSON.parse(journalAnchor.toString("utf8"));
  delete withoutCursors.acks;
  fs.writeFileSync(fallback, "");
  fs.writeFileSync(cursors, "{}\n");
  fs.writeFileSync(path.join(thread, "queue.json"), "[]\n");
  fs.writeFileSync(path.join(thread, "requests.json"), "[]\n");
  fs.writeFileSync(path.join(home, "forgotten.json"), "{}\n");
  for (const file of [state, snapshot, path.join(home, "ops.jsonl"), path.join(home, "forgotten.json"),
    ...["thread.json", "runtime.json", "requests.json", "queue.json"].map((name) => path.join(thread, name)),
    meta, path.join(journal, "events.jsonl"), fallback, cursors]) {
    await t.test(path.relative(home, file), async () => {
      fs.writeFileSync(state, anchor);
      fs.writeFileSync(meta, file === cursors ? JSON.stringify(withoutCursors) : journalAnchor);
      const good = fs.readFileSync(file);
      await withReadFault(file, "EIO", async () => {
        await assert.rejects(startDaemon(home, { noSocket: true }), (error: Error) => error.message.includes(file));
      });
      assert.match(readLoadReport(home), /startup error: cannot recover/);
      assert.deepEqual(fs.readFileSync(file), good);
      fs.writeFileSync(state, anchor);
      fs.writeFileSync(file, "{ invalid\n");
      await assert.rejects(startDaemon(home, { noSocket: true }), (error: Error) => error.message.includes(file));
      assert.equal(fs.readFileSync(file, "utf8"), "{ invalid\n");
      fs.writeFileSync(file, good);
    });
  }
});

test("a closed transport still holds the home until the writer releases it", async (t) => {
  const home = tmpHome();
  const run = path.join(home, "run");
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const endpoint = socketPathFor(home, {});
  const ignore = (socket: import("node:net").Socket) => socket.destroy();
  const first = await listenExclusive(endpoint, run, ignore, 0);
  try {
    await new Promise<void>((resolve) => first.server.close(() => resolve()));
    const alternate = socketPathFor(home, { YAAC_SOCKET: process.platform === "win32" ? `${endpoint}-next` : path.join(run, "next.sock") });
    await assert.rejects(listenExclusive(alternate, run, ignore, 0), WriterBusy);
  } finally {
    await first.release();
  }
  // A left-behind claim-aware PID may still refer to a live, unrelated process.
  // Holding the kernel claim proves that the previous owner has released the state.
  assert.equal(Number(fs.readFileSync(path.join(run, "yaacd.pid"), "utf8")), process.pid);
  const next = await listenExclusive(endpoint, run, ignore, 0);
  try {
    assert.equal(next.server.listening, true);
  } finally {
    await new Promise<void>((resolve) => next.server.close(() => resolve()));
    await next.release();
  }
});
