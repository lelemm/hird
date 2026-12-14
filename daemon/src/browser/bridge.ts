// The loopback listener HIRD's browser extension dials (P638, docs/threat-model.md#network-exposure).
//
// - Bound to 127.0.0.1 and ::1 only, never another address, and only while a profile is paired
//   or a pairing code is waiting.
// - The WebSocket upgrade is refused unless `Origin` is one of HIRD's extension ids.
// - Then both sides prove they hold the pairing's secret (a one-time code while pairing): `hirdd`
//   first, over the extension's nonce, then the extension over `hirdd`'s. Nothing else is said
//   before that, so an impostor on either side learns nothing.
// - Pairing turns the one-time code into a secret for that profile alone, kept in a user-only file.
import { createHash, createHmac, randomBytes, timingSafeEqual } from "node:crypto";
import { EventEmitter } from "node:events";
import type { IncomingMessage } from "node:http";
import path from "node:path";
import { WebSocketServer, type WebSocket } from "ws";
import { readJson, writeAtomic } from "../util/fsx.js";

export const PATH = "/hird-browser";
export const PROTOCOL = 1;
/** A pairing code is accepted for this long. */
export const CODE_LIFETIME_MS = 10 * 60_000;
const CALL_TIMEOUT_MS = 30_000;
const PING_MS = 20_000;
const BASE32 = "abcdefghijklmnopqrstuvwxyz234567";

export function base32(bytes: Buffer): string {
  let bits = 0, value = 0, out = "";
  for (const b of bytes) {
    value = (value << 8) | b; bits += 8;
    while (bits >= 5) { out += BASE32[(value >>> (bits - 5)) & 31]; bits -= 5; }
  }
  if (bits > 0) out += BASE32[(value << (5 - bits)) & 31];
  return out;
}
const hmac = (key: string, message: string) => createHmac("sha256", key).update(message).digest("hex");
const sameHex = (a: unknown, b: string) => typeof a === "string" && a.length === b.length && timingSafeEqual(Buffer.from(a), Buffer.from(b));
export const codeId = (code: string) => createHash("sha256").update(code).digest("hex").slice(0, 32);

export interface Pairing {
  id: string;
  secret: string;
  pairedAt: number;
  /** Threads whose agents the user allowed to use this profile (P680). */
  grants?: { threadId: string; grantedAt: number }[];
  /** Which thread drives each of its tabs, by the browser's tab id, so it outlives hirdd. */
  owners?: Record<string, string>;
  /** The browser run the owners belong to: tab ids mean nothing across a browser restart. */
  ownersSession?: string;
  instance?: string;
  extensionVersion?: string;
  browserVersion?: string;
  /** Where `hirdd` last placed the profile. */
  place?: { browser: string; dir: string };
}
interface Stored { port?: number; pairings: Pairing[] }

/** One connected profile's extension. */
/** A new browser run: its tab ids may name other tabs now, so no tab is anyone's any more. */
export function noteBrowserRun(pairing: Pairing, session: string): void {
  if ((pairing.ownersSession ?? "") === session) return;
  pairing.owners = {};
  pairing.ownersSession = session;
}

/** Frames and screenshots come from a paired extension; nothing near this is normal. */
const MAX_PAYLOAD = 32 * 1024 * 1024;
/** Connections that have not proved the pairing yet, at most at once. */
const MAX_UNPROVEN = 4;
/** The largest message before the proof (hello, auth): they are a few hundred bytes. */
const MAX_UNPROVEN_MESSAGE = 16 * 1024;

function size(raw: unknown): number {
  if (Buffer.isBuffer(raw)) return raw.length;
  if (Array.isArray(raw)) return raw.reduce((n, b) => n + (Buffer.isBuffer(b) ? b.length : 0), 0);
  if (raw instanceof ArrayBuffer) return raw.byteLength;
  return String(raw).length;
}

/** The extension answered that the browser refused the operation: it did not happen. A timeout
 * or a lost connection is a plain Error, since the operation may have happened. */
export class BrowserRefusal extends Error {}

