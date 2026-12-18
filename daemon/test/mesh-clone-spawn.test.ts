// `spawn_thread` onto a machine that lacks the project (docs/decisions/cross-machine-projects.md,
// "Cloning onto a machine that lacks the project"): it returns at once; the permission prompt
// carries the clone (its toggle, the projects folder when there is none, another folder name
// when the folder holds something else); Deny is a readable notice; the repository travels as a
// bundle through the hub when the destination cannot reach origin; the worker starts once the
// project is there, its task framed with what its checkout lacks; and the caller is told how it
// went. Two daemons; a test client plays the hub and relays `mesh/query` between them.

import { test } from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import * as crypto from "node:crypto";
import * as fs from "node:fs";
import * as path from "node:path";
import { client, fakeOf, opId, sleep, startDaemon, startThread, TestClient, tmpHome, until } from "./helpers.js";
import { itemsOf, untilIdle } from "./mesh-helpers.js";
import { encodeMessageFrame } from "../src/protocol/frame.js";
import { encodeMessage } from "../src/protocol/rpc.js";
import type { Daemon } from "../src/session/daemon.js";
import { FakeGh, fakeRunner } from "./forge-fake.js";

const MESH_OPTS = { waitMaxMs: 3000, permissionWaitMs: 4000, remotePollMs: 200, tickMs: 0 };
const ORIGIN = "https://github.com/acme/app.git";
const IDENTITY = { state: "known", origin: "github.com/acme/app", relativeFolder: "." } as const;
const TARGETS = [
  { id: "tg_self", name: "arch", reachable: true },
  { id: "tg_gpu", name: "gpu", reachable: true },
];

function git(cwd: string, ...args: string[]): string {
  return execFileSync("git", ["-C", cwd, "-c", "user.name=t", "-c", "user.email=t@example.invalid", ...args], { stdio: "pipe", encoding: "utf8" });
}

function native(d: Daemon, threadId: string): string {
  return d.core.thread(threadId)!.record.native;
}

function call(d: Daemon, threadId: string, tool: string, args: Record<string, unknown> = {}) {
  const att = fakeOf(d).meshAttachment(native(d, threadId))!;
  return att.call({ tool, args, meta: { threadId: native(d, threadId) } });
}

/** A hub: answers `listTargets` itself (the project is only on arch) and relays the rest to gpu. */
async function relayHub(caller: Daemon, dest: TestClient, opts: { oldDestination?: boolean; holdChunks?: boolean; chunkGate?: Promise<void> } = {}) {
  const hub = await TestClient.connect(caller.socketPath);
  await hub.initialize("c_hub", "hub", false, ["meshProjects"]);
  await hub.request("mesh/roster", { selfId: "tg_self", selfName: "arch", targets: TARGETS });
  const queries: any[] = [];
  const seen = new Set<unknown>();
  let stopped = false;
  const answer = async (params: any): Promise<{ result?: unknown; error?: { code: string; message: string } }> => {
    const q = params.query;
    if (q.tool === "listTargets") {
      return { result: { tool: "listTargets", targets: TARGETS.map((t) => ({ ...t, activeThreads: 0 })), projects: [{ name: "App", identity: IDENTITY, checkouts: [{ target: "tg_self", targetName: "arch", reachable: true, projectId: "p_arch", folder: "/x" }] }] } };
    }
    if (opts.oldDestination && String(q.tool).startsWith("clone")) return { error: { code: "capability_missing", message: "gpu's hirdd cannot clone projects; update it first." } };
    if (opts.holdChunks && q.tool === "cloneChunk") return { error: { code: "target_offline", message: "gpu is not connected" } };
    // A slow link: a chunk's answer waits until the test lets it go.
    if (opts.chunkGate && q.tool === "cloneChunk") await opts.chunkGate;
    const r: any = await dest.call("mesh/query", params);
    return r.type === "response" ? { result: r.result } : { error: r.error };
  };
  const loop = (async () => {
    while (!stopped) {
      for (const m of hub.messages) {
        if (m.type !== "request" || seen.has(m.id)) continue;
        seen.add(m.id);
        if (m.method !== "mesh/query") {
          hub.sendRaw(encodeMessageFrame(encodeMessage({ type: "error", id: m.id, error: { code: "method_not_found", message: "not here" } } as never)));
          continue;
        }
        queries.push((m.params as any).query);
        void answer(m.params).then((a) => {
          const wire = a.error ? { type: "error", id: m.id, error: a.error } : { type: "response", id: m.id, result: a.result };
          hub.sendRaw(encodeMessageFrame(encodeMessage(wire as never)));
        });
      }
      await sleep(5);
    }
  })();
  return { queries, close: async () => { stopped = true; await loop; await hub.close(); } };
}

