// Throwaway CDP helper for the browser-on-target spike.
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
export const BIN = { chrome: '/usr/bin/google-chrome-stable', edge: '/usr/bin/microsoft-edge-stable' };
export const ROOT = '/tmp/bspike';
export function envFor(name, extra = {}) {
  const home = path.join(ROOT, 'home-' + name);
  fs.mkdirSync(home, { recursive: true });
  return { ...process.env, HOME: home, XDG_CONFIG_HOME: home + '/.config', XDG_CACHE_HOME: home + '/.cache', ...extra };
}
const sleep = ms => new Promise(r => setTimeout(r, ms));
export { sleep };
// Launch; returns {proc, ws url}. args must include a user-data-dir (or rely on throwaway XDG_CONFIG_HOME).
export async function launch(browser, args, env, { waitFile, timeout = 15000 } = {}) {
  const proc = spawn(BIN[browser], args, { env, stdio: ['ignore', 'pipe', 'pipe'], detached: true });
  const reap = () => { try { process.kill(-proc.pid, 'SIGKILL'); } catch {} };
  process.on('exit', reap); process.on('uncaughtException', e => { console.error(e); reap(); process.exit(1); }); process.on('unhandledRejection', e => { console.error(e); reap(); process.exit(1); });
  let err = '';
  proc.stderr.on('data', d => { err += d; });
  proc.stdout.on('data', d => { err += d; });
  const t0 = Date.now();
  let exited = null;
  proc.on('exit', c => { exited = c; });
  while (Date.now() - t0 < timeout) {
    const m = err.match(/DevTools listening on (ws:\/\/\S+)/);
    if (m) return { proc, ws: m[1], log: () => err, exited: () => exited };
    if (exited !== null) break;
    await sleep(100);
  }
  return { proc, ws: null, log: () => err, exited: () => exited };
}
export function kill(l) { try { process.kill(-l.proc.pid, 'SIGTERM'); } catch {} }
export class Cdp {
  constructor(url) { this.url = url; this.id = 0; this.pending = new Map(); this.handlers = []; }
  async open() {
    this.ws = new WebSocket(this.url);
    this.ws.binaryType = 'arraybuffer';
    await new Promise((res, rej) => { this.ws.onopen = res; this.ws.onerror = rej; });
    this.ws.onmessage = ev => {
      const raw = typeof ev.data === 'string' ? ev.data : Buffer.from(ev.data).toString();
      const m = JSON.parse(raw);
      if (m.id && this.pending.has(m.id)) { const p = this.pending.get(m.id); this.pending.delete(m.id); m.error ? p.rej(Object.assign(new Error(m.error.message), { cdp: m.error })) : p.res(m.result); }
      else for (const h of this.handlers) h(m, raw.length);
    };
    return this;
  }
  send(method, params = {}, sessionId) {
    const id = ++this.id;
    this.ws.send(JSON.stringify({ id, method, params, ...(sessionId ? { sessionId } : {}) }));
    return new Promise((res, rej) => this.pending.set(id, { res, rej }));
  }
  on(fn) { this.handlers.push(fn); }
  close() { try { this.ws.close(); } catch {} }
  async newPage(url = 'about:blank') {
    const { targetId } = await this.send('Target.createTarget', { url });
    const { sessionId } = await this.send('Target.attachToTarget', { targetId, flatten: true });
    return { targetId, sessionId, s: (m, p) => this.send(m, p, sessionId) };
  }
}
