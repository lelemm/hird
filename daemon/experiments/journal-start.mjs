import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { pathToFileURL } from "node:url";

const [compiled, revision, journalCount = "1803"] = process.argv.slice(2);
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
  const start = performance.now();
  daemon = await startDaemon(home, { noSocket: true, env: { YAAC_FAKE_PROVIDER: "0", YAAC_CODEX_PROVIDER: "0", YAAC_CLAUDE_PROVIDER: "0" } });
  const ready = performance.now();
  const startSyncs = syncs;
  await daemon.stop("benchmark");
  console.log(JSON.stringify({
    revision, journalCount: Number(journalCount), eventsBytes: Number(journalCount) * Buffer.byteLength(events),
    startMs: +(ready - start).toFixed(1), cleanStopMs: +(performance.now() - ready).toFixed(1),
    journalStartDirSyncs: startSyncs, journalStopDirSyncs: syncs - startSyncs,
    clean: JSON.parse(fs.readFileSync(path.join(home, "state.json"))).clean,
  }));
} finally {
  await daemon?.stop("benchmark cleanup");
  fs.rmSync(home, { recursive: true, force: true });
}
