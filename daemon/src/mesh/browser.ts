import type { BrowserAction, BrowserButton, BrowserCallParams, BrowserCallResult, BrowserModifier, BrowserScreenshot } from "../protocol/generated/types.js";
import { RpcError } from "../protocol/rpc.js";
import type { MeshToolResult } from "../providers/types.js";
import type { ToolDef } from "./tools.js";
import { describe } from "../browser/observation.js";

const tab = { type: "string", minLength: 1, description: "Tab id from browser_list or browser_open." };
const cursor = { type: "integer", minimum: 0, description: "Cursor from the previous read." };
const url = { type: "string", minLength: 1, description: "A URL, host:port, or a bare port (5173 means http://localhost:5173/). localhost is this machine." };
const ref = { type: "string", minLength: 1, description: "Element reference from browser_snapshot." };
const selector = { type: "string", minLength: 1, description: "CSS selector; the first match is used." };
const point = (axis: string) => ({ type: "integer", description: `${axis} position in CSS pixels from the top left of the visible page, with ${axis === "Horizontal" ? "y" : "x"}; with observation, in that picture's pixels.` });
const at = (axis: string) => ({ type: "integer", minimum: 0, description: `${axis} position: in the pixels of the picture named by observation, else in CSS pixels from the top left of the visible page.` });
const observation = { type: "string", minLength: 1, description: "The picture (from browser_screenshot or observe) your coordinates refer to. The action is refused, and nothing is done, if the page navigated, resized or scrolled since it was taken." };
const observe = { type: "boolean", description: "Return a new JPEG picture of the page, with its observation, after the action." };
const modifiers = { type: "array", items: { type: "string", enum: ["alt", "control", "meta", "shift"] }, uniqueItems: true, description: "Keys held during the action." };
const button = { type: "string", enum: ["left", "right", "middle"], description: "Mouse button; left if not given." };

function tool(kind: BrowserAction["kind"], description: string, properties: Record<string, unknown>, required = "tab" in properties ? ["tab"] : []): ToolDef {
  return {
    name: "browser_" + kind,
    description: description + " Tabs belong to your thread and see the network from this machine.",
    inputSchema: { type: "object", properties, required, additionalProperties: false },
  };
}

export const BROWSER_TOOLS = [
  tool("list", "List the thread's open tabs.", {}),
  tool("open", "Open a tab in the thread's browser area without switching the user's view; waits (bounded) for the page to load and returns the tab.", { url }, ["url"]),
  tool("close", "Close a tab.", { tab }),
  tool("navigate", "Load a URL in a tab, or go back, forward, or reload; waits (bounded) for the load and returns the tab (loading true if it had not finished).",
    { tab, url, history: { type: "string", enum: ["back", "forward", "reload"] } }),
  tool("snapshot", "Read a tab's accessible text tree, with element references for click, type and press.", { tab }),
  tool("screenshot", "Capture the visible page or a matching element. Returns the image and its observation: what part of the page it shows, so you can act on its pixels with x, y and observation. jpeg is at CSS size (one image pixel per CSS pixel) and smaller; png is at device pixels.",
    { tab, selector: { type: "string" }, format: { type: "string", enum: ["png", "jpeg"], description: "png if not given." } }),
  tool("click", "Click an element (by ref or selector) or a point (x and y), with any button, as a double or triple click, with modifier keys. These are real input events.",
    { tab, ref, selector, x: point("Horizontal"), y: point("Vertical"), button, count: { type: "integer", minimum: 1, maximum: 3, description: "2 for a double click, 3 for a triple click; 1 if not given." }, modifiers, observation, observe }),
  tool("move", "Move the mouse pointer to a point (hover), as a real input event.", { tab, x: at("Horizontal"), y: at("Vertical"), modifiers, observation, observe }, ["tab", "x", "y"]),
  tool("scroll", "Turn the mouse wheel over a point, by CSS pixels: dy positive scrolls down, dx positive scrolls right. Scrolling makes earlier pictures out of date; pass observe to get a new one.",
    { tab, x: at("Horizontal"), y: at("Vertical"), dx: { type: "integer" }, dy: { type: "integer" }, modifiers, observation, observe }, ["tab", "x", "y"]),
  tool("drag", "Press a mouse button at the first point, move through the others with it held, and release at the last (drag and drop, sliders, drawing, selecting text).",
    { tab, path: { type: "array", minItems: 2, maxItems: 100, items: { type: "object", properties: { x: { type: "integer", minimum: 0 }, y: { type: "integer", minimum: 0 } }, required: ["x", "y"], additionalProperties: false }, description: "Points, in the same coordinates as x and y." }, button, modifiers, observation, observe }, ["tab", "path"]),
  tool("type", "Type text into an element (by ref or selector), or into the focused element.",
    { tab, text: { type: "string" }, ref, selector, clear: { type: "boolean", description: "Replace the current value instead of appending." } }, ["tab", "text"]),
  tool("press", "Press a key, with modifiers joined by + (Enter, Tab, Escape, ArrowDown, Control+a); focuses an element first when ref or selector is given.",
    { tab, key: { type: "string", minLength: 1 }, ref, selector }, ["tab", "key"]),
  tool("eval", "Run a JavaScript expression in the page (a promise is awaited) and return its JSON value.", { tab, expression: { type: "string", minLength: 1 } }, ["tab", "expression"]),
  tool("console", "Read console messages and uncaught exceptions.", { tab, cursor }),
  tool("network", "Read recent request metadata and failures.", { tab, cursor }),
];

