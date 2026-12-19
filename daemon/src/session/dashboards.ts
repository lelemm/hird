// Dashboards (docs/19-dashboards.md, decision dashboard-agent, *Proposed*). A dashboard thread
// owns one dashboard: the spec its agent defines (`dashboard_define`) and the values agents of
// its project feed (`dashboard_update`). Both are kept here, on the owner's target:
//
//   <home>/dashboards/<thread>/spec.json     { spec, rev }
//                             values.json    { rev, values, activity }   (the compacted state)
//                             updates.jsonl  one accepted batch per line, journaled before it is acknowledged
//                             meta.json      { settled, access, ops }
//
// A batch is applied all or none. Each line holds the normalised updates (times filled in),
// stamped with the writer hirdd took from the caller's ticket (invariant 13). Past 4 MiB the
// journal is compacted into values.json; a define compacts at once, so the journal only ever
// holds updates checked against the current spec.
//
// Published = defined, and the owner thread is not settled (the hub tells us,
// `dashboard/settled`), archived or deleted. Archiving or deleting removes the dashboard.
//
// Writes: the owner and any thread of the same project (on any machine) write; another
// project's thread only after the user allowed it in a `dashboardAccess` request, which only
// the user answers (invariants 8, 13). Grants end when the dashboard is unpublished or revoked.

import fs from "node:fs";
import path from "node:path";
import { randomUUID } from "node:crypto";
import type { ClientLink, CoreDashboardHooks } from "./core.js";
import type { Core } from "./core.js";
import type { RequestRecord, ThreadRuntime } from "./thread.js";
import type { ConnectionView } from "../protocol/connection.js";
import type {
  DashboardActivityEntry, DashboardCaller, DashboardGrant, DashboardMetricValue, DashboardProject, DashboardSnapshot, DashboardSpec,
  DashboardSummary, DashboardToolReply, DashboardUpdate, RequestResponse,
} from "../protocol/generated/types.js";
import { METHODS, NOTIFICATIONS } from "../protocol/generated/constants.js";
import { RpcError } from "../protocol/rpc.js";
import { NotActed } from "./ops.js";
import { ensureDir, readJson, syncDirectory, writeJsonAtomic } from "../util/fsx.js";
import type { MethodHandler } from "./client.js";
import { DashboardError, VALUES_MAX_BYTES, applyUpdates, fits, normaliseUpdates, validateSpec, valueBytes } from "./dashboards-spec.js";
import { DASHBOARD_INSTRUCTIONS } from "../mesh/tools.js";

/** The journal is compacted into values.json past this. */
export const JOURNAL_COMPACT_BYTES = 4 * 1024 * 1024;
/** The **Activity** list. */
export const ACTIVITY_KEPT = 200;
/** Per caller and dashboard: 10 updates a second, bursting to 30. */
export const RATE_PER_SEC = 10;
export const RATE_BURST = 30;
/** Watched dashboards are told of changes at most this often. */
export const CHANGED_EVERY_MS = 100;
/** Operation ids remembered per dashboard (an update applied once). */
const OPS_KEPT = 512;
const REASON_MAX = 400;
/** After the user says no, the same caller may ask this dashboard again only after this. */
export const ACCESS_RETRY_AFTER_MS = 30 * 60 * 1000;

/** What the mesh knows that the dashboards need: addresses, projects, notices. */
export interface DashboardsMeshSide {
  /** This target's id. */
  selfTarget(): string;
  /** This target's name. */
  selfName(): string;
  /** A local thread's address. */
  addressOf(threadId: string): string;
  /** The registered project of a local thread, for the same-project rule. */
  projectOf(rt: ThreadRuntime): DashboardProject | null;
  /** A passive notice from HIRD to an agent (any target), about `about`. */
  notice(about: string, to: string, text: string): void;
}

/** A caller of a dashboard tool, stamped by its own hirdd from its ticket. */
export interface CallerInfo extends DashboardCaller {
  address: string;
}

interface Stored {
  thread: string;
  spec: DashboardSpec | null;
  values: Map<string, DashboardMetricValue>;
  rev: number;
  settled: boolean;
  access: DashboardGrant[];
  /** Callers the user said no to, and when (kept in meta.json). */
  denied?: Record<string, number>;
  ops: Map<string, number>;
  activity: DashboardActivityEntry[];
  journalBytes: number;
  /** Each value's serialized size, and their sum (at most VALUES_MAX_BYTES). */
  sizes?: Map<string, number>;
  valueBytes?: number;
  /** A compaction is writing values.json in the background. */
  compacting?: boolean;
}

/** Recomputes the sizes of every value (after a load, a define or a fork). */
function measure(d: Stored): void {
  d.sizes = new Map([...d.values].map(([id, v]) => [id, valueBytes(v)]));
  d.valueBytes = [...d.sizes.values()].reduce((a, b) => a + b, 0);
}

