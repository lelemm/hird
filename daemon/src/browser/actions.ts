// Agents' browser tools carried out in the target browser (P638), through the extension's
// `chrome.debugger`. This is the window host's logic (crates/hird-app/src/preview_agent.rs,
// `mod engine`) in TypeScript, so a tool behaves and fails the same whichever host serves it.
import type {
  BrowserAction, BrowserCallResult, BrowserConsole, BrowserScreenshot, BrowserNetwork, BrowserNetworkEntry, BrowserTab,
} from "../protocol/generated/types.js";
import { RpcError } from "../protocol/rpc.js";
import { CENTER_JS, FOCUS_JS, RECT_JS, SNAPSHOT_JS } from "./page-scripts.js";
import { AgentInput, buttonName, click, drag, modifierMask, move, wheel, type Point, type Steps } from "./agent-input.js";
import { Observations } from "./observation.js";

/** An agent's input queue and pictures on one tab. */
export interface AgentSide { input: AgentInput; pictures: Observations }
export function agentSide(send: (method: string, params?: Record<string, unknown>) => Promise<any>, tab: () => string): AgentSide {
  return { input: new AgentInput({ send }), pictures: new Observations(tab) };
}

/** How long `open` and `navigate` wait for the load before answering `loading: true`. */
export const LOAD_LIMIT_MS = 20_000;
/** A load that never showed as busy is taken as finished after this long idle. */
export const LOAD_GRACE_MS = 1_500;
const MAX_ENTRIES = 500;
const MAX_TEXT = 2000;

export function noTab(tab: string): RpcError {
  return new RpcError("invalid_params", `There is no tab ${tab} in this thread; see browser_list.`);
}
function pageError(message: string): RpcError {
  return new RpcError("invalid_params", message);
}

/** The address rules of the window's browser (`preview_controller::address`). */
export function address(input: string): string {
  const s = input.trim();
  const number = s.startsWith(":") ? s.slice(1) : s;
  let text: string;
  if (number && /^[0-9]+$/.test(number)) {
    const port = Number(number);
    if (!(port > 0 && port < 65536)) throw pageError("Invalid port");
    text = `http://localhost:${port}/`;
  } else {
    text = s.includes("://") ? s : `http://${s}`;
  }
  let url: URL;
  try { url = new URL(text); } catch (e) { throw pageError((e as Error).message); }
  if (url.protocol === "file:") {
    throw pageError("Enter an HTTP or HTTPS address. For generated HTML, open its file card or create one with present_artifact.");
  }
  if ((url.protocol !== "http:" && url.protocol !== "https:") || !url.hostname || url.username || url.password) {
    throw pageError("Enter an HTTP or HTTPS address");
  }
  return url.toString();
}

