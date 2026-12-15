// Agent Client Protocol (ACP) stdio client and executable discovery for Antigravity (`agy acp`).
//
// `agy acp` speaks ACP v1 (newline-delimited JSON-RPC 2.0 over stdin/stdout). Verified against
// `agy` 1.5.30 (`Antigravity ACP Server`). All external I/O goes through `AcpClient` and `Exec`
// seams so tests never touch a real `agy` binary.

import { execFile, spawn, type ChildProcess } from "node:child_process";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { windowsExecutable } from "../windows-executable.js";

/** Environment variable that overrides the `agy` binary path. */
export const AGY_EXECUTABLE_VAR = "HIRD_AGY_EXECUTABLE";

/** Environment variable for a custom AGY harness home (maps to `--gemini-dir` + `--app-data-dir`). */
export const AGY_HOME_VAR = "HIRD_AGY_HOME";

/** ACP JSON-RPC error code for missing or expired authentication. */
export const ACP_ERR_AUTH_REQUIRED = -32000;

/** ACP JSON-RPC error code for an unknown or foreign session id. */
export const ACP_ERR_SESSION_NOT_FOUND = -32002;

// ── ACP wire shapes (verified against `agy` 1.5.30) ─────────────────────────────────────────

export type AcpRpcId = number | string;

export interface AcpAuthMethod {
  id: string;
  name?: string;
  description?: string;
}

export interface AcpAgentCapabilities {
  loadSession?: boolean;
  load_session?: boolean;
  promptCapabilities?: {
    image?: boolean;
    audio?: boolean;
    embeddedContext?: boolean;
  };
  sessionCapabilities?: {
    list?: Record<string, unknown>;
    load?: Record<string, unknown>;
    resume?: Record<string, unknown>;
    fork?: Record<string, unknown>;
    close?: Record<string, unknown>;
    additionalDirectories?: Record<string, unknown>;
  };
  mcpCapabilities?: {
    http?: boolean;
    sse?: boolean;
  };
  _meta?: {
    antigravity?: {
      tier?: boolean;
      systemPrompt?: { append?: boolean };
      autoReview?: boolean;
      turnUsage?: boolean;
    };
  };
}

export interface AcpInitializeResult {
  protocolVersion?: number;
  agentCapabilities?: AcpAgentCapabilities;
  agentInfo?: { name?: string; version?: string };
  authMethods?: AcpAuthMethod[];
}

export interface AcpMcpServerStdio {
  name: string;
  command: string;
  args: string[];
  env: Array<{ name: string; value: string }>;
}

export interface AcpModelEntry {
  modelId: string;
  name?: string;
  description?: string | null;
}

export interface AcpModelsState {
  availableModels?: AcpModelEntry[];
  currentModelId?: string;
}

export interface AcpModeEntry {
  id: string;
  name?: string;
  description?: string | null;
}

export interface AcpModesState {
  currentModeId?: string;
  availableModes?: AcpModeEntry[];
}

export interface AcpConfigOptionValue {
  value: string;
  name?: string;
  description?: string | null;
}

export interface AcpConfigOption {
  id: string;
  name?: string;
  category?: string;
  type?: string;
  currentValue?: string;
  options?: AcpConfigOptionValue[];
}

export interface AcpSessionMeta {
  antigravity?: {
    tier?: { name?: string; id?: string; upgradeUri?: string };
  };
}

export interface AcpSessionOpenResult {
  sessionId: string;
  models?: AcpModelsState;
  modes?: AcpModesState;
  configOptions?: AcpConfigOption[];
  _meta?: AcpSessionMeta;
}

export interface AcpSessionInfo {
  sessionId: string;
  cwd?: string;
  title?: string | null;
  updatedAt?: string;
  createdAt?: string;
  _meta?: Record<string, unknown>;
}

export interface AcpSessionListResult {
  sessions?: AcpSessionInfo[];
  nextCursor?: string | null;
}

