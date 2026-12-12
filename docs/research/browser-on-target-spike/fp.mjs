// Serves a page that reports what the browser says about itself, by POST, so no DevTools is needed to read it.
import http from 'node:http';
import { spawn, execSync } from 'node:child_process';
import { BIN, envFor, ROOT, sleep } from './cdp.mjs';
const results = [];
const page = `<!doctype html><script>
(async()=>{const c=document.createElement('canvas').getContext('webgl');const d=c&&c.getExtension('WEBGL_debug_renderer_info');
let perm='';try{perm=(await navigator.permissions.query({name:'notifications'})).state}catch(e){perm='err'}
const r={mode:location.hash.slice(1),ua:navigator.userAgent,brands:(navigator.userAgentData?.brands||[]).map(b=>b.brand).join('|'),webdriver:navigator.webdriver,plugins:navigator.plugins.length,
langs:navigator.languages.join(','),chromeObj:typeof window.chrome,chromeRuntime:typeof window.chrome?.runtime,screen:screen.width+'x'+screen.height,outer:outerWidth+'x'+outerHeight,inner:innerWidth+'x'+innerHeight,
webgl:d?c.getParameter(d.UNMASKED_RENDERER_WEBGL):'none',notifPerm:Notification.permission+'/'+perm,hasFocus:document.hasFocus(),vis:document.visibilityState,hw:navigator.hardwareConcurrency,mem:navigator.deviceMemory};
fetch('/r',{method:'POST',body:JSON.stringify(r)})})()</script>`;
const srv = http.createServer((q, s) => { if (q.method === 'POST') { let b = ''; q.on('data', d => b += d); q.on('end', () => { results.push(JSON.parse(b)); s.end(); }); } else { s.writeHead(200, { 'content-type': 'text/html' }); s.end(page); } });
await new Promise(r => srv.listen(0, '127.0.0.1', r));
const url = m => `http://127.0.0.1:${srv.address().port}/#${m}`;
const procs = [];
const run = (b, mode, args, stdio = 'ignore') => { const p = spawn(BIN[b], [...args, `--user-data-dir=${ROOT}/ud-fp-${b}-${mode}`, '--no-first-run', '--no-default-browser-check', url(b + ':' + mode)], { env: envFor(b), stdio, detached: true }); procs.push(p); };
const hrun = (b, mode, args) => execSync(`${ROOT}/hlaunch.sh ${ROOT}/fp-${b}-${mode}.log /usr/bin/${b === 'chrome' ? 'google-chrome-stable' : 'microsoft-edge-stable'} ${args.join(' ')} --user-data-dir=${ROOT}/ud-fp-${b}-${mode} --no-first-run --no-default-browser-check '${url(b + ':' + mode)}'`);
for (const b of ['chrome', 'edge']) {
  run(b, 'headless+port', ['--headless=new', '--remote-debugging-port=0']);
  run(b, 'headless+pipe', ['--headless=new', '--remote-debugging-pipe'], ['ignore', 'ignore', 'ignore', 'pipe', 'pipe']);
  run(b, 'headless-no-devtools', ['--headless=new']);
  hrun(b, 'window+port', ['--remote-debugging-port=0']);
  hrun(b, 'window-no-devtools', []);
  await sleep(6000);
  for (const p of procs) try { process.kill(-p.pid, 'SIGKILL'); } catch {}
  execSync(`${ROOT}/reap.sh`);
}
for (const r of results.sort((a, b) => a.mode.localeCompare(b.mode))) console.log(JSON.stringify(r));
process.exit(0);