export class Connection extends EventEmitter {
  private nextId = 1;
  private readonly pending = new Map<number, { resolve: (v: any) => void; reject: (e: Error) => void; timer: NodeJS.Timeout }>();
  constructor(private readonly ws: WebSocket, readonly pairing: Pairing, readonly info: { instance: string; session?: string; passkeyGuard?: boolean; tabGroup?: boolean; historySuggest?: boolean; extensionVersion: string; browser: string; platform: string }) {
    super();
  }
  call(op: string, args: Record<string, unknown> = {}, timeoutMs = CALL_TIMEOUT_MS): Promise<any> {
    if (this.ws.readyState !== 1) return Promise.reject(new Error("the browser profile disconnected"));
    const id = this.nextId++;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => { this.pending.delete(id); reject(new Error(`${op}: the browser did not answer`)); }, timeoutMs);
      timer.unref?.();
      this.pending.set(id, { resolve, reject, timer });
      this.ws.send(JSON.stringify({ t: "call", id, op, args }));
    });
  }
  /** @internal */ onResult(m: any): void {
    const p = this.pending.get(m.id);
    if (!p) return;
    this.pending.delete(m.id);
    clearTimeout(p.timer);
    if (m.ok) p.resolve(m.value); else p.reject(new BrowserRefusal(String(m.error ?? "failed")));
  }
  /** @internal */ onClosed(): void {
    for (const p of this.pending.values()) { clearTimeout(p.timer); p.reject(new Error("the browser profile disconnected")); }
    this.pending.clear();
    this.emit("close");
  }
  close(): void { try { this.ws.close(); } catch { /* gone */ } }
  get open(): boolean { return this.ws.readyState === 1; }
}

export interface BridgeOptions {
  home: string;
  extensionIds: string[];
  log: (line: string) => void;
  /** Bind address override for tests; always loopback. */
  hosts?: string[];
}

export class Bridge extends EventEmitter {
  private readonly file: string;
  private stored: Stored;
  private readonly codes = new Map<string, { code: string; expiresAt: number }>();
  private servers: WebSocketServer[] = [];
  private starting: Promise<void> | null = null;
  readonly connections = new Map<string, Connection>();
  /** Connections still proving themselves (see MAX_UNPROVEN). */
  private unproven = 0;
  error: string | undefined;

  constructor(private readonly opts: BridgeOptions) {
    super();
    this.file = path.join(opts.home, "target-browser.json");
    this.stored = readJson<Stored>(this.file) ?? { pairings: [] };
    if (!Array.isArray(this.stored.pairings)) this.stored.pairings = [];
  }

  get port(): number | undefined { return this.stored.port; }
  get listening(): boolean { return this.servers.length > 0; }
  pairings(): Pairing[] { return this.stored.pairings; }

  private save(): void {
    writeAtomic(this.file, JSON.stringify(this.stored, null, 2), 0o600);
  }

  private wanted(): boolean {
    const now = Date.now();
    for (const [k, c] of this.codes) if (c.expiresAt <= now) this.codes.delete(k);
    return this.stored.pairings.length > 0 || this.codes.size > 0;
  }

  /** Listen if anything is paired or waiting; stop otherwise. */
  async sync(): Promise<void> {
    if (this.wanted()) await this.listen();
    else this.stopListening();
  }

  private async listen(): Promise<void> {
    if (this.servers.length) return;
    this.starting ??= this.bind().finally(() => { this.starting = null; });
    return this.starting;
  }

  private async bind(): Promise<void> {
    const hosts = this.opts.hosts ?? ["127.0.0.1", "::1"];
    // The port is chosen once, at the first pairing, and kept: the extension stores it.
    const tryPort = this.stored.port ?? 0;
    const servers: WebSocketServer[] = [];
    let port = tryPort;
    for (const host of hosts) {
      const ok = await new Promise<boolean>(resolve => {
        const wss = new WebSocketServer({
          host, port, path: PATH, maxPayload: MAX_PAYLOAD,
          // A bounded number of connections may be proving themselves at once.
          verifyClient: (info: { origin: string; req: IncomingMessage }) => this.originAllowed(info.origin) && this.unproven < MAX_UNPROVEN,
        });
        wss.once("listening", () => {
          const a = wss.address();
          if (a && typeof a === "object") port = a.port;
          servers.push(wss);
          resolve(true);
        });
        wss.once("error", (e: NodeJS.ErrnoException) => {
          // ::1 is optional (machines without IPv6 loopback); 127.0.0.1 is not.
          if (host === hosts[0]) this.error = e.code === "EADDRINUSE" ? `Port ${port} on 127.0.0.1 is in use by another program` : e.message;
          try { wss.close(); } catch { /* not open */ }
          resolve(false);
        });
        wss.on("connection", (ws, req) => this.accept(ws, req));
      });
      if (!ok && host === hosts[0]) break;
    }
    if (!servers.length) { this.opts.log(`target browser: cannot listen: ${this.error}`); this.emit("changed"); return; }
    this.servers = servers;
    this.error = undefined;
    if (this.stored.port !== port) { this.stored.port = port; this.save(); }
    this.opts.log(`target browser: listening on loopback port ${port}`);
    this.emit("changed");
  }

