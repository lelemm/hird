import { telemetry } from "./telemetry.js";
import { recordTime } from "../util/load.js";
// One attached client: request handling and its live event stream.
//
// Events are pulled from each subscribed thread's journal as the connection can take them,
// so a slow client costs no memory beyond the journal itself. When a client falls behind, a
// run of deltas for one item is collapsed into one `itemUpdated` snapshot whose `throughSeq`
// names the last event it replaces (docs/03-protocol.md#backpressure).

import type { MessageSource, HubHostAbortParams, HubHostCheckRouteParams, HubHostReachJumpParams, HubHostInstallParams, HubHostPutParams, HubHostStartParams, JournalPosition, ProviderInstanceMaintainParams } from "../protocol/generated/types.js";
import { discoverPorts } from "./preview-ports.js";
import { entraJoined } from "./entra-windows.js";
import { signIn, removeEntra } from "./entra.js";
import { desktopEndpoints, probeDesktop, probeParams } from "./desktop.js";
import { shells } from "./terminal-shells.js";
import { Tunnels } from "./tunnels.js";
import { METHODS, METHOD_INFO, NOTIFICATIONS } from "../protocol/generated/constants.js";
import { RpcError } from "../protocol/rpc.js";
import type { ConnectionView, SessionHandler } from "../protocol/connection.js";
import type { ClientLink, Core } from "./core.js";
import { eventItemId } from "./items.js";
import { lastSeqOf, type JournalEntry } from "./journal.js";
import { fsList, fsSearch, projectResolve } from "./fsinfo.js";
import { fsRead, fsReadBytes, fsTree, gitFileDiff } from "./files.js";
import type { HubHost } from "./hub-host.js";

export interface ClientOptions {
  /** Stop handing events to the connection above this many queued bytes. */
  highWaterBytes: number;
  /** Collapse delta runs when this many events behind the journal head. */
  collapseBehind: number;
}

export const DEFAULT_CLIENT_OPTIONS: ClientOptions = { highWaterBytes: 256 * 1024, collapseBehind: 64 };

/** Extra request handlers (the mesh package registers its methods here). */
export type MethodHandler = (client: ClientSession, params: Record<string, unknown>) => Promise<unknown> | unknown;

export interface DaemonHooks {
  isStopping(): boolean;
  diagnostics(): Array<{ title: string; lines: string[] }>;
  extraMethods: Map<string, MethodHandler>;
  log(line: string): void;
  hubHost?: HubHost;
  hubHostLaunchDone(): void;
}

interface Subscription {
  cursor: number;
  epoch: number;
  mode: "replay" | "reset";
  snapshotSeen: boolean;
  historyFor?: string;
  blocked?: boolean;
}

function obj(params: unknown): Record<string, unknown> {
  if (typeof params !== "object" || params === null || Array.isArray(params)) {
    throw new RpcError("invalid_params", "params must be an object");
  }
  return params as Record<string, unknown>;
}

function str(p: Record<string, unknown>, key: string): string {
  const v = p[key];
  if (typeof v !== "string" || v.length === 0) throw new RpcError("invalid_params", `${key} is required`);
  return v;
}

const MESH_PREFIX = "mesh/";

export class ClientSession implements SessionHandler, ClientLink {
  readonly key: string;
  readonly host: string | null;
  private readonly tunnels: Tunnels;
  private subs = new Map<string, Subscription>();
  private readonly readyThreads = new Set<string>();
  private pumping = false;
  private pumpScheduled = false;
  private waitingWritable = false;
  private closed = false;
  private readonly disconnected = new AbortController();
  private closeListeners: Array<() => void> = [];

  get subscriptionCount(): number {
    return this.subs.size;
  }

  constructor(
    private readonly core: Core,
    readonly view: ConnectionView,
    connectionNumber: number,
    private readonly hooks: DaemonHooks,
    private readonly opts: ClientOptions = DEFAULT_CLIENT_OPTIONS,
  ) {
    this.tunnels = new Tunnels(view, () => core.uploads.allocateStream());
    this.key = view.client.id ?? `conn-${connectionNumber}`;
    this.host = view.client.host ?? null;
    core.clients.add(this);
  }

