// Times thread/turns/list (itemsView full, all pages) on an isolated copy of CODEX_HOME.
import { spawn } from "node:child_process"; import fs from "node:fs"; import readline from "node:readline";
const H = process.argv[2]; const limit = 1000; const VIEW = process.argv[3] ?? "full"; const types = {};
const { DatabaseSync } = await import("node:sqlite");
const db = new DatabaseSync(H + "/state_5.sqlite", { readOnly: true });
const ids = db.prepare("select id, rollout_path p from threads where archived=0").all().filter(r => fs.existsSync(r.p)).slice(0, limit); db.close();
const cp = spawn("codex", ["app-server"], { env: { ...process.env, CODEX_HOME: H }, stdio: ["pipe", "pipe", "ignore"] });
let next = 1; const pend = new Map();
readline.createInterface({ input: cp.stdout }).on("line", l => { let m; try { m = JSON.parse(l) } catch { return } if (m.id != null && pend.has(m.id)) { pend.get(m.id)(m); pend.delete(m.id); } else if (m.id != null && m.method) cp.stdin.write(JSON.stringify({ id: m.id, error: { code: -32601, message: "no" } }) + "\n"); });
const req = (method, params) => new Promise(r => { const id = next++; pend.set(id, r); cp.stdin.write(JSON.stringify({ id, method, params }) + "\n"); });
const cpu = () => { const s = fs.readFileSync(`/proc/${cp.pid}/stat`, "utf8").split(") ")[1].split(" "); return (+s[11] + +s[12]) * 10; };
const rss = () => +fs.readFileSync(`/proc/${cp.pid}/status`, "utf8").match(/VmHWM:\s+(\d+)/)[1] / 1024;
await req("initialize", { clientInfo: { name: "fts-spike", version: "0" }, capabilities: { experimentalApi: true } });
cp.stdin.write(JSON.stringify({ method: "initialized" }) + "\n");
const rows = []; const c0 = cpu(); const t0 = performance.now(); let errs = 0, pagesTot = 0;
for (const { id, p } of ids) {
  const s = performance.now(); let cursor = null, pages = 0, bytes = 0, items = 0;
  for (;;) { const r = await req("thread/turns/list", { threadId: id, limit: 50, sortDirection: "desc", itemsView: VIEW, ...(cursor ? { cursor } : {}) });
    if (r.error) { errs++; break; } pages++; const d = r.result.data; bytes += JSON.stringify(d).length; for (const t of d) { items += (t.items ?? []).length; for (const i of t.items ?? []) { const k = i.type; types[k] = (types[k] ?? 0) + 1; } }
    if (!r.result.nextCursor || r.result.nextCursor === cursor) break; cursor = r.result.nextCursor; }
  pagesTot += pages; rows.push({ ms: performance.now() - s, size: fs.statSync(p).size, bytes, items });
}
const wall = performance.now() - t0, cpuMs = cpu() - c0; rows.sort((a, b) => a.ms - b.ms);
const big = [...rows].sort((a, b) => b.size - a.size)[0]; const tot = rows.reduce((a, r) => a + r.size, 0);
console.log(JSON.stringify({ threads: rows.length, errs, pages: pagesTot, rolloutMB: (tot / 1e6).toFixed(0), wallMs: Math.round(wall), codexCpuMs: cpuMs, MBps: (tot / 1e6 / (wall / 1e3)).toFixed(0), p50: rows[rows.length >> 1].ms.toFixed(1), p95: rows[Math.floor(rows.length * .95)].ms.toFixed(1), max: rows.at(-1).ms.toFixed(0), largest: { MB: (big.size / 1e6).toFixed(0), ms: big.ms.toFixed(0), items: big.items }, replyMB: (rows.reduce((a, r) => a + r.bytes, 0) / 1e6).toFixed(0), codexPeakRssMB: rss().toFixed(0), types }));
cp.kill();
