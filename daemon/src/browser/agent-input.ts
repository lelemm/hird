// Agents' pointer and key input on a target tab (P734). Separate from the cast's replay of the
// user's input (P625, cast.ts): an agent's action is one bounded sequence, serialized per tab,
// with its own pacing and cancellation. A press is never left without its release, and a press
// whose outcome is unknown is reported as such, never sent again (invariant 10).
import type { BrowserButton, BrowserModifier } from "../protocol/generated/types.js";
import { RpcError } from "../protocol/rpc.js";
import type { CursorSink } from "./cursor.js";

/** A command not answered in this long is nudged with a one-pixel picture (a page that does not draw holds input). */
export const NUDGE_MS = 150;
/** An input event not taken in this long has an unknown outcome. */
export const EVENT_LIMIT_MS = 5000;
/** The release after a cancel or failure is given this long. */
export const RELEASE_LIMIT_MS = 1000;
/** Spacing of the held moves of a drag. */
export const DRAG_STEP_MS = 16;
/** A drag segment longer than this is cut into steps no longer than it. */
export const DRAG_STEP_PX = 24;
/** At most this many moves in one drag. */
export const DRAG_MAX_MOVES = 400;

export interface InputTarget {
  /** A DevTools command on the tab. */
  send(method: string, params?: Record<string, unknown>): Promise<any>;
}

export interface Point { x: number; y: number }

const BUTTON_BIT: Record<string, number> = { left: 1, right: 2, middle: 4 };
const MODIFIER_BIT: Record<string, number> = { alt: 1, control: 2, meta: 4, shift: 8 };

export function modifierMask(mods: BrowserModifier[] | null | undefined): number {
  let m = 0;
  for (const k of mods ?? []) {
    const bit = MODIFIER_BIT[k];
    if (bit === undefined) throw new RpcError("invalid_params", `Unknown modifier ${k}; use alt, control, meta or shift.`);
    m |= bit;
  }
  return m;
}

export function buttonName(b: BrowserButton | null | undefined): "left" | "right" | "middle" {
  if (b === undefined || b === null || b === "left") return "left";
  if (b === "right" || b === "middle") return b;
  throw new RpcError("invalid_params", `Unknown button ${b}; use left, right or middle.`);
}

/** The moves of a drag: each segment cut into steps of at most `DRAG_STEP_PX`, the last point exact. */
export function dragMoves(path: Point[]): Point[] {
  const segments = path.slice(1).map((b, i) => {
    const a = path[i];
    return { a, b, steps: Math.max(1, Math.ceil(Math.hypot(b.x - a.x, b.y - a.y) / DRAG_STEP_PX)) };
  });
  const total = segments.reduce((n, s) => n + s.steps, 0);
  if (total > DRAG_MAX_MOVES) {
    // Too long: every segment keeps its end (the caller's own point), and the steps between are
    // thinned in proportion, so the whole path stays within the budget and none of it is dropped.
    const room = DRAG_MAX_MOVES - segments.length;
    for (const s of segments) s.steps = Math.max(1, Math.floor(s.steps * room / total));
  }
  const out: Point[] = [];
  for (const { a, b, steps } of segments) {
    for (let k = 1; k <= steps; k++) out.push(k === steps ? { x: b.x, y: b.y } : { x: a.x + (b.x - a.x) * k / steps, y: a.y + (b.y - a.y) * k / steps });
  }
  return out;
}

class Cancelled extends Error {}

function uncertain(what: string): RpcError {
  return new RpcError("outcome_unknown",
    `${what} The browser did not confirm it, so it may or may not have happened; it was not sent again. Take a new screenshot before acting again.`);
}

/** One step of an action, with what it leaves held. */
type Held = { kind: "mouse"; button: string; at: Point; modifiers: number };

/**
 * The agent input of one tab. `run` serializes actions; `cancel` stops the one in flight (its
 * held button is released, bounded); `block` refuses further actions until `unblock` (the user
 * took control of the tab, P734).
 */
export class AgentInput {
  private tail: Promise<unknown> = Promise.resolve();
  private current: { cancel: (reason: string) => void } | null = null;
  private blocked: string | null = null;
  private held: Held | null = null;
  private nudging = false;
  /** Where the agent's pointer is, in viewport CSS pixels; for the cursor. */
  pointer: Point | null = null;
  /** The visible cursor that follows this input (P735), if any. */
  cursor: CursorSink | null = null;

