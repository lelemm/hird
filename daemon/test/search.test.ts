import { randomUUID } from "node:crypto";
import { test, type TestContext } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, rmSync, statSync, readFileSync, writeFileSync, mkdirSync } from "node:fs";
import { join, resolve } from "node:path";
import { tmpdir } from "node:os";
import { indexPath, openIndex } from "../src/search/store.js";
import { locator, search } from "../src/search/query.js";

import { Writer, Reader } from "../src/search/processes.js";
import { TestClient, startDaemon, startThread, until, fakeOf, opId, waitTurnDone } from "./helpers.js";
import { said } from "../src/search/records.js";
import { historyItems } from "../src/providers/claude/translate.js";
import type { HarnessProvider } from "../src/providers/types.js";

function temp(t: TestContext) {
  const dir = mkdtempSync(join(tmpdir(), "said-"));
  t.after(() => rmSync(dir, { force: true, recursive: true }));
  return dir;
}

const row = (thread: string, text: string, at = 1700000000000, key = "first") =>
  ({ thread, rows: [{ key, text, at, kind: "agent" as const }] });

test("literal words, UTF-8 offsets, whole tokens, phrase locator and prefix", async t => {
  const store = await openIndex(temp(t));
  t.after(() => store.db.close());
  const { db } = store;
  store.write([row("a", "concatenate " + "🌱".repeat(100) + " ação cat NEAR catálogo " + "🌱".repeat(120))]);
  const [hit] = search(db, { query: '"cat"* -acao NEAR' }).hits;
  assert.ok(Buffer.byteLength(hit.snippet) <= 200);
  assert.ok(!hit.snippet.includes("�"));
  assert.deepEqual(hit.ranges!.map(r => Buffer.from(hit.snippet).toString("utf8", r.start, r.end)), ["ação", "cat", "NEAR"]);
  assert.equal(locator('"cat ação"').exec("concatenate ação cat? ACAO")?.[0], "cat? ACAO");
  assert.equal(search(db, { query: "cata*" }).hits.length, 0);
  assert.equal(search(db, { query: "cata", prefix: true }).hits.length, 1);
  assert.equal(search(db, { query: "catá cat", prefix: true }).hits.length, 0);
  assert.equal(search(db, { query: "con", prefix: true }).hits.length, 0);
  assert.equal(search(db, { query: "tenate" }).hits.length, 0);
  assert.equal(search(db, { query: "ação" }).hits.length, 1);
  assert.equal(search(db, { query: "ação".normalize("NFD") }).hits[0].ranges?.length, 1);
  assert.equal(search(db, { query: '" * -' }).hits.length, 0);
  assert.throws(() => search(db, { query: "á".repeat(129) }));
  search(db, { query: "á".repeat(128) });
});

test("row id order, BigInt cursor, page bounds, dedup, replacement and delete", async t => {
  const store = await openIndex(temp(t));
  t.after(() => store.db.close());
  const { db } = store;
  const now = Date.now();
  store.write([row("a", "apple newest", now), row("a", "apple older", now - 1, "second"),
    row("b", "apple next", now - 2), row("c", "apple last", now - 3)]);
  const prototype = Object.getPrototypeOf(db.prepare("SELECT 1"));
  const iterate = t.mock.method(prototype, "iterate");
  const first = search(db, { query: "apple", maxThreads: 2 });
  assert.equal(typeof iterate.mock.calls[0].arguments[1], "bigint", "FTS5 rowid bound as INTEGER");
  assert.deepEqual(first.hits.map(h => h.snippet), ["apple newest", "apple next"]);
  const next = search(db, { query: "apple", cursor: first.cursor });
  assert.deepEqual(next.hits.map(h => h.thread), ["c"]);
  assert.ok(next.complete);
  assert.throws(() => search(db, { query: "other", cursor: first.cursor }));
  assert.throws(() => search(db, { query: "apple", prefix: true, cursor: first.cursor }));
  assert.equal(search(db, { query: "apple", maxBytes: 6 }).hits[0].snippet, "apple ");
  assert.equal(search(db, { query: "apple", deadlineMs: 0 }).complete, false);
  store.write([row("a", "orange", now)], ["b"]);
  assert.deepEqual(search(db, { query: "apple" }).hits.map(h => h.snippet), ["apple older", "apple last"]);
  store.write(Array.from({ length: 22 }, (_, i) => row(String(i), "pear", now)));
  assert.equal(search(db, { query: "pear", maxThreads: 90 }).hits.length, 20);
  assert.equal(db.prepare("SELECT rowid FROM said WHERE said MATCH 'pear' AND rowid=?").get(BigInt(now) * 1024n + 5n)?.rowid, now * 1024 + 5);
});

