import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { FORMAT_ONE_BACKUPS } from "../src/mesh/backup.js";
import { toolOutputs } from "../src/mesh/legacy-outputs.js";
import { readFormatOne, type MessageRecord } from "../src/mesh/store.js";
import { meshTransactionsDir } from "../src/mesh/transactions.js";
import { fenceRestoredHome, readLoadReport, restoreFormatOne } from "../src/session/daemon.js";
import { threadDirName, type RequestRecord } from "../src/session/thread.js";
import { fsio, sha256Hex } from "../src/util/fsx.js";
import { client, fakeOf, startDaemon, startThread, tmpHome, until } from "./helpers.js";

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

test("format-1 rollback reconciles local mail, quarantines relays, and retains the committed tool body", async (t) => {
  const home = tmpHome("yrb-current-");
  const saved = tmpHome("yrb-saved-");
  t.after(() => {
    fs.rmSync(home, { recursive: true, force: true });
    fs.rmSync(saved, { recursive: true, force: true });
  });
  legacy(home);
  const oldLog = path.join(home, "mesh", "messages.jsonl");
  const original = JSON.parse(fs.readFileSync(oldLog, "utf8"));
  const pendingRelay = {
    message: { ...original.rec.message, id: "relay", to: "other/worker", seq: 4 },
    inbox: false, outbox: true, outState: "relayPending", sender: "worker", storedAt: Date.now(),
  };
  fs.appendFileSync(oldLog, `${JSON.stringify({ op: "put", rec: pendingRelay })}\n`);

  const d = await startDaemon(home);
  const c = await client(d);
  const content = "x".repeat(39996) + "TAIL";
  let output!: string;
  let versioned!: string;
  let implicit!: string;
  try {
    const { threadId, turnId } = await startThread(c, "/fake say ready");
    const rt = d.core.thread(threadId)!;
    const id = "rollback-output";
    fakeOf(d).events.emit({ type: "itemCompleted", thread: rt.record.native, item: {
      id, turnId, kind: "toolCall", tool: "command", title: "output fixture", status: "completed", output: content,
    } });
    const reference = await until(() => rt.journal?.outputReference(id));
    await until(() => !rt.activeTurn);
    await rt.journal!.drain();
    assert.equal(reference.bytes, Buffer.byteLength(content));
    output = path.join(rt.dir, "outputs", `${sha256Hex(id).slice(0, 32)}.out`);
    versioned = output.replace(/\.out$/, `.${sha256Hex(reference.version).slice(0, 32)}.out`);
    assert.equal(fs.existsSync(output), false);
    // References remain recoverable even after their original item rows leave the journal.
    rt.journal!.trimThrough(rt.journal!.headSeq);
    const implicitId = "legacy-output";
    implicit = path.join(rt.dir, "outputs", `${sha256Hex(implicitId).slice(0, 32)}.out`);
    fs.writeFileSync(implicit, content + "extra bytes");
    await rt.journal!.appendDurable({ type: "itemCompleted", item: {
      id: implicitId, turnId, kind: "toolCall", tool: "command", title: "legacy output",
      status: "completed", output: content.slice(0, 16_384), outputBytes: Buffer.byteLength(content), outputTruncated: true,
    } });
    await d.mesh.store.edit(edit => {
      edit.update("before-update", { inState: "consumed", turnId: "turn-2", receipt: { status: "delivered" } });
      const record = structuredClone(original.rec);
      record.message.id = "after-update";
      record.message.seq = edit.nextSeq(record.message.from, record.message.to);
      edit.put(record);
    });
  } finally {
    await c.close();
    await d.stop("test");
  }
  fs.appendFileSync(versioned, "uncommitted suffix");
  assert.equal(fs.statSync(implicit).size, Buffer.byteLength(content + "extra bytes"));
  const journal = path.join(path.dirname(path.dirname(implicit)), "journal");
  const replay = ["events.jsonl", "events.append.jsonl"].map(name => {
    const file = path.join(journal, name);
    return fs.existsSync(file) ? fs.readFileSync(file, "utf8") : "";
  }).join("");
  assert.ok(replay.includes("legacy-output"));
  assert.match(fs.readFileSync(path.join(journal, "meta.json"), "utf8"), /"rollback-output"/);
  fs.cpSync(home, saved, { recursive: true });
  assert.equal(marker(home).clean, true);
  const priorRoot = fs.readFileSync(path.join(home, "state.json"));
  const rename = fsio.rename;
  const fault = t.mock.method(fsio, "rename", async (source: string, destination: string) => {
    if (destination === path.join(home, "mesh", "state.json")) throw Object.assign(new Error("rollback disk full"), { code: "ENOSPC" });
    await rename(source, destination);
  });
  await assert.rejects(restoreFormatOne(home, saved), /rollback disk full/);
  assert.deepEqual(fs.readFileSync(path.join(home, "state.json")), priorRoot);
  assert.equal(fs.readFileSync(implicit, "utf8"), content);
  fault.mock.restore();

  const result = await restoreFormatOne(home, saved);
  assert.match(result, /1 terminal dispositions restored, 1 quarantined, 1 tool bodies published/);
  assert.equal(await restoreFormatOne(home, saved), result);
  assert.equal(marker(home).stateFormat, 1);
  assert.equal(marker(home).clean, false);
  assert.ok(marker(home).restoreFence.requestedAt);
  assert.match(readLoadReport(home), /restore fence: pending[\s\S]*mesh rollback: 1 quarantined/);
  assert.deepEqual(fs.readFileSync(path.join(saved, "state.json")), priorRoot);
  assert.equal(fs.readFileSync(output, "utf8"), content);
  assert.equal(fs.readFileSync(implicit, "utf8"), content);

  const restored = readFormatOne(home);
  assert.equal(restored.records.get("before-update")?.inState, "consumed");
  assert.equal(restored.records.get("before-update")?.turnId, "turn-2");
  assert.equal(restored.records.get("relay")?.outState, "done");
  assert.equal(restored.records.get("relay")?.receipt?.status, "outcomeUnknown");
  assert.equal(restored.records.get("after-update"), undefined);
  assert.equal(restored.state.seqs["local/worker\u0000local/parent"], 8);
});

