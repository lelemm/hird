// Canonical JSON is written for every message to the hub. The faster encoder must give the same
// bytes as the straightforward one it replaced (kept here as the reference), surrogates included.

import { test } from "node:test";
import assert from "node:assert/strict";
import { canonical, wellFormed } from "../src/protocol/json.js";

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

// ── canonical ───────────────────────────────────────────────────────────────────────────────

function referenceCompare(a: string, b: string): number {
  const ia = a[Symbol.iterator]();
  const ib = b[Symbol.iterator]();
  for (;;) {
    const x = ia.next();
    const y = ib.next();
    if (x.done) return y.done ? 0 : -1;
    if (y.done) return 1;
    const cx = x.value.codePointAt(0)!;
    const cy = y.value.codePointAt(0)!;
    if (cx !== cy) return cx < cy ? -1 : 1;
  }
}

function referenceCanonical(value: unknown): string {
  if (value === null || value === undefined) return "null";
  switch (typeof value) {
    case "string": return JSON.stringify(wellFormed(value));
    case "number": return Number.isFinite(value) ? JSON.stringify(value) : "null";
    case "boolean": return value ? "true" : "false";
    case "bigint": return value.toString();
    case "object": {
      if (Array.isArray(value)) return `[${value.map((v) => (v === undefined || typeof v === "function" ? "null" : referenceCanonical(v))).join(",")}]`;
      const maybe = value as { toJSON?: () => unknown };
      if (typeof maybe.toJSON === "function") return referenceCanonical(maybe.toJSON());
      const keys = Object.keys(value).filter((k) => {
        const v = (value as Record<string, unknown>)[k];
        return v !== undefined && typeof v !== "function";
      }).sort(referenceCompare);
      return `{${keys.map((k) => `${JSON.stringify(wellFormed(k))}:${referenceCanonical((value as Record<string, unknown>)[k])}`).join(",")}}`;
    }
    default: return "null";
  }
}

const UNITS = ["a", "b", "z", "A", "_", "é", "ÿ", "퟿", "\ud800", "\udbff", "\udc00", "\udfff", "", "￿", "😀", "𐀀", "0", "10"];

function randomString(r: () => number, max = 4): string {
  let s = "";
  const n = Math.floor(r() * max);
  for (let i = 0; i < n; i++) s += UNITS[Math.floor(r() * UNITS.length)]!;
  return s;
}

function randomValue(r: () => number, depth: number): unknown {
  const pick = r();
  if (depth <= 0 || pick < 0.35) {
    const leaf = Math.floor(r() * 8);
    return [null, undefined, true, false, Math.floor(r() * 1000) - 500, r() * 10, NaN, randomString(r, 6)][leaf];
  }
  if (pick < 0.55) return Array.from({ length: Math.floor(r() * 4) }, () => randomValue(r, depth - 1));
  const out: Record<string, unknown> = {};
  const n = Math.floor(r() * 6);
  for (let i = 0; i < n; i++) out[randomString(r)] = randomValue(r, depth - 1);
  if (r() < 0.05) out.fn = () => 1;
  return out;
}

test("canonical JSON is byte-identical to the code-point sort it replaced, surrogates included", () => {
  const r = rng(7);
  for (let i = 0; i < 20000; i++) {
    const value = randomValue(r, 4);
    assert.equal(canonical(value), referenceCanonical(value));
  }
  const keys = UNITS.flatMap((a) => UNITS.map((b) => a + b));
  for (const a of keys) for (const b of keys) {
    assert.equal(canonical({ [a]: 1, [b]: 2 }), referenceCanonical({ [a]: 1, [b]: 2 }), `${JSON.stringify(a)} ${JSON.stringify(b)}`);
  }
});

