// `hirdd mcp`: the stdio MCP server a harness launches for one thread
// (docs/10-agent-mesh.md#attaching-the-mcp-server).
//
// It speaks MCP on standard I/O and forwards every tool call to the serving `hirdd` over its
// user-only Unix socket, with the thread's attachment ticket from `HIRD_MCP_TICKET`. It holds
// no state of its own: the MCP session survives a daemon restart, and a call made while the
// daemon is away reconnects (starting the daemon, as `hirdd connect` does, if none serves).
//
// Never logs to standard output (that is the MCP channel).

import { randomUUID } from "node:crypto";
import { setTimeout as delay } from "node:timers/promises";
import type * as net from "node:net";
import { spawn } from "node:child_process";
import type { MeshToolCall, MeshToolResult } from "../providers/types.js";
import { connectDaemonSocket } from "../session/server.js";
import { BRIDGE_MAGIC } from "./link.js";
import { recordQuestionReceipt, type QuestionReceipt } from "./question-receipt.js";
import { serveStdioMcp } from "./stdio-mcp.js";
import { HUMAN_CONFIRMATION_TOOLS, SERVER_INSTRUCTIONS, SERVER_NAME, TOOLS, TOOL_TIMEOUT_SECS, meshTools, PROJECT_ICON_FEATURE_QUERY, AGENT_CALL_FEATURE_QUERY } from "./tools.js";
import { ASK_USER_QUESTIONS, QUESTION_INSTRUCTIONS, QUESTION_SERVER_NAME, QUESTION_TOOL } from "./user-questions.js";

interface Pending {
  socket: net.Socket;
  finish: (result: MeshToolResult | null) => void;
}

// Only queries that are safe to repeat after the daemon socket drops.
const RETRYABLE = new Set(["whoami", "list_targets", "list_models", "list_threads", "find_thread", "search_threads", "read_thread"]);
const BRIDGE_CALL_MS = (TOOL_TIMEOUT_SECS - 5) * 1000;

function failed(text: string): MeshToolResult {
  return { text, isError: true };
}

class DaemonLink {
  private socket: net.Socket | null = null;
  private connecting: Promise<net.Socket> | null = null;
  private nextId = 1;
  private pending = new Map<number, Pending>();

  constructor(
    private readonly socketPath: string,
    private readonly ticket: string,
    private readonly startDaemon: (() => void) | null,
    private readonly home: string | undefined,
  ) {}

  private async open(): Promise<net.Socket> {
    let s = await connectDaemonSocket(this.socketPath);
    if (!s && this.startDaemon) {
      this.startDaemon();
      const deadline = performance.now() + 15_000;
      while (!s && performance.now() < deadline) {
        await new Promise((r) => setTimeout(r, 100));
        s = await connectDaemonSocket(this.socketPath);
      }
    }
    if (!s) throw new Error("hirdd is not running on this machine, so the hird tools are unavailable right now");
    s.setEncoding("utf8");
    s.write(BRIDGE_MAGIC);
    s.write(`${JSON.stringify({ t: "hello", ticket: this.ticket, questionReceipts: true })}\n`);
    let buf = "";
    s.on("data", (chunk: string) => {
      buf += chunk;
      let nl: number;
      while ((nl = buf.indexOf("\n")) >= 0) {
        this.onLine(s, buf.slice(0, nl));
        buf = buf.slice(nl + 1);
      }
    });
    s.on("close", () => {
      if (this.socket === s) this.socket = null;
      for (const p of this.pending.values()) if (p.socket === s) p.finish(null);
    });
    s.on("error", () => {});
    this.socket = s;
    return s;
  }

  private ensure(): Promise<net.Socket> {
    if (this.socket?.writable && !this.socket.destroyed) return Promise.resolve(this.socket);
    if (!this.connecting) this.connecting = this.open().finally(() => (this.connecting = null));
    return this.connecting;
  }

