// HIRD browser bridge (P638, docs/11-preview.md#browser-on-the-target).
//
// The extension dials `hirdd` on this machine's loopback (127.0.0.1 only), at the port the
// pairing code named. Both sides prove they hold the pairing secret before anything else is
// said: `hirdd` first, then the extension. Only then does it carry out `hirdd`'s calls, which are
// limited to the tab, window and debugger operations below. It never listens, never reaches any
// other address, and never acts without a pairing the user made.
"use strict";

const PROTOCOL = 1;
const PATH = "/hird-browser";
const RETRY_MS = [1000, 2000, 5000, 10000, 30000];
const enc = new TextEncoder();

let ws = null;
let ready = false;
let attempt = 0;
let retryTimer = null;

// ── State kept in chrome.storage.local ─────────────────────────────────────────────────────
// pairing: { id, port, secret }      — after a successful pairing
// pending: { port, code, at }        — a code the user entered, until it is redeemed
// instance: string                    — this profile's random id, announced to hirdd
// status: { state, detail, at }      — what the popup shows

async function get(keys) { return chrome.storage.local.get(keys); }
async function setStatus(state, detail) {
  await chrome.storage.local.set({ status: { state, detail: detail || "", at: Date.now() } });
}
async function instance() {
  const r = await get("instance");
  const id = r.instance || "i-" + crypto.randomUUID();
  // Written on every start so the id stays in the newest storage log, where hirdd finds it to
  // learn which profile folder this is.
  await chrome.storage.local.set({ instance: id, instanceMark: id });
  return id;
}

// This browser run's id: storage.session outlives a suspended service worker but not a browser
// restart, after which Chrome may hand old tab ids to other tabs. hirdd keys tab handles by it.
async function browserSession() {
  const r = await chrome.storage.session.get("session");
  if (r.session) return r.session;
  const id = "s-" + crypto.randomUUID().slice(0, 8);
  await chrome.storage.session.set({ session: id });
  return id;
}

async function hmac(key, message) {
  const k = await crypto.subtle.importKey("raw", enc.encode(key), { name: "HMAC", hash: "SHA-256" }, false, ["sign"]);
  const sig = new Uint8Array(await crypto.subtle.sign("HMAC", k, enc.encode(message)));
  return Array.from(sig, b => b.toString(16).padStart(2, "0")).join("");
}

async function sha256(text) {
  const d = new Uint8Array(await crypto.subtle.digest("SHA-256", enc.encode(text)));
  return Array.from(d, b => b.toString(16).padStart(2, "0")).join("");
}

/** `hird:<port>:<secret>`, as `targetBrowser/pair` issues it; spaces and case are forgiven. */
function parseCode(text) {
  const m = /^hird:(\d{1,5}):([a-z2-7]{16,64})$/i.exec(String(text || "").replace(/\s+/g, ""));
  if (!m) return null;
  const port = Number(m[1]);
  if (!(port > 0 && port < 65536)) return null;
  return { port, code: m[2].toLowerCase() };
}

// Test builds only (scripts/build-extension.mjs --test): a pairing code shipped beside the
// extension, so an automated profile can pair without the popup. Release builds never contain it.
async function testPairing() {
  try {
    const res = await fetch(chrome.runtime.getURL("test-pairing.json"));
    if (!res.ok) return null;
    return parseCode((await res.json()).code);
  } catch { return null; }
}

function scheduleRetry() {
  clearTimeout(retryTimer);
  const wait = RETRY_MS[Math.min(attempt, RETRY_MS.length - 1)];
  attempt++;
  retryTimer = setTimeout(connect, wait);
}

let dialing = false;
async function connect() {
  // Several wake-ups (start, install, alarm) can arrive together; one dial at a time.
  if (dialing || (ws && ws.readyState <= 1)) return;
  dialing = true;
  try { await dial(); } finally { dialing = false; }
}

