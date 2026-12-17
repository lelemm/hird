import { test } from "node:test";
import assert from "node:assert/strict";
import { promises as fs } from "node:fs";
import path from "node:path";
import { ResourceCoordinator } from "../src/session/resource-coordinator.js";
import { client, FAKE, fakeOf, startDaemon, startThread, tmpHome, until } from "./helpers.js";

test("a durable attempt is not retried after an uncertain launch, even after restart", async () => {
  const home = tmpHome();
  try {
    const file = path.join(home, "incident.json");
    let io = 80;
    let attempts = 0;
    let active: string | undefined;
    let notified: string | undefined;
    const options = {
      file,
      save: (data: string) => fs.writeFile(file, data),
      setIncident: (id: string | undefined) => { active = id; },
      prepare: () => async () => { attempts++; throw new Error("uncertain"); },
      notify: async (id: string) => { notified = id; },
      log: () => {},
      sample: async () => ({ io }),
    };
    const first = new ResourceCoordinator(options);
    await first.restore();
    for (let n = 0; n < 13; n++) await first.poll();
    assert.equal(attempts, 1);
    assert.equal(active, notified);
    assert.equal(JSON.parse(await fs.readFile(file, "utf8")).id, active);

    first.stopAdmission();
    const restarted = new ResourceCoordinator(options);
    await restarted.restore();
    assert.equal(active, notified);
    await restarted.poll();
    assert.equal(attempts, 1);
    io = 0;
    for (let n = 0; n < 12; n++) await restarted.poll();
    assert.equal(active, undefined);
    assert.equal(await fs.readFile(file, "utf8"), "null");
    io = 80;
    for (let n = 0; n < 12; n++) await restarted.poll();
    assert.equal(attempts, 2);
    assert.notEqual(active, notified);
  } finally { await fs.rm(home, { recursive: true, force: true }); }
});

for (const steer of [true, false]) test(`resource notice is durable and ${steer ? "steers the owned turn" : "never interrupts a non-steering turn"}`, async () => {
  const home = tmpHome();
  await fs.writeFile(path.join(home, "instances.json"), JSON.stringify({ instances: [
    { id: FAKE, kind: "fake", enabled: true, implicit: true, backend: "auto", env: {
      FAKE_STEER: steer ? "1" : "0",
      FAKE_MODES: JSON.stringify([{ id: "testing-full-tier", displayName: "Testing full access", tier: "fullAccess" }]),
    } },
  ] }));
  const d = await startDaemon(home, {
    mesh: { tickMs: 0 },
  });
  const c = await client(d);
  try {
    const fake = fakeOf(d, FAKE);
    const originalStart = fake.startThread.bind(fake);
    fake.startThread = (params, input) => originalStart(params, input.text.includes("this resource incident")
      ? { ...input, text: "/fake sleep 30000" } : input);
    const active = await startThread(c, "/fake sleep 30000");
    const recipient = d.core.thread(active.threadId)!;
    const incident = "test-incident";
    d.mesh.setResourceIncident(incident);
    const launch = d.mesh.prepareResourceCoordinator(incident, ["io"], { io: 85 });
    assert.ok(launch);
    await launch();
    const coordinator = d.core.allThreads().find(rt => rt.record.resourceIncident === incident)!;
    assert.ok(coordinator);
    assert.equal(d.core.summaryOf(coordinator).resourceIncident, incident);
    assert.equal(d.core.summaryOf(coordinator).permissionMode, "testing-full-tier");
    assert.equal(d.core.summaryOf(coordinator).spawnedBy, undefined);

    await d.mesh.drainDispatches();
    await until(() => recipient.journal!.entries().some(({ event }) => event.type === "itemCompleted"
      && event.item.kind === "notice" && event.item.text.includes("Resource coordinator")), "the notice in the recipient journal");
    assert.equal(recipient.activeTurn, active.turnId);
    assert.equal(fake.received.filter(r => r.thread === recipient.record.native
      && r.input.text.includes("is under sustained")).length, steer ? 1 : 0);
    await d.mesh.notifyResourcePressure(incident, ["io"]);
    assert.equal(recipient.journal!.entries().filter(({ event }) => event.type === "itemCompleted"
      && event.item.kind === "notice" && event.item.text.includes("Resource coordinator")).length, 1);

    const denied = await d.mesh.callTool(coordinator, { tool: "stop_thread", args: { thread: active.threadId, reason: "resource pressure" } });
    assert.equal(denied.isError, true);
    assert.match(denied.text, /cooperate first/);
    assert.equal(recipient.activeTurn, active.turnId);

    if (steer) {
      const advice = await d.mesh.callTool(coordinator, { tool: "send_message",
        args: { to: active.threadId, text: "Please pause the build and coordinate a time slot.", delivery: "now" } });
      assert.equal(advice.isError, false);
      assert.match(advice.text, /steered/);
      assert.equal(recipient.activeTurn, active.turnId);
      const stopped = await d.mesh.callTool(coordinator, { tool: "stop_thread",
        args: { thread: active.threadId, subtree: true, reason: "No spare I/O capacity after coordination." } });
      assert.equal(stopped.isError, false);
      assert.match(stopped.text, /stopped/);
      assert.equal(recipient.activeTurn, null);
      assert.equal(recipient.record.hold?.by, d.mesh.addressOf(coordinator.id));
    }
  } finally {
    await c.close();
    await d.stop("test", true);
    await fs.rm(home, { recursive: true, force: true });
  }
});