test("rollback preserves incoming deduplication and outstanding terminal receipts across migration", async (t) => {
  const home = tmpHome("yrb-incoming-");
  const saved = tmpHome("yrb-preserved-");
  t.after(() => {
    fs.rmSync(home, { recursive: true, force: true });
    fs.rmSync(saved, { recursive: true, force: true });
  });
  legacy(home);
  const delivery = { status: "delivered", handling: "delivered" } as const;
  const incoming = (id: string, seq: number): MessageRecord => ({
    message: { id, from: "other/worker", to: "local/parent", seq, kind: "message", text: "report", sentAt: new Date().toISOString() },
    inbox: true, outbox: false, inState: "pending", recipient: "parent", receipt: { status: "queued" }, storedAt: Date.now(),
  });
  const rows = [incoming("owed", 1), incoming("quarantined", 2), {
    ...incoming("already-acked", 3), inState: "consumed", receipt: delivery, receiptPending: true,
  }];
  const source = (id: string, seq: number, outState: MessageRecord["outState"]): MessageRecord => {
    const { message, receipt, storedAt } = incoming(id, seq);
    return { message: { ...message, from: "local/parent", to: "other/worker" }, inbox: false, outbox: true,
      outState, sender: "parent", sentTurn: "turn-1", receipt, storedAt };
  };
  for (const rec of [...rows, source("older-relay", 1, "relayed")]) {
    fs.appendFileSync(path.join(home, "mesh", "messages.jsonl"), `${JSON.stringify({ op: "put", rec })}\n`);
  }

  const d = await startDaemon(home);
  try {
    await d.mesh.store.edit(edit => {
      edit.update("owed", { inState: "consumed", turnId: "turn-2", receipt: delivery, receiptPending: true });
      edit.update("already-acked", { receiptPending: false });
      edit.put({ ...incoming("late-consumed", 4), inState: "consumed", turnId: "turn-3", receipt: delivery, receiptPending: true });
      edit.put(incoming("late-pending", 5));
      edit.put({ ...incoming("late-rejected", 6), inbox: false, outState: "done", receipt: { status: "failed", reason: "threadDeleted" } });
      edit.update("older-relay", { outState: "done", receipt: delivery });
      edit.put(source("new-relayed", 2, "relayed"));
      edit.put(source("handoff-unconfirmed", 3, "relayPending"));
      for (const [index, status] of (["relayPending", "relayed"] as const).entries()) {
        const answer = `The first-task answer ${index}`;
        const result = source(`m_spawn_result_${index}`, 4 + index * 2, "done");
        edit.put({ ...result, message: { ...result.message, kind: "result" }, fallbackNotice: answer,
          receipt: { status: "failed", reason: "policyDenied" } });
        const report = source(`m_turn_report_${index}`, 5 + index * 2, status);
        edit.put({ ...report, message: { ...report.message, kind: "notice", text: answer }, sender: undefined, sentTurn: undefined });
      }
    });
  } finally {
    await d.stop("test");
  }
  fs.cpSync(home, saved, { recursive: true });
  const result = await restoreFormatOne(home, saved);
  assert.match(result, /3 incoming IDs retained for deduplication and 4 pending receipt obligations/);
  assert.match(result, /6 source IDs retained for future receipts/);
  assert.match(result, /1 passive reports still awaiting a relay ACK/);
  const records = readFormatOne(home).records;
  assert.equal(records.get("owed")?.inState, "consumed");
  assert.deepEqual(records.get("owed")?.receipt, delivery);
  assert.equal(records.get("quarantined")?.inState, "outcomeUnknown");
  assert.equal(records.get("quarantined")?.receipt?.status, "outcomeUnknown");
  for (const id of ["late-consumed", "late-pending", "late-rejected"]) {
    assert.equal(records.get(id)?.inbox, false);
    assert.equal(records.get(id)?.outbox, false);
  }
  assert.deepEqual(records.get("late-consumed")?.receipt, delivery);
  assert.equal(records.get("late-pending")?.receipt?.status, "outcomeUnknown");
  assert.equal(records.get("late-rejected")?.receipt?.reason, "threadDeleted");
  assert.deepEqual([...records.values()].filter(record => record.receiptPending).map(record => record.message.id),
    ["owed", "quarantined", "late-consumed", "late-pending"]);
  for (const id of ["older-relay", "new-relayed", "handoff-unconfirmed"]) {
    const row = records.get(id);
    assert.equal(row?.outState, "done");
    assert.equal(row.outbox, true);
    assert.equal(row.sender, "parent");
    assert.equal(row.sentTurn, "turn-1");
  }
  assert.deepEqual(records.get("older-relay")?.receipt, delivery);
  assert.equal(records.get("new-relayed")?.receipt?.status, "queued");
  assert.equal(records.get("handoff-unconfirmed")?.receipt?.status, "outcomeUnknown");
  assert.equal(records.get("m_spawn_result_0")?.fallbackNotice, "The first-task answer 0");
  assert.equal(records.get("m_spawn_result_1")?.fallbackNotice, "The first-task answer 1");
  assert.equal(records.get("m_spawn_result_0")?.outState, "done");
  assert.equal(records.get("m_spawn_result_1")?.outState, "done");
  assert.equal(records.get("m_turn_report_0")?.outState, "relayPending");
  assert.equal(records.get("m_turn_report_1")?.outState, "done");
  const receiptFile = path.join(home, "mesh-format1-rollback.json");
  const receipt = JSON.parse(fs.readFileSync(receiptFile, "utf8"));
  delete receipt.pendingReports;
  fs.writeFileSync(receiptFile, JSON.stringify(receipt));
  assert.match(readLoadReport(home), /mesh downgrade: restore the preserved format-2 home/);
  await assert.rejects(restoreFormatOne(home, saved), /protect cross-target deliveries/);
});

