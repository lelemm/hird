// P488: export a hub-owned icon to the calling thread's private attachment directory.
import * as fs from "node:fs/promises";
import * as path from "node:path";
import { createHash, randomUUID } from "node:crypto";
import type { ClientSession } from "../session/client.js";
import type { ProjectIconResolveResult, ProjectIconReadResult } from "../protocol/generated/types.js";
import { RpcError } from "../protocol/rpc.js";

const LEASE = 15 * 60_000;
const SIZES = new Set(["original", "12", "16", "20", "24", "32", "40", "48", "64", "128", "256", "512", "all"]);
type Result = Record<string, unknown>;
type Transfer = { id: string; promise: Promise<Result>; started: number; done?: Result };
export class ProjectIconExports {
  private readonly transfers = new Map<string, Transfer>();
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
      .catch((e: unknown) => ({ state: "error", errorCode: hub.isClosed ? "caller_target_unavailable" :
        e instanceof RpcError ? e.code : "icon_export_failed", reason: hub.isClosed ? "Reconnect the calling target." : undefined }))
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
    const variants = resolved.variants.filter(v => size === "all" || size === v.variant);
    if (!variants.length) throw new RpcError("icon_export_failed", "The requested variant was not found.");
    const dir = path.join(directory(), `project-icon-${id}`);
    await fs.mkdir(dir, { mode: 0o700 });
    try {
      const files: Result[] = [];
      for (const variant of variants) {
        if (!SIZES.has(variant.variant) || variant.variant === "all" || variant.size <= 0 || variant.size > 70 * 1024 * 1024)
          throw new RpcError("icon_export_failed", "Invalid variant metadata.");
        const file = path.join(dir, `${variant.variant}.png`);
        const fd = await fs.open(file, "wx", 0o600);
        const hash = createHash("sha256");
        try {
          let offset = 0;
          while (offset < variant.size) {
            if (Date.now() - started > LEASE) throw new RpcError("transfer_expired", "Icon copy expired.");
            const limit = Math.min(8192, variant.size - offset);
            const result = await hub.requestHost("projectIcon/read", { caller, handle: resolved.handle,
              variant: variant.variant, offset, limit }, 20_000) as ProjectIconReadResult;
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
