// The browser on the target (P638): the user's own browsers, through HIRD's extension in the
// profiles they paired. Lists browsers × profiles, pairs and forgets profiles, opens a profile
// that is not running, and carries out agents' `browser_*` tools in a paired profile the user
// allowed agents to use, with no window or phone attached.
import fs from "node:fs";
import path from "node:path";
import type {
  BrowserAction, BrowserCallParams, BrowserCallResult, BrowserTab, TargetBrowser, TargetBrowserCastParams, TargetBrowserInputParams,
  TargetBrowserListResult, TargetBrowserProfile, TargetBrowserThreadState,
} from "../protocol/generated/types.js";
import { writeAtomic } from "../util/fsx.js";
import { Cast } from "./cast.js";
import { RpcError } from "../protocol/rpc.js";
import { LOAD_GRACE_MS, LOAD_LIMIT_MS, address, noTab, runOnTab, type Diagnostic, type TabDriver } from "./actions.js";
import { Bridge, type Connection, type Pairing } from "./bridge.js";
import { detectBrowsers, findInstance, openProfile, profilesOf, type BrowserKind } from "./profiles.js";

/** HIRD's extension id: Chrome derives it from the public key in extension/src/manifest.json. */
export const EXTENSION_ID = "epdphlcmihhcbdglgplobajpclnfkfjk";
const DIAGNOSTICS_MAX = 2000;
const DETECT_CACHE_MS = 2000;

interface AgentTab {
  name: string;
  threadId: string;
  pairing: string;
  tabId: number;
  windowId: number;
  url: string;
  title: string;
  loading: boolean;
  /** When the current load started, if one is in progress or settled recently. */
  loadStarted?: number;
  busySeen: boolean;
  attached: boolean;
  events: Diagnostic[];
  seq: number;
}

export interface TargetBrowserOptions {
  home: string;
  env: NodeJS.ProcessEnv;
  log: (line: string) => void;
  broadcast: (method: string, params: unknown) => void;
}

export class TargetBrowserService {
  readonly bridge: Bridge;
  readonly extensionIds: string[];
  private detected: { at: number; value: Promise<BrowserKind[]> } | null = null;
  private readonly tabs = new Map<string, AgentTab>();
  /** Profiles whose tabs are being checked again after their extension reconnected. */
  private readonly reconciling = new Map<string, Promise<void>>();
  private nextTab = 1;
  private changeTimer: NodeJS.Timeout | null = null;
  /** The paired profile each thread's browser uses (`targetBrowser/use`), kept on disk. */
  private readonly threadPairing = new Map<string, string>();
  private readonly threadsFile: string;
  private readonly casts = new Map<string, { cast: Cast; tab: AgentTab }>();
  private readonly tabsTimers = new Map<string, NodeJS.Timeout>();

  constructor(private readonly opts: TargetBrowserOptions) {
    // HIRDD_TARGET_BROWSER_EXTENSION_IDS adds ids (comma-separated), for a store listing's id.
    const extra = (opts.env.HIRDD_TARGET_BROWSER_EXTENSION_IDS ?? "").split(",").map(s => s.trim()).filter(s => /^[a-p]{32}$/.test(s));
    this.extensionIds = [EXTENSION_ID, ...extra];
    this.bridge = new Bridge({ home: opts.home, extensionIds: this.extensionIds, log: opts.log });
    this.bridge.on("changed", () => this.changed());
    this.bridge.on("connected", (c: Connection) => this.onConnected(c));
    this.threadsFile = path.join(opts.home, "target-browser-threads.json");
    try {
      const saved = JSON.parse(fs.readFileSync(this.threadsFile, "utf8")) as Record<string, string>;
      for (const [k, v] of Object.entries(saved)) if (typeof v === "string") this.threadPairing.set(k, v);
    } catch { /* none yet */ }
  }

  private saveThreads(): void {
    writeAtomic(this.threadsFile, JSON.stringify(Object.fromEntries(this.threadPairing), null, 2), 0o600);
  }

  /** Start listening if anything is paired. */
  async start(): Promise<void> {
    await this.bridge.sync();
  }

  async close(): Promise<void> {
    await this.bridge.close();
  }