function invalid(message: string): never {
  throw new RpcError("invalid_params", message);
}
function text(a: Record<string, unknown>, key: string, required = false): string | undefined {
  const v = a[key];
  if (v === undefined && !required) return undefined;
  if (typeof v !== "string" || (!v && key !== "text")) invalid(`Expected a string ${key}.`);
  return v;
}
function element(a: Record<string, unknown>): { ref?: string; selector?: string } {
  const r = text(a, "ref"), selector = text(a, "selector");
  if (r !== undefined && selector !== undefined) invalid("Give ref or selector, not both.");
  return { ...(r !== undefined ? { ref: r } : {}), ...(selector !== undefined ? { selector } : {}) };
}

/** Builds the wire action; the thread id is never taken from the arguments. */
export function parseAction(def: ToolDef, a: Record<string, unknown>): BrowserAction {
  if (Object.keys(a).some(k => !Object.hasOwn(def.inputSchema.properties, k))) {
    invalid("Unexpected browser tool argument.");
  }
  const kind = def.name.slice("browser_".length) as BrowserAction["kind"];
  const pointerOptions = () => {
    if (a.observation !== undefined && (typeof a.observation !== "string" || !a.observation)) invalid("observation is a picture id like o3.");
    if (a.observe !== undefined && typeof a.observe !== "boolean") invalid("observe is a boolean.");
    let mods: BrowserModifier[] | undefined;
    if (a.modifiers !== undefined) {
      if (!Array.isArray(a.modifiers) || a.modifiers.some(m => !["alt", "control", "meta", "shift"].includes(m as string))) invalid("modifiers are alt, control, meta and shift.");
      mods = [...new Set(a.modifiers as BrowserModifier[])];
    }
    return {
      ...(mods ? { modifiers: mods } : {}),
      ...(a.observation !== undefined ? { observation: a.observation as string } : {}),
      ...(a.observe !== undefined ? { observe: a.observe as boolean } : {}),
    };
  };
  const button = (): BrowserButton | undefined => {
    if (a.button === undefined) return undefined;
    if (a.button !== "left" && a.button !== "right" && a.button !== "middle") invalid("button is left, right or middle.");
    return a.button;
  };
  const int = (v: unknown, what: string, min?: number): number => {
    if (typeof v !== "number" || !Number.isInteger(v) || (min !== undefined && v < min)) invalid(`${what} is an integer${min !== undefined ? ` of at least ${min}` : ""}.`);
    return v;
  };
  if (kind === "list") return { kind };
  if (kind === "open") return { kind, url: text(a, "url", true)! };
  if (typeof a.tab !== "string" || !a.tab) invalid("A tab id is required.");
  const tab = a.tab;
  switch (kind) {
    case "close":
    case "snapshot":
      return { kind, tab };
    case "screenshot":
      if (a.selector !== undefined && typeof a.selector !== "string") invalid("Expected a CSS selector.");
      if (a.format !== undefined && a.format !== "png" && a.format !== "jpeg") invalid("format is png or jpeg.");
      return { kind, tab, selector: a.selector as string | undefined, ...(a.format === "jpeg" ? { format: "jpeg" as const } : {}) };
    case "navigate": {
      const to = text(a, "url"), history = a.history;
      if (history !== undefined && history !== "back" && history !== "forward" && history !== "reload") invalid("history is back, forward or reload.");
      if ((to === undefined) === (history === undefined)) invalid("Give exactly one of url and history.");
      return to !== undefined ? { kind, tab, url: to } : { kind, tab, history: history as "back" | "forward" | "reload" };
    }
    case "click": {
      const target = element(a);
      const xy = [a.x, a.y];
      if (xy.some(v => v !== undefined && (typeof v !== "number" || !Number.isInteger(v)))) invalid("x and y are integers.");
      const atPoint = a.x !== undefined || a.y !== undefined;
      if (atPoint && (a.x === undefined || a.y === undefined)) invalid("Give both x and y.");
      if (atPoint === (Object.keys(target).length > 0)) invalid("Give one of ref, selector, or x and y.");
      const b = button(), opts = pointerOptions();
      if (a.count !== undefined && (int(a.count, "count", 1) > 3)) invalid("count is 1, 2 or 3.");
      if (opts.observation !== undefined && !atPoint) invalid("observation goes with x and y, not with ref or selector.");
      // A plain left click stays `click`, which every host knows; anything more is `pointerClick`,
      // which a host that predates it refuses rather than doing a plain left click instead.
      if (b === undefined && a.count === undefined && Object.keys(opts).length === 0) {
        return atPoint ? { kind, tab, x: a.x as number, y: a.y as number } : { kind, tab, ...target };
      }
      return {
        kind: "pointerClick", tab, ...(atPoint ? { x: a.x as number, y: a.y as number } : target),
        ...(b ? { button: b } : {}), ...(a.count !== undefined ? { count: a.count as number } : {}), ...opts,
      };
    }
    case "move":
      return { kind, tab, x: int(a.x, "x", 0), y: int(a.y, "y", 0), ...pointerOptions() };
    case "scroll": {
      const dx = a.dx === undefined ? 0 : int(a.dx, "dx"), dy = a.dy === undefined ? 0 : int(a.dy, "dy");
      if (!dx && !dy) invalid("Give dx or dy.");
      return { kind, tab, x: int(a.x, "x", 0), y: int(a.y, "y", 0), dx, dy, ...pointerOptions() };
    }
    case "drag": {
      if (!Array.isArray(a.path) || a.path.length < 2 || a.path.length > 100) invalid("path has 2 to 100 points.");
      const path = (a.path as unknown[]).map((p, i) => {
        if (!p || typeof p !== "object" || Object.keys(p).some(k => k !== "x" && k !== "y")) invalid(`path[${i}] is {x, y}.`);
        const q = p as Record<string, unknown>;
        return { x: int(q.x, `path[${i}].x`, 0), y: int(q.y, `path[${i}].y`, 0) };
      });
      const b = button();
      return { kind, tab, path, ...(b ? { button: b } : {}), ...pointerOptions() };
    }
    case "type":
      if (a.clear !== undefined && typeof a.clear !== "boolean") invalid("clear is a boolean.");
      return { kind, tab, text: text(a, "text", true)!, ...element(a), ...(a.clear !== undefined ? { clear: a.clear as boolean } : {}) };
    case "press":
      return { kind, tab, key: text(a, "key", true)!, ...element(a) };
    case "eval":
      return { kind, tab, expression: text(a, "expression", true)! };
    case "console":
    case "network":
      if (a.cursor !== undefined && (typeof a.cursor !== "number" || !Number.isSafeInteger(a.cursor) || a.cursor < 0)) {
        invalid("Expected a nonnegative integer cursor.");
      }
      return { kind, tab, cursor: a.cursor as number | undefined };
  }
  invalid("Unknown browser tool.");
}

