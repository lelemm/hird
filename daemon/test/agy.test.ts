// Unit and daemon-integration tests for the Antigravity (`agy acp`) provider.
// All tests use an in-memory FakeAcpClient seam and never touch a real `agy` binary.

import * as assert from "node:assert/strict";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { describe, it } from "node:test";
import type { Item } from "../src/protocol/generated/types.js";
import {
  ACP_ERR_AUTH_REQUIRED,
  AcpRpcError,
  type AcpClient,
  type AcpConfigOption,
  type AcpInitializeResult,
  type AcpServerRequest,
  type AcpSessionInfo,
  type AcpSessionOpenResult,
  type AcpSessionUpdate,
  type Exec,
} from "../src/providers/agy/acp.js";
import { AGY_KIND, AgyProvider, agyStoreKey } from "../src/providers/agy/index.js";
import { HistoryReplayCollector, stepsToolPlan } from "../src/providers/agy/mapping.js";
import { isWorkerExecutableMissing } from "../src/providers/agy/provider.js";
import type { MeshAttachment, MeshHooks, ProviderEvent, ProviderFactory, ProviderInput } from "../src/providers/types.js";
import { startDaemon, TestClient, tmpHome, until } from "./helpers.js";

// ── Fake ACP server ─────────────────────────────────────────────────────────────────────────

const BASE_MODELS = [
  { value: "gemini-4-neon", name: "Gemini 4 Neon" },
  { value: "gemini-4-carbon", name: "Gemini 4 Carbon" },
  { value: "gemini-pro-orchestrator", name: "Orchestrator" },
];

const MODEL_EFFORTS: Record<string, { current: string; options: Array<{ value: string; name: string }> } | null> = {
  "gemini-4-neon": {
    current: "high",
    options: [
      { value: "low", name: "Low" },
      { value: "medium", name: "Medium" },
      { value: "high", name: "High" },
      { value: "xhigh", name: "Extra" },
    ],
  },
  "gemini-4-carbon": {
    current: "medium",
    options: [
      { value: "low", name: "Low" },
      { value: "medium", name: "Medium" },
      { value: "high", name: "High" },
    ],
  },
  "gemini-pro-orchestrator": null,
};

const BASE_MODES = [
  { id: "default", name: "Default", description: "Ask before edits and commands, per your permission settings." },
  { id: "accept-edits", name: "Accept edits", description: "Approve file edits in the workspace without asking." },
  { id: "auto", name: "Auto", description: "Approve edits and safe commands; ask before irreversible actions." },
  { id: "plan", name: "Plan", description: "Plan carefully before executing a task." },
];

function configOptionsFor(model: string, effort: string | null, mode: string): AcpConfigOption[] {
  const opts: AcpConfigOption[] = [
    { id: "model", name: "Model", category: "model", type: "select", currentValue: model, options: BASE_MODELS },
  ];
  const eff = MODEL_EFFORTS[model];
  if (eff) {
    opts.push({
      id: "thought_level",
      name: "Thinking Level",
      category: "thought_level",
      type: "select",
      currentValue: effort && eff.options.some((o) => o.value === effort) ? effort : eff.current,
      options: eff.options,
    });
  }
  opts.push({
    id: "mode",
    name: "Mode",
    category: "mode",
    type: "select",
    currentValue: mode,
    options: BASE_MODES.map((m) => ({ value: m.id, name: m.name, description: m.description })),
  });
  return opts;
}

interface FakeSession {
  id: string;
  cwd: string;
  model: string;
  effort: string | null;
  mode: string;
  open: boolean;
  mcpServers: unknown;
  meta: unknown;
}

class FakeAcpClient implements AcpClient {
  closed = false;
  authRequired = false;
  readonly calls: Array<{ method: string; params: unknown }> = [];
  readonly notifications: Array<{ method: string; params: unknown }> = [];
  readonly sessions = new Map<string, FakeSession>();
  readonly storedSessions: AcpSessionInfo[] = [];
  readonly replayBySession = new Map<string, AcpSessionUpdate[]>();
  onPrompt: ((sessionId: string, params: Record<string, unknown>, client: FakeAcpClient) => Promise<unknown>) | null = null;

  private nextSession = 1;
  private notifListeners = new Set<(method: string, params: unknown) => void>();
  private reqListeners = new Set<(req: AcpServerRequest) => void>();
  private closeListeners = new Set<(err?: Error) => void>();

  emitUpdate(sessionId: string, update: AcpSessionUpdate): void {
    for (const l of [...this.notifListeners]) l("session/update", { sessionId, update });
  }

  sendServerRequest(id: string | number, method: string, params: unknown): Promise<{ result?: unknown; error?: { code: number; message: string } }> {
    return new Promise((resolve) => {
      const req: AcpServerRequest = {
        id,
        method,
        params,
        reply: (result) => resolve({ result }),
        fail: (code, message) => resolve({ error: { code, message } }),
      };
      for (const l of [...this.reqListeners]) l(req);
    });
  }

  async request<T = unknown>(method: string, params?: unknown): Promise<T> {
    this.calls.push({ method, params });
    const p = (params ?? {}) as Record<string, unknown>;

    if (method === "initialize") {
      const init: AcpInitializeResult = {
        protocolVersion: 1,
        agentInfo: { name: "Antigravity ACP Server", version: "1.5.30" },
        agentCapabilities: {
          loadSession: true,
          promptCapabilities: { image: true, audio: true, embeddedContext: true },
          sessionCapabilities: { list: {}, load: {}, resume: {}, fork: {}, close: {}, additionalDirectories: {} },
          mcpCapabilities: { http: true },
          _meta: { antigravity: { tier: true, systemPrompt: { append: true }, turnUsage: true } },
        },
        authMethods: [{ id: "oauth-personal", name: "Continue with Google" }],
      };
      return init as T;
    }

    if (this.authRequired) {
      throw new AcpRpcError(ACP_ERR_AUTH_REQUIRED, "Authentication required");
    }

    if (method === "session/new") {
      const id = `agy-sess-${this.nextSession++}`;
      const s: FakeSession = {
        id,
        cwd: String(p.cwd ?? "/tmp"),
        model: "gemini-4-neon",
        effort: "high",
        mode: "default",
        open: true,
        mcpServers: p.mcpServers,
        meta: p._meta,
      };
      this.sessions.set(id, s);
      // Emit usage_update + available_commands_update as real `agy acp` does
      this.emitUpdate(id, {
        sessionUpdate: "available_commands_update",
        availableCommands: [
          { name: "compact", description: "Compact the conversation now." },
          { name: "plan", description: "Plan carefully before executing a task." },
        ],
      });
      this.emitUpdate(id, { sessionUpdate: "usage_update", used: 0, size: 1048576 });
      return this.openResult(s) as T;
    }

    if (method === "session/resume") {
      const id = String(p.sessionId);
      let s = this.sessions.get(id);
      if (!s) {
        s = { id, cwd: String(p.cwd ?? "/tmp"), model: "gemini-4-neon", effort: "high", mode: "default", open: true, mcpServers: p.mcpServers, meta: p._meta };
        this.sessions.set(id, s);
      } else {
        s.open = true;
        s.mcpServers = p.mcpServers;
        s.meta = p._meta;
      }
      return this.openResult(s) as T;
    }

    if (method === "session/load") {
      const id = String(p.sessionId);
      for (const u of this.replayBySession.get(id) ?? []) {
        this.emitUpdate(id, u);
      }
      const s = this.sessions.get(id) ?? { id, cwd: String(p.cwd ?? "/tmp"), model: "gemini-4-neon", effort: "high", mode: "default", open: true, mcpServers: [], meta: null };
      return this.openResult(s) as T;
    }

    if (method === "session/fork") {
      const id = `agy-fork-${this.nextSession++}`;
      const src = this.sessions.get(String(p.sessionId));
      const s: FakeSession = {
        id,
        cwd: String(p.cwd ?? src?.cwd ?? "/tmp"),
        model: src?.model ?? "gemini-4-neon",
        effort: src?.effort ?? "high",
        mode: src?.mode ?? "default",
        open: true,
        mcpServers: p.mcpServers,
        meta: p._meta,
      };
      this.sessions.set(id, s);
      return this.openResult(s) as T;
    }

    if (method === "session/close") {
      const s = this.sessions.get(String(p.sessionId));
      if (s) s.open = false;
      return {} as T;
    }

    if (method === "session/list") {
      return { sessions: [...this.storedSessions] } as T;
    }

    if (method === "session/set_config_option") {
      const s = this.sessions.get(String(p.sessionId));
      if (!s) throw new AcpRpcError(-32002, `Session not found: ${String(p.sessionId)}`);
      if (p.configId === "model") {
        s.model = String(p.value);
        s.effort = MODEL_EFFORTS[s.model]?.current ?? null;
      } else if (p.configId === "thought_level") {
        s.effort = String(p.value);
      } else if (p.configId === "mode") {
        s.mode = String(p.value);
      }
      const configOptions = configOptionsFor(s.model, s.effort, s.mode);
      this.emitUpdate(s.id, { sessionUpdate: "config_option_update", configOptions });
      return { configOptions } as T;
    }

    if (method === "session/set_mode") {
      const s = this.sessions.get(String(p.sessionId));
      if (!s) throw new AcpRpcError(-32002, `Session not found: ${String(p.sessionId)}`);
      s.mode = String(p.modeId);
      this.emitUpdate(s.id, { sessionUpdate: "current_mode_update", currentModeId: s.mode });
      return {} as T;
    }

    if (method === "session/prompt") {
      const id = String(p.sessionId);
      if (this.onPrompt) return (await this.onPrompt(id, p, this)) as T;
      this.emitUpdate(id, { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "Hello from AGY" }, messageId: "m1" });
      return { stopReason: "end_turn", usage: { inputTokens: 100, outputTokens: 20, cachedReadTokens: 10, thoughtTokens: 5, totalTokens: 120 } } as T;
    }