  // ── Requests ───────────────────────────────────────────────────────────────────────────

  private hubHost(): HubHost {
    if (!this.hooks.hubHost || !this.view.features.allows("hubHost")) {
      throw new RpcError("capability_missing", "hub hosting is unavailable on this target");
    }
    return this.hooks.hubHost;
  }

  private messageSource(p: Record<string, unknown>): MessageSource | undefined {
    if (!this.view.features.allows("messageSource")) return;
    const raw = p.messageDevice;
    if (!raw || typeof raw !== "object") return;
    const { hostname, kind } = raw as Record<string, unknown>;
    if (typeof hostname !== "string" || !hostname || Buffer.byteLength(hostname) > 253
      || hostname.trim() !== hostname || /\p{Cc}/u.test(hostname)) return;
    if (kind !== "egui" && kind !== "android") return;
    return { type: "device", device: { hostname, kind }, clientId: this.key };
  }

  async handle(method: string, raw: unknown): Promise<unknown> {
    if (this.hooks.isStopping()) throw new RpcError("internal_error", "hirdd is stopping");
    const p = obj(raw);
    const threadId = typeof p.threadId === "string" ? p.threadId : typeof p.source === "string" ? p.source : null;
    const info = METHOD_INFO[method as keyof typeof METHOD_INFO];
    const opensWork = method === METHODS.THREAD_SUBSCRIBE || info?.stateChanging;
    const deleteReservation = threadId ? this.core.deleteReservationFor(threadId) : undefined;
    const settlingDeleteRequest = method === METHODS.REQUEST_RESPOND && deleteReservation !== undefined;
    const historyOnly = method === METHODS.THREAD_SUBSCRIBE && deleteReservation !== undefined;
    if (threadId && opensWork && !settlingDeleteRequest && !historyOnly) {
      return this.core.admitRetentionWork(threadId, () => this.dispatch(method, p), method === METHODS.THREAD_SUBSCRIBE);
    }
    return this.dispatch(method, p);
  }

