// Pictures an agent can act on (P734): each screenshot records the page state it shows, so its
// pixels map exactly to viewport CSS pixels, and an action that names a picture taken before a
// navigation, resize or scroll is refused instead of landing somewhere else.
import type { BrowserImageFormat, BrowserObservation, BrowserScreenshot, BrowserSize } from "../protocol/generated/types.js";
import { RpcError } from "../protocol/rpc.js";
import type { Point } from "./agent-input.js";

/** Pictures kept per tab; older ones are forgotten (an action naming one is refused). */
const KEEP = 16;
const JPEG_QUALITY = 80;
/** After an action, the page is read until its scroll stops moving (smooth scrolling), at most this long. */
export const SETTLE_LIMIT_MS = 1000;
const SETTLE_STEP_MS = 50;

export interface Geometry {
  document: string;
  url: string;
  viewport: BrowserSize;
  scroll: Point;
  zoom: number;
  /** Device pixels per CSS pixel. */
  dpr: number;
  /**
   * The visual viewport: its offset in the layout viewport and size, in CSS pixels, and its
   * scale (viewport pixels per CSS pixel; below 1 when a page laid out wider than a phone's
   * screen is zoomed out). Input takes CSS pixels; the DevTools overlay and screencast frames
   * are in viewport pixels.
   */
  visual: { x: number; y: number; width: number; height: number; scale: number };
}

/** A point in viewport CSS pixels as viewport pixels (the overlay's and the frames' space). */
export function toViewportPixels(g: Pick<Geometry, "visual"> | null | undefined, p: Point): Point {
  if (!g) return p;
  return { x: (p.x - g.visual.x) * g.visual.scale, y: (p.y - g.visual.y) * g.visual.scale };
}

type Send = (method: string, params?: Record<string, unknown>) => Promise<any>;

/** A HIRD isolated world in the tab's current document, for readings page script cannot fake. */
export interface World { document?: string; context?: number }

const READ = "JSON.stringify({ x: scrollX, y: scrollY, w: document.documentElement.clientWidth, h: document.documentElement.clientHeight, v: visualViewport ? [visualViewport.offsetLeft, visualViewport.offsetTop, visualViewport.width, visualViewport.height, visualViewport.scale] : null })";

/**
 * The page's state now. Scroll and size are read on the page's main thread, in an isolated
 * world: `Page.getLayoutMetrics` gives the last drawn frame's, which a page that is not drawn
 * (an inactive tab on Windows) does not update after it scrolls.
 */
export async function geometry(send: Send, world?: World): Promise<Geometry> {
  const [m, tree] = await Promise.all([send("Page.getLayoutMetrics"), send("Page.getFrameTree")]);
  const v = m?.cssVisualViewport ?? {};
  const frame = tree?.frameTree?.frame ?? {};
  const device = m?.visualViewport?.clientWidth;
  const width = Number(v.clientWidth ?? 0);
  const out: Geometry = {
    document: String(frame.loaderId ?? ""),
    url: String(frame.url ?? "") + String(frame.urlFragment ?? ""),
    viewport: { width: Math.round(width), height: Math.round(Number(v.clientHeight ?? 0)) },
    scroll: { x: Number(v.pageX ?? 0), y: Number(v.pageY ?? 0) },
    zoom: Number(v.zoom ?? 1) * Number(v.scale ?? 1),
    dpr: typeof device === "number" && width > 0 ? device / width : 1,
    visual: { x: Number(v.offsetX ?? 0), y: Number(v.offsetY ?? 0), width: width, height: Number(v.clientHeight ?? 0), scale: Number(v.scale ?? 1) },
  };
  if (!world || !frame.id) return out;
  for (let attempt = 0; attempt < 2; attempt++) {
    if (world.document !== out.document || world.context === undefined) {
      const made = await send("Page.createIsolatedWorld", { frameId: frame.id, worldName: "hird-agent", grantUniveralAccess: false }).catch(() => null);
      world.document = out.document;
      world.context = typeof made?.executionContextId === "number" ? made.executionContextId : undefined;
      if (world.context === undefined) return out;
    }
    const r = await send("Runtime.evaluate", { expression: READ, contextId: world.context, returnByValue: true }).catch(() => null);
    const value = typeof r?.result?.value === "string" ? (() => { try { return JSON.parse(r.result.value); } catch { return null; } })() : null;
    if (value && [value.x, value.y, value.w, value.h].every(n => typeof n === "number")) {
      out.scroll = { x: value.x, y: value.y };
      out.viewport = { width: Math.round(value.w), height: Math.round(value.h) };
      if (Array.isArray(value.v) && value.v.every((n: unknown) => typeof n === "number")) {
        const [x, y, w, h, scale] = value.v;
        out.visual = { x, y, width: w, height: h, scale };
        out.zoom = Number(v.zoom ?? 1) * scale;
      }
      return out;
    }
    world.context = undefined;   // the document changed under it: make the world again, once
  }
  return out;
}

