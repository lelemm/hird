// Casting one target tab to one client (P622, P625, P634): frames out, one in flight; timed input
// in, replayed at its captured spacing; focus, page state and stalls reported in words.
import type {
  TargetBrowserCastState, TargetBrowserInput, TargetBrowserViewport,
} from "../protocol/generated/types.js";

/** How long input waits before it is replayed, so samples batched on the wire keep their spacing. */
export const PLAYOUT_MS = 40;
/** A pointer movement whose slot passed by more than this is stale when a newer one is due. */
export const STALE_MS = 17;
/**
 * Pictures a client may have received and not yet drawn. Two let the browser make the next frame
 * while one crosses the link: measured through the real hub, 30 → 60 fps and 94 → 79 ms
 * input-to-picture on LAN, 4 → 8 fps and 318 → 307 ms on 1 Mbit/s, control round trips unchanged.
 * `HIRDD_CAST_WINDOW` overrides it, for measuring.
 */
export const FRAMES_IN_FLIGHT = 2;
/** At most this many viewport repairs of a cropped screencast per viewport, this far apart. */
const MAX_REPAIRS = 3;
const REPAIR_GAP_MS = 1000;
/** After this long without a frame, the page is asked for one animation frame. */
export const QUIET_MS = 2500;
/** A requested animation frame that does not run in this long means the window is not drawn. */
export const PROBE_MS = 1000;
/**
 * A dispatched input event waits for the page's next frame. One still not done after this long
 * means the page is not drawing: a tiny screenshot makes it draw one frame, which completes it.
 */
export const INPUT_NUDGE_MS = 150;
/** Input held up this long by a page that does not draw: what waits behind it is dropped. */
export const INPUT_GIVE_UP_MS = 1000;
/** While the screencast is silent, stills follow changes at most this often, one in flight. */
export const STILL_GAP_MS = 100;
/** While the screencast is silent, the page is looked at this often for changes of its own. */
export const POLL_MS = 1000;
/** A screenshot not answered in this long has failed. */
export const STILL_TIMEOUT_MS = 3000;

export interface CastTarget {
  /** A DevTools command on the cast tab. */
  send(method: string, params?: Record<string, unknown>): Promise<any>;
  /** A frame for the client (base64 JPEG). */
  frame(seq: number, data: string, width: number, height: number): void;
  /** A change for the client. */
  state(s: Omit<TargetBrowserCastState, "cast">): void;
  /** Focus emulation is the tab's for as long as HIRD holds its debugger (the cast neither sets nor clears it). */
  keepsFocus?: boolean;
  /** A press (a mouse button or a finger down) reached the browser. */
  pressed?(): void;
  /**
   * An agent action is in flight on the tab (P735): only releases of the user's presses already
   * delivered are delivered meanwhile, also of samples queued before it started.
   */
  agentActing?(): boolean;
}

/** Chrome can lose the last change made while a frame awaited acknowledgement. */
export const SETTLE_MS = 250;
const JPEG = { format: "jpeg", quality: 70 };
/**
 * A page this long without a new picture gets one lossless picture (decision `cast-lossless-at-rest`), when asked for. A
 * page that changes again soon after one waits twice as long for the next, up to the cap, so
 * a slow animation or a blinking caret does not keep producing them; one that then stays still
 * a while starts over. An animation or a video never goes quiet and never gets one.
 */
