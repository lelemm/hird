// Pull requests for threads (D119–D121): the forge service of hirdd.
//
// Everything runs here, on the target: `git` for the branch and pushing, the target's own
// `gh` (GitHub) or `az` (Azure DevOps) for the forge. The host only opens URLs.
//
// Caching and refresh (never a busy poll):
// - one entry per (checkout root, branch), shared by every thread on that branch;
// - `forge/prs` answers from the entry while it is fresh (2 min), else asks the forge; the
//   window asks for the rows it shows, again only every few minutes, and with `refresh`
//   when the user opens the row's menu (still at most every 20 s);
// - a change of the checkout's git status (a commit, a push) refreshes the entries of that
//   checkout that someone asked about in the last 30 minutes, and pushes `forge/prs/changed`;
// - a rate-limit answer pauses that host for 10 minutes; the last list is kept and served.

import * as fs from "node:fs";
import * as path from "node:path";
import type {
  Project,
  ForgeAccess,
  ForgePrCreateParams,
  ForgePrCreateResult,
  ForgePrepareResult,
  ForgePrGetResult,
  ForgePrsResult,
  ForgeRepo,
  PrSummary,
  PushState,
} from "../protocol/generated/types.js";
import { RpcError } from "../protocol/rpc.js";
import type { Core } from "../session/core.js";
import { projectFolder } from "../session/fsinfo.js";
import { NotActed } from "../session/ops.js";
import type { ThreadRuntime } from "../session/thread.js";
import { Limiter } from "../util/exec.js";
import { nowIso } from "../util/fsx.js";
import { AzureAdapter } from "./azure.js";
import { cloneRepository, type CloneDeps } from "./clone.js";
import { MeshClones } from "./mesh-clone.js";
import { ProjectsFolder } from "./projects-folder.js";
import { iconRepoIdentity } from "../session/project-icon-identity.js";
import { gitRunner } from "../session/git.js";
import { parseRemote, slugOf, webUrlOf, type ParsedRemote } from "./detect.js";
import { GithubAdapter, parseAuthHosts } from "./github.js";
import { RemoteStore } from "./remotes.js";
import { ForgeError, cliRunner, fetchHttp, type CliRunner, type ForgeAdapter, type HttpClient } from "./types.js";

export const FRESH_MS = 120_000;
export const MIN_ASK_MS = 20_000;
export const WATCH_MS = 30 * 60_000;
export const RATE_PAUSE_MS = 10 * 60_000;
const ACCESS_OK_MS = 5 * 60_000;
const ACCESS_FAIL_MS = 60_000;
const CTX_MS = 5 * 60_000;
const GIT_DEBOUNCE_MS = 3_000;

export interface ForgeOptions {
  home: string;
  env: NodeJS.ProcessEnv;
  /** This target's name as the user knows it, for reasons ("… on devbox"). */
  targetName: () => string;
  log: (line: string) => void;
  /** Runs `gh`, `az`, and `git` (tests inject a fake). */
  runner?: CliRunner;
  /** HTTPS for Azure DevOps (tests inject a fake). */
  http?: HttpClient;
  /** Clock (tests). */
  now?: () => number;
  /** The least time between two asks of the forge for one branch (tests shorten it). */
  minAskMs?: number;
  /** How long after a git change the forge is asked again (tests shorten it). */
  debounceMs?: number;
  /** How long a clone may run (tests shorten it). */
  cloneTimeoutMs?: number;
}

interface RepoCtx {
  root: string;
  remote: string;
  /** `origin/HEAD`, as the checkout knows it. */
  defaultBranch: string | null;
  origin: string | null;
  parsed: ParsedRemote | null;
  repo: ForgeRepo | null;
  adapter: ForgeAdapter | null;
  at: number;
}

interface Entry {
  root: string;
  branch: string;
  result: ForgePrsResult;
  fetchedAt: number;
  askedAt: number;
  inflight: Promise<ForgePrsResult> | null;
  timer: NodeJS.Timeout | null;
}

export interface ThreadForge {
  rt: ThreadRuntime;
  cwd: string;
  root: string;
  branch: string | null;
  ctx: RepoCtx;
}

