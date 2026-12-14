// The built bundle, end to end: `hirdd connect` over stdio starts the daemon detached,
// initializes, and runs turns against the fake provider. Real crashes (SIGKILL) test the
// outcome_unknown and request-unknown windows.

import { test } from "node:test";
import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as path from "node:path";
import { spawn, type ChildProcess } from "node:child_process";
import { fileURLToPath } from "node:url";
import { FrameDecoder, encodeMessageFrame } from "../src/protocol/frame.js";
import { decodeMessage, encodeMessage, type Message } from "../src/protocol/rpc.js";
import { STATE_FORMAT } from "../src/session/daemon.js";
import { tmpHome, until, text } from "./helpers.js";

const here = path.dirname(fileURLToPath(import.meta.url));
const BUNDLE = path.resolve(here, "../../hirdd.mjs");

class StdioClient {
  messages: Message[] = [];
  private decoder = new FrameDecoder();
  private id = 1;
  exited = false;
  constructor(readonly child: ChildProcess) {
    child.stdout!.on("data", (chunk: Buffer) => {
      for (const f of this.decoder.decode(chunk)) if (f.kind === "message") this.messages.push(decodeMessage(f.payload));
    });
    child.on("exit", () => (this.exited = true));
  }
  static spawn(home: string): StdioClient {
    const child = spawn(process.execPath, ["--no-turbofan", BUNDLE, "connect"], {
      env: { ...process.env, HIRD_HOME: home, HIRD_FAKE_PROVIDER: "1", HIRD_CODEX_PROVIDER: "0", HIRD_CLAUDE_PROVIDER: "0", HIRD_AGY_PROVIDER: "0", TMPDIR: path.join(home, "tmp"), HIRD_IDLE_TIMEOUT_MS: "0" },
      stdio: ["pipe", "pipe", "inherit"],
    });
    return new StdioClient(child);
  }
  async request(method: string, params: unknown = {}): Promise<any> {
    const id = this.id++;
    this.child.stdin!.write(encodeMessageFrame(encodeMessage({ type: "request", id, method, params })));
    const m = await until(() => this.messages.find((x) => (x.type === "response" || x.type === "error") && x.id === id), `${method} answer`, 15000);
    if (m.type === "error") throw Object.assign(new Error(m.error.message), { code: m.error.code });
    return (m as any).result;
  }
  events(): any[] {
    return this.messages.filter((m) => m.type === "notification" && m.method === "thread/event").map((m) => (m as any).params);
  }
  async turnDone(turnId: string): Promise<any> {
    return until(() => this.events().find((e) => e.event.type === "turnCompleted" && e.event.turnId === turnId), "turn done", 15000);
  }
  async close(): Promise<void> {
    this.child.stdin!.end();
    await until(() => this.exited, "bridge exit", 5000);
  }
}

const init = { protocol: { min: 1, max: 1 }, client: { name: "hird-e2e", version: "0.0.0", id: "c_e2e", host: "e2e" } };