/** What changed between two readings, in words, or null. */
export function change(was: Geometry, now: Geometry): string | null {
  if (was.document !== now.document) return `the page loaded a new document (${now.url})`;
  if (was.url !== now.url) return `the page moved to ${now.url}`;
  if (was.viewport.width !== now.viewport.width || was.viewport.height !== now.viewport.height) {
    return `the visible page resized from ${was.viewport.width}×${was.viewport.height} to ${now.viewport.width}×${now.viewport.height} CSS pixels`;
  }
  if (Math.round(was.scroll.x) !== Math.round(now.scroll.x) || Math.round(was.scroll.y) !== Math.round(now.scroll.y)) {
    return `the page scrolled from ${Math.round(was.scroll.x)},${Math.round(was.scroll.y)} to ${Math.round(now.scroll.x)},${Math.round(now.scroll.y)}`;
  }
  if (Math.abs(was.zoom - now.zoom) > 1e-3) return "the page zoom changed";
  // A pinch-zoomed page can pan without scrolling: the visible part moved all the same.
  const v = (g: Geometry) => [g.visual.x, g.visual.y, g.visual.width, g.visual.height].map(n => Math.round(n)).join(",");
  if (v(was) !== v(now)) return `the visible part of the page moved (zoomed view panned from ${Math.round(was.visual.x)},${Math.round(was.visual.y)} to ${Math.round(now.visual.x)},${Math.round(now.visual.y)})`;
  return null;
}

/** Pixel size of a base64 PNG (IHDR) or JPEG (start-of-frame marker). */
export function imageSize(b64: string): BrowserSize | null {
  const b = Buffer.from(b64.slice(0, 4096 * 4 / 3 | 0), "base64");
  if (b.length >= 24 && b.readUInt32BE(0) === 0x89504e47) return { width: b.readUInt32BE(16), height: b.readUInt32BE(20) };
  if (b.length < 4 || b[0] !== 0xff || b[1] !== 0xd8) return null;
  const all = Buffer.from(b64, "base64");
  let i = 2;
  while (i + 9 < all.length) {
    if (all[i] !== 0xff) return null;
    const marker = all[i + 1];
    const len = all.readUInt16BE(i + 2);
    if (marker >= 0xc0 && marker <= 0xcf && marker !== 0xc4 && marker !== 0xc8 && marker !== 0xcc) {
      return { width: all.readUInt16BE(i + 7), height: all.readUInt16BE(i + 5) };
    }
    i += 2 + len;
  }
  return null;
}

interface Kept { observation: BrowserObservation; geometry: Geometry }

export interface Frame { data: string; metadata: { deviceWidth?: number; deviceHeight?: number; pageScaleFactor?: number } }

/** A picture that has not come in this long has failed. */
export const PICTURE_LIMIT_MS = 5000;

/**
 * Fresh frames of the tab. A page that is not drawn (an inactive tab, a hidden window) may never
 * answer `Page.captureScreenshot` (Edge on Windows); a short screencast makes it draw one.
 */
export interface FrameSource {
  /** A client's cast is streaming the tab: its frames are drawn, and a second screencast would break it. */
  casting(): boolean;
  /**
   * The first screencast frame `accept` takes (base64 and its metadata), then the screencast
   * stops; frames it refuses are acknowledged and passed over. Null if none came in time.
   */
  oneFrame(params: Record<string, unknown>, limitMs: number, accept?: (frame: Frame) => boolean): Promise<Frame | null>;
}

