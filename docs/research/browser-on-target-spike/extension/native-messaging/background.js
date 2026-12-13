// Throwaway spike: relay chrome.debugger to hirdd through native messaging.
const HOST = 'dev.hird.spike';
let port = null; const t0 = Date.now();
const send = m => { try { port && port.postMessage(m); } catch (e) {} };
async function instance() {
  const r = await chrome.storage.local.get('instance');
  if (r.instance) return r.instance;
  const id = 'inst-' + crypto.randomUUID(); await chrome.storage.local.set({ instance: id }); return id;
}
async function hello() {
  const ua = await navigator.userAgentData.getHighEntropyValues(['fullVersionList']);
  send({ type: 'hello', instance: await instance(), extension: chrome.runtime.id, brands: ua.fullVersionList.map(b => b.brand + ' ' + b.version).join(' | '), swAgeMs: Date.now() - t0 });
}
function connect() {
  port = chrome.runtime.connectNative(HOST);
  port.onMessage.addListener(onCmd);
  port.onDisconnect.addListener(() => { const e = chrome.runtime.lastError?.message; port = null; console.log('native port closed', e); setTimeout(connect, 2000); });
  hello();
}
chrome.debugger.onEvent.addListener((src, method, params) => send({ type: 'event', tabId: src.tabId, method, params }));
chrome.debugger.onDetach.addListener((src, reason) => send({ type: 'detached', tabId: src.tabId, reason }));
async function onCmd(m) {
  const reply = (ok, result) => send({ type: 'reply', id: m.id, ok, result });
  try {
    switch (m.op) {
      case 'ping': return reply(true, { swAgeMs: Date.now() - t0 });
      case 'open': { const t = await chrome.tabs.create({ url: m.url, active: m.active !== false }); return reply(true, { tabId: t.id, windowId: t.windowId }); }
      case 'window': { const w = await chrome.windows.create({ url: m.url, focused: false, state: m.state || 'normal' }); return reply(true, { windowId: w.id, tabId: w.tabs[0].id }); }
      case 'updateWindow': await chrome.windows.update(m.windowId, m.props); return reply(true, {});
      case 'activate': await chrome.tabs.update(m.tabId, { active: true }); return reply(true, {});
      case 'tabs': return reply(true, (await chrome.tabs.query({})).map(t => ({ id: t.id, url: t.url, active: t.active, windowId: t.windowId })));
      case 'attach': await chrome.debugger.attach({ tabId: m.tabId }, '1.3'); return reply(true, {});
      case 'detach': await chrome.debugger.detach({ tabId: m.tabId }); return reply(true, {});
      case 'cdp': return reply(true, await chrome.debugger.sendCommand({ tabId: m.tabId }, m.method, m.params || {}));
      case 'captureVisible': { const d = await chrome.tabs.captureVisibleTab(m.windowId, { format: 'jpeg', quality: 60 }); return reply(true, { bytes: d.length }); }
      case 'targets': return reply(true, await chrome.debugger.getTargets());
      default: return reply(false, 'unknown op ' + m.op);
    }
  } catch (e) { reply(false, String(e && e.message || e)); }
}
chrome.runtime.onStartup.addListener(() => {});
chrome.runtime.onInstalled.addListener(() => {});
connect();
