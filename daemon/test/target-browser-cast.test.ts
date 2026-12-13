// The cast's input replay (P625) and frame and stall handling (P622, P634), against a fake tab.
import { test } from "node:test";
import assert from "node:assert/strict";
import { Cast, PLAYOUT_MS, SETTLE_MS } from "../src/browser/cast.js";
import type { TargetBrowserInput } from "../src/protocol/generated/types.js";

const viewport = { width: 400, height: 800, scale: 2, mobile: true, touch: true };
function fake(evalValue = 1) {
  const sent: { method: string; params: any; at: number }[] = [];
  const frames: number[] = [];
  const states: any[] = [];
  return {
    sent, frames, states,
    target: {
      send: async (method: string, params?: any) => {
        sent.push({ method, params, at: performance.now() });
        if (method === "Page.getFrameTree") return { frameTree: { frame: { id: "f" } } };
        if (method === "Page.createIsolatedWorld") return { executionContextId: 7 };
        if (method === "Runtime.evaluate" && String(params?.expression).includes("requestAnimationFrame")) return { result: { value: evalValue } };
        return {};
      },
      frame: (seq: number) => frames.push(seq),
      state: (s: any) => states.push(s),
    },
  };
}
const move = (t: number, x: number): TargetBrowserInput => ({ kind: "mouse", mouse: { t, kind: "move", x, y: 10, buttons: 0, clickCount: 0, deltaX: 0, deltaY: 0, modifiers: 0 } });
const down = (t: number): TargetBrowserInput => ({ kind: "mouse", mouse: { t, kind: "down", x: 1, y: 1, button: "left", buttons: 1, clickCount: 1, deltaX: 0, deltaY: 0, modifiers: 0 } });
const until = async (f: () => boolean, ms = 3000) => { const end = Date.now() + ms; while (!f()) { if (Date.now() > end) throw new Error("timed out"); await new Promise(r => setTimeout(r, 5)); } };

test("starting a cast sets the viewport, touch emulation, focus watching and a one-frame screencast", async () => {
  const f = fake();
  const c = new Cast("c1", "tb-1", f.target, viewport);
  await c.start();
  const methods = f.sent.map(s => s.method);
  assert.deepEqual(f.sent.find(s => s.method === "Emulation.setDeviceMetricsOverride")!.params, { width: 400, height: 800, deviceScaleFactor: 2, mobile: true });
  assert.deepEqual(f.sent.find(s => s.method === "Emulation.setTouchEmulationEnabled")!.params, { enabled: true, maxTouchPoints: 5 });
  assert.equal(f.sent.find(s => s.method === "Runtime.addBinding")!.params.executionContextName, "hird-cast", "the focus binding lives in an isolated world");
  assert.equal(f.sent.find(s => s.method === "Page.startScreencast")!.params.maxFramesInFlight, 1);
  assert.ok(methods.indexOf("Page.startScreencast") > methods.indexOf("Emulation.setDeviceMetricsOverride"));
  await c.stop();
});

test("a growing pane and higher display scale are not capped at the initial viewport", async () => {
  const f = fake();
  const c = new Cast("c1", "tb-1", f.target, viewport);
  await c.start();
  await c.input([], { ...viewport, width: 900, height: 1000, scale: 3 });
  const metrics = f.sent.filter(s => s.method === "Emulation.setDeviceMetricsOverride").at(-1)!.params;
  assert.deepEqual(metrics, { width: 900, height: 1000, deviceScaleFactor: 3, mobile: true });
  const starts = f.sent.filter(s => s.method === "Page.startScreencast");
  assert.equal(starts.length, 1);
  assert.equal(starts[0].params.maxWidth, undefined);
  assert.equal(starts[0].params.maxHeight, undefined);
  await c.stop();
});

test("one frame is in flight: the browser's frame is acknowledged only after the client's", async () => {
  const f = fake();
  const c = new Cast("c1", "tb-1", f.target, viewport);
  await c.start();
  c.onEvent("Page.screencastFrame", { sessionId: 41, data: "AAA", metadata: { deviceWidth: 400, deviceHeight: 800, pageScaleFactor: 1 } });
  assert.deepEqual(f.frames, [1]);
  assert.equal(f.sent.filter(s => s.method === "Page.screencastFrameAck").length, 0);
  await c.ack(2); // not the frame in flight
  assert.equal(f.sent.filter(s => s.method === "Page.screencastFrameAck").length, 0);
  await c.ack(1);
  assert.deepEqual(f.sent.filter(s => s.method === "Page.screencastFrameAck").map(s => s.params.sessionId), [41]);
  await c.stop("The tab was closed.");
  assert.deepEqual(f.states.at(-1), { ended: "The tab was closed." });
});

