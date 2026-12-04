// A JSON-RPC client for the Codex app-server, over a WebSocket on the daemon's Unix control
// socket (an HTTP Upgrade on the socket, answered with 101). One instance is one connection;
// reconnecting is the provider's job.

import * as net from "node:net";
import type { Duplex } from "node:stream";
import WebSocket from "ws";
import { WebSocketInput, type DecodeBudget } from "../ingress-byte-stream.js";
import { Emitter } from "../../util/emitter.js";
import type { InitializeResponse, RpcId, RpcMessage } from "./wire.js";

const MAX_PAYLOAD = 256 * 1024 * 1024;

export class CodexRpcError extends Error {
  constructor(
    readonly method: string,
    readonly code: number | undefined,
    message: string,
    readonly data?: unknown,
  ) {
    super(message);
  }
}

/** Why a connection could not be opened. */
export type ConnectFailure = "absent" | "accessDenied" | "other";

export class ConnectError extends Error {
  constructor(
    readonly reason: ConnectFailure,
    message: string,
  ) {
    super(message);
  }
}

export interface ServerRequest {
  id: RpcId;
  method: string;
  params: unknown;
}

export interface ClientInfo {
  name: string;
  title: string | null;
  version: string;
}

export class CodexConnection {
  readonly notifications = new Emitter<{ method: string; params: unknown; takeCredit?: () => (() => void) | undefined }>();
  readonly requests = new Emitter<ServerRequest>();
  readonly closed = new Emitter<Error | null>();
  private nextId = 1;
  private pending = new Map<RpcId, { method: string; resolve: (v: unknown) => void; reject: (e: Error) => void }>();
  private isClosed = false;
  private initializingReply = false;

  private constructor(private readonly ws: WebSocket, private readonly intake?: WebSocketInput) {
    ws.on("message", (data) => {
      let release: (() => void) | undefined;
      try {
        release = intake?.takeMessageCredit();
        this.onMessage(data.toString(), release ? () => {
          const credit = release;
          release = undefined;
          return credit;
        } : undefined);
      } catch (error) {
        this.onClose(error instanceof Error ? error : new Error(String(error)));
      } finally {
        if (release) setImmediate(release);
      }
    });
    ws.on("close", () => this.onClose(null));
    ws.on("error", (e) => this.onClose(e));
  }

