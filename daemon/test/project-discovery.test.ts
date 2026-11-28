// Thread discovery switched off and on for one project (P428, docs/05-threads.md#discovery-per-project).

import { test } from "node:test";
import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as path from "node:path";
import { client, fakeOf, FAKE, opId, RpcFailure, startDaemon, startThread, TestClient, tmpHome, until } from "./helpers.js";
import { untilIdle } from "./mesh-helpers.js";

function folder(home: string, name: string): string {
  const d = path.join(home, "work", name);
  fs.mkdirSync(d, { recursive: true });
  return fs.realpathSync(d);
}

async function sync(c: TestClient): Promise<any[]> {
  const out: any[] = [];
  let token = "";
  for (;;) {
    const r: any = await c.request("thread/sync", { token });
    out.push(...r.changed);
    token = r.token;
    if (!r.more) return out;
  }
}

const natives = async (c: TestClient) => (await sync(c)).map((t) => t.nativeId as string);
const code = (c: string) => (e: unknown) => e instanceof RpcFailure && e.code === c;

test("a project's discovery off: its discovered threads leave the index, the kept and YAAC's stay, and the caps fill elsewhere; on again, they return", async () => {
  const home = tmpHome("ypd-");
  const d = await startDaemon(home);
  const c = await client(d);
  try {
    const app = folder(home, "app");
    const other = folder(home, "other");
    const fake = fakeOf(d);
    await c.request("discovery/caps", { opId: opId(), update: { maxThreads: 5 } });
    // Five conversations started outside YAAC in the project, newer than six elsewhere.
    fake.addOldThreads(5, 1, "app-", app);
    fake.addOldThreads(6, 2, "other-", other);
    const created: any = await c.request("project/create", { opId: opId(), folder: app, name: "App" });
    const projectId = created.project.id;
    assert.equal(created.project.discovery, "enabled", "a new yaacd always says");
    await c.request("provider/refresh", { instance: FAKE });
    const { threadId: mine } = await startThread(c, "/fake say mine", { cwd: app });
    await untilIdle(d, mine);
    let listed = await natives(c);
    assert.deepEqual(listed.filter((n) => n?.startsWith("app-")).sort(), ["app-0", "app-1", "app-2", "app-3", "app-4"]);
    assert.ok(!listed.includes("other-0"), "the number cap is used up by the project");
    // The host keeps one (pinned or muted there).
    const kept = d.core.threadByNative(FAKE, "app-3")!.id;
    await c.request("thread/keep", { threadIds: [kept] });
    const before: any = await c.request("thread/sync", { token: "" });

    // Off.
    await assert.rejects(c.request("project/setDiscovery", { opId: opId(), projectId, enabled: "no" }), code("invalid_params"));
    await assert.rejects(c.request("project/setDiscovery", { opId: opId(), projectId: "pj_nope", enabled: false }), code("invalid_params"));
    const off: any = await c.request("project/setDiscovery", { opId: opId(), projectId, enabled: false });
    assert.equal(off.project.discovery, "disabled");
    assert.equal(((await c.request("project/list", {})) as any).projects[0].discovery, "disabled", "every client sees it");
    await until(async () => (await natives(c)).includes("other-4"), "the number cap filled elsewhere");
    listed = await natives(c);
    for (const n of ["app-0", "app-1", "app-2", "app-4"]) assert.ok(!listed.includes(n), `${n} left the index`);
    assert.ok(listed.includes("app-3"), "a thread the host keeps stays");
    assert.ok((await sync(c)).some((t) => t.id === mine), "a thread YAAC started stays");
    assert.deepEqual(listed.filter((n) => n?.startsWith("other-")).sort(), ["other-0", "other-1", "other-2", "other-3", "other-4"]);
    const incr: any = await c.request("thread/sync", { token: before.token });
    assert.ok(incr.removed.includes(d.core.threadByNative(FAKE, "app-0")!.id), "reported removed");
    assert.ok(fake.nativeIds().includes("app-0"), "nothing is deleted from the harness");
    const file = JSON.parse(fs.readFileSync(path.join(home, "projects.json"), "utf8"));
    assert.equal(file.projects[0].discovery, "disabled", "kept on the target");

    // A new conversation in the project is not indexed at all.
    fake.addOldThreads(1, 0, "app-new-", app);
    await c.request("provider/refresh", { instance: FAKE });
    assert.equal(d.core.threadByNative(FAKE, "app-new-0"), undefined, "the scan skips it");
    assert.ok(!(await natives(c)).includes("app-new-0"));
    // Opening one by id still brings it in, as beyond the caps.
    const looked: any = await c.request("thread/lookup", { id: "app-1" });
    assert.equal(looked.threads[0].nativeId, "app-1");
    assert.ok((await natives(c)).includes("app-1"), "brought in by id");

    // On again: the next scan brings them back under the caps.
    const on: any = await c.request("project/setDiscovery", { opId: opId(), projectId, enabled: true });
    assert.equal(on.project.discovery, "enabled");
    await until(async () => (await natives(c)).includes("app-new-0"), "the project's conversations to return");
    listed = await natives(c);
    for (const n of ["app-new-0", "app-0", "app-2", "app-4"]) assert.ok(listed.includes(n), `${n} is back`);
    assert.ok(!listed.includes("other-4"), "the number cap is the project's again");
    assert.equal(JSON.parse(fs.readFileSync(path.join(home, "projects.json"), "utf8")).projects[0].discovery, undefined);
  } finally {
    await c.close();
    await d.stop("test");
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("discovery off survives a restart, and deleting the project lets its threads in again", async () => {
  const home = tmpHome("ypd2-");
  let d = await startDaemon(home);
  let c = await client(d);
  try {
    const app = folder(home, "app");
    fakeOf(d).addOldThreads(3, 1, "app-", app);
    const created: any = await c.request("project/create", { opId: opId(), folder: app, name: "App" });
    await c.request("project/setDiscovery", { opId: opId(), projectId: created.project.id, enabled: false });
    await c.request("provider/refresh", { instance: FAKE });
    assert.ok(!(await natives(c)).some((n) => n?.startsWith("app-")));
    await c.close();
    await d.stop("test");
    d = await startDaemon(home);
    c = await client(d);
    assert.equal(((await c.request("project/list", {})) as any).projects[0].discovery, "disabled");
    assert.ok(!(await natives(c)).some((n) => n?.startsWith("app-")), "still off after a restart");
    await c.request("project/delete", { opId: opId(), projectId: created.project.id });
    await until(async () => (await natives(c)).includes("app-0"), "the threads to come back");
  } finally {
    await c.close();
    await d.stop("test");
    fs.rmSync(home, { recursive: true, force: true });
  }
});
