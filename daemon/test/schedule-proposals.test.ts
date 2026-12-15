// `propose_schedule` (P627 slice 2): an agent proposes a schedule as a request to the user; only
// the user's answer from a client saves it (docs/10-agent-mesh.md, docs/07-ui.md#schedules-tab).

import { test, type TestContext } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import type { Item, Schedule, ScheduleDraft } from "../src/protocol/generated/types.js";
import type { ScheduleClock } from "../src/session/schedules.js";
import type { Daemon } from "../src/session/daemon.js";
import { TOOL_NAMES, TOOLS } from "../src/mesh/tools.js";
import { FAKE, fakeOf, opId, RpcFailure, startDaemon, TestClient, text, tmpHome, until } from "./helpers.js";
import { itemsOf, untilIdle } from "./mesh-helpers.js";

class Clock implements ScheduleClock {
  constructor(private time: number) {}
  now(): number { return this.time; }
  after(): () => void { return () => {}; }
}

const MODES = JSON.stringify([
  { id: "fake-readonly", displayName: "Fake: read only", autonomy: "readOnly", tier: "readOnly" },
  { id: "fake-ask", displayName: "Fake: ask first", isDefault: true, autonomy: "ask", tier: "ask" },
  { id: "fake-auto", displayName: "Fake: auto", autonomy: "workspace", tier: "auto" },
  { id: "fake-full", displayName: "Fake: full access", autonomy: "full", tier: "fullAccess" },
]);

const WEEKDAYS = [1, 2, 3, 4, 5];
const isDivider = (item: Item) => item.kind === "notice" && (item.details as { type?: string } | undefined)?.type === "scheduleRun";

async function setup(t: TestContext) {
  const home = tmpHome("sp-");
  const cwd = mkdtempSync(path.join(os.tmpdir(), "sp-cwd-"));
  writeFileSync(path.join(home, "instances.json"), JSON.stringify({
    instances: [{ id: FAKE, kind: "fake", enabled: true, backend: "auto", implicit: true, env: { FAKE_MODES: MODES } }],
  }));
  const options = { idleTimeoutMs: 0, schedules: { clock: new Clock(Date.UTC(2026, 11, 14, 7, 0)) } };
  let d: Daemon = await startDaemon(home, options);
  const clients: TestClient[] = [];
  const connect = async () => {
    const c = await TestClient.connect(d.socketPath);
    clients.push(c);
    await c.initialize("sp-test", "test-host", false, []);
    return c;
  };
  let c = await connect();
  t.after(async () => {
    for (const client of clients) await client.close();
    await d.stop("proposal test");
    rmSync(home, { recursive: true, force: true });
    rmSync(cwd, { recursive: true, force: true });
  });
  /** A thread in `cwd`, idle after its first turn. */
  const thread = async (extra: Record<string, unknown> = {}, message = "/fake say Ready") => {
    const { threadId } = await c.request("thread/start", { opId: opId(), instance: FAKE, cwd, input: text(message), agents: "allow", ...extra });
    await untilIdle(d, threadId);
    return threadId as string;
  };
  /** Calls a hird tool as `threadId`, authenticated by that thread's own ticket. */
  const tool = (threadId: string, name: string, args: Record<string, unknown>) =>
    fakeOf(d).meshAttachment(d.core.thread(threadId)!.record.native)!.call({ tool: name, args });
  const propose = (threadId: string, args: Record<string, unknown> = {}) => tool(threadId, "propose_schedule", {
    title: "Morning check", days: WEEKDAYS, hour: 8, prompt: "/fake say Check the build", ...args,
  });
  const proposals = (threadId: string) => [...d.core.thread(threadId)!.requests.values()].filter((r) => r.requestKind === "scheduleProposal");
  const pending = (threadId: string) => proposals(threadId).filter((r) => r.state === "pending");
  const respond = (threadId: string, requestId: string, response: Record<string, unknown>, op = opId()) =>
    c.request("request/respond", { opId: op, threadId, requestId, response: { requestKind: "scheduleProposal", ...response } });
  const list = async (): Promise<Schedule[]> => (await c.request("schedule/list", {})).schedules;
  /** HIRD's notices to `threadId` about itself. */
  const notices = (threadId: string) => d.mesh.store.inbox(threadId, ["pending", "offered", "consumed", "dispatching"])
    .filter((r) => r.message.kind === "notice").map((r) => ({ from: r.message.from, text: r.message.text }));
  return {
    home, cwd, thread, tool, propose, proposals, pending, respond, list, notices,
    get d() { return d; },
    get c() { return c; },
    async restart(whileDown?: () => void) {
      for (const client of clients.splice(0)) await client.close();
      await d.stop("restart");
      whileDown?.();
      d = await startDaemon(home, options);
      c = await connect();
    },
  };
}

