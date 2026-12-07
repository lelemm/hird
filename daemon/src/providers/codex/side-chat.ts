import { SideChatRefused, type SideChatSession } from "../types.js";
import { disabledMcpServers } from "./explanation.js";
import type { CodexConnection } from "./rpc.js";
import type { Paged, Thread, ThreadItem, Turn } from "./wire.js";

export const SIDE_CHAT_SOURCE = "hird.side-chat";
const REFUSAL = "This Codex instance could not verify private read-only side chat.";
const CONTEXT_LIMIT = 256 * 1024;

type HistoryMessage = {
  type: "message";
  role: "assistant" | "user";
  content: Array<{ type: "input_text" | "output_text"; text: string }>;
};

type Cut = { atTurn: string; cwd: string; model: string | null };

export async function supportsSideChat(conn: CodexConnection, version: string | null): Promise<boolean> {
  if (version !== "0.172.0" && version !== "0.174.0") return false;
  try {
    const policy = await conn.request("configRequirements/read", {}, 4000) as { requirements?: unknown };
    // Requirements can force features, MCP servers and hooks despite per-session overrides.
    return policy.requirements === null;
  } catch { return false; }
}

async function verifyHooks(conn: CodexConnection, params: { cwds: string[] } | { threadId: string }): Promise<void> {
  const { data } = await conn.request("hooks/list", params, 4000) as {
    data: Array<{ hooks: Array<{ isManaged?: boolean }>; warnings: unknown[]; errors: unknown[] }>;
  };
  if (!data?.length || data.some(d => !Array.isArray(d.hooks) || d.errors?.length !== 0 || d.warnings?.length !== 0 ||
      ("threadId" in params ? d.hooks.length !== 0 : d.hooks.some(h => h.isManaged !== false))))
    throw new SideChatRefused("Codex could not rule out hooks in this side chat.");
}

async function historyAt(conn: CodexConnection, threadId: string, cutoff: string) {
  const items: HistoryMessage[] = [];
  let size = 0;
  let reachedCutoff = false;
  const notice = "[Earlier source messages omitted to fit the side-chat context window.]";
  const limit = CONTEXT_LIMIT - Buffer.byteLength(notice) - 64;
  const finish = (truncated: boolean) => {
    items.reverse();
    if (truncated) items.unshift({ type: "message", role: "user", content: [{ type: "input_text", text: notice }] });
    return items;
  };
  const cursors = new Set<string>();
  let cursor: string | null = null;
  do {
    const page: Paged<Turn & { itemsView?: string }> = await conn.request("thread/turns/list", {
      threadId, cursor, sortDirection: "desc", itemsView: "full", limit: 8,
    }) as Paged<Turn & { itemsView?: string }>;
    for (const turn of page.data) {
      if (!reachedCutoff) {
        if (turn.id !== cutoff) continue;
        if (!finishedTurn(turn)) throw new SideChatRefused("Codex could not confirm that the source turn has finished.");
        reachedCutoff = true;
      }
      if (!finishedTurn(turn)) continue;
      if (turn.itemsView !== "full" || !Array.isArray(turn.items))
        throw new SideChatRefused("Codex did not provide the complete history through this turn.");
      // Turns are ordered newest first, but the items inside each turn are chronological.
      for (const item of turn.items.slice().reverse()) {
        let content: string;
        if (item.type === "userMessage") {
          const parts = item.content as Array<{ type: string; text?: string }> | undefined;
          if (!Array.isArray(parts)) throw new SideChatRefused("Codex did not provide the complete history through this turn.");
          content = parts.map(part => part.type === "text" && typeof part.text === "string"
            ? part.text : "[Attachment or non-text source input omitted.]").join("\n");
        } else if (item.type === "agentMessage" && typeof item.text === "string") content = item.text;
        else {
          // Historic tool events are data, not live tools. Never copy paths or bytes from
          // structured media into the text-only session.
          content = JSON.stringify(item);
          if (/data:(?:image|audio)\/|"(?:imageUrl|image_url|imageData|audioData)"\s*:|"type":"(?:localImage|image|input_image|output_image|audio|input_audio|output_audio)"/.test(content)) {
            content = "[Non-text source output omitted.]";
          }
        }
        if (Buffer.byteLength(content) + 64 > limit) {
          content = "[Oversized source item omitted.]";
        }
        const cost = Buffer.byteLength(content) + 64;
        if (size + cost > limit) return finish(true);
        size += cost;
        const role = item.type === "userMessage" ? "user" : "assistant";
        items.push({ type: "message", role, content: [{ type: role === "user" ? "input_text" : "output_text", text: content }] });
      }
    }
    cursor = page.nextCursor ?? null;
    if (cursor && cursors.has(cursor)) throw new SideChatRefused("Codex did not provide the complete history through this turn.");
    if (cursor) cursors.add(cursor);
  } while (cursor);
  if (reachedCutoff) return finish(false);
  throw new SideChatRefused("Codex could not locate the completed source turn.");
}

