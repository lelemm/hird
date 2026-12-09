import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { test } from "node:test";
import { OpLog, OP_RETENTION_MS } from "../src/session/ops.js";
import { Persistence, type AppendIo } from "../src/util/persist.js";

function gate() {
  let resolve!: () => void;
  let reject!: (error: Error) => void;
  const promise = new Promise<void>((yes, no) => { resolve = yes; reject = no; });
  return { promise, resolve, reject };
}

test("foreground persistence passes queued background work without starving it", async () => {
  const persistence = new Persistence(() => {});
  const active = gate();
  const inFlight = Array.from({ length: 3 }, () => persistence.perform(() => active.promise));
  const order: string[] = [];
  const submit = (name: string, foreground = false) => persistence.perform(async () => {
    order.push(name);
  }, foreground);
  const queued = [submit("normal"), ...Array.from({ length: 6 }, (_, n) => submit(`foreground ${n}`, true))];
  assert.deepEqual(order, []);
  active.resolve();
  await Promise.all([...inFlight, ...queued]);
  assert.deepEqual(order, ["foreground 0", "foreground 1", "foreground 2", "foreground 3", "normal", "foreground 4", "foreground 5"]);
  assert.ok(await persistence.close());
});

/** A crash keeps only the bytes covered by a completed sync. */
class FakeDisk implements AppendIo {
  readonly written = new Map<number, Buffer>();
  readonly durable = new Map<number, Buffer>();
  readonly syncing: Array<{ fd: number; sync: ReturnType<typeof gate> }> = [];
  private nextSync?: () => void;
  maxWrite = Infinity;
  failAfterFirst = false;
  private writes = 0;
  draining = false;

  async append(fd: number, bytes: Buffer): Promise<number> {
    if (this.writes++ > 0 && this.failAfterFirst) throw Object.assign(new Error("disk full"), { code: "ENOSPC" });
    const accepted = bytes.subarray(0, this.maxWrite);
    this.written.set(fd, Buffer.concat([this.written.get(fd) ?? Buffer.alloc(0), accepted]));
    return accepted.length;
  }

  async sync(fd: number): Promise<void> {
    const covered = this.written.get(fd) ?? Buffer.alloc(0);
    const sync = gate();
    this.syncing.push({ fd, sync });
    this.nextSync?.();
    if (this.draining) sync.resolve();
    await sync.promise;
    this.durable.set(fd, covered);
  }

  releaseAll(): void {
    this.draining = true;
    for (const { sync } of this.syncing) sync.resolve();
  }

  async waitForSync(index: number) {
    while (this.syncing.length <= index) {
      await new Promise<void>((resolve) => { this.nextSync = resolve; });
    }
    return this.syncing[index]!;
  }
}

function fixture(maxPendingBytes?: number) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "hird-persist-"));
  const disk = new FakeDisk();
  const errors: string[] = [];
  return {
    disk, errors,
    persistence: new Persistence((line) => errors.push(line), disk, maxPendingBytes),
    file: (kind: string) => path.join(dir, kind),
    cleanup: () => fs.rmSync(dir, { recursive: true, force: true }),
  };
}

test("an append shares only its own file's barrier and later appends wait for a later sync", async () => {
  const { disk, persistence, file, cleanup } = fixture();
  const a = persistence.openAppend(file("a"), "a");
  const b = persistence.openAppend(file("b"), "b");
  const released: string[] = [];
  const first = a.append("1\n").then(() => released.push("1"));
  const second = a.append("2\n").then(() => released.push("2"));
  try {
    const firstBatch = await disk.waitForSync(0);
    assert.equal(disk.written.get(firstBatch.fd)?.toString(), "1\n2\n");
    const third = a.append("3\n").then(() => released.push("3"));
    const otherFile = b.append("b\n").then(() => released.push("b"));
    const other = await disk.waitForSync(1);
    assert.notEqual(other.fd, firstBatch.fd);
    assert.deepEqual(released, []);
    assert.equal(disk.durable.size, 0);

    firstBatch.sync.resolve();
    await Promise.all([first, second]);
    const next = await disk.waitForSync(2);
    assert.equal(next.fd, firstBatch.fd);
    assert.deepEqual(released, ["1", "2"]);
    assert.equal(disk.durable.get(firstBatch.fd)?.toString(), "1\n2\n");
    assert.equal(disk.durable.has(other.fd), false);

    next.sync.resolve();
    other.sync.resolve();
    await Promise.all([third, otherFile]);
    assert.equal(disk.durable.get(firstBatch.fd)?.toString(), "1\n2\n3\n");
    assert.equal(disk.durable.get(other.fd)?.toString(), "b\n");
  } finally {
    disk.releaseAll();
    await Promise.all([a.close(), b.close()]);
    cleanup();
  }
});

