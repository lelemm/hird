// The `hirdd mcp` stdio bridge, end to end (docs/10-agent-mesh.md#attaching-the-mcp-server):
// the real bundle is launched as Codex would launch it — by absolute path, with the thread's
// attachment ticket in its environment — and spoken to in MCP over standard I/O. Its tool
// calls reach the daemon over the daemon's own socket and act as the ticket's thread.

import { test } from "node:test";
import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as net from "node:net";
import { once } from "node:events";
import * as path from "node:path";
import { spawn } from "node:child_process";
import { fileURLToPath } from "node:url";
import { client, fakeOf, opId, startDaemon, startThread, tmpHome, until } from "./helpers.js";
import { encodeMessage } from "../src/protocol/rpc.js";
import { encodeMessageFrame } from "../src/protocol/frame.js";
import { kinds, untilIdle } from "./mesh-helpers.js";

const BUNDLE = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../hirdd.mjs");
/** The bridge's own minimal bundle (no SDK, no providers), which hirdd launches when it exists. */
const SMALL = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../hirdd-mcp.mjs");

class McpProcess {
  private buf = "";
  private nextId = 1;
  private waiters = new Map<number, { resolve: (m: any) => void; reject: (err: Error) => void }>();
  private error: Error | null = null;
  readonly child;
  constructor(env: NodeJS.ProcessEnv, args: string[] = [BUNDLE, "mcp"]) {
    this.child = spawn(process.execPath, ["--no-turbofan", ...args], { env, stdio: ["pipe", "pipe", "pipe"] });
    const fail = (error: Error) => {
      this.error = error;
      for (const { reject } of this.waiters.values()) reject(error);
      this.waiters.clear();
    };
    this.child.on("error", fail);
    this.child.stdin.on("error", fail);
    this.child.on("exit", (code, signal) => fail(new Error(`MCP bridge exited: ${signal ?? code}`)));
    this.child.stdout.setEncoding("utf8");
    this.child.stdout.on("data", (chunk: string) => {
      this.buf += chunk;
      let nl: number;
      while ((nl = this.buf.indexOf("\n")) >= 0) {
        const line = this.buf.slice(0, nl);
        this.buf = this.buf.slice(nl + 1);
        if (!line.trim()) continue;
        const m = JSON.parse(line);
        if (typeof m.id === "number" && this.waiters.has(m.id)) {
          this.waiters.get(m.id)!.resolve(m);
          this.waiters.delete(m.id);
        }
      }
    });
  }
  request(method: string, params: unknown): Promise<any> {
    const id = this.nextId++;
    if (this.error) return Promise.reject(this.error);
    return new Promise((resolve, reject) => {
      this.waiters.set(id, { resolve, reject });
      this.child.stdin.write(`${JSON.stringify({ jsonrpc: "2.0", id, method, params })}\n`);
    });
  }
  notify(method: string, params: unknown = {}): void {
    this.child.stdin.write(`${JSON.stringify({ jsonrpc: "2.0", method, params })}\n`);
  }
  async close(): Promise<void> {
    this.child.stdin.end();
    await new Promise<void>((r) => {
      if (this.child.exitCode !== null || this.child.signalCode !== null) return r();
      this.child.once("exit", () => r());
      setTimeout(() => {
        this.child.kill("SIGKILL");
        r();
      }, 3000).unref();
    });
  }
}

