import { test } from "node:test";
import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as path from "node:path";
import type { Daemon } from "../src/session/daemon.js";
import type { InboxListResult, HousekeepingStatusResult, ThreadFamilyApplyResult, ThreadFamilyForecastResult, ThreadOlderResult, ThreadSyncResult } from "../src/protocol/generated/types.js";
import { fsio, sha256Hex } from "../src/util/fsx.js";
import { canonical } from "../src/protocol/json.js";
import { RetentionJournal } from "../src/session/retention.js";
import { archiveReserveFloor, assertArchiveSpace, guestVolumePath, sampleCodexArchiveSpace } from "../src/session/retention-space.js";
import { client, emitLateDeletedQuestion, fakeOf, FAKE, opId, startDaemon, startThread, TestClient, tmpHome, until, waitTurnDone, readAll } from "./helpers.js";

async function waitForNativeWorkerToSettle(daemon: Daemon, threadId: string): Promise<void> {
  await until(() => {
    const runtime = daemon.core.thread(threadId);
    return runtime?.record.subagent?.status === "completed" && !runtime.activeTurn && !runtime.expectTurn;
  }, "native worker completion and its final metadata");
}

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
  assert.throws(() => assertArchiveSpace(sample, 1024), {
    message: "There is too little free space for the archive reserve in WSL at /.",
  });
  assert.doesNotThrow(() => assertArchiveSpace({ ...sample, available: 5 * gib }, 1024));
});

test("Codex archive and restore measure existing large stores without rejecting their allocation", (t) => {
  const home = tmpHome("hird-retention-calibration-");
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const group = ["goals_1.sqlite", "logs_2.sqlite", "memories_1.sqlite", "queue_1.sqlite", "state_5.sqlite", "thread_history_1.sqlite"];
  for (const file of group) fs.writeFileSync(path.join(home, file), "fixture");
  const measured = sampleCodexArchiveSpace(home);
  assert.equal(measured.perMember, 1024 ** 2);
  assert.equal(measured.checkpointBudget, 9 * 1024 ** 2);
  const wal = path.join(home, "state_5.sqlite-wal");
  fs.closeSync(fs.openSync(wal, "w"));
  fs.truncateSync(wal, 32 * 1024 ** 2);
  fs.truncateSync(path.join(home, "thread_history_1.sqlite"), 327 * 1024 ** 2);
  const large = sampleCodexArchiveSpace(home);
  assert.ok(large.allocated >= 359 * 1024 ** 2, "existing database and WAL count toward the baseline");
  assert.equal(large.perMember, measured.perMember);
  assert.equal(large.checkpointBudget, measured.checkpointBudget);
  const budget = large.perMember * 9 + large.checkpointBudget!;
  const reserve = archiveReserveFloor(large.capacity, large.guestOnly);
  assert.doesNotThrow(() => assertArchiveSpace({ ...large, available: reserve + budget }, budget));
  assert.throws(() => assertArchiveSpace({ ...large, available: reserve + budget - 1 }, budget), { code: "retention_headroom" });
  assert.throws(() => sampleCodexArchiveSpace(home, true), { code: "archive_store_uncalibrated" }, "Delete keeps its separate eligibility envelope");
  fs.unlinkSync(wal);
  fs.unlinkSync(path.join(home, "goals_1.sqlite"));
  assert.throws(() => sampleCodexArchiveSpace(home), { code: "archive_store_uncalibrated" }, "missing expected database still blocks");
  fs.writeFileSync(path.join(home, "goals_1.sqlite"), "fixture");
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
  await host.request("thread/subscribe", { threadId: parent, epoch: 1, afterSeq: 0 });
  await waitTurnDone(host, parent, turnId);
  const readIndex = () => host.request<ThreadSyncResult>("thread/sync", { token: "" });
  const child = await until(async () => (await readIndex()).changed?.find((s) => s.subagent && s.title === "Trace the parser"), "the native child to be published");
  assert.ok(child);
  const address = daemon.mesh.addressOf(parent);
  assert.equal(child.spawnedBy, address);
  assert.ok((await readIndex()).changed?.some((summary) => summary.id === parent));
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
  await host.request("thread/subscribe", { threadId: worker.threadId, epoch: 1, afterSeq: 0 });
  await waitTurnDone(host, worker.threadId, worker.turnId);
  const child = daemon.core.thread(worker.threadId)!;
  child.record.spawnedBy = daemon.mesh.addressOf(paused);
  await child.saveRecord();
  await daemon.mesh.store.edit(draft => { draft.editThread(paused).children.push(daemon.mesh.addressOf(worker.threadId)); });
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
    const rename = fsio.rename;
    t.after(async () => {
      fsio.rename = rename;
      if (restrictedDirectory) fs.chmodSync(restrictedDirectory, 0o700);
      await host.close();
      await daemon.stop("test");
      fs.rmSync(home, { recursive: true, force: true });
    });
    const { threadId: parent, turnId } = await startThread(host,
      "/fake subagent Explore | Trace the parser | The parser has three stages.");
    await host.request("thread/subscribe", { threadId: parent, epoch: 1, afterSeq: 0 });
    await waitTurnDone(host, parent, turnId);
    const { threadId: other, turnId: otherTurn } = await startThread(host, "/fake say Unrelated history.");
    await host.request("thread/subscribe", { threadId: other, epoch: 1, afterSeq: 0 });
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
      fsio.rename = async (from, to) => {
        if (to === recordPath) throw Object.assign(new Error(`${fault}: fixture write failure`), { code: fault });
        await rename(from, to);
      };
    }

    daemon = await startDaemon(home, {
      env: { HIRD_FAKE_PROVIDER: "0", HIRD_CODEX_PROVIDER: "0", HIRD_CLAUDE_PROVIDER: "0" },
    });
    host = await client(daemon);
    assert.equal(daemon.core.registry.get(FAKE), undefined);
    const rows = (await listed()).changed ?? [];
    assert.ok(rows.some((thread) => thread.id === other), "unrelated threads are still published");
    assert.equal(rows.find((thread) => thread.id === child.id)?.spawnedBy, address);
    assert.ok((await readAll(host, child.id)).flatMap((page) => page.items)
      .some((item) => item.kind === "agentMessage" && item.text === "The parser has three stages."));
    assert.equal(record().nativeParentThreadId, undefined, "the unwritable directory was not changed");
    assert.match(fs.readFileSync(path.join(home, "logs", "hirdd.log"), "utf8"), new RegExp(`subagent ancestry.*${fault}`));

    fsio.rename = rename;
    if (restrictedDirectory) fs.chmodSync(restrictedDirectory, 0o700);
    await host.request("thread/update", { opId: opId(), threadId: child.id, agents: "allow" });
    assert.equal(record().agents, "allow");
    assert.equal(record().nativeParentThreadId, parent, "the normal write persisted the in-memory ancestry");
  });
}

