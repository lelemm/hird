import { test } from "node:test";
import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as net from "node:net";
import * as os from "node:os";
import * as path from "node:path";
import {
  parseIsEnabled, parseLinger, parseSs, probe, probeTailscale, testBind, type BindOutcome, type ProbeDeps,
} from "../src/tailnet/probe.js";
import type { RunResult } from "../src/util/exec.js";
import { TestClient, startDaemon, tmpHome } from "./helpers.js";

const KEY = "AAAAC3NzaC1lZDI1NTE5AAAAIBV0dJ";

const ok = (stdout: string): RunResult => ({ code: 0, stdout, stderr: "" });
const fail = (code: number | null, stderr = "", failure?: string): RunResult => ({ code, stdout: "", stderr, ...(failure ? { failure } : {}) });

function status(o: { state?: string; tags?: string[]; login?: string } = {}): string {
  return JSON.stringify({
    BackendState: o.state ?? "Running",
    Self: { ID: "nBox1CNTRL", DNSName: "box.tail0.ts.net.", UserID: 7, TailscaleIPs: ["100.64.0.2", "fd7a::2"], ...(o.tags ? { Tags: o.tags } : {}) },
    User: { "7": { LoginName: o.login ?? "me@example.com" } },
  });
}

interface Fake { deps: ProbeDeps; runs: string[]; binds: string[]; home: string }

function fake(o: {
  platform?: NodeJS.Platform; inWsl?: boolean; tailscale?: RunResult; answers?: Record<string, RunResult>;
  bind?: BindOutcome; listening?: boolean; hubs?: unknown; authorized?: string | null; interop?: boolean;
} = {}): Fake {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "hirdd-probe-"));
  if (o.hubs !== undefined) fs.writeFileSync(path.join(home, "hubs.json"), JSON.stringify(o.hubs));
  const authorizedKeys = path.join(home, "authorized_keys");
  if (o.authorized != null) fs.writeFileSync(authorizedKeys, o.authorized);
  const runs: string[] = [];
  const binds: string[] = [];
  const deps: ProbeDeps = {
    home, platform: o.platform ?? "linux", inWsl: o.inWsl ?? false, env: { WSL_DISTRO_NAME: "Ubuntu" }, user: "alice", hostname: "box",
    tailscale: async () => o.tailscale ?? ok(status()),
    run: async (program, args) => {
      const line = [program, ...args].join(" ");
      runs.push(line);
      return o.answers?.[line] ?? fail(null, "", "ENOENT");
    },
    listening: () => o.listening ?? false,
    testBind: async (ip, port) => { binds.push(`${ip}:${port}`); return o.bind ?? "free"; },
    interop: () => o.interop ?? true,
    authorizedKeys,
  };
  return { deps, runs, binds, home };
}

const SYSTEMD = { "systemctl --user show-environment": ok("PATH=/usr/bin\n"), "loginctl show-user alice -p Linger": ok("Linger=no\n") };

test("tailscale status reads the node, login, tags and addresses, or what is missing", () => {
  const running = probeTailscale(ok(status()));
  assert.deepEqual(running.tailscale, { state: "running", tagged: false, node: "nBox1CNTRL", host: "box.tail0.ts.net", login: "me@example.com", userId: "7" });
  assert.deepEqual(running.ips, ["100.64.0.2", "fd7a::2"]);
  assert.equal(probeTailscale(ok(status({ tags: ["tag:server"] }))).tailscale.tagged, true);
  assert.equal(probeTailscale(ok(status({ state: "NeedsLogin" }))).tailscale.state, "needsLogin");
  assert.equal(probeTailscale(ok(status({ state: "Stopped" }))).tailscale.state, "stopped");
  assert.equal(probeTailscale(fail(null, "", "ENOENT")).tailscale.state, "missing");
  assert.equal(probeTailscale(fail(null, "", "no Tailscale node in this distro")).tailscale.state, "missing", "in WSL, only the distro's own counts");
  assert.equal(probeTailscale(fail(1, "failed to connect to local tailscaled")).tailscale.state, "stopped");
  assert.deepEqual(probeTailscale(ok(status({ state: "Stopped" }))).ips, [], "no addresses unless running");
});

