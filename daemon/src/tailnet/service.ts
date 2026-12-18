// `tailnet/enroll` and `tailnet/release` (docs/03-protocol.md#tailnet-enrolment,
// docs/decisions/tailnet-transport.md): this machine serves a hub over Tailscale.
//
// Enrol checks Tailscale, records the hub in `~/.hird/hubs.json`, and installs and starts
// `hirdd listen` as a service of this user — never root:
//
// - Linux (and a WSL distro with its own Tailscale node): a systemd user unit
//   (`~/.config/systemd/user/hird-listen.service`) whose ExecStart is a launcher script,
//   `$HIRD_HOME/bin/hird-listen`, that runs the newest installed `hirdd` with the runtime that
//   enrolled it. Linger is checked; when it is off and cannot be turned on without a password,
//   the result says which command turns it on.
// - Windows: a per-user Run value, `HIRD listener`, and the listener started detached now.
// - macOS: a LaunchAgent, `~/Library/LaunchAgents/dev.hird.listen.plist`, running the launcher.
//
// The listener writes `$HIRD_HOME/listen.json` while it is bound; enrol waits for it.
// Release removes the hub, and with no hub left stops and removes the service.
// HIRD changes nothing that needs root, and fixes no `needs` entry itself.

import { spawn } from "node:child_process";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import type { TailnetEnrollHub, TailnetEnrollResult, TailnetNeed, TailnetReleaseResult } from "../protocol/generated/types.js";
import { RpcError } from "../protocol/rpc.js";
import { run as runProgram, type RunResult } from "../util/exec.js";
import { buildNumber, buildToRun, bundlePath, installedBuilds } from "./builds.js";
import {
  clearListenState, hubsPath, pidAlive, readHubs, readListenState, runningInWsl,
  tailscaleRunner, writeHubs, SECRET_HEX, type HubEntry, type TailnetListener, type TailscaleRunner,
} from "./listener.js";

export const UNIT_NAME = "hird-listen.service";
export const LAUNCHER_NAME = "hird-listen";
export const RUN_KEY = "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run";
export const RUN_VALUE = "HIRD listener";
export const LAUNCH_AGENT_LABEL = "dev.hird.listen";
/** How long enrol waits for the listener to say it is bound. */
export const LISTEN_WAIT_MS = 10_000;
/** How long a Windows hand-over waits for the newer listener to be bound. */
export const HANDOVER_WAIT_MS = 20_000;
/** After release answers, the listener is stopped (it may carry the very connection). */
export const RELEASE_STOP_DELAY_MS = 2_000;
const LOG_ROTATE_BYTES = 4 * 1024 * 1024;

export type Runner = (program: string, args: string[]) => Promise<RunResult>;

export interface ServiceDeps {
  /** `HIRD_HOME`. */
  home: string;
  env: NodeJS.ProcessEnv;
  platform: NodeJS.Platform;
  inWsl: boolean;
  /** The user's home folder (`~/.config`, `~/Library`). */
  homeDir: string;
  user: string;
  uid: number;
  /** The runtime this daemon runs on (`process.execPath`). */
  runtime: string;
  /** This build's `hirdd.mjs`. */
  bundle: string;
  build: string;
  tailscale: TailscaleRunner;
  /** systemctl, loginctl, reg, launchctl. */
  run: Runner;
  /** Starts `program args` detached, its output appended to `logFile`; resolves to its pid. */
  spawnDetached: (program: string, args: string[], logFile: string) => Promise<number | undefined>;
  alive: (pid: number) => boolean;
  sleep: (ms: number) => Promise<void>;
  /** Runs `fn` once the current request has been answered. */
  defer: (fn: () => Promise<void>) => void;
  listenWaitMs: number;
  log: (line: string) => void;
}

function hubsFileExists(home: string): boolean {
  return fs.existsSync(hubsPath(home));
}

// ---------------------------------------------------------------------------------------------
// Pure parts

export type SelfStatus = { ok: true; node: string; host: string } | { ok: false; need: TailnetNeed };

