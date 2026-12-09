import { randomId, nowIso } from "../util/fsx.js";
import { incomingBytes, StorageBackpressure } from "../util/persist.js";
import { recoveryObject } from "../util/recovery.js";
import { IngressLog, type Positioned } from "./ingress-log.js";
import type { ProviderEvent } from "./types.js";

const APPLY_BYTES = 8 * 1024 * 1024;
const APPLY_EVENTS = 64;
const RETAINED_BYTES = 32 * 1024 * 1024;
// Cursor replacement syncs both a new file and its directory. Publication does
// not depend on this cursor: it records the prefix already durably applied.
const CHECKPOINT_MS = 100;
const CHECKPOINT_EVENTS = 512;

export interface IngressSource {
  offer(event: ProviderEvent, retained?: boolean): boolean;
  waitForCapacity(): Promise<void>;
  waitUntilReadable(payloadBytes?: number, signal?: AbortSignal): Promise<void>;
  canAnswer(): boolean;
  close(quiesced: boolean): Promise<void>;
}

export interface CoverageGap { instance: string; store: string; gapSince: string }
type ApplyFact = (record: Positioned<ProviderEvent>, live: boolean) => Promise<void>;

function untilAborted(work: Promise<void>, signal?: AbortSignal): Promise<void> {
  if (!signal) return work;
  if (signal.aborted) return Promise.reject(new Error("provider input closed"));
  return new Promise((resolve, reject) => {
    const abort = () => reject(new Error("provider input closed"));
    signal.addEventListener("abort", abort, { once: true });
    void work.then(resolve, reject).finally(() => signal.removeEventListener("abort", abort));
  });
}

function validFact(fact: unknown): fact is ProviderEvent {
  if (!recoveryObject(fact)) return false;
  if (fact.type === "threadChanged") {
    const info = fact.info;
    return recoveryObject(info) && typeof info.native === "string" && typeof info.cwd === "string"
      && typeof info.createdAt === "string" && typeof info.updatedAt === "string";
  }
  if (typeof fact.thread !== "string") return false;
  switch (fact.type) {
    case "threadObserved":
    case "threadRemoved":
    case "fastRefused":
    case "usageUpdated":
      return true;
    case "runningCommands":
      return Array.isArray(fact.commands) && (fact.confirmed === undefined || typeof fact.confirmed === "boolean");
    case "controlChanged":
      return recoveryObject(fact.control);
    case "settingsChanged":
      return recoveryObject(fact.applied);
    case "turnStarted":
      return typeof fact.turnId === "string";
    case "turnCompleted":
      return typeof fact.turnId === "string" && typeof fact.status === "string";
    case "planProposed":
      return typeof fact.turnId === "string" && typeof fact.nativeId === "string"
        && typeof fact.markdown === "string" && (fact.requestId === undefined || typeof fact.requestId === "string");
    case "itemStarted":
    case "itemUpdated":
    case "itemCompleted":
      return recoveryObject(fact.item) && typeof fact.item.id === "string" && typeof fact.item.kind === "string";
    case "itemDelta":
      return typeof fact.itemId === "string" && typeof fact.field === "string" && typeof fact.delta === "string";
    case "requestRaised":
      return typeof fact.requestId === "string" && typeof fact.turnId === "string"
        && recoveryObject(fact.request) && typeof fact.request.requestKind === "string";
    case "requestResolved":
      return typeof fact.requestId === "string" && (fact.by === "client" || fact.by === "elsewhere");
    case "requestExpired":
      return typeof fact.requestId === "string";
    default:
      return false;
  }
}

/** Owns the handoff between a verified provider source and its session stores. */
export class ProviderIngress {
  private readonly callbacks = new Map<string, { committed?: (error?: unknown) => void; releaseRequest?: () => void }>();
  private readonly pendingRequests = new Map<string, number>();
  private accepting = true;
  private readonly admittedWrites = new Set<Promise<void>>();
  private readonly admittedFlushes = new Set<Promise<void>>();
  private applying?: Promise<void>;
  private failed?: { error: unknown };
  private processedThrough: number;
  private checkpointTimer?: ReturnType<typeof setTimeout>;
  private checkpointWork?: Promise<void>;
  private readonly liveGaps = new Map<string, CoverageGap>();
  private retainedBytes = 0;
  private blockedCarriers = 0;
  private readonly interrupted = new AbortController();