export interface AcpTurnUsage {
  inputTokens?: number;
  outputTokens?: number;
  cachedReadTokens?: number;
  cachedWriteTokens?: number;
  thoughtTokens?: number;
  totalTokens?: number;
}

export interface AcpPromptResult {
  stopReason?: string;
  usage?: AcpTurnUsage;
}

export type AcpContentBlock =
  | { type: "text"; text: string }
  | { type: "image"; data: string; mimeType: string }
  | { type: "audio"; data: string; mimeType: string }
  | { type: "resource_link"; uri: string; name?: string; mimeType?: string };

export interface AcpToolCallContentText {
  type: "content";
  content?: { type?: string; text?: string; data?: string; mimeType?: string };
}

export interface AcpToolCallContentDiff {
  type: "diff";
  path?: string;
  oldText?: string | null;
  newText?: string;
}

export type AcpToolCallContent = AcpToolCallContentText | AcpToolCallContentDiff | Record<string, unknown>;

export interface AcpToolCallLocation {
  path?: string;
  line?: number;
}

export interface AcpToolCallPayload {
  toolCallId: string;
  name?: string;
  title?: string;
  kind?: string;
  status?: string;
  args?: Record<string, unknown>;
  rawInput?: unknown;
  rawOutput?: unknown;
  content?: AcpToolCallContent[];
  locations?: AcpToolCallLocation[];
}

export interface AcpPlanEntry {
  content?: string;
  priority?: string;
  status?: string;
}

export interface AcpAvailableCommand {
  name: string;
  description?: string;
  input?: { hint?: string };
}

export type AcpSessionUpdate =
  | { sessionUpdate: "user_message_chunk"; content?: { type?: string; text?: string; data?: string; mimeType?: string }; messageId?: string }
  | { sessionUpdate: "agent_message_chunk"; content?: { type?: string; text?: string }; messageId?: string }
  | { sessionUpdate: "agent_thought_chunk"; content?: { type?: string; text?: string }; messageId?: string }
  | ({ sessionUpdate: "tool_call" } & AcpToolCallPayload)
  | ({ sessionUpdate: "tool_call_update" } & AcpToolCallPayload)
  | { sessionUpdate: "plan"; entries?: AcpPlanEntry[] }
  | { sessionUpdate: "available_commands_update"; availableCommands?: AcpAvailableCommand[] }
  | { sessionUpdate: "current_mode_update"; currentModeId?: string }
  | { sessionUpdate: "config_option_update"; configOptions?: AcpConfigOption[] }
  | { sessionUpdate: "session_info_update"; title?: string | null; updatedAt?: string }
  | { sessionUpdate: "usage_update"; used?: number; size?: number; _meta?: { antigravity?: { turnUsage?: AcpTurnUsage } } };

export interface AcpPermissionOption {
  optionId: string;
  name?: string;
  kind?: "allow_once" | "allow_always" | "reject_once" | "reject_always" | string;
}

export interface AcpPermissionRequestParams {
  sessionId: string;
  toolCall?: AcpToolCallPayload;
  options?: AcpPermissionOption[];
}

export interface AcpElicitationRequestParams {
  sessionId?: string;
  toolCallId?: string;
  mode?: string;
  message?: string;
  requestedSchema?: Record<string, unknown>;
}

// ── Errors and client abstraction ───────────────────────────────────────────────────────────

export class AcpRpcError extends Error {
  constructor(
    readonly code: number,
    message: string,
    readonly data?: unknown,
  ) {
    super(message);
    this.name = "AcpRpcError";
  }
}

export interface AcpServerRequest {
  readonly id: AcpRpcId;
  readonly method: string;
  readonly params: unknown;
  reply(result: unknown): void;
  fail(code: number, message: string, data?: unknown): void;
}

export interface AcpClient {
  request<T = unknown>(method: string, params?: unknown, timeoutMs?: number): Promise<T>;
  notify(method: string, params?: unknown): void;
  onNotification(listener: (method: string, params: unknown) => void): () => void;
  onRequest(listener: (req: AcpServerRequest) => void): () => void;
  onClose(listener: (error?: Error) => void): () => void;
  readonly closed: boolean;
  close(): Promise<void>;
}

