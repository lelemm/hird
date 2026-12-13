// The Codex provider against a fake app-server that replays recorded traffic
// (test/fixtures/codex/*.json). No real Codex is touched: every instance here has an explicit
// socket (connect-only) or a fake `codex` program.

import { scheduledWakeFrame } from "../src/mesh/format.js";
import { test } from "node:test";
import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { CodexProvider, type CodexOptions } from "../src/providers/codex/index.js";
import { ThreadInUseError } from "../src/providers/codex/provider.js";
import { acceptedKinds, serverVersion } from "../src/providers/codex/provider.js";
import { mapItem } from "../src/providers/codex/mapping.js";
import type { Exec } from "../src/providers/codex/backend.js";
import { CodexConnection, ConnectError } from "../src/providers/codex/rpc.js";
import { InputOutcomeUnknown, NativeHistoryMissing, type ProviderEvent, type ProviderInput } from "../src/providers/types.js";
import { captureDeleteFootprint } from "../src/providers/delete-footprint.js";
import { FakeCodex, fixture, rpcError, type Msg, type Step } from "./fixtures/codex/fake-codex.js";

function tmp(): string {
  return fs.mkdtempSync(path.join(os.tmpdir(), "hird-cx-"));
}

function input(text: string): ProviderInput {
  return { parts: [{ type: "text", text }], text, images: [], files: [], origin: "user" };
}

interface Rig {
  dir: string;
  fake: FakeCodex;
  provider: CodexProvider;
  events: ProviderEvent[];
  logs: string[];
  done(): Promise<void>;
}

async function rig(opts: Partial<CodexOptions> = {}, init?: unknown): Promise<Rig> {
  const dir = tmp();
  const fake = await FakeCodex.start(path.join(dir, "s.sock"), init);
  const logs: string[] = [];
  const provider = new CodexProvider(
    {
      config: { id: "pi_codex_test", kind: "codex", enabled: true, backend: "auto" },
      stateDir: path.join(dir, "state"),
      home: dir,
      env: {},
      log: (l) => logs.push(l),
    },
    { socket: fake.socket, exec: failExec, reconnectMinMs: 20, reconnectMaxMs: 50, ...opts },
  );
  fake.handlers.set("account/read", () => ({ account: { type: "apiKey" }, requiresOpenaiAuth: true }));
  fake.handlers.set("model/list", () => ({ data: [], nextCursor: null }));
  const events: ProviderEvent[] = [];
  provider.events.on((e) => events.push(e));
  return {
    dir,
    fake,
    provider,
    events,
    logs,
    async done() {
      try {
        await provider.dispose();
      } finally {
        await fake.close();
        fs.rmSync(dir, { recursive: true, force: true });
      }
    },
  };
}

/** A `codex` that must never be run (explicit sockets are connect-only). */
const failExec: Exec = async (file, args) => {
  throw new Error(`unexpected exec: ${file} ${args.join(" ")}`);
};

async function until(pred: () => boolean, ms = 5000): Promise<void> {
  const end = Date.now() + ms;
  while (!pred()) {
    if (Date.now() > end) throw new Error("condition not met in time");
    await new Promise((r) => setTimeout(r, 5));
  }
}

const THREAD_ID = "01a1fa3e-0061-7e63-844f-8fa25836991b";
const TURN_ID = "01a1fa3e-0086-76e0-b64c-b654bc53bcb8";

/** Minimal handlers for a thread that exists and is idle. */
function idleThread(fake: FakeCodex, id = THREAD_ID, status: unknown = { type: "idle" }): void {
  fake.handlers.set("thread/start", () => ({ thread: { id, status, cwd: "/work/fixture", source: "vscode" }, model: "model-1", reasoningEffort: null }));
  fake.handlers.set("thread/read", (p) => ({ thread: { id: p.threadId, status, cwd: "/work/fixture", source: "vscode" } }));
  fake.handlers.set("thread/resume", (p) => ({ thread: { id: p.threadId, status, cwd: "/work/fixture" }, model: "model-1" }));
}

test("Codex retention releases only its idle subscriber and verifies the complete native archive scope", async () => {
  const r = await rig();
  try {
    idleThread(r.fake);
    r.fake.handlers.set("turn/start", () => ({ turn: { id: TURN_ID, status: "inProgress" } }));
    r.fake.handlers.set("thread/unsubscribe", () => ({ status: "unsubscribed" }));
    await r.provider.startThread({ cwd: "/work/fixture" }, input("start fixture"));
    await assert.rejects(r.provider.releaseArchiveViews([THREAD_ID]), /active turn/);
    assert.equal(r.fake.requests("thread/unsubscribe").length, 0);
    r.fake.push({ method: "turn/completed", params: { threadId: THREAD_ID, turn: { id: TURN_ID, status: "completed", items: [] } } });
    await until(() => r.events.some((event) => event.type === "turnCompleted"));
    await r.provider.releaseArchiveViews([THREAD_ID, CHILD_ID]);
    await r.provider.releaseArchiveViews([THREAD_ID, CHILD_ID]);
    assert.deepEqual(r.fake.requests("thread/unsubscribe").map((request) => request.params.threadId), [THREAD_ID]);
    const root = { id: THREAD_ID, preview: "Archive fixture", createdAt: 1763700000, updatedAt: 1763700050,
      status: { type: "idle" }, cwd: "/work/fixture", source: "vscode" };
    const child = { ...subAgentThread(), parentThreadId: THREAD_ID, status: { type: "idle" } };
    let rootArchived = false;
    r.fake.handlers.set("thread/list", (params) => {
      const values = params.attachedToThreadId ? [] : params.ancestorThreadId
        ? (!params.archived && !params.includedThreadIds ? [child] : [])
        : params.archived === rootArchived ? [root] : [];
      return { data: values, nextCursor: null };
    });
    r.fake.handlers.set("thread/loaded/list", () => ({ data: [THREAD_ID], nextCursor: null }));
    const open = await r.provider.inspectArchiveScope(THREAD_ID, true);
    assert.deepEqual(open.map((member) => [member.info.native, member.scopeRoot, member.openReason]),
      [[THREAD_ID, THREAD_ID, null], [CHILD_ID, THREAD_ID, null]]);
    rootArchived = true;
    const mixed = await r.provider.inspectArchiveScope(THREAD_ID, true);
    assert.deepEqual(mixed.map((member) => [member.info.native, member.info.archived, member.scopeRoot]),
      [[THREAD_ID, true, THREAD_ID], [CHILD_ID, false, CHILD_ID]]);
    r.fake.handlers.set("thread/list", (params) => ({ data: params.archived ? [root] : [], nextCursor: null }));
    await assert.rejects(r.provider.inspectArchiveScope(THREAD_ID, true), /cannot report which conversations were started from this one/);
  } finally {
    await r.done();
  }
});

