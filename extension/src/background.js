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
  for (const tabId of new Set([...attached, ...passkeyGuards.keys()])) {
    await detach(tabId).catch(() => { /* already gone */ });
  }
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
      features: ["passkeyGuard", "tabGroup", ...historyFeature()],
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

// Keep page-world changes tied to this debugger session. Chromium owns the
// virtual authenticator environment and removes it even on browser-side Cancel.
const passkeyGuards = new Map();
const cdp = (target, method, params = {}) => chrome.debugger.sendCommand(target, method, params);
const iframeAutoAttach = {
  autoAttach: true, flatten: true, waitForDebuggerOnStart: true,
  filter: [{ type: "iframe" }, { exclude: true }],
};

async function installPasskeyGuard(guard, target) {
  const session = { target, contexts: new Set(), script: undefined };
  guard.sessions.set(target.sessionId, session);
  // Enable Page before preloading. On Edge 158 the first document in a
  // paused cross-process child missed the preload when Page was disabled.
  await cdp(target, "Page.enable");
  await cdp(target, "Runtime.addBinding", { name: guard.binding });
  const { identifier } = await cdp(target, "Page.addScriptToEvaluateOnNewDocument", {
    source: guard.source, runImmediately: true,
  });
  session.script = identifier;
  await cdp(target, "Runtime.enable");
  await cdp(target, "Target.setAutoAttach", iframeAutoAttach);
}

async function setPasskeyLease(guard, session, active) {
  // Evaluating the preload renews its lease or reinstalls it if the document
  // was frozen long enough to expire (for instance in the back-forward cache).
  const expression = active ? guard.source : guard.control + "(false)";
  await Promise.all([...session.contexts].map(uniqueContextId =>
    cdp(session.target, "Runtime.evaluate", { expression, uniqueContextId })
      .catch(() => { /* document or frame gone */ })));
}

function renewPasskeyLeases(guard) {
  if (guard.closing) return;
  guard.timer = setTimeout(async () => {
    await Promise.all([...guard.sessions.values()].map(session => setPasskeyLease(guard, session, true)));
    renewPasskeyLeases(guard);
  }, guard.leaseMs / 4);
}

async function attachWithPasskeyGuard(a) {
  const target = { tabId: a.tabId };
  if (passkeyGuards.has(a.tabId)) throw new Error("HIRD is already attaching or driving this tab.");
  const guard = { ...a, sessions: new Map(), blocked: false, closing: false, installing: new Set() };
  passkeyGuards.set(a.tabId, guard);
  let attached = false;
  try {
    await chrome.debugger.attach(target, "1.3");
    attached = true;
    await held(a.tabId, true);
    // Chromium's virtual environment also covers descendants of this frame.
    await cdp(target, "WebAuthn.enable", { enableUI: false });
    await installPasskeyGuard(guard, target);
    await Promise.all([...guard.installing]);
    if (guard.closing) throw new Error("The browser tab detached while HIRD was attaching.");
    renewPasskeyLeases(guard);
    return { passkeyBlocked: guard.blocked };
  } catch (error) {
    if (attached) await detach(a.tabId).catch(() => {});
    else if (passkeyGuards.get(a.tabId) === guard) passkeyGuards.delete(a.tabId);
    throw error;
  }
}

function stopPasskeyGuard(guard) {
  if (!guard) return;
  guard.closing = true;
  clearTimeout(guard.timer);
}

async function detach(tabId) {
  const guard = passkeyGuards.get(tabId);
  stopPasskeyGuard(guard);
  if (guard) {
    const cleanup = Promise.all([...guard.sessions.values()].map(async session => {
      if (session.script) {
        await cdp(session.target, "Page.removeScriptToEvaluateOnNewDocument", { identifier: session.script }).catch(() => {});
      }
      if (passkeyGuards.get(tabId) === guard) await setPasskeyLease(guard, session, false);
    }));
    // A blocked renderer cannot keep the browser attached on disconnect.
    // If restoration cannot run now, the shim's lease expires on its own.
    let deadline;
    await Promise.race([cleanup, new Promise(resolve => { deadline = setTimeout(resolve, 1000); })]);
    clearTimeout(deadline);
  }
  try { await chrome.debugger.detach({ tabId }); }
  finally {
    if (passkeyGuards.get(tabId) === guard) passkeyGuards.delete(tabId);
    await held(tabId, false);
  }
}

