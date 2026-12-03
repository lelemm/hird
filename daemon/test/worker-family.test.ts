import { test } from "node:test";
import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as path from "node:path";
import type { HousekeepingStatusResult, ThreadFamilyApplyResult, ThreadFamilyForecastResult, ThreadOlderResult, ThreadSyncResult } from "../src/protocol/generated/types.js";
import { fsio } from "../src/util/fsx.js";
import { RetentionJournal } from "../src/session/retention.js";
import { archiveReserveFloor, assertArchiveSpace, guestVolumePath, sampleCodexArchiveSpace } from "../src/session/retention-space.js";
import { client, fakeOf, FAKE, opId, startDaemon, startThread, TestClient, tmpHome, until, waitTurnDone, readAll } from "./helpers.js";

test("WSL retention samples only guest volumes and uses the larger reserve with an explicit notice", () => {
  const mounts = [
    "1 0 8:1 / / rw - ext4 /dev/sda rw",
    "2 1 0:2 / /mnt/c rw - 9p C:\\ rw",
    "3 1 8:2 / /srv/guest\\040data rw - ext4 /dev/sdb rw",
    "4 1 0:4 / /another rw - drvfs D:\\ rw",
    "5 1 0:5 / /unverified rw - 9p virtio rw",
  ].join("\n");
  assert.equal(guestVolumePath("/srv/guest data/store", mounts), "/srv/guest data/store");
  for (const directory of ["/mnt/c/fixture", "/another/fixture"]) assert.equal(guestVolumePath(directory, mounts), "/");
  assert.equal(guestVolumePath("/unverified/store", mounts), null);
  assert.equal(guestVolumePath("/mnt/c/fixture", ""), null);
  assert.equal(guestVolumePath("/mnt/c/fixture", "2 1 0:2 / /mnt/c rw - drvfs C:\\ rw"), null);
  const gib = 1024 ** 3;
  assert.equal(archiveReserveFloor(100 * gib, true), 4 * gib);
  assert.equal(archiveReserveFloor(100 * gib, false), 2 * gib);
  assert.equal(archiveReserveFloor(4 * gib, true), gib);
  assert.equal(archiveReserveFloor(1024 * gib, true), 8 * gib);
  const sample = { directory: "/mnt/c/fixture", device: "windows", measuredDirectory: "/", spaceDevice: "guest",
    guestOnly: true, allocated: 0, perMember: 0, capacity: 100 * gib, available: 3 * gib };
  assert.throws(() => assertArchiveSpace(sample, 1024), /Windows host disk not measured/);
  assert.doesNotThrow(() => assertArchiveSpace({ ...sample, available: 5 * gib }, 1024));
});

test("the Codex archive allowance requires a calibrated database layout and bounded allocation", (t) => {
  const home = tmpHome("yaac-retention-calibration-");
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const group = ["goals_1.sqlite", "logs_2.sqlite", "memories_1.sqlite", "queue_1.sqlite", "state_5.sqlite", "thread_history_1.sqlite"];
  for (const file of group) fs.writeFileSync(path.join(home, file), "fixture");
  const measured = sampleCodexArchiveSpace(home);
  assert.equal(measured.perMember, 1024 ** 2);
  assert.equal(measured.checkpointBudget, 9 * 1024 ** 2);
  const wal = path.join(home, "state_5.sqlite-wal");
  fs.closeSync(fs.openSync(wal, "w"));
  fs.truncateSync(wal, 32 * 1024 ** 2);
  assert.throws(() => sampleCodexArchiveSpace(home), { code: "archive_store_uncalibrated" });
  fs.unlinkSync(wal);
  fs.writeFileSync(path.join(home, "unmeasured_1.sqlite"), "uncalibrated");
  assert.throws(() => sampleCodexArchiveSpace(home), { code: "archive_store_uncalibrated" });
});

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
  await host.request("thread/subscribe", { threadId: worker.threadId });
  await waitTurnDone(host, worker.threadId, worker.turnId);
  const child = daemon.core.thread(worker.threadId)!;
  child.record.spawnedBy = daemon.mesh.addressOf(paused);
  child.saveRecord();
  daemon.mesh.store.thread(paused).children.push(daemon.mesh.addressOf(worker.threadId));
  daemon.core.updateIndex(child);
  const before = await missingFromIndex();
  assert.ok(before.changed?.some((s) => s.id === worker.threadId && s.spawnedBy === daemon.mesh.addressOf(paused)));
  const forecast = (id: string) => host.request<ThreadFamilyForecastResult>("thread/familyForecast", {
    root: daemon.mesh.addressOf(id), action: "archive",
  });
  const planned = await forecast(paused);
  assert.deepEqual(planned.members.map((s) => s.address).sort(), [paused, worker.threadId].map((id) => daemon.mesh.addressOf(id)).sort());
  assert.deepEqual(planned.blockers, []);
  assert.equal((await forecast(capped)).members[0]?.nativeId, "capped-0");
  assert.equal((await forecast(memo)).members[0]?.nativeId, "memo-0");
  assert.deepEqual(await missingFromIndex(), before);
  const incremental = await sync(before.token);
  assert.deepEqual(incremental.changed ?? [], []);
  assert.deepEqual(incremental.removed ?? [], []);
  assert.equal(daemon.core.thread(memo), undefined, "sync did not materialize the memoized record");
});

