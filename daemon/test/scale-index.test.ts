// A paged thread/sync must list the changes after a token in change order, as filtering and
// sorting every thread on each page (the replaced algorithm, modelled here) did.

import { test } from "node:test";
import assert from "node:assert/strict";
import * as fs from "node:fs";
import { ThreadIndex } from "../src/session/thread-index.js";
import type { ThreadSummary } from "../src/protocol/generated/types.js";
import { tmpHome } from "./helpers.js";

function rng(seed: number): () => number {
  let s = seed >>> 0;
  return () => {
    s = (s + 0x6d2b79f5) >>> 0;
    let t = s;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

// ── Thread index paging ──────────────────────────────────────────────────────────────────

function summary(id: string, title: string): ThreadSummary {
  return { id, instance: "pi_fake", kind: "fake", native: id, title, cwd: "/w", createdAt: "2026-01-01T00:00:00Z",
    updatedAt: "2026-01-01T00:00:00Z", state: "idle", originKind: "hird", control: "free", controlHolder: null } as unknown as ThreadSummary;
}

test("paged thread/sync lists changes in change order, after upserts and removals", (t) => {
  const home = tmpHome();
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const index = new ThreadIndex(home);
  const r = rng(11);
  const changeSeq = new Map<string, number>();
  let counter = 0;
  const render = (s: ThreadSummary) => s;
  const follow = (token: string | undefined, maxBytes: number) => {
    const ids: string[] = [];
    const removed: string[] = [];
    let full = false;
    for (let page = 0; ; page++) {
      const result = index.sync(token, maxBytes, render);
      if (page === 0) full = result.full ?? false;
      ids.push(...(result.changed ?? []).map((s) => s.id));
      removed.push(...(result.removed ?? []));
      token = result.token;
      if (!result.more) return { ids, removed, token, full };
    }
  };
  const tokens: Array<{ token: string; at: number }> = [];
  for (let round = 0; round < 40; round++) {
    for (let i = 0; i < 60; i++) {
      const id = `thr${Math.floor(r() * 150)}`;
      if (r() < 0.1) {
        if (index.remove(id)) { counter++; changeSeq.delete(id); }
      } else if (index.upsert(summary(id, `title ${Math.floor(r() * 4)}`), {})) {
        counter++;
        changeSeq.set(id, counter);
      }
    }
    tokens.push({ token: index.token, at: counter });
    const expected = (from: number) => [...changeSeq].filter(([, seq]) => seq > from).sort((a, b) => a[1] - b[1]).map(([id]) => id);
    const fresh = follow(undefined, 1024);
    assert.ok(fresh.full);
    assert.deepEqual(fresh.ids, expected(0));
    const { token, at } = tokens[Math.floor(r() * tokens.length)]!;
    const incremental = follow(token, 1024);
    assert.equal(incremental.full, false);
    assert.deepEqual(incremental.ids, expected(at));
    for (const id of incremental.removed) assert.ok(!changeSeq.has(id) || changeSeq.get(id)! > at);
  }
});
