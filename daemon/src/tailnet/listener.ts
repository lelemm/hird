// `hirdd listen`: the target side of the tailnet transport (docs/decisions/tailnet-transport.md,
// docs/threat-model.md#network-exposure).
//
// It binds TCP port 47381 on exactly the addresses `tailscale status --json` reports for this
// machine (`Self.TailscaleIPs`), never a wildcard or a LAN address, and re-checks them every
// 30 s. Each connection is named by `tailscale whois` before a byte is read from it, and only a
// node of this machine's own login that carries no tags is heard. The hub's identity comes from
// whois, never from the client. `~/.hird/hubs.json` then says whether that hub owns this target
// (ownership between the user's own hubs). Then both ends prove they hold the secret the hub
// generated for this target at enrolment (docs/decisions/tailnet-hub-secret.md): the listener
// answers the header with a challenge (its nonce and proof), the hub answers with its proof, and
// only then is anything started. The whois check names a machine; the secret names the hub's
// HIRD on it, and this listener as HIRD's. The hub sends one header line naming the target on
// this machine, the proofs are exchanged, the hub gets one reply line, and the connection becomes
// the stream of one child: stage 0 (`sh -c 'eval "$(dd …)"'`), `wsl.exe … --exec sh -c …` for a WSL distro
// of a Windows PC, this installation's own `hirdd connect` for the Windows host, or, in a WSL
// distro with its own Tailscale node, the PC's Windows HIRD (`hird.exe local-daemon`) through WSL
// interop for the header target `"windows"`. One connection is one child; nothing else is opened
// (invariant 1), and nothing listens on the Windows side.

import { spawn as nodeSpawn } from "node:child_process";
import { createHmac, randomBytes, timingSafeEqual } from "node:crypto";
import * as fs from "node:fs";
import * as net from "node:net";
import * as os from "node:os";
import * as path from "node:path";
import type { Readable, Writable } from "node:stream";
import { run, type RunResult } from "../util/exec.js";
import { buildToRun, installedBuilds } from "./builds.js";

export const TAILNET_PORT = 47381;
/** How often the machine's Tailscale addresses are checked while Tailscale is up. */
export const RECHECK_MS = 30_000;
/** Back-off while Tailscale is unavailable: from 2 s, doubling, up to the re-check period. */
const BACKOFF_MIN_MS = 2_000;
export const MAX_PENDING = 8;
export const WHOIS_TIMEOUT_MS = 10_000;
export const HEADER_TIMEOUT_MS = 15_000;
export const MAX_HEADER_BYTES = 16 * 1024;
/** The longest the Windows HIRD lookup may take: the hub waits 15 s for the reply line. */
export const WINDOWS_HIRD_TIMEOUT_MS = 10_000;
const MAX_ENV = 64;
const MAX_STAGE0 = 65_536;
/** How much of one child's standard error reaches the log. */
const MAX_CHILD_STDERR = 16 * 1024;
/** How long an error reply waits for the hub to close before the socket is destroyed. */
const ERROR_LINGER_MS = 5_000;
/** How often the listener looks for a newer installed build while no connection is active. */
export const SELF_UPDATE_MS = 60_000;

export type ErrorCode = "notOwner" | "notSetUp" | "noSecret" | "badProof" | "badRequest" | "unavailable";
export type TargetSpec = "host" | "windows" | { wsl: { distro: string; user: string | null } };

/** The PC's Windows HIRD as a distro reaches it through interop, or why it cannot. */
export type WindowsHird = { exe: string } | {
  error: ErrorCode; message: string;
  /** Windows answered and HIRD is not installed there (not a timeout or a failed call). */
  notInstalled?: boolean;
};
export interface Header {
  target: TargetSpec;
  env: Array<[string, string]>;
  stage0Bytes: number;
  /** The hub's nonce (`N_h`), 64 hex digits. */
  nonce: string;
}

/** Runs the `tailscale` CLI with these arguments (status, whois). */
export type TailscaleRunner = (args: string[], timeoutMs: number) => Promise<RunResult>;

/** What a spawned child must offer to be bridged. */
export interface BridgeChild {
  stdin: Writable | null;
  stdout: Readable | null;
  stderr: Readable | null;
  kill(signal?: NodeJS.Signals): boolean;
  once(event: "spawn", fn: () => void): unknown;
  once(event: "error", fn: (e: Error) => void): unknown;
  once(event: "close", fn: () => void): unknown;
}
export type Spawner = (program: string, args: string[], env: NodeJS.ProcessEnv) => BridgeChild;

export interface ListenerConfig {
  home: string;
  tailscale: TailscaleRunner;
  spawn: Spawner;
  platform: NodeJS.Platform;
  /** This process runs inside WSL (Linux only). Windows owns the PC's tailnet addresses unless
   *  the distro runs its own Tailscale node. */
  inWsl: boolean;
  /** Inside WSL: the distro's own Linux `tailscale` CLI and its own tailscaled socket exist. */
  wslOwnNode?: () => boolean;
  /** This installation's `hirdd connect` (Windows host target). */
  selfConnect: { program: string; args: string[] };
  /** `wsl.exe` (Windows only). */
  wslExe: string;
  /** Inside WSL: finds the PC's Windows HIRD for the header target `"windows"`, on each such
   *  connection ([`findWindowsHird`]). */
  windowsHird?: () => Promise<WindowsHird>;
  /** How long that lookup may take before the hub hears `unavailable` ([`WINDOWS_HIRD_TIMEOUT_MS`]). */
  windowsHirdTimeoutMs?: number;
  env: NodeJS.ProcessEnv;
  log: (line: string) => void;
  port?: number;
  recheckMs?: number;
  whoisTimeoutMs?: number;
  headerTimeoutMs?: number;
  maxPending?: number;
  /** This build. With it, `listen.json` is written while bound and the listener looks for a
   *  newer installed build every `selfUpdateMs` (when `onNewerBuild` is set). */
  build?: string;
  selfUpdateMs?: number;
  /** A newer build than `build` is installed and no connection is active. */
  onNewerBuild?: (build: string) => void;
}

// ---------------------------------------------------------------------------------------------
// Pure parts

/** `Self.TailscaleIPs`, the machine's own login and its stable node id (`Self.ID`, the `T` of
 *  the proof) from `tailscale status --json`. */