export class Forge {
  readonly remotes: RemoteStore;
  /** The target's projects folder (cross-machine-projects). */
  readonly projectsFolder: ProjectsFolder;
  /** Clones for workers of other machines (cross-machine-projects). */
  readonly meshClones: MeshClones;
  private readonly cli: CliRunner;
  private readonly http: HttpClient;
  private readonly now: () => number;
  private readonly limiter = new Limiter(2);
  private ctxs = new Map<string, Promise<RepoCtx>>();
  private ctxAt = new Map<string, number>();
  private entries = new Map<string, Entry>();
  private accessCache = new Map<string, { access: ForgeAccess; at: number; ok: boolean }>();
  private ghHosts: { hosts: string[]; at: number } | null = null;
  private pausedUntil = new Map<string, number>();
  private closed = false;
  private unsubscribe: (() => void) | null = null;

  constructor(
    private readonly core: Core,
    private readonly opts: ForgeOptions,
  ) {
    this.remotes = new RemoteStore(opts.home, core.opts.persistence);
    this.cli = opts.runner ?? cliRunner(opts.env);
    this.http = opts.http ?? fetchHttp;
    this.now = opts.now ?? Date.now;
    this.unsubscribe = core.gitChanged.on((root) => this.onGitChanged(root));
    this.projectsFolder = new ProjectsFolder(opts.home, core.ops, (m, p) => core.broadcast(m, p));
    const git = gitRunner(opts.env);
    this.meshClones = new MeshClones({
      ...this.cloneDeps(),
      home: opts.home,
      projectsFolder: this.projectsFolder,
      registered: (identity) => {
        const found = core.projects.list().filter((p) => {
          const i = p.iconRepoIdentity;
          return i?.state === "known" && i.origin === identity.origin && i.relativeFolder === identity.relativeFolder && fs.existsSync(p.folder);
        }).map((p) => p.folder);
        const main = found.filter((f) => !f.split(/[\\/]+/).includes(".wt"));
        return (main.length ? main : found)[0] ?? null;
      },
      identityOf: (folder) => iconRepoIdentity(git, folder),
      register: async (folder, name) => { await core.createProjectAt(folder, name); },
    });
  }

  private cloneDeps(): CloneDeps {
    return {
      cli: this.cli,
      http: this.http,
      remotes: this.remotes,
      env: this.opts.env,
      githubHosts: () => this.githubHosts(),
      targetName: this.opts.targetName,
      log: this.opts.log,
      ...(this.opts.cloneTimeoutMs ? { timeoutMs: this.opts.cloneTimeoutMs } : {}),
    };
  }

  private get minAsk(): number {
    return this.opts.minAskMs ?? MIN_ASK_MS;
  }

  close(): void {
    this.closed = true;
    this.unsubscribe?.();
    for (const e of this.entries.values()) if (e.timer) clearTimeout(e.timer);
  }

  /** The protocol methods this serves. */
  methods(): Map<string, (client: unknown, p: Record<string, unknown>) => Promise<unknown>> {
    const m = new Map<string, (client: unknown, p: Record<string, unknown>) => Promise<unknown>>();
    m.set("forge/prs", (_c, p) => this.prs(threadIdOf(p), p.refresh === true));
    m.set("forge/prepare", (_c, p) => this.prepare(threadIdOf(p), typeof p.base === "string" ? p.base : undefined));
    m.set("forge/pr/create", (_c, p) => this.create(p as unknown as ForgePrCreateParams));
    m.set("forge/pr/get", (_c, p) => {
      if (typeof p.number !== "number") throw new RpcError("invalid_params", "number is required");
      return this.get(threadIdOf(p), p.number);
    });
    m.set("project/clone", (_c, p) => this.clone(p));
    for (const [k, v] of this.projectsFolder.methods()) m.set(k, v);
    return m;
  }

  // ── project/clone ─────────────────────────────────────────────────────────────────

