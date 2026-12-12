// Runs inside the WSL distro: the hirdd stand-in on a given address; Edge on Windows dials 127.0.0.1:47321.
import { start, sleep } from 'file:///C:/spike/wsd.mjs';
const [host, extId, wait = '60000'] = process.argv.slice(2);
const d = await start({ host, port: 47321, secret: 'spike-fixed-secret-1', allowedOrigin: 'chrome-extension://' + extId });
console.log(JSON.stringify({ listening: host + ':47321' }));
const r = { host };
const t = Date.now();
let c; try { c = await d.next(+wait); r.helloAfterListenMs = Date.now() - t; } catch (e) { r.hello = 'none in ' + wait + ' ms'; console.log(JSON.stringify(r)); process.exit(0); }
const rt = []; for (let k = 0; k < 30; k++) { const a = performance.now(); await c.cmd('ping'); rt.push(performance.now() - a); } rt.sort((x, y) => x - y); r.pingMs = { median: +rt[15].toFixed(2), max: +rt[29].toFixed(2) };
const { tabId } = await c.cmd('open', { url: 'data:text/html,' + encodeURIComponent('<script>window.__wd=navigator.webdriver;let n=0;(function f(){document.body.style.background="hsl("+(n++%360)+",60%,80%)";requestAnimationFrame(f)})()</script>') }); await sleep(1200);
await c.cmd('attach', { tabId }); r.webdriver = await c.cmd('eval', { tabId, expr: 'window.__wd' });
let frames = 0, bytes = 0; c.on(m => { if (m.method === 'Page.screencastFrame') { frames++; bytes += m.params.data.length; c.cdp(tabId, 'Page.screencastFrameAck', { sessionId: m.params.sessionId }).catch(() => {}); } });
await c.cdp(tabId, 'Page.enable'); await c.cdp(tabId, 'Page.startScreencast', { format: 'jpeg', quality: 60, maxFramesInFlight: 1 }); await sleep(4000);
r.fps = frames / 4; r.frameKB = Math.round(bytes / Math.max(1, frames) / 1024);
console.log(JSON.stringify(r)); process.exit(0);