for (const fault of ["EACCES", "ENOSPC", "EROFS", "ENOENT"]) {
  test(`native ancestry backfill tolerates ${fault} and persists on the next normal update`, async (t) => {
    const home = tmpHome("yf-");
    let daemon = await startDaemon(home);
    let host = await client(daemon);
    let restrictedDirectory: string | undefined;
    const rename = fsio.renameSync;
    t.after(async () => {
      fsio.renameSync = rename;
      if (restrictedDirectory) fs.chmodSync(restrictedDirectory, 0o700);
      await host.close();
      await daemon.stop("test");
      fs.rmSync(home, { recursive: true, force: true });
    });
    const { threadId: parent, turnId } = await startThread(host,
      "/fake subagent Explore | Trace the parser | The parser has three stages.");
    await host.request("thread/subscribe", { threadId: parent });
    await waitTurnDone(host, parent, turnId);
    const { threadId: other, turnId: otherTurn } = await startThread(host, "/fake say Unrelated history.");
    await host.request("thread/subscribe", { threadId: other });
    await waitTurnDone(host, other, otherTurn);
    const listed = () => host.request<ThreadSyncResult>("thread/sync", { token: "" });
    const child = (await listed()).changed?.find((thread) => thread.subagent && thread.title === "Trace the parser");
    assert.ok(child);
    const address = daemon.mesh.addressOf(parent);
    assert.equal(child.spawnedBy, address);
    const childDirectory = daemon.core.thread(child.id)?.dir;
    assert.ok(childDirectory);
    const recordPath = path.join(childDirectory, "thread.json");
    const record = () => JSON.parse(fs.readFileSync(recordPath, "utf8"));

    await host.close();
    await daemon.stop("prepare upgrade fixture");
    const legacy = record();
    delete legacy.nativeParentThreadId;
    fs.writeFileSync(recordPath, JSON.stringify(legacy));
    let blockedByPermissions = false;
    if (fault === "EACCES" && process.platform !== "win32") {
      fs.chmodSync(childDirectory, 0o500);
      restrictedDirectory = childDirectory;
      try {
        fs.accessSync(childDirectory, fs.constants.W_OK);
      } catch (error) {
        assert.equal((error as NodeJS.ErrnoException).code, fault);
        blockedByPermissions = true;
      }
    }
    if (!blockedByPermissions) {
      fsio.renameSync = (from, to) => {
        if (to === recordPath) throw Object.assign(new Error(`${fault}: fixture write failure`), { code: fault });
        rename(from, to);
      };
    }

    daemon = await startDaemon(home, {
      env: { YAAC_FAKE_PROVIDER: "0", YAAC_CODEX_PROVIDER: "0", YAAC_CLAUDE_PROVIDER: "0" },
    });
    host = await client(daemon);
    assert.equal(daemon.core.registry.get(FAKE), undefined);
    const rows = (await listed()).changed ?? [];
    assert.ok(rows.some((thread) => thread.id === other), "unrelated threads are still published");
    assert.equal(rows.find((thread) => thread.id === child.id)?.spawnedBy, address);
    assert.ok((await readAll(host, child.id)).flatMap((page) => page.items)
      .some((item) => item.kind === "agentMessage" && item.text === "The parser has three stages."));
    assert.equal(record().nativeParentThreadId, undefined, "the unwritable directory was not changed");
    assert.match(fs.readFileSync(path.join(home, "logs", "yaacd.log"), "utf8"), new RegExp(`subagent ancestry.*${fault}`));

    fsio.renameSync = rename;
    if (restrictedDirectory) fs.chmodSync(restrictedDirectory, 0o700);
    await host.request("thread/update", { opId: opId(), threadId: child.id, agents: "allow" });
    assert.equal(record().agents, "allow");
    assert.equal(record().nativeParentThreadId, parent, "the normal write persisted the in-memory ancestry");
  });
}

