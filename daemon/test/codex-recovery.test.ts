import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { codexProviderFactory, type CodexProvider } from "../src/providers/codex/index.js";
import type { Persistence } from "../src/util/persist.js";
import { FakeCodex } from "./fixtures/codex/fake-codex.js";
import { client, opId, readAll, startDaemon, text, tmpHome, until } from "./helpers.js";

const native = "same-native-thread";
const turn = "active-turn";
const options = {
  factories: [codexProviderFactory],
  env: { YAAC_FAKE_PROVIDER: "0", YAAC_CODEX_PROVIDER: "0", YAAC_CLAUDE_PROVIDER: "0" },
};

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

test("Codex reissues a refused approval after bounded input detaches and rejoins the native turn", async () => {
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
    await until(() => storage.inputLoad.refusals > 0, "saturated admission to refuse the inbound request");
    await c.request("ping");
    assert.equal(rt.requests.size, 0);
    assert.equal(fake.requests("thread/resume").length, prior);
    assert.equal(fake.replies.size, 0);

    release();
    const request = await until(() => [...rt.requests.values()][0], "Codex to reissue the unadmitted approval");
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
