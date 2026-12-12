// Query latency on an FTS5 index. Modes: warm (one connection, many queries) / cold (page cache
// evicted and a new connection per query). Orders: rank (bm25) or recent (rowid desc). One page
// = up to 20 rows, each with a snippet, capped at 16 KiB of snippet text.
import fs from "node:fs"; import { DatabaseSync } from "node:sqlite"; import { execFileSync } from "node:child_process";
const [, , dbPath, vocabPath, mode = "warm", order = "rank", tok = "unicode61"] = process.argv;
const vocab = JSON.parse(fs.readFileSync(vocabPath, "utf8")); let s = 12345; const rnd = () => { s ^= s << 13; s ^= s >>> 17; s ^= s << 5; return (s >>> 0) / 4294967296; };
const band = (a, b) => vocab[a + Math.floor(rnd() * (b - a))].replace(/[^\p{L}\p{N}]/gu, " ").trim().split(/\s+/)[0];
const q = (t) => '"' + t.replace(/"/g, '""') + '"';
const kinds = {
  rare: () => q(band(5000, 50000)), mid: () => q(band(200, 5000)), common: () => q(band(5, 200)),
  and2: () => q(band(200, 5000)) + " " + q(band(200, 5000)), phrase: () => q(band(5, 200) + " " + band(5, 200)),
  prefix: () => q(band(200, 5000).slice(0, 4)) + "*",
};
if (tok === "trigram") { for (const k of ["prefix"]) delete kinds[k]; kinds.substr = () => q(band(200, 5000).slice(1, 6)); }
const orderBy = order === "rank" ? "ORDER BY rank" : "ORDER BY said.rowid DESC";
const sql = `SELECT said.rowid id, item.thread, item.at, snippet(said, 0, '[', ']', '…', 12) snip FROM said JOIN item ON item.id = said.rowid WHERE said MATCH ? ${orderBy} LIMIT 20`;
const grp = order === "thread"; const strm = order === "stream" || order === "stream-js"; const jsSnip = order === "stream-js"; const gsql = `SELECT item.thread, max(said.rowid) id FROM said JOIN item ON item.id = said.rowid WHERE said MATCH ? GROUP BY item.thread ORDER BY id DESC LIMIT 20`;
const ssql = `SELECT said.rowid id, snippet(said, 0, '[', ']', '…', 12) snip FROM said WHERE said MATCH ? AND said.rowid IN (SELECT value FROM json_each(?))`;
let gst, sst, ist, one; const msql = `SELECT said.rowid id, item.thread t FROM said JOIN item ON item.id = said.rowid WHERE said MATCH ? ORDER BY said.rowid DESC`;
const osql = `SELECT snippet(said, 0, '[', ']', '…', 12) snip FROM said WHERE said MATCH ? AND said.rowid = ?`;
const stream = (query) => { const seen = new Set(), ids = []; let scanned = 0; for (const r of ist.iterate(query)) { scanned++; if (!seen.has(r.t)) { seen.add(r.t); ids.push(r.id); if (ids.length >= 20) break; } if (scanned >= 5000) break; } if (jsSnip) return ids.map((id) => { const t = txt.get(id).text; const term = query.replace(/["*]/g, "").split(" ")[0].toLowerCase(); const i = Math.max(0, t.toLowerCase().indexOf(term)); return { snip: t.slice(Math.max(0, i - 80), i + 120) }; }); return ids.map((id) => one.get(query, id)); };
let txt; const run = (query) => strm ? stream(query) : grp ? (() => { const g = gst.all(query); return sst.all(query, JSON.stringify(g.map((r) => r.id))); })() : st.all(query);
const N = mode === "cold" ? 30 : 200; const res = {};
let db = mode === "warm" ? new DatabaseSync(dbPath, { readOnly: true }) : null; let st = db?.prepare(sql); if (db && strm) { txt = db.prepare("SELECT text FROM item WHERE id = ?"); ist = db.prepare(msql); one = db.prepare(osql); } if (db && grp) { gst = db.prepare(gsql); sst = db.prepare(ssql); }
if (db) for (let i = 0; i < 20; i++) run(kinds.mid()); // warm-up
for (const [k, gen] of Object.entries(kinds)) {
  const t = []; let hits = 0;
  for (let i = 0; i < N; i++) { const query = gen();
    if (mode === "cold") { execFileSync("python3", ["-I", new URL("./evict.py", import.meta.url).pathname, dbPath]); }
    const t0 = performance.now();
    if (mode === "cold") { db = new DatabaseSync(dbPath, { readOnly: true }); st = db.prepare(sql); if (strm) { txt = db.prepare("SELECT text FROM item WHERE id = ?"); ist = db.prepare(msql); one = db.prepare(osql); } if (grp) { gst = db.prepare(gsql); sst = db.prepare(ssql); } }
    const rows = run(query); let bytes = 0; for (const r of rows) { bytes += r.snip.length; if (bytes > 16384) break; }
    if (mode === "cold") db.close();
    t.push(performance.now() - t0); hits += rows.length; }
  t.sort((a, b) => a - b); res[k] = { p50: +t[t.length >> 1].toFixed(2), p95: +t[Math.floor(t.length * .95)].toFixed(2), max: +t.at(-1).toFixed(1), avgRows: +(hits / N).toFixed(1) };
}
const all = Object.values(res);
console.log(JSON.stringify({ db: dbPath, mode, order, res }));
