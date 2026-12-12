// Indexing beside a simulated hirdd main loop. Modes: none | main | worker | worker-nice.
// Load: K busy child processes at normal priority stand in for running turns.
import { Worker, isMainThread, workerData, parentPort } from "node:worker_threads";
import os from "node:os"; import fs from "node:fs"; import { monitorEventLoopDelay } from "node:perf_hooks"; import { spawn } from "node:child_process";
const DIR = process.env.FTS_DIR ?? "/var/tmp/hird-fts"; // scratch: corpora, indexes (on disk, not tmpfs)
const DEPS = process.env.FTS_DEPS ?? DIR + "/deps"; // npm install @anthropic-ai/claude-agent-sdk minisearch
const BUILD = new URL("./fts-build-fn.mjs", import.meta.url).href;
if (!isMainThread) {
  if (workerData.nice) os.setPriority(19);   // Linux: nice is per thread; 0 = the calling thread
  const tid = fs.readFileSync("/proc/thread-self/stat", "utf8").split(") ")[1].split(" ")[16];
  const { build } = await import(BUILD); const t0 = performance.now(); const r = await build(workerData.corpus, workerData.db);
  parentPort.postMessage({ ...r, ms: Math.round(performance.now() - t0), niceSeen: +tid });
} else {
  const [, , mode, corpus, load = "0"] = process.argv; const K = +load;
  const kids = []; for (let i = 0; i < K; i++) kids.push(spawn(process.execPath, ["-e", "let c=0;const t=Date.now()+90e3;while(Date.now()<t)c++"], { stdio: "ignore" }));
  const kidCpu = () => kids.reduce((a, k) => { try { const s = fs.readFileSync(`/proc/${k.pid}/stat`, "utf8").split(") ")[1].split(" "); return a + (+s[11] + +s[12]) * 10; } catch { return a; } }, 0);
  await new Promise((r) => setTimeout(r, 500));
  // Simulated hirdd: every 5 ms parse and stringify a 4 KiB event (a running turn's stream).
  const ev = JSON.stringify({ seq: 1, event: { type: "itemDelta", delta: "x".repeat(4000) } }); const tick = setInterval(() => JSON.stringify(JSON.parse(ev)), 5);
  const h = monitorEventLoopDelay({ resolution: 1 }); h.enable(); const k0 = kidCpu(); const t0 = performance.now(); const c0 = process.cpuUsage();
  let r = {};
  if (mode === "main") { const { build } = await import(BUILD); r = await build(corpus, DIR + "/prio.db"); }
  else if (mode === "child-nice") r = await new Promise((res) => { // separate process at nice 19: shares no locks with the main thread
    const c = spawn(process.execPath, ["--input-type=module", "-e", `const { build } = await import(${JSON.stringify(BUILD)}); const t0 = performance.now(); const r = await build(${JSON.stringify(corpus)}, ${JSON.stringify(DIR + "/prio.db")}); console.log(JSON.stringify({ ...r, ms: Math.round(performance.now() - t0) }));`], { stdio: ["ignore", "pipe", "ignore"] });
    os.setPriority(c.pid, 19); let out = ""; c.stdout.on("data", (d) => out += d); c.on("exit", () => res({ ...JSON.parse(out || "{}"), niceSeen: 19 })); });
  else if (mode.startsWith("worker")) r = await new Promise((res) => new Worker(new URL(import.meta.url), { workerData: { corpus, db: DIR + "/prio.db", nice: mode === "worker-nice" } }).on("message", res));
  else await new Promise((res) => setTimeout(res, 15000));
  const wall = performance.now() - t0; h.disable(); clearInterval(tick); const c = process.cpuUsage(c0); const kc = kidCpu() - k0;
  for (const k of kids) k.kill();
  console.log(JSON.stringify({ mode, load: K, wallMs: Math.round(wall), hirddCpuPct: Math.round((c.user + c.system) / 1e3 / wall * 100), loopDelayMs: { p50: +(h.percentile(50) / 1e6).toFixed(1), p99: +(h.percentile(99) / 1e6).toFixed(1), max: +(h.max / 1e6).toFixed(1) }, loadCoresUsed: +(kc / wall).toFixed(2), rssMB: Math.round(process.memoryUsage().rss / 1e6), index: r }));
  for (const s of ["", "-wal", "-shm"]) fs.rmSync(DIR + "/prio.db" + s, { force: true });
}