test("ss, loginctl and systemctl is-enabled are read as they print", () => {
  assert.deepEqual(parseSs(""), { seen: false });
  assert.deepEqual(parseSs('LISTEN 0 511 100.64.0.2:47381 0.0.0.0:* users:(("caddy",pid=812,fd=7))\n'), { seen: true, holder: "caddy (pid 812)" });
  assert.deepEqual(parseSs("LISTEN 0 511 100.64.0.2:47381 0.0.0.0:*\n"), { seen: true });
  assert.equal(parseLinger(ok("Linger=yes\n")), "on");
  assert.equal(parseLinger(ok("Linger=no\n")), "off");
  assert.equal(parseLinger(fail(1, "Failed to get user")), "unknown");
  assert.equal(parseIsEnabled(ok("enabled\n")), true);
  assert.equal(parseIsEnabled({ code: 1, stdout: "disabled\n", stderr: "" }), false);
  assert.equal(parseIsEnabled(fail(null, "", "ENOENT")), undefined);
});

test("a Linux machine: node, systemd and linger read, port free, hubs without secrets, nothing written", async () => {
  const secret = "a".repeat(64);
  const f = fake({ answers: SYSTEMD, hubs: { hubs: [{ node: "nHub", name: "hub.tail0.ts.net", secret }] } });
  const before = fs.readdirSync(f.home).sort();
  const r = await probe(f.deps, {});
  assert.equal(r.os, "linux");
  assert.equal(r.user, "alice");
  assert.equal(r.tailscale.node, "nBox1CNTRL");
  assert.deepEqual(r.service, { kind: "systemd", linger: "off" });
  assert.deepEqual(r.port, { state: "free" });
  assert.deepEqual(f.binds, ["100.64.0.2:47381", "fd7a::2:47381"], "a test bind on each Tailscale address");
  assert.deepEqual(r.hubs, [{ node: "nHub", name: "hub.tail0.ts.net" }]);
  assert.ok(!JSON.stringify(r).includes(secret), "never a secret");
  assert.equal(r.wsl, undefined);
  assert.equal(r.key, undefined);
  assert.ok(!f.runs.some(l => /enable-linger|enable|start|daemon-reload/.test(l.replace("show-environment", ""))), `nothing changed: ${f.runs.join("; ")}`);
  assert.deepEqual(fs.readdirSync(f.home).sort(), before, "no file written");
});

test("no systemd user manager, a port held by another program, a port held by HIRD", async () => {
  const none = await probe(fake({ bind: "inUse", answers: {
    "systemctl --user show-environment": fail(1, "Failed to connect to bus: No medium found"),
    "ss -Hltnp sport = :47381": ok('LISTEN 0 4096 100.64.0.2:47381 0.0.0.0:* users:(("nc",pid=99,fd=3))\n'),
  } }).deps, {});
  assert.equal(none.service.kind, "none");
  assert.match(none.service.detail ?? "", /No medium found/);
  assert.deepEqual(none.port, { state: "other", holder: "nc (pid 99)" });
  const f = fake({ answers: SYSTEMD, listening: true });
  const ours = await probe(f.deps, {});
  assert.deepEqual(ours.port, { state: "ours" });
  assert.equal(ours.listening, true);
  assert.deepEqual(f.binds, [], "HIRD's own listener is not bound against");
});

test("not running: no test bind; Windows and macOS need no service check", async () => {
  const f = fake({ tailscale: ok(status({ state: "NeedsLogin" })), platform: "win32" });
  const r = await probe(f.deps, {});
  assert.equal(r.os, "windows");
  assert.deepEqual(r.service, { kind: "windows" });
  assert.deepEqual(r.port, { state: "notChecked" });
  assert.deepEqual(f.binds, []);
  assert.deepEqual((await probe(fake({ platform: "darwin" }).deps, {})).service, { kind: "launchd" });
});

