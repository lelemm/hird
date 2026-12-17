// Cloning a project for a worker of another machine (cross-machine-projects, the destination's
// side). The caller's `hirdd` asks, through the hub, with `mesh/query`:
//
//   cloneCheck   what is here: the projects folder, a registration of the identity, and what
//                `<projects folder>/<repository name>` holds. Read-only.
//   cloneStart   start the clone (answered at once). A repeated opId reports the same clone.
//   cloneChunk   the next bytes of the bundle the caller's machine made, when this machine
//                could not reach `origin` with its own sign-in.
//   cloneStatus  where it stands; with `cancel`, stop it.
//
// How, in order: (1) the target's `gh` / `az` sign-in (P615, `clone.ts`) — for a GitHub
// project whose `origin` is an SSH URL, over its HTTPS form, `origin` then set back; (2) the
// target's own git credentials, never interactive (`GIT_TERMINAL_PROMPT=0`, SSH
// `BatchMode=yes`); (3) a bundle from the caller's machine, cloned here, `origin` pointed back
// at the original URL so the repository identity matches. A folder already there that is the
// same repository is registered without cloning.
//
// Each clone is recorded on disk before it is acknowledged and on every change
// (`<home>/mesh-clones.json`; the bundle in `<home>/mesh-clones/<opId>.bundle`), so a repeated
// request never clones twice (invariant 10). A clone that hirdd stopped in the middle of is
// reported as uncertain, never run again.

import * as fs from "node:fs";
import * as path from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import type { CloneCheckReply, CloneState, CloneStatusReply, CloneVia, ProjectIconRepoIdentity } from "../protocol/generated/types.js";
import { RpcError } from "../protocol/rpc.js";
import { readJson, writeJsonAtomic, ensureDir, nowIso } from "../util/fsx.js";
import { iconOrigin } from "../session/project-icon-identity.js";
import { credentialFor, gitFailure, headerEnv, strictHttps, validFolderName, type CloneDeps, type Credential } from "./clone.js";

/** The most bundle bytes one `cloneChunk` carries (`CLONE_CHUNK_MAX` in hird-protocol). */
export const CLONE_CHUNK_MAX = 96 * 1024;
/** A bundle larger than this is refused. */
export const BUNDLE_MAX = 32 * 1024 * 1024 * 1024;
/** The step a clone is in while it is moved from staging into place (recovery reads it). */
const MOVING = "Moving it into place…";
/** A move refused by something holding a file (an antivirus, an indexer) is tried this often. */
const MOVE_TRIES = 5;
/** Finished clones are forgotten after this long. */
const KEEP_MS = 14 * 24 * 3600_000;

type Known = Extract<ProjectIconRepoIdentity, { state: "known" }>;

export interface CloneOp {
  opId: string;
  caller: string;
  identity: Known;
  url: string;
  name: string;
  folderName: string;
  dest: string;
  state: CloneState;
  step?: string;
  via?: CloneVia;
  folder?: string;
  error?: string;
  /** Why this machine could not clone from `origin` (kept for the caller's report). */
  originError?: string;
  received: number;
  total?: number;
  /** The clone was moved from its staging folder into `dest`: what is there is this clone's. */
  moved?: boolean;
  /** The finished clone was left in its staging folder for the user (the move failed): never swept. */
  kept?: boolean;
  createdAt: string;
  updatedAt: string;
}

export interface MeshCloneDeps extends CloneDeps {
  home: string;
  /** The projects folder, and setting it (validated; throws a readable error). */
  projectsFolder: { get(): string | null; set(folder: string): string | null };
  /** A registration of `identity` here (its main checkout), or null. */
  registered(identity: Known): string | null;
  /** The P481 identity of a folder. */
  identityOf(folder: string): Promise<ProjectIconRepoIdentity>;
  /** Registers `folder` as a project called `name`. */
  register(folder: string, name: string): Promise<void>;
  /** Moves a folder (tests make it fail); `fs.renameSync` by default. */
  rename?(from: string, to: string): void;
}

/** A relative folder that stays inside the clone: `.` or `a/b`, never absolute, `..`, or `\\`. */
export function safeRelative(rel: string): boolean {
  if (rel === ".") return true;
  if (!rel || rel.startsWith("/") || /[\\\0]/.test(rel) || /^[A-Za-z]:/.test(rel)) return false;
  return rel.split("/").every((s) => s !== "" && s !== "." && s !== "..");
}

