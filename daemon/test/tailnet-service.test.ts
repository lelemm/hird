import { test } from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import type { RunResult } from "../src/util/exec.js";
import { buildNumber, buildToRun, installedBuilds } from "../src/tailnet/builds.js";
import { TailnetListener, readHubs, readListenState, selfUpdateDue, writeListenState } from "../src/tailnet/listener.js";
import {
  TailnetService, handOverWindows, launchAgentPlist, launcherPath, launcherScript, parseLauncher, parseRegQuery, parseRunLine,
  selfStatus, unitFile, windowsRunLine, type ServiceDeps,
} from "../src/tailnet/service.js";
import { TestClient, startDaemon, tmpHome } from "./helpers.js";

const HUB = { node: "nHUB1CNTRL", name: "hub-pc", secret: "a1".repeat(32) };
const HUB2 = { node: "nHUB2CNTRL", name: "laptop", secret: "b2".repeat(32) };
const ok = (stdout = ""): RunResult => ({ code: 0, stdout, stderr: "" });
const fail = (stderr = "failed", code = 1): RunResult => ({ code, stdout: "", stderr });

function statusJson(state = "Running"): string {
  return JSON.stringify({ BackendState: state, Self: { ID: "nSELF", DNSName: "box.tail1234.ts.net.", UserID: 1, TailscaleIPs: ["100.64.0.2"] }, User: { "1": { LoginName: "me@github" } } });
}

interface Fake {
  deps: ServiceDeps;
  calls: string[][];
  spawned: Array<{ program: string; args: string[] }>;
  deferred: Array<() => Promise<void>>;
  root: string;
  responses: Map<string, RunResult>;
}

/** A service on a temporary home and config folder, with every external program faked. */
function fake(over: Partial<ServiceDeps> = {}, responses: Record<string, RunResult> = {}): Fake {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "hirdd-tsvc-"));
  const homeDir = path.join(root, "user");
  const home = path.join(homeDir, ".hird");
  fs.mkdirSync(home, { recursive: true });
  const runtime = path.join(root, "node");
  fs.writeFileSync(runtime, "#!/bin/sh\n", { mode: 0o755 });
  const f: Fake = { deps: undefined as unknown as ServiceDeps, calls: [], spawned: [], deferred: [], root, responses: new Map(Object.entries(responses)) };
  const defaults: Record<string, RunResult> = {
    "systemctl --user show-environment": ok("HOME=/x\n"),
    "loginctl show-user me -p Linger": ok("Linger=yes\n"),
  };
  f.deps = {
    home,
    env: { HIRD_LISTEN_UNIT: "hird-listen-test", XDG_CONFIG_HOME: path.join(root, "config"), SystemRoot: "C:\\Windows" },
    platform: "linux",
    inWsl: false,
    homeDir,
    user: "me",
    uid: 1000,
    runtime,
    bundle: path.join(home, "daemon", "0.1.0+10", "hirdd.mjs"),
    build: "0.1.0+10",
    tailscale: async (args) => { f.calls.push(["tailscale", ...args]); return ok(statusJson()); },
    run: async (program, args) => {
      const name = path.win32.basename(program);
      const key = [name, ...args].join(" ");
      f.calls.push([name, ...args]);
      return f.responses.get(key) ?? defaults[key] ?? ok();
    },
    spawnDetached: async (program, args) => { f.spawned.push({ program, args }); return 4242; },
    alive: (pid) => pid === process.pid || pid === 4242,
    sleep: async () => {},
    defer: (fn) => { f.deferred.push(fn); },
    listenWaitMs: 0,
    log: () => {},
    ...over,
  };
  installBuild(home, "0.1.0+10");
  return f;
}

function installBuild(home: string, build: string): string {
  const file = path.join(home, "daemon", build, "hirdd.mjs");
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, "// hirdd\n");
  return file;
}

function bound(home: string, pid = process.pid): void {
  writeListenState(home, { pid, build: "0.1.0+10", addresses: ["100.64.0.2:47381"], atMs: Date.now() });
}

const cmd = (c: string[]) => c.join(" ");

// ---------------------------------------------------------------------------------------------

