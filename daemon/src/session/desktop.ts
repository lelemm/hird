// Remote desktop (docs/18-desktop.md): where a graphical desktop accepts RDP, as `tunnel/open`
// reaches it from here, and what each server accepts.
//
// In a WSL distribution the desktop is the Windows host's. It is found on the distribution's own
// virtual network: with NAT networking the host is the distribution's default gateway; with
// mirrored networking the host shares loopback. Nothing is configured to get there: no firewall
// rule, no port proxy, no Windows-side program. Elsewhere the machine's own RDP server on
// loopback is tried (Windows' Remote Desktop, GNOME Remote Desktop, KRdp, xrdp). The user may also
// type any address; it is probed the same way (P690).
//
// The probe (P691) offers each sign-in method ALONE in its own X.224 Connection Request, because
// a request offering several returns only the server's preferred one. It reads the server's
// RDP Negotiation Response (accepted) or Failure (the code says why not), then completes TLS on
// the first accepted method to read the certificate, and closes. No credential is ever sent.

import { execFile } from "node:child_process";
import { createHash } from "node:crypto";
import * as fs from "node:fs/promises";
import { Socket } from "node:net";
import { endianness } from "node:os";
import { connect as tlsConnect } from "node:tls";
import { promisify } from "node:util";
import type {
  DesktopCertificate,
  DesktopEndpoint,
  DesktopEndpointsResult,
  DesktopMethod,
  DesktopMethodAnswer,
  DesktopProbeResult,
  DesktopReach,
} from "../protocol/generated/types.js";
import { RpcError } from "../protocol/rpc.js";
import { destination } from "./tunnels.js";

const run = promisify(execFile);
export const RDP_PORT = 3389;
const PROBE_TIMEOUT_MS = 3000;

/** `requestedProtocols` per method (MS-RDPBCGR 2.2.1.1.1). */
export const METHOD_FLAGS: Record<"nla" | "entra" | "tls", number> = {
  // PROTOCOL_HYBRID | PROTOCOL_HYBRID_EX: CredSSP, with or without the early user auth result.
  nla: 0x02 | 0x08,
  // PROTOCOL_RDSAAD.
  entra: 0x10,
  // PROTOCOL_SSL.
  tls: 0x01,
};
/** The order methods are offered to the user in (P692). */
export const METHODS: readonly ("nla" | "entra" | "tls")[] = ["nla", "entra", "tls"];

/** TPKT + X.224 Connection Request + RDP Negotiation Request offering `protocols`. */
export function connectionRequest(protocols: number): Buffer {
  const b = Buffer.from([
    0x03, 0x00, 0x00, 0x13,
    0x0e, 0xe0, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x01, 0x00, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00,
  ]);
  b.writeUInt32LE(protocols >>> 0, 15);
  return b;
}

export type Confirm =
  | { kind: "notRdp" }
  | { kind: "incomplete" }
  /** A Connection Confirm with no negotiation data: a server that only speaks standard RDP security. */
  | { kind: "legacy" }
  | { kind: "accepted"; selected: number }
  | { kind: "refused"; code: number };

/** Reads an X.224 Connection Confirm (TPKT, X.224 CC, optional RDP Negotiation Response/Failure). */
export function parseConfirm(bytes: Buffer): Confirm {
  if (bytes.length < 4) return { kind: "incomplete" };
  if (bytes[0] !== 0x03 || bytes[1] !== 0x00) return { kind: "notRdp" };
  const length = bytes.readUInt16BE(2);
  if (length < 11) return { kind: "notRdp" };
  if (bytes.length < length) return bytes.length >= 6 && (bytes[5]! & 0xf0) !== 0xd0 ? { kind: "notRdp" } : { kind: "incomplete" };
  if ((bytes[5]! & 0xf0) !== 0xd0) return { kind: "notRdp" };
  if (length < 19) return { kind: "legacy" };
  const type = bytes[11];
  const value = bytes.readUInt32LE(15);
  if (type === 0x02) return { kind: "accepted", selected: value };
  if (type === 0x03) return { kind: "refused", code: value };
  return { kind: "notRdp" };
}

export interface Ask {
  reach: DesktopReach;
  confirm?: Confirm;
  certificate?: DesktopCertificate;
}

