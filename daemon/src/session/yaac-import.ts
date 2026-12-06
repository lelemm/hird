// Offline import of a sealed YAAC daemon export. Publish state.json last; the marker
// fences ordinary starts and makes an interrupted copy resumable from the same archive.
import fs from "node:fs";
import path from "node:path";
import { createHash } from "node:crypto";
import { writeJsonAtomic } from "../util/fsx.js";

import { claimYaacHome } from "./server.js";

export const IMPORT_WAIT = "yaac-import-wait.json";
const PENDING = "yaac-import.pending";
export function assertImported(home: string): void {
  if ([IMPORT_WAIT, PENDING].some(file => fs.existsSync(path.join(home, file)))) {
    throw new Error("waiting for the YAAC daemon to seal and import its state");
  }
}

async function digest(file: string): Promise<string> {
  const hash = createHash("sha256");
  for await (const chunk of fs.createReadStream(file)) hash.update(chunk);
  return hash.digest("hex");
}

export async function claimPredecessor(home: string): Promise<(() => Promise<void>) | undefined> {
  const marker = path.join(home, "yaac-predecessor.json");
  if (!fs.existsSync(marker)) return;
  const { predecessor, seal } = JSON.parse(fs.readFileSync(marker, "utf8"));
  if (!fs.existsSync(predecessor)) return;
  const release = await claimYaacHome(predecessor);
  try {
    if (await digest(path.join(predecessor, "state.json")) !== seal)
      throw new Error("YAAC resumed after migration; reconcile its newer state before starting HIRD");
    return release;
  } catch (error) { await release(); throw error; }
}

async function copy(src: string, dest: string, recordRoot: string, home: string): Promise<void> {
  const st = await fs.promises.lstat(src);
  const existing = fs.lstatSync(dest, { throwIfNoEntry: false });
  if (st.isDirectory()) {
    if (existing && !existing.isDirectory()) throw new Error(`destination conflict at ${dest}`);
    if (!existing) await fs.promises.mkdir(dest, { mode: 0o700 });
    for (const entry of await fs.promises.readdir(src)) await copy(path.join(src, entry), path.join(dest, entry), recordRoot, home);
    return;
  }
  if (!st.isFile()) throw new Error(`linked or special YAAC entry requires review: ${src}`);
  // A private temporary file in this filesystem can be published atomically without overwriting.
  const stage = await fs.promises.mkdtemp(path.join(path.dirname(dest), ".import-"));
  try {
    const temp = path.join(stage, "file");
    if (path.basename(src) === "thread.json" && path.dirname(path.dirname(src)) === recordRoot) {
      const record = JSON.parse(await fs.promises.readFile(src, "utf8"));
      if (record.originKind === "yaac") record.originKind = "hird";
      if (typeof record.handoffTranscript === "string" && path.basename(path.dirname(record.handoffTranscript)) === "handoffs")
        record.handoffTranscript = path.join(home, "handoffs", path.basename(record.handoffTranscript));
      await fs.promises.writeFile(temp, JSON.stringify(record), { mode: 0o600 });
    } else {
      await fs.promises.copyFile(src, temp);
    }
    if (existing) {
      if (!existing.isFile() || await digest(temp) !== await digest(dest)) throw new Error(`destination conflict at ${dest}`);
    } else { await fs.promises.link(temp, dest); }
  } finally { await fs.promises.rm(stage, { recursive: true, force: true }); }
}

