import { test } from "node:test";
import assert from "node:assert/strict";
import { EventEmitter } from "node:events";
import * as fs from "node:fs";
import * as net from "node:net";
import * as os from "node:os";
import * as path from "node:path";
import { PassThrough } from "node:stream";
import type { RunResult } from "../src/util/exec.js";
import {
  MAX_HEADER_BYTES, TailnetListener, parseHeader, parseStatus, parseWhois, plan, readHubs, whoisAddress, writeHubs, wslOwnTailscale,
  type BridgeChild, type ListenerConfig,
} from "../src/tailnet/listener.js";

const SELF = { login: "Me@GitHub", node: "nSELF" };
const HUB = { node: "nHUB1CNTRL", name: "hub-pc.tail1234.ts.net" };

function statusJson(ips: string[], login = SELF.login): string {
  return JSON.stringify({ BackendState: "Running", Self: { ID: SELF.node, UserID: 42, TailscaleIPs: ips }, User: { "42": { ID: 42, LoginName: login } } });
}

function whoisJson(opts: { login?: string; node?: string; name?: string; tags?: string[] } = {}): string {
  return JSON.stringify({
    Node: { StableID: opts.node ?? HUB.node, Name: `${opts.name ?? HUB.name}.`, ...(opts.tags ? { Tags: opts.tags } : {}) },
    UserProfile: { LoginName: opts.login ?? "me@github" },
  });
}

class FakeChild extends EventEmitter implements BridgeChild {
  stdin = new PassThrough();
  stdout = new PassThrough();
  stderr = new PassThrough();
  killed = false;
  kill(): boolean { this.killed = true; this.stdout.end(); queueMicrotask(() => this.emit("close")); return true; }
}

interface Harness {
  listener: TailnetListener;
  port: number;
  home: string;
  calls: string[][];
  spawned: Array<{ program: string; args: string[]; env: NodeJS.ProcessEnv; child: FakeChild }>;
  whois: { stdout: string; code: number; delayMs?: number };
  logs: string[];
}

async function start(over: Partial<ListenerConfig> = {}, hubs: Array<{ node: string; name: string }> | null = [HUB]): Promise<Harness> {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "hirdd-tailnet-"));
  if (hubs) writeHubs(home, hubs);
  const h: Harness = { listener: undefined as unknown as TailnetListener, port: 0, home, calls: [], spawned: [], whois: { stdout: whoisJson(), code: 0 }, logs: [] };
  const tailscale = async (args: string[]): Promise<RunResult> => {
    h.calls.push(args);
    if (args[0] === "status") return { code: 0, stdout: statusJson(["127.0.0.1"]), stderr: "" };
    if (h.whois.delayMs) await new Promise(r => setTimeout(r, h.whois.delayMs));
    return { code: h.whois.code, stdout: h.whois.stdout, stderr: "" };
  };
  h.listener = new TailnetListener({
    home,
    tailscale,
    spawn: (program, args, env) => {
      const child = new FakeChild();
      h.spawned.push({ program, args, env, child });
      queueMicrotask(() => child.emit("spawn"));
      return child;
    },
    platform: "linux",
    inWsl: false,
    selfConnect: { program: "/node", args: ["/hirdd.mjs", "connect"] },
    wslExe: "C:\\Windows\\System32\\wsl.exe",
    env: { PATH: "/bin" },
    log: line => h.logs.push(line),
    port: 0,
    recheckMs: 60_000,
    ...over,
  });
  await h.listener.start();
  h.port = h.listener.bound()[0]?.port ?? 0;
  return h;
}

/** Connects, sends `send`, and collects everything until the server closes (or `untilLine`). */
function exchange(port: number, send: string | Buffer | null, opts: { untilLine?: boolean } = {}): Promise<{ data: string; closed: boolean; sock: net.Socket }> {
  return new Promise(resolve => {
    const sock = net.connect({ host: "127.0.0.1", port });
    let data = "";
    let done = false;
    const finish = (closed: boolean) => { if (!done) { done = true; resolve({ data, closed, sock }); } };
    sock.on("data", d => { data += d.toString("utf8"); if (opts.untilLine && data.includes("\n")) finish(false); });
    sock.on("error", () => {});
    sock.on("close", () => finish(true));
    sock.on("connect", () => { if (send !== null) sock.write(send); });
  });
}

const header = (extra: Record<string, unknown> = {}) => JSON.stringify({ target: "host", env: { HIRD_A: "1" }, stage0Bytes: 1234, ...extra }) + "\n";

