// P630: an instance set to "Resume when it resets" wakes a thread whose turn its account's usage
// limit ended, once, at the reset the harness reported — with no client attached, never over a
// request waiting for the user, and never on an instance that cannot report the limit.

import { test, type TestContext } from "node:test";
import assert from "node:assert/strict";
import { rmSync } from "node:fs";
import type { WakeClock } from "../src/mesh/wakes.js";
import { LIMIT_RESET_TEXT } from "../src/mesh/wakes.js";
import type { Item } from "../src/protocol/generated/types.js";
import type { ProviderInput } from "../src/providers/types.js";
import { FAKE, RpcFailure, fakeOf, opId, sleep, startDaemon, startThread, TestClient, text, tmpHome, until } from "./helpers.js";
import { itemsOf, untilIdle } from "./mesh-helpers.js";

class Clock implements WakeClock {
  constructor(private time: number) {}
  private readonly timers = new Map<() => void, number>();
  now(): number { return this.time; }
  after(delay: number, fn: () => void): () => void {
    this.timers.set(fn, this.time + delay);
    return () => this.timers.delete(fn);
  }
  advanceTo(time: number): void {
    this.time = Math.max(this.time, time);
    for (const [fn, due] of [...this.timers]) if (this.time >= due && this.timers.delete(fn)) fn();
  }
}

const at = (value: string | null | undefined) => Date.parse(value ?? "");
const isWake = (item: Item) => item.kind === "notice" && item.noticeKind === "wake";
const details = (item: Item) => (item.kind === "notice" ? (item.details ?? {}) : {}) as Record<string, unknown>;

async function setup(t: TestContext, env?: Record<string, string>) {
  const home = tmpHome("limit-");
  const clock = new Clock(Date.now());
  const d = await startDaemon(home, { idleTimeoutMs: 50, mesh: { wakeClock: clock } });
  const connect = async () => {
    const c = await TestClient.connect(d.socketPath);
    await c.request("initialize", { protocol: { min: 1, max: 1 }, client: { name: "hird-test", version: "0", id: "limit-test" }, clientFeatures: ["threadWake"] });
    return c;
  };
  let c = await connect();
  t.after(async () => {
    await c.close();
    await d.stop("limit test");
    rmSync(home, { recursive: true, force: true });
  });
  let instance = FAKE;
  if (env) {
    const added: any = await c.request("providerInstance/add", { opId: opId(), kind: "fake", name: "plain", enabled: true, backend: "auto", env: { FAKE_SEED: "0", ...env } });
    instance = added.instance.id;
    await c.request("provider/refresh", { instance });
  }
  const setOnLimit = (onLimit: string) => c.request("providerInstance/update", { opId: opId(), id: instance, onLimit });
  const { threadId } = await startThread(c, "/fake say Ready", { instance });
  await untilIdle(d, threadId);
  const rt = () => d.core.thread(threadId)!;
  const wake = () => d.core.summaryOf(rt()).wake;
  const turn = async (message: string) => {
    const r = await c.request<{ turnId: string }>("turn/start", { opId: opId(), threadId, input: text(message) });
    await untilIdle(d, threadId);
    return r.turnId;
  };
  let input: ProviderInput | undefined;
  const fake = fakeOf(d, instance);
  const start = fake.startTurn.bind(fake);
  fake.startTurn = (id, next, overrides) => {
    input = next;
    return start(id, next, overrides);
  };
  return {
    d, clock, threadId, rt, wake, turn, setOnLimit, fake, instance,
    get c() { return c; },
    get input() { return input; },
    reset() { input = undefined; },
    async disconnect() { await c.close(); },
    async reconnect() { c = await connect(); return c; },
  };
}