  /**
   * Clones a repository into `parent/folderName` (signed in with the target's `gh` or `az` when
   * the URL is theirs, `clone.ts`) and creates a project there, under one operation record: a
   * repeated `opId` gets the same project, never a second clone.
   */
  clone(p: Record<string, unknown>): Promise<{ project: Project }> {
    return this.core.ops.run("project/clone", p.opId, async () => {
      if (typeof p.name !== "string" || !p.name.trim()) throw new NotActed(new RpcError("invalid_params", "name is required"));
      const resolved = projectFolder(p.parent);
      if ("error" in resolved) throw new NotActed(new RpcError("invalid_params", resolved.error));
      const parent = resolved.folder;
      const done = await cloneRepository({ url: p.url, parent, folderName: p.folderName }, this.cloneDeps());
      try {
        return await this.core.createProjectAt(done.folder, p.name);
      } catch (e) {
        // The clone is there now: this one is not "nothing happened".
        const reason = e instanceof NotActed ? e.error.message : (e as Error)?.message ?? String(e);
        throw new RpcError("internal_error", `Cloned into ${done.folder}, but the project could not be created: ${reason}`);
      }
    });
  }

  // ── Context: checkout, branch, remote, forge ─────────────────────────────────────

  private git(cwd: string, args: string[], timeoutMs = 15_000) {
    return this.cli("git", ["-C", cwd, "-c", "core.quotepath=off", ...args], { timeoutMs });
  }

  private async gitOut(cwd: string, args: string[]): Promise<string | null> {
    const r = await this.git(cwd, args);
    return r.code === 0 ? r.stdout.trim() : null;
  }

  private async githubHosts(): Promise<string[]> {
    if (this.ghHosts && this.now() - this.ghHosts.at < 10 * 60_000) return this.ghHosts.hosts;
    const r = await this.cli("gh", ["auth", "status"], { timeoutMs: 15_000 });
    // gh prints the hosts to stdout (2.45) or stderr (older builds).
    const hosts = r.failure === "ENOENT" ? [] : parseAuthHosts(`${r.stdout}\n${r.stderr}`);
    this.ghHosts = { hosts, at: this.now() };
    return hosts;
  }

  /** Resolves a thread to its checkout, branch, and forge. MCP callers can explicitly
   * select another worktree of the same repository without changing the thread. Without
   * one, the checkout is where the thread is listed: its placement (a move, `set_worktree`,
   * or `pr_create` from another checkout — pr-create-places-thread) while that folder exists,
   * else the folder it works in. */
  async forThread(threadId: string, cwdOverride?: string): Promise<ThreadForge> {
    const rt = this.core.thread(threadId);
    if (!rt || rt.deleted) throw new RpcError("thread_not_found", `no thread ${threadId}`);
    const placed = cwdOverride === undefined ? rt.record.placement?.worktree ?? null : null;
    const placedHere = !!placed && fs.existsSync(placed);
    const cwd = cwdOverride !== undefined ? path.resolve(rt.record.cwd, cwdOverride) : placedHere ? placed! : rt.record.cwd;
    if (!fs.existsSync(cwd)) throw new RpcError("invalid_params", `${cwd} no longer exists`);
    // A selected directory must be resolved by Git, not by the cached thread checkout.
    const root = cwdOverride === undefined && !placedHere
      ? rt.record.repo?.root ?? (await this.gitOut(cwd, ["rev-parse", "--show-toplevel"]))
      : await this.gitOut(cwd, ["rev-parse", "--show-toplevel"]);
    if (cwdOverride !== undefined) {
      if (!root) throw new RpcError("invalid_params", `${cwd} is not in a Git worktree.`);
      const commonDir = async (dir: string): Promise<string | null> => {
        const common = await this.gitOut(dir, ["rev-parse", "--path-format=absolute", "--git-common-dir"]);
        return common ? fs.promises.realpath(path.resolve(dir, common)).catch(() => null) : null;
      };
      const [selected, original] = await Promise.all([commonDir(root), commonDir(rt.record.cwd)]);
      if (!selected || !original || path.relative(original, selected) !== "") {
        throw new RpcError("invalid_params", `${cwd} is not a worktree of this thread's Git repository.`);
      }
    }
    if (!root) return { rt, cwd, root: cwd, branch: null, ctx: { root: cwd, remote: "origin", defaultBranch: null, origin: null, parsed: null, repo: null, adapter: null, at: this.now() } };
    const branch = (await this.gitOut(root, ["symbolic-ref", "--quiet", "--short", "HEAD"])) || null;
    return { rt, cwd, root, branch, ctx: await this.context(root) };
  }

