import { test, type TestContext } from "node:test";
import { execFile } from "node:child_process";
import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as path from "node:path";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";
import { ASK_USER_QUESTIONS } from "../src/mesh/user-questions.js";
import type { RequestResponse, ThreadSyncResult } from "../src/protocol/generated/types.js";
import type { Daemon } from "../src/session/daemon.js";
import { client, FAKE, fakeOf, opId, RpcFailure, startDaemon, startThread, TestClient, tmpHome, until } from "./helpers.js";
import { kinds, untilIdle } from "./mesh-helpers.js";

const argumentsFor = {
  questions: [
    { question: "Which hosts?", header: "Hosts", multiSelect: true, options: [
      { label: "PC", description: "Use the desktop." },
      { label: "Phone", description: "Use the phone." },
    ] },
    { question: "When?", header: "Time", multiSelect: false, options: [
      { label: "Today", description: "Run today." },
      { label: "Tomorrow", description: "Run tomorrow." },
    ] },
  ],
};
const response: RequestResponse = { requestKind: "question", answers: {
  q1: { selected: ["PC", "Phone"] },
  q2: { selected: ["Today"], other: "Next week" },
} };

function ask(d: Daemon, threadId: string, signal?: AbortSignal) {
  const rt = d.core.thread(threadId)!;
  return fakeOf(d).meshAttachment(rt.record.native)!.call({ tool: ASK_USER_QUESTIONS, args: argumentsFor, signal });
}