/** `Input.dispatchKeyEvent` down and up for `Control+Shift+a`-style names. */
export function keyEvents(name: string): Record<string, unknown>[] {
  const parts = name.split("+");
  if (name.endsWith("++")) { parts.pop(); parts[parts.length - 1] = "+"; }
  const key = parts.pop();
  if (!key) throw pageError("No key named.");
  let modifiers = 0;
  for (const m of parts) {
    const v = ({ alt: 1, option: 1, control: 2, ctrl: 2, meta: 4, cmd: 4, command: 4, shift: 8 } as Record<string, number>)[m.toLowerCase()];
    if (v === undefined) throw pageError(`Unknown modifier ${m}; use Alt, Control, Meta or Shift.`);
    modifiers |= v;
  }
  const named: [string, string, number, string][] = [
    ["Enter", "Enter", 13, "\r"], ["Tab", "Tab", 9, ""], ["Escape", "Escape", 27, ""], ["Backspace", "Backspace", 8, ""],
    ["Delete", "Delete", 46, ""], ["Insert", "Insert", 45, ""], ["ArrowLeft", "ArrowLeft", 37, ""], ["ArrowUp", "ArrowUp", 38, ""],
    ["ArrowRight", "ArrowRight", 39, ""], ["ArrowDown", "ArrowDown", 40, ""], ["Home", "Home", 36, ""], ["End", "End", 35, ""],
    ["PageUp", "PageUp", 33, ""], ["PageDown", "PageDown", 34, ""], ["Space", "Space", 32, " "],
  ];
  let k: string, code: string, vk: number, text: string;
  const hit = named.find(([n]) => n.toLowerCase() === key.toLowerCase() || (key === "Esc" && n === "Escape"));
  const fn = /^[Ff]([0-9]+)$/.exec(key);
  if (hit) {
    [k, code, vk, text] = hit;
  } else if (fn && Number(fn[1]) >= 1 && Number(fn[1]) <= 12) {
    k = code = `F${Number(fn[1])}`; vk = 111 + Number(fn[1]); text = "";
  } else {
    const chars = [...key];
    if (chars.length !== 1) {
      throw pageError(`Unknown key ${key}; use a single character or a name like Enter, Tab, Escape, ArrowDown, F5.`);
    }
    const c = chars[0];
    code = /^[A-Za-z]$/.test(c) ? `Key${c.toUpperCase()}` : /^[0-9]$/.test(c) ? `Digit${c}` : "";
    vk = /^[A-Za-z0-9]$/.test(c) ? c.toUpperCase().charCodeAt(0) : 0;
    k = c; text = c;
  }
  // Text is produced only without command modifiers, as on a keyboard.
  if (modifiers & 7) text = "";
  const down: Record<string, unknown> = { type: text ? "keyDown" : "rawKeyDown", key: k, code, windowsVirtualKeyCode: vk, modifiers };
  if (text) { down.text = text; down.unmodifiedText = text; }
  return [down, { type: "keyUp", key: k, code, windowsVirtualKeyCode: vk, modifiers }];
}

function clip(s: string): string {
  if (s.length <= MAX_TEXT) return s;
  return s.slice(0, MAX_TEXT) + "…";
}

/** A tab's numbered DevTools events (console, exceptions, network), as the window keeps them. */
export type Diagnostic = [number, { method: string; params: Record<string, any> }];

/** Console messages and uncaught exceptions after `cursor`. */
export function consoleEntries(events: Diagnostic[], cursor: number): BrowserConsole {
  const next = Math.max(cursor, events.length ? events[events.length - 1][0] : cursor);
  let entries = events.filter(([n]) => n > cursor).flatMap(([, v]) => {
    const p = v.params ?? {};
    if (v.method === "Runtime.consoleAPICalled") {
      const text = Array.isArray(p.args) ? p.args.map((a: any) =>
        typeof a.value === "string" ? a.value
          : a.value === undefined || a.value === null ? (a.description ?? a.type ?? "")
          : JSON.stringify(a.value)).join(" ") : "";
      return [{ level: typeof p.type === "string" ? p.type : "log", text: clip(text) }];
    }
    if (v.method === "Runtime.exceptionThrown") {
      const d = p.exceptionDetails ?? {};
      return [{ level: "exception", text: clip(d.exception?.description ?? d.text ?? "Uncaught exception") }];
    }
    return [];
  });
  if (entries.length > MAX_ENTRIES) entries = entries.slice(entries.length - MAX_ENTRIES);
  return { entries, cursor: next };
}

