// Each integrator channel can hold one socket at a time. Dialog decisions and
// delivery receipts outlive that socket, and pending dialogs outlive thread-journal trimming.

import * as fs from "node:fs";
import * as path from "node:path";
import type { Socket } from "node:net";
import type {
  ChannelRegisteredParams,
  DialogOpenResult,
  DialogResultParams,
  DialogStatusResult,
  InboxListResult,
  Item,
  RequestItem,
  RequestResolution,
} from "../protocol/generated/types.js";
import { METHODS, NOTIFICATIONS } from "../protocol/generated/constants.js";
import { RpcError } from "../protocol/rpc.js";
import { ensureDir, nowIso, randomId } from "../util/fsx.js";
import type { Persistence } from "../util/persist.js";
import { recoveryJson, RecoveryError } from "../util/recovery.js";
import type { ClientLink } from "./core.js";
import type { UploadStore } from "./uploads.js";
import { CHANNEL_LINE_BYTES, parse, parseAnswer, parseOpen, registration, withdrawal } from "./dialog-layout.js";

type Dialog = Extract<RequestItem, { requestKind: "dialog" }>;

interface DialogRecord {
  item: Dialog & Pick<Item, "id" | "turnId" | "status" | "startedAt">;
  threadId?: string;
  integratorId: string;
  result?: DialogResultParams;
  delivered?: boolean;
}

interface Receipt {
  channelId: string;
  result: DialogResultParams;
  delivered?: boolean;
}

type StoredDialog = DialogRecord | Receipt;

interface ChannelIdentity {
  info: ChannelRegisteredParams;
  seen: Map<string, string>;
  outbox: Set<string>;
}

interface Channel {
  identity: ChannelIdentity;
  sent: Set<string>;
  writing: boolean;
  writeResult(params: DialogResultParams, written: (error?: Error | null) => void): boolean;
}

interface ChannelHooks {
  thread(id?: string, nativeThreadId?: string): { id: string; turnId: string } | undefined;
  publishThread(threadId: string, item: Item, started: boolean): Promise<void>;
  threadChanged(threadId: string): void;
  broadcast(method: string, params: unknown): void;
  activity(): void;
  log(line: string): void;
}

const REQUEST_PREFIX = "dialog-";
// Keep a complete inbox or thread pending-request snapshot within messageChunks' 32 MiB bound.
const PENDING_BYTES_LIMIT = 16 * 1024 * 1024;
const CHANNEL_LIMIT = 256;
const RPC_CODES = new Map([
  ["parse_error", -32700], ["invalid_request", -32600], ["method_not_found", -32601], ["invalid_params", -32602],
]);

function rpcError(reason: string, message: string) {
  return { code: RPC_CODES.get(reason) ?? -32000, message, data: { reason } };
}

function isObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

export class Channels {
  private tail: Promise<unknown> = Promise.resolve();
  private stopping = false;
  private queuedBytes = 0;
  private readonly dir: string;
  private readonly identities = new Map<string, ChannelIdentity>();
  private readonly channels = new Map<string, Channel>();
  // Secrets waiting for their first socket write exist only in this daemon's memory.
  private readonly secrets = new Map<string, NonNullable<DialogResultParams["values"]>>();
  private readonly pending = new Map<string, DialogRecord>();
  private pendingBytes = 0;

  constructor(home: string, private readonly hooks: ChannelHooks, private readonly persistence: Persistence, private readonly uploads?: UploadStore) {
    this.dir = path.join(home, "dialogs");
    ensureDir(this.dir, 0o700);
  }

  private save(id: string, item: unknown): void {
    this.persistence.replaceSync(this.file(id), "dialogs", JSON.stringify(item));
  }

  private readDialog(id: string): StoredDialog | undefined {
    const file = this.file(id);
    const record = recoveryJson<StoredDialog>(file);
    if (record === undefined) return;
    if (!isObject(record)) throw new RecoveryError(file, "invalid dialog record");
    if ("item" in record) {
      const item = record.item;
      if (!isObject(item) || item.requestId !== id || typeof record.integratorId !== "string" || item.requestKind !== "dialog" ||
        typeof item.state !== "string" || !isObject(item.layout) || !isObject(item.source) || typeof item.source.channelId !== "string") {
        throw new RecoveryError(file, "invalid dialog item");
      }
    } else if (typeof record.channelId !== "string" || !isObject(record.result) || typeof record.result.requestId !== "string") {
      throw new RecoveryError(file, "invalid dialog receipt");
    }
    if (record.result !== undefined && (!isObject(record.result) || typeof record.result.requestId !== "string")) {
      throw new RecoveryError(file, "invalid dialog result");
    }
    return record;
  }