test("daemon and ingress owners share a bounded fsync admission queue", async () => {
  const disk = new FakeDisk();
  const owners = [new Persistence(() => {}, disk), new Persistence(() => {}, disk)];
  const configured = Number.parseInt(process.env.UV_THREADPOOL_SIZE ?? "4", 10) || 1;
  const capacity = Math.max(1, Math.min(3, configured - 1));
  const completed: number[] = [];
  const writes = Array.from({ length: capacity + 1 }, (_, fd) => owners[fd % 2]!.syncOpenFile(fd, "fixture")
    .then(() => { completed.push(fd); }));
  try {
    await disk.waitForSync(capacity - 1);
    await new Promise<void>(resume => setImmediate(resume));
    assert.equal(disk.syncing.length, capacity);
    assert.equal(completed.length, 0);
    disk.syncing[0]!.sync.resolve();
    await disk.waitForSync(capacity);
    await writes[0];
    assert.deepEqual(completed, [0]);
    assert.equal(disk.syncing.at(-1)?.fd, capacity);
  } finally {
    disk.releaseAll();
    await Promise.allSettled(writes);
    await Promise.all(owners.map(owner => owner.close()));
  }
});

test("the operation log takes the next fsync slot without bypassing its barrier", async () => {
  const { disk, persistence, file, cleanup } = fixture();
  const ingress = new Persistence(() => {}, disk);
  const ordinary = new Persistence(() => {}, disk);
  const configured = Number.parseInt(process.env.UV_THREADPOOL_SIZE ?? "4", 10) || 1;
  const slots = Math.max(1, Math.min(3, configured - 1));
  const busy = Array.from({ length: slots }, (_, fd) => ingress.syncOpenFile(fd, "fixture"));
  const log = persistence.openAppend(file("priority"), "ops.jsonl", { foreground: true });
  let acknowledged = false;
  const waiting = ordinary.syncOpenFile(100, "ordinary");
  const operation = log.append("begin\n").then(() => { acknowledged = true; });
  try {
    await disk.waitForSync(slots - 1);
    // Wait for the append to reach the same sync queue before freeing a slot.
    while (disk.written.size === 0) await new Promise<void>(resolve => setImmediate(resolve));
    await new Promise<void>(resolve => setImmediate(resolve));
    disk.syncing[0]!.sync.resolve();
    const next = await disk.waitForSync(slots);
    assert.equal(disk.written.get(next.fd)?.toString(), "begin\n");
    assert.equal(acknowledged, false);
  } finally {
    disk.releaseAll();
    await Promise.allSettled([...busy, waiting, operation]);
    await Promise.all([persistence.close(), ingress.close(), ordinary.close()]);
    cleanup();
  }
});

test("a failed fsync withholds the whole batch, including queued dependent appends", async () => {
  const { disk, persistence, file, cleanup, errors } = fixture();
  const log = persistence.openAppend(file("ops"), "ops");
  const failure = Object.assign(new Error("disk full"), { code: "ENOSPC" });
  try {
    const a = assert.rejects(log.append("1\n"), { code: "ENOSPC" });
    const b = assert.rejects(log.append("2\n"), { code: "ENOSPC" });
    const { sync } = await disk.waitForSync(0);
    const c = assert.rejects(log.append("3\n"), { code: "ENOSPC" });
    sync.reject(failure);
    await Promise.all([a, b, c]);
    assert.equal(disk.durable.size, 0);
    assert.equal(disk.syncing.length, 1);
    assert.equal(errors.length, 1);
    await assert.rejects(log.append("4\n"), { code: "ENOSPC" });
  } finally {
    await log.close();
    cleanup();
  }
});

