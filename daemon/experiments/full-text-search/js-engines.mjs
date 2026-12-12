// Pure-JS alternatives: (B) MiniSearch in memory, serialized to JSON; (C) linear scan over a
// case- and accent-folded text file. Same query mix as the FTS5 bench (warm only for B; C is I/O bound).
import fs from "node:fs"; import readline from "node:readline";
const DIR = process.env.FTS_DIR ?? "/var/tmp/hird-fts"; // scratch: corpora, indexes (on disk, not tmpfs)
const DEPS = process.env.FTS_DEPS ?? DIR + "/deps"; // npm install @anthropic-ai/claude-agent-sdk minisearch
const { default: MiniSearch } = await import(DEPS + "/node_modules/minisearch/dist/es/index.js");
const [, , engine, corpus, vocabPath] = process.argv; const out = DIR + "/" + engine + "-" + corpus.match(/\d+/)[0];
const fold = (s) => s.normalize("NFD").replace(/\p{M}/gu, "").toLowerCase();
const docs = []; for await (const l of readline.createInterface({ input: fs.createReadStream(DIR + "/" + corpus) })) { const r = JSON.parse(l); docs.push({ id: docs.length, thread: r.thread, at: r.at, text: r.text }); }
const vocab = JSON.parse(fs.readFileSync(DIR + "/" + vocabPath, "utf8")); let s = 12345; const rnd = () => { s ^= s << 13; s ^= s >>> 17; s ^= s << 5; return (s >>> 0) / 4294967296; };
const band = (a, b) => vocab[a + Math.floor(rnd() * (b - a))].replace(/[^\p{L}\p{N}]/gu, " ").trim().split(/\s+/)[0];
const kinds = { rare: () => [band(5000, 50000)], mid: () => [band(200, 5000)], common: () => [band(5, 200)], and2: () => [band(200, 5000), band(200, 5000)] };
const lat = (fn) => { const res = {}; for (const [k, g] of Object.entries(kinds)) { const t = []; for (let i = 0; i < 100; i++) { const q = g(); const t0 = performance.now(); fn(q); t.push(performance.now() - t0); } t.sort((a, b) => a - b); res[k] = { p50: +t[50].toFixed(1), p95: +t[95].toFixed(1) }; } return res; };
const cpu0 = process.cpuUsage(); const base = process.memoryUsage().rss; let t0 = performance.now();
if (engine === "minisearch") {
  const ms = new MiniSearch({ fields: ["text"], storeFields: ["thread", "at"], processTerm: (t) => fold(t) });
  ms.addAll(docs); const buildMs = performance.now() - t0; global.gc?.(); const heapMB = process.memoryUsage().heapUsed / 1e6;
  t0 = performance.now(); const json = JSON.stringify(ms); fs.writeFileSync(out + ".json", json); const saveMs = performance.now() - t0;
  t0 = performance.now(); const back = MiniSearch.loadJSON(fs.readFileSync(out + ".json", "utf8"), { fields: ["text"], storeFields: ["thread", "at"], processTerm: (t) => fold(t) }); const loadMs = performance.now() - t0;
  const q = lat((terms) => back.search(terms.join(" "), { combineWith: "AND" }).slice(0, 20));
  console.log(JSON.stringify({ engine, corpus, buildMs: Math.round(buildMs), cpuMs: Math.round((process.cpuUsage(cpu0).user + process.cpuUsage(cpu0).system) / 1e3), heapMB: Math.round(heapMB), rssMB: Math.round(process.memoryUsage().rss / 1e6), fileMB: +(Buffer.byteLength(json) / 1e6).toFixed(1), saveMs: Math.round(saveMs), loadMs: Math.round(loadMs), note: "text for snippets not included", q }));
  fs.rmSync(out + ".json");
} else {
  // Linear scan: one folded line per item; a query is indexOf over the whole buffer, newest first not supported without an extra index.
  const buf = Buffer.from(docs.map((d) => fold(d.text).replace(/\n/g, " ")).join("\n")); fs.writeFileSync(out + ".txt", buf); const buildMs = performance.now() - t0;
  const scan = (b, terms) => { const ts = terms.map(fold); let hits = 0, from = 0; for (;;) { const i = b.indexOf(ts[0], from); if (i < 0 || hits >= 20) break; const ls = b.lastIndexOf(10, i) + 1, le = b.indexOf(10, i); const line = b.toString("utf8", ls, le < 0 ? b.length : le); if (ts.every((t) => line.includes(t))) hits++; from = le < 0 ? b.length : le + 1; } return hits; };
  const warm = lat((t) => scan(buf, t));
  const full = []; for (let i = 0; i < 30; i++) { const t = [band(5000, 50000) + "zzq"]; const s0 = performance.now(); scan(buf, t); full.push(performance.now() - s0); } full.sort((a, b) => a - b);
  const cold = []; for (let i = 0; i < 10; i++) { const { execFileSync } = await import("node:child_process"); execFileSync("python3", ["-I", new URL("./evict.py", import.meta.url).pathname, out + ".txt"]); const s0 = performance.now(); const b = fs.readFileSync(out + ".txt"); scan(b, [band(200, 5000) + "zzq"]); cold.push(performance.now() - s0); } cold.sort((a, b) => a - b);
  console.log(JSON.stringify({ engine, corpus, buildMs: Math.round(buildMs), fileMB: +(buf.length / 1e6).toFixed(1), warmFirst20: warm, noMatchFullScan: { p50: +full[15].toFixed(1), p95: +full[28].toFixed(1) }, coldFullScan: { p50: +cold[5].toFixed(1), max: +cold[9].toFixed(1) }, note: "no ranking, no recency order, substring semantics" }));
  fs.rmSync(out + ".txt");
}
