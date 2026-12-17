// How tool calls read in the transcript (providers/tool-presentation.ts): the 16 families, the
// same action across Claude Code, Codex and Antigravity, and the rules that hold throughout.

import { test } from "node:test";
import assert from "node:assert/strict";
import type { Item } from "../src/protocol/generated/types.js";
import { cleanCommand, displayPath, formatDuration, presentTool, unwrapCommand, type ToolFacts } from "../src/providers/tool-presentation.js";
import { toolCallItem, withResult } from "../src/providers/claude/translate.js";
import { mapItem } from "../src/providers/codex/mapping.js";
import { mapToolCallItem, stripAgyWrapper } from "../src/providers/agy/mapping.js";
import { claudeAgentCall, meshAgentCall, namedAgentCall } from "../src/providers/agentcalls.js";

const CWD = "/work/hird";
const HOME = "/home/u";

type Tc = Extract<Item, { kind: "toolCall" }>;
const tc = (i: Item) => i as Tc & Record<string, unknown>;

function facts(over: Partial<ToolFacts> & { name: string }): ToolFacts {
  return { harness: "claude", input: {}, cwd: CWD, home: HOME, running: false, failed: false, ...over };
}
/** The running and the finished title of a call. */
function titles(over: Partial<ToolFacts> & { name: string }, result: Partial<ToolFacts> = {}): [string, string] {
  const running = presentTool(facts({ ...over, running: true }));
  const done = presentTool(facts({ ...over, ...result }));
  assert.ok(running && done, `${over.name} is presented`);
  return [running.activeTitle, done.title];
}

// ── Paths and commands ───────────────────────────────────────────────────────────────────

test("paths: relative to the folder on Linux, Windows and WSL; home is ~; long external paths are cut in the middle", () => {
  const lin = { cwd: "/work/hird", home: HOME };
  assert.equal(displayPath("/work/hird/src/thread.rs", lin), "src/thread.rs");
  assert.equal(displayPath("/work/hird", lin), ".");
  assert.equal(displayPath("/work/hirdx/a", lin), "/work/hirdx/a", "a sibling is not inside");
  assert.equal(displayPath("/home/u/notes/a.md", lin), "~/notes/a.md");
  assert.equal(displayPath("src/a.rs", lin), "src/a.rs");
  assert.equal(displayPath("/tmp/claude-1000/-home-u-hird/abc-def-ghi/tasks/bhofz2a9d.output", lin), "/tmp/…/tasks/bhofz2a9d.output");
  const win = { cwd: "C:\\Users\\u\\proj", home: "C:\\Users\\u" };
  assert.equal(displayPath("C:\\Users\\u\\proj\\src\\main.rs", win), "src\\main.rs");
  assert.equal(displayPath("c:\\users\\u\\PROJ\\a.txt", win), "a.txt", "drive paths compare without case");
  assert.equal(displayPath("C:\\Users\\u\\.cargo\\config.toml", win), "~\\.cargo\\config.toml");
  const wsl = { cwd: "/mnt/c/Users/u/proj", home: "/home/u" };
  assert.equal(displayPath("/mnt/c/Users/u/proj/src/a.ts", wsl), "src/a.ts");
  assert.equal(displayPath("C:\\Users\\u\\proj\\src\\a.ts", wsl), "src\\a.ts", "a Windows path in a WSL thread");
});

test("commands: shell wrappers come off, with their quotes", () => {
  assert.equal(unwrapCommand(`/bin/bash -lc 'git status --short'`), "git status --short");
  assert.equal(unwrapCommand(`/bin/bash -lc "echo \\"hi\\" && ls"`), 'echo "hi" && ls');
  assert.equal(unwrapCommand(`bash -c 'echo '\\''x'\\'''`), "echo 'x'");
  assert.equal(unwrapCommand(`pwsh -NoProfile -Command Get-ChildItem`), "Get-ChildItem");
  assert.equal(unwrapCommand(`powershell.exe -Command "Get-Date"`), "Get-Date");
  assert.equal(unwrapCommand(`cmd /c dir C:\\`), "dir C:\\");
  assert.equal(unwrapCommand(`zsh -lc "bash -c 'ls'"`), "ls", "nested wrappers");
  assert.equal(unwrapCommand("npm run build"), "npm run build");
  assert.equal(cleanCommand(`cat /work/hird/src/a.rs /home/u/x`, { cwd: CWD, home: HOME }), "cat src/a.rs ~/x");
});

test("durations", () => {
  assert.equal(formatDuration(45), "45s");
  assert.equal(formatDuration(90), "1m 30s");
  assert.equal(formatDuration(3600), "1h");
  assert.equal(formatDuration(5400), "1h 30m");
});

// ── 1. Running a command ─────────────────────────────────────────────────────────────────

test("1 command: Running / Ran, the wrapper stripped, paths relative", () => {
  assert.deepEqual(titles({ name: "Bash", input: { command: "cargo test -p hird-protocol" } }), ["Running cargo test -p hird-protocol", "Ran cargo test -p hird-protocol"]);
  assert.deepEqual(titles({ harness: "codex", name: "exec_command", input: { command: `/bin/bash -lc 'ls /work/hird/docs'` } }), ["Running ls docs", "Ran ls docs"]);
  assert.deepEqual(titles({ name: "PowerShell", input: { command: "Get-ChildItem" } }), ["Running Get-ChildItem", "Ran Get-ChildItem"]);
});