test("target reservation archives and restores the verified native family once", async (t) => {
  const home = tmpHome("hird-retention-");
  const daemon = await startDaemon(home);
  const host = await TestClient.connect(daemon.socketPath);
  t.after(async () => {
    await host.close();
    await daemon.stop("test");
    fs.rmSync(home, { recursive: true, force: true });
  });
  const ready = await host.request<{ features?: string[] }>("initialize", {
    protocol: { min: 1, max: 1 }, client: { name: "hird-test", version: "0.0.0" },
    clientFeatures: ["threadFamilyRetention", "threadFamilyDelete"],
  });
  assert.ok(ready.features?.includes("threadFamilyRetention"));
  const started = await startThread(host, "/fake subagent Explore | Native child | Finished.");
  await host.request("thread/subscribe", { threadId: started.threadId, epoch: 1, afterSeq: 0 });
  await waitTurnDone(host, started.threadId, started.turnId);
  await until(() => !daemon.core.thread(started.threadId)?.activeTurn, "durable turn completion bookkeeping");
  await host.request("thread/unsubscribe", { threadId: started.threadId });
  const sync = () => host.request<ThreadSyncResult>("thread/sync", { token: "" });
  const child = await until(async () => (await sync()).changed?.find((row) => row.title === "Native child"),
      "the native worker to be published");
  await waitForNativeWorkerToSettle(daemon, child.id);
  const family = daemon.mesh.addressOf(started.threadId);
  const childAddress = daemon.mesh.addressOf(child.id);
  const fake = fakeOf(daemon);
  const parentNative = daemon.core.thread(started.threadId)!.record.native;
  const childNative = daemon.core.thread(child.id)!.record.native;
  // An unread completion report is a durable, passive notice, exactly as in a completed mesh family.
  const reportId = "m_turn_report_family_fixture";
  const reminderId = "m_report_reminder_family_fixture";
  const report = {
    id: reportId, kind: "notice" as const, from: childAddress, to: family, root: family,
    seq: 1, sentAt: new Date().toISOString(), text: "Native child finished its turn (completed).",
  };
  await daemon.mesh.store.edit(draft => {
    draft.put({ message: report, inbox: true, outbox: false, inState: "pending", recipient: started.threadId, storedAt: Date.now() });
    draft.put({ message: { ...report, id: reminderId, seq: 2 }, inbox: true, outbox: false,
      inState: "pending", recipient: started.threadId, storedAt: Date.now() });
  });
  const blocked = await host.request<ThreadFamilyForecastResult>("thread/familyForecast", { root: family, action: "archive" });
  assert.ok(blocked.members.flatMap(m => m.blockers).some(b => b.code === "queued_work"), "a waking report reminder remains work");
  await daemon.mesh.store.edit(draft => draft.update(reminderId, { inState: "consumed" }));
  const deletion = await host.request<ThreadFamilyForecastResult>("thread/familyForecast", { root: family, action: "delete" });
  assert.ok(deletion.members.flatMap(m => m.blockers).some(b => b.code === "queued_work"), "Delete still protects the unread report");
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
  assert.equal(daemon.mesh.store.get(reportId)?.inState, "pending", "archive and restore do not consume or discard the report");
  assert.equal(daemon.mesh.store.get(reportId)?.message.text, report.text);
  assert.deepEqual(restoreEffects, [childNative, parentNative]);
});