test("tailscale status: node and MagicDNS name, or what is missing", () => {
  assert.deepEqual(selfStatus(ok(statusJson()), "linux", false), { ok: true, node: "nSELF", host: "box.tail1234.ts.net" });
  const notInstalled = selfStatus({ code: null, stdout: "", stderr: "", failure: "ENOENT" }, "linux", false);
  assert.ok(!notInstalled.ok && notInstalled.need.kind === "tailscale" && /not installed/.test(notInstalled.need.message));
  const login = selfStatus(ok(statusJson("NeedsLogin")), "linux", false);
  assert.ok(!login.ok && /not signed in/.test(login.need.message) && login.need.command === "sudo tailscale up");
  const winLogin = selfStatus(ok(statusJson("NeedsLogin")), "win32", false);
  assert.ok(!winLogin.ok && winLogin.need.command === "tailscale up");
  const stopped = selfStatus(fail("connection refused"), "linux", false);
  assert.ok(!stopped.ok && /not running/.test(stopped.need.message));
  const wsl = selfStatus({ code: null, stdout: "", stderr: "", failure: "no Tailscale node in this distro" }, "linux", true);
  assert.ok(!wsl.ok && /WSL distro/.test(wsl.need.message));
});

test("builds: the highest numbered build runs; a development build runs itself", () => {
  assert.equal(buildNumber("0.1.0+1051"), 1051);
  assert.equal(buildNumber("0.1.0+1051-dirty"), 1051);
  assert.equal(buildNumber("0.1.0+dev"), undefined);
  assert.equal(buildToRun(["0.1.0+5", "0.1.0+12", "0.2.0+dev"], "0.1.0+10"), "0.1.0+12");
  assert.equal(buildToRun(["0.1.0+5"], "0.1.0+10"), "0.1.0+10");
  assert.equal(buildToRun(["0.1.0+50"], "0.1.0+dev"), "0.1.0+dev");
  const home = tmpHome("hirdd-builds-");
  installBuild(home, "0.1.0+3");
  installBuild(home, ".tmp.1");
  fs.mkdirSync(path.join(home, "daemon", "0.1.0+9"), { recursive: true }); // no bundle
  assert.deepEqual(installedBuilds(home), ["0.1.0+3"]);
});

test("the launcher runs the newest installed hirdd with the enrolling runtime", { skip: process.platform === "win32" }, () => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "hirdd-launch-"));
  const home = path.join(root, "h o'me");
  const runtime = path.join(root, "fake node");
  fs.writeFileSync(runtime, "#!/bin/sh\necho \"HIRD_HOME=$HIRD_HOME\"\nfor a in \"$@\"; do echo \"$a\"; done\n", { mode: 0o755 });
  const own = installBuild(home, "0.1.0+10");
  installBuild(home, "0.1.0+9");
  installBuild(home, "0.1.0+12");
  installBuild(home, "0.1.0+dev-x");
  const exec = (script: string) => {
    const file = path.join(root, "launcher");
    fs.writeFileSync(file, script, { mode: 0o700 });
    return execFileSync("sh", [file], { encoding: "utf8", env: { PATH: process.env.PATH } }).trim().split("\n");
  };
  assert.deepEqual(exec(launcherScript({ home, runtime, bundle: own, build: "0.1.0+10" })),
    [`HIRD_HOME=${home}`, path.join(home, "daemon", "0.1.0+12", "hirdd.mjs"), "listen"]);
  // The enrolling build's bundle is gone: the highest numbered one runs.
  fs.rmSync(path.dirname(own), { recursive: true });
  assert.equal(exec(launcherScript({ home, runtime, bundle: own, build: "0.1.0+10" }))[1], path.join(home, "daemon", "0.1.0+12", "hirdd.mjs"));
  // A development build runs itself while it exists.
  const dev = path.join(root, "dist", "hirdd.mjs");
  fs.mkdirSync(path.dirname(dev), { recursive: true });
  fs.writeFileSync(dev, "");
  assert.equal(exec(launcherScript({ home, runtime, bundle: dev, build: "0.1.0+dev" }))[1], dev);
  assert.deepEqual(parseLauncher(launcherScript({ home, runtime, bundle: dev, build: "0.1.0+dev" })), { runtime, bundle: dev });
});

