// On-demand probe: memory, start and the first (cold) open of a thread with many threads that
// have realistic journals. No CI, no thresholds.
//
//   node experiments/scale-journals.mjs seed <compiled test tree> <home> [threads=1000] [seed=1]
//     Writes THREADS threads whose journals are compacted turns (agent messages, tool calls
//     with output). Sizes: 2 % near the 8 MiB ceiling (7-7.8 MiB), the rest exponential with a
//     400 KiB mean (capped at 4 MiB): about 540 KiB per thread on average. The home is then
//     started and stopped once so every journal carries a clean seal, as on a real target.
//   node --expose-gc experiments/scale-journals.mjs measure <compiled test tree> <home>
//     Starts the daemon in this process (providers off), waits, collects garbage and reports
//     RSS and heap; then reads three threads that nothing has opened yet (the largest, a median
//     and a small one) with thread/read and thread/subscribe, and reports their latency and the
//     memory after; then stops (a clean stop keeps the seals for the next run).

import fs from "node:fs"; import path from "node:path"; import { pathToFileURL } from "node:url";

const [mode, compiled, home, threadsS = "1000", seedS = "1"] = process.argv.slice(2);
const { startDaemon, TestClient } = await import(pathToFileURL(path.join(compiled, "test/helpers.js")).href);
const { threadDirName } = await import(pathToFileURL(path.join(compiled, "src/session/thread.js")).href);
const off = { HIRD_FAKE_PROVIDER: "0", HIRD_CODEX_PROVIDER: "0", HIRD_CLAUDE_PROVIDER: "0" };
const KiB = 1024, MiB = 1024 * 1024;

function rng(seed) {
  let s = seed >>> 0;
  return () => { s = (s + 0x6d2b79f5) >>> 0; let t = s; t = Math.imul(t ^ (t >>> 15), t | 1); t ^= t + Math.imul(t ^ (t >>> 7), t | 61); return ((t ^ (t >>> 14)) >>> 0) / 4294967296; };
}

/** Compacted journal lines of whole turns until `target` bytes. */
function journalLines(target, r) {
  const lines = []; let bytes = 0; let seq = 0; let turn = 0;
  const at = "2026-12-01T10:00:00.000Z";
  const push = (event) => { const line = JSON.stringify({ seq: ++seq, event }) + "\n"; lines.push(line); bytes += line.length; };
  const words = (n) => { let s = ""; for (let i = 0; i < n; i++) s += ["the", "parser", "now", "reads", "tokens", "and", "returns", "a", "tree", "with", "spans"][Math.floor(r() * 11)] + " "; return s; };
  while (bytes < target) {
    const turnId = "turn-" + ++turn;
    push({ type: "turnStarted", turnId, origin: "user", at });
    const user = { kind: "userMessage", id: `u${turn}`, turnId, status: "completed", parts: [{ type: "text", text: words(20 + Math.floor(r() * 60)) }] };
    push({ type: "itemStarted", item: user }); push({ type: "itemCompleted", item: user });
    const items = 2 + Math.floor(r() * 8);
    for (let i = 0; i < items; i++) {
      const id = `i${turn}-${i}`;
      if (r() < 0.45) {
        const item = { kind: "toolCall", id, turnId, status: "inProgress", tool: "commandExecution", title: "npm test", command: "npm test", cwd: "/home/user/src/project" };
        push({ type: "itemStarted", item });
        push({ type: "itemCompleted", item: { ...item, status: "completed", output: ("ok - " + words(8) + "\n").repeat(1 + Math.floor(r() * 300)), exitCode: 0, startedAt: at, completedAt: at } });
      } else {
        const item = { kind: "agentMessage", id, turnId, status: "inProgress", text: "" };
        push({ type: "itemStarted", item });
        push({ type: "itemUpdated", item: { ...item, text: words(30) }, throughSeq: seq + 1 });
        push({ type: "itemCompleted", item: { ...item, status: "completed", text: words(40 + Math.floor(r() * 400)) } });
      }
    }
    push({ type: "turnCompleted", turnId, status: "completed", error: null, at });
  }
  return { lines, seq, bytes };
}