/** `AB:CD:…` and the subject's names from Node's peer certificate. */
function certificateOf(c: { subject?: { CN?: string | string[] }; subjectaltname?: string; fingerprint256?: string; valid_to?: string }): DesktopCertificate | undefined {
  if (!c.fingerprint256) return undefined;
  const cn = c.subject?.CN;
  const name = Array.isArray(cn) ? cn[0] : cn;
  const dnsNames = (c.subjectaltname ?? "")
    .split(",")
    .map((s) => s.trim())
    .filter((s) => s.startsWith("DNS:"))
    .map((s) => s.slice(4));
  const expiry = c.valid_to ? new Date(c.valid_to) : undefined;
  return {
    ...(name ? { name } : {}),
    dnsNames,
    sha256: c.fingerprint256.toUpperCase(),
    ...(expiry && !Number.isNaN(expiry.getTime()) ? { notAfter: expiry.toISOString() } : {}),
  };
}

/**
 * Offers `protocols` to `host:port` and reads the answer; with `readCertificate`, an accepted
 * TLS-based protocol is followed by a TLS handshake to read the certificate. Then it closes.
 */
export function askRdp(host: string, port: number, protocols: number, readCertificate: boolean, timeoutMs = PROBE_TIMEOUT_MS): Promise<Ask> {
  return new Promise((resolve) => {
    const socket = new Socket();
    let received = Buffer.alloc(0);
    let settled = false;
    /** An answer already read: a later TLS stall still keeps it. */
    let confirmed: Confirm | undefined;
    const done = (ask: Ask) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      socket.destroy();
      resolve(ask);
    };
    const timer = setTimeout(() => done(confirmed ? { reach: "rdp", confirm: confirmed } : { reach: "timeout" }), timeoutMs);
    socket.on("error", (e: NodeJS.ErrnoException) => done({ reach: e.code === "ECONNREFUSED" ? "refused" : "unreachable" }));
    socket.on("close", () => done({ reach: received.length ? "notRdp" : "unreachable" }));
    const onData = (bytes: Buffer) => {
      received = Buffer.concat([received, bytes]);
      const confirm = parseConfirm(received);
      if (confirm.kind === "incomplete") return;
      if (confirm.kind === "notRdp") return done({ reach: "notRdp" });
      if (confirm.kind !== "accepted" || !readCertificate || confirm.selected === 0) return done({ reach: "rdp", confirm });
      confirmed = confirm;
      socket.off("data", onData);
      const secure = tlsConnect({ socket, rejectUnauthorized: false });
      secure.on("error", () => done({ reach: "rdp", confirm }));
      secure.on("secureConnect", () => {
        const certificate = certificateOf(secure.getPeerCertificate());
        secure.destroy();
        done({ reach: "rdp", confirm, ...(certificate ? { certificate } : {}) });
      });
    };
    socket.on("data", onData);
    socket.connect({ host, port, ...(host === "localhost" ? { family: 4 } : {}) }, () => socket.write(connectionRequest(protocols)));
  });
}

export type Asker = (host: string, port: number, protocols: number, readCertificate: boolean) => Promise<Ask>;

const FAILURES: Record<number, string> = {
  1: "it requires TLS",
  2: "it does not allow TLS",
  3: "it has no certificate for TLS",
  4: "the request was inconsistent",
  5: "it requires sign-in before the session (NLA)",
  6: "it requires TLS with user authentication",
  7: "it requires Microsoft Entra ID",
};

/** `desktop/probe`: each method alone, then the certificate (P691). */
export async function probeDesktop(host: string, port: number, ask: Asker = askRdp): Promise<DesktopProbeResult> {
  const answers: DesktopMethodAnswer[] = [];
  let certificate: DesktopCertificate | undefined;
  let legacy = false;
  for (const method of METHODS) {
    const a = await ask(host, port, METHOD_FLAGS[method], certificate === undefined);
    if (a.reach !== "rdp") {
      // The first answer decides whether this is an RDP server at all; a later failure (the server
      // closed one probe) counts as a refusal of that method, not of the server.
      if (!answers.length) return { reach: a.reach, methods: [], reason: unreachable(host, port, a.reach) };
      answers.push({ method: method as DesktopMethod, accepted: false });
      continue;
    }
    const c = a.confirm!;
    if (c.kind === "legacy") legacy = true;
    const accepted = c.kind === "accepted" && (c.selected & METHOD_FLAGS[method]) !== 0;
    answers.push({ method: method as DesktopMethod, accepted, ...(c.kind === "refused" ? { failureCode: c.code } : {}) });
    if (a.certificate) certificate = a.certificate;
  }
  const result: DesktopProbeResult = { reach: "rdp", methods: answers, ...(certificate ? { certificate } : {}) };
  if (!answers.some((m) => m.accepted)) {
    const codes = [...new Set(answers.map((m) => m.failureCode).filter((c): c is number => c !== undefined))];
    result.reason = legacy
      ? "This server only offers standard RDP security, which HIRD does not support."
      : `This server accepts none of the ways HIRD signs in${codes.length ? `: ${codes.map((c) => FAILURES[c] ?? `failure code ${c}`).join("; ")}` : ""}.`;
  }
  return result;
}