test("status and whois are read as installed tailscale prints them", () => {
  assert.deepEqual(parseStatus(statusJson(["100.1.2.3", "fd7a::1"])), { ips: ["100.1.2.3", "fd7a::1"], login: SELF.login });
  assert.equal(parseStatus(JSON.stringify({ BackendState: "Stopped", Self: { TailscaleIPs: ["100.1.2.3"], UserID: 1 }, User: { "1": { LoginName: "x" } } })), undefined);
  assert.equal(parseStatus("not json"), undefined);
  assert.deepEqual(parseWhois(whoisJson()), { login: "me@github", tagged: false, node: HUB.node, name: HUB.name });
  assert.equal(parseWhois(whoisJson({ tags: ["tag:server"] }))?.tagged, true);
  assert.equal(whoisAddress("100.1.2.3", 5), "100.1.2.3:5");
  assert.equal(whoisAddress("::ffff:100.1.2.3", 5), "100.1.2.3:5");
  assert.equal(whoisAddress("fd7a:115c::1", 5), "[fd7a:115c::1]:5");
});

test("listens only on the addresses status reports, and follows them", { skip: process.platform === "darwin" }, async () => {
  let ips = ["127.0.0.1"];
  const h = await start({ tailscale: async (args) => ({ code: 0, stdout: args[0] === "status" ? statusJson(ips) : whoisJson(), stderr: "" }) });
  try {
    assert.deepEqual(h.listener.bound().map(b => b.address), ["127.0.0.1"]);
    ips = ["127.0.0.2"];
    await h.listener.refresh();
    assert.deepEqual(h.listener.bound().map(b => b.address), ["127.0.0.2"]);
    ips = [];
    await h.listener.refresh(); // no addresses → Tailscale is treated as unavailable; listeners kept
    assert.deepEqual(h.listener.bound().map(b => b.address), ["127.0.0.2"]);
  } finally { await h.listener.stop(); }
});

test("inside WSL: nothing is bound without the distro's own Tailscale node, its addresses with one", async () => {
  let own = false;
  const h = await start({ inWsl: true, wslOwnNode: () => own });
  try {
    assert.deepEqual(h.listener.bound(), []);
    assert.equal(h.calls.length, 0, "no tailscale call without the distro's own node");
    own = true;
    await h.listener.refresh();
    assert.deepEqual(h.listener.bound().map(b => b.address), ["127.0.0.1"]);
    own = false;
    await h.listener.refresh();
    assert.deepEqual(h.listener.bound(), [], "the node went away: stop listening");
  } finally { await h.listener.stop(); }
});

test("inside WSL only the distro's own Linux tailscale and tailscaled socket count", { skip: process.platform === "win32" }, async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "hirdd-wslts-"));
  const bin = path.join(dir, "bin");
  fs.mkdirSync(bin);
  const sock = path.join(dir, "tailscaled.sock");
  const server = net.createServer().listen(sock);
  await new Promise(r => server.once("listening", r));
  try {
    const env = { PATH: `/mnt/c/Program Files/Tailscale:${bin}` };
    assert.equal(wslOwnTailscale(env, [sock]), undefined, "no Linux CLI");
    // Windows' CLI through interop does not count, even when linked onto a Linux PATH.
    const exe = path.join(dir, "tailscale.exe");
    fs.writeFileSync(exe, "#!/bin/sh\n", { mode: 0o755 });
    fs.symlinkSync(exe, path.join(bin, "tailscale"));
    assert.equal(wslOwnTailscale(env, [sock]), undefined, "a .exe is never used");
    fs.unlinkSync(path.join(bin, "tailscale"));
    fs.writeFileSync(path.join(bin, "tailscale"), "#!/bin/sh\n", { mode: 0o755 });
    assert.deepEqual(wslOwnTailscale(env, [sock]), { program: path.join(fs.realpathSync(bin), "tailscale"), socket: sock });
    assert.equal(wslOwnTailscale(env, [path.join(dir, "none.sock")]), undefined, "no tailscaled socket");
    assert.equal(wslOwnTailscale(env, [exe]), undefined, "a plain file is not a socket");
  } finally { server.close(); }
});