test("target reservation archives and restores the verified native family once", async (t) => {
  const home = tmpHome("yaac-retention-");
  const daemon = await startDaemon(home);
  const host = await TestClient.connect(daemon.socketPath);
  t.after(async () => {
    await host.close();
    await daemon.stop("test");
    fs.rmSync(home, { recursive: true, force: true });
  });
  const ready = await host.request<{ features?: string[] }>("initialize", {
    protocol: { min: 1, max: 1 }, client: { name: "yaac-test", version: "0.0.0" },
    clientFeatures: ["threadFamilyRetention"],
  });
  assert.ok(ready.features?.includes("threadFamilyRetention"));
  const started = await startThread(host, "/fake subagent Explore | Native child | Finished.");
  await host.request("thread/subscribe", { threadId: started.threadId });
  await waitTurnDone(host, started.threadId, started.turnId);
  await host.request("thread/unsubscribe", { threadId: started.threadId });
  const sync = () => host.request<ThreadSyncResult>("thread/sync", { token: "" });
  const child = (await sync()).changed?.find((row) => row.title === "Native child");
  assert.ok(child);
  const family = daemon.mesh.addressOf(started.threadId);
  const childAddress = daemon.mesh.addressOf(child.id);
  const fake = fakeOf(daemon);
  const parentNative = daemon.core.thread(started.threadId)!.record.native;
  const childNative = daemon.core.thread(child.id)!.record.native;
  const archiveEffects: string[] = [];
  const restoreEffects: string[] = [];
  const archive = fake.archive.bind(fake);
  const restore = fake.unarchive.bind(fake);
  fake.archive = async (native) => { archiveEffects.push(native); await archive(native); };
  fake.unarchive = async (native) => { restoreEffects.push(native); await restore(native); };
  for (const action of ["archive", "restore"] as const) {
    const desired = action === "archive";
    assert.deepEqual(await Promise.all([parentNative, childNative].map(async (native) => !!(await fake.lookupThread(native))?.archived)), [!desired, !desired]);
    const branch = await host.request<ThreadFamilyForecastResult>("thread/familyForecast", { root: family, action });
    assert.deepEqual(branch.members.map((m) => m.address).sort(), [family, childAddress].sort());
    assert.deepEqual(branch.members.flatMap((m) => m.blockers), []);
    const common = { cleanupId: `fixture-${action}`, family, action, coordinatorEpoch: 1, planDigest: "c".repeat(64) };
    await host.request("housekeeping/reserve", {
      ...common, opId: opId(), branches: [branch], memberCount: 2, guardHeadroom: true,
    });
    await assert.rejects(host.request("thread/subscribe", { threadId: child.id }), { code: "family_reserved" });
    for (const scope of [childAddress, family]) {
      const command = { ...common, opId: opId(), scope };
      const first = await host.request<ThreadFamilyApplyResult>("thread/familyApply", command);
      assert.deepEqual(first.members, [{ address: scope, wasArchived: !desired, archived: desired, disposition: "done" }]);
      assert.deepEqual(await host.request("thread/familyApply", command), first);
      const status = await host.request<HousekeepingStatusResult>("housekeeping/status", { cleanupId: common.cleanupId, opId: command.opId });
      assert.deepEqual(status, { status: "complete", members: first.members,
        ...(first.storeGrowthBytes ? { storeGrowthBytes: first.storeGrowthBytes } : {}) });
    }
    await host.request("housekeeping/release", { ...common, opId: opId() });
    const final = await sync();
    for (const id of [started.threadId, child.id]) assert.equal(final.changed?.find((r) => r.id === id)?.archived ?? false, desired);
  }
  assert.deepEqual(archiveEffects, [childNative, parentNative]);
  assert.deepEqual(restoreEffects, [childNative, parentNative]);
});