test("questions wait for a human in full access, journal first and record an operation only once", async () => {
  const home = tmpHome("hird-question-");
  fs.writeFileSync(path.join(home, "instances.json"), JSON.stringify({ instances: [
    { id: FAKE, kind: "fake", enabled: true, backend: "auto", implicit: true, env: {
      FAKE_MODES: JSON.stringify([{ id: "free", displayName: "Free", tier: "fullAccess", skipsApprovals: true, isDefault: true }]),
    } },
  ] }));
  const d = await startDaemon(home);
  const c = await client(d);
  try {
    const { threadId } = await startThread(c, "/fake sleep 30000", { mode: "free" });
    const rt = d.core.thread(threadId)!;
    let settled = false;
    const answer = ask(d, threadId).then(result => { settled = true; return result; });
    const item = await until(async () => (await kinds(c, threadId, "request"))[0]);
    assert.equal(settled, false);
    assert.equal(item.blocking, true);
    assert.equal(item.state, "pending");
    assert.deepEqual(item.questions.map((q: { multiSelect: boolean; allowOther: boolean }) =>
      [q.multiSelect, q.allowOther]), [[true, true], [false, true]]);
    assert.equal(d.core.summaryOf(rt).state, "needsAttention");
    const records = JSON.parse(fs.readFileSync(path.join(rt.dir, "requests.json"), "utf8"));
    assert.equal(records[0].requestId, item.requestId);
    assert.ok(rt.journal!.entries().some(({ event }) => event.type === "itemStarted" && event.item.id === item.id));
    const params = { opId: opId(), threadId, requestId: item.requestId, response };
    await assert.rejects(c.request("request/respond", {
      ...params, opId: opId(), response: { requestKind: "question", answers: {} },
    }), (e: RpcFailure) => e.code === "invalid_params");
    await c.request("request/respond", params);
    assert.deepEqual(await answer, { text: JSON.stringify({ answers: { "Which hosts?": "PC, Phone", "When?": "Next week" } }), isError: false });
    await c.request("request/respond", params);
    await assert.rejects(c.request("request/respond", { ...params, opId: opId() }), (e: RpcFailure) => e.code === "request_not_pending");
    assert.equal(rt.journal!.entries().filter(({ event }) => event.type === "requestChanged" && event.state === "resolved").length, 1);
    assert.equal(fakeOf(d).answers.length, 0, "the answer uses the MCP result");
  } finally {
    await c.close();
    await d.stop("test");
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("the fallback follows the provider's native question capability and a stopped turn cancels", async () => {
  const home = tmpHome("hird-question-");
  const d = await startDaemon(home);
  const c = await client(d);
  try {
    const { threadId, turnId } = await startThread(c, "/fake sleep 30000");
    const provider = d.core.registry.get(d.core.thread(threadId)!.record.instance)!.provider!;
    provider.nativeUserQuestionTool = () => "ask_native";
    assert.match((await ask(d, threadId)).text, /Use your native ask_native/);
    assert.equal((await kinds(c, threadId, "request")).length, 0);
    provider.nativeUserQuestionTool = () => null;
    const answer = ask(d, threadId);
    const item = await until(async () => (await kinds(c, threadId, "request"))[0]);
    await c.request("turn/interrupt", { threadId, turnId });
    assert.deepEqual(await answer, { text: "cancelled", isError: true });
    assert.equal((await kinds(c, threadId, "request"))[0]!.state, "expired");
    await assert.rejects(c.request("request/respond", {
      opId: opId(), threadId, requestId: item.requestId, response,
    }), (e: RpcFailure) => e.code === "request_not_pending");
  } finally {
    await c.close();
    await d.stop("test");
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("after cancellation of the MCP call, the question stays open and its answer is the next user message", async () => {
  const home = tmpHome("hird-question-");
  const d = await startDaemon(home);
  const c = await client(d);
  try {
    const { threadId } = await startThread(c, "/fake sleep 800");
    const cancel = new AbortController();
    const answer = ask(d, threadId, cancel.signal);
    const item = await until(async () => (await kinds(c, threadId, "request"))[0]);
    cancel.abort();
    assert.deepEqual(await answer, { text: "cancelled", isError: true });
    assert.equal((await kinds(c, threadId, "request"))[0]!.state, "pending");
    const params = { opId: opId(), threadId, requestId: item.requestId, response };
    await c.request("request/respond", params);
    await c.request("request/respond", params);
    await until(async () => (await kinds(c, threadId, "userMessage")).some(m => m.opId === params.opId),
      "the durable follow-up to reach the next turn");
    await untilIdle(d, threadId);
    const messages = await kinds(c, threadId, "userMessage");
    const late = messages.filter(m => m.opId === params.opId);
    assert.equal(late.length, 1);
    assert.equal(late[0]!.parts[0].text, "Answers to your questions:\n\nWhich hosts?\nPC, Phone\n\nWhen?\nNext week");
  } finally {
    await c.close();
    await d.stop("test");
    fs.rmSync(home, { recursive: true, force: true });
  }
});

const crashFixture = fileURLToPath(new URL("./fixtures/mesh-question-crash.js", import.meta.url));

async function meshCrash(t: TestContext, surviving: boolean, cut = "question", exitCode = 90) {
  const home = tmpHome("hird-mesh-crash-");
  let close = async () => {};
  t.after(async () => {
    await close();
    fs.rmSync(home, { recursive: true, force: true });
  });
  await assert.rejects(promisify(execFile)(process.execPath, [crashFixture, home, cut]), { code: exitCode });
  const { threadId, turnId, native, requestId, storeDir, recordDir } = JSON.parse(
    fs.readFileSync(path.join(home, "mesh-crash.json"), "utf8"),
  ) as { threadId: string; turnId: string; native: string; requestId: string; storeDir: string; recordDir: string };
  if (surviving) fs.writeFileSync(path.join(storeDir, "survivors.json"), JSON.stringify([{ native, turnId }]));
  return {
    home, threadId, turnId, native, requestId, recordDir,
    params: { threadId, requestId, opId: "mesh-answer-crash", response: { requestKind: "question", answers: { q1: { selected: ["No"] } } } },
    async open() {
      await close();
      const d = await startDaemon(home);
      const c = await client(d, "c_test", "fixture");
      close = async () => {
        await c.close();
        await d.stop("test");
      };
      return { d, c, rt: d.core.thread(threadId)!, fake: fakeOf(d) };
    },
  };
}

for (const route of ["completed turn", "reattached tool"] as const) {
  test(`an answer saved without a mesh connection survives another daemon restart and reaches the ${route} once`, async (t) => {
    const { params, open, threadId, turnId, native, requestId, recordDir } = await meshCrash(t, true);
    let { d, c, rt, fake } = await open();
    assert.equal(rt.activeTurn, turnId);
    assert.equal(d.core.busy(true).pendingRequests, 1, "a live asking turn still blocks handover");
    await assert.rejects(c.request("request/respond", params), {
      code: "question_pending", message: /Your answer is saved.*Waiting for the original question/,
    });
    assert.equal((await kinds(c, threadId, "request"))[0]?.state, "pending");
    assert.equal(rt.userQueue.length, 0);
    assert.equal(fake.received.length, 0);
    const [draft] = JSON.parse(fs.readFileSync(path.join(recordDir, "requests.json"), "utf8"));
    assert.equal(draft.state, "pending");
    assert.equal(draft.meshQuestion.answerIntent.opId, params.opId);
    assert.deepEqual(draft.meshQuestion.answerIntent.resolution.answer, { requestKind: "question", answers: { q1: { selected: ["No"] } } });

    ({ d, c, rt, fake } = await open());
    assert.equal(rt.activeTurn, turnId);
    await assert.rejects(c.request("request/respond", params), { code: "question_pending" });
    await assert.rejects(c.request("request/respond", {
      ...params, opId: opId(), response: { requestKind: "question", answers: { q1: { selected: ["Yes"] } } },
    }), { code: "question_pending", message: /already saved/ });
    const sync = await c.request<ThreadSyncResult>("thread/sync", {});
    assert.equal(sync.changed?.find(row => row.id === threadId)?.state, "needsAttention");
    const waiting = (await kinds(c, threadId, "notice")).filter(item => item.id === `notice:mesh-answer-pending:${requestId}`);
    assert.equal(waiting.length, 1);
    assert.match(waiting[0].text, /Your answer is saved.*Waiting for the original question/);
    assert.equal(fake.received.length, 0);

    if (route === "reattached tool") {
      const result = await d.mesh.callTool(rt, {
        tool: ASK_USER_QUESTIONS, args: {}, question: { id: requestId, resume: true }, meta: { threadId: native },
      });
      assert.deepEqual(result, { text: JSON.stringify({ answers: { "Ship it?": "No" } }), isError: false });
    }
    fake.finishSurvivor(native, "Original turn completed.");
    await until(() => rt.requests.get(requestId)?.state === "resolved", "a durable mesh answer");
    if (route === "completed turn") await until(() => fake.received.length === 1, "one follow-up without another submit");
    await untilIdle(d, threadId);
    await c.request("request/respond", params);
    await c.request("request/respond", params);
    const replayedTool = await d.mesh.callTool(rt, {
      tool: ASK_USER_QUESTIONS, args: {}, question: { id: requestId, resume: true }, meta: { threadId: native },
    });
    if (route === "completed turn") {
      assert.equal(replayedTool.isError, true);
      assert.match(replayedTool.text, /answer is sent as their next message/);
    } else {
      assert.deepEqual(replayedTool, { text: JSON.stringify({ answers: { "Ship it?": "No" } }), isError: false });
    }
    assert.deepEqual(fake.received.map(({ thread, input }) => [thread, input.origin, input.text]), route === "completed turn"
      ? [[native, "user", "Answers to your questions:\n\nShip it?\nNo"]] : []);
    const [card] = await kinds(c, threadId, "request");
    assert.equal(card?.state, "resolved");
    assert.equal(card?.resolution.by, "client");
    assert.equal(card?.resolution.clientId, "c_test");
    assert.equal(rt.userQueue.length, 0);
  });
}

test("an ended mesh question keeps its saved answer pending when native lookup finds no session", async (t) => {
  const { params, open, threadId, native, requestId, recordDir } = await meshCrash(t, false);
  let { d, c, rt, fake } = await open();
  assert.equal(rt.activeTurn, null);
  assert.ok(await fake.lookupThread(native));
  // The store has changed, with no deletion notification for the daemon to trust.
  await fake.remove(native);
  assert.equal(await fake.lookupThread(native), null);
  await assert.rejects(c.request("request/respond", params), {
    code: "question_pending", message: /Your answer is saved.*could not verify the original harness session/,
  });
  assert.equal((await kinds(c, threadId, "request"))[0]?.state, "pending");
  assert.equal(rt.requests.get(requestId)?.resolution, undefined);
  assert.equal(rt.userQueue.length, 0);
  assert.equal(fake.received.length, 0);

  assert.equal(d.busy().pendingRequests, 1, "the inbox still counts the orphan");
  await c.request("daemon/handover", { when: "idle" });
  await c.waitClosed(10000);
  ({ d, c, rt, fake } = await open());
  assert.equal(rt.requests.get(requestId)?.state, "pending");
  assert.deepEqual(rt.requests.get(requestId)?.meshQuestion?.answerIntent?.resolution.answer, params.response);
  assert.equal((await kinds(c, threadId, "request"))[0]?.state, "pending");
  await fake.remove(native);
  fake.events.emit({ type: "threadRemoved", thread: native });
  ({ c, rt, fake } = await open());
  await assert.rejects(c.request("request/respond", params), { code: "question_pending", message: /reported this session deleted/ });
  const sync = await c.request<ThreadSyncResult>("thread/sync", {});
  assert.equal(sync.changed?.find(row => row.id === threadId)?.state, "needsAttention");
  assert.equal(rt.requests.get(requestId)?.state, "pending");
  assert.equal(rt.userQueue.length, 0);
  assert.equal(fake.received.length, 0);
  const [draft] = JSON.parse(fs.readFileSync(path.join(recordDir, "requests.json"), "utf8"));
  assert.equal(draft.meshQuestion.answerIntent.opId, params.opId);
  assert.deepEqual(draft.meshQuestion.answerIntent.resolution.answer, params.response);
});

test("after a crash between queue admission and mesh settlement, the saved answer starts one new turn", async (t) => {
  const { home, params, open, threadId, native, requestId } = await meshCrash(t, false);
  await assert.rejects(promisify(execFile)(process.execPath, [crashFixture, home, "handoff"]), { code: 91 });
  const { d, c, rt, fake } = await open();
  await until(() => fake.received.length === 1, "the original queue entry to start");
  await untilIdle(d, threadId);
  await c.request("request/respond", params);
  assert.equal(rt.requests.get(requestId)?.state, "resolved");
  assert.equal(rt.userQueue.length, 0);
  assert.deepEqual(fake.received.map(({ thread, input }) => [thread, input.origin, input.text]),
    [[native, "user", "Answers to your questions:\n\nShip it?\nNo"]]);
  const messages = await kinds(c, threadId, "userMessage");
  assert.equal(messages.filter(message => message.opId === params.opId).length, 1);
});

for (const [cut, exitCode] of [["before-release", 92], ["after-release", 93], ["after-receipt", 94], ["after-live-commit", 95]] as const) {
  test(`live mesh answer crash at ${cut} reconciles without blind delivery`, async (t) => {
    const { params, open, threadId, turnId, requestId, native, recordDir } = await meshCrash(t, false, cut, exitCode);
    const stored = () => JSON.parse(fs.readFileSync(path.join(recordDir, "requests.json"), "utf8"))[0];
    assert.equal(stored().state, cut === "after-live-commit" ? "resolved" : "pending");
    const { d, c, rt, fake } = await open();
    assert.notEqual(rt.activeTurn, turnId);
    assert.ok(await fake.lookupThread(native));
    if (cut === "after-release") {
      await assert.rejects(c.request("request/respond", params), {
        code: "question_pending", message: /may have received the answer.*will not send/,
      });
      const cards = await kinds(c, threadId, "request");
      assert.equal(cards[0]?.state, "pending");
      assert.equal(rt.userQueue.length, 0);
      assert.equal(fake.received.length, 0);
      assert.equal(stored().meshQuestion.answerIntent.liveOffered, true);
    } else {
      await c.request("request/respond", params);
      if (cut === "before-release") {
        await until(() => fake.received.length === 1, "the undelivered answer's follow-up");
        // The fast fake turn can finish while its delivered queue entry is still being removed.
        await until(() => rt.userQueue.length === 0, "the follow-up's queue removal");
      }
      await untilIdle(d, threadId);
      await c.request("request/respond", params);
      assert.equal(rt.requests.get(requestId)?.state, "resolved");
      assert.deepEqual(fake.received.map(({ input }) => [input.origin, input.text]), cut === "before-release"
        ? [["user", "Answers to your questions:\n\nShip it?\nNo"]] : []);
      assert.equal(stored().meshQuestion.answerOp, params.opId);
      assert.equal(rt.userQueue.length, 0);
    }
  });
}

test("an unacknowledged live answer can be recovered by the same tool call", async (t) => {
  const { params, open, threadId, native, requestId } = await meshCrash(t, true, "after-release", 93);
  const { d, c, rt, fake } = await open();
  await assert.rejects(c.request("request/respond", params), { code: "question_pending" });
  const result = await d.mesh.callTool(rt, {
    tool: ASK_USER_QUESTIONS, args: {}, question: { id: requestId, resume: true }, meta: { threadId: native },
  });
  assert.deepEqual(result, { text: '{"answers":{"Ship it?":"No"}}', isError: false });
  await until(() => rt.requests.get(requestId)?.state === "resolved");
  await c.request("request/respond", params);
  assert.equal(rt.userQueue.length, 0);
  assert.equal(fake.received.length, 0);
  assert.equal((await kinds(c, threadId, "request"))[0]?.state, "resolved");
});

test("a crash before saving the live answer leaves the user free to submit explicitly", async (t) => {
  const { params, open, threadId, requestId } = await meshCrash(t, false, "before-draft", 96);
  const { d, c, rt, fake } = await open();
  await assert.rejects(c.request("request/respond", params), { code: "outcome_unknown" });
  assert.equal(rt.requests.get(requestId)?.state, "pending");
  assert.equal(rt.requests.get(requestId)?.meshQuestion?.answerIntent, undefined);
  assert.equal(rt.userQueue.length, 0);
  assert.equal(fake.received.length, 0);

  await c.request("request/respond", { ...params, opId: "explicit-after-draft-loss" });
  await until(() => fake.received.length === 1, "the explicitly submitted answer");
  await untilIdle(d, threadId);
  assert.equal(fake.received.length, 1);
  assert.equal(rt.requests.get(requestId)?.state, "resolved");
});

async function dismissalClient(d: Daemon, id = "c_test", host = "test-host") {
  const c = await TestClient.connect(d.socketPath);
  const hello = await c.initialize(id, host, false, ["requestDismiss"]);
  assert.ok(hello.features.includes("requestDismiss"));
  return c;
}

test("a live mesh question is dismissed exactly once across clients; a composer message does not dismiss it", async t => {
  const home = tmpHome("hird-dismiss-live-");
  const d = await startDaemon(home);
  const c = await dismissalClient(d);
  const old = await client(d, "c_old");
  const other = await dismissalClient(d, "c_other");
  t.after(async () => {
    await Promise.all([c.close(), old.close(), other.close()]);
    await d.stop("test");
    fs.rmSync(home, { recursive: true, force: true });
  });
  const { threadId, turnId } = await startThread(c, "/fake sleep 30000");
  const rt = d.core.thread(threadId)!;
  const pending = ask(d, threadId);
  const item = await until(async () => (await kinds(c, threadId, "request")).find(item => item.dismissible === true));
  assert.equal((await kinds(old, threadId, "request"))[0]?.dismissible, undefined);
  await other.request("thread/subscribe", { threadId });
  const params = { opId: opId(), threadId, requestId: item.requestId };
  await assert.rejects(old.request("request/dismiss", params), { code: "capability_missing" });
  const now = await c.request("turn/start", { opId: opId(), threadId, delivery: "now",
    input: [{ type: "text", text: "steer without answering" }] });
  assert.equal(now.outcome, "steered");
  const followup = await c.request("turn/start", { opId: opId(), threadId, delivery: "queue",
    input: [{ type: "text", text: "continue with ordinary chat" }] });
  assert.equal(followup.outcome, "queued");
  assert.equal(rt.requests.get(item.requestId)?.state, "pending", "sending does not answer or dismiss the card");
  await Promise.all([c.request("request/dismiss", params), c.request("request/dismiss", params)]);
  assert.deepEqual(await pending, { text: "cancelled", isError: true });
  const changed = await other.waitEvent(e => e.event.type === "requestChanged" && e.event.state === "dismissed");
  assert.equal(changed.event.type === "requestChanged" && changed.event.resolution?.clientId, "c_test");
  assert.equal(rt.pendingRequestCount(), 0);
  assert.equal(rt.journal!.entries().filter(({ event }) => event.type === "requestChanged" && event.state === "dismissed").length, 1);
  await assert.rejects(c.request("request/respond", { ...params, opId: opId(), response }), { code: "request_not_pending" });
  await c.request("turn/interrupt", { threadId, turnId });
});

test("dismissal of an orphaned saved answer is journal-first and cannot deliver after restart", async t => {
  const { params, open, threadId, native, requestId, recordDir } = await meshCrash(t, false);
  const { d, c, rt, fake } = await open();
  await fake.remove(native);
  await assert.rejects(c.request("request/respond", params), { code: "question_pending" });
  const file = path.join(recordDir, "requests.json");
  const before = fs.readFileSync(file);
  const dismiss = await dismissalClient(d, "c_test", "fixture");
  try {
    assert.equal((await kinds(dismiss, threadId, "request"))[0]?.dismissible, true);
    const request = { opId: opId(), threadId, requestId };
    await dismiss.request("request/dismiss", request);
    await dismiss.request("request/dismiss", request);
    assert.equal(rt.requests.get(requestId)?.state, "dismissed");
    assert.equal(rt.requests.get(requestId)?.meshQuestion?.answerIntent, undefined);
    assert.equal((await kinds(dismiss, threadId, "request"))[0]?.state, "dismissed");
    await assert.rejects(c.request("request/respond", params), { code: "request_not_pending" });
    assert.equal(rt.pendingRequestCount(), 0);
    assert.equal(rt.userQueue.length, 0);
    assert.equal(fake.received.length, 0);
  } finally {
    await dismiss.close();
  }
  await c.close();
  await d.stop("test");
  // Reinstall the pre-dismissal ledger, simulating a crash after the journal
  // barrier and before its corresponding ledger rewrite.
  fs.writeFileSync(file, before);
  const restarted = await open();
  assert.equal(restarted.rt.requests.get(requestId)?.state, "dismissed");
  assert.equal(restarted.rt.requests.get(requestId)?.meshQuestion?.answerIntent, undefined);
  assert.equal(restarted.rt.pendingRequestCount(), 0);
  assert.equal(restarted.fake.received.length, 0);
  assert.equal((await kinds(restarted.c, threadId, "request"))[0]?.state, "dismissed");
});

test("a provider form uses the live decline only after it was journaled; approvals cannot use dismissal", async t => {
  const home = tmpHome("hird-dismiss-form-");
  const d = await startDaemon(home);
  const c = await dismissalClient(d);
  t.after(async () => {
    await c.close();
    await d.stop("test");
    fs.rmSync(home, { recursive: true, force: true });
  });
  const { threadId, turnId } = await startThread(c, "/fake sleep 30000");
  const rt = d.core.thread(threadId)!;
  const fake = fakeOf(d);
  const provider = d.core.registry.get(rt.record.instance)!.provider!;
  const ask = (requestId: string, request: import("../src/providers/types.js").RaisedRequest) => {
    fake.events.emit({ type: "requestRaised", thread: rt.record.native, turnId, requestId, request });
  };
  let calls = 0;
  provider.hasPendingRequest = (_, id) => id === "unsupported-question" || (id === "native-form" && calls === 0);
  provider.questionDecline = (_, id) => id !== "native-form" ? undefined : () => {
    assert.equal(rt.requests.get(id)?.state, "dismissed");
    assert.ok(rt.journal!.entries().some(({ event }) => event.type === "requestChanged" && event.requestId === id && event.state === "dismissed"));
    const stored = JSON.parse(fs.readFileSync(path.join(rt.dir, "requests.json"), "utf8")).find((r: { requestId: string }) => r.requestId === id);
    assert.equal(stored.state, "expired", "legacy readers recognise a settled request");
    assert.equal(stored.dismissed, true);
    calls++;
  };
  ask("unsupported-question", { requestKind: "question", questions: [{ id: "q", text: "Native question" }] });
  await until(() => rt.requests.has("unsupported-question"));
  assert.equal((await kinds(c, threadId, "request"))[0]?.dismissible, false);
  await assert.rejects(c.request("request/dismiss", { opId: opId(), threadId, requestId: "unsupported-question" }), { code: "capability_missing" });
  ask("native-form", { requestKind: "form", message: "Native form", schema: {} });
  await until(() => rt.requests.has("native-form"));
  assert.equal((await kinds(c, threadId, "request")).find(item => item.requestId === "native-form")?.dismissible, true);
  const params = { opId: opId(), threadId, requestId: "native-form" };
  await c.request("request/dismiss", params);
  await c.request("request/dismiss", params);
  assert.equal(calls, 1);
  ask("native-approval", { requestKind: "approval", approvalKind: "command", title: "Test", decisions: [] });
  await until(() => rt.requests.has("native-approval"));
  await assert.rejects(c.request("request/dismiss", { opId: opId(), threadId, requestId: "native-approval" }), { code: "request_not_pending" });
  assert.equal(rt.requests.get("native-approval")?.state, "pending");
});

test("a failing native decline never replays or reopens the journaled dismissal", async t => {
  const home = tmpHome("hird-dismiss-unknown-");
  const d = await startDaemon(home);
  const c = await dismissalClient(d);
  t.after(async () => {
    await c.close();
    await d.stop("test");
    fs.rmSync(home, { recursive: true, force: true });
  });
  const { threadId, turnId } = await startThread(c, "/fake sleep 30000");
  const rt = d.core.thread(threadId)!;
  let calls = 0;
  d.core.registry.get(rt.record.instance)!.provider!.questionDecline = () => () => {
    calls++;
    throw new Error("connection lost");
  };
  fakeOf(d).events.emit({ type: "requestRaised", thread: rt.record.native, turnId, requestId: "form",
    request: { requestKind: "form", message: "Form", schema: {} } });
  await until(() => rt.requests.has("form"));
  const params = { opId: opId(), threadId, requestId: "form" };
  await assert.rejects(c.request("request/dismiss", params), { code: "outcome_unknown", message: /dismissal was recorded/ });
  await assert.rejects(c.request("request/dismiss", params), { code: "outcome_unknown" });
  assert.equal(calls, 1);
  assert.equal(rt.requests.get("form")?.state, "dismissed");
  assert.equal(rt.pendingRequestCount(), 0);
});

test("stopping to dismiss requires consent to the exact turn, journals first and settles only after completion", async t => {
  const home = tmpHome("hird-dismiss-stop-");
  const d = await startDaemon(home);
  const c = await dismissalClient(d);
  let unblock!: () => void;
  const canStop = new Promise<void>(resolve => { unblock = resolve; });
  t.after(async () => {
    unblock();
    await c.close();
    await d.stop("test");
    fs.rmSync(home, { recursive: true, force: true });
  });
  const { threadId, turnId } = await startThread(c, "/fake sleep 30000");
  const rt = d.core.thread(threadId)!;
  const fake = fakeOf(d);
  const provider = d.core.registry.get(rt.record.instance)!.provider!;
  const requestId = "no-native-decline";
  provider.hasPendingRequest = (native, id) => native === rt.record.native && id === requestId;
  provider.questionDismissStopsTurn = (native, id, turn) => native === rt.record.native && id === requestId && turn === turnId;
  let stops = 0;
  const stop = provider.interrupt.bind(provider);
  provider.interrupt = async (native, turn) => {
    assert.equal(turn, turnId);
    assert.equal(rt.requests.get(requestId)?.state, "pending");
    assert.ok(rt.journal!.entries().some(({ event, meta }) =>
      event.type === "requestChanged" && event.requestId === requestId && meta?.dismissStop?.turnId === turnId));
    stops++;
    await canStop;
    // A native request withdrawal can arrive before turn completion.
    await new Promise<void>(resolve => fake.events.emit({ type: "requestExpired", thread: native, requestId, persisted: () => resolve() }));
    assert.equal(rt.requests.get(requestId)?.state, "pending");
    await stop(native, turn);
  };
  fake.events.emit({ type: "requestRaised", thread: rt.record.native, turnId, requestId,
    request: { requestKind: "question", questions: [{ id: "one", text: "Choose one" }] } });
  await until(() => rt.requests.has(requestId));
  const [card] = await kinds(c, threadId, "request");
  assert.equal(card?.dismissible, true);
  assert.equal(card?.dismissStopsTurn, true);
  const params = { opId: opId(), threadId, requestId };
  await assert.rejects(c.request("request/dismiss", params), { code: "turn_mismatch" });
  await assert.rejects(c.request("request/dismiss", { ...params, stopTurnId: "previous-turn" }), { code: "turn_mismatch" });
  assert.equal(stops, 0);
  const confirmed = { ...params, stopTurnId: turnId };
  const dismissal = c.request("request/dismiss", confirmed);
  const duplicate = c.request("request/dismiss", confirmed);
  await until(() => stops === 1);
  assert.equal(rt.requests.get(requestId)?.state, "pending");
  assert.equal((await kinds(c, threadId, "request"))[0]?.dismissible, false);
  await assert.rejects(c.request("request/respond", { ...params, opId: opId(), response }), { code: "request_not_pending" });
  unblock();
  await Promise.all([dismissal, duplicate]);
  assert.equal(stops, 1);
  const journal = rt.journal!.entries();
  const ending = journal.findIndex(({ event }) => event.type === "turnCompleted" && event.turnId === turnId);
  const dismissed = journal.findIndex(({ event }) => event.type === "requestChanged" && event.state === "dismissed");
  assert.ok(ending >= 0 && dismissed > ending);
  assert.equal((await kinds(c, threadId, "request"))[0]?.state, "dismissed");
  assert.equal(rt.pendingRequestCount(), 0);
});

test("an uncertain Stop decision survives a ledger cut and settles when the original turn ends, without another Stop", async t => {
  const { open, native, turnId, threadId, requestId, recordDir } = await meshCrash(t, true);
  const { d, c, rt, fake } = await open();
  const provider = d.core.registry.get(rt.record.instance)!.provider!;
  provider.questionDismissStopsTurn = (thread, request, turn) => thread === native && request === requestId && turn === turnId;
  let stops = 0;
  provider.interrupt = async () => {
    stops++;
    throw new Error("lost connection while stopping");
  };
  const file = path.join(recordDir, "requests.json");
  const prior = fs.readFileSync(file);
  const dismiss = await dismissalClient(d, "c_test", "fixture");
  const params = { opId: opId(), threadId, requestId, stopTurnId: turnId };
  try {
    await assert.rejects(dismiss.request("request/dismiss", params), { code: "outcome_unknown", message: /could not confirm.*stopped/ });
    assert.equal(stops, 1);
    assert.equal(rt.requests.get(requestId)?.state, "pending");
    assert.equal(fake.received.length, 0);
  } finally {
    await dismiss.close();
  }
  await c.close();
  await d.stop("test");
  fs.writeFileSync(file, prior);
  const restarted = await open();
  assert.equal(restarted.rt.activeTurn, turnId, "startup did not send another Stop");
  assert.equal(restarted.rt.requests.get(requestId)?.dismissStop?.opId, params.opId, "the journal restored the intent");
  const observe = await dismissalClient(restarted.d, "c_test", "fixture");
  try {
    const [waiting] = await kinds(observe, threadId, "request");
    assert.equal(waiting?.state, "pending");
    assert.equal(waiting?.dismissible, false);
    assert.equal(waiting?.dismissStopsTurn, true);
    await assert.rejects(observe.request("request/dismiss", params), { code: "outcome_unknown" });
    restarted.fake.finishSurvivor(native, "The original turn ended.");
    await until(() => restarted.rt.requests.get(requestId)?.state === "dismissed");
    await observe.request("request/dismiss", params); // check original receipt, no new Stop
    assert.equal((await kinds(observe, threadId, "request"))[0]?.state, "dismissed");
    assert.equal(restarted.fake.received.length, 0);
  } finally {
    await observe.close();
  }
});
