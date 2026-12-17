import { test } from "node:test";
import assert from "node:assert/strict";
import { attributeLoad, parseStat, redactCommand, type ProcEntry, type ProcReader, type ProcSnapshot } from "../src/session/process-load.js";

function snap(at: number, procs: Record<number, Partial<ProcEntry> & { ppid: number; comm: string }>): ProcSnapshot {
  return { at, procs: new Map(Object.entries(procs).map(([pid, e]) => [Number(pid), { start: "1", ticks: 0, rssBytes: 0, ...e }])) };
}

const reader = (cwds: Record<number, string>, lines: Record<number, string> = {},
  envs: Record<number, Record<string, string>> = {}): ProcReader => ({
  cwd: async pid => cwds[pid] ?? null,
  cmdline: async pid => lines[pid] ?? null,
  environ: async (pid, keys) => new Map(Object.entries(envs[pid] ?? {}).filter(([k]) => keys.includes(k))),
});

test("parseStat reads ppid, cpu ticks, start time and rss, with spaces in the command", () => {
  const line = "4242 (cc1 plus) R 4241 1 1 0 -1 4194304 100 0 0 0 250 50 0 0 20 0 1 0 98765 1000 2048 18446744073709551615";
  assert.deepEqual(parseStat(line), { pid: 4242, ppid: 4241, start: "98765", comm: "cc1 plus", ticks: 300, rssBytes: 2048 * 4096 });
});

test("a build under an idle thread's harness process is that thread's, named by its job", async () => {
  // claude(100) → bash(101) → cmake(102) → ninja(103) → cc1plus(104..105); 200 is outside HIRD.
  const tree = { 100: { ppid: 1, comm: "claude" }, 101: { ppid: 100, comm: "bash" }, 102: { ppid: 101, comm: "cmake" },
    103: { ppid: 102, comm: "ninja" } };
  const prev = snap(0, { ...tree, 104: { ppid: 103, comm: "cc1plus" }, 105: { ppid: 103, comm: "cc1plus" }, 200: { ppid: 1, comm: "game" } });
  const cur = snap(1000, { ...tree, 104: { ppid: 103, comm: "cc1plus", ticks: 100 }, 105: { ppid: 103, comm: "cc1plus", ticks: 90 },
    200: { ppid: 1, comm: "game", ticks: 40 } });
  const report = await attributeLoad(prev, cur, { roots: new Map([[100, "T-idle"]]), folders: [] },
    reader({}, { 102: "cmake --build deps/build -- -k 0" }));
  assert.equal(report.totalCpu, 230);
  assert.equal(report.unattributedCpu, 40);
  assert.equal(report.threads.length, 1);
  assert.equal(report.threads[0]!.threadId, "T-idle");
  assert.equal(report.threads[0]!.cpu, 190);
  assert.equal(report.threads[0]!.how, "process");
  assert.deepEqual(report.threads[0]!.jobs, ["cmake --build deps/build -- -k 0 (cc1plus ×2)"]);
});

test("a reused pid is not charged with the old process's time", async () => {
  const prev = snap(0, { 100: { ppid: 1, comm: "claude" }, 300: { ppid: 100, comm: "old", ticks: 5000, start: "7" } });
  const cur = snap(1000, { 100: { ppid: 1, comm: "claude" }, 300: { ppid: 100, comm: "new", ticks: 5050, start: "9" } });
  const report = await attributeLoad(prev, cur, { roots: new Map([[100, "T"]]), folders: [] }, reader({}));
  assert.equal(report.totalCpu, 0);
  assert.deepEqual(report.threads, []);
});

test("load outside any harness process is matched by the most specific thread folder, never the home folder", async () => {
  const prev = snap(0, { 50: { ppid: 1, comm: "codex" }, 51: { ppid: 50, comm: "cargo" }, 52: { ppid: 51, comm: "rustc" },
    60: { ppid: 1, comm: "make" } });
  const cur = snap(2000, { 50: { ppid: 1, comm: "codex" }, 51: { ppid: 50, comm: "cargo" }, 52: { ppid: 51, comm: "rustc", ticks: 400 },
    60: { ppid: 1, comm: "make", ticks: 100 } });
  const report = await attributeLoad(prev, cur, {
    roots: new Map(),
    folders: [{ threadId: "repo", cwd: "/home/u/repo" }, { threadId: "wt", cwd: "/home/u/repo/.wt/a" }, { threadId: "coord", cwd: "/home/u" }],
    home: "/home/u",
  }, reader({ 52: "/home/u/repo/.wt/a/target", 51: "/home/u/repo/.wt/a", 50: "/", 60: "/home/u/notes" }, { 51: "cargo test" }));
  assert.equal(report.threads.length, 1);
  assert.equal(report.threads[0]!.threadId, "wt");
  assert.equal(report.threads[0]!.how, "folder");
  assert.equal(report.threads[0]!.cpu, 200);
  assert.deepEqual(report.threads[0]!.jobs, ["cargo test (rustc)"]);
  assert.equal(report.unattributedCpu, 50);
});