  /** Opens a WebSocket on the daemon control stream. */
  static open(socketPath: string, timeoutMs = 5000, createConnection = (): Duplex => net.connect(socketPath), decodeBudget?: DecodeBudget): Promise<CodexConnection> {
    return new Promise((resolve, reject) => {
      let settled = false;
      let intake: WebSocketInput | undefined;
      const ws = new WebSocket("ws://localhost/", {
        // ws only needs the byte stream. Its types require the TCP/IPC Socket subclass.
        createConnection: (() => {
          const source = createConnection();
          if (!decodeBudget) return source;
          intake = new WebSocketInput(source, decodeBudget, MAX_PAYLOAD);
          return intake.stream;
        }) as () => net.Socket,
        handshakeTimeout: timeoutMs,
        maxPayload: MAX_PAYLOAD,
        perMessageDeflate: false,
      } as WebSocket.ClientOptions);
      const fail = (e: NodeJS.ErrnoException) => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        ws.removeAllListeners();
        ws.on("error", () => {});
        try {
          ws.terminate();
        } catch {
          /* already gone */
        }
        const code = e.code ?? "";
        const reason: ConnectFailure =
          code === "ENOENT" || code === "ECONNREFUSED" ? "absent" : code === "EACCES" || code === "EPERM" ? "accessDenied" : "other";
        reject(new ConnectError(reason, `${socketPath}: ${e.message}`));
      };
      // The Windows stdio proxy is a Duplex without a native socket timeout.
      const timer = setTimeout(() => fail(new Error("timed out opening the Codex connection")), timeoutMs);
      timer.unref();
      ws.once("error", fail);
      ws.once("unexpected-response", (_req, res) => fail(Object.assign(new Error(`the socket answered HTTP ${res.statusCode}, not a WebSocket upgrade`), { code: "EPROTO" })));
      ws.once("open", () => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        ws.removeAllListeners();
        resolve(new CodexConnection(ws, intake));
      });
    });
  }

  get isOpen(): boolean {
    return !this.isClosed;
  }

  setReadGate(gate: (payloadBytes: number, signal: AbortSignal) => Promise<void>): void {
    this.intake?.setReadGate(gate);
  }

  /** `initialize`, then the `initialized` notification. */
  async initialize(client: ClientInfo, capabilities: Record<string, unknown>, beforeSubscribe?: (reply: InitializeResponse) => Promise<void>): Promise<InitializeResponse> {
    let release!: () => void;
    if (beforeSubscribe) {
      const ready = new Promise<void>((done) => { release = done; });
      this.intake?.setReadGate(() => this.initializingReply ? ready : Promise.resolve());
    }
    try {
      const reply = (await this.request("initialize", { clientInfo: client, capabilities })) as InitializeResponse;
      await beforeSubscribe?.(reply ?? {});
      this.notify("initialized");
      return reply ?? {};
    } finally {
      // The provider attaches its listeners and publishes the covered source before
      // the next carrier can be decoded.
      if (release) setImmediate(release);
    }
  }

  request(method: string, params?: unknown, timeoutMs = 120_000): Promise<unknown> {
    if (this.isClosed) return Promise.reject(new CodexRpcError(method, undefined, "the Codex connection is closed"));
    const id = this.nextId++;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        if (this.pending.delete(id)) reject(new CodexRpcError(method, undefined, `${method}: no reply from Codex within ${timeoutMs} ms`));
      }, timeoutMs);
      timer.unref?.();
      this.pending.set(id, {
        method,
        resolve: (v) => {
          clearTimeout(timer);
          resolve(v);
        },
        reject: (e) => {
          clearTimeout(timer);
          reject(e);
        },
      });
      this.send({ id, method, ...(params === undefined ? {} : { params }) });
    });
  }

  notify(method: string, params?: unknown): void {
    this.send({ method, ...(params === undefined ? {} : { params }) });
  }

  /** Answers a server request. */
  reply(id: RpcId, result: unknown): void {
    this.send({ id, result });
  }

  replyError(id: RpcId, code: number, message: string): void {
    this.send({ id, error: { code, message } });
  }

  close(): void {
    if (this.isClosed) return;
    try {
      this.ws.close();
    } catch {
      /* ignore */
    }
    this.onClose(null);
  }

  private send(msg: RpcMessage): void {
    if (this.isClosed) return;
    this.ws.send(JSON.stringify(msg));
  }

  private onMessage(text: string, takeCredit?: () => (() => void) | undefined): void {
    if (this.isClosed) return;
    let msg: RpcMessage;
    try {
      msg = JSON.parse(text) as RpcMessage;
    } catch {
      return; // not JSON: ignore rather than fail
    }
    if (!msg || typeof msg !== "object") return;
    if (typeof msg.method === "string") {
      if (msg.id !== undefined && msg.id !== null) this.requests.emit({ id: msg.id, method: msg.method, params: msg.params });
      else this.notifications.emit({ method: msg.method, params: msg.params, takeCredit });
      return;
    }
    if (msg.id === undefined || msg.id === null) return;
    const p = this.pending.get(msg.id);
    if (!p) return;
    this.pending.delete(msg.id);
    if (p.method === "initialize") this.initializingReply = true;
    if (msg.error) p.reject(new CodexRpcError(p.method, msg.error.code, msg.error.message ?? `${p.method} failed`, msg.error.data));
    else p.resolve(msg.result);
  }

  private onClose(err: Error | null): void {
    if (this.isClosed) return;
    this.isClosed = true;
    for (const [, p] of this.pending) p.reject(new CodexRpcError(p.method, undefined, "the Codex connection closed"));
    this.pending.clear();
    try {
      this.ws.terminate();
    } catch {
      /* ignore */
    }
    this.closed.emit(err);
  }
}
