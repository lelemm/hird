// Translation between ACP (`agy acp`) payloads and the HIRD item/contract model.
//
// Models, efforts, and modes are taken purely from what `agy acp` reports at runtime —
// nothing about models is hardcoded (CLAUDE.md invariant 3).

import * as fs from "node:fs";
import * as path from "node:path";
import type {
  AppliedSettings,
  ApprovalDecision,
  ApprovalKind,
  ContextUsage,
  DecisionKind,
  EffortInfo,
  FileChange,
  Item,
  ItemStatus,
  ModeAutonomy,
  ModeInfo,
  ModeTier,
  ModelCapability,
  ModelInfo,
  PlanStep,
  Question,
  QuestionOption,
  RateLimitAccount,
  RateLimitWindow,
  RequestResponse,
  TokenUsage,
  ToolKind,
  TurnId,
} from "../../protocol/generated/types.js";
import { catalogSkillId } from "../../mesh/tools.js";
import { isMeshServer, meshAgentCall } from "../agentcalls.js";
import { applyPresented, presentTool } from "../tool-presentation.js";
import { lineHunks } from "../claude/diff.js";
import { accountKey, nowIso, wholePercent, type RateLimitReport } from "../ratelimits.js";
import { isImageBlock, resultImages, type StoreToolImage } from "../tool-images.js";
import type { NativeThreadInfo, ProviderInput, RaisedRequest } from "../types.js";
import type {
  AcpAgentCapabilities,
  AcpConfigOption,
  AcpContentBlock,
  AcpElicitationRequestParams,
  AcpModeEntry,
  AcpPermissionOption,
  AcpPermissionRequestParams,
  AcpPlanEntry,
  AcpSessionInfo,
  AcpSessionOpenResult,
  AcpSessionUpdate,
  AcpToolCallContent,
  AcpToolCallPayload,
  AcpTurnUsage,
} from "./acp.js";

type Json = Record<string, unknown>;

const str = (v: unknown): string | null => (typeof v === "string" && v.length > 0 ? v : null);
const num = (v: unknown): number | null => (typeof v === "number" && Number.isFinite(v) ? v : null);
const obj = (v: unknown): Json => (v && typeof v === "object" && !Array.isArray(v) ? (v as Json) : {});
const arr = (v: unknown): unknown[] => (Array.isArray(v) ? v : []);

/** Image formats sent as ACP `image` content blocks. */
export const AGY_IMAGE_FORMATS = ["image/png", "image/jpeg", "image/gif", "image/webp"];

// ── Modes ───────────────────────────────────────────────────────────────────────────────────

interface ModeMeta {
  autonomy: ModeAutonomy;
  tier: ModeTier;
  skipsApprovals?: boolean;
}

/**
 * Mode semantics verified against `agy acp` 1.5.30 (`docs/ide/extensions/acp`):
 * - `default`: asks before edits and commands (`ask`).
 * - `accept-edits`: approves workspace file edits automatically, asks for commands (`edits` / `auto`).
 * - `auto`: approves edits and safe commands inside the OS sandbox, asks before irreversible actions (`judged` / `auto`).
 * - `plan`: read-only planning (`readOnly`).
 * Unknown future modes keep their harness label with `autonomy` and `tier` absent.
 */
export const AGY_BYPASS_MODE = "bypassPermissions";

const KNOWN_MODES: Record<string, ModeMeta> = {
  default: { autonomy: "ask", tier: "ask" },
  "accept-edits": { autonomy: "edits", tier: "auto" },
  auto: { autonomy: "judged", tier: "auto" },
  plan: { autonomy: "readOnly", tier: "readOnly" },
};

export function mapModes(open: AcpSessionOpenResult): ModeInfo[] {
  const modeOpt = findConfigOption(open.configOptions, "mode");
  const currentId = modeOpt?.currentValue ?? open.modes?.currentModeId ?? "default";
  const raw: AcpModeEntry[] = open.modes?.availableModes?.length
    ? open.modes.availableModes
    : (modeOpt?.options ?? []).map((o) => ({ id: o.value, name: o.name, description: o.description }));
  const mapped: ModeInfo[] = raw.map((m) => {
    const known = KNOWN_MODES[m.id];
    return {
      id: m.id,
      displayName: m.name || m.id,
      description: m.description ?? null,
      isDefault: m.id === currentId,
      ...(known?.skipsApprovals ? { skipsApprovals: true } : {}),
      ...(known ? { autonomy: known.autonomy, tier: known.tier } : {}),
    };
  });
  // `agy acp` 1.5.30 exposes `--dangerously-skip-permissions` only as a process-wide CLI flag,
  // not as a per-session ACP mode. Expose HIRD's `fullAccess` bypass mode backed by ACP's `auto`
  // mode + HIRD's P342 automatic tool-approval resolution (questions and user rules still ask).
  if (mapped.length > 0 && !mapped.some((m) => m.tier === "fullAccess" || m.skipsApprovals)) {
    mapped.push({
      id: AGY_BYPASS_MODE,
      displayName: "Bypass permissions",
      description: "Antigravity acts without asking for any approval.",
      isDefault: false,
      skipsApprovals: true,
      autonomy: "full",
      tier: "fullAccess",
    });
  }
  return mapped;
}

