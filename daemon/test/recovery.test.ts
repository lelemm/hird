import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import fs from "node:fs";
import { syncBuiltinESMExports } from "node:module";
import path from "node:path";
import { test } from "node:test";
import { promisify } from "node:util";
import type { ThreadSummary, ThreadSyncResult } from "../src/protocol/generated/types.js";
import { MeshStore, type MessageRecord } from "../src/mesh/store.js";
import { meshTransactionsDir } from "../src/mesh/transactions.js";
import { ChildrenFile, inspectIdentity, systemProcesses, systemStartTime } from "../src/providers/claude/children.js";
import { ClaudeProvider } from "../src/providers/claude/index.js";
import { CodexProvider } from "../src/providers/codex/index.js";
import { readLoadReport } from "../src/session/daemon.js";
import { Core } from "../src/session/core.js";
import { Journal } from "../src/session/journal.js";
import { listenExclusive, SealBusy, socketPathFor, WriterBusy } from "../src/session/server.js";
import { threadDirName } from "../src/session/thread.js";
import { ThreadIndex } from "../src/session/thread-index.js";
import { UploadStore } from "../src/session/uploads.js";
import { fsio, sha256Hex, writeAtomic } from "../src/util/fsx.js";
import { Persistence } from "../src/util/persist.js";
import { recoveryBytes } from "../src/util/recovery.js";
import { client, fakeOf, FAKE, opId, readAll, startDaemon, startThread, text, tmpHome, until, waitTurnDone } from "./helpers.js";

function gate(): { promise: Promise<void>; resolve: () => void } {
  let resolve!: () => void;
  const promise = new Promise<void>((done) => { resolve = done; });
  return { promise, resolve };
}

test("a checkpointed question with missing native metadata remains readable after an offline restart", { skip: process.platform === "win32" }, async (t) => {
  const home = tmpHome("hird-index-question-");
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const env = { HIRD_FAKE_PROVIDER: "0", HIRD_CODEX_PROVIDER: "0", HIRD_CLAUDE_PROVIDER: "0" };
  const child = `
    import fs from "node:fs";
    import path from "node:path";
    import { codexProviderFactory } from ${JSON.stringify(new URL("../src/providers/codex/index.js", import.meta.url).href)};
    import { FakeCodex, fixture, rpcError } from ${JSON.stringify(new URL("./fixtures/codex/fake-codex.js", import.meta.url).href)};
    import { client, opId, readAll, startDaemon, until } from ${JSON.stringify(new URL("./helpers.js", import.meta.url).href)};
    const home = process.argv[1];
    const fake = await FakeCodex.start(path.join(home, "codex.sock"), {
      userAgent: "test", codexHome: path.join(home, "codex-fixture"), platformFamily: "unix", platformOs: "linux"
    });
    fake.handlers.set("account/read", () => ({ account: { type: "apiKey" }, requiresOpenaiAuth: true }));
    fake.handlers.set("model/list", () => ({ data: [], nextCursor: null }));
    fake.handlers.set("thread/list", () => ({ data: [], nextCursor: null }));
    fake.handlers.set("thread/read", () => rpcError(-32600, "rollout not yet materialized"));
    const daemon = await startDaemon(home, { env: ${JSON.stringify(env)}, factories: [codexProviderFactory] });
    const c = await client(daemon);
    await c.request("providerInstance/add", { opId: opId(), kind: "codex", endpoint: { socket: fake.socket } });
    const { request } = fixture("user-input.json");
    fake.push(request);
    const { id } = await until(async () => (await c.request("thread/sync", {})).changed.find(row =>
      row.nativeId === request.params.threadId && row.state === "needsAttention"), "the pending question");
    const pending = (await readAll(c, id)).flatMap(page => page.items).find(item => item.kind === "request");
    if (!pending || pending.state !== "pending") throw new Error("the pending request is not readable");
    const storage = daemon.core.providerIngress.storage;
    await until(() => storage.progress.applied > 0 && storage.progress.applied === storage.progress.committed, "the ingress checkpoint");
    const { token } = await c.request("thread/sync", {});
    fs.writeFileSync(path.join(home, "index-question.json"), JSON.stringify({ id, token, requestId: pending.requestId }));
    process.kill(process.pid, "SIGKILL");`;
  await assert.rejects(promisify(execFile)(process.execPath, ["--input-type=module", "-e", child, home], { timeout: 15_000 }), { signal: "SIGKILL" });
  const { id, token, requestId } = JSON.parse(fs.readFileSync(path.join(home, "index-question.json"), "utf8"));
  const daemon = await startDaemon(home, { env, factories: [] });
  const host = await client(daemon);
  try {
    const listing = await host.request<ThreadSyncResult>("thread/sync", { token });
    const row = listing.changed?.find(summary => summary.id === id);
    assert.equal(listing.full, true);
    assert.equal(row?.state, "needsAttention");
    assert.ok(row.unavailable);
    assert.equal(daemon.core.thread(id)?.record.metadataPending, true);
    const pending = (await readAll(host, id)).flatMap(page => page.items).find(item => item.kind === "request" && item.requestId === requestId);
    assert.ok(pending?.kind === "request" && pending.state === "pending");
  } finally {
    await host.close();
    await daemon.stop("test");
  }
});

test("metadata-only sealed journals preserve a verified index generation", async (t) => {
  const home = tmpHome("hird-empty-sealed-journal-");
  let daemon = await startDaemon(home);
  let host = await client(daemon);
  t.after(async () => {
    await host.close();
    await daemon.stop("test");
    fs.rmSync(home, { recursive: true, force: true });
  });
  const { threadId } = await startThread(host, "/fake say ready");
  await until(() => daemon.core.thread(threadId)?.lastStatus === "completed");
  const { token, changed } = await host.request<ThreadSyncResult>("thread/sync", {});
  const empty = changed?.find(row => row.id !== threadId);
  assert.ok(empty, "fake discovery seeded a conversation without a replay inode");
  await host.close();
  await daemon.stop("publish the sealed index and journal");
  const journal = path.join(home, "threads", threadDirName(empty.id), "journal");
  assert.deepEqual(JSON.parse(fs.readFileSync(path.join(journal, "meta.json"), "utf8")).sealedInodes, { primary: null, fallback: null });
  daemon = await startDaemon(home, { env: { HIRD_FAKE_PROVIDER: "0", HIRD_CODEX_PROVIDER: "0", HIRD_CLAUDE_PROVIDER: "0" } });
  host = await client(daemon);
  const sync = await host.request<ThreadSyncResult>("thread/sync", { token });
  assert.equal(sync.full, false);
  assert.equal(sync.token.split(":")[0], token.split(":")[0]);
  assert.equal(fs.existsSync(path.join(journal, "events.jsonl")), false);
});

test("a crash before the index checkpoint rebuilds current rows with the providers offline", { skip: process.platform !== "linux" }, async (t) => {
  const home = tmpHome("hird-index-crash-");
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const seeded = await startDaemon(home);
  const host = await client(seeded);
  let kept: string;
  let removed: string;
  let oldToken: string;
  try {
    kept = (await startThread(host, "/fake say initial title")).threadId;
    removed = (await startThread(host, "/fake say will be removed")).threadId;
    await until(() => [kept, removed].every(id => seeded.core.thread(id)?.lastStatus === "completed"));
    const listed = await host.request<ThreadSyncResult>("thread/sync", {});
    assert.ok(listed.changed?.some(row => row.id === removed));
    oldToken = listed.token;
  } finally {
    await host.close();
    await seeded.stop("seed the stale cache");
  }
  const child = `
    import fs from "node:fs";
    import { join } from "node:path";
    import { Persistence } from ${JSON.stringify(new URL("../src/util/persist.js", import.meta.url).href)};
    import { client, opId, startDaemon, startThread, until } from ${JSON.stringify(new URL("./helpers.js", import.meta.url).href)};
    const [home, kept, removed] = process.argv.slice(1);
    const daemon = await startDaemon(home);
    const c = await client(daemon);
    const replace = Persistence.prototype.replaceStream;
    Persistence.prototype.replaceStream = function(file, kind, parts, durable) {
      if (kind === "index.json" && durable === false) return new Promise(() => {});
      return replace.call(this, file, kind, parts, durable);
    };
    const { project } = await c.request("project/create", { opId: opId(), folder: home, name: "Fixture" });
    await c.request("thread/rename", { opId: opId(), threadId: kept, title: "Current title" });
    await c.request("thread/move", { opId: opId(), threadId: kept, project: project.id });
    await c.request("thread/update", { opId: opId(), threadId: kept, held: true });
    await c.request("thread/delete", { opId: opId(), threadId: removed, alsoInHarness: false });
    const question = (await startThread(c, "/fake ask Keep this question? | Yes | No")).threadId;
    await until(() => daemon.core.thread(question).pendingRequestCount() === 1);
    const current = await c.request("thread/sync", {});
    fs.writeFileSync(join(home, "index-crash.json"), JSON.stringify({ question, project: project.id, token: current.token }));
    process.kill(process.pid, "SIGKILL");
  `;
  await assert.rejects(promisify(execFile)(process.execPath, ["--input-type=module", "-e", child, home, kept, removed], { timeout: 15_000 }), { signal: "SIGKILL" });
  const { question, project, token } = JSON.parse(fs.readFileSync(path.join(home, "index-crash.json"), "utf8"));
  const offline = await startDaemon(home, { env: { HIRD_FAKE_PROVIDER: "0", HIRD_CODEX_PROVIDER: "0", HIRD_CLAUDE_PROVIDER: "0" } });
  const observer = await client(offline);
  try {
    for (const cursor of [oldToken, token]) {
      const sync = await observer.request<ThreadSyncResult>("thread/sync", { token: cursor });
      assert.equal(sync.full, true);
      const preserved = sync.changed?.find(row => row.id === kept);
      assert.equal(preserved?.title, "Current title");
      assert.equal(preserved?.hold?.label, "the user");
      assert.equal(preserved?.placement?.project, project);
      assert.equal(sync.changed?.find(row => row.id === question)?.state, "needsAttention");
      assert.ok(!sync.changed?.some(row => row.id === removed));
    }
  } finally {
    await observer.close();
    await offline.stop("test");
  }
});

