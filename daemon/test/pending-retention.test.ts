import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import fs from "node:fs";
import { syncBuiltinESMExports } from "node:module";
import * as path from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";
import { FakeProvider } from "../src/providers/fake/index.js";
import { fsio } from "../src/util/fsx.js";
import { Persistence } from "../src/util/persist.js";
import { PendingLedger } from "../src/session/pending-ledger.js";
import { ThreadRuntime, type RequestRecord, type ThreadRecord } from "../src/session/thread.js";
import type { RequestResponse, ThreadSyncResult, TurnStartResult } from "../src/protocol/generated/types.js";
import { client, fakeOf, opId, readAll, startDaemon, startThread, tmpHome, until, waitTurnDone } from "./helpers.js";

const text = (value: string) => [{ type: "text", text: value }];
const eaccesSupported = process.platform !== "win32" && process.getuid?.() !== 0;

const read = (file: string) => JSON.parse(fs.readFileSync(file, "utf8")) as Array<Record<string, unknown>>;
function segments(file: string): string[] {
  const prefix = path.basename(file) + ".pending-recovery.";
  return fs.readdirSync(path.dirname(file)).filter((name) => name.startsWith(prefix)).sort()
    .map((name) => path.join(path.dirname(file), name));
}

function failRename(inject: (destination: string) => void): () => void {
  const sync = fsio.renameSync;
  const asyncRename = fsio.rename;
  fsio.renameSync = (from, to) => { inject(to); sync(from, to); };
  fsio.rename = async (from, to) => { inject(to); await asyncRename(from, to); };
  return () => { fsio.renameSync = sync; fsio.rename = asyncRename; };
}

test("a startup EACCES preserves both primary ledgers across new work, permission recovery and another restart", { skip: !eaccesSupported }, async (t) => {
  const home = tmpHome("hird-pending-ledger-");
  let daemon = await startDaemon(home);
  let host = await client(daemon);
  t.after(async () => {
    await host.close();
    await daemon.stop("test");
    fs.rmSync(home, { recursive: true, force: true });
  });
  const queued = await startThread(host, "/fake stall");
  const asking = await startThread(host, "/fake ask The original question? | Yes | No");
  const queue = () => daemon.core.thread(queued.threadId)!;
  const questions = () => daemon.core.thread(asking.threadId)!;
  const enqueue = (message: string) => host.request<TurnStartResult>("turn/start", {
    threadId: queued.threadId, opId: opId(), input: text(message), delivery: "queue",
  });
  await until(() => queue().activeTurn, "the first fixture turn");
  const first = await enqueue("/fake say first acknowledged message");
  assert.equal(first.outcome, "queued");
  await until(() => questions().pendingRequestCount() === 1, "the first durable question");
  const qFile = path.join(queue().dir, "queue.json");
  const rFile = path.join(questions().dir, "requests.json");
  const questionId = read(rFile)[0]!.requestId;
  assert.ok(questionId);
  assert.deepEqual(read(qFile).map((entry) => entry.queueId), [first.queueId]);
  await host.close();
  await daemon.stop("test");
  const oldQueue = fs.readFileSync(qFile);
  const oldRequests = fs.readFileSync(rFile);
  for (const file of [qFile, rFile]) fs.chmodSync(file, 0);
  t.after(() => {
    for (const file of [qFile, rFile]) if (fs.existsSync(file)) fs.chmodSync(file, 0o600);
  });

  daemon = await startDaemon(home);
  host = await client(daemon);
  assert.equal(queue().queueLedgerUnknown, true);
  assert.equal(questions().requestLedgerUnknown, true);
  await host.request("turn/start", { threadId: queued.threadId, opId: opId(), input: text("/fake stall") });
  const buffered = await enqueue("/fake say buffered while permissions were missing");
  await host.request("turn/start", { threadId: asking.threadId, opId: opId(),
    input: text("/fake ask The buffered question? | Now | Later") });
  const secondId = await until(() => [...questions().requests.keys()].find((id) => id !== questionId),
    "a distinct question while the primary is unreadable");
  assert.equal(questions().requestLedgerUnknown, true);
  assert.deepEqual(segments(qFile).flatMap(read).map((entry) => entry.queueId), [buffered.queueId]);
  assert.deepEqual(segments(rFile).flatMap(read).map((entry) => entry.requestId), [secondId]);

  for (const file of [qFile, rFile]) fs.chmodSync(file, 0o600);
  assert.deepEqual(fs.readFileSync(qFile), oldQueue);
  assert.deepEqual(fs.readFileSync(rFile), oldRequests);
  const merged = await enqueue("/fake say queued after permissions were restored");
  const expected = [first.queueId, buffered.queueId, merged.queueId];
  assert.deepEqual(queue().userQueue.map((entry) => entry.queueId), expected);
  assert.equal(queue().queueLedgerUnknown, false);
  await host.request("request/respond", { threadId: asking.threadId, opId: opId(), requestId: secondId,
    response: { requestKind: "question", answers: { q1: { selected: ["Now"] } } } });
  assert.deepEqual(new Set(read(rFile).map((entry) => entry.requestId)), new Set([questionId, secondId]));
  assert.equal(questions().requestLedgerUnknown, false);
  assert.deepEqual([...segments(qFile), ...segments(rFile)], []);

  // Keep the verified old queue around for the second startup inspection.
  await host.request("turn/interrupt", { threadId: queued.threadId, turnId: queue().activeTurn, hold: true });
  await host.close();
  await daemon.stop("test");
  daemon = await startDaemon(home);
  host = await client(daemon);
  assert.deepEqual(queue().userQueue.map((entry) => entry.queueId), expected);
  assert.deepEqual(new Set(questions().requests.keys()), new Set([questionId, secondId]));
  assert.equal(queue().queueLedgerUnknown || questions().requestLedgerUnknown, false);
});