  private browsers(): Promise<BrowserKind[]> {
    if (!this.detected || Date.now() - this.detected.at > DETECT_CACHE_MS) {
      this.detected = { at: Date.now(), value: detectBrowsers(this.opts.env) };
    }
    return this.detected.value;
  }

  private changed(): void {
    if (this.changeTimer) return;
    this.changeTimer = setTimeout(async () => {
      this.changeTimer = null;
      try { this.opts.broadcast("targetBrowser/changed", await this.list()); } catch (e) { this.opts.log(`target browser: ${(e as Error).message}`); }
    }, 300);
    this.changeTimer.unref?.();
  }

  private async onConnected(c: Connection): Promise<void> {
    c.on("event", (m: any) => this.onEvent(c, m));
    c.on("close", () => {
      for (const t of this.tabs.values()) if (t.pairing === c.pairing.id) t.attached = false;
      for (const [id, x] of this.casts) if (x.tab.pairing === c.pairing.id) void this.endCast(id, "The browser profile disconnected.");
      for (const [thread, pairing] of this.threadPairing) if (pairing === c.pairing.id) this.tabsChanged(thread);
    });
    // Events while it was away are lost: check the tabs it holds before serving them again.
    const r = this.reconcile(c).finally(() => {
      for (const [thread, pairing] of this.threadPairing) if (pairing === c.pairing.id) this.tabsChanged(thread);
    });
    this.reconciling.set(c.pairing.id, r);
    void r.finally(() => { if (this.reconciling.get(c.pairing.id) === r) this.reconciling.delete(c.pairing.id); });
    // Learn which profile folder this is, from the instance id in the extension's storage.
    const browsers = await this.browsers();
    const place = c.info.instance ? findInstance(browsers, this.extensionIds, c.info.instance) : undefined;
    if (place) this.bridge.place(c.pairing.id, place);
  }

  /** Forget tabs closed while the extension was away, and refresh the rest. */
  private async reconcile(c: Connection): Promise<void> {
    if (![...this.tabs.values()].some(t => t.pairing === c.pairing.id)) return;
    let open: { tabId: number; url: string; title: string; status: string }[];
    try {
      open = await c.call("tabs.query", {}) as typeof open;
    } catch (e) {
      this.opts.log(`target browser: cannot list the tabs of a reconnected profile: ${(e as Error).message}`);
      return;
    }
    const byId = new Map(open.map(t => [t.tabId, t]));
    for (const [name, t] of this.tabs) {
      if (t.pairing !== c.pairing.id) continue;
      const now = byId.get(t.tabId);
      if (!now) { this.forgetTab(name); continue; }
      t.url = now.url || t.url;
      t.title = now.title;
      t.loading = now.status === "loading";
      this.tabsChanged(t.threadId);
    }
  }

  /** Calls wait until reconnected profiles' tabs are checked again. */
  private async settled(): Promise<void> {
    if (this.reconciling.size) await Promise.all(this.reconciling.values());
  }

  /** `targetBrowser/list`. */
  async list(): Promise<TargetBrowserListResult> {
    const browsers = await this.browsers();
    const pairings = this.bridge.pairings();
    const placed = new Set<string>();
    const out: TargetBrowser[] = browsers.map(b => ({
      id: b.id,
      name: b.name,
      ...(b.side ? { side: b.side } : {}),
      canOpen: !!b.executable,
      profiles: profilesOf(b, this.extensionIds).map(p => {
        const pairing = pairings.find(x => x.place?.browser === b.id && x.place?.dir === p.dir);
        if (pairing) placed.add(pairing.id);
        return this.profileRow(p.dir, p.name, pairing ? "installed" : p.extension, pairing);
      }),
    }));
    const unplaced = pairings.filter(p => !placed.has(p.id));
    if (unplaced.length) {
      out.push({ id: "other", name: "Other paired profiles", canOpen: false,
        profiles: unplaced.map(p => this.profileRow("", p.browserVersion?.split(" | ").pop() ?? "Paired profile", "installed", p)) });
    }
    return {
      browsers: out,
      extensionIds: this.extensionIds,
      listener: { listening: this.bridge.listening, ...(this.bridge.port ? { port: this.bridge.port } : {}), ...(this.bridge.error ? { error: this.bridge.error } : {}) },
    };
  }

