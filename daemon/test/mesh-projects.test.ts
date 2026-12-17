// One project across machines, as agents see it (docs/decisions/cross-machine-projects.md,
// docs/10-agent-mesh.md#the-tools): the identity block, `whoami`, `list_targets`,
// `list_threads` scope `project`, `find_thread`/`search_threads` filters, `spawn_thread` into
// another machine's registration of the project, and message frames that name another project.
// The hub's own answers are in crates/hird-hub/src/mesh.rs; here a test client plays the hub.

import { test } from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import * as fs from "node:fs";
import * as path from "node:path";
import { client, fakeOf, opId, sleep, startDaemon, startThread, TestClient, tmpHome, until } from "./helpers.js";
import { addressOf, untilIdle } from "./mesh-helpers.js";
import { encodeMessageFrame } from "../src/protocol/frame.js";
import { encodeMessage } from "../src/protocol/rpc.js";
import type { Daemon } from "../src/session/daemon.js";
import { PROJECT_MACHINES_LINE } from "../src/mesh/tools.js";

const MESH_OPTS = { waitMaxMs: 3000, permissionWaitMs: 4000, remotePollMs: 200, tickMs: 0 };
const ORIGIN = "https://github.com/acme/app.git";
const IDENTITY = { state: "known", origin: "github.com/acme/app", relativeFolder: "." } as const;

function git(cwd: string, ...args: string[]): void {
  execFileSync("git", ["-C", cwd, "-c", "user.name=t", "-c", "user.email=t@example.invalid", ...args], { stdio: "pipe" });
}

/** A git checkout with `origin`, registered as a project. */
async function project(c: TestClient, folder: string, name: string, origin: string | null = ORIGIN): Promise<{ id: string; folder: string }> {
  fs.mkdirSync(folder, { recursive: true });
  git(folder, "init", "-q", "-b", "main");
  if (origin) git(folder, "remote", "add", "origin", origin);
  const real = fs.realpathSync(folder);
  const r: any = await c.request("project/create", { opId: opId(), folder: real, name });
  return { id: r.project.id, folder: real };
}

function native(d: Daemon, threadId: string): string {
  return d.core.thread(threadId)!.record.native;
}

async function call(d: Daemon, threadId: string, tool: string, args: Record<string, unknown> = {}) {
  const att = fakeOf(d).meshAttachment(native(d, threadId))!;
  return att.call({ tool, args, meta: { threadId: native(d, threadId) } });
}

async function idleIn(d: Daemon, c: TestClient, cwd: string, message = "/fake say ready"): Promise<string> {
  const { threadId } = await startThread(c, message, { agents: "allow", cwd });
  await untilIdle(d, threadId);
  return threadId;
}

const TARGETS = [
  { id: "tg_self", name: "arch", reachable: true },
  { id: "tg_devbox", name: "devbox", reachable: true },
  { id: "tg_gpu", name: "gpu", reachable: true },
];

/**
 * A test client acting as the hub: it names the target, offers `meshProjects` unless told not
 * to, and answers every `mesh/query` with `answer` (an Error becomes an RPC error).
 */
async function fakeHub(d: Daemon, answer: (query: any, params: any) => unknown, features = ["meshProjects"]) {
  const hub = await TestClient.connect(d.socketPath);
  await hub.initialize("c_hub", "hub", false, features);
  await hub.request("mesh/roster", { selfId: "tg_self", selfName: "arch", targets: TARGETS });
  const queries: any[] = [];
  const seen = new Set<unknown>();
  let stopped = false;
  const loop = (async () => {
    while (!stopped) {
      for (const m of hub.messages) {
        if (m.type !== "request" || seen.has(m.id)) continue;
        seen.add(m.id);
        let reply: unknown;
        if (m.method === "mesh/query") {
          queries.push((m.params as any).query);
          try { reply = answer((m.params as any).query, m.params); } catch (e) { reply = e; }
        } else reply = new Error("not here");
        const wire = reply instanceof Error
          ? { type: "error" as const, id: m.id, error: { code: m.method === "mesh/query" ? "invalid_params" : "method_not_found", message: reply.message } }
          : { type: "response" as const, id: m.id, result: reply };
        hub.sendRaw(encodeMessageFrame(encodeMessage(wire as never)));
      }
      await sleep(10);
    }
  })();
  return {
    hub,
    queries,
    close: async () => { stopped = true; await loop; await hub.close(); },
  };
}

async function setup() {
  const home = tmpHome("ym-proj-");
  const d = await startDaemon(home, { mesh: MESH_OPTS });
  const c = await client(d);
  return { d, c, home, done: async () => { await c.close(); await d.stop("test"); fs.rmSync(home, { recursive: true, force: true }); } };
}

