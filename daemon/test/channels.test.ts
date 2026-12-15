import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import * as fs from "node:fs";
import { connect } from "node:net";
import * as path from "node:path";
import { createInterface } from "node:readline";
import type { Readable, Writable } from "node:stream";
import { test, type TestContext } from "node:test";
import { fileURLToPath } from "node:url";
import type { DialogOpenParams, DialogOpenResult, DialogResultParams, DialogStatusResult, InboxListResult, InboxUpdatedParams, RequestItem, ThreadReadResult, ThreadSyncResult } from "../src/protocol/generated/types.js";
import { fakeProviderFactory } from "../src/providers/fake/index.js";
import type { ProviderFactory } from "../src/providers/types.js";
import { decodeMessage, type Message } from "../src/protocol/rpc.js";
import { channelPathFor, connectDaemonSocket, listenChannels, socketPathFor } from "../src/session/server.js";
import { fakeOf, opId, readAll, startDaemon, startThread, TestClient, tmpHome, until, waitTurnDone } from "./helpers.js";

type ChannelError = { code: number; message: string; data: { reason: string } };
type ChannelMessage = Exclude<Message, { type: "error" }> | { type: "error"; id: number | string | null; error: ChannelError };

class ChannelFailure extends Error {
  constructor(readonly rpc: ChannelError) {
    super(rpc.message);
  }
  get code(): string {
    return this.rpc.data.reason;
  }
}

class ChannelPeer {
  readonly received: ChannelMessage[] = [];
  private nextId = 1;

  constructor(from: Readable, private readonly to: Writable) {
    createInterface({ input: from }).on("line", (line) => {
      const wire = JSON.parse(line);
      assert.equal(wire.jsonrpc, "2.0");
      if (wire.error) this.received.push({ type: "error", id: wire.id, error: wire.error });
      else this.received.push(decodeMessage(line) as Exclude<Message, { type: "error" }>);
    });
  }

  async call<T>(method: string, params: object = {}): Promise<T> {
    const id = this.nextId++;
    this.to.write(`${JSON.stringify({ jsonrpc: "2.0", id, method, params })}\n`);
    return this.response<T>(id);
  }

  async response<T>(id: number | string): Promise<T> {
    const msg = await until(() => this.received.find((m) => (m.type === "response" || m.type === "error") && m.id === id), `channel response ${id}`);
    if (msg.type === "error") throw new ChannelFailure(msg.error);
    assert.equal(msg.type, "response");
    return msg.result as T;
  }

  results(): DialogResultParams[] {
    return this.received.flatMap((m) => m.type === "notification" && m.method === "dialog/result" ? [m.params as DialogResultParams] : []);
  }
}

const layout: DialogOpenParams["layout"] = {
  type: "column",
  children: [
    { type: "text", text: "These choices are supplied at runtime." },
    { type: "select", id: "team", required: true, options: [{ value: "ops", label: "Operations" }, { value: "dev", label: "Development" }] },
    { type: "textInput", id: "token", secret: true, required: true },
    { type: "row", children: [{ type: "button", id: "save", label: "Save", kind: "primary" }] },
  ],
};
const dialog = (requestId: string, threadId?: string): DialogOpenParams => ({ requestId, threadId, title: "Integrate deployment", layout });
const respond = (action: string, values: Record<string, unknown> = {}) => ({ requestKind: "dialog", action, values });
const cancel = { requestKind: "dialog", cancelled: true };
const failedWith = (code: string) => (e: { code: string }) => e.code === code;

async function connectHost(socketPath: string, id?: string): Promise<TestClient> {
  const socket = await connectDaemonSocket(socketPath);
  assert.ok(socket, "the daemon transport is listening");
  const host = new TestClient(socket);
  await host.initialize(id);
  return host;
}

async function setup(t: TestContext, factories: ProviderFactory[] = []) {
  const home = tmpHome();
  const daemon = await startDaemon(home, { factories });
  t.after(async () => {
    await daemon.stop("test");
    fs.rmSync(home, { recursive: true, force: true });
  });
  const host = await connectHost(daemon.socketPath);
  return { home, daemon, host };
}

async function direct(socketPath: string) {
  const socket = connect(socketPath);
  await once(socket, "connect");
  return { socket, peer: new ChannelPeer(socket, socket) };
}

function inboxEvents(host: TestClient): RequestItem[] {
  return host.notifications.flatMap((n) => n.method === "inbox/updated" ? [(n.params as InboxUpdatedParams).request] : []);
}

function filesContain(dir: string, secret: string): boolean {
  return fs.readdirSync(dir, { withFileTypes: true }).some((entry) => {
    const file = path.join(dir, entry.name);
    return entry.isDirectory() ? filesContain(file, secret) : entry.isFile() && fs.readFileSync(file).includes(secret);
  });
}

