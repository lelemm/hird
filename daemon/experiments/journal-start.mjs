import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { monitorEventLoopDelay } from "node:perf_hooks";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { Duplex } from "node:stream";
import { pathToFileURL } from "node:url";

const [compiled, revision, journalCount = "1803", passes = "1", mode] = process.argv.slice(2);
const { startDaemon, TestClient, until } = await import(pathToFileURL(path.join(compiled, "test/helpers.js")).href);
const { threadDirName } = await import(pathToFileURL(path.join(compiled, "src/session/thread.js")).href);
const { fsio } = await import(pathToFileURL(path.join(compiled, "src/util/fsx.js")).href);
const home = fs.mkdtempSync(path.join(os.tmpdir(), "ys-"));
const providersOff = { YAAC_FAKE_PROVIDER: "0", YAAC_CODEX_PROVIDER: "0", YAAC_CLAUDE_PROVIDER: "0" };
const pidFile = path.join(home, "run", "yaacd.pid");
let daemon;
let bridge;
let successorPid;
let attempt;
try {
  const at = new Date().toISOString();
  const serialize = (body) => JSON.stringify(body) + "\n";
  const events = serialize({ seq: 1, event: { type: "itemCompleted", item: {
    id: "msg", turnId: "one", status: "completed", kind: "agentMessage", text: "x".repeat(36500),
  } } });
  const meta = serialize({ epoch: 1, headSeq: 1, trimmedThrough: 0, complete: true, acks: {} });
  fs.writeFileSync(path.join(home, "state.json"), serialize({ stateFormat: 1, clean: true, legacyCheckpoint: true }));
  for (let counter = 0; counter < Number(journalCount); counter++) {
    const id = "t" + counter;
    const dir = path.join(home, "threads", threadDirName(id));
    fs.mkdirSync(path.join(dir, "journal"), { recursive: true });
    fs.writeFileSync(path.join(dir, "thread.json"), serialize({
      id, instance: "pi_fake", storeKey: null, kind: "fake", native: "n" + counter,
      cwd: "", createdAt: at, updatedAt: at, originKind: "yaac",
    }));
    fs.writeFileSync(path.join(dir, "journal", "events.jsonl"), events);
    fs.writeFileSync(path.join(dir, "journal", "meta.json"), meta);
  }
  const syncDir = fsio.syncJournalDirectory;
  let syncs = 0;
  fsio.syncJournalDirectory = (dir) => {
    syncs++;
    return syncDir(dir);
  };
  const open = fs.promises.open;
  fs.promises.open = async (...args) => {
    const handle = await open(...args);
    if (path.basename(args[0]) === "journal") {
      const sync = handle.sync.bind(handle);
      handle.sync = async () => {
        syncs++;
        await sync();
      };
    }
    return handle;
  };
  for (let pass = 0; pass < Number(passes); pass++) {
    syncs = 0;
    const handover = pass === 0 && mode === "handover";
    const start = performance.now();
    daemon = await startDaemon(home, { noSocket: !handover, env: providersOff });
    const startMs = performance.now() - start;
    const startSyncs = syncs;
    const delay = monitorEventLoopDelay({ resolution: 10 });
    delay.enable();
    await new Promise((resolve) => setTimeout(resolve, 20));
    const stopping = performance.now();
    const firstPid = handover ? fs.readFileSync(pidFile, "utf8").trim() : undefined;
    const stopped = daemon.stop("benchmark");
    if (handover) {
      const socket = daemon.socketPath;
      attempt = (async () => {
        await new Promise((resolve) => setTimeout(resolve, 2000));
        const arrived = performance.now();
        bridge = spawn(process.execPath, ["--no-turbofan", path.join(compiled, "src/main.js"), "connect"], {
          env: { ...process.env, ...providersOff, YAAC_HOME: home, YAAC_SOCKET: socket }, stdio: ["pipe", "pipe", "pipe"],
        });
        const bridgeExit = once(bridge, "exit");
        let stderr = "";
        bridge.stderr.setEncoding("utf8").on("data", (chunk) => { stderr = (stderr + chunk).slice(-8192); });
        const wire = new TestClient(Duplex.from({ readable: bridge.stdout, writable: bridge.stdin }));
        const initialize = wire.initialize();
        const claimed = until(() => {
          try {
            const pid = fs.readFileSync(pidFile, "utf8").trim();
            if (pid !== firstPid) {
              successorPid = Number(pid);
              return performance.now();
            }
          } catch (error) {
            if (error.code !== "ENOENT") throw error;
          }
          return null;
        }, "the successor writer claim", 41_000);
        try {
          await Promise.race([initialize, bridgeExit.then(() => { throw new Error(stderr); })]);
          const initialized = performance.now();
          const acquired = await claimed;
          const progress = [...stderr.matchAll(/^yaacd startup sealing:/gm)].length;
          console.log(JSON.stringify({ revision, handover: true, arrivingAtMs: +(arrived - stopping).toFixed(1),
            waitToInitializeMs: +(initialized - arrived).toFixed(1), claimToInitializeMs: +Math.max(0, initialized - acquired).toFixed(1),
            progressSamples: progress, startupRefused: stderr.includes("yaacd startup blocked:") }));
        } finally {
          await wire.close();
          if (successorPid) {
            process.kill(successorPid, "SIGTERM");
            await until(() => !fs.existsSync(pidFile), "the successor to stop cleanly");
            successorPid = undefined;
          }
        }
      })();
      void attempt.catch(() => {});
    }
    await stopped;
    const stopMs = performance.now() - stopping;
    await new Promise((resolve) => setTimeout(resolve, 20));
    delay.disable();
    console.log(JSON.stringify({
      revision, pass: pass + 1, journalCount: Number(journalCount), eventsBytes: Number(journalCount) * Buffer.byteLength(events),
      startMs: +startMs.toFixed(1), cleanStopMs: +stopMs.toFixed(1), stopMaxLoopDelayMs: +(delay.max / 1e6).toFixed(1),
      journalStartDirSyncs: startSyncs, journalStopDirSyncs: syncs - startSyncs,
      clean: JSON.parse(fs.readFileSync(path.join(home, "state.json"))).clean,
    }));
    if (handover) await attempt;
  }
} finally {
  bridge?.kill();
  if (successorPid) {
    try { process.kill(successorPid, "SIGTERM"); } catch (error) { if (error.code !== "ESRCH") throw error; }
    await until(() => !fs.existsSync(pidFile), "the successor to stop cleanly");
  }
  await daemon?.stop("benchmark cleanup");
  fs.rmSync(home, { recursive: true, force: true });
}