test("1 command: the description stands in only for a long or multi-line command, and is never prefixed", () => {
  const long = `${"echo ".repeat(20)}done`;
  assert.ok(long.length > 80);
  const [a, d] = titles({ name: "Bash", input: { command: long, description: "Print a lot" } });
  assert.deepEqual([a, d], ["Print a lot", "Print a lot"]);
  const multi = "set -e\nnpm ci\nnpm test";
  assert.deepEqual(titles({ name: "Bash", input: { command: multi, description: "Install and test" } }), ["Install and test", "Install and test"]);
  // A short one-liner keeps its command, description or not.
  assert.deepEqual(titles({ name: "Bash", input: { command: "ls -la", description: "List files" } }), ["Running ls -la", "Ran ls -la"]);
  // No description: the first line, marked as cut.
  assert.equal(presentTool(facts({ name: "Bash", input: { command: multi } }))!.title, "Ran set -e …");
  // Agy's summary plays the same part.
  const agy = presentTool(facts({ harness: "agy", name: "run_command", kind: "execute", input: { CommandLine: multi }, summary: "Install and test" }))!;
  assert.equal(agy.title, "Install and test");
});

test("1 command: a background command's output file reads as the task, by an exact known path", () => {
  const outputPaths = new Map([["/tmp/claude-1000/s/tasks/bhofz2a9d.output", "npm run dev"]]);
  const known = presentTool(facts({ name: "Bash", input: { command: "cat /tmp/claude-1000/s/tasks/bhofz2a9d.output" }, outputPaths }))!;
  assert.deepEqual([known.activeTitle, known.title], ["Reading output of npm run dev", "Read output of npm run dev"]);
  const read = presentTool(facts({ name: "Read", input: { file_path: "/tmp/claude-1000/s/tasks/bhofz2a9d.output" }, outputPaths }))!;
  assert.equal(read.title, "Read output of npm run dev");
  // Unknown: a clean, cut path; a command stays a command with its path cut.
  const far = "/tmp/claude-1000/-home-u-hird/abc-def-ghi/tasks/other.output";
  const unknown = presentTool(facts({ name: "Read", input: { file_path: far } }))!;
  assert.equal(unknown.title, "Read /tmp/…/tasks/other.output");
  const cmd = presentTool(facts({ name: "Bash", input: { command: `cat ${far}` } }))!;
  assert.equal(cmd.title, "Ran cat /tmp/…/tasks/other.output");
});

test("1 command: write_stdin sends input, and an empty poll is quiet", () => {
  assert.deepEqual(titles({ harness: "codex", name: "write_stdin", input: { session_id: "5", chars: "y\n" } }), ["Sending input to running command", "Sent input to running command"]);
  const poll = presentTool(facts({ harness: "codex", name: "write_stdin", input: { session_id: "5", chars: "" } }))!;
  assert.equal(poll.quiet, true);
  assert.equal(poll.title, "Polled running command");
});

test("2 user shell: a !command keeps what was typed", () => {
  const p = presentTool(facts({ harness: "codex", name: "exec_command", source: "userShell", input: { command: "ls -la" } }))!;
  assert.deepEqual([p.activeTitle, p.title], ["ls -la", "ls -la"]);
});

// ── 3. Reading a file ────────────────────────────────────────────────────────────────────

test("3 read: Reading / Read with the relative path and a range", () => {
  assert.deepEqual(titles({ name: "Read", input: { file_path: "/work/hird/src/thread.rs" } }), ["Reading src/thread.rs", "Read src/thread.rs"]);
  assert.equal(presentTool(facts({ name: "Read", input: { file_path: "/work/hird/a.rs", offset: 10, limit: 20 } }))!.title, "Read a.rs:10–29");
  assert.equal(presentTool(facts({ harness: "agy", name: "read_file", input: { AbsolutePath: "/work/hird/a.rs", StartLine: 3, EndLine: 9 } }))!.title, "Read a.rs:3–9");
  const codex = presentTool(facts({ harness: "codex", name: "exec_command", input: { command: "cat src/a.rs" }, actions: [{ type: "read", command: "cat src/a.rs", name: "a.rs", path: "/work/hird/src/a.rs" }] }))!;
  assert.deepEqual([codex.activeTitle, codex.title], ["Reading src/a.rs", "Read src/a.rs"]);
});

test("3 read: an image read is a viewed image", () => {
  const p = presentTool(facts({ name: "Read", input: { file_path: "/work/hird/shot.png" }, hasImages: true }))!;
  assert.equal(p.tool, "image");
  assert.equal(p.title, "Viewed shot.png");
});

test("15 agy: reading the lazy MCP schema folder is quiet, like ToolSearch", () => {
  const schema = presentTool(facts({ harness: "agy", name: "read_file", input: { AbsolutePath: "/home/u/.gemini/antigravity-cli/mcp/hird/spawn_thread.json" } }))!;
  assert.equal(schema.quiet, true);
  assert.equal(schema.name, "agy.mcp_schema_read");
  assert.equal(schema.activeTitle, "Loading tool schema");
  assert.equal(schema.title, "Loaded tool schema · hird/spawn_thread");
  assert.equal(presentTool(facts({ harness: "agy", name: "read_file", input: { path: "C:\\Users\\u\\.gemini\\antigravity-cli\\mcp\\hird\\instructions.md" } }))!.title, "Loaded tool schema · hird/instructions");
  const normal = presentTool(facts({ harness: "agy", name: "read_file", input: { AbsolutePath: "/work/hird/src/a.ts" } }))!;
  assert.equal(normal.title, "Read src/a.ts");
  assert.equal(normal.quiet, undefined);
});

// ── 4. Editing ───────────────────────────────────────────────────────────────────────────