const JOURNAL = "updates.jsonl";
/** The journal being compacted: replayed on load until values.json covers it. */
const JOURNAL_COMPACTING = "updates.compacting.jsonl";

interface JournalLine {
  rev: number;
  at: number;
  by: string;
  byLabel?: string;
  opId?: string;
  updates: DashboardUpdate[];
}

interface Pending {
  spec: boolean;
  metrics: Set<string>;
  access: boolean;
  summary: boolean;
}

/** Two projects are one when their known identities are equal, or they are one registration. */
export function sameProject(a: DashboardProject | null | undefined, b: DashboardProject | null | undefined): boolean {
  if (!a || !b) return false;
  // The same registration on the same target.
  if (a.target === b.target && !!a.id && a.id === b.id) return true;
  // Across machines, the identities recorded when the user added each project (never one
  // re-read from git, which an agent can change: `git remote set-url`).
  const x = a.identity, y = b.identity;
  return !!x && !!y && x.state === "known" && y.state === "known"
    && (x as { origin: string }).origin === (y as { origin: string }).origin
    && (x as { relativeFolder: string }).relativeFolder === (y as { relativeFolder: string }).relativeFolder;
}

/** A token bucket per caller and dashboard. */
export class RateLimiter {
  private readonly buckets = new Map<string, { tokens: number; at: number }>();
  constructor(private readonly perSec = RATE_PER_SEC, private readonly burst = RATE_BURST) {}

  /** 0 when allowed (a token is taken), else the milliseconds to wait. */
  take(key: string, now: number): number {
    const b = this.buckets.get(key) ?? { tokens: this.burst, at: now };
    b.tokens = Math.min(this.burst, b.tokens + (Math.max(0, now - b.at) / 1000) * this.perSec);
    b.at = now;
    if (b.tokens >= 1) {
      b.tokens -= 1;
      this.buckets.set(key, b);
      if (this.buckets.size > 4096) this.prune(now);
      return 0;
    }
    this.buckets.set(key, b);
    return Math.ceil(((1 - b.tokens) / this.perSec) * 1000);
  }

  private prune(now: number): void {
    for (const [k, b] of this.buckets) if (now - b.at > (this.burst / this.perSec) * 1000) this.buckets.delete(k);
  }
}

const reply = (text: string, extra: Partial<DashboardToolReply> = {}): DashboardToolReply => ({ text, ...extra });
const refuse = (code: string, text: string): DashboardToolReply => ({ text: `${code}: ${text}`, error: code });

export class Dashboards implements CoreDashboardHooks {
  private readonly dir: string;
  private readonly dashboards = new Map<string, Stored>();
  private readonly limiter = new RateLimiter();
  private readonly watchers = new Map<ClientLink, Set<string>>();
  private readonly pending = new Map<string, Pending>();
  private flushTimer: NodeJS.Timeout | null = null;
  private lastFlush = 0;
  mesh: DashboardsMeshSide | null = null;
  /** The clock (tests). */
  now: () => number = Date.now;

  constructor(private readonly core: Core, home: string, private readonly log: (line: string) => void) {
    this.dir = path.join(home, "dashboards");
  }

  // ── Loading ───────────────────────────────────────────────────────────────────────────

  /** Reads every dashboard; one whose thread is gone is removed. */
  start(): void {
    let names: string[] = [];
    try { names = fs.readdirSync(this.dir); } catch { return; }
    for (const thread of names) {
      const rt = this.core.thread(thread);
      if (!rt || rt.deleted || rt.record.archived) {
        this.removeFiles(thread);
        continue;
      }
      try { this.dashboards.set(thread, this.load(thread)); }
      catch (e) { this.log(`dashboard ${thread}: could not be read: ${(e as Error).message}`); }
    }
  }

  private folder(thread: string): string {
    if (!/^[A-Za-z0-9_.-]+$/.test(thread)) throw new RpcError("invalid_params", "not a thread id");
    return path.join(this.dir, thread);
  }