test("the unit runs the launcher, restarts it, and names HIRD_HOME only when it is not the default", () => {
  const plain = unitFile({ launcher: "/home/me/.hird/bin/hird-listen" });
  assert.match(plain, /^ExecStart="\/home\/me\/.hird\/bin\/hird-listen"$/m);
  assert.match(plain, /^Restart=always$/m);
  assert.match(plain, /^RestartSec=5$/m);
  assert.match(plain, /^KillMode=process$/m);
  assert.match(plain, /^Environment="HIRD_LISTEN_SUPERVISED=1"$/m);
  assert.match(plain, /^WantedBy=default.target$/m);
  assert.doesNotMatch(plain, /HIRD_HOME/);
  const custom = unitFile({ launcher: "/srv/h 100%/bin/hird-listen", home: "/srv/h 100%" });
  assert.match(custom, /^Environment="HIRD_HOME=\/srv\/h 100%%"$/m);
  assert.match(custom, /^ExecStart="\/srv\/h 100%%\/bin\/hird-listen"$/m);
});

test("Linux enrol: hubs.json, launcher, unit, daemon-reload, enable --now; listening from listen.json", { skip: process.platform === "win32" }, async () => {
  const f = fake();
  bound(f.deps.home);
  const svc = new TailnetService(f.deps);
  const r = await svc.enroll(HUB);
  assert.deepEqual(r, { node: "nSELF", host: "box.tail1234.ts.net", listening: true, needs: [] });
  assert.deepEqual(readHubs(f.deps.home), [HUB]);
  const unit = path.join(f.root, "config", "systemd", "user", "hird-listen-test.service");
  assert.equal(svc.unitPath(), unit);
  assert.match(fs.readFileSync(unit, "utf8"), new RegExp(`^ExecStart="${launcherPath(f.deps.home).replace(/[.]/g, "\\.")}"$`, "m"));
  assert.equal(fs.statSync(launcherPath(f.deps.home)).mode & 0o777, 0o700);
  assert.equal(fs.statSync(path.dirname(launcherPath(f.deps.home))).mode & 0o777, 0o700);
  assert.equal(fs.statSync(path.join(f.deps.home, "hubs.json")).mode & 0o777, 0o600);
  assert.deepEqual(f.calls.map(cmd), [
    "tailscale status --json",
    "systemctl --user show-environment",
    "systemctl --user daemon-reload",
    "systemctl --user enable --now hird-listen-test.service",
    "loginctl show-user me -p Linger",
  ]);
  // Idempotent: the same hub again (renamed) changes its name, writes no file, reloads nothing.
  f.calls.length = 0;
  const again = await svc.enroll({ ...HUB, name: "hub-pc renamed" });
  assert.equal(again.listening, true);
  assert.deepEqual(readHubs(f.deps.home), [{ ...HUB, name: "hub-pc renamed" }]);
  assert.ok(!f.calls.map(cmd).includes("systemctl --user daemon-reload"));
  await svc.enroll(HUB2);
  assert.deepEqual(readHubs(f.deps.home)?.map(h => h.node), [HUB.node, HUB2.node]);
});

test("the hub's secret: stored with its entry, replaced by a re-enrol, removed by release, never logged or returned", { skip: process.platform === "win32" }, async () => {
  const logs: string[] = [];
  const f = fake({ log: (line: string) => { logs.push(line); } });
  bound(f.deps.home);
  const svc = new TailnetService(f.deps);
  const r = await svc.enroll(HUB);
  assert.ok(!JSON.stringify(r).includes(HUB.secret), "the result carries no secret");
  await svc.enroll(HUB2);
  assert.deepEqual(readHubs(f.deps.home), [HUB, HUB2]);
  const fresh = "c3".repeat(32);
  await svc.enroll({ ...HUB, secret: fresh });
  assert.deepEqual(readHubs(f.deps.home), [{ ...HUB, secret: fresh }, HUB2], "re-enrolling the same hub replaces its secret only");
  assert.equal(fs.statSync(path.join(f.deps.home, "hubs.json")).mode & 0o777, 0o600);
  await svc.release(HUB.node);
  assert.deepEqual(readHubs(f.deps.home), [HUB2]);
  assert.ok(!fs.readFileSync(path.join(f.deps.home, "hubs.json"), "utf8").includes(fresh), "the released hub's secret is gone");
  for (const bad of [undefined, "", "AB".repeat(32), "a1".repeat(31), "zz".repeat(32), 42]) {
    assert.throws(() => svc.enroll({ ...HUB, secret: bad as never }), /hub.secret/, String(bad));
  }
  assert.ok(!logs.some(l => l.includes(HUB.secret) || l.includes(fresh) || l.includes(HUB2.secret)), "never logged");
});

