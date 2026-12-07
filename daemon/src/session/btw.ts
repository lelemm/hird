// The broker never journals side inputs, outputs, errors, identifiers or owner tokens.
import { timingSafeEqual } from "node:crypto";
import type { BtwAccess, BtwSnapshot, BtwStartParams } from "../protocol/generated/types.js";
import { SideChatRefused, type SideChatSession } from "../providers/types.js";
import { RpcError } from "../protocol/rpc.js";

type Entry = BtwSnapshot["entries"][number];
type State = "idle" | "running" | "stopped" | "error" | "promoting";
export interface BtwOrigin {
  id: string;
  cutoff: string;
  model: string | null;
}
interface Chat {
  origin: BtwOrigin;
  owner: string;
  id: string;
  entries: Entry[];
  state: State;
  error?: string;
  controller?: AbortController;
  adapter?: SideChatSession;
  touched: number;
  closing: boolean;
  open: () => Promise<SideChatSession>;
  failedPromotion?: boolean;
  answerLimit?: boolean;
}
const WAIT_MS = 30 * 60 * 1000;
const TURN_MS = 3 * 60 * 1000;
const MAX_CHAT = 4;
const MAX_BYTES = 120 * 1024;
const MAX_PROMPT = 8 * 1024;
const MAX_EXCHANGES = 40;
const token = /^[a-zA-Z0-9_-]{22,128}$/;
const bytes = (value: unknown) => Buffer.byteLength(JSON.stringify(value));
const sameOwner = (a: string, b: string) => a.length === b.length && timingSafeEqual(Buffer.from(a), Buffer.from(b));

export class BtwBroker {
  private readonly chats = new Map<string, Chat>();
  private readonly sweep: NodeJS.Timeout;
  constructor() {
    this.sweep = setInterval(() => {
      for (const chat of this.chats.values()) {
        if (!chat.controller && chat.state !== "promoting" && Date.now() - chat.touched > WAIT_MS) this.drop(chat);
      }
    }, 60_000);
    this.sweep.unref();
  }

  dispose(): void {
    clearInterval(this.sweep);
    for (const chat of this.chats.values()) this.drop(chat);
  }

  check(p: BtwAccess): void {
    if (typeof p.owner !== "string" || typeof p.btwId !== "string" || !token.test(p.owner) || !token.test(p.btwId)) {
      throw new RpcError("invalid_params", "A BTW requires a valid private window token and id.");
    }
  }

  private chat(p: BtwAccess): Chat {
    this.check(p);
    const chat = this.chats.get(p.btwId);
    if (!chat || !sameOwner(chat.owner, p.owner)) {
      throw new RpcError("thread_not_found", "This BTW is unavailable. Nothing was saved.");
    }
    chat.touched = Date.now();
    return chat;
  }

  private snapshot(chat: Chat): BtwSnapshot {
    return {
      btwId: chat.id, threadId: chat.origin.id, cutoff: chat.origin.cutoff,
      ...(chat.origin.model ? { model: chat.origin.model } : {}),
      state: chat.state, entries: chat.entries.map(e => ({ ...e })),
      ...(chat.error ? { error: chat.error } : {}),
    };
  }

  start(p: BtwStartParams, origin: BtwOrigin, open: Chat["open"]): BtwSnapshot {
    this.check(p);
    const previous = this.chats.get(p.btwId);
    if (previous) {
      if (!sameOwner(previous.owner, p.owner) || previous.origin.id !== origin.id) {
        throw new RpcError("invalid_params", "BTW id already in use.");
      }
      return this.snapshot(previous);
    }
    if (this.chats.size >= MAX_CHAT) throw new RpcError("limit_exceeded", "Close another BTW on this target first.");
    const chat: Chat = { id: p.btwId, owner: p.owner, origin, entries: [], touched: Date.now(), closing: false, state: "idle", open };
    this.sendInto(chat, p.text);
    this.chats.set(chat.id, chat);
    return this.snapshot(chat);
  }

  get(p: BtwAccess): BtwSnapshot { return this.snapshot(this.chat(p)); }

  send(p: BtwAccess, text: string): BtwSnapshot {
    const chat = this.chat(p);
    this.sendInto(chat, text);
    return this.snapshot(chat);
  }

