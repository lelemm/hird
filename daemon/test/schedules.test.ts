import { test, type TestContext } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import type { Item, Schedule, ScheduleDraft } from "../src/protocol/generated/types.js";
import { nextWeekly, whenInWords, type ScheduleClock } from "../src/session/schedules.js";
import type { Daemon } from "../src/session/daemon.js";
import { FAKE, fakeOf, opId, sleep, startDaemon, TestClient, tmpHome, until } from "./helpers.js";
import { itemsOf, untilIdle } from "./mesh-helpers.js";
import { RpcFailure } from "./helpers.js";

class Clock implements ScheduleClock {
  private readonly timers = new Map<() => void, number>();
  constructor(private time: number) {}
  now(): number { return this.time; }
  after(delay: number, fn: () => void): () => void {
    this.timers.set(fn, this.time + delay);
    return () => this.timers.delete(fn);
  }
  /** Moves time forward, firing timers in order (a re-armed timer fires in the same move). */
  advanceTo(time: number): void {
    assert.ok(time >= this.time);
    for (;;) {
      const next = [...this.timers].filter(([, due]) => due <= time).sort((a, b) => a[1] - b[1])[0];
      if (!next) break;
      this.time = Math.max(this.time, next[1]);
      this.timers.delete(next[0]);
      next[0]();
    }
    this.time = time;
  }
}

// Monday 2026-12-14, 07:59 UTC.
const MONDAY_0759 = Date.UTC(2026, 11, 14, 7, 59);
const EVERY_DAY = [1, 2, 3, 4, 5, 6, 7];
const ALL_MODES = JSON.stringify([
  { id: "fake-ask", displayName: "Fake: ask first", isDefault: true, autonomy: "ask", tier: "ask" },
  { id: "fake-full", displayName: "Fake: full access", autonomy: "full", tier: "fullAccess" },
  { id: "fake-legacy-bypass", displayName: "Fake: bypass", skipsApprovals: true },
]);

const isDivider = (item: Item) => item.kind === "notice" && (item.details as { type?: string } | undefined)?.type === "scheduleRun";

async function setup(t: TestContext, extra: { idleTimeoutMs?: number; modes?: string } = {}) {
  const home = tmpHome("sched-");
  const cwd = mkdtempSync(path.join(os.tmpdir(), "sched-cwd-"));
  const clock = new Clock(MONDAY_0759);
  writeFileSync(path.join(home, "instances.json"), JSON.stringify({
    instances: [{ id: FAKE, kind: "fake", enabled: true, backend: "auto", implicit: true, env: { FAKE_MODES: extra.modes ?? ALL_MODES } }],
  }));
  const options = { idleTimeoutMs: extra.idleTimeoutMs ?? 0, schedules: { clock } };
  let d: Daemon = await startDaemon(home, options);
  const clients: TestClient[] = [];
  async function connect(features?: string[]) {
    const c = await TestClient.connect(d.socketPath);
    clients.push(c);
    const hello = await c.initialize("sched-test", "test-host", false, features ?? []);
    return { c, hello };
  }
  let c = (await connect()).c;
  t.after(async () => {
    for (const client of clients) await client.close();
    await d.stop("schedule test");
    rmSync(home, { recursive: true, force: true });
    rmSync(cwd, { recursive: true, force: true });
  });
  const draft = (over: Partial<ScheduleDraft> = {}): ScheduleDraft => ({
    title: "", when: { type: "weekly", days: EVERY_DAY, hour: 8, minute: 0, timeZone: "UTC" },
    instance: FAKE, cwd, prompt: "/fake say Morning report", runMode: "newThread", ...over,
  });
  const save = async (over: Partial<ScheduleDraft> = {}, id?: string): Promise<Schedule> =>
    (await c.request("schedule/save", { opId: opId(), ...(id ? { id } : {}), draft: draft(over) })).schedule;
  const runNow = async (id: string): Promise<Schedule> => (await c.request("schedule/runNow", { opId: opId(), id })).schedule;
  const list = async (): Promise<Schedule[]> => (await c.request("schedule/list", {})).schedules;
  return {
    home, cwd, clock, draft, save, runNow, list, connect,
    get d() { return d; },
    get c() { return c; },
    set c(next: TestClient) { c = next; },
    async restart(whileDown?: () => void) {
      for (const client of clients.splice(0)) await client.close();
      await d.stop("restart");
      whileDown?.();
      d = await startDaemon(home, options);
      c = (await connect()).c;
    },
  };
}

