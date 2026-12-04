// Reads an authoritative store before the daemon begins serving. Keep the file name in
// errors so the operator can identify which store prevented recovery.
import * as fs from "node:fs";
import { TextDecoder } from "node:util";

export class RecoveryError extends Error {
  constructor(readonly file: string, detail: string, cause?: unknown) {
    super(`cannot recover ${file}: ${detail}`, { cause });
  }
}

function existingFile(file: string): fs.BigIntStats | undefined {
  try {
    const stat = fs.lstatSync(file, { bigint: true });
    if (!stat.isFile()) throw new Error("expected a regular file");
    return stat;
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return undefined;
    throw readError(file, error);
  }
}

function verifyFile(file: string, before: fs.BigIntStats, count: bigint): void {
  const after = fs.lstatSync(file, { bigint: true });
  if (count !== before.size || after.size !== before.size || after.dev !== before.dev
    || after.ino !== before.ino || after.mtimeNs !== before.mtimeNs || after.ctimeNs !== before.ctimeNs) {
    throw new Error("short read or file changed during recovery");
  }
}

export function recoveryBytes(file: string): Buffer | undefined {
  const before = existingFile(file);
  if (!before) return undefined;
  try {
    const bytes = fs.readFileSync(file);
    verifyFile(file, before, BigInt(bytes.length));
    return bytes;
  } catch (error) {
    throw readError(file, error);
  }
}

function readError(file: string, error: unknown): RecoveryError {
  const description = (error as NodeJS.ErrnoException)?.message ?? String(error);
  return new RecoveryError(file, description, error);
}

export function recoveryJson<T>(file: string): T | undefined {
  const bytes = recoveryBytes(file);
  if (bytes === undefined) return undefined;
  try {
    return JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(bytes)) as T;
  } catch (error) {
    throw new RecoveryError(file, "invalid JSON", error);
  }
}

export function recoveryObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

export function natural(value: unknown): value is number {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0;
}

/**
 * Visits complete JSONL records and returns where to cut an interrupted final append.
 * A newline-terminated record is authoritative, including at the end of the file.
 */
export function recoverLines(file: string, bytes: Buffer, visit: (value: unknown, bytes: number) => void): number {
  let end = 0;
  readRecords(file, [bytes], visit, (count) => { end += count; });
  return end;
}

/** Loads an unbounded JSONL log in chunks. Each decoded string contains only one record. */
export function recoverFileLines(file: string, visit: (value: unknown, bytes: number) => void, onTail?: () => void, truncateTail = true): boolean {
  const before = existingFile(file);
  if (!before) return false;
  let offset = 0;
  try {
    const fd = fs.openSync(file, "r");
    try {
      readRecords(file, fileChunks(fd, before.size), visit, (count) => { offset += count; });
      verifyFile(file, before, before.size);
    } finally {
      fs.closeSync(fd);
    }
    if (BigInt(offset) < before.size) {
      if (truncateTail) fs.truncateSync(file, offset);
      onTail?.();
    }
  } catch (error) {
    if (error instanceof RecoveryError) throw error;
    throw readError(file, error);
  }
  return true;
}

function* fileChunks(fd: number, size: bigint): Generator<Buffer> {
  const chunkSize = 64 * 1024;
  for (let remaining = size; remaining > 0n;) {
    const expected = remaining < BigInt(chunkSize) ? Number(remaining) : chunkSize;
    const chunk = Buffer.allocUnsafe(expected);
    if (fs.readSync(fd, chunk, 0, expected, null) !== expected) throw new Error("short read");
    remaining -= BigInt(expected);
    yield chunk;
  }
}

function readRecords(file: string, chunks: Iterable<Buffer>, visit: (value: unknown, bytes: number) => void, advance: (bytes: number) => void): void {
  const decoder = new TextDecoder("utf-8", { fatal: true });
  const fragments: Buffer[] = [];
  let number = 0;
  for (const chunk of chunks) {
    let offset = 0;
    for (let end = chunk.indexOf(10); end >= 0; end = chunk.indexOf(10, offset)) {
      const tail = chunk.subarray(offset, end);
      const data = fragments.length ? Buffer.concat([...fragments, tail]) : tail;
      fragments.length = 0;
      offset = end + 1;
      advance(data.length + 1);
      number++;
      readRecord(file, decoder, data, number, visit);
    }
    if (offset < chunk.length) fragments.push(chunk.subarray(offset));
  }
}

function readRecord(file: string, decoder: TextDecoder, data: Buffer, number: number, visit: (value: unknown, bytes: number) => void): void {
  let record: unknown;
  try {
    const line = decoder.decode(data);
    if (!line.trim()) return;
    record = JSON.parse(line);
  } catch (error) {
    throw new RecoveryError(file, `invalid JSON or UTF-8 at line ${number}`, error);
  }
  try {
    visit(record, data.length + 1);
  } catch (error) {
    throw new RecoveryError(file, `invalid record at line ${number}: ${(error as Error).message}`, error);
  }
}