function refusedWith(result: { text: string; isError: boolean }, pattern: RegExp): void {
  assert.equal(result.isError, true, result.text);
  assert.match(result.text, pattern);
}

test("propose_schedule is advertised with only the arguments an agent may give", () => {
  assert.ok(TOOL_NAMES.has("propose_schedule"));
  const def = TOOLS.find((x) => x.name === "propose_schedule")!;
  assert.deepEqual(Object.keys(def.inputSchema.properties).sort(), ["days", "hour", "minute", "mode", "prompt", "runMode", "title"]);
  assert.deepEqual(def.inputSchema.required, ["title", "days", "hour", "prompt"]);
  assert.equal(def.inputSchema.additionalProperties, false);
});

test("a proposal is a pending request stamped from the proposing thread, and the tool returns at once", async (t) => {
  const s = await setup(t);
  const { project } = await s.c.request("project/create", { opId: opId(), folder: s.cwd, name: "Proj" });
  const threadId = await s.thread({ mode: "fake-auto" });
  const result = await s.propose(threadId, { minute: 30 });
  assert.equal(result.isError, false, result.text);
  const zone = Intl.DateTimeFormat().resolvedOptions().timeZone || "UTC";
  assert.equal(result.text, `Proposed to the user as a schedule: Morning check, Weekdays 08:30 (${zone}). Nothing runs until the user saves it; you will be told what they decide.`);
  const [rec] = s.pending(threadId);
  assert.ok(rec, "a pending scheduleProposal request");
  assert.match(rec.requestId, /^sp-/);
  const request = rec.raised!.request;
  assert.equal(request.requestKind, "scheduleProposal");
  const draft = (request as { draft: ScheduleDraft }).draft;
  assert.deepEqual(draft.when, { type: "weekly", days: WEEKDAYS, hour: 8, minute: 30, timeZone: zone });
  assert.equal(draft.instance, FAKE);
  assert.equal(draft.cwd, s.cwd);
  assert.equal(draft.project, project.id);
  assert.equal(draft.mode, "fake-auto", "the thread's own mode by default");
  assert.equal(draft.runMode, "newThread");
  assert.equal(draft.prompt, "/fake say Check the build");
  // Listed like any request: on the thread's transcript as a card, and in Needs you.
  const card = (await itemsOf(s.c, threadId)).find((i) => i.kind === "request" && (i as { requestId?: string }).requestId === rec.requestId);
  assert.ok(card, "the proposal card is journaled");
  assert.equal(s.d.core.summaryOf(s.d.core.thread(threadId)!).state, "needsAttention");
  assert.deepEqual(await s.list(), [], "nothing is saved by a proposal");
});

test("a pending proposal holds nothing: the user's message starts a turn, and the proposal can still be answered", async (t) => {
  const s = await setup(t);
  const threadId = await s.thread();
  await s.propose(threadId);
  const [rec] = s.pending(threadId);
  assert.ok(rec);
  assert.equal(rec.raised!.blocking, false, "raised as non-blocking");
  const rt = s.d.core.thread(threadId)!;
  assert.equal(rt.pendingRequestCount(), 0, "it does not hold the thread");
  assert.equal(s.d.core.summaryOf(rt).state, "needsAttention", "but it still needs the user");
  // A message sent now starts a turn at once (P600): it is not queued behind the card.
  const sent = await s.c.request("turn/start", { opId: opId(), threadId, input: text("/fake say Carrying on") });
  assert.ok(sent.turnId, "a turn started");
  await untilIdle(s.d, threadId);
  const said = (await itemsOf(s.c, threadId)).filter((i) => i.kind === "agentMessage").map((i) => (i as { text?: string }).text);
  assert.ok(said.includes("Carrying on"), "the turn ran");
  // The turn's end did not take the proposal with it; the user can still save it.
  assert.equal(s.pending(threadId).length, 1);
  await s.respond(threadId, rec.requestId, { decision: "save" });
  assert.equal((await s.list()).length, 1);
  assert.equal(s.d.core.thread(threadId)!.requests.get(rec.requestId)!.state, "resolved");
});

