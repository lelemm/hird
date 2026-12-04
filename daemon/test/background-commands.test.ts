// The background mark's input (P439): a thread whose turn ended while processes its harness
// started still run is `idle` with those processes in `ThreadSummary.runningCommands`; the
// window shows the shell mark from that. The processes ending clear it, and the next turn is
// `running` whatever still runs.
import { test } from "node:test";
import assert from "node:assert/strict";
import * as fs from "node:fs";
import { FAKE, client, fakeOf, opId, startDaemon, text, tmpHome, until } from "./helpers.js";

test("background processes outlive the turn in the summary, and the next turn runs", async () => {
  const home = tmpHome("ybackground-");
  const d = await startDaemon(home);
  try {
    const c = await client(d);
    const started = await c.request<{ threadId: string; turnId: string }>("thread/start", {
      opId: opId(), instance: FAKE, cwd: home, input: text("/fake say starting the dev server"),
    });
    const threadId = started.threadId;
    const thread = d.core.thread(threadId)!;
    const provider = fakeOf(d);
    const dev = { id: "dev", command: "npm run dev", observedAt: new Date().toISOString(), canStop: true };
    provider.events.emit({ type: "runningCommands", thread: thread.record.native!, commands: [dev] });
    await until(() => !thread.activeTurn, "the first turn to end");
    const synced = async () => ((await c.request<any>("thread/sync", {})).changed as any[]).find((s) => s.id === threadId);

    // The turn is over; the process is not.
    let s = await until(async () => {
      const row = await synced();
      return row?.state === "idle" && row.runningCommands?.length ? row : undefined;
    }, "the idle summary with its background processes");
    assert.equal(s.state, "idle");
    assert.equal(s.turnActive, false);
    assert.deepEqual(s.runningCommands.map((r: any) => r.command), ["npm run dev"]);

    // Its next turn: running, with the process still listed.
    const t = await c.request<{ turnId: string }>("turn/start", { opId: opId(), threadId, input: text("/fake stall") });
    await until(() => d.core.summaryOf(thread).state === "running", "the next turn to run");
    s = await synced();
    assert.equal(s.state, "running");
    assert.equal(s.runningCommands.length, 1);
    await c.request("turn/interrupt", { threadId, turnId: t.turnId });
    await until(() => !thread.activeTurn, "the interrupted turn to end");

    // The process ended: nothing left to show.
    provider.events.emit({ type: "runningCommands", thread: thread.record.native!, commands: [] });
    await until(async () => (await synced())?.runningCommands === undefined, "the list to clear");
    s = await synced();
    assert.equal(s.state, "idle");
    await c.close();
  } finally {
    await d.stop("test");
    fs.rmSync(home, { recursive: true, force: true });
  }
});