// ── Models, efforts, and applied settings ───────────────────────────────────────────────────

export function findConfigOption(options: AcpConfigOption[] | undefined, idOrCategory: string): AcpConfigOption | undefined {
  if (!options) return undefined;
  return options.find((o) => o.id === idOrCategory || o.category === idOrCategory);
}

export interface ModelEffortCatalog {
  efforts: EffortInfo[];
  defaultEffort: string | null;
}

export function extractEffortsFromConfig(options: AcpConfigOption[] | undefined): ModelEffortCatalog {
  const opt = findConfigOption(options, "thought_level");
  if (!opt?.options?.length) return { efforts: [], defaultEffort: null };
  return {
    efforts: opt.options.map((o) => ({
      id: o.value,
      ...(o.name ? { displayName: o.name } : {}),
      ...(o.description ? { description: o.description } : {}),
    })),
    defaultEffort: opt.currentValue ?? null,
  };
}

/**
 * Builds HIRD's `ModelInfo[]` from `session/new` (`configOptions` + `models`) and optional
 * per-model effort probes. Nothing about models or efforts is hardcoded.
 */
export function mapModels(
  open: AcpSessionOpenResult,
  effortsByModel: ReadonlyMap<string, ModelEffortCatalog>,
  agentCaps: AcpAgentCapabilities | undefined,
  contextWindow: number | null,
): ModelInfo[] {
  const promptCaps = agentCaps?.promptCapabilities;
  const modelOpt = findConfigOption(open.configOptions, "model");
  const baseEntries: Array<{ id: string; name: string; description: string | null; isDefault: boolean }> = modelOpt?.options?.length
    ? modelOpt.options.map((o) => ({
        id: o.value,
        name: o.name || o.value,
        description: o.description ?? null,
        isDefault: o.value === modelOpt.currentValue,
      }))
    : (open.models?.availableModels ?? []).map((m) => ({
        id: m.modelId,
        name: m.name || m.modelId,
        description: m.description ?? null,
        isDefault: m.modelId === open.models?.currentModelId,
      }));

  return baseEntries.map((entry) => {
    const probed = effortsByModel.get(entry.id);
    const efforts = probed?.efforts ?? [];
    const capabilities: ModelCapability[] = [
      { capability: "imageInput", support: promptCaps?.image === true ? "supported" : promptCaps?.image === false ? "unsupported" : "unknown" },
      { capability: "audioInput", support: promptCaps?.audio === true ? "supported" : promptCaps?.audio === false ? "unsupported" : "unknown" },
      { capability: "documentInput", support: promptCaps?.embeddedContext === true ? "supported" : "unknown" },
      { capability: "reasoning", support: efforts.length > 0 ? "supported" : "unsupported" },
      { capability: "reasoningSummary", support: "supported" },
    ];
    return {
      id: entry.id,
      displayName: entry.name,
      description: entry.description,
      isDefault: entry.isDefault,
      hidden: false,
      capabilities,
      efforts,
      defaultEffort: probed?.defaultEffort ?? null,
      ...(contextWindow ? { contextWindow } : {}),
    };
  });
}

export function extractAppliedSettings(source: { configOptions?: AcpConfigOption[]; models?: { currentModelId?: string }; modes?: { currentModeId?: string } }): AppliedSettings {
  const modelOpt = findConfigOption(source.configOptions, "model");
  const effortOpt = findConfigOption(source.configOptions, "thought_level");
  const modeOpt = findConfigOption(source.configOptions, "mode");
  return {
    model: modelOpt?.currentValue ?? source.models?.currentModelId ?? null,
    effort: effortOpt?.currentValue ?? null,
    mode: modeOpt?.currentValue ?? source.modes?.currentModeId ?? null,
  };
}

// ── Threads ─────────────────────────────────────────────────────────────────────────────────

export function mapSessionInfo(s: AcpSessionInfo): NativeThreadInfo {
  const updatedAt = str(s.updatedAt) ?? new Date().toISOString();
  const createdAt = str(s.createdAt) ?? updatedAt;
  return {
    native: s.sessionId,
    title: str(s.title),
    preview: null,
    cwd: str(s.cwd) ?? "",
    model: null,
    createdAt,
    updatedAt,
    originKind: "interactive",
    archived: false,
  };
}

// ── Prompt content blocks ───────────────────────────────────────────────────────────────────

function guessMime(filePath: string): string {
  switch (path.extname(filePath).toLowerCase()) {
    case ".png": return "image/png";
    case ".jpg":
    case ".jpeg": return "image/jpeg";
    case ".gif": return "image/gif";
    case ".webp": return "image/webp";
    default: return "image/png";
  }
}

