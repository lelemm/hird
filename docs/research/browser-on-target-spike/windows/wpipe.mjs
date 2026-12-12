// Host side: CDP over `ssh … powershell bridge.ps1` (NUL-separated), Browser.getVersion round trips, and a screencast.
import { spawn } from 'node:child_process';
const [exe, ...extra] = process.argv.slice(2);
const p = spawn('/tmp/bspike2/wssh', ['powershell', '-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File', 'C:\\spike\\bridge.ps1', `"${exe}"`, 'iopipes', ...extra], { env: { ...process.env, WUSER: 'leandro-menezes' } });
let err = ''; p.stderr.on('data', d => { err += d; if (process.env.DBG) process.stderr.write('[stderr] ' + d); }); p.on('exit', c => { if (process.env.DBG) console.error('[ssh exit]', c); });
let buf = Buffer.alloc(0); const pend = new Map(); const ev = []; let id = 0;
p.stdout.on('data', d => { buf = Buffer.concat([buf, d]); let i; while ((i = buf.indexOf(0)) >= 0) { const m = JSON.parse(buf.subarray(0, i)); buf = buf.subarray(i + 1); if (m.id && pend.has(m.id)) { pend.get(m.id)(m); pend.delete(m.id); } else ev.forEach(f => f(m)); } });
const send = (method, params = {}, sessionId) => new Promise(r => { const i = ++id; pend.set(i, r); p.stdin.write(JSON.stringify({ id: i, method, params, ...(sessionId ? { sessionId } : {}) }) + '\0'); });
const sleep = ms => new Promise(r => setTimeout(r, ms));
const t0 = Date.now();
const v = await Promise.race([send('Browser.getVersion'), sleep(30000).then(() => null)]);
if (!v) { console.log('NO REPLY over the pipe bridge. stderr:', err.slice(0, 800)); p.kill(); process.exit(1); }
console.log('first reply after', Date.now() - t0, 'ms:', v.result?.product, v.error?.message || '');
const rt = []; for (let i = 0; i < 20; i++) { const a = performance.now(); await send('Browser.getVersion'); rt.push(performance.now() - a); }
rt.sort((a, b) => a - b); console.log('round trip over ssh+bridge: median', rt[10].toFixed(1), 'ms, max', rt[19].toFixed(1));
const { targetId } = (await send('Target.createTarget', { url: 'about:blank' })).result;
const { sessionId } = (await send('Target.attachToTarget', { targetId, flatten: true })).result;
await send('Page.enable', {}, sessionId);
await send('Page.navigate', { url: 'data:text/html,' + encodeURIComponent('<body style=margin:0><div id=d style="font:80px sans-serif">0</div><script>let n=0;(function f(){d.textContent=++n;d.style.background="hsl("+(n%360)+",60%,70%)";requestAnimationFrame(f)})()</script>') }, sessionId);
let frames = 0, bytes = 0;
ev.push(m => { if (m.method === 'Page.screencastFrame') { frames++; bytes += m.params.data.length; send('Page.screencastFrameAck', { sessionId: m.params.sessionId }, sessionId); } });
await send('Page.startScreencast', { format: 'jpeg', quality: 60, maxFramesInFlight: 1 }, sessionId);
await sleep(5000);
console.log('screencast over ssh+bridge: frames/s', frames / 5, 'avg frame (base64) KB', Math.round(bytes / Math.max(frames, 1) / 1024));
console.log('stderr:', err.trim().split('\n').slice(0, 3).join(' | '));
await send('Browser.close'); await sleep(500); p.stdin.end(); p.kill(); process.exit(0);
