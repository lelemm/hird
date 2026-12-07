// /btw for Claude threads (docs/plan/btw.md): the guarded native side question on a private
// snapshot. Stubs stand in for the Agent SDK; no `claude` runs.

import { after, test } from "node:test";
import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import type { Options, SDKMessage, SDKUserMessage, SessionMessage } from "@anthropic-ai/claude-agent-sdk";
import { ClaudeProvider } from "../src/providers/claude/index.js";
import type { ClaudeCli, ClaudeSdk, SdkQuery } from "../src/providers/claude/sdk.js";
import { openClaudeSideChat, readSideChatPolicy, sideChatSupported, SIDE_CHAT_HOOKS, SIDE_CHAT_MANAGED, SIDE_CHAT_UNSUPPORTED, SIDE_CHAT_UNVERIFIED, type SideChatPolicy } from "../src/providers/claude/sidechat.js";
import { SideChatRefused } from "../src/providers/types.js";

type History = Array<{ question: string; response: string }>;
type Ask = { question: string; history: History; signal: AbortSignal; resolve(v: { response: string } | null): void; reject(e: Error): void };

/** A query that takes side questions; `plain` leaves the runtime-only methods out. */
class SideQuery {
  readonly users: SDKUserMessage[] = [];
  readonly asks: Ask[] = [];
  readonly calls: string[] = [];
  hooks: unknown = { events: [], hooks: [], policy: { disabledByPolicy: false, policyHookCount: 0 } };
  settings: unknown = { sources: [{ source: "flagSettings", settings: { disableAllHooks: true } }] };
  getSettings?: () => Promise<unknown>;
  closed = false;
  private endStream: ((failure?: Error) => void) | null = null;
  private readonly stream: Promise<void>;
  askSideQuestion?: (question: string, o?: { history?: History; signal?: AbortSignal }) => Promise<{ response: string } | null>;
  getHooksListing?: () => Promise<unknown>;

  constructor(readonly options: Options, prompt: AsyncIterable<SDKUserMessage>, plain = false) {
    this.stream = new Promise<void>((resolve, reject) => {
      this.endStream = (failure) => (failure ? reject(failure) : resolve());
    });
    void (async () => {
      for await (const u of prompt) this.users.push(u);
    })();
    if (plain) return;
    this.getHooksListing = async () => {
      this.calls.push("getHooksListing");
      return this.hooks;
    };
    this.getSettings = async () => {
      this.calls.push("getSettings");
      return this.settings;
    };
    this.askSideQuestion = (question, o) => new Promise((resolve, reject) => {
      const signal = o?.signal ?? new AbortController().signal;
      const abort = () => reject(Object.assign(new Error("aborted"), { name: "AbortError" }));
      if (signal.aborted) return abort();
      signal.addEventListener("abort", abort, { once: true });
      this.asks.push({ question, history: (o?.history ?? []).map((h) => ({ ...h })), signal, resolve, reject });
    });
  }

  async nextAsk(n: number): Promise<Ask> {
    while (this.asks.length < n) await new Promise((r) => setImmediate(r));
    return this.asks[n - 1]!;
  }
  crash(message: string): void {
    this.endStream?.(new Error(message));
  }
  async *[Symbol.asyncIterator](): AsyncIterator<SDKMessage> {
    await this.stream;
  }
  async interrupt(): Promise<void> { this.calls.push("interrupt"); }
  async setModel(): Promise<void> { this.calls.push("setModel"); }
  async setPermissionMode(): Promise<void> { this.calls.push("setPermissionMode"); }
  async applyFlagSettings(): Promise<void> { this.calls.push("applyFlagSettings"); }
  async supportedModels() { return []; }
  async accountInfo() { return {}; }
  async initializationResult() { return { claude_code_version: "stub" }; }
  close(): void {
    this.closed = true;
    this.endStream?.();
  }
}

class SideSdk {
  readonly queries: SideQuery[] = [];
  messages: Record<string, SessionMessage[]> = {};
  plain = false;
  hooks: unknown = undefined;
  settings: unknown = undefined;
  readonly storeCalls: string[] = [];
  query(params: { prompt: AsyncIterable<SDKUserMessage>; options: Options }): SdkQuery {
    const q = new SideQuery(params.options, params.prompt, this.plain);
    if (this.hooks !== undefined) q.hooks = this.hooks;
    if (this.settings !== undefined) q.settings = this.settings;
    this.queries.push(q);
    return q as unknown as SdkQuery;
  }
  async getSessionMessages(id: string) { return this.messages[id] ?? []; }
  async getSessionInfo() { return undefined; }
  async listSessions() { return []; }
  async listSubagents() { return []; }
  async getSubagentMessages() { return []; }
  async forkSession(): Promise<never> { this.storeCalls.push("forkSession"); throw new Error("a side chat never forks a stored session"); }
  async renameSession() { this.storeCalls.push("renameSession"); }
  async archiveSession() { this.storeCalls.push("archiveSession"); }
  async unarchiveSession() { this.storeCalls.push("unarchiveSession"); }
  async deleteSession() { this.storeCalls.push("deleteSession"); }
}

