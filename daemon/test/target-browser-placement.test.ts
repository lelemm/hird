// P733: HIRD's tabs are inactive tabs in one of the profile's windows, focus emulation is held
// only while a cast or an agent uses a tab, and a press that raised a window is said once.
import { test } from "node:test";
import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { EventEmitter } from "node:events";
import { RAISE_NOTICE, TargetBrowserService } from "../src/browser/service.js";
import { BrowserRefusal } from "../src/browser/bridge.js";

interface FakeWindow { id: number; state: string; focused: boolean }
interface FakeTab { tabId: number; windowId: number; url: string; title: string; status: string; active: boolean }

function setup(windows: FakeWindow[], tabs: FakeTab[], features: { tabGroup?: boolean } = {}, create?: () => Promise<never>) {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "tb-place-"));
  const notes: { method: string; params: any }[] = [];
  const service = new TargetBrowserService({ home, env: { HIRDD_TARGET_BROWSERS: "[]" }, log: () => {}, broadcast: (method, params) => notes.push({ method, params }) });
  const bridge = service.bridge as any;
  const id = "p-work";
  bridge.stored.pairings.push({ id, secret: "s", pairedAt: 0, browserVersion: "Work" });
  const calls: { op: string; args: any }[] = [];
  let next = 100;
  const conn: any = Object.assign(new EventEmitter(), {
    pairing: bridge.stored.pairings.find((p: any) => p.id === id), info: { instance: "", extensionVersion: "", browser: "", platform: "", ...features },
    open: true, close: () => {},
    call: async (op: string, args: any) => {
      calls.push({ op, args });
      if (op === "tabs.query") return tabs.map(t => ({ ...t }));
      if (op === "tabs.get") return { ...tabs.find(t => t.tabId === args.tabId)! };
      if (op === "windows.get") { const w = windows.find(x => x.id === args.windowId)!; return { windowId: w.id, state: w.state, focused: w.focused }; }
      if (op === "tabs.create") {
        if (create) return create();
        const t = { tabId: ++next, windowId: args.windowId, url: "about:blank", title: "", status: "complete", active: !!args.active };
        tabs.push(t);
        return { ...t };
      }
      if (op === "windows.create") {
        const w = { id: ++next, state: "normal", focused: !!args.focused };
        windows.push(w);
        const t = { tabId: ++next, windowId: w.id, url: "about:blank", title: "", status: "complete", active: true };
        tabs.push(t);
        return { windowId: w.id, tabs: [t] };
      }
      if (op === "tabs.update") {
        const t = tabs.find(x => x.tabId === args.tabId)!;
        if (args.url) { t.url = args.url; t.title = "Opened"; }
        setTimeout(() => (service as any).onEvent(conn, { name: "tabs.updated", ...t }), 5);
        return { ...t };
      }
      return {};
    },
  });
  service.bridge.connections.set(id, conn);
  const focus = () => calls.filter(c => c.op === "debugger.send" && c.args.method === "Emulation.setFocusEmulationEnabled").map(c => c.args.params.enabled);
  return { service, calls, notes, id, focus, done: async () => { await service.close(); fs.rmSync(home, { recursive: true, force: true }); } };
}

const sleep = (ms: number) => new Promise(r => setTimeout(r, ms));