test("rollback keeps format 2 selected while a P584 answer needs delivery", async (t) => {
  const home = tmpHome("yrb-question-");
  const saved = tmpHome("yrb-preserved-");
  t.after(() => {
    fs.rmSync(home, { recursive: true, force: true });
    fs.rmSync(saved, { recursive: true, force: true });
  });
  const daemon = await startDaemon(home);
  const c = await client(daemon);
  let ledger!: string;
  try {
    const started = await startThread(c, "/fake say ready");
    const rt = daemon.core.thread(started.threadId)!;
    await until(() => !rt.activeTurn);
    const at = new Date().toISOString();
    const request: RequestRecord = {
      requestId: "mq-pending-rollback", itemId: "request:mq-pending-rollback", turnId: started.turnId,
      requestKind: "question", state: "pending", secretQuestions: [], meshQuestion: {
        body: { questions: [{ id: "q1", text: "Continue?", options: [] }] }, openedAt: at, detached: true,
        answerIntent: { opId: "saved-before-rollback", resolution: { by: "client", at,
          answer: { requestKind: "question", answers: { q1: { selected: ["Yes"] } } } } },
      },
    };
    await rt.saveRequests(request);
    ledger = path.join(rt.dir, "requests.json");
  } finally {
    await c.close();
    await daemon.stop("test");
  }
  fs.cpSync(home, saved, { recursive: true });
  const priorRoot = fs.readFileSync(path.join(home, "state.json"));
  const priorLedger = fs.readFileSync(ledger);
  await assert.rejects(restoreFormatOne(home, saved), /legacy rollback cannot preserve pending question mq-pending-rollback/);
  assert.deepEqual(fs.readFileSync(path.join(home, "state.json")), priorRoot);
  assert.deepEqual(fs.readFileSync(ledger), priorLedger);

  const staged = path.join(path.dirname(ledger), "journal", "requests.json.pending-recovery.0000000000000001-staged.initial.json");
  fs.renameSync(ledger, staged);
  await assert.rejects(restoreFormatOne(home, saved), /legacy rollback cannot preserve staged requests/);
  assert.deepEqual(fs.readFileSync(path.join(home, "state.json")), priorRoot);
  assert.deepEqual(fs.readFileSync(staged), priorLedger);
});

