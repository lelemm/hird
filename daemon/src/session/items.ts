// Applying events to items, and bounding item size.

import type { DeltaField, Item, ThreadEvent, TimelinePrompt } from "../protocol/generated/types.js";

/** Bound on a tool call's output kept inline; the rest is read on demand. */
export const OUTPUT_HEAD_BYTES = 16 * 1024;

export function applyDelta(item: Item, field: DeltaField, delta: string): void {
  const it = item as unknown as Record<string, unknown>;
  switch (field) {
    case "text":
      it.text = `${typeof it.text === "string" ? it.text : ""}${delta}`;
      return;
    case "reasoning":
      it.reasoning = `${typeof it.reasoning === "string" ? it.reasoning : ""}${delta}`;
      return;
    case "output":
      it.output = `${typeof it.output === "string" ? it.output : ""}${delta}`;
      return;
    default:
      // An unknown field: nothing this build can append to (forward compatibility).
      return;
  }
}

/** The item id an event concerns, if any. */
export function eventItemId(event: ThreadEvent): string | null {
  const e = event as unknown as Record<string, unknown>;
  if (e.item && typeof (e.item as Item).id === "string") return (e.item as Item).id;
  if (typeof e.itemId === "string") return e.itemId;
  return null;
}

/** Cuts a UTF-8 string to at most `max` bytes, on a character boundary. */
export function utf8Head(text: string, max: number): string {
  if (max <= 0) return "";
  // Every UTF-16 code unit needs at least one UTF-8 byte. Include one
  // extra unit so an astral character at the cut is encoded as a pair.
  // Don't allocate an encoded copy of a potentially enormous tool result.
  if (text.length <= max && Buffer.byteLength(text, "utf8") <= max) return text;
  const buf = Buffer.from(text.slice(0, max + 1), "utf8");
  let end = max;
  while (end > 0 && (buf[end]! & 0xc0) === 0x80) end--;
  return buf.subarray(0, end).toString("utf8");
}

export function clone<T>(value: T): T {
  return structuredClone(value);
}

type Notice = Extract<Item, { kind: "notice" }>;

/** Native hook feedback is redundant only when its full diagnostic was already recorded. */
export function coversHookFeedback(item: Item, hasNotice: (id: string) => boolean): boolean {
  if (item.kind !== "notice") return false;
  const references = (item.details as { hookFeedbackFor?: unknown } | undefined)?.hookFeedbackFor;
  return Array.isArray(references) && references.length > 0
    && references.every((id) => typeof id === "string" && hasNotice(id));
}

export function hookCount(item: Item): number {
  if (item.kind !== "notice") return 0;
  const count = (item.details as { hookCount?: unknown } | undefined)?.hookCount;
  return typeof count === "number" && Number.isSafeInteger(count) && count > 0 ? count : 0;
}

/** Apply a fresh occurrence to the last durable count before publishing the replacement. */
export function incrementHookCount(item: Notice, previous: Item | undefined): void {
  if (!previous) return;
  const count = hookCount(previous) + 1;
  item.text = `${item.text} · ×${count}`;
  item.details = { ...item.details as object, hookCount: count };
}

/** Where a wake schedule belongs in the calling turn, if recorded at acceptance. */
export function wakeScheduleAnchor(item: Item): { afterItemId?: string } | undefined {
  if (item.kind !== "notice") return;
  const detail = item.details as { type?: string; anchor?: { afterItemId?: string } } | undefined;
  return detail?.type === "wakeSchedule" ? detail.anchor : undefined;
}

/** Ordered items of a thread, updated by events. */
export class Projection {
  private order: string[] = [];
  private byId = new Map<string, Item>();
  private offsets = new Map<string, number>();
  private prompts = new Map<string, TimelinePrompt>();
  private firstPromptItem?: string;

  apply(event: ThreadEvent): void {
    const e = event as unknown as Record<string, unknown>;
    switch (event.type) {
      case "itemStarted":
      case "itemUpdated":
      case "itemCompleted":
        this.upsert(clone((e.item as Item)));
        return;
      case "itemDelta": {
        const item = this.byId.get(e.itemId as string);
        if (item) applyDelta(item, e.field as DeltaField, e.delta as string);
        return;
      }
      case "requestChanged": {
        const item = this.byId.get(e.itemId as string) as Record<string, unknown> | undefined;
        if (item) {
          item.state = e.state;
          if (e.dismissible !== undefined) item.dismissible = e.dismissible;
          else if (e.state !== "pending") delete item.dismissible;
          if (e.dismissStopsTurn !== undefined) item.dismissStopsTurn = e.dismissStopsTurn;
          else if (e.state !== "pending") delete item.dismissStopsTurn;
          if (e.resolution !== undefined) item.resolution = e.resolution;
          else delete item.resolution;
          // A request that can no longer be answered is finished; its `state` says how.
          if (e.state === "resolved" || e.state === "dismissed" || e.state === "expired" || e.state === "unknown") item.status = "completed";
        }
        return;
      }
      default:
        return;
    }
  }

