// Launch a browser profile with the WS extension, no debugging flags; return handles.
import { spawn } from 'node:child_process';
import fs from 'node:fs';
export const BIN = { chrome: '/usr/bin/google-chrome-stable', edge: '/usr/bin/microsoft-edge-stable' };
export function pairing(dir, port, secret) { fs.writeFileSync(dir + '/pairing.json', JSON.stringify({ port, secret })); }
export function launch(browser, { home, udd, headless = true, profileDir, extDir = '/tmp/bext/extws', extra = [], viaDevtools = false }) {
  if (viaDevtools) extra = [...extra, '--remote-debugging-pipe', '--enable-unsafe-extension-debugging'];
  const env = { ...process.env, HOME: home, XDG_CONFIG_HOME: home + '/.config', XDG_CACHE_HOME: home + '/.cache' };
  const args = [...(headless ? ['--headless=new'] : []), '--no-first-run', '--no-default-browser-check', `--user-data-dir=${udd}`, ...(profileDir ? [`--profile-directory=${profileDir}`] : []), `--load-extension=${extDir}`, ...extra, 'about:blank'];
  const p = spawn(BIN[browser], args, { env, stdio: viaDevtools ? ['ignore', 'pipe', 'pipe', 'pipe', 'pipe'] : ['ignore', 'pipe', 'pipe'], detached: true });
  if (viaDevtools) p.stdio[3].write(JSON.stringify({ id: 1, method: 'Extensions.loadUnpacked', params: { path: extDir } }) + '\0');
  let log = ''; p.stderr.on('data', x => log += x); p.log = () => log;
  process.on('exit', () => { try { process.kill(-p.pid, 'SIGKILL'); } catch {} });
  return p;
}
