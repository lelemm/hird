import assert from "node:assert/strict";
import fs from "node:fs";
import { test } from "node:test";
import { DEFAULT_POLICY, MeshStore, type MessageRecord } from "../src/mesh/store.js";
import { TransactionalMeshStore } from "../src/mesh/transaction-store.js";
import { Persistence } from "../src/util/persist.js";
import { tmpHome } from "./helpers.js";

function report(id: string, seq: number, storedAt = seq): MessageRecord {
  return {
    message: { id, seq, from: "local/worker", to: "local/parent", kind: "message", text: id, sentAt: "2026-12-03T00:00:00Z" },
    inbox: true, outbox: true, inState: "pending", outState: "relayPending", sender: "worker", recipient: "parent",
    sentTurn: "work", storedAt,
  };
}

test("mail, sequence, policy, allowance and leases become visible from one committed mesh view", async (t) => {
  const home = tmpHome("mesh-committed-state-");
  let entered!: () => void;
  let release!: () => void;
  const waiting = new Promise<void>(resolve => { entered = resolve; });
  const gate = new Promise<void>(resolve => { release = resolve; });
  let holding = false;
  const writer = new Persistence(() => {}, {
    append: async (fd, bytes) => fs.writeSync(fd, bytes),
    sync: async (fd) => {
      if (holding) { entered(); await gate; }
      fs.fsyncSync(fd);
    },
  });
  let store: TransactionalMeshStore | undefined;
  t.after(async () => {
    release();
    await store?.close();
    await writer.close();
    fs.rmSync(home, { recursive: true, force: true });
  });
  const legacy = new MeshStore(home);
  const state = legacy.state;
  legacy.close();
  await TransactionalMeshStore.seed(home, writer, state, []);
  store = await TransactionalMeshStore.open(home, writer);
  holding = true;
  const first = store.edit(draft => {
    assert.equal(draft.nextSeq("local/worker", "local/parent"), 1);
    draft.editThread("parent").peers.push("local/worker");
    draft.put(report("first", 1));
    draft.setValues({ policy: { ...DEFAULT_POLICY, mode: "alwaysAsk" } });
    const root = draft.editRow("roots", "local/parent", () => ({
      allowance: { ...DEFAULT_POLICY.budget }, remote: {}, granted: true, agentTurns: 0, threadsSpawned: 0, lastHumanAt: 1,
    }));
    root.agentTurns++;
    root.lastHumanAt = 2;
  });
  let duplicateReplied = false;
  const duplicate = store.edit(draft => draft.put(report("first", 1))).then(value => {
    duplicateReplied = true;
    return value;
  });
  const second = store.edit(draft => {
    const seq = draft.nextSeq("local/worker", "local/parent");
    return draft.put(report("second", seq));
  });
  await waiting;
  assert.equal(duplicateReplied, false);
  assert.equal(store.get("first"), undefined);
  assert.equal(store.peekThread("parent"), undefined);
  assert.deepEqual(store.inbox("parent", ["pending"]), []);
  assert.deepEqual(store.threadsWithMail(), []);
  assert.deepEqual(store.relayPending(), []);
  assert.equal(store.state.policy.mode, DEFAULT_POLICY.mode);
  assert.equal(Object.hasOwn(store.state.roots, "local/parent"), false);
  release();
  await first;
  assert.equal(await duplicate, false);
  assert.equal(await second, true);
  assert.deepEqual(store.inbox("parent", ["pending"]).map(row => row.message.seq), [1, 2]);
  assert.deepEqual(store.threadsWithMail(), ["parent"]);
  assert.deepEqual(store.peekThread("parent")?.peers, ["local/worker"]);
  assert.equal(store.state.policy.mode, "alwaysAsk");
  assert.equal(store.state.roots["local/parent"]!.agentTurns, 1);
  assert.equal(store.state.roots["local/parent"]!.lastHumanAt, 2);
  assert.deepEqual(store.relayPending().map(row => row.message.id), ["first", "second"]);

  await store.edit(draft => {
    draft.update("first", { inState: "dispatching", offered: "wait" });
    draft.update("second", { inState: "dispatching" });
  });
  await store.edit(draft => {
    draft.update("first", { inState: "consumed", offered: undefined, outState: "done", receiptPending: true });
    draft.update("second", { inState: "consumed", outState: "done", receiptPending: true });
  });
  assert.deepEqual(store.threadsWithMail(), []);
  assert.deepEqual(store.relayPending(), []);
  const observed = store.inbox("parent", ["consumed"]);
  assert.equal(observed.length, 2);
  assert.equal(await store.close(), true);
  store = await TransactionalMeshStore.open(home, writer);
  assert.deepEqual(store.inbox("parent", ["consumed"]), observed);
  assert.deepEqual(store.receiptPending().map(row => row.message.id), ["first", "second"]);
  assert.equal(store.get("first")?.offered, undefined);
  assert.equal(store.state.roots["local/parent"]!.agentTurns, 1);
});
