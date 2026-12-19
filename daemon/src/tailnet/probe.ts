// `tailnet/probe` (docs/03-protocol.md#tailnet-enrolment, docs/design/ssh-to-tailnet-wizard.md,
// "What the probe asks"): what moving this target to Tailscale would need, read only.
//
// It writes nothing, installs nothing, starts nothing and never changes linger (owner,
// 2026-12-18). It reads: the machine's own Tailscale (inside WSL only the distro's own CLI and
// tailscaled socket, never `tailscale.exe`), the service manager and linger, `hubs.json` (hub
// nodes and names, never secrets), whether HIRD's listener runs, WSL facts (distro, networking
// mode, the PC's name through interop `hostname.exe`, whether tailscaled starts with the
// distro, whether the PC's Windows HIRD can be found through interop), and, when the hub names one, whether a key is in `authorized_keys`. The only
// side effect is a test bind of port 47381 on the addresses the listener would bind, closed at
// once.

import * as fs from "node:fs";
import * as net from "node:net";
import * as os from "node:os";
import * as path from "node:path";
import type {
  TailnetProbeParams, TailnetProbePort, TailnetProbeResult, TailnetProbeService, TailnetProbeTailscale, TailnetProbeWsl,
} from "../protocol/generated/types.js";
import { RpcError } from "../protocol/rpc.js";
import type { RunResult } from "../util/exec.js";
import { defaultWindowsHird, readHubs, TAILNET_PORT, type TailscaleRunner, type WindowsHird } from "./listener.js";
import { holdsKey } from "./ssh-key.js";

export type ProbeRunner = (program: string, args: string[]) => Promise<RunResult>;

/** What a test bind found. */
export type BindOutcome = "free" | "inUse" | "unavailable";

export interface ProbeDeps {
  home: string;
  platform: NodeJS.Platform;
  inWsl: boolean;
  env: NodeJS.ProcessEnv;
  user: string;
  hostname: string;
  /** The machine's own `tailscale` (inside WSL: only the distro's own, pinned to its socket). */
  tailscale: TailscaleRunner;
  /** systemctl, loginctl, wslinfo, hostname.exe, ss. */
  run: ProbeRunner;
  /** HIRD's listener runs and is bound now. */
  listening: () => boolean;
  /** Binds `ip:port` and closes it at once. */
  testBind: (ip: string, port: number) => Promise<BindOutcome>;
  /** WSL interop is on. */
  interop: () => boolean;
  /** Inside WSL: finds the PC's Windows HIRD as the listener does for the header target
   *  `"windows"` (read only: one `cmd.exe` through interop). */
  windowsHird?: () => Promise<WindowsHird>;
  authorizedKeys: string;
  port?: number;
}

const KEY = /^[A-Za-z0-9+/]+={0,3}$/;

function isObject(v: unknown): v is Record<string, unknown> {
  return typeof v === "object" && v !== null && !Array.isArray(v);
}

function firstLine(r: RunResult): string {
  return ((r.stderr || r.stdout).trim().split(/\r?\n/)[0] ?? "").trim() || r.failure || (r.code === null ? "did not run" : `exit ${r.code}`);
}

/** The machine's own Tailscale from `tailscale status --json`, and its addresses. */
export function probeTailscale(res: RunResult): { tailscale: TailnetProbeTailscale; ips: string[] } {
  if (res.code === null) {
    if (res.failure === "ENOENT" || res.failure === "no Tailscale node in this distro") {
      return { tailscale: { state: "missing", tagged: false }, ips: [] };
    }
    return { tailscale: { state: "stopped", tagged: false, detail: `Tailscale did not answer (${res.failure ?? "no answer"})` }, ips: [] };
  }
  let d: unknown;
  try { d = JSON.parse(res.stdout); } catch { d = undefined; }
  const state = isObject(d) && typeof d.BackendState === "string" ? d.BackendState : "";
  if (!isObject(d) || !state) {
    return { tailscale: { state: "stopped", tagged: false, detail: firstLine(res) }, ips: [] };
  }
  if (state === "NeedsLogin" || state === "NeedsMachineAuth" || state === "NoState") {
    return { tailscale: { state: "needsLogin", tagged: false }, ips: [] };
  }
  if (state !== "Running") {
    return { tailscale: { state: "stopped", tagged: false, detail: `Tailscale is ${state}` }, ips: [] };
  }
  const self = isObject(d.Self) ? d.Self : {};
  const node = typeof self.ID === "string" && self.ID ? self.ID : undefined;
  const host = typeof self.DNSName === "string" && self.DNSName ? self.DNSName.replace(/\.$/, "") : undefined;
  const uid = self.UserID;
  const userId = typeof uid === "number" || typeof uid === "string" ? String(uid) : undefined;
  const users = isObject(d.User) ? d.User : {};
  const user = userId !== undefined ? users[userId] : undefined;
  const login = isObject(user) && typeof user.LoginName === "string" && user.LoginName ? user.LoginName : undefined;
  const tags = self.Tags;
  const tagged = Array.isArray(tags) ? tags.length > 0 : tags !== undefined && tags !== null;
  const ips = Array.isArray(self.TailscaleIPs) ? self.TailscaleIPs.filter((ip): ip is string => typeof ip === "string" && net.isIP(ip) !== 0) : [];
  return {
    tailscale: { state: "running", tagged, ...(node ? { node } : {}), ...(host ? { host } : {}), ...(login ? { login } : {}), ...(userId ? { userId } : {}) },
    ips,
  };
}