export function buildPromptBlocks(input: ProviderInput): AcpContentBlock[] {
  const blocks: AcpContentBlock[] = [];
  if (input.text.length > 0 || input.images.length === 0) {
    blocks.push({ type: "text", text: input.text });
  }
  for (const img of input.images) {
    const bytes = fs.readFileSync(img.path);
    blocks.push({
      type: "image",
      data: bytes.toString("base64"),
      mimeType: img.mediaType ?? guessMime(img.path),
    });
  }
  return blocks;
}

// ── Usage ───────────────────────────────────────────────────────────────────────────────────

export function mapTokenUsage(u: AcpTurnUsage | undefined | null): TokenUsage | null {
  if (!u) return null;
  const input = num(u.inputTokens);
  const output = num(u.outputTokens);
  const cachedInput = num(u.cachedReadTokens);
  const reasoning = num(u.thoughtTokens);
  const total = num(u.totalTokens);
  if (input === null && output === null && total === null) return null;
  return {
    ...(input !== null ? { input } : {}),
    ...(output !== null ? { output } : {}),
    ...(cachedInput !== null ? { cachedInput } : {}),
    ...(reasoning !== null ? { reasoning } : {}),
    ...(total !== null ? { total } : {}),
  };
}

export function mapContextUsage(used: unknown, size: unknown): ContextUsage | null {
  const u = num(used);
  const s = num(size);
  if (u === null && s === null) return null;
  return {
    ...(u !== null ? { used: u } : {}),
    ...(s !== null ? { window: s } : {}),
  };
}

// ── Diffs and Tool Calls ────────────────────────────────────────────────────────────────────

function formatAcpDiff(filePath: string, oldText: string | null | undefined, newText: string): string {
  const created = oldText === null || oldText === undefined;
  const hunks = lineHunks(oldText ?? "", newText);
  const head = [`--- ${created ? "/dev/null" : `a/${filePath}`}`, `+++ b/${filePath}`];
  const body = hunks.flatMap((h) => {
    const range = (start: number, n: number) => (n === 1 ? `${start}` : `${start},${n}`);
    return [`@@ -${range(h.oldStart, h.oldLines)} +${range(h.newStart, h.newLines)} @@`, ...h.lines];
  });
  return [...head, ...body].join("\n") + "\n";
}

function mapToolKind(payload: AcpToolCallPayload): ToolKind {
  const name = payload.name ?? "";
  if (name === "call_mcp_tool") return "mcp";
  if (name === "invoke_subagent") return "subagent";
  switch (payload.kind) {
    case "execute":
      return "command";
    case "edit":
    case "delete":
    case "move":
      return "fileChange";
    case "fetch":
      return "webSearch";
    default:
      break;
  }
  if (name === "run_command") return "command";
  if (name === "edit_file" || name === "write_file") return "fileChange";
  if (name === "search_web") return "webSearch";
  return "other";
}

function mapToolStatus(status: string | undefined): ItemStatus {
  switch (status) {
    case "completed":
      return "completed";
    case "failed":
    case "error":
      return "failed";
    case "cancelled":
    case "declined":
      return "declined";
    default:
      return "inProgress";
  }
}

/**
 * `agy` wraps a command's result in `Created At: …` / `Completed At: …` lines and a
 * `Command exited with code N.` header. The wrapper is bookkeeping: the body is what the command
 * printed (a command with no output has an empty body).
 */
export function stripAgyWrapper(text: string): { body: string; exitCode: number | null; wrapped: boolean } {
  const lines = text.split("\n");
  let i = 0;
  let wrapped = false;
  let exitCode: number | null = null;
  for (; i < lines.length; i++) {
    const line = lines[i]!.trim();
    const exit = /^Command exited with code (-?\d+)\.?$/.exec(line);
    if (/^(?:Created|Completed) At: /.test(line)) wrapped = true;
    else if (exit) {
      wrapped = true;
      exitCode = Number(exit[1]);
    } else break;
  }
  if (!wrapped) return { body: text, exitCode: null, wrapped: false };
  return { body: lines.slice(i).join("\n").replace(/^\n+/, ""), exitCode, wrapped };
}