  /** `pr_create` from another checkout (pr-create-places-thread): list the thread there, as
   * `set_worktree` would, so its row's badge shows the new pull request. Best effort: the pull
   * request exists either way. */
  async placeAfterCreate(t: ThreadForge): Promise<boolean> {
    const s = this.core.summaryOf(t.rt);
    const listedAt = s.placement?.worktree ?? t.rt.record.repo?.root ?? null;
    if (listedAt && path.resolve(listedAt) === path.resolve(t.root)) return false;
    try {
      await this.core.agentSetWorktree(t.rt, t.root);
      return true;
    } catch {
      return false;
    }
  }

  private context(root: string, fresh = false): Promise<RepoCtx> {
    const at = this.ctxAt.get(root) ?? 0;
    let p = this.ctxs.get(root);
    if (!p || fresh || this.now() - at > CTX_MS) {
      p = this.buildContext(root).catch((e) => {
        this.ctxs.delete(root);
        throw e;
      });
      this.ctxs.set(root, p);
      this.ctxAt.set(root, this.now());
    }
    return p;
  }

  private async buildContext(root: string): Promise<RepoCtx> {
    const remote = "origin";
    const origin = await this.gitOut(root, ["remote", "get-url", remote]);
    const head = await this.gitOut(root, ["symbolic-ref", "--quiet", "--short", `refs/remotes/${remote}/HEAD`]);
    const defaultBranch = head ? head.replace(new RegExp(`^${remote}/`), "") : null;
    const base: RepoCtx = { root, remote, defaultBranch, origin, parsed: null, repo: null, adapter: null, at: this.now() };
    if (!origin) return base;
    let parsed = parseRemote(origin);
    if (!parsed) parsed = parseRemote(origin, await this.githubHosts());
    if (!parsed) return base;
    base.parsed = parsed;
    const target = this.opts.targetName();
    if (parsed.kind === "github") {
      // A fork with an `upstream` remote that is its parent: pull requests go upstream.
      let owner = parsed.owner;
      let repo = parsed.repo;
      let forkOwner: string | undefined;
      const upstreamUrl = await this.gitOut(root, ["remote", "get-url", "upstream"]);
      const up = upstreamUrl ? parseRemote(upstreamUrl, [parsed.host]) : null;
      if (up && up.kind === "github" && up.host === parsed.host && slugOf(up) !== slugOf(parsed)) {
        let known = this.remotes.get<{ owner: string; repo: string } | false>(origin, "githubBase");
        if (known === undefined) {
          const parent = await GithubAdapter.parentOf(this.cli, parsed.host, parsed.owner, parsed.repo, root);
          known = parent && parent.owner.toLowerCase() === up.owner.toLowerCase() && parent.repo.toLowerCase() === up.repo.toLowerCase() ? parent : false;
          // Only remember a definite answer (gh ran and said so).
          if (parent || known === false) this.remotes.set(origin, "githubBase", known);
        }
        if (known) {
          forkOwner = parsed.owner;
          owner = known.owner;
          repo = known.repo;
        }
      }
      base.repo = { kind: "github", host: parsed.host, slug: `${owner}/${repo}`, webUrl: `https://${parsed.host}/${owner}/${repo}`, fromFork: !!forkOwner };
      base.adapter = new GithubAdapter(this.cli, { host: parsed.host, owner, repo, ...(forkOwner ? { forkOwner } : {}) }, target, root);
    } else {
      base.repo = { kind: "azureDevOps", host: parsed.host, slug: slugOf(parsed), webUrl: webUrlOf(parsed), fromFork: false };
      base.adapter = new AzureAdapter(this.cli, this.http, this.remotes, { org: parsed.org, project: parsed.project, repo: parsed.repo, remote: origin }, target, this.opts.log);
    }
    return base;
  }

  private async access(ctx: RepoCtx): Promise<ForgeAccess> {
    if (!ctx.repo || !ctx.adapter) return { capabilities: [] };
    const key = `${ctx.repo.kind}:${ctx.repo.host}:${ctx.repo.slug}`;
    const c = this.accessCache.get(key);
    if (c && this.now() - c.at < (c.ok ? ACCESS_OK_MS : ACCESS_FAIL_MS)) return { repo: ctx.repo, ...c.access };
    const a = await this.limiter.run(() => ctx.adapter!.access(), true);
    this.accessCache.set(key, { access: a, at: this.now(), ok: a.capabilities.length > 0 });
    return { repo: ctx.repo, ...a };
  }

