// Machine-wide pressure, not utilisation: Linux PSI accounts for workloads outside HIRD too.
// Keep this sampler independent of UI requests and volume capacity probes.
import { readFile } from "node:fs/promises";

export type Resource = "cpu" | "io" | "memory";
export type PressureSample = Partial<Record<Resource, number>>;
export const RESOURCES: readonly Resource[] = ["cpu", "io", "memory"];

export function parsePressure(text: string): number | undefined {
  const match = /^some\s+.*?\bavg10=(\d+(?:\.\d+)?)(?:\s|$)/m.exec(text);
  if (!match) return undefined;
  const value = Number(match[1]);
  return Number.isFinite(value) && value >= 0 && value <= 100 ? value : undefined;
}

let cached: { sampled: number; value: PressureSample } | undefined;
let inFlight: Promise<PressureSample> | undefined;

/** Share concurrent /proc reads with target telemetry without tying sampling to any client. */
export function sampleResourcePressure(): Promise<PressureSample> {
  if (cached && performance.now() - cached.sampled < 1000) return Promise.resolve(cached.value);
  return inFlight ??= readPressure().then(value => {
    cached = { sampled: performance.now(), value };
    return value;
  }).finally(() => { inFlight = undefined; });
}

async function readPressure(): Promise<PressureSample> {
  if (process.platform !== "linux") return {};
  const values = await Promise.all(RESOURCES.map(async resource => {
    const value = await readFile(`/proc/pressure/${resource}`, "utf8").then(parsePressure, () => undefined);
    return [resource, value] as const;
  }));
  return Object.fromEntries(values.filter(([, value]) => value !== undefined));
}

// Hysteresis and consecutive samples prevent a short burst from spawning an incident.
// Missing metrics are unknown, never recovery; they also break consecutive runs.
export const PRESSURE_SAMPLE_MS = 5000;
const TRIGGER_SAMPLES: Record<Resource, number> = { cpu: 24, io: 12, memory: 6 };
const RECOVERY_SAMPLES = 12;
const HIGH: Record<Resource, number> = { cpu: 50, io: 25, memory: 10 };
const LOW: Record<Resource, number> = { cpu: 15, io: 5, memory: 2 };

/** Some resource is above its trigger level now: worth measuring who carries the load. */
export function pressureElevated(sample: PressureSample): boolean {
  return RESOURCES.some(resource => (sample[resource] ?? 0) >= HIGH[resource]);
}

export type PressureTransition =
  | { kind: "started"; resources: Resource[] }
  | { kind: "recovered" };

export class ResourcePressureDetector {
  private high = new Map<Resource, number>();
  private affected = new Set<Resource>();
  private quiet = 0;
  constructor(private readonly triggerSamples: Readonly<Record<Resource, number>> = TRIGGER_SAMPLES,
    private readonly recoverySamples = RECOVERY_SAMPLES) {}

  /** Reattach to the one already-persisted episode after daemon restart. */
  resume(resources: readonly Resource[]): void {
    this.affected = new Set(resources);
  }

  observe(sample: PressureSample): PressureTransition | undefined {
    const previouslyActive = this.affected.size > 0;
    for (const resource of RESOURCES) {
      const value = sample[resource];
      const count = value !== undefined && Number.isFinite(value) && value >= HIGH[resource]
        ? (this.high.get(resource) ?? 0) + 1 : 0;
      this.high.set(resource, count);
      if (count >= this.triggerSamples[resource]) this.affected.add(resource);
    }
    if (!previouslyActive && this.affected.size > 0) {
      this.quiet = 0;
      return { kind: "started", resources: [...this.affected] };
    }
    if (this.affected.size === 0) return;
    // Require every supported, currently measured resource to be quiet, and every
    // resource implicated in this incident to still be measurable.
    const quiet = RESOURCES.every(resource => {
      const value = sample[resource];
      return value === undefined ? !this.affected.has(resource) : Number.isFinite(value) && value <= LOW[resource];
    });
    this.quiet = quiet ? this.quiet + 1 : 0;
    if (this.quiet >= this.recoverySamples) {
      this.affected.clear();
      this.high.clear();
      this.quiet = 0;
      return { kind: "recovered" };
    }
  }
}