test("focus in an editable element is reported once per change", async () => {
  const f = fake();
  const c = new Cast("c1", "tb-1", f.target, viewport);
  await c.start();
  c.onEvent("Runtime.bindingCalled", { name: "__hirdCastFocus", payload: "1" });
  c.onEvent("Runtime.bindingCalled", { name: "__hirdCastFocus", payload: "1" });
  c.onEvent("Runtime.bindingCalled", { name: "__hirdCastFocus", payload: "0" });
  c.onEvent("Runtime.bindingCalled", { name: "somethingElse", payload: "1" });
  assert.deepEqual(f.states, [{ editable: true }, { editable: false }]);
  await c.stop();
});

test("no frames and no animation frame means stalled; a static page that still animates is not", async () => {
  const timing = { quietMs: 30, probeMs: 20, checkMs: 10 };
  const stalled = fake(0);
  const a = new Cast("c1", "tb-1", stalled.target, viewport, timing);
  await a.start();
  await until(() => stalled.states.some(s => s.stalled === true));
  a.onEvent("Page.screencastFrame", { sessionId: 1, data: "A", metadata: {} });
  assert.deepEqual(stalled.states.at(-1), { stalled: false }, "a frame clears it");
  await a.stop();

  const quiet = fake(1);
  const b = new Cast("c2", "tb-2", quiet.target, viewport, timing);
  await b.start();
  await until(() => quiet.sent.filter(s => s.method === "Runtime.evaluate" && String(s.params.expression).includes("requestAnimationFrame")).length >= 2);
  assert.ok(!quiet.states.some(s => s.stalled), "a page that does not change is not called stalled");
  assert.equal(quiet.sent.find(s => String(s.params?.expression).includes("requestAnimationFrame"))!.params.contextId, 7, "the probe runs in the isolated world");
  await b.stop();
});

test("input keeps its captured order and spacing, and stale movements after a stall are dropped, never burst", async t => {
  // A busy runner can stall during the live batch too, causing legitimate drops. Control
  // both the scheduler and the monotonic clock so only the deliberate stall drops moves.
  let now = 100;
  t.mock.method(performance, "now", () => now);
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const advance = async (ms: number) => {
    now += ms;
    t.mock.timers.tick(ms);
    await new Promise<void>(resolve => setImmediate(resolve));
  };
  const f = fake();
  const c = new Cast("c1", "tb-1", f.target, viewport);
  await c.start();
  const t0 = 1000;
  const now0 = performance.now();
  // Live input: four moves 16 ms apart, sent as one batch.
  await c.input([move(t0, 1), move(t0 + 16, 2), move(t0 + 32, 3), move(t0 + 48, 4)], undefined, now0);
  await advance(PLAYOUT_MS);
  for (let i = 1; i < 4; i++) await advance(16);
  assert.equal(c.dispatched, 4);
  const live = f.sent.filter(s => s.method === "Input.dispatchMouseEvent").map(s => s.at);
  // A stall of 600 ms: the moves made meanwhile arrive at once, with a press among them.
  await advance(600);
  const backlog: TargetBrowserInput[] = [];
  for (let i = 1; i <= 40; i++) backlog.push(move(t0 + 48 + i * 16, 4 + i));
  backlog.splice(20, 0, down(t0 + 48 + 20 * 16 + 1));
  await c.input(backlog, undefined);
  await advance(1);
  await advance(39);
  assert.equal(c.dispatched + c.dropped, 45);
  const mouse = f.sent.filter(s => s.method === "Input.dispatchMouseEvent").map(s => s.params);
  assert.ok(c.dropped >= 25, `the stale movements were dropped (${c.dropped} of 40)`);
  assert.ok(mouse.some(m => m.type === "mousePressed"), "a press is never dropped");
  assert.equal(mouse.at(-1).x, 44, "the newest position is delivered");
  const xs = mouse.filter(m => m.type === "mouseMoved").map(m => m.x);
  assert.deepEqual(xs, [...xs].sort((a, b) => a - b), "never out of order");
  if (!process.env.CI) {
    // Timing budget, off in CI: the live batch kept its spacing after the playout delay.
    assert.ok(live[0] - now0 >= PLAYOUT_MS - 5, "the playout delay applies");
    assert.ok(live[3] - live[0] >= 40, `the captured spacing is kept (${(live[3] - live[0]).toFixed(1)} ms)`);
  }
  await c.stop();
});