// ── Next-run computation ─────────────────────────────────────────────────────────────────

test("next run: days and an hour in the schedule's time zone", () => {
  const weekdays = { type: "weekly" as const, days: [1, 2, 3, 4, 5], hour: 8, minute: 0, timeZone: "America/Sao_Paulo" };
  // Friday 2026-12-11 12:00 São Paulo (UTC-3) → Monday 08:00 São Paulo = 11:00Z.
  assert.equal(new Date(nextWeekly(weekdays, Date.UTC(2026, 11, 11, 15, 0))).toISOString(), "2026-12-14T11:00:00.000Z");
  // Monday 07:00 São Paulo → the same day.
  assert.equal(new Date(nextWeekly(weekdays, Date.UTC(2026, 11, 14, 10, 0))).toISOString(), "2026-12-14T11:00:00.000Z");
  // Exactly at the due time: strictly after, so Tuesday.
  assert.equal(new Date(nextWeekly(weekdays, Date.UTC(2026, 11, 14, 11, 0))).toISOString(), "2026-12-15T11:00:00.000Z");
  // A zone ahead of UTC across the date line: Tokyo Monday 08:00 is Sunday 23:00Z.
  const tokyo = { ...weekdays, timeZone: "Asia/Tokyo" };
  assert.equal(new Date(nextWeekly(tokyo, Date.UTC(2026, 11, 13, 12, 0))).toISOString(), "2026-12-13T23:00:00.000Z");
  assert.equal(whenInWords(weekdays), "Weekdays 08:00");
  assert.equal(whenInWords({ ...weekdays, days: EVERY_DAY, hour: 7, minute: 5 }), "Every day 07:05");
  assert.equal(whenInWords({ ...weekdays, days: [6, 7] }), "Weekends 08:00");
  assert.equal(whenInWords({ ...weekdays, days: [4, 1] }), "Mon, Thu 08:00");
});

test("next run: daylight saving changes in New York", () => {
  const ny = (hour: number, minute: number, days = [7]) => ({ type: "weekly" as const, days, hour, minute, timeZone: "America/New_York" });
  // Sunday 2026-03-08: clocks go from 02:00 EST to 03:00 EDT. 02:30 does not exist: run at 03:30 EDT.
  assert.equal(new Date(nextWeekly(ny(2, 30), Date.UTC(2026, 2, 7, 12))).toISOString(), "2026-03-08T07:30:00.000Z");
  // 08:00 that day is EDT (UTC-4); the Sunday before it was EST (UTC-5).
  assert.equal(new Date(nextWeekly(ny(8, 0), Date.UTC(2026, 2, 7, 12))).toISOString(), "2026-03-08T12:00:00.000Z");
  assert.equal(new Date(nextWeekly(ny(8, 0), Date.UTC(2026, 2, 1, 0))).toISOString(), "2026-03-01T13:00:00.000Z");
  // Sunday 2026-11-01: clocks go back from 02:00 EDT to 01:00 EST. 01:30 happens twice: the first.
  assert.equal(new Date(nextWeekly(ny(1, 30), Date.UTC(2026, 9, 31, 12))).toISOString(), "2026-11-01T05:30:00.000Z");
  // After the first 01:30 has passed, the next is a week later, not the repeated hour.
  assert.equal(new Date(nextWeekly(ny(1, 30), Date.UTC(2026, 10, 1, 5, 30))).toISOString(), "2026-11-08T06:30:00.000Z");
});