test("the Windows pipe name is fixed for the OS account across daemon homes", () => {
  assert.equal(channelPathFor("C:/OtherHome", "win32", "Example User"), String.raw`\\.\pipe\hird-channel-Example User`);
  assert.equal(channelPathFor("C:/FirstHome", "win32", "Example User"), channelPathFor("D:/SecondHome", "win32", "Example User"));
  assert.equal(channelPathFor("/home/account/.hird", "linux"), path.join("/home/account/.hird", "run", "channel.sock"));
});

test("the Unix channel socket is private, separate, and a second listener cannot take it", { skip: process.platform === "win32" }, async (t) => {
  const { home, daemon, host } = await setup(t);
  const endpoint = channelPathFor(home);
  assert.equal(endpoint, path.join(home, "run", "channel.sock"));
  assert.notEqual(endpoint, daemon.socketPath);
  const before = fs.lstatSync(endpoint);
  assert.ok(before.isSocket());
  assert.equal(before.mode & 0o777, 0o600);
  await assert.rejects(listenChannels(endpoint, (s) => s.destroy()), /already in use/);
  assert.equal(fs.lstatSync(endpoint).ino, before.ino);
  const { peer } = await direct(endpoint);
  await peer.call("channel/register", { name: "Original listener" });
  await assert.rejects(host.request("channel/register", { name: "Host connection" }), failedWith("method_not_found"));
  await daemon.stop("test endpoint cleanup");
  assert.equal(fs.existsSync(endpoint), false);
});

test("the Unix endpoint is recovered after its owner crashes", { skip: process.platform === "win32" }, async (t) => {
  const home = tmpHome();
  const endpoint = channelPathFor(home);
  fs.mkdirSync(path.dirname(endpoint), { mode: 0o700 });
  const old = spawn(process.execPath, [
    "-e", 'require("node:net").createServer().listen(process.argv[1], () => console.log("ready"))', endpoint,
  ], { stdio: ["ignore", "pipe", "inherit"] });
  let current: Awaited<ReturnType<typeof startDaemon>> | undefined;
  t.after(async () => {
    old.kill();
    await current?.stop("test");
    fs.rmSync(home, { recursive: true, force: true });
  });
  await once(old.stdout, "data");
  const stopped = once(old, "exit");
  old.kill("SIGKILL");
  await stopped;
  assert.ok(fs.lstatSync(endpoint).isSocket());
  current = await startDaemon(home);
  const { peer } = await direct(endpoint);
  await peer.call("channel/register", { name: "New listener" });
});

test("one inbox answer wins, and only the channel receives its secret value", async (t) => {
  const { home, daemon, host } = await setup(t);
  const other = await connectHost(daemon.socketPath, "c_phone");
  const { socket, peer } = await direct(channelPathFor(daemon.config.home));
  socket.write("{oops\n");
  assert.deepEqual(await until(() => peer.received[0]), { type: "error", id: null, error: {
    code: -32700, message: "Invalid channel JSON.", data: { reason: "parse_error" },
  } });
  socket.write('{"id":5,"method":"channel/register"}\n');
  const malformed = await until(() => peer.received[1]);
  assert.ok(malformed.type === "error" && malformed.error.code === -32600);
  await assert.rejects(peer.call("channel/register", { name: "" }), (e: ChannelFailure) => e.rpc.code === -32602 && e.code === "invalid_params");
  await assert.rejects(peer.call("dialog/open", dialog("choice")), failedWith("not_registered"));
  const registration = await peer.call<{ channelId: string }>("channel/register", { name: "Deployment", description: "Test integrator" });
  await assert.rejects(peer.call("channel/register", { name: "Other name" }), failedWith("already_registered"));
  await assert.rejects(peer.call("thread/sync"), (e: ChannelFailure) => e.rpc.code === -32601 && e.code === "method_not_found");
  await until(() => host.notifications.find((n) => n.method === "channel/registered" && n.params.channelId === registration.channelId));
  assert.deepEqual(await peer.call("dialog/open", { ...dialog("choice", "unknown-thread"), source: { name: "Forged" } }), { accepted: true, placement: "inbox" });
  const inbox = await host.request<InboxListResult>("inbox/list");
  assert.deepEqual(inbox.channels, [{ ...registration, name: "Deployment", description: "Test integrator" }]);
  const request = inbox.requests[0]!;
  assert.equal(request.requestKind, "dialog");
  assert.notEqual(request.requestId, "choice");
  assert.deepEqual(request.source, { ...registration, name: "Deployment" });
  const file = path.join(home, "dialogs", `${request.requestId}.json`);
  assert.equal(JSON.parse(fs.readFileSync(file, "utf8")).item.state, "pending", "already durable when open acknowledges");
  await until(() => inboxEvents(host).find((r) => r.requestId === request.requestId));
  await assert.rejects(peer.call("dialog/open", dialog("choice")), (e: ChannelFailure) => e.rpc.code === -32000 && e.code === "duplicate_request");

  const SECRET = "temporary-dialog-token-never-on-disk-555";
  const requestId = request.requestId;
  await assert.rejects(host.request("inbox/respond", { opId: opId(), requestId, response: respond("save", { team: "unknown", token: SECRET }) }), failedWith("invalid_params"));
  await assert.rejects(host.request("inbox/respond", { opId: opId(), requestId, response: respond("save", { team: "ops" }) }), /token.*required/);
  const response = respond("save", { team: "ops", token: SECRET });
  const actions = await Promise.allSettled([host, other].map((client) => client.request("inbox/respond", { opId: opId(), requestId, response })));
  assert.equal(actions.filter((r) => r.status === "fulfilled").length, 1);
  assert.equal(actions.find((r) => r.status === "rejected")?.reason.code, "request_not_pending");
  assert.deepEqual(await until(() => peer.results()[0]), { requestId: "choice", outcome: "answered", action: "save", values: { team: "ops", token: SECRET } });
  await assert.rejects(peer.call("dialog/close", { requestId: "choice" }), failedWith("request_not_pending"));
  assert.deepEqual(await peer.call("dialog/status", { requestId: "choice" }), { state: "answered", action: "save", values: { team: "ops" } });
  assert.equal(peer.results().length, 1);
  assert.deepEqual((await host.request<InboxListResult>("inbox/list")).requests, []);
  const resolved = await until(() => inboxEvents(host).find((r) => r.requestId === requestId && r.state === "resolved"));
  assert.deepEqual(resolved.resolution?.answer, { requestKind: "dialog", action: "save", cancelled: false, values: { team: "ops" } });
  assert.equal(filesContain(home, SECRET), false);
  assert.equal(JSON.stringify(host.messages).includes(SECRET), false);
  assert.equal(JSON.stringify(other.messages).includes(SECRET), false);
});

