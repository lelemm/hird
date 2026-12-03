import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { IngressLog } from "../src/providers/ingress-log.js";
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
    await assert.rejects(log.append(fact(1, "x".repeat(1200))), StorageBackpressure);
    assert.equal(log.progress.committed, 0);
    assert.equal(await log.append(fact(1)), 1);
    succeed = false;
    await assert.rejects(log.append(fact(2)), /ENOSPC/);
    assert.equal(log.progress.committed, 1);
    assert.deepEqual(await log.read(1), { ...fact(1), position: 1 });
    assert.equal(await log.read(2), undefined);
    await assert.rejects(log.append(fact(3)), /ENOSPC/);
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