  private sendInto(chat: Chat, text: string): void {
    if (typeof text !== "string" || !text.trim() || bytes(text) > MAX_PROMPT || /^\s*[!/]/.test(text)) {
      throw new RpcError("invalid_params", "Enter a text question up to 8 KiB; commands are not available in BTW.");
    }
    if (chat.controller || chat.state === "promoting" || chat.failedPromotion || chat.answerLimit) {
      throw new RpcError("turn_in_progress", "The BTW is busy, full, or its promotion outcome is unknown.");
    }
    const prompt: Entry = { role: "user", text };
    if (chat.entries.length >= 2 * MAX_EXCHANGES || bytes([...chat.entries, prompt]) > MAX_BYTES - MAX_PROMPT) {
      throw new RpcError("invalid_params", "This BTW reached its memory limit. Promote it or open another.");
    }
    const controller = new AbortController();
    chat.error = undefined;
    chat.controller = controller;
    chat.state = "running";
    chat.entries.push(prompt);
    const signal = AbortSignal.any([controller.signal, AbortSignal.timeout(TURN_MS)]);
    void Promise.resolve().then(async () => {
      if (!chat.adapter) chat.adapter = await chat.open();
      if (signal.aborted || chat.closing) throw signal.reason ?? new Error("Side chat closed");
      const answer = await chat.adapter.ask(text, signal);
      if (signal.aborted || chat.closing) throw signal.reason ?? new Error("Side chat closed");
      if (typeof answer !== "string" || !answer.trim()) throw new Error("Empty side answer");
      const reply: Entry = { role: "agent", text: answer };
      if (bytes([...chat.entries, reply]) > MAX_BYTES) {
        // The adapter may have seen an answer that HIRD cannot retain in full. Do not
        // diverge from the visible conversation: require a new BTW for more questions.
        chat.answerLimit = true;
        throw new Error("Oversize side answer");
      }
      chat.entries.push(reply);
      chat.state = "idle";
    }).catch((error: unknown) => {
      chat.state = controller.signal.aborted ? "stopped" : "error";
      // Do not echo tool output, source paths, or the user's text in errors.
      if (chat.state === "error") chat.error = chat.answerLimit ? "The answer exceeded the BTW memory limit." :
        signal.aborted ? "The side question timed out." : error instanceof SideChatRefused ? error.message : "The harness could not answer this side question.";
    }).finally(() => {
      chat.controller = undefined;
      if (!chat.closing) chat.touched = Date.now();
      else this.closeAdapter(chat);
    });
  }

  interrupt(p: BtwAccess): BtwSnapshot {
    const chat = this.chat(p);
    chat.controller?.abort();
    return this.snapshot(chat);
  }

  close(p: BtwAccess): void {
    const chat = this.chat(p);
    if (chat.state === "promoting") throw new RpcError("turn_in_progress", "Wait for the promotion outcome.");
    this.drop(chat);
  }

  private closeAdapter(chat: Chat): void {
    const adapter = chat.adapter;
    chat.adapter = undefined;
    if (adapter) void Promise.resolve().then(() => adapter.close()).catch(() => {});
  }

  private drop(chat: Chat): void {
    this.chats.delete(chat.id);
    chat.closing = true;
    chat.entries.length = 0;
    chat.controller?.abort();
    if (!chat.controller) this.closeAdapter(chat);
  }

  async promote<T>(p: BtwAccess, run: (origin: BtwOrigin, entries: readonly Entry[]) => Promise<T>): Promise<T> {
    const chat = this.chat(p);
    if (chat.controller || chat.state === "promoting" || chat.failedPromotion) {
      throw new RpcError("turn_in_progress", "Wait until the BTW is idle or review its previous promotion outcome.");
    }
    if (!chat.entries.length) throw new RpcError("invalid_params", "Nothing to promote.");
    chat.state = "promoting";
    try {
      const out = await run(chat.origin, chat.entries.map(entry => ({ ...entry })));
      this.drop(chat);
      return out;
    } catch (error) {
      chat.state = "error";
      chat.error = "Promotion failed; no automatic retry.";
      if (error instanceof RpcError && error.code === "outcome_unknown") {
        chat.failedPromotion = true;
        chat.error = "Promotion outcome unknown. Check your thread list; it will not be retried.";
      }
      throw error;
    }
  }
}
