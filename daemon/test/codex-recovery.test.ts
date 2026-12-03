import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { codexProviderFactory, type CodexProvider } from "../src/providers/codex/index.js";
import { Persistence } from "../src/util/persist.js";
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

for (const [terminal, stopWhileWaiting] of [["turn", false], ["request", false], ["request", true]] as const) {
  test(`Codex journals a refused terminal ${terminal} observation across ${stopWhileWaiting ? "stop" : "rejoin"}`, async () => {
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
      assert.ok(storage.inputLoad.queued > fill && storage.inputLoad.queued <= capacity);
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
      releaseInput();
      await until(() => entered, "the retained event to reach the journal barrier");
      if (!stopWhileWaiting) assert.equal(fake.requests("thread/resume").length, resumed + 1);
      assert.equal(owner(), turn);
      const ending = () => rt.journal!.entries().filter(({ event }) => terminal === "turn"
        ? event.type === "turnCompleted" && event.turnId === turn
        : event.type === "requestChanged" && event.requestId === requestId && event.state === "resolved");
      assert.equal(ending().length, 0);
      if (requestId) assert.equal(rt.requests.get(requestId)?.state, "pending");
      if (stopWhileWaiting) assert.equal(JSON.parse(fs.readFileSync(path.join(home, "state.json"), "utf8")).clean, false);
      releaseJournal();
      await until(() => ending().length === 1 && (requestId ? rt.requests.get(requestId)?.state === "resolved" : !rt.activeTurn), "the terminal event to commit");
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

test("refusing each Codex event boundary recovers the same final journal state", async () => {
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
      if (pressure === "turn start") await until(() => fake.requests("thread/resume").length > resumesBeforeStart, "the native turn to rejoin after launch");
      let rt = d.core.thread(threadId)!;
      let journal = rt.journal!;

      const notify = (method: string, params: Record<string, unknown>) => fake.push({ method, params: { threadId: native, turnId: turn, ...params } });
      const cold = pressure === "stop before history" || pressure === "cold history unavailable";
      const recoverEnding = cold || pressure === "history read" || pressure === "history unavailable" || pressure === "history pagination";
      const emit = async (boundary: Boundary, action: () => void) => {
        const refused = pressure === boundary || (recoverEnding && boundary === "turn ending");
        const refusals = storage.inputLoad.refusals;
        if (refused) fill();
        action();
        if (!refused) return;
        await until(() => storage.inputLoad.refusals > refusals, `${boundary} to reach the capacity gate`);
        if (cold) return;
        release();
        if (pressure === "history read") {
          await until(() => storage.inputLoad.refusals > refusals + 1, "the first recovered item to reach the capacity gate");
          release();
        }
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
      await emit("turn ending", () => {
        active = false;
        notify("turn/completed", { turn: { id: turn, status: "completed", items: [] } });
      });
      if (cold) {
        await c.close();
        await d.stop("unrecovered native history");
        assert.equal(JSON.parse(fs.readFileSync(path.join(home, "state.json"), "utf8")).clean, false);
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
