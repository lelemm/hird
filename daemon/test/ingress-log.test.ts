import assert from "node:assert/strict";
import { spawn, type ChildProcessByStdio } from "node:child_process";
import { once } from "node:events";
import fs from "node:fs";
import path from "node:path";
import type { Readable } from "node:stream";
import { test } from "node:test";
import { ProviderIngress } from "../src/providers/ingress.js";
import type { ProviderEvent } from "../src/providers/types.js";
import { IngressLog, IngressRecordTooLarge } from "../src/providers/ingress-log.js";
import { DEFAULT_JOURNAL_OPTIONS, Journal } from "../src/session/journal.js";
import type { ThreadEvent } from "../src/protocol/generated/types.js";
import { Persistence, StorageBackpressure, type AppendIo } from "../src/util/persist.js";
import { tmpHome } from "./helpers.js";

function fact(ordinal: number, body = `observed ${ordinal}`) {
  return {
    source: { instance: "codex-1", store: "native-store", generation: "subscription-1", ordinal },
    observedAt: "2026-12-03T00:00:00.000Z",
    fact: body,
  };
}

function write(fd: number, bytes: Buffer): Promise<number> {
  return new Promise((resolve, reject) => {
    fs.write(fd, bytes, (error, written) => error ? reject(error) : resolve(written));
  });
}

