// Agents' pointer input and pictures on a target tab (P734), against a fake tab.
import { test } from "node:test";
import assert from "node:assert/strict";
import { AgentInput, DRAG_MAX_MOVES, click, drag, dragMoves, wheel } from "../src/browser/agent-input.js";
import { Observations, change, imageSize, type Geometry } from "../src/browser/observation.js";
import { BROWSER_TOOLS, parseAction } from "../src/mesh/browser.js";
import { RpcError } from "../src/protocol/rpc.js";

const fast = { nudgeMs: 5, eventLimitMs: 60, releaseLimitMs: 30, stepMs: 0 };

function fakeTab(opts: { hang?: (p: any) => boolean } = {}) {
  const sent: any[] = [];
  return {
    sent,
    mouse: () => sent.filter(s => s.method === "Input.dispatchMouseEvent").map(s => s.params),
    target: {
      send: (method: string, params?: any) => {
        sent.push({ method, params });
        if (method === "Input.dispatchMouseEvent" && opts.hang?.(params)) return new Promise(() => {});
        return Promise.resolve({});
      },
    },
  };
}

test("a double click is two press/release pairs with a rising click count", async () => {
  const t = fakeTab();
  const input = new AgentInput(t.target, fast);
  await input.run(s => click(s, { x: 10, y: 20 }, "left", 2, 8));
  assert.deepEqual(t.mouse().map(p => [p.type, p.button, p.buttons, p.clickCount ?? 0, p.modifiers]), [
    ["mouseMoved", "none", 0, 0, 8],
    ["mousePressed", "left", 1, 1, 8], ["mouseReleased", "left", 0, 1, 8],
    ["mousePressed", "left", 1, 2, 8], ["mouseReleased", "left", 0, 2, 8],
  ]);
});

test("right and middle buttons carry their button bit while pressed", async () => {
  const t = fakeTab();
  const input = new AgentInput(t.target, fast);
  await input.run(s => click(s, { x: 1, y: 1 }, "right", 1, 0));
  await input.run(s => click(s, { x: 1, y: 1 }, "middle", 1, 0));
  const presses = t.mouse().filter(p => p.type === "mousePressed").map(p => [p.button, p.buttons]);
  assert.deepEqual(presses, [["right", 2], ["middle", 4]]);
});

test("a wheel moves to the point first", async () => {
  const t = fakeTab();
  await new AgentInput(t.target, fast).run(s => wheel(s, { x: 5, y: 6 }, 0, 120, 0));
  assert.deepEqual(t.mouse().map(p => [p.type, p.deltaY ?? null]), [["mouseMoved", null], ["mouseWheel", 120]]);
});

test("a drag presses, moves held in small steps, and releases at the last point", async () => {
  const t = fakeTab();
  await new AgentInput(t.target, fast).run(s => drag(s, [{ x: 0, y: 0 }, { x: 100, y: 0 }], "left", 0, 0));
  const m = t.mouse();
  assert.equal(m[1].type, "mousePressed");
  const held = m.slice(2, -1);
  assert.ok(held.length >= 5 && held.every(p => p.type === "mouseMoved" && p.buttons === 1 && p.button === "left"));
  assert.deepEqual([m.at(-1).type, m.at(-1).x, m.at(-1).buttons], ["mouseReleased", 100, 0]);
  assert.ok(dragMoves([{ x: 0, y: 0 }, { x: 100000, y: 0 }]).length <= DRAG_MAX_MOVES);
});

test("a cancelled drag releases its button, bounded, and says so", async () => {
  const t = fakeTab();
  const input = new AgentInput(t.target, { ...fast, stepMs: 20 });
  const running = input.run(s => drag(s, [{ x: 0, y: 0 }, { x: 500, y: 0 }], "left", 0, 20));
  await new Promise(r => setTimeout(r, 50));
  input.cancel("The user took control of this tab.");
  await assert.rejects(running, /took control.*stopped and nothing is left pressed/);
  const m = t.mouse();
  assert.equal(m.at(-1).type, "mouseReleased");
  assert.ok(m.length < 25, "it stopped early");
});

