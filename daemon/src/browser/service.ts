// The browser on the target (P638): the user's own browsers, through HIRD's extension in the
// profiles they paired. Lists browsers × profiles, pairs and forgets profiles, opens a profile
// that is not running, and carries out agents' `browser_*` tools in a paired profile, with no
// window or phone attached. Listing tabs needs nothing more; everything else needs the user's
// permission for that thread and that profile, asked in the thread (P680).
import type {
  BrowserAction, BrowserCallParams, BrowserCallResult, BrowserTab, TargetBrowser, TargetBrowserListResult, TargetBrowserProfile,
} from "../protocol/generated/types.js";
import { RpcError } from "../protocol/rpc.js";
import { LOAD_GRACE_MS, LOAD_LIMIT_MS, address, noTab, runOnTab, type Diagnostic, type TabDriver } from "./actions.js";
import { Bridge, type Connection, type Pairing } from "./bridge.js";
import { detectBrowsers, findInstance, openProfile, profilesOf, type BrowserKind } from "./profiles.js";

/** HIRD's extension id: Chrome derives it from the public key in extension/src/manifest.json. */
export const EXTENSION_ID = "epdphlcmihhcbdglgplobajpclnfkfjk";

/** What an agent asks to do in a profile, for the request the user answers (P680). */
export interface BrowserAsk { pairing: string; browser: string; profile: string; summary: string }
/**
 * Asks the user in the thread. Resolves once they allowed it (the grant is recorded by then);
 * throws, in words for the agent, when they denied it or have not answered yet.
 */