test("a raised request blocks Delete from carrier admission through destination persistence", async () => {
  const home = tmpHome("ingress-delete-");
  let apply!: () => void;
  const atDestination = new Promise<void>(resolve => { apply = resolve; });
  let release!: () => void;
  const destinationBarrier = new Promise<void>(resolve => { release = resolve; });
  const ingress = await ProviderIngress.open(home, async ({ fact }) => {
    assert.equal(fact.type, "requestRaised");
    apply();
    await destinationBarrier;
  }, () => {}, () => {});
  const source = await ingress.source("provider", "store");
  try {
    let committed = false;
    let confirm!: () => void;
    const confirmation = new Promise<void>(resolve => { confirm = resolve; });
    assert.equal(source.offer({ type: "requestRaised", thread: "thread", turnId: "turn", requestId: "question",
      request: { requestKind: "question", questions: [] }, persisted: (error) => {
        assert.ifError(error);
        committed = true;
        confirm();
      } }), true);
    assert.equal(ingress.hasPendingRequest("provider", "store", "thread"), true);
    assert.equal(ingress.hasPendingRequest("provider", "other-store", "thread"), false);
    await atDestination;
    assert.equal(ingress.applicationProgress.unapplied, 1);
    assert.equal(ingress.applicationProgress.uncheckpointed, 0);
    assert.ok((ingress.applicationProgress.oldestUnappliedMs ?? -1) >= 0);
    assert.equal(ingress.hasPendingRequest("provider", "store", "thread"), true);
    assert.equal(committed, false);
    release();
    await confirmation;
    await ingress.drain();
    assert.equal(ingress.applicationProgress.unapplied, 0);
    assert.equal(ingress.applicationProgress.oldestUnappliedMs, undefined);
    assert.equal(ingress.hasPendingRequest("provider", "store", "thread"), false);
  } finally {
    release();
    await source.close(true);
    assert.ok(await ingress.close());
    assert.equal(ingress.applicationProgress.uncheckpointed, 0);
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("provider ingress recovers persisted plan proposals and subsequent terminal facts", async () => {
  const home = tmpHome("ingress-plan-replay-");
  const log = await IngressLog.open<import("../src/providers/types.js").ProviderEvent>(home, () => {});
  const proposal = { type: "planProposed", thread: "thread", turnId: "turn", nativeId: "plan",
    markdown: "# Proposal" } as const;
  const terminal = { type: "turnCompleted", thread: "thread", turnId: "turn", status: "completed" } as const;
  // Simulate a previous daemon that persisted the proposal but could not apply it.
  await log.append({ ...fact(1), fact: proposal });
  await log.append({ ...fact(2), fact: terminal });
  assert.ok(await log.close());
  const applied: { fact: import("../src/providers/types.js").ProviderEvent; live: boolean }[] = [];
  const ingress = await ProviderIngress.open(home, async ({ fact }, live) => {
    applied.push({ fact, live });
  }, () => {}, () => {});
  const source = await ingress.source("provider", "store");
  try {
    await ingress.settleAdmitted();
    assert.deepEqual(applied, [{ fact: proposal, live: false }, { fact: terminal, live: false }]);
    // Claude proposals can also carry the native request ID. The next live terminal
    // observation must still be applied, with its persistence callback confirmed.
    const liveProposal = { ...proposal, requestId: "plan-exit" };
    const confirmed = new Promise<void>((resolve, reject) => {
      assert.equal(source.offer({ ...liveProposal, persisted: error => error ? reject(error) : resolve() }), true);
    });
    assert.equal(source.offer(terminal), true);
    await confirmed;
    await ingress.settleAdmitted();
    assert.deepEqual(applied.slice(2), [{ fact: liveProposal, live: true }, { fact: terminal, live: true }]);
    assert.ok(await ingress.close());
  } finally {
    await source.close(true);
    await ingress.close();
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("provider ingress makes an ordered prefix readable only after the batch barrier", async () => {
  const home = tmpHome("ingress-batch-");
  let release!: () => void;
  const hold = new Promise<void>((resolve) => { release = resolve; });
  let atBarrier!: () => void;
  const syncing = new Promise<void>((resolve) => { atBarrier = resolve; });
  let barriers = 0;
  const io: AppendIo = {
    append: write,
    sync: async fd => {
      barriers++;
      atBarrier();
      await hold;
      fs.fsyncSync(fd);
    },
  };
  const log = await IngressLog.open<string>(home, () => {}, undefined, new Persistence(() => {}, io));
  try {
    const first = log.append(fact(1));
    const second = log.append(fact(2));
    await syncing;
    assert.equal(log.progress.committed, 0);
    assert.equal(await log.read(1), undefined);
    await assert.rejects(log.checkpoint(1), /uncommitted/);
    release();
    assert.deepEqual(await Promise.all([first, second]), [1, 2]);
    assert.equal(barriers, 1);
    assert.equal(log.progress.pendingBytes, 0);
    assert.deepEqual(await log.read(1), { ...fact(1), position: 1 });
    assert.deepEqual(await log.read(2), { ...fact(2), position: 2 });
  } finally {
    release();
    await log.close();
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("provider ingress replays its durable suffix and can continue after reclaim", async () => {
  const home = tmpHome("ingress-recover-");
  let log = await IngressLog.open<string>(home, () => {});
  try {
    assert.equal(await log.append(fact(1)), 1);
    assert.equal(await log.append(fact(2)), 2);
    await log.checkpoint(1);
    assert.ok(await log.close());
    const dir = path.join(home, "provider-ingress");
    fs.appendFileSync(path.join(dir, "1.jsonl"), '{"partial":');
    log = await IngressLog.open<string>(home, () => {});
    assert.equal(log.progress.applied, 1);
    assert.equal(log.progress.committed, 2);
    assert.equal(await log.read(1), undefined);
    assert.deepEqual(await log.read(2), { ...fact(2), position: 2 });
    assert.equal(await log.append(fact(3)), 3);
    await log.checkpoint(3);
    assert.ok(await log.close());
    log = await IngressLog.open<string>(home, () => {});
    assert.equal(log.progress.applied, 3);
    assert.equal(log.progress.diskBytes, 0);
    assert.equal(await log.append(fact(4)), 4);
  } finally {
    await log.close();
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("a persisted Plan proposal and the later turn completions replay without fencing ingress", async () => {
  const home = tmpHome("ingress-plan-replay-");
  const events: ProviderEvent[] = [
    { type: "turnStarted", thread: "original", turnId: "turn" },
    { type: "planProposed", thread: "original", turnId: "turn", nativeId: "plan", markdown: "# Preserved plan" },
    { type: "turnCompleted", thread: "original", turnId: "turn", status: "completed" },
    { type: "turnStarted", thread: "fork", turnId: "fork-turn" },
    { type: "planProposed", thread: "fork", turnId: "fork-turn", nativeId: "fork-plan", markdown: "# Fork plan", requestId: "request" },
    { type: "turnCompleted", thread: "fork", turnId: "fork-turn", status: "completed" },
  ];
  const seen: ProviderEvent[] = [];
  try {
    const log = await IngressLog.open<ProviderEvent>(home, () => {});
    try {
      for (const [index, event] of events.entries()) {
        await log.append({ ...fact(index + 1), fact: event });
      }
      await log.checkpoint(1); // Previous daemon stopped immediately before the proposal.
    } finally { assert.ok(await log.close()); }

    const ingress = await ProviderIngress.open(home, async ({ fact }, live) => {
      assert.equal(live, false);
      seen.push(fact);
    }, () => {}, () => {});
    try {
      await ingress.settleAdmitted();
      assert.deepEqual(seen, events.slice(1));
    } finally { assert.ok(await ingress.close()); }
    const reopened = await IngressLog.open<ProviderEvent>(home, () => {});
    try { assert.equal(reopened.progress.applied, events.length); }
    finally { await reopened.close(); }
  } finally { fs.rmSync(home, { recursive: true, force: true }); }
});

test("an oversized observation streams through a dedicated segment in source order", async () => {
  const home = tmpHome("ingress-carrier-");
  const limits = { diskBytes: 8192, outstandingBytes: 4096, recordBytes: 512, maximumCarrierRecordBytes: 4096 };
  let log = await IngressLog.open<string>(home, () => {}, limits);
  try {
    const first = log.append(fact(1));
    const large = fact(2, "x".repeat(2300));
    const second = log.append(large);
    assert.throws(() => log.append(fact(3)), StorageBackpressure);
    assert.deepEqual(await Promise.all([first, second]), [1, 2]);
    assert.equal(await log.append(fact(3)), 3);
    await log.checkpoint(1);
    assert.ok(await log.close());
    const temp = path.join(home, "provider-ingress", "2.jsonl.tmp-1234-87654321");
    fs.writeFileSync(temp, "never published");
    log = await IngressLog.open<string>(home, () => {}, limits);
    assert.equal(fs.existsSync(temp), false);
    assert.equal(log.progress.applied, 1);
    assert.deepEqual(await log.read(2), { ...large, position: 2 });
    assert.deepEqual(await log.read(3), { ...fact(3), position: 3 });
  } finally {
    await log.close();
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("provider ingress distinguishes a quota refusal from an uncertain write", async () => {
  const home = tmpHome("ingress-stall-");
  let succeed = true;
  const io: AppendIo = {
    append: write,
    sync: async fd => {
      if (!succeed) throw Object.assign(new Error("injected ENOSPC"), { code: "ENOSPC" });
      fs.fsyncSync(fd);
    },
  };
  let log = await IngressLog.open<string>(home, () => {}, {
    diskBytes: 2048, outstandingBytes: 4096, recordBytes: 1024,
  }, new Persistence(() => {}, io));
  try {
    const { source: { ordinal: _, ...scope }, observedAt } = fact(1);
    await log.beginCoverage(scope, observedAt);
    assert.throws(() => log.append(fact(1, "x".repeat(1200))), IngressRecordTooLarge);
    assert.equal(log.progress.committed, 0);
    assert.equal(await log.append(fact(1)), 1);
    succeed = false;
    await assert.rejects(log.append(fact(2)), /ENOSPC/);
    assert.equal(log.progress.committed, 1);
    assert.deepEqual(await log.read(1), { ...fact(1), position: 1 });
    assert.equal(await log.read(2), undefined);
    assert.throws(() => log.append(fact(3)), /ENOSPC/);
    assert.equal(await log.close(), false);
    log = await IngressLog.open<string>(home, () => {});
    assert.deepEqual(log.gaps, [{ instance: scope.instance, store: scope.store, gapSince: observedAt }]);
    const successor = { ...scope, generation: "subscription-2" };
    await log.beginCoverage(successor, "2026-12-03T01:00:00.000Z");
    await log.endCoverage(successor, true);
    assert.deepEqual(log.gaps, [{ instance: scope.instance, store: scope.store, gapSince: observedAt }]);
  } finally {
    await log.close();
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("only one journal event survives a kill on either side of the ingress destination barrier", async () => {
  const event: ThreadEvent = {
    type: "itemCompleted",
    item: { id: "native-42", turnId: "turn-a", status: "completed", kind: "notice", noticeKind: "warning", text: "noticed once" },
  };
  const identity = { ingress: { id: "subscription-1:1", position: 1 } };
  for (const afterDestination of [false, true]) {
    const home = tmpHome("ingress-destination-");
    const dir = path.join(home, "journal");
    fs.mkdirSync(dir);
    const child: ChildProcessByStdio<null, Readable, null> = spawn(process.execPath, ["--input-type=module", "-e", `
      import { IngressLog } from ${JSON.stringify(new URL("../src/providers/ingress-log.js", import.meta.url).href)};
      import { DEFAULT_JOURNAL_OPTIONS, Journal } from ${JSON.stringify(new URL("../src/session/journal.js", import.meta.url).href)};
      import { Persistence } from ${JSON.stringify(new URL("../src/util/persist.js", import.meta.url).href)};
      const log = await IngressLog.open(${JSON.stringify(home)}, () => {});
      await log.append(${JSON.stringify(fact(1))});
      if (${afterDestination}) {
        const p = new Persistence(() => {});
        const journal = Journal.open(${JSON.stringify(dir)}, { ...DEFAULT_JOURNAL_OPTIONS, persistence: p }, true);
        await journal.appendDurable(${JSON.stringify(event)}, ${JSON.stringify(identity)});
      }
      process.stdout.write("barrier\\n");
      setInterval(() => {}, 1000);
    `], { stdio: ["ignore", "pipe", "inherit"] });
    const exited = once(child, "exit") as Promise<[number | null, NodeJS.Signals | null]>;
    let log: IngressLog<string> | undefined;
    let journal: Journal | undefined;
    const writer = new Persistence(() => {});
    try {
      const reached = once(child.stdout, "data");
      const result = await Promise.race([
        reached.then(([data]) => String(data)),
        exited.then(([code, signal]) => `exited ${code ?? signal}`),
      ]);
      assert.match(result, /^barrier/);
      child.kill("SIGKILL");
      const [, signal] = await exited;
      assert.equal(signal, "SIGKILL");
      log = await IngressLog.open<string>(home, () => {});
      assert.equal((await log.read(1))?.fact, fact(1).fact);
      journal = Journal.open(dir, {
        ...DEFAULT_JOURNAL_OPTIONS,
        persistence: writer,
        uncleanStartAt: Date.now(),
        appliedIngress: () => log!.progress.applied,
      }, !afterDestination);
      await journal.appendDurable(event, identity);
      assert.equal(journal.entries().length, 1);
      assert.equal(journal.entries()[0]?.event.type, "itemCompleted");
      journal.trimThrough(journal.headSeq);
      assert.equal(journal.entries().length, 1);
      await log.checkpoint(1);
      journal.trimThrough(journal.headSeq);
      assert.equal(journal.entries().length, 0);
    } finally {
      if (child.exitCode === null && child.signalCode === null) child.kill("SIGKILL");
      await exited;
      await journal?.close();
      await writer.close();
      await log?.close();
      fs.rmSync(home, { recursive: true, force: true });
    }
  }
});
