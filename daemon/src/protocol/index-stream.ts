// The thread index on one connection whose client offered `indexPatches` (P619).
//
// - A summary already sent on this connection goes as `thread/patched`: the top-level fields
//   that differ from the revision the client holds, in wire shape.
// - A change of volatile fields only (activity time, preview, git, running commands …) waits
//   up to INDEX_HOLD_MS with the connection's other held changes. Any other change, and every
//   removal, sends what is held first, in the order the changes were made, then itself — so
//   the token the client holds never claims a change it has not received, and requests,
//   state changes and turn endings are never delayed.
//
// Below the dialect: it receives the wire params the dialect produced.

import { NOTIFICATIONS } from "./generated/constants.js";

/** The longest a volatile change waits. */
export const INDEX_HOLD_MS = 300;

/**
 * Fields whose change alone may wait. Every other field is urgent. The hub forwards to its
 * windows with the same list (crates/hird-hub/src/core/index_feed.rs, VOLATILE).
 */
export const VOLATILE: ReadonlySet<string> = new Set([
  "updatedAt", "preview", "git", "branch", "repo", "runningCommands", "artifacts",
  "related", "linkedChildren", "children", "peers", "wake", "model", "modelOff",
]);

type Wire = Record<string, unknown>;
type Send = (method: string, params: unknown) => void;

interface Held { id: string; thread: Wire; token: unknown }

const same = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b);

/** The top-level fields of `next` that differ from `prev`. */
export function diffSummary(prev: Wire, next: Wire): { set: Wire; unset: string[] } {
  const set: Wire = {};
  for (const [k, v] of Object.entries(next)) if (v !== undefined && !same(prev[k], v)) set[k] = v;
  const unset = Object.keys(prev).filter((k) => prev[k] !== undefined && next[k] === undefined);
  return { set, unset };
}

export class IndexStream {
  private readonly sent = new Map<string, { thread: Wire; rev: number }>();
  private held: Held[] = [];
  private lastFlush = Number.NEGATIVE_INFINITY;
  private timer: ReturnType<typeof setTimeout> | null = null;
  private nextRev = 1;

  constructor(private readonly send: Send, private readonly now: () => number = Date.now) {}

  /** Wire `thread/updated` params. */
  updated(params: { thread: Wire; token: unknown }): void {
    const id = String(params.thread.id);
    const prev = this.sent.get(id);
    const urgent = !prev || (() => {
      const { set, unset } = diffSummary(prev.thread, params.thread);
      return [...Object.keys(set), ...unset].some((k) => !VOLATILE.has(k));
    })();
    this.held = this.held.filter((h) => h.id !== id);
    this.held.push({ id, thread: params.thread, token: params.token });
    const wait = this.lastFlush + INDEX_HOLD_MS - this.now();
    if (urgent || wait <= 0) this.flush();
    else if (!this.timer) {
      this.timer = setTimeout(() => this.flush(), wait);
      this.timer.unref?.();
    }
  }

  /** Wire `thread/removed` params. */
  removed(params: { threadId: unknown }): void {
    const id = String(params.threadId);
    this.held = this.held.filter((h) => h.id !== id);
    this.flush();
    this.sent.delete(id);
    this.send(NOTIFICATIONS.THREAD_REMOVED, params);
  }

  /** The client no longer holds a base for `id`: its next change goes as `thread/updated`. */
  forget(id: string): void {
    this.sent.delete(id);
  }

  /** Sends what is held, oldest first. */
  flush(): void {
    if (this.timer) clearTimeout(this.timer);
    this.timer = null;
    const held = this.held;
    this.held = [];
    if (held.length === 0) return;
    this.lastFlush = this.now();
    for (const h of held) this.emit(h);
  }

  close(): void {
    if (this.timer) clearTimeout(this.timer);
    this.timer = null;
    this.held = [];
  }

  private emit(h: Held): void {
    const prev = this.sent.get(h.id);
    const rev = this.nextRev++;
    if (!prev) {
      this.send(NOTIFICATIONS.THREAD_UPDATED, { thread: h.thread, token: h.token, rev });
    } else {
      const { set, unset } = diffSummary(prev.thread, h.thread);
      if (Object.keys(set).length === 0 && unset.length === 0) {
        this.nextRev--;
        return;
      }
      this.send(NOTIFICATIONS.THREAD_PATCHED, {
        threadId: h.id, token: h.token, set, ...(unset.length ? { unset } : {}), base: prev.rev, rev,
      });
    }
    this.sent.set(h.id, { thread: h.thread, rev });
  }
}