test("a press the browser never confirms is uncertain, released, and not sent again", async () => {
  const t = fakeTab({ hang: p => p.type === "mousePressed" });
  const input = new AgentInput(t.target, fast);
  await assert.rejects(input.run(s => click(s, { x: 3, y: 4 }, "left", 1, 0)),
    (e: unknown) => e instanceof RpcError && e.code === "outcome_unknown" && /may or may not have happened; it was not sent again/.test(e.message));
  const m = t.mouse();
  assert.equal(m.filter(p => p.type === "mousePressed").length, 1);
  assert.equal(m.at(-1).type, "mouseReleased");
  // The page was nudged to draw while the press waited.
  assert.ok(t.sent.some(s => s.method === "Page.captureScreenshot"));
});

test("a blocked tab refuses agent input until handed back", async () => {
  const t = fakeTab();
  const input = new AgentInput(t.target, fast);
  input.block("The user has taken control of this tab.");
  await assert.rejects(input.run(s => click(s, { x: 1, y: 1 }, "left", 1, 0)), /taken control/);
  assert.equal(t.mouse().length, 0);
  input.unblock();
  await input.run(s => click(s, { x: 1, y: 1 }, "left", 1, 0));
  assert.equal(t.mouse().length, 3);
});

// ── Pictures ────────────────────────────────────────────────────────────────────────────

const PNG_1x1 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
// A JPEG header with a start-of-frame for 640×480.
const JPEG = Buffer.from([0xff, 0xd8, 0xff, 0xe0, 0, 16, 0x4a, 0x46, 0x49, 0x46, 0, 1, 1, 0, 0, 1, 0, 1, 0, 0,
  0xff, 0xc0, 0, 17, 8, 0x01, 0xe0, 0x02, 0x80, 3, 1, 0x22, 0, 2, 0x11, 1, 3, 0x11, 1, 0xff, 0xd9]).toString("base64");

test("picture sizes are read from the image itself", () => {
  assert.deepEqual(imageSize(PNG_1x1), { width: 1, height: 1 });
  assert.deepEqual(imageSize(JPEG), { width: 640, height: 480 });
  assert.equal(imageSize("AAAA"), null);
});

function page(g: Partial<Geometry> & { jpeg?: string }) {
  const state = { document: "L1", url: "http://x/", scrollY: 0, width: 640, height: 480, dpr: 2, ...g } as any;
  const shots: any[] = [];
  return {
    state, shots,
    send: async (method: string, params?: any) => {
      if (method === "Page.getLayoutMetrics") {
        return { cssVisualViewport: { clientWidth: state.width, clientHeight: state.height, pageX: 0, pageY: state.scrollY, zoom: 1, scale: 1 }, visualViewport: { clientWidth: state.width * state.dpr } };
      }
      if (method === "Page.getFrameTree") return { frameTree: { frame: { loaderId: state.document, url: state.url } } };
      if (method === "Page.captureScreenshot") { shots.push(params); return { data: params.format === "jpeg" ? JPEG : PNG_1x1 }; }
      return {};
    },
  };
}

test("a JPEG picture is CSS-sized, and its pixels map to the viewport", async () => {
  const p = page({});
  const o = new Observations(() => "tb-1");
  const shot = await o.capture(p.send, "jpeg");
  assert.equal(p.shots[0].clip.scale, 0.5, "device pixels are scaled down to CSS pixels");
  assert.equal(shot.format, "jpeg");
  assert.deepEqual(shot.observation!.image, { width: 640, height: 480 });
  assert.deepEqual(await o.resolve(p.send, shot.observation!.id, [{ x: 100, y: 50 }]), [{ x: 100, y: 50 }]);
});

test("an action on a picture taken before a scroll, resize or navigation is refused, saying what changed", async () => {
  const p = page({});
  const o = new Observations(() => "tb-1");
  const id = (await o.capture(p.send, "jpeg")).observation!.id;
  p.state.scrollY = 250;
  await assert.rejects(o.resolve(p.send, id, [{ x: 1, y: 1 }]), /out of date: the page scrolled from 0,0 to 0,250.*Nothing was done/);
  p.state.scrollY = 0; p.state.width = 500;
  await assert.rejects(o.resolve(p.send, id, [{ x: 1, y: 1 }]), /resized from 640×480 to 500×480/);
  p.state.width = 640; p.state.document = "L2"; p.state.url = "http://y/";
  await assert.rejects(o.resolve(p.send, id, [{ x: 1, y: 1 }]), /new document \(http:\/\/y\/\)/);
  await assert.rejects(o.resolve(p.send, "o99", [{ x: 1, y: 1 }]), /no picture o99/);
});

