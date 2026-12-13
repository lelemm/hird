// Schedules (P627, docs/07-ui.md#schedules-tab): saved prompts that start threads by
// themselves. A schedule is stored on its target and fires here with or without a hub attached,
// as a scheduled wake does (mesh/wakes.ts). Only an attached client's request creates, changes,
// runs, pauses or deletes one. An agent can only propose one (`propose_schedule`): the proposal
// is a `scheduleProposal` request in its thread, and only the user's answer saves it.
//
// A run is never retried (invariant 10): a run that is skipped or fails is recorded, and the
// next run is the next due time. The next due time is written before a run starts, so a crash
// in the middle of one cannot fire it twice.
//
// A schedule can also run on a forge event (`scheduleForgeEvents`, forge/events.ts): it has no
// due time; hirdd reads the event's state from GitHub every few minutes while it is not paused.
// The first read after a save or a resume is the baseline and fires nothing; after that each
// new occurrence fires once. What the event says reaches the agent as framed forge data after
// the user's saved prompt, never as part of it, and is shown on the run's divider.

import fs from "node:fs";
import path from "node:path";
import { randomUUID } from "node:crypto";
import type { ClientLink, Core } from "./core.js";
import type { RequestRecord, ThreadRuntime } from "./thread.js";
import type { ConnectionView } from "../protocol/connection.js";
import type {
  ForgeWhen, Item, ModeInfo, RequestResponse, Schedule, ScheduleDraft, ScheduleProposalAnswer, ScheduleRun, ScheduleRunOutcome,
  ScheduleWhen, WeeklyWhen,
} from "../protocol/generated/types.js";
import type { Forge } from "../forge/forge.js";
import { ForgeError } from "../forge/types.js";
import {
  FORGE_EVENT_BACKOFF_MAX_MS, FORGE_EVENT_KINDS, FORGE_EVENT_POLL_MS, FORGE_EVENTS_PER_RUN, diffEvents, forgeDataBody, forgeDataFrame,
  forgeEventDetails, forgeWhenInWords, readForgeEvents, validBranchName, type ForgeEvent, type ForgeRead,
} from "../forge/events.js";
import { RATE_PAUSE_MS } from "../forge/forge.js";
import { NotActed } from "./ops.js";
import { exceeds, tierLabel } from "../mesh/modes.js";
import { METHODS, NOTIFICATIONS } from "../protocol/generated/constants.js";
import { RpcError } from "../protocol/rpc.js";
import { neverAsks } from "../mesh/modes.js";
import { readJson, syncDirectory, writeJsonAtomic } from "../util/fsx.js";
import type { MethodHandler } from "./client.js";

/** How many runs a schedule remembers, newest first. */
export const SCHEDULE_RUNS_KEPT = 20;
/** A due time noticed later than this (the target slept, hirdd was down) is recorded as missed. */
export const SCHEDULE_MISSED_AFTER_MS = 10 * 60 * 1000;
/** The longest prompt an agent can propose, in UTF-8 bytes. */
export const PROPOSAL_PROMPT_MAX_BYTES = 16 * 1024;
/** The longest title an agent can propose, in characters. */
const PROPOSAL_TITLE_MAX = 120;
/** What `propose_schedule` takes; everything else comes from the proposing thread. */
const PROPOSAL_ARGS = new Set(["title", "days", "hour", "minute", "prompt", "runMode", "mode"]);
/** Timers are re-armed at least this often, so a suspended machine notices a due time promptly. */
const MAX_TIMER_MS = 15 * 60 * 1000;

export interface ScheduleClock {
  now(): number;
  after(delay: number, fn: () => void): () => void;
}

const systemClock: ScheduleClock = {
  now: Date.now,
  after(delay, fn) {
    const timer = setTimeout(fn, delay);
    timer.unref();
    return () => clearTimeout(timer);
  },
};

/** What is on disk: the protocol's schedule and what this module needs to fire it. */
interface StoredSchedule extends Schedule {
  /** The thread of the last run that started (a new-thread schedule's skip rule). */
  lastThreadId?: string;
  /** A run between "about to start" and "recorded": found on restart, it is never re-sent. */
  inFlight?: { at: string; manual: boolean; noticeId: string };
  /** A forge schedule's reading of its event. Absent: the next read is the baseline. */
  forgeState?: ForgeState;
}

interface ForgeState {
  /** The baseline was read: from now on a new key fires. */
  baseline: boolean;
  /** The event keys already seen, newest first (bounded). */
  seen: string[];
  /** When the forge may be asked next. */
  nextPollAt?: string;
  /** Reads that failed in a row, for the backoff. */
  failures: number;
  /** The last error recorded as a run: the same error again is not recorded again. */
  lastError?: string;
  /** The repository the baseline was read from (`host/owner/repo`): another one starts anew. */
  repo?: string;
}

interface StoreFile {
  schedules: StoredSchedule[];
}

// ── When ─────────────────────────────────────────────────────────────────────────────────

const DAY_NAMES = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

function pad(n: number): string {
  return String(n).padStart(2, "0");
}

/** "Weekdays 08:00", "Every day 07:30", "Mon, Thu 18:00". */
export function whenInWords(when: WeeklyWhen): string {
  const days = [...new Set(when.days)].sort((a, b) => a - b);
  const key = days.join(",");
  const label = key === "1,2,3,4,5,6,7" ? "Every day" : key === "1,2,3,4,5" ? "Weekdays"
    : key === "6,7" ? "Weekends" : days.map((d) => DAY_NAMES[d - 1]).join(", ");
  return `${label} ${pad(when.hour)}:${pad(when.minute)}`;
}

/** The *when* in words, as the list and the run's divider say it. */
export function scheduleWhenInWords(when: ScheduleWhen): string {
  return when.type === "forge" ? forgeWhenInWords(when) : whenInWords(when as WeeklyWhen);
}

const formatters = new Map<string, Intl.DateTimeFormat>();

