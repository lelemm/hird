// Casting one target tab to one client (P622, P625, P634): frames out, one in flight; timed input
// in, replayed at its captured spacing; focus, page state and stalls reported in words.
import type {
  TargetBrowserCastState, TargetBrowserInput, TargetBrowserViewport,
} from "../protocol/generated/types.js";

/** How long input waits before it is replayed, so samples batched on the wire keep their spacing. */
export const PLAYOUT_MS = 40;
/** A pointer movement whose slot passed by more than this is stale when a newer one is due. */
export const STALE_MS = 17;
/** After this long without a frame, the page is asked for one animation frame. */
export const QUIET_MS = 2500;
/** A requested animation frame that does not run in this long means the window is not drawn. */
export const PROBE_MS = 1000;

export interface CastTarget {
  /** A DevTools command on the cast tab. */
  send(method: string, params?: Record<string, unknown>): Promise<any>;
  /** A frame for the client (base64 JPEG). */
  frame(seq: number, data: string, width: number, height: number): void;
  /** A change for the client. */
  state(s: Omit<TargetBrowserCastState, "cast">): void;
}

/** Chrome can lose the last change made while a frame awaited acknowledgement. */
export const SETTLE_MS = 250;
const JPEG = { format: "jpeg", quality: 70 };

function metrics(v: TargetBrowserViewport) {
  const width = Math.max(1, Math.min(4096, Math.round(v.width)));
  const height = Math.max(1, Math.min(4096, Math.round(v.height)));
  const scale = Math.max(0.5, Math.min(4, v.scale || 1));
  return { width, height, scale };
}

const FOCUS_WORLD = "hird-cast";
const FOCUS_BINDING = "__hirdCastFocus";
// Runs in an isolated world: the page's own script cannot see or call the binding.
const FOCUS_SCRIPT = `(() => {
  const editable = el => !!el && (el.isContentEditable || (el.tagName === "INPUT" && !["button","checkbox","color","file","hidden","image","radio","range","reset","submit"].includes((el.type||"").toLowerCase())) || el.tagName === "TEXTAREA" || el.tagName === "SELECT");
  const report = () => { try { ${FOCUS_BINDING}(editable(document.activeElement) ? "1" : "0"); } catch (e) {} };
  document.addEventListener("focusin", report, true);
  document.addEventListener("focusout", () => setTimeout(report, 0), true);
  report();
})()`;

type Due = { at: number; sample: TargetBrowserInput; move: boolean };

const MODS = (m: number | undefined) => m ?? 0;
const BUTTON = (b: string | undefined | null) => (b === "right" || b === "middle" ? b : "left");

export class Cast {
  private seq = 0;
  /** A catch-up picture has a client sequence but no DevTools session to acknowledge. */
  private inFlight: { seq: number; session: number | null } | null = null;
  private acking = false;
  /** A native frame may arrive while the client is drawing a catch-up picture. */
  private waiting?: { session: number; data: string; width: number; height: number };
  private dirty = false;
  /** When the last input, resize or load happened. */
  private changedAt = 0;
  private settling?: NodeJS.Timeout;
  private capturing = false;
  private lastFrame = Date.now();
  private stalled = false;
  private probing = false;
  private offset: number | null = null;
  private readonly queue: Due[] = [];
  private timer: NodeJS.Timeout | null = null;
  private running = false;
  /** Counters, for tests and logs. */
  dispatched = 0;
  dropped = 0;
  private watch: NodeJS.Timeout | null = null;
  private viewport: TargetBrowserViewport;
  private isolated: number | null = null;
  private ended = false;
  private starting?: Promise<void>;
  private stopping?: Promise<void>;
  private scriptId?: string;
  private binding = false;
  private screencast = false;
  private lastEditable: boolean | undefined;

  constructor(readonly id: string, readonly tabName: string, private readonly t: CastTarget, viewport: TargetBrowserViewport,
    private readonly timing: { quietMs: number; probeMs: number; checkMs: number } = { quietMs: QUIET_MS, probeMs: PROBE_MS, checkMs: 500 }) {
    this.viewport = viewport;
  }

  get stopped(): boolean { return this.ended; }

  start(): Promise<void> {
    return this.starting ??= this.begin();
  }