test("a new tab is an inactive tab in the focused window, and a cast holds focus emulation only while it lasts", async () => {
  const windows = [{ id: 1, state: "normal", focused: false }, { id: 2, state: "normal", focused: true }, { id: 3, state: "minimized", focused: false }];
  const tabs = [
    { tabId: 1, windowId: 1, url: "https://a.example/", title: "A", status: "complete", active: true },
    { tabId: 2, windowId: 2, url: "https://b.example/", title: "B", status: "complete", active: true },
    { tabId: 3, windowId: 3, url: "https://c.example/", title: "C", status: "complete", active: true },
    { tabId: 4, windowId: 3, url: "https://d.example/", title: "D", status: "complete", active: false },
  ];
  const f = setup(windows, tabs);
  try {
    await f.service.use("t1", f.id);
    const opened = await f.service.userTab("t1", { kind: "open", url: "https://example.org/" } as any);
    const created = f.calls.filter(c => c.op === "tabs.create");
    assert.deepEqual(created.map(c => c.args), [{ url: "about:blank", active: false, windowId: 2 }], "inactive, in the focused window");
    assert.ok(!f.calls.some(c => c.op === "windows.create" || (c.op === "tabs.update" && c.args.active !== undefined)), "no window, nothing selected");
    assert.deepEqual(f.focus(), [], "no focus emulation for a tab nobody uses");
    assert.ok(!f.calls.some(c => c.op === "tabs.groupHird"), "an older extension: no group");

    const tab = opened.tabs[0].tab;
    await f.service.cast({ cast: "c1", threadId: "t1", tab, viewport: { width: 400, height: 300, scale: 1, mobile: false, touch: false } } as any);
    assert.deepEqual(f.focus(), [true], "the cast holds it");
    // A press on an inactive tab raises nothing: no notice.
    await f.service.input({ cast: "c1", samples: [{ kind: "mouse", mouse: { t: 1, kind: "down", x: 1, y: 1, button: "left", buttons: 1, clickCount: 1, deltaX: 0, deltaY: 0, modifiers: 0 } }] } as any);
    await sleep(20);
    assert.ok(!f.notes.some(n => n.params?.notice === RAISE_NOTICE));
    // The user selects HIRD's tab in that window and works elsewhere.
    for (const t of tabs) if (t.windowId === 2) t.active = t.url === "about:blank" || t.title === "Opened";
    windows[1].focused = false;
    const press = (t: number) => f.service.input({ cast: "c1", samples: [{ kind: "mouse", mouse: { t, kind: "down", x: 1, y: 1, button: "left", buttons: 1, clickCount: 1, deltaX: 0, deltaY: 0, modifiers: 0 } }] } as any);
    // As on Windows (measured): the press raises nothing, so nothing is said.
    await press(100);
    await sleep(700);
    assert.ok(!f.notes.some(n => n.params?.notice === RAISE_NOTICE), "only a raise that happened is told");
    // As on X11: the press brings the window forward. Said once, after it is seen.
    const conn: any = f.service.bridge.connections.get(f.id);
    const call = conn.call;
    conn.call = async (op: string, args: any) => {
      const r = await call(op, args);
      if (op === "debugger.send" && args.method === "Input.dispatchMouseEvent" && args.params.type === "mousePressed") windows[1].focused = true;
      return r;
    };
    await press(200);
    await sleep(700);
    windows[1].focused = false;
    await press(300);
    await sleep(700);
    assert.equal(f.notes.filter(n => n.params?.notice === RAISE_NOTICE).length, 1, "said once");
    const order = f.calls.map(c => c.op === "debugger.send" ? c.args.method : c.op);
    const firstPress = order.indexOf("Input.dispatchMouseEvent", order.indexOf("tabs.get"));
    assert.ok(order.indexOf("windows.get") < firstPress, "the window is read before the press goes out");
    assert.ok(!f.calls.some(c => c.op === "tabs.update" && c.args.active !== undefined), "the user's selection is never changed");
    await f.service.uncast("c1");
    await sleep(20);
    assert.deepEqual(f.focus(), [true, false], "released when the cast ends");
  } finally {
    await f.done();
  }
});

test("a profile with no window gets an unfocused window of its own", async () => {
  const f = setup([], []);
  try {
    await f.service.use("t1", f.id);
    await f.service.userTab("t1", { kind: "open", url: "https://example.org/" } as any);
    assert.deepEqual(f.calls.filter(c => c.op === "windows.create").map(c => c.args), [{ url: "about:blank", focused: false }]);
    assert.ok(!f.calls.some(c => c.op === "tabs.create"));
  } finally {
    await f.done();
  }
});

test("an unanswered tabs.create is reported, never followed by a window; a refusal falls back", async () => {
  const win = [{ id: 1, state: "normal", focused: true }];
  const tab = [{ tabId: 1, windowId: 1, url: "https://a.example/", title: "A", status: "complete", active: true }];
  const lost = setup(structuredClone(win), structuredClone(tab), {}, () => Promise.reject(new Error("tabs.create: the browser did not answer")));
  try {
    await lost.service.use("t1", lost.id);
    await assert.rejects(lost.service.userTab("t1", { kind: "open", url: "https://example.org/" } as any), /may have opened one/);
    assert.ok(!lost.calls.some(c => c.op === "windows.create"), "no second attempt (invariant 10)");
  } finally {
    await lost.done();
  }
  const refused = setup(structuredClone(win), structuredClone(tab), {}, () => Promise.reject(new BrowserRefusal("Tabs cannot be created in this window")));
  try {
    await refused.service.use("t1", refused.id);
    await refused.service.userTab("t1", { kind: "open", url: "https://example.org/" } as any);
    assert.ok(refused.calls.some(c => c.op === "windows.create"), "a definite refusal opens a window of its own");
  } finally {
    await refused.done();
  }
});

