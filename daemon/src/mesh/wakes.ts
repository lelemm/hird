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
  handoff?: true;
  turnId?: string;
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

  constructor(
    private readonly core: Core,
    home: string,
    private readonly log: (message: string) => void,
    private readonly budget: WakeBudget,
    private readonly clock: WakeClock = systemClock,
  ) {
    this.file = path.join(home, "wakes.json");
    this.schedules = new Map(readJson<[string, Schedule][]>(this.file));
  }

  get pending(): boolean {
    return this.schedules.size > 0;
  }

  async start(): Promise<void> {
    this.serving = true;
    for (const [id] of this.schedules) await this.run(id);
  }

  close(): void {
    this.serving = false;
    for (const cancel of this.timers.values()) cancel();
    this.timers.clear();
  }

  schedule(rt: ThreadRuntime, root: string, intervalMs: number, total: number): ThreadWake {
    this.checkHandoff(rt.id, this.schedules.get(rt.id));
    const wake = { id: randomUUID(), root, intervalMs, due: this.clock.now() + intervalMs, total, remaining: total };
    this.save(rt.id, wake);
    this.dispatches.get(rt.id)?.cancel();
    this.arm(rt.id, intervalMs);
    this.publish(rt);
    return this.summary(rt)!;
  }

  stop(rt: ThreadRuntime, id?: string, publish = true): void {
    const wake = this.schedules.get(rt.id);
    if (wake && (id === undefined || wake.id === id)) {
      if (id !== undefined) this.checkHandoff(rt.id, wake);
      this.save(rt.id);
      this.disarm(rt.id);
      this.dispatches.get(rt.id)?.cancel();
      if (publish) this.publish(rt);
      else this.core.activity.emit();
    }
  }

  private checkHandoff(id: string, wake: Schedule | undefined): void {
    if (wake?.handoff && !wake.turnId && this.dispatches.has(id)) {
      throw new RpcError("wake_handoff_in_progress", "YAAC has handed this wake to the harness and is waiting for it to confirm the turn.");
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
    if (!remaining) return;
    return {
      id: wake.id, remaining, total: wake.total,
      queued: !wake.turnId && wake.due <= this.clock.now(),
      ...(!wake.turnId ? { nextFireAt: new Date(wake.due).toISOString() } : {}),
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
    if (wake.remaining === 1) this.save(rt.id);
    else {
      const at = Date.parse(endedAt);
      const next = { id: wake.id, root: wake.root, intervalMs: wake.intervalMs, total: wake.total,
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

  private save(id: string, wake?: Schedule): void {
    this.core.opts.persistence.assertWritable("wake schedule");
    const next = new Map(this.schedules);
    if (wake) next.set(id, wake);
    else next.delete(id);
    writeJsonAtomic(this.file, [...next]);
    syncDirectory(path.dirname(this.file));
    this.schedules = next;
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

  private async uncertain(rt: ThreadRuntime, wake: Schedule): Promise<void> {
    await this.core.journalMeshNotice(rt, {
      id: `${itemId(wake)}:uncertain`, turnId: "", status: "completed", kind: "notice",
      noticeKind: "warning",
      text: "YAAC could not confirm whether the scheduled wake reached the harness. The wake schedule ended.",
    });
    if (this.schedules.get(rt.id) === wake) this.stop(rt);
  }

  private dispatch(rt: ThreadRuntime, wake: Schedule): void {
    const id = rt.id;
    const k = wake.total - wake.remaining + 1;
    const text = `Scheduled wake ${k} of ${wake.total} requested by this thread.`;
    const item: WakeNotice = {
      id: itemId(wake), turnId: "", status: "completed", kind: "notice", noticeKind: "wake",
      text: `YAAC: ${text}`,
    };
    const source: MeshInputMessage = { id: item.id, from: "yaac", fromLabel: "YAAC", kind: "notice", wake: true, text };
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
          text: `YAAC ended the wake schedule after the harness refused delivery: ${error.message}` });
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