test("the stdio bridge waits beyond its ordinary deadline for a legacy handover", async (t) => {
  const home = tmpHome("hirdd-legacy-handover-");
  const run = path.join(home, "run");
  const pidFile = path.join(run, "hirdd.pid");
  fs.mkdirSync(run);
  // Simulate the old process closing its listener before releasing its journal files.
  // Using this test process's PID lets it remain alive after removing the legacy marker.
  fs.writeFileSync(pidFile, `${process.pid}\n`);
  const child = spawn(process.execPath, ["--no-turbofan", BUNDLE, "connect"], {
    env: { ...process.env, HIRD_HOME: home, HIRD_SOCKET: "", HIRD_FAKE_PROVIDER: "1",
      HIRD_CODEX_PROVIDER: "0", HIRD_CLAUDE_PROVIDER: "0", HIRD_AGY_PROVIDER: "0", HIRD_IDLE_TIMEOUT_MS: "1000" },
    stdio: ["pipe", "pipe", "pipe"],
  });
  const c = new StdioClient(child);
  let stderr = "";
  child.stderr!.setEncoding("utf8").on("data", (chunk: string) => { stderr += chunk; });
  t.after(async () => {
    // The fake predecessor is this process; never signal it.
    if (fs.existsSync(pidFile) && Number(fs.readFileSync(pidFile, "utf8")) === process.pid) {
      fs.unlinkSync(pidFile);
    }
    if (!c.exited) {
      child.stdin!.end();
      await until(() => c.exited, "bridge exit", 10_000);
    }
    if (fs.existsSync(pidFile)) {
      const pid = Number(fs.readFileSync(pidFile, "utf8"));
      assert.notEqual(pid, process.pid);
      try { process.kill(pid, "SIGTERM"); }
      catch (error) { if ((error as NodeJS.ErrnoException).code !== "ESRCH") throw error; }
      await until(() => !fs.existsSync(pidFile), "test daemon claim release");
    }
    fs.rmSync(home, { recursive: true, force: true });
  });
  await until(() => stderr.includes("hirdd startup waiting for previous writer"), "legacy writer wait");
  // Exceed the ordinary 15-second bridge startup window, then finish the old writer.
  await new Promise((resolve) => setTimeout(resolve, 16_000));
  assert.equal(c.exited, false, stderr);
  assert.equal(Number(fs.readFileSync(pidFile, "utf8")), process.pid);
  fs.unlinkSync(pidFile);
  const hello = await c.request("initialize", init);
  assert.equal(hello.daemon.stateFormat, STATE_FORMAT);
  assert.notEqual(Number(fs.readFileSync(pidFile, "utf8")), process.pid);
  await c.close();
});

test("a detached daemon crash is recorded after its original bridge exits", { skip: process.platform === "win32" }, async (t) => {
  const home = tmpHome("hirdd-detached-crash-");
  fs.mkdirSync(path.join(home, "tmp"));
  const bridge = StdioClient.spawn(home);
  const pidFile = path.join(home, "run", "hirdd.pid");
  let killed = false;
  t.after(async () => {
    if (!bridge.exited) await bridge.close();
    if (!killed && fs.existsSync(pidFile)) {
      process.kill(Number(fs.readFileSync(pidFile, "utf8")), "SIGTERM");
      await until(() => !fs.existsSync(pidFile), "test daemon claim release");
    }
    fs.rmSync(home, { recursive: true, force: true });
  });
  await bridge.request("initialize", init);
  const pid = Number(fs.readFileSync(pidFile, "utf8"));
  assert.ok(Number.isSafeInteger(pid) && pid > 1 && pid !== process.pid);
  await bridge.close();
  process.kill(pid, "SIGKILL");
  killed = true;
  const log = path.join(home, "logs", "hirdd-crashes.log");
  const record = await until(() => {
    if (!fs.existsSync(log)) return;
    const line = fs.readFileSync(log, "utf8");
    if (line.endsWith("\n")) return JSON.parse(line);
  }, "crash record");
  assert.equal(record.pid, pid);
  assert.equal(record.signal, "SIGKILL");
});