  upsert(item: Item, afterItemId?: string): void {
    if (!this.byId.has(item.id)) {
      const index = this.insertionIndex(item, afterItemId);
      if (index === this.order.length) {
        this.offsets.set(item.id, index);
        this.order.push(item.id);
      } else {
        this.order.splice(index, 0, item.id);
        for (let i = index; i < this.order.length; i++) this.offsets.set(this.order[i]!, i);
      }
    }
    this.byId.set(item.id, item);
    if (item.kind === "userMessage" || item.kind === "meshReceived") {
      this.firstPromptItem ??= item.id;
      const prompt = timelinePrompt(item);
      if (prompt) this.prompts.set(item.id, prompt);
      else this.prompts.delete(item.id);
    }
  }

  private insertionIndex(item: Item, afterItemId?: string): number {
    const end = this.order.length;
    if (item.kind !== "notice") return end;
    const anchor = wakeScheduleAnchor(item);
    const after = afterItemId ?? anchor?.afterItemId;
    if (after !== undefined) {
      const index = this.offsets.get(after);
      return index !== undefined && this.byId.get(after)?.turnId === item.turnId ? index + 1 : end;
    }
    if (!anchor) return end;
    const start = this.order.findIndex(id => this.byId.get(id)?.turnId === item.turnId);
    return start < 0 ? end : start;
  }

  has(id: string): boolean {
    return this.byId.has(id);
  }

  get(id: string): Item | undefined {
    return this.byId.get(id);
  }

  /** Iterate backward from the live end or immediately before an item. */
  *historyBefore(before?: string): IterableIterator<Item> {
    const end = before === undefined ? this.order.length : this.offsets.get(before);
    if (end === undefined) throw new Error("history anchor missing");
    for (let i = end - 1; i >= 0; i--) yield this.byId.get(this.order[i]!)!;
  }

  get length(): number { return this.order.length; }

  offset(id: string): number | undefined { return this.offsets.get(id); }

  /** Beginning of the contiguous turn containing this item. */
  turnStart(offset: number): number {
    const turn = this.byId.get(this.order[offset]!)?.turnId;
    while (offset > 0 && this.byId.get(this.order[offset - 1]!)?.turnId === turn) offset--;
    return offset;
  }

  *historyFrom(start: number): IterableIterator<Item> {
    for (let i = start; i < this.order.length; i++) yield this.byId.get(this.order[i]!)!;
  }

  timeline(spawned: boolean): TimelinePrompt[] {
    const first = spawned && this.firstPromptItem ? this.get(this.firstPromptItem) : undefined;
    return first?.kind === "meshReceived"
      ? [promptTitle(first, first.message.text), ...this.prompts.values()]
      : [...this.prompts.values()];
  }

  /** Items oldest first, cloned. */
  snapshot(): Item[] {
    return this.order.map((id) => clone(this.byId.get(id)!));
  }

  items(): Item[] {
    return this.order.map((id) => this.byId.get(id)!);
  }
}

function timelinePrompt(item: Item): TimelinePrompt | null {
  if (item.kind !== "userMessage") return null;
  const parts = item.parts;
  const typed = parts.flatMap((part) => part.type === "text" && part.role !== "context" ? [part.text] : []).find((text) => text.trim());
  if (!typed && !parts.some((p) => p.type === "image" || p.type === "file") && parts.some((p) => p.type === "text" && p.role === "context")) return null;
  return promptTitle(item, typed ?? "Attachments");
}

function promptTitle(item: Item, text: string): TimelinePrompt {
  const line = (text.split(/\r?\n/).map((line) => line.trim()).find(Boolean) ?? "").replace(/^#+/, "").trim().replace(/\s+/g, " ");
  const chars = Array.from(line);
  return { itemId: item.id, title: chars.length > 80 ? chars.slice(0, 79).join("") + "…" : line, at: item.startedAt ?? item.completedAt };
}