  private load(thread: string): Stored {
    const dir = this.folder(thread);
    const specFile = readJson<{ spec: DashboardSpec; rev: number }>(path.join(dir, "spec.json"));
    const compacted = readJson<{ rev: number; values: Record<string, DashboardMetricValue>; activity?: DashboardActivityEntry[] }>(path.join(dir, "values.json"));
    const meta = readJson<{ settled?: boolean; access?: DashboardGrant[]; denied?: Record<string, number>; ops?: Array<[string, number]> }>(path.join(dir, "meta.json"));
    const d: Stored = {
      thread,
      spec: specFile?.spec ?? null,
      values: new Map(Object.entries(compacted?.values ?? {})),
      rev: Math.max(specFile?.rev ?? 0, compacted?.rev ?? 0),
      settled: meta?.settled === true,
      access: meta?.access ?? [],
      ...(meta?.denied ? { denied: meta.denied } : {}),
      ops: new Map(meta?.ops ?? []),
      activity: compacted?.activity ?? [],
      journalBytes: 0,
    };
    let text = "";
    for (const name of [JOURNAL_COMPACTING, JOURNAL]) {
      try { text += fs.readFileSync(path.join(dir, name), "utf8"); } catch { /* none */ }
    }
    d.journalBytes = Buffer.byteLength(text);
    for (const line of text.split("\n")) {
      if (!line.trim()) continue;
      let entry: JournalLine;
      try { entry = JSON.parse(line) as JournalLine; } catch { continue; } // a torn last line was never acknowledged
      if (entry.rev <= (compacted?.rev ?? 0) || !d.spec) continue;
      // Each metric on its own: a define that crashed before compacting may have changed one.
      for (const u of entry.updates) {
        try {
          const changed = applyUpdates(d.spec, d.values, [u], { at: entry.at, by: entry.by, ...(entry.byLabel ? { byLabel: entry.byLabel } : {}) });
          for (const [id, v] of changed) { if (v) d.values.set(id, v); else d.values.delete(id); }
        } catch { /* no longer fits the spec */ }
      }
      d.rev = Math.max(d.rev, entry.rev);
      if (entry.opId) d.ops.set(entry.opId, entry.rev);
      this.pushActivity(d, { rev: entry.rev, at: entry.at, by: entry.by, ...(entry.byLabel ? { byLabel: entry.byLabel } : {}), metrics: [...new Set(entry.updates.map((u) => u.metric))], define: false });
    }
    if (d.spec) this.keepFitting(d, d.spec);
    measure(d);
    return d;
  }

  /** Drops the values that no longer fit `spec`; the dropped metric ids. */
  private keepFitting(d: Stored, spec: DashboardSpec): string[] {
    const dropped: string[] = [];
    for (const [id, v] of [...d.values]) {
      const m = spec.metrics[id];
      const kept = m ? fits(m, v.value) : undefined;
      if (kept === undefined) { d.values.delete(id); dropped.push(id); }
      else d.values.set(id, { ...v, value: kept as never });
    }
    return dropped;
  }

  private pushActivity(d: Stored, e: DashboardActivityEntry): void {
    d.activity.push(e);
    if (d.activity.length > ACTIVITY_KEPT) d.activity.splice(0, d.activity.length - ACTIVITY_KEPT);
  }

  // ── Writing ───────────────────────────────────────────────────────────────────────────

  private writeMeta(d: Stored): void {
    this.core.opts.persistence.assertWritable("dashboard");
    const dir = this.folder(d.thread);
    ensureDir(dir);
    writeJsonAtomic(path.join(dir, "meta.json"), { settled: d.settled, access: d.access, ...(d.denied ? { denied: d.denied } : {}), ops: [...d.ops] });
  }

  /** values.json from the state in memory, then an empty journal. */
  /** The limits, as fields so tests can lower them. */
  valuesMaxBytes = VALUES_MAX_BYTES;
  journalCompactBytes = JOURNAL_COMPACT_BYTES;

  /** Bumped by every compaction: a background one that finds it moved does not rename. */
  private readonly compactions = new Map<string, number>();

  private compact(d: Stored): void {
    this.compactions.set(d.thread, (this.compactions.get(d.thread) ?? 0) + 1);
    this.core.opts.persistence.assertWritable("dashboard");
    const dir = this.folder(d.thread);
    writeJsonAtomic(path.join(dir, "values.json"), { rev: d.rev, values: Object.fromEntries(d.values), activity: d.activity });
    fs.writeFileSync(path.join(dir, JOURNAL), "");
    fs.rmSync(path.join(dir, JOURNAL_COMPACTING), { force: true });
    syncDirectory(dir);
    d.journalBytes = 0;
  }

