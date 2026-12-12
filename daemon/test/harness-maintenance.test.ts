// Harness maintenance on the user's click (P633, *Proposed*). A fake harness CLI on `PATH`
// records every command it is given; the real `codex` and `claude` are never run here.
//
// - the descriptor offers sign-in, update and restart only through capabilities;
// - an update or a restart runs nothing until confirmed, and a restart lists the turns it
//   would interrupt, HIRD's own and those in use elsewhere;
// - a repeated operation id never runs the command again, an uncertain outcome included;
// - a sign-in answers with the address and code, takes the pasted code, and says when it ended;
// - an agent cannot reach any of it through the `hird` MCP tools.

import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as path from "node:path";
import { test } from "node:test";
import type { ProviderInstanceMaintainResult, ProviderListResult } from "../src/protocol/generated/types.js";
import { TOOL_NAMES } from "../src/mesh/tools.js";
import { client, FAKE, fakeOf, opId, startDaemon, startThread, tmpHome, until } from "./helpers.js";
import { untilIdle } from "./mesh-helpers.js";

const CLI = "fake-harness";

/** A fake harness program: appends its arguments to `log`, answers like a harness would. */
function fakeCli(dir: string): { bin: string; log: string; calls(): string[] } {
  const bin = path.join(dir, "bin");
  fs.mkdirSync(bin, { recursive: true });
  const log = path.join(dir, "cli.log");
  fs.writeFileSync(path.join(dir, "version.json"), JSON.stringify({ cli: "1.0.0", running: "1.0.0", installed: "1.1.0", latest: "2.0.0" }));
  fs.writeFileSync(path.join(bin, CLI), `#!/bin/sh
echo "$*" >> "${log}"
case "$1" in
  version) cat "${dir}/version.json" ;;
  update)
    if [ -f "${dir}/update-hangs" ]; then exec sleep 30; fi
    echo "Updated to 2.0.0" ;;
  daemon) echo "Daemon restarted" ;;
  login)
    echo "Open this address: https://sign-in.example.test/device"
    echo "and enter the code: WXYZ-1234"
    echo "Paste code here if prompted >"
    read code
    printf '%s' "$code" > "${dir}/code"
    echo "Signed in" ;;
  *) exit 2 ;;
esac
`, { mode: 0o755 });
  return { bin, log, calls: () => (fs.existsSync(log) ? fs.readFileSync(log, "utf8").split("\n").filter(Boolean) : []) };
}

async function setup(prefix: string, timeoutMs = 30_000) {
  const home = tmpHome(prefix);
  const cli = fakeCli(path.join(home, "harness"));
  fs.writeFileSync(path.join(home, "instances.json"), JSON.stringify({ instances: [
    { id: FAKE, kind: "fake", enabled: true, backend: "auto", implicit: true,
      env: { FAKE_HARNESS_CLI: CLI, PATH: `${cli.bin}:/usr/bin:/bin`, FAKE_HARNESS_TIMEOUT_MS: String(timeoutMs) } },
  ] }));
  const d = await startDaemon(home);
  const c = await client(d);
  const maintain = (action: string, confirmed = false, op = opId()) =>
    c.request<ProviderInstanceMaintainResult>("providerInstance/maintain", { opId: op, instance: FAKE, action, confirmed });
  const done = async () => {
    await c.close();
    await d.stop("test");
    fs.rmSync(home, { recursive: true, force: true });
  };
  return { home, cli, d, c, maintain, done };
}

const notVersion = (calls: string[]) => calls.filter((l) => l !== "version");

test("the descriptor offers maintenance through capabilities, with the harness's versions", async () => {
  const t = await setup("hird-maint-offer-");
  try {
    const p = (await t.c.request<ProviderListResult>("provider/list")).providers.find((x) => x.instance === FAKE)!;
    for (const cap of ["harnessSignIn", "harnessUpdate", "harnessDaemonRestart"] as const) assert.ok(p.capabilities?.includes(cap), cap);
    assert.deepEqual(p.maintenance, { updateAvailable: "2.0.0", daemonRunning: "1.0.0", daemonInstalled: "1.1.0" });
    assert.ok(t.cli.calls().includes("version"), "the versions were read from the harness");
    assert.deepEqual(notVersion(t.cli.calls()), [], "probing ran nothing but `version`");
  } finally {
    await t.done();
  }
});

test("a restart runs only after a confirmation that lists the turns it would interrupt", async () => {
  const t = await setup("hird-maint-restart-");
  try {
    // A turn of HIRD's own, running…
    const running = await startThread(t.c, "/fake stall");
    await until(() => t.d.core.thread(running.threadId)?.activeTurn, "turn running");
    // …and a thread known to be in use in another program.
    const other = await startThread(t.c, "/fake say hello");
    await untilIdle(t.d, other.threadId);
    t.d.core.thread(other.threadId)!.external = { external: true, holder: "another program" };

    const asked = await t.maintain("restartDaemon");
    assert.equal(asked.outcome, "needsConfirmation");
    assert.equal(asked.command, `${CLI} daemon restart`);
    const listed = new Map(asked.interrupts?.map((i) => [i.threadId, i.elsewhere]));
    assert.equal(listed.get(running.threadId), false, "HIRD's own turn is listed");
    assert.equal(listed.get(other.threadId), true, "the thread in use elsewhere is listed");
    assert.deepEqual(notVersion(t.cli.calls()), [], "nothing ran before the confirmation");

    const op = opId();
    const ran = await t.maintain("restartDaemon", true, op);
    assert.equal(ran.outcome, "done", JSON.stringify(ran));
    assert.match(ran.output ?? "", /Daemon restarted/);
    assert.deepEqual(notVersion(t.cli.calls()), ["daemon restart"]);
    // The same operation again: its first outcome, and the command is not run again.
    assert.deepEqual(await t.maintain("restartDaemon", true, op), ran);
    assert.deepEqual(notVersion(t.cli.calls()), ["daemon restart"]);
    await t.c.request("turn/interrupt", { opId: opId(), threadId: running.threadId, turnId: running.turnId }).catch(() => {});
  } finally {
    await t.done();
  }
});