for (const outcome of ["complete", "late question", "late question at record drain", "interrupted local commit"] as const) {
  test(`native family Delete verifies leaves first and preserves HIRD records until commit: ${outcome}`, async (t) => {
    const home = tmpHome("hird-family-delete-");
    let daemon = await startDaemon(home);
    const attach = async () => {
      const host = await TestClient.connect(daemon.socketPath);
      const ready = await host.request<{ features: string[] }>("initialize", {
        protocol: { min: 1, max: 1 }, client: { name: "hird-test", version: "0.0.0" },
        clientFeatures: ["threadFamilyRetention", "threadFamilyDelete"],
      });
      assert.ok(ready.features.includes("threadFamilyDelete"));
      return host;
    };
    let host = await attach();
    t.after(async () => {
      await host.close();
      await daemon.stop("test");
      fs.rmSync(home, { recursive: true, force: true });
    });
    const started = await startThread(host, "/fake subagent Explore | Verified worker | Finished.");
    await host.request("thread/subscribe", { threadId: started.threadId, epoch: 1, afterSeq: 0 });
    await waitTurnDone(host, started.threadId, started.turnId);
    await until(() => !daemon.core.thread(started.threadId)?.activeTurn, "durable turn completion bookkeeping");
    await host.request("thread/unsubscribe", { threadId: started.threadId });
    const sync = () => host.request<ThreadSyncResult>("thread/sync", { token: "" });
    const child = await until(async () => (await sync()).changed?.find((row) => row.title === "Verified worker"),
      "the native worker to be published");
    await waitForNativeWorkerToSettle(daemon, child.id);
    const family = daemon.mesh.addressOf(started.threadId);
    const worker = daemon.mesh.addressOf(child.id);
    const fake = fakeOf(daemon);
    const parent = daemon.core.thread(started.threadId)!;
    const leaf = daemon.core.thread(child.id)!;
    const calls: string[] = [];
    const remove = fake.remove.bind(fake);
    fake.remove = async (native) => {
      calls.push(native);
      if (outcome === "late question" && native === leaf.record.native) {
        const text = "/fake ask Keep the late question? | Yes | No";
        await fake.startTurn(native, { parts: [{ type: "text", text }], text, files: [], images: [], origin: "user" }, {});
        await until(() => leaf.pendingRequestCount() === 1);
      }
      await remove(native);
      // A lost mutation reply does not stop independent read-back.
      throw new Error("fixture: native Delete acknowledgement lost");
    };
    const branch = await host.request<ThreadFamilyForecastResult>("thread/familyForecast", { root: family, action: "delete" });
    assert.deepEqual(branch.members.map((m) => m.address).sort(), [family, worker].sort());
    assert.deepEqual(branch.members.flatMap((m) => m.blockers), []);
    const common = { cleanupId: "remove-fixture", family, action: "delete", coordinatorEpoch: 1, planDigest: "b".repeat(64) };
    assert.ok(await fake.lookupThread(parent.record.native));
    const staleLeaf = (await fake.lookupThread(leaf.record.native))!;
    assert.ok(staleLeaf);
    await host.request("housekeeping/reserve", { ...common, opId: opId(),
      branches: [branch], memberCount: 2, guardHeadroom: true, deleteAddresses: [family, worker] });
    const delivered = { id: "delete-refusal", from: "other-target/sender", to: worker,
      sentAt: "2026-12-03T00:00:00Z", kind: "message", seq: 1, text: "New work after the cut" };
    const send = (message = delivered) => host.request<{ receipt: { status: string; reason: string } }>("mesh/deliver", { message });
    const refused = await send();
    assert.equal(refused.receipt.status, "failed");
    assert.equal(refused.receipt.reason, "recipient_deleting");
    await assert.rejects(host.request("thread/familyApply", { ...common, opId: opId(), scope: family }), { code: "family_changed" });
    assert.deepEqual(calls, []);
    const leafCall = { ...common, opId: opId(), scope: worker };
    const first = await host.request<ThreadFamilyApplyResult>("thread/familyApply", leafCall);
    assert.equal(first.members[0]?.disposition, "deleted");
    assert.equal(await fake.lookupThread(leaf.record.native), null);
    assert.ok(fs.existsSync(leaf.dir));
    assert.deepEqual(await host.request("thread/familyApply", leafCall), first);
    assert.deepEqual(calls, [leaf.record.native]);
    if (outcome === "late question") {
      assert.match(first.stopReason ?? "", /request waiting|Work arrived/i);
      await assert.rejects(host.request("thread/familyApply", { ...common, opId: opId(), scope: family }), { code: "retention_stopped" });
      await assert.rejects(host.request("thread/familyCommitDelete", { ...common, opId: opId() }), { code: "retention_stopped" });
      await assert.rejects(host.request("housekeeping/release", { ...common, opId: opId() }), { code: "outcome_unknown" });
      assert.deepEqual(calls, [leaf.record.native]);
      assert.ok(await fake.lookupThread(parent.record.native));
      assert.ok(fs.existsSync(parent.dir));
      const observer = await client(daemon, "c_delete_history");
      t.after(() => observer.close());
      const subscribed = await observer.request("thread/subscribe", { threadId: child.id });
      assert.equal(subscribed.control, "external");
      assert.match(subscribed.takeOverBlocked, /history is read-only/);
      const items = (await readAll(observer, child.id)).flatMap((page) => page.items);
      assert.ok(items.some((item) => item.kind === "request" && item.requestKind === "question"
        && item.questions[0]?.text === "Keep the late question?"));
      await assert.rejects(observer.request("thread/delete", { threadId: child.id, opId: opId(), alsoInHarness: false }),
        { code: "family_reserved" });
      return;
    }

    await host.request("housekeeping/renew", { ...common, opId: opId() });
    const parentCall = { ...common, opId: opId(), scope: family };
    const last = await host.request<ThreadFamilyApplyResult>("thread/familyApply", parentCall);
    assert.equal(last.members[0]?.disposition, "deleted");
    assert.equal(await fake.lookupThread(parent.record.native), null);
    assert.deepEqual(calls, [leaf.record.native, parent.record.native]);
    assert.ok(fs.existsSync(leaf.dir) && fs.existsSync(parent.dir));
    const commit = { ...common, opId: opId() };
    if (outcome === "late question at record drain") {
      const open = fs.promises.open;
      let recordParked!: () => void;
      const parked = new Promise<void>(resolve => { recordParked = resolve; });
      let resumeRecord!: () => void;
      const released = new Promise<void>(resolve => { resumeRecord = resolve; });
      let enteredDrain!: () => void;
      const draining = new Promise<void>(resolve => { enteredDrain = resolve; });
      const drainRecord = leaf.drainRecord.bind(leaf);
      leaf.drainRecord = (cutoff) => {
        enteredDrain();
        return drainRecord(cutoff);
      };
      fs.promises.open = (async (...args: Parameters<typeof open>) => {
        const handle = await open(...args);
        if (String(args[0]).startsWith(path.join(leaf.dir, "thread.json.tmp-"))) {
          const sync = handle.sync.bind(handle);
          handle.sync = async () => { recordParked(); await released; return sync(); };
        }
        return handle;
      }) as typeof open;
      let commitSettled: Promise<void> | undefined;
      let recordWrite: Promise<void> | undefined;
      try {
        leaf.record.preview = "Parked metadata update";
        recordWrite = leaf.saveRecord();
        await parked;
        commitSettled = assert.rejects(host.request("thread/familyCommitDelete", commit), { code: "awaiting_user" });
        void commitSettled.catch(() => {});
        await draining;
        assert.equal(leaf.deleted, false);
        const requestId = "late-question-at-delete-cut";
        const confirmed = new Promise<void>((resolve, reject) => {
          fake.events.emit({ type: "requestRaised", thread: leaf.record.native, turnId: "late-native-turn", requestId,
            request: { requestKind: "question", questions: [{ id: "q1", text: "Keep this question?", options: [] }] }, blocking: true,
            persisted: (error) => error ? reject(error) : resolve() });
        });
        await confirmed;
        assert.match(fs.readFileSync(path.join(leaf.dir, "requests.json"), "utf8"), new RegExp(requestId));
        assert.ok(leaf.journal!.entries().some(({ event }) => event.type === "itemStarted" && event.item.kind === "request"
          && event.item.requestId === requestId));
        resumeRecord();
        await commitSettled;
        assert.ok(fs.existsSync(leaf.dir) && fs.existsSync(parent.dir));
        assert.deepEqual(calls, [leaf.record.native, parent.record.native]);
        await host.close();
        await daemon.stop("reopen a pending question from interrupted Delete");
        daemon = await startDaemon(home);
        host = await attach();
        assert.equal(daemon.core.thread(child.id)?.requests.get(requestId)?.state, "pending");
        assert.ok((await readAll(host, child.id)).flatMap(page => page.items).some(item => item.kind === "request" && item.requestId === requestId));
      } finally {
        resumeRecord();
        fs.promises.open = open;
        await Promise.allSettled([recordWrite, commitSettled]);
      }
      return;
    }
    if (outcome === "interrupted local commit") {
      const target = daemon.core as unknown as { forget(thread: typeof parent, verify?: () => void): Promise<void> };
      const forget = target.forget.bind(target);
      target.forget = (thread, verify) => {
        if (thread === parent) throw new Error("fixture: crash cut at the second local history removal");
        return forget(thread, verify);
      };
      await assert.rejects(host.request("thread/familyCommitDelete", commit), { code: "internal_error" });
      assert.equal(fs.existsSync(leaf.dir), false);
      assert.ok(fs.existsSync(parent.dir));
      await host.close();
      await daemon.stop("the local commit has one removal left");
      daemon = await startDaemon(home);
      host = await attach();
      const replayed: string[] = [];
      fakeOf(daemon).remove = async (native) => { replayed.push(native); throw new Error("unexpected native replay"); };
      assert.ok(fs.existsSync(parent.dir));
      const progress = (opId: string) => host.request<HousekeepingStatusResult>("housekeeping/status", { cleanupId: common.cleanupId, opId });
      assert.equal((await progress(commit.opId)).status, "needsReconciliation");
      for (const command of [leafCall, parentCall]) {
        const result = await progress(command.opId);
        assert.equal(result.status, "complete");
        assert.equal(result.members[0]?.disposition, "deleted");
      }
      await host.request("thread/familyCommitDelete", commit);
      assert.equal((await progress(commit.opId)).status, "complete");
      assert.equal(fs.existsSync(parent.dir), false);
      assert.deepEqual(calls, [leaf.record.native, parent.record.native]);
      assert.equal(replayed.length, 0);
      return;
    }
    await Promise.all([host.request("thread/familyCommitDelete", commit), host.request("thread/familyCommitDelete", commit)]);
    await host.request("thread/familyCommitDelete", commit);
    await host.request("housekeeping/release", { ...common, opId: opId() });
    assert.deepEqual(calls, [leaf.record.native, parent.record.native]);
    assert.equal(fs.existsSync(leaf.dir) || fs.existsSync(parent.dir), false);
    assert.deepEqual(await send(), refused);
    assert.equal((await send({ ...delivered, id: "delete-tombstone" })).receipt.reason, "threadDeleted");
    assert.ok(!(await sync()).changed?.some((row) => row.id === child.id || row.id === started.threadId));
    const source = await startThread(host, "/fake say Sender ready.", { agents: "allow" });
    await host.request("thread/subscribe", { threadId: source.threadId, epoch: 1, afterSeq: 0 });
    await waitTurnDone(host, source.threadId, source.turnId);
    const sender = daemon.core.thread(source.threadId)!;
    const attachment = fake.meshAttachment(sender.record.native)!;
    const reply = await attachment.call({
      tool: "send_message", args: { to: worker, text: "A late note to the removed worker.", delivery: "now" },
      meta: { threadId: sender.record.native },
    });
    assert.equal(reply.isError, false, reply.text);
    assert.match(reply.text, /that thread was deleted/);
    const messageId = /Message id: (\S+)/.exec(reply.text)?.[1];
    assert.ok(messageId);
    const stored = daemon.mesh.store.get(messageId);
    assert.equal(stored?.message.from, daemon.mesh.addressOf(sender.id));
    assert.equal(stored?.message.to, worker);
    assert.equal(stored?.receipt?.reason, "threadDeleted");
    assert.equal(stored?.inbox, false);
    assert.ok((await readAll(host, sender.id)).flatMap((page) => page.items)
      .some((item) => item.kind === "meshSent" && item.message.id === messageId && item.receipt.reason === "threadDeleted"));
    const native = leaf.record.native;
    const checkStaleDiscovery = async () => {
      const provider = fakeOf(daemon);
      const lookup = provider.lookupThread.bind(provider);
      const scan = provider.scanThreads.bind(provider);
      provider.lookupThread = async id => id === native ? staleLeaf : lookup(id);
      provider.scanThreads = async params => {
        const page = await scan(params);
        return { ...page, threads: [...page.threads, staleLeaf] };
      };
      assert.deepEqual((await host.request<ThreadOlderResult>("thread/older", { query: native })).threads, []);
      assert.deepEqual((await host.request<ThreadFamilyForecastResult>("thread/familyForecast", { root: worker, action: "delete" })).members, []);
      assert.deepEqual((await host.request<{ threads: unknown[] }>("thread/lookup", { id: native })).threads, []);
      await daemon.core.scanAll();
      provider.events.emit({ type: "threadChanged", info: staleLeaf });
      assert.ok(!(await sync()).changed?.some(row => row.nativeId === native));
    };
    await checkStaleDiscovery();
    await emitLateDeletedQuestion(daemon, native, "family-late-question");
    const inbox = () => host.request<InboxListResult>("inbox/list", {});
    const [late] = (await inbox()).requests;
    assert.equal(late?.requestKind, "dialog");
    assert.equal(late.title, "From a deleted worker");
    assert.match(JSON.stringify(late.layout), /Where should I continue/);
    assert.equal(daemon.core.threadByNative(FAKE, native), undefined);
    assert.ok(!(await sync()).changed?.some(row => row.nativeId === native));
    await assert.rejects(host.request("thread/read", { threadId: child.id }), { code: "thread_not_found" });
    await host.close();
    await daemon.stop("test offline Delete visibility");
    daemon = await startDaemon(home, { env: { HIRD_FAKE_PROVIDER: "0", HIRD_CODEX_PROVIDER: "0", HIRD_CLAUDE_PROVIDER: "0" } });
    host = await attach();
    assert.ok(!(await sync()).changed?.some(row => row.nativeId === native));
    assert.equal((await inbox()).requests[0]?.requestId, late.requestId);
    await assert.rejects(host.request("inbox/respond", { opId: opId(), requestId: late.requestId,
      response: { requestKind: "dialog", action: "answer", values: { q0: "The report" } } }), { code: "provider_unavailable" });
    assert.equal((await inbox()).requests[0]?.state, "pending");
    await host.request("inbox/respond", { opId: opId(), requestId: late.requestId, response: { requestKind: "dialog", cancelled: true } });
    assert.deepEqual((await inbox()).requests, []);
    assert.equal(fs.existsSync(leaf.dir), false);
    await host.close();
    await daemon.stop("restore native discovery");
    daemon = await startDaemon(home);
    host = await attach();
    await checkStaleDiscovery();
  });
}

