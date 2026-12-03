import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { monitorEventLoopDelay } from "node:perf_hooks";
import { pathToFileURL } from "node:url";

const [compiled, revision, journalCount = "1803", passes = "1"] = process.argv.slice(2);
const { startDaemon } = await import(pathToFileURL(path.join(compiled, "test/helpers.js")).href);
const { threadDirName } = await import(pathToFileURL(path.join(compiled, "src/session/thread.js")).href);
const { fsio } = await import(pathToFileURL(path.join(compiled, "src/util/fsx.js")).href);
const home = fs.mkdtempSync(path.join(os.tmpdir(), "ys-"));
let daemon;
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
    const start = performance.now();
    daemon = await startDaemon(home, { noSocket: true, env: { YAAC_FAKE_PROVIDER: "0", YAAC_CODEX_PROVIDER: "0", YAAC_CLAUDE_PROVIDER: "0" } });
    const startMs = performance.now() - start;
    const startSyncs = syncs;
    const delay = monitorEventLoopDelay({ resolution: 10 });
    delay.enable();
    await new Promise((resolve) => setTimeout(resolve, 20));
    const stopping = performance.now();
    await daemon.stop("benchmark");
    const stopMs = performance.now() - stopping;
    await new Promise((resolve) => setTimeout(resolve, 20));
    delay.disable();
    console.log(JSON.stringify({
      revision, pass: pass + 1, journalCount: Number(journalCount), eventsBytes: Number(journalCount) * Buffer.byteLength(events),
      startMs: +startMs.toFixed(1), cleanStopMs: +stopMs.toFixed(1), stopMaxLoopDelayMs: +(delay.max / 1e6).toFixed(1),
      journalStartDirSyncs: startSyncs, journalStopDirSyncs: syncs - startSyncs,
      clean: JSON.parse(fs.readFileSync(path.join(home, "state.json"))).clean,
    }));
  }
} finally {
  await daemon?.stop("benchmark cleanup");
  fs.rmSync(home, { recursive: true, force: true });
}