  private profileRow(dir: string, name: string, extension: TargetBrowserProfile["extension"], pairing?: Pairing): TargetBrowserProfile {
    return {
      dir, name, extension,
      ...(pairing ? { pairing: { id: pairing.id, agents: pairing.agents, pairedAt: pairing.pairedAt,
        ...(pairing.extensionVersion ? { extensionVersion: pairing.extensionVersion } : {}),
        ...(pairing.browserVersion ? { browserVersion: pairing.browserVersion } : {}) } } : {}),
      connected: !!pairing && !!this.bridge.connections.get(pairing.id)?.open,
    };
  }

  async pair(agents: boolean): Promise<{ code: string; expiresAt: number }> {
    try {
      const r = await this.bridge.newCode(agents);
      this.changed();
      return r;
    } catch (e) {
      throw new RpcError("internal_error", `HIRD cannot listen on this machine's loopback: ${(e as Error).message}`);
    }
  }

  unpair(id: string): void {
    if (!this.bridge.unpair(id)) throw new RpcError("invalid_params", "There is no such pairing.");
    for (const [name, t] of this.tabs) if (t.pairing === id) this.forgetTab(name);
    let changed = false;
    for (const [thread, pairing] of [...this.threadPairing]) {
      if (pairing === id) { this.threadPairing.delete(thread); this.tabsChanged(thread); changed = true; }
    }
    if (changed) this.saveThreads();
  }

  setAgents(id: string, agents: boolean): void {
    if (!this.bridge.setAgents(id, agents)) throw new RpcError("invalid_params", "There is no such pairing.");
  }

  async open(browser: string, dir: string): Promise<void> {
    const b = (await this.browsers()).find(x => x.id === browser);
    if (!b) throw new RpcError("invalid_params", "This machine has no such browser.");
    try {
      openProfile(b, dir);
    } catch (e) {
      throw new RpcError("invalid_params", (e as Error).message);
    }
  }

  // ── Agents' browser tools ──────────────────────────────────────────────────────────────

  /** A connected profile agents may use, if any. */
  agentConnection(): Connection | undefined {
    for (const p of this.bridge.pairings()) {
      if (!p.agents) continue;
      const c = this.bridge.connections.get(p.id);
      if (c?.open) return c;
    }
    return undefined;
  }

  /** Agents may use the profile holding this pairing: the user's **Agents** switch, and only it. */
  private agentsAllowed(pairing: string): boolean {
    return this.bridge.pairings().some(p => p.id === pairing && p.agents);
  }

  /**
   * Agents' calls of this thread stay here: it uses a profile here that agents may use, or has
   * tabs here they may still use.
   */
  servesThread(threadId: string): boolean {
    const chosen = this.threadPairing.get(threadId);
    if (chosen) return this.agentsAllowed(chosen);
    for (const t of this.tabs.values()) if (t.threadId === threadId && this.agentsAllowed(t.pairing)) return true;
    return false;
  }

  /**
   * The connection an agent's new tab goes to: the profile the user chose for the thread, or
   * else a profile the user allowed agents to use.
   */
  private connectionFor(threadId: string): Connection | undefined {
    const chosen = this.threadPairing.get(threadId);
    if (chosen) {
      if (!this.agentsAllowed(chosen)) {
        throw new RpcError("policy_denied", "The user does not let agents use the browser profile this thread uses on its machine.");
      }
      return this.bridge.connections.get(chosen)?.open ? this.bridge.connections.get(chosen) : undefined;
    }
    return this.agentConnection();
  }

  available(): boolean {
    return !!this.agentConnection();
  }

