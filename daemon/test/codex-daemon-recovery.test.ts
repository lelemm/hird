// A Codex daemon that restarts mid-turn continues the turn by itself (`daemon_recovery`,
// codex-cli 0.177.4) from the thread's saved configuration, without HIRD's MCP servers.
// The 2026-12-12 incident: HIRD took that continuation for another Codex client, held a
// parent's mail behind it for over an hour ("open in another Codex client"), and the worker
// could not report. This drives the whole daemon (journal, ingress, mesh) through it.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { FakeCodex } from "./fixtures/codex/fake-codex.js";
import { client, fakeOf, opId, startDaemon, text, tmpHome, until } from "./helpers.js";
import { addressOf, childOf, untilIdle } from "./mesh-helpers.js";

const NATIVE = "01a26c7d-7d73-7ad0-8a89-96c18fdc88d1";
const TURN = "01a26c7d-a6c4-7161-a93a-400c8938088a";
const RECOVERY = "01a26c82-dd9d-7a20-9b76-060a0a959a25";
const NEXT = "01a26cd7-40f5-7e41-81b7-ea669672aef8";

test("a Codex worker continued by its restarted daemon keeps HIRD's mail and its parent learns it lost its tools", async () => {
  const home = tmpHome("cx-drec-");
  const fake = await FakeCodex.start(path.join(home, "c.sock"));
  const d = await startDaemon(home, { mesh: { waitMaxMs: 3000, permissionWaitMs: 4000, remotePollMs: 200, tickMs: 0 } });
  const c = await client(d);
  try {
    let status = "idle";
    let turns: unknown[] = [];
    let nextTurn = TURN;
    const thread = () => ({ id: NATIVE, status: { type: status }, cwd: home });
    fake.handlers.set("initialize", () => ({ userAgent: "fixture", codexHome: path.join(home, "codex-store"), platformFamily: "unix", platformOs: "linux" }));
    fake.handlers.set("account/read", () => ({ account: { type: "apiKey" } }));
    fake.handlers.set("model/list", () => ({ data: [{ id: "m", model: "m", displayName: "M", isDefault: true }], nextCursor: null }));
    fake.handlers.set("thread/list", () => ({ data: [], nextCursor: null }));
    fake.handlers.set("thread/start", () => ({ thread: thread(), model: "m" }));
    fake.handlers.set("thread/read", () => ({ thread: thread() }));
    fake.handlers.set("thread/resume", () => ({ thread: thread(), model: "m" }));
    fake.handlers.set("thread/turns/list", () => ({ data: turns, nextCursor: null }));
    fake.handlers.set("thread/unsubscribe", () => ({ status: "unsubscribed" }));
    fake.handlers.set("turn/start", () => {
      status = "active";
      return { turn: { id: nextTurn, status: "inProgress", items: [] } };
    });
    const { instance } = await c.request("providerInstance/add", { opId: opId(), kind: "codex", endpoint: { socket: fake.socket } });

    const { threadId: parent } = await c.request("thread/start", { opId: opId(), instance: "pi_fake", cwd: home, input: text("/fake say ready"), agents: "allow" });
    await untilIdle(d, parent);
    const att = fakeOf(d).meshAttachment(d.core.thread(parent)!.record.native)!;
    const call = (tool: string, args: Record<string, unknown>) => att.call({ tool, args, meta: { threadId: d.core.thread(parent)!.record.native } });
    const spawned = await call("spawn_thread", { instance: instance.id, model: "m", text: "Do the work." });
    assert.equal(spawned.isError, false, spawned.text);
    const worker = await childOf(d, parent);
    const rt = d.core.thread(worker)!;
    await until(() => rt.activeTurn === TURN, "the worker's turn");
    assert.ok(fake.requests("thread/start")[0]!.params.config["mcp_servers.hird"], "the worker starts with the HIRD tools");

    // Codex updates itself and restarts its daemon: the turn is aborted and continued.
    turns = [
      { id: RECOVERY, status: "inProgress", items: [{ id: "continued-before-reconnect", type: "agentMessage", text: "The server restarted; checking the state first." }], rootTurnId: TURN },
      { id: TURN, status: "interrupted", items: [], rootTurnId: TURN },
    ];
    fake.dropConnections();
    await until(() => rt.activeTurn === RECOVERY, "the continuation adopted as the worker's turn");
    assert.equal(rt.external.external, false, "no other Codex client holds the worker");
    const journal = () => rt.journal!.entries().map(({ event }) => event);
    await until(() => journal().some((e) => e.type === "itemCompleted" && e.item.id === `mesh-tools-lost:${RECOVERY}`), "the transcript says the tools are gone");
    const lifecycle = journal().filter((e) => e.type === "turnStarted" || e.type === "turnCompleted")
      .map((e) => `${e.type}:${(e as { turnId: string }).turnId === TURN ? "own" : "continuation"}${e.type === "turnCompleted" ? `:${(e as { status: string }).status}` : ""}`);
    assert.deepEqual(lifecycle, ["turnStarted:own", "turnCompleted:own:interrupted", "turnStarted:continuation"]);
    // What the continuation wrote before HIRD reconnected is in the transcript.
    await until(() => journal().some((e) => (e.type === "itemUpdated" || e.type === "itemCompleted" || e.type === "itemStarted") && e.item.id === "continued-before-reconnect"), "the continuation's earlier item");

    // The parent is told its worker cannot report yet.
    await until(() => d.mesh.store.all().some((r) => r.recipient === parent && /lost its HIRD tools/.test(r.message.text)), "the parent's notice");

    // The parent's message is not held for "another Codex client".
    const sent = await call("send_message", { to: addressOf(d, worker), text: "Report when you are done." });
    assert.doesNotMatch(sent.text, /another|open in/i, sent.text);

    // The continuation ends: HIRD lets Codex unload the thread, then resumes it with its tools.
    const resumes = fake.requests("thread/resume").length;
    nextTurn = NEXT;
    status = "idle";
    turns = [{ ...(turns[0] as object), status: "completed" }, turns[1]];
    fake.push({ method: "turn/completed", params: { threadId: NATIVE, turn: { id: RECOVERY, status: "completed", items: [] } } });
    await until(() => fake.requests("thread/unsubscribe").length === 1, "the thread released for reattachment");
    fake.push({ method: "thread/closed", params: { threadId: NATIVE } });
    await until(() => fake.requests("turn/start").some((m) => m.params.threadId === NATIVE && fake.requests("turn/start").indexOf(m) > 0), "the parent's message delivered");
    const resume = fake.requests("thread/resume").slice(resumes).at(-1);
    assert.ok(resume, "resumed after the unload");
    assert.ok(resume.params.config["mcp_servers.hird"], "the resume attaches the HIRD tools again");
  } finally {
    await c.close();
    await d.stop("test");
    await fake.close();
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("a Codex continuation that began while hirdd was down is adopted when hirdd starts again", async () => {
  const home = tmpHome("cx-drec-cold-");
  const fake = await FakeCodex.start(path.join(home, "c.sock"));
  let d = await startDaemon(home);
  let c = await client(d);
  try {
    let status = "idle";
    let turns: unknown[] = [];
    const thread = () => ({ id: NATIVE, status: { type: status }, cwd: home });
    fake.handlers.set("initialize", () => ({ userAgent: "fixture", codexHome: path.join(home, "codex-store"), platformFamily: "unix", platformOs: "linux" }));
    fake.handlers.set("account/read", () => ({ account: { type: "apiKey" } }));
    fake.handlers.set("model/list", () => ({ data: [{ id: "m", model: "m", displayName: "M", isDefault: true }], nextCursor: null }));
    fake.handlers.set("thread/list", () => ({ data: [], nextCursor: null }));
    fake.handlers.set("thread/start", () => ({ thread: thread(), model: "m" }));
    fake.handlers.set("thread/read", () => ({ thread: thread() }));
    fake.handlers.set("thread/resume", () => ({ thread: thread(), model: "m" }));
    fake.handlers.set("thread/turns/list", () => ({ data: turns, nextCursor: null }));
    fake.handlers.set("thread/unsubscribe", () => ({ status: "unsubscribed" }));
    fake.handlers.set("turn/start", () => {
      status = "active";
      return { turn: { id: TURN, status: "inProgress", items: [] } };
    });
    const { instance } = await c.request("providerInstance/add", { opId: opId(), kind: "codex", endpoint: { socket: fake.socket } });
    const { threadId } = await c.request("thread/start", { opId: opId(), instance: instance.id, cwd: home, input: text("go") });
    await until(() => d.core.thread(threadId)!.activeTurn === TURN, "the own turn");
    await c.close();
    await d.stop("hirdd goes away");

    // Meanwhile Codex restarts and continues the turn.
    turns = [
      { id: RECOVERY, status: "inProgress", rootTurnId: TURN, items: [{ id: "while-hirdd-was-down", type: "agentMessage", text: "Continuing." }] },
      { id: TURN, status: "interrupted", items: [], rootTurnId: TURN },
    ];
    d = await startDaemon(home);
    c = await client(d);
    const rt = d.core.thread(threadId)!;
    await until(() => rt.activeTurn === RECOVERY, "the continuation adopted at startup");
    assert.equal(rt.external.external, false);
    const journal = () => rt.journal!.entries().map(({ event }) => event);
    await until(() => journal().some((e) => (e.type === "itemUpdated" || e.type === "itemStarted" || e.type === "itemCompleted") && e.item.id === "while-hirdd-was-down"), "the continuation's item");
    const lifecycle = journal().filter((e) => e.type === "turnStarted" || e.type === "turnCompleted")
      .map((e) => `${e.type}:${(e as { turnId: string }).turnId === TURN ? "own" : "continuation"}`);
    assert.deepEqual(lifecycle, ["turnStarted:own", "turnCompleted:own", "turnStarted:continuation"]);
    assert.ok(!journal().some((e) => e.type === "itemCompleted" && e.item.kind === "notice" && /could not verify whether the previous turn/.test(String((e.item as { text?: string }).text))));
  } finally {
    await c.close();
    await d.stop("test");
    await fake.close();
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("a Codex continuation that began and ended while hirdd was down is journaled when hirdd starts again", async () => {
  const home = tmpHome("cx-drec-cold-");
  const fake = await FakeCodex.start(path.join(home, "c.sock"));
  let d = await startDaemon(home);
  let c = await client(d);
  try {
    let status = "idle";
    let turns: unknown[] = [];
    const thread = () => ({ id: NATIVE, status: { type: status }, cwd: home });
    fake.handlers.set("initialize", () => ({ userAgent: "fixture", codexHome: path.join(home, "codex-store"), platformFamily: "unix", platformOs: "linux" }));
    fake.handlers.set("account/read", () => ({ account: { type: "apiKey" } }));
    fake.handlers.set("model/list", () => ({ data: [{ id: "m", model: "m", displayName: "M", isDefault: true }], nextCursor: null }));
    fake.handlers.set("thread/list", () => ({ data: [], nextCursor: null }));
    fake.handlers.set("thread/start", () => ({ thread: thread(), model: "m" }));
    fake.handlers.set("thread/read", () => ({ thread: thread() }));
    fake.handlers.set("thread/resume", () => ({ thread: thread(), model: "m" }));
    fake.handlers.set("thread/turns/list", () => ({ data: turns, nextCursor: null }));
    fake.handlers.set("thread/unsubscribe", () => ({ status: "unsubscribed" }));
    fake.handlers.set("turn/start", () => {
      status = "active";
      return { turn: { id: TURN, status: "inProgress", items: [] } };
    });
    const { instance } = await c.request("providerInstance/add", { opId: opId(), kind: "codex", endpoint: { socket: fake.socket } });
    const { threadId } = await c.request("thread/start", { opId: opId(), instance: instance.id, cwd: home, input: text("go") });
    await until(() => d.core.thread(threadId)!.activeTurn === TURN, "the own turn");
    await c.close();
    await d.stop("hirdd goes away");

    // Meanwhile Codex restarts and continues the turn.
    status = "idle";
    turns = [
      { id: RECOVERY, status: "completed", rootTurnId: TURN, items: [{ id: "while-hirdd-was-down", type: "agentMessage", text: "Continuing." }] },
      { id: TURN, status: "interrupted", items: [], rootTurnId: TURN },
    ];
    d = await startDaemon(home);
    c = await client(d);
    const rt = d.core.thread(threadId)!;
    await until(() => rt.journal!.entries().some(({ event }) => event.type === "turnCompleted" && event.turnId === RECOVERY), "the continuation's ending");
    assert.equal(rt.activeTurn, null);
    const journal = () => rt.journal!.entries().map(({ event }) => event);
    await until(() => journal().some((e) => (e.type === "itemUpdated" || e.type === "itemStarted" || e.type === "itemCompleted") && e.item.id === "while-hirdd-was-down"), "the continuation's item");
    const lifecycle = journal().filter((e) => e.type === "turnStarted" || e.type === "turnCompleted")
      .map((e) => `${e.type}:${(e as { turnId: string }).turnId === TURN ? "own" : "continuation"}`);
    assert.deepEqual(lifecycle, ["turnStarted:own", "turnCompleted:own", "turnStarted:continuation", "turnCompleted:continuation"]);
    assert.ok(!journal().some((e) => e.type === "itemCompleted" && e.item.kind === "notice" && /could not verify whether the previous turn/.test(String((e.item as { text?: string }).text))));
  } finally {
    await c.close();
    await d.stop("test");
    await fake.close();
    fs.rmSync(home, { recursive: true, force: true });
  }
});