test("4 edit: Edited, Created, Deleted, Renamed, with workspace-relative paths", () => {
  assert.deepEqual(titles({ name: "Edit", input: { file_path: "/work/hird/src/a.rs" } }), ["Editing src/a.rs", "Edited src/a.rs"]);
  assert.equal(presentTool(facts({ name: "Write", input: { file_path: "/work/hird/new.md" }, created: true }))!.title, "Created new.md");
  assert.equal(presentTool(facts({ name: "Write", input: { file_path: "/work/hird/old.md" }, created: false }))!.title, "Edited old.md");
  assert.equal(presentTool(facts({ name: "NotebookEdit", input: { notebook_path: "/work/hird/n.ipynb", cell_id: "c3" } }))!.title, "Edited n.ipynb · cell c3");
  assert.equal(presentTool(facts({ harness: "agy", name: "delete", kind: "delete", input: { path: "/work/hird/x.txt" } }))!.title, "Deleted x.txt");
  assert.equal(presentTool(facts({ harness: "agy", name: "move", kind: "move", input: { source: "/work/hird/a", destination: "/work/hird/b" } }))!.title, "Renamed a → b");
  // Agy names the file only in its diff.
  assert.equal(presentTool(facts({ harness: "agy", name: "edit_file", kind: "edit", input: {}, paths: ["src/z.ts"] }))!.title, "Edited src/z.ts");
});

test("4 edit: Codex file changes by kind", () => {
  const one = (change: "add" | "delete" | "modify" | "rename", extra = {}) =>
    presentTool(facts({ harness: "codex", name: "apply_patch", changes: [{ path: "/work/hird/f.rs", change, ...extra }] }))!;
  assert.equal(one("add").title, "Created f.rs");
  assert.equal(one("delete").title, "Deleted f.rs");
  assert.equal(one("modify").title, "Edited f.rs");
  assert.equal(one("rename", { newPath: "/work/hird/g.rs" }).title, "Renamed f.rs → g.rs");
  const many = presentTool(facts({ harness: "codex", name: "apply_patch", running: true, changes: [{ path: "a", change: "modify" }, { path: "b", change: "add" }] }))!;
  assert.equal(many.activeTitle, "Editing 2 files");
});

test("4 edit: a Claude edit's title and its failure text survive the adapter", () => {
  const call = toolCallItem("e1", "t", "Edit", { file_path: "/work/hird/a.rs", old_string: "x", new_string: "y" }, CWD);
  assert.equal(tc(call).activeTitle, "Editing a.rs");
  const failed = withResult(call, { is_error: true, content: "<tool_use_error>String to replace not found in file.</tool_use_error>" }, undefined, undefined, { cwd: CWD });
  assert.equal(tc(failed).status, "failed");
  assert.match(tc(failed).output as string, /String to replace not found/);
  const ok = withResult(call, { content: "updated" }, undefined, undefined, { cwd: CWD });
  assert.equal(tc(ok).title, "Edited a.rs");
});

// ── 5, 6. Search and find ────────────────────────────────────────────────────────────────

test("5 search: Searching / Searched, scoped, counts only from structured results", () => {
  assert.deepEqual(titles({ name: "Grep", input: { pattern: "fn main", path: "/work/hird/src" } }), [`Searching "fn main" in src`, `Searched "fn main" in src`]);
  const counted = presentTool(facts({ name: "Grep", input: { pattern: "x" }, structured: { mode: "content", numLines: 14 }, output: "a:1:x\nb:2:x" }))!;
  assert.equal(counted.holdsLabel, "14 matches");
  const files = presentTool(facts({ name: "Grep", input: { pattern: "x" }, structured: { mode: "files_with_matches", numFiles: 1 } }))!;
  assert.equal(files.holdsLabel, "1 file");
  // Stdout is never counted.
  assert.equal(presentTool(facts({ name: "Grep", input: { pattern: "x" }, output: "a:1:x\nb:2:x\nc:3:x" }))!.holdsLabel, undefined);
});

test("5 search: a Codex search that finds nothing is an answer, not a failure", () => {
  const raw = {
    type: "commandExecution", id: "c1", status: "failed", command: "/bin/bash -lc \"rg foo src\"", cwd: CWD, exitCode: 1, aggregatedOutput: "",
    commandActions: [{ type: "search", command: "rg foo src", query: "foo", path: "src" }],
  };
  const item = tc(mapItem(raw as never, "t", "completed"));
  assert.equal(item.status, "completed");
  assert.equal(item.title, `Searched "foo" in src · no matches`);
  assert.equal(item.exitCode, 1);
  // With output, or another exit code, it is still what it was.
  assert.equal(tc(mapItem({ ...raw, aggregatedOutput: "boom" } as never, "t", "completed")).status, "failed");
  assert.equal(tc(mapItem({ ...raw, exitCode: 2 } as never, "t", "completed")).status, "failed");
});

test("6 find files: Finding files matching", () => {
  assert.deepEqual(titles({ name: "Glob", input: { pattern: "**/*.rs" } }), ["Finding files matching **/*.rs", "Found files matching **/*.rs"]);
  assert.equal(presentTool(facts({ name: "Glob", input: { pattern: "*.rs" }, structured: { numFiles: 8, filenames: [] } }))!.holdsLabel, "8 files");
  const codex = presentTool(facts({ harness: "codex", name: "exec_command", input: { command: "ls src" }, actions: [{ type: "listFiles", command: "ls src", path: "/work/hird/src" }] }))!;
  assert.equal(codex.title, "Listed files in src");
});

// ── 7. Waiting and background tasks ──────────────────────────────────────────────────────

