// The Codex provider under the real session layer: a hirdd with the Codex factory, an
// instance pointed at a fake app-server replaying the recorded turn, and a protocol client.

import { execFile } from "node:child_process";
import { test } from "node:test";
import { promisify } from "node:util";
import type { Item, ThreadStartResult, ThreadSyncResult } from "../src/protocol/generated/types.js";
import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as path from "node:path";
import { codexProviderFactory } from "../src/providers/codex/index.js";
import { client, opId, readAll, startDaemon, text, tmpHome, until } from "./helpers.js";
import { FakeCodex, fixture, type Msg, type Step } from "./fixtures/codex/fake-codex.js";

test("a journaled question with missing native metadata remains readable after an offline restart", { skip: process.platform === "win32" }, async (t) => {
  const home = tmpHome("hird-index-question-");
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const env = { HIRD_FAKE_PROVIDER: "0", HIRD_CODEX_PROVIDER: "0", HIRD_CLAUDE_PROVIDER: "0" };
  const child = `
    import fs from "node:fs";
    import path from "node:path";
    import { codexProviderFactory } from ${JSON.stringify(new URL("../src/providers/codex/index.js", import.meta.url).href)};
    import { FakeCodex, fixture, rpcError } from ${JSON.stringify(new URL("./fixtures/codex/fake-codex.js", import.meta.url).href)};
    import { client, opId, readAll, startDaemon, until } from ${JSON.stringify(new URL("./helpers.js", import.meta.url).href)};
    const home = process.argv[1];
    const fake = await FakeCodex.start(path.join(home, "codex.sock"), {
      userAgent: "test", codexHome: path.join(home, "codex-fixture"), platformFamily: "unix", platformOs: "linux"
    });
    fake.handlers.set("account/read", () => ({ account: { type: "apiKey" }, requiresOpenaiAuth: true }));
    fake.handlers.set("model/list", () => ({ data: [], nextCursor: null }));
    fake.handlers.set("thread/list", () => ({ data: [], nextCursor: null }));
    fake.handlers.set("thread/read", () => rpcError(-32600, "rollout not yet materialized"));
    const daemon = await startDaemon(home, { env: ${JSON.stringify(env)}, factories: [codexProviderFactory] });
    const c = await client(daemon);
    await c.request("providerInstance/add", { opId: opId(), kind: "codex", endpoint: { socket: fake.socket } });
    const { request } = fixture("user-input.json");
    fake.push(request);
    const { id } = await until(async () => (await c.request("thread/sync", {})).changed.find(row =>
      row.nativeId === request.params.threadId && row.state === "needsAttention"), "the pending question");
    const pending = (await readAll(c, id)).flatMap(page => page.items).find(item => item.kind === "request");
    if (!pending || pending.state !== "pending") throw new Error("the pending request is not readable");
    fs.writeFileSync(path.join(home, "offline-question.json"), JSON.stringify({ id, requestId: pending.requestId }));
    process.kill(process.pid, "SIGKILL");`;
  await assert.rejects(promisify(execFile)(process.execPath, ["--input-type=module", "-e", child, home], { timeout: 15_000 }), { signal: "SIGKILL" });
  const { id, requestId } = JSON.parse(fs.readFileSync(path.join(home, "offline-question.json"), "utf8"));
  const daemon = await startDaemon(home, { env, factories: [] });
  const host = await client(daemon);
  try {
    const listing = await host.request<ThreadSyncResult>("thread/sync", {});
    const row = listing.changed?.find(summary => summary.id === id);
    assert.equal(listing.full, true);
    assert.equal(row?.state, "needsAttention");
    assert.ok(row.unavailable);
    assert.equal(daemon.core.thread(id)?.record.metadataPending, true);
    const pending = (await readAll(host, id)).flatMap(page => page.items).find(item => item.kind === "request" && item.requestId === requestId);
    assert.ok(pending?.kind === "request" && pending.state === "pending");
  } finally {
    await host.close();
    await daemon.stop("test");
  }
});

test("Codex Stop hook repetitions survive a turn with no attached client and an offline restart", async (t) => {
  const home = tmpHome("hird-hook-journal-");
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const { cases } = fixture<{ cases: Array<{ name: string; status: string; stream: Msg[] }> }>("hooks-0.174.0.json");
  const { stream } = cases.find(({ name, status }) => name === "Stop hook blocked" && status === "completed")!;
  const native = stream[0]!.params.threadId;
  const turn = stream.find((row) => row.method === "turn/started")!.params.turn;
  const thread = { id: native, cwd: home, source: "vscode", status: { type: "idle" } };
  const fake = await FakeCodex.start(path.join(home, "codex.sock"));
  fake.handlers.set("account/read", () => ({ account: { type: "apiKey" } }));
  fake.handlers.set("model/list", () => ({ data: [], nextCursor: null }));
  fake.handlers.set("thread/list", () => ({ data: [], nextCursor: null }));
  fake.handlers.set("thread/read", () => ({ thread }));
  fake.handlers.set("thread/items/list", () => ({ data: [], nextCursor: null }));
  fake.handlers.set("thread/start", () => ({ thread }));
  fake.handlers.set("turn/start", () => ({ turn }));
  const env = { HIRD_FAKE_PROVIDER: "0", HIRD_CODEX_PROVIDER: "0", HIRD_CLAUDE_PROVIDER: "0" };
  const daemon = await startDaemon(home, { factories: [codexProviderFactory], env });
  let threadId: string;
  try {
    const c = await client(daemon);
    try {
      const { instance } = await c.request("providerInstance/add", { opId: opId(), kind: "codex", endpoint: { socket: fake.socket } });
      const started = await c.request<ThreadStartResult>("thread/start", { opId: opId(), instance: instance.id, cwd: home, input: text("Hook probe") });
      threadId = started.threadId;
    } finally {
      await c.close();
    }
    const rt = daemon.core.thread(threadId)!;
    assert.equal(rt.activeTurn, turn.id);
    for (const message of stream) fake.push(message);
    await until(() => !rt.activeTurn && rt.lastStatus === "completed", "completion committed without a client");
  } finally {
    await daemon.stop("test");
    await fake.close();
  }

  const offline = await startDaemon(home, { factories: [], env });
  const host = await client(offline);
  try {
    const items = (await readAll(host, threadId)).flatMap((page) => page.items);
    const notices = items.filter((item) => item.kind === "notice");
    assert.equal(notices.length, 1);
    assert.equal(notices[0]!.text, "Stop hook blocked · ×2");
    assert.match(notices[0]!.body ?? "", /missing\.py/);
    assert.deepEqual(notices[0]!.details, { hookEvent: "Stop", hookCount: 2 });
  } finally {
    await host.close();
    await offline.stop("test");
  }
});