const TIMED_OUT = Symbol("timed out");
function within<T>(p: Promise<T>, ms: number): Promise<T | typeof TIMED_OUT> {
  let timer: NodeJS.Timeout | undefined;
  return Promise.race([p, new Promise<typeof TIMED_OUT>(r => { timer = setTimeout(() => r(TIMED_OUT), ms); })]).finally(() => clearTimeout(timer));
}

/** One tab's pictures. */
export class Observations {
  private next = 0;
  private readonly kept = new Map<string, Kept>();
  private readonly world: World = {};
  /** The page as last read (for the agent's cursor, which is drawn in viewport pixels). */
  last: Geometry | null = null;

  constructor(private readonly tab: () => string) {}

  private async read(send: Send): Promise<Geometry> {
    return this.last = await geometry(send, this.world);
  }

  /** Forget every picture (the tab changed hands or closed). */
  clear(): void { this.kept.clear(); }

  /**
   * A picture of the visible page, or of `area` in viewport CSS pixels. PNG is at device
   * pixels; JPEG at CSS pixels. The page is read before and after, and a picture taken while
   * the page moved is taken again once.
   */
  async capture(send: Send, format: BrowserImageFormat, area?: { x: number; y: number; width: number; height: number }, frames?: FrameSource): Promise<BrowserScreenshot> {
    for (let attempt = 0; ; attempt++) {
      const before = await this.read(send);
      // The visible part of the page: the visual viewport (the whole layout viewport unless zoomed).
      const region = area ?? { x: before.visual.x, y: before.visual.y, width: Math.round(before.visual.width) || before.viewport.width, height: Math.round(before.visual.height) || before.viewport.height };
      if (!(region.width > 0 && region.height > 0)) throw new RpcError("invalid_params", "The page has no visible area to capture.");
      const jpeg = format === "jpeg";
      const clip = jpeg || area
        ? { clip: { x: before.scroll.x + region.x, y: before.scroll.y + region.y, width: region.width, height: region.height, scale: jpeg ? 1 / before.dpr : 1 } }
        : {};
      let data = "";
      // The visible page, nobody casting it: a screencast frame, which a page that is not drawn
      // still produces. A frame shows the whole viewport, scrollbars included: its own size in
      // CSS pixels is the area. JPEG is asked for at that size; with a screen scale above 1 a
      // first frame tells the size.
      if (!area && frames && !frames.casting()) {
        // A page that has just come back to drawing first sends placeholders (1×1 on Edge on
        // Windows): only a frame with the viewport's shape is taken.
        // Frames are in viewport pixels: divided by the page's scale they are CSS pixels.
        const size = (f: Frame | null) => {
          const m = f?.metadata, scale = m?.pageScaleFactor || 1;
          return m?.deviceWidth && m.deviceHeight ? { w: Math.round(m.deviceWidth / scale), h: Math.round(m.deviceHeight / scale) } : null;
        };
        const usable = (f: Frame | null) => {
          const css = size(f), img = f ? imageSize(f.data) : null;
          return !!(css && img && img.width >= 16 && img.height >= 16 && Math.abs(img.width / img.height - css.w / css.h) < 0.03);
        };
        const ask = (max?: { w: number; h: number }) => frames.oneFrame({
          format: jpeg ? "jpeg" : "png", ...(jpeg ? { quality: JPEG_QUALITY } : {}), ...(max ? { maxWidth: max.w, maxHeight: max.h } : {}), everyNthFrame: 1,
        }, PICTURE_LIMIT_MS, usable).catch(() => null);
        let frame = await ask();
        const css = usable(frame) ? size(frame) : null;
        if (frame && css && jpeg && Math.abs(before.dpr - 1) > 0.01) frame = await ask(css);
        if (frame && css && usable(frame)) {
          data = frame.data;
          region.width = css.w;
          region.height = css.h;
        }
      }
      if (!data) {
        let shot: any;
        try {
          shot = await within(send("Page.captureScreenshot", { format: jpeg ? "jpeg" : "png", ...(jpeg ? { quality: JPEG_QUALITY } : {}), ...clip }), PICTURE_LIMIT_MS);
        } catch (e) {
          throw new RpcError("internal_error", `The browser refused the picture: ${(e as Error).message}`);
        }
        if (shot === TIMED_OUT) throw new RpcError("internal_error", "The page did not draw a picture in time (its window may be hidden); try again.");
        data = String(shot?.data ?? "");
      }
      const after = await this.read(send);
      if (change(before, after)) {
        if (attempt === 0) continue;
        // The picture would not match any one state of the page: no observation for it.
        throw new RpcError("invalid_params", `The page kept changing while the picture was taken (${change(before, after)}); take it again.`);
      }
      const image = imageSize(data);
      if (!image) throw new RpcError("internal_error", "The browser returned a picture HIRD could not read.");
      const id = `o${++this.next}`;
      const observation: BrowserObservation = {
        id, tab: this.tab(), document: after.document, url: after.url, viewport: after.viewport,
        scroll: { x: Math.round(after.scroll.x), y: Math.round(after.scroll.y) },
        origin: { x: Math.round(region.x), y: Math.round(region.y) },
        area: { width: Math.round(region.width), height: Math.round(region.height) },
        image,
      };
      this.kept.set(id, { observation, geometry: after });
      while (this.kept.size > KEEP) this.kept.delete(this.kept.keys().next().value!);
      return { data, format: jpeg ? "jpeg" : "png", observation };
    }
  }