test("7 waits: sleep, background waits, Monitor and stopping a task", () => {
  const sleep = presentTool(facts({ harness: "codex", name: "sleep", input: { durationMs: 90_000 } }))!;
  assert.deepEqual([sleep.activeTitle, sleep.title, sleep.outputRedundant], ["Waiting 1m 30s", "Waited 1m 30s", true]);
  const mcpSleep = presentTool(facts({ name: "mcp__clock__sleep", input: { seconds: 30 } }))!;
  assert.equal(mcpSleep.title, "Waited 30s");
  assert.equal(presentTool(facts({ name: "mcp__clock__sleep", input: { seconds: 30 }, running: true }))!.outputRedundant, undefined);
  const tasks = new Map([["cell1", "npm test"]]);
  assert.deepEqual(titles({ harness: "codex", name: "wait", input: { cell_id: "cell1" }, tasks }), ["Waiting for npm test", "Waited for npm test"]);
  const mon = presentTool(facts({ name: "Monitor", input: { description: "the build log" }, structured: { status: "expired" } }))!;
  assert.deepEqual([mon.activeTitle, mon.title], ["Watching the build log", "Watched the build log · expired"]);
  const stop = presentTool(facts({ name: "TaskStop", input: { task_id: "b1" }, tasks: new Map([["b1", "npm run dev"]]) }))!;
  assert.deepEqual([stop.activeTitle, stop.title, stop.outputRedundant], ["Stopping npm run dev", "Stopped npm run dev", true]);
  assert.equal(presentTool(facts({ harness: "agy", name: "manage_task", input: { Action: "kill", TaskId: "t1" } }))!.title, "Stopped task t1");
  assert.equal(presentTool(facts({ harness: "agy", name: "manage_task", input: { Action: "list" } }))!.title, "Listed tasks");
});

// ── 8. Web ───────────────────────────────────────────────────────────────────────────────

test("8 web: search, fetch, find in page", () => {
  assert.deepEqual(titles({ name: "WebSearch", input: { query: "egui layout" } }), [`Searching web "egui layout"`, `Searched web "egui layout"`]);
  const fetch = presentTool(facts({ name: "WebFetch", input: { url: "https://docs.rs/egui/latest/egui/" } }))!;
  assert.deepEqual([fetch.activeTitle, fetch.title, fetch.outputFormat], ["Fetching docs.rs/egui/latest/egui", "Fetched docs.rs/egui/latest/egui", "markdown"]);
  const open = presentTool(facts({ harness: "codex", name: "webSearch", input: { action: { type: "openPage", url: "https://a.dev/x" } } }))!;
  assert.equal(open.title, "Fetched a.dev/x");
  const find = presentTool(facts({ harness: "codex", name: "webSearch", input: { action: { type: "findInPage", url: "https://a.dev/x", pattern: "needle" } } }))!;
  assert.deepEqual([find.activeTitle, find.title], [`Finding "needle" on a.dev`, `Found "needle" on a.dev`]);
  const search = presentTool(facts({ harness: "codex", name: "webSearch", input: { query: "q", action: { type: "search", query: "q" } } }))!;
  assert.equal(search.title, `Searched web "q"`);
  assert.equal(presentTool(facts({ harness: "agy", name: "search_web", input: { query: "z" } }))!.title, `Searched web "z"`);
});

// ── 9. Agent calls ───────────────────────────────────────────────────────────────────────

test("9 agent calls: the legacy yaac server is HIRD's own", () => {
  const call = claudeAgentCall("mcp__yaac__send_message", { to: "a/t1", text: "hi" }, null);
  assert.equal(call?.kind, "message");
  const item = tc(toolCallItem("m1", "t", "mcp__yaac__wait", { threads: ["a/t1"] }, CWD));
  assert.equal(item.agentCall?.kind, "wait");
  assert.equal(item.activeTitle, "Waiting for t1");
  assert.equal(item.name, "hird.wait");
});

test("9 agent calls: search_threads, decide_worker_plan, ListAgents, named tools", () => {
  const search = meshAgentCall("search_threads", { query: "billing" }, null)!;
  const s = presentTool(facts({ name: "mcp__hird__search_threads", input: { query: "billing" }, agentCall: search }))!;
  assert.deepEqual([s.activeTitle, s.title], [`Searching threads "billing"`, `Searched threads "billing"`]);
  const decide = meshAgentCall("decide_worker_plan", { thread: "a/Worker", requestId: "r", proceed: true }, "The worker's plan exit was approved.")!;
  const d = presentTool(facts({ name: "mcp__hird__decide_worker_plan", input: { thread: "a/Worker", proceed: true }, agentCall: decide, output: "The worker's plan exit was approved." }))!;
  assert.equal(d.title, "Approved plan for Worker");
  assert.equal(d.outputRedundant, true);
  const no = meshAgentCall("decide_worker_plan", { thread: "a/Worker", requestId: "r", proceed: false }, "The worker's plan exit was declined; its mode was not changed.")!;
  assert.equal(presentTool(facts({ name: "mcp__hird__decide_worker_plan", input: { thread: "a/Worker", proceed: false }, agentCall: no, output: "x" }))!.title, "Requested changes on Worker");
  assert.equal(claudeAgentCall("ListAgents", {}, null)?.kind, "list");
  assert.equal(namedAgentCall("spawn_agent", { message: "do it", agent_type: "explorer" }, null)?.kind, "spawn");
  assert.equal(namedAgentCall("interrupt_agent", { target: "x" }, "ok")?.outcome, "stopped");
  assert.equal(namedAgentCall("manage_subagents", { Action: "kill", TaskId: "s1" }, "ok")?.kind, "stop");
  const viaCollab = presentTool(facts({ harness: "codex", name: "spawn_agent", server: "collaboration", tool: "spawn_agent", input: { message: "go", agent_type: "explorer" } }))!;
  assert.equal(viaCollab.agentCall?.kind, "spawn");
  const agy = presentTool(facts({ harness: "agy", name: "invoke_subagent", input: { Prompt: "go", Name: "mapper" } }))!;
  assert.equal(agy.agentCall?.kind, "spawn");
});