test("a failed or not-listening enrol puts the previous hubs.json entry back", { skip: process.platform === "win32" }, async () => {
  // A later step throws (the launcher cannot be written): the previous secret comes back.
  const f = fake();
  bound(f.deps.home);
  const svc = new TailnetService(f.deps);
  await svc.enroll(HUB);
  await svc.enroll(HUB2);
  const before = readHubs(f.deps.home);
  const bin = path.dirname(launcherPath(f.deps.home));
  fs.rmSync(bin, { recursive: true, force: true });
  fs.writeFileSync(bin, "not a directory");
  await assert.rejects(svc.enroll({ ...HUB, secret: "d4".repeat(32) }));
  assert.deepEqual(readHubs(f.deps.home), before, "the machine keeps the secret the hub still holds");
  fs.rmSync(bin, { force: true });

  // The service cannot start, so the machine does not listen: the hub keeps nothing, and
  // neither does the machine.
  const down = fake({}, { "systemctl --user show-environment": fail("Failed to connect to bus") });
  const first = new TailnetService(down.deps);
  assert.equal((await first.enroll(HUB)).listening, false);
  assert.equal(readHubs(down.deps.home), undefined, "no file before, none after");
});

test("Linux enrol: not listening without listen.json, or with a dead pid", { skip: process.platform === "win32" }, async () => {
  const f = fake();
  const svc = new TailnetService(f.deps);
  assert.equal((await svc.enroll(HUB)).listening, false);
  bound(f.deps.home, 999_999);
  assert.equal((await svc.enroll(HUB)).listening, false);
});

test("linger: on → nothing; off → a linger need with the sudo command, never turned on by HIRD", { skip: process.platform === "win32" }, async () => {
  const off = { "loginctl show-user me -p Linger": ok("Linger=no\n") };
  const on = fake();
  bound(on.deps.home);
  assert.deepEqual((await new TailnetService(on.deps).enroll(HUB)).needs, []);

  const refused = fake({}, off);
  bound(refused.deps.home);
  const r = await new TailnetService(refused.deps).enroll(HUB);
  assert.ok(!refused.calls.map(cmd).some((c) => c.includes("enable-linger")), "HIRD never runs enable-linger");
  assert.equal(r.listening, true, "linger is a warning: the hub still switches");
  assert.equal(r.needs?.length, 1);
  assert.equal(r.needs?.[0]?.kind, "linger");
  assert.equal(r.needs?.[0]?.command, "sudo loginctl enable-linger me");
});

test("no systemd user manager → a service need; Tailscale missing → only a tailscale need, nothing written", { skip: process.platform === "win32" }, async () => {
  const noSystemd = fake({}, { "systemctl --user show-environment": fail("Failed to connect to bus") });
  const r = await new TailnetService(noSystemd.deps).enroll(HUB);
  assert.equal(r.needs?.[0]?.kind, "service");
  assert.match(r.needs?.[0]?.message ?? "", /Failed to connect to bus/);
  assert.equal(r.listening, false);

  const noTs = fake({ tailscale: async () => ({ code: null, stdout: "", stderr: "", failure: "ENOENT" }) });
  const t = await new TailnetService(noTs.deps).enroll(HUB);
  assert.equal(t.listening, false);
  assert.deepEqual(t.needs?.map(n => n.kind), ["tailscale"]);
  assert.equal(readHubs(noTs.deps.home), undefined);
  assert.deepEqual(noTs.calls, []);
});

test("Windows Run value: quoted runtime and bundle, as the hub's own", () => {
  assert.equal(windowsRunLine("C:\\Program Files\\nodejs\\node.exe", "C:\\Users\\me\\.hird\\daemon\\0.1.0+12\\hirdd.mjs"),
    '"C:\\Program Files\\nodejs\\node.exe" "C:\\Users\\me\\.hird\\daemon\\0.1.0+12\\hirdd.mjs" listen');
  assert.equal(windowsRunLine("C:\\n.exe", "C:\\b.mjs", "D:\\hird home"), '"C:\\n.exe" "C:\\b.mjs" listen --home "D:\\hird home"');
  assert.deepEqual(parseRunLine('"C:\\n.exe" "C:\\b.mjs" listen'), { runtime: "C:\\n.exe", bundle: "C:\\b.mjs" });
  const out = "\r\nHKEY_CURRENT_USER\\Software\\Microsoft\\Windows\\CurrentVersion\\Run\r\n    HIRD listener    REG_SZ    \"C:\\n.exe\" \"C:\\b.mjs\" listen\r\n\r\n";
  assert.equal(parseRegQuery(out, "HIRD listener"), '"C:\\n.exe" "C:\\b.mjs" listen');
});