// ── The daemon ───────────────────────────────────────────────────────────────────────────

test("the schedules capability is advertised", async (t) => {
  const s = await setup(t);
  const { hello } = await s.connect();
  assert.ok(hello.features.includes("schedules"));
});

test("a schedule fires with no client attached and starts a thread with the user's prompt", async (t) => {
  const s = await setup(t, { idleTimeoutMs: 50 });
  const saved = await s.save({ title: "Morning" });
  assert.equal(saved.nextRunAt, "2026-12-14T08:00:00.000Z");
  assert.equal(saved.paused, false);
  assert.deepEqual(saved.runs, []);
  await s.c.close();
  await sleep(150);
  assert.equal(s.d.isStopping, false, "an active schedule keeps hirdd alive without clients");
  s.clock.advanceTo(Date.UTC(2026, 11, 14, 7, 59, 59));
  assert.equal(s.d.schedules.get(saved.id)!.runs!.length, 0);
  s.clock.advanceTo(Date.UTC(2026, 11, 14, 8, 0));
  const run = await until(() => s.d.schedules.get(saved.id)!.runs?.[0], "the run is recorded");
  assert.equal(run.outcome, "started");
  assert.equal(run.manual, false);
  assert.equal(run.at, "2026-12-14T08:00:00.000Z");
  const threadId = run.threadId!;
  await untilIdle(s.d, threadId);
  const rt = s.d.core.thread(threadId)!;
  assert.equal(rt.record.schedule, saved.id);
  assert.equal(s.d.core.summaryOf(rt).schedule, saved.id);
  assert.equal(s.d.schedules.get(saved.id)!.nextRunAt, "2026-12-15T08:00:00.000Z");
  const { c } = await s.connect();
  s.c = c;
  const items = await itemsOf(c, threadId);
  const divider = items.findIndex(isDivider);
  const user = items.findIndex((i) => i.kind === "userMessage");
  assert.ok(divider >= 0 && user > divider, "the divider comes before the prompt");
  assert.equal((items[divider] as Extract<Item, { kind: "notice" }>).text, "Started by schedule · Every day 08:00");
  assert.deepEqual((items[divider] as Extract<Item, { kind: "notice" }>).details,
    { type: "scheduleRun", scheduleId: saved.id, title: "Morning", manual: false });
  assert.equal(items[divider]!.turnId, items[user]!.turnId);
  const started = s.d.core.entriesAfter(threadId, 0).entries.find((e) => e.event.type === "turnStarted")!;
  assert.equal((started.event as { origin: string }).origin, "user");
  assert.ok(items.some((i) => i.kind === "agentMessage" && /Morning report/.test(JSON.stringify(i))));
  assert.equal(s.d.core.thread(threadId)!.driver, null);
});

test("a run is skipped while the previous run still runs; a later one starts a new thread", async (t) => {
  const s = await setup(t);
  const saved = await s.save({ prompt: "/fake sleep 60000" });
  const first = (await s.runNow(saved.id)).runs![0]!;
  assert.equal(first.outcome, "started");
  assert.equal(first.manual, true);
  const rt = s.d.core.thread(first.threadId!)!;
  await until(() => rt.activeTurn, "the first run is running");
  s.clock.advanceTo(Date.UTC(2026, 11, 14, 8, 0));
  const skipped = await until(() => {
    const r = s.d.schedules.get(saved.id)!.runs!;
    return r.length === 2 ? r[0] : undefined;
  }, "the timed run");
  assert.equal(skipped.outcome, "skipped");
  assert.equal(skipped.threadId, first.threadId);
  assert.match(skipped.message!, /still running/);
  assert.equal(s.d.schedules.get(saved.id)!.nextRunAt, "2026-12-15T08:00:00.000Z", "a skipped run is not retried");
  await fakeOf(s.d).interrupt(rt.record.native, rt.activeTurn!);
  await untilIdle(s.d, rt.id);
  const third = (await s.runNow(saved.id)).runs![0]!;
  assert.equal(third.outcome, "started");
  assert.notEqual(third.threadId, first.threadId);
  const changes = s.c.notifications.filter((n) => n.method === "schedule/changed" && n.params.schedule?.id === saved.id);
  assert.ok(changes.some((n) => n.params.schedule.runs[0]?.outcome === "skipped"));
});