  private async begin(): Promise<void> {
    if (this.ended) return;
    await this.applyViewport(this.viewport);
    if (this.ended) return;
    await this.focusWatch().catch(() => { /* focus reporting is a hint */ });
    if (this.ended) return;
    this.screencast = true;
    // Device metrics bound the picture. A screencast limit would survive a resize or DPI change.
    await this.t.send("Page.startScreencast", { ...JPEG, maxFramesInFlight: 1 });
    if (this.ended) return;
    this.lastFrame = Date.now();
    if (!this.seq) this.changed();
    this.watch = setInterval(() => void this.checkStall(), this.timing.checkMs);
    this.watch.unref?.();
  }

  stop(reason?: string): Promise<void> {
    return this.stopping ??= this.finish(reason);
  }

  private async finish(reason?: string): Promise<void> {
    this.ended = true;
    if (this.watch) clearInterval(this.watch);
    clearTimeout(this.settling);
    if (this.timer) clearTimeout(this.timer);
    this.queue.length = 0;
    if (reason) this.t.state({ ended: reason });
    // Let the outstanding command finish before undoing it. The next cast waits for cleanup.
    await this.starting?.catch(() => {});
    const undo = (method: string, params?: Record<string, unknown>) =>
      this.t.send(method, params).catch(() => { /* the tab may be gone */ });
    await Promise.all([
      this.screencast && undo("Page.stopScreencast"),
      this.scriptId && undo("Page.removeScriptToEvaluateOnNewDocument", { identifier: this.scriptId }),
      this.binding && undo("Runtime.removeBinding", { name: FOCUS_BINDING }),
      undo("Emulation.clearDeviceMetricsOverride"),
      undo("Emulation.setTouchEmulationEnabled", { enabled: false }),
    ]);
  }