function formatter(timeZone: string): Intl.DateTimeFormat {
  let f = formatters.get(timeZone);
  if (!f) {
    f = new Intl.DateTimeFormat("en-US", {
      timeZone, hourCycle: "h23", year: "numeric", month: "numeric", day: "numeric",
      hour: "numeric", minute: "numeric", second: "numeric",
    });
    formatters.set(timeZone, f);
  }
  return f;
}

export function validTimeZone(timeZone: unknown): timeZone is string {
  if (typeof timeZone !== "string" || !timeZone) return false;
  try {
    formatter(timeZone);
    return true;
  } catch {
    return false;
  }
}

interface Wall { year: number; month: number; day: number; hour: number; minute: number }

function wallAt(ms: number, timeZone: string): Wall & { second: number } {
  const parts: Record<string, number> = {};
  for (const p of formatter(timeZone).formatToParts(new Date(ms))) if (p.type !== "literal") parts[p.type] = Number(p.value);
  return { year: parts.year!, month: parts.month!, day: parts.day!, hour: parts.hour! % 24, minute: parts.minute!, second: parts.second! };
}

/** The zone's offset from UTC at `ms`, in milliseconds (whole seconds). */
function offsetAt(ms: number, timeZone: string): number {
  const w = wallAt(ms, timeZone);
  const asUtc = Date.UTC(w.year, w.month - 1, w.day, w.hour, w.minute, w.second);
  return asUtc - Math.floor(ms / 1000) * 1000;
}

/**
 * The instant a wall-clock time occurs in `timeZone`. A time that occurs twice (clocks go back)
 * is its first occurrence; a time that does not occur (clocks go forward) is the same distance
 * past the gap, as the wall clock reads after the change (02:30 in a 02:00→03:00 gap is 03:30).
 */
export function wallToInstant(w: Wall, timeZone: string): number {
  const guess = Date.UTC(w.year, w.month - 1, w.day, w.hour, w.minute);
  const before = offsetAt(guess - 36 * 3600_000, timeZone);
  const after = offsetAt(guess + 36 * 3600_000, timeZone);
  const matches = [...new Set([before, after, offsetAt(guess, timeZone)])]
    .map((o) => guess - o)
    .filter((t) => {
      const back = wallAt(t, timeZone);
      return back.year === w.year && back.month === w.month && back.day === w.day && back.hour === w.hour && back.minute === w.minute;
    })
    .sort((a, b) => a - b);
  return matches[0] ?? guess - before;
}

/** The first time strictly after `after` that `when` comes due. */
export function nextWeekly(when: WeeklyWhen, after: number): number {
  const today = wallAt(after, when.timeZone);
  for (let k = 0; k <= 8; k++) {
    const date = new Date(Date.UTC(today.year, today.month - 1, today.day + k));
    const iso = date.getUTCDay() === 0 ? 7 : date.getUTCDay();
    if (!when.days.includes(iso)) continue;
    const t = wallToInstant({
      year: date.getUTCFullYear(), month: date.getUTCMonth() + 1, day: date.getUTCDate(), hour: when.hour, minute: when.minute,
    }, when.timeZone);
    if (t > after) return t;
  }
  throw new Error("a weekly schedule with days always comes due within eight days");
}

// ── Validation ───────────────────────────────────────────────────────────────────────────

function invalid(message: string): RpcError {
  return new RpcError("invalid_params", message);
}

function optionalString(v: unknown, key: string): string | null {
  if (v === undefined || v === null) return null;
  if (typeof v !== "string" || !v) throw invalid(`${key} must be a non-empty string when present`);
  return v;
}

function int(v: unknown, lo: number, hi: number): v is number {
  return typeof v === "number" && Number.isInteger(v) && v >= lo && v <= hi;
}

/** The draft's shape. The instance, folder and mode are checked against the target separately. */
export function parseDraft(raw: unknown): ScheduleDraft {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) throw invalid("draft is required");
  const d = raw as Record<string, unknown>;
  const when = d.when as Record<string, unknown> | undefined;
  if (!when || typeof when !== "object") throw invalid("when is required");
  let parsedWhen: ScheduleWhen;
  if (when.type === "forge") {
    if (!FORGE_EVENT_KINDS.includes(when.event as never)) throw invalid(`this target cannot run on the forge event ${JSON.stringify(when.event)}`);
    const event = when.event as ForgeWhen["event"];
    if (event === "checksFailed") {
      const branch = when.branch;
      if (typeof branch !== "string" || !branch.trim()) throw invalid("A schedule on failed checks needs a branch: the branch whose checks it watches.");
      if (!validBranchName(branch)) throw invalid(`${JSON.stringify(branch)} is not a valid branch name.`);
      parsedWhen = { type: "forge", event, branch };
    } else {
      // Only failed checks are about a branch.
      parsedWhen = { type: "forge", event };
    }
  } else if (when.type === "weekly") {
    const days = when.days;
    if (!Array.isArray(days) || days.length === 0 || !days.every((x) => int(x, 1, 7))) {
      throw invalid("days must list at least one ISO weekday, 1 (Monday) through 7 (Sunday)");
    }
    if (!int(when.hour, 0, 23)) throw invalid("hour must be 0–23");
    if (!int(when.minute, 0, 59)) throw invalid("minute must be 0–59");
    if (!validTimeZone(when.timeZone)) throw invalid(`unknown time zone ${JSON.stringify(when.timeZone)}`);
    parsedWhen = { type: "weekly", days: [...new Set(days as number[])].sort((a, b) => a - b), hour: when.hour, minute: when.minute, timeZone: when.timeZone };
  } else {
    throw invalid(`this target cannot run a schedule of type ${JSON.stringify(when.type)}`);
  }
  if (typeof d.instance !== "string" || !d.instance) throw invalid("instance is required");
  if (typeof d.cwd !== "string" || !d.cwd) throw invalid("cwd is required");
  if (typeof d.prompt !== "string" || !d.prompt.trim()) throw invalid("the prompt is empty");
  if (d.runMode !== "newThread" && d.runMode !== "sameThread") throw invalid("runMode must be newThread or sameThread");
  if (d.title !== undefined && d.title !== null && typeof d.title !== "string") throw invalid("title must be a string");
  const draft: ScheduleDraft = {
    title: typeof d.title === "string" ? d.title.trim() : "",
    when: parsedWhen,
    instance: d.instance,
    cwd: d.cwd,
    prompt: d.prompt,
    runMode: d.runMode,
  };
  const project = optionalString(d.project, "project");
  const model = optionalString(d.model, "model");
  const effort = optionalString(d.effort, "effort");
  const mode = optionalString(d.mode, "mode");
  if (project) draft.project = project;
  if (model) draft.model = model;
  if (effort) draft.effort = effort;
  if (mode) draft.mode = mode;
  return draft;
}

