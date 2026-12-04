import * as fs from "node:fs";
import * as path from "node:path";
import { createHash, randomBytes } from "node:crypto";

/**
 * The file operations durable stores use, so tests can stand in for a
 * filesystem with other semantics (Windows refusing to replace an open file). Not for other use.
 */
export const fsio = {
  openSync: fs.openSync as (file: string, flags: string, mode?: number) => number,
  closeSync: fs.closeSync as (fd: number) => void,
  renameSync: fs.renameSync as (from: string, to: string) => void,
};

/** Rename errors Windows gives for a file another handle holds (libuv: ACCESS_DENIED → EPERM, SHARING_VIOLATION → EBUSY). */
const HELD_CODES = new Set(["EPERM", "EBUSY", "EACCES"]);
const RENAME_RETRY_MS = [10, 20, 40, 80];

function sleepSync(ms: number): void {
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms);
}

/**
 * Renames `from` over `to`. Windows refuses to replace a file while any handle to it is open
 * (MoveFileEx has no POSIX semantics); a scanner or indexer can hold one for a moment, so such
 * a failure is retried briefly (about 150 ms in all) before it is thrown.
 */
export function renameReplacing(from: string, to: string): void {
  for (let attempt = 0; ; attempt++) {
    try {
      fsio.renameSync(from, to);
      return;
    } catch (e) {
      const code = (e as NodeJS.ErrnoException).code ?? "";
      if (!HELD_CODES.has(code) || attempt >= RENAME_RETRY_MS.length) throw e;
      sleepSync(RENAME_RETRY_MS[attempt]!);
    }
  }
}

/** Removes a file, ignoring every failure (it may be absent or held). */
export function removeQuietly(file: string): void {
  try {
    fs.rmSync(file, { force: true });
  } catch {
    /* best effort */
  }
}

/** Writes a file atomically: temp file, fsync, rename. A failed rename leaves no temp file behind. */
export function writeAtomic(file: string, data: string | Buffer, mode = 0o600): void {
  fs.mkdirSync(path.dirname(file), { recursive: true, mode: 0o700 });
  const tmp = `${file}.tmp-${process.pid}-${randomBytes(4).toString("hex")}`;
  const fd = fs.openSync(tmp, "w", mode);
  try {
    try {
      fs.writeFileSync(fd, data);
      fs.fsyncSync(fd);
    } finally {
      fs.closeSync(fd);
    }
    renameReplacing(tmp, file);
  } catch (e) {
    removeQuietly(tmp);
    throw e;
  }
}

export function writeJsonAtomic(file: string, value: unknown): void {
  writeAtomic(file, `${JSON.stringify(value)}\n`);
}

export function syncDirectory(dir: string): void {
  if (process.platform === "win32") return;
  const fd = fs.openSync(dir, "r");
  try { fs.fsyncSync(fd); } finally { fs.closeSync(fd); }
}

/** Reads JSON; `undefined` when absent; throws when present but unreadable. */
export function readJson<T>(file: string): T | undefined {
  let text: string;
  try {
    text = fs.readFileSync(file, "utf8");
  } catch (e) {
    if ((e as NodeJS.ErrnoException).code === "ENOENT") return undefined;
    throw e;
  }
  return JSON.parse(text) as T;
}

export function ensureDir(dir: string, mode = 0o700): void {
  fs.mkdirSync(dir, { recursive: true, mode });
}

export function sha256Hex(data: string | Buffer): string {
  return createHash("sha256").update(data).digest("hex");
}

export function randomId(prefix: string, bytes = 12): string {
  return `${prefix}${randomBytes(bytes).toString("base64url")}`;
}

export function nowIso(): string {
  return new Date().toISOString().replace(/\.\d{3}Z$/, "Z");
}
