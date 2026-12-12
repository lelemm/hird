import fs from "node:fs"; import readline from "node:readline"; import { DatabaseSync } from "node:sqlite";
export async function build(corpus, dbPath) {
  for (const s of ["", "-wal", "-shm"]) fs.rmSync(dbPath + s, { force: true });
  const db = new DatabaseSync(dbPath);
  db.exec(`PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;
  CREATE TABLE item(id INTEGER PRIMARY KEY, thread TEXT, key TEXT, kind TEXT, at INTEGER, text TEXT);
  CREATE VIRTUAL TABLE said USING fts5(text, content='item', content_rowid='id', tokenize='unicode61 remove_diacritics 2');`);
  const seq = new Map(); const rowId = (at) => { const n = seq.get(at) ?? 0; seq.set(at, n + 1); return at * 1024 + n; }; // time-ordered (P665)
  const ins = db.prepare("INSERT INTO item(id,thread,key,kind,at,text) VALUES (?,?,?,?,?,?)"), f = db.prepare("INSERT INTO said(rowid,text) VALUES (?,?)");
  let n = 0; db.exec("BEGIN");
  for await (const l of readline.createInterface({ input: fs.createReadStream(corpus) })) { const r = JSON.parse(l); const id = BigInt(rowId(r.at)); ins.run(id, r.thread, r.item, r.kind, r.at, r.text); f.run(id, r.text);
    if (++n % 500 === 0) { db.exec("COMMIT"); await new Promise((r) => setImmediate(r)); db.exec("BEGIN"); } }
  db.exec("COMMIT"); db.close(); return { items: n };
}
