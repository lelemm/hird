// The fake provider (kind `fake`): a harness simulator for tests and for driving a real hub
// end to end with no harness installed and no tokens spent. Drivable programmatically (the
// methods under "Test controls") and by `/fake` directives in the message text (README.md).
//
// Models, efforts, and modes here are invented and obviously fake. Nothing else in hirdd
// may hardcode a model.

import { execFile } from "node:child_process";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import type {
  AppliedSettings,
  Capability,
  InputPart,
  Item,
  ModeInfo,
  ModelInfo,
  QuestionAnswers,
  RequestResponse,
  ThreadEffective,
  TurnId,
  TurnOrigin,
  TurnStatus,
  HarnessSubagent,
  SubagentStatus,
  HarnessMaintenance,
  MaintenanceAction,
} from "../../protocol/generated/types.js";
import { Emitter } from "../../util/emitter.js";
import { nowIso, readJson, sha256Hex, writeJsonAtomic } from "../../util/fsx.js";
import type {
  ExternalControl,
  ForkOptions,
  HarnessProvider,
  ItemPage,
  MeshAttachment,
  MeshHooks,
  NativeId,
  NativeThreadInfo,
  NativeArchiveMember,
  NativeDeleteMember,
  NativeDeleteObservation,
  PageRequest,
  ScanRequest,
  ProbeResult,
  ProviderContext,
  ProviderEvent,
  ProviderFactory,
  ProviderInput,
  RaisedRequest,
  StartThreadParams,
  ThreadPage,
  TurnOverrides,
} from "../types.js";
import { chunks, parseScript, type Step } from "./script.js";
import type { Dictation, DictationEvents, DictationOptions } from "../../voice/types.js";
import { meshAgentCall } from "../agentcalls.js";
import { newer, stepOf, type MaintenanceStepCommand } from "../maintenance.js";

export const FAKE_KIND = "fake";

/** Why a fake sub-agent (D151) is read-only, as a harness provider states it. */
export const SUBAGENT_READ_ONLY = "Only the fake agent that started this sub-agent can continue it.";

const MODELS: ModelInfo[] = [
  {
    id: "fake-large",
    displayName: "Fake Large",
    description: "Invented by the fake provider. Sees images.",
    isDefault: true,
    capabilities: [
      { capability: "imageInput", support: "supported" },
      { capability: "fastMode", support: "supported" },
    ],
    efforts: [
      { id: "fake-low", displayName: "Fake low" },
      { id: "fake-high", displayName: "Fake high" },
    ],
    defaultEffort: "fake-low",
    contextWindow: 100000,
  },
  {
    id: "fake-small",
    displayName: "Fake Small",
    description: "Invented by the fake provider. Cannot see images.",
    capabilities: [
      { capability: "imageInput", support: "unsupported" },
      { capability: "fastMode", support: "unsupported" },
    ],
    efforts: [{ id: "fake-low", displayName: "Fake low" }],
    defaultEffort: "fake-low",
    contextWindow: 20000,
  },
  {
    id: "fake-mystery",
    displayName: "Fake Mystery",
    description: "Invented by the fake provider. Reports nothing about its inputs.",
  },
];

const MODES: ModeInfo[] = [
  { id: "fake-ask", displayName: "Fake: ask first", isDefault: true, autonomy: "ask", tier: "ask" },
  { id: "fake-auto", displayName: "Fake: auto", autonomy: "workspace", tier: "auto" },
];

/** `FAKE_MODES`: a JSON array of modes this instance offers instead of the two above. */
function modesFrom(raw: string | undefined): ModeInfo[] {
  if (!raw) return MODES;
  const v = JSON.parse(raw) as unknown;
  if (!Array.isArray(v) || v.some((m) => !m || typeof m.id !== "string" || typeof m.displayName !== "string")) {
    throw new Error("FAKE_MODES must be a JSON array of { id, displayName, … } modes");
  }
  return v as ModeInfo[];
}

interface StoredThread {
  info: NativeThreadInfo;
  items: Item[];
  turns: number;
  settings: AppliedSettings;
  /** Turns the harness accepted (for crash-window tests: the harness's own evidence). */
  turnLog: TurnId[];
}

interface StoreFile {
  threads: Record<string, StoredThread>;
  seq: number;
}

interface PendingRequest {
  requestId: string;
  itemId: string;
  turnId: TurnId;
  request: RaisedRequest;
  resolve: (answer: RequestResponse | null) => void;
  crashOnAnswer: boolean;
}

interface LiveTurn {
  turnId: TurnId;
  /** `/fake deaf`: an interrupt is ignored (only `forceStop` ends the turn). */
  deaf?: boolean;
  abort: AbortController;
  steered: string[];
  done: Promise<void>;
}

class Aborted extends Error {}

/** One line per attachment the provider was handed (`/fake inputs`). */
function describeInputs(input: ProviderInput): string {
  const lines = [
    ...input.images.map((i) => `image ${i.path} ${i.mediaType ?? "unknown"}`),
    ...input.files.map((f) => `file ${f.path} ${f.name}`),
  ];
  return lines.length > 0 ? `Inputs:\n${lines.join("\n")}` : "Inputs: none";
}

function sleep(ms: number, signal?: AbortSignal): Promise<void> {
  return new Promise((resolve, reject) => {
    if (signal?.aborted) return reject(new Aborted());
    const t = setTimeout(() => {
      signal?.removeEventListener("abort", onAbort);
      resolve();
    }, ms);
    const onAbort = () => {
      clearTimeout(t);
      reject(new Aborted());
    };
    signal?.addEventListener("abort", onAbort, { once: true });
  });
}

export interface FakeOptions {
  /**
   * `FAKE_HARNESS_CLI`: the name of a fake harness program on the instance's `PATH` (P633
   * tests). With it the fake offers sign-in, update and a daemon restart, reads the versions
   * from `<cli> version` (JSON `{cli, running, installed, latest}`), and runs `<cli> login`,
   * `<cli> update` and `<cli> daemon restart` — the shape of a real harness's own commands.
   */
  harnessCli?: string;
  sideChat?: boolean;
  nativeFork: boolean;
  seed: boolean;
  paceMs: number;
  status: ProbeResult["status"];
  storeDir: string;
  /** Offer `steer` (FAKE_STEER=0: a harness that cannot steer). */
  steer: boolean;
  /** Offer `userShellCommand` (P344; FAKE_USER_SHELL=0: a harness without it). */
  userShell?: boolean;
  /** Offer `forceStop` (FAKE_FORCE_STOP=0: a shared harness process hirdd cannot end). */
  forceStop: boolean;
  /** Offer `threadMoveWorkingDirectory` (FAKE_MOVE_CWD=0: a harness that cannot change a conversation's folder). */
  moveCwd?: boolean;
  /** Offer `limitReached` (P630; FAKE_LIMIT=0: a harness that does not report a limit distinctly). */
  limitReached?: boolean;
  planMode?: boolean;
  /** The modes on offer (FAKE_MODES, JSON). */
  modes?: ModeInfo[];
  /**
   * Transcription (P392; FAKE_TRANSCRIBE): `ready` offers it (16 kHz mono, scripted words),
   * `refused` reports a voice surface that is not ready, absent: none.
   */
  transcribe?: "ready" | "refused";
  /**
   * Says it can hold a voice call (`voiceCall`), so its threads may use `call_user` (FAKE_VOICE_CALL=1,
   * or HIRD_FAKE_VOICE_CALL=1 in hirdd's environment for the implicit instance). It cannot
   * actually start one: for measuring how an agent's call reaches a phone (P620).
   */
  voiceCall?: boolean;
}

/** What the fake transcribes. */
const FAKE_VOICE_FORMAT = { format: "pcm16le" as const, sampleRate: 16000, channels: 1 };

export class FakeProvider implements HarnessProvider {
  private get modes(): ModeInfo[] {
    return this.options.modes ?? MODES;
  }

  /** The mode a thread is in when none was chosen: the harness default, or none. */
  private get defaultMode(): string | null {
    return this.modes.find((m) => m.isDefault)?.id ?? null;
  }

  readonly events = new Emitter<ProviderEvent>();
  private store: StoreFile;
  private readonly storeFile: string;
  private live = new Map<NativeId, LiveTurn>();
  private requests = new Map<string, PendingRequest>();
  private external = new Map<NativeId, ExternalControl>();
  private timers = new Set<NodeJS.Timeout>();
  /** Background sub-agents still running (`/fake subagent … | background`), stopped on dispose. */
  private backgroundRuns = new Map<AbortController, Promise<void>>();
  private disposed = false;
  /** Conversations deleted here (a shared store must not bring them back). */
  private removed = new Set<NativeId>();

