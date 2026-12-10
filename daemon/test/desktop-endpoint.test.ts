import assert from "node:assert/strict";
import { createServer, type AddressInfo, type Server } from "node:net";
import { test } from "node:test";
import { defaultGateways, findDesktopEndpoint, probeRdp, type Environment, type ProbeOutcome } from "../src/session/desktop-endpoint.js";

const ROUTE = [
  "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT",
  "eth0\t00000000\t01E015AC\t0003\t0\t0\t0\t00000000\t0\t0\t0",
  "eth0\t00E015AC\t00000000\t0001\t0\t0\t0\t00F0FFFF\t0\t0\t0",
  "docker0\t000011AC\t00000000\t0001\t0\t0\t0\t0000FFFF\t0\t0\t0",
].join("\n");

test("the default gateway is read from /proc/net/route (WSL NAT)", () => {
  assert.deepEqual(defaultGateways(ROUTE, true), ["172.21.224.1"]);
  assert.deepEqual(defaultGateways(ROUTE.replace("0003", "0001"), true), [], "a route without RTF_GATEWAY is not a gateway");
});

function env(over: Partial<Environment> & { probes?: Record<string, ProbeOutcome> }): Environment & { asked: string[] } {
  const asked: string[] = [];
  return {
    platform: "linux",
    wsl: async () => true,
    networkingMode: async () => "nat",
    routes: async () => ROUTE,
    probe: async (host, port) => { asked.push(`${host}:${port}`); return over.probes?.[host] ?? "refused"; },
    ...over,
    asked,
  };
}

test("WSL with NAT finds the Windows host at the gateway", async () => {
  const e = env({ probes: { "172.21.224.1": "rdp" } });
  const r = await findDesktopEndpoint(e);
  assert.deepEqual(r, { endpoint: { host: "172.21.224.1", port: 3389, kind: "windowsHost" } });
  assert.deepEqual(e.asked, ["172.21.224.1:3389"]);
});

test("WSL with mirrored networking reaches the Windows host on loopback", async () => {
  const e = env({ networkingMode: async () => "mirrored", probes: { "127.0.0.1": "rdp" } });
  assert.deepEqual(await findDesktopEndpoint(e), { endpoint: { host: "127.0.0.1", port: 3389, kind: "windowsHost" } });
});

test("a refused or silent host is explained, never worked around", async () => {
  const refused = await findDesktopEndpoint(env({}));
  assert.equal(refused.endpoint, undefined);
  assert.match(refused.reason!, /Remote Desktop/);
  const silent = await findDesktopEndpoint(env({ probes: { "172.21.224.1": "timeout" } }));
  assert.match(silent.reason!, /does not change firewall rules/);
});

test("outside WSL the machine's own loopback server is tried", async () => {
  const e = env({ wsl: async () => false, probes: { "127.0.0.1": "rdp" } });
  assert.deepEqual(await findDesktopEndpoint(e), { endpoint: { host: "127.0.0.1", port: 3389, kind: "thisMachine" } });
  const mac = await findDesktopEndpoint(env({ wsl: async () => false, platform: "darwin" }));
  assert.ok(mac.reason);
});

async function listen(onData: (s: import("node:net").Socket, b: Buffer) => void): Promise<[Server, number]> {
  const server = createServer((s) => s.on("data", (b) => onData(s, b)));
  await new Promise<void>((r) => server.listen(0, "127.0.0.1", r));
  return [server, (server.address() as AddressInfo).port];
}

test("the probe tells an RDP server from another server", async () => {
  // An X.224 Connection Confirm carrying an RDP Negotiation Response (TLS).
  const [rdp, rdpPort] = await listen((s, b) => {
    assert.equal(b[5], 0xe0, "a Connection Request was sent");
    s.write(Buffer.from([0x03, 0x00, 0x00, 0x13, 0x0e, 0xd0, 0, 0, 0x12, 0x34, 0, 0x02, 0, 0x08, 0, 0x01, 0, 0, 0]));
  });
  const [http, httpPort] = await listen((s) => s.end("HTTP/1.1 400 Bad Request\r\n\r\n"));
  try {
    assert.equal(await probeRdp("127.0.0.1", rdpPort), "rdp");
    assert.equal(await probeRdp("127.0.0.1", httpPort), "notRdp");
  } finally {
    rdp.close();
    http.close();
  }
  const [closed, closedPort] = await listen(() => {});
  closed.close();
  await new Promise((r) => setTimeout(r, 20));
  assert.equal(await probeRdp("127.0.0.1", closedPort, 500), "refused");
});