  private async dispatch(method: string, p: Record<string, unknown>): Promise<unknown> {
    const core = this.core;
    switch (method) {
      case METHODS.INBOX_LIST:
        return core.targetInbox();
      case METHODS.INBOX_RESPOND:
        return core.ops.run(method, p.opId, async () => {
          await core.respondInbox(this, str(p, "requestId"), p.response);
          return {};
        });
      case METHODS.PING:
        return {};
      case METHODS.TARGET_TELEMETRY:
        return telemetry();
      case METHODS.HUB_HOST_PROBE:
        return this.hubHost().probe();
      case METHODS.HUB_HOST_REACH_JUMP:
        return this.hubHost().reachJump(p as unknown as HubHostReachJumpParams);
      case METHODS.HUB_HOST_CHECK_ROUTE:
        return this.hubHost().checkRoute(this.view, p as unknown as HubHostCheckRouteParams);
      case METHODS.HUB_HOST_INSTALL:
        return this.hubHost().install(this.view, p as unknown as HubHostInstallParams);
      case METHODS.HUB_HOST_PUT:
        return this.hubHost().put(this.view, p as unknown as HubHostPutParams);
      case METHODS.HUB_HOST_START:
        return this.hubHost().start(this.view, p as unknown as HubHostStartParams);
      case METHODS.HUB_HOST_ABORT:
        await this.hubHost().abort(this.view, p as unknown as HubHostAbortParams);
        return {};
      case METHODS.DIAGNOSTICS_TROUBLESHOOT:
        return core.troubleshooter.run({
          instance: str(p, "instance"), model: str(p, "model"), effort: str(p, "effort"),
          symptom: str(p, "symptom"), build: str(p, "build"), environment: str(p, "environment"),
        });
      case METHODS.DIAGNOSTICS_GET:
        return core.diagnostics([
          ...this.hooks.diagnostics(),
          { title: "connection", lines: [this.view.label, `client: ${this.view.client.name} ${this.view.client.version}`, `adapting to an older client: ${this.view.peerIsOlder ? "yes" : "no"}`] },
        ]);
      case METHODS.PROVIDER_LIST:
        return { providers: core.registry.all().map((i) => i.descriptor) };
      case METHODS.PROVIDER_REFRESH: {
        const id = typeof p.instance === "string" ? p.instance : undefined;
        await core.registry.probe(id);
        const targets = id ? [core.registry.require(id)] : core.registry.all();
        await Promise.all(targets.map((i) => core.scanInstance(i)));
        return {};
      }
      case METHODS.PROVIDER_MODEL_BEST_USE_SET:
        return core.ops.run(method, p.opId, async () => {
          core.registry.setModelBestUse(str(p, "instance"), str(p, "model"), str(p, "expectedModel"), p.summary);
          return {};
        });
      case METHODS.PROVIDER_INSTANCE_LIST:
        return { instances: core.registry.configs() };
      case METHODS.PROVIDER_INSTANCE_SET_MODEL_ENABLED:
        return core.ops.run(method, p.opId, async () => {
          core.setModelEnabled(str(p, "instance"), str(p, "model"), p.enabled);
          return {};
        });
      case METHODS.PROVIDER_INSTANCE_MAINTAIN:
        // The user's click in Settings (P633). One operation: a repeated id returns the first
        // outcome and never runs the command again; an uncertain outcome is never re-sent.
        return core.ops.run(method, p.opId, () => core.maintenance.maintain(p as unknown as ProviderInstanceMaintainParams));
      case METHODS.PROVIDER_INSTANCE_SIGN_IN_CODE:
        return core.ops.run(method, p.opId, async () => {
          await core.maintenance.signInCode(str(p, "instance"), p.code);
          return {};
        });
      case METHODS.PROVIDER_INSTANCE_ADD:
        return core.ops.run(method, p.opId, async () => ({ instance: await core.registry.add(p as never) }));
      case METHODS.PROVIDER_INSTANCE_UPDATE:
        return core.ops.run(method, p.opId, async () => {
          const instance = await core.registry.update(p as never);
          // Its threads may now be of another store (P10, P300), or of theirs again.
          await core.instanceChanged(instance.id);
          return { instance };
        });
      case METHODS.PROVIDER_INSTANCE_REMOVE:
        return core.ops.run(method, p.opId, async () => {
          await core.registry.remove(str(p, "id"));
          return {};
        });
      case METHODS.THREAD_SYNC:
        return core.index.sync(typeof p.token === "string" ? p.token : undefined, typeof p.maxBytes === "number" ? p.maxBytes : null, (s, h) =>
          core.renderSummary(s, h, this.key),
        );
      case METHODS.THREAD_START:
        return core.threadStart(this, p as never, this.messageSource(p));
      case METHODS.THREAD_READ:
        return core.read(this, {
          threadId: str(p, "threadId"),
          cursor: (p.cursor as string | null) ?? null,
          maxBytes: (p.maxBytes as number | null) ?? null,
          maxItems: (p.maxItems as number | null) ?? null,
          around: (p.around as string | null) ?? null,
          wholeTurns: p.wholeTurns === true,
          messagesOnly: p.messagesOnly === true,
        });
      case METHODS.THREAD_SUBSCRIBE: {
        const threadId = str(p, "threadId");
        const historyFor = core.deleteReservationFor(threadId);
        const result = await core.subscribe(
          this,
          { threadId, epoch: p.epoch as number | null, afterSeq: p.afterSeq as number | null },
          (cursor, mode) => {
            this.readyThreads.delete(threadId);
            this.subs.set(threadId, { cursor, epoch: core.position(threadId).epoch, mode, snapshotSeen: false, historyFor });
          },
          historyFor !== undefined,
        );
        // Replayed events follow the response (they are queued behind it).
        setImmediate(() => this.wake(threadId));
        return result;
      }
      case METHODS.THREAD_UNSUBSCRIBE: {
        const threadId = str(p, "threadId");
        this.subs.delete(threadId);
        this.readyThreads.delete(threadId);
        return {};
      }
      case METHODS.THREAD_ACK: {
        const threadId = str(p, "threadId");
        if (typeof p.epoch !== "number" || typeof p.seq !== "number") throw new RpcError("invalid_params", "epoch and seq are required");
        const started = performance.now();
        core.ack(this, threadId, p.epoch, p.seq);
        recordTime("journal ack dispatch", started);
        return {};
      }
      case METHODS.BTW_START: return core.btwStart(p as never);
      case METHODS.BTW_GET: return core.btwGet(p as never);
      case METHODS.BTW_SEND: return core.btwSend(p as never);
      case METHODS.BTW_INTERRUPT: return core.btwInterrupt(p as never);
      case METHODS.BTW_CLOSE: return core.btwClose(p as never);
      case METHODS.BTW_PROMOTE: return core.btwPromote(p as never);
      case METHODS.THREAD_FORK:
        return core.threadFork(this, p as never, this.messageSource(p));
      case METHODS.THREAD_FORK_ONLY:
        return core.threadForkOnly(p as never);
      case METHODS.THREAD_UPDATE:
        return core.threadUpdate(this, p as never);
      case METHODS.THREAD_MOVE:
        return core.threadMove(this, p as never);
      case METHODS.ITEM_READ:
        return core.itemRead({ threadId: str(p, "threadId"), itemId: str(p, "itemId"), offset: typeof p.offset === "number" ? p.offset : 0, maxBytes: p.maxBytes as number });
      case METHODS.PROJECT_LIST:
        return core.listProjects();
      case METHODS.PROJECT_CREATE:
        return core.projectCreate(p as never);
      case METHODS.PROJECT_RENAME:
        return core.projectRename(p as never);
      case METHODS.PROJECT_CHANGE_FOLDER:
        return core.projectChangeFolder(p as never);
      case METHODS.PROJECT_SET_DISCOVERY:
        return core.projectSetDiscovery(p as never);
      case METHODS.TARGET_BROWSER_LIST:
        return core.targetBrowserList();
      case METHODS.TARGET_BROWSER_PAIR:
        return core.targetBrowserPair(p as never);
      case METHODS.TARGET_BROWSER_UNPAIR:
        return core.targetBrowserUnpair(p as never);
      case METHODS.TARGET_BROWSER_REVOKE:
        return core.targetBrowserRevoke(p as never);
      case METHODS.TARGET_BROWSER_OPEN:
        return core.targetBrowserOpen(p as never);
      case METHODS.TARGET_BROWSER_TABS:
        return core.targetBrowserTabs(p as never);
      case METHODS.TARGET_BROWSER_USE:
        return core.targetBrowserUse(p as never);
      case METHODS.TARGET_BROWSER_TAB:
        return core.targetBrowserTab(p as never);
      case METHODS.TARGET_BROWSER_SUGGEST:
        return core.targetBrowserSuggest(p as never);
      case METHODS.TARGET_BROWSER_CAST:
        return core.targetBrowserCast(p as never);
      case METHODS.TARGET_BROWSER_UNCAST:
        return core.targetBrowserUncast(p as never);
      case METHODS.TARGET_BROWSER_CAST_LOSSLESS:
        return core.targetBrowserCastLossless(p as never);
      case METHODS.TARGET_BROWSER_FRAME_ACK:
        return core.targetBrowserFrameAck(p as never);
      case METHODS.TARGET_BROWSER_INPUT:
        return core.targetBrowserInput(p as never);
      case METHODS.TARGET_BROWSER_AGENT_CONTROL:
        return core.targetBrowserAgentControl(p as never);
      case METHODS.PROJECT_SET_DEFAULT_TIER:
        return core.projectSetDefaultTier(p as never);
      case METHODS.WORKTREE_LIST:
        return core.worktreeList(p as never);
      case METHODS.WORKTREE_CREATE:
        return core.worktreeCreate(p as never);
      case METHODS.WORKTREE_BRANCHES:
        return core.worktreeBranches(p as never);
      case METHODS.PROJECT_DELETE:
        await core.projectDelete(p as never);
        return {};
      case METHODS.THREAD_FORK_PREVIEW:
        return core.forkPreview(p as never);
      case METHODS.THREAD_RENAME:
        await core.threadRename(p as never);
        return {};
      case METHODS.THREAD_WAKE_STOP: {
        if (!this.view.features.allows("threadWake")) throw new RpcError("capability_missing", "Wake scheduling was not negotiated.");
        return core.threadWakeStop(str(p, "threadId"), str(p, "wakeId"), str(p, "opId"));
      }
      case METHODS.THREAD_ARCHIVE:
        await core.threadArchive(p as never);
        return {};
      case METHODS.THREAD_FAMILY_FORECAST:
        if (p.action === "delete" && !this.view.features.allows("threadFamilyDelete")) {
          throw new RpcError("capability_missing", "The hub did not negotiate family Delete.");
        }
        return core.familyForecast(p as never);
      case METHODS.HOUSEKEEPING_RESERVE:
      case METHODS.HOUSEKEEPING_RENEW:
      case METHODS.HOUSEKEEPING_RELEASE:
      case METHODS.THREAD_FAMILY_APPLY:
      case METHODS.THREAD_FAMILY_COMMIT_DELETE:
      case METHODS.HOUSEKEEPING_STATUS:
        if (!this.view.features.allows("threadFamilyRetention")) {
          throw new RpcError("capability_missing", "The hub did not negotiate family retention.");
        }
        if ((p.action === "delete" || method === METHODS.THREAD_FAMILY_COMMIT_DELETE)
          && !this.view.features.allows("threadFamilyDelete")) {
          throw new RpcError("capability_missing", "The hub did not negotiate family Delete.");
        }
        if (method === METHODS.THREAD_FAMILY_COMMIT_DELETE) {
          await core.commitFamilyDelete(p as never);
          return {};
        }
        if (method === METHODS.THREAD_FAMILY_APPLY) return core.applyFamily(p as never);
        if (method === METHODS.HOUSEKEEPING_STATUS) return core.familyStatus(p as never);
        if (method === METHODS.HOUSEKEEPING_RESERVE) await core.reserveFamily(p as never);
        else if (method === METHODS.HOUSEKEEPING_RENEW) await core.renewFamily(p as never);
        else core.releaseFamily(p as never);
        return {};
      case METHODS.THREAD_UNARCHIVE:
        await core.threadUnarchive(p as never);
        return {};
      case METHODS.THREAD_KEEP:
        return core.keep(p);
      case METHODS.THREAD_LOOKUP:
        return core.lookup(this, p as never);
      case METHODS.THREAD_OLDER:
        return core.older(this, p as never);
      case METHODS.DISCOVERY_CAPS:
        return core.discoveryCaps(p as never);
      case METHODS.TURN_QUEUE_EDIT:
        await core.queueEdit(this, p as never);
        return {};
      case METHODS.OP_SETTLE:
        // P618: a read of the operation log, plus a fence for an operation it never saw.
        return core.ops.settle(str(p, "method"), (p as Record<string, unknown>).opId);
      case METHODS.COMMAND_LOGS:
        return core.commandLogs(str(p, "threadId"), str(p, "commandId"));
      case METHODS.COMMAND_STOP:
        await core.commandStop(this, str(p, "opId"), str(p, "threadId"), str(p, "commandId"));
        return {};
      case METHODS.WORKFLOW_STOP:
        await core.workflowStop(this, str(p, "opId"), str(p, "threadId"), str(p, "itemId"));
        return {};
      case METHODS.TURN_QUEUE_CANCEL:
        await core.queueCancel(this, p as never);
        return {};
      case METHODS.TURN_QUEUE_PROMOTE:
        return core.queuePromote(this, p as never);
      case METHODS.TURN_SHELL_COMMAND:
        return core.turnShellCommand(this, p as never, this.messageSource(p));
      case METHODS.THREAD_DELETE:
        await core.threadDelete(this, p as never);
        return {};
      case METHODS.THREAD_PLAN_LIST:
        return core.threadPlans((p as { threadId: string }).threadId);
      case METHODS.THREAD_PLAN_READ:
        return core.threadPlanRead(p as never);
      case METHODS.THREAD_PLAN_SET:
        return core.threadPlanSet(this, p as never);
      case METHODS.THREAD_PLAN_DECIDE:
        return core.threadPlanDecide(this, p as never, this.messageSource(p));
      case METHODS.THREAD_SET_MODE:
        return core.threadSetMode(this, p as never);
      case METHODS.THREAD_COMPACT:
        return core.threadCompact(this, p as never);
      case METHODS.THREAD_TAKE_OVER:
        return core.threadTakeOver(p as never);
      case METHODS.THREAD_CHECK_CONTROL:
        return core.threadCheckControl(p as never);
      case METHODS.TURN_START:
        return core.turnStart(this, p as never, this.messageSource(p));
      case METHODS.TURN_INTERRUPT:
        await core.turnInterrupt(this, { threadId: str(p, "threadId"), turnId: str(p, "turnId"), ...(p.hold === true ? { hold: true } : {}) });
        return {};
      case METHODS.TURN_STEER:
        await core.turnSteer(this, p as never, this.messageSource(p));
        return {};
      case METHODS.APPROVAL_EXPLAIN:
        return { text: await core.commandExplanations.explain(p as never) };
      case METHODS.REQUEST_DISMISS:
        if (!this.view.features.allows("requestDismiss")) throw new RpcError("capability_missing", "Question dismissal was not negotiated");
        await core.requestDismiss(this, {
          opId: str(p, "opId"), threadId: str(p, "threadId"), requestId: str(p, "requestId"),
          ...(p.stopTurnId == null ? {} : { stopTurnId: str(p, "stopTurnId") }),
        });
        return {};
      case METHODS.REQUEST_RESPOND:
        await core.requestRespond(this, p as never, this.messageSource(p));
        return {};
      case METHODS.TERMINAL_SHELLS: return { shells: shells() };
      case METHODS.TERMINAL_LIST: return { terminals: core.terminals.list() };
      case METHODS.TERMINAL_OPEN: return core.terminals.open(this.view, p);
      case METHODS.TERMINAL_ATTACH: return core.terminals.attach(this.view, p);
      case METHODS.TERMINAL_RESIZE: core.terminals.resize(p); return {};
      case METHODS.TERMINAL_CLOSE: core.terminals.close(p.terminal); return {};
      case METHODS.TERMINAL_RENAME: core.terminals.rename(p); return {};
      case METHODS.VOICE_START: return core.voiceStart(this.view, p);
      case METHODS.VOICE_STOP: core.voice.stop(this.view, p.stream, p.bytes); return {};
      case METHODS.VOICE_CANCEL: core.voice.cancel(this.view, p.stream); return {};
      case METHODS.VOICE_CALL_START: return core.voiceCallStart(this.view, p);
      case METHODS.VOICE_CALL_END: core.calls.end(this.view, p.callId); return {};
      case METHODS.VOICE_CALL_PRESENCE: await core.calls.presence(this.view, p.callId, p.connected); return {};
      case METHODS.TUNNEL_OPEN:
        return this.tunnels.open(p);
      case METHODS.PREVIEW_PORTS:
        return { ports: await discoverPorts() };
      case METHODS.DESKTOP_ENTRA_SIGN_IN:
        return signIn(p, this.disconnected.signal);
      case METHODS.DESKTOP_ENTRA_SIGN_IN_REMOVE:
        return core.ops.run(method, p.opId, async () => {
          await removeEntra();
          return {};
        });
      case METHODS.DESKTOP_ENDPOINTS: {
        const [result, joined] = await Promise.all([desktopEndpoints(), entraJoined()]);
        return joined === undefined ? result : { ...result, entraJoined: joined };
      }
      case METHODS.DESKTOP_PROBE: {
        const { host, port } = probeParams(p);
        return probeDesktop(host, port);
      }
      case METHODS.UPLOAD_BEGIN:
        if (p.dialog !== undefined) p.dialog = core.channels.validateUploadScope(p.dialog);
        return core.uploads.begin(p as never, this);
      case METHODS.UPLOAD_END:
        return core.uploads.end(str(p, "uploadId"), this);
      case METHODS.UPLOAD_CANCEL: {
        const uploadId = str(p, "uploadId");
        core.uploads.cancel(uploadId, this);
        // Removing a selected file before submission also discards its completed
        // spool. A settled dialog's file is exclusively the channel's to ACK.
        if (uploadId.startsWith("u_dialog_")) await core.channels.discardPendingUpload(uploadId);
        return {};
      }
      case METHODS.UPLOAD_READ: {
        if (typeof p.maxBytes !== "number") throw new RpcError("invalid_params", "maxBytes is required");
        return core.uploads.read(str(p, "uploadId"), typeof p.offset === "number" ? p.offset : 0, p.maxBytes);
      }
      case METHODS.FS_LIST:
        return fsList(p as never);
      case METHODS.SEARCH_TEXT:
        if (!core.textSearch) throw new RpcError("method_not_found", "text search unavailable");
        return core.textSearch.query(p as never);
      case METHODS.FS_SEARCH:
        return fsSearch(p as never);
      case METHODS.FS_TREE:
        return fsTree(p as never);
      case METHODS.FS_READ_BYTES:
        return fsReadBytes(p as never);
      case METHODS.FS_READ:
        return fsRead(p as never);
      case METHODS.GIT_FILE_DIFF:
        return gitFileDiff(p as never);
      case METHODS.PROJECT_RESOLVE:
        return projectResolve(str(p, "path"));
      default: {
        const extra = this.hooks.extraMethods.get(method);
        if (extra) return extra(this, p);
        throw new RpcError(
          "method_not_found",
          method.startsWith(MESH_PREFIX) ? `${method} is not available in this build of hirdd` : `unknown method ${method}`,
        );
      }
    }
  }

