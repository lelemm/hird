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
}

type Send = (method: string, params?: Record<string, unknown>) => Promise<any>;

export async function geometry(send: Send): Promise<Geometry> {
  const [m, tree] = await Promise.all([send("Page.getLayoutMetrics"), send("Page.getFrameTree")]);
  const v = m?.cssVisualViewport ?? {};
  const frame = tree?.frameTree?.frame ?? {};
  const device = m?.visualViewport?.clientWidth;
  const width = Number(v.clientWidth ?? 0);
  return {
    document: String(frame.loaderId ?? ""),
    url: String(frame.url ?? "") + String(frame.urlFragment ?? ""),
    viewport: { width: Math.round(width), height: Math.round(Number(v.clientHeight ?? 0)) },
    scroll: { x: Number(v.pageX ?? 0), y: Number(v.pageY ?? 0) },
    zoom: Number(v.zoom ?? 1) * Number(v.scale ?? 1),
    dpr: typeof device === "number" && width > 0 ? device / width : 1,
  };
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

/** One tab's pictures. */
export class Observations {
  private next = 0;
  private readonly kept = new Map<string, Kept>();

  constructor(private readonly tab: () => string) {}

  /** Forget every picture (the tab changed hands or closed). */
  clear(): void { this.kept.clear(); }

  /**
   * A picture of the visible page, or of `area` in viewport CSS pixels. PNG is at device
   * pixels; JPEG at CSS pixels. The page is read before and after, and a picture taken while
   * the page moved is taken again once.
   */
  async capture(send: Send, format: BrowserImageFormat, area?: { x: number; y: number; width: number; height: number }): Promise<BrowserScreenshot> {
    for (let attempt = 0; ; attempt++) {
      const before = await geometry(send);
      const region = area ?? { x: 0, y: 0, width: before.viewport.width, height: before.viewport.height };
      if (!(region.width > 0 && region.height > 0)) throw new RpcError("invalid_params", "The page has no visible area to capture.");
      const jpeg = format === "jpeg";
      const clip = jpeg || area
        ? { clip: { x: before.scroll.x + region.x, y: before.scroll.y + region.y, width: region.width, height: region.height, scale: jpeg ? 1 / before.dpr : 1 } }
        : {};
      let shot: any;
      try {
        shot = await send("Page.captureScreenshot", { format: jpeg ? "jpeg" : "png", ...(jpeg ? { quality: JPEG_QUALITY } : {}), ...clip });
      } catch (e) {
        throw new RpcError("internal_error", `The browser refused: ${(e as Error).message}`);
      }
      const data = String(shot?.data ?? "");
      const after = await geometry(send);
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
    const now = await geometry(send);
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
    let last = await geometry(send);
    while (Date.now() - since < SETTLE_LIMIT_MS) {
      await new Promise(r => setTimeout(r, SETTLE_STEP_MS));
      const now = await geometry(send);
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
