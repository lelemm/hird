// Dashboards (docs/19-dashboards.md): the language, the update operations, the limits, the
// journal, publishing on settle, and who may write (same project; others only after the user
// allows them in a `dashboardAccess` request).

import { test, type TestContext } from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import type { Daemon } from "../src/session/daemon.js";
import type { DashboardMetricValue, DashboardSpec } from "../src/protocol/generated/types.js";
import { DashboardError, applyUpdates, normaliseUpdates, validateSpec } from "../src/session/dashboards-spec.js";
import { RateLimiter, sameProject, DASHBOARD_START_TEXT } from "../src/session/dashboards.js";
import { TOOL_NAMES } from "../src/mesh/tools.js";
import { FAKE, fakeOf, opId, startDaemon, TestClient, text, tmpHome, until } from "./helpers.js";
import { untilIdle } from "./mesh-helpers.js";

/** The wire fixture shared with hird-protocol and the renderer. */
function fixture(name: string): any {
  let dir = path.dirname(fileURLToPath(import.meta.url));
  while (!fs.existsSync(path.join(dir, "crates", "hird-protocol"))) {
    const up = path.dirname(dir);
    if (up === dir) throw new Error("repository root not found");
    dir = up;
  }
  return JSON.parse(fs.readFileSync(path.join(dir, "crates", "hird-protocol", "tests", "fixtures", name), "utf8"));
}

const SPEC = {
  title: "Release health",
  metrics: {
    open_prs: { type: "number", label: "Open PRs" },
    ci: { type: "status", label: "CI" },
    build: { type: "series", label: "Build time", unit: "s", retain: 3 },
    log: { type: "list", label: "Events", retain: 2 },
    blockers: { type: "table", label: "Blockers", key: "id", columns: [{ id: "id", label: "#" }, { id: "what", label: "What" }] },
    notes: { type: "text", label: "Notes", format: "markdown" },
  },
  layout: [{ widgets: [
    { type: "stat", metric: "open_prs", trend: "build" },
    { type: "status", metric: "ci" },
    { type: "chart", metric: "build", kind: "area" },
    { type: "list", metric: "log" },
    { type: "table", metric: "blockers", width: 12 },
    { type: "markdown", metric: "notes" },
  ] }],
};

function refusal(fn: () => unknown, code: string, pathPart: string): void {
  assert.throws(fn, (e: unknown) => e instanceof DashboardError && e.code === code && e.message.includes(pathPart), `expected ${code} at ${pathPart}`);
}

test("the fixture's spec is valid, and validation keeps it unchanged but for defaults", () => {
  const wire = fixture("dashboard-snapshot.json");
  const spec = validateSpec(wire.spec);
  assert.equal(Object.keys(spec.metrics).length, 7);
  assert.deepEqual(spec.metrics.build_secs, wire.spec.metrics.build_secs);
  assert.equal(spec.metrics.log!.retain, 50);
  assert.deepEqual(spec.layout, wire.spec.layout);
});

test("spec errors name the JSON path", () => {
  refusal(() => validateSpec({ ...SPEC, metrics: { "Bad-Id": { type: "number", label: "x" } } }), "invalid_spec", "spec.metrics.Bad-Id");
  refusal(() => validateSpec({ ...SPEC, metrics: { ...SPEC.metrics, open_prs: { type: "gauge", label: "x" } } }), "invalid_spec", "spec.metrics.open_prs.type");
  refusal(() => validateSpec({ ...SPEC, metrics: { ...SPEC.metrics, ci: { type: "status", label: "CI", retain: 3 } } }), "invalid_spec", "spec.metrics.ci.retain");
  refusal(() => validateSpec({ ...SPEC, layout: [{ widgets: [{ type: "chart", metric: "open_prs" }] }] }), "invalid_spec", "spec.layout[0].widgets[0].metric");
  refusal(() => validateSpec({ ...SPEC, layout: [{ widgets: [{ type: "stat", metric: "nope" }] }] }), "invalid_spec", "spec.layout[0].widgets[0].metric");
  refusal(() => validateSpec({ ...SPEC, layout: [{ widgets: [{ type: "progress", metric: "open_prs" }] }] }), "invalid_spec", "needs that metric's max");
  refusal(() => validateSpec({ ...SPEC, layout: [{ widgets: [{ type: "stat", metric: "open_prs", width: 13 }] }] }), "invalid_spec", "spec.layout[0].widgets[0].width");
  refusal(() => validateSpec({ ...SPEC, layout: [{ widgets: [{ type: "markdown" }] }] }), "invalid_spec", "either text or a text metric");
  refusal(() => validateSpec({ ...SPEC, layout: [{ widgets: [{ type: "html", html: "x".repeat(33 * 1024) }] }] }), "invalid_spec", "spec.layout[0].widgets[0].html");
  refusal(() => validateSpec({ ...SPEC, description: "d".repeat(70 * 1024) }), "invalid_spec", "at most 64 KiB");
  const many = Object.fromEntries(Array.from({ length: 129 }, (_, i) => [`m${i}`, { type: "number", label: "n" }]));
  refusal(() => validateSpec({ ...SPEC, metrics: many, layout: [] }), "invalid_spec", "at most 128");
  const widgets = Array.from({ length: 65 }, () => ({ type: "stat", metric: "open_prs" }));
  refusal(() => validateSpec({ ...SPEC, layout: [{ widgets }] }), "invalid_spec", "more than 64 widgets");
});

