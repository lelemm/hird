import { test } from "node:test";
import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { removeSshKey, type SshKeyDeps } from "../src/tailnet/ssh-key.js";
import { RpcError } from "../src/protocol/rpc.js";
import { TestClient, startDaemon, tmpHome } from "./helpers.js";

const KEY = "AAAAC3NzaC1lZDI1NTE5AAAAIBV0dJ";
const LINE = `ssh-ed25519 ${KEY} hird:test-host:abc123`;
const MINE = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIMine me@laptop";

function setup(authorized: string, record: string | null = LINE): SshKeyDeps {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "hirdd-sshkey-"));
  const hirdHome = path.join(root, ".hird");
  fs.mkdirSync(path.join(hirdHome, "ssh"), { recursive: true });
  if (record !== null) fs.writeFileSync(path.join(hirdHome, "ssh", "abc123"), `${record}\n`);
  fs.mkdirSync(path.join(root, ".ssh"));
  const authorizedKeys = path.join(root, ".ssh", "authorized_keys");
  fs.writeFileSync(authorizedKeys, authorized, { mode: 0o600 });
  return { hirdHome, authorizedKeys };
}

test("sshKey/remove takes out only HIRD's line and HIRD's record", () => {
  const deps = setup(`${MINE}\r\n${LINE}\n# a comment\n${LINE}\n`);
  assert.deepEqual(removeSshKey(deps, KEY, "abc123"), { removed: true });
  assert.equal(fs.readFileSync(deps.authorizedKeys, "utf8"), `${MINE}\r\n# a comment\n`, "every other line kept, in order, as it was");
  assert.ok(!fs.existsSync(path.join(deps.hirdHome, "ssh", "abc123")), "HIRD's record goes with it");
  if (process.platform !== "win32") assert.equal(fs.statSync(deps.authorizedKeys).mode & 0o777, 0o600);
});

test("sshKey/remove of a line already gone says so and drops the record", () => {
  const deps = setup(`${MINE}\n`);
  assert.deepEqual(removeSshKey(deps, KEY, "abc123"), { removed: false });
  assert.equal(fs.readFileSync(deps.authorizedKeys, "utf8"), `${MINE}\n`);
  assert.ok(!fs.existsSync(path.join(deps.hirdHome, "ssh", "abc123")));
});

test("sshKey/remove never removes a key HIRD has no record of installing", () => {
  const code = (f: () => unknown): string | undefined => {
    try { f(); return undefined; } catch (e) { return (e as RpcError).code; }
  };
  const none = setup(`${MINE}\n${LINE}\n`, null);
  assert.equal(code(() => removeSshKey(none, KEY, "abc123")), "policy_denied");
  const other = setup(`${MINE}\n${LINE}\n`, MINE);
  assert.equal(code(() => removeSshKey(other, KEY, "abc123")), "policy_denied");
  assert.equal(fs.readFileSync(other.authorizedKeys, "utf8"), `${MINE}\n${LINE}\n`, "nothing changed");
  assert.equal(code(() => removeSshKey(other, KEY, "../abc123")), "invalid_params");
  assert.equal(code(() => removeSshKey(other, "not a key!", "abc123")), "invalid_params");
});

test("the daemon announces sshKeyRemove and answers sshKey/remove under its op id", { skip: process.platform === "win32" }, async (t) => {
  const deps = setup(`${MINE}\n${LINE}\n`);
  const home = tmpHome();
  const daemon = await startDaemon(home, { sshKeys: deps });
  t.after(async () => { await daemon.stop("test finished"); fs.rmSync(home, { recursive: true, force: true }); });
  const c = await TestClient.connect(daemon.socketPath);
  const result = await c.initialize();
  assert.ok(result.features.includes("sshKeyRemove"));
  assert.deepEqual(await c.request("sshKey/remove", { opId: "op_key_1", key: KEY, id: "abc123" }), { removed: true });
  assert.deepEqual(await c.request("sshKey/remove", { opId: "op_key_1", key: KEY, id: "abc123" }), { removed: true }, "a repeated op id is answered from the log");
  assert.equal(fs.readFileSync(deps.authorizedKeys, "utf8"), `${MINE}\n`);
  await c.close();
});