function unreachable(host: string, port: number, reach: DesktopReach): string {
  switch (reach) {
    case "refused":
      return `Nothing accepts connections on ${host} port ${port}.`;
    case "timeout":
      return `${host} did not answer on port ${port}. A firewall may block it; HIRD does not change firewall rules.`;
    case "notRdp":
      return `${host} port ${port} is not a Remote Desktop server.`;
    default:
      return `${host} cannot be reached from this machine.`;
  }
}

/** Validates `desktop/probe` params, as `tunnel/open` does. */
export function probeParams(p: Record<string, unknown>): { host: string; port: number } {
  const host = destination(p.host);
  const port = p.port;
  if (host === null || typeof p.host !== "string" || typeof port !== "number" || !Number.isInteger(port) || port < 1 || port > 65535) {
    throw new RpcError("invalid_params", "expected a host name or address and a TCP port");
  }
  return { host, port };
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
  /** A stable identity of the machine whose desktop `kind` is, hashed; null if unknown. */
  machineId(kind: DesktopEndpoint["kind"]): Promise<string | null>;
  ask: Asker;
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
  async machineId(kind) {
    // Windows' MachineGuid (no administrator needed), for the Windows host of WSL or Windows
    // itself; /etc/machine-id for a Linux machine's own server. Hashed: only equality matters.
    const windows = kind === "windowsHost" || process.platform === "win32";
    let raw: string | null = null;
    if (windows) {
      const reg = process.platform === "win32" ? `${process.env.SystemRoot ?? "C:\\Windows"}\\System32\\reg.exe` : "/mnt/c/Windows/System32/reg.exe";
      try {
        const { stdout } = await run(reg, ["query", "HKLM\\SOFTWARE\\Microsoft\\Cryptography", "/v", "MachineGuid"], { timeout: 3000, windowsHide: true });
        raw = /MachineGuid\s+REG_SZ\s+(\S+)/i.exec(stdout)?.[1] ?? null;
      } catch {
        raw = null;
      }
    } else {
      raw = (await fs.readFile("/etc/machine-id", "utf8").catch(() => "")).trim() || null;
    }
    return raw ? createHash("sha256").update(raw.toLowerCase()).digest("hex") : null;
  },
  ask: (host, port, protocols, readCertificate) => askRdp(host, port, protocols, readCertificate),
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
    if (!gateways.length) return { list: [], reason: "This WSL distribution has no default gateway, so its Windows host cannot be found. Type the address of a desktop instead." };
    return { list: gateways.map((host) => ({ host, kind: "windowsHost" as const })) };
  }
  if (env.platform === "win32" || env.platform === "linux" || env.platform === "darwin") return { list: [{ host: "127.0.0.1", kind: "thisMachine" }] };
  return { list: [], reason: "HIRD does not know where this machine's desktop is. Type the address of a desktop instead." };
}

/** A sentence for a discovered endpoint that did not answer as RDP. */
function explainCandidate(c: Candidate, port: number, reach: DesktopReach): string {
  const where = c.kind === "windowsHost" ? `The Windows host (${c.host})` : "This machine";
  switch (reach) {
    case "refused":
      return c.kind === "windowsHost"
        ? `${where} does not accept Remote Desktop. Turn it on in Windows Settings → System → Remote Desktop (Windows Pro, Enterprise or Education).`
        : `${where} has no Remote Desktop server on port ${port}.`;
    case "timeout":
      return c.kind === "windowsHost"
        ? `${where} did not answer on port ${port}. Windows Firewall may block Remote Desktop from WSL; HIRD does not change firewall rules.`
        : `${where} did not answer on port ${port}.`;
    case "notRdp":
      return `${where} has something on port ${port} that is not a Remote Desktop server.`;
    default:
      return `${where} cannot be reached on port ${port}.`;
  }
}

/** `desktop/endpoints`: every candidate, each probed (P690). */
export async function desktopEndpoints(env: Environment = systemEnvironment): Promise<DesktopEndpointsResult> {
  const { list, reason } = await candidates(env);
  const endpoints = await Promise.all(
    list.map(async (c): Promise<DesktopEndpoint> => {
      const [probe, machineId] = await Promise.all([probeDesktop(c.host, RDP_PORT, env.ask), env.machineId(c.kind)]);
      if (probe.reach !== "rdp") probe.reason = explainCandidate(c, RDP_PORT, probe.reach);
      return { host: c.host, port: RDP_PORT, kind: c.kind, protocol: "rdp", probe, ...(machineId ? { machineId } : {}) };
    }),
  );
  return { endpoints, ...(reason ? { reason } : {}) };
}
