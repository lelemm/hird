import * as fs from "node:fs";
import * as path from "node:path";
import { sha256Hex } from "../util/fsx.js";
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
  if (!recoveryObject(meta) || !natural(meta.headSeq) || !natural(meta.trimmedThrough)
    || (meta.replayAfterGap !== undefined && (!natural(meta.replayAfterGap) || meta.replayAfterGap > meta.trimmedThrough))) {
    throw new RecoveryError(metaFile, "the legacy reader cannot verify journal replay coverage");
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
  for (const name of ["events.jsonl", "events.append.jsonl"]) {
    const previousFileEnd = last;
    recoverFileLines(path.join(journal, name), value => {
      if (!recoveryObject(value) || !natural(value.seq) || !recoveryObject(value.event)) throw new Error("invalid journal entry");
      const through = value.through ?? value.seq;
      if (!natural(through) || through < value.seq) throw new Error("invalid journal range");
      if (through <= previousFileEnd) return;
      if (value.seq <= last || (sealed && value.seq !== last + 1)) throw new Error("journal replay has a gap or overlap");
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
    }, sealed ? () => { throw new Error("incomplete file under a clean seal"); } : undefined, false);
  }
  if (sealed && last !== head) throw new RecoveryError(metaFile, "journal replay is shorter than its clean-seal head");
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

/** Capture only already-incomplete, existing aliases, before changing the home format. */
export async function* shortLegacyProofs(home: string): AsyncGenerator<ShortLegacyProof> {
  const threads = path.join(home, "threads");
  let entries: fs.Dir;
  try { entries = await fs.promises.opendir(threads); }
  catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return;
    throw error;
  }
  for await (const entry of entries) {
    if (!entry.isDirectory()) continue;
    const directory = path.join(threads, entry.name);
    let files: string[];
    try { files = await fs.promises.readdir(path.join(directory, "outputs")); }
    catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") continue;
      throw error;
    }
    const aliases = new Set(files.filter(file => /^[a-f0-9]{32}\.out$/.test(file)));
    if (aliases.size === 0) continue;
    for (const [id, output] of toolOutputs(path.join(directory, "journal"), false)) {
      if ("version" in output || !shortLegacyOutput(output)) continue;
      const alias = legacyAlias(entry.name, id);
      if (!aliases.has(path.basename(alias))) continue;
      const file = path.join(threads, alias);
      const bytes = await outputFileSize(file, true);
      if (bytes === undefined || bytes >= BigInt(output.bytes)) continue;
      yield { alias, reference: legacyReference(output), bytes: String(bytes), sha256: await checksumFile(file, bytes) };
    }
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
