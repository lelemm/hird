// P342: a tool approval in a thread whose mode never asks is approved by yaacd itself —
// journaled first, recorded `by: yaacd` with the mode — while questions, forms and every
// prompt in an asking mode still reach the user. Driven through the fake provider (the rule
// lives in the session core) and through Codex's fake app-server.

import { test } from "node:test";
import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { codexProviderFactory } from "../src/providers/codex/index.js";
import type { RaisedRequest } from "../src/providers/types.js";
import type { Daemon } from "../src/session/daemon.js";
import { Persistence } from "../src/util/persist.js";
import { FAKE, client, fakeOf, opId, readAll, sleep, startDaemon, startThread, text, tmpHome, until, waitTurnDone, type TestClient } from "./helpers.js";
import { FakeCodex } from "./fixtures/codex/fake-codex.js";

const MODES = [
  { id: "f-ask", displayName: "Fake ask", isDefault: true, autonomy: "ask" },
  { id: "f-bypass", displayName: "Fake bypass", skipsApprovals: true, autonomy: "full" },
];

async function setup(): Promise<{ d: Daemon; c: TestClient; done: () => Promise<void> }> {
  const home = tmpHome("yaa-");
  fs.writeFileSync(
    path.join(home, "instances.json"),
    JSON.stringify({ instances: [{ id: FAKE, kind: "fake", enabled: true, backend: "auto", implicit: true, env: { FAKE_MODES: JSON.stringify(MODES) } }] }),
  );
  const d = await startDaemon(home);
  const c = await client(d);
  return {
    d,
    c,
    done: async () => {
      await c.close();
      await d.stop("test");
      fs.rmSync(home, { recursive: true, force: true });
    },
  };
}

const requestsOf = async (c: TestClient, threadId: string) => (await readAll(c, threadId)).flatMap((p) => p.items).filter((i) => i.kind === "request") as any[];

test("an automatic approval waits for the committed request prefix before reaching the harness", async () => {
  const { d, c, done } = await setup();
  let release!: () => void;
  const held = new Promise<void>((resolve) => { release = resolve; });
  const sync = Persistence.prototype.syncOpenFile;
  let once = false;
  try {
    const { threadId } = await startThread(c, "/fake say ready", { mode: "f-bypass" });
    const rt = d.core.thread(threadId)!;
    await until(() => !rt.activeTurn);
    const journal = rt.journal!;
    const log = path.join(journal.dir, "events.jsonl");
    await c.request("thread/subscribe", { threadId, epoch: journal.epoch, afterSeq: journal.headSeq });
    Persistence.prototype.syncOpenFile = async function(fd, kind, dir) {
      const current = fs.fstatSync(fd);
      const inode = fs.statSync(log, { throwIfNoEntry: false });
      if (!once && inode?.ino === current.ino && inode.dev === current.dev && fs.readFileSync(log, "utf8").includes('"by":"yaacd"')) {
        once = true;
        await held;
      }
      return sync.call(this, fd, kind, dir);
    };
    const started = c.request("turn/start", { opId: opId(), threadId, input: text("/fake approve preview checksum") });
    await until(() => once, "the automatic approval journal barrier");
    await c.request("ping");
    assert.match(fs.readFileSync(path.join(rt.dir, "requests.json"), "utf8"), /"state":"submitted"/);
    assert.deepEqual(fakeOf(d).answers, []);
    assert.equal(c.events(threadId).some(({ event }) => event.type === "itemStarted" && event.item.kind === "request"), false);
    release();
    await waitTurnDone(c, threadId, (await started).turnId);
    assert.equal(fakeOf(d).answers.length, 1);
  } finally {
    release();
    Persistence.prototype.syncOpenFile = sync;
    await done();
  }
});

test("a snapshot-only automatic approval recovers pending without sending an answer", async (t) => {
  const home = tmpHome();
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  let daemon = await startDaemon(home);
  let connection = await client(daemon);
  try {
    const { threadId, turnId } = await startThread(connection, "/fake say ready");
    const rt = daemon.core.thread(threadId)!;
    await until(() => !rt.activeTurn);
    await connection.close();
    await daemon.stop("snapshot-only recovery image");
    const at = new Date().toISOString();
    const automatic = { mode: "f-bypass" };
    const requestId = "approval-before-journal";
    fs.writeFileSync(path.join(rt.dir, "requests.json"), JSON.stringify([{
      requestId, itemId: `request:${requestId}`, turnId, requestKind: "approval", state: "submitted", secretQuestions: [], automatic,
      raised: { request: { requestKind: "approval", action: "command", command: "preview checksum", reason: "fixture", decisions: [] }, blocking: true, at },
      resolution: { by: "yaacd", automatic, answer: { requestKind: "approval", decision: "allow" }, at },
    }]));
    daemon = await startDaemon(home);
    connection = await client(daemon);
    const [req] = await requestsOf(connection, threadId);
    assert.equal(req.requestId, requestId);
    assert.equal(req.state, "pending");
    assert.equal(req.resolution, undefined);
    assert.deepEqual(fakeOf(daemon).answers, []);
  } finally {
    await connection.close();
    await daemon.stop("test cleanup");
  }
});

