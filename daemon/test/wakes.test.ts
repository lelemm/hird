import { test, type TestContext } from "node:test";
import assert from "node:assert/strict";
import { rmSync } from "node:fs";
import path from "node:path";
import { SERVER_INSTRUCTIONS, TOOL_NAMES } from "../src/mesh/tools.js";
import type { WakeClock } from "../src/mesh/wakes.js";
import type { InputPart, Item } from "../src/protocol/generated/types.js";
import { InputOutcomeUnknown, type ProviderInput } from "../src/providers/types.js";
import { fsio } from "../src/util/fsx.js";
import { promptItem } from "../src/providers/claude/markup.js";
import { fakeOf, opId, sleep, startDaemon, startThread, TestClient, text, tmpHome, until } from "./helpers.js";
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
    assert.ok(time >= this.time);
    this.time = time;
    for (const [fn, due] of [...this.timers]) {
      if (time >= due && this.timers.delete(fn)) fn();
    }
  }
}

function signal() {
  let resolve!: () => void;
  const promise = new Promise<void>(done => { resolve = done; });
  return { promise, resolve };
}

const isWake = (item: Item) => item.kind === "notice" && item.noticeKind === "wake";
const cardState = (item: Item): unknown => item.kind === "notice" && (item.details as { state?: unknown } | undefined)?.state;
const at = (value: string | null | undefined) => Date.parse(value ?? "");

async function setup(t: TestContext, message = "/fake say Ready", idleTimeoutMs = 0, clockOffset = 60_000,
  journal?: NonNullable<Parameters<typeof startDaemon>[1]>["journal"],
) {
  const home = tmpHome("wake-");
  const clock = new Clock(Date.now() - clockOffset);
  const options = { idleTimeoutMs, journal, mesh: { wakeClock: clock } };
  let d = await startDaemon(home, options);
  async function connect(modern = true) {
    const c = await TestClient.connect(d.socketPath);
    try {
      const hello = await c.request("initialize", {
        protocol: { min: 1, max: 1 }, client: { name: "hird-test", version: "0", id: "wake-test" },
        ...(modern ? { clientFeatures: ["threadWake"] } : {}),
      });
      assert.equal(hello.features.includes("threadWake"), modern);
      return c;
    } catch (error) {
      await c.close();
      throw error;
    }
  }
  let c = await connect();
  t.after(async () => {
    await c.close();
    await d.stop("wake test");
    rmSync(home, { recursive: true, force: true });
  });
  const { threadId, turnId } = await startThread(c, message);
  const rt = () => d.core.thread(threadId)!;
  const current = () => d.core.summaryOf(rt()).wake;
  const tool = (args: Record<string, unknown>) => fakeOf(d).meshAttachment(rt().record.native)!.call({ tool: "wake_me_in", args });
  const schedule = async (args: Record<string, unknown> = { duration: 60 }) => {
    const result = await tool(args);
    assert.equal(result.isError, false, result.text);
    const id = /Wake schedule ID: ([0-9a-f-]+)/.exec(result.text)?.[1];
    assert.ok(id, "the successful tool result identifies its schedule");
    await until(async () => (await itemsOf(c, threadId)).some(item => item.id === `wake-schedule:${id}`),
      "the original schedule card is journaled");
    return await until(() => {
      const wake = current();
      return wake?.id === id ? wake : undefined;
    }, "published wake schedule");
  };
  const wakes = async () => (await itemsOf(c, threadId)).filter(isWake);
  return {
    home, clock, threadId, turnId, rt, current, tool, schedule, wakes, connect,
    get d() { return d; },
    get c() { return c; },
    async restart(whileDown?: () => void) {
      await c.close();
      await d.stop("restart");
      whileDown?.();
      d = await startDaemon(home, options);
      c = await connect();
    },
    async stop(wakeId: string, operation = opId()) {
      return c.request("thread/wakeStop", { threadId, wakeId, opId: operation });
    },
  };
}