test("the final index waits for an older cache write and verifies its own inode", async (t) => {
  const home = tmpHome("hird-index-seal-");
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const owner = new Persistence(() => {});
  const index = new ThreadIndex(home, owner);
  const hold = gate();
  const parked = gate();
  const replaced = owner.replaceStream.bind(owner);
  const write = t.mock.method(owner, "replaceStream", async (...args: Parameters<typeof replaced>) => {
    if (args[3] === false) { parked.resolve(); await hold.promise; }
    await replaced(...args);
  });
  const at = new Date().toISOString();
  const row: ThreadSummary = { id: "fixture", instance: "pi_fake", nativeId: "native", title: "First", cwd: home,
    originKind: "hird", control: "free", state: "idle", turnActive: false, permissionMode: null, preview: "",
    createdAt: at, updatedAt: at, archived: false, agents: "ask" };
  try {
    index.upsert(row, {});
    const old = index.publish();
    await parked.promise;
    index.upsert({ ...row, title: "Final" }, {});
    const sealing = index.close(true);
    hold.resolve();
    await old;
    const seal = await sealing;
    assert.ok(seal);
    const file = path.join(home, "index.json");
    assert.equal(seal.digest, sha256Hex(fs.readFileSync(file)));
    const reopened = new ThreadIndex(home, owner);
    await reopened.restore(seal);
    assert.equal(reopened.token, index.token);
    assert.equal(reopened.get(row.id)?.summary.title, "Final");
    fs.copyFileSync(file, `${file}.copy`);
    fs.renameSync(`${file}.copy`, file);
    const copied = new ThreadIndex(home, owner);
    await copied.restore(seal);
    assert.notEqual(copied.token.split(":")[0], index.token.split(":")[0]);
    assert.equal(copied.sync(index.token, undefined, summary => summary).full, true);
  } finally {
    hold.resolve();
    write.mock.restore();
    await index.close(false);
    await owner.close();
  }
});

test("a turn awaiting its journal barrier is absent from the roster and subscription state", async (t) => {
  const home = tmpHome();
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const d = await startDaemon(home);
  const c = await client(d);
  const entered = gate();
  const release = gate();
  try {
    const { threadId } = await startThread(c, "/fake say ready");
    const rt = d.core.thread(threadId)!;
    await until(() => !rt.activeTurn);
    const journal = rt.journal!;
    const position = journal.headSeq;
    // Finishing the seed turn can still sync and replace events.jsonl after
    // activeTurn clears. Hold only the next turnStarted at its publication barrier.
    const append = journal.appendDurable.bind(journal);
    t.mock.method(journal, "appendDurable", (...args: Parameters<typeof append>) => {
      const [event, meta, prerequisite, beforePublish, admission] = args;
      if (event.type !== "turnStarted") return append(...args);
      return append(event, meta, prerequisite, async () => {
        entered.resolve();
        await release.promise;
        await beforePublish?.();
      }, admission);
    });
    const start = c.request("turn/start", { opId: opId(), threadId, input: text("/fake stall") });
    const first = await Promise.race([entered.promise.then(() => "barrier"), start.then(() => "response")]);
    assert.equal(first, "barrier", "turn/start returned before the journal barrier");
    assert.ok(rt.activeTurn, "the provider already accepted the turn");
    assert.equal(d.core.summaryOf(rt).turnActive, false);
    assert.equal(d.core.summaryOf(rt).state, "idle");
    const subscribed = await c.request("thread/subscribe", { threadId, epoch: journal.epoch, afterSeq: position });
    assert.equal(subscribed.activeTurn, undefined);
    assert.equal(subscribed.headSeq, position);
    release.resolve();
    await start;
    assert.equal(d.core.summaryOf(rt).turnActive, true);
  } finally {
    release.resolve();
    await c.close();
    await d.stop("test cleanup");
  }
});

test("tool output references wait for the spool and survive trimming and recovery", async (t) => {
  const home = tmpHome();
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  let d = await startDaemon(home);
  let c = await client(d);
  const entered = gate();
  const release = gate();
  const oldSync = Persistence.prototype.syncOpenFile;
  try {
    const { threadId, turnId } = await startThread(c, "/fake say seed");
    const rt = d.core.thread(threadId)!;
    await until(() => !rt.activeTurn);
    const journal = rt.journal!;
    await c.request("thread/subscribe", { threadId, epoch: journal.epoch, afterSeq: journal.headSeq });
    const tool = { id: "spooled-tool", kind: "toolCall", tool: "command", title: "demo", turnId, status: "inProgress" } as const;
    const text = "x".repeat(32768) + "Ω-end";
    Persistence.prototype.syncOpenFile = async function(fd, kind, dir) {
      if (kind === "tool output spool") {
        entered.resolve();
        await release.promise;
      }
      return oldSync.call(this, fd, kind, dir);
    };
    const events = fakeOf(d).events;
    events.emit({ type: "itemStarted", thread: rt.record.native, item: tool });
    events.emit({ type: "itemDelta", thread: rt.record.native, itemId: tool.id, field: "output", delta: text });
    events.emit({ type: "itemCompleted", thread: rt.record.native, item: { ...tool, status: "completed" } });
    await entered.promise;
    await c.request("ping");
    assert.equal(journal.outputReference(tool.id), undefined);
    assert.equal(c.events(threadId).some(({ event }) => event.type === "itemCompleted" && event.item.id === tool.id), false);
    release.resolve();
    await c.waitEvent(({ event }) => event.type === "itemCompleted" && event.item.id === tool.id, "published tool output");
    assert.equal(journal.outputReference(tool.id)?.bytes, Buffer.byteLength(text));
    const read = () => c.request("item/read", { threadId, itemId: tool.id, offset: 32768, maxBytes: 100 });
    assert.equal((await read()).data, "Ω-end");
    await journal.drain();
    journal.trimThrough(journal.headSeq);
    assert.equal(journal.entries().length, 0);
    assert.equal((await read()).data, "Ω-end");
    await c.close();
    await d.stop("seal trimmed output references");
    d = await startDaemon(home);
    c = await client(d);
    assert.equal((await read()).data, "Ω-end");
  } finally {
    release.resolve();
    Persistence.prototype.syncOpenFile = oldSync;
    await c.close();
    await d.stop("test cleanup");
  }
});

for (const dirty of [false, true]) {
  test(`a tool stream resumes from the committed length after a ${dirty ? "dirty" : "clean"} restart`, async (t) => {
    const home = tmpHome();
    t.after(() => fs.rmSync(home, { recursive: true, force: true }));
    let d = await startDaemon(home);
    let c = await client(d);
    const enter = gate();
    const release = gate();
    const sync = Persistence.prototype.syncOpenFile;
    try {
      const { threadId, turnId } = await startThread(c, "/fake say ready");
      const rt = () => d.core.thread(threadId)!;
      await until(() => !rt().activeTurn);
      const tool = { id: "resumed-spool", kind: "toolCall", tool: "command", title: "fixture", turnId, status: "inProgress" } as const;
      const start = () => fakeOf(d).events.emit({ type: "itemStarted", thread: rt().record.native, item: tool });
      const update = () => fakeOf(d).events.emit({ type: "itemUpdated", thread: rt().record.native, item: tool });
      const delta = (text: string) => fakeOf(d).events.emit({ type: "itemDelta", thread: rt().record.native, itemId: tool.id, field: "output", delta: text });
      const read = (offset: number) => c.request("item/read", { threadId, itemId: tool.id, offset, maxBytes: 6 });
      start();
      delta("A".repeat(40000));
      update();
      await until(() => rt().journal?.outputReference(tool.id)?.bytes === 40000, "original stream to commit");
      const dir = path.join(rt().dir, "outputs");
      const [spool] = fs.readdirSync(dir);
      if (dirty) rt().journal!.trimThrough(rt().journal!.headSeq);
      await c.close();
      await d.stop("pause tool stream");
      if (dirty) {
        // Model an interrupted append that survived without a journal reference.
        fs.appendFileSync(path.join(dir, spool!), "unconfirmed tail");
        const marker = path.join(home, "state.json");
        fs.writeFileSync(marker, JSON.stringify({ ...JSON.parse(fs.readFileSync(marker, "utf8")), clean: false }));
      }
      d = await startDaemon(home);
      c = await client(d);
      assert.equal((await read(39998)).data, "AA");
      Persistence.prototype.syncOpenFile = async function(fd, kind, directory) {
        if (kind === "tool output spool") {
          enter.resolve();
          await release.promise;
        }
        return sync.call(this, fd, kind, directory);
      };
      delta("B".repeat(33000));
      fakeOf(d).events.emit({ type: "itemCompleted", thread: rt().record.native, item: { ...tool, status: "completed" } });
      await enter.promise;
      const old = await read(39998);
      assert.equal(old.totalBytes, 40000);
      assert.equal(old.data, "AA");
      release.resolve();
      await until(() => rt().journal?.outputReference(tool.id)?.bytes === 73000, "resumed stream to commit");
      const next = await read(39998);
      assert.equal(next.totalBytes, 73000);
      assert.equal(next.data, "AABBBB");
      assert.equal(fs.statSync(path.join(dir, spool!)).size, 73000);
      const page = await c.request("thread/read", { threadId });
      assert.ok(page.items.find((item: { id: string; output?: string }) => item.id === tool.id)?.output?.startsWith("AAAAAA"));
    } finally {
      release.resolve();
      Persistence.prototype.syncOpenFile = sync;
      await c.close();
      await d.stop("test cleanup");
    }
  });
}