const base = { sessionId: "source", resumeSessionAt: "a1", cwd: "/work", model: "m1", executable: "/bin/claude", env: {}, preflight: ["clear"] as SideChatPolicy[], log: () => {} };
const CHECKS = ["getHooksListing", "getSettings", "getHooksListing"];
const refused = (text: string) => (e: unknown) => e instanceof SideChatRefused && e.message === text;
const sdkOf = (s: SideSdk) => s as unknown as ClaudeSdk;
const never = () => new AbortController().signal;

test("the snapshot is a private fork at the cut, with no tools, hooks, settings, servers or storage", async () => {
  const sdk = new SideSdk();
  const chat = await openClaudeSideChat(sdkOf(sdk), base);
  const q = sdk.queries[0]!;
  const o = q.options;
  assert.equal(o.resume, "source");
  assert.equal(o.forkSession, true);
  assert.equal(o.resumeSessionAt, "a1");
  assert.equal(o.persistSession, false);
  assert.equal(o.sessionId, undefined);
  assert.deepEqual(o.tools, []);
  assert.deepEqual(o.settingSources, []);
  assert.deepEqual(o.settings, { disableAllHooks: true });
  assert.equal(o.strictMcpConfig, true);
  assert.equal(o.mcpServers, undefined);
  assert.equal(o.hooks, undefined);
  assert.equal(o.permissionMode, "dontAsk");
  assert.equal(o.model, "m1");
  assert.equal(o.cwd, "/work");
  const denied = await o.canUseTool!("Write", {}, { signal: never() } as never);
  assert.equal(denied?.behavior, "deny");
  // The policy and the hooks were read before anything was asked.
  assert.deepEqual(q.calls, CHECKS);
  assert.equal(q.asks.length, 0);
  await chat.close();
});

test("answers come from side questions only: no user turn is sent, and follow-ups carry this session's exchanges", async () => {
  const sdk = new SideSdk();
  const chat = await openClaudeSideChat(sdkOf(sdk), base);
  const q = sdk.queries[0]!;
  const first = chat.ask("what is the marker?", never());
  (await q.nextAsk(1)).resolve({ response: "ALPHA" });
  assert.equal(await first, "ALPHA");
  assert.deepEqual(q.asks[0]!.history, []);
  const second = chat.ask("and reversed?", never());
  const a2 = await q.nextAsk(2);
  assert.deepEqual(a2.history, [{ question: "what is the marker?", response: "ALPHA" }]);
  a2.resolve({ response: "AHPLA" });
  assert.equal(await second, "AHPLA");
  const third = chat.ask("again", never());
  const a3 = await q.nextAsk(3);
  assert.deepEqual(a3.history, [
    { question: "what is the marker?", response: "ALPHA" },
    { question: "and reversed?", response: "AHPLA" },
  ]);
  a3.resolve({ response: "ok" });
  await third;
  assert.equal(q.users.length, 0, "no normal user turn reaches the snapshot");
  assert.deepEqual(q.calls, CHECKS, "no interrupt, model, mode or settings change");
  await chat.close();
  assert.equal(q.closed, true);
});

test("Stop aborts the one side request, leaves the query alone and keeps the stopped exchange out of the history", async () => {
  const sdk = new SideSdk();
  const chat = await openClaudeSideChat(sdkOf(sdk), base);
  const q = sdk.queries[0]!;
  const stop = new AbortController();
  const asked = chat.ask("slow one", stop.signal);
  const a1 = await q.nextAsk(1);
  stop.abort();
  await assert.rejects(asked, { name: "AbortError" });
  assert.equal(a1.signal.aborted, true);
  assert.equal(q.closed, false);
  assert.ok(!q.calls.includes("interrupt"));
  // The session still answers, and the stopped question is not history.
  const next = chat.ask("after stop", never());
  const a2 = await q.nextAsk(2);
  assert.deepEqual(a2.history, []);
  a2.resolve({ response: "fine" });
  assert.equal(await next, "fine");
  // Already stopped before asking: nothing is sent.
  await assert.rejects(chat.ask("never sent", stop.signal), { name: "AbortError" });
  assert.equal(q.asks.length, 2);
  await chat.close();
});

