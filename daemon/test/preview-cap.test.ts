// P619: a thread summary's preview is bounded at the source.
import { test } from "node:test";
import assert from "node:assert/strict";
import { PREVIEW_MAX_CHARS, capPreview } from "../src/session/core.js";

test("a short preview is kept as it is", () => {
  assert.equal(capPreview("Fix the build"), "Fix the build");
  assert.equal(capPreview(""), "");
});

test("a long preview is cut to the cap, in characters, never splitting one", () => {
  const long = "x".repeat(16_755);
  assert.equal(capPreview(long).length, PREVIEW_MAX_CHARS);
  const emoji = "😀".repeat(PREVIEW_MAX_CHARS + 5);
  const cut = capPreview(emoji);
  assert.equal(Array.from(cut).length, PREVIEW_MAX_CHARS);
  assert.ok(!/[\uD800-\uDBFF]$/u.test(cut), "no lone surrogate at the end");
  // Exactly at the cap in code points, though longer in UTF-16 units: unchanged.
  const atCap = "😀".repeat(PREVIEW_MAX_CHARS);
  assert.equal(capPreview(atCap), atCap);
});