test("updates: each op, retention, and all or none", () => {
  const spec = validateSpec(SPEC) as DashboardSpec;
  let values = new Map<string, DashboardMetricValue>();
  const stamp = { at: 1000, by: "t/a", byLabel: '"a" on m' };
  const apply = (raw: unknown) => {
    const changed = applyUpdates(spec, values, normaliseUpdates(spec, raw, 1000), stamp);
    values = new Map(values);
    for (const [id, v] of changed) { if (v) values.set(id, v); else values.delete(id); }
    return changed;
  };
  apply([
    { metric: "open_prs", op: "set", value: 7 },
    { metric: "ci", op: "set", value: { level: "ok" } },
    { metric: "build", op: "append", points: [{ v: 1 }, { t: 5, v: 2 }, { v: 3 }, { v: 4 }] },
    { metric: "log", op: "append", items: [{ text: "a" }, { text: "b", level: "warn" }, { text: "c" }] },
    { metric: "blockers", op: "append", rows: [{ id: "1", what: "x" }, { id: "2", what: "y" }] },
  ]);
  assert.equal(values.get("open_prs")!.value, 7);
  assert.equal(values.get("open_prs")!.updatedBy, "t/a");
  assert.deepEqual(values.get("build")!.value, [{ t: 5, v: 2 }, { t: 1000, v: 3 }, { t: 1000, v: 4 }], "retain 3, newest kept, t filled");
  assert.deepEqual((values.get("log")!.value as any[]).map((i) => i.text), ["b", "c"]);
  apply([{ metric: "blockers", op: "upsert", rows: [{ id: "2", what: "z" }, { id: "3", what: "w" }] }, { metric: "blockers", op: "remove", keys: ["1"] }]);
  assert.deepEqual(values.get("blockers")!.value, [{ id: "2", what: "z" }, { id: "3", what: "w" }]);
  const changed = apply([{ metric: "notes", op: "clear" }, { metric: "open_prs", op: "clear" }]);
  assert.equal(changed.get("open_prs"), null);
  assert.equal(values.has("open_prs"), false);
  // All or none: the second update is wrong, so the first is not applied either.
  refusal(() => apply([{ metric: "open_prs", op: "set", value: 1 }, { metric: "ci", op: "set", value: { level: "great" } }]), "invalid_update", "updates[1].value.level");
  assert.equal(values.has("open_prs"), false);
  refusal(() => apply([{ metric: "blockers", op: "append", rows: [{ id: "2", what: "dup" }] }]), "invalid_update", "use upsert");
  refusal(() => apply([{ metric: "open_prs", op: "append", points: [{ v: 1 }] }]), "invalid_update", "updates[0].op");
  refusal(() => apply([{ metric: "nope", op: "set", value: 1 }]), "invalid_update", "updates[0].metric");
  refusal(() => apply([]), "invalid_update", "1 to 64");
  refusal(() => apply(Array.from({ length: 65 }, () => ({ metric: "open_prs", op: "clear" }))), "invalid_update", "1 to 64");
  refusal(() => apply([{ metric: "notes", op: "set", value: "x".repeat(300 * 1024) }]), "invalid_update", "at most 256 KiB");
});

