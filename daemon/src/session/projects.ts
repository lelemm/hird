// Projects the user created (docs/05-threads.md#projects), stored on the target in
// `projects.json`, and the rule that puts a thread in a project.

import * as path from "node:path";
import * as fs from "node:fs";
import type { Project, ProjectDefaultTier, ProjectRef, RepoLocation, ProjectIconRepoIdentity } from "../protocol/generated/types.js";
import { RpcError } from "../protocol/rpc.js";
import { nowIso, randomId } from "../util/fsx.js";
import type { Persistence } from "../util/persist.js";
import { recoveryJson, recoveryObject, RecoveryError } from "../util/recovery.js";

/** Where a thread runs, as the matching rule sees it. */
export interface Location {
  folder: string;
  repo?: RepoLocation | null;
}

/** Path components, by `/` or `\`, ignoring empty and `.` components. */
export function components(p: string): string[] {
  return p.split(/[\\/]+/).filter((c) => c.length > 0 && c !== ".");
}

// Placing every thread compares its folder with every project's: the same few strings are
// split again and again. Bounded: cleared when full.
const splitCache = new Map<string, readonly string[]>();
function cachedComponents(p: string): readonly string[] {
  let parts = splitCache.get(p);
  if (parts === undefined) {
    if (splitCache.size >= 4096) splitCache.clear();
    parts = components(p);
    splitCache.set(p, parts);
  }
  return parts;
}

/** Whether `inner` is `outer` or inside it, by whole components. */
export function contains(outer: string, inner: string): boolean {
  const o = cachedComponents(outer);
  const i = cachedComponents(inner);
  return o.length <= i.length && o.every((c, k) => c === i[k]);
}

/**
 * The project a thread belongs to, or null (a temporary project). First the repository rule:
 * the same repository, and the thread's path relative to its checkout's root inside the
 * project's — whichever checkout it is physically in; the deepest such project wins. Then the
 * folder rule: the deepest project whose folder contains the thread's folder.
 */
export function matchProject<P extends { folder: string; repo?: RepoLocation | null }>(projects: readonly P[], loc: Location): P | null {
  const repo = loc.repo;
  if (repo) {
    let best: P | null = null;
    let depth = -1;
    for (const p of projects) {
      if (!p.repo || path.relative(p.repo.repo, repo.repo) !== "" || !contains(p.repo.relative, repo.relative)) continue;
      const d = cachedComponents(p.repo.relative).length;
      if (d > depth) {
        best = p;
        depth = d;
      }
    }
    if (best) return best;
  }
  // A project may cover several repositories without itself being a Git checkout.
  // The shared .git directory of a linked checkout identifies its primary folder.
  const main = repo?.worktreeName && path.basename(repo.repo) === ".git" ? path.dirname(repo.repo) : null;
  let best: P | null = null;
  let depth = -1;
  for (const p of projects) {
    if (!contains(p.folder, loc.folder) && (p.repo || !main || !contains(p.folder, main))) continue;
    const d = cachedComponents(p.folder).length;
    if (d > depth) {
      best = p;
      depth = d;
    }
  }
  return best;
}

/** The `ProjectRef` a thread's summary carries: its user project, or a temporary one. */
export function projectRefFor(projects: readonly Project[], loc: Location): ProjectRef {
  const p = matchProject(projects, loc);
  if (!p) return { kind: "temporary", path: loc.folder, displayName: loc.folder };
  return userProjectRef(p);
}

/** The `ProjectRef` of one user project. */
export function userProjectRef(p: Project): ProjectRef {
  const ref: ProjectRef = { kind: "user", id: p.id, path: p.folder, displayName: p.name };
  if (p.repo) ref.repo = p.repo;
  if (p.crossTargetKey) ref.crossTargetKey = p.crossTargetKey;
  return ref;
}

/** The tiers a project's new threads may start in (P628): never `fullAccess`. */
const DEFAULT_TIERS: readonly string[] = ["harnessDefault", "ask", "auto"];

/** Whether `tier` may be stored as a project's default (P628). */
export function isProjectDefaultTier(tier: unknown): tier is ProjectDefaultTier {
  return typeof tier === "string" && DEFAULT_TIERS.includes(tier);
}

/**
 * A project as clients see it: discovery on unless the file says off (P428), and the default
 * tier always said (P628) — `harnessDefault` when none is stored, or when the file holds a value
 * this build would not store (it is never read as a more permissive tier).
 */