test("continue the same thread: later runs send the prompt to it; an archived thread is replaced", async (t) => {
  const s = await setup(t);
  const saved = await s.save({ runMode: "sameThread", prompt: "/fake say Again" });
  const first = await s.runNow(saved.id);
  const threadId = first.runs![0]!.threadId!;
  assert.equal(first.threadId, threadId);
  await untilIdle(s.d, threadId);
  const second = await s.runNow(saved.id);
  assert.equal(second.runs![0]!.outcome, "started");
  assert.equal(second.runs![0]!.threadId, threadId);
  await untilIdle(s.d, threadId);
  const items = await itemsOf(s.c, threadId);
  assert.equal(items.filter((i) => i.kind === "userMessage").length, 2);
  assert.equal(items.filter(isDivider).length, 2);
  // Busy: skipped, not queued.
  const fake = fakeOf(s.d);
  const rt = s.d.core.thread(threadId)!;
  await s.c.request("turn/start", { opId: opId(), threadId, input: [{ type: "text", text: "/fake sleep 60000" }] });
  await until(() => rt.activeTurn, "a user turn runs");
  const busy = await s.runNow(saved.id);
  assert.equal(busy.runs![0]!.outcome, "skipped");
  await fake.interrupt(rt.record.native, rt.activeTurn!);
  await untilIdle(s.d, threadId);
  await s.c.request("thread/archive", { opId: opId(), threadId });
  const replaced = await s.runNow(saved.id);
  assert.equal(replaced.runs![0]!.outcome, "started");
  assert.notEqual(replaced.runs![0]!.threadId, threadId);
  assert.equal(replaced.threadId, replaced.runs![0]!.threadId);
});

test("a run that continues a thread gives its root the usual budget again", async (t) => {
  const s = await setup(t);
  await s.c.request("mesh/policy", { opId: opId(), update: { budget: { agentTurns: 3 } } });
  const saved = await s.save({ runMode: "sameThread", prompt: "/fake say Again" });
  const first = await s.runNow(saved.id);
  const threadId = first.runs![0]!.threadId!;
  await untilIdle(s.d, threadId);
  const root = s.d.mesh.addressOf(threadId);
  // The root's agents spent its whole allowance since the last run.
  type Internals = { store: { edit(f: (draft: unknown) => void): Promise<unknown> }; editRoot(draft: unknown, root: string): { agentTurns: number }; normalise(a: string): string };
  const mesh = s.d.mesh as unknown as Internals;
  await mesh.store.edit((draft) => { mesh.editRoot(draft, mesh.normalise(root)).agentTurns = 3; });
  assert.equal((await s.c.request("mesh/budget", { root })).exhausted, true);
  const second = await s.runNow(saved.id);
  assert.equal(second.runs![0]!.outcome, "started");
  const after = await s.c.request("mesh/budget", { root });
  assert.equal(after.exhausted, false, "the run has the usual budget");
  assert.ok(after.allowance.agentTurns >= after.used.agentTurns + 3, JSON.stringify(after));
  await untilIdle(s.d, threadId);
});

