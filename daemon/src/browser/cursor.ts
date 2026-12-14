// The agent's cursor on a target tab (P735): an arrow drawn by the browser's DevTools overlay
// (`Overlay.highlightQuad`), not by the page. It adds nothing to the page's DOM and takes no part
// in hit-testing. It is in the tab as drawn and in its screencast frames, and in a headed
// browser's `Page.captureScreenshot` too, so it is taken away while the agent's own picture is
// taken (`without`): an agent never sees its own cursor in an observation.
// It is drawn only while someone can see the tab, moves ahead of the real input (bounded), and
// goes away when the agent stops, the tab is released, or the debugger detaches.
import type { Point } from "./agent-input.js";

/** Longest the cursor's glide holds the real input back. */
export const GLIDE_MAX_MS = 300;
const GLIDE_MIN_MS = 80;
/** Pixels per millisecond of the glide, before the bounds. */
const GLIDE_SPEED = 1.6;
const FRAME_MS = 16;
/** The cursor is taken away this long after the agent's last pointer action. */
export const IDLE_HIDE_MS = 3000;

type Send = (method: string, params?: Record<string, unknown>) => Promise<any>;

/** HIRD's arrow: a concave quad, tip at the point (CSS pixels). */
export function arrow(p: Point): number[] {
  const { x, y } = p;
  return [x, y, x, y + 20, x + 5.5, y + 15.5, x + 14.5, y + 16];
}
const FILL = { r: 28, g: 28, b: 32, a: 0.92 };
const PRESSED = { r: 120, g: 120, b: 128, a: 0.92 };
const OUTLINE = { r: 255, g: 255, b: 255, a: 1 };

export interface CursorSink {
  /** Glides to `at` before an action's first move, bounded by `GLIDE_MAX_MS`; never throws. */
  travel(at: Point): Promise<void>;
  /** Shows the cursor at `at` at once (held moves, presses); never throws, never waits. */
  show(at: Point, pressed: boolean): void;
  /** The action ended: hide after `IDLE_HIDE_MS` unless another starts. */
  idle(): void;
  /** Hide now and turn the overlay off. */
  hide(): Promise<void>;
  /** Runs `f` (an agent's picture) with the arrow taken away, then draws it again. */
  without<T>(f: () => Promise<T>): Promise<T>;
}

export class AgentCursor implements CursorSink {
  private at: Point | null = null;
  private pressed = false;
  private enabled = false;
  private enabling?: Promise<boolean>;
  private idleTimer?: NodeJS.Timeout;
  private chain: Promise<unknown> = Promise.resolve();
  /** Where the cursor is, for the cast's metadata. */
  onChange?: (at: Point | null, pressed: boolean) => void;

  /**
   * `toView` turns the agent's viewport CSS pixels into viewport pixels, where the overlay draws
   * (they differ on a zoomed-out page, a phone's viewport).
   */
  constructor(private readonly send: Send, private readonly visible: () => Promise<boolean> | boolean,
    private readonly toView: (p: Point) => Point = p => p) {}

  /** Agent pictures being taken: nothing is drawn meanwhile. */
  private capturing = 0;
  private redrawTimer?: NodeJS.Timeout;
  /** Overlay commands sent and not yet answered. */
  private readonly inFlight = new Set<Promise<void>>();

  get position(): { at: Point | null; pressed: boolean } { return { at: this.at, pressed: this.pressed }; }
  /** The arrow is on the page now (so in a screencast's frames). */
  get drawing(): boolean { return this.enabled && this.at !== null; }

  async travel(to: Point): Promise<void> {
    clearTimeout(this.idleTimer);
    try {
      if (!(await this.visible())) { this.at = to; this.onChange?.(to, this.pressed); return; }
      if (!(await this.enable())) return;
      const from = this.at ?? to;
      const dist = Math.hypot(to.x - from.x, to.y - from.y);
      const ms = dist < 1 ? 0 : Math.min(GLIDE_MAX_MS, Math.max(GLIDE_MIN_MS, dist / GLIDE_SPEED));
      const start = performance.now();
      for (;;) {
        const t = ms ? Math.min(1, (performance.now() - start) / ms) : 1;
        const e = 1 - Math.pow(1 - t, 3);
        await this.draw({ x: from.x + (to.x - from.x) * e, y: from.y + (to.y - from.y) * e });
        if (t >= 1 || performance.now() - start > GLIDE_MAX_MS + 100) break;
        await new Promise(r => setTimeout(r, FRAME_MS));
      }
      this.at = to;
      this.onChange?.(to, this.pressed);
    } catch { /* decoration only */ }
  }