const NEVER_ASK = "A never-ask mode cannot be saved in a schedule (N37).";
/** No mode saved, and the instance does not say which mode it starts in: it could be one that
 * never asks, configured outside HIRD, and a run has nobody there to approve. */
const UNKNOWN_MODE = "Choose a mode: this harness does not say which mode it starts in, and a schedule runs with nobody there to approve.";

function unavailable(rt: ThreadRuntime | undefined): boolean {
  return !rt || rt.deleted || rt.record.archived === true
    || rt.record.nativeDeleteInterrupted === "removed" || rt.record.nativeDeleteInterrupted === "reported";
}

/** Whether a run's thread is still at work: a turn running, starting, or queued. */
function stillRunning(rt: ThreadRuntime): boolean {
  return !!rt.activeTurn || !!rt.expectTurn || rt.dispatching || rt.claimed || rt.opening
    || rt.queue.length > 0 || rt.userQueue.length > 0;
}

function message(error: unknown): string {
  return (error as Error)?.message ?? String(error);
}

function code(error: unknown): string | undefined {
  return error instanceof RpcError ? error.code : (error as { error?: RpcError })?.error?.code;
}

// ── The store and timer ──────────────────────────────────────────────────────────────────

/**
 * Whether a schedule saved as `next` still continues the thread `previous` continued: the same
 * instance (invariant 2), the same folder, and still "Continue the same thread".
 */
function continuesWith(previous: ScheduleDraft, next: ScheduleDraft): boolean {
  return next.runMode === "sameThread" && previous.instance === next.instance
    && path.resolve(previous.cwd) === path.resolve(next.cwd);
}

export class Schedules {
  private readonly file: string;
  private schedules: Map<string, StoredSchedule>;
  private readonly timers = new Map<string, () => void>();
  private readonly firing = new Set<string>();
  private readonly answering = new Set<string>();
  /** Forge schedules whose read is in flight. */
  private readonly polling = new Set<string>();
  private serving = false;
  /** Tells a thread something as a passive HIRD notice (the mesh's notice path). */
  notice: ((threadId: string, text: string) => void) | null = null;
  /** The forge service (the PR badges' `gh` login, cache and rate-limit pause): forge events. */
  forge: Forge | null = null;
  /** Runs being started now (`fire`), drained before a stop quiesces the providers. */
  private readonly launches = new Set<Promise<void>>();

  constructor(
    private readonly core: Core,
    home: string,
    private readonly log: (message: string) => void,
    private readonly clock: ScheduleClock = systemClock,
  ) {
    this.file = path.join(home, "schedules.json");
    const stored = readJson<StoreFile>(this.file);
    this.schedules = new Map((stored?.schedules ?? []).map((s) => [s.id, s]));
  }

  /** A schedule that can still come due keeps hirdd running with no hub attached. */
  get active(): boolean {
    for (const s of this.schedules.values()) if (!s.paused) return true;
    return this.firing.size > 0;
  }

  async start(): Promise<void> {
    this.serving = true;
    for (const s of [...this.schedules.values()]) {
      if (s.inFlight) await this.recoverInFlight(s);
    }
    for (const id of this.schedules.keys()) this.check(id);
  }

  close(): void {
    this.serving = false;
    for (const cancel of this.timers.values()) cancel();
    this.timers.clear();
  }

  /** Waits for the runs already starting, so a stop does not cut a launch it accepted. */
  async drain(): Promise<void> {
    while (this.launches.size > 0) await Promise.allSettled([...this.launches]);
  }

  methods(): Map<string, MethodHandler> {
    const gate = (client: { view: ConnectionView }) => {
      if (!client.view.features.allows("schedules")) throw new RpcError("capability_missing", "Schedules were not negotiated.");
    };
    const id = (p: Record<string, unknown>) => {
      if (typeof p.id !== "string" || !p.id) throw invalid("id is required");
      return p.id;
    };
    return new Map<string, MethodHandler>([
      [METHODS.SCHEDULE_LIST, (c) => { gate(c); return { schedules: this.list() }; }],
      [METHODS.SCHEDULE_SAVE, (c, p) => {
        gate(c);
        const when = (p.draft as { when?: { type?: unknown } } | undefined)?.when;
        if (when?.type === "forge" && !c.view.features.allows("scheduleForgeEvents")) {
          throw new RpcError("capability_missing", "Schedules on forge events were not negotiated.");
        }
        return this.core.ops.run(METHODS.SCHEDULE_SAVE, p.opId, async () => ({
          schedule: await this.save(p.id === undefined || p.id === null ? undefined : id(p), p.draft),
        }));
      }],
      [METHODS.SCHEDULE_SET_PAUSED, (c, p) => {
        gate(c);
        return this.core.ops.run(METHODS.SCHEDULE_SET_PAUSED, p.opId, async () => {
          if (typeof p.paused !== "boolean") throw invalid("paused must be a boolean");
          return { schedule: this.setPaused(id(p), p.paused) };
        });
      }],
      [METHODS.SCHEDULE_RUN_NOW, (c, p) => {
        gate(c);
        return this.core.ops.run(METHODS.SCHEDULE_RUN_NOW, p.opId, async () => ({ schedule: await this.runNow(id(p)) }));
      }],
      [METHODS.SCHEDULE_DELETE, (c, p) => {
        gate(c);
        return this.core.ops.run(METHODS.SCHEDULE_DELETE, p.opId, async () => {
          this.delete(id(p));
          return {};
        });
      }],
    ]);
  }