  // ── Test controls ──────────────────────────────────────────────────────────────────────
  /** Every input handed to the harness, in order (tests read secrets back from here). */
  /** Every input handed to it; `fast`: the fast-mode flag the turn was started with (D125). */
  readonly received: Array<{ thread: NativeId; input: ProviderInput; fast?: boolean | null; cwd?: string | null }> = [];
  /** Every `!command` handed to it (P344), with its operation id. */
  readonly shellRuns: Array<{ thread: NativeId; command: string; opId: string }> = [];
  /** Every answer handed to the harness, in full (including secrets). */
  readonly answers: Array<{ thread: NativeId; requestId: string; response: RequestResponse }> = [];
  /** The next scan fails (the instance becomes stale; no thread is removed). */
  failNextScan = false;
  /** Conversations returned by every `scanThreads` call so far (tests: early stop). */
  scannedCount = 0;
  /** Conversations looked up by id (`lookupThread`). */
  readonly lookedUp: NativeId[] = [];
  /** Threads whose harness process was ended (`forceStop`). */
  readonly forceStopped: NativeId[] = [];
  /** Called inside startTurn/startThread after the harness accepted the turn, before returning. */
  afterAccept: ((thread: NativeId, turn: TurnId) => Promise<void> | void) | null = null;
  /** The agent mesh (WP7): the hooks, each thread's attachment, and the `$` variables of `/fake mesh-*`. */
  private meshHooks: MeshHooks | null = null;
  private readonly attachments = new Map<NativeId, MeshAttachment>();
  private readonly meshVars = new Map<NativeId, { spawned: string[]; from: string | null }>();

  constructor(
    private readonly ctx: ProviderContext,
    readonly options: FakeOptions,
  ) {
    fs.mkdirSync(options.storeDir, { recursive: true, mode: 0o700 });
    this.storeFile = path.join(options.storeDir, "store.json");
    if (options.forceStop) this.forceStop = (thread) => this.forceStopImpl(thread);
    // Turns a process kept running across a hirdd restart (P385): `survivors.json`, written by
    // a test while hirdd is stopped, as a Claude Code orphan would be.
    for (const s of readJson<Array<{ native: NativeId; turnId: TurnId }>>(path.join(options.storeDir, "survivors.json")) ?? []) this.survivors.set(s.native, s.turnId);
    const existing = readJson<StoreFile>(this.storeFile);
    this.store = existing ?? { threads: {}, seq: 0 };
    if (!existing && options.seed) this.seed();
    this.save();
  }

  /**
   * Two instances may share one store (`FAKE_STORE`): take in what the other wrote — its
   * conversations and its id counter — before writing, and on a miss.
   */
  private sync(): void {
    const disk = readJson<StoreFile>(this.storeFile);
    if (!disk) return;
    for (const [k, v] of Object.entries(disk.threads ?? {})) if (!this.store.threads[k] && !this.removed.has(k)) this.store.threads[k] = v;
    this.store.seq = Math.max(this.store.seq, disk.seq ?? 0);
  }

  private save(): void {
    this.sync();
    writeJsonAtomic(this.storeFile, this.store);
  }

  private next(prefix: string): string {
    this.sync();
    this.store.seq += 1;
    return `${prefix}${this.store.seq}`;
  }

  private seed(): void {
    const t0 = new Date(Date.now() - 7 * 24 * 3600_000).toISOString();
    const add = (native: string, title: string, originKind: "interactive" | "programmatic", text: string, reply: string) => {
      this.store.threads[native] = {
        info: { native, title, preview: reply.slice(0, 80), cwd: this.ctx.home, createdAt: t0, updatedAt: t0, originKind },
        items: [
          { id: "ext-u1", turnId: "ext-t1", status: "completed", kind: "userMessage", parts: [{ type: "text", text }] },
          { id: "ext-a1", turnId: "ext-t1", status: "completed", kind: "agentMessage", text: reply },
        ],
        turns: 1,
        settings: { model: "fake-large" },
        turnLog: ["ext-t1"],
      };
    };
    add("ext-terminal-1", "Refactor the parser (started in a terminal)", "interactive", "Refactor the parser.", "Done: the parser is split into lexer and grammar.");
    add("ext-job-1", "Nightly lint (background job)", "programmatic", "Run the linter.", "Lint passed with 0 warnings.");
  }

  private thread(native: NativeId): StoredThread {
    if (!this.store.threads[native]) this.sync();
    const t = this.store.threads[native];
    if (!t) throw new Error(`fake: no conversation ${native}`);
    return t;
  }

  private emit(event: ProviderEvent): boolean {
    return this.disposed || this.events.emit(event);
  }

  private async emitWithCredit(event: ProviderEvent, signal: AbortSignal): Promise<void> {
    do {
      const persistence = this.ctx.persistence;
      if (!persistence || signal.aborted) throw new Aborted();
      await persistence.waitForCapacity(signal);
      if (signal.aborted) throw new Aborted();
    } while (!this.emit(event));
  }

  private later(ms: number, fn: () => void): void {
    const t = setTimeout(() => {
      this.timers.delete(t);
      if (!this.disposed) fn();
    }, ms);
    this.timers.add(t);
  }

  // ── HarnessProvider ────────────────────────────────────────────────────────────────────

  async probe(): Promise<ProbeResult> {
    const caps: Capability[] = [
      "threadList",
      "threadRead",
      "threadResume",
      "threadRename",
      "threadArchive",
      "threadDelete",
      "threadTakeOver",
      "threadTakeOverInterrupt",
      "followExternal",
      "streamText",
      "streamReasoning",
      "interrupt",
      "approvals",
      "userQuestions",
      "modes",
      "modelSwitch",
      "effortSwitch",
      "imageInput",
      "reasoning",
      "tokenUsage",
      "contextUsage",
      "modelList",
      "plan",
      "subagents",
      "subagentThreads",
    ];
    if (this.options.planMode) caps.push("planMode", "planModeOnStart");
    if (this.options.sideChat) caps.push("sideChat", "threadForkAtTurn");
    if (this.options.nativeFork) caps.push("threadFork");
    if (this.options.steer) caps.push("steer");
    if (this.options.userShell !== false) caps.push("userShellCommand");
    if (this.options.moveCwd !== false) caps.push("threadMoveWorkingDirectory");
    if (this.options.limitReached !== false) caps.push("limitReached");
    if (this.meshHooks) caps.push("meshTools");
    if (this.options.transcribe === "ready") caps.push("transcription");
    if (this.options.voiceCall) caps.push("voiceCall");
    const maintenance = await this.maintenanceFacts();
    caps.push(...maintenance.capabilities);
    const transcription = this.options.transcribe === "ready" ? { transcription: { format: FAKE_VOICE_FORMAT } }
      : this.options.transcribe === "refused" ? { transcription: { unavailable: "The fake transcribes only when FAKE_TRANSCRIBE=ready." } } : {};
    return {
      ...transcription,
      displayName: "Fake",
      backend: "sdk",
      harnessVersion: "fake-1.0",
      store: { key: `fake:${sha256Hex(path.resolve(this.options.storeDir)).slice(0, 16)}`, home: this.options.storeDir, account: "fake-user" },
      status: this.options.status,
      statusMessage: this.options.status === "ready" ? null : `the fake provider is configured as ${this.options.status}`,
      capabilities: caps,
      models: MODELS,
      modelsComplete: true,
      modes: this.modes,
      ...(maintenance.info ? { maintenance: maintenance.info } : {}),
    };
  }

  /** The fake harness program and the environment it runs with (`FAKE_HARNESS_CLI`). */
  private harnessCli(): { file: string; env: NodeJS.ProcessEnv } | null {
    const name = this.options.harnessCli;
    if (!name) return null;
    const env = { ...this.ctx.env, ...(this.ctx.config.env ?? {}) };
    for (const dir of (env.PATH ?? "").split(path.delimiter).filter(Boolean)) {
      const file = path.join(dir, name);
      if (fs.existsSync(file)) return { file, env };
    }
    return null;
  }

  /** `<cli> version`: `{cli, running, installed, latest}`, the shape of Codex's own versions. */
  private versions(cli: { file: string; env: NodeJS.ProcessEnv }): Promise<{ cli?: string; running?: string; installed?: string; latest?: string } | null> {
    return new Promise((resolve) => {
      execFile(cli.file, ["version"], { env: cli.env, timeout: 10_000 }, (err, stdout) => {
        try { resolve(err ? null : JSON.parse(String(stdout))); } catch { resolve(null); }
      });
    });
  }

  /** As Codex (P674): the CLI, then the daemon package, each only when older than `latest`. */
  private updateSteps(cli: { file: string; env: NodeJS.ProcessEnv }, v: { cli?: string; installed?: string; latest?: string } | null, timeoutMs: number): MaintenanceStepCommand[] {
    const name = this.options.harnessCli!;
    const steps: MaintenanceStepCommand[] = [];
    const to = (from?: string) => (v?.latest && newer(v.latest, from) ? v.latest : null);
    if (!v?.latest || !v.cli || newer(v.latest, v.cli)) {
      steps.push({ part: "cli", file: cli.file, args: ["update"], env: cli.env, display: `${name} update`, timeoutMs, from: v?.cli ?? null, to: to(v?.cli) });
    }
    if (v?.installed && (!v.latest || newer(v.latest, v.installed))) {
      steps.push({ part: "daemon", file: cli.file, args: ["daemon", "update", "--yes"], env: cli.env, display: `${name} daemon update --yes`, timeoutMs,
        from: v.installed, to: to(v.installed), interruptsWork: true });
    }
    return steps;
  }