export interface ExecResult {
  code: number | null;
  stdout: string;
  stderr: string;
  spawnError?: string | null;
}

export type Exec = (file: string, args: string[], env: NodeJS.ProcessEnv, timeoutMs: number) => Promise<ExecResult>;

export const realExec: Exec = (file, args, env, timeoutMs) =>
  new Promise((resolve) => {
    execFile(file, args, { env, timeout: timeoutMs, maxBuffer: 4 * 1024 * 1024, windowsHide: true }, (err, stdout, stderr) => {
      const e = err as (NodeJS.ErrnoException & { code?: string | number }) | null;
      if (e && typeof e.code === "string" && (e.code === "ENOENT" || e.code === "EACCES")) {
        resolve({ code: null, stdout: String(stdout ?? ""), stderr: String(stderr ?? ""), spawnError: e.code });
        return;
      }
      const code = e ? (typeof e.code === "number" ? e.code : 1) : 0;
      resolve({ code, stdout: String(stdout ?? ""), stderr: String(stderr ?? "") });
    });
  });

// ── Executable discovery & environment ──────────────────────────────────────────────────────

function isExecutableFile(p: string): boolean {
  try {
    if (!fs.statSync(p).isFile()) return false;
    if (process.platform !== "win32") fs.accessSync(p, fs.constants.X_OK);
    return true;
  } catch {
    return false;
  }
}

/**
 * Finds the installed `agy` executable: an explicit override (`HIRD_AGY_EXECUTABLE`), then
 * `PATH`, then standard install locations (`~/.local/bin`, `~/.gemini/antigravity-cli/bin`),
 * since non-login SSH and WSL shells often omit `~/.local/bin` (P130).
 */
export function findAgyExecutable(env: NodeJS.ProcessEnv, explicitOverride?: string | null): string | null {
  const explicit = explicitOverride ?? env[AGY_EXECUTABLE_VAR];
  if (explicit) return isExecutableFile(explicit) ? explicit : null;
  const home = env.HOME ?? env.USERPROFILE;
  const launcherDirs = home ? [path.join(home, ".local", "bin"), path.join(home, ".gemini", "antigravity-cli", "bin")] : [];
  if (process.platform === "win32") {
    return windowsExecutable(env, "agy.exe", launcherDirs, [], "Antigravity/*/agy.exe");
  }
  const dirs = (env.PATH ?? env.Path ?? "").split(path.delimiter).filter(Boolean);
  dirs.push(...launcherDirs);
  for (const dir of dirs) {
    const candidate = path.join(dir, "agy");
    if (isExecutableFile(candidate)) return candidate;
  }
  return null;
}

/** Default AGY app data directory (`~/.gemini/antigravity-cli`). */
export function defaultAgyHome(env: NodeJS.ProcessEnv): string {
  return path.join(env.HOME ?? env.USERPROFILE ?? os.homedir(), ".gemini", "antigravity-cli");
}

/** Environment for `agy` child processes: daemon env + instance overrides, without `HIRD_*` vars. */
export function agyChildEnv(base: NodeJS.ProcessEnv, extra: Record<string, string> | undefined, executable?: string | null): NodeJS.ProcessEnv {
  const env: NodeJS.ProcessEnv = { ...base, ...(extra ?? {}) };
  for (const k of Object.keys(env)) if (k.startsWith("HIRD_")) delete env[k];
  if (executable) {
    const binDir = path.dirname(executable);
    const key = process.platform === "win32" && !("PATH" in env) && "Path" in env ? "Path" : "PATH";
    const cur = env[key] ?? "";
    const parts = cur.split(path.delimiter).filter(Boolean);
    if (!parts.includes(binDir)) env[key] = cur ? `${cur}${path.delimiter}${binDir}` : binDir;
  }
  return env;
}