function extractToolContent(
  content: AcpToolCallContent[] | undefined,
  rawOutput: unknown,
  storeImage?: StoreToolImage,
): { text: string; diff: string | null; images: ReturnType<typeof resultImages>; exitCode: number | null; paths: string[] } {
  const texts: string[] = [];
  const diffs: string[] = [];
  const imageBlocks: unknown[] = [];
  for (const entry of content ?? []) {
    if (!entry || typeof entry !== "object") continue;
    const type = (entry as Json).type;
    if (type === "diff") {
      const p = str((entry as Json).path) ?? "file";
      const oldText = typeof (entry as Json).oldText === "string" ? ((entry as Json).oldText as string) : null;
      const newText = typeof (entry as Json).newText === "string" ? ((entry as Json).newText as string) : "";
      diffs.push(formatAcpDiff(p, oldText, newText));
    } else if (type === "content") {
      const inner = obj((entry as Json).content);
      if (inner.type === "text" && typeof inner.text === "string") {
        texts.push(inner.text);
      } else if (isImageBlock(inner)) {
        imageBlocks.push(inner);
      }
    } else if (type === "text" && typeof (entry as Json).text === "string") {
      texts.push((entry as Json).text as string);
    }
  }
  let text = texts.join("\n");
  if (!text && rawOutput !== undefined && rawOutput !== null) {
    if (typeof rawOutput === "string") text = rawOutput;
    else if (typeof rawOutput === "object" && typeof (rawOutput as Json).output === "string") text = (rawOutput as Json).output as string;
    else text = JSON.stringify(rawOutput);
  }
  const images = imageBlocks.length > 0 ? resultImages(storeImage, imageBlocks) : [];
  const wrapper = stripAgyWrapper(text);
  const paths = (content ?? []).flatMap((e) => ((e as Json | undefined)?.type === "diff" && str((e as Json).path) ? [str((e as Json).path)!] : []));
  return { text: wrapper.body, diff: diffs.length > 0 ? diffs.join("") : null, images, exitCode: wrapper.exitCode, paths };
}

export function mapToolCallItem(
  payload: AcpToolCallPayload,
  turnId: TurnId,
  cwd: string | null,
  previous?: Item,
  storeImage?: StoreToolImage,
): Item {
  const prev = previous && previous.kind === "toolCall" ? previous : null;
  const prevInput = prev && prev.input && typeof prev.input === "object" && !Array.isArray(prev.input) ? (prev.input as Json) : {};
  const args = payload.args ?? (payload.rawInput && typeof payload.rawInput === "object" && !Array.isArray(payload.rawInput) ? (payload.rawInput as Json) : undefined);
  const name = payload.name ?? str(prevInput.name) ?? "";
  const mergedArgs: Json = { ...prevInput, ...(args ?? {}), ...(name ? { name } : {}) };
  const tool = payload.kind || payload.name ? mapToolKind({ ...payload, name }) : (prev?.tool ?? "other");
  const status = payload.status ? mapToolStatus(payload.status) : (prev?.status ?? "inProgress");

  const extracted = extractToolContent(payload.content, payload.rawOutput, storeImage);
  const output = extracted.diff ?? (extracted.text || prev?.output || "");
  const exitCode = num(obj(payload.rawOutput).exit_code) ?? num(obj(payload.rawOutput).exitCode) ?? extracted.exitCode ?? prev?.exitCode ?? null;

  let title = payload.title || prev?.title || name || "Tool call";
  if (name === "call_mcp_tool") {
    const server = str(mergedArgs.ServerName);
    const toolName = str(mergedArgs.ToolName);
    if (server && toolName) title = `${server}: ${toolName}`;
  }

  let item: Extract<Item, { kind: "toolCall" }> = {
    id: payload.toolCallId,
    turnId,
    status,
    kind: "toolCall",
    tool,
    title,
    input: mergedArgs,
    ...(output ? { output } : {}),
    ...(exitCode !== null ? { exitCode } : {}),
    ...(tool === "command" && (str(mergedArgs.Cwd) ?? cwd) ? { cwd: str(mergedArgs.Cwd) ?? cwd } : {}),
    ...(extracted.images.length > 0 ? { images: extracted.images } : prev?.images ? { images: prev.images } : {}),
  };

  // HIRD mesh MCP tools → structured agentCall cards & catalog skill loads.
  const mcpServer = name === "call_mcp_tool" ? str(mergedArgs.ServerName) : null;
  const mcpTool = name === "call_mcp_tool" ? (str(mergedArgs.ToolName) ?? "") : null;
  const toolArgs = obj(mergedArgs.Arguments);
  if (mcpServer && isMeshServer(mcpServer) && mcpTool !== null) {
    const call = meshAgentCall(mcpTool, toolArgs, status === "inProgress" ? null : output, status === "failed");
    if (call) item = { ...item, agentCall: call };
  }
  const summary = str(mergedArgs.toolSummary) ?? str(mergedArgs.ToolSummary) ?? str(mergedArgs.tool_summary);
  const presented = presentTool({
    harness: "agy", name: mcpTool ?? name ?? payload.kind ?? "", server: mcpServer, tool: mcpTool,
    input: mcpServer ? toolArgs : mergedArgs, cwd: str(mergedArgs.Cwd) ?? cwd, running: status === "inProgress", failed: status === "failed",
    output: extracted.diff ? "" : output, exitCode, hasImages: item.images !== undefined && item.images.length > 0,
    agentCall: item.agentCall ?? null, kind: payload.kind ?? null, summary, paths: extracted.paths,
  });
  item = applyPresented(item, presented);
  // A command that succeeded and printed nothing has said everything in its title.
  if (status === "completed" && tool === "command" && exitCode === 0 && !extracted.text.trim() && !item.outputRedundant) item = { ...item, outputRedundant: true };
  if (mcpServer && isMeshServer(mcpServer) && mcpTool === "load_skill" && status === "completed") {
    const skill = catalogSkillId(toolArgs.id);
    if (skill) item = { ...item, title: "Skill loaded", skill: { name: skill } };
  }

  return item;
}