for (const scenario of ["steer after history recovery", "steer while history is pending", "Stop grouping after restart"] as const) {
  test(`Codex hooks: ${scenario}`, async (t) => {
    const home = tmpHome("hird-hook-reconnect-");
    t.after(() => fs.rmSync(home, { recursive: true, force: true }));
    const fake = await FakeCodex.start(path.join(home, "codex.sock"));
    t.after(() => fake.close());
    const { cases } = fixture<{ cases: Array<{ name: string; status: string; stream: Msg[] }> }>("hooks-0.174.0.json");
    const stop = scenario === "Stop grouping after restart";
    const held = scenario === "steer while history is pending";
    let releaseHistory!: () => void;
    const historyGate = new Promise<void>((resolve) => { releaseHistory = resolve; });
    let historyWaiting = false;
    const { stream } = cases.find(({ name, status }) => status === "completed" &&
      name === (stop ? "Stop hook blocked" : "UserPromptSubmit hook blocked the prompt"))!;
    const end = stream.find(({ method }) => method === "turn/completed")!;
    const native = end.params.threadId;
    const turn = stream.find(({ method }) => method === "turn/started")!.params.turn;
    const blocks = stream.filter(({ method, params }) => method === "hook/completed" && params.run.status === "blocked");
    const completed = stream.filter(({ method }) => method === "item/completed").map(({ params }) => params.item);
    const user = completed.find((item) => item.type === "userMessage");
    const echoes = completed.filter((item) => item.type === "hookPrompt");
    let active = false;
    let recoveryMarker = "first-history";
    let nativeItems = [user, ...(stop ? echoes.slice(0, 1) : [])];
    const nativeThread = () => ({ id: native, cwd: home, source: "vscode", status: { type: active ? "active" : "idle" } });
    fake.handlers.set("account/read", () => ({ account: { type: "apiKey" } }));
    fake.handlers.set("model/list", () => ({ data: [], nextCursor: null }));
    fake.handlers.set("thread/list", () => ({ data: [], nextCursor: null }));
    fake.handlers.set("thread/read", () => ({ thread: nativeThread() }));
    fake.handlers.set("thread/start", () => ({ thread: nativeThread() }));
    fake.handlers.set("thread/resume", () => ({ thread: nativeThread() }));
    fake.handlers.set("thread/items/list", () => ({ data: [], nextCursor: null }));
    fake.handlers.set("thread/turns/list", async () => {
      if (held) {
        historyWaiting = true;
        await historyGate;
      }
      return { data: [{ ...turn, status: active ? "inProgress" : "completed",
        items: [...nativeItems, { id: recoveryMarker, type: "agentMessage", text: "From native history" }],
      }], nextCursor: null };
    });
    fake.handlers.set("turn/start", () => {
      active = true;
      return { turn };
    });
    const options = { factories: [codexProviderFactory], env: { HIRD_FAKE_PROVIDER: "0", HIRD_CODEX_PROVIDER: "0", HIRD_CLAUDE_PROVIDER: "0" } };
    let daemon = await startDaemon(home, options);
    let host = await client(daemon);
    try {
      const { instance } = await host.request("providerInstance/add", { opId: opId(), kind: "codex", endpoint: { socket: fake.socket } });
      const { threadId } = await host.request<ThreadStartResult>("thread/start", { opId: opId(), instance: instance.id, cwd: home, input: text("Hook probe") });
      const journalItem = (id: string): Item | null | undefined => {
        const journal = daemon.core.thread(threadId)?.journal;
        return journal?.itemStateAt(id, journal.headSeq);
      };
      const notices = async () => (await readAll(host, threadId)).flatMap(({ items }) => items)
        .filter((item): item is Extract<Item, { kind: "notice" }> =>
          item.kind === "notice" && (item.id.startsWith("notice:hook") || item.text === "A hook added a prompt."));
      if (stop) {
        fake.push(blocks[0]!);
        await until(async () => (await notices()).some((item) => item.text === "Stop hook blocked"), "first committed block");
        await host.close();
        await daemon.stop("restart during native Stop loop");
        daemon = await startDaemon(home, options);
        host = await client(daemon);
        await until(() => fake.requests("thread/resume").length > 0, "resume the native turn after restart");
        assert.equal(daemon.core.thread(threadId)?.activeTurn, turn.id);
      }
      const connections = fake.connections;
      fake.dropConnections();
      if (held) {
        await until(() => fake.connections > connections && historyWaiting, "native history request in flight");
        fake.push(blocks[0]!);
        await until(async () => (await notices()).length > 0, "the blocked steer journaled during recovery");
        active = false;
        fake.push(end);
        // The terminal path may reconnect again while preserving the native ending.
        // Let a subsequent history request respond only after the provisional end.
        await until(() => fake.connections > connections + 1, "terminal retained behind history");
        releaseHistory();
        await until(() => journalItem(recoveryMarker), "admitted prompt recovered after the terminal frame");
        await until(() => !daemon.core.thread(threadId)?.activeTurn, "terminal state");
        assert.equal(daemon.core.thread(threadId)?.lastStatus, "completed");
        return;
      }
      await until(() => fake.connections > connections && journalItem(recoveryMarker), "active native history recovered");
      if (stop) {
        assert.deepEqual((await notices()).map((item) => item.text), ["Stop hook blocked"]);
        fake.push(blocks[1]!);
        await until(async () => (await notices()).some((item) => item.text === "Stop hook blocked · ×2"), "counter retained after restart");
        recoveryMarker = "second-history";
        nativeItems = [user, ...echoes];
      } else {
        // An external steer is only observable in its hook frame. The admitted user
        // message was recovered from native history, never seen by the live listener.
        fake.push(blocks[0]!);
        const [warning] = await until(async () => {
          const items = await notices();
          return items.length ? items : undefined;
        }, "the blocked steer");
        assert.equal(warning?.noticeKind, "warning");
      }
      active = false;
      fake.push(end);
      await until(() => daemon.core.thread(threadId)?.lastStatus === "completed", "native terminal state");
      if (stop) assert.deepEqual((await notices()).map((item) => item.text), ["Stop hook blocked · ×2"]);
    } finally {
      releaseHistory();
      await host.close();
      await daemon.stop("test");
    }
  });
}