test("known short writes finish the byte sequence before the barrier", async () => {
  const { disk, persistence, file, cleanup } = fixture();
  const log = persistence.openAppend(file("ops"), "ops");
  try {
    disk.maxWrite = 2;
    const done = log.append("a😀b\n");
    const barrier = await disk.waitForSync(0);
    assert.equal(disk.written.get(barrier.fd)?.toString(), "a😀b\n");
    assert.equal(disk.durable.size, 0);
    barrier.sync.resolve();
    await done;
  } finally {
    disk.releaseAll();
    assert.equal(await persistence.close(), true);
    cleanup();
  }
});

test("a failed short-write continuation fences the path even after closing the descriptor", async () => {
  const { disk, persistence, file, cleanup } = fixture();
  const log = persistence.openAppend(file("ops"), "ops");
  try {
    disk.maxWrite = 2;
    disk.failAfterFirst = true;
    await assert.rejects(log.append("never durable\n"), { code: "ENOSPC" });
    assert.equal(disk.syncing.length, 0);
    assert.equal(await log.close(), false);
    assert.throws(() => persistence.openAppend(file("ops"), "ops"), { code: "ENOSPC" });
    await assert.rejects(persistence.replace(file("ops"), "ops", "another write"), { code: "ENOSPC" });
  } finally {
    assert.equal(await persistence.close(), false);
    cleanup();
  }
});

test("the first append waits for required directory publication", async (t) => {
  if (process.platform === "win32") return t.skip("Node cannot fsync directories on Windows");
  const { disk, persistence, file, cleanup } = fixture();
  const extraDirectory = file("missing-parent");
  const log = persistence.openAppend(file("log"), "log", { ancestorDirectories: [extraDirectory] });
  try {
    const confirmed = assert.rejects(log.append("record\n"), { code: "ENOENT" });
    const barrier = await disk.waitForSync(0);
    barrier.sync.resolve();
    await confirmed;
    assert.equal(disk.durable.get(barrier.fd)?.toString(), "record\n");
  } finally {
    disk.releaseAll();
    assert.equal(await persistence.close(), false);
    cleanup();
  }
});

test("a recovered prefix crosses its own barrier before a new record is appended", async () => {
  const { disk, persistence, file, cleanup } = fixture();
  fs.writeFileSync(file("existing"), "previous\n");
  const log = persistence.openAppend(file("existing"), "log", { recoverExisting: true });
  try {
    const append = log.append("next\n");
    const recovered = await disk.waitForSync(0);
    assert.equal(disk.written.has(recovered.fd), false);
    recovered.sync.resolve();
    await log.ready;
    const next = await disk.waitForSync(1);
    assert.equal(next.fd, recovered.fd);
    assert.equal(disk.written.get(next.fd)?.toString(), "next\n");
    next.sync.resolve();
    await append;
  } finally {
    disk.releaseAll();
    assert.equal(await persistence.close(), true);
    cleanup();
  }
});

test("the pending-byte bound holds across files and releases reservations after a barrier", async () => {
  const { disk, persistence, file, cleanup } = fixture(256);
  const a = persistence.openAppend(file("a"), "a");
  const b = persistence.openAppend(file("b"), "b");
  try {
    const first = a.append("one\n");
    const aBarrier = await disk.waitForSync(0);
    await assert.rejects(b.append("two\n"), /persistence queue is full/);
    aBarrier.sync.resolve();
    await first;
    const next = b.append("three\n");
    const bBarrier = await disk.waitForSync(1);
    bBarrier.sync.resolve();
    await next;
  } finally {
    disk.releaseAll();
    assert.equal(await persistence.close(), true);
    cleanup();
  }
});

test("a file has one owner and a later replacement cannot be overwritten by an earlier one", async () => {
  const { persistence, file, cleanup } = fixture();
  const path = file("snapshot.json");
  try {
    const first = persistence.replace(path, "snapshot", '{"version":1}');
    const next = persistence.replace(path, "snapshot", '{"version":2}');
    assert.throws(() => persistence.openAppend(path, "snapshot"), /already has a writer/);
    await Promise.all([first, next]);
    assert.deepEqual(JSON.parse(fs.readFileSync(path, "utf8")), { version: 2 });

    const append = persistence.openAppend(path, "snapshot");
    try {
      assert.throws(() => persistence.openAppend(path, "snapshot"), /already has a writer/);
      await assert.rejects(persistence.replace(path, "snapshot", "{}"), /already has an append writer/);
    } finally {
      await append.close();
    }
  } finally {
    cleanup();
  }
});

