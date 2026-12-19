import { importArchive, assertImported, claimPredecessor } from "./yaac-import.js";
import { monitorLoad } from "../util/load.js";
import { entraSupport } from "./entra-windows.js";
import { terminalUnavailableReason } from "./terminals.js";
// `hirdd serve`: the persistent per-user daemon (docs/02-architecture.md#daemon-lifecycle).
//
// It keeps running turns going and journaling while no host is attached, and exits by itself
// only when idle — no client attached, no turn running, no request pending — for the idle
// period, or when asked to hand over (`daemon/handover`).

import * as fs from "node:fs";
import * as net from "node:net";
import * as os from "node:os";
import * as path from "node:path";
import type { Duplex } from "node:stream";
import type { DaemonBusy, HandoverState, HandoverWhen, TargetFacts } from "../protocol/generated/types.js";
import { ServerConnection, type FrozenCoreHost } from "../protocol/connection.js";
import type { ProviderFactory } from "../providers/types.js";
import { fakeProviderFactory } from "../providers/fake/index.js";
import { codexProviderFactory } from "../providers/codex/index.js";
import { claudeProviderFactory } from "../providers/claude/index.js";
import { agyProviderFactory } from "../providers/agy/index.js";
import { ensureDir, syncDirectory, writeAtomic, writeJsonAtomic } from "../util/fsx.js";
import { natural, recoveryBytes, RecoveryError, recoveryJson, recoveryObject } from "../util/recovery.js";
import { Persistence } from "../util/persist.js";
import { Core } from "./core.js";
import { ProjectIconGeneration } from "./project-icon-generation.js";
import { ClientSession, DEFAULT_CLIENT_OPTIONS, type ClientOptions, type MethodHandler } from "./client.js";
import { DEFAULT_JOURNAL_OPTIONS, type JournalOptions } from "./journal.js";
import { channelPathFor, listenChannels, listenExclusive, removePipeKey, sniffConnection, socketPathFor, withOfflineWriter, type SealProgress } from "./server.js";
import { Mesh, type MeshOptions } from "../mesh/mesh.js";
import { readFormatOne } from "../mesh/store.js";
import { backupLegacyMesh, FORMAT_ONE_BACKUPS, type MeshMigration } from "../mesh/backup.js";
import { TransactionalMeshStore } from "../mesh/transaction-store.js";
import { MeshTransactions } from "../mesh/transactions.js";
import { prepareLegacyRollback, type LegacyRollback } from "../mesh/rollback.js";
import { serveBridge } from "../mesh/mcp.js";
import { Forge, type ForgeOptions } from "../forge/forge.js";
import { PrTools } from "../forge/pr-tools.js";
import { Skills } from "./skills.js";
import { RateLimits } from "./ratelimits.js";
import { HubHost, type HubHostOptions } from "./hub-host.js";
import { ResourceCoordinator } from "./resource-coordinator.js";
import { Schedules, type ScheduleClock } from "./schedules.js";
import { Dashboards } from "./dashboards.js";
import { TailnetService, defaultServiceDeps, type ServiceDeps } from "../tailnet/service.js";
import { defaultSshKeyDeps, removeSshKey, type SshKeyDeps } from "../tailnet/ssh-key.js";
import { defaultProbeDeps, probe, type ProbeDeps } from "../tailnet/probe.js";
import { METHODS } from "../protocol/generated/constants.js";
import { RpcError } from "../protocol/rpc.js";

/** The on-disk state format. Separate from the protocol version and the build. */
export const STATE_FORMAT = 2;
const LEGACY_STATE_FORMAT = 1;

export const DEFAULT_IDLE_TIMEOUT_MS = 10 * 60 * 1000;
/**
 * How long a connection that has not finished `initialize` may hold off an idle exit. A host
 * initializes at once; a connection that never does (a liveness probe, a stuck client) is not
 * a host, and must not keep the daemon up or restart its idle period.
 */
export const HANDSHAKE_GRACE_MS = 10_000;

export interface DaemonConfig {
  home: string;
  build: string;
  env?: NodeJS.ProcessEnv;
  idleTimeoutMs?: number;
  /** Override the socket (default: `socketPathFor(home)`). */
  socketPath?: string;
  /** Provider kinds besides the built-in fake. */
  factories?: ProviderFactory[];
  /** How often a running turn's items refresh its last activity; tests shorten it. */
  activityTouchMs?: number;
  coalesceMs?: number;
  coalesceBytes?: number;
  /** The in-use re-check period (P386); tests shorten it. */
  controlRefreshMs?: number;
  /** How long "Interrupt and take over" waits for the holder (P387); tests shorten it. */
  takeOverWaitMs?: number;
  journal?: Partial<JournalOptions>;
  /** Journals on demand (lazy-journals): unload an idle journal's records after this long; 0 never. */
  journalIdleMs?: number;
  /** Idle journals kept in memory beyond that, most recently used first. */
  journalResidentMax?: number;
  client?: Partial<ClientOptions>;
  tempDir?: string;
  /** Called once the daemon has stopped. The CLI exits the process here. */
  onExit?: (reason: string) => void;
  onStartupSealing?: (progress: SealProgress) => void;
  onStartupWaitingForWriter?: () => void;
  /** Tests may shorten the kernel-claim and inherited-seal waits. */
  writerWaitMs?: number;
  sealWaitMs?: number;
  /** Do not listen on a socket (in-process tests attach streams directly). */
  noSocket?: boolean;
  /** In-process tests may opt into the bundled search processes. */
  searchBundle?: string | false;
  /** The agent mesh's options (tests shorten its waits). */
  mesh?: Partial<Omit<MeshOptions, "log" | "socketPath" | "home" | "env">>;
  /** The forge's runners (tests stand in a fake `gh` / `az`). */
  forge?: Partial<Pick<ForgeOptions, "runner" | "http" | "now" | "minAskMs" | "debounceMs">>;
  hubHost?: HubHostOptions;
  /** tailnet/enroll and tailnet/release: tests inject the runners and a temporary home. */
  tailnet?: Partial<ServiceDeps>;
  /** sshKey/remove: tests point it at a temporary `authorized_keys`. */
  sshKeys?: Partial<SshKeyDeps>;
  /** Tests: what `tailnet/probe` reads. */
  tailnetProbe?: Partial<ProbeDeps>;
  /** Schedules (P627): tests inject the clock. */
  schedules?: { clock?: ScheduleClock };
}

interface StateFile {
  stateFormat: number;
  clean: boolean;
  meshMigration?: MeshMigration;
  legacyCheckpoint?: true;
  legacyJournalGap?: true;
  legacyPendingWork?: true;
  journalSeal?: 1;
  indexCheckpoint?: unknown;
  restoreFence?: RestoreFence;
  restoreLockRecoveredAt?: string;
}

