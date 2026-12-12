import assert from "node:assert/strict";
import { createServer, type AddressInfo, type Server, type Socket } from "node:net";
import { test } from "node:test";
import {
  METHOD_FLAGS,
  askRdp,
  connectionRequest,
  defaultGateways,
  desktopEndpoints,
  parseConfirm,
  probeDesktop,
  probeParams,
  type Ask,
  type Asker,
  type Environment,
} from "../src/session/desktop.js";

const ROUTE = [
  "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT",
  "eth0\t00000000\t01E015AC\t0003\t0\t0\t0\t00000000\t0\t0\t0",
  "eth0\t00E015AC\t00000000\t0001\t0\t0\t0\t00F0FFFF\t0\t0\t0",
  "docker0\t000011AC\t00000000\t0001\t0\t0\t0\t0000FFFF\t0\t0\t0",
].join("\n");

/** Connection Confirms as a Windows machine with NLA required sent them on 2026-12-12. */
const REFUSED_5 = Buffer.from("030000130ed000001234000300080005000000", "hex");
const SELECTED_HYBRID_EX = Buffer.from("030000130ed00000123400022f080008000000", "hex");

test("the default gateway is read from /proc/net/route (WSL NAT)", () => {
  assert.deepEqual(defaultGateways(ROUTE, true), ["172.21.224.1"]);
  assert.deepEqual(defaultGateways(ROUTE.replace("0003", "0001"), true), [], "a route without RTF_GATEWAY is not a gateway");
});

test("a request offers exactly the protocols asked", () => {
  const r = connectionRequest(METHOD_FLAGS.entra);
  assert.equal(r.length, 19);
  assert.equal(r.readUInt32LE(15), 0x10);
  assert.equal(r[11], 0x01, "an RDP Negotiation Request");
});

test("a Connection Confirm is read as accepted, refused, legacy or not RDP", () => {
  assert.deepEqual(parseConfirm(REFUSED_5), { kind: "refused", code: 5 });
  assert.deepEqual(parseConfirm(SELECTED_HYBRID_EX), { kind: "accepted", selected: 8 });
  assert.deepEqual(parseConfirm(Buffer.from("0300000b06d00000123400", "hex")), { kind: "legacy" });
  assert.deepEqual(parseConfirm(REFUSED_5.subarray(0, 10)), { kind: "incomplete" });
  assert.deepEqual(parseConfirm(Buffer.from("HTTP/1.1 400 Bad Request\r\n")), { kind: "notRdp" });
});

/** A fake server that answers each method as the table says. */
function fake(answers: Partial<Record<number, Ask>>, fallback: Ask = { reach: "refused" }): Asker & { asked: number[] } {
  const asked: number[] = [];
  const f = (async (_h: string, _p: number, protocols: number) => {
    asked.push(protocols);
    return answers[protocols] ?? fallback;
  }) as unknown as Asker & { asked: number[] };
  f.asked = asked;
  return f;
}

const cert = { name: "WORKSTATION-7", sha256: "4A:15" };

test("each method is offered alone, and the answers are kept apart", async () => {
  const ask = fake({
    [METHOD_FLAGS.nla]: { reach: "rdp", confirm: { kind: "accepted", selected: 8 }, certificate: cert },
    [METHOD_FLAGS.entra]: { reach: "rdp", confirm: { kind: "refused", code: 5 } },
    [METHOD_FLAGS.tls]: { reach: "rdp", confirm: { kind: "refused", code: 5 } },
  });
  const r = await probeDesktop("h", 3389, ask);
  assert.deepEqual(ask.asked, [0x0a, 0x10, 0x01]);
  assert.deepEqual(r, {
    reach: "rdp",
    methods: [
      { method: "nla", accepted: true },
      { method: "entra", accepted: false, failureCode: 5 },
      { method: "tls", accepted: false, failureCode: 5 },
    ],
    certificate: cert,
  });
});

test("a TLS-only server (xrdp's default) is found usable without NLA", async () => {
  const r = await probeDesktop("h", 3389, fake({
    [METHOD_FLAGS.nla]: { reach: "rdp", confirm: { kind: "refused", code: 2 } },
    [METHOD_FLAGS.entra]: { reach: "rdp", confirm: { kind: "refused", code: 2 } },
    [METHOD_FLAGS.tls]: { reach: "rdp", confirm: { kind: "accepted", selected: 1 }, certificate: cert },
  }));
  assert.deepEqual(r.methods!.map((m) => m.accepted), [false, false, true]);
  assert.equal(r.certificate, cert);
  assert.equal(r.reason, undefined);
});

test("a server that accepts nothing HIRD speaks says what it wanted", async () => {
  const legacy = await probeDesktop("h", 3389, fake({}, { reach: "rdp", confirm: { kind: "legacy" } }));
  assert.match(legacy.reason!, /standard RDP security/);
  const refused = await probeDesktop("h", 3389, fake({}, { reach: "rdp", confirm: { kind: "refused", code: 6 } }));
  assert.match(refused.reason!, /TLS with user authentication/);
});

test("a server picking a method other than the one offered does not count as accepting it", async () => {
  const r = await probeDesktop("h", 3389, fake({}, { reach: "rdp", confirm: { kind: "accepted", selected: 0x04 } }));
  assert.ok(r.methods!.every((m) => !m.accepted));
});

