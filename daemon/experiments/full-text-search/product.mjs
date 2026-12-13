// On demand after npm test. Linux, Python 3, disk-backed scratch. No local stores.
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { monitorEventLoopDelay } from "node:perf_hooks";
import { isMainThread, parentPort, workerData } from "node:worker_threads";
import { Writer, Reader } from "../../dist/test-build/src/search/processes.js";
import { sqlite, indexPath } from "../../dist/test-build/src/search/store.js";
import { search } from "../../dist/test-build/src/search/query.js";

const script = name => fileURLToPath(new URL(name, import.meta.url));
const bundle = script("../../dist/hirdd.mjs");
const round = n => +n.toFixed(2);
const stats = times => {
  times.sort((a, b) => a - b);
  return { p50: round(times[times.length >> 1]), p95: round(times[Math.floor(times.length * 0.95)]) };
};

if (!isMainThread) {
  // Keep the normal-priority thread alive, but open a fresh read connection per cold query.
  const { DatabaseSync } = await sqlite();
  parentPort.on("message", ({ id, params }) => {
    const db = new DatabaseSync(indexPath(workerData.searchHome), { readOnly: true });
    const value = search(db, params);
    db.close();
    parentPort.postMessage({ id, value });
  });
} else {
  const home = fs.mkdtempSync(resolve("dist/search-bench-"));
  process.env.HOME = process.env.HIRD_HOME = process.env.FTS_DIR = home;
  try { await bench(home); }
  finally { fs.rmSync(home, { recursive: true, force: true }); }
}

async function bench(home) {
  // Synthetic quantiles from the spike: median 190 B, p95 2.8 KB, ~30 messages/thread.
  const sizes = [4, 4, 4, 4, 4, 4, 4, 4, 14, 14, 14, 14, 14, 14, 14, 52, 52, 52, 52, 250];
  let seed = 42;
  const rnd = () => ((seed = Math.imul(1664525, seed) + 1013904223 >>> 0) / 2 ** 32);
  const shape = Array.from({ length: 400 }, (_, i) => Array.from({ length: sizes[i % sizes.length] }, () => {
    const p = rnd();
    return Math.floor(p < .5 ? 30 + 320 * p : p < .85 ? 190 + 1457 * (p - .5)
      : p < .95 ? 700 + 21000 * (p - .85) : 2800 + 108000 * (p - .95));
  }));
  fs.writeFileSync(join(home, "shape.json"), JSON.stringify(shape));
  const corpus = join(home, "input");
  execFileSync(process.execPath, [script("gen.mjs"), "5000", corpus], { stdio: "inherit" });
  const batches = [];
  for (const line of fs.readFileSync(corpus, "utf8").trimEnd().split("\n")) {
    const { thread, item, kind, at, text } = JSON.parse(line);
    if (kind === "title") batches.push({ thread, rows: [], stage: 3 });
    batches.at(-1).rows.push({ key: kind === "title" ? "" : item, kind: kind === "mesh" ? "agentToAgent" : kind, at, text });
  }
  const hz = Number(execFileSync("getconf", ["CLK_TCK"]));
  const writer = new Writer(bundle);
  const cpu = () => {
    const stat = fs.readFileSync(`/proc/${writer.child.pid}/stat`, "utf8").split(") ")[1].split(" ");
    return (+stat[11] + +stat[12]) / hz;
  };
  try {
    await writer.send({ op: "open", home, threads: [] });
    const delay = monitorEventLoopDelay({ resolution: 1 });
    const start = performance.now(), child = cpu(), main = process.cpuUsage();
    delay.enable();
    for (let i = 0; i < batches.length; i += 8) await writer.send({ op: "write", batches: batches.slice(i, i + 8) });
    delay.disable();
    const used = process.cpuUsage(main);
    console.log({ wallSec: round((performance.now() - start) / 1000), childCpuSec: round(cpu() - child),
      parentCpuSec: round((used.user + used.system) / 1e6), loopP99ms: round(delay.percentile(99) / 1e6) });
  } finally { await writer.stop(); }
  console.log({ fileMB: round(fs.statSync(indexPath(home)).size / 1e6) });
  const vocab = JSON.parse(fs.readFileSync(corpus + ".vocab.json", "utf8"));
  const band = (a, b) => vocab[a + Math.floor(rnd() * (b - a))].split(/[^\p{L}\p{N}]/u)[0];
  const mid = () => band(200, 5000);
  const kinds = { rare: () => band(5000, 50000), mid, common: () => band(5, 200), and2: () => mid() + " " + mid(),
    prefix: () => { let w; do w = mid(); while (w.length < 5); return w.slice(0, 4); } };
  for (const cold of [false, true]) {
    const reader = new Reader(cold ? fileURLToPath(import.meta.url) : bundle, home);
    try {
      for (let i = 0; i < 20; i++) await reader.query({ query: mid() });
      for (const [kind, gen] of Object.entries(kinds)) {
        const times = [];
        for (let i = 0; i < (cold ? 30 : 200); i++) {
          const query = gen();
          if (cold) execFileSync("python3", ["-I", script("evict.py"), indexPath(home)]);
          const start = performance.now();
          await reader.query({ query, prefix: kind === "prefix" });
          times.push(performance.now() - start);
        }
        console.log(cold ? "cold" : "warm", kind, stats(times));
      }
    } finally { await reader.stop(); }
  }
  const incremental = new Writer(bundle);
  try {
    await incremental.send({ op: "open", home, threads: batches.map(b => b.thread) });
    const times = [];
    for (let i = 0; i < 2000; i++) {
      const { thread, rows } = batches[i];
      const row = { ...rows[1], key: "new", at: Date.now() };
      const start = performance.now();
      await incremental.send({ op: "write", batches: [{ thread, rows: [row] }] });
      times.push(performance.now() - start);
    }
    console.log("one item including IPC", stats(times));
  } finally { await incremental.stop(); }
}
