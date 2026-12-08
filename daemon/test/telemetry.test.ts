import { test } from "node:test";
import assert from "node:assert/strict";
import { mountPaths, telemetry } from "../src/session/telemetry.js";

test("mount aliases share one filesystem and virtual mounts are excluded", () => {
  const mounts = mountPaths([
    "1 0 8:1 / / rw - ext4 /dev/sda1 rw",
    "2 1 8:1 /data /alias\\040folder rw - ext4 /dev/sda1 rw",
    "3 1 8:2 / /mnt/data rw - ext4 /dev/sdb1 rw",
    "4 1 0:5 / /proc rw - proc proc rw",
  ].join("\n"));
  assert.deepEqual([...mounts.values()], [["/", "/alias folder"], ["/mnt/data"]]);
});

test("concurrent callers share one cached target snapshot", async () => {
  const [a, b] = await Promise.all([telemetry(), telemetry()]);
  assert.equal(a, b);
  assert.equal(await telemetry(), a);
  assert.ok(a.sampledAt > 0);
  assert.ok(a.volumes.every(volume => volume.total > 0));
});