const disabledFeatures = [
  "shell_tool", "unified_exec", "hooks", "apps", "plugins", "remote_plugin", "tool_suggest",
  "multi_agent", "multi_agent_v2", "view_image", "goals", "request_permissions_tool", "image_generation",
  "browser_use", "browser_use_external", "browser_use_full_cdp_access", "in_app_browser", "computer_use",
  "in_app_local_automation", "agent_message_board", "agent_message_board_mcp", "code_mode", "artifact",
  "incremental_tools", "incremental_exec_tools", "skill_env_var_dependency_prompt", "skill_mcp_dependency_install",
  "standalone_web_search", "skill_search", "shell_snapshot", "memories", "rollout_trace",
];

async function idleSourceBackend(conn: CodexConnection, native: string): Promise<string> {
  const { thread } = await conn.request("thread/read", { threadId: native, includeTurns: false }, 4000) as { thread: Thread & { modelProvider?: string } };
  if (thread.id !== native || !thread.modelProvider)
    throw new SideChatRefused("Codex could not identify the source model provider.");
  if (thread.status?.type === "active")
    throw new SideChatRefused("Wait until the source turn finishes before starting BTW.");
  if (thread.status?.type !== "idle" && thread.status?.type !== "notLoaded")
    throw new SideChatRefused("Codex could not confirm that the source turn has finished.");
  return thread.modelProvider;
}

function finishedTurn(turn: Turn): boolean {
  return turn.status === "completed" || turn.status === "interrupted" || turn.status === "failed";
}

/** The native ledger is authoritative even if HIRD's cached projection ended earlier
 * or a stopped thread still has a historical turn tagged inProgress. */
export async function codexSideChatCutoff(conn: CodexConnection, native: string): Promise<string | null> {
  await idleSourceBackend(conn, native);
  const seen = new Set<string>();
  let cursor: string | null = null;
  do {
    const page: Paged<Turn> = await conn.request("thread/turns/list", {
      threadId: native, cursor, sortDirection: "desc", limit: 8,
    }) as Paged<Turn>;
    const turn = page.data.find(finishedTurn);
    if (turn) {
      await idleSourceBackend(conn, native);
      return turn.id;
    }
    cursor = page.nextCursor ?? null;
    if (cursor && seen.has(cursor)) throw new SideChatRefused("Codex could not verify the source turn history.");
    if (cursor) seen.add(cursor);
  } while (cursor);
  return null;
}