  /** `browser/call` carried out by `hirdd` in the target browser. */
  async call(p: BrowserCallParams): Promise<BrowserCallResult> {
    const action = p.action as BrowserAction;
    await this.settled();
    if (action.kind === "list") {
      return { kind: "list", tabs: [...this.tabs.values()].filter(t => t.threadId === p.threadId).map(t => this.wire(t)) };
    }
    if (action.kind === "open") {
      const conn = this.connectionFor(p.threadId);
      if (!conn) {
        throw new RpcError("no_window", this.threadPairing.has(p.threadId)
          ? "The browser profile this thread uses on its machine is not connected; open it there."
          : "No browser profile on this machine is paired for agents, and no HIRD window is open.");
      }
      const { tab, started } = await this.openTab(p.threadId, conn, address(action.url));
      const state = await this.waitLoad(tab, started);
      return { kind: "open", ...state };
    }
    const name = (action as { tab: string }).tab;
    const tab = this.tabs.get(name);
    if (!tab || tab.threadId !== p.threadId) throw noTab(name);
    if (!this.agentsAllowed(tab.pairing)) {
      throw new RpcError("policy_denied", "The user stopped agents using this browser profile.");
    }
    const conn = this.bridge.connections.get(tab.pairing);
    if (!conn?.open) throw new RpcError("internal_error", "The browser profile holding this tab is not connected.");
    if (action.kind === "close") {
      this.forgetTab(name);
      await conn.call("tabs.remove", { tabId: tab.tabId }).catch(() => { /* already gone */ });
      return { kind: "close" };
    }
    if (!tab.attached) await this.attach(conn, tab);
    return runOnTab(this.driver(conn, tab), action);
  }

  /**
   * A new tab for the thread, in a window of its own (P635: only the tab in front of a window
   * renders). The window opens blank so console and network are watched from the first request.
   */
  private async openTab(threadId: string, conn: Connection, url: string): Promise<{ tab: AgentTab; started: number }> {
    const w = await conn.call("windows.create", { url: "about:blank", focused: false });
    const t0 = w.tabs?.[0];
    if (!t0) throw new RpcError("internal_error", "The browser did not open a window.");
    const tab: AgentTab = { name: `tb-${this.nextTab++}`, threadId, pairing: conn.pairing.id, tabId: t0.tabId, windowId: w.windowId,
      url: "", title: "", loading: true, busySeen: false, attached: false, events: [], seq: 0 };
    this.tabs.set(tab.name, tab);
    const started = Date.now();
    try {
      await this.attach(conn, tab);
      tab.loadStarted = started;
      await conn.call("tabs.update", { tabId: tab.tabId, url });
    } catch (e) {
      // Nothing is left behind: not the entry, not the window.
      this.tabs.delete(tab.name);
      await conn.call("tabs.remove", { tabId: tab.tabId }).catch(() => { /* gone */ });
      throw e instanceof RpcError ? e : new RpcError("internal_error", (e as Error).message);
    }
    this.tabsChanged(threadId);
    return { tab, started };
  }

  private forgetTab(name: string): void {
    const tab = this.tabs.get(name);
    if (!tab) return;
    this.tabs.delete(name);
    for (const [id, x] of this.casts) if (x.tab.name === name) void this.endCast(id, "The tab was closed.");
    this.tabsChanged(tab.threadId);
  }

  // ── A thread's browser on the target, for the user (slice 2) ───────────────────────────

  threadState(threadId: string): TargetBrowserThreadState {
    const pairing = this.threadPairing.get(threadId);
    return {
      threadId,
      ...(pairing ? { pairing } : {}),
      connected: !!pairing && !!this.bridge.connections.get(pairing)?.open,
      tabs: [...this.tabs.values()].filter(t => t.threadId === threadId).map(t => this.wire(t)),
    };
  }

  private tabsChanged(threadId: string): void {
    if (this.tabsTimers.has(threadId)) return;
    const timer = setTimeout(() => {
      this.tabsTimers.delete(threadId);
      this.opts.broadcast("targetBrowser/tabsChanged", this.threadState(threadId));
    }, 150);
    timer.unref?.();
    this.tabsTimers.set(threadId, timer);
  }

  /** `targetBrowser/use`: the thread's browser uses this pairing, or stops (closing its tabs there). */
  async use(threadId: string, pairing: string | undefined): Promise<TargetBrowserThreadState> {
    if (pairing !== undefined && !this.bridge.pairings().some(x => x.id === pairing)) {
      throw new RpcError("invalid_params", "There is no such pairing.");
    }
    const before = this.threadPairing.get(threadId);
    if (pairing === before) return this.threadState(threadId);
    // A handoff closes the tabs of the previous host (P444).
    for (const t of [...this.tabs.values()]) {
      if (t.threadId !== threadId) continue;
      const conn = this.bridge.connections.get(t.pairing);
      this.forgetTab(t.name);
      await conn?.call("tabs.remove", { tabId: t.tabId }).catch(() => { /* gone */ });
    }
    if (pairing === undefined) this.threadPairing.delete(threadId);
    else this.threadPairing.set(threadId, pairing);
    this.saveThreads();
    this.tabsChanged(threadId);
    return this.threadState(threadId);
  }

