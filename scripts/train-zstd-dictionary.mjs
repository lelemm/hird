#!/usr/bin/env node
// Builds the training corpus for the built-in zstd dictionary (P616, `zstd-d1`) and evaluates
// candidates. The dictionary ships in every build, so it must not carry anyone's data: every
// sample keeps the real message's shape (keys, nesting, protocol enum values, numbers) and
// replaces every other string — text, paths, titles, commands, ids, names — with neutral
// filler or random ids of the same form. The corpus itself is never committed; only the
// trained dictionary is (protocol/zstd/d1.dict). Inspect it with `strings` before committing.
//
//   node scripts/train-zstd-dictionary.mjs corpus <out-dir> [capture-dir]
//     Writes one sample per message: real journal events (~/.hird/threads/*/journal, read only)
//     as the target link and the attach link carry them, index rows (~/.hird/index.json) as
//     sync pages and index patches, and, when given, attach messages captured from a
//     remote_link run (one JSON message per file). Samples from every fifth thread go to
//     <out-dir>/test, the rest to <out-dir>/train.
//   zstd --train-cover -r <out-dir>/train --maxdict=65536 -o protocol/zstd/d1.dict
//   node scripts/train-zstd-dictionary.mjs eval <out-dir>/test <dict> [windowLog ...]
//     Replays the held-out samples as fresh connections (the first 64 KiB of each, as an
//     attach or reconnect would see them) and as one long stream, flushing per message.

import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import zlib from "node:zlib";

const home = path.join(os.homedir(), ".hird");

// Strings kept as they are: names the protocol itself defines (methods, enum values), read
// from the committed schema and generated constants, plus the hub's own attach methods.
function protocolWords() {
  const root = path.join(path.dirname(new URL(import.meta.url).pathname), "..");
  const words = new Set();
  const walk = (v) => {
    if (Array.isArray(v)) v.forEach(walk);
    else if (v && typeof v === "object") {
      for (const [k, x] of Object.entries(v)) {
        if ((k === "enum" && Array.isArray(x)) || k === "const") [x].flat().forEach((w) => typeof w === "string" && words.add(w));
        walk(x);
      }
    }
  };
  walk(JSON.parse(fs.readFileSync(path.join(root, "protocol/schema/v1.json"), "utf8")));
  const constants = fs.readFileSync(path.join(root, "daemon/src/protocol/generated/constants.ts"), "utf8");
  for (const m of constants.matchAll(/: "([a-zA-Z]+\/[a-zA-Z/]+)"/g)) words.add(m[1]);
  const attach = fs.readFileSync(path.join(root, "crates/hird-protocol/src/attach.rs"), "utf8");
  for (const m of attach.matchAll(/"(hub\/[a-zA-Z/]+)"/g)) words.add(m[1]);
  return words;
}

const FILLER = "the of and to a in is it that for on with as this was be at by not are from or have an they which one you had her all were there can more if what about when up out into time some could them see other than then now look only come its over think also back after use two how our work first well way even new want because any these give day most us".split(" ");

let fillerSeed = 1;
function filler(length) {
  let out = "";
  while (out.length < length) {
    fillerSeed = (fillerSeed * 1103515245 + 12345) >>> 0;
    out += (out ? " " : "") + FILLER[fillerSeed % FILLER.length];
  }
  return out.slice(0, length);
}

function randomHex(length) {
  let out = "";
  while (out.length < length) {
    fillerSeed = (fillerSeed * 1103515245 + 12345) >>> 0;
    out += fillerSeed.toString(16).padStart(8, "0");
  }
  return out.slice(0, length);
}