  /**
   * The journal grew past JOURNAL_COMPACT_BYTES: it is moved aside (new updates go to a fresh
   * one), values.json is written without blocking the event loop, then the old journal goes.
   * A crash in between replays both journals over the previous values.json.
   */
  private compactInBackground(d: Stored): void {
    if (d.compacting) return;
    const dir = this.folder(d.thread);
    const aside = path.join(dir, JOURNAL_COMPACTING);
    if (fs.existsSync(aside)) { this.compact(d); return; } // an earlier one did not finish
    this.core.opts.persistence.assertWritable("dashboard");
    fs.renameSync(path.join(dir, JOURNAL), aside);
    syncDirectory(dir);
    d.journalBytes = 0;
    d.compacting = true;
    const generation = (this.compactions.get(d.thread) ?? 0) + 1;
    this.compactions.set(d.thread, generation);
    // The values are at most VALUES_MAX_BYTES, so serializing them here is short.
    const text = `${JSON.stringify({ rev: d.rev, values: Object.fromEntries(d.values), activity: d.activity })}\n`;
    const file = path.join(dir, "values.json");
    const tmp = `${file}.tmp-${process.pid}-${randomUUID().slice(0, 8)}`;
    void (async () => {
      const fh = await fs.promises.open(tmp, "w", 0o600);
      try { await fh.writeFile(text); await fh.sync(); } finally { await fh.close(); }
      // A define or a fork compacted meanwhile, from newer state: theirs stands.
      if (this.compactions.get(d.thread) !== generation) { await fs.promises.rm(tmp, { force: true }); return; }
      await fs.promises.rename(tmp, file);
      await fs.promises.rm(aside, { force: true });
      syncDirectory(dir);
    })().catch((e) => {
      void fs.promises.rm(tmp, { force: true }).catch(() => {});
      this.log(`dashboard ${d.thread}: compaction failed (the journal is kept): ${(e as Error).message}`);
    }).finally(() => { d.compacting = false; });
  }

  /** Appends one accepted batch and syncs it: only then is it acknowledged. */
  private journal(d: Stored, line: JournalLine): void {
    this.core.opts.persistence.assertWritable("dashboard");
    const dir = this.folder(d.thread);
    ensureDir(dir);
    const text = `${JSON.stringify(line)}\n`;
    const fd = fs.openSync(path.join(dir, JOURNAL), "a", 0o600);
    try {
      fs.writeSync(fd, text);
      fs.fsyncSync(fd);
    } finally {
      fs.closeSync(fd);
    }
    d.journalBytes += Buffer.byteLength(text);
  }

  private removeFiles(thread: string): void {
    try { fs.rmSync(this.folder(thread), { recursive: true, force: true }); }
    catch (e) { this.log(`dashboard ${thread}: could not be removed: ${(e as Error).message}`); }
  }

  // ── State ─────────────────────────────────────────────────────────────────────────────

  private owner(thread: string): ThreadRuntime | null {
    const rt = this.core.thread(thread);
    return rt && !rt.deleted && !rt.record.archived && rt.record.surface === "dashboard" ? rt : null;
  }

  private published(d: Stored): boolean {
    return !!d.spec && !d.settled && !!this.owner(d.thread);
  }

  summaryOf(d: Stored): DashboardSummary | null {
    const rt = this.owner(d.thread);
    if (!rt || !d.spec || !this.mesh) return null;
    const project = this.mesh.projectOf(rt);
    return {
      id: this.mesh.addressOf(d.thread),
      thread: d.thread,
      title: d.spec.title,
      ...(d.spec.description ? { description: d.spec.description } : {}),
      ownerTitle: this.core.summaryOf(rt).title,
      ...(project ? { project } : {}),
      metricCount: Object.keys(d.spec.metrics).length,
      published: this.published(d),
      rev: d.rev,
    };
  }

  /** Every defined dashboard of this target. */
  list(): DashboardSummary[] {
    return [...this.dashboards.values()].map((d) => this.summaryOf(d)).filter((s): s is DashboardSummary => !!s);
  }

  snapshot(thread: string): DashboardSnapshot {
    const d = this.dashboards.get(thread);
    if (!this.owner(thread)) throw new RpcError("thread_not_found", "no dashboard thread " + thread);
    return {
      thread,
      ...(d?.spec ? { spec: d.spec } : {}),
      values: d ? Object.fromEntries(d.values) : {},
      rev: d?.rev ?? 0,
      published: d ? this.published(d) : false,
      access: d?.access ?? [],
    };
  }

  /** Whether `caller` may update the dashboard of `thread` without asking. */
  canWrite(thread: string, caller: CallerInfo): boolean {
    const d = this.dashboards.get(thread);
    return !!d && this.writeAllowed(d, caller);
  }

  private writeAllowed(d: Stored, caller: CallerInfo): boolean {
    const rt = this.owner(d.thread);
    if (!rt || !this.mesh) return false;
    if (caller.address === this.mesh.addressOf(d.thread)) return true;
    if (sameProject(this.mesh.projectOf(rt), caller.project)) return true;
    return d.access.some((g) => g.caller === caller.address);
  }

  private label(caller: CallerInfo): string {
    return `"${caller.title}" on ${caller.machine}`;
  }

  // ── Changes, to the host ──────────────────────────────────────────────────────────────