  constructor(private readonly t: InputTarget, private readonly timing = {
    nudgeMs: NUDGE_MS, eventLimitMs: EVENT_LIMIT_MS, releaseLimitMs: RELEASE_LIMIT_MS, stepMs: DRAG_STEP_MS,
  }) {}

  /** An action that sends input is in flight (a picture or another read is not). */
  get busy(): boolean { return this.current !== null && this.acting; }
  private acting = false;
  /**
   * Asked before an input action starts, once it is in flight (so the user's new input is held
   * off): a reason to refuse it, or null. The service uses it to wait, bounded, for a press the
   * user holds in a cast to be let go (P735).
   */
  gate: ((stopped: () => boolean) => Promise<string | null>) | null = null;
  get blockedReason(): string | null { return this.blocked; }

  /** Stops the action in flight, if any. */
  cancel(reason: string): void { this.current?.cancel(reason); }

  /** Refuses actions until `unblock`, and stops the one in flight. */
  block(reason: string): void { this.blocked = reason; this.cancel(reason); }
  unblock(): void { this.blocked = null; }

  /** Runs one action after the ones before it. */
  /**
   * Runs one action after the ones before it. `read`: it only looks (a picture): it is allowed
   * while the user has taken control, does not hold off the user's input, and waits for no gate.
   */
  run<T>(action: (s: Steps) => Promise<T>, o: { read?: boolean } = {}): Promise<T> {
    const next = this.tail.then(() => this.runNow(action, !!o.read));
    this.tail = next.catch(() => { /* reported to its caller */ });
    return next;
  }

  private async runNow<T>(action: (s: Steps) => Promise<T>, read: boolean): Promise<T> {
    if (this.blocked && !read) throw new RpcError("invalid_params", this.blocked);
    let cancelled: string | null = null;
    let wake: (() => void) | null = null;
    this.current = { cancel: reason => { cancelled ??= reason; wake?.(); } };
    const check = () => { if (cancelled !== null) throw new Cancelled(cancelled); };
    const steps: Steps = {
      mouse: async (type, at, o = {}) => {
        check();
        const button = o.button ?? "none";
        const pressing = type === "mousePressed";
        const params: Record<string, unknown> = {
          type, x: at.x, y: at.y, modifiers: o.modifiers ?? 0, button,
          buttons: o.buttons ?? 0, ...(o.clickCount ? { clickCount: o.clickCount } : {}),
          ...(type === "mouseWheel" ? { deltaX: o.deltaX ?? 0, deltaY: o.deltaY ?? 0 } : {}),
        };
        // The cursor glides to where a free move goes, ahead of it (bounded); while a button
        // is held it follows each event.
        if (type === "mouseMoved" && !this.held) { await this.cursor?.travel(at); check(); }
        // Recorded before it is sent, so a press whose answer is lost still gets its release.
        const held = this.held as Held | null;
        if (pressing) this.held = { kind: "mouse", button, at, modifiers: o.modifiers ?? 0 };
        else if (held && type === "mouseMoved") held.at = at;
        if (pressing || held || type !== "mouseMoved") this.cursor?.show(at, pressing || (!!held && type === "mouseMoved"));
        const ok = await this.bounded(this.t.send("Input.dispatchMouseEvent", params));
        if (!ok) {
          throw uncertain(type === "mousePressed" ? "The press was sent." : type === "mouseReleased" ? "The release was sent."
            : type === "mouseWheel" ? "The wheel was sent." : "The move was sent.");
        }
        if (type === "mouseReleased") this.held = null;
        this.pointer = at;
      },
      pause: async ms => {
        check();
        await new Promise<void>(resolve => { const timer = setTimeout(resolve, ms); wake = () => { clearTimeout(timer); resolve(); }; });
        wake = null;
        check();
      },
      check,
    };
    try {
      if (!read) {
        this.acting = true;
        const why = await this.gate?.(() => cancelled !== null || this.blocked !== null);
        // Taken over or stopped while it waited: it does not run.
        check();
        if (this.blocked) throw new RpcError("invalid_params", this.blocked);
        if (why) throw new RpcError("invalid_params", why);
      }
      return await action(steps);
    } catch (e) {
      await this.release();
      if (e instanceof Cancelled) throw new RpcError("invalid_params", `${e.message} The action was stopped${this.held ? "" : " and nothing is left pressed"}.`);
      throw e;
    } finally {
      this.current = null;
      this.acting = false;
      if (cancelled !== null) void this.cursor?.hide(); else if (!read) this.cursor?.idle();
    }
  }

