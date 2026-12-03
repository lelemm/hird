import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as path from "node:path";
import { test } from "node:test";
import { PendingLedger } from "../src/session/pending-ledger.js";
import type { RequestResponse, ThreadSyncResult, TurnStartResult } from "../src/protocol/generated/types.js";
import { client, fakeOf, opId, readAll, startDaemon, startThread, tmpHome, until, waitTurnDone } from "./helpers.js";

const text = (value: string) => [{ type: "text", text: value }];
const eaccesSupported = process.platform !== "win32" && process.getuid?.() !== 0;

test("a startup EACCES preserves both primary ledgers across new work, permission recovery and another restart", { skip: !eaccesSupported }, async (t) => {
  const home = tmpHome("yaac-pending-ledger-");
  let daemon = await startDaemon(home);
  let host = await client(daemon);
  t.after(async () => {
    await host.close();
    await daemon.stop("test");
    fs.rmSync(home, { recursive: true, force: true });
  });
  const read = (file: string) => JSON.parse(fs.readFileSync(file, "utf8")) as Array<Record<string, unknown>>;
  const queued = await startThread(host, "/fake stall");
  const asking = await startThread(host, "/fake ask The original question? | Yes | No");
  const queue = () => daemon.core.thread(queued.threadId)!;
  const questions = () => daemon.core.thread(asking.threadId)!;
  const enqueue = (message: string) => host.request<TurnStartResult>("turn/start", {
    threadId: queued.threadId, opId: opId(), input: text(message), delivery: "queue",
  });
  await until(() => queue().activeTurn, "the first fixture turn");
  const first = await enqueue("/fake say first acknowledged message");
  assert.equal(first.outcome, "queued");
  await until(() => questions().pendingRequestCount() === 1, "the first durable question");
  const qFile = path.join(queue().dir, "queue.json");
  const rFile = path.join(questions().dir, "requests.json");
  const questionId = read(rFile)[0]!.requestId;
  assert.ok(questionId);
  assert.deepEqual(read(qFile).map((entry) => entry.queueId), [first.queueId]);
  await host.close();
  await daemon.stop("test");
  const oldQueue = fs.readFileSync(qFile);
  const oldRequests = fs.readFileSync(rFile);
  for (const file of [qFile, rFile]) fs.chmodSync(file, 0);
  t.after(() => {
    for (const file of [qFile, rFile]) if (fs.existsSync(file)) fs.chmodSync(file, 0o600);
  });

  daemon = await startDaemon(home);
  host = await client(daemon);
  assert.equal(queue().queueLedgerUnknown, true);
  assert.equal(questions().requestLedgerUnknown, true);
  await host.request("turn/start", { threadId: queued.threadId, opId: opId(), input: text("/fake stall") });
  const buffered = await enqueue("/fake say buffered while permissions were missing");
  await host.request("turn/start", { threadId: asking.threadId, opId: opId(),
    input: text("/fake ask The buffered question? | Now | Later") });
  const secondId = await until(() => [...questions().requests.keys()].find((id) => id !== questionId),
    "a distinct question while the primary is unreadable");
  assert.equal(questions().requestLedgerUnknown, true);
  assert.deepEqual(read(qFile + ".pending-recovery").map((entry) => entry.queueId), [buffered.queueId]);
  assert.deepEqual(read(rFile + ".pending-recovery").map((entry) => entry.requestId), [secondId]);

  for (const file of [qFile, rFile]) fs.chmodSync(file, 0o600);
  assert.deepEqual(fs.readFileSync(qFile), oldQueue);
  assert.deepEqual(fs.readFileSync(rFile), oldRequests);
  const merged = await enqueue("/fake say queued after permissions were restored");
  const expected = [first.queueId, buffered.queueId, merged.queueId];
  assert.deepEqual(queue().userQueue.map((entry) => entry.queueId), expected);
  assert.equal(queue().queueLedgerUnknown, false);
  await host.request("request/respond", { threadId: asking.threadId, opId: opId(), requestId: secondId,
    response: { requestKind: "question", answers: { q1: { selected: ["Now"] } } } });
  assert.deepEqual(new Set(read(rFile).map((entry) => entry.requestId)), new Set([questionId, secondId]));
  assert.equal(questions().requestLedgerUnknown, false);
  assert.ok(!fs.existsSync(qFile + ".pending-recovery") && !fs.existsSync(rFile + ".pending-recovery"));

  // Keep the verified old queue around for the second startup inspection.
  await host.request("turn/interrupt", { threadId: queued.threadId, turnId: queue().activeTurn, hold: true });
  await host.close();
  await daemon.stop("test");
  daemon = await startDaemon(home);
  host = await client(daemon);
  assert.deepEqual(queue().userQueue.map((entry) => entry.queueId), expected);
  assert.deepEqual(new Set(questions().requests.keys()), new Set([questionId, secondId]));
  assert.equal(queue().queueLedgerUnknown || questions().requestLedgerUnknown, false);
});