function wire(p: Project): Project {
  let folderMissing: boolean | undefined;
  try { folderMissing = !fs.statSync(p.folder).isDirectory(); }
  catch (e) { if ((e as NodeJS.ErrnoException).code === "ENOENT" || (e as NodeJS.ErrnoException).code === "ENOTDIR") folderMissing = true; }
  const defaultTier: ProjectDefaultTier = p.defaultTier === "ask" || p.defaultTier === "auto" ? p.defaultTier : "harnessDefault";
  return { ...p, folderMissing, discovery: p.discovery === "disabled" ? "disabled" : "enabled", defaultTier };
}

interface StoreFile {
  projects: Project[];
  /**
   * Each project's repository identity as read when the user created it or changed its folder
   * (docs/19-dashboards.md, Who may write). Never refreshed from git afterwards, so an agent that
   * edits a checkout's remote cannot change it. Not part of the wire `Project`.
   */
  recordedIdentities?: Record<string, ProjectIconRepoIdentity>;
}

export class ProjectStore {
  private data: StoreFile;
  private tail: Promise<unknown> = Promise.resolve();
  private sorted?: { data: StoreFile; projects: readonly Project[] };

  constructor(private readonly file: string, private readonly persistence: Persistence) {
    const loaded = recoveryJson<StoreFile>(file);
    if (loaded !== undefined && (!recoveryObject(loaded) || !Array.isArray(loaded.projects) || loaded.projects.some((project) =>
      !recoveryObject(project) || typeof project.id !== "string" || typeof project.name !== "string" || typeof project.folder !== "string"))) {
      throw new RecoveryError(file, "invalid project snapshot");
    }
    this.data = loaded ?? { projects: [] };
  }

  /** Every project, by name, as clients see it: `discovery` is always said (P428). */
  list(): Project[] {
    return this.byName().map(wire);
  }

  /**
   * Every project as stored, in `list()`'s order (which decides ties in `matchProject`), for
   * placing threads: no copy, no sort and no folder check per call. Rebuilt when the store
   * changes. Callers must not modify what it returns.
   */
  byName(): readonly Project[] {
    if (this.sorted?.data !== this.data) {
      this.sorted = { data: this.data, projects: [...this.data.projects].sort((a, b) => a.name.localeCompare(b.name) || a.id.localeCompare(b.id)) };
    }
    return this.sorted.projects;
  }

  /** The projects whose thread discovery is off (P428); empty, as it usually is, costs nothing. */
  discoveryOff(): Project[] {
    return this.data.projects.filter((p) => p.discovery === "disabled");
  }

  /** Turns one project's thread discovery off or on; whether anything changed. Kept in the file only when off. */
  setDiscovery(id: string, enabled: boolean): Promise<boolean> {
    return this.update((draft) => {
      const project = this.require(id, draft);
      if ((project.discovery !== "disabled") === enabled) return { changed: false, value: false };
      if (enabled) delete project.discovery;
      else project.discovery = "disabled";
      return { changed: true, value: true };
    });
  }

  /**
   * Sets the permission tier one project's new threads start in (P628); whether anything
   * changed. Kept in the file only when it is not the harness's default. Never `fullAccess`.
   */
  setDefaultTier(id: string, tier: ProjectDefaultTier): Promise<boolean> {
    if (!isProjectDefaultTier(tier)) return Promise.reject(new RpcError("invalid_params", "tier must be harnessDefault, ask or auto"));
    return this.update((draft) => {
      const project = this.require(id, draft);
      const current = project.defaultTier === "ask" || project.defaultTier === "auto" ? project.defaultTier : "harnessDefault";
      if (current === tier) return { changed: false, value: false };
      if (tier === "harnessDefault") delete project.defaultTier;
      else project.defaultTier = tier;
      return { changed: true, value: true };
    });
  }

  /**
   * The identity recorded when the user created the project or changed its folder; `undefined`
   * for a project registered before identities were recorded (it matches only itself).
   */
  recordedIdentity(id: string): ProjectIconRepoIdentity | undefined {
    return this.data.recordedIdentities?.[id];
  }

  get(id: unknown): Project | undefined {
    return typeof id === "string" ? this.data.projects.find((p) => p.id === id) : undefined;
  }

