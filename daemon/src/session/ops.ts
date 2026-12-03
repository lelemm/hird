import { fsyncMeasuredSync, syncDirectory, writeAtomic, writeCompleteSync } from "../util/fsx.js";
import { natural, recoverLines, recoveryBytes, recoveryObject } from "../util/recovery.js";
// Operation ids (docs/03-protocol.md#idempotency).
//
// Every state-changing request carries a client-generated `opId`. The record is written to
// disk (fsync) *before* acting and again *after*. A repeated `opId` returns the recorded
// outcome instead of acting again; one still in flight in this process is joined. A record
// with a beginning and no end was cut off by a crash: unless the outcome can be reconciled,
// it is `outcome_unknown` — shown to the user, never retried automatically.

import * as fs from "node:fs";
import * as path from "node:path";
import { RpcError } from "../protocol/rpc.js";
import type { ErrorObject } from "../protocol/generated/types.js";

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
export type Reconciler = (method: string, opId: string) => Promise<Outcome | null>;

export const OP_RETENTION_MS = 14 * 24 * 3600 * 1000;

export class OpLog {
  private records = new Map<string, OpRecord>();
  private inflight = new Map<string, Promise<unknown>>();
  private fd: number;
  private writeFailure: Error | undefined;

  constructor(
    private readonly file: string,
    private readonly reconcile: Reconciler = async () => null,
    dirtyStart = false,
  ) {
    fs.mkdirSync(path.dirname(file), { recursive: true, mode: 0o700 });
    const loaded = this.load();
    const append = fs.constants.O_WRONLY | fs.constants.O_APPEND;
    this.fd = fs.openSync(file, loaded ? append : append | fs.constants.O_CREAT | fs.constants.O_EXCL, 0o600);
    try {
      if (dirtyStart || !loaded) fsyncMeasuredSync(this.fd, "ops.jsonl");
      syncDirectory(path.dirname(file));
    } catch (error) {
      fs.closeSync(this.fd);
      throw error;
    }
  }

  private load(): boolean {
    const bytes = recoveryBytes(this.file);
    if (!bytes) return false;
    const cut = recoverLines(this.file, bytes, (value) => {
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
    if (cut < bytes.length) fs.truncateSync(this.file, cut);
    // Keep the file bounded: rewrite without records older than the retention period.
    const cutoff = Date.now() - OP_RETENTION_MS;
    let dropped = false;
    for (const [k, r] of this.records) {
      if (r.at < cutoff) {
        this.records.delete(k);
        dropped = true;
      }
    }
    if (dropped) {
      const lines: string[] = [];
      for (const r of this.records.values()) {
        lines.push(JSON.stringify({ op: r.opId, method: r.method, phase: "begin", at: r.at }));
        if (r.outcome) lines.push(JSON.stringify({ op: r.opId, phase: "end", outcome: r.outcome, at: r.at }));
      }
      writeAtomic(this.file, lines.map((line) => `${line}\n`).join(""));
    }
    return true;
  }

  private write(line: Line): void {
    if (this.writeFailure) throw this.writeFailure;
    try {
      writeCompleteSync(this.fd, `${JSON.stringify(line)}\n`, this.file);
      fsyncMeasuredSync(this.fd, "ops.jsonl");
    } catch (error) {
      this.writeFailure = error as Error;
      throw error;
    }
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
    if (this.writeFailure) throw this.writeFailure;
    if (typeof opId !== "string" || opId.length === 0) throw new RpcError("invalid_params", "opId is required");
    const pending = this.inflight.get(opId);
    if (pending) return (await pending) as T;
    const rec = this.records.get(opId);
    if (rec) {
      if (rec.method !== method) throw new RpcError("invalid_params", `opId ${opId} was used for ${rec.method}`);
      if (!rec.outcome) {
        const reconciled = await this.reconcile(method, opId);
        const outcome: Outcome = reconciled ?? {
          ok: false,
          error: new RpcError(
            "outcome_unknown",
            `${method} may or may not have taken effect: yaacd stopped before it could record the outcome. It will not be retried automatically.`,
            { opId },
          ).toObject(),
        };
        this.write({ op: opId, phase: "end", outcome, at: Date.now() });
        rec.outcome = outcome;
      }
      if (rec.outcome.ok) return rec.outcome.result as T;
      const e = rec.outcome.error;
      throw new RpcError(e.code, e.message, e.data);
    }
    const record: OpRecord = { opId, method, at: Date.now() };
    this.write({ op: opId, method, phase: "begin", at: record.at });
    this.records.set(opId, record);
    const p = (async () => {
      try {
        const result = await act();
        record.outcome = { ok: true, result };
        return result;
      } catch (e) {
        if (e instanceof NotActed) {
          // Nothing was handed to a harness: forget the op so the client may retry it.
          this.write({ op: opId, phase: "forget", at: Date.now() });
          this.records.delete(opId);
          throw e.error;
        }
        const err = e instanceof RpcError ? e : new RpcError("internal_error", (e as Error)?.message ?? String(e));
        record.outcome = { ok: false, error: err.toObject() };
        throw err;
      } finally {
        this.inflight.delete(opId);
        if (record.outcome) this.write({ op: opId, phase: "end", outcome: record.outcome, at: Date.now() });
      }
    })();
    this.inflight.set(opId, p);
    return p;
  }

  close(): boolean {
    try {
      fs.closeSync(this.fd);
    } catch {
      /* already closed */
    }
    return !this.writeFailure;
  }
}

/** Thrown by an operation that was rejected before anything was handed to a harness. */
export class NotActed extends Error {
  constructor(readonly error: RpcError) {
    super(error.message);
  }
}
