// Stand-in hirdd: a user-only Unix socket; each native host that connects is one browser profile's extension.
import net from 'node:net';
import fs from 'node:fs';
export const SOCK = '/tmp/bext/hirdd.sock';
export const sleep = ms => new Promise(r => setTimeout(r, ms));
export function start() {
  try { fs.unlinkSync(SOCK); } catch {}
  const conns = []; const waiters = [];
  const srv = net.createServer(s => {
    const c = { s, id: 0, pend: new Map(), ev: [], hello: null, hostStart: null, t: Date.now() };
    let b = '';
    s.on('data', d => { b += d; let i; while ((i = b.indexOf('\n')) >= 0) { const m = JSON.parse(b.slice(0, i)); b = b.slice(i + 1);
      if (m.type === 'host-start') c.hostStart = { ...m, at: Date.now() };
      else if (m.type === 'hello') { c.hello = { ...m, at: Date.now() }; conns.push(c); waiters.splice(0).forEach(w => w()); }
      else if (m.type === 'reply' && c.pend.has(m.id)) { c.pend.get(m.id)(m); c.pend.delete(m.id); }
      else c.ev.forEach(f => f(m)); } });
    s.on('close', () => { c.closed = Date.now(); });
    c.cmd = (op, args = {}) => new Promise((res, rej) => { const id = ++c.id; c.pend.set(id, m => m.ok ? res(m.result) : rej(new Error(m.result))); s.write(JSON.stringify({ id, op, ...args }) + '\n'); });
    c.cdp = (tabId, method, params) => c.cmd('cdp', { tabId, method, params });
    c.on = f => c.ev.push(f);
  });
  srv.listen(SOCK); fs.chmodSync(SOCK, 0o600);
  return { srv, conns, next: (ms = 30000) => new Promise((res, rej) => { const n = conns.length; const w = () => { if (conns.length > n) res(conns[conns.length - 1]); }; waiters.push(w); setTimeout(() => rej(new Error('no hello in ' + ms + ' ms')), ms); }) };
}
