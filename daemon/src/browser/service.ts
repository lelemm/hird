// The browser on the target (P638): the user's own browsers, through HIRD's extension in the
// profiles they paired. Lists browsers × profiles, pairs and forgets profiles, opens a profile
// that is not running, and carries out agents' `browser_*` tools in a paired profile, with no
// window or phone attached. Listing tabs needs nothing more; everything else needs the user's
// permission for that thread and that profile, asked in the thread (P680).
import { AsyncLocalStorage } from "node:async_hooks";
import fs from "node:fs";
import path from "node:path";
import { browserPasskeyScript, PASSKEY_BINDING, PASSKEY_CONTROL, PASSKEY_EXTENSION_UPDATE, PASSKEY_LEASE_MS, PASSKEY_NOTICE } from "./passkeys.js";
import type {
  BrowserAction, BrowserCallParams, BrowserCallResult, BrowserTab, TargetBrowser, TargetBrowserAgentState, TargetBrowserCastParams, TargetBrowserInputParams,
  TargetBrowserListResult, TargetBrowserProfile, TargetBrowserSuggestParams, TargetBrowserSuggestResult, TargetBrowserThreadState,
} from "../protocol/generated/types.js";
import { writeAtomic } from "../util/fsx.js";
import { Cast } from "./cast.js";
import { AgentCursor } from "./cursor.js";
import { toViewportPixels } from "./observation.js";
import { RpcError } from "../protocol/rpc.js";
import { LOAD_GRACE_MS, LOAD_LIMIT_MS, address, agentSide, noTab, runOnTab, type AgentSide, type Diagnostic, type TabDriver } from "./actions.js";
import { Bridge, BrowserRefusal, type Connection, type Pairing } from "./bridge.js";
import { detectBrowsers, findInstance, openProfile, profilesOf, type BrowserKind } from "./profiles.js";
import { HISTORY_DAYS, HISTORY_RESULTS, RecentAddresses, TEXT_MAX, rank, type Candidate } from "./suggest.js";

/** How long a press waits for the window's state to be read before it goes out (local calls). */
const RAISE_CHECK_MS = 100;
/** When the window is looked at again after such a press reached the browser. */
const RAISE_SEEN_MS = 400;
interface RaiseWatch { windowId: number; state: string; focused: boolean }
/** How long an agent action waits for the user to let go of a press in a cast (P735). */
const USER_PRESS_WAIT_MS = 2000;
/** How long focus emulation outlasts an agent's last action on a tab. */
const AGENT_FOCUS_MS = 3000;
/** Why a click in the cast brought the browser window forward on the target (P733). */
export const RAISE_NOTICE = "A click here brought this tab's browser window forward on the machine, because the tab is the one in front in that window.";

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
/** What a tab's console and network log may hold, in bytes of JSON. */
const DIAGNOSTICS_BYTES = 4 * 1024 * 1024;
/** Longer strings are cut, longer arrays shortened, deeper objects dropped, when stored. */
const KEEP_STRING = 4096;
const KEEP_ITEMS = 100;
const KEEP_DEPTH = 8;

/** A bounded copy of a debugger event's parameters. */
export function shrink(v: unknown, depth: number): unknown {
  if (typeof v === "string") return v.length > KEEP_STRING ? `${v.slice(0, KEEP_STRING)}… (${v.length} characters)` : v;
  if (v === null || typeof v !== "object") return v;
  if (depth >= KEEP_DEPTH) return "…";
  if (Array.isArray(v)) return v.slice(0, KEEP_ITEMS).map(x => shrink(x, depth + 1));
  const out: Record<string, unknown> = {};
  let n = 0;
  for (const [k, x] of Object.entries(v)) {
    if (n++ >= KEEP_ITEMS) break;
    out[k] = shrink(x, depth + 1);
  }
  return out;
}
const DETECT_CACHE_MS = 2000;

interface OpenTab {
  tabId: number;
  windowId: number;
  url: string;
  title: string;
  status: string;
}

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
  attaching?: Promise<void>;
  passkeyBlocked?: boolean;
  /** Casts and recent agent actions using the tab: focus emulation is on while any does (P733). */
  focusHolds?: number;
  focusOn?: boolean;
  focusTimer?: NodeJS.Timeout;
  events: Diagnostic[];
  /** The JSON size of `events`, and of each, for the byte budget. */
  eventBytes?: number;
  eventSizes?: number[];
  seq: number;
  /** The agent's input and pictures on this tab (P734), made on first use. */
  agent?: AgentSide;
  /** Waits for one screencast frame for an agent's picture. */
  frameWaiter?: (frame: { data: string; metadata: Record<string, number> } | null) => boolean;
  /** The agent's cursor on this tab (P735), with `agent`. */
  cursor?: AgentCursor;
  /** What the casts of this tab were last told about the agent, to send only changes. */
  agentSent?: string;
  agentTimer?: NodeJS.Timeout;
  /** Whether someone could see the tab in its browser window, and when that was read. */
  seen?: { at: number; visible: boolean };
}