  private constructor(readonly storage: IngressLog<ProviderEvent>, private readonly apply: ApplyFact,
    private readonly log: (text: string) => void, private readonly onGap: (gap: CoverageGap) => void) {
    this.processedThrough = storage.progress.applied;
  }

  static async open(home: string, apply: ApplyFact, log: (text: string) => void, onGap: (gap: CoverageGap) => void): Promise<ProviderIngress> {
    return new ProviderIngress(await IngressLog.open<ProviderEvent>(home, log), apply, log, onGap);
  }

  get gaps(): CoverageGap[] {
    const merged = new Map(this.liveGaps);
    for (const gap of this.storage.gaps) {
      const key = JSON.stringify([gap.instance, gap.store]);
      const live = merged.get(key);
      if (!live || gap.gapSince < live.gapSince) merged.set(key, gap);
    }
    return [...merged.values()];
  }

  get pressure() { return { retainedBytes: this.retainedBytes, blockedCarriers: this.blockedCarriers }; }

  get applicationProgress() {
    const { committed, applied } = this.storage.progress;
    return {
      processed: this.processedThrough,
      unapplied: committed - this.processedThrough,
      uncheckpointed: this.processedThrough - applied,
      oldestUnappliedMs: this.storage.ageAt(this.processedThrough + 1),
    };
  }

  hasPendingRequest(instance: string, store: string | null | undefined, thread: string): boolean {
    return this.pendingRequests.has(JSON.stringify([instance, store, thread]));
  }

  private trackRequest(instance: string, store: string, fact: ProviderEvent): (() => void) | undefined {
    if (fact.type !== "requestRaised") return;
    const key = JSON.stringify([instance, store, fact.thread]);
    this.pendingRequests.set(key, (this.pendingRequests.get(key) ?? 0) + 1);
    return () => {
      const remaining = this.pendingRequests.get(key)! - 1;
      if (remaining) this.pendingRequests.set(key, remaining);
      else this.pendingRequests.delete(key);
    };
  }

