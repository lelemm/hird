// P680 (owner, 2026-12-12): an agent may list the tabs of the paired browser profiles on its
// machine unasked; anything else asks the user in the agent's thread, with an ordinary HIRD
// request that only the user answers. The grant is per thread and profile, until revoked or the
// profile is forgotten; a denial is remembered for the turn.
import { test } from "node:test";
import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as path from "node:path";
import { EventEmitter } from "node:events";
import { FAKE, client, fakeOf, opId, sleep, text, startDaemon, startThread, tmpHome, until, type TestClient } from "./helpers.js";
import { addressOf, itemsOf, stateOf } from "./mesh-helpers.js";
import type { Daemon } from "../src/session/daemon.js";
import { encodeMessage } from "../src/protocol/rpc.js";
import { encodeMessageFrame } from "../src/protocol/frame.js";

const OPTS = { mesh: { waitMaxMs: 3000, permissionWaitMs: 1500, remotePollMs: 200, tickMs: 0 }, env: { HIRD_FAKE_PROVIDER: "1", HIRD_CODEX_PROVIDER: "0", HIRD_CLAUDE_PROVIDER: "0", HIRD_AGY_PROVIDER: "0", HIRDD_TARGET_BROWSERS: "[]" } };

interface FakeTab { tabId: number; windowId: number; url: string; title: string; status: string }

/** A paired profile whose extension is connected, with the user's own tab open in it. */
function pairFake(d: Daemon, id = "p-work"): { calls: string[]; tabs: FakeTab[] } {
  const service = d.core.targetBrowser;
  const bridge = service.bridge as any;
  if (!bridge.stored.pairings.some((p: any) => p.id === id)) {
    bridge.stored.pairings.push({ id, secret: "s", pairedAt: 0, browserVersion: "Work" });
  }
  const calls: string[] = [];
  const tabs: FakeTab[] = [{ tabId: 1, windowId: 1, url: "https://intranet.example/", title: "Intranet", status: "complete" }];
  let next = 10;
  const conn: any = Object.assign(new EventEmitter(), {
    pairing: bridge.stored.pairings.find((p: any) => p.id === id), info: { instance: "", extensionVersion: "", browser: "", platform: "" },
    open: true, close: () => {},
    call: async (op: string, args: any) => {
      calls.push(op);
      if (op === "tabs.query") return tabs.map(t => ({ ...t }));
      if (op === "windows.get") return { windowId: args.windowId, state: "normal", focused: true };
      if (op === "tabs.create") {
        next += 1;
        const t = { tabId: next, windowId: args.windowId, url: "about:blank", title: "", status: "complete" };
        tabs.push(t);
        return { ...t, active: !!args.active };
      }
      if (op === "windows.create") {
        next += 1;
        tabs.push({ tabId: next, windowId: next, url: "about:blank", title: "", status: "complete" });
        return { windowId: next, tabs: [{ tabId: next, url: "about:blank", title: "" }] };
      }
      if (op === "tabs.update") {
        const t = tabs.find(x => x.tabId === args.tabId)!;
        t.url = args.url; t.title = "Opened";
        setTimeout(() => (service as any).onEvent(conn, { name: "tabs.updated", tabId: t.tabId, url: t.url, title: t.title, status: "complete" }), 5);
      }
      if (op === "debugger.send" && args.method === "Runtime.evaluate") return { result: { type: "number", value: 2 } };
      return {};
    },
  });
  service.bridge.connections.set(id, conn);
  return { calls, tabs };
}

function call(d: Daemon, threadId: string, tool: string, args: Record<string, unknown> = {}) {
  const native = d.core.thread(threadId)!.record.native;
  return fakeOf(d).meshAttachment(native)!.call({ tool, args, meta: { threadId: native } });
}

const pending = (d: Daemon, threadId: string) =>
  [...d.core.thread(threadId)!.requests.values()].find(r => r.requestKind === "browserPermission" && r.state === "pending");