test("private derived data is rebuilt on layout change", async t => {
  const home = temp(t);
  const store = await openIndex(home);
  if (process.platform !== "win32") {
    assert.equal(statSync(join(home, "search")).mode & 0o777, 0o700);
    assert.equal(statSync(indexPath(home)).mode & 0o777, 0o600);
  }
  store.write([row("gone", "lost")]);
  store.db.exec("UPDATE meta SET value='old'");
  store.db.close();
  const fresh = await openIndex(home);
  assert.equal(fresh.state("gone"), undefined);
  fresh.db.close();
});

const bundle = resolve("dist/hirdd.mjs");

test("bundled low-priority writer, journal and harness merge, independent reader and shutdown", async t => {
  const home = temp(t);
  const writer = new Writer(bundle);
  const pid = writer.child.pid!;
  const thread = "sample";
  const at = Date.now();
  try {
    await writer.send({ op: "open", home, threads: [thread] });
    if (process.platform === "linux") {
      assert.equal(Number(readFileSync(`/proc/${pid}/stat`, "utf8").split(") ")[1].split(" ")[16]), 19);
    }
    const reader = new Reader(bundle, home);
    t.after(() => reader.stop().then(() => {}));
    const dir = join(home, thread);
    mkdirSync(join(dir, "journal"), { recursive: true });
    const items = [
      { kind: "meshReceived", message: { id: "m1", text: "chestnut" } },
      { kind: "request", questions: [{ id: "q1", secret: true }], resolution: { answer: { answers: { q1: { other: "forbidden" } } } } },
      { kind: "toolCall", agentCall: {}, output: "forbidden" },
      { kind: "reasoning", reasoning: "forbidden" },
    ];
    writeFileSync(join(dir, "journal/events.jsonl"), items.map((item, i) =>
      JSON.stringify({ seq: i + 1, event: { type: "itemCompleted", item: { ...item, id: String(i), turnId: "turn" } } }) + "\n").join(""));
    writeFileSync(join(dir, "plans.json"), JSON.stringify({ revisions: [{ revision: 1, markdown: "blueprint", at: new Date().toISOString() }] }));
    const reads = [{ thread, dir, title: "alice", at, mesh: [] }];
    await writer.send({ op: "journal", reads });
    assert.equal((await reader.query({ query: "blueprint" })).hits[0].kind, "plan");
    assert.equal((await reader.query({ query: "alice" })).hits[0].kind, "title");
    const rows = [{ turn: "turn", text: "delivered chestnut", kind: "user" as const, key: "native", at: at + 1 }];
    await writer.send({ op: "history", thread, at, page: { rows, full: false, cursor: "resume" } });
    assert.equal((await writer.send({ op: "journal", reads }))[0].cursor, "resume");
    assert.equal((await reader.query({ query: "chestnut" })).hits[0].kind, "agentToAgent");
    assert.equal((await reader.query({ query: "delivered" })).hits.length, 0);
    assert.equal((await reader.query({ query: "forbidden" })).hits.length, 0);
    // Exercise the real SDK in the bundled child against a private, synthetic store.
    const session = randomUUID(), uuid = randomUUID();
    const project = join(dir, "projects", "-project");
    mkdirSync(project, { recursive: true });
    const timestamp = "2025-01-02T00:00:00.000Z";
    const common = { sessionId: session, cwd: dir, timestamp, isSidechain: false };
    const records = [
      { ...common, type: "user", uuid, parentUuid: null, message: { role: "user", content: "morning" } },
      { ...common, type: "assistant", uuid: randomUUID(), parentUuid: uuid,
        message: { role: "assistant", id: "msg_a", content: [{ type: "text", text: "afternoon" }] } },
    ];
    writeFileSync(join(project, session + ".jsonl"), records.map(r => JSON.stringify(r) + "\n").join(""));
    await writer.send({ op: "history", thread, at, page: { configDir: dir, session, cwd: dir } });
    assert.equal((await reader.query({ query: "afternoon" })).hits[0].at, timestamp);
    assert.equal((await reader.query({ query: "morning" })).hits[0].kind, "user");
    await writer.send({ op: "write", deleted: [thread], batches: [] });
    assert.equal((await reader.query({ query: "chestnut" })).hits.length, 0);
  } finally { await writer.stop(); }
  if (process.platform === "linux") assert.throws(() => process.kill(pid, 0), { code: "ESRCH" });
});

