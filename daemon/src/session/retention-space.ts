import * as fs from "node:fs";
import * as path from "node:path";
import { RpcError } from "../protocol/rpc.js";

const MIB = 1024 * 1024;
const GIB = 1024 * MIB;

export interface ArchiveSpaceSample {
  /** Canonical physical directory containing the mutable store files. */
  directory: string;
  /** Filesystem device, for grouping stores which share the same allowance. */
  device: string;
  available: number;
  capacity: number;
  /** Allocated bytes in the observed native store files. */
  allocated: number;
  /** Initial allowance per included member established by the adapter probe. */
  perMember: number;
}

export function sampleArchiveSpace(location: string, perMember: number, database: boolean): ArchiveSpaceSample {
  const directory = fs.realpathSync(location);
  const identity = fs.statSync(directory);
  const volume = fs.statfsSync(directory, { bigint: true });
  const number = (value: bigint) => {
    const bytes = Number(value);
    if (!Number.isSafeInteger(bytes) || bytes < 0) throw new Error("The volume could not report a verifiable size.");
    return bytes;
  };
  let allocated = 0;
  if (database) {
    const files = fs.readdirSync(directory).filter((name) => /\.sqlite(?:-(?:wal|shm))?$/.test(name));
    if (!files.some((file) => file.endsWith(".sqlite"))) throw new Error("The native database volume could not be verified.");
    for (const name of files) {
      let metadata: fs.Stats;
      try {
        metadata = fs.lstatSync(path.join(directory, name));
      } catch (error) {
        // A checkpoint can retire a sidecar between the directory read and stat.
        if (!name.endsWith(".sqlite") && (error as NodeJS.ErrnoException).code === "ENOENT") continue;
        throw error;
      }
      if (!metadata.isFile() || metadata.dev !== identity.dev) throw new Error("A native database file is on an unverified volume.");
      allocated += Math.max(metadata.size, metadata.blocks * 512);
    }
  }
  return {
    directory, device: String(identity.dev), allocated, perMember,
    available: number(volume.bavail * volume.bsize), capacity: number(volume.blocks * volume.bsize),
  };
}

export function assertArchiveSpace(sample: ArchiveSpaceSample, pendingBudget: number): void {
  if (!sample.capacity) throw new RpcError("volume_unavailable", "The archive volume could not report its capacity.");
  const floor = Math.max(512 * MIB, Math.min(4 * GIB, Math.ceil(0.02 * sample.capacity)));
  if (sample.available < floor + pendingBudget) {
    throw new RpcError("retention_headroom", "There is too little free space for the verified archive reserve.",
      { availableBytes: sample.available, neededBytes: floor + pendingBudget });
  }
}

/** One cumulative high-water mark across the groups reserved on this device. */
export function verifyArchiveGrowth(before: ArchiveSpaceSample, after: ArchiveSpaceSample, budget: number): number {
  if (before.device !== after.device || before.directory !== after.directory) {
    throw new RpcError("volume_unavailable", "The native store volume changed during the archive operation.");
  }
  const growth = Math.max(0, after.allocated - before.allocated, before.available - after.available);
  if (growth > budget) {
    throw new RpcError("retention_headroom", "The native store used more space than the archive allowance. It may not shrink until the harness compacts it.",
      { growthBytes: growth, budgetBytes: budget });
  }
  return growth;
}
