// Throwaway spike: chrome.debugger relayed to hirdd over a loopback WebSocket the extension dials out to.
// Pairing (spike stand-in for "code shown once by HIRD, typed into the extension"): {port, secret} in storage.
const t0 = Date.now(); let ws = null; let authed = false; let lastRx = Date.now();
const enc = new TextEncoder();
async function hmac(secret, msg) { const k = await crypto.subtle.importKey('raw', enc.encode(secret), { name: 'HMAC', hash: 'SHA-256' }, false, ['sign']); return [...new Uint8Array(await crypto.subtle.sign('HMAC', k, enc.encode(msg)))].map(b => b.toString(16).padStart(2, '0')).join(''); }
async function cfg() {
  let c = await chrome.storage.local.get(['port', 'secret', 'instance']);
  if (!c.port) { try { const p = await (await fetch(chrome.runtime.getURL('pairing.json'))).json(); await chrome.storage.local.set(p); c = { ...c, ...p }; } catch {} } // spike stand-in for the user typing the pairing code
  return c;
}
async function instance() { const r = await chrome.storage.local.get('instance'); if (r.instance) return r.instance; const id = 'inst-' + crypto.randomUUID(); await chrome.storage.local.set({ instance: id }); return id; }
const send = m => { if (ws && ws.readyState === 1) ws.send(JSON.stringify(m)); };
async function connect() {
  if (ws && ws.readyState <= 1) return;
  const c = await cfg(); if (!c.port) return;
  authed = false; const myNonce = crypto.randomUUID();
  ws = new WebSocket(`ws://127.0.0.1:${c.port}/hird-browser`);
  ws.onopen = () => send({ type: 'hello1', nonce: myNonce, instance: c.instance });
  ws.onmessage = async ev => {
    lastRx = Date.now(); const m = JSON.parse(ev.data);
    if (m.type === 'pair') { await chrome.storage.local.set({ secret: m.secret }); return; } // spike-only pairing window
    if (m.type === 'challenge') {
      const s = (await cfg()).secret || '';
      // hirdd proves itself first: it must know the secret to produce proof over our nonce
      if (m.proof !== await hmac(s, 'hirdd:' + myNonce)) { send({ type: 'reject', why: 'hirdd proof failed' }); ws.close(); return; }
      const ua = await navigator.userAgentData.getHighEntropyValues(['fullVersionList']);
      send({ type: 'hello2', proof: await hmac(s, 'ext:' + m.nonce), instance: await instance(), extension: chrome.runtime.id,
        brands: ua.fullVersionList.map(b => b.brand + ' ' + b.version).join(' | '), swAgeMs: Date.now() - t0 });
      authed = true; return;
    }
    if (!authed) return;
    if (m.type === 'ping') return send({ type: 'pong', swAgeMs: Date.now() - t0 });
    onCmd(m);
  };
  ws.onclose = e => { authed = false; console.log('ws closed', e.code); };
  ws.onerror = () => {};
}
chrome.debugger.onEvent.addListener((src, method, params) => authed && send({ type: 'event', tabId: src.tabId, method, params }));
chrome.debugger.onDetach.addListener((src, reason) => authed && send({ type: 'detached', tabId: src.tabId, reason }));
async function onCmd(m) {
  const reply = (ok, result) => send({ type: 'reply', id: m.id, ok, result });
  try {
    switch (m.op) {
      case 'ping': return reply(true, { swAgeMs: Date.now() - t0 });
      case 'open': { const t = await chrome.tabs.create({ url: m.url, active: m.active !== false, ...(m.windowId ? { windowId: m.windowId } : {}) }); return reply(true, { tabId: t.id, windowId: t.windowId }); }
      case 'updateWindow': await chrome.windows.update(m.windowId, m.props); return reply(true, {});
      case 'getWindow': return reply(true, await chrome.windows.get(m.windowId));
      case 'activate': await chrome.tabs.update(m.tabId, { active: true }); return reply(true, {});
      case 'tabs': return reply(true, (await chrome.tabs.query({})).map(t => ({ id: t.id, url: t.url, active: t.active, windowId: t.windowId })));
      case 'attach': await chrome.debugger.attach({ tabId: m.tabId }, '1.3'); return reply(true, {});
      case 'detach': await chrome.debugger.detach({ tabId: m.tabId }); return reply(true, {});
      case 'cdp': return reply(true, await chrome.debugger.sendCommand({ tabId: m.tabId }, m.method, m.params || {}));
      case 'captureVisible': { const d = await chrome.tabs.captureVisibleTab(m.windowId, { format: 'jpeg', quality: 60 }); return reply(true, { bytes: d.length }); }
      case 'eval': { const r = await chrome.debugger.sendCommand({ tabId: m.tabId }, 'Runtime.evaluate', { expression: m.expr, returnByValue: true, awaitPromise: true }); return reply(true, r.result?.value); }
      default: return reply(false, 'unknown op ' + m.op);
    }
  } catch (e) { reply(false, String(e && e.message || e)); }
}
// The alarm wakes a suspended worker and re-dials; 0.5 min is the minimum period.
chrome.alarms.create('dial', { periodInMinutes: 0.5 });
chrome.alarms.onAlarm.addListener(() => connect());
chrome.runtime.onStartup.addListener(() => connect());
chrome.runtime.onInstalled.addListener(() => connect());
chrome.storage.onChanged.addListener(() => connect());
connect();