  private timeoutMs(cli: { env: NodeJS.ProcessEnv }): number {
    return Number.parseInt(cli.env.FAKE_HARNESS_TIMEOUT_MS ?? "", 10) || 30_000;
  }

  private async maintenanceFacts(): Promise<{ capabilities: Capability[]; info: HarnessMaintenance | null }> {
    const cli = this.harnessCli();
    if (!cli) return { capabilities: [], info: null };
    const v = await this.versions(cli);
    const info: HarnessMaintenance = {
      ...(v?.cli ? { cliVersion: v.cli } : {}),
      ...(v?.installed ? { daemonPackage: v.installed } : {}),
      updateParts: this.updateSteps(cli, v, this.timeoutMs(cli)).map(stepOf),
    };
    if (v?.latest && newer(v.latest, v.cli)) info.updateAvailable = v.latest;
    if (v?.running && v.installed && newer(v.installed, v.running)) {
      info.daemonRunning = v.running;
      info.daemonInstalled = v.installed;
    }
    return { capabilities: ["harnessSignIn", "harnessUpdate", ...(v?.running ? ["harnessDaemonRestart" as const] : [])], info };
  }

  async maintenanceCommand(action: MaintenanceAction): Promise<MaintenanceStepCommand[] | null> {
    const cli = this.harnessCli();
    if (!cli) return null;
    const timeoutMs = this.timeoutMs(cli);
    const name = this.options.harnessCli!;
    switch (action) {
      case "signIn":
        // A sign-in waits for the user as long as a real one (15 minutes), whatever the update's limit.
        return [{ part: "cli", file: cli.file, args: ["login"], env: cli.env, display: `${name} login`, timeoutMs: 15 * 60_000, signIn: { userCode: /code:\s*([A-Z0-9-]+)/, acceptsCode: true } }];
      case "update":
        return this.updateSteps(cli, await this.versions(cli), timeoutMs);
      case "restartDaemon":
        return [{ part: "daemon", file: cli.file, args: ["daemon", "restart"], env: cli.env, display: `${name} daemon restart`, timeoutMs, interruptsWork: true }];
      default:
        return null;
    }
  }

  /** Dictations handed to it (P392): the language asked for and the audio bytes taken. */
  readonly dictations: Array<{ language?: string; bytes: number }> = [];

  /** A scripted dictation: one word per 3200 bytes (100 ms) of audio, the last one final. */
  startDictation(opts: DictationOptions, events: DictationEvents): Dictation {
    if (this.options.transcribe !== "ready") throw new Error("fake: transcription is not available");
    const record = { ...(opts.language ? { language: opts.language } : {}), bytes: 0 };
    this.dictations.push(record);
    let over = false;
    const words = () => Array.from({ length: Math.floor(record.bytes / 3200) }, (_, i) => `word${i + 1}`).join(" ");
    const end = (final: boolean) => {
      if (over) return;
      over = true;
      if (final) events.transcript(words(), true);
      events.ended();
    };
    return {
      audio: async (pcm) => {
        if (over) return;
        record.bytes += pcm.length;
        events.transcript(words(), false);
      },
      stop: () => end(true),
      cancel: () => end(false),
    };
  }

  async scanThreads(page: ScanRequest): Promise<ThreadPage> {
    if (this.failNextScan) {
      this.failNextScan = false;
      throw new Error("fake: the listing failed");
    }
    // Newest first by last activity, as both real harnesses can list.
    // Sub-agents (D151) are listed after their parent, outside the parents' paging and caps.
    const kids = Object.values(this.store.threads)
      .map((t) => t.info)
      .filter((i) => !!i.parent);
    let all = Object.values(this.store.threads)
      .map((t) => t.info)
      .filter((i) => !i.parent)
      .sort((a, b) => (a.updatedAt < b.updatedAt ? 1 : a.updatedAt > b.updatedAt ? -1 : a.native < b.native ? -1 : 1));
    if (page.search) all = all.filter((t) => (t.title ?? "").toLowerCase().includes(page.search!.toLowerCase()));
    const start = Number.parseInt(page.cursor ?? "0", 10) || 0;
    const size = page.limit ?? 50;
    let slice = all.slice(start, start + size);
    let more = start + size < all.length;
    // The discovery caps: stop at the first conversation too old, or once `max` were listed.
    if (page.activeSince) {
      const i = slice.findIndex((t) => t.updatedAt < page.activeSince!);
      if (i >= 0) {
        slice = slice.slice(0, i);
        more = false;
      }
    }
    if (page.max && start + slice.length >= page.max) {
      slice = slice.slice(0, Math.max(0, page.max - start));
      more = false;
    }
    this.scannedCount += slice.length;
    const parents = new Set(slice.map((t) => t.native));
    const withKids = [...slice, ...kids.filter((k) => parents.has(k.parent!))];
    return { threads: structuredClone(withKids), cursor: more ? String(start + size) : null, complete: true };
  }

  async lookupThread(native: NativeId): Promise<NativeThreadInfo | null> {
    this.lookedUp.push(native);
    const t = this.store.threads[native];
    return t ? structuredClone(t.info) : null;
  }

  async readThread(thread: NativeId, page: PageRequest): Promise<ItemPage> {
    const t = this.thread(thread);
    const start = Number.parseInt(page.cursor ?? "0", 10) || 0;
    const size = page.limit ?? 200;
    return {
      items: structuredClone(t.items.slice(start, start + size)),
      cursor: start + size < t.items.length ? String(start + size) : null,
    };
  }

  async workerSessionId(native: NativeId): Promise<string> {
    return native;
  }

  async startThread(params: StartThreadParams, input: ProviderInput): Promise<{ thread: NativeId; turn: TurnId }> {
    const native = this.next("fk-");
    if (params.beforeFirstPrompt) await params.beforeFirstPrompt(native, native);
    const failed = parseScript(input.text).steps.find((s) => s.k === "spawnFail");
    if (failed) throw new Error(failed.message);
    const now = nowIso();
    const firstText = input.text.split("\n").find((l) => l.trim() && !l.startsWith("/fake")) ?? input.text;
    this.store.threads[native] = {
      info: {
        native,
        title: firstText.slice(0, 60) || "New fake conversation",
        preview: firstText.slice(0, 80),
        cwd: params.cwd,
        model: params.model ?? "fake-large",
        createdAt: now,
        updatedAt: now,
        originKind: "programmatic",
      },
      items: [],
      turns: 0,
      settings: { model: params.model ?? "fake-large", effort: params.effort ?? null, mode: params.mode ?? this.defaultMode },
      turnLog: [],
    };
    await this.attachMeshTo(native, params.cwd, "start", params.spawnedBy ?? null);
    if (this.options.planMode && params.planMode !== undefined) this.planModes.set(native, params.planMode);
    const turn = await this.beginTurn(native, input, "user", params.fast ?? null);
    return { thread: native, turn };
  }

  private readonly planModes = new Map<NativeId, boolean>();
  async planningState(thread: NativeId): Promise<boolean | null> {
    return this.options.planMode ? this.planModes.get(thread) ?? false : null;
  }

  async startTurn(thread: NativeId, input: ProviderInput, overrides: TurnOverrides): Promise<TurnId> {
    const t = this.thread(thread);
    if (this.live.has(thread)) throw new Error("fake: a turn is already running");
    const ext = this.external.get(thread);
    // Like Claude Code and Codex: another holder does not stop a send, unless it will not let go
    // (a Claude Code background session refuses a resume).
    if (ext?.external && ext.takeOverBlocked) throw new Error(`fake: ${ext.takeOverBlocked}`);
    if (overrides.model) t.settings.model = overrides.model;
    if (overrides.effort) t.settings.effort = overrides.effort;
    if (overrides.mode) t.settings.mode = overrides.mode;
    // A moved thread (D144): the folder applies to this turn and later ones.
    if (overrides.cwd) {
      if (this.options.moveCwd === false) throw new Error("fake: this harness cannot change a conversation's working directory");
      t.info.cwd = overrides.cwd;
    }
    if (!this.attachments.has(thread)) await this.attachMeshTo(thread, t.info.cwd, "resume");
    if (this.options.planMode && overrides.planMode !== undefined) this.planModes.set(thread, overrides.planMode);
    input.beforeSend?.();
    return this.beginTurn(thread, input, input.origin, overrides.fast ?? null, overrides.cwd ?? null);
  }

