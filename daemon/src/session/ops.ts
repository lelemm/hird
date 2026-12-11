// Operation ids (docs/03-protocol.md#idempotency).
//
// Every state-changing request carries a client-generated `opId`. The record is written to
// disk (fsync) *before* acting and again *after*. A repeated `opId` returns the recorded
// outcome instead of acting again; one still in flight in this process is joined. A record
// with a beginning and no end was cut off by a crash: unless the outcome can be reconciled,
// it is `outcome_unknown` — shown to the user, never retried automatically.

import { RpcError } from "../protocol/rpc.js";
import type { ErrorObject } from "../protocol/generated/types.js";
import { natural, recoveryObject } from "../util/recovery.js";
import { UnknownPublication, type DurableLog, type Persistence } from "../util/persist.js";

type Outcome = { ok: true; result: unknown } | { ok: false; error: ErrorObject };

interface OpRecord {
  opId: string;
  method: string;
  at: number;
  outcome?: Outcome;
}

type Line =
  | { op: string; method: string; phase: "begin"; at: number }
  | { op: string; phase: "end"; outcome: Outcome; at: number }
  | { op: string; phase: "forget"; at: number };

/** Reconciles an operation cut off by a crash; `null` when the outcome cannot be told. */
export type Reconciler = (method: string, opId: string, previous?: ErrorObject) => Promise<Outcome | null>;

/** The recorded outcome of a fenced operation (P618): it never reached the target. */
export const NOT_DELIVERED = "not_delivered";

export const OP_RETENTION_MS = 14 * 24 * 3600 * 1000;
const OP_PRUNE_INTERVAL_MS = 60_000;

export class OpLog {
  private records = new Map<string, OpRecord>();
  private inflight = new Map<string, { method: string; result: Promise<unknown> }>();
  /** Operations whose in-flight entry is an `op/settle` fence, not the operation. */
  private fencing = new Set<string>();
  private writer: Promise<DurableLog>;
  private readonly timer: NodeJS.Timeout;
  private queuedCutoff?: number;
  private rotation?: Promise<void>;
  private earliest = Infinity;
  private lastPrune?: number;
  private maintenanceStalled = false;
  private closing = false;

  constructor(
    private readonly file: string,
    private readonly persistence: Persistence,
    private readonly reconcile: Reconciler = async () => null,
    dirtyStart = false,
  ) {
    this.load(persistence);
    this.writer = this.open(dirtyStart, Date.now() - OP_RETENTION_MS);
    void this.writer.catch(() => {});
    this.timer = setInterval(() => { void this.maintain(); }, OP_PRUNE_INTERVAL_MS);
    this.timer.unref();
  }

  private async open(dirtyStart: boolean, cutoff: number): Promise<DurableLog> {
    const rotated = await this.prune(cutoff);
    const writer = this.persistence.openAppend(this.file, "ops.jsonl", { recoverExisting: dirtyStart && !rotated, foreground: true });
    try {
      await writer.ready;
      return writer;
    } catch (error) {
      await writer.close();
      throw error;
    }
  }

  private load(persistence: Persistence): void {
    persistence.recoverLog(this.file, (value) => {
      if (!recoveryObject(value) || typeof value.op !== "string" || !natural(value.at)) throw new Error("invalid operation record");
      const line = value as unknown as Line;
      if (line.phase === "begin") {
        if (typeof line.method !== "string" || this.records.has(line.op)) throw new Error("invalid operation begin");
        this.records.set(line.op, { opId: line.op, method: line.method, at: line.at });
        this.earliest = Math.min(this.earliest, line.at);
        return;
      }
      const record = this.records.get(line.op);
      if (!record) throw new Error("operation has no recorded begin");
      if (line.phase === "forget") this.records.delete(line.op);
      else if (line.phase === "end" && recoveryObject(line.outcome) && typeof line.outcome.ok === "boolean") record.outcome = line.outcome;
      else throw new Error("invalid operation outcome");
    });
  }

  private *retained(cutoff: number): Generator<string> {
    for (const r of this.records.values()) {
      if (r.at < cutoff) continue;
      yield `${JSON.stringify({ op: r.opId, method: r.method, phase: "begin", at: r.at })}\n`;
      if (r.outcome) yield `${JSON.stringify({ op: r.opId, phase: "end", outcome: r.outcome, at: r.at })}\n`;
    }
  }

