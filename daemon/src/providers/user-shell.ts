// Running a `!command` from the composer in hirdd itself (P344), for a harness that has no
// programmatic `!` of its own (Claude Code: docs/research/user-shell-commands-claude.md). The
// command runs on the target, in the thread's folder, with the target user's shell, outside
// any sandbox — as the harness's own `!` does.

import { execFile, spawn } from "node:child_process";
import path from "node:path";
import { cutUtf16 } from "../protocol/json.js";

/** Claude Code's Bash tool default (`BASH_DEFAULT_TIMEOUT_MS`). */
export const USER_SHELL_TIMEOUT_MS = 120_000;
/** Claude Code's default `bashOutputMaxChars`: what the model is given of each stream. */
export const USER_SHELL_MAX_CHARS = 30_000;
/** After a kill, how long the output pipes may stay open once the shell itself has exited. */
const KILL_GRACE_MS = 2_000;

export interface UserShellResult {
  stdout: string;
  stderr: string;
  /** The exit status; 124 after the timeout, 130 when stopped, 128 + n for another signal. */
  exitCode: number;
  durationMs: number;
  timedOut: boolean;
  stopped: boolean;
  /** Characters of each stream beyond what was kept. */
  dropped: { stdout: number; stderr: number };
}

export interface UserShellOptions {
  command: string;
  cwd: string;
  env: NodeJS.ProcessEnv;
  timeoutMs?: number;
  /** Live output, in order, both streams. */
  onOutput?: (chunk: string) => void;
  /** Stop: ends the command (its whole process group). */
  signal?: AbortSignal;
  /** What is kept of each stream for the record (default USER_SHELL_MAX_CHARS). */
  keepChars?: number;
}

/** The target user's shell and how to give it one command line. */
export function userShell(env: NodeJS.ProcessEnv, platform: NodeJS.Platform = process.platform): { file: string; args: (command: string) => string[] } {
  if (platform === "win32") {
    const file = env.ComSpec || env.COMSPEC || "cmd.exe";
    return { file, args: (c) => ["/d", "/s", "/c", c] };
  }
  const file = env.SHELL && env.SHELL.startsWith("/") ? env.SHELL : "/bin/sh";
  return { file, args: (c) => ["-c", c] };
}

const SIGNALS: Record<string, number> = { SIGHUP: 1, SIGINT: 2, SIGQUIT: 3, SIGKILL: 9, SIGTERM: 15 };