  private forgetAccess(ctx: RepoCtx): void {
    if (ctx.repo) this.accessCache.delete(`${ctx.repo.kind}:${ctx.repo.host}:${ctx.repo.slug}`);
  }

  // ── forge/prs ────────────────────────────────────────────────────────────────────

  async prs(threadId: string, refresh = false): Promise<ForgePrsResult> {
    return this.prsFor(await this.forThread(threadId), refresh);
  }

  async prsFor(t: ThreadForge, refresh = false): Promise<ForgePrsResult> {
    if (!t.ctx.repo) return { root: t.root, ...(t.branch ? { branch: t.branch } : {}), access: { capabilities: [] }, prs: [] };
    if (!t.branch) return { root: t.root, access: await this.access(t.ctx), prs: [] };
    const e = this.entry(t.root, t.branch);
    e.askedAt = this.now();
    const age = this.now() - e.fetchedAt;
    if (e.fetchedAt > 0 && age < (refresh ? this.minAsk : FRESH_MS)) return e.result;
    return this.fetch(e, t.ctx);
  }

  private entry(root: string, branch: string): Entry {
    const key = `${root}\0${branch}`;
    let e = this.entries.get(key);
    if (!e) {
      e = { root, branch, result: { root, branch, access: { capabilities: [] }, prs: [] }, fetchedAt: 0, askedAt: 0, inflight: null, timer: null };
      this.entries.set(key, e);
    }
    return e;
  }

  private fetch(e: Entry, ctx: RepoCtx): Promise<ForgePrsResult> {
    if (e.inflight) return e.inflight;
    const p = (async () => {
      const access = await this.access(ctx);
      // A checkout created without clone may have no origin/HEAD. Ask the forge once,
      // so shared-default-branch badges can still be suppressed.
      if (!ctx.defaultBranch && access.capabilities.includes("prList")) {
        ctx.defaultBranch = await this.limiter.run(() => ctx.adapter!.defaultBranch(), true).catch(() => null);
      }
      const before = JSON.stringify(stable(e.result));
      const next: ForgePrsResult = { root: e.root, branch: e.branch, access, prs: e.result.prs, ...(ctx.defaultBranch ? { defaultBranch: ctx.defaultBranch } : {}) };
      const host = ctx.repo!.host;
      const paused = (this.pausedUntil.get(host) ?? 0) > this.now();
      if (!access.capabilities.includes("prList")) {
        next.prs = [];
      } else if (paused) {
        next.error = "The forge is rate-limiting this account; the list will be refreshed later.";
      } else {
        try {
          next.prs = await this.limiter.run(() => ctx.adapter!.list(e.branch));
        } catch (err) {
          const fe = err as ForgeError;
          if (fe.kind === "rateLimit") this.pausedUntil.set(host, this.now() + RATE_PAUSE_MS);
          if (fe.kind === "auth") this.forgetAccess(ctx);
          next.error = fe.message ?? String(err);
          this.opts.log(`forge: listing ${ctx.repo!.slug} ${e.branch} failed: ${next.error}`);
        }
      }
      next.at = nowIso();
      e.fetchedAt = this.now();
      e.result = next;
      if (JSON.stringify(stable(next)) !== before && !this.closed) this.core.broadcast("forge/prs/changed", next);
      return next;
    })().finally(() => {
      e.inflight = null;
    });
    e.inflight = p;
    return p;
  }

  private onGitChanged(root: string): void {
    if (this.closed) return;
    for (const e of this.entries.values()) {
      if (e.root !== root || this.now() - e.askedAt > WATCH_MS || e.timer) continue;
      const wait = Math.max(this.opts.debounceMs ?? GIT_DEBOUNCE_MS, this.minAsk - (this.now() - e.fetchedAt));
      e.timer = setTimeout(() => {
        e.timer = null;
        if (this.closed) return;
        void this.context(root)
          .then((ctx) => (ctx.repo ? this.fetch(e, ctx) : null))
          .catch(() => {});
      }, wait);
      e.timer.unref?.();
    }
  }

  // ── forge/prepare ────────────────────────────────────────────────────────────────