export async function openCodexSideChat(conn: CodexConnection, native: string, cut: Cut,
  remember: (id: string) => void): Promise<SideChatSession> {
  if (!cut.model) throw new SideChatRefused("Codex could not determine the source model.");
  await verifyHooks(conn, { cwds: [cut.cwd] });
  const backend = await idleSourceBackend(conn, native);
  const servers = await disabledMcpServers(conn, cut.cwd);
  if (Object.keys(servers).some(key => !/^mcp_servers\.[\w-]+$/.test(key)))
    throw new SideChatRefused("Codex could not safely disable a configured MCP server.");
  const items = await historyAt(conn, native, cut.atTurn);
  // History and configuration reads can race with a new source turn, including one
  // started by another client. Check the native state again immediately before opening.
  if (await idleSourceBackend(conn, native) !== backend)
    throw new SideChatRefused("The source model provider changed before BTW could start.");
  // An ephemeral fork would inherit its parent's dynamic tools. A fresh ephemeral thread
  // starts with no environments and no tools registered by the parent client.
  const reply = await conn.request("thread/start", {
    ephemeral: true, environments: [], dynamicTools: [], selectedCapabilityRoots: [],
    threadSource: SIDE_CHAT_SOURCE, cwd: cut.cwd, model: cut.model, modelProvider: backend, allowProviderModelFallback: false,
    sandbox: "read-only", approvalPolicy: "never", runtimeWorkspaceRoots: [cut.cwd],
    config: { ...servers, ...Object.fromEntries(disabledFeatures.map(f => [`features.${f}`, false])),
      "agents.enabled": false, "tools.experimental_request_user_input.enabled": false,
      "feedback.enabled": false, "otel.log_user_prompt": false, "history.persistence": "none",
      "features.skip_host_skill_discovery": true, project_doc_max_bytes: 0, web_search: "disabled" },
  }, 8000) as { thread: { id: string; ephemeral?: boolean; environments?: unknown[]; path?: string | null; threadSource?: string };
    model: string; modelProvider: string; cwd: string; sandbox?: { type: string; networkAccess?: boolean };
    approvalPolicy?: string; instructionSources?: string[] };
  const id = reply.thread.id;
  remember(id);
  const release = () => conn.request("thread/unsubscribe", { threadId: id }, 4000).then(() => {}, () => {});
  try {
    if (reply.thread.ephemeral !== true || reply.thread.path !== null || reply.thread.environments?.length !== 0 ||
        reply.thread.threadSource !== SIDE_CHAT_SOURCE || reply.model !== cut.model || reply.modelProvider !== backend || reply.cwd !== cut.cwd ||
        reply.approvalPolicy !== "never" || reply.sandbox?.type !== "readOnly" || reply.sandbox.networkAccess !== false ||
        reply.instructionSources?.length !== 0) throw new SideChatRefused(REFUSAL);
    await verifyHooks(conn, { threadId: id });
    const mcp = await conn.request("mcpServerStatus/list", { threadId: id }, 4000) as {
      data: Array<{ runtimeStatus: string }>; nextCursor?: string | null };
    if (mcp.nextCursor || !Array.isArray(mcp.data) || mcp.data.some(s => s.runtimeStatus !== "disabled"))
      throw new SideChatRefused("Codex could not disable all MCP servers in this side chat.");
    await conn.request("thread/inject_items", { threadId: id, items }, 8000);
  } catch (e) { await release(); throw e; }

  let closed = false;
  let active: AbortController | undefined;
  return {
    async ask(text, signal) {
      if (closed || active) throw new SideChatRefused("This Codex side chat is closed or busy.");
      signal.throwIfAborted();
      const stop = new AbortController();
      active = stop;
      const cancellation = AbortSignal.any([signal, stop.signal]);
      let turnId: string | undefined;
      let interruptSent = false;
      let ended = false;
      const interrupt = () => {
        if (!turnId || interruptSent) return;
        interruptSent = true;
        void conn.request("turn/interrupt", { threadId: id, turnId }, 4000).catch(() => {});
      };
      let finish!: (value: boolean) => void;
      const complete = new Promise<boolean>(resolve => { finish = resolve; });
      const offClose = conn.closed.on(() => finish(false));
      const answer: string[] = [];
      const off = conn.notifications.on(({ method, params }) => {
        const ev = params as { threadId?: string; turnId?: string; turn?: Turn; item?: ThreadItem };
        if (ev?.threadId !== id || (turnId && (ev.turnId ?? ev.turn?.id) !== turnId)) return;
        if (method === "turn/started" && ev.turn) {
          turnId = ev.turn.id;
          if (cancellation.aborted) interrupt();
        }
        if (method === "item/completed" && ev.item?.type === "agentMessage" && typeof ev.item.text === "string")
          answer.push(ev.item.text);
        if (method === "turn/completed") {
          ended = true;
          finish(ev.turn?.status === "completed" || ev.turn?.status === "interrupted");
        }
      });
      cancellation.addEventListener("abort", interrupt);
      const timer = setTimeout(() => { interrupt(); finish(false); }, 180_000).unref();
      try {
        const result = await conn.request("turn/start", { threadId: id, model: cut.model,
          environments: [], approvalPolicy: "never", sandboxPolicy: { type: "readOnly", networkAccess: false },
          input: [{ type: "text", text, text_elements: [] }] }, 8000) as { turn: Turn };
        turnId = result.turn.id;
        if (cancellation.aborted) interrupt();
        if (!await complete) throw new Error("Codex side turn ended without confirmation.");
        cancellation.throwIfAborted();
        return answer.join("\n");
      } catch (e) {
        if (!ended || !cancellation.aborted || !interruptSent) { closed = true; await release(); }
        throw e;
      } finally {
        active = undefined;
        clearTimeout(timer);
        cancellation.removeEventListener("abort", interrupt);
        offClose(); off();
      }
    },
    async close() { if (!closed) { closed = true; active?.abort(); await release(); } },
  };
}