async function seed() {
  const T = Number(threadsS); const r = rng(Number(seedS));
  fs.mkdirSync(home, { recursive: true });
  const at = new Date(0).toISOString();
  let total = 0;
  for (let i = 0; i < T; i++) {
    const near = r() < 0.02;
    const target = near ? 7 * MiB + Math.floor(r() * 0.8 * MiB) : Math.min(4 * MiB, Math.floor(-Math.log(1 - r()) * 400 * KiB) + 2 * KiB);
    const id = "t" + i;
    const dir = path.join(home, "threads", threadDirName(id));
    fs.mkdirSync(path.join(dir, "journal"), { recursive: true });
    fs.writeFileSync(path.join(dir, "thread.json"), JSON.stringify({ id, instance: "pi_fake", storeKey: null, kind: "fake", native: "n" + i, cwd: "/home/user/src/project", title: "Thread " + i, createdAt: at, updatedAt: at, originKind: "hird" }) + "\n");
    const { lines, seq, bytes } = journalLines(target, r);
    fs.writeFileSync(path.join(dir, "journal", "events.jsonl"), lines.join(""));
    fs.writeFileSync(path.join(dir, "journal", "meta.json"), JSON.stringify({ epoch: 1, headSeq: seq, trimmedThrough: 0, complete: true, acks: {} }) + "\n");
    total += bytes;
  }
  fs.writeFileSync(path.join(home, "state.json"), JSON.stringify({ stateFormat: 1, clean: true, legacyCheckpoint: true }) + "\n");
  const daemon = await startDaemon(home, { env: off });
  await daemon.stop("seal");
  console.log(JSON.stringify({ seeded: T, totalMiB: +(total / MiB).toFixed(1), meanKiB: +(total / T / KiB).toFixed(1) }));
}

function sizes() {
  const rows = [];
  for (const name of fs.readdirSync(path.join(home, "threads"))) {
    const dir = path.join(home, "threads", name);
    const id = JSON.parse(fs.readFileSync(path.join(dir, "thread.json"), "utf8")).id;
    rows.push({ id, bytes: fs.statSync(path.join(dir, "journal", "events.jsonl")).size });
  }
  return rows.sort((a, b) => b.bytes - a.bytes);
}

const mem = () => { global.gc(); global.gc(); const m = process.memoryUsage(); return { rssMiB: +(m.rss / MiB).toFixed(1), heapMiB: +(m.heapUsed / MiB).toFixed(1), externalMiB: +(m.external / MiB).toFixed(1) }; };

async function measure() {
  if (!global.gc) throw new Error("run with --expose-gc");
  const rows = sizes();
  const picks = { largest: rows[0], median: rows[Math.floor(rows.length / 2)], small: rows[Math.floor(rows.length * 0.9)] };
  const before = mem();
  const t0 = performance.now();
  const daemon = await startDaemon(home, { env: off, gitRefreshMs: 0, controlRefreshMs: 0 });
  const startMs = performance.now() - t0;
  await new Promise((r) => setTimeout(r, 1500));
  const idle = mem();
  // Journals whose records are in memory (a build without unloading keeps every open one).
  const resident = () => daemon.core.allThreads().filter((rt) => rt.journal && rt.journal.resident !== false).length;
  const residentIdle = resident();
  const c = await TestClient.connect(daemon.socketPath);
  await c.initialize("c_bench", "bench-host");
  const open = {};
  for (const [name, { id, bytes }] of Object.entries(picks)) {
    const r0 = performance.now();
    let cursor = null, items = 0;
    for (;;) { const p = await c.request("thread/read", { threadId: id, cursor }); items += p.items.length; cursor = p.cursor; if (!cursor) break; }
    const readMs = performance.now() - r0;
    const s0 = performance.now();
    await c.request("thread/subscribe", { threadId: id });
    const subscribeMs = performance.now() - s0;
    await c.request("thread/unsubscribe", { threadId: id });
    open[name] = { journalKiB: Math.round(bytes / KiB), items, readMs: +readMs.toFixed(1), subscribeMs: +subscribeMs.toFixed(1) };
  }
  await c.close();
  const after = mem();
  const residentAfter = resident();
  // What memory settles to once the opened threads have been idle (a build with journals on
  // demand unloads them; one without has nothing to call).
  daemon.core.unloadIdleJournals?.(Date.now() + 3_600_000);
  const settled = { ...mem(), resident: resident() };
  const s0 = performance.now();
  await daemon.stop("bench");
  const stopMs = performance.now() - s0;
  const total = rows.reduce((n, r) => n + r.bytes, 0);
  console.log(JSON.stringify({ threads: rows.length, journalsMiB: +(total / MiB).toFixed(1), startMs: +startMs.toFixed(1), stopMs: +stopMs.toFixed(1), baseline: before, idle, residentIdle, open, afterOpen: after, residentAfter, settled }));
}

if (mode === "seed") await seed();
else if (mode === "measure") await measure();
else throw new Error("mode: seed | measure");
