// Which HIRD thread is behind the load on this machine (resource-pressure-attribution).
// PSI says the machine is contended, not by whom. A thread's background jobs keep running
// after its turn ends, so "is a turn active" is not evidence of cost: the processes are.
// Linux only; read from /proc, only while pressure is elevated or an incident is open.
import { readdir, readFile, readlink } from "node:fs/promises";
import os from "node:os";
import path from "node:path";

/** USER_HZ: /proc reports CPU time in these ticks on every Linux architecture. */
const TICKS_PER_SECOND = 100;
const PAGE_BYTES = 4096;
/** A process below this share of one core (percent) is not worth naming. */
const HEAVY_CPU = 5;
const HEAVY_RSS_BYTES = 256 * 1024 * 1024;
const SHELLS = new Set(["sh", "bash", "dash", "zsh", "fish", "ksh", "busybox"]);
const READ_BATCH = 128;

export interface ProcEntry {
  ppid: number;
  /** Start time (field 22): a pid reused for another process is never taken for the old one. */
  start: string;
  comm: string;
  /** utime + stime, in ticks. */
  ticks: number;
  rssBytes: number;
}

export interface ProcSnapshot {
  at: number;
  procs: Map<number, ProcEntry>;
}

export function parseStat(text: string): ({ pid: number } & ProcEntry) | undefined {
  const open = text.indexOf(" (");
  const close = text.lastIndexOf(")");
  if (open < 0 || close < open) return undefined;
  const pid = Number(text.slice(0, open));
  const rest = text.slice(close + 2).split(" ");
  // rest[0] is field 3 (state); field n is rest[n - 3].
  const ppid = Number(rest[1]);
  const ticks = Number(rest[11]) + Number(rest[12]);
  const start = rest[19];
  const rss = Number(rest[21]);
  if (!Number.isInteger(pid) || !Number.isInteger(ppid) || !Number.isFinite(ticks) || !start) return undefined;
  return { pid, ppid, start, comm: text.slice(open + 2, close), ticks, rssBytes: Number.isFinite(rss) ? rss * PAGE_BYTES : 0 };
}

export async function readProcSnapshot(root = "/proc"): Promise<ProcSnapshot> {
  const names = (await readdir(root)).filter(name => /^\d+$/.test(name));
  const procs = new Map<number, ProcEntry>();
  for (let i = 0; i < names.length; i += READ_BATCH) {
    await Promise.all(names.slice(i, i + READ_BATCH).map(async name => {
      const parsed = await readFile(path.join(root, name, "stat"), "utf8").then(parseStat, () => undefined);
      if (parsed) {
        const { pid, ...entry } = parsed;
        procs.set(pid, entry);
      }
    }));
  }
  return { at: performance.now(), procs };
}

export interface ThreadLoad {
  threadId: string;
  /** Percent of one core over the last interval (1600 = sixteen cores). */
  cpu: number;
  rssBytes: number;
  /** "process": its harness marked or started the process. "folder": runs in its folder. */
  how: "process" | "folder";
  /** Top jobs, heaviest first, e.g. `cmake --build deps/build -- -k 0 (cc1plus ×14)`. */
  jobs: string[];
}

export interface LoadReport {
  threads: ThreadLoad[];
  /** CPU percent (of one core) no HIRD thread accounts for. */
  unattributedCpu: number;
  totalCpu: number;
  /** Folders whose load matched too many threads to name one. */
  crowdedFolders: { folder: string; threads: number; cpu: number }[];
}

export interface AttributionInput {
  /** Harness process pid → HIRD thread id, for providers with one process per conversation. */
  roots: ReadonlyMap<number, string>;
  /** Working folders of the threads that may be using them. */
  folders: readonly { threadId: string; cwd: string }[];
  /** Environment variables harnesses set on the commands they run, naming the conversation;
   *  most specific first. They survive nohup, setsid and reparenting, unlike the tree. */
  envKeys?: readonly string[];
  /** The HIRD thread a harness's `key=value` mark names, if any. */
  threadOfEnv?(key: string, value: string): string | undefined;
  /** Pid of this daemon: never taken as a job. */
  self?: number;
  home?: string;
}

export interface ProcReader {
  cwd(pid: number): Promise<string | null>;
  cmdline(pid: number): Promise<string | null>;
  /** Only the named variables of the process's initial environment. */
  environ(pid: number, keys: readonly string[]): Promise<Map<string, string> | null>;
}

const SECRETISH = /(token|secret|passw|pwd|api[-_]?key|auth|bearer|cookie|credential|private[-_]?key)/i;

/** Command lines go into an agent prompt and so to its model provider: drop what may be a
 *  credential (a secret-looking `name=value`, the value after a secret-looking flag or `-H`). */