test("points outside the picture or the visible page are refused", async () => {
  const p = page({});
  const o = new Observations(() => "tb-1");
  const id = (await o.capture(p.send, "jpeg")).observation!.id;
  await assert.rejects(o.resolve(p.send, id, [{ x: 641, y: 1 }]), /outside picture/);
  await assert.rejects(o.resolve(p.send, null, [{ x: 700, y: 1 }]), /outside the visible page/);
});

test("same-document navigation counts as a change", () => {
  const g: Geometry = { document: "L", url: "http://x/#a", viewport: { width: 1, height: 1 }, scroll: { x: 0, y: 0 }, zoom: 1, dpr: 1, visual: { x: 0, y: 0, width: 1, height: 1, scale: 1 } };
  assert.match(change(g, { ...g, url: "http://x/#b" })!, /moved to/);
  assert.equal(change(g, { ...g }), null);
});

test("a plain click stays the action every host knows; button, count or observation make it a pointer click", () => {
  const def = BROWSER_TOOLS.find(t => t.name === "browser_click")!;
  assert.deepEqual(parseAction(def, { tab: "a", x: 1, y: 2 }), { kind: "click", tab: "a", x: 1, y: 2 });
  assert.deepEqual(parseAction(def, { tab: "a", x: 1, y: 2, count: 2 }), { kind: "pointerClick", tab: "a", x: 1, y: 2, count: 2 });
  assert.deepEqual(parseAction(def, { tab: "a", ref: "e1", button: "right" }), { kind: "pointerClick", tab: "a", ref: "e1", button: "right" });
  assert.deepEqual(parseAction(def, { tab: "a", x: 1, y: 2, observation: "o1", observe: true, modifiers: ["shift", "shift"] }),
    { kind: "pointerClick", tab: "a", x: 1, y: 2, observation: "o1", observe: true, modifiers: ["shift"] });
  const dragDef = BROWSER_TOOLS.find(t => t.name === "browser_drag")!;
  assert.deepEqual(parseAction(dragDef, { tab: "a", path: [{ x: 0, y: 0 }, { x: 5, y: 5 }] }), { kind: "drag", tab: "a", path: [{ x: 0, y: 0 }, { x: 5, y: 5 }] });
});

test("a refused input command stops the action, releases, and is reported", async () => {
  const sent: any[] = [];
  const target = { send: (method: string, params?: any) => {
    sent.push({ method, params });
    if (method === "Input.dispatchMouseEvent" && params.type === "mouseMoved" && params.buttons) return Promise.reject(new Error("Debugger is not attached"));
    return Promise.resolve({});
  } };
  await assert.rejects(new AgentInput(target, fast).run(s => drag(s, [{ x: 0, y: 0 }, { x: 100, y: 0 }], "left", 0, 0)), /The browser refused the input event: Debugger is not attached/);
  const m = sent.filter(s => s.method === "Input.dispatchMouseEvent").map(s => s.params.type);
  assert.deepEqual(m, ["mouseMoved", "mousePressed", "mouseMoved", "mouseReleased"]);
});