test("timer wakes the calling thread without a hub and attributes its input to HIRD", async t => {
  const s = await setup(t, "/fake say Ready", 50);
  await untilIdle(s.d, s.threadId);
  let input: ProviderInput | undefined;
  const fake = fakeOf(s.d);
  const start = fake.startTurn.bind(fake);
  fake.startTurn = (id, next, overrides) => {
    input = next;
    return start(id, next, overrides);
  };
  const wake = await s.schedule();
  assert.equal(wake.total, 1);
  assert.equal(at(wake.nextFireAt), s.clock.now() + 60_000);
  await s.c.close();
  await sleep(100);
  assert.equal(s.d.isStopping, false, "the pending wake keeps the daemon alive without clients");
  s.clock.advanceTo(at(wake.nextFireAt) - 1);
  assert.equal(input, undefined);
  s.clock.advanceTo(at(wake.nextFireAt));
  await until(() => input, "scheduled input");
  await untilIdle(s.d, s.threadId);
  const c = await s.connect();
  try {
    const items = await itemsOf(c, s.threadId);
    assert.equal(items.filter(i => i.kind === "userMessage").length, 1);
    const card = await until(async () => {
      const rows = (await itemsOf(c, s.threadId)).filter(item => item.id === `wake-schedule:${wake.id}`);
      assert.ok(rows.length <= 1);
      return rows.find(item => cardState(item) === "finished");
    }, "the card says the schedule finished");
    assert.equal(card.id, `wake-schedule:${wake.id}`);
    const notices = items.filter(isWake);
    assert.equal(notices.length, 1);
    assert.match((notices[0] as Extract<Item, { kind: "notice" }>).text, /^HIRD: Scheduled wake 1 of 1/);
  } finally {
    await c.close();
  }
  assert.match(input!.text, /^\[HIRD scheduled wake: m_wake_/);
  assert.equal(input!.origin, "mesh");
  assert.equal(input!.mesh?.[0]?.from, "hird");
  assert.equal(s.current(), undefined);
});

test("an overdue wake waits out the current turn and the next delay starts at wake turn completion", async t => {
  const s = await setup(t, "/fake sleep 60000\n/fake say Ready");
  const initial = s.rt().activeTurn;
  assert.equal(initial, s.turnId);
  const fake = fakeOf(s.d);
  const start = fake.startTurn.bind(fake);
  const sleeping: InputPart[] = text("/fake sleep 60000");
  fake.startTurn = (id, input, overrides) => start(id, { ...input, parts: sleeping, text: "/fake sleep 60000" }, overrides);
  const wake = await s.schedule({ duration: 60, quantity: 2 });
  const first = at(wake.nextFireAt);
  s.clock.advanceTo(first);
  assert.equal(s.current()!.queued, true);
  assert.equal(s.rt().activeTurn, initial);
  assert.equal((await s.wakes()).length, 0);
  await s.c.request("thread/subscribe", { threadId: s.threadId });
  // Simulate normal harness completions, without using the user's cancelling Stop.
  await fake.interrupt(s.rt().record.native, initial!);
  const firstWakeTurn = await until(() => {
    const active = s.rt().activeTurn;
    return active && active !== initial ? active : undefined;
  }, "the queued wake turn");
  await until(() => s.current()?.remaining === 1, "active wake status");
  assert.equal(s.current()!.nextFireAt, undefined);
  const emit = fake.events.emit.bind(fake.events);
  fake.events.emit = event => emit(event.type === "turnCompleted" && event.turnId === firstWakeTurn
    ? { ...event, at: new Date(Date.now() - 1000).toISOString().replace(/\.\d{3}Z$/, "Z") } : event);
  const earliestEnd = Date.now();
  await fake.interrupt(s.rt().record.native, firstWakeTurn);
  const completion = await s.c.waitEvent(e => e.event.type === "turnCompleted" && e.event.turnId === firstWakeTurn);
  const finished = completion.event.type === "turnCompleted" ? at(completion.event.at) : NaN;
  const next = at(await until(() => s.current()?.nextFireAt, "next wake deadline published"));
  assert.equal(next, finished + 60_000);
  assert.ok(next >= earliestEnd + 60_000, "a whole-second provider timestamp cannot shorten the delay");
  assert.ok(next > first);
  s.clock.advanceTo(next - 1);
  assert.equal((await s.wakes()).length, 1);
  s.clock.advanceTo(next);
  await until(async () => (await s.wakes()).length === 2, "second wake");
  await until(() => s.current()?.remaining === 0, "the last wake is still in progress");
  assert.equal(s.current()!.nextFireAt, undefined);
  const lastTurn = s.rt().activeTurn!;
  assert.ok(lastTurn);
  await fake.interrupt(s.rt().record.native, lastTurn);
  await until(() => s.current() === undefined, "the last wake turn finished");
});

test("a restart preserves a future schedule and delivers one overdue wake without catching up", async t => {
  const s = await setup(t, undefined, 0, 240_000);
  await untilIdle(s.d, s.threadId);
  const wake = await s.schedule({ duration: 60, quantity: 4 });
  await s.restart();
  assert.deepEqual(s.current(), wake);
  assert.equal((await s.wakes()).length, 0);

  await s.restart(() => s.clock.advanceTo(at(wake.nextFireAt) + 3 * 60_000));
  await until(async () => (await s.wakes()).length === 1, "overdue wake");
  await untilIdle(s.d, s.threadId);
  assert.equal(s.current()?.remaining, 3);
  // Persisted completion still anchors the next wake. At most one wake is delivered
  // for the overdue schedule, even when several of its nominal intervals elapsed.
  assert.equal((await s.wakes()).length, 1);
});

test("Stop cancels the queued wake, persists, and leaves the active turn running", async t => {
  const s = await setup(t, "/fake sleep 60000");
  const wake = await s.schedule({ duration: 60, quantity: 2 });
  s.clock.advanceTo(at(wake.nextFireAt));
  assert.equal(s.current()?.queued, true);
  const op = opId();
  await s.stop(wake.id, op);
  assert.equal(s.current(), undefined);
  assert.equal(s.rt().activeTurn, s.turnId);
  await s.stop(wake.id, op);
  await s.restart(() => s.clock.advanceTo(s.clock.now() + 61_000));
  assert.equal(s.current(), undefined);
  assert.equal((await s.wakes()).length, 0);
});

test("replacement resets the deadline and a Stop for the old ID leaves the replacement", async t => {
  const s = await setup(t);
  await untilIdle(s.d, s.threadId);
  const previous = await s.schedule({ duration: 60, quantity: 2 });
  const next = await s.schedule({ duration: 120, quantity: 1 });
  assert.notEqual(next.id, previous.id);
  assert.equal(at(next.nextFireAt), at(previous.nextFireAt) + 60_000);
  s.clock.advanceTo(at(previous.nextFireAt));
  await s.stop(previous.id);
  assert.deepEqual(s.current(), next);
  assert.equal((await s.wakes()).length, 0);
});

test("thread Stop and archive cancel their pending wake", async t => {
  const s = await setup(t, "/fake sleep 60000");
  await s.schedule();
  await s.c.request("turn/interrupt", { threadId: s.threadId, turnId: s.turnId });
  await untilIdle(s.d, s.threadId);
  assert.equal(s.current(), undefined);
  await s.schedule();
  await s.c.request("thread/archive", { threadId: s.threadId, opId: opId() });
  await s.c.request("thread/unarchive", { threadId: s.threadId, opId: opId() });
  assert.equal(s.current(), undefined);
});

test("MCP advertises wake_me_in and its limits are enforced", async t => {
  assert.ok(TOOL_NAMES.has("wake_me_in"));
  assert.match(SERVER_INSTRUCTIONS, /wake_me_in/);
  const s = await setup(t);
  await untilIdle(s.d, s.threadId);
  for (const duration of [undefined, 59, 60.5, 86_401, "60", null]) {
    const result = await s.tool({ duration });
    assert.equal(result.isError, true);
    assert.match(result.text, /duration.*60.*86400/);
  }
  for (const quantity of [0, -1, 1.5, 101, "1", null]) {
    const result = await s.tool({ duration: 60, quantity });
    assert.equal(result.isError, true);
    assert.match(result.text, /quantity.*1.*100/);
  }
  assert.equal(s.current(), undefined);
  assert.equal((await s.schedule({ duration: 86_400, quantity: 100 })).total, 100);
});

test("the schedule card keeps its original identity through replacement, Stop, trim, and restart", async t => {
  const s = await setup(t, "/fake sleep 60000");
  const old = await s.schedule();
  const cardId = (id: string) => `wake-schedule:${id}`;
  const find = async (id: string, state: string) => (await itemsOf(s.c, s.threadId)).find(
    item => item.id === cardId(id) && cardState(item) === state);
  assert.equal((await until(() => find(old.id, "active"), "active card")).turnId, s.turnId);
  const next = await s.schedule({ duration: 120, quantity: 3 });
  assert.equal((await until(() => find(old.id, "replaced"), "replaced card")).turnId, s.turnId);
  await until(() => find(next.id, "active"), "replacement card");
  // Simulate failing to append the Stop outcome after the schedule file was committed.
  const fault = t.mock.method(s.d.core, "journalWakeSchedule", async () => { throw new Error("injected wake card write failure"); });
  try {
    await s.stop(next.id);
    await until(() => s.current() === undefined, "stopped schedule");
  } finally {
    fault.mock.restore();
  }
  await s.restart();
  const stopped = await until(() => find(next.id, "stopped"), "stopped card replayed from the outbox");
  assert.equal(stopped.turnId, s.turnId);

  await s.c.request("thread/subscribe", { threadId: s.threadId });
  const journal = s.rt().journal!;
  const head = journal.headSeq;
  await s.c.request("thread/ack", { threadId: s.threadId, epoch: journal.epoch, seq: head });
  await journal.drain();
  journal.trimThrough(head);
  assert.ok(journal.wakeHistory().has(cardId(next.id)));
  await s.restart();
  const fake = fakeOf(s.d);
  const read = fake.readThread.bind(fake);
  fake.readThread = async (id, page) => {
    const history = await read(id, page);
    if (!page.cursor) history.items.push(
      { id: "native-wake-call", turnId: s.turnId, kind: "toolCall", status: "completed",
        tool: "mcp", title: "hird.wake_me_in", output: `Wake schedule ID: ${next.id}` },
      { id: "native-after-call", turnId: s.turnId, kind: "agentMessage", status: "completed", text: "I set the schedule." },
    );
    return history;
  };
  s.rt().projection = null;
  const items = await itemsOf(s.c, s.threadId);
  assert.equal(items.filter(item => item.id === cardId(old.id)).length, 1);
  assert.equal(items.filter(item => item.id === cardId(next.id)).length, 1);
  assert.equal(items.findIndex(item => item.id === cardId(next.id)),
    items.findIndex(item => item.id === "native-wake-call") + 1);
  assert.equal(items.findIndex(item => item.id === "native-after-call"),
    items.findIndex(item => item.id === cardId(next.id)) + 1);
  assert.ok(await find(old.id, "replaced"));
  assert.ok(await find(next.id, "stopped"));
});

test("a late first card write restores the position where the wake call was accepted", async t => {
  const s = await setup(t, "/fake sleep 60000");
  const note = (id: string) => s.d.core.journalMeshNotice(s.rt(), {
    id, turnId: s.turnId, status: "completed", kind: "agentMessage", text: id,
  });
  await note("original-call-position");
  const attempts: unknown[] = [];
  const fault = t.mock.method(s.d.core, "journalWakeSchedule", async (_thread: ReturnType<typeof s.rt>, item: Item) => {
    attempts.push(cardState(item));
    throw new Error("injected wake card write failure");
  });
  let id: string;
  try {
    const result = await s.tool({ duration: 60 });
    assert.equal(result.isError, false, result.text);
    id = /Wake schedule ID: ([0-9a-f-]+)/.exec(result.text)![1]!;
    await until(() => attempts.includes("active"), "the opening card write failed");
    await note("later-same-turn-activity");
    await s.stop(id);
    await until(() => attempts.includes("stopped"), "the stopped card write failed");
    assert.ok(!(await itemsOf(s.c, s.threadId)).some(item => item.id === `wake-schedule:${id}`));
  } finally {
    fault.mock.restore();
  }
  await s.restart();
  const items = await itemsOf(s.c, s.threadId);
  const start = items.findIndex(item => item.id === "original-call-position");
  assert.ok(start >= 0);
  assert.equal(items[start + 1]?.id, `wake-schedule:${id}`);
  assert.equal(cardState(items[start + 1]!), "stopped");
  assert.equal(items[start + 2]?.id, "later-same-turn-activity");
});

test("the daemon exposes wake state and Stop only to a client that negotiated them", async t => {
  const s = await setup(t);
  await untilIdle(s.d, s.threadId);
  const legacy = await s.connect(false);
  t.after(() => legacy.close());
  const wake = await s.schedule();
  const modern = await s.c.request("thread/sync", { token: "" });
  const older = await legacy.request("thread/sync", { token: "" });
  assert.deepEqual(modern.changed.find((row: { id: string }) => row.id === s.threadId)?.wake, wake);
  assert.equal(older.changed.find((row: { id: string }) => row.id === s.threadId)?.wake, undefined);
  const stop = await legacy.call("thread/wakeStop", { threadId: s.threadId, wakeId: wake.id, opId: opId() });
  assert.equal(stop.type === "error" && stop.error.code, "capability_missing");
  assert.deepEqual(s.current(), wake);
});

test("wake attribution survives asynchronous journal pruning and a daemon restart", async t => {
  const s = await setup(t, undefined, 0, 60_000, { ceilingBytes: 16_384 });
  await untilIdle(s.d, s.threadId);
  const wake = await s.schedule();
  s.clock.advanceTo(at(wake.nextFireAt));
  await until(async () => (await s.wakes()).length === 1);
  await untilIdle(s.d, s.threadId);
  const journal = s.rt().journal!;
  await s.d.core.journalMeshNotice(s.rt(), {
    id: "wake-test-trim-pressure", turnId: "", status: "completed", kind: "notice", noticeKind: "info",
    text: "x".repeat(32_768),
  });
  await until(() => !journal.entries().some(({ event }) => event.type === "itemCompleted" && isWake(event.item)),
    "the journal maintenance worker trimmed the wake");
  await s.restart();
  const items = await itemsOf(s.c, s.threadId);
  const wakeItems = items.filter(isWake);
  assert.equal(wakeItems.length, 1);
  assert.equal(items.filter(i => i.turnId === wakeItems[0]!.turnId && i.kind === "userMessage").length, 0);
});

test("deleting an idle thread cancels its schedule", async t => {
  const s = await setup(t);
  await untilIdle(s.d, s.threadId);
  const wake = await s.schedule();
  await s.c.request("thread/delete", { threadId: s.threadId, opId: opId(), alsoInHarness: false });
  s.clock.advanceTo(at(wake.nextFireAt));
  assert.equal(s.d.mesh.hasPendingWake, false);
  await s.restart();
  assert.equal(s.d.mesh.hasPendingWake, false);
});

test("a scheduled wake counts toward the mesh budget and waits for Continue when exhausted", async t => {
  const s = await setup(t);
  await untilIdle(s.d, s.threadId);
  const root = s.d.mesh.addressOf(s.threadId);
  await s.c.request("mesh/policy", { opId: opId(), update: { budget: { agentTurns: 1 } } });
  const wake = await s.schedule({ duration: 60, quantity: 2 });
  s.clock.advanceTo(at(wake.nextFireAt));
  await until(async () => (await s.wakes()).length === 1);
  await untilIdle(s.d, s.threadId);
  const budget = await s.c.request("mesh/budget", { root });
  assert.equal(budget.exhausted, true);
  assert.equal(budget.used.agentTurns, 1);

  s.clock.advanceTo(at(await until(() => s.current()?.nextFireAt, "next wake deadline")));
  assert.equal(s.current()?.queued, true);
  assert.equal((await s.wakes()).length, 1);
  await s.c.request("mesh/budget", { root, opId: opId(), action: "continue" });
  await until(async () => (await s.wakes()).length === 2, "wake after Continue");
  await untilIdle(s.d, s.threadId);
  await until(async () => (await s.c.request("mesh/budget", { root })).used.agentTurns === 2, "repeat counted");
});

for (const form of ["user input", "Claude peer notice"] as const) {
  test(`${form} recovers wake attribution before the transcript opening reaches disk`, async t => {
    const s = await setup(t);
    await untilIdle(s.d, s.threadId);
    const reached = signal();
    const release = signal();
    const fake = fakeOf(s.d);
    fake.afterAccept = async () => {
      reached.resolve();
      await release.promise;
      throw new InputOutcomeUnknown("The acknowledgement was lost");
    };

    const wake = await s.schedule({ duration: 60, quantity: 1 });
    s.clock.advanceTo(at(wake.nextFireAt));
    try {
      await reached.promise;
      const page = await fake.readThread(s.rt().record.native, {});
      assert.ok(page.items.some(item => item.kind === "userMessage" && item.turnId !== s.turnId));
      assert.ok(!s.rt().journal!.entries().some(({ event }) => event.type === "itemCompleted" && isWake(event.item)));
    } finally {
      release.resolve();
    }
    await until(() => s.current() === undefined, "unconfirmed wake schedule ended");
    await s.restart();
    if (form === "Claude peer notice") {
      const resumed = fakeOf(s.d);
      const read = resumed.readThread.bind(resumed);
      resumed.readThread = async (thread, page) => {
        const history = await read(thread, page);
        history.items = history.items.map(item => {
          if (item.kind !== "userMessage" || item.turnId === s.turnId) return item;
          return promptItem(item.id, item.turnId, item.parts, { kind: "peer", from: "hird", name: "HIRD" });
        });
        return history;
      };
    }
    const items = await itemsOf(s.c, s.threadId);
    assert.equal(items.filter(isWake).length, 1);
    assert.equal(items.filter(i => i.kind === "userMessage").length, 1);
    assert.ok(items.some(i => i.kind === "notice" && i.noticeKind === "warning" && /could not confirm/.test(i.text)));
    assert.ok(items.some(i => i.id === `wake-schedule:${wake.id}` && cardState(i) === "uncertain"));
  });
}

test("an unconfirmed wake is not sent again and the schedule goes on; two in a row end it", async t => {
  const s = await setup(t);
  await untilIdle(s.d, s.threadId);
  const fake = fakeOf(s.d);
  let attempts = 0;
  const start = fake.startTurn.bind(fake);
  fake.startTurn = (id, input, overrides) => {
    if (input.origin === "mesh") attempts++;
    return start(id, input, overrides);
  };
  const unconfirmed = new Set<number>();
  fake.afterAccept = () => {
    if (unconfirmed.has(attempts)) throw new InputOutcomeUnknown("Claude Code held the message for review");
  };
  const warnings = async () => (await itemsOf(s.c, s.threadId))
    .flatMap(i => i.kind === "notice" && i.noticeKind === "warning" && /could not confirm/.test(i.text) ? [i.text] : []);
  const fire = async (ordinal: number) => {
    const due = at(await until(() => s.current()?.nextFireAt, `wake ${ordinal} deadline`));
    s.clock.advanceTo(due);
    await until(() => attempts === ordinal, `wake ${ordinal} handed over`);
    await untilIdle(s.d, s.threadId);
    return due;
  };

  unconfirmed.add(1).add(3).add(4);
  const wake = await s.schedule({ duration: 60, quantity: 5 });
  const first = await fire(1);
  const kept = await until(() => s.current()?.remaining === 4 ? s.current() : undefined, "the schedule goes on");
  assert.equal(kept.id, wake.id);
  assert.equal(at(kept.nextFireAt), first + 60_000, "the next wake is one interval after the unconfirmed one");
  assert.match((await warnings())[0]!, /wake 1 of 5 .* will not be sent again/);
  assert.equal(attempts, 1, "the unconfirmed wake is not sent again");

  await fire(2);
  await until(() => s.current()?.remaining === 3 && s.current()?.nextFireAt, "a confirmed wake advances as usual");
  await fire(3);
  await until(() => s.current()?.remaining === 2 && s.current()?.nextFireAt, "a confirmed wake in between resets the count");
  await fire(4);
  await until(() => s.current() === undefined, "the second unconfirmed wake in a row ends the schedule");
  assert.equal(attempts, 4);
  const notes = await warnings();
  assert.equal(notes.length, 3);
  assert.match(notes.at(-1)!, /second wake in a row\. The wake schedule ended/);
  const items = await itemsOf(s.c, s.threadId);
  assert.ok(items.some(i => i.id === `wake-schedule:${wake.id}` && cardState(i) === "uncertain"));
});

test("a completed wake keeps its next anchor after advance-write failure and separate journal acknowledgements", async t => {
  const s = await setup(t);
  await untilIdle(s.d, s.threadId);
  const fake = fakeOf(s.d);
  const start = fake.startTurn.bind(fake);
  fake.startTurn = (id, input, overrides) => start(id, { ...input, text: "/fake sleep 60000" }, overrides);
  const wake = await s.schedule({ duration: 60, quantity: 2 });
  s.clock.advanceTo(at(wake.nextFireAt));
  const active = await until(() => s.rt().activeTurn, "wake in progress");
  await until(() => s.current()?.remaining === 1, "confirmed wake");
  const journal = s.rt().journal!;
  const trim = async () => {
    const head = journal.headSeq;
    await s.c.request("thread/ack", { threadId: s.threadId, epoch: journal.epoch, seq: head });
    await journal.drain();
    journal.trimThrough(head);
  };
  await trim();
  assert.ok([...journal.wakeHistory().values()].some(row => row.item.turnId === active));

  const rename = fsio.renameSync;
  const fault = t.mock.method(fsio, "renameSync", (from: string, to: string) => {
    if (to === path.join(s.home, "wakes.json")) throw new Error("injected failure saving the schedule advance");
    return rename(from, to);
  });
  const endedAt = await (async () => {
    try {
      await fake.interrupt(s.rt().record.native, active);
      await untilIdle(s.d, s.threadId);
      const ended = journal.entries().find(({ event }) => event.type === "turnCompleted" && event.turnId === active)?.event;
      assert.ok(ended?.type === "turnCompleted");
      assert.equal(s.current()?.nextFireAt, undefined, "the advance write failed");
      await trim();
      assert.ok(!journal.entries().some(({ event }) => event.type === "turnCompleted"));
      return at(ended.at);
    } finally {
      fault.mock.restore();
    }
  })();
  await s.restart();
  assert.equal(s.current()?.remaining, 1);
  assert.equal(at(s.current()?.nextFireAt), endedAt + 60_000);
});

test("Stop and replacement fence a preparing wake and report a handoff already in progress", async t => {
  const s = await setup(t);
  await untilIdle(s.d, s.threadId);
  const fake = fakeOf(s.d);
  const start = fake.startTurn.bind(fake);
  for (const action of ["Stop", "replace"] as const) {
    const reached = signal();
    const release = signal();
    fake.startTurn = async (id, input, overrides) => {
      reached.resolve();
      await release.promise;
      return start(id, input, overrides);
    };
    const wake = await s.schedule();
    s.clock.advanceTo(at(wake.nextFireAt));
    try {
      await reached.promise;
      if (action === "Stop") {
        await s.stop(wake.id);
        assert.equal(s.current(), undefined);
      } else {
        const replacement = await s.schedule({ duration: 120 });
        assert.notEqual(replacement.id, wake.id);
      }
    } finally {
      release.resolve();
    }
    await untilIdle(s.d, s.threadId);
    assert.equal((await s.wakes()).length, 0);
  }

  fake.startTurn = start;
  const reached = signal();
  const release = signal();
  fake.afterAccept = async () => { reached.resolve(); await release.promise; };
  const wake = await s.schedule();
  s.clock.advanceTo(at(wake.nextFireAt));
  try {
    await reached.promise;
    await assert.rejects(s.stop(wake.id), { code: "wake_handoff_in_progress" });
    const replacement = await s.tool({ duration: 120 });
    assert.equal(replacement.isError, true);
    assert.match(replacement.text, /waiting for it to confirm the turn/);
  } finally {
    release.resolve();
  }
  await until(async () => (await s.wakes()).length === 1, "the wake already handed to the harness");
});

test("a due wake can run behind a paused composer queue", async t => {
  const s = await setup(t, "/fake sleep 60000");
  const fake = fakeOf(s.d);
  const start = fake.startTurn.bind(fake);
  fake.startTurn = (id, input, overrides) => input.origin === "user"
    ? Promise.reject(new Error("refused queued message")) : start(id, input, overrides);
  await s.c.request("turn/start", { opId: opId(), threadId: s.threadId, input: text("/fake say queued"), delivery: "queue" });
  const wake = await s.schedule();
  await fake.interrupt(s.rt().record.native, s.turnId);
  await until(() => s.rt().queuePaused, "queue paused after refusal");
  s.clock.advanceTo(at(wake.nextFireAt));
  await until(async () => (await s.wakes()).length === 1, "wake despite paused queue");
  assert.equal(s.rt().queuePaused, true);
  assert.equal(s.rt().userQueue.length, 1);
});

test("a message queued during wake preparation is dispatched before the wake", async t => {
  const s = await setup(t);
  await untilIdle(s.d, s.threadId);
  const fake = fakeOf(s.d);
  const start = fake.startTurn.bind(fake);
  const reached = signal();
  const release = signal();
  fake.startTurn = async (id, input, overrides) => {
    if (input.origin === "mesh") {
      reached.resolve();
      await release.promise;
    }
    return start(id, input, overrides);
  };
  const wake = await s.schedule();
  s.clock.advanceTo(at(wake.nextFireAt));
  try {
    await reached.promise;
    const result = await s.c.request("turn/start", {
      opId: opId(), threadId: s.threadId, input: text("/fake say composer first"), delivery: "queue",
    });
    assert.equal(result.outcome, "queued");
  } finally {
    release.resolve();
  }
  await until(async () => (await s.wakes()).length === 1, "wake after composer message");
  assert.deepEqual(fake.received.map(({ input }) => input.origin), ["user", "user", "mesh"]);
});
