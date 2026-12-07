import assert from "node:assert/strict";
import { test } from "node:test";
import type { HarnessProvider } from "../src/providers/types.js";
import type { Item } from "../src/protocol/generated/types.js";
import { HistoryReader } from "../src/session/history-reader.js";

function item(id: string): Item {
  return { id, kind: "agentMessage", turnId: "turn", status: "completed", text: id };
}

test("full scans queue independently and a failed scan releases its admission slot", async () => {
  const reader = new HistoryReader();
  const called: string[] = [];
  let unblock!: () => void;
  const blocked = new Promise<void>(resolve => { unblock = resolve; });
  const provider = {
    async *historyPages(native: string) {
      called.push(native);
      yield [item(native)];
      if (native === "first") {
        await blocked;
        throw new Error("interrupted");
      }
    },
  } as unknown as HarnessProvider;
  const first: Item[] = [], second: Item[] = [];
  const a = reader.readInto(provider, "first", first);
  const failure = assert.rejects(a, /interrupted/);
  const b = reader.readInto(provider, "second", second);
  await new Promise<void>(resolve => setImmediate(resolve));
  assert.deepEqual(reader.load, { active: 1, queued: 1 });
  assert.deepEqual(called, ["first"]);
  unblock();
  await Promise.all([failure, b]);
  assert.deepEqual(called, ["first", "second"]);
  assert.deepEqual(first, [item("first")]);
  assert.deepEqual(second, [item("second")]);
  assert.deepEqual(reader.load, { active: 0, queued: 0 });
});

test("paged providers preserve cursor ordering and empty pages", async () => {
  const reader = new HistoryReader();
  const calls: unknown[] = [];
  const provider = {
    async readThread(_native: string, { cursor }: { cursor?: string }) {
      calls.push(cursor);
      if (!cursor) return { items: [item("1")], cursor: "empty" };
      if (cursor === "empty") return { items: [], cursor: "last" };
      return { items: [item("2")], cursor: null };
    },
  } as unknown as HarnessProvider;
  const result: Item[] = [];
  await reader.readInto(provider, "thread", result);
  assert.deepEqual(calls, [null, "empty", "last"]);
  assert.deepEqual(result, [item("1"), item("2")]);
});