  async source(instance: string, store: string): Promise<IngressSource> {
    if (!this.accepting) throw new Error("provider ingress stopped");
    const source = { instance, store, generation: randomId("ingress-", 16) };
    const openedAt = nowIso();
    await this.storage.beginCoverage(source, openedAt);
    let ordinal = 0;
    let closed = false;
    let gap = false;
    let parked = 0;
    const saved = new Set<Promise<void>>();
    const retained: { fact: ProviderEvent; committed?: (error?: unknown) => void; releaseRequest?: () => void; bytes: number }[] = [];
    let storing: Promise<void> | undefined;
    const gapped = (error: unknown) => {
      if (gap) return;
      gap = true;
      this.log(`[${instance}] history may be incomplete since ${openedAt}: ${(error as Error).message}`);
      this.markGap({ instance, store, gapSince: openedAt });
      void this.storage.endCoverage(source, false).catch(() => {});
    };
    const write = (fact: ProviderEvent, committed?: (error?: unknown) => void, releaseRequest?: () => void) => {
      const identity = { ...source, ordinal: ordinal + 1 };
      const id = `${identity.generation}:${identity.ordinal}`;
      const written = this.storage.append({ source: identity, observedAt: nowIso(), fact });
      ordinal++;
      this.callbacks.set(id, { committed, releaseRequest });
      const pending = written.then(() => {
        void this.drain().catch(() => {});
      }, (error: unknown) => {
        this.callbacks.delete(id);
        committed?.(error);
        gapped(error);
      }).finally(() => {
        saved.delete(pending);
        this.admittedWrites.delete(pending);
      }).then(() => {});
      saved.add(pending);
      this.admittedWrites.add(pending);
    };
    const flush = async () => {
      for (let next = retained[0]; next; next = retained[0]) {
        try {
          write(next.fact, next.committed, next.releaseRequest);
          retained.shift();
          this.retainedBytes -= next.bytes;
        } catch (error) {
          if (!(error instanceof StorageBackpressure)) throw error;
          await this.waitForSpace();
        }
      }
    };
    return {
      offer: (event, producerKeepsFact) => {
        if (closed || !this.accepting) return false;
        const fact = { ...event };
        const committed = "persisted" in fact ? fact.persisted : undefined;
        if ("persisted" in fact) delete fact.persisted;
        // The durable answer, including redaction, belongs to the session's request store.
        if (fact.type === "requestResolved" && fact.answer?.requestKind !== "approval") delete fact.answer;
        const releaseRequest = this.trackRequest(instance, store, fact);
        if (!retained.length) {
          try {
            write(fact, committed, releaseRequest);
            return true;
          } catch (error) {
            if (!(error instanceof StorageBackpressure)) {
              // Fence this carrier and keep the durable coverage marker discoverable.
              gapped(error);
              releaseRequest?.();
              committed?.(error);
              return false;
            }
          }
        }
        const bytes = 4 * incomingBytes(fact);
        if (this.retainedBytes + bytes > RETAINED_BYTES) {
          if (!producerKeepsFact) gapped(new StorageBackpressure("storage is behind on provider ingress"));
          releaseRequest?.();
          return false;
        }
        retained.push({ fact: structuredClone(fact), committed, releaseRequest, bytes });
        this.retainedBytes += bytes;
        if (!storing) {
          const work = flush().catch((error: unknown) => {
            for (const pending of retained.splice(0)) {
              this.retainedBytes -= pending.bytes;
              pending.committed?.(error);
            }
            gapped(error);
          }).finally(() => {
            this.admittedFlushes.delete(work);
            storing = undefined;
          });
          storing = work;
          this.admittedFlushes.add(work);
        }
        return true;
      },
      waitForCapacity: () => this.accepting ? this.waitForSpace() : Promise.reject(new Error("provider ingress stopped")),
      waitUntilReadable: async (payloadBytes, signal) => {
        const blocked = !!storing || (payloadBytes !== undefined && !this.storage.hasCarrierSpace(payloadBytes));
        if (blocked) { this.blockedCarriers++; parked++; }
        try {
          if (storing) await untilAborted(storing, signal);
          if (payloadBytes !== undefined) {
            while (!closed && this.accepting && !this.storage.hasCarrierSpace(payloadBytes)) await untilAborted(this.waitForSpace(), signal);
          }
          if (closed || !this.accepting) throw new Error("provider observation source closed");
        } finally {
          if (blocked) { this.blockedCarriers--; parked--; }
        }
      },
      canAnswer: () => this.accepting && !closed && !gap && !parked && !this.storage.progress.failure,
      close: async (quiesced) => {
        if (closed) return;
        closed = true;
        await storing;
        await Promise.allSettled(saved);
        // A source that didn't confirm before the boundary leaves its open
        // coverage record for recovery, even if the old adapter finishes later.
        if (!this.accepting) return;
        if (!quiesced) this.markGap({ instance, store, gapSince: openedAt });
        await this.storage.endCoverage(source, quiesced && !gap);
      },
    };
  }

  private waitForSpace(): Promise<void> {
    if (this.failed) return Promise.reject(this.failed.error);
    const signal = this.interrupted.signal;
    return new Promise((resolve, reject) => {
      const abort = () => { reject(this.failed?.error ?? new Error("provider ingress stopped")); };
      signal.addEventListener("abort", abort, { once: true });
      void this.storage.waitForCapacity().then(resolve, reject).finally(() => signal.removeEventListener("abort", abort));
    });
  }

  private markGap(gap: CoverageGap): void {
    const key = JSON.stringify([gap.instance, gap.store]);
    if (this.gaps.some((old) => old.instance === gap.instance && old.store === gap.store && old.gapSince <= gap.gapSince)) return;
    this.liveGaps.set(key, gap);
    this.onGap(gap);
  }

  drain(): Promise<void> {
    return this.applying ??= this.drainPrefix().catch((error: unknown) => {
      this.fence(error);
      throw error;
    }).finally(() => {
      this.applying = undefined;
      if (!this.failed && this.processedThrough < this.storage.progress.committed) void this.drain().catch(() => {});
    });
  }

  private fence(error: unknown): void {
    if (this.failed) return;
    this.failed = { error };
    this.interrupted.abort();
    this.log(`provider ingress application stalled: ${(error as Error).message}`);
    for (const { committed } of this.callbacks.values()) committed?.(error);
    this.callbacks.clear();
  }

