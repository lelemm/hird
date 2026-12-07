import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { readdir, readFile, rm, writeFile } from "node:fs/promises";
import * as path from "node:path";
import { test } from "node:test";
import { FAKE, client, fakeOf, opId, startDaemon, startThread, text, tmpHome, until } from "./helpers.js";
import type { BtwSnapshot } from "../src/protocol/generated/types.js";

async function storedMarker(dir: string, marker: string): Promise<boolean> {
  for (const child of await readdir(dir, { withFileTypes: true })) {
    const f = path.join(dir, child.name);
    if (child.isDirectory() && await storedMarker(f, marker)) return true;
    if (child.isFile() && (await readFile(f)).includes(marker)) return true;
  }
  return false;
}

test("BTW stays private and volatile, stops only the side turn, and promotes once with an ordinary two-way link", async () => {
  const home = tmpHome("hird-btw-");
  const env = { HIRD_FAKE_PROVIDER: "1", HIRD_CODEX_PROVIDER: "0", HIRD_CLAUDE_PROVIDER: "0" };
  await writeFile(path.join(home, "instances.json"), JSON.stringify({ instances: [
    { id: FAKE, kind: "fake", enabled: true, backend: "auto", implicit: true, env: { FAKE_BTW: "1" } },
  ] }));
  let daemon = await startDaemon(home, { env });
  let c = await client(daemon);
  try {
    const { threadId, turnId } = await startThread(c, "/fake say source");
    await until(() => daemon.core.thread(threadId)?.activeTurn === null, "source ready");
    const access = { btwId: randomUUID(), owner: randomUUID() };
    const get = () => c.request("btw/get", access) as Promise<BtwSnapshot>;
    const wait = async (state: string) => {
      for (let i = 0; i < 60; i++) {
        const snapshot = await get();
        if (snapshot.state === state) return snapshot;
        await new Promise(r => setTimeout(r, 20));
      }
      throw Error(`did not reach ${state}: ${JSON.stringify(await get())}`);
    };
    const marker = "btw-test-volatile-7614";
    const opened = await c.request("btw/start", { ...access, threadId, text: marker });
    assert.equal(opened.cutoff, turnId);
    await assert.rejects(c.request("btw/get", { ...access, owner: randomUUID() }), /Nothing was saved/);
    assert.match((await wait("idle")).entries.at(-1)?.text ?? "", /btw-test-volatile/);
    assert.equal(await storedMarker(home, marker), false);
    const original = daemon.core.thread(threadId)!;
    const busy = await c.request("turn/start", { threadId, opId: opId(), input: text("/fake sleep 2000; say source-still-live") });
    await c.request("btw/send", { ...access, text: "wait-side" });
    await assert.rejects(c.request("btw/promote", { ...access, opId: opId() }), /idle/);
    await c.request("btw/interrupt", access);
    await wait("stopped");
    assert.equal(original.activeTurn, busy.turnId);
    const runningOrigin = { btwId: randomUUID(), owner: randomUUID() };
    assert.equal((await c.request("btw/start", { ...runningOrigin, threadId, text: "Start while source is busy" })).cutoff, turnId);
    await c.request("btw/close", runningOrigin);
    // A provider requiring an idle source refuses before creating any side session.
    Object.defineProperty(fakeOf(daemon), "sideChatRequiresIdle", { value: true, configurable: true });
    const idleOnly = { btwId: randomUUID(), owner: randomUUID() };
    await assert.rejects(c.request("btw/start", { ...idleOnly, threadId, text: "Wait for the source" }),
      { code: "turn_in_progress" });
    await assert.rejects(c.request("btw/get", idleOnly), /Nothing was saved/);
    assert.equal(original.activeTurn, busy.turnId);
    await until(() => original.activeTurn === null, "source completed its own turn");
    const ready = await c.request("btw/start", { ...idleOnly, threadId, text: "Now the source is idle" }) as BtwSnapshot;
    assert.equal(ready.cutoff, busy.turnId);
    await c.request("btw/close", idleOnly);
    assert.equal((await daemon.core.ensureProjection(original)).items().some(i => JSON.stringify(i).includes(marker)), false);
    for (let i = 0; i < 5; i++) {
      await c.request("btw/send", { ...access, text: `block-${i} ` + "x".repeat(6_000) });
      await wait("idle");
    }
    const lastMarker = "block-4";
    assert.equal(await storedMarker(home, lastMarker), false);
    const operation = { ...access, opId: opId() };
    const promoted = await c.request("btw/promote", operation);
    assert.notEqual(promoted.threadId, threadId);
    assert.deepEqual(await c.request("btw/promote", operation), promoted);
    await assert.rejects(get(), /Nothing was saved/);
    const fork = daemon.core.thread(promoted.threadId)!;
    assert.deepEqual(daemon.core.summaryOf(original).related, [fork.id]);
    assert.deepEqual(daemon.core.summaryOf(fork).related, [threadId]);
    assert.equal(fork.record.spawnedBy, undefined);
    assert.equal(fork.activeTurn, null);
    assert.equal(await storedMarker(home, marker), true);
    const carried = (await daemon.core.ensureProjection(fork)).items().find(i => i.kind === "handoff" && i.transcript?.includes(marker));
    assert(carried?.kind === "handoff" && carried.transcript?.includes(lastMarker));
    assert(Buffer.byteLength(carried.transcript ?? "") > 48 * 1024, "promotion must retain the full large exchange");
    await c.request("turn/start", { threadId: fork.id, opId: opId(), input: text("First promoted turn") });
    await until(() => fork.activeTurn === null, "promoted turn complete");
    assert.equal(fork.record.btwContextPending, undefined);
    const carriedInputs = () => fakeOf(daemon).received.filter(p => p.thread === fork.record.native);
    assert.match(carriedInputs().at(-1)?.input.text ?? "", /Prior side conversation/);
    assert.match(carriedInputs().at(-1)?.input.text ?? "", /block-4/);
    await c.request("turn/start", { threadId: fork.id, opId: opId(), input: text("Second promoted turn") });
    await until(() => fork.activeTurn === null, "second promoted turn complete");
    assert.equal(carriedInputs().at(-1)?.input.text, "Second promoted turn");
    const unpromoted = { btwId: randomUUID(), owner: randomUUID() };
    await c.request("btw/start", { ...unpromoted, threadId, text: "Never promote this" });
    await c.close();
    await daemon.stop("test");
    daemon = await startDaemon(home, { env });
    c = await client(daemon);
    await assert.rejects(c.request("btw/get", unpromoted), /Nothing was saved/);
    assert.deepEqual(daemon.core.summaryOf(daemon.core.thread(threadId)!).related, [fork.id]);
    assert.deepEqual(daemon.core.summaryOf(daemon.core.thread(fork.id)!).related, [threadId]);
  } finally {
    await c.close();
    await daemon.stop("test");
    await rm(home, { recursive: true, force: true });
  }
});

test("an uncertain promotion cannot fork a second time", async () => {
  const { BtwBroker } = await import("../src/session/btw.js");
  const { RpcError } = await import("../src/protocol/rpc.js");
  const broker = new BtwBroker();
  const access = { owner: randomUUID(), btwId: randomUUID() };
  try {
    broker.start({ ...access, threadId: "source", text: "Side question" },
      { id: "source", model: null, cutoff: "turn" }, async () => ({ ask: async () => "Side answer", close() {} }));
    await until(() => broker.get(access).state === "idle");
    let forks = 0;
    const attempt = async () => { forks++; throw new RpcError("outcome_unknown", "Fork reply was lost"); };
    await assert.rejects(broker.promote(access, attempt), /Fork reply was lost/);
    assert.match(broker.get(access).error ?? "", /outcome unknown/);
    await assert.rejects(broker.promote(access, attempt), /previous promotion/);
    assert.equal(forks, 1);
    assert.equal(broker.get(access).entries.at(-1)?.text, "Side answer");
  } finally { broker.dispose(); }
});
