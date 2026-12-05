// On-demand scaling probe: what one worker→worker message on the same target costs
// hirdd in synchronous disk work, and what it puts on the host stream.
//
// P pairs of fake threads (A_i, B_i). Each A_i sends one mesh message to B_i, which wakes B_i
// for a short turn. Counts fsyncs, blocked milliseconds and host notifications per message.
// env: P (pairs), SUBS (how many of the 2P threads the host client subscribes to)
// EXP_FAKE_TMP isolates the fake harness's synchronous writes on a separate volume.
// EXP_FAKE_VOLATILE=1 keeps the single fake harness's fixture data in memory.

import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { spawn, type ChildProcess } from "node:child_process";
import { once } from "node:events";
import { createRequire, syncBuiltinESMExports } from "node:module";
import { performance } from "node:perf_hooks";
import { Daemon } from "../src/session/daemon.js";
import { FakeProvider } from "../src/providers/fake/index.js";
import { TestClient } from "../test/helpers.js";

const P = Number(process.env.P ?? 50);
const SUBS = Number(process.env.SUBS ?? 0);
const PHASES = process.env.PHASES === "1";
const FAKE = "pi_fake";

const cfs = createRequire(import.meta.url)("node:fs") as typeof fs;
const disk = { fsyncs: 0, fsyncMs: 0, bigWrites: 0, bigWriteBytes: 0 };
const fdPath = new Map<number, string>();
const fdBytes = new Map<number, number>();
const byFile: Record<string, { fsyncs: number; ms: number; kb: number }> = {};
const kindOf = (file: string): string => {
  const base = path.basename(file).replace(/\.tmp.*$/, "");
  if (base === "journal" || base === "mesh") return `${base}/directory`;
  if (/^[a-f0-9]{32}$/.test(base)) return "thread/directory";
  return file.includes(`${path.sep}mesh${path.sep}`) ? `mesh/${base}` : file.includes("journal") ? `journal/${base}` : file.includes("threads") ? `thread/${base}` : base;
};
const origOpen = cfs.openSync;
cfs.openSync = ((...a: unknown[]) => {
  const fd = (origOpen as (...x: unknown[]) => number)(...a);
  fdPath.set(fd, String(a[0]));
  fdBytes.set(fd, 0);
  return fd;
}) as typeof cfs.openSync;
const origFsync = cfs.fsyncSync;
cfs.fsyncSync = ((fd: number) => {
  const t = performance.now();
  try {
    origFsync(fd);
  } finally {
    const ms = performance.now() - t;
    disk.fsyncs++;
    disk.fsyncMs += ms;
    let file = fdPath.get(fd) ?? "?";
    if (process.platform === "linux") {
      try { file = fs.readlinkSync(`/proc/self/fd/${fd}`); } catch { /* use the recorded path */ }
    }
    const k = (byFile[kindOf(file)] ??= { fsyncs: 0, ms: 0, kb: 0 });
    k.fsyncs++;
    k.ms += ms;
    k.kb += (fdBytes.get(fd) ?? 0) / 1024;
    fdBytes.set(fd, 0);
  }
}) as typeof cfs.fsyncSync;
const origWrite = cfs.writeSync;
cfs.writeSync = ((...a: unknown[]) => {
  const n = (origWrite as (...x: unknown[]) => number)(...a);
  fdBytes.set(a[0] as number, (fdBytes.get(a[0] as number) ?? 0) + n);
  if (n > 64 * 1024) {
    disk.bigWrites++;
    disk.bigWriteBytes += n;
  }
  return n;
}) as typeof cfs.writeSync;
syncBuiltinESMExports();

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

