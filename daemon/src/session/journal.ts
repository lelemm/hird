// The per-thread journal (docs/03-protocol.md#journal-and-replay).
//
// An append-only JSON-lines file of events with `(epoch, seq)` positions, kept in memory as
// well (it is bounded by the ceiling). Events are appended whether or not a client is
// attached. Completed items' delta runs are compacted into one `itemUpdated` covering the run
// (`throughSeq`); maintenance trims acknowledged prefixes by size, and the ceiling trims the
// oldest entries. Recovery gaps change the epoch and bound replay. A malformed complete
// record prevents recovery.
//
// Compaction and trimming rewrite the file (temp file, then rename over it). They are
// optimisations: a rewrite that fails is logged and leaves the journal whole and as it was, and
// it never throws into the caller (a turn's completion, an acknowledgement, an append).

import { randomBytes } from "node:crypto";
import * as fs from "node:fs";
import * as path from "node:path";
import type { Item, ThreadEvent } from "../protocol/generated/types.js";
import { applyDelta, clone, eventItemId } from "./items.js";
import { recordBytes, recordTime } from "../util/load.js";
import { ensureDir, fsio, randomId, removeQuietly, renameReplacing, sha256Hex, syncDirectory, writeCompleteSync, writeJsonAtomic } from "../util/fsx.js";
import { natural, recoverLines, recoveryBytes, recoveryJson, RecoveryError, recoveryObject } from "../util/recovery.js";
import { StorageBackpressure, UnknownPublication, type InputAdmission, type Persistence } from "../util/persist.js";

/** Who the event concerns for per-client rendering (control is relative to the receiver). */
export interface EntryMeta {
  /** The client key driving the thread, for `controlChanged`. */
  driver?: string | null;
  /** Another program holds the thread, for `controlChanged`. */
  external?: boolean;
  /** Local spool revision for a tool preview whose complete output is kept on disk. */
  output?: OutputReference;
  /** Local identity of a source record. Never serialized in the thread protocol. */
  ingress?: IngressStamp;
  /** The user's durable decision, before handing a confirmed Stop to the provider. */
  dismissStop?: import("./thread.js").QuestionDismissStop;
}

export interface IngressStamp { id: string; position: number }

interface OutputReference { version: string; bytes: number }

type RequestCard = Extract<Item, { kind: "request" }>;
interface RequestCheckpoint { seq: number; item: RequestCard }
interface CheckedRequestCheckpoint extends RequestCheckpoint { checksum: string }
type RequestCheckpoints = Record<string, CheckedRequestCheckpoint | null>;

function requestCheckpointChecksum({ seq, item }: RequestCheckpoint): string {
  return sha256Hex(JSON.stringify([seq, item]));
}

function requestCheckpointId(event: ThreadEvent): string | undefined {
  if ("item" in event && event.item?.kind === "request") return event.item.id;
  return event.type === "requestChanged" ? event.itemId : undefined;
}

function replacesRequestBody(event: ThreadEvent): boolean {
  return ("item" in event && event.item?.kind === "request")
    || (event.type === "requestChanged" && event.state !== "pending" && event.state !== "submitted");
}

function advanceRequestCheckpoint(rows: Map<string, RequestCheckpoint>, { event, seq }: JournalEntry): void {
  const card = "item" in event && event.item?.kind === "request" ? event.item : undefined;
  const id = requestCheckpointId(event);
  if (id === undefined) return;
  const previous = rows.get(id);
  if (previous && previous.seq >= seq) return;
  const state = card?.state ?? (event.type === "requestChanged" ? event.state : undefined);
  if (state !== "pending" && state !== "submitted") {
    rows.delete(id);
  } else if (card) {
    rows.set(id, { seq, item: card });
  } else if (previous && event.type === "requestChanged") {
    const item = { ...previous.item, state };
    if (event.dismissible !== undefined) item.dismissible = event.dismissible;
    if (event.dismissStopsTurn !== undefined) item.dismissStopsTurn = event.dismissStopsTurn;
    if (event.resolution === undefined) delete item.resolution;
    else item.resolution = event.resolution;
    rows.set(id, { seq, item });
  }
}

export interface JournalEntry {
  seq: number;
  /** Last sequence number this entry covers (compacted runs); `seq` when absent. */
  through?: number;
  event: ThreadEvent;
  meta?: EntryMeta;
}

export type WakeNotice = Extract<Item, { kind: "notice" }>;

export function isWakeSchedule(item: Item): boolean {
  return item.kind === "notice" && item.id.startsWith("wake-schedule:");
}

interface WakeHistory {
  item: WakeNotice;
  endedAt?: string;
}

export function lastSeqOf(e: JournalEntry): number {
  return e.through ?? e.seq;
}

interface MetaFile {
  epoch: number;
  headSeq: number;
  trimmedThrough: number;
  /** The journal holds the thread's whole life (nothing trimmed, started at creation). */
  complete: boolean;
  /** A crash may have hidden an uncheckpointed retention lease until this time. */
  retentionFenceUntil?: number;
  /** Clients before the last missing range must rebuild even if earlier entries survived. */
  replayAfterGap?: number;
  /** Saved on a clean close, also present in older versions. */
  acks?: AckPositions;
  /** Identifies the surviving replay inodes after a complete data and name seal. */
  sealedInodes?: { primary: string | null; fallback: string | null };
  /** File references whose item records were removed by a journal trim. */
  outputs?: Record<string, OutputReference>;
  /** Detect a missing optional body file after its first publication. */
  requestCheckpoint?: true;
  /** Read the short-lived inline checkpoint used by earlier stage-0 candidates. */
  requests?: unknown;
}

// The legacy reader uses this lease like any other client cursor. It preserves the
// conservative low water mark even though that reader does not know retentionFenceUntil.
const LEGACY_RECOVERY_LEASE = "\u0000hird:retention-recovery";

type AckPositions = Record<string, { seq: number; at: number }>;
interface AckCheckpoint {
  epoch: number;
  acks: AckPositions;
}

function validateAcks(file: string, acks: unknown): void {
  if (!recoveryObject(acks) || Object.values(acks).some((ack) =>
    !recoveryObject(ack) || !natural(ack.seq) || !natural(ack.at)
  )) throw new RecoveryError(file, "invalid client cursors");
}

export interface JournalOptions {
  /** The home writer claim, including while event commits still use the legacy path. */
  owner?: Persistence;
  persistence?: Persistence;
  /** The ingress cursor that has crossed its own publication barrier. */
  appliedIngress?: () => number;
  /** Per-thread size cap in bytes; the oldest events are trimmed beyond it. */
  ceilingBytes: number;
  /** Drop cursors of clients not seen for this long. */
  ackRetentionMs: number;
  /** Minimum delay before saving newly received acknowledgement positions. */
  ackCheckpointMs?: number;
  /** When this daemon started without proof of a clean stop. */
  uncleanStartAt?: number;
  /** This platform cannot sync directory entries and needs a fresh epoch on open. */
  fenceEpochOnOpen?: boolean;
  /** A verified clean primary can remain closed for append until the first new event. */
  deferCleanWriters?: boolean;
  /** Explicitly false for a root written by a release without replay-inode seals. */
  trustPreviousSeal?: boolean;
  /** After a rewrite fails, the next one is not tried for this long. */
  rewriteRetryMs?: number;
  /** Where a failed rewrite is reported (once until one succeeds again). */
  log?: (line: string) => void;
}

interface PendingEntry {
  entry: JournalEntry;
  bytes: number;
  /** An incoming record may retain its credit here while the writer queue is full. */
  inputCharge: number;
  line?: string;
  prerequisite?: Promise<void>;
  beforePublish?: () => Promise<void>;
  resolve?: (entry: JournalEntry) => void;
  reject?: (error: unknown) => void;
}

export const DEFAULT_JOURNAL_OPTIONS: JournalOptions = {
  ceilingBytes: 8 * 1024 * 1024,
  ackRetentionMs: 7 * 24 * 3600 * 1000,
  rewriteRetryMs: 10_000,
};

const RECLAIM_BYTES = 1024 * 1024;

export class Journal {
  private meta: MetaFile;
  private list: JournalEntry[] = [];
  private readonly ingressEntries = new Map<string, JournalEntry>();
  private readonly ingressPending = new Map<string, Promise<JournalEntry>>();
  /** Cumulative on-disk bytes after each retained entry, relative to the retained prefix. */
  private byteOffsets: number[] = [];
  private bytes = 0;
  private writer: { file: string; fd: number } | null = null;
  private readonly eventsFile: string;
  private readonly fallbackFile: string;

  private retryAppend: ReturnType<typeof setTimeout> | undefined;
  private readonly metaFile: string;
  private readonly ackFile: string;
  private acks: AckPositions = Object.create(null);
  private ackTimer?: ReturnType<typeof setTimeout>;
  private ackWriting?: Promise<void>;
  private ackDirty = false;
  private ackFailing = false;
  private readonly wakeFile: string;
  private wakes?: Map<string, WakeHistory>;
  private listeners = new Set<(entry: JournalEntry) => void>();
  /** No rewrite is tried before this time (one failed recently). */
  private rewriteRetryAt = 0;
  private rewriteFailing = false;
  private closed = false;
  // A pathname names one replay inode until our own remove or replacement. Switching the
  // writer leaves the previous inode's dirtiness intact.
  private readonly unsyncedFiles = new Set<string>();
  private unpublishedName = false;
  private appendFailure: { error: unknown } | undefined;
  private checkpointDirty = true;
  private inheritedSeal = false;
  private pending: PendingEntry[] = [];
  private syncTask?: Promise<void>;
  private syncing = false;
  private writes = 0;
  private readonly notifications: JournalEntry[] = [];
  private notifying = false;
  private outputReclaimSafe = false;
  private readonly rewriteListeners = new Set<() => void>();
  private offerMaintenance?: () => void;
  private maintenanceTask?: Promise<void>;
  /** The older group drains before installation. New reservations wait for the next writer. */
  private maintenanceCut?: number;
  private installingTrim?: number;
  private foldRequested = false;
  private nextFoldCheck = RECLAIM_BYTES;
  private requestedTrim = 0;
  private requestCheckpoints: RequestCheckpoints = Object.create(null);
  private readonly openRequests = new Map<string, RequestCheckpoint>();
  private readonly unreadableRequests = new Set<string>();