/** Antigravity's checklist tool: its calls are the thread's plan, not tool calls (owner, 2026-12-14). */
export const STEPS_TOOL = "update_steps";

/** The tool name of an ACP tool call, from the payload or the call it updates. */
export function toolCallName(payload: AcpToolCallPayload, previous?: Item): string | null {
  const prevInput = previous && previous.kind === "toolCall" && previous.input && typeof previous.input === "object" && !Array.isArray(previous.input)
    ? (previous.input as Json) : {};
  return payload.name ?? str(prevInput.name) ?? null;
}

/**
 * The steps of an `update_steps` call, or null when its arguments carry none yet. Each step is
 * `{ title, status }`, status `pending` | `in_progress` | `done` (agy 1.5.30 writes `done`, not
 * ACP's `completed`); `steps` may come as a JSON string, as agy's own transcript stores it.
 */
export function stepsToolPlan(payload: AcpToolCallPayload): PlanStep[] | null {
  const args = payload.args ?? (payload.rawInput && typeof payload.rawInput === "object" && !Array.isArray(payload.rawInput) ? (payload.rawInput as Json) : undefined);
  let steps: unknown = args?.steps;
  if (typeof steps === "string") {
    try { steps = JSON.parse(steps); } catch { return null; }
  }
  if (!Array.isArray(steps)) return null;
  return steps.flatMap((s): PlanStep[] => {
    const step = obj(s);
    const text = str(step.title) ?? str(step.content) ?? str(step.text);
    if (!text) return [];
    return [{ text, state: stepState(str(step.status)) }];
  });
}

/** A checklist status word as a plan step's state; anything unknown is pending. */
function stepState(status: string | null | undefined): PlanStep["state"] {
  switch (status?.toLowerCase().replace(/[\s-]/g, "_")) {
    case "done": case "completed": case "complete": return "completed";
    case "in_progress": case "inprogress": case "active": case "running": return "inProgress";
    default: return "pending";
  }
}

export function mapPlanItem(id: string, turnId: TurnId, entries: AcpPlanEntry[] | undefined): Item {
  const steps: PlanStep[] = (entries ?? []).map((e) => ({
    text: str(e.content) ?? "",
    state: stepState(e.status),
  }));
  return { id, turnId, status: "completed", kind: "plan", steps };
}

// ── Permissions (`session/request_permission`) ──────────────────────────────────────────────

/**
 * HIRD's own `hird` MCP server tools are gated by HIRD's Agents toggle, mesh budget, and
 * `meshPermission` prompts (D51). Just like Codex's `default_tools_approval_mode: "approve"` and
 * Claude Code's `allowedTools: ["mcp__hird"]`, AGY should not double-prompt for them.
 */
export function isHirdMeshToolPermission(params: AcpPermissionRequestParams): boolean {
  const tc = params.toolCall;
  if (!tc || tc.name !== "call_mcp_tool") return false;
  const args = obj(tc.args ?? tc.rawInput);
  return isMeshServer(args.ServerName);
}

export function pickAllowOnceOption(options: AcpPermissionOption[] | undefined): string | null {
  if (!options?.length) return null;
  const allow = options.find((o) => o.kind === "allow_once") ?? options.find((o) => o.kind === "allow_always");
  return allow?.optionId ?? null;
}

function decisionKindOf(kind: string | undefined): DecisionKind {
  switch (kind) {
    case "allow_once":
      return "allow";
    case "allow_always":
      return "allowAlways";
    case "reject_once":
    case "reject_always":
      return "deny";
    default:
      return "allow";
  }
}