test("a streamed snapshot replaces a file larger than the single-job budget", async () => {
  const { persistence, file, cleanup } = fixture(256);
  const content = JSON.stringify({ text: "a😀bcdef".repeat(160) });
  try {
    assert.ok(Buffer.byteLength(content) > 256);
    await persistence.replaceStream(file("large.json"), "snapshot", [content]);
    assert.equal(fs.readFileSync(file("large.json"), "utf8"), content);
    assert.equal(await persistence.close(), true);
  } finally {
    cleanup();
  }
});

test("an op id joins the in-flight begin and its result waits for a distinct outcome barrier", async () => {
  const { disk, persistence, file, cleanup } = fixture();
  const ops = new OpLog(file("ops.jsonl"), persistence);
  let calls = 0;
  let replied = false;
  const action = async () => ++calls;
  const first = ops.run("turn/start", "same", action).then((value) => {
    replied = true;
    return value;
  });
  const duplicate = ops.run("turn/start", "same", action);
  try {
    const begin = await disk.waitForSync(0);
    assert.equal(calls, 0);
    await assert.rejects(ops.run("thread/update", "same", action), /used for turn\/start/);
    begin.sync.resolve();
    const end = await disk.waitForSync(1);
    assert.equal(calls, 1);
    assert.equal(replied, false);
    assert.match(disk.durable.get(begin.fd)!.toString(), /"phase":"begin"/);
    assert.doesNotMatch(disk.durable.get(begin.fd)!.toString(), /"phase":"end"/);
    end.sync.resolve();
    assert.deepEqual(await Promise.all([first, duplicate]), [1, 1]);
    assert.equal(await ops.run("turn/start", "same", action), 1);
    assert.equal(calls, 1);
  } finally {
    disk.releaseAll();
    await ops.close();
    cleanup();
  }
});

test("a recovered begin record never repeats its provider action", async () => {
  const { disk, persistence, file, cleanup } = fixture();
  const path = file("ops.jsonl");
  const crashed = new OpLog(path, persistence);
  let acted = 0;
  const called = crashed.run("turn/start", "lost-result", async () => ++acted);
  const failed = assert.rejects(called, { code: "outcome_unknown" });
  try {
    const begin = await disk.waitForSync(0);
    begin.sync.resolve();
    const { sync } = await disk.waitForSync(1);
    sync.reject(new Error("the outcome was not synced"));
    await failed;
    await crashed.close();
    fs.writeFileSync(path, disk.durable.get(begin.fd)!);

    const recovered = new OpLog(path, new Persistence(() => {}));
    try {
      await assert.rejects(recovered.run("turn/start", "lost-result", async () => ++acted), { code: "outcome_unknown" });
      assert.equal(acted, 1);
    } finally {
      await recovered.close();
    }
  } finally {
    disk.releaseAll();
    await crashed.close();
    cleanup();
  }
});

test("a completed op survives a lost reply and a torn following record", async () => {
  const { file, cleanup } = fixture();
  const path = file("ops.jsonl");
  try {
    const first = new OpLog(path, new Persistence(() => {}));
    assert.deepEqual(await first.run("thread/update", "committed", async () => ({ value: 7 })), { value: 7 });
    await first.close();
    fs.appendFileSync(path, '{"op":"torn"');

    const second = new OpLog(path, new Persistence(() => {}));
    try {
      const failIfRepeated = async () => assert.fail("the completed action must never repeat");
      assert.deepEqual(await second.run("thread/update", "committed", failIfRepeated), { value: 7 });
      assert.equal(await second.run("thread/update", "new-op", async () => 9), 9);
    } finally {
      await second.close();
    }
    const lines = fs.readFileSync(path, "utf8").trim().split("\n").map((line) => JSON.parse(line));
    assert.deepEqual(lines.map(({ op, phase }) => [op, phase]), [
      ["committed", "begin"], ["committed", "end"], ["new-op", "begin"], ["new-op", "end"],
    ]);
  } finally {
    cleanup();
  }
});