interface RestoreFence {
  requestedAt: string;
  appliedAt?: string;
}

function validMeshMigration(record: unknown): record is MeshMigration {
  return recoveryObject(record)
    && typeof record.migratedAt === "string" && Number.isFinite(Date.parse(record.migratedAt))
    && natural(record.previousMessages)
    && typeof record.backup === "string" && record.backup.startsWith(`${FORMAT_ONE_BACKUPS}/`)
    && /^backup-[A-Za-z0-9_-]{16}$/.test(record.backup.slice(FORMAT_ONE_BACKUPS.length + 1));
}

function readStopState(file: string): StateFile | undefined {
  const state = recoveryJson<StateFile>(file);
  if (state !== undefined && (!recoveryObject(state) || !natural(state.stateFormat) || typeof state.clean !== "boolean"
    || (state.stateFormat === STATE_FORMAT && !validMeshMigration(state.meshMigration))
    || (state.legacyCheckpoint !== undefined && state.legacyCheckpoint !== true)
    || (state.legacyJournalGap !== undefined && state.legacyJournalGap !== true)
    || (state.legacyPendingWork !== undefined && state.legacyPendingWork !== true)
    || (state.journalSeal !== undefined && state.journalSeal !== 1)
    || (state.restoreLockRecoveredAt !== undefined && (typeof state.restoreLockRecoveredAt !== "string" || !Number.isFinite(Date.parse(state.restoreLockRecoveredAt))))
    || (state.restoreFence !== undefined && (!recoveryObject(state.restoreFence)
      || typeof state.restoreFence.requestedAt !== "string" || !Number.isFinite(Date.parse(state.restoreFence.requestedAt))
      || (state.restoreFence.appliedAt === undefined ? state.clean : typeof state.restoreFence.appliedAt !== "string" || !Number.isFinite(Date.parse(state.restoreFence.appliedAt))))))) {
    throw new RecoveryError(file, "invalid stop marker");
  }
  return state;
}

function startupErrorPath(home: string): string {
  return path.join(home, "run", "startup-error.txt");
}

export function readStartupError(home: string): string | undefined {
  return recoveryBytes(startupErrorPath(home))?.toString("utf8").trim();
}

export { defaultHome } from "../util/home.js";

export async function importYaac(home: string, source: string): Promise<void> {
  const state = readStopState(path.join(source, "state.json"));
  if (state?.stateFormat !== STATE_FORMAT || !state.clean || state.journalSeal !== 1)
    throw new Error("YAAC export needs a clean format-2 journal seal");
  ensureDir(home);
  const rel = path.relative(fs.realpathSync(source), fs.realpathSync(home));
  if (!(rel === ".." || rel.startsWith(`..${path.sep}`) || path.isAbsolute(rel))) throw new Error("import destination overlaps archive");
  await withOfflineWriter(socketPathFor(home), path.join(home, "run"), () => importArchive(home, source));
}

/** Publish a required epoch reset without opening any provider, journal or mailbox. */
export function fenceRestoredHome(home: string, env: NodeJS.ProcessEnv = process.env): Promise<string> {
  const file = path.join(home, "state.json");
  if (!fs.statSync(home, { throwIfNoEntry: false })?.isDirectory()) throw new Error(`no restored state directory at ${home}`);
  return withOfflineWriter(socketPathFor(home, env), path.join(home, "run"), (recoveredRestoreLock) => {
    const state = readStopState(file);
    if (!state) throw new RecoveryError(file, "restore fencing requires an existing stop marker");
    if (state.stateFormat > STATE_FORMAT) throw new Error(`state format ${state.stateFormat} requires a newer hirdd`);
    const pending = state.restoreFence && !state.restoreFence.appliedAt;
    if (!pending || recoveredRestoreLock) {
      const now = new Date().toISOString();
      const restoreFence = pending ? state.restoreFence : { requestedAt: now };
      const restoreLockRecoveredAt = recoveredRestoreLock ? now : state.restoreLockRecoveredAt;
      writeJsonAtomic(file, {
        stateFormat: state.stateFormat, clean: false, meshMigration: state.meshMigration, restoreFence, restoreLockRecoveredAt,
      } satisfies StateFile);
    }
    syncDirectory(home);
    return `restore fence pending for ${home}; start this build to replace the restored journal epochs`;
  });
}

interface LegacyRollbackReceipt extends LegacyRollback {
  preparedAt: string;
  preservedHome: string;
}

function rollbackCoversRelays(receipt: LegacyRollbackReceipt): boolean {
  return natural(receipt.deduplicated) && natural(receipt.sourceRows) && natural(receipt.receiptsOwed) && natural(receipt.pendingReports);
}

const obsoleteRollback = "restore the preserved format-2 home and prepare the rollback again to protect cross-target deliveries";

function describeLegacyRollback(receipt: LegacyRollbackReceipt, pending: boolean): string {
  const { preparedAt, messageCount, settled, quarantined, deduplicated, sourceRows, receiptsOwed, pendingReports, outputs } = receipt;
  const inherited = receipt.inheritedShortOutputs ?? 0;
  const partial = inherited ? ` Inherited short tool output aliases preserved byte for byte (${inherited}).` : "";
  const fence = pending ? "Restore fence pending. Start and stop the format-1-compatible intermediate build before connecting the hub."
    : "Restore fence applied. Verify the intermediate build's clean stop before connecting the hub.";
  return `mesh rollback prepared at ${preparedAt}: ${messageCount} legacy messages, ${settled} terminal dispositions restored, ${quarantined} quarantined, ${outputs} tool bodies published.${partial} ${deduplicated} incoming IDs retained for deduplication and ${receiptsOwed} pending receipt obligations carried forward. ${sourceRows} source IDs retained for future receipts and ${pendingReports} passive reports still awaiting a relay ACK. ${fence}`;
}

function rollbackReceiptPath(home: string): string {
  return path.join(home, "mesh-format1-rollback.json");
}

