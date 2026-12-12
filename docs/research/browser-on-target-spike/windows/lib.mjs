// Windows-side helpers: launch a browser with DevTools on a pipe (fds 3/4) or a port, and a tiny CDP client.
import { spawn, execSync } from 'node:child_process';
import fs from 'node:fs';
export const BIN = { chrome: 'C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe', edge: 'C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe' };
export const sleep = ms => new Promise(r => setTimeout(r, ms));
export function listeners(pid, image) {
  // TCP listeners owned by any process of that image name (the browser's whole tree)
  const pids = new Set([String(pid)]);
  try { for (const l of execSync(`tasklist /FI "IMAGENAME eq ${image}" /FO CSV /NH`).toString().split('\n')) { const m = l.match(/^"[^"]+","(\d+)"/); if (m) pids.add(m[1]); } } catch {}
  return execSync('netstat -ano -p TCP').toString().split('\n').filter(l => /LISTENING/.test(l) && pids.has(l.trim().split(/\s+/).pop())).map(l => l.trim().split(/\s+/)[1]);
}
export class Client {
  constructor() { this.id = 0; this.pend = new Map(); this.h = []; }
  onmsg(m) { if (m.id && this.pend.has(m.id)) { const p = this.pend.get(m.id); this.pend.delete(m.id); p(m); } else this.h.forEach(f => f(m)); }
  send(method, params = {}, sessionId) { const id = ++this.id; return new Promise(r => { this.pend.set(id, r); this.raw(JSON.stringify({ id, method, params, ...(sessionId ? { sessionId } : {}) })); }).then(m => { if (m.error) throw new Error(m.error.message); return m.result; }); }
  on(f) { this.h.push(f); }
}
export async function launch(b, args, { pipe = false, port = false, gui = false } = {}) {
  const a = [...args]; if (pipe) a.push('--remote-debugging-pipe'); if (port) a.push('--remote-debugging-port=0');
  const p = spawn(BIN[b], a, { stdio: ['ignore', 'pipe', 'pipe', pipe ? 'pipe' : 'ignore', pipe ? 'pipe' : 'ignore'] });
  let log = ''; p.stdout.on('data', d => log += d); p.stderr.on('data', d => log += d);
  const c = new Client(); c.proc = p; c.log = () => log;
  if (pipe) {
    let buf = Buffer.alloc(0);
    p.stdio[4].on('data', d => { buf = Buffer.concat([buf, d]); let i; while ((i = buf.indexOf(0)) >= 0) { c.onmsg(JSON.parse(buf.subarray(0, i))); buf = buf.subarray(i + 1); } });
    p.stdio[3].on('error', () => {}); p.stdio[4].on('error', () => {});
    c.raw = s => { if (!p.stdio[3].destroyed) p.stdio[3].write(s + '\0'); };
    return c;
  }
  if (port) {
    const udd = (a.find(x => x.startsWith('--user-data-dir=')) || '').slice(16);
    for (let i = 0; i < 100; i++) { await sleep(150); const f = udd + '\\DevToolsActivePort'; if (udd && fs.existsSync(f)) { const [pt, path] = fs.readFileSync(f, 'utf8').split('\n'); const ws = new WebSocket(`ws://127.0.0.1:${pt}${path}`); await new Promise((r, j) => { ws.onopen = r; ws.onerror = j; }); ws.onmessage = e => c.onmsg(JSON.parse(e.data)); c.raw = s => ws.send(s); c.ws = ws; return c; } }
    c.raw = () => {}; c.failed = true; return c;
  }
  return c;
}
export function kill(c) { try { execSync(`taskkill /F /T /PID ${c.proc.pid}`, { stdio: 'ignore' }); } catch {} }
export async function page(c, url) {
  const { targetId } = await c.send('Target.createTarget', { url: 'about:blank' });
  await sleep(700); const { sessionId } = await c.send('Target.attachToTarget', { targetId, flatten: true }); await sleep(200);
  const s = (m, p) => c.send(m, p, sessionId);
  await s('Page.enable'); await s('Runtime.enable');
  if (url) await s('Page.navigate', { url });
  return { targetId, sessionId, s, E: x => s('Runtime.evaluate', { expression: x, returnByValue: true }).then(r => r.result.value) };
}