  private readonly requestCheckpointFile: string;
  /**
   * The records are in memory. An idle journal drops them (`unload`) and an opening one may not
   * read them yet (`openDeferred`); any use that needs them reads the file again first.
   */
  private loaded = true;
  /** The primary file's identity when the records left memory; a reload compares it. */
  private unloadedStamp: string | null = null;
  private unloadedAckBytes = 0;
  private lastUse = Date.now();
  private preloading?: Promise<PreRead | undefined>;

  private constructor(
    readonly dir: string,
    private readonly opts: JournalOptions,
    meta: MetaFile,
  ) {
    this.meta = meta;
    this.eventsFile = path.join(dir, "events.jsonl");
    this.fallbackFile = path.join(dir, "events.append.jsonl");
    this.metaFile = path.join(dir, "meta.json");
    this.wakeFile = path.join(dir, "wakes.json");
    this.ackFile = path.join(dir, "acks.json");
    this.requestCheckpointFile = path.join(dir, "requests.checkpoint.json");
  }

  /** Publish a brand-new journal through the file owner. Existing directories must be recovered. */
  static async createIfAbsent(dir: string, opts: JournalOptions, fresh: boolean, owner: Persistence): Promise<Journal | undefined> {
    owner.assertWritable(`journal ${dir}`);
    try { await fs.promises.mkdir(dir, { mode: 0o700 }); }
    catch (error) {
      if ((error as NodeJS.ErrnoException).code === "EEXIST") return undefined;
      throw error;
    }
    const meta: MetaFile = { epoch: 1, headSeq: 0, trimmedThrough: 0, complete: fresh };
    const journal = new Journal(dir, opts, meta);
    await owner.replace(journal.metaFile, "journal/meta.json", JSON.stringify({ ...meta, acks: {} }));
    await owner.syncDirectory(path.dirname(dir));
    // The first append opens the replay file and publishes its name with that file's barrier.
    journal.outputReclaimSafe = true;
    return journal;
  }

  /**
   * Opens a journal without reading its records when the previous daemon sealed it on a clean
   * stop and the seal still matches the files (the same proof `open` uses to keep the epoch):
   * position, epoch, cursors and checkpoints come from the small metadata files, and the
   * records are read on first use. Anything else (an unclean start, a platform that fences on
   * every open, a fallback file, a cursor beyond the head) is opened in full by `open`.
   */
  static openDeferred(dir: string, opts: JournalOptions, fresh: boolean): Journal {
    return Journal.openSealed(dir, opts) ?? Journal.open(dir, opts, fresh);
  }

  private static openSealed(dir: string, opts: JournalOptions): Journal | undefined {
    if (opts.uncleanStartAt !== undefined || opts.fenceEpochOnOpen || opts.trustPreviousSeal !== true || opts.deferCleanWriters !== true) return undefined;
    (opts.owner ?? opts.persistence)?.assertWritable(`journal ${dir}`);
    const eventsFile = path.join(dir, "events.jsonl");
    // A read error is the same error the full open would raise; report it, do not retry it.
    const meta = recoveryJson<MetaFile>(path.join(dir, "meta.json"));
    let primary: string | null;
    try {
      if (meta === undefined || !validMeta(meta) || meta.acks === undefined || meta.sealedInodes === undefined || !validSeal(meta.sealedInodes)) return undefined;
      validateAcks(dir, meta.acks);
      if (meta.outputs !== undefined && (!recoveryObject(meta.outputs) || !Object.values(meta.outputs).every(validOutputReference))) return undefined;
      if (fs.existsSync(`${eventsFile}.tmp`)) return undefined;
      primary = replayInode(eventsFile);
      if (replayInode(path.join(dir, "events.append.jsonl")) !== null || meta.sealedInodes.fallback !== null) return undefined;
      if (meta.sealedInodes.primary !== primary || (primary === null && meta.headSeq > 0)) return undefined;
    } catch {
      return undefined; // The full open reports it.
    }
    const shutdownAcks = meta.acks;
    delete meta.acks;
    delete meta.sealedInodes;
    const previousMetadata = JSON.stringify(meta);
    const j = new Journal(dir, opts, meta);
    j.loaded = false;
    j.unloadedStamp = primary;
    j.bytes = primary === null ? 0 : stampSize(primary);
    try {
      j.loadRequestCheckpoints();
      if (j.loadAcks(shutdownAcks)) {
        j.abandon();
        return undefined;
      }
    } catch {
      j.abandon();
      return undefined;
    }
    j.outputReclaimSafe = true;
    j.checkpointDirty = JSON.stringify(meta) !== previousMetadata;
    return j;
  }

  /** Opens (or creates) the journal in `dir`. `fresh`: a newly created thread. */
  static open(dir: string, opts: JournalOptions, fresh: boolean): Journal {
    (opts.owner ?? opts.persistence)?.assertWritable(`journal ${dir}`);
    ensureDir(dir);
    const metaFile = path.join(dir, "meta.json");
    const eventsFile = path.join(dir, "events.jsonl");
    const fallbackFile = path.join(dir, "events.append.jsonl");
    const primary = recoveryBytes(eventsFile);
    const fallback = recoveryBytes(fallbackFile);
    let meta = recoveryJson<MetaFile>(metaFile);
    const created = meta === undefined;
    if (meta === undefined) {
      if (primary?.length || fallback?.length) {
        throw new RecoveryError(metaFile, "journal entries exist without position metadata");
      }
      meta = { epoch: 1, headSeq: 0, trimmedThrough: 0, complete: fresh, acks: {} };
      writeJsonAtomic(metaFile, meta);
    } else if (!recoveryObject(meta) || !natural(meta.epoch) || meta.epoch === 0 || !natural(meta.headSeq)
      || !natural(meta.trimmedThrough) || meta.trimmedThrough > meta.headSeq || typeof meta.complete !== "boolean"
      || (meta.retentionFenceUntil !== undefined && !natural(meta.retentionFenceUntil))
      || (meta.replayAfterGap !== undefined && (!natural(meta.replayAfterGap) || meta.replayAfterGap > meta.headSeq))) {
      throw new RecoveryError(metaFile, "invalid journal position metadata");
    }
    if (meta.acks !== undefined) validateAcks(metaFile, meta.acks);
    if (meta.sealedInodes !== undefined && !validSeal(meta.sealedInodes)) throw new RecoveryError(metaFile, "invalid journal seal");
    if (meta.outputs !== undefined && (!recoveryObject(meta.outputs) || !Object.values(meta.outputs).every(validOutputReference))) {
      throw new RecoveryError(metaFile, "invalid retained tool output references");
    }
    if (!primary && !fallback && meta.headSeq > 0) throw new RecoveryError(eventsFile, "both journal data files are missing");
    const shutdownAcks = meta.acks;
    delete meta.acks;
    const previousSeal = meta.sealedInodes;
    delete meta.sealedInodes;
    const previousMetadata = JSON.stringify(meta);
    const j = new Journal(dir, opts, meta);
    j.unpublishedName = created;
    try {
      const cleanOpen = opts.uncleanStartAt === undefined && !opts.fenceEpochOnOpen;
      const dirtyRecovery = !created && opts.uncleanStartAt !== undefined && opts.trustPreviousSeal !== undefined;
      const gap = j.load(primary, fallback, (cleanOpen || dirtyRecovery) && opts.deferCleanWriters === true);
      const primarySealed = previousSeal !== undefined && previousSeal.primary === replayInode(eventsFile);
      const fallbackSealed = previousSeal !== undefined && previousSeal.fallback === replayInode(fallbackFile);
      const verifiedCheckpoint = !created && shutdownAcks !== undefined && cleanOpen && opts.trustPreviousSeal !== false &&
        primarySealed && fallbackSealed;
      j.outputReclaimSafe = created || verifiedCheckpoint;
      j.inheritedSeal = dirtyRecovery || (!created && cleanOpen && !verifiedCheckpoint);
      if (dirtyRecovery) {
        // Inode stamps follow their data barriers, even if the predecessor died before
        // sealing all other journals. Keep the dirty epoch and metadata/name obligation.
        if (primarySealed) j.unsyncedFiles.delete(eventsFile);
        if (fallbackSealed) j.unsyncedFiles.delete(fallbackFile);
        j.unpublishedName = true;
      } else if (j.inheritedSeal) {
        if (primary !== undefined) j.unsyncedFiles.add(eventsFile);
        if (fallback !== undefined) j.unsyncedFiles.add(fallbackFile);
        j.unpublishedName = true;
      }
      if (created) syncDirectory(path.dirname(dir));
      const cursorAhead = !gap && opts.uncleanStartAt === undefined && j.loadAcks(shutdownAcks);
      if (cursorAhead || (j.inheritedSeal && opts.trustPreviousSeal !== undefined)) {
        // The old head name and data may both have rolled back, or a backup may have
        // restored an internally contiguous prefix. The daemon has published a dirty root
        // already, so the inherited epoch can be checkpointed with the data/name seal.
        j.acks = Object.create(null);
        j.fenceEpoch(opts.uncleanStartAt ?? Date.now(), opts.trustPreviousSeal === undefined);
      } else if (gap || (!fresh && (opts.uncleanStartAt !== undefined || opts.fenceEpochOnOpen))) {
        // A remote cache can have ordinary events that the target's disk lost. Preserve
        // surviving entries in a new epoch and fence uncheckpointed retention leases.
        j.fenceEpoch(gap ? opts.uncleanStartAt ?? Date.now() : opts.uncleanStartAt);
      }
      j.checkpointDirty = !verifiedCheckpoint || gap || JSON.stringify(meta) !== previousMetadata;
      return j;
    } catch (error) {
      j.abandon();
      throw error;
    }
  }

  private fenceEpoch(uncleanStartAt: number | undefined, publish = true): void {
    const old = this.epoch;
    do {
      this.meta.epoch = randomBytes(6).readUIntBE(0, 6);
    } while (this.meta.epoch === old || this.meta.epoch === 0);
    if (uncleanStartAt !== undefined) {
      this.meta.retentionFenceUntil = Math.max(this.meta.retentionFenceUntil ?? 0, uncleanStartAt + this.opts.ackRetentionMs);
    }
    const last = this.list.at(-1);
    if (last) this.meta.headSeq = lastSeqOf(last);
    if (this.meta.replayAfterGap !== undefined) this.meta.replayAfterGap = Math.min(this.meta.replayAfterGap, this.headSeq);
    if (publish) {
      this.writeMeta();
      this.syncNames();
    }
  }