/** Runs one command line to its end (or its timeout, or Stop). Never throws for the command's own failure. */
export function runUserShell(o: UserShellOptions): Promise<UserShellResult> {
  const keep = o.keepChars ?? USER_SHELL_MAX_CHARS;
  const shell = userShell(o.env);
  const started = Date.now();
  return new Promise<UserShellResult>((resolve) => {
    const out = { stdout: "", stderr: "" };
    const dropped = { stdout: 0, stderr: 0 };
    let timedOut = false;
    let stopped = false;
    let settled = false;
    const child = spawn(shell.file, shell.args(o.command), {
      cwd: o.cwd,
      env: o.env,
      stdio: ["ignore", "pipe", "pipe"],
      detached: process.platform !== "win32",
      windowsHide: true,
    });
    let grace: NodeJS.Timeout | null = null;
    let exited: { code: number | null; signal: NodeJS.Signals | null } | null = null;
    // Killed, a process that left the group (or survived taskkill) may keep the pipes open:
    // once the shell has exited, the command ends after a short grace instead of waiting.
    const armGrace = () => {
      if (grace || !exited || !(timedOut || stopped)) return;
      const { code, signal } = exited;
      grace = setTimeout(() => {
        child.stdout?.destroy();
        child.stderr?.destroy();
        finish(code, signal);
      }, KILL_GRACE_MS);
      grace.unref();
    };
    const kill = () => {
      try {
        if (child.pid && process.platform !== "win32") process.kill(-child.pid, "SIGKILL");
        else if (child.pid && !exited) {
          // Killing cmd.exe alone leaves what it started holding the output pipes.
          const taskkill = path.join(process.env.SystemRoot ?? "C:\\Windows", "System32", "taskkill.exe");
          execFile(taskkill, ["/pid", String(child.pid), "/T", "/F"], { windowsHide: true }, (error) => {
            if (error) try { child.kill("SIGKILL"); } catch { /* already gone */ }
          });
        } else child.kill("SIGKILL");
      } catch {
        /* already gone */
      }
      armGrace();
    };
    const timer = setTimeout(() => {
      timedOut = true;
      kill();
    }, o.timeoutMs ?? USER_SHELL_TIMEOUT_MS);
    timer.unref();
    const onAbort = () => {
      stopped = true;
      kill();
    };
    if (o.signal?.aborted) onAbort();
    else o.signal?.addEventListener("abort", onAbort, { once: true });
    const full = { stdout: false, stderr: false };
    const take = (stream: "stdout" | "stderr") => (text: string) => {
      o.onOutput?.(text);
      // Once cut, nothing more is kept (a later chunk would follow the cut out of order).
      const room = full[stream] ? 0 : Math.max(0, keep - out[stream].length);
      const kept = cutUtf16(text, room);
      if (kept.length < text.length) full[stream] = true;
      out[stream] += kept;
      dropped[stream] += text.length - kept.length;
    };
    // A string decoder keeps a character split across two chunks whole.
    child.stdout!.setEncoding("utf8");
    child.stderr!.setEncoding("utf8");
    child.stdout!.on("data", take("stdout"));
    child.stderr!.on("data", take("stderr"));
    const finish = (code: number | null, signal: NodeJS.Signals | null, error?: Error) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      if (grace) clearTimeout(grace);
      o.signal?.removeEventListener("abort", onAbort);
      if (error) out.stderr += `${out.stderr && !out.stderr.endsWith("\n") ? "\n" : ""}${error.message}`;
      // Windows reports exit codes unsigned (0xC0000005 is 3221225477): as a signed 32-bit
      // value, the convention there and what the wire's `exitCode` (an i32) can carry.
      const exitCode = timedOut ? 124 : stopped ? 130 : code !== null ? code | 0 : signal ? 128 + (SIGNALS[signal] ?? 0) : error ? 127 : -1;
      resolve({ stdout: out.stdout, stderr: out.stderr, exitCode, durationMs: Date.now() - started, timedOut, stopped, dropped });
    };
    child.on("error", (e) => finish(null, null, e));
    child.on("exit", (code, signal) => {
      exited = { code, signal };
      armGrace();
    });
    child.on("close", (code, signal) => finish(code, signal));
  });
}

/** Removes ANSI escape sequences and resolves carriage-return overwrites (progress bars). */
export function stripAnsi(text: string): string {
  const plain = text
    // CSI … final byte; OSC … BEL or ST; two-byte escapes.
    .replace(/\u001b\[[0-?]*[ -/]*[@-~]/g, "")
    .replace(/\u001b\][^\u0007\u001b]*(?:\u0007|\u001b\\)/g, "")
    .replace(/\u001b[@-Z\\-_]/g, "")
    .replace(/\r\n/g, "\n");
  return plain
    .split("\n")
    .map((line) => {
      const i = line.lastIndexOf("\r");
      return i < 0 ? line : line.slice(i + 1);
    })
    .join("\n");
}

/** XML-escapes command output as Claude Code does (`&`, `<`, `>`). */
export function escapeXmlText(text: string): string {
  return text.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
}

/**
 * The two text blocks Claude Code's own `!` writes (docs/research/user-shell-commands-claude.md):
 * `<bash-input>` with the command as typed (not escaped), then the escaped output of each
 * stream and the exit code. Output is ANSI-stripped and capped at `USER_SHELL_MAX_CHARS` per
 * stream, with the truncation note Claude Code's own headless runner uses.
 */
export function bashMarkup(command: string, r: Pick<UserShellResult, "stdout" | "stderr" | "exitCode" | "dropped" | "timedOut">): [string, string] {
  const stream = (text: string, dropped: number) => {
    let t = stripAnsi(text);
    let more = dropped;
    if (t.length > USER_SHELL_MAX_CHARS) {
      more += t.length - USER_SHELL_MAX_CHARS;
      t = cutUtf16(t, USER_SHELL_MAX_CHARS);
    }
    return escapeXmlText(more > 0 ? `${t}\n[output truncated: ${more} more characters not shown]` : t);
  };
  let stderr = r.stderr;
  if (r.timedOut) stderr += `${stderr && !stderr.endsWith("\n") ? "\n" : ""}Command timed out after ${USER_SHELL_TIMEOUT_MS / 1000} s and was stopped.`;
  return [
    `<bash-input>${command}</bash-input>`,
    `<bash-stdout>${stream(r.stdout, r.dropped.stdout)}</bash-stdout><bash-stderr>${stream(stderr, r.dropped.stderr)}</bash-stderr><bash-exit-code>${r.exitCode}</bash-exit-code>`,
  ];
}