function known(i: unknown): Known | null {
  const x = i as Known | null;
  return x && x.state === "known" && typeof x.origin === "string" && typeof x.relativeFolder === "string" && safeRelative(x.relativeFolder) ? x : null;
}

/**
 * The only transport git may use for `url`: its own scheme (an scp-like `user@host:path` is
 * ssh). A local path or `file://` — or any other transport, even one a redirect or a submodule
 * asks for — is refused, so a clone can only reach the repository the identity names.
 */
export function cloneProtocol(url: string): string[] {
  const m = /^([a-z][a-z0-9+.-]*):\/\//i.exec(url);
  const scheme = m ? m[1]!.toLowerCase() : /^[^/\\]+@[^/\\:]+:/.test(url) ? "ssh" : null;
  const allowed = scheme && ["https", "http", "ssh", "git"].includes(scheme) ? scheme : null;
  return ["-c", "protocol.allow=never", ...(allowed ? ["-c", `protocol.${allowed}.allow=always`] : [])];
}

function emptyOrMissing(dest: string): boolean {
  try {
    return fs.statSync(dest).isDirectory() && fs.readdirSync(dest).length === 0;
  } catch (e) {
    return (e as NodeJS.ErrnoException).code === "ENOENT";
  }
}

function same(a: ProjectIconRepoIdentity, origin: string): boolean {
  return a.state === "known" && a.origin === origin && a.relativeFolder === ".";
}