  /** `targetBrowser/tab`: the user opens, closes or navigates a tab; it does not wait for the load. */
  async userTab(threadId: string, action: BrowserAction): Promise<TargetBrowserThreadState> {
    await this.settled();
    if (action.kind === "open") {
      const pairing = this.threadPairing.get(threadId);
      if (!pairing) throw new RpcError("invalid_params", "This thread does not use a browser on its machine; choose a profile first.");
      const conn = this.bridge.connections.get(pairing);
      if (!conn?.open) throw new RpcError("invalid_params", "That browser profile is not connected; open it on its machine.");
      await this.openTab(threadId, conn, address(action.url));
      return this.threadState(threadId);
    }
    if (action.kind !== "close" && action.kind !== "navigate") throw new RpcError("invalid_params", "Only open, close and navigate.");
    const tab = this.tabs.get(action.tab);
    if (!tab || tab.threadId !== threadId) throw noTab(action.tab);
    const conn = this.bridge.connections.get(tab.pairing);
    if (action.kind === "close") {
      this.forgetTab(tab.name);
      await conn?.call("tabs.remove", { tabId: tab.tabId }).catch(() => { /* gone */ });
      return this.threadState(threadId);
    }
    if (!conn?.open) throw new RpcError("invalid_params", "That browser profile is not connected.");
    const d = this.driver(conn, tab);
    if (action.url !== undefined && action.url !== null) await d.navigate(address(action.url));
    else if (action.history === "back" || action.history === "forward" || action.history === "reload") await d.history(action.history);
    else throw new RpcError("invalid_params", "Give url, or history back, forward or reload.");
    this.tabsChanged(threadId);
    return this.threadState(threadId);
  }

  /** `targetBrowser/cast`: one cast per tab; a new one ends the previous. */
  async cast(p: TargetBrowserCastParams): Promise<void> {
    await this.settled();
    const tab = this.tabs.get(p.tab);
    if (!tab || tab.threadId !== p.threadId) throw noTab(p.tab);
    const conn = this.bridge.connections.get(tab.pairing);
    if (!conn?.open) throw new RpcError("invalid_params", "That browser profile is not connected.");
    if (typeof p.cast !== "string" || !p.cast || p.cast.length > 128) throw new RpcError("invalid_params", "A cast id is required.");
    for (const [id, x] of this.casts) if (x.tab.name === tab.name && id !== p.cast) await this.endCast(id, "The tab is shown on another device.");
    await this.endCast(p.cast);
    if (!tab.attached) await this.attach(conn, tab);
    const id = p.cast;
    const cast = new Cast(id, tab.name, {
      send: (method, params) => conn.call("debugger.send", { tabId: tab.tabId, method, params: params ?? {} }),
      frame: (seq, data, width, height) => this.opts.broadcast("targetBrowser/frame", { cast: id, seq, data, width, height }),
      state: s => this.opts.broadcast("targetBrowser/castState", { cast: id, ...s }),
    }, p.viewport);
    this.casts.set(id, { cast, tab });
    try {
      await cast.start();
    } catch (e) {
      this.casts.delete(id);
      throw new RpcError("internal_error", `The browser would not cast this tab: ${(e as Error).message}`);
    }
    this.opts.broadcast("targetBrowser/castState", { cast: id, url: tab.url, title: tab.title, loading: tab.loading });
  }

  async uncast(id: string): Promise<void> {
    await this.endCast(id);
  }

  private async endCast(id: string, reason?: string): Promise<void> {
    const x = this.casts.get(id);
    if (!x) return;
    this.casts.delete(id);
    await x.cast.stop(reason);
  }

  async frameAck(id: string, seq: number): Promise<void> {
    await this.casts.get(id)?.cast.ack(seq);
  }

  async input(p: TargetBrowserInputParams): Promise<void> {
    const x = this.casts.get(p.cast);
    if (!x) throw new RpcError("invalid_params", "That cast has ended.");
    await x.cast.input(Array.isArray(p.samples) ? p.samples.slice(0, 500) : [], p.viewport ?? undefined);
  }

