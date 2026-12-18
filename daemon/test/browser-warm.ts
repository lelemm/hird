// Shared by the tests that start a real Edge or Chromium.
import { spawn } from "node:child_process";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";

/**
 * Start the browser once on a throwaway profile, let it print a blank page and exit, before a
 * test times anything. On a fresh CI runner the browser's files are not in the page cache yet:
 * its first start reads a few hundred megabytes from a cold disk, its main thread waits on those
 * page faults for up to a minute, and every browser started meanwhile waits on the same reads
 * (they all resume in the same millisecond). That time is the machine's, not the extension's,
 * so it is spent here and the tests' waits for pairing measure only the pairing. Locally, with
 * the files cached, this takes about a second. A browser that never exits is stopped after
 * `ms`; the test then goes on and fails, or not, on its own.
 */
export async function warmBrowser(executable: string, ms = 150_000): Promise<void> {
  const udd = fs.mkdtempSync(path.join(os.tmpdir(), "hird-tb-warm-"));
  try {
    const child = spawn(executable, [
      "--headless=new", "--no-first-run", "--no-default-browser-check", `--user-data-dir=${udd}`,
      ...(process.env.CI ? ["--no-sandbox"] : []), "--dump-dom", "about:blank",
    ], { stdio: "ignore", detached: true });
    await new Promise<void>(resolve => {
      const timer = setTimeout(() => { try { process.kill(-child.pid!, "SIGKILL"); } catch { /* gone */ } resolve(); }, ms);
      child.once("exit", () => { clearTimeout(timer); resolve(); });
      child.once("error", () => { clearTimeout(timer); resolve(); });
    });
  } finally {
    // The browser's helpers may outlive its main process for a moment.
    for (const pid of fs.readdirSync("/proc").filter(p => /^\d+$/.test(p))) {
      try {
        if (fs.readFileSync(`/proc/${pid}/cmdline`, "utf8").includes(`--user-data-dir=${udd}`)) process.kill(Number(pid), "SIGKILL");
      } catch { /* gone */ }
    }
    fs.rmSync(udd, { recursive: true, force: true });
  }
}