test("operations return the same detached outcome during fsync, on duplicates and after restart", async () => {
  const { disk, persistence, file, cleanup } = fixture();
  const name = file("ops.jsonl");
  const ops = new OpLog(name, persistence);
  const live = { limits: { depth: 1 } };
  const initial = ops.run("mesh/policy", "A", async () => live);
  const repeated = ops.run("mesh/policy", "A", async () => assert.fail("A would run twice"));
  try {
    const begin = await disk.waitForSync(0);
    begin.sync.resolve();
    const end = await disk.waitForSync(1);
    live.limits.depth = 2;
    end.sync.resolve();
    const result = await initial;
    assert.deepEqual(result, { limits: { depth: 1 } });
    result.limits.depth = 3;
    assert.deepEqual(await repeated, { limits: { depth: 1 } });
    disk.releaseAll();
    await ops.run("mesh/policy", "B", async () => { live.limits.depth = 4; return live; });
    assert.deepEqual(await ops.run("mesh/policy", "A", async () => assert.fail("A would run twice")), { limits: { depth: 1 } });
    await ops.close();
    fs.writeFileSync(name, disk.durable.get(end.fd)!);
    const reopened = new OpLog(name, new Persistence(() => {}));
    try {
      assert.deepEqual(await reopened.run("mesh/policy", "A", async () => assert.fail("A would run twice")), { limits: { depth: 1 } });
    } finally {
      await reopened.close();
    }
  } finally {
    disk.releaseAll();
    await persistence.close();
    cleanup();
  }
});

test("a partial operation begin has no effect and does not allow a later begin", async () => {
  const { disk, persistence, file, cleanup } = fixture();
  const log = file("ops.jsonl");
  const ops = new OpLog(log, persistence);
  try {
    disk.maxWrite = 8;
    disk.failAfterFirst = true;
    const act = async () => assert.fail("an operation with an incomplete begin cannot act");
    await assert.rejects(ops.run("test", "torn", act), { code: "ENOSPC" });
    await assert.rejects(ops.run("test", "later", act), { code: "ENOSPC" });
    assert.equal(await ops.close(), false);
    fs.writeFileSync(log, [...disk.written.values()][0]!);
    const recovered = new OpLog(log, new Persistence(() => {}));
    try {
      assert.equal(recovered.has("torn"), false);
      assert.equal(recovered.has("later"), false);
    } finally {
      await recovered.close();
    }
  } finally {
    await persistence.close();
    cleanup();
  }
});

test("an operation-log rotation blocks new effects until its name can be synced", async (t) => {
  if (process.platform === "win32") return t.skip("Node cannot fsync directories on Windows");
  const { file, cleanup } = fixture();
  const log = file("ops.jsonl");
  fs.writeFileSync(log, '{"op":"expired","method":"test","phase":"begin","at":1}\n');
  const open = fs.promises.open;
  const directory = path.dirname(log);
  fs.promises.open = async (...args) => {
    if (args[0] === directory && args[1] === "r") throw Object.assign(new Error("operation directory sync failed"), { code: "EIO" });
    return open(...args);
  };
  const persistence = new Persistence(() => {});
  try {
    const ops = new OpLog(log, persistence);
    await ops.ready;
    await assert.rejects(ops.run("test", "new", async () => assert.fail("the replacement was not published")), { code: "EIO" });
    assert.equal(await ops.close(), false);
  } finally {
    fs.promises.open = open;
    assert.equal(await persistence.close(), false);
    cleanup();
  }
});

test("startup pruning streams more retained history than one write reservation", async () => {
  const { file, cleanup } = fixture();
  const log = file("ops.jsonl");
  const outcome = { ok: true, result: "x".repeat(90) };
  const record = (op: string, at: number) =>
    `${JSON.stringify({ op, method: "test", phase: "begin", at })}\n${JSON.stringify({ op, phase: "end", outcome, at })}\n`;
  const kept = Array.from({ length: 6 }, (_, i) => record(String(i), Date.now())).join("");
  assert.ok(Buffer.byteLength(kept) > 1024);
  fs.writeFileSync(log, record("expired", 1) + kept);
  try {
    for (let i = 0; i < 2; i++) {
      const persistence = new Persistence(() => {}, undefined, 1024);
      const ops = new OpLog(log, persistence);
      try {
        await ops.ready;
        assert.equal(ops.has("expired"), false);
        assert.equal(await ops.run("test", "0", async () => assert.fail("a retained operation still deduplicates")), outcome.result);
        assert.equal(fs.readFileSync(log, "utf8"), kept);
        assert.equal(persistence.inputLoad.writers, 0);
        if (i === 1) assert.equal(await ops.run("test", "new", async () => 7), 7);
      } finally {
        await ops.close();
        await persistence.close();
      }
    }
  } finally {
    cleanup();
  }
});