  onData(stream: number, bytes: Buffer): void {
    if (this.core.terminals.receive(this.view, stream, bytes)) return;
    if (this.core.voice.receive(this.view, stream, bytes)) return;
    if (this.tunnels.receive(stream, bytes)) return;
    if (this.hooks.hubHost?.receive(this.view, stream, bytes)) return;
    this.core.uploads.onData(stream, bytes, this, (s, n) => this.view.grantCredit(s, n));
  }

  onNotification(method: string, params: unknown): void {
    if (method === NOTIFICATIONS.TERMINAL_DETACH) {
      this.core.terminals.detach(this.view, (params as { stream: number }).stream);
      return;
    }
    if (method === NOTIFICATIONS.TARGET_BROWSER_CAST_CLOSED) {
      const cast = (params as { cast?: unknown } | null)?.cast;
      if (typeof cast === "string") void this.core.targetBrowser.uncast(cast);
      return;
    }
    if (method !== NOTIFICATIONS.TUNNEL_CLOSE) return;
    const stream = (params as { stream?: unknown } | null)?.stream;
    if (typeof stream === "number") this.tunnels.close(stream);
  }

  /** Mesh (WP7): called once when this client goes away. */
  onClosed(listener: () => void): void {
    if (this.closed) listener();
    else this.closeListeners.push(listener);
  }

