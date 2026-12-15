// On-demand probe: canonical JSON of the messages a daemon sends most (thread/event deltas and
// item snapshots, thread summaries), ROUNDS times over a fixed mix. Prints a digest so builds can
// be compared for identical output.
//   node experiments/scale-canonical.mjs <compiled test tree> [rounds=20000]
import { createHash } from "node:crypto"; import path from "node:path"; import { pathToFileURL } from "node:url";
const [compiled, roundsS = "20000"] = process.argv.slice(2);
const { encodeMessage } = await import(pathToFileURL(path.join(compiled, "src/protocol/rpc.js")).href);
const rounds = Number(roundsS);
const at = "2026-12-15T12:00:00.000Z";
const summary = (i) => ({ id: "thr_" + i, instance: "pi_codex", nativeId: "019b" + i, title: "Refactor the parser " + i, preview: "Done: the parser now ".repeat(6),
  cwd: "/home/user/src/project", state: "idle", control: "free", turnActive: false, permissionMode: null, originKind: "hird", createdAt: at, updatedAt: at,
  archived: false, agents: "ask", project: { kind: "user", id: "pj_1", path: "/home/user/src/project", displayName: "Project" },
  repo: { root: "/home/user/src/project", repo: "/home/user/src/project/.git", relative: "" }, git: { branch: "main", ahead: 0, behind: 0, dirty: 3 }, branch: "main" });
const messages = [];
for (let i = 0; i < 10; i++) messages.push({ type: "notification", method: "thread/event", params: { threadId: "thr_1", epoch: 1, seq: i, event: { type: "itemDelta", itemId: "m1", field: "text", delta: "word ".repeat(30) } } });
messages.push({ type: "notification", method: "thread/event", params: { threadId: "thr_1", epoch: 1, seq: 11, event: { type: "itemCompleted", item: {
  kind: "toolCall", id: "call_1", turnId: "t1", status: "completed", tool: "commandExecution", title: "npm test", command: "npm test", cwd: "/home/user/src/project",
  output: "ok 1 - test\n".repeat(200), exitCode: 0, startedAt: at, completedAt: at } } } });
messages.push({ type: "notification", method: "thread/updated", params: { thread: summary(1), token: "idxabc:12" } });
messages.push({ type: "response", id: 7, result: { changed: Array.from({ length: 20 }, (_, i) => summary(i)), removed: [], token: "idxabc:40", more: false, full: true } });
const digest = createHash("sha256");
for (const m of messages) digest.update(encodeMessage(m));
let bytes = 0;
const c0 = process.cpuUsage(); const t0 = performance.now();
for (let r = 0; r < rounds; r++) for (const m of messages) bytes += encodeMessage(m).length;
const ms = performance.now() - t0; const cpu = process.cpuUsage(c0);
console.log(JSON.stringify({ rounds, messages: rounds * messages.length, chars: bytes, ms: +ms.toFixed(1), cpuMs: +((cpu.user + cpu.system) / 1000).toFixed(1), digest: digest.digest("hex").slice(0, 16) }));