/** The HTTPS form of a GitHub identity's repository, for a sign-in with `gh` (or null). */
function githubHttps(identity: Known, url: string): string | null {
  if (strictHttps(url)) return null;
  const m = /^github\.com\/([A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+)$/.exec(identity.origin);
  return m ? `https://github.com/${m[1]}.git` : null;
}

export class MeshClones {
  private readonly file: string;
  private readonly bundles: string;
  private ops: Record<string, CloneOp> = {};
  private readonly running = new Map<string, AbortController>();
  /** Clones in progress, for tests. */
  readonly settled = new Map<string, Promise<void>>();

  constructor(private readonly deps: MeshCloneDeps) {
    this.file = path.join(deps.home, "mesh-clones.json");
    this.bundles = path.join(deps.home, "mesh-clones");
    let loaded: { ops?: Record<string, CloneOp> } | undefined;
    try {
      loaded = readJson<{ ops?: Record<string, CloneOp> }>(this.file);
    } catch {
      loaded = undefined;
    }
    const now = Date.now();
    for (const [id, op] of Object.entries(loaded?.ops ?? {})) {
      if (!op || typeof op !== "object") continue;
      const finished = op.state !== "running" && op.state !== "needsBundle";
      // A clone left for the user to move is kept as long as its staging folder is there, so
      // that the sweep never removes it.
      const keptThere = op.kept === true && fs.existsSync(this.stagingOf(op));
      if (finished && !keptThere && now - Date.parse(op.updatedAt) > KEEP_MS) continue;
      this.ops[id] = op;
    }
    this.recover();
  }

  /** hirdd stopped while clones were running: say what is known, never run them again. */
  private recover(): void {
    let changed = false;
    for (const op of Object.values(this.ops)) {
      if (op.state === "needsBundle") {
        const size = this.bundleSize(op.opId);
        if (size !== op.received) {
          // Keep only what was recorded as received; the caller sends the rest again.
          if (size > op.received) fs.truncateSync(this.bundleFile(op.opId), op.received);
          else op.received = size;
          changed = true;
        }
        continue;
      }
      if (op.state !== "running") continue;
      changed = true;
      // hirdd may have stopped between moving the clone into place and recording it.
      const maybeMoved = !op.moved && op.step === MOVING && !fs.existsSync(this.stagingOf(op)) && !emptyOrMissing(op.dest);
      // The staging folder is this clone's alone: an unfinished one is removed.
      this.dropStaging(op);
      const reg = this.deps.registered(op.identity);
      if (maybeMoved && !reg) {
        Object.assign(op, {
          state: "uncertain", step: undefined, updatedAt: nowIso(),
          error: `hirdd on ${this.deps.targetName()} stopped while moving the clone into ${op.dest}. It may be there: look at it, then add it as a project or delete it.`,
        });
      } else if (reg) {
        Object.assign(op, { state: "done", folder: reg, step: undefined, updatedAt: nowIso() });
      } else if (op.moved) {
        Object.assign(op, {
          state: "uncertain", step: undefined, updatedAt: nowIso(),
          error: `hirdd on ${this.deps.targetName()} stopped while adding ${op.dest} as a project. The clone is there: add it as a project, or delete it.`,
        });
      } else {
        Object.assign(op, { state: "failed", step: undefined, updatedAt: nowIso(), error: `hirdd on ${this.deps.targetName()} stopped before the clone finished; nothing was left behind.` });
      }
    }
    if (changed) this.save();
  }

  private save(): void {
    writeJsonAtomic(this.file, { ops: this.ops });
  }

  private bundleFile(opId: string): string {
    return path.join(this.bundles, `${opId.replace(/[^A-Za-z0-9_-]/g, "_")}.bundle`);
  }

  private bundleSize(opId: string): number {
    try {
      return fs.statSync(this.bundleFile(opId)).size;
    } catch {
      return 0;
    }
  }

  private dropBundle(opId: string): void {
    try { fs.rmSync(this.bundleFile(opId), { force: true }); } catch { /* best effort */ }
  }

  private reply(op: CloneOp): CloneStatusReply {
    return {
      opId: op.opId,
      state: op.state,
      ...(op.step ? { step: op.step } : {}),
      ...(op.via ? { via: op.via } : {}),
      ...(op.folder ? { folder: op.folder } : {}),
      ...(op.error ? { error: op.error } : op.state === "needsBundle" && op.originError ? { error: op.originError } : {}),
      received: op.received,
    };
  }

  private update(op: CloneOp, patch: Partial<CloneOp>): void {
    // A cancelled clone stays cancelled: work still finishing may only add why a folder was left.
    if (op.state === "cancelled" && Object.keys(patch).some((k) => k !== "error")) return;
    Object.assign(op, patch, { updatedAt: nowIso() });
    for (const k of Object.keys(patch) as (keyof CloneOp)[]) if (patch[k] === undefined) delete op[k];
    this.save();
  }

  // ── cloneCheck ─────────────────────────────────────────────────────────────────────

  async check(q: { identity?: unknown; folderName?: unknown }): Promise<CloneCheckReply> {
    const identity = known(q.identity);
    if (!identity) throw new RpcError("invalid_params", "a known repository identity is required");
    const folderName = typeof q.folderName === "string" ? q.folderName : "";
    if (!validFolderName(folderName)) throw new RpcError("invalid_params", "the folder name must be one folder, without / or \\");
    const registered = this.deps.registered(identity);
    const pf = this.deps.projectsFolder.get();
    if (!pf) return { existing: "none", ...(registered ? { registered } : {}) };
    const dest = path.join(pf, folderName);
    return { projectsFolder: pf, path: dest, existing: await this.existing(dest, identity), ...(registered ? { registered } : {}) };
  }

  private async existing(dest: string, identity: Known): Promise<"none" | "same" | "different"> {
    if (emptyOrMissing(dest)) return "none";
    if (!fs.statSync(dest, { throwIfNoEntry: false })?.isDirectory()) return "different";
    const id = await this.deps.identityOf(dest);
    if (!same(id, identity.origin)) return "different";
    return fs.existsSync(identity.relativeFolder === "." ? dest : path.join(dest, identity.relativeFolder)) ? "same" : "different";
  }

  // ── cloneStart ─────────────────────────────────────────────────────────────────────

  async start(caller: string, q: Record<string, unknown>): Promise<CloneStatusReply> {
    const opId = typeof q.opId === "string" && q.opId ? q.opId : null;
    if (!opId) throw new RpcError("invalid_params", "opId is required");
    const had = this.ops[opId];
    if (had) return this.reply(had);
    const identity = known(q.identity);
    if (!identity) throw new RpcError("invalid_params", "a known repository identity is required");
    const url = typeof q.url === "string" ? q.url.trim() : "";
    if (!url || url.startsWith("-") || /[\s\0]/.test(url)) throw new RpcError("invalid_params", "that is not a repository URL");
    // Only the repository the identity names: never a local path or another host.
    if (iconOrigin(url) !== identity.origin) throw new RpcError("invalid_params", "the URL is not the project's repository");
    const folderName = typeof q.folderName === "string" ? q.folderName : "";
    if (!validFolderName(folderName)) throw new RpcError("invalid_params", "the folder name must be one folder, without / or \\");
    const name = typeof q.name === "string" && q.name.trim() ? q.name.trim() : folderName;
    if (typeof q.projectsFolder === "string" && q.projectsFolder.trim()) this.deps.projectsFolder.set(q.projectsFolder);
    const pf = this.deps.projectsFolder.get();
    if (!pf) throw new RpcError("invalid_params", `${this.deps.targetName()} has no projects folder.`);
    const dest = path.join(pf, folderName);
    const now = nowIso();
    const op: CloneOp = {
      opId, caller, identity, url, name, folderName, dest, state: "running", step: "Starting…", received: 0,
      createdAt: now, updatedAt: now,
    };
    this.ops[opId] = op;
    this.save();
    this.sweepStaging(pf);
    this.go(op, () => this.cloneFromOrigin(op));
    return this.reply(op);
  }

  private go(op: CloneOp, work: (signal: AbortSignal) => Promise<void>): void {
    const ctl = new AbortController();
    this.running.set(op.opId, ctl);
    const p = work(ctl.signal)
      .catch((e: unknown) => {
        if (op.state === "running") this.update(op, { state: "failed", step: undefined, error: e instanceof Error ? e.message : String(e) });
      })
      .finally(() => {
        if (this.running.get(op.opId) === ctl) this.running.delete(op.opId);
        this.settled.delete(op.opId);
      });
    this.settled.set(op.opId, p);
  }

  /**
   * This clone's own working folder, beside `dest` and named by its operation: git clones into
   * it, and only a finished clone is moved into `dest` (never into a folder that something else
   * filled meanwhile). A cancel, a failure or a restart removes only this folder — never
   * `dest`, which another clone of the same project or the user may have filled.
   */
  private stagingOf(op: CloneOp): string {
    return path.join(path.dirname(op.dest), `.${op.folderName}.hird-clone-${op.opId.replace(/[^A-Za-z0-9_-]/g, "_")}`);
  }

  /** A fresh, empty staging folder (what an earlier attempt of this clone left is removed). */
  private freshStaging(op: CloneOp): string {
    const staging = this.stagingOf(op);
    fs.rmSync(staging, { recursive: true, force: true });
    fs.mkdirSync(staging, { mode: 0o700 });
    return staging;
  }

  /** Removes this clone's staging folder; false when it could not (something holds a file). */
  private dropStaging(op: CloneOp): boolean {
    try {
      fs.rmSync(this.stagingOf(op), { recursive: true, force: true, maxRetries: 3, retryDelay: 200 });
      return true;
    } catch {
      return false;
    }
  }

  /**
   * Staging folders in the projects folder that belong to no clone in progress here (a cancel
   * whose removal failed, a hirdd that stopped): removed when a new clone starts there.
   */
  private sweepStaging(projectsFolder: string): void {
    let names: string[];
    try { names = fs.readdirSync(projectsFolder); } catch { return; }
    const live = new Set(Object.values(this.ops).filter((o) => o.state === "running" || o.state === "needsBundle" || o.kept).map((o) => path.basename(this.stagingOf(o))));
    for (const name of names) {
      if (!/^\..+\.hird-clone-[A-Za-z0-9_-]+$/.test(name) || live.has(name)) continue;
      try { fs.rmSync(path.join(projectsFolder, name), { recursive: true, force: true }); } catch { /* tried again next time */ }
    }
  }

  /**
   * The clone in staging is finished: move it into `dest` if `dest` is still free. When `dest`
   * was filled meanwhile — by another clone of the same project, or the user — it is not
   * touched: the same repository there is registered instead, anything else fails this clone.
   */
  private async place(op: CloneOp, via: CloneVia): Promise<void> {
    const staging = this.stagingOf(op);
    const taken = async (): Promise<void> => {
      this.dropStaging(op);
      const existing = await this.existing(op.dest, op.identity);
      if (op.state !== "running") return;
      if (existing === "same") return this.finish(op, "registered");
      this.update(op, { state: "failed", step: undefined, error: `${op.dest} was filled on ${this.deps.targetName()} while this clone ran, and is not this repository. The clone was removed; nothing there was changed.` });
    };
    if (!emptyOrMissing(op.dest)) return taken();
    this.update(op, { step: MOVING });
    const rename = this.deps.rename ?? ((from: string, to: string) => fs.renameSync(from, to));
    let removedEmpty = false;
    let failure: unknown = null;
    for (let attempt = 1; attempt <= MOVE_TRIES; attempt++) {
      try {
        // An empty folder there is replaced; a folder that is not empty is never touched.
        if (fs.existsSync(op.dest)) {
          fs.rmdirSync(op.dest);
          removedEmpty = true;
        }
        rename(staging, op.dest);
        failure = null;
        break;
      } catch (e) {
        failure = e;
        const code = (e as NodeJS.ErrnoException).code;
        // Filled meanwhile (by another clone of the project, or the user).
        if (code === "ENOTEMPTY" || code === "EEXIST" || !emptyOrMissing(op.dest)) return taken();
        // Something holds a file for a moment (Windows: an antivirus, the indexer): the
        // move is local and changes nothing until it succeeds, so it is tried again.
        if (!(code === "EPERM" || code === "EACCES" || code === "EBUSY") || attempt === MOVE_TRIES) break;
        await delay(250 * attempt);
        if (op.state !== "running") return;
      }
    }
    if (failure) {
      // The clone is kept: it is finished, only not in place. The empty folder is put back.
      if (removedEmpty && !fs.existsSync(op.dest)) {
        try { fs.mkdirSync(op.dest); } catch { /* it is only an empty folder */ }
      }
      const why = failure instanceof Error ? failure.message : String(failure);
      this.update(op, {
        state: "uncertain", step: undefined, kept: true,
        error: `The clone is finished on ${this.deps.targetName()} in ${staging}, but it could not be moved to ${op.dest} (${why}). It was left there: move it to ${op.dest} and add it as a project, or delete it.`,
      });
      return;
    }
    this.update(op, { moved: true });
    return this.finish(op, via);
  }

  private registrationFolder(op: CloneOp): string {
    return op.identity.relativeFolder === "." ? op.dest : path.join(op.dest, ...op.identity.relativeFolder.split("/"));
  }

  /** The clone is in `op.dest`: check it is the project, then register it. */
  private async finish(op: CloneOp, via: CloneVia): Promise<void> {
    if (op.state !== "running") return;
    const id = await this.deps.identityOf(op.dest);
    // Cancelled while it was being read: nothing is registered (the cancel removes the clone).
    if (op.state !== "running") return;
    const folder = this.registrationFolder(op);
    if (!same(id, op.identity.origin) || !fs.existsSync(folder)) {
      this.update(op, {
        state: "uncertain", step: undefined,
        error: `${op.dest} was cloned on ${this.deps.targetName()}, but it is not the same repository (or lacks ${op.identity.relativeFolder}). It was left as it is: look at it there, then delete it or add it as a project.`,
      });
      return;
    }
    this.update(op, { step: "Adding it as a project…", via });
    // Already registered (another clone of the same project got there first): nothing to add.
    // A clone of this op's own, placed in another folder, is not dropped silently: the worker
    // starts in the registered one, and the answer says where the second clone is.
    const had = this.deps.registered(op.identity);
    if (had && (!op.moved || path.resolve(had) === path.resolve(folder))) {
      this.update(op, { state: "done", step: undefined, folder: had, via });
      return;
    }
    if (had) {
      this.update(op, {
        state: "done", step: undefined, folder: had, via,
        error: `${op.name} was already a project on ${this.deps.targetName()} at ${had} when this clone was placed in ${op.dest}; the worker starts at ${had}. The second clone was left in ${op.dest}: delete it, or add it as a project.`,
      });
      return;
    }
    try {
      await this.deps.register(folder, op.name);
    } catch (e) {
      this.update(op, { state: "uncertain", step: undefined, error: `Cloned into ${op.dest}, but the project could not be added: ${e instanceof Error ? e.message : String(e)}` });
      return;
    }
    this.update(op, { state: "done", step: undefined, folder, via });
    this.deps.log(`mesh clone ${op.opId}: ${op.identity.origin} → ${folder} (${via})`);
  }

  private async cloneFromOrigin(op: CloneOp): Promise<void> {
    const signal = this.running.get(op.opId)!.signal;
    // Already there?
    const existing = await this.existing(op.dest, op.identity);
    if (existing === "same") return this.finish(op, "registered");
    if (existing === "different") {
      this.update(op, { state: "failed", step: undefined, error: `${op.dest} already exists on ${this.deps.targetName()} and is not this repository.` });
      return;
    }
    fs.mkdirSync(path.dirname(op.dest), { recursive: true });
    const staging = this.stagingOf(op);
    const attempts: Array<{ url: string; credential: Credential | null; label: string }> = [];
    const https = githubHttps(op.identity, op.url);
    const credential = await credentialFor(https ?? op.url, this.deps);
    if (credential) attempts.push({ url: https ?? op.url, credential, label: credential.via === "gh" ? "gh's sign-in" : "an az token" });
    attempts.push({ url: op.url, credential: null, label: "this machine's git credentials" });
    const why: string[] = [];
    for (const a of attempts) {
      if (signal.aborted) return;
      this.update(op, { step: `Cloning with ${a.label}…` });
      this.freshStaging(op);
      const r = await this.deps.cli("git", ["-c", "core.quotepath=off", ...cloneProtocol(a.url), "clone", "--", a.url, staging], {
        timeoutMs: this.deps.timeoutMs ?? 60 * 60_000,
        maxBytes: 1024 * 1024,
        env: { GCM_INTERACTIVE: "never", GIT_TERMINAL_PROMPT: "0", GIT_SSH_COMMAND: `${this.deps.env.GIT_SSH_COMMAND ?? "ssh"} -o BatchMode=yes`, ...(a.credential ? headerEnv(a.credential, this.deps.env) : {}) },
        signal,
      });
      if (signal.aborted) return;
      if (r.failure === "ENOENT") {
        this.update(op, { state: "failed", step: undefined, error: `git is not installed on ${this.deps.targetName()}.` });
        return;
      }
      if (r.code === 0) {
        if (a.url !== op.url) {
          const set = await this.deps.cli("git", ["-C", staging, "remote", "set-url", "origin", op.url], { timeoutMs: 15_000 });
          if (signal.aborted) return;
          if (set.code !== 0) {
            this.dropStaging(op);
            this.update(op, { state: "failed", step: undefined, error: `The clone's origin could not be set to ${op.url} on ${this.deps.targetName()}: ${gitFailure(set.stderr)}. The clone was removed.` });
            return;
          }
        }
        return this.place(op, a.credential ? a.credential.via : "git");
      }
      // What git fetched before it failed is this clone's own: removed.
      this.dropStaging(op);
      why.push(`${a.label}: ${r.failure === "timeout" ? "took too long" : gitFailure(r.stderr)}`);
    }
    this.update(op, { state: "needsBundle", step: `Waiting for the repository from the caller's machine…`, originError: `${this.deps.targetName()} could not reach ${op.url} (${why.join("; ")})` });
  }

  // ── cloneChunk ─────────────────────────────────────────────────────────────────────

  async chunk(q: Record<string, unknown>): Promise<CloneStatusReply> {
    const op = typeof q.opId === "string" ? this.ops[q.opId] : undefined;
    if (!op) throw new RpcError("invalid_params", "no such clone here");
    if (op.state !== "needsBundle") return this.reply(op);
    const offset = typeof q.offset === "number" && Number.isSafeInteger(q.offset) && q.offset >= 0 ? q.offset : -1;
    const total = typeof q.total === "number" && Number.isSafeInteger(q.total) && q.total > 0 ? q.total : -1;
    if (offset < 0 || total < 0) throw new RpcError("invalid_params", "offset and total are required");
    if (total > BUNDLE_MAX) {
      this.update(op, { state: "failed", step: undefined, error: `The repository is too large to send (${Math.round(total / 1e9)} GB).` });
      this.dropBundle(op.opId);
      return this.reply(op);
    }
    if (op.total !== undefined && op.total !== total) throw new RpcError("invalid_params", "the bundle's size changed");
    // A chunk already received is acknowledged again; one beyond what was received is not
    // taken: the answer's `received` says where to go on from.
    if (offset !== op.received) return this.reply(op);
    const data = Buffer.from(typeof q.data === "string" ? q.data : "", "base64");
    if (data.length === 0 || data.length > CLONE_CHUNK_MAX || offset + data.length > total) throw new RpcError("invalid_params", "a chunk must hold 1 to 98304 bytes within the bundle");
    ensureDir(this.bundles);
    const fd = fs.openSync(this.bundleFile(op.opId), offset === 0 ? "w" : "r+", 0o600);
    try {
      fs.writeSync(fd, data, 0, data.length, offset);
      fs.fsyncSync(fd);
    } finally {
      fs.closeSync(fd);
    }
    const received = offset + data.length;
    if (received < total) {
      this.update(op, { received, total, step: `Receiving the repository: ${received} of ${total} bytes…` });
      return this.reply(op);
    }
    this.update(op, { received, total, state: "running", step: "Cloning from the bundle…" });
    this.go(op, (signal) => this.cloneFromBundle(op, signal));
    return this.reply(op);
  }

  private async cloneFromBundle(op: CloneOp, signal: AbortSignal): Promise<void> {
    const bundle = this.bundleFile(op.opId);
    const staging = this.freshStaging(op);
    // LFS objects are not in a bundle: check out their pointers instead of fetching them. The
    // bundle is a local file of this clone's own; no other transport is let through.
    const r = await this.deps.cli("git", ["-c", "core.quotepath=off", "-c", "protocol.allow=never", "-c", "protocol.file.allow=always", "clone", "--", bundle, staging], {
      timeoutMs: this.deps.timeoutMs ?? 60 * 60_000, maxBytes: 1024 * 1024,
      env: { GIT_TERMINAL_PROMPT: "0", GIT_LFS_SKIP_SMUDGE: "1" }, signal,
    });
    if (signal.aborted) return;
    if (r.code !== 0) {
      this.dropBundle(op.opId);
      this.dropStaging(op);
      this.update(op, { state: "failed", step: undefined, error: `The bundle could not be cloned on ${this.deps.targetName()}: ${gitFailure(r.stderr)}` });
      return;
    }
    this.dropBundle(op.opId);
    const set = await this.deps.cli("git", ["-C", staging, "remote", "set-url", "origin", op.url], { timeoutMs: 15_000 });
    if (signal.aborted) return;
    if (set.code !== 0) {
      this.dropStaging(op);
      this.update(op, { state: "failed", step: undefined, error: `The clone's origin could not be set to ${op.url} on ${this.deps.targetName()}: ${gitFailure(set.stderr)}. The clone was removed.` });
      return;
    }
    return this.place(op, "bundle");
  }

  // ── cloneStatus ────────────────────────────────────────────────────────────────────

  status(q: Record<string, unknown>): CloneStatusReply {
    const op = typeof q.opId === "string" ? this.ops[q.opId] : undefined;
    if (!op) throw new RpcError("invalid_params", "no such clone here");
    if (q.cancel === true) this.cancel(op);
    return this.reply(op);
  }

  private cancel(op: CloneOp): void {
    if (op.state !== "running" && op.state !== "needsBundle") return;
    // Once the clone is in place it is let finish: registering is the last step and quick.
    if (op.moved || op.step === "Adding it as a project…") return;
    this.running.get(op.opId)?.abort();
    this.running.delete(op.opId);
    this.dropBundle(op.opId);
    this.update(op, { state: "cancelled", step: undefined });
    // Only this clone's own staging folder is removed, once git has stopped; `dest` is never
    // touched (another clone of the project, or the user, may have filled it).
    const work = this.settled.get(op.opId);
    const drop = () => {
      if (!this.dropStaging(op)) {
        this.update(op, { error: `${this.stagingOf(op)} could not be removed on ${this.deps.targetName()} (something still holds a file there); it is removed when the next clone starts there, or delete it.` });
      }
    };
    if (work) void work.then(drop);
    else drop();
  }

  /** For tests. */
  op(opId: string): Readonly<CloneOp> | undefined {
    return this.ops[opId];
  }
}