  /** Mesh (WP7): a request this daemon originates to this host (`mesh/relay`, `mesh/query`, `mesh/usage`). */
  requestHost(method: string, params: unknown, timeoutMs?: number): Promise<unknown> {
    return this.view.request(method, params, timeoutMs);
  }

  get isClosed(): boolean {
    return this.closed;
  }

  onClose(): void {
    for (const l of this.closeListeners.splice(0)) {
      try {
        l();
      } catch {
        /* a listener must not break teardown */
      }
    }
    this.closed = true;
    this.disconnected.abort();
    this.hooks.hubHost?.close(this.view, () => this.hooks.hubHostLaunchDone());
    this.core.terminals.drop(this.view);
    this.core.voice.drop(this.view);
    this.core.calls.drop(this.view);
    this.tunnels.drop();
    this.core.clients.delete(this);
    this.core.uploads.dropOwner(this);
    this.subs.clear();
    this.readyThreads.clear();
  }

  notify(method: string, params: unknown): void {
    if (!this.closed) this.view.notify(method, params);
  }

  onSnapshot(threadId: string, position: JournalPosition): void {
    const sub = this.subs.get(threadId);
    // After a reset, events strictly after the snapshot's position follow it.
    if (sub && sub.mode === "reset" && !sub.snapshotSeen && position.epoch === sub.epoch) {
      sub.snapshotSeen = true;
      if (position.seq > sub.cursor) sub.cursor = position.seq;
    }
  }