/** `ss -Hltnp 'sport = :P'` → whether a Linux socket listens there, and its program. */
export function parseSs(stdout: string): { seen: boolean; holder?: string } {
  const lines = stdout.split(/\r?\n/).map(l => l.trim()).filter(Boolean);
  if (lines.length === 0) return { seen: false };
  for (const l of lines) {
    const m = /users:\(\("([^"]+)",pid=(\d+)/.exec(l);
    if (m) return { seen: true, holder: `${m[1]} (pid ${m[2]})` };
  }
  return { seen: true };
}

/** `loginctl show-user u -p Linger`. */
export function parseLinger(r: RunResult): "on" | "off" | "unknown" {
  if (r.code !== 0) return "unknown";
  const v = /^Linger=(yes|no)$/m.exec(r.stdout)?.[1];
  return v === "yes" ? "on" : v === "no" ? "off" : "unknown";
}

/** `systemctl is-enabled tailscaled`: `enabled` → true; another answer → false; no answer → unknown. */
export function parseIsEnabled(r: RunResult): boolean | undefined {
  if (r.code === null) return undefined;
  const v = r.stdout.trim().split(/\r?\n/)[0]?.trim() ?? "";
  if (v === "enabled" || v === "enabled-runtime" || v === "static" || v === "alias") return true;
  if (v === "") return undefined;
  return false;
}

async function probeService(d: ProbeDeps): Promise<TailnetProbeService> {
  if (d.platform === "win32") return { kind: "windows" };
  if (d.platform === "darwin") return { kind: "launchd" };
  const sd = await d.run("systemctl", ["--user", "show-environment"]);
  if (sd.code !== 0) return { kind: "none", detail: `systemctl --user: ${firstLine(sd)}` };
  const linger = parseLinger(await d.run("loginctl", ["show-user", d.user, "-p", "Linger"]));
  return { kind: "systemd", linger };
}

async function probePort(d: ProbeDeps, ips: string[], networkingMode: string | undefined): Promise<TailnetProbePort> {
  if (d.listening()) return { state: "ours" };
  if (ips.length === 0) return { state: "notChecked" };
  const port = d.port ?? TAILNET_PORT;
  let inUse = false;
  let checked = false;
  for (const ip of ips) {
    const r = await d.testBind(ip, port);
    if (r === "inUse") inUse = true;
    if (r !== "unavailable") checked = true;
  }
  if (!inUse) return { state: checked ? "free" : "notChecked" };
  if (d.platform !== "linux") return { state: "other" };
  const ss = await d.run("ss", ["-Hltnp", `sport = :${port}`]);
  const seen = ss.code === 0 ? parseSs(ss.stdout) : undefined;
  if (seen && !seen.seen && d.inWsl && networkingMode === "mirrored") return { state: "windows" };
  return { state: "other", ...(seen?.holder ? { holder: seen.holder } : {}) };
}

