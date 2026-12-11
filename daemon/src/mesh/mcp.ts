// The `hird` MCP server, and the link between the `hirdd mcp` bridge and the daemon
// (docs/10-agent-mesh.md#attaching-the-mcp-server).
//
// One server definition serves every harness:
// - older Claude Code versions use an SDK-hosted server, one instance per thread;
// - current Claude Code and Codex launch `hirdd mcp` per thread. Its tool calls are forwarded
//   to the daemon over its own Unix socket, carrying the thread's attachment ticket.
//
// The bridge link on the socket: the bridge writes the 4-byte magic `YMCP` (never the start of
// a valid HIRD frame: as a length it exceeds the frame limit), then newline-delimited JSON:
//
//   bridge → daemon   {"t":"hello","ticket":"…"}
//                     {"t":"call","id":1,"tool":"send_message","args":{…},"meta":{…}}
//                     {"t":"cancel","id":1}
//   daemon → bridge   {"t":"result","id":1,"text":"…","isError":false}

import type { Socket } from "node:net";
import { McpServer } from "@modelcontextprotocol/sdk/server/mcp.js";
import { CallToolRequestSchema, ListToolsRequestSchema } from "@modelcontextprotocol/sdk/types.js";
import type { MeshToolCall, MeshToolResult } from "../providers/types.js";
import { HUMAN_CONFIRMATION_TOOLS, TOOL_TIMEOUT_SECS, SERVER_INSTRUCTIONS, SERVER_NAME, meshTools, TOOL_NAMES } from "./tools.js";

import { BRIDGE_DISCONNECTED, BRIDGE_MAGIC, readable } from "./link.js";

export { BRIDGE_MAGIC, readable };

export type ToolCaller = (call: MeshToolCall) => Promise<MeshToolResult>;

/** A fresh `hird` MCP server whose tool calls go to `call`. */
export function createMeshServer(call: ToolCaller, version = "1", iconAvailable = () => false, callAvailable: () => Promise<boolean> = async () => false): McpServer {
  const mcp = new McpServer({ name: SERVER_NAME, version }, { instructions: SERVER_INSTRUCTIONS });
  const server = mcp.server;
  server.registerCapabilities({ tools: {} });
  server.setRequestHandler(ListToolsRequestSchema, async () => ({ tools: meshTools(iconAvailable(), await callAvailable().catch(() => false)).map((t) => ({ name: t.name, description: t.description, inputSchema: t.inputSchema })) }));
  server.setRequestHandler(CallToolRequestSchema, async (req, extra) => {
    const name = req.params.name;
    if (!TOOL_NAMES.has(name)) return { content: [{ type: "text" as const, text: `There is no hird tool named ${name}.` }], isError: true };
    const args = (req.params.arguments ?? {}) as Record<string, unknown>;
    const meta = (req.params._meta ?? null) as Record<string, unknown> | null;
    let result: MeshToolResult;
    try {
      // The in-process SDK server has no stdio bridge to apply the ordinary deadline.
      const signal = HUMAN_CONFIRMATION_TOOLS.has(name) ? extra.signal :
        AbortSignal.any([extra.signal, AbortSignal.timeout(TOOL_TIMEOUT_SECS * 1000)]);
      result = await call({ tool: name, args, meta, signal });
    } catch (e) {
      result = { text: readable(e), isError: true };
    }
    return { content: result.image ? [result.image] : [{ type: "text" as const, text: result.text }], ...(result.isError ? { isError: true } : {}) };
  });
  return mcp;
}

// ── Daemon side of the bridge link ─────────────────────────────────────────────────────────

/** Serves one bridge connection: `handle` runs each call as the ticket's thread. */
export function serveBridge(socket: Socket, handle: (ticket: string, call: MeshToolCall) => Promise<MeshToolResult>, log: (l: string) => void): void {
  let ticket: string | null = null;
  let questionReceipts = false;
  let buf = "";
  const inflight = new Map<number, AbortController>();
  const questionAcks = new Map<number, () => void>();
  const write = (o: unknown) => {
    if (!socket.destroyed) socket.write(`${JSON.stringify(o)}\n`);
  };
  socket.setEncoding("utf8");
  socket.on("data", (chunk: string) => {
    buf += chunk;
    if (buf.length > 4 * 1024 * 1024) {
      log("mcp bridge: oversized line; closing");
      socket.destroy();
      return;
    }
    let nl: number;
    while ((nl = buf.indexOf("\n")) >= 0) {
      const line = buf.slice(0, nl);
      buf = buf.slice(nl + 1);
      if (!line.trim()) continue;
      let msg: {
        t?: string; id?: number; ticket?: string; tool?: string; args?: Record<string, unknown>;
        meta?: Record<string, unknown> | null; question?: MeshToolCall["question"]; questionReceipts?: boolean;
      };
      try {
        msg = JSON.parse(line);
      } catch {
        socket.destroy();
        return;
      }
      if (msg.t === "hello" && typeof msg.ticket === "string") {
        ticket = msg.ticket;
        questionReceipts = msg.questionReceipts === true;
        continue;
      }
      if (msg.t === "questionAck" && typeof msg.id === "number") {
        const acknowledge = questionAcks.get(msg.id);
        questionAcks.delete(msg.id);
        acknowledge?.();
        continue;
      }
      if (msg.t === "cancel" && typeof msg.id === "number") {
        inflight.get(msg.id)?.abort();
        continue;
      }
      if (msg.t === "call" && typeof msg.id === "number" && typeof msg.tool === "string") {
        const id = msg.id;
        if (!ticket) {
          write({ t: "result", id, text: "This hird tool connection has no attachment ticket.", isError: true });
          continue;
        }
        const abort = new AbortController();
        inflight.set(id, abort);
        void handle(ticket, {
          tool: msg.tool, args: msg.args ?? {}, meta: msg.meta ?? null, signal: abort.signal,
          question: msg.question, deferQuestionHandoff: true,
        })
          .catch((e): MeshToolResult => ({ text: readable(e), isError: true }))
          .then(async (r) => {
            if (socket.destroyed || abort.signal.aborted) return;
            const { questionHandoff, ...result } = r;
            if (!questionHandoff) {
              write({ t: "result", id, ...result });
              return;
            }
            const begun = await questionHandoff.begin?.();
            if (socket.destroyed || abort.signal.aborted) return;
            if (!begun) {
              write({ t: "result", id, text: "The answer is saved in HIRD. Its delivery is still pending.", isError: true });
              return;
            }
            if (questionReceipts) {
              questionAcks.set(id, questionHandoff.acknowledge);
              write({ t: "result", id, ...result, questionReceipt: questionHandoff.receipt });
            } else {
              // Older bridges can receive the answer but cannot confirm it.
              // A socket write is not an acknowledgement from the waiter.
              write({ t: "result", id, ...result });
            }
          }).catch((error) => {
            log(`mcp bridge: could not publish tool result: ${readable(error)}`);
            if (!abort.signal.aborted) write({ t: "result", id, text: readable(error), isError: true });
          }).finally(() => inflight.delete(id));
      }
    }
  });
  socket.on("close", () => {
    for (const a of inflight.values()) a.abort(BRIDGE_DISCONNECTED);
    inflight.clear();
    questionAcks.clear();
  });
  socket.on("error", () => {});
}