  private async applyViewport(v: TargetBrowserViewport): Promise<void> {
    const { width, height, scale } = metrics(v);
    await this.t.send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: scale, mobile: !!v.mobile });
    if (this.ended) return;
    await this.t.send("Emulation.setTouchEmulationEnabled", { enabled: !!v.touch, ...(v.touch ? { maxTouchPoints: 5 } : {}) });
  }

  private async focusWatch(): Promise<void> {
    await this.t.send("Runtime.addBinding", { name: FOCUS_BINDING, executionContextName: FOCUS_WORLD });
    this.binding = true;
    if (this.ended) return;
    const script = await this.t.send("Page.addScriptToEvaluateOnNewDocument", { source: FOCUS_SCRIPT, worldName: FOCUS_WORLD });
    this.scriptId = script.identifier;
    if (this.ended) return;
    const tree = await this.t.send("Page.getFrameTree");
    if (this.ended) return;
    const world = await this.t.send("Page.createIsolatedWorld", { frameId: tree.frameTree.frame.id, worldName: FOCUS_WORLD });
    if (this.ended) return;
    this.isolated = world.executionContextId;
    await this.t.send("Runtime.evaluate", { expression: FOCUS_SCRIPT, contextId: this.isolated });
  }

  // ── Events from the tab ──────────────────────────────────────────────────────────────────

  onEvent(method: string, params: any): void {
    if (this.ended) return;
    if (method === "Page.loadEventFired") this.changed();
    if (method === "Page.screencastFrame") {
      // A frame that may show an earlier state (captured before the last change, delivered
      // after it) does not cancel the pending catch-up: only one arriving after a quiet
      // settle time can be trusted to include the last change.
      if (Date.now() - this.changedAt >= SETTLE_MS) {
        this.dirty = false;
        clearTimeout(this.settling);
      }
      this.lastFrame = Date.now();
      if (this.stalled) { this.stalled = false; this.t.state({ stalled: false }); }
      const meta = params.metadata ?? {};
      this.waiting = {
        session: params.sessionId, data: String(params.data ?? ""),
        width: Math.round((meta.deviceWidth ?? this.viewport.width) * (meta.pageScaleFactor ?? 1)),
        height: Math.round((meta.deviceHeight ?? this.viewport.height) * (meta.pageScaleFactor ?? 1)),
      };
      this.deliver();
      return;
    }
    if (method === "Page.screencastVisibilityChanged" && params.visible === false && !this.stalled) {
      this.stalled = true;
      this.t.state({ stalled: true });
      return;
    }
    if (method === "Runtime.bindingCalled" && params.name === FOCUS_BINDING) {
      const editable = params.payload === "1";
      if (editable !== this.lastEditable) { this.lastEditable = editable; this.t.state({ editable }); }
      return;
    }
    if (method === "Runtime.executionContextCreated" && params.context?.name === FOCUS_WORLD && params.context?.auxData?.isDefault === false) {
      this.isolated = params.context.id;
    }
  }

  private deliver(): void {
    if (this.ended || this.inFlight || !this.waiting) return;
    const frame = this.waiting;
    this.waiting = undefined;
    this.inFlight = { seq: ++this.seq, session: frame.session };
    this.t.frame(this.seq, frame.data, frame.width, frame.height);
  }

  /** The client drew frame `seq`: let the browser produce the next. */
  async ack(seq: number): Promise<void> {
    const f = this.inFlight;
    if (this.ended || this.acking || !f || f.seq !== seq) return;
    if (f.session !== null) {
      this.acking = true;
      await this.t.send("Page.screencastFrameAck", { sessionId: f.session }).catch(() => { /* tab gone */ });
      this.acking = false;
    }
    this.inFlight = null;
    this.deliver();
    this.settle();
  }

  private changed(): void {
    this.dirty = true;
    this.changedAt = Date.now();
    this.settle();
  }

  private settle(): void {
    if (!this.dirty || this.ended || !this.screencast || this.inFlight || this.capturing) return;
    clearTimeout(this.settling);
    this.settling = setTimeout(() => void this.catchUp(), SETTLE_MS);
    this.settling.unref?.();
  }

  /** One picture after activity, only if the stream stayed silent. A screenshot says
   * nothing about visibility, so only native frames above clear a stall or reset its probe. */
  private async catchUp(): Promise<void> {
    // A frame went out since the timer was set: the next ack settles again.
    if (this.ended || this.inFlight || this.capturing) return;
    this.dirty = false;
    this.capturing = true;
    const seq = this.seq;
    const obsolete = () => this.ended || this.seq !== seq || this.dirty;
    try {
      const { width, height, scale } = metrics(this.viewport);
      // Screenshots use device pixels, but the stream uses the emulated viewport size.
      // Clip to the visible page at its current scroll position and pinch zoom.
      const { cssVisualViewport: view } = await this.t.send("Page.getLayoutMetrics");
      if (obsolete()) return;
      const zoom = view?.scale || 1;
      const clip = { x: view?.pageX ?? 0, y: view?.pageY ?? 0, width: width / zoom, height: height / zoom, scale: zoom / scale };
      const { data } = await this.t.send("Page.captureScreenshot", { ...JPEG, clip });
      if (obsolete() || !data) return;
      this.inFlight = { seq: ++this.seq, session: null };
      this.t.frame(this.seq, data, width, height);
    } catch { /* navigating or gone: wait for new activity */ } finally {
      this.capturing = false;
      this.settle();
    }
  }

  /**
   * No frame for a while: a page that does not change sends none either, so ask it for one
   * animation frame. A covered or minimized window runs none (the spike measured 0/s); a
   * visible static page runs it at once.
   */
  private async checkStall(): Promise<void> {
    if (this.ended || this.stalled || this.probing || this.inFlight || Date.now() - this.lastFrame < this.timing.quietMs) return;
    this.probing = true;
    try {
      const r = await this.t.send("Runtime.evaluate", {
        expression: `new Promise(r => { requestAnimationFrame(() => r(1)); setTimeout(() => r(0), ${this.timing.probeMs}); })`,
        awaitPromise: true, returnByValue: true, ...(this.isolated ? { contextId: this.isolated } : {}),
      });
      if (r?.result?.value === 0 && !this.ended && !this.stalled) {
        this.stalled = true;
        this.t.state({ stalled: true });
      } else {
        this.lastFrame = Date.now();
      }
    } catch { /* the tab is navigating or gone */ } finally {
      this.probing = false;
    }
  }

  // ── Input ────────────────────────────────────────────────────────────────────────────────

  async input(samples: TargetBrowserInput[], viewport: TargetBrowserViewport | undefined, now = performance.now()): Promise<void> {
    if (this.ended) return;
    if (viewport && JSON.stringify(viewport) !== JSON.stringify(this.viewport)) {
      this.viewport = viewport;
      await this.applyViewport(viewport).catch(() => { /* reported by the next frame */ });
      this.changed();
    }
    if (this.ended) return;
    const timed = samples.map(sample => ({ sample, t: timeOf(sample) })).filter((x): x is { sample: TargetBrowserInput; t: number } => x.t !== undefined);
    if (!timed.length) return;
    // The first sample fixes the client's clock against ours, plus the playout delay. Later
    // samples keep that offset, so their spacing is the captured one.
    if (this.offset === null) this.offset = now - timed[0].t + PLAYOUT_MS;
    // Far behind (a long stall, or the client's clock moved): the newest sample becomes current.
    // The older ones then fall in the past, and their movements are dropped below.
    const newest = timed[timed.length - 1].t;
    if (newest + this.offset < now - 1000) this.offset = now - newest + PLAYOUT_MS;
    for (const { sample, t } of timed) this.queue.push({ at: t + this.offset, sample, move: isMove(sample) });
    this.queue.sort((a, b) => a.at - b.at);
    this.pump();
  }

  private pump(): void {
    if (this.ended) return;
    if (this.timer) { clearTimeout(this.timer); this.timer = null; }
    // One loop at a time keeps the samples in order; a running loop reschedules itself.
    if (this.running || !this.queue.length) return;
    this.timer = setTimeout(() => void this.drain(), Math.max(0, this.queue[0].at - performance.now()));
  }

  private async drain(): Promise<void> {
    this.timer = null;
    this.running = true;
    try {
      while (!this.ended && this.queue.length && this.queue[0].at <= performance.now()) {
        const now = performance.now();
        const d = this.queue.shift()!;
        // A movement whose slot passed is dropped when a newer movement is already due: a pause
        // and then a jump, never a burst.
        if (d.move && now - d.at > STALE_MS && this.queue.some(n => n.move && n.at <= now && sameDevice(n.sample, d.sample))) {
          this.dropped++;
          continue;
        }
        await this.dispatch(d.sample).catch(() => { /* the page may be navigating */ });
        this.dispatched++;
        this.changed();
      }
    } finally {
      this.running = false;
    }
    this.pump();
  }

  private async dispatch(s: TargetBrowserInput): Promise<void> {
    if (s.kind === "mouse" && s.mouse) {
      const m = s.mouse;
      const type = m.kind === "down" ? "mousePressed" : m.kind === "up" ? "mouseReleased" : m.kind === "wheel" ? "mouseWheel" : "mouseMoved";
      await this.t.send("Input.dispatchMouseEvent", {
        type, x: m.x, y: m.y, modifiers: MODS(m.modifiers), buttons: m.buttons ?? 0,
        ...(type === "mousePressed" || type === "mouseReleased" ? { button: BUTTON(m.button), clickCount: Math.max(1, m.clickCount ?? 1) } : { button: "none" }),
        ...(type === "mouseWheel" ? { deltaX: m.deltaX ?? 0, deltaY: m.deltaY ?? 0 } : {}),
      });
    } else if (s.kind === "touch" && s.touch) {
      const tt = s.touch;
      const points = tt.points.map(p => ({ x: p.x, y: p.y, id: p.id }));
      // CDP: touchEnd and touchCancel carry no points. A finger lifted while others stay down is
      // an update of those that remain; the last release is the end.
      const type = tt.kind === "down" ? "touchStart" : tt.kind === "cancel" ? "touchCancel"
        : tt.kind === "up" ? (points.length ? "touchMove" : "touchEnd") : "touchMove";
      await this.t.send("Input.dispatchTouchEvent", { type, modifiers: MODS(tt.modifiers),
        touchPoints: type === "touchEnd" || type === "touchCancel" ? [] : points });
    } else if (s.kind === "key" && s.key) {
      const k = s.key;
      // Printable text arrives as `text` samples; a key brings its own text only for keys that
      // type a control character, as a keyboard does.
      // Space types its space here too: the client sends it as a key so it also activates a
      // focused button or checkbox, and drops the text event that comes with it.
      const text = k.key === "Enter" ? "\r" : k.key === " " ? " " : "";
      await this.t.send("Input.dispatchKeyEvent", {
        type: k.down ? (text ? "keyDown" : "rawKeyDown") : "keyUp",
        key: k.key, code: k.code, windowsVirtualKeyCode: k.keyCode, modifiers: MODS(k.modifiers),
        ...(k.down && text ? { text, unmodifiedText: text } : {}),
      });
    } else if (s.kind === "text" && s.text) {
      if (s.text.composing) {
        const n = [...s.text.text].length;
        await this.t.send("Input.imeSetComposition", { text: s.text.text, selectionStart: n, selectionEnd: n });
      } else {
        await this.t.send("Input.insertText", { text: s.text.text });
      }
    }
  }
}

function timeOf(s: TargetBrowserInput): number | undefined {
  const v = s.mouse?.t ?? s.touch?.t ?? s.key?.t ?? s.text?.t;
  return typeof v === "number" && Number.isFinite(v) ? v : undefined;
}
function isMove(s: TargetBrowserInput): boolean {
  return (s.kind === "mouse" && s.mouse?.kind === "move") || (s.kind === "touch" && s.touch?.kind === "move");
}
function sameDevice(a: TargetBrowserInput, b: TargetBrowserInput): boolean {
  return a.kind === b.kind;
}
