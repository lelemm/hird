// Address suggestions for the user's own address field of a target tab (P737).
//
// Sources, merged and ranked here: the profile's history when its extension offers it
// (`historySuggest`: `chrome.history.search`, read-only, bounded), the addresses the user opened
// through HIRD in that profile, and the profile's open tabs. Everything lives in memory: nothing
// here is journaled, logged, or written to disk, and only the client that asked gets the answer.
import type { TargetBrowserSuggestion } from "../protocol/generated/types.js";

/** Suggestions returned to the client at most. */
export const SUGGEST_LIMIT = 8;
/** What the extension is asked for at most (it clamps to 20 itself). */
export const HISTORY_RESULTS = 20;
/** How far back history is searched. */
export const HISTORY_DAYS = 90;
/** Longer text is cut before it is matched or sent to the browser. */
export const TEXT_MAX = 200;
/** Addresses opened through HIRD remembered per profile, in memory only. */
const RECENT_MAX = 100;

/** One candidate address, from any source. */
export interface Candidate {
  url: string;
  title: string;
  /** Times typed (history's `typedCount`; an address the user typed into HIRD counts too). */
  typed: number;
  visits: number;
  /** Milliseconds since the epoch. */
  last: number;
}

/** Only web addresses are offered: never `javascript:`, `data:`, `file:` or the browser's own pages. */
function web(url: string): URL | undefined {
  try {
    const u = new URL(url);
    return (u.protocol === "http:" || u.protocol === "https:") && !u.username && !u.password ? u : undefined;
  } catch { return undefined; }
}

const bare = (host: string) => host.replace(/^www\./, "");

/**
 * How well a candidate matches: 0 the host starts with the text ("dev" → dev.azure.com), 1 the
 * address without its scheme starts with it, 2 a word of the host or the address starts with it,
 * 3 the address contains it, 4 only the title does. Undefined: no match.
 */
export function matchTier(text: string, url: string, title: string): number | undefined {
  const t = text.trim().toLowerCase().replace(/^[a-z]+:\/\//, "").replace(/^www\./, "");
  if (!t) return undefined;
  const u = web(url);
  if (!u) return undefined;
  const host = bare(u.hostname.toLowerCase());
  const rest = url.toLowerCase().replace(/^[a-z]+:\/\//, "").replace(/^www\./, "");
  if (host.startsWith(t)) return 0;
  if (rest.startsWith(t)) return 1;
  if (rest.split(/[^a-z0-9]+/).some(w => w && w.startsWith(t))) return 2;
  if (rest.includes(t)) return 3;
  if (title.toLowerCase().includes(t)) return 4;
  return undefined;
}

/** Dedupe by address (keeping the most typed, visited and recent of each), rank, and cut. */
export function rank(text: string, candidates: Candidate[], limit = SUGGEST_LIMIT): TargetBrowserSuggestion[] {
  const t = text.slice(0, TEXT_MAX);
  const byUrl = new Map<string, Candidate & { tier: number }>();
  for (const c of candidates) {
    if (typeof c?.url !== "string") continue;
    const tier = matchTier(t, c.url, String(c.title ?? ""));
    if (tier === undefined) continue;
    const had = byUrl.get(c.url);
    if (!had) { byUrl.set(c.url, { url: c.url, title: String(c.title ?? ""), typed: num(c.typed), visits: num(c.visits), last: num(c.last), tier }); continue; }
    had.typed = Math.max(had.typed, num(c.typed));
    had.visits = Math.max(had.visits, num(c.visits));
    had.last = Math.max(had.last, num(c.last));
    had.tier = Math.min(had.tier, tier);
    if (!had.title && c.title) had.title = String(c.title);
  }
  return [...byUrl.values()]
    .sort((a, b) => a.tier - b.tier || b.typed - a.typed || b.visits - a.visits || b.last - a.last || a.url.length - b.url.length)
    .slice(0, limit)
    .map(c => ({ url: c.url, title: c.title.slice(0, 300) }));
}

const num = (v: unknown) => (typeof v === "number" && Number.isFinite(v) ? v : 0);

/** The addresses the user opened through HIRD, per paired profile; in memory only. */
export class RecentAddresses {
  private readonly byPairing = new Map<string, Candidate[]>();

  note(pairing: string, url: string, now = Date.now()): void {
    if (!web(url)) return;
    const list = this.byPairing.get(pairing) ?? [];
    const had = list.find(c => c.url === url);
    const next: Candidate = had ? { ...had, typed: had.typed + 1, visits: had.visits + 1, last: now } : { url, title: "", typed: 1, visits: 1, last: now };
    this.byPairing.set(pairing, [next, ...list.filter(c => c.url !== url)].slice(0, RECENT_MAX));
  }

  of(pairing: string): Candidate[] {
    return this.byPairing.get(pairing) ?? [];
  }

  forget(pairing: string): void {
    this.byPairing.delete(pairing);
  }
}
