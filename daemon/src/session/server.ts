// Local IPC and the start-up lock: at most one serving hirdd per user
// (docs/02-architecture.md#one-serving-daemon-per-user).

import * as fs from "node:fs";
import * as net from "node:net";
import * as os from "node:os";
import * as path from "node:path";
import * as tls from "node:tls";
import { randomBytes } from "node:crypto";
import { sha256Hex, writeAtomic, writeJsonAtomic } from "../util/fsx.js";
import { inspectProcessPresence } from "../util/process-inspection.js";
import { recoveryBytes, RecoveryError, recoveryJson, recoveryObject } from "../util/recovery.js";
import { BRIDGE_MAGIC } from "../mesh/link.js";
import { ensurePrivateDir } from "./uploads.js";

/** Unix socket paths are limited to about 104 bytes on some systems. */
const MAX_SOCKET_PATH = 100;
const PIPE_PREFIX = "\\\\.\\pipe\\";
const PSK_ID = "hirdd";
const PSK_TLS = { minVersion: "TLSv1.2", maxVersion: "TLSv1.2", ciphers: "PSK-AES256-GCM-SHA384" } as const;

/** Distinguish the framed host protocol from the MCP bridge. */
export function sniffConnection(socket: net.Socket): Promise<"host" | "bridge" | null> {
  return new Promise((resolve) => {
    const done = (kind: "host" | "bridge" | null) => {
      socket.off("readable", onReadable);
      socket.off("close", onClose);
      socket.off("end", onClose);
      resolve(kind);
    };
    const onReadable = () => {
      const head = socket.read(4) as Buffer | null;
      if (head === null) return;
      if (head.length < 4) return done(null);
      if (head.equals(BRIDGE_MAGIC)) return done("bridge");
      socket.unshift(head);
      done("host");
    };
    const onClose = () => done(null);
    socket.on("readable", onReadable);
    socket.once("close", onClose);
    socket.once("end", onClose);
    if (socket.destroyed || socket.readableEnded) onClose();
  });
}

/** Where the daemon of `home` listens: a Windows pipe or a private Unix socket. */
export function socketPathFor(home: string, env: NodeJS.ProcessEnv = process.env): string {
  if (process.platform === "win32") {
    if (env.HIRD_SOCKET?.startsWith(PIPE_PREFIX)) return env.HIRD_SOCKET;
    return `${PIPE_PREFIX}hirdd-${sha256Hex(path.resolve(home).toLowerCase()).slice(0, 32)}`;
  }
  if (env.HIRD_SOCKET) return path.resolve(env.HIRD_SOCKET);
  const preferred = path.join(home, "run", "hirdd.sock");
  if (Buffer.byteLength(preferred) <= MAX_SOCKET_PATH) return preferred;
  const uid = typeof process.getuid === "function" ? process.getuid() : os.userInfo().username;
  return path.join(os.tmpdir(), `hird-run-${uid}`, `${sha256Hex(path.resolve(home)).slice(0, 16)}.sock`);
}

/** Stable integrator endpoint. The Windows name belongs to the OS account, independent of HIRD_HOME. */
export function channelPathFor(home: string, platform = process.platform, username?: string): string {
  if (platform === "win32") return `${PIPE_PREFIX}hird-channel-${username ?? os.userInfo().username}`;
  return path.join(home, "run", "channel.sock");
}

function pipeKeyFile(socket: string): string {
  // Use the OS account's profile, even when HIRD_HOME was placed on a shared drive.
  return path.join(os.userInfo().homedir, ".hird", "pipe-keys", sha256Hex(socket.toLowerCase()));
}

function pipeKey(socket: string, create: boolean): Buffer | undefined {
  const file = pipeKeyFile(socket);
  try {
    const key = fs.readFileSync(file);
    if (key.length !== 32) throw new Error(`invalid hirdd pipe key at ${file}`);
    return key;
  } catch (e) {
    if ((e as NodeJS.ErrnoException).code !== "ENOENT") throw e;
    if (!create) return undefined;
    const key = randomBytes(32);
    writeAtomic(file, key);
    return key;
  }
}

/** Release this endpoint's credential after its owner has finished writing state. */
export function removePipeKey(socket: string): void {
  fs.rmSync(pipeKeyFile(socket), { force: true });
}