  /**
   * `!command` (P344): the fake "runs" it — a `userShell` command item whose output is
   * `fake ran: <command>` (a command containing `fail` exits 1, one containing `slow` takes
   * a second, so Stop can be tested) — then answers `Answered: <command>`, in one turn.
   */
  async shellCommand(thread: NativeId, command: string, _overrides: TurnOverrides, opId: string): Promise<TurnId> {
    this.thread(thread);
    if (this.live.has(thread)) throw new Error("fake: a turn is already running");
    this.shellRuns.push({ thread, command, opId });
    const steps: Step[] = [
      ...(command.includes("slow") ? [{ k: "sleep", ms: 1000 } as Step] : []),
      { k: "tool", command, output: `fake ran: ${command}\n`, exitCode: command.includes("fail") ? 1 : 0, userShell: true } as Step,
      { k: "say", text: `Answered: ${command}` },
    ];
    const input: ProviderInput = { parts: [{ type: "text", text: `!${command}`, role: "command" } as InputPart], text: `!${command}`, images: [], files: [], origin: "user" };
    return this.beginTurn(thread, input, "user", null, null, steps);
  }

  private async beginTurn(native: NativeId, input: ProviderInput, origin: TurnOrigin, fast: boolean | null, cwd: string | null = null, given?: Step[]): Promise<TurnId> {
    const failed = given ? undefined : parseScript(input.text).steps.find((s) => s.k === "spawnFail");
    if (failed) throw new Error(failed.message);
    const t = this.thread(native);
    t.turns += 1;
    const turnId = `turn-${t.turns}`;
    t.turnLog.push(turnId);
    t.items.push({ id: `user:${turnId}`, turnId, status: "completed", kind: "userMessage", parts: input.parts });
    t.info.updatedAt = nowIso();
    this.save();
    this.received.push({ thread: native, input, fast, ...(cwd ? { cwd } : {}) });
    const lastFrom = [...(input.mesh ?? [])].reverse().find((m) => m.kind !== "notice")?.from;
    if (lastFrom) this.vars(native).from = lastFrom;
    const script = parseScript(input.text);
    if (script.steps.some((s) => s.k === "crash")) {
      // The harness has accepted the turn; hirdd dies before it can record that.
      process.kill(process.pid, "SIGKILL");
    }
    if (this.afterAccept) await this.afterAccept(native, turnId);
    const abort = new AbortController();
    const live: LiveTurn = { turnId, abort, steered: [], done: Promise.resolve() };
    this.live.set(native, live);
    // `/fake inputs` answers with what this provider was handed, so a test can see whether an
    // attachment arrived as image input or as a file path.
    const steps: Step[] = given ?? script.steps.map((s) => (s.k === "inputs" ? { k: "say", text: describeInputs(input) } : s));
    live.done = new Promise<void>((resolve) => setImmediate(resolve)).then(() =>
      this.runTurn(native, live, script.plain && !given ? [{ k: "say", text: `Echo: ${input.text}` }] : steps, origin),
    );
    return turnId;
  }

  private async runTurn(native: NativeId, live: LiveTurn, steps: Step[], origin: TurnOrigin): Promise<void> {
    const { turnId, abort } = live;
    const signal = abort.signal;
    let pace = this.options.paceMs;
    let status: TurnStatus = "completed";
    let error: string | null = null;
    let limit: { resetsAt: string | null } | null = null;
    let afterTurn: Array<() => void> = [];
    let mods: { crashOnAnswer: boolean; elsewhereMs: number | null; expireMs: number | null } = {
      crashOnAnswer: false,
      elsewhereMs: null,
      expireMs: null,
    };
    let n = 0;
    const id = (k: string) => `${turnId}-${k}${++n}`;
    this.emit({ type: "turnStarted", thread: native, turnId, origin, at: nowIso() });
    try {
      for (const step of steps) {
        if (signal.aborted) throw new Aborted();
        if (this.ctx.persistence?.inputIsSlow) await this.ctx.persistence.waitForInput(signal);
        switch (step.k) {
          case "say":
            await this.stream(native, turnId, id("msg"), "agentMessage", step.text, pace, signal);
            break;
          case "reason":
            await this.stream(native, turnId, id("rsn"), "reasoning", step.text, pace, signal);
            break;
          case "tool":
            await this.tool(native, turnId, id("tool"), step.command, step.output, step.exitCode, pace, signal, undefined, step.userShell === true);
            break;
          case "bigOutput": {
            const line = "0123456789abcdefghijklmnopqrstuvwxyz the quick brown fox jumps over the lazy dog\n";
            const out = line.repeat(Math.ceil(step.bytes / line.length)).slice(0, step.bytes);
            await this.tool(native, turnId, id("tool"), `generate ${step.bytes} bytes`, out, 0, 0, signal, 64 * 1024);
            break;
          }
          case "plan": {
            const item: Item = {
              id: id("plan"),
              turnId,
              status: "completed",
              kind: "plan",
              steps: step.steps.map((text, i) => ({ text, state: i === 0 ? "inProgress" : "pending" })),
            };
            this.record(native, item);
            this.emit({ type: "itemStarted", thread: native, item });
            this.emit({ type: "itemCompleted", thread: native, item });
            break;
          }
          case "proposePlan": {
            if (this.planModes.get(native) !== true) break;
            const event = { type: "planProposed", thread: native, turnId, nativeId: id("plan"), markdown: step.markdown } as const;
            if (!this.emit(event)) await this.emitWithCredit(event, signal);
            break;
          }
          case "planExit": {
            const request = this.commandApproval(native, "ExitPlanMode");
            await this.ask(native, turnId, request, mods, signal, true);
            mods = { crashOnAnswer: false, elsewhereMs: null, expireMs: null };
            break;
          }
          case "approve": {
            const request = this.commandApproval(native, step.command);
            const answer = await this.ask(native, turnId, request, mods, signal);
            mods = { crashOnAnswer: false, elsewhereMs: null, expireMs: null };
            const decision = answer?.requestKind === "approval" ? answer.decision : null;
            if (decision === "allow" || decision === "allowSession") {
              await this.tool(native, turnId, id("tool"), step.command, `ran ${step.command}`, 0, pace, signal);
            } else {
              const item: Item = { id: id("tool"), turnId, status: "declined", kind: "toolCall", tool: "command", title: step.command };
              this.record(native, item);
              this.emit({ type: "itemStarted", thread: native, item });
              this.emit({ type: "itemCompleted", thread: native, item });
              await this.stream(native, turnId, id("msg"), "agentMessage", answer ? "Understood, I will not run it." : "The approval went away.", pace, signal);
            }
            break;
          }
          case "ask": {
            const request: RaisedRequest = {
              requestKind: "question",
              questions: [
                {
                  id: "q1",
                  header: step.secret ? "Secret" : "Question",
                  text: step.text,
                  options: step.options.map((label) => ({ label })),
                  multiSelect: step.multi,
                  allowOther: step.options.length === 0 || !step.secret,
                  secret: step.secret,
                },
              ],
            };
            const answer = await this.ask(native, turnId, request, mods, signal);
            mods = { crashOnAnswer: false, elsewhereMs: null, expireMs: null };
            let reply: string;
            if (!answer || answer.requestKind !== "question") reply = "The question went away.";
            else {
              const a = (answer as QuestionAnswers).answers.q1;
              if (step.secret) reply = `Received the secret (${(a?.other ?? "").length} characters).`;
              else reply = `You chose: ${[...(a?.selected ?? []), ...(a?.other ? [a.other] : [])].join(", ") || "nothing"}.`;
            }
            await this.stream(native, turnId, id("msg"), "agentMessage", reply, pace, signal);
            break;
          }
          case "deaf":
            live.deaf = true;
            break;
          case "edit": {
            // A file change, as every provider reports one: unified-diff text in `output` (D86).
            const p = step.path;
            const diff = [
              `--- a/${p}`,
              `+++ b/${p}`,
              "@@ -1,4 +1,5 @@",
              " fn main() {",
              '-    println!("hello");',
              '+    let name = "fake";',
              '+    println!("hello, {name}");',
              "     run();",
              " }",
              "",
            ].join("\n");
            const itemId = id("edit");
            const started: Item = { id: itemId, turnId, status: "inProgress", kind: "toolCall", tool: "fileChange", title: `Editing ${p}`, input: { path: p } } as Item;
            this.emit({ type: "itemStarted", thread: native, item: started });
            await sleep(pace, signal);
            const done: Item = { ...started, status: "completed", title: `Edited ${p}`, output: diff } as Item;
            this.record(native, done);
            this.emit({ type: "itemCompleted", thread: native, item: done });
            break;
          }
          case "stall":
            await new Promise<never>((_, reject) => {
              if (signal.aborted) reject(new Aborted());
              signal.addEventListener("abort", () => reject(new Aborted()), { once: true });
            });
            break;
          case "sleep":
            await sleep(step.ms, signal);
            break;
          case "pace":
            pace = step.ms;
            break;
          case "fail":
            status = "failed";
            error = step.message;
            throw new Error(step.message);
          case "limit": {
            // The account's usage limit (P630): reported distinctly only by a harness that can.
            status = "failed";
            error = "You've hit your usage limit.";
            const resetsAt = step.resetSeconds === null ? null : new Date(Date.now() + step.resetSeconds * 1000).toISOString().replace(/\.\d{3}Z$/, "Z");
            if (this.options.limitReached !== false) limit = { resetsAt };
            throw new Error(error);
          }
          case "inUse":
            afterTurn.push(() => {
              this.setExternal(native, { external: true, holder: step.holder });
              if (step.ms !== null) this.later(step.ms, () => this.setExternal(native, { external: false }));
            });
            break;
          case "externalTurn":
            afterTurn.push(() => this.later(50, () => void this.runExternalTurn(native, step.text, step.ms)));
            break;
          case "harnessTurn":
            afterTurn.push(() => this.later(step.ms, () => void this.runHarnessTurn(native, step.text)));
            break;
          case "outsideThread":
            this.addOutsideThread(step.title);
            break;
          case "subagent":
            if (step.background === null) await this.runSubagent(native, step, pace, signal);
            else this.runBackgroundSubagent(native, step, pace);
            break;
          case "usage":
            this.emit({ type: "usageUpdated", thread: native, tokens: { input: 100, output: 50, total: 150 }, context: { used: 150, window: 100000 } });
            break;
          case "crash":
            break; // handled when the turn was accepted
          case "vanish":
            // Its process is gone: the turn is forgotten, and nothing says it ended.
            for (const [rid, r] of this.requests) if (r.turnId === turnId) this.requests.delete(rid);
            this.live.delete(native);
            return;
          case "crashOnAnswer":
            mods.crashOnAnswer = true;
            break;
          case "resolveElsewhere":
            mods.elsewhereMs = step.ms;
            break;
          case "expire":
            mods.expireMs = step.ms;
            break;
          case "inputs":
            break; // replaced by a `say` when the turn began
          case "mesh":
            await this.meshCall(native, turnId, id("mesh"), step, signal);
            break;
        }
        for (const s of live.steered.splice(0)) {
          await this.stream(native, turnId, id("msg"), "agentMessage", `Steered: ${s}`, pace, signal);
        }
      }
    } catch (e) {
      if (e instanceof Aborted) status = "interrupted";
      else {
        status = "failed";
        error = error ?? (e as Error).message;
      }
      afterTurn = status === "interrupted" ? [] : afterTurn;
    }
    for (const [rid, r] of this.requests) {
      if (r.turnId === turnId && this.findOwner(rid) === native) this.requests.delete(rid);
    }
    this.live.delete(native);
    const t = this.store.threads[native];
    if (t) {
      t.info.updatedAt = nowIso();
      this.save();
    }
    this.emit({
      type: "turnCompleted",
      thread: native,
      turnId,
      status,
      error,
      usage: { input: 120, output: 40, total: 160 },
      at: nowIso(),
      ...(limit && status === "failed" ? { limit } : {}),
    });
    for (const f of afterTurn) f();
  }

