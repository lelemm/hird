// On-demand scaling probe: what one worker→worker message on the same target costs
// yaacd in synchronous disk work, and what it puts on the host stream.
//
// P pairs of fake threads (A_i, B_i). Each A_i sends one mesh message to B_i, which wakes B_i
// for a short turn. Counts fsyncs, blocked milliseconds and host notifications per message.
// env: P (pairs), SUBS (how many of the 2P threads the host client subscribes to)

import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { createRequire, syncBuiltinESMExports } from "node:module";
import { performance } from "node:perf_hooks";
import { Daemon } from "../src/session/daemon.js";
import { TestClient } from "../test/helpers.js";

const P = Number(process.env.P ?? 50);
const SUBS = Number(process.env.SUBS ?? 0);
const FAKE = "pi_fake";

const cfs = createRequire(import.meta.url)("node:fs") as typeof fs;
const disk = { fsyncs: 0, fsyncMs: 0, bigWrites: 0, bigWriteBytes: 0 };
const fdPath = new Map<number, string>();
const fdBytes = new Map<number, number>();
const byFile: Record<string, { fsyncs: number; ms: number; kb: number }> = {};
const kindOf = (file: string): string => {
  const base = path.basename(file).replace(/\.tmp.*$/, "");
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
    const k = (byFile[kindOf(fdPath.get(fd) ?? "?")] ??= { fsyncs: 0, ms: 0, kb: 0 });
    k.fsyncs++;
    k.ms += ms;
    k.kb += (fdBytes.get(fd) ?? 0) / 1024;
    fdBytes.set(fd, 0);
  }
}) as typeof cfs.fsyncSync;
const origWrite = cfs.writeSync;
cfs.writeSync = ((...a: unknown[]) => {
  const n = typeof a[1] === "string" ? a[1].length : 0;
  fdBytes.set(a[0] as number, (fdBytes.get(a[0] as number) ?? 0) + n);
  if (n > 64 * 1024) {
    disk.bigWrites++;
    disk.bigWriteBytes += n;
  }
  return (origWrite as (...x: unknown[]) => number)(...a);
}) as typeof cfs.writeSync;
syncBuiltinESMExports();

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

async function main(): Promise<void> {
  const home = fs.mkdtempSync(path.join(process.env.EXP_TMP ?? os.tmpdir(), "ym-"));
  let daemon: Daemon | undefined;
  let client: TestClient | undefined;
  try {
    const running = daemon = await Daemon.start({
      home,
      build: "0.1.0+exp",
      env: { YAAC_FAKE_PROVIDER: "1", YAAC_CODEX_PROVIDER: "0", YAAC_CLAUDE_PROVIDER: "0", FAKE_PACE_MS: "1" },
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
    c.notifications.length = 0;
    c.rawIn.length = 0;
    const d0 = { ...disk };
    for (const k of Object.keys(byFile)) delete byFile[k];
    const t0 = performance.now();
    const turnsBefore = b.map((id) => running.core.thread(id)!.journal!.entries().filter((e) => e.event.type === "turnCompleted").length);
    await Promise.all(
      a.map((id, i) =>
        c.request("turn/start", {
          opId: `op-${process.pid}-${++op}`,
          threadId: id,
          input: [{ type: "text", text: `/fake mesh-send ${running.mesh.addressOf(b[i]!)} | /fake say ok` }],
        }),
      ),
    );
    // Until every B has run the turn the message woke.
    for (;;) {
      const done = b.every((id, i) => running.core.thread(id)!.journal!.entries().filter((e) => e.event.type === "turnCompleted").length > turnsBefore[i]!);
      if (done) break;
      await sleep(20);
    }
    await allIdle();
    await sleep(200);
    const ms = performance.now() - t0;
    const byMethod: Record<string, number> = {};
    for (const n of c.notifications) byMethod[n.method] = (byMethod[n.method] ?? 0) + 1;
    const bytes = c.rawIn.reduce((x, y) => x + y.length, 0);
    const r = (x: number) => Math.round(x * 10) / 10;
    console.log(
      JSON.stringify({
        scenario: { pairs: P, messages: P, SUBS, threadsOnTarget: 2 * P },
        wallMs: Math.round(ms),
        perMessage: {
          fsyncs: r((disk.fsyncs - d0.fsyncs) / P),
          fsyncMs: r((disk.fsyncMs - d0.fsyncMs) / P),
          wholeFileRewritesOver64KB: r((disk.bigWrites - d0.bigWrites) / P),
          wholeFileKB: r((disk.bigWriteBytes - d0.bigWriteBytes) / 1024 / P),
          hostNotifications: Object.fromEntries(Object.entries(byMethod).map(([k, v]) => [k, r(v / P)])),
          hostWireKB: r(bytes / 1024 / P),
        },
        perMessageByFile: Object.fromEntries(
          Object.entries(byFile)
            .sort((x, y) => y[1].ms - x[1].ms)
            .map(([k, v]) => [k, { fsyncs: r(v.fsyncs / P), ms: r(v.ms / P), kb: r(v.kb / P) }]),
        ),
        fsyncBlockedPctOfWall: Math.round(((disk.fsyncMs - d0.fsyncMs) / ms) * 100),
      }),
    );
  } finally {
    client?.socket.destroy();
    await daemon?.stop("experiment over").catch(() => {});
    fs.rmSync(home, { recursive: true, force: true });
  }
}

void main();