/** The Windows pipe authenticates both ends with a key in the user's profile. */
export function connectDaemonSocket(socket: string, timeoutMs = 1000): Promise<net.Socket | null> {
  const windows = process.platform === "win32";
  const key = windows ? pipeKey(socket, false) : undefined;
  if (windows && !key) return Promise.resolve(null);
  const s = key
    ? tls.connect({ ...PSK_TLS, path: socket, rejectUnauthorized: false, pskCallback: () => ({ identity: PSK_ID, psk: key }) })
    : net.connect(socket);
  return waitForConnection(s, key ? "secureConnect" : "connect", timeoutMs);
}

export function connectChannelSocket(socket: string, timeoutMs = 1000): Promise<net.Socket | null> {
  return waitForConnection(net.connect(socket), "connect", timeoutMs);
}

function waitForConnection(s: net.Socket, ready: "connect" | "secureConnect", timeoutMs: number): Promise<net.Socket | null> {
  return new Promise((resolve) => {
    const done = (ok: boolean) => {
      clearTimeout(t);
      s.removeListener(ready, connected);
      s.removeListener("error", failed);
      if (!ok) {
        s.on("error", () => {});
        s.destroy();
      }
      resolve(ok ? s : null);
    };
    const connected = () => done(true);
    const failed = () => done(false);
    const t = setTimeout(() => done(false), timeoutMs);
    s.once(ready, connected);
    s.once("error", failed);
  });
}

async function isServing(socket: string): Promise<boolean> {
  const s = await connectDaemonSocket(socket);
  s?.destroy();
  return s !== null;
}

export class AlreadyServing extends Error {}
export class WriterBusy extends Error {}
export class SealBusy extends WriterBusy {}

/** How long a starting daemon waits for the previous one (named by the pid file) to exit. */
export const PREVIOUS_EXIT_WAIT_MS = 8000;
// The release hub (1083) drops a bridge after 45 s without protocol bytes. Reserve
// the rest for bridge boot, claim acquisition, daemon recovery, and initialize.
export const UPGRADE_SEAL_WAIT_MS = 35_000;

export interface SealProgress { done: number; total: number }

interface OwnerFile {
  pid: number;
  identity: string;
  sealing?: SealProgress;
}

export function sealingRefusal({ done, total }: SealProgress): string {
  return `hirdd on ${os.hostname()} is finishing a one-time upgrade seal, ${done} of ${total} journals; connect again in a moment`;
}

function pidIdentity(pidFile: string): string {
  const info = fs.lstatSync(pidFile, { bigint: true });
  return `${info.dev}/${info.ino}/${info.mtimeNs}/${info.ctimeNs}`;
}

/** The numeric PID remains readable by older builds and scripts. */
function publishOwner(runDir: string): (progress: SealProgress) => void {
  const pidFile = path.join(runDir, "hirdd.pid");
  const ownerFile = path.join(runDir, "owner.json");
  writeAtomic(pidFile, `${process.pid}\n`);
  const owner = { pid: process.pid, identity: pidIdentity(pidFile) };
  writeJsonAtomic(ownerFile, owner);
  return (sealing) => writeJsonAtomic(ownerFile, { ...owner, sealing });
}