test("hirdd connect over stdio: starts the daemon, initializes, and completes a turn", async (t) => {
  assert.ok(fs.existsSync(BUNDLE), "npm run build first");
  const home = tmpHome("hirdd-e2e-");
  fs.mkdirSync(path.join(home, "tmp"));
  const pidFile = path.join(home, "run", "hirdd.pid");
  const bridges: StdioClient[] = [];
  t.after(async () => {
    for (const bridge of bridges) if (!bridge.exited) await bridge.close();
    if (fs.existsSync(pidFile)) {
      const pid = Number(fs.readFileSync(pidFile, "utf8"));
      assert.ok(Number.isSafeInteger(pid) && pid > 1, "test daemon PID is invalid");
      try { process.kill(pid, "SIGTERM"); }
      catch (error) { if ((error as NodeJS.ErrnoException).code !== "ESRCH") throw error; }
      await until(() => !fs.existsSync(pidFile), "test daemon claim release");
    }
    fs.rmSync(home, { recursive: true, force: true });
  });
  const c = StdioClient.spawn(home);
  bridges.push(c);
  const hello = await c.request("initialize", init);
  assert.equal(hello.protocol.agreed, 1);
  assert.equal(typeof hello.schemaHash, "string");
  assert.equal(hello.daemon.stateFormat, STATE_FORMAT);
  assert.ok(hello.target.hostname && hello.target.user && hello.target.home);
  const providers = await c.request("provider/list");
  const fake = providers.providers.find((p: any) => p.kind === "fake");
  assert.equal(fake.status, "ready");
  assert.ok(fake.models.every((m: any) => m.id.startsWith("fake-")));
  const started = await c.request("thread/start", { opId: "e2e-1", instance: fake.instance, cwd: home, input: text("/fake reason hmm\n/fake say Hello from the bundle") });
  await c.request("thread/subscribe", { threadId: started.threadId, epoch: 1, afterSeq: 0 });
  const done = await c.turnDone(started.turnId);
  assert.equal(done.event.status, "completed");
  const page = await c.request("thread/read", { threadId: started.threadId });
  assert.equal(page.items[0].text, "Hello from the bundle");
  await c.close();
  // The daemon outlives the bridge; a second bridge attaches to the same one.
  const c2 = StdioClient.spawn(home);
  bridges.push(c2);
  await c2.request("initialize", init);
  const status = await c2.request("daemon/status");
  assert.equal(status.busy.attachedClients, 1);
  const sync = await c2.request("thread/sync", {});
  assert.ok(sync.changed.some((s: any) => s.id === started.threadId && s.originKind === "hird"));
  assert.equal((await c2.request("daemon/handover", { when: "now" })).state, "exiting");
  await until(() => c2.exited, "the bridge to end with the daemon");
  const endpoint = process.platform === "win32" ? "hirdd.pid" : "hirdd.sock";
  await until(() => !fs.existsSync(path.join(home, "run", endpoint)), "the daemon endpoint to be released");
});

test("killed between handing a turn over and recording it: outcome_unknown, never re-sent", async () => {
  const home = tmpHome("hirdd-e2e-");
  fs.mkdirSync(path.join(home, "tmp"));
  const c = StdioClient.spawn(home);
  await c.request("initialize", init);
  const t = await c.request("thread/start", { opId: "e2e-t", instance: "pi_fake", cwd: home, input: text("/fake say one") });
  await c.request("thread/subscribe", { threadId: t.threadId, epoch: 1, afterSeq: 0 });
  await c.turnDone(t.turnId);
  // The fake harness accepts the turn, then kills the daemon (SIGKILL) before it records it.
  const params = { opId: "e2e-crash", threadId: t.threadId, input: text("/fake crash\n/fake say two") };
  void c.request("turn/start", params).catch(() => {});
  await until(() => c.exited, "the bridge to lose the daemon");
  const c2 = StdioClient.spawn(home); // starts a fresh daemon
  await c2.request("initialize", init);
  await assert.rejects(c2.request("turn/start", params), (e: any) => e.code === "outcome_unknown");
  await assert.rejects(c2.request("turn/start", params), (e: any) => e.code === "outcome_unknown");
  // The interrupted turn is shown as such, not left running.
  const sync = await c2.request("thread/sync", {});
  assert.equal(sync.changed.find((s: any) => s.id === t.threadId).state, "idle");
  await c2.request("daemon/handover", { when: "now" });
  await until(() => c2.exited, "exit");
});

test("killed between handing an answer over and its confirmation: the request is unknown", async () => {
  const home = tmpHome("hirdd-e2e-");
  fs.mkdirSync(path.join(home, "tmp"));
  const c = StdioClient.spawn(home);
  await c.request("initialize", init);
  const t = await c.request("thread/start", { opId: "e2e-q", instance: "pi_fake", cwd: home, input: text("/fake crash-on-answer\n/fake approve make deploy") });
  await c.request("thread/subscribe", { threadId: t.threadId, epoch: 1, afterSeq: 0 });
  const raised = await until(() => c.events().find((e) => e.event.type === "itemStarted" && e.event.item.kind === "request"), "request", 15000);
  void c.request("request/respond", { opId: "e2e-a", threadId: t.threadId, requestId: raised.event.item.requestId, response: { requestKind: "approval", decision: "allow" } }).catch(() => {});
  await until(() => c.exited, "the daemon to die");
  const c2 = StdioClient.spawn(home);
  await c2.request("initialize", init);
  const page = await c2.request("thread/read", { threadId: t.threadId });
  const req = page.items.find((i: any) => i.kind === "request");
  assert.equal(req.state, "unknown");
  await c2.request("daemon/handover", { when: "now" });
  await until(() => c2.exited, "exit");
});