test("legacy native Delete preserves history when the harness acknowledges without removing the session", async (t) => {
  const home = tmpHome("hird-legacy-retained-");
  const daemon = await startDaemon(home);
  const host = await client(daemon);
  t.after(async () => {
    await host.close();
    await daemon.stop("test");
    fs.rmSync(home, { recursive: true, force: true });
  });
  const { threadId, turnId } = await startThread(host, "/fake say Keep this original history.");
  await host.request("thread/subscribe", { threadId, epoch: 1, afterSeq: 0 });
  await waitTurnDone(host, threadId, turnId);
  await host.request("thread/unsubscribe", { threadId });
  const runtime = daemon.core.thread(threadId)!;
  const fake = fakeOf(daemon);
  const sender = await startThread(host, "/fake say A local sender is ready.", { agents: "allow" });
  await host.request("thread/subscribe", { threadId: sender.threadId, epoch: 1, afterSeq: 0 });
  await waitTurnDone(host, sender.threadId, sender.turnId);
  await host.request("thread/unsubscribe", { threadId: sender.threadId });
  const sourceNative = daemon.core.thread(sender.threadId)!.record.native;
  const attachment = fake.meshAttachment(sourceNative)!;
  const nativeCalls: string[] = [];
  const observations: string[] = [];
  let refusal = "";
  const observe = fake.observeDelete.bind(fake);
  fake.remove = async (native) => {
    nativeCalls.push(native);
    const reply = await attachment.call({ tool: "send_message",
      args: { to: daemon.mesh.addressOf(threadId), text: "Work during standalone Delete." }, meta: { threadId: sourceNative } });
    refusal = reply.text;
  };
  fake.observeDelete = async (member) => { observations.push(member.info.native); return observe(member); };
  const request = { threadId, opId: opId(), alsoInHarness: true };
  await assert.rejects(host.request("thread/delete", request), { code: "retention_stopped", message: /still present/ });
  await assert.rejects(host.request("thread/delete", request), { code: "retention_stopped" });
  assert.deepEqual(nativeCalls, [runtime.record.native]);
  assert.deepEqual(observations, [runtime.record.native]);
  assert.match(refusal, /recipient is reserved for Delete/);
  assert.match(refusal, /Message id:/);
  assert.ok(await fake.lookupThread(runtime.record.native));
  assert.ok((await readAll(host, threadId)).flatMap((page) => page.items)
    .some((item) => item.kind === "agentMessage" && item.text === "Keep this original history."));
  await host.request("thread/delete", { threadId, opId: opId(), alsoInHarness: false });
  assert.ok(await fake.lookupThread(runtime.record.native));
  assert.equal(fs.existsSync(runtime.dir), false);
  assert.deepEqual(nativeCalls, [runtime.record.native]);
});

test("a detached source's pending outbox prevents an unreviewed native singleton Delete", async (t) => {
  const targets = ["source", "destination"].map((id) => ({ id, name: id, reachable: true }));
  const fixture = async (id: string) => {
    const home = tmpHome("hird-legacy-source-");
    const daemon = await startDaemon(home);
    const host = await client(daemon);
    t.after(async () => {
      await host.close();
      await daemon.stop("test");
      fs.rmSync(home, { recursive: true, force: true });
    });
    await host.request("mesh/roster", { selfId: id, selfName: id, targets });
    const { threadId, turnId } = await startThread(host, "/fake say Awaiting work.", { agents: "allow" });
    await host.request("thread/subscribe", { threadId, epoch: 1, afterSeq: 0 });
    await waitTurnDone(host, threadId, turnId);
    await host.request("thread/unsubscribe", { threadId });
    return { daemon, host, rt: daemon.core.thread(threadId)!, fake: fakeOf(daemon) };
  };
  const dest = await fixture("destination");
  const source = await fixture("source");
  const address = dest.daemon.mesh.addressOf(dest.rt.id);
  await source.host.close();
  const attachment = source.fake.meshAttachment(source.rt.record.native)!;
  const response = await attachment.call({ tool: "send_message", args: { to: address, text: "An accepted remote task." },
    meta: { threadId: source.rt.record.native } });
  assert.match(response.text, /Queued for/);
  const sent = source.daemon.mesh.store.all().find((record) => record.message.to === address);
  assert.ok(sent);
  assert.equal(sent.outState, "relayPending");
  assert.ok(await dest.fake.lookupThread(dest.rt.record.native));
  const calls: string[] = [];
  const remove = dest.fake.remove.bind(dest.fake);
  dest.fake.remove = async (native) => { calls.push(native); await remove(native); };
  // The destination's last roster still says the source was reachable.
  await assert.rejects(dest.host.request("thread/delete", { opId: opId(), threadId: dest.rt.id, alsoInHarness: true }),
    { code: "admission_unavailable", message: /verify every mesh outbox/ });
  assert.equal(source.daemon.mesh.store.get(sent.message.id)?.outState, "relayPending");
  assert.ok(await dest.fake.lookupThread(dest.rt.record.native));
  assert.ok(fs.existsSync(dest.rt.dir));
  assert.equal(calls.length, 0);
});