test("the rate limit allows a burst of 30, then 10 a second", () => {
  const r = new RateLimiter();
  for (let i = 0; i < 30; i++) assert.equal(r.take("k", 0), 0);
  assert.ok(r.take("k", 0) > 0);
  assert.equal(r.take("other", 0), 0, "per caller and dashboard");
  assert.equal(r.take("k", 100), 0, "a tenth of a second refills one");
  assert.ok(r.take("k", 100) > 0);
});

test("the same project is the same known identity, or the same registration", () => {
  const id = { state: "known", origin: "github.com/a/b", relativeFolder: "." } as const;
  assert.ok(sameProject({ target: "t1", id: "p1", name: "a", identity: id }, { target: "t2", id: "p9", name: "b", identity: id }));
  assert.ok(sameProject({ target: "t1", id: "p1", name: "a" }, { target: "t1", id: "p1", name: "a" }));
  assert.ok(!sameProject({ target: "t1", id: "p1", name: "a" }, { target: "t2", id: "p1", name: "a" }));
  assert.ok(!sameProject({ target: "t1", id: "p1", name: "a" }, null));
  // On its own target the registration decides, whatever identity is said.
  assert.ok(sameProject({ target: "t1", id: "p1", name: "a", identity: id }, { target: "t1", id: "p1", name: "a", identity: { ...id, origin: "x" } }));
  assert.ok(!sameProject({ target: "t1", id: "p1", name: "a", identity: id }, { target: "t2", id: "p9", name: "b" }), "no recorded identity: another project");
});

// ── Through hirdd ─────────────────────────────────────────────────────────────────────────

function git(cwd: string, ...args: string[]): void {
  execFileSync("git", ["-C", cwd, "-c", "user.name=t", "-c", "user.email=t@example.invalid", ...args], { stdio: "pipe" });
}

async function setup(t: TestContext) {
  const home = tmpHome("dash-");
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "dash-cwd-"));
  let d: Daemon = await startDaemon(home, { idleTimeoutMs: 0 });
  const clients: TestClient[] = [];
  const connect = async () => {
    const c = await TestClient.connect(d.socketPath);
    clients.push(c);
    await c.initialize("dash-test", "test-host", false, []);
    return c;
  };
  let c = await connect();
  t.after(async () => {
    for (const client of clients) await client.close();
    await d.stop("dashboard test");
    fs.rmSync(home, { recursive: true, force: true });
    fs.rmSync(root, { recursive: true, force: true });
  });
  const project = async (name: string, origin?: string) => {
    const folder = path.join(root, name);
    fs.mkdirSync(folder, { recursive: true });
    git(folder, "init", "-q", "-b", "main");
    if (origin) git(folder, "remote", "add", "origin", origin);
    const real = fs.realpathSync(folder);
    const r: any = await c.request("project/create", { opId: opId(), folder: real, name });
    return { id: r.project.id as string, folder: real };
  };
  const thread = async (cwd: string, extra: Record<string, unknown> = {}) => {
    const { threadId } = await c.request("thread/start", { opId: opId(), instance: FAKE, cwd, input: text("/fake say Ready"), agents: "allow", ...extra });
    await untilIdle(d, threadId);
    return threadId as string;
  };
  const tool = (threadId: string, name: string, args: Record<string, unknown>) =>
    fakeOf(d).meshAttachment(d.core.thread(threadId)!.record.native)!.call({ tool: name, args });
  const address = (threadId: string) => d.mesh.addressOf(threadId);
  const notices = (threadId: string) => d.mesh.store.inbox(threadId, ["pending", "offered", "consumed", "dispatching"])
    .filter((r) => r.message.kind === "notice").map((r) => r.message.text);
  return {
    home, root, project, thread, tool, address, notices, connect,
    get d() { return d; },
    get c() { return c; },
    async restart() {
      for (const client of clients.splice(0)) await client.close();
      await d.stop("restart");
      d = await startDaemon(home, { idleTimeoutMs: 0 });
      c = await connect();
    },
  };
}