test("touch, keys and text become the matching DevTools input", async () => {
  const f = fake();
  const c = new Cast("c1", "tb-1", f.target, viewport);
  await c.start();
  const t = 5;
  await c.input([
    { kind: "touch", touch: { t, kind: "down", points: [{ id: 0, x: 10, y: 20 }, { id: 1, x: 30, y: 20 }], modifiers: 0 } },
    { kind: "touch", touch: { t: t + 1, kind: "up", points: [], modifiers: 0 } },
    { kind: "key", key: { t: t + 2, down: true, key: "Enter", code: "Enter", keyCode: 13, modifiers: 0 } },
    { kind: "text", text: { t: t + 3, text: "çã", composing: true } },
    { kind: "text", text: { t: t + 4, text: "ção", composing: false } },
  ], undefined);
  await until(() => c.dispatched === 5);
  const got = f.sent.filter(s => s.method.startsWith("Input.")).map(s => [s.method, s.params.type ?? s.params.text]);
  assert.deepEqual(got, [["Input.dispatchTouchEvent", "touchStart"], ["Input.dispatchTouchEvent", "touchEnd"], ["Input.dispatchKeyEvent", "keyDown"],
    ["Input.imeSetComposition", "çã"], ["Input.insertText", "ção"]]);
  assert.equal(f.sent.find(s => s.method === "Input.dispatchTouchEvent")!.params.touchPoints.length, 2, "both fingers");
  await c.stop();
});

test("stopping during startup cancels remaining commands and unwinds a late screencast", async () => {
  for (const pause of ["Emulation.setDeviceMetricsOverride", "Page.addScriptToEvaluateOnNewDocument", "Page.startScreencast"]) {
    const f = fake();
    let reached!: () => void, release!: () => void;
    const waiting = new Promise<void>(resolve => { reached = resolve; });
    const gate = new Promise<void>(resolve => { release = resolve; });
    const c = new Cast("c", "tab", { ...f.target, send: async (method, params) => {
      const result = await f.target.send(method, params);
      if (method === pause) { reached(); await gate; }
      return method === "Page.addScriptToEvaluateOnNewDocument" ? { identifier: "script" } : result;
    } }, viewport);
    const start = c.start();
    await waiting;
    const stop = c.stop("Closed");
    release();
    await Promise.all([start, stop]);
    const methods = f.sent.map(s => s.method);
    assert.deepEqual(methods.filter(m => m.endsWith("Screencast")), pause === "Page.startScreencast"
      ? ["Page.startScreencast", "Page.stopScreencast"] : []);
    assert.equal(methods.includes("Page.getFrameTree"), pause === "Page.startScreencast");
    assert.equal(methods.includes("Page.removeScriptToEvaluateOnNewDocument"), pause !== "Emulation.setDeviceMetricsOverride");
    assert.deepEqual(f.states, [{ ended: "Closed" }]);
  }
});

test("damage while a frame waits for ack gets one catch-up picture, never a static-page loop", async t => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] });
  const f = fake();
  const c = new Cast("c", "tab", { ...f.target, send: async (method, params) => {
    const result = await f.target.send(method, params);
    if (method === "Page.getLayoutMetrics") return { cssVisualViewport: { pageX: 3, pageY: 90, scale: 1 } };
    if (method === "Page.captureScreenshot") return { data: "JPEG" };
    return result;
  } }, viewport);
  await c.start();
  const advance = async () => {
    t.mock.timers.tick(SETTLE_MS);
    await new Promise<void>(resolve => setImmediate(resolve));
  };
  const captures = () => f.sent.filter(s => s.method === "Page.captureScreenshot");
  c.onEvent("Page.screencastFrame", { sessionId: 40, data: "A" });
  c.onEvent("Page.screencastVisibilityChanged", { visible: false });
  await c.input([down(0)], { ...viewport, width: 600 }, performance.now() - PLAYOUT_MS - 10);
  await advance();
  assert.equal(c.dispatched, 1);
  await advance();
  assert.equal(captures().length, 0, "the client still has the native frame");
  await c.ack(1);
  await advance();
  assert.deepEqual(f.frames, [1, 2]);
  assert.deepEqual(captures()[0].params, { format: "jpeg", quality: 70, clip: { x: 3, y: 90, width: 600, height: 800, scale: 0.5 } });
  assert.deepEqual(f.states, [{ stalled: true }], "a screenshot cannot clear a stall");
  await c.ack(2);
  await advance();
  await advance();
  assert.equal(captures().length, 1);
  assert.equal(f.sent.filter(s => s.method === "Page.screencastFrameAck").length, 1, "only the native frame needs a browser ack");

  c.onEvent("Page.loadEventFired", {});
  await advance();
  c.onEvent("Page.screencastFrame", { sessionId: 41, data: "B" });
  assert.deepEqual(f.frames, [1, 2, 3], "a native frame waits behind a screenshot");
  await c.ack(3);
  assert.deepEqual(f.frames, [1, 2, 3, 4]);
  await c.ack(4);
  await advance();
  assert.equal(captures().length, 2);
  await c.stop();
});