  list(): Schedule[] {
    return [...this.schedules.values()].sort((a, b) => a.createdAt.localeCompare(b.createdAt)).map((s) => this.public(s));
  }

  get(id: string): Schedule | undefined {
    const s = this.schedules.get(id);
    return s && this.public(s);
  }

  async save(id: string | undefined, raw: unknown, origin?: { proposal: NonNullable<Schedule["proposal"]>; threadId?: string }): Promise<Schedule> {
    const draft = parseDraft(raw);
    this.checkDraft(draft);
    if (id !== undefined) this.require(id);
    if (draft.when.type === "forge") await this.checkForgeDraft(draft);
    // Read after the forge check: the schedule may have changed while it ran.
    const previous = id === undefined ? undefined : this.require(id);
    const now = this.clock.now();
    const next: StoredSchedule = previous
      ? { ...previous, draft }
      : { id: randomUUID(), draft, paused: false, runs: [], createdAt: new Date(now).toISOString() };
    if (origin && !previous) {
      next.proposal = { ...origin.proposal };
      if (origin.threadId && draft.runMode === "sameThread") next.threadId = origin.threadId;
    }
    // A thread's provider never changes (invariant 2): another instance means another thread;
    // and a continued thread works in its own folder, so another folder means another thread.
    if (previous && !continuesWith(previous.draft, draft)) delete next.threadId;
    if (draft.when.type === "forge") {
      // A forge schedule has no due time. Another event or repository starts from a new baseline.
      delete next.nextRunAt;
      if (!previous || JSON.stringify(previous.draft.when) !== JSON.stringify(draft.when) || previous.draft.project !== draft.project) {
        delete next.forgeState;
      }
    } else {
      delete next.forgeState;
      if (next.paused) delete next.nextRunAt;
      else next.nextRunAt = new Date(nextWeekly(draft.when as WeeklyWhen, now)).toISOString();
    }
    this.put(next);
    return this.public(next);
  }

  setPaused(id: string, paused: boolean): Schedule {
    const s = this.require(id);
    const next: StoredSchedule = { ...s, paused };
    if (s.draft.when.type === "forge") {
      // Events while paused are not acted on: a resume reads a new baseline.
      if (paused !== s.paused) delete next.forgeState;
      this.put(next);
      return this.public(next);
    }
    if (paused) delete next.nextRunAt;
    else if (s.paused || !s.nextRunAt) next.nextRunAt = new Date(nextWeekly(s.draft.when as WeeklyWhen, this.clock.now())).toISOString();
    this.put(next);
    return this.public(next);
  }

  delete(id: string): void {
    this.require(id);
    const next = new Map(this.schedules);
    next.delete(id);
    this.write(next);
    this.disarm(id);
    this.changed({ deleted: id });
  }

  /** **Run now**: one run outside the *when*; its outcome is the newest run. */
  async runNow(id: string): Promise<Schedule> {
    this.require(id);
    await this.fire(id, true);
    const s = this.schedules.get(id);
    if (!s) throw invalid(`schedule ${id} was deleted`);
    return this.public(s);
  }

  // ── Proposals (`propose_schedule`) ─────────────────────────────────────────────────────

  /**
   * An agent's `propose_schedule`: the draft is built from the arguments the agent may give
   * (title, when, prompt, run mode, a mode no higher than its own) and, for everything else,
   * from `rt` — the thread its ticket authenticated, never from arguments. Raised as a
   * `scheduleProposal` request in that thread and returned at once; nothing is saved.
   */
  async propose(rt: ThreadRuntime, args: Record<string, unknown>, timeZone: string): Promise<string> {
    const unknown = Object.keys(args).filter((k) => !PROPOSAL_ARGS.has(k));
    if (unknown.length) {
      throw invalid(`propose_schedule does not take ${unknown.join(", ")}. It takes only title, days, hour, minute, prompt, runMode and mode; the provider instance, folder, project, model and effort are your own thread's.`);
    }
    if (rt.deleted || rt.record.archived) throw invalid("This thread cannot propose a schedule while archived.");
    const title = args.title === undefined || args.title === null ? "" : args.title;
    if (typeof title !== "string" || title.length > PROPOSAL_TITLE_MAX) throw invalid(`title must be a string of at most ${PROPOSAL_TITLE_MAX} characters`);
    const prompt = args.prompt;
    if (typeof prompt !== "string" || !prompt.trim()) throw invalid("prompt is required: the message each run sends, as the user's own words once the user saves it");
    if (Buffer.byteLength(prompt) > PROPOSAL_PROMPT_MAX_BYTES) throw invalid(`prompt is longer than ${PROPOSAL_PROMPT_MAX_BYTES / 1024} KiB`);
    const runMode = args.runMode ?? "newThread";
    if (runMode !== "newThread" && runMode !== "sameThread") throw invalid("runMode must be newThread or sameThread");
    const eff = await this.core.computeEffective(rt);
    const instance = this.core.registry.get(rt.record.instance);
    if (!instance) throw new RpcError("instance_not_found", "This thread's provider instance is not on this target any more.");
    const modes: ModeInfo[] = [...(eff.modes ?? []), ...(instance.descriptor.modes ?? [])];
    const currentId = this.core.threadModeNow(rt) ?? eff.applied?.mode ?? null;
    const current = currentId ? modes.find((m) => m.id === currentId) ?? null : modes.find((m) => m.isDefault) ?? null;
    let mode: string | null = currentId;
    if (args.mode !== undefined && args.mode !== null) {
      if (typeof args.mode !== "string" || !args.mode) throw invalid("mode must be a mode id of this thread's provider");
      const wanted = modes.find((m) => m.id === args.mode);
      if (!wanted) throw invalid(`${instance.descriptor.displayName} has no mode ${args.mode}. Its modes: ${modes.filter((m, i) => modes.findIndex((x) => x.id === m.id) === i).map((m) => m.id).join(", ") || "none"}.`);
      if (wanted.id !== currentId) {
        if (!current) throw new RpcError("policy_denied", `This thread's own mode is not known, so ${tierLabel(wanted)} cannot be checked against it. Leave mode out to propose this thread's mode.`);
        if (exceeds(wanted, current)) throw new RpcError("policy_denied", `A proposal cannot ask for a tier above this thread's: ${tierLabel(wanted)} is more permissive than ${tierLabel(current)}.`);
      }
      mode = wanted.id;
    } else if (neverAsks(current)) {
      throw new RpcError("policy_denied", `${NEVER_ASK} This thread is in ${tierLabel(current!)}, which never asks; pass a mode the user can approve (one that asks before acting).`);
    }
    const draft = parseDraft({
      title: title.trim(),
      when: { type: "weekly", days: args.days, hour: args.hour, minute: args.minute ?? 0, timeZone },
      instance: rt.record.instance, cwd: rt.record.cwd, project: this.projectOf(rt),
      model: eff.applied?.model ?? this.core.summaryOf(rt).model ?? null, effort: eff.applied?.effort ?? null, mode,
      prompt, runMode,
    });
    this.checkDraft(draft);
    const requestId = `sp-${randomUUID()}`;
    await this.core.raiseMeshRequest(rt.id, requestId, { requestKind: "scheduleProposal", draft });
    return `Proposed to the user as a schedule: ${this.titleOf(draft)}, ${whenInWords(draft.when as WeeklyWhen)} (${timeZone}). Nothing runs until the user saves it; you will be told what they decide.`;
  }

