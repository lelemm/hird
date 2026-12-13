// Run inside the WSL distro: can hirdd-in-WSL reach a Windows browser's DevTools, and how?
import { spawn } from 'node:child_process';
import fs from 'node:fs';
const sleep = ms => new Promise(r => setTimeout(r, ms));
const EXE = { chrome: '/mnt/c/Program Files/Google/Chrome/Application/chrome.exe', edge: '/mnt/c/Program Files (x86)/Microsoft/Edge/Application/msedge.exe' };
const WEXE = { chrome: 'C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe', edge: 'C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe' };
function client(write) {
  let id = 0; const pend = new Map(); const h = [];
  return { onmsg: m => { if (m.id && pend.has(m.id)) { pend.get(m.id)(m); pend.delete(m.id); } else h.forEach(f => f(m)); }, on: f => h.push(f),
    send: (method, params = {}, sessionId) => new Promise(r => { const i = ++id; pend.set(i, r); write(JSON.stringify({ id: i, method, params, ...(sessionId ? { sessionId } : {}) })); }) };
}
function nulReader(stream, c) { let buf = Buffer.alloc(0); stream.on('data', d => { buf = Buffer.concat([buf, d]); let i; while ((i = buf.indexOf(0)) >= 0) { c.onmsg(JSON.parse(buf.subarray(0, i))); buf = buf.subarray(i + 1); } }); }
async function exercise(c, label, t0) {
  const v = await Promise.race([c.send('Browser.getVersion'), sleep(45000).then(() => null)]);
  if (!v) return { label, reply: null };
  const first = Date.now() - t0; const rt = [];
  for (let i = 0; i < 30; i++) { const a = performance.now(); const r = await Promise.race([c.send('Browser.getVersion'), sleep(10000).then(() => null)]); if (!r) return { label, reply: v.result.product, firstMs: first, stalledAfter: i }; rt.push(performance.now() - a); }
  rt.sort((x, y) => x - y);
  const { targetId } = (await c.send('Target.createTarget', { url: 'about:blank' })).result; await sleep(700);
  const { sessionId } = (await c.send('Target.attachToTarget', { targetId, flatten: true })).result;
  await c.send('Page.enable', {}, sessionId);
  const { frameTree } = (await c.send('Page.getFrameTree', {}, sessionId)).result;
  await c.send('Page.setDocumentContent', { frameId: frameTree.frame.id, html: '<body style=margin:0><div id=d style="font:80px sans-serif">0</div><script>let n=0;(function f(){d.textContent=++n;d.style.background="hsl("+(n%360)+",60%,70%)";requestAnimationFrame(f)})()</script>' }, sessionId);
  let frames = 0, bytes = 0; c.on(m => { if (m.method === 'Page.screencastFrame') { frames++; bytes += m.params.data.length; c.send('Page.screencastFrameAck', { sessionId: m.params.sessionId }, sessionId); } });
  await c.send('Page.startScreencast', { format: 'jpeg', quality: 60, maxFramesInFlight: 1 }, sessionId); await sleep(4000);
  return { label, reply: v.result.product, firstMs: first, roundTripMs: { median: +rt[15].toFixed(2), max: +rt[29].toFixed(2) }, screencastFps: frames / 4, frameKB: Math.round(bytes / Math.max(frames, 1) / 1024) };
}
const b = process.argv[2] || 'chrome'; const only = process.argv[3];
// A. fds 3/4 through interop
if (!only) {
  const t0 = Date.now();
  const p = spawn(EXE[b], ['--headless=new', '--remote-debugging-pipe', `--user-data-dir=C:\\spike\\ud-wslA-${b}-${t0}`, '--no-first-run', 'about:blank'], { stdio: ['ignore', 'ignore', 'pipe', 'pipe', 'pipe'] });
  let err = ''; p.stderr.on('data', d => err += d); const ioErr = [];
  for (const k of [3, 4]) p.stdio[k].on('error', e => ioErr.push('fd' + k + ' ' + e.code));
  const c = client(s => p.stdio[3].write(s + '\0')); nulReader(p.stdio[4], c);
  const r = await exercise(c, 'A: fds 3/4 through interop', t0);
  console.log(JSON.stringify({ ...r, exit: p.exitCode, pipeErrors: ioErr, stderr: err.split('\n').filter(l => /pipe|Remote/i.test(l)).slice(0, 3) }));
  p.kill(); await sleep(1500);
}
// B. PowerShell relay over interop stdin/stdout
if (!only) {
  const t0 = Date.now();
  const p = spawn('/mnt/c/Windows/System32/WindowsPowerShell/v1.0/powershell.exe', ['-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File', 'C:\\spike\\bridge.ps1', WEXE[b], 'iopipes', '--headless=new', `--user-data-dir=C:\\spike\\ud-wslB-${b}-${t0}`, '--no-first-run', 'about:blank'], { stdio: ['pipe', 'pipe', 'pipe'] });
  let err = ''; p.stderr.on('data', d => err += d); p.stdin.on('error', () => {}); p.stdout.on('error', () => {});
  const c = client(s => p.stdin.write(s + '\0')); nulReader(p.stdout, c);
  const r = await exercise(c, 'B: PowerShell relay over interop stdin/stdout', t0);
  console.log(JSON.stringify({ ...r, relayLog: err.split('\n').filter(l => /bridge|EOF|ERR/.test(l)).slice(0, 4) }));
  p.stdin.end(); p.kill(); await sleep(1500);
}
// C. a DevTools port on Windows' loopback: reachable from the distro?
{
  const ud = `C:\\spike\\ud-wslC-${b}-${Date.now()}`;
  const p = spawn(EXE[b], ['--headless=new', '--remote-debugging-port=0', `--user-data-dir=${ud}`, '--no-first-run', 'about:blank'], { stdio: 'ignore' });
  const f = '/mnt/c/spike/' + ud.split('\\').pop() + '/DevToolsActivePort';
  let port = null; for (let i = 0; i < 100 && !port; i++) { await sleep(300); if (fs.existsSync(f)) port = fs.readFileSync(f, 'utf8').split('\n')[0]; }
  const gw = fs.readFileSync('/etc/resolv.conf', 'utf8').match(/nameserver\s+(\S+)/)?.[1];
  const tryUrl = async u => { try { const r = await Promise.race([fetch(u), sleep(4000).then(() => { throw new Error('timeout'); })]); return 'reachable ' + r.status; } catch (e) { return 'unreachable (' + (e.cause?.code || e.message) + ')'; } };
  console.log(JSON.stringify({ label: 'C: port on Windows loopback', port, fromWsl127: port && await tryUrl(`http://127.0.0.1:${port}/json/version`), fromWslToHostIp: port && gw && await tryUrl(`http://${gw}:${port}/json/version`), hostIp: gw }));
  p.kill();
}
process.exit(0);