  private load(primary: Buffer | undefined, fallback: Buffer | undefined, deferWriter: boolean): boolean {
    this.loadRecords(primary, fallback, true);
    const newGap = this.inspectCoverage();
    // An empty sealed journal has no replay inode yet. Opening one here would
    // manufacture a lineage mismatch before the seal can be verified.
    if (deferWriter && !newGap && fallback === undefined) return false;
    this.openReplayWriter(fallback !== undefined);
    return newGap;
  }

  /** Reads the replay files into memory and derives what depends on the records. */
  private loadRecords(primary: Buffer | undefined, fallback: Buffer | undefined, readCheckpoints: boolean): void {
    const primaryCut = this.loadEntries(this.eventsFile, primary);
    const fallbackCut = this.loadEntries(this.fallbackFile, fallback);
    if (primaryCut !== undefined) fs.truncateSync(this.eventsFile, primaryCut);
    if (fallbackCut !== undefined) fs.truncateSync(this.fallbackFile, fallbackCut);
    // A completed replacement always has the primary name. A leftover temp file is
    // never an authoritative part of the journal, even if the writer synced it.
    removeQuietly(`${this.eventsFile}.tmp`);
    const last = this.list.at(-1);
    if (last) this.meta.headSeq = Math.max(this.meta.headSeq, lastSeqOf(last));
    // The swap commits the trim. Recover the boundary if a crash kept the previous meta.
    this.meta.trimmedThrough = this.list[0] ? this.list[0].seq - 1 : this.meta.headSeq;
    if (this.meta.trimmedThrough > 0) this.meta.complete = false;
    // Validated against the recovered head (a checkpoint cannot be ahead of it).
    if (readCheckpoints) this.loadRequestCheckpoints();
    for (const [id, checkpoint] of Object.entries(this.requestCheckpoints)) {
      if (checkpoint) this.openRequests.set(id, checkpoint);
      else this.unreadableRequests.add(id);
    }
    for (const entry of this.list) this.observeRequestEntry(entry);
  }

  /**
   * Reads the records of a journal opened without them, or dropped while idle. If the files
   * are not the ones the journal left (another program changed them), or they show a range
   * the metadata did not know, clients must rebuild: the epoch is fenced as on an unclean open.
   */
  private ensureLoaded(preread?: PreRead): void {
    this.lastUse = Date.now();
    if (this.loaded) return;
    this.assertOpen();
    const before = JSON.stringify(this.meta);
    try {
      const current = replayInode(this.eventsFile);
      const fallbackExists = fs.existsSync(this.fallbackFile);
      const changed = current !== this.unloadedStamp || fallbackExists;
      // Bytes read off the event loop are used only while they are still the file's contents.
      const usable = preread !== undefined && !fallbackExists && preread.stamp === current;
      const primary = usable ? preread.primary : recoveryBytes(this.eventsFile);
      const fallback = usable ? undefined : recoveryBytes(this.fallbackFile);
      if (!primary && !fallback && this.meta.headSeq > 0) throw new RecoveryError(this.eventsFile, "both journal data files are missing");
      this.bytes = 0;
      this.loadRecords(primary, fallback, false);
      this.loaded = true;
      const gap = this.inspectCoverage();
      if (changed || gap) {
        this.opts.log?.(`journal ${this.dir}: the replay files changed while their records were not in memory; clients rebuild`);
        if (primary !== undefined) this.unsyncedFiles.add(this.eventsFile);
        if (fallback !== undefined) {
          this.unsyncedFiles.add(this.fallbackFile);
          this.openReplayWriter(true);
        }
        this.unpublishedName = true;
        this.fenceEpoch(Date.now());
      }
    } catch (error) {
      this.dropRecords();
      throw error;
    }
    if (JSON.stringify(this.meta) !== before) this.checkpointDirty = true;
  }

  /**
   * Reads the records of an unloaded journal without blocking the event loop on the disk: the
   * read runs on the I/O pool, and only the parse runs on the loop. A failed or outdated read
   * leaves the journal unloaded; the next use then reads it as `ensureLoaded` always has.
   */
  async preload(): Promise<void> {
    if (this.loaded || this.closed) return;
    this.preloading ??= readStable(this.eventsFile).finally(() => { this.preloading = undefined; });
    let read: PreRead | undefined;
    try { read = await this.preloading; }
    catch { return; }
    if (this.loaded || this.closed || read === undefined) return;
    this.ensureLoaded(read);
  }

  private dropRecords(): void {
    this.list = [];
    this.byteOffsets = [];
    this.ingressEntries.clear();
    this.openRequests.clear();
    this.unreadableRequests.clear();
    this.loaded = false;
  }

  /** Whether the records are in memory. */
  get resident(): boolean {
    return this.loaded;
  }

  /** When the records were last used (ms since the epoch). */
  get lastUsedAt(): number {
    return this.lastUse;
  }

  /**
   * Drops the records from memory while nothing is in flight. They are exactly the replay
   * file's contents, which is read again on the next use. Returns whether it unloaded.
   */
  unload(): boolean {
    if (!this.loaded || this.closed || this.pending.length || this.syncTask || this.syncing || this.maintenanceTask
      || this.maintenanceCut !== undefined || this.installingTrim !== undefined || this.appendFailure || this.usingFallback
      || this.notifying || this.retryAppend || this.ingressPending.size) return false;
    if (fs.existsSync(this.fallbackFile) || fs.existsSync(`${this.eventsFile}.tmp`)) return false;
    const stamp = replayInode(this.eventsFile);
    if (stamp === null ? this.list.length > 0 : stampSize(stamp) !== this.bytes) return false;
    this.unloadedAckBytes = this.acknowledgedBytes;
    this.closeFd();
    this.unloadedStamp = stamp;
    this.dropRecords();
    return true;
  }

  /**
   * The last entry whose event matches, reading an unloaded journal backwards from its end
   * instead of loading it (startup asks every thread whether its last turn ended).
   */
  findLastEvent(match: (event: ThreadEvent) => boolean): JournalEntry | undefined {
    if (this.loaded || this.unloadedStamp === null) {
      this.ensureLoaded();
      return this.list.findLast(({ event }) => match(event));
    }
    const found = this.scanTail(match);
    if (found !== false) return found;
    this.ensureLoaded();
    return this.list.findLast(({ event }) => match(event));
  }

  /** Undefined: no match. False: the tail could not be read as written; load instead. */
  private scanTail(match: (event: ThreadEvent) => boolean): JournalEntry | undefined | false {
    let fd: number;
    try { fd = fs.openSync(this.eventsFile, "r"); }
    catch { return false; }
    try {
      const stat = fs.fstatSync(fd, { bigint: true });
      if (`${stat.dev}/${stat.ino}/${stat.size}/${stat.mtimeNs}/${stat.ctimeNs}` !== this.unloadedStamp) return false;
      let position = Number(stat.size);
      let carry = Buffer.alloc(0);
      const chunk = Buffer.allocUnsafe(64 * 1024);
      if (position > 0) {
        const last = Buffer.alloc(1);
        if (fs.readSync(fd, last, 0, 1, position - 1) !== 1 || last[0] !== 0x0a) return false;
      }
      while (position > 0) {
        const length = Math.min(chunk.length, position);
        position -= length;
        if (fs.readSync(fd, chunk, 0, length, position) !== length) return false;
        const block = Buffer.concat([chunk.subarray(0, length), carry]);
        let end = block.length;
        for (let i = block.length - 1; i >= -1; i--) {
          if (i >= 0 && block[i] !== 0x0a) continue;
          if (i < 0 && position > 0) break;
          const line = block.subarray(i + 1, end);
          end = Math.max(i, 0);
          if (line.length === 0) continue;
          let entry: JournalEntry;
          try { entry = JSON.parse(line.toString("utf8")) as JournalEntry; }
          catch { return false; }
          if (!recoveryObject(entry) || !recoveryObject(entry.event) || typeof entry.event.type !== "string") return false;
          if (match(entry.event)) return entry;
        }
        carry = Buffer.from(block.subarray(0, end));
      }
      return undefined;
    } finally {
      fs.closeSync(fd);
    }
  }

  private loadRequestCheckpoints(): void {
    let raw = this.meta.requests;
    if (this.meta.requestCheckpoint === true) {
      try { raw = recoveryJson<unknown>(this.requestCheckpointFile); }
      catch { raw = null; }
    } else if (raw === undefined) return;
    const checkpoints = recoveryObject(raw) ? Object.entries(raw) : [["", null]] as const;
    const checked = checkpoints.map(([id, value]) => [id, validRequestCheckpoint(id, value, this.headSeq) ? value : null] as const);
    if (checked.some(([, value]) => value === null)) {
      this.opts.log?.(`journal ${this.dir}: a saved request checkpoint is unreadable`);
    }
    this.requestCheckpoints = Object.fromEntries(checked);
  }

  private openReplayWriter(fallback: boolean): { file: string; fd: number } {
    try {
      if (fallback) {
        // The fallback may contain events beyond the primary file, even after a failed swap.
        this.writer = this.openWriter(this.fallbackFile);
        this.scheduleAppendRecovery();
      } else {
        this.writer = this.openWriter(this.eventsFile);
      }
    } catch (e) {
      const code = (e as NodeJS.ErrnoException).code;
      if (fallback || (code !== "EPERM" && code !== "EACCES" && code !== "EBUSY")) throw e;
      this.writer = this.openWriter(this.fallbackFile);
      this.scheduleAppendRecovery();
    }
    return this.writer;
  }

  private inspectCoverage(): boolean {
    let previous = this.trimmedThrough;
    let floor = this.meta.replayAfterGap ?? 0;
    const knownGap = floor;
    for (const entry of this.list) {
      if (entry.seq > previous + 1) floor = Math.max(floor, entry.seq - 1);
      previous = lastSeqOf(entry);
    }
    const missingTail = this.list.length > 0 && previous < this.meta.headSeq;
    if (floor > this.trimmedThrough || missingTail) this.meta.complete = false;
    if (floor > 0) this.meta.replayAfterGap = floor;
    return missingTail || floor > knownGap;
  }