    throw new AcpRpcError(-32601, `Unknown method: ${method}`);
  }

  private openResult(s: FakeSession): AcpSessionOpenResult {
    return {
      sessionId: s.id,
      models: {
        currentModelId: s.effort ? `${s.model}-${s.effort}` : s.model,
        availableModels: BASE_MODELS.map((m) => ({ modelId: m.value, name: m.name })),
      },
      modes: { currentModeId: s.mode, availableModes: BASE_MODES },
      configOptions: configOptionsFor(s.model, s.effort, s.mode),
      _meta: { antigravity: { tier: { name: "Google AI Pro", id: "g1-pro-tier" } } },
    };
  }

  notify(method: string, params?: unknown): void {
    this.notifications.push({ method, params });
  }

  onNotification(listener: (method: string, params: unknown) => void): () => void {
    this.notifListeners.add(listener);
    return () => this.notifListeners.delete(listener);
  }

  onRequest(listener: (req: AcpServerRequest) => void): () => void {
    this.reqListeners.add(listener);
    return () => this.reqListeners.delete(listener);
  }

  onClose(listener: (err?: Error) => void): () => void {
    this.closeListeners.add(listener);
    return () => this.closeListeners.delete(listener);
  }

  crash(err: Error): void {
    this.closed = true;
    for (const l of [...this.closeListeners]) l(err);
  }

  async close(): Promise<void> {
    if (this.closed) return;
    this.closed = true;
    for (const l of [...this.closeListeners]) l();
  }
}

function makeInput(text: string): ProviderInput {
  return { parts: [{ type: "text", text }], text, images: [], files: [], origin: "user" };
}

function makeProvider(fake: FakeAcpClient, opts: { exec?: Exec; executable?: string | null; homeDir?: string; customHome?: boolean } = {}): AgyProvider {
  const defaultExec: Exec = async () => ({ code: 0, stdout: "", stderr: "" });
  const baseHome = opts.homeDir ?? "/tmp";
  const agyHome = opts.customHome ? path.join(baseHome, "custom-agy-home") : path.join(baseHome, ".gemini", "antigravity-cli");
  return new AgyProvider({
    executable: opts.executable === undefined ? "/usr/local/bin/agy" : opts.executable,
    env: { HOME: baseHome },
    homeDir: agyHome,
    connect: async () => fake,
    exec: opts.exec ?? defaultExec,
    idleMs: 0,
    log: () => {},
  });
}

// ── Tests ───────────────────────────────────────────────────────────────────────────────────