/** Requests with an event after `cursor`; earlier events of a request fill in its URL and method. */
export function networkEntries(events: Diagnostic[], cursor: number): BrowserNetwork {
  const next = Math.max(cursor, events.length ? events[events.length - 1][0] : cursor);
  const requests = new Map<string, { last: number; entry: BrowserNetworkEntry; start?: number }>();
  for (const [n, v] of events) {
    if (!v.method.startsWith("Network.")) continue;
    const p = v.params ?? {};
    if (typeof p.requestId !== "string") continue;
    let r = requests.get(p.requestId);
    if (!r) { r = { last: n, entry: { url: "", method: "" } }; requests.set(p.requestId, r); }
    r.last = n;
    const ms = (end: unknown) => typeof end === "number" && r!.start !== undefined ? Math.trunc(Math.max(0, end - r!.start) * 1000) : undefined;
    switch (v.method) {
      case "Network.requestWillBeSent":
        r.entry.url = clip(String(p.request?.url ?? ""));
        r.entry.method = String(p.request?.method ?? "");
        r.start = typeof p.timestamp === "number" ? p.timestamp : undefined;
        break;
      case "Network.responseReceived":
        if (typeof p.response?.status === "number" && p.response.status >= 0 && p.response.status <= 65535) r.entry.status = p.response.status;
        if (!r.entry.url) r.entry.url = clip(String(p.response?.url ?? ""));
        break;
      case "Network.loadingFinished": { const d = ms(p.timestamp); if (d !== undefined) r.entry.durationMs = d; break; }
      case "Network.loadingFailed": {
        const d = ms(p.timestamp); if (d !== undefined) r.entry.durationMs = d;
        r.entry.error = typeof p.errorText === "string" ? p.errorText : "failed";
        break;
      }
    }
  }
  let entries = [...requests.values()].filter(r => r.last > cursor).map(r => r.entry);
  if (entries.length > MAX_ENTRIES) entries = entries.slice(entries.length - MAX_ENTRIES);
  return { entries, cursor: next };
}

/** What `hirdd` needs from one profile's extension to carry out the tools on a tab. */
export interface TabDriver {
  /** A DevTools command on the tab, through `chrome.debugger`. */
  send(method: string, params?: Record<string, unknown>): Promise<any>;
  state(): BrowserTab;
  diagnostics(): Diagnostic[];
  navigate(url: string): Promise<void>;
  history(step: "back" | "forward" | "reload"): Promise<void>;
  /** Resolves when the tab's load settled or the bound passed. */
  waitLoad(sinceMs: number): Promise<BrowserTab>;
  /** The agent's input queue and pictures on this tab. */
  agent(): AgentSide;
  /** Fresh frames for the agent's pictures, where the host can make them. */
  frames?(): import("./observation.js").FrameSource;
}

/** `Runtime.evaluate` of a page function applied to JSON arguments. */
function callExpr(fn: string, args: unknown): Record<string, unknown> {
  return { expression: `(${fn})(${JSON.stringify(args)})`, returnByValue: true, awaitPromise: true };
}

async function evaluated(tab: TabDriver, params: Record<string, unknown>): Promise<any> {
  let reply: any;
  try {
    reply = await tab.send("Runtime.evaluate", params);
  } catch (e) {
    throw new RpcError("internal_error", `The browser refused: ${(e as Error).message}`);
  }
  if (reply?.exceptionDetails) {
    const d = reply.exceptionDetails;
    const text: string = d.exception?.description ?? d.text ?? "The page threw an exception.";
    throw pageError(text.split("\n")[0]);
  }
  return reply?.result?.value ?? null;
}

async function cdp(tab: TabDriver, method: string, params: Record<string, unknown>): Promise<any> {
  try {
    return await tab.send(method, params);
  } catch (e) {
    throw new RpcError("internal_error", `The browser refused: ${(e as Error).message}`);
  }
}

/** The viewport centre of a snapshot ref or selector, scrolled into view. */
async function centre(tab: TabDriver, ref: string | null | undefined, selector: string | null | undefined): Promise<Point> {
  const r = await evaluated(tab, callExpr(CENTER_JS, { ref: ref ?? null, selector: selector ?? null }));
  return { x: Number(r?.x ?? 0), y: Number(r?.y ?? 0) };
}

function integer(v: unknown, what: string): number {
  if (typeof v !== "number" || !Number.isInteger(v)) throw pageError(`${what} is an integer.`);
  return v;
}

