// Harness maintenance on the user's click (P633, *Proposed*; docs/04-providers.md).
//
// A provider adapter says which of the harness's own commands each action runs; this module
// only compares versions and reads a sign-in's output. `hirdd` runs the commands from
// `session/maintenance.ts`, and only when a client asks with an operation id: never by itself,
// from an agent, a schedule or a timer. It never installs a harness.

import type { MaintenanceAction } from "../protocol/generated/index.js";

/** One of the harness's own commands, with arguments HIRD builds (nothing from a message). */
export interface MaintenanceCommand {
  file: string;
  args: string[];
  env: NodeJS.ProcessEnv;
  /** How the confirmation shows it ("codex update"). */
  display: string;
  /** How long it may run before its outcome is uncertain. */
  timeoutMs: number;
  /** Sign-in only: how to read its output. */
  signIn?: {
    /** A one-time code the page asks for (device sign-in), on the output after the address. */
    userCode?: RegExp;
    /** The harness reads a code from its input that the page shows ("Paste code here"). */
    acceptsCode: boolean;
  };
}

/** The adapter's part: the command an action runs on this instance, or null when it has none. */
export type MaintenanceCommands = (action: MaintenanceAction) => MaintenanceCommand | null;

/** Numeric parts of a dotted version ("0.177.3-x86_64…" → [0, 177, 3]); null when it has none. */
export function versionParts(v: string | null | undefined): number[] | null {
  const m = /(\d+(?:\.\d+)*)/.exec(v ?? "");
  return m ? m[1]!.split(".").map(Number) : null;
}

/** Whether `a` is strictly newer than `b`; false when either cannot be read. */
export function newer(a: string | null | undefined, b: string | null | undefined): boolean {
  const x = versionParts(a);
  const y = versionParts(b);
  if (!x || !y) return false;
  for (let i = 0; i < Math.max(x.length, y.length); i++) {
    const d = (x[i] ?? 0) - (y[i] ?? 0);
    if (d !== 0) return d > 0;
  }
  return false;
}

// eslint-disable-next-line no-control-regex
const ANSI = /\u001b\[[0-9;?]*[ -/]*[@-~]/g;

/** Output as the user would read it in a terminal, without colour codes. */
export function plain(text: string): string {
  return text.replace(ANSI, "").replace(/\r/g, "");
}

/** The sign-in address and one-time code in what the harness has printed so far. */
export function readSignIn(output: string, userCode?: RegExp): { url: string | null; userCode: string | null } {
  const text = plain(output);
  const url = /https:\/\/[^\s"'<>]+/.exec(text)?.[0] ?? null;
  if (!url || !userCode) return { url, userCode: null };
  const after = text.slice(text.indexOf(url) + url.length);
  return { url, userCode: userCode.exec(after)?.[1] ?? null };
}

/** The last lines of an output, bounded, for the result shown to the user. */
export function tail(output: string, lines = 12, bytes = 4000): string {
  const kept = plain(output).split("\n").map((l) => l.trimEnd()).filter((l) => l.trim()).slice(-lines).join("\n");
  return kept.length > bytes ? kept.slice(kept.length - bytes) : kept;
}