/** The same shape with nothing of the original but its keys, protocol words and numbers. */
function sanitize(value, words) {
  if (Array.isArray(value)) return value.map((v) => sanitize(v, words));
  if (value && typeof value === "object") {
    return Object.fromEntries(Object.entries(value).map(([k, v]) => [k, sanitize(v, words)]));
  }
  if (typeof value !== "string") return value;
  // Older journals carry the product's former name; the dictionary should learn the current one.
  value = value.replace(/^yaac(?=$|-)/, "hird");
  if (words.has(value) || value === "hird") return value;
  if (/^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(\.\d+)?Z$/.test(value)) return "2026-01-01T00:00:00Z".slice(0, value.length - 1) + "Z";
  // Ids keep their form — a short letter prefix such as `hird-`, `toolu_` or `m_`, dashes —
  // with every other character drawn anew.
  if (/^[a-z_]{0,8}[-_]?[0-9a-f-]{8,}$/i.test(value) || /^[a-zA-Z0-9_-]{16,}$/.test(value)) {
    const prefix = /^[a-zA-Z]{1,8}[-_]/.exec(value)?.[0] ?? "";
    return prefix + value.slice(prefix.length).replace(/[a-zA-Z0-9]/g, (c) => {
      const r = randomHex(2);
      return /[0-9]/.test(c) ? String(parseInt(r, 16) % 10) : /[a-f]/.test(c) ? r[0] : String.fromCharCode(103 + (parseInt(r, 16) % 20));
    });
  }
  // Free text: a short neutral stand-in, so the dictionary spends its room on structure.
  return filler(Math.min(value.length, 8));
}

/** Public technical prose for the text the dictionary sees: this repository's own docs. */
function docParagraphs() {
  const root = path.join(path.dirname(new URL(import.meta.url).pathname), "..");
  const dir = path.join(root, "docs");
  return fs.readdirSync(dir).filter((f) => f.endsWith(".md")).flatMap((f) =>
    fs.readFileSync(path.join(dir, f), "utf8").split(/\n\n+/).filter((p) => p.length > 80 && p.length < 4000));
}

function canonical(value) {
  if (Array.isArray(value)) return value.map(canonical);
  if (value && typeof value === "object") {
    return Object.fromEntries(Object.keys(value).sort().map((k) => [k, canonical(value[k])]));
  }
  return value;
}

function uuidish(seed) {
  const hex = (seed * 2654435761 >>> 0).toString(16).padStart(8, "0");
  return `hird-${hex}-${hex.slice(0, 4)}-8${hex.slice(1, 4)}-a${hex.slice(5, 8)}-${hex}${hex.slice(0, 4)}`;
}

function corpus(out, capture) {
  for (const sub of ["train", "test"]) fs.mkdirSync(path.join(out, sub), { recursive: true });
  const words = protocolWords();
  let n = 0;
  const write = (test, text) => {
    let clean;
    try { clean = JSON.stringify(canonical(sanitize(JSON.parse(text), words))); } catch { return; }
    fs.writeFileSync(path.join(out, test ? "test" : "train", `${String(n++).padStart(7, "0")}.json`), clean);
  };
  const threadsDir = path.join(home, "threads");
  const threads = fs.readdirSync(threadsDir)
    .map((id) => ({ id, file: path.join(threadsDir, id, "journal", "events.jsonl") }))
    .filter((t) => fs.existsSync(t.file))
    .sort((a, b) => fs.statSync(b.file).mtimeMs - fs.statSync(a.file).mtimeMs)
    .slice(0, 200);
  threads.forEach((t, i) => {
    const test = i % 5 === 0;
    const threadId = uuidish(i + 1);
    const target = `t${(i % 3).toString(16).padStart(25, "a")}`;
    const lines = fs.readFileSync(t.file, "utf8").split("\n").filter(Boolean).slice(-400);
    for (const line of lines) {
      let entry;
      try { entry = JSON.parse(line); } catch { continue; }
      const params = canonical({ epoch: 1, event: entry.event, seq: entry.seq, threadId });
      const text = JSON.stringify(params);
      if (text.length > 64 * 1024) continue;
      // Alternate the two links' shapes: the target link's notification, the attach link's.
      write(test, n % 2 === 0
        ? JSON.stringify({ method: "thread/event", params })
        : JSON.stringify({ method: "hub/notification", params: { method: "thread/event", params, target } }));
    }
  });
  const index = JSON.parse(fs.readFileSync(path.join(home, "index.json"), "utf8"));
  Object.values(index.entries ?? {}).slice(0, 600).forEach((entry, i) => {
    const summary = canonical(entry.summary);
    const test = i % 5 === 0;
    write(test, n % 2 === 0
      ? JSON.stringify({ id: 7 + i, result: { changed: [summary], full: false, more: true, token: `idx${i}:${entry.changeSeq}` } })
      : JSON.stringify({ method: "hub/index/patch", params: canonical({ hash: "f38d4ca492dd2edb", set: { state: summary.state ?? "idle", title: summary.title }, target: "tbe40bad239a82426984bbbd8", threadId: summary.id, token: `idx:${entry.changeSeq}` }) }));
  });
  // Agent text as it streams: public prose in the shapes that carry it.
  docParagraphs().forEach((text, i) => {
    const threadId = uuidish(10_000 + (i % 50));
    const event = i % 3 === 0
      ? { type: "itemDelta", itemId: `item-${i}`, field: "text", delta: text.slice(0, 200) }
      : { type: "itemCompleted", item: { id: `item-${i}`, kind: "agentMessage", status: "completed", text, turnId: uuidish(i) } };
    fs.writeFileSync(path.join(out, i % 5 === 0 ? "test" : "train", `${String(n++).padStart(7, "0")}.json`),
      JSON.stringify({ method: "thread/event", params: canonical({ epoch: 1, event, seq: i, threadId }) }));
  });
  if (capture) {
    for (const dir of ["up", "down"]) {
      const full = path.join(capture, dir);
      if (!fs.existsSync(full)) continue;
      fs.readdirSync(full).forEach((f, i) => write(i % 5 === 0, fs.readFileSync(path.join(full, f))));
    }
  }
  console.log(`${n} samples in ${out}`);
}

