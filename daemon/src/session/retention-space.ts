import * as fs from "node:fs";
import * as path from "node:path";
import { release } from "node:os";
import { RpcError } from "../protocol/rpc.js";

const MIB = 1024 * 1024;
const GIB = 1024 * MIB;
const WSL_GUEST = process.platform === "linux" && (Boolean(process.env.WSL_DISTRO_NAME) || release().toLowerCase().includes("microsoft"));

export function windowsHostDiskUnmeasured(): boolean {
  return WSL_GUEST;
}

export interface ArchiveSpaceSample {
  /** Canonical physical directory containing the mutable store files. */
  directory: string;
  /** Filesystem device, for grouping stores which share the same allowance. */
  device: string;
  /** Volume used for free-space accounting, which can be different on WSL. */
  spaceDevice: string;
  measuredDirectory: string;
  guestOnly: boolean;
  available: number;
  capacity: number;
  /** Allocated bytes in the observed native store files. */
  allocated: number;
  /** Initial allowance per included member established by the adapter probe. */
  perMember: number;
  /** Bound by the reservation after the adapter identifies the volume. */
  members?: readonly string[];
}

export function allocatedBytes(metadata: fs.Stats): number {
  return Number.isFinite(metadata.blocks) ? Math.max(metadata.size, metadata.blocks * 512) : metadata.size;
}

/** Keep statfs inside the WSL guest. Unrecognized mounts get the guest root's
 * conservative reserve and never a free-space claim about their backing disk. */
export function guestVolumePath(directory: string, mountInfo: string): string {
  let best = { point: "", guest: false };
  for (const line of mountInfo.split("\n")) {
    const [fields, source] = line.split(" - ");
    const mount = fields?.split(" ")[4];
    if (!mount || !source) continue;
    const point = mount.replace(/\\([0-7]{3})/g, (_, octal: string) => String.fromCharCode(parseInt(octal, 8)));
    if (point.length <= best.point.length || !(point === "/" || directory === point || directory.startsWith(`${point}/`))) continue;
    best = { point, guest: /^(?:ext[234]|xfs|btrfs|f2fs|tmpfs|ramfs|zfs) /.test(source) };
  }
  return best.guest ? directory : "/";
}

export function sampleArchiveSpace(location: string, perMember: number, database: boolean): ArchiveSpaceSample {
  const directory = fs.realpathSync(location);
  const identity = fs.statSync(directory);
  let measuredDirectory = directory;
  if (WSL_GUEST) {
    let mountInfo = "";
    try { mountInfo = fs.readFileSync("/proc/self/mountinfo", "utf8"); } catch { /* The guest root remains available. */ }
    measuredDirectory = guestVolumePath(directory, mountInfo);
  }
  const volume = fs.statfsSync(measuredDirectory, { bigint: true });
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
      allocated += allocatedBytes(metadata);
    }
  }
  return {
    directory, device: String(identity.dev), allocated, perMember, measuredDirectory, guestOnly: WSL_GUEST,
    spaceDevice: String(fs.statSync(measuredDirectory).dev),
    available: number(volume.bavail * volume.bsize), capacity: number(volume.blocks * volume.bsize),
  };
}

export function assertArchiveSpace(sample: ArchiveSpaceSample, pendingBudget: number): void {
  if (!sample.capacity) throw new RpcError("volume_unavailable", "The archive volume could not report its capacity.");
  const floor = archiveReserveFloor(sample.capacity, sample.guestOnly);
  if (sample.available < floor + pendingBudget) {
    const scope = sample.guestOnly ? ` in WSL at ${sample.measuredDirectory}. Windows host disk not measured.` : ` on ${sample.measuredDirectory}.`;
    throw new RpcError("retention_headroom", `There is too little free space for the archive reserve${scope}`,
      { availableBytes: sample.available, neededBytes: floor + pendingBudget });
  }
}

export function archiveReserveFloor(capacity: number, guestOnly: boolean): number {
  return guestOnly ? Math.max(GIB, Math.min(8 * GIB, Math.ceil(capacity * 0.04)))
    : Math.max(512 * MIB, Math.min(4 * GIB, Math.ceil(capacity * 0.02)));
}

/** One cumulative high-water mark across the groups reserved on this device. */
export function verifyArchiveGrowth(volume: string, growth: number, budget: number): void {
  if (growth > budget) {
    throw new RpcError("retention_headroom", `The store on ${volume} used more space than the archive allowance. It may not shrink until the harness compacts it.`,
      { growthBytes: growth, budgetBytes: budget });
  }
}
