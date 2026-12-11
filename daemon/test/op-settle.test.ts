// `op/settle` (P618): after a lost answer the window asks where an operation stands. The answer
// is read from the operation log; an operation the log never saw is fenced, so a late copy is
// refused instead of acting. Nothing here ever runs an operation.

import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { test } from "node:test";
import { NOT_DELIVERED, OpLog } from "../src/session/ops.js";
import { Persistence } from "../src/util/persist.js";

function home(): { file: string; done(): void } {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "hird-settle-"));
  return { file: path.join(dir, "ops.jsonl"), done: () => fs.rmSync(dir, { recursive: true, force: true }) };
}

test("a finished operation settles to its outcome and is never run again", async () => {
  const h = home();
  const ops = new OpLog(h.file, new Persistence(() => {}));
  try {
    assert.deepEqual(await ops.run("turn/start", "sent", async () => ({ turnId: "t1" })), { turnId: "t1" });
    assert.deepEqual(await ops.settle("turn/start", "sent"), { state: "done", result: { turnId: "t1" } });
    await assert.rejects(ops.run("turn/start", "refused", async () => { throw Object.assign(new Error("no")); }));
    const failed = await ops.settle("turn/start", "refused");
    assert.equal(failed.state, "failed");
    await assert.rejects(ops.settle("thread/update", "sent"), /used for turn\/start/);
  } finally {
    await ops.close();
    h.done();
  }
});

test("an operation never seen is fenced, durably: a late copy is refused, not carried out", async () => {
  const h = home();
  const first = new OpLog(h.file, new Persistence(() => {}));
  let ran = 0;
  try {
    assert.deepEqual(await first.settle("turn/start", "lost"), { state: "fenced" });
    assert.deepEqual(await first.settle("turn/start", "lost"), { state: "fenced" }, "settling again says the same");
    await assert.rejects(first.run("turn/start", "lost", async () => ++ran), (e: { code?: string }) => e.code === NOT_DELIVERED);
  } finally {
    await first.close();
  }
  const second = new OpLog(h.file, new Persistence(() => {}));
  try {
    await assert.rejects(second.run("turn/start", "lost", async () => ++ran), (e: { code?: string }) => e.code === NOT_DELIVERED);
    assert.equal(ran, 0, "the fenced operation never ran");
  } finally {
    await second.close();
    h.done();
  }
});

test("an operation running now settles as running, and one that arrives during a fence joins it", async () => {
  const h = home();
  const ops = new OpLog(h.file, new Persistence(() => {}));
  try {
    let release!: () => void;
    const gate = new Promise<void>((r) => { release = r; });
    const running = ops.run("turn/start", "slow", async () => { await gate; return { turnId: "t2" }; });
    await new Promise((r) => setTimeout(r, 20));
    assert.deepEqual(await ops.settle("turn/start", "slow"), { state: "running" });
    release();
    assert.deepEqual(await running, { turnId: "t2" });

    let ran = 0;
    const fence = ops.settle("turn/start", "racing");
    const late = ops.run("turn/start", "racing", async () => ++ran);
    assert.deepEqual(await fence, { state: "fenced" });
    await assert.rejects(late, (e: { code?: string }) => e.code === NOT_DELIVERED);
    assert.equal(ran, 0);
  } finally {
    await ops.close();
    h.done();
  }
});
