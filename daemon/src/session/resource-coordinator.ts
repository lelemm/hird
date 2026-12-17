// Target-local controller. The attempt is fenced durably *before* an unsolicited start so an
// unknown provider outcome cannot spawn another coordinator for the same pressure episode.
import { randomUUID } from "node:crypto";
import { readFile } from "node:fs/promises";
import { RESOURCES, PRESSURE_SAMPLE_MS, ResourcePressureDetector, pressureElevated, sampleResourcePressure, type Resource, type PressureSample } from "./resource-pressure.js";

interface Incident {
  id: string;
  resources: Resource[];
}

interface ResourceCoordinatorOptions {
  file: string;
  save(data: string): Promise<void>;
  setIncident(id: string | undefined): void;
  prepare(id: string, resources: readonly Resource[], sample: PressureSample): (() => Promise<void>) | undefined;
  notify(id: string, resources: readonly Resource[]): Promise<void>;
  /** Measure which threads carry the load; called only while pressure is elevated. */
  observeLoad?(): Promise<unknown>;
  /** Forget the measurement once pressure is gone. */
  resetLoad?(): void;
  log(line: string): void;
  sample?(): Promise<PressureSample>;
}

async function load(file: string): Promise<Incident | undefined> {
  let raw: string;
  try { raw = await readFile(file, "utf8"); }
  catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return;
    throw error;
  }
  const record = JSON.parse(raw) as Incident | null;
  if (record === null) return;
  if (!record || typeof record.id !== "string" || !/^[a-f0-9-]{36}$/.test(record.id)
    || !Array.isArray(record.resources) || record.resources.length === 0
    || record.resources.some(r => !RESOURCES.includes(r))) {
    throw new Error("invalid saved pressure incident");
  }
  return record;
}

export class ResourceCoordinator {
  private readonly detector = new ResourcePressureDetector();
  private incident?: Incident;
  private attempted = false;
  private timer?: NodeJS.Timeout;
  private running?: Promise<void>;
  private stopping = false;
  private fenced = false;

  constructor(private readonly opts: ResourceCoordinatorOptions) {}

  async restore(): Promise<void> {
    try {
      this.incident = await load(this.opts.file);
    } catch (error) {
      this.fenced = true;
      this.opts.log(`resource pressure: disabled — could not recover the incident safely: ${(error as Error).message}`);
      return;
    }
    if (this.incident) {
      this.attempted = true;
      this.detector.resume(this.incident.resources);
      this.opts.setIncident(this.incident.id);
    }
  }

  start(): void {
    if (this.stopping || this.fenced || this.timer || (!this.opts.sample && process.platform !== "linux")) return;
    this.timer = setTimeout(() => {
      this.timer = undefined;
      void this.poll().finally(() => this.start());
    }, PRESSURE_SAMPLE_MS);
    this.timer.unref();
  }

  poll(): Promise<void> {
    if (this.stopping || this.fenced) return Promise.resolve();
    return this.running ??= this.run().catch(error => {
      this.opts.log(`resource pressure: ${(error as Error).message}`);
    }).finally(() => { this.running = undefined; });
  }

  private async run(): Promise<void> {
    const sample = await (this.opts.sample ?? sampleResourcePressure)();
    if (this.stopping) return;
    const transition = this.detector.observe(sample);
    if (transition?.kind === "started") {
      this.incident = { id: randomUUID(), resources: transition.resources };
      this.attempted = false;
      this.opts.log(`resource pressure: detected sustained ${transition.resources.join(", ")} stalls`);
    } else if (transition?.kind === "recovered") {
      this.opts.setIncident(undefined);
      this.incident = undefined;
      if (this.attempted) await this.persist(null);
      this.attempted = false;
      this.opts.log("resource pressure: recovered");
    }
    const incident = this.incident;
    if (incident || pressureElevated(sample)) {
      // Two snapshots make one measurement; the trigger window leaves time for many.
      await this.opts.observeLoad?.().catch(error => this.opts.log(`resource pressure: load attribution: ${(error as Error).message}`));
      if (this.stopping) return;
    } else this.opts.resetLoad?.();
    if (!incident) return;
    if (!this.attempted) {
      const launch = this.opts.prepare(incident.id, incident.resources, sample);
      if (!launch) return;
      this.attempted = true;
      await this.persist(incident);
      if (this.stopping) return;
      this.opts.setIncident(incident.id);
      await launch(); // An uncertain outcome is not attempted again, even on restart.
    } else {
      await this.opts.notify(incident.id, incident.resources);
    }
  }

  private async persist(incident: Incident | null): Promise<void> {
    try {
      await this.opts.save(JSON.stringify(incident));
    } catch (error) {
      this.fenced = true;
      this.opts.setIncident(undefined);
      throw new Error("could not save the resource incident safely; coordination suspended", { cause: error });
    }
  }

  stopAdmission(): void {
    this.stopping = true;
    this.opts.setIncident(undefined);
    if (this.timer) clearTimeout(this.timer);
  }

  async drain(): Promise<void> { await this.running; }
}
