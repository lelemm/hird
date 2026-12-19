import { recordBytes, recordTime } from "../util/load.js";
// One host connection, server role: framing, the frozen core, `initialize`, the dialect, and
// priority scheduling. The session layer above sees only domain values: it never
// learns the negotiated version (docs/09-compatibility.md#the-three-rules).

import type { Duplex } from "node:stream";
import { performance } from "node:perf_hooks";
import type {
  Capability,
  ClientInfo,
  DaemonBusy,
  DaemonInfo,
  HandoverState,
  HandoverWhen,
  TargetFacts,
  ThreadEventParams,
} from "./generated/types.js";
import { FROZEN_CORE_METHODS, METHODS, METHOD_INFO, NOTIFICATIONS, NOTIFICATION_INFO } from "./generated/constants.js";
import type { MethodInfo } from "./generated/constants.js";
import { FrameError, MAX_FRAME_LEN, encodeMessageFrame, type Frame } from "./frame.js";
import { choose, markSecret, CompressedFrameDecoder, FrameCompressor } from "./compression.js";
import { encodeMessageFrames, MessageChunks } from "./message-chunks.js";
import { decodeMessage, encodeMessage, MessageDecodeError, RpcError, type Message } from "./rpc.js";
import { Scheduler, type TrafficClass } from "./scheduler.js";
import { negotiate, NegotiationError, parseRange, select, supportedRange, type Negotiated } from "./negotiation.js";
import type { Dialect, FeatureSet } from "./dialect.js";
import { IndexStream } from "./index-stream.js";

/** What the daemon provides to the frozen core and to `initialize`. */
export interface FrozenCoreHost {
  /** Native PTY probe result, absent on hosts without a terminal backend. */
  terminalSupport?(): { unavailableReason?: string };
  entraSignInSupported?(): boolean;
  hubHostSupported?(): boolean;
  tailnetEnrollSupported?(): boolean;
  /** This distro's listener serves the header target `"windows"` (inside WSL only). */
  tailnetWindowsBridgeSupported?(): boolean;
  textSearchSupported?(): boolean;
  channelsSupported?(): boolean;
  daemonInfo(): DaemonInfo;
  targetFacts(): TargetFacts;
  busy(): DaemonBusy;
  /** Idempotent. "exiting": the connection closes once the answer is written. */
  handover(when: HandoverWhen): HandoverState;
}

/** What a negotiated connection hands its requests to. */
export interface SessionHandler {
  readonly subscriptionCount?: number;
  /** A request (never a frozen-core one). Return the domain result or throw RpcError. */
  handle(method: string, params: unknown): Promise<unknown> | unknown;
  /** A data frame on a stream this side receives. */
  onData?(stream: number, bytes: Buffer): void;
  /** A notification from the host other than `stream/credit`. */
  onNotification?(method: string, params: unknown): void;
  /** The connection ended. */
  onClose?(): void;
}

export interface ConnectionView {
  readonly client: ClientInfo;
  /** Wire features of the negotiated version (fold capabilities through it). */
  readonly features: FeatureSet;
  /** Whether this daemon adapts to an older client. */
  readonly peerIsOlder: boolean;
  /** Diagnostics only. */
  readonly label: string;
  notify(method: string, params: unknown): void;
  sendEvent(params: ThreadEventParams): boolean;
  /** Bytes queued but not yet handed to the transport, plus the transport's own buffer. */
  backlogBytes(): number;
  /** Calls `listener` once, when the outbound backlog is below the low-water mark. */
  whenWritable(listener: () => void): void;
  openStream(stream: number, credit: number, interactive?: boolean, opaque?: boolean): void;
  sendData(stream: number, bytes: Buffer, drained: () => void): void;
  cancelStream(stream: number): void;
  grantCredit(stream: number, bytes: number): void;
  /**
   * A request this daemon originates (the mesh: `mesh/relay`, `mesh/query`, `mesh/usage`).
   * Resolves with the host's result; rejects with an RpcError, or when the connection closes.
   */
  request(method: string, params: unknown, timeoutMs?: number): Promise<unknown>;
  close(): void;
}