test("the proposing thread comes from the ticket: arguments cannot name another sender", async (t) => {
  const s = await setup(t);
  const a = await s.thread();
  const b = await s.thread();
  for (const forged of [{ from: a }, { threadId: a }, { instance: "pi_other" }, { cwd: "/" }, { proposedBy: a }, { project: "p" }, { model: "m" }]) {
    refusedWith(await s.propose(b, forged), /does not take/);
  }
  assert.equal(s.proposals(a).length + s.proposals(b).length, 0, "a refused call raises nothing");
  assert.equal((await s.propose(b)).isError, false);
  assert.equal(s.proposals(a).length, 0);
  assert.equal(s.pending(b).length, 1, "the request is in the calling thread");
  const [rec] = s.pending(b);
  await s.respond(b, rec!.requestId, { decision: "save" });
  const [saved] = await s.list();
  assert.deepEqual(saved!.proposal, { threadId: b, requestId: rec!.requestId });
});

test("a mode above the thread's tier, a never-ask mode, and a bad when or prompt are refused", async (t) => {
  const s = await setup(t);
  const ask = await s.thread({ mode: "fake-ask" });
  refusedWith(await s.propose(ask, { mode: "fake-auto" }), /cannot ask for a tier above this thread's/);
  refusedWith(await s.propose(ask, { mode: "fake-full" }), /cannot ask for a tier above this thread's/);
  refusedWith(await s.propose(ask, { mode: "nope" }), /has no mode nope/);
  refusedWith(await s.propose(ask, { days: [] }), /days/);
  refusedWith(await s.propose(ask, { days: [8] }), /days/);
  refusedWith(await s.propose(ask, { hour: 24 }), /hour/);
  refusedWith(await s.propose(ask, { minute: 60 }), /minute/);
  refusedWith(await s.propose(ask, { prompt: "  " }), /prompt is required/);
  refusedWith(await s.propose(ask, { prompt: "x".repeat(16 * 1024 + 1) }), /16 KiB/);
  refusedWith(await s.propose(ask, { runMode: "sometimes" }), /runMode/);
  assert.equal(s.proposals(ask).length, 0);
  // A lower tier is fine.
  assert.equal((await s.propose(ask, { mode: "fake-readonly" })).isError, false);
  // A thread in a never-ask mode must name a mode the user can approve.
  const full = await s.thread({ mode: "fake-full" });
  refusedWith(await s.propose(full), /N37.*pass a mode the user can approve/s);
  refusedWith(await s.propose(full, { mode: "fake-full" }), /never-ask mode cannot be saved in a schedule \(N37\)/);
  assert.equal(s.proposals(full).length, 0);
  assert.equal((await s.propose(full, { mode: "fake-ask" })).isError, false);
  assert.equal((s.pending(full)[0]!.raised!.request as { draft: ScheduleDraft }).draft.mode, "fake-ask");
});

test("a proposal outlives its turn and a restart, and HIRD never answers it", async (t) => {
  const s = await setup(t);
  const threadId = await s.thread({}, "/fake mesh propose_schedule {\"title\":\"Nightly\",\"days\":[1,2,3,4,5,6,7],\"hour\":2,\"prompt\":\"/fake say Nightly\"}\n/fake say done");
  const [rec] = s.pending(threadId);
  assert.ok(rec, "raised from inside a running turn");
  assert.ok(rec.turnId, "it belongs to the turn that raised it");
  const tools = (await itemsOf(s.c, threadId)).filter((i) => i.kind === "toolCall" && (i as { title?: string }).title === "hird.propose_schedule");
  assert.equal(tools.length, 1);
  assert.notEqual(tools[0]!.status, "failed");
  // The turn ended with the request pending: not expired, not cancelled.
  assert.equal(s.pending(threadId).length, 1);
  await s.restart();
  const after = s.pending(threadId);
  assert.equal(after.length, 1, "still pending after a restart");
  assert.equal(after[0]!.requestId, rec.requestId);
  assert.equal(after[0]!.resolution, undefined, "HIRD did not answer it");
  assert.equal(s.d.core.summaryOf(s.d.core.thread(threadId)!).state, "needsAttention");
  await s.respond(threadId, rec.requestId, { decision: "save" });
  const [saved] = await s.list();
  assert.equal(saved!.draft.title, "Nightly");
});

test("save as proposed: saved like schedule/save, the answer records the schedule, the agent is told by HIRD", async (t) => {
  const s = await setup(t);
  const threadId = await s.thread();
  await s.propose(threadId);
  const [rec] = s.pending(threadId);
  await s.respond(threadId, rec!.requestId, { decision: "save" });
  const [saved] = await s.list();
  assert.ok(saved);
  assert.equal(saved.draft.title, "Morning check");
  assert.equal(saved.paused, false);
  assert.ok(saved.nextRunAt);
  assert.equal(saved.threadId, undefined, "a new-thread schedule continues no thread");
  assert.deepEqual(saved.proposal, { threadId, requestId: rec!.requestId });
  const resolved = s.d.core.thread(threadId)!.requests.get(rec!.requestId)!;
  assert.equal(resolved.state, "resolved");
  assert.equal(resolved.resolution!.by, "client");
  assert.deepEqual(resolved.resolution!.answer, { requestKind: "scheduleProposal", decision: "save", scheduleId: saved.id });
  await until(() => s.c.notifications.some((n) => n.method === "schedule/changed" && n.params.schedule?.id === saved.id), "schedule/changed");
  const self = s.d.mesh.addressOf(threadId);
  const told = await until(() => s.notices(threadId)[0], "the outcome notice");
  assert.equal(told.from, self, "a notice from HIRD about the thread itself, not from another agent");
  assert.equal(told.text, "The user saved the schedule you proposed: \"Morning check\" (Weekdays 08:00). It runs as the user's own prompt; only the user can change, pause or delete it.");
  // The agent reads it as HIRD's, not the user's.
  await s.c.request("turn/start", { opId: opId(), threadId, input: text("/fake mesh-wait timeoutSecs=1") });
  await untilIdle(s.d, threadId);
  const wait = (await itemsOf(s.c, threadId)).filter((i) => i.kind === "toolCall" && (i as { title?: string }).title === "hird.wait").at(-1) as { output?: string };
  assert.match(String(wait.output), /notice from HIRD about/);
  assert.match(String(wait.output), /The user saved the schedule you proposed/);
});

test("save edited: the user's draft is saved and recorded; sameThread continues the proposing thread", async (t) => {
  const s = await setup(t);
  const threadId = await s.thread();
  await s.propose(threadId, { runMode: "sameThread", prompt: "/fake say Again" });
  const [rec] = s.pending(threadId);
  const proposed = (rec!.raised!.request as { draft: ScheduleDraft }).draft;
  const edited: ScheduleDraft = { ...proposed, title: "Edited", when: { type: "weekly", days: [6, 7], hour: 9, minute: 15, timeZone: "UTC" } };
  await s.respond(threadId, rec!.requestId, { decision: "save", draft: edited });
  const [saved] = await s.list();
  assert.equal(saved!.draft.title, "Edited");
  assert.deepEqual(saved!.draft.when, edited.when);
  assert.equal(saved!.threadId, threadId, "sameThread: the proposing thread is the one continued");
  const answer = s.d.core.thread(threadId)!.requests.get(rec!.requestId)!.resolution!.answer as unknown as Record<string, unknown>;
  assert.equal(answer.decision, "save");
  assert.equal(answer.scheduleId, saved!.id);
  assert.deepEqual((answer.draft as ScheduleDraft).when, edited.when);
  const told = await until(() => s.notices(threadId)[0], "the outcome notice");
  assert.equal(told.text, "The user saved the schedule you proposed: \"Edited\" (Weekends 09:15), after editing it. It runs as the user's own prompt; only the user can change, pause or delete it.");
  // A run continues the proposing thread; its divider names it.
  const ran = (await s.c.request("schedule/runNow", { opId: opId(), id: saved!.id })).schedule as Schedule;
  assert.equal(ran.runs![0]!.outcome, "started", ran.runs![0]!.message ?? undefined);
  assert.equal(ran.runs![0]!.threadId, threadId);
  await untilIdle(s.d, threadId);
  const divider = (await itemsOf(s.c, threadId)).find(isDivider) as Extract<Item, { kind: "notice" }>;
  const title = s.d.core.summaryOf(s.d.core.thread(threadId)!).title;
  assert.equal(divider.text, `Started by schedule · Run now · proposed by ${title}`);
  assert.deepEqual((divider.details as { proposedBy?: unknown }).proposedBy, { threadId, title });
});

test("an edited draft is checked like schedule/save: a never-ask mode is refused and nothing is saved", async (t) => {
  const s = await setup(t);
  const threadId = await s.thread();
  await s.propose(threadId);
  const [rec] = s.pending(threadId);
  const proposed = (rec!.raised!.request as { draft: ScheduleDraft }).draft;
  await assert.rejects(s.respond(threadId, rec!.requestId, { decision: "save", draft: { ...proposed, mode: "fake-full" } }), (e: unknown) => {
    assert.ok(e instanceof RpcFailure);
    assert.equal(e.error.code, "policy_denied");
    return true;
  });
  assert.deepEqual(await s.list(), []);
  assert.equal(s.pending(threadId).length, 1, "still pending: the user can answer again");
  await s.respond(threadId, rec!.requestId, { decision: "save", draft: { ...proposed, mode: "fake-readonly" } });
  assert.equal((await s.list())[0]!.draft.mode, "fake-readonly");
});

test("dismiss: nothing saved, nothing left behind; the agent is told", async (t) => {
  const s = await setup(t);
  const threadId = await s.thread();
  await s.propose(threadId);
  const [rec] = s.pending(threadId);
  await s.respond(threadId, rec!.requestId, { decision: "dismiss" });
  assert.deepEqual(await s.list(), []);
  const resolved = s.d.core.thread(threadId)!.requests.get(rec!.requestId)!;
  assert.deepEqual(resolved.resolution!.answer, { requestKind: "scheduleProposal", decision: "dismiss" });
  const told = await until(() => s.notices(threadId)[0], "the outcome notice");
  assert.equal(told.text, "The user dismissed the proposed schedule \"Morning check\" (Weekdays 08:00). Nothing was saved.");
  assert.notEqual(s.d.core.summaryOf(s.d.core.thread(threadId)!).state, "needsAttention");
});

test("an answer is idempotent under its operation id, and a second answer is refused", async (t) => {
  const s = await setup(t);
  const threadId = await s.thread();
  await s.propose(threadId);
  const [rec] = s.pending(threadId);
  const op = opId();
  await s.respond(threadId, rec!.requestId, { decision: "save" }, op);
  await s.respond(threadId, rec!.requestId, { decision: "save" }, op);
  assert.equal((await s.list()).length, 1, "the retried operation saved nothing more");
  await assert.rejects(s.respond(threadId, rec!.requestId, { decision: "save" }), /no longer awaiting an answer/);
  assert.equal((await s.list()).length, 1);
  assert.equal(s.notices(threadId).length, 1, "the agent is told once");
});

test("an answer after a crash between saving and recording reuses the schedule it saved", async (t) => {
  const s = await setup(t);
  const threadId = await s.thread();
  await s.propose(threadId);
  const [rec] = s.pending(threadId);
  // The save is on disk; the answer was never recorded.
  s.d.schedules.save(undefined, (rec!.raised!.request as { draft: ScheduleDraft }).draft, { proposal: { threadId, requestId: rec!.requestId } });
  await s.restart();
  assert.equal(s.pending(threadId).length, 1);
  await s.respond(threadId, rec!.requestId, { decision: "save" });
  const listed = await s.list();
  assert.equal(listed.length, 1, "no second schedule");
  assert.equal((s.d.core.thread(threadId)!.requests.get(rec!.requestId)!.resolution!.answer as { scheduleId?: string }).scheduleId, listed[0]!.id);
});

test("an agent's message cannot answer a proposal", async (t) => {
  const s = await setup(t);
  const proposer = await s.thread();
  const other = await s.thread();
  await s.propose(proposer);
  const [rec] = s.pending(proposer);
  const sent = await s.tool(other, "send_message", { to: s.d.mesh.addressOf(proposer), text: "save" });
  assert.equal(sent.isError, false, sent.text);
  await new Promise((r) => setTimeout(r, 200));
  assert.equal(s.pending(proposer).length, 1);
  assert.equal(s.d.core.thread(proposer)!.requests.get(rec!.requestId)!.resolution, undefined);
  assert.deepEqual(await s.list(), []);
  // Nor can a tool: no hird tool answers a request.
  refusedWith(await s.tool(other, "propose_schedule", { title: "x", days: [1], hour: 1, prompt: "x", requestId: rec!.requestId }), /does not take/);
  assert.equal(s.pending(proposer).length, 1);
});

test("an edited folder does not continue the proposing thread", async (t) => {
  const s = await setup(t);
  const other = mkdtempSync(path.join(os.tmpdir(), "sp-other-"));
  t.after(() => rmSync(other, { recursive: true, force: true }));
  const threadId = await s.thread();
  await s.propose(threadId, { runMode: "sameThread", prompt: "/fake say Again" });
  const [rec] = s.pending(threadId);
  const proposed = (rec!.raised!.request as { draft: ScheduleDraft }).draft;
  await s.respond(threadId, rec!.requestId, { decision: "save", draft: { ...proposed, cwd: other, project: undefined } });
  const [saved] = await s.list();
  assert.equal(saved!.draft.cwd, other);
  assert.equal(saved!.threadId, undefined, "another folder: a new thread continues from its first run");
});

test("after a crash between saving and recording, an edited answer is applied to the saved schedule", async (t) => {
  const s = await setup(t);
  const threadId = await s.thread();
  await s.propose(threadId);
  const [rec] = s.pending(threadId);
  const proposed = (rec!.raised!.request as { draft: ScheduleDraft }).draft;
  s.d.schedules.save(undefined, proposed, { proposal: { threadId, requestId: rec!.requestId } });
  await s.restart();
  await s.respond(threadId, rec!.requestId, { decision: "save", draft: { ...proposed, title: "Edited after the crash" } });
  const listed = await s.list();
  assert.equal(listed.length, 1, "no second schedule");
  assert.equal(listed[0]!.draft.title, "Edited after the crash", "the confirmed edit is the one saved");
});

test("a run cut off in the proposing thread is recovered from its divider", async (t) => {
  const s = await setup(t);
  const threadId = await s.thread();
  await s.propose(threadId, { runMode: "sameThread", prompt: "/fake say Again" });
  const [rec] = s.pending(threadId);
  await s.respond(threadId, rec!.requestId, { decision: "save" });
  const [saved] = await s.list();
  const ran = (await s.c.request("schedule/runNow", { opId: opId(), id: saved!.id })).schedule as Schedule;
  assert.equal(ran.runs![0]!.threadId, threadId);
  await untilIdle(s.d, threadId);
  const divider = (await itemsOf(s.c, threadId)).find(isDivider)!;
  // As if hirdd had stopped after the divider was journaled but before the run was recorded.
  await s.restart(() => {
    const file = path.join(s.home, "schedules.json");
    const stored = JSON.parse(readFileSync(file, "utf8"));
    stored.schedules[0].runs = [];
    stored.schedules[0].inFlight = { at: "2026-12-14T07:00:00.000Z", manual: true, noticeId: divider.id };
    writeFileSync(file, JSON.stringify(stored));
  });
  const [after] = await s.list();
  assert.equal(after!.runs![0]!.outcome, "started");
  assert.equal(after!.runs![0]!.threadId, threadId);
});
