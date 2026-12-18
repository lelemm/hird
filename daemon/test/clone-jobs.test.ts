// The caller's side of a clone for a worker (`mesh/clone-jobs.ts`, cross-machine-projects), with
// a scripted destination: a cancel the destination can no longer take (it is adding the clone as
// a project) is followed to the end, and what happened is what the agent is told.

import { test } from "node:test";
import assert from "node:assert/strict";
import * as fs from "node:fs";
import { CloneJobs, type CloneHooks } from "../src/mesh/clone-jobs.js";
import { tmpHome, until } from "./helpers.js";

const IDENTITY = { state: "known", origin: "github.com/acme/app", relativeFolder: "." } as const;

function harness(answer: (q: any) => unknown) {
  const home = tmpHome("hird-clonejobs-");
  const queries: any[] = [];
  const told: string[] = [];
  const hooks: CloneHooks = {
    home,
    log: () => {},
    selfName: () => "arch",
    query: async (_caller, _target, q) => { queries.push(q); return answer(q) as Record<string, unknown>; },
    raise: async () => {},
    answer: () => ({ state: "pending" }),
    grantClone: async () => {},
    publish: () => {},
    tell: (_thread, _root, text) => { told.push(text); },
    spawned: async () => {},
    exhausted: () => null,
    git: async () => ({ ok: true, out: "", err: "" }),
    threadExists: () => true,
  };
  return { jobs: new CloneJobs(hooks), queries, told, home };
}

async function job(jobs: CloneJobs) {
  return jobs.create({
    thread: "t1", caller: "tg_self/t1", root: "tg_self/t1", target: "tg_gpu", targetName: "gpu", project: "App",
    identity: IDENTITY, url: "https://github.com/acme/app.git", source: "/src/app", folderName: "app",
    spawn: { instance: "", title: "W", text: "x", detached: true, depth: 1, ancestors: ["tg_self/t1"] },
    facts: { branch: "main", unpushed: 0, lfs: false, submodules: false }, turnId: "",
  }, null);
}

test("a cancel the destination can no longer take is followed to its end: a finished clone is reported as there, never as cancelled away", async () => {
  let finished = false;
  const { jobs, queries, told, home } = harness((q) => {
    if (q.tool === "cloneStart") return { tool: q.tool, opId: q.opId, state: "running", step: "Adding it as a project…", received: 0 };
    if (q.tool === "cloneStatus") {
      return finished
        ? { tool: q.tool, opId: q.opId, state: "done", via: "git", folder: "/srv/app", received: 0 }
        : { tool: q.tool, opId: q.opId, state: "running", step: "Adding it as a project…", received: 0 };
    }
    throw new Error(`unexpected ${q.tool}`);
  });
  const j = await job(jobs);
  await jobs.idle();
  assert.equal(jobs.get(j.id)!.phase, "cloning");
  // The destination answers "running": the cancel was not taken there.
  await jobs.cancel("t1", j.id);
  await jobs.idle();
  assert.equal(jobs.get(j.id)!.phase, "cloning", "not reported as cancelled while it finishes");
  assert.match(jobs.get(j.id)!.text, /^Stopping: gpu is finishing cloning App/);
  assert.equal(told.length, 0);
  // It finishes there: the project is there, the worker is not started, and the agent is told so.
  finished = true;
  await until(() => {
    jobs.tick(Date.now() + 60_000 + queries.length * 10_000);
    return jobs.get(j.id)!.phase === "cancelled" && told.length ? true : null;
  }, "the end");
  await jobs.idle();
  assert.match(told[0]!, /The user cancelled before the worker started\. App had already been cloned onto gpu \(\/srv\/app\) and is there; the worker "W" was not started\./);
  const statuses = queries.filter((q) => q.tool === "cloneStatus");
  const from = statuses.findIndex((q) => q.cancel === true);
  assert.ok(from >= 0 && statuses.slice(from).every((q) => q.cancel === true), "after the cancel, the destination keeps being told to stop");
  assert.ok(!queries.some((q) => q.tool === "spawnThread"), "no worker");
  fs.rmSync(home, { recursive: true, force: true });
});

test("a cancel the destination takes is reported as cancelled", async () => {
  const { jobs, told, home } = harness((q) => {
    if (q.tool === "cloneStart") return { tool: q.tool, opId: q.opId, state: "needsBundle", received: 0 };
    if (q.tool === "cloneStatus") return { tool: q.tool, opId: q.opId, state: q.cancel ? "cancelled" : "needsBundle", received: 0 };
    if (q.tool === "cloneChunk") throw new Error("no chunk in this test");
    throw new Error(`unexpected ${q.tool}`);
  });
  const j = await job(jobs);
  await jobs.idle();
  await jobs.cancel("t1", j.id);
  await jobs.idle();
  assert.equal(jobs.get(j.id)!.phase, "cancelled");
  assert.match(told[0]!, /The user cancelled cloning App onto gpu\. The worker "W" was not started\./);
  fs.rmSync(home, { recursive: true, force: true });
});