  private findOwner(requestId: string): NativeId | null {
    for (const [native, t] of Object.entries(this.store.threads)) {
      if (t.items.some((i) => i.kind === "request" && (i as { requestId?: string }).requestId === requestId)) return native;
    }
    return null;
  }

  private record(native: NativeId, item: Item): void {
    const t = this.store.threads[native];
    if (!t) return;
    const idx = t.items.findIndex((i) => i.id === item.id);
    if (idx >= 0) t.items[idx] = structuredClone(item);
    else t.items.push(structuredClone(item));
    this.save();
  }

  private async stream(
    native: NativeId,
    turnId: TurnId,
    itemId: string,
    kind: "agentMessage" | "reasoning",
    text: string,
    pace: number,
    signal: AbortSignal,
  ): Promise<void> {
    const field = kind === "agentMessage" ? "text" : "reasoning";
    const start: Item =
      kind === "agentMessage"
        ? { id: itemId, turnId, status: "inProgress", kind, text: "" }
        : { id: itemId, turnId, status: "inProgress", kind, reasoning: "" };
    this.emit({ type: "itemStarted", thread: native, item: start });
    let acc = "";
    for (const piece of chunks(text)) {
      if (pace > 0) await sleep(pace, signal);
      else if (signal.aborted) throw new Aborted();
      if (this.ctx.persistence?.inputIsSlow) await this.ctx.persistence.waitForInput(signal);
      acc += piece;
      const event = { type: "itemDelta", thread: native, itemId, field, delta: piece } as const;
      if (!this.emit(event)) await this.emitWithCredit(event, signal);
    }
    const done: Item = { ...start, status: "completed", ...(kind === "agentMessage" ? { text: acc } : { reasoning: acc }) } as Item;
    this.record(native, done);
    const completed = { type: "itemCompleted", thread: native, item: done } as const;
    if (!this.emit(completed)) await this.emitWithCredit(completed, signal);
  }

  private async tool(
    native: NativeId,
    turnId: TurnId,
    itemId: string,
    command: string,
    output: string,
    exitCode: number,
    pace: number,
    signal: AbortSignal,
    chunkSize?: number,
    userShell = false,
  ): Promise<void> {
    const start: Item = { id: itemId, turnId, status: "inProgress", kind: "toolCall", tool: "command", title: command, input: { command }, cwd: this.thread(native).info.cwd, output: "", ...(userShell ? { source: "userShell" } : {}) } as Item;
    this.emit({ type: "itemStarted", thread: native, item: start });
    const pieces = chunkSize ? [] as string[] : chunks(output, 2);
    if (chunkSize) for (let i = 0; i < output.length; i += chunkSize) pieces.push(output.slice(i, i + chunkSize));
    for (const piece of pieces) {
      if (pace > 0) await sleep(pace, signal);
      else if (signal.aborted) throw new Aborted();
      if (this.ctx.persistence?.inputIsSlow) await this.ctx.persistence.waitForInput(signal);
      const event = { type: "itemDelta", thread: native, itemId, field: "output", delta: piece } as const;
      if (!this.emit(event)) await this.emitWithCredit(event, signal);
    }
    const done: Item = { ...start, status: exitCode === 0 ? "completed" : "failed", output, exitCode, outputBytes: Buffer.byteLength(output) } as Item;
    // The harness's own store keeps the output; a 2 MB string in the fake's JSON store is fine.
    this.record(native, done);
    const completed = { type: "itemCompleted", thread: native, item: done } as const;
    if (!this.emit(completed)) await this.emitWithCredit(completed, signal);
  }

  private commandApproval(native: NativeId, command: string): RaisedRequest {
    return {
      requestKind: "approval",
      approvalKind: "command",
      title: `Run \`${command}\``,
      command,
      cwd: this.thread(native).info.cwd,
      reason: "The fake agent wants to run a command.",
      decisions: [
        { id: "allow", label: "Allow once", kind: "allow" },
        { id: "allowSession", label: "Allow for this session", kind: "allowSession" },
        { id: "deny", label: "Deny", kind: "deny", acceptsReason: true },
      ],
    };
  }

  private ask(
    native: NativeId,
    turnId: TurnId,
    request: RaisedRequest,
    mods: { crashOnAnswer: boolean; elsewhereMs: number | null; expireMs: number | null },
    signal: AbortSignal,
    planExit = false,
  ): Promise<RequestResponse | null> {
    const requestId = this.next("req-");
    const itemId = `${turnId}-${requestId}`;
    this.record(native, { id: itemId, turnId, status: "inProgress", kind: "request", requestId, state: "pending", blocking: true, ...request } as Item);
    return new Promise<RequestResponse | null>((resolve, reject) => {
      const onAbort = () => {
        this.requests.delete(requestId);
        reject(new Aborted());
      };
      signal.addEventListener("abort", onAbort, { once: true });
      this.requests.set(requestId, {
        requestId,
        itemId,
        turnId,
        request,
        crashOnAnswer: mods.crashOnAnswer,
        resolve: (answer) => {
          signal.removeEventListener("abort", onAbort);
          this.requests.delete(requestId);
          resolve(answer);
        },
      });
      const event = { type: "requestRaised", thread: native, turnId, requestId, request, blocking: true, mode: this.thread(native).settings.mode ?? this.defaultMode, ...(planExit ? { delegablePlanExit: true } : {}) } as const;
      const startTimers = () => {
        if (mods.elsewhereMs !== null) this.later(mods.elsewhereMs, () => this.resolveElsewhere(native, requestId));
        if (mods.expireMs !== null) this.later(mods.expireMs, () => this.expireRequest(native, requestId));
      };
      if (this.emit(event)) startTimers();
      else void this.emitWithCredit(event, signal).then(startTimers, reject);
    });
  }