for (const initial of [4000, 40000]) {
  test(`a cumulative tool snapshot replaces a committed ${initial}-byte stream before the next delta`, async (t) => {
    const home = tmpHome();
    t.after(() => fs.rmSync(home, { recursive: true, force: true }));
    let d = await startDaemon(home);
    let c = await client(d);
    const held = gate();
    const release = gate();
    const sync = Persistence.prototype.syncOpenFile;
    try {
      const { threadId, turnId } = await startThread(c, "/fake say ready");
      const rt = () => d.core.thread(threadId)!;
      await until(() => !rt().activeTurn);
      const tool = { id: "mixed-spool", kind: "toolCall", tool: "command", title: "fixture", turnId, status: "inProgress" } as const;
      const delta = (text: string) => fakeOf(d).events.emit({ type: "itemDelta", thread: rt().record.native, itemId: tool.id, field: "output", delta: text });
      const read = (offset: number) => c.request("item/read", { threadId, itemId: tool.id, offset, maxBytes: 6 });
      fakeOf(d).events.emit({ type: "itemStarted", thread: rt().record.native, item: tool });
      delta("A".repeat(initial));
      const before = rt().journal!.headSeq;
      fakeOf(d).events.emit({ type: "itemUpdated", thread: rt().record.native, item: tool });
      // item/read serves what is committed and does not wait for provider events still in flight,
      // so wait for the update itself to be journaled, not for the item to exist (its start
      // alone already makes it a toolCall, before the stream's output is committed).
      await until(() => rt().journal!.entries().some(({ seq, event }) =>
        seq > before && event.type === "itemUpdated" && event.item.id === tool.id), "the update to be journaled");
      assert.equal((await read(initial - 2)).data, "AA");
      const writer = rt().outputs.get(tool.id);
      assert.ok(writer);

      let once = true;
      Persistence.prototype.syncOpenFile = async function(fd, kind, directory) {
        if (kind === "journal/events.jsonl" && once) {
          once = false;
          held.resolve();
          await release.promise;
        }
        return sync.call(this, fd, kind, directory);
      };
      fakeOf(d).events.emit({ type: "itemUpdated", thread: rt().record.native, item: { ...tool, output: "A".repeat(initial) + "B".repeat(25000) } });
      await held.promise;
      assert.equal(rt().outputs.get(tool.id), writer);
      assert.equal((await read(initial - 2)).data, "AA");
      delta("C".repeat(33000));
      fakeOf(d).events.emit({ type: "itemCompleted", thread: rt().record.native, item: { ...tool, status: "completed" } });
      release.resolve();
      await until(() => rt().journal!.outputReference(tool.id)?.bytes === initial + 58000, "the cumulative body and continuation to commit");
      assert.equal((await read(initial - 2)).data, "AABBBB");
      assert.equal((await read(initial + 25000 - 2)).data, "BBCCCC");
      await c.close();
      await d.stop("seal mixed tool output");
      d = await startDaemon(home);
      c = await client(d);
      const result = await read(initial - 2);
      assert.equal(result.totalBytes, initial + 58000);
      assert.equal(result.data, "AABBBB");
    } finally {
      release.resolve();
      Persistence.prototype.syncOpenFile = sync;
      await c.close();
      await d.stop("test cleanup");
    }
  });
}

for (const trimmed of [false, true]) {
  test(`a legacy tool preview resumes from the whole unversioned spool after ${trimmed ? "trim" : "reopen"}`, async (t) => {
    const home = tmpHome();
    t.after(() => fs.rmSync(home, { recursive: true, force: true }));
    let d = await startDaemon(home);
    let c = await client(d);
    try {
      const { threadId, turnId } = await startThread(c, "/fake say ready");
      const rt = () => d.core.thread(threadId)!;
      await until(() => !rt().activeTurn);
      const tool = { id: "legacy-spool", kind: "toolCall", tool: "command", title: "fixture", turnId, status: "inProgress" } as const;
      const dir = path.join(rt().dir, "outputs");
      fs.mkdirSync(dir, { recursive: true });
      const legacy = path.join(dir, `${sha256Hex(tool.id).slice(0, 32)}.out`);
      writeAtomic(legacy, "A".repeat(40000));
      await rt().journal!.appendDurable({ type: "itemStarted", item: { ...tool, output: "A".repeat(16384), outputTruncated: true, outputBytes: 40000 } });
      if (trimmed) rt().journal!.trimThrough(rt().journal!.headSeq);
      await c.close();
      await d.stop("seed legacy tool output");
      d = await startDaemon(home);
      c = await client(d);
      const read = () => c.request("item/read", { threadId, itemId: tool.id, offset: 39998, maxBytes: 6 });
      assert.equal((await read()).totalBytes, 40000);
      fakeOf(d).events.emit({ type: "itemDelta", thread: rt().record.native, itemId: tool.id, field: "output", delta: "B".repeat(33000) });
      fakeOf(d).events.emit({ type: "itemCompleted", thread: rt().record.native, item: { ...tool, status: "completed" } });
      await until(() => rt().journal!.outputReference(tool.id)?.bytes === 73000, "the complete legacy continuation");
      const result = await read();
      assert.equal(result.totalBytes, 73000);
      assert.equal(result.data, "AABBBB");
    } finally {
      await c.close();
      await d.stop("test cleanup");
    }
  });
}

test("reclaiming superseded output keeps referenced and in-flight revisions", async (t) => {
  const home = tmpHome();
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  let d = await startDaemon(home);
  let c = await client(d);
  const staged = gate();
  const release = gate();
  const replace = Persistence.prototype.replaceStream;
  try {
    const { threadId, turnId } = await startThread(c, "/fake say ready");
    const rt = d.core.thread(threadId)!;
    await until(() => !rt.activeTurn);
    const tool = { id: "reclaim-spool", kind: "toolCall", tool: "command", title: "fixture", turnId, status: "inProgress" } as const;
    const update = (bytes: number) => fakeOf(d).events.emit({ type: "itemUpdated", thread: rt.record.native, item: { ...tool, output: "A".repeat(bytes) } });
    const dir = path.join(rt.dir, "outputs");
    const journal = rt.journal!;
    for (let i = 0; i < 6; i++) {
      const bytes = 40000 + i * 4096;
      update(bytes);
      await until(() => journal.outputReference(tool.id)?.bytes === bytes, "full revision to commit");
    }
    assert.equal(fs.readdirSync(dir).length, 6, "retained events can still refer to those versions");
    let pendingFile = "";
    Persistence.prototype.replaceStream = async function(file, kind, parts) {
      await replace.call(this, file, kind, parts);
      if (kind === "tool output spool") {
        pendingFile = file;
        staged.resolve();
        await release.promise;
      }
    };
    update(75000);
    await staged.promise;
    const stagedBytes = fs.readdirSync(dir).reduce((sum, name) => sum + fs.statSync(path.join(dir, name)).size, 0);
    await journal.drain();
    journal.trimThrough(journal.headSeq);
    await until(() => d.core.outputSpoolBytes === stagedBytes, "maintenance to account for the held revision");
    assert.ok(fs.existsSync(pendingFile));
    release.resolve();
    await until(() => journal.outputReference(tool.id)?.bytes === 75000, "held revision to commit");
    await journal.drain();
    journal.trimThrough(journal.headSeq);
    await until(() => fs.readdirSync(dir).length === 1, "obsolete versions to be reclaimed");
    assert.equal(d.core.outputSpoolBytes, 75000);
    await c.close();
    await d.stop("seal tool output reclamation");
    assert.match(readLoadReport(home), /output spool retained bytes=75000/);
    d = await startDaemon(home);
    c = await client(d);
    const latest = await c.request("item/read", { threadId, itemId: tool.id, offset: 74998, maxBytes: 6 });
    assert.equal(latest.totalBytes, 75000);
    assert.equal(latest.data, "AA");
    assert.equal(fs.readdirSync(dir).length, 1);
  } finally {
    release.resolve();
    Persistence.prototype.replaceStream = replace;
    await c.close();
    await d.stop("test cleanup");
  }
});

test("a reused image must match its durable blob before returning an upload reference", (t) => {
  const dir = tmpHome();
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const store = new UploadStore(dir);
  const bytes = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 1]);
  const image = store.storeToolImage(bytes, "test.png")!;
  const meta = store.meta(image.uploadId)!;
  const blob = path.join(store.root, "blobs", meta.sha256);
  const replacement = Buffer.from(bytes);
  replacement[replacement.length - 1] = 2;
  fs.renameSync(blob, `${blob}.previous`);
  fs.writeFileSync(blob, replacement);
  assert.throws(() => store.storeToolImage(bytes, "test.png"), /does not match its recorded hash/);
  assert.throws(() => store.begin({ name: "test.png", size: bytes.length, sha256: meta.sha256 }, {}), /does not match its recorded hash/);
  assert.deepEqual(fs.readFileSync(blob), replacement);
  assert.deepEqual(store.meta(image.uploadId), meta);
});

