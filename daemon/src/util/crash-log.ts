import { spawn } from "node:child_process";
import { closeSync, constants, fchmodSync, fstatSync, mkdirSync, openSync, renameSync, writeFileSync } from "node:fs";
import path from "node:path";

const STDERR_LIMIT = 24 * 1024;
export const CRASH_LOG_LIMIT = 512 * 1024;

export function logCrash(
  home: string,
  record: { build: string; pid?: number | undefined; exitCode?: number | null; signal?: string | null; origin?: string; detail: string },
): void {
  // A failure to write diagnostics must not change the daemon's exit behavior.
  try {
    const dir = path.join(home, "logs");
    mkdirSync(dir, { recursive: true, mode: 0o700 });
    const file = path.join(dir, "hirdd-crashes.log");
    const { detail, ...metadata } = record;
    const entry = JSON.stringify({
      time: new Date().toISOString(), ...metadata,
      detail: Buffer.from(detail).subarray(-STDERR_LIMIT).toString("utf8"),
    }) + "\n";
    const open = () => openSync(file, constants.O_WRONLY | constants.O_CREAT | constants.O_APPEND | (constants.O_NOFOLLOW ?? 0), 0o600);
    let fd = open();
    try {
      if (!fstatSync(fd).isFile()) return;
      if (process.platform !== "win32") fchmodSync(fd, 0o600);
      if (fstatSync(fd).size + Buffer.byteLength(entry) > CRASH_LOG_LIMIT) {
        renameSync(file, file + ".1");
        const next = open();
        closeSync(fd);
        fd = next;
      }
      writeFileSync(fd, entry);
    } finally {
      closeSync(fd);
    }
  } catch {
    // For example, the filesystem may be full or no longer available.
  }
}

export async function watchServingChild(options: {
  executable: string;
  args: string[];
  home: string;
  build: string;
  startupBlocked: string;
  startupMessages: readonly string[];
  forward: (line: string) => void;
}): Promise<number> {
  const child = spawn(options.executable, options.args, {
    windowsHide: true,
    stdio: ["ignore", "ignore", "pipe"],
  });
  let tail = Buffer.alloc(0);
  let partial = "";
  let blocked = false;
  let spawnError: Error | undefined;
  function forward(line: string): void {
    try { options.forward(line); } catch { /* The bridge may already be gone. */ }
  }
  child.stderr.on("data", (chunk: Buffer) => {
    tail = Buffer.concat([tail.subarray(-STDERR_LIMIT), chunk.subarray(-STDERR_LIMIT)]).subarray(-STDERR_LIMIT);
    const lines = (partial + chunk.toString("utf8")).split("\n");
    partial = lines.pop()!.slice(-8192);
    for (const line of lines) {
      if (line.startsWith(options.startupBlocked)) blocked = true;
      if (options.startupMessages.some((prefix) => line.startsWith(prefix))) forward(line);
    }
  });
  child.on("error", (error) => {
    spawnError = error;
    forward(options.startupBlocked + error.message.replace(/[\r\n]+/g, " "));
  });

  // Wait for close rather than exit so the tail includes the last native/V8 output.
  const { code, signal } = await new Promise<{ code: number | null; signal: NodeJS.Signals | null }>((resolve) =>
    child.once("close", (code, signal) => resolve({ code, signal })),
  );
  if (spawnError || signal || (code !== 0 && !blocked)) {
    logCrash(options.home, {
      build: options.build, pid: child.pid, exitCode: code, signal,
      detail: spawnError?.message ?? tail.toString("utf8"),
    });
  }
  return code ?? 1;
}
