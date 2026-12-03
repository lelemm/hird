import { test } from "node:test";
import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as path from "node:path";
import type { ThreadOlderResult, ThreadSyncResult } from "../src/protocol/generated/types.js";
import { client, fakeOf, FAKE, opId, startDaemon, startThread, tmpHome, waitTurnDone, readAll } from "./helpers.js";

test("local-only parent deletion preserves native subagent ancestry and history across restart", async (t) => {
  const home = tmpHome("yf-");
  let daemon = await startDaemon(home);
  let host = await client(daemon);
  t.after(async () => {
    await host.close();
    await daemon.stop("test");
    fs.rmSync(home, { recursive: true, force: true });
  });
  const { threadId: parent, turnId } = await startThread(host,
    "/fake subagent Explore | Trace the parser | The parser has three stages.");
  await host.request("thread/subscribe", { threadId: parent });
  await waitTurnDone(host, parent, turnId);
  const readIndex = () => host.request<ThreadSyncResult>("thread/sync", { token: "" });
  const initial = await readIndex();
  const child = initial.changed?.find((s) => s.subagent && s.title === "Trace the parser");
  assert.ok(child);
  const address = daemon.mesh.addressOf(parent);
  assert.equal(child.spawnedBy, address);
  assert.ok(initial.changed?.some((summary) => summary.id === parent));
  const native = daemon.core.thread(parent)?.record.native;
  assert.ok(native);

  await host.request("thread/unsubscribe", { threadId: parent });
  await host.request("thread/delete", { opId: opId(), threadId: parent, alsoInHarness: false });
  assert.ok(!((await readIndex()).changed?.some((summary) => summary.id === parent)));
  assert.ok(fakeOf(daemon).nativeIds().includes(native), "the native session was kept");

  await host.close();
  await daemon.stop("test");
  // An auxiliary path used by the discarded receipt implementation has no role in startup.
  fs.writeFileSync(path.join(home, "parent-removals"), "obsolete optional state");
  daemon = await startDaemon(home);
  host = await client(daemon);
  const found = (await readIndex()).changed?.find((summary) => summary.id === child.id);
  assert.equal(found?.spawnedBy, address);
  assert.equal(found?.control, "external", "historical ancestry does not grant control");
  assert.ok((await readAll(host, child.id)).flatMap((page) => page.items)
    .some((item) => item.kind === "agentMessage" && item.text === "The parser has three stages."));
});

test("worker ancestry and ordinary sync preserve P428, discovery caps and older-page memos", async (t) => {
  const home = tmpHome("yf-");
  const daemon = await startDaemon(home);
  const host = await client(daemon);
  t.after(async () => {
    await host.close();
    await daemon.stop("test");
    fs.rmSync(home, { recursive: true, force: true });
  });
  const folder = fs.mkdtempSync(path.join(home, "paused-"));
  const fake = fakeOf(daemon);
  fake.addOldThreads(1, 1, "paused-", folder);
  fake.addOldThreads(1, 3, "capped-");
  await host.request("provider/refresh", { instance: FAKE });
  const sync = (token = "") => host.request<ThreadSyncResult>("thread/sync", { token });
  const initial = await sync();
  const paused = initial.changed?.find(({ nativeId }) => nativeId === "paused-0")?.id;
  const capped = initial.changed?.find(({ nativeId }) => nativeId === "capped-0")?.id;
  assert.ok(paused && capped, "both start in the published index");

  const { project } = await host.request<{ project: { id: string } }>("project/create", {
    opId: opId(), folder, name: "Paused discovery",
  });
  await host.request("project/setDiscovery", { opId: opId(), projectId: project.id, enabled: false });
  await host.request("discovery/caps", { opId: opId(), update: { maxAgeDays: 2 } });
  await host.request("provider/refresh", { instance: FAKE });
  fake.addOldThreads(1, 60, "memo-");
  const older = await host.request<ThreadOlderResult>("thread/older", { query: "memo-0" });
  const memo = older.threads?.[0]?.id;
  assert.ok(memo);
  const hidden = [paused, capped, memo];
  const missingFromIndex = async () => {
    const page = await sync();
    for (const id of hidden) assert.ok(!page.changed?.some((s) => s.id === id));
    return page;
  };
  await missingFromIndex();
  const worker = await startThread(host, "/fake say New worker history.");
  const child = daemon.core.thread(worker.threadId)!;
  child.record.spawnedBy = daemon.mesh.addressOf(paused);
  child.saveRecord();
  daemon.core.updateIndex(child);
  const before = await missingFromIndex();
  assert.ok(before.changed?.some((s) => s.id === worker.threadId && s.spawnedBy === daemon.mesh.addressOf(paused)));
  assert.deepEqual(await missingFromIndex(), before);
  const incremental = await sync(before.token);
  assert.deepEqual(incremental.changed ?? [], []);
  assert.deepEqual(incremental.removed ?? [], []);
  assert.equal(daemon.core.thread(memo), undefined, "sync did not materialize the memoized record");
});
