import { launch, kill, envFor, ROOT, sleep } from './cdp.mjs';
import fs from 'node:fs';
const browser = process.argv[2];
const env = envFor(browser + '-prof');
const def = env.XDG_CONFIG_HOME + (browser === 'chrome' ? '/google-chrome' : '/microsoft-edge');
const base = ['--headless=new', '--remote-debugging-port=0', '--no-first-run'];
async function tryit(label, args) {
  const l = await launch(browser, [...base, ...args, 'about:blank'], env, { timeout: 8000 });
  const lines = l.log().split('\n').filter(x => /DevTools|debug|data dir|user data/i.test(x)).map(x => x.slice(0, 160));
  console.log(label, '→', l.ws ? 'DevTools listening' : 'NO DevTools (exit ' + l.exited() + ')', '|', lines.join(' / '));
  kill(l); await sleep(800);
}
await tryit('no --user-data-dir (default folder)', []);
await tryit('--user-data-dir = default path', ['--user-data-dir=' + def]);
fs.rmSync(ROOT + '/link-' + browser, { force: true }); fs.symlinkSync(def, ROOT + '/link-' + browser);
await tryit('--user-data-dir = symlink to default', ['--user-data-dir=' + ROOT + '/link-' + browser]);
await tryit('--user-data-dir = default path + trailing slash', ['--user-data-dir=' + def + '/']);
await tryit('--remote-debugging-pipe on default', ['--remote-debugging-pipe']);
await tryit('--user-data-dir = other folder', ['--user-data-dir=' + ROOT + '/ud-' + browser + '-other']);