/** Select the legacy image only after reconciling its mail and publishing full tool bodies. */
export async function restoreFormatOne(home: string, preserved: string, env: NodeJS.ProcessEnv = process.env): Promise<string> {
  home = fs.realpathSync(home);
  preserved = fs.realpathSync(preserved);
  const outside = (root: string, other: string) => {
    const relative = path.relative(root, other);
    return relative === ".." || relative.startsWith(`..${path.sep}`) || path.isAbsolute(relative);
  };
  if (!outside(home, preserved) || !outside(preserved, home)) throw new Error("preserve the stopped format-2 home in a separate directory first");

  return withOfflineWriter(socketPathFor(home, env), path.join(home, "run"), async (recoveredRestoreLock) => {
    const stateFile = path.join(home, "state.json");
    const state = readStopState(stateFile);
    if (state?.stateFormat === LEGACY_STATE_FORMAT && state.restoreFence) {
      const receipt = recoveryJson<LegacyRollbackReceipt>(rollbackReceiptPath(home));
      if (receipt?.preparedAt === state.restoreFence.requestedAt && receipt.preservedHome === preserved) {
        if (!rollbackCoversRelays(receipt)) throw new Error(`mesh rollback: ${obsoleteRollback}`);
        return describeLegacyRollback(receipt, !state.restoreFence.appliedAt);
      }
    }
    if (state?.stateFormat !== STATE_FORMAT || !state.clean || state.journalSeal !== 1 || !state.meshMigration) {
      throw new Error("mesh rollback requires a verified clean stop of the format-2 daemon");
    }
    if (state.legacyJournalGap || state.legacyPendingWork) {
      throw new Error("mesh rollback cannot certify the legacy reader while a replay gap or pending recovery ledger remains");
    }
    const preservedSocket = socketPathFor(preserved, { ...env, HIRD_SOCKET: undefined });
    return withOfflineWriter(preservedSocket, path.join(preserved, "run"), async () => {
      const saved = recoveryBytes(path.join(preserved, "state.json"));
      if (!saved?.equals(recoveryBytes(stateFile)!)) throw new Error("the preserved home's marker differs from the stopped format-2 home");
      const owner = new Persistence((message) => process.stderr.write(`hirdd restore: ${message}\n`));
      try {
        const stats = await prepareLegacyRollback(home, preserved, state.meshMigration!, owner);
        const preparedAt = new Date().toISOString();
        const receipt: LegacyRollbackReceipt = { ...stats, preparedAt, preservedHome: preserved };
        await owner.replace(rollbackReceiptPath(home), "legacy rollback receipt", JSON.stringify(receipt));
        await owner.close({
          file: stateFile,
          contents: (sealed) => {
            if (!sealed) throw new Error("mesh rollback could not certify the completed export");
            return JSON.stringify({
              stateFormat: LEGACY_STATE_FORMAT, clean: false, restoreFence: { requestedAt: preparedAt },
              ...(recoveredRestoreLock ? { restoreLockRecoveredAt: preparedAt } : {}),
            } satisfies StateFile);
          },
        });
        return describeLegacyRollback(receipt, true);
      } finally {
        await owner.close();
      }
    });
  });
}

/** Offline load inspection uses the current durable marker, never a status from the report. */
export function readLoadReport(home: string): string {
  let sample = "";
  try {
    sample = fs.readFileSync(path.join(home, "logs", "hirdd-load.txt"), "utf8")
      .split("\n").filter((line) => !line.startsWith("mesh downgrade:")).join("\n");
  } catch {
    // The marker can be inspected even if diagnostics could not be written.
  }
  let stoppedSafely = false;
  let obsoleteExport = false;
  let formatTwoClean = false;
  let legacyJournalGap = false;
  let legacyPendingWork = false;
  let restore = "";
  let meshMigration: MeshMigration | undefined;
  let error: string | undefined;
  try {
    error = readStartupError(home);
    const state = readStopState(path.join(home, "state.json"));
    meshMigration = state?.meshMigration;
    if (state?.restoreFence) {
      const { requestedAt, appliedAt } = state.restoreFence;
      restore = appliedAt ? `restore fence: applied at ${appliedAt}\n` : `restore fence: pending since ${requestedAt}\n`;
      if (state.stateFormat === LEGACY_STATE_FORMAT) {
        const prepared = recoveryJson<LegacyRollbackReceipt>(rollbackReceiptPath(home));
        if (prepared?.preparedAt === requestedAt) {
          obsoleteExport = !rollbackCoversRelays(prepared);
          if (!obsoleteExport) {
            restore += `mesh rollback: ${prepared.quarantined} quarantined, ${prepared.outputs} tool bodies published, ${prepared.deduplicated} incoming IDs retained, ${prepared.sourceRows} source IDs retained, ${prepared.receiptsOwed} pending receipt obligations carried forward, ${prepared.pendingReports} passive reports awaiting a relay ACK. Preserved home ${prepared.preservedHome}\n`;
            if (prepared.inheritedShortOutputs) restore += `mesh rollback: inherited short tool output aliases preserved byte for byte (${prepared.inheritedShortOutputs})\n`;
          }
        }
      }
    }
    const restoreLock = fs.lstatSync(path.join(home, "run", "startup.lock"), { throwIfNoEntry: false })?.isFile();
    if (restoreLock) restore += "restore lock: pending verification of the exclusive writer claim\n";
    else if (state?.restoreLockRecoveredAt) restore += `restore lock: cleared after an interrupted offline fence at ${state.restoreLockRecoveredAt}\n`;
    const stopped = state?.clean === true && error === undefined && !restoreLock
      && !recoveryBytes(path.join(home, "run", "hirdd.pid"));
    formatTwoClean = stopped && state?.stateFormat === STATE_FORMAT;
    stoppedSafely = stopped && state?.stateFormat === LEGACY_STATE_FORMAT
      && state.legacyCheckpoint === true && state.journalSeal === 1;
    legacyJournalGap = stopped && state?.legacyJournalGap === true;
    legacyPendingWork = stopped && state?.legacyPendingWork === true;
  } catch (cause) {
    error ??= (cause as Error).message;
  }
  const downgrade = meshMigration
    ? `mesh downgrade: format 2 since ${meshMigration.migratedAt}; verified format-1 copy at ${path.join(home, meshMigration.backup)}`
    : obsoleteExport
    ? `mesh downgrade: ${obsoleteRollback}`
    : stoppedSafely
    ? "mesh downgrade: clean stop verified; the legacy pair and retention state are saved"
    : legacyPendingWork
      ? "mesh downgrade: repair the pending-work recovery segments before starting an older daemon"
      : legacyJournalGap
        ? "mesh downgrade: the legacy reader cannot safely replay a retained journal gap"
        : "mesh downgrade: requires a verified clean stop of this build before starting an older daemon";
  const seal = meshMigration ? `daemon stop seal: ${formatTwoClean ? "verified" : "unverified"}\n` : "";
  const ledger = meshMigration && legacyPendingWork ? "pending work: repair the pending-work recovery segments\n" : "";
  return `${downgrade}\n${seal}${ledger}${restore}${error === undefined ? "" : `startup error: ${error}\n`}${sample}`;
}

export function targetFacts(): TargetFacts {
  const platform = process.platform === "darwin" ? "macos" : process.platform === "win32" ? "windows" : process.platform;
  let machine: string = process.arch;
  try {
    machine = os.machine();
  } catch {
    /* older runtimes */
  }
  return { os: platform, arch: machine, hostname: os.hostname(), user: os.userInfo().username, home: os.homedir() };
}