test("rollback refuses a mismatched preserved copy and unreadable tool output without selecting format 1", async (t) => {
  const home = tmpHome("yrb-refusal-");
  const saved = tmpHome("yrb-preserved-");
  t.after(() => {
    fs.rmSync(home, { recursive: true, force: true });
    fs.rmSync(saved, { recursive: true, force: true });
  });
  const d = await startDaemon(home);
  const c = await client(d);
  let bodyFile!: string;
  try {
    await assert.rejects(restoreFormatOne(home, saved), /still owns/);
    const { threadId, turnId } = await startThread(c, "/fake say ready");
    const rt = d.core.thread(threadId)!;
    const id = "rollback-missing";
    fakeOf(d).events.emit({ type: "itemCompleted", thread: rt.record.native, item: {
      id, turnId, kind: "toolCall", tool: "command", title: "output", status: "completed", output: "z".repeat(40000),
    } });
    const ref = await until(() => rt.journal?.outputReference(id));
    bodyFile = path.join(rt.dir, "outputs", `${sha256Hex(id).slice(0, 32)}.${sha256Hex(ref.version).slice(0, 32)}.out`);
  } finally {
    await c.close();
    await d.stop("test");
  }
  fs.cpSync(home, saved, { recursive: true });
  const segment = path.join(meshTransactionsDir(saved), "changes-1.jsonl");
  const original = fs.readFileSync(segment);
  fs.appendFileSync(segment, "different");
  await assert.rejects(restoreFormatOne(home, saved), /size or type changed|differs/);
  assert.equal(marker(home).stateFormat, 2);
  fs.writeFileSync(segment, original);
  fs.unlinkSync(bodyFile);
  await assert.rejects(restoreFormatOne(home, saved), /ENOENT.*\.out/);
  assert.equal(marker(home).stateFormat, 2);
});

