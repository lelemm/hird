import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as path from "node:path";
import { test } from "node:test";
import { DeletedQuestions } from "../src/session/deleted-questions.js";
import type { HarnessProvider, RaisedRequest } from "../src/providers/types.js";
import { tmpHome, until } from "./helpers.js";

test("a reopened deleted question retains its uncertain offer without repeating the effect", async (t) => {
  const home = tmpHome();
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const source = { instance: "provider", store: "store", native: "deleted", requestId: "native-request" };
  const question: RaisedRequest = { requestKind: "question", questions: [{ id: "access", text: "What is the access token?", secret: true }] };
  const first = new DeletedQuestions(home, () => {});
  await first.observe(source, question);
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
    await until(() => sends === 1);
    const file = path.join(home, "deleted-questions", `${requestId}.json`);
    const saved = fs.readFileSync(file, "utf8");
    assert.equal(JSON.parse(saved).phase, "offered");
    assert.ok(!saved.includes("private-answer"));
    first.close();
    const recovered = new DeletedQuestions(home, () => {});
    await recovered.observe(source, question);
    assert.equal(recovered.pending()[0]?.requestId, requestId);
    assert.match(JSON.stringify(recovered.pending()[0]), /could not confirm delivery/);
    await assert.rejects(recovered.respond(requestId, raw, () => provider));
    await recovered.respond(requestId, { requestKind: "dialog", cancelled: true }, () => provider);
    assert.equal(sends, 1);
    assert.deepEqual(recovered.pending(), []);
    const settled = new DeletedQuestions(home, () => {});
    await settled.observe(source, question);
    assert.deepEqual(settled.pending(), []);
  } finally {
    acknowledge();
    await offered;
  }
});


test("a deleted request survives primary storage failure and opens from its durable recovery copy", async (t) => {
  const home = tmpHome();
  const first = new DeletedQuestions(home, () => {});
  t.after(() => { first.close(); fs.rmSync(home, { recursive: true, force: true }); });
  const primary = path.join(home, "deleted-questions");
  fs.writeFileSync(primary, "fixture: primary directory unavailable");
  const source = { instance: "provider", store: "store", native: "deleted", requestId: "pending" };
  await first.observe(source, { requestKind: "question", questions: [{ id: "q", text: "Where next?" }] });
  const { requestId } = first.pending()[0]!;
  const saved = path.join(home, "deleted-question-recovery", `${requestId}.json`);
  assert.equal(JSON.parse(fs.readFileSync(saved, "utf8")).request.questions[0].text, "Where next?");
  first.close();
  const recovered = new DeletedQuestions(home, () => {});
  try {
    assert.equal(recovered.pending()[0]?.requestId, requestId);
    let effects = 0;
    const response = { requestKind: "dialog", action: "answer", values: { q0: "Continue here" } };
    const provider = {
      hasPendingRequest: () => true,
      respond: async () => {
        effects++;
        assert.equal(JSON.parse(fs.readFileSync(saved, "utf8")).phase, "offered");
      },
    } as unknown as HarnessProvider;
    await recovered.respond(requestId, response, () => provider);
    assert.equal(effects, 1);
    recovered.close();

    const afterOffer = new DeletedQuestions(home, () => {});
    try {
      assert.match(JSON.stringify(afterOffer.pending()[0]), /could not confirm delivery/);
      await assert.rejects(afterOffer.respond(requestId, response, () => provider));
      await afterOffer.respond(requestId, { requestKind: "dialog", cancelled: true }, () => undefined);
      assert.equal(effects, 1);
      assert.equal(JSON.parse(fs.readFileSync(saved, "utf8")).phase, "dismissed");
    } finally { afterOffer.close(); }
  } finally { recovered.close(); }
  const logs: string[] = [];
  const settled = new DeletedQuestions(home, () => {}, line => logs.push(line));
  try {
    assert.deepEqual(settled.pending(), []);
    fs.unlinkSync(primary);
    await until(() => logs.some(line => line.includes("storage recovered")));
    await settled.observe({ ...source, requestId: "new" }, { requestKind: "question", questions: [{ id: "q", text: "Another question" }] });
    assert.ok(fs.existsSync(primary));
  } finally { settled.close(); }
});

test("a deleted request waiting for both stores is published only after local storage recovers", async (t) => {
  const home = tmpHome();
  const published: string[] = [];
  const requests = new DeletedQuestions(home, item => published.push(item.requestId));
  t.after(() => { requests.close(); fs.rmSync(home, { recursive: true, force: true }); });
  const primary = path.join(home, "deleted-questions");
  fs.writeFileSync(primary, "unavailable");
  fs.writeFileSync(path.join(home, "deleted-question-recovery"), "unavailable");
  const observed = requests.observe({ instance: "provider", store: "store", native: "deleted", requestId: "pending" },
    { requestKind: "question", questions: [{ id: "q", text: "Where next?" }] });
  await until(() => requests.waiting === 1);
  assert.deepEqual(requests.pending(), []);
  assert.deepEqual(published, []);
  fs.unlinkSync(primary);
  await until(() => published.length === 1);
  await observed;
  assert.equal(published.length, 1);
  const { requestId } = requests.pending()[0]!;
  assert.equal(JSON.parse(fs.readFileSync(path.join(primary, `${requestId}.json`), "utf8")).request.questions[0].text, "Where next?");
  assert.deepEqual(published, [requestId]);
});