export class Daemon implements FrozenCoreHost {
  readonly core: Core;
  /** The agent mesh (WP7). */
  readonly mesh: Mesh;
  readonly projectIconGeneration: ProjectIconGeneration;
  /** Pull requests (D119–D121). */
  readonly forge: Forge;
  readonly rateLimits: RateLimits;
  /** Schedules (P627): saved prompts that start threads by themselves. */
  readonly schedules: Schedules;
  readonly dashboards: Dashboards;
  readonly socketPath: string;
  /** Extra request handlers by method name (for later packages, e.g. the mesh). */
  readonly extraMethods = new Map<string, MethodHandler>();
  private server: net.Server | null = null;
  private hadMigrationHost = false;
  private releaseWriter?: () => Promise<void>;
  private channelServer: net.Server | null = null;
  /** The socket file this daemon bound (device and inode), to remove only that one on stop. */
  private socketId: { dev: number; ino: number } | null = null;
  private connections = new Set<ServerConnection>();
  private disconnecting = new Set<Promise<void>>();
  private released = false;
  private localLinks = new Set<net.Socket>();
  /** The connections that finished `initialize`: the hosts, which alone hold off an idle exit. */
  private hosts = new Set<ServerConnection>();
  /** When each connection was accepted (for the handshake grace). */
  private handshakes = new Map<Duplex, number>();
  private inHandshakeGrace = false;
  private connectionCount = 0;
  private idleTimer: NodeJS.Timeout | null = null;
  private handoverPending = false;
  private stopping: Promise<void> | null = null;
  private readonly logFile: string;
  private readonly startedAt = Date.now();
  private readonly load: ReturnType<typeof monitorLoad>;
  private readonly resourceCoordinator?: ResourceCoordinator;
  private loadDumpPending: Promise<void> | undefined;
  private readonly clientOptions: ClientOptions;
  private readonly hubHost?: HubHost;
  private readonly tailnet?: TailnetService;
  private reportSealing?: (progress: SealProgress) => void;
  private restoreFence?: RestoreFence;
  private restoreLockRecoveredAt?: string;
  private meshMigration!: MeshMigration;
  private markReady!: () => void;
  /** Resolves once state is loaded and providers are probed; connections wait for it. */
  readonly ready = new Promise<void>((resolve) => {
    this.markReady = resolve;
  });

  private constructor(
    readonly config: DaemonConfig & { env: NodeJS.ProcessEnv; idleTimeoutMs: number },
    cleanStart: boolean,
    trustPreviousSeal: boolean,
    indexCheckpoint: unknown,
    meshStore: TransactionalMeshStore,
    private readonly persistence: Persistence,
  ) {
    ensureDir(config.home);
    ensureDir(path.join(config.home, "logs"));
    this.logFile = path.join(config.home, "logs", "hirdd.log");
    this.socketPath = config.socketPath ?? socketPathFor(config.home, config.env);
    this.clientOptions = { ...DEFAULT_CLIENT_OPTIONS, ...config.client };
    this.core = new Core({
      persistence,
      home: config.home,
      env: config.env,
      factories: [fakeProviderFactory, codexProviderFactory, claudeProviderFactory, agyProviderFactory, ...(config.factories ?? [])],
      log: (l) => this.log(l),
      coalesceMs: config.coalesceMs ?? 25,
      coalesceBytes: config.coalesceBytes ?? 8 * 1024,
      ...(config.activityTouchMs !== undefined ? { activityTouchMs: config.activityTouchMs } : {}),
      journal: {
        ...DEFAULT_JOURNAL_OPTIONS, log: (l) => this.log(l), ...config.journal, persistence,
        // Windows does not expose directory fsync through Node. Fence the journal epoch
        // whenever the durability of the previous process's published names cannot be proved.
        ...(!cleanStart ? { uncleanStartAt: this.startedAt } : {}),
        fenceEpochOnOpen: process.platform === "win32",
        deferCleanWriters: true,
        trustPreviousSeal,
        owner: persistence,
      },
      cleanStart,
      indexCheckpoint,
      ...(config.journalIdleMs !== undefined ? { journalIdleMs: config.journalIdleMs } : {}),
      ...(config.journalResidentMax !== undefined ? { journalResidentMax: config.journalResidentMax } : {}),
      ...(config.tempDir ? { tempDir: config.tempDir } : {}),
      ...(config.controlRefreshMs !== undefined ? { controlRefreshMs: config.controlRefreshMs } : {}),
      ...(config.takeOverWaitMs !== undefined ? { takeOverWaitMs: config.takeOverWaitMs } : {}),
    });
    const hubHostPlatform = config.hubHost?.platformForTests ?? process.platform;
    if (hubHostPlatform === "linux" || hubHostPlatform === "win32") {
      this.hubHost = new HubHost(config.env, () => this.core.uploads.allocateStream(), (l) => this.log(l), config.hubHost);
    }
    const tailnetPlatform = config.tailnet?.platform ?? process.platform;
    if (tailnetPlatform === "linux" || tailnetPlatform === "win32" || tailnetPlatform === "darwin") {
      // The tailnet transport's user service (docs/03-protocol.md#tailnet-enrolment).
      const tailnet = new TailnetService({
        ...defaultServiceDeps(config.home, config.env, config.build, process.argv[1] ?? "", (l) => this.log(l)),
        ...config.tailnet,
      });
      this.tailnet = tailnet;
      const gate = (client: { view: { features: { allows(c: "tailnetEnroll"): boolean } } }) => {
        if (!client.view.features.allows("tailnetEnroll")) throw new RpcError("capability_missing", "tailnet enrolment was not negotiated");
      };
      this.extraMethods.set(METHODS.TAILNET_ENROLL, (client, p) => {
        gate(client);
        return this.core.ops.run(METHODS.TAILNET_ENROLL, p.opId, () => tailnet.enroll(p.hub as never));
      });
      this.extraMethods.set(METHODS.TAILNET_RELEASE, (client, p) => {
        gate(client);
        return this.core.ops.run(METHODS.TAILNET_RELEASE, p.opId, () => tailnet.release(p.node));
      });
      // HIRD's own SSH key, removed over the live connection once a switch to Tailscale answers.
      const sshKeys: SshKeyDeps = { ...defaultSshKeyDeps(config.home), ...config.sshKeys };
      this.extraMethods.set(METHODS.SSH_KEY_REMOVE, (client, p) => {
        if (!client.view.features.allows("sshKeyRemove")) throw new RpcError("capability_missing", "sshKey/remove was not negotiated");
        return this.core.ops.run(METHODS.SSH_KEY_REMOVE, p.opId, async () => removeSshKey(sshKeys, typeof p.key === "string" ? p.key : "", typeof p.id === "string" ? p.id : ""));
      });
      // The read-only check of Move to Tailscale: writes nothing (owner decision 11).
      const probeDeps: ProbeDeps = {
        ...defaultProbeDeps({
          home: tailnet.d.home, env: tailnet.d.env, platform: tailnet.d.platform, inWsl: tailnet.d.inWsl, user: tailnet.d.user,
          tailscale: tailnet.d.tailscale, run: tailnet.d.run, listening: () => tailnet.listeningNow(),
        }),
        ...config.tailnetProbe,
      };
      this.extraMethods.set(METHODS.TAILNET_PROBE, (client, p) => {
        if (!client.view.features.allows("tailnetProbe")) throw new RpcError("capability_missing", "tailnet/probe was not negotiated");
        return probe(probeDeps, p as never);
      });
      // A service definition left pointing at a removed runtime or build is mended; a running
      // listener is never restarted.
      void tailnet.repair().catch((e) => this.log(`tailnet: ${(e as Error).message}`));
    }
    this.projectIconGeneration = new ProjectIconGeneration(config.home, this.core, persistence);
    for (const [method, handler] of this.projectIconGeneration.methods()) this.extraMethods.set(method, handler);
    // The agent mesh (WP7): its tools, mailbox, and the daemon side of the hub's relay.
    this.mesh = new Mesh(this.core, { ...config.mesh, log: (l) => this.log(l), socketPath: this.socketPath, home: config.home, env: config.env }, meshStore);
    if (config.env.HIRD_FAKE_PROVIDER !== "1" && process.platform === "linux") {
      const file = path.join(config.home, "resource-incident.json");
      this.resourceCoordinator = new ResourceCoordinator({
        file,
        save: data => persistence.replace(file, "resource incident", data),
        setIncident: id => this.mesh.setResourceIncident(id),
        prepare: (id, resources, sample) => this.mesh.prepareResourceCoordinator(id, resources, sample),
        notify: (id, resources) => this.mesh.notifyResourcePressure(id, resources),
        observeLoad: () => this.mesh.observeProcessLoad(),
        resetLoad: () => this.mesh.resetProcessLoad(),
        log: line => this.log(line),
      });
    }
    for (const [method, handler] of this.mesh.methods()) this.extraMethods.set(method, handler);
    // Pull requests (D119–D121): the forge methods and the agents' PR tools.
    this.forge = new Forge(this.core, { home: config.home, env: config.env, targetName: () => this.mesh.selfName(), log: (l) => this.log(l), ...config.forge });
    for (const [method, handler] of this.forge.methods()) this.extraMethods.set(method, handler);
    this.mesh.cloneHost = this.forge.meshClones;
    this.mesh.prTools = new PrTools(this.forge);
    // Rate limits (D161): each instance's account and usage windows.
    this.rateLimits = new RateLimits(this.core.registry, { broadcast: (m, p) => this.core.broadcast(m, p), log: (l) => this.log(l) });
    for (const [method, handler] of this.rateLimits.methods()) this.extraMethods.set(method, handler);
    // Skills: what an instance offers for a folder.
    for (const [method, handler] of new Skills(this.core.registry).methods()) this.extraMethods.set(method, handler);
    this.schedules = new Schedules(this.core, config.home, (l) => this.log(l), config.schedules?.clock);
    for (const [method, handler] of this.schedules.methods()) this.extraMethods.set(method, handler);
    // An agent's schedule proposal (P627): raised by the mesh's tool, answered only by a client.
    this.mesh.schedules = this.schedules;
    this.schedules.notice = (threadId, text) => this.mesh.hirdNotice(threadId, text);
    this.schedules.forge = this.forge;
    this.core.scheduleProposalAnswerer = (rt, rec, response, client) => this.schedules.answerProposal(rt, rec, response, client);
    // Dashboards (docs/19-dashboards.md): the dashboard/* methods, the dashboard_* tools.
    this.dashboards = new Dashboards(this.core, config.home, (l) => this.log(l));
    for (const [method, handler] of this.dashboards.methods()) this.extraMethods.set(method, handler);
    this.dashboards.mesh = this.mesh.dashboardSide();
    this.mesh.dashboards = this.dashboards;
    this.core.dashboards = this.dashboards;
    this.load = monitorLoad((line) => this.log(line), (lines) => { void this.dumpLoad(lines); });
  }