test("an unreachable port stops after the first try", async () => {
  const ask = fake({}, { reach: "timeout" });
  const r = await probeDesktop("h", 3389, ask);
  assert.deepEqual(ask.asked.length, 1);
  assert.equal(r.reach, "timeout");
  assert.match(r.reason!, /firewall/);
});

test("probe params take any host tunnel/open takes, and refuse the rest", () => {
  assert.deepEqual(probeParams({ host: "[::1]", port: 3389 }), { host: "::1", port: 3389 });
  assert.deepEqual(probeParams({ host: "pc.example", port: 3390 }), { host: "pc.example", port: 3390 });
  for (const bad of [{ host: "a b", port: 1 }, { host: "x", port: 0 }, { port: 3389 }, { host: "user@x", port: 3389 }]) {
    assert.throws(() => probeParams(bad), /host name/);
  }
});

function env(over: Partial<Environment>): Environment {
  return {
    platform: "linux",
    wsl: async () => true,
    networkingMode: async () => "nat",
    routes: async () => ROUTE,
    machineId: async () => "m1",
    ask: fake({}),
    ...over,
  };
}

test("WSL with NAT lists the Windows host at the default gateway, probed", async () => {
  const r = await desktopEndpoints(env({ ask: fake({}, { reach: "rdp", confirm: { kind: "accepted", selected: 8 } }) }));
  assert.equal(r.endpoints.length, 1);
  const e = r.endpoints[0]!;
  assert.deepEqual([e.host, e.port, e.kind, e.protocol, e.probe.reach, e.machineId], ["172.21.224.1", 3389, "windowsHost", "rdp", "rdp", "m1"]);
});

test("WSL with mirrored networking lists loopback", async () => {
  const r = await desktopEndpoints(env({ networkingMode: async () => "mirrored" }));
  assert.equal(r.endpoints[0]!.host, "127.0.0.1");
  assert.match(r.endpoints[0]!.probe.reason!, /Turn it on in Windows Settings/);
});

test("WSL without a gateway explains, and lists nothing", async () => {
  const r = await desktopEndpoints(env({ routes: async () => ROUTE.split("\n")[0]! }));
  assert.deepEqual(r.endpoints, []);
  assert.match(r.reason!, /no default gateway/);
});

test("Linux outside WSL lists its own loopback server", async () => {
  const r = await desktopEndpoints(env({ wsl: async () => false }));
  assert.deepEqual(r.endpoints.map((e) => [e.host, e.kind]), [["127.0.0.1", "thisMachine"]]);
});

function serve(onSocket: (s: Socket) => void): Promise<{ server: Server; port: number }> {
  return new Promise((resolve) => {
    const server = createServer(onSocket);
    server.listen(0, "127.0.0.1", () => resolve({ server, port: (server.address() as AddressInfo).port }));
  });
}

test("askRdp reads a real Connection Confirm and closes", async () => {
  const seen: Buffer[] = [];
  const { server, port } = await serve((s) => s.once("data", (b) => { seen.push(b); s.write(REFUSED_5); }));
  try {
    const a = await askRdp("127.0.0.1", port, METHOD_FLAGS.tls, true);
    assert.deepEqual(a, { reach: "rdp", confirm: { kind: "refused", code: 5 } });
    assert.equal(seen[0]!.readUInt32LE(15), 0x01);
  } finally {
    server.close();
  }
});

test("an answer is kept when the TLS handshake after it stalls", async () => {
  const accepted = Buffer.from("030000130ed00000123400020f080001000000", "hex");
  const { server, port } = await serve((s) => s.once("data", () => s.write(accepted)));
  try {
    const a = await askRdp("127.0.0.1", port, METHOD_FLAGS.tls, true, 300);
    assert.deepEqual(a, { reach: "rdp", confirm: { kind: "accepted", selected: 1 } });
  } finally {
    server.close();
  }
});

test("localhost reaches an IPv6-only server, as a tunnel does", async () => {
  const server = createServer((s) => s.once("data", () => s.write(REFUSED_5)));
  const listening = await new Promise<boolean>((resolve) => {
    server.once("error", () => resolve(false));
    server.listen(0, "::1", () => resolve(true));
  });
  if (!listening) return; // No IPv6 loopback here.
  try {
    const a = await askRdp("localhost", (server.address() as AddressInfo).port, METHOD_FLAGS.tls, false);
    assert.equal(a.reach, "rdp");
  } finally {
    server.close();
  }
});

test("askRdp tells refused, not RDP and timeout apart", async () => {
  const { server, port } = await serve((s) => s.once("data", () => s.write("SSH-2.0-OpenSSH_9.9\r\n")));
  const silent = await serve(() => {});
  try {
    assert.equal((await askRdp("127.0.0.1", port, 1, false)).reach, "notRdp");
    assert.equal((await askRdp("127.0.0.1", silent.port, 1, false, 150)).reach, "timeout");
  } finally {
    server.close();
    silent.server.close();
  }
  assert.equal((await askRdp("127.0.0.1", port, 1, false)).reach, "refused");
});
