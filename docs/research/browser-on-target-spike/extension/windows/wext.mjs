// Windows: Edge with the WebSocket extension, ordinary profile, no debugging flags; functional check, then policies.
import fs from 'node:fs';
import { spawn, execSync } from 'node:child_process';
import { start, sleep } from './wsd.mjs';
const EDGE = 'C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe';
const EXT = 'chrome-extension://' + process.argv[2]; const mode = process.argv[3] || 'functional';
const UDD = 'C:\\spike\\profiles\\Edge\\User Data';
const out = o => { console.log(JSON.stringify(o)); fs.appendFileSync('C:\\spike\\out-' + mode + '.jsonl', JSON.stringify(o) + '\n'); };
const killEdge = () => { try { execSync('taskkill /F /T /IM msedge.exe', { stdio: 'ignore' }); } catch {} };
const POL = 'HKLM\\SOFTWARE\\Policies\\Microsoft\\Edge';
const clearPol = () => { try { execSync(`reg delete "${POL}" /f`, { stdio: 'ignore' }); } catch {} };
const secret = 'spike-fixed-secret-1';
const d = await start({ port: 47321, secret, allowedOrigin: EXT });
fs.writeFileSync('C:\\spike\\extws\\pairing.json', JSON.stringify({ port: d.port, secret }));
function launch(extra = [], headless = false) {
  killEdge(); execSync('ping -n 3 127.0.0.1 >nul');
  return spawn(EDGE, [...(headless ? ['--headless=new'] : []), '--no-first-run', '--no-default-browser-check', `--user-data-dir=${UDD}`, '--load-extension=C:\\spike\\extws', ...extra, 'about:blank'], { stdio: 'ignore', detached: true });
}
async function probe(label) {
  const r = { label }; const t = Date.now();
  let c; try { c = await d.next(40000); r.helloMs = Date.now() - t; } catch (e) { r.hello = 'none in 25 s'; return r; }
  try { const { tabId } = await c.cmd('open', { url: 'data:text/html,' + encodeURIComponent('<input id=i><script>window.__wd=navigator.webdriver;let n=0;(function f(){document.body.style.background="hsl("+(n++%360)+",60%,80%)";requestAnimationFrame(f)})()</script>') }); await sleep(1500);
    try { await c.cmd('attach', { tabId }); r.attach = 'ok'; } catch (e) { r.attach = 'FAIL ' + e.message.slice(0, 120); return r; }
    r.webdriver = await c.cmd('eval', { tabId, expr: 'window.__wd' });
    let frames = 0; c.on(m => { if (m.method === 'Page.screencastFrame') { frames++; c.cdp(tabId, 'Page.screencastFrameAck', { sessionId: m.params.sessionId }).catch(() => {}); } });
    await c.cdp(tabId, 'Page.enable'); await c.cdp(tabId, 'Page.startScreencast', { format: 'jpeg', quality: 60, maxFramesInFlight: 1 }); await sleep(3000); r.fps = frames / 3;
    await c.cdp(tabId, 'Runtime.evaluate', { expression: 'i.focus()' }); await c.cdp(tabId, 'Input.insertText', { text: 'olá' }); r.text = await c.cmd('eval', { tabId, expr: 'i.value' });
    const rt = []; for (let k = 0; k < 20; k++) { const a = performance.now(); await c.cmd('ping'); rt.push(performance.now() - a); } rt.sort((x, y) => x - y); r.pingMs = +rt[10].toFixed(2);
  } catch (e) { r.err = e.message.slice(0, 160); }
  return r;
}
if (mode === 'functional') {
  clearPol();
  for (const headless of [false, true]) { const p = launch([], headless); out({ ...(await probe(headless ? 'headless' : 'windowed (SSH session, no visible desktop)')) }); }
}
if (mode === 'recheck') {
  const extId = EXT.split('//')[1];
  for (const [label, vals, headless] of [['none (warm-up)', [], false], ['none', [], false], ['ExtensionInstallBlocklist=* + Allowlist=<id>', [['ExtensionInstallBlocklist\\1', 'REG_SZ', '*'], ['ExtensionInstallAllowlist\\1', 'REG_SZ', extId]], false], ['none, headless', [], true], ['ExtensionInstallBlocklist=*', [['ExtensionInstallBlocklist\\1', 'REG_SZ', '*']], false]]) {
    clearPol();
    for (const [name, type, data] of vals) { const [key, v] = name.includes('\\') ? [POL + '\\' + name.split('\\')[0], name.split('\\')[1]] : [POL, name]; execSync(`reg add "${key}" /v "${v}" /t ${type} /d "${data}" /f`, { stdio: 'ignore' }); }
    launch([], headless); out(await probe(label));
  }
  clearPol(); killEdge();
}
if (mode === 'policies') {
  const extId = EXT.split('//')[1];
  const cases = [
    ['none', []],
    ['DeveloperToolsAvailability=2', [['DeveloperToolsAvailability', 'REG_DWORD', '2']]],
    ['DeveloperToolsAvailability=0 (default; not force-installed)', [['DeveloperToolsAvailability', 'REG_DWORD', '0']]],
    ['ExtensionInstallBlocklist=*', [['ExtensionInstallBlocklist\\1', 'REG_SZ', '*']]],
    ['ExtensionInstallBlocklist=* + Allowlist=<id>', [['ExtensionInstallBlocklist\\1', 'REG_SZ', '*'], ['ExtensionInstallAllowlist\\1', 'REG_SZ', extId]]],
    ['ExtensionInstallTypeBlocklist=command_line', [['ExtensionInstallTypeBlocklist\\1', 'REG_SZ', 'command_line']]],
    ['ExtensionDeveloperModeSettings=1', [['ExtensionDeveloperModeSettings', 'REG_DWORD', '1']]],
    ['ExtensionSettings * blocked_permissions=debugger', [['ExtensionSettings', 'REG_SZ', JSON.stringify({ '*': { blocked_permissions: ['debugger'] } })]]],
    ['ExtensionSettings <id> runtime_blocked_hosts=*://127.0.0.1', [['ExtensionSettings', 'REG_SZ', JSON.stringify({ [extId]: { runtime_blocked_hosts: ['*://127.0.0.1'] } })]]],
    ['URLBlocklist=127.0.0.1', [['URLBlocklist\\1', 'REG_SZ', '127.0.0.1']]],
    ['LocalNetworkAccessBlockedForUrls=*', [['LocalNetworkAccessBlockedForUrls\\1', 'REG_SZ', '*']]],
  ];
  for (const [label, vals] of cases) {
    clearPol();
    for (const [name, type, data] of vals) { const [key, v] = name.includes('\\') ? [POL + '\\' + name.split('\\')[0], name.split('\\')[1]] : [POL, name]; execSync(`reg add "${key}" /v "${v}" /t ${type} /d "${data.replace(/"/g, '\\"')}" /f`, { stdio: 'ignore' }); }
    launch([], false);
    out(await probe(label));
  }
  clearPol(); killEdge();
}
killEdge(); process.exit(0);