test("a run renews the thread's own root even when its last turn belonged to another orchestration", async (t) => {
  const s = await setup(t);
  await s.c.request("mesh/policy", { opId: opId(), update: { budget: { agentTurns: 3 } } });
  const saved = await s.save({ runMode: "sameThread", prompt: "/fake say Again" });
  const threadId = (await s.runNow(saved.id)).runs![0]!.threadId!;
  await untilIdle(s.d, threadId);
  const root = s.d.mesh.addressOf(threadId);
  type Internals = {
    store: { edit(f: (draft: { editThread(id: string): { currentRoot?: string } }) => void): Promise<unknown> };
    editRoot(draft: unknown, root: string): { agentTurns: number }; normalise(a: string): string;
  };
  const mesh = s.d.mesh as unknown as Internals;
  // Its own root is spent, and a mesh message last made it part of another root's work.
  const other = s.d.mesh.addressOf("other-orchestrator");
  await mesh.store.edit((draft) => {
    mesh.editRoot(draft, mesh.normalise(root)).agentTurns = 3;
    mesh.editRoot(draft, mesh.normalise(other));
    draft.editThread(threadId).currentRoot = mesh.normalise(other);
  });
  assert.equal((await s.c.request("mesh/budget", { root })).exhausted, true);
  assert.equal((await s.runNow(saved.id)).runs![0]!.outcome, "started");
  await untilIdle(s.d, threadId);
  const after = await s.c.request("mesh/budget", { root });
  assert.equal(after.exhausted, false, "the run's own root, which it now belongs to, has the usual budget");
});

test("with no mode saved, a harness that does not say which mode it starts in is refused, on save and on a run", async (t) => {
  // As Codex can be: no mode marked as the one a thread starts in, so it may be a never-ask
  // configuration made outside HIRD.
  const NO_DEFAULT = JSON.stringify([
    { id: "fake-ask", displayName: "Fake: ask first", autonomy: "ask", tier: "ask" },
    { id: "fake-full", displayName: "Fake: full access", autonomy: "full", tier: "fullAccess" },
  ]);
  const s = await setup(t, { modes: NO_DEFAULT });
  await assert.rejects(s.save({ mode: undefined }), (e: unknown) => {
    assert.ok(e instanceof RpcFailure);
    assert.equal(e.error.code, "policy_denied");
    assert.match(e.error.message, /does not say which mode it starts in/);
    return true;
  });
  // With a mode chosen it is saved; a schedule stored before this rule, with none, does not run.
  const saved = await s.save({ mode: "fake-ask" });
  const stored = (s.d.schedules as unknown as { schedules: Map<string, { draft: ScheduleDraft }> }).schedules.get(saved.id)!;
  stored.draft = { ...stored.draft, mode: undefined };
  const run = (await s.runNow(saved.id)).runs![0]!;
  assert.equal(run.outcome, "failed");
  assert.match(run.message!, /does not say which mode it starts in/);
  assert.equal(run.threadId, undefined, "no thread was started");
});

test("a never-ask mode is refused, and so is a malformed draft", async (t) => {
  const s = await setup(t);
  const refused = async (over: Partial<ScheduleDraft>, code: string, pattern: RegExp) => {
    await assert.rejects(s.save(over), (e: unknown) => {
      assert.ok(e instanceof RpcFailure);
      assert.equal(e.error.code, code);
      assert.match(e.error.message, pattern);
      return true;
    });
  };
  await refused({ mode: "fake-full" }, "policy_denied", /never-ask mode cannot be saved in a schedule \(N37\)/);
  await refused({ mode: "fake-legacy-bypass" }, "policy_denied", /N37/);
  await refused({ mode: "no-such-mode" }, "invalid_params", /no mode/);
  await refused({ prompt: "  " }, "invalid_params", /prompt is empty/);
  await refused({ when: { type: "weekly", days: [], hour: 8, minute: 0, timeZone: "UTC" } }, "invalid_params", /days/);
  await refused({ when: { type: "weekly", days: [0], hour: 8, minute: 0, timeZone: "UTC" } }, "invalid_params", /days/);
  await refused({ when: { type: "weekly", days: [1], hour: 24, minute: 0, timeZone: "UTC" } }, "invalid_params", /hour/);
  await refused({ when: { type: "weekly", days: [1], hour: 8, minute: 60, timeZone: "UTC" } }, "invalid_params", /minute/);
  await refused({ when: { type: "weekly", days: [1], hour: 8, minute: 0, timeZone: "Mars/Olympus" } }, "invalid_params", /time zone/);
  await refused({ cwd: path.join(s.cwd, "missing") }, "invalid_params", /does not exist/);
  await refused({ instance: "pi_nope" }, "instance_not_found", /pi_nope/);
  assert.deepEqual(await s.list(), []);
  const ok = await s.save({ mode: "fake-ask" });
  assert.equal(ok.draft.mode, "fake-ask");
});

