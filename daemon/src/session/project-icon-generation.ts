// Target-side durable acceptance receipts and temporary generation output.
import * as path from "node:path";
import type { Core } from "./core.js";
import type { MethodHandler } from "./client.js";
import type { ProjectIconOperation, ProjectIconGenerateParams } from "../protocol/generated/types.js";
import { RpcError } from "../protocol/rpc.js";
import type { Persistence } from "../util/persist.js";
import { readJson, sha256Hex } from "../util/fsx.js";

type Receipt = { operation: ProjectIconOperation; inputHash: string; at: number };
export class ProjectIconGeneration {
  private readonly file: string;
  private readonly records: Record<string, Receipt>;
  private readonly running = new Map<string, { ctrl: AbortController; promise: Promise<void> }>();
  private readonly reaper: NodeJS.Timeout;
  constructor(home: string, private readonly core: Core, private readonly persistence: Persistence) {
    this.file = path.join(home, "project-icon-generation.json");
    this.records = Object.assign(Object.create(null), readJson<Record<string, Receipt>>(this.file) ?? {});
    for (const { operation } of Object.values(this.records)) {
      if (operation.stage === "starting" || operation.stage === "generating") {
        operation.stage = "outcomeUnknown";
        operation.errorCode = "outcome_unknown";
        operation.errorMessage = "The target restarted while generation was running.";
      }
    }
    this.reap();
    this.save();
    this.reaper = setInterval(() => this.reap(), 60_000).unref();
  }
  get busy(): boolean { return this.running.size > 0; }
  async close(): Promise<void> {
    clearInterval(this.reaper);
    for (const { ctrl } of this.running.values()) ctrl.abort();
    await Promise.allSettled([...this.running.values()].map(x => x.promise));
  }
  private save(): void { this.persistence.replaceSync(this.file, "project icon receipts", JSON.stringify(this.records)); }
  private publish(receipt: Receipt): void {
    receipt.at = Date.now();
    this.save();
    this.core.broadcast("projectIcon/progress", receipt.operation);
  }
  private reap(): void {
    let changed = false;
    for (const rec of Object.values(this.records)) {
      if (rec.operation.output && Date.now() - rec.at > 15 * 60_000) {
        this.core.uploads.releaseProjectIcon(rec.operation.output.uploadId);
        delete rec.operation.output;
        rec.operation.stage = "expired";
        changed = true;
      }
    }
    if (changed) this.save();
  }
  private id(v: unknown): string {
    if (typeof v !== "string" || !/^[a-zA-Z0-9_-]{1,128}$/.test(v)) throw new RpcError("invalid_params", "Invalid operation id.");
    return v;
  }
  private receipt(v: unknown): Receipt {
    const rec = this.records[this.id(v)];
    if (!rec) throw new RpcError("operation_not_found", "No project icon generation receipt.");
    return rec;
  }
  private generate(p: ProjectIconGenerateParams): ProjectIconOperation {
    const op = this.id(p.opId);
    if (typeof p.instance !== "string" || typeof p.model !== "string" ||
        typeof p.description !== "string" || p.description.trim().length === 0 || [...p.description.trim()].length > 2000)
      throw new RpcError("invalid_params", "Choose an instance, model, and a description of 1–2,000 characters.");
    const description = p.description.trim();
    const hash = sha256Hex(JSON.stringify([p.instance, p.backendId, p.model, description]));
    const prior = this.records[op];
    if (prior) {
      if (prior.inputHash !== hash) throw new RpcError("conflict", "This operation id already names another generation.");
      return prior.operation;
    }
    const { instance, provider } = this.core.registry.usable(p.instance);
    const d = instance.descriptor;
    if (d.status !== "ready" || !d.capabilities.includes("imageGeneration") || !provider.generateProjectIcon ||
        d.imageGenerationBackend !== p.backendId || !d.models.some(m => m.id === p.model && !m.hidden))
      throw new RpcError("image_generation_tool_unavailable", "The selected generator or model is unavailable.");
    const receipt: Receipt = { operation: { opId: op, stage: "starting" }, inputHash: hash, at: Date.now() };
    this.records[op] = receipt;
    try { this.save(); } catch (e) { delete this.records[op]; throw e; }
    const ctrl = new AbortController();
    const promise = new Promise<void>(resolve => setImmediate(resolve)).then(async () => {
      try {
        if (ctrl.signal.aborted) return;
        receipt.operation.stage = "generating";
        this.publish(receipt);
        await this.core.registry.probe(p.instance);
        const live = this.core.registry.usable(p.instance);
        if (live.provider !== provider || live.instance.descriptor.status !== "ready" ||
            !live.instance.descriptor.capabilities.includes("imageGeneration") ||
            live.instance.descriptor.imageGenerationBackend !== p.backendId ||
            !live.instance.descriptor.models.some(m => m.id === p.model && !m.hidden))
          throw new RpcError("image_generation_tool_unavailable", "The selected generator or model changed.");
        ctrl.signal.throwIfAborted();
        const bytes = await provider.generateProjectIcon!(p.model, p.backendId ?? undefined, description, ctrl.signal);
        if (ctrl.signal.aborted) return;
        const output = this.core.uploads.storeProjectIcon(bytes);
        receipt.operation.output = { uploadId: output.uploadId, sha256: output.sha256, size: output.size };
        receipt.operation.stage = "ready";
        this.publish(receipt);
      } catch (e) {
        if (ctrl.signal.aborted) return;
        receipt.operation.stage = e instanceof RpcError && e.code === "outcome_unknown" ? "outcomeUnknown" : "failed";
        receipt.operation.errorCode = e instanceof RpcError ? e.code : "image_generation_failed";
        receipt.operation.errorMessage = e instanceof RpcError ? e.message : "Native generation failed.";
        this.publish(receipt);
      } finally { this.running.delete(op); this.core.activity.emit(); }
    });
    this.running.set(op, { ctrl, promise });
    this.core.activity.emit();
    // The acknowledgement is a copy of the persisted receipt, before the helper starts.
    return { ...receipt.operation };
  }
  methods(): Map<string, MethodHandler> {
    return new Map<string, MethodHandler>([
      ["projectIcon/generate", (_client, p) => this.generate(p as unknown as ProjectIconGenerateParams)],
      ["projectIcon/status", (_client, p) => this.receipt(p.opId).operation],
      ["projectIcon/cancel", (_client, p) => {
        this.id(p.opId);
        const rec = this.receipt(p.attemptId);
        this.running.get(rec.operation.opId)?.ctrl.abort();
        if (rec.operation.output) this.core.uploads.releaseProjectIcon(rec.operation.output.uploadId);
        delete rec.operation.output;
        rec.operation.stage = "cancelled";
        this.publish(rec);
        return rec.operation;
      }],
      ["projectIcon/release", (_client, p) => {
        this.id(p.opId);
        const rec = this.receipt(p.attemptId);
        if (rec.operation.output) {
          this.core.uploads.releaseProjectIcon(rec.operation.output.uploadId);
          delete rec.operation.output;
          rec.operation.stage = "expired";
          this.publish(rec);
        }
        return {};
      }],
    ]);
  }
}
