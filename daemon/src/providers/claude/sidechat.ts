// /btw for Claude threads (docs/plan/btw.md): Claude Code's own side question, the
// `side_question` control request, asked of a private snapshot of the source conversation.
//
// The snapshot is a separate Claude Code process opened on the source session with
// `resumeSessionAt` (the last message of one completed turn), `forkSession` and
// `persistSession: false`. No user turn is ever sent to it: its prompt stream stays empty, so
// the only model calls are the side questions. The source's own query is never touched — no
// turn, steer, interrupt or setting — and Stop aborts the one side request, never a query.
//
// The side question runs no tools (Claude Code's `/btw`), and the snapshot has none to run.
// Follow-ups are repeated side questions carrying this session's earlier exchanges, which
// live only in this object.
//
// `askSideQuestion(question, { history, signal })` and `getHooksListing()` are present on a
// running query at runtime (Agent SDK 0.3.329) but are not on the public `Query` type. Both
// are probed here, and a query without them is refused: there is no fallback to a normal turn.
// A history entry is `{ question, response }`; the runtime rejects other shapes.
//
// Hooks: this process is started with user, project and local settings off and
// `disableAllHooks`, which an administrator's managed (policy) hooks survive. A hook that
// cannot be turned off runs its SessionStart when the process starts — before anything can be
// asked of it (seen with a canary hook in a throwaway folder, Claude Code 2.1.332; a side
// question itself ran neither UserPromptSubmit nor Stop). So the policy is read *before* the
// snapshot is started, from Claude Code processes that already run for other reasons (the
// provider's probe, and the source's own query when it is open: `readSideChatPolicy`, two
// control requests that touch no turn), and no snapshot is started unless every reading says
// there is no managed settings tier at all. The snapshot is then checked again before its
// first question. What remains: a managed tier installed between the last reading and the
// start would run its SessionStart hook once, and the session is then refused.
//
// Refusals the user should read are `SideChatRefused` with fixed text: no prompt, answer,
// path, hook command or harness output is ever put in one, or in the log.

import type { Options, SDKUserMessage } from "@anthropic-ai/claude-agent-sdk";
import { SideChatRefused, type SideChatSession } from "../types.js";
import type { ClaudeSdk, SdkQuery } from "./sdk.js";

/** How long a snapshot may take to start and report its hooks. */
const OPEN_TIMEOUT_MS = 60_000;

interface SideExchange {
  question: string;
  response: string;
}

interface HooksListing {
  hooks?: Array<{ disabled?: boolean }>;
  policy?: { policyHookCount?: number };
}

/** A query with the runtime-only methods a side chat needs. */
type SideQuery = Omit<SdkQuery, "getSettings"> & {
  askSideQuestion?(question: string, options?: { history?: SideExchange[]; signal?: AbortSignal }): Promise<{ response: string } | null>;
  getHooksListing?(): Promise<HooksListing>;
  getSettings?(): Promise<{ sources?: Array<{ source?: string }> }>;
};

/**
 * Whether an administrator's settings tier exists for Claude Code here. `clear`: Claude Code
 * said there is none and counts no policy hook. `managed`: there is one (its hooks, and those
 * of the plugins it turns on, cannot be turned off). `unknown`: it could not be told.
 */
export type SideChatPolicy = "clear" | "managed" | "unknown";

export const SIDE_CHAT_MANAGED = "A side chat is not available here: this machine has managed Claude Code settings, whose hooks HIRD cannot turn off.";
export const SIDE_CHAT_UNVERIFIED = "A side chat is not available here: HIRD could not verify that no Claude Code hook would run.";
export const SIDE_CHAT_HOOKS = "A side chat is not available here: Claude Code would run a hook that HIRD cannot turn off.";
export const SIDE_CHAT_UNSUPPORTED = "This Claude Code does not take side questions from HIRD.";

/** Reads the policy from a running query with two control requests; it sends no input. */
export async function readSideChatPolicy(query: SdkQuery, timeoutMs = 15_000): Promise<SideChatPolicy> {
  const q = query as unknown as SideQuery;
  if (typeof q.getHooksListing !== "function" || typeof q.getSettings !== "function") return "unknown";
  let timer: NodeJS.Timeout | undefined;
  try {
    const timeout = new Promise<never>((_, reject) => {
      timer = setTimeout(() => reject(new Error("timeout")), timeoutMs);
    });
    const [listing, settings] = await Promise.race([Promise.all([q.getHooksListing(), q.getSettings()]), timeout]);
    const count = listing?.policy?.policyHookCount;
    const sources = settings?.sources;
    if (typeof count !== "number" || !Array.isArray(sources) || sources.some((s) => typeof s?.source !== "string")) return "unknown";
    return count > 0 || sources.some((s) => s.source === "policySettings") ? "managed" : "clear";
  } catch {
    return "unknown";
  } finally {
    clearTimeout(timer);
  }
}

function refuseUnlessClear(policy: SideChatPolicy): void {
  if (policy === "managed") throw new SideChatRefused(SIDE_CHAT_MANAGED);
  if (policy !== "clear") throw new SideChatRefused(SIDE_CHAT_UNVERIFIED);
}

export interface ClaudeSideChatOptions {
  /** The source conversation. */
  sessionId: string;
  /** The last message of the completed turn the snapshot ends at; null: the whole stored conversation. */
  resumeSessionAt: string | null;
  cwd: string;
  model: string | null;
  executable: string;
  env: NodeJS.ProcessEnv;
  additionalDirectories?: string[];
  /** Every reading of the policy taken before this call (see the header); all must be `clear`. */
  preflight: SideChatPolicy[];
  log(line: string): void;
  openTimeoutMs?: number;
}