const LOW_WATER = 64 * 1024;
/** Queued after the `initialize` answer: frames after it may be compressed, never the answer. */
const START_COMPRESSION = Buffer.alloc(0);
/** Ready frames are compressed together up to this many raw bytes. */
const BATCH_LIMIT = 64 * 1024;

function info(method: string): MethodInfo | undefined {
  return (METHOD_INFO as Record<string, MethodInfo>)[method];
}

function metricMethod(method?: string): string {
  if (!method) return "unmatched response";
  return Object.hasOwn(METHOD_INFO, method) || Object.hasOwn(NOTIFICATION_INFO, method) ? method : "other method";
}

export class ServerConnection implements ConnectionView {
  private readonly decoder = new CompressedFrameDecoder();
  /** Inbound frames wait while a compressed one is being decompressed (wire order). */
  private inflating = false;
  /** The encoder can register streams at initialize, but writes wait for the FIFO marker. */
  private compressionStarted = false;
  private encoder: FrameCompressor | null = null;
  /** Raw bytes taken from the scheduler and being compressed now; nothing else is written meanwhile. */
  private compressing = 0;
  private messageChunks: MessageChunks | null = null;
  private readonly scheduler = new Scheduler();
  private dialect: Dialect | null = null;
  /** Under the client feature `indexPatches` (P619): patches and coalescing of the index. */
  private indexStream: IndexStream | null = null;
  private negotiated: Negotiated | null = null;
  private session: SessionHandler | null = null;
  private clientInfo: ClientInfo = { name: "unknown", version: "unknown" };
  private closed = false;
  private closing = false;
  private waitingDrain = false;
  private bulkInFlight = false;
  private writableListeners: Array<() => void> = [];
  private closeListeners: Array<() => void> = [];
  /** Requests this daemon originated, by id (their own id space). */
  private outgoing = new Map<number, { method: string; resolve: (v: unknown) => void; reject: (e: Error) => void; timer: NodeJS.Timeout | null }>();
  private nextOutgoingId = 1;
  private readonly incoming = new Set<Promise<void>>();

  constructor(
    private readonly transport: Duplex,
    private readonly host: FrozenCoreHost,
    private readonly openSession: (view: ConnectionView) => SessionHandler,
    private readonly log: (line: string) => void = () => {},
  ) {
    transport.on("data", (chunk: Buffer) => this.onBytes(chunk));
    transport.on("drain", () => {
      this.waitingDrain = false;
      this.flush();
    });
    transport.on("error", (e) => this.log(`connection error: ${e.message}`));
    transport.on("close", () => this.teardown());
    transport.on("end", () => this.teardown());
  }

  get client(): ClientInfo {
    return this.clientInfo;
  }

  get features(): FeatureSet {
    return this.dialect!.features();
  }

  get peerIsOlder(): boolean {
    return this.negotiated?.peerIsOlder() ?? false;
  }

  get label(): string {
    return this.negotiated?.diagnosticLabel() ?? "not negotiated";
  }

  get isClosed(): boolean {
    return this.closed;
  }

  async waitForRequests(): Promise<void> {
    await Promise.allSettled([...this.incoming]);
  }

  onClose(listener: () => void): void {
    this.closeListeners.push(listener);
  }

  whenWritable(listener: () => void): void {
    this.writableListeners.push(listener);
    if (this.backlogBytes() < LOW_WATER) this.fireWritable();
  }

  private writableScheduled = false;

  private fireWritable(): void {
    if (this.writableScheduled || this.writableListeners.length === 0) return;
    this.writableScheduled = true;
    setImmediate(() => {
      this.writableScheduled = false;
      if (this.closed) return;
      const listeners = this.writableListeners;
      this.writableListeners = [];
      for (const l of listeners) l();
    });
  }

  // ── Inbound ────────────────────────────────────────────────────────────────────────────