/** An older daemon may have closed its listener while it still owns the files. */
async function waitForLegacyWriter(runDir: string, deadline: number, onWaiting?: () => void): Promise<void> {
  const pidFile = path.join(runDir, "hirdd.pid");
  const bytes = recoveryBytes(pidFile);
  if (!bytes) return;
  const text = bytes.toString("ascii").trim();
  const pid = Number(text);
  if (!/^\d+$/.test(text) || !Number.isSafeInteger(pid) || pid <= 0 || pid > 0x7fff_ffff) {
    throw new RecoveryError(pidFile, "invalid daemon PID");
  }
  const ownerFile = path.join(runDir, "owner.json");
  const owner = recoveryJson<OwnerFile>(ownerFile);
  if (owner !== undefined && (!recoveryObject(owner) || !Number.isSafeInteger(owner.pid) || typeof owner.identity !== "string")) {
    throw new RecoveryError(ownerFile, "invalid daemon owner identity");
  }
  // Holding the claim proves that the previous claim-aware process has released its
  // ownership, even if Windows or Linux has already assigned its PID to someone else.
  if (owner?.pid === pid && owner.identity === pidIdentity(pidFile)) return;
  let lastReport = -Infinity;
  for (;;) {
    const presence = inspectProcessPresence(pid);
    if (presence.state === "gone") return;
    if (presence.state === "unknown") throw new WriterBusy(`cannot verify whether previous hirdd PID ${pid} released ${path.dirname(runDir)}: ${presence.error}`);
    // Legacy writers remove the PID after their final write. Their process may linger.
    if (!recoveryBytes(pidFile)) return;
    if (Date.now() >= deadline) throw new WriterBusy(`hirdd PID ${pid} still owns ${path.dirname(runDir)} and has not finished stopping`);
    if (Date.now() - lastReport >= 1000) {
      onWaiting?.();
      lastReport = Date.now();
    }
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
}

function previousOwner(runDir: string): OwnerFile | undefined {
  const owner = recoveryJson<OwnerFile>(path.join(runDir, "owner.json"));
  if (!owner || !Number.isSafeInteger(owner.pid) || owner.pid <= 0 || typeof owner.identity !== "string") return undefined;
  const pidFile = path.join(runDir, "hirdd.pid");
  const pid = recoveryBytes(pidFile)?.toString("ascii").trim();
  if (pid !== String(owner.pid) || inspectProcessPresence(owner.pid).state !== "alive") return undefined;
  try {
    return owner.identity === pidIdentity(pidFile) ? owner : undefined;
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return undefined;
    throw error;
  }
}

function previousSeal(owner: OwnerFile | undefined): SealProgress | undefined {
  const progress = owner?.sealing;
  if (!progress || !Number.isSafeInteger(progress.done) || !Number.isSafeInteger(progress.total) ||
      progress.total <= 0 || progress.done < 0 || progress.done > progress.total) return undefined;
  return progress;
}

function claimAddress(runDir: string, prefix = "hirdd"): string {
  const home = fs.realpathSync(path.dirname(runDir));
  const directory = fs.statSync(home, { bigint: true });
  const key = sha256Hex(`${directory.dev}/${directory.ino}`).slice(0, 32);
  if (process.platform === "linux") return `\0${prefix}-writer-${key}`;
  if (process.platform === "win32") return `${PIPE_PREFIX}${prefix}-writer-${key}`;
  return socketPathFor(home, {}).replace(/\.sock$/, ".lock");
}

/** Both brands must serialize access to the same migrated provider conversations. */
export async function claimYaacHome(home: string): Promise<() => Promise<void>> {
  if (!["linux", "win32"].includes(process.platform)) throw new Error("unsupported YAAC writer lock platform");
  const server = net.createServer(socket => socket.destroy());
  await bindPrivate(server, claimAddress(path.join(home, "run"), "yaacd"));
  return () => closeServer(server);
}

function closeServer(server: net.Server): Promise<void> {
  return new Promise((resolve) => server.close(() => resolve()));
}

/** Holds a kernel-owned address for the state's whole lifetime, with no traffic protocol. */
async function claimWriter(runDir: string, waitMs: number, onSealing?: (progress: SealProgress) => void, sealWaitMs = UPGRADE_SEAL_WAIT_MS,
  onWaitingForWriter?: () => void): Promise<net.Server> {
  const address = claimAddress(runDir);
  const file = !address.startsWith("\0") && process.platform !== "win32";
  const began = performance.now();
  let deadline = began + waitMs;
  let lastReport = -Infinity;
  if (file) ensurePrivateDir(path.dirname(address));
  for (;;) {
    const claim = net.createServer((connection) => connection.destroy());
    try {
      if (file) await removeStaleSocket(address);
      await bindPrivate(claim, address);
      return claim;
    } catch (error) {
      if (!(error instanceof AlreadyServing) && (error as NodeJS.ErrnoException).code !== "EADDRINUSE") throw error;
      const now = performance.now();
      const owner = waitMs > 0 ? previousOwner(runDir) : undefined;
      const sealing = previousSeal(owner);
      if (sealing) {
        const estimate = 12_000 + (sealing.total - sealing.done) * 60;
        deadline = Math.max(deadline, began + Math.min(sealWaitMs, estimate));
        if (now >= deadline) throw new SealBusy(sealingRefusal(sealing));
        if (now - lastReport >= 1000) {
          onSealing?.(sealing);
          lastReport = now;
        }
      } else {
        // The serving socket was closed, and the owner identity is still live. This
        // includes claim-aware builds that have not begun sealing their journals yet.
        if (owner) deadline = Math.max(deadline, began + sealWaitMs);
        if (now >= deadline) throw new WriterBusy(`hirdd still owns ${path.dirname(runDir)} and has not finished stopping`);
        if (owner && now - lastReport >= 1000) {
          onWaitingForWriter?.();
          lastReport = now;
        }
      }
      await new Promise((resolve) => setTimeout(resolve, 50));
    }
  }
}

async function withStartupLock<T>(runDir: string, fn: (recoveredRestoreLock: boolean) => Promise<T>, mode: "legacy" | "home" | "restore" = "legacy"): Promise<T> {
  const lock = path.join(runDir, "startup.lock");
  const deadline = Date.now() + 10000;
  let recoveredRestoreLock = false;
  for (;;) {
    try {
      // A file tags an offline fence atomically. Legacy writers still see EEXIST. The
      // next holder of our kernel claim knows the fence process no longer owns the home.
      if (mode === "restore") fs.closeSync(fs.openSync(lock, "wx", 0o600));
      else fs.mkdirSync(lock, { mode: 0o700 });
      break;
    } catch (e) {
      if ((e as NodeJS.ErrnoException).code !== "EEXIST") throw e;
      try {
        const info = fs.lstatSync(lock);
        if (info.isFile() && mode !== "legacy") {
          // Unlink cannot remove a directory newly acquired by a legacy writer.
          fs.unlinkSync(lock);
          recoveredRestoreLock = true;
          continue;
        }
        // A directory left by an earlier or legacy process that died during startup.
        if (Date.now() - info.mtimeMs > 15000) fs.rmSync(lock, { recursive: true, force: true });
      } catch (error) {
        const code = (error as NodeJS.ErrnoException).code;
        if (code !== "ENOENT" && code !== "EISDIR") throw error;
      }
      if (Date.now() > deadline) throw new Error(`could not take the start-up lock ${lock}`);
      await new Promise((r) => setTimeout(r, 50));
    }
  }
  try {
    return await fn(recoveredRestoreLock);
  } finally {
    if (mode === "restore") {
      try {
        fs.unlinkSync(lock);
      } catch (error) {
        const code = (error as NodeJS.ErrnoException).code;
        if (code !== "ENOENT" && code !== "EISDIR") throw error;
      }
    } else {
      fs.rmSync(lock, { recursive: true, force: true });
    }
  }
}

/** Serializes an offline state change against both current and pre-claim daemons. */
export async function withOfflineWriter<T>(socket: string, runDir: string, apply: (recoveredRestoreLock: boolean) => T | Promise<T>): Promise<T> {
  ensurePrivateDir(runDir);
  let claim: net.Server;
  try {
    claim = await claimWriter(runDir, 0);
  } catch (error) {
    if (!(error instanceof WriterBusy)) throw error;
    const pid = recoveryBytes(path.join(runDir, "hirdd.pid"))?.toString("ascii").trim();
    const owner = pid && /^\d+$/.test(pid) ? `hirdd PID ${pid}` : "a daemon taking the writer claim";
    throw new WriterBusy(`${owner} still owns ${path.dirname(runDir)}; stop it before fencing restored state`);
  }
  try {
    return await withStartupLock(runDir, async (recovered) => {
      await waitForLegacyWriter(runDir, Date.now());
      if (await isServing(socket)) throw new AlreadyServing(`a hirdd is serving on ${socket}; stop it before fencing restored state`);
      return apply(recovered);
    }, "restore");
  } finally {
    await closeServer(claim);
  }
}

/**
 * Binds the socket exclusively: under the start-up lock, a live socket means another daemon
 * serves (AlreadyServing); a dead one is a leftover and is replaced.
 */
export async function listenExclusive(
  socket: string, runDir: string, onConnection: (s: net.Socket) => void, waitMs = PREVIOUS_EXIT_WAIT_MS,
  onSealing?: (progress: SealProgress) => void, sealWaitMs = UPGRADE_SEAL_WAIT_MS,
  onWaitingForWriter?: () => void,
): Promise<{ server: net.Server; release: () => Promise<void>; reportSealing: (progress: SealProgress) => void; recoveredRestoreLock: boolean }> {
  const windows = process.platform === "win32";
  ensurePrivateDir(path.dirname(runDir));
  ensurePrivateDir(runDir);
  if (!windows) ensurePrivateDir(path.dirname(socket));
  if (await isServing(socket)) throw new AlreadyServing(`a hirdd is already serving on ${socket}`);
  // The kernel claim serializes current builds during the wait. Do not hold the legacy
  // startup lock across a multi-second seal, which can outlive its stale-lock threshold.
  const began = Date.now();
  const claim = await claimWriter(runDir, waitMs, onSealing, sealWaitMs, onWaitingForWriter);
  try {
    // Pre-claim builds can take just as long to close their journals but cannot report
    // progress. Wait for the known PID before acquiring the legacy startup lock, whose
    // stale threshold is shorter than this wait.
    if (waitMs > 0) {
      await waitForLegacyWriter(runDir, began + Math.max(waitMs, sealWaitMs), onWaitingForWriter);
    }
    return await withStartupLock(runDir, async (recoveredRestoreLock) => {
      if (await isServing(socket)) throw new AlreadyServing(`a hirdd is already serving on ${socket}`);
      // An old build could have started between the wait and taking the lock.
      await waitForLegacyWriter(runDir, Date.now());
      if (!windows) await removeStaleSocket(socket);
      const key = windows ? pipeKey(socket, true) : undefined;
      const server = key
        ? tls.createServer({ ...PSK_TLS, handshakeTimeout: 1000, pskCallback: (_socket, identity) => identity === PSK_ID ? key : null }, onConnection)
        : net.createServer({ allowHalfOpen: false }, onConnection);
      await bindPrivate(server, socket);
      try {
        if (!windows) fs.chmodSync(socket, 0o600);
        const reportSealing = publishOwner(runDir);
        return { server, release: () => closeServer(claim), reportSealing, recoveredRestoreLock };
      } catch (error) {
        server.close();
        throw error;
      }
    }, "home");
  } catch (error) {
    await closeServer(claim);
    throw error;
  }
}

async function bindPrivate(server: net.Server, address: string): Promise<void> {
  await new Promise<void>((resolve, reject) => {
    server.once("error", reject);
    const old = process.umask(0o177);
    try {
      server.listen(address, () => {
        server.removeListener("error", reject);
        resolve();
      });
    } finally {
      process.umask(old);
    }
  });
}

/** Bind the fixed channel endpoint without touching one that is owned by a running server. */
export async function listenChannels(endpoint: string, onConnection: (s: net.Socket) => void): Promise<net.Server> {
  const listen = async () => {
    const server = net.createServer({ allowHalfOpen: false }, onConnection);
    await bindPrivate(server, endpoint);
    return server;
  };

  // libuv binds named pipes with FILE_FLAG_FIRST_PIPE_INSTANCE. Windows refuses
  // the bind when another server already owns the name, including in another home.
  if (process.platform === "win32") return listen();
  if (Buffer.byteLength(endpoint) > MAX_SOCKET_PATH) throw new Error("channel socket path is too long");
  const runDir = path.dirname(endpoint);
  ensurePrivateDir(path.dirname(runDir));
  ensurePrivateDir(runDir);
  return withStartupLock(runDir, async () => {
    await removeStaleSocket(endpoint);
    return listen();
  });
}

async function removeStaleSocket(endpoint: string): Promise<void> {
  const stale = fs.lstatSync(endpoint, { throwIfNoEntry: false });
  if (!stale) return;
  if (!stale.isSocket()) throw new Error(`the socket path ${endpoint} is occupied by another file`);
  // Only a positive refusal lets us remove a Unix socket left behind by a crashed daemon.
  const code = await new Promise<string | undefined>((resolve) => {
    const probe = net.connect(endpoint);
    const timer = setTimeout(() => {
      probe.destroy();
      resolve("ETIMEDOUT");
    }, 1000);
    probe.once("connect", () => {
      clearTimeout(timer);
      probe.destroy();
      resolve(undefined);
    });
    probe.once("error", (error: NodeJS.ErrnoException) => {
      clearTimeout(timer);
      resolve(error.code);
    });
  });
  if (code !== "ECONNREFUSED" && code !== "ENOENT") throw new AlreadyServing(`the socket ${endpoint} is already in use`);
  const current = fs.lstatSync(endpoint, { throwIfNoEntry: false });
  if (current && (current.dev !== stale.dev || current.ino !== stale.ino)) {
    throw new AlreadyServing(`the socket ${endpoint} changed during startup`);
  }
  if (current) fs.unlinkSync(endpoint);
}