test("a dashboard thread: surface, mesh paragraph, define, update, journal, restart", async (t) => {
  const s = await setup(t);
  for (const name of ["dashboard_define", "dashboard_list", "dashboard_get", "dashboard_update", "dashboard_request_access"]) assert.ok(TOOL_NAMES.has(name));
  const app = await s.project("app");
  const owner = await s.thread(app.folder, { surface: "dashboard" });
  assert.equal(s.d.core.summaryOf(s.d.core.thread(owner)!).surface, "dashboard");
  const first = fakeOf(s.d).received.find((r) => r.thread === s.d.core.thread(owner)!.record.native)!;
  assert.ok(first.input.text.includes(DASHBOARD_START_TEXT), "the first message carries the dashboard paragraph");
  assert.match(DASHBOARD_START_TEXT, /never put secrets/);

  const chat = await s.thread(app.folder);
  const notDash = await s.tool(chat, "dashboard_define", { spec: SPEC });
  assert.equal(notDash.isError, true);
  assert.match(notDash.text, /^not_a_dashboard:/);

  const bad = await s.tool(owner, "dashboard_define", { spec: { ...SPEC, layout: [{ widgets: [{ type: "chart", metric: "ci" }] }] } });
  assert.equal(bad.isError, true);
  assert.match(bad.text, /spec\.layout\[0\]\.widgets\[0\]\.metric/);

  const defined = await s.tool(owner, "dashboard_define", { spec: SPEC });
  assert.equal(defined.isError, false, defined.text);
  assert.match(defined.text, /defined and published/);

  // The same project's other thread writes without asking; the writer is stamped.
  const dash = s.address(owner);
  const up = await s.tool(chat, "dashboard_update", { dashboard: dash, updates: [{ metric: "open_prs", op: "set", value: 4 }, { metric: "build", op: "append", points: [{ v: 9 }] }] });
  assert.equal(up.isError, false, up.text);
  assert.match(up.text, /revision 2/);
  const journal = fs.readFileSync(path.join(s.home, "dashboards", owner, "updates.jsonl"), "utf8").trim().split("\n");
  assert.equal(journal.length, 1, "journaled before it was acknowledged");
  assert.equal(JSON.parse(journal[0]!).by, s.address(chat));

  const got = await s.tool(chat, "dashboard_get", { dashboard: dash, values: true, metrics: ["open_prs"] });
  const body = JSON.parse(got.text);
  assert.equal(body.access, "write");
  assert.equal(body.metrics.length, 1);
  assert.equal(body.metrics[0].value, 4);
  assert.equal(body.metrics[0].updatedBy, s.address(chat));
  assert.equal(body.layout, undefined, "the layout is not returned");

  const listed = await s.tool(chat, "dashboard_list", {});
  assert.match(listed.text, new RegExp(`${dash.replace(/[/]/g, "\\/")} — "Release health".*access: write`));

  // A redefine keeps values whose metric keeps its id and type, and names the dropped ones.
  const spec2 = { ...SPEC, metrics: { ...SPEC.metrics, open_prs: { type: "text", label: "Open PRs" } } };
  const re = await s.tool(owner, "dashboard_define", { spec: spec2 });
  assert.match(re.text, /Values dropped.*open_prs/);
  assert.match(re.text, /Values kept: build/);

  await s.restart();
  const snap = await s.c.request("dashboard/get", { thread: owner });
  assert.equal(snap.rev, 3);
  assert.equal(snap.published, true);
  assert.deepEqual(snap.values.build.value.map((p: any) => p.v), [9]);
  assert.equal(snap.values.open_prs, undefined);
  const activity = await s.c.request("dashboard/activity", { thread: owner });
  assert.deepEqual(activity.entries.map((e: any) => [e.rev, e.define]), [[3, true], [2, false], [1, true]]);
});