  private onLine(s: net.Socket, line: string): void {
    try {
      const m = JSON.parse(line) as {
        t?: string; id?: number; text?: string; isError?: boolean; image?: MeshToolResult["image"]; caption?: string; questionReceipt?: QuestionReceipt;
      };
      if (m.t === "result" && typeof m.id === "number") {
        const p = this.pending.get(m.id);
        if (p?.socket === s) {
          const id = m.id;
          const receipt = m.questionReceipt;
          const questionHandoff = receipt ? { acknowledge: () => {
            // The daemon can recover this receipt even if the link closes
            // after the bridge writes the reply to the harness.
            if (this.home) {
              try { recordQuestionReceipt(this.home, receipt); }
              catch (error) { process.stderr.write(`hirdd mcp: could not save question receipt: ${(error as Error).message}\n`); }
            }
            if (!s.destroyed) s.write(`${JSON.stringify({ t: "questionAck", id })}\n`);
          } } : undefined;
          p.finish({ text: String(m.text ?? ""), isError: !!m.isError, image: m.image, ...(typeof m.caption === "string" ? { caption: m.caption } : {}), questionHandoff });
        }
      }
    } catch {
      s.destroy();
    }
  }

  async call(call: MeshToolCall): Promise<MeshToolResult> {
    if (call.tool === ASK_USER_QUESTIONS) return this.ask(call);
    const retryable = RETRYABLE.has(call.tool);
    const deadline = performance.now() + BRIDGE_CALL_MS;
    for (let attempt = 0; attempt < 2; attempt++) {
      if (call.signal?.aborted) return failed("The hird tool call was cancelled.");
      const s = await this.waitForSocket(deadline, call.signal);
      if (call.signal?.aborted) return failed("The hird tool call was cancelled.");
      const remaining = deadline - performance.now();
      if (!s || remaining <= 0) return failed("Connecting to hirdd exceeded the tool deadline.");
      if (s.destroyed || !s.writable) continue;
      // Mutations can wait for a person, but are never retried/replayed on disconnect.
      const timeout = HUMAN_CONFIRMATION_TOOLS.has(call.tool) ? null : retryable ? Math.min(32_000, remaining) : remaining;
      const result = await this.send(s, call, timeout, retryable);
      if (result) return result;
      if (!retryable) {
        return failed("The connection to hirdd closed during this call; its outcome is unknown. Check before repeating it.");
      }
    }
    return failed("The connection to hirdd closed before it could answer. Try again once hirdd is available.");
  }

  private async ask(call: MeshToolCall): Promise<MeshToolResult> {
    const question = { id: `mq-${randomUUID()}`, resume: false };
    const until = () => performance.now() + BRIDGE_CALL_MS;
    const first = await this.waitForSocket(until(), call.signal);
    if (call.signal?.aborted) return failed("cancelled");
    if (!first || first.destroyed) return failed("Could not connect to hirdd to ask the user.");
    const initial = await this.send(first, { ...call, question }, null, false);
    if (initial) return initial;

    // The original could already be on disk. On a new connection only reattach to that
    // request. No deadline while a question is open, and no new request after a disconnect.
    question.resume = true;
    while (!call.signal?.aborted) {
      const socket = await this.waitForSocket(until(), call.signal).catch(() => null);
      if (call.signal?.aborted) break;
      if (socket && !socket.destroyed) {
        const result = await this.send(socket, { ...call, args: {}, question }, null, false);
        if (result) return result;
      }
      await delay(1000, undefined, { signal: call.signal }).catch(() => {});
    }
    return failed("cancelled");
  }

  private waitForSocket(deadline: number, signal?: AbortSignal): Promise<net.Socket | null> {
    return new Promise((resolve, reject) => {
      const cleanup = () => {
        clearTimeout(timer);
        signal?.removeEventListener("abort", expired);
      };
      const expired = () => {
        cleanup();
        resolve(null);
      };
      const timer = setTimeout(expired, Math.max(0, deadline - performance.now()));
      signal?.addEventListener("abort", expired, { once: true });
      void this.ensure().then(
        (socket) => { cleanup(); resolve(socket); },
        (error) => { cleanup(); reject(error); },
      );
    });
  }