  private stopListening(): void {
    if (!this.servers.length) return;
    for (const s of this.servers) {
      for (const c of s.clients) c.terminate();
      s.close();
    }
    this.servers = [];
    this.emit("changed");
  }

  originAllowed(origin: string | undefined): boolean {
    return !!origin && this.opts.extensionIds.some(id => origin === `chrome-extension://${id}`);
  }

  /** A one-time code for `targetBrowser/pair`: `hird:<port>:<secret>`. */
  async newCode(): Promise<{ code: string; expiresAt: number }> {
    const secret = base32(randomBytes(20));
    const expiresAt = Date.now() + CODE_LIFETIME_MS;
    this.codes.set(codeId(secret), { code: secret, expiresAt });
    await this.listen();
    if (!this.listening) {
      this.codes.delete(codeId(secret));
      throw new Error(this.error ?? "cannot listen on loopback");
    }
    const timer = setTimeout(() => void this.sync(), CODE_LIFETIME_MS + 1000);
    timer.unref?.();
    return { code: `hird:${this.stored.port}:${secret}`, expiresAt };
  }

  unpair(id: string): boolean {
    const before = this.stored.pairings.length;
    this.stored.pairings = this.stored.pairings.filter(p => p.id !== id);
    if (this.stored.pairings.length === before) return false;
    this.save();
    this.emit("forgotten", id);
    this.connections.get(id)?.close();
    void this.sync();
    this.emit("changed");
    return true;
  }

  /** The thread that drives a tab, as last recorded. */
  owner(id: string, tabId: number): string | undefined {
    return this.stored.pairings.find(x => x.id === id)?.owners?.[String(tabId)];
  }

  /** Record (or, with no thread, forget) which thread drives a tab. */
  setOwner(id: string, tabId: number, threadId: string | undefined): void {
    const p = this.stored.pairings.find(x => x.id === id);
    if (!p || p.owners?.[String(tabId)] === threadId) return;
    const owners = { ...(p.owners ?? {}) };
    if (threadId) owners[String(tabId)] = threadId; else delete owners[String(tabId)];
    p.owners = owners;
    this.save();
  }

  /** Forget the owners of tabs the profile no longer has. */
  pruneOwners(id: string, live: Set<number>): void {
    const p = this.stored.pairings.find(x => x.id === id);
    if (!p?.owners) return;
    const kept = Object.fromEntries(Object.entries(p.owners).filter(([tab]) => live.has(Number(tab))));
    if (Object.keys(kept).length === Object.keys(p.owners).length) return;
    p.owners = kept;
    this.save();
  }

  /** Allow (`grant`) or stop a thread's agents using a profile. False: no such pairing. */
  setGrant(id: string, threadId: string, grant: boolean): boolean {
    const p = this.stored.pairings.find(x => x.id === id);
    if (!p) return false;
    const had = (p.grants ?? []).some(g => g.threadId === threadId);
    if (had === grant) return true;
    p.grants = grant ? [...(p.grants ?? []), { threadId, grantedAt: Date.now() }] : (p.grants ?? []).filter(g => g.threadId !== threadId);
    this.save();
    this.emit("changed");
    return true;
  }

  place(id: string, place: { browser: string; dir: string } | undefined): void {
    const p = this.stored.pairings.find(x => x.id === id);
    if (!p || JSON.stringify(p.place) === JSON.stringify(place) || !place) return;
    p.place = place;
    this.save();
    this.emit("changed");
  }