test("stopping during the automatic approval barrier keeps the request without calling the disposed adapter", async () => {
  const { d, c, done } = await setup();
  const sync = Persistence.prototype.syncOpenFile;
  let release!: () => void;
  const held = new Promise<void>((resolve) => { release = resolve; });
  try {
    const { threadId } = await startThread(c, "/fake say ready", { mode: "f-bypass" });
    const rt = d.core.thread(threadId)!;
    await until(() => !rt.activeTurn);
    const fake = fakeOf(d);
    const originalDispose = fake.dispose;
    const respond = fake.respond;
    let disposing = false;
    let invocations = 0;
    fake.dispose = async () => { disposing = true; await originalDispose(); };
    fake.respond = (...args) => { invocations++; return respond(...args); };
    const capturedAnswer = fake.respond;
    const log = path.join(rt.journal!.dir, "events.jsonl");
    let intercept = false;
    Persistence.prototype.syncOpenFile = async function(fd, kind, dir) {
      const stat = fs.fstatSync(fd);
      const inode = fs.statSync(log, { throwIfNoEntry: false });
      if (!intercept && stat.ino === inode?.ino && stat.dev === inode.dev && fs.readFileSync(log, "utf8").includes('"by":"yaacd"')) {
        intercept = true;
        await held;
      }
      return sync.call(this, fd, kind, dir);
    };
    const start = c.request("turn/start", { opId: opId(), threadId, input: text("/fake approve preview checksum") }).catch(() => null);
    await until(() => intercept, "the automatic approval journal barrier");
    const stopping = d.stop("held approval during shutdown");
    await until(() => disposing, "provider to enter disposal");
    assert.equal(invocations, 0);
    release();
    await stopping;
    void start;
    const [request] = [...rt.requests.values()];
    assert.equal(request?.state, "pending");
    assert.equal(invocations, 0);
    assert.throws(() => capturedAnswer(rt.record.native, request!.requestId, { requestKind: "approval", decision: "allow" }), /generation has closed/);
    assert.equal(invocations, 0);
    assert.equal(JSON.parse(fs.readFileSync(path.join(d.config.home, "state.json"), "utf8")).clean, true);
    const journal = fs.readFileSync(log, "utf8");
    assert.ok(journal.includes(`"requestId":"${request!.requestId}","state":"pending"`));
  } finally {
    release();
    Persistence.prototype.syncOpenFile = sync;
    await done();
  }
});