  private loadEntries(file: string, bytes: Buffer | undefined): number | undefined {
    if (!bytes) return undefined;
    const alreadyMerged = this.list.at(-1);
    const cut = recoverLines(file, bytes, (value, size) => {
      if (!recoveryObject(value) || !natural(value.seq) || value.seq === 0 || !recoveryObject(value.event)
        || typeof value.event.type !== "string") throw new Error("invalid journal event");
      const entry = value as unknown as JournalEntry;
      if (!natural(lastSeqOf(entry)) || lastSeqOf(entry) < entry.seq) throw new Error("invalid journal range");
      if (entry.meta?.output !== undefined && !validOutputReference(entry.meta.output)) throw new Error("invalid tool output reference");
      const dismissStop = entry.meta?.dismissStop;
      if (dismissStop !== undefined && (entry.event.type !== "requestChanged" || entry.event.state !== "pending"
        || !recoveryObject(dismissStop) || typeof dismissStop.opId !== "string" || !dismissStop.opId
        || typeof dismissStop.turnId !== "string" || !dismissStop.turnId
        || !recoveryObject(dismissStop.resolution) || dismissStop.resolution.by !== "client" || dismissStop.resolution.answer !== undefined)) {
        throw new Error("invalid question dismissal decision");
      }
      const ingress = entry.meta?.ingress;
      if (ingress !== undefined && (!recoveryObject(ingress) || typeof ingress.id !== "string" || !ingress.id ||
        !natural(ingress.position) || ingress.position === 0)) throw new Error("invalid journal ingress identity");
      if (alreadyMerged && lastSeqOf(entry) <= lastSeqOf(alreadyMerged)) return;
      const previous = this.list.at(-1);
      if (previous && entry.seq <= lastSeqOf(previous)) throw new Error("overlapping journal ranges");
      if (ingress && this.ingressEntries.has(ingress.id)) throw new Error("duplicate journal ingress identity");
      this.list.push(entry);
      if (ingress) this.ingressEntries.set(ingress.id, entry);
      this.bytes += size;
      this.byteOffsets.push(this.bytes);
    });
    if (cut < bytes.length || this.opts.uncleanStartAt !== undefined) this.unsyncedFiles.add(file);
    return cut < bytes.length ? cut : undefined;
  }

  private get usingFallback(): boolean {
    return this.writer?.file === this.fallbackFile;
  }

  private openWriter(file: string): { file: string; fd: number } {
    this.assertOpen();
    const exists = fs.existsSync(file);
    const fd = fsio.openSync(file, "a", 0o600);
    if (!exists) this.unpublishedName = true;
    return { file, fd };
  }

  private syncData(file: string, fd: number): void {
    this.assertOwner();
    fsio.syncJournal(fd);
    this.unsyncedFiles.delete(file);
    this.syncNames();
  }

  private syncNames(): void {
    this.assertOwner();
    if (!this.unpublishedName) return;
    fsio.syncJournalDirectory(this.dir);
    this.unpublishedName = false;
  }

  private removeFallback(): void {
    this.assertOpen();
    const hadEvents = (fs.lstatSync(this.fallbackFile, { throwIfNoEntry: false })?.size ?? 0) > 0;
    fs.rmSync(this.fallbackFile, { force: true });
    // A leftover empty fallback has no effect on replay or cursor coverage.
    if (hadEvents) this.unpublishedName = true;
    this.unsyncedFiles.delete(this.fallbackFile);
  }

  private syncClosedFile(file: string): void {
    this.assertOwner();
    const fd = fsio.openSync(file, "r+");
    try {
      this.syncData(file, fd);
    } finally {
      fsio.closeSync(fd);
    }
  }

  get epoch(): number {
    return this.meta.epoch;
  }

  get headSeq(): number {
    return this.meta.headSeq;
  }

  get appendOpen(): boolean {
    return this.writer !== null;
  }

  get needsInheritedSeal(): boolean {
    return this.inheritedSeal && !this.closed;
  }

  get needsSeal(): boolean {
    return !this.closed && (this.checkpointDirty || !!this.appendFailure || this.unsyncedFiles.size > 0 || this.unpublishedName);
  }

  get hasUncommittedEntries(): boolean {
    return this.pending.length !== 0 || this.appendFailure !== undefined;
  }

  /** Events at or below this have been dropped; a position below it gets a reset. */
  get trimmedThrough(): number {
    return this.meta.trimmedThrough;
  }

  /** Whether the journal holds the whole life of the thread. */
  get complete(): boolean {
    return this.meta.complete;
  }

  get sizeBytes(): number {
    return this.bytes;
  }

  get acknowledgedBytes(): number {
    if (!this.loaded) return this.unloadedAckBytes;
    const end = this.indexAfter(this.lowestAck(Date.now()));
    return this.byteOffsets[end - 1] ?? 0;
  }

  entries(): readonly JournalEntry[] {
    this.ensureLoaded();
    return this.list;
  }

  hasIngress(id: string): boolean {
    this.ensureLoaded();
    return this.ingressEntries.has(id);
  }

  outputReference(itemId: string): OutputReference | undefined {
    this.ensureLoaded();
    const latest = this.list.findLast(({ event, meta }) =>
      ("item" in event && event.item.kind === "toolCall" && event.item.id === itemId)
      || (event.type === "itemDelta" && event.itemId === itemId && meta?.output));
    if (latest) return latest.meta?.output;
    return this.meta.outputs && Object.hasOwn(this.meta.outputs, itemId) ? this.meta.outputs[itemId] : undefined;
  }

  get mayReclaimOutputs(): boolean {
    return this.outputReclaimSafe && this.maintenanceCut === undefined && !this.hasUncommittedEntries && !this.unpublishedName && this.unsyncedFiles.size === 0;
  }

  *outputReferences(): IterableIterator<[string, OutputReference]> {
    this.ensureLoaded();
    yield* Object.entries(this.meta.outputs ?? {});
    for (const { event, meta } of this.list) {
      if (meta?.output && "item" in event && event.item.kind === "toolCall") yield [event.item.id, meta.output];
      else if (meta?.output && event.type === "itemDelta") yield [event.itemId, meta.output];
    }
  }

  onPublishedRewrite(listener: () => void): void {
    this.rewriteListeners.add(listener);
  }