  get connected(): number {
    return this.channels.size;
  }

  get waiting(): number {
    return this.pending.size;
  }

  private file(id: string): string {
    return path.join(this.dir, `${id}.json`);
  }

  private remember(info: ChannelRegisteredParams): ChannelIdentity {
    const identity = { info, seen: new Map<string, string>(), outbox: new Set<string>() };
    this.identities.set(info.channelId, identity);
    return identity;
  }

  /** Restore durable channel identities and decisions. Every connection starts disconnected. */
  async restore(): Promise<void> {
    const files = fs.readdirSync(this.dir);
    for (const file of files) {
      if (!/^channel-[A-Za-z0-9_-]+\.json$/.test(file)) continue;
      const name = path.join(this.dir, file);
      const info = recoveryJson<ChannelRegisteredParams>(name);
      if (info === undefined) continue;
      if (!isObject(info) || info.channelId !== file.slice(0, -".json".length) || typeof info.name !== "string") {
        throw new RecoveryError(name, "invalid integrator channel identity");
      }
      this.remember(info);
    }
    for (const file of files) {
      if (!/^dialog-[A-Za-z0-9_-]+\.json$/.test(file)) continue;
      const id = file.slice(0, -".json".length);
      const stored = this.readDialog(id);
      if (!stored) continue;
      if (!("item" in stored)) {
        const channel = this.identities.get(stored.channelId);
        channel?.seen.set(stored.result.requestId, id);
        if (!stored.delivered) channel?.outbox.add(id);
        continue;
      }
      const source = stored.item.source;
      let channel = this.identities.get(source.channelId);
      if (!channel) {
        // Dialogs written before resumable channels carried their source on the item.
        this.save(source.channelId, source);
        channel = this.remember(source);
      }
      channel.seen.set(stored.integratorId, id);
      if (stored.item.state !== "pending") {
        stored.result ??= this.oldResult(stored);
        if (!stored.delivered) channel.outbox.add(id);
      }
      stored.item.channelOpen = false;
      if (stored.threadId && !this.hooks.thread(stored.threadId)) delete stored.threadId;
      await this.store(stored, false);
    }
  }

  private oldResult(record: DialogRecord): DialogResultParams {
    const answer = record.item.resolution?.answer;
    if (answer?.requestKind === "dialog" && !answer.cancelled) {
      return { requestId: record.integratorId, outcome: "answered", action: answer.action, values: answer.values };
    }
    return { requestId: record.integratorId, outcome: record.item.state === "unknown" ? "unknown" : "cancelled" };
  }

  private asRequest(record: DialogRecord): Dialog {
    const { id: _id, turnId: _turnId, status: _status, startedAt: _startedAt, ...request } = record.item;
    return request;
  }

  private async store(record: DialogRecord, started: boolean, committed?: () => void): Promise<void> {
    const { item } = record;
    const id = item.requestId;
    const previous = this.pending.get(id);
    const previousBytes = previous ? Buffer.byteLength(JSON.stringify(previous)) : 0;
    const pending = item.state === "pending";
    const bytes = pending ? Buffer.byteLength(JSON.stringify(record)) : 0;
    if (started && this.pendingBytes + bytes > PENDING_BYTES_LIMIT) {
      throw new RpcError("limit_exceeded", "The target already has too much pending dialog content.");
    }
    // The record is authoritative before the request is visible, whether it is projected
    // into a thread journal or into the inbox. No secret answer enters this record.
    this.save(id, record);
    committed?.();
    if (record.threadId) await this.hooks.publishThread(record.threadId, { ...item, kind: "request" }, started);
    this.pendingBytes += bytes - previousBytes;
    if (pending) this.pending.set(id, record);
    else this.pending.delete(id);
    if (record.threadId) this.hooks.threadChanged(record.threadId);
    else this.hooks.broadcast(NOTIFICATIONS.INBOX_UPDATED, { request: this.asRequest(record) });
    this.hooks.activity();
    if (record.result) {
      // After the terminal item has been published, retain only the decision and its
      // delivery receipt. A crash before compaction replays the terminal item.
      const receipt: Receipt = { channelId: item.source.channelId, result: record.result, delivered: record.delivered };
      try {
        this.save(id, receipt);
      } catch {
        this.hooks.log(`Could not compact the completed dialog record ${id}.`);
      }
    }
  }