interface World {
  a: Daemon; ca: TestClient; b: Daemon; cb: TestClient; bHub: TestClient;
  home: string; app: string; done: () => Promise<void>;
}

/** arch has the project (origin on GitHub, one commit); gpu has nothing and cannot reach GitHub. */
async function world(): Promise<World> {
  const home = tmpHome("hird-cmpclone-");
  const a = await startDaemon(path.join(home, "arch"), { mesh: MESH_OPTS });
  const gh = new FakeGh();
  gh.loggedIn = false;
  // gpu: no network for git (only file transport), no gh sign-in.
  // (The whole test environment: `startDaemon`'s own is replaced by a given `env`.)
  const env = { HIRD_FAKE_PROVIDER: "1", HIRD_CODEX_PROVIDER: "0", HIRD_CLAUDE_PROVIDER: "0", HIRD_AGY_PROVIDER: "0", GIT_ALLOW_PROTOCOL: "file" };
  const b = await startDaemon(path.join(home, "gpu"), { mesh: MESH_OPTS, env, forge: { runner: fakeRunner(gh, undefined, { ...process.env, ...env }) } });
  const ca = await client(a);
  const cb = await client(b);
  const bHub = await TestClient.connect(b.socketPath);
  await bHub.initialize("c_hubB", "hub", false, ["meshProjects"]);
  await bHub.request("mesh/roster", { selfId: "tg_gpu", selfName: "gpu", targets: TARGETS });
  const app = path.join(home, "work", "app");
  fs.mkdirSync(app, { recursive: true });
  git(app, "init", "-q", "-b", "main");
  fs.writeFileSync(path.join(app, "README.md"), "hello\n");
  git(app, "add", ".");
  git(app, "commit", "-q", "-m", "first");
  git(app, "remote", "add", "origin", ORIGIN);
  const real = fs.realpathSync(app);
  await ca.request("project/create", { opId: opId(), folder: real, name: "App" });
  return {
    a, ca, b, cb, bHub, home, app: real,
    done: async () => {
      await ca.close(); await cb.close(); await bHub.close();
      await a.stop("test"); await b.stop("test");
      fs.rmSync(home, { recursive: true, force: true });
    },
  };
}

/** Moves the caller's clone jobs on until `done` says so (the test daemons do not tick). */
let clock = Date.now();
async function drive<T>(w: World, done: () => T | null | undefined | false, what: string): Promise<T> {
  try {
    return await until(() => {
      w.a.mesh.clones.tick(clock += 10_000);
      return done() || null;
    }, what, 30_000);
  } catch (e) {
    const jobs = Object.values((w.a.mesh.clones as any).jobs).map((j: any) => ({ phase: j.phase, text: j.text, status: j.status, started: j.started }));
    const ops = Object.values((w.b.mesh.cloneHost as any).ops);
    let log = "";
    try { log = fs.readFileSync(path.join(w.home, "gpu", "logs", "hirdd.log"), "utf8").split("\n").filter((l) => /clone|error/i.test(l)).slice(-15).join("\n"); } catch { /* none */ }
    throw new Error(`${(e as Error).message}: ${JSON.stringify(jobs)}\nB: ${JSON.stringify(ops)}\n${log}`);
  }
}

/** The notices the caller's agent has been sent (passive; they wait for its next turn). */
function notices(d: Daemon, threadId: string): string[] {
  return d.mesh.store.all().filter((r) => r.inbox && r.recipient === threadId && r.message.kind === "notice").map((r) => r.message.text);
}

function prompt(d: Daemon, threadId: string) {
  return [...d.core.thread(threadId)!.requests.values()].find((r) => r.requestKind === "meshPermission" && r.state === "pending");
}