export function parseStatus(stdout: string): { ips: string[]; login: string; node: string } | undefined {
  let d: unknown;
  try { d = JSON.parse(stdout); } catch { return undefined; }
  if (!isObject(d) || !isObject(d.Self)) return undefined;
  if (typeof d.BackendState === "string" && d.BackendState !== "Running") return undefined;
  const ips = Array.isArray(d.Self.TailscaleIPs) ? d.Self.TailscaleIPs.filter((ip): ip is string => typeof ip === "string" && net.isIP(ip) !== 0) : [];
  const uid = d.Self.UserID;
  const users = isObject(d.User) ? d.User : {};
  const user = (typeof uid === "number" || typeof uid === "string") ? users[String(uid)] : undefined;
  const login = isObject(user) && typeof user.LoginName === "string" ? user.LoginName : "";
  const node = typeof d.Self.ID === "string" ? d.Self.ID : "";
  if (ips.length === 0 || !login || !node) return undefined;
  return { ips, login, node };
}

/** The peer named by `tailscale whois --json`. */
export interface Peer { login: string; tagged: boolean; node: string; name: string }

export function parseWhois(stdout: string): Peer | undefined {
  let d: unknown;
  try { d = JSON.parse(stdout); } catch { return undefined; }
  if (!isObject(d) || !isObject(d.Node) || !isObject(d.UserProfile)) return undefined;
  const login = d.UserProfile.LoginName;
  const node = d.Node.StableID;
  if (typeof login !== "string" || !login || typeof node !== "string" || !node) return undefined;
  const tags = d.Node.Tags;
  const tagged = Array.isArray(tags) ? tags.length > 0 : tags !== undefined && tags !== null;
  const rawName = typeof d.Node.Name === "string" ? d.Node.Name : "";
  return { login, tagged, node, name: rawName.replace(/\.$/, "") };
}

/** Only a node of this machine's own login, untagged, is heard. */
export function admits(peer: Peer | undefined, selfLogin: string): boolean {
  return !!peer && !peer.tagged && !!selfLogin && peer.login.toLowerCase() === selfLogin.toLowerCase();
}

/** The `whois` argument for a peer: `ip:port`, `[ipv6]:port`. */
export function whoisAddress(ip: string, port: number): string {
  const bare = ip.startsWith("::ffff:") && net.isIPv4(ip.slice(7)) ? ip.slice(7) : ip;
  return net.isIPv6(bare) ? `[${bare}]:${port}` : `${bare}:${port}`;
}

const ENV_KEY = /^HIRD_[A-Z0-9_]+$/;
// eslint-disable-next-line no-control-regex
const CONTROL = /[\u0000-\u001f\u007f]/;

function validWord(s: unknown): s is string {
  return typeof s === "string" && s.length > 0 && s.length <= 256 && !CONTROL.test(s) && !s.startsWith("-");
}

