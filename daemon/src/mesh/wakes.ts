// The daemon owns self-wakes even without a hub. Keep the handoff intent on disk
// before starting a turn, and use the transcript to recover its identity on restart.

import path from "node:path";
import { randomUUID } from "node:crypto";
import type { Core, DispatchHandle } from "../session/core.js";
import type { WakeNotice } from "../session/journal.js";
import type { ThreadRuntime } from "../session/thread.js";
import type { ThreadWake } from "../protocol/generated/types.js";
import type { MeshInputMessage } from "../providers/types.js";
import { scheduledWakeFrame } from "./format.js";
import { RpcError } from "../protocol/rpc.js";
import { readJson, syncDirectory, writeJsonAtomic } from "../util/fsx.js";

interface Schedule {
  id: string;
  root: string;
  intervalMs: number;
  due: number;
  total: number;
  remaining: number;
  requestedTurn?: string;
  requestedAt?: string;
  anchor?: { afterItemId?: string };
  handoff?: true;
  turnId?: string;
  /** Not the thread's own `wake_me_in`: HIRD resumes it when its usage limit resets (P630). */
  reason?: "limitReset";
  /**
   * The previous wake's handoff could not be confirmed and the schedule went on without it
   * (wake-uncertain-continues). A second unconfirmed handoff in a row ends the schedule.
   */
  afterUncertain?: true;
}

/** `superseded`: another turn started before a limit-reset wake was due (P630). */
type ScheduleState = "active" | "finished" | "stopped" | "replaced" | "uncertain" | "superseded";

interface ScheduleUpdate {
  threadId: string;
  item: WakeNotice;
}

interface WakeBudget {
  allows(root: string): boolean;
  beforeStart(threadId: string, root: string): void;
  failed(threadId: string): void;
  countTurn(id: string, root: string): Promise<void>;
}

const RETRY_MS = 30_000;

export interface WakeClock {
  now(): number;
  after(delay: number, fn: () => void): () => void;
}

const systemClock: WakeClock = {
  now: Date.now,
  after(delay, fn) {
    const timer = setTimeout(fn, delay);
    timer.unref();
    return () => clearTimeout(timer);
  },
};

function unavailable(rt: ThreadRuntime): boolean {
  return rt.deleted || rt.record.archived === true || !!rt.record.hold
    || rt.record.nativeDeleteInterrupted === "removed" || rt.record.nativeDeleteInterrupted === "reported";
}

/** What a limit-reset wake hands the harness (P630). No one's words but HIRD's. */
export const LIMIT_RESET_TEXT = "The usage limit that stopped this thread's last turn has reset. Continue the work from where it stopped.";

function limitText(state: ScheduleState): string {
  switch (state) {
    case "active": return "Resumes when the limit resets";
    case "finished": return "Resumed after the limit reset";
    case "stopped": return "Resume at the limit reset stopped";
    case "replaced": return "Resume at the limit reset replaced";
    case "superseded": return "Resume at the limit reset no longer needed — the thread went on";
    case "uncertain": return "Resume at the limit reset ended — uncertain handoff";
  }
}

function itemId(wake: Schedule): string {
  return `m_wake_${wake.id}_${wake.remaining}`;
}

export class Wakes {
  private readonly file: string;
  private schedules: Map<string, Schedule>;
  private readonly timers = new Map<string, () => void>();
  private readonly dispatches = new Map<string, DispatchHandle>();
  private readonly checking = new Set<string>();
  private serving = false;
  private updates: Map<string, ScheduleUpdate>;
  private flushing = false;
  private retryUpdates?: () => void;

  constructor(
    private readonly core: Core,
    home: string,
    private readonly log: (message: string) => void,
    private readonly budget: WakeBudget,
    private readonly clock: WakeClock = systemClock,
  ) {
    this.file = path.join(home, "wakes.json");
    const stored = readJson<[string, Schedule][] | { schedules: [string, Schedule][]; updates: ScheduleUpdate[] }>(this.file);
    this.schedules = new Map(Array.isArray(stored) ? stored : stored?.schedules);
    this.updates = new Map((stored && !Array.isArray(stored) ? stored.updates : []).map(row => [row.item.id, row]));
  }