test("a node of the same login (case-insensitive) gets the stream; the exact stage 0 argv is spawned", async () => {
  const h = await start();
  try {
    const env = { HIRD_A: "1", HIRD_RUNTIME_VERSION: "v22.16.0" };
    const r = exchange(h.port, JSON.stringify({ target: "host", env, stage0Bytes: 777 }) + "\n", { untilLine: true });
    const { data, sock } = await r;
    assert.deepEqual(JSON.parse(data), { ok: true, os: "linux", stage0: true });
    assert.equal(h.calls.find(c => c[0] === "whois")?.[2], `127.0.0.1:${sock.localPort}`);
    assert.equal(h.spawned.length, 1);
    assert.equal(h.spawned[0]!.program, "sh");
    assert.deepEqual(h.spawned[0]!.args, ["-c", 'eval "$(dd bs=1 count=777 2>/dev/null)"', "hird-stage0", "HIRD_A=1", "HIRD_RUNTIME_VERSION=v22.16.0"]);
    sock.destroy();
  } finally { await h.listener.stop(); }
});

test("another login, a tagged node and an unnamed peer are closed with no reply and no read", async () => {
  const h = await start();
  try {
    for (const w of [
      { stdout: whoisJson({ login: "someone@else" }), code: 0 },
      { stdout: whoisJson({ tags: ["tag:ci"] }), code: 0 },
      { stdout: "", code: 1 },
    ]) {
      h.whois = w;
      const { data, closed } = await exchange(h.port, header());
      assert.equal(data, "");
      assert.equal(closed, true);
    }
    assert.equal(h.spawned.length, 0);
  } finally { await h.listener.stop(); }
});

test("a whois that does not answer within the deadline is refused", async () => {
  const h = await start({ whoisTimeoutMs: 50 });
  try {
    h.whois.delayMs = 500;
    const { data, closed } = await exchange(h.port, header());
    assert.equal(data, "");
    assert.equal(closed, true);
  } finally { await h.listener.stop(); }
});

test("more connections than the pending-check limit are closed", async () => {
  const h = await start({ maxPending: 2 });
  try {
    h.whois.delayMs = 300;
    const socks = [0, 1].map(() => net.connect({ host: "127.0.0.1", port: h.port }).on("error", () => {}));
    await new Promise(r => setTimeout(r, 50));
    const third = await exchange(h.port, null);
    assert.equal(third.closed, true);
    assert.equal(third.data, "");
    for (const s of socks) s.destroy();
  } finally { await h.listener.stop(); }
});

test("hubs.json: missing → notSetUp, unlisted hub → notOwner with the owners' names", async () => {
  const missing = await start({}, null);
  try {
    const { data } = await exchange(missing.port, header());
    assert.equal(JSON.parse(data).error.code, "notSetUp");
    assert.equal(missing.spawned.length, 0);
  } finally { await missing.listener.stop(); }

  const other = await start({}, [{ node: "nOTHER", name: "other-hub" }]);
  try {
    const { data } = await exchange(other.port, header());
    const e = JSON.parse(data).error;
    assert.equal(e.code, "notOwner");
    assert.deepEqual(e.hubs, ["other-hub"]);
    assert.equal(other.spawned.length, 0);
  } finally { await other.listener.stop(); }
});

test("hubs.json is user-only and round-trips", { skip: process.platform === "win32" }, () => {
  const home = path.join(fs.mkdtempSync(path.join(os.tmpdir(), "hirdd-hubs-")), "h");
  writeHubs(home, [HUB]);
  assert.equal(fs.statSync(home).mode & 0o777, 0o700);
  assert.equal(fs.statSync(path.join(home, "hubs.json")).mode & 0o777, 0o600);
  assert.deepEqual(readHubs(home), [HUB]);
  assert.equal(readHubs(path.join(home, "none")), undefined);
});

test("bad headers are refused as badRequest", async () => {
  const bad: Array<Record<string, unknown>> = [
    { env: { PATH: "/x" } },
    { env: { HIRD_X: "a'b" } },
    { env: { HIRD_X: "a\nb" } },
    { env: { hird_x: "a" } },
    { env: Object.fromEntries(Array.from({ length: 65 }, (_, i) => [`HIRD_K${i}`, "v"])) },
    { stage0Bytes: 0 },
    { stage0Bytes: 65537 },
    { stage0Bytes: 1.5 },
    { stage0Bytes: "12" },
    { target: "other" },
    { target: { wsl: { distro: "-Ubuntu", user: null } } },
    { target: { wsl: { distro: "", user: null } } },
    { target: { wsl: { distro: "Ub\tuntu", user: null } } },
    { target: { wsl: { distro: "Ubuntu", user: "-u" } } },
  ];
  for (const b of bad) assert.equal(typeof parseHeader(JSON.stringify({ target: "host", env: {}, stage0Bytes: 10, ...b })), "string", JSON.stringify(b));
  assert.equal(typeof parseHeader("{"), "string");
  assert.deepEqual(parseHeader(JSON.stringify({ target: { wsl: { distro: "Ubuntu", user: null } }, env: {}, stage0Bytes: 10 })),
    { target: { wsl: { distro: "Ubuntu", user: null } }, env: [], stage0Bytes: 10 });

  const h = await start();
  try {
    const { data } = await exchange(h.port, header({ stage0Bytes: 0 }));
    assert.equal(JSON.parse(data).error.code, "badRequest");
    // A WSL target on Linux.
    const wsl = await exchange(h.port, header({ target: { wsl: { distro: "Ubuntu", user: null } } }));
    assert.equal(JSON.parse(wsl.data).error.code, "badRequest");
    // Longer than the limit, with no newline.
    const long = await exchange(h.port, Buffer.alloc(MAX_HEADER_BYTES + 10, 0x61));
    assert.equal(JSON.parse(long.data).error.code, "badRequest");
    assert.equal(h.spawned.length, 0);
  } finally { await h.listener.stop(); }
});