function onPasskeyEvent(src, method, params) {
  const guard = passkeyGuards.get(src.tabId);
  if (!guard || guard.closing) return;
  const session = guard.sessions.get(src.sessionId);
  if (method === "Runtime.executionContextCreated" && params.context.auxData?.isDefault && params.context.uniqueId) {
    session?.contexts.add(params.context.uniqueId);
  } else if (method === "Runtime.executionContextDestroyed") {
    session?.contexts.delete(params.executionContextUniqueId);
  } else if (method === "Runtime.executionContextsCleared") {
    session?.contexts.clear();
  } else if (method === "Runtime.bindingCalled" && params.name === guard.binding && params.payload === "" && !guard.blocked) {
    guard.blocked = true;
    send({ t: "event", name: "debugger.passkeyBlocked", tabId: src.tabId });
  } else if (method === "Target.detachedFromTarget") {
    guard.sessions.delete(params.sessionId);
  } else if (method === "Target.attachedToTarget") {
    const child = { tabId: src.tabId, sessionId: params.sessionId };
    const install = installPasskeyGuard(guard, child)
      .catch(() => { guard.sessions.delete(child.sessionId); })
      .finally(async () => {
        if (params.waitingForDebugger) await cdp(child, "Runtime.runIfWaitingForDebugger").catch(() => {});
        guard.installing.delete(install);
      });
    guard.installing.add(install);
  }
}

// ── Address suggestions from this profile's history (P737) ─────────────────────────────────
// Read-only: chrome.history.search, a short text, at most 20 results from the last 90 days,
// only while the user types in HIRD's address field. Nothing here writes or deletes history.
const HISTORY_MAX_RESULTS = 20;
const HISTORY_DAYS = 90;
function historyFeature() {
  return chrome.history && typeof chrome.history.search === "function" ? ["historySuggest"] : [];
}
async function searchHistory(a) {
  if (!historyFeature().length) throw new Error("This profile's history is not available to HIRD.");
  const text = String(a.text || "").slice(0, 200);
  const maxResults = Math.max(1, Math.min(HISTORY_MAX_RESULTS, Number(a.maxResults) || HISTORY_MAX_RESULTS));
  const days = Math.max(1, Math.min(HISTORY_DAYS, Number(a.days) || HISTORY_DAYS));
  const items = await chrome.history.search({ text, maxResults, startTime: Date.now() - days * 86400000 });
  return items.map(h => ({
    url: h.url || "", title: h.title || "",
    typed: h.typedCount || 0, visits: h.visitCount || 0, last: Math.round(h.lastVisitTime || 0),
  }));
}

// ── The operations hirdd may ask for ─────────────────────────────────────────────────────────
const HIRD_GROUP = "HIRD";
let grouping = Promise.resolve();
// HIRD's tabs gather in one group named "HIRD" per window (P736): found by its title, made
// when missing. Grouping neither selects the tab nor raises its window.
async function groupHird(a) {
  const tab = await chrome.tabs.get(a.tabId);
  const [group] = await chrome.tabGroups.query({ windowId: tab.windowId, title: HIRD_GROUP });
  const groupId = await chrome.tabs.group(group ? { groupId: group.id, tabIds: [a.tabId] } : { tabIds: [a.tabId], createProperties: { windowId: tab.windowId } });
  if (!group) await chrome.tabGroups.update(groupId, { title: HIRD_GROUP, color: "grey" });
  return { groupId, title: (await chrome.tabGroups.get(groupId)).title };
}
const tabInfo = t => ({ tabId: t.id, windowId: t.windowId, url: t.url || t.pendingUrl || "", title: t.title || "", status: t.status || "", active: !!t.active, groupId: t.groupId ?? -1 });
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
  // One at a time, so two tabs opened together find the group the first one made.
  "tabs.groupHird": a => (grouping = grouping.catch(() => {}).then(() => groupHird(a))),
  "debugger.attach": async a => { await chrome.debugger.attach({ tabId: a.tabId }, "1.3"); await held(a.tabId, true); return {}; },
  "debugger.attachWithPasskeyGuard": attachWithPasskeyGuard,
  "debugger.detach": async a => { await detach(a.tabId); return {}; },
  "debugger.send": async a => (await chrome.debugger.sendCommand({ tabId: a.tabId }, a.method, a.params || {})) || {},
  "history.search": searchHistory,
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

chrome.debugger.onEvent.addListener((src, method, params) => {
  onPasskeyEvent(src, method, params);
  if (method === "Runtime.bindingCalled" && params.name === passkeyGuards.get(src.tabId)?.binding) return;
  if (!src.sessionId) send({ t: "event", name: "debugger.event", tabId: src.tabId, method, params });
});
chrome.debugger.onDetach.addListener((src, reason) => {
  stopPasskeyGuard(passkeyGuards.get(src.tabId));
  passkeyGuards.delete(src.tabId);
  void held(src.tabId, false);
  send({ t: "event", name: "debugger.detach", tabId: src.tabId, reason });
});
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
