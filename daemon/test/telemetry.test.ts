import { test } from "node:test";
import assert from "node:assert/strict";
import { mountPaths, telemetry, windowsVolumes, windowsDiskPressure } from "../src/session/telemetry.js";

test("Windows storage excludes hidden GUID volumes and keeps named drive paths", () => {
  const volume = (Name: string, Capacity = 1000, FreeSpace = 400) => ({ Name, Capacity, FreeSpace });
  assert.deepEqual(windowsVolumes([
    volume("\\\\?\\Volume{5ed985af-448f-40e8-b218-618ef89bd262}\\"),
    volume("C:\\"),
    volume("\\\\?\\Volume{25363779-fc4b-4c3d-9b73-c07749294c5f}\\"),
    volume("D:\\"),
    volume("C:\\Volumes\\Data\\"),
    volume("\\\\server\\share\\"),
    volume("E:\\", 0),
  ]), [
    { paths: ["C:\\"], total: 1000, available: 400 },
    { paths: ["D:\\"], total: 1000, available: 400 },
    { paths: ["C:\\Volumes\\Data\\"], total: 1000, available: 400 },
  ]);
  assert.deepEqual(windowsVolumes(undefined), []);
});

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


test("Windows disk pressure estimates the busiest physical disk and distinguishes missing from zero", () => {
  assert.equal(windowsDiskPressure([{ Name: "0 C:", PercentIdleTime: 100 }]), 0);
  assert.equal(windowsDiskPressure([
    { Name: "_Total", PercentIdleTime: 0 },
    { Name: "0 C:", PercentIdleTime: 80 },
    { Name: "1 D:", PercentIdleTime: "12" },
  ]), 88);
  assert.equal(windowsDiskPressure([{ Name: "_Total", PercentIdleTime: 0 }, { Name: "0 C:", PercentIdleTime: null }]), undefined);
  assert.equal(windowsDiskPressure(undefined), undefined);
});
