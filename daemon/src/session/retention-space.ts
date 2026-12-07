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
  /** One allowance per physical store for checkpoint growth. */
  checkpointBudget?: number;
  /** Bound by the reservation after the adapter identifies the volume. */
  members?: readonly string[];
}

export function allocatedBytes(metadata: fs.Stats): number {
  return Number.isFinite(metadata.blocks) ? Math.max(metadata.size, metadata.blocks * 512) : metadata.size;
}

/** Classify the actual mount before sampling. Only an explicitly identified
 * Windows drive gets the guest-root fallback, and only if the root is verified. */
export function guestVolumePath(directory: string, mountInfo: string): string | null {
  const guest = /^(?:ext[234]|xfs|btrfs|f2fs|tmpfs|ramfs|zfs)$/;
  let best = { point: "", kind: "unknown" };
  let guestRoot = false;
  for (const line of mountInfo.split("\n")) {
    const [fields, source] = line.split(" - ");
    const mount = fields?.split(" ")[4];
    if (!mount || !source) continue;
    const point = mount.replace(/\\([0-7]{3})/g, (_, octal: string) => String.fromCharCode(parseInt(octal, 8)));
    const [type = "", device = "", options = ""] = source.split(" ");
    const windows = type === "drvfs" ||
      (type === "9p" && (/^[a-z]:[\\/]/i.test(device) || options.split(/[;,]/).includes("aname=drvfs")));
    const kind = guest.test(type) ? "guest" : windows ? "windows" : "unknown";
    if (point === "/") guestRoot = kind === "guest";
    if (point.length < best.point.length || !(point === "/" || directory === point || directory.startsWith(`${point}/`))) continue;
    best = { point, kind };
  }
  if (best.kind === "guest") return directory;
  return best.kind === "windows" && guestRoot ? "/" : null;
}

export function sampleArchiveSpace(location: string, perMember: number): ArchiveSpaceSample {
  const directory = fs.realpathSync(location);
  const identity = fs.statSync(directory);
  let measuredDirectory = directory;
  if (WSL_GUEST) {
    const mountInfo = fs.readFileSync("/proc/self/mountinfo", "utf8");
    const guestDirectory = guestVolumePath(directory, mountInfo);
    if (!guestDirectory) throw new RpcError("volume_unavailable", `Cannot identify the WSL guest volume for ${directory}.`);
    measuredDirectory = guestDirectory;
  }
  const volume = fs.statfsSync(measuredDirectory, { bigint: true });
  const number = (value: bigint) => {
    const bytes = Number(value);
    if (!Number.isSafeInteger(bytes) || bytes < 0) throw new Error("The volume could not report a verifiable size.");
    return bytes;
  };
  return {
    directory, device: String(identity.dev), allocated: 0, perMember, measuredDirectory, guestOnly: WSL_GUEST,
    spaceDevice: String(fs.statSync(measuredDirectory).dev),
    available: number(volume.bavail * volume.bsize), capacity: number(volume.blocks * volume.bsize),
  };
}

// Calibrated with the app-server's local SQLite layout and 321 disposable
// sessions. Use metadata only. See docs/research/harness-surfaces.md.
const CODEX_DATABASES = ["goals_1.sqlite", "logs_2.sqlite", "memories_1.sqlite", "queue_1.sqlite", "state_5.sqlite", "thread_history_1.sqlite"];
// Keep the separately calibrated, irreversible Delete eligibility envelope.
const CODEX_DELETE_DATABASE_CEILING = 2_961_408 + 13_135_872 + 196_608;

export function sampleCodexArchiveSpace(directory: string, deleting = false): ArchiveSpaceSample {
  const sample = sampleArchiveSpace(directory, deleting ? 2 * MIB : MIB);
  const expected = new Set(CODEX_DATABASES);
  const files = fs.readdirSync(sample.directory).filter((name) => /\.sqlite(?:-(?:wal|shm|journal))?$/.test(name));
  for (const name of files) {
    const database = name.replace(/-(wal|shm)$/, "");
    if (!CODEX_DATABASES.includes(database)) {
      throw new RpcError("archive_store_uncalibrated", "The Codex database layout is outside the measured archive envelope.");
    }
    let metadata: fs.Stats;
    try { metadata = fs.lstatSync(path.join(sample.directory, name)); }
    catch (error) {
      // A checkpoint can retire a sidecar between readdir and stat.
      if (name !== database && (error as NodeJS.ErrnoException).code === "ENOENT") continue;
      throw error;
    }
    if (!metadata.isFile() || String(metadata.dev) !== sample.device) {
      throw new RpcError("volume_unavailable", "A Codex database file is on an unverified volume.");
    }
    if (name === database) expected.delete(database);
    sample.allocated += allocatedBytes(metadata);
  }
  // For reversible archive/restore, the existing allocation is the baseline,
  // not additional write headroom. A populated store can be far larger than
  // the disposable calibration fixture. The reservation still checks free
  // space and enforces both per-step and cumulative growth.
  if (expected.size || (deleting && sample.allocated > CODEX_DELETE_DATABASE_CEILING)) {
    throw new RpcError("archive_store_uncalibrated", "The Codex store is outside the measured archive envelope.");
  }
  sample.checkpointBudget = 9 * MIB;
  return sample;
}

export function assertArchiveSpace(sample: ArchiveSpaceSample, pendingBudget: number): void {
  if (!sample.capacity) throw new RpcError("volume_unavailable", "The archive volume could not report its capacity.");
  const floor = archiveReserveFloor(sample.capacity, sample.guestOnly);
  if (sample.available < floor + pendingBudget) {
    const scope = sample.guestOnly ? ` in WSL at ${sample.measuredDirectory}.` : ` on ${sample.measuredDirectory}.`;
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
