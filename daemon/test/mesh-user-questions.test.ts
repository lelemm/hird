import { test } from "node:test";
import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as path from "node:path";
import { ASK_USER_QUESTIONS } from "../src/mesh/user-questions.js";
import type { RequestResponse } from "../src/protocol/generated/types.js";
import type { Daemon } from "../src/session/daemon.js";
import { client, FAKE, fakeOf, opId, RpcFailure, startDaemon, startThread, tmpHome, until } from "./helpers.js";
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
  const home = tmpHome("yaac-question-");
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
  const home = tmpHome("yaac-question-");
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
  const home = tmpHome("yaac-question-");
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