test("a Claude hook's native session ID resolves through the provider instance index", async (t) => {
  const sessionId = "39ad2293-4171-49cc-90d5-dd939f62de5a";
  const claude: ProviderFactory = {
    kind: "claude",
    implicit: () => true,
    create(ctx) {
      const provider = fakeProviderFactory.create(ctx);
      const updatedAt = new Date(Date.now() - (ctx.config.implicit ? 2000 : 1000)).toISOString();
      provider.scanThreads = async () => ({
        threads: [{ native: sessionId, cwd: ctx.home, createdAt: updatedAt, updatedAt, originKind: "interactive" }],
      });
      return provider;
    },
  };
  const { daemon, host } = await setup(t, [claude]);
  const initial = await host.request<ThreadSyncResult>("thread/sync");
  const thread = initial.changed!.find((row) => row.nativeId === sessionId)!;
  assert.notEqual(thread.id, sessionId, "the hook ID is not the HIRD thread ID");
  const { peer } = await direct(channelPathFor(daemon.config.home));
  await peer.call("channel/register", { name: "Claude hook" });
  assert.deepEqual(await peer.call<DialogOpenResult>("dialog/open", { ...dialog("unique"), nativeThreadId: sessionId }), {
    accepted: true, placement: "thread", threadId: thread.id,
  });
  const added = await host.request<{ instance: { id: string } }>("providerInstance/add", {
    opId: opId(), kind: "claude", enabled: true, backend: "auto", name: "Second store",
  });
  await host.request("provider/refresh", { instance: added.instance.id });
  const { changed = [] } = await host.request<ThreadSyncResult>("thread/sync");
  assert.equal(changed.filter((row) => row.nativeId === sessionId).length, 2);
  fakeOf(daemon, thread.instance).events.emit({ type: "turnStarted", thread: sessionId, turnId: "live-hook-turn" });
  assert.deepEqual(await peer.call<DialogOpenResult>("dialog/open", { ...dialog("ambiguous"), nativeThreadId: sessionId }), {
    accepted: true, placement: "inbox",
  });
  await assert.rejects(peer.call("dialog/open", { ...dialog("both", thread.id), nativeThreadId: sessionId }), /either threadId or nativeThreadId/);
  assert.deepEqual(await peer.call<DialogOpenResult>("dialog/open", { ...dialog("unknown"), nativeThreadId: "unknown-session" }), {
    accepted: true, placement: "inbox",
  });
  assert.equal((await host.request<InboxListResult>("inbox/list")).requests.length, 2);
});

