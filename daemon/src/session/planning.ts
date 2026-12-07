import { readFile } from "node:fs/promises";
import * as path from "node:path";
import type { Persistence } from "../util/persist.js";
import type { PlanRevision } from "../protocol/generated/types.js";

export interface StoredPlan extends PlanRevision {
  nativeId: string;
  markdown: string;
}
interface Ledger {
  revisions: StoredPlan[];
}

const MAX_PLAN_BYTES = 256 * 1024; // A single read must fit inside a protocol frame.

export class PlanLedger {
  private pending: Promise<unknown> = Promise.resolve();
  private value: Ledger | null = null;
  private readonly file: string;

  constructor(dir: string, private readonly persistence: Persistence) {
    this.file = path.join(dir, "plans.json");
  }

  private async load(): Promise<Ledger> {
    if (this.value) return this.value;
    try {
      const data: unknown = JSON.parse(await readFile(this.file, "utf8"));
      if (!data || typeof data !== "object" || !("revisions" in data) || !Array.isArray(data.revisions)
          || data.revisions.some((row, index) => !row || typeof row !== "object"
            || row.revision !== index + 1 || typeof row.nativeId !== "string" || typeof row.markdown !== "string"
            || typeof row.turnId !== "string" || typeof row.at !== "string" || typeof row.status !== "string")) {
        throw new Error("HIRD could not read this thread's plan history.");
      }
      return (this.value = data as Ledger);
    } catch (e) {
      if ((e as NodeJS.ErrnoException).code !== "ENOENT") throw e;
      return (this.value = { revisions: [] });
    }
  }

  private serial<T>(f: () => Promise<T>): Promise<T> {
    const work = this.pending.then(f);
    this.pending = work.catch(() => {});
    return work;
  }

  private async save(ledger: Ledger): Promise<void> {
    await this.persistence.replace(this.file, "thread/plans.json", JSON.stringify(ledger), true, false);
    this.value = ledger;
  }

  list(): Promise<readonly StoredPlan[]> {
    return this.serial(async () => (await this.load()).revisions);
  }

  admit(proposal: Omit<StoredPlan, "revision" | "status">): Promise<StoredPlan | null> {
    if (!proposal.markdown.trim() || Buffer.byteLength(JSON.stringify(proposal.markdown)) > MAX_PLAN_BYTES) return Promise.resolve(null);
    return this.serial(async () => {
      const ledger = await this.load();
      const existing = ledger.revisions.find(p => p.nativeId === proposal.nativeId && p.turnId === proposal.turnId);
      if (existing) return existing;
      const revision: StoredPlan = { ...proposal, revision: ledger.revisions.length + 1, status: "proposed" };
      await this.save({ revisions: [...ledger.revisions, revision] });
      return revision;
    });
  }

  transition(revision: number, from: string, to: string, latest = false): Promise<boolean> {
    return this.serial(async () => {
      const ledger = await this.load();
      if ((latest && ledger.revisions.at(-1)?.revision !== revision) || ledger.revisions[revision - 1]?.status !== from) return false;
      const revisions = [...ledger.revisions];
      revisions[revision - 1] = { ...revisions[revision - 1]!, status: to };
      await this.save({ revisions });
      return true;
    });
  }
}