  private changed(thread: string, what: Partial<Omit<Pending, "metrics">> & { metrics?: Iterable<string> }): void {
    const p = this.pending.get(thread) ?? { spec: false, metrics: new Set<string>(), access: false, summary: false };
    if (what.spec) p.spec = true;
    if (what.access) p.access = true;
    p.summary = true;
    for (const m of what.metrics ?? []) p.metrics.add(m);
    this.pending.set(thread, p);
    if (this.flushTimer) return;
    const wait = Math.max(0, this.lastFlush + CHANGED_EVERY_MS - this.now());
    this.flushTimer = setTimeout(() => this.flush(), wait);
    this.flushTimer.unref?.();
  }

  /** Sends what changed: the summary to every host, the rest only to those watching. */
  flush(): void {
    if (this.flushTimer) clearTimeout(this.flushTimer);
    this.flushTimer = null;
    this.lastFlush = this.now();
    const pending = [...this.pending];
    this.pending.clear();
    for (const c of [...this.watchers.keys()]) if (!this.core.clients.has(c)) this.watchers.delete(c);
    for (const [thread, p] of pending) {
      const d = this.dashboards.get(thread);
      const summary = d ? this.summaryOf(d) : null;
      const base = { thread, rev: d?.rev ?? 0, published: d ? this.published(d) : false, ...(summary ? { summary } : {}) };
      let watched: Record<string, unknown> | null = null;
      for (const c of this.core.clients) {
        const view = (c as { view?: ConnectionView }).view;
        if (!view?.features.allows("dashboards")) continue;
        if (this.watchers.get(c)?.has(thread) && d) {
          watched ??= {
            ...base,
            ...(p.spec && d.spec ? { spec: d.spec } : {}),
            ...(p.metrics.size ? { values: Object.fromEntries([...p.metrics].map((m) => [m, d.values.get(m) ?? null])) } : {}),
            ...(p.access ? { access: d.access } : {}),
          };
          c.notify(NOTIFICATIONS.DASHBOARD_CHANGED, watched);
        } else {
          c.notify(NOTIFICATIONS.DASHBOARD_CHANGED, base);
        }
      }
    }
  }

  // ── Methods (host → hirdd) ────────────────────────────────────────────────────────────

  methods(): Map<string, MethodHandler> {
    const gate = (client: { view: ConnectionView }) => {
      if (!client.view.features.allows("dashboards")) throw new RpcError("capability_missing", "Dashboards were not negotiated.");
    };
    const thread = (p: Record<string, unknown>) => {
      if (typeof p.thread !== "string" || !p.thread) throw new RpcError("invalid_params", "thread is required");
      return p.thread;
    };
    return new Map<string, MethodHandler>([
      [METHODS.DASHBOARD_LIST, (c) => { gate(c); return { dashboards: this.list() }; }],
      [METHODS.DASHBOARD_GET, (c, p) => { gate(c); return this.snapshot(thread(p)); }],
      [METHODS.DASHBOARD_WATCH, (c, p) => {
        gate(c);
        const t = thread(p);
        const snap = this.snapshot(t);
        const set = this.watchers.get(c) ?? new Set<string>();
        set.add(t);
        this.watchers.set(c, set);
        return snap;
      }],
      [METHODS.DASHBOARD_UNWATCH, (c, p) => {
        gate(c);
        const set = this.watchers.get(c);
        set?.delete(thread(p));
        if (set && set.size === 0) this.watchers.delete(c);
        return {};
      }],
      [METHODS.DASHBOARD_ACTIVITY, (c, p) => {
        gate(c);
        const d = this.dashboards.get(thread(p));
        return { entries: d ? [...d.activity].reverse() : [] };
      }],
      [METHODS.DASHBOARD_SETTLED, (c, p) => {
        gate(c);
        if (typeof p.settled !== "boolean") throw new RpcError("invalid_params", "settled must be a boolean");
        this.setSettled(thread(p), p.settled);
        return {};
      }],
      [METHODS.DASHBOARD_ACCESS_ANSWER, (c, p) => {
        gate(c);
        return this.core.ops.run(METHODS.DASHBOARD_ACCESS_ANSWER, p.opId, async () => {
          if (typeof p.caller !== "string" || !p.caller || typeof p.allow !== "boolean") throw new RpcError("invalid_params", "caller and allow are required");
          const t = thread(p);
          if (typeof p.requestId === "string" && p.requestId) {
            const rt = this.owner(t);
            const rec = rt?.requests.get(p.requestId);
            if (!rt || !rec || rec.requestKind !== "dashboardAccess") throw new RpcError("request_not_found", "no such access request");
            await this.answerAccess(rt, rec, { requestKind: "dashboardAccess", allow: p.allow } as RequestResponse, c as unknown as ClientLink);
            return {};
          }
          if (p.allow) throw new RpcError("invalid_params", "a thread is allowed by answering its request");
          this.revoke(t, p.caller);
          return {};
        });
      }],
    ]);
  }