  get pending(): boolean {
    return this.schedules.size > 0 || this.updates.size > 0;
  }

  async start(): Promise<void> {
    this.serving = true;
    await this.flushUpdates();
    for (const [id] of this.schedules) await this.run(id);
  }

  close(): void {
    this.serving = false;
    this.retryUpdates?.();
    this.retryUpdates = undefined;
    for (const cancel of this.timers.values()) cancel();
    this.timers.clear();
  }

  schedule(rt: ThreadRuntime, root: string, intervalMs: number, total: number): ThreadWake {
    const previous = this.schedules.get(rt.id);
    this.checkHandoff(rt.id, previous);
    const now = this.clock.now();
    const wake = { id: randomUUID(), root, intervalMs, due: now + intervalMs, total, remaining: total,
      requestedTurn: rt.activeTurn ?? "", requestedAt: new Date(now).toISOString(),
      anchor: this.core.wakeScheduleAnchor(rt) };
    const updates = previous ? [this.update(rt.id, previous, "replaced")] : [];
    this.save(rt.id, wake, [...updates, this.update(rt.id, wake, "active")]);
    this.dispatches.get(rt.id)?.cancel();
    this.arm(rt.id, intervalMs);
    this.publish(rt);
    return this.summary(rt)!;
  }

  /**
   * A turn of the thread stopped on its account's usage limit and its instance resumes at the
   * reset (P630): one wake at `resetsAt`. A schedule the thread asked for itself is left as it
   * is; an earlier limit-reset wake is replaced.
   */
  limitReached(rt: ThreadRuntime, root: string, resetsAt: number): ThreadWake | undefined {
    const previous = this.schedules.get(rt.id);
    if (previous && previous.reason !== "limitReset") return;
    this.checkHandoff(rt.id, previous);
    const now = this.clock.now();
    const wake: Schedule = { id: randomUUID(), root, intervalMs: 0, due: resetsAt, total: 1, remaining: 1,
      requestedTurn: rt.activeTurn ?? "", requestedAt: new Date(now).toISOString(),
      anchor: this.core.wakeScheduleAnchor(rt), reason: "limitReset" };
    const updates = previous ? [this.update(rt.id, previous, "replaced")] : [];
    this.save(rt.id, wake, [...updates, this.update(rt.id, wake, "active")]);
    this.dispatches.get(rt.id)?.cancel();
    this.arm(rt.id, resetsAt - now);
    this.publish(rt);
    return this.summary(rt);
  }

  /** A turn began. One that is not the limit-reset wake's own makes that wake moot (P630). */
  turnStarted(rt: ThreadRuntime): void {
    const wake = this.schedules.get(rt.id);
    if (wake?.reason !== "limitReset" || wake.handoff) return;
    try { this.end(rt, "superseded"); }
    catch (error) { this.log(`limit wake for ${rt.id}: ${(error as Error).message}`); }
  }

  stop(rt: ThreadRuntime, id?: string, publish = true): void {
    this.end(rt, "stopped", id, publish);
  }

  private end(rt: ThreadRuntime, state: ScheduleState, id?: string, publish = true): void {
    const wake = this.schedules.get(rt.id);
    if (wake && (id === undefined || wake.id === id)) {
      if (id !== undefined) this.checkHandoff(rt.id, wake);
      this.save(rt.id, undefined, [this.update(rt.id, wake, state)]);
      this.disarm(rt.id);
      this.dispatches.get(rt.id)?.cancel();
      if (publish) this.publish(rt);
      else this.core.activity.emit();
    }
  }

  private checkHandoff(id: string, wake: Schedule | undefined): void {
    if (wake?.handoff && !wake.turnId && this.dispatches.has(id)) {
      throw new RpcError("wake_handoff_in_progress", "HIRD has handed this wake to the harness and is waiting for it to confirm the turn.");
    }
  }