  inbox(): InboxListResult {
    return {
      requests: [...this.pending.values()].filter((record) => !record.threadId).map((record) => this.asRequest(record)),
      channels: [...this.channels.values()].map((channel) => channel.identity.info),
    };
  }

  threadHasPending(threadId: string): boolean {
    for (const record of this.pending.values()) if (record.threadId === threadId) return true;
    return false;
  }

  threadItems(threadId: string): Item[] {
    return [...this.pending.values()].filter((record) => record.threadId === threadId).map(({ item }) => ({ ...item, kind: "request" }));
  }

  /** Preserve outstanding dialogs when the user deletes their thread. */
  threadRemoved(threadId: string): Promise<void> {
    return this.run(async () => {
      for (const record of this.pending.values()) {
        if (record.threadId !== threadId) continue;
        const moved = { ...record };
        delete moved.threadId;
        await this.store(moved, false);
      }
    });
  }

  /** Called only on the authenticated hub connection, never on the integrator socket. */
  validateUploadScope(raw: unknown): { requestId: string; inputId: string } {
    if (!isObject(raw) || typeof raw.requestId !== "string" || typeof raw.inputId !== "string")
      throw new RpcError("invalid_params", "Invalid dialog file scope.");
    const record = this.pending.get(raw.requestId);
    if (!record) throw new RpcError("request_not_pending", "This dialog is no longer pending.");
    const node = this.fileInputs(record.item.layout).find(n => n.id === raw.inputId && !n.disabled);
    if (!node) throw new RpcError("invalid_params", "This dialog has no enabled file input with that ID.");
    return { requestId: raw.requestId, inputId: raw.inputId };
  }

  discardPendingUpload(uploadId: string): Promise<void> {
    return this.run(() => {
      const scope = this.uploads?.meta(uploadId)?.dialog;
      if (!scope) return;
      const record = this.pending.get(scope.requestId);
      if (record && this.fileInputs(record.item.layout).some(n => n.id === scope.inputId && !n.disabled)) {
        this.uploads?.discardDialogFile(uploadId);
      }
    });
  }

  private fileInputs(layout: unknown): Array<{ id: string; disabled?: boolean }> {
    if (!isObject(layout)) return [];
    if (layout.type === "fileInput" && typeof layout.id === "string") return [{ id: layout.id, disabled: layout.disabled === true }];
    return Array.isArray(layout.children) ? layout.children.flatMap(n => this.fileInputs(n)) : [];
  }

  respond(threadId: string | undefined, requestId: unknown, raw: unknown, client: ClientLink): Promise<void> {
    return this.run(() => this.respondNow(threadId, requestId, raw, client));
  }