test("command approval is delivered immediately and updated from an ephemeral Codex turn", async () => {
  const home = tmpHome("hird-approval-explanation-");
  const fake = await FakeCodex.start(path.join(home, "codex.sock"));
  const model = "fixture-explanation-model";
  const command = "printf 'hello\\n'";
  const threadId = "normal-thread";
  const explanationId = "ephemeral-explanation";
  fake.handlers.set("account/read", () => ({ account: { type: "apiKey" } }));
  fake.handlers.set("model/list", () => ({ data: [{ id: model, model, displayName: "Explanation fixture" }], nextCursor: null }));
  fake.handlers.set("thread/list", () => ({ data: [], nextCursor: null }));
  fake.handlers.set("thread/start", (params) => {
    const thread = { id: params.ephemeral ? explanationId : threadId, status: { type: "idle" }, cwd: home,
      ephemeral: params.ephemeral ?? false, threadSource: params.threadSource };
    fake.push({ method: "thread/started", params: { thread } });
    return { thread };
  });
  fake.handlers.set("turn/start", (params) => ({ turn: { id: `${params.threadId}-turn` } }));
  fake.handlers.set("thread/unsubscribe", () => ({ status: "unsubscribed" }));
  const daemon = await startDaemon(home, { factories: [codexProviderFactory], env: { HIRD_FAKE_PROVIDER: "0", HIRD_CODEX_PROVIDER: "0" } });
  try {
    const c = await client(daemon);
    const { instance } = await c.request("providerInstance/add", {
      opId: opId(), kind: "codex", endpoint: { socket: fake.socket },
    });
    const started = await c.request("thread/start", { opId: opId(), instance: instance.id, cwd: home, input: text("Say hello") });
    await c.request("thread/subscribe", { threadId: started.threadId, epoch: 1, afterSeq: 0 });
    fake.push({ id: 123, method: "item/commandExecution/requestApproval", params: {
      threadId, turnId: started.turnId, itemId: "command", command, cwd: home,
    } });
    const first = await c.waitEvent((entry) => entry.event.type === "itemStarted" &&
      entry.event.item.kind === "request", "approval before explanation");
    const item = (first.event as any).item;
    assert.equal(item.title, "Run a command");
    assert.equal(item.commandExplanation, undefined);
    const explaining = c.request("approval/explain", { tool: "shell", input: command, models: { main: { instance: instance.id, model } } });
    const start = await until(() => fake.requests("turn/start").find((entry) => entry.params.threadId === explanationId),
      "ephemeral turn start");
    assert.equal(JSON.parse(start.params.input[0].text).input, command);
    const explainStart = fake.requests("thread/start").find((entry) => entry.params.ephemeral)!;
    assert.equal(explainStart.params.model, model);
    assert.equal(explainStart.params.sandbox, "read-only");
    fake.push({ method: "item/completed", params: { threadId: explanationId,
      item: { id: "text", type: "agentMessage", text: "Prints hello followed by a newline." },
    } });
    fake.push({ method: "turn/completed", params: { threadId: explanationId,
      turn: { id: `${explanationId}-turn`, status: "completed" },
    } });
    assert.deepEqual(await explaining, { text: "Prints hello followed by a newline." });
    assert.equal(daemon.core.allThreads().length, 1, "the ephemeral turn never becomes a HIRD thread");
    assert.equal(fake.replies.has(123), false, "only the user answers the original request");
  } finally {
    await daemon.stop("test");
    await fake.close();
  }
});