test("save, pause, resume, run now and delete; every change is announced", async (t) => {
  const s = await setup(t);
  const saved = await s.save({ title: "Report", when: { type: "weekly", days: [5, 1, 1], hour: 9, minute: 30, timeZone: "UTC" } });
  assert.deepEqual(saved.draft.when, { type: "weekly", days: [1, 5], hour: 9, minute: 30, timeZone: "UTC" });
  assert.equal(saved.nextRunAt, "2026-12-14T09:30:00.000Z");
  const changed = () => s.c.notifications.filter((n) => n.method === "schedule/changed").map((n) => n.params);
  await until(() => changed().length >= 1, "save announced");
  // Edit: the same id, a new draft and next run.
  const edited = await s.save({ title: "Report", when: { type: "weekly", days: [2], hour: 9, minute: 30, timeZone: "UTC" } }, saved.id);
  assert.equal(edited.id, saved.id);
  assert.equal(edited.createdAt, saved.createdAt);
  assert.equal(edited.nextRunAt, "2026-12-15T09:30:00.000Z");
  const paused = (await s.c.request("schedule/setPaused", { opId: opId(), id: saved.id, paused: true })).schedule as Schedule;
  assert.equal(paused.paused, true);
  assert.equal(paused.nextRunAt, undefined);
  s.clock.advanceTo(Date.UTC(2026, 11, 15, 10, 0));
  await sleep(50);
  assert.equal(s.d.schedules.get(saved.id)!.runs!.length, 0, "a paused schedule does not run");
  const resumed = (await s.c.request("schedule/setPaused", { opId: opId(), id: saved.id, paused: false })).schedule as Schedule;
  assert.equal(resumed.nextRunAt, "2026-12-22T09:30:00.000Z");
  const ran = await s.runNow(saved.id);
  assert.equal(ran.runs![0]!.outcome, "started");
  const runThread = ran.runs![0]!.threadId!;
  await untilIdle(s.d, runThread);
  assert.equal((await s.list()).length, 1);
  await s.c.request("schedule/delete", { opId: opId(), id: saved.id });
  assert.deepEqual(await s.list(), []);
  assert.ok(s.d.core.thread(runThread), "its run stays as an ordinary thread");
  await until(() => changed().some((p) => p.deleted === saved.id), "delete announced");
  const kinds = changed().map((p) => p.deleted ? "deleted" : p.schedule.paused ? "paused" : p.schedule.runs.length ? "ran" : "saved");
  assert.deepEqual(kinds.filter((k, i) => k !== kinds[i - 1]), ["saved", "paused", "saved", "ran", "deleted"]);
  await assert.rejects(s.c.request("schedule/runNow", { opId: opId(), id: saved.id }), /no schedule/);
  // The same operation id is answered from the log, not run again.
  const op = opId();
  const again = await s.save({ title: "Twice" });
  const one = await s.c.request("schedule/save", { opId: op, draft: s.draft({ title: "Once" }) });
  const two = await s.c.request("schedule/save", { opId: op, draft: s.draft({ title: "Once" }) });
  assert.equal(one.schedule.id, two.schedule.id);
  assert.equal((await s.list()).length, 2);
  assert.ok(again.id);
});