for (const [label, args] of [
  ["hirdd mcp", () => [BUNDLE, "mcp"]],
  ["the small bridge bundle", () => [SMALL]],
] as Array<[string, () => string[]]>) {
test(`the stdio bridge (${label}) serves the hird tools as the ticket's thread, and checks the caller's thread id`, async (t) => {
  if (!fs.existsSync(BUNDLE) || !fs.existsSync(SMALL)) return t.skip("dist/hirdd.mjs is not built");
  const home = tmpHome("ymb-");
  const d = await startDaemon(home, { mesh: { tickMs: 0 } });
  const c = await client(d);
  let mcp: McpProcess | null = null;
  try {
    const { threadId } = await startThread(c, "/fake say hi", { agents: "allow", cwd: home });
    await untilIdle(d, threadId);
    const native = d.core.thread(threadId)!.record.native;
    const att = fakeOf(d).meshAttachment(native)!;
    const stdio = att.stdio();
    assert.ok(path.isAbsolute(stdio.args.find((a) => a.endsWith(".js") || a.endsWith(".mjs")) ?? stdio.command), "launched by absolute path");
    assert.equal(stdio.env.HIRD_MCP_TICKET, att.ticket);
    assert.ok(att.toolTimeoutSec > 30 * 60, "the harness can wait for a human to review a catalog proposal");
    mcp = new McpProcess({ PATH: process.env.PATH, HIRD_MCP_TICKET: att.ticket, HIRD_SOCKET: d.socketPath, HIRD_HOME: home }, args());
    const init = await mcp.request("initialize", { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "test", version: "0" } });
    assert.equal(init.result.serverInfo.name, "hird");
    assert.match(init.result.instructions, /running inside HIRD/);
    assert.match(init.result.instructions, /settle_thread/);
    mcp.notify("notifications/initialized");
    const ping = await mcp.request("ping", {});
    assert.deepEqual(ping.result, {});
    const unknown = await mcp.request("resources/list", {});
    assert.equal(unknown.error.code, -32601);
    const list = await mcp.request("tools/list", {});
    const names = list.result.tools.map((x: any) => x.name).sort();
    assert.deepEqual(names, ["browser_click", "browser_close", "browser_console", "browser_drag", "browser_eval", "browser_list", "browser_move", "browser_navigate", "browser_network", "browser_open", "browser_press", "browser_screenshot", "browser_scroll", "browser_snapshot", "browser_type", "connection_diagnostics", "create_skill", "dashboard_define", "dashboard_get", "dashboard_list", "dashboard_request_access", "dashboard_update", "decide_worker_plan", "find_thread", "import_theme", "list_models", "list_skills", "list_targets", "list_themes", "list_threads", "load_skill", "notify_when_done", "post_update", "pr_checks", "pr_comments", "pr_create", "pr_get", "pr_list", "pr_reply", "pr_rerun_checks", "present_artifact", "preview_theme", "propose_schedule", "read_skill", "read_thread", "remove_skill", "search_threads", "select_theme", "send_message", "set_worktree", "settle_thread", "spawn_thread", "stop_all", "stop_thread", "update_skill", "wait", "wake_me_in", "whoami"]);
    const who = await mcp.request("tools/call", { name: "whoami", arguments: {}, _meta: { threadId: native } });
    assert.equal(who.result.isError, undefined);
    assert.match(who.result.content[0].text, new RegExp(`Address: local/${threadId}`));
    const forged = await mcp.request("tools/call", { name: "whoami", arguments: {}, _meta: { threadId: "someone-else" } });
    assert.equal(forged.result.isError, true);
    assert.match(forged.result.content[0].text, /does not match/);
    const browser = (name: string, args = {}) => mcp!.request("tools/call", { name, arguments: args });
    const offline = await browser("browser_list");
    assert.equal(offline.result.isError, true);
    assert.match(offline.result.content[0].text, /^No browser is available for this thread: pair a browser profile on /);
    const noHub = await browser("connection_diagnostics");
    assert.equal(noHub.result.isError, true);
    assert.match(noHub.result.content[0].text, /unavailable from this hub/);
    await c.request("mesh/roster", { selfId: "target", selfName: "test", targets: [] });
    const diagnostics = async (args: object, page: object) => {
      const start = c.messages.length;
      const pending = browser("connection_diagnostics", args);
      const req = await until(() => c.messages.slice(start).find(m => m.type === "request" && m.method === "mesh/query"));
      assert.ok(req.type === "request");
      assert.deepEqual(req.params, { caller: `target/${threadId}`, target: "target", query: { tool: "connectionDiagnostics", ...args } });
      c.sendRaw(encodeMessageFrame(encodeMessage({ type: "response", id: req.id, result: { tool: "connectionDiagnostics", ...page } })));
      return (await pending).result;
    };
    const clients = [{ client: 3, online: true, capable: true }];
    const events = [
      { atMs: 101, source: "hub", kind: "stall", value: 300, detail: 2 },
      { atMs: 100, source: "phone", kind: "timeout", value: 600, detail: 1 },
    ];
    const cursor = "3.100.2";
    const page = { client: 3, enabled: true, status: "fresh", clients, events, cursor };
    const fresh = await diagnostics({ fresh: true, limit: 2 }, {
      ...page, path: "private", clients: [{ ...clients[0], name: "private" }],
      events: events.map(e => ({ ...e, text: "private" })),
    });
    assert.equal(fresh.isError, undefined);
    assert.deepEqual(JSON.parse(fresh.content[0].text), page);
    const retained = { client: 3, enabled: true, status: "offline", clients: [{ ...clients[0], online: false }], events: [{ ...events[1], atMs: 99 }] };
    for (const args of [{ client: 3, cursor }, { client: 3, fresh: true }]) {
      const result = await diagnostics(args, retained);
      assert.equal(result.isError, undefined);
      assert.deepEqual(JSON.parse(result.content[0].text), retained);
    }
    for (const invalid of [{ events: [{ ...events[0], kind: "private" }] }, { cursor: "private" }, { status: "private" }, { events }]) {
      const result = await diagnostics({ limit: 1 }, { ...retained, ...invalid });
      assert.equal(result.isError, true);
      assert.doesNotMatch(result.content[0].text, /private/);
    }
    const beforeInvalid = c.messages.length;
    for (const args of [{ limit: 0 }, { limit: 51 }, { limit: 1.5 }, { fresh: "true" }, { client: -1 }, { target: "other" }, { cursor: "bad" }, { cursor, fresh: true }]) {
      assert.equal((await browser("connection_diagnostics", args)).result.isError, true);
    }
    assert.ok(!c.messages.slice(beforeInvalid).some(m => m.type === "request" && m.method === "mesh/query"));
    const settleStart = c.messages.length;
    const invalidSettle = await browser("settle_thread", { threadId: "someone-else" });
    assert.equal(invalidSettle.result.isError, true);
    assert.ok(!c.messages.slice(settleStart).some(m => m.type === "request" && m.method === "mesh/settleThread"));
    const settling = browser("settle_thread");
    const settleRequest = await until(() => c.messages.slice(settleStart).find(m => m.type === "request" && m.method === "mesh/settleThread"));
    assert.ok(settleRequest.type === "request");
    assert.equal((settleRequest.params as any).threadId, threadId);
    assert.match((settleRequest.params as any).opId, /^settle_/);
    c.sendRaw(encodeMessageFrame(encodeMessage({ type: "response", id: settleRequest.id, result: {} })));
    const settled = (await settling).result;
    assert.equal(settled.isError, undefined);
    assert.match(settled.content[0].text, /Your thread is settled/);
    const skillInfo = { id: "hird.create-hird-theme", description: "Create a theme.", automatic: true, revision: "bundled1", bundled: true };
    const skillFile = "# Theme skill";
    for (const [name, args] of [["list_skills", {}], ["load_skill", { id: skillInfo.id }], ["read_skill", { id: skillInfo.id }]] as const) {
      const start = c.messages.length;
      const pending = browser(name, args);
      const req = await until(() => c.messages.slice(start).find(m => m.type === "request" && m.method === "catalog/skills"));
      assert.ok(req.type === "request");
      assert.deepEqual(req.params, args);
      const result = name === "list_skills" ? { skills: [skillInfo] } : {
        skill: { info: skillInfo, files: [{ path: "SKILL.md", dataBase64: Buffer.from(skillFile).toString("base64") }] },
      };
      c.sendRaw(encodeMessageFrame(encodeMessage({ type: "response", id: req.id, result })));
      const response = (await pending).result;
      assert.equal(response.isError, undefined);
      assert.match(response.content[0].text, /hird\.create-hird-theme/);
      if (name === "load_skill") {
        const match = response.content[0].text.match(/Read (".*?") and follow/);
        assert.ok(match);
        assert.equal(fs.readFileSync(JSON.parse(match[1]), "utf8"), skillFile);
      } else if (name === "read_skill") {
        const read = JSON.parse(response.content[0].text);
        assert.equal(read.revision, skillInfo.revision);
        assert.equal(fs.readFileSync(read.entrypoint, "utf8"), skillFile);
      }
    }
    const spoof = await browser("browser_list", { threadId: "other" });
    assert.equal(spoof.result.isError, true);
    const png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jQp8AAAAASUVORK5CYII=";
    for (const [kind, fields, result] of [
      ["list", {}, { tabs: [] }],
      ["snapshot", { tab: "a" }, { tree: "document" }],
      ["screenshot", { tab: "a", selector: "main" }, { data: png }],
      ["console", { tab: "a", cursor: 2 }, { entries: [], cursor: 2 }],
      ["network", { tab: "a" }, { entries: [], cursor: 0 }],
      ["open", { url: "5173" }, { tab: "t1", url: "http://localhost:5173/", title: "App", loading: false }],
      ["close", { tab: "a" }, {}],
      ["navigate", { tab: "a", history: "back" }, { tab: "a", url: "http://localhost:5173/", title: "", loading: true }],
      ["navigate", { tab: "a", url: "http://example.com/" }, { tab: "a", url: "http://example.com/", title: "", loading: false }],
      ["click", { tab: "a", ref: "12" }, {}],
      ["click", { tab: "a", x: 10, y: 20 }, {}],
      ["type", { tab: "a", text: "hi", selector: "#q", clear: true }, {}],
      ["press", { tab: "a", key: "Enter" }, {}],
      ["eval", { tab: "a", expression: "1+1" }, { value: 2 }],
    ] as const) {
      const start = c.messages.length;
      const pending = browser("browser_" + kind, fields);
      const req = await until(() => c.messages.slice(start).find(m => m.type === "request" && m.method === "browser/call"));
      assert.ok(req.type === "request");
      assert.deepEqual(req.params, { threadId, action: { kind, ...fields } });
      c.sendRaw(encodeMessageFrame(encodeMessage({ type: "response", id: req.id, result: { kind, ...result } })));
      const response = (await pending).result;
      if (kind === "screenshot") assert.deepEqual(response.content, [{ type: "image", mimeType: "image/png", data: png }]);
      else if (kind === "snapshot") assert.equal(response.content[0].text, result.tree);
      else if (kind === "eval") assert.equal(response.content[0].text, "2");
      else if (kind === "close" || kind === "click" || kind === "type" || kind === "press") assert.equal(response.content[0].text, "Done.");
      else assert.deepEqual(JSON.parse(response.content[0].text), { kind, ...result });
    }
    for (const [tool, kind, args] of [
      ["list_themes","list",{}],["select_theme","select",{name:"dark"}],
      ["import_theme","import",{json:'{"name":"Test","colors":{}}',overwrite:true}],
      ["preview_theme","preview",{name:"dark"}],
    ] as const) {
      const start = c.messages.length;
      const pending = browser(tool,args);
      const req = await until(() => c.messages.slice(start).find(m => m.type === "request" && m.method === "theme/call"));
      assert.ok(req.type === "request");
      const {opId,...params} = req.params as Record<string,unknown>;
      assert.deepEqual(params,{threadId,kind,...args});
      if (kind === "select" || kind === "import") assert.ok(opId);
      c.sendRaw(encodeMessageFrame(encodeMessage({type:"response",id:req.id,result:{themes:["dark"],selected:"dark",...(kind==="preview"?{png}:{})}})));
      const response = (await pending).result;
      if (kind === "preview") {
        assert.deepEqual(response.content,[{type:"image",mimeType:"image/png",data:png}]);
        const artifact = d.core.thread(threadId)!.record.artifacts!.at(-1)!;
        assert.equal(artifact.name,"theme-preview.png");
        assert.equal(artifact.inlinePreview,true);
      } else assert.deepEqual(JSON.parse(response.content[0].text),{selected:"dark",themes:["dark"]});
    }
    const file = '{"name":"Harbor","colors":{}}';
    fs.writeFileSync(path.join(home,"theme.json"),file);
    const start = c.messages.length;
    const importing = browser("import_theme", {path:"theme.json"});
    const request = await until(() => c.messages.slice(start).find(m => m.type === "request" && m.method === "theme/call"));
    assert.ok(request.type === "request");
    assert.equal((request.params as any).json,file);
    assert.equal((request.params as any).overwrite,false);
    c.sendRaw(encodeMessageFrame(encodeMessage({type:"response",id:request.id,result:{themes:["Harbor"],selected:"system"}})));
    assert.equal((await importing).result.isError,undefined);
    fs.truncateSync(path.join(home,"theme.json"),16385);
    for (const invalid of [{path:"theme.json"},{json:file,overwrite:"yes"},{path:"../theme.json"},{json:file,path:"theme.json"}]) {
      assert.equal((await browser("import_theme",invalid)).result.isError,true);
    }
    // Malformed actions never reach the window, and a tool cannot name another thread.
    for (const [name, args] of [
      ["browser_open", {}], ["browser_navigate", { tab: "a" }], ["browser_navigate", { tab: "a", url: "x", history: "back" }],
      ["browser_navigate", { tab: "a", history: "sideways" }], ["browser_click", { tab: "a" }], ["browser_click", { tab: "a", x: 1 }],
      ["browser_click", { tab: "a", ref: "1", selector: "b" }], ["browser_type", { tab: "a" }], ["browser_press", { tab: "a", key: "" }],
      ["browser_eval", { tab: "a", expression: "1", threadId: "other" }],
      ["browser_click", { tab: "a", x: 1, y: 1, count: 4 }], ["browser_click", { tab: "a", x: 1, y: 1, button: "fourth" }],
      ["browser_click", { tab: "a", ref: "e1", observation: "o1" }], ["browser_click", { tab: "a", x: 1, y: 1, modifiers: ["hyper"] }],
      ["browser_move", { tab: "a", x: 1 }], ["browser_move", { tab: "a", x: -1, y: 1 }], ["browser_scroll", { tab: "a", x: 1, y: 1 }],
      ["browser_drag", { tab: "a", path: [{ x: 1, y: 1 }] }], ["browser_drag", { tab: "a", path: [{ x: 1, y: 1 }, { x: 2 }] }],
      ["browser_screenshot", { tab: "a", format: "gif" }],
    ] as const) {
      const start = c.messages.length;
      const r = await browser(name, args);
      assert.equal(r.result.isError, true, name + JSON.stringify(args));
      assert.ok(!c.messages.slice(start).some(m => m.type === "request" && m.method === "browser/call"));
    }
    // A wait cut off by the harness consumes nothing.
    const w = mcp.request("tools/call", { name: "wait", arguments: { timeoutSecs: 1 }, _meta: { threadId: native } });
    const r = await w;
    assert.match(r.result.content[0].text, /Nothing yet|no running turn|The turn ended|Nothing/);
  } finally {
    await mcp?.close();
    await c.close();
    await d.stop("test");
    await until(() => true);
    fs.rmSync(home, { recursive: true, force: true });
  }
});
}