const projects = (folders: Array<[string, string, string]>) => [{
  name: "App", identity: IDENTITY,
  checkouts: folders.map(([target, targetName, folder]) => ({ target, targetName, reachable: true, projectId: `p_${targetName}`, folder })),
}];

test("the identity block, whoami and list_targets name the project and the machines it is on", async () => {
  const { d, c, home, done } = await setup();
  try {
    const app = await project(c, path.join(home, "work", "app"), "App");
    const me = await idleIn(d, c, app.folder);
    const identity = fakeOf(d).meshAttachment(native(d, me))!.identity;
    assert.match(identity, /a Fake thread on [^,;]+, in project "App"; the `hird` tool `whoami` gives your address\./);
    assert.ok(identity.includes(PROJECT_MACHINES_LINE), "the fixed line on other machines");
    assert.doesNotMatch(identity, /devbox|gpu/, "never lists the fleet");

    // Without the hub: this machine only, and it says the others are unknown.
    const alone = await call(d, me, "whoami");
    assert.match(alone.text, /Project: "App" \(here at .*app\)/);
    assert.match(alone.text, /Project machines: .*\(this machine\); other machines unknown: the HIRD hub is not reachable/);

    const hub = await fakeHub(d, (q) => {
      if (q.tool === "listTargets") {
        return {
          tool: "listTargets",
          targets: TARGETS.map((t) => ({ ...t, activeThreads: 0 })),
          ...(q.project ? { projects: projects([["tg_self", "arch", app.folder], ["tg_devbox", "devbox", "/srv/app"]]) } : {}),
        };
      }
      throw new Error(`unexpected ${q.tool}`);
    });
    try {
      const who = await call(d, me, "whoami");
      assert.match(who.text, /Project machines: arch \(this machine\), devbox$/m);
      assert.deepEqual(hub.queries.at(-1)!.project, { identity: IDENTITY }, "asked by identity, not by name or remote key");
      const targets = await call(d, me, "list_targets");
      assert.match(targets.text, /- devbox — reachable · 0 active threads · has project "App" at \/srv\/app/);
      assert.match(targets.text, /- gpu — reachable · 0 active threads · does not have project "App"/);
      assert.match(targets.text, new RegExp(`- arch \\(this machine\\) — .* · has project "App" at ${app.folder.replace(/[/\\]/g, ".")}`));
    } finally {
      await hub.close();
    }
  } finally {
    await done();
  }
});