test("9 agent calls: Codex sub-agent activity", () => {
  const item = tc(mapItem({ type: "subAgentActivity", id: "s1", kind: "interrupted", agentThreadId: "th1", agentPath: "root/mapper", model: null, reasoningEffort: null } as never, "t", "completed"));
  assert.equal(item.agentCall?.kind, "stop");
  assert.equal(item.title, "Stopped mapper");
  assert.equal(item.activeTitle, "Stopping mapper");
});

// ── 10. Pull requests ────────────────────────────────────────────────────────────────────

test("10 PRs: CI, comments, create, inspect, rerun, reply, list", () => {
  const checks = presentTool(facts({ name: "mcp__hird__pr_checks", input: { number: 12 }, output: "Checks of #12:\n- build: success\n- lint: success\n- test: failure (blocking)\nFailed log:\nboom" }))!;
  assert.deepEqual([checks.activeTitle, checks.title, checks.outputFormat], ["Checking CI on #12", "Checked CI on #12 · 1 failed", "markdown"]);
  const green = presentTool(facts({ name: "mcp__hird__pr_checks", input: {}, output: "Checks of #12:\n- a: success\n- b: success" }))!;
  assert.equal(green.title, "Checked CI on #12 · 2 passed");
  assert.doesNotMatch(green.title, /open/);
  const comments = presentTool(facts({ name: "mcp__hird__pr_comments", input: { number: 12 }, output: "Thread a on x.rs:3:\n  bot: hi\nThread b:\n  me: ok" }))!;
  assert.equal(comments.title, "Checked comments on #12 · 2 threads");
  const created = presentTool(facts({ name: "mcp__hird__pr_create", input: { title: "T" }, output: "Created #9 [open, checks pending] Add layouts (feat/x → main) https://g/pull/9" }))!;
  assert.deepEqual([created.activeTitle, created.title], ["Creating PR", "Created PR #9 · Add layouts"]);
  const got = presentTool(facts({ name: "mcp__hird__pr_get", input: { number: 9 }, output: "#9 [open] Add layouts (feat/x → main) https://g/pull/9\nReviewers: none yet" }))!;
  assert.equal(got.title, "Inspected PR #9 · Add layouts");
  assert.equal(presentTool(facts({ name: "mcp__hird__pr_rerun_checks", input: { number: 9 } }))!.title, "Reran CI on #9");
  assert.equal(presentTool(facts({ name: "mcp__hird__pr_reply", input: { number: 9, thread: "t" } }))!.title, "Replied on PR #9");
  assert.deepEqual(titles({ name: "mcp__hird__pr_list", input: {} }), ["Listing PRs", "Listed PRs"]);
});

// ── 11. Browser ──────────────────────────────────────────────────────────────────────────

test("11 browser: every tool reads `… in browser`, with no prefix", () => {
  const expected: Record<string, [string, string, Record<string, unknown>?]> = {
    open: ["Opening localhost:5173 in browser", "Opened localhost:5173 in browser", { url: "http://localhost:5173/" }],
    navigate: ["Navigating to a.dev/x in browser", "Navigated to a.dev/x in browser", { url: "https://a.dev/x" }],
    click: ["Clicking in browser", "Clicked in browser"],
    scroll: ["Scrolling in browser", "Scrolled in browser"],
    type: [`Typing "hello" in browser`, `Typed "hello" in browser`, { text: "hello" }],
    press: ["Pressing Enter in browser", "Pressed Enter in browser", { key: "Enter" }],
    move: ["Moving cursor in browser", "Moved cursor in browser"],
    drag: ["Dragging in browser", "Dragged in browser"],
    close: ["Closing tab in browser", "Closed tab in browser"],
    list: ["Listing tabs in browser", "Listed tabs in browser"],
    snapshot: ["Capturing snapshot in browser", "Captured snapshot in browser"],
    console: ["Reading console in browser", "Read console in browser"],
    network: ["Reading network in browser", "Read network in browser"],
    eval: ["Evaluating script in browser", "Evaluated script in browser"],
    screenshot: ["Capturing screenshot in browser", "Captured screenshot in browser"],
  };
  for (const [kind, [active, done, input]] of Object.entries(expected)) {
    assert.deepEqual(titles({ name: `mcp__hird__browser_${kind}`, input: input ?? {} }), [active, done], kind);
  }
  assert.equal(presentTool(facts({ name: "mcp__hird__browser_click", output: "Done." }))!.outputRedundant, true);
  assert.equal(presentTool(facts({ name: "mcp__hird__browser_snapshot", output: "Done." }))!.outputRedundant, true, "only the text decides");
  assert.equal(presentTool(facts({ name: "mcp__hird__browser_snapshot", output: "- button" }))!.outputRedundant, undefined);
});

test("11 browser: pictures an observe action returns are incidental, a screenshot's is not", () => {
  const image = { uploadId: "u1", name: "Tool image 1" };
  const click = presentTool(facts({ name: "mcp__hird__browser_click", input: { observe: true, x: 1, y: 2 }, hasImages: true }))!;
  assert.equal(click.incidentalImages, true);
  const shot = presentTool(facts({ name: "mcp__hird__browser_screenshot", input: {}, hasImages: true }))!;
  assert.equal(shot.incidentalImages, undefined);
  // Through the Claude adapter the image is marked.
  const call = toolCallItem("b1", "t", "mcp__hird__browser_scroll", { tab: "t", x: 1, y: 1, dy: 5, observe: true }, CWD);
  const withImage = { ...call, images: [image] } as Item;
  const done = tc(withResult(withImage, { content: "Done." }, undefined, undefined, { cwd: CWD }));
  assert.deepEqual(done.images, [{ ...image, incidental: true }]);
});

