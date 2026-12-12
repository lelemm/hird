// Windows: two profiles of one Edge (second opened with --profile-directory into the running browser), no debugging flags.
import fs from 'node:fs';
import { spawn, execSync } from 'node:child_process';
import { start, sleep } from './wsd.mjs';
const EDGE = 'C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe'; const UDD = 'C:\\spike\\profiles\\Edge\\User Data';
const d = await start({ port: 47321, secret: 'spike-fixed-secret-1', allowedOrigin: 'chrome-extension://' + process.argv[2] });
try { execSync('taskkill /F /T /IM msedge.exe', { stdio: 'ignore' }); } catch {} await sleep(2000);
const L = (dir, ext = true) => spawn(EDGE, ['--no-first-run', '--no-default-browser-check', `--user-data-dir=${UDD}`, `--profile-directory=${dir}`, ...(ext ? ['--load-extension=C:\\spike\\extws'] : []), 'about:blank'], { stdio: 'ignore', detached: true });
const R = {};
let t = Date.now(); const a = L('Default'); const c1 = await d.next(40000); R.defaultHelloMs = Date.now() - t;
t = Date.now(); const b = L('Profile 2'); await sleep(3000); R.secondLaunchExitCode = b.exitCode;
try { await d.next(40000); R.profile2HelloMs = Date.now() - t; } catch (e) { R.profile2 = e.message; }
t = Date.now(); const c = L('Profile 3', false); try { await d.next(40000); R.profile3WithoutLoadExtensionHelloMs = Date.now() - t; } catch (e) { R.profile3WithoutLoadExtension = e.message; }
await sleep(2000);
R.instances = d.conns.map(x => x.hello.instance.slice(0, 13));
R.mapping = {};
for (const x of d.conns) { const hits = execSync(`findstr /s /m /c:"${x.hello.instance}" "${UDD}\\*" 2>nul || ver>nul`).toString().split(/\r?\n/).filter(l => l.includes('Local Extension Settings')).map(l => l.replace(UDD + '\\', '').replace(/\\Local Extension Settings.*/, '')); R.mapping[x.hello.instance.slice(0, 13)] = [...new Set(hits)]; }
try { const ls = JSON.parse(fs.readFileSync(UDD + '\\Local State', 'utf8')); R.names = Object.fromEntries(Object.entries(ls.profile.info_cache).map(([k, v]) => [k, v.name])); } catch (e) { R.names = e.message; }
R.edgeProcesses = execSync('tasklist /FI "IMAGENAME eq msedge.exe" /NH').toString().split('\n').filter(l => l.includes('msedge')).length;
console.log(JSON.stringify(R, null, 1));
try { execSync('taskkill /F /T /IM msedge.exe', { stdio: 'ignore' }); } catch {} process.exit(0);