test("thread dialogs use the journal and survive a daemon restart with the original channel closed", async (t) => {
  const { home, daemon, host } = await setup(t);
  const { threadId, turnId } = await startThread(host, "/fake say Ready");
  await host.request("thread/subscribe", { threadId, epoch: 1, afterSeq: 0 });
  await waitTurnDone(host, threadId, turnId);
  const { peer } = await direct(channelPathFor(daemon.config.home));
  const { channelId } = await peer.call<{ channelId: string }>("channel/register", { name: "Deployment" });
  assert.deepEqual(await peer.call("dialog/open", dialog("withdrawn", threadId)), {
    accepted: true, placement: "thread", threadId,
  });
  const started = await host.waitEvent((msg) => msg.event.type === "itemStarted" && msg.event.item.kind === "request" && msg.event.item.requestKind === "dialog");
  assert.equal(started.event.type, "itemStarted");
  assert.equal(started.event.item.kind, "request");
  const withdrawn = started.event.item.requestId;
  await peer.call("dialog/close", { requestId: "withdrawn" });
  assert.deepEqual(await until(() => peer.results()[0]), { requestId: "withdrawn", outcome: "cancelled" });
  await host.waitEvent((msg) => msg.event.type === "itemUpdated" && msg.event.item.kind === "request" && msg.event.item.requestId === withdrawn && msg.event.item.state === "expired");

  await peer.call("dialog/open", dialog("thread-answer", threadId));
  const page = await host.request<ThreadReadResult>("thread/read", { threadId, maxItems: 1 });
  const answered = page.items[0];
  assert.ok(answered?.kind === "request" && answered.requestKind === "dialog");
  const threadSecret = "thread-only-dialog-secret-421";
  await host.request("request/respond", {
    opId: opId(), threadId, requestId: answered.requestId, response: respond("save", { team: "dev", token: threadSecret }),
  });
  assert.deepEqual(await until(() => peer.results().find((r) => r.requestId === "thread-answer")), {
    requestId: "thread-answer", outcome: "answered", action: "save", values: { team: "dev", token: threadSecret },
  });
  const completed = await host.waitEvent((msg) => msg.event.type === "itemUpdated" && msg.event.item.kind === "request" && msg.event.item.requestId === answered.requestId && msg.event.item.state === "resolved");
  assert.ok(completed.event.type === "itemUpdated" && completed.event.item.kind === "request");
  assert.deepEqual(completed.event.item.resolution?.answer, {
    requestKind: "dialog", action: "save", cancelled: false, values: { team: "dev" },
  });
  assert.equal(filesContain(home, threadSecret), false);

  await peer.call("dialog/open", dialog("survive", threadId));
  await peer.call("dialog/open", dialog("inbox"));
  const items = (await readAll(host, threadId)).flatMap((r) => r.items);
  const open = items.find((i) => i.kind === "request" && i.requestKind === "dialog" && i.state === "pending");
  assert.ok(open && open.kind === "request" && open.requestKind === "dialog" && open.channelOpen);
  const requestId = open.requestId;
  const inboxId = (await host.request<InboxListResult>("inbox/list")).requests[0]!.requestId;
  assert.equal(fs.readdirSync(path.join(home, "dialogs")).filter((name) => name.startsWith("dialog-")).length, 4);
  // Take a copy while the channel is open, as if the daemon lost power before disconnecting.
  const restartHome = tmpHome();
  fs.cpSync(home, restartHome, { recursive: true, filter: (src) => src !== path.join(home, "run") });
  await daemon.stop("snapshot taken");
  const restarted = await startDaemon(restartHome);
  t.after(async () => {
    await restarted.stop("test");
    fs.rmSync(restartHome, { recursive: true, force: true });
  });
  const reconnect = await connectHost(restarted.socketPath);
  const thread = await reconnect.request<ThreadReadResult>("thread/read", { threadId, maxItems: 1 });
  const restored = [...thread.items, ...(thread.requiredItems ?? [])].find((i) => i.kind === "request" && i.requestId === requestId);
  assert.ok(restored && restored.kind === "request" && restored.requestKind === "dialog");
  assert.equal(restored.state, "pending");
  assert.equal(restored.channelOpen, false);
  const inbox = await reconnect.request<InboxListResult>("inbox/list");
  assert.deepEqual(inbox.channels, []);
  assert.equal(inbox.requests[0]?.requestId, inboxId);
  assert.equal(inbox.requests[0]?.requestKind === "dialog" && inbox.requests[0].channelOpen, false);
  await reconnect.request("request/respond", { opId: opId(), threadId, requestId, response: respond("save", { team: "dev", token: threadSecret }) });
  await reconnect.request("inbox/respond", { opId: opId(), requestId: inboxId, response: cancel });
  assert.equal(restarted.busy().pendingRequests, 0);
  const resumed = await direct(channelPathFor(restartHome));
  await resumed.peer.call("channel/register", { name: "Deployment", resume: channelId });
  await until(() => resumed.peer.results().length === 2);
  assert.deepEqual(resumed.peer.results().find((r) => r.requestId === "survive"), {
    requestId: "survive", outcome: "answered", action: "save", values: { team: "dev", token: threadSecret },
  });
  assert.deepEqual(await resumed.peer.call("dialog/status", { requestId: "thread-answer" }), {
    state: "answered", action: "save", values: { team: "dev" },
  });
  assert.equal(filesContain(restartHome, threadSecret), false);
});