for (const automatic of [false, true]) {
  for (const order of ["confirm first", "reject first", "client disconnects"] as const) {
    test(`${automatic ? "automatic" : "manual"} answer reconciles ${order} without sending a second answer`, async () => {
      const { d, c, done } = await setup();
      const observer = await client(d, "c_observer");
      const fake = fakeOf(d);
      const respond = fake.respond;
      const sync = Persistence.prototype.syncOpenFile;
      let release!: () => void;
      const held = new Promise<void>((resolve) => { release = resolve; });
      let returned!: () => void;
      const reply = new Promise<void>((resolve) => { returned = resolve; });
      let answers = 0;
      try {
        const { threadId, turnId } = await startThread(c, "/fake say ready", { mode: automatic ? "f-bypass" : "f-ask" });
        const rt = d.core.thread(threadId)!;
        await until(() => !rt.activeTurn);
        const journal = rt.journal!;
        const log = path.join(journal.dir, "events.jsonl");
        const requestId = "approval-race";
        const response = { requestKind: "approval", decision: "allow" } as const;
        fake.respond = async () => {
          answers++;
          await reply;
          throw new Error("provider reply was lost");
        };
        fake.events.emit({ type: "requestRaised", thread: rt.record.native, turnId, requestId,
          mode: automatic ? "f-bypass" : "f-ask", request: { requestKind: "approval", approvalKind: "command", title: "Run fixture command",
            decisions: [{ id: "allow", kind: "allow", label: "Allow" }] } });
        const answer = { opId: opId(), threadId, requestId, response };
        await until(() => rt.requests.has(requestId), "request to be registered");
        const first = automatic ? undefined : c.request("request/respond", answer).then(() => null, (error: Error) => error);
        await until(() => answers === 1, "one invocation of the provider");

        const heldState = order === "reject first" ? "unknown" : "resolved";
        let intercepted = false;
        Persistence.prototype.syncOpenFile = async function(fd, kind, dir) {
          const opened = fs.fstatSync(fd);
          const inode = fs.statSync(log, { throwIfNoEntry: false });
          if (!intercepted && opened.ino === inode?.ino && opened.dev === inode.dev &&
              fs.readFileSync(log, "utf8").includes(`"requestId":"${requestId}","state":"${heldState}"`)) {
            intercepted = true;
            await held;
          }
          return sync.call(this, fd, kind, dir);
        };
        const confirm = () => fake.events.emit({ type: "requestResolved", thread: rt.record.native, requestId, by: "client", answer: response });
        if (order === "reject first") returned();
        else confirm();
        await until(() => intercepted, "the request resolution journal barrier");
        if (order === "client disconnects") await c.close();
        if (order !== "reject first") returned();
        // The competing answer arrives while the previous one is still locked on its barrier.
        await assert.rejects(observer.request("request/respond", { ...answer, opId: opId() }), { code: "request_not_pending" });
        if (order === "reject first") confirm();
        confirm();
        release();
        await until(() => rt.requests.get(requestId)?.state === "resolved", "durable confirmation");
        if (order !== "client disconnects") assert.equal(await first ?? null, null);
        else if (!automatic) await observer.request("request/respond", answer);

        const [item] = await requestsOf(observer, threadId);
        assert.equal(item.state, "resolved");
        assert.equal(item.resolution.by, automatic ? "yaacd" : "client");
        const states = journal.entries().flatMap(({ event }) => event.type === "requestChanged" && event.requestId === requestId ? [event.state] : []);
        assert.deepEqual(states, [...(automatic ? [] : ["submitted"]), ...(order === "reject first" ? ["unknown"] : []), "resolved"]);
        await assert.rejects(observer.request("request/respond", { ...answer, opId: opId() }), { code: "request_not_pending" });
        assert.equal(answers, 1);
      } finally {
        returned();
        release();
        Persistence.prototype.syncOpenFile = sync;
        fake.respond = respond;
        await observer.close();
        await done();
      }
    });
  }
}

test("P342: a tool approval in a never-ask mode is journaled, then approved by yaacd with the mode and the reason", async () => {
  const { d, c, done } = await setup();
  try {
    const { threadId, turnId } = await startThread(c, "/fake approve rm -rf build", { mode: "f-bypass" });
    await c.request("thread/subscribe", { threadId, epoch: 1, afterSeq: 0 });
    await waitTurnDone(c, threadId, turnId);
    // The harness got the narrowest grant on offer, and the tool ran.
    assert.deepEqual(fakeOf(d).answers.map((a) => a.response), [{ requestKind: "approval", decision: "allow" }]);
    const items = (await readAll(c, threadId)).flatMap((p) => p.items);
    assert.ok(items.some((i) => i.kind === "toolCall" && (i as any).status === "completed"), "the command ran");
    const [req] = await requestsOf(c, threadId);
    assert.equal(req.state, "resolved");
    assert.equal(req.resolution.by, "yaacd");
    assert.deepEqual(req.resolution.automatic, { mode: "f-bypass", modeName: "Fake bypass" });
    assert.deepEqual(req.resolution.answer, { requestKind: "approval", decision: "allow" });
    assert.equal(req.reason, "The fake agent wants to run a command.", "the harness's reason stays on the item");
    assert.equal(req.command, "rm -rf build");
    // Journaled before the answer was handed over: it enters the transcript already submitted
    // by yaacd (never shown as waiting for the user), and the harness's confirmation resolves it.
    const rt = d.core.threadByNative(FAKE, (await d.core.requireThread(threadId)).record.native)!;
    const entries = rt.journal!.entries().map((e) => e.event as any);
    const raisedAt = entries.findIndex((e) => e.type === "itemStarted" && e.item.kind === "request");
    assert.equal(entries[raisedAt].item.state, "submitted");
    assert.equal(entries[raisedAt].item.resolution.by, "yaacd");
    const changes = entries.filter((e) => e.type === "requestChanged").map((e) => e.state);
    assert.deepEqual(changes, ["resolved"]);
    assert.ok(entries.findIndex((e) => e.type === "requestChanged") > raisedAt);
    assert.ok(!c.events(threadId).some((e) => e.event.type === "itemStarted" && (e.event as any).item.kind === "request" && (e.event as any).item.state === "pending"), "no window ever saw it pending");
    const onDisk = JSON.parse(fs.readFileSync(path.join(rt.dir, "requests.json"), "utf8"));
    assert.match(JSON.stringify(onDisk), /"by":"yaacd"/);
    // It never needed the user.
    assert.equal(d.busy().pendingRequests, 0);
    const sync: any = await c.request("thread/sync", {});
    assert.notEqual(sync.changed.find((s: any) => s.id === threadId).state, "needsAttention");
  } finally {
    await done();
  }
});

