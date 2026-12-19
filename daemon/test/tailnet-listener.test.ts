import { test } from "node:test";
import assert from "node:assert/strict";
import { EventEmitter } from "node:events";
import * as fs from "node:fs";
import * as net from "node:net";
import * as os from "node:os";
import * as path from "node:path";
import { PassThrough } from "node:stream";
import type { RunResult } from "../src/util/exec.js";
import { randomBytes } from "node:crypto";
import {
  HIRD_UNINSTALL_KEY, MAX_HEADER_BYTES, REG_QUERY_LINE, TailnetListener, cachedWindowsHird, findWindowsHird, hubProof, interopEnabled, listenerProof, parseHeader, parseInstallLocation,
  parseStatus, parseWhois, plan, proofMatches, readHubs, whoisAddress, windowsToWslPath, withWslEnv, writeHubs, wslOwnTailscale,
  type BridgeChild, type HubEntry, type ListenerConfig, type WindowsHird, type WindowsHirdDeps,
} from "../src/tailnet/listener.js";

const SELF = { login: "Me@GitHub", node: "nSELF" };
const SECRET = "2a".repeat(32);
const HUB: HubEntry = { node: "nHUB1CNTRL", name: "hub-pc.tail1234.ts.net", secret: SECRET };
const NONCE = "11".repeat(32);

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