test("a recovery witness keeps an absent primary unknown and a completed merge is idempotent", async (t) => {
  const home = tmpHome("hird-ledger-witness-");
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const file = path.join(home, "pending.json");
  const buffer = file + ".pending-recovery";
  const write = (destination: string, entries: string[]) => fs.writeFileSync(destination, JSON.stringify(entries));
  const open = () => new PendingLedger(file, (entry): entry is string => typeof entry === "string", (entry) => entry);
  const persistence = new Persistence(() => {});
  t.after(() => persistence.close());
  write(buffer, ["buffered"]);
  const recovering = open();
  assert.deepEqual(recovering.load(), ["buffered"]);
  assert.equal(recovering.isUnknown, true);
  assert.equal(await recovering.saveAsync(["buffered", "new"], ["new"], persistence), undefined);
  assert.equal(fs.existsSync(file), false);
  assert.deepEqual(JSON.parse(fs.readFileSync(buffer, "utf8")), ["buffered"]);
  assert.deepEqual(segments(file).flatMap(read), ["new"]);

  // The primary has returned. Simulate a stop after publishing a complete
  // merge but before the recovery buffer could be retired.
  write(file, ["old", "buffered", "new"]);
  const restarted = open();
  assert.deepEqual(restarted.load(), ["old", "buffered", "new"]);
  assert.equal(restarted.isUnknown, false);
  assert.equal(fs.existsSync(buffer), false);
});

test("a native question stays pending when all five healthy primary replacements fail", async (t) => {
  const home = tmpHome("hird-request-held-primary-");
  let daemon = await startDaemon(home);
  let host = await client(daemon);
  t.after(async () => {
    await host.close();
    await daemon.stop("test");
    fs.rmSync(home, { recursive: true, force: true });
  });
  const { threadId } = await startThread(host, "/fake ask First question? | Yes | No");
  const runtime = () => daemon.core.thread(threadId)!;
  await until(() => runtime().pendingRequestCount() === 1);
  const file = path.join(runtime().dir, "requests.json");
  const first = read(file)[0]!.requestId as string;
  await host.request("request/respond", { threadId, opId: opId(), requestId: first,
    response: { requestKind: "question", answers: { q1: { selected: ["Yes"] } } } });
  await until(() => runtime().activeTurn === null && runtime().pendingRequestCount() === 0);
  assert.equal(runtime().requestLedgerUnknown, false);
  assert.deepEqual(segments(file), []);
  assert.equal(read(file)[0]!.state, "resolved");
  const primary = fs.readFileSync(file);

  const staged: Array<ReturnType<typeof read>> = [];
  let calls = 0;
  const restoreRename = failRename(to => {
    if (to === file) {
      calls++;
      staged.push(segments(file).flatMap(read));
      throw Object.assign(new Error("fixture: the existing primary is held"), { code: "EBUSY" });
    }
  });
  const prompt = "Keep this exact question when the primary is busy?";
  let late: string;
  try {
    const input = `/fake ask ${prompt} | Yes | No`;
    await fakeOf(daemon).startTurn(runtime().record.native, {
      parts: [{ type: "text", text: input }],
      text: input, images: [], files: [], origin: "user",
    }, {});
    late = await until(() => [...runtime().requests.keys()].find((id) => id !== first));
  } finally {
    restoreRename();
  }
  assert.equal(calls, 5);
  assert.deepEqual(staged.map((entries) => entries.map((entry) => entry.requestId)),
    Array.from({ length: 5 }, () => [late]));
  assert.deepEqual(fs.readFileSync(file), primary);
  assert.equal(runtime().requestLedgerUnknown, true);
  assert.equal(runtime().requests.get(late)?.state, "pending");
  const visiblePrompt = async () => (await readAll(host, threadId)).flatMap((page) => page.items)
    .flatMap((item) => item.kind === "request" && item.requestKind === "question" && item.requestId === late
      ? item.questions.map(({ text }) => text) : []);
  assert.deepEqual(await visiblePrompt(), [prompt]);

  const archive = () => host.request("thread/archive", { threadId, opId: opId() });
  await assert.rejects(archive(), { code: "pending_work_unknown" });
  assert.notEqual(runtime().record.archived, true);
  await host.close();
  await daemon.stop("test");
  daemon = await startDaemon(home);
  host = await client(daemon);
  assert.equal(runtime().requestLedgerUnknown, false);
  assert.equal(runtime().pendingRequestCount(), 1);
  assert.equal(runtime().requests.get(first)?.state, "resolved");
  assert.equal(runtime().requests.get(late)?.state, "pending");
  assert.deepEqual(await visiblePrompt(), [prompt]);
  assert.deepEqual(segments(file), []);
  const sync = await host.request<ThreadSyncResult>("thread/sync", { token: "" });
  assert.equal(sync.changed?.find((row) => row.id === threadId)?.state, "needsAttention");
  await assert.rejects(archive(), { code: "awaiting_user" });
  assert.equal(runtime().requests.get(late)?.state, "pending");
  assert.notEqual(runtime().record.archived, true);
  const native = await fakeOf(daemon).lookupThread(runtime().record.native);
  assert.ok(native);
  assert.notEqual(native.archived, true);
});

