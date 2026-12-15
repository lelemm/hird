// The cast's input replay (P625) and frame and stall handling (P622, P634), against a fake tab.
import { test } from "node:test";
import assert from "node:assert/strict";
import { Cast, INPUT_GIVE_UP_MS, INPUT_NUDGE_MS, PLAYOUT_MS, SETTLE_MS, STILL_GAP_MS, jpegSize } from "../src/browser/cast.js";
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
  assert.deepEqual(f.sent.find(s => s.method === "Emulation.setFocusEmulationEnabled")!.params, { enabled: true },
    "the page keeps drawing while its window is covered or minimized");
  assert.ok(methods.indexOf("Emulation.setFocusEmulationEnabled") < methods.indexOf("Page.startScreencast"));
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

test("with a window of one, the browser's frame is acknowledged only after the client's", async () => {
  const f = fake();
  const c = new Cast("c1", "tb-1", f.target, viewport, undefined, 1);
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
  assert.deepEqual(f.sent.filter(s => s.method === "Emulation.setFocusEmulationEnabled").map(s => s.params.enabled), [true, false],
    "an ended cast gives the page its real focus and visibility back");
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

test("no frames, no animation frame and no still means stalled; a static page that still animates is not", async () => {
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
  let shots = 0;
  const c = new Cast("c", "tab", { ...f.target, send: async (method, params) => {
    const result = await f.target.send(method, params);
    if (method === "Page.getLayoutMetrics") return { cssVisualViewport: { pageX: 3, pageY: 90, scale: 1 } };
    if (method === "Page.captureScreenshot") return { data: `JPEG${++shots}` };
    return result;
  } }, viewport, undefined, 1);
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
  assert.deepEqual(f.states, [], "a hidden window is followed with stills, so the client is told nothing");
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

/** A JPEG's first bytes: SOI, an APP0 segment, then a baseline start of frame. */
function jpegHead(width: number, height: number): string {
  const app0 = [0xff, 0xe0, 0x00, 0x10, 0x4a, 0x46, 0x49, 0x46, 0x00, 0x01, 0x01, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00];
  const sof = [0xff, 0xc0, 0x00, 0x11, 0x08, height >> 8, height & 255, width >> 8, width & 255, 0x03, 1, 0x22, 0, 2, 0x11, 1, 3, 0x11, 1];
  return Buffer.from([0xff, 0xd8, ...app0, ...sof, 0xff, 0xd9]).toString("base64");
}

test("a frame reports its JPEG's own size, whatever the page's zoom", async () => {
  assert.deepEqual(jpegSize(jpegHead(412, 860)), { width: 412, height: 860 });
  assert.equal(jpegSize("AAAA"), undefined);
  const f = fake();
  const sizes: [number, number][] = [];
  const c = new Cast("c1", "tb-1", { ...f.target, frame: (_seq, _data, w, h) => sizes.push([w, h]) }, viewport);
  await c.start();
  // A page that is not mobile-friendly, laid out wider and zoomed out by the browser.
  c.onEvent("Page.screencastFrame", { sessionId: 1, data: jpegHead(412, 860), metadata: { deviceWidth: 412, deviceHeight: 860, pageScaleFactor: 0.42 } });
  assert.deepEqual(sizes, [[412, 860]]);
  await c.stop();
});

test("a hidden window is followed with stills during motion, one in flight and spaced; only failing stills stall", async t => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] });
  const f = fake();
  let shots = 0, fail = false;
  const c = new Cast("c", "tab", { ...f.target, send: async (method, params) => {
    if (method === "Page.getLayoutMetrics") return { cssVisualViewport: { pageX: 0, pageY: 0, scale: 1 } };
    if (method === "Page.captureScreenshot") { if (fail) throw new Error("Unable to capture screenshot"); return { data: `S${++shots}` }; }
    return f.target.send(method, params);
  } }, viewport);
  await c.start();
  const tick = async (ms: number) => { t.mock.timers.tick(ms); for (let i = 0; i < 5; i++) await new Promise<void>(r => setImmediate(r)); };
  c.onEvent("Page.screencastVisibilityChanged", { visible: false });
  await tick(0);
  assert.deepEqual(f.frames, [1], "a still at once");
  assert.deepEqual(f.states, [], "a still is a picture: nothing to tell the client");
  // Continuous changes (input) while the client holds the still: nothing more goes out.
  for (let i = 0; i < 5; i++) { c.onEvent("Page.loadEventFired", {}); await tick(10); }
  assert.deepEqual(f.frames, [1], "one picture in flight");
  await c.ack(1);
  await tick(0);
  assert.deepEqual(f.frames, [1], "the next still waits its turn");
  await tick(STILL_GAP_MS);
  assert.deepEqual(f.frames, [1, 2], "then follows the changes, during the motion");
  await c.ack(2);
  await tick(STILL_GAP_MS);
  assert.deepEqual(f.frames, [1, 2], "nothing changed since: no picture");
  // Stills fail too: only now is the client told.
  fail = true;
  c.onEvent("Page.loadEventFired", {});
  await tick(STILL_GAP_MS);
  assert.deepEqual(f.states, [], "one failure may be a navigation");
  c.onEvent("Page.loadEventFired", {});
  await tick(STILL_GAP_MS);
  assert.deepEqual(f.states, [{ stalled: true }]);
  fail = false;
  c.onEvent("Page.loadEventFired", {});
  await tick(STILL_GAP_MS);
  assert.deepEqual(f.states, [{ stalled: true }, { stalled: false }], "a still clears it");
  assert.deepEqual(f.frames, [1, 2, 3]);
  // A native frame: the stream is back, and stills stop.
  await c.ack(3);
  c.onEvent("Page.screencastFrame", { sessionId: 9, data: "N" });
  assert.deepEqual(f.frames, [1, 2, 3, 4]);
  await c.stop();
});

