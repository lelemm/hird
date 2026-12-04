import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { backupLegacyMesh, FORMAT_ONE_BACKUPS } from "../src/mesh/backup.js";
import { readFormatOne } from "../src/mesh/store.js";
import { fsio } from "../src/util/fsx.js";
import { Persistence } from "../src/util/persist.js";
import { tmpHome } from "./helpers.js";

function legacyFiles(home: string): Map<string, Buffer> {
  const message = { id: "legacy-1", from: "local/worker", to: "local/parent", kind: "message",
    text: "á中".repeat(32 * 1024), seq: 2, sentAt: "2026-12-03T00:00:00Z" };
  const record = { message, inbox: true, outbox: true, inState: "pending", outState: "local", recipient: "parent", storedAt: 1796256000000 };
  const files = new Map([
    ["state.json", Buffer.from('{"stateFormat":1,"clean":true}\n')],
    ["mesh/state.json", Buffer.from('{"threads":{},"seqs":{}}\n')],
    ["mesh/messages.jsonl", Buffer.from(`${JSON.stringify({ op: "put", rec: record })}\n`)],
  ]);
  fs.mkdirSync(path.join(home, "mesh"));
  for (const [relative, bytes] of files) fs.writeFileSync(path.join(home, relative), bytes);
  return files;
}

test("the published format-1 backup contains the verified bytes of each existing input", async (t) => {
  const home = tmpHome("mesh-backup-");
  const writer = new Persistence(() => {});
  t.after(async () => {
    await writer.close();
    fs.rmSync(home, { recursive: true, force: true });
  });
  const files = legacyFiles(home);
  const migration = await backupLegacyMesh(home, 1, writer);
  const named = path.join(home, migration.backup);
  assert.match(migration.backup, new RegExp(`^${FORMAT_ONE_BACKUPS}/backup-[\\w-]+$`));
  const manifest = JSON.parse(fs.readFileSync(path.join(named, "manifest.json"), "utf8"));
  assert.deepEqual(manifest, { format: 1, ...migration, files: [...files].map(([relative, bytes]) => ({
    path: relative, bytes: String(bytes.length), sha256: createHash("sha256").update(bytes).digest("hex"),
  })) });
  for (const [relative, bytes] of files) assert.deepEqual(fs.readFileSync(path.join(named, relative)), bytes);
  assert.deepEqual(fs.readdirSync(path.join(home, FORMAT_ONE_BACKUPS)), [path.basename(named)]);
});

test("low migration space refuses before any format-1 file is changed or a copy is published", async (t) => {
  const home = tmpHome("mesh-backup-space-");
  const writer = new Persistence(() => {});
  t.after(async () => {
    await writer.close();
    fs.rmSync(home, { recursive: true, force: true });
  });
  const files = legacyFiles(home);
  t.mock.method(fs.promises, "statfs", async () => ({ bavail: 0n, bsize: 4096n }));
  await assert.rejects(backupLegacyMesh(home, 1, writer), /0 free bytes.*needed for the backup and snapshot/);
  for (const [relative, bytes] of files) assert.deepEqual(fs.readFileSync(path.join(home, relative)), bytes);
  assert.deepEqual(fs.readdirSync(path.join(home, FORMAT_ONE_BACKUPS)), []);
});

test("an interrupted format-1 copy cannot be selected as a rollback and a new writer can complete it", async (t) => {
  const home = tmpHome("mesh-backup-recovery-");
  let writer = new Persistence(() => {});
  t.after(async () => {
    await writer.close();
    fs.rmSync(home, { recursive: true, force: true });
  });
  const files = legacyFiles(home);
  const rename = fsio.rename;
  const fault = t.mock.method(fsio, "rename", async (from: string, to: string) => {
    if (to.endsWith("messages.jsonl")) throw Object.assign(new Error("mesh copy disk full"), { code: "ENOSPC" });
    await rename(from, to);
  });
  await assert.rejects(backupLegacyMesh(home, 1, writer), /mesh copy disk full/);
  assert.deepEqual(fs.readdirSync(path.join(home, FORMAT_ONE_BACKUPS)), [".pending"]);
  assert.equal(fs.existsSync(path.join(home, FORMAT_ONE_BACKUPS, ".pending", "manifest.json")), false);
  for (const [relative, bytes] of files) assert.deepEqual(fs.readFileSync(path.join(home, relative)), bytes);
  await writer.close();
  fault.mock.restore();
  writer = new Persistence(() => {});
  const migration = await backupLegacyMesh(home, 1, writer);
  assert.equal(fs.existsSync(path.join(home, migration.backup, "manifest.json")), true);
  assert.equal(fs.existsSync(path.join(home, FORMAT_ONE_BACKUPS, ".pending")), false);
});

test("absent legacy inputs are recorded explicitly in the first-use backup", async (t) => {
  const home = tmpHome("mesh-backup-new-");
  const writer = new Persistence(() => {});
  t.after(async () => {
    await writer.close();
    fs.rmSync(home, { recursive: true, force: true });
  });
  const migration = await backupLegacyMesh(home, 0, writer);
  const manifest = JSON.parse(fs.readFileSync(path.join(home, migration.backup, "manifest.json"), "utf8"));
  assert.deepEqual(manifest.files, ["state.json", "mesh/state.json", "mesh/messages.jsonl"].map(relative => ({ path: relative, absent: true })));
});

test("format-1 migration verifies the committed prefix without truncating the original tail", async (t) => {
  const home = tmpHome("mesh-backup-prefix-");
  const writer = new Persistence(() => {});
  t.after(async () => {
    await writer.close();
    fs.rmSync(home, { recursive: true, force: true });
  });
  legacyFiles(home);
  const file = path.join(home, "mesh", "messages.jsonl");
  fs.appendFileSync(file, '{"op":"put","rec":');
  const original = fs.readFileSync(file);
  const image = readFormatOne(home);
  assert.equal(image.records.size, 1);
  assert.equal(image.state.seqs["local/worker\u0000local/parent"], 2);
  assert.deepEqual(fs.readFileSync(file), original);
  const migration = await backupLegacyMesh(home, image.records.size, writer);
  assert.deepEqual(fs.readFileSync(path.join(home, migration.backup, "mesh", "messages.jsonl")), original);
  fs.appendFileSync(file, "\n");
  assert.throws(() => readFormatOne(home), /messages\.jsonl.*line 2/);
});
