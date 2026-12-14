// The snapshot outline never carries the value of a password, one-time-code or card field.
import { test } from "node:test";
import assert from "node:assert/strict";
import { SNAPSHOT_JS } from "../src/browser/page-scripts.js";

type Attrs = Record<string, string>;
class El {
  nodeType = 1;
  childNodes: El[] = [];
  hidden = false;
  disabled = false;
  labels: unknown[] = [];
  isContentEditable = false;
  type?: string;
  value?: string;
  constructor(public tagName: string, private attrs: Attrs = {}, init: Partial<El> = {}) { Object.assign(this, init); }
  getAttribute(n: string) { return this.attrs[n] ?? null; }
  hasAttribute(n: string) { return n in this.attrs; }
}

function outline(fields: El[]): string {
  const body = new El("BODY");
  body.childNodes = fields;
  const document = { title: "t", body, getElementById: () => null };
  const run = new Function("document", "location", "getComputedStyle", `return (${SNAPSHOT_JS})()`);
  return run(document, { href: "http://localhost/" }, () => ({ display: "block", visibility: "visible" }));
}

test("password, one-time-code and card fields show whether they are filled, not their value", () => {
  const tree = outline([
    new El("INPUT", { "aria-label": "user" }, { type: "text", value: "alice" }),
    new El("INPUT", { "aria-label": "pw" }, { type: "password", value: "hunter2" }),
    new El("INPUT", { "aria-label": "pw2" }, { type: "password", value: "" }),
    new El("INPUT", { "aria-label": "shown", autocomplete: "current-password" }, { type: "text", value: "s3cret-shown" }),
    new El("INPUT", { "aria-label": "otp", autocomplete: "one-time-code" }, { type: "text", value: "123456" }),
    new El("INPUT", { "aria-label": "card", autocomplete: "section-a billing CC-Number" }, { type: "text", value: "4111111111111111" }),
    new El("INPUT", { "aria-label": "cvc", autocomplete: "cc-csc" }, { type: "text", value: "999" }),
  ]);
  for (const secret of ["hunter2", "s3cret-shown", "123456", "4111111111111111", "999"]) {
    assert.ok(!tree.includes(secret), `${secret} leaked:\n${tree}`);
  }
  assert.match(tree, /textbox "user" value="alice"/);
  assert.match(tree, /textbox "pw" sensitive filled/);
  assert.match(tree, /textbox "pw2" sensitive empty/);
  assert.match(tree, /textbox "otp" sensitive filled/);
  assert.match(tree, /textbox "card" sensitive filled/);
});