test("schedules survive a restart; a due time missed while hirdd was down is recorded, not caught up", async (t) => {
  const s = await setup(t);
  const kept = await s.save({ title: "Kept" });
  const paused = await s.save({ title: "Paused" });
  await s.c.request("schedule/setPaused", { opId: opId(), id: paused.id, paused: true });
  await s.restart();
  const listed = await s.list();
  assert.deepEqual(listed.map((x) => [x.id, x.paused, x.nextRunAt]), [
    [kept.id, false, "2026-12-14T08:00:00.000Z"], [paused.id, true, undefined],
  ]);
  // Fires after the restart.
  s.clock.advanceTo(Date.UTC(2026, 11, 14, 8, 0));
  const run = await until(() => s.d.schedules.get(kept.id)!.runs?.[0], "run after restart");
  assert.equal(run.outcome, "started");
  await untilIdle(s.d, run.threadId!);
  // Down across the next due time (Tuesday 08:00), up again at 09:00.
  s.clock.advanceTo(Date.UTC(2026, 11, 15, 7, 0));
  await s.restart(() => s.clock.advanceTo(Date.UTC(2026, 11, 15, 9, 0)));
  const missed = await until(() => {
    const runs = s.d.schedules.get(kept.id)!.runs!;
    return runs.length === 2 ? runs[0] : undefined;
  }, "the missed run is recorded");
  assert.equal(missed.outcome, "skipped");
  assert.equal(missed.at, "2026-12-15T08:00:00.000Z");
  assert.match(missed.message!, /Missed/);
  assert.equal(s.d.schedules.get(kept.id)!.nextRunAt, "2026-12-16T08:00:00.000Z");
  assert.equal(s.d.core.allThreads().filter((rt) => rt.record.schedule === kept.id).length, 1, "nothing was caught up");
});

test("a run that fails to start is recorded and not retried", async (t) => {
  const s = await setup(t);
  const saved = await s.save();
  const fake = fakeOf(s.d);
  let attempts = 0;
  fake.startThread = async () => {
    attempts++;
    throw new Error("the harness is not signed in");
  };
  const failed = (await s.runNow(saved.id)).runs![0]!;
  assert.equal(failed.outcome, "failed");
  assert.match(failed.message!, /not signed in/);
  await sleep(50);
  assert.equal(attempts, 1);
  assert.equal(s.d.schedules.get(saved.id)!.nextRunAt, "2026-12-14T08:00:00.000Z");
});

test("a run cut off by a stop is recorded as uncertain and never started again", async (t) => {
  const s = await setup(t);
  const saved = await s.save();
  await s.restart(() => {
    const file = path.join(s.home, "schedules.json");
    const stored = JSON.parse(readFileSync(file, "utf8"));
    stored.schedules[0].inFlight = { at: "2026-12-14T07:59:00.000Z", manual: true, noticeId: `schedule-run:${saved.id}:x` };
    writeFileSync(file, JSON.stringify(stored));
  });
  const [after] = await s.list();
  assert.equal(after!.runs![0]!.outcome, "failed");
  assert.match(after!.runs![0]!.message!, /may have started/);
  assert.equal(s.d.core.allThreads().filter((rt) => rt.record.schedule === saved.id).length, 0);
  assert.equal(JSON.parse(readFileSync(path.join(s.home, "schedules.json"), "utf8")).schedules[0].inFlight, undefined);
});

test("a continued thread is let go when the schedule's folder changes, also while its first run starts", async (t) => {
  const s = await setup(t);
  const other = mkdtempSync(path.join(os.tmpdir(), "sched-other-"));
  t.after(() => rmSync(other, { recursive: true, force: true }));
  const saved = await s.save({ runMode: "sameThread", prompt: "/fake say Again" });
  const first = await s.runNow(saved.id);
  assert.ok(first.threadId, "the first run is continued");
  await untilIdle(s.d, first.threadId!);
  const moved = await s.save({ runMode: "sameThread", prompt: "/fake say Again", cwd: other }, saved.id);
  assert.equal(moved.threadId, undefined, "another folder: the old thread is not continued");

  // Saved with another folder while a first run is starting: that run is not continued.
  const core = s.d.core as unknown as { startThreadForSchedule: (p: unknown) => Promise<{ threadId: string }> };
  const start = core.startThreadForSchedule.bind(core);
  core.startThreadForSchedule = async (p) => {
    await s.save({ runMode: "sameThread", prompt: "/fake say Again", cwd: s.cwd }, saved.id);
    return start(p);
  };
  const raced = await s.runNow(saved.id);
  core.startThreadForSchedule = start;
  assert.equal(raced.runs![0]!.outcome, "started");
  assert.equal(raced.threadId, undefined, "the run started in the old folder is not the continued thread");
  await untilIdle(s.d, raced.runs![0]!.threadId!);
});