test("the first user prompt titles only the visible chat through an ephemeral low-effort turn", async () => {
  const home = tmpHome("hird-title-");
  const fake = await FakeCodex.start(path.join(home, "codex.sock"));
  const titleModel = "catalog-terra-id";
  const mainThread = "visible-chat";
  const titleThread = "private-title";
  fake.handlers.set("account/read", () => ({ account: { type: "apiKey" } }));
  fake.handlers.set("model/list", () => ({ data: [{
    id: titleModel, model: titleModel, displayName: "GPT-6.1 Terra",
    supportedReasoningEfforts: [{ reasoningEffort: "low" }],
  }], nextCursor: null }));
  fake.handlers.set("thread/list", () => ({ data: [], nextCursor: null }));
  fake.handlers.set("thread/start", (params) => {
    const thread = { id: params.ephemeral ? titleThread : mainThread, status: { type: "idle" },
      cwd: params.cwd, ephemeral: params.ephemeral ?? false, threadSource: params.threadSource };
    fake.push({ method: "thread/started", params: { thread } });
    return { thread };
  });
  fake.handlers.set("turn/start", (params) => ({ turn: { id: `${params.threadId}-turn` } }));
  fake.handlers.set("thread/unsubscribe", () => ({ status: "unsubscribed" }));
  const daemon = await startDaemon(home, { factories: [codexProviderFactory], env: { HIRD_CODEX_PROVIDER: "0" } });
  try {
    const c = await client(daemon);
    const { instance } = await c.request("providerInstance/add", { opId: opId(), kind: "codex", endpoint: { socket: fake.socket } });
    const prompt = "Preciso corrigir a detecção de pastas.";
    const { threadId } = await c.request("thread/start", { opId: opId(), instance: instance.id, cwd: home, input: text(prompt) });
    const rt = daemon.core.thread(threadId)!;
    assert.equal(daemon.core.summaryOf(rt).title, prompt);
    const start = await until(() => fake.requests("turn/start").find((request) => request.params.threadId === titleThread), "title turn");
    assert.deepEqual(JSON.parse(start.params.input[0].text), { prompt });
    assert.equal(start.params.effort, "low");
    const helper = fake.requests("thread/start").find((request) => request.params.ephemeral)!;
    assert.equal(helper.params.model, titleModel);
    assert.deepEqual(helper.params.environments, []);
    const title = "Corrigir detecção de pastas";
    fake.push({ method: "item/completed", params: { threadId: titleThread,
      item: { id: "title", type: "agentMessage", text: title },
    } });
    fake.push({ method: "turn/completed", params: { threadId: titleThread,
      turn: { id: `${titleThread}-turn`, status: "completed" },
    } });
    await until(() => c.notifications.some((n) => n.method === "thread/updated" &&
      n.params.thread.id === threadId && n.params.thread.title === title), "sidebar title update");
    assert.equal(rt.record.generatedTitle, title);
    assert.equal(daemon.core.allThreads().length, 1);
  } finally {
    await daemon.stop("test");
    await fake.close();
  }
});

