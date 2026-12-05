// Target-side durable acceptance receipts and temporary generation output.
import * as path from "node:path";
import type { Core } from "./core.js";
import type { MethodHandler } from "./client.js";
import type { ProjectIconOperation, ProjectIconGenerateParams } from "../protocol/generated/types.js";
import { RpcError } from "../protocol/rpc.js";
import type { Persistence } from "../util/persist.js";
import { OP_RETENTION_MS } from "./ops.js";
import { readJson, sha256Hex } from "../util/fsx.js";

type Receipt = { operation: ProjectIconOperation; inputHash: string; at: number };
type Mutation = { kind: "cancel" | "release"; attemptId: string; result: ProjectIconOperation | Record<string, never>; at: number };
type Receipts = { attempts: Record<string, Receipt>; mutations: Record<string, Mutation> };
const MAX_RECEIPTS = 4096;
export class ProjectIconGeneration {
  private readonly file: string;
  private readonly records: Record<string, Receipt>;
  private readonly mutations: Record<string, Mutation>;
  private readonly running = new Map<string, { ctrl: AbortController; promise: Promise<void> }>();
  private readonly reaper: NodeJS.Timeout;
  constructor(home: string, private readonly core: Core, private readonly persistence: Persistence) {
    this.file = path.join(home, "project-icon-generation.json");
    const stored = readJson<Receipts>(this.file);
    this.records = Object.assign(Object.create(null), stored?.attempts ?? {});
    this.mutations = Object.assign(Object.create(null), stored?.mutations ?? {});
    let changed = false;
    for (const { operation } of Object.values(this.records)) {
      if (operation.stage === "starting" || operation.stage === "generating") {
        operation.stage = "outcomeUnknown";
        operation.errorCode = "outcome_unknown";
        operation.errorMessage = "The target restarted while generation was running.";
        changed = true;
      }
    }
    this.reap();
    if (changed) this.save();
    this.reaper = setInterval(() => { try { this.reap(); } catch { /* Persistence reports write failures. */ } }, 60_000).unref();
  }
  get busy(): boolean { return this.running.size > 0; }
  async close(): Promise<void> {
    clearInterval(this.reaper);
    for (const [id, { ctrl }] of this.running) {
      const rec = this.records[id];
      if (rec && (rec.operation.stage === "starting" || rec.operation.stage === "generating")) {
        rec.operation.stage = "outcomeUnknown";
        rec.operation.errorCode = "outcome_unknown";
        rec.operation.errorMessage = "The target stopped during generation; the provider may still have accepted the turn.";
        this.publish(rec);
      }
      ctrl.abort();
    }
    await Promise.allSettled([...this.running.values()].map(x => x.promise));
  }
  private save(): void { this.persistence.replaceSync(this.file, "project icon receipts", JSON.stringify({ attempts: this.records, mutations: this.mutations })); }
  private publish(receipt: Receipt): void {
    receipt.at = Date.now();
    this.save();
    this.core.broadcast("projectIcon/progress", receipt.operation);
  }
  private reap(): void {
    let changed = false;
    const now = Date.now();
    for (const [id, rec] of Object.entries(this.records)) {
      if (rec.operation.output && now - rec.at > 15 * 60_000) {
        this.core.uploads.releaseProjectIcon(rec.operation.output.uploadId);
        delete rec.operation.output;
        rec.operation.stage = "expired";
        changed = true;
      }
      if (!this.running.has(id) && now - rec.at > OP_RETENTION_MS) { delete this.records[id]; changed = true; }
    }
    for (const [id, m] of Object.entries(this.mutations)) if (now - m.at > OP_RETENTION_MS) {
      delete this.mutations[id]; changed = true;
    }
    this.core.uploads.reapProjectIcons();
    if (changed) this.save();
  }
  private reserveReceipt(): void {
    this.reap();
    if (Object.keys(this.records).length + Object.keys(this.mutations).length >= MAX_RECEIPTS - 2)
      throw new RpcError("limit_exceeded", "Project icon operation receipt storage is full.");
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
    if (this.mutations[op]) throw new RpcError("conflict", "This operation id already names another mutation.");
    if (this.running.size) throw new RpcError("conflict", "Another project icon generation is still running on this target.");
    this.reserveReceipt();
    const { instance, provider } = this.core.registry.usable(p.instance);
    const d = instance.descriptor;
    if (d.status !== "ready" || !d.capabilities?.includes("imageGeneration") || !provider.generateProjectIcon ||
        d.imageGenerationBackend !== p.backendId || !d.models?.some(m => m.id === p.model && !m.hidden))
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
            !live.instance.descriptor.capabilities?.includes("imageGeneration") ||
            live.instance.descriptor.imageGenerationBackend !== p.backendId ||
            !live.instance.descriptor.models?.some(m => m.id === p.model && !m.hidden))
          throw new RpcError("image_generation_tool_unavailable", "The selected generator or model changed.");
        ctrl.signal.throwIfAborted();
        const bytes = await provider.generateProjectIcon!(p.model, p.backendId ?? undefined, description, ctrl.signal);
        if (ctrl.signal.aborted) return;
        if (!Buffer.isBuffer(bytes) || bytes.length === 0 || bytes.length > 8 * 1024 * 1024)
          throw new RpcError("limit_exceeded", "Generated output exceeds the project icon input limit.");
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
  private mutate(kind: "cancel" | "release", p: Record<string, unknown>): ProjectIconOperation | Record<string, never> {
    const op = this.id(p.opId);
    const id = this.id(p.attemptId);
    if (this.records[op]) throw new RpcError("conflict", "This id already names a generation.");
    const prior = this.mutations[op];
    if (prior) {
      if (prior.kind !== kind || prior.attemptId !== id) throw new RpcError("conflict", "This id already names another mutation.");
      return prior.result;
    }
    const rec = this.receipt(id);
    this.reap();
    if (Object.keys(this.records).length + Object.keys(this.mutations).length >= MAX_RECEIPTS)
      throw new RpcError("limit_exceeded", "Project icon operation receipt storage is full.");
    const output = rec.operation.output;
    const previous = { ...rec.operation };
    const active = this.running.has(id) && ["starting", "generating"].includes(rec.operation.stage);
    if (kind === "cancel") {
      delete rec.operation.output;
      rec.operation.stage = "cancelled";
      if (active) {
        rec.operation.errorCode = "outcome_unknown";
        rec.operation.errorMessage = "Cancelled for HIRD; the provider may still have accepted the generation.";
      }
    } else if (output) {
      delete rec.operation.output;
      rec.operation.stage = "expired";
    }
    const result: Mutation["result"] = kind === "cancel" ? { ...rec.operation } : {};
    this.mutations[op] = { kind, attemptId: id, result, at: Date.now() };
    try { this.publish(rec); } catch (e) {
      rec.operation = previous; delete this.mutations[op]; throw e;
    }
    if (kind === "cancel") this.running.get(id)?.ctrl.abort();
    if (output) this.core.uploads.releaseProjectIcon(output.uploadId);
    return result;
  }

  methods(): Map<string, MethodHandler> {
    return new Map<string, MethodHandler>([
      ["projectIcon/generate", (_client, p) => this.generate(p as unknown as ProjectIconGenerateParams)],
      ["projectIcon/status", (_client, p) => this.receipt(p.opId).operation],
      ["projectIcon/cancel", (_client, p) => this.mutate("cancel", p)],
      ["projectIcon/release", (_client, p) => this.mutate("release", p)],
    ]);
  }
}
