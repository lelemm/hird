import fs from "node:fs"; import readline from "node:readline"; import { DatabaseSync } from "node:sqlite";
export async function build(corpus, dbPath) {
  for (const s of ["", "-wal", "-shm"]) fs.rmSync(dbPath + s, { force: true });
  const db = new DatabaseSync(dbPath);
  db.exec(`PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;
  CREATE TABLE item(id INTEGER PRIMARY KEY, thread TEXT, key TEXT, kind TEXT, at INTEGER, text TEXT);
  CREATE VIRTUAL TABLE said USING fts5(text, content='item', content_rowid='id', tokenize='unicode61 remove_diacritics 2');`);
  const ins = db.prepare("INSERT INTO item(thread,key,kind,at,text) VALUES (?,?,?,?,?)"), f = db.prepare("INSERT INTO said(rowid,text) VALUES (?,?)");
  let n = 0; db.exec("BEGIN");
  for await (const l of readline.createInterface({ input: fs.createReadStream(corpus) })) { const r = JSON.parse(l); f.run(ins.run(r.thread, r.item, r.kind, r.at, r.text).lastInsertRowid, r.text);
    if (++n % 500 === 0) { db.exec("COMMIT"); await new Promise((r) => setImmediate(r)); db.exec("BEGIN"); } }
  db.exec("COMMIT"); db.close(); return { items: n };
}