test("a limit that ends a turn schedules one wake at the reported reset, which runs with no client attached", async t => {
  const s = await setup(t);
  const listed: any = await s.c.request("provider/list", {});
  const fake = listed.providers.find((p: any) => p.instance === FAKE);
  assert.ok(fake.capabilities.includes("limitReached"), "the fake reports the limit distinctly");

  // Default: do nothing.
  await s.turn("/fake limit 600");
  assert.equal(s.wake(), undefined, "Do nothing is the default");

  const updated: any = await s.setOnLimit("resumeAtReset");
  assert.equal(updated.instance.onLimit, "resumeAtReset");
  const before = Date.now();
  await s.turn("/fake limit 600");
  const wake = await until(() => s.wake(), "the limit-reset wake");
  assert.equal(wake.reason, "limitReset");
  assert.equal(wake.total, 1);
  const due = at(wake.nextFireAt);
  assert.ok(due >= before + 599_000 && due <= Date.now() + 601_000, "due at the reported reset");
  const card = await until(async () => (await itemsOf(s.c, s.threadId)).find(i => i.id === `wake-schedule:${wake.id}`), "the schedule card");
  assert.equal(details(card).reason, "limitReset");
  assert.equal((card as any).text, "Resumes when the limit resets");

  s.reset();
  await s.disconnect();
  await sleep(100);
  assert.equal(s.d.isStopping, false, "the pending wake keeps hirdd up with no client");
  s.clock.advanceTo(due - 1);
  await sleep(50);
  assert.equal(s.input, undefined, "nothing before the reset");
  s.clock.advanceTo(due);
  const sent = await until(() => s.input, "the wake reached the harness");
  const sentText = sent.text;
  assert.ok(sentText.includes(LIMIT_RESET_TEXT), "HIRD's own fixed words");
  assert.equal(sent.mesh?.[0]?.from, "hird", "attributed to HIRD, not the user");
  await untilIdle(s.d, s.threadId);
  await until(() => s.wake() === undefined || null, "one wake only: the schedule ends with its turn");

  const c = await s.reconnect();
  const items = await itemsOf(c, s.threadId);
  const wakes = items.filter(isWake);
  assert.equal(wakes.length, 1);
  assert.equal(details(wakes[0]!).reason, "limitReset");
  assert.equal(items.filter(i => i.kind === "userMessage").length, 3, "no new user message");
  await until(async () => (await itemsOf(c, s.threadId)).find(i => i.id === `wake-schedule:${wake.id}` && details(i).state === "finished"), "the card says it resumed");
});

test("Stop cancels the limit-reset wake and nothing runs at the reset", async t => {
  const s = await setup(t);
  await s.setOnLimit("resumeAtReset");
  await s.turn("/fake limit 300");
  const wake = await until(() => s.wake(), "the limit-reset wake");
  await s.c.request("thread/wakeStop", { opId: opId(), threadId: s.threadId, wakeId: wake.id });
  assert.equal(s.wake(), undefined);
  s.reset();
  s.clock.advanceTo(at(wake.nextFireAt) + 60_000);
  await sleep(100);
  assert.equal(s.input, undefined);
  const card = await until(async () => (await itemsOf(s.c, s.threadId)).find(i => i.id === `wake-schedule:${wake.id}` && details(i).state === "stopped"), "stopped card");
  assert.equal((card as any).text, "Resume at the limit reset stopped");
});

test("a turn the user starts before the reset makes the wake moot", async t => {
  const s = await setup(t);
  await s.setOnLimit("resumeAtReset");
  await s.turn("/fake limit 300");
  const wake = await until(() => s.wake(), "the limit-reset wake");
  await s.turn("/fake say Carry on");
  assert.equal(s.wake(), undefined);
  await until(async () => (await itemsOf(s.c, s.threadId)).find(i => i.id === `wake-schedule:${wake.id}` && details(i).state === "superseded"), "superseded card");
});

test("a thread waiting for an answer from the user is left alone", async t => {
  const s = await setup(t);
  await s.setOnLimit("resumeAtReset");
  const native = s.rt().record.native;
  const started = s.c.request<{ turnId: string }>("turn/start", { opId: opId(), threadId: s.threadId, input: text("/fake sleep 300\n/fake limit 300") });
  await started;
  // A question that outlives the turn (one HIRD keeps for the user, as a recovered one is).
  await new Promise<void>((resolve, reject) => s.fake.events.emit({
    type: "requestRaised", thread: native, turnId: "another-turn", requestId: "q-limit", blocking: true,
    request: { requestKind: "question", questions: [{ id: "q", text: "Which branch?", options: [] }] },
    persisted: error => error ? reject(error) : resolve(),
  }));
  await untilIdle(s.d, s.threadId);
  assert.ok(s.rt().pendingRequestCount() > 0, "the question is still waiting");
  assert.equal(s.wake(), undefined, "no wake over a pending request");
  s.reset();
  s.clock.advanceTo(s.clock.now() + 3_600_000);
  await sleep(100);
  assert.equal(s.input, undefined);
  assert.ok(s.rt().pendingRequestCount() > 0, "never answered by HIRD");
});

test("a limit without a reset time schedules nothing and says why", async t => {
  const s = await setup(t);
  await s.setOnLimit("resumeAtReset");
  const turnId = await s.turn("/fake limit");
  assert.equal(s.wake(), undefined);
  const notice = await until(async () => (await itemsOf(s.c, s.threadId)).find(i => i.id === `notice:limit:${turnId}`), "the notice");
  assert.match((notice as any).text, /did not say when the limit resets/);
});

test("an instance that does not report the limit distinctly offers no choice and never wakes", async t => {
  const s = await setup(t, { FAKE_LIMIT: "0" });
  const listed: any = await s.c.request("provider/list", {});
  assert.equal(listed.providers.find((p: any) => p.instance === s.instance).capabilities.includes("limitReached"), false);
  await assert.rejects(s.setOnLimit("resumeAtReset"), (e: unknown) => e instanceof RpcFailure && e.code === "capability_missing");
  await s.turn("/fake limit 300");
  assert.equal(s.wake(), undefined);
});