  require(id: unknown, data = this.data): Project {
    const p = typeof id === "string" ? data.projects.find((project) => project.id === id) : undefined;
    if (!p) throw new RpcError("invalid_params", `no project ${String(id)} on this target`);
    return p;
  }

  create(folder: string, name: string, repo: RepoLocation | null, crossTargetKey: string | null, iconRepoIdentity?: ProjectIconRepoIdentity): Promise<Project> {
    return this.update((draft) => {
      const p: Project = { id: randomId("pj_", 9), name, folder: path.resolve(folder), createdAt: nowIso() };
      if (repo) p.repo = repo;
      if (crossTargetKey) p.crossTargetKey = crossTargetKey;
      if (iconRepoIdentity) {
        p.iconRepoIdentity = iconRepoIdentity;
        (draft.recordedIdentities ??= {})[p.id] = iconRepoIdentity;
      }
      draft.projects.push(p);
      return { changed: true, value: wire(p) };
    });
  }

  /**
   * Renames a project. `renamedAt` notes when the name last changed, so that a hub keeping one
   * name per project across targets lets the later of two renames win (cross-machine-projects).
   * The same name again changes nothing.
   */
  rename(id: string, name: string): Promise<Project> {
    return this.update((draft) => {
      const p = this.require(id, draft);
      if (p.name === name) return { changed: false, value: wire(p) };
      p.name = name;
      p.renamedAt = nowIso();
      return { changed: true, value: wire(p) };
    });
  }

  changeFolder(id: string, folder: string, repo: RepoLocation | null, key: string | null, identity: ProjectIconRepoIdentity): Promise<Project> {
    return this.update(draft => {
      const p = this.require(id, draft);
      p.folder = folder;
      if (repo) p.repo = repo; else delete p.repo;
      if (key) p.crossTargetKey = key; else delete p.crossTargetKey;
      p.iconRepoIdentity = identity;
      // The user chose this folder: its identity is recorded again.
      (draft.recordedIdentities ??= {})[p.id] = identity;
      return { changed: true, value: wire(p) };
    });
  }

  setIconIdentity(id: string, identity: ProjectIconRepoIdentity, expectedFolder?: string): Promise<boolean> {
    return this.update(draft => {
      const p = draft.projects.find(p => p.id === id);
      if (!p || expectedFolder !== undefined && p.folder !== expectedFolder || JSON.stringify(p.iconRepoIdentity) === JSON.stringify(identity)) return { changed: false, value: false };
      p.iconRepoIdentity = identity;
      return { changed: true, value: true };
    });
  }

  setRepo(id: string, repo: RepoLocation | null, expectedFolder?: string): Promise<boolean> {
    return this.update((draft) => {
      const p = draft.projects.find((project) => project.id === id);
      if (!p || expectedFolder !== undefined && p.folder !== expectedFolder || JSON.stringify(p.repo ?? null) === JSON.stringify(repo)) return { changed: false, value: false };
      if (repo) p.repo = repo;
      else delete p.repo;
      return { changed: true, value: true };
    });
  }

  delete(id: string): Promise<void> {
    return this.update((draft) => {
      this.require(id, draft);
      draft.projects = draft.projects.filter((p) => p.id !== id);
      if (draft.recordedIdentities) delete draft.recordedIdentities[id];
      return { changed: true, value: undefined };
    });
  }

  private update<T>(edit: (draft: StoreFile) => { changed: boolean; value: T }): Promise<T> {
    const updated = this.tail.then(async () => {
      const draft: StoreFile = { projects: this.data.projects.map((project) => ({ ...project })),
        ...(this.data.recordedIdentities ? { recordedIdentities: { ...this.data.recordedIdentities } } : {}) };
      const result = edit(draft);
      if (result.changed) {
        await this.persistence.replaceStream(this.file, "projects.json", projectSnapshot(draft));
        this.data = draft;
      }
      return result.value;
    });
    this.tail = updated.catch(() => {});
    return updated;
  }
}

function* projectSnapshot(data: StoreFile): Generator<string> {
  yield '{"projects":[';
  let separator = "";
  for (const project of data.projects) {
    yield separator + JSON.stringify(project);
    separator = ",";
  }
  yield "]";
  if (data.recordedIdentities && Object.keys(data.recordedIdentities).length) yield ',"recordedIdentities":' + JSON.stringify(data.recordedIdentities);
  yield "}\n";
}