  onAppend(listener: (entry: JournalEntry) => void): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }

  /**
   * Appends one event. `durable`: fsync before returning (requests are journaled before any
   * client sees them, and must survive a crash).
   */
  append(event: ThreadEvent, meta?: EntryMeta, durable = false, incomingBytes = 0): JournalEntry {
    if (durable && (this.pending.length || this.maintenanceCut !== undefined)) throw new Error("the journal has a pending asynchronous barrier");
    return this.writeEntry(event, meta, durable, undefined, incomingBytes).entry;
  }

  /** Reserves a position now. A prerequisite delays the write and its dependent suffix. */
  appendDurable(event: ThreadEvent, meta?: EntryMeta, prerequisite?: Promise<void>, beforePublish?: () => Promise<void>, admission?: InputAdmission): Promise<JournalEntry> {
    this.ensureLoaded();
    const ingress = meta?.ingress;
    if (ingress) {
      if (beforePublish) return Promise.reject(new Error("a provider ingress event needs separate destination barriers"));
      const committed = this.ingressEntries.get(ingress.id);
      const pending = this.ingressPending.get(ingress.id);
      if (committed || pending) {
        return Promise.resolve(prerequisite).then(() => committed ?? pending!);
      }
    }
    const outcome = new Promise<JournalEntry>((resolve, reject) => {
      if (!this.opts.persistence) {
        if (beforePublish) throw new Error("publication callback requires an ordered journal writer");
        if (prerequisite) void prerequisite.then(() => resolve(this.append(event, meta, true))).catch(reject);
        else resolve(this.append(event, meta, true));
        return;
      }
      void prerequisite?.catch(() => {});
      const owner = this.opts.persistence;
      const submit = () => {
        try {
          this.writeEntry(event, meta, false, { resolve, reject, prerequisite, beforePublish }, admission?.retained ? 0 : admission?.bytes);
          if (admission) admission.retained = true;
        } catch (error) {
          if (!(error instanceof StorageBackpressure) || !admission) reject(error);
          else void owner.waitForCapacity().then(submit, reject);
        }
      };
      submit();
    });
    if (!ingress) return outcome;
    const tracked = outcome.finally(() => { this.ingressPending.delete(ingress.id); });
    this.ingressPending.set(ingress.id, tracked);
    return tracked;
  }

  private writeEntry(event: ThreadEvent, meta: EntryMeta | undefined, durable: boolean,
    deferred?: Required<Pick<PendingEntry, "resolve" | "reject">> & Pick<PendingEntry, "prerequisite" | "beforePublish">,
    incomingBytes = 0,
  ): PendingEntry {
    this.assertOpen();
    this.ensureLoaded();
    const entry: JournalEntry = { seq: (this.pending.at(-1)?.entry.seq ?? this.meta.headSeq) + 1, event };
    if (meta) entry.meta = meta;
    const line = `${JSON.stringify(entry)}\n`;
    if (this.appendFailure) throw this.appendFailure.error;
    const bytes = Buffer.byteLength(line, "utf8");
    const swapping = this.maintenanceCut !== undefined;
    const queued = deferred !== undefined || this.pending.length > 0 || swapping;
    const persistence = this.opts.persistence;
    let inputCharge = 0;
    let transferred = false;
    if (queued && !persistence!.reserve(bytes)) {
      transferred = incomingBytes >= bytes;
      inputCharge = transferred ? incomingBytes : bytes + 128;
      if (!transferred && !persistence!.reserveInput(inputCharge)) throw new StorageBackpressure("journal persistence queue is full");
    }
    const previous = this.pending.at(-1);
    const waiting = swapping || deferred?.prerequisite !== undefined || previous?.line !== undefined || previous?.beforePublish !== undefined;
    try {
      if (!swapping) {
        const writer = this.writer ?? this.openReplayWriter(false);
        if (!waiting) this.writeLine(writer, line);
        if (!queued && (durable || this.usingFallback)) this.syncData(writer.file, writer.fd);
      }
    } catch (error) {
      if (queued && !transferred) this.releasePending({ bytes, inputCharge });
      this.fence(error);
      throw error;
    }
    const written = { entry, bytes, inputCharge, ...(waiting ? { line } : {}), ...deferred };
    if (incomingBytes && !transferred) persistence!.releaseInput(incomingBytes);
    if (queued) {
      this.pending.push(written);
      this.scheduleSync();
    } else {
      this.publish([written]);
      this.checkCeiling();
    }
    return written;
  }

  private writeLine(writer: { file: string; fd: number }, line: string): void {
    // Even a failed write may have left data in this inode.
    this.unsyncedFiles.add(writer.file);
    if (this.usingFallback && this.unsyncedFiles.has(this.eventsFile)) this.syncClosedFile(this.eventsFile);
    writeCompleteSync(writer.fd, line, writer.file);
    this.writes++;
  }

  private publish(records: readonly PendingEntry[]): void {
    this.checkpointDirty = true;
    for (const { entry, bytes } of records) {
      this.meta.headSeq = entry.seq;
      this.list.push(entry);
      this.observeRequestEntry(entry);
      if (entry.meta?.ingress) this.ingressEntries.set(entry.meta.ingress.id, entry);
      const { event } = entry;
      recordBytes(`journal ${"item" in event ? event.item.kind : event.type}`, bytes);
      this.bytes += bytes;
      this.byteOffsets.push(this.bytes);
      this.notifications.push(entry);
    }
    if (this.notifying) return;
    this.notifying = true;
    try {
      for (const entry of this.notifications) {
        for (const listener of this.listeners) {
          try {
            listener(entry);
          } catch (error) {
            this.opts.log?.(`journal ${this.dir}: event listener failed: ${error}`);
          }
        }
      }
    } finally {
      this.notifications.length = 0;
      this.notifying = false;
    }
  }

  private checkCeiling(): void {
    if (this.offerMaintenance) {
      if (!this.maintenanceTask && (this.bytes > this.opts.ceilingBytes || this.bytes >= this.nextFoldCheck)) this.wakeMaintenance();
    } else if (!this.syncTask && !this.usingFallback && this.bytes > this.opts.ceilingBytes) {
      this.trimThrough(this.ceilingTrim());
    }
  }

  private scheduleSync(): void {
    if (this.syncTask || !this.pending.length || !this.beforeMaintenanceCut(this.pending[0]!)) return;
    this.syncTask = new Promise<void>((resume) => setImmediate(resume)).then(async () => {
      if (this.appendFailure) return;
      const batch: PendingEntry[] = [];
      for (const record of this.pending) {
        if (!this.beforeMaintenanceCut(record)) break;
        batch.push(record);
        if (record.beforePublish) break;
      }
      const persistence = this.opts.persistence!;
      try {
        const writer = this.writer ?? this.openReplayWriter(false);
        this.syncing = true;
        let writes: number;
        try {
          for (const record of batch) {
            if (record.prerequisite) await record.prerequisite;
            if (this.appendFailure) return;
            if (record.line !== undefined) {
              this.writeLine(writer, record.line);
              record.line = undefined;
            }
          }
          writes = this.writes;
          await persistence.syncOpenFile(writer.fd, "journal/events.jsonl", this.unpublishedName ? this.dir : undefined);
          if (this.appendFailure) return;
          const publishEffect = batch.at(-1)?.beforePublish;
          if (publishEffect) await publishEffect();
        } finally { this.syncing = false; }
        if (this.appendFailure) return;
        if (this.writes === writes) this.unsyncedFiles.delete(writer.file);
        this.unpublishedName = false;
        this.pending.splice(0, batch.length);
        for (const record of batch) this.releasePending(record);
        this.publish(batch);
        for (const record of batch) record.resolve?.(record.entry);
      } catch (error) {
        this.fence(error);
      }
    }).finally(() => {
      this.syncTask = undefined;
      if (this.pending.length) this.scheduleSync();
      else this.checkCeiling();
    });
  }

  private beforeMaintenanceCut(record: PendingEntry): boolean {
    return this.maintenanceCut === undefined || record.entry.seq <= this.maintenanceCut;
  }

  private releasePending({ bytes, inputCharge }: Pick<PendingEntry, "bytes" | "inputCharge">): void {
    if (inputCharge) this.opts.persistence!.releaseInput(inputCharge);
    else this.opts.persistence!.release(bytes);
  }

  private fence(error: unknown): void {
    if (this.appendFailure) return;
    this.appendFailure = { error };
    const persistence = this.opts.persistence;
    persistence?.failed("journal/events.jsonl", error, this.writer?.file);
    for (const record of this.pending.splice(0)) {
      this.releasePending(record);
      record.reject?.(error);
    }
  }

  async drain(): Promise<void> {
    await this.maintenanceTask;
    await this.drainAppends();
  }

  /**
   * Waits until the entries reserved when it was called are published (or failed). Appends
   * made later do not extend the wait: on a thread that keeps producing events, `drain` can
   * wait for one sync after another for as long as the turn streams.
   */
  async drainReserved(): Promise<void> {
    const last = this.pending.at(-1);
    if (!last) return;
    const through = lastSeqOf(last.entry);
    while (!this.appendFailure && this.pending.length && this.pending[0]!.entry.seq <= through) {
      const barrier = this.syncTask ?? this.maintenanceTask;
      if (!barrier) return;
      await barrier;
    }
  }

  private async drainAppends(): Promise<void> {
    while (this.syncTask) await this.syncTask;
  }

  /** Index of the first entry covering a sequence number above `seq`. */
  indexAfter(seq: number): number {
    this.ensureLoaded();
    let lo = 0;
    let hi = this.list.length;
    while (lo < hi) {
      const mid = (lo + hi) >> 1;
      if (lastSeqOf(this.list[mid]!) > seq) hi = mid;
      else lo = mid + 1;
    }
    return lo;
  }

  /** How many leading entries start at or below `seq` (entries are ordered by `seq`). */
  private countSeqAtMost(seq: number): number {
    let lo = 0;
    let hi = this.list.length;
    while (lo < hi) {
      const mid = (lo + hi) >> 1;
      if (this.list[mid]!.seq > seq) hi = mid;
      else lo = mid + 1;
    }
    return lo;
  }

  /** Whether a client at `(epoch, afterSeq)` can be replayed to rather than reset. */
  canReplay(epoch: number, afterSeq: number): boolean {
    this.ensureLoaded();
    const floor = Math.max(this.trimmedThrough, this.meta.replayAfterGap ?? 0, this.installingTrim ?? 0);
    return epoch === this.epoch && afterSeq >= floor && afterSeq <= this.headSeq;
  }

  /** Older readers only enforce the physical trim boundary. */
  get legacyReplaySafe(): boolean {
    return (this.meta.replayAfterGap ?? 0) <= this.trimmedThrough;
  }

  private observeRequestEntry(entry: JournalEntry): void {
    advanceRequestCheckpoint(this.openRequests, entry);
    if (this.unreadableRequests.size && replacesRequestBody(entry.event)) {
      this.unreadableRequests.delete(requestCheckpointId(entry.event)!);
    }
  }

  *retainedRequestItems(): IterableIterator<RequestCard> {
    for (const checkpoint of Object.values(this.requestCheckpoints)) if (checkpoint) yield checkpoint.item;
  }

  unreadableRequestIds(): ReadonlySet<string> {
    this.ensureLoaded();
    return this.unreadableRequests;
  }

  *unresolvedRequestItems(): IterableIterator<RequestCard> {
    this.ensureLoaded();
    for (const { item } of this.openRequests.values()) yield item;
  }

  hasRetainedRequest(id: string): boolean {
    return Object.hasOwn(this.requestCheckpoints, id) && this.requestCheckpoints[id] !== null;
  }

  /** The item as it was after every event up to and including `seq`; null if unknown. */
  itemStateAt(itemId: string, seq: number): Item | null {
    this.ensureLoaded();
    const checkpoint = this.hasRetainedRequest(itemId) ? this.requestCheckpoints[itemId] : undefined;
    const base = checkpoint && checkpoint.seq <= seq ? checkpoint : undefined;
    // Entries are ordered by `seq`: only those in [begin, end) can contribute. An event that
    // carries the whole item replaces every state before it, so the walk starts at the last
    // such event instead of at the head of the journal (a fold per run would be quadratic).
    const end = this.countSeqAtMost(seq);
    let begin = this.countSeqAtMost(base?.seq ?? 0);
    let reset = false;
    for (let i = end - 1; i >= begin; i--) {
      const event = this.list[i]!.event as unknown as Record<string, unknown>;
      if (event.item && eventItemId(this.list[i]!.event) === itemId) {
        begin = i;
        reset = true;
        break;
      }
    }
    let state: Item | null = base && !reset ? clone(base.item) : null;
    for (let i = begin; i < end; i++) {
      const e = this.list[i]!;
      if (eventItemId(e.event) !== itemId) continue;
      const ev = e.event as unknown as Record<string, unknown>;
      if (ev.item) state = clone(ev.item as Item);
      else if (e.event.type === "itemDelta" && state) applyDelta(state, e.event.field, e.event.delta);
      else if (e.event.type === "requestChanged" && state) {
        const s = state as unknown as Record<string, unknown>;
        s.state = ev.state;
        if (ev.dismissible !== undefined) s.dismissible = ev.dismissible;
        else if (ev.state !== "pending") delete s.dismissible;
        if (ev.dismissStopsTurn !== undefined) s.dismissStopsTurn = ev.dismissStopsTurn;
        else if (ev.state !== "pending") delete s.dismissStopsTurn;
        if (ev.state === "dismissed") s.status = "completed";
        if (ev.resolution !== undefined) s.resolution = ev.resolution;
        else delete s.resolution;
      }
    }
    return state;
  }

  /**
   * Replaces each completed item's contiguous runs of `itemDelta`/`itemUpdated` events with
   * one `itemUpdated` snapshot covering the run. Returns how many events were folded away
   * (0 when the rewrite failed: the journal is then left as it was).
   */
  compact(now = Date.now()): number {
    this.assertOpen();
    this.ensureLoaded();
    if (this.usingFallback || this.maintenanceTask) return 0;
    const drop = this.compactionTrimIndex(now);
    const { entries, folded } = this.foldPrefix(drop);
    if (folded === 0 && drop === 0) return 0;
    if (!this.rewrite(entries)) return 0;
    this.markTrimmed(this.trimPoint(entries));
    return folded;
  }

  private foldPrefix(drop: number): { entries: JournalEntry[]; folded: number } {
    const completed = new Set<string>();
    for (const e of this.list) if (e.event.type === "itemCompleted") completed.add(e.event.item.id);
    const out: JournalEntry[] = [];
    let folded = 0;
    for (let i = drop; i < this.list.length; ) {
      const e = this.list[i]!;
      const id = eventItemId(e.event);
      const foldable = (x: JournalEntry) =>
        !this.ingressPinned(x) && (x.event.type === "itemDelta" || x.event.type === "itemUpdated") && eventItemId(x.event) === id;
      if (id && completed.has(id) && foldable(e)) {
        let j = i + 1;
        while (j < this.list.length && this.list[j]!.seq === lastSeqOf(this.list[j - 1]!) + 1 && foldable(this.list[j]!)) j++;
        if (j - i >= 2) {
          const last = this.list[j - 1]!;
          const through = lastSeqOf(last);
          const state = this.itemStateAt(id, through);
          if (state) {
            out.push({ seq: e.seq, through, event: { type: "itemUpdated", item: state, throughSeq: through }, ...(last.meta ? { meta: last.meta } : {}) });
            folded += j - i - 1;
            i = j;
            continue;
          }
        }
      }
      out.push(e);
      i++;
    }
    return { entries: out, folded };
  }

  /** The daemon schedules one journal at a time. Standalone readers retain synchronous helpers. */
  enableMaintenance(offer: () => void): void {
    if (this.offerMaintenance) return;
    this.offerMaintenance = offer;
    if (this.usingFallback || this.bytes > this.opts.ceilingBytes) this.wakeMaintenance();
  }

  requestCompaction(): void {
    this.foldRequested = true;
    this.wakeMaintenance();
  }

  private wakeMaintenance(): void {
    if (!this.offerMaintenance || this.closed || this.appendFailure) return;
    const delay = this.rewriteRetryAt - Date.now();
    if (delay <= 0) this.offerMaintenance();
    else if (!this.retryAppend) this.scheduleAppendRecovery();
  }

  maintain(idle: boolean): Promise<void> {
    this.assertOpen();
    if (this.maintenanceTask) return this.maintenanceTask;
    if (this.appendFailure || Date.now() < this.rewriteRetryAt) return Promise.resolve();
    // Nothing to reclaim in an unloaded journal unless it is over its ceiling or asked to trim
    // or fold; reading it only to find that out would undo the unload.
    if (!this.loaded && this.bytes <= this.opts.ceilingBytes && !this.requestedTrim && !(idle && this.foldRequested)) return Promise.resolve();
    this.ensureLoaded();
    const acknowledged = this.compactionTrimIndex(Date.now()) > 0;
    if (!this.usingFallback && this.bytes <= this.opts.ceilingBytes && !this.requestedTrim && !acknowledged &&
      this.bytes < this.nextFoldCheck && !(idle && this.foldRequested)) return Promise.resolve();
    this.maintenanceCut = this.pending.at(-1)?.entry.seq ?? this.headSeq;
    this.maintenanceTask = this.rewriteCommittedPrefix().finally(() => {
      this.maintenanceCut = undefined;
      this.installingTrim = undefined;
      this.maintenanceTask = undefined;
      this.scheduleSync();
      if (this.usingFallback) this.scheduleAppendRecovery();
      else if (this.requestedTrim) this.wakeMaintenance();
    });
    return this.maintenanceTask;
  }

  private async rewriteCommittedPrefix(): Promise<void> {
    await this.drainAppends();
    if (this.appendFailure) return;
    this.assertOpen();
    this.foldRequested = false;
    const fallback = this.usingFallback;
    const forced = this.limitIngressTrim(Math.max(this.ceilingTrim(), this.requestedTrim));
    const now = Date.now();
    const drop = fallback ? 0 : Math.max(this.indexAfter(forced), this.compactionTrimIndex(now));
    const { entries, folded } = fallback ? { entries: this.list, folded: 0 } : this.foldPrefix(drop);
    this.nextFoldCheck = this.bytes + RECLAIM_BYTES;
    if (!fallback && drop === 0 && folded === 0) {
      this.requestedTrim = 0;
      return;
    }
    const trim = this.trimPoint(entries);
    const offsets: number[] = [];
    let bytes = 0;
    const parts = function* () {
      for (const entry of entries) {
        const line = `${JSON.stringify(entry)}\n`;
        bytes += Buffer.byteLength(line);
        offsets.push(bytes);
        yield line;
      }
    };
    const persistence = this.opts.persistence!;
    let openedFallback = false;
    let installed = false;
    try {
      this.retainTrimmedWakes(drop);
      // Publish checkpoint bodies before a replacement can remove their replay records.
      const requests = this.checkpointTrimmedRequests(drop);
      const checkpointName = requests !== undefined && this.meta.requestCheckpoint !== true;
      if (requests) {
        await persistence.replaceStream(this.requestCheckpointFile, "journal/requests.checkpoint.json", [JSON.stringify(requests)]);
        this.requestCheckpoints = requests;
      }
      if (this.retainTrimmedOutputs(drop) || entries.length === 0 || checkpointName) {
        const metadata = checkpointName ? { ...this.meta, requestCheckpoint: true } : this.meta;
        await persistence.replaceStream(this.metaFile, "journal/meta.json", [JSON.stringify(metadata)]);
        if (checkpointName) this.meta.requestCheckpoint = true;
      }
      // A denied rename and primary reopen can leave this inode in the replay set.
      if (!fallback && this.unsyncedFiles.has(this.eventsFile)) {
        const handle = await fs.promises.open(this.eventsFile, "r+");
        try {
          await persistence.syncOpenFile(handle.fd, "journal/events.jsonl", this.unpublishedName ? this.dir : undefined);
          this.unsyncedFiles.delete(this.eventsFile);
          this.unpublishedName = false;
        } finally {
          await handle.close();
        }
      }
      installed = await persistence.replaceReplay(this.eventsFile, parts(), () => {
        this.assertOpen();
        // Respect a slower lease that arrived while the temp inode was being prepared.
        if (trim > Math.max(this.trimmedThrough, forced, this.lowestAck(Date.now()))) return false;
        if (!fallback) {
          this.removeFallback();
          const writer = this.openWriter(this.fallbackFile);
          this.closeFd();
          this.writer = writer;
          openedFallback = true;
        }
        this.installingTrim = trim;
        return true;
      });
      if (installed) {
        this.unpublishedName = false;
        this.installRewrite(entries, offsets, bytes);
        this.markTrimmed(trim);
        if (trim >= this.requestedTrim) this.requestedTrim = 0;
        this.nextFoldCheck = bytes + RECLAIM_BYTES;
      }
    } catch (error) {
      this.rewriteFailed(error);
      if (error instanceof UnknownPublication) {
        this.unpublishedName = true;
        this.fence(error);
        return;
      }
    }
    if (openedFallback || installed) {
      try {
        const primary = this.openWriter(this.eventsFile);
        this.closeFd();
        this.writer = primary;
        this.removeFallback();
      } catch (error) {
        this.rewriteFailed(error);
      }
    }
    if (installed && !this.usingFallback) {
      this.rewriteRecovered();
      this.announceRewrite();
    }
    if (Date.now() < this.rewriteRetryAt && (drop || folded || fallback)) {
      this.foldRequested = true;
      this.wakeMaintenance();
    }
  }

  private trimPoint(entries: readonly JournalEntry[]): number {
    return entries.length ? entries[0]!.seq - 1 : this.headSeq;
  }

  /** Records the already committed client position without doing disk I/O. */
  ack(client: string, epoch: number, seq: number, now = Date.now()): void {
    if (this.closed || epoch !== this.meta.epoch || !Number.isSafeInteger(seq) || seq < 0) return;
    this.assertOwner();
    const prev = this.acks[client];
    const next = Math.min(Math.max(seq, prev?.seq ?? 0), this.meta.headSeq);
    if (prev?.seq === next) {
      if (prev.at !== now) this.checkpointDirty = true;
      prev.at = now;
      return;
    }
    this.acks[client] = { seq: next, at: now };
    this.checkpointDirty = true;
    this.ackDirty = true;
    this.scheduleAckCheckpoint();
    if (!this.maintenanceTask && this.offerMaintenance && this.compactionTrimIndex(now) > 0) this.wakeMaintenance();
  }

  /** Marks a client as seen, without moving its position. */
  touch(client: string, now = Date.now()): void {
    if (this.closed) return;
    this.assertOwner();
    const prev = this.acks[client];
    if (prev && prev.at !== now) {
      prev.at = now;
      this.checkpointDirty = true;
    }
  }

  private loadAcks(atShutdown: AckPositions | undefined): boolean {
    const saved = recoveryJson<AckCheckpoint>(this.ackFile);
    if (saved !== undefined) {
      if (!recoveryObject(saved) || !natural(saved.epoch)) throw new RecoveryError(this.ackFile, "invalid cursor checkpoint");
      validateAcks(this.ackFile, saved.acks);
    }
    const advisory = saved?.epoch === this.epoch ? saved.acks : undefined;
    // A checkpoint cannot acknowledge a future position. Treat either source above
    // the recovered head as evidence of rollback, even if the journal has no holes.
    if ([atShutdown, advisory].some((cursors) => Object.values(cursors ?? {}).some(({ seq }) => seq > this.headSeq))) return true;
    // The clean-close snapshot is authoritative. A background replace may have taken its
    // snapshot before a later ack arrived at the same journal.
    if (atShutdown) {
      Object.assign(this.acks, atShutdown);
      const recovery = this.acks[LEGACY_RECOVERY_LEASE];
      if (recovery) {
        this.meta.retentionFenceUntil = Math.max(this.meta.retentionFenceUntil ?? 0, recovery.at + this.opts.ackRetentionMs);
        delete this.acks[LEGACY_RECOVERY_LEASE];
      }
      return false;
    }
    if (saved === undefined) {
      if (this.headSeq > 0) this.meta.retentionFenceUntil = Date.now() + this.opts.ackRetentionMs;
    } else if (advisory) {
      Object.assign(this.acks, advisory);
    }
    return false;
  }

  private lowestAck(now: number): number {
    let lowest = Infinity;
    for (const [key, ack] of Object.entries(this.acks)) {
      if (now - ack.at > this.opts.ackRetentionMs) delete this.acks[key];
      else lowest = Math.min(lowest, ack.seq);
    }
    if (now < (this.meta.retentionFenceUntil ?? 0)) return this.trimmedThrough;
    return Number.isFinite(lowest) ? lowest : this.trimmedThrough;
  }

  private compactionTrimIndex(now: number): number {
    if (!this.loaded) return 0;
    const drop = this.indexAfter(this.limitIngressTrim(this.lowestAck(now)));
    return (this.byteOffsets[drop - 1] ?? 0) >= RECLAIM_BYTES ? drop : 0;
  }

  private ingressPinned(entry: JournalEntry): boolean {
    return entry.meta?.ingress !== undefined && entry.meta.ingress.position > (this.opts.appliedIngress?.() ?? 0);
  }

  private limitIngressTrim(seq: number): number {
    if (!this.ingressEntries.size) return seq;
    for (const entry of this.ingressEntries.values()) {
      if (entry.seq > seq) break;
      if (this.ingressPinned(entry)) return entry.seq - 1;
    }
    return seq;
  }

  private scheduleAckCheckpoint(): void {
    if (this.closed || this.ackTimer || this.ackWriting || !this.ackDirty) return;
    this.ackTimer = setTimeout(() => {
      this.ackTimer = undefined;
      const write = async () => {
        try {
          const owner = this.owner;
          if (owner) await owner.runMaintenance(() => this.checkpointAcks());
          else await this.checkpointAcks();
        } catch (error) {
          this.opts.log?.(`journal ${this.dir}: could not start an ack checkpoint: ${error}`);
        }
      };
      this.ackWriting = write().finally(() => {
        this.ackWriting = undefined;
        this.scheduleAckCheckpoint();
      });
    }, this.opts.ackCheckpointMs ?? 30_000);
    this.ackTimer.unref();
  }

  private async checkpointAcks(): Promise<void> {
    if (this.closed) return;
    this.assertOpen();
    const started = performance.now();
    this.ackDirty = false;
    const tmp = path.join(this.dir, randomId("acks.json.tmp-"));
    try {
      this.lowestAck(Date.now());
      // A best-effort checkpoint of client state. No event or replay boundary depends on it.
      await fs.promises.writeFile(tmp, JSON.stringify({ epoch: this.epoch, acks: this.acks }), { mode: 0o600 });
      if (!this.closed) {
        this.assertOpen();
        await fs.promises.rename(tmp, this.ackFile);
      }
      this.ackFailing = false;
    } catch (e) {
      if (!this.closed && !this.ackFailing) this.opts.log?.(`journal ${this.dir}: could not save ack checkpoint: ${(e as Error).message}`);
      this.ackFailing = true;
    } finally {
      await fs.promises.rm(tmp, { force: true }).catch(() => {});
      recordTime("journal ack checkpoint", started);
    }
  }

  async waitForAckCheckpoint(): Promise<void> {
    await this.ackWriting;
  }

  /** Wake identities survive handoff, and their known turns and endings survive trimming. */
  wakeHistory(): ReadonlyMap<string, WakeHistory> {
    if (!this.wakes) {
      const rows = recoveryJson<Array<WakeHistory | WakeNotice>>(this.wakeFile) ?? [];
      this.wakes = new Map(rows.map(row => {
        const record = "item" in row ? row : { item: row };
        return [record.item.id, record];
      }));
    }
    return this.wakes;
  }

  private saveWakeHistory(next: Map<string, WakeHistory>): void {
    this.assertOwner();
    writeJsonAtomic(this.wakeFile, [...next.values()]);
    syncDirectory(this.dir);
    this.wakes = next;
  }

  reserveWake(item: WakeNotice): void {
    const next = new Map(this.wakeHistory());
    // A refused handoff can be attempted again with the same transport identity.
    if (next.has(item.id)) return;
    next.set(item.id, { item });
    this.saveWakeHistory(next);
  }

  private retainTrimmedWakes(idx: number): void {
    if (idx === 0) return;
    // Preserve completions while the scheduler is recovering from a failed advance
    // write, even if the corresponding opening was trimmed earlier.
    const history = this.wakeHistory();
    const byTurn = new Map([...history.values()].filter(row => row.item.turnId && row.item.noticeKind === "wake").map(row => [row.item.turnId, row.item.id]));
    const updates = new Map<string, WakeHistory>();
    for (let i = 0; i < idx; i++) {
      const event = this.list[i]!.event;
      if (event.type === "itemCompleted" && event.item.kind === "notice" && event.item.noticeKind === "wake") {
        byTurn.set(event.item.turnId, event.item.id);
        updates.set(event.item.id, { ...history.get(event.item.id), item: event.item });
      } else if (event.type === "itemCompleted" && event.item.kind === "notice" && isWakeSchedule(event.item)) {
        updates.set(event.item.id, { item: event.item });
      } else if (event.type === "turnCompleted" && event.at) {
        const id = byTurn.get(event.turnId);
        const row = id ? updates.get(id) ?? history.get(id) : undefined;
        if (id && row) updates.set(id, { ...row, endedAt: event.at });
      }
    }
    if (updates.size) this.saveWakeHistory(new Map([...history, ...updates]));
  }

  /** Drops every event at or below `seq`. */
  trimThrough(seq: number): void {
    this.assertOpen();
    this.ensureLoaded();
    if (this.maintenanceTask) {
      this.requestedTrim = Math.max(seq, this.requestedTrim);
      return;
    }
    if (this.usingFallback) return;
    seq = this.limitIngressTrim(seq);
    const idx = this.indexAfter(seq);
    // A compacted entry straddling `seq` is kept whole; the trim point is what is really gone.
    const kept = this.list.slice(idx);
    const firstKept = kept[0];
    const trimmed = firstKept ? Math.min(seq, firstKept.seq - 1) : Math.min(seq, this.meta.headSeq);
    if (trimmed <= this.meta.trimmedThrough && idx === 0) return;
    if (this.rewrite(kept)) {
      this.markTrimmed(trimmed);
    }
  }

  private markTrimmed(through: number): void {
    if (through <= this.trimmedThrough) return;
    this.meta.trimmedThrough = through;
    this.meta.complete = false;
    this.checkpointDirty = true;
  }

  private ceilingTrim(): number {
    if (this.bytes <= this.opts.ceilingBytes) return this.trimmedThrough;
    let drop = 0;
    const reclaim = this.bytes - (this.opts.ceilingBytes * 3) / 4;
    while (drop < this.list.length - 1 && (this.byteOffsets[drop - 1] ?? 0) < reclaim) {
      drop++;
    }
    return drop ? lastSeqOf(this.list[drop - 1]!) : this.trimmedThrough;
  }

  /**
   * Replaces the events file. Keep a second, appendable file open across the swap so the
   * next event can be persisted even if Windows denies reopening the primary file.
   */
  private rewrite(entries: JournalEntry[]): boolean {
    this.assertOpen();
    if (this.maintenanceTask || this.syncing || this.pending.length || this.appendFailure || Date.now() < this.rewriteRetryAt) return false;
    const lines = entries.map((e) => `${JSON.stringify(e)}\n`);
    const tmp = `${this.eventsFile}.tmp`;
    try {
      const fd = fsio.openSync(tmp, "w", 0o600);
      try {
        writeCompleteSync(fd, lines.join(""), tmp);
        fsio.syncJournalRewrite(fd);
      } finally {
        fsio.closeSync(fd);
      }
      // Retain references to full outputs and the head before dropping their last replay records.
      const trim = this.indexAfter(entries[0] ? entries[0].seq - 1 : this.headSeq);
      this.retainTrimmedWakes(trim);
      const changedOutputs = this.retainTrimmedOutputs(trim);
      const requests = this.checkpointTrimmedRequests(trim);
      const checkpointName = requests !== undefined && this.meta.requestCheckpoint !== true;
      if (requests) {
        const owner = this.owner;
        if (owner) owner.replaceSync(this.requestCheckpointFile, "journal/requests.checkpoint.json", JSON.stringify(requests));
        else {
          writeJsonAtomic(this.requestCheckpointFile, requests);
          fsio.syncJournalDirectory(this.dir);
        }
        this.requestCheckpoints = requests;
      }
      if (entries.length === 0 || changedOutputs || checkpointName) {
        if (checkpointName) this.meta.requestCheckpoint = true;
        try {
          this.writeMeta();
          this.syncNames();
        } catch (error) {
          if (checkpointName) delete this.meta.requestCheckpoint;
          throw error;
        }
      }
      if (!this.usingFallback) {
        // A leftover fallback must be removed before this rewrite can trim its entries.
        this.removeFallback();
        const fallback = this.openWriter(this.fallbackFile);
        this.closeFd();
        this.writer = fallback;
      }
    } catch (e) {
      removeQuietly(tmp);
      this.rewriteFailed(e);
      return false;
    }
    let swapped = false;
    let published = false;
    try {
      renameReplacing(tmp, this.eventsFile);
      swapped = true;
      this.unpublishedName = true;
      this.syncNames();
      published = true;
    } catch (e) {
      removeQuietly(tmp);
      this.rewriteFailed(e);
    }
    if (swapped) {
      // A synced temporary inode replaced the old primary. The fallback still has its own
      // separate durability obligation until it is synced or actually removed.
      let bytes = 0;
      const offsets = lines.map((line) => {
        bytes += Buffer.byteLength(line, "utf8");
        return bytes;
      });
      this.installRewrite(entries, offsets, bytes);
    }
    // After a failed recovery swap the fallback may still hold the only copy of events.
    try {
      // A replaced name that could roll back cannot take over the append stream. Keep
      // using the fallback until its merge can be published without that window.
      if (published || (!swapped && this.writer !== null && fs.fstatSync(this.writer.fd).size === 0)) {
        const primary = this.openWriter(this.eventsFile);
        this.closeFd();
        this.writer = primary;
        this.removeFallback();
      }
    } catch (e) {
      this.rewriteFailed(e);
    }
    if (this.usingFallback) this.scheduleAppendRecovery();
    else if (swapped) this.rewriteRecovered();
    if (published && !this.usingFallback && !this.unpublishedName) this.announceRewrite();
    return swapped;
  }

  private installRewrite(entries: JournalEntry[], offsets: number[], bytes: number): void {
    this.unsyncedFiles.delete(this.eventsFile);
    this.list = entries;
    this.ingressEntries.clear();
    for (const entry of entries) if (entry.meta?.ingress) this.ingressEntries.set(entry.meta.ingress.id, entry);
    this.byteOffsets = offsets;
    this.bytes = bytes;
    this.checkpointDirty = true;
  }

  private announceRewrite(): void {
    this.outputReclaimSafe = true;
    for (const listener of this.rewriteListeners) listener();
  }

  private checkpointTrimmedRequests(drop: number): RequestCheckpoints | undefined {
    let requests: Map<string, RequestCheckpoint> | undefined;
    let unreadable: Set<string> | undefined;
    for (let i = 0; i < drop; i++) {
      const entry = this.list[i]!;
      const id = requestCheckpointId(entry.event);
      if (id === undefined) continue;
      if (!requests) {
        requests = new Map();
        unreadable = new Set();
        for (const [key, checkpoint] of Object.entries(this.requestCheckpoints)) {
          if (checkpoint) requests.set(key, checkpoint);
          else unreadable.add(key);
        }
      }
      advanceRequestCheckpoint(requests, entry);
      if (replacesRequestBody(entry.event)) unreadable!.delete(id);
    }
    if (!requests) return undefined;
    const checkpoints: Array<[string, CheckedRequestCheckpoint | null]> = [...unreadable!].map(id => [id, null]);
    for (const [id, record] of requests) {
      checkpoints.push([id, "checksum" in record ? record as CheckedRequestCheckpoint : { ...record, checksum: requestCheckpointChecksum(record) }]);
    }
    return Object.fromEntries(checkpoints);
  }

  private retainTrimmedOutputs(trim: number): boolean {
    let outputs: Record<string, OutputReference> | undefined;
    for (let i = 0; i < trim; i++) {
      const { event, meta } = this.list[i]!;
      const id = "item" in event && event.item.kind === "toolCall" ? event.item.id
        : event.type === "itemDelta" && meta?.output ? event.itemId : undefined;
      if (id === undefined) continue;
      if (!meta?.output && !Object.hasOwn(outputs ?? this.meta.outputs ?? {}, id)) continue;
      outputs ??= Object.assign(Object.create(null), this.meta.outputs);
      if (meta?.output) outputs![id] = meta.output;
      else delete outputs![id];
    }
    if (!outputs) return false;
    this.meta.outputs = outputs;
    return true;
  }

  private scheduleAppendRecovery(): void {
    if (this.retryAppend || this.closed || this.appendFailure) return;
    this.retryAppend = setTimeout(() => {
      this.retryAppend = undefined;
      if (this.closed) return;
      if (this.offerMaintenance) {
        this.wakeMaintenance();
        return;
      }
      if (!this.usingFallback) return;
      try {
        this.rewrite(this.list);
        if (this.usingFallback) this.scheduleAppendRecovery();
        else if (this.bytes > this.opts.ceilingBytes) this.trimThrough(this.ceilingTrim());
      } catch (error) {
        this.opts.log?.(`journal ${this.dir}: could not run append recovery: ${error}`);
      }
    }, Math.max(20, this.rewriteRetryAt - Date.now()));
    this.retryAppend.unref();
  }

  private rewriteFailed(e: unknown): void {
    this.rewriteRetryAt = Date.now() + (this.opts.rewriteRetryMs ?? 0);
    if (this.rewriteFailing) return;
    this.rewriteFailing = true;
    this.opts.log?.(`journal ${this.dir}: could not rewrite the events file, kept it whole: ${(e as Error)?.message ?? e}`);
  }

  private rewriteRecovered(): void {
    if (!this.rewriteFailing) return;
    this.rewriteFailing = false;
    this.opts.log?.(`journal ${this.dir}: rewriting works again`);
  }

  private closeFd(): void {
    const writer = this.writer;
    if (!writer) return;
    this.writer = null;
    try {
      fsio.closeSync(writer.fd);
    } catch {
      /* already unusable */
    }
  }

  private writeMeta(): void {
    this.assertOpen();
    const owner = this.owner;
    if (owner) owner.replaceSync(this.metaFile, "journal/meta.json", JSON.stringify(this.meta));
    else writeJsonAtomic(this.metaFile, this.meta);
    this.unpublishedName = !owner;
    this.checkpointDirty = true;
  }

  private sealData(): void {
    if (this.appendFailure) throw this.appendFailure.error;
    if (this.writer && this.unsyncedFiles.has(this.writer.file)) this.syncData(this.writer.file, this.writer.fd);
    for (const file of this.unsyncedFiles) this.syncClosedFile(file);
  }

  private cursorsForClose(now: number): AckPositions {
    this.lowestAck(now); // Discard expired leases before publishing the checkpoint.
    const fence = this.meta.retentionFenceUntil ?? 0;
    if (fence <= now) return this.acks;
    return {
      ...this.acks,
      [LEGACY_RECOVERY_LEASE]: { seq: this.trimmedThrough, at: fence - this.opts.ackRetentionMs },
    };
  }

  private metadataForClose(): MetaFile {
    return {
      ...this.meta,
      acks: this.cursorsForClose(Date.now()),
      sealedInodes: { primary: replayInode(this.eventsFile), fallback: replayInode(this.fallbackFile) },
    };
  }

  /** An inherited legacy journal owes every replay inode and its metadata name a barrier. */
  async closeDurably(persistence: Persistence): Promise<boolean> {
    if (!this.needsSeal) return this.close();
    if (this.syncTask || this.maintenanceTask) throw new Error("drain journal barriers before closing");
    this.closed = true;
    clearTimeout(this.retryAppend);
    clearTimeout(this.ackTimer);
    try {
      this.assertOwner();
      if (this.appendFailure) throw this.appendFailure.error;
      const active = this.writer?.file;
      const dirty = [...this.unsyncedFiles];
      const files = active && this.unsyncedFiles.has(active) ? [active, ...dirty.filter((file) => file !== active)] : dirty;
      for (const file of files) {
        const handle = await fs.promises.open(file, "r+");
        try {
          await persistence.syncOpenFile(handle.fd, this.inheritedSeal ? "journal inherited replay" : "journal/events.jsonl");
        } finally {
          await handle.close();
        }
      }
      await persistence.replaceStream(this.metaFile, this.inheritedSeal ? "journal inherited metadata" : "journal/meta.json", [JSON.stringify(this.metadataForClose())]);
      this.unsyncedFiles.clear();
      this.unpublishedName = false;
      this.outputReclaimSafe = true;
      return true;
    } catch (error) {
      this.opts.log?.(`journal ${this.dir}: could not seal replay: ${(error as Error).message}`);
      return false;
    } finally {
      this.closeFd();
    }
  }

  /** Returns whether this journal can be reopened under its current epoch after clean exit. */
  close(): boolean {
    if (this.syncTask || this.maintenanceTask) throw new Error("drain journal barriers before closing");
    if (this.closed) return false;
    this.closed = true;
    clearTimeout(this.retryAppend);
    clearTimeout(this.ackTimer);
    try {
      this.assertOwner();
      if (!this.checkpointDirty && !this.appendFailure && !this.unsyncedFiles.size && !this.unpublishedName) return true;
      this.sealData();
      writeJsonAtomic(this.metaFile, this.metadataForClose());
      this.unpublishedName = true;
      this.syncNames();
      this.outputReclaimSafe = true;
      return true;
    } catch (error) {
      this.opts.log?.(`journal ${this.dir}: could not seal the journal for clean restart: ${(error as Error).message}`);
      return false;
    } finally {
      this.closeFd();
    }
  }

  /** Recovery failed elsewhere. Release handles without writing a clean checkpoint. */
  abandon(): void {
    if (this.syncTask || this.maintenanceTask) throw new Error("drain journal barriers before closing");
    this.closed = true;
    clearTimeout(this.retryAppend);
    clearTimeout(this.ackTimer);
    this.closeFd();
  }

  /** Deletes the journal's files (thread deleted). */
  destroy(): void {
    this.assertOpen();
    this.abandon();
    fs.rmSync(this.dir, { recursive: true, force: true });
  }

  private get owner(): Persistence | undefined {
    return this.opts.owner ?? this.opts.persistence;
  }

  private assertOwner(): void {
    this.owner?.assertWritable(`journal ${this.dir}`);
  }

  private assertOpen(): void {
    if (this.closed) throw new Error(`journal ${this.dir} is closed`);
    this.assertOwner();
  }
}