export function redactCommand(line: string): string {
  const words = line.split(" ");
  return words.map((word, i) => {
    const prev = i > 0 ? words[i - 1]! : "";
    if (/^-H$|^--header$/.test(prev) || (prev.startsWith("-") && SECRETISH.test(prev) && !prev.includes("="))) return "…";
    const eq = word.indexOf("=");
    if (eq > 0 && SECRETISH.test(word.slice(0, eq))) return `${word.slice(0, eq + 1)}…`;
    if (/^[A-Za-z][a-z]+:\/\/[^/\s]*:[^@/\s]*@/.test(word)) return word.replace(/:\/\/[^/\s]*@/, "://…@");
    return word;
  }).join(" ");
}

export const systemProcReader: ProcReader = {
  cwd: pid => readlink(`/proc/${pid}/cwd`).catch(() => null),
  cmdline: pid => readFile(`/proc/${pid}/cmdline`, "utf8")
    .then(text => text.split("\0").filter(Boolean).join(" ") || null, () => null),
  environ: (pid, keys) => readFile(`/proc/${pid}/environ`, "utf8").then(text => {
    const found = new Map<string, string>();
    for (const entry of text.split("\0")) {
      const eq = entry.indexOf("=");
      if (eq > 0 && keys.includes(entry.slice(0, eq))) found.set(entry.slice(0, eq), entry.slice(eq + 1));
    }
    return found;
  }, () => null),
};

/** Folder `cwd` is under `folder`, which is specific enough to name a thread. */
function within(cwd: string, folder: string): boolean {
  return cwd === folder || cwd.startsWith(folder.endsWith("/") ? folder : `${folder}/`);
}

