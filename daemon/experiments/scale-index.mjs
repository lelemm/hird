// On-demand probe: a full paged thread/sync of N threads from a standalone ThreadIndex.
//   node experiments/scale-index.mjs <compiled test tree> [threads=5000]
import fs from "node:fs"; import os from "node:os"; import path from "node:path"; import { pathToFileURL } from "node:url";
const [compiled, nS = "5000"] = process.argv.slice(2);
const { ThreadIndex } = await import(pathToFileURL(path.join(compiled, "src/session/thread-index.js")).href);
const n = Number(nS);
const home = fs.mkdtempSync(path.join(process.env.EXP_TMP ?? os.tmpdir(), "ix-"));
const ix = new ThreadIndex(home);
const at = new Date(0).toISOString();
for (let i = 0; i < n; i++) ix.upsert({ id: "thr_" + i.toString(36).padStart(8, "0"), instance: "pi_fake", kind: "fake", native: "n" + i, title: "Thread number " + i + " about something long enough", cwd: "/home/user/projects/p" + (i % 40), createdAt: at, updatedAt: at, state: "idle", preview: "x".repeat(120), model: "m", originKind: "hird", control: "free", controlHolder: null }, {});
const render = (s) => ({ ...s, control: "free", controlHolder: null });
const t = performance.now(); const c0 = process.cpuUsage();
let token, pages = 0, rows = 0;
for (;;) { const r = ix.sync(token, null, render); pages++; rows += r.changed.length; token = r.token; if (!r.more) break; }
const ms = performance.now() - t; const cpu = process.cpuUsage(c0);
console.log(JSON.stringify({ n, pages, rows, ms: +ms.toFixed(1), cpuMs: +((cpu.user + cpu.system) / 1000).toFixed(1) }));
fs.rmSync(home, { recursive: true, force: true });