  async prepare(threadId: string, base?: string): Promise<ForgePrepareResult> {
    return this.prepareFor(await this.forThread(threadId), base);
  }

  async prepareFor(t: ThreadForge, base?: string): Promise<ForgePrepareResult> {
    const access = await this.access(t.ctx);
    const out: ForgePrepareResult = { access, branches: [], title: "", body: "", push: await this.pushState(t) };
    if (t.branch) out.branch = t.branch;
    if (!t.ctx.repo) return out;
    let def: string | null = null;
    if (access.capabilities.length > 0) def = await this.limiter.run(() => t.ctx.adapter!.defaultBranch(), true).catch(() => null);
    if (!def) {
      const local = await this.gitOut(t.root, ["symbolic-ref", "--quiet", "--short", `refs/remotes/${t.ctx.remote}/HEAD`]);
      if (local) def = local.replace(new RegExp(`^${t.ctx.remote}/`), "");
    }
    if (def) out.defaultBranch = def;
    const refs = await this.gitOut(t.root, ["for-each-ref", "--format=%(refname:short)", "--count=500", `refs/remotes/${t.ctx.remote}/`]);
    const prefix = `${t.ctx.remote}/`;
    out.branches = (refs ?? "")
      .split("\n")
      .map((s) => s.trim())
      .filter((s) => s.startsWith(prefix) && s !== `${prefix}HEAD` && s !== t.ctx.remote)
      .map((s) => s.slice(prefix.length))
      .filter((b) => b !== t.branch)
      .slice(0, 200);
    if (def && !out.branches.includes(def)) out.branches.unshift(def);
    const against = base ?? def ?? undefined;
    if (against) out.base = against;
    const fill = await this.fill(t, against);
    out.title = fill.title;
    out.body = fill.body;
    return out;
  }

  /** Title and description from the branch's commits (as `gh pr create --fill` does). */
  private async fill(t: ThreadForge, base: string | undefined): Promise<{ title: string; body: string }> {
    const range = base ? `${t.ctx.remote}/${base}..HEAD` : "-20";
    const log = await this.gitOut(t.root, ["log", "--reverse", "--no-merges", "--format=%s%x1f%b%x1e", ...(base ? [range] : ["-n", "20", "HEAD"])]);
    const commits = (log ?? "")
      .split("\x1e")
      .map((c) => c.trim())
      .filter(Boolean)
      .map((c) => {
        const [subject, body] = c.split("\x1f");
        return { subject: (subject ?? "").trim(), body: (body ?? "").trim() };
      });
    if (commits.length === 1) return { title: commits[0]!.subject, body: stripTrailers(commits[0]!.body) };
    const name = (t.branch ?? "").split("/").pop() ?? "";
    const words = name.replace(/[-_]+/g, " ").trim();
    const title = words ? words[0]!.toUpperCase() + words.slice(1) : commits[0]?.subject ?? "";
    return { title, body: commits.map((c) => `- ${c.subject}`).join("\n") };
  }

  private async pushState(t: ThreadForge): Promise<PushState> {
    if (!t.branch) return { upstream: false, ahead: 0, uncommitted: 0 };
    const upstream = await this.gitOut(t.root, ["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{upstream}"]);
    let ahead = 0;
    if (upstream) ahead = Number(await this.gitOut(t.root, ["rev-list", "--count", `${upstream}..HEAD`])) || 0;
    else {
      // No upstream: everything not on the remote at all.
      ahead = Number(await this.gitOut(t.root, ["rev-list", "--count", "HEAD", "--not", `--remotes=${t.ctx.remote}`])) || 0;
    }
    const status = await this.git(t.root, ["status", "--porcelain", "-z", "--untracked-files=normal"]);
    const uncommitted = status.code === 0 ? status.stdout.split("\0").filter((l) => /^.. /.test(l)).length : 0;
    return { upstream: !!upstream, ahead, uncommitted };
  }

  // ── forge/pr/create ──────────────────────────────────────────────────────────────