export type BrowserAuthorize = (threadId: string, ask: BrowserAsk) => Promise<void>;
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
  /** Tabs by name. A tab an agent listed but no thread drives yet has `threadId` "". */
  private readonly tabs = new Map<string, AgentTab>();
  /** Raises the permission request; set by the agent mesh. Without it, agents only list. */
  authorize: BrowserAuthorize | null = null;
  /** Profiles whose tabs are being checked again after their extension reconnected. */
  private readonly reconciling = new Map<string, Promise<void>>();
  private changeTimer: NodeJS.Timeout | null = null;

  constructor(private readonly opts: TargetBrowserOptions) {
    // HIRDD_TARGET_BROWSER_EXTENSION_IDS adds ids (comma-separated), for a store listing's id.
    const extra = (opts.env.HIRDD_TARGET_BROWSER_EXTENSION_IDS ?? "").split(",").map(s => s.trim()).filter(s => /^[a-p]{32}$/.test(s));
    this.extensionIds = [EXTENSION_ID, ...extra];
    this.bridge = new Bridge({ home: opts.home, extensionIds: this.extensionIds, log: opts.log });
    this.bridge.on("changed", () => this.changed());
    this.bridge.on("connected", (c: Connection) => this.onConnected(c));
    // A forgotten or replaced pairing takes its tabs with it.
    this.bridge.on("forgotten", (id: string) => { for (const [name, t] of this.tabs) if (t.pairing === id) this.tabs.delete(name); });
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
    });
    // A new browser run: Chrome may have given these tab ids to other tabs, so the tabs held
    // from the previous run (their handles name it) are gone, whoever drove them.
    for (const [name, t] of [...this.tabs]) if (t.pairing === c.pairing.id && name !== tabName(c, t.tabId)) this.dropTab(name);
    // Events while it was away are lost: check the tabs it holds before serving them again.
    const r = this.reconcile(c);
    this.reconciling.set(c.pairing.id, r);
    void r.finally(() => { if (this.reconciling.get(c.pairing.id) === r) this.reconciling.delete(c.pairing.id); });
    // Learn which profile folder this is, from the instance id in the extension's storage.
    const browsers = await this.browsers();
    const place = c.info.instance ? findInstance(browsers, this.extensionIds, c.info.instance) : undefined;
    if (place) this.bridge.place(c.pairing.id, place);
  }

  /** Forget tabs closed while the extension was away, and refresh the rest. */
  private async reconcile(c: Connection): Promise<void> {
    if (!Object.keys(c.pairing.owners ?? {}).length && ![...this.tabs.values()].some(t => t.pairing === c.pairing.id)) return;
    let open: { tabId: number; windowId: number; url: string; title: string; status: string }[];
    try {
      open = await c.call("tabs.query", {}) as typeof open;
    } catch (e) {
      this.opts.log(`target browser: cannot list the tabs of a reconnected profile: ${(e as Error).message}`);
      return;
    }
    if (!Array.isArray(open) || this.bridge.connections.get(c.pairing.id) !== c) return;
    const byId = new Map(open.map(t => [t.tabId, t]));
    this.bridge.pruneOwners(c.pairing.id, new Set(byId.keys()));
    // A fresh hirdd has no tabs in memory: bring back the ones a thread drove, as the profile
    // still has them, without attaching a debugger until a thread uses them.
    for (const o of open) {
      const threadId = this.bridge.owner(c.pairing.id, o.tabId);
      if (!threadId || [...this.tabs.values()].some(t => t.pairing === c.pairing.id && t.tabId === o.tabId)) continue;
      const t: AgentTab = { name: tabName(c, o.tabId), threadId, pairing: c.pairing.id, tabId: o.tabId, windowId: o.windowId,
        url: o.url, title: o.title, loading: o.status === "loading", busySeen: false, attached: false, events: [], seq: 0 };
      this.tabs.set(t.name, t);
    }
    for (const [name, t] of this.tabs) {
      if (t.pairing !== c.pairing.id) continue;
      const now = byId.get(t.tabId);
      if (!now) { this.dropTab(name); continue; }
      t.url = now.url || t.url;
      t.title = now.title;
      t.loading = now.status === "loading";
    }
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
      ...(pairing ? { pairing: { id: pairing.id, grants: (pairing.grants ?? []).map(g => ({ threadId: g.threadId, grantedAt: g.grantedAt })), pairedAt: pairing.pairedAt,
        ...(pairing.extensionVersion ? { extensionVersion: pairing.extensionVersion } : {}),
        ...(pairing.browserVersion ? { browserVersion: pairing.browserVersion } : {}) } } : {}),
      connected: !!pairing && !!this.bridge.connections.get(pairing.id)?.open,
    };
  }

  async pair(): Promise<{ code: string; expiresAt: number }> {
    try {
      const r = await this.bridge.newCode();
      this.changed();
      return r;
    } catch (e) {
      throw new RpcError("internal_error", `HIRD cannot listen on this machine's loopback: ${(e as Error).message}`);
    }
  }

  unpair(id: string): void {
    if (!this.bridge.unpair(id)) throw new RpcError("invalid_params", "There is no such pairing.");
    for (const [name, t] of this.tabs) if (t.pairing === id) this.tabs.delete(name);
  }

  /** Whether this thread's agents may use the profile holding this pairing (P680). */
  granted(pairing: string, threadId: string): boolean {
    return this.bridge.pairings().some(p => p.id === pairing && (p.grants ?? []).some(g => g.threadId === threadId));
  }

  /** The user allowed a thread's agents to use a profile. */
  grant(pairing: string, threadId: string): void {
    if (!this.bridge.setGrant(pairing, threadId, true)) throw new RpcError("invalid_params", "There is no such pairing.");
  }

  /** `targetBrowser/revoke`: the thread's agents are asked again next time. */
  revoke(pairing: string, threadId: string): void {
    if (!this.bridge.setGrant(pairing, threadId, false)) throw new RpcError("invalid_params", "There is no such pairing.");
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

  /** A tab is gone, or no longer HIRD's: forget it and who drove it. */
  private dropTab(name: string): void {
    const t = this.tabs.get(name);
    if (!t) return;
    this.tabs.delete(name);
    this.bridge.setOwner(t.pairing, t.tabId, undefined);
  }

  /** A thread drives this tab from now on, also after `hirdd` restarts. */
  private own(t: AgentTab, threadId: string): void {
    t.threadId = threadId;
    this.bridge.setOwner(t.pairing, t.tabId, threadId);
  }

  /** The connected profiles, in the list's order. */
  private connected(): Connection[] {
    return this.bridge.pairings().map(p => this.bridge.connections.get(p.id)).filter((c): c is Connection => !!c?.open);
  }

  /** The profile an agent's new tab opens in: one this thread may use already, else the first connected. */
  private openConnection(threadId: string): Connection | undefined {
    const all = this.connected();
    return all.find(c => this.granted(c.pairing.id, threadId)) ?? all[0];
  }

  /** The thread drives tabs here, so its calls stay here. */
  servesThread(threadId: string): boolean {
    for (const t of this.tabs.values()) if (t.threadId === threadId) return true;
    // Also before a restarted hirdd has rebuilt them: the thread drove tabs in a paired profile.
    return this.bridge.pairings().some(p => Object.values(p.owners ?? {}).includes(threadId));
  }

  /** A paired profile is connected: agents can at least list its tabs. */
  available(): boolean {
    return this.connected().length > 0;
  }

  /** "Microsoft Edge" and "Work" for a pairing, for the request the user answers. */
  private async names(pairing: string): Promise<{ browser: string; profile: string }> {
    for (const b of (await this.list()).browsers) {
      const p = b.profiles.find(x => x.pairing?.id === pairing);
      if (p) return { browser: b.id === "other" ? "A browser" : b.name, profile: p.name };
    }
    return { browser: "A browser", profile: "a paired profile" };
  }

  /** Nothing but listing runs before the user allowed this thread to use the profile (P680). */
  private async permit(threadId: string, pairing: string, summary: string): Promise<void> {
    if (this.granted(pairing, threadId)) return;
    if (!this.authorize) throw new RpcError("policy_denied", "The user has not allowed this thread's agents to use this browser profile.");
    await this.authorize(threadId, { pairing, ...(await this.names(pairing)), summary });
    if (!this.granted(pairing, threadId)) throw new RpcError("policy_denied", "The user has not allowed this thread's agents to use this browser profile.");
  }

  /** Every tab of the connected profiles, titles and addresses only: what agents may read unasked. */
  private async listAll(): Promise<BrowserTab[]> {
    const out: BrowserTab[] = [];
    for (const conn of this.connected()) {
      let open: { tabId: number; windowId: number; url: string; title: string; status: string }[];
      try {
        open = await conn.call("tabs.query", {}) as typeof open;
      } catch {
        continue;
      }
      if (!Array.isArray(open)) continue;
      const ids = new Set(open.map(t => t.tabId));
      this.bridge.pruneOwners(conn.pairing.id, ids);
      for (const [name, t] of this.tabs) if (t.pairing === conn.pairing.id && !t.threadId && !ids.has(t.tabId)) this.tabs.delete(name);
      for (const o of open) {
        let t = [...this.tabs.values()].find(x => x.pairing === conn.pairing.id && x.tabId === o.tabId);
        if (!t) {
          // Who drove it before hirdd restarted still does.
          t = { name: tabName(conn, o.tabId), threadId: this.bridge.owner(conn.pairing.id, o.tabId) ?? "", pairing: conn.pairing.id, tabId: o.tabId, windowId: o.windowId,
            url: o.url, title: o.title, loading: o.status === "loading", busySeen: false, attached: false, events: [], seq: 0 };
          this.tabs.set(t.name, t);
        }
        if (o.url.startsWith("chrome-extension://") || o.url.startsWith("devtools://")) continue;
        out.push({ tab: t.name, url: o.url || t.url, title: o.title, loading: o.status === "loading" });
      }
    }
    return out;
  }

  /** `browser/call` carried out by `hirdd` in the target browser. */
  async call(p: BrowserCallParams): Promise<BrowserCallResult> {
    const action = p.action as BrowserAction;
    if (this.reconciling.size) await Promise.all(this.reconciling.values());
    if (action.kind === "list") return { kind: "list", tabs: await this.listAll() };
    if (action.kind === "open") {
      const conn = this.openConnection(p.threadId);
      if (!conn) throw new RpcError("no_window", "No paired browser profile on this machine is connected, and no HIRD window is open.");
      const url = address(action.url);
      await this.permit(p.threadId, conn.pairing.id, `Open ${url} in a new window`);
      if (!conn.open) throw new RpcError("internal_error", "The browser profile disconnected.");
      // Each agent tab is a window of its own (P635): only the tab in front of a window renders.
      // The window opens blank so console and network are watched from the page's first request.
      const w = await conn.call("windows.create", { url: "about:blank", focused: false });
      const t0 = w.tabs?.[0];
      if (!t0) throw new RpcError("internal_error", "The browser did not open a window.");
      const tab: AgentTab = { name: tabName(conn, t0.tabId), threadId: p.threadId, pairing: conn.pairing.id, tabId: t0.tabId, windowId: w.windowId,
        url: "", title: "", loading: true, busySeen: false, attached: false, events: [], seq: 0 };
      this.tabs.set(tab.name, tab);
      this.own(tab, p.threadId);
      const started = Date.now();
      try {
        await this.attach(conn, tab);
        tab.loadStarted = started;
        await conn.call("tabs.update", { tabId: tab.tabId, url });
      } catch (e) {
        // Nothing is left behind: not the entry, not the window.
        this.dropTab(tab.name);
        await conn.call("tabs.remove", { tabId: tab.tabId }).catch(() => { /* gone */ });
        throw e instanceof RpcError ? e : new RpcError("internal_error", (e as Error).message);
      }
      const state = await this.waitLoad(tab, started);
      return { kind: "open", ...state };
    }
    const name = (action as { tab: string }).tab;
    const tab = this.tabs.get(name);
    if (!tab || (tab.threadId && tab.threadId !== p.threadId)) throw noTab(name);
    await this.permit(p.threadId, tab.pairing, summarize(action, tab));
    // Another thread may have taken the tab while this one waited for the user.
    if (this.tabs.get(name) !== tab || (tab.threadId && tab.threadId !== p.threadId)) throw noTab(name);
    // A tab the user opened becomes this thread's once its agent may drive it.
    if (!tab.threadId) this.own(tab, p.threadId);
    const conn = this.bridge.connections.get(tab.pairing);
    if (!conn?.open) throw new RpcError("internal_error", "The browser profile holding this tab is not connected.");
    if (action.kind === "close") {
      this.dropTab(name);
      await conn.call("tabs.remove", { tabId: tab.tabId }).catch(() => { /* already gone */ });
      return { kind: "close" };
    }
    if (!tab.attached) await this.attach(conn, tab);
    return runOnTab(this.driver(conn, tab), action);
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
        break;
      case "tabs.removed":
        this.dropTab(tab.name);
        break;
      case "debugger.detach":
        // The user pressed Cancel on the browser's bar, or the tab went away.
        tab.attached = false;
        break;
      case "debugger.event":
        if (typeof m.method === "string" && (m.method.startsWith("Network.") || m.method === "Runtime.consoleAPICalled" || m.method === "Runtime.exceptionThrown")) {
          tab.events.push([++tab.seq, { method: m.method, params: m.params ?? {} }]);
          if (tab.events.length > DIAGNOSTICS_MAX) tab.events.splice(0, tab.events.length - DIAGNOSTICS_MAX);
        }
        break;
    }
  }
}

