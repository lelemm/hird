import assert from "node:assert/strict";
import { EventEmitter } from "node:events";
import fs from "node:fs";
import path from "node:path";
import { createInterface } from "node:readline";
import { PassThrough } from "node:stream";
import { test } from "node:test";
import { query, type SpawnedProcess } from "@anthropic-ai/claude-agent-sdk";
import { CodexConnection } from "../src/providers/codex/rpc.js";
import { ClaudeStdoutInput, decodeCharge, DecodeBudget } from "../src/providers/ingress-byte-stream.js";
import { FakeCodex } from "./fixtures/codex/fake-codex.js";
import { tmpHome, until } from "./helpers.js";

test("Codex reserves decode workspace before emitting the next provider carrier", async () => {
  const home = tmpHome("codex-wire-credit-");
  const fake = await FakeCodex.start(path.join(home, "codex.sock"));
  const budget = new DecodeBudget(decodeCharge(8192));
  let conn: CodexConnection | undefined;
  let release: (() => void) | undefined;
  try {
    fake.handlers.set("initialize", () => ({ codexHome: home }));
    fake.handlers.set("fixture/barrier", () => ({ success: true }));
    conn = await CodexConnection.open(fake.socket, undefined, undefined, budget);
    await conn.initialize({ name: "fixture", title: null, version: "1" }, {});
    const seen: string[] = [];
    conn.notifications.on(({ method }) => { seen.push(method); });
    release = await budget.reserve(8192, new AbortController().signal);
    fake.push({ method: "fixture/first", params: { body: "x".repeat(1024) } });
    await until(() => budget.progress.blocked === 1, "the next carrier to wait for decoder space");
    assert.equal(seen.length, 0);
    const progress = conn.request("fixture/barrier");
    release();
    assert.deepEqual(await progress, { success: true });
    assert.deepEqual([...seen], ["fixture/first"]);
    assert.ok(budget.progress.peak <= decodeCharge(8192));

    release = await budget.reserve(8192, new AbortController().signal);
    fake.push({ method: "fixture/second", params: { body: "x".repeat(1024) } });
    await until(() => budget.progress.blocked === 1);
    await assert.rejects(conn.request("fixture/barrier", {}, 25), /no reply from Codex/);
    assert.deepEqual([...seen], ["fixture/first"]);
    release();
    await until(() => seen.includes("fixture/second"));
    assert.deepEqual(await conn.request("fixture/barrier"), { success: true });
  } finally {
    release?.();
    conn?.close();
    await fake.close();
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("the installed Claude SDK keeps stdout charged while two permission callbacks wait", async () => {
  const home = tmpHome("claude-wire-credit-");
  const budget = new DecodeBudget(decodeCharge(16 * 1024));
  const stdout = new PassThrough({ highWaterMark: 1024 });
  const stdin = new PassThrough();
  const wire = createInterface({ input: stdin });
  const gate = new ClaudeStdoutInput(stdout, budget, 64 * 1024, async () => {});
  const write = (frame: unknown) => stdout.write(`${JSON.stringify(frame)}\n`);
  let release!: () => void;
  const permissionBarrier = new Promise<void>((done) => { release = done; });
  let endInput!: () => void;
  const inputFinished = new Promise<void>((done) => { endInput = done; });
  const answers: string[] = [];
  const invoked: string[] = [];
  const emitter = new EventEmitter();
  const child: SpawnedProcess = Object.assign(emitter, {
    stdin, stdout: gate.stream, killed: false, exitCode: null as number | null,
    kill() {
      if (this.killed) return false;
      this.killed = true;
      this.exitCode = 0;
      stdout.end();
      emitter.emit("exit", 0, null);
      return true;
    },
  });
  wire.on("line", (line) => {
    const frame = JSON.parse(line);
    if (frame.type === "control_request" && frame.request.subtype === "initialize") {
      write({ type: "control_response", response: { subtype: "success", request_id: frame.request_id,
        response: { commands: [], agents: [], models: [], account: {} } } });
    }
    if (frame.type === "control_response" && frame.response.request_id.startsWith("ask-")) {
      answers.push(frame.response.request_id);
    }
  });
  const session = query({
    prompt: { async *[Symbol.asyncIterator]() { await inputFinished; } },
    options: {
      cwd: home, settingSources: [], spawnClaudeCodeProcess: () => child,
      canUseTool: async (_tool, _input, opts) => {
        invoked.push(opts.toolUseID);
        await permissionBarrier;
        return { behavior: "deny", message: "isolated probe" };
      },
    },
  });
  try {
    await session.initializationResult();
    for (let n = 0; n < 5; n++) write({
      type: "system", subtype: "fixture", uuid: String(n), session_id: "fixture", body: "x".repeat(160),
    });
    for (const id of ["ask-first", "ask-second"]) write({
      type: "control_request", request_id: id,
      request: { subtype: "can_use_tool", tool_name: "Read", input: { file_path: "/unused" }, tool_use_id: id },
    });
    await until(() => invoked.length === 2);
    assert.equal(answers.length, 0);
    assert.ok(budget.progress.bytes > 0);
    for (let n = 0; n < 5; n++) {
      const received = await session.next();
      assert.ok(received.value && received.value.type === "system");
      gate.consumed(received.value.type);
    }
    release();
    await until(() => answers.length === 2);
    await until(() => budget.progress.bytes === 0);
    assert.deepEqual([...answers].sort(), ["ask-first", "ask-second"]);
  } finally {
    release();
    endInput();
    session.close();
    wire.close();
    child.kill("SIGTERM");
    gate.close();
    fs.rmSync(home, { recursive: true, force: true });
  }
});
