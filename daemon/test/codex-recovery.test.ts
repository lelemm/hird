import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import fs from "node:fs";
import { once } from "node:events";
import path from "node:path";
import { test } from "node:test";
import type { Item } from "../src/protocol/generated/types.js";
import { codexProviderFactory, type CodexProvider } from "../src/providers/codex/index.js";
import type { CodexConnection } from "../src/providers/codex/rpc.js";
import { Persistence } from "../src/util/persist.js";
import { FakeCodex, rpcError } from "./fixtures/codex/fake-codex.js";
import { IngressLog } from "../src/providers/ingress-log.js";
import type { ProviderEvent } from "../src/providers/types.js";
import type { ProviderIngress } from "../src/providers/ingress.js";
import { client, opId, readAll, startDaemon, text, tmpHome, until } from "./helpers.js";

const native = "same-native-thread";
const turn = "active-turn";
const options = {
  factories: [codexProviderFactory],
  env: { YAAC_FAKE_PROVIDER: "0", YAAC_CODEX_PROVIDER: "0", YAAC_CLAUDE_PROVIDER: "0" },
};

test("Codex request ingress survives a kill before or after its journal barrier", async () => {
  for (const synced of [false, true]) {
    const home = tmpHome("codex-ingress-crash-");
    const fake = await FakeCodex.start(path.join(home, "codex.sock"));
    let d: Awaited<ReturnType<typeof startDaemon>> | undefined;
    let c: Awaited<ReturnType<typeof client>> | undefined;
    let cleanupChild = async () => {};
    try {
      backend(fake, home, path.join(home, "native-store"));
      d = await startDaemon(home, options);
      c = await client(d);
      const { instance } = await c.request("providerInstance/add", { opId: opId(), kind: "codex", endpoint: { socket: fake.socket } });
      const { threadId } = await c.request("thread/start", { opId: opId(), instance: instance.id, cwd: home, input: text("go") });
      const dir = d.core.thread(threadId)!.dir;
      await c.close();
      c = undefined;
      await d.stop("seed ingress crash");
      d = undefined;
      const child = spawn(process.execPath, ["--input-type=module", "-e", `
        import { startDaemon } from ${JSON.stringify(new URL("./helpers.js", import.meta.url).href)};
        import { codexProviderFactory } from ${JSON.stringify(new URL("../src/providers/codex/index.js", import.meta.url).href)};
        import { Persistence } from ${JSON.stringify(new URL("../src/util/persist.js", import.meta.url).href)};
        const d = await startDaemon(${JSON.stringify(home)}, { ...${JSON.stringify({ env: options.env })}, factories: [codexProviderFactory] });
        await d.core.providerIngress.drain();
        const original = Persistence.prototype.syncOpenFile;
        Persistence.prototype.syncOpenFile = async function(fd, kind, directory) {
          if (kind !== "journal/events.jsonl") return original.call(this, fd, kind, directory);
          if (${synced}) await original.call(this, fd, kind, directory);
          process.stdout.write("request barrier\\n");
          await new Promise(() => {});
        };
        process.stdout.write("ready\\n");
      `], { stdio: ["ignore", "pipe", "inherit"] });
      const exited = once(child, "exit") as Promise<[number | null, NodeJS.Signals | null]>;
      cleanupChild = async () => {
        if (child.exitCode === null && child.signalCode === null) child.kill("SIGKILL");
        await exited;
      };
      let transcript = "";
      child.stdout.on("data", (data: Buffer) => { transcript += data.toString(); });
      await until(() => transcript.includes("ready") || child.exitCode !== null);
      assert.match(transcript, /ready/);
      const journalPath = path.join(dir, "journal", "events.jsonl");
      const confirmed = fs.readFileSync(journalPath);
      approval(fake, home, 91);
      await until(() => transcript.includes("request barrier") || child.exitCode !== null);
      assert.match(transcript, /request barrier/);
      await cleanupChild();
      assert.equal((await exited)[1], "SIGKILL");
      if (!synced) fs.writeFileSync(journalPath, confirmed);
      d = await startDaemon(home, options);
      c = await client(d);
      const rt = d.core.thread(threadId)!;
      assert.equal(rt.requests.size, 1);
      const [request] = rt.requests.values();
      assert.equal(request?.state, "pending");
      assert.equal(rt.journal!.entries().filter(({ event }) =>
        event.type === "itemStarted" && event.item.kind === "request" && event.item.requestId === request!.requestId).length, 1);
      assert.equal(fake.replies.size, 0);
      assert.equal(fake.requests("turn/start").length, 1);
    } finally {
      await cleanupChild();
      await c?.close();
      await d?.stop("test cleanup");
      await fake.close();
      fs.rmSync(home, { recursive: true, force: true });
    }
  }
});

test("a held session inbox retains a Codex notice and an approval settled by another client", async () => {
  const home = tmpHome("codex-ingress-retained-");
  const fake = await FakeCodex.start(path.join(home, "codex.sock"));
  let daemon: Awaited<ReturnType<typeof startDaemon>> | undefined;
  let c: Awaited<ReturnType<typeof client>> | undefined;
  let release = () => {};
  try {
    backend(fake, home, path.join(home, "native-store"));
    daemon = await startDaemon(home, options);
    c = await client(daemon);
    const { instance } = await c.request("providerInstance/add", { opId: opId(), kind: "codex", endpoint: { socket: fake.socket } });
    const { threadId } = await c.request("thread/start", { opId: opId(), instance: instance.id, cwd: home, input: text("go") });
    const state = daemon.core as unknown as { providerIngress: ProviderIngress; opts: { persistence: Persistence } };
    const ingress = state.providerIngress.storage;
    const p = state.opts.persistence;
    await until(() => ingress.progress.applied === ingress.progress.committed && !ingress.progress.pendingBytes);
    const head = ingress.progress.committed;
    const capacity = 64 * 1024 * 1024 * 7 / 8 - p.inputLoad.queued;
    assert.ok(p.reserveInput(capacity));
    release = () => { p.releaseInput(capacity); release = () => {}; };
    fake.push({ method: "guardianWarning", params: { threadId: native, turnId: turn, message: "remember this warning" } });
    approval(fake, home, 91);
    fake.push({ method: "serverRequest/resolved", params: { threadId: native, requestId: 91 } });
    await until(() => ingress.progress.committed >= head + 4, "the ingress facts to cross their separate barrier");
    assert.equal(ingress.progress.applied, head);
    assert.equal(daemon.core.thread(threadId)!.requests.size, 0);
    release();
    await until(() => ingress.progress.applied === ingress.progress.committed);
    const assertTranscript = async () => {
      const { items } = await c!.request("thread/read", { threadId }) as { items: Item[] };
      assert.equal(items.filter((item) => item.kind === "notice" && item.text === "remember this warning").length, 1);
      const asks = items.filter((item) => item.kind === "request");
      assert.equal(asks.length, 1);
      assert.equal(asks[0]?.kind === "request" && asks[0].state, "resolved");
    };
    await assertTranscript();
    assert.equal(fake.replies.size, 0);
    await c.close();
    await daemon.stop("committed ingress");
    daemon = await startDaemon(home, options);
    c = await client(daemon);
    await assertTranscript();
    assert.equal(fake.requests("turn/start").length, 1);
  } finally {
    release();
    await c?.close();
    await daemon?.stop("test cleanup");
    await fake.close();
    fs.rmSync(home, { recursive: true, force: true });
  }
});