test("a guarded bulk plan stops before a second singleton when the shared store exceeds its reserve", async (t) => {
  const home = tmpHome("yaac-retention-budget-");
  const daemon = await startDaemon(home);
  const host = await TestClient.connect(daemon.socketPath);
  t.after(async () => {
    await host.close();
    await daemon.stop("test");
    fs.rmSync(home, { recursive: true, force: true });
  });
  await host.request("initialize", {
    protocol: { min: 1, max: 1 }, client: { name: "yaac-test", version: "0.0.0" },
    clientFeatures: ["threadFamilyRetention"],
  });
  const roots = [];
  for (const label of ["first", "second"]) {
    const { threadId, turnId } = await startThread(host, `/fake say ${label} singleton`);
    await host.request("thread/subscribe", { threadId });
    await waitTurnDone(host, threadId, turnId);
    await host.request("thread/unsubscribe", { threadId });
    roots.push({ address: daemon.mesh.addressOf(threadId), native: daemon.core.thread(threadId)!.record.native });
  }
  const fake = fakeOf(daemon);
  const calls: string[] = [];
  const archive = fake.archive.bind(fake);
  fake.archive = async (native) => { calls.push(native); await archive(native); };
  const storage = await fake.archiveSpace();
  fake.archiveSpace = async () => storage.map((sample) => ({
    ...sample, allocated: calls.length ? 32 * 1024 * 1024 : 0,
  }));
  const branches = await Promise.all(roots.map((root) => host.request<ThreadFamilyForecastResult>(
    "thread/familyForecast", { root: root.address, action: "archive" },
  )));
  assert.deepEqual(branches.map((branch) => branch.members.length), [1, 1]);
  const common = { cleanupId: "guarded-two-roots", family: roots[0]!.address, action: "archive", coordinatorEpoch: 1, planDigest: "d".repeat(64) };
  await host.request("housekeeping/reserve", { ...common, opId: opId(), branches, memberCount: 2, guardHeadroom: true });
  const first = await host.request<ThreadFamilyApplyResult>("thread/familyApply", { ...common, opId: opId(), scope: roots[0]!.address });
  assert.equal(first.members[0]?.disposition, "done");
  assert.match(first.stopReason ?? "", /used more space/);
  assert.ok((first.storeGrowthBytes ?? 0) >= 32 * 1024 * 1024, "retains the measured excess growth");
  await assert.rejects(host.request("thread/familyApply", { ...common, opId: opId(), scope: roots[1]!.address }),
    { code: "retention_stopped" });
  assert.deepEqual(calls, [roots[0]!.native]);
  assert.equal((await fake.lookupThread(roots[1]!.native))?.archived ?? false, false);
});

