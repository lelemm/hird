// Local-WebView half of item 1: the same test page in the emulator's system WebView, loaded through a
// listening port shaped like link.rs `Shape::mobile()` (75 ms + 0–30 ms jitter each way, 125 000 B/s, 64 KiB window).
import net from 'node:net';
import http from 'node:http';
import { execSync } from 'node:child_process';
import { PAGE } from './page.mjs';
const ADB = process.env.HOME + '/.local/share/yaac-android-sdk/platform-tools/adb -s emulator-5640';
const sh = c => execSync(`${ADB} ${c}`).toString();
const sleep = ms => new Promise(r => setTimeout(r, ms));
const SH = { oneWay: 75, jitter: 30, bps: 125000, window: 64 * 1024 };
const bytes = { up: 0, down: 0 };
function pipe(from, to, dir) {
  let used = 0, free = 0, busy = false; const q = [];
  from.on('data', d => { bytes[dir] += d.length; used += d.length; if (used > SH.window) from.pause(); q.push({ at: performance.now(), d }); if (!busy) pump(); });
  from.on('end', () => q.push({ end: true }));
  async function pump() {
    busy = true;
    while (q.length) {
      const it = q.shift(); if (it.end) { to.end(); continue; }
      const start = Math.max(it.at + SH.oneWay + Math.random() * SH.jitter, free);
      free = start + it.d.length * 1000 / SH.bps;
      const w = Math.max(free, start) - performance.now(); if (w > 0) await sleep(w);
      to.write(it.d); used -= it.d.length; if (used <= SH.window) from.resume();
    }
    busy = false;
  }
}
const srv = http.createServer((q, r) => { r.writeHead(200, { 'content-type': 'text/html', 'cache-control': 'no-store' }); r.end(PAGE); });
await new Promise(r => srv.listen(0, '127.0.0.1', r));
const proxy = net.createServer(c => { const s = net.connect(srv.address().port, '127.0.0.1'); c.setNoDelay(true); s.setNoDelay(true); pipe(c, s, 'up'); pipe(s, c, 'down'); c.on('error', () => {}); s.on('error', () => {}); });
await new Promise(r => proxy.listen(0, '127.0.0.1', r));
const url = `http://10.0.2.2:${proxy.address().port}/`;
sh('shell am force-stop dev.spike.wv');
const t0 = Date.now();
sh(`shell am start -W -n dev.spike.wv/.Main --es url ${url}`);
await sleep(6000);
const load = { ...bytes };
// DevTools of the WebView, over adb (not over the shaped link)
const pid = sh('shell pidof dev.spike.wv').trim();
sh(`forward tcp:9333 localabstract:webview_devtools_remote_${pid}`);
const pages = await (await fetch('http://127.0.0.1:9333/json')).json();
const { Cdp } = await import('./cdp.mjs');
const c = await new Cdp(pages.find(p => p.type === 'page').webSocketDebuggerUrl).open();
const E = x => c.send('Runtime.evaluate', { expression: x, returnByValue: true, awaitPromise: true }).then(r => r.result.value);
const nav = JSON.parse(await E(`JSON.stringify((()=>{const n=performance.getEntriesByType('navigation')[0];return {ttfb:Math.round(n.responseStart),dcl:Math.round(n.domContentLoadedEventEnd),load:Math.round(n.loadEventEnd),transfer:n.transferSize}})())`));
const env = await E(`JSON.stringify({w:innerWidth,h:innerHeight,dpr:devicePixelRatio,ua:navigator.userAgent.slice(0,90),webdriver:navigator.webdriver})`);
// touch-to-pixel inside the page: from the touchstart's OS timestamp to the rAF of the first frame scrolled >= 30 CSS px
await E(`window.__ttp=[];addEventListener('touchstart',e=>{const t0=e.timeStamp,y0=scrollY;(function f(ts){if(Math.abs(scrollY-y0)>=30){__ttp.push({rafMs:ts-t0,nowMs:performance.now()-t0});return}if(performance.now()-t0<3000)requestAnimationFrame(f)})(performance.now())},{passive:true});1`);
for (let i = 0; i < 8; i++) { await E('scrollTo(0, 3000 + Math.random()*2000); 1'); await sleep(1200); sh('shell input swipe 540 1600 540 1440 120'); await sleep(1300); }
const ttp = JSON.parse(await E('JSON.stringify(__ttp)'));
// scrolling: two 3 s swipes, bytes on the link, rAF rate, frames rendered by the app
await E('scrollTo(0,0); window.__raf=0; (function f(){__raf++; requestAnimationFrame(f)})(); 1'); await sleep(1000);
sh('shell dumpsys gfxinfo dev.spike.wv reset');
const b0 = { ...bytes }; const r0 = await E('__raf'); const ts = Date.now();
sh('shell input swipe 540 2100 540 400 3000'); sh('shell input swipe 540 2100 540 400 3000');
const dt = (Date.now() - ts) / 1000; const r1 = await E('__raf');
const gfx = sh('shell dumpsys gfxinfo dev.spike.wv');
const g = k => (gfx.match(new RegExp(k + ': ([^\\n]+)')) || [])[1]?.trim();
const med = a => [...a].sort((x, y) => x - y)[Math.floor(a.length / 2)];
console.log(JSON.stringify({
  env: JSON.parse(env), sinceStartToLoadMs: nav.load, nav,
  loadBytes: { down: load.down, up: load.up },
  touchToPixel: { n: ttp.length, rafMedian: Math.round(med(ttp.map(x => x.rafMs))), rafMin: Math.round(Math.min(...ttp.map(x => x.rafMs))), rafMax: Math.round(Math.max(...ttp.map(x => x.rafMs))) },
  scroll: { seconds: dt, linkDownBps: Math.round((bytes.down - b0.down) / dt), linkUpBps: Math.round((bytes.up - b0.up) / dt), rafPerSec: Math.round((r1 - r0) / dt), framesRendered: g('Total frames rendered'), janky: g('Janky frames'), p50: g('50th percentile'), p90: g('90th percentile') },
}, null, 1));
c.close(); sh('forward --remove tcp:9333'); sh('shell am force-stop dev.spike.wv'); proxy.close(); srv.close(); process.exit(0);