  /** Starts a daemon: state, providers, the thread index, and (unless `noSocket`) the socket. */
  static async start(input: DaemonConfig): Promise<Daemon> {
    const config = { ...input, env: input.env ?? process.env, idleTimeoutMs: input.idleTimeoutMs ?? DEFAULT_IDLE_TIMEOUT_MS };
    ensureDir(config.home);
    fs.chmodSync(config.home, 0o700);
    const stateFile = path.join(config.home, "state.json");
    const runDir = path.join(config.home, "run");
    const socket = config.socketPath ?? socketPathFor(config.home, config.env);
    let daemon: Daemon | undefined;
    let meshStore: TransactionalMeshStore | undefined;
    // Bind IPC before constructing the thread index or writing any shared daemon state.
    const waiting = new Set<net.Socket>();
    const accept = (serving: Daemon, socket: net.Socket) => {
      serving.trackLocalLink(socket);
      void serving.ready.then(async () => {
        serving.handshakes.set(socket, Date.now());
        const kind = await sniffConnection(socket);
        if (kind !== "host" || serving.isStopping) serving.endHandshake(socket);
        if (serving.isStopping || !kind) {
          socket.destroy();
          return;
        }
        if (kind === "bridge") serveBridge(socket, (ticket, call) => serving.mesh.callWithTicket(ticket, call), (l) => serving.log(l));
        else {
          serving.localLinks.delete(socket);
          serving.attach(socket);
        }
        socket.resume();
      });
    };
    assertImported(config.home);
    const listener = config.noSocket ? null : await listenExclusive(socket, runDir, (socket) => {
      if (daemon) accept(daemon, socket);
      else {
        waiting.add(socket);
        socket.on("error", () => {});
        socket.once("close", () => waiting.delete(socket));
      }
    }, config.writerWaitMs, config.onStartupSealing, config.sealWaitMs, config.onStartupWaitingForWriter);
    const server = listener?.server ?? null;
    const persistence = new Persistence((line) => daemon?.log(line));
    let releasePredecessor: (() => Promise<void>) | undefined;
    try {
      assertImported(config.home);
      releasePredecessor = await claimPredecessor(config.home);
      const state = readStopState(stateFile);
      if (state && state.stateFormat > STATE_FORMAT) {
        throw new Error(`the state in ${config.home} was written by a newer hirdd (state format ${state.stateFormat}); daemons only move forward`);
      }
      const restoreLockRecoveredAt = listener?.recoveredRestoreLock ? new Date().toISOString() : state?.restoreLockRecoveredAt;
      let meshMigration = state?.meshMigration;
      if (state?.stateFormat !== STATE_FORMAT) {
        if (!state) MeshTransactions.verifyUnselected(config.home);
        const legacy = readFormatOne(config.home);
        meshMigration = await backupLegacyMesh(config.home, legacy.records.size, persistence);
        const backup = readFormatOne(path.join(config.home, meshMigration.backup));
        if (backup.records.size !== legacy.records.size) throw new Error("mesh migration: the verified backup has a different message count");
        await TransactionalMeshStore.seed(config.home, persistence, backup.state, backup.records.values());
      }
      if (!meshMigration) throw new RecoveryError(stateFile, "format 2 requires a migration marker");
      meshStore = await TransactionalMeshStore.open(config.home, persistence);
      const opening: StateFile = {
        stateFormat: STATE_FORMAT, clean: false, meshMigration, restoreFence: state?.restoreFence, restoreLockRecoveredAt,
      };
      await persistence.replace(stateFile, "state.json", JSON.stringify(opening));
      daemon = new Daemon(config, state?.clean === true, state?.journalSeal === 1,
        state?.clean ? state.indexCheckpoint : undefined, meshStore, persistence);
      daemon.meshMigration = meshMigration;
      for (const socket of waiting) accept(daemon, socket);
      waiting.clear();
      daemon.restoreFence = state?.restoreFence;
      daemon.restoreLockRecoveredAt = restoreLockRecoveredAt;
      daemon.server = server;
      daemon.releaseWriter = async () => {
        try { await listener?.release(); } finally { await releasePredecessor?.(); }
      };
      daemon.reportSealing = listener?.reportSealing;
      if (server && process.platform !== "win32") daemon.socketId = fileId(socket);
      const entra = entraSupport();
      await daemon.core.start();
      if (daemon.restoreFence && !daemon.restoreFence.appliedAt) {
        daemon.restoreFence.appliedAt = new Date().toISOString();
        await persistence.replace(stateFile, "state.json", JSON.stringify({ ...opening, restoreFence: daemon.restoreFence }));
      }
      await daemon.mesh.start();
      await daemon.schedules.start();
      daemon.dashboards.start();
      await daemon.resourceCoordinator?.restore();
      if (server) await daemon.startChannels();
      const startupError = startupErrorPath(config.home);
      if (fs.lstatSync(startupError, { throwIfNoEntry: false })) {
        fs.unlinkSync(startupError);
        syncDirectory(runDir);
      }
      daemon.entraAvailable = (await entra) === true;
      if (config.searchBundle !== false && (!config.noSocket || config.searchBundle)) {
        const { TextSearch } = await import("../search/service.js");
        daemon.core.textSearch = new TextSearch(daemon.core, config.home, line => daemon!.log(line), config.searchBundle);
        await daemon.core.textSearch.start();
      }
      // Mesh recovery emits activity before the capability probes finish. No
      // host can initialize until ready, so only start counting idle time now.
      daemon.core.activity.on(() => daemon!.checkIdle());
      daemon.markReady();
      daemon.resourceCoordinator?.start();
      void daemon.dumpLoad(daemon.load.lines());
      daemon.log(`serving build ${config.build} on ${socket}`);
      daemon.checkIdle();
      return daemon;
    } catch (error) {
      const message = (error as Error).message;
      let reported = false;
      try {
        writeAtomic(startupErrorPath(config.home), `${message}\n`);
        syncDirectory(runDir);
        reported = true;
      } catch (reportError) {
        daemon?.log(`could not record startup failure: ${(reportError as Error).message}`);
      }
      daemon?.log(`startup failed: ${message}`);
      await daemon?.core.textSearch?.stop();
      daemon?.load.stop();
      daemon?.channelServer?.close();
      for (const socket of waiting) socket.destroy();
      for (const link of daemon?.localLinks ?? []) link.destroy();
      server?.close();
      daemon?.core.stopAdmission();
      daemon?.resourceCoordinator?.stopAdmission();
      daemon?.mesh.stopDispatching();
      daemon?.schedules.close();
      await daemon?.projectIconGeneration.close();
      daemon?.forge.close();
      daemon?.rateLimits.close();
      try {
        await daemon?.mesh.drainDispatches();
        await daemon?.core.abandonRecovery();
        await daemon?.mesh.drainDispatches();
        await meshStore?.close();
      } finally {
        try {
          await persistence.close();
          await daemon?.loadDumpPending;
          if (server && reported) removeOwner(runDir);
        } finally {
          if (daemon) daemon.released = true;
          try { await listener?.release(); } finally { await releasePredecessor?.(); }
        }
      }
      throw error;
    }
  }