  /**
   * The user's answer to a `scheduleProposal` (`request/respond`, from a client only). Save:
   * saved exactly as `schedule/save` would, then the answer is recorded with the schedule's id.
   * Dismiss: nothing is saved. The proposing thread is told the outcome as a HIRD notice.
   * A crash between the save and the record leaves the request pending; answering again finds
   * the schedule this request already saved instead of saving a second one.
   */
  async answerProposal(rt: ThreadRuntime, rec: RequestRecord, response: RequestResponse, client: ClientLink): Promise<void> {
    const notActed = (e: unknown) => e instanceof RpcError ? new NotActed(e) : e;
    if (response.requestKind !== "scheduleProposal") throw new NotActed(invalid("a schedule proposal answer is required"));
    const proposed = rec.raised?.request.requestKind === "scheduleProposal" ? rec.raised.request.draft : null;
    if (!proposed) throw new NotActed(new RpcError("pending_work_unknown", "HIRD could not read this proposal."));
    if (this.answering.has(rec.requestId)) throw new NotActed(new RpcError("request_not_pending", "Another answer to this proposal is being saved."));
    this.answering.add(rec.requestId);
    try {
      const origin = { threadId: rt.id, requestId: rec.requestId };
      const already = [...this.schedules.values()].find((s) => s.proposal?.threadId === origin.threadId && s.proposal.requestId === origin.requestId);
      let answer: ScheduleProposalAnswer & { requestKind: "scheduleProposal" };
      let draft: ScheduleDraft | null = null;
      let edited = false;
      if (response.decision === "save") {
        try {
          draft = parseDraft(response.draft ?? proposed);
          this.checkDraft(draft);
        } catch (e) { throw notActed(e); }
        edited = JSON.stringify(draft) !== JSON.stringify(parseDraft(proposed));
        let saved: Schedule;
        try {
          // The proposing thread is continued only in its own instance and folder.
          const continues = draft.instance === rt.record.instance && path.resolve(draft.cwd) === path.resolve(rt.record.cwd);
          // After a crash between a save and its record, the schedule exists: an edited answer
          // is applied to it, not dropped while confirming it.
          saved = already
            ? (response.draft ? await this.save(already.id, draft) : this.public(already))
            : await this.save(undefined, draft, { proposal: origin, ...(continues ? { threadId: rt.id } : {}) });
        } catch (e) { throw notActed(e); }
        answer = { requestKind: "scheduleProposal", decision: "save", ...(response.draft ? { draft } : {}), scheduleId: saved.id };
      } else if (response.decision === "dismiss") {
        // Only after a crash between a save and its record: that save was never confirmed.
        if (already) this.delete(already.id);
        answer = { requestKind: "scheduleProposal", decision: "dismiss" };
      } else {
        throw new NotActed(invalid("decision must be save or dismiss"));
      }
      await this.core.resolveOwnRequest(rt, rec, answer, client);
      const what = `"${this.titleOf(draft ?? proposed)}" (${scheduleWhenInWords((draft ?? proposed).when)})`;
      this.notice?.(rt.id, answer.decision === "save"
        ? `The user saved the schedule you proposed: ${what}${edited ? ", after editing it" : ""}. It runs as the user's own prompt; only the user can change, pause or delete it.`
        : `The user dismissed the proposed schedule ${what}. Nothing was saved.`);
    } finally {
      this.answering.delete(rec.requestId);
    }
  }

  /** The project whose folder holds the thread's folder: its own, else the closest containing one. */
  private projectOf(rt: ThreadRuntime): string | null {
    const ref = this.core.summaryOf(rt).project;
    if (ref?.kind === "user" && ref.id && this.core.projects.get(ref.id)) return ref.id;
    const cwd = path.resolve(rt.record.cwd);
    let best: { id: string; depth: number } | null = null;
    for (const p of this.core.projects.list()) {
      const rel = path.relative(path.resolve(p.folder), cwd);
      if (rel.startsWith("..") || path.isAbsolute(rel)) continue;
      const depth = path.resolve(p.folder).length;
      if (!best || depth > best.depth) best = { id: p.id, depth };
    }
    return best?.id ?? null;
  }