  private onBytes(chunk: Buffer): void {
    if (this.closed) return;
    this.decoder.push(chunk);
    if (!this.inflating) this.drainInbound(performance.now());
  }

  /** Handles complete frames in wire order. A compressed one pauses this until its inner
   * frames are handled; everything after it waits. */
  private drainInbound(queuedAt: number): void {
    while (!this.closed) {
      let outer: ReturnType<CompressedFrameDecoder["next"]>;
      try {
        outer = this.decoder.next();
      } catch (e) {
        // Framing cannot resynchronise: close the stream.
        this.log(`fatal framing error: ${(e as FrameError).message}`);
        this.destroy();
        return;
      }
      if (!outer) return;
      if (outer.kind !== "compressed") {
        this.onFrame(outer, queuedAt);
        continue;
      }
      this.inflating = true;
      this.decoder.inflate(outer.payload).then(
        (frames) => {
          this.inflating = false;
          for (const frame of frames) {
            if (this.closed) return;
            this.onFrame(frame, queuedAt);
          }
          this.drainInbound(queuedAt);
        },
        (e: Error) => {
          this.log(`fatal framing error: ${e.message}`);
          this.destroy();
        },
      );
      return;
    }
  }

  private onFrame(physical: Frame, queuedAt: number): void {
    let frame: Frame | null;
    try {
      frame = this.messageChunks ? this.messageChunks.accept(physical) : physical;
    } catch (e) {
      this.log(`fatal message-fragment error: ${(e as Error).message}`);
      this.destroy();
      return;
    }
    if (!frame) return;
    if (frame.kind === "data") {
      recordTime("inbound queue data", queuedAt);
      recordBytes("inbound data", frame.bytes.length);
      if (this.session?.onData) {
        try {
          this.session.onData(frame.stream, frame.bytes);
        } catch (e) {
          this.log(`fatal data-stream error: ${(e as Error).message}`);
          this.destroy();
        }
      }
      return;
    }
    let message: Message;
    try {
      message = decodeMessage(frame.payload);
    } catch (e) {
      const err = e as MessageDecodeError;
      this.reply({ type: "error", id: err.id, error: { code: err.code, message: err.message } }, "control");
      return;
    }
    const method = message.type === "request" || message.type === "notification"
      ? message.method : typeof message.id === "number" ? this.outgoing.get(message.id)?.method : undefined;
    recordBytes(`inbound ${metricMethod(method)}`, frame.payload.length);
    recordTime("inbound queue message", queuedAt);
    this.onMessage(message);
  }

  private onMessage(message: Message): void {
    switch (message.type) {
      case "request": {
        const task = this.onRequest(message.id, message.method, message.params);
        this.incoming.add(task);
        void task.then(() => this.incoming.delete(task), (error: Error) => {
          this.incoming.delete(task);
          this.log(`request ${message.method} failed: ${error.message}`);
        });
        return;
      }
      case "notification":
        if (message.method === NOTIFICATIONS.STREAM_CREDIT) {
          const p = message.params as { stream?: unknown; bytes?: unknown };
          if (typeof p.stream === "number" && typeof p.bytes === "number") this.scheduler.grantCredit(p.stream, p.bytes);
          this.flush();
        } else if (this.session) {
          this.session.onNotification?.(message.method, this.dialect!.decodeParams(message.method, message.params));
        }
        return;
      case "response":
      case "error": {
        // An answer to a request this daemon originated (the mesh).
        const id = typeof message.id === "number" ? message.id : Number.NaN;
        const pending = this.outgoing.get(id);
        if (!pending) return;
        this.outgoing.delete(id);
        if (pending.timer) clearTimeout(pending.timer);
        if (message.type === "error") pending.reject(new RpcError(message.error.code, message.error.message, message.error.data));
        else pending.resolve(this.dialect ? this.dialect.decodeHostResult(pending.method, message.result) : message.result);
        return;
      }
      default:
        return;
    }
  }

