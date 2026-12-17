// How a tool call reads in the transcript: the one place that turns a harness's tool call (its
// name, its input and, once it is done, its result) into the presentation fields of a `toolCall`
// item — `activeTitle` (running), `title` (finished), `name`, `quiet`, `holdsLabel`,
// `outputFormat`, `outputRedundant`, `wakeScheduleId`. Claude Code, Codex and Antigravity all
// call it, so the same action reads the same whichever harness did it (docs/03-protocol.md).
//
// Rules that hold throughout:
//   - Facts come from the call's input and from structured results (`toolUseResult`, `hirdd`'s
//     own result text). Arbitrary stdout is never parsed for a count or a status.
//   - A title is a verb phrase: `Reading src/thread.rs` while it runs, `Read src/thread.rs` when
//     it is done. Never a `·` between a verb and its direct object; `·` only separates a
//     qualifier from the phrase.
//   - Paths are shown relative to the thread's folder; the home folder is `~`; a long path
//     outside both is cut in the middle.
//   - The raw `output` is never altered here: `outputRedundant` only tells the window the body
//     adds nothing beyond the title.

import * as os from "node:os";
import type { AgentCall, FileChange, Item, ToolKind } from "../protocol/generated/types.js";
import { agentCallTitles, isMeshServer, isNamedAgentTool, namedAgentCall, subAgentActivityCall } from "./agentcalls.js";

type Json = Record<string, unknown>;

const str = (v: unknown): string | null => (typeof v === "string" && v.trim() ? v : null);
const num = (v: unknown): number | null => (typeof v === "number" && Number.isFinite(v) ? v : null);
const obj = (v: unknown): Json => (v && typeof v === "object" && !Array.isArray(v) ? (v as Json) : {});
const arr = (v: unknown): unknown[] => (Array.isArray(v) ? v : []);

function pick(o: Json, ...keys: string[]): string | null {
  for (const k of keys) {
    const v = str(o[k]);
    if (v) return v;
  }
  return null;
}

// ── Facts and results ────────────────────────────────────────────────────────────────────

export type Harness = "claude" | "codex" | "agy";

/** What a harness knows about one tool call. */
export interface ToolFacts {
  harness: Harness;
  /** The tool's name as the harness gives it (`Bash`, `mcp__hird__wait`, `exec_command`, `imageView`). */
  name: string;
  /** For an MCP tool the harness reports apart from its name (Codex, Agy): the server and the tool. */
  server?: string | null;
  tool?: string | null;
  /** The tool's arguments (for an MCP tool, the arguments of the tool itself). */
  input: Json;
  /** The thread's working folder. */
  cwd: string | null;
  home?: string | null;
  running: boolean;
  failed: boolean;
  output?: string;
  exitCode?: number | null;
  /** The harness's structured result (Claude's `tool_use_result`), when it came with one. */
  structured?: unknown;
  hasImages?: boolean;
  /** The agent call the adapter already read, when it did. */
  agentCall?: AgentCall | null;
  /** Codex `commandActions`. */
  actions?: unknown[];
  /** `userShell`: a `!command` the user ran. */
  source?: string | null;
  /** Codex `fileChange` changes, and the files an Agy edit names without arguments. */
  changes?: FileChange[];
  paths?: string[];
  /** The ACP tool kind (`edit`, `delete`, `move`, `execute`, …). */
  kind?: string | null;
  /** The harness's own one-line summary of a command (Agy `toolSummary`). */
  summary?: string | null;
  /** Claude: a file written new (not an overwrite), when the result says. */
  created?: boolean | null;
  /** Background command output files (exact paths the harness reported) and tasks, by label. */
  outputPaths?: ReadonlyMap<string, string>;
  tasks?: ReadonlyMap<string, string>;
}

/** The presentation of a tool call, to lay over its item. */
export interface Presented {
  tool?: ToolKind;
  activeTitle: string;
  title: string;
  name?: string;
  quiet?: true;
  outputRedundant?: true;
  holdsLabel?: string;
  outputFormat?: "markdown";
  wakeScheduleId?: string;
  /** Images of this call fold into the run rather than splitting it. */
  incidentalImages?: true;
  /** An agent call this presentation read from a name the adapter did not know. */
  agentCall?: AgentCall;
}

// ── Paths and commands ───────────────────────────────────────────────────────────────────

interface PathCtx {
  cwd: string | null;
  home: string | null;
}

const isAbs = (p: string) => /^(?:\/|[A-Za-z]:[\\/]|\\\\)/.test(p);

/** A comparison key: `/` separators, no trailing slash, `/mnt/c/x` as `C:/x`. */
function key(p: string): string {
  let s = p.replace(/\\/g, "/");
  const wsl = /^\/mnt\/([A-Za-z])(\/.*)?$/.exec(s);
  if (wsl) s = `${wsl[1]!.toUpperCase()}:${wsl[2] ?? "/"}`;
  else if (/^[A-Za-z]:/.test(s)) s = s[0]!.toUpperCase() + s.slice(1);
  return s.length > 1 ? s.replace(/\/+$/, "") || "/" : s;
}

function below(k: string, base: string | null): string | null {
  if (!base) return null;
  const b = key(base);
  const ci = /^[A-Za-z]:/.test(k) || /^[A-Za-z]:/.test(b);
  const kk = ci ? k.toLowerCase() : k;
  const bb = ci ? b.toLowerCase() : b;
  if (kk === bb) return "";
  const prefix = bb.endsWith("/") ? bb : `${bb}/`;
  return kk.startsWith(prefix) ? k.slice(prefix.length) : null;
}

