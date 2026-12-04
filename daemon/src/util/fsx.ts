import * as fs from "node:fs";
import * as path from "node:path";
import { createHash, randomBytes } from "node:crypto";
import { recordBytes, recordCount, recordTime } from "./load.js";

/**
 * The file operations durable stores use, so tests can stand in for a
 * filesystem with other semantics (Windows refusing to replace an open file). Not for other use.
 */
export const fsio = {
  openSync: fs.openSync as (file: string, flags: string, mode?: number) => number,
  closeSync: fs.closeSync as (fd: number) => void,
  renameSync: fs.renameSync as (from: string, to: string) => void,
  rename: fs.promises.rename as (from: string, to: string) => Promise<void>,
  syncJournal: (fd: number) => fsyncMeasuredSync(fd, "journal/events.jsonl"),
  syncJournalRewrite: (fd: number) => fsyncMeasuredSync(fd, "journal/rewrite"),
  syncJournalDirectory: (dir: string) => syncDirectory(dir),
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

const TRACKED_STORES = new Set([
  "meta.json", "index.json", "thread.json", "runtime.json", "requests.json", "queue.json",
  "instances.json", "store.json", "projects.json", "git-status.json", "keep.json", "forgotten.json", "ops.jsonl",
]);

function storeKind(file: string): string {
  const name = path.basename(file);
  if (name === "state.json") return path.basename(path.dirname(file)) === "mesh" ? "mesh/state.json" : "state.json";
  if (name === "messages.jsonl") return "mesh/compact";
  return TRACKED_STORES.has(name) ? name : "other";
}

export function fsyncMeasuredSync(fd: number, kind: string): void {
  const started = performance.now();
  try {
    fs.fsyncSync(fd);
  } catch (error) {
    recordCount(`fsync failure ${kind}`);
    throw error;
  } finally {
    recordTime(`sync fsync ${kind}`, started);
  }
}

/** Makes a published file name durable on platforms that can sync a directory. */
export function syncDirectory(dir: string): void {
  if (process.platform === "win32") return;
  const fd = fs.openSync(dir, "r");
  try {
    fsyncMeasuredSync(fd, "directory");
  } finally {
    fs.closeSync(fd);
  }
}

/** Continues a known short write at its byte offset, without retrying a failed write. */
export function writeCompleteSync(fd: number, data: string | Buffer, file: string): void {
  const bytes = typeof data === "string" ? Buffer.from(data) : data;
  let offset = 0;
  while (offset < bytes.length) {
    const written = fs.writeSync(fd, bytes, offset, bytes.length - offset);
    if (written <= 0 || written > bytes.length - offset) {
      throw Object.assign(new Error(`write to ${file} made invalid progress at byte ${offset}`), { code: "EIO" });
    }
    offset += written;
  }
}

/** Writes a file atomically: temp file, fsync, rename. A failed rename leaves no temp file behind. */
export function writeAtomic(file: string, data: string | Buffer | Iterable<string | Buffer>, mode = 0o600): void {
  const started = performance.now();
  const kind = storeKind(file);
  fs.mkdirSync(path.dirname(file), { recursive: true, mode: 0o700 });
  const tmp = `${file}.tmp-${process.pid}-${randomBytes(4).toString("hex")}`;
  const fd = fs.openSync(tmp, "w", mode);
  let bytes = 0;
  try {
    try {
      const chunks = typeof data === "string" || Buffer.isBuffer(data) ? [data] : data;
      for (const chunk of chunks) {
        writeCompleteSync(fd, chunk, file);
        bytes += typeof chunk === "string" ? Buffer.byteLength(chunk) : chunk.length;
      }
      fsyncMeasuredSync(fd, kind);
    } finally {
      fs.closeSync(fd);
    }
    renameReplacing(tmp, file);
  } catch (e) {
    removeQuietly(tmp);
    throw e;
  } finally {
    recordTime(`sync replace ${kind}`, started);
    recordBytes(`replace ${kind}`, bytes);
  }
}

export function writeJsonAtomic(file: string, value: unknown): void {
  writeAtomic(file, `${JSON.stringify(value)}\n`);
}

export function writeJsonDurable(file: string, value: unknown): void {
  writeJsonAtomic(file, value);
  syncDirectory(path.dirname(file));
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
