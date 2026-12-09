import { test } from "node:test";
import assert from "node:assert/strict";
import { parsePressure, ResourcePressureDetector } from "../src/session/resource-pressure.js";

test("PSI parses actual stalls, not the cumulative total or full counter", () => {
  assert.equal(parsePressure("some avg10=83.20 avg60=40.00 avg300=15.0 total=123\nfull avg10=70.00 avg60=0.00"), 83.2);
  assert.equal(parsePressure("full avg10=50.0 total=1"), undefined);
  assert.equal(parsePressure("some avg10=101.0 total=1"), undefined);
});

for (const [resource, threshold, samples] of [
  ["cpu", 50, 24], ["io", 25, 12], ["memory", 10, 6],
] as const) test(`sustained ${resource} pressure requires ${samples} consecutive high samples`, () => {
  const d = new ResourcePressureDetector();
  for (let n = 0; n < samples - 1; n++) assert.equal(d.observe({ [resource]: threshold }), undefined);
  assert.equal(d.observe({ [resource]: threshold - 1 }), undefined);
  for (let n = 0; n < samples - 1; n++) assert.equal(d.observe({ [resource]: threshold }), undefined);
  assert.deepEqual(d.observe({ [resource]: threshold }), { kind: "started", resources: [resource] });
  for (let n = 0; n < 30; n++) assert.equal(d.observe({ [resource]: threshold }), undefined);
  for (let n = 0; n < 11; n++) assert.equal(d.observe({ [resource]: 0 }), undefined);
  assert.deepEqual(d.observe({ [resource]: 0 }), { kind: "recovered" });
});

test("simultaneous pressure triggers at the fastest affected resource's threshold", () => {
  const d = new ResourcePressureDetector();
  for (let n = 0; n < 5; n++) assert.equal(d.observe({ cpu: 80, io: 80, memory: 20 }), undefined);
  assert.deepEqual(d.observe({ cpu: 80, io: 80, memory: 20 }), { kind: "started", resources: ["memory"] });
});

test("transient bursts and missing readings do not start or prematurely close incidents", () => {
  const d = new ResourcePressureDetector({ cpu: 2, io: 2, memory: 2 }, 3);
  assert.equal(d.observe({ io: 80 }), undefined);
  assert.equal(d.observe({}), undefined);
  assert.equal(d.observe({ io: 80 }), undefined);
  assert.deepEqual(d.observe({ io: 80 }), { kind: "started", resources: ["io"] });
  for (let n = 0; n < 5; n++) assert.equal(d.observe({}), undefined);
  assert.equal(d.observe({ io: 0 }), undefined);
  assert.equal(d.observe({ io: 10 }), undefined);
  assert.equal(d.observe({ io: 0 }), undefined);
  assert.equal(d.observe({ io: 0 }), undefined);
  assert.deepEqual(d.observe({ io: 0 }), { kind: "recovered" });
  assert.equal(d.observe({ io: 80 }), undefined);
  assert.deepEqual(d.observe({ io: 80 }), { kind: "started", resources: ["io"] });
});
