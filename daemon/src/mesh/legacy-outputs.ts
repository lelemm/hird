import * as fs from "node:fs";
import * as path from "node:path";
import { sha256Hex } from "../util/fsx.js";
import { recordCount } from "../util/load.js";
import { checksumFile } from "../util/persist.js";
import { natural, recoverFileLines, RecoveryError, recoveryJson, recoveryObject } from "../util/recovery.js";

interface ToolBody {
  version: string;
  bytes: number;
}

interface LegacyOutput {
  inline: string;
  truncated: boolean;
  bytes?: number;
}

interface ShortLegacyOutput extends LegacyOutput {
  bytes: number;
}

export interface ShortLegacyProof {
  alias: string;
  reference: string;
  bytes: string;
  sha256: string;
}

export async function outputFileSize(file: string, optional = false): Promise<bigint | undefined> {
  try {
    const stat = await fs.promises.lstat(file, { bigint: true });
    if (!stat.isFile()) throw new RecoveryError(file, "expected a regular file");
    return stat.size;
  } catch (error) {
    if (optional && (error as NodeJS.ErrnoException).code === "ENOENT") return undefined;
    throw error;
  }
}

function toolBody(value: unknown): value is ToolBody {
  return recoveryObject(value) && typeof value.version === "string" && value.version.length <= 128 && natural(value.bytes);
}

/** Reads legacy observations without modifying a torn tail. Export requires the clean-seal range. */
export function toolOutputs(journal: string, sealed: boolean): Map<string, ToolBody | LegacyOutput> {
  const metaFile = path.join(journal, "meta.json");
  const stored = recoveryJson<unknown>(metaFile);
  const result = new Map<string, ToolBody | LegacyOutput>();
  if (stored === undefined && !fs.lstatSync(journal, { throwIfNoEntry: false })) return result;
  const meta = stored === undefined && !sealed ? { headSeq: 0, trimmedThrough: 0 } : stored;
  if (!recoveryObject(meta) || !natural(meta.headSeq) || !natural(meta.trimmedThrough) || meta.trimmedThrough > meta.headSeq
    || (meta.replayAfterGap !== undefined && (!natural(meta.replayAfterGap) || meta.replayAfterGap > meta.headSeq))) {
    throw new RecoveryError(metaFile, "the legacy reader cannot verify journal replay coverage");
  }
  if ((meta.replayAfterGap ?? 0) > meta.trimmedThrough) {
    if (sealed) throw new RecoveryError(metaFile, "the legacy reader cannot verify journal replay coverage");
    // Format 2 can reset clients across this gap. The surviving prefix cannot
    // attest an inherited tool body for a legacy reader.
    return result;
  }
  if (meta.outputs !== undefined) {
    if (!recoveryObject(meta.outputs)) throw new RecoveryError(metaFile, "invalid tool output references");
    for (const [id, reference] of Object.entries(meta.outputs)) {
      if (!toolBody(reference)) throw new RecoveryError(metaFile, "invalid tool output reference");
      result.set(id, reference);
    }
  }
  const head = meta.headSeq;
  let last = meta.trimmedThrough;
  let gap = false;
  for (const name of ["events.jsonl", "events.append.jsonl"]) {
    const previousFileEnd = last;
    recoverFileLines(path.join(journal, name), value => {
      if (!recoveryObject(value) || !natural(value.seq) || !recoveryObject(value.event)) throw new Error("invalid journal entry");
      const through = value.through ?? value.seq;
      if (!natural(through) || through < value.seq) throw new Error("invalid journal range");
      if (through <= previousFileEnd) return;
      if (value.seq <= last) throw new Error("journal replay has an overlap");
      if (value.seq !== last + 1) {
        if (sealed) throw new Error("journal replay has a gap");
        gap = true;
      }
      last = through;
      if (sealed && last > head) throw new Error("journal replay exceeds its clean-seal head");
      const event = value.event;
      const item = event.item;
      const reference = recoveryObject(value.meta) ? value.meta.output : undefined;
      if (recoveryObject(item) && item.kind === "toolCall" && typeof item.id === "string") {
        if (reference !== undefined && !toolBody(reference)) throw new Error("invalid tool output reference");
        result.set(item.id, reference ?? {
          inline: typeof item.output === "string" ? item.output : "",
          truncated: item.outputTruncated === true,
          ...(natural(item.outputBytes) ? { bytes: item.outputBytes } : {}),
        });
      } else if (event.type === "itemDelta" && typeof event.itemId === "string" && reference !== undefined) {
        if (!toolBody(reference)) throw new Error("invalid tool output reference");
        result.set(event.itemId, reference);
      }
    }, () => { throw new Error(sealed ? "incomplete file under a clean seal" : "incomplete legacy journal record"); }, false);
  }
  if (sealed && last !== head) throw new RecoveryError(metaFile, "journal replay is shorter than its clean-seal head");
  if (!sealed && (gap || last < head)) result.clear();
  return result;
}