test("an uncertain tool-output revision cannot replace the last published output", async (t) => {
  const home = tmpHome();
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  let daemon = await startDaemon(home);
  let connection = await client(daemon);
  const staged = gate();
  const fail = gate();
  const write = Persistence.prototype.replaceStream;
  try {
    const { threadId, turnId } = await startThread(connection, "/fake say ready");
    const rt = daemon.core.thread(threadId)!;
    await until(() => !rt.activeTurn);
    const item = { id: "tool-revision", kind: "toolCall", title: "demo", tool: "command", status: "completed", turnId } as const;
    const event = (output: string) => fakeOf(daemon).events.emit({ type: "itemCompleted", thread: rt.record.native, item: { ...item, output } });
    event("a".repeat(32768));
    await until(() => rt.journal?.outputReference(item.id));
    const original = rt.journal!.outputReference(item.id);
    Persistence.prototype.replaceStream = async function(file, kind, parts) {
      await write.call(this, file, kind, parts);
      if (kind === "tool output spool") {
        staged.resolve();
        await fail.promise;
        throw Object.assign(new Error("injected output publication failure"), { code: "ENOSPC" });
      }
    };
    event("b".repeat(32768));
    await staged.promise;
    const read = () => connection.request("item/read", { threadId, itemId: item.id, maxBytes: 1 });
    assert.equal((await read()).data, "a");
    assert.deepEqual(rt.journal!.outputReference(item.id), original);
    fail.resolve();
    await connection.close();
    await daemon.stop("test storage failure");
    assert.match(readLoadReport(home), /daemon stop seal: unverified/);
    daemon = await startDaemon(home);
    connection = await client(daemon);
    assert.equal((await read()).data, "a");
  } finally {
    fail.resolve();
    Persistence.prototype.replaceStream = write;
    await connection.close();
    await daemon.stop("test cleanup");
  }
});

test("a native start accepted before a runtime EIO is uncertain on repeat and restart", async (t) => {
  const home = tmpHome();
  let daemon = await startDaemon(home);
  let host = await client(daemon);
  const open = fs.promises.open;
  t.after(async () => {
    fs.promises.open = open;
    await host.close();
    await daemon.stop("test");
    fs.rmSync(home, { recursive: true, force: true });
  });
  let starts = 0;
  const countStarts = () => {
    const fake = fakeOf(daemon);
    const start = fake.startThread.bind(fake);
    fake.startThread = async (...args) => {
      const result = await start(...args);
      starts++;
      return result;
    };
  };
  countStarts();
  fs.promises.open = (async (...args: Parameters<typeof open>) => {
    const handle = await open(...args);
    if (path.basename(String(args[0])).startsWith("runtime.json.tmp-")) {
      handle.sync = async () => { throw Object.assign(new Error("initial runtime EIO"), { code: "EIO" }); };
    }
    return handle;
  }) as typeof open;
  const params = { opId: opId(), instance: FAKE, cwd: home, input: text("/fake stall") };
  const repeat = () => host.request("thread/start", params);
  const error = { code: "outcome_unknown", message: /harness started.*initial runtime EIO/ };
  await assert.rejects(repeat(), error);
  await assert.rejects(repeat(), error);
  assert.equal(starts, 1);
  fs.promises.open = open;
  await host.close();
  await daemon.stop("reopen after EIO");
  daemon = await startDaemon(home);
  host = await client(daemon);
  countStarts();
  await assert.rejects(repeat(), error);
  assert.equal(starts, 1);
});

test("a named runtime snapshot is required before a turn opening can be read or acknowledged", async (t) => {
  const home = tmpHome();
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const d = await startDaemon(home);
  const c = await client(d);
  const hit = gate();
  const release = gate();
  const open = fs.promises.open;
  const rename = fsio.rename;
  try {
    const { threadId, turnId } = await startThread(c, "/fake say ready");
    await c.request("thread/subscribe", { threadId, epoch: 1, afterSeq: 0 });
    await waitTurnDone(c, threadId, turnId);
    const rt = d.core.thread(threadId)!;
    const file = path.join(rt.dir, "runtime.json");
    await until(() => JSON.parse(fs.readFileSync(file, "utf8")).activeTurn === null);
    const before = d.core.summaryOf(rt);
    let named = false;
    fsio.rename = async (source, destination) => {
      await rename(source, destination);
      if (destination === file && JSON.parse(fs.readFileSync(file, "utf8")).activeTurn) named = true;
    };
    fs.promises.open = (async (...args: Parameters<typeof open>) => {
      const handle = await open(...args);
      if (args[0] === rt.dir && named) {
        const sync = handle.sync.bind(handle);
        handle.sync = async () => {
          hit.resolve();
          await release.promise;
          return sync();
        };
      }
      return handle;
    }) as typeof open;

    let replied = false;
    const opening = c.request<{ turnId: string }>("turn/start", {
      opId: opId(), threadId, input: text("/fake say next"),
    }).then(result => { replied = true; return result; });
    void opening.catch(() => {});
    await hit.promise;
    await c.request("ping", {});
    assert.equal(replied, false);
    assert.equal(d.core.summaryOf(rt).state, before.state);
    const pendingTurn = JSON.parse(fs.readFileSync(file, "utf8")).activeTurn;
    assert.ok(pendingTurn && pendingTurn !== turnId);
    assert.ok(!rt.journal!.entries().some(({ event }) => event.type === "turnStarted" && event.turnId === pendingTurn));
    release.resolve();
    assert.equal((await opening).turnId, pendingTurn);
    assert.ok(rt.journal!.entries().some(({ event }) => event.type === "turnStarted" && event.turnId === pendingTurn));
  } finally {
    release.resolve();
    fsio.rename = rename;
    fs.promises.open = open;
    await c.close();
    await d.stop("test");
  }
});

test("thread record readers and operation replies wait for publication and preserve write order", async (t) => {
  const home = tmpHome();
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const d = await startDaemon(home);
  const c = await client(d);
  const hit = gate();
  const release = gate();
  const open = fs.promises.open;
  const rename = fsio.rename;
  try {
    const { threadId, turnId } = await startThread(c, "/fake say ready", { agents: "allow" });
    await c.request("thread/subscribe", { threadId, epoch: 1, afterSeq: 0 });
    await waitTurnDone(c, threadId, turnId);
    const rt = d.core.thread(threadId)!;
    const file = path.join(rt.dir, "thread.json");
    let named = false;
    fsio.rename = async (source, destination) => {
      await rename(source, destination);
      if (destination === file && JSON.parse(fs.readFileSync(file, "utf8")).agents === "deny") named = true;
    };
    fs.promises.open = (async (...args: Parameters<typeof open>) => {
      const handle = await open(...args);
      if (args[0] === rt.dir && named) {
        const sync = handle.sync.bind(handle);
        handle.sync = async () => {
          hit.resolve();
          await release.promise;
          return sync();
        };
      }
      return handle;
    }) as typeof open;

    let replies = 0;
    const action = (agents: string) => c.request("thread/update", { opId: opId(), threadId, agents })
      .then(value => { replies++; return value; });
    const first = action("deny");
    void first.catch(() => {});
    await hit.promise;
    const second = action("ask");
    void second.catch(() => {});
    await c.request("ping", {});
    assert.equal(replies, 0);
    assert.equal(d.core.summaryOf(rt).agents, "allow");
    release.resolve();
    await Promise.all([first, second]);
    assert.equal(d.core.summaryOf(rt).agents, "ask");
    assert.equal(JSON.parse(fs.readFileSync(file, "utf8")).agents, "ask");
  } finally {
    release.resolve();
    fsio.rename = rename;
    fs.promises.open = open;
    await c.close();
    await d.stop("test");
  }
});

test("a new thread keeps provider observations in order while its directory is being published", async (t) => {
  const home = tmpHome();
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const d = await startDaemon(home);
  const c = await client(d);
  const named = gate();
  const release = gate();
  const binding = gate();
  const releaseBinding = gate();
  const openingSnapshot = gate();
  const releaseOpening = gate();
  const nativeEnded = gate();
  let nativeId: string | undefined;
  const off = fakeOf(d).events.on(event => {
    if (event.type === "turnCompleted") {
      nativeId = event.thread;
      nativeEnded.resolve();
    }
  });
  const sync = Persistence.prototype.syncDirectory;
  const fault = t.mock.method(Persistence.prototype, "syncDirectory", async function (this: Persistence, dir: string) {
    if (dir === path.join(home, "threads")) {
      named.resolve();
      await release.promise;
    }
    await sync.call(this, dir);
  });
  const replace = Persistence.prototype.replace;
  const snapshotFault = t.mock.method(Persistence.prototype, "replace", async function (this: Persistence, ...args: Parameters<Persistence["replace"]>) {
    if (args[1] === "thread.json") {
      binding.resolve();
      await releaseBinding.promise;
    }
    if (args[1] === "thread/runtime.json" && JSON.parse(args[2]).activeTurn) {
      openingSnapshot.resolve();
      await releaseOpening.promise;
    }
    await replace.apply(this, args);
  });
  let journalOpened = false;
  const createJournal = Journal.createIfAbsent.bind(Journal);
  const openingProbe = t.mock.method(Journal, "createIfAbsent", (...args: Parameters<typeof createJournal>) => {
    journalOpened = true;
    return createJournal(...args);
  });
  try {
    let replied = false;
    const opening = startThread(c, "/fake say while publishing").then(result => { replied = true; return result; });
    void opening.catch(() => {});
    await Promise.all([binding.promise, nativeEnded.promise]);
    await c.request("ping");
    assert.equal(journalOpened, false, "a crash at the binding barrier cannot leave an orphaned journal");
    releaseBinding.resolve();
    await named.promise;
    const sync = await c.request("thread/sync", {});
    assert.ok(!(sync.changed ?? []).some((row: { nativeId: string }) => row.nativeId === nativeId));
    assert.equal(replied, false);
    release.resolve();
    await openingSnapshot.promise;
    const indexing = await c.request("thread/sync", {});
    assert.ok(!(indexing.changed ?? []).some((row: { nativeId: string }) => row.nativeId === nativeId));
    assert.equal(replied, false);
    releaseOpening.resolve();
    const { threadId, turnId } = await opening;
    await c.request("thread/subscribe", { threadId, epoch: 1, afterSeq: 0 });
    await waitTurnDone(c, threadId, turnId);
    const thread = d.core.thread(threadId)!;
    const boundaries = thread.journal!.entries().flatMap(({ event }) => event.type === "turnStarted" || event.type === "turnCompleted" ? [event.type] : []);
    assert.deepEqual(boundaries, ["turnStarted", "turnCompleted"]);
    await until(() => thread.activeTurn === null, "the opened turn to finish");
  } finally {
    release.resolve();
    releaseBinding.resolve();
    releaseOpening.resolve();
    off();
    fault.mock.restore();
    openingProbe.mock.restore();
    snapshotFault.mock.restore();
    await c.close();
    await d.stop("test");
  }
});