test("an answer that arrives after Stop is dropped", async () => {
  const sdk = new SideSdk();
  const chat = await openClaudeSideChat(sdkOf(sdk), base);
  const q = sdk.queries[0]!;
  // A runtime that ignores the signal and answers anyway.
  q.askSideQuestion = (question, o) => new Promise((resolve, reject) => {
    q.asks.push({ question, history: [...(o?.history ?? [])], signal: o!.signal!, resolve, reject });
  });
  const stop = new AbortController();
  const asked = chat.ask("late", stop.signal);
  const a1 = await q.nextAsk(1);
  stop.abort();
  a1.resolve({ response: "too late" });
  await assert.rejects(asked, { name: "AbortError" });
  const next = chat.ask("next", never());
  assert.deepEqual((await q.nextAsk(2)).history, []);
  q.asks[1]!.resolve({ response: "x" });
  await next;
  await chat.close();
});

test("one question at a time; no answer and a failed request are errors, not history", async () => {
  const sdk = new SideSdk();
  const chat = await openClaudeSideChat(sdkOf(sdk), base);
  const q = sdk.queries[0]!;
  const first = chat.ask("one", never());
  await q.nextAsk(1);
  await assert.rejects(chat.ask("two", never()), /already answering/);
  q.asks[0]!.resolve(null);
  await assert.rejects(first, /no answer/);
  const failed = chat.ask("three", never());
  (await q.nextAsk(2)).reject(new Error("side_question refused"));
  await assert.rejects(failed, /side_question refused/);
  const ok = chat.ask("four", never());
  const a = await q.nextAsk(3);
  assert.deepEqual(a.history, []);
  a.resolve({ response: "yes" });
  assert.equal(await ok, "yes");
  await chat.close();
});

test("Close stops the running question, ends the process and refuses later questions", async () => {
  const sdk = new SideSdk();
  const chat = await openClaudeSideChat(sdkOf(sdk), base);
  const q = sdk.queries[0]!;
  const asked = chat.ask("running", never());
  const a1 = await q.nextAsk(1);
  await chat.close();
  await assert.rejects(asked, { name: "AbortError" });
  assert.equal(a1.signal.aborted, true);
  assert.equal(q.closed, true);
  await assert.rejects(chat.ask("later", never()), /closed/);
  await chat.close();
});

test("a snapshot process that dies fails the running and the next question", async () => {
  const sdk = new SideSdk();
  const chat = await openClaudeSideChat(sdkOf(sdk), base);
  const q = sdk.queries[0]!;
  const asked = chat.ask("running", never());
  await q.nextAsk(1);
  q.crash("exited with code 1");
  // The harness's own error text is not repeated.
  await assert.rejects(asked, (e: Error) => /process of this side chat failed$/.test(e.message));
  await assert.rejects(chat.ask("next", never()), /process of this side chat failed$/);
  await chat.close();
});

test("refused without the side question or the hooks listing: never a normal turn instead", async () => {
  const sdk = new SideSdk();
  sdk.plain = true;
  await assert.rejects(openClaudeSideChat(sdkOf(sdk), base), refused(SIDE_CHAT_UNSUPPORTED));
  const q = sdk.queries[0]!;
  assert.equal(q.closed, true);
  assert.equal(q.users.length, 0);
  assert.equal(sideChatSupported(q as unknown as SdkQuery), false);
  assert.equal(sideChatSupported(new SideQuery({}, (async function* () {})()) as unknown as SdkQuery), true);
});

test("refused when a hook would run, or when the hooks cannot be read", async () => {
  const sdk = new SideSdk();
  const policy = { policyHookCount: 0 };
  sdk.hooks = { policy, hooks: [
    { event: "PreToolUse", sourceLabel: "/secret/path/settings.json", commandText: "run-secret" },
    { event: "Stop", sourceLabel: "User settings", disabled: true },
  ] };
  // The refusal is fixed text: no hook, source or path of the machine.
  await assert.rejects(openClaudeSideChat(sdkOf(sdk), base), refused(SIDE_CHAT_HOOKS));
  assert.equal(sdk.queries[0]!.closed, true);
  assert.equal(sdk.queries[0]!.asks.length, 0);

  // Every listed hook is off: allowed.
  sdk.hooks = { policy, hooks: [{ event: "Stop", sourceLabel: "User settings", disabled: true }] };
  await (await openClaudeSideChat(sdkOf(sdk), base)).close();

  sdk.hooks = { events: [] };
  await assert.rejects(openClaudeSideChat(sdkOf(sdk), base), refused(SIDE_CHAT_UNVERIFIED));
  assert.equal(sdk.queries[2]!.closed, true);
  sdk.hooks = { policy };
  await assert.rejects(openClaudeSideChat(sdkOf(sdk), base), refused(SIDE_CHAT_UNVERIFIED));
  assert.equal(sdk.queries[3]!.closed, true);
});

