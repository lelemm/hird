import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as path from "node:path";
import { test } from "node:test";
import { captureDeleteFootprint, classifyDelete } from "../src/providers/delete-footprint.js";
import { tmpHome } from "./helpers.js";

test("native Delete read-back separates an intact session, its remaining companions, and complete removal", (t) => {
  const home = tmpHome("yaac-delete-footprint-");
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const store = path.join(home, "store");
  const transcript = path.join(store, "session.jsonl");
  const session = path.join(store, "session");
  fs.mkdirSync(session, { recursive: true });
  fs.writeFileSync(transcript, "transcript");
  fs.writeFileSync(path.join(session, "agent-worker.jsonl"), "worker");
  const footprint = captureDeleteFootprint(store, [transcript, session]);
  assert.deepEqual(classifyDelete(footprint, true), { disposition: "unchanged" });
  fs.unlinkSync(transcript);
  assert.deepEqual(classifyDelete(footprint, false), {
    disposition: "partial",
    detail: `Native artifacts remain (6 bytes): session, ${path.join("session", "agent-worker.jsonl")}.`,
  });
  fs.rmSync(session, { recursive: true });
  assert.deepEqual(classifyDelete(footprint, false), { disposition: "removed" });

  fs.renameSync(store, path.join(home, "moved"));
  fs.mkdirSync(store);
  assert.throws(() => classifyDelete(footprint, false), /store is unavailable or changed/);
});

test("native Delete read-back refuses a redirected directory and records newly appearing companions", (t) => {
  const home = tmpHome("yaac-delete-companion-");
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const store = path.join(home, "store");
  const project = path.join(store, "project");
  const transcript = path.join(project, "session.jsonl");
  const sidecar = path.join(project, "arc.json");
  fs.mkdirSync(project, { recursive: true });
  fs.writeFileSync(transcript, "transcript");
  const footprint = captureDeleteFootprint(store, [transcript, sidecar]);
  fs.writeFileSync(sidecar, "new");
  assert.equal(classifyDelete(footprint, false).disposition, "partial");
  fs.renameSync(project, path.join(home, "other"));
  fs.symlinkSync(path.join(home, "other"), project, "junction");
  assert.throws(() => classifyDelete(footprint, false), /not an ordinary file or directory/);
  fs.unlinkSync(project);
  fs.renameSync(path.join(home, "other"), project);
  const anchored = captureDeleteFootprint(store, [transcript, sidecar], project);
  fs.renameSync(project, path.join(home, "moved-project"));
  fs.mkdirSync(project);
  assert.throws(() => classifyDelete(anchored, false), /footprint boundary is unavailable or changed/);
});
