// One name per project (docs/decisions/cross-machine-projects.md): `project/rename` notes when
// the name changed (`renamedAt`), so a hub can let the later of two renames made apart win.

import { test } from "node:test";
import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as path from "node:path";
import { client, opId, startDaemon, tmpHome } from "./helpers.js";

test("project/rename stamps renamedAt, keeps it across a restart, and the same name changes nothing", async () => {
  const home = tmpHome("ypr-");
  let d = await startDaemon(home);
  let c = await client(d);
  try {
    const app = path.join(home, "work", "app");
    fs.mkdirSync(app, { recursive: true });
    const created: any = await c.request("project/create", { opId: opId(), folder: app, name: "App" });
    const projectId = created.project.id;
    assert.equal(created.project.renamedAt, undefined, "never renamed");

    const op = opId();
    const renamed: any = await c.request("project/rename", { opId: op, projectId, name: "Gateway" });
    assert.equal(renamed.project.name, "Gateway");
    assert.match(renamed.project.renamedAt, /^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ$/);
    const replay: any = await c.request("project/rename", { opId: op, projectId, name: "Gateway" });
    assert.deepEqual(replay.project.renamedAt, renamed.project.renamedAt, "the same operation is answered once");

    const same: any = await c.request("project/rename", { opId: opId(), projectId, name: "Gateway" });
    assert.equal(same.project.renamedAt, renamed.project.renamedAt, "the same name is not a rename");

    await c.close();
    await d.stop("test");
    d = await startDaemon(home);
    c = await client(d);
    const listed: any = await c.request("project/list", {});
    assert.equal(listed.projects[0].renamedAt, renamed.project.renamedAt, "stored on the target");
  } finally {
    await c.close();
    await d.stop("test");
  }
});