/** A pointer action through the tab's agent input, with the picture asked for after it. */
async function pointer(tab: TabDriver, o: { observation?: string | null; observe?: boolean | null }, points: Point[] | (() => Promise<Point[]>),
  act: (steps: Steps, at: Point[]) => Promise<void>): Promise<{ picture?: BrowserScreenshot }> {
  const side = tab.agent();
  await side.input.run(async steps => {
    // Resolved inside the queue, so an earlier action's scroll counts against this one's picture,
    // and an element is found (and scrolled into view) right before it is clicked.
    const at = Array.isArray(points) ? await side.pictures.resolve(tab.send, o.observation, points) : await points();
    steps.check();
    await act(steps, at);
  });
  if (!o.observe) return {};
  await side.pictures.settle(tab.send);
  return { picture: await shoot(side, () => side.pictures.capture(tab.send, "jpeg", undefined, tab.frames?.())) };
}

/** An agent's picture never shows the agent's own cursor (P735). */
function shoot<T>(side: AgentSide, f: () => Promise<T>): Promise<T> {
  return side.input.cursor ? side.input.cursor.without(f) : f();
}

/** One action on an existing tab of the calling thread (everything but `list` and `open`). */
export async function runOnTab(tab: TabDriver, action: BrowserAction): Promise<BrowserCallResult> {
  const state = tab.state();
  const kind = action.kind;
  if (kind === "close" || kind === "list" || kind === "open") throw new RpcError("internal_error", "unexpected browser action");
  if (kind === "navigate") {
    const url = action.url !== undefined && action.url !== null ? address(action.url) : null;
    const step = action.history === "back" || action.history === "forward" || action.history === "reload" ? action.history : null;
    if (!url && !step) throw pageError("Give url, or history back, forward or reload.");
    // Leaving the page takes its turn in the tab's input queue: a drag in flight finishes (or is
    // released) on the document it started on.
    let started = 0;
    await tab.agent().input.run(async () => {
      started = Date.now();
      if (url) await tab.navigate(url);
      else await tab.history(step!);
    });
    return { kind: "navigate", ...(await tab.waitLoad(started)) };
  }
  if (kind === "console") return { kind, ...consoleEntries(tab.diagnostics(), action.cursor ?? 0) };
  if (kind === "network") return { kind, ...networkEntries(tab.diagnostics(), action.cursor ?? 0) };
  if (!state.url) throw pageError("The tab has no page; use browser_navigate first.");
  switch (kind) {
    case "snapshot":
      return { kind, tree: String(await evaluated(tab, callExpr(SNAPSHOT_JS, {})) ?? "") };
    case "screenshot": {
      const format = action.format ?? "png";
      if (format !== "png" && format !== "jpeg") throw pageError("format is png or jpeg.");
      // A picture takes its turn in the tab's input queue: finding an element scrolls the page,
      // which must not happen under a drag, and a picture taken mid-drag would show it half done.
      const side = tab.agent();
      return { kind, ...(await side.input.run(async () => {
        let area: { x: number; y: number; width: number; height: number } | undefined;
        if (action.selector) {
          // RECT_JS gives page coordinates; the picture's origin is in viewport coordinates.
          const r = await evaluated(tab, callExpr(RECT_JS, { ref: null, selector: action.selector }));
          const scroll = await evaluated(tab, { expression: "({ x: scrollX, y: scrollY })", returnByValue: true });
          area = { x: Number(r.x) - Number(scroll?.x ?? 0), y: Number(r.y) - Number(scroll?.y ?? 0), width: Number(r.width), height: Number(r.height) };
        }
        return shoot(side, () => side.pictures.capture(tab.send, format, area, tab.frames?.()));
      // A picture of the page is a read; finding an element scrolls the page, which is input:
      // refused while the user has control, and it waits for the user's press like a click.
      }, { read: !action.selector })) };
    }
    case "click": {
      // A click by ref or selector finds its element in its turn in the queue; a point is used as given.
      const point = action.x !== undefined && action.x !== null && action.y !== undefined && action.y !== null ? { x: action.x, y: action.y } : null;
      await tab.agent().input.run(async s => click(s, point ?? await centre(tab, action.ref, action.selector), "left", 1, 0));
      return { kind };
    }
    case "pointerClick": {
      const button = buttonName(action.button);
      const count = action.count ?? 1;
      if (!Number.isInteger(count) || count < 1 || count > 3) throw pageError("count is 1, 2 or 3.");
      const modifiers = modifierMask(action.modifiers);
      const atPoint = action.x !== undefined && action.x !== null && action.y !== undefined && action.y !== null;
      if (!atPoint && action.observation) throw pageError("observation goes with x and y, not with ref or selector.");
      const r = await pointer(tab, action, atPoint ? [{ x: action.x!, y: action.y! }] : async () => [await centre(tab, action.ref, action.selector)],
        (s, at) => click(s, at[0], button, count, modifiers));
      return { kind, ...r };
    }
    case "move": {
      const modifiers = modifierMask(action.modifiers);
      const p = { x: integer(action.x, "x"), y: integer(action.y, "y") };
      return { kind, ...(await pointer(tab, action, [p], (s, at) => move(s, at[0], modifiers))) };
    }
    case "scroll": {
      const modifiers = modifierMask(action.modifiers);
      const p = { x: integer(action.x, "x"), y: integer(action.y, "y") };
      const dx = integer(action.dx ?? 0, "dx"), dy = integer(action.dy ?? 0, "dy");
      if (!dx && !dy) throw pageError("Give dx or dy.");
      return { kind, ...(await pointer(tab, action, [p], (s, at) => wheel(s, at[0], dx, dy, modifiers))) };
    }
    case "drag": {
      const button = buttonName(action.button);
      const modifiers = modifierMask(action.modifiers);
      if (!Array.isArray(action.path) || action.path.length < 2 || action.path.length > 100) throw pageError("path has 2 to 100 points.");
      const path = action.path.map((p, i) => ({ x: integer(p?.x, `path[${i}].x`), y: integer(p?.y, `path[${i}].y`) }));
      return { kind, ...(await pointer(tab, action, path, (s, at) => drag(s, at, button, modifiers))) };
    }
    // Keyboard input, its focusing and scrolling included, takes its turn in the tab's input
    // queue too, so it never lands in the middle of a drag.
    case "type":
      await tab.agent().input.run(async () => {
        await evaluated(tab, callExpr(FOCUS_JS, { ref: action.ref ?? null, selector: action.selector ?? null, clear: action.clear ?? false, empty: action.text === "" }));
        if (action.text) await cdp(tab, "Input.insertText", { text: action.text });
      });
      return { kind };
    case "press": {
      const events = keyEvents(action.key);
      await tab.agent().input.run(async () => {
        if (action.ref || action.selector) {
          await evaluated(tab, callExpr(FOCUS_JS, { ref: action.ref ?? null, selector: action.selector ?? null, clear: false, empty: true }));
        }
        for (const e of events) await cdp(tab, "Input.dispatchKeyEvent", e);
      });
      return { kind };
    }
    case "eval": {
      // A script can do anything a click can: refused while the user has taken control (P735).
      // Reading the outline (`snapshot`, sensitive fields masked, P731) and pictures stay allowed.
      const blocked = tab.agent().input.blockedReason;
      if (blocked) throw new RpcError("invalid_params", blocked);
      return { kind, value: await evaluated(tab, { expression: action.expression, returnByValue: true, awaitPromise: true, userGesture: true }) };
    }
  }
  throw new RpcError("method_not_found", `this target does not know the browser action ${(action as { kind: string }).kind}`);
}