  private threadTitle(threadId: string): string {
    const rt = this.core.thread(threadId);
    return rt && !rt.deleted ? this.core.summaryOf(rt).title || "an untitled thread" : "a deleted thread";
  }

  // ── Firing ─────────────────────────────────────────────────────────────────────────────

  private check(id: string): void {
    const s = this.schedules.get(id);
    if (this.serving && s && !s.paused && s.draft.when.type === "forge") {
      this.checkForge(s);
      return;
    }
    if (!this.serving || !s || s.paused || !s.nextRunAt) {
      this.disarm(id);
      return;
    }
    const due = Date.parse(s.nextRunAt);
    const delay = due - this.clock.now();
    if (delay > 0) {
      this.arm(id, Math.min(delay, MAX_TIMER_MS));
      return;
    }
    void this.due(id, due).catch((error) => this.log(`schedule ${id}: ${message(error)}`));
  }

  private arm(id: string, delay: number): void {
    this.disarm(id);
    this.timers.set(id, this.clock.after(Math.max(0, delay), () => {
      this.timers.delete(id);
      this.check(id);
    }));
  }

  private disarm(id: string): void {
    this.timers.get(id)?.();
    this.timers.delete(id);
  }

  // ── Forge events ───────────────────────────────────────────────────────────────────────

  /** A forge schedule asks again when its next read is due; one read at a time. */
  private checkForge(s: StoredSchedule): void {
    if (!this.forge) {
      this.disarm(s.id);
      return;
    }
    if (this.polling.has(s.id)) return;
    const at = s.forgeState?.nextPollAt ? Date.parse(s.forgeState.nextPollAt) : 0;
    const delay = at - this.clock.now();
    if (delay > 0) {
      this.arm(s.id, Math.min(delay, MAX_TIMER_MS));
      return;
    }
    this.disarm(s.id);
    void this.poll(s.id).catch((error) => this.log(`schedule ${s.id}: ${message(error)}`));
  }

  /**
   * One read of the forge. The state is on disk before a run starts, so an event fires once
   * even if hirdd stops while the run is starting. An error is recorded as a failed run once
   * per distinct message, and the next read waits longer (a rate limit pauses the host).
   */
  private async poll(id: string): Promise<void> {
    const s = this.schedules.get(id);
    if (!s || s.paused || s.draft.when.type !== "forge" || !this.forge) return;
    this.polling.add(id);
    let fresh: ForgeEvent[] = [];
    try {
      const when = s.draft.when as ForgeWhen;
      const state: ForgeState = s.forgeState ?? { baseline: false, seen: [], failures: 0 };
      const project = s.draft.project ? this.core.projects.get(s.draft.project) : undefined;
      let read: ForgeRead | null = null;
      let repo = "";
      let error: unknown = null;
      try {
        if (!project) throw new ForgeError("The schedule's project is no longer on this target.");
        // Events are read from the repository of the folder its runs start in, so an event and
        // the run it starts are about the same repository.
        read = await this.forge.readEvents(s.draft.cwd, (gh, r) => {
          repo = `${r.host}/${r.slug}`;
          return readForgeEvents(gh, r.slug, when);
        });
      } catch (e) {
        error = e;
      }
      const current = this.schedules.get(id);
      // Paused, changed or deleted meanwhile: this read is about something else now.
      if (!this.serving || !current || current.paused || current.draft !== s.draft || current.forgeState !== s.forgeState) return;
      const now = this.clock.now();
      if (!read) {
        const failures = state.failures + 1;
        const rate = error instanceof ForgeError && error.kind === "rateLimit";
        const wait = rate ? Math.max(RATE_PAUSE_MS, FORGE_EVENT_POLL_MS)
          : Math.min(FORGE_EVENT_POLL_MS * 2 ** Math.min(failures, 8), FORGE_EVENT_BACKOFF_MAX_MS);
        const why = rate ? "GitHub is rate-limiting this account; HIRD will ask again later." : message(error);
        const text = `GitHub could not be read for this schedule: ${why}`;
        const next: ForgeState = { ...state, failures, nextPollAt: new Date(now + wait).toISOString(), lastError: text };
        if (text !== state.lastError) this.record(id, { forgeState: next }, { at: new Date(now).toISOString(), outcome: "failed", manual: false, message: text });
        else this.put({ ...current, forgeState: next }, false);
        return;
      }
      // The folder's repository changed (another remote): what was seen is about another
      // repository, so this read is a new baseline.
      const baseline = state.baseline && (state.repo === undefined || state.repo === repo);
      const diff = diffEvents(when.event, baseline ? state.seen : [], read);
      const next: ForgeState = { baseline: true, seen: diff.seen, failures: 0, nextPollAt: new Date(now + FORGE_EVENT_POLL_MS).toISOString(), repo };
      this.put({ ...current, forgeState: next }, false);
      if (baseline) fresh = diff.fresh;
    } finally {
      this.polling.delete(id);
      if (fresh.length === 0) this.check(id);
    }
    if (fresh.length === 0) return;
    await this.fire(id, false, fresh);
    this.check(id);
  }

  /** The schedule came due at `due`. Its next due time is on disk before anything starts. */
  private async due(id: string, due: number): Promise<void> {
    const s = this.schedules.get(id);
    if (!s || s.paused || s.draft.when.type !== "weekly") return;
    const now = this.clock.now();
    const next = new Date(nextWeekly(s.draft.when as WeeklyWhen, Math.max(now, due))).toISOString();
    if (now - due > SCHEDULE_MISSED_AFTER_MS) {
      this.record(id, { nextRunAt: next }, {
        at: new Date(due).toISOString(), outcome: "skipped", manual: false,
        message: "Missed: this target was asleep or HIRD was not running when it came due.",
      });
      this.check(id);
      return;
    }
    this.put({ ...s, nextRunAt: next });
    this.check(id);
    await this.fire(id, false);
  }