/** The connection header, validated strictly; a string is why it was refused. */
export function parseHeader(line: string): Header | string {
  let d: unknown;
  try { d = JSON.parse(line); } catch { return "the connection header is not JSON"; }
  if (!isObject(d)) return "the connection header is not an object";
  let target: TargetSpec;
  if (d.target === "host") target = "host";
  else if (d.target === "windows") target = "windows";
  else if (isObject(d.target) && isObject(d.target.wsl) && Object.keys(d.target).length === 1) {
    const { distro, user } = d.target.wsl;
    if (!validWord(distro)) return "the WSL distro name is not valid";
    if (user !== null && user !== undefined && !validWord(user)) return "the WSL user name is not valid";
    target = { wsl: { distro, user: user ?? null } };
  } else return "the connection header names no target";
  const env: Array<[string, string]> = [];
  if (d.env !== undefined) {
    if (!isObject(d.env)) return "env is not an object";
    const entries = Object.entries(d.env);
    if (entries.length > MAX_ENV) return `more than ${MAX_ENV} env entries`;
    for (const [k, v] of entries) {
      if (!ENV_KEY.test(k)) return `env name ${JSON.stringify(k)} is not allowed`;
      if (typeof v !== "string" || /[\n\r']/.test(v) || v.includes("\0")) return `env value of ${k} is not allowed`;
      env.push([k, v]);
    }
  }
  const n = d.stage0Bytes;
  if (typeof n !== "number" || !Number.isInteger(n) || n < 1 || n > MAX_STAGE0) return "stage0Bytes is not an integer from 1 to 65536";
  if (typeof d.nonce !== "string" || !HEX64.test(d.nonce)) return "the connection header has no nonce (is HIRD on the hub up to date?)";
  return { target, env, stage0Bytes: n, nonce: d.nonce };
}

// ---------------------------------------------------------------------------------------------
// The proof (docs/decisions/tailnet-hub-secret.md)

const HEX64 = /^[0-9a-fA-F]{64}$/;
/** A secret as `hubs.json` keeps it: 64 lowercase hex digits (32 bytes). */
export const SECRET_HEX = /^[0-9a-f]{64}$/;

function hmacHex(secretHex: string, message: string): string {
  return createHmac("sha256", Buffer.from(secretHex, "hex")).update(message, "utf8").digest("hex");
}

/** The listener's proof: `HMAC("hird-tailnet listener\n"+H+"\n"+T+"\n"+N_h+"\n"+N_l)`, hex. */
export function listenerProof(secretHex: string, hub: string, target: string, hubNonce: string, listenerNonce: string): string {
  return hmacHex(secretHex, `hird-tailnet listener\n${hub}\n${target}\n${hubNonce}\n${listenerNonce}`);
}

/** The hub's proof: `HMAC("hird-tailnet hub\n"+H+"\n"+T+"\n"+N_l+"\n"+N_h)`, hex. */
export function hubProof(secretHex: string, hub: string, target: string, hubNonce: string, listenerNonce: string): string {
  return hmacHex(secretHex, `hird-tailnet hub\n${hub}\n${target}\n${listenerNonce}\n${hubNonce}`);
}

/** Whether `given` (hex) is the `expected` proof (hex), compared in constant time. */
export function proofMatches(expected: string, given: unknown): boolean {
  if (typeof given !== "string" || !HEX64.test(given)) return false;
  return timingSafeEqual(Buffer.from(expected, "hex"), Buffer.from(given, "hex"));
}

/** The program stage 0 runs as: it reads exactly `n` bytes of the stream and evaluates them. */
export function stage0Program(n: number): string {
  return `eval "$(dd bs=1 count=${n} 2>/dev/null)"`;
}

export function stage0Argv(header: Header): string[] {
  return ["-c", stage0Program(header.stage0Bytes), "hird-stage0", ...header.env.map(([k, v]) => `${k}=${v}`)];
}

/** `WSLENV` naming `names` too, so Windows processes started through interop see them. */
export function withWslEnv(env: NodeJS.ProcessEnv, names: string[]): string | undefined {
  const have = (env.WSLENV ?? "").split(":").filter(Boolean);
  const known = new Set(have.map(e => e.split("/")[0]));
  const all = [...have, ...names.filter(n => !known.has(n))];
  return all.length ? all.join(":") : undefined;
}

/** What runs for this header on this platform, or the refusal. `windows` is what
 *  [`ListenerConfig.windowsHird`] found, for the target `"windows"` inside WSL. */
export function plan(header: Header, cfg: Pick<ListenerConfig, "platform" | "selfConnect" | "wslExe" | "env"> & { inWsl?: boolean }, windows?: WindowsHird):
  | { program: string; args: string[]; env: NodeJS.ProcessEnv; stage0: boolean; os?: "windows" }
  | { error: ErrorCode; message: string } {
  if (header.target === "windows") {
    if (cfg.platform !== "linux" || !cfg.inWsl) {
      return { error: "badRequest", message: cfg.platform === "win32"
        ? "this listener is Windows itself: ask for the host target"
        : "this machine is not a WSL distro, so it has no Windows side to reach" };
    }
    if (!windows) return { error: "unavailable", message: "this listener cannot look for HIRD on Windows" };
    if ("error" in windows) return windows;
    // As the native Windows host: no stage 0, the Windows HIRD's own bridge to its `hirdd`.
    // The header's variables reach the Windows process through WSLENV.
    const names = header.env.map(([k]) => k);
    const wslenv = withWslEnv(cfg.env, names);
    const env = { ...cfg.env, ...Object.fromEntries(header.env), ...(wslenv ? { WSLENV: wslenv } : {}) };
    return { program: windows.exe, args: ["local-daemon"], env, stage0: false, os: "windows" };
  }
  if (cfg.platform === "win32") {
    if (header.target === "host") {
      // Stage 0 is POSIX; the Windows host runs this installation's own bridge.
      return { program: cfg.selfConnect.program, args: cfg.selfConnect.args, env: { ...cfg.env, ...Object.fromEntries(header.env) }, stage0: false };
    }
    const { distro, user } = header.target.wsl;
    // As crates/hird-transport/src/wsl.rs: `--exec` runs sh directly, so the program is one
    // argument and no login shell re-splits it.
    const args = ["-d", distro, ...(user ? ["-u", user] : []), "--exec", "sh", ...stage0Argv(header)];
    return { program: cfg.wslExe, args, env: cfg.env, stage0: true };
  }
  if (header.target !== "host") return { error: "badRequest", message: "this machine is not Windows and has no WSL targets" };
  return { program: "sh", args: stage0Argv(header), env: cfg.env, stage0: true };
}

// ---------------------------------------------------------------------------------------------
// hubs.json

/** A hub this machine serves. `secret` (64 lowercase hex) is the one the hub generated at
 *  enrolment; an entry without one cannot connect (`noSecret`). It is never logged or shown. */
export interface HubEntry { node: string; name: string; secret?: string }

export function hubsPath(home: string): string {
  return path.join(home, "hubs.json");
}

/** The hubs this machine serves; `undefined` when the file is missing. Throws when unreadable. */
export function readHubs(home: string): HubEntry[] | undefined {
  let text: string;
  try { text = fs.readFileSync(hubsPath(home), "utf8"); } catch (e) {
    if ((e as NodeJS.ErrnoException).code === "ENOENT") return undefined;
    throw e;
  }
  const d: unknown = JSON.parse(text);
  if (!isObject(d) || !Array.isArray(d.hubs)) throw new Error("hubs.json has no hubs list");
  return d.hubs.flatMap((h): HubEntry[] => isObject(h) && typeof h.node === "string" && h.node
    ? [{
      node: h.node,
      name: typeof h.name === "string" && h.name ? h.name : h.node,
      ...(typeof h.secret === "string" && SECRET_HEX.test(h.secret) ? { secret: h.secret } : {}),
    }] : []);
}

/** Writes hubs.json user-only (`0600` in a `0700` directory), atomically, secrets included. */
export function writeHubs(home: string, hubs: HubEntry[]): void {
  fs.mkdirSync(home, { recursive: true, mode: 0o700 });
  if (process.platform !== "win32") fs.chmodSync(home, 0o700);
  const file = hubsPath(home);
  const tmp = `${file}.${process.pid}.tmp`;
  fs.writeFileSync(tmp, JSON.stringify({ hubs }, null, 2) + "\n", { mode: 0o600 });
  if (process.platform !== "win32") fs.chmodSync(tmp, 0o600);
  fs.renameSync(tmp, file);
}

// ---------------------------------------------------------------------------------------------
// listen.json: the running listener says it is bound (read by tailnet/enroll and the hand-over)

export interface ListenState { pid: number; build: string; addresses: string[]; atMs: number }

export function listenStatePath(home: string): string {
  return path.join(home, "listen.json");
}

export function readListenState(home: string): ListenState | undefined {
  try {
    const d: unknown = JSON.parse(fs.readFileSync(listenStatePath(home), "utf8"));
    if (!isObject(d) || typeof d.pid !== "number" || !Number.isInteger(d.pid) || d.pid <= 0) return undefined;
    return {
      pid: d.pid,
      build: typeof d.build === "string" ? d.build : "",
      addresses: Array.isArray(d.addresses) ? d.addresses.filter((a): a is string => typeof a === "string") : [],
      atMs: typeof d.atMs === "number" ? d.atMs : 0,
    };
  } catch { return undefined; }
}

/** Writes listen.json user-only, atomically. */
export function writeListenState(home: string, state: ListenState): void {
  fs.mkdirSync(home, { recursive: true, mode: 0o700 });
  const file = listenStatePath(home);
  const tmp = `${file}.${process.pid}.tmp`;
  fs.writeFileSync(tmp, JSON.stringify(state) + "\n", { mode: 0o600 });
  if (process.platform !== "win32") fs.chmodSync(tmp, 0o600);
  fs.renameSync(tmp, file);
}

/** Removes listen.json when it is this process's (`pid`). */
export function clearListenState(home: string, pid: number): void {
  if (readListenState(home)?.pid !== pid) return;
  try { fs.unlinkSync(listenStatePath(home)); } catch { /* gone */ }
}

export function pidAlive(pid: number): boolean {
  try { process.kill(pid, 0); return true; } catch (e) { return (e as NodeJS.ErrnoException).code === "EPERM"; }
}

/** The newer build the listener should hand over to: only while no connection is active. */
export function selfUpdateDue(active: number, own: string, installed: readonly string[]): string | undefined {
  if (active > 0) return undefined;
  const run = buildToRun(installed, own);
  return run === own ? undefined : run;
}

// ---------------------------------------------------------------------------------------------
// The listener

export class TailnetListener {
  private readonly servers = new Map<string, net.Server>();
  private selfLogin = "";
  private selfNode = "";
  private pending = 0;
  private timer: NodeJS.Timeout | undefined;
  private backoff = BACKOFF_MIN_MS;
  private stopped = false;
  private wslLogged = false;
  private readonly children = new Set<BridgeChild>();
  private readonly sockets = new Set<net.Socket>();
  private updateTimer: NodeJS.Timeout | undefined;
  private stateKey = "";
  private paused = false;

  constructor(private readonly cfg: ListenerConfig) {}

  /** Connections being checked or bridged now. */
  get active(): number { return this.pending + this.children.size; }

  private get port(): number { return this.cfg.port ?? TAILNET_PORT; }

  /** Starts checking addresses and binding. Resolves after the first check. */
  async start(): Promise<void> {
    await this.refresh();
    if (this.cfg.build && this.cfg.onNewerBuild) {
      this.updateTimer = setInterval(() => this.checkForUpdate(), this.cfg.selfUpdateMs ?? SELF_UPDATE_MS);
      this.updateTimer.unref?.();
    }
  }

  /** Hands a newer installed build to `onNewerBuild` when no connection is active. */
  checkForUpdate(): void {
    if (this.stopped || this.paused || !this.cfg.build || !this.cfg.onNewerBuild) return;
    const newer = selfUpdateDue(this.active, this.cfg.build, installedBuilds(this.cfg.home));
    if (newer) {
      this.cfg.log(`hirdd listen: build ${newer} is installed; handing over from ${this.cfg.build}`);
      this.cfg.onNewerBuild(newer);
    }
  }

  /** Closes every listening socket and stops re-checking (a hand-over to a newer build);
   *  `resume` binds again. Bridged connections are not touched. */
  async pause(): Promise<void> {
    this.paused = true;
    if (this.timer) { clearTimeout(this.timer); this.timer = undefined; }
    await Promise.all([...this.servers.values()].map(s => new Promise<void>(r => s.close(() => r()))));
    this.servers.clear();
    this.publishState();
  }

  async resume(): Promise<void> {
    this.paused = false;
    await this.refresh();
  }

  /** listen.json follows what is bound: written while bound, removed when nothing is. */
  private publishState(): void {
    if (!this.cfg.build) return;
    const addresses = this.stopped ? [] : this.bound().map(b => whoisAddress(b.address, b.port)).sort();
    const key = addresses.join(",");
    if (key === this.stateKey) return;
    this.stateKey = key;
    try {
      if (addresses.length === 0) clearListenState(this.cfg.home, process.pid);
      else writeListenState(this.cfg.home, { pid: process.pid, build: this.cfg.build, addresses, atMs: Date.now() });
    } catch (e) {
      this.cfg.log(`hirdd listen: cannot write ${listenStatePath(this.cfg.home)}: ${(e as Error).message}`);
    }
  }

  /** The addresses and ports bound now. */
  bound(): Array<{ address: string; port: number }> {
    return [...this.servers.values()].flatMap(s => {
      const a = s.address();
      return a && typeof a === "object" ? [{ address: a.address, port: a.port }] : [];
    });
  }

  async stop(): Promise<void> {
    this.stopped = true;
    if (this.timer) clearTimeout(this.timer);
    if (this.updateTimer) clearInterval(this.updateTimer);
    for (const c of this.children) c.kill();
    for (const s of this.sockets) s.destroy();
    await Promise.all([...this.servers.values()].map(s => new Promise<void>(r => s.close(() => r()))));
    this.servers.clear();
    this.publishState();
  }

  /** One check of the machine's addresses; binds new ones and closes vanished ones. */
  async refresh(): Promise<void> {
    if (this.timer) { clearTimeout(this.timer); this.timer = undefined; }
    if (this.paused) return;
    const recheck = this.cfg.recheckMs ?? RECHECK_MS;
    if (this.cfg.platform === "linux" && this.cfg.inWsl && !(this.cfg.wslOwnNode?.() ?? false)) {
      // A distro without its own tailscaled: the Windows side owns these addresses (mirrored
      // networking shows them here too). Listen nowhere, and look again later.
      if (!this.wslLogged) this.cfg.log("hirdd listen: inside WSL with no Tailscale node of its own; the Windows side listens for this PC");
      this.wslLogged = true;
      this.closeAll();
      this.publishState();
      this.schedule(false, recheck);
      return;
    }
    this.wslLogged = false;
    const res = await this.cfg.tailscale(["status", "--json"], WHOIS_TIMEOUT_MS);
    if (this.stopped) return;
    const status = res.code === 0 ? parseStatus(res.stdout) : undefined;
    let ok = !!status;
    if (!status) {
      this.cfg.log(`hirdd listen: Tailscale is not available (${res.failure ?? (res.code !== 0 ? `exit ${res.code}` : "not running")}); retrying`);
      // Keep the current listeners: addresses that stopped working simply see no traffic, and
      // they are rechecked as soon as Tailscale answers again.
    } else {
      this.selfLogin = status.login;
      this.selfNode = status.node;
      const want = new Set(status.ips);
      for (const [ip, server] of this.servers) {
        if (!want.has(ip)) {
          this.servers.delete(ip);
          server.close();
          this.cfg.log(`hirdd listen: stopped listening on ${ip}`);
        }
      }
      for (const ip of want) {
        if (this.servers.has(ip)) continue;
        if (!(await this.bind(ip))) ok = false;
        if (this.stopped) return;
      }
    }
    if (this.stopped) return;
    this.publishState();
    if (this.paused) return;
    this.schedule(ok, recheck);
  }

  private schedule(ok: boolean, recheck: number): void {
    const delay = ok ? recheck : Math.min(this.backoff, recheck);
    this.backoff = ok ? BACKOFF_MIN_MS : Math.min(this.backoff * 2, recheck);
    this.timer = setTimeout(() => void this.refresh(), delay);
    this.timer.unref?.();
  }

  private closeAll(): void {
    for (const [ip, server] of this.servers) {
      server.close();
      this.cfg.log(`hirdd listen: stopped listening on ${ip}`);
    }
    this.servers.clear();
  }

  private bind(ip: string): Promise<boolean> {
    return new Promise(resolve => {
      const server = net.createServer({ pauseOnConnect: true }, sock => this.accept(sock));
      const fail = (e: Error) => {
        this.cfg.log(`hirdd listen: cannot listen on ${ip}:${this.port}: ${e.message}`);
        server.close();
        resolve(false);
      };
      server.once("error", fail);
      server.listen({ host: ip, port: this.port, exclusive: true, ipv6Only: net.isIPv6(ip) }, () => {
        server.off("error", fail);
        server.on("error", e => this.cfg.log(`hirdd listen: ${ip}: ${e.message}`));
        if (this.stopped || this.paused) { server.close(); resolve(false); return; }
        this.servers.set(ip, server);
        this.cfg.log(`hirdd listen: listening on ${whoisAddress(ip, this.port)}`);
        resolve(true);
      });
    });
  }

  private accept(sock: net.Socket): void {
    sock.on("error", () => {});
    if (this.pending >= (this.cfg.maxPending ?? MAX_PENDING)) {
      sock.destroy();
      return;
    }
    this.pending++;
    this.sockets.add(sock);
    sock.once("close", () => this.sockets.delete(sock));
    let released = false;
    const release = () => { if (!released) { released = true; this.pending--; } };
    sock.once("close", release);
    void this.check(sock, release).catch(e => {
      this.cfg.log(`hirdd listen: ${(e as Error).message}`);
      release();
      sock.destroy();
    });
  }

  private async check(sock: net.Socket, release: () => void): Promise<void> {
    const ip = sock.remoteAddress;
    const port = sock.remotePort;
    if (!ip || !port) { sock.destroy(); return; }
    const timeout = this.cfg.whoisTimeoutMs ?? WHOIS_TIMEOUT_MS;
    const res = await withDeadline(this.cfg.tailscale(["whois", "--json", whoisAddress(ip, port)], timeout), timeout);
    if (sock.destroyed) return;
    const peer = res && res.code === 0 ? parseWhois(res.stdout) : undefined;
    if (!peer || !admits(peer, this.selfLogin)) {
      this.cfg.log(`hirdd listen: refused ${whoisAddress(ip, port)} (${peer ? (peer.tagged ? "tagged node" : "another login") : "not named by whois"})`);
      sock.destroy();
      return;
    }
    // One deadline covers the header and the hub's proof.
    const deadline = Date.now() + (this.cfg.headerTimeoutMs ?? HEADER_TIMEOUT_MS);
    const read = await readHeaderLine(sock, deadline - Date.now());
    if (sock.destroyed) return;
    if ("error" in read) {
      this.reply(sock, { code: "badRequest", message: read.error }, release);
      return;
    }
    // Ownership first, so a hub that does not own the target hears which hub does.
    let hubs: HubEntry[] | undefined;
    try { hubs = readHubs(this.cfg.home); } catch (e) {
      this.reply(sock, { code: "unavailable", message: `This machine's HIRD hub list (${hubsPath(this.cfg.home)}) cannot be read: ${(e as Error).message}` }, release);
      return;
    }
    const machine = os.hostname();
    if (!hubs) {
      this.reply(sock, { code: "notSetUp", message: `${machine} is not set up for a HIRD hub over the tailnet. Add it from the hub.` }, release);
      return;
    }
    const entry = hubs.find(h => h.node === peer.node);
    if (!entry) {
      const names = hubs.map(h => h.name);
      const owners = names.length ? names.join(", ") : "no hub";
      this.reply(sock, { code: "notOwner", message: `${machine} belongs to ${owners}, not to ${peer.name || peer.node}.`, hubs: names }, release);
      return;
    }
    if (!entry.secret) {
      this.reply(sock, { code: "noSecret", message: `${machine} has no secret for ${peer.name || peer.node}. Use Use Tailscale or Add machine on the hub again.` }, release);
      return;
    }
    const header = parseHeader(read.line);
    if (typeof header === "string") {
      this.reply(sock, { code: "badRequest", message: header }, release);
      return;
    }
    // The proof: this listener's first, then the hub's, within the header's deadline.
    const listenerNonce = randomBytes(32).toString("hex");
    const proof = listenerProof(entry.secret, peer.node, this.selfNode, header.nonce, listenerNonce);
    sock.write(JSON.stringify({ challenge: { nonce: listenerNonce, proof } }) + "\n");
    const answer = await readHeaderLine(sock, deadline - Date.now(), read.rest);
    if (sock.destroyed) return;
    let given: unknown;
    if (!("error" in answer)) {
      try { const d: unknown = JSON.parse(answer.line); given = isObject(d) ? d.proof : undefined; } catch { given = undefined; }
    }
    if ("error" in answer || !proofMatches(hubProof(entry.secret, peer.node, this.selfNode, header.nonce, listenerNonce), given)) {
      this.reply(sock, { code: "badProof", message: `${peer.name || peer.node} could not prove it is the hub this machine was set up for.` }, release);
      return;
    }
    // Windows behind this distro's node: look for its HIRD now, once the hub has proved itself.
    const windows = header.target === "windows" && this.cfg.platform === "linux" && this.cfg.inWsl && this.cfg.windowsHird
      ? (await withDeadline(this.cfg.windowsHird().catch((e: unknown): WindowsHird => ({ error: "unavailable", message: `cannot look for HIRD on Windows: ${(e as Error).message}` })), this.cfg.windowsHirdTimeoutMs ?? WINDOWS_HIRD_TIMEOUT_MS))
        ?? { error: "unavailable", message: "Windows on this PC did not say in time where HIRD is installed. Try again." }
      : undefined;
    if (sock.destroyed) return;
    const p = plan(header, this.cfg, windows);
    if ("error" in p) {
      this.reply(sock, { code: p.error, message: p.message }, release);
      return;
    }
    let child: BridgeChild;
    try { child = this.cfg.spawn(p.program, p.args, p.env); } catch (e) {
      this.reply(sock, { code: "unavailable", message: `cannot start ${p.program}: ${(e as Error).message}` }, release);
      return;
    }
    const started = await new Promise<Error | undefined>(resolve => {
      child.once("spawn", () => resolve(undefined));
      child.once("error", e => resolve(e));
    });
    if (started) {
      this.reply(sock, { code: "unavailable", message: `cannot start ${p.program}: ${started.message}` }, release);
      return;
    }
    if (sock.destroyed) { child.kill(); return; }
    const os_ = p.os ?? (this.cfg.platform === "win32" ? "windows" : this.cfg.platform === "darwin" ? "darwin" : "linux");
    sock.write(JSON.stringify({ ok: true, os: os_, stage0: p.stage0 }) + "\n");
    release();
    const target = header.target === "host" ? "host" : header.target === "windows" ? "Windows through interop" : `WSL ${header.target.wsl.distro}`;
    this.cfg.log(`hirdd listen: ${peer.name || peer.node} connected (${target})`);
    this.bridge(sock, child, answer.rest, `${peer.name || peer.node} ${target}`);
  }

  private reply(sock: net.Socket, error: { code: ErrorCode; message: string; hubs?: string[] }, release: () => void): void {
    release();
    this.cfg.log(`hirdd listen: ${error.code}: ${error.message}`);
    sock.end(JSON.stringify({ error }) + "\n");
    setTimeout(() => sock.destroy(), ERROR_LINGER_MS).unref?.();
  }

  private bridge(sock: net.Socket, child: BridgeChild, rest: Buffer, label: string): void {
    this.children.add(child);
    let done = false;
    const end = () => {
      if (done) return;
      done = true;
      this.children.delete(child);
      child.kill();
      sock.destroy();
    };
    child.stdin?.on("error", () => {});
    child.stdout?.on("error", () => {});
    if (rest.length) child.stdin?.write(rest);
    if (child.stdin) sock.pipe(child.stdin);
    if (child.stdout) child.stdout.pipe(sock);
    let logged = 0;
    child.stderr?.on("data", (chunk: Buffer) => {
      if (logged >= MAX_CHILD_STDERR) return;
      const text = chunk.subarray(0, MAX_CHILD_STDERR - logged).toString("utf8");
      logged += chunk.length;
      for (const line of text.split(/\r?\n/)) if (line) this.cfg.log(`hirdd listen: [${label}] ${line}`);
      if (logged >= MAX_CHILD_STDERR) this.cfg.log(`hirdd listen: [${label}] (further standard error dropped)`);
    });
    sock.once("close", end);
    child.once("close", () => {
      // Whatever the child wrote is flushed before the socket closes.
      if (done) return;
      done = true;
      this.children.delete(child);
      sock.end();
      setTimeout(() => sock.destroy(), ERROR_LINGER_MS).unref?.();
    });
  }
}

/** Reads one `\n`-terminated line of at most `MAX_HEADER_BYTES`, starting with the bytes already
 *  read (`initial`); keeps what follows it. */
export function readHeaderLine(sock: net.Socket, timeoutMs: number, initial: Buffer = Buffer.alloc(0)): Promise<{ line: string; rest: Buffer } | { error: string }> {
  return new Promise(resolve => {
    const chunks: Buffer[] = [];
    let size = 0;
    let done = false;
    const finish = (r: { line: string; rest: Buffer } | { error: string }) => {
      if (done) return;
      done = true;
      clearTimeout(timer);
      sock.off("data", onData);
      sock.off("end", onEnd);
      sock.off("close", onEnd);
      sock.pause();
      resolve(r);
    };
    const onData = (chunk: Buffer) => {
      const nl = chunk.indexOf(0x0a);
      if (nl >= 0 && size + nl <= MAX_HEADER_BYTES) {
        chunks.push(chunk.subarray(0, nl));
        const raw = Buffer.concat(chunks);
        const line = new TextDecoder("utf-8", { fatal: true });
        try { finish({ line: line.decode(raw), rest: chunk.subarray(nl + 1) }); } catch { finish({ error: "the connection header is not UTF-8" }); }
        return;
      }
      size += chunk.length;
      chunks.push(chunk);
      if (size > MAX_HEADER_BYTES) finish({ error: `the connection header is longer than ${MAX_HEADER_BYTES} bytes` });
    };
    const onEnd = () => finish({ error: "the connection ended before its header" });
    const timer = setTimeout(() => finish({ error: "no connection header in time" }), Math.max(0, timeoutMs));
    if (initial.length) onData(initial);
    if (done) return;
    sock.on("data", onData);
    sock.once("end", onEnd);
    sock.once("close", onEnd);
    sock.resume();
  });
}

function withDeadline<T>(p: Promise<T>, ms: number): Promise<T | undefined> {
  return new Promise(resolve => {
    const t = setTimeout(() => resolve(undefined), ms);
    p.then(v => { clearTimeout(t); resolve(v); }, () => { clearTimeout(t); resolve(undefined); });
  });
}

function isObject(v: unknown): v is Record<string, unknown> {
  return typeof v === "object" && v !== null && !Array.isArray(v);
}

// ---------------------------------------------------------------------------------------------
// Process wiring

/** Linux inside WSL. */
export function runningInWsl(): boolean {
  if (process.platform !== "linux") return false;
  try { if (fs.existsSync("/proc/sys/fs/binfmt_misc/WSLInterop")) return true; } catch { /* ignore */ }
  return os.release().toLowerCase().includes("microsoft");
}

/** The interop handler's registration: present and `enabled` while WSL interop is on. */
export const WSL_INTEROP_FILES = ["/proc/sys/fs/binfmt_misc/WSLInterop", "/proc/sys/fs/binfmt_misc/WSLInterop-late"];

/** Whether WSL interop is on: Windows programs can run from this distro. */
export function interopEnabled(files: string[] = WSL_INTEROP_FILES): boolean {
  return files.some(f => {
    try { return fs.readFileSync(f, "utf8").split("\n")[0]!.trim() === "enabled"; } catch { return false; }
  });
}

/** Where Windows Setup records the installed HIRD for the Windows user (installer/hird.iss
 *  AppId; docs/install.md "What goes where"). */
export const HIRD_UNINSTALL_KEY = "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\{D4E51E77-CEB5-41FA-9AE5-81FBD3469914}_is1";

/** `InstallLocation` from `reg.exe query <key> /v InstallLocation`. */
export function parseInstallLocation(stdout: string): string | undefined {
  for (const line of stdout.split(/\r?\n/)) {
    const m = /^\s*InstallLocation\s+REG_(?:EXPAND_)?SZ\s+(.+?)\s*$/.exec(line);
    if (m) return m[1];
  }
  return undefined;
}

/** `C:\\x\\y` → `/mnt/c/x/y` (as crates/hird-hub/src/transfer.rs `windows_to_wsl_path`): used
 *  only when `wslpath` is missing. */
export function windowsToWslPath(p: string): string | undefined {
  const m = /^(?:\\\\\?\\)?([A-Za-z]):([\\/].*)?$/.exec(p);
  if (!m) return undefined;
  return `/mnt/${m[1]!.toLowerCase()}${(m[2] ?? "").replace(/\\/g, "/")}`;
}

export interface WindowsHirdDeps {
  /** Runs a program (cmd.exe through interop, wslpath), in `cwd` when given. */
  run: (program: string, args: string[], timeoutMs: number, cwd?: string) => Promise<RunResult>;
  interop: () => boolean;
  /** Whether a regular file is at this path. */
  isFile: (p: string) => boolean;
  /** Whether a directory is at this path. */
  isDir?: (p: string) => boolean;
}

const NO_WINDOWS_HIRD = "HIRD is not installed on Windows on this PC for the Windows user who started this distro. Install it on Windows first.";
/** One interop call. The whole lookup stays well inside the hub's 15 s wait for the reply. */
const INTEROP_MS = 4_000;
/** One `wslpath` (no interop). */
const WSLPATH_MS = 2_000;

/** The `cmd.exe` program line that prints the record in UTF-8: through a pipe `reg.exe` writes
 *  the OEM code page (cp850 on pt-BR), so `C:\Users\João\…` would not survive as UTF-8.
 *  The key has no spaces and no quotes, so interop's quoting of this one argument and `cmd /c`'s
 *  stripping of it leave it as written. */
export const REG_QUERY_LINE = `chcp 65001>nul & reg.exe query ${HIRD_UNINSTALL_KEY} /v InstallLocation`;

/** The PC's Windows HIRD as this distro reaches it: the same rule as the `windowsInterop`
 *  transport (the WSL-side path of the installed Windows `hird.exe`), found from the
 *  installation Windows Setup records for the Windows user interop runs as. Runs one `cmd.exe`
 *  (with `reg.exe` in it) through interop and `wslpath` here; nothing else. */
export async function findWindowsHird(deps: WindowsHirdDeps): Promise<WindowsHird> {
  if (!deps.interop()) {
    return { error: "unavailable", message: "Windows interop is off in this distro, so it cannot reach Windows on this PC. Turn it on ([interop] enabled=true in /etc/wsl.conf) and restart the distro." };
  }
  // Windows' own cmd.exe, run from its own folder (a Windows working directory keeps cmd quiet,
  // and a service's PATH may lack the Windows folders); cmd.exe from PATH when Windows is not
  // in C:\Windows.
  const conv = await deps.run("wslpath", ["-u", "C:\\Windows\\System32"], WSLPATH_MS);
  const sys32 = (conv.code === 0 && conv.stdout.trim()) || windowsToWslPath("C:\\Windows\\System32")!;
  const here = (deps.isDir ?? (() => true))(sys32);
  const args = ["/d", "/c", REG_QUERY_LINE];
  let res = here ? await deps.run(`${sys32}/cmd.exe`, args, INTEROP_MS, sys32) : { code: null, stdout: "", stderr: "", failure: "ENOENT" } as RunResult;
  if (res.failure === "ENOENT") res = await deps.run("cmd.exe", args, INTEROP_MS, here ? sys32 : undefined);
  if (res.code !== 0) {
    if (res.failure && res.failure !== "ENOENT") return { error: "unavailable", message: `cannot ask Windows where HIRD is installed: ${res.failure}` };
    return { error: "unavailable", message: NO_WINDOWS_HIRD, notInstalled: true };
  }
  const dir = parseInstallLocation(res.stdout);
  if (!dir) return { error: "unavailable", message: NO_WINDOWS_HIRD, notInstalled: true };
  const winExe = `${dir.replace(/[\\/]+$/, "")}\\hird.exe`;
  const exeConv = await deps.run("wslpath", ["-u", winExe], WSLPATH_MS);
  const exe = exeConv.code === 0 && exeConv.stdout.trim() ? exeConv.stdout.trim() : windowsToWslPath(winExe);
  if (!exe || !deps.isFile(exe)) return { error: "unavailable", message: NO_WINDOWS_HIRD, notInstalled: true };
  return { exe };
}

/** How long a found Windows HIRD is used without asking Windows again (while its file exists). */
export const WINDOWS_HIRD_CACHE_MS = 5 * 60_000;

/** [`findWindowsHird`] remembering what it found: a connection within `ttlMs` whose `hird.exe`
 *  still exists starts it at once, with no interop call. A refusal is never remembered. */
export function cachedWindowsHird(find: () => Promise<WindowsHird>, isFile: (p: string) => boolean, ttlMs = WINDOWS_HIRD_CACHE_MS, now: () => number = Date.now): () => Promise<WindowsHird> {
  let found: { exe: string; at: number } | undefined;
  return async () => {
    if (found && now() - found.at < ttlMs && isFile(found.exe)) return { exe: found.exe };
    found = undefined;
    const r = await find();
    if ("exe" in r) found = { exe: r.exe, at: now() };
    return r;
  };
}

const TAILSCALED_SOCKETS = ["/run/tailscale/tailscaled.sock", "/var/run/tailscale/tailscaled.sock"];

/** Inside WSL: the distro's own Linux `tailscale` CLI and tailscaled socket, never Windows'
 *  `tailscale.exe` through interop (nothing under `/mnt/`, nothing ending in `.exe`). */
export function wslOwnTailscale(env: NodeJS.ProcessEnv, sockets: string[] = TAILSCALED_SOCKETS): { program: string; socket: string } | undefined {
  const socket = sockets.find(s => { try { return fs.statSync(s).isSocket(); } catch { return false; } });
  if (!socket) return undefined;
  for (const dir of (env.PATH ?? "").split(":")) {
    if (!dir.startsWith("/") || dir.startsWith("/mnt/")) continue;
    const file = path.join(dir, "tailscale");
    try {
      const real = fs.realpathSync(file);
      if (real.startsWith("/mnt/") || real.toLowerCase().endsWith(".exe")) continue;
      fs.accessSync(real, fs.constants.X_OK);
      if (!fs.statSync(real).isFile()) continue;
      return { program: real, socket };
    } catch { continue; }
  }
  return undefined;
}

/** The `tailscale` CLI: on PATH, else where the official installers put it. Inside WSL, only the
 *  distro's own CLI, pinned to the distro's own tailscaled socket. */
export function tailscaleRunner(env: NodeJS.ProcessEnv, platform: NodeJS.Platform = process.platform, inWsl = false): TailscaleRunner {
  if (platform === "linux" && inWsl) {
    return async (args, timeoutMs) => {
      const own = wslOwnTailscale(env);
      if (!own) return { code: null, stdout: "", stderr: "", failure: "no Tailscale node in this distro" };
      return run(own.program, [`--socket=${own.socket}`, ...args], { env, timeoutMs, maxBytes: 8 * 1024 * 1024 });
    };
  }
  const candidates = ["tailscale"];
  if (platform === "win32") candidates.push(path.join(env.ProgramFiles ?? "C:\\Program Files", "Tailscale", "tailscale.exe"));
  if (platform === "darwin") candidates.push("/Applications/Tailscale.app/Contents/MacOS/Tailscale", "/usr/local/bin/tailscale", "/opt/homebrew/bin/tailscale");
  let found: string | undefined;
  return async (args, timeoutMs) => {
    let last: RunResult | undefined;
    for (const program of found ? [found] : candidates) {
      const r = await run(program, args, { env, timeoutMs, maxBytes: 8 * 1024 * 1024 });
      if (r.failure === "ENOENT") { last = r; continue; }
      found = program;
      return r;
    }
    found = undefined;
    return last ?? { code: null, stdout: "", stderr: "", failure: "ENOENT" };
  };
}

export const nodeSpawner: Spawner = (program, args, env) =>
  nodeSpawn(program, args, { env, stdio: ["pipe", "pipe", "pipe"], windowsHide: true, shell: false });

/** `hirdd listen`: runs until a signal. `HIRD_LISTEN_SUPERVISED=1` (set by the user service
 *  HIRD installs) lets it exit for a newer installed build: the service manager starts it again
 *  through the launcher, which runs the newest. On Windows (a Run value, no supervisor) it
 *  starts the newest itself and exits once that one is bound. */
function isFile(p: string): boolean {
  try { return fs.statSync(p).isFile(); } catch { return false; }
}

/** [`findWindowsHird`] on this machine, as the listener and `tailnet/probe` run it. */
export function defaultWindowsHird(env: NodeJS.ProcessEnv): () => Promise<WindowsHird> {
  return () => findWindowsHird({
    run: (program, args, timeoutMs, cwd) => run(program, args, { env, timeoutMs, cwd: cwd ?? "/" }),
    interop: () => interopEnabled(),
    isFile,
    isDir: p => { try { return fs.statSync(p).isDirectory(); } catch { return false; } },
  });
}

export async function runListen(env: NodeJS.ProcessEnv, home: string, script: string, build?: string): Promise<void> {
  const inWsl = runningInWsl();
  const log = (line: string) => { process.stderr.write(`${new Date().toISOString()} ${line}\n`); };
  let handingOver = false;
  const failed = new Set<string>();
  const listener: TailnetListener = new TailnetListener({
    home,
    tailscale: tailscaleRunner(env, process.platform, inWsl),
    spawn: nodeSpawner,
    platform: process.platform,
    inWsl,
    wslOwnNode: () => wslOwnTailscale(env) !== undefined,
    selfConnect: { program: process.execPath, args: [...process.execArgv, script, "connect"] },
    wslExe: path.join(env.SystemRoot ?? env.windir ?? "C:\\Windows", "System32", "wsl.exe"),
    ...(inWsl ? { windowsHird: cachedWindowsHird(defaultWindowsHird(env), isFile) } : {}),
    env,
    log,
    ...(build ? { build } : {}),
    onNewerBuild: newer => {
      if (handingOver || failed.has(newer)) return;
      if (process.platform === "win32") {
        handingOver = true;
        void (async () => {
          const { handOverWindows } = await import("./service.js");
          const ok = await handOverWindows({ home, env, runtime: process.execPath, newer, listener, log });
          if (ok) { await listener.stop(); process.exit(0); }
          failed.add(newer);
          handingOver = false;
        })();
      } else if (env.HIRD_LISTEN_SUPERVISED === "1") {
        handingOver = true;
        void listener.stop().then(() => process.exit(0));
      }
    },
  });
  for (const sig of ["SIGTERM", "SIGINT", "SIGHUP"] as const) {
    process.on(sig, () => void listener.stop().then(() => process.exit(0)));
  }
  await listener.start();
  // Keep the process (a service) alive even while nothing is bound.
  setInterval(() => {}, 1 << 30);
}
