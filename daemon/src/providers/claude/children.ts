// The Claude Code processes a yaacd started, kept on disk (P385).
//
// yaacd runs one Claude Code process per live thread (through the Agent SDK). If yaacd dies
// without closing them (a crash, a SIGKILL), a process that was mid-turn keeps running — its
// parent is gone, but it finishes its turn and writes its session before it sees its input end.
// The next yaacd must know that process is its own: `claude agents` lists it as a live session
// holding the thread, and without this file it would be taken for another program (the thread
// read-only, Take over refused while it is busy). The file names each process by pid *and*
// start time, so a pid the system reused for something else is never taken as ours.

import * as fs from "node:fs";
import { execFileSync } from "node:child_process";
import { Persistence } from "../../util/persist.js";
import { inspectProcessPresence } from "../../util/process-inspection.js";
import { recoveryJson, recoveryObject, RecoveryError } from "../../util/recovery.js";

/** One Claude Code process yaacd started. */
export interface ChildEntry {
  pid: number;
  /** When the process started, as the system tells it (`/proc/<pid>/stat` field 22 on Linux). */
  start: string;
  /** The thread (Claude Code session id) it runs. */
  native: string;
  /** The turn it was running, or null while idle. */
  turnId: string | null;
  /** When yaacd recorded it (ISO). */
  at: string;
}

/** How yaacd looks at and signals processes. Tests pass a fake process table. */
export interface ProcessTable {
  /** The start time or definite absence. Inspection failures throw. */
  startTime(pid: number): string | null;
  kill(pid: number, signal: NodeJS.Signals): void;
}

export type ProcessIdentity = { state: "alive"; start: string } | { state: "gone"; reason: "absent" | "reused" } | { state: "unknown"; error: unknown };

export function inspectIdentity(procs: ProcessTable, pid: number, expected?: string): ProcessIdentity {
  try {
    const start = procs.startTime(pid);
    if (start === null) return { state: "gone", reason: "absent" };
    if (expected !== undefined && expected !== start) return { state: "gone", reason: "reused" };
    return { state: "alive", start };
  } catch (error) {
    return { state: "unknown", error };
  }
}

/** Returns null only for a confirmed absence or an exited process. */
export function systemStartTime(pid: number): string | null {
  if (!Number.isInteger(pid) || pid <= 0) throw new Error(`invalid process ID ${pid}`);
  if (process.platform === "linux") {
    try {
      const stat = fs.readFileSync(`/proc/${pid}/stat`, "utf8");
      // The command name (field 2) is in parentheses and may contain spaces: count after it.
      const commandEnd = stat.lastIndexOf(")");
      const rest = stat.slice(commandEnd + 2).split(" ");
      // rest[0] is field 3 (state); field 22 (starttime) is rest[19]. A zombie has ended.
      const started = rest[19];
      if (!stat.startsWith(`${pid} (`) || commandEnd < 0 || !started?.match(/^\d+$/)) {
        throw new Error(`could not verify process ${pid}'s start time`);
      }
      return rest[0] === "Z" || rest[0] === "X" ? null : started;
    } catch (error) {
      const code = (error as NodeJS.ErrnoException).code;
      if (code === "ESRCH" || (code === "ENOENT" && inspectProcessPresence(pid).state === "gone")) return null;
      throw error;
    }
  }
  try {
    const out = execFileSync("ps", ["-o", "lstart=", "-p", String(pid)], { encoding: "utf8", stdio: ["ignore", "pipe", "ignore"], timeout: 2000 }).trim();
    if (out) return out;
    throw new Error(`ps did not report a start time for process ${pid}`);
  } catch (error) {
    if (inspectProcessPresence(pid).state === "gone") return null;
    throw error;
  }
}

export const systemProcesses: ProcessTable = {
  startTime: systemStartTime,
  kill: (pid, signal) => process.kill(pid, signal),
};

export class ChildrenFile {
  private entries = new Map<number, ChildEntry>();

  constructor(
    readonly file: string,
    private readonly procs: ProcessTable,
    private readonly log: (line: string) => void = () => {},
    private readonly persistence = new Persistence(log),
  ) {}

  /**
   * Reads what a previous yaacd left. Entries whose process still runs with the same start
   * time are returned (its orphans) and kept; the rest are dropped.
   */
  load(): ChildEntry[] {
    const saved = recoveryJson<{ children: ChildEntry[] }>(this.file);
    if (saved === undefined) return [];
    if (!recoveryObject(saved) || !Array.isArray(saved.children) || !saved.children.every(isEntry) ||
      new Set(saved.children.map((entry) => entry.pid)).size !== saved.children.length) {
      throw new RecoveryError(this.file, "invalid Claude child ownership records");
    }
    const alive: ChildEntry[] = [];
    for (const e of saved.children) {
      const identity = inspectIdentity(this.procs, e.pid, e.start);
      if (identity.state === "unknown") {
        throw new RecoveryError(this.file, `could not verify Claude child PID ${e.pid}: ${identity.error}`, identity.error);
      }
      if (identity.state === "gone") continue;
      alive.push(e);
    }
    this.entries = new Map(alive.map((entry) => [entry.pid, entry]));
    if (alive.length !== saved.children.length) this.save();
    return alive;
  }

  /** Records ownership only when the process reports a start token. */
  add(pid: number, native: string, turnId: string | null): ProcessIdentity {
    const identity = inspectIdentity(this.procs, pid);
    if (identity.state === "alive") {
      this.entries.set(pid, { pid, start: identity.start, native, turnId, at: new Date().toISOString() });
      this.save();
    }
    return identity;
  }

  setTurn(pid: number, turnId: string | null): void {
    const e = this.entries.get(pid);
    if (!e || e.turnId === turnId) return;
    e.turnId = turnId;
    this.save();
  }

  remove(pid: number): void {
    if (this.entries.delete(pid)) this.save();
  }

  /** Compare the start token before acting on a PID obtained earlier. */
  inspect(pid: number): ProcessIdentity {
    const e = this.entries.get(pid);
    if (!e) return { state: "unknown", error: new Error(`Claude PID ${pid} has no verified ownership record`) };
    return inspectIdentity(this.procs, pid, e.start);
  }

  private save(): void {
    try {
      this.persistence.replaceSync(this.file, "claude/children.json", JSON.stringify({ children: [...this.entries.values()] }));
    } catch (e) {
      this.log(`could not write ${this.file}: ${(e as Error).message}`);
    }
  }
}

function isEntry(e: unknown): e is ChildEntry {
  if (!e || typeof e !== "object") return false;
  const r = e as Record<string, unknown>;
  return typeof r.pid === "number" && Number.isSafeInteger(r.pid) && r.pid > 0 && typeof r.start === "string" &&
    typeof r.native === "string" && (r.turnId === null || typeof r.turnId === "string");
}
