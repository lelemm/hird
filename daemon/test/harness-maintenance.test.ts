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
import { client, FAKE, fakeOf, opId, sleep, startDaemon, startThread, tmpHome, until } from "./helpers.js";
import { untilIdle } from "./mesh-helpers.js";

const CLI = "fake-harness";

/** A fake harness program: appends its arguments to `log`, answers like a harness would. */
const VERSIONS = { cli: "1.0.0", running: "1.0.0", installed: "1.1.0", latest: "2.0.0" };

function fakeCli(dir: string, versions: Record<string, string> = VERSIONS): { bin: string; log: string; calls(): string[] } {
  const bin = path.join(dir, "bin");
  fs.mkdirSync(bin, { recursive: true });
  const log = path.join(dir, "cli.log");
  fs.writeFileSync(path.join(dir, "version.json"), JSON.stringify(versions));
  fs.writeFileSync(path.join(bin, CLI), `#!/bin/sh
echo "$*" >> "${log}"
case "$1" in
  version) cat "${dir}/version.json" ;;
  update)
    if [ -f "${dir}/update-hangs" ]; then exec sleep 30; fi
    if [ -f "${dir}/update-fails" ]; then echo "npm error EACCES"; exit 1; fi
    echo "Updated to 2.0.0" ;;
  daemon)
    case "$2" in
      update) echo "Daemon package updated" ;;
      restart) echo "Daemon restarted" ;;
      *) exit 2 ;;
    esac ;;
  login)
    if [ -f "${dir}/login-split" ]; then
      # The address in two writes, the query string in the second (an OAuth address cut in two).
      printf 'Visit: https://sign-in.example.test/oauth?state='; sleep 0.5; printf 'abc&code_challenge=xyz\n'
      exec sleep 30
    fi
    if [ -f "${dir}/login-closes-input" ]; then
      exec 0<&-
      echo "Visit: https://sign-in.example.test/device"
      exec sleep 30
    fi
    if [ -f "${dir}/login-slow" ]; then sleep 1; fi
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

async function setup(prefix: string, timeoutMs = 30_000, versions: Record<string, string> = VERSIONS) {
  const home = tmpHome(prefix);
  const cli = fakeCli(path.join(home, "harness"), versions);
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
    assert.deepEqual(p.maintenance, { updateAvailable: "2.0.0", daemonRunning: "1.0.0", daemonInstalled: "1.1.0", cliVersion: "1.0.0", daemonPackage: "1.1.0",
      updateParts: [
        { part: "cli", command: `${CLI} update`, from: "1.0.0", to: "2.0.0", interruptsWork: false },
        { part: "daemon", command: `${CLI} daemon update --yes`, from: "1.1.0", to: "2.0.0", interruptsWork: true },
      ] });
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
    // Titled as the thread list shows it (the harness's own title can start with HIRD's input blocks).
    assert.equal(asked.interrupts?.find((i) => i.threadId === other.threadId)?.title, t.d.core.summaryOf(t.d.core.thread(other.threadId)!).title);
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

test("an update runs the CLI, then the daemon's package, after one confirmation listing what the daemon step interrupts", async () => {
  const t = await setup("hird-maint-both-");
  try {
    const running = await startThread(t.c, "/fake stall");
    await until(() => t.d.core.thread(running.threadId)?.activeTurn, "turn running");
    const asked = await t.maintain("update");
    assert.equal(asked.outcome, "needsConfirmation");
    assert.deepEqual(asked.steps?.map((s) => [s.part, s.command, s.interruptsWork]), [
      ["cli", `${CLI} update`, false], ["daemon", `${CLI} daemon update --yes`, true]]);
    assert.deepEqual(asked.interrupts?.map((i) => i.threadId), [running.threadId], "the daemon step may interrupt HIRD's turn");
    assert.deepEqual(notVersion(t.cli.calls()), [], "nothing ran before the confirmation");

    const ran = await t.maintain("update", true);
    assert.equal(ran.outcome, "done", JSON.stringify(ran));
    assert.deepEqual(ran.steps?.map((s) => [s.part, s.outcome]), [["cli", "done"], ["daemon", "done"]]);
    assert.match(ran.steps?.[1]?.output ?? "", /Daemon package updated/);
    assert.deepEqual(notVersion(t.cli.calls()), ["update", "daemon update --yes"], "in that order, once each");
    await t.c.request("turn/interrupt", { opId: opId(), threadId: running.threadId, turnId: running.turnId }).catch(() => {});
  } finally {
    await t.done();
  }
});

test("a failed first step does not start the second, and nothing is sent again", async () => {
  const t = await setup("hird-maint-fail-");
  try {
    fs.writeFileSync(path.join(t.home, "harness", "update-fails"), "");
    assert.equal((await t.maintain("update")).outcome, "needsConfirmation");
    const op = opId();
    const ran = await t.maintain("update", true, op);
    assert.equal(ran.outcome, "failed");
    assert.deepEqual(ran.steps?.map((s) => [s.part, s.outcome]), [["cli", "failed"], ["daemon", "notStarted"]]);
    assert.match(ran.steps?.[0]?.output ?? "", /EACCES/);
    assert.deepEqual(await t.maintain("update", true, op), ran, "the same operation: its recorded outcome");
    assert.deepEqual(notVersion(t.cli.calls()), ["update"]);
    // A new click without a new confirmation shows the plan again and runs nothing.
    assert.equal((await t.maintain("update", true)).outcome, "needsConfirmation");
    assert.deepEqual(notVersion(t.cli.calls()), ["update"]);
  } finally {
    await t.done();
  }
});

test("a part that is already current is not run, and with only the CLI nothing is interrupted", async () => {
  const t = await setup("hird-maint-current-", 30_000, { cli: "1.0.0", running: "2.0.0", installed: "2.0.0", latest: "2.0.0" });
  try {
    const running = await startThread(t.c, "/fake stall");
    await until(() => t.d.core.thread(running.threadId)?.activeTurn, "turn running");
    const p = (await t.c.request<ProviderListResult>("provider/list")).providers.find((x) => x.instance === FAKE)!;
    assert.deepEqual(p.maintenance?.updateParts?.map((s) => s.part), ["cli"]);
    const asked = await t.maintain("update");
    assert.deepEqual(asked.steps?.map((s) => s.part), ["cli"]);
    assert.deepEqual(asked.interrupts, [], "updating only the CLI interrupts nothing");
    assert.equal((await t.maintain("update", true)).outcome, "done");
    assert.deepEqual(notVersion(t.cli.calls()), ["update"]);
    await t.c.request("turn/interrupt", { opId: opId(), threadId: running.threadId, turnId: running.turnId }).catch(() => {});
  } finally {
    await t.done();
  }
  // Everything current: nothing to update, no button, and a request is refused.
  const u = await setup("hird-maint-none-", 30_000, { cli: "2.0.0", running: "2.0.0", installed: "2.0.0", latest: "2.0.0" });
  try {
    const p = (await u.c.request<ProviderListResult>("provider/list")).providers.find((x) => x.instance === FAKE)!;
    assert.deepEqual(p.maintenance?.updateParts, []);
    await assert.rejects(u.maintain("update"), /nothing to update/);
    assert.deepEqual(notVersion(u.cli.calls()), []);
  } finally {
    await u.done();
  }
});

test("a confirmation covers only the plan it showed: a step added since asks again", async () => {
  const t = await setup("hird-maint-plan-", 30_000, { cli: "1.0.0", running: "2.0.0", installed: "2.0.0", latest: "2.0.0" });
  try {
    assert.deepEqual((await t.maintain("update")).steps?.map((s) => s.part), ["cli"]);
    // Codex's check finds a newer version: now the daemon package is behind too.
    fs.writeFileSync(path.join(t.home, "harness", "version.json"), JSON.stringify({ cli: "1.0.0", running: "2.0.0", installed: "2.0.0", latest: "3.0.0" }));
    const again = await t.maintain("update", true);
    assert.equal(again.outcome, "needsConfirmation", "the daemon step was never shown: nothing runs");
    assert.deepEqual(again.steps?.map((s) => s.part), ["cli", "daemon"]);
    assert.deepEqual(notVersion(t.cli.calls()), []);
  } finally {
    await t.done();
  }
});

test("an update that does not finish is uncertain, shown, and never sent again", async () => {
  const t = await setup("hird-maint-update-", 600);
  try {
    fs.writeFileSync(path.join(t.home, "harness", "update-hangs"), "");
    assert.equal((await t.maintain("update")).outcome, "needsConfirmation");
    const op = opId();
    const first = await t.maintain("update", true, op);
    assert.equal(first.outcome, "uncertain", JSON.stringify(first));
    assert.match(first.reason ?? "", /did not finish/);
    assert.deepEqual(first.steps?.map((s) => [s.part, s.outcome]), [["cli", "uncertain"], ["daemon", "notStarted"]]);
    // The client asks again with the same operation id (a lost reply): the recorded outcome,
    // and the updater is not run a second time.
    assert.deepEqual(await t.maintain("update", true, op), first);
    assert.deepEqual(notVersion(t.cli.calls()), ["update"]);

    // A new click, confirmed again, is a new operation: it runs (and this time finishes).
    fs.rmSync(path.join(t.home, "harness", "update-hangs"));
    assert.equal((await t.maintain("update")).outcome, "needsConfirmation");
    const second = await t.maintain("update", true);
    assert.equal(second.outcome, "done");
    assert.deepEqual(notVersion(t.cli.calls()), ["update", "update", "daemon update --yes"]);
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

test("two sign-in requests before the address is printed share one process", async () => {
  const t = await setup("hird-maint-signin-race-");
  try {
    fs.writeFileSync(path.join(t.home, "harness", "login-slow"), "");
    const [a, b] = await Promise.all([t.maintain("signIn"), t.maintain("signIn")]);
    assert.equal(a.outcome, "signInStarted");
    assert.deepEqual(b, a, "the second request gets the first sign-in");
    assert.deepEqual(notVersion(t.cli.calls()), ["login"], "one process");
  } finally {
    await t.done();
  }
});

test("a sign-in address written in two pieces is answered whole", async () => {
  const t = await setup("hird-maint-signin-split-");
  try {
    fs.writeFileSync(path.join(t.home, "harness", "login-split"), "");
    const started = await t.maintain("signIn");
    assert.equal(started.url, "https://sign-in.example.test/oauth?state=abc&code_challenge=xyz");
  } finally {
    await t.done();
  }
});

test("a code sent after the harness closed its input fails, and hirdd stays up", async () => {
  const t = await setup("hird-maint-signin-epipe-");
  try {
    fs.writeFileSync(path.join(t.home, "harness", "login-closes-input"), "");
    assert.equal((await t.maintain("signIn")).outcome, "signInStarted");
    await sleep(300);
    await assert.rejects(t.c.request("providerInstance/signInCode", { opId: opId(), instance: FAKE, code: "x".repeat(4000) }), /not delivered|no sign-in is waiting/);
    // Still answering.
    assert.ok((await t.c.request<ProviderListResult>("provider/list")).providers.length > 0);
  } finally {
    await t.done();
  }
});

test("stopping hirdd ends a sign-in still waiting in the browser", async () => {
  const t = await setup("hird-maint-signin-stop-");
  try {
    assert.equal((await t.maintain("signIn")).outcome, "signInStarted");
    const pids = () => fs.readdirSync("/proc").filter((p) => /^\d+$/.test(p)).filter((p) => {
      try { return fs.readFileSync(`/proc/${p}/cmdline`, "utf8").includes(path.join(t.home, "harness", "bin")); } catch { return false; }
    });
    assert.ok(pids().length > 0, "the sign-in runs");
    await t.c.close();
    await t.d.stop("test");
    await until(() => pids().length === 0 || null, "the sign-in ended with hirdd");
  } finally {
    fs.rmSync(t.home, { recursive: true, force: true });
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