for (const fault of ["first segment", "both ledger paths", "all request paths"] as const) {
  test(`native request admission recovers from EIO on ${fault}`, async (t) => {
    const home = tmpHome("hird-request-admission-");
    let daemon = await startDaemon(home);
    let host = await client(daemon);
    let restoreRename = () => {};
    t.after(async () => {
      restoreRename();
      await host.close();
      await daemon.stop("test");
      fs.rmSync(home, { recursive: true, force: true });
    });
    const { threadId } = await startThread(host, "/fake ask Original? | Yes | No");
    const runtime = () => daemon.core.thread(threadId)!;
    await until(() => runtime().pendingRequestCount() === 1);
    const file = path.join(runtime().dir, "requests.json");
    const spill = path.join(runtime().dir, "journal", "requests.json");
    const first = read(file)[0]!.requestId as string;
    const answer = (requestId: string) => host.request("request/respond", { threadId, opId: opId(), requestId,
      response: { requestKind: "question", answers: { q1: { selected: ["Yes"] } } } });
    await answer(first);
    await until(() => runtime().activeTurn === null && runtime().pendingRequestCount() === 0);
    assert.equal(runtime().requestLedgerUnknown, false);
    assert.deepEqual([...segments(file), ...segments(spill)], []);
    const original = fs.readFileSync(file);
    let segmentFailures = 0;
    let primaryFailures = 0;
    let spillFailures = 0;
    restoreRename = failRename(to => {
      const fail = (message: string) => { throw Object.assign(new Error(message), { code: "EIO" }); };
      if (to.startsWith(file + ".pending-recovery.") && (fault !== "first segment" || !segmentFailures)) {
        segmentFailures++;
        fail("fixture: cannot commit the normal segment");
      }
      if (to === file && fault !== "first segment") {
        primaryFailures++;
        fail("fixture: cannot replace the primary either");
      }
      if (to.startsWith(spill + ".pending-recovery.") && fault === "all request paths") {
        spillFailures++;
        fail("fixture: cannot commit emergency recovery data");
      }
    });
    const prompt = "Keep this exact question if admission storage fails?";
    const input = `/fake ask ${prompt} | Yes | No`;
    await fakeOf(daemon).startTurn(runtime().record.native, {
      parts: [{ type: "text", text: input }], text: input, images: [], files: [], origin: "user",
    }, {});
    const nativePending = fakeOf(daemon) as unknown as { requests: ReadonlyMap<string, unknown> };
    const late = await until(() => fault === "all request paths"
      ? (spillFailures > 0 ? [...nativePending.requests.keys()].find(id => id !== first) : undefined)
      : [...runtime().requests.keys()].find(id => id !== first));
    const archive = () => host.request("thread/archive", { threadId, opId: opId() });
    const items = async () => (await readAll(host, threadId)).flatMap((page) => page.items);
    const prompts = async () => (await items()).flatMap((item) =>
      item.kind === "request" && item.requestKind === "question" && item.requestId === late ? item.questions.map(({ text }) => text) : []);
    if (fault === "first segment") {
      assert.equal(segmentFailures, 1);
      assert.equal(runtime().requestLedgerUnknown, false);
      assert.deepEqual(read(file).map((entry) => entry.requestId), [first, late]);
      assert.deepEqual(await prompts(), [prompt]);
    } else {
      assert.ok(segmentFailures > 0 && primaryFailures > 0);
      assert.equal(runtime().requestLedgerUnknown, true);
      assert.deepEqual(fs.readFileSync(file), original);
      assert.ok((await items()).some((item) => item.kind === "notice" && item.text.includes("Request storage is stalled")));
      await assert.rejects(archive(), { code: "pending_work_unknown" });
      await assert.rejects(answer(late), { code: "pending_work_unknown" });
      if (fault === "all request paths") {
        assert.ok(spillFailures > 0);
        assert.deepEqual(await prompts(), []);
        assert.deepEqual(segments(spill), []);
      } else {
        assert.deepEqual(await prompts(), [prompt]);
        assert.deepEqual(segments(spill).flatMap(read).map((entry) => entry.requestId), [late]);
        // The separate durable copy preserves the question even if hirdd
        // restarts while both original destinations still fail.
        await host.close();
        await daemon.stop("test");
        daemon = await startDaemon(home);
        host = await client(daemon);
        assert.equal(runtime().requestLedgerUnknown, true);
        assert.deepEqual(await prompts(), [prompt]);
        await assert.rejects(archive(), { code: "pending_work_unknown" });
      }
      restoreRename();
      await until(async () => !runtime().requestLedgerUnknown &&
        (await items()).some((item) => item.kind === "notice" && item.text === "Request storage recovered."));
      assert.deepEqual(await prompts(), [prompt]);
      assert.deepEqual(segments(spill), []);
    }

    await host.close();
    await daemon.stop("test");
    daemon = await startDaemon(home);
    host = await client(daemon);
    assert.equal(runtime().requestLedgerUnknown, false);
    assert.equal(runtime().requests.get(first)?.state, "resolved");
    assert.equal(runtime().requests.get(late)?.state, "pending");
    assert.equal(runtime().pendingRequestCount(), 1);
    assert.deepEqual(await prompts(), [prompt]);
    await assert.rejects(archive(), { code: "awaiting_user" });
    assert.notEqual(runtime().record.archived, true);
    const native = await fakeOf(daemon).lookupThread(runtime().record.native);
    assert.ok(native && !native.archived);
  });
}

