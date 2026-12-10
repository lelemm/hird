// Remote desktop (docs/18-desktop.md): where this machine's graphical desktop accepts RDP, as
// `tunnel/open` reaches it from here.
//
// In a WSL distribution the desktop is the Windows host's. It is found on the distribution's own
// virtual network: with NAT networking the host is the distribution's default gateway; with
// mirrored networking the host shares loopback. Nothing is configured to get there: no firewall
// rule, no port proxy, no Windows-side program. Elsewhere the machine's own RDP server on
// loopback is tried (Windows' Remote Desktop, GNOME Remote Desktop, KRdp, xrdp).
//
// Each candidate must answer an X.224 Connection Request with a Connection Confirm, so a port
// that is open but is not an RDP server is not offered.

import { execFile } from "node:child_process";
import * as fs from "node:fs/promises";
import { Socket } from "node:net";
import { endianness } from "node:os";
import { promisify } from "node:util";
import type { DesktopEndpoint, DesktopEndpointResult } from "../protocol/generated/types.js";

const run = promisify(execFile);
export const RDP_PORT = 3389;
const PROBE_TIMEOUT_MS = 2000;

/** TPKT + X.224 Connection Request + RDP Negotiation Request (TLS | CredSSP). */
const CONNECTION_REQUEST = Buffer.from([
  0x03, 0x00, 0x00, 0x13,
  0x0e, 0xe0, 0x00, 0x00, 0x00, 0x00, 0x00,
  0x01, 0x00, 0x08, 0x00, 0x03, 0x00, 0x00, 0x00,
]);

export type ProbeOutcome = "rdp" | "notRdp" | "refused" | "timeout" | "unreachable";

/** Whether `host:port` answers as an RDP server. The connection is closed right after. */
export function probeRdp(host: string, port: number, timeoutMs = PROBE_TIMEOUT_MS): Promise<ProbeOutcome> {
  return new Promise((resolve) => {
    const socket = new Socket();
    let received = Buffer.alloc(0);
    let settled = false;
    const done = (outcome: ProbeOutcome) => {
      if (settled) return;
      settled = true;
      socket.destroy();
      resolve(outcome);
    };
    socket.setTimeout(timeoutMs, () => done("timeout"));
    socket.on("error", (e: NodeJS.ErrnoException) => done(e.code === "ECONNREFUSED" ? "refused" : "unreachable"));
    socket.on("close", () => done(received.length ? "notRdp" : "unreachable"));
    socket.on("data", (bytes: Buffer) => {
      received = Buffer.concat([received, bytes]);
      if (received.length < 6) return;
      // TPKT version 3, then the X.224 Connection Confirm code.
      done(received[0] === 0x03 && received[1] === 0x00 && (received[5]! & 0xf0) === 0xd0 ? "rdp" : "notRdp");
    });
    socket.connect({ host, port }, () => socket.write(CONNECTION_REQUEST));
  });
}

/** The IPv4 default gateways in a `/proc/net/route` table, in table order. */
export function defaultGateways(table: string, littleEndian = endianness() === "LE"): string[] {
  const found: string[] = [];
  for (const row of table.split("\n").slice(1)) {
    const cols = row.trim().split(/\s+/);
    if (cols.length < 4 || cols[1] !== "00000000" || !/^[\da-f]{8}$/i.test(cols[2]!)) continue;
    // RTF_UP | RTF_GATEWAY.
    if ((parseInt(cols[3]!, 16) & 0x3) !== 0x3) continue;
    const bytes = Buffer.from(cols[2]!, "hex");
    if (littleEndian) bytes.reverse();
    const address = [...bytes].join(".");
    if (address !== "0.0.0.0" && !found.includes(address)) found.push(address);
  }
  return found;
}

export interface Environment {
  platform: NodeJS.Platform;
  /** Whether this is a WSL distribution. */
  wsl(): Promise<boolean>;
  /** `wslinfo --networking-mode`: "nat", "mirrored", … or null if unknown. */
  networkingMode(): Promise<string | null>;
  /** `/proc/net/route`. */
  routes(): Promise<string>;
  probe(host: string, port: number): Promise<ProbeOutcome>;
}

export const systemEnvironment: Environment = {
  platform: process.platform,
  async wsl() {
    if (process.platform !== "linux") return false;
    if (await fs.access("/proc/sys/fs/binfmt_misc/WSLInterop").then(() => true, () => false)) return true;
    const version = await fs.readFile("/proc/version", "utf8").catch(() => "");
    return /microsoft/i.test(version);
  },
  async networkingMode() {
    try {
      const { stdout } = await run("wslinfo", ["--networking-mode"], { timeout: 3000, windowsHide: true });
      const mode = stdout.trim().toLowerCase();
      return mode || null;
    } catch {
      return null;
    }
  },
  routes: () => fs.readFile("/proc/net/route", "utf8").catch(() => ""),
  probe: (host, port) => probeRdp(host, port),
};

interface Candidate {
  host: string;
  kind: DesktopEndpoint["kind"];
}

async function candidates(env: Environment): Promise<{ list: Candidate[]; reason?: string }> {
  if (await env.wsl()) {
    const mode = await env.networkingMode();
    if (mode === "mirrored") return { list: [{ host: "127.0.0.1", kind: "windowsHost" }] };
    const gateways = defaultGateways(await env.routes());
    if (!gateways.length) return { list: [], reason: "This WSL distribution has no default gateway, so its Windows host cannot be found." };
    return { list: gateways.map((host) => ({ host, kind: "windowsHost" as const })) };
  }
  if (env.platform === "win32" || env.platform === "linux") return { list: [{ host: "127.0.0.1", kind: "thisMachine" }] };
  return { list: [], reason: "Remote desktop is not available for this kind of machine." };
}

function explain(c: Candidate, outcome: ProbeOutcome): string {
  const where = c.kind === "windowsHost" ? `The Windows host (${c.host})` : "This machine";
  switch (outcome) {
    case "refused":
      return c.kind === "windowsHost"
        ? `${where} does not accept Remote Desktop. Turn it on in Windows Settings → System → Remote Desktop (Windows Pro, Enterprise or Education).`
        : `${where} has no Remote Desktop server running on port ${RDP_PORT}.`;
    case "timeout":
      return c.kind === "windowsHost"
        ? `${where} did not answer on port ${RDP_PORT}. Windows Firewall may block Remote Desktop from WSL; HIRD does not change firewall rules.`
        : `${where} did not answer on port ${RDP_PORT}.`;
    case "notRdp":
      return `${where} has something on port ${RDP_PORT} that is not a Remote Desktop server.`;
    default:
      return `${where} cannot be reached on port ${RDP_PORT}.`;
  }
}

/** `desktop/endpoint`: the first candidate that answers as an RDP server. */
export async function findDesktopEndpoint(env: Environment = systemEnvironment): Promise<DesktopEndpointResult> {
  const { list, reason } = await candidates(env);
  if (!list.length) return { reason };
  const failures: string[] = [];
  for (const c of list) {
    const outcome = await env.probe(c.host, RDP_PORT);
    if (outcome === "rdp") return { endpoint: { host: c.host, port: RDP_PORT, kind: c.kind } };
    failures.push(explain(c, outcome));
  }
  return { reason: failures.join(" ") };
}
