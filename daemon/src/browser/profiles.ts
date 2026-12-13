// The target's Chromium-family browsers and their profiles (P638): where each keeps its data,
// which profiles it has, whether HIRD's extension is installed in each, and how to start one.
// A WSL target lists the Windows side's browsers, as the owner asked. HIRD reads only the
// browser's `Local State`, each profile's preferences and the extension's own storage folder —
// never cookies, passwords or history.
import { spawn, execFile } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import type { TargetBrowserExtension } from "../protocol/generated/types.js";

export interface BrowserKind {
  id: string;
  name: string;
  /** The data folder, if this machine has one for it. */
  userDataDir?: string;
  /** The program, if found. */
  executable?: string;
  /** `windows` for the Windows side of a WSL target. */
  side?: "windows";
  /** Extra arguments when opening a profile (tests only, through HIRDD_TARGET_BROWSERS). */
  args?: string[];
}

export interface ProfileInfo { dir: string; name: string; extension: TargetBrowserExtension }

const isWsl = () => process.platform === "linux" && (Boolean(process.env.WSL_DISTRO_NAME) || os.release().toLowerCase().includes("microsoft"));

interface Known {
  id: string;
  name: string;
  linux?: { config: string; programs: string[] };
  windows?: { data: string; programs: string[] };
}
const KNOWN: Known[] = [
  { id: "edge", name: "Microsoft Edge",
    linux: { config: "microsoft-edge", programs: ["microsoft-edge-stable", "microsoft-edge"] },
    windows: { data: "Microsoft\\Edge\\User Data", programs: ["%PF86%\\Microsoft\\Edge\\Application\\msedge.exe", "%PF%\\Microsoft\\Edge\\Application\\msedge.exe"] } },
  { id: "chrome", name: "Google Chrome",
    linux: { config: "google-chrome", programs: ["google-chrome-stable", "google-chrome"] },
    windows: { data: "Google\\Chrome\\User Data", programs: ["%PF%\\Google\\Chrome\\Application\\chrome.exe", "%PF86%\\Google\\Chrome\\Application\\chrome.exe", "%LAD%\\Google\\Chrome\\Application\\chrome.exe"] } },
  { id: "chromium", name: "Chromium",
    linux: { config: "chromium", programs: ["chromium", "chromium-browser"] },
    windows: { data: "Chromium\\User Data", programs: ["%LAD%\\Chromium\\Application\\chrome.exe"] } },
  { id: "brave", name: "Brave",
    linux: { config: "BraveSoftware/Brave-Browser", programs: ["brave-browser", "brave"] },
    windows: { data: "BraveSoftware\\Brave-Browser\\User Data", programs: ["%PF%\\BraveSoftware\\Brave-Browser\\Application\\brave.exe", "%LAD%\\BraveSoftware\\Brave-Browser\\Application\\brave.exe"] } },
];

function onPath(program: string, env: NodeJS.ProcessEnv): string | undefined {
  for (const dir of (env.PATH ?? "").split(path.delimiter)) {
    if (!dir) continue;
    const p = path.join(dir, program);
    try { fs.accessSync(p, fs.constants.X_OK); return p; } catch { /* not here */ }
  }
  return undefined;
}

function run(file: string, args: string[], cwd?: string): Promise<string> {
  return new Promise(resolve => {
    execFile(file, args, { cwd, timeout: 5000, windowsHide: true }, (err, stdout) => resolve(err ? "" : String(stdout)));
  });
}

/** The Windows folders of a WSL target's Windows user, as Linux paths; cached for the daemon's life. */
let windowsDirs: Promise<{ lad?: string; pf?: string; pf86?: string }> | null = null;
function wslWindowsDirs(): Promise<{ lad?: string; pf?: string; pf86?: string }> {
  windowsDirs ??= (async () => {
    // One short interop call; cmd.exe needs a Windows working folder to stay quiet.
    const out = (await run("cmd.exe", ["/d", "/c", "echo %LOCALAPPDATA%^|%ProgramFiles%^|%ProgramFiles(x86)%"], "/mnt/c")).trim();
    const [lad, pf, pf86] = out.split("|").map(s => s.trim());
    const toLinux = async (w?: string) => (w && !w.includes("%") ? (await run("wslpath", ["-u", w])).trim() || undefined : undefined);
    return { lad: await toLinux(lad), pf: await toLinux(pf), pf86: await toLinux(pf86) };
  })();
  return windowsDirs;
}

function exists(p: string | undefined): p is string {
  return !!p && fs.existsSync(p);
}