for (const settlementFile of ["primary", "segment"] as const) {
  test(`a settled question in the ${settlementFile} survives restart with older pending evidence`, async (t) => {
    const home = tmpHome("hird-settled-question-");
    let daemon = await startDaemon(home);
    let host = await client(daemon);
    t.after(async () => {
      await host.close();
      await daemon.stop("test");
      fs.rmSync(home, { recursive: true, force: true });
    });
    const { threadId } = await startThread(host, "/fake ask Original? | Yes | No");
    const runtime = () => daemon.core.thread(threadId)!;
    await until(() => runtime().pendingRequestCount() === 1);
    const file = path.join(runtime().dir, "requests.json");
    const first = read(file)[0]!.requestId as string;
    await host.request("request/respond", { threadId, opId: opId(), requestId: first,
      response: { requestKind: "question", answers: { q1: { selected: ["Yes"] } } } });
    await until(() => !runtime().activeTurn && runtime().pendingRequestCount() === 0);
    assert.equal(read(file)[0]!.state, "resolved");
    assert.deepEqual(segments(file), []);

    const unlink = fs.unlinkSync;
    const unlinkAsync = fs.promises.unlink;
    let settling = false;
    let missedStage = 0;
    let missedCleanup = 0;
    let oldSegment: string | undefined;
    const restoreRename = failRename(to => {
      const stage = to.startsWith(file + ".pending-recovery.");
      if (settlementFile === "primary" && settling && stage) {
        missedStage++;
        throw Object.assign(new Error("fixture: settlement segment could not be committed"), { code: "EIO" });
      }
      if (to === file && (settlementFile === "segment" ? settling : !settling)) {
        throw Object.assign(new Error("fixture: primary replacement failed"), { code: "EIO" });
      }
    });
    const failUnlink = (destination: fs.PathLike) => {
      if (oldSegment && destination === oldSegment) {
        missedCleanup++;
        throw Object.assign(new Error("fixture: crash before retiring the pending segment"), { code: "EBUSY" });
      }
    };
    fs.unlinkSync = (destination) => { failUnlink(destination); unlink(destination); };
    fs.promises.unlink = async (destination) => { failUnlink(destination); await unlinkAsync(destination); };
    syncBuiltinESMExports();
    const prompt = "Which settlement survives recovery?";
    let late: string;
    const nextState = (source: string) => read(source).find((entry) => entry.requestId === late)?.state;
    try {
      const input = `/fake ask ${prompt} | Yes | No`;
      await fakeOf(daemon).startTurn(runtime().record.native, {
        parts: [{ type: "text", text: input }], text: input, images: [], files: [], origin: "user",
      }, {});
      late = await until(() => [...runtime().requests.keys()].find((id) => id !== first));
      if (settlementFile === "primary") {
        [oldSegment] = segments(file);
        assert.ok(oldSegment);
        assert.equal(nextState(oldSegment), "pending");
        assert.equal(nextState(file), undefined);
      } else {
        assert.equal(nextState(file), "pending");
        assert.deepEqual(segments(file), []);
      }
      settling = true;
      fakeOf(daemon).resolveElsewhere(runtime().record.native, late);
      await until(() => !runtime().activeTurn && runtime().requests.get(late)?.state === "resolved");
      const retained = segments(file);
      assert.equal(retained.length, 1);
      assert.equal(nextState(retained[0]!), settlementFile === "primary" ? "pending" : "resolved");
      assert.equal(nextState(file), settlementFile === "primary" ? "resolved" : "pending");
      assert.equal(missedStage, settlementFile === "primary" ? 1 : 0);
      assert.equal(missedCleanup, settlementFile === "primary" ? 1 : 0);
    } finally {
      restoreRename();
      fs.unlinkSync = unlink;
      fs.promises.unlink = unlinkAsync;
      syncBuiltinESMExports();
    }

    for (let restart = 0; restart < 2; restart++) {
      await host.close();
      await daemon.stop("test");
      daemon = await startDaemon(home);
      host = await client(daemon);
      assert.equal(nextState(file), "resolved");
      assert.equal(runtime().requests.get(late)?.state, "resolved");
      assert.equal(runtime().pendingRequestCount(), 0);
      assert.equal(runtime().requestLedgerUnknown, false);
      assert.deepEqual(segments(file), []);
      const cards = (await readAll(host, threadId)).flatMap((page) => page.items).flatMap((item) =>
        item.kind === "request" && item.requestKind === "question" && item.requestId === late
          ? [{ state: item.state, prompt: item.questions[0]?.text }] : []);
      assert.deepEqual(cards, [{ state: "resolved", prompt }]);
    }
    const native = await fakeOf(daemon).lookupThread(runtime().record.native);
    assert.ok(native && !native.archived);
    await host.request("thread/archive", { threadId, opId: opId() });
    assert.equal((await fakeOf(daemon).lookupThread(runtime().record.native))?.archived, true);
  });
}

test("request recovery keeps the last committed lifecycle state across crash images", async (t) => {
  const dir = tmpHome("hird-request-order-");
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const journal = path.join(dir, "journal");
  fs.mkdirSync(journal);
  const file = path.join(dir, "requests.json");
  const record: ThreadRecord = { id: "thread", instance: "fake", storeKey: null, kind: "fake", native: "native",
    cwd: dir, createdAt: "2026-12-03T00:00:00Z", updatedAt: "2026-12-03T00:00:00Z", originKind: "hird" };
  const write = (destination: string, entry: RequestRecord) => fs.writeFileSync(destination, JSON.stringify([entry]));
  function* permutations<T>(entries: T[]): Generator<T[]> {
    if (!entries.length) { yield []; return; }
    for (const [i, entry] of entries.entries()) {
      for (const rest of permutations(entries.filter((_, j) => i !== j))) yield [entry, ...rest];
    }
  }
  const lifecycles: RequestRecord["state"][][] = [
    ["pending", "submitted", "resolved"],
    ["pending", "expired"],
    ["pending", "submitted", "unknown", "resolved"],
    ["pending", "submitted", "pending", "resolved"],
  ];
  for (const states of lifecycles) {
    const writer = new ThreadRuntime(record, dir);
    const history: RequestRecord[] = [];
    for (const state of states) {
      const entry: RequestRecord = { requestId: "request", itemId: "item", turnId: "turn", requestKind: "approval",
        state, secretQuestions: [] };
      await writer.saveRequests(entry);
      history.push(entry);
    }
    for (const removeRevisions of [false, true]) {
      for (let committed = 1; committed <= history.length; committed++) {
        const prefix = history.slice(0, committed).map((entry) => ({ ...entry }));
        const expected = states[committed - 1]!;
        // Legacy files have no evidence of the confirmed return to pending.
        if (removeRevisions && expected === "pending" && committed > 1) continue;
        if (removeRevisions) for (const entry of prefix) delete entry.ledgerRevision;
        for (const [primary, ...staged] of permutations(prefix)) {
          write(file, primary!);
          for (const [i, entry] of staged.entries()) {
            const destinationDir = i % 2 ? journal : dir;
            const sequence = String(i + 1).padStart(16, "0");
            write(path.join(destinationDir, `requests.json.pending-recovery.${sequence}-fixture.json`), entry);
          }
          const reader = new ThreadRuntime(record, dir);
          reader.loadRequests();
          assert.equal(reader.requestLedgerUnknown, false);
          assert.equal(reader.requests.size, 1);
          assert.equal(reader.requests.get("request")?.state, expected,
            `crash after ${states.slice(0, committed).join(" → ")}: primary ${primary!.state}, staged ${staged.map((entry) => entry.state)}`);
          assert.equal(read(file)[0]!.state, expected);
          assert.deepEqual(segments(file), []);
          assert.deepEqual(segments(path.join(journal, "requests.json")), []);
        }
      }
    }
  }

  const pending: RequestRecord = { requestId: "request", itemId: "item", turnId: "turn", requestKind: "approval",
    state: "pending", secretQuestions: [] };
  const wrongTurn = path.join(dir, "requests.json.pending-recovery.0000000000000001-foreign.json");
  write(file, pending);
  write(wrongTurn, { ...pending, turnId: "different turn", state: "resolved" });
  const conflicting = new ThreadRuntime(record, dir);
  conflicting.loadRequests();
  assert.equal(conflicting.requestLedgerUnknown, true);
  assert.equal(conflicting.requests.get(pending.requestId)?.state, "pending");
  assert.deepEqual(segments(file), [wrongTurn]);
});