test("a disconnected client's admitted operation retains ownership through its durable outcome", async (t) => {
  const home = tmpHome();
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const dir = path.join(home, "project");
  fs.mkdirSync(dir);
  const daemon = await startDaemon(home);
  const c = await client(daemon);
  const reached = gate();
  const release = gate();
  Object.defineProperty(daemon.core, "repoOf", { value: async () => {
    reached.resolve();
    await release.promise;
    return null;
  } });
  const marker = () => JSON.parse(fs.readFileSync(path.join(home, "state.json"), "utf8")).clean;
  try {
    void c.call("project/create", { opId: "admitted", name: "Admitted", folder: dir });
    await reached.promise;
    await c.close();
    const stopping = daemon.stop("test");
    assert.equal(marker(), false);
    await assert.rejects(daemon.core.projectCreate({ opId: "late", name: "Late", folder: dir }), /stopping/);
    if (process.platform === "linux") {
      await assert.rejects(async () => {
        const unwanted = await listenExclusive(daemon.socketPath, path.join(home, "run"), () => {}, 0);
        unwanted.server.close();
        await unwanted.release();
      }, WriterBusy);
    }
    release.resolve();
    await stopping;
    assert.equal(marker(), true);
    const records = fs.readFileSync(path.join(home, "ops.jsonl"), "utf8").trim().split("\n").map((line) => JSON.parse(line));
    assert.deepEqual(records.filter((record) => record.op === "admitted").map((record) => record.phase), ["begin", "end"]);
    assert.equal(daemon.core.listProjects().projects[0]?.name, "Admitted");
  } finally {
    release.resolve();
    await c.close();
    await daemon.stop("test cleanup");
  }
});

test("a project effect and its successful op outcome wait for the project name barrier", async (t) => {
  if (process.platform === "win32") return t.skip("Node does not expose Windows directory fsync");
  const home = tmpHome();
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const dir = path.join(home, "project");
  fs.mkdirSync(dir);
  const daemon = await startDaemon(home);
  const c = await client(daemon);
  const reached = gate();
  const release = gate();
  const open = fs.promises.open;
  const request = { opId: "project-to-keep", name: "Second", folder: dir };
  let committed: unknown;
  try {
    await c.request("project/create", { opId: "previous", name: "First", folder: home });
    let held = false;
    fs.promises.open = async (...args) => {
      const handle = await open(...args);
      if (!held && args[0] === home && args[1] === "r") {
        const sync = handle.sync.bind(handle);
        handle.sync = async () => {
          if (!fs.readFileSync(path.join(home, "projects.json"), "utf8").includes("Second")) return sync();
          held = true;
          reached.resolve();
          await release.promise;
          return sync();
        };
      }
      return handle;
    };
    let answered = false;
    const reply = c.request("project/create", request).then((value) => { answered = true; return value; });
    await reached.promise;
    const listed = await c.request("project/list");
    assert.deepEqual(listed.projects.map((project: { name: string }) => project.name), ["First"]);
    assert.equal(answered, false);
    assert.doesNotMatch(fs.readFileSync(path.join(home, "ops.jsonl"), "utf8"), /"op":"project-to-keep","phase":"end"/);
    release.resolve();
    committed = await reply;
  } finally {
    release.resolve();
    fs.promises.open = open;
    await c.close();
    await daemon.stop("test cleanup");
  }
  const next = await startDaemon(home);
  const retry = await client(next);
  try {
    assert.deepEqual(await retry.request("project/create", request), committed);
    const listed = await retry.request("project/list");
    assert.deepEqual(listed.projects.map((project: { name: string }) => project.name), ["First", "Second"]);
  } finally {
    await retry.close();
    await next.stop("test cleanup");
  }
});

test("failed initialization fences a parked project refresh before releasing ownership", async (t) => {
  const home = tmpHome();
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const seed = await startDaemon(home);
  const project = await seed.core.projectCreate({ opId: "seed", name: "First", folder: home });
  await seed.stop("seed");
  const marker = path.join(home, "run", "startup-error.txt");
  fs.writeFileSync(marker, "previous failure");

  const reached = gate();
  const release = gate();
  const resumed = gate();
  const unlink = fs.unlinkSync;
  const repoOf = Object.getOwnPropertyDescriptor(Core.prototype, "repoOf")!;
  Object.defineProperty(Core.prototype, "repoOf", { value: async () => {
    reached.resolve();
    await release.promise;
    resumed.resolve();
    return { root: home, repo: home, relative: "." };
  } });
  fs.unlinkSync = (file) => {
    if (file === marker) throw Object.assign(new Error("injected failure removing startup marker"), { code: "EIO" });
    return unlink(file);
  };
  syncBuiltinESMExports();
  try {
    await assert.rejects(async () => {
      const unwanted = await startDaemon(home);
      await unwanted.stop("unexpected startup success");
    }, /injected failure removing startup marker/);
    await reached.promise;
    assert.equal(JSON.parse(fs.readFileSync(path.join(home, "state.json"), "utf8")).clean, false);
  } catch (error) {
    release.resolve();
    throw error;
  } finally {
    Object.defineProperty(Core.prototype, "repoOf", repoOf);
    fs.unlinkSync = unlink;
    syncBuiltinESMExports();
  }
  const successor = await startDaemon(home);
  try {
    await successor.core.projectRename({ opId: "successor", projectId: project.project.id, name: "Successor" });
    release.resolve();
    await resumed.promise;
    await new Promise<void>((done) => setImmediate(done));
    assert.match(fs.readFileSync(path.join(home, "projects.json"), "utf8"), /Successor/);
    await assert.rejects(seed.core.projects.setRepo(project.project.id, { root: home, repo: home, relative: "." }), /persistence.*stopping/);
  } finally {
    release.resolve();
    await successor.stop("test cleanup");
  }
});

test("tool-image publication is fenced after a daemon releases the home", async (t) => {
  const home = tmpHome();
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const old = await startDaemon(home);
  const notice = () => old.core.uploads.storeToolImage(Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]), "late.png");
  await old.stop("handover");
  const successor = await startDaemon(home);
  try {
    assert.throws(notice, /persistence is stopping/);
    assert.equal(fs.existsSync(path.join(successor.core.uploads.root, "meta")), false);
  } finally {
    await successor.stop("test cleanup");
  }
});

test("a provider question and subsequent output reach the journal while shutdown drains the op log", async (t) => {
  const home = tmpHome();
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const daemon = await startDaemon(home);
  const c = await client(daemon);
  const reached = gate();
  const release = gate();
  const fsync = fs.fsync;
  const file = fs.statSync(path.join(home, "ops.jsonl"));
  try {
    const { threadId, turnId } = await startThread(c, "/fake say ready");
    await c.request("thread/subscribe", { threadId, epoch: 1, afterSeq: 0 });
    await waitTurnDone(c, threadId, turnId);
    fs.fsync = ((fd: number, callback: Parameters<typeof fsync>[1]) => {
      const target = fs.fstatSync(fd);
      if (target.ino !== file.ino || target.dev !== file.dev) return fsync(fd, callback);
      reached.resolve();
      void release.promise.then(() => fsync(fd, callback));
    }) as typeof fsync;
    syncBuiltinESMExports();
    const op = daemon.core.ops.run("test", "held", async () => ({}));
    await reached.promise;
    const stop = daemon.stop("held writer");
    const rt = daemon.core.thread(threadId)!;
    const provider = fakeOf(daemon);
    provider.events.emit({ type: "requestRaised", thread: rt.record.native, turnId, requestId: "during-stop",
      request: { requestKind: "question", questions: [] }, blocking: true });
    provider.events.emit({ type: "itemCompleted", thread: rt.record.native,
      item: { id: "during-stop-output", kind: "agentMessage", status: "completed", turnId, text: "final output" } });
    await until(() => rt.requests.has("during-stop"), "the question reaches its barriers while the op log is held");
    release.resolve();
    await Promise.all([op, stop]);
    assert.match(fs.readFileSync(path.join(rt.dir, "requests.json"), "utf8"), /during-stop/);
    const events = fs.readFileSync(path.join(rt.journal!.dir, "events.jsonl"), "utf8");
    assert.match(events, /request:during-stop/);
    assert.match(events, /during-stop-output/);
    assert.equal(JSON.parse(fs.readFileSync(path.join(home, "state.json"), "utf8")).clean, true);
  } finally {
    release.resolve();
    fs.fsync = fsync;
    syncBuiltinESMExports();
    await c.close();
    await daemon.stop("test cleanup");
  }
});