test("offline answer stays answerable, isolated, and is delivered once to its resumed channel", async (t) => {
  const { daemon, host } = await setup(t);
  const first = await direct(channelPathFor(daemon.config.home));
  const second = await direct(channelPathFor(daemon.config.home));
  const { channelId } = await first.peer.call<{ channelId: string }>("channel/register", { name: "First" });
  await first.peer.call("dialog/open", dialog("same-id"));
  await first.peer.call("dialog/open", dialog("still-pending"));
  assert.deepEqual(await first.peer.call("dialog/status", { requestId: "same-id" }), { state: "pending" });
  await assert.rejects(second.peer.call("channel/register", { name: "First", resume: channelId }), failedWith("channel_busy"));
  await second.peer.call("channel/register", { name: "Second" });
  await second.peer.call("dialog/open", dialog("same-id"));
  first.socket.end();
  await until(() => host.notifications.find((n) => n.method === "channel/closed" && n.params.channelId === channelId));
  const inbox = await host.request<InboxListResult>("inbox/list");
  const a = inbox.requests.find((r) => r.requestKind === "dialog" && r.source.name === "First");
  const b = inbox.requests.find((r) => r.requestKind === "dialog" && r.source.name === "Second");
  assert.ok(a?.requestKind === "dialog" && !a.channelOpen);
  assert.ok(b?.requestKind === "dialog" && b.channelOpen);
  const token = "offline-secret-only-on-first-send";
  await host.request("inbox/respond", { opId: opId(), requestId: a.requestId, response: respond("save", { team: "ops", token }) });
  await assert.rejects(host.request("inbox/respond", { opId: opId(), requestId: a.requestId, response: cancel }), failedWith("request_not_pending"));
  await host.request("inbox/respond", { opId: opId(), requestId: b.requestId, response: cancel });
  assert.deepEqual(await until(() => second.peer.results()[0]), { requestId: "same-id", outcome: "cancelled" });
  assert.equal(filesContain(daemon.config.home, token), false);
  const resumed = await direct(channelPathFor(daemon.config.home));
  assert.deepEqual(await resumed.peer.call("channel/register", { name: "First", resume: channelId }), { channelId });
  assert.deepEqual(await until(() => resumed.peer.results()[0]), {
    requestId: "same-id", outcome: "answered", action: "save", values: { team: "ops", token },
  });
  const pending = (await host.request<InboxListResult>("inbox/list")).requests[0];
  assert.ok(pending?.requestKind === "dialog" && pending.channelOpen);
  await assert.rejects(resumed.peer.call("dialog/open", dialog("same-id")), failedWith("duplicate_request"));
  const closed = () => host.notifications.filter((n) => n.method === "channel/closed" && n.params.channelId === channelId).length;
  const count = closed();
  resumed.socket.end();
  await until(() => closed() === count + 1);
  const again = await direct(channelPathFor(daemon.config.home));
  await again.peer.call("channel/register", { name: "First", resume: channelId });
  assert.deepEqual(await again.peer.call("dialog/status", { requestId: "same-id" }), { state: "answered", action: "save", values: { team: "ops" } });
  assert.equal(again.peer.results().length, 0);
});

test("an offline decision survives a daemon restart, with volatile secrets redacted", async (t) => {
  const { home, daemon, host } = await setup(t);
  const opening = await direct(channelPathFor(home));
  const { channelId } = await opening.peer.call<{ channelId: string }>("channel/register", { name: "Durable" });
  await opening.peer.call("dialog/open", dialog("offline"));
  opening.socket.end();
  await until(() => host.notifications.some((n) => n.method === "channel/closed" && n.params.channelId === channelId));
  const requestId = (await host.request<InboxListResult>("inbox/list")).requests[0]!.requestId;
  const secret = "undelivered-secret-lost-on-daemon-restart";
  await host.request("inbox/respond", { opId: opId(), requestId, response: respond("save", { team: "dev", token: secret }) });
  assert.equal(filesContain(home, secret), false);
  await daemon.stop("test restart");

  const restarted = await startDaemon(home);
  // setup's cleanup stops the first daemon. Stop this one before it removes the home.
  try {
    const resumed = await direct(channelPathFor(home));
    await resumed.peer.call("channel/register", { name: "Durable", resume: channelId });
    assert.deepEqual(await until(() => resumed.peer.results()[0]), {
      requestId: "offline", outcome: "answered", action: "save", values: { team: "dev" },
    });
    assert.deepEqual(await resumed.peer.call("dialog/status", { requestId: "offline" }), {
      state: "answered", action: "save", values: { team: "dev" },
    });
  } finally {
    await restarted.stop("test");
  }
});