  /** The hub's **Settled** flag: settled unpublishes (and ends grants), unsettled publishes. */
  setSettled(thread: string, settled: boolean): void {
    const d = this.dashboards.get(thread);
    if (!d || d.settled === settled) return;
    d.settled = settled;
    const hadAccess = settled && d.access.length > 0;
    if (settled) d.access = [];
    this.writeMeta(d);
    this.changed(thread, { access: hadAccess });
  }

  private revoke(thread: string, caller: string): void {
    const d = this.dashboards.get(thread);
    if (!d || !d.access.some((g) => g.caller === caller)) return;
    d.access = d.access.filter((g) => g.caller !== caller);
    this.writeMeta(d);
    this.changed(thread, { access: true });
    const owner = this.mesh?.addressOf(thread);
    if (owner) this.mesh?.notice(owner, caller, `The user revoked your access to the dashboard ${owner}. You can no longer update it.`);
  }

  // ── The tools ─────────────────────────────────────────────────────────────────────────

  /** `dashboard_define`, from the owner thread itself. */
  define(rt: ThreadRuntime, rawSpec: unknown, caller: CallerInfo): DashboardToolReply {
    if (rt.record.surface !== "dashboard") return refuse("not_a_dashboard", "Only a dashboard thread defines a dashboard; this thread is an ordinary chat.");
    let spec: DashboardSpec;
    try { spec = validateSpec(rawSpec); }
    catch (e) { if (e instanceof DashboardError) return refuse(e.code, e.message); throw e; }
    const d = this.dashboards.get(rt.id) ?? {
      thread: rt.id, spec: null, values: new Map(), rev: 0, settled: false, access: [], ops: new Map(), activity: [], journalBytes: 0,
    };
    const wasPublished = this.dashboards.has(rt.id) && this.published(d);
    const before = new Set(d.values.keys());
    const next: Stored = { ...d, values: new Map(d.values), activity: [...d.activity], spec, rev: d.rev + 1 };
    const dropped = this.keepFitting(next, spec);
    measure(next);
    this.pushActivity(next, { rev: next.rev, at: this.now(), by: caller.address, byLabel: this.label(caller), metrics: Object.keys(spec.metrics), define: true });
    // spec.json first, then the compacted values: a crash between them reloads the old values
    // against the new spec, dropping what no longer fits.
    this.core.opts.persistence.assertWritable("dashboard");
    const dir = this.folder(rt.id);
    ensureDir(dir);
    writeJsonAtomic(path.join(dir, "spec.json"), { spec, rev: next.rev });
    this.compact(next);
    if (!this.dashboards.has(rt.id)) this.writeMeta(next);
    this.dashboards.set(rt.id, next);
    this.changed(rt.id, { spec: true, metrics: before });
    const kept = [...before].filter((m) => next.values.has(m));
    const lines = [
      `Dashboard ${wasPublished ? "redefined" : "defined and published"}: "${spec.title}", ${Object.keys(spec.metrics).length} metrics, revision ${next.rev}. Its id is ${this.mesh?.addressOf(rt.id) ?? rt.id}.`,
      kept.length ? `Values kept: ${kept.join(", ")}.` : "",
      dropped.length ? `Values dropped (their metric was removed or changed type): ${dropped.join(", ")}.` : "",
      next.settled ? "This thread is settled, so the dashboard is not published until the user writes to you." : "",
    ];
    return reply(lines.filter(Boolean).join("\n"), { rev: next.rev });
  }

  private find(thread: string): { d: Stored } | DashboardToolReply {
    const d = this.dashboards.get(thread);
    if (!d || !this.owner(thread) || !d.spec) return refuse("not_found", "There is no dashboard with that id. dashboard_list lists them.");
    if (!this.published(d)) return refuse("dashboard_unpublished", "This dashboard is not published: its owner thread is settled. It is published again when the user writes to it.");
    return { d };
  }

  /** `dashboard_get`. */
  get(thread: string, q: { caller: CallerInfo; values?: boolean; metrics?: string[] }): DashboardToolReply {
    const found = this.find(thread);
    if (!("d" in found)) return found;
    const { d } = found;
    const spec = d.spec!;
    const access = this.writeAllowed(d, q.caller) ? "write" : "needsApproval";
    const wanted = q.metrics?.length ? q.metrics.filter((m) => spec.metrics[m]) : Object.keys(spec.metrics);
    const metrics = wanted.map((id) => {
      const { type, label, description, unit, staleAfter, ...constraints } = spec.metrics[id]!;
      const v = d.values.get(id);
      return {
        id, type, label,
        ...(unit ? { unit } : {}), ...(description ? { description } : {}), ...(staleAfter ? { staleAfter } : {}),
        ...(Object.keys(constraints).length ? { constraints } : {}),
        ...(q.values ? (v ? { value: v.value, updatedAt: new Date(v.updatedAt).toISOString(), updatedBy: v.updatedBy } : { value: null }) : {}),
      };
    });
    const body = {
      id: this.mesh?.addressOf(thread) ?? thread,
      title: spec.title,
      ...(spec.description ? { description: spec.description } : {}),
      access,
      revision: d.rev,
      metrics,
    };
    const note = access === "needsApproval" ? "\nYou are not in this dashboard's project: call dashboard_request_access before updating it." : "";
    return reply(JSON.stringify(body, null, 1) + note, { rev: d.rev });
  }

