import type { DatabaseSync } from "node:sqlite";
import { chmodSync, closeSync, mkdirSync, openSync, rmSync } from "node:fs";
import { join } from "node:path";
import type { TextHitKind } from "../protocol/generated/types.js";

export const kinds: TextHitKind[] = ["title", "user", "agent", "agentToAgent", "plan"];
export interface Said {
  turn?: string;
  key: string;
  kind: TextHitKind;
  at: number;
  text: string;
}
export interface Batch {
  thread: string;
  rows: Said[];
  stage?: number;
  cursor?: string | null;
  journal?: string;
}

export function indexPath(home: string) {
  return join(home, "search", "said.sqlite");
}

// Only in the isolated indexer or reader. Node emits this on the next tick.
export async function sqlite() {
  const emit = process.emit;
  process.emit = function (name: string, ...args: unknown[]) {
    const warning = args[0];
    if (name === "warning" && warning instanceof Error && warning.name === "ExperimentalWarning"
        && /^SQLite is an experimental feature/.test(warning.message)) return true;
    return Reflect.apply(emit, process, [name, ...args]);
  } as typeof process.emit;
  try {
    return await import("node:sqlite");
  } finally {
    await new Promise<void>(resolve => setImmediate(resolve));
    process.emit = emit;
  }
}

const layout = "said-2";
export async function openIndex(home: string, load = sqlite) {
  const { DatabaseSync } = await load();
  const dir = join(home, "search");
  mkdirSync(dir, { recursive: true, mode: 0o700 });
  chmodSync(dir, 0o700);
  const path = indexPath(home);
  const open = () => {
    closeSync(openSync(path, "a", 0o600));
    chmodSync(path, 0o600);
    return new DatabaseSync(path);
  };
  let db = open();
  try {
    db.exec("CREATE TABLE IF NOT EXISTS meta(key TEXT PRIMARY KEY, value TEXT NOT NULL)");
    if (db.prepare("SELECT value FROM meta WHERE key='layout'").get()?.value !== layout) {
      db.close();
      for (const suffix of ["", "-wal", "-shm"]) rmSync(path + suffix, { force: true });
      db = open();
      db.exec(`
        BEGIN;
        CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);
        INSERT INTO meta VALUES ('layout','${layout}');
        CREATE TABLE thread(id INTEGER PRIMARY KEY, key TEXT UNIQUE NOT NULL,
          backfill INTEGER NOT NULL DEFAULT 0, cursor TEXT, journal TEXT);
        CREATE TABLE item(id INTEGER PRIMARY KEY, thread INTEGER NOT NULL REFERENCES thread(id) ON DELETE CASCADE,
          key TEXT NOT NULL, kind INTEGER NOT NULL, at INTEGER NOT NULL, text TEXT NOT NULL, turn TEXT, UNIQUE(thread,key));
        CREATE INDEX received_turn ON item(thread, turn) WHERE turn IS NOT NULL;
        CREATE VIRTUAL TABLE said USING fts5(text, content='item', content_rowid='id',
          tokenize='unicode61 remove_diacritics 2');
        CREATE TRIGGER add_item AFTER INSERT ON item BEGIN
          INSERT INTO said(rowid,text) VALUES(new.id,new.text);
        END;
        CREATE TRIGGER drop_item AFTER DELETE ON item BEGIN
          INSERT INTO said(said,rowid,text) VALUES('delete',old.id,old.text);
        END;
        COMMIT;
      `);
    }
    db.exec("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA foreign_keys=ON");
    db.prepare("SELECT rowid FROM said WHERE said MATCH 'probe' LIMIT 1").get();
    return new IndexStore(db);
  } catch (error) {
    try { db.close(); } catch { /* already closed */ }
    throw error;
  }
}

export class IndexStore {
  private readonly echo;
  private readonly insert;
  private readonly existing;
  private readonly remove;
  private readonly register;
  private readonly lookup;
  private readonly advance;
  constructor(readonly db: DatabaseSync) {
    this.echo = db.prepare("SELECT text FROM item WHERE thread=? AND kind=? AND turn=?");
    this.register = db.prepare("INSERT OR IGNORE INTO thread(key) VALUES(?)");
    this.lookup = db.prepare("SELECT id,backfill,cursor,journal FROM thread WHERE key=?");
    this.advance = db.prepare("UPDATE thread SET backfill=max(backfill,?), cursor=?, journal=coalesce(?,journal) WHERE id=?");
    this.existing = db.prepare("SELECT id,text,kind FROM item WHERE thread=? AND key=?");
    this.remove = db.prepare("DELETE FROM item WHERE id=?");
    this.insert = db.prepare("INSERT INTO item VALUES(?,?,?,?,?,?,?) ON CONFLICT(id) DO NOTHING");
  }

  /** Native history newer than the index by more than this is read again (see `reopen`). */
  static readonly NATIVE_SLACK_MS = 10_000;

  /**
   * The harness says the thread changed at `at`. When its history was complete but the newest
   * indexed item is older than that by more than NATIVE_SLACK_MS, messages were added where
   * hirdd did not see them (while it was stopped, or in an external conversation), so the full
   * native read starts again. HIRD's own turns are indexed live and stay within the slack.
   */
  reopen(thread: string, at: number): boolean {
    const state = this.state(thread);
    if (!state || state.backfill < 3) return false;
    const newest = this.db.prepare("SELECT max(at) at FROM item WHERE thread=?").get(BigInt(state.id))?.at as number | null;
    if (newest != null && newest + IndexStore.NATIVE_SLACK_MS >= at) return false;
    this.db.prepare("UPDATE thread SET backfill=2, cursor=NULL WHERE id=?").run(BigInt(state.id));
    return true;
  }

  state(thread: string) {
    return this.lookup.get(thread) as { id: number; backfill: number; cursor: string | null; journal: string | null } | undefined;
  }

  write(batches: Batch[], deleted: string[] = []) {
    this.db.exec("BEGIN");
    try {
      for (const { thread, rows, stage, cursor, journal } of batches) {
        this.register.run(thread);
        const state = this.state(thread)!;
        const id = BigInt(state.id);
        for (const row of rows) {
          // The authoritative meshReceived row carries the original text and
          // attribution. Suppress its native prompt echo even when ids differ.
          if (row.kind === "user" && row.turn && this.echo.all(id, kinds.indexOf("agentToAgent"), row.turn)
              .some(m => row.text.includes(m.text as string))) continue;
          const kind = kinds.indexOf(row.kind);
          const old = this.existing.get(id, row.key);
          // Native history can repeat a journal item or a summary. Journal wins.
          if (old && ((stage !== undefined && stage >= 1 && !journal) || (old.text === row.text && old.kind === kind))) continue;
          if (old) this.remove.run(BigInt(old.id as number));
          if (!row.text) continue;
          const at = Math.trunc(row.at);
          let rid = BigInt(at) * 1024n;
          while (!this.insert.run(rid, id, row.key, kind, at, row.text, row.kind === "agentToAgent" ? row.turn ?? null : null).changes) rid++;
        }
        if (stage !== undefined) this.advance.run(stage, journal ? state.cursor : cursor ?? null, journal ?? null, id);
      }
      for (const thread of deleted) this.db.prepare("DELETE FROM thread WHERE key=?").run(thread);
      this.db.exec("COMMIT");
    } catch (error) {
      this.db.exec("ROLLBACK");
      throw error;
    }
  }
}
