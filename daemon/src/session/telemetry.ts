// One snapshot cache in the daemon process, independent of threads and connections.
import { readFile, statfs } from "node:fs/promises";
import { totalmem, freemem, availableParallelism } from "node:os";
import { execFile } from "node:child_process";
import { promisify } from "node:util";
import type { TargetTelemetry } from "../protocol/generated/types.js";

const run = promisify(execFile);
const INTERVAL = 5000;
let snapshot: TargetTelemetry | undefined;
let sampledMonotonic = -Infinity;
let collecting: Promise<TargetTelemetry> | undefined;

export function telemetry(): Promise<TargetTelemetry> {
  if (snapshot && performance.now() - sampledMonotonic < INTERVAL) return Promise.resolve(snapshot);
  if (collecting) return collecting;
  const started = performance.now();
  collecting = collect().then(value => {
    sampledMonotonic = started;
    return snapshot = value;
  }).finally(() => { collecting = undefined; });
  return collecting;
}

export function mountPaths(text: string): Map<string, string[]> {
  const mounts = new Map<string, string[]>();
  for (const line of text.split("\n")) {
    const [left, right] = line.split(" - ");
    if (!right) continue;
    const fields = left.split(" ");
    const [fs, device] = right.split(" ");
    const path = fields[4]?.replace(/\\([0-7]{3})/g, (_, n: string) => String.fromCharCode(parseInt(n, 8)));
    if (!path || (path !== "/" && !(device?.startsWith("/dev/") || ["zfs", "bcachefs"].includes(fs)))) continue;
    if (path !== "/" && (device?.startsWith("/dev/loop") || fs === "squashfs")) continue;
    const id = fields[2];
    if (!id || !fs) continue;
    const paths = mounts.get(id) ?? [];
    paths.push(path);
    mounts.set(id, paths);
  }
  return mounts;
}

async function collect(): Promise<TargetTelemetry> {
  const sampledAt = Date.now();
  const platform = process.platform === "win32" ? "windows" : process.platform === "darwin" ? "macos"
    : process.platform === "linux" && process.env.WSL_DISTRO_NAME ? "wsl" : process.platform;
  const result: TargetTelemetry = { sampledAt, platform, cpuKind: "unavailable", volumes: [] };
  if (process.platform === "linux") {
    const [psi, mem, mounts] = await Promise.all([
      readFile("/proc/pressure/cpu", "utf8").catch(() => ""),
      readFile("/proc/meminfo", "utf8").catch(() => ""),
      readFile("/proc/self/mountinfo", "utf8").catch(() => ""),
    ]);
    const pressure = psi.match(/^some .*avg10=([\d.]+)/m);
    if (pressure) { result.cpuPressure = Number(pressure[1]); result.cpuKind = "psi"; }
    const available = mem.match(/^MemAvailable:\s+(\d+)\s+kB/m);
    result.memoryTotal = totalmem();
    if (available) result.memoryUsed = Math.max(0, result.memoryTotal - Number(available[1]) * 1024);
    for (const paths of mountPaths(mounts).values()) {
      paths.sort((a, b) => a.length - b.length || a.localeCompare(b));
      for (const path of paths) {
        try {
          const stat = await statfs(path);
          if (stat.blocks > 0 && stat.bsize > 0)
            result.volumes.push({ paths, total: stat.blocks * stat.bsize, available: stat.bavail * stat.bsize });
          break;
        } catch { /* a mount can disappear during collection */ }
      }
    }
  } else if (process.platform === "win32") {
    result.memoryTotal = totalmem();
    result.memoryUsed = Math.max(0, result.memoryTotal - freemem());
    // CIM class names are locale independent. One bounded process per target snapshot.
    try {
      const { stdout } = await run("powershell.exe", ["-NoProfile", "-NonInteractive", "-Command",
        '$q=(Get-CimInstance Win32_PerfFormattedData_PerfOS_System).ProcessorQueueLength; $v=@(Get-CimInstance Win32_Volume -Filter "DriveType=3" | Select-Object Name,Capacity,FreeSpace); @{queue=$q;volumes=$v}|ConvertTo-Json -Compress -Depth 3'],
        { timeout: 4000, windowsHide: true, maxBuffer: 256 * 1024 });
      const data = JSON.parse(stdout);
      if (typeof data.queue === "number") {
        result.cpuKind = "queueEstimate";
        result.cpuPressure = Math.min(100, 100 * data.queue / availableParallelism());
      }
      for (const volume of data.volumes ?? []) {
        if (typeof volume.Name === "string" && Number(volume.Capacity) > 0)
          result.volumes.push({ paths: [volume.Name], total: Number(volume.Capacity), available: Number(volume.FreeSpace) });
      }
    } catch { /* leave unsupported metrics absent */ }
  }
  return result;
}
