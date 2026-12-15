// On-demand probe: compaction (fold) of one journal of ITEMS agent messages, each streamed in
// DELTAS deltas. Standalone Journal, temporary directory, no daemon.
//   node experiments/scale-compact.mjs <compiled test tree> [items=2000] [deltas=20]
import fs from "node:fs"; import os from "node:os"; import path from "node:path"; import { pathToFileURL } from "node:url";
const [compiled, itemsS = "2000", deltasS = "20"] = process.argv.slice(2);
const { Journal, DEFAULT_JOURNAL_OPTIONS } = await import(pathToFileURL(path.join(compiled, "src/session/journal.js")).href);
const items = Number(itemsS), deltas = Number(deltasS);
const dir = fs.mkdtempSync(path.join(process.env.EXP_TMP ?? os.tmpdir(), "jc-"));
const j = Journal.open(path.join(dir, "j"), { ...DEFAULT_JOURNAL_OPTIONS, ceilingBytes: 1 << 30 }, true);
for (let i = 0; i < items; i++) {
  const item = { kind: "agentMessage", id: "m" + i, turnId: "t" + (i >> 3), status: "inProgress", text: "" };
  j.append({ type: "itemStarted", item });
  for (let d = 0; d < deltas; d++) j.append({ type: "itemDelta", itemId: item.id, field: "text", delta: "word ".repeat(10) });
  j.append({ type: "itemCompleted", item: { ...item, status: "completed", text: "word ".repeat(10 * deltas) } });
}
const before = j.entries().length;
const t = performance.now(); const c0 = process.cpuUsage();
const folded = j.compact();
const ms = performance.now() - t; const cpu = process.cpuUsage(c0);
console.log(JSON.stringify({ items, deltas, entries: before, folded, after: j.entries().length, ms: +ms.toFixed(1), cpuMs: +((cpu.user + cpu.system) / 1000).toFixed(1) }));
j.close(); fs.rmSync(dir, { recursive: true, force: true });