  isSubscribed(threadId: string): boolean {
    const sub = this.subs.get(threadId);
    return !!sub && (sub.historyFor === undefined || sub.historyFor !== this.core.deleteReservationFor(threadId));
  }

  // ── Live events ────────────────────────────────────────────────────────────────────────

  wake(threadId: string): void {
    const sub = this.subs.get(threadId);
    if (this.closed || !sub || sub.blocked) return;
    this.readyThreads.add(threadId);
    if (this.pumpScheduled || this.waitingWritable) return;
    this.pumpScheduled = true;
    queueMicrotask(() => {
      this.pumpScheduled = false;
      this.pump();
    });
  }

  private pump(): void {
    if (this.pumping || this.closed) return;
    this.pumping = true;
    try {
      for (const threadId of this.readyThreads) {
        if (this.view.backlogBytes() >= this.opts.highWaterBytes) {
          this.waitingWritable = true;
          this.view.whenWritable(() => {
            this.waitingWritable = false;
            this.pump();
          });
          return;
        }
        // Set iteration visits reinserted threads after threads already waiting.
        this.readyThreads.delete(threadId);
        const sub = this.subs.get(threadId);
        if (sub && this.sendNext(threadId, sub)) this.readyThreads.add(threadId);
      }
    } finally {
      this.pumping = false;
    }
  }

