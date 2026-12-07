import assert from "node:assert/strict";
import { test } from "node:test";
import { utf8Head } from "../src/session/items.js";

function legacy(text: string, max: number) {
  const b = Buffer.from(text, "utf8");
  if (b.length <= max) return text;
  let end = max;
  while (end > 0 && (b[end]! & 0xc0) === 0x80) end--;
  return b.subarray(0, end).toString("utf8");
}

test("bounded UTF-8 head preserves all old byte boundaries, including lone surrogates", () => {
  const samples = ["", "ascii", "á漢🙂🧪", "a\ud800b\udc00c", "\ud83d\ude00\ud800", "\r\n"];
  for (const prefix of samples) for (const suffix of samples) {
    const text = prefix + suffix;
    for (let max = 0; max <= Buffer.byteLength(text) + 2; max++) {
      assert.equal(utf8Head(text, max), legacy(text, max), JSON.stringify({ text, max }));
    }
  }
  const large = "漢🙂abcdef".repeat(100000);
  assert.equal(utf8Head(large, 16384), legacy(large, 16384));
});