describe("AgyProvider (agy acp)", () => {
  it("reports notInstalled when agy binary is absent", async () => {
    const provider = new AgyProvider({
      executable: null,
      env: {},
      homeDir: "/tmp/agy-missing",
      log: () => {},
    });
    const res = await provider.probe();
    assert.equal(res.status, "notInstalled");
    assert.equal(res.backend, "acp");
    assert.equal(res.displayName, "Agy");
    assert.equal(res.store.key, agyStoreKey("/tmp/agy-missing"));
    await provider.dispose();
  });

  it("reports needsAuth when agy acp returns -32000", async () => {
    const fake = new FakeAcpClient();
    fake.authRequired = true;
    const provider = makeProvider(fake);
    const res = await provider.probe();
    assert.equal(res.status, "needsAuth");
    assert.equal(res.harnessVersion, "1.5.30");
    assert.match(res.statusMessage ?? "", /agy/i);
    await provider.dispose();
  });

  it("probes models, per-model efforts, modes, tiers, context window, and capabilities", async () => {
    const fake = new FakeAcpClient();
    const provider = makeProvider(fake);
    const res = await provider.probe();

    assert.equal(res.status, "ready");
    assert.equal(res.backend, "acp");
    assert.equal(res.harnessVersion, "1.5.30");
    assert.equal(res.store.account, "Google AI Pro");
    assert.equal(res.modelsComplete, true);
    assert.equal(res.models.length, 3);

    const neon = res.models.find((m) => m.id === "gemini-4-neon")!;
    assert.equal(neon.isDefault, true);
    assert.equal(neon.defaultEffort, "high");
    assert.deepEqual(neon.efforts?.map((e) => e.id), ["low", "medium", "high", "xhigh"]);
    assert.equal(neon.contextWindow, 1048576);
    assert.equal(neon.capabilities?.find((c) => c.capability === "imageInput")?.support, "supported");

    const carbon = res.models.find((m) => m.id === "gemini-4-carbon")!;
    assert.equal(carbon.defaultEffort, "medium");
    assert.deepEqual(carbon.efforts?.map((e) => e.id), ["low", "medium", "high"]);

    const orch = res.models.find((m) => m.id === "gemini-pro-orchestrator")!;
    assert.deepEqual(orch.efforts, []);
    assert.equal(orch.capabilities?.find((c) => c.capability === "reasoning")?.support, "unsupported");

    assert.deepEqual(
      res.modes.map((m) => ({ id: m.id, tier: m.tier, autonomy: m.autonomy, skipsApprovals: m.skipsApprovals ?? false })),
      [
        { id: "default", tier: "ask", autonomy: "ask", skipsApprovals: false },
        { id: "accept-edits", tier: "auto", autonomy: "edits", skipsApprovals: false },
        { id: "auto", tier: "auto", autonomy: "judged", skipsApprovals: false },
        { id: "plan", tier: "readOnly", autonomy: "readOnly", skipsApprovals: false },
        { id: "bypassPermissions", tier: "fullAccess", autonomy: "full", skipsApprovals: true },
      ],
    );
    assert.ok(res.capabilities.includes("threadList"));
    assert.ok(res.capabilities.includes("threadFork"));
    assert.ok(res.capabilities.includes("approvals"));
    assert.ok(res.capabilities.includes("userQuestions"));
    assert.ok(res.capabilities.includes("planMode"));
    assert.ok(res.capabilities.includes("planModeOnStart"));
    assert.ok(res.capabilities.includes("webSearch"));
    assert.ok(res.capabilities.includes("subagents"));
    assert.ok(res.capabilities.includes("reasoning"));
    assert.ok(res.capabilities.includes("reasoningSummary"));
    assert.ok(res.capabilities.includes("imageInput"));
    assert.ok(res.capabilities.includes("audioInput"));
    assert.ok(res.capabilities.includes("documentInput"));
    assert.ok(res.capabilities.includes("userShellCommand"));
    assert.ok(res.capabilities.includes("nativeFileMentions"));
    assert.ok(res.capabilities.includes("troubleshoot"));
    assert.equal(provider.planningPermissionMode(), "plan");
    // The probe session must be closed afterwards.
    assert.ok(fake.calls.some((c) => c.method === "session/close"));
    await provider.dispose();
  });

  it("streams reasoning, tool calls with diffs, plans, agent text, usage, and titles", async () => {
    const fake = new FakeAcpClient();
    const provider = makeProvider(fake);
    await provider.probe();

    const events: ProviderEvent[] = [];
    provider.events.on((e) => events.push(e));

    fake.onPrompt = async (sid) => {
      fake.emitUpdate(sid, { sessionUpdate: "session_info_update", title: "Fix greeting" });
      fake.emitUpdate(sid, { sessionUpdate: "agent_thought_chunk", content: { type: "text", text: "Thinking..." }, messageId: "t1" });
      fake.emitUpdate(sid, {
        sessionUpdate: "plan",
        entries: [
          { content: "Edit file", status: "in_progress" },
          { content: "Run tests", status: "pending" },
        ],
      });
      fake.emitUpdate(sid, {
        sessionUpdate: "tool_call",
        toolCallId: "tc-edit",
        name: "edit_file",
        kind: "edit",
        status: "in_progress",
        title: "Edit hello.ts",
        args: { Path: "/tmp/hello.ts" },
      });
      fake.emitUpdate(sid, {
        sessionUpdate: "tool_call_update",
        toolCallId: "tc-edit",
        name: "edit_file",
        kind: "edit",
        status: "completed",
        title: "Edit hello.ts",
        content: [{ type: "diff", path: "hello.ts", oldText: "hi\n", newText: "hello\n" }],
      });
      fake.emitUpdate(sid, { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "Updated " }, messageId: "m1" });
      fake.emitUpdate(sid, { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "hello.ts." }, messageId: "m1" });
      fake.emitUpdate(sid, {
        sessionUpdate: "usage_update",
        used: 4096,
        size: 1048576,
        _meta: { antigravity: { turnUsage: { inputTokens: 4000, outputTokens: 96, cachedReadTokens: 1000, thoughtTokens: 12, totalTokens: 4096 } } },
      });
      return { stopReason: "end_turn", usage: { inputTokens: 4000, outputTokens: 96, cachedReadTokens: 1000, thoughtTokens: 12, totalTokens: 4096 } };
    };

    const { thread, turn } = await provider.startThread({ cwd: "/tmp/proj", model: "gemini-4-carbon", effort: "low", mode: "accept-edits" }, makeInput("Update hello.ts"));
    await until(() => events.some((e) => e.type === "turnCompleted" && e.turnId === turn), "turnCompleted");

    assert.equal(events[0]?.type === "settingsChanged" || events.some((e) => e.type === "turnStarted" && e.turnId === turn), true);
    const titleEv = events.find((e) => e.type === "threadChanged");
    assert.ok(titleEv && titleEv.type === "threadChanged");
    assert.equal(titleEv.info.title, "Fix greeting");

    const thoughtDone = events.find((e) => e.type === "itemCompleted" && e.item.kind === "reasoning");
    assert.ok(thoughtDone && thoughtDone.type === "itemCompleted" && thoughtDone.item.kind === "reasoning");
    assert.equal(thoughtDone.item.reasoning, "Thinking...");

    const toolDone = events.find((e) => e.type === "itemCompleted" && e.item.kind === "toolCall");
    assert.ok(toolDone && toolDone.type === "itemCompleted" && toolDone.item.kind === "toolCall");
    assert.equal(toolDone.item.tool, "fileChange");
    assert.match(toolDone.item.output ?? "", /\-hi\n\+hello/);

    const msgDone = events.find((e) => e.type === "itemCompleted" && e.item.kind === "agentMessage");
    assert.ok(msgDone && msgDone.type === "itemCompleted" && msgDone.item.kind === "agentMessage");
    assert.equal(msgDone.item.text, "Updated hello.ts.");

    const completed = events.find((e) => e.type === "turnCompleted");
    assert.ok(completed && completed.type === "turnCompleted");
    assert.equal(completed.status, "completed");
    assert.equal(completed.usage?.input, 4000);
    assert.equal(completed.usage?.cachedInput, 1000);

    const eff = await provider.effective(thread);
    assert.equal(eff.applied?.model, "gemini-4-carbon");
    assert.equal(eff.applied?.effort, "low");
    assert.equal(eff.applied?.mode, "accept-edits");

    await provider.dispose();
  });

  it("shows update_steps as the turn's plan, never as a tool call", async () => {
    const fake = new FakeAcpClient();
    const provider = makeProvider(fake);
    await provider.probe();
    const events: ProviderEvent[] = [];
    provider.events.on((e) => events.push(e));

    const steps = (second: string) => ({
      steps: [
        { status: "completed", title: "Read the code" },
        { status: second, title: "Fix the bug" },
        { status: "pending", title: "Run tests" },
      ],
    });
    fake.onPrompt = async (sid) => {
      fake.emitUpdate(sid, { sessionUpdate: "tool_call", toolCallId: "s1", name: "update_steps", kind: "other", status: "in_progress", title: "Run update_steps", args: steps("in_progress") });
      fake.emitUpdate(sid, { sessionUpdate: "tool_call_update", toolCallId: "s1", status: "completed" });
      fake.emitUpdate(sid, { sessionUpdate: "tool_call", toolCallId: "s2", name: "update_steps", kind: "other", status: "completed", title: "Run update_steps", args: steps("completed") });
      return { stopReason: "end_turn" };
    };
    const { turn } = await provider.startThread({ cwd: "/tmp/proj" }, makeInput("Fix it"));
    await until(() => events.some((e) => e.type === "turnCompleted" && e.turnId === turn), "turnCompleted");

    const items = events.flatMap((e) => (e.type === "itemStarted" || e.type === "itemUpdated" || e.type === "itemCompleted") ? [e.item] : []);
    assert.equal(items.some((i) => i.kind === "toolCall"), false);
    const plans = items.filter((i) => i.kind === "plan");
    assert.equal(new Set(plans.map((p) => p.id)).size, 1);
    const last = plans.at(-1);
    assert.ok(last && last.kind === "plan");
    assert.deepEqual(last.steps.map((s) => s.state), ["completed", "completed", "pending"]);
    assert.equal(last.steps[1]?.text, "Fix the bug");
    await provider.dispose();
  });

  it("replays update_steps from history as the turn's plan", () => {
    const c = new HistoryReplayCollector("/tmp/proj");
    c.push({ sessionUpdate: "user_message_chunk", content: { type: "text", text: "Do it" } });
    c.push({ sessionUpdate: "tool_call", toolCallId: "s1", name: "update_steps", status: "completed", args: { steps: [{ status: "in_progress", title: "One" }] } });
    c.push({ sessionUpdate: "tool_call_update", toolCallId: "s1", status: "completed" });
    c.push({ sessionUpdate: "tool_call", toolCallId: "s2", name: "update_steps", status: "completed", args: { steps: [{ status: "completed", title: "One" }] } });
    assert.deepEqual(c.items.map((i) => i.kind), ["userMessage", "plan"]);
    const plan = c.items[1];
    assert.ok(plan?.kind === "plan");
    assert.deepEqual(plan.steps, [{ text: "One", state: "completed" }]);
  });

  it("counts agy's done steps as completed, steps sent as a list or a JSON string", () => {
    // agy 1.5.30 marks a finished step `done`, not `completed` (seen in a live transcript, 2026-12-15).
    const list = [
      { status: "done", title: "Create worktree" },
      { status: "in_progress", title: "Add helper" },
      { status: "pending", title: "Run tests" },
    ];
    const want = [
      { text: "Create worktree", state: "completed" },
      { text: "Add helper", state: "inProgress" },
      { text: "Run tests", state: "pending" },
    ];
    assert.deepEqual(stepsToolPlan({ toolCallId: "s", name: "update_steps", args: { steps: list } }), want);
    assert.deepEqual(stepsToolPlan({ toolCallId: "s", name: "update_steps", args: { steps: JSON.stringify(list) } }), want);
    assert.equal(stepsToolPlan({ toolCallId: "s", name: "update_steps", args: { steps: "[not json" } }), null);
  });

  it("lists a command still running after its turn as a background command until it exits", async () => {
    const fake = new FakeAcpClient();
    const provider = makeProvider(fake);
    await provider.probe();
    const events: ProviderEvent[] = [];
    provider.events.on((e) => events.push(e));

    const args = { CommandLine: "npm run dev", IsDaemon: true, WaitMsBeforeAsync: 500 };
    let sessionId = "";
    fake.onPrompt = async (sid) => {
      sessionId = sid;
      fake.emitUpdate(sid, { sessionUpdate: "tool_call", toolCallId: "bg", name: "run_command", kind: "execute", status: "in_progress", title: "npm run dev", args });
      return { stopReason: "end_turn" };
    };
    const { thread, turn } = await provider.startThread({ cwd: "/tmp/proj" }, makeInput("Start the server"));
    await until(() => events.some((e) => e.type === "turnCompleted" && e.turnId === turn), "turnCompleted");

    const running = events.filter((e) => e.type === "runningCommands");
    assert.equal(running.length, 1);
    assert.ok(running[0]?.type === "runningCommands");
    assert.equal(running[0].thread, thread);
    assert.deepEqual(running[0].commands.map((c) => [c.id, c.command, c.canStop]), [["bg", "npm run dev", false]]);
    assert.ok(events.some((e) => e.type === "itemCompleted" && e.item.kind === "notice" && e.item.text === "Started background command"));
    assert.equal(events.some((e) => e.type === "itemCompleted" && e.item.id === "bg"), false);

    // `agy acp` reports the exit outside any turn.
    fake.emitUpdate(sessionId, {
      sessionUpdate: "tool_call_update", toolCallId: "bg", name: "run_command", kind: "execute", status: "completed", title: "npm run dev", args,
      rawOutput: { output: "Command exited with code 0.", exit_code: 0 }, content: [{ type: "content", content: { type: "text", text: "Command exited with code 0." } }],
    });
    const done = events.find((e) => e.type === "itemCompleted" && e.item.id === "bg");
    assert.ok(done && done.type === "itemCompleted" && done.item.kind === "toolCall");
    assert.equal(done.item.turnId, turn);
    assert.equal(done.item.exitCode, 0);
    const last = events.filter((e) => e.type === "runningCommands").at(-1);
    assert.ok(last && last.type === "runningCommands");
    assert.deepEqual(last.commands, []);
    await provider.dispose();
  });

  it("routes permissions and ask_question elicitations and auto-approves hird mesh tools", async () => {
    const fake = new FakeAcpClient();
    const provider = makeProvider(fake);

    const boundNative: string[] = [];
    const meshHooks: MeshHooks = {
      open: () => ({
        ticket: "tkt_1",
        identity: "You are an AGY agent in HIRD.",
        toolTimeoutSec: 60,
        bind: (native) => { boundNative.push(native); },
        call: async () => ({ text: "ok", isError: false }),
        inProcessServer: () => null,
        stdio: () => ({ command: "/usr/bin/node", args: ["/tmp/hirdd.mjs", "mcp"], env: { HIRD_TICKET: "tkt_1" } }),
      } satisfies MeshAttachment),
    };
    provider.attachMesh(meshHooks);

    const probe = await provider.probe();
    assert.ok(probe.capabilities.includes("meshTools"));

    const events: ProviderEvent[] = [];
    provider.events.on((e) => events.push(e));

    let permReply: unknown;
    let meshPermReply: unknown;
    let qReply: unknown;
    let formReply: unknown;

    fake.onPrompt = async (sid) => {
      // 1. HIRD mesh tool call should be auto-approved and rendered as agentCall.
      fake.emitUpdate(sid, {
        sessionUpdate: "tool_call",
        toolCallId: "tc-mesh",
        name: "call_mcp_tool",
        kind: "execute",
        status: "in_progress",
        title: "MCP Tool send_message",
        args: { ServerName: "hird", ToolName: "send_message", Arguments: { to: "local/t1", text: "hi" } },
      });
      meshPermReply = await fake.sendServerRequest("perm-mesh", "session/request_permission", {
        sessionId: sid,
        toolCall: {
          toolCallId: "tc-mesh",
          name: "call_mcp_tool",
          kind: "execute",
          args: { ServerName: "hird", ToolName: "send_message", Arguments: { to: "local/t1", text: "hi" } },
        },
        options: [
          { optionId: "allow", name: "Allow", kind: "allow_once" },
          { optionId: "deny", name: "Deny", kind: "reject_once" },
        ],
      });

      // 2. Shell command permission must be raised to the user.
      permReply = await fake.sendServerRequest("perm-cmd", "session/request_permission", {
        sessionId: sid,
        toolCall: {
          toolCallId: "tc-cmd",
          name: "run_command",
          kind: "execute",
          title: "echo hi",
          args: { CommandLine: "echo hi" },
        },
        options: [
          { optionId: "allow", name: "Allow", kind: "allow_once" },
          { optionId: "deny", name: "Deny", kind: "reject_once" },
        ],
      });

      // 3. ask_question elicitation -> HIRD QuestionRequest.
      qReply = await fake.sendServerRequest("elicit-q", "elicitation/create", {
        sessionId: sid,
        toolCallId: "tc-q",
        mode: "form",
        message: "The agent has a question.",
        requestedSchema: {
          type: "object",
          properties: {
            q1: {
              type: "string",
              title: "Pick a color",
              oneOf: [
                { const: "1", title: "Blue" },
                { const: "2", title: "Green" },
              ],
            },
            q1_other: { type: "string", title: "Other" },
          },
        },
      });

      // 4. Generic elicitation -> HIRD FormRequest.
      formReply = await fake.sendServerRequest("elicit-f", "elicitation/create", {
        sessionId: sid,
        mode: "form",
        message: "Enter token",
        requestedSchema: {
          type: "object",
          properties: { token: { type: "string" } },
        },
      });

      return { stopReason: "end_turn" };
    };

    const { thread, turn } = await provider.startThread({ cwd: "/tmp/proj" }, makeInput("Run checks"));

    // Verify mesh binding and systemPrompt/mcpServers passed on session/new.
    assert.deepEqual(boundNative, [thread]);
    const sess = fake.sessions.get(thread)!;
    assert.deepEqual(sess.mcpServers, [{ name: "hird", command: "/usr/bin/node", args: ["/tmp/hirdd.mjs", "mcp"], env: [{ name: "HIRD_TICKET", value: "tkt_1" }] }]);
    assert.deepEqual(sess.meta, { antigravity: { systemPrompt: { append: "You are an AGY agent in HIRD." } } });

    // Wait for shell permission and approve it.
    const permEv = await until(
      () => events.find((e) => e.type === "requestRaised" && e.request.requestKind === "approval"),
      "approval request",
    );
    assert.equal(permEv.type, "requestRaised");
    assert.equal(permEv.request.requestKind, "approval");
    assert.equal(permEv.request.approvalKind, "command");
    assert.equal(permEv.request.command, "echo hi");
    await provider.respond(thread, permEv.requestId, { requestKind: "approval", decision: "allow" });

    // Wait for question request and answer it (option + other).
    const qEv = await until(
      () => events.find((e) => e.type === "requestRaised" && e.request.requestKind === "question"),
      "question request",
    );
    assert.equal(qEv.type, "requestRaised");
    assert.equal(qEv.request.requestKind, "question");
    assert.equal(qEv.request.questions[0]?.text, "Pick a color");
    assert.equal(qEv.request.questions[0]?.options?.[0]?.label, "Blue");
    assert.ok(provider.questionDecline(thread, qEv.requestId));
    await provider.respond(thread, qEv.requestId, {
      requestKind: "question",
      answers: { q1: { selected: ["Blue"], other: "navy" } },
    });

    // Wait for form request and answer it.
    const formEv = await until(
      () => events.find((e) => e.type === "requestRaised" && e.request.requestKind === "form"),
      "form request",
    );
    assert.equal(formEv.type, "requestRaised");
    assert.equal(formEv.request.requestKind, "form");
    await provider.respond(thread, formEv.requestId, { requestKind: "form", values: { token: "abc" } });

    await until(() => events.some((e) => e.type === "turnCompleted" && e.turnId === turn), "turnCompleted");

    assert.deepEqual(meshPermReply, { result: { outcome: { outcome: "selected", optionId: "allow" } } });
    assert.deepEqual(permReply, { result: { outcome: { outcome: "selected", optionId: "allow" } } });
    assert.deepEqual(qReply, { result: { action: "accept", content: { q1: "1", q1_other: "navy" } } });
    assert.deepEqual(formReply, { result: { action: "accept", content: { token: "abc" } } });

    const meshToolEv = events.find((e) => e.type === "itemStarted" && e.item.kind === "toolCall" && e.item.id === "tc-mesh");
    assert.ok(meshToolEv && meshToolEv.type === "itemStarted" && meshToolEv.item.kind === "toolCall");
    assert.equal(meshToolEv.item.agentCall?.kind, "message");

    await provider.dispose();
  });

  it("supports scanThreads, readThread history replay, forkThread, steer, interrupt, remove, skills, and rateLimits", async () => {
    const tmp = tmpHome("agy-unit-");
    try {
      const skillDir = path.join(tmp, "repo", ".agents", "skills", "deploy");
      fs.mkdirSync(skillDir, { recursive: true });
      fs.writeFileSync(path.join(skillDir, "SKILL.md"), "---\nname: deploy\ndescription: Deploy the app\n---\nRun deploy.\n");

      const fake = new FakeAcpClient();
      fake.storedSessions.push({
        sessionId: "hist-1",
        cwd: path.join(tmp, "repo"),
        title: "Old thread",
        updatedAt: "2026-12-14T20:00:00Z",
      });
      fake.replayBySession.set("hist-1", [
        { sessionUpdate: "user_message_chunk", content: { type: "text", text: "Hello " } },
        { sessionUpdate: "user_message_chunk", content: { type: "text", text: "world" } },
        { sessionUpdate: "agent_thought_chunk", content: { type: "text", text: "Let me check" }, messageId: "th-1" },
        { sessionUpdate: "tool_call", toolCallId: "t-cmd", name: "run_command", kind: "execute", status: "completed", title: "ls", rawOutput: { output: "a.txt\n", exit_code: 0 } },
        { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "Found a.txt" }, messageId: "m-1" },
      ]);

      const execCalls: string[][] = [];
      const fakeExec: Exec = async (_file, args) => {
        execCalls.push(args);
        if (args[0] === "usage") {
          return {
            code: 0,
            stderr: "",
            stdout: JSON.stringify({
              command: {
                name: "usage",
                data: {
                  groups: [
                    {
                      name: "Gemini Models",
                      buckets: [
                        { id: "gemini-5h", window: "5h", remaining_fraction: 0.75, reset_time: "2026-12-15T02:00:00Z" },
                        { id: "gemini-weekly", window: "weekly", remaining_fraction: 0.9, reset_time: "2026-12-21T00:00:00Z" },
                      ],
                    },
                  ],
                },
              },
            }),
          };
        }
        return { code: 0, stdout: "Deleted 1 conversation", stderr: "" };
      };

      const provider = makeProvider(fake, { exec: fakeExec, homeDir: path.join(tmp, "home") });
      await provider.probe();

      // scanThreads & lookupThread
      const scanned = await provider.scanThreads({});
      assert.equal(scanned.threads.length, 1);
      assert.equal(scanned.threads[0]?.native, "hist-1");
      assert.equal((await provider.lookupThread("hist-1"))?.title, "Old thread");

      // readThread replay
      const page = await provider.readThread("hist-1", {});
      assert.deepEqual(
        page.items.map((i: Item) => i.kind),
        ["userMessage", "reasoning", "toolCall", "agentMessage"],
      );
      assert.equal(page.items[0]?.kind === "userMessage" && page.items[0].parts[0]?.type === "text" ? page.items[0].parts[0].text : "", "Hello world");

      // forkThread
      const forkedId = await provider.forkThread("hist-1", { cwd: path.join(tmp, "repo"), model: "gemini-4-carbon" });
      assert.match(forkedId, /^agy-fork-/);

      // steer & interrupt
      let releaseTurn!: () => void;
      fake.onPrompt = async (_sid, p) => {
        const text = (p.prompt as Array<{ text?: string }>)?.[0]?.text;
        if (text === "steer me") return { stopReason: "end_turn" };
        await new Promise<void>((r) => { releaseTurn = r; });
        return { stopReason: "cancelled" };
      };
      const events: ProviderEvent[] = [];
      provider.events.on((e) => events.push(e));
      const turnId = await provider.startTurn(forkedId, makeInput("long task"), {});
      assert.equal(await provider.runningTurn(forkedId), turnId);
      await provider.steer(forkedId, turnId, makeInput("steer me"));
      await provider.interrupt(forkedId, turnId);
      assert.ok(fake.notifications.some((n) => n.method === "session/cancel"));
      releaseTurn();
      const done = await until(() => events.find((e) => e.type === "turnCompleted" && e.turnId === turnId), "cancelled turn");
      assert.equal(done.type, "turnCompleted");
      assert.equal(done.status, "interrupted");

      // skills
      const skills = await provider.skills(path.join(tmp, "repo"), { forceReload: true });
      assert.ok(skills.skills.some((s) => s.name === "deploy" && s.scope === "project"));
      assert.ok(skills.skills.some((s) => s.name === "compact"));

      // rateLimits
      const limits = await provider.rateLimits({ refresh: true });
      assert.ok(limits);
      assert.equal(limits.account?.label, "Google AI Pro");
      assert.equal(limits.windows.length, 2);
      assert.equal(limits.windows[0]?.usedPercent, 25);
      assert.equal(limits.windows[0]?.windowMinutes, 300);

      // inspectDeleteScope, remove, and observeDelete
      const scope = await provider.inspectDeleteScope("hist-1");
      assert.equal(scope.length, 1);
      assert.equal(scope[0]?.scopeRoot, "hist-1");
      assert.equal(scope[0]?.openReason, null);
      await provider.remove("hist-1");
      assert.ok(execCalls.some((a) => a[0] === "conversations" && a[1] === "clean" && a.includes("hist-1")));
      fake.storedSessions.length = 0;
      const obs = await provider.observeDelete(scope[0]!);
      assert.equal(obs.disposition, "removed");

      await provider.dispose();
    } finally {
      fs.rmSync(tmp, { recursive: true, force: true });
    }
  });

  it("supports Bypass permissions mode (fullAccess) backed by ACP auto + HIRD automatic approval", async () => {
    const fake = new FakeAcpClient();
    const provider = makeProvider(fake);
    await provider.probe();

    const events: ProviderEvent[] = [];
    provider.events.on((e) => events.push(e));

    let permReply: unknown;
    fake.onPrompt = async (sid) => {
      permReply = await fake.sendServerRequest("perm-bypass", "session/request_permission", {
        sessionId: sid,
        toolCall: {
          toolCallId: "tc-bypass",
          name: "run_command",
          kind: "execute",
          title: "rm -rf /tmp/foo",
          args: { CommandLine: "rm -rf /tmp/foo" },
        },
        options: [
          { optionId: "allow", name: "Allow", kind: "allow_once" },
          { optionId: "deny", name: "Deny", kind: "reject_once" },
        ],
      });
      return { stopReason: "end_turn" };
    };

    const { thread, turn } = await provider.startThread({ cwd: "/tmp/proj", mode: "bypassPermissions" }, makeInput("Do everything"));
    assert.equal(fake.sessions.get(thread)?.mode, "auto", "ACP uses its highest native mode underneath");
    assert.equal((await provider.effective(thread)).applied?.mode, "bypassPermissions");

    const permEv = await until(
      () => events.find((e) => e.type === "requestRaised" && e.request.requestKind === "approval"),
      "bypass permission event",
    );
    assert.equal(permEv.type, "requestRaised");
    assert.equal(permEv.mode, "bypassPermissions", "requestRaised stamps fullAccess mode so hirdd auto-approves per P342");
    await provider.respond(thread, permEv.requestId, { requestKind: "approval", decision: "allow" });
    await until(() => events.some((e) => e.type === "turnCompleted" && e.turnId === turn), "turnCompleted");
    assert.deepEqual(permReply, { result: { outcome: { outcome: "selected", optionId: "allow" } } });

    // Switching back from bypassPermissions to auto updates applied.mode live.
    await provider.setModeLive(thread, "auto");
    assert.equal((await provider.effective(thread)).applied?.mode, "auto");
    // Switching back into bypassPermissions works live without restarting the session.
    await provider.setModeLive(thread, "bypassPermissions");
    assert.equal((await provider.effective(thread)).applied?.mode, "bypassPermissions");
    // A native switch to plan clears bypass.
    fake.emitUpdate(thread, { sessionUpdate: "current_mode_update", currentModeId: "plan" });
    assert.equal((await provider.effective(thread)).applied?.mode, "plan");

    await provider.dispose();
  });

  it("reads `agy usage` again on a later refresh, not only at probe", async () => {
    let remaining = 1;
    let reads = 0;
    const exec: Exec = async (_file, args) => {
      if (args[0] !== "usage") return { code: 0, stdout: "", stderr: "" };
      reads++;
      const bucket = { id: "gemini-5h", window: "5h", remaining_fraction: remaining };
      return { code: 0, stderr: "", stdout: JSON.stringify({ command: { data: { groups: [{ name: "Gemini Models", buckets: [bucket] }] } } }) };
    };
    let now = Date.parse("2026-12-15T11:43:00Z");
    const provider = new AgyProvider({
      executable: "/usr/local/bin/agy",
      env: { HOME: "/tmp" },
      homeDir: path.join("/tmp", ".gemini", "antigravity-cli"),
      connect: async () => new FakeAcpClient(),
      exec,
      now: () => now,
      idleMs: 0,
      log: () => {},
    });
    const events: ProviderEvent[] = [];
    provider.events.on((e) => events.push(e));
    await provider.probe();
    assert.equal((await provider.rateLimits({ refresh: true }))?.windows[0]?.usedPercent, 0);
    assert.equal(reads, 1, "the probe's read, shared");

    remaining = 0;
    now += 5 * 60_000;
    const later = await provider.rateLimits({ refresh: true });
    assert.equal(reads, 2, "a due refresh runs `agy usage` again");
    assert.equal(later?.windows[0]?.usedPercent, 100);
    assert.ok(events.some((e) => e.type === "rateLimitsChanged" && e.report.windows[0]?.usedPercent === 100));
    await provider.dispose();
  });

  it("gates rateLimits and threadDelete to the default AGY home", async () => {
    const fake = new FakeAcpClient();
    const provider = makeProvider(fake, { customHome: true });
    const res = await provider.probe();
    assert.equal(res.capabilities.includes("rateLimits"), false);
    assert.equal(res.capabilities.includes("threadDelete"), false);
    assert.equal(await provider.rateLimits({ refresh: true }), null);
    await assert.rejects(() => provider.remove("hist-1"), /custom home directory/i);
    await provider.dispose();
  });

  it("keeps the turn active and streams tool calls when steer resolves the superseded session/prompt early", async () => {
    const fake = new FakeAcpClient();
    const provider = makeProvider(fake);
    await provider.probe();

    const events: ProviderEvent[] = [];
    provider.events.on((e) => events.push(e));

    let resolvePrompt1!: (res: unknown) => void;
    let resolvePrompt2!: (res: unknown) => void;
    let promptCount = 0;

    fake.onPrompt = async (sid) => {
      promptCount += 1;
      if (promptCount === 1) {
        return await new Promise((r) => { resolvePrompt1 = r; });
      }
      // Exactly as real `agy acp` behaves: prompt #1 settles immediately when prompt #2 arrives,
      // while prompt #2 continues streaming thoughts, tool calls, and the final message.
      resolvePrompt1({ stopReason: "end_turn" });
      await new Promise((r) => setTimeout(r, 10));
      fake.emitUpdate(sid, { sessionUpdate: "agent_thought_chunk", content: { type: "text", text: "Handling steer" }, messageId: "th-s" });
      fake.emitUpdate(sid, {
        sessionUpdate: "tool_call",
        toolCallId: "tc-after-steer",
        name: "run_command",
        kind: "execute",
        status: "completed",
        title: "git status",
        args: { CommandLine: "git status" },
        rawOutput: { output: "clean\n", exit_code: 0 },
      });
      fake.emitUpdate(sid, { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "Steered reply" }, messageId: "m-s" });
      return await new Promise((r) => { resolvePrompt2 = r; });
    };

    const { thread, turn } = await provider.startThread({ cwd: "/tmp/proj" }, makeInput("first task"));
    assert.equal(await provider.runningTurn(thread), turn);

    await provider.steer(thread, turn, makeInput("actually do this"));

    // Wait for tool call emitted under prompt #2 (after prompt #1 already settled!).
    await until(
      () => events.some((e) => e.type === "itemCompleted" && e.item.kind === "toolCall" && e.item.id === "tc-after-steer"),
      "tool call after steer",
    );
    assert.equal(await provider.runningTurn(thread), turn, "turn must stay active until steer prompt finishes");
    assert.equal(events.some((e) => e.type === "turnCompleted"), false, "no premature turnCompleted when prompt #1 settles");

    // deliverPeer also steers the same active turn cleanly.
    let resolvePrompt3!: (res: unknown) => void;
    const prevOnPrompt = fake.onPrompt;
    fake.onPrompt = async () => await new Promise((r) => { resolvePrompt3 = r; });
    const delivered = await provider.deliverPeer(thread, turn, makeInput("[Message from peer]"), () => true, () => {});
    assert.equal(delivered, turn);
    resolvePrompt2({ stopReason: "end_turn" });
    await new Promise((r) => setTimeout(r, 10));
    assert.equal(await provider.runningTurn(thread), turn, "turn still active until peer prompt settles");
    assert.equal(events.some((e) => e.type === "turnCompleted"), false);

    resolvePrompt3({ stopReason: "end_turn" });
    const done = await until(() => events.find((e) => e.type === "turnCompleted" && e.turnId === turn), "final turnCompleted");
    assert.equal(done.type, "turnCompleted");
    assert.equal(done.status, "completed");
    assert.equal(await provider.runningTurn(thread), null);
    void prevOnPrompt;
    await provider.dispose();
  });

  it("supports userShellCommand (!cmd), explainCommand, completeEphemeral, and troubleshoot", async () => {
    const tmp = tmpHome("agy-parity-");
    try {
      const fake = new FakeAcpClient();
      const execCalls: string[][] = [];
      const provider = makeProvider(fake, {
        homeDir: tmp,
        exec: async (_f, args) => {
          execCalls.push(args);
          return { code: 0, stdout: "", stderr: "" };
        },
      });
      await provider.probe();

      const events: ProviderEvent[] = [];
      provider.events.on((e) => events.push(e));

      let promptSeen = "";
      fake.onPrompt = async (sid, p) => {
        const blocks = (p.prompt as Array<{ text?: string }>) ?? [];
        promptSeen = blocks.map((b) => b.text ?? "").join("\n");
        fake.emitUpdate(sid, { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "Command succeeded." }, messageId: "m-sh" });
        return { stopReason: "end_turn" };
      };

      const { thread } = await provider.startThread({ cwd: tmp }, makeInput("init"));
      await until(() => events.some((e) => e.type === "turnCompleted"), "init turn");
      events.length = 0;

      const shellTurn = await provider.shellCommand(thread, "echo agy-shell-ok", {}, "op-sh-1");
      await until(() => events.some((e) => e.type === "turnCompleted" && e.turnId === shellTurn), "shell turn");

      const shellDone = events.find((e) => e.type === "itemCompleted" && e.item.kind === "toolCall" && e.item.id === `shell:${shellTurn}`);
      assert.ok(shellDone && shellDone.type === "itemCompleted" && shellDone.item.kind === "toolCall");
      assert.equal(shellDone.item.exitCode, 0);
      assert.match(promptSeen, /<bash-input>echo agy-shell-ok<\/bash-input>/);
      assert.match(promptSeen, /agy-shell-ok/);

      // explainCommand / completeEphemeral / troubleshoot (tool-free one-shot)
      fake.onPrompt = async (sid) => {
        fake.emitUpdate(sid, { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "Prints a greeting." }, messageId: "m-exp" });
        return { stopReason: "end_turn" };
      };
      const explained = await provider.explainCommand("gemini-4-carbon", JSON.stringify({ command: "echo hi" }));
      assert.equal(explained, "Prints a greeting.");
      const titled = await provider.completeEphemeral("gemini-4-carbon", "Fix bug", { effort: "low", instructions: "Summarize title" }, new AbortController().signal);
      assert.equal(titled, "Prints a greeting.");
      const diag = await provider.troubleshoot("gemini-4-carbon", "{}", { cwd: tmp, effort: "low", instructions: "Diagnose" }, new AbortController().signal);
      assert.equal(diag, "Prints a greeting.");

      // Unexpected tool call inside one-shot must abort and return null.
      fake.onPrompt = async (sid) => {
        fake.emitUpdate(sid, { sessionUpdate: "tool_call", toolCallId: "bad-tc", name: "run_command", kind: "execute", status: "in_progress" });
        return { stopReason: "end_turn" };
      };
      const rejected = await provider.explainCommand("gemini-4-carbon", JSON.stringify({ command: "rm -rf /" }));
      assert.equal(rejected, null);

      await provider.dispose();
    } finally {
      fs.rmSync(tmp, { recursive: true, force: true });
    }
  });

  it("integrates end-to-end with hirdd daemon and wire protocol", async () => {
    const home = tmpHome("agy-daemon-");
    const fake = new FakeAcpClient();
    const factory: ProviderFactory = {
      kind: AGY_KIND,
      implicit: () => true,
      create: (ctx) => makeProvider(fake, { homeDir: path.join(ctx.stateDir, "agy-home") }),
    };

    const daemon = await startDaemon(home, {
      factories: [factory],
      env: { HIRD_FAKE_PROVIDER: "0", HIRD_CODEX_PROVIDER: "0", HIRD_CLAUDE_PROVIDER: "0", HIRD_AGY_PROVIDER: "0" },
    });

    const client = await TestClient.connect(daemon.socketPath);
    try {
      await client.initialize();
      const { providers } = await client.request<{ providers: Array<{ instance: string; kind: string; backend: string; status: string; displayName: string; capabilities: string[]; models: Array<{ id: string }> }> }>("provider/list", {});
      const agy = providers.find((p) => p.kind === "agy");
      assert.ok(agy, "expected agy provider in provider/list");
      assert.equal(agy.backend, "acp");
      assert.equal(agy.status, "ready");
      assert.equal(agy.displayName, "Agy");
      assert.ok(agy.capabilities.includes("commandExplanations"));
      assert.ok(agy.capabilities.includes("modelBestUse"));
      assert.ok(agy.capabilities.includes("userShellCommand"));
      assert.ok(agy.models.some((m) => m.id === "gemini-4-neon"));

      const started = await client.request<{ threadId: string }>("thread/start", {
        opId: "op-agy-1",
        instance: agy.instance,
        cwd: home,
        input: [{ type: "text", text: "Say hello" }],
      });
      assert.ok(started.threadId);

      await until(async () => {
        const res = await client.request<{ items: Item[] }>("thread/read", { threadId: started.threadId });
        return res.items.some((i) => i.kind === "agentMessage" && i.text.includes("Hello from AGY"));
      }, "agentMessage in thread/read");
    } finally {
      client.close();
      await daemon.stop("test");
      fs.rmSync(home, { recursive: true, force: true });
    }
  });
});