test("live pruning drains the old writer and holds new operations until the new name is durable", async () => {
  const { file, cleanup } = fixture();
  const log = file("ops.jsonl");
  const now = Date.now();
  const later = now + 60_000;
  fs.writeFileSync(log, [
    { op: "old", method: "test", phase: "begin", at: now },
    { op: "kept", method: "test", phase: "begin", at: later },
    { op: "kept", phase: "end", at: later, outcome: { ok: true, result: 1 } },
  ].map(row => JSON.stringify(row) + "\n").join(""));
  const persistence = new Persistence(() => {});
  const ops = new OpLog(log, persistence);
  const held = gate();
  const syncing = gate();
  const open = fs.promises.open;
  try {
    await ops.ready;
    assert.equal(ops.has("old"), true);
    assert.equal(await ops.run("test", "kept", async () => assert.fail("an admitted effect replayed")), 1);
    fs.promises.open = async (...args: Parameters<typeof open>) => {
      const handle = await open(...args);
      if (args[0] === path.dirname(log) && args[1] === "r") {
        const sync = handle.sync.bind(handle);
        handle.sync = async () => { syncing.resolve(); await held.promise; await sync(); };
      }
      return handle;
    };
    const rotation = ops.maintain(now + OP_RETENTION_MS + 1);
    void rotation.catch(() => {});
    await Promise.race([syncing.promise, rotation.then(() => assert.fail("the replacement must reach its name barrier"))]);
    assert.match(ops.loadStatus(), /maintenance=rotating/);
    let acted = false;
    const effect = ops.run("test", "new", async () => { acted = true; return 2; });
    void effect.catch(() => {});
    await new Promise<void>(resolve => setImmediate(resolve));
    assert.equal(acted, false);
    assert.equal(ops.has("old"), true);
    held.resolve();
    await rotation;
    assert.equal(await effect, 2);
    assert.equal(ops.has("old"), false);
    assert.equal(await ops.close(), true);
    const reopened = new OpLog(log, persistence);
    try {
      assert.equal(await reopened.run("test", "kept", async () => assert.fail("retained effect replayed")), 1);
      assert.equal(await reopened.run("test", "new", async () => assert.fail("new effect replayed")), 2);
    } finally {
      await reopened.close();
    }
  } finally {
    held.resolve();
    fs.promises.open = open;
    await ops.close();
    await persistence.close();
    cleanup();
  }
});

test("startup pruning can skip a failed temporary write and append to the verified log", async () => {
  const { file, cleanup } = fixture();
  const log = file("ops.jsonl");
  const old = '{"op":"expired","phase":"begin","method":"test","at":1}\n';
  fs.writeFileSync(log, old);
  const open = fs.promises.open;
  fs.promises.open = async (...args) => {
    if (String(args[0]).startsWith(`${log}.tmp-`)) throw Object.assign(new Error("no space for maintenance"), { code: "ENOSPC" });
    return open(...args);
  };
  const persistence = new Persistence(() => {});
  try {
    const ops = new OpLog(log, persistence);
    await ops.ready;
    assert.equal(ops.has("expired"), true);
    assert.equal(await ops.run("test", "new", async () => 7), 7);
    assert.ok(fs.readFileSync(log, "utf8").startsWith(old));
    assert.equal(await ops.close(), true);
  } finally {
    fs.promises.open = open;
    assert.equal(await persistence.close(), true);
    cleanup();
  }
});

test("the operation log uses the persistence service for filesystem mutations", () => {
  const implementation = fs.readFileSync(new URL("../src/session/ops.js", import.meta.url), "utf8");
  assert.doesNotMatch(implementation, /from ["'](?:node:fs(?:\/promises)?|\.\.\/util\/fsx\.js)["']/);
});