test("a release sent while its press waits for the raise check still comes after it", async () => {
  const windows = [{ id: 1, state: "normal", focused: false }];
  const tabs = [{ tabId: 1, windowId: 1, url: "https://a.example/", title: "A", status: "complete", active: true }];
  const f = setup(windows, tabs);
  try {
    await f.service.use("t1", f.id);
    const opened = await f.service.userTab("t1", { kind: "open", url: "https://example.org/" } as any);
    await f.service.cast({ cast: "c1", threadId: "t1", tab: opened.tabs[0].tab, viewport: { width: 400, height: 300, scale: 1, mobile: false, touch: false } } as any);
    const mouse = (t: number, kind: string) => ({ kind: "mouse", mouse: { t, kind, x: 1, y: 1, button: "left", buttons: kind === "down" ? 1 : 0, clickCount: 1, deltaX: 0, deltaY: 0, modifiers: 0 } });
    // A slow answer to the check (within its 100 ms bound).
    const conn: any = f.service.bridge.connections.get(f.id);
    const call = conn.call;
    conn.call = async (op: string, args: any) => { if (op === "tabs.get") await sleep(80); return call(op, args); };
    // Two batches at once, the press first.
    await Promise.all([f.service.input({ cast: "c1", samples: [mouse(1, "down")] } as any), f.service.input({ cast: "c1", samples: [mouse(20, "up")] } as any)]);
    await sleep(150);
    const types = f.calls.filter(c => c.op === "debugger.send" && c.args.method === "Input.dispatchMouseEvent").map(c => c.args.params.type);
    assert.deepEqual(types, ["mousePressed", "mouseReleased"]);
  } finally {
    await f.done();
  }
});

test("an extension with tab groups puts HIRD's new tab in the HIRD group (P736)", async () => {
  const f = setup([{ id: 1, state: "normal", focused: true }], [{ tabId: 1, windowId: 1, url: "https://a.example/", title: "A", status: "complete", active: true }], { tabGroup: true });
  try {
    await f.service.use("t1", f.id);
    await f.service.userTab("t1", { kind: "open", url: "https://example.org/" } as any);
    const created = f.calls.find(c => c.op === "tabs.create")!;
    const grouped = f.calls.filter(c => c.op === "tabs.groupHird");
    assert.equal(grouped.length, 1);
    assert.ok(f.calls.indexOf(grouped[0]) > f.calls.indexOf(created), "grouped once made");
  } finally {
    await f.done();
  }
});

test("a press held behind slow input is checked once it reached the browser", async () => {
  const windows = [{ id: 1, state: "normal", focused: false }];
  const tabs = [{ tabId: 1, windowId: 1, url: "https://a.example/", title: "A", status: "complete", active: false }];
  const f = setup(windows, tabs);
  try {
    await f.service.use("t1", f.id);
    const opened = await f.service.userTab("t1", { kind: "open", url: "https://example.org/" } as any);
    await f.service.cast({ cast: "c1", threadId: "t1", tab: opened.tabs[0].tab, viewport: { width: 400, height: 300, scale: 1, mobile: false, touch: false } } as any);
    for (const t of tabs) t.active = t.tabId !== 1;
    const conn: any = f.service.bridge.connections.get(f.id);
    const call = conn.call;
    conn.call = async (op: string, args: any) => {
      // A move the page answers slowly, then the press, which raises the window (as on X11).
      if (op === "debugger.send" && args.params?.type === "mouseMoved") await sleep(900);
      const r = await call(op, args);
      if (op === "debugger.send" && args.params?.type === "mousePressed") windows[0].focused = true;
      return r;
    };
    const m = (t: number, kind: string) => ({ kind: "mouse", mouse: { t, kind, x: 1, y: 1, button: "left", buttons: kind === "down" ? 1 : 0, clickCount: 1, deltaX: 0, deltaY: 0, modifiers: 0 } });
    await f.service.input({ cast: "c1", samples: [m(1, "move"), m(2, "down")] } as any);
    await sleep(2200);
    assert.equal(f.notes.filter(n => n.params?.notice === RAISE_NOTICE).length, 1);
  } finally {
    await f.done();
  }
});