  request(method: string, params: unknown, timeoutMs = 30000): Promise<unknown> {
    if (this.closed || this.closing || !this.dialect) return Promise.reject(new RpcError("not_initialized", "the host connection is not open"));
    const id = this.nextOutgoingId++;
    return new Promise<unknown>((resolve, reject) => {
      const timer =
        timeoutMs > 0
          ? setTimeout(() => {
              this.outgoing.delete(id);
              reject(new RpcError("timeout", `${method}: the host did not answer within ${Math.round(timeoutMs / 1000)} s`));
            }, timeoutMs)
          : null;
      timer?.unref?.();
      this.outgoing.set(id, { method, resolve, reject, timer });
      const cls = info(method)?.requestClass ?? "control";
      if (!this.reply({ type: "request", id, method, params: this.dialect!.encodeRequestParams(method, params ?? {}) }, cls)) {
        this.outgoing.delete(id);
        if (timer) clearTimeout(timer);
        reject(new RpcError("limit_exceeded", "request exceeds the connection's message limit"));
      }
    });
  }

  private responseClass(method: string): TrafficClass {
    return info(method)?.responseClass ?? "control";
  }

  private async onRequest(id: number | string, method: string, params: unknown): Promise<void> {
    if ((FROZEN_CORE_METHODS as readonly string[]).includes(method)) {
      this.frozenCore(id, method, params);
      return;
    }
    if (!this.session || !this.dialect) {
      this.reply(
        { type: "error", id, error: { code: "not_initialized", message: `${method} before a successful initialize` } },
        "control",
      );
      return;
    }
    try {
      const domain = this.dialect.decodeParams(method, params ?? {});
      const result = await this.session.handle(method, domain);
      if (this.closed) return;
      if (this.indexStream && method === METHODS.THREAD_LOOKUP) {
        // The hub reads a thread whose patch did not apply (P619): its next change goes whole,
        // so the patch base is the one this side sends, never the lookup's live view.
        for (const t of (result as { threads?: Array<{ id?: unknown }> } | undefined)?.threads ?? []) {
          if (t.id !== undefined) this.indexStream.forget(String(t.id));
        }
      }
      this.reply({ type: "response", id, result: this.dialect.encodeResult(method, result ?? {}) }, this.responseClass(method), method);
    } catch (e) {
      if (this.closed) return;
      const error =
        e instanceof RpcError
          ? e.toObject()
          : { code: "internal_error" as const, message: (e as Error)?.message ?? String(e) };
      if (!(e instanceof RpcError)) this.log(`internal error in ${method}: ${(e as Error)?.stack ?? e}`);
      this.reply({ type: "error", id, error }, "control", method);
    }
  }

  private frozenCore(id: number | string, method: string, params: unknown): void {
    switch (method) {
      case METHODS.INITIALIZE:
        this.initialize(id, params);
        return;
      case METHODS.DAEMON_STATUS: {
        const daemon = this.host.daemonInfo();
        this.reply(
          {
            type: "response",
            id,
            result: { build: daemon.build, protocol: supportedRange(), stateFormat: daemon.stateFormat, busy: this.host.busy() },
          },
          "control",
        );
        return;
      }
      case METHODS.DAEMON_HANDOVER: {
        const when = (params as { when?: unknown })?.when;
        if (when !== "idle" && when !== "now") {
          this.reply({ type: "error", id, error: { code: "invalid_params", message: "when must be \"idle\" or \"now\"" } }, "control");
          return;
        }
        const state = this.host.handover(when);
        this.reply({ type: "response", id, result: { state } }, "control");
        return;
      }
    }
  }