test("the policy reading: clear only when Claude Code names its sources and none is managed", async () => {
  const q = (hooks: unknown, settings: unknown, plain = false) => {
    const query = new SideQuery({}, (async function* () {})(), plain);
    query.hooks = hooks;
    query.settings = settings;
    return query as unknown as SdkQuery;
  };
  const none = { policy: { policyHookCount: 0 }, hooks: [] };
  const flag = { sources: [{ source: "flagSettings" }, { source: "userSettings" }] };
  assert.equal(await readSideChatPolicy(q(none, flag)), "clear");
  assert.equal(await readSideChatPolicy(q(none, { sources: [] })), "clear");
  assert.equal(await readSideChatPolicy(q(none, { sources: [{ source: "flagSettings" }, { source: "policySettings" }] })), "managed");
  assert.equal(await readSideChatPolicy(q({ policy: { policyHookCount: 2 }, hooks: [] }, flag)), "managed");
  assert.equal(await readSideChatPolicy(q({ hooks: [] }, flag)), "unknown");
  assert.equal(await readSideChatPolicy(q(none, {})), "unknown");
  assert.equal(await readSideChatPolicy(q(none, { sources: [{}] })), "unknown");
  assert.equal(await readSideChatPolicy(q(none, flag, true)), "unknown");
  const failing = new SideQuery({}, (async function* () {})());
  failing.getSettings = async () => { throw new Error("control request failed"); };
  assert.equal(await readSideChatPolicy(failing as unknown as SdkQuery), "unknown");
  const silent = new SideQuery({}, (async function* () {})());
  silent.getHooksListing = () => new Promise(() => {});
  assert.equal(await readSideChatPolicy(silent as unknown as SdkQuery, 20), "unknown");
});

test("no snapshot process is started unless every earlier policy reading is clear", async () => {
  // A hook that cannot be turned off runs SessionStart as its process starts, so the
  // refusal has to come before `query()`.
  const sdk = new SideSdk();
  await assert.rejects(openClaudeSideChat(sdkOf(sdk), { ...base, preflight: [] }), refused(SIDE_CHAT_UNVERIFIED));
  await assert.rejects(openClaudeSideChat(sdkOf(sdk), { ...base, preflight: ["unknown"] }), refused(SIDE_CHAT_UNVERIFIED));
  await assert.rejects(openClaudeSideChat(sdkOf(sdk), { ...base, preflight: ["managed"] }), refused(SIDE_CHAT_MANAGED));
  await assert.rejects(openClaudeSideChat(sdkOf(sdk), { ...base, preflight: ["clear", "managed"] }), refused(SIDE_CHAT_MANAGED));
  assert.equal(sdk.queries.length, 0);
});

test("a snapshot that reports managed settings after all is refused before any question", async () => {
  const sdk = new SideSdk();
  sdk.settings = { sources: [{ source: "flagSettings" }, { source: "policySettings" }] };
  await assert.rejects(openClaudeSideChat(sdkOf(sdk), base), refused(SIDE_CHAT_MANAGED));
  assert.equal(sdk.queries[0]!.closed, true);
  assert.equal(sdk.queries[0]!.asks.length, 0);
  assert.equal(sdk.queries[0]!.users.length, 0);
});

test("a snapshot that does not start in time is closed", async () => {
  const sdk = new SideSdk();
  const original = sdk.query.bind(sdk);
  sdk.query = (params) => {
    const q = original(params) as unknown as SideQuery;
    q.initializationResult = () => new Promise(() => {});
    return q as unknown as SdkQuery;
  };
  await assert.rejects(openClaudeSideChat(sdkOf(sdk), { ...base, openTimeoutMs: 20 }), /did not start the side chat in time/);
  assert.equal(sdk.queries[0]!.closed, true);
});

// ── Through the provider ──────────────────────────────────────────────────────────────────

