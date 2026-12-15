import { createHash } from "node:crypto";
import type { DatabaseSync } from "node:sqlite";
import type { TextRange, TextSearchParams, TextSearchResult } from "../protocol/generated/types.js";
import { kinds } from "./store.js";

// TEXT_SEARCH_* in hird-protocol (the generated bindings contain types only).
const MAX_QUERY = 256, MAX_THREADS = 20, DEFAULT_BYTES = 16384, MAX_BYTES = 32768, PREFIX_MIN = 4;
const fold = (s: string) => s.normalize("NFD").replace(/\p{M}/gu, "").toLowerCase();
const variants = new Map<string, string>();
for (let cp = 0x41; cp <= 0x1eff; cp++) {
  const c = String.fromCodePoint(cp);
  const f = fold(c);
  if (/^[a-z]$/.test(f)) variants.set(f, (variants.get(f) ?? "") + c);
}
const token = "\\p{L}\\p{N}\\p{M}";
const pattern = (word: string) => [...word.normalize("NFC").replace(/\p{M}/gu, "")].map(c => {
  const letters = variants.get(fold(c));
  return (letters ? "[" + letters + "]" : c) + "\\p{M}*";
}).join("");

// Input here is our quoted expression, never raw user syntax. A phrase consists of
// consecutive tokens. Matching the original string keeps all offsets intact.
export function locator(expression: string) {
  const alternatives = [...expression.matchAll(/"([^"]+)"(\*?)/g)].map(([, group, prefix]) =>
    (group.match(/[\p{L}\p{N}\p{M}]+/gu) ?? []).map(pattern).join(`[^${token}]+`) +
    (prefix ? "" : `(?![${token}])`));
  return new RegExp(`(?<![${token}])(?:${alternatives.join("|")})`, "giu");
}

function excerpt(text: string, locate: RegExp, budget: number) {
  locate.lastIndex = 0;
  const first = locate.exec(text);
  const bytes = Buffer.from(text);
  const at = Buffer.byteLength(text.slice(0, first?.index ?? 0));
  const matchBytes = Buffer.byteLength(first?.[0] ?? "");
  const length = Math.min(budget, Math.max(200, matchBytes));
  const context = Math.max(0, Math.min(80, length - matchBytes));
  let start = Math.max(0, Math.min(at - context, bytes.length - length));
  while ((bytes[start] & 192) === 128) start++;
  let end = Math.min(bytes.length, start + length);
  while ((bytes[end] & 192) === 128) end--;
  const snippet = bytes.toString("utf8", start, end);
  const ranges: TextRange[] = [];
  for (let match = first; match; match = locate.exec(text)) {
    const pos = Buffer.byteLength(text.slice(0, match.index)) - start;
    if (pos >= end - start) break;
    ranges.push({ start: pos, end: Math.min(end - start, pos + Buffer.byteLength(match[0])) });
  }
  return { snippet, ranges };
}

export function validate(p: TextSearchParams) {
  if (typeof p.query !== "string" || Buffer.byteLength(p.query) > MAX_QUERY
      || (p.prefix !== undefined && typeof p.prefix !== "boolean")
      || (p.cursor != null && (typeof p.cursor !== "string" || p.cursor.length > 128))
      || [p.maxThreads, p.maxBytes, p.deadlineMs].some(n => n != null && (!Number.isSafeInteger(n) || n < 0))
      || p.maxThreads === 0 || p.maxBytes === 0) throw new Error("invalid search parameters");
  const tag = createHash("sha256").update(JSON.stringify([p.query, !!p.prefix])).digest("base64url");
  let before = 9223372036854775807n;
  if (p.cursor != null) {
    const [hash, value, ...extra] = Buffer.from(p.cursor, "base64url").toString().split(":");
    if (hash !== tag || extra.length || !/^-?\d{1,19}$/.test(value) || BigInt(value) > before || BigInt(value) < -before)
      throw new Error("invalid search cursor");
    before = BigInt(value);
  }
  return { tag, before };
}

export function search(db: DatabaseSync, p: TextSearchParams, started = Date.now()): TextSearchResult {
  let { tag, before } = validate(p);
  const deadline = started + (p.deadlineMs ?? Infinity);
  const limit = Math.min(MAX_THREADS, p.maxThreads ?? MAX_THREADS);
  let bytes = Math.min(MAX_BYTES, p.maxBytes ?? DEFAULT_BYTES);
  const progress = db.prepare("SELECT count(*) threads, count(*) FILTER(WHERE backfill=3) [indexed] FROM thread").get() as { threads: number; indexed: number };
  const result: TextSearchResult = { hits: [], complete: true };
  if (progress.indexed < progress.threads) result.backfill = progress;
  const words = p.query.match(/[\p{L}\p{N}][\p{L}\p{N}\p{M}]*/gu);
  if (!words) return result;
  const prefix = p.prefix && (words.at(-1)!.match(/\p{L}/gu)?.length ?? 0) >= PREFIX_MIN;
  const expression = words.map(w => '"' + w + '"').join(" AND ") + (prefix ? "*" : "");
  const locate = locator(expression);
  const rows = db.prepare(`SELECT said.rowid id,item.thread t FROM said JOIN item ON item.id=said.rowid
    WHERE said MATCH ? AND said.rowid < ? ORDER BY said.rowid DESC`);
  const detail = db.prepare("SELECT thread.key thread,item.key,kind,at,text FROM item JOIN thread ON thread.id=item.thread WHERE item.id=?");
  const seen = new Set<number>();
  let scanned = 0;
  const partial = () => ({ ...result, complete: false, cursor: Buffer.from(tag + ":" + before).toString("base64url") });
  if (Date.now() >= deadline) return partial();
  for (const row of rows.iterate(expression, before)) {
    if (Date.now() >= deadline) return partial();
    before = BigInt(row.id as number);
    if (!seen.has(row.t as number)) {
      seen.add(row.t as number);
      const hit = detail.get(before) as { thread: string; key: string; kind: number; at: number; text: string };
      const kind = kinds[hit.kind]!;
      const slice = excerpt(hit.text, locate, bytes);
      result.hits.push({ thread: hit.thread, ...(kind === "title" ? {} : { item: hit.key }),
        kind, at: new Date(hit.at).toISOString(), ...slice });
      bytes -= Buffer.byteLength(slice.snippet);
    }
    if (++scanned >= 5000 || seen.size >= limit || bytes < 4) return partial();
  }
  return Date.now() >= deadline ? partial() : result;
}