  // The resolved context is internal to MCP; the UI wire method stays thread-scoped.
  create(p: ForgePrCreateParams, context?: ThreadForge): Promise<ForgePrCreateResult> {
    return this.core.ops.run("forge/pr/create", p.opId, async () => {
      if (typeof p.threadId !== "string" || typeof p.base !== "string" || typeof p.title !== "string") {
        throw new NotActed(new RpcError("invalid_params", "threadId, base, and title are required"));
      }
      if (!p.title.trim()) throw new NotActed(new RpcError("invalid_params", "a title is required"));
      return this.createNow({ threadId: p.threadId, base: p.base, title: p.title.trim(), body: p.body ?? "", draft: !!p.draft }, context);
    });
  }

  /** Creates the pull request (pushing first when needed). Throws `outcome_unknown` when it cannot tell. */
  async createNow(req: { threadId: string; base: string; title: string; body: string; draft: boolean }, context?: ThreadForge): Promise<ForgePrCreateResult> {
    const t = context ?? await this.forThread(req.threadId).catch((e) => {
      throw new NotActed(e instanceof RpcError ? e : new RpcError("internal_error", String(e)));
    });
    const notActed = (code: string, message: string) => new NotActed(new RpcError(code, message));
    if (!t.ctx.repo) throw notActed("capability_missing", "This folder is not in a repository on a supported forge.");
    if (!t.branch) throw notActed("invalid_params", "The checkout is not on a branch (detached HEAD).");
    if (t.branch === req.base) throw notActed("invalid_params", `The pull request would merge ${t.branch} into itself.`);
    const access = await this.access(t.ctx);
    if (!access.capabilities.includes("prCreate")) throw notActed("capability_missing", access.reason ?? "Pull requests cannot be created from this target.");
    // Do not silently switch branches if a checkout changed during preparation.
    if (await this.gitOut(t.root, ["symbolic-ref", "--quiet", "--short", "HEAD"]) !== t.branch) {
      throw notActed("invalid_params", "The checkout's branch changed during PR preparation. Check the branch and try again.");
    }
    // Push first when the branch has unpushed commits or no upstream (D120).
    const push = await this.pushState(t);
    let pushed = false;
    if (!push.upstream || push.ahead > 0) {
      const r = await this.git(t.root, ["push", "-u", t.ctx.remote, t.branch], 120_000);
      if (r.code !== 0) {
        const why = r.failure === "timeout" ? "git push did not finish within 2 minutes" : (r.stderr || r.stdout).trim().split("\n").slice(-3).join(" ");
        throw notActed("forge_push_failed", `The branch could not be pushed, so no pull request was created: ${why}`);
      }
      pushed = true;
      void this.core.gitStatus.refresh(t.root, true);
    }
    const adapter = t.ctx.adapter!;
    let pr: PrSummary;
    try {
      pr = await this.limiter.run(() => adapter.create({ head: t.branch!, base: req.base, title: req.title, body: req.body, draft: req.draft }), true);
    } catch (err) {
      const fe = err as ForgeError;
      if (fe.kind !== "timeout") throw notActed("forge_failed", `The pull request was not created: ${fe.message}`);
      // It may have been created: look before saying so.
      const found = await adapter
        .list(t.branch)
        .then((l) => l.find((x) => x.state === "open" && x.title === req.title))
        .catch(() => undefined);
      if (!found) {
        throw new RpcError("outcome_unknown", "HIRD could not tell whether the pull request was created (the forge did not answer in time). It will not be created again automatically; check the branch's pull requests.", { pushed });
      }
      pr = found;
    }
    const e = this.entry(t.root, t.branch);
    e.result = { ...e.result, access, prs: [pr, ...e.result.prs.filter((x) => x.number !== pr.number)], at: nowIso() };
    delete e.result.error;
    e.fetchedAt = this.now();
    e.askedAt = this.now();
    this.core.broadcast("forge/prs/changed", e.result);
    return { pr, pushed };
  }

  // ── forge/pr/get ─────────────────────────────────────────────────────────────────

  async get(threadId: string, number: number): Promise<ForgePrGetResult> {
    const t = await this.forThread(threadId);
    const adapter = await this.adapterFor(t, "prGet");
    const d = await this.limiter.run(() => adapter.get(number), true).catch((e) => {
      throw new RpcError("forge_failed", (e as Error).message);
    });
    return { pr: d.pr, body: d.body, reviewers: d.reviewers, checks: d.checks.map((c) => ({ name: c.name, state: c.state, blocking: c.blocking, ...(c.url ? { url: c.url } : {}) })) };
  }

