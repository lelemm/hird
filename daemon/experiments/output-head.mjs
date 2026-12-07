// On-demand benchmark for the large tool-output preview, no files or harnesses.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";
const mode = process.argv[2];
assert.ok(mode === "legacy" || mode === "current");
const { utf8Head, OUTPUT_HEAD_BYTES } = await import(pathToFileURL(path.resolve("daemon/dist/test-build/src/session/items.js")));
const src = "fixture".repeat(Math.floor(128 * 1024 * 1024 / 7));
// Flatten before the measured operation, as if parsed from a provider message.
const text = Buffer.from(src).toString();
global.gc?.();
let resetHwm = false;
try { fs.writeFileSync("/proc/self/clear_refs", "5"); resetHwm = true; } catch {}
const before = process.memoryUsage(), cpu = process.cpuUsage(), start = performance.now();
const legacy = () => {
  const buf = Buffer.from(text, "utf8");
  let end = OUTPUT_HEAD_BYTES;
  while (end > 0 && (buf[end] & 0xc0) === 0x80) end--;
  return buf.subarray(0, end).toString("utf8");
};
const head = mode === "legacy" ? legacy() : utf8Head(text, OUTPUT_HEAD_BYTES);
const elapsedMs = performance.now() - start;
const used = process.cpuUsage(cpu);
const peakRssKiB = resetHwm ? Number(fs.readFileSync("/proc/self/status", "utf8").match(/^VmHWM:\s+(\d+)/m)?.[1]) : process.resourceUsage().maxRSS;
assert.equal(head, text.slice(0, OUTPUT_HEAD_BYTES));
console.log(JSON.stringify({ mode, inputBytes: text.length, outputBytes: head.length, wallMs: elapsedMs, cpuMs: (used.user + used.system) / 1000,
  startRssKiB: Math.round(before.rss / 1024), peakRssKiB, resetHwm }));