// ── A replaced `agy` executable (self-update) ──────────────────────────────────────────────

describe("AgyProvider after agy replaces its own executable", () => {
  const SPAWN_GONE =
    "Failed to start a Antigravity process for the session: starting worker: fork/exec /home/u/.local/bin/agy.1797404084318105105.old: no such file or directory";

  function staleProvider(fronts: FakeAcpClient[], executable: string | null): { provider: AgyProvider; opened: FakeAcpClient[] } {
    const opened: FakeAcpClient[] = [];
    const provider = new AgyProvider({
      executable,
      env: { HOME: "/tmp" },
      homeDir: "/tmp/.gemini/antigravity-cli",
      connect: async () => {
        const next = fronts.shift();
        assert.ok(next, "no more fake fronts");
        opened.push(next);
        return next;
      },
      exec: async () => ({ code: 0, stdout: "", stderr: "" }),
      idleMs: 0,
      log: () => {},
    });
    return { provider, opened };
  }

  it("recognises a worker spawn that failed because the executable is gone", () => {
    assert.equal(isWorkerExecutableMissing(new AcpRpcError(-32603, SPAWN_GONE)), true);
    assert.equal(
      isWorkerExecutableMissing(new Error("starting worker: fork/exec C:\\Users\\u\\agy.old.exe: The system cannot find the file specified.")),
      true,
    );
    assert.equal(isWorkerExecutableMissing(new Error("open /tmp/x: no such file or directory")), false);
    assert.equal(isWorkerExecutableMissing(new AcpRpcError(-32000, "Authentication required")), false);
  });

  it("opens new sessions in a fresh front once the executable is replaced, without cutting busy turns", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "hird-agy-exe-"));
    const exe = path.join(dir, "agy");
    fs.writeFileSync(exe, "v1");
    const oldFront = new FakeAcpClient();
    const newFront = new FakeAcpClient();
    // Real session ids are unique across processes; keep the fakes' ids apart too.
    (newFront as unknown as { nextSession: number }).nextSession = 100;
    const { provider, opened } = staleProvider([oldFront, newFront], exe);
    const events: ProviderEvent[] = [];
    provider.events.on((e) => events.push(e));
    try {
      let release!: () => void;
      const held = new Promise<void>((r) => (release = r));
      let hold = false;
      oldFront.onPrompt = async () => {
        if (hold) await held;
        return { stopReason: "end_turn" };
      };

      const quiet = await provider.startThread({ cwd: "/tmp" } as never, makeInput("quiet"));
      await until(async () => events.some((e) => e.type === "turnCompleted" && e.thread === quiet.thread), "quiet turn done");
      hold = true;
      const busy = await provider.startThread({ cwd: "/tmp" } as never, makeInput("busy"));

      // The updater swaps the binary: a new file takes the old one's name.
      fs.writeFileSync(path.join(dir, "agy.new"), "v2-longer");
      fs.renameSync(path.join(dir, "agy.new"), exe);

      const third = await provider.startThread({ cwd: "/tmp" } as never, makeInput("third"));
      assert.equal(opened.length, 2, "a fresh front was started");
      assert.ok(newFront.sessions.has(third.thread), "the new session opened in the fresh front");
      assert.ok(!oldFront.sessions.has(third.thread));
      assert.equal(oldFront.sessions.get(quiet.thread)?.open, false, "the quiet session left the old front");
      assert.equal(oldFront.closed, false, "the old front keeps serving its busy turn");
      assert.ok(events.some((e) => e.type === "descriptorChanged"));
      assert.ok(!events.some((e) => e.type === "turnCompleted" && e.thread === busy.thread), "the busy turn was not cut");

      release();
      await until(
        async () => events.some((e) => e.type === "turnCompleted" && e.thread === busy.thread && e.status === "completed"),
        "busy turn completed",
      );
      await until(async () => oldFront.closed, "old front closed after its last session");

      // Both earlier threads resume in the fresh front.
      await provider.startTurn(quiet.thread, makeInput("again"), {} as never);
      await provider.startTurn(busy.thread, makeInput("again"), {} as never);
      const resumed = newFront.calls.filter((c) => c.method === "session/resume").map((c) => (c.params as { sessionId: string }).sessionId);
      assert.deepEqual(resumed.sort(), [busy.thread, quiet.thread].sort());
    } finally {
      await provider.dispose();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it("keeps a replaced front open while a session is still being opened in it", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "hird-agy-exe-"));
    const exe = path.join(dir, "agy");
    fs.writeFileSync(exe, "v1");
    const oldFront = new FakeAcpClient();
    const newFront = new FakeAcpClient();
    (newFront as unknown as { nextSession: number }).nextSession = 100;
    let release!: () => void;
    const held = new Promise<void>((r) => (release = r));
    const plain = oldFront.request.bind(oldFront);
    let resumeSent = false;
    oldFront.request = (async (method: string, params?: unknown) => {
      if (method === "session/resume") {
        resumeSent = true;
        await held;
      }
      return plain(method, params);
    }) as typeof oldFront.request;
    const { provider, opened } = staleProvider([oldFront, newFront], exe);
    const events: ProviderEvent[] = [];
    provider.events.on((e) => events.push(e));
    try {
      await provider.probe();
      const resuming = provider.startTurn("agy-existing", makeInput("hi"), {} as never);
      await until(async () => resumeSent, "resume sent");

      fs.writeFileSync(path.join(dir, "agy.new"), "v2-longer");
      fs.renameSync(path.join(dir, "agy.new"), exe);
      const other = await provider.startThread({ cwd: "/tmp" } as never, makeInput("other"));
      assert.equal(opened.length, 2);
      assert.ok(newFront.sessions.has(other.thread));
      assert.equal(oldFront.closed, false, "the session being opened keeps its front");

      release();
      await resuming;
      await until(async () => events.some((e) => e.type === "turnCompleted" && e.thread === "agy-existing"), "turn done");
      await until(async () => oldFront.closed, "old front closed after the session closed");
    } finally {
      await provider.dispose();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it("reopens the front once when a session's worker cannot start because the executable is gone", async () => {
    const oldFront = new FakeAcpClient();
    const plain = oldFront.request.bind(oldFront);
    oldFront.request = (async (method: string, params?: unknown) => {
      if (method === "session/resume" || method === "session/new") throw new AcpRpcError(-32603, SPAWN_GONE);
      return plain(method, params);
    }) as typeof oldFront.request;
    const newFront = new FakeAcpClient();
    const { provider, opened } = staleProvider([oldFront, newFront], null);
    try {
      const turn = await provider.startTurn("agy-existing", makeInput("hi"), {} as never);
      assert.ok(turn);
      assert.equal(opened.length, 2);
      assert.ok(newFront.sessions.has("agy-existing"));
      await until(async () => oldFront.closed, "old front closed");
    } finally {
      await provider.dispose();
    }
  });

  it("does not loop when the fresh front cannot start workers either", async () => {
    const fronts = [new FakeAcpClient(), new FakeAcpClient()];
    for (const f of fronts) {
      const plain = f.request.bind(f);
      f.request = (async (method: string, params?: unknown) => {
        if (method === "session/new") throw new AcpRpcError(-32603, SPAWN_GONE);
        return plain(method, params);
      }) as typeof f.request;
    }
    const { provider, opened } = staleProvider(fronts, null);
    try {
      await assert.rejects(provider.startThread({ cwd: "/tmp" } as never, makeInput("x")), /fork\/exec/);
      assert.equal(opened.length, 2, "one retry, no more");
    } finally {
      await provider.dispose();
    }
  });
});