  /** The adapter, when `cap` is available now; otherwise the reason, as an error. */
  async adapterFor(t: ThreadForge, cap: string): Promise<ForgeAdapter> {
    if (!t.ctx.repo || !t.ctx.adapter) throw new RpcError("capability_missing", "This thread's folder is not in a repository on a supported forge (GitHub or Azure DevOps).");
    const access = await this.access(t.ctx);
    if (!access.capabilities.includes(cap as never)) throw new RpcError("capability_missing", access.reason ?? `${cap} is not available here.`);
    return t.ctx.adapter;
  }

  /** The thread's open pull request (the most recent), for tools called without a number. */
  async currentPr(t: ThreadForge): Promise<PrSummary | null> {
    if (!t.branch) return null;
    const r = await this.prsFor(t, true);
    if (!r.access.capabilities.includes("prList")) throw new RpcError("capability_missing", r.access.reason ?? "Pull requests cannot be listed from this checkout.");
    if (r.error) throw new RpcError("forge_failed", r.error);
    return r.prs.find((p) => p.state === "open") ?? r.prs[0] ?? null;
  }

  // ── Forge events for schedules (P627) ───────────────────────────────────────────

  /**
   * The repository a project's folder is in, as the PR badges see it (origin, fork's upstream,
   * GitHub Enterprise hosts `gh` knows). Null when the folder is not in a Git checkout with a
   * remote on a supported forge. `fresh` reads the remote now instead of from the cache.
   */
  async repoOfFolder(folder: string, fresh = false): Promise<{ repo: ForgeRepo; adapter: ForgeAdapter } | null> {
    const root = await this.gitOut(folder, ["rev-parse", "--show-toplevel"]);
    if (!root) return null;
    const ctx = await this.context(root, fresh);
    return ctx.repo && ctx.adapter ? { repo: ctx.repo, adapter: ctx.adapter } : null;
  }

  /**
   * One read of a schedule's forge events through the folder's GitHub adapter, under the same
   * limiter and rate-limit pause as the badges: while the host is paused, nothing is asked and
   * the pause is the error. A rate-limit answer pauses the host for everyone.
   */
  async readEvents<T>(folder: string, read: (gh: GithubAdapter, repo: ForgeRepo) => Promise<T>): Promise<T> {
    // Read afresh, not from the badges' cache: a checkout repointed or replaced at the same path
    // is another repository at once, so its first read is a new baseline (P627) and an event in
    // the old one never starts an unattended run in the new one. The cache gets the fresh copy.
    const found = await this.repoOfFolder(folder, true);
    if (!found) throw new ForgeError("The project's folder is no longer in a repository on a supported forge.");
    if (!(found.adapter instanceof GithubAdapter)) throw new ForgeError("Forge events are read only from GitHub.");
    const host = found.repo.host;
    const until = this.pausedUntil.get(host) ?? 0;
    if (until > this.now()) throw new ForgeError("GitHub is rate-limiting this account; HIRD will ask again later.", "rateLimit");
    try {
      return await this.limiter.run(() => read(found.adapter as GithubAdapter, found.repo));
    } catch (err) {
      const fe = err instanceof ForgeError ? err : new ForgeError((err as Error)?.message ?? String(err));
      if (fe.kind === "rateLimit") this.pausedUntil.set(host, this.now() + RATE_PAUSE_MS);
      throw fe;
    }
  }

  /** Runs `fn` under the forge limiter. */
  limited<T>(fn: () => Promise<T>): Promise<T> {
    return this.limiter.run(fn, true);
  }

  /** The folder for diagnostics. */
  static folderName(root: string): string {
    return path.basename(root);
  }
}

function threadIdOf(p: Record<string, unknown>): string {
  if (typeof p.threadId !== "string" || !p.threadId) throw new RpcError("invalid_params", "threadId is required");
  return p.threadId;
}

/** A result without its timestamp, to tell a real change from a re-ask. */
function stable(r: ForgePrsResult): unknown {
  const { at: _at, ...rest } = r;
  return rest;
}

function stripTrailers(body: string): string {
  return body
    .split("\n")
    .filter((l) => !/^(Co-Authored-By|Signed-off-by|Change-Id):/i.test(l.trim()))
    .join("\n")
    .trim();
}