test("a staged first request rebuilds a verified-empty primary after restart", (t) => {
  const home = tmpHome("hird-first-request-segment-");
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const file = path.join(home, "requests.json");
  const open = () => new PendingLedger(file, (entry): entry is string => typeof entry === "string", (entry) => entry);
  const ledger = open();
  const rename = fsio.renameSync;
  assert.equal(fs.existsSync(file), false);
  fsio.renameSync = (from, to) => {
    if (to === file) throw Object.assign(new Error("fixture: primary install failed"), { code: "EIO" });
    rename(from, to);
  };
  try { assert.equal(ledger.record("first"), undefined); }
  finally { fsio.renameSync = rename; }
  assert.equal(ledger.isUnknown, true);
  assert.equal(fs.existsSync(file), false);
  assert.deepEqual(segments(file).flatMap(read), ["first"]);

  const restarted = open();
  assert.deepEqual(restarted.load(), ["first"]);
  assert.equal(restarted.isUnknown, false);
  assert.deepEqual(read(file), ["first"]);
  assert.deepEqual(segments(file), []);
});

for (const primaryReadable of [false, true]) {
  test(`a third native question survives an unreadable recovery segment with the primary ${primaryReadable ? "readable" : "unreadable"}`, { skip: !eaccesSupported }, async (t) => {
    const home = tmpHome("hird-request-segments-");
    let daemon = await startDaemon(home);
    let host = await client(daemon);
    t.after(async () => {
      await host.close();
      await daemon.stop("test");
      fs.rmSync(home, { recursive: true, force: true });
    });
    const { threadId } = await startThread(host, "/fake ask First question? | Yes | No");
    const runtime = () => daemon.core.thread(threadId)!;
    await until(() => runtime().pendingRequestCount() === 1);
    const file = path.join(runtime().dir, "requests.json");
    const first = read(file)[0]!.requestId as string;
    await host.close();
    await daemon.stop("test");
    const original = fs.readFileSync(file);
    fs.chmodSync(file, 0);
    daemon = await startDaemon(home);
    host = await client(daemon);
    await host.request("turn/start", { threadId, opId: opId(), input: text("/fake ask Second question? | Yes | No") });
    const second = await until(() => [...runtime().requests.keys()].find((id) => id !== first));
    const recovery = segments(file).find((segment) => read(segment)[0]?.requestId === second)!;
    const recoveryBytes = fs.readFileSync(recovery);
    fs.chmodSync(recovery, 0);
    if (primaryReadable) fs.chmodSync(file, 0o600);
    await host.request("request/respond", { threadId, opId: opId(), requestId: second,
      response: { requestKind: "question", answers: { q1: { selected: ["Yes"] } } } });
    await until(() => runtime().activeTurn === null);
    await host.request("turn/start", { threadId, opId: opId(), input: text("/fake ask Third question? | Yes | No") });
    const third = await until(() => [...runtime().requests.keys()].find((id) => id !== first && id !== second));
    const includesQuestion = async () => (await readAll(host, threadId)).flatMap((page) => page.items)
      .some((item) => item.kind === "request" && item.requestId === third);
    assert.equal(await includesQuestion(), true);
    assert.equal(runtime().requestLedgerUnknown, true);
    assert.ok(segments(file).filter((segment) => segment !== recovery).flatMap(read)
      .some((entry) => entry.requestId === third));
    for (const unreadable of [file, recovery]) fs.chmodSync(unreadable, 0o600);
    assert.deepEqual(fs.readFileSync(file), original);
    assert.deepEqual(fs.readFileSync(recovery), recoveryBytes);
    await host.close();
    await daemon.stop("test");
    for (let restart = 0; restart < 2; restart++) {
      daemon = await startDaemon(home);
      host = await client(daemon);
      assert.deepEqual(new Set(runtime().requests.keys()), new Set([first, second, third]));
      assert.equal(await includesQuestion(), true);
      assert.equal(runtime().requestLedgerUnknown, false);
      assert.deepEqual(segments(file), []);
      await host.close();
      await daemon.stop("test");
    }
  });
}

test("recovery segments write only each arrival during a prolonged outage", { skip: !eaccesSupported }, async (t) => {
  const home = tmpHome("hird-linear-recovery-");
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const file = path.join(home, "queue.json");
  fs.writeFileSync(file, JSON.stringify(["original"]));
  fs.chmodSync(file, 0);
  const ledger = new PendingLedger(file, (entry): entry is string => typeof entry === "string", (entry) => entry);
  const persistence = new Persistence(() => {});
  t.after(() => persistence.close());
  ledger.load();
  const work: string[] = [];
  for (let i = 0; i < 128; i++) {
    const entry = `${i}: ${"x".repeat(256)}`;
    work.push(entry);
    assert.equal(await ledger.saveAsync(work, [entry], persistence), undefined);
  }
  const bytes = segments(file).map((file) => fs.statSync(file).size).reduce((a, b) => a + b, 0);
  assert.ok(bytes < 36_000, `segment bytes: ${bytes}`);
  fs.chmodSync(file, 0o600);
  assert.deepEqual(ledger.load(), ["original", ...work]);
  assert.deepEqual(segments(file), []);
});