type Fault = "EIO" | "EACCES" | "EMFILE" | "short" | "changed";

async function withReadFault(file: string, fault: Fault, use: () => Promise<void>): Promise<void> {
  const read = fs.readFileSync;
  const readSync = fs.readSync;
  const target = fs.statSync(file);
  let hit = false;
  fs.readFileSync = ((...args: Parameters<typeof read>) => {
    if (args[0] !== file || hit) return read(...args);
    hit = true;
    if (fault === "short") return read(file).subarray(0, -1);
    if (fault === "changed") {
      const result = read(file);
      fs.appendFileSync(file, "\n");
      return result;
    }
    throw Object.assign(new Error(`injected ${fault}`), { code: fault });
  }) as typeof read;
  fs.readSync = ((fd: number, buffer: Buffer, offset: number, length: number, position: number | null) => {
    const actual = fs.fstatSync(fd);
    if (hit || actual.dev !== target.dev || actual.ino !== target.ino) return readSync(fd, buffer, offset, length, position);
    hit = true;
    throw Object.assign(new Error(`injected ${fault}`), { code: fault });
  }) as typeof readSync;
  syncBuiltinESMExports();
  try {
    await use();
    assert.ok(hit, `recovery read ${file}`);
  } finally {
    fs.readFileSync = read;
    fs.readSync = readSync;
    syncBuiltinESMExports();
  }
}

const from = "local/a";
const to = "local/b";

function put(store: MeshStore, id: string): void {
  const rec: MessageRecord = {
    message: { id, from, to, seq: store.nextSeq(from, to), kind: "message", text: id, sentAt: new Date().toISOString() },
    inbox: true, outbox: true, storedAt: Date.now(),
  };
  assert.equal(store.put(rec), true);
}

test("absence is distinct from short, changing and unreadable recovery data", async (t) => {
  const home = tmpHome();
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const file = path.join(home, "record.json");
  assert.equal(recoveryBytes(file), undefined);
  fs.writeFileSync(file, "{}\n");
  for (const fault of ["EIO", "EACCES", "EMFILE", "short", "changed"] as const) {
    await withReadFault(file, fault, async () => {
      assert.throws(() => recoveryBytes(file), /cannot recover .*record\.json/);
    });
  }
});

test("an unreadable Claude child ledger is never replaced by an empty ledger", async (t) => {
  const dir = tmpHome();
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const file = path.join(dir, "children.json");
  const procs = { startTime: () => "42", kill: () => assert.fail("recovery cannot signal processes") };
  const read = () => new ChildrenFile(file, procs).load();
  assert.deepEqual(read(), []);
  assert.equal(fs.existsSync(file), false);
  const record = { pid: 17, native: "thread", turnId: "turn", start: "42", at: new Date().toISOString() };
  const original = JSON.stringify({ children: [record] });
  fs.writeFileSync(file, original);
  for (const failure of ["EIO", "short"] as const) {
    await withReadFault(file, failure, async () => {
      assert.throws(read, /cannot recover .*children\.json/);
    });
    assert.equal(fs.readFileSync(file, "utf8"), original);
  }
  for (const invalid of ["{", "null", '{"children":[{}]}']) {
    fs.writeFileSync(file, invalid);
    assert.throws(read, /cannot recover .*children\.json/);
    assert.equal(fs.readFileSync(file, "utf8"), invalid);
  }
  fs.writeFileSync(file, original);
  assert.deepEqual(read(), [record]);
  const uncertain = new ChildrenFile(file, { ...procs, startTime: () => { throw Object.assign(new Error("process table EIO"), { code: "EIO" }); } });
  assert.throws(() => uncertain.load(), /could not verify Claude child PID 17/);
  assert.equal(fs.readFileSync(file, "utf8"), original);
});

test("Linux process inspection distinguishes an uncertain read from PID reuse", { skip: process.platform !== "linux" }, () => {
  const file = `/proc/${process.pid}/stat`;
  const start = systemStartTime(process.pid)!;
  const read = fs.readFileSync;
  for (const fault of ["EIO", "ENOENT", "EACCES", "short"] as const) {
    fs.readFileSync = ((name: fs.PathOrFileDescriptor, ...args: []) => {
      if (name === file) {
        if (fault === "short") return `${process.pid} (node) Z `;
        throw Object.assign(new Error(fault), { code: fault });
      }
      return read(name, ...args);
    }) as typeof fs.readFileSync;
    syncBuiltinESMExports();
    try {
      assert.equal(inspectIdentity(systemProcesses, process.pid, start).state, "unknown", fault);
    } finally {
      fs.readFileSync = read;
      syncBuiltinESMExports();
    }
  }
  assert.equal(inspectIdentity(systemProcesses, process.pid, start).state, "alive");
  assert.deepEqual(inspectIdentity(systemProcesses, process.pid, "different token"), { state: "gone", reason: "reused" });
});

test("provider and upload recovery withhold unreadable metadata", async (t) => {
  const dir = tmpHome();
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const upload = new UploadStore(dir);
  assert.equal(upload.meta("u_absent"), null);
  const image = upload.storeToolImage(Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]), "pixel.png")!;
  const dirs = [path.join(dir, "codex"), path.join(dir, "claude")];
  for (const cwd of dirs) fs.mkdirSync(cwd);
  const codex = () => new CodexProvider({ config: { id: "test", kind: "codex", enabled: true, backend: "auto" }, stateDir: dirs[0]!, home: dir, env: {}, log: () => {} });
  const claude = () => new ClaudeProvider({ executable: null, stateDir: dirs[1]!, env: {} });
  await codex().dispose();
  await claude().dispose();
  const fixtures = [
    [path.join(dirs[0]!, "codex-state.json"), '{"ownTurns":{}}', codex],
    [path.join(dirs[1]!, "threads.json"), '{}', claude],
    [path.join(upload.root, "meta", `${image.uploadId}.json`), JSON.stringify(upload.meta(image.uploadId)), () => upload.meta(image.uploadId)],
  ] as const;
  for (const [file, contents, read] of fixtures) {
    fs.writeFileSync(file, contents);
    for (const fault of ["EIO", "short"] as const) {
      await withReadFault(file, fault, async () => { assert.throws(read, /cannot recover/); });
    }
    for (const invalid of ["{", "null"]) {
      fs.writeFileSync(file, invalid);
      assert.throws(read, /cannot recover/);
      assert.equal(fs.readFileSync(file, "utf8"), invalid);
    }
  }
});

test("recovery refuses an unreadable mailbox and does not certify a stale pair sequence", async (t) => {
  const home = tmpHome();
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const file = path.join(home, "mesh", "messages.jsonl");
  const legacy = new MeshStore(home);
  try {
    put(legacy, "first");
  } finally {
    legacy.close();
  }
  const dirty = new MeshStore(home);
  try {
    put(dirty, "second");
  } finally {
    dirty.close();
  }
  fs.writeFileSync(path.join(home, "state.json"), '{"stateFormat":1,"clean":false}\n');
  await withReadFault(file, "EIO", async () => {
    await assert.rejects(startDaemon(home, { noSocket: true }), /cannot recover .*messages\.jsonl.*injected EIO/);
  });
  assert.match(readLoadReport(home), /requires a verified clean stop[\s\S]*messages\.jsonl.*injected EIO/);
  const good = await startDaemon(home, { noSocket: true });
  try {
    assert.equal(good.mesh.store.get("second")?.message.seq, 2);
    await good.mesh.store.edit(draft => {
      const rec = structuredClone(good.mesh.store.get("second")!) as MessageRecord;
      rec.message.id = "third";
      rec.message.seq = draft.nextSeq(rec.message.from, rec.message.to);
      draft.put(rec);
    });
    assert.equal(good.mesh.store.get("third")?.message.seq, 3);
  } finally {
    await good.stop("test");
  }
  assert.match(readLoadReport(home), /format 2 since.*verified format-1 copy/);
});

test("recovery refuses bad complete log records and cuts an interrupted final append", async (t) => {
  const home = tmpHome();
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const file = path.join(home, "mesh", "messages.jsonl");
  const store = new MeshStore(home);
  try {
    put(store, "first");
  } finally {
    store.close();
  }
  const original = fs.readFileSync(file, "utf8");
  const corrupt = `${original}{"op":\n`;
  fs.writeFileSync(file, corrupt);
  assert.throws(() => new MeshStore(home), /messages\.jsonl.*line 2/);
  assert.equal(fs.readFileSync(file, "utf8"), corrupt);
  fs.writeFileSync(file, `${original}{"op":`);
  const recovered = new MeshStore(home);
  try {
    assert.equal(fs.readFileSync(file, "utf8"), original);
    put(recovered, "second");
    assert.equal(recovered.get("second")?.message.seq, 2);
  } finally {
    recovered.close();
  }
});

test("a mailbox log record and its UTF-8 can cross recovery chunk boundaries", (t) => {
  const home = tmpHome();
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const text = "😀".repeat(75_000);
  const first = new MeshStore(home);
  try {
    put(first, text);
  } finally {
    first.close();
  }
  const loaded = new MeshStore(home);
  try {
    assert.equal(loaded.get(text)?.message.text, text);
  } finally {
    loaded.close();
  }
});