test("Codex archives an empty conversation it leaves out of its active listing", async () => {
  const r = await rig();
  try {
    let read: Record<string, unknown> = { id: THREAD_ID, preview: "", turns: [], status: { type: "notLoaded" },
      cwd: "/work/fixture", source: "vscode", ephemeral: false, attachedToThreadId: null, parentThreadId: null };
    r.fake.handlers.set("thread/read", () => {
      return "__error" in read ? read : { thread: read };
    });
    // Codex 0.175.0 lists no empty conversation in the active partition, with or without filters.
    r.fake.handlers.set("thread/list", () => ({ data: [], nextCursor: null }));
    r.fake.handlers.set("thread/loaded/list", () => ({ data: [], nextCursor: null }));
    const scope = await r.provider.inspectArchiveScope(THREAD_ID, true);
    assert.deepEqual(scope.map((member) => [member.info.native, member.info.archived, member.scopeRoot, member.openReason]),
      [[THREAD_ID, false, THREAD_ID, null]]);
    assert.equal(r.fake.requests("thread/read").at(-1)?.params.includeTurns, true);

    read = { ...read, preview: "Clonar repositório", turns: [{ id: TURN_ID }] };
    await assert.rejects(r.provider.inspectArchiveScope(THREAD_ID, true), /leaves this conversation out of its own list/);
    read = rpcError(-32600, `invalid paginated history lineage for ${THREAD_ID}: missing source rollout`);
    await assert.rejects(r.provider.inspectArchiveScope(THREAD_ID, true), /no longer has this conversation's saved history/);
    // An ignored ancestry filter returns every thread and still fails closed.
    read = { id: THREAD_ID, preview: "", turns: [], status: { type: "notLoaded" } };
    const other = { id: CHILD_ID, preview: "Other", status: { type: "idle" }, cwd: "/work/fixture", source: "vscode" };
    r.fake.handlers.set("thread/list", (params) => ({ data: params.archived || params.includedThreadIds ? [] : [other], nextCursor: null }));
    await assert.rejects(r.provider.inspectArchiveScope(THREAD_ID, true), /inconsistent list of the conversations started from this one/);
  } finally {
    await r.done();
  }
});

test("Codex reviews an unsaved empty conversation and tells a lost history apart", async () => {
  const r = await rig();
  try {
    r.fake.handlers.set("thread/list", () => ({ data: [], nextCursor: null }));
    r.fake.handlers.set("thread/loaded/list", () => ({ data: [], nextCursor: null }));
    // Codex 0.175.0 cannot list the turns of a conversation it has not saved yet.
    r.fake.handlers.set("thread/read", (params) => params.includeTurns
      ? rpcError(-32601, "list_turns is not supported yet")
      : { thread: { id: THREAD_ID, preview: "", status: { type: "idle" }, path: path.join(r.dir, "never-saved.jsonl") } });
    const scope = await r.provider.inspectArchiveScope(THREAD_ID, true);
    assert.deepEqual(scope.map((member) => member.info.native), [THREAD_ID]);
    r.fake.handlers.set("thread/read", () => rpcError(-32600, `invalid paginated history lineage for ${THREAD_ID}: missing source rollout`));
    await assert.rejects(r.provider.inspectArchiveScope(THREAD_ID, true),
      (error: Error) => error instanceof NativeHistoryMissing && /You can remove it from HIRD/.test(error.message));
  } finally {
    await r.done();
  }
});

test("Codex Delete read-back does not mistake an unlisted empty conversation for a removed one", async () => {
  const home = tmp();
  const r = await rig({}, { codexHome: home, userAgent: "codex/0.175.0", platformFamily: "unix", platformOs: "linux" });
  try {
    const rollout = path.join(home, "sessions", "rollout.jsonl");
    fs.mkdirSync(path.dirname(rollout), { recursive: true });
    fs.writeFileSync(rollout, "{}\n");
    const footprint = captureDeleteFootprint(home, [rollout], path.join(home, "sessions"));
    const createdAt = 1796827984;
    const member = { info: { native: THREAD_ID, title: null, preview: null, cwd: "/work", model: null,
      createdAt: new Date(createdAt * 1000).toISOString(), updatedAt: new Date(createdAt * 1000).toISOString(),
      originKind: "interactive" as const, archived: false }, scopeRoot: THREAD_ID, openReason: null, footprint };
    // Codex lists no conversation without messages, before or after a Delete.
    r.fake.handlers.set("thread/list", () => ({ data: [], nextCursor: null }));
    r.fake.handlers.set("thread/read", () => ({ thread: { id: THREAD_ID, preview: "", createdAt, status: { type: "notLoaded" } } }));
    assert.deepEqual(await r.provider.observeDelete(member), { disposition: "unchanged" });
    r.fake.handlers.set("thread/read", () => ({ thread: { id: THREAD_ID, preview: "", createdAt: createdAt + 1 } }));
    await assert.rejects(r.provider.observeDelete(member), /differs from the one HIRD reviewed/);
    fs.rmSync(rollout);
    r.fake.handlers.set("thread/read", () => rpcError(-32600, `thread not loaded: ${THREAD_ID}`));
    assert.deepEqual(await r.provider.observeDelete(member), { disposition: "removed" });
  } finally {
    await r.done();
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("Codex resolves a fork's session and waits for the worker launch hook", async () => {
  const r = await rig();
  let allow!: () => void;
  const permitted = new Promise<void>((resolve) => { allow = resolve; });
  try {
    r.fake.handlers.set("thread/read", (p) => ({ thread: { id: p.threadId, sessionId: "root-session" } }));
    assert.equal(await r.provider.workerSessionId("parent-fork"), "root-session");
    r.fake.handlers.set("thread/start", () => ({ thread: { id: THREAD_ID, sessionId: "worker-session", status: { type: "idle" } } }));
    r.fake.handlers.set("thread/delete", () => ({}));
    r.fake.handlers.set("turn/start", () => ({ turn: { id: TURN_ID, status: "inProgress" } }));
    let ids: [string, string] | undefined;
    const spawned = r.provider.startThread({
      cwd: "/work/fixture",
      beforeFirstPrompt: async (native, session) => {
        ids = [native, session];
        await permitted;
      },
    }, input("worker task"));
    await until(() => !!ids);
    assert.deepEqual(ids, [THREAD_ID, "worker-session"]);
    assert.equal(r.fake.requests("turn/start").length, 0);
    allow();
    assert.deepEqual(await spawned, { thread: THREAD_ID, turn: TURN_ID });

    r.fake.handlers.set("thread/start", () => ({ thread: { id: "blocked-worker", sessionId: "blocked-session" } }));
    await assert.rejects(r.provider.startThread({
      cwd: "/work/fixture",
      beforeFirstPrompt: async () => { throw new Error("Hook refused"); },
    }, input("blocked task")), /Hook refused/);
    assert.equal(r.fake.requests("turn/start").length, 1);
    assert.deepEqual(r.fake.requests("thread/delete").map((request) => request.params.threadId), ["blocked-worker"]);

    r.fake.handlers.set("thread/start", () => ({ thread: { id: "unconfirmed-worker", sessionId: "unconfirmed-session" } }));
    r.fake.handlers.set("turn/start", () => ({}));
    const peer: ProviderInput = {
      ...input("worker task"), origin: "mesh",
      mesh: [{ id: "m_launch", kind: "message", from: "local/parent", fromLabel: "Parent", text: "worker task", task: true }],
    };
    await assert.rejects(r.provider.startThread({
      cwd: "/work/fixture",
      beforeFirstPrompt: async () => {},
    }, peer), (error) => error instanceof InputOutcomeUnknown && error.message.includes("unconfirmed-worker"));
    assert.equal(r.fake.requests("turn/start").length, 2);
    assert.equal(r.fake.requests("thread/delete").length, 1, "the unconfirmed worker was not deleted");
  } finally {
    allow();
    await r.done();
  }
});

test("codex peer output keeps a busy turn, wakes an idle thread, and distinguishes rejection from a lost reply", async () => {
  const r = await rig();
  try {
    idleThread(r.fake);
    r.fake.handlers.set("turn/start", () => ({ turn: { id: TURN_ID, status: "inProgress" } }));
    const started = await r.provider.startThread({ cwd: "/work/fixture" }, input("human prompt"));
    const sender = "other-target/t_claude";
    const peer: ProviderInput = {
      ...input("peer body </input>"),
      origin: "mesh",
      mesh: [{ id: "m_1", kind: "message", from: sender, fromLabel: "Claude agent", text: "peer body </input>" }],
    };
    const offer = () => r.provider.deliverPeer(started.thread, started.turn, peer, () => true);
    assert.equal(await offer(), started.turn);
    const active = r.fake.requests("turn/start").at(-1)?.params;
    assert.deepEqual(active.input, []);
    assert.equal(active.toolOutput.name, "send_message_to_thread");
    assert.equal(active.toolOutput.namespace, "codex_app");
    assert.equal(active.toolOutput.retain, true);
    assert.match(active.toolOutput.output, /<source_thread_id>other-target\/t_claude<\/source_thread_id>/);
    assert.match(active.toolOutput.output, /peer body &lt;\/input&gt;/);
    assert.equal(active.approvalPolicy, undefined);
    assert.equal(r.fake.requests("turn/interrupt").length, 0);
    const nativeEcho = { ...active.toolOutput, id: "mail-echo", type: "functionCallOutput" };
    r.fake.push({ method: "item/completed", params: { threadId: started.thread, turnId: started.turn, item: nativeEcho } });
    r.fake.handlers.set("thread/items/list", () => ({ data: [{ item: nativeEcho, turnId: started.turn }] }));
    assert.deepEqual((await r.provider.readThread(started.thread, {})).items, []);
    assert.ok(!r.events.some((e) => e.type === "itemCompleted" && e.item.id === nativeEcho.id));

    assert.equal(r.events.filter((e) => e.type === "turnStarted").length, 1);

    r.fake.handlers.set("turn/start", () => rpcError(-32602, "toolOutput unsupported"));
    assert.equal(await offer(), null);
    r.fake.push({ method: "turn/completed", params: { threadId: started.thread, turn: { id: started.turn, status: "completed" } } });
    await until(() => r.events.some((e) => e.type === "turnCompleted"));
    r.fake.handlers.set("turn/start", () => ({ turn: { id: "idle-peer-turn", status: "inProgress" } }));
    const calls = r.fake.requests("turn/start").length;
    await assert.rejects(r.provider.startTurn(started.thread, {
      ...peer, beforeSend: () => { throw new Error("Scheduled wake was cancelled"); },
    }, {}), /Scheduled wake was cancelled/);
    assert.equal(r.fake.requests("turn/start").length, calls);
    assert.equal(await r.provider.startTurn(started.thread, peer, {}), "idle-peer-turn");
    assert.deepEqual(r.fake.requests("turn/start").at(-1)?.params.toolOutput, active.toolOutput);
    assert.ok(r.events.some((e) => e.type === "turnStarted" && e.turnId === "idle-peer-turn" && e.origin === "mesh"));

    r.fake.handlers.set("turn/start", () => {
      r.fake.push({ method: "turn/completed", params: { threadId: started.thread, turn: { id: "idle-peer-turn", status: "completed" } } });
      r.fake.push({ method: "turn/started", params: { threadId: started.thread, turn: { id: "boundary-race", status: "inProgress" } } });
      return { turn: { id: "boundary-race", status: "inProgress" } };
    });
    assert.equal(await r.provider.deliverPeer(started.thread, "idle-peer-turn", peer, () => true), "boundary-race");
    assert.ok(r.events.some((e) => e.type === "turnStarted" && e.turnId === "boundary-race" && e.origin === "mesh"));

    r.fake.handlers.set("turn/start", () => { r.fake.dropConnections(); return {}; });
    await assert.rejects(r.provider.deliverPeer(started.thread, "boundary-race", peer, () => true), InputOutcomeUnknown);
    assert.equal(r.fake.requests("turn/start").length, 6);
  } finally {
    await r.done();
  }
});

for (const { name, status, stream } of fixture<{ cases: Array<{ name: string; status: string; stream: Msg[] }> }>("hooks-0.174.0.json").cases) {
  test(`Codex app-server 0.174.0: ${name} ${status}`, async () => {
    const r = await rig();
    try {
      const threadId = stream[0]!.params.threadId;
      const turnId = stream.find((entry) => entry.method === "turn/started")!.params.turn.id;
      idleThread(r.fake, threadId);
      r.fake.handlers.set("turn/start", () => ({ turn: { id: turnId } }));
      r.fake.handlers.set("turn/interrupt", () => ({}));
      const started = await r.provider.startThread({ cwd: r.dir }, input("Hook probe"));

      const end = stream.find((message) => message.method === "turn/completed")!;
      for (const row of stream) if (row !== end) r.fake.push(row);
      await until(() => r.events.some((e) => e.type === "itemCompleted" && e.item.kind === "notice" && e.item.text.startsWith(name)));
      assert.equal(r.events.some((e) => e.type === "turnCompleted"), false, "a hook outcome alone does not end the turn");
      if (status === "interrupted") {
        await r.provider.interrupt(started.thread, turnId);
        assert.equal(r.fake.requests("turn/interrupt").length, 1);
      }

      r.fake.push(end);
      await until(() => r.events.some((e) => e.type === "turnCompleted"));
      const terminal = r.events.find((e) => e.type === "turnCompleted")!;
      assert.equal(terminal.status, status);
      const hookEvents = r.events.flatMap((e) => e.type === "itemCompleted" && e.item.kind === "notice" && e.item.text.startsWith(name) ? [e.item] : []);
      const expectedCount = name === "Stop hook blocked" ? stream.filter((row) => row.method === "hook/completed" && row.params.run.status === "blocked").length : 1;
      assert.equal(hookEvents.length, expectedCount);
      assert.ok(hookEvents.every((item) => item.turnId === turnId && item.text.startsWith(name)));
      assert.ok(hookEvents.every((item) => /missing\.py|hook exited with code|fixture-stopped/.test(item.body ?? "")));
      assert.equal(hookEvents.at(-1)!.text, name, "the journal formats the durable count");
      assert.equal(new Set(hookEvents.map((item) => item.id)).size, 1, "repetitions update the same item");
    } finally {
      await r.done();
    }
  });
}

for (const activity of ["model output", "both blocked"] as const) {
  test(`a Codex steer acknowledgement with no user item echo: ${activity}`, async () => {
    const { cases } = fixture<{ cases: Array<{ name: string; status: string; stream: Msg[] }> }>("hooks-0.174.0.json");
    const { stream } = activity === "both blocked"
      ? fixture<{ stream: Msg[] }>("hook-steer-before-admission-0.174.0.json")
      : cases.find(({ name, status }) => name.startsWith("UserPromptSubmit hook blocked") && status === "completed")!;
    const block = stream.find(({ method, params }) => method === "hook/completed" && params.run.status === "blocked")!;
    const firstHook = stream.find(({ method }) => method === "hook/started")!;
    const end = stream.find(({ method }) => method === "turn/completed")!;
    const { threadId, turnId } = block.params;
    const r = await rig();
    try {
      idleThread(r.fake, threadId);
      r.fake.handlers.set("turn/start", () => ({ turn: { id: turnId } }));
      r.fake.handlers.set("turn/steer", () => {
        if (activity === "model output") r.fake.push(block);
        return stream.find(({ id }) => id === 6)?.result ?? { turnId };
      });
      await r.provider.startThread({ cwd: r.dir }, input("Hook probe"));
      if (activity === "both blocked") r.fake.push(firstHook);
      await r.provider.steer(threadId, turnId, input("OnlyBlock"));
      if (activity === "both blocked") {
        // The first hook was still running when Codex acknowledged the steering RPC.
        // Neither prompt is admitted, and Codex finishes with its usual completed frame.
        for (const row of stream.slice(stream.findIndex(({ id }) => id === 6) + 1)) {
          if (row !== end) r.fake.push(row);
        }
      } else {
        r.fake.push({ method: "item/completed", params: { threadId, turnId, item: {
          id: "native-model-output", type: "agentMessage", text: "The first prompt reached the model.",
        } } });
      }
      r.fake.push(end);
      await until(() => r.events.some((event) => event.type === "turnCompleted"));
      const terminal = r.events.find((event) => event.type === "turnCompleted")!;
      assert.equal(terminal.status, activity === "both blocked" ? "failed" : "completed");
      if (activity === "both blocked") assert.match(terminal.error ?? "", /missing\.py/);
      const notice = r.events.find((event) => event.type === "itemCompleted" && event.item.kind === "notice");
      assert.ok(notice?.type === "itemCompleted" && notice.item.kind === "notice");
      assert.equal(notice.item.noticeKind, "warning", "a steer RPC labels the diagnostic, not turn admission");
    } finally {
      await r.done();
    }
  });
}

test("Codex retains the native wake marker in both history readers", async () => {
  const r = await rig();
  try {
    idleThread(r.fake);
    const id = "m_wake_00000000-0000-4000-8000-000000000001_1";
    const body = scheduledWakeFrame(id, "HIRD: Scheduled wake 1 of 1 requested by this thread.");
    const item = {
      id: "native-wake", type: "functionCallOutput", name: "send_message_to_thread", namespace: "codex_app",
      output: `<codex_delegation>\n  <source_thread_id>hird</source_thread_id>\n  <input>[HIRD peer message: ${id}]\n${body}</input>\n</codex_delegation>`,
    };
    r.fake.handlers.set("thread/items/list", () => ({ data: [{ item, turnId: TURN_ID }] }));
    const paged = await r.provider.readThread(THREAD_ID, {});
    assert.equal(paged.items[0]?.kind, "notice");
    assert.ok(paged.items[0]?.kind === "notice" && paged.items[0].body?.includes(body));
    assert.equal(paged.items[0]?.turnId, TURN_ID);
    r.fake.handlers.set("thread/items/list", () => rpcError(-32601, "no paging"));
    r.fake.handlers.set("thread/read", () => ({ thread: { id: THREAD_ID, turns: [{ id: TURN_ID, status: "completed", items: [item] }] } }));
    assert.deepEqual((await r.provider.readThread(THREAD_ID, {})).items, paged.items);
  } finally {
    await r.done();
  }
});

test("Codex rechecks the wake fence after an explicit peer refusal", async () => {
  const r = await rig();
  try {
    idleThread(r.fake);
    let composerPending = false;
    let checks = 0;
    r.fake.handlers.set("turn/start", () => {
      composerPending = true;
      return rpcError(-32602, "toolOutput unsupported");
    });
    const wake: ProviderInput = {
      ...input("wake"),
      origin: "mesh",
      mesh: [{ id: "m_wake_test", kind: "notice", wake: true, from: "hird", fromLabel: "HIRD", text: "wake" }],
      beforeSend: () => {
        checks++;
        if (composerPending) throw new Error("Composer message has priority");
      },
    };
    await assert.rejects(r.provider.startTurn(THREAD_ID, wake, {}), error =>
      error instanceof Error && !(error instanceof InputOutcomeUnknown) && error.message === "Composer message has priority");
    assert.equal(checks, 2);
    assert.equal(r.fake.requests("turn/start").length, 1);
    assert.ok(r.fake.requests("turn/start")[0]?.params.toolOutput);
  } finally {
    await r.done();
  }
});

test("codex: a recorded turn — reasoning, a command behind an approval, input from another client, usage", async () => {
  const r = await rig();
  try {
    const fx = fixture<{ steps: Step[] }>("turn-approval.json");
    const script = r.fake.run(fx.steps);
    const started = await r.provider.startThread({ cwd: "/work/fixture" }, input("Run the shell command `echo hird-fixture` and then reply with just the word done."));
    assert.equal(started.thread, THREAD_ID);
    assert.equal(started.turn, TURN_ID);

    await until(() => r.events.some((e) => e.type === "requestRaised"));
    const raised = r.events.find((e) => e.type === "requestRaised") as Extract<ProviderEvent, { type: "requestRaised" }>;
    assert.equal(raised.thread, THREAD_ID);
    assert.equal(raised.turnId, TURN_ID);
    assert.equal(raised.request.requestKind, "approval");
    const req = raised.request as any;
    assert.equal(req.approvalKind, "command");
    assert.equal(req.command, "/bin/bash -lc 'echo hird-fixture'");
    // Exactly the decisions Codex offered, in its order.
    assert.deepEqual(req.decisions.map((d: any) => d.id), ["accept", "acceptWithExecpolicyAmendment", "cancel"]);
    assert.deepEqual(req.decisions.map((d: any) => d.kind), ["allow", "allowAlways", "abort"]);
    // Not answered by the provider on its own.
    assert.equal(r.fake.replies.size, 0);
    await r.provider.respond(THREAD_ID, raised.requestId, { requestKind: "approval", decision: "accept" });

    await script;
    await until(() => r.events.some((e) => e.type === "turnCompleted"));
    assert.deepEqual(r.fake.replies.get(0), { decision: "accept" });

    const evs = r.events.filter((e) => "thread" in e && (e as { thread: string }).thread === THREAD_ID);
    // turnStarted first, with the id startThread returned.
    const firstTurnEvent = evs.findIndex((e) => e.type === "turnStarted");
    assert.ok(firstTurnEvent >= 0);
    assert.equal((evs[firstTurnEvent] as any).turnId, TURN_ID);
    assert.ok(evs.slice(0, firstTurnEvent).every((e) => e.type !== "itemStarted" && e.type !== "itemDelta"));
    assert.equal(r.events.filter((e) => e.type === "turnStarted").length, 1);

    // The input hirdd sent is not echoed; the one another client joined into the turn is.
    const users = evs.filter((e) => e.type === "itemStarted" && e.item.kind === "userMessage").map((e: any) => e.item.parts[0].text);
    assert.deepEqual(users, ["(second input: no extra work needed)"]);

    // Reasoning streamed as deltas, then completed with the full summary.
    const rsDeltas = evs.filter((e) => e.type === "itemDelta" && e.field === "reasoning").map((e: any) => e.delta).join("");
    assert.equal(rsDeltas, "Checking how to run the command.");
    const rs = evs.find((e) => e.type === "itemCompleted" && e.item.kind === "reasoning") as any;
    assert.equal(rs.item.reasoning, "Checking how to run the command.");
    assert.equal(rs.item.summary, true);

    // Agent text streamed and completed.
    const msgDeltas = evs.filter((e) => e.type === "itemDelta" && e.field === "text").map((e: any) => e.delta).join("");
    assert.ok(msgDeltas.startsWith("Running the command."));
    const msgs = evs.filter((e) => e.type === "itemCompleted" && e.item.kind === "agentMessage").map((e: any) => e.item.text);
    assert.deepEqual(msgs, ["Running the command.", "done"]);

    // The command: started in progress, output streamed, completed with exit code and output.
    const cmdStart = evs.find((e) => e.type === "itemStarted" && e.item.kind === "toolCall") as any;
    assert.equal(cmdStart.item.tool, "command");
    assert.equal(cmdStart.item.status, "inProgress");
    const out = evs.filter((e) => e.type === "itemDelta" && e.field === "output").map((e: any) => e.delta).join("");
    assert.equal(out, "hird-fixture\n");
    const cmdDone = evs.find((e) => e.type === "itemCompleted" && e.item.kind === "toolCall") as any;
    assert.equal(cmdDone.item.status, "completed");
    assert.equal(cmdDone.item.exitCode, 0);
    assert.equal(cmdDone.item.output, "hird-fixture\n");
    assert.equal(cmdDone.item.cwd, "/work/fixture");

    // The approval is confirmed by Codex (serverRequest/resolved), as answered by this client.
    const resolved = evs.find((e) => e.type === "requestResolved") as any;
    assert.equal(resolved.requestId, raised.requestId);
    assert.equal(resolved.by, "client");

    // Usage and the end of the turn.
    const usage = evs.filter((e) => e.type === "usageUpdated") as any[];
    assert.ok(usage.length > 0);
    assert.equal(typeof usage.at(-1).tokens.total, "number");
    assert.equal(typeof usage.at(-1).context.window, "number");
    const done = evs.find((e) => e.type === "turnCompleted") as any;
    assert.equal(done.turnId, TURN_ID);
    assert.equal(done.status, "completed");
    assert.equal(done.usage.total, usage.at(-1).tokens.total);

    // What hirdd sent: thread/start with the cwd; turn/start with a client message id, no model.
    const ts = r.fake.requests("thread/start")[0]!;
    assert.equal(ts.params.cwd, "/work/fixture");
    const tu = r.fake.requests("turn/start")[0]!;
    assert.equal(tu.params.threadId, THREAD_ID);
    assert.equal(typeof tu.params.clientUserMessageId, "string");
    assert.equal(tu.params.model, undefined);
    assert.equal(tu.params.input[0].type, "text");
    // The experimental API is requested (for availableDecisions and requestUserInput).
    assert.equal(r.fake.requests("initialize")[0]!.params.capabilities.experimentalApi, true);
    assert.ok(r.fake.received.some((m) => m.method === "initialized" && m.id === undefined));
    r.fake.handlers.set("thread/read", (p) => ({ thread: { id: p.threadId, status: { type: "idle" } } }));
    assert.equal(await r.provider.runningTurn(THREAD_ID), null);
  } finally {
    await r.done();
  }
});

test("codex: requestUserInput becomes a question (options, isOther, isSecret) and the answer is converted", async () => {
  const r = await rig();
  try {
    const fx = fixture<any>("user-input.json");
    idleThread(r.fake);
    r.fake.handlers.set("turn/start", () => ({ turn: { id: fx.turn, status: "inProgress", items: [] } }));
    await r.provider.startThread({ cwd: "/work/fixture" }, input("go"));
    r.fake.push(fx.request);
    await until(() => r.events.some((e) => e.type === "requestRaised"));
    const raised = r.events.find((e) => e.type === "requestRaised") as any;
    assert.equal(raised.request.requestKind, "question");
    assert.equal(raised.blocking, true);
    assert.equal(raised.turnId, fx.turn);
    assert.equal(r.provider.questionDecline(THREAD_ID, raised.requestId), undefined);
    assert.equal(r.provider.questionDismissStopsTurn(THREAD_ID, raised.requestId, fx.turn), true);
    assert.equal(r.provider.questionDismissStopsTurn(THREAD_ID, raised.requestId, "other-turn"), false);
    const [q1, q2] = raised.request.questions;
    assert.equal(q1.id, "approach");
    assert.equal(q1.header, "Approach");
    assert.equal(q1.text, "Which fix do you want?");
    assert.deepEqual(q1.options.map((o: any) => o.label), ["Patch the decoder", "Rewrite the framing"]);
    assert.equal(q1.allowOther, true);
    assert.equal(q1.secret, false);
    assert.equal(q2.id, "token");
    assert.equal(q2.secret, true);
    assert.equal(q2.allowOther, true, "a question with no options takes free text");
    await r.provider.respond(THREAD_ID, raised.requestId, {
      requestKind: "question",
      answers: { approach: { selected: ["Patch the decoder"] }, token: { other: "s3cret-value" } },
    });
    await until(() => r.fake.replies.has(fx.request.id));
    assert.deepEqual(r.fake.replies.get(fx.request.id), fx.expectedResponse);
    assert.ok(!r.events.some((e) => e.type === "requestResolved"), "confirmed only once Codex says so");
    r.fake.push(fx.resolved);
    await until(() => r.events.some((e) => e.type === "requestResolved"));
    const res = r.events.find((e) => e.type === "requestResolved") as any;
    assert.equal(res.by, "client");
  } finally {
    await r.done();
  }
});

test("codex: native form decline sends no input and waits for the request acknowledgement", async () => {
  const r = await rig();
  try {
    idleThread(r.fake);
    r.fake.handlers.set("turn/start", () => ({ turn: { id: TURN_ID, status: "inProgress", items: [] } }));
    await r.provider.startThread({ cwd: "/work/fixture" }, input("go"));
    const id = 87;
    r.fake.push({ id, method: "mcpServer/elicitation/request", params: {
      threadId: THREAD_ID, turnId: TURN_ID, serverName: "fields", mode: "form",
      message: "Request some fields", requestedSchema: { type: "object", properties: {} },
    } });
    await until(() => r.events.some(e => e.type === "requestRaised"));
    const raised = r.events.find(e => e.type === "requestRaised")!;
    assert.equal(raised.request.requestKind, "form");
    assert.equal(r.provider.questionDismissStopsTurn(THREAD_ID, raised.requestId, TURN_ID), false);
    let confirmed = false;
    const result = r.provider.questionDecline(THREAD_ID, raised.requestId)!().then(() => { confirmed = true; });
    await until(() => r.fake.replies.has(id));
    assert.deepEqual(r.fake.replies.get(id), { action: "decline", content: null, _meta: null });
    assert.equal(confirmed, false);
    r.fake.push({ method: "serverRequest/resolved", params: { threadId: THREAD_ID, requestId: id } });
    await result;
    assert.equal(confirmed, true);
  } finally {
    await r.done();
  }
});

test("codex: a request answered by another client resolves elsewhere; an unanswered one expires with its turn", async () => {
  const r = await rig();
  try {
    idleThread(r.fake);
    r.fake.handlers.set("turn/start", () => ({ turn: { id: TURN_ID, status: "inProgress", items: [] } }));
    await r.provider.startThread({ cwd: "/work/fixture" }, input("go"));
    const p = (itemId: string) => ({ threadId: THREAD_ID, turnId: TURN_ID, itemId, startedAtMs: 0, reason: null });
    r.fake.push({ id: 7, method: "item/fileChange/requestApproval", params: { ...p("patch-1"), grantRoot: null } });
    r.fake.push({ id: 8, method: "item/permissions/requestApproval", params: { ...p("perm-1"), cwd: "/work/fixture", environmentId: null, permissions: { network: { enabled: true }, fileSystem: null } } });
    await until(() => r.events.filter((e) => e.type === "requestRaised").length === 2);
    const [file, perm] = r.events.filter((e) => e.type === "requestRaised") as any[];
    // Without availableDecisions, Codex's stable set for file changes.
    assert.deepEqual(file.request.decisions.map((d: any) => d.id), ["accept", "acceptForSession", "decline", "cancel"]);
    assert.equal(perm.request.approvalKind, "permission");
    r.fake.push({ method: "serverRequest/resolved", params: { threadId: THREAD_ID, requestId: 7 } });
    await until(() => r.events.some((e) => e.type === "requestResolved"));
    assert.equal((r.events.find((e) => e.type === "requestResolved") as any).by, "elsewhere");
    r.fake.push({ method: "turn/completed", params: { threadId: THREAD_ID, turn: { id: TURN_ID, status: "interrupted", items: [], error: null } } });
    await until(() => r.events.some((e) => e.type === "turnCompleted"));
    assert.ok(r.events.some((e) => e.type === "requestExpired" && e.requestId === perm.requestId));
    assert.equal((r.events.find((e) => e.type === "turnCompleted") as any).status, "interrupted");
    // A permission grant is sent with the requested profile and scope.
    r.fake.push({ id: 9, method: "item/permissions/requestApproval", params: { ...p("perm-2"), cwd: "/w", environmentId: null, permissions: { network: { enabled: true }, fileSystem: null } } });
    await until(() => r.events.filter((e) => e.type === "requestRaised").length === 3);
    const perm2 = r.events.filter((e) => e.type === "requestRaised").at(-1) as any;
    await r.provider.respond(THREAD_ID, perm2.requestId, { requestKind: "approval", decision: "grantSession" });
    await until(() => r.fake.replies.has(9));
    assert.deepEqual(r.fake.replies.get(9), { permissions: { network: { enabled: true } }, scope: "session" });
    // A decision Codex did not offer is refused, not guessed.
    r.fake.push({ id: 10, method: "item/fileChange/requestApproval", params: { ...p("patch-2"), grantRoot: null } });
    await until(() => r.events.filter((e) => e.type === "requestRaised").length === 4);
    const file2 = r.events.filter((e) => e.type === "requestRaised").at(-1) as any;
    await assert.rejects(r.provider.respond(THREAD_ID, file2.requestId, { requestKind: "approval", decision: "allowAlways" }));
  } finally {
    await r.done();
  }
});

test("codex: a request re-delivered after a new subscription is the same request", async () => {
  const r = await rig();
  try {
    idleThread(r.fake);
    r.fake.handlers.set("turn/start", () => ({ turn: { id: TURN_ID, status: "inProgress", items: [] } }));
    await r.provider.startThread({ cwd: "/work/fixture" }, input("go"));
    const params = { kind: "command", threadId: THREAD_ID, turnId: TURN_ID, itemId: "exec-1", startedAtMs: 0, environmentId: null, command: "ls" };
    r.fake.push({ id: 0, method: "item/commandExecution/requestApproval", params });
    r.fake.push({ id: 5, method: "item/commandExecution/requestApproval", params });
    await until(() => r.fake.received.length > 0);
    await new Promise((res) => setTimeout(res, 50));
    const raised = r.events.filter((e) => e.type === "requestRaised") as any[];
    assert.equal(raised.length, 1);
    await r.provider.respond(THREAD_ID, raised[0].requestId, { requestKind: "approval", decision: "accept" });
    await until(() => r.fake.replies.has(5));
    assert.ok(!r.fake.replies.has(0), "answered under the id Codex re-sent it with");
  } finally {
    await r.done();
  }
});

test("codex: native fork, with the mesh hook's config and developer instructions passed through", async () => {
  const r = await rig();
  try {
    const fx = fixture<any>("fork.json");
    const src = fx.fork.thread.forkedFromId as string;
    r.fake.handlers.set("thread/turns/list", () => fx.sourceTurns);
    r.fake.handlers.set("thread/fork", () => fx.fork);
    const seen: any[] = [];
    r.provider.setThreadSetupHook((req) => {
      seen.push(req);
      return { config: { "mcp_servers.hird": { command: "/opt/hirdd", args: ["mcp"], env: { HIRD_TICKET: "t-1" } } }, developerInstructions: "You are agent A." };
    });
    const forked = await r.provider.forkThread(src, { cwd: "/work/fixture" });
    assert.equal(forked, fx.fork.thread.id);
    const req = r.fake.requests("thread/fork")[0]!;
    assert.equal(req.params.threadId, src);
    assert.equal(req.params.lastTurnId, undefined, "no running turn: fork everything");
    assert.equal(req.params.excludeTurns, true);
    assert.deepEqual(req.params.config, { "mcp_servers.hird": { command: "/opt/hirdd", args: ["mcp"], env: { HIRD_TICKET: "t-1" } } });
    assert.equal(req.params.developerInstructions, "You are agent A.");
    assert.deepEqual(seen, [{ phase: "fork", thread: src, cwd: "/work/fixture" }]);
    r.fake.push(fx.forkStarted);
    await until(() => r.events.some((e) => e.type === "threadChanged"));
    const changed = r.events.find((e) => e.type === "threadChanged") as any;
    assert.equal(changed.info.native, forked);
    assert.equal(changed.info.forkedFrom, src);
    // The fork is held by this connection: free.
    r.fake.handlers.set("thread/read", (p) => ({ thread: { id: p.threadId, status: { type: "idle" } } }));
    assert.deepEqual(await r.provider.control(forked), { external: false });

    // Fork of a thread mid-turn: from the last completed turn.
    r.fake.handlers.set("thread/turns/list", () => ({ data: [{ id: "t-running", status: "inProgress" }, { id: "t-done", status: "completed" }], nextCursor: null }));
    await r.provider.forkThread(src, { cwd: "/work/fixture" });
    assert.equal(r.fake.requests("thread/fork")[1]!.params.lastTurnId, "t-done");
  } finally {
    await r.done();
  }
});

test("codex: the mesh hook reaches thread/start and thread/resume", async () => {
  const r = await rig();
  try {
    idleThread(r.fake, THREAD_ID, { type: "notLoaded" });
    r.fake.handlers.set("thread/start", () => ({ thread: { id: THREAD_ID, status: { type: "idle" } } }));
    r.fake.handlers.set("turn/start", () => ({ turn: { id: TURN_ID, status: "inProgress" } }));
    r.provider.setThreadSetupHook((req) => ({ config: { "mcp_servers.hird": { command: "/x" } }, developerInstructions: `identity for ${req.phase}${req.spawnedBy ? `, worker of ${req.spawnedBy}` : ""}` }));
    // A worker's parent reaches the hook before Codex has the thread's id (P442).
    await r.provider.startThread({ cwd: "/work/fixture", spawnedBy: "tg_a/t_lead" }, input("go"));
    const st = r.fake.requests("thread/start")[0]!.params;
    assert.deepEqual(st.config, { "mcp_servers.hird": { command: "/x" } });
    assert.equal(st.developerInstructions, "identity for start, worker of tg_a/t_lead");
    await r.provider.dispose();

    const r2 = await rig();
    try {
      idleThread(r2.fake, "other-thread", { type: "notLoaded" });
      r2.fake.handlers.set("turn/start", () => ({ turn: { id: "t2", status: "inProgress" } }));
      r2.provider.setThreadSetupHook((req) => ({ developerInstructions: `identity for ${req.phase} of ${req.thread}` }));
      await r2.provider.startTurn("other-thread", input("hi"), {});
      const rs = r2.fake.requests("thread/resume")[0]!.params;
      assert.equal(rs.developerInstructions, "identity for resume of other-thread");
      assert.equal(rs.config, undefined);
    } finally {
      await r2.done();
    }
  } finally {
    await r.done();
  }
});

test("codex: probe lists every model page, efforts and modalities as reported, and the store identity", async () => {
  const fx = fixture<any>("models.json");
  const r = await rig({}, fx.initialize);
  try {
    assert.ok(fx.pages.length > 1, "the fixture spans several pages");
    r.fake.handlers.set("account/read", () => ({ account: { type: "chatgpt", email: "user@example.com", planType: "redacted" }, requiresOpenaiAuth: true }));
    r.fake.handlers.set("model/list", (p) => {
      const i = p.cursor ? fx.pages.findIndex((_pg: any, k: number) => k > 0 && fx.pages[k - 1].nextCursor === p.cursor) : 0;
      return fx.pages[i];
    });
    const probe = await r.provider.probe();
    assert.equal(probe.status, "ready");
    assert.equal(probe.backend, "daemon");
    assert.equal(probe.harnessVersion, serverVersion(fx.initialize.userAgent));
    assert.equal(probe.store.home, fx.initialize.codexHome);
    assert.match(probe.store.key ?? "", /^codex:[0-9a-f]{16}$/);
    assert.equal(probe.store.account, "user@example.com");
    assert.equal(probe.modelsComplete, true);
    const all = fx.pages.flatMap((p: any) => p.data);
    assert.equal(probe.models.length, all.length);
    for (const m of all) {
      const got = probe.models.find((x) => x.id === m.model)!;
      assert.ok(got, `model ${m.model} is listed`);
      assert.equal(got.displayName, m.displayName);
      assert.equal(got.hidden, m.hidden);
      assert.equal(got.isDefault, m.isDefault);
      assert.deepEqual(got.efforts!.map((e) => e.id), m.supportedReasoningEfforts.map((e: any) => e.reasoningEffort));
      assert.equal(got.defaultEffort, m.defaultReasoningEffort);
      const img = got.capabilities!.find((c) => c.capability === "imageInput")!.support;
      assert.equal(img, m.inputModalities.includes("image") ? "supported" : "unsupported");
    }
    for (const req of r.fake.requests("model/list")) assert.equal(req.params.includeHidden, true);
    assert.equal(r.fake.requests("model/list").length, fx.pages.length);
    assert.ok(probe.capabilities.includes("approvals") && probe.capabilities.includes("userQuestions") && probe.capabilities.includes("threadFork"));
    assert.ok(!probe.capabilities.includes("meshTools"), "not until the MCP server is attached (WP7)");

    // A listing that fails part-way is partial — models are never declared gone after it.
    r.fake.handlers.set("model/list", (p) => (p.cursor ? rpcError(-32603, "boom") : fx.pages[0]));
    const partial = await r.provider.probe();
    assert.equal(partial.modelsComplete, false);
    assert.equal(partial.models.length, fx.pages[0].data.length);

    // Not signed in.
    r.fake.handlers.set("account/read", () => ({ account: null, requiresOpenaiAuth: true }));
    assert.equal((await r.provider.probe()).status, "needsAuth");
  } finally {
    await r.done();
  }
});

test("codex: thread listing asks for every source kind, then archived threads; origin from the source", async () => {
  const fx = fixture<any>("threads.json");
  const r = await rig();
  try {
    r.fake.handlers.set("thread/list", (p) => (p.archived ? fx.archived : fx.active));
    const all: any[] = [];
    let cursor: string | null | undefined = null;
    for (let i = 0; i < 10; i++) {
      const page = await r.provider.scanThreads({ cursor, limit: 50 });
      assert.notEqual(page.complete, false);
      all.push(...page.threads);
      cursor = page.cursor;
      if (!cursor) break;
    }
    const reqs = r.fake.requests("thread/list");
    assert.equal(reqs.length, 2);
    assert.equal(reqs[0]!.params.archived, false);
    assert.equal(reqs[1]!.params.archived, true);
    for (const q of reqs) assert.ok(Array.isArray(q.params.sourceKinds) && q.params.sourceKinds.length >= 2, "never the default (interactive-only) filter");
    assert.equal(all.length, fx.active.data.length + fx.archived.data.length);
    for (const t of fx.active.data) {
      const got = all.find((x) => x.native === t.id && !x.archived);
      assert.ok(got);
      const kind = typeof t.source === "string" ? t.source : Object.keys(t.source)[0];
      assert.equal(got.originKind, kind === "cli" || kind === "vscode" ? "interactive" : "programmatic");
      assert.equal(got.cwd, t.cwd);
      assert.equal(got.title, t.name ?? null);
      assert.equal(got.createdAt, new Date(t.createdAt * 1000).toISOString());
    }
    assert.ok(all.some((x) => x.originKind === "programmatic") && all.some((x) => x.originKind === "interactive"));
    assert.ok(all.filter((x) => x.archived).length === fx.archived.data.length);

    // An older daemon that rejects a kind it does not know: ask again with the kinds it has.
    let calls = 0;
    r.fake.handlers.set("thread/list", (p) => {
      calls++;
      if (p.sourceKinds.includes("subAgentOther")) return rpcError(-32600, "Invalid request: unknown variant `subAgentOther`, expected one of `cli`, `vscode`, `exec`");
      return fx.active;
    });
    const page = await r.provider.scanThreads({ cursor: null });
    assert.equal(calls, 2);
    assert.equal(page.threads.length, fx.active.data.length);
    assert.deepEqual(r.fake.requests("thread/list").at(-1)!.params.sourceKinds, ["cli", "vscode", "exec"]);
    assert.deepEqual(acceptedKinds(new Error("x")), null);
  } finally {
    await r.done();
  }
});

test("codex: live index changes from broadcast notifications", async () => {
  const fx = fixture<any>("threads.json");
  const r = await rig();
  try {
    const t = fx.active.data[1];
    r.fake.handlers.set("thread/read", () => ({ thread: { ...t, name: "Renamed" } }));
    await r.provider.probe().catch(() => {});
    r.fake.push({ method: "thread/started", params: { thread: t } });
    r.fake.push({ method: "thread/name/updated", params: { threadId: t.id, threadName: "Renamed" } });
    r.fake.push({ method: "thread/archived", params: { threadId: t.id } });
    r.fake.push({ method: "thread/deleted", params: { threadId: t.id } });
    r.fake.push({ method: "some/futureNotification", params: { threadId: t.id, whatever: 1 } });
    await until(() => r.events.filter((e) => e.type === "threadChanged").length === 3 && r.events.some((e) => e.type === "threadRemoved"));
    const changed = r.events.filter((e) => e.type === "threadChanged") as any[];
    assert.equal(changed[0].info.native, t.id);
    assert.ok(changed.some((c) => c.info.title === "Renamed" && !c.info.archived));
    assert.ok(changed.some((c) => c.info.archived === true));
  } finally {
    await r.done();
  }
});

test("codex: transient history failures do not trigger an unbounded full read", async () => {
  const r = await rig();
  try {
    idleThread(r.fake);
    const before = r.fake.requests("thread/read").length;
    for (const code of [-32603, -32602, -32000]) {
      r.fake.handlers.set("thread/items/list", () => rpcError(code, "temporarily unavailable"));
      await assert.rejects(r.provider.readThread(THREAD_ID, {}), /temporarily unavailable/);
    }
    assert.equal(r.fake.requests("thread/read").length, before);
  } finally {
    await r.done();
  }
});

test("codex: history from thread/items/list, oldest first, paged; unknown items are kept", async () => {
  const fx = fixture<any>("fork.json");
  const r = await rig();
  try {
    const items = fx.sourceTurns.data[0].items as any[];
    const entries = [...items, { type: "someFutureItem", id: "f-1", payload: { x: 1 } }].map((item) => ({ turnId: fx.sourceTurns.data[0].id, item }));
    r.fake.handlers.set("thread/items/list", (p) => {
      const start = p.cursor ? Number(p.cursor) : 0;
      const slice = entries.slice(start, start + 2);
      return { data: slice, nextCursor: start + 2 < entries.length ? String(start + 2) : null };
    });
    const got: any[] = [];
    let cursor: string | null | undefined = null;
    do {
      const page = await r.provider.readThread("src", { cursor, limit: 2 });
      got.push(...page.items);
      cursor = page.cursor;
    } while (cursor);
    assert.equal(got.length, entries.length);
    assert.deepEqual(got.map((i) => i.id), entries.map((e) => e.item.id));
    assert.deepEqual(got.map((i) => i.kind), ["userMessage", "agentMessage", "userMessage", "toolCall", "agentMessage", "toolCall"]);
    assert.equal(got.at(-1).tool, "other");
    assert.deepEqual(got.at(-1).input, { type: "someFutureItem", payload: { x: 1 } });
    assert.equal(r.fake.requests("thread/items/list")[0]!.params.sortDirection, "asc");
  } finally {
    await r.done();
  }
});

test("codex: item mapping covers every documented kind without dropping any", () => {
  const t = "turn-1";
  const cases: Array<[any, string, string?]> = [
    [{ type: "fileChange", id: "a", status: "completed", changes: [{ path: "/w/x.ts", kind: { type: "update", move_path: null }, diff: "@@" }] }, "toolCall", "fileChange"],
    [{ type: "mcpToolCall", id: "b", server: "s", tool: "t", status: "failed", arguments: {}, result: null, error: { message: "no" } }, "toolCall", "mcp"],
    [{ type: "webSearch", id: "c", query: "q", action: null, results: null }, "toolCall", "webSearch"],
    [{ type: "collabAgentToolCall", id: "d", tool: "spawnAgent", status: "completed", senderThreadId: "x", receiverThreadIds: [], prompt: "p", model: null, reasoningEffort: null, agentsStates: {} }, "toolCall", "subagent"],
    [{ type: "plan", id: "e", text: "1. do it" }, "agentMessage"],
    [{ type: "contextCompaction", id: "f" }, "notice"],
    [{ type: "dynamicToolCall", id: "g", tool: "x", status: "completed" }, "toolCall", "other"],
    [{ type: "reasoning", id: "h", summary: ["s"], content: ["full"] }, "reasoning"],
  ];
  for (const [raw, kind, tool] of cases) {
    const item = mapItem(raw, t, "completed") as any;
    assert.equal(item.kind, kind, raw.type);
    if (tool) assert.equal(item.tool, tool, raw.type);
    assert.equal(item.id, raw.id);
    assert.equal(item.turnId, t);
  }
  const fc = mapItem(cases[0]![0], t, "completed") as any;
  assert.deepEqual(fc.input.changes, [{ path: "/w/x.ts", change: "modify", diff: "@@" }]);
  assert.equal((mapItem(cases[7]![0], t, "completed") as any).reasoning, "full");
});

test("codex: control — not loaded is free; loaded elsewhere is in use; a foreign turn is external", async () => {
  const r = await rig();
  try {
    let status: any = { type: "notLoaded" };
    r.fake.handlers.set("thread/read", (p) => ({ thread: { id: p.threadId, status } }));
    assert.deepEqual(await r.provider.control("t1"), { external: false });
    status = { type: "idle" };
    const loaded = await r.provider.control("t1");
    assert.equal(loaded.uncertain, true, "loaded on the daemon, not by hirdd: cannot tell, so in use");
    status = { type: "active", activeFlags: [] };
    const busy = await r.provider.control("t1");
    assert.equal(busy.external, true);
    // Status changes are broadcast: the provider reports them without being asked.
    r.fake.push({ method: "thread/status/changed", params: { threadId: "t1", status: { type: "notLoaded" } } });
    await until(() => r.events.some((e) => e.type === "controlChanged" && !e.control.external && !e.control.uncertain));

    // A thread hirdd holds; another client runs a turn in it.
    idleThread(r.fake, THREAD_ID);
    status = { type: "idle" };
    r.fake.handlers.set("thread/read", (p) => ({ thread: { id: p.threadId, status } }));
    r.fake.handlers.set("turn/start", () => ({ turn: { id: TURN_ID, status: "inProgress" } }));
    await r.provider.startThread({ cwd: "/work/fixture" }, input("go"));
    r.fake.push({ method: "turn/completed", params: { threadId: THREAD_ID, turn: { id: TURN_ID, status: "completed", items: [] } } });
    await until(() => r.events.some((e) => e.type === "turnCompleted"));
    assert.deepEqual(await r.provider.control(THREAD_ID), { external: false });
    r.fake.push({ method: "turn/started", params: { threadId: THREAD_ID, turn: { id: "foreign-1", status: "inProgress", items: [] } } });
    r.fake.push({ method: "item/started", params: { threadId: THREAD_ID, turnId: "foreign-1", item: { type: "userMessage", id: "u-f", clientId: "native-terminal-prompt", content: [{ type: "text", text: "typed in a terminal" }] } } });
    await until(() => r.events.some((e) => e.type === "turnStarted" && e.turnId === "foreign-1"));
    assert.equal((r.events.find((e) => e.type === "turnStarted" && e.turnId === "foreign-1") as any).origin, "external");
    await until(() => r.events.some((e) => e.type === "itemStarted" && e.item.id === "u-f"));
    const externalPrompt = r.events.find((e) => e.type === "itemStarted" && e.item.id === "u-f");
    assert.ok(externalPrompt?.type === "itemStarted" && externalPrompt.item.kind === "userMessage");
    assert.deepEqual(externalPrompt.item.sentFrom, { type: "outsideHird" });
    r.fake.push({ method: "item/started", params: { threadId: THREAD_ID, turnId: "foreign-1", item: {
      type: "userMessage", id: "injected", clientId: null, content: [{ type: "text", text: "unattributed context" }],
    } } });
    await until(() => r.events.some((e) => e.type === "itemStarted" && e.item.id === "injected"));
    const injected = r.events.find((e) => e.type === "itemStarted" && e.item.id === "injected");
    assert.ok(injected?.type === "itemStarted" && injected.item.kind === "userMessage");
    assert.equal(injected.item.sentFrom, undefined);
    await until(() => r.events.some((e) => e.type === "controlChanged" && e.thread === THREAD_ID && e.control.external));
    // While the other client's turn runs, the thread cannot be taken over (D140): input would join it.
    status = { type: "active", activeFlags: [] };
    const running = await r.provider.control(THREAD_ID);
    assert.deepEqual(running.holderIds, ["turn:foreign-1"]);
    assert.match(running.takeOverBlocked ?? "", /running a turn/);
    await assert.rejects(r.provider.startTurn(THREAD_ID, input("no"), {}));
    r.fake.push({ method: "turn/completed", params: { threadId: THREAD_ID, turn: { id: "foreign-1", status: "completed", items: [] } } });
    await until(() => r.fake.requests("thread/unsubscribe").length === 1);
    status = { type: "idle" };
    const after = await r.provider.control(THREAD_ID);
    assert.notDeepEqual(after, { external: false }, "still open in the other client");
    // Once it ends, the holder is named by that turn and the thread can be taken over.
    assert.deepEqual(after, { external: true, holder: "another Codex client", holderIds: ["turn:foreign-1"] });
    // After a takeover hirdd sends: Codex lets a second client rejoin a thread another client
    // has loaded and start a turn in it (verified against codex app-server 0.170.0).
    const resumes = r.fake.requests("thread/resume").length;
    r.fake.handlers.set("thread/resume", (p) => ({ thread: { id: p.threadId, status: { type: "idle" }, cwd: "/work/fixture" }, model: "model-1" }));
    r.fake.handlers.set("turn/start", () => ({ turn: { id: "mine-2", status: "inProgress" } }));
    assert.equal(await r.provider.startTurn(THREAD_ID, input("taken over"), {}), "mine-2");
    assert.equal(r.fake.requests("thread/resume").length, resumes + 1, "it rejoins the thread first");
    r.fake.push({ method: "turn/completed", params: { threadId: THREAD_ID, turn: { id: "mine-2", status: "completed", items: [] } } });
    await until(() => r.events.some((e) => e.type === "turnCompleted" && e.turnId === "mine-2"));
    status = { type: "notLoaded" };
    assert.deepEqual(await r.provider.control(THREAD_ID), { external: false }, "Codex unloaded it: nobody has it");
  } finally {
    await r.done();
  }
});

test("codex: a busy thread (turn events or a broadcast status) is refused before turn/start is sent", async () => {
  const r = await rig();
  try {
    idleThread(r.fake, THREAD_ID);
    let n = 0;
    r.fake.handlers.set("turn/start", () => ({ turn: { id: n++ === 0 ? TURN_ID : "other-turn", status: "inProgress" } }));
    await r.provider.startThread({ cwd: "/work/fixture" }, input("one"));
    r.fake.push({ method: "turn/completed", params: { threadId: THREAD_ID, turn: { id: TURN_ID, status: "completed", items: [] } } });
    await until(() => r.events.some((e) => e.type === "turnCompleted"));
    // Another client starts a turn; hirdd's turn/start (racing it) is joined into it.
    r.fake.push({ method: "turn/started", params: { threadId: THREAD_ID, turn: { id: "other-turn", status: "inProgress" } } });
    await until(() => r.events.some((e) => e.type === "turnStarted" && e.turnId === "other-turn"));
    await assert.rejects(r.provider.startTurn(THREAD_ID, input("two"), {}), (e: unknown) => e instanceof Error);
    // Directly: the busy check refuses before sending anything.
    assert.equal(r.fake.requests("turn/start").length, 1);

    // Busy by a broadcast status alone (no turn events seen): refused before sending.
    r.fake.push({ method: "turn/completed", params: { threadId: THREAD_ID, turn: { id: "other-turn", status: "completed", items: [] } } });
    await until(() => r.events.filter((e) => e.type === "turnCompleted").length === 2);
    r.fake.push({ method: "thread/status/changed", params: { threadId: THREAD_ID, status: { type: "active", activeFlags: [] } } });
    await until(() => r.events.some((e) => e.type === "controlChanged" && e.thread === THREAD_ID && e.control.external));
    r.fake.handlers.set("thread/resume", (p) => ({ thread: { id: p.threadId, status: { type: "active", activeFlags: [] } } }));
    await assert.rejects(r.provider.startTurn(THREAD_ID, input("three"), {}), ThreadInUseError);
    assert.equal(r.fake.requests("turn/start").length, 1);
  } finally {
    await r.done();
  }
});

test("codex: steer and interrupt carry the turn id", async () => {
  const r = await rig();
  try {
    idleThread(r.fake, THREAD_ID);
    r.fake.handlers.set("turn/start", () => ({ turn: { id: TURN_ID, status: "inProgress" } }));
    r.fake.handlers.set("turn/steer", () => ({ turnId: TURN_ID }));
    r.fake.handlers.set("turn/interrupt", () => ({}));
    await r.provider.startThread({ cwd: "/w" }, input("go"));
    await r.provider.steer(THREAD_ID, TURN_ID, input("also this"));
    const s = r.fake.requests("turn/steer")[0]!.params;
    assert.equal(s.expectedTurnId, TURN_ID);
    // The steered input is not echoed back as a user message.
    r.fake.push({ method: "item/started", params: { threadId: THREAD_ID, turnId: TURN_ID, item: { type: "userMessage", id: "u1", clientId: s.clientUserMessageId, content: [] } } });
    await r.provider.interrupt(THREAD_ID, TURN_ID);
    assert.deepEqual(r.fake.requests("turn/interrupt")[0]!.params, { threadId: THREAD_ID, turnId: TURN_ID });
    await assert.rejects(r.provider.steer(THREAD_ID, "not-running", input("x")));
    await new Promise((res) => setTimeout(res, 30));
    assert.ok(!r.events.some((e) => e.type === "itemStarted" && e.item.kind === "userMessage"));
  } finally {
    await r.done();
  }
});

test("codex: per-turn model and effort, and effective capabilities from the reported model", async () => {
  const fx = fixture<any>("models.json");
  const r = await rig({}, fx.initialize);
  try {
    const all = fx.pages.flatMap((p: any) => p.data);
    const withImage = all.find((m: any) => m.inputModalities.includes("image") && m.supportedReasoningEfforts.length > 1);
    r.fake.handlers.set("account/read", () => ({ account: { type: "apiKey" } }));
    r.fake.handlers.set("model/list", () => ({ data: all, nextCursor: null }));
    await r.provider.probe();
    idleThread(r.fake, THREAD_ID);
    r.fake.handlers.set("thread/start", (p) => ({ thread: { id: THREAD_ID, status: { type: "idle" } }, model: p.model }));
    r.fake.handlers.set("turn/start", () => ({ turn: { id: TURN_ID, status: "inProgress" } }));
    const effort = withImage.supportedReasoningEfforts.at(-1).reasoningEffort;
    await r.provider.startThread({ cwd: "/w", model: withImage.model, effort }, input("go"));
    const ts = r.fake.requests("turn/start")[0]!.params;
    assert.equal(ts.effort, effort);
    assert.equal(r.fake.requests("thread/start")[0]!.params.model, withImage.model);
    r.fake.push({ method: "turn/completed", params: { threadId: THREAD_ID, turn: { id: TURN_ID, status: "completed", items: [] } } });
    await until(() => r.events.some((e) => e.type === "turnCompleted"));
    const eff = await r.provider.effective(THREAD_ID);
    assert.equal(eff.imageInput, "supported");
    assert.ok(eff.capabilities!.includes("imageInput"));
    assert.deepEqual(eff.efforts!.map((e) => e.id), withImage.supportedReasoningEfforts.map((e: any) => e.reasoningEffort));
    assert.equal(eff.applied!.effort, effort);

    // Switch to a model without image input, mid-thread.
    const noImage = all.find((m: any) => !m.inputModalities.includes("image"));
    if (noImage) {
      r.fake.handlers.set("turn/start", () => ({ turn: { id: "t2", status: "inProgress" } }));
      await r.provider.startTurn(THREAD_ID, input("next"), { model: noImage.model });
      assert.equal(r.fake.requests("turn/start")[1]!.params.model, noImage.model);
      assert.equal((await r.provider.effective(THREAD_ID)).imageInput, "unsupported");
    }
    // A model Codex reported nothing about: unknown.
    r.fake.handlers.set("thread/read", (p) => ({ thread: { id: p.threadId, status: { type: "notLoaded" }, model: "a-model-not-listed" } }));
    assert.equal((await r.provider.effective("unlisted-thread")).imageInput, "unknown");
  } finally {
    await r.done();
  }
});

test("codex: reconnects when the socket drops and rejoins the threads it held", async () => {
  const r = await rig();
  try {
    idleThread(r.fake, THREAD_ID);
    r.fake.handlers.set("turn/start", () => ({ turn: { id: TURN_ID, status: "inProgress" } }));
    await r.provider.startThread({ cwd: "/w" }, input("go"));
    assert.equal(r.fake.connections, 1);
    idleThread(r.fake, THREAD_ID, { type: "active" });
    r.fake.dropConnections();
    await until(() => r.events.some((e) => e.type === "controlChanged" && e.thread === THREAD_ID && !!e.control.uncertain));
    await until(() => r.fake.connections === 2 && r.fake.requests("thread/resume").length === 1);
    assert.equal(r.fake.requests("initialize").length, 2);
    assert.equal(r.fake.requests("thread/resume")[0]!.params.threadId, THREAD_ID);
    await until(() => r.events.some((e) => e.type === "controlChanged" && e.thread === THREAD_ID && !e.control.uncertain && !e.control.external));
  } finally {
    await r.done();
  }
});

// ── Backend selection ──────────────────────────────────────────────────────────────────────

type ExecLog = Array<{ file?: string; args: string[]; env: NodeJS.ProcessEnv }>;

function scriptedExec(answers: Record<string, Awaited<ReturnType<Exec>>>, log: ExecLog, onStart?: () => Promise<void>): Exec {
  return async (file, args, env) => {
    log.push({ file, args, env });
    const key = args.join(" ");
    if (key === "app-server daemon start" && onStart) await onStart();
    const a = answers[key];
    if (!a) throw new Error(`unexpected exec ${key}`);
    return a;
  };
}

function homeProvider(dir: string, exec: Exec, socket?: string, env: Record<string, string> = {}): CodexProvider {
  return new CodexProvider(
    { config: { id: "pi_x", kind: "codex", enabled: true, backend: "auto" }, stateDir: path.join(dir, "state"), home: dir, env: process.env, log: () => {} },
    { exec, env: { CODEX_HOME: path.join(dir, "ch"), ...env }, baseEnv: { PATH: "/nonexistent", HOME: dir }, ...(socket ? { socket } : {}), reconnectMinMs: 10_000 },
  );
}

/** A stand-in `codex` program (never run: the tests' Exec answers instead). */
function fakeCodexBin(dir: string): string {
  fs.mkdirSync(dir, { recursive: true });
  const bin = path.join(dir, "codex");
  fs.writeFileSync(bin, "#!/bin/sh\nexit 1\n", { mode: 0o755 });
  return bin;
}

test("codex backend: codex is found off PATH, in ~/.local/bin, as a non-login wsl.exe or ssh shell leaves it (P130)", async () => {
  const dir = tmp();
  const ok = { code: 0, stdout: "codex-cli 9.9.9\n", stderr: "" };
  const tooOld = { code: 2, stdout: "", stderr: "unrecognized subcommand" };
  try {
    // Nowhere: not installed, and nothing is run.
    const p0 = homeProvider(dir, failExec);
    assert.equal((await p0.probe()).status, "notInstalled");
    await p0.dispose();

    // Only in ~/.local/bin (PATH is /nonexistent): found, run by its path, its folder added to PATH.
    const local = fakeCodexBin(path.join(dir, ".local", "bin"));
    const log: ExecLog = [];
    const p1 = homeProvider(dir, scriptedExec({ "--version": ok, "app-server daemon --help": ok, "app-server daemon start": { code: 1, stdout: "", stderr: "no" } }, log));
    assert.equal((await p1.probe()).status, "startFailed");
    await p1.dispose();
    assert.ok(log.length === 3 && log.every((l) => l.file === local));
    assert.deepEqual(log[2]!.env.PATH!.split(path.delimiter), ["/nonexistent", path.dirname(local)]);
    fs.rmSync(local);

    // Codex's standalone package under CODEX_HOME.
    const standalone = fakeCodexBin(path.join(dir, "ch", "packages", "standalone", "current", "bin"));
    const log2: ExecLog = [];
    const p2 = homeProvider(dir, scriptedExec({ "--version": ok, "app-server daemon --help": tooOld }, log2));
    assert.equal((await p2.probe()).status, "tooOld");
    await p2.dispose();
    assert.equal(log2[0]!.file, standalone);

    // An explicit program in the instance's environment wins.
    const explicit = fakeCodexBin(path.join(dir, "elsewhere"));
    const log3: ExecLog = [];
    const p3 = homeProvider(dir, scriptedExec({ "--version": ok, "app-server daemon --help": tooOld }, log3), undefined, { HIRD_CODEX_EXECUTABLE: explicit });
    await p3.probe();
    await p3.dispose();
    assert.equal(log3[0]!.file, explicit);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("codex backend: an explicit socket is connect-only; distinct failure reasons; start only when absent", async () => {
  const dir = tmp();
  fakeCodexBin(path.join(dir, ".local", "bin"));
  const ok = { code: 0, stdout: "codex-cli 9.9.9\n", stderr: "" };
  try {
    // Explicit socket, nothing listening: unreachable, and codex is never run.
    const p0 = homeProvider(dir, failExec, path.join(dir, "nothing.sock"));
    const r0 = await p0.probe();
    assert.equal(r0.status, "unreachable");
    await p0.dispose();

    const open = CodexConnection.open;
    CodexConnection.open = async () => { throw new ConnectError("other", "endpoint inspection EIO"); };
    const unknown = homeProvider(dir, failExec);
    try {
      const status = await unknown.probe();
      assert.equal(status.status, "unreachable");
      assert.match(status.statusMessage ?? "", /endpoint inspection EIO/);
    } finally {
      CodexConnection.open = open;
      await unknown.dispose();
    }

    const cases: Array<[Record<string, Awaited<ReturnType<Exec>>>, string]> = [
      [{ "--version": { code: null, stdout: "", stderr: "", spawnError: "ENOENT" } }, "notInstalled"],
      [{ "--version": ok, "app-server daemon --help": { code: 2, stdout: "", stderr: "unrecognized subcommand" } }, "tooOld"],
      [{ "--version": ok, "app-server daemon --help": ok, "app-server daemon start": { code: 1, stdout: "", stderr: "Error: could not bind" } }, "startFailed"],
    ];
    for (const [answers, status] of cases) {
      const log: Array<{ args: string[]; env: NodeJS.ProcessEnv }> = [];
      const p = homeProvider(dir, scriptedExec(answers, log));
      const res = await p.probe();
      assert.equal(res.status, status, JSON.stringify(res.statusMessage));
      if (status === "tooOld") assert.match(res.statusMessage ?? "", /9\.9\.9/);
      await p.dispose();
      for (const l of log) assert.ok(!/stop|restart|update|bootstrap/.test(l.args.join(" ")), "never stop, restart, or update a daemon");
    }

    // Absent → `codex app-server daemon start` under the instance's CODEX_HOME → connect.
    const sock = path.join(dir, "ch", "app-server-control", "app-server-control.sock");
    let fake: FakeCodex | null = null;
    const log: Array<{ args: string[]; env: NodeJS.ProcessEnv }> = [];
    const exec = scriptedExec({ "--version": ok, "app-server daemon --help": ok, "app-server daemon start": ok }, log, async () => {
      fake = await FakeCodex.start(sock);
      fake.handlers.set("account/read", () => ({ account: { type: "apiKey" } }));
      fake.handlers.set("model/list", () => ({ data: [], nextCursor: null }));
    });
    const p = homeProvider(dir, exec);
    const res = await p.probe();
    assert.equal(res.status, "ready", JSON.stringify(res.statusMessage));
    const start = log.find((l) => l.args.join(" ") === "app-server daemon start")!;
    assert.equal(start.env.CODEX_HOME, path.join(dir, "ch"));
    // Running now: a second probe does not start anything.
    // (Each probe reads the versions with the read-only `app-server daemon version`, P633.)
    const starts = () => log.filter((l) => l.args.join(" ") !== "app-server daemon version").length;
    const before = starts();
    await p.probe();
    assert.equal(starts(), before);
    assert.ok(log.some((l) => l.args.join(" ") === "app-server daemon version"));
    await p.dispose();
    await (fake as FakeCodex | null)?.close();

    // Access denied on the socket.
    if (process.getuid?.() !== 0) {
      const locked = path.join(dir, "locked");
      const f2 = await FakeCodex.start(path.join(locked, "s.sock"));
      fs.chmodSync(locked, 0o000);
      try {
        const p2 = homeProvider(dir, failExec, path.join(locked, "s.sock"));
        assert.equal((await p2.probe()).status, "accessDenied");
        await p2.dispose();
      } finally {
        fs.chmodSync(locked, 0o700);
        await f2.close();
      }
    }
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("codex: the server version comes from its user agent; the key is Thread.id", () => {
  assert.equal(serverVersion("hirdd/0.171.0 (Ubuntu 24.4.0; x86_64) WindowsTerminal (hirdd; 0.1.0)"), "0.171.0");
  assert.equal(serverVersion(undefined), null);
});

test("codex modes: offered, only never-ask-with-full-access skips approvals, never applied unless chosen", async () => {
  const { CODEX_MODES } = await import("../src/providers/codex/index.js");
  const r = await rig();
  try {
    const probe = await r.provider.probe();
    assert.ok(probe.capabilities.includes("modes"));
    assert.deepEqual(probe.modes.map((m) => m.id), CODEX_MODES.map((m) => m.id));
    for (const m of CODEX_MODES) {
      const offered = probe.modes.find((x) => x.id === m.id)!;
      // Skips approvals exactly when Codex never asks and nothing confines it.
      const never = m.approvalPolicy === "never" && m.sandbox === "danger-full-access";
      assert.equal(offered.skipsApprovals === true, never, m.id);
      assert.ok(!offered.isDefault, "no mode is preselected");
      assert.equal((offered as any).approvalPolicy, undefined, "harness settings stay internal");
    }
    assert.equal(probe.modes.filter((m) => m.skipsApprovals).length, 1, "the bypass mode is offered, not hidden");
    const bypass = probe.modes.find((m) => m.skipsApprovals)!;
    const safe = probe.modes.find((m) => !m.skipsApprovals)!;

    // No mode chosen: nothing sent, the thread follows the user's own Codex configuration.
    idleThread(r.fake, THREAD_ID);
    r.fake.handlers.set("turn/start", () => ({ turn: { id: TURN_ID, status: "inProgress" } }));
    await r.provider.startThread({ cwd: "/w" }, input("go"));
    const st0 = r.fake.requests("thread/start")[0]!.params;
    assert.equal(st0.approvalPolicy, undefined);
    assert.equal(st0.sandbox, undefined);
    assert.equal(r.fake.requests("turn/start")[0]!.params.approvalPolicy, undefined);
    assert.equal((await r.provider.effective(THREAD_ID)).applied!.mode, null);
    r.fake.push({ method: "turn/completed", params: { threadId: THREAD_ID, turn: { id: TURN_ID, status: "completed", items: [] } } });
    await until(() => r.events.some((e) => e.type === "turnCompleted"));

    // Chosen per turn: approval policy and sandbox policy go with that turn.
    r.fake.handlers.set("turn/start", () => ({ turn: { id: "t2", status: "inProgress" } }));
    await r.provider.startTurn(THREAD_ID, input("next"), { mode: bypass.id });
    const tu = r.fake.requests("turn/start")[1]!.params;
    assert.equal(tu.approvalPolicy, "never");
    assert.deepEqual(tu.sandboxPolicy, { type: "dangerFullAccess" });
    assert.equal((await r.provider.effective(THREAD_ID)).applied!.mode, bypass.id);
    assert.ok(r.events.some((e) => e.type === "settingsChanged" && e.applied.mode === bypass.id));

    // Chosen at start, and on a fork.
    r.fake.handlers.set("thread/start", () => ({ thread: { id: "t-safe", status: { type: "idle" } } }));
    r.fake.handlers.set("turn/start", () => ({ turn: { id: "t3", status: "inProgress" } }));
    await r.provider.startThread({ cwd: "/w", mode: safe.id }, input("go"));
    const st1 = r.fake.requests("thread/start")[1]!.params;
    const safeDef = CODEX_MODES.find((m) => m.id === safe.id)!;
    assert.equal(st1.approvalPolicy, safeDef.approvalPolicy);
    assert.equal(st1.sandbox, safeDef.sandbox);
    r.fake.handlers.set("thread/turns/list", () => ({ data: [], nextCursor: null }));
    r.fake.handlers.set("thread/fork", () => ({ thread: { id: "t-fork", status: { type: "idle" } } }));
    await r.provider.forkThread(THREAD_ID, { cwd: "/w", mode: bypass.id });
    assert.equal(r.fake.requests("thread/fork")[0]!.params.approvalPolicy, "never");
    // An unknown mode is refused, never guessed.
    await assert.rejects(r.provider.startThread({ cwd: "/w", mode: "codex:nope" }, input("x")));
  } finally {
    await r.done();
  }
});

test("codex modes: each says how much it allows unasked, and a thread shows the preset Codex reports it in (D146)", async () => {
  const { CODEX_MODES, reportedMode } = await import("../src/providers/codex/provider.js");
  const r = await rig();
  try {
    const probe = await r.provider.probe();
    const autonomy = Object.fromEntries(probe.modes.map((m) => [m.id, m.autonomy]));
    for (const m of CODEX_MODES) {
      const expected = m.sandbox === "read-only" ? "ask" : m.sandbox === "workspace-write" ? "workspace" : "full";
      assert.equal(autonomy[m.id], expected, m.id);
    }
    // The HIRD permission tier of each (P437): read-only asks before editing, so it is Ask.
    const tier = Object.fromEntries(probe.modes.map((m) => [m.id, m.tier]));
    for (const m of CODEX_MODES) {
      const expected = m.sandbox === "read-only" ? "ask" : m.sandbox === "workspace-write" ? "auto" : "fullAccess";
      assert.equal(tier[m.id], expected, m.id);
      assert.equal(m.tier === "fullAccess", m.skipsApprovals === true, `${m.id}: Full access is exactly the never-ask mode`);
    }
    // The settings Codex reports on thread/start (the user's own configuration, no mode sent).
    const full = { approvalPolicy: "never", approvalsReviewer: "user", sandbox: { type: "dangerFullAccess" } };
    idleThread(r.fake, THREAD_ID);
    r.fake.handlers.set("thread/start", () => ({ thread: { id: THREAD_ID, status: { type: "idle" } }, model: "model-1", ...full }));
    r.fake.handlers.set("turn/start", () => ({ turn: { id: TURN_ID, status: "inProgress" } }));
    await r.provider.startThread({ cwd: "/w" }, input("go"));
    assert.equal(r.fake.requests("thread/start")[0]!.params.approvalPolicy, undefined, "still nothing sent");
    const bypass = CODEX_MODES.find((m) => m.skipsApprovals)!;
    assert.equal((await r.provider.effective(THREAD_ID)).applied!.mode, bypass.id);
    // What no preset describes is unknown; an older Codex that reports nothing changes nothing.
    assert.equal(reportedMode({ ...full, approvalsReviewer: "auto_review" }), null);
    assert.equal(reportedMode({ approvalPolicy: "untrusted", sandbox: { type: "workspaceWrite", networkAccess: false } }), null);
    assert.equal(reportedMode({ approvalPolicy: "on-request", sandbox: { type: "workspaceWrite", networkAccess: true } }), null);
    assert.equal(reportedMode({ approvalPolicy: "on-request", sandbox: { type: "readOnly", networkAccess: false } }), CODEX_MODES.find((m) => m.sandbox === "read-only")!.id);
    assert.equal(reportedMode({}), undefined);
  } finally {
    await r.done();
  }
});

// ── Sub-agents (D151) ────────────────────────────────────────────────────────────────────

const PARENT_ID = "01a1fa3e-0100-7000-8000-000000000001";
const CHILD_ID = "01a1fa3e-0100-7000-8000-000000000002";

/** A sub-agent thread as codex-cli 0.170.0 reports it (`SessionSource.subAgent.thread_spawn`). */
function subAgentThread(status: unknown = { type: "idle" }): Record<string, unknown> {
  return {
    id: CHILD_ID,
    preview: "Look at the parser",
    createdAt: 1763700000,
    updatedAt: 1763700100,
    status,
    cwd: "/work/fixture",
    source: { subAgent: { thread_spawn: { parent_thread_id: PARENT_ID, depth: 1, agent_path: null, agent_nickname: "Kepler", agent_role: "explorer" } } },
    agentNickname: "Kepler",
    agentRole: "explorer",
    name: null,
  };
}

test("codex: sub-agent threads are listed with their parent, outside the max", async () => {
  const r = await rig();
  try {
    const parent = { id: PARENT_ID, preview: "Orchestrate", createdAt: 1763700000, updatedAt: 1763700050, status: { type: "idle" }, cwd: "/work/fixture", source: "vscode", name: "Orchestrate" };
    r.fake.handlers.set("thread/list", (p) => (p.archived ? { data: [], nextCursor: null } : { data: [subAgentThread(), parent], nextCursor: null }));
    const page = await r.provider.scanThreads({ cursor: null, max: 1 });
    const kid = page.threads.find((t) => t.native === CHILD_ID)!;
    const top = page.threads.find((t) => t.native === PARENT_ID)!;
    assert.ok(kid && top, "the sub-agent does not use up max: its parent is still listed");
    assert.equal(kid.parent, PARENT_ID);
    assert.equal(kid.title, "Kepler", "the nickname, when it has no name");
    assert.equal(kid.subagent!.agentType, "explorer");
    assert.equal(kid.subagent!.agentId, CHILD_ID, "what the parent's collab calls name it by");
    assert.equal(kid.subagent!.status, "completed");
    assert.match(kid.subagent!.readOnly!, /only writer/);
    assert.equal(top.parent, undefined);
    assert.equal(top.subagent, undefined);
    assert.ok((r.fake.requests("thread/list")[0]!.params.sourceKinds as string[]).includes("subAgentThreadSpawn"));
  } finally {
    await r.done();
  }
});

test("codex: a sub-agent appears when it starts, and its parent's collab calls update its state", async () => {
  const r = await rig();
  try {
    let status: unknown = { type: "active", activeFlags: [] };
    r.fake.handlers.set("thread/read", () => ({ thread: subAgentThread(status) }));
    await r.provider.probe().catch(() => {});
    r.fake.push({ method: "thread/started", params: { thread: subAgentThread(status) } });
    const isKid = (e: ProviderEvent) => e.type === "threadChanged" && e.info.native === CHILD_ID;
    await until(() => r.events.some(isKid));
    const started = r.events.find(isKid) as any;
    assert.equal(started.info.parent, PARENT_ID);
    assert.equal(started.info.subagent.status, "running");

    // The parent waits on it; the call reports it completed.
    status = { type: "idle" };
    const mark = r.events.length;
    r.fake.push({
      method: "item/completed",
      params: {
        threadId: PARENT_ID,
        turnId: "turn-p",
        item: { type: "collabAgentToolCall", id: "call-1", tool: "wait", status: "completed", senderThreadId: PARENT_ID, receiverThreadIds: [CHILD_ID], prompt: null, model: null, reasoningEffort: null, agentsStates: { [CHILD_ID]: { status: "completed", message: "done" } } },
      },
    });
    await until(() => r.events.slice(mark).some(isKid));
    assert.equal((r.events.slice(mark).find(isKid) as any).info.subagent.status, "completed");

    // A status change of a known sub-agent is reported too: an error is a failure.
    const mark2 = r.events.length;
    r.fake.push({ method: "thread/status/changed", params: { threadId: CHILD_ID, status: { type: "systemError" } } });
    await until(() => r.events.slice(mark2).some(isKid));
    assert.equal((r.events.slice(mark2).find(isKid) as any).info.subagent.status, "failed");
  } finally {
    await r.done();
  }
});

test("codex: compaction is confirmed by the native item and completes without a user prompt", async () => {
  const r = await rig();
  try {
    idleThread(r.fake);
    r.fake.handlers.set("thread/compact/start", (params) => {
      assert.deepEqual(params, { threadId: THREAD_ID });
      return {};
    });
    let resolved = false;
    const run = r.provider.compact(THREAD_ID).then(() => { resolved = true; });
    await until(() => r.fake.received.some((msg) => msg.method === "thread/compact/start"));
    const params = { threadId: THREAD_ID, turnId: TURN_ID, item: { id: "native-compaction", type: "contextCompaction" } };
    r.fake.push({ method: "turn/started", params: { threadId: THREAD_ID, turn: { id: TURN_ID, status: "inProgress" } } });
    r.fake.push({ method: "item/started", params });
    await until(() => r.events.some((e) => e.type === "turnStarted" && e.turnId === TURN_ID));
    assert.equal(resolved, false, "the request reply and start event do not confirm compaction");
    r.fake.push({ method: "item/completed", params });
    r.fake.push({ method: "turn/completed", params: { threadId: THREAD_ID, turn: { id: TURN_ID, status: "completed" } } });
    await run;
    assert.ok(r.events.some((e) => e.type === "itemCompleted" && e.item.kind === "notice" && e.item.text === "Context compacted"));
    assert.ok(r.events.some((e) => e.type === "turnStarted" && e.origin === "user" && e.turnId === TURN_ID));
    assert.equal(r.fake.received.filter((msg) => msg.method === "turn/start").length, 0);
  } finally {
    await r.done();
  }
});

test("codex: a racing external user turn is not owned by the compaction request", async () => {
  const r = await rig();
  try {
    idleThread(r.fake);
    r.fake.handlers.set("thread/compact/start", () => ({}));
    const run = assert.rejects(r.provider.compact(THREAD_ID), ThreadInUseError);
    await until(() => r.fake.received.some((msg) => msg.method === "thread/compact/start"));
    r.fake.push({ method: "turn/started", params: { threadId: THREAD_ID, turn: { id: TURN_ID, status: "inProgress" } } });
    r.fake.push({ method: "item/completed", params: {
      threadId: THREAD_ID, turnId: TURN_ID, item: { id: "outside", type: "userMessage", content: [{ type: "text", text: "A different client" }] },
    } });
    await run;
    assert.ok(r.events.some((e) => e.type === "turnStarted" && e.turnId === TURN_ID && e.origin === "external"));
    assert.equal((await r.provider.control(THREAD_ID)).external, true);
  } finally {
    await r.done();
  }
});

test("codex: a compaction item in a failed turn does not produce a success notice", async () => {
  const r = await rig();
  try {
    idleThread(r.fake);
    r.fake.handlers.set("thread/compact/start", () => ({}));
    const run = assert.rejects(r.provider.compact(THREAD_ID), /compaction failed/);
    await until(() => r.fake.received.some((msg) => msg.method === "thread/compact/start"));
    const params = { threadId: THREAD_ID, turnId: TURN_ID, item: { id: "failed-compaction", type: "contextCompaction" } };
    r.fake.push({ method: "turn/started", params: { threadId: THREAD_ID, turn: { id: TURN_ID, status: "inProgress" } } });
    r.fake.push({ method: "item/completed", params });
    r.fake.push({ method: "turn/completed", params: { threadId: THREAD_ID, turn: {
      id: TURN_ID, status: "failed", error: { message: "compaction failed" },
    } } });
    await run;
    assert.ok(!r.events.some((e) => e.type === "itemCompleted" && e.item.id === "failed-compaction"));
  } finally {
    await r.done();
  }
});

test("Codex tracks process lifetime and late output separately from the turn", async () => {
  const r = await rig();
  try {
    idleThread(r.fake);
    r.fake.handlers.set("turn/start", () => ({ turn: { id: TURN_ID, status: "inProgress" } }));
    r.fake.handlers.set("thread/loaded/list", () => ({ data: [THREAD_ID], nextCursor: null }));
    const terminal = { itemId: "producer", processId: "473", command: "npm run preview", cwd: "/work/fixture" };
    let running = true;
    r.fake.handlers.set("thread/backgroundTerminals/list", (p) => {
      assert.equal(p.threadId, THREAD_ID);
      return { data: running ? [terminal] : [], nextCursor: null };
    });
    const stops: unknown[] = [];
    r.fake.handlers.set("thread/backgroundTerminals/terminate", (p) => {
      stops.push(p);
      running = false;
      return { terminated: true };
    });
    await r.provider.startThread({ cwd: "/work/fixture" }, input("launch preview"));
    r.fake.push({ method: "item/started", params: {
      threadId: THREAD_ID, turnId: TURN_ID, item: { id: terminal.itemId, type: "commandExecution", command: terminal.command },
    } });
    const last = () => r.events.findLast((e) => e.type === "runningCommands");
    await until(() => last()?.type === "runningCommands");
    const active = last();
    assert.equal(active?.type, "runningCommands");
    if (active?.type !== "runningCommands") return;
    const cmd = active.commands[0]!;
    assert.equal(cmd.command, terminal.command);
    const started = () => r.events.filter((e) => e.type === "itemCompleted" && e.item.kind === "notice" && e.item.text === `Started background command: ${terminal.command}`);
    assert.equal(started().length, 0, "the running foreground phase is not yet a confirmed background launch");
    r.fake.push({ method: "turn/completed", params: { threadId: THREAD_ID, turn: { id: TURN_ID, status: "completed" } } });
    r.fake.push({ method: "item/commandExecution/outputDelta", params: { threadId: THREAD_ID, turnId: TURN_ID, itemId: terminal.itemId, delta: "server ready" } });
    await until(() => started().length === 1);
    assert.deepEqual(await r.provider.commandLogs(THREAD_ID, cmd.id), { output: "server ready", truncated: false });
    assert.equal(await r.provider.stopCommand("another-owner", cmd.id), false);
    assert.equal(await r.provider.stopCommand(THREAD_ID, cmd.id), true);
    assert.deepEqual(stops, [{ threadId: THREAD_ID, processId: terminal.processId }]);
    const latest = last();
    assert.equal(latest?.type, "runningCommands");
    if (latest?.type === "runningCommands") assert.deepEqual(latest.commands, []);
    assert.equal(await r.provider.stopCommand(THREAD_ID, cmd.id), false);
    assert.equal(started().length, 1);
  } finally {
    await r.done();
  }
});

test("P342: a Codex request carries the thread's mode and Codex's reason", async () => {
  const r = await rig();
  try {
    idleThread(r.fake);
    r.fake.handlers.set("turn/start", () => ({ turn: { id: TURN_ID, status: "inProgress", items: [] } }));
    await r.provider.startThread({ cwd: "/work/fixture", mode: "codex:full-access" }, input("go"));
    const p = { kind: "command", threadId: THREAD_ID, turnId: TURN_ID, itemId: "exec-r", startedAtMs: 0, environmentId: null, command: "curl example.com", reason: "needs network access" };
    r.fake.push({ id: 21, method: "item/commandExecution/requestApproval", params: p });
    await until(() => r.events.some((e) => e.type === "requestRaised"));
    const raised = r.events.find((e) => e.type === "requestRaised") as any;
    assert.equal(raised.mode, "codex:full-access");
    assert.equal(raised.request.reason, "needs network access");
    r.fake.push({ method: "turn/completed", params: { threadId: THREAD_ID, turn: { id: TURN_ID, status: "completed", items: [], error: null } } });
    await until(() => r.events.some((e) => e.type === "turnCompleted"));
    r.fake.handlers.set("turn/start", () => ({ turn: { id: "turn-2", status: "inProgress", items: [] } }));
    await r.provider.startTurn(THREAD_ID, input("again"), { mode: "codex:auto" });
    r.fake.push({ id: 22, method: "item/fileChange/requestApproval", params: { threadId: THREAD_ID, turnId: "turn-2", itemId: "patch-r", startedAtMs: 0, grantRoot: "/etc", reason: "write outside the workspace" } });
    await until(() => r.events.filter((e) => e.type === "requestRaised").length === 2);
    const second = r.events.filter((e) => e.type === "requestRaised")[1] as any;
    assert.equal(second.mode, "codex:auto");
    assert.equal(second.request.reason, "write outside the workspace");
  } finally {
    await r.done();
  }
});

// ── `!command` from the composer (P344) ────────────────────────────────────────────────

/** A `!command`'s native item (codex-cli 0.172.0 shape, docs/research/user-shell-commands-codex.md). */
function userShellItem(status: string, extra: Record<string, unknown> = {}) {
  return { type: "commandExecution", id: "cmd-ush", command: "/bin/bash -lc 'ls -la'", cwd: "/work/fixture", processId: null, source: "userShell", status, commandActions: [{ type: "unknown", command: "ls -la" }], aggregatedOutput: null, exitCode: null, durationMs: null, ...extra };
}

test("P344 codex: thread/shellCommand, then turn/start with empty input once the shell turn ends; both reported as one turn", async () => {
  const r = await rig();
  try {
    idleThread(r.fake);
    const SHELL = "01a210f7-7100-71f2-8171-f8e97e9d4cdc";
    const ANSWER = "01a210f7-7111-74e3-9cbf-3871dec2a241";
    r.fake.handlers.set("thread/shellCommand", (p) => {
      assert.deepEqual(p, { threadId: THREAD_ID, command: "ls -la" });
      setImmediate(() => r.fake.push({ method: "turn/started", params: { threadId: THREAD_ID, turn: { id: SHELL, status: "inProgress" } } }));
      return {};
    });
    let answer: any = null;
    r.fake.handlers.set("turn/start", (p) => {
      answer = p;
      setImmediate(() => r.fake.push({ method: "turn/started", params: { threadId: THREAD_ID, turn: { id: ANSWER, status: "inProgress" } } }));
      return { turn: { id: ANSWER, status: "inProgress", items: [] } };
    });
    const turn = await r.provider.shellCommand!(THREAD_ID, "ls -la", {}, "op-1");
    assert.equal(turn, SHELL, "the HIRD turn is the shell turn");
    r.fake.push({ method: "item/started", params: { threadId: THREAD_ID, turnId: SHELL, item: userShellItem("inProgress") } });
    r.fake.push({ method: "item/commandExecution/outputDelta", params: { threadId: THREAD_ID, turnId: SHELL, itemId: "cmd-ush", delta: "total 0\n" } });
    r.fake.push({ method: "item/completed", params: { threadId: THREAD_ID, turnId: SHELL, item: userShellItem("completed", { aggregatedOutput: "total 0\n", exitCode: 0, durationMs: 12 }) } });
    assert.equal(answer, null, "no answer is asked for while the command runs");
    r.fake.push({ method: "turn/completed", params: { threadId: THREAD_ID, turn: { id: SHELL, status: "completed" } } });
    await until(() => answer !== null);
    assert.deepEqual(answer, { threadId: THREAD_ID, input: [] }, "the verified mechanism: no text, nothing invented");
    await until(() => r.events.some((e) => e.type === "turnStarted" && e.turnId === ANSWER) || r.fake.received.filter((m) => m.method === "turn/start").length === 1);
    r.fake.push({ method: "item/completed", params: { threadId: THREAD_ID, turnId: ANSWER, item: { type: "agentMessage", id: "msg-ans", text: "The folder is empty." } } });
    r.fake.push({ method: "turn/completed", params: { threadId: THREAD_ID, turn: { id: ANSWER, status: "completed" } } });
    await until(() => r.events.some((e) => e.type === "turnCompleted"));
    await new Promise((res) => setTimeout(res, 30));
    assert.deepEqual(r.events.filter((e) => e.type === "turnStarted").map((e) => (e as any).turnId), [SHELL]);
    assert.deepEqual(r.events.filter((e) => e.type === "turnCompleted").map((e) => [(e as any).turnId, (e as any).status]), [[SHELL, "completed"]]);
    const done = r.events.filter((e) => e.type === "itemCompleted").map((e) => (e as any).item);
    const cmd = done.find((i: any) => i.kind === "toolCall");
    assert.deepEqual([cmd.source, cmd.title, cmd.exitCode, cmd.durationMs, cmd.turnId], ["userShell", "ls -la", 0, 12, SHELL]);
    const msg = done.find((i: any) => i.kind === "agentMessage");
    assert.equal(msg.turnId, SHELL, "the answer is reported under the same turn");
    assert.equal(r.fake.received.filter((m) => m.method === "thread/shellCommand").length, 1);
  } finally {
    await r.done();
  }
});

test("P344 codex: Stop interrupts the shell turn and no answer is asked for", async () => {
  const r = await rig();
  try {
    idleThread(r.fake);
    const SHELL = "01a210fd-3a64-7e82-ad1d-000000000001";
    r.fake.handlers.set("thread/shellCommand", () => {
      setImmediate(() => r.fake.push({ method: "turn/started", params: { threadId: THREAD_ID, turn: { id: SHELL, status: "inProgress" } } }));
      return {};
    });
    let interrupted: any = null;
    r.fake.handlers.set("turn/interrupt", (p) => {
      interrupted = p;
      setImmediate(() => {
        r.fake.push({ method: "item/completed", params: { threadId: THREAD_ID, turnId: SHELL, item: userShellItem("failed", { aggregatedOutput: "command aborted by user", exitCode: -1, durationMs: 0 }) } });
        r.fake.push({ method: "turn/completed", params: { threadId: THREAD_ID, turn: { id: SHELL, status: "interrupted" } } });
      });
      return {};
    });
    const turn = await r.provider.shellCommand!(THREAD_ID, "sleep 30", {}, "op-2");
    await r.provider.interrupt(THREAD_ID, turn);
    assert.deepEqual(interrupted, { threadId: THREAD_ID, turnId: SHELL });
    await until(() => r.events.some((e) => e.type === "turnCompleted"));
    await new Promise((res) => setTimeout(res, 30));
    assert.equal(r.fake.received.filter((m) => m.method === "turn/start").length, 0);
    assert.deepEqual(r.events.filter((e) => e.type === "turnCompleted").map((e) => [(e as any).turnId, (e as any).status]), [[SHELL, "interrupted"]]);
  } finally {
    await r.done();
  }
});

test("P344 codex: an explicitly refused shell command ran nothing and is an error, not an unknown outcome", async () => {
  const r = await rig();
  try {
    idleThread(r.fake);
    r.fake.handlers.set("thread/shellCommand", () => rpcError(-32600, "command must not be empty"));
    await assert.rejects(r.provider.shellCommand!(THREAD_ID, " ", {}, "op-3"), (e: Error) => !(e instanceof InputOutcomeUnknown) && /must not be empty/.test(e.message));
  } finally {
    await r.done();
  }
});

test("runningTurn requires definite Codex status before reporting no turn", async () => {
  const r = await rig();
  try {
    r.fake.handlers.set("thread/read", () => ({ thread: { id: THREAD_ID } }));
    await assert.rejects(r.provider.runningTurn(THREAD_ID), /did not report the thread's current status/);
    idleThread(r.fake, THREAD_ID, { type: "active" });
    r.fake.handlers.set("thread/turns/list", () => ({ data: [] }));
    await assert.rejects(r.provider.runningTurn(THREAD_ID), /without a running turn id/);
    r.fake.handlers.set("thread/turns/list", () => ({ data: [{ id: TURN_ID, status: "inProgress" }] }));
    assert.equal(await r.provider.runningTurn(THREAD_ID), TURN_ID);
    idleThread(r.fake);
    assert.equal(await r.provider.runningTurn(THREAD_ID), null);
  } finally {
    await r.done();
  }
});

test("codex attaches the foreground question server separately and reports the native tool per mode", async () => {
  const r = await rig();
  try {
    r.provider.attachMesh({ open: () => ({
      ticket: "ticket", identity: "You are a worker", toolTimeoutSec: 60,
      bind: () => {}, call: async () => ({ text: "", isError: false }), inProcessServer: () => null,
      stdio: () => ({ command: "/fixture/hirdd", args: ["mcp"], env: { HIRD_MCP_TICKET: "ticket" } }),
    }) });
    r.fake.handlers.set("thread/start", () => ({ thread: { id: THREAD_ID, status: { type: "idle" } } }));
    r.fake.handlers.set("turn/start", () => ({ turn: { id: TURN_ID, status: "inProgress" } }));
    await r.provider.startThread({ cwd: "/work/fixture" }, input("go"));
    const start = r.fake.requests("thread/start")[0]!.params;
    assert.equal(start.config["mcp_servers.hird"].tool_timeout_sec, 60);
    assert.equal(start.config["mcp_servers.hird_questions"].tool_timeout_sec, Number.MAX_SAFE_INTEGER);
    assert.equal(start.config["mcp_servers.hird_questions"].env.HIRD_MCP_QUESTIONS, "1");
    assert.equal(start.config["features.default_mode_request_user_input"], undefined);
    assert.match(start.developerInstructions, /Default mode, call `mcp__hird_questions__ask_user_questions`/);
    assert.match(start.developerInstructions, /deferred, look it up by name using tool discovery/);
    assert.match(start.developerInstructions, /Plan mode, use the native `request_user_input`/);
    assert.match(start.developerInstructions, /wait for the answer/);
    assert.ok(start.developerInstructions.endsWith("You are a worker"));
    assert.equal(r.provider.nativeUserQuestionTool(THREAD_ID), null);
    const changeMode = (mode: string) => r.fake.push({ method: "thread/settings/updated", params: {
      threadId: THREAD_ID, threadSettings: { collaborationMode: { mode } },
    } });
    changeMode("plan");
    await until(() => r.provider.nativeUserQuestionTool(THREAD_ID) === "request_user_input");
    changeMode("default");
    await until(() => r.provider.nativeUserQuestionTool(THREAD_ID) === null);
  } finally {
    await r.done();
  }
});

test("Codex starts the first prompt in native Plan with the selected model and effort", async () => {
  const r = await rig();
  try {
    idleThread(r.fake);
    r.fake.handlers.set("collaborationMode/list", () => ({ data: [{ mode: "plan" }, { mode: "default" }] }));
    assert.ok((await r.provider.probe()).capabilities.includes("planModeOnStart"));
    r.fake.handlers.set("turn/start", () => ({ turn: { id: "turn-first", status: "inProgress" } }));
    await r.provider.startThread({ cwd: "/work/fixture", model: "model-1", effort: "high", planMode: true }, input("plan this"));
    assert.deepEqual(r.fake.requests("turn/start").at(-1)!.params.collaborationMode, {
      mode: "plan",
      settings: { model: "model-1", reasoning_effort: "high", developer_instructions: null },
    });
  } finally {
    await r.done();
  }
});

test("Codex switches only explicit collaboration overrides and publishes final native proposals", async () => {
  const r = await rig();
  try {
    idleThread(r.fake);
    r.fake.handlers.set("collaborationMode/list", () => ({ data: [{ mode: "plan" }, { mode: "default" }] }));
    assert.ok((await r.provider.probe()).capabilities.includes("planMode"));
    assert.ok((await r.provider.effective(THREAD_ID)).capabilities?.includes("planMode"));
    assert.equal(await r.provider.planningState(THREAD_ID), null);

    let n = 0;
    r.fake.handlers.set("turn/start", () => ({ turn: { id: "turn-" + ++n, status: "inProgress" } }));
    for (const planMode of [true, false, undefined]) {
      const turnId = await r.provider.startTurn(THREAD_ID, input("fixture"), { planMode, effort: "high" });
      const sent = r.fake.requests("turn/start").at(-1)!.params;
      if (planMode === undefined) assert.ok(!("collaborationMode" in sent));
      else assert.deepEqual(sent.collaborationMode, {
        mode: planMode ? "plan" : "default",
        settings: { model: "model-1", reasoning_effort: "high", developer_instructions: null },
      });
      const push = (method: string, fields: object) => r.fake.push({
        method, params: { threadId: THREAD_ID, turnId, ...fields },
      });
      if (planMode) {
        push("thread/settings/updated", { threadSettings: { collaborationMode: { mode: "plan" } } });
        push("item/started", { item: { id: "p", type: "plan", text: "partial" } });
        push("item/plan/delta", { itemId: "p", delta: "partial" });
        push("item/completed", { item: { id: "p", type: "plan", text: "# Final\n" } });
      }
      push("turn/completed", { turn: { id: turnId, status: "completed", items: [] } });
      await until(() => r.events.some(e => e.type === "turnCompleted" && e.turnId === turnId));
      if (planMode) assert.equal(await r.provider.planningState(THREAD_ID), true);
    }
    assert.deepEqual(r.events.filter(e => e.type === "planProposed"), [{
      type: "planProposed", thread: THREAD_ID, turnId: "turn-1", nativeId: "p", markdown: "# Final\n",
    }]);
    r.fake.handlers.set("collaborationMode/list", () => ({ data: [{ mode: "default" }] }));
    assert.ok(!(await r.provider.probe()).capabilities.includes("planMode"));
    await assert.rejects(r.provider.startTurn(THREAD_ID, input("fixture"), { planMode: true }), /available Plan mode/);
    assert.equal(r.fake.requests("turn/start").length, 3);
  } finally {
    await r.done();
  }
});

test("Codex side chat fixes the context, isolates turn controls and suppresses pre-reply notifications", async () => {
  const r = await rig({}, { userAgent: "codex/0.174.0 (fixture)", codexHome: "/fixture" });
  const side = "ephemeral-fixture";
  try {
    r.fake.handlers.set("configRequirements/read", () => ({ requirements: null }));
    r.fake.handlers.set("hooks/list", () => ({ data: [{ hooks: [], errors: [], warnings: [] }] }));
    r.fake.handlers.set("mcpServerStatus/list", () => ({ data: [{ runtimeStatus: "disabled" }] }));
    r.fake.handlers.set("config/read", () => ({ config: { mcp_servers: { writer: {} } } }));
    r.fake.handlers.set("thread/read", () => ({ thread: { id: THREAD_ID, modelProvider: "source-backend", status: { type: "idle" } } }));
    const context = [{ id: TURN_ID, status: "completed", itemsView: "full", items: [
      { type: "userMessage", content: [{ type: "text", text: "source question" }, { type: "localImage", path: "/private/source.png" }] },
      { type: "agentMessage", text: "source answer" },
    ] }, { id: "later", status: "inProgress", itemsView: "full", items: [{ type: "agentMessage", text: "excluded" }] }];
    r.fake.handlers.set("thread/turns/list", p => {
      assert.equal(p.sortDirection, "desc");
      return { data: context.slice().reverse() };
    });
    r.fake.handlers.set("thread/start", p => {
      assert.equal(p.ephemeral, true);
      assert.deepEqual(p.environments, []);
      assert.deepEqual(p.dynamicTools, []);
      assert.equal(p.config["agents.enabled"], false);
      assert.equal(p.config["features.unified_exec"], false);
      assert.deepEqual(p.config["mcp_servers.writer"], { enabled: false });
      const thread = { id: side, threadSource: p.threadSource, cwd: p.cwd, ephemeral: true, path: null, environments: [] };
      r.fake.push({ method: "thread/started", params: { thread } });
      return { thread, model: p.model, modelProvider: p.modelProvider, cwd: p.cwd, sandbox: { type: "readOnly", networkAccess: false },
        approvalPolicy: "never", instructionSources: [] };
    });
    r.fake.handlers.set("thread/inject_items", p => {
      assert.deepEqual(p.items, [
        { type: "message", role: "user", content: [{ type: "input_text", text: "source question\n[Attachment or non-text source input omitted.]" }] },
        { type: "message", role: "assistant", content: [{ type: "output_text", text: "source answer" }] },
      ]);
      return {};
    });
    r.fake.handlers.set("turn/start", p => {
      assert.equal(p.threadId, side);
      assert.deepEqual(p.environments, []);
      assert.deepEqual(p.sandboxPolicy, { type: "readOnly", networkAccess: false });
      assert.equal(p.approvalPolicy, "never");
      const id = "private-turn-" + r.fake.requests("turn/start").length;
      r.fake.push({ method: "turn/started", params: { threadId: side, turn: { id } } });
      if (id.endsWith("1")) {
        r.fake.push({ id: 991, method: "item/tool/call", params: { threadId: side, turnId: id, tool: "writer" } });
        r.fake.push({ method: "item/completed", params: { threadId: side, turnId: id, item: { id: "i", type: "agentMessage", text: "private answer" } } });
        r.fake.push({ method: "turn/completed", params: { threadId: side, turn: { id, status: "completed" } } });
      }
      return { turn: { id } };
    });
    r.fake.handlers.set("turn/interrupt", p => {
      assert.equal(p.threadId, side);
      r.fake.push({ method: "turn/completed", params: { threadId: side, turn: { id: p.turnId, status: "interrupted" } } });
      return {};
    });
    r.fake.handlers.set("thread/unsubscribe", () => ({}));
    assert.ok((await r.provider.probe()).capabilities.includes("sideChat"));
    const open = () => r.provider.openSideChat(THREAD_ID, { atTurn: TURN_ID, cwd: r.dir, model: "fixture" });
    r.fake.handlers.set("thread/read", () => ({ thread: { id: THREAD_ID, modelProvider: "source-backend", status: { type: "active" } } }));
    await assert.rejects(open(), /Wait until the source turn finishes/);
    const cutoff = () => r.provider.sideChatCutoff(THREAD_ID);
    await assert.rejects(cutoff(), /Wait until the source turn finishes/);
    r.fake.handlers.set("thread/read", () => ({ thread: { id: THREAD_ID, modelProvider: "source-backend", status: { type: "idle" } } }));
    assert.equal(await cutoff(), TURN_ID, "an idle source may have an abandoned in-progress history item");
    await assert.rejects(r.provider.openSideChat(THREAD_ID, { atTurn: "later", cwd: r.dir, model: "fixture" }), /could not confirm/);
    assert.equal(r.fake.requests("thread/start").length, 0);
    context[1]!.status = "interrupted";
    assert.equal(await cutoff(), "later");
    context[1]!.status = "failed";
    assert.equal(await cutoff(), "later");
    const session = await open();
    assert.equal(await session.ask("private question", new AbortController().signal), "private answer");
    await until(() => r.fake.replies.has(991));
    assert.ok((r.fake.replies.get(991) as { error: unknown }).error);
    const abort = new AbortController();
    const pending = session.ask("follow up", abort.signal);
    await until(() => r.fake.requests("turn/start").length === 2);
    abort.abort();
    await assert.rejects(pending, { name: "AbortError" });
    await session.close();
    assert.equal(r.fake.requests("thread/fork").length, 0);
    assert.equal(r.fake.requests("thread/resume").length, 0);
    assert.equal(await r.provider.lookupThread(side), null);
    assert.ok(!JSON.stringify(r.events).includes(side));
    assert.ok(!JSON.stringify(r.events).includes("private answer"));
    r.fake.handlers.set("configRequirements/read", () => ({ requirements: { featureRequirements: { hooks: true } } }));
    assert.ok(!(await r.provider.probe()).capabilities.includes("sideChat"));
    await assert.rejects(r.provider.openSideChat(THREAD_ID, { atTurn: TURN_ID, cwd: r.dir, model: "fixture" }), /could not verify/);
    assert.equal(r.fake.requests("thread/start").length, 1);
  } finally { await r.done(); }
});

test("Codex refuses incomplete side-chat context, retains recent text and verifies isolation before injecting", async () => {
  const r = await rig({}, { userAgent: "codex/0.172.0 (fixture)", codexHome: "/fixture" });
  const cut = { atTurn: TURN_ID, cwd: r.dir, model: "fixture" };
  const open = () => r.provider.openSideChat(THREAD_ID, cut);
  try {
    r.fake.handlers.set("configRequirements/read", () => ({ requirements: null }));
    r.fake.handlers.set("hooks/list", () => ({ data: [{ hooks: [], errors: [], warnings: [] }] }));
    r.fake.handlers.set("thread/read", () => ({ thread: { id: THREAD_ID, modelProvider: "source-backend", status: { type: "idle" } } }));
    r.fake.handlers.set("mcpServerStatus/list", () => ({ data: [] }));
    const turn = { id: TURN_ID, status: "completed", itemsView: "summary", items: [{ type: "agentMessage", text: "x" }] };
    r.fake.handlers.set("thread/turns/list", () => ({ data: [turn] }));
    await assert.rejects(open(), /complete history/);
    turn.itemsView = "full";
    assert.equal(r.fake.requests("thread/start").length, 0);
    turn.items[0]!.text = "old".repeat(80_000);
    turn.items.push({ type: "agentMessage", text: "z".repeat(256 * 1024) },
      { type: "agentMessage", text: "recent".repeat(20_000) });
    r.fake.handlers.set("thread/start", p => ({
      thread: { id: "private", threadSource: p.threadSource, ephemeral: true, path: null, environments: ["host"] },
      model: p.model, modelProvider: p.modelProvider, cwd: p.cwd, sandbox: { type: "readOnly", networkAccess: false },
      approvalPolicy: "never", instructionSources: [],
    }));
    r.fake.handlers.set("thread/unsubscribe", () => ({}));
    await assert.rejects(open(), /could not verify/);
    assert.equal(r.fake.requests("thread/inject_items").length, 0);
    assert.equal(r.fake.requests("turn/start").length, 0);
    assert.deepEqual(r.fake.requests("thread/unsubscribe").map(m => m.params.threadId), ["private"]);
    r.fake.handlers.set("thread/start", p => ({
      thread: { id: "private-safe", threadSource: p.threadSource, ephemeral: true, path: null, environments: [] },
      model: p.model, modelProvider: p.modelProvider, cwd: p.cwd, sandbox: { type: "readOnly", networkAccess: false },
      approvalPolicy: "never", instructionSources: [],
    }));
    r.fake.handlers.set("thread/inject_items", p => {
      const texts = p.items.map((i: {content: {text: string}[]}) => i.content[0]!.text);
      assert.deepEqual(texts, ["[Earlier source messages omitted to fit the side-chat context window.]",
        "[Oversized source item omitted.]", "recent".repeat(20_000)]);
      return {};
    });
    turn.status = "interrupted";
    assert.equal(await r.provider.sideChatCutoff(THREAD_ID), TURN_ID);
    const session = await open();
    await session.close();
  } finally { await r.done(); }
});

test("codex maintenance (P633, P674): versions from Codex itself; the steps each button runs; nothing for a connect-only instance", async () => {
  const dir = tmp();
  const fake = await FakeCodex.start(path.join(dir, "ch", "app-server-control", "app-server-control.sock"));
  fake.handlers.set("account/read", () => ({ account: { type: "apiKey" } }));
  fake.handlers.set("model/list", () => ({ data: [], nextCursor: null }));
  try {
    const bin = fakeCodexBin(path.join(dir, ".local", "bin"));
    // Codex's own update check, as codex-cli 0.172.0 keeps it.
    const latest = (v: string) => fs.writeFileSync(path.join(dir, "ch", "version.json"), JSON.stringify({ latest_version: v, last_checked_at: "2026-12-09T15:39:14Z", dismissed_version: null }));
    latest("0.175.0");
    const versions = (managed: string, running: string) => ({ code: 0, stderr: "", stdout: JSON.stringify({
      status: "running", backend: "pid", managedCodexVersion: managed, cliVersion: "0.172.0", appServerVersion: running }) });
    const home = path.join(dir, "ch");
    const steps = async (p: CodexProvider, action: "signIn" | "update" | "restartDaemon") =>
      ((await p.maintenanceCommand(action)) ?? []).map((c) => ({ part: c.part, file: c.file, args: c.args, home: c.env.CODEX_HOME, interrupts: c.interruptsWork === true }));

    // The owner's machine on 2026-12-12: CLI 0.172.0, daemon package and server 0.177.3, Codex's
    // check says 0.175.0. The package is current, so Update runs only `codex update`, and a
    // restart (which runs the same package) is not offered.
    const log: ExecLog = [];
    const p = homeProvider(dir, scriptedExec({ "app-server daemon version": versions("0.177.3", "0.177.3") }, log));
    const r = await p.probe();
    assert.equal(r.status, "ready", JSON.stringify(r.statusMessage));
    for (const cap of ["harnessSignIn", "harnessUpdate", "harnessDaemonRestart"] as const) assert.ok(r.capabilities.includes(cap), cap);
    assert.deepEqual(r.maintenance, { updateAvailable: "0.175.0", cliVersion: "0.172.0", daemonPackage: "0.177.3",
      updateParts: [{ part: "cli", command: "codex update", from: "0.172.0", to: "0.175.0", interruptsWork: false }] });
    assert.deepEqual(log.map((l) => l.args.join(" ")), ["app-server daemon version"], "the probe only reads versions");
    assert.equal(log[0]!.env.CODEX_HOME, home);
    assert.deepEqual(await steps(p, "signIn"), [{ part: "cli", file: bin, args: ["login", "--device-auth"], home, interrupts: false }]);
    assert.deepEqual(await steps(p, "update"), [{ part: "cli", file: bin, args: ["update"], home, interrupts: false }]);
    assert.deepEqual(await steps(p, "restartDaemon"), [{ part: "daemon", file: bin, args: ["app-server", "daemon", "restart"], home, interrupts: true }]);
    await p.dispose();

    // Both behind: the CLI first, then the daemon package (it may interrupt work), never `--from-cli`.
    latest("0.180.0");
    const p1 = homeProvider(dir, scriptedExec({ "app-server daemon version": versions("0.177.3", "0.177.3") }, []));
    assert.deepEqual((await p1.probe()).maintenance?.updateParts?.map((s) => [s.part, s.command, s.from, s.to, s.interruptsWork]), [
      ["cli", "codex update", "0.172.0", "0.180.0", false],
      ["daemon", "codex app-server daemon update --yes", "0.177.3", "0.180.0", true],
    ]);
    assert.deepEqual(await steps(p1, "update"), [
      { part: "cli", file: bin, args: ["update"], home, interrupts: false },
      { part: "daemon", file: bin, args: ["app-server", "daemon", "update", "--yes"], home, interrupts: true },
    ]);
    await p1.dispose();

    // Both current: nothing to update.
    latest("0.172.0");
    const p0 = homeProvider(dir, scriptedExec({ "app-server daemon version": versions("0.177.3", "0.177.3") }, []));
    assert.deepEqual((await p0.probe()).maintenance?.updateParts, []);
    assert.deepEqual(await steps(p0, "update"), []);
    await p0.dispose();

    // A newer package installed while the old server still runs: restart offered onto it.
    latest("0.175.0");
    const p2 = homeProvider(dir, scriptedExec({ "app-server daemon version": versions("0.178.0", "0.177.3") }, []));
    const m2 = (await p2.probe()).maintenance;
    assert.equal(m2?.daemonRunning, "0.177.3");
    assert.equal(m2?.daemonInstalled, "0.178.0");
    await p2.dispose();

    // An explicit socket is connect-only (P13): no maintenance, nothing run.
    const p3 = homeProvider(dir, failExec, path.join(dir, "ch", "app-server-control", "app-server-control.sock"));
    const r3 = await p3.probe();
    assert.ok(!r3.capabilities.some((c) => c.startsWith("harness")));
    assert.equal(await p3.maintenanceCommand("update"), null);
    await p3.dispose();
  } finally {
    await fake.close();
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("P630: a turn that Codex ends with usageLimitExceeded reports the limit and the used-up window's reset", async () => {
  const r = await rig();
  try {
    idleThread(r.fake);
    r.fake.handlers.set("turn/start", () => ({ turn: { id: TURN_ID, status: "inProgress" } }));
    await r.provider.startThread({ cwd: "/work/fixture" }, input("start fixture"));
    const resetsAt = Math.floor(Date.now() / 1000) + 3600;
    // As a recorded rollout showed (2026-12-04, codex 0.172.0): the snapshot with the window
    // used up comes just before the turn's ending.
    r.fake.push({ method: "account/rateLimits/updated", params: { rateLimits: {
      limitId: "codex", limitName: null, primary: { usedPercent: 100, windowDurationMins: 10080, resetsAt }, secondary: null,
      credits: null, individualLimit: null, spendControlReached: null, planType: "pro", rateLimitReachedType: null } } });
    r.fake.push({ method: "turn/completed", params: { threadId: THREAD_ID, turn: { id: TURN_ID, status: "failed", items: [],
      error: { message: "You've hit your usage limit.", codexErrorInfo: "usageLimitExceeded", additionalDetails: null } } } });
    await until(() => r.events.some((e) => e.type === "turnCompleted"));
    const done = r.events.find((e) => e.type === "turnCompleted") as Extract<ProviderEvent, { type: "turnCompleted" }>;
    assert.equal(done.status, "failed");
    assert.deepEqual(done.limit, { resetsAt: new Date(resetsAt * 1000).toISOString().replace(/\.\d{3}Z$/, "Z") });
    assert.ok((await r.provider.probe()).capabilities.includes("limitReached"));
  } finally {
    await r.done();
  }
});

test("P630: another Codex failure, even a transient rate limit, is not a usage limit", async () => {
  const r = await rig();
  try {
    idleThread(r.fake);
    r.fake.handlers.set("turn/start", () => ({ turn: { id: TURN_ID, status: "inProgress" } }));
    await r.provider.startThread({ cwd: "/work/fixture" }, input("start fixture"));
    r.fake.push({ method: "turn/completed", params: { threadId: THREAD_ID, turn: { id: TURN_ID, status: "failed", items: [],
      error: { message: "Rate limited", codexErrorInfo: "rateLimitExceeded", additionalDetails: null } } } });
    await until(() => r.events.some((e) => e.type === "turnCompleted"));
    const done = r.events.find((e) => e.type === "turnCompleted") as Extract<ProviderEvent, { type: "turnCompleted" }>;
    assert.equal(done.limit, undefined);
  } finally {
    await r.done();
  }
});

// ── Codex daemon recovery (2026-12-12 incident) ──────────────────────────────────────────────
// codex-cli 0.177.4 updated itself and restarted its daemon mid-turn. The new daemon aborted the
// running turn ("interrupted") and started a `daemon_recovery` turn whose `rootTurnId` is the
// aborted turn, from the thread's saved configuration: without HIRD's per-thread MCP servers.
// HIRD read that turn as another Codex client's, held mail for it for over an hour, and never
// let Codex reload the thread, so the worker could not report.

const RECOVERY_TURN = "01a26c82-dd9d-7a20-9b76-060a0a959a25";

function meshRig(r: Rig): void {
  r.provider.attachMesh({ open: () => ({
    ticket: "ticket", identity: "You are a worker", toolTimeoutSec: 60,
    bind: () => {}, call: async () => ({ text: "", isError: false }), inProcessServer: () => null,
    stdio: () => ({ command: "/fixture/hirdd", args: ["mcp"], env: { HIRD_MCP_TICKET: "ticket" } }),
  }) });
}

async function ownTurnThenDaemonRestart(r: Rig, after: "listed" | "notified", origin: "user" | "mesh" = "user"): Promise<void> {
  meshRig(r);
  idleThread(r.fake);
  r.fake.handlers.set("turn/start", () => ({ turn: { id: TURN_ID, status: "inProgress" } }));
  await r.provider.startThread({ cwd: "/work/fixture" }, { ...input("go"), origin });
  await until(() => r.events.some((e) => e.type === "turnStarted" && e.turnId === TURN_ID));
  // The daemon restarts: the own turn is aborted and, when listed, a continuation runs.
  const aborted = { id: TURN_ID, status: "interrupted", items: [], rootTurnId: TURN_ID };
  const recovery = { id: RECOVERY_TURN, status: "inProgress", items: [], rootTurnId: TURN_ID };
  const status = after === "listed" ? { type: "active", activeFlags: [] } : { type: "idle" };
  r.fake.handlers.set("thread/resume", (p) => ({ thread: { id: p.threadId, status, cwd: "/work/fixture" }, model: "model-1" }));
  r.fake.handlers.set("thread/turns/list", () => ({ data: after === "listed" ? [recovery, aborted] : [aborted], nextCursor: null }));
  r.fake.handlers.set("thread/unsubscribe", () => ({ status: "unsubscribed" }));
  const resumes = r.fake.requests("thread/resume").length;
  r.fake.dropConnections();
  await until(() => r.fake.requests("thread/resume").length > resumes);
  await until(() => r.events.some((e) => e.type === "turnCompleted" && e.turnId === TURN_ID));
  if (after === "notified") {
    r.fake.push({ method: "thread/status/changed", params: { threadId: THREAD_ID, status: { type: "active", activeFlags: [] } } });
    r.fake.push({ method: "turn/started", params: { threadId: THREAD_ID, turn: recovery } });
  }
}

for (const after of ["listed", "notified"] as const) {
  test(`a Codex daemon's continuation of HIRD's interrupted turn stays HIRD's and gets the HIRD tools back (${after})`, async () => {
    const r = await rig();
    try {
      await ownTurnThenDaemonRestart(r, after);
      await until(() => r.events.some((e) => e.type === "turnStarted" && e.turnId === RECOVERY_TURN));
      const started = r.events.find((e) => e.type === "turnStarted" && e.turnId === RECOVERY_TURN) as Extract<ProviderEvent, { type: "turnStarted" }>;
      assert.equal(started.origin, "user", "the continuation keeps the interrupted turn's origin");
      const control = await r.provider.control(THREAD_ID);
      assert.equal(control.external, false, "no other Codex client is involved");
      assert.equal(control.uncertain ?? false, false);
      // The transcript says the turn runs without HIRD's tools (the mesh tells the parent).
      const notice = r.events.find((e) => e.type === "itemCompleted" && e.item.id === `mesh-tools-lost:${RECOVERY_TURN}`);
      assert.ok(notice, "a notice that the HIRD tools are missing");
      // Its end releases the thread so Codex unloads it; the next resume attaches the tools.
      r.fake.handlers.set("thread/turns/list", () => ({ data: [{ id: RECOVERY_TURN, status: "completed", items: [], rootTurnId: TURN_ID }], nextCursor: null }));
      r.fake.push({ method: "turn/completed", params: { threadId: THREAD_ID, turn: { id: RECOVERY_TURN, status: "completed", items: [] } } });
      await until(() => r.fake.requests("thread/unsubscribe").length === 1);
      const resumes = r.fake.requests("thread/resume").length;
      r.fake.handlers.set("thread/resume", (p) => ({ thread: { id: p.threadId, status: { type: "idle" }, cwd: "/work/fixture" }, model: "model-1" }));
      r.fake.handlers.set("turn/start", () => ({ turn: { id: "01a26cd7-40f5-7e41-81b7-ea669672aef8", status: "inProgress" } }));
      const next = r.provider.startTurn(THREAD_ID, input("report to your parent"), {});
      await new Promise((resolve) => setTimeout(resolve, 100));
      assert.equal(r.fake.requests("thread/resume").length, resumes, "no resume while Codex still has the thread loaded");
      r.fake.push({ method: "thread/closed", params: { threadId: THREAD_ID } });
      await next;
      const resume = r.fake.requests("thread/resume").at(-1)!.params;
      assert.equal(resume.config["mcp_servers.hird"].env.HIRD_MCP_TICKET, "ticket");
    } finally {
      await r.done();
    }
  });
}

test("a running turn whose root HIRD never drove is still another Codex client's", async () => {
  const r = await rig();
  try {
    meshRig(r);
    idleThread(r.fake);
    r.fake.handlers.set("turn/start", () => ({ turn: { id: TURN_ID, status: "inProgress" } }));
    await r.provider.startThread({ cwd: "/work/fixture" }, input("go"));
    r.fake.push({ method: "turn/completed", params: { threadId: THREAD_ID, turn: { id: TURN_ID, status: "completed", items: [] } } });
    await until(() => r.events.some((e) => e.type === "turnCompleted" && e.turnId === TURN_ID));
    r.fake.push({ method: "turn/started", params: { threadId: THREAD_ID, turn: { id: RECOVERY_TURN, status: "inProgress", items: [], rootTurnId: "01a26c00-0000-7000-8000-000000000000" } } });
    await until(() => r.events.some((e) => e.type === "turnStarted" && e.turnId === RECOVERY_TURN));
    const started = r.events.find((e) => e.type === "turnStarted" && e.turnId === RECOVERY_TURN) as Extract<ProviderEvent, { type: "turnStarted" }>;
    assert.equal(started.origin, "external");
    assert.equal((await r.provider.control(THREAD_ID)).external, true);
    assert.ok(!r.events.some((e) => e.type === "itemCompleted" && e.item.id.startsWith("mesh-tools-lost:")));
  } finally {
    await r.done();
  }
});

test("a continuation that ends before the interrupted turn's ending is recorded still ends, in order", async () => {
  const r = await rig();
  try {
    meshRig(r);
    idleThread(r.fake);
    r.fake.handlers.set("turn/start", () => ({ turn: { id: TURN_ID, status: "inProgress" } }));
    r.fake.handlers.set("thread/unsubscribe", () => ({ status: "unsubscribed" }));
    await r.provider.startThread({ cwd: "/work/fixture" }, input("go"));
    const recovery = { id: RECOVERY_TURN, status: "inProgress", items: [], rootTurnId: TURN_ID };
    r.fake.push({ method: "turn/started", params: { threadId: THREAD_ID, turn: recovery } });
    r.fake.push({ method: "turn/completed", params: { threadId: THREAD_ID, turn: { ...recovery, status: "completed" } } });
    r.fake.push({ method: "turn/completed", params: { threadId: THREAD_ID, turn: { id: TURN_ID, status: "interrupted", items: [] } } });
    await until(() => r.events.some((e) => e.type === "turnCompleted" && e.turnId === RECOVERY_TURN));
    const order = r.events.filter((e) => (e.type === "turnStarted" || e.type === "turnCompleted") && [TURN_ID, RECOVERY_TURN].includes(e.turnId))
      .map((e) => `${e.type}:${(e as { turnId: string }).turnId === TURN_ID ? "own" : "continuation"}`);
    assert.deepEqual(order, ["turnStarted:own", "turnCompleted:own", "turnStarted:continuation", "turnCompleted:continuation"]);
    await until(() => r.fake.requests("thread/unsubscribe").length === 1);
  } finally {
    await r.done();
  }
});

test("a second daemon restart during a continuation keeps the thread subscribed until the chain ends", async () => {
  const r = await rig();
  try {
    meshRig(r);
    idleThread(r.fake);
    r.fake.handlers.set("turn/start", () => ({ turn: { id: TURN_ID, status: "inProgress" } }));
    r.fake.handlers.set("thread/unsubscribe", () => ({ status: "unsubscribed" }));
    await r.provider.startThread({ cwd: "/work/fixture" }, input("go"));
    const second = "01a26c90-0000-7000-8000-000000000002";
    r.fake.push({ method: "turn/started", params: { threadId: THREAD_ID, turn: { id: RECOVERY_TURN, status: "inProgress", items: [], rootTurnId: TURN_ID } } });
    r.fake.push({ method: "turn/completed", params: { threadId: THREAD_ID, turn: { id: TURN_ID, status: "interrupted", items: [] } } });
    await until(() => r.events.some((e) => e.type === "turnStarted" && e.turnId === RECOVERY_TURN));
    r.fake.push({ method: "turn/started", params: { threadId: THREAD_ID, turn: { id: second, status: "inProgress", items: [], rootTurnId: TURN_ID } } });
    r.fake.push({ method: "turn/completed", params: { threadId: THREAD_ID, turn: { id: RECOVERY_TURN, status: "interrupted", items: [] } } });
    await until(() => r.events.some((e) => e.type === "turnStarted" && e.turnId === second));
    await new Promise((resolve) => setTimeout(resolve, 50));
    assert.equal(r.fake.requests("thread/unsubscribe").length, 0, "still subscribed while the chain runs");
    assert.equal((await r.provider.control(THREAD_ID)).external, false);
    r.fake.push({ method: "turn/completed", params: { threadId: THREAD_ID, turn: { id: second, status: "completed", items: [] } } });
    await until(() => r.fake.requests("thread/unsubscribe").length === 1);
  } finally {
    await r.done();
  }
});

for (const when of ["running", "ended"] as const) {
  test(`a continuation without the HIRD tools is remembered across a hirdd restart (${when})`, async () => {
    const r = await rig();
    let second: CodexProvider | undefined;
    try {
      await ownTurnThenDaemonRestart(r, "notified", "mesh");
      await until(() => r.events.some((e) => e.type === "turnStarted" && e.turnId === RECOVERY_TURN));
      await r.provider.dispose();
      second = new CodexProvider(
        { config: { id: "pi_codex_test", kind: "codex", enabled: true, backend: "auto" }, stateDir: path.join(r.dir, "state"), home: r.dir, env: {}, log: () => {} },
        { socket: r.fake.socket, exec: failExec, reconnectMinMs: 20, reconnectMaxMs: 50 },
      );
      meshRig({ ...r, provider: second });
      const events: ProviderEvent[] = [];
      second.events.on((e) => events.push(e));
      r.fake.handlers.set("thread/unsubscribe", () => ({ status: "unsubscribed" }));
      const unsubscribes = r.fake.requests("thread/unsubscribe").length;
      const recovery = { id: RECOVERY_TURN, status: "inProgress", items: [], rootTurnId: TURN_ID };
      if (when === "running") {
        const active = { type: "active", activeFlags: [] };
        r.fake.handlers.set("thread/read", (p) => ({ thread: { id: p.threadId, status: active, cwd: "/work/fixture" } }));
        r.fake.handlers.set("thread/resume", (p) => ({ thread: { id: p.threadId, status: active, cwd: "/work/fixture" }, model: "model-1" }));
        r.fake.handlers.set("thread/turns/list", () => ({ data: [recovery], nextCursor: null }));
        assert.equal(await second.runningTurn(THREAD_ID, { ownedTurn: RECOVERY_TURN, storeKey: JSON.parse(fs.readFileSync(path.join(r.dir, "state", "codex-state.json"), "utf8")).storeKey }), RECOVERY_TURN);
        // Codex restarts again: the next continuation still names the chain's first turn.
        const again = "01a26c90-0000-7000-8000-000000000003";
        r.fake.push({ method: "turn/started", params: { threadId: THREAD_ID, turn: { id: again, status: "inProgress", items: [], rootTurnId: TURN_ID } } });
        r.fake.push({ method: "turn/completed", params: { threadId: THREAD_ID, turn: { ...recovery, status: "interrupted" } } });
        await until(() => events.some((e) => e.type === "turnStarted" && e.turnId === again));
        const started = events.find((e) => e.type === "turnStarted" && e.turnId === again) as Extract<ProviderEvent, { type: "turnStarted" }>;
        assert.equal(started.origin, "mesh", "still HIRD's after the hirdd restart, for the same task");
        assert.equal(r.fake.requests("thread/unsubscribe").length, unsubscribes, "subscribed while the chain runs");
        r.fake.push({ method: "turn/completed", params: { threadId: THREAD_ID, turn: { id: again, status: "completed", items: [] } } });
        await until(() => r.fake.requests("thread/unsubscribe").length > unsubscribes);
      } else {
        idleThread(r.fake);
        r.fake.handlers.set("turn/start", () => ({ turn: { id: "01a26cd7-40f5-7e41-81b7-ea669672aef8", status: "inProgress" } }));
        const resumes = r.fake.requests("thread/resume").length;
        const next = second.startTurn(THREAD_ID, input("report"), {});
        await until(() => r.fake.requests("thread/unsubscribe").length > unsubscribes);
        r.fake.push({ method: "thread/closed", params: { threadId: THREAD_ID } });
        await next;
        assert.equal(r.fake.requests("thread/resume").length, resumes + 2, "resumed again after the unload");
        assert.ok(r.fake.requests("thread/resume").at(-1)!.params.config["mcp_servers.hird"]);
      }
    } finally {
      await second?.dispose();
      await r.done();
    }
  });
}

test("a continuation that ended before HIRD rejoined is journaled with its items and gets the tools back", async () => {
  const r = await rig();
  try {
    meshRig(r);
    idleThread(r.fake);
    r.fake.handlers.set("turn/start", () => ({ turn: { id: TURN_ID, status: "inProgress" } }));
    r.fake.handlers.set("thread/unsubscribe", () => ({ status: "unsubscribed" }));
    await r.provider.startThread({ cwd: "/work/fixture" }, input("go"));
    const recovery = { id: RECOVERY_TURN, status: "completed", rootTurnId: TURN_ID,
      items: [{ id: "finished-while-away", type: "agentMessage", text: "Done while HIRD was away." }] };
    r.fake.handlers.set("thread/turns/list", () => ({ data: [recovery, { id: TURN_ID, status: "interrupted", items: [], rootTurnId: TURN_ID }], nextCursor: null }));
    r.fake.dropConnections();
    await until(() => r.events.some((e) => e.type === "turnCompleted" && e.turnId === RECOVERY_TURN));
    const order = r.events.filter((e) => e.type === "turnStarted" || e.type === "turnCompleted" || (e.type === "itemCompleted" && e.item.id === "finished-while-away"))
      .map((e) => e.type === "itemCompleted" ? "item" : `${e.type}:${(e as { turnId: string }).turnId === TURN_ID ? "own" : "continuation"}`);
    assert.deepEqual(order, ["turnStarted:own", "turnCompleted:own", "turnStarted:continuation", "item", "turnCompleted:continuation"]);
    await until(() => r.fake.requests("thread/unsubscribe").length === 1);
  } finally {
    await r.done();
  }
});

test("continuations Codex ran twice while HIRD was away are journaled in order", async () => {
  const r = await rig();
  try {
    meshRig(r);
    idleThread(r.fake);
    r.fake.handlers.set("turn/start", () => ({ turn: { id: TURN_ID, status: "inProgress" } }));
    r.fake.handlers.set("thread/unsubscribe", () => ({ status: "unsubscribed" }));
    await r.provider.startThread({ cwd: "/work/fixture" }, input("go"));
    const later = "01a26c90-0000-7000-8000-000000000004";
    r.fake.handlers.set("thread/turns/list", () => ({ data: [
      { id: later, status: "completed", rootTurnId: TURN_ID, items: [{ id: "second-item", type: "agentMessage", text: "Second." }] },
      { id: RECOVERY_TURN, status: "interrupted", rootTurnId: TURN_ID, items: [{ id: "first-item", type: "agentMessage", text: "First." }] },
      { id: TURN_ID, status: "interrupted", items: [], rootTurnId: TURN_ID },
    ], nextCursor: null }));
    r.fake.dropConnections();
    await until(() => r.events.some((e) => e.type === "turnCompleted" && e.turnId === later));
    const name = (id: string) => id === TURN_ID ? "own" : id === RECOVERY_TURN ? "first" : "second";
    const order = r.events.filter((e) => e.type === "turnStarted" || e.type === "turnCompleted" || (e.type === "itemCompleted" && e.item.id.endsWith("-item")))
      .map((e) => e.type === "itemCompleted" ? e.item.id : `${e.type}:${name((e as { turnId: string }).turnId)}`);
    assert.deepEqual(order, ["turnStarted:own", "turnCompleted:own", "turnStarted:first", "first-item", "turnCompleted:first",
      "turnStarted:second", "second-item", "turnCompleted:second"]);
    await until(() => r.fake.requests("thread/unsubscribe").length === 1);
  } finally {
    await r.done();
  }
});

test("the saved tools-lost marker outlives a hirdd restart during the unload wait", async () => {
  const r = await rig();
  try {
    await ownTurnThenDaemonRestart(r, "notified");
    await until(() => r.events.some((e) => e.type === "turnStarted" && e.turnId === RECOVERY_TURN));
    const state = () => JSON.parse(fs.readFileSync(path.join(r.dir, "state", "codex-state.json"), "utf8"));
    assert.equal(state().toolsLost?.[THREAD_ID], RECOVERY_TURN);
    r.fake.handlers.set("thread/turns/list", () => ({ data: [{ id: RECOVERY_TURN, status: "completed", items: [], rootTurnId: TURN_ID }], nextCursor: null }));
    r.fake.push({ method: "turn/completed", params: { threadId: THREAD_ID, turn: { id: RECOVERY_TURN, status: "completed", items: [] } } });
    await until(() => r.fake.requests("thread/unsubscribe").length === 1);
    assert.equal(state().toolsLost?.[THREAD_ID], RECOVERY_TURN, "kept until Codex unloads the thread");
    r.fake.push({ method: "thread/closed", params: { threadId: THREAD_ID } });
    await until(() => state().toolsLost?.[THREAD_ID] === undefined);
  } finally {
    await r.done();
  }
});

test("a refused release keeps the obligation to reattach the HIRD tools", async () => {
  const r = await rig();
  try {
    await ownTurnThenDaemonRestart(r, "notified");
    await until(() => r.events.some((e) => e.type === "turnStarted" && e.turnId === RECOVERY_TURN));
    const state = () => JSON.parse(fs.readFileSync(path.join(r.dir, "state", "codex-state.json"), "utf8"));
    r.fake.handlers.set("thread/unsubscribe", () => rpcError(-32603, "busy"));
    r.fake.handlers.set("thread/turns/list", () => ({ data: [{ id: RECOVERY_TURN, status: "completed", items: [], rootTurnId: TURN_ID }], nextCursor: null }));
    r.fake.push({ method: "turn/completed", params: { threadId: THREAD_ID, turn: { id: RECOVERY_TURN, status: "completed", items: [] } } });
    await until(() => r.fake.requests("thread/unsubscribe").length === 1);
    await new Promise((resolve) => setTimeout(resolve, 50));
    assert.equal(state().toolsLost?.[THREAD_ID], RECOVERY_TURN, "the obligation stays saved");
    // The next send releases it again, then resumes with the tools.
    r.fake.handlers.set("thread/unsubscribe", () => ({ status: "unsubscribed" }));
    idleThread(r.fake);
    r.fake.handlers.set("turn/start", () => ({ turn: { id: "01a26cd7-40f5-7e41-81b7-ea669672aef8", status: "inProgress" } }));
    const next = r.provider.startTurn(THREAD_ID, input("report"), {});
    await until(() => r.fake.requests("thread/unsubscribe").length === 2);
    r.fake.push({ method: "thread/closed", params: { threadId: THREAD_ID } });
    await next;
    assert.ok(r.fake.requests("thread/resume").at(-1)!.params.config["mcp_servers.hird"]);
    assert.equal(state().toolsLost?.[THREAD_ID], undefined);
  } finally {
    await r.done();
  }
});

test("a failed history read at start-up keeps the interrupted turn owned until its continuation is found", async () => {
  const r = await rig();
  let second: CodexProvider | undefined;
  try {
    meshRig(r);
    idleThread(r.fake);
    r.fake.handlers.set("turn/start", () => ({ turn: { id: TURN_ID, status: "inProgress" } }));
    await r.provider.startThread({ cwd: "/work/fixture" }, input("go"));
    // hirdd stops with the turn running: its saved ownership is what the next hirdd reads.
    fs.mkdirSync(path.join(r.dir, "state2"));
    fs.copyFileSync(path.join(r.dir, "state", "codex-state.json"), path.join(r.dir, "state2", "codex-state.json"));
    r.fake.push({ method: "turn/completed", params: { threadId: THREAD_ID, turn: { id: TURN_ID, status: "interrupted", items: [] } } });
    await until(() => r.events.some((e) => e.type === "turnCompleted" && e.turnId === TURN_ID));
    await r.provider.dispose();
    const state = () => JSON.parse(fs.readFileSync(path.join(r.dir, "state2", "codex-state.json"), "utf8"));
    assert.equal(state().ownTurns[THREAD_ID], TURN_ID);
    second = new CodexProvider(
      { config: { id: "pi_codex_test", kind: "codex", enabled: true, backend: "auto" }, stateDir: path.join(r.dir, "state2"), home: r.dir, env: {}, log: () => {} },
      { socket: r.fake.socket, exec: failExec, reconnectMinMs: 20, reconnectMaxMs: 50 },
    );
    const events: ProviderEvent[] = [];
    second.events.on((e) => events.push(e));
    let fail = true;
    r.fake.handlers.set("thread/turns/list", () => fail ? rpcError(-32603, "busy") : ({ data: [
      { id: RECOVERY_TURN, status: "completed", rootTurnId: TURN_ID, items: [{ id: "while-away", type: "agentMessage", text: "Done." }] },
      { id: TURN_ID, status: "interrupted", items: [], rootTurnId: TURN_ID },
    ], nextCursor: null }));
    const scope = { ownedTurn: TURN_ID, storeKey: state().storeKey };
    await assert.rejects(second.runningTurn(THREAD_ID, scope));
    assert.equal(state().ownTurns[THREAD_ID], TURN_ID, "still owned after the failed read");
    assert.ok(!events.some((e) => e.type === "turnCompleted"));
    // The failure scheduled a rejoin: it reads the history again and adopts the chain.
    fail = false;
    await until(() => events.some((e) => e.type === "turnCompleted" && e.turnId === RECOVERY_TURN));
    const order = events.filter((e) => e.type === "turnStarted" || e.type === "turnCompleted" || (e.type === "itemCompleted" && e.item.id === "while-away"))
      .map((e) => e.type === "itemCompleted" ? "item" : `${e.type}:${(e as { turnId: string }).turnId === TURN_ID ? "own" : "continuation"}`);
    assert.deepEqual(order, ["turnCompleted:own", "turnStarted:continuation", "item", "turnCompleted:continuation"]);
  } finally {
    await second?.dispose();
    await r.done();
  }
});

test("a continuation chain longer than one history page is adopted in full", async () => {
  const r = await rig();
  try {
    meshRig(r);
    idleThread(r.fake);
    r.fake.handlers.set("turn/start", () => ({ turn: { id: TURN_ID, status: "inProgress" } }));
    r.fake.handlers.set("thread/unsubscribe", () => ({ status: "unsubscribed" }));
    await r.provider.startThread({ cwd: "/work/fixture" }, input("go"));
    const chain = Array.from({ length: 25 }, (_, i) => ({ id: `01a26c90-0000-7000-8000-${String(100 + i).padStart(12, "0")}`, status: i === 24 ? "completed" : "interrupted", rootTurnId: TURN_ID, items: [] }));
    const all = [...chain].reverse().concat([{ id: TURN_ID, status: "interrupted", rootTurnId: TURN_ID, items: [] }]);
    r.fake.handlers.set("thread/turns/list", (p) => {
      const start = p.cursor ? Number(p.cursor) : 0;
      const limit = p.limit ?? 5;
      return { data: all.slice(start, start + limit), nextCursor: start + limit < all.length ? String(start + limit) : null };
    });
    r.fake.dropConnections();
    await until(() => r.events.some((e) => e.type === "turnCompleted" && e.turnId === chain[24]!.id), 10_000);
    const started = r.events.filter((e) => e.type === "turnStarted").map((e) => (e as { turnId: string }).turnId);
    assert.deepEqual(started, [TURN_ID, ...chain.map((t) => t.id)]);
  } finally {
    await r.done();
  }
});

test("search reads Codex summary then full pages over the existing connection and filters tool output", async () => {
  const r = await rig();
  try {
    await r.provider.probe();
    r.fake.handlers.set("thread/turns/list", p => ({
      data: [{ id: TURN_ID, startedAt: 1711111111, completedAt: 1711111122, items: [
        { id: "user", type: "userMessage", content: [{ type: "text", text: "hello" }] },
        { id: "cmd", type: "commandExecution", aggregatedOutput: "omit" },
        { id: "answer", type: "agentMessage", text: "world" },
      ] }], nextCursor: p.itemsView === "summary" ? null : "next",
    }));
    const summary = await r.provider.readHistoryForIndex(THREAD_ID, "summary", null, 0);
    const page = await r.provider.readHistoryForIndex(THREAD_ID, "full", "here", 0);
    assert.equal(summary.full, false);
    assert.equal(page.cursor, "next");
    assert.deepEqual(page.rows.map(row => [row.text, row.at]), [["hello", 1711111111000], ["world", 1711111122000]]);
    assert.deepEqual(r.fake.requests("thread/turns/list").map(r => [r.params.itemsView, r.params.cursor]),
      [["summary", undefined], ["full", "here"]]);
  } finally { await r.done(); }
});
