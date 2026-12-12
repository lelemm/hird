// Item 6: what the page sees. Mouse samples at 60 Hz for 8 s; stalls of 0.2/0.5/1/2 s on the link.
import { launch, Cdp, envFor, ROOT, sleep } from './cdp.mjs';
import { serve } from './page.mjs';
import { shapedPair, framer, MOBILE } from './shaped.mjs';
const [browser, policy] = [process.argv[2], process.argv[3]]; // local | naive | naive-ts | playout
const { s: srv, url } = await serve();
const l = await launch(browser, ['--headless=new', '--remote-debugging-port=0', `--user-data-dir=${ROOT}/ud-sees-${browser}`, '--no-first-run', 'about:blank'], envFor(browser));
const c = await new Cdp(l.ws).open();
const p = await c.newPage();
await p.s('Page.enable'); await p.s('Runtime.enable');
await p.s('Emulation.setDeviceMetricsOverride', { width: 800, height: 600, deviceScaleFactor: 1, mobile: false });
await p.s('Page.navigate', { url }); await sleep(1000);
const E = x => p.s('Runtime.evaluate', { expression: x, returnByValue: true }).then(r => r.result.value);
await E('__ev.length=0');
const epoch0 = Date.now() / 1000 - performance.now() / 1000; // perf→epoch seconds
const dispatch = (x, y, capT) => p.s('Input.dispatchMouseEvent', { type: 'mouseMoved', x, y, ...(policy === 'naive-ts' ? { timestamp: epoch0 + capT / 1000 } : {}) });
const N = 480, PERIOD = 1000 / 60;
const pos = i => ({ x: 100 + 300 + 250 * Math.cos(i / 40), y: 300 + 200 * Math.sin(i / 40) });
const stalls = [[1500, 200], [3000, 500], [4500, 1000], [6000, 2000]];
let dropped = 0;
if (policy === 'local') {
  const t0 = performance.now();
  for (let i = 0; i < N; i++) { while (performance.now() < t0 + i * PERIOD) await sleep(1); const q = pos(i); dispatch(q.x, q.y, performance.now()); }
} else {
  const link = await shapedPair(MOBILE);
  // daemon
  let offset = null; const PLAYOUT = 40; const queue = []; let running = true;
  framer(link.b, (kind, pl) => {
    const smp = JSON.parse(pl); const now = performance.now();
    if (policy !== 'playout') { dispatch(smp.x, smp.y, smp.t); return; }
    if (offset === null) offset = now - smp.t + PLAYOUT;
    queue.push(smp);
  });
  if (policy === 'playout') (async () => {
    while (running) {
      const now = performance.now();
      // stale: a sample whose slot has passed by more than one period is dropped unless it is the newest
      while (queue.length > 1 && queue[0].t + offset < now - PERIOD) { queue.shift(); dropped++; }
      if (queue.length && queue[0].t + offset <= now) { const s = queue.shift(); dispatch(s.x, s.y, s.t); }
      await sleep(1);
    }
  })();
  const send = framer(link.a, () => {});
  const t0 = performance.now(); let si = 0;
  for (let i = 0; i < N; i++) {
    while (performance.now() < t0 + i * PERIOD) await sleep(1);
    if (si < stalls.length && performance.now() - t0 >= stalls[si][0]) { link.stall(stalls[si][1]); si++; }
    const q = pos(i); send(1, Buffer.from(JSON.stringify({ ...q, t: performance.now() })));
  }
  await sleep(2500); running = false; link.close();
}
await sleep(500);
const ev = JSON.parse(await E(`JSON.stringify(__ev.filter(e=>e.t==='pointermove'))`)).map(e => process.env.BY_NOW ? { ...e, ts: e.now } : e);
const iv = ev.slice(1).map((e, i) => e.ts - ev[i].ts);
const sorted = [...iv].sort((a, b) => a - b); const q = f => Math.round(sorted[Math.floor(f * (sorted.length - 1))] * 10) / 10;
// bursts: windows of 50 ms holding more than 4 events
let bursts = 0; for (let i = 0; i + 4 < ev.length; i++) if (ev[i + 4].ts - ev[i].ts < 50) { bursts++; i += 4; }
const co = ev.map(e => e.co); const multi = co.filter(x => x > 1);
console.log(JSON.stringify({ browser, policy, pointermoves: ev.length, sent: N, dropped, intervalMs: { min: q(0), p10: q(0.1), p50: q(0.5), p90: q(0.9), max: q(1) }, under4ms: iv.filter(x => x < 4).length, bursts50ms: bursts, coalescedMax: Math.max(...co), eventsWithCoalesced: multi.length, trusted: ev.every(e => e.tr) }));
c.close(); srv.close(); process.exit(0);