/** CLI flags to point `agy acp` at a custom home directory (when it differs from the default). */
export function agyHomeArgs(homeDir: string | null | undefined, env: NodeJS.ProcessEnv): string[] {
  if (!homeDir) return [];
  const resolved = path.resolve(homeDir);
  const def = path.resolve(defaultAgyHome(env));
  if (resolved === def) return [];
  const parent = path.dirname(resolved);
  const base = path.basename(resolved);
  if (!base || parent === resolved) return [];
  return ["--gemini-dir", parent, "--app-data-dir", base];
}

// ── Stdio JSON-RPC 2.0 client ───────────────────────────────────────────────────────────────

interface PendingRequest {
  method: string;
  resolve(value: unknown): void;
  reject(error: unknown): void;
  timer?: NodeJS.Timeout;
}

export interface SpawnAcpOptions {
  executable: string;
  args: string[];
  env: NodeJS.ProcessEnv;
  log?: (line: string) => void;
}

export class StdioAcpClient implements AcpClient {
  private readonly child: ChildProcess;
  private nextId = 1;
  private pending = new Map<number, PendingRequest>();
  private notifListeners = new Set<(method: string, params: unknown) => void>();
  private requestListeners = new Set<(req: AcpServerRequest) => void>();
  private closeListeners = new Set<(error?: Error) => void>();
  private buf = "";
  private stderrTail: string[] = [];
  private _closed = false;
  private closing = false;
  private exitPromise: Promise<void>;

  constructor(private readonly opts: SpawnAcpOptions) {
    this.child = spawn(opts.executable, opts.args, {
      stdio: ["pipe", "pipe", "pipe"],
      env: opts.env,
      windowsHide: true,
    });
    this.exitPromise = new Promise((resolve) => {
      this.child.once("exit", (code, signal) => {
        const tail = this.stderrTail.join("").trim();
        const detail = tail ? `: ${tail.slice(-300)}` : "";
        const err = this.closing ? undefined : new Error(`agy acp exited (${signal ?? code ?? "unknown"})${detail}`);
        this.finishClose(err);
        resolve();
      });
      this.child.once("error", (err) => {
        this.finishClose(err);
        resolve();
      });
    });

    this.child.stdout?.setEncoding("utf8");
    this.child.stdout?.on("data", (chunk: string) => this.onData(chunk));
    this.child.stderr?.setEncoding("utf8");
    this.child.stderr?.on("data", (chunk: string) => {
      this.stderrTail.push(chunk);
      if (this.stderrTail.length > 20) this.stderrTail.shift();
    });
    this.child.stdin?.on("error", () => {
      // Handled by exit/error events.
    });
  }

  get closed(): boolean {
    return this._closed;
  }

  private writeJson(payload: unknown): void {
    if (this._closed || !this.child.stdin || this.child.stdin.destroyed) {
      throw new Error("agy acp transport is closed");
    }
    this.child.stdin.write(`${JSON.stringify(payload)}\n`);
  }

  request<T = unknown>(method: string, params?: unknown, timeoutMs?: number): Promise<T> {
    if (this._closed) return Promise.reject(new Error(`agy acp is closed (${method})`));
    const id = this.nextId++;
    return new Promise<T>((resolve, reject) => {
      const entry: PendingRequest = {
        method,
        resolve: resolve as (value: unknown) => void,
        reject,
      };
      if (timeoutMs && timeoutMs > 0) {
        entry.timer = setTimeout(() => {
          if (!this.pending.delete(id)) return;
          reject(new Error(`agy acp request timed out: ${method}`));
        }, timeoutMs);
        entry.timer.unref?.();
      }
      this.pending.set(id, entry);
      try {
        this.writeJson({ jsonrpc: "2.0", id, method, ...(params !== undefined ? { params } : {}) });
      } catch (e) {
        this.pending.delete(id);
        if (entry.timer) clearTimeout(entry.timer);
        reject(e);
      }
    });
  }

  notify(method: string, params?: unknown): void {
    if (this._closed) return;
    try {
      this.writeJson({ jsonrpc: "2.0", method, ...(params !== undefined ? { params } : {}) });
    } catch {
      // Notifications are best-effort once closing.
    }
  }

