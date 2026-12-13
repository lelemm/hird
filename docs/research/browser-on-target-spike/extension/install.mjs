// One-time setup only: register the unpacked extension in a profile through DevTools, then exit.
import { spawn } from 'node:child_process';
const [browser, home, ...extra] = process.argv.slice(2);
const BIN = { chrome: '/usr/bin/google-chrome-stable', edge: '/usr/bin/microsoft-edge-stable' };
const env = { ...process.env, HOME: home, XDG_CONFIG_HOME: home + '/.config', XDG_CACHE_HOME: home + '/.cache' };
const p = spawn(BIN[browser], ['--headless=new', '--no-first-run', '--remote-debugging-pipe', '--enable-unsafe-extension-debugging', ...extra, 'about:blank'], { env, stdio: ['ignore', 'ignore', 'pipe', 'pipe', 'pipe'], detached: true });
let buf = ''; const got = new Promise(r => p.stdio[4].on('data', d => { buf += d; let i; while ((i = buf.indexOf('\0')) >= 0) { const m = JSON.parse(buf.slice(0, i)); buf = buf.slice(i + 1); if (m.id) r(m); } }));
p.stdio[3].write(JSON.stringify({ id: 1, method: 'Extensions.loadUnpacked', params: { path: '/tmp/bext/ext' } }) + '\0');
console.log(browser, 'loadUnpacked →', JSON.stringify(await Promise.race([got, new Promise(r => setTimeout(() => r('timeout'), 15000))])));
p.stdio[3].write(JSON.stringify({ id: 2, method: 'Browser.close' }) + '\0');
await new Promise(r => setTimeout(r, 3000)); try { process.kill(-p.pid, 'SIGKILL'); } catch {}
process.exit(0);
