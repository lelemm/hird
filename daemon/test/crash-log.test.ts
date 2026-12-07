import assert from "node:assert/strict";
import { existsSync, readFileSync, rmSync, statSync } from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { CRASH_LOG_LIMIT, logCrash, watchServingChild } from "../src/util/crash-log.js";
import { tmpHome } from "./helpers.js";

const blocked = "hirdd startup blocked: ";
const progress = "hirdd startup sealing: ";
const crashFile = (home: string) => path.join(home, "logs", "hirdd-crashes.log");

test("watcher records fatal stderr even when startup progress cannot be forwarded", async (t) => {
  const home = tmpHome("hirdd-crash-");
  t.after(() => rmSync(home, { recursive: true, force: true }));
  const forwarded: string[] = [];
  const exit = await watchServingChild({
    executable: process.execPath, home, build: "test-build", startupBlocked: blocked,
    startupMessages: [blocked, progress],
    args: ["-e", `
      process.stderr.write(${JSON.stringify(progress)} + "1/2\\n");
      process.stderr.write("x".repeat(100_000) + "\\nV8 diagnostic tail\\n", () => process.exit(23));
    `],
    forward: (line) => { forwarded.push(line); throw Object.assign(new Error("bridge gone"), { code: "EPIPE" }); },
  });
  assert.equal(exit, 23);
  assert.deepEqual(forwarded, [progress + "1/2"]);
  const record = JSON.parse(readFileSync(crashFile(home), "utf8"));
  assert.equal(record.exitCode, 23);
  assert.equal(record.build, "test-build");
  assert.ok(record.pid > 1);
  assert.match(record.detail, /V8 diagnostic tail\n$/);
  assert.ok(Buffer.byteLength(record.detail) <= 24 * 1024);
});

test("clean exit and an explicit startup refusal do not create a crash log", async (t) => {
  const home = tmpHome("hirdd-no-crash-");
  t.after(() => rmSync(home, { recursive: true, force: true }));
  const forwarded: string[] = [];
  for (const exit of [0, 1]) {
    assert.equal(await watchServingChild({
      executable: process.execPath, home, build: "test", startupBlocked: blocked,
      startupMessages: [blocked],
      args: ["-e", exit ? `process.stderr.write(${JSON.stringify(blocked + "refused\n")}, () => process.exit(1))` : "process.exit(0)"],
      forward: (line) => { forwarded.push(line); },
    }), exit);
  }
  assert.deepEqual(forwarded, [blocked + "refused"]);
  assert.equal(existsSync(crashFile(home)), false);
});

test("crash records rotate to one bounded backup", (t) => {
  const home = tmpHome("hirdd-crash-rotate-");
  t.after(() => rmSync(home, { recursive: true, force: true }));
  const file = crashFile(home);
  for (let i = 0; i < 60; i++) logCrash(home, { build: "test", detail: "x".repeat(24 * 1024) + i });
  for (const name of [file, file + ".1"]) {
    const stat = statSync(name);
    assert.ok(stat.size <= CRASH_LOG_LIMIT);
    if (process.platform !== "win32") assert.equal(stat.mode & 0o777, 0o600);
  }
  const last = JSON.parse(readFileSync(file, "utf8").trimEnd().split("\n").at(-1)!);
  assert.ok(last.detail.endsWith("59"));
});
