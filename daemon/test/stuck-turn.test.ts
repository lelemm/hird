// A first prompt that never starts, and a turn whose harness process is gone (docs/05-threads.md,
// "A turn whose harness is gone"): never an endless "Running" — against the fake provider.

import { test } from "node:test";
import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as path from "node:path";
import { client, fakeOf, opId, sleep, startDaemon, startThread, TestClient, text, tmpHome, until } from "./helpers.js";
import { addressOf, childOf, itemsOf, stateOf, untilIdle } from "./mesh-helpers.js";
import type { Daemon } from "../src/session/daemon.js";

const MESH_OPTS = { waitMaxMs: 3000, permissionWaitMs: 4000, remotePollMs: 200, tickMs: 0, workerPollMs: 0, stopWaitMs: 600 };

async function setup(home = tmpHome("ystuck-")): Promise<{ d: Daemon; c: TestClient; home: string; done: () => Promise<void> }> {
  const d = await startDaemon(home, { mesh: MESH_OPTS });
  const c = await client(d);
  return {
    d,
    c,
    home,
    done: async () => {
      await c.close();
      await d.stop("test");
      fs.rmSync(home, { recursive: true, force: true });
    },
  };
}

function native(d: Daemon, threadId: string): string {
  return d.core.thread(threadId)!.record.native;
}

async function call(d: Daemon, threadId: string, tool: string, args: Record<string, unknown> = {}) {
  const att = fakeOf(d).meshAttachment(native(d, threadId))!;
  return att.call({ tool, args, meta: { threadId: native(d, threadId) } });
}

async function parent(d: Daemon, c: TestClient): Promise<string> {
  const { threadId } = await startThread(c, "/fake say ready", { agents: "allow" });
  await untilIdle(d, threadId);
  return threadId;
}

function turnEvents(d: Daemon, threadId: string): any[] {
  const rt = d.core.thread(threadId)!;
  return (d.core as any).journalOf(rt).entries().map((e: any) => e.event).filter((e: any) => e.type === "turnStarted" || e.type === "turnCompleted");
}

test("a worker whose harness fails before its first event: spawn_thread fails with the reason, and no thread is left running", async () => {
  const { d, c, done } = await setup();
  try {
    const a = await parent(d, c);
    const r = await call(d, a, "spawn_thread", { title: "Never starts", text: "/fake spawn-fail No conversation found with session ID: x" });
    assert.equal(r.isError, true, r.text);
    assert.match(r.text, /could not start the thread: No conversation found with session ID: x/);
    assert.deepEqual(d.mesh.store.peekThread(a)?.children ?? [], [], "no worker was recorded");
    assert.equal(d.busy().runningTurns, 0, "nothing shows as running");
  } finally {
    await done();
  }
});

test("a turn whose harness process is gone: stop_thread ends it with the reason, and the thread is usable again", async () => {
  const { d, c, done } = await setup();
  try {
    const a = await parent(d, c);
    const spawned = await call(d, a, "spawn_thread", { title: "Lost", text: "/fake vanish" });
    assert.equal(spawned.isError, false, spawned.text);
    const w = await childOf(d, a);
    const turn = await until(() => d.core.thread(w)!.activeTurn, "the worker's turn");
    await until(async () => (await fakeOf(d).runningTurn(native(d, w))) === null, "its process to be gone");
    assert.equal(d.core.thread(w)!.activeTurn, turn, "YAAC still thinks it runs: nothing said it ended");
    const r = await call(d, a, "stop_thread", { thread: addressOf(d, w) });
    assert.equal(r.isError, false, r.text);
    assert.match(r.text, /stopped — its harness was no longer running the turn/);
    assert.equal(d.core.thread(w)!.activeTurn, null);
    const end = turnEvents(d, w).at(-1);
    assert.equal(end.type, "turnCompleted");
    assert.equal(end.turnId, turn);
    assert.equal(end.status, "failed");
    assert.match(end.error, /not running this turn: its process ended/);
    assert.equal(stateOf(d, w), "stopped", "held, like any stopped thread");
    // Its parent's message starts it again: a new turn runs.
    const sent = await call(d, a, "send_message", { to: addressOf(d, w), text: "/fake say back again" });
    assert.equal(sent.isError, false, sent.text);
    await until(() => fakeOf(d).received.some((x) => x.thread === native(d, w) && /back again/.test(x.input.text)), "the new turn");
    await untilIdle(d, w);
    const items = await itemsOf(c, w);
    assert.ok(items.some((i: any) => i.kind === "agentMessage" && /back again/.test(i.text)), "it answered");
  } finally {
    await done();
  }
});

