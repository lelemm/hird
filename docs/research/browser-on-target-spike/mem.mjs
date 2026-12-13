import { launch, Cdp, envFor, ROOT, sleep } from './cdp.mjs';
import { serve } from './page.mjs';
import fs from 'node:fs';
import { execSync } from 'node:child_process';
const [browser, mode] = process.argv.slice(2);
const ud = `${ROOT}/ud-mem-${browser}-${mode}`;
fs.rmSync(ud, { recursive: true, force: true });
const { s, url } = await serve();
let ws;
if (mode === 'headless') {
  const l = await launch(browser, ['--headless=new', '--remote-debugging-port=0', `--user-data-dir=${ud}`, '--no-first-run', 'about:blank'], envFor(browser));
  ws = l.ws;
} else {
  const log = `${ROOT}/mem-${browser}.log`; fs.rmSync(log, { force: true });
  execSync(`${ROOT}/hlaunch.sh ${log} /usr/bin/${browser === 'chrome' ? 'google-chrome-stable' : 'microsoft-edge-stable'} --remote-debugging-port=0 --user-data-dir=${ud} --no-first-run --no-default-browser-check about:blank`);
  for (let i = 0; i < 50 && !ws; i++) { await sleep(200); ws = (fs.existsSync(log) && fs.readFileSync(log, 'utf8').match(/ws:\/\/\S+/)?.[0]); }
}
function pss() {
  const pids = execSync(`pgrep -f -- '--user-data-dir=${ud}' || true`).toString().split('\n').filter(Boolean);
  let tot = 0; const byType = {};
  for (const pid of pids) {
    try {
      const kb = +fs.readFileSync(`/proc/${pid}/smaps_rollup`, 'utf8').match(/^Pss:\s+(\d+)/m)[1];
      const cmd = fs.readFileSync(`/proc/${pid}/cmdline`, 'utf8');
      const t = (cmd.match(/--type=([a-z-]+)/)?.[1] || 'browser') + (cmd.includes('--extension-process') ? '(ext)' : '');
      byType[t] = (byType[t] || 0) + kb; tot += kb;
    } catch {}
  }
  return { mb: Math.round(tot / 1024), procs: pids.length, byType: Object.fromEntries(Object.entries(byType).map(([k, v]) => [k, Math.round(v / 1024)])) };
}
const c = await new Cdp(ws).open();
await sleep(3000);
console.log(browser, mode, 'idle, one blank tab:', JSON.stringify(pss()));
const pages = [url, 'https://en.wikipedia.org/wiki/Web_browser', 'https://news.ycombinator.com/', 'https://developer.chrome.com/docs/devtools', 'https://github.com/trending'];
let prev = pss().mb;
for (const u of pages) {
  await c.send('Target.createTarget', { url: u });
  await sleep(6000);
  const m = pss(); console.log(`  + tab ${u.slice(0, 45).padEnd(45)} total ${m.mb} MB (+${m.mb - prev}) procs ${m.procs}`); prev = m.mb;
}
console.log('  final by process type:', JSON.stringify(pss().byType));
await c.send('Browser.close').catch(() => {});
await sleep(1500); s.close(); process.exit(0);
