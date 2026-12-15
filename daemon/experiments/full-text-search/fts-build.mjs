// FTS5 (node:sqlite) prototype: build the index from a corpus JSONL, report time/size/CPU/RSS.
import fs from "node:fs"; import readline from "node:readline"; import { DatabaseSync } from "node:sqlite";
const [, , corpus, dbPath, tok = "unicode61", detail = "full", optimize = "1"] = process.argv;
for (const s of ["", "-wal", "-shm"]) fs.rmSync(dbPath + s, { force: true });
const db = new DatabaseSync(dbPath);
db.exec(`PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA page_size=4096;
CREATE TABLE thread(id INTEGER PRIMARY KEY, key TEXT UNIQUE NOT NULL);
CREATE TABLE item(id INTEGER PRIMARY KEY, thread INTEGER NOT NULL, key TEXT NOT NULL, kind INTEGER NOT NULL, at INTEGER NOT NULL, text TEXT NOT NULL, UNIQUE(thread, key));
CREATE INDEX item_at ON item(at);
CREATE VIRTUAL TABLE said USING fts5(text, content='item', content_rowid='id', tokenize='${tok === "trigram" ? "trigram" : "unicode61 remove_diacritics 2"}'${tok === "unicode61p" ? ", prefix='3 4'" : ""}, detail=${detail});`);
const KIND = { title: 0, user: 1, agent: 2, mesh: 3 };
const insT = db.prepare("INSERT OR IGNORE INTO thread(key) VALUES (?)"), getT = db.prepare("SELECT id FROM thread WHERE key=?");
// Row ids are time-ordered (P665): at_ms * 1024 + n, so FTS5's rowid order is newest-first.
// ROWID=ms: at_ms * 1024 + n. ROWID=s: floor(at_ms / 1000) * 64 + n (smaller gaps, smaller posting lists).
const SEC = process.env.ROWID === "s"; const seq = new Map();
const rowId = (at) => { const k = SEC ? Math.floor(at / 1000) : at; const n = seq.get(k) ?? 0; seq.set(k, n + 1); if (SEC && n >= 64) throw new Error("more than 64 items in one second"); return SEC ? k * 64 + n : k * 1024 + n; };
const insI = db.prepare("INSERT INTO item(id,thread,key,kind,at,text) VALUES (?,?,?,?,?,?)"), insF = db.prepare("INSERT INTO said(rowid,text) VALUES (?,?)");
const cpu0 = process.cpuUsage(); const t0 = performance.now(); let n = 0, bytes = 0, peak = 0; db.exec("BEGIN");
const tids = new Map();
for await (const line of readline.createInterface({ input: fs.createReadStream(corpus) })) {
  const r = JSON.parse(line); let tid = tids.get(r.thread); if (tid === undefined) { insT.run(r.thread); tid = getT.get(r.thread).id; tids.set(r.thread, tid); }
  // node:sqlite binds a Number as REAL; FTS5 rowid constraints need an integer, so ids are BigInt.
  const id = BigInt(rowId(r.at)); insI.run(id, tid, r.item, KIND[r.kind], r.at, r.text); insF.run(id, r.text); n++; bytes += Buffer.byteLength(r.text);
  if (n % 2000 === 0) { db.exec("COMMIT; BEGIN"); peak = Math.max(peak, process.memoryUsage().rss); }
}
db.exec("COMMIT"); const buildMs = performance.now() - t0; let optMs = 0;
if (optimize === "1") { const o = performance.now(); db.exec("INSERT INTO said(said) VALUES('optimize')"); optMs = performance.now() - o; }
db.exec("PRAGMA wal_checkpoint(TRUNCATE)"); const cpu = process.cpuUsage(cpu0);
const pg = (q) => db.prepare(q).get();
const ftsBytes = db.prepare("SELECT sum(pgsize) s FROM dbstat WHERE name LIKE 'said%'").get()?.s;
const itemBytes = db.prepare("SELECT sum(pgsize) s FROM dbstat WHERE name IN ('item','item_at','sqlite_autoindex_item_1')").get()?.s;
db.close(); const size = fs.statSync(dbPath).size;
console.log(JSON.stringify({ corpus, tok, detail, items: n, textMB: +(bytes / 1e6).toFixed(1), buildMs: Math.round(buildMs), optimizeMs: Math.round(optMs), cpuMs: Math.round((cpu.user + cpu.system) / 1e3), dbMB: +(size / 1e6).toFixed(1), ftsMB: ftsBytes ? +(ftsBytes / 1e6).toFixed(1) : null, itemTableMB: itemBytes ? +(itemBytes / 1e6).toFixed(1) : null, ratio: +(size / bytes).toFixed(2), peakRssMB: Math.round(Math.max(peak, process.memoryUsage().rss) / 1e6), MBps: +(bytes / 1e6 / (buildMs / 1e3)).toFixed(1) }));
