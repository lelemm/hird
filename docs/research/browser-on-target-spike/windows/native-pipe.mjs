// Item 3, Windows target: Node (as hirdd would be) spawns the browser with DevTools on fds 3/4; no port.
import { launch, kill, listeners, page, sleep } from './lib.mjs';
for (const b of ['chrome', 'edge']) {
  const t0 = Date.now();
  const c = await launch(b, ['--headless=new', `--user-data-dir=C:\\spike\\ud-np-${b}`, '--no-first-run', 'about:blank'], { pipe: true });
  const v = await Promise.race([c.send('Browser.getVersion'), sleep(20000).then(() => null)]);
  if (!v) { console.log(b, 'NO REPLY on the pipe', c.log().slice(0, 300)); kill(c); continue; }
  const first = Date.now() - t0;
  const rt = []; for (let i = 0; i < 30; i++) { const a = performance.now(); await c.send('Browser.getVersion'); rt.push(performance.now() - a); }
  rt.sort((x, y) => x - y);
  const p = await page(c); const { frameTree } = await p.s('Page.getFrameTree'); await p.s('Page.setDocumentContent', { frameId: frameTree.frame.id, html: ('<body style=margin:0><div id=d style="font:80px sans-serif">0</div><script>let n=0;(function f(){d.textContent=++n;d.style.background="hsl("+(n%360)+",60%,70%)";requestAnimationFrame(f)})()</script>') });
  let frames = 0; c.on(m => { if (m.method === 'Page.screencastFrame') { frames++; p.s('Page.screencastFrameAck', { sessionId: m.params.sessionId }).catch(() => {}); } });
  await p.s('Page.startScreencast', { format: 'jpeg', quality: 60, maxFramesInFlight: 1 }); await sleep(3000);
  console.log(JSON.stringify({ browser: v.product, firstReplyMs: first, roundTripMs: { median: +rt[15].toFixed(2), max: +rt[29].toFixed(2) }, headlessScreencastFps: frames / 3, tcpListeners: listeners(c.proc.pid, b === 'chrome' ? 'chrome.exe' : 'msedge.exe') }));
  await p.s('Page.stopScreencast').catch(() => {}); await c.send('Browser.close').catch(() => {}); await sleep(800); kill(c);
}
process.exit(0);