export async function importArchive(home: string, source: string, recordHome = home): Promise<void> {
  const archive = fs.realpathSync(source);
  if (path.basename(archive) !== "daemon") throw new Error("select a completed YAAC daemon export");
  const marker = path.join(home, PENDING);
  const installed = fs.readdirSync(home);
  if (installed.includes(PENDING)) {
    if (JSON.parse(fs.readFileSync(marker, "utf8")).source !== archive) throw new Error("resume the same YAAC export");
  } else {
    if (installed.some(name => !["daemon", "runtime", "run", "pipe-keys", IMPORT_WAIT].includes(name))) throw new Error("HIRD daemon already has state");
    writeJsonAtomic(marker, { source: archive });
  }
  const skip = new Set(["yaac-predecessor.json", "hird-upgrade.prepared", "run", "runtime", "daemon", "pipe-keys", IMPORT_WAIT, PENDING, "hird-upgrade.json"]);
  const entries = fs.readdirSync(archive);
  if (entries.some(name => skip.has(name))) throw new Error("unexpected runtime file in daemon export");
  for (const name of [...entries.filter(n => n !== "state.json"), "state.json"])
    await copy(path.join(archive, name), path.join(home, name), path.join(archive, "threads"), recordHome);
  const waiting = path.join(home, IMPORT_WAIT);
  if (fs.existsSync(waiting)) {
    const { home: predecessor } = JSON.parse(fs.readFileSync(waiting, "utf8"));
    writeJsonAtomic(path.join(home, "yaac-predecessor.json"), { predecessor, seal: await digest(path.join(archive, "state.json")) });
  }
  fs.rmSync(path.join(home, IMPORT_WAIT), { force: true });
  fs.unlinkSync(marker);
}

// Copy a sealed profile under both brands' writer guards. Publish the complete
// destination with a rename, and point rewritten records at that final directory.
export async function restoreYaacHome(home: string, source: string): Promise<void> {
  const predecessor = await fs.promises.realpath(source);
  const parent = await fs.promises.realpath(path.dirname(home));
  home = path.join(parent, path.basename(home));
  const overlaps = (first: string, second: string) => first === second || first.startsWith(second + path.sep);
  if (overlaps(home, predecessor) || overlaps(predecessor, home)) throw new Error("YAAC and HIRD daemon directories overlap");
  const release = await claimYaacHome(predecessor);
  let temp: string | undefined;
  try {
    const statePath = path.join(predecessor, "state.json");
    const state = JSON.parse(await fs.promises.readFile(statePath, "utf8"));
    if (state.stateFormat !== 2 || state.clean !== true || state.journalSeal !== 1 ||
        (state.restoreFence && !state.restoreFence.appliedAt)) {
      throw new Error("Finish active work and close YAAC so its daemon can seal its journals.");
    }
    if (fs.lstatSync(home, { throwIfNoEntry: false })) {
      if (!fs.lstatSync(home).isSymbolicLink()) {
        const marker = path.join(home, "yaac-predecessor.json");
        if (fs.lstatSync(marker, { throwIfNoEntry: false })?.isFile()) {
          const prior = JSON.parse(await fs.promises.readFile(marker, "utf8"));
          const seal = await digest(statePath);
          if (prior.predecessor === predecessor && prior.seal === seal &&
              await digest(path.join(home, "state.json")) === seal) return;
        }
      }
      throw new Error("HIRD already has a daemon profile");
    }
    temp = await fs.promises.mkdtemp(path.join(parent, ".hird-restore-"));
    const archive = path.join(temp, "daemon");
    const dest = path.join(temp, "profile");
    await fs.promises.mkdir(archive, { mode: 0o700 });
    await fs.promises.mkdir(dest, { mode: 0o700 });
    const exclude = new Set(["run", "runtime", "daemon", "pipe-keys", "hird-upgrade.json", "hird-upgrade.prepared"]);
    // The source stays locked throughout the copy. The importer rejects linked entries.
    for (const name of await fs.promises.readdir(predecessor)) {
      if (!exclude.has(name)) await fs.promises.cp(path.join(predecessor, name), path.join(archive, name), {
        recursive: true, verbatimSymlinks: true,
      });
    }
    writeJsonAtomic(path.join(dest, IMPORT_WAIT), { home: predecessor });
    await importArchive(dest, archive, home);
    if (fs.lstatSync(home, { throwIfNoEntry: false })) throw new Error("HIRD already has a daemon profile");
    await fs.promises.rename(dest, home);
  } finally {
    try { if (temp) await fs.promises.rm(temp, { recursive: true, force: true }); }
    finally { await release(); }
  }
}