  /** Lets go of a held button, bounded; never throws. */
  private async release(): Promise<void> {
    const h = this.held;
    if (!h) return;
    const sent = this.t.send("Input.dispatchMouseEvent", {
      type: "mouseReleased", x: h.at.x, y: h.at.y, button: h.button, buttons: 0, clickCount: 1, modifiers: h.modifiers,
    }).then(() => true, () => true);
    const ok = await Promise.race([sent, new Promise<boolean>(r => setTimeout(() => r(false), this.timing.releaseLimitMs))]);
    if (ok) this.held = null;
  }

  /**
   * Whether the command was answered within the bound; a refusal is thrown, so the action stops
   * and its release runs. A page that does not draw holds input until its next frame, so a slow
   * answer is nudged with a one-pixel picture, as the cast does.
   */
  private async bounded(p: Promise<unknown>): Promise<boolean> {
    let answered = false;
    let refused: Error | null = null;
    const done = p.then(() => { answered = true; }, e => { answered = true; refused = e instanceof Error ? e : new Error(String(e)); });
    const since = performance.now();
    while (!answered) {
      await Promise.race([done, new Promise(r => setTimeout(r, this.timing.nudgeMs))]);
      if (answered) break;
      if (performance.now() - since >= this.timing.eventLimitMs) return false;
      void this.nudge();
    }
    if (refused) throw new RpcError("internal_error", `The browser refused the input event: ${(refused as Error).message}`);
    return true;
  }

  private async nudge(): Promise<void> {
    if (this.nudging) return;
    this.nudging = true;
    try {
      await Promise.race([
        this.t.send("Page.captureScreenshot", { format: "jpeg", quality: 10, clip: { x: 0, y: 0, width: 1, height: 1, scale: 1 } }),
        new Promise(r => setTimeout(r, this.timing.eventLimitMs)),
      ]);
    } catch { /* the input's own bound reports it */ } finally {
      this.nudging = false;
    }
  }
}

export interface MouseOptions {
  button?: "none" | "left" | "right" | "middle";
  buttons?: number;
  clickCount?: number;
  modifiers?: number;
  deltaX?: number;
  deltaY?: number;
}

export interface Steps {
  mouse(type: "mouseMoved" | "mousePressed" | "mouseReleased" | "mouseWheel", at: Point, o?: MouseOptions): Promise<void>;
  pause(ms: number): Promise<void>;
  /** Throws if the action was cancelled. */
  check(): void;
}

/** A click: move there, then `count` press and release pairs with a rising click count. */
export async function click(s: Steps, at: Point, button: "left" | "right" | "middle", count: number, modifiers: number): Promise<void> {
  await s.mouse("mouseMoved", at, { modifiers });
  for (let n = 1; n <= count; n++) {
    await s.mouse("mousePressed", at, { button, buttons: BUTTON_BIT[button], clickCount: n, modifiers });
    await s.mouse("mouseReleased", at, { button, buttons: 0, clickCount: n, modifiers });
  }
}

export async function move(s: Steps, at: Point, modifiers: number): Promise<void> {
  await s.mouse("mouseMoved", at, { modifiers });
}

export async function wheel(s: Steps, at: Point, dx: number, dy: number, modifiers: number): Promise<void> {
  await s.mouse("mouseMoved", at, { modifiers });
  await s.mouse("mouseWheel", at, { deltaX: dx, deltaY: dy, modifiers });
}

/** Press at the first point, move through the rest held (paced), release at the last. */
export async function drag(s: Steps, path: Point[], button: "left" | "right" | "middle", modifiers: number, stepMs = DRAG_STEP_MS): Promise<void> {
  const bit = BUTTON_BIT[button];
  await s.mouse("mouseMoved", path[0], { modifiers });
  await s.mouse("mousePressed", path[0], { button, buttons: bit, clickCount: 1, modifiers });
  for (const p of dragMoves(path)) {
    await s.pause(stepMs);
    await s.mouse("mouseMoved", p, { button, buttons: bit, modifiers });
  }
  await s.mouse("mouseReleased", path[path.length - 1], { button, buttons: 0, clickCount: 1, modifiers });
}