  private fire(id: string, manual: boolean, events: ForgeEvent[] = []): Promise<void> {
    const launch = this.launch(id, manual, events);
    this.launches.add(launch);
    return launch.finally(() => this.launches.delete(launch));
  }

  private async launch(id: string, manual: boolean, events: ForgeEvent[] = []): Promise<void> {
    const at = new Date(this.clock.now()).toISOString();
    const dropped = events.length === 0 ? ""
      : ` ${events.length === 1 ? "The forge event was" : `${events.length} forge events were`} not handed to an agent.`;
    if (this.firing.has(id)) {
      this.record(id, {}, { at, outcome: "skipped", manual, message: `The previous run is still starting.${dropped}` });
      return;
    }
    this.firing.add(id);
    try {
      const s = this.schedules.get(id);
      if (!s) return;
      const draft = s.draft;
      const same = draft.runMode === "sameThread";
      const previous = same ? s.threadId : s.lastThreadId;
      const found = previous ? this.core.thread(previous) : undefined;
      // A thread moved to another folder since (thread/move) is not the schedule's any more:
      // its prompt would run there. The run starts a new thread in the saved folder.
      const rt = found && path.resolve(found.record.cwd) === path.resolve(draft.cwd) ? found : undefined;
      const continuing = same && rt && !unavailable(rt) ? rt : undefined;
      if (rt && !unavailable(rt) && stillRunning(rt)) {
        this.record(id, {}, { at, outcome: "skipped", manual, threadId: rt.id, message: `The previous run is still running.${dropped}` });
        return;
      }
      if (continuing && (continuing.record.hold || !this.core.dispatchableNow(continuing))) {
        this.record(id, {}, {
          at, outcome: "skipped", manual, threadId: continuing.id,
          message: `${continuing.record.hold ? "The thread is stopped." : "The thread is busy, waiting for an answer, or in use elsewhere."}${dropped}`,
        });
        return;
      }
      const refusal = this.modeRefusal(draft, continuing);
      if (refusal) {
        this.record(id, {}, { at, outcome: "failed", manual, ...(continuing ? { threadId: continuing.id } : {}), message: refusal });
        return;
      }
      const noticeId = `schedule-run:${id}:${randomUUID()}`;
      const proposedBy = s.proposal ? { threadId: s.proposal.threadId, title: this.threadTitle(s.proposal.threadId) } : null;
      // A forge event's words are the forge's, not the user's: shown on the divider, and handed
      // to the agent in a frame after the saved prompt, never inside it.
      const shown = events.slice(0, FORGE_EVENTS_PER_RUN);
      const more = events.length - shown.length;
      const providerText = shown.length ? forgeDataFrame(shown, more) : undefined;
      const notice: Item = {
        id: noticeId, turnId: "", kind: "notice", status: "completed", noticeKind: "info",
        text: `Started by schedule · ${manual ? "Run now" : scheduleWhenInWords(draft.when)}${proposedBy ? ` · proposed by ${proposedBy.title}` : ""}`,
        ...(shown.length ? { body: forgeDataBody(shown, more) } : {}),
        details: {
          type: "scheduleRun", scheduleId: id, title: this.titleOf(draft), manual, ...(proposedBy ? { proposedBy } : {}),
          ...(shown.length ? { forgeEvents: shown.map(forgeEventDetails), ...(more ? { forgeEventsNotShown: more } : {}) } : {}),
        },
      };
      this.put({ ...this.schedules.get(id)!, inFlight: { at, manual, noticeId } }, false);
      let run: ScheduleRun;
      const changes: Partial<StoredSchedule> = {};
      try {
        if (continuing) {
          await this.core.runScheduledTurn(continuing.id, draft.prompt,
            { model: draft.model ?? null, effort: draft.effort ?? null, mode: draft.mode ?? null }, notice, providerText);
          run = { at, outcome: "started", manual, threadId: continuing.id };
        } else {
          const started = await this.core.startThreadForSchedule({
            instance: draft.instance, cwd: draft.cwd, project: this.projectFor(draft), model: draft.model ?? null,
            effort: draft.effort ?? null, mode: draft.mode ?? null, prompt: draft.prompt, schedule: id, notice,
            ...(providerText ? { providerText } : {}),
          });
          run = { at, outcome: "started", manual, threadId: started.threadId };
          changes.lastThreadId = started.threadId;
          // Saved again while this run was starting: continue it only if the schedule still
          // continues a thread in the same instance and folder.
          const now = this.schedules.get(id)?.draft;
          if (same && now && continuesWith(draft, now)) changes.threadId = started.threadId;
        }
      } catch (error) {
        const why = code(error) === "outcome_unknown"
          ? `HIRD could not confirm whether the run started: ${message(error)}`
          : message(error);
        run = { at, outcome: "failed", manual, ...(continuing ? { threadId: continuing.id } : {}), message: why };
      }
      this.record(id, changes, run, true);
    } finally {
      this.firing.delete(id);
      this.core.activity.emit();
    }
  }

  /** A run cut off by a stop or crash. It is found by its divider, or recorded as uncertain. */
  private async recoverInFlight(s: StoredSchedule): Promise<void> {
    const flight = s.inFlight!;
    let found: ThreadRuntime | undefined;
    // Its threads, and the thread it continues: a proposing thread the schedule did not start.
    for (const rt of this.core.allThreads()) {
      if (rt.deleted || (rt.record.schedule !== s.id && rt.id !== s.threadId)) continue;
      try {
        const hit = rt.journal?.entries().some(({ event }) => event.type === "itemCompleted" && event.item.id === flight.noticeId);
        if (hit) found = rt;
      } catch { /* an unreadable journal says nothing */ }
      if (found) break;
    }
    const changes: Partial<StoredSchedule> = {};
    if (found) {
      changes.lastThreadId = found.id;
      if (s.draft.runMode === "sameThread") changes.threadId = found.id;
    }
    this.record(s.id, changes, found
      ? { at: flight.at, outcome: "started", manual: flight.manual, threadId: found.id }
      : { at: flight.at, outcome: "failed", manual: flight.manual,
        message: "HIRD stopped while this run was starting. It may have started a thread; it was not started again." }, true);
  }