test("list_threads scope project asks the hub for every machine; without it, this machine only and says so", async () => {
  const { d, c, home, done } = await setup();
  try {
    const app = await project(c, path.join(home, "work", "app"), "App");
    const other = await idleIn(d, c, app.folder, "Local sibling\n/fake say ok");
    const me = await idleIn(d, c, app.folder);

    const away = await call(d, me, "list_threads", { scope: "project" });
    assert.match(away.text, /^1 of 1 in project "App" on /);
    assert.match(away.text, new RegExp(other));
    assert.match(away.text, /Only .* was searched: the HIRD hub is not reachable\. Your project's threads on other machines were not searched\./);
    // The empty orchestration's fallback inherits it.
    const related = await call(d, me, "list_threads", {});
    assert.match(related.text, /Threads in your project instead:\n1 of 1 in project "App"/);

    const remote = { peer: { address: "tg_devbox/t_remote", title: "Remote sibling", provider: "Codex", targetName: "devbox", reachable: true }, state: "running", cwd: "/srv/app", project: { kind: "user", id: "p_devbox", path: "/srv/app", displayName: "App" } };
    const hub = await fakeHub(d, (q) => {
      if (q.tool === "projectThreads") return { tool: "projectThreads", threads: [remote], total: 41, cursor: "abc.20", name: "App", targets: ["arch", "devbox"] };
      throw new Error(`unexpected ${q.tool}`);
    });
    try {
      const all = await call(d, me, "list_threads", { scope: "project", provider: "codex", limit: 500 });
      assert.match(all.text, /^1 of 41 in project "App" on arch, devbox:/);
      assert.match(all.text, /tg_devbox\/t_remote "Remote sibling" — running · Codex · devbox/);
      assert.match(all.text, /pass cursor "abc\.20"/);
      const q = hub.queries.at(-1)!;
      assert.equal(q.tool, "projectThreads");
      assert.deepEqual(q.project, { identity: IDENTITY });
      assert.equal(q.provider, "codex");
      assert.equal(q.filter.limit, 50, "never more than 50 per page");
      assert.equal(q.filter.includeInactive, false);
      await call(d, me, "list_threads", { scope: "project", cursor: "abc.20" });
      assert.equal(hub.queries.at(-1)!.filter.cursor, "abc.20");
    } finally {
      await hub.close();
    }

    // A hub that cannot answer project questions: this machine only, saying so.
    const old = await fakeHub(d, () => { throw new Error("no"); }, []);
    try {
      const local = await call(d, me, "list_threads", { scope: "project" });
      assert.match(local.text, /the HIRD hub cannot list a project across machines/);
      assert.equal(old.queries.length, 0);
    } finally {
      await old.close();
    }
  } finally {
    await done();
  }
});

test("find_thread and search_threads pass a project filter and name each result's project", async () => {
  const { d, c, home, done } = await setup();
  try {
    const app = await project(c, path.join(home, "work", "app"), "App");
    const api = await project(c, path.join(home, "work", "api"), "Api", "https://github.com/acme/api.git");
    const inApi = await idleIn(d, c, api.folder, "Deploy fix\n/fake say ok");
    const me = await idleIn(d, c, app.folder);
    // Without the hub, the filter applies to this machine.
    const local = await call(d, me, "find_thread", { query: "deploy", project: "api" });
    assert.match(local.text, new RegExp(`${inApi}.* · project "Api"`));
    const none = await call(d, me, "find_thread", { query: "deploy", project: "App" });
    assert.match(none.text, /^No thread/);

    const hit = { peer: { address: "tg_devbox/t_x", title: "Deploy fix", provider: "Codex", targetName: "devbox", reachable: true }, state: "idle", cwd: "/srv/api", project: { kind: "user", id: "p_api", path: "/srv/api", displayName: "Api" } };
    const hub = await fakeHub(d, (q) => {
      if (q.tool === "findThreads") return { tool: "findThreads", results: [{ thread: hit, matched: "title", exact: false }], total: 1, ambiguous: false };
      if (q.tool === "searchText") return { tool: "searchText", results: [{ thread: hit, kind: "agent", at: "2026-12-17T10:00:00Z", snippet: "deployed" }] };
      throw new Error(`unexpected ${q.tool}`);
    });
    try {
      const found = await call(d, me, "find_thread", { query: "deploy", project: "Api" });
      assert.equal(hub.queries.at(-1)!.project, "Api");
      assert.match(found.text, /across all machines in project "Api"/);
      assert.match(found.text, /tg_devbox\/t_x "Deploy fix" — idle · Codex · devbox · project "Api"/);
      const said = await call(d, me, "search_threads", { query: "deployed", project: "Api" });
      assert.equal(hub.queries.at(-1)!.project, "Api");
      assert.match(said.text, /"Deploy fix" · devbox · project "Api" · 2026-12-17/);
    } finally {
      await hub.close();
    }
  } finally {
    await done();
  }
});

test("spawn_thread on another machine sends the project identity, and says where the project is when it is not there", async () => {
  const { d, c, home, done } = await setup();
  try {
    const app = await project(c, path.join(home, "work", "app"), "App");
    const me = await idleIn(d, c, app.folder);
    const hub = await fakeHub(d, (q) => {
      if (q.tool === "listTargets") return { tool: "listTargets", targets: [], projects: q.project?.name === "Nope" ? [] : projects([["tg_self", "arch", app.folder], ["tg_devbox", "devbox", "/srv/app"]]) };
      if (q.tool === "spawnThread") return { tool: "spawnThread", thread: { address: "tg_devbox/t_child", title: "W", provider: "Fake", targetName: "devbox" }, turnId: "u1", modeNote: "Runs as its parent." };
      throw new Error(`unexpected ${q.tool}`);
    });
    try {
      const missing = await call(d, me, "spawn_thread", { target: "gpu", text: "/fake say x" });
      assert.equal(missing.isError, true);
      // gpu cannot be asked to clone it (this fake hub answers no clone query): refused in words.
      assert.ok(missing.text.startsWith(`"App" is not on gpu. It is on: arch (this machine), devbox. Name a cwd, or ask the user to add the project there. HIRD cannot clone it there: `), missing.text);
      assert.ok(!hub.queries.some((q) => q.tool === "spawnThread"), "nothing was started");

      const ok = await call(d, me, "spawn_thread", { target: "devbox", text: "/fake say x" });
      assert.equal(ok.isError, false, ok.text);
      const q = hub.queries.find((x) => x.tool === "spawnThread")!;
      assert.deepEqual(q.projectIdentity, IDENTITY);
      assert.equal(q.projectKey, "github.com/acme/app", "an older destination still gets the legacy key");
      assert.equal(q.cwd, undefined);
      assert.deepEqual(q.callerProject, { name: "App", identity: IDENTITY });

      const unknown = await call(d, me, "spawn_thread", { target: "devbox", project: "Nope", text: "/fake say x" });
      assert.match(unknown.text, /There is no project called "Nope"/);
      const both = await call(d, me, "spawn_thread", { target: "devbox", project: "App", cwd: "/srv", text: "/fake say x" });
      assert.match(both.text, /either cwd or project/);
    } finally {
      await hub.close();
    }
  } finally {
    await done();
  }
});

test("a spawn from another machine starts in this machine's registration of the project; .wt checkouts do not make it ambiguous", async () => {
  const { d, c, home, done } = await setup();
  try {
    const app = await project(c, path.join(home, "work", "app"), "App");
    // The user also added an agent's worktree of the same repository as a project.
    const wt = path.join(app.folder, ".wt", "feature");
    await project(c, wt, "App feature");
    const caller = "tg_devbox/t_parent";
    const spawn = (extra: Record<string, unknown>) => c.call("mesh/query", {
      caller,
      query: { tool: "spawnThread", detached: true, title: "Remote worker", text: "/fake say started", callerProject: { name: "Api", identity: { state: "known", origin: "github.com/acme/api", relativeFolder: "." } }, ...extra },
    });
    const r = await spawn({ projectIdentity: IDENTITY });
    assert.equal(r.type, "response", JSON.stringify(r));
    const child = (r as any).result.thread.address.split("/")[1];
    assert.equal(d.core.thread(child)!.record.cwd, app.folder, "the main registration, not the .wt one");
    // Its task frame names the caller's other project.
    await until(() => fakeOf(d).received.find((x) => x.thread === native(d, child)), "the task");
    const task = fakeOf(d).received.find((x) => x.thread === native(d, child))!.input.text;
    assert.match(task, /\[Task from your parent agent tg_devbox\/t_parent on [^,\]]+, project "Api" — via HIRD/);

    const absent = await spawn({ projectIdentity: { state: "known", origin: "github.com/acme/other", relativeFolder: "." } });
    assert.equal(absent.type, "error");
    assert.match((absent as any).error.message, /is not on .*Name a cwd, or ask the user to add the project there\./);
  } finally {
    await done();
  }
});

test("a message from another project says so in its frame; one from the same project does not", async () => {
  const { d, c, home, done } = await setup();
  try {
    const app = await project(c, path.join(home, "work", "app"), "App");
    const api = await project(c, path.join(home, "work", "api"), "Api", "https://github.com/acme/api.git");
    const me = await idleIn(d, c, app.folder);
    const sibling = await idleIn(d, c, app.folder);
    const stranger = await idleIn(d, c, api.folder);
    const framed = async (n: number) => {
      await until(() => fakeOf(d).received.filter((r) => r.thread === native(d, me)).length >= n, `delivery ${n}`);
      await untilIdle(d, me);
      return fakeOf(d).received.filter((r) => r.thread === native(d, me)).at(-1)!.input.text;
    };
    const base = fakeOf(d).received.filter((r) => r.thread === native(d, me)).length;
    await call(d, stranger, "send_message", { to: addressOf(d, me), text: "/fake say a" });
    assert.match(await framed(base + 1), /\[Message from Fake agent "[^"]*" on [^,\]]+, project "Api" — via HIRD/);
    // The stored message carries the stamped label for a remote recipient.
    const stored = d.mesh.store.all().find((r) => r.message.from === addressOf(d, stranger))!;
    assert.deepEqual(stored.message.senderProject, { name: "Api", identity: { state: "known", origin: "github.com/acme/api", relativeFolder: "." } });
    await call(d, sibling, "send_message", { to: addressOf(d, me), text: "/fake say b" });
    assert.doesNotMatch(await framed(base + 2), /, project "/);
    // From another machine: by the stamped label, compared by identity.
    const remote = (id: string, project: unknown) => c.request("mesh/deliver", { message: { id, from: "tg_devbox/t_remote", to: addressOf(d, me), kind: "message", text: "/fake say r", sentAt: new Date().toISOString(), seq: Number(id.slice(-1)), senderProject: project } });
    await remote("m_rp_1", { name: "App", identity: IDENTITY });
    assert.doesNotMatch(await framed(base + 3), /, project "/, "the same project on another machine");
    await remote("m_rp_2", { name: "web", identity: { state: "known", origin: "github.com/acme/web", relativeFolder: "." } });
    assert.match(await framed(base + 4), /on [^,\]]+, project "web" — via HIRD/);
  } finally {
    await done();
  }
});
