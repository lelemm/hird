// P586: test both dialects against the same target and restart its durable journal and queue.

import { test } from "node:test";
import assert from "node:assert/strict";
import { rmSync } from "node:fs";
import { client, fakeOf, opId, startDaemon, startThread, TestClient, text, tmpHome, until } from "./helpers.js";
import { itemsOf, untilIdle } from "./mesh-helpers.js";
import type { Daemon } from "../src/session/daemon.js";

const desk = { hostname: "workstation", kind: "egui" };
const phone = { hostname: "phone", kind: "android" };
const windows = { hostname: "laptop", kind: "wpf" };
const stamp = (device: typeof desk) => ({ type: "device", device, clientId: "owner" });

async function attach(d: Daemon, id = "owner") {
  const c = await TestClient.connect(d.socketPath);
  const hello = await c.request("initialize", {
    protocol: { min: 1, max: 1 }, client: { name: "hird", version: "test", id },
    clientFeatures: ["messageSource"],
  });
  assert.ok(hello.features.includes("messageSource"));
  return c;
}

async function sources(c: TestClient, id: string) {
  const result = new Map<string, unknown>();
  for (const item of await itemsOf(c, id)) {
    if (item.kind === "userMessage" && item.parts[0]?.type === "text") {
      result.set(item.parts[0].text, item.sentFrom);
    }
  }
  return result;
}

test("sending devices survive replay, queue edits, promotion, and target restart", async () => {
  const home = tmpHome("ysrc-");
  let d = await startDaemon(home);
  let c = await attach(d);
  try {
    const { threadId, turnId } = await startThread(c, "/fake stall", { messageDevice: desk });
    const send = (prompt: string, device: typeof desk, delivery?: string) =>
      c.request("turn/start", { opId: opId(), threadId, input: text(prompt), messageDevice: device, delivery });
    assert.equal((await send("composer now", phone, "now")).outcome, "steered");
    await c.request("turn/steer", { opId: opId(), threadId, turnId, input: text("explicit steer"), messageDevice: windows });
    const { queueId } = await send("queued for promotion", phone, "queue");
    // The body can change and another device can promote the queued message.
    await c.request("turn/queueEdit", { opId: opId(), threadId, queueId, input: text("edited") });
    await c.request("turn/queuePromote", { opId: opId(), threadId, queueId, messageDevice: windows });
    const replayed = await sources(c, threadId);
    assert.deepEqual(replayed.get("/fake stall"), stamp(desk));
    assert.deepEqual(replayed.get("composer now"), stamp(phone));
    assert.deepEqual(replayed.get("explicit steer"), stamp(windows));
    assert.deepEqual(replayed.get("edited"), stamp(phone));

    await send("/fake say after restart", windows, "queue");
    await c.close();
    await d.stop("test");
    d = await startDaemon(home);
    c = await attach(d);
    await until(async () => (await sources(c, threadId)).has("/fake say after restart"), "restored queued input in the committed journal");
    await untilIdle(d, threadId);
    const afterRestart = await sources(c, threadId);
    assert.deepEqual(afterRestart.get("/fake stall"), stamp(desk));
    assert.deepEqual(afterRestart.get("/fake say after restart"), stamp(windows));

    await send("/fake say idle send", desk);
    await untilIdle(d, threadId);
    await c.request("turn/shellCommand", { opId: opId(), threadId, command: "ls", messageDevice: phone });
    await untilIdle(d, threadId);
    const later = await sources(c, threadId);
    assert.deepEqual(later.get("/fake say idle send"), stamp(desk));
    assert.deepEqual(later.get("!ls"), stamp(phone));

    const fork = await c.request("thread/fork", {
      opId: opId(), source: threadId, instance: d.core.thread(threadId)!.record.instance,
      input: text("/fake say forked"), messageDevice: desk,
    });
    assert.deepEqual((await sources(c, fork.threadId)).get("/fake say forked"), stamp(desk));

    await fakeOf(d).runExternalTurn(d.core.thread(threadId)!.record.native, "outside", 0);
    await until(async () => (await sources(c, threadId)).has("(typed in the terminal)"), "native input");
    assert.deepEqual((await sources(c, threadId)).get("(typed in the terminal)"), { type: "outsideHird" });

    const parent = await startThread(c, "/fake subagent Explore | Map the parser | Found it.", { messageDevice: desk });
    await untilIdle(d, parent.threadId);
    const child = await until(async () => {
      const index = await c.request("thread/sync", { token: "" });
      return index.changed.find((thread: { subagent?: unknown; title: string }) => thread.subagent && thread.title === "Map the parser");
    }, "reported native subagent");
    const childSources = await until(async () => {
      const observed = await sources(c, child.id);
      return observed.has("Map the parser") ? observed : undefined;
    }, "published native subagent prompt");
    assert.ok(childSources.has("Map the parser"), "the agent-authored prompt is still present");
    assert.equal(childSources.get("Map the parser"), undefined, "agent-authored input is not an external human prompt");

    const old = await client(d, "owner");
    const other = await attach(d, "another-owner");
    try {
      assert.ok([...await sources(old, threadId)].every(([, source]) => source === undefined));
      assert.equal((await sources(other, threadId)).get("/fake stall"), undefined);
      const legacy = await startThread(old, "/fake say legacy", { messageDevice: desk });
      assert.equal((await sources(c, legacy.threadId)).get("/fake say legacy"), undefined);
    } finally {
      await old.close();
      await other.close();
    }
  } finally {
    await c.close();
    await d.stop("test");
    rmSync(home, { recursive: true, force: true });
  }
});