test("input a page holds is nudged with a tiny still, nothing piles up behind it, and a press keeps its release", async t => {
  let now = 100;
  t.mock.method(performance, "now", () => now);
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] });
  const f = fake();
  // The first press is held until a screenshot draws a frame; later ones hang for good.
  let release: (() => void) | undefined;
  let hangForever = false;
  const c = new Cast("c", "tab", { ...f.target, send: async (method, params) => {
    const r = await f.target.send(method, params);
    if (method === "Input.dispatchMouseEvent" && (params as any)?.type === "mousePressed") await new Promise<void>(res => { release = res; if (hangForever) release = undefined; });
    if (method === "Page.captureScreenshot" && (params as any)?.clip?.width === 1) release?.();
    return r;
  } }, viewport);
  await c.start();
  const tick = async (ms: number) => { now += ms; t.mock.timers.tick(ms); for (let i = 0; i < 5; i++) await new Promise<void>(r => setImmediate(r)); };
  const mouse = () => f.sent.filter(s => s.method === "Input.dispatchMouseEvent").map(s => s.params.type);
  const up = (tt: number): TargetBrowserInput => ({ kind: "mouse", mouse: { t: tt, kind: "up", x: 1, y: 1, button: "left", buttons: 0, clickCount: 1, deltaX: 0, deltaY: 0, modifiers: 0 } });
  await c.input([down(0), move(5, 2), up(10)], undefined, now);
  await tick(PLAYOUT_MS);
  assert.deepEqual(mouse(), ["mousePressed"]);
  await tick(INPUT_NUDGE_MS);
  assert.ok(f.sent.some(s => s.method === "Page.captureScreenshot" && s.params.clip.width === 1), "a tiny still draws a frame");
  await tick(20);
  assert.deepEqual(mouse(), ["mousePressed", "mouseMoved", "mouseReleased"], "then the rest, in order");

  // A page that holds a press for good: nothing else goes to it, and once given up only the
  // press's own release remains, never a backlog.
  hangForever = true;
  await c.input([down(100), move(105, 3), move(110, 4), down(115), up(120)], undefined, now);
  await tick(PLAYOUT_MS + 20);
  assert.deepEqual(mouse().slice(3), ["mousePressed"]);
  await tick(INPUT_GIVE_UP_MS + INPUT_NUDGE_MS);
  assert.deepEqual(mouse().slice(3), ["mousePressed"], "nothing is sent while a press is held");
  assert.ok(c.dropped >= 3, `the waiting samples were dropped (${c.dropped})`);
  await c.stop();
});

test("a slow still is not made obsolete by the next poll", async () => {
  const f = fake();
  let shots = 0;
  const c = new Cast("c", "tab", { ...f.target, send: async (method, params) => {
    if (method === "Page.getLayoutMetrics") return { cssVisualViewport: { pageX: 0, pageY: 0, scale: 1 } };
    // Each still takes longer than several polls.
    if (method === "Page.captureScreenshot") { await new Promise(r => setTimeout(r, 120)); return { data: `S${++shots}` }; }
    return f.target.send(method, params);
  } }, viewport, { quietMs: 10_000, probeMs: 20, checkMs: 5, pollMs: 1 });
  await c.start();
  c.onEvent("Page.screencastVisibilityChanged", { visible: false });
  await until(() => f.frames.length >= 1, 2000);
  await c.ack(f.frames[0]);
  await until(() => f.frames.length >= 2, 2000);
  await c.stop();
});