/** This machine's node from `tailscale status --json`, or what is missing. */
export function selfStatus(res: RunResult, platform: NodeJS.Platform, inWsl: boolean): SelfStatus {
  const up = platform === "linux" ? "sudo tailscale up" : "tailscale up";
  if (res.code === null) {
    if (inWsl && platform === "linux") {
      return { ok: false, need: { kind: "tailscale", message: "This WSL distro runs no Tailscale node of its own. Its PC is reached through Windows: install HIRD on Windows and add the distro from there, or install Tailscale in the distro and sign in." } };
    }
    if (res.failure === "ENOENT") {
      return { ok: false, need: { kind: "tailscale", message: "Tailscale is not installed on this machine. Install it (https://tailscale.com/download) and sign in with the same account as the hub." } };
    }
    return { ok: false, need: { kind: "tailscale", message: `Tailscale did not answer (${res.failure ?? "no answer"}). Make sure it is running and signed in.`, command: up } };
  }
  let d: unknown;
  try { d = JSON.parse(res.stdout); } catch { d = undefined; }
  const state = isObject(d) && typeof d.BackendState === "string" ? d.BackendState : "";
  if (res.code !== 0 || !isObject(d)) {
    return { ok: false, need: { kind: "tailscale", message: "Tailscale is not running on this machine. Start it and sign in with the same account as the hub.", command: up } };
  }
  if (state === "NeedsLogin" || state === "NeedsMachineAuth" || state === "NoState") {
    return { ok: false, need: { kind: "tailscale", message: "Tailscale is installed but not signed in. Sign in with the same account as the hub.", command: up } };
  }
  if (state !== "Running") {
    return { ok: false, need: { kind: "tailscale", message: `Tailscale is not connected (${state || "unknown state"}). Connect it with the same account as the hub.`, command: up } };
  }
  const self = d.Self;
  const node = isObject(self) && typeof self.ID === "string" ? self.ID : "";
  const host = isObject(self) && typeof self.DNSName === "string" ? self.DNSName.replace(/\.$/, "") : "";
  if (!node) return { ok: false, need: { kind: "tailscale", message: "Tailscale did not report this machine's node id." } };
  return { ok: true, node, host };
}

/** POSIX single quotes. */
export function shQuote(s: string): string {
  return `'${s.replace(/'/g, `'\\''`)}'`;
}

/** A systemd unit value in double quotes (as crates/… and hub-host.ts write the hub's unit). */
export function unitValue(value: string): string {
  return `"${value.replace(/[\x00-\x1f\x7f"\\%]/g, (c) => {
    if (c === "%") return "%%";
    if (c === '"' || c === "\\") return "\\" + c;
    return "\\x" + c.charCodeAt(0).toString(16).padStart(2, "0");
  })}"`;
}

export function launcherPath(home: string): string {
  return path.join(home, "bin", LAUNCHER_NAME);
}

/** The launcher the service runs: the newest installed `hirdd` (`buildToRun`), with the
 *  runtime that enrolled it, as `hirdd listen`. `bundle` is the enrolling build's own bundle,
 *  the fallback for a development build and the floor for a numbered one. */
export function launcherScript(o: { home: string; runtime: string; bundle: string; build: string }): string {
  const own = buildNumber(o.build);
  return [
    "#!/bin/sh",
    "# HIRD: runs the tailnet listener (`hirdd listen`) from the newest installed hirdd.",
    "# Written by tailnet/enroll (daemon/src/tailnet/service.ts); the user service runs it.",
    `H=${shQuote(o.home)}`,
    `NODE=${shQuote(o.runtime)}`,
    `RUN=${shQuote(o.bundle)}`,
    `BEST=${own ?? -1}`,
    `SCAN=${own === undefined ? 0 : 1}`,
    "if [ ! -f \"$RUN\" ]; then RUN=; BEST=-1; SCAN=1; fi",
    "if [ \"$SCAN\" = 1 ]; then",
    "  for f in \"$H\"/daemon/*/hirdd.mjs; do",
    "    [ -f \"$f\" ] || continue",
    "    b=${f%/hirdd.mjs}; b=${b##*/}",
    "    case $b in .* | *[!A-Za-z0-9._+-]*) continue ;; *+*) ;; *) continue ;; esac",
    "    n=${b#*+}; n=${n%%-*}",
    "    case $n in '' | *[!0-9]*) continue ;; esac",
    "    if [ \"$n\" -gt \"$BEST\" ]; then BEST=$n; RUN=$f; fi",
    "  done",
    "fi",
    "if [ -z \"$RUN\" ]; then echo \"hird-listen: no hirdd is installed in $H/daemon\" >&2; exit 1; fi",
    "if [ ! -x \"$NODE\" ]; then echo \"hird-listen: the runtime $NODE is missing\" >&2; exit 1; fi",
    "HIRD_HOME=$H",
    "export HIRD_HOME",
    "exec \"$NODE\" \"$RUN\" listen",
    "",
  ].join("\n");
}