async function dial() {
  clearTimeout(retryTimer);
  let { pairing, pending } = await get(["pairing", "pending"]);
  if (!pairing && !pending) {
    const t = await testPairing();
    if (t) { pending = { ...t, at: Date.now() }; await chrome.storage.local.set({ pending }); }
  }
  const use = pending ? { mode: "pairing", port: pending.port, key: pending.code }
    : pairing ? { mode: "paired", port: pairing.port, key: pairing.secret, id: pairing.id } : null;
  if (!use) { await setStatus("unpaired"); return; }
  await setStatus("connecting", `127.0.0.1:${use.port}`);
  const nonce = crypto.randomUUID().replace(/-/g, "");
  let socket;
  try {
    socket = new WebSocket(`ws://127.0.0.1:${use.port}${PATH}`);
  } catch (e) {
    await setStatus("error", String(e && e.message || e));
    scheduleRetry();
    return;
  }
  ws = socket;
  ready = false;
  // This socket's own state: nothing from it is believed before its server proved the secret.
  const state = { verified: false, ready: false };
  socket.onopen = async () => {
    // While pairing, hirdd is told which code is meant by a hash of it, never the code itself.
    const codeId = use.mode === "pairing" ? await sha256(use.key) : undefined;
    socket.send(JSON.stringify({ t: "hello", v: PROTOCOL, mode: use.mode, nonce, ...(use.id ? { pairing: use.id } : {}), ...(codeId ? { codeId: codeId.slice(0, 32) } : {}) }));
  };
  socket.onmessage = async ev => {
    let m;
    try { m = JSON.parse(ev.data); } catch { return; }
    if (!m || typeof m !== "object") return;
    if (!state.ready) return handshake(socket, use, nonce, m, state);
    if (ws !== socket) return;
    if (m.t === "call") return call(socket, m);
    if (m.t === "ping") return send({ t: "pong" });
  };
  socket.onclose = async () => {
    // Only HIRD's live connection may keep a tab under the debugger: without it, nothing can
    // undo what HIRD set there (a phone's viewport, touch emulation), so let go of every tab.
    if (ws === socket && state.verified) await releaseAll();
    if (ws === socket) { ws = null; ready = false; }
    const { pairing: p, pending: q } = await get(["pairing", "pending"]);
    if (p || q) { await setStatus("connecting", "HIRD is not reachable; trying again"); scheduleRetry(); }
  };
  socket.onerror = () => {};
}

// The tabs this extension holds under the debugger, in storage.session so a suspended
// service worker still knows them.
async function held(tabId, on) {
  const { attached = [] } = await chrome.storage.session.get("attached");
  const next = on ? [...new Set([...attached, tabId])] : attached.filter(t => t !== tabId);
  await chrome.storage.session.set({ attached: next });
}

async function releaseAll() {
  const { attached = [] } = await chrome.storage.session.get("attached");
  for (const tabId of attached) await chrome.debugger.detach({ tabId }).catch(() => { /* already gone */ });
  await chrome.storage.session.set({ attached: [] });
}

async function handshake(socket, use, nonce, m, state) {
  if (m.t === "refused") {
    // Refused before anything was proved: it may not be HIRD at all, so nothing stored is
    // forgotten because of it (only a waiting code, which the user can paste again). The user
    // forgets a pairing in the popup.
    if (use.mode === "pairing") await chrome.storage.local.remove("pending");
    await setStatus("error", (typeof m.reason === "string" && m.reason.slice(0, 200)) || "HIRD refused this browser");
    socket.close();
    return;
  }
  if (m.t === "challenge") {
    // hirdd proves first that it holds the secret; an impostor on the port learns nothing.
    if (typeof m.nonce !== "string" || m.proof !== await hmac(use.key, `hirdd|${nonce}|${m.nonce}`)) {
      await setStatus("error", "Something on that port is not your HIRD; nothing was sent.");
      socket.close();
      return;
    }
    state.verified = true;
    const ua = navigator.userAgentData;
    const versions = ua ? (await ua.getHighEntropyValues(["fullVersionList"])).fullVersionList : [];
    socket.send(JSON.stringify({
      t: "auth",
      proof: await hmac(use.key, `ext|${m.nonce}|${nonce}`),
      instance: await instance(),
      session: await browserSession(),
      extensionVersion: chrome.runtime.getManifest().version_name || chrome.runtime.getManifest().version,
      browser: versions.map(b => `${b.brand} ${b.version}`).join(" | ") || navigator.userAgent,
      platform: ua ? ua.platform : "",
    }));
    return;
  }
  // Only from a socket whose server proved the secret.
  if (!state.verified) { socket.close(); return; }
  if (m.t === "paired" && use.mode === "pairing" && typeof m.secret === "string" && typeof m.pairing === "string") {
    await chrome.storage.local.set({ pairing: { id: m.pairing, port: use.port, secret: m.secret } });
    await chrome.storage.local.remove("pending");
    return;
  }
  if (m.t === "ready") {
    if (ws !== socket) { socket.close(); return; }
    state.ready = true;
    ready = true;
    attempt = 0;
    await setStatus("connected", `127.0.0.1:${use.port}`);
  }
}

function send(m) {
  if (ws && ws.readyState === 1 && ready) ws.send(JSON.stringify(m));
}