function legacyThread(home: string, id: string): string {
  const dir = path.join(home, "threads", threadDirName(id));
  fs.mkdirSync(dir, { recursive: true });
  fs.writeFileSync(path.join(dir, "thread.json"), JSON.stringify({
    id, native: `native-${id}`, instance: "pi_fake", kind: "fake", storeKey: null, cwd: home,
    originKind: "yaac", createdAt: "2026-12-03T00:00:00Z", updatedAt: "2026-12-03T00:00:00Z",
  }));
  return dir;
}

function legacySpool(home: string, seq: number) {
  const dir = legacyThread(home, "t_legacy_spool");
  const journal = path.join(dir, "journal");
  const outputDir = path.join(dir, "outputs");
  fs.mkdirSync(journal);
  fs.mkdirSync(outputDir);
  fs.writeFileSync(path.join(journal, "meta.json"), JSON.stringify({
    epoch: 1, headSeq: seq, trimmedThrough: 0,
    ...(seq > 1 ? { replayAfterGap: seq - 1 } : {}), complete: seq === 1,
  }));
  const id = "legacy-output";
  const body = "z".repeat(40000);
  fs.writeFileSync(path.join(journal, "events.jsonl"), `${JSON.stringify({
    seq, event: { type: "itemCompleted", item: { id, turnId: "native-turn", kind: "toolCall", tool: "command",
      title: "legacy output", status: "completed", output: body.slice(0, 16384), outputTruncated: true, outputBytes: body.length } },
  })}\n`);
  return { journal, outputDir, body, file: path.join(outputDir, `${sha256Hex(id).slice(0, 32)}.out`) };
}

for (const variant of ["recorded gap", "unreadable outputs"] as const) {
  test(`optional rollback evidence cannot block format-2 startup (${variant})`, async (t) => {
    const home = tmpHome("ymig-no-output-evidence-");
    t.after(() => fs.rmSync(home, { recursive: true, force: true }));
    legacy(home);
    const { file, body, outputDir, journal } = legacySpool(home, variant === "recorded gap" ? 2 : 1);
    fs.writeFileSync(file, body);
    if (variant === "recorded gap") {
      assert.throws(() => toolOutputs(journal, true), /the legacy reader cannot verify journal replay coverage/);
    }
    const questionThread = "t_other";
    const question = legacyThread(home, questionThread);
    fs.writeFileSync(path.join(question, "requests.json"), JSON.stringify([{
      requestId: "pending-unrelated", itemId: "request:pending-unrelated", turnId: "t2", requestKind: "question", state: "pending",
      secretQuestions: [], meshQuestion: { body: { questions: [{ id: "q1", text: "Still pending?", options: [] }] },
        openedAt: "2026-12-03T00:00:00Z", detached: true },
    }]));
    const readdir = fs.promises.readdir;
    let faultObserved = false;
    const fault = variant === "unreadable outputs" ? t.mock.method(fs.promises, "readdir", async (...args: Parameters<typeof readdir>) => {
      if (args[0] === outputDir) {
        faultObserved = true;
        throw Object.assign(new Error("outputs directory unreadable"), { code: "EACCES" });
      }
      return Reflect.apply(readdir, fs.promises, args);
    }) : undefined;
    const d = await startDaemon(home).finally(() => fault?.mock.restore());
    try {
      assert.equal(marker(home).stateFormat, 2);
      assert.equal(faultObserved, variant === "unreadable outputs");
      const c = await client(d);
      try {
        const list = await c.request("thread/sync", {});
        assert.equal(list.changed.find((thread: { id: string }) => thread.id === questionThread)?.state, "needsAttention");
      } finally {
        await c.close();
      }
      assert.equal(d.core.thread(questionThread)?.requests.get("pending-unrelated")?.state, "pending");
    } finally {
      await d.stop("test");
    }
    assert.equal(fs.readFileSync(file, "utf8"), body);
    const manifest = path.join(home, marker(home).meshMigration.backup, "manifest.json");
    assert.equal(JSON.parse(fs.readFileSync(manifest, "utf8")).shortToolOutputs, undefined);
    if (variant === "unreadable outputs") {
      assert.match(readLoadReport(home), /mesh format-1 output evidence unavailable: count=/);
    }
  });
}