  private initialize(id: number | string, params: unknown): void {
    if (this.session) {
      this.reply({ type: "error", id, error: { code: "invalid_request", message: "already initialized" } }, "control");
      return;
    }
    const p = (params ?? {}) as { protocol?: unknown; client?: unknown; messageChunks?: unknown; workflowCards?: unknown; clientFeatures?: unknown; compression?: unknown };
    const remote = parseRange(p.protocol);
    const client = p.client as ClientInfo | undefined;
    if (!remote || !client || typeof client.name !== "string" || typeof client.version !== "string") {
      this.reply(
        { type: "error", id, error: { code: "invalid_params", message: "initialize needs protocol { min, max } and client { name, version }" } },
        "control",
      );
      return;
    }
    let negotiated: Negotiated;
    try {
      negotiated = negotiate(remote);
    } catch (e) {
      if (e instanceof NegotiationError) {
        this.reply({ type: "error", id, error: e.toErrorObject() }, "control");
        return;
      }
      throw e;
    }
    this.negotiated = negotiated;
    this.dialect = select(negotiated);
    this.dialect.setWorkflowCards(p.workflowCards === true);
    const threadFamilyRetention = Array.isArray(p.clientFeatures) && p.clientFeatures.includes("threadFamilyRetention");
    const threadFamilyDelete = threadFamilyRetention && Array.isArray(p.clientFeatures) && p.clientFeatures.includes("threadFamilyDelete");
    this.dialect.setThreadFamilyRetention(threadFamilyRetention, threadFamilyDelete);
    this.dialect.projectIconRead = Array.isArray(p.clientFeatures) && p.clientFeatures.includes("projectIconRead");
    this.dialect.meshProjects = Array.isArray(p.clientFeatures) && p.clientFeatures.includes("meshProjects");
    this.dialect.requestDismiss = Array.isArray(p.clientFeatures) && p.clientFeatures.includes("requestDismiss");
    this.dialect.threadWake = Array.isArray(p.clientFeatures) && p.clientFeatures.includes("threadWake");
    if (Array.isArray(p.clientFeatures) && p.clientFeatures.includes("indexPatches")) {
      this.indexStream = new IndexStream((method, wire) => {
        if (!this.closed) this.reply({ type: "notification", method, params: wire }, "control");
      });
    }
    if (client.name === "hird" && client.id
      && Array.isArray(p.clientFeatures) && p.clientFeatures.includes("messageSource")) {
      this.dialect.messageSourceClient = client.id;
    }
    this.clientInfo = client;
    const terminal = this.host.terminalSupport?.();
    const capabilities: Capability[] = ["portForward", "fileView", "fileBytes", "projectChangeFolder", "projectClone", "projectsFolder", "meshClone", "projectIconGenerate", "projectIconRead", "worktrees", "worktreeBase", "remoteDesktop", "projectDefaultTier", "targetBrowser", "targetBrowserSuggest", "targetBrowserLossless"];
    if (this.host.entraSignInSupported?.()) capabilities.push("entraSignIn");
    if (terminal && !terminal.unavailableReason) capabilities.push("terminal");
    capabilities.push("budgetTimeLimit", "transcription", "voiceCall", "voiceCallLanguage", "voiceCallPresence");
    if (this.host.hubHostSupported?.()) capabilities.push("hubHost", "hubHostRoutes");
    if (this.host.tailnetEnrollSupported?.()) capabilities.push("tailnetEnroll", "sshKeyRemove", "tailnetProbe");
    if (this.host.tailnetEnrollSupported?.() && this.host.tailnetWindowsBridgeSupported?.()) capabilities.push("tailnetWindowsBridge");
    if (this.host.textSearchSupported?.()) capabilities.push("textSearch");
    if (this.host.channelsSupported?.()) capabilities.push("channels", "dialogFiles");
    if (threadFamilyRetention) capabilities.push("threadFamilyRetention");
    if (threadFamilyDelete) capabilities.push("threadFamilyDelete");
    if (this.dialect.messageSourceClient) capabilities.push("messageSource");
    if (this.dialect.threadWake) capabilities.push("threadWake");
    if (this.dialect.requestDismiss) capabilities.push("requestDismiss");
    capabilities.push("schedules", "scheduleForgeEvents", "dashboards");
    const compression = choose(p.compression);
    if (this.indexStream) capabilities.push("indexPatches");
    const result = {
      protocol: negotiated.answer(),
      ...(p.messageChunks === true ? { messageChunks: true } : {}),
      ...(compression ? { compression } : {}),
      features: this.dialect.features().fold(capabilities),
      terminalUnavailableReason: terminal?.unavailableReason,
      schemaHash: this.dialect.schemaHash(),
      daemon: this.host.daemonInfo(),
      target: this.host.targetFacts(),
    };
    // The host sends 0x03 only after it reads this answer; this side compresses only what is
    // written after the answer itself (the marker follows it in the FIFO control queue).
    if (compression) {
      this.decoder.enable(compression);
      this.encoder = new FrameCompressor(compression);
    }
    this.reply({ type: "response", id, result }, "control");
    if (compression) this.scheduler.pushFrame("control", START_COMPRESSION);
    if (p.messageChunks === true) this.messageChunks = new MessageChunks();
    this.session = this.openSession(this);
  }

