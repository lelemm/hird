// Volatile, request-scoped file delivery for authenticated integrator channels.
// No bytes, listener addresses or credentials enter persistence.
import { randomBytes, timingSafeEqual } from "node:crypto";
import { createServer, type Server, type Socket } from "node:net";
import type { UploadMeta } from "./uploads.js";
import { RpcError } from "../protocol/rpc.js";

export const DIALOG_FILE_MAX = 64 * 1024 * 1024;
export const DIALOG_FILES_MAX = 128 * 1024 * 1024;
export const DIALOG_FILE_COUNT = 64;

export interface DialogFileStream {
  host: "127.0.0.1";
  port: number;
  token: string;
  expiresAt: string;
}

interface Entry {
  meta: UploadMeta;
  bytes: Buffer;
  expiry: NodeJS.Timeout;
  server?: Server;
  stream?: DialogFileStream;
  clients: Set<Socket>;
  consumed: boolean;
}

export class DialogFiles {
  private readonly entries = new Map<string, Entry>();
  private total = 0;

  constructor(private readonly stagingMs = 10 * 60_000, private readonly offerMs = 2 * 60_000,
    private readonly handshakeMs = 5_000, private readonly sendMs = 2 * 60_000) {}

  get size(): number { return this.total; }
  get count(): number { return this.entries.size; }

  put(meta: UploadMeta, bytes: Buffer): void {
    if (bytes.length !== meta.size || bytes.length > DIALOG_FILE_MAX || this.total + bytes.length > DIALOG_FILES_MAX ||
        this.entries.size >= DIALOG_FILE_COUNT)
      throw new RpcError("limit_exceeded", "Too many dialog files in memory.");
    const expiry = setTimeout(() => this.discard(meta.uploadId), this.stagingMs);
    expiry.unref();
    this.entries.set(meta.uploadId, { meta, bytes, expiry, clients: new Set(), consumed: false });
    this.total += bytes.length;
  }

  meta(id: string): UploadMeta | null {
    const entry = this.entries.get(id);
    return entry && !entry.consumed ? entry.meta : null;
  }

  stream(id: string): DialogFileStream | undefined {
    const entry = this.entries.get(id);
    return entry && !entry.consumed ? entry.stream : undefined;
  }

  async offer(id: string): Promise<void> {
    const entry = this.entries.get(id);
    if (!entry || entry.consumed) throw new RpcError("upload_not_found", "The selected dialog file has expired.");
    if (entry.stream) return;
    const token = randomBytes(32).toString("hex");
    const expected = Buffer.from(token + "\n", "ascii");
    const server = createServer(socket => {
      if (entry.consumed || entry.clients.size >= 8) { socket.destroy(); return; }
      entry.clients.add(socket);
      let received = Buffer.alloc(0);
      let handshake = setTimeout(() => socket.destroy(), this.handshakeMs);
      handshake.unref();
      socket.on("error", () => {}); // A disconnected peer is just an unavailable transfer.
      socket.on("close", () => {
        clearTimeout(handshake);
        entry.clients.delete(socket);
      });
      const authenticate = (chunk: Buffer) => {
        if (entry.consumed || received.length + chunk.length > expected.length) { socket.destroy(); return; }
        received = Buffer.concat([received, chunk]);
        if (received.length !== expected.length) return;
        if (!timingSafeEqual(received, expected)) { socket.destroy(); return; }
        socket.removeListener("data", authenticate);
        socket.pause();
        clearTimeout(handshake);
        entry.consumed = true;
        entry.stream = undefined; // Never release this credential again.
        clearTimeout(entry.expiry);
        server.close();
        for (const other of entry.clients) if (other !== socket) other.destroy();
        const release = () => this.discard(id);
        entry.expiry = setTimeout(() => { socket.destroy(); release(); }, this.sendMs);
        entry.expiry.unref();
        socket.setTimeout(this.handshakeMs * 3, () => socket.destroy());
        socket.once("close", release);
        // FIN after the binary bytes, with no JSON or framing on this socket.
        socket.end(entry.bytes, () => { entry.clients.delete(socket); release(); socket.destroySoon(); });
      };
      socket.on("data", authenticate);
    });
    server.maxConnections = 8;
    entry.server = server;
    try {
      await new Promise<void>((resolve, reject) => {
        server.once("error", reject);
        server.listen(0, "127.0.0.1", () => { server.removeListener("error", reject); resolve(); });
      });
      if (!this.entries.has(id)) { server.close(); throw new RpcError("upload_not_found", "The selected dialog file has expired."); }
      server.on("error", () => this.discard(id));
      server.unref();
      const address = server.address();
      if (!address || typeof address === "string") throw new Error("No TCP listener address");
      clearTimeout(entry.expiry);
      entry.expiry = setTimeout(() => this.discard(id), this.offerMs);
      entry.expiry.unref();
      entry.stream = { host: "127.0.0.1", port: address.port, token, expiresAt: new Date(Date.now() + this.offerMs).toISOString() };
    } catch {
      this.discard(id);
      throw new RpcError("upload_not_found", "Could not prepare a dialog file stream.");
    }
  }

  discard(id: string): void {
    const entry = this.entries.get(id);
    if (!entry) return;
    this.entries.delete(id);
    this.total -= entry.bytes.length;
    clearTimeout(entry.expiry);
    entry.stream = undefined;
    if (entry.server?.listening) entry.server.close();
    for (const client of entry.clients) client.destroy();
    entry.clients.clear();
    entry.bytes = Buffer.alloc(0);
  }

  discardRequest(requestId: string, keep: ReadonlySet<string>): void {
    for (const [id, entry] of this.entries) {
      if (entry.meta.dialog?.requestId === requestId && !keep.has(id)) this.discard(id);
    }
  }

  close(): void {
    for (const id of this.entries.keys()) this.discard(id);
  }
}