test("a family history reader protects a surviving thread from the next Delete", async (t) => {
  const home = tmpHome("hird-delete-reader-");
  const daemon = await startDaemon(home);
  const host = await TestClient.connect(daemon.socketPath);
  t.after(async () => {
    await host.close();
    await daemon.stop("test");
    fs.rmSync(home, { recursive: true, force: true });
  });
  await host.request("initialize", { protocol: { min: 1, max: 1 }, client: { name: "hird-test", version: "0.0.0" },
    clientFeatures: ["threadFamilyRetention", "threadFamilyDelete"] });
  const { threadId, turnId } = await startThread(host, "/fake say The thread survives.");
  await host.request("thread/subscribe", { threadId, epoch: 1, afterSeq: 0 });
  await waitTurnDone(host, threadId, turnId);
  await host.request("thread/unsubscribe", { threadId });
  const runtime = daemon.core.thread(threadId)!;
  const family = daemon.mesh.addressOf(threadId);
  const forecast = () => host.request<ThreadFamilyForecastResult>("thread/familyForecast", { root: family, action: "delete" });
  const first = { cleanupId: "reader-first", family, action: "delete", coordinatorEpoch: 1, planDigest: "b".repeat(64) };
  const reserve = async (command: typeof first) => host.request("housekeeping/reserve", { ...command, opId: opId(),
    branches: [await forecast()], memberCount: 1, guardHeadroom: false, deleteAddresses: [family] });
  await reserve(first);
  const reader = await client(daemon, "family-history-reader");
  t.after(() => reader.close());
  assert.equal((await reader.request("thread/subscribe", { threadId })).control, "external");
  const fake = fakeOf(daemon);
  const calls: string[] = [];
  const remove = fake.remove.bind(fake);
  fake.remove = async (native) => { calls.push(native); };
  const original = await host.request<ThreadFamilyApplyResult>("thread/familyApply", { ...first, opId: opId(), scope: family });
  assert.equal(original.members[0]?.disposition, "failed");
  await host.request("housekeeping/release", { ...first, opId: opId() });
  assert.ok(await fake.lookupThread(runtime.record.native));
  const second = { ...first, cleanupId: "reader-second" };
  await assert.rejects(reserve(second), { code: "thread_in_use" });
  assert.deepEqual(calls, [runtime.record.native]);
  assert.ok(fs.existsSync(runtime.dir));

  await reader.request("thread/unsubscribe", { threadId });
  fake.remove = async (native) => { calls.push(native); await remove(native); };
  await reserve(second);
  const retried = await host.request<ThreadFamilyApplyResult>("thread/familyApply", { ...second, opId: opId(), scope: family });
  assert.equal(retried.members[0]?.disposition, "deleted");
  assert.equal(await fake.lookupThread(runtime.record.native), null);
  assert.deepEqual(calls, [runtime.record.native, runtime.record.native]);
  await host.request("thread/familyCommitDelete", { ...second, opId: opId() });
});

for (const scenario of ["restored store", "cleared residual", "measured overrun"] as const) {
  test(`Delete rechecks a ${scenario} without repeating the original native call`, async (t) => {
    const home = tmpHome("hird-delete-observation-");
    let daemon = await startDaemon(home);
    const attach = async () => {
      const host = await TestClient.connect(daemon.socketPath);
      await host.request("initialize", { protocol: { min: 1, max: 1 }, client: { name: "hird-test", version: "0.0.0" },
        clientFeatures: ["threadFamilyRetention", "threadFamilyDelete"] });
      return host;
    };
    let host = await attach();
    t.after(async () => {
      await host.close();
      await daemon.stop("test");
      fs.rmSync(home, { recursive: true, force: true });
    });
    const { threadId, turnId } = await startThread(host, "/fake say Retained journal.");
    await host.request("thread/subscribe", { threadId, epoch: 1, afterSeq: 0 });
    await waitTurnDone(host, threadId, turnId);
    await host.request("thread/unsubscribe", { threadId });
    const runtime = daemon.core.thread(threadId)!;
    const fake = fakeOf(daemon);
    const source = path.join(fake.options.storeDir, "store.json");
    const originalStore = fs.readFileSync(source);
    const residual = path.join(fake.options.storeDir, "residual");
    const calls: string[] = [];
    const remove = fake.remove.bind(fake);
    fake.remove = async (native) => { calls.push(native); await remove(native); };
    const observe = fake.observeDelete.bind(fake);
    if (scenario === "cleared residual") {
      fs.writeFileSync(residual, "reviewed companion");
      fake.observeDelete = async (member) => {
        const native = await observe(member);
        return native.disposition === "removed" && fs.existsSync(residual)
          ? { disposition: "partial", detail: "The reviewed companion remains." } : native;
      };
    }
    let overrideBytes: number | undefined;
    if (scenario === "measured overrun") {
      const measure = fake.deleteSpace.bind(fake);
      fake.deleteSpace = async () => (await measure()).map((sample) => ({
        ...sample, allocated: overrideBytes ?? (calls.length ? 32 * 1024 * 1024 : 0),
      }));
    }
    const family = daemon.mesh.addressOf(threadId);
    const forecast = await host.request<ThreadFamilyForecastResult>("thread/familyForecast", { root: family, action: "delete" });
    const common = { cleanupId: "recheck-delete", family, action: "delete", coordinatorEpoch: 1, planDigest: "c".repeat(64) };
    await host.request("housekeeping/reserve", { ...common, opId: opId(), branches: [forecast],
      memberCount: 1, guardHeadroom: scenario === "measured overrun", deleteAddresses: [family] });
    const command = { ...common, opId: opId(), scope: family };
    const commit = { ...common, opId: opId() };
    const original = await host.request<ThreadFamilyApplyResult>("thread/familyApply", command);
    assert.equal(original.members[0]?.disposition, scenario === "cleared residual" ? "partial" : "deleted");
    assert.equal(await fake.lookupThread(runtime.record.native), null);
    assert.deepEqual(calls, [runtime.record.native]);
    if (scenario === "restored store") {
      const removedStore = fs.readFileSync(source);
      await host.close();
      await daemon.stop("crash image before the durable local commit publishes");
      const journal = path.join(home, "housekeeping", "ops", "thread-family.jsonl");
      fs.appendFileSync(journal, JSON.stringify({ kind: "deleteCommit", cleanupId: common.cleanupId,
        opId: commit.opId, inputDigest: sha256Hex(canonical(["deleteCommit", commit])) }) + "\n");
      fs.writeFileSync(source, originalStore);
      daemon = await startDaemon(home);
      host = await attach();
      const current = fakeOf(daemon);
      current.remove = async (native) => { calls.push(native); throw new Error("unexpected native replay"); };
      assert.ok(await current.lookupThread(runtime.record.native));
      assert.ok(fs.existsSync(runtime.dir), "startup does not publish a stale Delete intent");
      const commitReads: string[] = [];
      const readCurrent = current.observeDelete.bind(current);
      current.observeDelete = async (member) => { commitReads.push(member.info.native); return readCurrent(member); };
      await assert.rejects(host.request("thread/familyCommitDelete", commit), { code: "outcome_unknown" });
      assert.deepEqual(commitReads, [runtime.record.native], "local commit verifies fresh native evidence even before any status request");
      assert.ok(fs.existsSync(runtime.dir));
      const aggregate = await host.request<HousekeepingStatusResult>("housekeeping/status", { cleanupId: common.cleanupId });
      assert.equal(aggregate.status, "needsReconciliation");
      const refreshed = await host.request<HousekeepingStatusResult>("housekeeping/status", { cleanupId: common.cleanupId, opId: command.opId });
      assert.equal(refreshed.members[0]?.disposition, "unresolved");
      assert.match(refreshed.stopReason ?? "", /present again/);
      await assert.rejects(host.request("thread/familyCommitDelete", commit), { code: "retention_stopped" });
      assert.ok(fs.existsSync(runtime.dir));
      assert.ok(await current.lookupThread(runtime.record.native));
      await host.close();
      await daemon.stop("disposable native store returned to its verified removed state");
      fs.writeFileSync(source, removedStore);
      daemon = await startDaemon(home);
      host = await attach();
      fakeOf(daemon).remove = async (native) => { calls.push(native); throw new Error("unexpected native replay"); };
      assert.ok(fs.existsSync(runtime.dir), "the durable local commit still waits for the coordinator");
      const reconciled = await host.request<HousekeepingStatusResult>("housekeeping/status", { cleanupId: common.cleanupId, opId: command.opId });
      assert.equal(reconciled.status, "complete");
      await host.request("thread/familyCommitDelete", commit);
      assert.equal(fs.existsSync(runtime.dir), false);
      const completed = await host.request<HousekeepingStatusResult>("housekeeping/status", { cleanupId: common.cleanupId, opId: commit.opId });
      assert.equal(completed.status, "complete");
    } else if (scenario === "cleared residual") {
      await assert.rejects(host.request("thread/familyCommitDelete", commit), { code: "retention_stopped" });
      const history = await host.request("thread/subscribe", { threadId });
      assert.equal(history.control, "external");
      assert.ok((await readAll(host, threadId)).flatMap((page) => page.items)
        .some((item) => item.kind === "agentMessage" && item.text === "Retained journal."));
      fs.unlinkSync(residual);
      const queueFile = path.join(runtime.dir, "queue.json");
      const validQueue = fs.existsSync(queueFile) ? fs.readFileSync(queueFile) : Buffer.from("[]");
      fs.writeFileSync(queueFile, "{");
      runtime.loadQueue();
      assert.equal(runtime.queueLedgerUnknown, true);
      const paused = await host.request<HousekeepingStatusResult>("housekeeping/status", { cleanupId: common.cleanupId, opId: command.opId });
      assert.equal(paused.status, "stopped");
      assert.equal(paused.members[0]?.disposition, "deleted");
      assert.match(paused.stopReason ?? "", /pending-work ledger/);
      await assert.rejects(host.request("thread/familyCommitDelete", commit), { code: "retention_stopped" });
      fs.writeFileSync(queueFile, validQueue);
      runtime.loadQueue();
      assert.equal(runtime.queueLedgerUnknown, false);
      const refreshed = await host.request<HousekeepingStatusResult>("housekeeping/status", { cleanupId: common.cleanupId, opId: command.opId });
      assert.equal(refreshed.status, "complete");
      assert.equal(refreshed.members[0]?.disposition, "deleted");
      assert.deepEqual(await host.request("thread/familyApply", command), original, "the first native receipt is preserved");
      assert.ok(fs.existsSync(runtime.dir));
      await host.request("thread/familyCommitDelete", commit);
      assert.equal(fs.existsSync(runtime.dir), false);
    } else {
      assert.match(original.stopReason ?? "", /used more space/);
      overrideBytes = 0;
      const refreshed = await host.request<HousekeepingStatusResult>("housekeeping/status", { cleanupId: common.cleanupId, opId: command.opId });
      assert.equal(refreshed.status, "stopped");
      assert.match(refreshed.stopReason ?? "", /used more space/);
      await assert.rejects(host.request("thread/familyCommitDelete", commit), { code: "retention_stopped" });
      assert.ok(fs.existsSync(runtime.dir));
    }
    assert.deepEqual(calls, [runtime.record.native]);
  });
}