test("an update that does not finish is uncertain, shown, and never sent again", async () => {
  const t = await setup("hird-maint-update-", 600);
  try {
    const asked = await t.maintain("update");
    assert.equal(asked.outcome, "needsConfirmation");
    assert.equal(asked.command, `${CLI} update`);
    assert.deepEqual(asked.interrupts ?? [], []);

    fs.writeFileSync(path.join(t.home, "harness", "update-hangs"), "");
    const op = opId();
    const first = await t.maintain("update", true, op);
    assert.equal(first.outcome, "uncertain", JSON.stringify(first));
    assert.match(first.reason ?? "", /did not finish/);
    // The client asks again with the same operation id (a lost reply): the recorded outcome,
    // and the updater is not run a second time.
    assert.deepEqual(await t.maintain("update", true, op), first);
    assert.deepEqual(notVersion(t.cli.calls()), ["update"]);

    // A new click is a new operation: it runs (and this time finishes).
    fs.rmSync(path.join(t.home, "harness", "update-hangs"));
    const second = await t.maintain("update", true);
    assert.equal(second.outcome, "done");
    assert.deepEqual(notVersion(t.cli.calls()), ["update", "update"]);
  } finally {
    await t.done();
  }
});

test("a sign-in answers with its address and code, takes the pasted code, and says when it ended", async () => {
  const t = await setup("hird-maint-signin-");
  try {
    const started = await t.maintain("signIn");
    assert.equal(started.outcome, "signInStarted", JSON.stringify(started));
    assert.equal(started.url, "https://sign-in.example.test/device");
    assert.equal(started.userCode, "WXYZ-1234");
    assert.equal(started.acceptsCode, true);
    // A second click while it waits: the same sign-in, no second process.
    assert.deepEqual(await t.maintain("signIn"), started);
    assert.deepEqual(notVersion(t.cli.calls()), ["login"]);

    await t.c.request("providerInstance/signInCode", { opId: opId(), instance: FAKE, code: "secret-code-42" });
    await until(() => t.c.notifications.find((n) => n.method === "providerInstance/maintenance"), "sign-in ended");
    const ended = t.c.notifications.find((n) => n.method === "providerInstance/maintenance")!.params;
    assert.deepEqual(ended, { instance: FAKE, action: "signIn", outcome: "done" });
    assert.equal(fs.readFileSync(path.join(t.home, "harness", "code"), "utf8"), "secret-code-42");
    await assert.rejects(t.c.request("providerInstance/signInCode", { opId: opId(), instance: FAKE, code: "again" }), /no sign-in is waiting/);
  } finally {
    await t.done();
  }
});

test("an agent cannot reach maintenance through the hird MCP tools", async () => {
  const t = await setup("hird-maint-mcp-");
  try {
    // No tool reaches a harness: `update_skill` edits a HIRD catalog skill, nothing else updates.
    for (const name of TOOL_NAMES) assert.doesNotMatch(name, /maint|harness|daemon|upgrade|restart|sign_?in|login|install|update_(?!skill$)/i, `tool ${name}`);
    const parent = await startThread(t.c, "/fake say ready", { agents: "allow" });
    await untilIdle(t.d, parent.threadId);
    const native = t.d.core.thread(parent.threadId)!.record.native;
    const attachment = fakeOf(t.d).meshAttachment(native)!;
    for (const tool of ["maintain", "update_harness", "restart_daemon", "providerInstance/maintain"]) {
      const r = await attachment.call({ tool, args: { instance: FAKE, action: "update", confirmed: true }, meta: { threadId: native } });
      assert.equal(r.isError, true, `${tool}: ${r.text}`);
    }
    assert.deepEqual(notVersion(t.cli.calls()), [], "no harness command ran");
  } finally {
    await t.done();
  }
});

test("an instance without the capability refuses, and an unconfirmed update runs nothing", async () => {
  const home = tmpHome("hird-maint-none-");
  const d = await startDaemon(home);
  const c = await client(d);
  try {
    const p = (await c.request<ProviderListResult>("provider/list")).providers.find((x) => x.instance === FAKE)!;
    assert.ok(!p.capabilities?.some((cap) => cap.startsWith("harness")));
    await assert.rejects(c.request("providerInstance/maintain", { opId: opId(), instance: FAKE, action: "update", confirmed: true }), /offers no update/);
  } finally {
    await c.close();
    await d.stop("test");
    fs.rmSync(home, { recursive: true, force: true });
  }
});