test("a header that does not arrive in time is refused", async () => {
  const h = await start({ headerTimeoutMs: 50 });
  try {
    const { data } = await exchange(h.port, '{"target":');
    assert.equal(JSON.parse(data).error.code, "badRequest");
  } finally { await h.listener.stop(); }
});

test("Windows: the host runs this installation's hirdd connect, WSL runs wsl.exe --exec sh -c stage 0", () => {
  const cfg = { platform: "win32" as const, selfConnect: { program: "C:\\node.exe", args: ["C:\\hird\\hirdd.mjs", "connect"] }, wslExe: "C:\\Windows\\System32\\wsl.exe", env: { X: "1" } };
  const host = plan({ target: "host", env: [["HIRD_A", "1"]], stage0Bytes: 9 }, cfg);
  assert.deepEqual(host, { program: "C:\\node.exe", args: ["C:\\hird\\hirdd.mjs", "connect"], env: { X: "1", HIRD_A: "1" }, stage0: false });
  const wsl = plan({ target: { wsl: { distro: "Ubuntu", user: "dev" } }, env: [["HIRD_A", "1"]], stage0Bytes: 9 }, cfg);
  assert.deepEqual(wsl, {
    program: "C:\\Windows\\System32\\wsl.exe",
    args: ["-d", "Ubuntu", "-u", "dev", "--exec", "sh", "-c", 'eval "$(dd bs=1 count=9 2>/dev/null)"', "hird-stage0", "HIRD_A=1"],
    env: { X: "1" },
    stage0: true,
  });
  const noUser = plan({ target: { wsl: { distro: "Ubuntu", user: null } }, env: [], stage0Bytes: 9 }, cfg);
  assert.ok(!("error" in noUser) && noUser.args.slice(0, 3).join(" ") === "-d Ubuntu --exec");
});

test("the stream is bridged both ways, bytes after the header included, and either side's close ends the other", async () => {
  const h = await start();
  try {
    const sock = net.connect({ host: "127.0.0.1", port: h.port });
    let got = "";
    sock.on("data", d => { got += d.toString("utf8"); });
    await new Promise(r => sock.once("connect", r));
    sock.write(header() + "EARLY");
    await waitFor(() => got.includes("\n"));
    assert.deepEqual(JSON.parse(got.split("\n")[0]!), { ok: true, os: "linux", stage0: true });
    const child = h.spawned[0]!.child;
    let childIn = "";
    child.stdin.on("data", d => { childIn += d.toString("utf8"); });
    sock.write("-more");
    await waitFor(() => childIn === "EARLY-more");
    child.stdout.write("from-child");
    await waitFor(() => got.endsWith("from-child"));
    child.stderr.write("a diagnostic\n");
    await waitFor(() => h.logs.some(l => l.includes("a diagnostic")));
    // The hub closes: the child is killed.
    sock.destroy();
    await waitFor(() => child.killed);

    // The child ends: the socket closes.
    const s2 = net.connect({ host: "127.0.0.1", port: h.port });
    const closed = new Promise(r => s2.once("close", r));
    s2.on("data", () => {});
    s2.on("error", () => {});
    s2.write(header());
    await waitFor(() => h.spawned.length === 2);
    const c2 = h.spawned[1]!.child;
    c2.stdout.end();
    c2.emit("close");
    await closed;
  } finally { await h.listener.stop(); }
});

async function waitFor(cond: () => boolean, ms = 5000): Promise<void> {
  const until = Date.now() + ms;
  while (!cond()) {
    if (Date.now() > until) throw new Error("timed out waiting");
    await new Promise(r => setTimeout(r, 5));
  }
}
