import { test } from "node:test";
import assert from "node:assert/strict";
import { parsePressure, ResourcePressureDetector } from "../src/session/resource-pressure.js";

test("PSI parses actual stalls, not the cumulative total or full counter", () => {
  assert.equal(parsePressure("some avg10=83.20 avg60=40.00 avg300=15.0 total=123\nfull avg10=70.00 avg60=0.00"), 83.2);
  assert.equal(parsePressure("full avg10=50.0 total=1"), undefined);
  assert.equal(parsePressure("some avg10=101.0 total=1"), undefined);
});

test("sustained IO pressure starts one incident even when CPU is quiet", () => {
  const d = new ResourcePressureDetector();
  assert.equal(d.observe({ cpu: 0, io: 80 }), undefined);
  assert.equal(d.observe({ cpu: 0, io: 80 }), undefined);
  assert.deepEqual(d.observe({ cpu: 0, io: 80 }), { kind: "started", resources: ["io"] });
  for (let n = 0; n < 20; n++) assert.equal(d.observe({ cpu: 0, io: 80 }), undefined);
});

test("transient bursts and missing readings do not start or prematurely close incidents", () => {
  const d = new ResourcePressureDetector(2, 3);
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