test("an idle thread whose background jobs carry the load is told and named to the coordinator", async () => {
  const home = tmpHome();
  await fs.writeFile(path.join(home, "instances.json"), JSON.stringify({ instances: [
    { id: FAKE, kind: "fake", enabled: true, implicit: true, backend: "auto", env: {
      FAKE_MODES: JSON.stringify([{ id: "testing-full-tier", displayName: "Testing full access", tier: "fullAccess" }]),
    } },
  ] }));
  const d = await startDaemon(home, { mesh: { tickMs: 0 } });
  const c = await client(d);
  try {
    const fake = fakeOf(d, FAKE);
    const originalStart = fake.startThread.bind(fake);
    let coordinatorPrompt = "";
    fake.startThread = (params, input) => {
      if (!input.text.includes("this resource incident")) return originalStart(params, input);
      coordinatorPrompt = input.text;
      return originalStart(params, { ...input, text: "/fake sleep 30000" });
    };
    const idle = await startThread(c, "hello");
    await until(() => d.core.summaryOf(d.core.thread(idle.threadId)!).state === "idle", "the thread to go idle");
    const quiet = await startThread(c, "hello");
    await until(() => d.core.summaryOf(d.core.thread(quiet.threadId)!).state === "idle", "the second thread to go idle");
    const sampler = (d.mesh as unknown as { processLoad: { latest(): unknown } }).processLoad;
    sampler.latest = () => ({ totalCpu: 1700, unattributedCpu: 100, crowdedFolders: [], threads: [
      { threadId: idle.threadId, cpu: 1600, rssBytes: 0, how: "process", jobs: ["cmake --build deps/build -- -k 0 (cc1plus ×14)"] },
      { threadId: quiet.threadId, cpu: 10, rssBytes: 0, how: "process", jobs: ["sleep"] },
    ] });

    const incident = "load-incident";
    d.mesh.setResourceIncident(incident);
    const launch = d.mesh.prepareResourceCoordinator(incident, ["cpu"], { cpu: 98 });
    assert.ok(launch, "an idle but heavy thread is enough to start a coordinator");
    await launch();
    await until(() => coordinatorPrompt !== "", "the coordinator prompt");
    assert.match(coordinatorPrompt, new RegExp(`${d.mesh.addressOf(idle.threadId)}: about 16\\.0 cores from processes it started: cmake --build`));
    assert.doesNotMatch(coordinatorPrompt, new RegExp(d.mesh.addressOf(quiet.threadId)));

    await d.mesh.drainDispatches();
    const rt = d.core.thread(idle.threadId)!;
    await until(() => rt.journal!.entries().some(({ event }) => event.type === "itemCompleted"
      && event.item.kind === "notice" && event.item.text.includes("HIRD measured about 16.0 cores")), "the measured notice");
    assert.ok(!d.core.thread(quiet.threadId)!.journal!.entries().some(({ event }) => event.type === "itemCompleted"
      && event.item.kind === "notice" && event.item.text.includes("Resource coordinator")));
  } finally {
    await c.close();
    await d.stop("test", true);
    await fs.rm(home, { recursive: true, force: true });
  }
});

test("a harness's process mark names the HIRD thread of that conversation", async () => {
  const home = tmpHome();
  const d = await startDaemon(home, { mesh: { tickMs: 0 } });
  const c = await client(d);
  try {
    const fake = fakeOf(d, FAKE) as unknown as { processEnvKeys?: () => readonly string[] };
    fake.processEnvKeys = () => ["FAKE_CONVERSATION_ID"];
    const t = await startThread(c, "hello");
    const rt = d.core.thread(t.threadId)!;
    const marks = d.core.harnessProcessMarks();
    assert.deepEqual(marks.keys, ["FAKE_CONVERSATION_ID"]);
    assert.equal(marks.threadOf("FAKE_CONVERSATION_ID", rt.record.native), t.threadId);
    assert.equal(marks.threadOf("FAKE_CONVERSATION_ID", "no-such-conversation"), undefined);
    assert.equal(marks.threadOf("OTHER_KEY", rt.record.native), undefined);
  } finally {
    await c.close();
    await d.stop("test", true);
    await fs.rm(home, { recursive: true, force: true });
  }
});