  // ── Outbound ───────────────────────────────────────────────────────────────────────────

  private reply(message: Message, cls: TrafficClass, replyTo?: string): boolean {
    if (this.closed) return false;
    let frames: Buffer[];
    try {
      const lane = this.messageChunks ? (cls === "control" ? 0 : 1) : null;
      frames = encodeMessageFrames(encodeMessage(message), lane);
    } catch (e) {
      if (!(e instanceof FrameError)) throw e;
      if (message.type !== "response" && message.type !== "error") {
        this.log(`cannot send ${message.method}: ${e.message}`);
        return false;
      }
      const error: Message = { type: "error", id: message.id, error: { code: "limit_exceeded", message: "result exceeds the connection's message limit" } };
      const payload = encodeMessage(error);
      if (Buffer.byteLength(payload) >= MAX_FRAME_LEN) {
        this.log("cannot send an error with an oversized request id");
        return false;
      }
      frames = [encodeMessageFrame(payload)];
    }
    const method = message.type === "request" || message.type === "notification" ? message.method : replyTo;
    let bytes = 0;
    for (const frame of frames) {
      bytes += frame.length;
      if (replyTo === METHODS.DESKTOP_ENTRA_SIGN_IN) markSecret(frame);
      this.scheduler.pushFrame(cls, frame);
    }
    recordBytes(`outbound ${metricMethod(method)}`, bytes);
    this.flush();
    return true;
  }

  notify(method: string, params: unknown): boolean {
    if (!this.dialect || this.closed) return false;
    if (this.indexStream && (method === NOTIFICATIONS.THREAD_UPDATED || method === NOTIFICATIONS.THREAD_REMOVED)) {
      const wire = this.dialect.encodeNotification(method, params) as never;
      if (method === NOTIFICATIONS.THREAD_UPDATED) this.indexStream.updated(wire);
      else this.indexStream.removed(wire);
      return true;
    }
    const cls = (NOTIFICATION_INFO as Record<string, { class: TrafficClass }>)[method]?.class ?? "control";
    return this.reply({ type: "notification", method, params: this.dialect.encodeNotification(method, params) }, cls);
  }

  sendEvent(params: ThreadEventParams): boolean {
    return this.notify(NOTIFICATIONS.THREAD_EVENT, params);
  }

  openStream(stream: number, credit: number, interactive = false, opaque = false): void {
    this.scheduler.openStream(stream, credit, interactive);
    this.encoder?.setOpaque(stream, opaque);
  }

  sendData(stream: number, bytes: Buffer, drained: () => void): void {
    this.scheduler.sendData(stream, bytes, drained);
    this.flush();
  }

  cancelStream(stream: number): void {
    this.scheduler.cancelStream(stream);
    this.encoder?.setOpaque(stream, false);
  }

  grantCredit(stream: number, bytes: number): void {
    this.notify(NOTIFICATIONS.STREAM_CREDIT, { stream, bytes });
  }

  backlogBytes(): number {
    return this.scheduler.pendingControlBytes() + this.scheduler.pendingBulkBytes() + this.compressing + (this.transport.writableLength ?? 0);
  }

  transportLoad() {
    return { subscriptions: this.session?.subscriptionCount ?? 0, scheduler: this.scheduler.backlog(), writableBytes: this.transport.writableLength };
  }

