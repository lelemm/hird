import assert from "node:assert/strict";
import { rm, writeFile } from "node:fs/promises";
import * as path from "node:path";
import { test } from "node:test";
import { FAKE, client, opId, startDaemon, startThread, text, tmpHome, until } from "./helpers.js";
import type { ThreadPlansResult } from "../src/protocol/generated/types.js";

const env = { HIRD_FAKE_PROVIDER: "1", HIRD_CODEX_PROVIDER: "0", HIRD_CLAUDE_PROVIDER: "0", FAKE_PLAN_MODE: "1" };

test("planning stores native proposals across restart, separates versions, and implements exactly once", async () => {
  const home = tmpHome("hp-");
  await writeFile(path.join(home, "instances.json"), JSON.stringify({ instances: [
    { id: FAKE, kind: "fake", enabled: true, backend: "auto", implicit: true, env: { FAKE_PLAN_MODE: "1" } }
  ] }));
  let daemon = await startDaemon(home, { env });
  let c = await client(daemon);
  try {
    const { threadId } = await startThread(c, "/fake say ready");
    const idle = () => until(() => daemon.core.thread(threadId)?.activeTurn === null, "planning turn complete");
    const list = () => c.request("thread/plan/list", { threadId }) as Promise<ThreadPlansResult>;
    await idle();
    assert.equal((await list()).enabled, false);
    await c.request("thread/plan/set", { threadId, opId: opId(), enabled: true });
    assert.equal((await list()).enabled, true);
    await c.request("turn/start", { threadId, opId: opId(), input: text("/fake propose-plan # First plan") });
    await idle();
    assert.deepEqual((await list()).revisions.map(x => x.revision), [1]);
    // The user can leave Plan without implementing the pending proposal.
    await c.request("thread/plan/set", { threadId, opId: opId(), enabled: false });
    assert.equal((await list()).enabled, false);
    await c.request("turn/start", { threadId, opId: opId(), input: text("/fake propose-plan # Not in Plan") });
    await idle();
    assert.deepEqual((await list()).revisions.map(x => x.revision), [1]);
    await c.request("thread/plan/set", { threadId, opId: opId(), enabled: true });
    assert.equal((await list()).enabled, true);
    await c.request("thread/plan/decide", { threadId, opId: opId(), revision: 1, implement: false, feedback: "/fake propose-plan # Revised plan" });
    await idle();
    const revisions = (await list()).revisions;
    assert.deepEqual(revisions.map(x => [x.revision, x.status]), [[1, "changesRequested"], [2, "proposed"]]);
    assert.equal((await c.request("thread/plan/read", { threadId, revision: 1 })).markdown, "# First plan");
    await assert.rejects(c.request("thread/plan/decide", { threadId, opId: opId(), revision: 1, implement: true }), /latest/);
    await c.close();
    await daemon.stop("test");
    daemon = await startDaemon(home, { env });
    c = await client(daemon);
    assert.deepEqual((await list()).revisions.map(x => x.revision), [1, 2]);
    assert.equal((await c.request("thread/plan/read", { threadId, revision: 2 })).markdown, "# Revised plan");
    const decision = { threadId, opId: opId(), revision: 2, implement: true };
    await c.request("thread/plan/decide", decision);
    await c.request("thread/plan/decide", decision);
    await idle();
    assert.equal((await list()).enabled, false);
    assert.equal((await list()).revisions[1]?.status, "approved");
  } finally {
    await c.close();
    await daemon.stop("test");
    await rm(home, { recursive: true, force: true });
  }
});

test("thread/start opens the first turn in Plan and leaves ordinary starts unchanged", async () => {
  const home = tmpHome("hp-first-");
  await writeFile(path.join(home, "instances.json"), JSON.stringify({ instances: [
    { id: FAKE, kind: "fake", enabled: true, backend: "auto", implicit: true, env: { FAKE_PLAN_MODE: "1" } }
  ] }));
  const daemon = await startDaemon(home, { env });
  const c = await client(daemon);
  try {
    await assert.rejects(startThread(c, "not accepted", { planMode: "on" }), /must be a boolean/);
    const { threadId } = await startThread(c, "/fake propose-plan # First turn", { planMode: true });
    await until(() => daemon.core.thread(threadId)?.activeTurn === null, "first turn complete");
    const list = await c.request("thread/plan/list", { threadId }) as ThreadPlansResult;
    assert.equal(list.enabled, true);
    assert.equal(list.revisions.length, 1);
    assert.equal((await c.request("thread/plan/read", { threadId, revision: 1 })).markdown, "# First turn");

    const { threadId: normal } = await startThread(c, "/fake say hello");
    assert.equal((await c.request("thread/plan/list", { threadId: normal })).enabled, false);
  } finally {
    await c.close();
    await daemon.stop("test");
    await rm(home, { recursive: true, force: true });
  }
});

test("a harness without the first-turn Plan capability cannot accept a planned start", async () => {
  const home = tmpHome("hp-no-first-");
  const daemon = await startDaemon(home, { env: { ...env, FAKE_PLAN_MODE: "0" } });
  const c = await client(daemon);
  try {
    await assert.rejects(startThread(c, "must not be sent", { planMode: true }), /cannot start in native Plan Mode/);
    await startThread(c, "normal start");
  } finally {
    await c.close();
    await daemon.stop("test");
    await rm(home, { recursive: true, force: true });
  }
});