test("codex + session layer: a recorded turn with an approval, journaled and answered over the protocol", async () => {
  const home = tmpHome("hird-cxs-");
  const fake = await FakeCodex.start(path.join(home, "codex.sock"));
  fake.handlers.set("collaborationMode/list", () => ({ data: [] }));
  fake.handlers.set("account/read", () => ({ account: { type: "apiKey" }, requiresOpenaiAuth: true }));
  fake.handlers.set("model/list", () => ({ data: [], nextCursor: null }));
  fake.handlers.set("thread/list", () => ({ data: [], nextCursor: null }));
  fake.handlers.set("thread/read", (p) => ({ thread: { id: p.threadId, status: { type: "idle" }, cwd: home } }));
  // No implicit instance: this test must never reach the real Codex.
  const daemon = await startDaemon(home, { factories: [codexProviderFactory], env: { HIRD_FAKE_PROVIDER: "0", HIRD_CODEX_PROVIDER: "0" } });
  try {
    const c = await client(daemon);
    const steps = fixture<{ steps: Step[] }>("turn-approval.json").steps;
    // The probe's own initialize is answered by the default handler; the script's first
    // `initialize` step is dropped — the connection is already up when the turn starts.
    const script = fake.run(steps.filter((s) => !("expect" in s && s.expect === "initialize") && !("expectNotify" in s)));
    const addedRes: any = await c.request("providerInstance/add", { opId: opId(), kind: "codex", endpoint: { socket: fake.socket } });
    const added = addedRes.instance;
    const list: any = await c.request("provider/list", {});
    const desc = list.providers.find((p: any) => p.instance === added.id);
    assert.equal(desc.status, "ready");
    assert.equal(desc.backend, "daemon");

    const work = fs.mkdtempSync(path.join(home, "w-"));
    const started: any = await c.request("thread/start", { opId: opId(), instance: added.id, cwd: work, input: text("Run the shell command `echo hird-fixture` and then reply with just the word done.") });
    assert.equal(started.turnId, "01a1fa3e-0086-76e0-b64c-b654bc53bcb8");
    await c.request("thread/subscribe", { threadId: started.threadId, epoch: 1, afterSeq: 0 });
    const req = await c.waitEvent((e) => e.event.type === "itemStarted" && (e.event as any).item.kind === "request", "the approval");
    const item = (req.event as any).item;
    assert.equal(item.requestKind, "approval");
    assert.deepEqual(item.decisions.map((d: any) => d.id), ["accept", "acceptWithExecpolicyAmendment", "cancel"]);
    await c.request("request/respond", { opId: opId(), threadId: started.threadId, requestId: item.requestId, response: { requestKind: "approval", decision: "accept" } });
    await script;
    await c.waitEvent((e) => e.threadId === started.threadId && e.event.type === "turnCompleted", "the turn to complete");
    const states = c.events(started.threadId).filter((e) => e.event.type === "requestChanged").map((e) => (e.event as any).state);
    await until(() => c.events(started.threadId).some((e) => e.event.type === "requestChanged" && (e.event as any).state === "resolved"), "the approval to resolve");
    assert.ok(states.includes("submitted") || states.includes("resolved"));
    assert.deepEqual(fake.replies.get(0), { decision: "accept" });

    // thread/read pages are newest first (docs/03-protocol.md); put them in conversation order.
    const items = (await readAll(c, started.threadId)).flatMap((p) => p.items).reverse();
    const kinds = items.map((i) => i.kind);
    // hirdd's own record of the user's message, once; the joined input from another client; the rest from Codex.
    assert.equal(items.filter((i) => i.kind === "userMessage").length, 2);
    for (const k of ["reasoning", "agentMessage", "toolCall", "request"]) assert.ok(kinds.includes(k as any), `has ${k}`);
    const cmd = items.find((i) => i.kind === "toolCall") as any;
    assert.equal(cmd.status, "completed");
    assert.equal(cmd.exitCode, 0);
    const agent = items.filter((i) => i.kind === "agentMessage").map((i: any) => i.text);
    assert.deepEqual(agent, ["Running the command.", "done"]);
    await c.close();
  } finally {
    await daemon.stop("test");
    await fake.close();
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("Codex tool images are journaled as references and read from the daemon's configured upload store", async () => {
  const home = tmpHome("hird-cxi-");
  const imagePath = path.join(home, "pixel.png");
  const data = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+XBBkAAAAASUVORK5CYII=";
  const image = Buffer.from(data, "base64");
  fs.writeFileSync(imagePath, image);
  const fake = await FakeCodex.start(path.join(home, "codex.sock"));
  const thread = { id: "image-thread", cwd: home, status: { type: "idle" } };
  const turn = { id: "image-turn", status: "inProgress" };
  fake.handlers.set("account/read", () => ({ account: { type: "apiKey" }, requiresOpenaiAuth: true }));
  fake.handlers.set("model/list", () => ({ data: [], nextCursor: null }));
  fake.handlers.set("thread/list", () => ({ data: [], nextCursor: null }));
  fake.handlers.set("thread/start", () => ({ thread }));
  fake.handlers.set("thread/read", () => ({ thread }));
  fake.handlers.set("turn/start", () => ({ turn }));
  const daemon = await startDaemon(home);
  try {
    const c = await client(daemon);
    const added = await c.request("providerInstance/add", { opId: opId(), kind: "codex", endpoint: { socket: fake.socket } });
    const { threadId } = await c.request("thread/start", { opId: opId(), instance: added.instance.id, cwd: home, input: text("Inspect images") });
    await c.request("thread/subscribe", { threadId, epoch: 1, afterSeq: 0 });
    const url = `data:image/png;base64,${data}`;
    const generatedFromPath = { type: "imageGeneration", id: "generated-path", status: "completed", savedPath: imagePath, fileId: "file-fixture" };
    const generatedInline = { type: "imageGeneration", id: "generated-inline", status: "completed", result: data };
    const items = [
      { type: "imageView", id: "view", path: imagePath },
      { type: "mcpToolCall", id: "mcp", server: "fixture", tool: "photo", status: "completed", result: { content: [
        { type: "text", text: "Two views" },
        { type: "image", mimeType: "image/png", data },
        { type: "resource", resource: { uri: "fixture://pixel", mimeType: "image/png", blob: data } },
        { type: "image", mimeType: "image/png", data: Buffer.from("plain text").toString("base64") },
      ] } },
      { type: "dynamicToolCall", id: "dynamic", tool: "photo", status: "completed", contentItems: [
        { type: "inputText", text: "Screenshot" },
        { type: "inputImage", imageUrl: url },
        { type: "inputImage", imageUrl: "https://example.invalid/image.png" },
      ] },
      { type: "functionCallOutput", id: "function", namespace: "fixture", name: "photo", output: [
        { type: "input_text", text: "Output" },
        { type: "input_image", image_url: url },
      ] },
      generatedFromPath,
      generatedInline,
    ];
    const emit = (method: string, item: (typeof items)[number]) => fake.push({ method, params: { threadId: thread.id, turnId: turn.id, item } });
    emit("item/started", items[0]!);
    for (const item of items) {
      if (item.id === generatedInline.id) emit("item/started", { ...generatedInline, status: "generating" });
      emit("item/completed", item);
    }
    const completion = await c.waitEvent((ev) => ev.event.type === "itemCompleted" && ev.event.item.id === generatedInline.id, "all image results to arrive");
    assert.ok(completion.event.type === "itemCompleted" && completion.event.item.kind === "toolCall");
    assert.equal(completion.event.item.tool, "image");
    assert.equal(completion.event.item.images?.[0]?.name, "Generated image");
    assert.ok(!JSON.stringify(completion).includes(data));
    const viewStart = c.events(threadId).find((e) => e.event.type === "itemStarted" && e.event.item.id === "view")?.event;
    assert.ok(viewStart?.type === "itemStarted" && viewStart.item.kind === "toolCall");
    assert.equal(viewStart.item.tool, "image");
    assert.equal(viewStart.item.images, undefined);
    const genStart = c.events(threadId).find((e) => e.event.type === "itemStarted" && e.event.item.id === generatedInline.id)?.event;
    assert.ok(genStart?.type === "itemStarted" && genStart.item.kind === "toolCall");
    assert.equal(genStart.item.tool, "image");
    assert.equal(genStart.item.status, "inProgress");
    assert.equal(genStart.item.images, undefined);
    assert.ok(!JSON.stringify(genStart).includes(data));

    const rt = daemon.core.thread(threadId)!;
    const bigImage = Buffer.concat([image, Buffer.alloc(1_520_000)]);
    const bigResult = bigImage.toString("base64");
    const legacy = rt.journal!.append({ type: "itemCompleted", item: { id: "legacy", turnId: turn.id,
      kind: "toolCall", tool: "other", title: "imageGeneration", status: "completed", input: { ...generatedInline, result: bigResult } } });
    const replay = daemon.core.renderEvent(legacy, "image-test");
    assert.ok(replay.type === "itemCompleted" && replay.item.kind === "toolCall");
    assert.equal(replay.item.tool, "image");
    assert.equal(replay.item.title, "Generated image");
    assert.equal(replay.item.images?.length, 1);
    const bigUpload = replay.item.images![0]!.uploadId;
    await c.request("thread/subscribe", { threadId, epoch: 1, afterSeq: legacy.seq - 1 });
    const replayed = await c.waitEvent((ev) => ev.event.type === "itemCompleted" && ev.event.item.id === "legacy", "legacy image to replay");
    assert.ok(JSON.stringify(replayed).length < 1024);
    assert.deepEqual(await c.request("ping"), {});
    rt.projection = null;

    fs.unlinkSync(imagePath);
    const page = await c.request("thread/read", { threadId });
    const tools = page.items.filter((item: { kind: string }) => item.kind === "toolCall").reverse();
    assert.deepEqual(tools.map((item: { id: string }) => item.id), [...items.map((item) => item.id), "legacy"]);
    assert.deepEqual(tools.map((item: { images: unknown[] }) => item.images.length), [1, 2, 1, 1, 1, 1, 1]);
    assert.equal(tools[0].images[0].name, "pixel.png");
    assert.equal(tools[1].output, "Two views\n[image]\n[image]\n[image]");
    assert.equal(tools[2].output, "Screenshot\n[image]\n[image]");
    assert.ok(!JSON.stringify(page).includes(data));
    assert.ok(!JSON.stringify(page).includes(bigResult));
    const { uploadId } = tools[0].images[0];
    assert.ok(tools.slice(0, -1).every((item: { images: Array<{ uploadId: string }> }) => item.images.every((image) => image.uploadId === uploadId)));
    assert.deepEqual(page.uploads, [{ uploadId: bigUpload, present: true }, { uploadId, present: true }]);
    const head = await c.request("upload/read", { uploadId, maxBytes: 12 });
    const tail = await c.request("upload/read", { uploadId, offset: 12, maxBytes: 1024 });
    assert.equal(head.mediaType, "image/png");
    assert.equal(head.more, true);
    assert.equal(tail.more, false);
    assert.deepEqual(Buffer.concat([Buffer.from(head.dataBase64, "base64"), Buffer.from(tail.dataBase64, "base64")]), image);
    let offset = 0;
    const chunks: Buffer[] = [];
    while (offset < bigImage.length) {
      const part = await c.request("upload/read", { uploadId: bigUpload, offset, maxBytes: 512 * 1024 });
      const bytes = Buffer.from(part.dataBase64, "base64");
      assert.ok(bytes.length > 0);
      offset += bytes.length;
      chunks.push(bytes);
    }
    assert.ok(chunks.length > 1);
    assert.deepEqual(Buffer.concat(chunks), bigImage);
    await c.close();
  } finally {
    await daemon.stop("test");
    await fake.close();
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("codex + session layer: threads archived in Codex are listed and marked archived; archive and unarchive go to Codex and nothing leaves the index (P131)", async () => {
  const home = tmpHome("hird-cxa-");
  const fake = await FakeCodex.start(path.join(home, "codex.sock"));
  const now = Math.floor(Date.now() / 1000);
  // Codex's own store: one active conversation, one archived in Codex before HIRD saw it.
  const store = new Map<string, { thread: any; archived: boolean }>([
    ["cx-active", { thread: { id: "cx-active", name: "Active", preview: "a", cwd: home, createdAt: now - 60, updatedAt: now - 60, source: "vscode", status: { type: "notLoaded" } }, archived: false }],
    ["cx-archived", { thread: { id: "cx-archived", name: "Archived", preview: "b", cwd: home, createdAt: now - 120, updatedAt: now - 120, source: "cli", status: { type: "notLoaded" } }, archived: true }],
  ]);
  fake.handlers.set("account/read", () => ({ account: { type: "apiKey" }, requiresOpenaiAuth: true }));
  fake.handlers.set("model/list", () => ({ data: [], nextCursor: null }));
  fake.handlers.set("thread/list", (p) => ({
    // Both fixtures are independent roots. Honor the native scope filters used to verify that.
    data: [...store.values()].filter((entry) =>
      entry.archived === (p.archived === true)
      && !p.ancestorThreadId
      && !p.attachedToThreadId
      && (!p.includedThreadIds || p.includedThreadIds.includes(entry.thread.id))
    ).map((entry) => entry.thread),
    nextCursor: null,
  }));
  fake.handlers.set("thread/loaded/list", () => ({ data: [], nextCursor: null }));
  fake.handlers.set("thread/read", (p) => ({ thread: store.get(p.threadId)!.thread }));
  fake.handlers.set("thread/archive", (p) => {
    store.get(p.threadId)!.archived = true;
    return {};
  });
  fake.handlers.set("thread/unarchive", (p) => {
    store.get(p.threadId)!.archived = false;
    return { thread: store.get(p.threadId)!.thread };
  });
  const daemon = await startDaemon(home, { factories: [codexProviderFactory], env: { HIRD_FAKE_PROVIDER: "0", HIRD_CODEX_PROVIDER: "0" } });
  try {
    const c = await client(daemon);
    const added: any = await c.request("providerInstance/add", { opId: opId(), kind: "codex", endpoint: { socket: fake.socket } });
    const instance = added.instance.id;
    const rows = async (): Promise<any[]> => {
      await c.request("provider/refresh", { instance });
      const out: any[] = [];
      let token = "";
      for (;;) {
        const r: any = await c.request("thread/sync", { token });
        out.push(...r.changed);
        token = r.token;
        if (!r.more) return out.filter((t) => t.instance === instance);
      }
    };
    const row = (all: any[], n: string) => all.find((t) => t.nativeId === n);

    let all = await rows();
    assert.equal(row(all, "cx-active")?.archived, false);
    assert.equal(row(all, "cx-archived")?.archived, true, "archived in Codex: listed, in HIRD's Archived section");
    assert.ok(fake.requests("thread/list").some((q) => q.params.archived === true), "the archived listing is asked for");

    // Archive from HIRD: Codex's own archive; a rescan keeps it, archived.
    await c.request("thread/archive", { opId: opId(), threadId: row(all, "cx-active").id });
    assert.equal(fake.requests("thread/archive").length, 1);
    all = await rows();
    assert.equal(row(all, "cx-active")?.archived, true);

    // Unarchive from HIRD: Codex's own unarchive, for both.
    for (const n of ["cx-active", "cx-archived"]) await c.request("thread/unarchive", { opId: opId(), threadId: row(all, n).id });
    assert.deepEqual(fake.requests("thread/unarchive").map((q) => q.params.threadId), ["cx-active", "cx-archived"]);
    all = await rows();
    assert.equal(row(all, "cx-active")?.archived, false);
    assert.equal(row(all, "cx-archived")?.archived, false);
    await c.close();
  } finally {
    await daemon.stop("test");
    await fake.close();
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("codex + session layer: early foreign events are journaled before a sub-agent is filed under its parent", async () => {
  const home = tmpHome("hird-cxm-");
  const fake = await FakeCodex.start(path.join(home, "codex.sock"));
  const cwd = fs.mkdtempSync(path.join(home, "project-"));
  const createdAt = Math.floor(Date.now() / 1000) - 120;
  const parent = { id: "parent", name: "Parent", cwd, source: "vscode", createdAt, updatedAt: createdAt, status: { type: "idle" } };
  const child = {
    id: "child", name: null, cwd, createdAt, updatedAt: createdAt + 1, status: { type: "active", activeFlags: [] },
    source: { subagent: { thread_spawn: { parent_thread_id: parent.id, agent_nickname: "Kepler", agent_role: "explorer" } } },
  };
  const ordinary = { ...parent, id: "ordinary", name: "External session" };
  const legacy = { ...child, id: "legacy" };
  const oldRow = { ...parent, id: legacy.id, cwd: home, name: null };
  const listing: Record<string, unknown>[] = [parent, oldRow];
  let releaseChild!: (value: { thread: typeof child }) => void;
  const readChild = new Promise<{ thread: typeof child }>((resolve) => { releaseChild = resolve; });
  fake.handlers.set("account/read", () => ({ account: { type: "apiKey" }, requiresOpenaiAuth: true }));
  fake.handlers.set("model/list", () => ({ data: [], nextCursor: null }));
  fake.handlers.set("thread/list", (p) => ({ data: p.archived ? [] : listing, nextCursor: null }));
  fake.handlers.set("thread/read", (p) => p.threadId === child.id ? readChild : { thread: p.threadId === ordinary.id ? ordinary : parent });
  fake.handlers.set("thread/items/list", () => ({ data: [], nextCursor: null }));
  const daemon = await startDaemon(home, { factories: [codexProviderFactory], env: { HIRD_FAKE_PROVIDER: "0", HIRD_CODEX_PROVIDER: "0" } });
  try {
    const c = await client(daemon);
    const { instance } = await c.request("providerInstance/add", { opId: opId(), kind: "codex", endpoint: { socket: fake.socket } });
    await c.request("provider/refresh", { instance: instance.id });
    const before = daemon.core.threadByNative(instance.id, legacy.id)!;
    delete before.record.metadataPending; // Restore the record shape the old unknown-event path wrote.
    await before.saveRecord();
    const sync = () => c.request("thread/sync", {});
    assert.equal((await sync()).changed.find((t: any) => t.nativeId === legacy.id).cwd, home);

    fake.push({ method: "thread/status/changed", params: { threadId: child.id, status: child.status } });
    fake.push({ method: "turn/started", params: { threadId: child.id, turn: { id: "foreign-turn", status: "inProgress" } } });
    fake.push({ method: "item/completed", params: { threadId: child.id, turnId: "foreign-turn", item: { type: "agentMessage", id: "early-answer", text: "Early answer" } } });
    fake.push({ id: 11, method: "item/commandExecution/requestApproval", params: { threadId: child.id, turnId: "foreign-turn", itemId: "command", availableDecisions: ["accept", "cancel"] } });
    const rt = await until(() => {
      const found = daemon.core.threadByNative(instance.id, child.id);
      return found?.pendingRequestCount() ? found : undefined;
    }, "the early approval to be recorded");
    assert.ok(fs.existsSync(path.join(rt.dir, "requests.json")));
    assert.ok(rt.journal?.entries().some((e) => e.event.type === "itemStarted" && e.event.item.kind === "request"));
    const provisional = (await sync()).changed.find((t: any) => t.nativeId === child.id);
    assert.equal(provisional?.id, rt.id);
    assert.equal(provisional.state, "needsAttention");
    assert.ok(provisional.unavailable);
    assert.equal(provisional.spawnedBy, undefined);
    assert.equal(fake.requests("thread/read").filter((q) => q.params.threadId === child.id).length, 1);
    assert.equal(fake.replies.has(11), false);

    releaseChild({ thread: child });
    const row = await until(async () => (await sync()).changed.find((t: any) => t.nativeId === child.id && t.subagent),
      "the child to be filed under its parent");
    assert.equal(row.id, rt.id);
    assert.equal(row.title, "Kepler");
    assert.equal(row.cwd, cwd);
    assert.equal(row.originKind, "programmatic");
    assert.equal(row.createdAt, new Date(createdAt * 1000).toISOString());
    assert.equal(row.control, "external");
    assert.equal(row.state, "needsAttention");
    assert.equal(row.subagent.agentType, "explorer");
    assert.ok(row.spawnedBy.endsWith((await sync()).changed.find((t: any) => t.nativeId === parent.id).id));
    assert.equal((await sync()).changed.find((t: any) => t.nativeId === parent.id).children, 1);
    const items = (await readAll(c, row.id)).flatMap((p) => p.items);
    assert.ok(items.some((i) => i.kind === "agentMessage" && i.text === "Early answer"));
    const request = items.find((i) => i.kind === "request");
    assert.ok(request && request.state === "pending");
    await c.request("request/respond", { opId: opId(), threadId: row.id, requestId: request.requestId, response: { requestKind: "approval", decision: "accept" } });
    await until(() => fake.replies.has(11), "the original server request to receive the answer");
    assert.deepEqual(fake.replies.get(11), { decision: "accept" });

    fake.push({ method: "thread/status/changed", params: { threadId: ordinary.id, status: ordinary.status } });
    const external = await until(async () => (await sync()).changed.find((t: any) => t.nativeId === ordinary.id), "the ordinary external thread to be indexed");
    assert.equal(external.title, ordinary.name);
    assert.equal(external.originKind, "interactive");
    assert.equal(external.control, "free");
    assert.equal(external.subagent, undefined);

    listing[1] = legacy;
    await c.request("provider/refresh", { instance: instance.id });
    const repaired = (await sync()).changed.find((t: any) => t.nativeId === legacy.id);
    assert.equal(repaired.id, before.id);
    assert.equal(repaired.cwd, cwd);
    assert.equal(repaired.originKind, "programmatic");
    assert.equal(repaired.subagent.agentId, legacy.id);
    assert.ok(repaired.spawnedBy);
    assert.equal(fake.connections, 1);
    await c.close();
  } finally {
    await daemon.stop("test");
    await fake.close();
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("an unavailable Codex turn probe at startup preserves the running turn and its approval", async () => {
  const home = tmpHome("hird-cx-probe-");
  const fake = await FakeCodex.start(path.join(home, "codex.sock"));
  const config = { factories: [codexProviderFactory], env: { HIRD_FAKE_PROVIDER: "0", HIRD_CODEX_PROVIDER: "0" } };
  const thread = { id: "thread-with-approval", cwd: home, status: { type: "idle" } };
  fake.handlers.set("account/read", () => ({ account: { type: "apiKey" } }));
  fake.handlers.set("model/list", () => ({ data: [] }));
  fake.handlers.set("thread/list", () => ({ data: [] }));
  fake.handlers.set("thread/start", () => ({ thread }));
  fake.handlers.set("thread/read", () => ({ thread }));
  fake.handlers.set("turn/start", () => ({ turn: { id: "first", status: "inProgress" } }));
  let daemon = await startDaemon(home, config);
  try {
    const c = await client(daemon);
    const { instance } = await c.request("providerInstance/add", { opId: opId(), kind: "codex", endpoint: { socket: fake.socket } });
    const { threadId, turnId } = await c.request("thread/start", { opId: opId(), instance: instance.id, cwd: home, input: text("Wait for approval") });
    fake.push({ id: 123, method: "item/commandExecution/requestApproval", params: {
      threadId: thread.id, turnId, itemId: "item", command: "ls", cwd: home,
    } });
    await until(() => daemon.core.thread(threadId)?.pendingRequestCount(), "the pending approval");
    await c.close();
    await daemon.stop("test restart");

    fake.handlers.set("thread/read", () => ({ __error: { code: -32603, message: "temporarily unavailable" } }));
    daemon = await startDaemon(home, config);
    const rt = daemon.core.thread(threadId)!;
    assert.equal(rt.activeTurn, turnId);
    assert.equal(rt.pendingRequestCount(), 1);
    assert.ok(rt.journal!.entries().some(({ event }) => event.type === "itemCompleted" &&
      event.item.kind === "notice" && event.item.text.includes("could not verify")));
  } finally {
    await daemon.stop("test");
    await fake.close();
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("a queued Codex turn whose start reply is lost is shown as uncertain and never sent again after restart", async () => {
  const home = tmpHome("hird-cx-queue-");
  const fake = await FakeCodex.start(path.join(home, "codex.sock"));
  const config = { factories: [codexProviderFactory], env: { HIRD_FAKE_PROVIDER: "0", HIRD_CODEX_PROVIDER: "0" } };
  const thread = { id: "queue-thread", cwd: home, status: { type: "idle" } };
  fake.handlers.set("account/read", () => ({ account: { type: "apiKey" } }));
  fake.handlers.set("model/list", () => ({ data: [] }));
  fake.handlers.set("thread/list", () => ({ data: [] }));
  fake.handlers.set("thread/start", () => ({ thread }));
  fake.handlers.set("thread/read", () => ({ thread }));
  fake.handlers.set("thread/resume", () => ({ thread }));
  const sent: string[] = [];
  fake.handlers.set("turn/start", (p) => {
    sent.push(p.input[0].text);
    if (sent.length === 2) fake.dropConnections();
    return { turn: { id: `turn-${sent.length}`, status: "inProgress" } };
  });
  let daemon = await startDaemon(home, config);
  try {
    const c = await client(daemon);
    const { instance } = await c.request("providerInstance/add", { opId: opId(), kind: "codex", endpoint: { socket: fake.socket } });
    const { threadId, turnId } = await c.request("thread/start", { opId: opId(), instance: instance.id, cwd: home, input: text("First prompt") });
    const queued = await c.request("turn/start", { opId: opId(), threadId, input: text("Exactly once"), delivery: "queue" });
    assert.equal(queued.outcome, "queued");
    fake.push({ method: "turn/completed", params: { threadId: thread.id, turn: { id: turnId, status: "completed", items: [] } } });
    const rt = daemon.core.thread(threadId)!;
    const uncertain = () => rt.journal!.entries().some(({ event }) => event.type === "itemCompleted" &&
      event.item.kind === "notice" && event.item.text.includes("Delivery of a queued message is uncertain") &&
      event.item.text.includes("Exactly once"));
    await until(() => uncertain() && rt.userQueue.length === 0, "the uncertain-delivery notice and retired queue entry");
    await c.close();
    await daemon.stop("test restart");

    daemon = await startDaemon(home, config);
    const c2 = await client(daemon);
    const next = await c2.request("turn/start", { opId: opId(), threadId, input: text("A new message") });
    assert.equal(next.outcome, "started");
    assert.deepEqual(sent, ["First prompt", "Exactly once", "A new message"]);
    assert.ok(daemon.core.thread(threadId)!.journal!.entries().some(({ event }) => event.type === "itemCompleted" &&
      event.item.kind === "notice" && event.item.text.includes("Exactly once")));
    await c2.close();
  } finally {
    await daemon.stop("test");
    await fake.close();
    fs.rmSync(home, { recursive: true, force: true });
  }
});