test("queued input waits for both publication and a durable dispatch marker", async (t) => {
  const home = tmpHome("hird-queue-barrier-");
  const daemon = await startDaemon(home);
  const host = await client(daemon);
  const open = fs.promises.open;
  const rename = fsio.rename;
  let release!: () => void;
  const held = new Promise<void>(resolve => { release = resolve; });
  let resumeDispatch!: () => void;
  const dispatchHeld = new Promise<void>(resolve => { resumeDispatch = resolve; });
  t.after(async () => {
    release();
    resumeDispatch();
    fs.promises.open = open;
    fsio.rename = rename;
    await host.close();
    await daemon.stop("test");
    fs.rmSync(home, { recursive: true, force: true });
  });
  const { threadId, turnId } = await startThread(host, "/fake stall");
  const runtime = daemon.core.thread(threadId)!;
  const file = path.join(runtime.dir, "queue.json");
  let candidate: "first" | "dispatch" | null = null;
  let publicationPaused = false;
  let dispatchPaused = false;
  fsio.rename = async (from, to) => {
    await rename(from, to);
    if (to !== file) return;
    const entries = read(file);
    if (!publicationPaused) candidate = "first";
    else if (!dispatchPaused && entries[0]?.dispatching === true) candidate = "dispatch";
  };
  fs.promises.open = async (...args: Parameters<typeof open>) => {
    const handle = await open(...args);
    if (args[0] === runtime.dir && candidate) {
      const pending = candidate;
      candidate = null;
      const sync = handle.sync.bind(handle);
      handle.sync = async () => {
        if (pending === "first") { publicationPaused = true; await held; }
        else { dispatchPaused = true; await dispatchHeld; }
        await sync();
      };
    }
    return handle;
  };
  const admit = (label: string) => host.request<TurnStartResult>("turn/start", {
    opId: opId(), threadId, delivery: "queue", input: text(`/fake say ${label}`),
  });
  let firstReply = false;
  const first = admit("first").then(value => { firstReply = true; return value; });
  void first.catch(() => {});
  await until(() => publicationPaused, "the first queue name barrier");
  const second = admit("second");
  void second.catch(() => {});
  await host.request("ping");
  assert.equal(firstReply, false);
  assert.deepEqual(daemon.core.queuedOf(runtime), []);
  release();
  const accepted = await Promise.all([first, second]);
  assert.deepEqual(read(file).map(entry => entry.queueId), accepted.map(entry => entry.queueId));
  await host.request("turn/interrupt", { threadId, turnId });
  await until(() => dispatchPaused, "the first queue dispatch name barrier");
  assert.equal(fakeOf(daemon).received.length, 1);
  resumeDispatch();
  await until(() => fakeOf(daemon).received.length === 3 && runtime.userQueue.length === 0, "both queued inputs delivered");
  assert.deepEqual(fakeOf(daemon).received.map(entry => entry.input.text), ["/fake stall", "/fake say first", "/fake say second"]);
});

test("a crash after the queued handoff marker leaves an uncertain outcome and never resends", { skip: process.platform !== "linux" }, async (t) => {
  const home = tmpHome("hird-queue-crash-");
  const child = `
    import fs from "node:fs";
    import { join } from "node:path";
    import { Persistence } from ${JSON.stringify(new URL("../src/util/persist.js", import.meta.url).href)};
    import { client, opId, startDaemon, startThread, text } from ${JSON.stringify(new URL("./helpers.js", import.meta.url).href)};
    const home = process.argv[1];
    const daemon = await startDaemon(home);
    const c = await client(daemon);
    const { threadId, turnId } = await startThread(c, "/fake stall");
    const queued = await c.request("turn/start", {
      opId: opId(), threadId, delivery: "queue", input: text("/fake say never resend after a crash")
    });
    fs.writeFileSync(join(home, "queue-crash.json"), JSON.stringify({ threadId, queueId: queued.queueId }));
    const replace = Persistence.prototype.replaceLedger;
    Persistence.prototype.replaceLedger = async function (file, kind, parts) {
      await replace.call(this, file, kind, parts);
      if (kind === "thread/queue.json" && JSON.parse(fs.readFileSync(file, "utf8")).some(entry => entry.dispatching)) {
        process.kill(process.pid, "SIGKILL");
      }
    };
    await c.request("turn/interrupt", { threadId, turnId });
  `;
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  await assert.rejects(promisify(execFile)(process.execPath, ["--input-type=module", "-e", child, home], { timeout: 15_000 }), { signal: "SIGKILL" });
  const { threadId, queueId } = JSON.parse(fs.readFileSync(path.join(home, "queue-crash.json"), "utf8"));
  const daemon = await startDaemon(home);
  const host = await client(daemon);
  try {
    assert.equal(daemon.core.thread(threadId)!.userQueue.length, 0);
    const items = (await readAll(host, threadId)).flatMap(page => page.items);
    assert.ok(items.some(item => item.kind === "notice" && item.id === `notice:queued:${queueId}` && item.text.includes("uncertain")));
    assert.equal(fakeOf(daemon).received.length, 0);
  } finally {
    await host.close();
    await daemon.stop("test");
  }
});

for (const fault of ["before rename", "after rename", "directory fsync"] as const) {
  const uncertain = fault !== "before rename";
  test(`queue admission ${uncertain ? "reconciles a committed write by operation ID" : "never dispatches a refused write"} (${fault})`, async (t) => {
    const home = tmpHome("hird-queue-admission-");
    const daemon = await startDaemon(home);
    const host = await client(daemon);
    t.after(async () => {
      await host.close();
      await daemon.stop("test");
      fs.rmSync(home, { recursive: true, force: true });
    });
    const { threadId, turnId } = await startThread(host, "/fake stall");
    const runtime = daemon.core.thread(threadId)!;
    const file = path.join(runtime.dir, "queue.json");
    const attempt = { threadId, opId: opId(), input: text("/fake say banked message"), delivery: "queue" };
    assert.equal(runtime.userQueue.length, 0);
    let injected = false;
    const originalRename = fsio.rename;
    const originalOpen = fs.promises.open;
    fsio.rename = async (from, to) => {
      if (!injected && fault === "before rename" && to === file) {
        injected = true;
        throw Object.assign(new Error("fixture: prior bytes still intact"), { code: "EIO" });
      }
      await originalRename(from, to);
      if (!injected && fault === "after rename" && to === file) {
        injected = true;
        throw Object.assign(new Error("fixture: rename ran but its reply was lost"), { code: "EIO" });
      }
    };
    fs.promises.open = async (...args: Parameters<typeof originalOpen>) => {
      const handle = await originalOpen(...args);
      if (!injected && fault === "directory fsync" && args[0] === runtime.dir && fs.existsSync(file)) {
        handle.sync = async () => {
          injected = true;
          throw Object.assign(new Error("fixture: candidate renamed before directory acknowledgement"), { code: "EIO" });
        };
      }
      return handle;
    };
    try {
      await assert.rejects(host.request("turn/start", attempt), { code: uncertain ? "outcome_unknown" : "queue_not_saved" });
    } finally {
      fsio.rename = originalRename;
      fs.promises.open = originalOpen;
    }
    assert.equal(injected, true);
    assert.equal(runtime.userQueue.length, 0);
    if (uncertain) {
      assert.equal(read(file)[0]?.opId, attempt.opId);
      const recovered = await host.request<TurnStartResult>("turn/start", attempt);
      assert.equal(recovered.outcome, "queued");
      assert.equal(recovered.queueId, read(file)[0]?.queueId);
      assert.deepEqual(runtime.userQueue.map((entry) => entry.queueId), [recovered.queueId]);
    } else {
      assert.equal(fs.existsSync(file), false);
      await assert.rejects(host.request("turn/start", attempt), { code: "queue_not_saved" });
    }
    await host.request("turn/start", { ...attempt, opId: opId(), input: text("/fake say later message") });
    await host.request("turn/interrupt", { threadId, turnId });
    const output = async () => (await readAll(host, threadId)).flatMap((page) => page.items)
      .flatMap((item) => item.kind === "agentMessage" ? [item.text] : []);
    await until(async () => (await output()).includes("later message"));
    assert.equal((await output()).filter((body) => body === "banked message").length, uncertain ? 1 : 0);
  });
}