test("layout validation rejects unsafe defaults, duplicate IDs, excessive depth, and unknown required inputs", async (t) => {
  const { home, daemon, host } = await setup(t);
  const { peer } = await direct(channelPathFor(daemon.config.home));
  await peer.call("channel/register", { name: "Layouts" });
  const open = (layout: object) => peer.call("dialog/open", { requestId: "validate", title: "Validate", layout });
  const SECRET = "secret-default-should-never-persist";
  await assert.rejects(open({ type: "textInput", id: "token", secret: true, default: SECRET }), /cannot have a default/);
  await assert.rejects(open({ type: "row", children: [{ type: "textInput", id: "same" }, { type: "button", id: "same", label: "Done" }] }), /Duplicate dialog node ID/);
  let deep: object = { type: "divider" };
  for (let i = 0; i < 12; i++) deep = { type: "group", children: [deep] };
  await assert.rejects(open(deep), failedWith("limit_exceeded"));
  await assert.rejects(open({ type: "text", text: "a".repeat(256 * 1024) }), failedWith("limit_exceeded"));
  await assert.rejects(open({ type: "column", children: Array.from({ length: 500 }, () => ({ type: "divider" })) }), failedWith("limit_exceeded"));
  await assert.rejects(open({ type: "image", src: "file:///tmp/local.png", alt: "" }), /Expected an HTTPS image/);
  assert.deepEqual(fs.readdirSync(path.join(home, "dialogs")).filter((name) => name.startsWith("dialog-")), []);
  assert.equal(filesContain(home, SECRET), false);
  await open({
    type: "column",
    children: [{ type: "newInput", id: "future", required: true, default: SECRET },
      { type: "button", id: "send", label: "Send" }, { type: "button", id: "cancel", label: "Cancel", submit: false }],
  });
  const { requestId } = (await host.request<InboxListResult>("inbox/list")).requests[0]!;
  await assert.rejects(host.request("inbox/respond", { opId: opId(), requestId, response: respond("send") }), /future.*required/);
  await host.request("inbox/respond", { opId: opId(), requestId, response: respond("cancel") });
  assert.deepEqual(await until(() => peer.results()[0]), { requestId: "validate", outcome: "answered", action: "cancel", values: {} });
  assert.equal(filesContain(home, SECRET), false);
});

test("hirdd channel registers over stdio and receives a dialog result", async (t) => {
  const home = tmpHome();
  const bundle = fileURLToPath(new URL("../../hirdd.mjs", import.meta.url));
  const bridge = spawn(process.execPath, ["--no-turbofan", bundle, "channel", "--name", "CLI integrator", "--description", "Built bundle"], {
    env: { ...process.env, HIRD_HOME: home, HIRD_FAKE_PROVIDER: "1", HIRD_CODEX_PROVIDER: "0", HIRD_CLAUDE_PROVIDER: "0", HIRD_AGY_PROVIDER: "0", HIRD_IDLE_TIMEOUT_MS: "3000" },
    stdio: ["pipe", "pipe", "inherit"],
  });
  const peer = new ChannelPeer(bridge.stdout, bridge.stdin);
  const pid = path.join(home, "run", "hirdd.pid");
  t.after(async () => {
    bridge.stdin.end();
    if (fs.existsSync(pid)) process.kill(Number(fs.readFileSync(pid, "utf8")), "SIGTERM");
    await until(() => !fs.existsSync(pid), "daemon exit");
    fs.rmSync(home, { recursive: true, force: true });
  });
  const { channelId } = await peer.response<{ channelId: string }>("hirdd-channel-register");
  const host = await connectHost(socketPathFor(home));
  assert.ok(host.messages.some((m) => m.type === "response" && (m.result as { features?: string[] }).features?.includes("channels")));
  await peer.call("dialog/open", dialog("cli"));
  const inbox = await host.request<InboxListResult>("inbox/list");
  assert.deepEqual(inbox.channels, [{ channelId, name: "CLI integrator", description: "Built bundle" }]);
  await host.request("inbox/respond", { opId: opId(), requestId: inbox.requests[0]?.requestId, response: cancel });
  assert.deepEqual(await until(() => peer.results()[0]), { requestId: "cli", outcome: "cancelled" });
  bridge.stdin.end();
  await once(bridge, "exit");
  await host.close();
});

interface OfferedFile {
  fileId: string;
  name: string;
  size: number;
  sha256: string;
  available: boolean;
  stream?: { host: string; port: number; token: string; expiresAt: string };
}

async function receiveFile(stream: NonNullable<OfferedFile["stream"]>, token = stream.token): Promise<Buffer> {
  const socket = connect({host: stream.host, port: stream.port});
  const chunks: Buffer[] = [];
  return new Promise((resolve, reject) => {
    socket.on("error", reject);
    socket.on("connect", () => socket.write(token + "\n"));
    socket.on("data", chunk => chunks.push(chunk));
    socket.on("end", () => resolve(Buffer.concat(chunks)));
    socket.on("close", () => resolve(Buffer.concat(chunks)));
  });
}