async function setup(home = tmpHome("tbp-")): Promise<{ d: Daemon; c: TestClient; home: string; done: () => Promise<void> }> {
  // A never-ask mode, as in P342's tests.
  const modes = [
    { id: "f-ask", displayName: "Fake ask", isDefault: true, autonomy: "ask" },
    { id: "f-bypass", displayName: "Fake bypass", skipsApprovals: true, autonomy: "full" },
  ];
  if (!fs.existsSync(path.join(home, "instances.json"))) {
    fs.writeFileSync(path.join(home, "instances.json"), JSON.stringify({ instances: [{ id: FAKE, kind: "fake", enabled: true, backend: "auto", implicit: true, env: { FAKE_MODES: JSON.stringify(modes) } }] }));
  }
  const d = await startDaemon(home, OPTS);
  const c = await client(d);
  return { d, c, home, done: async () => { await c.close(); await d.stop("test"); fs.rmSync(home, { recursive: true, force: true }); } };
}

test("listing needs no permission and gives titles and addresses only; anything else asks in the thread", async () => {
  const { d, c, done } = await setup();
  try {
    const fake = pairFake(d);
    const { threadId } = await startThread(c, "/fake sleep 20000");
    const listed = await call(d, threadId, "browser_list");
    assert.equal(listed.isError, false, listed.text);
    assert.match(listed.text, /Intranet/);
    assert.match(listed.text, /https:\/\/intranet\.example\//);
    assert.equal(pending(d, threadId), undefined, "no request for a list");
    assert.ok(!fake.calls.includes("debugger.attach"), "nothing attached for a list");

    // Opening asks; nothing runs before the answer.
    const opening = call(d, threadId, "browser_open", { url: "https://intranet.example/reports" });
    const req = await until(() => pending(d, threadId), "the request");
    assert.equal(stateOf(d, threadId), "needsAttention", "counted in Needs you");
    const item = (await itemsOf(c, threadId)).find((i: any) => i.kind === "request" && i.requestKind === "browserPermission") as any;
    assert.equal(item.blocking, false, "it holds neither the thread nor its composer (P600)");
    assert.equal(item.pairing, "p-work");
    assert.equal(item.profile, "Work");
    assert.match(item.summary, /^Open https:\/\/intranet\.example\/reports in a new tab\. HIRD asks about this profile because it is the first paired profile on this machine that this thread has not been refused\.$/);
    assert.ok(!fake.calls.includes("windows.create") && !fake.calls.includes("tabs.create"), "nothing opened before the user answers");
    // The composer stays free (P600): a message sent now redirects the running agent.
    await c.request("turn/start", { opId: opId(), threadId, input: text("/fake say redirected"), delivery: "now" });

    await c.request("request/respond", { opId: opId(), threadId, requestId: req.requestId, response: { requestKind: "browserPermission", allow: true } });
    const opened = await opening;
    assert.equal(opened.isError, false, opened.text);
    assert.ok(fake.calls.includes("tabs.create"), "an inactive tab in the profile's window (P733)");
    assert.ok(!fake.calls.includes("windows.create"));
    const list = await c.request("targetBrowser/list", {}) as any;
    const grants = list.browsers.flatMap((b: any) => b.profiles).find((p: any) => p.pairing?.id === "p-work").pairing.grants;
    assert.deepEqual(grants.map((g: any) => g.threadId), [threadId], "Settings sees the thread that holds the grant");

    // The grant covers the rest: driving the user's own tab needs no second request.
    const user = /(tb-[a-z0-9]+-\d+)[^\n]*Intranet/.exec(listed.text)?.[1];
    assert.ok(user, listed.text);
    const evaluated = await call(d, threadId, "browser_eval", { tab: user, expression: "1 + 1" });
    assert.equal(evaluated.isError, false, evaluated.text);
    assert.equal([...d.core.thread(threadId)!.requests.values()].filter(r => r.requestKind === "browserPermission").length, 1);

    // Another thread, even a worker of this one, has no grant of its own.
    const { threadId: other } = await startThread(c, "/fake sleep 20000");
    const refused = call(d, other, "browser_open", { url: "https://intranet.example/" });
    await until(() => pending(d, other), "the other thread's own request");
    assert.match((await refused).text, /not yet answered/);
    const theirs = await call(d, other, "browser_eval", { tab: user, expression: "1" });
    assert.match(theirs.text, /There is no tab/, "and cannot drive this thread's tab");
  } finally {
    await done();
  }
});

test("a denial is remembered for the turn; revoking and forgetting the profile take the grant back", async () => {
  const { d, c, done } = await setup();
  try {
    pairFake(d);
    const { threadId } = await startThread(c, "/fake sleep 20000");
    const first = call(d, threadId, "browser_open", { url: "https://intranet.example/" });
    const req = await until(() => pending(d, threadId), "the request");
    await c.request("request/respond", { opId: opId(), threadId, requestId: req.requestId, response: { requestKind: "browserPermission", allow: false } });
    assert.match((await first).text, /did not allow/);
    const again = await call(d, threadId, "browser_open", { url: "https://intranet.example/" });
    assert.match(again.text, /did not allow/, "not asked again in the same turn");
    assert.equal(pending(d, threadId), undefined);

    // A new thread is allowed, then the user revokes it in Settings.
    const { threadId: t2 } = await startThread(c, "/fake sleep 20000");
    const opening = call(d, t2, "browser_open", { url: "https://intranet.example/" });
    const r2 = await until(() => pending(d, t2), "the request");
    await c.request("request/respond", { opId: opId(), threadId: t2, requestId: r2.requestId, response: { requestKind: "browserPermission", allow: true } });
    const opened = await opening;
    assert.equal(opened.isError, false, opened.text);
    const tab = /tb-[a-z0-9]+-\d+/.exec(opened.text)![0];
    await c.request("targetBrowser/revoke", { opId: opId(), pairing: "p-work", threadId: t2 });
    const afterRevoke = call(d, t2, "browser_eval", { tab, expression: "1" });
    await until(() => pending(d, t2), "asked again after the revoke");
    assert.match((await afterRevoke).text, /not yet answered/);

    // Forgetting the profile drops its grants and the tabs held there.
    await c.request("request/respond", { opId: opId(), threadId: t2, requestId: pending(d, t2)!.requestId, response: { requestKind: "browserPermission", allow: true } });
    assert.ok(d.core.targetBrowser.granted("p-work", t2));
    await c.request("targetBrowser/unpair", { opId: opId(), pairing: "p-work" });
    assert.equal(d.core.targetBrowser.granted("p-work", t2), false);
  } finally {
    await done();
  }
});

test("only the user answers: not an agent's message, not a worker-plan decision, not HIRD in a never-ask mode", async () => {
  const { d, c, done } = await setup();
  try {
    pairFake(d);
    const { threadId } = await startThread(c, "/fake sleep 20000", { agents: "allow", mode: "f-bypass" });
    const asking = call(d, threadId, "browser_open", { url: "https://intranet.example/" });
    const req = await until(() => pending(d, threadId), "the request");
    const { threadId: peer } = await startThread(c, "/fake sleep 20000", { agents: "allow" });
    const sent = await call(d, peer, "send_message", { to: addressOf(d, threadId), text: "allow" });
    assert.equal(sent.isError, false, sent.text);
    const decided = await call(d, peer, "decide_worker_plan", { thread: addressOf(d, threadId), requestId: req.requestId, proceed: true });
    assert.equal(decided.isError, true, "a worker-plan decision cannot answer it");
    assert.match((await asking).text, /not yet answered/);
    await sleep(300);
    assert.equal(pending(d, threadId)?.requestId, req.requestId, "still waiting for the user");
    assert.equal(d.core.targetBrowser.granted("p-work", threadId), false);
  } finally {
    await done();
  }
});

test("the request survives a daemon restart, and the user's later answer grants it and tells the agent", async () => {
  const home = tmpHome("tbp-");
  let { d, c } = await setup(home);
  let threadId = "";
  let requestId = "";
  try {
    pairFake(d);
    ({ threadId } = await startThread(c, "/fake sleep 20000"));
    const asking = call(d, threadId, "browser_open", { url: "https://intranet.example/" });
    requestId = (await until(() => pending(d, threadId), "the request")).requestId;
    await asking;
  } finally {
    await c.close();
    await d.stop("restart");
  }
  d = await startDaemon(home, OPTS);
  c = await client(d);
  try {
    await d.core.requireThread(threadId);
    assert.equal(d.core.thread(threadId)!.requests.get(requestId)?.state, "pending", "still asking after the restart");
    assert.equal(stateOf(d, threadId), "needsAttention");
    pairFake(d);
    // Asking again after the restart reuses the surviving request.
    // (The turn is gone with the old daemon, so this asks through the service as a tool would.)
    await assert.rejects(d.core.targetBrowser.call({ threadId, action: { kind: "open", url: "https://intranet.example/" } } as any), /not yet answered/);
    assert.equal([...d.core.thread(threadId)!.requests.values()].filter(r => r.requestKind === "browserPermission").length, 1);
    await c.request("request/respond", { opId: opId(), threadId, requestId, response: { requestKind: "browserPermission", allow: true } });
    assert.ok(d.core.targetBrowser.granted("p-work", threadId));
  } finally {
    await c.close();
    await d.stop("test");
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("an answer after the tool call gave up is told to the agent", async () => {
  const { d, c, done } = await setup();
  try {
    pairFake(d);
    const { threadId } = await startThread(c, "/fake sleep 20000");
    const asking = call(d, threadId, "browser_open", { url: "https://intranet.example/" });
    const req = await until(() => pending(d, threadId), "the request");
    assert.match((await asking).text, /not yet answered/, "the call gave up waiting");
    const before = d.mesh.store.all().filter((r: any) => r.inbox && r.recipient === threadId).length;
    await c.request("request/respond", { opId: opId(), threadId, requestId: req.requestId, response: { requestKind: "browserPermission", allow: true } });
    await until(() => d.mesh.store.all().filter((r: any) => r.inbox && r.recipient === threadId).length > before ? true : null, "a notice to the agent");
    assert.ok(d.core.targetBrowser.granted("p-work", threadId));
  } finally {
    await done();
  }
});

// P746: an agent's call reaches a paired profile on its machine (for a WSL target, a profile on
// the Windows side, connected through WSL's loopback relay) before any window; the window serves
// only threads whose user chose the device's browser, and an agent is never told why a window's
// engine failed, only what to do.
test("a connected profile serves agents before a window; the device's browser when chosen; no browser is said in words", async () => {
  const { d, c, done } = await setup();
  try {
    await c.request("mesh/roster", { selfId: "target", selfName: "cloudpc-wsl", targets: [] });
    const { threadId } = await startThread(c, "/fake sleep 20000");
    const windowCall = () => until(() => c.messages.find(m => m.type === "request" && m.method === "browser/call" && !(m as any).answered), "browser/call");
    const answerWindow = (m: any, error: { code: string; message: string }) => {
      m.answered = true;
      c.sendRaw(encodeMessageFrame(encodeMessage({ type: "error", id: m.id, error } as any)));
    };

    // No profile: the window is asked; its hub answers no_window and the agent hears what to do.
    let pendingCall = call(d, threadId, "browser_open", { url: "https://example.com/" });
    answerWindow(await windowCall(), { code: "no_window", message: "No HIRD window is open; the browser needs one" });
    let out = await pendingCall;
    assert.equal(out.isError, true);
    assert.match(out.text, /^No browser is available for this thread: pair a browser profile on cloudpc-wsl/);
    assert.doesNotMatch(out.text, /CEF|runtime file|\.so\b/);

    // A profile is connected: it serves the agent, and the window is not asked.
    const fake = pairFake(d);
    const before = c.messages.filter(m => m.type === "request" && m.method === "browser/call").length;
    out = await call(d, threadId, "browser_list");
    assert.equal(out.isError, false, out.text);
    assert.match(out.text, /Intranet/);
    assert.equal(c.messages.filter(m => m.type === "request" && m.method === "browser/call").length, before);

    // Clients learn agents go there without a choice, so they offer the device's browser.
    assert.equal(d.core.targetBrowser.threadState(threadId).servesAgents, true);
    // An agent's tab there, from the profile-first default (no profile chosen).
    (d.core.targetBrowser as any).grant("p-work", threadId);
    out = await call(d, threadId, "browser_open", { url: "https://intranet.example/a" });
    assert.equal(out.isError, false, out.text);
    assert.equal(d.core.targetBrowser.servesThread(threadId), true);

    // The user chose this device's browser for the thread: the agent's tab there closes (a
    // handoff), then the window first, the profile when the hub has no window that can open one.
    await c.request("targetBrowser/use", { threadId, opId: opId() });
    assert.equal(d.core.targetBrowser.prefersDevice(threadId), true);
    assert.equal(d.core.targetBrowser.servesThread(threadId), false);
    assert.ok(fake.calls.includes("tabs.remove"), "the agent's tab there closed");
    assert.equal(d.core.targetBrowser.threadState(threadId).servesAgents, undefined);
    pendingCall = call(d, threadId, "browser_list");
    answerWindow(await windowCall(), { code: "no_window", message: "No HIRD window is open; the browser needs one" });
    out = await pendingCall;
    assert.equal(out.isError, false, out.text);
    assert.match(out.text, /Intranet/);

    // Choosing a profile again clears the device choice; it is kept on disk as `null`.
    await c.request("targetBrowser/use", { threadId, pairing: "p-work", opId: opId() });
    assert.equal(d.core.targetBrowser.prefersDevice(threadId), false);
  } finally {
    await done();
  }
});

// P749: with several paired profiles, an agent's new tab goes to one its thread may use, never
// to another it was not allowed (which asked the user about the wrong profile); a granted
// profile that is away is waited for briefly, then named.
test("an agent's tab opens in the profile its thread may use, not another connected one", async () => {
  const { d, c, done } = await setup();
  try {
    const other = pairFake(d, "p-other");
    const mine = pairFake(d, "p-mine");
    const service = d.core.targetBrowser as any;
    const { threadId } = await startThread(c, "/fake sleep 20000");
    service.grant("p-mine", threadId);

    let out = await call(d, threadId, "browser_open", { url: "https://dev.azure.com/contoso" });
    assert.equal(out.isError, false, out.text);
    assert.equal(pending(d, threadId), undefined, "nobody asked about the other profile");
    assert.ok(mine.calls.includes("tabs.update"), "opened in the granted profile");
    assert.ok(!other.calls.includes("tabs.update") && !other.calls.includes("tabs.create"));

    // The granted profile's extension is away: the call waits for it, never takes the other.
    const conn = service.bridge.connections.get("p-mine");
    conn.open = false;
    service.reconnectWaitMs = 300;
    out = await call(d, threadId, "browser_open", { url: "https://dev.azure.com/contoso/2" });
    assert.equal(out.isError, true);
    assert.match(out.text, /which this thread's agents may use, is not connected on this machine/);
    assert.equal(pending(d, threadId), undefined, "still nobody asked about the other profile");

    // It reconnects while the call waits: served there.
    service.reconnectWaitMs = 5000;
    const opening = call(d, threadId, "browser_open", { url: "https://dev.azure.com/contoso/3" });
    await sleep(100);
    conn.open = true;
    service.bridge.emit("connected", conn);
    out = await opening;
    assert.equal(out.isError, false, out.text);
    assert.equal(pending(d, threadId), undefined);
  } finally {
    await done();
  }
});

// P749: with no grant yet, HIRD asks about the thread's chosen profile or the first paired one,
// says why on the card, and a refused profile is not asked about again while another is left.
test("a refused profile is not asked again while another paired profile is left; the card says why", async () => {
  const { d, c, done } = await setup();
  try {
    pairFake(d, "p-other");
    const mine = pairFake(d, "p-mine");
    const { threadId } = await startThread(c, "/fake sleep 20000");
    let opening = call(d, threadId, "browser_open", { url: "https://dev.azure.com/contoso" });
    let req = await until(() => pending(d, threadId), "the first request");
    let item = (await itemsOf(c, threadId)).find((i: any) => i.kind === "request" && i.requestId === req.requestId) as any;
    assert.equal(item.pairing, "p-other", "the first paired profile, deterministically");
    assert.match(item.summary, /first paired profile on this machine.*if you deny it, the agent's next try asks about/);
    await c.request("request/respond", { opId: opId(), threadId, requestId: req.requestId, response: { requestKind: "browserPermission", allow: false } });
    let out = await opening;
    assert.equal(out.isError, true);
    assert.match(out.text, /Another paired profile is available: calling browser_open again asks the user about that one/);

    // The agent tries again: now the other profile, not the refused one.
    opening = call(d, threadId, "browser_open", { url: "https://dev.azure.com/contoso" });
    req = await until(() => pending(d, threadId), "the second request");
    item = (await itemsOf(c, threadId)).find((i: any) => i.kind === "request" && i.requestId === req.requestId) as any;
    assert.equal(item.pairing, "p-mine");
    await c.request("request/respond", { opId: opId(), threadId, requestId: req.requestId, response: { requestKind: "browserPermission", allow: true } });
    out = await opening;
    assert.equal(out.isError, false, out.text);
    assert.ok(mine.calls.includes("tabs.update"));
  } finally {
    await done();
  }
});

// P750 (decided by the owner): a tab holding another extension's frame cannot be driven; HIRD
// opens its address once in a new tab, runs the call there and says so; never twice.
test("a tab another extension's frame blocks is reopened once in a new tab, and the agent is told", async () => {
  const { d, c, done } = await setup();
  try {
    const fake = pairFake(d, "p-work");
    const service = d.core.targetBrowser as any;
    const conn = service.bridge.connections.get("p-work");
    const inner = conn.call;
    let refuseAll = false;
    conn.call = async (op: string, args: any) => {
      if (op === "debugger.attach" && (args.tabId === 1 || refuseAll)) throw new Error("Cannot access a chrome-extension:// URL of different extension");
      return inner(op, args);
    };
    const { threadId } = await startThread(c, "/fake sleep 20000");
    service.grant("p-work", threadId);
    const listed = await call(d, threadId, "browser_list");
    const user = /(tb-[a-z0-9]+-\d+)[^\n]*Intranet/.exec(listed.text)?.[1];
    assert.ok(user, listed.text);
    // An action is not replayed on a page the agent has not seen: the new tab is named, nothing run.
    const out = await call(d, threadId, "browser_eval", { tab: user, expression: "1 + 1" });
    assert.equal(out.isError, true);
    assert.match(out.text, /^HIRD could not control tab tb-.*another browser extension.*opened https:\/\/intranet\.example\/ in a new tab, (tb-[a-z0-9]+-\d+)\. Nothing was done there: take a snapshot or screenshot/s);
    assert.equal(fake.tabs.filter(t => t.url === "https://intranet.example/").length, 2, "one new tab, at once");

    // Once per thread and origin: the next refusal there is words, and no tab more.
    const before = fake.tabs.length;
    const again = await call(d, threadId, "browser_eval", { tab: user, expression: "1 + 1" });
    assert.equal(again.isError, true);
    assert.match(again.text, /already opened a page of https:\/\/intranet\.example in a new tab for this thread once/);
    assert.equal(fake.tabs.length, before, "never a pile of tabs");
  } finally {
    await done();
  }
});

// P750: while the user has taken control, an action on a refused tab stays refused (no new tab);
// a refusal that comes in the middle of an action makes its outcome unknown, not retried.
test("a refused tab under the user's control opens nothing; one lost mid-action reports an unknown outcome", async () => {
  const { d, c, done } = await setup();
  try {
    const fake = pairFake(d, "p-work");
    fake.tabs.push({ tabId: 2, windowId: 1, url: "https://other.example/", title: "Other", status: "complete" });
    const service = d.core.targetBrowser as any;
    const conn = service.bridge.connections.get("p-work");
    const inner = conn.call;
    let refuse = false;
    conn.call = async (op: string, args: any) => {
      if (refuse && (op === "debugger.attach" || op === "debugger.send")) throw new Error("Cannot access a chrome-extension:// URL of different extension");
      return inner(op, args);
    };
    const { threadId } = await startThread(c, "/fake sleep 20000");
    service.grant("p-work", threadId);
    const listed = await call(d, threadId, "browser_list");
    const intranet = /(tb-[a-z0-9]+-1)\b/.exec(listed.text)?.[1];
    const other = /(tb-[a-z0-9]+-2)\b/.exec(listed.text)?.[1];
    assert.ok(intranet && other, listed.text);

    // Taken control: refused as on any tab, and no tab opens.
    await call(d, threadId, "browser_eval", { tab: intranet, expression: "1" });
    service.agentOf(service.tabs.get(intranet)).input.block("The user has taken control of this tab.");
    refuse = true;
    const n = fake.tabs.length;
    const held = await call(d, threadId, "browser_eval", { tab: intranet, expression: "1" });
    assert.equal(held.isError, true);
    assert.match(held.text, /taken control/);
    assert.equal(fake.tabs.length, n, "nothing opened while the user has control");

    // Attached already, then lost during an action: the outcome there is unknown.
    refuse = false;
    await call(d, threadId, "browser_eval", { tab: other, expression: "1" });
    refuse = true;
    const lost = await call(d, threadId, "browser_eval", { tab: other, expression: "1" });
    assert.equal(lost.isError, true);
    assert.match(lost.text, /Its outcome on tab tb-[a-z0-9]+-2 is unknown/);
  } finally {
    await done();
  }
});

// P750 (review): an action interrupted after it started on a tab HIRD only just attached is an
// unknown outcome too; and a reopen that failed for another reason does not spend the once.
test("an action lost right after attaching is unknown; a failed reopen leaves the once for later", async () => {
  const { d, c, done } = await setup();
  try {
    const fake = pairFake(d, "p-work");
    fake.tabs.push({ tabId: 3, windowId: 1, url: "https://third.example/", title: "Third", status: "complete" });
    const service = d.core.targetBrowser as any;
    const conn = service.bridge.connections.get("p-work");
    const inner = conn.call;
    let mode: "none" | "midAction" | "attach" = "none";
    let failOpen = false;
    conn.call = async (op: string, args: any) => {
      const foreign = new Error("Cannot access a chrome-extension:// URL of different extension");
      if (mode === "midAction" && op === "debugger.send" && args.params?.userGesture === true) throw foreign;
      if (mode === "attach" && op === "debugger.attach" && args.tabId !== 99) throw foreign;
      if (failOpen && (op === "tabs.create" || op === "windows.create")) throw new Error("the window went away");
      return inner(op, args);
    };
    const { threadId } = await startThread(c, "/fake sleep 20000");
    service.grant("p-work", threadId);
    const listed = await call(d, threadId, "browser_list");
    const intranet = /(tb-[a-z0-9]+-1)\b/.exec(listed.text)?.[1];
    const third = /(tb-[a-z0-9]+-3)\b/.exec(listed.text)?.[1];
    assert.ok(intranet && third, listed.text);

    // Not attached before this call: attach works, the script starts, then the tab is lost.
    mode = "midAction";
    const lost = await call(d, threadId, "browser_eval", { tab: intranet, expression: "1" });
    assert.equal(lost.isError, true);
    assert.match(lost.text, /Its outcome on tab tb-[a-z0-9]+-1 is unknown/);

    // A reopen that fails for another reason does not spend the once for that origin.
    mode = "attach";
    failOpen = true;
    const first = await call(d, threadId, "browser_snapshot", { tab: third });
    assert.equal(first.isError, true);
    assert.doesNotMatch(first.text, /already opened/);
    failOpen = false;
    const second = await call(d, threadId, "browser_snapshot", { tab: third });
    assert.doesNotMatch(second.text, /already opened a page of https:\/\/third\.example/, second.text);
  } finally {
    await done();
  }
});

// P750 (review): pointer input marks the call too, and the mark is the call's own, so an
// overlapping call cannot clear it.
test("an interrupted drag is an unknown outcome, also while another call on the tab overlaps", async () => {
  const { d, c, done } = await setup();
  try {
    const fake = pairFake(d, "p-work");
    const service = d.core.targetBrowser as any;
    const conn = service.bridge.connections.get("p-work");
    const inner = conn.call;
    let mouse = 0;
    let breakAfter = Infinity;
    conn.call = async (op: string, args: any) => {
      if (op === "debugger.send" && args.method === "Input.dispatchMouseEvent" && ++mouse > breakAfter) {
        throw new Error("Cannot access a chrome-extension:// URL of different extension");
      }
      if (op === "debugger.send" && args.method === "Page.getLayoutMetrics") {
        return { cssVisualViewport: { clientWidth: 800, clientHeight: 600, pageX: 0, pageY: 0, scale: 1, zoom: 1 }, visualViewport: { clientWidth: 800 } };
      }
      if (op === "debugger.send" && args.method === "Page.getFrameTree") return { frameTree: { frame: {} } };
      return inner(op, args);
    };
    const { threadId } = await startThread(c, "/fake sleep 20000");
    service.grant("p-work", threadId);
    const listed = await call(d, threadId, "browser_list");
    const tab = /(tb-[a-z0-9]+-1)\b/.exec(listed.text)?.[1];
    assert.ok(tab, listed.text);
    const drag = { tab, path: [{ x: 10, y: 10 }, { x: 40, y: 40 }, { x: 80, y: 80 }] };

    // The press went out, then the tab was taken away mid-drag.
    mouse = 0; breakAfter = 2;
    const lost = await call(d, threadId, "browser_drag", drag);
    assert.equal(lost.isError, true, lost.text);
    assert.match(lost.text, /Its outcome on tab tb-[a-z0-9]+-1 is unknown/);

    // Again, with another call on the same tab started while the drag runs: the drag's mark stays.
    mouse = 0; breakAfter = 2;
    const [dragged] = await Promise.all([
      call(d, threadId, "browser_drag", drag),
      call(d, threadId, "browser_console", { tab }),
    ]);
    assert.equal(dragged.isError, true, dragged.text);
    assert.match(dragged.text, /Its outcome on tab tb-[a-z0-9]+-1 is unknown/);
    assert.ok(fake.tabs.length >= 1);
  } finally {
    await done();
  }
});