  private async respondNow(threadId: string | undefined, requestId: unknown, raw: unknown, client: ClientLink): Promise<void> {
    const record = typeof requestId === "string" ? this.pending.get(requestId) : undefined;
    if (!record) throw new RpcError("request_not_pending", "This dialog has already been answered or dismissed.");
    if (record.threadId !== threadId) throw new RpcError("request_not_found", "This dialog is in a different request scope.");
    const { answer, recorded } = parseAnswer(raw, record.item.layout);
    const resolution: RequestResolution = {
      by: "client",
      clientId: client.key,
      ...(client.host ? { clientHost: client.host } : {}),
      at: nowIso(),
      answer: { ...recorded, requestKind: "dialog" },
    };
    const values = recorded.values ?? {};
    const fileIds = new Set(this.fileInputs(record.item.layout).map(n => n.id));
    const files = Object.entries(answer.values ?? {}).filter(([id]) => fileIds.has(id));
    // Verify every reference before offering any bytes. A normal upload or one
    // picked for another request/field can never be substituted.
    for (const [id, uploadId] of files) {
      const meta = typeof uploadId === "string" ? this.uploads?.meta(uploadId) : null;
      if (!meta || meta.dialog?.requestId !== record.item.requestId || meta.dialog.inputId !== id || !this.uploads!.present(meta.uploadId))
        throw new RpcError("invalid_params", "The selected file is unavailable or belongs to another dialog input.");
    }
    // Only create loopback listeners for explicitly submitted references. No credential is written to disk.
    for (const [, uploadId] of files) await this.uploads!.dialogFiles.offer(uploadId as string);
    const deliveredFiles = Object.fromEntries(files.map(([id, uploadId]) => {
      const meta = this.uploads!.meta(uploadId as string)!;
      return [id, { fileId: meta.uploadId, name: meta.name, size: meta.size, sha256: meta.sha256 }];
    }));
    const secrets = Object.fromEntries(Object.entries(answer.values ?? {}).filter(([id]) => !fileIds.has(id) && !Object.hasOwn(values, id)));
    const result: DialogResultParams = answer.cancelled
      ? { requestId: record.integratorId, outcome: "cancelled" }
      : { requestId: record.integratorId, outcome: "answered", action: answer.action, values: { ...values, ...deliveredFiles } };
    await this.finish(record, result, resolution, secrets);
  }

  isDialogId(id: unknown): boolean {
    return typeof id === "string" && id.startsWith(REQUEST_PREFIX);
  }

  private async finish(
    record: DialogRecord, result: DialogResultParams, resolution?: RequestResolution,
    secrets: NonNullable<DialogResultParams["values"]> = {},
  ): Promise<void> {
    await this.store({
      ...record,
      result,
      item: {
        ...record.item,
        state: resolution ? "resolved" : "expired",
        status: "completed",
        ...(resolution ? { resolution } : {}),
      },
    }, false);
    const id = record.item.requestId;
    if (this.fileInputs(record.item.layout).length) this.cleanupFiles(id, result);
    if (Object.keys(secrets).length) this.secrets.set(id, secrets);
    const channelId = record.item.source.channelId;
    this.identities.get(channelId)!.outbox.add(id);
    const live = this.channels.get(channelId);
    if (live) this.flushResults(live);
  }

  private cleanupFiles(id: string, result: DialogResultParams): void {
    const keep = new Set(Object.values(result.values ?? {}).flatMap(v => isObject(v) && typeof v.fileId === "string" ? [v.fileId] : []));
    try { this.uploads?.discardDialog(id, keep); }
    catch { this.hooks.log("Could not clean up a dialog's temporary files."); }
  }

  private takeResult(id: string, result: DialogResultParams): DialogResultParams {
    const secrets = this.secrets.get(id);
    this.secrets.delete(id);
    const values = Object.fromEntries(Object.entries(result.values ?? {}).map(([key, value]) => {
      if (!isObject(value) || typeof value.fileId !== "string") return [key, value];
      const scope = this.uploads?.meta(value.fileId)?.dialog;
      const stream = scope?.requestId === id && scope.inputId === key ? this.uploads?.dialogFiles.stream(value.fileId) : undefined;
      return [key, { ...value, available: !!stream, ...(stream ? { stream } : {}) }];
    }));
    return secrets || result.values ? { ...result, values: { ...values, ...secrets } } : result;
  }

  private flushResults(channel: Channel): void {
    const { info, outbox } = channel.identity;
    if (channel.writing || this.channels.get(info.channelId) !== channel) return;
    try {
      for (const id of outbox) {
        if (channel.sent.has(id)) continue;
        const receipt = this.readDialog(id);
        if (!receipt?.result || receipt.delivered) continue;
        channel.sent.add(id);
        channel.writing = channel.writeResult(this.takeResult(id, receipt.result), (error) => {
          channel.writing = false;
          if (error) return;
          try {
            this.save(id, { ...receipt, delivered: true });
            outbox.delete(id);
          } catch {
            // A future connection may be sent the redacted decision again.
            this.hooks.log(`Could not mark dialog result ${id} as delivered.`);
          }
          this.flushResults(channel);
        });
        return;
      }
    } catch {
      this.hooks.log(`Could not read results for channel ${info.channelId}.`);
    }
  }