  inaccessible(rt: ThreadRuntime): void {
    if (!unavailable(rt)) return;
    try { this.stop(rt, undefined, false); }
    catch (error) {
      this.log(`wake cancellation for ${rt.id}: ${(error as Error).message}`);
      this.arm(rt.id, RETRY_MS);
    }
  }

  keeps(rt: ThreadRuntime): boolean {
    return !unavailable(rt) && this.schedules.has(rt.id);
  }

  summary(rt: ThreadRuntime): ThreadWake | undefined {
    const wake = this.schedules.get(rt.id);
    if (!wake || unavailable(rt)) return;
    const remaining = wake.remaining - (wake.turnId ? 1 : 0);
    return {
      id: wake.id, remaining, total: wake.total,
      queued: !wake.turnId && wake.due <= this.clock.now(),
      ...(!wake.turnId ? { nextFireAt: new Date(wake.due).toISOString() } : {}),
      ...(wake.reason ? { reason: wake.reason } : {}),
    };
  }

  /** A thread that was busy or held elsewhere can now accept input. */
  idle(id: string): void {
    const wake = this.schedules.get(id);
    if (wake && (wake.handoff || wake.due <= this.clock.now()) && !this.dispatches.has(id)) void this.run(id);
  }

  /** Continue clears the budget gate on due wakes for this orchestration. */
  budgetFreed(matches: (root: string) => boolean): void {
    for (const [id, wake] of this.schedules) if (matches(wake.root)) this.idle(id);
  }

  /** Use the journaled completion time, including when the provider ends before returning. */
  completed(rt: ThreadRuntime, turnId: string, at: string): void {
    const wake = this.schedules.get(rt.id);
    if (!wake) return;
    try {
      const observed = wake.turnId ?? (wake.handoff ? this.core.journalWake(rt, itemId(wake))?.turnId : undefined);
      if (observed === turnId) this.advance(rt, wake, at);
    } catch (error) {
      this.log(`wake completion for ${rt.id}: ${(error as Error).message}`);
      this.arm(rt.id, RETRY_MS);
    }
  }

  private advance(rt: ThreadRuntime, wake: Schedule, endedAt: string): void {
    if (wake.remaining === 1) this.save(rt.id, undefined, [this.update(rt.id, wake, "finished")]);
    else {
      const at = Date.parse(endedAt);
      const next = { ...wake, handoff: undefined, turnId: undefined, afterUncertain: undefined,
        remaining: wake.remaining - 1, due: (Number.isFinite(at) ? at : this.clock.now()) + wake.intervalMs };
      this.save(rt.id, next);
      this.arm(rt.id, next.due - this.clock.now());
    }
    this.publish(rt);
  }

  private publish(rt: ThreadRuntime): void {
    this.core.updateIndex(rt);
    this.core.activity.emit();
  }

  private update(threadId: string, wake: Schedule, state: ScheduleState): ScheduleUpdate {
    const text = wake.reason === "limitReset" ? limitText(state) : state === "active" ? "Wake scheduled" : state === "uncertain"
      ? "Wake schedule ended — uncertain handoff" : `Wake schedule ${state}`;
    return { threadId, item: {
      id: `wake-schedule:${wake.id}`, turnId: wake.requestedTurn ?? "", kind: "notice",
      status: "completed", noticeKind: "info", text,
      startedAt: wake.requestedAt,
      details: { type: "wakeSchedule", scheduleId: wake.id, state, total: wake.total, anchor: wake.anchor,
        ...(wake.reason ? { reason: wake.reason, resetsAt: new Date(wake.due).toISOString() } : {}) },
    } };
  }

  private write(schedules: Map<string, Schedule>, updates: Map<string, ScheduleUpdate>): void {
    this.core.opts.persistence.assertWritable("wake schedule");
    writeJsonAtomic(this.file, { schedules: [...schedules], updates: [...updates.values()] });
    syncDirectory(path.dirname(this.file));
    this.schedules = schedules;
    this.updates = updates;
  }

