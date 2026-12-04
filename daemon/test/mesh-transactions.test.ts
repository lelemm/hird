import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { MeshTransactions, meshTransactionsDir } from "../src/mesh/transactions.js";
import { Persistence } from "../src/util/persist.js";
import { recoverLines } from "../src/util/recovery.js";
import { tmpHome } from "./helpers.js";

const edit = (value: unknown): string => {
  assert.equal(typeof value, "string");
  return value as string;
};

test("mesh transactions publish complete effects in order after one file barrier", async (t) => {
  const home = tmpHome("mesh-group-");
  let entered!: () => void;
  let release!: () => void;
  const reached = new Promise<void>(resolve => { entered = resolve; });
  const gate = new Promise<void>(resolve => { release = resolve; });
  let syncs = 0;
  let hold = false;
  const writer = new Persistence(() => {}, {
    append: async (fd, bytes) => fs.writeSync(fd, bytes),
    sync: async (fd) => {
      if (hold) {
        syncs++;
        entered();
        await gate;
      }
      fs.fsyncSync(fd);
    },
  });
  let store: MeshTransactions<string> | undefined;
  t.after(async () => {
    release();
    await store?.close();
    await writer.close();
    fs.rmSync(home, { recursive: true, force: true });
  });
  await MeshTransactions.seed(home, writer, []);
  const visible: string[] = [];
  store = await MeshTransactions.open(home, writer, row => visible.push(edit(row)), changes => visible.push(...changes.map(edit)));
  hold = true;
  const publish = (changes: readonly string[]) => { visible.push(...changes); };
  const one = store.enqueue(["message", "pair", "relationship"], publish);
  const two = store.enqueue(["receipt"], publish);
  await reached;
  assert.deepEqual(visible, []);
  assert.equal(store.position, 0);
  release();
  await Promise.all([one.barrier, two.barrier]);
  assert.equal(syncs, 1);
  assert.equal(store.position, 2);
  assert.deepEqual(visible, ["message", "pair", "relationship", "receipt"]);
  const bytes = fs.readFileSync(path.join(meshTransactionsDir(home), "changes-1.jsonl"));
  const firstRecord = bytes.subarray(0, bytes.indexOf(10) + 1);
  for (let end = 0; end < firstRecord.length; end++) {
    assert.equal(recoverLines("mesh transaction prefix", firstRecord.subarray(0, end), () => assert.fail("partial transaction applied")), 0);
  }
});

test("failed mesh sync withholds every effect of an uncertain transaction", async (t) => {
  const home = tmpHome("mesh-transaction-fault-");
  let fail = false;
  let writer = new Persistence(() => {}, {
    append: async (fd, bytes) => fs.writeSync(fd, bytes),
    sync: async (fd) => {
      if (fail) throw Object.assign(new Error("disk full"), { code: "ENOSPC" });
      fs.fsyncSync(fd);
    },
  });
  let store: MeshTransactions<string> | undefined;
  t.after(async () => {
    await store?.close();
    await writer.close();
    fs.rmSync(home, { recursive: true, force: true });
  });
  const seen: string[] = [];
  const publish = (changes: readonly string[]) => { seen.push(...changes); };
  const open = () => MeshTransactions.open<string>(home, writer, row => seen.push(edit(row)), changes => publish(changes.map(edit)));
  await MeshTransactions.seed(home, writer, []);
  store = await open();
  await store.enqueue(["committed"], publish).barrier;
  const active = path.join(meshTransactionsDir(home), "changes-1.jsonl");
  const old = fs.readFileSync(active);
  fail = true;
  await assert.rejects(store.enqueue(["put", "sequence"], publish).barrier, /disk full/);
  assert.equal(store.position, 1);
  assert.deepEqual(seen, ["committed"]);
  assert.throws(() => store!.enqueue(["later"], publish), /disk full/);
  assert.equal(await store.close(), false);
  await writer.close();
  fs.writeFileSync(active, old);
  seen.length = 0;
  writer = new Persistence(() => {});
  store = await open();
  assert.deepEqual(seen, ["committed"]);
});

test("a mesh snapshot captures its committed cut while later transactions continue", async (t) => {
  const home = tmpHome("mesh-snapshot-cut-");
  const writer = new Persistence(() => {});
  let store: MeshTransactions<string> | undefined;
  let startSnapshot!: () => void;
  let releaseSnapshot!: () => void;
  const started = new Promise<void>(resolve => { startSnapshot = resolve; });
  const gate = new Promise<void>(resolve => { releaseSnapshot = resolve; });
  t.after(async () => {
    releaseSnapshot();
    await store?.close();
    await writer.close();
    fs.rmSync(home, { recursive: true, force: true });
  });
  const seen = ["legacy"];
  const publish = (changes: readonly string[]) => { seen.push(...changes); };
  await MeshTransactions.seed(home, writer, seen);
  store = await MeshTransactions.open(home, writer, () => {}, () => {});
  await store.enqueue(["before cut"], publish).barrier;
  const replace = writer.replaceStream.bind(writer);
  t.mock.method(writer, "replaceStream", async (file: string, kind: string, parts: Iterable<string>) => {
    startSnapshot();
    await gate;
    return replace(file, kind, parts);
  });
  const saved = store.checkpoint(() => [...seen]);
  await started;
  await store.enqueue(["after cut"], publish).barrier;
  releaseSnapshot();
  await saved;
  assert.equal(await store.close(), true);
  const recovered: string[] = [];
  store = await MeshTransactions.open(home, writer, row => recovered.push(edit(row)), changes => recovered.push(...changes.map(edit)));
  assert.deepEqual(recovered, seen);
  assert.equal(store.position, 2);
  assert.equal(fs.existsSync(path.join(meshTransactionsDir(home), "changes-1.jsonl")), false);
  await store.close();
  const snapshot = path.join(meshTransactionsDir(home), "snapshot.jsonl");
  const body = fs.readFileSync(snapshot, "utf8");
  fs.writeFileSync(snapshot, body.slice(0, body.lastIndexOf("\n", body.length - 2) + 1));
  await assert.rejects(MeshTransactions.open(home, writer, () => {}, () => {}), /missing complete mesh snapshot/);
});