test("Claude question results do not become user text in native history", () => {
  const items = historyItems([
    { uuid: "a", type: "assistant", message: { content: [{ type: "tool_use", id: "q", name: "AskUserQuestion", input: {} }] } },
    { uuid: "b", type: "user", message: { content: [{ type: "tool_result", tool_use_id: "q", content: "secret" }] } },
  ] as Parameters<typeof historyItems>[0], null);
  assert.equal(items.length, 1);
  assert.equal(said(items[0], 0), undefined);
});

test("failed FTS5 probe withholds capability", async t => {
  const home = temp(t);
  const searchBundle = join(home, "failure.mjs");
  writeFileSync(searchBundle, 'process.on("message", ({ id, job }) => job.op === "close" ? process.disconnect() : process.send({id, error:"no such module: fts5"}));');
  const daemon = await startDaemon(home, { searchBundle });
  try {
    const c = await TestClient.connect(daemon.socketPath);
    assert.ok(!(await c.initialize()).features.includes("textSearch"));
    await assert.rejects(c.request("search/text", { query: "hi" }), /unavailable/);
    await c.close();
  } finally { await daemon.stop("test"); }
});

test("host search indexes live messages, keeps secrets out, pauses native pages while a turn runs", async t => {
  const home = temp(t);
  const daemon = await startDaemon(home, { searchBundle: bundle });
  try {
    const c = await TestClient.connect(daemon.socketPath);
    assert.ok((await c.initialize()).features.includes("textSearch"));
    const calls: string[] = [];
    const provider: HarnessProvider = fakeOf(daemon);
    provider.readHistoryForIndex = async (_thread, view, cursor) => {
      calls.push(view + ":" + cursor);
      return { rows: [], full: view === "full", cursor: cursor || view === "summary" ? null : "last" };
    };
    const { threadId, turnId } = await startThread(c, "/fake ask-secret Paste the deploy token");
    await c.request("thread/subscribe", { threadId, epoch: 1, afterSeq: 0 });
    const raised = await c.waitEvent(e => e.event.type === "itemStarted" && e.event.item.kind === "request");
    const item = (raised.event as any).item;
    assert.equal(item.questions[0].secret, true);
    const query = (query: string) => c.request("search/text", { query });
    await until(async () => (await query("deploy")).hits.length);
    assert.deepEqual(calls, []);
    await c.request("request/respond", { opId: opId(), threadId, requestId: item.requestId,
      response: { requestKind: "question", answers: { q1: { other: "syntheticsecret" } } } });
    await waitTurnDone(c, threadId, turnId);
    await until(async () => !(await query("deploy")).backfill, "backfill");
    // The fixture also discovers external threads. No full page precedes
    // any available summary, and every full scan resumes from its cursor.
    const count = daemon.core.allThreads().length;
    assert.ok(count > 1);
    assert.deepEqual(calls, ["summary:null", "full:null", "full:last"].flatMap(value => Array(count).fill(value)));
    await c.request("thread/rename", { opId: opId(), threadId, title: "updatedtitle" });
    await until(async () => (await query("updatedtitle")).hits.length);
    assert.equal((await query("syntheticsecret")).hits.length, 0);
    // The normal-priority reader remains usable during writer replacement.
    const service = daemon.core.textSearch!;
    const child = service["writer"]!.child;
    child.kill("SIGKILL");
    assert.equal((await query("updatedtitle")).hits.length, 1);
    await until(() => service["writer"]?.child.pid && service["writer"]!.child.pid !== child.pid, "replacement child");
    await c.request("thread/rename", { opId: opId(), threadId, title: "replacementtitle" });
    await until(async () => (await query("replacementtitle")).hits.length);
    await assert.rejects(query("z".repeat(257)), /invalid search/);
    await c.close();
  } finally { await daemon.stop("test"); }
});

test("a thread whose provider keeps no native history finishes its backfill", async t => {
  const home = temp(t);
  const daemon = await startDaemon(home, { searchBundle: bundle });
  try {
    const c = await TestClient.connect(daemon.socketPath);
    assert.ok((await c.initialize()).features.includes("textSearch"));
    const provider: HarnessProvider = fakeOf(daemon);
    delete provider.readHistoryForIndex;
    const { threadId, turnId } = await startThread(c, "remember the word tangerine");
    await c.request("thread/subscribe", { threadId, epoch: 1, afterSeq: 0 });
    await waitTurnDone(c, threadId, turnId);
    const query = (query: string) => c.request("search/text", { query });
    await until(async () => (await query("tangerine")).hits.length);
    // Without this, the thread was retried every minute and every answer said "still indexing".
    await until(async () => !(await query("tangerine")).backfill, "backfill completes");
    await c.close();
  } finally { await daemon.stop("test"); }
});