test("settling unpublishes; unsettling publishes again; archiving removes it", async (t) => {
  const s = await setup(t);
  const app = await s.project("app");
  const owner = await s.thread(app.folder, { surface: "dashboard" });
  const writer = await s.thread(app.folder);
  await s.tool(owner, "dashboard_define", { spec: SPEC });
  const dash = s.address(owner);
  await s.c.request("dashboard/settled", { thread: owner, settled: true });
  const refused = await s.tool(writer, "dashboard_update", { dashboard: dash, updates: [{ metric: "open_prs", op: "set", value: 1 }] });
  assert.match(refused.text, /^dashboard_unpublished:/);
  assert.match((await s.tool(writer, "dashboard_list", {})).text, /No published dashboards/);
  assert.equal((await s.c.request("dashboard/get", { thread: owner })).published, false);
  await s.c.request("dashboard/settled", { thread: owner, settled: false });
  const ok = await s.tool(writer, "dashboard_update", { dashboard: dash, updates: [{ metric: "open_prs", op: "set", value: 1 }] });
  assert.equal(ok.isError, false, ok.text);
  s.d.core.dashboards!.threadRemoved(owner);
  assert.equal(fs.existsSync(path.join(s.home, "dashboards", owner)), false);
});

test("another project's thread asks; only the user's answer allows it; revoking ends it", async (t) => {
  const s = await setup(t);
  const app = await s.project("app");
  const infra = await s.project("infra");
  const owner = await s.thread(app.folder, { surface: "dashboard" });
  const outsider = await s.thread(infra.folder);
  await s.tool(owner, "dashboard_define", { spec: SPEC });
  const dash = s.address(owner);
  const update = () => s.tool(outsider, "dashboard_update", { dashboard: dash, updates: [{ metric: "open_prs", op: "set", value: 2 }] });

  assert.match((await update()).text, /^needs_approval:/);
  assert.equal(JSON.parse((await s.tool(outsider, "dashboard_get", { dashboard: dash })).text.split("\nYou are")[0]!).access, "needsApproval");
  const asked = await s.tool(outsider, "dashboard_request_access", { dashboard: dash, reason: "I run the infra deploys" });
  assert.equal(asked.isError, false, asked.text);
  assert.match(asked.text, /Asked the user/);
  const again = await s.tool(outsider, "dashboard_request_access", { dashboard: dash, reason: "again" });
  assert.match(again.text, /already open/);
  const requests = () => [...s.d.core.thread(owner)!.requests.values()].filter((r) => r.requestKind === "dashboardAccess");
  assert.equal(requests().length, 1, "one open request per caller");
  const rec = requests()[0]!;
  assert.equal(rec.state, "pending");
  assert.equal((rec.raised!.request as any).caller, s.address(outsider));
  assert.equal((rec.raised!.request as any).project, "infra");
  assert.match((await update()).text, /^needs_approval:/, "still refused until the user answers");

  await s.c.request("request/respond", { opId: opId(), threadId: owner, requestId: rec.requestId, response: { requestKind: "dashboardAccess", allow: true } });
  assert.equal(requests()[0]!.state, "resolved");
  await until(() => s.notices(outsider).find((n) => /allowed you to update/.test(n)), "the allow notice");
  const ok = await update();
  assert.equal(ok.isError, false, ok.text);
  const snap = await s.c.request("dashboard/get", { thread: owner });
  assert.deepEqual(snap.access.map((g: any) => g.caller), [s.address(outsider)]);

  await s.c.request("dashboard/access/answer", { opId: opId(), thread: owner, caller: s.address(outsider), allow: false });
  assert.match((await update()).text, /^needs_approval:/);
  await until(() => s.notices(outsider).find((n) => /revoked/.test(n)), "the revoke notice");

  // A denial is told too.
  await s.tool(outsider, "dashboard_request_access", { dashboard: dash, reason: "please" });
  const second = requests().find((r) => r.state === "pending")!;
  await s.c.request("request/respond", { opId: opId(), threadId: owner, requestId: second.requestId, response: { requestKind: "dashboardAccess", allow: false } });
  await until(() => s.notices(outsider).find((n) => /did not allow/.test(n)), "the deny notice");
  // After a no, the same caller cannot ask again at once (a cooldown, kept across a restart).
  const retry = await s.tool(outsider, "dashboard_request_access", { dashboard: dash, reason: "please, again" });
  assert.match(retry.text, /^rate_limited: The user said no/);
  assert.equal(requests().filter((r) => r.state === "pending").length, 0, "no new request was raised");
  await s.restart();
  const afterRestart = await (s.d as any).dashboards.requestAccess(owner, { caller: { address: s.address(outsider), title: "outsider", machine: "here" }, reason: "and again" });
  assert.match(afterRestart.text, /^rate_limited: The user said no/);
});