  // ── Checks ─────────────────────────────────────────────────────────────────────────────

  private checkDraft(draft: ScheduleDraft): void {
    const instance = this.core.registry.get(draft.instance);
    if (!instance) throw new RpcError("instance_not_found", `no provider instance ${draft.instance} on this target`);
    if (!path.isAbsolute(draft.cwd) || !fs.statSync(draft.cwd, { throwIfNoEntry: false })?.isDirectory()) {
      throw invalid(`the working directory ${draft.cwd} does not exist on this target`);
    }
    if (draft.project && !this.core.projects.get(draft.project)) throw invalid(`no project ${draft.project} on this target`);
    const modes = instance.descriptor.modes ?? [];
    if (draft.mode) {
      const mode = modes.find((m) => m.id === draft.mode);
      if (!mode) throw invalid(`${instance.descriptor.displayName} has no mode ${draft.mode}`);
      if (neverAsks(mode)) throw new RpcError("policy_denied", NEVER_ASK);
    } else {
      const start = modes.find((m) => m.isDefault);
      if (!start) throw new RpcError("policy_denied", UNKNOWN_MODE);
      if (neverAsks(start)) throw new RpcError("policy_denied", `${NEVER_ASK} Choose a mode: this harness starts in one by default.`);
    }
  }

  /** A forge *when* needs a project whose repository is on GitHub (the only forge read for events). */
  private async checkForgeDraft(draft: ScheduleDraft): Promise<void> {
    const project = draft.project ? this.core.projects.get(draft.project) : undefined;
    if (!project) throw invalid("A schedule on a forge event needs a project: it watches the project's repository.");
    if (!this.forge) throw new RpcError("capability_missing", "Forge events are not available on this target.");
    // Events are read from the repository of the folder the runs start in.
    const found = await this.forge.repoOfFolder(draft.cwd).catch(() => null);
    if (!found) {
      throw invalid(`The folder ${draft.cwd} is not a Git checkout with a remote on GitHub, so it has no forge events HIRD can read.`);
    }
    if (found.repo.kind === "azureDevOps") throw invalid("Forge events are not available for Azure DevOps yet.");
    if (found.repo.kind !== "github") throw invalid(`Forge events are available only for repositories on GitHub; this project's is on ${String(found.repo.kind)}.`);
  }

  /** The saved mode, as the instance describes it now; for a continued thread, the mode it is in. */
  private modeRefusal(draft: ScheduleDraft, continuing: ThreadRuntime | undefined): string | undefined {
    const modes: ModeInfo[] = [...(continuing?.effective?.modes ?? []), ...(this.core.registry.get(draft.instance)?.descriptor.modes ?? [])];
    const id = draft.mode ?? (continuing ? this.core.threadModeNow(continuing) : undefined);
    const mode = id ? modes.find((m) => m.id === id) : modes.find((m) => m.isDefault);
    // A mode HIRD cannot name now may be one that never asks: the run is not started.
    if (!mode) return draft.mode ? `The saved mode ${draft.mode} is not offered any more. Choose a mode.` : UNKNOWN_MODE;
    return neverAsks(mode) ? `${NEVER_ASK} The ${draft.mode ? "saved" : continuing ? "thread's" : "default"} mode now skips approvals.` : undefined;
  }

  /** `thread/start` takes a project only for its own folder; a worktree is started by its path. */
  private projectFor(draft: ScheduleDraft): string | null {
    if (!draft.project) return null;
    const project = this.core.projects.get(draft.project);
    return project && path.resolve(draft.cwd) === project.folder ? draft.project : null;
  }

  private titleOf(draft: ScheduleDraft): string {
    return draft.title || draft.prompt.trim().split("\n")[0]!.slice(0, 80);
  }

  private require(id: string): StoredSchedule {
    const s = this.schedules.get(id);
    if (!s) throw invalid(`no schedule ${id} on this target`);
    return s;
  }

  // ── Storage and notifications ──────────────────────────────────────────────────────────

  private public(s: StoredSchedule): Schedule {
    const { lastThreadId: _l, inFlight: _f, forgeState: _s, ...shown } = s;
    return structuredClone(shown);
  }

  /**
   * Records a run. Only the run that set `inFlight` (and its recovery) clears it: a run skipped
   * while another is starting must leave that launch's recovery marker in place.
   */
  private record(id: string, changes: Partial<StoredSchedule>, run: ScheduleRun & { outcome: ScheduleRunOutcome }, endsFlight = false): void {
    const s = this.schedules.get(id);
    if (!s) return;
    const next: StoredSchedule = { ...s, ...changes, runs: [run, ...(s.runs ?? [])].slice(0, SCHEDULE_RUNS_KEPT) };
    if (endsFlight) delete next.inFlight;
    if (run.outcome !== "started") this.log(`schedule ${id}: run ${run.outcome}: ${run.message ?? ""}`);
    this.put(next);
  }

  private put(s: StoredSchedule, notify = true): void {
    const next = new Map(this.schedules);
    next.set(s.id, s);
    this.write(next);
    if (notify) this.changed({ schedule: this.public(s) });
    this.check(s.id);
  }

  private write(schedules: Map<string, StoredSchedule>): void {
    this.core.opts.persistence.assertWritable("schedule");
    writeJsonAtomic(this.file, { schedules: [...schedules.values()] } satisfies StoreFile);
    syncDirectory(path.dirname(this.file));
    this.schedules = schedules;
    this.core.activity.emit();
  }

  private changed(params: { schedule?: Schedule; deleted?: string }): void {
    for (const c of this.core.clients) {
      const view = (c as { view?: ConnectionView }).view;
      if (view?.features.allows("schedules")) c.notify(NOTIFICATIONS.SCHEDULE_CHANGED, params);
    }
  }
}