const tmpDirs: string[] = [];
after(() => {
  for (const d of tmpDirs) fs.rmSync(d, { recursive: true, force: true });
});

function provider(sdk: SideSdk): ClaudeProvider {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "hird-claude-sidechat-"));
  tmpDirs.push(dir);
  const cli: ClaudeCli = {
    version: async () => "stub",
    authStatus: async () => ({ loggedIn: true, configDirectory: "/home/user/.claude" }),
    agents: async () => [],
  };
  return new ClaudeProvider({ sdk: sdkOf(sdk), cli, executable: "/nonexistent/claude", env: {}, stateDir: path.join(dir, "state"), idleMs: 0, controlCacheMs: 0 });
}

function stored(): SessionMessage[] {
  const m = (type: "user" | "assistant", uuid: string, content: unknown): SessionMessage =>
    ({ type, uuid, session_id: "source", parent_tool_use_id: null, message: { role: type, content } }) as unknown as SessionMessage;
  return [
    m("user", "u1", "first"),
    m("assistant", "a1", [{ type: "tool_use", id: "t1", name: "Read", input: {} }]),
    m("user", "r1", [{ type: "tool_result", tool_use_id: "t1", content: "x" }]),
    m("assistant", "a1b", [{ type: "text", text: "done one" }]),
    m("user", "u2", "second"),
    m("assistant", "a2", [{ type: "text", text: "done two" }]),
  ];
}

test("openSideChat cuts at the end of the named completed turn and leaves the stored thread alone", async () => {
  const sdk = new SideSdk();
  sdk.messages.source = stored();
  const p = provider(sdk);
  try {
    // Before a probe has read the policy, nothing is started.
    await assert.rejects(p.openSideChat("source", { atTurn: "u1", cwd: "/work", model: "m1" }), refused(SIDE_CHAT_UNVERIFIED));
    assert.equal(sdk.queries.length, 0);
    const probe = await p.probe();
    assert.equal(probe.status, "ready", probe.statusMessage ?? "");
    assert.ok(probe.capabilities.includes("sideChat"));
    assert.ok((await p.effective("source")).capabilities?.includes("sideChat"));
    assert.equal(sdk.queries[0]!.users.length, 0);
    const chat = await p.openSideChat("source", { atTurn: "u1", cwd: "/work", model: "m1" });
    const q = sdk.queries.at(-1)!;
    assert.equal(q.options.resume, "source");
    assert.equal(q.options.resumeSessionAt, "a1b", "the turn's last message, past its tool result");
    assert.equal(q.options.forkSession, true);
    assert.equal(q.options.persistSession, false);
    assert.equal(q.options.cwd, "/work");
    assert.equal(q.options.model, "m1");
    const asked = chat.ask("q", never());
    (await q.nextAsk(1)).resolve({ response: "a" });
    assert.equal(await asked, "a");
    await chat.close();

    const last = await p.openSideChat("source", { atTurn: "u2", cwd: "/work", model: null });
    assert.equal(sdk.queries.at(-1)!.options.resumeSessionAt, "a2");
    assert.equal(sdk.queries.at(-1)!.options.model, undefined);
    await last.close();

    await assert.rejects(p.openSideChat("source", { atTurn: "nope", cwd: "/work", model: null }), /not in the stored conversation/);
    assert.deepEqual(sdk.storeCalls, [], "no fork, rename, archive or delete of a stored session");
  } finally {
    await p.dispose();
  }
});

test("not advertised, and refused before any process, where managed settings exist or cannot be ruled out", async () => {
  for (const [settings, plain, text] of [
    [{ sources: [{ source: "policySettings" }] }, false, SIDE_CHAT_MANAGED],
    [{}, false, SIDE_CHAT_UNVERIFIED],
    [undefined, true, SIDE_CHAT_UNVERIFIED],
  ] as const) {
    const sdk = new SideSdk();
    sdk.messages.source = stored();
    sdk.settings = settings;
    sdk.plain = plain;
    const p = provider(sdk);
    try {
      const probe = await p.probe();
      assert.equal(probe.status, "ready", probe.statusMessage ?? "");
      assert.ok(!probe.capabilities.includes("sideChat"));
      assert.ok(!(await p.effective("source")).capabilities?.includes("sideChat"));
      const started = sdk.queries.length;
      await assert.rejects(p.openSideChat("source", { atTurn: "u1", cwd: "/work", model: null }), refused(text));
      assert.equal(sdk.queries.length, started, "no snapshot process");
    } finally {
      await p.dispose();
    }
  }
});
