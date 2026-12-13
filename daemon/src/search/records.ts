import type { Item } from "../protocol/generated/types.js";
import type { Said } from "./store.js";
import { withoutSkillCatalog } from "../providers/markup.js";

// Positive list. A question and its resolution (including secret answers) are
// request data. Neither those nor a tool's structured input/result cross IPC.
export function said(item: Item, fallback: number): Said | undefined {
  const at = Date.parse(item.completedAt ?? item.startedAt ?? "");
  const base = { key: item.id, at: Number.isFinite(at) ? at : fallback };
  switch (item.kind) {
    case "userMessage": {
      // HIRD appends its skill catalog to what it sends a harness (P441). Native history reads
      // it back as part of the user's text; it is HIRD's, never something the user said.
      const text = withoutSkillCatalog(item.parts.flatMap(p => p.type === "text" && p.role !== "context" ? [p.text] : []).join("\n"));
      return { ...base, kind: "user", text, turn: item.turnId };
    }
    case "agentMessage":
      return { ...base, kind: "agent", text: item.text };
    case "meshSent":
    case "meshReceived":
      return { ...base, kind: "agentToAgent", text: item.message.text,
        turn: item.kind === "meshReceived" ? item.turnId : undefined };
    // proposedPlan is just a pointer. The indexer reads the revision from plans.json.
  }
}

export interface HistoryPage {
  rows: Said[];
  cursor: string | null;
  full: boolean;
}
export interface SessionRead {
  configDir: string;
  session: string;
  agent?: string;
  cwd: string | null;
}
export interface JournalRead {
  thread: string;
  dir: string;
  head?: number;
  at: number;
  title: string;
  mesh: Said[];
}
