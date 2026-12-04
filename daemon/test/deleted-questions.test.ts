import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as path from "node:path";
import { test } from "node:test";
import { DeletedQuestions } from "../src/session/deleted-questions.js";
import type { HarnessProvider } from "../src/providers/types.js";
import { tmpHome } from "./helpers.js";

test("a reopened deleted question retains its uncertain offer without repeating the effect", async (t) => {
  const home = tmpHome();
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const source = { instance: "provider", store: "store", native: "deleted", requestId: "native-request" };
  const question = { questions: [{ id: "access", text: "What is the access token?", secret: true }] };
  const first = new DeletedQuestions(home, () => {});
  first.observe(source, question);
  const { requestId } = first.pending()[0]!;
  const raw = { requestKind: "dialog", action: "answer", values: { q0: "private-answer" } };
  let acknowledge!: () => void;
  const hold = new Promise<void>(resolve => { acknowledge = resolve; });
  let sends = 0;
  const provider = {
    hasPendingRequest: () => true,
    respond: async () => { sends++; await hold; },
  } as unknown as HarnessProvider;
  const offered = first.respond(requestId, raw, () => provider);
  try {
    assert.equal(sends, 1);
    const file = path.join(home, "deleted-questions", `${requestId}.json`);
    const saved = fs.readFileSync(file, "utf8");
    assert.equal(JSON.parse(saved).phase, "offered");
    assert.ok(!saved.includes("private-answer"));
    first.close();
    const recovered = new DeletedQuestions(home, () => {});
    recovered.observe(source, question);
    assert.equal(recovered.pending()[0]?.requestId, requestId);
    assert.match(JSON.stringify(recovered.pending()[0]), /could not confirm delivery/);
    await assert.rejects(recovered.respond(requestId, raw, () => provider));
    await recovered.respond(requestId, { requestKind: "dialog", cancelled: true }, () => provider);
    assert.equal(sends, 1);
    assert.deepEqual(recovered.pending(), []);
    const settled = new DeletedQuestions(home, () => {});
    settled.observe(source, question);
    assert.deepEqual(settled.pending(), []);
  } finally {
    acknowledge();
    await offered;
  }
});
