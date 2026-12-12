// Item 1 (what the user sees) and item 5 on Linux/Wayland: windowed Edge, ordinary profile, extension only.
import fs from 'node:fs';
import { execSync } from 'node:child_process';
import { start, sleep } from './wsd.mjs';
import { pairing } from './run.mjs';
const EXT = 'chrome-extension://' + fs.readFileSync('/tmp/bext/extid', 'utf8').trim();
const secret = 'spike-' + Math.random().toString(36).slice(2);
const d = await start({ secret, allowedOrigin: EXT }); pairing('/tmp/bext/extws', d.port, secret);
const home = '/tmp/bext/home-w'; fs.mkdirSync(home, { recursive: true });
const L = [];
const say = (...a) => { const s = new Date().toISOString().slice(11, 19) + ' ' + a.join(' '); L.push(s); console.log(s); };
execSync(`/tmp/bext/hlaunch.sh /tmp/bext/w/edge.log ${home} /usr/bin/microsoft-edge-stable --user-data-dir=${home}/edge --load-extension=/tmp/bext/extws --no-first-run --no-default-browser-check about:blank`);
const c = await d.next(40000); say('hello', c.hello.brands.split(' | ').pop());
const tabs = await c.cmd('tabs'); const win = tabs[0].windowId;
const { tabId } = await c.cmd('open', { url: 'data:text/html,' + encodeURIComponent('<body style=margin:0><div id=d style="font:80px sans-serif">0</div><script>let n=0;window.__raf=0;window.__t=0;setInterval(()=>__t++,100);(function f(){n++;__raf++;d.textContent=n;d.style.background="hsl("+(n%360)+",60%,70%)";requestAnimationFrame(f)})()</script>'), windowId: win });
await sleep(1500);
execSync('grim -o SPIKE /tmp/bext/w/before-attach.png');
await c.cmd('attach', { tabId }); await sleep(2500);
execSync('grim -o SPIKE /tmp/bext/w/attached.png');
say('screenshots taken');
let frames = 0; c.on(m => { if (m.method === 'Page.screencastFrame' && m.tabId === tabId) { frames++; c.cdp(tabId, 'Page.screencastFrameAck', { sessionId: m.params.sessionId }).catch(() => {}); } if (m.method === 'Page.screencastVisibilityChanged') say('screencastVisibilityChanged', JSON.stringify(m.params)); if (m.type === 'detached') say('DETACHED', m.reason); });
await c.cdp(tabId, 'Page.enable'); await c.cdp(tabId, 'Page.startScreencast', { format: 'jpeg', quality: 50, maxFramesInFlight: 1 });
let last = { f: 0, raf: 0, t: 0 }; let busy = false;
const iv = setInterval(async () => { if (busy) return; busy = true; try { const v = JSON.parse(await Promise.race([c.cmd('eval', { tabId, expr: 'JSON.stringify([__raf,__t,document.visibilityState])' }), sleep(900).then(() => '[null,null,"no-reply"]')])); say(`fps=${frames - last.f} rAF=${v[0] == null ? '-' : v[0] - last.raf} t10=${v[1] == null ? '-' : v[1] - last.t} vis=${v[2]}`); last = { f: frames, raf: v[0] ?? last.raf, t: v[1] ?? last.t }; } catch (e) { say('meter err', e.message); } busy = false; }, 1000);
await sleep(5000);
say('>> minimize (chrome.windows.update)'); await c.cmd('updateWindow', { windowId: win, props: { state: 'minimized' } }); await sleep(2000);
try { const cv = await c.cmd('captureVisible', { windowId: win }); say('captureVisibleTab while minimized:', cv.bytes, 'B'); } catch (e) { say('captureVisibleTab while minimized: FAIL', e.message); }
await sleep(4000);
say('>> restore'); await c.cmd('updateWindow', { windowId: win, props: { state: 'normal' } }); await sleep(4000);
say('>> cover: another browser on the same workspace, fullscreen');
execSync(`/tmp/bext/hlaunch.sh /tmp/bext/w/cover.log ${home} /usr/bin/google-chrome-stable --user-data-dir=${home}/cover --remote-debugging-port=0 --no-first-run --no-default-browser-check about:blank`);
let ws2 = null; for (let i = 0; i < 40 && !ws2; i++) { await sleep(250); try { ws2 = fs.readFileSync('/tmp/bext/w/cover.log', 'utf8').match(/ws:\/\/\S+/)?.[0]; } catch {} }
const cw = new WebSocket(ws2); await new Promise(r => cw.onopen = r); let cid = 0; const csend = (method, params = {}) => new Promise(r => { const id = ++cid; cw.addEventListener('message', function h(e) { const m = JSON.parse(e.data); if (m.id === id) { cw.removeEventListener('message', h); r(m.result); } }); cw.send(JSON.stringify({ id, method, params })); });
const tg = (await csend('Target.getTargets')).targetInfos.find(x => x.type === 'page'); const { windowId } = await csend('Browser.getWindowForTarget', { targetId: tg.targetId }); await csend('Browser.setWindowBounds', { windowId, bounds: { windowState: 'fullscreen' } });
await sleep(2500); say('clients', execSync(`hyprctl clients -j`).toString().length > 0 ? JSON.stringify(JSON.parse(execSync('hyprctl clients -j')).filter(x => /chrome|edge/.test(x.class)).map(x => [x.class, x.workspace.name, x.fullscreen])) : '');
try { const cv = await c.cmd('captureVisible', { windowId: win }); say('captureVisibleTab while covered:', cv.bytes, 'B'); } catch (e) { say('captureVisibleTab while covered: FAIL', e.message); }
await sleep(3500);
say('>> uncover'); execSync(`pkill -f -- '--user-data-dir=${home}/cover' || true`); await sleep(4000);
say('>> another tab in front'); const t2 = await c.cmd('open', { url: 'about:blank', windowId: win }); await sleep(5000);
say('>> cast tab in front'); await c.cmd('activate', { tabId }); await sleep(3000);
clearInterval(iv);
fs.writeFileSync('/tmp/bext/w/w1.log', L.join('\n'));
execSync(`pkill -f -- '--user-data-dir=${home}/' || true`); process.exit(0);