// ── 12. Images ───────────────────────────────────────────────────────────────────────────

test("12 images: Codex imageView and imageGeneration, theme preview, artifacts", () => {
  const view = tc(mapItem({ type: "imageView", id: "i1", path: "/work/hird/docs/a.png" } as never, "t", "completed"));
  assert.deepEqual([view.title, view.activeTitle, view.name], ["Viewed a.png", "Viewing a.png", "imageView"]);
  const gen = tc(mapItem({ type: "imageGeneration", id: "g1", status: "completed", revisedPrompt: "x", savedPath: null, result: null } as never, "t", "completed"));
  assert.deepEqual([gen.title, gen.activeTitle, gen.name], ["Generated image", "Generating image", "imageGeneration"]);
  assert.deepEqual(titles({ name: "mcp__hird__preview_theme", input: { name: "Dusk" } }), [`Previewing theme "Dusk"`, `Previewed theme "Dusk"`]);
  const art = presentTool(facts({ name: "mcp__hird__present_artifact", input: { path: "out/report.html", title: "Report" }, output: "Presented Report." }))!;
  assert.deepEqual([art.title, art.outputRedundant], ["Presented Report", true]);
});

// ── 13. Questions ────────────────────────────────────────────────────────────────────────

test("13 questions: no raw fallback for the ask tools", () => {
  const q = presentTool(facts({ harness: "codex", name: "ask_user_questions", server: "hird_questions", tool: "ask_user_questions", input: { questions: [{}, {}] } }))!;
  assert.equal(q.title, "Asked you 2 questions");
  const legacy = presentTool(facts({ name: "mcp__yaac_questions__ask_user_questions", input: { questions: [{}] } }))!;
  assert.equal(legacy.title, "Asked you a question");
  assert.equal(presentTool(facts({ harness: "agy", name: "ask_question", input: {} }))!.title, "Asked you a question");
});

test("13 questions: a message the Codex agent sends the user is an agent message", () => {
  const item = mapItem({ type: "dynamicToolCall", id: "d1", tool: "send_message_to_user_async", namespace: null, arguments: { message: "Done with step 1" }, status: "completed", contentItems: null, success: true, durationMs: 1 } as never, "t", "completed");
  assert.equal(item.kind, "agentMessage");
  assert.equal((item as { text: string }).text, "Done with step 1");
});

// ── 14. Housekeeping ─────────────────────────────────────────────────────────────────────

test("14 settle_thread: named, redundant on success only", () => {
  const ok = presentTool(facts({ name: "mcp__hird__settle_thread", output: "Your thread is settled." }))!;
  assert.deepEqual([ok.name, ok.activeTitle, ok.title, ok.outputRedundant], ["hird.settle_thread", "Settling thread", "Settled thread", true]);
  assert.equal(presentTool(facts({ name: "mcp__hird__settle_thread", failed: true, output: "The HIRD hub is not connected" }))!.outputRedundant, undefined);
});

test("14 wake_me_in: the schedule id comes from the result, the delay from the input", () => {
  const out = "HIRD scheduled one wake. The first is due at 2026-12-15T10:00:00Z. End your turn so HIRD can deliver the wake.\nWake schedule ID: w_abc123";
  const p = presentTool(facts({ name: "mcp__hird__wake_me_in", input: { duration: 1800 }, output: out }))!;
  assert.deepEqual([p.name, p.activeTitle, p.title, p.wakeScheduleId], ["hird.wake_me_in", "Scheduling wakeup", "Scheduled wakeup in 30m", "w_abc123"]);
  assert.equal(presentTool(facts({ name: "mcp__hird__wake_me_in", input: { duration: 1800 }, running: true }))!.wakeScheduleId, undefined);
  const item = tc(mapItem({ type: "mcpToolCall", id: "w1", server: "hird", tool: "wake_me_in", status: "completed", arguments: { duration: 3600 }, result: { content: [{ type: "text", text: out }] }, error: null } as never, "t", "completed"));
  assert.equal(item.wakeScheduleId, "w_abc123");
  assert.equal(item.title, "Scheduled wakeup in 1h");
});

test("14 propose_schedule, call_user, scheduling, plan mode, worktrees, skills", () => {
  const sched = presentTool(facts({ name: "mcp__hird__propose_schedule", input: { title: "Morning triage" }, output: "Proposed." }))!;
  assert.deepEqual([sched.name, sched.activeTitle, sched.title, sched.outputFormat], ["hird.propose_schedule", "Proposing schedule", `Proposed schedule "Morning triage"`, "markdown"]);
  const call = presentTool(facts({ name: "mcp__hird__call_user", input: { reason: "Need a decision on the API" }, output: JSON.stringify({ status: "noAnswer" }) }))!;
  assert.deepEqual([call.activeTitle, call.title], [`Calling you · "Need a decision on the API"`, `Called you · "Need a decision on the API" · no answer`]);
  assert.equal(presentTool(facts({ name: "ScheduleWakeup", input: { delaySeconds: 1200 } }))!.title, "Scheduled wakeup in 20m");
  assert.equal(presentTool(facts({ name: "CronCreate", input: { cron: "0 9 * * 1-5" } }))!.title, "Scheduled cron 0 9 * * 1-5");
  assert.equal(presentTool(facts({ name: "EnterPlanMode" }))!.title, "Entered plan mode");
  assert.equal(presentTool(facts({ name: "ExitPlanMode" }))!.title, "Submitted plan");
  assert.equal(presentTool(facts({ name: "EnterWorktree", input: { name: "feat-x" } }))!.title, "Switched to worktree feat-x");
  assert.equal(presentTool(facts({ name: "ExitWorktree" }))!.title, "Left worktree");
  assert.equal(presentTool(facts({ name: "mcp__hird__read_skill", input: { id: "hird.babysit-pr" } }))!.title, "Read skill · hird.babysit-pr");
  assert.equal(presentTool(facts({ name: "mcp__hird__create_skill", input: { id: "hird.x" } }))!.title, "Proposed skill · hird.x");
  assert.equal(presentTool(facts({ name: "mcp__hird__update_skill", input: { id: "hird.x" } }))!.title, "Updated skill · hird.x");
  assert.equal(presentTool(facts({ name: "mcp__hird__remove_skill", input: { id: "hird.x" } }))!.title, "Removed skill · hird.x");
});