interface PreRead {
  /** The primary file's identity when it was read (null: there was none). */
  stamp: string | null;
  primary: Buffer | undefined;
}

/** Reads the primary replay file asynchronously; undefined if it changed during the read. */
async function readStable(file: string): Promise<PreRead | undefined> {
  const stampOf = (stat: fs.BigIntStats) => `${stat.dev}/${stat.ino}/${stat.size}/${stat.mtimeNs}/${stat.ctimeNs}`;
  let before: fs.BigIntStats;
  try { before = await fs.promises.lstat(file, { bigint: true }); }
  catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return { stamp: null, primary: undefined };
    throw error;
  }
  if (!before.isFile()) return undefined;
  const primary = await fs.promises.readFile(file);
  const after = await fs.promises.lstat(file, { bigint: true });
  if (BigInt(primary.length) !== before.size || stampOf(after) !== stampOf(before)) return undefined;
  return { stamp: stampOf(before), primary };
}

function replayInode(file: string): string | null {
  const stat = fs.lstatSync(file, { throwIfNoEntry: false, bigint: true });
  if (!stat) return null;
  if (!stat.isFile()) throw new RecoveryError(file, "journal seal requires a regular file");
  return `${stat.dev}/${stat.ino}/${stat.size}/${stat.mtimeNs}/${stat.ctimeNs}`;
}