  private accept(ws: WebSocket, _req: IncomingMessage): void {
    this.unproven += 1;
    let proving = true;
    const proven = () => { if (proving) { proving = false; this.unproven -= 1; } };
    const hirddNonce = randomBytes(16).toString("hex");
    let key: string | null = null;
    let mode: "pairing" | "paired" | null = null;
    let pairing: Pairing | undefined;
    let code: string | undefined;
    let extNonce = "";
    let conn: Connection | null = null;
    const refuse = (reason: string) => { try { ws.send(JSON.stringify({ t: "refused", reason })); } catch { /* gone */ } ws.close(); };
    const handshakeTimer = setTimeout(() => { if (!conn) ws.terminate(); }, 15_000);
    handshakeTimer.unref?.();
    ws.on("message", raw => {
      // Whatever arrives, a bad message ends this connection, never the daemon.
      try { onMessage(raw); } catch (e) { this.opts.log(`target browser: dropped a connection: ${(e as Error).message}`); ws.terminate(); }
    });
    const onMessage = (raw: unknown) => {
      // Before the proof, messages are a few short lines: anything bigger is not the extension.
      if (!conn && size(raw) > MAX_UNPROVEN_MESSAGE) return ws.terminate();
      let m: any;
      try { m = JSON.parse(String(raw)); } catch { return ws.terminate(); }
      if (!m || typeof m !== "object" || Array.isArray(m) || typeof m.t !== "string") return ws.terminate();
      if (conn) {
        if (m.t === "result") conn.onResult(m);
        else if (m.t === "event") conn.emit("event", m);
        return;
      }
      if (m.t === "hello" && key === null) {
        if (m.v !== PROTOCOL || typeof m.nonce !== "string" || m.nonce.length < 16) return refuse("This extension and this HIRD do not speak the same version; update both.");
        extNonce = m.nonce;
        if (m.mode === "paired") {
          pairing = this.stored.pairings.find(p => p.id === m.pairing);
          if (!pairing) return refuse("This HIRD no longer knows this pairing; pair the profile again.");
          key = pairing.secret; mode = "paired";
        } else if (m.mode === "pairing") {
          const id = typeof m.codeId === "string" ? m.codeId : "";
          const c = this.codes.get(id);
          if (!c || c.expiresAt <= Date.now()) return refuse("That pairing code is not valid any more; ask HIRD for a new one.");
          key = c.code; code = id; mode = "pairing";
        } else return refuse("Unknown request.");
        ws.send(JSON.stringify({ t: "challenge", nonce: hirddNonce, proof: hmac(key, `hirdd|${extNonce}|${hirddNonce}`) }));
        return;
      }
      if (m.t === "auth" && key !== null) {
        if (!sameHex(m.proof, hmac(key, `ext|${hirddNonce}|${extNonce}`))) return refuse("The extension could not prove the pairing.");
        const info = {
          instance: String(m.instance ?? ""), session: typeof m.session === "string" ? m.session.slice(0, 40) : "",
          extensionVersion: String(m.extensionVersion ?? ""), browser: String(m.browser ?? ""), platform: String(m.platform ?? ""),
          passkeyGuard: Array.isArray(m.features) && m.features.includes("passkeyGuard"),
          tabGroup: Array.isArray(m.features) && m.features.includes("tabGroup"),
          historySuggest: Array.isArray(m.features) && m.features.includes("historySuggest"),
        };
        if (mode === "pairing") {
          const c = this.codes.get(code!);
          if (!c) return refuse("That pairing code was already used.");
          this.codes.delete(code!);
          // A profile paired again replaces its old pairing, with that pairing's grants and tabs.
          const replaced = this.stored.pairings.filter(p => info.instance && p.instance === info.instance).map(p => p.id);
          this.stored.pairings = this.stored.pairings.filter(p => !replaced.includes(p.id));
          for (const id of replaced) {
            this.connections.get(id)?.close();
            this.emit("forgotten", id);
          }
          pairing = { id: "p-" + base32(randomBytes(10)), secret: base32(randomBytes(32)), pairedAt: Date.now() };
          this.stored.pairings.push(pairing);
          ws.send(JSON.stringify({ t: "paired", pairing: pairing.id, secret: pairing.secret }));
        }
        pairing!.instance = info.instance || pairing!.instance;
        noteBrowserRun(pairing!, info.session);
        pairing!.extensionVersion = info.extensionVersion;
        pairing!.browserVersion = info.browser;
        this.save();
        clearTimeout(handshakeTimer);
        this.connections.get(pairing!.id)?.close();
        conn = new Connection(ws, pairing!, info);
        this.connections.set(pairing!.id, conn);
        proven();
        ws.send(JSON.stringify({ t: "ready" }));
        const ping = setInterval(() => { try { ws.send(JSON.stringify({ t: "ping" })); } catch { /* closing */ } }, PING_MS);
        ping.unref?.();
        ws.on("close", () => clearInterval(ping));
        this.opts.log(`target browser: ${mode === "pairing" ? "paired" : "connected"} ${pairing!.id} (${info.browser.split(" | ").pop() ?? "browser"})`);
        this.emit("connected", conn);
        this.emit("changed");
        return;
      }
      ws.terminate();
    };
    ws.on("close", () => {
      proven();
      clearTimeout(handshakeTimer);
      if (conn) {
        if (this.connections.get(conn.pairing.id) === conn) this.connections.delete(conn.pairing.id);
        conn.onClosed();
        this.emit("changed");
      }
    });
    ws.on("error", () => { /* close follows */ });
  }

  async close(): Promise<void> {
    for (const c of this.connections.values()) c.close();
    this.stopListening();
  }
}