for (const cut of ["before", "after"] as const) {
  test(`a process exit ${cut} native Delete takes effect keeps the pending question`, async (t) => {
    const home = tmpHome("hird-standalone-delete-crash-");
    let close = async () => {};
    t.after(async () => {
      await close();
      fs.rmSync(home, { recursive: true, force: true });
    });
    const script = fileURLToPath(new URL("./fixtures/pending-question-crash.js", import.meta.url));
    await assert.rejects(promisify(execFile)(process.execPath, [script, home, cut]), { code: 86 });
    const fixture = JSON.parse(fs.readFileSync(path.join(home, "delete-crash.json"), "utf8")) as {
      threadId: string; opId: string; requestId: string; native: string; turnId: string; storeDir: string; recordDir: string;
    };
    const { threadId, opId: deleteOp, requestId, native, turnId, storeDir, recordDir } = fixture;
    const survivors = path.join(storeDir, "survivors.json");
    if (cut === "before") fs.writeFileSync(survivors, JSON.stringify([{ native, turnId }]));

    const observe = FakeProvider.prototype.observeDelete;
    let daemon: Awaited<ReturnType<typeof startDaemon>>;
    try {
      if (cut === "before") {
        FakeProvider.prototype.observeDelete = async function (member) {
          const result = await observe.call(this, member);
          return member.info.native === native && result.disposition === "unchanged"
            ? { disposition: "partial", detail: "The late question grew the reviewed rollout." } : result;
        };
      }
      daemon = await startDaemon(home);
    } finally {
      FakeProvider.prototype.observeDelete = observe;
    }
    let host = await client(daemon);
    close = async () => {
      await host.close();
      await daemon.stop("test");
    };
    const verify = async () => {
      assert.equal(daemon.core.thread(threadId)?.requests.get(requestId)?.state, "pending");
      assert.equal(daemon.core.thread(threadId)?.pendingRequestCount(), 1);
      assert.equal((await fakeOf(daemon).lookupThread(native)) !== null, cut === "before");
      const row = (await host.request<ThreadSyncResult>("thread/sync", { token: "" })).changed?.find((item) => item.id === threadId);
      assert.equal(row?.state, "needsAttention");
      assert.ok((await readAll(host, threadId)).flatMap((page) => page.items)
        .some((item) => item.kind === "request" && item.requestId === requestId && item.state === "pending"));
      assert.ok(fs.existsSync(recordDir));
    };
    if (cut === "before") {
      assert.ok(fakeOf(daemon).lookedUp.includes(native), "the same native session was verified despite the changed rollout");
      assert.equal(daemon.core.thread(threadId)?.record.nativeDeleteInterrupted, undefined);
    }
    await verify();
    await host.close();
    await daemon.stop("test");
    // The request remains pending across another restart, including when
    // the native session itself is already gone.
    daemon = await startDaemon(home);
    host = await client(daemon);
    await verify();

    const fake = fakeOf(daemon);
    const repeats: string[] = [];
    fake.remove = async (id) => { repeats.push(id); throw new Error("Native Delete must not replay."); };
    await assert.rejects(host.request("thread/delete", { threadId, opId: deleteOp, alsoInHarness: true }), { code: "outcome_unknown" });
    for (const alsoInHarness of [true, false]) {
      await assert.rejects(host.request("thread/delete", { threadId, opId: opId(), alsoInHarness }), { code: "awaiting_user" });
    }
    assert.equal(repeats.length, 0);
    const response: RequestResponse = { requestKind: "question", answers: { q1: { selected: ["A"] } } };
    const answer = () => host.request("request/respond", { threadId, opId: opId(), requestId, response });
    if (cut === "before") {
      // The durable pending item is not proof that the native harness can
      // receive its answer. Re-advertise the same live request in the fixture.
      await assert.rejects(answer(), { code: "provider_unavailable", message: /not made this question available/ });
      fake.hasPendingRequest = (thread, id) => thread === native && id === requestId;
      const forwarded: unknown[] = [];
      fake.respond = async (thread, id, supplied) => {
        forwarded.push([thread, id, supplied]);
        fake.events.emit({ type: "requestResolved", thread, requestId: id, by: "client", answer: supplied });
      };
      await answer();
      assert.deepEqual(forwarded, [[native, requestId, response]]);
      assert.equal(daemon.core.thread(threadId)?.requests.get(requestId)?.state, "resolved");
    } else {
      await assert.rejects(answer(), { code: "provider_unavailable", message: /request is preserved/ });
      await verify();
      assert.equal(daemon.core.thread(threadId)?.record.nativeDeleteInterrupted, "removed");
    }
  });
}

