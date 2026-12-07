// On-demand read-only benchmark using the installed Claude SDK and a synthetic
// JSONL store. No user conversations, harness processes, or network calls.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { pathToFileURL } from "node:url";

const mode = process.argv[2];
assert.ok(mode === "legacy" || mode === "current", "pass legacy or current");
const turns = Number(process.argv[3] ?? 1000);
assert.ok(Number.isSafeInteger(turns) && turns > 0);
const compiled = path.resolve(process.argv[4] ?? "daemon/dist/test-build");
const { ClaudeProvider } = await import(pathToFileURL(path.join(compiled, "src/providers/claude/index.js")));
const { loadRealSdk } = await import(pathToFileURL(path.join(compiled, "src/providers/claude/sdk.js")));
const { HistoryReader } = await import(pathToFileURL(path.join(compiled, "src/session/history-reader.js")));

const root = fs.mkdtempSync(path.join(os.tmpdir(), "hird-history-probe-"));
const home = path.join(root, "claude");
const project = path.join(home, "projects", "-fixture");
fs.mkdirSync(project, { recursive: true });
const sessionId = "00000000-0000-4000-8000-000000000001";
const file = path.join(project, sessionId + ".jsonl");
const fd = fs.openSync(file, "w");
let ordinal = 1, parentUuid = null;
const add = (type, message) => {
  const uuid = "00000000-0000-4000-8000-" + (++ordinal).toString(16).padStart(12, "0");
  fs.writeSync(fd, JSON.stringify({ sessionId, cwd: "/fixture", timestamp: "2026-01-01T00:00:00.000Z",
    isSidechain: false, uuid, parentUuid, type, message }) + "\n");
  parentUuid = uuid;
};
for (let i = 0; i < turns; i++) {
  add("user", { role: "user", content: "Describe the fixture " + i });
  add("assistant", { role: "assistant", id: "msg-tool-" + i, content: [
    { type: "tool_use", id: "tool-" + i, name: "Read", input: { file_path: "/fixture/example.txt" } },
  ] });
  add("user", { role: "user", content: [
    { type: "tool_result", tool_use_id: "tool-" + i, content: ("row " + i + "\n").repeat(i % 10 === 0 ? 16000 : 20) },
  ] });
  add("assistant", { role: "assistant", id: "msg-reply-" + i, content: [{ type: "text", text: "Fixture " + i }] });
}
fs.closeSync(fd);
const diskBytes = fs.statSync(file).size;
// By default exercise the same-process store; WORKER=1 exercises a separate
// SDK worker for a different configured home, as supported by hirdd.
process.env.CLAUDE_CONFIG_DIR = process.env.WORKER === "1" ? path.join(root, "other") : home;
const sdk = await loadRealSdk(() => home);
let reads = 0;
const counted = { ...sdk, getSessionMessages: (...args) => { reads++; return sdk.getSessionMessages(...args); } };
const provider = new ClaudeProvider({ sdk: counted, executable: null, env: { CLAUDE_CONFIG_DIR: home }, stateDir: path.join(root, "state") });
try {
  global.gc?.();
  // Linux rusage maxRSS can inherit an earlier process's high-water mark at exec.
  // Reset our own VmHWM immediately before the scan when the kernel supports it.
  let resetHwm = false;
  try { fs.writeFileSync("/proc/self/clear_refs", "5"); resetHwm = true; } catch {}
  const cpu = process.cpuUsage();
  const before = process.memoryUsage();
  const start = performance.now();
  const items = [];
  if (mode === "legacy") {
    let cursor;
    do {
      const page = await provider.readThread(sessionId, { cursor });
      items.push(...page.items);
      cursor = page.cursor;
    } while (cursor);
  } else {
    await new HistoryReader().readInto(provider, sessionId, items);
  }
  const elapsedMs = performance.now() - start;
  const used = process.cpuUsage(cpu);
  const peakRssKiB = resetHwm
    ? Number(fs.readFileSync("/proc/self/status", "utf8").match(/^VmHWM:\s+(\d+)/m)?.[1])
    : process.resourceUsage().maxRSS;
  const after = process.memoryUsage();
  assert.equal(items.length, turns * 3, "all prompts, tool calls and replies must survive");
  const hash = createHash("sha256");
  for (const item of items) hash.update(JSON.stringify(item) + "\n");
  console.log(JSON.stringify({ mode, worker: process.env.WORKER === "1", turns, diskBytes, items: items.length, reads,
    wallMs: Math.round(elapsedMs), cpuMs: Math.round((used.user + used.system) / 1000),
    peakRssKiB, resetHwm, startRssKiB: Math.round(before.rss / 1024), endRssKiB: Math.round(after.rss / 1024),
    endHeapKiB: Math.round(after.heapUsed / 1024), digest: hash.digest("hex") }));
} finally {
  await provider.dispose();
  fs.rmSync(root, { recursive: true, force: true });
}
