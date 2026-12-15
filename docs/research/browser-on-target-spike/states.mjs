// Drives window states while watch.mjs logs. argv: ws, windowId, targetId(of cast tab), wm(hypr|none)
import { Cdp, sleep } from './cdp.mjs';
import { execSync } from 'node:child_process';
const [ws, windowId, castTarget, wm] = [process.argv[2], +process.argv[3], process.argv[4], process.argv[5]];
const c = await new Cdp(ws).open();
const say = x => console.log(new Date().toISOString().slice(11, 19), '>>', x);
const hy = lua => { try { return execSync(`hyprctl dispatch '${lua}'`).toString().trim(); } catch (e) { return 'ERR ' + e.message; } };
const addr = () => JSON.parse(execSync('hyprctl clients -j')).filter(x => /chrome|edge/i.test(x.class) && x.workspace.name !== undefined).map(x => [x.address, x.workspace.name, x.title.slice(0, 30)]);
await sleep(4000);
say('minimize via Browser.setWindowBounds'); console.log(await c.send('Browser.setWindowBounds', { windowId, bounds: { windowState: 'minimized' } }).then(() => 'ok', e => e.message));
await sleep(5000);
say('restore'); await c.send('Browser.setWindowBounds', { windowId, bounds: { windowState: 'normal' } }).catch(e => console.log(e.message));
await sleep(4000);
if (wm === 'hypr') {
  const a = addr(); console.log(JSON.stringify(a));
  const w = a[0][0];
  say('move window to hidden special workspace: ' + hy(`hl.dsp.window.move({ workspace = "special:hspike", window = "address:${w}" })`)); console.log(JSON.stringify(addr()), 'active=', JSON.parse(execSync('hyprctl activewindow -j')).class);
  await sleep(6000);
  say('move back to workspace 2: ' + hy(`hl.dsp.window.move({ workspace = "2", window = "address:${w}" })`)); console.log(JSON.stringify(addr()));
  await sleep(4000);
}
say('cover: second window, fullscreen');
const { targetId: t2 } = await c.send('Target.createTarget', { url: 'about:blank', newWindow: true });
await sleep(1000);
const { windowId: w2 } = await c.send('Browser.getWindowForTarget', { targetId: t2 });
console.log(await c.send('Browser.setWindowBounds', { windowId: w2, bounds: { windowState: 'fullscreen' } }).then(() => 'ok', e => e.message));
if (wm === 'hypr') console.log(JSON.stringify(JSON.parse(execSync('hyprctl clients -j')).filter(x => /chrome/i.test(x.class)).map(x => [x.workspace.name, x.fullscreen, x.at, x.size])));
await sleep(6000);
say('uncover'); await c.send('Target.closeTarget', { targetId: t2 });
await sleep(4000);
say('another tab of the same window in front');
const { targetId: t3 } = await c.send('Target.createTarget', { url: 'about:blank' });
await c.send('Target.activateTarget', { targetId: t3 });
await sleep(5000);
say('cast tab back in front'); await c.send('Target.activateTarget', { targetId: castTarget }); await c.send('Target.closeTarget', { targetId: t3 });
await sleep(3000); say('end'); process.exit(0);
