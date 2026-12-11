// P619: the thread index as patches, with volatile changes coalesced, under the client feature
// `indexPatches`.
import { test } from "node:test";
import assert from "node:assert/strict";
import { isDeepStrictEqual } from "node:util";
import { INDEX_HOLD_MS, IndexStream, diffSummary } from "../src/protocol/index-stream.js";
import { TestClient, startDaemon, startThread, tmpHome, until, waitTurnDone } from "./helpers.js";

function recorder() {
  const out: Array<{ method: string; params: any }> = [];
  return { out, send: (method: string, params: unknown) => out.push({ method, params }) };
}

const row = (over: Record<string, unknown> = {}) => ({ id: "t1", title: "One", state: "idle", updatedAt: "a", preview: "", ...over });

test("a changed field travels alone, and an absent one is named", () => {
  assert.deepEqual(diffSummary(row({ branch: "main" }), row({ title: "Two" })), { set: { title: "Two" }, unset: ["branch"] });
});

test("the first summary is whole with a revision; later ones are patches on it", () => {
  let now = 0;
  const r = recorder();
  const s = new IndexStream(r.send, () => now);
  s.updated({ thread: row(), token: "k1" });
  s.updated({ thread: row({ state: "running" }), token: "k2" });
  assert.deepEqual(r.out, [
    { method: "thread/updated", params: { thread: row(), token: "k1", rev: 1 } },
    { method: "thread/patched", params: { threadId: "t1", token: "k2", set: { state: "running" }, base: 1, rev: 2 } },
  ]);
  s.close();
});

test("volatile changes wait; an urgent one sends them first, in order", () => {
  let now = 0;
  const r = recorder();
  const s = new IndexStream(r.send, () => now);
  s.updated({ thread: row(), token: "k1" });
  s.updated({ thread: row({ id: "t2" }), token: "k2" });
  now = 10;
  s.updated({ thread: row({ updatedAt: "b", preview: "working" }), token: "k3" });
  s.updated({ thread: row({ updatedAt: "c", preview: "still working" }), token: "k4" });
  s.updated({ thread: row({ id: "t2", updatedAt: "b" }), token: "k5" });
  assert.equal(r.out.length, 2, "held");
  s.updated({ thread: row({ id: "t2", updatedAt: "b", state: "needsAttention" }), token: "k6" });
  assert.deepEqual(r.out.slice(2).map((m) => [m.params.threadId, m.params.token]), [["t1", "k4"], ["t2", "k6"]]);
  assert.equal(r.out[2]!.params.set.preview, "still working", "only the newest of the held changes");
  s.close();
});

test("held changes leave after the hold, and a removal sends them first", async () => {
  const r = recorder();
  const s = new IndexStream(r.send);
  s.updated({ thread: row(), token: "k1" });
  s.updated({ thread: row({ updatedAt: "b" }), token: "k2" });
  assert.equal(r.out.length, 1);
  await new Promise((res) => setTimeout(res, INDEX_HOLD_MS + 100));
  assert.equal(r.out.length, 2, "sent after the hold");
  s.updated({ thread: row({ id: "t2" }), token: "k3" });
  s.updated({ thread: row({ id: "t2", updatedAt: "c" }), token: "k4" });
  s.updated({ thread: row({ updatedAt: "c" }), token: "k5" });
  s.removed({ threadId: "t1", token: "k6" } as never);
  assert.deepEqual(r.out.slice(3).map((m) => [m.method, m.params.token]), [["thread/patched", "k4"], ["thread/removed", "k6"]],
    "another thread's held change first; none for the removed thread");
  s.close();
});