test("a recovery witness keeps an absent primary unknown and a completed merge is idempotent", (t) => {
  const home = tmpHome("yaac-ledger-witness-");
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const file = path.join(home, "pending.json");
  const buffer = file + ".pending-recovery";
  const write = (destination: string, entries: string[]) => fs.writeFileSync(destination, JSON.stringify(entries));
  const open = () => new PendingLedger(file, (entry): entry is string => typeof entry === "string", (entry) => entry);
  write(buffer, ["buffered"]);
  const recovering = open();
  assert.deepEqual(recovering.load(), ["buffered"]);
  assert.equal(recovering.isUnknown, true);
  assert.equal(recovering.save(["buffered", "new"]), undefined);
  assert.equal(fs.existsSync(file), false);
  assert.deepEqual(JSON.parse(fs.readFileSync(buffer, "utf8")), ["buffered", "new"]);

  // The primary has returned. Simulate a stop after publishing a complete
  // merge but before the recovery buffer could be retired.
  write(file, ["old", "buffered", "new"]);
  const restarted = open();
  assert.deepEqual(restarted.load(), ["old", "buffered", "new"]);
  assert.equal(restarted.isUnknown, false);
  assert.equal(fs.existsSync(buffer), false);
});

for (const result of ["present", "removed", "removed before the native error", "removed after a late request settles"] as const) {
  const nativeGone = result !== "present";
  const externallyAnswered = result === "removed after a late request settles";
  const response: RequestResponse = { requestKind: "question", answers: { q1: { selected: ["Yes"] } } };
  test(`legacy native delete keeps a late question and its journal when the native session is ${result}`, async (t) => {
    const home = tmpHome("yaac-late-delete-");
    let daemon = await startDaemon(home);
    let host = await client(daemon);
    t.after(async () => {
      await host.close();
      await daemon.stop("test");
      fs.rmSync(home, { recursive: true, force: true });
    });
    const { threadId, turnId } = await startThread(host, "/fake say Finished before verification.");
    await host.request("thread/subscribe", { threadId });
    await waitTurnDone(host, threadId, turnId);
    await host.request("thread/unsubscribe", { threadId });
    const runtime = daemon.core.thread(threadId)!;
    const provider = fakeOf(daemon);
    const native = runtime.record.native;
    const remove = provider.remove.bind(provider);
    const calls: string[] = [];
    const requestFile = path.join(runtime.dir, "requests.json");
    assert.equal(runtime.pendingRequestCount(), 0);
    assert.ok(await provider.lookupThread(native));
    provider.remove = async (id) => {
      calls.push(id);
      const prompt = "/fake ask A question during delete? | Yes | No";
      await provider.startTurn(id, { parts: [{ type: "text", text: prompt }], text: prompt, images: [], files: [], origin: "user" }, {});
      await until(() => runtime.pendingRequestCount() === 1, "the native question arrived during Delete");
      const recorded = JSON.parse(fs.readFileSync(requestFile, "utf8"))[0];
      assert.equal(recorded.state, "pending");
      if (externallyAnswered) {
        await provider.respond(id, recorded.requestId as string, structuredClone(response));
        await until(() => runtime.activeTurn === null && runtime.requests.get(recorded.requestId)?.state === "resolved",
          "the question settled outside YAAC before the native call returned");
      }
      if (nativeGone) await remove(id);
      if (result === "removed before the native error") throw new Error("The native reply was lost.");
    };
    const params = { threadId, opId: opId(), alsoInHarness: true };
    const reason = nativeGone ? /harness session was removed/ : /harness session is still present/;
    await assert.rejects(host.request("thread/delete", params), { code: "retention_stopped", message: reason });
    await assert.rejects(host.request("thread/delete", params), { code: "retention_stopped", message: reason });
    assert.deepEqual(calls, [native], "the same operation cannot invoke native Delete again");
    assert.equal(daemon.core.thread(threadId), runtime);
    assert.equal(await provider.lookupThread(native) === null, nativeGone);
    const pending = JSON.parse(fs.readFileSync(requestFile, "utf8"))[0].requestId as string;
    const page = await host.request<ThreadSyncResult>("thread/sync", { token: "" });
    if (!externallyAnswered) assert.equal(page.changed?.find((row) => row.id === threadId)?.state, "needsAttention");
    const history = () => readAll(host, threadId);
    assert.ok((await history()).some((p) => p.items.some((item) => item.kind === "request" && item.requestId === pending)));
    const answer = { threadId, opId: opId(), requestId: pending,
      response };
    if (externallyAnswered) {
      assert.equal(runtime.requests.get(pending)?.state, "resolved");
    } else if (!nativeGone) {
      await host.request("request/respond", answer);
      await until(() => runtime.requests.get(pending)?.state === "resolved", "the actual native answer");
    } else {
      await assert.rejects(host.request("request/respond", answer), { code: "provider_unavailable", message: /request is preserved/ });
      await host.close();
      await daemon.stop("test");
      daemon = await startDaemon(home);
      host = await client(daemon);
      assert.equal(daemon.core.thread(threadId)?.requests.get(pending)?.state, "pending");
      assert.ok((await history()).some((p) => p.items.some((item) => item.kind === "request" && item.requestId === pending)));
    }
  });
}