  private trackLocalLink(socket: net.Socket): void {
    socket.on("error", () => {});
    this.localLinks.add(socket);
    socket.once("close", () => this.localLinks.delete(socket));
  }

  private async startChannels(): Promise<void> {
    const endpoint = channelPathFor(this.config.home);
    try {
      this.channelServer = await listenChannels(endpoint, (socket) => {
        if (this.isStopping) {
          socket.destroy();
          return;
        }
        this.trackLocalLink(socket);
        this.core.channels.attach(socket);
      });
      this.log(`serving integrator channels on ${endpoint}`);
    } catch (error) {
      // Another daemon may own the fixed endpoint. The hub connection and inbox still work.
      this.log(`integrator channels unavailable on ${endpoint}: ${(error as Error).message}`);
    }
  }

  log(line: string): void {
    if (this.released) return;
    try {
      fs.appendFileSync(this.logFile, `${new Date().toISOString()} ${line}\n`, { mode: 0o600 });
    } catch {
      /* logging must never take the daemon down */
    }
  }

  /** Attaches one host connection (a socket, or any duplex stream in tests). */
  attach(stream: Duplex): ServerConnection {
    const n = ++this.connectionCount;
    const conn: ServerConnection = new ServerConnection(
      stream,
      this,
      (view) => {
        // `initialize` succeeded: from now on this connection is a host.
        this.handshakes.delete(stream);
        if (!conn.isClosed) this.hosts.add(conn);
        setImmediate(() => this.checkIdle());
        return new ClientSession(this.core, view, n, {
          isStopping: () => this.isStopping,
          diagnostics: () => this.diagnostics(),
          extraMethods: this.extraMethods,
          log: (l) => this.log(l),
          hubHost: this.hubHost,
          hubHostLaunchDone: () => this.checkIdle(),
        }, this.clientOptions);
      },
      (l) => this.log(`[conn ${n}] ${l}`),
    );
    this.connections.add(conn);
    if (!this.handshakes.has(stream)) this.handshakes.set(stream, Date.now());
    conn.onClose(() => {
      this.connections.delete(conn);
      const pending = conn.waitForRequests();
      this.disconnecting.add(pending);
      void pending.then(() => this.disconnecting.delete(pending));
      const wasHost = this.hosts.delete(conn);
      if (wasHost) this.hadMigrationHost = true;
      // A connection that never initialized neither held the idle period nor ends it.
      if (wasHost) this.checkIdle();
      else this.endHandshake(stream);
    });
    if (this.stopping) conn.close();
    return conn;
  }

