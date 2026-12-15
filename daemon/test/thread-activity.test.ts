// A running turn's work is activity: the sidebar's age is the thread's last activity, not
// the start of a long turn.
import { test } from "node:test";
import assert from "node:assert/strict";
import { FAKE, client, fakeOf, opId, startDaemon, text, tmpHome, until } from "./helpers.js";

test("items in a running turn refresh the thread's last activity, throttled", async () => {
  const home = tmpHome("yactivity-");
  const d = await startDaemon(home, { activityTouchMs: 1500 });
  try {
    const c = await client(d);
    const { threadId } = await c.request<{ threadId: string }>("thread/start", {
      opId: opId(), instance: FAKE, cwd: home, input: text("/fake stall"),
    });
    const thread = d.core.thread(threadId)!;
    await until(() => d.core.summaryOf(thread).state === "running", "the turn to run");
    const native = thread.record.native!;
    const turnId = thread.activeTurn!;
    const started = d.core.summaryOf(thread).updatedAt;
    const item = (n: number) => ({ type: "itemCompleted", thread: native, turnId,
      item: { id: `msg-${n}`, turnId, kind: "agentMessage", status: "completed", text: `step ${n}` } });

    // Within the interval: no change.
    fakeOf(d).events.emit(item(1) as any);
    await new Promise((r) => setTimeout(r, 50));
    assert.equal(d.core.summaryOf(thread).updatedAt, started);

    // After it: the next item moves the age forward, and the index carries it.
    await new Promise((r) => setTimeout(r, 1600));
    fakeOf(d).events.emit(item(2) as any);
    await until(() => d.core.summaryOf(thread).updatedAt > started, "the last activity to advance");
    const row = await until(async () => {
      const changed = ((await c.request<any>("thread/sync", {})).changed as any[]).find((s) => s.id === threadId);
      return changed && changed.updatedAt > started ? changed : undefined;
    }, "the index to carry the new activity");
    assert.equal(row.state, "running");
  } finally {
    await d.stop("test");
  }
});