test("a lost target Delete result reads back the original intent without replay after restart", async (t) => {
  const home = tmpHome("hird-delete-intent-");
  let daemon = await startDaemon(home);
  const attach = async () => {
    const host = await TestClient.connect(daemon.socketPath);
    await host.request("initialize", { protocol: { min: 1, max: 1 }, client: { name: "hird-test", version: "0.0.0" },
      clientFeatures: ["threadFamilyRetention", "threadFamilyDelete"] });
    return host;
  };
  let host = await attach();
  t.after(async () => {
    await host.close();
    await daemon.stop("test");
    fs.rmSync(home, { recursive: true, force: true });
  });
  const { threadId } = await startThread(host, "/fake say Original history");
  const bound = daemon.core.thread(threadId)!;
  await host.request("thread/subscribe", { threadId });
  await until(() => !bound.activeTurn && bound.lastStatus === "completed", "the original turn to be recorded");
  await host.request("thread/unsubscribe", { threadId });
  const family = daemon.mesh.addressOf(threadId);
  const branch = await host.request<ThreadFamilyForecastResult>("thread/familyForecast", { root: family, action: "delete" });
  const common = { cleanupId: "reconcile-native-delete", family, action: "delete", coordinatorEpoch: 1, planDigest: "b".repeat(64) };
  await host.request("housekeeping/reserve", { ...common, opId: opId(), branches: [branch],
    memberCount: 1, guardHeadroom: false, deleteAddresses: [family] });
  const original = { ...common, opId: opId(), scope: family };
  assert.ok(await fakeOf(daemon).lookupThread(bound.record.native));
  const result = await host.request<ThreadFamilyApplyResult>("thread/familyApply", original);
  assert.equal(result.members[0]?.disposition, "deleted");
  assert.equal(await fakeOf(daemon).lookupThread(bound.record.native), null);
  assert.ok(fs.existsSync(bound.dir));
  await host.close();
  await daemon.stop("cut after native mutation");

  const journal = path.join(home, "housekeeping", "ops", "thread-family.jsonl");
  const lines = fs.readFileSync(journal, "utf8").trimEnd().split("\n");
  const outcome = JSON.parse(lines.pop()!);
  assert.equal(outcome.kind, "result");
  assert.equal(outcome.opId, original.opId);
  fs.writeFileSync(journal, lines.join("\n") + "\n");
  daemon = await startDaemon(home);
  host = await attach();
  const calls: string[] = [];
  fakeOf(daemon).remove = async (native) => { calls.push(native); throw new Error("A native call was repeated."); };
  await assert.rejects(host.request("thread/familyApply", original), { code: "outcome_unknown" });
  const readBack = await host.request<HousekeepingStatusResult>("housekeeping/status", { cleanupId: common.cleanupId, opId: original.opId });
  assert.equal(readBack.status, "complete");
  assert.equal(readBack.members[0]?.disposition, "deleted");
  assert.deepEqual(calls, []);
  assert.ok(fs.existsSync(bound.dir));
  await host.request("thread/familyCommitDelete", { ...common, opId: opId() });
  assert.equal(fs.existsSync(bound.dir), false);
  assert.deepEqual(calls, []);
});