  private send(s: net.Socket, call: MeshToolCall, timeoutMs: number | null, retryable: boolean): Promise<MeshToolResult | null> {
    return new Promise((resolve) => {
      const id = this.nextId++;
      const finish = (result: MeshToolResult | null) => {
        this.pending.delete(id);
        clearTimeout(timer);
        call.signal?.removeEventListener("abort", onAbort);
        resolve(result);
      };
      const cancel = () => {
        if (!s.destroyed) s.write(`${JSON.stringify({ t: "cancel", id })}\n`);
      };
      const onAbort = () => {
        cancel();
        finish(failed(call.question ? "cancelled" : "The hird tool call was cancelled."));
      };
      const timer = timeoutMs === null ? undefined : setTimeout(() => {
        cancel();
        finish(failed(retryable
          ? "hirdd did not answer this query in time."
          : "hirdd did not answer this call in time; its outcome is unknown. Check before repeating it."));
        // Retire a silent link once it has no other calls that could still finish.
        if (![...this.pending.values()].some((p) => p.socket === s)) s.destroy();
      }, timeoutMs);
      this.pending.set(id, { socket: s, finish });
      call.signal?.addEventListener("abort", onAbort, { once: true });
      s.write(`${JSON.stringify({ t: "call", id, tool: call.tool, args: call.args, meta: call.meta ?? null, question: call.question })}\n`);
    });
  }
}

export async function runBridge(env: NodeJS.ProcessEnv, selfArgs: string[]): Promise<void> {
  const ticket = env.HIRD_MCP_TICKET;
  const socketPath = env.HIRD_SOCKET;
  if (!ticket || !socketPath) {
    process.stderr.write("hirdd mcp: HIRD_MCP_TICKET and HIRD_SOCKET must be set (hirdd sets them when it attaches this server)\n");
    process.exit(2);
  }
  // The daemon's own entry: this process may be the small bridge bundle, which cannot serve.
  const daemonArgs = env.HIRD_DAEMON_ENTRY ? [env.HIRD_DAEMON_ENTRY] : selfArgs;
  const startDaemon = () => {
    const daemonEnv = { ...env };
    // Claude launches the bridge with its own session markers and messaging credential.
    // hirdd is a separate process for all threads, even if this bridge starts it.
    for (const key of [
      "HIRD_MCP_TICKET", "HIRD_MCP_QUESTIONS", "CLAUDECODE", "CLAUDE_AGENT_SDK_VERSION", "CLAUDE_PROJECT_DIR",
      "CLAUDE_CODE_ENTRYPOINT", "CLAUDE_CODE_SESSION_ID", "CLAUDE_CODE_CHILD_SESSION",
      "CLAUDE_CODE_LAUNCHED_BY_SESSION_IDS", "CLAUDE_CODE_CHILD_NOTES_DIR",
      "CLAUDE_CODE_MESSAGING_SOCKET", "CLAUDE_CODE_MESSAGING_TOKEN",
    ]) delete daemonEnv[key];
    const child = spawn(process.execPath, [...process.execArgv, ...daemonArgs, "serve"], { detached: true, windowsHide: true, stdio: "ignore", env: daemonEnv });
    child.on("error", (error) => process.stderr.write(`hirdd mcp: ${error.message}\n`));
    child.unref();
  };
  const link = new DaemonLink(socketPath, ticket, startDaemon, env.HIRD_HOME);
  const questions = env.HIRD_MCP_QUESTIONS === "1";
  serveStdioMcp({
    input: process.stdin,
    output: process.stdout,
    name: questions ? QUESTION_SERVER_NAME : SERVER_NAME,
    version: "1",
    instructions: questions ? QUESTION_INSTRUCTIONS : SERVER_INSTRUCTIONS,
    tools: questions ? [QUESTION_TOOL] : TOOLS,
    ...(!questions ? { listTools: async () => {
      const status = await link.call({ tool: PROJECT_ICON_FEATURE_QUERY, args: {}, meta: null, signal: AbortSignal.timeout(1000) }).catch(() => null);
      const call = await link.call({ tool: AGENT_CALL_FEATURE_QUERY, args: {}, meta: null, signal: AbortSignal.timeout(2000) }).catch(() => null);
      return meshTools(status?.text === "yes" && !status.isError, call?.text === "yes" && !call.isError);
    }} : {}),
    call: (call) => link.call(call),
    onClose: () => process.exit(0),
  });
}