  /**
   * The viewport CSS points for `points`: pixels of the named picture (refused if the page
   * changed since), or viewport CSS pixels of the page as it is now. Every point must be on
   * the visible page.
   */
  async resolve(send: Send, observation: string | null | undefined, points: Point[]): Promise<Point[]> {
    const now = await this.read(send);
    let out = points;
    if (observation !== undefined && observation !== null) {
      const kept = this.kept.get(observation);
      if (!kept) throw new RpcError("invalid_params", `There is no picture ${observation} of this tab (or it is too old); take a new browser_screenshot.`);
      const what = change(kept.geometry, now);
      if (what) throw new RpcError("invalid_params", `Picture ${observation} is out of date: ${what} since it was taken. Nothing was done; take a new browser_screenshot (or pass observe: true) and use its coordinates.`);
      const o = kept.observation;
      const sx = o.area.width / o.image.width, sy = o.area.height / o.image.height;
      for (const p of points) {
        if (p.x < 0 || p.y < 0 || p.x > o.image.width || p.y > o.image.height) {
          throw new RpcError("invalid_params", `Point ${p.x},${p.y} is outside picture ${observation} (${o.image.width}×${o.image.height}).`);
        }
      }
      out = points.map(p => ({ x: o.origin.x + p.x * sx, y: o.origin.y + p.y * sy }));
    }
    for (const p of out) {
      if (p.x < 0 || p.y < 0 || p.x > now.viewport.width || p.y > now.viewport.height) {
        throw new RpcError("invalid_params", `Point ${Math.round(p.x)},${Math.round(p.y)} is outside the visible page (${now.viewport.width}×${now.viewport.height} CSS pixels); scroll first.`);
      }
    }
    return out;
  }

  /** Waits (bounded) until the page stops scrolling, for a picture after an action. */
  async settle(send: Send): Promise<void> {
    const since = Date.now();
    let last = await this.read(send);
    while (Date.now() - since < SETTLE_LIMIT_MS) {
      await new Promise(r => setTimeout(r, SETTLE_STEP_MS));
      const now = await this.read(send);
      if (!change(last, now)) return;
      last = now;
    }
  }
}

/** The observation in words, for the agent, next to the image. */
export function describe(o: BrowserObservation): string {
  const scale = o.image.width / o.area.width;
  return `Picture ${o.id} of tab ${o.tab}: ${o.image.width}×${o.image.height} px showing viewport CSS pixels ` +
    `${o.origin.x},${o.origin.y} to ${o.origin.x + o.area.width},${o.origin.y + o.area.height}` +
    `${Math.abs(scale - 1) > 1e-3 ? ` (${scale.toFixed(3)} image px per CSS px)` : " (1 image px = 1 CSS px)"}; ` +
    `visible page ${o.viewport.width}×${o.viewport.height}, scrolled to ${o.scroll.x},${o.scroll.y}; ${o.url}. ` +
    `To act on what you see here, pass observation "${o.id}" with x and y in this picture's pixels; ` +
    `the action is refused if the page has navigated, resized or scrolled since.`;
}
