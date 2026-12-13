import { readFileSync, statSync } from "node:fs";
import { join } from "node:path";
import type { JournalEntry } from "../session/journal.js";
import type { StoredPlan } from "../session/planning.js";
import { said, type SessionRead, type HistoryPage, type JournalRead } from "./records.js";
import { openIndex, type Batch, type IndexStore, type Said } from "./store.js";

export type Operation =
  | { op: "open"; home: string; threads: string[] }
  | { op: "write"; batches: Batch[]; deleted?: string[] }
  | { op: "journal"; reads: JournalRead[] }
  | { op: "history"; thread: string; page: HistoryPage | SessionRead; at: number }
  | { op: "native"; thread: string; at: number }
  | { op: "close" };

export interface Progress {
  thread: string;
  stage: number;
  cursor: string | null;
}

function journal(store: IndexStore, read: JournalRead): Batch {
  const { thread, dir, mesh, title, at, head } = read;
  const rows: Said[] = [{ key: "", kind: "title", text: title, at }, ...mesh];
  const files = ["events.jsonl", "events.append.jsonl"].map(name => join(dir, "journal", name));
  const plans = join(dir, "plans.json");
  const stamp = JSON.stringify([head, ...[...files, plans].map(file => {
    const stat = statSync(file, { throwIfNoEntry: false });
    return stat && [stat.mtimeMs, stat.size];
  })]);
  if (store.state(thread)?.journal === stamp) return { thread, rows };
  for (const file of files) {
    if (!statSync(file, { throwIfNoEntry: false })) continue;
    const lines = readFileSync(file, "utf8").split("\n");
    lines.pop(); // never consume a partial append
    for (const line of lines) {
      if (!line) continue;
      const { seq, event } = JSON.parse(line) as JournalEntry;
      if (head !== undefined && seq > head) break;
      if (event.type !== "itemCompleted" && !(event.type === "itemUpdated" && event.item.status === "completed")) continue;
      const row = said(event.item, at);
      if (row) rows.push(row);
    }
  }
  if (statSync(plans, { throwIfNoEntry: false })) {
    const { revisions } = JSON.parse(readFileSync(plans, "utf8")) as { revisions: StoredPlan[] };
    for (const plan of revisions) rows.push({ key: "proposal:" + plan.revision, kind: "plan",
      text: plan.markdown, at: Date.parse(plan.at) || at });
  }
  return { thread, rows, journal: stamp, stage: 1 };
}

export async function apply(store: IndexStore, job: Exclude<Operation, { op: "open" | "close" }>): Promise<Progress[]> {
  switch (job.op) {
    case "write":
      store.write(job.batches, job.deleted);
      return [];
    case "journal": {
      // One missing or unreadable journal must not strand the rest of the batch.
      const batches = job.reads.flatMap(read => {
        try { return [journal(store, read)]; }
        catch { return []; }
      });
      store.write(batches);
      return batches.map(({ thread }) => {
        const state = store.state(thread)!;
        return { thread, stage: state.backfill, cursor: state.cursor };
      });
    }
    case "native":
      return store.reopen(job.thread, job.at) ? [{ thread: job.thread, stage: 2, cursor: null }] : [];
    case "history": {
      const { thread } = job;
      const state = store.state(thread);
      if (!state) return []; // deleted during a read
      const page = "rows" in job.page ? job.page
        : await (await import("../providers/claude/index-history.js")).sessionPage(job.page, job.at);
      const stage = page.cursor ? state.backfill : page.full ? 3 : 2;
      store.write([{ thread, stage, cursor: page.cursor, rows: page.rows }]);
      return [{ thread, stage, cursor: page.cursor }];
    }
  }
}

export function runIndexer() {
  if (!process.send) throw new Error("indexer needs parent IPC");
  process.on("disconnect", () => process.exit(0));
  let store: IndexStore;
  let chain = Promise.resolve();
  process.on("message", ({ id, job }: { id: number; job: Operation }) => {
    chain = chain.then(async () => {
      let progress: Progress[] = [];
      if (job.op === "open") {
        store = await openIndex(job.home);
        const keep = new Set(job.threads);
        const gone = store.db.prepare("SELECT key FROM thread").all().map(r => String(r.key)).filter(k => !keep.has(k));
        store.write(job.threads.map(thread => ({ thread, rows: [] })), gone);
      } else if (job.op === "close") {
        store.db.close();
        process.disconnect();
        return;
      } else progress = await apply(store, job);
      process.send!({ id, value: progress });
    }).catch((e: Error) => { process.send!({ id, error: e.message }); });
  });
}