test("the user's Stop on a turn whose harness process is gone ends the turn as failed, with the reason", async () => {
  const { d, c, done } = await setup();
  try {
    const { threadId, turnId } = await startThread(c, "/fake vanish");
    await until(async () => (await fakeOf(d).runningTurn(native(d, threadId))) === null, "its process to be gone");
    assert.equal(d.core.thread(threadId)!.activeTurn, turnId);
    await c.request("turn/interrupt", { threadId, turnId });
    await untilIdle(d, threadId, 15000);
    const end = turnEvents(d, threadId).at(-1);
    assert.equal(end.status, "failed");
    assert.match(end.error, /not running this turn/);
    // Usable again: the next message starts a turn.
    const r: any = await c.request("turn/start", { opId: opId(), threadId, input: text("/fake say next") });
    assert.equal(r.outcome, "started");
    await untilIdle(d, threadId);
  } finally {
    await done();
  }
});

test("a message to a worker whose harness cannot take it is not lost silently: refused, said in the thread, never run", async () => {
  const { d, c, done } = await setup();
  try {
    const a = await parent(d, c);
    await call(d, a, "spawn_thread", { title: "Broken", text: "/fake say started" });
    const w = await childOf(d, a);
    await untilIdle(d, w);
    const native = d.core.thread(w)!.record.native;
    const inputs = () => fakeOf(d).received.filter(input => input.thread === native).length;
    const before = inputs();
    const sent = await call(d, a, "send_message", { to: addressOf(d, w), text: "/fake spawn-fail No conversation found with session ID: y" });
    assert.equal(sent.isError, false, sent.text);
    const rec = await until(() => d.mesh.store.all().find((m) => m.message.to === addressOf(d, w) && /spawn-fail/.test(m.message.text) && m.inState === "failed"), "the delivery to fail");
    assert.match(rec.receipt?.detail ?? "", /No conversation found with session ID: y/);
    assert.equal(inputs(), before, "the worker's harness never took it");
    assert.equal(d.core.thread(w)!.activeTurn, null, "no turn shows as running");
    const items = await itemsOf(c, w);
    assert.ok(items.some((i: any) => i.kind === "notice" && /could not be delivered \(the harness did not start the turn: No conversation found with session ID: y\)/.test(i.text)), "said in the worker's thread");
  } finally {
    await done();
  }
});

test("a turn the journal shows running, though the runtime file lost it, is ended on restart", async () => {
  const home = tmpHome("ystuck-");
  let d = await startDaemon(home, { mesh: MESH_OPTS });
  let c = await client(d);
  try {
    const { threadId, turnId } = await startThread(c, "/fake stall");
    await until(() => d.core.thread(threadId)!.activeTurn, "running");
    const dir = d.core.thread(threadId)!.dir;
    await c.close();
    await d.stop("test restart");
    // A crash of the machine: the runtime file's last write never reached the disk.
    const rtFile = path.join(dir, "runtime.json");
    fs.writeFileSync(rtFile, JSON.stringify({ ...JSON.parse(fs.readFileSync(rtFile, "utf8")), activeTurn: null, turnOrigin: null }));
    d = await startDaemon(home, { mesh: MESH_OPTS });
    c = await client(d);
    assert.equal(d.core.thread(threadId)!.activeTurn, null);
    const end = turnEvents(d, threadId).at(-1);
    assert.equal(end.type, "turnCompleted", "the open turn is closed, not left running in the transcript");
    assert.equal(end.turnId, turnId);
    assert.equal(end.status, "interrupted");
    await sleep(50);
  } finally {
    await c.close();
    await d.stop("test");
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("stop_thread returns within its probe budget and a late reply cannot end the held turn", { timeout: 5000 }, async () => {
  const { d, c, done } = await setup();
  try {
    const a = await parent(d, c);
    await call(d, a, "spawn_thread", { title: "Silent status", text: "/fake stall" });
    const w = await childOf(d, a);
    const rt = d.core.thread(w)!;
    const provider = fakeOf(d);
    const turn = await until(() => rt.activeTurn, "the worker's turn");
    let respond!: (value: null) => void;
    const pending = new Promise<null>((resolve) => { respond = resolve; });
    provider.runningTurn = () => pending;
    provider.interrupt = async () => {};
    delete provider.forceStop;
    const r = await call(d, a, "stop_thread", { thread: addressOf(d, w) });
    assert.match(r.text, /could not confirm that the turn ended/);
    assert.equal(rt.activeTurn, turn);
    assert.ok(rt.record.hold);
    respond(null);
    await sleep(40);
    assert.equal(rt.activeTurn, turn, "a response after Stop's deadline has no effect");
  } finally {
    await done();
  }
});
