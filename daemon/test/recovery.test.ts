import assert from "node:assert/strict";
import fs from "node:fs";
import { syncBuiltinESMExports } from "node:module";
import path from "node:path";
import { test } from "node:test";
import { MeshStore, type MessageRecord } from "../src/mesh/store.js";
import { readLoadReport } from "../src/session/daemon.js";
import { threadDirName } from "../src/session/thread.js";
import { recoveryBytes } from "../src/util/recovery.js";
import { client, startDaemon, startThread, tmpHome } from "./helpers.js";

type Fault = "EIO" | "EACCES" | "EMFILE" | "short" | "changed";

async function withReadFault(file: string, fault: Fault, use: () => Promise<void>): Promise<void> {
  const read = fs.readFileSync;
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
  syncBuiltinESMExports();
  try {
    await use();
    assert.ok(hit, `recovery read ${file}`);
  } finally {
    fs.readFileSync = read;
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