  async interrupt(thread: NativeId, turn: TurnId): Promise<void> {
    const live = this.live.get(thread);
    if (!live || live.turnId !== turn) return;
    if (live.deaf) return; // a harness that does not comply
    live.abort.abort();
    await live.done;
  }

  /** Present only with `forceStop` (see the constructor). */
  forceStop?: (thread: NativeId) => Promise<void>;

  private async forceStopImpl(thread: NativeId): Promise<void> {
    this.forceStopped.push(thread);
    const live = this.live.get(thread);
    if (!live) return;
    live.abort.abort();
    await live.done;
  }

  hasPendingRequest(thread: NativeId, requestId: string): boolean {
    return this.live.get(thread)?.turnId === this.requests.get(requestId)?.turnId && this.requests.has(requestId);
  }

  async respond(thread: NativeId, requestId: string, response: RequestResponse): Promise<void> {
    const pending = this.requests.get(requestId);
    if (!pending) throw new Error(`fake: request ${requestId} is not pending`);
    this.answers.push({ thread, requestId, response });
    if (pending.crashOnAnswer) {
      // hirdd handed the answer over and dies before the harness confirms it.
      process.kill(process.pid, "SIGKILL");
    }
    this.markRequest(thread, requestId, "resolved");
    const confirmation = { type: "requestResolved", thread, requestId, by: "client", answer: response } as const;
    if (!this.emit(confirmation)) await this.emitWithCredit(confirmation, this.live.get(thread)?.abort.signal ?? new AbortController().signal);
    pending.resolve(response);
  }

  private markRequest(native: NativeId, requestId: string, state: "resolved" | "expired"): void {
    const t = this.store.threads[native];
    const item = t?.items.find((i) => i.kind === "request" && (i as { requestId?: string }).requestId === requestId);
    if (item) {
      (item as { state: string }).state = state;
      item.status = "completed";
      this.save();
    }
  }

  async openSideChat(native: NativeId, opts: { atTurn: TurnId }) {
    this.thread(native);
    if (!this.options.sideChat) throw new Error("BTW disabled on this fixture");
    return {
      ask: async (text: string, signal: AbortSignal) => {
        if (text === "wait-side") await sleep(30_000, signal);
        signal.throwIfAborted();
        return `Side at ${opts.atTurn}: ${text}`;
      },
      close() {},
    };
  }

  /** Only so `voiceCall` can be offered (FAKE_VOICE_CALL): the fake holds no call. */
  startVoiceCall(): never {
    throw new Error("The fake provider cannot hold a voice call.");
  }

  async effective(thread: NativeId): Promise<ThreadEffective> {
    const t = this.thread(thread);
    const model = MODELS.find((m) => m.id === t.settings.model) ?? MODELS[0]!;
    const image = model.capabilities?.find((c) => c.capability === "imageInput")?.support ?? "unknown";
    const descriptor = await this.probe();
    return {
      capabilities: descriptor.capabilities.filter((c) => c !== "imageInput" || image === "supported"),
      imageInput: image,
      imageFormats: image === "supported" ? ["image/png", "image/jpeg", "image/gif", "image/webp"] : [],
      efforts: model.efforts ?? [],
      modes: this.modes,
      applied: { model: t.settings.model ?? model.id, effort: t.settings.effort ?? model.defaultEffort ?? null, mode: t.settings.mode ?? this.defaultMode },
    };
  }

  async control(thread: NativeId, opts: { fresh?: boolean } = {}): Promise<ExternalControl> {
    this.controlCalls.push({ thread, fresh: opts.fresh === true });
    return this.external.get(thread) ?? { external: false };
  }

  /** "Interrupt and take over" (P387): the holder's turn ends after `holderStopMs`. */
  async interruptHolder(thread: NativeId): Promise<void> {
    this.holderInterrupts.push(thread);
    const held = this.external.get(thread);
    if (!held) return;
    const idle: ExternalControl = { ...held };
    delete idle.takeOverBlocked;
    setTimeout(() => this.external.set(thread, idle), this.holderStopMs).unref();
  }

  async runningTurn(thread: NativeId): Promise<TurnId | null> {
    return this.live.get(thread)?.turnId ?? this.survivors.get(thread) ?? null;
  }

  /** Turns that survived a hirdd restart (P385), by thread. */
  private readonly survivors = new Map<NativeId, TurnId>();

  /** A surviving turn ends: its last answer is brought in, then the turn completes. */
  finishSurvivor(native: NativeId, answer: string): void {
    const turnId = this.survivors.get(native);
    if (!turnId) throw new Error(`no surviving turn in ${native}`);
    this.survivors.delete(native);
    const item = { id: `survivor:${turnId}`, turnId, status: "completed", kind: "agentMessage", text: answer } as Item;
    this.emit({ type: "itemCompleted", thread: native, item });
    this.emit({ type: "turnCompleted", thread: native, turnId, status: "completed", error: null, usage: null, at: new Date().toISOString() });
  }

  async forkThread(thread: NativeId, opts: ForkOptions): Promise<NativeId> {
    if (!this.options.nativeFork) throw new Error("fake: native fork is disabled");
    const src = this.thread(thread);
    const native = this.next("fk-");
    if (opts.beforeFirstPrompt) await opts.beforeFirstPrompt(native, native);
    const now = nowIso();
    let items = src.items;
    const live = this.live.get(thread);
    const cut = opts.atTurn ?? null;
    if (cut) {
      const last = items.map((i) => i.turnId).lastIndexOf(cut);
      if (last >= 0) items = items.slice(0, last + 1);
    } else if (live) {
      items = items.filter((i) => i.turnId !== live.turnId);
    }
    this.store.threads[native] = {
      info: { ...src.info, native, title: `${src.info.title ?? "Conversation"} (fork)`, createdAt: now, updatedAt: now, forkedFrom: thread, cwd: opts.cwd },
      items: structuredClone(items),
      turns: src.turns,
      settings: { ...src.settings, ...(opts.model ? { model: opts.model } : {}), ...(opts.effort ? { effort: opts.effort } : {}) },
      turnLog: [],
    };
    this.save();
    return native;
  }

  async steer(thread: NativeId, turn: TurnId, input: ProviderInput): Promise<void> {
    if (!this.options.steer) throw new Error("fake: this instance cannot steer");
    this.received.push({ thread, input });
    const live = this.live.get(thread);
    if (!live || live.turnId !== turn) throw new Error("fake: that turn is not running");
    live.steered.push(input.text);
  }

  async rename(thread: NativeId, title: string): Promise<void> {
    const t = this.thread(thread);
    t.info.title = title;
    t.info.updatedAt = nowIso();
    this.save();
    this.emit({ type: "threadChanged", info: { ...t.info } });
  }

  async archive(thread: NativeId): Promise<void> {
    const t = this.thread(thread);
    t.info.archived = true;
    this.save();
    this.emit({ type: "threadChanged", info: { ...t.info } });
  }

  async inspectArchiveScope(root: NativeId): Promise<NativeArchiveMember[]> {
    const known = Object.values(this.store.threads);
    const pending = [this.thread(root)];
    const seen = new Set<NativeId>();
    const scope: NativeArchiveMember[] = [];
    while (pending.length) {
      const { info } = pending.pop()!;
      if (seen.has(info.native)) throw new Error("fake: cyclic archive scope");
      seen.add(info.native);
      scope.push({
        info: { ...info, archived: info.archived === true },
        scopeRoot: info.native,
        openReason: this.live.has(info.native) || info.subagent?.status === "running" ? "This fixture thread is running." : null,
      });
      pending.push(...known.filter(({ info: child }) => child.parent === info.native));
    }
    return scope;
  }

  async inspectDeleteScope(root: NativeId): Promise<NativeDeleteMember[]> {
    return (await this.inspectArchiveScope(root)).map((member) => ({ ...member, footprint: null }));
  }

  async observeDelete(member: NativeDeleteMember): Promise<NativeDeleteObservation> {
    const current = this.store.threads[member.info.native]?.info;
    if (!current) return { disposition: "removed" };
    if (current.createdAt !== member.info.createdAt || current.parent !== member.info.parent) {
      throw new Error("The fixture native identity changed during Delete read-back.");
    }
    return { disposition: "unchanged" };
  }

  deleteSpace() {
    return this.archiveSpace();
  }

  async archiveSpace() {
    const { sampleArchiveSpace } = await import("../../session/retention-space.js");
    return [sampleArchiveSpace(this.ctx.home, 16 * 1024)];
  }

  async unarchive(thread: NativeId): Promise<void> {
    const t = this.thread(thread);
    t.info.archived = false;
    this.save();
    this.emit({ type: "threadChanged", info: { ...t.info } });
  }

  async remove(thread: NativeId): Promise<void> {
    delete this.store.threads[thread];
    this.removed.add(thread);
    this.save();
  }

  async dispose(): Promise<void> {
    this.disposed = true;
    for (const t of this.timers) clearTimeout(t);
    this.timers.clear();
    const active = [...this.live.values()];
    for (const live of active) live.abort.abort();
    for (const a of this.backgroundRuns.keys()) a.abort();
    await Promise.all([...active.map((live) => live.done), ...this.backgroundRuns.values()]);
  }

