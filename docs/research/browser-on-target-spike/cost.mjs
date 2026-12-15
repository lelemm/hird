// Item 1: cast a tab through the mobile-shaped link, one frame in flight acked by the client.
import { launch, Cdp, envFor, ROOT, sleep } from './cdp.mjs';
import { serve } from './page.mjs';
import { shapedPair, framer, MOBILE } from './shaped.mjs';
const [browser, target, maxW, quality, shaped] = [process.argv[2], process.argv[3], +process.argv[4], +process.argv[5], process.argv[6] !== 'direct'];
const { s: srv, url: local } = await serve();
const url = target === 'local' ? local : target;
const l = await launch(browser, ['--headless=new', '--remote-debugging-port=0', `--user-data-dir=${ROOT}/ud-cost-${browser}`, '--no-first-run', 'about:blank'], envFor(browser));
const c = await new Cdp(l.ws).open();
const p = await c.newPage();
await p.s('Page.enable'); await p.s('Network.enable');
let pageBytes = 0; c.on(m => { if (m.method === 'Network.loadingFinished' && m.sessionId === p.sessionId) pageBytes += m.params.encodedDataLength; });
await p.s('Emulation.setDeviceMetricsOverride', { width: 412, height: 915, deviceScaleFactor: 2.625, mobile: true });
await p.s('Emulation.setTouchEmulationEnabled', { enabled: true, maxTouchPoints: 5 });
await p.s('Page.navigate', { url }); await sleep(target === 'local' ? 1000 : 5000);
const link = await shapedPair(shaped ? MOBILE : { oneWay: 0, jitter: 0, bps: 0, window: 1 << 30 });
// daemon side = link.a ; client side = link.b
let pendingCdpAck = null;
const toClient = framer(link.a, (kind, pl) => {
  if (kind === 2 && pendingCdpAck != null) { p.s('Page.screencastFrameAck', { sessionId: pendingCdpAck }); pendingCdpAck = null; }
  if (kind === 3) for (const e of JSON.parse(pl)) p.s('Input.dispatchTouchEvent', e);
});
c.on(m => {
  if (m.method !== 'Page.screencastFrame' || m.sessionId !== p.sessionId) return;
  const jpeg = Buffer.from(m.params.data, 'base64');
  const hdr = Buffer.from(JSON.stringify({ y: m.params.metadata.scrollOffsetY })); const h = Buffer.alloc(2); h.writeUInt16BE(hdr.length);
  pendingCdpAck = m.params.sessionId; toClient(1, Buffer.concat([h, hdr, jpeg]));
});
const frames = [];
const toDaemon = framer(link.b, (kind, pl) => {
  if (kind !== 1) return;
  const n = pl.readUInt16BE(0); const md = JSON.parse(pl.subarray(2, 2 + n));
  frames.push({ t: performance.now(), size: pl.length - 2 - n, y: md.y }); toDaemon(2, Buffer.alloc(0));
});
await p.s('Page.startScreencast', { format: 'jpeg', quality, maxWidth: maxW, maxHeight: Math.round(maxW * 915 / 412), maxFramesInFlight: 1 });
await sleep(2000);
// touch-to-pixel: idle page, a 60 px drag sent as one message (start+move+end)
const ttp = [];
for (let i = 0; i < 8; i++) {
  await sleep(1500); while (frames.length && performance.now() - frames.at(-1).t < 1000) await sleep(50);
  const y0 = frames.at(-1)?.y; const n0 = frames.length; const t0 = performance.now();
  toDaemon(3, Buffer.from(JSON.stringify([{ type: 'touchStart', touchPoints: [{ x: 400, y: 600 }] }, { type: 'touchMove', touchPoints: [{ x: 400, y: 580 }] }, { type: 'touchMove', touchPoints: [{ x: 400, y: 560 }] }, { type: 'touchMove', touchPoints: [{ x: 400, y: 540 }] }, { type: 'touchEnd', touchPoints: [] }])));
  while (performance.now() - t0 < 5000) { const f = frames.slice(n0).find(f => Math.abs(f.y - y0) >= 30); if (f) { ttp.push(Math.round(f.t - t0)); break; } await sleep(2); }
}
// continuous scroll: a finger moving 3 px per 16 ms for 6 s, sent per sample
await sleep(1500);
const b0 = { ...link.bytes }, f0 = frames.length, t0 = performance.now();
toDaemon(3, Buffer.from(JSON.stringify([{ type: 'touchStart', touchPoints: [{ x: 400, y: 800 }] }])));
let yy = 800;
for (let i = 0; i < 375; i++) { yy -= 3; if (yy < 100) { toDaemon(3, Buffer.from(JSON.stringify([{ type: 'touchEnd', touchPoints: [] }, { type: 'touchStart', touchPoints: [{ x: 400, y: 800 }] }]))); yy = 800; } toDaemon(3, Buffer.from(JSON.stringify([{ type: 'touchMove', touchPoints: [{ x: 400, y: yy }] }]))); await sleep(16); }
toDaemon(3, Buffer.from(JSON.stringify([{ type: 'touchEnd', touchPoints: [] }])));
const dt = (performance.now() - t0) / 1000;
const fs_ = frames.slice(f0);
const med = a => { const b = [...a].sort((x, y) => x - y); return b[Math.floor(b.length / 2)]; };
console.log(JSON.stringify({ browser, target: target.slice(0, 40), maxW, quality, link: shaped ? 'mobile' : 'direct', pageWeightKB: Math.round(pageBytes / 1024),
  scroll: { inputUpKBps: Math.round((link.bytes.down - b0.down) / dt / 1024 * 10) / 10, framesDownKBps: Math.round((link.bytes.up - b0.up) / dt / 1024 * 10) / 10, fps: Math.round(fs_.length / dt * 10) / 10, medFrameKB: Math.round(med(fs_.map(f => f.size)) / 1024 * 10) / 10 },
  touchToPixelMs: { median: med(ttp), min: Math.min(...ttp), max: Math.max(...ttp), n: ttp.length } }));
console.log('  end url', (await p.s('Runtime.evaluate',{expression:'location.href',returnByValue:true})).result.value, 'frames total', frames.length);
link.close(); c.close(); srv.close(); process.exit(0);
