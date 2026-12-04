import { promises as fs } from "node:fs";
import * as path from "node:path";
import { randomId } from "../util/fsx.js";
import { checksumFile, type Persistence } from "../util/persist.js";
import { recoveryJson, recoveryObject } from "../util/recovery.js";
import { readShortLegacyProofs, shortLegacyProofs, type ShortLegacyProof } from "./legacy-outputs.js";

export const FORMAT_ONE_BACKUPS = "mesh-format1-backup";
const INPUTS = ["state.json", "mesh/state.json", "mesh/messages.jsonl"] as const;
const BACKUP_HEADROOM = 1024n * 1024n;
const LEGACY_PROOFS = "short-tool-outputs.jsonl";

type BackupFile = { path: typeof INPUTS[number] } & ({ absent: true } | { bytes: string; sha256: string });

export interface MeshMigration {
  migratedAt: string;
  previousMessages: number;
  backup: string;
}

interface BackupManifest extends MeshMigration {
  format: 1;
  files: BackupFile[];
  shortToolOutputs?: { bytes: string; sha256: string };
}

async function sizeOf(file: string): Promise<bigint | undefined> {
  try {
    const stat = await fs.lstat(file, { bigint: true });
    if (!stat.isFile()) throw new Error(`mesh migration: expected a regular file at ${file}`);
    return stat.size;
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return undefined;
    throw error;
  }
}

async function ensureDirectory(directory: string): Promise<void> {
  try { await fs.mkdir(directory, { mode: 0o700 }); }
  catch (error) { if ((error as NodeJS.ErrnoException).code !== "EEXIST") throw error; }
  if (!(await fs.lstat(directory)).isDirectory()) throw new Error(`mesh migration: expected a directory at ${directory}`);
}

async function backupShortToolOutputs(home: string, proofFile: string, budget: bigint, writer: Persistence):
  Promise<BackupManifest["shortToolOutputs"]> {
  const proofs = shortLegacyProofs(home);
  try {
    const first = await proofs.next();
    if (first.done) return undefined;
    await writer.replaceStream(proofFile, "mesh format-1 short tool output evidence", async function* (chunkBytes) {
      let totalProofBytes = 0n;
      for (let next: IteratorResult<ShortLegacyProof> = first; !next.done; next = await proofs.next()) {
        const row = Buffer.from(`${JSON.stringify(next.value)}\n`);
        totalProofBytes += BigInt(row.length);
        if (totalProofBytes > budget) throw new Error("mesh migration: insufficient space for legacy tool output evidence");
        for (let offset = 0; offset < row.length; offset += chunkBytes) {
          yield row.subarray(offset, offset + chunkBytes);
        }
      }
    });
    const bytes = (await sizeOf(proofFile))!;
    return { bytes: String(bytes), sha256: await checksumFile(proofFile, bytes) };
  } finally {
    await proofs.return(undefined);
  }
}

/** Called under the home claim after verifying the format-1 recovery inputs. */
export async function backupLegacyMesh(home: string, previousMessages: number, writer: Persistence): Promise<MeshMigration> {
  const inputs = [];
  let total = 0n;
  for (const relative of INPUTS) {
    const source = path.join(home, relative);
    const bytes = await sizeOf(source);
    inputs.push({ relative, source, bytes });
    total += bytes ?? 0n;
  }

  const backups = path.join(home, FORMAT_ONE_BACKUPS);
  const pending = path.join(backups, ".pending");
  await writer.runMaintenance(async () => {
    await ensureDirectory(backups);
    // An interrupted attempt has never published this directory name as a rollback copy.
    await fs.rm(pending, { force: true, recursive: true });
  });
  const space = await fs.statfs(backups, { bigint: true });
  const available = space.bavail * space.bsize;
  const required = 2n * total + BACKUP_HEADROOM;
  if (available < required) {
    throw new Error(`mesh migration: ${available} free bytes at ${home}, ${required} needed for the backup and snapshot`);
  }

  await writer.runMaintenance(async () => {
    await ensureDirectory(pending);
    await ensureDirectory(path.join(pending, "mesh"));
  });
  const files: BackupFile[] = [];
  for (const { source, relative, bytes } of inputs) {
    if (bytes === undefined) {
      if (await sizeOf(source) !== undefined) throw new Error(`mesh migration: ${source} appeared during the backup`);
      files.push({ path: relative, absent: true });
      continue;
    }
    const sha256 = await writer.copyVerified(source, path.join(pending, relative), "mesh format-1 backup", bytes);
    files.push({ path: relative, bytes: bytes.toString(), sha256 });
  }
  const shortToolOutputs = await backupShortToolOutputs(home, path.join(pending, LEGACY_PROOFS), available - required, writer);
  const name = randomId("backup-", 12);
  const migration: MeshMigration = { migratedAt: new Date().toISOString(), previousMessages, backup: `${FORMAT_ONE_BACKUPS}/${name}` };
  const manifest: BackupManifest = { format: 1, ...migration, files, shortToolOutputs };
  await writer.replace(path.join(pending, "manifest.json"), "mesh format-1 backup manifest", `${JSON.stringify(manifest)}\n`);
  await writer.runMaintenance(() => fs.rename(pending, path.join(backups, name)));
  await writer.syncDirectory(backups);
  await writer.syncDirectory(home);
  return migration;
}

/** Verify exactly the immutable legacy inputs named by the selected migration. */
export async function verifyLegacyBackup(home: string, migration: MeshMigration):
  Promise<{ backup: string; shortToolOutputs: Map<string, ShortLegacyProof> }> {
  const backup = path.join(home, migration.backup);
  const file = path.join(backup, "manifest.json");
  const manifest = recoveryJson<BackupManifest>(file);
  if (!recoveryObject(manifest) || manifest.format !== 1 || manifest.backup !== migration.backup
    || manifest.migratedAt !== migration.migratedAt || manifest.previousMessages !== migration.previousMessages
    || !Array.isArray(manifest.files) || manifest.files.length !== INPUTS.length) {
    throw new Error(`mesh rollback: invalid manifest at ${file}`);
  }
  for (const relative of INPUTS) {
    const entry = manifest.files.find(row => recoveryObject(row) && row.path === relative);
    const input = path.join(backup, relative);
    const bytes = await sizeOf(input);
    if (entry && "absent" in entry && entry.absent === true && bytes === undefined) continue;
    if (!entry || !("bytes" in entry) || bytes === undefined || entry.bytes !== String(bytes)
      || typeof entry.sha256 !== "string" || await checksumFile(input, bytes) !== entry.sha256) {
      throw new Error(`mesh rollback: ${relative} failed manifest verification at ${backup}`);
    }
  }
  if (manifest.shortToolOutputs === undefined) return { backup, shortToolOutputs: new Map() };
  const evidence = manifest.shortToolOutputs;
  const proofFile = path.join(backup, LEGACY_PROOFS);
  const proofBytes = await sizeOf(proofFile);
  if (!recoveryObject(evidence) || proofBytes === undefined || evidence.bytes !== String(proofBytes)
    || typeof evidence.sha256 !== "string" || await checksumFile(proofFile, proofBytes) !== evidence.sha256) {
    throw new Error(`mesh rollback: legacy tool output evidence failed manifest verification at ${backup}`);
  }
  return { backup, shortToolOutputs: readShortLegacyProofs(proofFile) };
}