for (const variant of ["inherited short", "became short", "changed short"] as const) {
  test(`format-1 rollback verifies a short legacy spool (${variant})`, async (t) => {
    const home = tmpHome("yrb-legacy-spool-");
    const saved = tmpHome("yrb-legacy-saved-");
    t.after(() => {
      fs.rmSync(home, { recursive: true, force: true });
      fs.rmSync(saved, { recursive: true, force: true });
    });
    legacy(home);
    const { file, body } = legacySpool(home, 1);
    const original = Buffer.from("short legacy bytes");
    fs.writeFileSync(file, variant === "became short" ? body : original);
    const d = await startDaemon(home);
    await d.stop("test");
    assert.equal(marker(home).clean, true);
    if (variant === "became short") fs.writeFileSync(file, original);
    if (variant === "changed short") fs.writeFileSync(file, Buffer.alloc(original.length, 65));
    fs.cpSync(home, saved, { recursive: true });
    if (variant !== "inherited short") {
      await assert.rejects(restoreFormatOne(home, saved), /legacy tool output is incomplete/);
      assert.equal(marker(home).stateFormat, 2);
      return;
    }
    const result = await restoreFormatOne(home, saved);
    assert.match(result, /inherited short tool output aliases preserved byte for byte \(1\)/i);
    assert.match(readLoadReport(home), /inherited short tool output aliases preserved byte for byte \(1\)/);
    assert.deepEqual(fs.readFileSync(file), original);
    assert.equal(marker(home).stateFormat, 1);
  });
}

test("a kill after the legacy export leaves format 2 selected until the final marker",
  { skip: process.platform !== "linux" }, async (t) => {
    const home = tmpHome("yrb-kill-");
    const saved = tmpHome("yrb-kill-saved-");
    t.after(() => {
      fs.rmSync(home, { recursive: true, force: true });
      fs.rmSync(saved, { recursive: true, force: true });
    });
    const daemon = await startDaemon(home);
    await daemon.stop("new home before rollback");
    const before = fs.readFileSync(path.join(home, "state.json"));
    fs.cpSync(home, saved, { recursive: true });
    const script = path.join(home, "kill-export.mjs");
    const persist = new URL("../src/util/persist.js", import.meta.url).href;
    const restore = new URL("../src/session/daemon.js", import.meta.url).href;
    fs.writeFileSync(script, `
      import { Persistence } from ${JSON.stringify(persist)};
      import { restoreFormatOne } from ${JSON.stringify(restore)};
      const replace = Persistence.prototype.replaceStream;
      Persistence.prototype.replaceStream = async function (file, kind, parts) {
        await replace.call(this, file, kind, parts);
        if (kind === "legacy mesh state") process.kill(process.pid, "SIGKILL");
      };
      await restoreFormatOne(process.argv[2], process.argv[3]);
    `);
    const killed = spawnSync(process.execPath, [script, home, saved], { encoding: "utf8", timeout: 10_000 });
    assert.equal(killed.signal, "SIGKILL", killed.stderr);
    assert.deepEqual(fs.readFileSync(path.join(home, "state.json")), before);
    assert.equal(marker(home).stateFormat, 2);
    assert.ok(fs.existsSync(path.join(home, "mesh", "state.json")));
    assert.match(await restoreFormatOne(home, saved), /0 legacy messages.*Restore fence pending/);
    assert.equal(marker(home).stateFormat, 1);
    assert.ok(marker(home).restoreLockRecoveredAt);
    assert.equal(marker(home).clean, false);
  });
