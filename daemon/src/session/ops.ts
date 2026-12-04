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

export const OP_RETENTION_MS = 14 * 24 * 3600 * 1000;

export class OpLog {
  private records = new Map<string, OpRecord>();
  private inflight = new Map<string, { method: string; result: Promise<unknown> }>();
  private readonly writer: Promise<DurableLog>;
  private closing = false;

  constructor(
    private readonly file: string,
    persistence: Persistence,
    private readonly reconcile: Reconciler = async () => null,
    dirtyStart = false,
  ) {
    this.load(persistence);
    this.writer = this.open(persistence, dirtyStart);
    void this.writer.catch(() => {});
  }

  private async open(persistence: Persistence, dirtyStart: boolean): Promise<DurableLog> {
    const rotated = await this.prune(persistence);
    const writer = persistence.openAppend(this.file, "ops.jsonl", { recoverExisting: dirtyStart && !rotated });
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
        return;
      }
      const record = this.records.get(line.op);
      if (!record) throw new Error("operation has no recorded begin");
      if (line.phase === "forget") this.records.delete(line.op);
      else if (line.phase === "end" && recoveryObject(line.outcome) && typeof line.outcome.ok === "boolean") record.outcome = line.outcome;
      else throw new Error("invalid operation outcome");
    });
  }

  private async prune(persistence: Persistence): Promise<boolean> {
    const cutoff = Date.now() - OP_RETENTION_MS;
    let hasExpired = false;
    for (const record of this.records.values()) {
      if (record.at < cutoff) {
        hasExpired = true;
        break;
      }
    }
    if (!hasExpired) return false;
    const lines: string[] = [];
    let bytes = 0;
    for (const r of this.records.values()) {
      if (r.at < cutoff) continue;
      const begin = `${JSON.stringify({ op: r.opId, method: r.method, phase: "begin", at: r.at })}\n`;
      const end = r.outcome ? `${JSON.stringify({ op: r.opId, phase: "end", outcome: r.outcome, at: r.at })}\n` : "";
      bytes += Buffer.byteLength(begin) + Buffer.byteLength(end);
      if (!persistence.fits(bytes)) {
        persistence.failed("ops.jsonl", new Error("startup prune deferred: retained records exceed the persistence byte limit"));
        return false;
      }
      lines.push(begin, end);
    }
    if (!(await persistence.rotateAtStartup(this.file, "ops.jsonl", lines.join("")))) return false;
    for (const [id, record] of this.records) {
      if (record.at < cutoff) this.records.delete(id);
    }
    return true;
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
    const result = Promise.resolve().then(() => this.perform(method, opId, rec, act));
    this.inflight.set(opId, { method, result });
    try {
      return await result;
    } finally {
      this.inflight.delete(opId);
    }
  }

  private unknown(method: string, opId: string): RpcError {
    return new RpcError(
      "outcome_unknown",
      `${method} may or may not have taken effect. Its outcome could not be recorded. It will not be retried automatically.`,
      { opId },
    );
  }

  private async perform<T>(method: string, opId: string, previous: OpRecord | undefined, act: () => Promise<T>): Promise<T> {
    const record = previous ?? { opId, method, at: Date.now() };
    const writer = await this.writer;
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