  private async drainPrefix(): Promise<void> {
    if (this.failed) throw this.failed.error;
    while (this.processedThrough < this.storage.progress.committed) {
      const applied = this.processedThrough;
      const { committed } = this.storage.progress;
      const work: Promise<void>[] = [];
      let bytes = 0;
      for (let position = applied + 1; position <= committed && work.length < APPLY_EVENTS; position++) {
        const size = this.storage.sizeAt(position);
        // Include the raw buffer, the decoded JSON string, and the materialized event.
        if (work.length && bytes + 4 * size > APPLY_BYTES) break;
        bytes += 4 * size;
        let entry: Promise<void>;
        try {
          const record = await this.storage.read(position);
          if (!record) throw new Error(`committed ingress record ${position} is missing`);
          entry = this.applyOne(record);
        } catch (error) {
          entry = Promise.reject(error);
          void entry.catch(() => {});
          work.push(entry);
          break;
        }
        // A later read can fail before the batch waits for its already admitted effects.
        void entry.catch(() => {});
        work.push(entry);
      }
      const settled = await Promise.allSettled(work);
      const failure = settled.findIndex(result => result.status === "rejected");
      const advance = failure < 0 ? settled.length : failure;
      if (advance) {
        this.processedThrough = applied + advance;
        this.scheduleCheckpoint();
      }
      if (failure >= 0) throw (settled[failure] as PromiseRejectedResult).reason;
    }
  }

  private scheduleCheckpoint(): void {
    const uncheckpointed = this.processedThrough - this.storage.progress.applied;
    if (this.checkpointWork || uncheckpointed <= 0) return;
    if (uncheckpointed >= CHECKPOINT_EVENTS) {
      if (this.checkpointTimer) clearTimeout(this.checkpointTimer);
      this.checkpointTimer = undefined;
      void this.checkpoint().catch((error: unknown) => this.fence(error));
      return;
    }
    if (this.checkpointTimer) return;
    this.checkpointTimer = setTimeout(() => {
      this.checkpointTimer = undefined;
      void this.checkpoint().catch((error: unknown) => this.fence(error));
    }, CHECKPOINT_MS);
    this.checkpointTimer.unref();
  }

  private checkpoint(): Promise<void> {
    return this.checkpointWork ??= this.storage.checkpoint(this.processedThrough).finally(() => {
      this.checkpointWork = undefined;
      if (!this.failed) this.scheduleCheckpoint();
    });
  }

  private async applyOne(record: Positioned<ProviderEvent>): Promise<void> {
    const id = `${record.source.generation}:${record.source.ordinal}`;
    const original = this.callbacks.get(id);
    let notify = original?.committed;
    const confirm = (error?: unknown) => {
      const callback = notify;
      notify = undefined;
      callback?.(error);
    };
    try {
      if (!validFact(record.fact)) throw new Error(`invalid provider fact at ingress position ${record.position}`);
      // A durable ending lets the adapter release the old turn before Core
      // considers the thread idle. The ingress cursor still waits for all work.
      const observed = notify && record.fact.type === "turnCompleted"
        ? { ...record, fact: { ...record.fact, persisted: confirm } } : record;
      await this.apply(observed, original !== undefined);
      original?.releaseRequest?.();
      confirm();
    } catch (error) {
      confirm(error);
      throw error;
    } finally {
      this.callbacks.delete(id);
    }
  }

  /** Wait for the provider facts admitted before startup inventory reconciliation returned. */
  async settleAdmitted(): Promise<void> {
    await Promise.allSettled([...this.admittedFlushes]);
    await Promise.allSettled([...this.admittedWrites]);
    await this.drain();
  }

  stopAdmission(): void {
    this.accepting = false;
  }

  async close(): Promise<boolean> {
    this.stopAdmission();
    await Promise.allSettled(this.admittedFlushes);
    await Promise.allSettled(this.admittedWrites);
    try { await this.drain(); }
    catch (error) { if (!(error instanceof StorageBackpressure)) this.failed = { error }; }
    if (this.checkpointTimer) clearTimeout(this.checkpointTimer);
    this.checkpointTimer = undefined;
    try {
      while (!this.failed && this.processedThrough > this.storage.progress.applied) await this.checkpoint();
      await this.checkpointWork;
    } catch (error) { this.fence(error); }
    return (await this.storage.close()) && !this.failed;
  }
}