const ELIDE_AT = 48;

function elide(shown: string): string {
  if (shown.length <= ELIDE_AT) return shown;
  const parts = shown.split("/");
  const head = parts[0] === "" ? `/${parts[1] ?? ""}` : parts[0]!;
  const rest = parts.slice(parts[0] === "" ? 2 : 1);
  if (rest.length <= 3) return shown;
  return `${head}/…/${rest.slice(-2).join("/")}`;
}

/** A path as the transcript shows it: relative to the thread's folder, `~` for home, long ones cut. */
export function displayPath(p: string, ctx: PathCtx | { cwd: string | null; home?: string | null }): string {
  if (!isAbs(p)) return p;
  const home = "home" in ctx && ctx.home !== undefined ? ctx.home : os.homedir();
  const k = key(p);
  const back = p.includes("\\") && !p.includes("/");
  const out = (s: string) => (back ? s.replace(/\//g, "\\") : s);
  const rel = below(k, ctx.cwd);
  if (rel !== null) return rel === "" ? "." : out(rel);
  const underHome = below(k, home);
  if (underHome !== null) return out(elide(underHome === "" ? "~" : `~/${underHome}`));
  return out(elide(k));
}

/** `bash -lc '…'`, `pwsh -Command …`, `cmd /c …` and the like, without the wrapper. */
export function unwrapCommand(command: string): string {
  let cmd = command.trim();
  for (let i = 0; i < 3; i++) {
    const m =
      /^(?:\S*[\\/])?(?:bash|sh|zsh|dash)(?:\.exe)?\s+(?:-[a-zA-Z]+\s+)*?-[a-zA-Z]*c[a-zA-Z]*\s+([\s\S]+)$/.exec(cmd)
      ?? /^(?:\S*[\\/])?(?:pwsh|powershell)(?:\.exe)?\s+(?:-(?!c(?:ommand)?\b)\S+\s+)*-c(?:ommand)?\s+([\s\S]+)$/i.exec(cmd)
      ?? /^(?:\S*[\\/])?cmd(?:\.exe)?\s+(?:\/[a-zA-Z]\s+)*?\/[cCkK]\s+([\s\S]+)$/.exec(cmd);
    if (!m) break;
    cmd = unquote(m[1]!.trim());
  }
  return cmd;
}

function unquote(s: string): string {
  if (s.length >= 2 && s.startsWith("'") && s.endsWith("'")) return s.slice(1, -1).replace(/'\\''/g, "'");
  if (s.length >= 2 && s.startsWith('"') && s.endsWith('"')) return s.slice(1, -1).replace(/\\(["\\$`])/g, "$1");
  return s;
}

/** A command as the transcript shows it: unwrapped, with its absolute paths shown as paths are. */
export function cleanCommand(command: string, ctx: PathCtx): string {
  const unwrapped = unwrapCommand(command);
  return unwrapped.replace(/(^|[\s'"=(])((?:\/|[A-Za-z]:[\\/])[^\s'"]*)/g, (_all, lead: string, p: string) => `${lead}${displayPath(p, ctx)}`);
}

function oneLine(s: string, max = 100): string {
  const first = s.split("\n").map((l) => l.trim()).find(Boolean) ?? "";
  const cut = first.length > max ? `${first.slice(0, max - 1)}…` : first;
  return cut + (s.trim() !== first && !cut.endsWith("…") ? " …" : "");
}

function base(p: string): string {
  return p.replace(/[\\/]+$/, "").split(/[\\/]/).pop() || p;
}

function clip(s: string, max = 60): string {
  const flat = s.replace(/\s+/g, " ").trim();
  return flat.length > max ? `${flat.slice(0, max - 1)}…` : flat;
}

/** `90` → `1m 30s`, `5400` → `1h 30m`. */
export function formatDuration(seconds: number): string {
  const s = Math.max(0, Math.round(seconds));
  if (s < 60) return `${s}s`;
  if (s < 3600) return s % 60 ? `${Math.floor(s / 60)}m ${s % 60}s` : `${Math.floor(s / 60)}m`;
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  return m ? `${h}h ${m}m` : `${h}h`;
}

const same = (activeTitle: string, title = activeTitle): Presented => ({ activeTitle, title });
/** A verb pair over one object: `Reading x` / `Read x`. */
const pair = (active: string, done: string, rest = ""): Presented => {
  const tail = rest ? ` ${rest}` : "";
  return { activeTitle: `${active}${tail}`, title: `${done}${tail}` };
};

function lineRange(offset: number | null, limit: number | null, start: number | null, end: number | null): string {
  if (start !== null || end !== null) return start !== null && end !== null ? `:${start}–${end}` : start !== null ? `:${start}` : `:1–${end}`;
  if (offset !== null && limit !== null) return `:${offset}–${offset + limit - 1}`;
  if (offset !== null) return `:${offset}`;
  if (limit !== null) return `:1–${limit}`;
  return "";
}

function countLabel(n: number | null, one: string, many: string): string | undefined {
  return n === null || n < 0 ? undefined : `${n} ${n === 1 ? one : many}`;
}

// ── The entry point ──────────────────────────────────────────────────────────────────────

/**
 * The presentation of one tool call, or null when nothing here knows the tool (the adapter keeps
 * the title it had).
 */
export function presentTool(f: ToolFacts): Presented | null {
  let server = f.server ?? null;
  let tool = f.tool ?? f.name;
  if (!server && f.name.startsWith("mcp__")) {
    const [, s, ...rest] = f.name.split("__");
    server = s || null;
    tool = rest.join("__");
  }
  const p = server ? presentMcp(f, server, tool) : presentNative(f, tool);
  return p;
}

/** Lays a presentation over an item. Stale presentation fields are removed first. */
export function applyPresented<T extends Item>(item: T, p: Presented | null): T {
  if (!p || item.kind !== "toolCall") return item;
  const out = { ...item } as T & Record<string, unknown>;
  for (const k of ["activeTitle", "name", "quiet", "outputRedundant", "holdsLabel", "outputFormat", "wakeScheduleId"]) delete out[k];
  out.title = p.title;
  out.activeTitle = p.activeTitle;
  if (p.name) out.name = p.name;
  if (p.quiet) out.quiet = true;
  if (p.outputRedundant) out.outputRedundant = true;
  if (p.holdsLabel) out.holdsLabel = p.holdsLabel;
  if (p.outputFormat) out.outputFormat = p.outputFormat;
  if (p.wakeScheduleId) out.wakeScheduleId = p.wakeScheduleId;
  if (p.tool) out.tool = p.tool;
  if (p.agentCall && !out.agentCall) out.agentCall = p.agentCall;
  if (p.incidentalImages && Array.isArray(out.images)) {
    out.images = (out.images as Array<Record<string, unknown>>).map((i) => ({ ...i, incidental: true }));
  }
  return out;
}

// ── MCP tools ────────────────────────────────────────────────────────────────────────────

const QUESTION_SERVER = /^(?:hird|yaac)_questions$/;

function presentMcp(f: ToolFacts, server: string, tool: string): Presented | null {
  if (isMeshServer(server)) return presentOwn(f, tool, `hird.${tool}`);
  if (QUESTION_SERVER.test(server)) {
    const n = arr(f.input.questions).length;
    const what = n > 1 ? `${n} questions` : "a question";
    return { ...pair("Asking you", "Asked you", what), name: `hird_questions.${tool}` };
  }
  if (server === "clock") {
    if (tool === "curr_time") return { ...pair("Checking", "Checked", "the time"), name: "clock.curr_time", quiet: true };
    if (tool === "sleep") return sleepPresentation(f, "clock.sleep");
  }
  if (isNamedAgentTool(tool) && server === "collaboration") return agentByName(f, tool);
  return thirdPartyMcp(f, server, tool);
}

const BRANDS: Record<string, string> = { github: "GitHub", gitlab: "GitLab" };

function humanize(s: string): string {
  const words = s.replace(/[_.\-]+/g, " ").replace(/\s+/g, " ").trim();
  return words ? words[0]!.toUpperCase() + words.slice(1) : s;
}

function thirdPartyMcp(f: ToolFacts, server: string, tool: string): Presented {
  let label = server;
  let rest = tool;
  if (server === "codex_apps") {
    // `codex_apps` is Codex's own plumbing: the app is the first part of the tool's name.
    const at = tool.search(/[._]/);
    label = at > 0 ? tool.slice(0, at) : "";
    rest = at > 0 ? tool.slice(at + 1) : tool;
  }
  const head = label ? (BRANDS[label.toLowerCase()] ?? humanize(label)) : "";
  const arg = primaryArg(f);
  const body = `${humanize(rest)}${arg ? ` ${arg}` : ""}`;
  const title = head ? `${head} · ${body}` : body;
  return { ...same(title), name: `${server}.${tool}` };
}

function primaryArg(f: ToolFacts): string {
  const a = f.input;
  const ctx = { cwd: f.cwd, home: f.home ?? os.homedir() };
  for (const k of ["query", "url", "path", "file_path", "title", "name"]) {
    const v = str(a[k]);
    if (!v) continue;
    if (k === "url") return clip(v.replace(/^https?:\/\//, ""));
    if (k === "path" || k === "file_path") return displayPath(v, ctx);
    return k === "query" ? `"${clip(v)}"` : clip(v);
  }
  for (const k of ["pr_number", "issue_number", "number", "id", "target"]) {
    const v = a[k];
    if (typeof v === "number") return `#${v}`;
    const s = str(v);
    if (s) return /^\d+$/.test(s) ? `#${s}` : clip(s);
  }
  return "";
}

// ── HIRD's own tools ─────────────────────────────────────────────────────────────────────

const PR_TOOLS = new Set(["pr_list", "pr_get", "pr_create", "pr_checks", "pr_rerun_checks", "pr_comments", "pr_reply"]);

function presentOwn(f: ToolFacts, tool: string, name: string): Presented | null {
  const a = f.input;
  const out = f.output ?? "";
  const ok = !f.running && !f.failed;

  if (f.agentCall) {
    return { ...agentCallTitles(f.agentCall, false, tool), name, ...(tool === "decide_worker_plan" && ok && !decisionFeedback(out) ? { outputRedundant: true as const } : {}) };
  }
  if (tool.startsWith("browser_")) return presentBrowser(f, tool.slice("browser_".length), name);
  if (PR_TOOLS.has(tool)) return presentPr(f, tool, name);

  const r = (p: Presented, redundant = false): Presented => ({ ...p, name, ...(redundant && ok ? { outputRedundant: true as const } : {}) });
  switch (tool) {
    case "post_update": {
      const what = clip(str(a.what) ?? "", 80);
      return r({ activeTitle: "Posting update", title: what ? `Posted update · "${what}"` : "Posted update" }, true);
    }
    case "settle_thread":
      return r(pair("Settling", "Settled", "thread"), true);
    case "wake_me_in": {
      const secs = num(a.duration);
      const id = /^Wake schedule ID: (\S+)\s*$/m.exec(out)?.[1];
      return { ...r({ activeTitle: "Scheduling wakeup", title: secs !== null ? `Scheduled wakeup in ${formatDuration(secs)}` : "Scheduled wakeup" }), ...(id ? { wakeScheduleId: id } : {}) };
    }
    case "propose_schedule": {
      const t = str(a.title);
      return { ...r({ activeTitle: "Proposing schedule", title: t ? `Proposed schedule "${clip(t, 80)}"` : "Proposed schedule" }), outputFormat: "markdown" };
    }
    case "call_user": {
      const brief = clip(str(a.reason) ?? "", 60);
      const q = brief ? ` · "${brief}"` : "";
      const status = str(obj(parseJson(out)).status);
      const outcome = status ? ` · ${status.replace(/([a-z])([A-Z0-9])/g, "$1 $2").toLowerCase()}` : "";
      return r({ activeTitle: `Calling you${q}`, title: `Called you${q}${ok || f.failed ? outcome : ""}` });
    }
    case "whoami":
      return { ...r(pair("Checking", "Checked", "identity")), quiet: true };
    case "define_subagent":
      return { ...r(pair("Defining", "Defined", "subagent")), quiet: true };
    case "list_targets":
      return r(pair("Listing", "Listed", "targets"));
    case "list_models": {
      const target = str(a.target);
      return r(pair("Listing", "Listed", target ? `models on ${target}` : "models"));
    }
    case "list_skills":
      return r(pair("Listing", "Listed", "skills"));
    case "load_skill":
      return r(pair("Loading", "Loaded", "skill"), true);
    case "read_skill":
      return r(skillLine("Reading", "Read", a));
    case "create_skill":
      return r(skillLine("Proposing", "Proposed", a));
    case "update_skill":
      return r(skillLine("Updating", "Updated", a));
    case "remove_skill":
      return r(skillLine("Removing", "Removed", a));
    case "list_themes":
      return r(pair("Listing", "Listed", "themes"));
    case "select_theme":
      return r(pair("Applying", "Applied", themeLabel(a)), true);
    case "import_theme":
      return r(pair("Importing", "Imported", themeLabel(a, true)), true);
    case "preview_theme":
      return r(pair("Previewing", "Previewed", themeLabel(a)));
    case "present_artifact": {
      const t = str(a.title) ?? (str(a.path) ? base(str(a.path)!) : "artifact");
      return r({ activeTitle: `Presenting ${clip(t, 80)}`, title: `Presented ${clip(t, 80)}` }, !out.includes("\n") && out.length < 240);
    }
    case "connection_diagnostics":
      return r(pair("Checking", "Checked", "connection"));
    case "read_project_icon": {
      const project = str(obj(a.project).name) ?? str(obj(a.project).id);
      return r({ activeTitle: `Reading project icon${project ? ` · ${project}` : ""}`, title: `Read project icon${project ? ` · ${project}` : ""}` });
    }
    case "list_threads":
      return r(pair("Listing", "Listed", "threads"));
    case "find_thread":
      return r(pair("Finding", "Found", str(a.query) ? `thread "${clip(str(a.query)!)}"` : "thread"));
    case "stop_all":
      return r(pair("Stopping", "Stopped", "every worker"));
    case "ask_user_questions":
      return r(pair("Asking you", "Asked you", arr(a.questions).length > 1 ? `${arr(a.questions).length} questions` : "a question"));
  }
  // Any other tool of HIRD's own server: its name, never `hird: …`.
  return r(same(humanize(tool)));
}

function decisionFeedback(out: string): boolean {
  return !!out.trim() && !/^The worker's plan exit was (?:approved|declined)/.test(out.trim());
}

function parseJson(text: string): unknown {
  try {
    return JSON.parse(text);
  } catch {
    return null;
  }
}

function skillLine(active: string, done: string, a: Json): Presented {
  const id = str(a.id);
  return pair(active, done, `skill${id ? ` · ${id}` : ""}`);
}

function themeLabel(a: Json, importing = false): string {
  let name = str(a.name);
  if (!name && importing) {
    const json = str(a.json);
    if (json) name = str(obj(parseJson(json)).name);
    else if (str(a.path)) name = base(str(a.path)!).replace(/\.json$/i, "");
  }
  return name ? `theme "${clip(name, 40)}"` : "theme";
}

// ── Pull requests ────────────────────────────────────────────────────────────────────────

function presentPr(f: ToolFacts, tool: string, name: string): Presented {
  const out = f.output ?? "";
  const ok = !f.running && !f.failed;
  const n = num(f.input.number) ?? (ok || f.failed ? Number(/#(\d+)/.exec(out.split("\n")[0] ?? "")?.[1]) || null : null);
  const pr = n !== null ? ` #${n}` : "";
  const md = { outputFormat: "markdown" as const };
  switch (tool) {
    case "pr_checks": {
      let tail = "";
      if (ok) {
        // The lines `hirdd` itself writes: `- <name>: <state>`.
        const states = [...out.matchAll(/^- .*?: (success|failure|pending|skipped)\b/gm)].map((m) => m[1]);
        const failed = states.filter((s) => s === "failure").length;
        const passed = states.filter((s) => s === "success").length;
        tail = failed ? ` · ${failed} failed` : passed ? ` · ${passed} passed` : "";
      }
      return { activeTitle: `Checking CI on${pr || " PR"}`, title: `Checked CI on${pr || " PR"}${tail}`, name, ...md };
    }
    case "pr_comments": {
      let tail = "";
      if (ok) {
        const threads = out.split("\n").filter((l) => /^Thread \S+/.test(l)).length;
        tail = ` · ${threads} ${threads === 1 ? "thread" : "threads"}`;
      }
      return { activeTitle: `Checking comments on${pr || " PR"}`, title: `Checked comments on${pr || " PR"}${tail}`, name, ...md };
    }
    case "pr_create": {
      const m = /Created #(\d+) \[[^\]]*\] (.*) \(\S+ → \S+\) \S+\s*$/m.exec(out);
      const made = m ? ` #${m[1]}` : "";
      const title = m ? ` · ${clip(m[2]!, 80)}` : "";
      return { activeTitle: "Creating PR", title: `Created PR${ok ? made + title : ""}`, name, ...md };
    }
    case "pr_get": {
      const m = /^#(\d+) \[[^\]]*\] (.*) \(\S+ → \S+\) \S+\s*$/m.exec(out);
      const num2 = m ? ` #${m[1]}` : pr;
      return { activeTitle: `Inspecting PR${pr}`, title: `Inspected PR${num2}${ok && m ? ` · ${clip(m[2]!, 80)}` : ""}`, name, ...md };
    }
    case "pr_rerun_checks":
      return { activeTitle: `Rerunning CI on${pr || " PR"}`, title: `Reran CI on${pr || " PR"}`, name };
    case "pr_reply":
      return { activeTitle: `Replying on PR${pr}`, title: `Replied on PR${pr}`, name };
    default:
      return { activeTitle: "Listing PRs", title: "Listed PRs", name, ...md };
  }
}

// ── Browser ──────────────────────────────────────────────────────────────────────────────

function shortUrl(u: string): string {
  return clip(u.replace(/^https?:\/\//, "").replace(/\/$/, ""), 60);
}

function presentBrowser(f: ToolFacts, kind: string, name: string): Presented | null {
  const a = f.input;
  const ok = !f.running && !f.failed;
  const b = (active: string, done: string, rest = ""): Presented => {
    const tail = rest ? ` ${rest}` : "";
    return { activeTitle: `${active}${tail} in browser`, title: `${done}${tail} in browser`, name };
  };
  let p: Presented | null;
  switch (kind) {
    case "open": p = b("Opening", "Opened", shortUrl(str(a.url) ?? "") || "tab"); break;
    case "navigate": {
      const h = str(a.history);
      p = h === "reload" ? b("Reloading", "Reloaded", "page")
        : h ? b(h === "back" ? "Going back" : "Going forward", h === "back" ? "Went back" : "Went forward")
        : b("Navigating to", "Navigated to", shortUrl(str(a.url) ?? "") || "page");
      break;
    }
    case "click": case "pointerClick": p = b("Clicking", "Clicked"); break;
    case "scroll": p = b("Scrolling", "Scrolled"); break;
    case "type": p = b("Typing", "Typed", `"${clip(str(a.text) ?? "", 30)}"`); break;
    case "press": p = b("Pressing", "Pressed", str(a.key) ?? "key"); break;
    case "move": p = b("Moving cursor", "Moved cursor"); break;
    case "drag": p = b("Dragging", "Dragged"); break;
    case "close": p = b("Closing tab", "Closed tab"); break;
    case "list": p = b("Listing tabs", "Listed tabs"); break;
    case "snapshot": p = b("Capturing snapshot", "Captured snapshot"); break;
    case "console": p = b("Reading console", "Read console"); break;
    case "network": p = b("Reading network", "Read network"); break;
    case "eval": p = b("Evaluating script", "Evaluated script"); break;
    case "screenshot": p = b("Capturing screenshot", "Captured screenshot"); break;
    default: return null;
  }
  if (ok && (f.output ?? "").trim() === "Done.") p.outputRedundant = true;
  if (a.observe === true && kind !== "screenshot") p.incidentalImages = true;
  return p;
}

// ── Sleep ────────────────────────────────────────────────────────────────────────────────

function sleepSeconds(a: Json): number | null {
  const ms = num(a.durationMs) ?? num(a.duration_ms) ?? num(a.ms);
  if (ms !== null) return ms / 1000;
  return num(a.seconds) ?? num(a.secs) ?? num(a.duration) ?? num(a.delay);
}

function sleepPresentation(f: ToolFacts, name: string): Presented {
  const secs = sleepSeconds(f.input);
  const dur = secs !== null ? formatDuration(secs) : "";
  return { ...pair("Waiting", "Waited", dur), name, ...(!f.running && !f.failed ? { outputRedundant: true as const } : {}) };
}

// ── Named agent tools ────────────────────────────────────────────────────────────────────

function agentByName(f: ToolFacts, tool: string): Presented | null {
  const call = namedAgentCall(tool, f.input, f.running ? null : (f.output ?? ""), f.failed);
  return call ? { ...agentCallTitles(call, true), name: tool, agentCall: call } : null;
}

// ── Native tools ─────────────────────────────────────────────────────────────────────────

const READ_TOOLS = new Set(["Read", "read_file", "view_file"]);
const EDIT_TOOLS = new Set(["Edit", "MultiEdit", "NotebookEdit", "edit_file", "replace_file_content", "multi_replace_file_content", "apply_patch"]);
const WRITE_TOOLS = new Set(["Write", "write_file", "write_to_file"]);
const COMMAND_TOOLS = new Set(["Bash", "PowerShell", "exec_command", "run_command", "shell", "local_shell", "command"]);
const AGY_SCHEMA = /(?:^|[\\/])\.gemini[\\/]antigravity-cli[\\/]mcp[\\/]([^\\/]+)[\\/]([^\\/]+)\.(?:json|md)$/i;

const FILE_KEYS = ["file_path", "notebook_path", "path", "TargetFile", "AbsolutePath", "target_file", "filePath", "file", "Path"];

function presentNative(f: ToolFacts, tool: string): Presented | null {
  const a = f.input;
  const ctx = { cwd: f.cwd, home: f.home ?? os.homedir() };
  const ok = !f.running && !f.failed;
  const path = (): string | null => pick(a, ...FILE_KEYS) ?? f.paths?.[0] ?? null;
  const shown = (p: string | null): string => (p ? displayPath(p, ctx) : "");
  const n = (p: Presented): Presented => ({ ...p, name: tool });

  if (f.agentCall) return { ...agentCallTitles(f.agentCall, true), name: tool };
  if (isNamedAgentTool(tool) && f.harness !== "claude") return agentByName(f, tool);
  if (tool === "subAgentActivity") {
    const call = subAgentActivityCall(a);
    return call ? { ...agentCallTitles(call, true), name: tool, agentCall: call } : null;
  }

  // 15. Quiet plumbing.
  switch (tool) {
    case "ToolSearch": return { ...n(pair("Loading", "Loaded", "tools")), quiet: true };
    case "StructuredOutput": return { ...n(pair("Returning", "Returned", "structured output")), quiet: true };
    case "list_mcp_resources": return { ...n(pair("Listing", "Listed", "MCP resources")), quiet: true };
    case "list_mcp_resource_templates": return { ...n(pair("Listing", "Listed", "MCP resource templates")), quiet: true };
    case "mode_changed": return { ...n(pair("Changing", "Changed", "mode")), quiet: true };
    case "define_subagent": return { ...n(pair("Defining", "Defined", "subagent")), quiet: true };
  }

  // 1, 2. Running a command.
  if (COMMAND_TOOLS.has(tool) || f.kind === "execute") return presentCommand(f, tool, ctx);
  if (tool === "BashOutput" || tool === "TaskOutput") {
    const id = pick(a, "bash_id", "shell_id", "task_id", "id");
    const label = (id && f.tasks?.get(id)) || "background command";
    return n(pair("Reading output of", "Read output of", label));
  }
  if (tool === "write_stdin") {
    const chars = typeof a.chars === "string" ? a.chars : null;
    const sid = pick(a, "session_id", "sessionId", "id");
    const command = str(a.command) ? oneLine(cleanCommand(str(a.command)!, ctx), 60) : null;
    const label = (sid && f.tasks?.get(sid)) || command || "running command";
    if (chars === "") return { ...n(same("Polling running command", "Polled running command")), quiet: true };
    // Codex does not say what was typed: it is only known that the command was looked at.
    if (chars === null) return n(pair("Checking", "Checked", label));
    return n(pair("Sending input to", "Sent input to", label));
  }

  // 3. Reading a file.
  if (READ_TOOLS.has(tool)) {
    const p = path();
    if (p && f.harness === "agy") {
      const schema = AGY_SCHEMA.exec(p);
      if (schema) {
        return { ...same("Loading tool schema", `Loaded tool schema · ${schema[1]}/${schema[2]}`), name: "agy.mcp_schema_read", quiet: true };
      }
    }
    if (f.hasImages && ok && p) return { ...pair("Viewing", "Viewed", base(p)), name: tool, tool: "image" };
    const known = p ? f.outputPaths?.get(p) : undefined;
    if (known) return n(pair("Reading output of", "Read output of", known));
    const range = lineRange(num(a.offset), num(a.limit), num(a.StartLine) ?? num(a.start_line), num(a.EndLine) ?? num(a.end_line));
    return n(pair("Reading", "Read", p ? `${shown(p)}${range}` : "file"));
  }

  // 4. Editing, creating, deleting, renaming.
  if (EDIT_TOOLS.has(tool) || WRITE_TOOLS.has(tool) || f.kind === "edit" || f.kind === "delete" || f.kind === "move" || tool === "delete" || tool === "move" || tool === "delete_file" || tool === "move_file") {
    return n(presentFileEdit(f, tool, ctx, path()));
  }

  // 5. Searching code.
  if (tool === "Grep" || tool === "grep_search" || tool === "grep") {
    const pat = pick(a, "pattern", "Query", "query");
    const where = pick(a, "path", "SearchPath", "search_path");
    const scope = where ? ` in ${shown(where)}` : "";
    const s = obj(f.structured);
    const holds = countLabel(num(s.numMatches), "match", "matches")
      ?? (s.mode === "content" ? countLabel(num(s.numLines), "match", "matches") : undefined)
      ?? (s.mode === "files_with_matches" || num(s.numFiles) !== null ? countLabel(num(s.numFiles), "file", "files") : undefined);
    return { ...n(pair("Searching", "Searched", pat ? `"${clip(pat)}"${scope}` : "code")), ...(holds ? { holdsLabel: holds } : {}) };
  }

  // 6. Finding files.
  if (tool === "Glob" || tool === "find_by_name" || tool === "glob") {
    const pat = pick(a, "pattern", "Pattern");
    const where = pick(a, "path", "SearchDirectory");
    const scope = where ? ` in ${shown(where)}` : "";
    const holds = countLabel(num(obj(f.structured).numFiles), "file", "files");
    return { ...n(pair("Finding files matching", "Found files matching", pat ? `${clip(pat)}${scope}` : "")), ...(holds ? { holdsLabel: holds } : {}) };
  }
  if (tool === "list_dir" || tool === "ls") {
    const p = pick(a, "DirectoryPath", "path");
    return n(pair("Listing", "Listed", p ? shown(p) : "folder"));
  }

  // 7. Waiting and background tasks.
  switch (tool) {
    case "sleep":
    case "clock.sleep":
      return sleepPresentation(f, tool === "sleep" ? "sleep" : "clock.sleep");
    case "wait":
    case "t3_background_wait": {
      const id = pick(a, "cell_id", "cellId", "session_id", "task_id");
      return n(pair("Waiting for", "Waited for", (id && f.tasks?.get(id)) || "background command"));
    }
    case "Monitor": {
      const d = clip(str(a.description) ?? str(a.command) ?? "output", 60);
      const s = obj(f.structured);
      const st = str(s.status) ?? str(s.state);
      const tail = ok && st && /expired|timed_?out/i.test(st) ? " · expired" : ok && st && /stopped|cancel/i.test(st) ? " · stopped" : "";
      return { activeTitle: `Watching ${d}`, title: `Watched ${d}${tail}`, name: tool };
    }
    case "TaskStop":
    case "KillShell": {
      const id = pick(a, "task_id", "shell_id", "taskId", "id");
      const label = (id && f.tasks?.get(id)) || (id ? `task ${shortTail(id)}` : "task");
      return { ...n(pair("Stopping", "Stopped", label)), ...(ok ? { outputRedundant: true as const } : {}) };
    }
    case "manage_task": {
      const action = (pick(a, "action", "Action") ?? "status").toLowerCase();
      const id = pick(a, "task_id", "TaskId", "id");
      const label = (id && f.tasks?.get(id)) || (id ? `task ${shortTail(id)}` : "task");
      if (/kill|stop|cancel/.test(action)) return { ...n(pair("Stopping", "Stopped", label)), ...(ok ? { outputRedundant: true as const } : {}) };
      if (/list/.test(action)) return n(pair("Listing", "Listed", "tasks"));
      if (/input|send|write/.test(action)) return n(pair("Sending input to", "Sent input to", label));
      return n(pair("Checking", "Checked", label));
    }
  }

  // 8. The web.
  switch (tool) {
    case "WebSearch": case "search_web": case "webSearch": {
      const action = obj(a.action);
      if (tool === "webSearch" && action.type === "openPage") return presentFetch(str(action.url), tool);
      if (tool === "webSearch" && action.type === "findInPage") {
        const host = shortUrl(str(action.url) ?? "").split("/")[0] || "page";
        const pat = clip(str(action.pattern) ?? "", 40);
        return { ...same(`Finding "${pat}" on ${host}`, `Found "${pat}" on ${host}`), name: tool };
      }
      const q = str(a.query) ?? str(action.query) ?? arr(action.queries).find((x): x is string => typeof x === "string") ?? null;
      return n(pair("Searching web", "Searched web", q ? `"${clip(q)}"` : ""));
    }
    case "WebFetch": case "read_url_content": case "fetch":
      return { ...presentFetch(pick(a, "url", "Url"), tool), outputFormat: "markdown" };
  }

  // 12. Images and artifacts.
  switch (tool) {
    case "imageView": {
      const p = pick(a, "path") ?? f.paths?.[0];
      return n(pair("Viewing", "Viewed", p ? base(p) : "image"));
    }
    case "imageGeneration": return n(pair("Generating", "Generated", "image"));
  }

  // 13. Questions and messages to the user.
  switch (tool) {
    case "ask_question": case "request_user_input": case "AskUserQuestion": {
      const count = arr(a.questions).length;
      return n(pair("Asking you", "Asked you", count > 1 ? `${count} questions` : "a question"));
    }
    case "send_message_to_user_async": return n(pair("Messaging", "Messaged", "you"));
  }

  // 14. Plans, workflows, scheduling, skills.
  switch (tool) {
    case "EnterPlanMode": return n(same("Entering plan mode", "Entered plan mode"));
    case "ExitPlanMode": return n(same("Submitting plan", "Submitted plan"));
    case "EnterWorktree": {
      const w = str(a.name) ?? str(a.path);
      return n(same(`Switching to worktree${w ? ` ${clip(w, 50)}` : ""}`, `Switched to worktree${w ? ` ${clip(w, 50)}` : ""}`));
    }
    case "ExitWorktree": return n(same("Leaving worktree", "Left worktree"));
    case "ScheduleWakeup": case "schedule": {
      const secs = num(a.delaySeconds) ?? num(a.delay_seconds) ?? num(a.seconds);
      return n(same("Scheduling wakeup", secs !== null ? `Scheduled wakeup in ${formatDuration(secs)}` : "Scheduled wakeup"));
    }
    case "CronCreate": return n(same("Scheduling cron", `Scheduled cron${str(a.cron) ? ` ${clip(str(a.cron)!, 40)}` : ""}`));
    case "CronList": return n(pair("Listing", "Listed", "cron jobs"));
    case "CronDelete": return n(pair("Removing", "Removed", "cron job"));
    case "Skill": case "load_skill": return { ...n(pair("Loading", "Loaded", `skill${str(a.skill) ? ` ${str(a.skill)}` : ""}`)), ...(ok ? { outputRedundant: true as const } : {}) };
  }

  // Claude's `describeTool` and Codex's own wording stand for the rest.
  if (tool === "clock__curr_time") return { ...n(pair("Checking", "Checked", "the time")), quiet: true };
  return null;
}

function shortTail(id: string): string {
  return id.length > 8 ? id.slice(0, 8) : id;
}

function presentFetch(url: string | null, tool: string): Presented {
  return { ...pair("Fetching", "Fetched", url ? shortUrl(url) : "page"), name: tool };
}

function presentCommand(f: ToolFacts, tool: string, ctx: PathCtx): Presented {
  const a = f.input;
  const raw = pick(a, "command", "cmd", "CommandLine", "commandLine") ?? "";
  if (f.source === "userShell") {
    // A `!command`: titled by what the user typed, never by a harness wrapper (P344, P346).
    return { ...same(raw), name: tool };
  }
  const first = (f.actions ?? []).length === 1 ? obj((f.actions ?? [])[0]) : null;
  if (first) {
    const actionCtx = ctx;
    if (first.type === "read" && str(first.path)) {
      const known = f.outputPaths?.get(first.path as string);
      if (known) return { ...pair("Reading output of", "Read output of", known), name: tool };
      return { ...pair("Reading", "Read", displayPath(first.path as string, actionCtx)), name: tool };
    }
    if (first.type === "search" && (str(first.query) || str(first.path))) {
      const pat = str(first.query);
      const where = str(first.path) ? ` in ${displayPath(first.path as string, actionCtx)}` : "";
      const empty = f.exitCode === 1 && !(f.output ?? "").trim();
      const what = pat ? `"${clip(pat)}"${where}` : where.trim();
      return {
        activeTitle: `Searching ${what}`,
        title: `Searched ${what}${!f.running && empty ? " · no matches" : ""}`,
        name: tool,
      };
    }
    if (first.type === "listFiles") {
      const where = str(first.path) ? displayPath(first.path as string, actionCtx) : ".";
      return { ...pair("Listing files in", "Listed files in", where), name: tool };
    }
  }
  const cmd = cleanCommand(raw, ctx);
  // A command that only reads a background command's output file.
  const bg = /^(?:cat|tail|head)(?:\s+-[A-Za-z0-9]+(?:\s+\d+)?)*\s+(?:'([^']+)'|"([^"]+)"|(\S+))$/.exec(unwrapCommand(raw).trim());
  const target = bg ? (bg[1] ?? bg[2] ?? bg[3])! : null;
  const known = target ? f.outputPaths?.get(target) : undefined;
  if (known) return { ...pair("Reading output of", "Read output of", known), name: tool };
  const description = str(a.description) ?? f.summary ?? null;
  if ((cmd.includes("\n") || cmd.length > 80) && description) return { ...same(clip(description.trim(), 120)), name: tool };
  const line = oneLine(cmd) || tool;
  return { ...pair("Running", "Ran", line), name: tool };
}

function presentFileEdit(f: ToolFacts, tool: string, ctx: PathCtx, path: string | null): Presented {
  const a = f.input;
  const changes = f.changes ?? [];
  if (changes.length > 0) return presentChanges(changes, ctx);
  const del = f.kind === "delete" || tool === "delete" || tool === "delete_file";
  const move = f.kind === "move" || tool === "move" || tool === "move_file";
  if (del) return pair("Deleting", "Deleted", path ? displayPath(path, ctx) : "file");
  if (move) {
    const from = pick(a, "source", "from", "SourcePath", "old_path", "src") ?? path;
    const to = pick(a, "destination", "to", "DestinationPath", "new_path", "dest", "target");
    const rest = from && to ? `${displayPath(from, ctx)} → ${displayPath(to, ctx)}` : from ? displayPath(from, ctx) : "file";
    return pair("Renaming", "Renamed", rest);
  }
  const p = path ? displayPath(path, ctx) : "file";
  if (tool === "NotebookEdit") {
    const cell = str(a.cell_id) ?? (num(a.cell_number) !== null ? String(a.cell_number) : null);
    const mode = str(a.edit_mode);
    const suffix = cell ? ` · cell ${cell}` : mode === "insert" ? " · new cell" : "";
    return pair("Editing", "Edited", `${p}${suffix}`);
  }
  if (WRITE_TOOLS.has(tool)) {
    return f.created === true ? pair("Creating", "Created", p) : pair("Writing", "Edited", p);
  }
  return pair("Editing", "Edited", p);
}

/** Codex `fileChange`: one verb for one change; for many, the count. */
function presentChanges(changes: FileChange[], ctx: PathCtx): Presented {
  if (changes.length === 1) {
    const c = changes[0]!;
    const p = displayPath(c.path, ctx);
    switch (c.change) {
      case "add": return pair("Creating", "Created", p);
      case "delete": return pair("Deleting", "Deleted", p);
      case "rename": return pair("Renaming", "Renamed", c.newPath ? `${p} → ${displayPath(c.newPath, ctx)}` : p);
      default: return pair("Editing", "Edited", p);
    }
  }
  const kinds = new Set(changes.map((c) => c.change));
  if (kinds.size === 1 && kinds.has("add")) return pair("Creating", "Created", `${changes.length} files`);
  if (kinds.size === 1 && kinds.has("delete")) return pair("Deleting", "Deleted", `${changes.length} files`);
  return pair("Editing", "Edited", `${changes.length} files`);
}