async function start(over: Partial<ListenerConfig> = {}, hubs: HubEntry[] | null = [HUB]): Promise<Harness> {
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

const header = (extra: Record<string, unknown> = {}) => JSON.stringify({ target: "host", env: { HIRD_A: "1" }, stage0Bytes: 1234, nonce: NONCE, ...extra }) + "\n";

/** A line reader over a socket. */
function lines(sock: net.Socket): { next(): Promise<string | undefined>; rest(): string } {
  let buf = "";
  let closed = false;
  const waiters: Array<() => void> = [];
  const wake = () => { for (const w of waiters.splice(0)) w(); };
  sock.on("data", d => { buf += d.toString("utf8"); wake(); });
  sock.on("close", () => { closed = true; wake(); });
  return {
    async next() {
      for (;;) {
        const nl = buf.indexOf("\n");
        if (nl >= 0) { const line = buf.slice(0, nl); buf = buf.slice(nl + 1); return line; }
        if (closed) return undefined;
        await new Promise<void>(r => waiters.push(r));
      }
    },
    rest: () => buf,
  };
}

interface HubSide {
  /** The secret the hub proves (default: the right one). */
  secret?: string;
  /** Sent instead of the hub's own proof line. */
  proofLine?: string;
  /** The hub's nonce. */
  nonce?: string;
  /** Written right after the proof line. */
  after?: string;
  extra?: Record<string, unknown>;
}

/** Plays the hub: header, checks the challenge, sends its proof; returns the challenge, whether
 *  the listener's proof checked out, and the reply line after the proof. */
async function asHub(port: number, opts: HubSide = {}): Promise<{ challenge?: { nonce: string; proof: string }; listenerOk: boolean; reply?: Record<string, unknown>; first?: Record<string, unknown>; sock: net.Socket; read: ReturnType<typeof lines> }> {
  const sock = net.connect({ host: "127.0.0.1", port });
  sock.on("error", () => {});
  const read = lines(sock);
  await new Promise(r => sock.once("connect", r));
  const nonce = opts.nonce ?? randomBytes(32).toString("hex");
  sock.write(header({ nonce, ...opts.extra }));
  const firstLine = await read.next();
  const first = firstLine === undefined ? undefined : JSON.parse(firstLine) as Record<string, unknown>;
  const challenge = first?.challenge as { nonce: string; proof: string } | undefined;
  if (!challenge) return { listenerOk: false, first, sock, read };
  const secret = opts.secret ?? SECRET;
  const listenerOk = proofMatches(listenerProof(secret, HUB.node, SELF.node, nonce, challenge.nonce), challenge.proof);
  sock.write((opts.proofLine ?? JSON.stringify({ proof: hubProof(secret, HUB.node, SELF.node, nonce, challenge.nonce) })) + "\n" + (opts.after ?? ""));
  const line = await read.next();
  return { challenge, listenerOk, reply: line === undefined ? undefined : JSON.parse(line) as Record<string, unknown>, first, sock, read };
}

test("status and whois are read as installed tailscale prints them", () => {
  assert.deepEqual(parseStatus(statusJson(["100.1.2.3", "fd7a::1"])), { ips: ["100.1.2.3", "fd7a::1"], login: SELF.login, node: SELF.node });
  assert.equal(parseStatus(JSON.stringify({ BackendState: "Running", Self: { UserID: 1, TailscaleIPs: ["100.1.2.3"] }, User: { "1": { LoginName: "x" } } })), undefined, "no node id: no proof can be made");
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

test("a node of the same login (case-insensitive) that proves the secret gets the stream; the exact stage 0 argv is spawned", async () => {
  const h = await start();
  try {
    const env = { HIRD_A: "1", HIRD_RUNTIME_VERSION: "v22.16.0" };
    const { reply, listenerOk, challenge, sock } = await asHub(h.port, { extra: { env, stage0Bytes: 777 } });
    assert.ok(listenerOk, "the listener proved it holds the secret");
    assert.match(challenge!.nonce, /^[0-9a-f]{64}$/);
    assert.deepEqual(reply, { ok: true, os: "linux", stage0: true });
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
  writeHubs(home, [HUB, { node: "nOLD", name: "old" }]);
  assert.equal(fs.statSync(home).mode & 0o777, 0o700);
  assert.equal(fs.statSync(path.join(home, "hubs.json")).mode & 0o777, 0o600);
  assert.deepEqual(readHubs(home), [HUB, { node: "nOLD", name: "old" }], "the secret is kept; an entry without one stays without");
  fs.writeFileSync(path.join(home, "hubs.json"), JSON.stringify({ hubs: [{ ...HUB, secret: "XYZ" }] }));
  assert.deepEqual(readHubs(home), [{ node: HUB.node, name: HUB.name }], "a malformed secret is none");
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
  for (const b of bad) assert.equal(typeof parseHeader(JSON.stringify({ target: "host", env: {}, stage0Bytes: 10, nonce: NONCE, ...b })), "string", JSON.stringify(b));
  assert.equal(typeof parseHeader("{"), "string");
  assert.equal(typeof parseHeader(JSON.stringify({ target: "host", env: {}, stage0Bytes: 10 })), "string", "no nonce");
  assert.equal(typeof parseHeader(JSON.stringify({ target: "host", env: {}, stage0Bytes: 10, nonce: "ab" })), "string", "a short nonce");
  assert.deepEqual(parseHeader(JSON.stringify({ target: { wsl: { distro: "Ubuntu", user: null } }, env: {}, stage0Bytes: 10, nonce: NONCE })),
    { target: { wsl: { distro: "Ubuntu", user: null } }, env: [], stage0Bytes: 10, nonce: NONCE });

  const h = await start();
  try {
    const { data } = await exchange(h.port, header({ stage0Bytes: 0 }));
    assert.equal(JSON.parse(data).error.code, "badRequest");
    // A WSL target on Linux (refused once the hub has proved itself).
    const wsl = await asHub(h.port, { extra: { target: { wsl: { distro: "Ubuntu", user: null } } } });
    assert.equal((wsl.reply!.error as { code: string }).code, "badRequest");
    wsl.sock.destroy();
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
  const host = plan({ target: "host", env: [["HIRD_A", "1"]], stage0Bytes: 9, nonce: NONCE }, cfg);
  assert.deepEqual(host, { program: "C:\\node.exe", args: ["C:\\hird\\hirdd.mjs", "connect"], env: { X: "1", HIRD_A: "1" }, stage0: false });
  const wsl = plan({ target: { wsl: { distro: "Ubuntu", user: "dev" } }, env: [["HIRD_A", "1"]], stage0Bytes: 9, nonce: NONCE }, cfg);
  assert.deepEqual(wsl, {
    program: "C:\\Windows\\System32\\wsl.exe",
    args: ["-d", "Ubuntu", "-u", "dev", "--exec", "sh", "-c", 'eval "$(dd bs=1 count=9 2>/dev/null)"', "hird-stage0", "HIRD_A=1"],
    env: { X: "1" },
    stage0: true,
  });
  const noUser = plan({ target: { wsl: { distro: "Ubuntu", user: null } }, env: [], stage0Bytes: 9, nonce: NONCE }, cfg);
  assert.ok(!("error" in noUser) && noUser.args.slice(0, 3).join(" ") === "-d Ubuntu --exec");
});

test("the stream is bridged both ways, bytes after the proof included, and either side's close ends the other", async () => {
  const h = await start();
  try {
    const { reply, sock, read } = await asHub(h.port, { after: "EARLY" });
    assert.deepEqual(reply, { ok: true, os: "linux", stage0: true });
    let got = read.rest();
    sock.on("data", d => { got += d.toString("utf8"); });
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
    const second = await asHub(h.port);
    const s2 = second.sock;
    const closed = new Promise(r => s2.once("close", r));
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

test("the proof matches the Rust hub's (same vector as crates/hird-transport/src/tailnet.rs)", () => {
  const key = Buffer.from(Array.from({ length: 32 }, (_, i) => i)).toString("hex");
  const [h, t, nh, nl] = ["nHub11CNTRL", "nBox11CNTRL", "11".repeat(32), "22".repeat(32)];
  assert.equal(listenerProof(key, h, t, nh, nl), "a8fd3f2456acacc6a324afbd5c146d95fddacce46a515e516182f91e9e04eb95");
  assert.equal(hubProof(key, h, t, nh, nl), "d4f9f4db9e388e37b385f8d5b3ff38c06c145f713e9b62dc1ffbc9205503732b");
  const proof = hubProof(key, h, t, nh, nl);
  assert.ok(proofMatches(proof, proof.toUpperCase()));
  assert.ok(!proofMatches(proof, listenerProof(key, h, t, nh, nl)), "direction is bound");
  assert.ok(!proofMatches(proof, hubProof(key, "nOther", t, nh, nl)), "the hub's node is bound");
  assert.ok(!proofMatches(proof, hubProof(key, h, "nOther", nh, nl)), "the target's node is bound");
  assert.ok(!proofMatches(proof, hubProof(key, h, t, nh, "33".repeat(32))), "the listener's nonce is bound");
  assert.ok(!proofMatches(proof, proof.slice(2)), "short");
  assert.ok(!proofMatches(proof, 42), "not a string");
});

test("a hub with the wrong secret, or none, or a bad proof line gets badProof and nothing starts", async () => {
  const h = await start();
  try {
    for (const opts of [
      { secret: "01".repeat(32) },
      { proofLine: "{}" },
      { proofLine: "not json" },
      { proofLine: JSON.stringify({ proof: "zz" }) },
    ] satisfies HubSide[]) {
      const r = await asHub(h.port, opts);
      assert.equal((r.reply?.error as { code: string } | undefined)?.code, "badProof", JSON.stringify(opts));
      r.sock.destroy();
    }
    assert.equal(h.spawned.length, 0);
    assert.ok(!h.logs.some(l => l.includes(SECRET)), "the secret is never logged");
  } finally { await h.listener.stop(); }
});

test("a listener with another secret cannot prove itself to the hub", async () => {
  const h = await start({}, [{ ...HUB, secret: "03".repeat(32) }]);
  try {
    const r = await asHub(h.port, { proofLine: "" });
    assert.ok(r.challenge, "it answers with a challenge");
    assert.equal(r.listenerOk, false, "the hub sees the wrong proof");
    r.sock.destroy();
    assert.equal(h.spawned.length, 0);
  } finally { await h.listener.stop(); }
});

test("a proof replayed from another connection is refused", async () => {
  const h = await start();
  try {
    const first = await asHub(h.port, { nonce: NONCE });
    assert.deepEqual(first.reply, { ok: true, os: "linux", stage0: true });
    const replayed = hubProof(SECRET, HUB.node, SELF.node, NONCE, first.challenge!.nonce);
    first.sock.destroy();
    // Same hub nonce, but the listener's nonce is new: the old proof no longer fits.
    const second = await asHub(h.port, { nonce: NONCE, proofLine: JSON.stringify({ proof: replayed }) });
    assert.notEqual(second.challenge!.nonce, first.challenge!.nonce);
    assert.equal((second.reply!.error as { code: string }).code, "badProof");
    second.sock.destroy();
    assert.equal(h.spawned.length, 1);
  } finally { await h.listener.stop(); }
});

test("a hubs.json entry without a secret answers noSecret before any challenge", async () => {
  const h = await start({}, [{ node: HUB.node, name: HUB.name }]);
  try {
    const r = await asHub(h.port);
    assert.equal(r.challenge, undefined);
    assert.equal((r.first!.error as { code: string }).code, "noSecret");
    assert.equal(h.spawned.length, 0);
  } finally { await h.listener.stop(); }
});

test("a proof that does not arrive within the header's deadline is refused", async () => {
  const h = await start({ headerTimeoutMs: 300 });
  try {
    const sock = net.connect({ host: "127.0.0.1", port: h.port });
    sock.on("error", () => {});
    const read = lines(sock);
    await new Promise(r => sock.once("connect", r));
    sock.write(header());
    const challenge = JSON.parse((await read.next())!) as Record<string, unknown>;
    assert.ok(challenge.challenge);
    const reply = JSON.parse((await read.next())!) as { error: { code: string } };
    assert.equal(reply.error.code, "badProof");
    sock.destroy();
    assert.equal(h.spawned.length, 0);
  } finally { await h.listener.stop(); }
});

// ---------------------------------------------------------------------------------------------
// Windows behind the distro's node: the header target "windows" (docs/design/ssh-to-tailnet-wizard.md)

const WIN_EXE = "/mnt/c/Users/me/AppData/Local/Programs/HIRD/hird.exe";

test("the header target windows is accepted exactly; any other shape is refused", () => {
  assert.deepEqual(parseHeader(JSON.stringify({ target: "windows", env: {}, stage0Bytes: 10, nonce: NONCE })),
    { target: "windows", env: [], stage0Bytes: 10, nonce: NONCE });
  for (const target of ["Windows", " windows", { windows: {} }, ["windows"], { wsl: { distro: "Ubuntu" }, windows: {} }]) {
    assert.equal(typeof parseHeader(JSON.stringify({ target, env: {}, stage0Bytes: 10, nonce: NONCE })), "string", JSON.stringify(target));
  }
});

test("plan: windows runs the Windows HIRD's local-daemon without stage 0, only inside WSL", () => {
  const h = { target: "windows" as const, env: [["HIRD_A", "1"]] as Array<[string, string]>, stage0Bytes: 9, nonce: NONCE };
  const base = { selfConnect: { program: "/node", args: ["/hirdd.mjs", "connect"] }, wslExe: "wsl.exe", env: { X: "1", WSLENV: "WT_SESSION:HIRD_A/u" } };
  const ok = plan(h, { ...base, platform: "linux", inWsl: true }, { exe: WIN_EXE });
  assert.deepEqual(ok, {
    program: WIN_EXE, args: ["local-daemon"], stage0: false, os: "windows",
    env: { X: "1", HIRD_A: "1", WSLENV: "WT_SESSION:HIRD_A/u" },
  });
  const linux = plan(h, { ...base, platform: "linux", inWsl: false }, { exe: WIN_EXE });
  assert.ok("error" in linux && linux.error === "badRequest" && /not a WSL distro/.test(linux.message), JSON.stringify(linux));
  const win = plan(h, { ...base, platform: "win32", inWsl: false });
  assert.ok("error" in win && win.error === "badRequest", JSON.stringify(win));
  const mac = plan(h, { ...base, platform: "darwin", inWsl: false });
  assert.ok("error" in mac && mac.error === "badRequest");
  const missing = plan(h, { ...base, platform: "linux", inWsl: true }, { error: "unavailable", message: "no HIRD" });
  assert.deepEqual(missing, { error: "unavailable", message: "no HIRD" });
  assert.equal(withWslEnv({}, ["HIRD_A", "HIRD_B"]), "HIRD_A:HIRD_B");
  assert.equal(withWslEnv({}, []), undefined);
  assert.equal(withWslEnv({ WSLENV: "A/p:" }, ["A", "B"]), "A/p:B");
});

test("windows through the distro's node: after the proof, one interop child is bridged and the reply says no stage 0", async () => {
  let looked = 0;
  let found: WindowsHird = { exe: WIN_EXE };
  const h = await start({ inWsl: true, wslOwnNode: () => true, windowsHird: async () => { looked++; return found; } });
  try {
    // A hub with the wrong secret: nothing is looked up, nothing starts.
    const bad = await asHub(h.port, { secret: "3b".repeat(32), extra: { target: "windows" } });
    assert.equal((bad.reply!.error as { code: string }).code, "badProof");
    bad.sock.destroy();
    assert.equal(looked, 0, "Windows is looked for only after the hub proved itself");

    const { reply, listenerOk, sock, read } = await asHub(h.port, { extra: { target: "windows", env: { HIRD_A: "1" } }, after: "hello" });
    assert.ok(listenerOk, "the distro node's secret is proved");
    assert.deepEqual(reply, { ok: true, os: "windows", stage0: false });
    assert.equal(looked, 1);
    assert.equal(h.spawned.length, 1, "one child");
    const { program, args, env, child } = h.spawned[0]!;
    assert.equal(program, WIN_EXE);
    assert.deepEqual(args, ["local-daemon"]);
    assert.equal(env.HIRD_A, "1");
    assert.equal(env.WSLENV, "HIRD_A");
    // Bytes after the proof reach the child; the child's reach the hub.
    let got = "";
    child.stdin.on("data", d => { got += d.toString(); });
    await waitFor(() => got === "hello");
    child.stdout.write("from windows\n");
    assert.equal(await read.next(), "from windows");
    sock.destroy();
    await waitFor(() => child.killed);

    // Not installed / interop off: the listener's sentence, and nothing starts.
    found = { error: "unavailable", message: "HIRD is not installed on Windows on this PC." };
    const refused = await asHub(h.port, { extra: { target: "windows" } });
    assert.deepEqual(refused.reply, { error: { code: "unavailable", message: "HIRD is not installed on Windows on this PC." } });
    refused.sock.destroy();
    assert.equal(h.spawned.length, 1);
  } finally { await h.listener.stop(); }
});

test("windows on a listener that is not in WSL is a badRequest, and nothing is looked up", async () => {
  let looked = 0;
  const h = await start({ windowsHird: async () => { looked++; return { exe: WIN_EXE }; } });
  try {
    const { reply, sock } = await asHub(h.port, { extra: { target: "windows" } });
    assert.equal((reply!.error as { code: string }).code, "badRequest");
    sock.destroy();
    assert.equal(looked, 0);
    assert.equal(h.spawned.length, 0);
  } finally { await h.listener.stop(); }
});

const SYS32 = "/mnt/c/Windows/System32";
const recordOf = (dir: string): RunResult => ({ code: 0, stdout: `\r\n${HIRD_UNINSTALL_KEY}\r\n    InstallLocation    REG_SZ    ${dir}\r\n\r\n`, stderr: "" });

function fakeDeps(over: Partial<WindowsHirdDeps> & { reg?: RunResult; wslpath?: (arg: string) => RunResult; files?: string[]; ownCmd?: boolean } = {}): WindowsHirdDeps & { calls: Array<{ argv: string[]; cwd?: string }> } {
  const calls: Array<{ argv: string[]; cwd?: string }> = [];
  const reg = over.reg ?? recordOf("C:\\Users\\me\\AppData\\Local\\Programs\\HIRD\\");
  return {
    calls,
    run: async (program, args, _timeoutMs, cwd) => {
      calls.push({ argv: [program, ...args], ...(cwd ? { cwd } : {}) });
      if (program === `${SYS32}/cmd.exe` && over.ownCmd === false) return { code: null, stdout: "", stderr: "", failure: "ENOENT" };
      if (program.endsWith("cmd.exe")) return reg;
      if (program === "wslpath") return over.wslpath ? over.wslpath(args[1]!) : { code: 0, stdout: `${windowsToWslPath(args[1]!)}\n`, stderr: "" };
      return { code: null, stdout: "", stderr: "", failure: "ENOENT" };
    },
    interop: over.interop ?? (() => true),
    isFile: p => (over.files ?? [WIN_EXE]).includes(p),
    isDir: over.isDir ?? (p => p === SYS32),
  };
}

test("findWindowsHird: Windows Setup's record of the installed HIRD, read in UTF-8, as a WSL path", async () => {
  const d = fakeDeps();
  assert.deepEqual(await findWindowsHird(d), { exe: WIN_EXE });
  assert.deepEqual(d.calls[0], { argv: ["wslpath", "-u", "C:\\Windows\\System32"] });
  // Windows' own cmd.exe, from its own folder, switched to UTF-8 before reg.exe prints.
  assert.deepEqual(d.calls[1], { argv: [`${SYS32}/cmd.exe`, "/d", "/c", REG_QUERY_LINE], cwd: SYS32 });
  assert.equal(REG_QUERY_LINE, `chcp 65001>nul & reg.exe query ${HIRD_UNINSTALL_KEY} /v InstallLocation`);
  assert.ok(!/[\s"]/.test(HIRD_UNINSTALL_KEY), "the key needs no quoting inside cmd's line");
  assert.deepEqual(d.calls[2], { argv: ["wslpath", "-u", "C:\\Users\\me\\AppData\\Local\\Programs\\HIRD\\hird.exe"] });

  // A Windows user with a non-ASCII name: the path survives whole.
  const joao = "/mnt/c/Users/João/AppData/Local/Programs/HIRD/hird.exe";
  const nonAscii = fakeDeps({ reg: recordOf("C:\\Users\\João\\AppData\\Local\\Programs\\HIRD\\"), files: [joao] });
  assert.deepEqual(await findWindowsHird(nonAscii), { exe: joao });
  assert.deepEqual(nonAscii.calls[2]!.argv, ["wslpath", "-u", "C:\\Users\\João\\AppData\\Local\\Programs\\HIRD\\hird.exe"]);

  const off = await findWindowsHird(fakeDeps({ interop: () => false }));
  assert.ok("error" in off && /interop is off/.test(off.message), JSON.stringify(off));

  const none = await findWindowsHird(fakeDeps({ reg: { code: 1, stdout: "", stderr: "ERROR: The system was unable to find the specified registry key or value." } }));
  assert.ok("error" in none && none.error === "unavailable" && /not installed on Windows/.test(none.message), JSON.stringify(none));

  const gone = await findWindowsHird(fakeDeps({ files: [] }));
  assert.ok("error" in gone && /not installed on Windows/.test(gone.message), "a record whose hird.exe is gone");

  // No wslpath: the /mnt/<drive> rule.
  const noWslpath = await findWindowsHird(fakeDeps({ wslpath: () => ({ code: null, stdout: "", stderr: "", failure: "ENOENT" }) }));
  assert.deepEqual(noWslpath, { exe: WIN_EXE });

  // Windows not in C:\\Windows: cmd.exe from PATH.
  const elsewhere = fakeDeps({ ownCmd: false });
  assert.deepEqual(await findWindowsHird(elsewhere), { exe: WIN_EXE });
  assert.deepEqual(elsewhere.calls[2]!.argv.slice(0, 1), ["cmd.exe"]);
  const noSys32 = fakeDeps({ isDir: () => false });
  assert.deepEqual(await findWindowsHird(noSys32), { exe: WIN_EXE });
  assert.deepEqual(noSys32.calls[1], { argv: ["cmd.exe", "/d", "/c", REG_QUERY_LINE] }, "no folder that is not there");

  // A timeout of the interop call is said as such.
  const slow = await findWindowsHird(fakeDeps({ reg: { code: null, stdout: "", stderr: "", failure: "timeout" } }));
  assert.ok("error" in slow && /cannot ask Windows/.test(slow.message) && !slow.notInstalled, JSON.stringify(slow));
  for (const r of [none, gone]) assert.ok("error" in r && r.notInstalled === true, "a genuine not-installed is marked");
});

test("a found Windows HIRD is remembered while its file exists; a refusal is not", async () => {
  let t = 0;
  let calls = 0;
  let result: WindowsHird = { error: "unavailable", message: "no" };
  let exists = true;
  const get = cachedWindowsHird(async () => { calls++; return result; }, () => exists, 1000, () => t);
  assert.ok("error" in await get());
  assert.ok("error" in await get());
  assert.equal(calls, 2, "a refusal is asked again");
  result = { exe: WIN_EXE };
  assert.deepEqual(await get(), { exe: WIN_EXE });
  t = 500;
  assert.deepEqual(await get(), { exe: WIN_EXE });
  assert.equal(calls, 3, "remembered");
  exists = false;
  result = { error: "unavailable", message: "gone" };
  assert.ok("error" in await get(), "its file went away: asked again");
  assert.equal(calls, 4);
  exists = true;
  result = { exe: WIN_EXE };
  await get();
  t = 2000;
  await get();
  assert.equal(calls, 6, "asked again once the time is up");
});

test("a Windows lookup that does not finish in time is answered unavailable", async () => {
  const h = await start({ inWsl: true, wslOwnNode: () => true, windowsHirdTimeoutMs: 50, windowsHird: () => new Promise(() => {}) });
  try {
    const { reply, sock } = await asHub(h.port, { extra: { target: "windows" } });
    assert.equal((reply!.error as { code: string }).code, "unavailable");
    assert.match((reply!.error as { message: string }).message, /did not say in time/);
    sock.destroy();
    assert.equal(h.spawned.length, 0);
  } finally { await h.listener.stop(); }
});

test("InstallLocation, Windows paths and the interop marker are read as WSL shows them", () => {
  assert.equal(parseInstallLocation("\r\nHKEY_CURRENT_USER\\x\r\n    InstallLocation    REG_SZ    D:\\Apps\\HIRD Beta\\\r\n"), "D:\\Apps\\HIRD Beta\\");
  assert.equal(parseInstallLocation("    DisplayName    REG_SZ    HIRD\r\n"), undefined);
  assert.equal(windowsToWslPath("C:\\Users\\me\\hird.exe"), "/mnt/c/Users/me/hird.exe");
  assert.equal(windowsToWslPath("\\\\?\\D:\\HIRD\\hird.exe"), "/mnt/d/HIRD/hird.exe");
  for (const bad of ["\\\\server\\share\\hird.exe", "/usr/bin/hird", "hird.exe", "C:hird.exe"]) assert.equal(windowsToWslPath(bad), undefined, bad);
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "hirdd-interop-"));
  const on = path.join(dir, "WSLInterop");
  const late = path.join(dir, "WSLInterop-late");
  assert.equal(interopEnabled([on, late]), false, "not registered");
  fs.writeFileSync(late, "disabled\ninterpreter /init\n");
  assert.equal(interopEnabled([on, late]), false, "registered but disabled");
  fs.writeFileSync(late, "enabled\ninterpreter /init\nflags: PF\n");
  assert.equal(interopEnabled([on, late]), true);
});