  /** Sends the next event or collapsed run. Returns whether this thread still has entries. */
  private sendNext(threadId: string, sub: Subscription): boolean {
    if (sub.blocked) return false;
    const thread = this.core.thread(threadId);
    if (!thread || thread.deleted) {
      this.subs.delete(threadId);
      return false;
    }
    const { entries, start, epoch, headSeq } = this.core.entriesAfter(threadId, sub.cursor);
    if (epoch !== sub.epoch || start >= entries.length) return false;
    const first = entries[start]!;
    const behind = headSeq - sub.cursor > this.opts.collapseBehind || this.view.backlogBytes() >= this.opts.highWaterBytes / 2;
    if (behind && (first.event.type === "itemDelta" || (first.event.type === "itemUpdated" && first.through === undefined))) {
      const id = eventItemId(first.event);
      const foldable = (e: JournalEntry) => (e.event.type === "itemDelta" || e.event.type === "itemUpdated") && eventItemId(e.event) === id;
      let j = start + 1;
      while (j < entries.length && foldable(entries[j]!)) j++;
      if (id && j - start >= 2) {
        const through = lastSeqOf(entries[j - 1]!);
        const item = this.core.itemStateAt(threadId, id, through);
        if (item && this.view.sendEvent({ threadId, epoch, seq: first.seq, event: { type: "itemUpdated", item, throughSeq: through } })) {
          sub.cursor = through;
          return sub.cursor < headSeq;
        }
      }
    }
    if (!this.view.sendEvent({ threadId, epoch, seq: first.seq, event: this.core.renderEvent(first, this.key) })) {
      // Keep this entry in the replay. Other subscriptions can continue on the connection.
      sub.blocked = true;
      return false;
    }
    sub.cursor = lastSeqOf(first);
    return sub.cursor < headSeq;
  }

}