test("Windows enrol: Run value for the newest build, the listener started detached once", async () => {
  const f = fake({ platform: "win32" }, { "reg.exe query HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run /v HIRD listener": fail("not found") });
  const newest = installBuild(f.deps.home, "0.1.0+12");
  f.deps.spawnDetached = async (program, args) => { f.spawned.push({ program, args }); bound(f.deps.home, 4242); return 4242; };
  f.deps.listenWaitMs = 1000;
  const svc = new TailnetService(f.deps);
  const r = await svc.enroll(HUB);
  assert.deepEqual(r, { node: "nSELF", host: "box.tail1234.ts.net", listening: true, needs: [] });
  const add = f.calls.find(c => c[0] === "reg.exe" && c[1] === "add");
  assert.deepEqual(add, ["reg.exe", "add", "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run", "/v", "HIRD listener", "/t", "REG_SZ", "/d", `"${f.deps.runtime}" "${newest}" listen`, "/f"]);
  assert.deepEqual(f.spawned, [{ program: f.deps.runtime, args: [newest, "listen"] }]);
  // Again: the listener runs; nothing is started twice.
  f.responses.set("reg.exe query HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run /v HIRD listener", ok(`    HIRD listener    REG_SZ    "${f.deps.runtime}" "${newest}" listen\r\n`));
  f.calls.length = 0;
  await svc.enroll(HUB);
  assert.equal(f.spawned.length, 1);
  assert.ok(!f.calls.some(c => c[1] === "add"));
});

test("macOS enrol: a LaunchAgent running the launcher, bootstrapped into the GUI domain", { skip: process.platform === "win32" }, async () => {
  const f = fake({ platform: "darwin", uid: 501 }, { "launchctl print gui/501/dev.hird.listen": fail("Could not find service") });
  bound(f.deps.home);
  const svc = new TailnetService(f.deps);
  assert.equal((await svc.enroll(HUB)).listening, true);
  const plist = fs.readFileSync(svc.plistPath(), "utf8");
  assert.equal(plist, launchAgentPlist({ launcher: launcherPath(f.deps.home), logFile: path.join(f.deps.home, "listen.log") }));
  assert.match(plist, /<key>KeepAlive<\/key>\n {2}<true\/>/);
  assert.match(plist, /<key>AbandonProcessGroup<\/key>/);
  assert.ok(f.calls.map(cmd).includes(`launchctl bootstrap gui/501 ${svc.plistPath()}`));
  f.responses.set("launchctl print gui/501/dev.hird.listen", ok());
  f.calls.length = 0;
  await svc.enroll(HUB);
  assert.ok(f.calls.map(cmd).includes("launchctl kickstart gui/501/dev.hird.listen"));
});

test("release: one hub of two stays; unknown is a no-op; the last one removes the service after answering", { skip: process.platform === "win32" }, async () => {
  const f = fake();
  bound(f.deps.home);
  const svc = new TailnetService(f.deps);
  await svc.enroll(HUB);
  await svc.enroll(HUB2);
  assert.deepEqual(await svc.release("nUNKNOWN"), { remaining: ["hub-pc", "laptop"], uninstalled: false });
  assert.deepEqual(await svc.release(HUB.node), { remaining: ["laptop"], uninstalled: false });
  assert.ok(fs.existsSync(svc.unitPath()));
  f.calls.length = 0;
  assert.deepEqual(await svc.release(HUB2.node), { remaining: [], uninstalled: true });
  assert.equal(readHubs(f.deps.home), undefined);
  assert.ok(!fs.existsSync(svc.unitPath()));
  assert.ok(!fs.existsSync(launcherPath(f.deps.home)));
  assert.deepEqual(f.calls.map(cmd), [
    "systemctl --user show-environment",
    "systemctl --user disable hird-listen-test.service",
    "systemctl --user daemon-reload",
  ]);
  // The stop runs only after the answer: the listener may carry this very connection.
  assert.equal(f.deferred.length, 1);
  await f.deferred[0]!();
  assert.equal(cmd(f.calls.at(-1)!), "systemctl --user stop hird-listen-test.service");
  assert.deepEqual(await svc.release(HUB2.node), { remaining: [], uninstalled: false });
});

