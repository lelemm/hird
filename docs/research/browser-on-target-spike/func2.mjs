import { launch, kill, Cdp, envFor, ROOT, sleep } from './cdp.mjs';
import { serve } from './page.mjs';
const browser = process.argv[2];
const { s, url } = await serve();
const l = await launch(browser, ['--headless=new', '--remote-debugging-port=0', `--user-data-dir=${ROOT}/ud-${browser}-func`, '--no-first-run', 'about:blank'], envFor(browser));
const c = await new Cdp(l.ws).open();
const p = await c.newPage();
const ev = [];
c.on(m => { if (m.sessionId === p.sessionId) ev.push(m); });
await p.s('Page.enable'); await p.s('Runtime.enable');
await p.s('Runtime.addBinding', { name: '__focus' });
await p.s('Emulation.setDeviceMetricsOverride', { width: 412, height: 915, deviceScaleFactor: 2.625, mobile: true });
await p.s('Emulation.setTouchEmulationEnabled', { enabled: true, maxTouchPoints: 5 });
await p.s('Page.navigate', { url }); await sleep(800);
const E = x => p.s('Runtime.evaluate', { expression: x, returnByValue: true }).then(r => r.result.value);
console.log('touch?', await E(`JSON.stringify({mtp:navigator.maxTouchPoints, ontouch:'ontouchstart' in window, coarse:matchMedia('(pointer:coarse)').matches, w:innerWidth, dpr:devicePixelRatio, wd:navigator.webdriver, ua:navigator.userAgent, uad:navigator.userAgentData?.brands?.map(b=>b.brand).join('|')})`));
// screencast with ack: count frames without ack vs with
let frames = [];
c.on(m => { if (m.method === 'Page.screencastFrame' && m.sessionId === p.sessionId) frames.push({ t: Date.now(), n: m.params.data.length, sid: m.params.sessionId, md: m.params.metadata }); });
await p.s('Page.startScreencast', { format: 'jpeg', quality: 60, maxWidth: 412 * 2, maxHeight: 915 * 2 });
// scroll without acking: animate scroll
const scrollA = E(`(async()=>{for(let i=0;i<60;i++){scrollBy(0,20);await new Promise(r=>requestAnimationFrame(r))}})()`);
await sleep(1500);
console.log('frames without ack in 1.5s while scrolling:', frames.length);
const f0 = frames.length;
// ack each
let acked = 0; const ack = setInterval(() => { for (const f of frames.slice(f0 + acked)) { p.s('Page.screencastFrameAck', { sessionId: f.sid }); acked++; } }, 5);
await p.s('Page.screencastFrameAck', { sessionId: frames[frames.length - 1].sid });
await E(`(async()=>{for(let i=0;i<60;i++){scrollBy(0,20);await new Promise(r=>requestAnimationFrame(r))}})()`);
await sleep(500);
clearInterval(ack);
console.log('frames with prompt ack during 60-rAF scroll:', frames.length - f0, 'avg bytes(b64)', Math.round(frames.slice(f0).reduce((a, f) => a + f.n, 0) / Math.max(1, frames.length - f0)), 'meta sample', JSON.stringify(frames[frames.length - 1]?.md));
await p.s('Page.stopScreencast');
// maxFramesInFlight
frames = []; await p.s('Page.startScreencast', { format: 'jpeg', quality: 60, maxFramesInFlight: 3 });
E(`(async()=>{for(let i=0;i<60;i++){scrollBy(0,-20);await new Promise(r=>requestAnimationFrame(r))}})()`); await sleep(1500);
console.log('maxFramesInFlight=3, no ack, frames:', frames.length);
await p.s('Page.stopScreencast');
frames = []; await p.s('Page.startScreencast', { format: 'jpeg', quality: 60, maxFramesInFlight: 1 });
E(`(async()=>{for(let i=0;i<60;i++){scrollBy(0,20);await new Promise(r=>requestAnimationFrame(r))}})()`); await sleep(1500);
console.log('maxFramesInFlight=1, no ack, frames:', frames.length);
await p.s('Page.screencastFrameAck', { sessionId: frames.at(-1).sid }); await sleep(300); console.log('after one ack:', frames.length);
await p.s('Page.stopScreencast');
// fast flick
await E('scrollTo(0,0)');
await p.s('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [{ x: 200, y: 800 }] });
for (let i = 1; i <= 8; i++) { await p.s('Input.dispatchTouchEvent', { type: 'touchMove', touchPoints: [{ x: 200, y: 800 - i * 60 }] }); await sleep(8); }
await p.s('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] });
await sleep(50); const fa = await E('scrollY'); await sleep(2000); console.log('fast flick 480px in ~70ms: scrollY at end', fa, 'after 2s', await E('scrollY'));
// touch scroll (drag) via dispatchTouchEvent
await E('scrollTo(0,0);__ev.length=0');
const y0 = 700;
await p.s('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [{ x: 200, y: y0 }] });
for (let i = 1; i <= 20; i++) { await p.s('Input.dispatchTouchEvent', { type: 'touchMove', touchPoints: [{ x: 200, y: y0 - i * 20 }] }); await sleep(16); }
await p.s('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] });
await sleep(100); const sy1 = await E('scrollY'); await sleep(1500); const sy2 = await E('scrollY');
console.log('touch drag 400px (fast end): scrollY right after', sy1, 'after 1.5s', sy2, '(fling if grew)', 'events', await E(`JSON.stringify(Object.entries(__ev.reduce((a,e)=>(a[e.t]=(a[e.t]||0)+1,a),{})))`));
// synthesizeScrollGesture fling-ish
await E('scrollTo(0,0)');
await p.s('Input.synthesizeScrollGesture', { x: 200, y: 600, yDistance: -600, speed: 3000, gestureSourceType: 'touch' }).catch(e=>console.log('ssg err',e.message));
await sleep(300); console.log('synthesizeScrollGesture touch -600 → scrollY', await E('scrollY'));
// pinch via two touch points
await E('scrollTo(0,0)');
const vv = () => E('JSON.stringify({s:visualViewport.scale})');
console.log('before pinch', await vv());
await p.s('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [{ x: 150, y: 400, id: 0 }, { x: 250, y: 400, id: 1 }] });
for (let i = 1; i <= 15; i++) { await p.s('Input.dispatchTouchEvent', { type: 'touchMove', touchPoints: [{ x: 150 - i * 6, y: 400, id: 0 }, { x: 250 + i * 6, y: 400, id: 1 }] }); await sleep(16); }
await p.s('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] }); await sleep(400);
console.log('after 2-finger dispatchTouchEvent pinch', await vv());
await p.s('Emulation.setPageScaleFactor',{pageScaleFactor:1}).catch(e=>console.log('setPageScaleFactor',e.message)); await p.s('Page.reload'); await sleep(800); console.log('reset', await vv());
await p.s('Input.synthesizePinchGesture', { x: 200, y: 400, scaleFactor: 2, gestureSourceType: 'touch' }).catch(e=>console.log('synthPinch err',e.message)); await sleep(300);
console.log('after synthesizePinchGesture x2', await vv());
// focus reporting via binding
ev.length = 0;
await p.s('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [{ x: 50, y: 10 }] }); await p.s('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] });
await sleep(300);
console.log('focus binding calls after tapping input:', ev.filter(m => m.method === 'Runtime.bindingCalled').map(m => m.params.payload).join(' '));
await p.s('Input.insertText', { text: 'olá' }); await p.s('Input.imeSetComposition', { text: 'ção', selectionStart: 3, selectionEnd: 3 }); await p.s('Input.insertText', { text: 'ção' });
console.log('input value', await E('inp.value'));
c.close(); kill(l); s.close();
