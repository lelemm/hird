// Item 2/3 on Linux (Edge, ordinary profiles, no debugging flags): auth negatives, several profiles at once,
// profile identification, starting a profile that is not running, and service-worker lifetime with and without traffic.
import fs from 'node:fs';
import { execSync } from 'node:child_process';
import { start, sleep } from './wsd.mjs';
import { launch, pairing } from './run.mjs';
const EXT = 'chrome-extension://' + fs.readFileSync('/tmp/bext/extid', 'utf8').trim();
const R = {};
const secret = 'spike-' + Math.random().toString(36).slice(2);
// A. a foreign local process and a wrong secret
{
  const d = await start({ secret, allowedOrigin: EXT });
  const ws1 = new WebSocket(`ws://127.0.0.1:${d.port}/hird-browser`); await new Promise(r => { ws1.onerror = r; ws1.onopen = r; ws1.onclose = r; });
  R.foreignNoOrigin = ws1.readyState === 1 ? 'connected' : 'refused at upgrade (Origin check)';
  d.srv.close();
  const d2 = await start({ secret }); // no Origin check: a process that forges the Origin header still needs the secret
  const nonce = 'n1'; const ws2 = new WebSocket(`ws://127.0.0.1:${d2.port}/x`); await new Promise(r => ws2.onopen = r);
  const ch = await new Promise(r => { ws2.onmessage = e => r(JSON.parse(e.data)); ws2.send(JSON.stringify({ type: 'hello1', nonce })); });
  ws2.send(JSON.stringify({ type: 'hello2', proof: 'wrong', instance: 'x' })); await sleep(300);
  R.wrongSecret = { gotChallenge: ch.type === 'challenge', accepted: d2.conns.length > 0, rejects: d2.rejects };
  d2.srv.close();
}
// B. two profiles of Edge plus Chrome (loaded through DevTools, since branded Chrome ignores --load-extension) at once
const d = await start({ secret, allowedOrigin: EXT });
pairing('/tmp/bext/extws', d.port, secret);
const home = '/tmp/bext/home-p'; fs.rmSync(home, { recursive: true, force: true }); fs.mkdirSync(home, { recursive: true });
const eUdd = home + '/.config/microsoft-edge-x';
let t = Date.now(); const pA = launch('edge', { home, udd: eUdd, profileDir: 'Default' }); const cA = await d.next(30000); R.edgeDefaultHelloMs = Date.now() - t;
t = Date.now(); const pB = launch('edge', { home, udd: eUdd, profileDir: 'Profile 1' }); let cB; try { cB = await d.next(20000); R.edgeProfile1HelloMs = Date.now() - t; } catch (e) { R.edgeProfile1 = e.message; }
t = Date.now(); const pC = launch('chrome', { home, udd: home + '/chrome-x', viaDevtools: true }); const cC = await d.next(30000); R.chromeHelloMs = Date.now() - t;
R.instances = d.conns.map(c => ({ instance: c.hello.instance, brands: c.hello.brands.split(' | ').pop() }));
R.processes = { edgeSecondLaunchExited: pB.exitCode, note: 'Profile 1 opened in the running Edge process' };
// map each instance to its profile folder by finding the instance id in the profile's extension storage
const extId = EXT.split('//')[1];
await sleep(1500);
R.mapping = {};
for (const c of d.conns) {
  const hit = execSync(`grep -rl --binary-files=text "${c.hello.instance}" ${home} 2>/dev/null || true`).toString().trim().split('\n').filter(Boolean).map(p => p.replace(home, '~'));
  R.mapping[c.hello.instance.slice(0, 13)] = hit.filter(p => p.includes(extId)).map(p => p.replace(/\/Local Extension Settings.*/, ''));
}
try { const ls = JSON.parse(fs.readFileSync(eUdd + '/Local State', 'utf8')); R.edgeProfileNames = Object.fromEntries(Object.entries(ls.profile.info_cache).map(([k, v]) => [k, v.name])); } catch (e) { R.edgeProfileNames = 'Local State: ' + e.message; }
// C. service-worker lifetime: no traffic at all for 75 s, then a command
const idle = async (c, label) => { const before = c.closed; await sleep(75000); R[label] = { socketClosedDuringIdle: !!c.closed && c.closed !== before, closedAfterS: c.closed ? Math.round((c.closed - c.t) / 1000) : null }; };
await idle(cA, 'edgeIdle75sNoTraffic');
R.reconnectsAfterIdle = d.conns.length - 3;
// D. hirdd restarts: does the extension come back by itself (alarm every 30 s)?
const port = d.port; d.srv.close(); for (const c of d.conns) c.sock.destroy();
await sleep(2000);
const d3 = await start({ port, secret, allowedOrigin: EXT });
t = Date.now(); try { await d3.next(70000); R.reconnectAfterHirddRestartS = Math.round((Date.now() - t) / 1000); } catch (e) { R.reconnectAfterHirddRestartS = 'none in 70 s'; }
R.reconnectedInstances = d3.conns.length;
console.log(JSON.stringify(R, null, 1));
for (const p of [pA, pB, pC]) try { process.kill(-p.pid, 'SIGKILL'); } catch {}
process.exit(0);
