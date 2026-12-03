// Reads an authoritative store before the daemon begins serving. Keep the file name in
// errors so the operator can identify which store prevented recovery.
import * as fs from "node:fs";

export class RecoveryError extends Error {
  constructor(readonly file: string, detail: string, cause?: unknown) {
    super(`cannot recover ${file}: ${detail}`, { cause });
  }
}

export function recoveryBytes(file: string): Buffer | undefined {
  let before: fs.BigIntStats;
  try {
    before = fs.lstatSync(file, { bigint: true });
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return undefined;
    throw readError(file, error);
  }
  try {
    if (!before.isFile()) throw new Error("expected a regular file");
    const bytes = fs.readFileSync(file);
    const after = fs.lstatSync(file, { bigint: true });
    if (BigInt(bytes.length) !== before.size || after.size !== before.size
      || after.dev !== before.dev || after.ino !== before.ino
      || after.mtimeNs !== before.mtimeNs || after.ctimeNs !== before.ctimeNs) {
      throw new Error("short read or file changed during recovery");
    }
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
  const decoder = new TextDecoder("utf-8", { fatal: true });
  let offset = 0;
  let number = 0;
  for (let end = bytes.indexOf(10); end >= 0; end = bytes.indexOf(10, offset)) {
    number++;
    const count = end - offset + 1;
    const data = bytes.subarray(offset, end);
    offset = end + 1;
    let record: unknown;
    try {
      const line = decoder.decode(data);
      if (!line.trim()) continue;
      record = JSON.parse(line);
    } catch (error) {
      throw new RecoveryError(file, `invalid JSON or UTF-8 at line ${number}`, error);
    }
    try {
      visit(record, count);
    } catch (error) {
      throw new RecoveryError(file, `invalid record at line ${number}: ${(error as Error).message}`, error);
    }
  }
  return offset;
}