  private save(id: string, wake?: Schedule, changes: ScheduleUpdate[] = []): void {
    const next = new Map(this.schedules);
    if (wake) next.set(id, wake);
    else next.delete(id);
    const updates = new Map(this.updates);
    for (const row of changes) updates.set(row.item.id, row);
    this.write(next, updates);
    if (changes.length) queueMicrotask(() => void this.flushUpdates());
  }

  /** A crash between saving the schedule and journaling its card leaves this outbox intact. */
  private async flushUpdates(): Promise<void> {
    if (!this.serving || this.flushing) return;
    this.retryUpdates?.();
    this.retryUpdates = undefined;
    this.flushing = true;
    try {
      while (this.serving && this.updates.size) {
        const row = this.updates.values().next().value!;
        const rt = this.core.thread(row.threadId);
        if (rt && !rt.deleted) await this.core.journalWakeSchedule(rt, row.item);
        if (!this.serving) break;
        if (this.updates.get(row.item.id) !== row) continue;
        const next = new Map(this.updates);
        next.delete(row.item.id);
        this.write(this.schedules, next);
      }
    } catch (error) {
      this.log(`wake transcript: ${(error as Error).message}`);
      if (this.serving) this.retryUpdates = this.clock.after(RETRY_MS, () => void this.flushUpdates());
    } finally {
      this.flushing = false;
      this.core.activity.emit();
    }
  }

  private disarm(id: string): void {
    this.timers.get(id)?.();
    this.timers.delete(id);
  }

  private arm(id: string, delay: number): void {
    this.disarm(id);
    if (!this.serving) return;
    this.timers.set(id, this.clock.after(Math.max(0, delay), () => {
      this.timers.delete(id);
      void this.run(id);
    }));
  }

  private async run(id: string): Promise<void> {
    if (!this.serving || this.dispatches.has(id) || this.checking.has(id)) return;
    const wake = this.schedules.get(id);
    if (!wake) return;
    this.checking.add(id);
    try {
      const rt = this.core.thread(id);
      if (!rt) {
        this.save(id);
        this.core.activity.emit();
        return;
      }
      if (unavailable(rt)) {
        this.stop(rt);
        return;
      }
      if (wake.handoff) {
        const observed = this.core.journalWake(rt, itemId(wake), wake.turnId);
        if (observed?.endedAt !== undefined) this.advance(rt, wake, observed.endedAt);
        else if (observed && observed.turnId === rt.activeTurn) {
          if (!wake.turnId) {
            this.save(id, { ...wake, turnId: observed.turnId });
            this.publish(rt);
          }
        } else await this.uncertain(rt, wake);
        return;
      }
      const delay = wake.due - this.clock.now();
      if (delay > 0) {
        this.arm(id, delay);
        return;
      }
      this.publish(rt);
      if (rt.record.nativeDeleteInterrupted || !this.core.dispatchableNow(rt, true)
        || this.core.retentionFencesThread(id) || !this.budget.allows(wake.root)) {
        this.arm(id, RETRY_MS);
        return;
      }
      this.dispatch(rt, wake);
    } catch (error) {
      this.log(`wake for ${id}: ${(error as Error).message}`);
      this.arm(id, RETRY_MS);
    } finally {
      this.checking.delete(id);
    }
  }