  private async prune(cutoff: number): Promise<boolean> {
    if (this.earliest >= cutoff) return false;
    if (!await this.persistence.rotateSnapshot(this.file, "ops.jsonl", this.retained(cutoff))) return false;
    this.earliest = Infinity;
    for (const [id, record] of this.records) {
      if (record.at < cutoff) this.records.delete(id);
      else this.earliest = Math.min(this.earliest, record.at);
    }
    this.lastPrune = Date.now();
    return true;
  }

  /** Rotate during the next idle opportunity. New calls wait for the selected inode. */
  maintain(now = Date.now()): Promise<void> {
    if (this.closing || this.maintenanceStalled) return Promise.resolve();
    this.queuedCutoff = now - OP_RETENTION_MS;
    return this.pruneWhenIdle();
  }

  private pruneWhenIdle(): Promise<void> {
    if (this.rotation) return this.rotation;
    const cutoff = this.queuedCutoff;
    if (cutoff === undefined || this.closing || this.inflight.size) return Promise.resolve();
    this.queuedCutoff = undefined;
    if (this.earliest >= cutoff) return Promise.resolve();
    this.writer = this.writer.then(async writer => {
      if (!await writer.close()) throw new Error("could not settle the current operation log");
      return this.open(false, cutoff);
    });
    const work = this.writer.then(() => {}, (error: unknown) => {
      this.maintenanceStalled = true;
      this.persistence.failed("ops.jsonl", error);
    }).finally(() => { this.rotation = undefined; });
    this.rotation = work;
    return work;
  }

  loadStatus(): string {
    const status = this.maintenanceStalled ? "stalled" : this.rotation ? "rotating" : this.queuedCutoff === undefined ? "idle" : "waiting for idle";
    return `operation log: retained=${this.records.size} in-flight=${this.inflight.size} maintenance=${status}${this.lastPrune ? ` last prune=${new Date(this.lastPrune).toISOString()}` : ""}`;
  }

  /** Whether an operation id has been seen. */
  has(opId: string): boolean {
    return this.records.has(opId);
  }

  /**
   * Runs `act` at most once for `opId`. Errors thrown by `act` before it handed anything to a
   * harness may be marked `retryable` (via `forget`), so a corrected request is not stuck.
   */
  async run<T>(method: string, opId: unknown, act: () => Promise<T>): Promise<T> {
    if (this.closing) throw new RpcError("internal_error", "the operation log is stopping");
    if (typeof opId !== "string" || opId.length === 0) throw new RpcError("invalid_params", "opId is required");
    const pending = this.inflight.get(opId);
    const rec = this.records.get(opId);
    const used = pending?.method ?? rec?.method;
    if (used !== undefined && used !== method) {
      throw new RpcError("invalid_params", `opId ${opId} was used for ${used}`);
    }
    if (pending) {
      try {
        return structuredClone(await pending.result) as T;
      } catch (error) {
        if (error instanceof RpcError) throw new RpcError(error.code, error.message, structuredClone(error.data));
        throw error;
      }
    }

    // Reserve before any async yield (including reconciliation and the begin barrier).
    const result = Promise.resolve().then(() => this.perform(method, opId, act));
    this.inflight.set(opId, { method, result });
    try {
      return await result;
    } finally {
      this.inflight.delete(opId);
      void this.pruneWhenIdle();
    }
  }