test("14 skills: the confirmed-load wording stays, and load_skill's ack is redundant", () => {
  const call = toolCallItem("s1", "t", "mcp__hird__load_skill", { id: "hird.babysit-pr" }, CWD);
  const done = tc(withResult(call, { content: "Staged at /x/SKILL.md" }, undefined, undefined, { cwd: CWD }));
  assert.equal(done.title, "Skill loaded");
  assert.deepEqual(done.skill, { name: "hird.babysit-pr" });
  assert.equal(done.outputRedundant, true);
  const claude = tc(withResult(toolCallItem("s2", "t", "Skill", { skill: "plan" }, CWD), { content: "Launching skill: plan" }, undefined, undefined, { cwd: CWD }));
  assert.equal(claude.title, "Skill loaded");
});

// ── 15. Quiet ────────────────────────────────────────────────────────────────────────────

test("15 quiet plumbing keeps readable titles for when it fails", () => {
  const quiet = (facts_: Partial<ToolFacts> & { name: string }) => presentTool(facts(facts_))!;
  const search = quiet({ name: "ToolSearch", input: { query: "select:Read" } });
  assert.deepEqual([search.quiet, search.activeTitle, search.title], [true, "Loading tools", "Loaded tools"]);
  for (const name of ["StructuredOutput", "mcp__clock__curr_time", "list_mcp_resources", "list_mcp_resource_templates", "mode_changed", "mcp__hird__whoami", "define_subagent"]) {
    const p = quiet({ name });
    assert.equal(p.quiet, true, name);
    assert.ok(p.title && p.activeTitle, name);
  }
  const who = quiet({ name: "mcp__hird__whoami" });
  assert.deepEqual([who.name, who.activeTitle, who.title], ["hird.whoami", "Checking identity", "Checked identity"]);
  // Only an empty poll is quiet; a command is not.
  assert.equal(quiet({ name: "Bash", input: { command: "ls" } }).quiet, undefined);
});

// ── 16. Fallback ─────────────────────────────────────────────────────────────────────────

test("16 HIRD's own tools carry no server prefix", () => {
  assert.deepEqual(titles({ name: "mcp__hird__list_models", input: {} }), ["Listing models", "Listed models"]);
  assert.equal(presentTool(facts({ name: "mcp__hird__list_models", input: { target: "devbox" } }))!.title, "Listed models on devbox");
  assert.equal(presentTool(facts({ name: "mcp__hird__list_targets" }))!.title, "Listed targets");
  assert.equal(presentTool(facts({ name: "mcp__hird__list_skills" }))!.title, "Listed skills");
  assert.equal(presentTool(facts({ name: "mcp__hird__list_themes" }))!.title, "Listed themes");
  const applied = presentTool(facts({ name: "mcp__hird__select_theme", input: { name: "Dusk" }, output: "Applied." }))!;
  assert.deepEqual([applied.title, applied.outputRedundant], [`Applied theme "Dusk"`, true]);
  const imported = presentTool(facts({ name: "mcp__hird__import_theme", input: { json: JSON.stringify({ name: "Dawn" }) }, output: "Imported." }))!;
  assert.deepEqual([imported.title, imported.outputRedundant], [`Imported theme "Dawn"`, true]);
  assert.equal(presentTool(facts({ name: "mcp__hird__connection_diagnostics" }))!.title, "Checked connection");
  assert.equal(presentTool(facts({ name: "mcp__hird__read_project_icon", input: { project: { name: "hird" } } }))!.title, "Read project icon · hird");
  // The legacy server, and Agy's and Codex's way of naming the server.
  assert.equal(presentTool(facts({ name: "mcp__yaac__list_models" }))!.title, "Listed models");
  assert.equal(presentTool(facts({ harness: "codex", name: "list_models", server: "hird", tool: "list_models" }))!.title, "Listed models");
});

test("16 third-party MCP: one separator, no codex_apps noise, a primary argument", () => {
  const gh = presentTool(facts({ harness: "codex", name: "github_fetch_issue_comments", server: "codex_apps", tool: "github_fetch_issue_comments", input: { issue_number: 42 } }))!;
  assert.equal(gh.title, "GitHub · Fetch issue comments #42");
  assert.equal(presentTool(facts({ name: "mcp__ologs__query_logs", input: { query: "error rate" } }))!.title, `Ologs · Query logs "error rate"`);
  assert.equal(presentTool(facts({ harness: "codex", name: "sites.read_page", server: "codex_apps", tool: "sites.read_page", input: { url: "https://a.dev/p" } }))!.title, "Sites · Read page a.dev/p");
  assert.equal(presentTool(facts({ name: "mcp__srv__do_it" }))!.title, "Srv · Do it");
  assert.equal(presentTool(facts({ harness: "agy", name: "call_mcp_tool", server: "docs", tool: "get_page", input: { path: "/work/hird/a.md" } }))!.title, "Docs · Get page a.md");
});