export async function attributeLoad(prev: ProcSnapshot, cur: ProcSnapshot, input: AttributionInput,
  reader: ProcReader = systemProcReader): Promise<LoadReport> {
  const seconds = Math.max((cur.at - prev.at) / 1000, 0.001);
  const cpuOf = new Map<number, number>();
  let totalCpu = 0;
  for (const [pid, e] of cur.procs) {
    const before = prev.procs.get(pid);
    const delta = before && before.start === e.start ? e.ticks - before.ticks : 0;
    if (delta <= 0) continue;
    const cpu = delta / TICKS_PER_SECOND / seconds * 100;
    cpuOf.set(pid, cpu);
    totalCpu += cpu;
  }
  const home = input.home ?? os.homedir();
  const cwds = new Map<number, Promise<string | null>>();
  const cwdOf = (pid: number) => {
    let known = cwds.get(pid);
    if (!known) cwds.set(pid, known = reader.cwd(pid));
    return known;
  };
  const folders = input.folders.filter(f => f.cwd && f.cwd !== "/" && path.resolve(f.cwd) !== path.resolve(home));

  // The chain from a process up to (not including) pid 1, nearest first.
  const chain = (pid: number): number[] => {
    const out: number[] = [];
    const seen = new Set<number>();
    for (let p = pid; p > 1 && !seen.has(p); p = cur.procs.get(p)?.ppid ?? 0) {
      seen.add(p);
      out.push(p);
      if (!cur.procs.has(p)) break;
    }
    return out;
  };
  // The outermost non-shell process below `stop` names the job better than a compiler does.
  const jobOf = (up: number[], stopAt: number): number => {
    let job = up[0]!;
    for (const p of up.slice(0, stopAt)) {
      const comm = cur.procs.get(p)?.comm ?? "";
      if (!SHELLS.has(comm)) job = p;
    }
    return job;
  };

  interface Acc { cpu: number; rss: number; how: "process" | "folder"; jobs: Map<number, { cpu: number; comms: Map<string, number> }> }
  const byThread = new Map<string, Acc>();
  const crowded = new Map<string, { threads: number; cpu: number }>();
  let attributed = 0;
  const add = (threadId: string, how: Acc["how"], pid: number, job: number, cpu: number, rss: number) => {
    const acc = byThread.get(threadId) ?? { cpu: 0, rss: 0, how, jobs: new Map() };
    if (how === "process") acc.how = "process";
    acc.cpu += cpu;
    acc.rss += rss;
    const j = acc.jobs.get(job) ?? { cpu: 0, comms: new Map() };
    j.cpu += cpu;
    const comm = cur.procs.get(pid)?.comm ?? "?";
    j.comms.set(comm, (j.comms.get(comm) ?? 0) + 1);
    acc.jobs.set(job, j);
    byThread.set(threadId, acc);
  };

  const envKeys = input.envKeys ?? [];
  const environs = new Map<number, Promise<Map<string, string> | null>>();
  const environOf = (pid: number) => {
    let known = environs.get(pid);
    if (!known) environs.set(pid, known = envKeys.length ? reader.environ(pid, envKeys) : Promise.resolve(null));
    return known;
  };
  // Every thread the process's environment names, in key order.
  const marks = async (pid: number): Promise<{ key: string; value: string; threadId: string }[]> => {
    const env = await environOf(pid);
    if (!env) return [];
    const out: { key: string; value: string; threadId: string }[] = [];
    for (const key of envKeys) {
      const value = env.get(key);
      const threadId = value ? input.threadOfEnv?.(key, value) : undefined;
      if (value && threadId && !out.some(m => m.threadId === threadId)) out.push({ key, value, threadId });
    }
    return out;
  };

  for (const [pid, e] of cur.procs) {
    const cpu = cpuOf.get(pid) ?? 0;
    if (cpu < HEAVY_CPU && e.rssBytes < HEAVY_RSS_BYTES) continue;
    if (input.roots.has(pid) || pid === input.self) continue; // the harness itself is not a job
    const up = chain(pid);
    const rootAt = up.findIndex(p => input.roots.has(p));
    const treeThread = rootAt > 0 ? input.roots.get(up[rootAt]!) : undefined;
    // A harness run inside another thread's shell inherits that thread's mark too: the one
    // that is not the enclosing harness's thread is the nearer owner.
    const marked = await marks(pid);
    const mark = marked.find(m => m.threadId !== treeThread) ?? marked[0];
    if (mark && mark.threadId !== treeThread) {
      // The job is the outermost ancestor still carrying the same mark.
      let stopAt = 1;
      while (stopAt < up.length && up[stopAt] !== input.self && !input.roots.has(up[stopAt]!)
        && (await environOf(up[stopAt]!))?.get(mark.key) === mark.value) stopAt++;
      add(mark.threadId, "process", pid, jobOf(up, stopAt), cpu, e.rssBytes);
      attributed += cpu;
      continue;
    }
    if (treeThread) {
      add(treeThread, "process", pid, jobOf(up, rootAt), cpu, e.rssBytes);
      attributed += cpu;
      continue;
    }
    const cwd = await cwdOf(pid);
    if (!cwd) continue;
    let best = 0;
    for (const f of folders) if (within(cwd, f.cwd)) best = Math.max(best, f.cwd.length);
    if (!best) continue;
    const owners = folders.filter(f => f.cwd.length === best && within(cwd, f.cwd));
    if (owners.length > 3) {
      const c = crowded.get(owners[0]!.cwd) ?? { threads: owners.length, cpu: 0 };
      c.cpu += cpu;
      crowded.set(owners[0]!.cwd, c);
      continue;
    }
    // The job is the outermost ancestor still working in that folder (a shared harness
    // server or the user's shell above it is not).
    let stopAt = 1;
    while (stopAt < up.length && up[stopAt] !== input.self) {
      const above = await cwdOf(up[stopAt]!);
      if (!above || !within(above, owners[0]!.cwd)) break;
      stopAt++;
    }
    const job = jobOf(up, stopAt);
    for (const o of owners) add(o.threadId, "folder", pid, job, cpu / owners.length, e.rssBytes / owners.length);
    attributed += cpu;
  }

  const threads: ThreadLoad[] = [];
  for (const [threadId, acc] of byThread) {
    const jobs = [...acc.jobs].sort((a, b) => b[1].cpu - a[1].cpu).slice(0, 3);
    const labels = await Promise.all(jobs.map(async ([pid, j]) => {
      const line = redactCommand((await reader.cmdline(pid)) ?? cur.procs.get(pid)?.comm ?? `pid ${pid}`);
      const comms = [...j.comms].sort((a, b) => b[1] - a[1]).slice(0, 2).map(([c, n]) => n > 1 ? `${c} ×${n}` : c).join(", ");
      const short = line.length > 120 ? `${line.slice(0, 117)}…` : line;
      return comms && comms !== cur.procs.get(pid)?.comm ? `${short} (${comms})` : short;
    }));
    threads.push({ threadId, cpu: Math.round(acc.cpu), rssBytes: acc.rss, how: acc.how, jobs: labels });
  }
  threads.sort((a, b) => b.cpu - a.cpu || b.rssBytes - a.rssBytes);
  return {
    threads,
    unattributedCpu: Math.round(Math.max(0, totalCpu - attributed)),
    totalCpu: Math.round(totalCpu),
    crowdedFolders: [...crowded].map(([folder, c]) => ({ folder, threads: c.threads, cpu: Math.round(c.cpu) })),
  };
}

/** Keeps the previous snapshot so each call reports load over the interval since the last. */
export class ProcessLoadSampler {
  private prev?: ProcSnapshot;
  private last?: LoadReport;
  constructor(private readonly read: () => Promise<ProcSnapshot> = readProcSnapshot,
    private readonly reader: ProcReader = systemProcReader) {}

  async sample(input: () => AttributionInput): Promise<LoadReport | undefined> {
    const cur = await this.read();
    const prev = this.prev;
    this.prev = cur;
    if (!prev) return this.last;
    this.last = await attributeLoad(prev, cur, input(), this.reader);
    return this.last;
  }

  latest(): LoadReport | undefined { return this.last; }
  reset(): void { this.prev = undefined; this.last = undefined; }
}