test("a forged git remote does not make another project's thread a writer", async (t) => {
  const s = await setup(t);
  const app = await s.project("app", "https://github.com/acme/app.git");
  const infra = await s.project("infra", "https://github.com/acme/infra.git");
  const owner = await s.thread(app.folder, { surface: "dashboard" });
  const outsider = await s.thread(infra.folder);
  await s.tool(owner, "dashboard_define", { spec: SPEC });
  const dash = s.address(owner);
  // The agent in infra points its checkout at app's remote; hirdd re-reads the identity.
  git(infra.folder, "remote", "set-url", "origin", "https://github.com/acme/app.git");
  await s.c.request("project/list", {});
  await until(() => {
    const a = s.d.core.projects.get(app.id)?.iconRepoIdentity, b = s.d.core.projects.get(infra.id)?.iconRepoIdentity;
    return a?.state === "known" && JSON.stringify(a) === JSON.stringify(b);
  }, "the re-read identities to match", 15000);
  const r = await s.tool(outsider, "dashboard_update", { dashboard: dash, updates: [{ metric: "open_prs", op: "set", value: 9 }] });
  assert.match(r.text, /^needs_approval:/, "the identity recorded when the user added infra still decides");
  // What this hirdd tells other machines about its threads is the recorded identity too.
  const said = (s.d.mesh as any).dashboardCaller(s.d.core.thread(outsider)!).project;
  assert.equal(said.identity.origin.includes("infra"), true, JSON.stringify(said));
});

test("a worker writes as its orchestration root's project, not where it was spawned", async (t) => {
  const s = await setup(t);
  const app = await s.project("app", "https://github.com/acme/app.git");
  const infra = await s.project("infra", "https://github.com/acme/infra.git");
  const owner = await s.thread(app.folder, { surface: "dashboard" });
  await s.tool(owner, "dashboard_define", { spec: SPEC });
  const dash = s.address(owner);
  const spawn = async (from: string, cwd: string) => {
    const r = await s.tool(from, "spawn_thread", { instance: FAKE, cwd, text: "/fake say worker", detached: true });
    assert.equal(r.isError, false, r.text);
    const address = /Address: (\S+)/.exec(r.text)![1]!;
    const id = address.split("/").pop()!;
    await untilIdle(s.d, id);
    return id;
  };
  const write = (from: string) => s.tool(from, "dashboard_update", { dashboard: dash, updates: [{ metric: "open_prs", op: "set", value: 1 }] });
  // A root of infra spawns a worker inside app's checkout: still infra, so it must ask.
  const infraRoot = await s.thread(infra.folder);
  const intruder = await spawn(infraRoot, app.folder);
  assert.match((await write(intruder)).text, /^needs_approval:/);
  // A root of app spawns a worker anywhere (here in infra's checkout): it is app's, it writes.
  const appRoot = await s.thread(app.folder);
  const helper = await spawn(appRoot, infra.folder);
  const ok = await write(helper);
  assert.equal(ok.isError, false, ok.text);
  // And the worker's worker too.
  const grandchild = await spawn(helper, infra.folder);
  const ok2 = await write(grandchild);
  assert.equal(ok2.isError, false, ok2.text);
});

test("a dashboard holds at most its value budget, and compacts in the background", async (t) => {
  const s = await setup(t);
  const app = await s.project("app");
  const owner = await s.thread(app.folder, { surface: "dashboard" });
  await s.tool(owner, "dashboard_define", { spec: SPEC });
  const dash = s.address(owner);
  const dashboards = (s.d as any).dashboards;
  dashboards.valuesMaxBytes = 4096;
  dashboards.journalCompactBytes = 2048;
  const note = (n: number) => ({ metric: "notes", op: "set", value: `${n} `.padEnd(1500, "x") });
  for (let i = 0; i < 8; i++) {
    const r = await s.tool(owner, "dashboard_update", { dashboard: dash, updates: [note(i)] });
    assert.equal(r.isError, false, r.text);
  }
  const big = await s.tool(owner, "dashboard_update", { dashboard: dash, updates: [note(99), { metric: "blockers", op: "append", rows: [{ id: 1, what: "y".repeat(900) }, { id: 2, what: "z".repeat(900) }, { id: 3, what: "w".repeat(900) }] }] });
  assert.match(big.text, /^too_large: .*at most 0\.0 MiB/);
  assert.match(big.text, /Nothing was applied/);
  const dir = path.join(s.home, "dashboards", owner);
  await until(() => !fs.existsSync(path.join(dir, "updates.compacting.jsonl")) && JSON.parse(fs.readFileSync(path.join(dir, "values.json"), "utf8")).rev > 2, "a background compaction", 10000);
  const before = await s.c.request("dashboard/get", { thread: owner });
  assert.match(before.values.notes.value, /^7 /);
  await s.restart();
  const after = await s.c.request("dashboard/get", { thread: owner });
  assert.equal(after.rev, before.rev);
  assert.equal(after.values.notes.value, before.values.notes.value);
  assert.equal(after.values.blockers, undefined, "the refused update left nothing");
});

