// Runs as the test user inside its interactive console session (scheduled task /IT). Writes JSON lines to C:\spike\out.
import http from 'node:http';
import fs from 'node:fs';
import { execSync, exec } from 'node:child_process';
import { launch, kill, listeners, page, sleep, BIN } from './lib.mjs';
const OUT = 'C:\\spike\\out\\'; const phase = process.argv[2];
const log = (f, o) => { fs.appendFileSync(OUT + f, JSON.stringify(o) + '\n'); };
const img = b => b === 'chrome' ? 'chrome.exe' : 'msedge.exe';
const killAll = () => { for (const i of ['chrome.exe', 'msedge.exe']) try { execSync(`taskkill /F /T /IM ${i}`, { stdio: 'ignore' }); } catch {} };
log('sess.jsonl', { start: new Date().toISOString(), phase, session: (() => { try { return execSync('query session').toString(); } catch (e) { return e.stdout.toString(); } })().split('\n').filter(l => l.startsWith('>')).join(' ').trim(), edgeProcsBefore: execSync('tasklist /FI "IMAGENAME eq msedge.exe" /FO CSV /NH').toString().split('\n').filter(l => l.includes('msedge')).length });
const ANIM = '<body style=margin:0><div id=d style="font:80px sans-serif">0</div><script>let n=0;window.__raf=0;window.__t=0;setInterval(()=>__t++,100);(function f(){n++;__raf++;d.textContent=n;d.style.background="hsl("+(n%360)+",60%,70%)";requestAnimationFrame(f)})()</script>';
async function animPage(c) { const p = await page(c); const { frameTree } = await p.s('Page.getFrameTree'); await p.s('Page.setDocumentContent', { frameId: frameTree.frame.id, html: ANIM }); return p; }
function meter(c, p, label, file) {
  let frames = 0; let last = { f: 0, raf: 0, t: 0 };
  c.on(m => { if (m.method === 'Page.screencastFrame' && m.sessionId === p.sessionId) { frames++; p.s('Page.screencastFrameAck', { sessionId: m.params.sessionId }).catch(() => {}); } if (m.method === 'Page.screencastVisibilityChanged') log(file, { label, at: new Date().toISOString().slice(11, 19), screencastVisible: m.params.visible }); });
  const iv = setInterval(async () => {
    try { const v = JSON.parse(await Promise.race([p.E('JSON.stringify([__raf,__t,document.visibilityState,document.hasFocus()])'), sleep(900).then(() => '[null,null,"no-reply",null]')]));
      log(file, { label, at: new Date().toISOString().slice(11, 19), fps: frames - last.f, raf: v[0] == null ? null : v[0] - last.raf, timer10: v[1] == null ? null : v[1] - last.t, vis: v[2], focus: v[3] }); last = { f: frames, raf: v[0] ?? last.raf, t: v[1] ?? last.t };
    } catch (e) { log(file, { label, err: e.message }); }
  }, 1000);
  return { start: () => p.s('Page.startScreencast', { format: 'jpeg', quality: 50, maxFramesInFlight: 1 }), stop: () => clearInterval(iv) };
}
const mark = (file, what) => log(file, { at: new Date().toISOString().slice(11, 19), mark: what });

