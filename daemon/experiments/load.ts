// On-demand scaling probe: N fake workers streaming on one yaacd, one host client.
//
//   role=daemon (default): starts yaacd in-process, spawns the client as a child process, and
//     measures its own event-loop delay, CPU, fsyncs and the outbound backlog.
//   role=client: creates N threads, subscribes to SUBS of them, optionally acks like the hub
//     (every ACK_MS), and probes `ping` and `turn/interrupt` latency while they stream.
//
// env: N, SUBS, ACK_MS (0: never), PACE_MS (per word), SECS, WORDS

import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { syncBuiltinESMExports } from "node:module";
import { createRequire } from "node:module";
import { monitorEventLoopDelay, performance } from "node:perf_hooks";
import { spawn, type ChildProcess } from "node:child_process";
import { Daemon } from "../src/session/daemon.js";
import { TestClient } from "../test/helpers.js";

const N = Number(process.env.N ?? 300);
const SUBS = Number(process.env.SUBS ?? 1);
const ACK_MS = Number(process.env.ACK_MS ?? 500);
const PACE_MS = Number(process.env.PACE_MS ?? 15);
const SECS = Number(process.env.SECS ?? 12);
const WORDS = Number(process.env.WORDS ?? Math.ceil(((SECS + 25) * 1000) / Math.max(1, PACE_MS)));
const FAKE = "pi_fake";

function pct(sorted: number[], p: number): number {
  if (sorted.length === 0) return 0;
  return sorted[Math.min(sorted.length - 1, Math.floor((p / 100) * sorted.length))]!;
}
function stats(xs: number[]): { n: number; p50: number; p99: number; max: number } {
  const s = [...xs].sort((a, b) => a - b);
  const r = (x: number) => Math.round(x * 10) / 10;
  return { n: s.length, p50: r(pct(s, 50)), p99: r(pct(s, 99)), max: r(s.at(-1) ?? 0) };
}

async function daemonRole(): Promise<void> {
  // Count synchronous disk work on the daemon's event loop.
  const require = createRequire(import.meta.url);
  const cfs = require("node:fs") as typeof fs;
  const disk = { fsyncs: 0, fsyncMs: 0, renames: 0, writes: 0, writeBytes: 0 };
  const wrap = <K extends keyof typeof cfs>(name: K, on: (ms: number, args: unknown[]) => void): void => {
    const orig = cfs[name] as unknown as (...a: unknown[]) => unknown;
    (cfs as unknown as Record<string, unknown>)[name as string] = (...a: unknown[]) => {
      const t = performance.now();
      try {
        return orig(...a);
      } finally {
        on(performance.now() - t, a);
      }
    };
  };
  wrap("fsyncSync", (ms) => {
    disk.fsyncs++;
    disk.fsyncMs += ms;
  });
  wrap("renameSync", () => void disk.renames++);
  const len = (a: unknown): number => (typeof a === "string" ? Buffer.byteLength(a) : Buffer.isBuffer(a) ? a.length : 0);
  wrap("writeFileSync", (_ms, a) => {
    disk.writes++;
    disk.writeBytes += len(a[1]);
  });
  wrap("writeSync", (_ms, a) => {
    disk.writes++;
    disk.writeBytes += len(a[1]);
  });
  syncBuiltinESMExports();

  const home = fs.mkdtempSync(path.join(process.env.EXP_TMP ?? os.tmpdir(), "yl-"));
  let daemon: Daemon | undefined;
  let child: ChildProcess | undefined;
  try {
    daemon = await Daemon.start({
      home,
      build: "0.1.0+exp",
      env: { YAAC_FAKE_PROVIDER: "1", YAAC_CODEX_PROVIDER: "0", YAAC_CLAUDE_PROVIDER: "0", FAKE_PACE_MS: String(PACE_MS) },
      idleTimeoutMs: 0,
      tempDir: path.join(home, "tmp"),
    });
    await daemon.ready;

    child = spawn(process.execPath, [process.argv[1]!], {
      env: { ...process.env, ROLE: "client", SOCK: daemon.socketPath },
      stdio: ["ignore", "pipe", "inherit"],
    });
    const done = new Promise<{ code: number | null; signal: NodeJS.Signals | null }>((resolve, reject) => {
      child!.once("close", (code, signal) => resolve({ code, signal }));
      child!.once("error", reject);
    });
    let out = "";
    child.stdout!.on("data", (c: Buffer) => (out += c.toString()));

    // Wait for the client to say the load is running, then measure for SECS.
    const ready = await Promise.race([
      new Promise<boolean>((resolve) => {
        let header = "";
        child!.stdout!.on("data", (chunk: Buffer) => {
          header = (header + chunk.toString()).slice(-128);
          if (header.includes("RUNNING")) resolve(true);
        });
      }),
      done.then(() => false),
    ]);
    if (!ready) {
      const result = await done;
      throw new Error(`the benchmark client exited before starting (${result.signal ?? result.code})`);
    }
    const h = monitorEventLoopDelay({ resolution: 1 });
    h.enable();
    const cpu0 = process.cpuUsage();
    const t0 = performance.now();
    const d0 = { ...disk };
    const backlog: number[] = [];
    const sampler = setInterval(() => {
      for (const c of daemon!.core.clients as unknown as Set<{ view: { backlogBytes(): number } }>) backlog.push(c.view.backlogBytes());
    }, 50);
    try {
      const result = await done;
      if (result.code !== 0 || !out.includes("RESULT")) throw new Error(`the benchmark client failed (${result.signal ?? result.code})`);
    } finally {
      clearInterval(sampler);
      h.disable();
    }
    const secs = (performance.now() - t0) / 1000;
    const cpu = process.cpuUsage(cpu0);
    const per = (a: number, b: number) => Math.round((a - b) / secs);
    const result = {
      scenario: { N, SUBS, ACK_MS, PACE_MS },
      daemon: {
        measuredSecs: Math.round(secs * 10) / 10,
        cpuPctOfOneCore: Math.round(((cpu.user + cpu.system) / 1e4 / secs) * 10) / 10,
        loopDelayMs: { p50: Math.round(h.percentile(50) / 1e5) / 10, p99: Math.round(h.percentile(99) / 1e5) / 10, max: Math.round(h.max / 1e5) / 10 },
        fsyncPerSec: per(disk.fsyncs, d0.fsyncs),
        fsyncMsPerSec: Math.round((disk.fsyncMs - d0.fsyncMs) / secs),
        renamesPerSec: per(disk.renames, d0.renames),
        writesPerSec: per(disk.writes, d0.writes),
        writeKBPerSec: Math.round((disk.writeBytes - d0.writeBytes) / 1024 / secs),
        backlogKB: stats(backlog.map((b) => b / 1024)),
      },
      client: JSON.parse(out.slice(out.indexOf("RESULT") + 6) || "{}"),
    };
    console.log(JSON.stringify(result));
  } finally {
    child?.kill();
    await daemon?.stop("experiment over").catch(() => {});
    fs.rmSync(home, { recursive: true, force: true });
  }
}