test("a stop waits for a run already starting, which is recorded as started", async (t) => {
  const s = await setup(t);
  const saved = await s.save();
  const core = s.d.core as unknown as { startThreadForSchedule: (p: unknown) => Promise<{ threadId: string }> };
  const start = core.startThreadForSchedule.bind(core);
  let entered = false;
  let launched = false;
  let release!: () => void;
  const gate = new Promise<void>((resolve) => { release = resolve; });
  core.startThreadForSchedule = async (p) => {
    entered = true;
    await gate;
    const started = await start(p);
    launched = true;
    return started;
  };
  // Its answer is lost with the connection the restart closes; the run is read back after.
  void s.runNow(saved.id).catch(() => undefined);
  await until(() => entered || undefined, "the launch is under way");
  setTimeout(release, 300);
  await s.restart(() => assert.ok(launched, "the stop waited for the launch it had accepted"));
  const run = (await s.list()).find((x) => x.id === saved.id)!.runs![0]!;
  assert.equal(run.outcome, "started", JSON.stringify(run));
  assert.ok(run.threadId);
});

test("a continued thread moved to another folder is replaced by a new thread in the saved one", async (t) => {
  const s = await setup(t);
  const saved = await s.save({ runMode: "sameThread", prompt: "/fake say Again" });
  const first = (await s.runNow(saved.id)).runs![0]!.threadId!;
  await untilIdle(s.d, first);
  // The thread was moved (thread/move changes its working directory).
  const elsewhere = mkdtempSync(path.join(os.tmpdir(), "sched-moved-"));
  t.after(() => rmSync(elsewhere, { recursive: true, force: true }));
  s.d.core.thread(first)!.record.cwd = elsewhere;
  const second = await s.runNow(saved.id);
  const run = second.runs![0]!;
  assert.equal(run.outcome, "started");
  assert.notEqual(run.threadId, first, "not continued where it now is");
  assert.equal(second.threadId, run.threadId, "the new thread is the one continued from now on");
  assert.equal(path.resolve(s.d.core.thread(run.threadId!)!.record.cwd), path.resolve(s.cwd));
  await untilIdle(s.d, run.threadId!);
});

test("a run skipped while another is starting keeps that launch's recovery marker", async (t) => {
  const s = await setup(t);
  const saved = await s.save();
  const file = path.join(s.home, "schedules.json");
  let marker: unknown;
  const core = s.d.core as unknown as { startThreadForSchedule: (p: unknown) => Promise<{ threadId: string }> };
  const start = core.startThreadForSchedule.bind(core);
  core.startThreadForSchedule = async (p) => {
    const overlapping = await s.runNow(saved.id);
    assert.equal(overlapping.runs![0]!.outcome, "skipped");
    marker = JSON.parse(readFileSync(file, "utf8")).schedules[0].inFlight;
    return start(p);
  };
  const done = await s.runNow(saved.id);
  core.startThreadForSchedule = start;
  assert.ok(marker, "the first launch's marker survived the overlapping skip");
  assert.equal(done.runs![0]!.outcome, "started");
  assert.equal(JSON.parse(readFileSync(file, "utf8")).schedules[0].inFlight, undefined, "cleared by the launch that set it");
  await untilIdle(s.d, done.runs![0]!.threadId!);
});