async function withWriteFault(file: string, failRemainder: boolean, use: () => Promise<void>, temporary = false): Promise<void> {
  const write = fs.writeSync;
  let hits = 0;
  fs.writeSync = ((fd: number, data: Buffer, offset: number, length: number) => {
    const writtenFile = temporary
      ? fs.readdirSync(path.dirname(file)).filter((name) => name.startsWith(`${path.basename(file)}.tmp-`))
        .map((name) => path.join(path.dirname(file), name))[0]
      : file;
    if (writtenFile) {
      const active = fs.fstatSync(fd);
      const target = fs.statSync(writtenFile);
      if (active.dev === target.dev && active.ino === target.ino) {
        hits++;
        if (hits === 1) return write(fd, data, offset, 8);
        if (failRemainder) throw Object.assign(new Error("injected disk full"), { code: "ENOSPC" });
      }
    }
    return write(fd, data, offset, length);
  }) as typeof write;
  syncBuiltinESMExports();
  try {
    await use();
    assert.ok(hits >= 2, `write continued after eight bytes in ${file}`);
  } finally {
    fs.writeSync = write;
    syncBuiltinESMExports();
  }
}

test("mesh wire readers and duplicate deliveries wait for the committed segment prefix", async (t) => {
  const home = tmpHome();
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const d = await startDaemon(home);
  const c = await client(d);
  const { threadId } = await startThread(c, "/fake say ready");
  const root = d.mesh.addressOf(threadId);
  const file = path.join(meshTransactionsDir(home), "changes-1.jsonl");
  const fd = fs.statSync(file);
  const sync = fs.fsync;
  let release: (() => void) | undefined;
  let reached: (() => void) | undefined;
  fs.fsync = ((id, done) => {
    const found = fs.fstatSync(id);
    if (reached && found.dev === fd.dev && found.ino === fd.ino) {
      const entered = reached;
      reached = undefined;
      release = () => sync(id, done);
      entered();
    } else sync(id, done);
  }) as typeof fs.fsync;
  syncBuiltinESMExports();

  function hold() { return new Promise<void>(resolve => { reached = resolve; }); }
  function finish() {
    release?.();
    release = undefined;
  }
  try {
    await c.request("thread/update", { opId: opId(), threadId, held: true });
    const status = () => c.request<{ allowance: { wallClockSecs: number } }>("mesh/budget", { root, action: "status" });
    const before = await status();

    let held = hold();
    const budget = c.request("mesh/budget", { root, action: "setTimeLimit", wallClockSecs: 120, opId: opId() });
    await held;
    assert.equal((await status()).allowance.wallClockSecs, before.allowance.wallClockSecs);
    finish();
    await budget;
    assert.equal((await status()).allowance.wallClockSecs, 120);

    held = hold();
    const policy = c.request("mesh/policy", { opId: opId(), update: { mode: "askFirst" } });
    await held;
    assert.equal((await c.request<{ policy: { mode: string } }>("mesh/policy", {})).policy.mode, "allow");
    finish();
    await policy;
    assert.equal((await c.request<{ policy: { mode: string } }>("mesh/policy", {})).policy.mode, "askFirst");

    held = hold();
    const message = { id: "held-duplicate", from: "other/peer", to: root, kind: "message",
      text: "while the mailbox barrier is held", sentAt: new Date().toISOString(), seq: 1 };
    let replies = 0;
    const deliver = () => c.request("mesh/deliver", { message }).then(result => { replies++; return result; });
    const one = deliver();
    await held;
    const two = deliver();
    await c.request("mesh/policy", {});
    assert.equal(replies, 0);
    assert.equal(d.mesh.store.get(message.id), undefined);
    assert.deepEqual(d.mesh.store.inbox(threadId, ["pending"]), []);
    assert.equal(d.mesh.store.peekThread(threadId)?.peers.includes(message.from) ?? false, false);
    finish();
    const [receipt, duplicate] = await Promise.all([one, two]);
    assert.deepEqual(receipt, duplicate);
    assert.equal(d.mesh.store.inbox(threadId, ["pending"]).length, 1);
    assert.ok(d.mesh.store.peekThread(threadId)?.peers.includes(message.from));
  } finally {
    finish();
    fs.fsync = sync;
    syncBuiltinESMExports();
    await c.close();
    await d.stop("test");
  }
});

async function withAsyncWriteFault(file: string, failRemainder: boolean, use: () => Promise<void>): Promise<void> {
  const write = fs.write;
  const target = fs.statSync(file);
  type Write = (fd: number, bytes: Buffer, offset: number, length: number, position: number | null,
    done: (error: NodeJS.ErrnoException | null, written: number, bytes: Buffer) => void) => void;
  const writeBuffer = write as Write;
  let hits = 0;
  fs.write = ((fd, bytes, offset, length, position, done) => {
    const active = fs.fstatSync(fd);
    if (active.dev === target.dev && active.ino === target.ino) {
      hits++;
      if (hits === 1) return writeBuffer(fd, bytes, offset, 8, position, done);
      if (failRemainder) {
        done(Object.assign(new Error("injected disk full"), { code: "ENOSPC" }), 0, bytes);
        return;
      }
    }
    writeBuffer(fd, bytes, offset, length, position, done);
  }) as Write as typeof fs.write;
  syncBuiltinESMExports();
  try {
    await use();
    assert.ok(hits >= 2, `write continued after eight bytes in ${file}`);
  } finally {
    fs.write = write;
    syncBuiltinESMExports();
  }
}

test("mailbox delivery completes known short writes and withholds receipts on a full disk", async (t) => {
  const home = tmpHome();
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const d = await startDaemon(home);
  const c = await client(d);
  const file = path.join(meshTransactionsDir(home), "changes-1.jsonl");
  try {
    const { threadId, turnId } = await startThread(c, "/fake say hello", { agents: "allow" });
    await c.request("thread/subscribe", { threadId, epoch: 1, afterSeq: 0 });
    await waitTurnDone(c, threadId, turnId);
    const message = { id: "short", from: "other/remote", to: d.mesh.addressOf(threadId), kind: "message",
      text: "/fake say accepted", sentAt: new Date().toISOString(), seq: 1 };
    await withAsyncWriteFault(file, false, async () => {
      const result = await c.request<{ receipt: { status: string } }>("mesh/deliver", { message });
      assert.equal(result.receipt.status, "delivered");
    });
    await withAsyncWriteFault(file, true, async () => {
      await assert.rejects(c.request("mesh/deliver", { message: { ...message, id: "partial", seq: 2 } }), /injected disk full/);
      const partial = fs.readFileSync(file);
      await assert.rejects(c.request("mesh/deliver", { message: { ...message, id: "later", seq: 3 } }), /injected disk full/);
      assert.deepEqual(fs.readFileSync(file), partial);
    });
  } finally {
    await c.close();
    await d.stop("test");
  }
  assert.match(readLoadReport(home), /daemon stop seal: unverified/);
  const recovered = await startDaemon(home);
  try {
    assert.ok(recovered.mesh.store.get("short"));
    assert.equal(recovered.mesh.store.get("partial"), undefined);
    assert.equal(recovered.mesh.store.get("later"), undefined);
  } finally {
    await recovered.stop("test");
  }
});

test("failed atomic replacements preserve their original", async (t) => {
  const home = tmpHome();
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const snapshot = path.join(home, "snapshot.json");
  writeAtomic(snapshot, '{"previous":true}\n');
  await withWriteFault(snapshot, true, async () => {
    assert.throws(() => writeAtomic(snapshot, '{"published":true}\n'), { code: "ENOSPC" });
    assert.deepEqual(fs.readdirSync(home), ["snapshot.json"]);
    assert.equal(fs.readFileSync(snapshot, "utf8"), '{"previous":true}\n');
  }, true);
});

test("a mailbox constructor waits for its directory barrier on creation and after rotation", (t) => {
  const home = tmpHome();
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const directory = path.join(home, "mesh");
  const log = path.join(directory, "messages.jsonl");
  if (process.platform === "win32") return t.skip("Node cannot fsync directories on Windows");
  const sync = fs.fsyncSync;
  const rejectDirectoryBarrier = () => {
    fs.fsyncSync = (fd: number) => {
      const target = fs.statSync(directory);
      const current = fs.fstatSync(fd);
      if (target.dev === current.dev && target.ino === current.ino) throw Object.assign(new Error("injected directory barrier"), { code: "EIO" });
      sync(fd);
    };
    syncBuiltinESMExports();
    try {
      assert.throws(() => new MeshStore(home), /injected directory barrier/);
    } finally {
      fs.fsyncSync = sync;
      syncBuiltinESMExports();
    }
  };
  rejectDirectoryBarrier();
  const created = new MeshStore(home);
  try {
    put(created, "first");
  } finally {
    created.close();
  }
  fs.appendFileSync(log, `${JSON.stringify({ op: "upd", id: "first", patch: { inState: "consumed" } })}\n`.repeat(1_004));
  const original = fs.statSync(log).ino;
  rejectDirectoryBarrier();
  assert.notEqual(fs.statSync(log).ino, original);
  const rotated = new MeshStore(home);
  try {
    assert.equal(rotated.get("first")?.inState, "consumed");
    put(rotated, "second");
    assert.equal(rotated.get("second")?.message.seq, 2);
  } finally {
    rotated.close();
  }
});