  /** `dashboard_update`. */
  update(thread: string, q: { caller: CallerInfo; updates: unknown; opId: string }): DashboardToolReply {
    const found = this.find(thread);
    if (!("d" in found)) return found;
    const { d } = found;
    if (!this.writeAllowed(d, q.caller)) {
      return refuse("needs_approval", "This dashboard belongs to another project. Call dashboard_request_access with a short reason; the user decides.");
    }
    const done = d.ops.get(q.opId);
    if (done !== undefined) return reply(`Already applied, revision ${done}.`, { rev: done });
    const wait = this.limiter.take(`${q.caller.address}\n${thread}`, this.now());
    if (wait > 0) return refuse("rate_limited", `Too many updates to this dashboard: wait ${wait} ms. Batch several metrics into one update.`);
    const at = this.now();
    let updates: DashboardUpdate[];
    let changed: Map<string, DashboardMetricValue | null>;
    const stamp = { at, by: q.caller.address, byLabel: this.label(q.caller) };
    try {
      updates = normaliseUpdates(d.spec!, q.updates, at);
      changed = applyUpdates(d.spec!, d.values, updates, stamp);
    } catch (e) {
      if (e instanceof DashboardError) return refuse(e.code, `${e.message}. Nothing was applied.`);
      throw e;
    }
    if (!d.sizes) measure(d);
    const sizes = new Map<string, number>();
    let total = d.valueBytes!;
    for (const [id, v] of changed) {
      const size = v ? valueBytes(v) : 0;
      sizes.set(id, size);
      total += size - (d.sizes!.get(id) ?? 0);
    }
    if (total > this.valuesMaxBytes) {
      const mib = (n: number) => (n / (1024 * 1024)).toFixed(1);
      return refuse("too_large", `This update would make the dashboard hold ${mib(total)} MiB of values; a dashboard holds at most ${mib(this.valuesMaxBytes)} MiB. Keep fewer points, items or rows (retain), or clear metrics you no longer need. Nothing was applied.`);
    }
    const rev = d.rev + 1;
    // Journaled before it is applied and acknowledged (invariant 8).
    this.journal(d, { rev, at, by: stamp.by, byLabel: stamp.byLabel, opId: q.opId, updates });
    d.rev = rev;
    for (const [id, v] of changed) {
      if (v) { d.values.set(id, v); d.sizes!.set(id, sizes.get(id)!); } else { d.values.delete(id); d.sizes!.delete(id); }
    }
    d.valueBytes = total;
    d.ops.set(q.opId, rev);
    if (d.ops.size > OPS_KEPT) d.ops.delete(d.ops.keys().next().value!);
    this.pushActivity(d, { rev, at, by: stamp.by, byLabel: stamp.byLabel, metrics: [...changed.keys()], define: false });
    if (d.journalBytes > this.journalCompactBytes) this.compactInBackground(d);
    this.changed(thread, { metrics: changed.keys() });
    return reply(`Applied ${updates.length} update${updates.length === 1 ? "" : "s"} to ${[...changed.keys()].join(", ")}; revision ${rev}.`, { rev });
  }

  /** `dashboard_request_access`: raises a `dashboardAccess` request in the owner thread. */
  async requestAccess(thread: string, q: { caller: CallerInfo; reason: unknown }): Promise<DashboardToolReply> {
    const found = this.find(thread);
    if (!("d" in found)) return found;
    const { d } = found;
    if (typeof q.reason !== "string" || !q.reason.trim() || q.reason.length > REASON_MAX) {
      return refuse("invalid_params", `Give a reason of 1 to ${REASON_MAX} characters.`);
    }
    if (this.writeAllowed(d, q.caller)) return reply("You may already update this dashboard; no request is needed.");
    const rt = this.owner(thread)!;
    const open = [...rt.requests.values()].find((r) => r.state === "pending" && r.requestKind === "dashboardAccess"
      && r.raised?.request.requestKind === "dashboardAccess" && r.raised.request.caller === q.caller.address);
    const deniedAt = d.denied?.[q.caller.address];
    if (!open && deniedAt !== undefined && this.now() - deniedAt < ACCESS_RETRY_AFTER_MS) {
      const minutes = Math.ceil((deniedAt + ACCESS_RETRY_AFTER_MS - this.now()) / 60000);
      return refuse("rate_limited", `The user said no to your last request for this dashboard. Do not ask again unless the user tells you to; a new request is possible in ${minutes} min.`);
    }
    if (!open) {
      // Journaled before anything else happens to it (invariant 8).
      await this.core.raiseMeshRequest(thread, `da-${randomUUID()}`, {
        requestKind: "dashboardAccess",
        caller: q.caller.address,
        callerTitle: q.caller.title,
        machine: q.caller.machine,
        ...(q.caller.project ? { project: q.caller.project.name } : {}),
        reason: q.reason.trim(),
      });
    }
    return reply(`Asked the user whether you may update "${d.spec!.title}"${open ? " (the request was already open)" : ""}. Carry on; you will be told what they decide as a notice from HIRD. Do not ask again meanwhile.`);
  }

