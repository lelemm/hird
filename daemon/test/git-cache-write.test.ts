import { test } from "node:test";
import assert from "node:assert/strict";
import { GitStatusStore } from "../src/session/git.js";
import { Limiter } from "../src/util/exec.js";
import { Persistence } from "../src/util/persist.js";

test("git cache publishes changes without waiting for disk and retains only the latest pending snapshot", async () => {
  const writes: Array<{ data: string; durable: boolean; finish: () => void }> = [];
  class GatedPersistence extends Persistence {
    override replace(_file: string, _kind: string, data: string, durable = true): Promise<void> {
      return new Promise(resolve => writes.push({ data, durable, finish: resolve }));
    }
  }
  const root = process.cwd();
  let branch = "first";
  const store = new GitStatusStore("unused.json", async (_cwd, args) =>
    args[0] === "symbolic-ref" ? { ok: true, out: branch } : { ok: true, out: "" },
  new Limiter(1), () => {}, new GatedPersistence(() => {}));
  await store.refresh(root);
  const first = store.save();
  assert.equal(writes.length, 1);
  assert.equal(writes[0]!.durable, false, "cache does not need fsync");
  assert.equal(JSON.parse(writes[0]!.data).checkouts[root].branch, "first");

  branch = "intermediate";
  await store.refresh(root);
  branch = "latest";
  await store.refresh(root);
  assert.equal(store.get(root)?.branch, "latest", "refresh is independent of the blocked disk write");
  assert.equal(writes.length, 1, "updates do not enqueue more cache writes while disk is blocked");

  const closed = store.close();
  writes[0]!.finish();
  await new Promise<void>(resolve => setImmediate(resolve));
  assert.equal(writes.length, 2);
  assert.equal(JSON.parse(writes[1]!.data).checkouts[root].branch, "latest");
  writes[1]!.finish();
  await Promise.all([first, closed]);
});

test("a rejected cache write does not make the daemon retry or block later updates", async () => {
  let writes = 0;
  class FailingPersistence extends Persistence {
    override replace(): Promise<void> {
      writes++;
      return Promise.reject(new Error("storage saturated"));
    }
  }
  let branch = "first";
  const store = new GitStatusStore("unused.json", async (_cwd, args) =>
    args[0] === "symbolic-ref" ? { ok: true, out: branch } : { ok: true, out: "" },
  new Limiter(1), () => {}, new FailingPersistence(() => {}));
  await store.refresh(process.cwd());
  await store.save();
  assert.equal(writes, 1);
  branch = "next";
  await store.refresh(process.cwd());
  await store.close();
  assert.equal(writes, 2);
});