/** Whether this SDK's queries can take a guarded side question at all. */
export function sideChatSupported(q: Omit<SdkQuery, "getSettings">): boolean {
  const s = q as unknown as SideQuery;
  return typeof s.askSideQuestion === "function" && typeof s.getHooksListing === "function" && typeof s.getSettings === "function";
}

function abortError(): Error {
  const e = new Error("The side question was stopped");
  e.name = "AbortError";
  return e;
}

/** A prompt stream that never carries a message and ends when the session closes. */
class NoPrompt implements AsyncIterable<SDKUserMessage> {
  private finish: (() => void) | null = null;
  private ended = false;
  end(): void {
    this.ended = true;
    this.finish?.();
  }
  [Symbol.asyncIterator](): AsyncIterator<SDKUserMessage> {
    return {
      next: () => new Promise<IteratorResult<SDKUserMessage>>((resolve) => {
        const done = () => resolve({ value: undefined, done: true });
        if (this.ended) done();
        else this.finish = done;
      }),
    };
  }
}

class ClaudeSideChat implements SideChatSession {
  private readonly history: SideExchange[] = [];
  private inFlight: AbortController | null = null;
  private closed = false;
  private failure: string | null = null;

  constructor(private readonly query: SideQuery, private readonly prompt: NoPrompt, private readonly log: (line: string) => void) {
    void (async () => {
      try {
        for await (const _ of query) void _;
        this.failure ??= "the Claude Code process of this side chat ended";
      } catch {
        // Its error text is the harness's own and is not repeated.
        this.failure ??= "the Claude Code process of this side chat failed";
      }
      this.inFlight?.abort();
    })();
  }

  async ask(text: string, signal: AbortSignal): Promise<string> {
    if (this.closed) throw new Error("this side chat is closed");
    if (this.failure) throw new Error(this.failure);
    if (this.inFlight) throw new Error("this side chat is already answering a question");
    if (signal.aborted) throw abortError();
    const own = new AbortController();
    const stop = () => own.abort();
    signal.addEventListener("abort", stop, { once: true });
    this.inFlight = own;
    try {
      const answer = await this.query.askSideQuestion!(text, { history: this.history.slice(), signal: own.signal });
      // A late answer after Stop or Close is dropped, and is not part of the history.
      if (signal.aborted || this.closed) throw abortError();
      if (this.failure) throw new Error(this.failure);
      if (!answer || typeof answer.response !== "string") throw new Error("Claude Code gave no answer to the side question");
      this.history.push({ question: text, response: answer.response });
      return answer.response;
    } catch (e) {
      if (signal.aborted || this.closed) throw abortError();
      if (this.failure) throw new Error(this.failure);
      throw e;
    } finally {
      signal.removeEventListener("abort", stop);
      if (this.inFlight === own) this.inFlight = null;
    }
  }

  close(): void {
    if (this.closed) return;
    this.closed = true;
    this.inFlight?.abort();
    this.history.length = 0;
    this.prompt.end();
    try {
      this.query.close();
    } catch {
      this.log("a side chat's Claude Code process did not close cleanly");
    }
  }
}

/**
 * Starts the snapshot only when every earlier reading of the policy is `clear`, then checks
 * the snapshot itself before any question is asked. Throws, having closed the process, when
 * the side question is missing, the policy is not clear, or a hook would run.
 */
export async function openClaudeSideChat(sdk: ClaudeSdk, opts: ClaudeSideChatOptions): Promise<SideChatSession> {
  if (opts.preflight.length === 0) throw new SideChatRefused(SIDE_CHAT_UNVERIFIED);
  for (const policy of opts.preflight) refuseUnlessClear(policy);
  const prompt = new NoPrompt();
  const options: Options = {
    cwd: opts.cwd,
    pathToClaudeCodeExecutable: opts.executable,
    env: opts.env,
    ...(opts.model ? { model: opts.model } : {}),
    resume: opts.sessionId,
    forkSession: true,
    ...(opts.resumeSessionAt ? { resumeSessionAt: opts.resumeSessionAt } : {}),
    persistSession: false,
    settingSources: [],
    settings: { disableAllHooks: true },
    strictMcpConfig: true,
    tools: [],
    permissionMode: "dontAsk",
    canUseTool: async () => ({ behavior: "deny", message: "A side chat is read-only and uses no tools." }),
    ...(opts.additionalDirectories?.length ? { additionalDirectories: opts.additionalDirectories } : {}),
    stderr: () => {},
  };
  const query = sdk.query({ prompt, options }) as unknown as SideQuery;
  let timer: NodeJS.Timeout | undefined;
  try {
    if (!sideChatSupported(query as unknown as SdkQuery)) throw new SideChatRefused(SIDE_CHAT_UNSUPPORTED);
    const timeout = new Promise<never>((_, reject) => {
      timer = setTimeout(() => reject(new Error("Claude Code did not start the side chat in time")), opts.openTimeoutMs ?? OPEN_TIMEOUT_MS);
    });
    await Promise.race([query.initializationResult(), timeout]);
    refuseUnlessClear(await Promise.race([readSideChatPolicy(query as unknown as SdkQuery, opts.openTimeoutMs ?? OPEN_TIMEOUT_MS), timeout]));
    const listing = await Promise.race([query.getHooksListing!(), timeout]);
    if (!listing || !Array.isArray(listing.hooks)) throw new SideChatRefused(SIDE_CHAT_UNVERIFIED);
    if (listing.hooks.some((h) => h?.disabled !== true)) throw new SideChatRefused(SIDE_CHAT_HOOKS);
  } catch (e) {
    prompt.end();
    try {
      query.close();
    } catch { /* already gone */ }
    throw e;
  } finally {
    clearTimeout(timer);
  }
  return new ClaudeSideChat(query, prompt, opts.log);
}