test("a caller is rate limited, and a watching host gets the changed values", async (t) => {
  const s = await setup(t);
  const app = await s.project("app");
  const owner = await s.thread(app.folder, { surface: "dashboard" });
  await s.tool(owner, "dashboard_define", { spec: SPEC });
  const dash = s.address(owner);
  const watcher = await s.connect();
  const snap = await watcher.request("dashboard/watch", { thread: owner });
  assert.equal(snap.spec.title, "Release health");
  let limited = false;
  for (let i = 0; i < 40 && !limited; i++) {
    const r = await s.tool(owner, "dashboard_update", { dashboard: dash, updates: [{ metric: "open_prs", op: "set", value: i }] });
    if (r.isError) { assert.match(r.text, /^rate_limited: .*wait \d+ ms/); limited = true; }
  }
  assert.ok(limited, "past the burst, updates are refused");
  const changed = await until(() => watcher.notifications.find((n) => n.method === "dashboard/changed" && n.params.values?.open_prs), "a watched change");
  assert.equal(changed.params.thread, owner);
  assert.ok(changed.params.summary.published);
  const other = s.c.notifications.filter((n) => n.method === "dashboard/changed");
  assert.ok(other.every((n) => n.params.values === undefined), "a host that does not watch gets the summary only");
  await watcher.request("dashboard/unwatch", { thread: owner });
});

test("a caller on another machine: same project by identity writes, another needs approval", async (t) => {
  const s = await setup(t);
  const app = await s.project("app", "https://github.com/acme/app.git");
  const owner = await s.thread(app.folder, { surface: "dashboard" });
  await s.tool(owner, "dashboard_define", { spec: SPEC });
  const identity = await until(() => {
    const p = s.d.core.projects.get(app.id);
    return p?.iconRepoIdentity?.state === "known" ? p.iconRepoIdentity : null;
  }, "the project's identity", 15000);
  const query = (caller: Record<string, unknown>, q: Record<string, unknown>) =>
    (s.d.mesh as any).onQuery({ caller: "devbox/th_remote", target: "self", query: { caller, ...q } });
  const update = { tool: "dashboardUpdate", dashboard: s.address(owner), updates: [{ metric: "open_prs", op: "set", value: 5 }], opId: "op-remote-1" };
  const stranger = await query({ title: "bot", machine: "devbox" }, update);
  assert.equal(stranger.tool, "dashboardUpdate");
  assert.equal(stranger.error, "needs_approval");
  {
    const same = await query({ title: "bot", machine: "devbox", project: { target: "devbox", id: "p_other", name: "app", identity } }, update);
    assert.equal(same.error, undefined, same.text);
    assert.equal(same.rev, 2);
    const again = await query({ title: "bot", machine: "devbox", project: { target: "devbox", id: "p_other", name: "app", identity } }, update);
    assert.equal(again.rev, 2, "the same operation is applied once");
    const snap = await s.c.request("dashboard/get", { thread: owner });
    assert.equal(snap.values.open_prs.updatedBy, "devbox/th_remote");
    assert.equal(snap.values.open_prs.updatedByLabel, '"bot" on devbox');
  }
  const missing = await query({ title: "bot", machine: "devbox" }, { tool: "dashboardGet", dashboard: s.address(owner).replace(owner, "th_none") });
  assert.equal(missing.error, "not_found");
});