test("dialog files stay in RAM, scoped to the answer, and stream once to an authenticated loopback peer", async (t) => {
  const { home, host, daemon } = await setup(t);
  const { socket, peer } = await direct(channelPathFor(home));
  t.after(() => socket.destroy());
  await peer.call("channel/register", {name:"Files"});
  const layout = {type:"column",children:[
    {type:"fileInput", id:"document", required:true, default:"/etc/passwd"},
    {type:"button",id:"send",label:"Send"},
    {type:"button",id:"later",label:"Cancel",submit:false},
  ]};
  const open = async (requestId:string) => {
    await peer.call("dialog/open",{requestId,title:"Pick",layout});
    return (await host.request<InboxListResult>("inbox/list")).requests.at(-1)!.requestId;
  };
  const id = await open("file");
  const other = await open("other");
  const payload = Buffer.from("unique volatile file bytes");
  const sha256 = (await import("node:crypto")).createHash("sha256").update(payload).digest("hex");
  const upload = async (requestId?: string) => {
    const r = await host.request<{uploadId:string;stream:number;exists:boolean}>("upload/begin",{
      name:"../../report.bin",size:payload.length,sha256,
      ...(requestId ? {dialog:{requestId,inputId:"document"}} : {}),
    });
    if (!r.exists) { host.sendData(r.stream,payload); await host.request("upload/end",{uploadId:r.uploadId}); }
    return r.uploadId;
  };
  assert.equal(JSON.stringify(await host.request("inbox/list")).includes("/etc/passwd"),false);
  await assert.rejects(host.request("upload/begin",{name:"unsafe",size:0,sha256,dialog:{requestId:id,inputId:"send"}}),failedWith("invalid_params"));
  const selected = await upload(id);
  const cancelled = await upload(other);
  // No file is written at any point, even before the answer.
  assert.equal(filesContain(home,payload.toString()),false);
  assert.equal(daemon.core.uploads.dialogFiles.size,payload.length*2);
  assert.equal((await host.request<{present:boolean}>("upload/read",{uploadId:selected,offset:0,maxBytes:100})).present,false);
  const normal = await upload();
  await assert.rejects(host.request("inbox/respond",{opId:opId(),requestId:id,response:respond("send",{document:normal})}),failedWith("invalid_params"));
  await assert.rejects(host.request("inbox/respond",{opId:opId(),requestId:id,response:respond("send",{document:cancelled})}),failedWith("invalid_params"));
  await assert.rejects(host.request("inbox/respond",{opId:opId(),requestId:id,response:respond("later",{document:selected})}),failedWith("invalid_params"));
  await host.request("inbox/respond",{opId:opId(),requestId:other,response:cancel});
  assert.equal(daemon.core.uploads.meta(cancelled),null);
  const removed = await upload(id);
  await host.request("upload/cancel",{uploadId:removed});
  assert.equal(daemon.core.uploads.meta(removed),null);
  assert.equal((await peer.call<DialogStatusResult>("dialog/status",{requestId:"file"})).state,"pending");
  await host.request("inbox/respond",{opId:opId(),requestId:id,response:respond("send",{document:selected})});
  const result = await until(() => peer.results().find(r => r.requestId === "file"));
  const offer = result.values?.document as OfferedFile;
  assert.equal(offer.name,"report.bin");
  assert.equal(offer.size,payload.length);
  assert.equal(offer.sha256,sha256);
  assert.equal(offer.available,true);
  assert.equal(offer.stream?.host,"127.0.0.1");
  const stream = offer.stream!;
  assert.equal(filesContain(home,stream.token),false,"credential is never persisted");
  const stranger = await direct(channelPathFor(home));
  t.after(() => stranger.socket.destroy());
  await stranger.peer.call("channel/register",{name:"Other"});
  await assert.rejects(stranger.peer.call("dialog/status",{requestId:"file"}),failedWith("request_not_found"));
  const invalid = await receiveFile(stream,"0".repeat(64));
  assert.equal(invalid.length,0);
  assert.equal(daemon.core.uploads.dialogFiles.size,payload.length);
  await host.request("upload/cancel",{uploadId:selected});
  assert.deepEqual(await receiveFile(stream),payload);
  await until(() => daemon.core.uploads.dialogFiles.size === 0);
  await assert.rejects(receiveFile(stream));
  const status = await peer.call<DialogStatusResult>("dialog/status",{requestId:"file"});
  assert.equal((status.values?.document as OfferedFile).available,false);
  assert.equal((status.values?.document as OfferedFile).stream,undefined);
  assert.equal((await host.request<{present:boolean}>("upload/read",{uploadId:normal,offset:0,maxBytes:100})).present,true);
});