test("a running, waiting, or user-blocked member invalidates an idle family review before reserve", async (t) => {
  const home = tmpHome("yaac-retention-blockers-");
  const daemon = await startDaemon(home);
  const host = await TestClient.connect(daemon.socketPath);
  t.after(async () => {
    await host.close();
    await daemon.stop("test");
    fs.rmSync(home, { recursive: true, force: true });
  });
  await host.request("initialize", {
    protocol: { min: 1, max: 1 }, client: { name: "yaac-test", version: "0.0.0" },
    clientFeatures: ["threadFamilyRetention"],
  });
  const started = await startThread(host, "/fake subagent Explore | Worker blockers | Finished.");
  await host.request("thread/subscribe", { threadId: started.threadId });
  await waitTurnDone(host, started.threadId, started.turnId);
  await host.request("thread/unsubscribe", { threadId: started.threadId });
  const page = await host.request<ThreadSyncResult>("thread/sync", { token: "" });
  const child = page.changed?.find((row) => row.subagent && row.title === "Worker blockers");
  assert.ok(child);
  const childRuntime = daemon.core.thread(child.id)!;
  const root = daemon.mesh.addressOf(started.threadId);
  const childAddress = daemon.mesh.addressOf(child.id);
  const forecast = () => host.request<ThreadFamilyForecastResult>("thread/familyForecast", { root, action: "archive" });
  const reviewed = await forecast();
  assert.deepEqual(reviewed.members.find((row) => row.address === childAddress)?.blockers, []);
  const assertBlocked = async (code: string) => {
    const current = (await forecast()).members.find((row) => row.address === childAddress);
    assert.equal(current?.blockers[0]?.code, code);
    assert.equal(current?.blockers[0]?.address, childAddress);
    await assert.rejects(host.request("housekeeping/reserve", {
      opId: opId(), cleanupId: code, family: root, action: "archive", coordinatorEpoch: 1,
      planDigest: "a".repeat(64), branches: [reviewed], memberCount: 2, guardHeadroom: true,
    }), { code });
    assert.equal(daemon.core.retentionFencesThread(child.id), false);
    assert.equal(childRuntime.record.archived ?? false, false);
  };
  childRuntime.activeTurn = "fixture-running";
  await assertBlocked("turn_in_progress");
  childRuntime.activeTurn = null;
  childRuntime.waiting.add("fixture-wait");
  await assertBlocked("worker_waiting");
  childRuntime.waiting.clear();

  // Collect real pending request records from the scripted harness. Present
  // each on the same worker to isolate the request gate from turn activity.
  for (const input of ["/fake ask Continue? | Yes | No", "/fake approve echo fixture"]) {
    const { threadId } = await startThread(host, input);
    const record = await until(() => [...(daemon.core.thread(threadId)?.requests.values() ?? [])]
      .find((request) => request.state === "pending"), "the fixture request to be pending");
    childRuntime.requests.set(record.requestId, record);
    await assertBlocked("awaiting_user");
    childRuntime.requests.delete(record.requestId);
  }
});