test("a native deletion notice preserves a pending question without any HIRD Delete", async (t) => {
  const home = tmpHome("hird-harness-delete-notice-");
  let daemon = await startDaemon(home);
  let host = await client(daemon);
  t.after(async () => {
    await host.close();
    await daemon.stop("test");
    fs.rmSync(home, { recursive: true, force: true });
  });
  const { threadId } = await startThread(host, "/fake ask Keep this question? | Yes | No");
  const runtime = daemon.core.thread(threadId)!;
  await until(() => runtime.pendingRequestCount() === 1);
  const requestId = [...runtime.requests.keys()][0]!;
  assert.equal(runtime.record.nativeDeleteInterrupted, undefined);
  const fake = fakeOf(daemon);
  await fake.remove(runtime.record.native);
  fake.events.emit({ type: "threadRemoved", thread: runtime.record.native });
  assert.ok(fs.existsSync(runtime.dir));
  await host.close();
  await daemon.stop("test");
  daemon = await startDaemon(home);
  host = await client(daemon);
  const page = await host.request<ThreadSyncResult>("thread/sync", { token: "" });
  const item = page.changed?.find((row) => row.id === threadId);
  assert.equal(item?.state, "needsAttention");
  assert.match(item?.unavailable ?? "", /reported this session deleted/);
  assert.equal((await host.request("thread/subscribe", { threadId })).control, "external");
  assert.ok((await readAll(host, threadId)).flatMap((p) => p.items)
    .some((entry) => entry.kind === "request" && entry.requestId === requestId && entry.state === "pending"));
});

for (const result of ["present", "removed", "removed before the native error", "removed after a late request settles"] as const) {
  const nativeGone = result !== "present";
  const externallyAnswered = result === "removed after a late request settles";
  const response: RequestResponse = { requestKind: "question", answers: { q1: { selected: ["Yes"] } } };
  test(`legacy native delete keeps a late question and its journal when the native session is ${result}`, async (t) => {
    const home = tmpHome("hird-late-delete-");
    let daemon = await startDaemon(home);
    let host = await client(daemon);
    t.after(async () => {
      await host.close();
      await daemon.stop("test");
      fs.rmSync(home, { recursive: true, force: true });
    });
    const { threadId, turnId } = await startThread(host, "/fake say Finished before verification.");
    await host.request("thread/subscribe", { threadId, epoch: 1, afterSeq: 0 });
    await waitTurnDone(host, threadId, turnId);
    await host.request("thread/unsubscribe", { threadId });
    const runtime = daemon.core.thread(threadId)!;
    await until(() => !runtime.activeTurn, "the initial turn to settle");
    const provider = fakeOf(daemon);
    const native = runtime.record.native;
    const remove = provider.remove.bind(provider);
    const calls: string[] = [];
    const requestFile = path.join(runtime.dir, "requests.json");
    assert.equal(runtime.pendingRequestCount(), 0);
    assert.ok(await provider.lookupThread(native));
    provider.remove = async (id) => {
      calls.push(id);
      const prompt = "/fake ask A question during delete? | Yes | No";
      await provider.startTurn(id, { parts: [{ type: "text", text: prompt }], text: prompt, images: [], files: [], origin: "user" }, {});
      await until(() => runtime.pendingRequestCount() === 1, "the native question arrived during Delete");
      const recorded = JSON.parse(fs.readFileSync(requestFile, "utf8"))[0];
      assert.equal(recorded.state, "pending");
      if (externallyAnswered) {
        await provider.respond(id, recorded.requestId as string, structuredClone(response));
        await until(() => runtime.activeTurn === null && runtime.requests.get(recorded.requestId)?.state === "resolved",
          "the question settled outside HIRD before the native call returned");
      }
      if (nativeGone) await remove(id);
      if (result === "removed before the native error") throw new Error("The native reply was lost.");
    };
    const params = { threadId, opId: opId(), alsoInHarness: true };
    const reason = nativeGone ? /harness session was removed/ : /harness session is still present/;
    await assert.rejects(host.request("thread/delete", params), { code: "retention_stopped", message: reason });
    await assert.rejects(host.request("thread/delete", params), { code: "retention_stopped", message: reason });
    assert.deepEqual(calls, [native], "the same operation cannot invoke native Delete again");
    assert.equal(daemon.core.thread(threadId), runtime);
    assert.equal(await provider.lookupThread(native) === null, nativeGone);
    const pending = JSON.parse(fs.readFileSync(requestFile, "utf8"))[0].requestId as string;
    const page = await host.request<ThreadSyncResult>("thread/sync", { token: "" });
    if (!externallyAnswered) assert.equal(page.changed?.find((row) => row.id === threadId)?.state, "needsAttention");
    const history = () => readAll(host, threadId);
    assert.ok((await history()).some((p) => p.items.some((item) => item.kind === "request" && item.requestId === pending)));
    const answer = { threadId, opId: opId(), requestId: pending,
      response };
    if (externallyAnswered) {
      assert.equal(runtime.requests.get(pending)?.state, "resolved");
    } else if (!nativeGone) {
      await host.request("request/respond", answer);
      await until(() => runtime.requests.get(pending)?.state === "resolved", "the actual native answer");
    } else {
      await assert.rejects(host.request("request/respond", answer), { code: "provider_unavailable", message: /request is preserved/ });
      provider.events.emit({ type: "threadRemoved", thread: native });
      assert.equal(daemon.core.thread(threadId), runtime, "the delayed native notification cannot commit HIRD Delete");
      assert.ok(fs.existsSync(runtime.dir));
      await host.close();
      await daemon.stop("test");
      daemon = await startDaemon(home);
      host = await client(daemon);
      fakeOf(daemon).events.emit({ type: "threadRemoved", thread: native });
      assert.equal(daemon.core.thread(threadId)?.requests.get(pending)?.state, "pending");
      const stillListed = (await host.request<ThreadSyncResult>("thread/sync", { token: "" })).changed?.find((row) => row.id === threadId);
      assert.equal(stillListed?.state, "needsAttention");
      assert.match(stillListed?.unavailable ?? "", /deleted in the harness/);
      assert.ok((await history()).some((p) => p.items.some((item) => item.kind === "request" && item.requestId === pending)));
    }
  });
}