  /**
   * `op/settle` (P618): where `opId` stands, without ever running it. An operation the log has
   * never seen is fenced: recorded as not delivered, so a copy that arrives later (over a
   * connection the window already gave up on) returns that outcome instead of acting.
   */
  async settle(method: string, opId: unknown): Promise<{ state: "done" | "failed" | "running" | "fenced" | "unknown"; result?: unknown; error?: ErrorObject }> {
    if (this.closing) throw new RpcError("internal_error", "the operation log is stopping");
    if (typeof opId !== "string" || opId.length === 0) throw new RpcError("invalid_params", "opId is required");
    if (typeof method !== "string" || method.length === 0) throw new RpcError("invalid_params", "method is required");
    const pending = this.inflight.get(opId);
    const used = pending?.method ?? this.records.get(opId)?.method;
    if (used !== undefined && used !== method) throw new RpcError("invalid_params", `opId ${opId} was used for ${used}`);
    if (pending) {
      // A fence being written answers as one; the operation itself is still running.
      if (!this.fencing.has(opId)) return { state: "running" };
      await pending.result.catch(() => {});
    }
    const record = this.records.get(opId);
    if (!record) {
      const result = Promise.resolve().then(async () => {
        const writer = await this.writer;
        const at = Date.now();
        const outcome: Outcome = { ok: false, error: { code: NOT_DELIVERED as ErrorObject["code"], message: `${method} did not reach this target before the client gave it up; it was not carried out.` } };
        await writer.append(`${JSON.stringify({ op: opId, method, phase: "begin", at } satisfies Line)}\n`);
        this.records.set(opId, { opId, method, at });
        this.earliest = Math.min(this.earliest, at);
        await writer.append(`${JSON.stringify({ op: opId, phase: "end", outcome, at } satisfies Line)}\n`);
        this.records.get(opId)!.outcome = outcome;
        throw new RpcError(outcome.error.code, outcome.error.message);
      });
      this.fencing.add(opId);
      this.inflight.set(opId, { method, result });
      try {
        await result.catch((error: unknown) => {
          if (!(error instanceof RpcError) || String(error.code) !== NOT_DELIVERED) throw error;
        });
      } catch {
        throw this.unknown("op/settle", opId);
      } finally {
        this.inflight.delete(opId);
        this.fencing.delete(opId);
        void this.pruneWhenIdle();
      }
      return { state: "fenced" };
    }
    let outcome = record.outcome;
    if (!outcome || (!outcome.ok && outcome.error.code === "outcome_unknown")) {
      outcome = (await this.reconcile(method, opId, outcome?.ok === false ? outcome.error : undefined)) ?? undefined;
      if (!outcome || (!outcome.ok && outcome.error.code === "outcome_unknown")) return { state: "unknown" };
    }
    if (outcome.ok) return { state: "done", result: structuredClone(outcome.result) };
    if (String(outcome.error.code) === NOT_DELIVERED) return { state: "fenced" };
    return { state: "failed", error: structuredClone(outcome.error) };
  }

  private unknown(method: string, opId: string): RpcError {
    return new RpcError(
      "outcome_unknown",
      `${method} may or may not have taken effect. Its outcome could not be recorded. It will not be retried automatically.`,
      { opId },
    );
  }

  private async perform<T>(method: string, opId: string, act: () => Promise<T>): Promise<T> {
    const writer = await this.writer;
    const previous = this.records.get(opId);
    const record = previous ?? { opId, method, at: Date.now() };
    const write = (line: Line): Promise<void> => writer.append(`${JSON.stringify(line)}\n`);
    const recorded = record.outcome;
    let outcome = recorded;
    if (previous && (!recorded || (!recorded.ok && (recorded.error.code === "outcome_unknown"
      || (method === "request/respond" && String(recorded.error.code) === "question_pending"))))) {
      outcome = await this.reconcile(method, opId, recorded?.ok === false ? recorded.error : undefined)
        ?? recorded ?? { ok: false, error: this.unknown(method, opId).toObject() };
    }
    if (!previous) {
      await write({ op: opId, method, phase: "begin", at: record.at });
      this.records.set(opId, record);
      this.earliest = Math.min(this.earliest, record.at);
      try {
        outcome = { ok: true, result: await act() };
      } catch (error) {
        if (error instanceof NotActed) {
          await write({ op: opId, phase: "forget", at: Date.now() });
          this.records.delete(opId);
          throw error.error;
        }
        const rpc = error instanceof UnknownPublication ? this.unknown(method, opId) :
          error instanceof RpcError ? error : new RpcError("internal_error", (error as Error)?.message ?? String(error));
        outcome = { ok: false, error: rpc.toObject() };
      }
    }
    if (!outcome) throw this.unknown(method, opId);
    if (outcome !== recorded) {
      try {
        // Keep the exact wire value. The action can return live objects that change during fsync.
        const entry = JSON.stringify({ op: opId, phase: "end", outcome, at: Date.now() } satisfies Line);
        await writer.append(`${entry}\n`);
        outcome = (JSON.parse(entry) as Extract<Line, { phase: "end" }>).outcome;
      } catch {
        throw this.unknown(method, opId);
      }
      record.outcome = outcome;
    }
    if (outcome.ok) return structuredClone(outcome.result) as T;
    const error = outcome.error;
    throw new RpcError(error.code, error.message, structuredClone(error.data));
  }

  get ready(): Promise<void> {
    return this.writer.then(() => {});
  }

  stopAdmission(): void {
    this.closing = true;
    clearInterval(this.timer);
  }

  async drain(): Promise<void> {
    await Promise.allSettled([...this.inflight.values()].map(({ result }) => result));
  }

  async close(): Promise<boolean> {
    this.stopAdmission();
    await this.drain();
    return this.writer.then((writer) => writer.close(), () => false);
  }
}

/** Thrown by an operation that was rejected before anything was handed to a harness. */
export class NotActed extends Error {
  constructor(readonly error: RpcError) {
    super(error.message);
  }
}