test("a guarded bulk plan stops before a second singleton when the shared store exceeds its reserve", async (t) => {
  const home = tmpHome("hird-retention-budget-");
  const daemon = await startDaemon(home);
  const host = await TestClient.connect(daemon.socketPath);
  t.after(async () => {
    await host.close();
    await daemon.stop("test");
    fs.rmSync(home, { recursive: true, force: true });
  });
  await host.request("initialize", {
    protocol: { min: 1, max: 1 }, client: { name: "hird-test", version: "0.0.0" },
    clientFeatures: ["threadFamilyRetention"],
  });
  const roots = [];
  for (const label of ["first", "second"]) {
    const { threadId, turnId } = await startThread(host, `/fake say ${label} singleton`);
    await host.request("thread/subscribe", { threadId, epoch: 1, afterSeq: 0 });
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
  const home = tmpHome("hird-retention-blockers-");
  const daemon = await startDaemon(home);
  const host = await TestClient.connect(daemon.socketPath);
  t.after(async () => {
    await host.close();
    await daemon.stop("test");
    fs.rmSync(home, { recursive: true, force: true });
  });
  await host.request("initialize", {
    protocol: { min: 1, max: 1 }, client: { name: "hird-test", version: "0.0.0" },
    clientFeatures: ["threadFamilyRetention"],
  });
  const started = await startThread(host, "/fake subagent Explore | Worker blockers | Finished.");
  await host.request("thread/subscribe", { threadId: started.threadId, epoch: 1, afterSeq: 0 });
  await waitTurnDone(host, started.threadId, started.turnId);
  await until(() => !daemon.core.thread(started.threadId)?.activeTurn, "durable turn completion bookkeeping");
  await host.request("thread/unsubscribe", { threadId: started.threadId });
  const child = await until(async () => (await host.request<ThreadSyncResult>("thread/sync", { token: "" }))
    .changed?.find((row) => row.subagent && row.title === "Worker blockers"), "the native worker to be published");
  await waitForNativeWorkerToSettle(daemon, child.id);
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
  const home = tmpHome("hird-legacy-retention-");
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
  await host.request("thread/subscribe", { threadId: waiting.threadId, epoch: 1, afterSeq: 0 });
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

for (const blocker of ["root question", "worker approval"] as const) {
  test(`a late ${blocker} remains visible and answerable after the native archive took effect`, async (t) => {
    const home = tmpHome("hird-late-retention-");
    const daemon = await startDaemon(home);
    const host = await TestClient.connect(daemon.socketPath);
    t.after(async () => {
      await host.close();
      await daemon.stop("test");
      fs.rmSync(home, { recursive: true, force: true });
    });
    await host.request("initialize", {
      protocol: { min: 1, max: 1 }, client: { name: "hird-test", version: "0.0.0" },
      clientFeatures: ["threadFamilyRetention"],
    });
    const root = await startThread(host, "/fake subagent Explore | Late archive worker | Finished before review.");
    await host.request("thread/subscribe", { threadId: root.threadId, epoch: 1, afterSeq: 0 });
    await waitTurnDone(host, root.threadId, root.turnId);
    await until(() => !daemon.core.thread(root.threadId)?.activeTurn, "durable turn completion bookkeeping");
    await host.request("thread/unsubscribe", { threadId: root.threadId });
    const index = () => host.request<ThreadSyncResult>("thread/sync", { token: "" });
    const worker = await until(async () => (await index()).changed?.find((row) => row.title === "Late archive worker"),
      "the native worker to be published");
    await waitForNativeWorkerToSettle(daemon, worker.id);
    const harness = fakeOf(daemon);
    const rootRt = daemon.core.thread(root.threadId)!;
    const workerRt = daemon.core.thread(worker.id)!;
    const affected = blocker === "root question" ? rootRt : workerRt;
    const native = rootRt.record.native;
    const census = harness.inspectArchiveScope.bind(harness);
    harness.inspectArchiveScope = async (id) => (await census(id)).map((row) => ({ ...row, scopeRoot: id }));
    const nativeArchive = harness.archive.bind(harness);
    const calls: string[] = [];
    const input = blocker === "root question" ? "/fake ask Keep this question visible? | Yes | No" : "/fake approve echo approval-fixture";
    harness.archive = async (id) => {
      calls.push(id);
      await nativeArchive(id);
      await nativeArchive(workerRt.record.native);
      await harness.startTurn(affected.record.native, { parts: [{ type: "text", text: input }], text: input,
        images: [], files: [], origin: "user" }, {});
      await until(() => affected.pendingRequestCount() === 1, "native work raised its request during archive");
    };

    const family = daemon.mesh.addressOf(root.threadId);
    const branch = await host.request<ThreadFamilyForecastResult>("thread/familyForecast", { root: family, action: "archive" });
    assert.deepEqual(branch.members.map((member) => [member.archived, member.blockers]), [[false, []], [false, []]]);
    const common = { cleanupId: "fixture-late", family, action: "archive", coordinatorEpoch: 1, planDigest: "f".repeat(64) };
    await host.request("housekeeping/reserve", { ...common, opId: opId(), branches: [branch], memberCount: 2, guardHeadroom: true });
    const outcome = await host.request<ThreadFamilyApplyResult>("thread/familyApply", { ...common, opId: opId(), scope: family });
    assert.deepEqual(calls, [native]);
    assert.equal(outcome.members.length, 2);
    assert.match(outcome.stopReason ?? "", /request waiting/);
    for (const member of outcome.members) {
      assert.equal(member.disposition, "blocked");
      assert.equal(member.archived, false);
      assert.equal(member.nativeArchived, true);
    }
    const after = (await index()).changed ?? [];
    assert.equal(after.find((row) => row.id === affected.id)?.state, "needsAttention");
    assert.equal(after.find((row) => row.id === root.threadId)?.archived, false);
    assert.equal(after.find((row) => row.id === worker.id)?.archived, false);
    await host.request("housekeeping/release", { ...common, opId: opId() });
    await host.request("thread/subscribe", { threadId: affected.id });
    const pending = [...affected.requests.values()].find((request) => request.state === "pending")!;
    await host.request("request/respond", { threadId: affected.id, opId: opId(), requestId: pending.requestId,
      response: blocker === "root question" ? { requestKind: "question", answers: { q1: { selected: ["Yes"] } } }
        : { requestKind: "approval", decision: "deny" } });
    await until(() => affected.requests.get(pending.requestId)?.state === "resolved", "the user's actual answer");
    assert.deepEqual(calls, [native]);
  });
}

test("a lost native acknowledgement reconciles from the target journal without another invocation", async (t) => {
  const home = tmpHome("hird-retention-journal-");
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

test("an expired remote worker reservation stays fenced until native read-back and explicit release", async (t) => {
  const home = tmpHome("hird-retention-fences-");
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  let now = 0;
  const root = "a/review-root";
  const child = "b/review-worker";
  const common = { cleanupId: "fenced-family", family: root, action: "archive" as const,
    coordinatorEpoch: 1, planDigest: "a".repeat(64) };
  const plan = (address: string) => ({
    ...common, opId: "reserve", guardHeadroom: true, memberCount: 2,
    branches: [{ root: address, action: common.action, remoteBranches: [], blockers: [], members: [{
      address, title: "Fenced fixture", instance: "fake", storeKey: "store", nativeId: address,
      incarnation: "fixture", revision: "revision", archived: false, nativeScope: address, blockers: [],
    }] }],
  });
  const space = { directory: home, device: "fixture", spaceDevice: "fixture", measuredDirectory: home,
    guestOnly: false, available: 2 ** 31, capacity: 2 ** 32, allocated: 0, perMember: 4096 };
  const parent = new RetentionJournal(path.join(home, "a"), () => {}, () => now);
  let worker = new RetentionJournal(path.join(home, "b"), () => {}, () => now);
  assert.equal(worker.fenced(child), false);
  parent.reserve(plan(root), [space]);
  worker.reserve(plan(child), [space]);
  let finish!: () => void;
  const canFinish = new Promise<void>((resolve) => { finish = resolve; });
  let entered!: () => void;
  const nativeStarted = new Promise<void>((resolve) => { entered = resolve; });
  let nativeCalls = 0;
  const applied = parent.apply({ ...common, opId: "apply-root", scope: root }, async () => async () => {
    nativeCalls++;
    entered();
    await canFinish;
    return { members: [{ address: root, wasArchived: false, archived: true, disposition: "done" }] };
  });
  await nativeStarted;
  try {
    now = 120_001;
    worker = new RetentionJournal(path.join(home, "b"), () => {}, () => now);
    assert.equal(worker.fenced(child), true);
    assert.equal(worker.fenced("b/unrelated"), false);
    await assert.rejects(worker.renew({ ...common, opId: "late-renew" }, async () =>
      assert.fail("expiry must stop the next renewable step")), { code: "family_reservation_lost" });
    assert.equal(worker.fenced(child), true);
  } finally {
    finish();
    await applied;
  }
  assert.equal(nativeCalls, 1);
  assert.deepEqual(worker.release({ ...common, opId: "release-worker" }), [child]);
  assert.equal(worker.fenced(child), false);
});

test("target read-back durably seals a pre-dispatch intent without ever starting it", async (t) => {
  const home = tmpHome("hird-retention-unstarted-");
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const family = "fixture/untouched";
  const command = { cleanupId: "before-dispatch", family, action: "archive" as const,
    coordinatorEpoch: 1, planDigest: "b".repeat(64) };
  const params = { cleanupId: command.cleanupId, opId: "unseen-apply" };
  let journal = new RetentionJournal(home, () => {});
  const noRead = async () => assert.fail("there was no native call to read back");
  assert.deepEqual(await journal.reconcile(params, noRead), { status: "unknown", members: [] });
  journal.reserve({
    ...command, opId: "reserve", guardHeadroom: false, memberCount: 1,
    branches: [{ root: family, action: command.action, remoteBranches: [], blockers: [], members: [{
      address: family, title: "Untouched", instance: "fake", storeKey: "fixture", nativeId: "untouched",
      incarnation: "fixture", revision: "revision", archived: false, nativeScope: family, blockers: [],
    }] }],
  }, []);
  assert.deepEqual(await journal.reconcile(params, noRead), { status: "notStarted", members: [] });
  journal = new RetentionJournal(home, () => {});
  assert.deepEqual(journal.status(params), { status: "notStarted", members: [] });
  await assert.rejects(journal.apply({ ...command, ...params, scope: family }, noRead), { code: "retention_stopped" });
  await assert.rejects(journal.apply({ ...command, opId: "replacement", scope: family }, noRead), { code: "retention_stopped" });
  assert.deepEqual(journal.release({ ...command, opId: "release" }), [family]);
  assert.equal(journal.fenced(family), false);
});

test("unreadable pending-work ledgers block legacy and reviewed retention without blocking history", async (t) => {
  const home = tmpHome("hird-retention-pending-unknown-");
  let daemon = await startDaemon(home);
  let host = await client(daemon);
  t.after(async () => {
    await host.close();
    await daemon.stop("test");
    fs.rmSync(home, { recursive: true, force: true });
  });
  const createIdle = async (message: string) => {
    const row = await startThread(host, `/fake say ${message}`);
    await host.request("thread/subscribe", { threadId: row.threadId, epoch: 1, afterSeq: 0 });
    await waitTurnDone(host, row.threadId, row.turnId);
    await host.request("thread/unsubscribe", { threadId: row.threadId });
    return { ...row, dir: daemon.core.thread(row.threadId)!.dir };
  };
  const brokenRequests = await createIdle("Requests must stay reachable.");
  const brokenQueue = await createIdle("Queue must stay reachable.");
  const unreadableQueue = await createIdle("An unreadable file cannot prove the queue was empty.");
  await host.close();
  await daemon.stop("test");
  fs.writeFileSync(path.join(brokenRequests.dir, "requests.json"), '[{"requestId":');
  fs.writeFileSync(path.join(brokenQueue.dir, "queue.json"), "null");
  fs.mkdirSync(path.join(unreadableQueue.dir, "queue.json"));
  daemon = await startDaemon(home);
  host = await TestClient.connect(daemon.socketPath);
  const negotiated = await host.request<{ features?: string[] }>("initialize", {
    protocol: { min: 1, max: 1 }, client: { name: "hird-test", version: "0.0.0" },
    clientFeatures: ["threadFamilyRetention"],
  });
  assert.ok(negotiated.features?.includes("threadFamilyRetention"));
  const fake = fakeOf(daemon);
  const calls: string[] = [];
  fake.archive = async (native) => { calls.push(native); };
  for (const row of [brokenRequests, brokenQueue, unreadableQueue]) {
    const rt = daemon.core.thread(row.threadId)!;
    const address = daemon.mesh.addressOf(rt.id);
    assert.equal(rt.record.archived ?? false, false);
    const review = await host.request<ThreadFamilyForecastResult>("thread/familyForecast", { root: address, action: "archive" });
    assert.ok(review.members.find((m) => m.address === address)?.blockers.some((b) => b.code === "pending_work_unknown"));
    await assert.rejects(host.request("thread/archive", { threadId: rt.id, opId: opId() }), { code: "pending_work_unknown" });
    assert.equal(rt.record.archived ?? false, false);
    assert.ok((await readAll(host, rt.id)).length);
  }
  assert.deepEqual(calls, []);
});

test("a corrupt target reservation journal keeps known fences and pauses writes with unknown scope", async (t) => {
  const home = tmpHome("hird-retention-corrupt-");
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const address = "fixture/reserved";
  const cmd = { cleanupId: "still-guarded", family: address, action: "archive" as const,
    coordinatorEpoch: 1, planDigest: "c".repeat(64) };
  const write = new RetentionJournal(home, () => {});
  write.reserve({
    ...cmd, opId: "reserve", guardHeadroom: false, memberCount: 1,
    branches: [{ root: address, action: cmd.action, remoteBranches: [], blockers: [], members: [{
      address, title: "Reserved", instance: "fake", storeKey: "fixture", nativeId: "reserved",
      incarnation: "fixture", revision: "revision", archived: false, nativeScope: address, blockers: [],
    }] }],
  }, []);
  const ledger = path.join(home, "housekeeping", "ops", "thread-family.jsonl");
  const bytes = fs.readFileSync(ledger);
  const intact = new RetentionJournal(home, () => {});
  assert.equal(intact.admissionUncertain, false, "the intact journal can be flushed and replayed on startup");
  assert.equal(intact.fenced(address, true), true);
  assert.deepEqual(fs.readFileSync(ledger), bytes);
  fs.appendFileSync(ledger, "{");
  const notices: string[] = [];
  const replay = new RetentionJournal(home, (line) => notices.push(line));
  assert.equal(replay.fenced(address, true), true);
  assert.equal(replay.fenced("fixture/unrelated", true), false);
  assert.equal(replay.fenced("fixture/unrelated"), true);
  assert.match(notices.join("\n"), /partial record/);
  assert.throws(() => replay.status({ cleanupId: cmd.cleanupId }), { code: "retention_journal_unavailable" });
  assert.throws(() => replay.release({ ...cmd, opId: "release-with-uncertain-ledger" }), { code: "retention_journal_unavailable" });
  assert.equal(replay.fenced(address, true), true);
});