/** One plain line for the request: what the agent asked to do, and where. */
function summarize(action: BrowserAction, tab: AgentTab): string {
  const page = tab.title ? `“${tab.title}” (${tab.url})` : tab.url || "a tab";
  switch (action.kind) {
    case "navigate": return action.url ? `Go to ${action.url} in ${page}` : `Go ${action.history ?? "back"} in ${page}`;
    case "snapshot": return `Read the page ${page}`;
    case "screenshot": return `Take a picture of ${page}`;
    case "click": return `Click in ${page}`;
    case "type": return `Type in ${page}`;
    case "press": return `Press keys in ${page}`;
    case "eval": return `Run a script in ${page}`;
    case "console": return `Read the console of ${page}`;
    case "network": return `Read the network requests of ${page}`;
    case "close": return `Close ${page}`;
    default: return `Use ${page}`;
  }
}

/**
 * A tab's handle: its pairing, the browser run and the browser's own tab id, so the same tab
 * keeps its handle when `hirdd` restarts, and a handle never moves to another tab: the browser
 * does not reuse a tab id while it runs, and a new run gives every tab a new handle.
 */
function tabName(conn: Connection, tabId: number): string {
  const run = (conn.info?.session ?? "").replace(/^s-/, "").slice(0, 4).toLowerCase() || "0";
  return `tb-${conn.pairing.id.replace(/^p-/, "").slice(0, 6).toLowerCase()}${run}-${tabId}`;
}