test("the same MCP bridge reconnects after hirdd drops it, and repeats only the query", { skip: process.platform === "win32" }, async () => {
  const home = tmpHome("ymb-restart-");
  const socketPath = path.join(home, "hirdd.sock");
  const calls: Array<[number, string]> = [];
  const bindings: string[] = [];
  let connections = 0;
  const server = net.createServer((socket) => {
    const generation = ++connections;
    let buffer = "";
    socket.setEncoding("utf8");
    socket.on("data", (data: string) => {
      buffer += data;
      let end: number;
      while ((end = buffer.indexOf("\n")) >= 0) {
        const message = JSON.parse(buffer.slice(0, end).replace(/^YMCP/, ""));
        buffer = buffer.slice(end + 1);
        if (message.t === "hello") bindings.push(message.ticket);
        if (message.t !== "call") continue;
        calls.push([generation, message.tool]);
        if (generation === 1) {
          if (calls.length === 2) socket.end('{"t":"result"');
        } else {
          socket.write(`${JSON.stringify({ t: "result", id: message.id, text: "reconnected", isError: false })}\n`);
        }
      }
    });
  });
  server.listen(socketPath);
  await once(server, "listening");
  const mcp = new McpProcess({ ...process.env, HIRD_MCP_TICKET: "test-ticket", HIRD_SOCKET: socketPath }, [SMALL]);
  try {
    const read = mcp.request("tools/call", { name: "list_threads", arguments: { scope: "project" } });
    const send = mcp.request("tools/call", { name: "send_message", arguments: {} });
    assert.match((await send).result.content[0].text, /outcome is unknown/);
    assert.equal((await read).result.content[0].text, "reconnected");
    assert.deepEqual(calls, [[1, "list_threads"], [1, "send_message"], [2, "list_threads"]]);
    assert.deepEqual(bindings, ["test-ticket", "test-ticket"]);
  } finally {
    await mcp.close();
    await new Promise<void>((resolve) => server.close(() => resolve()));
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("a foreground question reattaches over the same stdio session after hirdd restarts", async () => {
  const home = tmpHome("ymb-question-");
  const entry = path.join(home, "disabled-autostart.mjs");
  // The test restarts hirdd in-process and supplies the fake harness's surviving turn.
  fs.writeFileSync(entry, "");
  const start = () => startDaemon(home, { mesh: { tickMs: 0 } });
  let d = await start();
  let c = await client(d);
  let mcp: McpProcess | undefined;
  let stopOriginalTurn: (() => Promise<void>) | undefined;
  try {
    const { threadId, turnId } = await startThread(c, "/fake sleep 30000", { cwd: home });
    const rt = d.core.thread(threadId)!;
    const native = rt.record.native;
    const fake = fakeOf(d);
    const att = fake.meshAttachment(native)!;
    const stdio = att.stdio();
    mcp = new McpProcess({ ...process.env, ...stdio.env, HIRD_MCP_QUESTIONS: "1", HIRD_DAEMON_ENTRY: entry }, [SMALL]);
    const tools = (await mcp.request("tools/list", {})).result.tools;
    assert.deepEqual(tools.map((tool: { name: string }) => tool.name), ["ask_user_questions"]);
    let settled = false;
    const answer = mcp.request("tools/call", { name: "ask_user_questions", _meta: { threadId: native }, arguments: {
      questions: [{ question: "Continue?", header: "Continue", multiSelect: false, options: [
        { label: "Yes", description: "Continue." }, { label: "No", description: "Stop." },
      ] }],
    } }).then(result => { settled = true; return result; });
    const pending = await until(async () => (await kinds(c, threadId, "request"))[0]);
    assert.equal(settled, false);

    // Stop the bridge's daemon underneath it while the harness stays alive.
    // Keep the fake harness from simulating a turn end on daemon disposal.
    const disposeHarness = fake.dispose.bind(fake);
    fake.dispose = async () => {};
    stopOriginalTurn = disposeHarness;
    await c.close();
    await d.stop("replace");
    fs.writeFileSync(path.join(fake.options.storeDir, "survivors.json"), JSON.stringify([{ native, turnId }]));
    d = await start();
    c = await client(d);
    assert.equal(d.core.thread(threadId)!.activeTurn, turnId);
    assert.deepEqual((await kinds(c, threadId, "request")).map(i => [i.requestId, i.state]), [[pending.requestId, "pending"]]);
    assert.equal(settled, false);

    const reply = { opId: opId(), threadId, requestId: pending.requestId,
      response: { requestKind: "question", answers: { q1: { other: "After the break" } } } };
    try {
      await c.request("request/respond", reply);
    } catch (error) {
      // The window can submit before the independently reconnecting bridge.
      // The same call still gets the answer without a second submission.
      assert.equal((error as { code?: string }).code, "question_pending");
    }
    assert.equal((await answer).result.content[0].text, '{"answers":{"Continue?":"After the break"}}');
    const current = d.core.thread(threadId)!;
    await until(() => current.requests.get(pending.requestId)?.state === "resolved", "the live stdio receipt");
    assert.equal(fs.readdirSync(current.dir).filter(name => name.endsWith(".ack")).length, 1);
    await c.request("request/respond", reply);
    assert.equal((await kinds(c, threadId, "request")).length, 1);
    assert.equal(d.core.thread(threadId)!.userQueue.length, 0);
    fakeOf(d).finishSurvivor(native, "finished");
    await untilIdle(d, threadId);
  } finally {
    await stopOriginalTurn?.();
    await mcp?.close();
    await c.close();
    await d.stop("test");
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("catalog writes send the proposed content once and submit only after the user chooses Apply", async (t) => {
  if (!fs.existsSync(SMALL)) return t.skip("the small MCP bundle is not built");
  const home = tmpHome("ymb-catalog-");
  const d = await startDaemon(home, { mesh: { tickMs: 0 } });
  const c = await client(d);
  let mcp: McpProcess | undefined;
  try {
    const { threadId } = await startThread(c, "/fake sleep 30000", { cwd: home });
    const att = fakeOf(d).meshAttachment(d.core.thread(threadId)!.record.native)!;
    await c.request("mesh/roster", { selfId: "target", selfName: "test", targets: [] });
    mcp = new McpProcess({ ...process.env, ...att.stdio().env }, [SMALL]);
    const peerRequest = async (method: string, from: number) => {
      const req = await until(() => c.messages.slice(from).find(m => m.type === "request" && m.method === method));
      assert.ok(req.type === "request");
      return req;
    };
    const reply = (id: string | number, result: unknown) =>
      c.sendRaw(encodeMessageFrame(encodeMessage({ type: "response", id, result })));
    for (const approved of [false, true]) {
      const start = c.messages.length;
      const call: Promise<{ result: { isError?: boolean; content: Array<{ text: string }> } }> = mcp.request("tools/call", { name: "create_skill", arguments: {
        id: "hird.notes", description: "Notes workflow", markdown: "# Notes",
      } });
      reply((await peerRequest("catalog/skills", start)).id, { skills: [] });
      const proposal = await peerRequest("catalog/skill/change", start);
      const params = proposal.params as { opId: string; threadId: string; requestId: string; edit: unknown };
      assert.equal(params.threadId, threadId);
      assert.deepEqual(params.edit, { id: "hird.notes", description: "Notes workflow",
        markdown: "# Notes", automatic: null, previousRevision: null });
      const afterProposal = c.messages.length;
      const label = "Create hird.notes";
      reply(proposal.id, { confirmation: label, revision: null });
      await until(async () => (await kinds(c, threadId, "request")).find(i => i.requestId === params.requestId));
      assert.ok(!c.messages.slice(afterProposal).some(m => m.type === "request" && m.method === "catalog/skill/change"));
      await c.request("request/respond", { opId: opId(), threadId, requestId: params.requestId,
        response: { requestKind: "question", answers: { q1: { selected: [approved ? label : "Cancel"] } } } });
      if (approved) {
        const commit = await peerRequest("catalog/skill/change", afterProposal);
        assert.deepEqual(commit.params, { ...params, edit: null });
        reply(commit.id, { confirmation: null, revision: params.opId });
        const { result } = await call;
        assert.equal(result.isError, undefined);
        assert.equal(JSON.parse(result.content[0]!.text).revision, params.opId);
      } else {
        const { result } = await call;
        assert.equal(result.isError, true);
        assert.ok(!c.messages.slice(afterProposal).some(m => m.type === "request" && m.method === "catalog/skill/change"));
      }
    }
  } finally {
    await mcp?.close();
    await c.close();
    await d.stop("replace");
    fs.rmSync(home, { recursive: true, force: true });
  }
});