export const LOSSLESS_QUIET_MS = 500;
export const LOSSLESS_QUIET_MAX_MS = 8000;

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
  /** Pictures sent and not yet drawn by the client, oldest first. A native frame's DevTools
   * acknowledgement goes out once there is room for the next (`chromeAcked`). */
  private sent: { seq: number; session: number | null; chromeAcked: boolean }[] = [];
  private acking = false;
  /** A native frame may arrive while the client is drawing a catch-up picture. */
  private waiting?: { session: number; data: string; width: number; height: number };
  private dirty = false;
  /** When the last input, resize or load happened. */
  private changedAt = 0;
  private settling?: NodeJS.Timeout;
  private capturing = false;
  private lastFrame = Date.now();
  /** The screencast gives no frames although the page changes: pictures come as stills. */
  private silent = false;
  /** Catch-up stills since the last native frame. */
  private catchUps = 0;
  /** Counts viewport changes: a still taken across one is not shown. */
  private viewGen = 0;
  /** Viewport repairs of a cropped screencast, per viewport. */
  private repairs = 0;
  private repairedAt = 0;
  private lastStill = -Infinity;
  /** The last picture sent, so an unchanged still is not sent again. */
  private lastData?: string;
  private nudging = false;
  /** A settled page gets one lossless (PNG) picture (decision `cast-lossless-at-rest`). */
  private lossless = false;
  /** The lossless picture of the page as it is now went out. */
  private exact = false;
  private exactAt = 0;
  private losslessQuiet = LOSSLESS_QUIET_MS;
  private losslessTimer?: NodeJS.Timeout;
  /** The lossless picture is being taken. */
  private losslessCapture = false;
  /** When the last picture (a frame or a still) went out. */
  private lastPicture = 0;
  /** Stills failed in a row (one alone may be a navigation). */
  private failures = 0;
  /** Presses delivered to the page and not yet released, so a release is never dropped. */
  private readonly held = new Set<string>();
  /** Presses dropped while an agent acted (P735), whose releases are dropped too. */
  private readonly suppressed = new Set<string>();
  /** Nothing can be drawn: not frames, not stills (the only case the client is told). */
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
  private focusEmulated = false;
  private lastEditable: boolean | undefined;

  constructor(readonly id: string, readonly tabName: string, private readonly t: CastTarget, viewport: TargetBrowserViewport,
    private readonly timing: { quietMs: number; probeMs: number; checkMs: number; pollMs?: number } = { quietMs: QUIET_MS, probeMs: PROBE_MS, checkMs: 500 },
    /** Pictures the client may hold undrawn. */
    private window = Number(process.env.HIRDD_CAST_WINDOW) || FRAMES_IN_FLIGHT) {
    this.viewport = viewport;
  }

  get stopped(): boolean { return this.ended; }

  /** The screencast is silent: what the client sees are stills (a Page.captureScreenshot, which shows no DevTools overlay). */
  get stills(): boolean { return this.silent; }

  start(): Promise<void> {
    return this.starting ??= this.begin();
  }

  private async begin(): Promise<void> {
    if (this.ended) return;
    await this.applyViewport(this.viewport);
    if (this.ended) return;
    // The page keeps drawing (and believes itself focused and visible) while its window is
    // covered, minimized or on another workspace; the screencast and input go on. Cleared at
    // the end, and by the browser itself when the debugger detaches.
    if (!this.t.keepsFocus) {
      this.focusEmulated = true;
      await this.t.send("Emulation.setFocusEmulationEnabled", { enabled: true }).catch(() => { /* stills then cover it */ });
    }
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
    clearTimeout(this.losslessTimer);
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
      this.focusEmulated && undo("Emulation.setFocusEmulationEnabled", { enabled: false }),
      undo("Emulation.setTouchEmulationEnabled", { enabled: false }),
    ]);
  }

  private async applyViewport(v: TargetBrowserViewport): Promise<void> {
    const { width, height, scale } = metrics(v);
    await this.t.send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: scale, mobile: !!v.mobile });
    if (this.ended) return;
    await this.t.send("Emulation.setTouchEmulationEnabled", { enabled: !!v.touch, ...(v.touch ? { maxTouchPoints: 5 } : {}) });
  }

  /**
   * A tab that becomes the selected tab of its window after its viewport was set casts only the
   * part its window shows (measured on Edge 158, X11: 984×565 of a 1280×800 page), though the
   * page keeps its size. Setting the viewport again repairs it. Tried a few times per viewport,
   * a second apart, so a browser that sends other sizes on purpose is not pushed for ever.
   */
  private checkCropped(size: { width: number; height: number }): void {
    const { width, height } = metrics(this.viewport);
    if ((size.width >= width && size.height >= height) || this.repairs >= MAX_REPAIRS || Date.now() - this.repairedAt < REPAIR_GAP_MS) return;
    this.repairs++;
    this.repairedAt = Date.now();
    void this.applyViewport(this.viewport).catch(() => { /* the next frame tells */ });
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
      // A frame a pixel or two across is not the page (seen once from Edge 159 on Windows with
      // the window minimized, 1×1, cause unknown): the browser may go on, and a still shows the
      // page instead.
      const shape = jpegSize(String(params.data ?? ""));
      if (shape && (shape.width <= 2 || shape.height <= 2) && this.viewport.width > 2 && this.viewport.height > 2) {
        void this.t.send("Page.screencastFrameAck", { sessionId: params.sessionId }).catch(() => { /* tab gone */ });
        this.becomeSilent();
        return;
      }
      // A frame that may show an earlier state (captured before the last change, delivered
      // after it) does not cancel the pending catch-up: only one arriving after a quiet
      // settle time can be trusted to include the last change.
      if (Date.now() - this.changedAt >= SETTLE_MS) this.dirty = false;
      // The stream is live: a pending catch-up waits for this frame's acknowledgement.
      this.clearSettle();
      this.lastFrame = Date.now();
      this.silent = false;
      this.catchUps = 0;
      this.picture();
      const data = String(params.data ?? "");
      // The page as the last picture showed it, with the lossless picture out or being taken (a
      // screenshot makes the browser paint a frame of the unchanged page): nothing to send.
      if ((this.exact || this.losslessCapture) && data === this.lastData) {
        void this.t.send("Page.screencastFrameAck", { sessionId: params.sessionId }).catch(() => { /* tab gone */ });
        this.settle();
        return;
      }
      const size = jpegSize(data) ?? { width: this.viewport.width, height: this.viewport.height };
      this.checkCropped(size);
      this.waiting = { session: params.sessionId, data, ...size };
      this.deliver();
      return;
    }
    if (method === "Page.screencastVisibilityChanged" && params.visible === false) {
      this.becomeSilent();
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

  /** Pictures at the client: none while a still is being decided on, up to `window` frames. */
  private get inFlight(): boolean { return this.sent.length > 0; }

  private deliver(): void {
    if (this.ended || this.sent.length >= this.window || !this.waiting) return;
    const frame = this.waiting;
    this.waiting = undefined;
    const entry = { seq: ++this.seq, session: frame.session, chromeAcked: false };
    this.sent.push(entry);
    this.lastData = frame.data;
    this.shown();
    this.t.frame(this.seq, frame.data, frame.width, frame.height);
    this.releaseChrome();
  }

  /** A picture of a changed page went out: the next settle gets a lossless picture again. */
  private shown(): void {
    this.lastPicture = Date.now();
    if (this.exact) {
      this.exact = false;
      // Changed again soon after the last one: wait longer for the next.
      this.losslessQuiet = Date.now() - this.exactAt < this.losslessQuiet * 4
        ? Math.min(this.losslessQuiet * 2, LOSSLESS_QUIET_MAX_MS) : LOSSLESS_QUIET_MS;
    }
    this.armLossless();
  }

  /** Asked for by the hub while it draws this cast as desktop pictures (decision `cast-lossless-at-rest`). */
  setLossless(on: boolean): void {
    this.lossless = on;
    if (on) this.armLossless();
    else { clearTimeout(this.losslessTimer); this.losslessTimer = undefined; }
  }

  /** The lossless picture is due once nothing has gone out for the quiet time. */
  private armLossless(): void {
    clearTimeout(this.losslessTimer);
    this.losslessTimer = undefined;
    if (!this.lossless || this.exact || this.ended || !this.lastPicture) return;
    const wait = Math.max(0, this.lastPicture + this.losslessQuiet - Date.now());
    this.losslessTimer = setTimeout(() => { this.losslessTimer = undefined; void this.captureLossless(); }, wait);
    this.losslessTimer.unref?.();
  }

  /** One lossless (PNG) picture of the settled page; the hub sends only the tiles it changes. */
  private async captureLossless(): Promise<void> {
    if (!this.lossless || this.exact || this.ended) return;
    // A picture undrawn, a still being taken or one due: their own end arms this again.
    if (this.inFlight || this.capturing || this.dirty || this.settling) return;
    if (Date.now() - this.lastPicture < this.losslessQuiet) { this.armLossless(); return; }
    this.capturing = true;
    this.losslessCapture = true;
    const seq = this.seq, view = this.viewGen;
    const obsolete = () => this.ended || this.seq !== seq || this.viewGen !== view || !this.lossless;
    try {
      const { width, height, scale } = metrics(this.viewport);
      const { cssVisualViewport: v } = await this.t.send("Page.getLayoutMetrics");
      if (obsolete()) return;
      const zoom = v?.scale || 1;
      const clip = { x: v?.pageX ?? 0, y: v?.pageY ?? 0, width: width / zoom, height: height / zoom, scale: zoom / scale };
      const { data } = await within(this.t.send("Page.captureScreenshot", { format: "png", clip }), STILL_TIMEOUT_MS);
      if (!data || obsolete()) return;
      this.sent.push({ seq: ++this.seq, session: null, chromeAcked: true });
      this.exact = true;
      this.exactAt = Date.now();
      this.t.frame(this.seq, data, Math.round(width * scale), Math.round(height * scale));
    } catch {
      // Navigating or gone: the next picture arms another.
    } finally {
      this.capturing = false;
      this.losslessCapture = false;
      this.settle();
    }
  }

  /** While there is room at the client, the browser may make the next frame. */
  private releaseChrome(): void {
    if (this.sent.length >= this.window) return;
    for (const f of this.sent) {
      if (f.chromeAcked || f.session === null) continue;
      f.chromeAcked = true;
      void this.t.send("Page.screencastFrameAck", { sessionId: f.session }).catch(() => { /* tab gone */ });
    }
  }

  /** A picture came: the client is no longer told that nothing can be drawn. */
  private picture(): void {
    if (this.stalled) { this.stalled = false; this.t.state({ stalled: false }); }
  }

  /** The screencast went quiet while the page should be drawing: follow it with stills. */
  private becomeSilent(): void {
    if (this.ended) return;
    this.silent = true;
    // A catch-up already waiting the normal settle time comes sooner now.
    this.clearSettle();
    this.changed();
  }

  private clearSettle(): void {
    clearTimeout(this.settling);
    this.settling = undefined;
  }

  /** The client drew frame `seq`: let the browser produce the next. */
  async ack(seq: number): Promise<void> {
    const i = this.sent.findIndex(f => f.seq === seq);
    if (this.ended || this.acking || i < 0) return;
    const f = this.sent[i];
    if (f.session !== null && !f.chromeAcked) {
      this.acking = true;
      f.chromeAcked = true;
      await this.t.send("Page.screencastFrameAck", { sessionId: f.session }).catch(() => { /* tab gone */ });
      this.acking = false;
    }
    // Drawn in order: an older picture still listed was replaced on the client.
    this.sent.splice(0, this.sent.indexOf(f) + 1);
    this.releaseChrome();
    this.deliver();
    this.clearSettle();
    this.settle();
    this.armLossless();
  }

  private changed(): void {
    this.dirty = true;
    this.changedAt = Date.now();
    this.settle();
  }

  /**
   * After a change, a picture is due: a native frame, or else a still. The wait runs from the
   * first change not yet shown (or the last acknowledgement), so continuous input cannot keep
   * pushing it back. While the screencast is silent the wait is short and the rate bounded.
   */
  private settle(): void {
    if (!this.dirty || this.ended || !this.screencast || this.inFlight || this.capturing || this.settling) return;
    const wait = this.silent ? Math.max(0, this.lastStill + STILL_GAP_MS - Date.now()) : SETTLE_MS;
    this.settling = setTimeout(() => { this.settling = undefined; void this.catchUp(); }, wait);
    this.settling.unref?.();
  }

  /** A still after activity, only if the stream stayed silent. Two in a row without a native
   * frame mean the stream is silent: stills then follow every change, and polls. */
  private async catchUp(): Promise<void> {
    // A frame went out since the timer was set: the next ack settles again.
    if (this.ended || this.inFlight || this.capturing) return;
    this.dirty = false;
    this.capturing = true;
    this.lastStill = Date.now();
    if (++this.catchUps >= 2) this.silent = true;
    const seq = this.seq, view = this.viewGen;
    // Superseded by a newer picture or a new viewport. Newer input is not a reason: the still is
    // still newer than what the client shows, and the changes since get the next one.
    const obsolete = () => this.ended || this.seq !== seq || this.viewGen !== view;
    let failed = false;
    try {
      const { width, height, scale } = metrics(this.viewport);
      // Screenshots use device pixels, but the stream uses the emulated viewport size.
      // Clip to the visible page at its current scroll position and pinch zoom.
      const { cssVisualViewport: view } = await this.t.send("Page.getLayoutMetrics");
      if (obsolete()) return;
      const zoom = view?.scale || 1;
      const clip = { x: view?.pageX ?? 0, y: view?.pageY ?? 0, width: width / zoom, height: height / zoom, scale: zoom / scale };
      const { data } = await within(this.t.send("Page.captureScreenshot", { ...JPEG, clip }), STILL_TIMEOUT_MS);
      if (!data) { failed = true; return; }
      this.failures = 0;
      this.picture();
      // Unchanged since the last picture (a poll of a page at rest): nothing to send.
      if (obsolete() || data === this.lastData) return;
      this.sent.push({ seq: ++this.seq, session: null, chromeAcked: true });
      this.lastData = data;
      this.shown();
      const size = jpegSize(data) ?? { width: Math.round(width * scale), height: Math.round(height * scale) };
      this.t.frame(this.seq, data, size.width, size.height);
    } catch {
      // Navigating or gone, or the browser draws nothing at all.
      failed = true;
    } finally {
      this.capturing = false;
      // Only when stills fail as well is the client told that nothing can be drawn; the
      // next poll tries again, and a picture clears it.
      if (failed && ++this.failures >= 2 && this.silent && !this.ended && !this.stalled) {
        this.stalled = true;
        this.t.state({ stalled: true });
      }
      this.settle();
      this.armLossless();
    }
  }

  /** One tiny screenshot: the page draws a frame, which completes input waiting for one. */
  private async nudge(): Promise<void> {
    if (this.nudging || this.ended) return;
    this.nudging = true;
    try {
      await within(this.t.send("Page.captureScreenshot", { format: "jpeg", quality: 10, clip: { x: 0, y: 0, width: 1, height: 1, scale: 1 } }), STILL_TIMEOUT_MS);
    } catch { /* the stills report it */ } finally {
      this.nudging = false;
    }
  }

  /**
   * No frame for a while: a page that does not change sends none either, so ask it for one
   * animation frame. A covered or minimized window runs none (the spike measured 0/s); a
   * visible static page runs it at once.
   */
  private async checkStall(): Promise<void> {
    if (this.ended) return;
    if (this.silent) {
      // Changes of the page's own (a timer, a video) show within a poll.
      // Never while a still is being taken or shown: the poll would make a slow still obsolete.
      if (!this.dirty && !this.capturing && !this.inFlight && Date.now() - this.lastStill >= (this.timing.pollMs ?? POLL_MS)) { this.dirty = true; this.settle(); }
      return;
    }
    if (this.probing || this.inFlight || Date.now() - this.lastFrame < this.timing.quietMs) return;
    this.probing = true;
    try {
      const r = await this.t.send("Runtime.evaluate", {
        expression: `new Promise(r => { requestAnimationFrame(() => r(1)); setTimeout(() => r(0), ${this.timing.probeMs}); })`,
        awaitPromise: true, returnByValue: true, ...(this.isolated ? { contextId: this.isolated } : {}),
      });
      if (r?.result?.value === 0 && !this.ended) {
        this.becomeSilent();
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
      this.viewGen++;
      this.repairs = 0;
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
        // Decided when it is delivered, not when it arrived: a sample queued before an agent
        // action started does not reach the page during it, unless it lets go of a press.
        if (this.t.agentActing?.() && !this.releases(d.sample)) {
          // Its release, whenever it comes, is not delivered either: the page never saw the press.
          const k = Cast.holdKey(d.sample);
          if (k && Cast.presses(d.sample)) this.suppressed.add(k);
          this.dropped++;
          continue;
        }
        if (this.suppressed.size) {
          const k = Cast.holdKey(d.sample);
          if (k && this.suppressed.has(k) && !this.held.has(k)) {
            this.suppressed.delete(k);
            if (!Cast.presses(d.sample)) { this.dropped++; continue; }
          }
        }
        await this.dispatchBounded(d.sample);
        if ((d.sample.kind === "mouse" && d.sample.mouse?.kind === "down") || (d.sample.kind === "touch" && d.sample.touch?.kind === "down")) this.t.pressed?.();
        this.dispatched++;
        this.changed();
      }
    } finally {
      this.running = false;
    }
    this.pump();
  }

  /**
   * A dispatched event completes with the page's next frame, so a page that does not draw holds
   * it. A tiny screenshot draws one. Nothing is sent while one is outstanding, so nothing piles
   * up in the browser to land as a burst; stale movements behind it are dropped as usual. Held
   * past [`INPUT_GIVE_UP_MS`], everything waiting behind it is dropped except the releases of
   * presses already delivered, so a press is never left without its release.
   */
  private async dispatchBounded(s: TargetBrowserInput): Promise<void> {
    this.track(s);
    const done = this.dispatch(s).then(() => true, () => true /* the page may be navigating */);
    const since = performance.now();
    while (!(await within(done, INPUT_NUDGE_MS).catch(() => false))) {
      if (this.ended) return;
      if (!this.silent) this.becomeSilent();
      void this.nudge();
      if (performance.now() - since >= INPUT_GIVE_UP_MS) {
        const before = this.queue.length;
        for (let i = this.queue.length - 1; i >= 0; i--) if (!this.releases(this.queue[i].sample)) this.queue.splice(i, 1);
        this.dropped += before - this.queue.length;
      }
    }
  }

  private static holdKey(s: TargetBrowserInput): string | undefined {
    if (s.kind === "mouse" && s.mouse && (s.mouse.kind === "down" || s.mouse.kind === "up")) return `mouse:${BUTTON(s.mouse.button)}`;
    if (s.kind === "touch" && s.touch) return "touch";
    if (s.kind === "key" && s.key) return `key:${s.key.code || s.key.key}`;
    return undefined;
  }

  /** A press of the user's (a button, a finger, a key) was delivered and not yet let go. */
  get holding(): boolean { return this.held.size > 0 || this.queue.some(d => Cast.presses(d.sample)); }

  /** Whether `s` puts something down (a button, a finger, a key), delivered or still queued. */
  private static presses(s: TargetBrowserInput): boolean {
    return (s.kind === "mouse" && s.mouse?.kind === "down") || (s.kind === "touch" && s.touch?.kind === "down") || (s.kind === "key" && s.key?.down === true);
  }

  /** Of `samples`, those that let go of presses already delivered (P735: they always go through). */
  releasesOf(samples: TargetBrowserInput[]): TargetBrowserInput[] {
    return samples.filter(s => this.releases(s));
  }

  /** Whether `s` ends a press already delivered. */
  private releases(s: TargetBrowserInput): boolean {
    const k = Cast.holdKey(s);
    if (!k || !this.held.has(k)) return false;
    if (s.kind === "mouse") return s.mouse?.kind === "up";
    if (s.kind === "touch") return s.touch?.kind === "up" || s.touch?.kind === "cancel";
    return s.kind === "key" && s.key?.down === false;
  }

  private track(s: TargetBrowserInput): void {
    const k = Cast.holdKey(s);
    if (!k) return;
    const down = s.kind === "mouse" ? s.mouse?.kind === "down"
      : s.kind === "touch" ? s.touch?.kind === "down" || (s.touch?.kind === "move" && this.held.has(k)) || (s.touch?.kind === "up" && !!s.touch.points.length)
      : s.key?.down === true;
    if (down) this.held.add(k); else this.held.delete(k);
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

/** Resolves with `p`, or rejects after `ms`. */
function within<T>(p: Promise<T>, ms: number): Promise<T> {
  let timer: NodeJS.Timeout | undefined;
  return Promise.race([p, new Promise<T>((_, reject) => { timer = setTimeout(() => reject(new Error("timeout")), ms); })])
    .finally(() => clearTimeout(timer));
}

/** The pixel size of a base64 JPEG, from its start-of-frame marker. */
export function jpegSize(base64: string): { width: number; height: number } | undefined {
  const b = Buffer.from(base64.slice(0, 64 * 1024), "base64");
  if (b[0] !== 0xff || b[1] !== 0xd8) return undefined;
  let i = 2;
  while (i + 9 < b.length) {
    if (b[i] !== 0xff) return undefined;
    const marker = b[i + 1];
    if (marker === 0xd8 || marker === 0x01 || (marker >= 0xd0 && marker <= 0xd7)) { i += 2; continue; }
    const len = b.readUInt16BE(i + 2);
    // SOF0–SOF15, except DHT (C4), JPG (C8) and DAC (CC).
    if (marker >= 0xc0 && marker <= 0xcf && marker !== 0xc4 && marker !== 0xc8 && marker !== 0xcc) {
      return { height: b.readUInt16BE(i + 5), width: b.readUInt16BE(i + 7) };
    }
    i += 2 + len;
  }
  return undefined;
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
