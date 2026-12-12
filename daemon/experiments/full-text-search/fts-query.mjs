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
  prefix: () => q(band(200, 5000).slice(0, +(process.env.PREFIX_LEN ?? 4))) + "*", // PREFIX_LEN: letters before the *, default 4
};
if (tok === "trigram") { for (const k of ["prefix"]) delete kinds[k]; kinds.substr = () => q(band(200, 5000).slice(1, 6)); }
const orderBy = order === "rank" ? "ORDER BY rank" : "ORDER BY said.rowid DESC";
const sql = `SELECT said.rowid id, item.thread, item.at, snippet(said, 0, '[', ']', '…', 12) snip FROM said JOIN item ON item.id = said.rowid WHERE said MATCH ? ${orderBy} LIMIT 20`;
const grp = order === "thread"; const strm = order === "stream" || order === "stream-js"; const jsSnip = order === "stream-js"; const gsql = `SELECT item.thread, max(said.rowid) id FROM said JOIN item ON item.id = said.rowid WHERE said MATCH ? GROUP BY item.thread ORDER BY id DESC LIMIT 20`;
const ssql = `SELECT said.rowid id, snippet(said, 0, '[', ']', '…', 12) snip FROM said WHERE said MATCH ? AND said.rowid IN (SELECT value FROM json_each(?))`;
let gst, sst, ist, one; const msql = `SELECT said.rowid id, item.thread t FROM said JOIN item ON item.id = said.rowid WHERE said MATCH ? ORDER BY said.rowid DESC`;
const osql = `SELECT snippet(said, 0, '[', ']', '…', 12) snip FROM said WHERE said MATCH ? AND said.rowid = ?`;
// Snippet position: the offset in the original text of the earliest real FTS5 match, under
// the tokenizer's rules (unicode61 remove_diacritics 2). Tokens are runs of letters and
// digits; case and diacritics fold. Each quoted group of the query is a phrase (consecutive
// tokens), and a trailing * makes its last token a prefix. Each letter becomes a class of the
// letters that fold to it, optionally followed by combining marks, so the search runs natively
// over the original text and needs no offset map. -1 if nothing matches.
// VALIDATE=1 checks every offset against FTS5's own highlight() (timings are then not valid).
// Row ids are bound as BigInt: node:sqlite binds a JS Number as REAL, and FTS5 then ignores a
// `rowid = ?` constraint and returns another row.
const fold = (x) => x.normalize("NFD").replace(/\p{M}/gu, "").toLowerCase();
const variants = new Map();
for (let cp = 0x41; cp <= 0x24f; cp++) { const ch = String.fromCodePoint(cp); const f = fold(ch); if (f.length === 1 && /[a-z]/.test(f)) variants.set(f, (variants.get(f) ?? "") + ch); }
const esc = (c) => c.replace(/[\\^$.*+?()[\]{}|\/-]/g, "\\$&");
const TOKEN = "\\p{L}\\p{N}\\p{M}";
const pattern = (w) => [...fold(w)].map((c) => (variants.has(c) ? "[" + esc(variants.get(c)) + "]" : esc(c)) + "\\p{M}*").join("");
const locate = (text, query) => {
  const groups = [...query.matchAll(/"((?:[^"]|"")*)"(\*?)/g)].map((g) => ({ words: g[1].replace(/""/g, '"').split(/[^\p{L}\p{N}]+/u).filter(Boolean), prefix: g[2] === "*" })).filter((g) => g.words.length);
  if (!groups.length) return -1;
  const alts = groups.map((g) => `(?<![${TOKEN}])` + g.words.map(pattern).join(`[^${TOKEN}]+`) + (g.prefix ? "" : `(?![${TOKEN}])`));
  const m = new RegExp(alts.join("|"), "u").exec(text);
  return m ? m.index : -1;
};
const VALIDATE = process.env.VALIDATE === "1"; let hl, mismatches = 0, checked = 0;
const check = (query, id, at) => { // first highlighted token = first real match
  const h = hl.get(query, BigInt(id)).h; const i = h.indexOf("\u0001"); checked++; if (i !== at) mismatches++; };
let misses = 0;
const stream = (query) => { const seen = new Set(), ids = []; let scanned = 0; for (const r of ist.iterate(query)) { scanned++; if (!seen.has(r.t)) { seen.add(r.t); ids.push(r.id); if (ids.length >= 20) break; } if (scanned >= 5000) break; } if (jsSnip) return ids.map((id) => { const t = txt.get(id).text; const i = locate(t, query); if (i < 0) misses++; if (VALIDATE) check(query, id, i); const at = Math.max(0, i); return { snip: t.slice(Math.max(0, at - 80), at + 120) }; }); return ids.map((id) => one.get(query, BigInt(id))); };
let txt; const run = (query) => strm ? stream(query) : grp ? (() => { const g = gst.all(query); return sst.all(query, JSON.stringify(g.map((r) => r.id))); })() : st.all(query);
const N = mode === "cold" ? 30 : 200; const res = {};
let db = mode === "warm" ? new DatabaseSync(dbPath, { readOnly: true }) : null; let st = db?.prepare(sql); if (db && strm) { if (VALIDATE) hl = db.prepare("SELECT highlight(said, 0, char(1), char(2)) h FROM said WHERE said MATCH ? AND said.rowid = ?"); txt = db.prepare("SELECT text FROM item WHERE id = ?"); ist = db.prepare(msql); one = db.prepare(osql); } if (db && grp) { gst = db.prepare(gsql); sst = db.prepare(ssql); }
if (db) for (let i = 0; i < 20; i++) run(kinds.mid()); // warm-up
for (const [k, gen] of Object.entries(kinds)) {
  const t = []; let hits = 0;
  for (let i = 0; i < N; i++) { const query = gen();
    if (mode === "cold") { execFileSync("python3", ["-I", new URL("./evict.py", import.meta.url).pathname, dbPath]); }
    const t0 = performance.now();
    if (mode === "cold") { db = new DatabaseSync(dbPath, { readOnly: true }); st = db.prepare(sql); if (strm) { if (VALIDATE) hl = db.prepare("SELECT highlight(said, 0, char(1), char(2)) h FROM said WHERE said MATCH ? AND said.rowid = ?"); txt = db.prepare("SELECT text FROM item WHERE id = ?"); ist = db.prepare(msql); one = db.prepare(osql); } if (grp) { gst = db.prepare(gsql); sst = db.prepare(ssql); } }
    const rows = run(query); let bytes = 0; for (const r of rows) { bytes += r.snip.length; if (bytes > 16384) break; }
    if (mode === "cold") db.close();
    t.push(performance.now() - t0); hits += rows.length; }
  t.sort((a, b) => a - b); res[k] = { p50: +t[t.length >> 1].toFixed(2), p95: +t[Math.floor(t.length * .95)].toFixed(2), max: +t.at(-1).toFixed(1), avgRows: +(hits / N).toFixed(1) };
}
const all = Object.values(res);
console.log(JSON.stringify({ db: dbPath, mode, order, res, ...(jsSnip ? { snippetMisses: misses } : {}), ...(VALIDATE ? { validated: checked, mismatches } : {}) }));
