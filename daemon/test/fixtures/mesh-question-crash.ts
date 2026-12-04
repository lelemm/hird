import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as path from "node:path";
import { client, fakeOf, startDaemon, startThread, until } from "../helpers.js";

const [home, cut] = process.argv.slice(2);
assert.ok(home && (cut === "question" || cut === "handoff"));
const daemon = await startDaemon(home);
const host = await client(daemon, "c_test", "fixture");
const image = path.join(home, "mesh-crash.json");
const requestId = "mq-12345678-1234-1234-1234-123456789abc";
if (cut === "question") {
  const { threadId, turnId } = await startThread(host, "/fake stall", { agents: "allow" });
  const rt = daemon.core.thread(threadId)!;
  const native = rt.record.native;
  const fake = fakeOf(daemon);
  void fake.meshAttachment(native)!.call({
    tool: "ask_user_questions", question: { id: requestId, resume: false }, meta: { threadId: native },
    args: { questions: [{ question: "Ship it?", header: "Ship", multiSelect: false,
      options: [{ label: "Yes", description: "Ship" }, { label: "No", description: "Hold" }] }] },
  });
  await until(() => rt.requests.get(requestId)?.state === "pending");
  const [request] = JSON.parse(fs.readFileSync(path.join(rt.dir, "requests.json"), "utf8"));
  assert.equal(request.state, "pending");
  fs.writeFileSync(image, JSON.stringify({ threadId, turnId, native, requestId, storeDir: fake.options.storeDir, recordDir: rt.dir }));
  process.exit(90);
}

const { threadId, recordDir } = JSON.parse(fs.readFileSync(image, "utf8"));
const rt = daemon.core.thread(threadId)!;
const save = rt.saveRequests.bind(rt);
const opId = "mesh-answer-crash";
rt.saveRequests = (record) => {
  if (record.state === "resolved" && record.meshQuestion?.answerOp === opId) {
    const [request] = JSON.parse(fs.readFileSync(path.join(recordDir, "requests.json"), "utf8"));
    const queue = JSON.parse(fs.readFileSync(path.join(recordDir, "queue.json"), "utf8"));
    assert.equal(request.state, "pending");
    assert.equal(request.meshQuestion.answerIntent.opId, opId);
    assert.deepEqual(queue.map((entry: { opId: string }) => entry.opId), [opId]);
    process.exit(91);
  }
  save(record);
};
await host.request("request/respond", {
  opId, threadId, requestId, response: { requestKind: "question", answers: { q1: { selected: ["No"] } } },
});
throw new Error("The fixture did not intercept the queue handoff.");