test("legacy archive, restore and both deletes refuse work before calling the harness even without negotiated family support", async (t) => {
  const home = tmpHome("yaac-legacy-retention-");
  const daemon = await startDaemon(home);
  // The same initialize as a 1083 hub reaches the legacy methods.
  const host = await client(daemon);
  t.after(async () => {
    await host.close();
    await daemon.stop("test");
    fs.rmSync(home, { recursive: true, force: true });
  });
  const fixture = async (input: string) => {
    const started = await startThread(host, input);
    return { ...started, runtime: daemon.core.thread(started.threadId)! };
  };
  const running = await fixture("/fake ask The running fixture can wait here. | Continue");
  await until(() => running.runtime.pendingRequestCount() === 1, "the running fixture to be created");
  const request = [...running.runtime.requests.values()][0]!;
  running.runtime.requests.clear(); // Isolate the running-turn gate from the pending-request gate.
  assert.ok(running.runtime.activeTurn);
  const waiting = await fixture("/fake say The waiting fixture was idle.");
  await host.request("thread/subscribe", { threadId: waiting.threadId });
  await waitTurnDone(host, waiting.threadId, waiting.turnId);
  await host.request("thread/unsubscribe", { threadId: waiting.threadId });
  waiting.runtime.waiting.add("fixture-waiting-worker");
  const question = await fixture("/fake ask Preserve this question? | Yes | No");
  const approval = await fixture("/fake approve echo preserve-this-approval");
  await until(() => question.runtime.pendingRequestCount() === 1 && approval.runtime.pendingRequestCount() === 1,
    "the question and approval to be journaled");

  const effects: string[] = [];
  const harness = fakeOf(daemon);
  const archive = harness.archive.bind(harness);
  const restore = harness.unarchive.bind(harness);
  const remove = harness.remove.bind(harness);
  harness.archive = async (native) => { effects.push(`archive:${native}`); await archive(native); };
  harness.unarchive = async (native) => { effects.push(`restore:${native}`); await restore(native); };
  harness.remove = async (native) => { effects.push(`delete:${native}`); await remove(native); };
  try {
    for (const [thread, code] of [[running, "turn_in_progress"], [waiting, "worker_waiting"],
      [question, "awaiting_user"], [approval, "awaiting_user"]] as const) {
      const common = { threadId: thread.threadId };
      assert.equal(thread.runtime.record.archived ?? false, false);
      await assert.rejects(host.request("thread/archive", { ...common, opId: opId() }), { code });
      assert.equal(thread.runtime.record.archived ?? false, false);
      // Set up a separately archived session to prove Restore does not change
      // it when work arrived after the archive.
      thread.runtime.record.archived = true;
      await assert.rejects(host.request("thread/unarchive", { ...common, opId: opId() }), { code });
      assert.equal(thread.runtime.record.archived, true);
      thread.runtime.record.archived = false;
      for (const alsoInHarness of [false, true]) {
        await assert.rejects(host.request("thread/delete", { ...common, opId: opId(), alsoInHarness }), { code });
        assert.equal(daemon.core.thread(thread.threadId), thread.runtime);
      }
    }
    assert.equal(question.runtime.pendingRequestCount(), 1);
    assert.equal(approval.runtime.pendingRequestCount(), 1);
    assert.deepEqual(effects, []);
  } finally {
    running.runtime.requests.set(request.requestId, request);
  }
});

test("a lost native acknowledgement reconciles from the target journal without another invocation", async (t) => {
  const home = tmpHome("yaac-retention-journal-");
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  let journal = new RetentionJournal(home, () => {});
  const family = "fixture/root";
  const common = { cleanupId: "lost-ack", family, action: "archive" as const, coordinatorEpoch: 1, planDigest: "a".repeat(64) };
  journal.reserve({
    ...common, opId: "reserve", guardHeadroom: false, memberCount: 1,
    branches: [{ root: family, action: "archive", remoteBranches: [], blockers: [], members: [{
      address: family, title: "Fixture root", instance: "fake", storeKey: "store", nativeId: "native",
      incarnation: "fixture", revision: "revision", archived: false, nativeScope: family, blockers: [],
    }] }],
  }, []);
  let nativeCalls = 0;
  let archived = false;
  const invocation = { ...common, opId: "apply", scope: family };
  await assert.rejects(journal.apply(invocation, async () => async () => {
    assert.equal(archived, false);
    archived = true;
    nativeCalls++;
    throw new Error("fixture lost the native acknowledgement");
  }), /lost the native acknowledgement/);
  journal = new RetentionJournal(home, () => {});
  const status = { cleanupId: common.cleanupId, opId: invocation.opId };
  assert.deepEqual(journal.status(status), { status: "needsReconciliation", members: [] });
  await assert.rejects(journal.apply(invocation, async () => async () => {
    nativeCalls++;
    return { members: [] };
  }), { code: "outcome_unknown" });
  const read = await journal.reconcile(status, async (plan, scope) => {
    assert.equal(plan.branches[0]?.members[0]?.nativeId, "native");
    assert.equal(scope, family);
    return { members: [{ address: family, wasArchived: false, archived, disposition: "done" }] };
  });
  assert.equal(read.status, "complete");
  assert.deepEqual(read.members, [{ address: family, wasArchived: false, archived: true, disposition: "done" }]);
  assert.equal(nativeCalls, 1);
});