async function probeWsl(d: ProbeDeps): Promise<TailnetProbeWsl> {
  const [mode, pc, boot] = await Promise.all([
    d.run("wslinfo", ["--networking-mode"]),
    d.interop() ? d.run("hostname.exe", []) : Promise.resolve<RunResult>({ code: null, stdout: "", stderr: "", failure: "interop is off" }),
    d.run("systemctl", ["is-enabled", "tailscaled"]),
  ]);
  const networkingMode = mode.code === 0 ? mode.stdout.trim().split(/\r?\n/)[0]?.trim() : undefined;
  const pcName = (pc.code === 0 ? pc.stdout.trim().split(/\r?\n/)[0]?.trim() : undefined) || d.hostname || undefined;
  const atBoot = parseIsEnabled(boot);
  // Whether Windows behind this distro could be reached: only asked while interop is on.
  const win = d.interop() && d.windowsHird ? await d.windowsHird().catch(() => undefined) : undefined;
  return {
    distro: d.env.WSL_DISTRO_NAME ?? "",
    ...(networkingMode ? { networkingMode } : {}),
    ...(pcName ? { pcName } : {}),
    interop: d.interop(),
    ...(atBoot !== undefined ? { tailscaledAtBoot: atBoot } : {}),
    // Found, or genuinely not installed; a timeout or a failed call says nothing.
    ...(win && "exe" in win ? { windowsHird: true } : win?.notInstalled ? { windowsHird: false } : {}),
  };
}

function probeKey(d: ProbeDeps, key: string): "present" | "absent" | "unknown" {
  let text: string;
  try { text = fs.readFileSync(d.authorizedKeys, "utf8"); } catch (e) {
    return (e as NodeJS.ErrnoException).code === "ENOENT" ? "absent" : "unknown";
  }
  return text.split("\n").some(l => holdsKey(l.replace(/\r$/, ""), key)) ? "present" : "absent";
}

function osName(p: NodeJS.Platform): string {
  return p === "win32" ? "windows" : p === "darwin" ? "macos" : p;
}

/** The probe. Throws only for invalid params. */
export async function probe(d: ProbeDeps, params: TailnetProbeParams | undefined): Promise<TailnetProbeResult> {
  const key = params?.key?.key;
  if (key !== undefined && (typeof key !== "string" || key.length < 16 || !KEY.test(key))) {
    throw new RpcError("invalid_params", "invalid key");
  }
  const wslP = d.inWsl ? probeWsl(d) : Promise.resolve(undefined);
  const [status, service, wsl] = await Promise.all([d.tailscale(["status", "--json"], 10_000), probeService(d), wslP]);
  const { tailscale, ips } = probeTailscale(status);
  const port = await probePort(d, ips, wsl?.networkingMode ?? undefined);
  let hubs: Array<{ node: string; name: string }> = [];
  try { hubs = (readHubs(d.home) ?? []).map(h => ({ node: h.node, name: h.name })); } catch { hubs = []; }
  return {
    os: osName(d.platform),
    hostname: d.hostname,
    user: d.user,
    tailscale,
    service,
    port,
    listening: d.listening(),
    hubs,
    ...(wsl ? { wsl } : {}),
    ...(key !== undefined ? { key: probeKey(d, key) } : {}),
  };
}

/** A test bind of `ip:port`, closed at once. */
export function testBind(ip: string, port: number): Promise<BindOutcome> {
  return new Promise(resolve => {
    const server = net.createServer();
    server.once("error", (e: NodeJS.ErrnoException) => resolve(e.code === "EADDRINUSE" || e.code === "EACCES" ? "inUse" : "unavailable"));
    server.listen({ host: ip, port, exclusive: true }, () => server.close(() => resolve("free")));
  });
}

/** WSL interop is registered (`WSLInterop`, or `WSLInterop-late` on newer WSL). */
export function interopOn(): boolean {
  try {
    return fs.readdirSync("/proc/sys/fs/binfmt_misc").some(f => f === "WSLInterop" || f.startsWith("WSLInterop-"));
  } catch { return false; }
}

export function defaultProbeDeps(o: {
  home: string; env: NodeJS.ProcessEnv; platform: NodeJS.Platform; inWsl: boolean; user: string;
  tailscale: TailscaleRunner; run: ProbeRunner; listening: () => boolean;
}): ProbeDeps {
  return {
    ...o,
    hostname: os.hostname(),
    testBind,
    interop: interopOn,
    ...(o.inWsl ? { windowsHird: defaultWindowsHird(o.env) } : {}),
    authorizedKeys: path.join(os.homedir(), ".ssh", "authorized_keys"),
  };
}