test("P342: a question in a never-ask mode is never answered automatically", async () => {
  const { d, c, done } = await setup();
  try {
    const { threadId, turnId } = await startThread(c, "/fake ask Which fix do you want? | Patch decoder | Rewrite parser", { mode: "f-bypass" });
    await c.request("thread/subscribe", { threadId, epoch: 1, afterSeq: 0 });
    await until(() => d.busy().pendingRequests === 1, "the question to be pending");
    await sleep(300);
    assert.equal(d.busy().pendingRequests, 1);
    assert.equal(fakeOf(d).answers.length, 0);
    const [req] = await requestsOf(c, threadId);
    assert.equal(req.requestKind, "question");
    assert.equal(req.state, "pending");
    await c.request("request/respond", { opId: opId(), threadId, requestId: req.requestId, response: { requestKind: "question", answers: { q1: { selected: ["Patch decoder"] } } } });
    await waitTurnDone(c, threadId, turnId);
    const [after] = await requestsOf(c, threadId);
    assert.equal(after.resolution.by, "client");
  } finally {
    await done();
  }
});

test("P342: an asking mode still asks, and a mode switch mid-thread changes the outcome both ways", async () => {
  const { d, c, done } = await setup();
  try {
    // The default mode asks; the card carries the reason.
    const { threadId, turnId } = await startThread(c, "/fake approve make deploy");
    await c.request("thread/subscribe", { threadId, epoch: 1, afterSeq: 0 });
    await until(() => d.busy().pendingRequests === 1, "the approval to be pending");
    await sleep(200);
    let reqs = await requestsOf(c, threadId);
    assert.equal(reqs[0].state, "pending");
    assert.equal(reqs[0].reason, "The fake agent wants to run a command.");
    assert.equal(fakeOf(d).answers.length, 0);
    await c.request("request/respond", { opId: opId(), threadId, requestId: reqs[0].requestId, response: { requestKind: "approval", decision: "allow" } });
    await waitTurnDone(c, threadId, turnId);

    // Into the never-ask mode: approved by yaacd.
    const t2: any = await c.request("turn/start", { opId: opId(), threadId, input: text("/fake approve make deploy"), mode: "f-bypass" });
    await waitTurnDone(c, threadId, t2.turnId);
    reqs = await requestsOf(c, threadId);
    assert.equal(reqs.length, 2);
    assert.equal(reqs.find((r) => r.turnId === t2.turnId).resolution.by, "yaacd");

    // Back to asking: the prompt reaches the user again.
    const t3: any = await c.request("turn/start", { opId: opId(), threadId, input: text("/fake approve make deploy"), mode: "f-ask" });
    await until(() => d.busy().pendingRequests === 1, "the third approval to be pending");
    reqs = await requestsOf(c, threadId);
    const third = reqs.find((r) => r.turnId === t3.turnId);
    assert.equal(third.state, "pending");
    await c.request("request/respond", { opId: opId(), threadId, requestId: third.requestId, response: { requestKind: "approval", decision: "deny" } });
    await waitTurnDone(c, threadId, t3.turnId);
    assert.equal(fakeOf(d).answers.length, 3);
  } finally {
    await done();
  }
});

