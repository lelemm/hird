// Synthetic corpus with the measured shape: per-thread item-length lists sampled from shape.json.
// Words: Zipf over a pseudo-vocabulary (prose-like words, Portuguese-like accented words,
// code identifiers, paths). No real text is used.
import fs from "node:fs";
const DIR = process.env.FTS_DIR ?? "/var/tmp/hird-fts"; // scratch: corpora, indexes (on disk, not tmpfs)
const DEPS = process.env.FTS_DEPS ?? DIR + "/deps"; // npm install @anthropic-ai/claude-agent-sdk minisearch
const [, , nThreads, out] = process.argv; const shape = JSON.parse(fs.readFileSync(DIR + "/shape.json", "utf8"));
let s = 0x9e3779b9; const rnd = () => { s ^= s << 13; s ^= s >>> 17; s ^= s << 5; return (s >>> 0) / 4294967296; };
const syl = ["ka","to","ri","mel","sa","pon","de","lu","ver","an","ti","qua","ção","são","ões","ér","ba","nu","fe","gor","ix","str","im","pl","or","es","ar","in","con","pro"];
const word = () => { let w = ""; const n = 1 + Math.floor(rnd() * 3.2); for (let i = 0; i < n; i++) w += syl[Math.floor(rnd() * syl.length)]; return w; };
const V = 200000; const vocab = new Array(V);
for (let i = 0; i < V; i++) { const r = rnd(); vocab[i] = r < 0.75 ? word() : r < 0.88 ? word() + word()[0].toUpperCase() + word() : r < 0.95 ? word() + "_" + word() : word() + "/" + word() + "." + ["rs","ts","md","json"][i % 4]; }
// Zipf(1.07) sampler by inverse CDF table.
const cdf = new Float64Array(V); let acc = 0; for (let i = 0; i < V; i++) { acc += 1 / Math.pow(i + 1, 1.07); cdf[i] = acc; }
const pick = () => { const x = rnd() * acc; let lo = 0, hi = V - 1; while (lo < hi) { const m = (lo + hi) >> 1; if (cdf[m] < x) lo = m + 1; else hi = m; } return lo; };
// Lengths in shape.json are UTF-8 bytes, so the budget is counted in UTF-8 bytes too.
const text = (bytes) => { let t = "", n = 0, sentence = 0; while (n < bytes) { sentence++; const w = vocab[pick()] + (sentence % 14 === 0 ? ". " : sentence % 97 === 0 ? "\n\n" : " "); t += w; n += Buffer.byteLength(w); } return t; };
fs.writeFileSync(out + ".vocab.json", JSON.stringify(vocab.slice(0, 50000)));
const fd = fs.openSync(out, "w"); let total = 0, items = 0; const t0 = Date.parse("2025-06-01T00:00:00Z");
for (let t = 0; t < +nThreads; t++) {
  const lens = shape[Math.floor(rnd() * shape.length)]; const thread = "hird-" + t.toString(16).padStart(8, "0"); let at = t0 + Math.floor(rnd() * 540) * 86400e3;
  let buf = JSON.stringify({ thread, item: "title", kind: "title", at, text: text(30 + Math.floor(rnd() * 40)) }) + "\n";
  lens.forEach((n, i) => { at += Math.floor(rnd() * 600e3); const kind = i % 2 === 0 ? (rnd() < 0.2 ? "mesh" : "user") : "agent"; const tx = text(n); total += Buffer.byteLength(tx); items++;
    buf += JSON.stringify({ thread, item: thread + ":" + i, kind, at, text: tx }) + "\n"; });
  fs.writeSync(fd, buf);
}
fs.closeSync(fd); console.log(JSON.stringify({ threads: +nThreads, items, textMB: (total / 1e6).toFixed(1) }));