test("existing recovery files are never treated as missing after EIO or corruption", async (t) => {
  const home = tmpHome();
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const first = await startDaemon(home);
  const connection = await client(first);
  let id: string;
  try {
    id = (await startThread(connection, "/fake say hello")).threadId;
  } finally {
    await connection.close();
    await first.stop("test");
  }
  const thread = path.join(home, "threads", threadDirName(id));
  const journal = path.join(thread, "journal");
  const state = path.join(home, "state.json");
  const meta = path.join(journal, "meta.json");
  const fallback = path.join(journal, "events.append.jsonl");
  const cursors = path.join(journal, "acks.json");
  const snapshot = path.join(meshTransactionsDir(home), "snapshot.jsonl");
  const anchor = fs.readFileSync(state);
  const journalAnchor = fs.readFileSync(meta);
  const withoutCursors = JSON.parse(journalAnchor.toString("utf8"));
  delete withoutCursors.acks;
  fs.writeFileSync(fallback, "");
  fs.writeFileSync(cursors, JSON.stringify({ epoch: withoutCursors.epoch, acks: {} }));
  fs.writeFileSync(path.join(thread, "queue.json"), "[]\n");
  fs.writeFileSync(path.join(thread, "requests.json"), "[]\n");
  fs.writeFileSync(path.join(home, "forgotten.json"), "{}\n");
  const extra = {
    "projects.json": { projects: [] },
    "instances.json": { instances: [] },
    "discovery.json": { caps: {} },
    "keep.json": { threadIds: [] },
    "folder-trust.json": { folders: {} },
    "model-best-use.json": {},
    "dialogs/channel-test.json": { channelId: "channel-test", name: "test" },
    "dialogs/dialog-test.json": { channelId: "channel-test", result: { requestId: "finished", outcome: "cancelled" } },
  };
  for (const [file, contents] of Object.entries(extra)) fs.writeFileSync(path.join(home, file), JSON.stringify(contents));
  for (const file of [state, snapshot, path.join(home, "ops.jsonl"), path.join(home, "forgotten.json"),
    ...Object.keys(extra).map((file) => path.join(home, file)),
    ...["thread.json", "runtime.json", "requests.json", "queue.json"].map((name) => path.join(thread, name)),
    meta, path.join(journal, "events.jsonl"), fallback, cursors]) {
    await t.test(path.relative(home, file), async () => {
      fs.writeFileSync(state, anchor);
      fs.writeFileSync(meta, file === cursors ? JSON.stringify(withoutCursors) : journalAnchor);
      // Serving the verified prefix for a blocked pending-work ledger can seal away
      // the empty fallback. Recreate the fixture inode before faulting that file.
      if (file === fallback && !fs.existsSync(file)) fs.writeFileSync(file, "");
      const good = fs.readFileSync(file);
      const ledger = path.basename(file);
      const check = async () => {
        let started: Awaited<ReturnType<typeof startDaemon>> | undefined;
        try {
          if (ledger === "requests.json" || ledger === "queue.json") {
            started = await startDaemon(home, { noSocket: true });
            const rt = started.core.thread(id)!;
            assert.equal(ledger === "requests.json" ? rt.requestLedgerUnknown : rt.queueLedgerUnknown, true);
          } else {
            await assert.rejects(async () => { started = await startDaemon(home, { noSocket: true }); },
              (error: Error) => error.message.includes(file));
          }
        } finally {
          await started?.stop("verify recovery read fault");
        }
        assert.match(readLoadReport(home), ledger === "requests.json" || ledger === "queue.json"
          ? /repair the pending-work recovery segments/ : /startup error: cannot recover/);
      };
      await withReadFault(file, "EIO", async () => {
        await check();
      });
      assert.deepEqual(fs.readFileSync(file), good);
      fs.writeFileSync(state, anchor);
      fs.writeFileSync(file, "{ invalid\n");
      await check();
      assert.equal(fs.readFileSync(file, "utf8"), "{ invalid\n");
      fs.writeFileSync(file, good);
    });
  }
});

test("a closed transport still holds the home until the writer releases it", async (t) => {
  const home = tmpHome();
  const run = path.join(home, "run");
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const endpoint = socketPathFor(home, {});
  const ignore = (socket: import("node:net").Socket) => socket.destroy();
  const first = await listenExclusive(endpoint, run, ignore, 0);
  try {
    await new Promise<void>((resolve) => first.server.close(() => resolve()));
    const alternate = socketPathFor(home, { HIRD_SOCKET: process.platform === "win32" ? `${endpoint}-next` : path.join(run, "next.sock") });
    await assert.rejects(listenExclusive(alternate, run, ignore, 0), WriterBusy);
  } finally {
    await first.release();
  }
  // A left-behind claim-aware PID may still refer to a live, unrelated process.
  // Holding the kernel claim proves that the previous owner has released the state.
  assert.equal(Number(fs.readFileSync(path.join(run, "hirdd.pid"), "utf8")), process.pid);
  const next = await listenExclusive(endpoint, run, ignore, 0);
  try {
    assert.equal(next.server.listening, true);
  } finally {
    await new Promise<void>((resolve) => next.server.close(() => resolve()));
    await next.release();
  }
});

test("an uncertain legacy PID inspection refuses the home without touching its owner", async (t) => {
  const home = tmpHome();
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const run = path.join(home, "run");
  fs.mkdirSync(run);
  const pid = path.join(run, "hirdd.pid");
  fs.writeFileSync(pid, `${process.pid}\n`);
  const endpoint = socketPathFor(home, {});
  const kill = process.kill;
  process.kill = ((n: number, signal?: number | NodeJS.Signals) => {
    if (n === process.pid && signal === 0) throw Object.assign(new Error("legacy PID inspection EIO"), { code: "EIO" });
    return kill(n, signal);
  }) as typeof process.kill;
  try {
    await assert.rejects(listenExclusive(endpoint, run, (socket) => socket.destroy(), 0), /cannot verify.*legacy PID inspection EIO/);
    assert.equal(fs.readFileSync(pid, "utf8"), `${process.pid}\n`);
    assert.equal(fs.existsSync(path.join(run, "owner.json")), false);
  } finally {
    process.kill = kill;
  }
});

test("a legacy handover outlives the base wait and keeps the startup lock free", async (t) => {
  const home = tmpHome();
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const run = path.join(home, "run");
  const pid = path.join(run, "hirdd.pid");
  const endpoint = socketPathFor(home, {});
  const ignore = (socket: import("node:net").Socket) => socket.destroy();
  fs.mkdirSync(run);
  // The old listener is gone, but the predecessor still pins the journal files.
  fs.writeFileSync(pid, `${process.pid}\n`);

  await assert.rejects(listenExclusive(endpoint, run, ignore, 10, undefined, 60), /has not finished stopping/);
  assert.equal(fs.readFileSync(pid, "utf8").trim(), String(process.pid));

  let waiting = false;
  const incoming = listenExclusive(endpoint, run, ignore, 10, undefined, 5000, () => {
    waiting = true;
  });
  await until(() => waiting, "the successor reports a live legacy writer");
  await new Promise((resolve) => setTimeout(resolve, 100));
  assert.equal(fs.existsSync(path.join(run, "startup.lock")), false);
  assert.equal(fs.existsSync(path.join(run, "owner.json")), false);
  // Legacy hirdd removes the PID only after its final write, even if the process lingers.
  fs.unlinkSync(pid);
  const next = await incoming;
  try {
    assert.equal(next.server.listening, true);
  } finally {
    await new Promise<void>((resolve) => next.server.close(() => resolve()));
    await next.release();
  }
});

test("a claim-aware predecessor can drain sessions before reporting journal progress", async (t) => {
  const home = tmpHome();
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const run = path.join(home, "run");
  const endpoint = socketPathFor(home, {});
  const ignore = (socket: import("node:net").Socket) => socket.destroy();
  const first = await listenExclusive(endpoint, run, ignore, 0);
  try {
    await new Promise<void>((resolve) => first.server.close(() => resolve()));
    let waiting = false;
    const incoming = listenExclusive(endpoint, run, ignore, 10, undefined, 5000, () => { waiting = true; });
    await until(() => waiting, "the successor reports the live claim owner");
    await new Promise((resolve) => setTimeout(resolve, 100));
    assert.equal(fs.existsSync(path.join(run, "startup.lock")), false);
    await first.release();
    const next = await incoming;
    try {
      assert.equal(next.server.listening, true);
    } finally {
      await new Promise<void>((resolve) => next.server.close(() => resolve()));
      await next.release();
    }
  } finally {
    if (first.server.listening) await new Promise<void>((resolve) => first.server.close(() => resolve()));
    await first.release();
  }
});

test("a successor waits for a reported inherited seal and refuses with progress if its bound expires", async (t) => {
  const home = tmpHome();
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const run = path.join(home, "run");
  const endpoint = socketPathFor(home, {});
  const ignore = (socket: import("node:net").Socket) => socket.destroy();
  const first = await listenExclusive(endpoint, run, ignore, 0);
  try {
    await new Promise<void>((resolve) => first.server.close(() => resolve()));
    first.reportSealing({ done: 1, total: 4 });
    await assert.rejects(listenExclusive(endpoint, run, ignore, 10, undefined, 60), (error: unknown) => {
      return error instanceof SealBusy && /one-time upgrade seal, 1 of 4 journals; connect again in a moment/.test(error.message);
    });
    const progress = gate();
    const incoming = listenExclusive(endpoint, run, ignore, 10, (report) => {
      assert.deepEqual(report, { done: 1, total: 4 });
      progress.resolve();
    }, 5000);
    await Promise.race([progress.promise, incoming.then(() => assert.fail("the predecessor still holds the claim"))]);
    await first.release();
    const next = await incoming;
    try {
      assert.equal(next.server.listening, true);
    } finally {
      await new Promise<void>((resolve) => next.server.close(() => resolve()));
      await next.release();
    }
  } finally {
    if (first.server.listening) await new Promise<void>((resolve) => first.server.close(() => resolve()));
    await first.release();
  }
});