export function mapPermissionRequest(params: AcpPermissionRequestParams, cwd: string | null): RaisedRequest {
  const tc = params.toolCall;
  const name = tc?.name ?? "";
  const args = obj(tc?.args ?? tc?.rawInput);
  let approvalKind: ApprovalKind = "other";
  let command: string | null = null;
  let changes: FileChange[] | undefined;

  if (tc?.kind === "execute" || name === "run_command") {
    approvalKind = "command";
    command = str(args.CommandLine) ?? str(args.command) ?? str(tc?.title);
  } else if (tc?.kind === "edit" || tc?.kind === "delete" || tc?.kind === "move" || name === "edit_file" || name === "write_file") {
    approvalKind = "fileChange";
    const diffChanges: FileChange[] = [];
    for (const entry of tc?.content ?? []) {
      if (entry && typeof entry === "object" && (entry as Json).type === "diff") {
        const p = str((entry as Json).path);
        if (p) {
          const oldText = typeof (entry as Json).oldText === "string" ? ((entry as Json).oldText as string) : null;
          const newText = typeof (entry as Json).newText === "string" ? ((entry as Json).newText as string) : "";
          diffChanges.push({
            path: p,
            change: oldText === null ? "add" : tc?.kind === "delete" ? "delete" : "modify",
            diff: formatAcpDiff(p, oldText, newText),
          });
        }
      }
    }
    if (diffChanges.length > 0) {
      changes = diffChanges;
    } else {
      const p = str(args.Path) ?? str(args.path) ?? str(tc?.locations?.[0]?.path);
      if (p) changes = [{ path: p, change: name === "write_file" ? "add" : tc?.kind === "delete" ? "delete" : "modify", diff: null }];
    }
  }

  const options = params.options ?? [];
  const decisions: ApprovalDecision[] = options.length
    ? options.map((o) => ({
        id: o.optionId,
        label: o.name || o.optionId,
        kind: decisionKindOf(o.kind),
      }))
    : [
        { id: "allow", label: "Allow", kind: "allow" },
        { id: "deny", label: "Deny", kind: "deny" },
      ];

  const title = approvalKind === "command"
    ? "Run a command"
    : name === "call_mcp_tool" && str(args.ServerName) && str(args.ToolName)
      ? `${str(args.ServerName)}: ${str(args.ToolName)}`
      : str(tc?.title) ?? (name || "Approve action");

  return {
    requestKind: "approval",
    approvalKind,
    title,
    command,
    cwd: str(args.Cwd) ?? cwd,
    ...(changes ? { changes } : {}),
    reason: null,
    scope: null,
    decisions,
    details: {
      ...(name ? { tool: name } : {}),
      ...(Object.keys(args).length ? { input: args } : {}),
      ...(tc?.toolCallId ? { toolCallId: tc.toolCallId } : {}),
    },
  };
}

export function mapPermissionOutcome(options: AcpPermissionOption[] | undefined, response: RequestResponse): Record<string, unknown> {
  if (response.requestKind !== "approval") return { outcome: { outcome: "cancelled" } };
  const list = options ?? [];
  const exact = list.find((o) => o.optionId === response.decision);
  if (exact) return { outcome: { outcome: "selected", optionId: exact.optionId } };

  // Fallback by semantic decision kind (e.g. automatic approval from HIRD in fullAccess mode or synthetic ids).
  let fallback: AcpPermissionOption | undefined;
  if (response.decision === "allow" || response.decision === "allowSession") {
    fallback = list.find((o) => o.kind === "allow_once") ?? list.find((o) => o.kind === "allow_always");
  } else if (response.decision === "allowAlways") {
    fallback = list.find((o) => o.kind === "allow_always") ?? list.find((o) => o.kind === "allow_once");
  } else {
    fallback = list.find((o) => o.kind === "reject_once") ?? list.find((o) => o.kind === "reject_always");
  }
  if (fallback) return { outcome: { outcome: "selected", optionId: fallback.optionId } };
  return { outcome: { outcome: "cancelled" } };
}

// ── Elicitation (`elicitation/create`) → Question or Form ───────────────────────────────────

interface MappedQuestionBinding {
  id: string;
  otherKey: string | null;
  multiSelect: boolean;
  /** Option label shown to the user → `const` value ACP expects back. */
  labelToValue: Map<string, string>;
}

export interface MappedElicitation {
  request: RaisedRequest;
  /** Present when translated to `requestKind: "question"`; absent for generic `form`. */
  questionBindings?: MappedQuestionBinding[];
}

function parseChoiceList(schema: Json): Array<{ value: string; label: string; description: string | null }> {
  const oneOf = arr(schema.oneOf).map((e) => obj(e));
  if (oneOf.length > 0) {
    return oneOf
      .filter((e) => typeof e.const === "string" || typeof e.const === "number")
      .map((e) => {
        const value = String(e.const);
        return { value, label: str(e.title) ?? value, description: str(e.description) };
      });
  }
  const enums = arr(schema.enum).filter((v) => typeof v === "string" || typeof v === "number");
  return enums.map((v) => ({ value: String(v), label: String(v), description: null }));
}

/**
 * Translates an ACP `elicitation/create` request into HIRD's `question` request when it matches
 * AGY's `ask_question` form schema (`q1`, `q1_other`, …), or into HIRD's `form` request for
 * arbitrary elicitation schemas.
 */