test("stills keep coming during continuous input on a silent screencast", async () => {
  const f = fake();
  let shots = 0;
  const c = new Cast("c", "tab", { ...f.target, send: async (method, params) => {
    if (method === "Page.getLayoutMetrics") return { cssVisualViewport: { pageX: 0, pageY: 0, scale: 1 } };
    if (method === "Page.captureScreenshot") { await new Promise(r => setTimeout(r, 120)); return { data: `S${++shots}` }; }
    return f.target.send(method, params);
  } }, viewport, { quietMs: 10_000, probeMs: 20, checkMs: 1000 });
  await c.start();
  c.onEvent("Page.screencastVisibilityChanged", { visible: false });
  // Moves every 20 ms for 1 s; the client acknowledges each picture at once.
  const t0 = performance.now();
  let acked = 0;
  while (performance.now() - t0 < 1000) {
    await c.input([move(performance.now(), 5)], undefined);
    for (; acked < f.frames.length; acked++) await c.ack(f.frames[acked]);
    await new Promise(r => setTimeout(r, 20));
  }
  assert.ok(f.frames.length >= 3, `pictures during the motion (${f.frames.length})`);
  await c.stop();
});

test("a screencast frame a pixel across is not shown; a still is taken instead", async () => {
  const f = fake();
  let shots = 0;
  const c = new Cast("c", "tab", { ...f.target, send: async (method, params) => {
    if (method === "Page.getLayoutMetrics") return { cssVisualViewport: { pageX: 0, pageY: 0, scale: 1 } };
    if (method === "Page.captureScreenshot") return { data: `S${++shots}` };
    return f.target.send(method, params);
  } }, viewport, { quietMs: 10_000, probeMs: 20, checkMs: 1000 });
  await c.start();
  c.onEvent("Page.screencastFrame", { sessionId: 5, data: jpegHead(1, 1) });
  await until(() => f.frames.length === 1);
  assert.equal(shots, 1, "the picture is a still, not the 1×1 frame");
  assert.ok(f.sent.some(s => s.method === "Page.screencastFrameAck" && s.params.sessionId === 5), "the browser may go on");
  await c.stop();
});

test("two pictures in flight: the browser makes the next while one crosses, never a third", async () => {
  const f = fake();
  const c = new Cast("c1", "tb-1", f.target, viewport, undefined, 2);
  await c.start();
  const browserAcks = () => f.sent.filter(s => s.method === "Page.screencastFrameAck").map(s => s.params.sessionId);
  c.onEvent("Page.screencastFrame", { sessionId: 1, data: "A" });
  assert.deepEqual(f.frames, [1]);
  await new Promise(r => setImmediate(r));
  assert.deepEqual(browserAcks(), [1], "room for one more: the browser may make it");
  c.onEvent("Page.screencastFrame", { sessionId: 2, data: "B" });
  assert.deepEqual(f.frames, [1, 2]);
  await new Promise(r => setImmediate(r));
  assert.deepEqual(browserAcks(), [1], "the window is full: no third frame");
  c.onEvent("Page.screencastFrame", { sessionId: 3, data: "C" });
  assert.deepEqual(f.frames, [1, 2], "a newer frame waits");
  // The client drew only the newest (it replaced 1 with 2): both leave the window.
  await c.ack(2);
  assert.deepEqual(f.frames, [1, 2, 3]);
  await new Promise(r => setImmediate(r));
  assert.deepEqual(browserAcks(), [1, 2, 3]);
  await c.stop();
});

test("a screencast cropped to the window gets its viewport set again, a few times at most", async () => {
  const f = fake();
  const c = new Cast("c1", "tb-1", f.target, { width: 1280, height: 800, scale: 1, mobile: false, touch: false });
  await c.start();
  const overrides = () => f.sent.filter(s => s.method === "Emulation.setDeviceMetricsOverride").length;
  const before = overrides();
  c.onEvent("Page.screencastFrame", { sessionId: 1, data: jpegHead(1280, 800) });
  assert.equal(overrides(), before, "the right size: nothing to do");
  await c.ack(1);
  c.onEvent("Page.screencastFrame", { sessionId: 2, data: jpegHead(984, 565) });
  assert.equal(overrides(), before + 1, "cropped: the viewport is set again");
  await c.ack(2);
  c.onEvent("Page.screencastFrame", { sessionId: 3, data: jpegHead(984, 565) });
  assert.equal(overrides(), before + 1, "not again within a second");
  await c.stop();
});

test("the cast knows the user's held presses and lets their releases through (P735)", async () => {
  const f = fake();
  const cast = new Cast("c", "t", f.target, viewport);
  await cast.start();
  const down = { kind: "mouse", mouse: { t: 1, kind: "down", x: 5, y: 5, button: "left", buttons: 1, clickCount: 1, modifiers: 0 } } as TargetBrowserInput;
  const up = { kind: "mouse", mouse: { t: 2, kind: "up", x: 5, y: 5, button: "left", buttons: 0, clickCount: 1, modifiers: 0 } } as TargetBrowserInput;
  const move = { kind: "mouse", mouse: { t: 2, kind: "move", x: 6, y: 6, buttons: 1, modifiers: 0 } } as TargetBrowserInput;
  assert.equal(cast.holding, false);
  assert.deepEqual(cast.releasesOf([up, move]), [], "nothing held: nothing to let go");
  await cast.input([down], undefined);
  await new Promise(r => setTimeout(r, PLAYOUT_MS + 60));
  assert.equal(cast.holding, true);
  assert.deepEqual(cast.releasesOf([move, up]), [up]);
  await cast.stop();
});