test("spawn_thread returns at once; the projects folder is asked for; the bundle crosses the hub; the worker starts and the caller is told what it lacks", async () => {
  const w = await world();
  try {
    const { threadId: me } = await startThread(w.ca, "/fake say ready", { agents: "allow", cwd: w.app });
    await untilIdle(w.a, me);
    const hub = await relayHub(w.a, w.bHub);
    try {
      const r = await call(w.a, me, "spawn_thread", { target: "gpu", title: "GPU work", text: "/fake say started", detached: true });
      assert.equal(r.isError, false, r.text);
      assert.match(r.text, /^Preparing App on gpu: it is not there yet, and the user is asked where projects go on gpu\. spawn_thread does not wait for it\./);
      // Agents: allow covers the clone; only the missing projects folder is asked, in the same prompt.
      const req = await until(() => prompt(w.a, me), "the prompt");
      const body = req.raised!.request as any;
      assert.equal(body.offerClone, true);
      assert.deepEqual(body.clone, { project: "App", target: "tg_gpu", targetName: "gpu", folderName: "app", askFolder: true });
      assert.equal(req.raised!.blocking, false, "nothing waits on it");
      const item = (await itemsOf(w.ca, me)).find((i: any) => i.kind === "meshClone") as any;
      assert.equal(item.phase, "asking");

      const folder = path.join(w.home, "gpu-projects");
      fs.mkdirSync(folder);
      await w.ca.request("request/respond", { opId: opId(), threadId: me, requestId: req.requestId, response: { requestKind: "meshPermission", decision: "allow", projectsFolder: folder } });
      const told = await drive(w, () => notices(w.a, me).find((t) => /started your worker/.test(t)), "the caller to be told");
      assert.match(told, /HIRD cloned App into .*gpu-projects\/app \(from arch as a bundle\) on gpu and started your worker "GPU work" there\. Address: tg_gpu\//);
      assert.match(told, /What it does not have:\n- gpu has no access to origin \(https:\/\/github\.com\/acme\/app\.git\)/);

      // gpu: its projects folder saved, the clone's origin is the caller's, the project registered.
      assert.deepEqual(await w.cb.request("target/projectsFolder", {}), { folder: fs.realpathSync(folder) });
      const dest = path.join(fs.realpathSync(folder), "app");
      assert.equal(git(dest, "remote", "get-url", "origin").trim(), ORIGIN);
      assert.equal(git(dest, "rev-parse", "HEAD").trim(), git(w.app, "rev-parse", "HEAD").trim());
      const projects: any = await w.cb.request("project/list", {});
      assert.ok(projects.projects.some((p: any) => p.folder === dest && p.name === "App" && p.iconRepoIdentity?.origin === IDENTITY.origin));
      // Through the hub, in chunks; never a second clone or spawn.
      assert.ok(hub.queries.some((q) => q.tool === "cloneChunk"));
      assert.equal(hub.queries.filter((q) => q.tool === "cloneStart").length, 1);
      assert.equal(hub.queries.filter((q) => q.tool === "spawnThread").length, 1);
      // The worker's task is framed with what its checkout lacks, so it does not retry git push.
      const worker = await until(() => [...w.b.core.allThreads()].find((t) => t.record.cwd === dest), "the worker on gpu");
      await until(() => fakeOf(w.b).received.find((x) => x.thread === worker.record.native), "its task");
      const task = fakeOf(w.b).received.find((x) => x.thread === worker.record.native)!.input.text;
      assert.match(task, /\[Notice from HIRD about this checkout\]\nThis checkout of App was copied from arch as a git bundle.*Do not try git push or git fetch here/s);
      assert.match(task, /\[Task from your parent/);
      // The item says it is done; the spawn item lists the worker.
      const items = await itemsOf(w.ca, me);
      assert.equal((items.find((i: any) => i.kind === "meshClone") as any).phase, "done");
      assert.ok(items.some((i: any) => i.kind === "meshSpawn" && i.threads.some((t: any) => t.peer.address.startsWith("tg_gpu/"))));
      assert.ok(w.a.mesh.store.peekThread(me)!.children.some((c) => c.startsWith("tg_gpu/")));
    } finally {
      await hub.close();
    }
  } finally {
    await w.done();
  }
});

test("permission: the toggle off asks again for the clone and Deny is a readable notice; the toggle on stops asking", async () => {
  const w = await world();
  try {
    const folder = path.join(w.home, "gpu-projects");
    fs.mkdirSync(folder);
    await w.cb.request("target/setProjectsFolder", { opId: opId(), folder });
    const { threadId: me } = await startThread(w.ca, "/fake say ready", { cwd: w.app });
    await untilIdle(w.a, me);
    const hub = await relayHub(w.a, w.bHub);
    try {
      // The chat asks: the first prompt is the orchestration's, with the toggle offered.
      const first = call(w.a, me, "spawn_thread", { target: "gpu", title: "One", text: "/fake say x", detached: true });
      const p1 = await until(() => prompt(w.a, me), "the orchestration's prompt");
      assert.equal((p1.raised!.request as any).offerClone, true);
      assert.equal((p1.raised!.request as any).clone, undefined);
      await w.ca.request("request/respond", { opId: opId(), threadId: me, requestId: p1.requestId, response: { requestKind: "meshPermission", decision: "allow" } });
      const r1 = await first;
      assert.match(r1.text, /^Preparing App on gpu: it is not there yet, and the user is asked to allow cloning it there\./);
      // Allowed to work with agents, but not to clone: asked again, for this clone.
      const p2 = await until(() => prompt(w.a, me), "the clone's prompt");
      assert.deepEqual((p2.raised!.request as any).clone, { project: "App", target: "tg_gpu", targetName: "gpu", folderName: "app", projectsFolder: fs.realpathSync(folder), askFolder: false });
      await w.ca.request("request/respond", { opId: opId(), threadId: me, requestId: p2.requestId, response: { requestKind: "meshPermission", decision: "deny" } });
      const denied = await drive(w, () => notices(w.a, me).find((t) => /did not allow cloning/.test(t)), "the denial");
      assert.match(denied, /The worker "One" was not started on gpu: The user did not allow cloning App onto gpu\. Carry on without a worker there\./);
      assert.ok(!hub.queries.some((q) => q.tool === "cloneStart"), "nothing was cloned");
      assert.equal(w.a.mesh.store.state.roots[w.a.mesh.addressOf(me)]?.denied ?? false, false, "the orchestration is still allowed");

      // Allowed with the toggle on: this clone goes ahead and later ones do not ask.
      await call(w.a, me, "spawn_thread", { target: "gpu", title: "Two", text: "/fake say x", detached: true });
      const p3 = await until(() => prompt(w.a, me), "the second clone's prompt");
      await w.ca.request("request/respond", { opId: opId(), threadId: me, requestId: p3.requestId, response: { requestKind: "meshPermission", decision: "allow", allowClone: true } });
      await drive(w, () => notices(w.a, me).find((t) => /started your worker "Two"/.test(t)), "the second worker");
      assert.equal(w.a.mesh.store.state.roots[w.a.mesh.addressOf(me)]?.cloneGranted, true);
    } finally {
      await hub.close();
    }
  } finally {
    await w.done();
  }
});

test("a folder that holds something else is asked about in the same prompt; another folder name is used", async () => {
  const w = await world();
  try {
    fs.mkdirSync(path.join(w.home, "gpu-projects"));
    const folder = fs.realpathSync(path.join(w.home, "gpu-projects"));
    await w.cb.request("target/setProjectsFolder", { opId: opId(), folder });
    fs.mkdirSync(path.join(folder, "app"));
    fs.writeFileSync(path.join(folder, "app", "notes.txt"), "mine");
    const { threadId: me } = await startThread(w.ca, "/fake say ready", { agents: "allow", cwd: w.app });
    await untilIdle(w.a, me);
    const hub = await relayHub(w.a, w.bHub);
    try {
      const r = await call(w.a, me, "spawn_thread", { target: "gpu", title: "W", text: "/fake say x", detached: true });
      assert.match(r.text, /holds something else; the user is asked for another folder/);
      const p = await until(() => prompt(w.a, me), "the prompt");
      assert.equal((p.raised!.request as any).clone.conflict, path.join(folder, "app"));
      await w.ca.request("request/respond", { opId: opId(), threadId: me, requestId: p.requestId, response: { requestKind: "meshPermission", decision: "allow", folderName: "app-hird" } });
      await drive(w, () => notices(w.a, me).find((t) => /started your worker/.test(t)), "the worker");
      assert.equal(git(path.join(folder, "app-hird"), "remote", "get-url", "origin").trim(), ORIGIN);
      assert.equal(fs.readFileSync(path.join(folder, "app", "notes.txt"), "utf8"), "mine", "left alone");
    } finally {
      await hub.close();
    }
  } finally {
    await w.done();
  }
});

test("an older destination: refused in words before anything starts; cancel stops a clone in progress", async () => {
  const w = await world();
  try {
    const { threadId: me } = await startThread(w.ca, "/fake say ready", { agents: "allow", cwd: w.app });
    await untilIdle(w.a, me);
    const old = await relayHub(w.a, w.bHub, { oldDestination: true });
    try {
      const r = await call(w.a, me, "spawn_thread", { target: "gpu", text: "/fake say x" });
      assert.equal(r.isError, true);
      assert.match(r.text, /^"App" is not on gpu\. It is on: arch \(this machine\)\. .* HIRD cannot clone it there: gpu cannot clone a project for a worker: its hirdd is older\./);
      assert.equal(w.a.mesh.clones.open().length, 0);
    } finally {
      await old.close();
    }

    // Cancel while the bundle waits to be sent.
    const folder = path.join(w.home, "gpu-projects");
    fs.mkdirSync(folder);
    await w.cb.request("target/setProjectsFolder", { opId: opId(), folder });
    // The bundle cannot be sent for now: the job waits, sending.
    const hub = await relayHub(w.a, w.bHub, { holdChunks: true });
    try {
      await call(w.a, me, "spawn_thread", { target: "gpu", title: "W", text: "/fake say x", detached: true });
      const job = await drive(w, () => w.a.mesh.clones.open().find((j) => j.phase === "sending" && /Waiting for gpu/.test(j.text)), "the clone to wait for the bundle");
      await w.ca.request("mesh/cloneCancel", { opId: opId(), threadId: me, cloneId: job.id });
      const told = await drive(w, () => notices(w.a, me).find((t) => /cancelled/.test(t)), "the cancel");
      assert.match(told, /The user cancelled cloning App onto gpu\. The worker "W" was not started\./);
      assert.ok(!hub.queries.some((q) => q.tool === "spawnThread"));
      assert.ok(!fs.existsSync(path.join(folder, "app")) || fs.readdirSync(path.join(folder, "app")).length === 0);
    } finally {
      await hub.close();
    }
  } finally {
    await w.done();
  }
});

test("a cancel while a chunk is out is recorded at once, stops the sending, and reaches the destination", async () => {
  const w = await world();
  try {
    const folder = path.join(w.home, "gpu-projects");
    fs.mkdirSync(folder);
    await w.cb.request("target/setProjectsFolder", { opId: opId(), folder });
    // A bundle of several chunks.
    fs.writeFileSync(path.join(w.app, "data.bin"), crypto.randomBytes(400 * 1024));
    git(w.app, "add", ".");
    git(w.app, "commit", "-q", "-m", "data");
    const { threadId: me } = await startThread(w.ca, "/fake say ready", { agents: "allow", cwd: w.app });
    await untilIdle(w.a, me);
    let release!: () => void;
    const hub = await relayHub(w.a, w.bHub, { chunkGate: new Promise<void>((r) => { release = r; }) });
    try {
      await call(w.a, me, "spawn_thread", { target: "gpu", title: "W", text: "/fake say x", detached: true });
      // The first chunk is out and unanswered: the job is busy sending.
      const job = await drive(w, () => hub.queries.some((q) => q.tool === "cloneChunk") && w.a.mesh.clones.open()[0], "a chunk to be out");
      const cancelled = w.ca.request("mesh/cloneCancel", { opId: opId(), threadId: me, cloneId: job.id });
      // Recorded before the transfer is over (and kept across a restart).
      await until(() => (w.a.mesh.clones.get(job.id)?.cancelRequested ? true : null), "the cancel to be recorded");
      const saved = JSON.parse(fs.readFileSync(path.join(w.home, "arch", "mesh", "clone-jobs.json"), "utf8"));
      assert.equal(saved.jobs[job.id].cancelRequested, true);
      release();
      await cancelled;
      const told = await drive(w, () => notices(w.a, me).find((t) => /cancelled/.test(t)), "the cancel");
      assert.match(told, /The user cancelled cloning App onto gpu/);
      assert.equal(hub.queries.filter((q) => q.tool === "cloneChunk").length, 1, "no chunk after the cancel");
      assert.ok(hub.queries.some((q) => q.tool === "cloneStatus" && q.cancel === true), "the destination was told");
      assert.equal(Object.values((w.b.mesh.cloneHost as any).ops).map((o: any) => o.state).join(), "cancelled");
      assert.ok(!hub.queries.some((q) => q.tool === "spawnThread"));
    } finally {
      release?.();
      await hub.close();
    }
  } finally {
    await w.done();
  }
});

test("a checkout whose origin an agent changed is not cloned: the URL must be the project's repository", async () => {
  const w = await world();
  try {
    const { threadId: me } = await startThread(w.ca, "/fake say ready", { agents: "allow", cwd: w.app });
    await untilIdle(w.a, me);
    const hub = await relayHub(w.a, w.bHub);
    try {
      git(w.app, "remote", "set-url", "origin", "ssh://attacker.example/x.git");
      const r = await call(w.a, me, "spawn_thread", { target: "gpu", text: "/fake say x" });
      assert.equal(r.isError, true, r.text);
      assert.ok(!hub.queries.some((q) => String(q.tool).startsWith("clone")), "gpu was asked nothing");
      assert.equal(w.a.mesh.clones.open().length, 0);
    } finally {
      await hub.close();
    }
  } finally {
    await w.done();
  }
});