// ── The operations hirdd may ask for ─────────────────────────────────────────────────────────
const tabInfo = t => ({ tabId: t.id, windowId: t.windowId, url: t.url || t.pendingUrl || "", title: t.title || "", status: t.status || "", active: !!t.active });
const OPS = {
  "ping": async () => ({ at: Date.now() }),
  "tabs.create": async a => tabInfo(await chrome.tabs.create({ url: a.url, active: !!a.active, ...(a.windowId ? { windowId: a.windowId } : {}) })),
  "tabs.get": async a => tabInfo(await chrome.tabs.get(a.tabId)),
  "tabs.query": async a => (await chrome.tabs.query(a.windowId ? { windowId: a.windowId } : {})).map(tabInfo),
  "tabs.update": async a => tabInfo(await chrome.tabs.update(a.tabId, { ...(a.url ? { url: a.url } : {}), ...(a.active !== undefined ? { active: !!a.active } : {}) })),
  "tabs.remove": async a => { await chrome.tabs.remove(a.tabId); return {}; },
  "tabs.goBack": async a => { await chrome.tabs.goBack(a.tabId); return {}; },
  "tabs.goForward": async a => { await chrome.tabs.goForward(a.tabId); return {}; },
  "tabs.reload": async a => { await chrome.tabs.reload(a.tabId); return {}; },
  "windows.create": async a => {
    const w = await chrome.windows.create({ url: a.url, focused: !!a.focused, ...(a.state ? { state: a.state } : {}), ...(a.width ? { width: a.width, height: a.height } : {}) });
    return { windowId: w.id, tabs: (w.tabs || []).map(tabInfo) };
  },
  "windows.get": async a => { const w = await chrome.windows.get(a.windowId); return { windowId: w.id, state: w.state, focused: w.focused, width: w.width, height: w.height }; },
  "windows.update": async a => { const w = await chrome.windows.update(a.windowId, a.props || {}); return { windowId: w.id, state: w.state }; },
  "debugger.attach": async a => { await chrome.debugger.attach({ tabId: a.tabId }, "1.3"); await held(a.tabId, true); return {}; },
  "debugger.detach": async a => { await chrome.debugger.detach({ tabId: a.tabId }); await held(a.tabId, false); return {}; },
  "debugger.send": async a => (await chrome.debugger.sendCommand({ tabId: a.tabId }, a.method, a.params || {})) || {},
};

async function call(socket, m) {
  const op = OPS[m.op];
  try {
    if (!op) throw new Error(`unknown operation ${m.op}`);
    const value = await op(m.args || {});
    if (socket.readyState === 1) socket.send(JSON.stringify({ t: "result", id: m.id, ok: true, value }));
  } catch (e) {
    if (socket.readyState === 1) socket.send(JSON.stringify({ t: "result", id: m.id, ok: false, error: String(e && e.message || e) }));
  }
}

chrome.debugger.onEvent.addListener((src, method, params) => send({ t: "event", name: "debugger.event", tabId: src.tabId, method, params }));
chrome.debugger.onDetach.addListener((src, reason) => { void held(src.tabId, false); send({ t: "event", name: "debugger.detach", tabId: src.tabId, reason }); });
chrome.tabs.onUpdated.addListener((tabId, change, tab) => {
  if (change.url !== undefined || change.title !== undefined || change.status !== undefined) send({ t: "event", name: "tabs.updated", ...tabInfo(tab) });
});
chrome.tabs.onRemoved.addListener((tabId, info) => send({ t: "event", name: "tabs.removed", tabId, windowId: info.windowId }));

// ── The popup ─────────────────────────────────────────────────────────────────────────────────
chrome.runtime.onMessage.addListener((msg, sender, reply) => {
  if (sender.id !== chrome.runtime.id) return false;
  (async () => {
    if (msg.pair !== undefined) {
      const parsed = parseCode(msg.pair);
      if (!parsed) return reply({ ok: false, error: "That is not a HIRD pairing code. It looks like hird:12345:abcd…" });
      await chrome.storage.local.set({ pending: { ...parsed, at: Date.now() } });
      if (ws) { try { ws.close(); } catch {} ws = null; }
      attempt = 0;
      connect();
      return reply({ ok: true });
    }
    if (msg.forget) {
      await chrome.storage.local.remove(["pairing", "pending"]);
      if (ws) { try { ws.close(); } catch {} ws = null; }
      await setStatus("unpaired");
      return reply({ ok: true });
    }
    reply({ ok: false });
  })();
  return true;
});

// The alarm both wakes a suspended worker and re-dials; 30 s is the shortest period allowed.
chrome.alarms.create("hird-dial", { periodInMinutes: 0.5 });
chrome.alarms.onAlarm.addListener(() => { if (!ws) connect(); else send({ t: "pong" }); });
chrome.runtime.onStartup.addListener(connect);
chrome.runtime.onInstalled.addListener(connect);
connect();