/** Rewritten by the agent mesh into words naming the machine (`noBrowserText`). */
export const NO_PROFILE = "No paired browser profile on this machine is connected.";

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
  /** The paired profile each thread's browser uses (`targetBrowser/use`), kept on disk. */
  private readonly threadPairing = new Map<string, string>();
  /** Threads whose user chose this device's browser instead (stored as `null`, which older
   *  `hirdd`s skip): agents' calls go to the window first there. */
  private readonly deviceThreads = new Set<string>();
  private readonly threadsFile: string;
  private readonly replacements = new Map<string, Promise<void>>();
  private readonly pendingCasts = new Set<TargetBrowserCastParams>();
  private readonly casts = new Map<string, { cast: Cast; tab: AgentTab; passkeyReported?: boolean; raiseNoticed?: boolean; raiseWatch?: RaiseWatch; inputs?: Promise<void> }>();
  private readonly tabsTimers = new Map<string, NodeJS.Timeout>();
  /** Addresses the user opened through HIRD, per profile, for suggestions (P737); memory only. */
  private readonly recent = new RecentAddresses();

  constructor(private readonly opts: TargetBrowserOptions) {
    // HIRDD_TARGET_BROWSER_EXTENSION_IDS adds ids (comma-separated), for a store listing's id.
    const extra = (opts.env.HIRDD_TARGET_BROWSER_EXTENSION_IDS ?? "").split(",").map(s => s.trim()).filter(s => /^[a-p]{32}$/.test(s));
    this.extensionIds = [EXTENSION_ID, ...extra];
    this.bridge = new Bridge({ home: opts.home, extensionIds: this.extensionIds, log: opts.log });
    this.bridge.on("changed", () => this.changed());
    this.bridge.on("connected", (c: Connection) => this.onConnected(c));
    // A forgotten or replaced pairing takes its tabs, and their casts, with it.
    this.bridge.on("forgotten", (id: string) => this.forgetPairing(id));
    this.threadsFile = path.join(opts.home, "target-browser-threads.json");
    try {
      const saved = JSON.parse(fs.readFileSync(this.threadsFile, "utf8")) as Record<string, string | null>;
      for (const [k, v] of Object.entries(saved)) {
        if (typeof v === "string") this.threadPairing.set(k, v);
        else if (v === null) this.deviceThreads.add(k);
      }
    } catch { /* none yet */ }
  }

  private saveThreads(): void {
    const out: Record<string, string | null> = Object.fromEntries(this.threadPairing);
    for (const t of this.deviceThreads) out[t] = null;
    writeAtomic(this.threadsFile, JSON.stringify(out, null, 2), 0o600);
  }

  /** Start listening if anything is paired. */
  async start(): Promise<void> {
    await this.bridge.sync();
  }

  async close(): Promise<void> {
    // Take the agents' cursors away while the browser can still be told (bounded).
    await Promise.race([
      Promise.all([...this.tabs.values()].map(t => t.cursor?.hide())),
      new Promise(r => setTimeout(r, 2000)),
    ]);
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

  private profileChanged(id: string): void {
    for (const [thread, pairing] of this.threadPairing) if (pairing === id) this.tabsChanged(thread);
    for (const tab of this.tabs.values()) if (tab.pairing === id) this.tabsChanged(tab.threadId);
  }

  private async onConnected(c: Connection): Promise<void> {
    c.on("event", (m: any) => this.onEvent(c, m));
    c.on("close", () => {
      for (const t of this.tabs.values()) if (t.pairing === c.pairing.id) { t.attached = false; t.passkeyBlocked = false; t.focusOn = false; }
      for (const [id, x] of this.casts) if (x.tab.pairing === c.pairing.id) void this.endCast(id, "The browser profile disconnected.");
      this.profileChanged(c.pairing.id);
    });
    // A new browser run: Chrome may have given these tab ids to other tabs, so the tabs held
    // from the previous run (their handles name it) are gone, whoever drove them.
    for (const [name, t] of [...this.tabs]) if (t.pairing === c.pairing.id && name !== tabName(c, t.tabId)) this.forgetTab(name);
    // Events while it was away are lost: check the tabs it holds before serving them again.
    const r = this.reconcile(c).finally(() => {
      this.profileChanged(c.pairing.id);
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
    if (!Object.keys(c.pairing.owners ?? {}).length && ![...this.tabs.values()].some(t => t.pairing === c.pairing.id)) return;
    let open: OpenTab[];
    try {
      open = await c.call("tabs.query", {}) as typeof open;
    } catch (e) {
      this.opts.log(`target browser: cannot list the tabs of a reconnected profile: ${(e as Error).message}`);
      return;
    }
    if (!Array.isArray(open) || this.bridge.connections.get(c.pairing.id) !== c) return;
    const byId = new Map(open.map(t => [t.tabId, t]));
    this.bridge.pruneOwners(c.pairing.id, new Set(byId.keys()));
    // A fresh daemon has no in-memory tabs. Restore only previously owned tabs
    // confirmed by this profile, without attaching a debugger or waiting for an agent.
    for (const o of open) {
      const thread = this.bridge.owner(c.pairing.id, o.tabId);
      if (thread) this.remember(c, o, thread);
    }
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
    this.forgetPairing(id);
  }

  /** A pairing forgotten, or replaced by pairing the profile again: its tabs, their casts, and
   * the threads that chose it, which choose again. */
  private forgetPairing(id: string): void {
    this.recent.forget(id);
    for (const [name, t] of [...this.tabs]) if (t.pairing === id) this.forgetTab(name);
    let changed = false;
    for (const [thread, pairing] of [...this.threadPairing]) {
      if (pairing === id) { this.threadPairing.delete(thread); this.tabsChanged(thread); changed = true; }
    }
    if (changed) this.saveThreads();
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
    t.agent?.input.cancel("The tab was closed.");
    void t.cursor?.hide();
    clearTimeout(t.agentTimer);
    this.bridge.setOwner(t.pairing, t.tabId, undefined);
  }

  /** A thread drives this tab from now on, also after `hirdd` restarts. */
  private own(t: AgentTab, threadId: string): void {
    if (t.threadId !== threadId && t.agent) {
      // Another thread's actions and pictures do not carry over.
      t.agent.input.cancel("Another thread took this tab.");
      t.agent.input.unblock();
      t.agent.pictures.clear();
      void t.cursor?.hide();
    }
    t.threadId = threadId;
    this.bridge.setOwner(t.pairing, t.tabId, threadId);
  }

  /** The connected profiles, in the list's order. */
  private connected(): Connection[] {
    return this.bridge.pairings().map(p => this.bridge.connections.get(p.id)).filter((c): c is Connection => !!c?.open);
  }

  /**
   * The profile an agent's new tab opens in (P749): a profile this thread may use comes first
   * (the one the user chose for the thread's browser, else any granted one), then the chosen
   * one, then the first connected. Which profile's window is in front never decides it. When
   * the thread may use a profile that is not connected now, its extension is given a moment to
   * reconnect (an MV3 worker re-dials within 30 s); a profile it may not use is never taken
   * instead, since that would ask the user about the wrong profile.
   */
  private async openConnection(threadId: string): Promise<Connection> {
    const chosen = this.threadPairing.get(threadId);
    const live = (id: string) => { const c = this.bridge.connections.get(id); return c?.open ? c : undefined; };
    const grantedIds = this.bridge.pairings().map(p => p.id).filter(id => this.granted(id, threadId));
    const preferred = chosen && grantedIds.includes(chosen) ? [chosen, ...grantedIds.filter(id => id !== chosen)] : grantedIds;
    const refused = this.refused.get(threadId);
    const pick = (): Connection | undefined => {
      for (const id of preferred) { const c = live(id); if (c) return c; }
      if (preferred.length > 0) return undefined;
      // Not yet allowed anywhere: the chosen profile, else the first paired one in the order
      // they were paired, skipping those the user refused while another is left.
      const order = [...(chosen ? [chosen] : []), ...this.connected().map(c => c.pairing.id).filter(id => id !== chosen)];
      const open = order.filter(id => live(id));
      const fresh = open.filter(id => !refused?.has(id));
      const id = (fresh.length > 0 ? fresh : open)[0];
      return id ? live(id) : undefined;
    };
    const now = pick();
    if (now) return now;
    const waitFor = preferred.length > 0 ? preferred : chosen ? [chosen] : [];
    if (waitFor.length > 0) {
      const c = await this.waitConnected(waitFor, this.reconnectWaitMs);
      if (c) return c;
      const names = await Promise.all(waitFor.map(id => this.names(id)));
      const which = names.map(n => `${n.browser} · ${n.profile}`).join(" or ");
      throw new RpcError("no_window", preferred.length > 0
        ? `${which}, which this thread's agents may use, is not connected on this machine. Ask the user to open that profile there (HIRD's extension then reconnects), and try again.`
        : `${which}, the profile this thread's browser uses, is not connected on this machine. Ask the user to open it there, and try again.`);
    }
    throw new RpcError("no_window", NO_PROFILE);
  }

  /** Resolves with the first of these pairings to connect within `ms`, else undefined. */
  private waitConnected(ids: string[], ms: number): Promise<Connection | undefined> {
    return new Promise(resolve => {
      const done = (c: Connection | undefined) => { clearTimeout(timer); this.bridge.off("connected", on); resolve(c); };
      const on = (c: Connection) => { if (ids.includes(c.pairing.id) && c.open) done(c); };
      const timer = setTimeout(() => done(undefined), ms);
      timer.unref?.();
      this.bridge.on("connected", on);
    });
  }

  /** How long an agent's call waits for a profile it may use to reconnect. */
  reconnectWaitMs = 30_000;

  /** Profiles the user refused a thread's agents (P749), not asked about again while another
   *  paired profile is left; in memory, so a restart asks again. */
  private readonly refused = new Map<string, Set<string>>();

  /** The user refused this thread's agents a profile (the agent mesh tells us). */
  refuse(pairing: string, threadId: string): void {
    const set = this.refused.get(threadId) ?? new Set<string>();
    set.add(pairing);
    this.refused.set(threadId, set);
  }

  /** Whether a connected paired profile other than this one is left to ask about (P749). */
  otherCandidate(threadId: string, pairing: string): boolean {
    const refused = this.refused.get(threadId);
    return this.connected().some(c => c.pairing.id !== pairing && !refused?.has(c.pairing.id));
  }

  /** Why HIRD asks about this profile and which it would ask about next, for the card (P749). */
  private async askReason(threadId: string, pairing: string): Promise<string> {
    const chosen = this.threadPairing.get(threadId);
    const why = chosen === pairing ? "it is the profile chosen for this thread's browser"
      : "it is the first paired profile on this machine that this thread has not been refused";
    const refused = this.refused.get(threadId);
    const next = this.connected().map(c => c.pairing.id).find(id => id !== pairing && !refused?.has(id) && !this.granted(id, threadId));
    if (!next) return ` HIRD asks about this profile because ${why}.`;
    const n = await this.names(next);
    return ` HIRD asks about this profile because ${why}; if you deny it, the agent's next try asks about ${n.browser} · ${n.profile} instead.`;
  }

  /** The thread's browser uses a profile here, or the thread drives tabs here: its calls stay here. */
  servesThread(threadId: string): boolean {
    if (this.threadPairing.has(threadId)) return true;
    for (const t of this.tabs.values()) if (t.threadId === threadId) return true;
    // Also before a restarted hirdd has rebuilt them: the thread drove tabs in a paired profile.
    return this.bridge.pairings().some(p => Object.values(p.owners ?? {}).includes(threadId));
  }

  /** The user chose this device's browser for the thread (**Use this device's browser instead**). */
  prefersDevice(threadId: string): boolean {
    return this.deviceThreads.has(threadId);
  }

  /** Agents' calls for the thread go here (P746): the routing `mesh.ts` applies. */
  servesAgents(threadId: string): boolean {
    return this.servesThread(threadId) || (this.available() && !this.prefersDevice(threadId));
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

  private remember(conn: Connection, o: OpenTab, threadId: string): AgentTab {
    const pairing = conn.pairing.id;
    const name = tabName(conn, o.tabId);
    const known = [...this.tabs.values()].find(t => t.pairing === pairing && t.tabId === o.tabId);
    if (known) return known;
    const tab: AgentTab = { name, threadId, pairing, tabId: o.tabId, windowId: o.windowId,
      url: o.url, title: o.title, loading: o.status === "loading", busySeen: false, attached: false, events: [], seq: 0 };
    this.tabs.set(name, tab);
    return tab;
  }

  /** Every tab of the connected profiles, titles and addresses only: what agents may read unasked. */
  private async listAll(): Promise<BrowserTab[]> {
    const out: BrowserTab[] = [];
    for (const conn of this.connected()) {
      let open: OpenTab[];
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
        const t = this.remember(conn, o, this.bridge.owner(conn.pairing.id, o.tabId) ?? "");
        if (o.url.startsWith("chrome-extension://") || o.url.startsWith("devtools://")) continue;
        out.push({ tab: t.name, url: o.url || t.url, title: o.title, loading: o.status === "loading" });
      }
    }
    return out;
  }

  /** `browser/call` carried out by `hirdd` in the target browser. */
  async call(p: BrowserCallParams): Promise<BrowserCallResult> {
    const action = p.action as BrowserAction;
    await this.settled();
    if (action.kind === "list") return { kind: "list", tabs: await this.listAll() };
    if (action.kind === "open") {
      const conn = await this.openConnection(p.threadId);
      const url = address(action.url);
      await this.permit(p.threadId, conn.pairing.id, `Open ${url} in a new tab.${await this.askReason(p.threadId, conn.pairing.id)}`);
      if (!conn.open) throw new RpcError("internal_error", "The browser profile disconnected.");
      try {
        const { tab, started } = await this.openTab(p.threadId, conn, url);
        const state = await this.waitLoad(tab, started);
        return { kind: "open", ...state };
      } catch (e) {
        if (foreignFrame(e)) throw new RpcError("internal_error", `HIRD opened ${url}, but another browser extension put a frame of its own into the page, and the browser does not let HIRD control a tab that holds another extension's frame. Ask the user to turn off that extension for this site, or carry on without this page.`);
        throw e;
      }
    }
    const name = (action as { tab: string }).tab;
    const tab = this.tabs.get(name);
    if (!tab || (tab.threadId && tab.threadId !== p.threadId)) throw noTab(name);
    await this.permit(p.threadId, tab.pairing, summarize(action, tab));
    // Another thread may have taken the tab while this one waited for the user.
    if (this.tabs.get(name) !== tab || (tab.threadId && tab.threadId !== p.threadId)) throw noTab(name);
    // A tab the user opened becomes this thread's once its agent may drive it.
    if (!tab.threadId) {
      this.own(tab, p.threadId);
      this.tabsChanged(p.threadId);
    }
    const conn = this.bridge.connections.get(tab.pairing);
    if (!conn?.open) throw new RpcError("internal_error", "The browser profile holding this tab is not connected.");
    if (action.kind === "close") {
      this.forgetTab(name);
      await conn.call("tabs.remove", { tabId: tab.tabId }).catch(() => { /* already gone */ });
      return { kind: "close" };
    }
    const acts = { acted: false };
    try {
      return await this.runExisting(conn, tab, action, acts);
    } catch (e) {
      if (!foreignFrame(e)) throw e;
      return await this.foreignFallback(p.threadId, conn, tab, action, acts.acted);
    }
  }

  /**
   * Decided by the owner (P750): a tab the browser refuses because another extension's frame
   * is in it is reopened at once in a new HIRD tab. Only a call that reads (snapshot,
   * screenshot, console, network) runs there, on a page the agent has not seen; a call that
   * acts is not replayed: the agent is told the new tab and looks first. Once per thread and
   * origin: the next refusal on that origin is said in words, and a reopened tab refused too is
   * closed (HIRD opened it). The user's own tabs are never closed.
   */
  private async foreignFallback(threadId: string, conn: Connection, tab: AgentTab, action: BrowserAction, acted: boolean): Promise<BrowserCallResult> {
    const name = tab.name;
    const reads = action.kind === "snapshot" || action.kind === "screenshot" || action.kind === "console" || action.kind === "network";
    // While the user has taken control, a call that acts stays refused (P735), as on any tab.
    const blocked = tab.agent?.input.blockedReason;
    if (!reads && blocked) throw new RpcError("invalid_params", blocked);
    // An action may have been under way when the browser took the tab away.
    const partial = !reads && acted;
    const lost = partial ? ` Its outcome on tab ${name} is unknown: the browser took HIRD's control away while it ran.` : "";
    const url = tab.url;
    let origin = "";
    try { origin = new URL(url).origin; } catch { /* not a web address */ }
    if (!/^https?:$/i.test(origin ? new URL(url).protocol : "")) throw new RpcError(partial ? "outcome_unknown" : "internal_error", foreignWords(name) + lost);
    const tried = this.reopened.get(threadId) ?? new Set<string>();
    if (tried.has(origin)) {
      throw new RpcError(partial ? "outcome_unknown" : "internal_error", `${foreignWords(name)}${lost} HIRD already opened a page of ${origin} in a new tab for this thread once and will not open another; ask the user to turn off the other extension for this site, or carry on without it.`);
    }
    let fresh: AgentTab | undefined;
    const refusedAgain = async () => {
      if (fresh) {
        this.forgetTab(fresh.name);
        await conn.call("tabs.remove", { tabId: fresh.tabId }).catch(() => { /* gone */ });
      }
      return new RpcError(partial ? "outcome_unknown" : "internal_error", `${foreignWords(name)}${lost} HIRD opened ${url} in a new tab once, and the browser refused that tab too, so HIRD closed it and will not try again. Ask the user to turn off the other extension for this site, or carry on without this page.`);
    };
    try {
      const opened = await this.openTab(threadId, conn, url);
      fresh = opened.tab;
      // Spent only once a tab really opened: another failure leaves the try for later.
      tried.add(origin);
      this.reopened.set(threadId, tried);
      await this.waitLoad(opened.tab, opened.started);
      // A frame added once the page is idle takes the tab away after the load: look.
      await new Promise(r => setTimeout(r, FOREIGN_SETTLE_MS));
      await conn.call("debugger.send", { tabId: fresh.tabId, method: "Runtime.evaluate", params: { expression: "1" } });
    } catch (e2) {
      if (foreignFrame(e2)) throw await refusedAgain();
      throw e2;
    }
    const opened = `HIRD could not control tab ${name}: another browser extension has put a frame of its own into that page, and the browser does not let HIRD control a tab that holds another extension's frame.${lost} HIRD opened ${url} in a new tab, ${fresh.name}`;
    if (!reads) {
      throw new RpcError(partial ? "outcome_unknown" : "internal_error", `${opened}. Nothing was done there: take a snapshot or screenshot of ${fresh.name} before acting, and use ${fresh.name} from now on.`);
    }
    try {
      const result = await this.runExisting(conn, fresh, { ...action, tab: fresh.name } as BrowserAction);
      return { ...result, note: `${opened}, and ran this call there; use ${fresh.name} from now on.` } as BrowserCallResult;
    } catch (e3) {
      if (foreignFrame(e3)) throw await refusedAgain();
      throw e3;
    }
  }

  /** Origins a thread's tab was already reopened for (P750), so it happens once. */
  private readonly reopened = new Map<string, Set<string>>();
  /** Tabs whose cast was already reopened (P750). */
  private readonly castReopened = new Set<string>();

  private async runExisting(conn: Connection, tab: AgentTab, action: BrowserAction, acts = { acted: false }): Promise<BrowserCallResult> {
    return callActs.run(acts, () => this.runExistingNow(conn, tab, action));
  }

  private async runExistingNow(conn: Connection, tab: AgentTab, action: BrowserAction): Promise<BrowserCallResult> {
    if (!tab.attached) await this.attach(conn, tab);
    await this.holdFocus(conn, tab);
    try {
      return await runOnTab(this.driver(conn, tab), action);
    } finally {
      this.releaseFocus(tab, AGENT_FOCUS_MS);
    }
  }


  /**
   * A new tab for the thread: an inactive tab in one of the profile's windows (P733), or a
   * window of its own, unfocused, when the profile has none or the browser refuses. It opens
   * blank so console and network are watched from the first request.
   */
  private async openTab(threadId: string, conn: Connection, url: string): Promise<{ tab: AgentTab; started: number }> {
    const host = await this.hostWindow(conn);
    let t0: OpenTab | undefined;
    if (host !== undefined) {
      // Only a definite refusal falls back to a window: a timeout may have made the tab (P733,
      // invariant 10), so it is reported, never followed by a second attempt.
      t0 = await conn.call("tabs.create", { url: "about:blank", active: false, windowId: host }).catch((e: Error) => {
        if (e instanceof BrowserRefusal) return undefined;
        throw new RpcError("internal_error", `The browser did not confirm opening the tab (${e.message}); it may have opened one in that profile.`);
      });
      if (typeof t0?.tabId !== "number") t0 = undefined;
      // A window that cannot hold tabs (a popup) puts it elsewhere, maybe in front: undo that.
      else if ((t0 as OpenTab & { active?: boolean }).active) { await conn.call("tabs.remove", { tabId: t0.tabId }).catch(() => {}); t0 = undefined; }
    }
    if (!t0) {
      const w = await conn.call("windows.create", { url: "about:blank", focused: false });
      t0 = w.tabs?.[0] && { ...w.tabs[0], windowId: w.windowId };
    }
    if (!t0) throw new RpcError("internal_error", "The browser did not open a tab.");
    // An extension with the tab group feature gathers HIRD's tabs in a group named "HIRD" (P736);
    // an older one leaves the tab ungrouped.
    if (conn.info?.tabGroup) await conn.call("tabs.groupHird", { tabId: t0.tabId }).catch(() => { /* ungrouped */ });
    const tab: AgentTab = { name: tabName(conn, t0.tabId), threadId, pairing: conn.pairing.id, tabId: t0.tabId, windowId: t0.windowId,
      url: "", title: "", loading: true, busySeen: false, attached: false, events: [], seq: 0 };
    this.tabs.set(tab.name, tab);
    this.own(tab, threadId);
    const started = Date.now();
    try {
      await this.attach(conn, tab);
      tab.loadStarted = started;
      await conn.call("tabs.update", { tabId: tab.tabId, url });
    } catch (e) {
      // Nothing is left behind: not the entry, not the tab.
      this.dropTab(tab.name);
      await conn.call("tabs.remove", { tabId: tab.tabId }).catch(() => { /* gone */ });
      throw e instanceof RpcError ? e : new RpcError("internal_error", (e as Error).message);
    }
    this.tabsChanged(threadId);
    return { tab, started };
  }

  private forgetTab(name: string): void {
    const tab = this.tabs.get(name);
    if (!tab) return;
    this.dropTab(name);
    for (const [id, x] of this.casts) if (x.tab.name === name) void this.endCast(id, "The tab was closed.");
    this.tabsChanged(tab.threadId);
  }

  // ── A thread's browser on the target, for the user (slice 2) ───────────────────────────

  async threadTabs(threadId: string): Promise<TargetBrowserThreadState> {
    await this.settled();
    return this.threadState(threadId);
  }

  threadState(threadId: string): TargetBrowserThreadState {
    const pairing = this.threadPairing.get(threadId);
    const tabs = [...this.tabs.values()].filter(t => t.threadId === threadId);
    const connectedTabs = tabs.filter(t => this.bridge.connections.get(t.pairing)?.open).map(t => t.name);
    return {
      threadId,
      ...(pairing ? { pairing } : {}),
      connected: pairing ? !!this.bridge.connections.get(pairing)?.open : connectedTabs.length > 0,
      connectedTabs,
      tabs: tabs.map(t => this.wire(t)),
      ...(this.servesAgents(threadId) ? { servesAgents: true } : {}),
    };
  }

  private tabsChanged(threadId: string): void {
    if (!threadId || this.tabsTimers.has(threadId)) return;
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
    await this.settled();
    const before = this.threadPairing.get(threadId);
    const device = pairing === undefined;
    const deviceChanged = this.deviceThreads.has(threadId) !== device;
    if (deviceChanged) {
      if (device) this.deviceThreads.add(threadId); else this.deviceThreads.delete(threadId);
    }
    // Choosing the device is a handoff even when no profile was chosen: agents' tabs there,
    // opened by the profile-first default, close, so the thread stops being served here.
    const held = [...this.tabs.values()].some(t => t.threadId === threadId);
    if (pairing === before && !(device && held)) {
      if (deviceChanged) { this.saveThreads(); this.tabsChanged(threadId); }
      return this.threadState(threadId);
    }
    // The choice holds before the old tabs are closed, so a tab the user opens right after
    // (a link's "Open in …", P747) opens in the new profile, not into an error.
    const previous = [...this.tabs.values()].filter(t => t.threadId === threadId);
    if (pairing === undefined) this.threadPairing.delete(threadId);
    else this.threadPairing.set(threadId, pairing);
    this.saveThreads();
    // A handoff closes the tabs of the previous host (P444).
    for (const t of previous) {
      const conn = this.bridge.connections.get(t.pairing);
      this.forgetTab(t.name);
      await conn?.call("tabs.remove", { tabId: t.tabId }).catch(() => { /* gone */ });
    }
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
      const url = address(action.url);
      this.recent.note(pairing, url);
      await this.openTab(threadId, conn, url);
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
    if (action.url !== undefined && action.url !== null) {
      const url = address(action.url);
      this.recent.note(tab.pairing, url);
      await d.navigate(url);
    }
    else if (action.history === "back" || action.history === "forward" || action.history === "reload") await d.history(action.history);
    else if (action.history === "stop") {
      if (!tab.attached) await this.attach(conn, tab);
      await d.send("Page.stopLoading");
      tab.loading = false;
    } else throw new RpcError("invalid_params", "Give url, or history back, forward, reload or stop.");
    this.tabsChanged(threadId);
    return this.threadState(threadId);
  }

  /**
   * `targetBrowser/suggest` (P737): addresses for the user's own address field, from the
   * profile the tab (or, for a new tab, the thread) uses. Answered to the asking client only;
   * never journaled, logged or kept. The profile's history is read only when its extension
   * offers it (`historySuggest`); otherwise, and alongside it, HIRD's own addresses for that
   * profile and its open tabs. A source that fails is left out, without an error.
   */
  async suggest(p: TargetBrowserSuggestParams): Promise<TargetBrowserSuggestResult> {
    const text = String(p.text ?? "").slice(0, TEXT_MAX);
    const none = { text, suggestions: [] };
    if (!text.trim()) return none;
    const threadId = String(p.threadId ?? "");
    let pairing: string | undefined;
    if (p.tab) {
      const tab = this.tabs.get(String(p.tab));
      if (!tab || tab.threadId !== threadId) return none;
      pairing = tab.pairing;
    } else pairing = this.threadPairing.get(threadId);
    if (!pairing) return none;
    const conn = this.bridge.connections.get(pairing);
    const candidates: Candidate[] = [...this.recent.of(pairing)];
    if (conn?.open) {
      const [history, open] = await Promise.all([
        conn.info?.historySuggest
          ? conn.call("history.search", { text: text.trim(), maxResults: HISTORY_RESULTS, days: HISTORY_DAYS }, 3000).catch(() => [])
          : Promise.resolve([]),
        conn.call("tabs.query", {}, 3000).catch(() => []),
      ]);
      if (Array.isArray(history)) candidates.push(...history as Candidate[]);
      if (Array.isArray(open)) {
        for (const t of open as OpenTab[]) candidates.push({ url: String(t?.url ?? ""), title: String(t?.title ?? ""), typed: 0, visits: 0, last: 0 });
      }
    }
    return { text, suggestions: rank(text, candidates) };
  }

  /** `targetBrowser/cast`: one cast per tab; a new one ends the previous. */
  async cast(p: TargetBrowserCastParams): Promise<void> {
    this.pendingCasts.add(p);
    const previous = this.replacements.get(p.tab);
    const next = (async () => {
      // A failed request reports its error to its own caller, without blocking the next one.
      await previous?.catch(() => {});
      await this.settled();
      if (this.pendingCasts.has(p)) await this.replaceCast(p);
    })();
    this.replacements.set(p.tab, next);
    try {
      await next;
    } finally {
      this.pendingCasts.delete(p);
      if (this.replacements.get(p.tab) === next) this.replacements.delete(p.tab);
    }
  }

  private async replaceCast(p: TargetBrowserCastParams): Promise<void> {
    const tab = this.tabs.get(p.tab);
    if (!tab || tab.threadId !== p.threadId) throw noTab(p.tab);
    const conn = this.bridge.connections.get(tab.pairing);
    if (!conn?.open) throw new RpcError("invalid_params", "That browser profile is not connected.");
    if (typeof p.cast !== "string" || !p.cast || p.cast.length > 128) throw new RpcError("invalid_params", "A cast id is required.");
    for (const [id, x] of this.casts) if (x.tab.name === tab.name && id !== p.cast) await this.endCast(id, "The tab is shown on another device.");
    await this.endCast(p.cast);
    if (!tab.attached) {
      try {
        await this.attach(conn, tab);
      } catch (e) {
        if (!foreignFrame(e) || !/^https?:/i.test(tab.url)) throw e;
        // Once per tab: Show again or another device's cast does not open more tabs.
        if (this.castReopened.has(tab.name)) throw new RpcError("internal_error", FOREIGN_CAST_AGAIN);
        // P750: the user's tab cannot be shown; open its address once in a new tab of the
        // thread (it appears in the tab strip) and say why. Never a loop.
        let opened: { tab: AgentTab; started: number } | undefined;
        try {
          opened = await this.openTab(p.threadId, conn, tab.url);
          this.castReopened.add(tab.name);
          this.castReopened.add(opened.tab.name);
          await this.waitLoad(opened.tab, opened.started);
          // A frame an extension adds once the page is idle detaches HIRD after the load: look.
          await new Promise(r => setTimeout(r, FOREIGN_SETTLE_MS));
          await conn.call("debugger.send", { tabId: opened.tab.tabId, method: "Runtime.evaluate", params: { expression: "1" } });
        } catch (e2) {
          if (!foreignFrame(e2)) throw e2;
          // HIRD opened it: close it rather than leave a tab that cannot be shown either.
          if (opened) {
            this.forgetTab(opened.tab.name);
            await conn.call("tabs.remove", { tabId: opened.tab.tabId }).catch(() => { /* gone */ });
          }
          throw new RpcError("internal_error", FOREIGN_CAST_TWICE);
        }
        throw new RpcError("internal_error", FOREIGN_CAST);
      }
    }
    if (!this.pendingCasts.has(p)) return;
    if (this.tabs.get(p.tab) !== tab) throw noTab(p.tab);
    const id = p.cast;
    const cast = new Cast(id, tab.name, {
      send: (method, params) => conn.call("debugger.send", { tabId: tab.tabId, method, params: params ?? {} }),
      frame: (seq, data, width, height) => this.opts.broadcast("targetBrowser/frame", { cast: id, seq, data, width, height }),
      state: s => this.opts.broadcast("targetBrowser/castState", { cast: id, ...s }),
      keepsFocus: true,
      pressed: () => this.pressed(id),
      agentActing: () => !!tab.agent?.input.busy && !tab.agent.input.blockedReason,
    }, p.viewport);
    if (this.lossless.has(id)) cast.setLossless(true);
    this.casts.set(id, { cast, tab });
    await this.holdFocus(conn, tab);
    try {
      await cast.start();
    } catch (e) {
      await this.endCast(id);
      throw new RpcError("internal_error", `The browser would not cast this tab: ${(e as Error).message}`);
    }
    if (cast.stopped) return;
    tab.agentSent = undefined;
    this.opts.broadcast("targetBrowser/castState", {
      cast: id, url: tab.url, title: tab.title, loading: tab.loading,
      ...(tab.agent ? { agent: this.agentState(tab, cast) } : {}),
      ...(conn.info?.passkeyGuard ? {} : { notice: PASSKEY_EXTENSION_UPDATE }),
    });
    if (tab.passkeyBlocked) this.reportPasskeyBlock(id);
  }

  async uncast(id: string): Promise<void> {
    // The request can still be queued behind another device or attaching the debugger.
    for (const p of this.pendingCasts) if (p.cast === id) this.pendingCasts.delete(p);
    this.lossless.delete(id);
    await this.endCast(id);
  }

  private async endCast(id: string, reason?: string): Promise<void> {
    const x = this.casts.get(id);
    if (!x) return;
    await x.cast.stop(reason);
    if (this.casts.get(id) === x) {
      this.casts.delete(id);
      this.releaseFocus(x.tab);
    }
  }

  /**
   * Casts whose settled page gets one lossless picture (decision `cast-lossless-at-rest`): the hub asks while it draws the
   * cast as desktop pictures, possibly before the cast has started.
   */
  private readonly lossless = new Set<string>();

  castLossless(id: string, on: boolean): void {
    if (on && id && id.length <= 128) this.lossless.add(id); else this.lossless.delete(id);
    this.casts.get(id)?.cast.setLossless(on);
  }

  async frameAck(id: string, seq: number): Promise<void> {
    await this.casts.get(id)?.cast.ack(seq);
  }

  /** The agent's side of a tab, with its cursor, made on first use. */
  private agentOf(tab: AgentTab): AgentSide {
    if (tab.agent) return tab.agent;
    // The agent's input and cursor outlive a reconnection of the profile: they send through
    // whichever connection the profile has now.
    const now = () => {
      const c = this.bridge.connections.get(tab.pairing);
      if (!c?.open) throw new Error("the browser profile is not connected");
      return c;
    };
    const send = async (method: string, params?: Record<string, unknown>) => {
      noteAct(method, params);
      return now().call("debugger.send", { tabId: tab.tabId, method, params: params ?? {} });
    };
    const side = agentSide(send, () => tab.name);
    const cursor = new AgentCursor(send, async () => { try { return await this.someoneSees(now(), tab); } catch { return false; } },
      p => toViewportPixels(side.pictures.last, p));
    cursor.onChange = () => this.agentChanged(tab);
    side.input.cursor = cursor;
    // An agent action does not start over a press the user holds in a cast: it waits for them to
    // let go, bounded, and is refused in words if they do not.
    side.input.gate = async stopped => {
      const holding = () => [...this.casts.values()].some(x => x.tab === tab && !x.cast.stopped && x.cast.holding);
      const until = Date.now() + USER_PRESS_WAIT_MS;
      while (holding() && !stopped()) {
        if (Date.now() > until) return "The user is pressing in this tab (a button, a finger or a key held down); nothing was done. Try again when they let go.";
        await new Promise(r => setTimeout(r, 50));
      }
      return null;
    };
    tab.agent = side;
    tab.cursor = cursor;
    return side;
  }

  /**
   * Whether anyone could see the agent's cursor: a client casts the tab, or it is the selected
   * tab of a browser window that is not minimized. Read at most once a second.
   */
  private async someoneSees(conn: Connection, tab: AgentTab): Promise<boolean> {
    for (const x of this.casts.values()) if (x.tab === tab && !x.cast.stopped) return true;
    if (tab.seen && Date.now() - tab.seen.at < 1000) return tab.seen.visible;
    let visible = false;
    try {
      const t = await conn.call("tabs.get", { tabId: tab.tabId }, 2000);
      if (t?.active) {
        const w = await conn.call("windows.get", { windowId: t.windowId ?? tab.windowId }, 2000);
        visible = w?.state !== "minimized";
      }
    } catch { /* unknown: not drawn */ }
    tab.seen = { at: Date.now(), visible };
    return visible;
  }

  /** The agent state the casts of `tab` show (P735). */
  private agentState(tab: AgentTab, cast: Cast): TargetBrowserAgentState {
    const input = tab.agent?.input;
    const pos = tab.cursor?.position;
    const driving = !!input?.busy || !!pos?.at;
    // The overlay's arrow is in the screencast's frames but not in stills: then the client draws it.
    const drawn = !!tab.cursor?.drawing && !cast.stills;
    return {
      driving, userControl: !!input?.blockedReason,
      // In the cast's viewport pixels, as its frames are.
      ...(pos?.at && !drawn ? (() => { const v = toViewportPixels(tab.agent?.pictures.last, pos.at); return { cursor: { x: Math.round(v.x), y: Math.round(v.y), pressed: pos.pressed } }; })() : {}),
    };
  }

  /** Tells the casts of `tab` about the agent, at most every 50 ms, only what changed. */
  private agentChanged(tab: AgentTab): void {
    if (tab.agentTimer) return;
    tab.agentTimer = setTimeout(() => {
      tab.agentTimer = undefined;
      for (const [id, x] of this.casts) {
        if (x.tab !== tab || x.cast.stopped) continue;
        const agent = this.agentState(tab, x.cast);
        const key = JSON.stringify(agent);
        if (key === tab.agentSent) continue;
        tab.agentSent = key;
        this.opts.broadcast("targetBrowser/castState", { cast: id, agent });
      }
    }, 50);
    tab.agentTimer.unref?.();
  }

  /** The user takes the cast tab from its agent, or hands it back (P735, decided by the owner). */
  async agentControl(id: string, take: boolean): Promise<void> {
    const x = this.casts.get(id);
    if (!x || x.cast.stopped) throw new RpcError("invalid_params", "That cast has ended.");
    const conn = this.bridge.connections.get(x.tab.pairing);
    if (!conn?.open) throw new RpcError("invalid_params", "That browser profile is not connected.");
    const side = this.agentOf(x.tab);
    if (take) {
      side.input.block("The user has taken control of this tab. Ask them in the thread to hand it back; nothing was done.");
      await x.tab.cursor?.hide();
    } else {
      side.input.unblock();
    }
    x.tab.agentSent = undefined;
    this.agentChanged(x.tab);
  }

  async input(p: TargetBrowserInputParams): Promise<void> {
    const x = this.casts.get(p.cast);
    if (!x || x.cast.stopped) throw new RpcError("invalid_params", "That cast has ended.");
    const samples = Array.isArray(p.samples) ? p.samples.slice(0, 500) : [];
    // Batches reach the cast one after another, so waiting below cannot let a later batch (a
    // release) overtake an earlier one (its press).
    const run = async () => {
      // While an agent action is in flight, the user's input does not reach the page (owner,
      // P735): the two never interleave. Taking control stops the action first. Only the user's
      // releases of presses already delivered go through, so nothing of theirs stays held.
      if (x.tab.agent?.input.busy && !x.tab.agent.input.blockedReason) {
        await x.cast.input(x.cast.releasesOf(samples), p.viewport ?? undefined);
        return;
      }
      // Read the window's state before the press can change it; a slow answer is not waited for long.
      let before: RaiseWatch | undefined;
      if (!x.raiseNoticed && samples.some(s => s?.mouse?.kind === "down" || s?.touch?.kind === "down")) {
        before = await Promise.race([this.raiseWatch(p.cast), new Promise<undefined>(r => setTimeout(() => r(undefined), RAISE_CHECK_MS))]);
      }
      // Looked at again once the press has reached the browser (it may wait behind input).
      if (before) x.raiseWatch = before;
      await x.cast.input(samples, p.viewport ?? undefined);
    };
    const next = (x.inputs ?? Promise.resolve()).then(run, run);
    x.inputs = next.catch(() => {});
    await next;
  }

  /**
   * A press on the selected tab of a window that is not in front may bring that window forward
   * (it does on Linux; on Windows it did not, measured 2026-12-14). So HIRD looks: the window's
   * state before the press, when the tab is the selected one and its window is not in front…
   */
  private async raiseWatch(id: string): Promise<RaiseWatch | undefined> {
    const x = this.casts.get(id);
    const conn = x && this.bridge.connections.get(x.tab.pairing);
    if (!x || !conn?.open || x.raiseNoticed) return undefined;
    try {
      const t = await conn.call("tabs.get", { tabId: x.tab.tabId });
      if (!t?.active) return undefined;
      const w = await conn.call("windows.get", { windowId: t.windowId });
      if (w?.focused && w.state !== "minimized") return undefined;
      return { windowId: t.windowId, state: String(w?.state ?? ""), focused: !!w?.focused };
    } catch { return undefined; }
  }

  private pressed(id: string): void {
    const x = this.casts.get(id);
    const before = x?.raiseWatch;
    if (!x || !before) return;
    x.raiseWatch = undefined;
    setTimeout(() => void this.raiseSeen(id, before), RAISE_SEEN_MS).unref?.();
  }

  /** …and after it: a window that came forward is said once per cast, in words. HIRD never
   * changes the user's tabs or windows to avoid it. */
  private async raiseSeen(id: string, before: RaiseWatch): Promise<void> {
    const x = this.casts.get(id);
    const conn = x && this.bridge.connections.get(x.tab.pairing);
    if (!x || !conn?.open || x.raiseNoticed || x.cast.stopped) return;
    try {
      const w = await conn.call("windows.get", { windowId: before.windowId });
      const raised = (before.state === "minimized" && w?.state !== "minimized") || (!before.focused && !!w?.focused);
      if (!raised || x.raiseNoticed || x.cast.stopped) return;
      x.raiseNoticed = true;
      this.opts.broadcast("targetBrowser/castState", { cast: id, notice: RAISE_NOTICE });
    } catch { /* not known: nothing said */ }
  }

  private wire(t: AgentTab): BrowserTab {
    return { tab: t.name, url: t.url, title: t.title, loading: t.loading };
  }

  private attach(conn: Connection, tab: AgentTab): Promise<void> {
    return tab.attaching ??= this.attachOnce(conn, tab).finally(() => { tab.attaching = undefined; });
  }

  private async attachOnce(conn: Connection, tab: AgentTab): Promise<void> {
    tab.passkeyBlocked = false;
    const guarded = conn.info?.passkeyGuard === true;
    try {
      if (guarded) {
        const result = await conn.call("debugger.attachWithPasskeyGuard", {
          tabId: tab.tabId, source: browserPasskeyScript(), binding: PASSKEY_BINDING,
          control: `globalThis[${JSON.stringify(PASSKEY_CONTROL)}]?.`, leaseMs: PASSKEY_LEASE_MS,
        });
        tab.passkeyBlocked ||= result?.passkeyBlocked === true;
      } else {
        await conn.call("debugger.attach", { tabId: tab.tabId });
      }
    } catch (e) {
      const message = (e as Error).message;
      if (guarded || !/already attached/i.test(message)) {
        throw new RpcError("internal_error", `The browser would not let HIRD drive this tab: ${message}`);
      }
    }
    if (!conn.open) throw new RpcError("internal_error", "The browser profile disconnected while attaching.");
    tab.attached = true;
    // Guarded attaches already enabled Page and Runtime before installing the shim.
    for (const method of guarded ? ["Network.enable"] : ["Page.enable", "Runtime.enable", "Network.enable"]) {
      await conn.call("debugger.send", { tabId: tab.tabId, method }).catch(() => { /* reported on use */ });
    }
    if (tab.focusHolds) await this.setFocus(conn, tab, true);
  }

  /**
   * While a cast shows the tab or an agent acts on it (and for a few seconds after), it draws
   * and takes input as if its window were in front, though it is not the selected tab or its
   * window is covered or minimized (P732, P733). The browser drops this with the debugger.
   */
  private async holdFocus(conn: Connection, tab: AgentTab): Promise<void> {
    tab.focusHolds = (tab.focusHolds ?? 0) + 1;
    clearTimeout(tab.focusTimer);
    if (!tab.focusOn && tab.attached) await this.setFocus(conn, tab, true);
  }

  private releaseFocus(tab: AgentTab, afterMs = 0): void {
    tab.focusHolds = Math.max(0, (tab.focusHolds ?? 0) - 1);
    if (tab.focusHolds) return;
    clearTimeout(tab.focusTimer);
    tab.focusTimer = setTimeout(() => {
      const conn = this.bridge.connections.get(tab.pairing);
      if (!tab.focusHolds && tab.focusOn && tab.attached && conn?.open) void this.setFocus(conn, tab, false);
    }, afterMs);
    tab.focusTimer.unref?.();
  }

  private async setFocus(conn: Connection, tab: AgentTab, on: boolean): Promise<void> {
    tab.focusOn = on;
    await conn.call("debugger.send", { tabId: tab.tabId, method: "Emulation.setFocusEmulationEnabled", params: { enabled: on } })
      .catch(() => { /* casts fall back to stills */ });
  }

  /**
   * Where a new tab goes (P733): an inactive tab in one of the profile's existing windows, so a
   * press on it reaches the page without bringing that window forward or changing its selected
   * tab. The focused window if any, else one that is not minimized, else the one with the most
   * tabs. `undefined` when the profile has no window.
   */
  private async hostWindow(conn: Connection): Promise<number | undefined> {
    const listed = await conn.call("tabs.query", {}).catch(() => []);
    const tabs: OpenTab[] = Array.isArray(listed) ? listed : [];
    const counts = new Map<number, number>();
    for (const t of tabs) if (typeof t?.windowId === "number") counts.set(t.windowId, (counts.get(t.windowId) ?? 0) + 1);
    let best: { id: number; rank: number } | undefined;
    for (const [id, n] of counts) {
      const w = await conn.call("windows.get", { windowId: id }).catch(() => undefined);
      if (!w) continue;
      const rank = (w.focused ? 1_000_000 : 0) + (w.state !== "minimized" ? 10_000 : 0) + Math.min(n, 9_999);
      if (!best || rank > best.rank) best = { id, rank };
    }
    return best?.id;
  }

  private reportPasskeyBlock(cast: string): void {
    const active = this.casts.get(cast);
    if (!active || active.cast.stopped || active.passkeyReported) return;
    active.passkeyReported = true;
    this.opts.broadcast("targetBrowser/castState", { cast, notice: PASSKEY_NOTICE });
  }

  private driver(conn: Connection, tab: AgentTab): TabDriver {
    const send = (method: string, params?: Record<string, unknown>) => {
      noteAct(method, params);
      return conn.call("debugger.send", { tabId: tab.tabId, method, params: params ?? {} });
    };
    return {
      send,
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
      agent: () => this.agentOf(tab),
      frames: () => ({
        casting: () => [...this.casts.values()].some(x => x.tab === tab && !x.cast.stopped),
        oneFrame: async (params, limitMs, accept) => {
          const now = this.bridge.connections.get(tab.pairing);
          if (!now?.open) return null;
          const send = (method: string, p?: Record<string, unknown>) => now.call("debugger.send", { tabId: tab.tabId, method, params: p ?? {} });
          let timer: NodeJS.Timeout | undefined;
          const frame = new Promise<{ data: string; metadata: Record<string, number> } | null>(resolve => {
            tab.frameWaiter = f => { if (f && accept && !accept(f)) return false; resolve(f); return true; };
            timer = setTimeout(() => resolve(null), limitMs);
          });
          try {
            await send("Page.startScreencast", params);
            return await frame;
          } finally {
            clearTimeout(timer);
            tab.frameWaiter = undefined;
            await send("Page.stopScreencast").catch(() => { /* the tab may be gone */ });
          }
        },
      }),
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
          if (x.tab === tab && !x.cast.stopped) this.opts.broadcast("targetBrowser/castState", { cast: id, url: tab.url, title: tab.title, loading: tab.loading });
        }
        break;
      case "tabs.removed":
        this.forgetTab(tab.name);
        break;
      case "debugger.detach":
        // The user pressed Cancel on the browser's bar, or the tab went away.
        tab.attached = false;
        tab.passkeyBlocked = false;
        tab.focusOn = false;
        tab.agent?.input.cancel("The browser stopped HIRD from driving this tab (Cancel on its bar).");
        tab.cursor?.forget();
        for (const [id, x] of this.casts) if (x.tab === tab) void this.endCast(id, "The browser stopped HIRD from showing this tab (Cancel on its bar).");
        break;
      case "debugger.passkeyBlocked":
        if (!conn.info?.passkeyGuard || (!tab.attached && !tab.attaching)) break;
        tab.passkeyBlocked = true;
        for (const [id, x] of this.casts) if (x.tab === tab) this.reportPasskeyBlock(id);
        break;
      case "debugger.event":
        // A frame asked for by an agent's picture (no cast on the tab): taken and acknowledged here.
        if (m.method === "Page.screencastFrame" && tab.frameWaiter && ![...this.casts.values()].some(x => x.tab === tab && !x.cast.stopped)) {
          void conn.call("debugger.send", { tabId: tab.tabId, method: "Page.screencastFrameAck", params: { sessionId: m.params?.sessionId } }).catch(() => {});
          // A frame the picture cannot use (a placeholder) is passed over; the next one comes.
          if (tab.frameWaiter({ data: String(m.params?.data ?? ""), metadata: m.params?.metadata ?? {} })) tab.frameWaiter = undefined;
          break;
        }
        for (const x of this.casts.values()) if (x.tab === tab) x.cast.onEvent(m.method, m.params ?? {});
        if (typeof m.method === "string" && (m.method.startsWith("Network.") || m.method === "Runtime.consoleAPICalled" || m.method === "Runtime.exceptionThrown")) {
          // A page decides how big its console lines are: keep a bounded copy, within a budget.
          const params = shrink(m.params ?? {}, 0) as Record<string, any>;
          const bytes = JSON.stringify(params).length;
          tab.events.push([++tab.seq, { method: m.method, params }]);
          tab.eventBytes = (tab.eventBytes ?? 0) + bytes;
          tab.eventSizes = [...(tab.eventSizes ?? []), bytes];
          while (tab.events.length > DIAGNOSTICS_MAX || (tab.eventBytes > DIAGNOSTICS_BYTES && tab.events.length > 1)) {
            tab.events.shift();
            tab.eventBytes -= tab.eventSizes.shift() ?? 0;
          }
        }
        break;
    }
  }
}

/** One plain line for the request: what the agent asked to do, and where. */
/** Chromium refuses `chrome.debugger` on a tab holding another extension's frame, and detaches a
 *  session when such a frame appears (measured on Edge 158, P750). */
function foreignFrame(e: unknown): boolean {
  return /Cannot access a chrome-extension:\/\/ URL of different extension/i.test((e as Error)?.message ?? "");
}

function foreignWords(name: string): string {
  return `HIRD cannot control tab ${name}: another browser extension has put a frame of its own into that page, and the browser does not let HIRD control a tab that holds another extension's frame.`;
}

/** How long after a load HIRD looks whether another extension's frame took the tab away. */
const FOREIGN_SETTLE_MS = 1000;
const FOREIGN_CAST = "Another browser extension has put a frame of its own into this page, and the browser does not let HIRD show a tab that holds one. HIRD opened the same address in a new tab of this thread; choose it in the tab strip.";
const FOREIGN_CAST_TWICE = "Another browser extension has put a frame of its own into this page, and the browser does not let HIRD show a tab that holds one. HIRD opened the address in a new tab once, the same happened there, and HIRD closed that tab. Turn off that extension for this site to show it here.";
const FOREIGN_CAST_AGAIN = "Another browser extension has put a frame of its own into this page, and the browser does not let HIRD show a tab that holds one. HIRD already opened this address in a new tab once; turn off that extension for this site to show it here.";

/**
 * Each agent call's own record of whether it changed the page (P750): input, a load, or the
 * agent's own script. Kept per call (not per tab), so overlapping calls neither clear nor
 * borrow each other's mark; the agent input queue runs an action in its caller's context.
 */
const callActs = new AsyncLocalStorage<{ acted: boolean }>();

function noteAct(method: string, params?: Record<string, unknown>): void {
  const call = callActs.getStore();
  if (call && (/^Input\./.test(method) || /^Page\.(navigate|reload|navigateToHistoryEntry|stopLoading)$/.test(method)
    || (method === "Runtime.evaluate" && params?.userGesture === true))) call.acted = true;
}

function summarize(action: BrowserAction, tab: AgentTab): string {
  const page = tab.title ? `“${tab.title}” (${tab.url})` : tab.url || "a tab";
  switch (action.kind) {
    case "navigate": return action.url ? `Go to ${action.url} in ${page}` : `Go ${action.history ?? "back"} in ${page}`;
    case "snapshot": return `Read the page ${page}`;
    case "screenshot": return `Take a picture of ${page}`;
    case "click": case "pointerClick": return `Click in ${page}`;
    case "move": return `Move the pointer in ${page}`;
    case "scroll": return `Scroll ${page}`;
    case "drag": return `Drag in ${page}`;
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