  private async register(raw: unknown, writeResult: Channel["writeResult"]): Promise<Channel> {
    const { resume, ...params } = parse(registration, raw);
    if (resume && this.channels.has(resume)) throw new RpcError("channel_busy", "That channel already has a live connection.");
    if (this.channels.size >= CHANNEL_LIMIT) throw new RpcError("limit_exceeded", "Too many integrator channels are connected.");
    let identity: ChannelIdentity;
    if (resume) {
      const existing = this.identities.get(resume);
      if (!existing) throw new RpcError("channel_not_found", "That channel is unknown on this target.");
      identity = existing;
    } else {
      const info: ChannelRegisteredParams = { ...params, channelId: randomId("channel-", 16) };
      this.save(info.channelId, info);
      identity = this.remember(info);
    }
    const channel: Channel = { identity, writeResult, sent: new Set(), writing: false };
    this.channels.set(identity.info.channelId, channel);
    this.hooks.broadcast(NOTIFICATIONS.CHANNEL_REGISTERED, identity.info);
    if (resume) await this.setChannelOpen(channel, true);
    this.hooks.activity();
    return channel;
  }

  private async open(channel: Channel, raw: unknown): Promise<DialogOpenResult> {
    const { requestId: integratorId } = parse(withdrawal, raw);
    if (channel.identity.seen.has(integratorId)) throw new RpcError("duplicate_request", "This requestId was already used on this channel.");
    const params = parseOpen(raw);
    const thread = this.hooks.thread(params.threadId ?? undefined, params.nativeThreadId ?? undefined);
    const requestId = randomId(REQUEST_PREFIX, 16);
    const record: DialogRecord = {
      integratorId: params.requestId,
      ...(thread ? { threadId: thread.id } : {}),
      item: {
        id: `request:${requestId}`,
        turnId: thread?.turnId ?? "",
        status: "inProgress",
        startedAt: nowIso(),
        requestId,
        requestKind: "dialog",
        state: "pending",
        blocking: false,
        title: params.title,
        layout: params.layout,
        source: { channelId: channel.identity.info.channelId, name: channel.identity.info.name },
        channelOpen: true,
      },
    };
    // Once the record is published the integrator ID is consumed, even if its reply is lost.
    await this.store(record, true, () => channel.identity.seen.set(integratorId, requestId));
    return thread
      ? { accepted: true, placement: "thread", threadId: thread.id }
      : { accepted: true, placement: "inbox" };
  }

  private scopedId(channel: Channel, requestId: string): string {
    const id = channel.identity.seen.get(requestId);
    if (!id) throw new RpcError("request_not_found", "This requestId was not opened on this channel.");
    return id;
  }

  private status(channel: Channel, raw: unknown): DialogStatusResult {
    const { requestId } = parse(withdrawal, raw);
    const id = this.scopedId(channel, requestId);
    if (this.pending.has(id)) return { state: "pending" };
    const result = this.readDialog(id)?.result;
    if (!result) return { state: "unknown" };
    const { outcome, action, values } = this.takeResult(id, result);
    return { state: outcome, action, values };
  }

  private async withdraw(channel: Channel, raw: unknown): Promise<object> {
    const { requestId } = parse(withdrawal, raw);
    const record = this.pending.get(this.scopedId(channel, requestId));
    if (!record) throw new RpcError("request_not_pending", "This dialog has already ended.");
    await this.finish(record, { requestId, outcome: "cancelled" });
    return {};
  }

  private async setChannelOpen(channel: Channel, channelOpen: boolean): Promise<void> {
    for (const record of this.pending.values()) {
      if (record.item.source.channelId !== channel.identity.info.channelId) continue;
      try {
        await this.store({ ...record, item: { ...record.item, channelOpen } }, false);
      } catch {
        this.hooks.log(`Could not publish the channel status for dialog ${record.item.requestId}.`);
      }
    }
  }

  private async disconnect(channel: Channel): Promise<void> {
    const { channelId } = channel.identity.info;
    if (this.channels.get(channelId) !== channel) return;
    this.channels.delete(channelId);
    await this.setChannelOpen(channel, false);
    this.hooks.broadcast(NOTIFICATIONS.CHANNEL_CLOSED, { channelId });
    this.hooks.activity();
  }

  private run<T>(act: () => T | Promise<T>): Promise<T> {
    const job = this.tail.then(act);
    this.tail = job.catch(() => {});
    return job;
  }