test("an unknown native tool is left to the adapter", () => {
  assert.equal(presentTool(facts({ name: "Workflow" })), null);
});

// ── Adapters ─────────────────────────────────────────────────────────────────────────────

test("Claude: a live call then its result, with structured counts", () => {
  const call = toolCallItem("g1", "t", "Grep", { pattern: "TODO" }, CWD);
  assert.equal(tc(call).activeTitle, "Searching \"TODO\"");
  const done = tc(withResult(call, { content: "a.rs:1:TODO" }, { mode: "content", numLines: 1 }, undefined, { cwd: CWD }));
  assert.equal(done.title, `Searched "TODO"`);
  assert.equal(done.holdsLabel, "1 match");
  assert.equal(done.name, "Grep");
});

test("Claude: an unknown background output file is cut, a known one names its task", () => {
  const call = toolCallItem("r1", "t", "Read", { file_path: "/tmp/claude-1000/s/tasks/x1.output" }, CWD, { outputPaths: new Map([["/tmp/claude-1000/s/tasks/x1.output", "npm run dev"]]) });
  assert.equal(tc(call).activeTitle, "Reading output of npm run dev");
});

test("Codex: a command's wrapper is gone, and a mesh tool is an agent call with a clean title", () => {
  const cmd = tc(mapItem({ type: "commandExecution", id: "c", status: "inProgress", command: `/bin/bash -lc 'cargo build'`, cwd: CWD, source: "agent", commandActions: [{ type: "unknown", command: "cargo build" }], aggregatedOutput: null, exitCode: null, durationMs: null } as never, "t", "inProgress"));
  assert.equal(cmd.activeTitle, "Running cargo build");
  assert.equal(cmd.title, "Ran cargo build");
  const mesh = tc(mapItem({ type: "mcpToolCall", id: "m", server: "yaac", tool: "send_message", status: "completed", arguments: { to: "a/t9", text: "x" }, result: { content: [{ type: "text", text: "Delivered to t9.\nMessage id: m1" }] }, error: null } as never, "t", "completed"));
  assert.equal(mesh.agentCall?.kind, "message");
  assert.equal(mesh.activeTitle, "Messaging t9");
});

test("Agy: the command wrapper and the exit header come off the output, and an empty success is redundant", () => {
  assert.deepEqual(stripAgyWrapper("Created At: 2026-12-14T10:00:00Z\nCompleted At: 2026-12-14T10:00:01Z\nCommand exited with code 0.\nhello\n"), { body: "hello\n", exitCode: 0, wrapped: true });
  assert.deepEqual(stripAgyWrapper("Command exited with code 2.\n\nboom"), { body: "boom", exitCode: 2, wrapped: true });
  assert.deepEqual(stripAgyWrapper("plain output"), { body: "plain output", exitCode: null, wrapped: false });
  const done = tc(mapToolCallItem({
    toolCallId: "a1", name: "run_command", kind: "execute", status: "completed", title: "ls",
    args: { CommandLine: "ls", Cwd: CWD }, rawOutput: { output: "Command exited with code 0.", exit_code: 0 },
    content: [{ type: "content", content: { type: "text", text: "Command exited with code 0." } }],
  } as never, "t", CWD));
  assert.equal(done.title, "Ran ls");
  assert.equal(done.output, undefined);
  assert.equal(done.exitCode, 0);
  assert.equal(done.outputRedundant, true);
  const printed = tc(mapToolCallItem({
    toolCallId: "a2", name: "run_command", kind: "execute", status: "completed", args: { CommandLine: "echo hi" },
    content: [{ type: "content", content: { type: "text", text: "Created At: x\nCompleted At: y\nCommand exited with code 0.\nhi" } }],
  } as never, "t", CWD));
  assert.equal(printed.output, "hi");
  assert.equal(printed.outputRedundant, undefined);
});

test("Agy: file edits, mesh calls and third-party MCP", () => {
  const edit = tc(mapToolCallItem({ toolCallId: "e", name: "edit_file", kind: "edit", status: "completed", title: "File /work/hird/hello.ts", args: { Path: "/work/hird/hello.ts" },
    content: [{ type: "diff", path: "/work/hird/hello.ts", oldText: "a\n", newText: "b\n" }] } as never, "t", CWD));
  assert.equal(edit.title, "Edited hello.ts");
  const mesh = tc(mapToolCallItem({ toolCallId: "m", name: "call_mcp_tool", kind: "other", status: "completed", args: { ServerName: "hird", ToolName: "settle_thread", Arguments: {} },
    content: [{ type: "content", content: { type: "text", text: "Your thread is settled." } }] } as never, "t", CWD));
  assert.deepEqual([mesh.title, mesh.outputRedundant, mesh.name], ["Settled thread", true, "hird.settle_thread"]);
  const third = tc(mapToolCallItem({ toolCallId: "x", name: "call_mcp_tool", kind: "other", status: "inProgress", args: { ServerName: "github", ToolName: "get_issue", Arguments: { number: 7 } } } as never, "t", CWD));
  assert.equal(third.title, "GitHub · Get issue #7");
});

test("post_update: titled by its what, redundant on success only", () => {
  const ok = presentTool(facts({ name: "mcp__hird__post_update", input: { what: "Fixed the login crash" }, output: "Posted to the user's Updates." }))!;
  assert.deepEqual([ok.name, ok.activeTitle, ok.title, ok.outputRedundant], ["hird.post_update", "Posting update", "Posted update · \"Fixed the login crash\"", true]);
  assert.equal(presentTool(facts({ name: "mcp__hird__post_update", input: {}, failed: true, output: "`what` is required." }))!.outputRedundant, undefined);
});