function evaluate(testDir, dictFile, windowLogs) {
  const dictionary = dictFile && dictFile !== "-" ? fs.readFileSync(dictFile) : null;
  const samples = fs.readdirSync(testDir).sort().map((f) => fs.readFileSync(path.join(testDir, f)));
  const C = zlib.constants;
  for (const windowLog of windowLogs.length ? windowLogs : [16, 17, 19]) {
    const params = { [C.ZSTD_c_compressionLevel]: 3, [C.ZSTD_c_windowLog]: windowLog, [C.ZSTD_c_checksumFlag]: 0 };
    // One long stream, a flush per message; and fresh starts of 64 KiB each.
    const stream = (list) => {
      const options = { params, ...(dictionary ? { dictionary } : {}) };
      let raw = 0;
      let wire = 0;
      // Synchronous per-message flushes: deflate-style framing cost is the same for every candidate.
      const handle = zlib.createZstdCompress(options);
      const parts = [];
      handle.on("data", (c) => parts.push(c));
      return new Promise((resolve) => {
        let i = 0;
        const next = () => {
          if (i === list.length) { resolve({ raw, wire: parts.reduce((a, c) => a + c.length, 0) + 5 * list.length }); return; }
          raw += list[i].length + 5;
          handle.write(list[i++]);
          handle.flush(C.ZSTD_e_flush, next);
        };
        next();
      });
    };
    const starts = (size, count) => {
      const out = [];
      for (let at = 0, chunk = [], len = 0; at < samples.length && out.length < count; at++) {
        if (samples[at].length > size) continue;
        chunk.push(samples[at]);
        len += samples[at].length;
        if (len >= size) { out.push(chunk); chunk = []; len = 0; }
      }
      return out;
    };
    const sum = (list) => list.reduce((a, r) => ({ raw: a.raw + r.raw, wire: a.wire + r.wire }), { raw: 0, wire: 0 });
    const pct = (r) => (100 * r.wire / r.raw).toFixed(2);
    Promise.all([stream(samples), Promise.all(starts(64 * 1024, 40).map(stream)), Promise.all(starts(4 * 1024, 200).map(stream))]).then(([whole, big, small]) => {
      console.log(`w${windowLog} dict=${dictionary ? dictionary.length : 0}: stream ${pct(whole)} %, fresh 64 KiB starts ${pct(sum(big))} %, fresh 4 KiB starts ${pct(sum(small))} %`);
    });
  }
}

const [mode, ...rest] = process.argv.slice(2);
if (mode === "corpus") corpus(rest[0], rest[1]);
else if (mode === "eval") evaluate(rest[0], rest[1], rest.slice(2).map(Number));
else {
  console.error("usage: train-zstd-dictionary.mjs corpus <out-dir> [capture-dir] | eval <test-dir> <dict|-> [windowLog ...]");
  process.exit(2);
}