test("a client that offers indexPatches gets thread/patched; one that does not gets thread/updated", async () => {
  const daemon = await startDaemon(tmpHome());
  try {
    const plain = await TestClient.connect(daemon.socketPath);
    await plain.initialize("c_plain");
    const patched = await TestClient.connect(daemon.socketPath);
    const init = await patched.initialize("c_patch", "test-host", false, ["indexPatches"]);
    assert.ok(init.features.includes("indexPatches"), "announced back");
    const t = await startThread(patched, "/fake say hi");
    await patched.request("thread/subscribe", { threadId: t.threadId, epoch: 1, afterSeq: 0 });
    await waitTurnDone(patched, t.threadId, t.turnId);
    await until(() => patched.notifications.find((n) => n.method === "thread/patched" && n.params.threadId === t.threadId), "a patch");
    const mine = patched.notifications.filter((n) => n.params?.thread?.id === t.threadId || n.params?.threadId === t.threadId);
    assert.equal(mine[0]!.method, "thread/updated");
    assert.equal(typeof mine[0]!.params.rev, "number");
    // Rebuilt from the patches, the summary is the one a plain client holds.
    await until(() => plain.notifications.some((n) => n.method === "thread/updated" && n.params.thread.id === t.threadId), "plain update");
    const rebuild = () => {
      let rebuilt: any = null;
      for (const n of mine.concat(patched.notifications.filter((n) => n.params?.threadId === t.threadId && !mine.includes(n)))) {
        if (n.method === "thread/updated") rebuilt = { ...n.params.thread };
        else if (n.method === "thread/patched") { Object.assign(rebuilt, n.params.set); for (const k of n.params.unset ?? []) delete rebuilt[k]; }
      }
      return rebuilt;
    };
    const lastPlain = () => plain.notifications.filter((n) => n.method === "thread/updated" && n.params.thread.id === t.threadId).at(-1)!.params.thread;
    // A volatile change reaches the plain client at once and the patched one up to
    // INDEX_HOLD_MS later: wait until the two agree rather than for a fixed time.
    await until(() => isDeepStrictEqual(rebuild(), lastPlain()), "the patched summary to catch up", INDEX_HOLD_MS * 20).catch(() => {});
    assert.deepEqual(rebuild(), lastPlain());
    assert.ok(plain.notifications.every((n) => n.method !== "thread/patched"));
    await plain.close();
    await patched.close();
  } finally {
    await daemon.stop("test");
  }
});

// Bytes on the target link for a turn's churn of ten workers, before and after P619, on rows
// shaped like a live hub's: HIRD_INDEX_SAMPLE=rows.json (a JSON array of summaries; nothing of
// it is kept). A simulated clock: each worker changes every 100 ms.
test("measure: target link bytes for worker churn", { skip: !process.env.HIRD_INDEX_SAMPLE }, async () => {
  const fs = await import("node:fs");
  const all: any[] = JSON.parse(fs.readFileSync(process.env.HIRD_INDEX_SAMPLE!, "utf8"));
  const workers = all.filter((r) => r.spawnedBy && !r.archived).slice(0, 10)
    .map((r) => ({ ...r, preview: String(r.preview ?? "").slice(0, 200) }));
  let now = 0;
  let after = 0;
  const s = new IndexStream((method, params) => { after += JSON.stringify({ type: "notification", method, params }).length; }, () => now);
  let before = 0;
  let token = 0;
  const push = (thread: any) => {
    const params = { thread, token: `idx1:${++token}` };
    const old = { ...thread, preview: (all.find((r) => r.id === thread.id)?.preview ?? "") };
    before += JSON.stringify({ type: "notification", method: "thread/updated", params: { ...params, thread: old } }).length;
    s.updated(params);
  };
  for (const w of workers) push({ ...w, state: "idle", turnActive: false });
  const setup = after;
  before = 0;
  for (let step = 1; step <= 21; step++) {
    now += 100;
    for (const w of workers) {
      const running = step <= 20;
      push({ ...w, state: running ? "running" : "idle", turnActive: running,
        updatedAt: new Date(Date.UTC(2026, 11, 10, 0, 0, step)).toISOString(),
        ...(step % 5 === 0 ? { git: { ...(w.git ?? {}), modified: (w.git?.modified ?? 0) + step } } : {}) });
    }
  }
  s.flush();
  after -= setup;
  console.log(`target link, ${workers.length} workers x 21 changes: before ${before} B; after ${after} B (${(100 * after / before).toFixed(1)}%)`);
  s.close();
});
