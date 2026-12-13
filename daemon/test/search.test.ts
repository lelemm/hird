import { test, type TestContext } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, rmSync, statSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { indexPath, openIndex } from "../src/search/store.js";
import { locator, search } from "../src/search/query.js";

function temp(t: TestContext) {
  const dir = mkdtempSync(join(tmpdir(), "said-"));
  t.after(() => rmSync(dir, { force: true, recursive: true }));
  return dir;
}

const row = (thread: string, text: string, at = 1700000000000, key = "first") =>
  ({ thread, rows: [{ key, text, at, kind: "agent" as const }] });

test("literal words, UTF-8 offsets, whole tokens, phrase locator and prefix", async t => {
  const store = await openIndex(temp(t));
  t.after(() => store.db.close());
  const { db } = store;
  store.write([row("a", "concatenate " + "🌱".repeat(100) + " ação cat NEAR catálogo " + "🌱".repeat(120))]);
  const [hit] = search(db, { query: '"cat"* -acao NEAR' }).hits;
  assert.ok(Buffer.byteLength(hit.snippet) <= 200);
  assert.ok(!hit.snippet.includes("�"));
  assert.deepEqual(hit.ranges!.map(r => Buffer.from(hit.snippet).toString("utf8", r.start, r.end)), ["ação", "cat", "NEAR"]);
  assert.equal(locator('"cat ação"').exec("concatenate ação cat? ACAO")?.[0], "cat? ACAO");
  assert.equal(search(db, { query: "cata*" }).hits.length, 0);
  assert.equal(search(db, { query: "cata", prefix: true }).hits.length, 1);
  assert.equal(search(db, { query: "catá cat", prefix: true }).hits.length, 0);
  assert.equal(search(db, { query: "con", prefix: true }).hits.length, 0);
  assert.equal(search(db, { query: "tenate" }).hits.length, 0);
  assert.equal(search(db, { query: "ação" }).hits.length, 1);
  assert.equal(search(db, { query: '" * -' }).hits.length, 0);
  assert.throws(() => search(db, { query: "á".repeat(129) }));
  search(db, { query: "á".repeat(128) });
});

test("row id order, BigInt cursor, page bounds, dedup, replacement and delete", async t => {
  const store = await openIndex(temp(t));
  t.after(() => store.db.close());
  const { db } = store;
  const now = Date.now();
  store.write([row("a", "apple newest", now), row("a", "apple older", now - 1, "second"),
    row("b", "apple next", now - 2), row("c", "apple last", now - 3)]);
  const first = search(db, { query: "apple", maxThreads: 2 });
  assert.deepEqual(first.hits.map(h => h.snippet), ["apple newest", "apple next"]);
  const next = search(db, { query: "apple", cursor: first.cursor });
  assert.deepEqual(next.hits.map(h => h.thread), ["c"]);
  assert.ok(next.complete);
  assert.throws(() => search(db, { query: "other", cursor: first.cursor }));
  assert.throws(() => search(db, { query: "apple", prefix: true, cursor: first.cursor }));
  assert.equal(search(db, { query: "apple", maxBytes: 6 }).hits[0].snippet, "apple ");
  assert.equal(search(db, { query: "apple", deadlineMs: 0 }).complete, false);
  store.write([row("a", "orange", now)], ["b"]);
  assert.deepEqual(search(db, { query: "apple" }).hits.map(h => h.snippet), ["apple older", "apple last"]);
  store.write(Array.from({ length: 22 }, (_, i) => row(String(i), "pear", now)));
  assert.equal(search(db, { query: "pear", maxThreads: 90 }).hits.length, 20);
  assert.equal(db.prepare("SELECT rowid FROM said WHERE said MATCH 'pear' AND rowid=?").get(BigInt(now) * 1024n + 5n)?.rowid, now * 1024 + 5);
});

test("private derived data is rebuilt on layout change", async t => {
  const home = temp(t);
  const store = await openIndex(home);
  if (process.platform !== "win32") {
    assert.equal(statSync(join(home, "search")).mode & 0o777, 0o700);
    assert.equal(statSync(indexPath(home)).mode & 0o777, 0o600);
  }
  store.write([row("gone", "lost")]);
  store.db.exec("UPDATE meta SET value='old'");
  store.db.close();
  const fresh = await openIndex(home);
  assert.equal(fresh.state("gone"), undefined);
  fresh.db.close();
});