  // ── The agent mesh ─────────────────────────────────────────────────────────────────────

  attachMesh(hooks: MeshHooks | null): void {
    this.meshHooks = hooks;
    if (!hooks) this.attachments.clear();
  }

  private async attachMeshTo(native: NativeId, cwd: string, phase: "start" | "resume", spawnedBy: string | null = null): Promise<void> {
    const att = await this.meshHooks?.open({ native, cwd, phase, ...(spawnedBy ? { spawnedBy } : {}) });
    if (att) this.attachments.set(native, att);
  }

  /** The attachment a thread's tool calls go through (tests call tools with it directly). */
  meshAttachment(native: NativeId): MeshAttachment | undefined {
    return this.attachments.get(native);
  }

  private vars(native: NativeId): { spawned: string[]; from: string | null } {
    let v = this.meshVars.get(native);
    if (!v) {
      v = { spawned: [], from: null };
      this.meshVars.set(native, v);
    }
    return v;
  }

  /** `$spawned`, `$spawned1`…, `$from` (the last agent that messaged this thread). */
  private substitute(native: NativeId, text: string): string {
    const v = this.vars(native);
    return text
      .replace(/\$spawned(\d+)/g, (_m, n: string) => v.spawned[Number(n) - 1] ?? `$spawned${n}`)
      .replace(/\$spawned\b/g, () => v.spawned.at(-1) ?? "$spawned")
      .replace(/\$from\b/g, () => v.from ?? "$from");
  }

  private meshArgs(native: NativeId, step: Extract<Step, { k: "mesh" }>): Record<string, unknown> {
    const raw = this.substitute(native, step.args);
    const kv = (text: string, bare: (w: string, out: Record<string, unknown>) => void): Record<string, unknown> => {
      const out: Record<string, unknown> = {};
      for (const w of text.split(/\s+/).filter(Boolean)) {
        const eq = w.indexOf("=");
        if (eq > 0) {
          const k = w.slice(0, eq);
          const val = w.slice(eq + 1);
          out[k] = val === "true" ? true : val === "false" ? false : /^\d+$/.test(val) && k !== "cursor" ? Number(val) : val;
        } else bare(w, out);
      }
      return out;
    };
    switch (step.form) {
      case "json":
        return raw ? (JSON.parse(raw) as Record<string, unknown>) : {};
      case "send": {
        const bar = raw.indexOf("|");
        return { to: (bar < 0 ? raw : raw.slice(0, bar)).trim(), text: bar < 0 ? "" : raw.slice(bar + 1).trim() };
      }
      case "spawn": {
        const bar = raw.indexOf("|");
        const head = bar < 0 ? "" : raw.slice(0, bar);
        const text = (bar < 0 ? raw : raw.slice(bar + 1)).trim().replace(/\\n/g, "\n");
        return { ...kv(head, () => {}), text };
      }
      case "positional": {
        const key = step.tool === "find_thread" ? "query" : step.tool === "notify_when_done" ? "to" : "thread";
        return { [key]: raw.trim() };
      }
      case "kv":
        return kv(raw, (w, out) => {
          if (step.tool === "wait") out.threads = [...((out.threads as string[]) ?? []), ...(w === "$all" ? this.vars(native).spawned : [w])];
          else if (step.tool === "list_threads") out.scope = w;
        });
    }
  }