for (const active of [true, false]) test(`new Codex notices preserve earlier notices across a daemon restart (${active ? "active turn" : "idle thread"})`, async () => {
  const home = tmpHome("codex-notice-restart-");
  const fake = await FakeCodex.start(path.join(home, "codex.sock"));
  let d: Awaited<ReturnType<typeof startDaemon>> | undefined;
  let c: Awaited<ReturnType<typeof client>> | undefined;
  try {
    backend(fake, home, path.join(home, "native-store"));
    d = await startDaemon(home, options);
    c = await client(d);
    const { instance } = await c.request("providerInstance/add", { opId: opId(), kind: "codex", endpoint: { socket: fake.socket } });
    const { threadId } = await c.request("thread/start", { opId: opId(), instance: instance.id, cwd: home, input: text("go") });
    if (!active) {
      backend(fake, home, path.join(home, "native-store"), "idle");
      fake.handlers.set("thread/turns/list", () => ({ data: [{ id: turn, status: "completed" }], nextCursor: null }));
      fake.push({ method: "turn/completed", params: { threadId: native, turn: { id: turn, status: "completed", items: [] } } });
      await until(() => !d!.core.thread(threadId)!.activeTurn);
      const { providerIngress } = d.core as unknown as { providerIngress: ProviderIngress };
      await providerIngress.drain();
    }
    const notices = async () => {
      const { items } = await c!.request("thread/read", { threadId }) as { items: Item[] };
      return items.flatMap(item => item.kind === "notice" && item.noticeKind === "warning"
        ? [{ id: item.id, turnId: item.turnId, text: item.text }] : []).sort((a, b) => a.text.localeCompare(b.text));
    };
    const warn = (message: string) => fake.push({ method: "guardianWarning", params: { threadId: native, turnId: active ? turn : "", message } });
    const restart = async (beforeOpen?: () => void) => {
      await c!.close();
      await d!.stop("restart the daemon during a native turn");
      beforeOpen?.();
      d = await startDaemon(home, options);
      c = await client(d);
    };
    warn("A warning before restart");
    await until(async () => (await notices()).length === 1);
    const first = await notices();
    await restart();
    assert.deepEqual(await notices(), first);
    const cursor = path.join(home, "provider-ingress", "applied.json");
    const before = fs.readFileSync(cursor);
    warn("B warning after restart");
    await until(async () => (await notices()).some(item => item.text === "B warning after restart"));
    const both = await notices();
    assert.deepEqual(both.map(item => item.text), ["A warning before restart", "B warning after restart"]);
    assert.deepEqual(both.map(item => item.turnId), active ? [turn, turn] : ["", ""]);
    assert.deepEqual(both.slice(0, 1), first);
    assert.notEqual(both[0]?.id, both[1]?.id);
    // Retain the committed journal and source facts, but restore the earlier applied
    // cursor, as if the daemon died after the journal sync and before its checkpoint.
    await restart(() => {
      assert.notDeepEqual(fs.readFileSync(cursor), before);
      const dir = path.dirname(cursor);
      assert.ok(fs.readdirSync(dir).some(name => name.endsWith(".jsonl") &&
        fs.readFileSync(path.join(dir, name), "utf8").includes(both[1]!.id)));
      fs.writeFileSync(cursor, before);
    });
    assert.deepEqual(await notices(), both);
    const events = d.core.thread(threadId)!.journal!.entries().flatMap(({ event }) =>
      (event.type === "itemStarted" || event.type === "itemCompleted") && event.item.kind === "notice" &&
      event.item.noticeKind === "warning" ? [[event.type, event.item.id]] : []);
    assert.deepEqual(events, both.flatMap(({ id }) => [["itemStarted", id], ["itemCompleted", id]]));
    assert.equal(fake.requests("turn/start").length, 1);
  } finally {
    await c?.close();
    await d?.stop("test cleanup");
    await fake.close();
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("a Codex reply behind a full ingress spool times out without losing the observed prefix", async () => {
  const home = tmpHome("codex-ingress-quota-");
  const fake = await FakeCodex.start(path.join(home, "codex.sock"));
  let d: Awaited<ReturnType<typeof startDaemon>> | undefined;
  let c: Awaited<ReturnType<typeof client>> | undefined;
  let release = () => {};
  try {
    backend(fake, home, path.join(home, "native-store"));
    fake.handlers.set("fixture/control", () => ({ received: true }));
    d = await startDaemon(home, options);
    c = await client(d);
    const { instance } = await c.request("providerInstance/add", { opId: opId(), kind: "codex", endpoint: { socket: fake.socket } });
    const { threadId } = await c.request("thread/start", { opId: opId(), instance: instance.id, cwd: home, input: text("go") });
    const core = d.core as unknown as { providerIngress: ProviderIngress; opts: { persistence: Persistence } };
    const storage = core.providerIngress.storage;
    const p = core.opts.persistence;
    const provider = d.core.registry.get(instance.id)!.provider as unknown as { conn: CodexConnection };
    await until(() => storage.progress.applied === storage.progress.committed && !storage.progress.pendingBytes);
    const limits = storage as unknown as { limits: { diskBytes: number } };
    limits.limits = { ...limits.limits, diskBytes: 146 * 1024 };
    const prefix = storage.progress.committed;
    const size = 64 * 1024 * 1024 * 7 / 8 - p.inputLoad.queued;
    assert.ok(p.reserveInput(size));
    release = () => { p.releaseInput(size); release = () => {}; };
    const notice = (message: string) => fake.push({ method: "guardianWarning", params: { threadId: native, turnId: turn, message } });
    const first = "x".repeat(28 * 1024);
    const second = "y".repeat(64 * 1024);
    notice(first);
    await until(() => storage.progress.committed === prefix + 2);
    notice(second);
    await assert.rejects(provider.conn.request("fixture/control", {}, 40), /no reply from Codex/);
    assert.equal(storage.progress.committed, prefix + 2);
    await c.request("ping");
    release();
    const journal = d.core.thread(threadId)!.journal!;
    await until(() => journal.entries().some(({ event }) =>
      event.type === "itemCompleted" && event.item.kind === "notice" && event.item.text === second));
    assert.deepEqual(await provider.conn.request("fixture/control"), { received: true });
    const messages = journal.entries().flatMap(({ event }) =>
      event.type === "itemCompleted" && event.item.kind === "notice" ? [event.item.text] : []);
    assert.deepEqual(messages.filter(message => message === first || message === second), [first, second]);
    assert.equal(fake.requests("turn/start").length, 1);
  } finally {
    release();
    await c?.close();
    await d?.stop("test cleanup");
    await fake.close();
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("Codex ingress preserves a foreign opening and a native deletion report while the journal is full", async () => {
  const home = tmpHome("codex-ingress-lifecycle-");
  const fake = await FakeCodex.start(path.join(home, "codex.sock"));
  let d: Awaited<ReturnType<typeof startDaemon>> | undefined;
  let c: Awaited<ReturnType<typeof client>> | undefined;
  let release = () => {};
  try {
    backend(fake, home, path.join(home, "native-store"));
    d = await startDaemon(home, options);
    c = await client(d);
    const { instance } = await c.request("providerInstance/add", { opId: opId(), kind: "codex", endpoint: { socket: fake.socket } });
    const { threadId } = await c.request("thread/start", { opId: opId(), instance: instance.id, cwd: home, input: text("go") });
    const r = () => d!.core.thread(threadId)!;
    const hold = () => {
      const { opts: { persistence }, providerIngress } = d!.core as unknown as { opts: { persistence: Persistence }; providerIngress: ProviderIngress };
      const room = 64 * 1024 * 1024 * 7 / 8 - persistence.inputLoad.queued;
      assert.ok(persistence.reserveInput(room));
      release = () => { persistence.releaseInput(room); release = () => {}; };
      return providerIngress.storage;
    };
    fake.push({ method: "turn/completed", params: { threadId: native, turn: { id: turn, status: "completed", items: [] } } });
    await until(() => !r().activeTurn);
    const foreign = "other-driver";
    let storage = hold();
    let head = storage.progress.committed;
    fake.push({ method: "turn/started", params: { threadId: native, turn: { id: foreign, status: "inProgress", items: [] } } });
    fake.push({ method: "turn/completed", params: { threadId: native, turn: { id: foreign, status: "completed", items: [] } } });
    await until(() => storage.progress.committed >= head + 2);
    release();
    const fromForeign = () => r().journal!.entries().flatMap<string | null | undefined>(({ event }) => {
      if (event.type === "turnStarted" && event.turnId === foreign) return [event.origin];
      if (event.type === "turnCompleted" && event.turnId === foreign) return [event.status];
      return [];
    });
    await until(() => fromForeign().length === 2);
    assert.deepEqual(fromForeign(), ["external", "completed"]);
    await c.close();
    await d.stop("after external turn");
    d = await startDaemon(home, options);
    c = await client(d);
    assert.deepEqual(fromForeign(), ["external", "completed"]);
    storage = hold();
    head = storage.progress.committed;
    fake.push({ method: "thread/deleted", params: { threadId: native } });
    await until(() => storage.progress.committed > head);
    assert.equal(r().record.nativeDeleteInterrupted, undefined);
    release();
    await until(() => r().journal!.entries().some(({ event }) => event.type === "itemCompleted"
      && event.item.kind === "notice" && event.item.text.includes("harness reported this session deleted")));
    assert.equal(r().record.nativeDeleteInterrupted, "reported");
    await c.close();
    await d.stop("after native deletion");
    d = await startDaemon(home, options);
    assert.equal(r().record.nativeDeleteInterrupted, "reported");
    assert.deepEqual(fromForeign(), ["external", "completed"]);
    assert.equal(fake.requests("turn/start").length, 1);
  } finally {
    release();
    await c?.close();
    await d?.stop("test cleanup");
    await fake.close();
    fs.rmSync(home, { recursive: true, force: true });
  }
});

function backend(fake: FakeCodex, home: string, store: string, status = "active", responseId = native) {
  const thread = { id: responseId, status: { type: status }, cwd: home };
  fake.handlers.set("initialize", () => ({ userAgent: "fixture", codexHome: store, platformFamily: "unix", platformOs: "linux" }));
  fake.handlers.set("account/read", () => ({ account: { type: "apiKey" } }));
  fake.handlers.set("model/list", () => ({ data: [], nextCursor: null }));
  fake.handlers.set("thread/list", () => ({ data: [], nextCursor: null }));
  fake.handlers.set("thread/read", () => ({ thread }));
  fake.handlers.set("thread/turns/list", () => ({ data: [{ id: turn, status: "inProgress" }], nextCursor: null }));
  fake.handlers.set("thread/start", () => ({ thread }));
  fake.handlers.set("turn/start", () => ({ turn: { id: turn } }));
  fake.handlers.set("thread/resume", () => ({ thread }));
}

function approval(fake: FakeCodex, home: string, id: number) {
  fake.push({ id, method: "item/commandExecution/requestApproval", params: {
    threadId: native, turnId: turn, itemId: "command-a", command: "echo ok", cwd: home,
  } });
}

test("Codex cold recovery preserves a pending approval while the instance points elsewhere or is unreachable", async () => {
  const home = tmpHome("cxrec-");
  const fake = await FakeCodex.start(path.join(home, "a.sock"));
  let d: Awaited<ReturnType<typeof startDaemon>> | undefined;
  let c: Awaited<ReturnType<typeof client>> | undefined;
  try {
    const originalStore = path.join(home, "codex-a");
    backend(fake, home, originalStore);
    d = await startDaemon(home, options);
    c = await client(d);
    const { instance } = await c.request("providerInstance/add", { opId: opId(), kind: "codex", endpoint: { socket: fake.socket } });
    const { threadId } = await c.request("thread/start", { opId: opId(), instance: instance.id, cwd: home, input: text("go") });
    approval(fake, home, 10);
    const first = await until(() => [...d!.core.thread(threadId)!.requests.values()][0]);
    assert.equal(first.state, "pending");
    await c.close();
    await d.stop("seed");

    const file = path.join(home, "instances.json");
    const config = fs.readFileSync(file, "utf8");
    const previousResumes = fake.requests("thread/resume").length;
    const previousReads = fake.requests("thread/read").length;
    const pending = () => d!.core.thread(threadId)!.requests.get(first.requestId)?.state;
    for (const status of ["active", "idle"]) {
      backend(fake, home, path.join(home, "codex-b"), status);
      d = await startDaemon(home, options);
      assert.equal(d.core.thread(threadId)!.activeTurn, turn);
      assert.equal(pending(), "pending");
      assert.equal(fake.requests("thread/resume").length, previousResumes);
      assert.equal(fake.requests("thread/read").length, previousReads);
      await d.stop("unrelated backend");
    }

    const changed = JSON.parse(config);
    changed.instances.find((p: { id: string }) => p.id === instance.id).endpoint.socket = path.join(home, "away.sock");
    fs.writeFileSync(file, JSON.stringify(changed));
    d = await startDaemon(home, options);
    c = await client(d);
    assert.equal(pending(), "pending");
    const items = (await readAll(c, threadId)).flatMap((page) => page.items);
    assert.ok(items.some((item) => item.kind === "request" && item.requestId === first.requestId && item.state === "pending"));
    await c.close();
    await d.stop("unreachable backend");

    fs.writeFileSync(file, config);
    backend(fake, home, originalStore, "active", "different-native-id");
    d = await startDaemon(home, options);
    assert.equal(pending(), "pending");
    assert.equal(fake.requests("thread/resume").length, previousResumes);
    await d.stop("wrong native id");

    backend(fake, home, originalStore);
    fake.handlers.set("thread/resume", () => {
      setImmediate(() => approval(fake, home, 11));
      return { thread: { id: native, status: { type: "active" }, cwd: home } };
    });
    d = await startDaemon(home, options);
    assert.equal(d.core.thread(threadId)!.activeTurn, turn);
    assert.equal(pending(), "pending");
    const provider = d.core.registry.get(instance.id)!.provider as CodexProvider;
    const overlap = await Promise.all([provider.runningTurn(native), provider.runningTurn(native)]);
    assert.deepEqual(overlap, [turn, turn]);
    assert.equal(fake.requests("thread/resume").length, previousResumes + 1);
    const rt = d.core.thread(threadId)!;
    assert.deepEqual([...rt.requests.keys()], [first.requestId]);
  } finally {
    await c?.close();
    await d?.stop("test cleanup");
    await fake.close();
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("two Codex instances can recover the same native id against independent stores", async () => {
  const home = tmpHome("cxpair-");
  const a = await FakeCodex.start(path.join(home, "a.sock"));
  const b = await FakeCodex.start(path.join(home, "b.sock"));
  let d: Awaited<ReturnType<typeof startDaemon>> | undefined;
  let c: Awaited<ReturnType<typeof client>> | undefined;
  try {
    backend(a, home, path.join(home, "store-a"));
    backend(b, home, path.join(home, "store-b"));
    d = await startDaemon(home, options);
    c = await client(d);
    const ids: string[] = [];
    for (const fake of [a, b]) {
      const { instance } = await c.request("providerInstance/add", { opId: opId(), kind: "codex", endpoint: { socket: fake.socket } });
      const { threadId } = await c.request("thread/start", { opId: opId(), instance: instance.id, cwd: home, input: text("go") });
      ids.push(threadId);
    }
    assert.notEqual(ids[0], ids[1]);
    approval(a, home, 10);
    await until(() => d!.core.thread(ids[0]!)?.requests.size);
    assert.equal(d.core.thread(ids[1]!)!.requests.size, 0);
    await c.close();
    await d.stop("seed");
    const resumed = [a, b].map((fake) => fake.requests("thread/resume").length);
    d = await startDaemon(home, options);
    assert.deepEqual([a, b].map((fake, i) => fake.requests("thread/resume").length - resumed[i]!), [1, 1]);
    assert.deepEqual(ids.map((id) => d!.core.thread(id)!.requests.size), [1, 0]);
    assert.notEqual(d.core.thread(ids[0]!)!.record.storeKey, d.core.thread(ids[1]!)!.record.storeKey);
  } finally {
    await c?.close();
    await d?.stop("test cleanup");
    await Promise.all([a.close(), b.close()]);
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("Codex reissues an approval after disconnect while bounded ingress retains the original", async () => {
  const home = tmpHome("cxpressure-");
  const fake = await FakeCodex.start(path.join(home, "cc.sock"));
  let d: Awaited<ReturnType<typeof startDaemon>> | undefined;
  let c: Awaited<ReturnType<typeof client>> | undefined;
  let release = () => {};
  try {
    backend(fake, home, path.join(home, "native-store"));
    fake.handlers.set("thread/resume", () => {
      setImmediate(() => approval(fake, home, 82));
      return { thread: { id: native, cwd: home, status: { type: "active" } } };
    });
    fake.handlers.set("thread/turns/list", () => ({ data: [{ id: turn, status: "inProgress", items: [
      { id: "native-missed", type: "agentMessage", text: "Retained in the native turn" },
    ] }], nextCursor: null }));
    d = await startDaemon(home, options);
    c = await client(d);
    const { instance } = await c.request("providerInstance/add", { opId: opId(), kind: "codex", endpoint: { socket: fake.socket } });
    const { threadId } = await c.request("thread/start", { opId: opId(), instance: instance.id, cwd: home, input: text("go") });
    const rt = d.core.thread(threadId)!;
    const storage = (d.core as unknown as { opts: { persistence: Persistence } }).opts.persistence;
    const capacity = 64 * 1024;
    Object.defineProperty(storage, "maxInputBytes", { value: capacity });
    const all = capacity - capacity / 8;
    assert.ok(storage.reserveInput(all));
    release = () => { storage.releaseInput(all); release = () => {}; };
    const prior = fake.requests("thread/resume").length;
    approval(fake, home, 81);
    await until(() => storage.inputLoad.refusals > 0, "saturated session admission to hold the durable inbound request");
    await c.request("ping");
    assert.equal(rt.requests.size, 0);
    assert.equal(fake.requests("thread/resume").length, prior);
    assert.equal(fake.replies.size, 0);

    fake.dropConnections();
    release();
    const request = await until(() => [...rt.requests.values()][0], "the admitted approval to reach the journal");
    assert.equal(request.state, "pending");
    await until(() => rt.journal?.entries().some(({ event }) => event.type === "itemUpdated" && event.item.id === "native-missed"), "native item to be restored");
    assert.equal(rt.requests.size, 1);
    assert.equal(fake.requests("thread/resume").length, prior + 1);
    assert.equal(fake.requests("turn/start").length, 1);
    assert.equal(fake.replies.size, 0);
  } finally {
    release();
    await c?.close();
    await d?.stop("test cleanup");
    await fake.close();
    fs.rmSync(home, { recursive: true, force: true });
  }
});

for (const [terminal, stopWhileWaiting] of [["turn", false], ["request", false], ["request", true]] as const) {
  test(`Codex journals a retained terminal ${terminal} observation across ${stopWhileWaiting ? "stop" : "rejoin"}`, async () => {
    const home = tmpHome("cx-terminal-");
    const fake = await FakeCodex.start(path.join(home, "cc.sock"));
    let d: Awaited<ReturnType<typeof startDaemon>> | undefined;
    let c: Awaited<ReturnType<typeof client>> | undefined;
    let releaseInput = () => {};
    const normalSync = Persistence.prototype.syncOpenFile;
    let releaseJournal!: () => void;
    const journalHeld = new Promise<void>((resolve) => { releaseJournal = resolve; });
    try {
      const store = path.join(home, "native-store");
      backend(fake, home, store);
      d = await startDaemon(home, options);
      c = await client(d);
      const { instance } = await c.request("providerInstance/add", { opId: opId(), kind: "codex", endpoint: { socket: fake.socket } });
      const { threadId } = await c.request("thread/start", { opId: opId(), instance: instance.id, cwd: home, input: text("go") });
      const rt = d.core.thread(threadId)!;
      const ownership = path.join(home, "providers", instance.id, "codex-state.json");
      const owner = () => JSON.parse(fs.readFileSync(ownership, "utf8")).ownTurns[native];
      assert.equal(owner(), turn);
      let requestId: string | undefined;
      if (terminal === "request") {
        approval(fake, home, 81);
        const request = await until(() => [...rt.requests.values()][0]);
        assert.equal(request.state, "pending");
        requestId = request.requestId;
      }

      const storage = (d.core as unknown as { opts: { persistence: Persistence } }).opts.persistence;
      const capacity = 64 * 1024;
      Object.defineProperty(storage, "maxInputBytes", { value: capacity });
      const fill = capacity - capacity / 8 - storage.inputLoad.queued;
      assert.ok(storage.reserveInput(fill));
      releaseInput = () => { storage.releaseInput(fill); releaseInput = () => {}; };
      const resumed = fake.requests("thread/resume").length;
      const refusals = storage.inputLoad.refusals;
      if (terminal === "turn") {
        backend(fake, home, store, "idle");
        fake.handlers.set("thread/turns/list", () => ({ data: [{ id: turn, status: "completed", items: [] }], nextCursor: null }));
        fake.push({ method: "turn/completed", params: { threadId: native, turn: { id: turn, status: "completed", items: [] } } });
      } else fake.push({ method: "serverRequest/resolved", params: { threadId: native, requestId: 81 } });
      await until(() => storage.inputLoad.refusals > refusals, "the terminal notification to first hit full admission");
      assert.equal(owner(), turn);
      assert.ok(storage.inputLoad.queued >= fill && storage.inputLoad.queued <= capacity);
      assert.equal(fake.requests("thread/resume").length, resumed);

      let entered = false;
      Persistence.prototype.syncOpenFile = async function(fd, kind, directory) {
        if (kind === "journal/events.jsonl" && !entered) {
          entered = true;
          await journalHeld;
        }
        return normalSync.call(this, fd, kind, directory);
      };
      const stopped = stopWhileWaiting ? d.stop("drain terminal input") : undefined;
      if (!stopWhileWaiting) fake.dropConnections();
      releaseInput();
      await until(() => entered, "the retained event to reach the journal barrier");
      assert.equal(owner(), turn);
      const ending = () => rt.journal!.entries().filter(({ event }) => terminal === "turn"
        ? event.type === "turnCompleted" && event.turnId === turn
        : event.type === "requestChanged" && event.requestId === requestId && event.state === "resolved");
      assert.equal(ending().length, 0);
      if (requestId) assert.equal(rt.requests.get(requestId)?.state, "pending");
      if (stopWhileWaiting) assert.equal(JSON.parse(fs.readFileSync(path.join(home, "state.json"), "utf8")).clean, false);
      releaseJournal();
      await until(() => ending().length === 1 && (requestId ? rt.requests.get(requestId)?.state === "resolved" : !rt.activeTurn), "the terminal event to commit");
      if (!stopWhileWaiting) await until(() => fake.requests("thread/resume").length === resumed + 1);
      if (stopped) {
        await stopped;
        assert.equal(JSON.parse(fs.readFileSync(path.join(home, "state.json"), "utf8")).clean, true);
        d = await startDaemon(home, options);
        c = await client(d);
        assert.equal(d.core.thread(threadId)?.requests.get(requestId!)?.state, "resolved");
      }
      const { threads } = await c.request("thread/lookup", { id: threadId });
      assert.equal(threads[0].turnActive, terminal === "request");
      assert.notEqual(threads[0].state, "needsAttention");
      assert.equal(owner(), terminal === "request" ? turn : undefined);
      assert.equal(fake.requests("turn/start").length, 1);
      assert.equal(fake.replies.size, 0);
    } finally {
      releaseInput();
      releaseJournal();
      Persistence.prototype.syncOpenFile = normalSync;
      await c?.close();
      await d?.stop("test cleanup");
      await fake.close();
      fs.rmSync(home, { recursive: true, force: true });
    }
  });
}

test("a Codex peer follow-on waits for the previous turn's journal ending", async () => {
  const home = tmpHome("cx-follow-on-");
  const fake = await FakeCodex.start(path.join(home, "cc.sock"));
  let d: Awaited<ReturnType<typeof startDaemon>> | undefined;
  let c: Awaited<ReturnType<typeof client>> | undefined;
  let delivery: Promise<string | null> | undefined;
  const normalSync = Persistence.prototype.syncOpenFile;
  let release!: () => void;
  const held = new Promise<void>((resolve) => { release = resolve; });
  try {
    backend(fake, home, path.join(home, "native-store"));
    fake.handlers.set("initialize", () => ({ userAgent: "codex/0.172.0", codexHome: path.join(home, "native-store"), platformFamily: "unix", platformOs: "linux" }));
    d = await startDaemon(home, options);
    c = await client(d);
    const { instance } = await c.request("providerInstance/add", { opId: opId(), kind: "codex", endpoint: { socket: fake.socket } });
    const { threadId } = await c.request("thread/start", { opId: opId(), instance: instance.id, cwd: home, input: text("first") });
    const rt = d.core.thread(threadId)!;
    const following = "follow-on-turn";
    fake.handlers.set("turn/start", () => {
      fake.push({ method: "turn/completed", params: { threadId: native, turn: { id: turn, status: "completed", items: [] } } });
      fake.push({ method: "turn/started", params: { threadId: native, turn: { id: following, status: "inProgress" } } });
      return { turn: { id: following, status: "inProgress" } };
    });
    let entered = false;
    Persistence.prototype.syncOpenFile = async function(fd, kind, directory) {
      if (kind === "journal/events.jsonl" && !entered) {
        entered = true;
        await held;
      }
      return normalSync.call(this, fd, kind, directory);
    };
    let handedOn = false;
    delivery = d.core.deliverPeer(rt, { input: text("peer body"), mesh: [
      { id: "m_follow", kind: "message", from: "other-target/peer", fromLabel: "Peer", text: "peer body" },
    ] }, () => true, () => { handedOn = true; });
    void delivery.catch(() => {});
    await Promise.race([until(() => entered, "the previous turn's terminal journal write"), delivery.then(() => {
      throw new Error("the peer handoff settled before the journal barrier");
    })]);
    assert.equal(handedOn, false);
    assert.equal(rt.activeTurn, turn);
    await c.request("ping");
    release();
    assert.equal(await delivery, following);
    await until(() => rt.activeTurn === following && rt.journal?.entries().some(({ event }) => event.type === "turnStarted" && event.turnId === following));
    const boundary = rt.journal!.entries().filter(({ event }) => event.type === "turnCompleted" || (event.type === "turnStarted" && event.turnId === following));
    assert.deepEqual(boundary.map(({ event }) => "turnId" in event && [event.type, event.turnId]), [["turnCompleted", turn], ["turnStarted", following]]);
    assert.equal(fake.requests("turn/start").length, 2);
  } finally {
    release();
    await delivery?.catch(() => {});
    Persistence.prototype.syncOpenFile = normalSync;
    await c?.close();
    await d?.stop("test cleanup");
    await fake.close();
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("held Codex observations and lost native history recover the same final journal state", async () => {
  const boundaries = ["turn start", "item start", "delta", "request raised", "request resolved", "item completion", "turn ending", "history read", "history unavailable", "history pagination", "stop before history", "cold history unavailable"] as const;
  type Boundary = typeof boundaries[number];
  async function run(pressure?: Boundary) {
    const home = tmpHome("cx-boundary-");
    const fake = await FakeCodex.start(path.join(home, "cc.sock"));
    let d: Awaited<ReturnType<typeof startDaemon>> | undefined;
    let c: Awaited<ReturnType<typeof client>> | undefined;
    let release = () => {};
    try {
      backend(fake, home, path.join(home, "native-store"));
      let active = true;
      let questionOpen = false;
      let itemPresent = false;
      let body = "";
      const thread = () => ({ id: native, status: { type: active ? "active" : "idle" }, cwd: home });
      const item = () => ({ id: "generated-item", type: "agentMessage", text: body });
      fake.handlers.set("thread/read", () => ({ thread: thread() }));
      fake.handlers.set("thread/resume", () => {
        if (questionOpen) setImmediate(() => approval(fake, home, 81));
        return { thread: thread() };
      });
      d = await startDaemon(home, options);
      c = await client(d);
      const { instance } = await c.request("providerInstance/add", { opId: opId(), kind: "codex", endpoint: { socket: fake.socket } });
      const storage = (d.core as unknown as { opts: { persistence: Persistence } }).opts.persistence;
      const capacity = 64 * 1024;
      Object.defineProperty(storage, "maxInputBytes", { value: capacity });
      const fill = () => {
        const room = capacity - capacity / 8 - storage.inputLoad.queued;
        assert.ok(storage.reserveInput(room));
        release = () => { storage.releaseInput(room); release = () => {}; };
      };
      let holdNativeRead = pressure === "history read";
      let unavailable = pressure === "history unavailable";
      let unavailableReads = 0;
      const cursors: (string | null)[] = [];
      const coldAttribution = pressure === "cold history unavailable";
      fake.handlers.set("thread/turns/list", (params) => {
        const cursor = (params as { cursor?: string }).cursor ?? null;
        cursors.push(cursor);
        if (holdNativeRead) {
          holdNativeRead = false;
          fill();
        }
        if (unavailable) {
          unavailable = false;
          unavailableReads++;
          return { data: [], nextCursor: null };
        }
        if (pressure === "history pagination" && !active && cursor === null) {
          return { data: [{ id: "other-turn", status: "completed", items: [] }], nextCursor: "later-page" };
        }
        const items: unknown[] = itemPresent ? [item()] : [];
        if (coldAttribution && !active) {
          const start = fake.requests("turn/start")[0]!;
          const prompt = (id: string, clientId: unknown, body: string) => ({ id, type: "userMessage", clientId, content: [{ type: "text", text: body }] });
          items.unshift(prompt("native-own-echo", start.params.clientUserMessageId, "go"),
            prompt("native-external-input", "independent-client", "external follow-up"));
        }
        return { data: [{ id: turn, status: active ? "inProgress" : "completed", items }], nextCursor: null };
      });
      const refusalsBeforeStart = storage.inputLoad.refusals;
      const resumesBeforeStart = fake.requests("thread/resume").length;
      if (pressure === "turn start") fill();
      const started = c.request("thread/start", { opId: opId(), instance: instance.id, cwd: home, input: text("go") });
      void started.catch(() => {});
      if (pressure === "turn start") {
        await until(() => storage.inputLoad.refusals > refusalsBeforeStart, "the turn start to reach the capacity gate");
        release();
      }
      const { threadId } = await started;
      let rt = d.core.thread(threadId)!;
      let journal = rt.journal!;

      const notify = (method: string, params: Record<string, unknown>) => fake.push({ method, params: { threadId: native, turnId: turn, ...params } });
      const cold = pressure === "stop before history" || pressure === "cold history unavailable";
      const recoverEnding = cold || pressure === "history read" || pressure === "history unavailable" || pressure === "history pagination";
      const emit = async (boundary: Boundary, action: () => void) => {
        const refused = pressure === boundary;
        const refusals = storage.inputLoad.refusals;
        if (refused) fill();
        action();
        if (!refused) return;
        await until(() => storage.inputLoad.refusals > refusals, `${boundary} to reach the capacity gate`);
        release();
      };
      const observed = () => {
        const value = journal.itemStateAt(item().id, journal.headSeq);
        return value?.kind === "agentMessage" ? value : undefined;
      };
      await emit("item start", () => {
        itemPresent = true;
        notify("item/started", { item: item() });
      });
      await until(observed, "the item to appear");
      await emit("delta", () => {
        body = "final item body";
        notify("item/agentMessage/delta", { itemId: item().id, delta: body });
      });
      await until(() => observed()?.text === body, "the current item body");
      await emit("request raised", () => {
        questionOpen = true;
        approval(fake, home, 81);
      });
      const request = await until(() => [...rt.requests.values()][0]);
      await emit("request resolved", () => {
        questionOpen = false;
        notify("serverRequest/resolved", { requestId: 81 });
      });
      await until(() => request.state === "resolved", "the confirmed request");
      if (!recoverEnding) {
        const beforeCompletion = journal.headSeq;
        await emit("item completion", () => notify("item/completed", { item: item() }));
        await until(() => journal.headSeq > beforeCompletion, "the accepted item completion or recovered update");
      }
      active = false;
      if (!recoverEnding) {
        await emit("turn ending", () => notify("turn/completed", { turn: { id: turn, status: "completed", items: [] } }));
      } else if (!cold) {
        const refusals = storage.inputLoad.refusals;
        fake.dropConnections();
        if (pressure === "history read") {
          await until(() => storage.inputLoad.refusals > refusals, "the recovered item to reach the capacity gate");
          release();
        }
      }
      if (cold) {
        await c.close();
        await d.stop("unrecovered native history");
        assert.equal(JSON.parse(fs.readFileSync(path.join(home, "state.json"), "utf8")).clean, true);
        release();
        unavailable = pressure === "cold history unavailable";
        d = await startDaemon(home, options);
        c = await client(d);
        rt = d.core.thread(threadId)!;
        journal = rt.journal!;
      }
      await until(() => !rt.activeTurn, "the finished turn");
      if (pressure === "history unavailable") assert.equal(fake.requests("thread/resume").length - resumesBeforeStart, 1);
      if (pressure === "history pagination") assert.ok(cursors.includes("later-page"));
      if (coldAttribution) {
        assert.equal(unavailableReads, 1);
        assert.equal(journal.itemStateAt("native-own-echo", journal.headSeq), null);
        const external = journal.entries().filter(({ event }) => event.type === "itemCompleted" && event.item.id === "native-external-input");
        assert.equal(external.length, 1);
      }
      assert.equal(fake.requests("turn/start").length, 1);
      assert.equal(fake.replies.size, 0);
      const opening = journal.entries().filter(({ event }) => event.type === "turnStarted" && event.turnId === turn);
      assert.equal(opening.length, 1);
      const end = journal.entries().find(({ event }) => event.type === "turnCompleted" && event.turnId === turn);
      assert.ok(end);
      const finished = journal.entries().filter(({ event }) => event.type === "itemCompleted" && event.item.id === item().id);
      assert.equal(finished.length, 1);
      assert.ok(finished[0]!.seq < end.seq);
      const final = journal.itemStateAt(item().id, end.seq);
      assert.ok(final?.kind === "agentMessage");
      return {
        item: { id: final.id, status: final.status, text: final.text },
        resolution: journal.entries().filter(({ event }) => event.type === "requestChanged" && event.requestId === request.requestId)
          .map(({ event }) => event.type === "requestChanged" ? event.state : null),
        origin: opening[0]?.event.type === "turnStarted" ? opening[0].event.origin : undefined,
        turn: end.event.type === "turnCompleted" ? end.event.status : undefined,
      };
    } finally {
      release();
      await c?.close();
      await d?.stop("test cleanup");
      await fake.close();
      fs.rmSync(home, { recursive: true, force: true });
    }
  }

  const unpressured = await run();
  assert.deepEqual(unpressured, { item: { id: "generated-item", status: "completed", text: "final item body" }, resolution: ["resolved"], origin: "user", turn: "completed" });
  for (const boundary of boundaries) assert.deepEqual(await run(boundary), unpressured, boundary);
});

test("idle background commands are recovered from the same app-server across handover", async () => {
  const home = tmpHome("cx-command-handover-");
  const fake = await FakeCodex.start(path.join(home, "codex.sock"));
  let d: Awaited<ReturnType<typeof startDaemon>> | undefined;
  let c: Awaited<ReturnType<typeof client>> | undefined;
  const live = { itemId: "live", processId: "101", command: "npm run dev" };
  const ends = { itemId: "ends", processId: "102", command: "sleep 10" };
  let inventory = [live, ends];
  let discover = true;
  let unavailable = false;
  try {
    backend(fake, home, path.join(home, "store"), "idle");
    fake.handlers.set("thread/loaded/list", () => ({ data: discover ? [native] : [], nextCursor: null }));
    fake.handlers.set("thread/backgroundTerminals/list", p => {
      assert.equal(p.threadId, native);
      return unavailable ? rpcError(-32603, "temporarily unavailable") : { data: inventory, nextCursor: null };
    });
    d = await startDaemon(home, options);
    c = await client(d);
    const { instance } = await c.request("providerInstance/add", { opId: opId(), kind: "codex", endpoint: { socket: fake.socket } });
    const { threadId } = await c.request("thread/start", { opId: opId(), instance: instance.id, cwd: home, input: text("go") });
    fake.push({ method: "turn/completed", params: { threadId: native, turn: { id: turn, status: "completed" } } });
    const summary = () => d!.core.summaryOf(d!.core.thread(threadId)!);
    await until(() => summary().runningCommands?.length === 2 && !summary().turnActive);
    const id = summary().runningCommands!.find(cmd => cmd.command === live.command)!.id;
    await c.close(); c = undefined;
    await d.stop("handover now"); d = undefined;

    // The old app-server survives, but loaded discovery cannot be relied on
    // to report every previously observed owner to its new client.
    discover = false;
    inventory = [live];
    unavailable = true;
    d = await startDaemon(home, options);
    assert.equal(summary().runningCommands?.length, 2, "failed reads do not erase observations");
    unavailable = false;
    await until(() => summary().runningCommands?.length === 1 && summary().runningCommands![0]!.canStop);
    assert.equal(summary().runningCommands![0]!.id, id);
    assert.equal(summary().state, "idle");
    assert.equal(summary().turnActive, false);
    c = await client(d);
    const lookup = await c.request("thread/lookup", { id: threadId });
    assert.deepEqual(lookup.threads[0].runningCommands, summary().runningCommands);
    assert.ok(d.core.thread(threadId)!.journal!.entries().some(({ event }) => event.type === "itemCompleted"
      && event.item.kind === "notice" && event.item.text.includes(ends.command) && event.item.text.includes("no longer running")));
    // A provider that was unavailable at startup must still reconcile the remembered
    // idle owner when its matching store becomes ready; loaded discovery is still empty.
    const store = d.core.thread(threadId)!.record.storeKey!;
    await c.close(); c = undefined;
    await d.stop("second handover"); d = undefined;
    fake.handlers.set("initialize", () => rpcError(-32603, "temporarily unavailable"));
    d = await startDaemon(home, options);
    assert.equal(summary().runningCommands?.[0]?.canStop, false);
    backend(fake, home, path.join(home, "store"), "idle");
    c = await client(d);
    await c.request("provider/refresh", { instance: instance.id });
    await until(() => summary().runningCommands?.[0]?.canStop === true);
    assert.equal(summary().runningCommands?.[0]?.id, id);

    // A same-store provider replacement must not forget the remembered owner.
    await c.request("providerInstance/update", { opId: opId(), id: instance.id, name: "new adapter" });
    await until(() => summary().runningCommands?.[0]?.canStop === true);
    assert.equal(summary().runningCommands?.[0]?.id, id);
    await c.close(); c = undefined;
    await d.stop("third handover"); d = undefined;

    // Crash boundary: an empty inventory was admitted durably but not yet
    // applied to the runtime. Replay must still journal the ending exactly once.
    inventory = [];
    const log = await IngressLog.open<ProviderEvent>(home, () => {});
    const source = { instance: instance.id, store, generation: "recovery-fixture" };
    const at = new Date().toISOString();
    await log.beginCoverage(source, at);
    await log.append({ source: { ...source, ordinal: 1 }, observedAt: at,
      fact: { type: "runningCommands", thread: native, commands: [] } });
    await log.endCoverage(source, false);
    assert.equal(await log.close(), true);
    d = await startDaemon(home, options);
    assert.equal(summary().runningCommands, undefined);
    const notices = () => d!.core.thread(threadId)!.journal!.entries().filter(({ event }) => event.type === "itemCompleted"
      && event.item.kind === "notice" && event.item.id === `notice:command-ended:${id}`);
    assert.equal(notices().length, 1);
    await d.stop("verify replay is idempotent"); d = undefined;
    d = await startDaemon(home, options);
    assert.equal(notices().length, 1);
    assert.equal(summary().runningCommands, undefined);
    assert.equal(fake.requests("turn/start").length, 1);
    assert.equal(fake.requests("thread/backgroundTerminals/terminate").length, 0);
  } finally {
    await c?.close();
    await d?.stop("test cleanup");
    await fake.close();
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("an upgrade recovers an idle background owner from the old launch journal", async () => {
  const home = tmpHome("cx-command-legacy-");
  const fake = await FakeCodex.start(path.join(home, "codex.sock"));
  let d: Awaited<ReturnType<typeof startDaemon>> | undefined;
  let c: Awaited<ReturnType<typeof client>> | undefined;
  const terminal = { itemId: "legacy-command", processId: "987", command: "sleep 100" };
  let discover = true;
  try {
    backend(fake, home, path.join(home, "store"), "idle");
    fake.handlers.set("thread/loaded/list", () => ({ data: discover ? [native] : [], nextCursor: null }));
    fake.handlers.set("thread/backgroundTerminals/list", () => ({ data: [terminal], nextCursor: null }));
    d = await startDaemon(home, options);
    c = await client(d);
    const { instance } = await c.request("providerInstance/add", { opId: opId(), kind: "codex", endpoint: { socket: fake.socket } });
    const { threadId } = await c.request("thread/start", { opId: opId(), instance: instance.id, cwd: home, input: text("go") });
    fake.push({ method: "item/started", params: { threadId: native, turnId: turn,
      item: { id: terminal.itemId, type: "commandExecution", command: terminal.command } } });
    fake.push({ method: "turn/completed", params: { threadId: native, turn: { id: turn, status: "completed" } } });
    const rt = d.core.thread(threadId)!;
    await until(() => !rt.activeTurn && rt.runningCommands.length === 1 && rt.journal!.entries().some(({ event }) =>
      event.type === "itemCompleted" && event.item.kind === "notice" && event.item.id.startsWith("notice:command:")));
    const runtime = path.join(rt.dir, "runtime.json");
    await c.close(); c = undefined;
    await d.stop("legacy handover"); d = undefined;
    // Prior versions did not save these fields, only a durable launch notice.
    const saved = JSON.parse(fs.readFileSync(runtime, "utf8"));
    delete saved.runningCommands;
    delete saved.commandInventoryPosition;
    delete saved.commandController;
    fs.writeFileSync(runtime, JSON.stringify(saved));
    discover = false;
    d = await startDaemon(home, options);
    c = await client(d);
    const lookup = await c.request("thread/lookup", { id: threadId });
    assert.equal(lookup.threads[0].state, "idle");
    assert.equal(lookup.threads[0].runningCommands[0].command, terminal.command);
    assert.equal(lookup.threads[0].runningCommands[0].canStop, true);
    assert.equal(fake.requests("turn/start").length, 1);
  } finally {
    await c?.close();
    await d?.stop("test cleanup");
    await fake.close();
    fs.rmSync(home, { recursive: true, force: true });
  }
});