if (phase === 'fp') { // item 6, every launch mode
  const results = [];
  const fpPage = `<!doctype html><script>(async()=>{const c=document.createElement('canvas').getContext('webgl');const d=c&&c.getExtension('WEBGL_debug_renderer_info');const r={mode:location.hash.slice(1),ua:navigator.userAgent,brands:(navigator.userAgentData?.brands||[]).map(b=>b.brand).join('|'),webdriver:navigator.webdriver,plugins:navigator.plugins.length,screen:screen.width+'x'+screen.height,webgl:d?c.getParameter(d.UNMASKED_RENDERER_WEBGL):'none',vis:document.visibilityState,hasFocus:document.hasFocus()};fetch('/r',{method:'POST',body:JSON.stringify(r)})})()</script>`;
  const srv = http.createServer((q, s) => { if (q.method === 'POST') { let b = ''; q.on('data', d => b += d); q.on('end', () => { results.push(JSON.parse(b)); s.end(); }); } else { s.writeHead(200, { 'content-type': 'text/html' }); s.end(fpPage); } });
  await new Promise(r => srv.listen(0, '127.0.0.1', r));
  for (const b of ['chrome', 'edge']) for (const [mode, o, hl] of [['window', {}, false], ['window+port', { port: true }, false], ['window+pipe', { pipe: true }, false], ['headless', {}, true], ['headless+port', { port: true }, true], ['headless+pipe', { pipe: true }, true]]) {
    const n = results.length;
    const c = await launch(b, [...(hl ? ['--headless=new'] : []), `--user-data-dir=C:\\spike\\out\\ud-fp-${b}-${mode.replace('+', '-')}`, '--no-first-run', '--no-default-browser-check', `http://127.0.0.1:${srv.address().port}/#${b}:${mode}`], o);
    for (let i = 0; i < 60 && results.length === n; i++) await sleep(250);
    if (results.length === n) results.push({ mode: b + ':' + mode, noReport: true });
    kill(c); killAll(); await sleep(800);
  }
  for (const r of results) log('fp.jsonl', r);
  srv.close();
}
if (phase === 'profiles') { // item 4
  const lad = process.env.LOCALAPPDATA;
  const def = { chrome: lad + '\\Google\\Chrome\\User Data', edge: lad + '\\Microsoft\\Edge\\User Data' };
  for (const b of ['chrome', 'edge']) {
    const probe = async (label, args, opts = {}) => {
      const c = await launch(b, [...args, '--enable-logging=stderr', '--v=0', '--no-first-run', '--no-default-browser-check', 'about:blank'], {});
      await sleep(opts.wait || 7000);
      const lines = c.log().split('\n').filter(l => /DevTools|debug|non-default|existing browser|ProcessSingleton|SingletonLock|lock file/i.test(l)).map(l => l.trim().slice(0, 200));
      const r = { browser: b, label, exited: c.proc.exitCode, listeners: listeners(c.proc.pid, img(b)), lines: lines.slice(0, 4) };
      log('profiles.jsonl', r); return c;
    };
    killAll(); await sleep(1000);
    let c = await probe('window, no --user-data-dir (default folder), port', ['--remote-debugging-port=0']); killAll(); await sleep(1500);
    c = await probe('window, --user-data-dir = default path, port', ['--remote-debugging-port=0', `--user-data-dir=${def[b]}`]); killAll(); await sleep(1500);
    c = await probe('window, --user-data-dir = other folder, port', ['--remote-debugging-port=0', `--user-data-dir=C:\\spike\\out\\ud-prof-${b}`]); killAll(); await sleep(1500);
    const D = `C:\\spike\\out\\ud-open-${b}`;
    const first = await probe('open profile D in a window, no DevTools', [`--user-data-dir=${D}`]);
    await probe('second launch on open D with a port', ['--remote-debugging-port=0', `--user-data-dir=${D}`]);
    await probe('headless launch on open D with a port', ['--headless=new', '--remote-debugging-port=0', `--user-data-dir=${D}`]);
    killAll(); await sleep(1500);
  }
}

