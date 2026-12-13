import { launch, Cdp, envFor, ROOT, sleep } from './cdp.mjs';
import { serve } from './page.mjs';
const { s, url } = await serve();
const l = await launch('chrome', ['--headless=new', '--remote-debugging-port=0', `--user-data-dir=${ROOT}/ud-extra`, '--no-first-run', 'about:blank'], envFor('chrome'));
const c = await new Cdp(l.ws).open(); const p = await c.newPage();
await p.s('Page.enable'); await p.s('Runtime.enable');
await p.s('Emulation.setDeviceMetricsOverride', { width: 412, height: 915, deviceScaleFactor: 2.625, mobile: true });
// isolated-world focus reporting
const { frameTree } = await p.s('Page.getFrameTree');
await p.s('Runtime.addBinding', { name: '__hirdFocus', executionContextName: 'hird' });
await p.s('Page.addScriptToEvaluateOnNewDocument', { source: `document.addEventListener('focusin',e=>__hirdFocus(e.target.tagName),true)`, worldName: 'hird' });
const got = []; c.on(m => { if (m.method === 'Runtime.bindingCalled') got.push(m.params.name + ':' + m.params.payload); });
await p.s('Page.navigate', { url }); await sleep(800);
const E = x => p.s('Runtime.evaluate', { expression: x, returnByValue: true }).then(r => r.result.value);
console.log('main world sees binding?', await E(`typeof window.__hirdFocus`), '| main world sees addScript listener? n/a');
await p.s('Input.dispatchMouseEvent', { type: 'mousePressed', x: 40, y: 35, button: 'left', clickCount: 1 });
await p.s('Input.dispatchMouseEvent', { type: 'mouseReleased', x: 40, y: 35, button: 'left', clickCount: 1 }); await sleep(300);
console.log('isolated-world focus report:', got.join(' '));
// frame size: screencast vs screenshot with dsf 2.625
const dims = b64 => { const b = Buffer.from(b64, 'base64'); if (b[0] === 0x89) return [b.readUInt32BE(16), b.readUInt32BE(20)]; let i = 2; while (i < b.length) { if (b[i] === 0xFF && (b[i + 1] === 0xC0 || b[i + 1] === 0xC2)) return [b.readUInt16BE(i + 7), b.readUInt16BE(i + 5)]; i += 2 + b.readUInt16BE(i + 2); } };
const shot = await p.s('Page.captureScreenshot', { format: 'jpeg', quality: 60 });
console.log('captureScreenshot dims', dims(shot.data), 'bytes', Buffer.from(shot.data, 'base64').length);
let fr; c.on(m => { if (m.method === 'Page.screencastFrame' && !fr) fr = m.params; });
await p.s('Page.startScreencast', { format: 'jpeg', quality: 60, maxWidth: 2000, maxHeight: 3000, maxFramesInFlight: 1 });
await E('scrollBy(0,5)'); await sleep(500);
console.log('screencast dims', dims(fr.data), 'bytes', Buffer.from(fr.data, 'base64').length);
process.exit(0);
