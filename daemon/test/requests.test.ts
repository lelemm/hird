// The "Requests" row of the test strategy: approvals and questions, every request state, and
// secret answers.

import { test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import { createHash } from "node:crypto";
import { syncBuiltinESMExports } from "node:module";
import { execFile } from "node:child_process";
import * as path from "node:path";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";
import { client, fakeOf, FAKE, opId, readAll, sleep, startDaemon, startThread, tmpHome, until, waitTurnDone, RpcFailure, TestClient, text } from "./helpers.js";
import type { Item, RequestResponse, ThreadLookupResult, ThreadReadResult, ThreadSubscribeResult, ThreadSyncResult } from "../src/protocol/generated/types.js";
import { incomingBytes, Persistence } from "../src/util/persist.js";

function requests(items: Item[]): any[] {
  return items.filter((i) => i.kind === "request");
}

test("queued provider questions keep their store across a confirmed rebind", async (t) => {
  const home = tmpHome();
  const daemon = await startDaemon(home);
  const sender = await client(daemon);
  const open = fs.promises.open;
  let release!: () => void;
  const proceed = new Promise<void>(resolve => { release = resolve; });
  t.after(async () => {
    release();
    fs.promises.open = open;
    await sender.close();
    await daemon.stop("test");
    fs.rmSync(home, { recursive: true, force: true });
  });
  const { threadId, turnId } = await startThread(sender, "/fake say ready");
  await sender.request("thread/subscribe", { threadId, epoch: 1, afterSeq: 0 });
  await waitTurnDone(sender, threadId, turnId);
  const rt = daemon.core.thread(threadId)!;
  const { native, storeKey } = rt.record;
  assert.ok(storeKey);
  const beforeRebind = fakeOf(daemon);
  let held = false;
  let reached!: () => void;
  const fsync = new Promise<void>(resolve => { reached = resolve; });
  fs.promises.open = async (...args) => {
    const handle = await open(...args);
    if (!held && String(args[0]).startsWith(path.join(rt.dir, "requests.json.tmp-"))) {
      held = true;
      const sync = handle.sync.bind(handle);
      handle.sync = async () => { reached(); await proceed; await sync(); };
    }
    return handle;
  };
  const question = (requestId: string) => new Promise<void>((resolve, reject) => beforeRebind.events.emit({
    type: "requestRaised", thread: native, turnId: "native-turn", requestId, blocking: true,
    request: { requestKind: "question", questions: [{ id: "q", text: requestId }] },
    persisted: error => error ? reject(error) : resolve(),
  }));
  const first = question("First store A question");
  void first.catch(() => {});
  await fsync;
  const both = Promise.all([first, question("Second store A question")]);
  void both.catch(() => {});
  try {
    await sender.request("providerInstance/update", {
      opId: opId(), id: FAKE, env: { FAKE_STORE: path.join(home, "store-b") }, confirmStoreChange: true,
    });
    assert.notEqual(daemon.core.registry.get(FAKE)?.descriptor.store.key, storeKey);
    assert.notEqual(fakeOf(daemon), beforeRebind);
  } finally {
    release();
  }
  await both;
  const expected = ["First store A question", "Second store A question"];
  assert.deepEqual([...rt.requests.keys()], expected);
  const pages = await readAll(sender, threadId);
  assert.deepEqual(requests(pages.flatMap(page => page.items)).map(item => item.requestId).sort(), expected);
  assert.equal(daemon.core.threadByNative(FAKE, native), undefined);
});

for (const testCase of [
  ["none", false], ["none", true], ["position", false], ["text", false],
  ["valid-but-different text", false], ["invalid JSON", false], ["text", true],
  ["missing", false, true], ["unreadable", false, true], ["position", false, true],
] as const) {
  const [fault, blockLedger, legacyLedger] = testCase;
  test(`a trimmed question survives reopen (checkpoint ${fault}, ledger ${legacyLedger ? "legacy" : blockLedger ? "unreadable" : "readable"})`, async (t) => {
    const home = tmpHome();
    let daemon = await startDaemon(home);
    let sender = await client(daemon);
    const featureReader = async () => {
      const reader = await TestClient.connect(daemon.socketPath);
      const hello = await reader.initialize("c_trim_reader", "test-host", false, ["requestDismiss"]);
      assert.ok(hello.features.includes("requestDismiss"));
      return reader;
    };
    let fresh = await featureReader();
    const readFile = fs.readFileSync;
    t.after(async () => {
      fs.readFileSync = readFile;
      syncBuiltinESMExports();
      await fresh.close();
      await sender.close();
      await daemon.stop("test");
      fs.rmSync(home, { recursive: true, force: true });
    });
    const question = "Keep the pending question?";
    const { threadId, turnId } = await startThread(sender, `/fake ask ${question} | Yes | No`);
    const rt = daemon.core.thread(threadId)!;
    const request = await until(() => [...rt.requests.values()].find(r => r.state === "pending"));
    const journal = rt.journal!;
    const opening = journal.entries().find(({ event }) => event.type === "itemStarted" && event.item.id === request.itemId);
    assert.ok(opening?.event.type === "itemStarted");
    const original = opening.event.item;
    assert.equal(original.kind, "request");
    const { dismissible, dismissStopsTurn, ...legacyOriginal } = original;
    assert.equal(dismissible, false);
    assert.equal(dismissStopsTurn, undefined);
    assert.equal(rt.activeTurn, turnId);
    assert.equal(rt.projection, null);
    if (legacyLedger) {
      const bodyless = { ...request };
      delete bodyless.raised;
      await rt.saveRequests(bodyless);
      delete request.raised;
    }
    for (let i = 0; i < 18; i++) {
      const item: Item = { kind: "agentMessage", id: `post-question-${i}`, status: "completed", turnId, text: "x".repeat(512 * 1024) };
      await new Promise<void>((resolve, reject) => fakeOf(daemon).events.emit({
        type: "itemCompleted", thread: rt.record.native, item, persisted: error => error ? reject(error) : resolve(),
      }));
    }
    await journal.drain();
    await until(() => journal.trimmedThrough >= opening.seq);
    assert.ok(!journal.entries().some(({ seq }) => seq === opening.seq));
    assert.equal(rt.activeTurn, turnId);
    const checkCard = async () => {
      const legacy = (await readAll(sender, threadId)).flatMap(page => page.items);
      assert.deepEqual(legacy.filter(item => item.id === request.itemId), [legacyOriginal]);
      const all = (await readAll(fresh, threadId)).flatMap(page => page.items);
      assert.deepEqual(all.filter(item => item.id === request.itemId), [original]);
      const latest = await fresh.request<ThreadReadResult>("thread/read", { threadId, maxItems: 1 });
      assert.deepEqual([...latest.items, ...(latest.requiredItems ?? [])].filter(item => item.id === request.itemId), [original]);
      const { changed } = await fresh.request<ThreadSyncResult>("thread/sync", {});
      assert.equal(changed?.find(row => row.id === threadId)?.state, "needsAttention");
    };
    await checkCard();

    await fresh.close();
    await sender.close();
    await daemon.stop("reopen trimmed journal");
    const checkpoint = path.join(journal.dir, "requests.checkpoint.json");
    if (fault === "invalid JSON") fs.writeFileSync(checkpoint, "{");
    else if (fault === "missing") fs.unlinkSync(checkpoint);
    else if (fault !== "none" && fault !== "unreadable") {
      const saved = JSON.parse(fs.readFileSync(checkpoint, "utf8"));
      const entry = saved[request.itemId];
      if (fault === "position") entry.seq = 0;
      else entry.item.questions[0].text = "Wrong text from checkpoint";
      if (fault === "valid-but-different text") {
        entry.checksum = createHash("sha256").update(JSON.stringify([entry.seq, entry.item])).digest("hex");
      }
      fs.writeFileSync(checkpoint, JSON.stringify(saved));
    }
    if (blockLedger || fault === "unreadable") {
      const file = blockLedger ? path.join(rt.dir, "requests.json") : checkpoint;
      fs.readFileSync = ((...args: Parameters<typeof readFile>) => {
        if (args[0] === file) throw Object.assign(new Error("fixture: unavailable request ledger"), { code: "EACCES" });
        return readFile(...args);
      }) as typeof readFile;
      syncBuiltinESMExports();
    }
    daemon = await startDaemon(home, { env: { HIRD_FAKE_PROVIDER: "0", HIRD_CODEX_PROVIDER: "0", HIRD_CLAUDE_PROVIDER: "0" } });
    sender = await client(daemon);
    fresh = await featureReader();
    assert.equal(daemon.core.thread(threadId)?.requestLedgerUnknown, blockLedger);
    if (legacyLedger || (fault !== "none" && blockLedger)) {
      const history = (await readAll(fresh, threadId)).flatMap(page => page.items);
      if (!legacyLedger) assert.ok(!history.some(item => item.id === request.itemId));
      assert.ok(!JSON.stringify(history).includes("Wrong text from checkpoint"));
      const marker = history.find(item => item.kind === "request" && item.state === "unknown");
      assert.ok(marker?.kind === "request");
      if (legacyLedger) {
        assert.equal(marker.id, request.itemId);
        assert.equal(marker.requestId, request.requestId);
      }
      assert.match(JSON.stringify(marker), /could not read this saved request/);
      const latest = await fresh.request<ThreadReadResult>("thread/read", { threadId, maxItems: 1 });
      assert.ok(latest.requiredItems?.some(item => item.id === marker.id));
      const { changed } = await fresh.request<ThreadSyncResult>("thread/sync", {});
      assert.equal(changed?.find(row => row.id === threadId)?.state, "needsAttention");
    } else await checkCard();
    if (blockLedger || legacyLedger) {
      await assert.rejects(sender.request("request/respond", { opId: opId(), threadId, requestId: request.requestId,
        response: { requestKind: "question", answers: {} } }), { code: "pending_work_unknown" });
    }
  });
}

test("a raised request crosses both files before it is visible or answerable", async (t) => {
  const home = tmpHome();
  const image = tmpHome();
  t.after(() => {
    fs.rmSync(home, { recursive: true, force: true });
    fs.rmSync(image, { recursive: true, force: true });
  });
  const daemon = await startDaemon(home);
  const c = await client(daemon);
  let release!: () => void;
  const held = new Promise<void>((finish) => { release = finish; });
  const sync = Persistence.prototype.syncOpenFile;
  let copyReady = false;
  let threadId = "";
  try {
    const started = await startThread(c, "/fake say ready");
    threadId = started.threadId;
    await c.request("thread/subscribe", { threadId, epoch: 1, afterSeq: 0 });
    await waitTurnDone(c, threadId, started.turnId);
    const rt = daemon.core.thread(threadId)!;
    await until(() => !rt.activeTurn);
    await rt.journal!.drain();
    const events = path.join(rt.journal!.dir, "events.jsonl");
    const durableEvents = fs.readFileSync(events);
    const requestId = "held-durability";
    let heldOnce = false;
    Persistence.prototype.syncOpenFile = async function(fd, kind, directory) {
      if (!heldOnce && kind === "journal/events.jsonl") {
        const opened = fs.fstatSync(fd);
        const owner = fs.statSync(events, { throwIfNoEntry: false });
        // The finishing turn can also sync this journal. Hold the request's own batch.
        if (owner && opened.ino === owner.ino && opened.dev === owner.dev &&
            fs.readFileSync(events, "utf8").includes(`"id":"request:${requestId}"`)) {
          heldOnce = true;
          await held;
        }
      }
      return sync.call(this, fd, kind, directory);
    };

    const eventsBefore = rt.journal!.headSeq;
    const fake = fakeOf(daemon);
    fake.events.emit({ type: "requestRaised", thread: rt.record.native, requestId, turnId: started.turnId,
      request: { requestKind: "question", questions: [{ id: "q", text: "Continue?", options: [] }] } });
    await until(() => heldOnce, "the raised request to reach its journal barrier");
    assert.match(fs.readFileSync(path.join(rt.dir, "requests.json"), "utf8"), /held-durability/);
    assert.equal(rt.requests.has(requestId), false);
    assert.equal(rt.journal!.headSeq, eventsBefore);
    assert.equal(daemon.busy().pendingRequests, 0);
    fake.events.emit({ type: "itemCompleted", thread: rt.record.native,
      item: { id: "after-question", turnId: started.turnId, status: "completed", kind: "agentMessage", text: "Later output" } });
    assert.equal(rt.journal!.headSeq, eventsBefore);
    await assert.rejects(c.request("request/respond", { opId: opId(), threadId, requestId,
      response: { requestKind: "question", answers: {} } }), (error: RpcFailure) => error.code === "request_not_found");
    await c.request("ping");
    let snapshotReturned = false;
    const snapshot = c.request("thread/read", { threadId }).then((view) => { snapshotReturned = true; return view; });
    await c.request("ping");
    assert.equal(snapshotReturned, false);

    fs.cpSync(home, image, { recursive: true, filter: (source) => source !== path.join(home, "run") });
    fs.writeFileSync(path.join(image, path.relative(home, events)), durableEvents);
    copyReady = true;
    release();
    const visible = await snapshot;
    assert.equal(requests(visible.items).find((item) => item.requestId === requestId)?.state, "pending");
    const rows = rt.journal!.entries();
    assert.ok(rows.findIndex(({ event }) => event.type === "itemStarted" && event.item.id === `request:${requestId}`) <
      rows.findIndex(({ event }) => event.type === "itemCompleted" && event.item.id === "after-question"));
  } finally {
    release();
    Persistence.prototype.syncOpenFile = sync;
    await c.close();
    await daemon.stop("test cleanup");
  }
  assert.equal(copyReady, true);
  const recovered = await startDaemon(image);
  const retry = await client(recovered);
  try {
    const result = requests((await readAll(retry, threadId)).flatMap((page) => page.items));
    assert.ok(result.some((item) => item.requestId === "held-durability" && item.questions[0].text === "Continue?"));
  } finally {
    await retry.close();
    await recovered.stop("test cleanup");
  }
});

test("lookup, sync, subscription and mesh observers share the head behind a manual answer barrier", async (t) => {
  const home = tmpHome();
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const d = await startDaemon(home);
  const c = await client(d);
  const other = await client(d, "c_observer");
  const sync = Persistence.prototype.syncOpenFile;
  let release!: () => void;
  const held = new Promise<void>((resolve) => { release = resolve; });
  let enter!: () => void;
  const entered = new Promise<void>((resolve) => { enter = resolve; });
  try {
    const { threadId, turnId } = await startThread(c, "/fake say previous preview");
    const rt = d.core.thread(threadId)!;
    await until(() => !rt.activeTurn);
    const fake = fakeOf(d);
    const native = rt.record.native;
    const journal = rt.journal!;
    const log = path.join(journal.dir, "events.jsonl");
    const requestId = "held-answer";
    fake.respond = async () => {};
    fake.events.emit({ type: "requestRaised", thread: native, turnId, requestId,
      request: { requestKind: "question", questions: [{ id: "q", text: "Continue?", options: [] }] } });
    await until(() => rt.requests.has(requestId));
    const head = journal.headSeq;
    const before = d.core.summaryOf(rt);
    const beforeContext = rt.context;
    await c.request("thread/subscribe", { threadId, epoch: journal.epoch, afterSeq: head });
    let intercepted = false;
    Persistence.prototype.syncOpenFile = async function(fd, kind, directory) {
      const opened = fs.fstatSync(fd);
      const owner = fs.statSync(log);
      if (!intercepted && opened.ino === owner.ino && opened.dev === owner.dev &&
          fs.readFileSync(log, "utf8").includes(`"requestId":"${requestId}","state":"submitted"`)) {
        intercepted = true;
        enter();
        await held;
      }
      return sync.call(this, fd, kind, directory);
    };
    const answer = c.request("request/respond", { opId: opId(), threadId, requestId,
      response: { requestKind: "question", answers: {} } });
    await Promise.race([entered, answer.then(() => { throw new Error("the answer bypassed the held journal"); })]);
    const future = "ordinary item following the held answer";
    const observeItem = d.mesh.itemCompleted.bind(d.mesh);
    let meshSawItem = false;
    d.mesh.itemCompleted = (thread, item) => {
      if (item.id === "future-message") meshSawItem = true;
      observeItem(thread, item);
    };
    fake.events.emit({ type: "itemCompleted", thread: native,
      item: { id: "future-message", turnId, status: "completed", kind: "agentMessage", text: future } });
    fake.events.emit({ type: "runningCommands", thread: native,
      commands: [{ id: "future-command", command: "fixture", observedAt: new Date().toISOString(), canStop: false }] });
    fake.events.emit({ type: "usageUpdated", thread: native, context: { used: 123, window: 456 } });
    const roster = await other.request<ThreadSyncResult>("thread/sync", {});
    const listed = roster.changed?.find((row) => row.id === threadId);
    const lookedUp = await other.request<ThreadLookupResult>("thread/lookup", { id: threadId });
    const subscribed = await other.request<ThreadSubscribeResult>("thread/subscribe", { threadId, epoch: journal.epoch, afterSeq: head });
    assert.ok(listed);
    assert.equal(listed.preview, before.preview);
    assert.equal(listed.state, "needsAttention");
    assert.equal(listed.runningCommands, undefined);
    assert.equal(lookedUp.threads?.[0]?.preview, before.preview);
    assert.deepEqual(subscribed.context ?? null, beforeContext);
    assert.equal(subscribed.headSeq, head);
    assert.equal(meshSawItem, false);
    assert.ok(!c.events(threadId).some(({ event }) => event.type === "itemCompleted" && event.item.id === "future-message"));
    release();
    await answer;
    await until(() => meshSawItem && d.core.index.get(threadId)?.summary.preview === future, "committed preview and mesh item");
    // A read serves what is journaled; provider events still being handled follow it live
    // (`open-thread-slow-disk`), so wait for the usage event to be committed.
    await until(() => rt.context?.used === 123, "committed usage");
    const snapshot = await other.request("thread/read", { threadId });
    assert.equal(snapshot.context.used, 123);
    assert.ok(snapshot.items.some((item: Item) => item.id === "future-message"));
  } finally {
    release();
    Persistence.prototype.syncOpenFile = sync;
    await c.close();
    await other.close();
    await d.stop("test cleanup");
  }
});

test("a held journal accounts for provider backpressure and survives a full writer queue", async (t) => {
  const home = tmpHome();
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const d = await startDaemon(home);
  const c = await client(d);
  const sync = Persistence.prototype.syncOpenFile;
  const disk = (d.core as unknown as { opts: { persistence: Persistence } }).opts.persistence;
  const inputLimit = 256 * 1024;
  Object.defineProperty(disk, "maxInputBytes", { value: inputLimit });
  let filled = 0;
  let inputFill = 0;
  let release!: () => void;
  const held = new Promise<void>((resolve) => { release = resolve; });
  let enter!: () => void;
  const entered = new Promise<void>((resolve) => { enter = resolve; });
  let producer: Promise<void> | undefined;
  try {
    const { threadId, turnId } = await startThread(c, "/fake say ready");
    const second = await startThread(c, "/fake say second");
    const rt = d.core.thread(threadId)!;
    const other = d.core.thread(second.threadId)!;
    await until(() => !rt.activeTurn && !other.activeTurn);
    const native = rt.record.native;
    const provider = fakeOf(d);
    provider.respond = async () => {};
    const requestId = "held-capacity";
    const question = { requestKind: "question", questions: [{ id: "q", text: "Continue?", options: [] }] } as const;
    const questionEvent = (id: string) => ({ type: "requestRaised" as const, thread: native, turnId, requestId: id,
      request: { ...question, questions: [...question.questions].map((q) => ({ ...q, options: [] })) } });
    assert.equal(provider.events.emit(questionEvent(requestId)), true);
    await until(() => rt.requests.has(requestId));
    const journal = rt.journal!;
    const log = path.join(journal.dir, "events.jsonl");
    const head = journal.headSeq;
    let intercepted = false;
    Persistence.prototype.syncOpenFile = async function(fd, kind, directory) {
      const opened = fs.fstatSync(fd);
      const inode = fs.statSync(log);
      if (!intercepted && kind === "journal/events.jsonl" && opened.ino === inode.ino && opened.dev === inode.dev) {
        intercepted = true;
        enter();
        await held;
      }
      return sync.call(this, fd, kind, directory);
    };
    const answer = c.request("request/respond", { opId: opId(), threadId, requestId,
      response: { requestKind: "question", answers: {} } });
    await Promise.race([entered, answer.then(() => { throw new Error("the answer bypassed the held journal"); })]);
    const writer = disk as unknown as { maxPendingBytes: number; bytes: number };
    filled = writer.maxPendingBytes - writer.bytes - 128;
    assert.ok(disk.reserve(filled));

    assert.equal(provider.events.emit({ type: "itemDelta", thread: native, itemId: "timer-delta", field: "text", delta: "small timer input" }), true);
    await until(() => fs.readFileSync(log, "utf8").includes("small timer input"), "coalescing timer to admit its delta");
    assert.equal(journal.headSeq, head);
    await c.request("ping");

    const exactText = { type: "itemCompleted" as const, thread: native, item: {
      id: "exact-limit-text", turnId, kind: "agentMessage" as const, status: "completed" as const, text: "accepted at the input limit",
    } };
    const exactQuestion = { ...questionEvent("exact-limit-question"), thread: other.record.native, turnId: second.turnId };
    inputFill = inputLimit - inputLimit / 8 - disk.inputLoad.queued - incomingBytes(exactText) - incomingBytes(exactQuestion);
    assert.ok(inputFill > 0 && disk.reserveInput(inputFill));
    assert.equal(provider.events.emit(exactText), true);
    assert.equal(provider.events.emit(exactQuestion), true);
    await until(() => other.requests.has("exact-limit-question"), "the second thread's request to commit while queues are full");
    assert.match(fs.readFileSync(path.join(other.dir, "requests.json"), "utf8"), /exact-limit-question/);
    assert.ok(fs.readFileSync(log, "utf8").includes("exact-limit-text"));
    assert.equal(journal.headSeq, head);
    disk.releaseInput(inputFill);
    inputFill = 0;

    assert.equal(provider.events.emit(questionEvent("next-question")), true);
    assert.equal(provider.events.emit({ type: "itemCompleted", thread: native, item: { id: "pressure-tool", turnId, kind: "toolCall", status: "completed", tool: "command", title: "fixture", output: "T".repeat(40000) } }), true);
    // Mesh delivery now waits for the same writer credit as the other stores.
    const mesh = c.call("mesh/deliver", { message: { id: "queued-under-pressure", from: "peer/origin", to: d.mesh.addressOf(threadId), kind: "notice", seq: 1, sentAt: new Date().toISOString(), text: "stored" } });

    const chunks = Array.from({ length: 2048 }, (_, index) => String(index).padEnd(1024, "x"));
    let produced = 0;
    producer = (async () => {
      for (const delta of chunks) {
        if (disk.inputIsSlow) await disk.waitForInput();
        assert.equal(provider.events.emit({ type: "itemDelta", thread: native, itemId: "firehose", field: "text", delta }), true);
        produced++;
      }
    })();
    await until(() => disk.inputIsSlow, "provider to pause for input credit");
    assert.ok(produced < chunks.length);
    assert.ok(disk.inputLoad.queued <= inputLimit);
    assert.match(JSON.stringify((await c.request("diagnostics/get")).sections), /storage input behind/);
    assert.equal(journal.headSeq, head);
    const oversized = "y".repeat(inputLimit);
    assert.equal(provider.events.emit({ type: "itemDelta", thread: native, itemId: "refused", field: "text", delta: oversized }), false);
    assert.ok(disk.inputLoad.queued <= inputLimit);

    disk.release(filled);
    filled = 0;
    release();
    const delivered = await mesh;
    assert.equal(delivered.type, "response");
    assert.ok((delivered.result as { receipt?: unknown }).receipt);
    await answer;
    await producer;
    await until(() => rt.requests.has("next-question") && journal.outputReference("pressure-tool")?.bytes === 40000, "admitted request and spool to commit");
    await until(() => disk.inputLoad.queued === 0, "all input credit to drain");
    const consumed = journal.entries().flatMap(({ event }) => event.type === "itemDelta" && event.itemId === "firehose" ? [event.delta] : []);
    assert.equal(consumed.join(""), chunks.join(""));
    assert.ok(journal.entries().some(({ event }) => event.type === "itemDelta" && event.itemId === "timer-delta"));
    assert.ok(journal.entries().some(({ event }) => event.type === "itemCompleted" && event.item.id === "exact-limit-text"));
    assert.equal(other.requests.get("exact-limit-question")?.state, "pending");
    assert.ok(d.mesh.store.get("queued-under-pressure"));
    assert.ok(disk.inputLoad.peak <= inputLimit);
  } finally {
    if (inputFill) disk.releaseInput(inputFill);
    if (filled) disk.release(filled);
    release();
    await producer?.catch(() => {});
    Persistence.prototype.syncOpenFile = sync;
    await c.close();
    await d.stop("test cleanup");
  }
});

function grepTree(dir: string, needle: string): string[] {
  const hits: string[] = [];
  const walk = (d: string) => {
    for (const e of fs.readdirSync(d, { withFileTypes: true })) {
      const p = path.join(d, e.name);
      if (e.isDirectory()) walk(p);
      else if (e.isFile() && fs.readFileSync(p).includes(needle)) hits.push(p);
    }
  };
  walk(dir);
  return hits;
}

test("an approval and a question asked while no client is attached are delivered on reconnect and answerable", async () => {
  const home = tmpHome();
  const daemon = await startDaemon(home);
  const a = await client(daemon, "c_host", "laptop");
  const { threadId, turnId } = await startThread(a, "/fake approve make deploy\n/fake ask Which fix do you want? | Patch decoder | Rewrite parser");
  await a.close();
  await until(() => daemon.busy().pendingRequests === 1, "the approval to be pending");
  await sleep(300);
  assert.equal(daemon.busy().pendingRequests, 1, "never answered or timed out by hirdd");

  const b = await client(daemon, "c_host", "laptop");
  const sync: any = await b.request("thread/sync", {});
  const summary = sync.changed.find((s: any) => s.id === threadId);
  assert.equal(summary.state, "needsAttention");
  assert.equal(summary.control, "mine", "the reconnecting client still drives its turn");
  const sub: any = await b.request("thread/subscribe", { threadId });
  assert.equal(sub.mode, "reset");
  assert.equal(sub.control, "mine");
  const pending = requests((await readAll(b, threadId)).flatMap((p) => p.items));
  assert.equal(pending.length, 1);
  assert.equal(pending[0].requestKind, "approval");
  assert.equal(pending[0].state, "pending");
  assert.deepEqual(pending[0].decisions.map((d: any) => d.id), ["allow", "allowSession", "deny"]);
  await b.request("request/respond", { opId: opId(), threadId, requestId: pending[0].requestId, response: { requestKind: "approval", decision: "allow" } });
  const states = () => b.events(threadId).filter((e) => e.event.type === "requestChanged").map((e) => (e.event as any).state);
  await until(() => states().includes("resolved"), "the approval to resolve");
  assert.deepEqual(states().slice(0, 2), ["submitted", "resolved"]);
  const { sections } = await b.request("diagnostics/get", {});
  const timings = sections.find((section: { title: string }) => section.title === "load").lines.join("\n");
  assert.match(timings, /approval dispatch to provider invocation: count=\d+/);
  assert.match(timings, /approval provider invocation to confirmation event: count=\d+/);
  const resolved = b.events(threadId).find((e) => (e.event as any).state === "resolved")!.event as any;
  assert.equal(resolved.resolution.by, "client");
  assert.equal(resolved.resolution.clientId, "c_host");
  assert.equal(resolved.resolution.clientHost, "laptop");
  // The question follows.
  const q = await b.waitEvent((e) => e.event.type === "itemStarted" && (e.event as any).item.requestKind === "question", "the question");
  const item = (q.event as any).item;
  assert.equal(item.questions[0].text, "Which fix do you want?");
  assert.deepEqual(item.questions[0].options.map((o: any) => o.label), ["Patch decoder", "Rewrite parser"]);
  await b.request("request/respond", { opId: opId(), threadId, requestId: item.requestId, response: { requestKind: "question", answers: { q1: { selected: ["Patch decoder"] } } } });
  await waitTurnDone(b, threadId, turnId);
  const final = (await readAll(b, threadId)).flatMap((p) => p.items);
  assert.ok(final.some((i) => i.kind === "agentMessage" && (i as any).text === "You chose: Patch decoder."));
  assert.ok(requests(final).every((r) => r.state === "resolved"), "the answers stay in the transcript");
  await b.close();
  await daemon.stop("test");
});

test("resolved elsewhere: someone else answered, and answering it now is request_not_pending", async () => {
  const home = tmpHome();
  const daemon = await startDaemon(home);
  const c = await client(daemon);
  const { threadId, turnId } = await startThread(c, "/fake resolve-elsewhere 150\n/fake approve rm -rf build");
  await c.request("thread/subscribe", { threadId, epoch: 1, afterSeq: 0 });
  const raised = await c.waitEvent((e) => e.event.type === "itemStarted" && (e.event as any).item.kind === "request", "request");
  const requestId = (raised.event as any).item.requestId;
  const done = await c.waitEvent((e) => (e.event as any).state === "resolved", "resolution");
  assert.equal((done.event as any).resolution.by, "elsewhere");
  await assert.rejects(
    c.request("request/respond", { opId: opId(), threadId, requestId, response: { requestKind: "approval", decision: "deny" } }),
    (e: RpcFailure) => e.code === "request_not_pending",
  );
  await waitTurnDone(c, threadId, turnId);
  await c.close();
  await daemon.stop("test");
});

test("resolved by another HIRD client (on a turn no client drives)", async () => {
  const home = tmpHome();
  const daemon = await startDaemon(home);
  const a = await client(daemon, "c_a", "host-a");
  const b = await client(daemon, "c_b", "host-b");
  const { threadId, turnId } = await startThread(a, "/fake say ready");
  await a.request("thread/subscribe", { threadId, epoch: 1, afterSeq: 0 });
  await waitTurnDone(a, threadId, turnId);
  // Agent-originated input (the mesh) starts a turn no client drives.
  const handle = daemon.core.enqueueAgentInput(threadId, { input: text("/fake approve make test") });
  const meshTurn = await handle.started;
  await b.request("thread/subscribe", { threadId, epoch: 1, afterSeq: 0 });
  const raised = await a.waitEvent((e) => e.event.type === "itemStarted" && (e.event as any).item.kind === "request", "request");
  const requestId = (raised.event as any).item.requestId;
  await b.request("request/respond", { opId: opId(), threadId, requestId, response: { requestKind: "approval", decision: "allow" } });
  const seenByA = await a.waitEvent((e) => (e.event as any).state === "resolved", "resolution at A");
  assert.equal((seenByA.event as any).resolution.by, "client");
  assert.equal((seenByA.event as any).resolution.clientId, "c_b", "A can tell another client answered");
  assert.equal((seenByA.event as any).resolution.clientHost, "host-b");
  await waitTurnDone(a, threadId, meshTurn);
  const started = a.events(threadId).find((e) => e.event.type === "turnStarted" && (e.event as any).turnId === meshTurn)!;
  assert.equal((started.event as any).origin, "mesh");
  await a.close();
  await b.close();
  await daemon.stop("test");
});

test("expired: the harness dropped it, or the turn was interrupted", async (t) => {
  const home = tmpHome();
  const daemon = await startDaemon(home);
  const c = await TestClient.connect(daemon.socketPath);
  await c.initialize("c_test", "test-host", false, ["requestDismiss"]);
  t.after(async () => {
    await c.close();
    await daemon.stop("test");
    fs.rmSync(home, { recursive: true, force: true });
  });
  const t1 = await startThread(c, "/fake expire 100\n/fake approve make deploy");
  await c.request("thread/subscribe", { threadId: t1.threadId, epoch: 1, afterSeq: 0 });
  await c.waitEvent((e) => e.threadId === t1.threadId && (e.event as any).state === "expired", "expiry by the harness");
  await waitTurnDone(c, t1.threadId, t1.turnId);
  const t2 = await startThread(c, "/fake ask Continue? | yes | no");
  await c.request("thread/subscribe", { threadId: t2.threadId, epoch: 1, afterSeq: 0 });
  await c.waitEvent((e) => e.threadId === t2.threadId && e.event.type === "itemStarted" && (e.event as any).item.kind === "request", "question");
  const rt = daemon.core.thread(t2.threadId)!;
  fakeOf(daemon).events.emit({ type: "requestRaised", thread: rt.record.native, turnId: t2.turnId,
    requestId: "interrupted-form", request: { requestKind: "form", message: "A form", schema: {} } });
  await until(() => rt.requests.has("interrupted-form"));
  await c.request("turn/interrupt", { threadId: t2.threadId, turnId: t2.turnId });
  const done = await waitTurnDone(c, t2.threadId, t2.turnId);
  assert.equal((done.event as any).status, "interrupted");
  const items = (await readAll(c, t2.threadId)).flatMap((p) => p.items);
  const q = requests(items).find(item => item.requestKind === "question");
  const form = requests(items).find(item => item.requestId === "interrupted-form");
  assert.equal(form?.state, "expired");
  assert.equal(form.dismissible, undefined);
  assert.equal(q.state, "expired");
  assert.equal(q.dismissible, undefined, "an expired question has no dismissal action");
  assert.equal(q.questions[0].text, "Continue?", "the question text remains in the transcript");
  assert.equal(daemon.busy().pendingRequests, 0);
  await until(async () => {
    const { changed } = await c.request<ThreadSyncResult>("thread/sync", {});
    const row = changed?.find(row => row.id === t2.threadId);
    return row && row.state !== "needsAttention";
  }, "the interrupted thread to leave Needs you");
  await assert.rejects(c.request("request/dismiss", { opId: opId(), threadId: t2.threadId, requestId: q.requestId }), { code: "request_not_pending" });
});

test("unknown: hirdd stopped between handing over an answer and its confirmation", async () => {
  const home = tmpHome();
  const daemon = await startDaemon(home);
  const c = await client(daemon);
  const { threadId } = await startThread(c, "/fake approve make deploy");
  await c.request("thread/subscribe", { threadId, epoch: 1, afterSeq: 0 });
  const raised = await c.waitEvent((e) => e.event.type === "itemStarted" && (e.event as any).item.kind === "request", "request");
  const requestId = (raised.event as any).item.requestId;
  const fake = fakeOf(daemon);
  let finishResponse!: () => void;
  fake.respond = () => new Promise<void>((resolve) => { finishResponse = resolve; });
  void c.call("request/respond", { opId: opId(), threadId, requestId, response: { requestKind: "approval", decision: "allow" } });
  await c.waitEvent((e) => (e.event as any).state === "submitted", "submitted");
  // The crash: state on disk as it is now.
  const crashed = tmpHome();
  fs.cpSync(home, crashed, { recursive: true, filter: (src) => src !== path.join(home, "run") });
  finishResponse();
  await c.close();
  await daemon.stop("test");
  const d2 = await startDaemon(crashed);
  const c2 = await client(d2);
  await c2.request("thread/subscribe", { threadId, epoch: 1, afterSeq: 0 });
  const items = (await readAll(c2, threadId)).flatMap((p) => p.items);
  const r = requests(items)[0];
  assert.equal(r.state, "unknown");
  await assert.rejects(
    c2.request("request/respond", { opId: opId(), threadId, requestId, response: { requestKind: "approval", decision: "allow" } }),
    (e: RpcFailure) => e.code === "request_not_pending",
    "never re-sent",
  );
  await c2.close();
  await d2.stop("test");
});

test("a secret answer reaches the harness but is never journaled or sent back in clear", async () => {
  const home = tmpHome();
  const daemon = await startDaemon(home);
  const c = await client(daemon);
  const { threadId, turnId } = await startThread(c, "/fake ask-secret Paste the deploy token");
  await c.request("thread/subscribe", { threadId, epoch: 1, afterSeq: 0 });
  const raised = await c.waitEvent((e) => e.event.type === "itemStarted" && (e.event as any).item.kind === "request", "question");
  const item = (raised.event as any).item;
  assert.equal(item.questions[0].secret, true);
  const SECRET = "hunter2-very-secret-token";
  await c.request("request/respond", { opId: opId(), threadId, requestId: item.requestId, response: { requestKind: "question", answers: { q1: { other: SECRET } } } });
  await waitTurnDone(c, threadId, turnId);
  const fake = fakeOf(daemon);
  assert.equal((fake.answers.at(-1)!.response as any).answers.q1.other, SECRET, "the harness got it");
  const resolved = c.events(threadId).find((e) => (e.event as any).state === "resolved")!.event as any;
  assert.deepEqual(resolved.resolution.answer.answers.q1, { redacted: true });
  const received = c.messages.map((m) => JSON.stringify(m)).join("\n");
  assert.ok(!received.includes(SECRET), "nothing the host received (and could cache) contains it");
  await c.close();
  await daemon.stop("test");
  // Nothing hirdd wrote under its home contains it.
  const hits = grepTree(home, SECRET);
  assert.deepEqual(hits, []);
});

for (const state of ["waiting", "ended", "secret"] as const) {
  test(`a question from a daemon crash stays pending with its native turn ${state}`, async (t) => {
    const home = tmpHome("hird-question-crash-");
    let close = async () => {};
    t.after(async () => {
      await close();
      fs.rmSync(home, { recursive: true, force: true });
    });
    const script = fileURLToPath(new URL("./fixtures/pending-question-crash.js", import.meta.url));
    await assert.rejects(promisify(execFile)(process.execPath, [script, home, state === "secret" ? "secret" : "ordinary"]), { code: 86 });
    const { threadId, requestId, native, turnId, storeDir, recordDir } = JSON.parse(
      fs.readFileSync(path.join(home, "question-crash.json"), "utf8"),
    ) as { threadId: string; requestId: string; native: string; turnId: string; storeDir: string; recordDir: string };
    assert.equal(JSON.parse(fs.readFileSync(path.join(recordDir, "thread.json"), "utf8")).standaloneDeleteIntent, undefined);
    if (state === "waiting") {
      fs.writeFileSync(path.join(storeDir, "survivors.json"), JSON.stringify([{ native, turnId }]));
    }
    const reopen = async () => {
      const daemon = await startDaemon(home);
      const host = await client(daemon, "c_test", "test-host");
      close = async () => {
        await host.close();
        await daemon.stop("test");
      };
      return { daemon, host };
    };
    let { daemon, host } = await reopen();
    await host.request("thread/subscribe", { threadId });
    const pending = async () => {
      const sync = await host.request<ThreadSyncResult>("thread/sync", {});
      assert.equal(sync.changed?.find(row => row.id === threadId)?.state, "needsAttention");
      const cards = requests((await readAll(host, threadId)).flatMap(page => page.items));
      assert.equal(cards.length, 1);
      assert.equal(cards[0].requestId, requestId);
      assert.equal(cards[0].state, "pending");
    };
    await pending();
    const rt = daemon.core.thread(threadId)!;
    const fake = fakeOf(daemon);
    assert.equal(rt.activeTurn, state === "waiting" ? turnId : null);
    assert.equal(fake.received.length, 0, "nothing is delivered before the user answers");

    const canary = "secret-canary-no-new-turn";
    const response: RequestResponse = { requestKind: "question", answers: {
      q1: state === "secret" ? { other: canary } : { selected: ["B"] },
    } };
    const params = { opId: opId(), threadId, requestId, response };
    const delivered: unknown[] = [];
    Object.assign(fake, { hasPendingRequest: () => false });
    fake.respond = async (id, request, supplied) => {
      delivered.push([id, request, supplied]);
      fake.events.emit({ type: "requestResolved", thread: id, requestId: request, by: "client", answer: supplied });
    };
    if (state === "secret") {
      await assert.rejects(host.request("request/respond", params), { code: "provider_unavailable", message: /original harness prompt/ });
      await pending();
      assert.deepEqual(grepTree(home, canary), []);
      assert.deepEqual(fake.received, []);
      assert.deepEqual(delivered, []);
      return;
    }
    if (state === "waiting") {
      // The fake models a separate harness with a surviving turn. Only
      // an available answer channel can acknowledge the original request.
      await assert.rejects(host.request("request/respond", params), { code: "provider_unavailable", message: /still pending/ });
      await pending();
      assert.deepEqual(delivered, []);
      Object.assign(fake, { hasPendingRequest: (id: string, request: string) => id === native && request === requestId });
      fake.events.emit({
        type: "requestRaised", thread: native, requestId, turnId, blocking: true,
        request: {
          requestKind: "question",
          questions: [{ id: "q1", text: "Which version?", header: "Which version?", options: [{ label: "A" }, { label: "B" }] }],
        },
      });
      await pending();
      await host.request("request/respond", params);
      await host.request("request/respond", params);
      assert.deepEqual(delivered, [[native, requestId, response]]);
      assert.deepEqual(fake.received, [], "the surviving turn received an answer, with no new turn");
    } else {
      const text = "Answer to the question from the previous turn:\n\nWhich version?\nB";
      await host.request("request/respond", params);
      const started = await host.waitEvent(({ event }) => event.type === "turnStarted" && event.turnId !== turnId, "the answer turn");
      assert.equal(started.event.type, "turnStarted");
      assert.equal(started.event.origin, "user");
      await waitTurnDone(host, threadId, started.event.turnId);
      await host.request("request/respond", params);
      assert.deepEqual(delivered, []);
      assert.deepEqual(fake.received.map(({ thread, input }) => [thread, input.origin, input.text]), [[native, "user", text]]);
    }
    const assertResolved = async () => {
      const cards = requests((await readAll(host, threadId)).flatMap(page => page.items));
      assert.equal(cards.length, 1);
      assert.equal(cards[0].state, "resolved");
      assert.equal(cards[0].resolution.by, "client");
      assert.equal(cards[0].resolution.clientId, "c_test");
      assert.equal(cards[0].resolution.clientHost, "test-host");
      assert.deepEqual(cards[0].resolution.answer, response);
    };
    await assertResolved();
    if (state === "ended") {
      await close();
      ({ daemon, host } = await reopen());
      await host.request("request/respond", params);
      await assertResolved();
      assert.equal(daemon.core.thread(threadId)?.userQueue.length, 0);
      assert.deepEqual(fakeOf(daemon).received, [], "restart and op replay do not deliver another turn");
    }
  });
}

test("a crash after queueing a recovered answer hands it over once under the original op id", async (t) => {
  const home = tmpHome("hird-question-handoff-");
  let close = async () => {};
  t.after(async () => {
    await close();
    fs.rmSync(home, { recursive: true, force: true });
  });
  const script = fileURLToPath(new URL("./fixtures/pending-question-crash.js", import.meta.url));
  await assert.rejects(promisify(execFile)(process.execPath, [script, home, "ordinary"]), { code: 86 });
  await assert.rejects(promisify(execFile)(process.execPath, [script, home, "handoff"]), { code: 87 });
  const { threadId, requestId, native } = JSON.parse(fs.readFileSync(path.join(home, "question-crash.json"), "utf8"));
  const daemon = await startDaemon(home);
  const host = await client(daemon);
  close = async () => {
    await host.close();
    await daemon.stop("test");
  };
  const answerOp = "crash-during-answer-handoff";
  const params = {
    opId: answerOp, threadId, requestId, response: { requestKind: "question", answers: { q1: { selected: ["B"] } } },
  };
  await host.request("request/respond", params);
  const rt = daemon.core.thread(threadId)!;
  const received = () => fakeOf(daemon).received.filter(entry => entry.thread === native);
  await until(() => received().length === 1 && !rt.activeTurn && !rt.userQueue.length, "the recovered answer to complete");
  await host.request("request/respond", params);
  assert.deepEqual(received().map(({ input }) => [input.origin, input.text]), [
    ["user", "Answer to the question from the previous turn:\n\nWhich version?\nB"],
  ]);
  const history = (await readAll(host, threadId)).flatMap(page => page.items);
  assert.equal(history.filter(item => item.kind === "userMessage" && item.opId === answerOp).length, 1);
});
