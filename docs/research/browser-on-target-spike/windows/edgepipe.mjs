import { launch, kill, listeners, sleep } from './lib.mjs';
for (const extra of [[], ['--no-startup-window']]) {
  const t0 = Date.now();
  const c = await launch('edge', ['--headless=new', `--user-data-dir=C:\\spike\\ud-ep-${extra.length}-${Date.now()}`, '--no-first-run', ...extra, 'about:blank'], { pipe: true });
  const v = await Promise.race([c.send('Browser.getVersion'), sleep(60000).then(() => null)]);
  console.log(JSON.stringify({ extra, reply: v ? v.product : null, ms: Date.now() - t0, exited: c.proc.exitCode, listeners: listeners(c.proc.pid, 'msedge.exe'), log: c.log().split('\n').filter(l => !/os_crypt|crashpad/.test(l)).slice(0, 4) }));
  kill(c); await sleep(1000);
}
process.exit(0);