/** An image result, checked, with its observation in words. */
function picture(p: BrowserScreenshot, lead = ""): MeshToolResult {
  const jpeg = p.format === "jpeg";
  const bytes = typeof p.data === "string" ? Buffer.from(p.data, "base64") : Buffer.alloc(0);
  const magic = jpeg ? bytes.subarray(0, 3).equals(Buffer.from("ffd8ff", "hex")) : bytes.subarray(0, 8).equals(Buffer.from("89504e470d0a1a0a", "hex"));
  if (!magic || bytes.toString("base64") !== p.data) throw new Error(`The window returned an invalid ${jpeg ? "JPEG" : "PNG"} image block.`);
  // A host that predates observations sends the picture alone, as before.
  const words = p.observation ? describe(p.observation) : "";
  const caption = [lead, words].filter(Boolean).join(" ");
  return { isError: false, text: caption, ...(caption ? { caption } : {}), image: { type: "image", mimeType: jpeg ? "image/jpeg" : "image/png", data: p.data } };
}

/** What an agent is told when nothing can open a browser for its thread: what to do, never why
 *  a window's own engine failed (a runtime file path means nothing to it). */
export function noBrowserText(machine: string): string {
  return `No browser is available for this thread: pair a browser profile on ${machine} (HIRD Settings → Browsers) and keep it open, or open a HIRD window whose browser works. Ask the user, or carry on without a browser.`;
}