test("a picture taken while the page keeps moving gets no observation", async () => {
  const p = page({});
  const o = new Observations(() => "tb-1");
  const send = async (method: string, params?: any) => { if (method === "Page.captureScreenshot") p.state.scrollY += 10; return p.send(method, params); };
  await assert.rejects(o.capture(send, "jpeg"), /kept changing while the picture was taken \(the page scrolled/);
});

test("an element click finds its element in its turn, after the action before it", async () => {
  const { runOnTab, agentSide } = await import("../src/browser/actions.js");
  const sent: string[] = [];
  const send = async (method: string, params?: any) => {
    sent.push(method === "Input.dispatchMouseEvent" ? params.type : method);
    if (method === "Runtime.evaluate") return { result: { value: { x: 5, y: 5 } } };
    if (method === "Page.getLayoutMetrics") return { cssVisualViewport: { clientWidth: 800, clientHeight: 600, pageX: 0, pageY: 0, zoom: 1, scale: 1 } };
    if (method === "Page.getFrameTree") return { frameTree: { frame: { loaderId: "L", url: "http://x/" } } };
    return {};
  };
  const side = agentSide(send, () => "tb-1");
  const tab = { send, state: () => ({ tab: "tb-1", url: "http://x/", title: "", loading: false }), diagnostics: () => [],
    navigate: async () => {}, history: async () => {}, waitLoad: async () => ({ tab: "tb-1", url: "", title: "", loading: false }), agent: () => side } as any;
  const dragging = runOnTab(tab, { kind: "drag", tab: "tb-1", path: [{ x: 0, y: 0 }, { x: 200, y: 0 }] } as any);
  const clicking = runOnTab(tab, { kind: "click", tab: "tb-1", ref: "e1" } as any);
  await Promise.all([dragging, clicking]);
  const released = sent.indexOf("mouseReleased");
  const located = sent.indexOf("Runtime.evaluate");
  assert.ok(released >= 0 && located > released, sent.join(" "));
});

test("a drag longer than the move budget keeps every point it was given, in order", () => {
  const path = Array.from({ length: 100 }, (_, i) => ({ x: [0, 150, 350, 200][i % 4], y: i * 3 }));
  const moves = dragMoves(path);
  assert.ok(moves.length <= DRAG_MAX_MOVES, String(moves.length));
  let at = 0;
  for (const p of path.slice(1)) {
    const i = moves.findIndex((m, j) => j >= at && m.x === p.x && m.y === p.y);
    assert.ok(i >= 0, `waypoint ${p.x},${p.y} kept`);
    at = i + 1;
  }
  // The first held move starts near the first point, not somewhere down the path.
  assert.ok(Math.hypot(moves[0].x - path[0].x, moves[0].y - path[0].y) <= 160);
});

test("keys wait for a drag in flight on the same tab", async () => {
  const { runOnTab, agentSide } = await import("../src/browser/actions.js");
  const sent: string[] = [];
  const send = async (method: string, params?: any) => {
    sent.push(method === "Input.dispatchMouseEvent" ? params.type : method === "Input.dispatchKeyEvent" ? `key:${params.type}` : method);
    if (method === "Page.getLayoutMetrics") return { cssVisualViewport: { clientWidth: 800, clientHeight: 600, pageX: 0, pageY: 0, zoom: 1, scale: 1 } };
    if (method === "Page.getFrameTree") return { frameTree: { frame: { loaderId: "L", url: "http://x/" } } };
    return { result: { value: true } };
  };
  const side = agentSide(send, () => "tb-1");
  const tab = { send, state: () => ({ tab: "tb-1", url: "http://x/", title: "", loading: false }), diagnostics: () => [],
    navigate: async () => {}, history: async () => {}, waitLoad: async () => ({ tab: "tb-1", url: "", title: "", loading: false }), agent: () => side } as any;
  const dragging = runOnTab(tab, { kind: "drag", tab: "tb-1", path: [{ x: 0, y: 0 }, { x: 200, y: 0 }] } as any);
  const pressing = runOnTab(tab, { kind: "press", tab: "tb-1", key: "PageDown" } as any);
  const typing = runOnTab(tab, { kind: "type", tab: "tb-1", text: "hi" } as any);
  await Promise.all([dragging, pressing, typing]);
  const released = sent.indexOf("mouseReleased");
  assert.ok(sent.indexOf("key:rawKeyDown") > released && sent.indexOf("Input.insertText") > released, sent.join(" "));
});

test("the visible page's picture comes from a screencast frame unless a cast is streaming the tab", async () => {
  const p = page({});
  const o = new Observations(() => "tb-1");
  const asked: any[] = [];
  const frames = (casting: boolean) => ({ casting: () => casting, oneFrame: async (params: any) => { asked.push(params); return { data: JPEG, metadata: { deviceWidth: 640, deviceHeight: 480 } }; } });
  const a = await o.capture(p.send, "jpeg", undefined, frames(false));
  assert.equal(p.shots.length, 0, "no captureScreenshot");
  // dpr 2: a first frame tells the size (CSS, scrollbars included), the second is asked at it.
  assert.deepEqual(asked.map(x => [x.format, x.maxWidth, x.maxHeight]), [["jpeg", undefined, undefined], ["jpeg", 640, 480]]);
  assert.deepEqual(a.observation!.area, { width: 640, height: 480 });
  await o.capture(p.send, "jpeg", undefined, frames(true));
  assert.equal(p.shots.length, 1, "a cast is streaming: the ordinary picture");
  await o.capture(p.send, "png", undefined, { casting: () => false, oneFrame: async () => null });
  assert.equal(p.shots.length, 2, "no frame came: the ordinary picture");
});

test("scroll and size come from the page's main thread, not the last drawn frame", async () => {
  const { geometry } = await import("../src/browser/observation.js");
  let scrollY = 0;
  const calls: string[] = [];
  const send = async (method: string, params?: any) => {
    calls.push(method);
    // The last drawn frame says the page is still at the top.
    if (method === "Page.getLayoutMetrics") return { cssVisualViewport: { clientWidth: 640, clientHeight: 480, pageX: 0, pageY: 0, zoom: 1, scale: 1 }, visualViewport: { clientWidth: 640 } };
    if (method === "Page.getFrameTree") return { frameTree: { frame: { id: "F", loaderId: "L", url: "http://x/" } } };
    if (method === "Page.createIsolatedWorld") return { executionContextId: 7 };
    if (method === "Runtime.evaluate") { assert.equal(params.contextId, 7); return { result: { value: JSON.stringify({ x: 0, y: scrollY, w: 625, h: 480, s: 1 }) } }; }
    return {};
  };
  const world = {};
  assert.deepEqual((await geometry(send, world)).scroll, { x: 0, y: 0 });
  scrollY = 1400;
  const g = await geometry(send, world);
  assert.deepEqual([g.scroll.y, g.viewport.width], [1400, 625]);
  assert.equal(calls.filter(c => c === "Page.createIsolatedWorld").length, 1, "one world per document");
});

test("a placeholder frame is not a picture: the ordinary picture when no usable frame comes", async () => {
  const p = page({ dpr: 1 } as any);
  const o = new Observations(() => "tb-1");
  const tiny = Buffer.from([0xff, 0xd8, 0xff, 0xc0, 0, 17, 8, 0, 1, 0, 1, 3, 1, 0x22, 0, 2, 0x11, 1, 3, 0x11, 1, 0xff, 0xd9]).toString("base64");
  // The frame source offers a placeholder and then a real frame; the picture takes the first it accepts.
  const offered = [{ data: tiny, metadata: { deviceWidth: 640, deviceHeight: 480 } }, { data: JPEG, metadata: { deviceWidth: 640, deviceHeight: 480 } }];
  const source = (list: any[]) => ({ casting: () => false, oneFrame: async (_p: any, _l: number, accept?: (f: any) => boolean) => list.find(f => !accept || accept(f)) ?? null });
  const a = await o.capture(p.send, "jpeg", undefined, source(offered));
  assert.deepEqual(a.observation!.image, { width: 640, height: 480 });
  assert.equal(p.shots.length, 0);
  await o.capture(p.send, "jpeg", undefined, source([offered[0]]));
  assert.equal(p.shots.length, 1, "only placeholders: the ordinary picture");
});

test("a selector picture waits for a drag in flight on the same tab", async () => {
  const { runOnTab, agentSide } = await import("../src/browser/actions.js");
  const sent: string[] = [];
  const send = async (method: string, params?: any) => {
    sent.push(method === "Input.dispatchMouseEvent" ? params.type : method);
    if (method === "Page.getLayoutMetrics") return { cssVisualViewport: { clientWidth: 640, clientHeight: 480, pageX: 0, pageY: 0, zoom: 1, scale: 1 }, visualViewport: { clientWidth: 640 } };
    if (method === "Page.getFrameTree") return { frameTree: { frame: { loaderId: "L", url: "http://x/" } } };
    if (method === "Runtime.evaluate") return { result: { value: { x: 10, y: 10, width: 50, height: 50 } } };
    if (method === "Page.captureScreenshot") return { data: PNG_1x1 };
    return {};
  };
  const side = agentSide(send, () => "tb-1");
  const tab = { send, state: () => ({ tab: "tb-1", url: "http://x/", title: "", loading: false }), diagnostics: () => [],
    navigate: async () => {}, history: async () => {}, waitLoad: async () => ({ tab: "tb-1", url: "", title: "", loading: false }), agent: () => side } as any;
  const dragging = runOnTab(tab, { kind: "drag", tab: "tb-1", path: [{ x: 0, y: 0 }, { x: 200, y: 0 }] } as any);
  const picture = runOnTab(tab, { kind: "screenshot", tab: "tb-1", selector: "#x" } as any);
  await Promise.all([dragging, picture]);
  assert.ok(sent.indexOf("Runtime.evaluate") > sent.indexOf("mouseReleased"), sent.join(" "));
});

test("a zoomed-out page (a phone's viewport): frames are viewport pixels, the picture's area CSS pixels", async () => {
  const { toViewportPixels } = await import("../src/browser/observation.js");
  // A page laid out at 980 CSS pixels on a 360-pixel phone screen: scale 360/980.
  const scale = 360 / 980;
  const send = async (method: string) => {
    if (method === "Page.getLayoutMetrics") return { cssVisualViewport: { clientWidth: 980, clientHeight: 1742, pageX: 0, pageY: 0, offsetX: 0, offsetY: 0, zoom: 1, scale }, visualViewport: { clientWidth: 360 } };
    if (method === "Page.getFrameTree") return { frameTree: { frame: { loaderId: "L", url: "http://x/" } } };
    return {};
  };
  // A 360×640 frame (JPEG header for 640×480 stands in; only the shape check reads it).
  const frame = Buffer.from([0xff, 0xd8, 0xff, 0xc0, 0, 17, 8, 0x02, 0x80, 0x01, 0x68, 3, 1, 0x22, 0, 2, 0x11, 1, 3, 0x11, 1, 0xff, 0xd9]).toString("base64");
  const o = new Observations(() => "tb-1");
  const shot = await o.capture(send, "jpeg", undefined, { casting: () => false, oneFrame: async () => ({ data: frame, metadata: { deviceWidth: 360, deviceHeight: 640, pageScaleFactor: scale } }) });
  assert.deepEqual(shot.observation!.area, { width: 980, height: 1742 });
  assert.deepEqual(shot.observation!.image, { width: 360, height: 640 });
  // Image pixel 180 is CSS 490.
  assert.deepEqual((await o.resolve(send, shot.observation!.id, [{ x: 180, y: 320 }]))[0], { x: 490, y: 871 });
  assert.deepEqual(toViewportPixels(o.last, { x: 490, y: 0 }), { x: 180, y: 0 });
});

test("a panned zoomed view makes a picture out of date", () => {
  const g = { document: "L", url: "http://x/", viewport: { width: 980, height: 1742 }, scroll: { x: 0, y: 0 }, zoom: 2, dpr: 1, visual: { x: 0, y: 0, width: 490, height: 871, scale: 2 } };
  assert.match(change(g, { ...g, visual: { ...g.visual, x: 200 } })!, /visible part of the page moved/);
});

test("navigation waits for a drag in flight on the same tab", async () => {
  const { runOnTab, agentSide } = await import("../src/browser/actions.js");
  const sent: string[] = [];
  const send = async (method: string, params?: any) => {
    sent.push(method === "Input.dispatchMouseEvent" ? params.type : method);
    if (method === "Page.getLayoutMetrics") return { cssVisualViewport: { clientWidth: 800, clientHeight: 600, pageX: 0, pageY: 0, zoom: 1, scale: 1 } };
    if (method === "Page.getFrameTree") return { frameTree: { frame: { loaderId: "L", url: "http://x/" } } };
    return {};
  };
  const side = agentSide(send, () => "tb-1");
  const tab = { send, state: () => ({ tab: "tb-1", url: "http://x/", title: "", loading: false }), diagnostics: () => [],
    navigate: async () => { sent.push("navigate"); }, history: async () => {}, waitLoad: async () => ({ tab: "tb-1", url: "", title: "", loading: false }), agent: () => side } as any;
  const dragging = runOnTab(tab, { kind: "drag", tab: "tb-1", path: [{ x: 0, y: 0 }, { x: 200, y: 0 }] } as any);
  const going = runOnTab(tab, { kind: "navigate", tab: "tb-1", url: "http://y/" } as any);
  await Promise.all([dragging, going]);
  assert.ok(sent.indexOf("navigate") > sent.indexOf("mouseReleased"), sent.join(" "));
});

test("while the user has control: pictures and reads go on, input and scripts are refused", async () => {
  const { runOnTab, agentSide } = await import("../src/browser/actions.js");
  const sent: string[] = [];
  const send = async (method: string) => {
    sent.push(method);
    if (method === "Page.getLayoutMetrics") return { cssVisualViewport: { clientWidth: 640, clientHeight: 480, pageX: 0, pageY: 0, zoom: 1, scale: 1 }, visualViewport: { clientWidth: 640 } };
    if (method === "Page.getFrameTree") return { frameTree: { frame: { loaderId: "L", url: "http://x/" } } };
    if (method === "Page.captureScreenshot") return { data: PNG_1x1 };
    return { result: { value: 1 } };
  };
  const side = agentSide(send, () => "tb-1");
  const tab = { send, state: () => ({ tab: "tb-1", url: "http://x/", title: "", loading: false }), diagnostics: () => [],
    navigate: async () => {}, history: async () => {}, waitLoad: async () => ({ tab: "tb-1", url: "", title: "", loading: false }), agent: () => side } as any;
  side.input.block("The user has taken control of this tab.");
  const shot = await runOnTab(tab, { kind: "screenshot", tab: "tb-1" } as any);
  assert.equal(shot.kind, "screenshot");
  await assert.rejects(runOnTab(tab, { kind: "eval", tab: "tb-1", expression: "1" } as any), /taken control/);
  await assert.rejects(runOnTab(tab, { kind: "move", tab: "tb-1", x: 1, y: 1 } as any), /taken control/);
  assert.ok(!sent.includes("Input.dispatchMouseEvent"));
});

test("an input action waits at its gate and is refused in words; a read neither waits nor holds the user's input", async () => {
  const t = fakeTab();
  const input = new AgentInput(t.target, fast);
  input.gate = async () => "The user is pressing in this tab.";
  await assert.rejects(input.run(s => click(s, { x: 1, y: 1 }, "left", 1, 0)), /user is pressing/);
  assert.equal(t.mouse().length, 0, "nothing sent");
  let busyDuringRead = true;
  await input.run(async () => { busyDuringRead = input.busy; }, { read: true });
  assert.equal(busyDuringRead, false);
});

test("taking control while an action waits at the gate stops it", async () => {
  const t = fakeTab();
  const input = new AgentInput(t.target, fast);
  input.gate = async stopped => { while (!stopped()) await new Promise(r => setTimeout(r, 5)); return null; };
  const waiting = input.run(s => click(s, { x: 1, y: 1 }, "left", 1, 0));
  await new Promise(r => setTimeout(r, 30));
  input.block("The user has taken control of this tab.");
  await assert.rejects(waiting, /taken control/);
  assert.equal(t.mouse().length, 0, "nothing sent");
});

test("a picture of an element scrolls the page: refused while the user has control", async () => {
  const { runOnTab, agentSide } = await import("../src/browser/actions.js");
  const send = async () => ({});
  const side = agentSide(send, () => "tb-1");
  const tab = { send, state: () => ({ tab: "tb-1", url: "http://x/", title: "", loading: false }), diagnostics: () => [],
    navigate: async () => {}, history: async () => {}, waitLoad: async () => ({ tab: "tb-1", url: "", title: "", loading: false }), agent: () => side } as any;
  side.input.block("The user has taken control of this tab.");
  await assert.rejects(runOnTab(tab, { kind: "screenshot", tab: "tb-1", selector: "#x" } as any), /taken control/);
});