  // ── FrozenCoreHost ─────────────────────────────────────────────────────────────────────

  daemonInfo() {
    return { build: this.config.build, stateFormat: STATE_FORMAT };
  }

  private entraAvailable = false;
  entraSignInSupported() { return this.entraAvailable; }
  terminalSupport() { return { unavailableReason: terminalUnavailableReason }; }

  hubHostSupported() { return this.hubHost !== undefined; }

  tailnetEnrollSupported() { return this.tailnet !== undefined; }

  /** A WSL distro's listener can reach the PC's Windows HIRD through interop (the header target
   *  `"windows"`); whether it is ready is checked on each such connection. */
  tailnetWindowsBridgeSupported() { return this.tailnet !== undefined && this.tailnet.d.platform === "linux" && this.tailnet.d.inWsl; }

  textSearchSupported() { return this.core.textSearch?.available === true; }
  channelsSupported() { return !this.config.noSocket; }

  targetFacts(): TargetFacts {
    return targetFacts();
  }

  busy(): DaemonBusy {
    const b = this.core.busy();
    return { runningTurns: b.runningTurns, pendingRequests: b.pendingRequests, attachedClients: this.connections.size };
  }

  handover(when: HandoverWhen): HandoverState {
    if (when === "now" || this.stopping) {
      setImmediate(() => void this.stop("handover now", true));
      return "exiting";
    }
    this.handoverPending = true;
    setImmediate(() => this.checkIdle());
    return "scheduled";
  }

  private diagnostics(): Array<{ title: string; lines: string[] }> {
    const b = this.busy();
    return [
      {
        title: "daemon",
        lines: [
          `build: ${this.config.build}`,
          `state format: ${STATE_FORMAT}`,
          `pid: ${process.pid}`,
          `runtime: node ${process.versions.node}`,
          `up: ${Math.round((Date.now() - this.startedAt) / 1000)} s`,
          `attached clients: ${b.attachedClients}; running turns: ${b.runningTurns}; pending requests: ${b.pendingRequests}`,
          `running commands: ${this.core.busy().runningCommands}`,
          `threads: ${this.core.allThreads().length}`,
          `hand-over scheduled: ${this.handoverPending ? "yes" : "no"}`,
        ],
      },
      {
        title: "load",
        lines: [...this.loadContext(), ...this.load.lines()],
      },
    ];
  }

  private loadContext(): string[] {
    const b = this.busy();
    const incoming = this.persistence.inputLoad;
    let openJournals = 0;
    let journalBytes = 0;
    let acknowledgedBytes = 0;
    let inheritedJournals = 0;
    let residentJournals = 0;
    for (const { journal } of this.core.allThreads()) {
      if (journal) {
        if (journal.appendOpen) openJournals++;
        if (journal.resident) residentJournals++;
        if (journal.needsInheritedSeal) inheritedJournals++;
        journalBytes += journal.sizeBytes;
        acknowledgedBytes += journal.acknowledgedBytes;
      }
    }
    return [
      `runtime: Node ${process.versions.node}`,
      `mesh messages since migration: ${Math.max(0, this.mesh.store.size - this.meshMigration.previousMessages)} (new puts only)`,
      `running turns=${b.runningTurns} pending requests=${b.pendingRequests} open journals=${openJournals} resident journals=${residentJournals} journal bytes=${journalBytes} acknowledged bytes retained=${acknowledgedBytes} mesh records=${this.mesh.store.size}`,
      `output spool retained bytes=${this.core.outputSpoolBytes}`,
      ...this.core.providerIngressLoad(),
      ...this.core.historyLoad(),
      this.core.ops.loadStatus(),
      `storage input ${incoming.slow ? "behind" : "ready"}: queued bytes=${incoming.queued} writer queued bytes=${incoming.writers} peak queued bytes=${incoming.peak} refusals=${incoming.refusals}`,
      this.inheritedSealProgress ?? `inherited journal seals pending: ${inheritedJournals}`,
      ...[...this.hosts].slice(0, 32).map((host, i) => `connection ${i + 1}: ${JSON.stringify(host.transportLoad())}`),
    ];
  }

  private inheritedSealProgress?: string;

  private async dumpLoad(lines: string[], final = false, duringStop = false): Promise<void> {
    if (final || duringStop) {
      while (this.loadDumpPending) await this.loadDumpPending;
    } else if (this.loadDumpPending || this.stopping) return;
    if (this.released) return;
    const dump = path.join(this.config.home, "logs", "hirdd-load.txt");
    const index = path.join(this.config.home, "index.json");
    const context = ["historical load sample; run hirdd load to inspect the current downgrade marker", ...this.loadContext()];
    const tmp = `${dump}.${process.pid}.tmp`;
    this.loadDumpPending = (async () => {
      try {
        const size = await fs.promises.stat(index).then((stat) => stat.size, () => 0);
        const body = [new Date().toISOString(), ...context, `index bytes=${size}`, ...lines, ""].join("\n");
        await fs.promises.writeFile(tmp, body, { mode: 0o600 });
        await fs.promises.rename(tmp, dump);
      } catch {
        await fs.promises.rm(tmp, { force: true }).catch(() => {});
      } finally {
        this.loadDumpPending = undefined;
      }
    })();
    await this.loadDumpPending;
  }

  // ── Idle and stopping ──────────────────────────────────────────────────────────────────

  private checkIdle(): void {
    if (this.stopping) return;
    const b = this.core.busy();
    const workIdle = b.runningTurns === 0 && b.pendingRequests === 0 && b.runningCommands === 0 && !this.hubHost?.launching && !this.projectIconGeneration.busy;
    const handoverIdle = this.handoverPending && b.runningTurns === 0 && b.runningCommands === 0
      && !this.hubHost?.launching && !this.projectIconGeneration.busy && this.core.busy(true).pendingRequests === 0;
    if (handoverIdle) {
      // Attached clients do not hold a hand-over back.
      void this.stop("handover idle", false);
      return;
    }
    // Registered channels and initialized hosts keep the daemon alive. A liveness probe
    // or connection that never finishes its handshake does not restart the idle period.
    const idle = workIdle && !this.mesh.hasPendingWake && !this.schedules?.active && this.hosts.size === 0 && this.core.channels.connected === 0;
    if (idle && this.connections.size === 0 && this.hadMigrationHost && fs.existsSync(path.join(this.config.home, "yaac-predecessor.json"))) {
      void this.stop("migrated hub disconnected");
      return;
    }
    if (idle && !this.idleTimer && this.config.idleTimeoutMs > 0) {
      this.armIdle(this.config.idleTimeoutMs);
    } else if (!idle && this.idleTimer) {
      clearTimeout(this.idleTimer);
      this.idleTimer = null;
      this.inHandshakeGrace = false;
    }
  }