test("dialog TCP offers and unauthenticated sockets expire, and failure after authentication consumes the file", async (t) => {
  const { DialogFiles } = await import("../src/session/dialog-files.js");
  const store = new DialogFiles(500,150,25,100);
  t.after(() => store.close());
  const meta = {uploadId:"u_dialog_test",sha256:"0".repeat(64),size:4,name:"test",mediaType:null,dialog:{requestId:"dialog-r",inputId:"f"}};
  store.put(meta,Buffer.from("test"));
  await store.offer(meta.uploadId);
  const stream = store.stream(meta.uploadId)!;
  const unauth = connect({host:stream.host,port:stream.port});
  await once(unauth,"connect");
  await once(unauth,"close");
  assert.equal(store.size,4,"no credential cannot consume a file");
  await until(() => store.size === 0,"expired offer");
  await assert.rejects(receiveFile(stream));
  const large = Buffer.alloc(4*1024*1024,7);
  store.put({...meta,size:large.length},large);
  await store.offer(meta.uploadId);
  const second = store.stream(meta.uploadId)!;
  const client = connect({host:second.host,port:second.port});
  await once(client,"connect");
  client.write(second.token+"\n");
  await until(() => !store.stream(meta.uploadId),"token claimed");
  client.destroy();
  await until(() => store.size === 0,"failed authenticated transfer released RAM");
  await assert.rejects(receiveFile(second));
});

test("a stalled authenticated reader releases the volatile buffer on the write deadline", async (t) => {
  const { DialogFiles } = await import("../src/session/dialog-files.js");
  const store = new DialogFiles(1000,1000,50,120);
  t.after(() => store.close());
  const bytes = Buffer.alloc(16*1024*1024,3);
  const meta = {uploadId:"u_dialog_stalled",sha256:"0".repeat(64),size:bytes.length,name:"test",mediaType:null,
    dialog:{requestId:"dialog-r",inputId:"file"}};
  store.put(meta,bytes);
  await store.offer(meta.uploadId);
  const stream = store.stream(meta.uploadId)!;
  const socket = connect({host:stream.host,port:stream.port});
  t.after(() => socket.destroy());
  socket.on("error",()=>{});
  await once(socket,"connect");
  socket.pause();
  socket.write(stream.token+"\n");
  await until(() => store.stream(meta.uploadId) === undefined, "valid token consumed");
  await until(() => store.size === 0, "write deadline releases buffer");
  await assert.rejects(receiveFile(stream));
});

test("dialog RAM reservations enforce per-file and total limits without creating temp files", async (t) => {
  const { UploadStore } = await import("../src/session/uploads.js");
  const { DIALOG_FILE_MAX } = await import("../src/session/dialog-files.js");
  const home = tmpHome();
  t.after(() => fs.rmSync(home,{recursive:true,force:true}));
  const store = new UploadStore(home,"test");
  t.after(() => store.closeDialogFiles());
  const owner = {};
  const params = {name:"a.bin",size:DIALOG_FILE_MAX,sha256:"0".repeat(64),dialog:{requestId:"dialog-x",inputId:"file"}};
  assert.throws(() => store.begin({...params,size:DIALOG_FILE_MAX+1},owner),/64 MiB/);
  const a = store.begin(params,owner);
  const b = store.begin(params,owner);
  assert.throws(() => store.begin({...params,size:1},owner),/128 MiB/);
  assert.equal(fs.existsSync(store.root),false);
  store.cancel(a.uploadId,owner);
  const c = store.begin({...params,size:1},owner);
  store.cancel(b.uploadId,owner);
  store.cancel(c.uploadId,owner);
});

test("a daemon restart preserves the decision but never resurrects file bytes or credentials", async (t) => {
  const { home, daemon, host } = await setup(t);
  const { socket, peer } = await direct(channelPathFor(home));
  const {channelId} = await peer.call<{channelId:string}>("channel/register",{name:"Volatile"});
  await peer.call("dialog/open",{requestId:"f",title:"Pick",layout:{type:"column",children:[
    {type:"fileInput",id:"file",required:true},{type:"button",id:"ok",label:"Send"},
  ]}});
  const requestId = (await host.request<InboxListResult>("inbox/list")).requests[0]!.requestId;
  const bytes = Buffer.from("volatile bytes");
  const sha256 = (await import("node:crypto")).createHash("sha256").update(bytes).digest("hex");
  const upload = await host.request<{uploadId:string;stream:number}>("upload/begin",{
    name:"data.txt",size:bytes.length,sha256,dialog:{requestId,inputId:"file"},
  });
  host.sendData(upload.stream,bytes);
  await host.request("upload/end",{uploadId:upload.uploadId});
  await host.request("inbox/respond",{opId:opId(),requestId,response:respond("ok",{file:upload.uploadId})});
  const file = (await until(() => peer.results()[0])).values?.file as OfferedFile;
  socket.end();
  await daemon.stop("test restart");
  await assert.rejects(receiveFile(file.stream!));
  const restarted = await startDaemon(home);
  try {
    const resumed = await direct(channelPathFor(home));
    await resumed.peer.call("channel/register",{name:"Volatile",resume:channelId});
    const result = await resumed.peer.call<DialogStatusResult>("dialog/status",{requestId:"f"});
    assert.equal(result.state,"answered");
    const offered = result.values?.file as OfferedFile;
    assert.equal(offered.available,false);
    assert.equal(offered.stream,undefined);
    assert.equal(restarted.core.uploads.dialogFiles.size,0);
    resumed.socket.end();
  } finally { await restarted.stop("test"); }
});