  show(at: Point, pressed: boolean): void {
    clearTimeout(this.idleTimer);
    this.at = at;
    this.pressed = pressed;
    this.onChange?.(at, pressed);
    if (this.enabled) this.chain = this.chain.then(() => this.draw(at)).catch(() => {});
  }

  idle(): void {
    clearTimeout(this.idleTimer);
    this.idleTimer = setTimeout(() => void this.hide(), IDLE_HIDE_MS);
    this.idleTimer.unref?.();
  }

  async hide(): Promise<void> {
    clearTimeout(this.idleTimer);
    clearTimeout(this.redrawTimer);
    const was = this.at !== null;
    this.at = null;
    this.pressed = false;
    if (was) this.onChange?.(null, false);
    if (!this.enabled && !this.enabling) return;
    await this.enabling?.catch(() => {});
    this.enabled = false;
    this.enabling = undefined;
    await this.send("Overlay.hideHighlight").catch(() => {});
    // A page that is not in front (no focus emulation any more) may not paint the frame without
    // the arrow, and its window would keep showing it (Edge on Windows): a one-pixel picture makes
    // it paint one, bounded.
    await Promise.race([
      this.send("Page.captureScreenshot", { format: "jpeg", quality: 10, clip: { x: 0, y: 0, width: 1, height: 1, scale: 1 } }).catch(() => {}),
      new Promise(r => setTimeout(r, 1000)),
    ]);
    // The overlay and DOM agents are on only while the cursor is drawn.
    for (const m of ["Overlay.disable", "DOM.disable"]) await this.send(m).catch(() => {});
  }

  async without<T>(f: () => Promise<T>): Promise<T> {
    // While any picture is being taken nothing is drawn (`draw` does nothing), and a redraw
    // planned after an earlier picture is called off: the arrow never lands in an observation,
    // also when the next action's glide or a second picture overlaps this one.
    this.capturing++;
    clearTimeout(this.redrawTimer);
    // A picture can take seconds (a headed page without a screencast): the idle countdown waits
    // for it, then starts again.
    const idle = this.idleTimer !== undefined;
    clearTimeout(this.idleTimer);
    this.idleTimer = undefined;
    try {
      if (this.enabled) {
        await Promise.race([Promise.all([this.chain.catch(() => {}), ...this.inFlight]), new Promise(r => setTimeout(r, 1000))]);
        await this.send("Overlay.hideHighlight").catch(() => {});
      }
      return await f();
    } finally {
      this.capturing--;
      const at = this.at;
      if (this.capturing === 0 && at && this.enabled) {
        await this.draw(at);
        // A redraw right after a capture is sometimes not painted (headed Edge on X11): once more
        // a moment later, unless the arrow moved, went away, or another picture started.
        this.redrawTimer = setTimeout(() => {
          if (this.at === at && this.enabled && this.capturing === 0) this.chain = this.chain.then(() => this.draw(at)).catch(() => {});
        }, 150);
        this.redrawTimer.unref?.();
      }
      if (idle && at && this.capturing === 0) this.idle();
    }
  }

  /** The debugger went away: the browser has already dropped the overlay. */
  forget(): void {
    clearTimeout(this.idleTimer);
    this.enabled = false;
    this.enabling = undefined;
    if (this.at) { this.at = null; this.pressed = false; this.onChange?.(null, false); }
  }

  private enable(): Promise<boolean> {
    if (this.enabled) return Promise.resolve(true);
    return this.enabling ??= (async () => {
      try {
        // The overlay needs the DOM agent. Neither sends events unless asked for the document.
        await this.send("DOM.enable");
        await this.send("Overlay.enable");
        this.enabled = true;
        return true;
      } catch {
        this.enabling = undefined;
        return false;
      }
    })();
  }

  private async draw(p: Point): Promise<void> {
    if (this.capturing > 0) return;
    const sent = this.send("Overlay.highlightQuad", { quad: arrow(this.toView(p)), color: this.pressed ? PRESSED : FILL, outlineColor: OUTLINE }).then(() => {});
    this.inFlight.add(sent);
    try {
      await sent;
    } catch {
      // A navigation drops the overlay agent's state: turn it on again for the next frame.
      this.enabled = false;
      this.enabling = undefined;
    } finally {
      this.inFlight.delete(sent);
    }
  }
}
