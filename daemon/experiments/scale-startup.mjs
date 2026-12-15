// On-demand probe: daemon start with THREADS seeded threads in PROJECTS projects (providers off),
// then one full paged thread/sync. Temporary home.
//   node experiments/scale-startup.mjs <compiled test tree> [threads=5000] [projects=40]
import fs from "node:fs"; import os from "node:os"; import path from "node:path"; import { pathToFileURL } from "node:url";
const [compiled, tS = "5000", pS = "40"] = process.argv.slice(2);
const { startDaemon, TestClient } = await import(pathToFileURL(path.join(compiled, "test/helpers.js")).href);
const { threadDirName } = await import(pathToFileURL(path.join(compiled, "src/session/thread.js")).href);
const T = Number(tS), P = Number(pS);
const home = fs.mkdtempSync(path.join(process.env.EXP_TMP ?? os.tmpdir(), "st-"));
const at = new Date(0).toISOString();
const work = path.join(home, "work"); fs.mkdirSync(work);
const projects = [];
for (let p = 0; p < P; p++) { const folder = path.join(work, "proj" + p); fs.mkdirSync(folder); projects.push({ id: "pj_" + p, name: "Project " + ((p * 7919) % P), folder, createdAt: at }); }
fs.writeFileSync(path.join(home, "projects.json"), JSON.stringify({ projects }) + "\n");
fs.writeFileSync(path.join(home, "state.json"), JSON.stringify({ stateFormat: 1, clean: true, legacyCheckpoint: true }) + "\n");
const event = JSON.stringify({ seq: 1, event: { type: "itemCompleted", item: { id: "msg", turnId: "one", status: "completed", kind: "agentMessage", text: "hello" } } }) + "\n";
const meta = JSON.stringify({ epoch: 1, headSeq: 1, trimmedThrough: 0, complete: true, acks: {} }) + "\n";
for (let i = 0; i < T; i++) {
  const id = "t" + i;
  const dir = path.join(home, "threads", threadDirName(id));
  fs.mkdirSync(path.join(dir, "journal"), { recursive: true });
  fs.writeFileSync(path.join(dir, "thread.json"), JSON.stringify({ id, instance: "pi_fake", storeKey: null, kind: "fake", native: "n" + i, cwd: path.join(projects[i % P].folder, "sub"), title: "Thread " + i, createdAt: at, updatedAt: at, originKind: "hird" }) + "\n");
  fs.writeFileSync(path.join(dir, "journal", "events.jsonl"), event);
  fs.writeFileSync(path.join(dir, "journal", "meta.json"), meta);
}
const c0 = process.cpuUsage(); const t0 = performance.now();
const daemon = await startDaemon(home, { env: { HIRD_FAKE_PROVIDER: "0", HIRD_CODEX_PROVIDER: "0", HIRD_CLAUDE_PROVIDER: "0" } });
const startMs = performance.now() - t0; const startCpu = process.cpuUsage(c0);
const c = await TestClient.connect(daemon.socketPath);
await c.initialize("c_bench", "bench-host");
const c1 = process.cpuUsage(); const t1 = performance.now();
let token, pages = 0, rows = 0;
for (;;) { const r = await c.request("thread/sync", { token }); pages++; rows += r.changed.length; token = r.token; if (!r.more) break; }
const syncMs = performance.now() - t1; const syncCpu = process.cpuUsage(c1);
const cpu = (u) => +((u.user + u.system) / 1000).toFixed(1);
console.log(JSON.stringify({ threads: T, projects: P, startMs: +startMs.toFixed(1), startCpuMs: cpu(startCpu), syncPages: pages, syncRows: rows, syncMs: +syncMs.toFixed(1), syncCpuMs: cpu(syncCpu) }));
await c.close(); await daemon.stop("bench"); fs.rmSync(home, { recursive: true, force: true });