  private async meshCall(native: NativeId, turnId: TurnId, itemId: string, step: Extract<Step, { k: "mesh" }>, signal: AbortSignal): Promise<void> {
    const att = this.attachments.get(native);
    let args: Record<string, unknown> = {};
    let output: string;
    let failed = false;
    const start: Item = { id: itemId, turnId, status: "inProgress", kind: "toolCall", tool: "mcp", title: `hird.${step.tool}`, input: {}, output: "" };
    try {
      args = this.meshArgs(native, step);
      (start as { input?: unknown }).input = args;
      this.emit({ type: "itemStarted", thread: native, item: start });
      if (!att) throw new Error("the hird tools are not attached to this thread");
      const r = await att.call({ tool: step.tool, args, meta: { threadId: native }, signal });
      output = r.text;
      failed = r.isError;
      const v = this.vars(native);
      for (const m of r.text.matchAll(/^Address: (\S+)$/gm)) v.spawned.push(m[1]!);
      const froms = [...r.text.matchAll(/\(address (\S+), id /g)];
      if (froms.length > 0) v.from = froms.at(-1)![1]!;
    } catch (e) {
      if (signal.aborted) throw new Aborted();
      output = (e as Error).message;
      failed = true;
      if (!start.input || Object.keys(args).length === 0) this.emit({ type: "itemStarted", thread: native, item: start });
    }
    if (signal.aborted) throw new Aborted();
    const call = meshAgentCall(step.tool, args, output, failed);
    const done: Item = { ...start, status: failed ? "failed" : "completed", output, ...(call ? { agentCall: call } : {}) } as Item;
    this.record(native, done);
    this.emit({ type: "itemCompleted", thread: native, item: done });
  }

  // ── Test controls ──────────────────────────────────────────────────────────────────────

  /** Marks a conversation as held (or released) by another program. */
  setExternal(native: NativeId, control: ExternalControl, opts: { quiet?: boolean } = {}): void {
    if (control.external) this.external.set(native, control);
    else this.external.delete(native);
    // Quiet: the harness changes without saying so (Claude Code's `claude agents` is polled).
    if (!opts.quiet) this.emit({ type: "controlChanged", thread: native, control });
  }

  /** Every `control` call, and whether it asked for a fresh look. */
  readonly controlCalls: Array<{ thread: NativeId; fresh: boolean }> = [];
  /** Threads whose holder `interruptHolder` was asked to interrupt. */
  readonly holderInterrupts: NativeId[] = [];
  /** How long the fake holder takes to go idle once interrupted. */
  holderStopMs = 50;

  /** Another program takes the conversation, runs a turn, and lets go after `holdMs`. */
  async runExternalTurn(native: NativeId, text: string, holdMs = 500, extra: Step[] = []): Promise<void> {
    this.setExternal(native, { external: true, holder: "fake terminal" });
    const t = this.thread(native);
    t.turns += 1;
    const turnId = `turn-${t.turns}`;
    const user: Item = { id: `user:${turnId}`, turnId, status: "completed", kind: "userMessage", parts: [{ type: "text", text: "(typed in the terminal)" }], sentFrom: { type: "outsideHird" } };
    this.record(native, user);
    const live: LiveTurn = { turnId, abort: new AbortController(), steered: [], done: Promise.resolve() };
    this.live.set(native, live);
    // The provider reports the user message of a turn hirdd did not start.
    const run = this.runTurn(native, live, [...extra, { k: "say", text }], "external");
    setImmediate(() => this.emit({ type: "itemStarted", thread: native, item: user }));
    live.done = run;
    await run;
    this.later(holdMs, () => this.setExternal(native, { external: false }));
  }

  /** The harness starts a turn of its own, with no prompt (a background task it ran finished). */
  async runHarnessTurn(native: NativeId, text: string, extra: Step[] = []): Promise<void> {
    const t = this.thread(native);
    t.turns += 1;
    const turnId = `turn-${t.turns}`;
    const live: LiveTurn = { turnId, abort: new AbortController(), steered: [], done: Promise.resolve() };
    this.live.set(native, live);
    const run = this.runTurn(native, live, [...extra, { k: "say", text }], "harness");
    live.done = run;
    await run;
  }

  /** Someone else (a terminal) answers a pending request. */
  resolveElsewhere(native: NativeId, requestId: string): void {
    const pending = this.requests.get(requestId);
    if (!pending) return;
    const answer: RequestResponse =
      pending.request.requestKind === "approval" ? { requestKind: "approval", decision: "allow" } : { requestKind: "question", answers: { q1: { other: "answered in the terminal" } } };
    this.markRequest(native, requestId, "resolved");
    this.emit({ type: "requestResolved", thread: native, requestId, by: "elsewhere", answer });
    pending.resolve(answer);
  }

  /** The harness drops a pending request without an answer. */
  expireRequest(native: NativeId, requestId: string): void {
    const pending = this.requests.get(requestId);
    if (!pending) return;
    this.markRequest(native, requestId, "expired");
    this.emit({ type: "requestExpired", thread: native, requestId });
    pending.resolve(null);
  }

  /** A conversation appears that was created outside HIRD. */
  addOutsideThread(title: string, originKind: "interactive" | "programmatic" = "interactive"): NativeId {
    const native = this.next("ext-");
    const now = nowIso();
    const info: NativeThreadInfo = { native, title, preview: title, cwd: this.ctx.home, createdAt: now, updatedAt: now, originKind };
    this.store.threads[native] = { info, items: [], turns: 0, settings: { model: "fake-large" }, turnLog: [] };
    this.save();
    this.emit({ type: "threadChanged", info });
    return native;
  }

  /**
   * One of the harness's own sub-agents (D151), stored under `parent`, with no event: as a
   * harness keeps a finished one on disk. `daysOld` sets its last activity.
   */
  addStoredSubagent(parent: NativeId, opts: { agentType?: string; title?: string; status?: SubagentStatus; daysOld?: number; reply?: string } = {}): NativeId {
    const native = `${parent}:${this.next("agent-")}`;
    const at = new Date(Date.now() - (opts.daysOld ?? 0) * 86_400_000).toISOString();
    const title = opts.title ?? "A stored sub-agent";
    this.store.threads[native] = {
      info: { native, title, preview: title, cwd: this.thread(parent).info.cwd, createdAt: at, updatedAt: at, originKind: "programmatic", parent, subagent: this.subagentInfo(native, opts.agentType ?? "general-purpose", opts.status ?? "completed") },
      items: [
        { id: `${native}-u1`, turnId: "sub-t1", status: "completed", kind: "userMessage", parts: [{ type: "text", text: title }] },
        { id: `${native}-a1`, turnId: "sub-t1", status: "completed", kind: "agentMessage", text: opts.reply ?? "Done." },
      ],
      turns: 1,
      settings: { model: "fake-small" },
      turnLog: ["sub-t1"],
    };
    this.save();
    return native;
  }

  /**
   * A background sub-agent (`| background <ms>`), as Claude Code's `run_in_background` Agent
   * call: it starts in the turn, keeps running after the turn ends, and when it finishes the
   * harness resumes the parent with a turn of its own (Claude Code's task notification).
   */
  private runBackgroundSubagent(parent: NativeId, step: Extract<Step, { k: "subagent" }>, pace: number): void {
    const abort = new AbortController();
    const task = this.runSubagent(parent, step, pace, abort.signal)
      .then(
        () => {
          if (this.disposed || this.live.has(parent)) return;
          const t = this.thread(parent);
          t.turns += 1;
          const turnId = `turn-${t.turns}`;
          t.turnLog.push(turnId);
          const live: LiveTurn = { turnId, abort: new AbortController(), steered: [], done: Promise.resolve() };
          this.live.set(parent, live);
          live.done = this.runTurn(parent, live, [{ k: "say", text: `Background agent finished: ${step.reply}` }], "external");
        },
        () => {},
      )
      .finally(() => this.backgroundRuns.delete(abort));
    this.backgroundRuns.set(abort, task.then(() => {}));
  }

  /** A fake sub-agent's description; its agent id is the part of its native id after the parent's (`agent-N`). */
  private subagentInfo(native: NativeId, agentType: string, status: SubagentStatus): HarnessSubagent {
    return { agentId: native.slice(native.lastIndexOf(":") + 1), agentType, status, readOnly: SUBAGENT_READ_ONLY };

  }

  /**
   * A sub-agent of the harness's own (D151) runs inside the parent's turn: it appears as soon
   * as it starts, streams its own turn, and is reported finished (or failed).
   */
  private async runSubagent(parent: NativeId, step: Extract<Step, { k: "subagent" }>, pace: number, signal: AbortSignal): Promise<void> {
    const native = `${parent}:${this.next("agent-")}`;
    const now = nowIso();
    const info: NativeThreadInfo = {
      native,
      title: step.description,
      preview: step.description,
      cwd: this.thread(parent).info.cwd,
      model: "fake-small",
      createdAt: now,
      updatedAt: now,
      originKind: "programmatic",
      parent,
      subagent: this.subagentInfo(native, step.agentType, "running"),
    };
    this.store.threads[native] = { info, items: [], turns: 1, settings: { model: "fake-small" }, turnLog: ["sub-t1"] };
    this.save();
    this.emit({ type: "threadChanged", info: structuredClone(info) });
    const turnId = "sub-t1";
    this.emit({ type: "turnStarted", thread: native, turnId, origin: "external", at: now });
    const user: Item = { id: `${native}-u1`, turnId, status: "completed", kind: "userMessage", parts: [{ type: "text", text: step.description }] };
    this.record(native, user);
    this.emit({ type: "itemCompleted", thread: native, item: user });
    let status: TurnStatus = step.fail ? "failed" : "completed";
    try {
      if (step.approve) {
        // A sub-agent's approval is raised on its own thread (D162), not on its parent's.
        const answer = await this.ask(native, turnId, this.commandApproval(parent, step.approve), { crashOnAnswer: false, elsewhereMs: null, expireMs: null }, signal);
        const ok = answer?.requestKind === "approval" && (answer.decision === "allow" || answer.decision === "allowSession");
        if (ok) await this.tool(native, turnId, `${native}-c1`, step.approve, `ran ${step.approve}`, 0, pace, signal);
      }
      if (step.background !== null) await sleep(step.background, signal);
      await this.stream(native, turnId, `${native}-a1`, "agentMessage", step.reply, pace, signal);
    } catch (e) {
      status = "interrupted";
      throw e;
    } finally {
      const end = this.store.threads[native];
      if (end) {
        end.info.subagent = this.subagentInfo(native, step.agentType, status === "completed" ? "completed" : status === "failed" ? "failed" : "stopped");
        end.info.updatedAt = nowIso();
        this.save();
        this.emit({ type: "turnCompleted", thread: native, turnId, status, ...(step.fail ? { error: "the sub-agent failed" } : {}), at: nowIso() });
        this.emit({ type: "threadChanged", info: structuredClone(end.info) });
      }
    }
  }

  /**
   * `n` conversations "created outside HIRD" last active `daysOld` days ago and earlier (one
   * minute apart, newest first), with no event: as a long-used harness has them on disk.
   */
  addOldThreads(n: number, daysOld: number, prefix = "old-", cwd = this.ctx.home): NativeId[] {
    const out: NativeId[] = [];
    const base = Date.now() - daysOld * 86_400_000;
    for (let i = 0; i < n; i++) {
      const native = `${prefix}${i}`;
      const at = new Date(base - i * 60_000).toISOString();
      this.store.threads[native] = { info: { native, title: `Old conversation ${i}`, preview: "", cwd, createdAt: at, updatedAt: at, originKind: "interactive" }, items: [], turns: 0, settings: { model: "fake-large" }, turnLog: [] };
      out.push(native);
    }
    this.save();
    return out;
  }

  /** Pending request ids of a conversation. */
  pendingRequests(): string[] {
    return [...this.requests.keys()];
  }

  /** Every conversation the fake harness stores (tests). */
  nativeIds(): NativeId[] {
    return Object.keys(this.store.threads);
  }

  turnLog(native: NativeId): TurnId[] {
    return [...(this.store.threads[native]?.turnLog ?? [])];
  }
}

/** The factory. Present without configuration only when `HIRD_FAKE_PROVIDER=1`. */
export const fakeProviderFactory: ProviderFactory = {
  kind: FAKE_KIND,
  implicit: (env) => env.HIRD_FAKE_PROVIDER === "1",
  create(ctx: ProviderContext): FakeProvider {
    const env = ctx.config.env ?? {};
    const status = (env.FAKE_STATUS as ProbeResult["status"] | undefined) ?? "ready";
    return new FakeProvider(ctx, {
      nativeFork: env.FAKE_NATIVE_FORK !== "0",
      seed: env.FAKE_SEED !== "0",
      paceMs: Number.parseInt(env.FAKE_PACE_MS ?? "5", 10) || 0,
      status,
      storeDir: env.FAKE_STORE ? path.resolve(env.FAKE_STORE) : path.join(ctx.stateDir, "store"),
      steer: env.FAKE_STEER !== "0",
      userShell: env.FAKE_USER_SHELL !== "0",
      forceStop: env.FAKE_FORCE_STOP !== "0",
      moveCwd: env.FAKE_MOVE_CWD !== "0",
      limitReached: env.FAKE_LIMIT !== "0",
      planMode: env.FAKE_PLAN_MODE === "1",
      sideChat: env.FAKE_BTW === "1",
      modes: modesFrom(env.FAKE_MODES),
      ...(env.FAKE_TRANSCRIBE === "ready" || env.FAKE_TRANSCRIBE === "refused" ? { transcribe: env.FAKE_TRANSCRIBE } : {}),
      voiceCall: (env.FAKE_VOICE_CALL ?? ctx.env.HIRD_FAKE_VOICE_CALL) === "1",
      ...(env.FAKE_HARNESS_CLI ? { harnessCli: env.FAKE_HARNESS_CLI } : {}),
    });
  },
  // The harness home (P300) is the fake's store folder, `FAKE_STORE`.
  home: {
    variable: "FAKE_STORE",
    defaultHome: (env) => path.join(env.HOME ?? os.homedir(), ".fake-harness"),
    storeKey: (dir) => `fake:${sha256Hex(path.resolve(dir)).slice(0, 16)}`,
  },
};

