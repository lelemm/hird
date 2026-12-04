import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { FORMAT_ONE_BACKUPS } from "../src/mesh/backup.js";
import { meshTransactionsDir } from "../src/mesh/transactions.js";
import { fenceRestoredHome, readLoadReport } from "../src/session/daemon.js";
import { fsio } from "../src/util/fsx.js";
import { startDaemon, tmpHome } from "./helpers.js";

function legacy(home: string): Map<string, string> {
  const files = new Map([
    ["state.json", '{"stateFormat":1,"clean":true}\n'],
    ["mesh/state.json", '{"seqs":{}}\n'],
    ["mesh/messages.jsonl", `${JSON.stringify({
      op: "put",
      rec: {
        message: { id: "before-update", from: "local/worker", to: "local/parent", kind: "message",
          text: "format one", seq: 7, sentAt: "2026-12-03T00:00:00Z" },
        inbox: true, outbox: true, inState: "pending", outState: "local", recipient: "parent", storedAt: Date.now(),
      },
    })}\n`],
  ]);
  fs.mkdirSync(path.join(home, "mesh"));
  for (const [name, body] of files) fs.writeFileSync(path.join(home, name), body);
  return files;
}

function marker(home: string) {
  return JSON.parse(fs.readFileSync(path.join(home, "state.json"), "utf8"));
}

test("format-1 migration selects the new store only after the backup and all new names are durable",
  { skip: process.platform !== "linux" }, async (t) => {
    const stops = ["copy", "manifest", "backup", "snapshot", "seed", "marker"];
    const persist = new URL("../src/util/persist.js", import.meta.url).href;
    const transactions = new URL("../src/mesh/transaction-store.js", import.meta.url).href;
    const daemon = new URL("../src/session/daemon.js", import.meta.url).href;

    for (const stage of stops) await t.test(stage, async (sub) => {
      const home = tmpHome("ymig-");
      sub.after(() => fs.rmSync(home, { recursive: true, force: true }));
      const originals = legacy(home);
      const script = path.join(home, "migrate.mjs");
      fs.writeFileSync(script, `
        import { Persistence } from ${JSON.stringify(persist)};
        import { TransactionalMeshStore } from ${JSON.stringify(transactions)};
        import { Daemon } from ${JSON.stringify(daemon)};
        const [home, stage] = process.argv.slice(2);
        function kill() { process.kill(process.pid, "SIGKILL"); }
        function after(object, method, matches) {
          const original = object[method];
          object[method] = async function (...args) {
            const result = await original.apply(this, args);
            if (matches(...args)) kill();
            return result;
          };
        }
        switch (stage) {
          case "copy": after(Persistence.prototype, "copyVerified", () => true); break;
          case "manifest": after(Persistence.prototype, "replace", file => file.endsWith("/manifest.json")); break;
          case "backup": {
            const seed = TransactionalMeshStore.seed;
            TransactionalMeshStore.seed = function (...args) { kill(); return seed.apply(this, args); };
            break;
          }
          case "snapshot": after(Persistence.prototype, "replaceStream", file => file.endsWith("/snapshot.jsonl")); break;
          case "seed": after(TransactionalMeshStore, "seed", () => true); break;
          case "marker": after(Persistence.prototype, "replace", file => file === home + "/state.json"); break;
        }
        await Daemon.start({ home, build: "test", env: { PATH: "" } });
      `);
      const stopped = spawnSync(process.execPath, [script, home, stage], { encoding: "utf8", timeout: 15_000 });
      assert.equal(stopped.signal, "SIGKILL", stopped.stderr);
      assert.equal(marker(home).stateFormat, stage === "marker" ? 2 : 1);
      for (const [name, body] of originals) {
        if (name !== "state.json" || stage !== "marker") assert.equal(fs.readFileSync(path.join(home, name), "utf8"), body);
      }
      const named = fs.readdirSync(path.join(home, FORMAT_ONE_BACKUPS)).filter(name => name.startsWith("backup-"));
      assert.equal(named.length, ["copy", "manifest"].includes(stage) ? 0 : 1);
      if (named.length) for (const [name, body] of originals) {
        assert.equal(fs.readFileSync(path.join(home, FORMAT_ONE_BACKUPS, named[0]!, name), "utf8"), body);
      }
      const reopened = await startDaemon(home);
      try {
        assert.equal(marker(home).stateFormat, 2);
        assert.equal(reopened.mesh.store.get("before-update")?.message.seq, 7);
        assert.equal(reopened.mesh.store.size, 1);
      } finally {
        await reopened.stop("test");
      }
    });
  });

test("a full disk during format-1 backup refuses startup without changing the original store", async (t) => {
  const home = tmpHome("ymig-full-");
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const files = legacy(home);
  const rename = fsio.rename;
  const fault = t.mock.method(fsio, "rename", async (from: string, to: string) => {
    if (to.endsWith("/.pending/mesh/messages.jsonl")) throw Object.assign(new Error("backup disk full"), { code: "ENOSPC" });
    await rename(from, to);
  });
  await assert.rejects(startDaemon(home), /backup disk full/);
  assert.equal(fs.existsSync(meshTransactionsDir(home)), false);
  for (const [name, body] of files) assert.equal(fs.readFileSync(path.join(home, name), "utf8"), body);
  assert.match(readLoadReport(home), /startup error: backup disk full/);
  fault.mock.restore();
  const reopened = await startDaemon(home);
  try {
    assert.equal(reopened.mesh.store.get("before-update")?.message.seq, 7);
  } finally {
    await reopened.stop("test");
  }
});

test("format-2 recovery refuses missing or corrupt state even with a valid format-1 backup", async (t) => {
  const home = tmpHome("ymig-unreadable-");
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  legacy(home);
  const first = await startDaemon(home);
  await first.stop("test");
  const before = marker(home);
  await fenceRestoredHome(home);
  assert.deepEqual(marker(home).meshMigration, before.meshMigration);
  const dir = meshTransactionsDir(home);
  const snapshot = path.join(dir, "snapshot.jsonl");
  const saved = fs.readFileSync(snapshot);
  fs.unlinkSync(snapshot);
  await assert.rejects(startDaemon(home), /missing complete mesh snapshot/);
  assert.equal(marker(home).stateFormat, 2);
  fs.writeFileSync(snapshot, saved);
  fs.appendFileSync(path.join(dir, "changes-1.jsonl"), '{"kind":"wrong"}\n');
  await assert.rejects(startDaemon(home), /invalid mesh transaction/);
  assert.match(readLoadReport(home), /startup error:.*invalid mesh transaction/);
  assert.equal(marker(home).restoreFence.appliedAt, undefined);
});

test("a missing root marker cannot replace an existing transaction history", async (t) => {
  const home = tmpHome("ymig-root-");
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  legacy(home);
  const first = await startDaemon(home);
  try {
    await first.mesh.store.edit(draft => draft.update("before-update", { noticed: true }));
  } finally {
    await first.stop("test");
  }
  const file = path.join(home, "state.json");
  const bytes = fs.readFileSync(file);
  const segment = path.join(meshTransactionsDir(home), "changes-1.jsonl");
  const original = fs.readFileSync(segment);
  fs.unlinkSync(file);
  await assert.rejects(startDaemon(home), /transactions exist without an authoritative state format marker/);
  assert.deepEqual(fs.readFileSync(segment), original);
  fs.writeFileSync(file, bytes);
  const reopened = await startDaemon(home);
  try {
    assert.equal(reopened.mesh.store.get("before-update")?.noticed, true);
  } finally {
    await reopened.stop("test");
  }
});