async function clientRole(): Promise<void> {
  const c = await TestClient.connect(process.env.SOCK!);
  await c.initialize("c_hub", "exp-host");
  const say = Array.from({ length: WORDS }, (_, i) => `w${i % 97}`).join(" ");
  const threads: Array<{ threadId: string; turnId: string }> = [];
  let op = 0;
  for (let i = 0; i < N; i++) {
    threads.push(
      await c.request("thread/start", {
        opId: `op-${process.pid}-${++op}`,
        instance: FAKE,
        cwd: os.tmpdir(),
        input: [{ type: "text", text: `/fake pace ${PACE_MS}\n/fake say ${say}` }],
      }),
    );
  }
  const subs = threads.slice(0, SUBS);
  for (const t of subs) await c.request("thread/subscribe", { threadId: t.threadId });
  // Drop what arrived during set-up; count from here.
  c.notifications.length = 0;
  c.messages.length = 0;
  c.rawIn.length = 0;
  process.stdout.write("RUNNING\n");
  const t0 = performance.now();

  const head = new Map<string, { epoch: number; seq: number }>();
  const acked = new Map<string, number>();
  let seen = 0;
  const ackTimer =
    ACK_MS > 0
      ? setInterval(() => {
          for (; seen < c.notifications.length; seen++) {
            const n = c.notifications[seen]!;
            if (n.method !== "thread/event") continue;
            const p = n.params as { threadId: string; epoch: number; seq: number; event: { throughSeq?: number } };
            head.set(p.threadId, { epoch: p.epoch, seq: p.event.throughSeq ?? p.seq });
          }
          for (const [threadId, p] of head) {
            if (acked.get(threadId) === p.seq) continue;
            acked.set(threadId, p.seq);
            void c.call("thread/ack", { threadId, epoch: p.epoch, seq: p.seq });
          }
        }, ACK_MS)
      : null;

  const pings: number[] = [];
  const pingTimer = setInterval(() => {
    const t = performance.now();
    void c.request("ping", {}).then(() => pings.push(performance.now() - t));
  }, 100);

  await new Promise((r) => setTimeout(r, SECS * 1000));

  // Stop: a subscribed thread (the one on screen) and an unsubscribed one.
  const stop = async (t: { threadId: string; turnId: string }): Promise<number> => {
    const s = performance.now();
    await c.request("turn/interrupt", { threadId: t.threadId, turnId: t.turnId });
    return Math.round((performance.now() - s) * 10) / 10;
  };
  const stopShownMs = await stop(threads[0]!);
  const stopOtherMs = await stop(threads[N - 1]!);
  clearInterval(pingTimer);
  if (ackTimer) clearInterval(ackTimer);
  const secs = (performance.now() - t0) / 1000;
  const byMethod: Record<string, number> = {};
  for (const n of c.notifications) byMethod[n.method] = (byMethod[n.method] ?? 0) + 1;
  const bytes = c.rawIn.reduce((a, b) => a + b.length, 0);
  const perSec: Record<string, number> = {};
  for (const [k, v] of Object.entries(byMethod)) perSec[k] = Math.round(v / secs);
  const result = {
    secs: Math.round(secs * 10) / 10,
    notificationsPerSec: perSec,
    wireKBPerSec: Math.round(bytes / 1024 / secs),
    pingMs: stats(pings),
    stopShownMs,
    stopOtherMs,
  };
  process.stdout.write(`RESULT${JSON.stringify(result)}\n`);
  c.socket.destroy();
  process.exit(0);
}

void (process.env.ROLE === "client" ? clientRole() : daemonRole());