  onNotification(listener: (method: string, params: unknown) => void): () => void {
    this.notifListeners.add(listener);
    return () => this.notifListeners.delete(listener);
  }

  onRequest(listener: (req: AcpServerRequest) => void): () => void {
    this.requestListeners.add(listener);
    return () => this.requestListeners.delete(listener);
  }

  onClose(listener: (error?: Error) => void): () => void {
    this.closeListeners.add(listener);
    return () => this.closeListeners.delete(listener);
  }

  async close(): Promise<void> {
    if (this._closed) return;
    this.closing = true;
    try {
      this.child.stdin?.end();
    } catch {
      // Ignore broken pipe on close.
    }
    try {
      this.child.kill("SIGTERM");
    } catch {
      // Already exited.
    }
    const force = setTimeout(() => {
      if (!this._closed) {
        try {
          this.child.kill("SIGKILL");
        } catch {
          // Already exited.
        }
      }
    }, 3000);
    force.unref?.();
    await this.exitPromise;
    clearTimeout(force);
  }

  private onData(chunk: string): void {
    this.buf += chunk;
    let nl: number;
    while ((nl = this.buf.indexOf("\n")) >= 0) {
      const line = this.buf.slice(0, nl).replace(/\r$/, "");
      this.buf = this.buf.slice(nl + 1);
      if (!line.trim()) continue;
      let parsed: unknown;
      try {
        parsed = JSON.parse(line);
      } catch {
        this.opts.log?.(`agy acp: ignoring non-JSON stdout line (${line.slice(0, 120)})`);
        continue;
      }
      if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) continue;
      this.dispatch(parsed as Record<string, unknown>);
    }
  }

  private dispatch(msg: Record<string, unknown>): void {
    const hasId = msg.id !== undefined && msg.id !== null;
    const method = typeof msg.method === "string" ? msg.method : null;

    // Server -> client request
    if (hasId && method) {
      const id = msg.id as AcpRpcId;
      let settled = false;
      const req: AcpServerRequest = {
        id,
        method,
        params: msg.params,
        reply: (result) => {
          if (settled || this._closed) return;
          settled = true;
          try {
            this.writeJson({ jsonrpc: "2.0", id, result });
          } catch {
            // Closed while replying.
          }
        },
        fail: (code, message, data) => {
          if (settled || this._closed) return;
          settled = true;
          try {
            this.writeJson({ jsonrpc: "2.0", id, error: { code, message, ...(data !== undefined ? { data } : {}) } });
          } catch {
            // Closed while replying.
          }
        },
      };
      if (this.requestListeners.size === 0) {
        req.fail(-32601, `method not handled: ${method}`);
        return;
      }
      for (const listener of [...this.requestListeners]) listener(req);
      return;
    }

    // Response to our client -> server request
    if (hasId && !method) {
      const id = Number(msg.id);
      const entry = this.pending.get(id);
      if (!entry) return;
      this.pending.delete(id);
      if (entry.timer) clearTimeout(entry.timer);
      if (msg.error && typeof msg.error === "object") {
        const err = msg.error as { code?: unknown; message?: unknown; data?: unknown };
        const code = typeof err.code === "number" ? err.code : -32603;
        const text = typeof err.message === "string" ? err.message : "ACP error";
        entry.reject(new AcpRpcError(code, text, err.data));
      } else {
        entry.resolve(msg.result);
      }
      return;
    }

    // Server -> client notification
    if (method) {
      for (const listener of [...this.notifListeners]) listener(method, msg.params);
    }
  }

  private finishClose(error?: Error): void {
    if (this._closed) return;
    this._closed = true;
    const err = error ?? new Error("agy acp closed");
    for (const [id, entry] of this.pending) {
      this.pending.delete(id);
      if (entry.timer) clearTimeout(entry.timer);
      entry.reject(err);
    }
    for (const listener of [...this.closeListeners]) listener(error);
  }
}