test("a user press still queued when an agent starts acting is not delivered; a queued press counts as held (P735)", async () => {
  const f = fake();
  let acting = false;
  const cast = new Cast("c", "t", { ...f.target, agentActing: () => acting }, viewport);
  await cast.start();
  const down = { kind: "mouse", mouse: { t: 1, kind: "down", x: 5, y: 5, button: "left", buttons: 1, clickCount: 1, modifiers: 0 } } as TargetBrowserInput;
  await cast.input([down], undefined);
  assert.equal(cast.holding, true, "queued, not yet delivered, already counts");
  acting = true;   // the agent starts before the playout delay ends
  await new Promise(r => setTimeout(r, PLAYOUT_MS + 60));
  assert.ok(!f.sent.some(s => s.method === "Input.dispatchMouseEvent" && s.params.type === "mousePressed"), "the press was not delivered");
  assert.equal(cast.holding, false);
  // The agent is done; the user lets go: the page never saw the press, so it gets no release.
  acting = false;
  await cast.input([{ kind: "mouse", mouse: { t: 30, kind: "up", x: 5, y: 5, button: "left", buttons: 0, clickCount: 1, modifiers: 0 } } as TargetBrowserInput], undefined);
  await new Promise(r => setTimeout(r, PLAYOUT_MS + 60));
  assert.ok(!f.sent.some(s => s.method === "Input.dispatchMouseEvent" && s.params.type === "mouseReleased"), "no lone release");
  await cast.stop();
});

/** A fake tab whose PNG screenshots answer (decision `cast-lossless-at-rest`). */
function losslessTab() {
  const f = fake();
  const target = {
    ...f.target,
    send: async (method: string, params?: any): Promise<any> => {
      const r = await f.target.send(method, params);
      return method === "Page.captureScreenshot" && params?.format === "png" ? { data: "PNG" } : r;
    },
  };
  const pngs = () => f.sent.filter(s => s.method === "Page.captureScreenshot" && s.params?.format === "png").length;
  return { ...f, target, pngs };
}
const frameOf = (c: Cast, sessionId: number, data: string) =>
  c.onEvent("Page.screencastFrame", { sessionId, data, metadata: { deviceWidth: 400, deviceHeight: 800, pageScaleFactor: 1 } });

test("a settled page gets one lossless picture; a repaint of the same page keeps it, a change waits longer for the next (decision `cast-lossless-at-rest`)", async () => {
  const f = losslessTab();
  const c = new Cast("c1", "tb-1", f.target, viewport);
  await c.start();
  c.setLossless(true);
  frameOf(c, 1, "AAA");
  await c.ack(1);
  const settled = Date.now();
  await until(() => f.frames.length === 2, 3000);
  assert.ok(Date.now() - settled >= 400, "only once the page is quiet");
  assert.equal(f.pngs(), 1);
  await c.ack(2);
  // The browser paints the same page again (a screenshot can make it): nothing goes out.
  frameOf(c, 2, "AAA");
  assert.deepEqual(f.frames, [1, 2]);
  assert.ok(f.sent.some(s => s.method === "Page.screencastFrameAck" && s.params.sessionId === 2));
  await new Promise(r => setTimeout(r, 700));
  assert.equal(f.pngs(), 1, "one per settle");
  // The page changes soon after: a frame, then the next lossless picture waits twice as long.
  frameOf(c, 3, "BBB");
  await c.ack(3);
  const changed = Date.now();
  await until(() => f.pngs() === 2, 3000);
  assert.ok(Date.now() - changed >= 900, `waited ${Date.now() - changed} ms`);
  await c.stop();
});

test("an animated page never settles and never gets a lossless picture; without the hub's ask none either (decision `cast-lossless-at-rest`)", async () => {
  const f = losslessTab();
  const c = new Cast("c1", "tb-1", f.target, viewport);
  await c.start();
  c.setLossless(true);
  for (let i = 1; i <= 15; i++) {
    frameOf(c, i, `F${i}`);
    await c.ack(f.frames.at(-1)!);
    await new Promise(r => setTimeout(r, 100));
  }
  assert.equal(f.pngs(), 0, "an animation is never quiet");
  c.setLossless(false);
  await new Promise(r => setTimeout(r, 800));
  assert.equal(f.pngs(), 0, "not asked for");
  await c.stop();
});