export function shortLegacyOutput(output: LegacyOutput): output is ShortLegacyOutput {
  return output.truncated && output.bytes !== undefined && output.bytes > Buffer.byteLength(output.inline);
}

export function legacyAlias(threadDir: string, itemId: string): string {
  return `${threadDir}/outputs/${sha256Hex(itemId).slice(0, 32)}.out`;
}

function legacyReference(output: ShortLegacyOutput): string {
  return sha256Hex(JSON.stringify([output.bytes, output.inline]));
}

export async function matchesShortLegacyProof(file: string, output: ShortLegacyOutput, bytes: bigint,
  proof: ShortLegacyProof | undefined): Promise<boolean> {
  return !!proof && proof.bytes === String(bytes) && proof.reference === legacyReference(output)
    && proof.sha256 === await checksumFile(file, bytes);
}

async function readEvidence<T>(read: () => T | Promise<T>): Promise<T | undefined> {
  try { return await read(); }
  catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "ENOENT") recordCount("mesh format-1 output evidence unavailable");
    return undefined;
  }
}

/** Capture optional rollback evidence. Authoritative recovery and export verify their own inputs. */
export async function* shortLegacyProofs(home: string): AsyncGenerator<ShortLegacyProof> {
  const threads = path.join(home, "threads");
  const entries = await readEvidence(() => fs.promises.opendir(threads));
  if (!entries) return;
  try {
    for (let entry = await readEvidence(() => entries.read()); entry; entry = await readEvidence(() => entries.read())) {
      if (!entry.isDirectory()) continue;
      const thread = entry.name;
      const directory = path.join(threads, thread);
      const files = await readEvidence(() => fs.promises.readdir(path.join(directory, "outputs")));
      if (!files) continue;
      const aliases = new Set(files.filter(file => /^[a-f0-9]{32}\.out$/.test(file)));
      if (aliases.size === 0) continue;
      const outputs = await readEvidence(() => toolOutputs(path.join(directory, "journal"), false));
      if (!outputs) continue;
      for (const [id, output] of outputs) {
        if ("version" in output || !shortLegacyOutput(output)) continue;
        const alias = legacyAlias(thread, id);
        if (!aliases.has(path.basename(alias))) continue;
        const file = path.join(threads, alias);
        const bytes = await readEvidence(() => outputFileSize(file, true));
        if (bytes === undefined || bytes >= BigInt(output.bytes)) continue;
        const sha256 = await readEvidence(() => checksumFile(file, bytes));
        if (sha256 !== undefined) yield { alias, reference: legacyReference(output), bytes: String(bytes), sha256 };
      }
    }
  } finally {
    await readEvidence(() => entries.close());
  }
}

export function readShortLegacyProofs(file: string): Map<string, ShortLegacyProof> {
  const proofs = new Map<string, ShortLegacyProof>();
  const digest = (value: unknown): value is string => typeof value === "string" && /^[0-9a-f]{64}$/.test(value);
  const found = recoverFileLines(file, value => {
    if (!recoveryObject(value) || typeof value.alias !== "string" || !/^[^/]+\/outputs\/[a-f0-9]{32}\.out$/.test(value.alias)
      || !digest(value.reference) || !digest(value.sha256) || typeof value.bytes !== "string" || !/^\d+$/.test(value.bytes)
      || proofs.has(value.alias)) throw new Error("invalid inherited legacy output proof");
    proofs.set(value.alias, { alias: value.alias, reference: value.reference, bytes: value.bytes, sha256: value.sha256 });
  }, () => { throw new Error("incomplete inherited legacy output proof"); }, false);
  if (!found) throw new RecoveryError(file, "inherited legacy output proofs are missing");
  return proofs;
}