test("a folder shared by many threads is reported as unclear instead of naming them all", async () => {
  const prev = snap(0, { 70: { ppid: 1, comm: "make" } });
  const cur = snap(1000, { 70: { ppid: 1, comm: "make", ticks: 80 } });
  const folders = ["a", "b", "c", "d"].map(threadId => ({ threadId, cwd: "/home/u/repo" }));
  const report = await attributeLoad(prev, cur, { roots: new Map(), folders, home: "/home/u" }, reader({ 70: "/home/u/repo" }));
  assert.deepEqual(report.threads, []);
  assert.deepEqual(report.crowdedFolders, [{ folder: "/home/u/repo", threads: 4, cpu: 80 }]);
});

test("command lines lose anything that may be a credential before reaching a prompt", () => {
  assert.equal(redactCommand("curl -H Authorization:x https://u:p@host/x --token abc API_KEY=1 make -j16"),
    "curl -H … https://…@host/x --token … API_KEY=… make -j16");
  assert.equal(redactCommand("cmake --build deps/build -- -k 0"), "cmake --build deps/build -- -k 0");
});

const marks = {
  envKeys: ["CLAUDE_CODE_SESSION_ID", "CODEX_THREAD_ID"],
  threadOfEnv: (key: string, value: string) => ({ "CLAUDE_CODE_SESSION_ID/c1": "claude-thread", "CODEX_THREAD_ID/x1": "codex-thread" } as Record<string, string>)[`${key}/${value}`],
};

test("a job reparented away from its shared harness server is still its thread's, by the harness's mark", async () => {
  // nohup'd build: ninja(80) and cc1plus(81) under pid 1, run by a Codex thread in a folder it shares.
  const prev = snap(0, { 80: { ppid: 1, comm: "ninja" }, 81: { ppid: 80, comm: "cc1plus" } });
  const cur = snap(1000, { 80: { ppid: 1, comm: "ninja" }, 81: { ppid: 80, comm: "cc1plus", ticks: 95 } });
  const folders = ["a", "b", "c", "d"].map(threadId => ({ threadId, cwd: "/home/u/repo" }));
  const env = { CODEX_THREAD_ID: "x1" };
  const report = await attributeLoad(prev, cur, { roots: new Map(), folders, home: "/home/u", ...marks },
    reader({ 80: "/home/u/repo", 81: "/home/u/repo" }, { 80: "ninja -j16" }, { 80: env, 81: env }));
  assert.deepEqual(report.threads.map(t => [t.threadId, t.how, t.cpu, t.jobs]), [["codex-thread", "process", 95, ["ninja -j16 (cc1plus)"]]]);
  assert.deepEqual(report.crowdedFolders, []);
});

test("a harness run in another thread's shell owns its own commands; the enclosing thread keeps the rest", async () => {
  // claude(100) → bash(101) → codex exec(102) → cargo(103) → rustc(104); and claude → make(105).
  const tree = { 100: { ppid: 1, comm: "claude" }, 101: { ppid: 100, comm: "bash" }, 102: { ppid: 101, comm: "codex" },
    103: { ppid: 102, comm: "cargo" } };
  const prev = snap(0, { ...tree, 104: { ppid: 103, comm: "rustc" }, 105: { ppid: 101, comm: "make" } });
  const cur = snap(1000, { ...tree, 104: { ppid: 103, comm: "rustc", ticks: 100 }, 105: { ppid: 101, comm: "make", ticks: 30 } });
  const outer = { CLAUDE_CODE_SESSION_ID: "c1" };
  const inner = { ...outer, CODEX_THREAD_ID: "x1" };
  const report = await attributeLoad(prev, cur, { roots: new Map([[100, "claude-thread"]]), folders: [], ...marks },
    reader({}, { 103: "cargo build", 102: "codex exec" }, { 101: outer, 102: outer, 103: inner, 104: inner, 105: outer }));
  assert.deepEqual(report.threads.map(t => [t.threadId, t.cpu, t.jobs]),
    [["codex-thread", 100, ["cargo build (rustc)"]], ["claude-thread", 30, ["make"]]]);
});
