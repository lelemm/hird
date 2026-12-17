// Installed `hirdd` builds and which one runs: the same order stage 0 and the hand-over use
// (crates/hird-transport/src/bootstrap.rs `build_to_run`, docs/02-architecture.md#one-serving-daemon-per-user).
// A numbered build (`<version>+<n>`) runs the installed build with the highest number, itself
// on a tie; a development build has no order and runs itself.

import * as fs from "node:fs";
import * as path from "node:path";

/** A build name stage 0 accepts as a folder name (`valid_build`). */
export function validBuild(b: string): boolean {
  return b.length > 0 && !b.startsWith(".") && /^[A-Za-z0-9._+-]+$/.test(b);
}

/** The `<n>` of `<version>+<n>[-…]`; `undefined` for a development build. */
export function buildNumber(build: string): number | undefined {
  const plus = build.indexOf("+");
  if (plus < 0) return undefined;
  const id = build.slice(plus + 1).split("-")[0] ?? "";
  if (!/^\d+$/.test(id)) return undefined;
  const n = Number(id);
  return Number.isSafeInteger(n) ? n : undefined;
}

/** `$home/daemon/<build>/hirdd.mjs` */
export function bundlePath(home: string, build: string): string {
  return path.join(home, "daemon", build, "hirdd.mjs");
}

/** The builds installed under `$home/daemon`, each with its `hirdd.mjs`. */
export function installedBuilds(home: string): string[] {
  let names: string[];
  try { names = fs.readdirSync(path.join(home, "daemon")); } catch { return []; }
  return names.filter(b => {
    if (!validBuild(b)) return false;
    try { return fs.statSync(bundlePath(home, b)).isFile(); } catch { return false; }
  }).sort();
}

/** Which build runs, given this one (`build_to_run`). */
export function buildToRun(installed: readonly string[], own: string): string {
  let best = buildNumber(own);
  if (best === undefined) return own;
  let run = own;
  for (const b of installed) {
    const n = buildNumber(b);
    if (n !== undefined && n > best) { best = n; run = b; }
  }
  return run;
}

/** A newer build than `own` is installed (and `own` is numbered). */
export function newerInstalled(home: string, own: string): string | undefined {
  const run = buildToRun(installedBuilds(home), own);
  return run === own ? undefined : run;
}
