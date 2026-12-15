// A project's default permission tier (P628, proposed; docs/07-ui.md#projects): stored with the
// project on the target, never Full access, and changing nothing but what new threads start in.

import { test } from "node:test";
import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as path from "node:path";
import { client, opId, RpcFailure, startDaemon, tmpHome } from "./helpers.js";

const code = (c: string) => (e: unknown) => e instanceof RpcFailure && e.code === c;

test("a project's default tier: said for every project, set to ask or auto, never full access, kept across a restart", async () => {
  const home = tmpHome("ypt-");
  let d = await startDaemon(home);
  let c = await client(d);
  try {
    const app = path.join(home, "work", "app");
    fs.mkdirSync(app, { recursive: true });
    const created: any = await c.request("project/create", { opId: opId(), folder: app, name: "App" });
    const projectId = created.project.id;
    assert.equal(created.project.defaultTier, "harnessDefault", "a hirdd with the feature always says");

    for (const tier of ["fullAccess", "readOnly", "bypassPermissions", 3, null]) {
      await assert.rejects(c.request("project/setDefaultTier", { opId: opId(), projectId, tier }), code("invalid_params"), `refuses ${String(tier)}`);
    }
    await assert.rejects(c.request("project/setDefaultTier", { opId: opId(), projectId: "pj_nope", tier: "auto" }), code("invalid_params"));

    const auto: any = await c.request("project/setDefaultTier", { opId: opId(), projectId, tier: "auto" });
    assert.equal(auto.project.defaultTier, "auto");
    const listed: any = await c.request("project/list", {});
    assert.equal(listed.projects[0].defaultTier, "auto");

    await c.close();
    await d.stop("test");
    d = await startDaemon(home);
    c = await client(d);
    assert.equal(((await c.request("project/list", {})) as any).projects[0].defaultTier, "auto", "stored on the target");

    const ask: any = await c.request("project/setDefaultTier", { opId: opId(), projectId, tier: "ask" });
    assert.equal(ask.project.defaultTier, "ask");
    const cleared: any = await c.request("project/setDefaultTier", { opId: opId(), projectId, tier: "harnessDefault" });
    assert.equal(cleared.project.defaultTier, "harnessDefault");
  } finally {
    await c.close();
    await d.stop("test");
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("a project file that says full access is read as the harness default, never as a more permissive tier", async () => {
  const home = tmpHome("ypt2-");
  let d = await startDaemon(home);
  let c = await client(d);
  try {
    const app = path.join(home, "work", "app");
    fs.mkdirSync(app, { recursive: true });
    await c.request("project/create", { opId: opId(), folder: app, name: "App" });
    await c.close();
    await d.stop("test");
    const file = findProjectsFile(home);
    const data = JSON.parse(fs.readFileSync(file, "utf8"));
    data.projects[0].defaultTier = "fullAccess";
    fs.writeFileSync(file, JSON.stringify(data));
    d = await startDaemon(home);
    c = await client(d);
    assert.equal(((await c.request("project/list", {})) as any).projects[0].defaultTier, "harnessDefault");
  } finally {
    await c.close();
    await d.stop("test");
    fs.rmSync(home, { recursive: true, force: true });
  }
});

function findProjectsFile(dir: string): string {
  for (const e of fs.readdirSync(dir, { withFileTypes: true })) {
    const p = path.join(dir, e.name);
    if (e.isFile() && e.name === "projects.json") return p;
    if (e.isDirectory()) {
      try { return findProjectsFile(p); } catch { /* not here */ }
    }
  }
  throw new Error(`no projects.json under ${dir}`);
}
