// The target's projects folder (cross-machine-projects): where HIRD clones a project that is
// not on this machine yet (`<projects folder>/<repository name>`), and where Create project's
// "Clone into" starts. Stored on the target, empty until the user sets it — in Settings ›
// Targets, or in an agent's permission prompt that asked for it.
//
//   <home>/projects-folder.json   { "folder": "/home/me/src" }, written atomically.

import * as path from "node:path";
import { RpcError } from "../protocol/rpc.js";
import { projectFolder } from "../session/fsinfo.js";
import { NotActed, type OpLog } from "../session/ops.js";
import { readJson, writeJsonAtomic } from "../util/fsx.js";

export class ProjectsFolder {
  private readonly file: string;
  private folder: string | null;

  constructor(
    home: string,
    private readonly ops: Pick<OpLog, "run">,
    private readonly broadcast: (method: string, params: unknown) => void,
  ) {
    this.file = path.join(home, "projects-folder.json");
    let loaded: { folder?: unknown } | undefined;
    try {
      loaded = readJson<{ folder?: unknown }>(this.file);
    } catch {
      loaded = undefined;
    }
    this.folder = typeof loaded?.folder === "string" && path.isAbsolute(loaded.folder) ? loaded.folder : null;
  }

  /** The folder, absolute, or null when not set. */
  get(): string | null {
    return this.folder;
  }

  /**
   * Sets (or, with an empty value, clears) the folder: it must exist and be a folder here.
   * Written to disk before it is reported, then told to every window.
   */
  set(requested: unknown): string | null {
    let next: string | null = null;
    if (typeof requested === "string" && requested.trim()) {
      const resolved = projectFolder(requested);
      if ("error" in resolved) throw new NotActed(new RpcError("invalid_params", resolved.error));
      next = resolved.folder;
    } else if (requested !== undefined && requested !== null && typeof requested !== "string") {
      throw new NotActed(new RpcError("invalid_params", "folder must be a string"));
    }
    if (next !== this.folder) {
      writeJsonAtomic(this.file, next ? { folder: next } : {});
      this.folder = next;
      this.broadcast("target/projectsFolderChanged", next ? { folder: next } : {});
    }
    return next;
  }

  methods(): Map<string, (client: unknown, p: Record<string, unknown>) => Promise<unknown>> {
    const m = new Map<string, (client: unknown, p: Record<string, unknown>) => Promise<unknown>>();
    m.set("target/projectsFolder", async () => (this.folder ? { folder: this.folder } : {}));
    m.set("target/setProjectsFolder", (_c, p) => this.ops.run("target/setProjectsFolder", p.opId, async () => {
      const folder = this.set(p.folder);
      return folder ? { folder } : {};
    }));
    return m;
  }
}
