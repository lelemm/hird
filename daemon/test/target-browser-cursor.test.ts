// The agent's cursor (P735), against a fake tab: drawn only when someone can see the tab, by the
// DevTools overlay, ahead of the real input and within a bound; taken away for the agent's own
// pictures, after the action, and when the overlay is no longer needed.
import { test } from "node:test";
import assert from "node:assert/strict";
import { AgentInput, click, drag } from "../src/browser/agent-input.js";
import { AgentCursor, GLIDE_MAX_MS, arrow } from "../src/browser/cursor.js";

function fake() {
  const sent: { method: string; params: any }[] = [];
  return { sent, send: async (method: string, params?: any) => { sent.push({ method, params }); return {}; } };
}
const fast = { nudgeMs: 5, eventLimitMs: 60, releaseLimitMs: 30, stepMs: 0 };

test("nobody watching: no overlay at all, the position is still kept", async () => {
  const t = fake();
  const cursor = new AgentCursor(t.send, () => false);
  await cursor.travel({ x: 10, y: 10 });
  assert.deepEqual(t.sent, []);
  assert.deepEqual(cursor.position.at, { x: 10, y: 10 });
});

test("watched: the overlay is turned on, the arrow glides within the bound, and the input follows it", async () => {
  const t = fake();
  const cursor = new AgentCursor(t.send, () => true);
  const input = new AgentInput({ send: t.send }, fast);
  input.cursor = cursor;
  const started = performance.now();
  await input.run(s => click(s, { x: 400, y: 300 }, "left", 1, 0));
  const methods = t.sent.map(s => s.method);
  assert.deepEqual(methods.slice(0, 2), ["DOM.enable", "Overlay.enable"]);
  const firstInput = methods.indexOf("Input.dispatchMouseEvent");
  assert.ok(methods.slice(2, firstInput).every(m => m === "Overlay.highlightQuad"), "the glide comes before the move");
  const last = t.sent.slice(0, firstInput).filter(s => s.method === "Overlay.highlightQuad").at(-1);
  assert.deepEqual(last!.params.quad, arrow({ x: 400, y: 300 }));
  if (!process.env.CI) assert.ok(performance.now() - started < GLIDE_MAX_MS + 300);
  // The press shows the arrow pressed.
  await new Promise(r => setTimeout(r, 20));
  assert.ok(t.sent.some(s => s.method === "Overlay.highlightQuad" && s.params.color.r === 120));
});

test("the agent's own picture is taken with the arrow away, and it comes back after", async () => {
  const t = fake();
  const cursor = new AgentCursor(t.send, () => true);
  await cursor.travel({ x: 5, y: 5 });
  t.sent.length = 0;
  await cursor.without(async () => { t.sent.push({ method: "Page.captureScreenshot", params: {} }); });
  assert.deepEqual(t.sent.map(s => s.method), ["Overlay.hideHighlight", "Page.captureScreenshot", "Overlay.highlightQuad"]);
});

test("a drag's held moves move the arrow without waiting; hiding turns the overlay off", async () => {
  const t = fake();
  const cursor = new AgentCursor(t.send, () => true);
  const input = new AgentInput({ send: t.send }, fast);
  input.cursor = cursor;
  await input.run(s => drag(s, [{ x: 0, y: 0 }, { x: 100, y: 0 }], "left", 0, 0));
  assert.ok(cursor.drawing);
  await cursor.hide();
  assert.deepEqual(t.sent.slice(-4).map(s => s.method), ["Overlay.hideHighlight", "Page.captureScreenshot", "Overlay.disable", "DOM.disable"], "a frame is painted without the arrow before the overlay goes off");
  assert.equal(cursor.drawing, false);
});

test("a cancelled action takes the cursor away at once", async () => {
  const t = fake();
  const cursor = new AgentCursor(t.send, () => true);
  const input = new AgentInput({ send: t.send }, { ...fast, stepMs: 20 });
  input.cursor = cursor;
  const running = input.run(s => drag(s, [{ x: 0, y: 0 }, { x: 500, y: 0 }], "left", 0, 20));
  await new Promise(r => setTimeout(r, 60));
  input.block("The user has taken control of this tab.");
  await assert.rejects(running, /taken control/);
  await new Promise(r => setTimeout(r, 20));
  assert.equal(cursor.position.at, null);
  assert.ok(t.sent.some(s => s.method === "DOM.disable"));
});

test("on a zoomed-out page the arrow is drawn in viewport pixels", async () => {
  const t = fake();
  const scale = 360 / 980;
  const cursor = new AgentCursor(t.send, () => true, p => ({ x: p.x * scale, y: p.y * scale }));
  await cursor.travel({ x: 490, y: 980 });
  const last = t.sent.filter(s => s.method === "Overlay.highlightQuad").at(-1);
  assert.deepEqual(last!.params.quad.slice(0, 2), [180, 360]);
  assert.deepEqual(cursor.position.at, { x: 490, y: 980 }, "the input's own point is kept in CSS pixels");
});

test("nothing is drawn while any of the agent's pictures is being taken, even back to back", async () => {
  const t = fake();
  const cursor = new AgentCursor(t.send, () => true);
  await cursor.travel({ x: 10, y: 10 });
  let releaseA!: () => void, releaseB!: () => void;
  const marks: string[] = [];
  const quadsDuring = () => t.sent.filter(s => s.method === "Overlay.highlightQuad").length;
  const a = cursor.without(async () => { marks.push("A"); await new Promise<void>(r => { releaseA = r; }); });
  await new Promise(r => setTimeout(r, 10));
  const before = quadsDuring();
  // The next action's glide and moves while picture A is taken.
  cursor.show({ x: 50, y: 50 }, false);
  await cursor.travel({ x: 80, y: 80 });
  // Picture B starts before A ends.
  const b = cursor.without(async () => { marks.push("B"); await new Promise<void>(r => { releaseB = r; }); });
  await new Promise(r => setTimeout(r, 10));
  releaseA(); await a;
  await new Promise(r => setTimeout(r, 200));   // A's late redraw would have fired by now
  assert.equal(quadsDuring(), before, "no arrow drawn while a picture is being taken");
  releaseB(); await b;
  assert.equal(quadsDuring(), before + 1, "drawn again once the last picture is done");
  assert.deepEqual(t.sent.filter(s => s.method === "Overlay.highlightQuad").at(-1)!.params.quad.slice(0, 2), [80, 80]);
  assert.deepEqual(marks, ["A", "B"]);
});
