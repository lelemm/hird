// Folding a journal (compaction, a catching-up client) asks for an item's state at a position.
// The walk from the item's last snapshot must give what the full scan from the head (kept here
// as the reference) gives, on seeded random journals.

import { test } from "node:test";
import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as path from "node:path";
import { Journal, DEFAULT_JOURNAL_OPTIONS, type JournalEntry } from "../src/session/journal.js";
import { applyDelta, clone, eventItemId } from "../src/session/items.js";
import type { Item, ThreadEvent } from "../src/protocol/generated/types.js";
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

// ── Journal: itemStateAt and folds ─────────────────────────────────────────────────────────

function referenceItemStateAt(entries: readonly JournalEntry[], itemId: string, seq: number): Item | null {
  let state: Item | null = null;
  for (const e of entries) {
    if (e.seq > seq) break;
    if (eventItemId(e.event) !== itemId) continue;
    const ev = e.event as unknown as Record<string, unknown>;
    if (ev.item) state = clone(ev.item as Item);
    else if (e.event.type === "itemDelta" && state) applyDelta(state, e.event.field, e.event.delta);
    else if (e.event.type === "requestChanged" && state) {
      const s = state as unknown as Record<string, unknown>;
      s.state = ev.state;
      if (ev.dismissible !== undefined) s.dismissible = ev.dismissible;
      else if (ev.state !== "pending") delete s.dismissible;
      if (ev.dismissStopsTurn !== undefined) s.dismissStopsTurn = ev.dismissStopsTurn;
      else if (ev.state !== "pending") delete s.dismissStopsTurn;
      if (ev.state === "dismissed") s.status = "completed";
      if (ev.resolution !== undefined) s.resolution = ev.resolution;
      else delete s.resolution;
    }
  }
  return state;
}

/** Interleaved items: starts, deltas, snapshots, completions, and deltas with no start. */
function randomJournal(journal: Journal, r: () => number, steps: number): string[] {
  const ids: string[] = [];
  const open = new Map<string, Extract<Item, { kind: "agentMessage" }>>();
  for (let i = 0; i < steps; i++) {
    const roll = r();
    if (roll < 0.15 || open.size === 0) {
      const id = `m${ids.length}`;
      ids.push(id);
      const item = { kind: "agentMessage" as const, id, turnId: "t", status: "inProgress" as const, text: "" };
      open.set(id, item);
      journal.append({ type: "itemStarted", item });
    } else if (roll < 0.2) {
      // A delta whose item the journal never saw (trimmed or lost start).
      journal.append({ type: "itemDelta", itemId: `orphan${i % 3}`, field: "text", delta: "o" });
    } else {
      const id = [...open.keys()][Math.floor(r() * open.size)]!;
      const item = open.get(id)!;
      const kind = r();
      if (kind < 0.75) {
        journal.append({ type: "itemDelta", itemId: id, field: "text", delta: randomText(r) || "x" });
      } else if (kind < 0.85) {
        journal.append({ type: "itemUpdated", item: { ...item, text: `snapshot ${i}` } });
      } else {
        open.delete(id);
        journal.append({ type: "itemCompleted", item: { ...item, status: "completed", text: `final ${i}` } });
      }
    }
    if (r() < 0.03) journal.append({ type: "turnStarted", turnId: `t${i}`, origin: "user", at: "2026-01-01T00:00:00Z" } as ThreadEvent);
  }
  return [...ids, "orphan0", "orphan1", "orphan2", "absent"];
}

test("itemStateAt walks from the item's last snapshot and gives the full-scan result", (t) => {
  const dir = tmpHome();
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  for (const seed of [1, 2, 3, 4]) {
    const journal = Journal.open(path.join(dir, `j${seed}`), { ...DEFAULT_JOURNAL_OPTIONS, ceilingBytes: 1 << 30 }, true);
    const ids = randomJournal(journal, rng(seed), 600);
    const entries = journal.entries();
    for (const id of ids) {
      for (let seq = 0; seq <= journal.headSeq + 1; seq += 1 + (seq % 5)) {
        assert.deepEqual(journal.itemStateAt(id, seq), referenceItemStateAt(entries, id, seq), `${id} at ${seq} (seed ${seed})`);
      }
    }
    // A fold replaces each completed item's runs with the state the full scan computes.
    const before = [...entries];
    const folded = journal.compact();
    assert.ok(folded > 0);
    for (const entry of journal.entries()) {
      if (entry.through === undefined) continue;
      assert.equal(entry.event.type, "itemUpdated");
      const item = (entry.event as Extract<ThreadEvent, { type: "itemUpdated" }>).item;
      assert.deepEqual(item, referenceItemStateAt(before, item.id, entry.through));
    }
    for (const id of ids) {
      assert.deepEqual(journal.itemStateAt(id, journal.headSeq), referenceItemStateAt(before, id, journal.headSeq), `${id} after compaction`);
    }
    journal.close();
  }
});


function randomText(r: () => number): string {
  return "abcdefgh".slice(0, Math.floor(r() * 4));
}