export async function inspectBrowser(
  def: ToolDef, args: Record<string, unknown>, threadId: string,
  request: ((p: BrowserCallParams) => Promise<unknown>) | null, acceptsImage: () => Promise<boolean>,
  machine = "this machine",
): Promise<MeshToolResult> {
  if (!request) throw new RpcError("no_window", noBrowserText(machine));
  const action = parseAction(def, args);
  const wantsImage = action.kind === "screenshot" ||
    ((action.kind === "pointerClick" || action.kind === "move" || action.kind === "scroll" || action.kind === "drag") && action.observe === true);
  if (wantsImage && !await acceptsImage()) {
    throw new RpcError("capability_missing", "This model has no confirmed image input support. Use browser_snapshot for text.");
  }
  let reply: BrowserCallResult;
  try {
    reply = await request({ threadId, action }) as BrowserCallResult;
  } catch (e) {
    // A host that predates an action says so in words, never by doing something else.
    if (e instanceof RpcError && e.code === "method_not_found" && action.kind !== def.name.slice("browser_".length)) {
      throw new RpcError("capability_missing", "This browser can only do a plain left click; it does not support button, count, modifiers, observation or observe yet.");
    }
    if (e instanceof RpcError && e.code === "method_not_found") {
      throw new RpcError("capability_missing", `This browser does not support ${def.name} yet.`);
    }
    throw e;
  }
  if (reply?.kind !== action.kind) throw new Error("The window returned a mismatched browser result.");
  if (reply.kind === "screenshot") return picture(reply);
  if (reply.kind === "pointerClick" || reply.kind === "move" || reply.kind === "scroll" || reply.kind === "drag") {
    return reply.picture ? picture(reply.picture, "Done. The page now:") : { isError: false, text: "Done." };
  }
  if (reply.kind === "snapshot") return { isError: false, text: reply.tree };
  if (reply.kind === "eval") return { isError: false, text: JSON.stringify(reply.value ?? null) };
  if (reply.kind === "close" || reply.kind === "click" || reply.kind === "type" || reply.kind === "press") {
    return { isError: false, text: "Done." };
  }
  return { isError: false, text: JSON.stringify(reply) };
}