test("a native frame wins the race with a pending catch-up screenshot", async t => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] });
  const f = fake();
  let release!: () => void;
  const gate = new Promise<void>(resolve => { release = resolve; });
  const c = new Cast("c", "tab", { ...f.target, send: async (method, params) => {
    if (method === "Page.captureScreenshot") { await gate; return { data: "old" }; }
    return f.target.send(method, params);
  } }, viewport);
  await c.start();
  c.onEvent("Page.loadEventFired", {});
  t.mock.timers.tick(SETTLE_MS);
  await new Promise<void>(resolve => setImmediate(resolve));
  c.onEvent("Page.screencastFrame", { sessionId: 42, data: "new" });
  await c.ack(1);
  release();
  await new Promise<void>(resolve => setImmediate(resolve));
  assert.deepEqual(f.frames, [1]);
  await c.stop();
});

test("a frame captured before the last change does not cancel the catch-up (real run, 1 in 10)", async t => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] });
  const f = fake();
  const c = new Cast("c", "tab", { ...f.target, send: async (method, params) => {
    const result = await f.target.send(method, params);
    if (method === "Page.getLayoutMetrics") return { cssVisualViewport: { pageX: 0, pageY: 0, scale: 1 } };
    if (method === "Page.captureScreenshot") return { data: "FINAL" };
    return result;
  } }, viewport);
  await c.start();
  const advance = async (ms = SETTLE_MS) => {
    t.mock.timers.tick(ms);
    await new Promise<void>(resolve => setImmediate(resolve));
  };
  const captures = () => f.sent.filter(s => s.method === "Page.captureScreenshot").length;
  const ackLast = () => c.ack(f.frames[f.frames.length - 1]);
  // Settle what the start left: a first frame, then whatever catch-up follows it.
  await advance(SETTLE_MS * 4);
  c.onEvent("Page.screencastFrame", { sessionId: 1, data: "A" });
  await ackLast();
  await advance(SETTLE_MS * 4);
  if (captures()) { await ackLast(); await advance(SETTLE_MS * 4); }
  const before = captures();
  // The last change, then at once a frame the browser had rendered before it.
  c.onEvent("Page.loadEventFired", {});
  c.onEvent("Page.screencastFrame", { sessionId: 2, data: "STALE" });
  await ackLast();
  await advance();
  assert.equal(captures(), before + 1, "one catch-up still follows");
  await ackLast();
  await advance(SETTLE_MS * 4);
  assert.equal(captures(), before + 1, "and only one");
  await c.stop();
});

test("Space is a key that types its space, so it also activates a focused button or checkbox", async () => {
  const f = fake();
  const c = new Cast("c1", "tb-1", f.target, viewport);
  await c.start();
  await c.input([
    { kind: "key", key: { t: 5, down: true, key: " ", code: "Space", keyCode: 32, modifiers: 0 } },
    { kind: "key", key: { t: 6, down: false, key: " ", code: "Space", keyCode: 32, modifiers: 0 } },
  ], undefined);
  await until(() => c.dispatched === 2);
  const keys = f.sent.filter(s => s.method === "Input.dispatchKeyEvent").map(s => s.params);
  assert.deepEqual(keys.map(k => [k.type, k.text ?? null]), [["keyDown", " "], ["keyUp", null]]);
  assert.equal(f.sent.filter(s => s.method === "Input.insertText").length, 0, "not typed twice");
  await c.stop();
});

test("a finger lifted while another stays down updates the rest; only the last release ends the touch", async () => {
  const f = fake();
  const c = new Cast("c1", "tb-1", f.target, viewport);
  await c.start();
  await c.input([
    { kind: "touch", touch: { t: 5, kind: "down", points: [{ id: 0, x: 10, y: 20 }, { id: 1, x: 30, y: 20 }], modifiers: 0 } },
    { kind: "touch", touch: { t: 6, kind: "up", points: [{ id: 1, x: 30, y: 20 }], modifiers: 0 } },
    { kind: "touch", touch: { t: 7, kind: "up", points: [], modifiers: 0 } },
  ], undefined);
  await until(() => c.dispatched === 3);
  const touches = f.sent.filter(s => s.method === "Input.dispatchTouchEvent").map(s => [s.params.type, s.params.touchPoints.length]);
  assert.deepEqual(touches, [["touchStart", 2], ["touchMove", 1], ["touchEnd", 0]]);
  await c.stop();
});
