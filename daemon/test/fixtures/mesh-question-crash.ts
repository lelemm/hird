import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as path from "node:path";
import { client, fakeOf, startDaemon, startThread, until } from "../helpers.js";

const [home, cut] = process.argv.slice(2);
assert.ok(home && cut);
const liveCut = cut === "before-draft" || cut === "before-release" || cut === "after-release" || cut === "after-receipt" || cut === "after-live-commit";
assert.ok(cut === "question" || cut === "handoff" || liveCut);
const daemon = await startDaemon(home);
const host = await client(daemon, "c_test", "fixture");
const image = path.join(home, "mesh-crash.json");
const requestId = "mq-12345678-1234-1234-1234-123456789abc";
if (cut === "question" || liveCut) {
  const { threadId, turnId } = await startThread(host, "/fake stall", { agents: "allow" });
  const rt = daemon.core.thread(threadId)!;
  const native = rt.record.native;
  const fake = fakeOf(daemon);
  const tool = fake.meshAttachment(native)!.call({
    tool: "ask_user_questions", question: { id: requestId, resume: false }, meta: { threadId: native },
    deferQuestionHandoff: liveCut,
    args: { questions: [{ question: "Ship it?", header: "Ship", multiSelect: false,
      options: [{ label: "Yes", description: "Ship" }, { label: "No", description: "Hold" }] }] },
  });
  await until(() => rt.requests.get(requestId)?.state === "pending");
  const [request] = JSON.parse(fs.readFileSync(path.join(rt.dir, "requests.json"), "utf8"));
  assert.equal(request.state, "pending");
  fs.writeFileSync(image, JSON.stringify({ threadId, turnId, native, requestId, storeDir: fake.options.storeDir, recordDir: rt.dir }));
  if (!liveCut) process.exit(90);
  const opId = "mesh-answer-crash";
  if (cut === "before-draft") {
    const save = rt.saveRequests.bind(rt);
    rt.saveRequests = async (next) => {
      if (next.meshQuestion?.answerIntent?.opId === opId) process.exit(96);
      await save(next);
    };
  }
  const submit = host.request("request/respond", {
    opId, threadId, requestId, response: { requestKind: "question", answers: { q1: { selected: ["No"] } } },
  });
  const result = await tool;
  assert.equal(result.text, '{"answers":{"Ship it?":"No"}}');
  assert.equal(result.isError, false);
  const handoff = result.questionHandoff;
  assert.ok(handoff);
  const readCard = () => JSON.parse(fs.readFileSync(path.join(rt.dir, "requests.json"), "utf8"))[0];
  assert.equal(readCard().state, "pending");
  assert.equal(readCard().meshQuestion.answerIntent.opId, opId);
  assert.equal(readCard().meshQuestion.answerIntent.liveOffered, undefined);
  if (cut === "before-release") process.exit(92);

  assert.equal(await handoff.begin?.(), true);
  assert.equal(readCard().meshQuestion.answerIntent.liveOffered, true);
  assert.equal(readCard().state, "pending");
  if (cut === "after-release") process.exit(93);

  const save = rt.saveRequests.bind(rt);
  rt.saveRequests = async (next) => {
    if (next.state === "resolved") {
      assert.equal(next.meshQuestion?.answerOp, opId);
      const receipts = fs.readdirSync(rt.dir).filter(name => name.endsWith(".ack"));
      assert.equal(receipts.length, 1);
      assert.equal(readCard().state, "pending");
      if (cut === "after-receipt") process.exit(94);
    }
    await save(next);
    if (next.state === "resolved" && cut === "after-live-commit") {
      assert.equal(readCard().state, "resolved");
      process.exit(95);
    }
  };
  handoff.acknowledge();
  await submit;
  throw new Error("The fixture did not interrupt the live handoff.");
}

const { threadId, recordDir } = JSON.parse(fs.readFileSync(image, "utf8"));
const rt = daemon.core.thread(threadId)!;
const save = rt.saveRequests.bind(rt);
const opId = "mesh-answer-crash";
rt.saveRequests = async (record) => {
  if (record.state === "resolved" && record.meshQuestion?.answerOp === opId) {
    const [request] = JSON.parse(fs.readFileSync(path.join(recordDir, "requests.json"), "utf8"));
    const queue = JSON.parse(fs.readFileSync(path.join(recordDir, "queue.json"), "utf8"));
    assert.equal(request.state, "pending");
    assert.equal(request.meshQuestion.answerIntent.opId, opId);
    assert.deepEqual(queue.map((entry: { opId: string }) => entry.opId), [opId]);
    process.exit(91);
  }
  await save(record);
};
await host.request("request/respond", {
  opId, threadId, requestId, response: { requestKind: "question", answers: { q1: { selected: ["No"] } } },
});
throw new Error("The fixture did not intercept the queue handoff.");