export function mapElicitationRequest(params: AcpElicitationRequestParams): MappedElicitation {
  const schema = obj(params.requestedSchema);
  const props = obj(schema.properties);
  const propKeys = Object.keys(props);
  const qKeys = propKeys.filter((k) => /^q\d+$/.test(k)).sort((a, b) => Number(a.slice(1)) - Number(b.slice(1)));
  const allMatchQuestionShape = qKeys.length > 0 && propKeys.every((k) => /^q\d+(?:_other)?$/.test(k));

  if (allMatchQuestionShape) {
    const questions: Question[] = [];
    const bindings: MappedQuestionBinding[] = [];
    for (const id of qKeys) {
      const def = obj(props[id]);
      const otherKey = `${id}_other` in props ? `${id}_other` : null;
      const multiSelect = def.type === "array";
      const choices = multiSelect ? parseChoiceList(obj(def.items)) : parseChoiceList(def);
      const labelToValue = new Map<string, string>();
      const options: QuestionOption[] = choices.map((c) => {
        labelToValue.set(c.label, c.value);
        return { label: c.label, description: c.description, preview: null };
      });
      questions.push({
        id,
        header: null,
        text: str(def.title) ?? str(def.description) ?? id,
        options,
        multiSelect,
        allowOther: otherKey !== null || options.length === 0,
        secret: false,
      });
      bindings.push({ id, otherKey, multiSelect, labelToValue });
    }
    return {
      request: { requestKind: "question", questions },
      questionBindings: bindings,
    };
  }

  return {
    request: {
      requestKind: "form",
      message: str(params.message) ?? "Antigravity requested input.",
      schema: params.requestedSchema ?? { type: "object", properties: {} },
      source: "Antigravity",
    },
  };
}

export function mapElicitationResponse(mapped: MappedElicitation, response: RequestResponse): Record<string, unknown> {
  if (mapped.questionBindings && response.requestKind === "question") {
    const content: Record<string, unknown> = {};
    for (const b of mapped.questionBindings) {
      const ans = response.answers[b.id];
      if (!ans) continue;
      const selected = (ans.selected ?? []).map((label) => b.labelToValue.get(label) ?? label);
      if (b.multiSelect) {
        if (selected.length > 0) content[b.id] = selected;
      } else if (selected.length > 0) {
        content[b.id] = selected[0];
      }
      if (ans.other && ans.other.trim()) {
        if (b.otherKey) content[b.otherKey] = ans.other.trim();
        else if (!content[b.id]) content[b.id] = b.multiSelect ? [ans.other.trim()] : ans.other.trim();
      }
    }
    return { action: "accept", content };
  }
  if (response.requestKind === "form") {
    return { action: "accept", content: response.values ?? {} };
  }
  return { action: "decline" };
}

// ── History replay (`session/load`) ─────────────────────────────────────────────────────────

/**
 * Collects ACP `session/update` replay notifications during `session/load` into ordered HIRD
 * items, synthesizing turn boundaries at each replayed `user_message_chunk`.
 */
export class HistoryReplayCollector {
  readonly items: Item[] = [];
  private byId = new Map<string, number>();
  private turnSeq = 0;
  private currentTurnId: TurnId = "agy-turn-0";
  private openUser: { id: string; text: string } | null = null;
  private openAgent: { id: string; messageKey: string | null; text: string } | null = null;
  private openThought: { id: string; messageKey: string | null; text: string } | null = null;
  private msgSeq = 0;
  /** `update_steps` calls seen, so their later updates (which may omit the name) stay plans. */
  private readonly stepsCalls = new Set<string>();

  constructor(private readonly cwd: string | null, private readonly storeImage?: StoreToolImage) {}