/** The runtime and fallback bundle a launcher names (to tell whether it is stale). */
export function parseLauncher(text: string): { runtime: string; bundle: string } | undefined {
  const value = (key: string): string | undefined => {
    const line = text.split("\n").find(l => l.startsWith(`${key}='`));
    if (!line) return undefined;
    return line.slice(key.length + 2, -1).replace(/'\\''/g, "'");
  };
  const runtime = value("NODE");
  const bundle = value("RUN");
  return runtime !== undefined && bundle !== undefined ? { runtime, bundle } : undefined;
}

/** The systemd user unit. `HIRD_HOME` is set only when it is not the default. */
export function unitFile(o: { launcher: string; home?: string }): string {
  return [
    "[Unit]",
    "Description=HIRD tailnet listener (hirdd listen)",
    "",
    "[Service]",
    "Type=simple",
    `Environment=${unitValue("HIRD_LISTEN_SUPERVISED=1")}`,
    ...(o.home ? [`Environment=${unitValue(`HIRD_HOME=${o.home}`)}`] : []),
    `ExecStart=${unitValue(o.launcher)}`,
    "Restart=always",
    "RestartSec=5",
    // A daemon `hirdd connect` started from a bridged connection lives on: stopping or
    // restarting the listener ends only the listener (and its bridges, which it kills itself).
    "KillMode=process",
    "",
    "[Install]",
    "WantedBy=default.target",
    "",
  ].join("\n");
}

/** The Windows Run value: as the hub's own (crates/hird-hub/src/autostart.rs), the program
 *  always quoted, and here the bundle too. */
export function windowsRunLine(runtime: string, bundle: string, home?: string): string {
  const quote = (s: string) => (s === "" || /[\s"]/.test(s) ? `"${s.replace(/"/g, '\\"')}"` : s);
  return `"${runtime}" "${bundle}" listen${home ? ` --home ${quote(home)}` : ""}`;
}

/** The two paths of a Run value written by `windowsRunLine`. */
export function parseRunLine(line: string): { runtime: string; bundle: string } | undefined {
  const m = /^"([^"]*)" "([^"]*)" listen\b/.exec(line.trim());
  return m ? { runtime: m[1]!, bundle: m[2]! } : undefined;
}

/** The value of `name` in `reg query <key> /v <name>` output. */
export function parseRegQuery(stdout: string, name: string): string | undefined {
  for (const line of stdout.split(/\r?\n/)) {
    const t = line.trim();
    if (!t.startsWith(name)) continue;
    const m = /^.+?\s{2,}REG_(?:EXPAND_)?SZ\s{2,}(.*)$/.exec(t);
    if (m) return m[1];
  }
  return undefined;
}

function xmlEscape(s: string): string {
  return s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");
}

/** The LaunchAgent: the launcher, kept alive; children outlive a stop (as KillMode=process). */
export function launchAgentPlist(o: { launcher: string; logFile: string; home?: string }): string {
  const env = [["HIRD_LISTEN_SUPERVISED", "1"], ...(o.home ? [["HIRD_HOME", o.home]] : [])];
  return [
    '<?xml version="1.0" encoding="UTF-8"?>',
    '<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">',
    '<plist version="1.0">',
    "<dict>",
    "  <key>Label</key>", `  <string>${LAUNCH_AGENT_LABEL}</string>`,
    "  <key>ProgramArguments</key>", "  <array>", "    <string>/bin/sh</string>", `    <string>${xmlEscape(o.launcher)}</string>`, "  </array>",
    "  <key>EnvironmentVariables</key>", "  <dict>",
    ...env.flatMap(([k, v]) => [`    <key>${k}</key>`, `    <string>${xmlEscape(v!)}</string>`]),
    "  </dict>",
    "  <key>RunAtLoad</key>", "  <true/>",
    "  <key>KeepAlive</key>", "  <true/>",
    "  <key>ThrottleInterval</key>", "  <integer>5</integer>",
    "  <key>AbandonProcessGroup</key>", "  <true/>",
    "  <key>ProcessType</key>", "  <string>Background</string>",
    "  <key>StandardErrorPath</key>", `  <string>${xmlEscape(o.logFile)}</string>`,
    "  <key>StandardOutPath</key>", `  <string>${xmlEscape(o.logFile)}</string>`,
    "</dict>",
    "</plist>",
    "",
  ].join("\n");
}

// ---------------------------------------------------------------------------------------------
// The service

export class TailnetService {
  private queue: Promise<unknown> = Promise.resolve();

  constructor(readonly d: ServiceDeps) {}

  /** `HIRD_HOME` when it is not the default (`~/.hird`). */
  get customHome(): string | undefined {
    return path.resolve(this.d.home) === path.resolve(this.d.homeDir, ".hird") ? undefined : this.d.home;
  }

  private get unitName(): string {
    const n = this.d.env.HIRD_LISTEN_UNIT?.trim();
    if (!n) return UNIT_NAME;
    return n.endsWith(".service") ? n : `${n}.service`;
  }

  unitPath(): string {
    const config = this.d.env.XDG_CONFIG_HOME?.startsWith("/") ? this.d.env.XDG_CONFIG_HOME : path.join(this.d.homeDir, ".config");
    return path.join(config, "systemd", "user", this.unitName);
  }

  plistPath(): string {
    return path.join(this.d.homeDir, "Library", "LaunchAgents", `${LAUNCH_AGENT_LABEL}.plist`);
  }

  private get runKey(): string {
    return this.d.env.HIRD_LISTEN_RUN_KEY?.trim() || RUN_KEY;
  }

  private get logFile(): string {
    return path.join(this.d.home, "listen.log");
  }

  /** The bundle the newest installed build runs from (this one's, unless a newer is installed). */
  newestBundle(): string {
    const b = buildToRun(installedBuilds(this.d.home), this.d.build);
    return b === this.d.build ? this.d.bundle : bundlePath(this.d.home, b);
  }

  private serial<T>(fn: () => Promise<T>): Promise<T> {
    const next = this.queue.then(fn, fn);
    this.queue = next.catch(() => {});
    return next;
  }

  /** `hub.secret` (64 lowercase hex, docs/decisions/tailnet-hub-secret.md) goes into the hub's
   *  `hubs.json` entry, replacing an earlier one; it is never logged or returned. */
  enroll(hub: TailnetEnrollHub): Promise<TailnetEnrollResult> {
    const node = hub?.node;
    if (typeof node !== "string" || !node || node.length > 256 || /[\x00-\x1f\x7f]/.test(node)) {
      throw new RpcError("invalid_params", "hub.node must be a Tailscale node id");
    }
    const rawName = typeof hub.name === "string" ? hub.name.replace(/[\x00-\x1f\x7f]/g, "").slice(0, 256) : "";
    const secret = hub.secret;
    if (typeof secret !== "string" || !SECRET_HEX.test(secret)) {
      throw new RpcError("invalid_params", "hub.secret must be 64 lowercase hex digits");
    }
    const entry: HubEntry = { node, name: rawName || node, secret };
    return this.serial(() => this.doEnroll(entry));
  }

  release(node: unknown): Promise<TailnetReleaseResult> {
    if (typeof node !== "string" || !node) throw new RpcError("invalid_params", "node is required");
    return this.serial(() => this.doRelease(node));
  }

  private async doEnroll(hub: HubEntry): Promise<TailnetEnrollResult> {
    // 1. Tailscale.
    const status = selfStatus(await this.d.tailscale(["status", "--json"], 10_000), this.d.platform, this.d.inWsl);
    if (!status.ok) return { node: "", host: "", listening: false, needs: [status.need] };
    // 2. hubs.json: add, or rename the same node.
    let hubs: HubEntry[];
    try { hubs = readHubs(this.d.home) ?? []; } catch (e) {
      throw new RpcError("internal_error", `${hubsPath(this.d.home)} cannot be read: ${(e as Error).message}`);
    }
    const before = hubsFileExists(this.d.home) ? hubs.map(h => ({ ...h })) : undefined;
    const i = hubs.findIndex(h => h.node === hub.node);
    if (i < 0) hubs.push(hub);
    else hubs[i] = hub;
    writeHubs(this.d.home, hubs);
    // The hub keeps the new secret only when this enrolment succeeds and the machine listens.
    // Otherwise the previous entry (or no file) comes back, so the machine's other targets keep
    // proving the secret the hub still holds (tailnet-hub-secret).
    const restore = () => {
      try {
        if (before) writeHubs(this.d.home, before);
        else fs.rmSync(hubsPath(this.d.home), { force: true });
      } catch (e) {
        this.d.log(`tailnet: cannot restore ${hubsPath(this.d.home)}: ${(e as Error).message}`);
      }
    };
    let listening: boolean;
    const needs: TailnetNeed[] = [];
    try {
      // 3. The service.
      if (this.d.platform === "win32") await this.installWindows(needs);
      else if (this.d.platform === "darwin") await this.installMac(needs);
      else await this.installLinux(needs);
      // 4. Bound?
      listening = await this.waitListening(this.d.listenWaitMs);
    } catch (e) {
      restore();
      throw e;
    }
    if (!listening) {
      restore();
      return { node: status.node, host: status.host, listening, needs };
    }
    this.d.log(`tailnet: serving hub ${hub.name} (${hub.node})`);
    return { node: status.node, host: status.host, listening, needs };
  }

  private async doRelease(node: string): Promise<TailnetReleaseResult> {
    let hubs: HubEntry[] | undefined;
    try { hubs = readHubs(this.d.home); } catch (e) {
      throw new RpcError("internal_error", `${hubsPath(this.d.home)} cannot be read: ${(e as Error).message}`);
    }
    if (!hubs || !hubs.some(h => h.node === node)) return { remaining: (hubs ?? []).map(h => h.name), uninstalled: false };
    const rest = hubs.filter(h => h.node !== node);
    if (rest.length > 0) {
      writeHubs(this.d.home, rest);
      this.d.log(`tailnet: no longer serving hub ${node}`);
      return { remaining: rest.map(h => h.name), uninstalled: false };
    }
    fs.rmSync(hubsPath(this.d.home), { force: true });
    this.d.log(`tailnet: no longer serving hub ${node}; no hub is left, removing the listener service`);
    if (this.d.platform === "win32") await this.uninstallWindows();
    else if (this.d.platform === "darwin") await this.uninstallMac();
    else await this.uninstallLinux();
    fs.rmSync(launcherPath(this.d.home), { force: true });
    return { remaining: [], uninstalled: true };
  }

  /** The running listener's state, when it is bound and its process lives. */
  listeningNow(): boolean {
    const st = readListenState(this.d.home);
    return !!st && st.addresses.length > 0 && this.d.alive(st.pid);
  }

  async waitListening(ms: number): Promise<boolean> {
    const step = 200;
    for (let waited = 0; ; waited += step) {
      if (this.listeningNow()) return true;
      if (waited >= ms) return false;
      await this.d.sleep(step);
    }
  }

  // ── Files ─────────────────────────────────────────────────────────────────────────────

  /** Writes `file` when its content differs; `true` when it did. */
  private writeIfChanged(file: string, content: string, mode: number): boolean {
    let current: string | undefined;
    try { current = fs.readFileSync(file, "utf8"); } catch { current = undefined; }
    if (current === content) {
      if (this.d.platform !== "win32") fs.chmodSync(file, mode);
      return false;
    }
    fs.mkdirSync(path.dirname(file), { recursive: true, mode: 0o700 });
    const tmp = `${file}.${process.pid}.tmp`;
    fs.writeFileSync(tmp, content, { mode });
    if (this.d.platform !== "win32") fs.chmodSync(tmp, mode);
    fs.renameSync(tmp, file);
    return true;
  }

  private writeLauncher(): boolean {
    const dir = path.dirname(launcherPath(this.d.home));
    fs.mkdirSync(dir, { recursive: true, mode: 0o700 });
    if (this.d.platform !== "win32") fs.chmodSync(dir, 0o700);
    return this.writeIfChanged(launcherPath(this.d.home), launcherScript(this.d), 0o700);
  }

  // ── Linux ─────────────────────────────────────────────────────────────────────────────

  private async systemdAnswers(): Promise<RunResult> {
    return this.d.run("systemctl", ["--user", "show-environment"]);
  }

  private async installLinux(needs: TailnetNeed[]): Promise<void> {
    const sd = await this.systemdAnswers();
    if (sd.code !== 0) {
      needs.push({ kind: "service", message: `This machine has no systemd user manager that answers (systemctl --user: ${why(sd)}), so hirdd listen cannot run as a service of ${this.d.user}.` });
      return;
    }
    const unit = this.unitName;
    const launcherChanged = this.writeLauncher();
    const unitChanged = this.writeIfChanged(this.unitPath(), unitFile({ launcher: launcherPath(this.d.home), home: this.customHome }), 0o644);
    if (launcherChanged || unitChanged) {
      const reload = await this.d.run("systemctl", ["--user", "daemon-reload"]);
      if (reload.code !== 0) {
        needs.push({ kind: "service", message: `systemctl --user daemon-reload failed: ${why(reload)}` });
        return;
      }
    }
    // A running listener is not restarted: it may carry this very connection, and the
    // launcher already runs the newest build whenever it starts.
    const enable = await this.d.run("systemctl", ["--user", "enable", "--now", unit]);
    if (enable.code !== 0) {
      needs.push({ kind: "service", message: `systemctl --user enable --now ${unit} failed: ${why(enable)}` });
      return;
    }
    await this.checkLinger(needs);
  }

  private async checkLinger(needs: TailnetNeed[]): Promise<void> {
    const user = this.d.user;
    const command = `sudo loginctl enable-linger ${/^[A-Za-z0-9._-]+$/.test(user) ? user : shQuote(user)}`;
    const show = await this.d.run("loginctl", ["show-user", user, "-p", "Linger"]);
    const value = show.code === 0 ? /^Linger=(yes|no)$/m.exec(show.stdout)?.[1] : undefined;
    if (value === "yes") return;
    if (value === "no") {
      const enable = await this.d.run("loginctl", ["--no-ask-password", "enable-linger", user]);
      if (enable.code === 0) {
        this.d.log(`tailnet: turned on linger for ${user}`);
        return;
      }
    }
    needs.push({
      kind: "linger",
      message: value === "no"
        ? `Linger is off for ${user}, so the listener stops when ${user} logs out and starts again at the next login. Turning it on needs an administrator.`
        : `Could not tell whether linger is on for ${user} (loginctl: ${why(show)}). Without it the listener stops when ${user} logs out.`,
      command,
    });
  }

  private async uninstallLinux(): Promise<void> {
    const unit = this.unitName;
    const systemd = (await this.systemdAnswers()).code === 0;
    if (systemd) {
      const r = await this.d.run("systemctl", ["--user", "disable", unit]);
      if (r.code !== 0) this.d.log(`tailnet: systemctl --user disable ${unit}: ${why(r)}`);
    }
    fs.rmSync(this.unitPath(), { force: true });
    if (systemd) await this.d.run("systemctl", ["--user", "daemon-reload"]);
    // The listener may carry the connection this answer goes back on: stop it afterwards.
    this.d.defer(async () => {
      if (systemd) {
        const r = await this.d.run("systemctl", ["--user", "stop", unit]);
        if (r.code !== 0) this.d.log(`tailnet: systemctl --user stop ${unit}: ${why(r)}`);
      } else {
        this.killListener();
      }
      this.clearStaleState();
    });
  }

  // ── Windows ───────────────────────────────────────────────────────────────────────────

  private get regExe(): string {
    return path.win32.join(this.d.env.SystemRoot ?? this.d.env.windir ?? "C:\\Windows", "System32", "reg.exe");
  }

  async readRunValue(): Promise<string | undefined> {
    const r = await this.d.run(this.regExe, ["query", this.runKey, "/v", RUN_VALUE]);
    return r.code === 0 ? parseRegQuery(r.stdout, RUN_VALUE) : undefined;
  }

  async writeRunValue(line: string): Promise<RunResult> {
    return this.d.run(this.regExe, ["add", this.runKey, "/v", RUN_VALUE, "/t", "REG_SZ", "/d", line, "/f"]);
  }

  listenArgs(bundle: string): string[] {
    const home = this.customHome;
    return [bundle, "listen", ...(home ? ["--home", home] : [])];
  }

  private async installWindows(needs: TailnetNeed[]): Promise<void> {
    const bundle = this.newestBundle();
    const line = windowsRunLine(this.d.runtime, bundle, this.customHome);
    if ((await this.readRunValue()) !== line) {
      const r = await this.writeRunValue(line);
      if (r.code !== 0) needs.push({ kind: "service", message: `The listener could not be set to start at sign-in (reg add ${this.runKey}: ${why(r)}).` });
    }
    if (this.listeningNow()) return;
    const pid = await this.d.spawnDetached(this.d.runtime, this.listenArgs(bundle), this.logFile);
    if (pid === undefined) needs.push({ kind: "service", message: `hirdd listen could not be started (see ${this.logFile}).` });
  }

  private async uninstallWindows(): Promise<void> {
    const r = await this.d.run(this.regExe, ["delete", this.runKey, "/v", RUN_VALUE, "/f"]);
    if (r.code !== 0) this.d.log(`tailnet: reg delete ${this.runKey} /v ${RUN_VALUE}: ${why(r)}`);
    this.d.defer(async () => {
      this.killListener();
      this.clearStaleState();
    });
  }

  // ── macOS (not tested on a Mac) ───────────────────────────────────────────────────────

  private get launchDomain(): string {
    return `gui/${this.d.uid}`;
  }

  private async installMac(needs: TailnetNeed[]): Promise<void> {
    this.writeLauncher();
    const plist = this.plistPath();
    this.writeIfChanged(plist, launchAgentPlist({ launcher: launcherPath(this.d.home), logFile: this.logFile, home: this.customHome }), 0o644);
    const target = `${this.launchDomain}/${LAUNCH_AGENT_LABEL}`;
    const loaded = (await this.d.run("launchctl", ["print", target])).code === 0;
    // A loaded agent is not booted out (that would stop the listener); kickstart without -k
    // starts it only when it is not running.
    const r = loaded
      ? await this.d.run("launchctl", ["kickstart", target])
      : await this.d.run("launchctl", ["bootstrap", this.launchDomain, plist]);
    if (r.code !== 0) needs.push({ kind: "service", message: `launchctl ${loaded ? "kickstart" : "bootstrap"} failed: ${why(r)}` });
  }

  private async uninstallMac(): Promise<void> {
    fs.rmSync(this.plistPath(), { force: true });
    this.d.defer(async () => {
      const r = await this.d.run("launchctl", ["bootout", `${this.launchDomain}/${LAUNCH_AGENT_LABEL}`]);
      if (r.code !== 0) this.d.log(`tailnet: launchctl bootout: ${why(r)}`);
      this.clearStaleState();
    });
  }

  // ── Shared ────────────────────────────────────────────────────────────────────────────

  private killListener(): void {
    const st = readListenState(this.d.home);
    if (!st || !this.d.alive(st.pid)) return;
    try { process.kill(st.pid, "SIGTERM"); } catch (e) { this.d.log(`tailnet: stopping the listener (pid ${st.pid}): ${(e as Error).message}`); }
  }

  private clearStaleState(): void {
    const st = readListenState(this.d.home);
    if (st && !this.d.alive(st.pid)) clearListenState(this.d.home, st.pid);
  }

  /** At `hirdd serve` start: with a hub listed, a service definition whose runtime or build is
   *  gone is rewritten to this one. A running listener is never restarted. */
  async repair(): Promise<void> {
    let hubs: HubEntry[] | undefined;
    try { hubs = readHubs(this.d.home); } catch { return; }
    if (!hubs || hubs.length === 0) return;
    await this.serial(async () => {
      if (this.d.platform === "win32") {
        const line = await this.readRunValue();
        const parsed = line ? parseRunLine(line) : undefined;
        if (!line) return;
        if (parsed && fs.existsSync(parsed.runtime) && fs.existsSync(parsed.bundle)) return;
        const r = await this.writeRunValue(windowsRunLine(this.d.runtime, this.newestBundle(), this.customHome));
        this.d.log(r.code === 0 ? "tailnet: the listener's Run value pointed at a missing runtime or build; it now names this one" : `tailnet: rewriting the listener's Run value failed: ${why(r)}`);
        return;
      }
      const definition = this.d.platform === "darwin" ? this.plistPath() : this.unitPath();
      if (!fs.existsSync(definition)) return;
      if (!this.launcherStale()) return;
      this.writeLauncher();
      this.d.log("tailnet: the listener's launcher named a missing runtime or build; it now names this one");
      if (this.d.platform === "linux" && (await this.systemdAnswers()).code === 0) {
        // `start` does nothing to a listener that runs; one stuck in its restart loop picks the
        // new launcher up at its next attempt anyway.
        await this.d.run("systemctl", ["--user", "start", this.unitName]);
      }
    });
  }

  /** The launcher is missing, or its runtime is gone, or no build it could run is installed. */
  launcherStale(): boolean {
    let text: string;
    try { text = fs.readFileSync(launcherPath(this.d.home), "utf8"); } catch { return true; }
    const parsed = parseLauncher(text);
    if (!parsed || !fs.existsSync(parsed.runtime)) return true;
    if (fs.existsSync(parsed.bundle)) return false;
    return !installedBuilds(this.d.home).some(b => buildNumber(b) !== undefined);
  }
}

/** Windows: a hand-over of the running listener to a newer installed build. The listening
 *  sockets are closed, the newer build is started detached, and once it reports itself bound
 *  (listen.json with its pid) the Run value names it and this one may exit. Otherwise this one
 *  binds again and stays. */
export async function handOverWindows(o: {
  home: string; env: NodeJS.ProcessEnv; runtime: string; newer: string; listener: Pick<TailnetListener, "pause" | "resume">;
  log: (line: string) => void; waitMs?: number; deps?: Partial<ServiceDeps>;
}): Promise<boolean> {
  const svc = new TailnetService({ ...defaultServiceDeps(o.home, o.env, o.newer, bundlePath(o.home, o.newer), o.log), runtime: o.runtime, ...o.deps });
  const bundle = bundlePath(o.home, o.newer);
  await o.listener.pause();
  const deps = svc.d;
  const pid = await deps.spawnDetached(o.runtime, svc.listenArgs(bundle), path.join(o.home, "listen.log"));
  let ok = false;
  if (pid !== undefined) {
    const wait = o.waitMs ?? HANDOVER_WAIT_MS;
    for (let waited = 0; waited <= wait; waited += 200) {
      const st = readListenState(o.home);
      if (st?.pid === pid && deps.alive(pid)) { ok = true; break; }
      if (!deps.alive(pid)) break;
      await deps.sleep(200);
    }
  }
  if (!ok) {
    o.log(`hirdd listen: build ${o.newer} did not report itself bound; this one keeps listening`);
    if (pid !== undefined && deps.alive(pid)) { try { process.kill(pid); } catch { /* gone */ } }
    await o.listener.resume();
    return false;
  }
  const r = await svc.writeRunValue(windowsRunLine(o.runtime, bundle, svc.customHome));
  if (r.code !== 0) o.log(`hirdd listen: the Run value could not be updated to ${o.newer}: ${why(r)}`);
  o.log(`hirdd listen: handed over to build ${o.newer} (pid ${pid})`);
  return true;
}

// ---------------------------------------------------------------------------------------------
// Process wiring

export function defaultServiceDeps(home: string, env: NodeJS.ProcessEnv, build: string, bundle: string, log: (line: string) => void): ServiceDeps {
  const inWsl = runningInWsl();
  const uid = process.getuid?.() ?? -1;
  // `systemctl --user` needs the user's runtime directory; a daemon started without a session
  // may not have it in its environment.
  const runEnv: NodeJS.ProcessEnv = { ...env };
  if (process.platform === "linux" && !runEnv.XDG_RUNTIME_DIR && uid >= 0 && fs.existsSync(`/run/user/${uid}`)) runEnv.XDG_RUNTIME_DIR = `/run/user/${uid}`;
  return {
    home,
    env,
    platform: process.platform,
    inWsl,
    homeDir: os.homedir(),
    user: os.userInfo().username,
    uid,
    runtime: process.execPath,
    bundle,
    build,
    tailscale: tailscaleRunner(env, process.platform, inWsl),
    run: (program, args) => runProgram(program, args, { env: runEnv, timeoutMs: 15_000 }),
    spawnDetached: (program, args, logFile) => spawnDetached(program, args, logFile, env),
    alive: pidAlive,
    sleep: ms => new Promise(r => setTimeout(r, ms)),
    defer: fn => { setTimeout(() => { void fn().catch(e => log(`tailnet: ${(e as Error).message}`)); }, RELEASE_STOP_DELAY_MS).unref?.(); },
    listenWaitMs: LISTEN_WAIT_MS,
    log,
  };
}

async function spawnDetached(program: string, args: string[], logFile: string, env: NodeJS.ProcessEnv): Promise<number | undefined> {
  try {
    if (fs.statSync(logFile).size > LOG_ROTATE_BYTES) fs.renameSync(logFile, `${logFile}.1`);
  } catch { /* none yet */ }
  let fd: number | undefined;
  try {
    fs.mkdirSync(path.dirname(logFile), { recursive: true, mode: 0o700 });
    fd = fs.openSync(logFile, "a", 0o600);
  } catch { fd = undefined; }
  try {
    return await new Promise<number | undefined>(resolve => {
      const child = spawn(program, args, { env, detached: true, windowsHide: true, stdio: fd === undefined ? "ignore" : ["ignore", fd, fd] });
      child.once("error", () => resolve(undefined));
      child.once("spawn", () => { child.unref(); resolve(child.pid); });
    });
  } finally {
    if (fd !== undefined) fs.closeSync(fd);
  }
}

function why(r: RunResult): string {
  const text = (r.stderr || r.stdout).trim().split(/\r?\n/)[0] ?? "";
  return text || r.failure || (r.code === null ? "did not run" : `exit ${r.code}`);
}

function isObject(v: unknown): v is Record<string, unknown> {
  return typeof v === "object" && v !== null && !Array.isArray(v);
}