if (phase === 'profiles-edge') {
  const lad = process.env.LOCALAPPDATA; const def = lad + '\\Microsoft\\Edge\\User Data';
  const probe = async (label, udd, args) => {
    const port = udd ? udd + '\\DevToolsActivePort' : def + '\\DevToolsActivePort';
    try { fs.unlinkSync(port); } catch {}
    const c = await launch('edge', [...args, '--enable-logging=stderr', '--v=0', '--no-first-run', '--no-default-browser-check', ...(udd ? [`--user-data-dir=${udd}`] : []), 'about:blank'], {});
    let seen = false; for (let i = 0; i < 100 && !seen; i++) { await sleep(250); seen = fs.existsSync(port); }
    await sleep(2000);
    const lines = c.log().split('\n').filter(l => /DevTools|debug|non-default|existing browser|ProcessSingleton|lock/i.test(l)).map(l => l.trim().slice(0, 200));
    log('profiles.jsonl', { browser: 'edge', label, exited: c.proc.exitCode, devToolsActivePort: seen, listeners: listeners(c.proc.pid, 'msedge.exe'), lines: lines.slice(0, 4) });
  };
  killAll(); await sleep(1500);
  await probe('window, no --user-data-dir (default folder), port', null, ['--remote-debugging-port=0']); killAll(); await sleep(2000);
  await probe('window, --user-data-dir = default path, port', def, ['--remote-debugging-port=0']); killAll(); await sleep(2000);
  await probe('window, --user-data-dir = other folder, port', 'C:\\spike\\out\\ud-prof2-edge', ['--remote-debugging-port=0']); killAll(); await sleep(2000);
  const D = 'C:\\spike\\out\\ud-open2-edge';
  await probe('open profile D in a window, no DevTools', D, []);
  await probe('second launch on open D with a port', D, ['--remote-debugging-port=0']);
  await probe('headless launch on open D with a port', D, ['--headless=new', '--remote-debugging-port=0']);
  killAll();
}
if (phase === 'states') { // item 5: minimize, cover, background tab; without and with the switches
  const FLAGS = ['--disable-backgrounding-occluded-windows', '--disable-renderer-backgrounding', '--disable-background-timer-throttling'];
  for (const b of ['chrome', 'edge']) for (const flags of [[], FLAGS]) {
    const label = b + (flags.length ? '+flags' : '');
    killAll(); await sleep(1000);
    const c = await launch(b, ['--no-first-run', '--no-default-browser-check', `--user-data-dir=C:\\spike\\out\\ud-st-${label}`, ...flags, 'about:blank'], { pipe: true });
    await c.send('Browser.getVersion');
    const p = await animPage(c); await sleep(500);
    const { windowId } = await c.send('Browser.getWindowForTarget', { targetId: p.targetId });
    await c.send('Browser.setWindowBounds', { windowId, bounds: { windowState: 'normal' } }); await c.send('Browser.setWindowBounds', { windowId, bounds: { left: 50, top: 50, width: 800, height: 600 } });
    await c.send('Target.activateTarget', { targetId: p.targetId });
    const m = meter(c, p, label, 'states.jsonl'); await m.start();
    await sleep(5000); mark('states.jsonl', label + ' minimize');
    await c.send('Browser.setWindowBounds', { windowId, bounds: { windowState: 'minimized' } }); await sleep(6000);
    mark('states.jsonl', label + ' restore'); await c.send('Browser.setWindowBounds', { windowId, bounds: { windowState: 'normal' } }); await sleep(4000);
    mark('states.jsonl', label + ' cover (second window, maximized over it)');
    const { targetId: t2 } = await c.send('Target.createTarget', { url: 'about:blank', newWindow: true }); await sleep(800);
    const { windowId: w2 } = await c.send('Browser.getWindowForTarget', { targetId: t2 });
    await c.send('Browser.setWindowBounds', { windowId: w2, bounds: { windowState: 'maximized' } }); await sleep(6000);
    mark('states.jsonl', label + ' uncover'); await c.send('Target.closeTarget', { targetId: t2 }); await sleep(4000);
    mark('states.jsonl', label + ' another tab in front');
    const { targetId: t3 } = await c.send('Target.createTarget', { url: 'about:blank' }); await c.send('Target.activateTarget', { targetId: t3 }); await sleep(5000);
    mark('states.jsonl', label + ' cast tab in front'); await c.send('Target.activateTarget', { targetId: p.targetId }); await c.send('Target.closeTarget', { targetId: t3 }); await sleep(3000);
    m.stop(); kill(c); killAll(); await sleep(1000);
  }
}
if (phase === 'lock') { // item 5: lock, then disconnect, three browsers side by side
  const FLAGS = ['--disable-backgrounding-occluded-windows', '--disable-renderer-backgrounding', '--disable-background-timer-throttling'];
  killAll(); await sleep(1000);
  const runs = [];
  let x = 0;
  for (const [b, flags] of [['chrome', []], ['chrome', FLAGS], ['edge', []], ['edge', FLAGS]]) {
    const label = b + (flags.length ? '+flags' : '');
    const c = await launch(b, ['--no-first-run', '--no-default-browser-check', `--user-data-dir=C:\\spike\\out\\ud-lk-${label}`, ...flags, 'about:blank'], { pipe: true });
    await c.send('Browser.getVersion'); const p = await animPage(c); await sleep(500);
    const { windowId } = await c.send('Browser.getWindowForTarget', { targetId: p.targetId });
    await c.send('Browser.setWindowBounds', { windowId, bounds: { windowState: 'normal' } }); await c.send('Browser.setWindowBounds', { windowId, bounds: { left: x, top: 0, width: 250, height: 400 } }); x += 260;
    const m = meter(c, p, label, 'lock.jsonl'); await m.start(); runs.push({ c, m });
  }
  await sleep(6000); mark('lock.jsonl', 'lock workstation');
  exec('rundll32.exe user32.dll,LockWorkStation'); await sleep(12000);
  mark('lock.jsonl', 'disconnect own session (tsdiscon)'); exec('tsdiscon'); await sleep(12000);
  mark('lock.jsonl', 'end'); for (const r of runs) { r.m.stop(); kill(r.c); } killAll();
}
log('sess.jsonl', { end: new Date().toISOString(), phase });
process.exit(0);
