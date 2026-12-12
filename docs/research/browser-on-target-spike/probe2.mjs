// Item 2: what the installed browsers' DevTools protocol offers.
import { launch, kill, Cdp, envFor, ROOT } from './cdp.mjs';
const browser = process.argv[2];
const l = await launch(browser, ['--headless=new', '--remote-debugging-port=0', `--user-data-dir=${ROOT}/ud-${browser}-probe`, '--no-first-run', 'about:blank'], envFor(browser));
if (!l.ws) { console.log('no ws', l.log()); process.exit(1); }
const c = await new Cdp(l.ws).open();
const ver = await c.send('Browser.getVersion');
console.log(JSON.stringify(ver));
const port = new URL(l.ws).port;
const proto = await (await fetch(`http://127.0.0.1:${port}/json/protocol`)).json();
const want = { Page: ['startScreencast', 'screencastFrameAck', 'stopScreencast', 'screencastFrame', 'screencastVisibilityChanged', 'captureScreenshot'],
  Input: ['dispatchTouchEvent', 'dispatchMouseEvent', 'synthesizeScrollGesture', 'synthesizePinchGesture', 'emulateTouchFromMouseEvent', 'insertText', 'imeSetComposition', 'dispatchKeyEvent', 'cancelDragging'],
  Emulation: ['setDeviceMetricsOverride', 'setTouchEmulationEnabled', 'setEmitTouchEventsForMouse', 'setFocusEmulationEnabled', 'setUserAgentOverride'],
  DOM: ['focus'], Overlay: [], Browser: ['setWindowBounds', 'getWindowForTarget'], HeadlessExperimental: ['beginFrame'] };
for (const [dom, names] of Object.entries(want)) {
  const d = proto.domains.find(x => x.domain === dom);
  if (!d) { console.log(dom, 'MISSING DOMAIN'); continue; }
  const all = [...(d.commands || []).map(x => x.name + (x.experimental ? '*' : '') + (x.deprecated ? '(dep)' : '')), ...(d.events || []).map(x => 'ev:' + x.name + (x.experimental ? '*' : ''))];
  for (const n of names) console.log(dom + '.' + n, all.find(a => a.replace(/^ev:/, '').replace(/[*]|\(dep\)/g, '') === n) || 'MISSING');
}
const sc = proto.domains.find(x => x.domain === 'Page').commands.find(x => x.name === 'startScreencast');
console.log('startScreencast params', sc.parameters.map(p => p.name + ':' + (p.type || p.$ref) + (p.enum ? '[' + p.enum + ']' : '')).join(', '));
const te = proto.domains.find(x => x.domain === 'Input').commands.find(x => x.name === 'dispatchTouchEvent');
console.log('dispatchTouchEvent params', te.parameters.map(p => p.name + (p.enum ? '[' + p.enum + ']' : '')).join(', '));
const sf = proto.domains.find(x => x.domain === 'Page').types.find(x => x.id === 'ScreencastFrameMetadata');
console.log('ScreencastFrameMetadata', sf.properties.map(p => p.name).join(', '));
c.close(); kill(l);
