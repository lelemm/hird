// P488: export a hub-owned icon to the calling thread's private attachment directory.
import * as fs from "node:fs/promises";
import * as path from "node:path";
import { createHash, randomUUID } from "node:crypto";
import type { ClientSession } from "../session/client.js";
import type { ProjectIconResolveResult, ProjectIconReadResult } from "../protocol/generated/types.js";
import { ensurePrivateDir } from "../session/uploads.js";
import { RpcError } from "../protocol/rpc.js";

const LEASE = 15 * 60_000;
const MAX_VARIANT_BYTES = 8 * 1024 * 1024;
const MAX_EXPORT_BYTES = Math.floor(9.5 * 1024 * 1024);
const SIZES = new Set(["original", "12", "16", "20", "24", "32", "40", "48", "64", "128", "256", "512", "all"]);
type Result = Record<string, unknown>;
type Transfer = { id: string; promise: Promise<Result>; started: number; done?: Result };
export class ProjectIconExports {
  private readonly transfers = new Map<string, Transfer>();
  private readonly chunkTails = new WeakMap<ClientSession, Promise<void>>();

  private async chunk(hub: ClientSession, params: Record<string, unknown>): Promise<ProjectIconReadResult> {
    const tail = this.chunkTails.get(hub) ?? Promise.resolve();
    let release!: () => void;
    const next = new Promise<void>(resolve => { release = resolve; });
    this.chunkTails.set(hub, next);
    await tail;
    try { return await hub.requestHost("projectIcon/read", params, 20_000) as ProjectIconReadResult; }
    finally { release(); }
  }
  async read(caller: string, hub: ClientSession | null, directory: () => string,
      params: Record<string, unknown>): Promise<Result> {
    if (params.transferId !== undefined) {
      const existing = this.transfers.get(caller);
      if (!existing || existing.id !== params.transferId || Date.now() - existing.started > LEASE)
        return { state: "error", errorCode: "transfer_not_found" };
      return this.wait(existing);
    }
    const prior = this.transfers.get(caller);
    if (prior && !prior.done && Date.now() - prior.started <= LEASE)
      return { state: "transferring", transferId: prior.id };
    if (!hub || hub.isClosed) return { state: "error", errorCode: "caller_target_unavailable", reason: "Reconnect the calling target." };
    if (!hub.view.features.allows("projectIconRead")) return { state: "error", errorCode: "capability_missing" };
    const size = String(params.size ?? "all");
    if (!SIZES.has(size) || (params.format !== undefined && params.format !== "png"))
      return { state: "error", errorCode: "invalid_params", reason: "Choose a supported square size, original or all; format png." };
    const selector = params.project;
    if (selector !== undefined) {
      if (!selector || typeof selector !== "object" || Array.isArray(selector))
        return { state: "error", errorCode: "invalid_params" };
      const p = selector as Record<string, unknown>;
      if (typeof p.id === "string" ? typeof p.target !== "string" || p.name !== undefined
          : typeof p.name !== "string" || (p.target !== undefined && typeof p.target !== "string"))
        return { state: "error", errorCode: "invalid_params", reason: "Use {target,id} or {name,target?}." };
    }
    const id = randomUUID();
    const transfer: Transfer = { id, started: Date.now(), promise: Promise.resolve({}) };
    transfer.promise = this.copy(caller, hub, directory, selector, params.cursor, size, id, transfer.started)
      .catch((e: unknown) => {
        const unavailable = hub.isClosed || (e instanceof RpcError && ["connection_closed", "not_initialized", "target_offline"].includes(e.code));
        return { state: "error", errorCode: unavailable ? "caller_target_unavailable" :
          e instanceof RpcError ? e.code : "icon_export_failed", reason: unavailable ? "Reconnect the calling target." : undefined };
      })
      .then(result => { transfer.done = result; return result; });
    this.transfers.set(caller, transfer);
    const timer = setTimeout(() => { if (this.transfers.get(caller) === transfer) this.transfers.delete(caller); }, LEASE).unref();
    void timer;
    return this.wait(transfer);
  }
  private async wait(t: Transfer): Promise<Result> {
    if (t.done) return t.done;
    let timeout: NodeJS.Timeout | undefined;
    try {
      return await Promise.race([t.promise, new Promise<Result>(resolve => {
        timeout = setTimeout(() => resolve({ state: "transferring", transferId: t.id }), 20_000).unref();
      })]);
    } finally { if (timeout) clearTimeout(timeout); }
  }
  private async copy(caller: string, hub: ClientSession, directory: () => string, project: unknown,
      cursor: unknown, size: string, id: string, started: number): Promise<Result> {
    const resolved = await hub.requestHost("projectIcon/resolve", { caller, project, cursor }, 20_000) as ProjectIconResolveResult;
    const selection = { matches: resolved.matches, total: resolved.total, cursor: resolved.cursor };
    if (resolved.errorCode) return { state: "error", errorCode: resolved.errorCode, ...selection };
    if (resolved.monogram !== undefined) return { state: "done", ...selection, kind: "monogram", text: resolved.monogram };
    if (!resolved.handle || !resolved.revision) throw new RpcError("icon_export_failed", "Invalid hub response.");
    const variants = (resolved.variants ?? []).filter(v => size === "all" || size === v.variant);
    if (!variants.length) throw new RpcError("icon_export_failed", "The requested variant was not found.");
    const variantIds = new Set<string>();
    let total = 0;
    for (const v of variants) {
      if (!SIZES.has(v.variant) || v.variant === "all" || variantIds.has(v.variant) ||
          !Number.isSafeInteger(v.size) || v.size <= 0 || v.size > MAX_VARIANT_BYTES ||
          !Number.isSafeInteger(v.width) || !Number.isSafeInteger(v.height) ||
          v.width < 1 || v.height < 1 || v.width > 4096 || v.height > 4096 ||
          (v.variant !== "original" && (v.width !== Number(v.variant) || v.height !== Number(v.variant))) ||
          !/^[a-f0-9]{64}$/.test(v.sha256))
        throw new RpcError("icon_export_failed", "Invalid variant metadata.");
      variantIds.add(v.variant);
      total += v.size;
    }
    if (size === "all" && variantIds.size !== SIZES.size - 1) throw new RpcError("icon_export_failed", "The hub did not provide every icon variant.");
    if (total > MAX_EXPORT_BYTES) throw new RpcError("limit_exceeded", "Export exceeds the icon byte budget.");
    const parent = directory();
    ensurePrivateDir(parent);
    const dir = path.join(parent, `project-icon-${id}`);
    await fs.mkdir(dir, { mode: 0o700 });
    try {
      const files: Result[] = [];
      for (const variant of variants) {
        const file = path.join(dir, `${variant.variant}.png`);
        const fd = await fs.open(file, "wx", 0o600);
        const hash = createHash("sha256");
        try {
          let offset = 0;
          while (offset < variant.size) {
            if (Date.now() - started > LEASE) throw new RpcError("transfer_expired", "Icon copy expired.");
            const limit = Math.min(8192, variant.size - offset);
            const result = await this.chunk(hub, { caller, handle: resolved.handle,
              variant: variant.variant, offset, limit });
            const bytes = Buffer.from(result.dataBase64, "base64");
            if (!bytes.length || bytes.length > limit || result.more !== (offset + bytes.length < variant.size))
              throw new RpcError("icon_export_failed", "Invalid icon byte range.");
            const wrote = await fd.write(bytes, 0, bytes.length, offset);
            if (wrote.bytesWritten !== bytes.length) throw new RpcError("icon_export_failed", "Short file write.");
            hash.update(bytes);
            offset += bytes.length;
          }
          if (hash.digest("hex") !== variant.sha256) throw new RpcError("icon_export_failed", "Icon digest did not match.");
        } finally { await fd.close(); }
        files.push({ ...variant, format: "png", path: file });
      }
      return { state: "done", kind: "icon", ...selection, revision: resolved.revision, files };
    } catch (e) { await fs.rm(dir, { recursive: true, force: true }); throw e; }
  }
}
