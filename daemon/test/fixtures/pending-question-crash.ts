import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as path from "node:path";
import type { ThreadRecord } from "../../src/session/thread.js";
import { client, fakeOf, startDaemon, startThread, until } from "../helpers.js";

const [home, cut] = process.argv.slice(2);
assert.ok(home && (cut === "before" || cut === "after" || cut === "ordinary" || cut === "secret" || cut === "handoff"));
const daemon = await startDaemon(home);
const host = await client(daemon);
if (cut === "handoff") {
  const { threadId, requestId } = JSON.parse(fs.readFileSync(path.join(home, "question-crash.json"), "utf8"));
  const runtime = daemon.core.thread(threadId)!;
  const saveRequests = runtime.saveRequests.bind(runtime);
  const answerOp = "crash-during-answer-handoff";
  runtime.saveRequests = async (record) => {
    if (record.recoveredQuestion?.followup?.queued) {
      const queue = JSON.parse(fs.readFileSync(path.join(runtime.dir, "queue.json"), "utf8"));
      const [request] = JSON.parse(fs.readFileSync(path.join(runtime.dir, "requests.json"), "utf8"));
      assert.deepEqual(queue.map((entry: { opId?: string }) => entry.opId), [answerOp]);
      assert.equal(request.state, "resolved");
      assert.deepEqual(request.recoveredQuestion.followup, { opId: answerOp });
      process.exit(87);
    }
    await saveRequests(record);
  };
  await host.request("request/respond", {
    opId: answerOp, threadId, requestId, response: { requestKind: "question", answers: { q1: { selected: ["B"] } } },
  });
  throw new Error("The fixture did not interrupt the answer handoff.");
}
if (cut === "ordinary" || cut === "secret") {
  const { threadId, turnId } = await startThread(host, cut === "secret"
    ? "/fake ask-secret Paste the release token."
    : "/fake ask Which version? | A | B");
  const runtime = daemon.core.thread(threadId)!;
  await until(() => runtime.pendingRequestCount() === 1);
  const [request] = JSON.parse(fs.readFileSync(path.join(runtime.dir, "requests.json"), "utf8"));
  assert.equal(request.state, "pending");
  assert.equal(request.recoveredPending, undefined);
  assert.equal(runtime.requestLedgerUnknown, false);
  fs.writeFileSync(path.join(home, "question-crash.json"), JSON.stringify({
    threadId, requestId: request.requestId, native: runtime.record.native, turnId,
    storeDir: fakeOf(daemon).options.storeDir, recordDir: runtime.dir,
  }));
  process.exit(86);
}
const { threadId } = await startThread(host, "/fake say Before native Delete.");
const rt = daemon.core.thread(threadId)!;
await host.request("thread/subscribe", { threadId });
await until(() => !rt.activeTurn && rt.lastStatus === "completed", "the original turn to be recorded");
await host.request("thread/unsubscribe", { threadId });
const fake = fakeOf(daemon);
// The local record's timestamp comes from YAAC, which can create it a
// different clock tick from the native conversation.
const info = await fake.lookupThread(rt.record.native);
assert.ok(info);
rt.record.createdAt = new Date(Date.parse(info.createdAt) + 1000).toISOString();
await rt.saveRecord();
const remove = fake.remove.bind(fake);
const opId = "standalone-delete-crash";

fake.remove = async (native) => {
  const record = JSON.parse(fs.readFileSync(path.join(rt.dir, "thread.json"), "utf8")) as ThreadRecord;
  assert.equal(record.standaloneDeleteIntent?.opId, opId);
  assert.equal(record.standaloneDeleteIntent?.storeKey, rt.record.storeKey);
  assert.equal(record.standaloneDeleteIntent?.threadCreatedAt, rt.record.createdAt);
  assert.equal(record.standaloneDeleteIntent?.observation.info.native, native);
  assert.equal(record.standaloneDeleteIntent?.observation.info.createdAt, info.createdAt);
  const text = "/fake ask Which version? | A | B";
  const pendingTurn = await fake.startTurn(native, {
    parts: [{ type: "text", text }], text, files: [], images: [], origin: "user",
  }, {});
  await until(() => rt.pendingRequestCount() === 1);
  const [request] = JSON.parse(fs.readFileSync(path.join(rt.dir, "requests.json"), "utf8"));
  assert.equal(request.state, "pending");
  fs.writeFileSync(path.join(home, "delete-crash.json"), JSON.stringify({
    threadId, opId, requestId: request.requestId, native, turnId: pendingTurn, storeDir: fake.options.storeDir, recordDir: rt.dir,
  }));
  if (cut === "after") await remove(native);
  // Exit without shutdown, provider disposal or a response to the RPC.
  process.exit(86);
};

await host.request("thread/delete", { threadId, opId, alsoInHarness: true });
throw new Error("The fixture did not interrupt the native call.");