test("inside WSL: distro, networking mode, the PC's name through interop, tailscaled at boot, Windows holding the port", async () => {
  const f = fake({ inWsl: true, bind: "inUse", answers: {
    ...SYSTEMD,
    "wslinfo --networking-mode": ok("mirrored\n"),
    "hostname.exe": ok("GAMING-PC\r\n"),
    "systemctl is-enabled tailscaled": { code: 1, stdout: "disabled\n", stderr: "" },
    "ss -Hltnp sport = :47381": ok(""),
  } });
  const r = await probe(f.deps, {});
  assert.deepEqual(r.wsl, { distro: "Ubuntu", networkingMode: "mirrored", pcName: "GAMING-PC", interop: true, tailscaledAtBoot: false });
  assert.deepEqual(r.port, { state: "windows" }, "held, and no Linux socket shows it: Windows");
  // No interop: the distro's host name stands for the PC's, and hostname.exe is not run.
  const g = fake({ inWsl: true, interop: false, tailscale: fail(null, "", "no Tailscale node in this distro") });
  const s = await probe(g.deps, {});
  assert.equal(s.wsl?.pcName, "box");
  assert.equal(s.wsl?.interop, false);
  assert.equal(s.tailscale.state, "missing");
  assert.ok(!g.runs.includes("hostname.exe"));
  assert.ok(!g.runs.some(l => l.includes("tailscale.exe")), "never Windows' Tailscale");
});

test("inside WSL with interop: whether the PC's Windows HIRD can be found, as the listener finds it", async () => {
  let asked = 0;
  const f = fake({ inWsl: true, answers: SYSTEMD });
  f.deps.windowsHird = async () => { asked++; return { exe: "/mnt/c/HIRD/hird.exe" }; };
  assert.equal((await probe(f.deps, {})).wsl?.windowsHird, true);
  f.deps.windowsHird = async () => { asked++; return { error: "unavailable", message: "not installed", notInstalled: true }; };
  assert.equal((await probe(f.deps, {})).wsl?.windowsHird, false);
  // A timeout or a failed interop call is not "not installed": the field is left out.
  f.deps.windowsHird = async () => { asked++; return { error: "unavailable", message: "cannot ask Windows where HIRD is installed: timeout" }; };
  assert.equal((await probe(f.deps, {})).wsl?.windowsHird, undefined);
  f.deps.windowsHird = async () => { asked++; throw new Error("spawn failed"); };
  assert.equal((await probe(f.deps, {})).wsl?.windowsHird, undefined);
  const g = fake({ inWsl: true, interop: false, answers: SYSTEMD });
  g.deps.windowsHird = async () => { asked++; return { exe: "x" }; };
  assert.equal((await probe(g.deps, {})).wsl?.windowsHird, undefined, "not asked while interop is off");
  assert.equal(asked, 4);
});

test("the hub's key: present, absent, or the request refused when it is not a key", async () => {
  assert.equal((await probe(fake({ authorized: `ssh-ed25519 ${KEY} hird:box:abc\n` }).deps, { key: { key: KEY } })).key, "present");
  assert.equal((await probe(fake({ authorized: "ssh-ed25519 AAAAOther me\n" }).deps, { key: { key: KEY } })).key, "absent");
  assert.equal((await probe(fake({ authorized: null }).deps, { key: { key: KEY } })).key, "absent");
  await assert.rejects(probe(fake().deps, { key: { key: "not a key!" } }), (e: Error & { code?: string }) => e.code === "invalid_params");
});

test("a real test bind says free, and in use while something listens", { skip: process.platform === "win32" }, async () => {
  const server = net.createServer();
  await new Promise<void>(r => server.listen({ host: "127.0.0.1", port: 0 }, () => r()));
  const port = (server.address() as net.AddressInfo).port;
  assert.equal(await testBind("127.0.0.1", port), "inUse");
  await new Promise<void>(r => server.close(() => r()));
  assert.equal(await testBind("127.0.0.1", port), "free");
  assert.equal(await testBind("127.0.0.1", port), "free", "the test bind was closed");
});

test("the daemon announces tailnetProbe and answers tailnet/probe", { skip: process.platform === "win32" }, async (t) => {
  const home = tmpHome();
  const f = fake({ answers: SYSTEMD });
  const daemon = await startDaemon(home, { tailnetProbe: f.deps });
  t.after(async () => { await daemon.stop("test finished"); fs.rmSync(home, { recursive: true, force: true }); });
  const c = await TestClient.connect(daemon.socketPath);
  const result = await c.initialize();
  assert.ok(result.features.includes("tailnetProbe"));
  const r = await c.request("tailnet/probe", {}) as { tailscale: { node: string }; service: { kind: string } };
  assert.equal(r.tailscale.node, "nBox1CNTRL");
  assert.equal(r.service.kind, "systemd");
  await c.close();
});