test("Windows release removes the Run value; macOS release boots the agent out", { skip: process.platform === "win32" }, async () => {
  const w = fake({ platform: "win32" });
  bound(w.deps.home);
  const ws = new TailnetService(w.deps);
  await ws.enroll(HUB);
  w.calls.length = 0;
  assert.equal((await ws.release(HUB.node)).uninstalled, true);
  assert.deepEqual(w.calls.map(cmd), ["reg.exe delete HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run /v HIRD listener /f"]);

  const m = fake({ platform: "darwin", uid: 501 });
  bound(m.deps.home);
  const ms = new TailnetService(m.deps);
  await ms.enroll(HUB);
  assert.equal((await ms.release(HUB.node)).uninstalled, true);
  assert.ok(!fs.existsSync(ms.plistPath()));
  await m.deferred[0]!();
  assert.equal(cmd(m.calls.at(-1)!), "launchctl bootout gui/501/dev.hird.listen");
});

test("serve start: a launcher naming a removed runtime is rewritten; a sound one is left alone", { skip: process.platform === "win32" }, async () => {
  const f = fake();
  bound(f.deps.home);
  const svc = new TailnetService(f.deps);
  await svc.enroll(HUB);
  const before = fs.readFileSync(launcherPath(f.deps.home), "utf8");
  f.calls.length = 0;
  await svc.repair();
  assert.deepEqual(f.calls, []);
  fs.writeFileSync(launcherPath(f.deps.home), before.replace(f.deps.runtime, "/gone/node"));
  assert.equal(svc.launcherStale(), true);
  await svc.repair();
  assert.equal(fs.readFileSync(launcherPath(f.deps.home), "utf8"), before);
  assert.ok(f.calls.map(cmd).includes("systemctl --user start hird-listen-test.service"));
});

test("self-update: only while no connection is active, and only to a newer numbered build", () => {
  assert.equal(selfUpdateDue(0, "0.1.0+10", ["0.1.0+10", "0.1.0+12"]), "0.1.0+12");
  assert.equal(selfUpdateDue(1, "0.1.0+10", ["0.1.0+12"]), undefined);
  assert.equal(selfUpdateDue(0, "0.1.0+10", ["0.1.0+9", "0.1.0+10"]), undefined);
  assert.equal(selfUpdateDue(0, "0.1.0+dev", ["0.1.0+12"]), undefined);
});

function listenerOn(home: string, over: Partial<ConstructorParameters<typeof TailnetListener>[0]> = {}): TailnetListener {
  return new TailnetListener({
    home,
    tailscale: async (args) => args[0] === "status"
      ? ok(JSON.stringify({ BackendState: "Running", Self: { ID: "nSELF", UserID: 1, TailscaleIPs: ["127.0.0.1"] }, User: { "1": { LoginName: "me@github" } } }))
      : fail(),
    spawn: () => { throw new Error("no spawn"); },
    platform: "linux",
    inWsl: false,
    selfConnect: { program: "/node", args: [] },
    wslExe: "wsl.exe",
    env: {},
    log: () => {},
    port: 0,
    recheckMs: 60_000,
    build: "0.1.0+10",
    ...over,
  });
}

test("listen.json: written with pid, build and addresses once bound; removed when stopped", async () => {
  const home = tmpHome("hirdd-listen-");
  const l = listenerOn(home);
  await l.start();
  const st = readListenState(home);
  assert.equal(st?.pid, process.pid);
  assert.equal(st?.build, "0.1.0+10");
  assert.equal(st?.addresses.length, 1);
  assert.match(st?.addresses[0] ?? "", /^127\.0\.0\.1:\d+$/);
  await l.pause();
  assert.equal(readListenState(home), undefined, "a paused listener is not bound");
  await l.resume();
  assert.equal(readListenState(home)?.pid, process.pid);
  await l.stop();
  assert.equal(readListenState(home), undefined);
});

test("the listener hands a newer installed build over only when idle", async () => {
  const home = tmpHome("hirdd-listen-");
  const seen: string[] = [];
  const l = listenerOn(home, { onNewerBuild: b => seen.push(b), selfUpdateMs: 60_000 });
  await l.start();
  l.checkForUpdate();
  assert.deepEqual(seen, []);
  installBuild(home, "0.1.0+11");
  l.checkForUpdate();
  assert.deepEqual(seen, ["0.1.0+11"]);
  await l.stop();
});