  stopAdmission(): void {
    this.stopping = true;
    this.uploads?.closeDialogFiles();
  }

  async drain(): Promise<void> {
    await this.tail;
  }

  /** Newline-delimited JSON-RPC 2.0. The hub transport has its own error envelope. */
  attach(socket: Socket): void {
    let channel: Channel | undefined;
    let buffer = "";
    const write = (message: object, written?: (error?: Error | null) => void): boolean => {
      if (socket.destroyed || !socket.writable) return false;
      if (socket.writableLength > 2 * CHANNEL_LINE_BYTES) {
        socket.destroy();
        return false;
      }
      socket.write(`${JSON.stringify({ jsonrpc: "2.0", ...message })}\n`, written);
      return true;
    };
    const handle = async (line: string) => {
      let raw: unknown;
      try {
        raw = JSON.parse(line);
      } catch {
        write({ id: null, error: rpcError("parse_error", "Invalid channel JSON.") });
        return;
      }
      const id = isObject(raw) && (typeof raw.id === "string" || (typeof raw.id === "number" && Number.isFinite(raw.id))) ? raw.id : null;
      if (!isObject(raw) || raw.jsonrpc !== "2.0" || typeof raw.method !== "string" || id === null) {
        write({ id: null, error: rpcError("invalid_request", "Expected a JSON-RPC 2.0 channel request with an id.") });
        return;
      }
      try {
        let result: unknown;
        if (raw.method === METHODS.CHANNEL_REGISTER) {
          if (channel) throw new RpcError("already_registered", "This connection already has a channel.");
          channel = await this.register(raw.params, (params, written) => write({ method: NOTIFICATIONS.DIALOG_RESULT, params }, written));
          result = { channelId: channel.identity.info.channelId };
          // A reconnecting integrator learns which channel it owns before replay begins.
          write({ id, result });
          this.flushResults(channel);
          return;
        }
        if (!channel) throw new RpcError("not_registered", "Register this connection with channel/register first.");
        switch (raw.method) {
          case METHODS.DIALOG_OPEN: result = await this.open(channel, raw.params); break;
          case METHODS.DIALOG_CLOSE: result = await this.withdraw(channel, raw.params); break;
          case METHODS.DIALOG_STATUS: result = this.status(channel, raw.params); break;
          default: throw new RpcError("method_not_found", "This method is unavailable on a channel connection.");
        }
        write({ id, result });
      } catch (e) {
        const error = e instanceof RpcError ? rpcError(e.code, e.message)
          : rpcError("internal_error", "The daemon could not complete the channel request.");
        if (!(e instanceof RpcError)) this.hooks.log("Could not complete a channel request.");
        write({ id, error });
      }
    };
    socket.setEncoding("utf8");
    socket.on("data", (chunk: string) => {
      buffer += chunk;
      let newline: number;
      while ((newline = buffer.indexOf("\n")) !== -1 && !socket.destroyed) {
        const line = buffer.slice(0, newline);
        buffer = buffer.slice(newline + 1);
        if (Buffer.byteLength(line) > CHANNEL_LINE_BYTES) {
          write({ id: null, error: rpcError("limit_exceeded", "Channel message is too large.") });
          socket.end();
          return;
        }
        if (!line.trim()) continue;
        const bytes = Buffer.byteLength(line) + 128;
        if (this.stopping || this.queuedBytes + bytes > PENDING_BYTES_LIMIT) {
          write({ id: null, error: rpcError(this.stopping ? "internal_error" : "limit_exceeded", this.stopping ? "hirdd is stopping" : "Too many pending channel requests.") });
          socket.end();
          return;
        }
        this.queuedBytes += bytes;
        void this.run(async () => {
          try {
            await handle(line);
          } finally {
            this.queuedBytes -= bytes;
          }
        });
      }
      if (Buffer.byteLength(buffer) > CHANNEL_LINE_BYTES) {
        write({ id: null, error: rpcError("limit_exceeded", "Channel message is too large.") });
        socket.end();
      }
    });
    let disconnected = false;
    const disconnect = () => {
      if (disconnected) return;
      disconnected = true;
      void this.run(async () => {
        if (channel) await this.disconnect(channel);
        channel = undefined;
      });
    };
    socket.once("end", disconnect);
    socket.once("close", disconnect);
  }
}