test("P342 with Codex: full access approves a command itself; an asking mode leaves the next one to the user", async (t) => {
  const home = tmpHome("yaa-cx-");
  const fake = await FakeCodex.start(path.join(home, "codex.sock"));
  const thread = { id: "auto-thread", cwd: home, status: { type: "idle" } };
  let turnN = 0;
  fake.handlers.set("account/read", () => ({ account: { type: "apiKey" }, requiresOpenaiAuth: true }));
  fake.handlers.set("model/list", () => ({ data: [], nextCursor: null }));
  fake.handlers.set("thread/list", () => ({ data: [], nextCursor: null }));
  fake.handlers.set("thread/start", () => ({ thread }));
  fake.handlers.set("thread/read", () => ({ thread }));
  fake.handlers.set("turn/start", () => ({ turn: { id: `turn-${++turnN}`, status: "inProgress" } }));
  const daemon = await startDaemon(home, { factories: [codexProviderFactory], env: { YAAC_FAKE_PROVIDER: "0", YAAC_CODEX_PROVIDER: "0" } });
  let release!: () => void;
  const held = new Promise<void>(resolve => { release = resolve; });
  let finishing = false;
  const completed = daemon.mesh.turnCompleted.bind(daemon.mesh);
  const finish = t.mock.method(daemon.mesh, "turnCompleted", async (...args: Parameters<typeof completed>) => {
    if (args[1] === "turn-1") {
      finishing = true;
      await held;
    }
    return completed(...args);
  });
  try {
    const c = await client(daemon);
    const added = await c.request("providerInstance/add", { opId: opId(), kind: "codex", endpoint: { socket: fake.socket } });
    const { threadId } = await c.request("thread/start", { opId: opId(), instance: added.instance.id, cwd: os.tmpdir(), input: text("go"), mode: "codex:full-access" });
    await c.request("thread/subscribe", { threadId, epoch: 1, afterSeq: 0 });
    const approval = (id: number, turn: string, itemId: string) =>
      fake.push({ id, method: "item/commandExecution/requestApproval", params: { kind: "command", threadId: thread.id, turnId: turn, itemId, startedAtMs: 0, environmentId: null, command: "nohup sleep 30 &", reason: "starts a background process", availableDecisions: ["accept", "acceptForSession", "decline", "cancel"] } });
    approval(31, "turn-1", "exec-a");
    await until(() => fake.replies.has(31), "yaacd to answer Codex");
    assert.deepEqual(fake.replies.get(31), { decision: "accept" });
    fake.push({ method: "serverRequest/resolved", params: { threadId: thread.id, requestId: 31 } });
    await until(() => c.events(threadId).some((e) => e.event.type === "requestChanged" && (e.event as any).state === "resolved"), "resolved");
    const resolved = c.events(threadId).find((e) => (e.event as any).state === "resolved")!.event as any;
    assert.equal(resolved.resolution.by, "yaacd");
    assert.equal(resolved.resolution.automatic.mode, "codex:full-access");
    assert.equal(resolved.resolution.automatic.modeName, "Full access");
    const [req] = await requestsOf(c, threadId);
    assert.equal(req.reason, "starts a background process");
    fake.push({ method: "turn/completed", params: { threadId: thread.id, turn: { id: "turn-1", status: "completed", items: [], error: null } } });
    await until(() => c.events(threadId).some((e) => e.event.type === "turnCompleted"), "turn 1 done");
    await until(() => finishing, "completion bookkeeping after the durable ending");

    await c.request("turn/start", { opId: opId(), threadId, input: text("again"), mode: "codex:auto" });
    release();
    approval(32, "turn-2", "exec-b");
    await until(() => daemon.busy().pendingRequests === 1, "the second approval to be pending");
    await sleep(200);
    assert.equal(fake.replies.has(32), false, "an asking mode leaves it to the user");
    await c.close();
  } finally {
    release();
    finish.mock.restore();
    await daemon.stop("test");
    await fake.close();
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("P342: in a never-ask thread, an approval the user's own ask rule forced and a form still reach the user", async () => {
  const { d, c, done } = await setup();
  try {
    const { threadId, turnId } = await startThread(c, "/fake say ready", { mode: "f-bypass" });
    await c.request("thread/subscribe", { threadId, epoch: 1, afterSeq: 0 });
    await waitTurnDone(c, threadId, turnId);
    const native = (await d.core.requireThread(threadId)).record.native;
    const raise = (requestId: string, request: RaisedRequest, userRule?: string) => new Promise<void>((resolve, reject) =>
      fakeOf(d).events.emit({ type: "requestRaised", thread: native, turnId: "", requestId, request, blocking: true,
        mode: "f-bypass", userRule, persisted: error => error ? reject(error) : resolve() }));
    await Promise.all([
      raise("r-rule", { requestKind: "approval", approvalKind: "command", title: "Run `rm -rf d`", command: "rm -rf d", reason: null, decisions: [{ id: "allow", label: "Allow once", kind: "allow" }, { id: "deny", label: "Deny", kind: "deny" }] }, "Bash(rm:*) (projectSettings)"),
      raise("r-form", { requestKind: "form", message: "Sign in to the server", source: "mcp-x", schema: null }),
    ]);
    await until(() => d.busy().pendingRequests === 2, "both to be pending");
    await sleep(200);
    assert.equal(fakeOf(d).answers.length, 0);
    const reqs = await requestsOf(c, threadId);
    assert.deepEqual(reqs.map((r) => r.state).sort(), ["pending", "pending"]);
    assert.ok(reqs.every((r) => !r.resolution));
  } finally {
    await done();
  }
});

test("P356 applies an idle mode once, refuses an unconfirmed interruption and resumes with a YAAC notice", async () => {
  const { d, c, done } = await setup();
  try {
    const { threadId, turnId } = await startThread(c, "/fake sleep 3000", { mode: "f-ask" });
    const params = { opId: opId(), threadId, sourceTarget: "another", sourceInstance: "different", sourceTitle: "Coordinator",
      mode: MODES[1], allowInterrupt: false };
    await assert.rejects(c.request("thread/setMode", params), /interrupt/i);
    assert.equal((await d.core.requireThread(threadId)).activeTurn, turnId);
    const confirmed = { ...params, opId: opId(), allowInterrupt: true };
    await c.request("thread/setMode", confirmed);
    await c.request("thread/setMode", confirmed);
    const rt = await d.core.requireThread(threadId);
    assert.equal(rt.record.selectedMode, "f-bypass");
    const events = rt.journal!.entries().map(e => e.event);
    assert.equal(events.filter(e => e.type === "turnStarted" && e.origin === "yaac").length, 1);
    assert.ok(events.some(e => e.type === "itemCompleted" && e.item.kind === "notice" && e.item.text.includes("from Coordinator by you")));
    assert.ok(events.some(e => e.type === "itemCompleted" && e.item.kind === "notice" && e.item.text.includes("[YAAC notice]")));
    await until(() => !rt.activeTurn, "the resumed turn to finish");
    await c.request("thread/setMode", { ...params, opId: opId(), mode: MODES[0] });
    assert.equal(rt.activeTurn, null);
    assert.equal(rt.record.selectedMode, "f-ask");
  } finally {
    await done();
  }
});

test("P356 resolves an eligible existing approval when the user selects never-ask", async () => {
  const { d, c, done } = await setup();
  try {
    const { threadId } = await startThread(c, "/fake approve echo ok", { mode: "f-ask" });
    await until(() => d.busy().pendingRequests === 1, "approval");
    await c.request("thread/setMode", { threadId, opId: opId(), sourceTarget: "local", sourceInstance: FAKE,
      sourceTitle: "Coordinator", mode: MODES[1], allowInterrupt: true });
    const [request] = await requestsOf(c, threadId);
    assert.equal(request.resolution.by, "yaacd");
    assert.equal(request.resolution.automatic.mode, "f-bypass");
  } finally {
    await done();
  }
});

test("P356 changes a live worker in place and rejects a cross-instance mode above the ceiling", async () => {
  const { d, c, done } = await setup();
  try {
    const { threadId, turnId } = await startThread(c, "/fake ask Continue?", { mode: "f-ask" });
    await until(() => d.busy().pendingRequests === 1, "the live worker's question");
    const fake = fakeOf(d);
    const effective = fake.effective.bind(fake);
    fake.effective = async thread => {
      const settings = await effective(thread);
      return { ...settings, capabilities: [...(settings.capabilities ?? []), "modeChangeLive"] };
    };
    const descriptor = d.core.registry.require(FAKE).descriptor;
    descriptor.capabilities = [...(descriptor.capabilities ?? []), "modeChangeLive"];
    const changes: string[] = [];
    Object.assign(fake, { setModeLive: async (_thread: string, mode: string) => { changes.push(mode); } });
    const change = (mode: object) => c.request("thread/setMode", {
      opId: opId(), threadId, sourceTarget: "remote", sourceInstance: "other", sourceTitle: "Parent", mode,
    });
    await change(MODES[1]!);
    await change(MODES[0]!);
    await assert.rejects(change({ id: "read", displayName: "Read only", autonomy: "readOnly" }), /equivalent/i);
    assert.deepEqual(changes, ["f-bypass", "f-ask"]);
    assert.equal((await d.core.requireThread(threadId)).activeTurn, turnId);
    assert.equal(d.busy().pendingRequests, 1);
  } finally {
    await done();
  }
});
