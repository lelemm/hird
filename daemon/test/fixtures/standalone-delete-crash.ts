import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as path from "node:path";
import type { ThreadRecord } from "../../src/session/thread.js";
import { client, fakeOf, startDaemon, startThread, until, waitTurnDone } from "../helpers.js";

const [home, cut] = process.argv.slice(2);
assert.ok(home && (cut === "before" || cut === "after"));
const daemon = await startDaemon(home);
const host = await client(daemon);
const { threadId, turnId } = await startThread(host, "/fake say Before native Delete.");
await host.request("thread/subscribe", { threadId });
await waitTurnDone(host, threadId, turnId);
await host.request("thread/unsubscribe", { threadId });
const rt = daemon.core.thread(threadId)!;
const fake = fakeOf(daemon);
// The local record's timestamp comes from YAAC, which can create it a
// different clock tick from the native conversation.
const info = await fake.lookupThread(rt.record.native);
assert.ok(info);
rt.record.createdAt = new Date(Date.parse(info.createdAt) + 1000).toISOString();
rt.saveRecord();
const remove = fake.remove.bind(fake);
const opId = "standalone-delete-crash";

fake.remove = async (native) => {
  const record = JSON.parse(fs.readFileSync(path.join(rt.dir, "thread.json"), "utf8")) as ThreadRecord;
  assert.equal(record.standaloneDeleteIntent?.opId, opId);
  assert.equal(record.standaloneDeleteIntent?.storeKey, rt.record.storeKey);
  assert.equal(record.standaloneDeleteIntent?.threadCreatedAt, rt.record.createdAt);
  assert.equal(record.standaloneDeleteIntent?.observation.info.native, native);
  assert.equal(record.standaloneDeleteIntent?.observation.info.createdAt, info.createdAt);
  const text = "/fake ask Which version? | A | B";
  const pendingTurn = await fake.startTurn(native, {
    parts: [{ type: "text", text }], text, files: [], images: [], origin: "user",
  }, {});
  await until(() => rt.pendingRequestCount() === 1);
  const [request] = JSON.parse(fs.readFileSync(path.join(rt.dir, "requests.json"), "utf8"));
  assert.equal(request.state, "pending");
  fs.writeFileSync(path.join(home, "delete-crash.json"), JSON.stringify({
    threadId, opId, requestId: request.requestId, native, turnId: pendingTurn, storeDir: fake.options.storeDir, recordDir: rt.dir,
  }));
  if (cut === "after") await remove(native);
  // Exit without shutdown, provider disposal or a response to the RPC.
  process.exit(86);
};

await host.request("thread/delete", { threadId, opId, alsoInHarness: true });
throw new Error("The fixture did not interrupt the native call.");