function stampSize(stamp: string): number {
  return Number(stamp.split("/")[2]);
}

function validMeta(meta: MetaFile): boolean {
  return recoveryObject(meta) && natural(meta.epoch) && meta.epoch !== 0 && natural(meta.headSeq)
    && natural(meta.trimmedThrough) && meta.trimmedThrough <= meta.headSeq && typeof meta.complete === "boolean"
    && (meta.retentionFenceUntil === undefined || natural(meta.retentionFenceUntil))
    && (meta.replayAfterGap === undefined || (natural(meta.replayAfterGap) && meta.replayAfterGap <= meta.headSeq));
}

function validSeal(value: unknown): boolean {
  return recoveryObject(value) && [value.primary, value.fallback].every((identity) => identity === null || typeof identity === "string");
}

function validRequestCheckpoint(id: string, value: unknown, head: number): value is CheckedRequestCheckpoint {
  if (!recoveryObject(value) || !natural(value.seq) || value.seq === 0 || value.seq > head || !recoveryObject(value.item)
    || typeof value.checksum !== "string" || !/^[a-f0-9]{64}$/.test(value.checksum)) return false;
  const { item } = value;
  if (item.kind !== "request" || item.id !== id || typeof item.turnId !== "string"
    || typeof item.requestId !== "string" || typeof item.requestKind !== "string"
    || (item.state !== "pending" && item.state !== "submitted")
    || (item.requestKind === "question" && !Array.isArray(item.questions))) return false;
  try { return value.checksum === requestCheckpointChecksum(value as unknown as RequestCheckpoint); }
  catch { return false; }
}

function validOutputReference(value: unknown): value is OutputReference {
  return recoveryObject(value) && typeof value.version === "string" && value.version.length <= 128 && natural(value.bytes);
}