  // ── Core hooks ────────────────────────────────────────────────────────────────────────

  startText(): string {
    return DASHBOARD_START_TEXT;
  }

  /** The user's answer (only from a client): journaled first, then the grant, then the notice. */
  async answerAccess(rt: ThreadRuntime, rec: RequestRecord, response: RequestResponse, client: ClientLink): Promise<void> {
    const r = response as { requestKind?: string; allow?: unknown };
    if (r.requestKind !== "dashboardAccess" || typeof r.allow !== "boolean") {
      throw new NotActed(new RpcError("invalid_params", "a dashboard access answer is required"));
    }
    const asked = rec.raised?.request;
    if (asked?.requestKind !== "dashboardAccess") throw new NotActed(new RpcError("invalid_params", "this is not a dashboard access request"));
    await this.core.resolveOwnRequest(rt, rec, response, client);
    const d = this.dashboards.get(rt.id);
    const owner = this.mesh?.addressOf(rt.id) ?? rt.id;
    const title = d?.spec?.title ?? "the dashboard";
    let granted = false;
    if (r.allow && d && this.published(d)) {
      if (!d.access.some((g) => g.caller === asked.caller)) {
        d.access.push({ caller: asked.caller, label: `"${asked.callerTitle}" on ${asked.machine}`, ...(asked.project ? { project: asked.project } : {}), grantedAt: this.now() });
        this.writeMeta(d);
        this.changed(rt.id, { access: true });
      }
      granted = true;
    }
    if (d) {
      // A no holds the caller off this dashboard for a while (no new request in that time);
      // old entries are dropped.
      const now = this.now();
      const denied = Object.fromEntries(Object.entries(d.denied ?? {}).filter(([c, at]) => c !== asked.caller && now - at < ACCESS_RETRY_AFTER_MS));
      if (!r.allow) denied[asked.caller] = now;
      const before = JSON.stringify(d.denied ?? {});
      if (Object.keys(denied).length) d.denied = denied; else delete d.denied;
      if (JSON.stringify(d.denied ?? {}) !== before) this.writeMeta(d);
    }
    this.mesh?.notice(owner, asked.caller, granted
      ? `The user allowed you to update the dashboard "${title}" (${owner}). You can now call dashboard_update.`
      : r.allow
        ? `The user allowed you to update the dashboard "${title}" (${owner}), but it is no longer published.`
        : `The user did not allow you to update the dashboard "${title}" (${owner}). Do not ask again unless the user tells you to.`);
  }

  forked(src: ThreadRuntime, dest: ThreadRuntime): void {
    const d = this.dashboards.get(src.id);
    if (!d?.spec) return;
    const copy: Stored = { thread: dest.id, spec: d.spec, values: new Map(), rev: 1, settled: false, access: [], ops: new Map(), activity: [], journalBytes: 0 };
    try {
      const dir = this.folder(dest.id);
      ensureDir(dir);
      writeJsonAtomic(path.join(dir, "spec.json"), { spec: d.spec, rev: 1 });
      measure(copy);
      this.compact(copy);
      this.writeMeta(copy);
      this.dashboards.set(dest.id, copy);
      this.changed(dest.id, { spec: true });
    } catch (e) {
      this.log(`dashboard: the fork ${dest.id} did not get its spec: ${(e as Error).message}`);
    }
  }

  threadRemoved(threadId: string): void {
    const had = this.dashboards.delete(threadId);
    this.removeFiles(threadId);
    for (const set of this.watchers.values()) set.delete(threadId);
    if (had) this.changed(threadId, {});
  }

  close(): void {
    if (this.flushTimer) clearTimeout(this.flushTimer);
    this.flushTimer = null;
  }
}

/** Sent with a dashboard thread's first message: the mesh block's dashboard paragraph. */
export const DASHBOARD_START_TEXT = `[HIRD] ${DASHBOARD_INSTRUCTIONS}`;
