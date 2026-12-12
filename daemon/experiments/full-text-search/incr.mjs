// Incremental cost: one completed item = one transaction (item row + FTS row), WAL, synchronous=NORMAL.
import fs from "node:fs"; import { DatabaseSync } from "node:sqlite";
const DIR = process.env.FTS_DIR ?? "/var/tmp/hird-fts"; // scratch: corpora, indexes (on disk, not tmpfs)
const DEPS = process.env.FTS_DEPS ?? DIR + "/deps"; // npm install @anthropic-ai/claude-agent-sdk minisearch
const [, , src, shapePath] = process.argv; const db0 = DIR + "/incr.db"; fs.copyFileSync(src, db0);
const lens = JSON.parse(fs.readFileSync(shapePath, "utf8")).flat(); const vocab = "lorem ipsum dolor sit amet função ação parser frame decoder handshake".split(" ");
let s = 7; const rnd = () => { s ^= s << 13; s ^= s >>> 17; s ^= s << 5; return (s >>> 0) / 4294967296; };
const text = (n) => { let t = ""; while (t.length < n) t += vocab[Math.floor(rnd() * vocab.length)] + (rnd() < 0.3 ? Math.floor(rnd() * 1e6).toString(36) : "") + " "; return t; };
const db = new DatabaseSync(db0); db.exec("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL");
let last = 0, n = 0; const rowId = () => { const at = Date.now(); n = at === last ? n + 1 : 0; last = at; return at * 1024 + n; }; // time-ordered (P665)
const ins = { run: (thread, key, kind, at, text) => { const id = BigInt(rowId()); /* a Number would bind as REAL */ insRow.run(id, thread, key, kind, at, text); return { lastInsertRowid: id }; } };
const insRow = db.prepare("INSERT INTO item(id,thread,key,kind,at,text) VALUES (?,?,?,?,?,?)"), f = db.prepare("INSERT INTO said(rowid,text) VALUES (?,?)");
const del = db.prepare("INSERT INTO said(said, rowid, text) VALUES('delete', ?, ?)"), upd = db.prepare("UPDATE item SET text=? WHERE id=?");
const one = [], repl = [], batch = [];
for (let i = 0; i < 2000; i++) { const tx = text(lens[Math.floor(rnd() * lens.length)]); const t0 = performance.now();
  db.exec("BEGIN"); const id = ins.run(1, "new:" + i, 2, Date.now(), tx).lastInsertRowid; f.run(id, tx); db.exec("COMMIT"); one.push(performance.now() - t0);
  if (i % 10 === 0) { const t1 = performance.now(); const tx2 = text(tx.length); db.exec("BEGIN"); del.run(id, tx); upd.run(tx2, id); f.run(id, tx2); db.exec("COMMIT"); repl.push(performance.now() - t1); } }
for (let b = 0; b < 50; b++) { const t0 = performance.now(); db.exec("BEGIN"); for (let i = 0; i < 50; i++) { const tx = text(lens[Math.floor(rnd() * lens.length)]); f.run(ins.run(2, `b${b}:${i}`, 2, Date.now(), tx).lastInsertRowid, tx); } db.exec("COMMIT"); batch.push((performance.now() - t0) / 50); }
const q = (a, p) => +[...a].sort((x, y) => x - y)[Math.floor(a.length * p)].toFixed(3);
const t0 = performance.now(); db.exec("DELETE FROM item WHERE thread=1"); const delThread = performance.now() - t0; // (would also need FTS 'delete' per row — measured below)
db.close(); for (const x of ["", "-wal", "-shm"]) fs.rmSync(db0 + x, { force: true });
console.log(JSON.stringify({ perItemTx: { p50: q(one, .5), p95: q(one, .95), p99: q(one, .99), max: +Math.max(...one).toFixed(1) }, replaceItem: { p50: q(repl, .5), p95: q(repl, .95) }, batched50PerItem: { p50: q(batch, .5), p95: q(batch, .95) } }));