test("Windows hand-over: the newer listener must report itself bound before the Run value names it", async () => {
  const f = fake({ platform: "win32" });
  const newer = installBuild(f.deps.home, "0.1.0+12");
  const events: string[] = [];
  const listener = { pause: async () => { events.push("pause"); }, resume: async () => { events.push("resume"); } };
  const deps: Partial<ServiceDeps> = { ...f.deps, spawnDetached: async (program, args) => { f.spawned.push({ program, args }); bound(f.deps.home, 4242); return 4242; } };
  assert.equal(await handOverWindows({ home: f.deps.home, env: f.deps.env, runtime: f.deps.runtime, newer: "0.1.0+12", listener, log: () => {}, deps }), true);
  assert.deepEqual(events, ["pause"]);
  assert.deepEqual(f.spawned[0], { program: f.deps.runtime, args: [newer, "listen"] });
  assert.ok(f.calls.some(c => c[1] === "add" && c.includes(`"${f.deps.runtime}" "${newer}" listen`)));

  // It never binds: this listener binds again, and the Run value is left as it was.
  fs.rmSync(path.join(f.deps.home, "listen.json"), { force: true });
  f.calls.length = 0;
  events.length = 0;
  const silent: Partial<ServiceDeps> = { ...f.deps, spawnDetached: async () => 4242 };
  assert.equal(await handOverWindows({ home: f.deps.home, env: f.deps.env, runtime: f.deps.runtime, newer: "0.1.0+12", listener, log: () => {}, deps: silent, waitMs: 400 }), false);
  assert.deepEqual(events, ["pause", "resume"]);
  assert.ok(!f.calls.some(c => c[1] === "add"));
});

test("the daemon announces tailnetEnroll and records enrol under its op id", { skip: process.platform === "win32" }, async (t) => {
  const f = fake();
  bound(f.deps.home);
  const home = tmpHome();
  const daemon = await startDaemon(home, { tailnet: f.deps });
  t.after(async () => { await daemon.stop("test finished"); fs.rmSync(home, { recursive: true, force: true }); });
  const c2 = await TestClient.connect(daemon.socketPath);
  const result = await c2.initialize();
  assert.ok(result.features.includes("tailnetEnroll"));
  assert.ok(!result.features.includes("tailnetWindowsBridge"), "outside WSL there is no Windows behind this node");
  const first = await c2.request("tailnet/enroll", { opId: "op_enroll_1", hub: HUB });
  assert.equal(first.listening, true);
  const calls = f.calls.length;
  const replay = await c2.request("tailnet/enroll", { opId: "op_enroll_1", hub: HUB });
  assert.deepEqual(replay, first);
  assert.equal(f.calls.length, calls, "a repeated op id is answered from the log, not acted on again");
  assert.deepEqual(await c2.request("tailnet/release", { opId: "op_release_1", node: "nOTHER" }), { remaining: ["hub-pc"], uninstalled: false });
  await c2.close();
  // The operation log records the op id and its result, never the secret; nor does any other
  // file of the daemon's home but hubs.json.
  const holders: string[] = [];
  let opLog = false;
  const walk = (dir: string): void => {
    for (const e of fs.readdirSync(dir, { withFileTypes: true })) {
      const p = path.join(dir, e.name);
      if (e.isDirectory()) walk(p);
      else if (e.isFile()) {
        if (e.name === "ops.jsonl" && fs.readFileSync(p, "utf8").includes("op_enroll_1")) opLog = true;
        if (fs.readFileSync(p).includes(HUB.secret)) holders.push(path.relative(home, p));
      }
    }
  };
  walk(home);
  assert.ok(opLog, "the enrol is in the operation log");
  assert.ok(holders.some(h => h.endsWith("ops.jsonl")) === false, `the operation log holds the secret: ${holders.join(", ")}`);
  assert.deepEqual(holders.filter(h => !h.endsWith("hubs.json")), [], "only hubs.json holds it");
});

test("a WSL distro's daemon announces tailnetWindowsBridge", { skip: process.platform === "win32" }, async (t) => {
  const f = fake();
  const home = tmpHome();
  const daemon = await startDaemon(home, { tailnet: { ...f.deps, platform: "linux", inWsl: true } });
  t.after(async () => { await daemon.stop("test finished"); fs.rmSync(home, { recursive: true, force: true }); });
  const c = await TestClient.connect(daemon.socketPath);
  const result = await c.initialize();
  assert.ok(result.features.includes("tailnetEnroll") && result.features.includes("tailnetWindowsBridge"));
  await c.close();
});