  private wire(t: AgentTab): BrowserTab {
    return { tab: t.name, url: t.url, title: t.title, loading: t.loading };
  }

  private async attach(conn: Connection, tab: AgentTab): Promise<void> {
    try {
      await conn.call("debugger.attach", { tabId: tab.tabId });
    } catch (e) {
      if (!/already attached/i.test((e as Error).message)) {
        throw new RpcError("internal_error", `The browser would not let HIRD drive this tab: ${(e as Error).message}`);
      }
    }
    tab.attached = true;
    for (const m of ["Page.enable", "Runtime.enable", "Network.enable"]) {
      await conn.call("debugger.send", { tabId: tab.tabId, method: m }).catch(() => { /* reported on use */ });
    }
  }

  private driver(conn: Connection, tab: AgentTab): TabDriver {
    return {
      send: (method, params) => conn.call("debugger.send", { tabId: tab.tabId, method, params: params ?? {} }),
      state: () => this.wire(tab),
      diagnostics: () => tab.events,
      navigate: async url => {
        tab.loading = true; tab.busySeen = false; tab.loadStarted = Date.now();
        await conn.call("tabs.update", { tabId: tab.tabId, url });
      },
      history: async step => {
        tab.loading = true; tab.busySeen = false; tab.loadStarted = Date.now();
        await conn.call(step === "back" ? "tabs.goBack" : step === "forward" ? "tabs.goForward" : "tabs.reload", { tabId: tab.tabId })
          .catch(e => { if (step !== "reload") throw new RpcError("invalid_params", `There is no page to go ${step} to.`); throw e; });
      },
      waitLoad: since => this.waitLoad(tab, since),
    };
  }

  /** The window host's rule: done when a page loaded (seen busy, or idle for the grace), or the bound passed. */
  private async waitLoad(tab: AgentTab, since: number): Promise<BrowserTab> {
    for (;;) {
      if (!this.tabs.has(tab.name)) throw new RpcError("internal_error", "The tab was closed.");
      const now = Date.now();
      const page = !!tab.url && tab.url !== "about:blank";
      const idle = now - (tab.loadStarted ?? since) >= LOAD_GRACE_MS;
      if ((page && !tab.loading && (tab.busySeen || idle)) || now - since >= LOAD_LIMIT_MS) return this.wire(tab);
      await new Promise(r => setTimeout(r, 50));
    }
  }

  private onEvent(conn: Connection, m: any): void {
    const tab = [...this.tabs.values()].find(t => t.pairing === conn.pairing.id && t.tabId === m.tabId);
    // A closed window is not read here: Chrome reports each of its tabs as removed, and a tab
    // the user dragged into another window lives on there.
    if (!tab) return;
    switch (m.name) {
      case "tabs.updated":
        tab.url = m.url || tab.url;
        tab.title = m.title ?? tab.title;
        if (m.status === "loading") { tab.loading = true; tab.busySeen = true; tab.loadStarted ??= Date.now(); }
        if (m.status === "complete") tab.loading = false;
        this.tabsChanged(tab.threadId);
        for (const [id, x] of this.casts) {
          if (x.tab === tab) this.opts.broadcast("targetBrowser/castState", { cast: id, url: tab.url, title: tab.title, loading: tab.loading });
        }
        break;
      case "tabs.removed":
        this.forgetTab(tab.name);
        break;
      case "debugger.detach":
        // The user pressed Cancel on the browser's bar, or the tab went away.
        tab.attached = false;
        for (const [id, x] of this.casts) if (x.tab === tab) void this.endCast(id, "The browser stopped HIRD from showing this tab (Cancel on its bar).");
        break;
      case "debugger.event":
        for (const x of this.casts.values()) if (x.tab === tab) x.cast.onEvent(m.method, m.params ?? {});
        if (typeof m.method === "string" && (m.method.startsWith("Network.") || m.method === "Runtime.consoleAPICalled" || m.method === "Runtime.exceptionThrown")) {
          tab.events.push([++tab.seq, { method: m.method, params: m.params ?? {} }]);
          if (tab.events.length > DIAGNOSTICS_MAX) tab.events.splice(0, tab.events.length - DIAGNOSTICS_MAX);
        }
        break;
    }
  }
}