  /**
   * HIRD cannot tell whether this wake reached the harness. It is never sent again (invariant
   * 10) and the warning stays in the thread. The schedule goes on to its next wake one interval
   * from now, unless this was its last wake or the previous handoff was unconfirmed too: then it
   * ends (wake-uncertain-continues).
   */
  private async uncertain(rt: ThreadRuntime, wake: Schedule): Promise<void> {
    const ends = wake.remaining <= 1 || wake.afterUncertain === true || wake.reason === "limitReset";
    const k = wake.total - wake.remaining + 1;
    const next = ends ? undefined : { ...wake, handoff: undefined, turnId: undefined, afterUncertain: true as const,
      remaining: wake.remaining - 1, due: this.clock.now() + wake.intervalMs };
    const text = !ends
      ? `HIRD could not confirm whether scheduled wake ${k} of ${wake.total} reached the harness. It will not be sent again; the schedule goes on with the next wake.`
      : wake.afterUncertain
        ? "HIRD could not confirm whether the scheduled wake reached the harness, for the second wake in a row. The wake schedule ended."
        : "HIRD could not confirm whether the scheduled wake reached the harness. The wake schedule ended.";
    await this.core.journalMeshNotice(rt, {
      id: `${itemId(wake)}:uncertain`, turnId: "", status: "completed", kind: "notice",
      noticeKind: "warning", text,
      details: { type: "wakeUncertain", scheduleId: wake.id },
    });
    if (this.schedules.get(rt.id) !== wake) return;
    if (!next) {
      this.end(rt, "uncertain");
      return;
    }
    this.save(rt.id, next);
    this.arm(rt.id, next.due - this.clock.now());
    this.publish(rt);
  }

  private dispatch(rt: ThreadRuntime, wake: Schedule): void {
    const id = rt.id;
    const k = wake.total - wake.remaining + 1;
    // A limit-reset wake carries nothing from anyone (P630): HIRD's own fixed words only.
    const text = wake.reason === "limitReset" ? LIMIT_RESET_TEXT : `Scheduled wake ${k} of ${wake.total} requested by this thread.`;
    const item: WakeNotice = {
      id: itemId(wake), turnId: "", status: "completed", kind: "notice", noticeKind: "wake",
      text: `HIRD: ${text}`,
      details: { type: "wakeDelivery", scheduleId: wake.id, ordinal: k, total: wake.total, ...(wake.reason ? { reason: wake.reason } : {}) },
    };
    const source: MeshInputMessage = { id: item.id, from: "hird", fromLabel: "HIRD", kind: "notice", wake: true, ownWake: true, text };
    const intent = { ...wake, handoff: true as const };
    const handle = this.core.enqueueAgentInput(id, {
      input: [{ type: "text", text: scheduledWakeFrame(item.id, item.text) }],
      mesh: [source],
      journalItems: [item],
      beforeHandoff: () => {
        // The provider calls this after preparation, immediately before its transport
        // send. Stop or replacement can win up to this point.
        const current = this.schedules.get(id);
        if (!this.serving || (current !== wake && current !== intent) || unavailable(rt) || this.core.retentionFencesThread(id)) {
          throw new RpcError("thread_in_use", "The scheduled wake is no longer eligible for delivery.");
        }
        // A fallback shares the original intent and budget reservation.
        if (current === intent) return;
        if (!this.budget.allows(wake.root)) {
          throw new RpcError("thread_in_use", "The scheduled wake is waiting for its orchestration budget.");
        }
        this.core.reserveWake(rt, item);
        this.save(id, intent);
        this.budget.beforeStart(id, wake.root);
      },
      onFailed: () => this.budget.failed(id),
      onStarted: async (turnId) => {
        if (this.serving && this.schedules.get(id) === intent) {
          this.save(id, { ...intent, turnId });
          this.publish(rt);
        }
        await this.budget.countTurn(id, wake.root);
      },
    });
    this.dispatches.set(id, handle);
    void handle.started.catch(async (error: RpcError) => {
      if (!this.serving || this.schedules.get(id) !== intent) return;
      if (error.code === "outcome_unknown") await this.uncertain(rt, intent);
      else if (error.code === "policy_denied") {
        await this.core.journalMeshNotice(rt, { ...item, id: `${item.id}:refused`, noticeKind: "warning",
          text: `HIRD ended the wake schedule after the harness refused delivery: ${error.message}` });
        if (this.schedules.get(id) === intent) this.stop(rt);
      } else this.save(id, wake);
    }).finally(() => {
      this.dispatches.delete(id);
      const current = this.schedules.get(id);
      if (this.serving && current && !current.turnId) {
        this.arm(id, current.id === wake.id && current.remaining === wake.remaining ? RETRY_MS : current.due - this.clock.now());
      }
    }).catch(error => this.log(`wake for ${id}: ${(error as Error).message}`));
  }
}