  // A probe that closes during grace must not buy another ten seconds.
  private endHandshake(stream: Duplex): void {
    this.handshakes.delete(stream);
    if (!this.inHandshakeGrace || !this.idleTimer || this.stopping) return;
    clearTimeout(this.idleTimer);
    this.inHandshakeGrace = false;
    this.armIdle(0);
  }

  private armIdle(ms: number): void {
    this.idleTimer = setTimeout(() => {
      this.idleTimer = null;
      this.inHandshakeGrace = false;
      if (this.stopping) return;
      const now = this.core.busy();
      if (this.mesh.hasPendingWake || this.schedules?.active || this.hosts.size > 0 || this.core.channels.connected > 0 || now.runningTurns > 0 || now.pendingRequests > 0 || now.runningCommands > 0 || this.hubHost?.launching) return;
      // A connection still within its handshake grace may be a host about to initialize: give it
      // the rest of its grace, never more.
      const youngest = Math.max(0, ...this.handshakes.values());
      const left = youngest + HANDSHAKE_GRACE_MS - Date.now();
      if (left > 0) {
        this.inHandshakeGrace = true;
        return this.armIdle(left);
      }
      void this.stop("idle", false);
    }, ms);
    this.idleTimer.unref?.();
  }

  /** Stops serving. `interrupt`: running turns are interrupted, marked as interrupted by an update. */
  stop(reason: string, interrupt = false): Promise<void> {
    if (this.stopping) return this.stopping;
    this.stopping = (async () => {
      this.log(`stopping: ${reason}`);
      let phaseStarted = performance.now();
      const phaseFinished = (phase: string) => {
        const now = performance.now();
        this.log(`stop: ${phase} took ${Math.round(now - phaseStarted)} ms`);
        phaseStarted = now;
      };
      this.core.stopAdmission();
      this.resourceCoordinator?.stopAdmission();
      this.mesh.stopDispatching();
      this.schedules.close();
      this.dashboards.close();
      const connections = [...this.connections];
      let interrupted = true;
      if (this.idleTimer) clearTimeout(this.idleTimer);
      this.server?.close();
      this.channelServer?.close();
      await this.resourceCoordinator?.drain();
      if (interrupt) {
        try {
          await this.core.interruptAllForUpdate();
        } catch (error) {
          interrupted = false;
          this.log(`stop: update interruption failed: ${(error as Error).message}`);
        }
        phaseFinished("turn interruption");
      }
      await Promise.all([...this.localLinks].map((socket) => new Promise<void>((resolve) => {
        socket.once("close", resolve);
        socket.destroy();
      })));
      await Promise.all(
        connections.map(
          (c) =>
            new Promise<void>((resolve) => {
              if (c.isClosed) return resolve();
              c.onClose(() => resolve());
              c.close();
              setTimeout(() => {
                c.destroy();
                resolve();
              }, 2000).unref?.();
            }),
        ),
      );
      await Promise.all(connections.map((connection) => connection.waitForRequests()));
      await Promise.all(this.disconnecting);
      await this.hubHost?.waitForLaunch();
      phaseFinished("connection and request drain");
      // A schedule's run already starting finishes starting (and is recorded) first.
      await this.schedules.drain();
      await this.mesh.drainDispatches();
      await this.core.quiesce();
      phaseFinished("session save and provider quiescence");
      await this.mesh.drainDispatches();
      const meshSealed = await this.mesh.close();
      phaseFinished("mesh close");
      await this.projectIconGeneration.close();
      this.forge.close();
      this.rateLimits.close();
      const journals = await this.core.close((done, total) => {
        this.inheritedSealProgress = `inherited journal seals processed: ${done}/${total}`;
        try {
          this.reportSealing?.({ done, total });
        } catch (error) {
          this.log(`stop: could not publish journal seal progress: ${(error as Error).message}`);
        }
        void this.dumpLoad(this.load.lines(), false, true);
      });
      phaseFinished("journal close");
      // Closing a Unix listener can remove its socket before the state is flushed.
      // Keep the PID and exclusive claim until the service publishes its final marker.
      if (!this.server || this.ownsPidFile()) {
        await this.persistence.close({
          file: path.join(this.config.home, "state.json"),
          contents: (sealed) => {
            const clean = interrupted && meshSealed && journals.clean && sealed;
            return JSON.stringify({
              stateFormat: STATE_FORMAT, clean, meshMigration: this.meshMigration, restoreFence: this.restoreFence,
              restoreLockRecoveredAt: this.restoreLockRecoveredAt, ...(clean ? { journalSeal: 1 as const } : {}),
              ...(clean && journals.indexCheckpoint ? { indexCheckpoint: journals.indexCheckpoint } : {}),
              ...(clean && !journals.legacyReplaySafe ? { legacyJournalGap: true as const } : {}),
              ...(clean && journals.unmergedPendingWork ? { legacyPendingWork: true as const } : {}),
            } satisfies StateFile);
          },
        });
        await this.dumpLoad(this.load.lines(), true);
        phaseFinished("state publish");
        if (this.server) {
          if (process.platform === "win32") removePipeKey(this.socketPath);
          else if (this.ownsSocket()) fs.rmSync(this.socketPath, { force: true });
          removeOwner(path.join(this.config.home, "run"));
        }
      }
    })().finally(() => this.core.textSearch?.stop()).finally(() => this.load.stop()).finally(async () => {
      try {
        await this.persistence.close();
        await this.loadDumpPending;
      } finally {
        this.released = true;
        await this.releaseWriter?.();
      }
    }).then(() => {
      this.config.onExit?.(reason);
    });
    return this.stopping;
  }

  private ownsPidFile(): boolean {
    try {
      return fs.readFileSync(path.join(this.config.home, "run", "hirdd.pid"), "utf8").trim() === String(process.pid);
    } catch {
      return false;
    }
  }

  /** Whether the Unix socket file still belongs to this daemon. */
  ownsSocket(): boolean {
    const now = fileId(this.socketPath);
    return !!now && !!this.socketId && now.dev === this.socketId.dev && now.ino === this.socketId.ino;
  }

  get isStopping(): boolean {
    return this.stopping !== null;
  }
}

function removeOwner(runDir: string): void {
  fs.rmSync(path.join(runDir, "hirdd.pid"), { force: true });
  fs.rmSync(path.join(runDir, "owner.json"), { force: true });
}

function fileId(file: string): { dev: number; ino: number } | null {
  try {
    const st = fs.statSync(file);
    return { dev: st.dev, ino: st.ino };
  } catch {
    return null;
  }
}