  /** Writes frames while the transport takes them. Bulk frames go one at a time. */
  private flush(): void {
    if (this.closed) return;
    while (!this.waitingDrain && !this.bulkInFlight && this.compressing === 0) {
      const next = this.scheduler.next();
      if (!next) break;
      if (next.bytes === START_COMPRESSION) {
        this.compressionStarted = true;
        continue;
      }
      if (this.compressionStarted) {
        this.flushCompressed(next);
        continue;
      }
      if (next.class !== "control") {
        this.writeTracked(next.bytes, next.class, next.bytes.length);
      } else if (!this.transport.write(next.bytes)) {
        this.waitingDrain = true;
      }
    }
    if (this.closing && this.scheduler.isIdle() && !this.bulkInFlight && this.compressing === 0) {
      this.transport.end();
      return;
    }
    if (this.backlogBytes() < LOW_WATER) this.fireWritable();
  }

  /** A frame other than control: one in flight at a time, timed for chunk sizing. */
  private writeTracked(bytes: Buffer | Buffer[], cls: "bulk" | "interactive", rawLen: number): void {
    this.bulkInFlight = true;
    const started = performance.now();
    const parts = Array.isArray(bytes) ? bytes : [bytes];
    let ok = true;
    parts.forEach((part, i) => {
      const last = i === parts.length - 1;
      ok = this.transport.write(part, last ? () => {
        this.bulkInFlight = false;
        if (cls === "bulk") this.scheduler.onWritten(rawLen, performance.now() - started);
        this.flush();
      } : undefined) && ok;
    });
    if (!ok) this.waitingDrain = true;
  }

  /**
   * Compressed writing: the frames ready now (up to BATCH_LIMIT raw bytes, in the scheduler's
   * order; a bulk or interactive frame ends the batch and is tracked as before) are compressed
   * on the thread pool, then written. Nothing else is taken from the scheduler meanwhile, so the
   * order holds and the scheduler still picks at every write. Nothing waits for more input.
   */
  private flushCompressed(first: { bytes: Buffer; class: "control" | "bulk" | "interactive" }): void {
    const batch = [first.bytes];
    let rawLen = first.bytes.length;
    let tracked: "bulk" | "interactive" | null = first.class === "control" ? null : first.class;
    while (!tracked && rawLen < BATCH_LIMIT) {
      const more = this.scheduler.next();
      if (!more) break;
      if (more.bytes === START_COMPRESSION) continue;
      batch.push(more.bytes);
      rawLen += more.bytes.length;
      if (more.class !== "control") tracked = more.class;
    }
    this.compressing = rawLen;
    this.encoder!.encode(batch).then(
      (wire) => {
        this.compressing = 0;
        if (this.closed) return;
        let wireLen = 0;
        for (const part of wire) wireLen += part.length;
        recordBytes("outbound compressed wire", wireLen);
        if (tracked) {
          this.writeTracked(wire, tracked, rawLen);
        } else {
          for (const part of wire) {
            if (!this.transport.write(part)) this.waitingDrain = true;
          }
        }
        this.flush();
      },
      (e: Error) => {
        this.compressing = 0;
        this.log(`fatal compression error: ${e.message}`);
        this.destroy();
      },
    );
  }

  /** Closes once everything queued is written. */
  close(): void {
    if (this.closed || this.closing) return;
    this.indexStream?.flush();
    this.closing = true;
    this.flush();
  }

  destroy(): void {
    this.transport.destroy();
    this.teardown();
  }

  private teardown(): void {
    if (this.closed) return;
    this.closed = true;
    this.encoder?.close();
    this.decoder.close();
    this.indexStream?.close();
    for (const p of this.outgoing.values()) {
      if (p.timer) clearTimeout(p.timer);
      p.reject(new RpcError("connection_closed", `${p.method}: the host connection closed`));
    }
    this.outgoing.clear();
    this.session?.onClose?.();
    for (const l of this.closeListeners) l();
  }
}