async function pingRole(): Promise<void> {
  const c = await TestClient.connect(process.env.EXP_MESH_SOCKET!);
  try {
    await c.initialize("c_mesh_ping", "experiment-ping");
    const samples: number[] = [];
    const pending = new Set<Promise<void>>();
    const timer = setInterval(() => {
      const start = performance.now();
      const ping = c.request("ping", {}).then(() => { samples.push(performance.now() - start); });
      pending.add(ping);
      void ping.then(() => pending.delete(ping), () => pending.delete(ping));
    }, 100);
    const done = once(process, "message");
    process.send?.("ready");
    await done;
    clearInterval(timer);
    await Promise.allSettled([...pending]);
    samples.sort((a, b) => a - b);
    process.send?.({ n: samples.length, p99: samples[Math.max(0, Math.ceil(samples.length * 0.99) - 1)] ?? null });
  } finally {
    c.socket.destroy();
    process.disconnect?.();
  }
}

async function main(): Promise<void> {
  const home = fs.mkdtempSync(path.join(process.env.EXP_TMP ?? os.tmpdir(), "ym-"));
  let fakeStore: string | undefined;
  let daemon: Daemon | undefined;
  let client: TestClient | undefined;
  // This probe owns one fake instance. It does not need to merge a second fake's
  // native store or reopen that store. HIRD's real files still use their normal barriers.
  const fakeFiles = FakeProvider.prototype as unknown as { sync(): void; save(): void };
  const { sync, save } = fakeFiles;
  const volatileFake = process.env.EXP_FAKE_VOLATILE === "1";
  if (volatileFake) {
    fakeFiles.sync = () => {};
    fakeFiles.save = () => {};
  }
  try {
    if (process.env.EXP_FAKE_TMP) fakeStore = fs.mkdtempSync(path.join(process.env.EXP_FAKE_TMP, "ym-fake-"));
    const running = daemon = await Daemon.start({
      home,
      build: "0.1.0+exp",
      env: { HIRD_FAKE_PROVIDER: "1", HIRD_CODEX_PROVIDER: "0", HIRD_CLAUDE_PROVIDER: "0", FAKE_PACE_MS: "1",
        ...(fakeStore ? { FAKE_STORE: fakeStore } : {}) },
      idleTimeoutMs: 0,
      tempDir: path.join(home, "tmp"),
    });
    await running.ready;
    const c = client = await TestClient.connect(running.socketPath);
    await c.initialize("c_hub", "exp-host");
    let op = 0;
    const start = async (): Promise<string> =>
      (
        await c.request<{ threadId: string }>("thread/start", {
          opId: `op-${process.pid}-${++op}`,
          instance: FAKE,
          cwd: os.tmpdir(),
          agents: "allow",
          input: [{ type: "text", text: "/fake say ready" }],
        })
      ).threadId;
    const a: string[] = [];
    const b: string[] = [];
    for (let i = 0; i < P; i++) {
      a.push(await start());
      b.push(await start());
    }
    const idle = (id: string) => {
      const rt = running.core.thread(id);
      return !!rt && !rt.activeTurn && !rt.dispatching;
    };
    const allIdle = async () => {
      for (;;) {
        if ([...a, ...b].every(idle)) return;
        await sleep(20);
      }
    };
    await allIdle();
    for (const id of [...a, ...b].slice(0, SUBS)) await c.request("thread/subscribe", { threadId: id });
    await sleep(300);
    const firstPairs = a.map((id, i) => ({ from: id, to: b[i]! }));
    async function measure(phase: string, pairs: typeof firstPairs, reportParent?: string): Promise<void> {
      let ping: ChildProcess | undefined;
      try {
        if (PHASES) {
          ping = spawn(process.execPath, [process.argv[1]!], {
            stdio: ["ignore", "ignore", "inherit", "ipc"],
            env: { ...process.env, EXP_MESH_SOCKET: running.socketPath },
          });
          const [ready] = await Promise.race([once(ping, "message"), once(ping, "exit").then(([code, signal]) => {
            throw new Error(`mesh ping probe exited before connecting (${signal ?? code})`);
          })]);
          if (ready !== "ready") throw new Error("mesh ping probe sent an invalid ready message");
        }
        c.notifications.length = 0;
        c.rawIn.length = 0;
        const d0 = { ...disk };
        for (const kind of Object.keys(byFile)) delete byFile[kind];
        const turns = (id: string) => running.core.thread(id)!.journal!.entries().filter((e) => e.event.type === "turnCompleted").length;
        const turnsBefore = reportParent ? [] : pairs.map(({ to }) => turns(to));
        const t0 = performance.now();
        await Promise.all(pairs.map(({ from, to }) => c.request("turn/start", {
          opId: `op-${process.pid}-${++op}`,
          threadId: from,
          input: [{ type: "text", text: `/fake mesh-send ${running.mesh.addressOf(to)} | /fake say ok` }],
        })));
        while (!reportParent && !pairs.every(({ to }, i) => turns(to) > turnsBefore[i]!)) await sleep(20);
        await allIdle();
        if (reportParent) {
          const mailbox = running.mesh.store.all().filter((record) => record.inbox && record.recipient === reportParent);
          if (mailbox.length !== pairs.length) throw new Error(`the parent received ${mailbox.length} of ${pairs.length} reports`);
        }
        const ms = performance.now() - t0;
        let pingMs;
        if (ping) {
          if (ping.exitCode !== null || ping.signalCode !== null) throw new Error(`mesh ping probe exited (${ping.signalCode ?? ping.exitCode})`);
          const report = Promise.race([once(ping, "message"), once(ping, "exit").then(([code, signal]) => {
            throw new Error(`mesh ping probe exited (${signal ?? code})`);
          })]);
          ping.send("stop");
          [pingMs] = await report;
          if (!pingMs || typeof pingMs !== "object") throw new Error("mesh ping probe exited without measurements");
        }
        const byMethod: Record<string, number> = {};
        for (const n of c.notifications) byMethod[n.method] = (byMethod[n.method] ?? 0) + 1;
        const bytes = c.rawIn.reduce((x, y) => x + y.length, 0);
        const r = (x: number) => Math.round(x * 10) / 10;
        const n = pairs.length;
        console.log(JSON.stringify({
          scenario: { phase, pairs: reportParent ? n : P, messages: n, SUBS, threadsOnTarget: 2 * P + Number(!!reportParent),
            fakeStoreOverride: fakeStore !== undefined, volatileFake },
          wallMs: Math.round(ms), pingMs,
          perMessage: {
            fsyncs: r((disk.fsyncs - d0.fsyncs) / n),
            fsyncMs: r((disk.fsyncMs - d0.fsyncMs) / n),
            wholeFileRewritesOver64KB: r((disk.bigWrites - d0.bigWrites) / n),
            wholeFileKB: r((disk.bigWriteBytes - d0.bigWriteBytes) / 1024 / n),
            hostNotifications: Object.fromEntries(Object.entries(byMethod).map(([k, v]) => [k, r(v / n)])),
            hostWireKB: r(bytes / 1024 / n),
          },
          perMessageByFile: Object.fromEntries(Object.entries(byFile)
            .sort((x, y) => y[1].ms - x[1].ms)
            .map(([k, v]) => [k, { fsyncs: r(v.fsyncs / n), ms: r(v.ms / n), kb: r(v.kb / n) }])),
          fsyncBlockedPctOfWall: Math.round(((disk.fsyncMs - d0.fsyncMs) / ms) * 100),
        }));
      } finally {
        ping?.kill();
      }
    }
    await measure("first", firstPairs);
    if (PHASES) {
      await measure("established", firstPairs);
      const parent = await start();
      while (!idle(parent)) await sleep(20);
      await measure("report burst", [...a, ...b].map((from) => ({ from, to: parent })), parent);
    }
  } finally {
    client?.socket.destroy();
    await daemon?.stop("experiment over").catch(() => {});
    Object.assign(fakeFiles, { sync, save });
    fs.rmSync(home, { recursive: true, force: true });
    if (fakeStore) fs.rmSync(fakeStore, { recursive: true, force: true });
  }
}

void (process.env.EXP_MESH_SOCKET ? pingRole() : main());
