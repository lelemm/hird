import test from "node:test";
import assert from "node:assert/strict";
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { imageGenerationBackend, generateProjectIcon, reapProjectIconOutput } from "../src/providers/codex/project-icon.js";
import type { CodexConnection } from "../src/providers/codex/rpc.js";

test("native generation gate requires affirmative default backend and enabled feature", async () => {
  for (const eligible of [true, false]) {
    const conn = { async request(method: string) {
      if (method === "modelProvider/list") return { defaultProviderId: "default", data: [{ id: "default" }] };
      if (method === "modelProvider/capabilities/read") return { imageGeneration: true };
      if (method === "experimentalFeature/list") return { data: [{ name: "image_generation", enabled: eligible }] };
      throw Error(method);
    } } as unknown as CodexConnection;
    assert.equal(await imageGenerationBackend(conn), eligible ? "default" : undefined);
  }
});

test("lost thread start reply never sends a turn and removes scratch", async () => {
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), "icon-fixture-"));
  try {
    const calls: string[] = [];
    const conn = { async request(method: string) {
      calls.push(method);
      if (method === "config/read") return { config: {} };
      throw Error("lost reply");
    } } as unknown as CodexConnection;
    await assert.rejects(generateProjectIcon(conn, dir, dir, "fixture", "backend", "logo", () => {}, new AbortController().signal));
    assert.deepEqual(calls, ["config/read", "thread/start"]);
    assert.deepEqual(await fs.readdir(dir), []);
  } finally { await fs.rm(dir, { recursive: true, force: true }); }
});

test("reaper removes stale private scratch and owned output, preserves unrelated files", async () => {
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), "icon-fixture-"));
  try {
    const scratch = path.join(dir, "icon-fixture");
    const output = path.join(dir, "generated_images", "helper");
    await fs.mkdir(scratch);
    await fs.mkdir(output, { recursive: true });
    await fs.writeFile(path.join(output, "out.png"), "fixture");
    await fs.writeFile(path.join(dir, "unrelated"), "keep");
    const receipt = path.join(dir, "icon-cleanup-helper.json");
    await fs.writeFile(receipt, JSON.stringify({ home: dir, cwd: scratch }));
    const old = new Date(Date.now() - 60 * 60_000);
    await fs.utimes(receipt, old, old);
    await fs.utimes(scratch, old, old);
    await reapProjectIconOutput(dir, dir);
    assert.deepEqual((await fs.readdir(dir)).sort(), ["generated_images", "unrelated"]);
    assert.deepEqual(await fs.readdir(path.join(dir, "generated_images")), []);
  } finally { await fs.rm(dir, { recursive: true, force: true }); }
});

import { ProjectIconExports } from "../src/mesh/project-icons.js";
import { ProjectIconGeneration } from "../src/session/project-icon-generation.js";
import { Persistence } from "../src/util/persist.js";
import { createHash } from "node:crypto";
import type { ClientSession } from "../src/session/client.js";
import type { Core } from "../src/session/core.js";

test("icon export verifies digest before publishing paths; corrupt copy is removed", async () => {
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), "icon-export-"));
  try {
    const bytes = Buffer.from("fixture PNG bytes");
    const sha256 = createHash("sha256").update(bytes).digest("hex");
    for (const valid of [false, true]) {
      const hub = {
        isClosed: false, view: { features: { allows: () => true } },
        async requestHost(method: string) {
          if (method === "projectIcon/resolve") return {
            handle: "handle", revision: "revision", variants: [{
              variant: "original", width: 64, height: 64, size: bytes.length, sha256: valid ? sha256 : "0".repeat(64),
            }],
          };
          assert.equal(method, "projectIcon/read");
          return { dataBase64: bytes.toString("base64"), more: false };
        },
      } as unknown as ClientSession;
      const result = await new ProjectIconExports().read("caller", hub, () => dir, { size: "original" });
      assert.equal(result.state, valid ? "done" : "error");
      if (valid) {
        const files = result.files as { path: string }[];
        assert.deepEqual(await fs.readFile(files[0]!.path), bytes);
      } else assert.deepEqual(await fs.readdir(dir), []);
    }
  } finally { await fs.rm(dir, { recursive: true, force: true }); }
});

test("target receipt survives restart with uncertain generating outcome", async () => {
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), "icon-receipt-"));
  try {
    const operation = { opId: "attempt", stage: "generating" };
    await fs.writeFile(path.join(dir, "project-icon-generation.json"), JSON.stringify({
      attempts: { attempt: { operation, inputHash: "fixture", at: Date.now() } }, mutations: {},
    }));
    const core = { uploads: { reapProjectIcons() {} } } as unknown as Core;
    const generation = new ProjectIconGeneration(dir, core, new Persistence(() => {}));
    try {
      const result = await generation.methods().get("projectIcon/status")!({} as ClientSession, { opId: "attempt" });
      assert.match(JSON.stringify(result), /outcomeUnknown/);
      const stored = JSON.parse(await fs.readFile(path.join(dir, "project-icon-generation.json"), "utf8"));
      assert.equal(stored.attempts.attempt.operation.stage, "outcomeUnknown");
    } finally { await generation.close(); }
  } finally { await fs.rm(dir, { recursive: true, force: true }); }
});
