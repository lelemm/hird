// Connects to a running browser, opens an animated page, casts it (one frame in flight, acked), and logs per second.
import { Cdp, sleep } from './cdp.mjs';
const [ws, secs, newWin] = [process.argv[2], +process.argv[3], process.argv[4] === 'newwin'];
const c = await new Cdp(ws).open();
const { targetId } = await c.send('Target.createTarget', { url: 'about:blank', newWindow: newWin });
const { sessionId } = await c.send('Target.attachToTarget', { targetId, flatten: true });
const s = (m, p) => c.send(m, p, sessionId);
await s('Page.enable'); await s('Runtime.enable');
await s('Page.navigate', { url: 'data:text/html,' + encodeURIComponent(`<body style="margin:0"><div id=d style="font:80px sans-serif">0</div><script>let n=0;window.__raf=0;(function f(){n++;__raf++;d.textContent=n;d.style.background='hsl('+(n%360)+',60%,70%)';requestAnimationFrame(f)})();window.__t=0;setInterval(()=>__t++,100)</script>`) });
await sleep(500);
const { windowId } = await c.send('Browser.getWindowForTarget', { targetId });
console.log(JSON.stringify({ windowId, targetId }));
let frames = 0;
c.on(m => { if (m.method === 'Page.screencastFrame' && m.sessionId === sessionId) { frames++; s('Page.screencastFrameAck', { sessionId: m.params.sessionId }); } if (m.method === 'Page.screencastVisibilityChanged') console.log('screencastVisibilityChanged', JSON.stringify(m.params)); });
await s('Page.startScreencast', { format: 'jpeg', quality: 50, maxFramesInFlight: 1 });
let lastRaf = 0, lastT = 0, lastF = 0;
for (let i = 0; i < secs; i++) {
  await sleep(1000);
  const v = (await s('Runtime.evaluate', { expression: 'JSON.stringify([__raf,__t,document.visibilityState,document.hasFocus()])', returnByValue: true })).result.value;
  const [raf, t, vis, foc] = JSON.parse(v);
  const b = await c.send('Browser.getWindowBounds', { windowId });
  console.log(`${new Date().toISOString().slice(11, 19)} frames/s=${frames - lastF} rAF/s=${raf - lastRaf} timer10Hz=${t - lastT} vis=${vis} focus=${foc} state=${b.bounds.windowState}`);
  lastF = frames; lastRaf = raf; lastT = t;
}
c.close(); process.exit(0);
