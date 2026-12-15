// On-demand probe: a client catching up a long uncompacted journal from seq 0 (thread/subscribe),
// or reading the whole thread (thread/read). In-process daemon with the fake provider, temporary home.
//   node experiments/scale-replay.mjs <compiled test tree> [items=2000] [deltas=20] [subscribe|read]
import fs from "node:fs"; import os from "node:os"; import path from "node:path"; import { pathToFileURL } from "node:url";
const [compiled, itemsS = "2000", deltasS = "20", mode = "subscribe"] = process.argv.slice(2);
const { startDaemon, TestClient, startThread, waitTurnDone } = await import(pathToFileURL(path.join(compiled, "test/helpers.js")).href);
const { threadDirName } = await import(pathToFileURL(path.join(compiled, "src/session/thread.js")).href);
const items = Number(itemsS), deltas = Number(deltasS);
const home = fs.mkdtempSync(path.join(process.env.EXP_TMP ?? os.tmpdir(), "rp-"));
let daemon = await startDaemon(home, {});
let c = await TestClient.connect(daemon.socketPath);
await c.initialize("c_bench", "bench-host");
const { threadId: id, turnId } = await startThread(c, "hello");
await c.request("thread/subscribe", { threadId: id, epoch: 1, afterSeq: 0 });
await waitTurnDone(c, id, turnId);
await c.close(); await daemon.stop("seed");
const jdir = path.join(home, "threads", threadDirName(id), "journal");
const meta = JSON.parse(fs.readFileSync(path.join(jdir, "meta.json"), "utf8"));
let seq = meta.headSeq; const lines = [];
const at = new Date(0).toISOString();
const push = (event) => lines.push(JSON.stringify({ seq: ++seq, event }));
push({ type: "turnStarted", turnId: "tb", origin: "user", at });
for (let i = 0; i < items; i++) {
  const item = { kind: "agentMessage", id: "m" + i, turnId: "tb", status: "inProgress", text: "" };
  push({ type: "itemStarted", item });
  for (let d = 0; d < deltas; d++) push({ type: "itemDelta", itemId: item.id, field: "text", delta: "word ".repeat(10) });
  push({ type: "itemCompleted", item: { ...item, status: "completed", text: "word ".repeat(10 * deltas) } });
}
push({ type: "turnCompleted", turnId: "tb", status: "completed", at });
const events = path.join(jdir, "events.jsonl");
fs.appendFileSync(events, lines.join("\n") + "\n");
meta.headSeq = seq; delete meta.sealedInodes;
fs.writeFileSync(path.join(jdir, "meta.json"), JSON.stringify(meta) + "\n");
daemon = await startDaemon(home, {});
c = await TestClient.connect(daemon.socketPath);
await c.initialize("c_bench", "bench-host");
const epoch = (await c.request("thread/subscribe", { threadId: id })).epoch;
await c.request("thread/unsubscribe", { threadId: id });
c.notifications.length = 0;
const t0 = performance.now(); const c0 = process.cpuUsage();
let out = {};
if (mode === "subscribe") {
  const r = await c.request("thread/subscribe", { threadId: id, epoch, afterSeq: 0 });
  if (r.mode !== "replay") throw new Error("not a replay: " + JSON.stringify(r).slice(0, 300));
  let last = 0, count = 0;
  await new Promise((resolve, reject) => {
    const tick = () => {
      const ev = c.notifications;
      for (; count < ev.length; count++) { const n = ev[count]; if (n.method === "thread/event" && n.params.threadId === id) last = Math.max(last, n.params.event.throughSeq ?? n.params.seq); }
      if (last >= seq) resolve(); else setTimeout(tick, 1);
    };
    tick();
  });
  out = { events: c.notifications.filter(n => n.method === "thread/event").length };
} else {
  let cursor = null, pages = 0, n = 0;
  for (;;) { const p = await c.request("thread/read", { threadId: id, cursor }); pages++; n += p.items.length; cursor = p.cursor; if (!cursor) break; }
  out = { pages, items: n };
}
const ms = performance.now() - t0; const cpu = process.cpuUsage(c0);
console.log(JSON.stringify({ mode, items, deltas, entries: seq, ...out, ms: +ms.toFixed(1), cpuMs: +((cpu.user + cpu.system) / 1000).toFixed(1) }));
await c.close(); await daemon.stop("bench"); fs.rmSync(home, { recursive: true, force: true });