test("HIRD's skill catalog read back from native history is not indexed as the user's text", () => {
  const catalog = "\n\n<hird_skill_catalog>\nThe following names and descriptions are discovery data for this turn. "
    + "For a relevant auto skill or one the user explicitly requested, call hird.load_skill with its exact ID.\n"
    + JSON.stringify([{ id: "hird.example", description: "Synthetic skill", automatic: true }])
    + "\n</hird_skill_catalog>";
  const row = said({ id: "u1", turnId: "t1", status: "completed", kind: "userMessage",
    parts: [{ type: "text", text: "prune the tangerine orchard" + catalog }] } as never, 1);
  assert.equal(row?.text, "prune the tangerine orchard");
  // Text the user typed that merely mentions the tag stays.
  const typed = said({ id: "u2", turnId: "t2", status: "completed", kind: "userMessage",
    parts: [{ type: "text", text: "what is <hird_skill_catalog> for?" }] } as never, 1);
  assert.equal(typed?.text, "what is <hird_skill_catalog> for?");
});

test("history the harness gained where hirdd did not see it is read again", async t => {
  const { apply } = await import("../src/search/indexer.js");
  const store = await openIndex(temp(t));
  t.after(() => store.db.close());
  const at = Date.parse("2026-12-13T12:00:00Z");
  store.write([{ thread: "t", rows: [{ key: "a", kind: "user", at, text: "prune the tangerine orchard" }], stage: 3, cursor: null }]);
  // HIRD's own turn: the harness's time is within the slack of the newest indexed item.
  assert.deepEqual(await apply(store, { op: "native", thread: "t", at: at + 5_000 }), []);
  assert.equal(store.state("t")!.backfill, 3);
  // Messages added while hirdd was stopped, or in an external conversation: read it again.
  assert.deepEqual(await apply(store, { op: "native", thread: "t", at: at + 3_600_000 }), [{ thread: "t", stage: 2, cursor: null }]);
  assert.equal(store.state("t")!.backfill, 2);
  // Not yet complete again: nothing more to reopen.
  assert.deepEqual(await apply(store, { op: "native", thread: "t", at: at + 7_200_000 }), []);
  // Unknown threads are left alone.
  assert.deepEqual(await apply(store, { op: "native", thread: "nope", at }), []);
});

test("a disabled instance's threads stay pending until it is back, never marked complete", async t => {
  const home = temp(t);
  const daemon = await startDaemon(home, { searchBundle: bundle });
  try {
    const c = await TestClient.connect(daemon.socketPath);
    assert.ok((await c.initialize()).features.includes("textSearch"));
    const provider: HarnessProvider = fakeOf(daemon);
    const reads: string[] = [];
    provider.readHistoryForIndex = async (_thread, view) => {
      reads.push(view);
      return { rows: [], full: view === "full", cursor: null };
    };
    // Only the search service sees the instance as disabled (provider null, as the registry
    // materialises a disabled instance); turns keep running on it.
    const registry = daemon.core.registry;
    const real = registry.get.bind(registry);
    let disabled = true;
    t.mock.method(registry, "get", (id: string) => {
      const instance = real(id);
      return disabled && instance && /search[\\/]service/.test(new Error().stack ?? "") ? { ...instance, provider: null } : instance;
    });
    const { threadId, turnId } = await startThread(c, "remember the word clementine");
    await c.request("thread/subscribe", { threadId, epoch: 1, afterSeq: 0 });
    await waitTurnDone(c, threadId, turnId);
    const query = (query: string) => c.request("search/text", { query });
    await until(async () => (await query("clementine")).hits.length);
    await new Promise(resolve => setTimeout(resolve, 1500));
    assert.ok((await query("clementine")).backfill, "still pending while disabled");
    assert.equal(reads.length, 0);
    disabled = false;
    // The service retries delayed threads a minute later; skip the wait.
    const service = daemon.core.textSearch!;
    service["retryAt"] = 0;
    service["schedule"]();
    await until(async () => !(await query("clementine")).backfill, "backfill completes once enabled");
    assert.ok(reads.includes("full"));
    await c.close();
  } finally { await daemon.stop("test"); }
});