  push(update: AcpSessionUpdate): void {
    switch (update.sessionUpdate) {
      case "user_message_chunk": {
        this.flushAssistant();
        const text = update.content?.type === "text" && typeof update.content.text === "string" ? update.content.text : "";
        if (!this.openUser) {
          this.turnSeq += 1;
          this.currentTurnId = `agy-turn-${this.turnSeq}`;
          const id = `user:${this.currentTurnId}`;
          this.openUser = { id, text };
          const item: Item = { id, turnId: this.currentTurnId, status: "completed", kind: "userMessage", parts: [{ type: "text", text }] };
          this.put(item);
        } else {
          this.openUser.text += text;
          this.put({
            id: this.openUser.id,
            turnId: this.currentTurnId,
            status: "completed",
            kind: "userMessage",
            parts: [{ type: "text", text: this.openUser.text }],
          });
        }
        return;
      }
      case "agent_thought_chunk": {
        this.openUser = null;
        this.openAgent = null;
        const text = update.content?.type === "text" && typeof update.content.text === "string" ? update.content.text : "";
        if (!text) return;
        const key = str(update.messageId);
        if (!this.openThought || (key && this.openThought.messageKey && key !== this.openThought.messageKey)) {
          this.msgSeq += 1;
          const id = key ? `thought:${key}` : `thought:${this.currentTurnId}:${this.msgSeq}`;
          this.openThought = { id, messageKey: key, text };
        } else {
          this.openThought.text += text;
        }
        this.put({
          id: this.openThought.id,
          turnId: this.currentTurnId,
          status: "completed",
          kind: "reasoning",
          reasoning: this.openThought.text,
        });
        return;
      }
      case "agent_message_chunk": {
        this.openUser = null;
        this.openThought = null;
        const text = update.content?.type === "text" && typeof update.content.text === "string" ? update.content.text : "";
        if (!text) return;
        const key = str(update.messageId);
        if (!this.openAgent || (key && this.openAgent.messageKey && key !== this.openAgent.messageKey)) {
          this.msgSeq += 1;
          const id = key ? `msg:${key}` : `msg:${this.currentTurnId}:${this.msgSeq}`;
          this.openAgent = { id, messageKey: key, text };
        } else {
          this.openAgent.text += text;
        }
        this.put({
          id: this.openAgent.id,
          turnId: this.currentTurnId,
          status: "completed",
          kind: "agentMessage",
          text: this.openAgent.text,
        });
        return;
      }
      case "tool_call":
      case "tool_call_update": {
        this.openUser = null;
        this.flushAssistant();
        const tc = update as AcpToolCallPayload;
        if (!tc.toolCallId) return;
        if (this.stepsCalls.has(tc.toolCallId) || tc.name === STEPS_TOOL) {
          this.stepsCalls.add(tc.toolCallId);
          const steps = stepsToolPlan(tc);
          if (steps) this.put({ id: `plan:${this.currentTurnId}`, turnId: this.currentTurnId, status: "completed", kind: "plan", steps });
          return;
        }
        const existingIdx = this.byId.get(tc.toolCallId);
        const existing = existingIdx !== undefined ? this.items[existingIdx] : undefined;
        const mapped = mapToolCallItem(tc, this.currentTurnId, this.cwd, existing, this.storeImage);
        // Replayed tool calls from history are settled unless still explicitly marked failed/declined.
        const settled: Item = mapped.status === "inProgress" ? { ...mapped, status: "completed" } : mapped;
        this.put(settled);
        return;
      }
      case "plan": {
        this.openUser = null;
        this.flushAssistant();
        const id = `plan:${this.currentTurnId}`;
        this.put(mapPlanItem(id, this.currentTurnId, update.entries));
        return;
      }
      default:
        return;
    }
  }

  private flushAssistant(): void {
    this.openAgent = null;
    this.openThought = null;
  }

  private put(item: Item): void {
    const idx = this.byId.get(item.id);
    if (idx === undefined) {
      this.byId.set(item.id, this.items.length);
      this.items.push(item);
    } else {
      this.items[idx] = item;
    }
  }
}

// ── Rate limits (`agy usage --json`) ────────────────────────────────────────────────────────

interface AgyUsageBucket {
  id?: unknown;
  name?: unknown;
  window?: unknown;
  remaining_fraction?: unknown;
  reset_time?: unknown;
}

interface AgyUsageGroup {
  name?: unknown;
  buckets?: unknown;
}

/**
 * Parses `agy usage --json` output into a HIRD `RateLimitReport` (verified on `agy` 1.5.30).
 * Each group (`Gemini Models`, `Claude and GPT models`) carries `5h` and `weekly` buckets with
 * `remaining_fraction` (0–1) and optional ISO `reset_time`.
 */
export function parseAgyUsage(
  stdout: string,
  accountSeed: string,
  tierLabel: string | null,
  now: () => number = Date.now,
): RateLimitReport | null {
  let parsed: unknown;
  try {
    parsed = JSON.parse(stdout);
  } catch {
    return null;
  }
  const root = obj(parsed);
  const data = obj(obj(root.command).data);
  const groups = arr(data.groups).map((g) => obj(g) as AgyUsageGroup);
  if (groups.length === 0) return null;

  const windows: RateLimitWindow[] = [];
  for (const g of groups) {
    const scope = str(g.name);
    for (const raw of arr(g.buckets)) {
      const b = obj(raw) as AgyUsageBucket;
      const rem = num(b.remaining_fraction);
      if (rem === null) continue;
      const used = wholePercent((1 - rem) * 100);
      if (used === null) continue;
      const win = str(b.window);
      const id = str(b.id) ?? `${scope ?? "agy"}:${win ?? windows.length}`;
      const label = win === "5h" ? "5h" : win === "weekly" ? "weekly" : (str(b.name) ?? win ?? id);
      const windowMinutes = win === "5h" ? 300 : win === "weekly" ? 10080 : undefined;
      const resetsAt = str(b.reset_time);
      windows.push({
        id,
        label,
        ...(scope ? { scope } : {}),
        usedPercent: used,
        ...(resetsAt ? { resetsAt } : {}),
        ...(windowMinutes ? { windowMinutes } : {}),
      });
    }
  }
  if (windows.length === 0) return null;
  const key = accountKey("agy", [accountSeed]);
  const label = tierLabel ?? "Antigravity";
  const account: RateLimitAccount | null = key ? { key, label } : null;
  return { account, windows, at: nowIso(now()) };
}