/** The browsers on this target, in a stable order: those found first. */
export async function detectBrowsers(env: NodeJS.ProcessEnv = process.env): Promise<BrowserKind[]> {
  if (env.HIRDD_TARGET_BROWSERS) {
    // Tests and unusual installs: a JSON list of { id, name, userDataDir, executable, args }.
    try { return JSON.parse(env.HIRDD_TARGET_BROWSERS) as BrowserKind[]; } catch { return []; }
  }
  const out: BrowserKind[] = [];
  if (process.platform === "win32" || isWsl()) {
    const wsl = process.platform !== "win32";
    const dirs = wsl ? await wslWindowsDirs()
      : { lad: env.LOCALAPPDATA, pf: env.ProgramFiles ?? env.PROGRAMFILES, pf86: env["ProgramFiles(x86)"] };
    if (!dirs.lad) return out;
    const sep = wsl ? "/" : "\\";
    const join = (base: string, rel: string) => base + sep + rel.split("\\").join(sep);
    for (const k of KNOWN) {
      if (!k.windows) continue;
      const userDataDir = join(dirs.lad, k.windows.data);
      const executable = k.windows.programs.map(p => {
        const m = /^%(PF86|PF|LAD)%\\(.*)$/.exec(p)!;
        const base = m[1] === "PF86" ? dirs.pf86 : m[1] === "PF" ? dirs.pf : dirs.lad;
        return base ? join(base, m[2]) : undefined;
      }).find(exists);
      if (exists(userDataDir) || executable) out.push({ id: k.id, name: k.name, userDataDir: exists(userDataDir) ? userDataDir : undefined, executable, ...(wsl ? { side: "windows" as const } : {}) });
    }
    return out;
  }
  if (process.platform === "linux") {
    const config = env.XDG_CONFIG_HOME || path.join(os.homedir(), ".config");
    for (const k of KNOWN) {
      if (!k.linux) continue;
      const userDataDir = path.join(config, k.linux.config);
      const executable = k.linux.programs.map(p => onPath(p, env)).find(Boolean);
      if (exists(userDataDir) || executable) out.push({ id: k.id, name: k.name, userDataDir: exists(userDataDir) ? userDataDir : undefined, executable });
    }
  }
  return out;
}

function readJson(file: string): any {
  try { return JSON.parse(fs.readFileSync(file, "utf8")); } catch { return undefined; }
}

/** A browser's profiles from its `Local State`, `Default` first, with the extension's state in each. */
export function profilesOf(browser: BrowserKind, extensionIds: string[]): ProfileInfo[] {
  if (!browser.userDataDir) return [];
  const state = readJson(path.join(browser.userDataDir, "Local State"));
  const cache: Record<string, { name?: string }> = state?.profile?.info_cache ?? {};
  let dirs = Array.isArray(state?.profile?.profiles_order) ? (state.profile.profiles_order as string[]).filter(d => d in cache) : Object.keys(cache);
  for (const d of Object.keys(cache)) if (!dirs.includes(d)) dirs.push(d);
  if (!dirs.length && fs.existsSync(path.join(browser.userDataDir, "Default"))) dirs = ["Default"];
  return dirs.map(dir => ({ dir, name: cache[dir]?.name || dir, extension: extensionState(path.join(browser.userDataDir!, dir), extensionIds) }));
}

/** Whether a profile's preferences list one of HIRD's extension ids. */
export function extensionState(profileDir: string, extensionIds: string[]): TargetBrowserExtension {
  for (const f of ["Secure Preferences", "Preferences"]) {
    const prefs = readJson(path.join(profileDir, f));
    if (!prefs) continue;
    const settings = prefs?.extensions?.settings ?? {};
    if (extensionIds.some(id => id in settings)) return "installed";
  }
  return "missing";
}

/**
 * The profile folder whose extension storage holds `instance` — the random id each profile's
 * extension keeps and announces. An extension cannot name its own profile; this is how
 * `hirdd` learns it. Only that extension's own storage folder is read.
 */
export function findInstance(browsers: BrowserKind[], extensionIds: string[], instance: string): { browser: string; dir: string } | undefined {
  const needle = Buffer.from(instance, "utf8");
  for (const b of browsers) {
    if (!b.userDataDir) continue;
    let dirs: string[] = [];
    try { dirs = fs.readdirSync(b.userDataDir); } catch { continue; }
    for (const dir of dirs) {
      for (const id of extensionIds) {
        const store = path.join(b.userDataDir, dir, "Local Extension Settings", id);
        let files: string[] = [];
        try { files = fs.readdirSync(store); } catch { continue; }
        for (const f of files) {
          if (!/\.(log|ldb)$/.test(f)) continue;
          try { if (fs.readFileSync(path.join(store, f)).includes(needle)) return { browser: b.id, dir }; } catch { /* busy or gone */ }
        }
      }
    }
  }
  return undefined;
}

/**
 * Start the browser on one profile with no switch but `--profile-directory`: an open browser
 * opens that profile in its own process; otherwise the browser starts. Its extension connects by
 * itself. HIRD never adds debugging switches (P638).
 */
export function openProfile(browser: BrowserKind, dir: string): void {
  if (!browser.executable) throw new Error(`${browser.name} was not found on this machine`);
  if (!/^[A-Za-z0-9 ._-]+$/.test(dir) || dir.includes("..")) throw new Error("not a profile folder name");
  const child = spawn(browser.executable, [`--profile-directory=${dir}`, ...(browser.args ?? [])], {
    detached: true, stdio: "ignore", windowsHide: false,
    // A WSL launch starts a Windows program through interop; its working folder must be a Windows one.
    ...(browser.side === "windows" ? { cwd: "/mnt/c" } : {}),
  });
  child.on("error", () => { /* reported through the extension never connecting */ });
  child.unref();
}
