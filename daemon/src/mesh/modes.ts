// Which mode a spawned worker runs in (D146, P437; docs/10-agent-mesh.md#spawning): the mode of
// its parent's permission tier on the worker's provider, never a more permissive one. Modes are
// compared only by what their providers report — `tier`, and for a provider (or an older hirdd)
// that reports none, `skipsApprovals` and `autonomy` — never by id or by provider kind (except
// that, on the parent's own instance, the same id is the same mode).

import type { ModeAutonomy, ModeId, ModeInfo, ModeTier } from "../protocol/generated/types.js";

/** The scale, least first (the order of `ModeAutonomy` in hird-protocol). */
const SCALE: readonly ModeAutonomy[] = ["readOnly", "ask", "edits", "workspace", "judged", "full"];

/** The permission tiers, least first (the order of `ModeTier` in hird-protocol, P437). */
const TIERS: readonly ModeTier[] = ["readOnly", "ask", "auto", "fullAccess"];

/** How a tier is named to agents and in transcripts (the UI names them in hird-core). */
const TIER_NAMES: Record<string, string> = { readOnly: "Read only", ask: "Ask", auto: "Auto", fullAccess: "Full access" };

/** A mode's place on the scale; `null` when its provider did not say (never compared). */
export function rankOf(m: ModeInfo | null | undefined): number | null {
  if (!m) return null;
  if (m.skipsApprovals) return SCALE.length - 1;
  const i = m.autonomy ? SCALE.indexOf(m.autonomy) : -1;
  return i >= 0 ? i : null;
}

/** A mode's permission tier, least first; `null` when its provider did not declare a known one. */
export function tierOf(m: ModeInfo | null | undefined): number | null {
  if (!m?.tier) return null;
  const i = TIERS.indexOf(m.tier);
  return i >= 0 ? i : null;
}

/**
 * Whether the harness never asks for a tool approval in this mode (P342, P437): the mode is in
 * the `fullAccess` tier; for a mode without a tier, its provider marks it `skipsApprovals`.
 */
export function neverAsks(m: ModeInfo | null | undefined): boolean {
  if (!m) return false;
  if (m.tier) return m.tier === "fullAccess";
  return m.skipsApprovals === true;
}

/**
 * Whether `m` is more permissive than `ceiling`: by tier when both have one, otherwise on the
 * autonomy scale (where an unknown level is more permissive than any known ceiling).
 */
export function exceeds(m: ModeInfo, ceiling: ModeInfo): boolean {
  const t = tierOf(m);
  const c = tierOf(ceiling);
  if (t !== null && c !== null) return t > c;
  if (neverAsks(m) && !neverAsks(ceiling)) return true;
  const cr = rankOf(ceiling);
  const r = rankOf(m);
  return cr !== null && (r === null || r > cr);
}

export interface ParentMode {
  /** The parent's provider instance, when it is on this target (same instance: same ids). */
  instance: string | null;
  /** The mode id the parent's harness reports it is using (null: its harness's default). */
  id: ModeId | null;
  /** That mode as the parent's provider describes it, when known. */
  info: ModeInfo | null;
}

export interface WorkerProvider {
  instance: string;
  displayName: string;
  modes: ModeInfo[];
}

export interface ModeChoice {
  /** The mode to start the worker in; null: send none (the harness's default). */
  mode: ModeId | null;
  /** One sentence for the spawn result and the worker's transcript. */
  note: string;
}

export class ModeRefused extends Error {}

function label(m: ModeInfo): string {
  return m.displayName || m.id;
}

/** "Full access (Bypass permissions)": the tier, then the harness's own name when it differs. */
export function tierLabel(m: ModeInfo): string {
  const name = label(m);
  const tier = m.tier ? TIER_NAMES[m.tier] : undefined;
  if (!tier) return name;
  return tier.toLowerCase() === name.toLowerCase() ? tier : `${tier} (${name})`;
}

function defaultNote(w: WorkerProvider, why: string): ModeChoice {
  const d = w.modes.find((m) => m.isDefault);
  return { mode: null, note: `Runs in ${d ? `${tierLabel(d)}, ${w.displayName}'s default mode` : `${w.displayName}'s default mode`}: ${why}.` };
}

function listing(modes: ModeInfo[]): string {
  return modes.map((m) => `${m.id} ("${tierLabel(m)}")`).join(", ") || "none";
}

/** A mode as an agent named it: its id, else its display name (any case). */
function resolve(w: WorkerProvider, wanted: string): ModeInfo {
  const exact = w.modes.find((m) => m.id === wanted);
  if (exact) return exact;
  const w2 = wanted.toLowerCase();
  const byName = w.modes.filter((m) => m.id.toLowerCase() === w2 || label(m).toLowerCase() === w2);
  if (byName.length === 1) return byName[0]!;
  if (w.modes.length === 0) throw new ModeRefused(`${w.displayName} offers no modes to choose from; leave mode out.`);
  throw new ModeRefused(`${w.displayName} has no mode "${wanted}". Its modes: ${listing(w.modes)}.`);
}

/**
 * The worker's mode. `requested`: `spawn_thread`'s `mode`, allowed only when it is no more
 * permissive than the parent's (or is the parent's own mode on the same instance); otherwise
 * `ModeRefused`. Without it, the parent's mode is inherited: on the same instance, the same id;
 * elsewhere, a worker mode in the parent's permission tier (P437) — or, when the worker's
 * provider has none, in the closest less permissive tier it has, never a more permissive one.
 * Among several modes of that tier: the parent's id, then one whose autonomy is closest to the
 * parent's without exceeding it, then the harness default, then the first listed. When the
 * parent's mode or the worker's modes carry no tier (an older hirdd), the same rule runs on the
 * autonomy scale (D146). When none can be chosen, no mode is sent and the note says why.
 */
export function chooseWorkerMode(parent: ParentMode, worker: WorkerProvider, requested: string | null): ModeChoice {
  const sameInstance = parent.instance !== null && parent.instance === worker.instance;
  const parentName = parent.info ? tierLabel(parent.info) : parent.id ? `"${parent.id}"` : "its harness's default mode";
  const byTier = tierOf(parent.info) !== null && worker.modes.some((m) => tierOf(m) !== null);
  const rank = byTier ? tierOf : rankOf;
  const parentRank = rank(parent.info);
  if (requested) {
    const m = resolve(worker, requested);
    if (sameInstance && m.id === parent.id) return { mode: m.id, note: `Runs in ${tierLabel(m)}, as asked (the same mode as its parent).` };
    const r = rank(m);
    if (parentRank === null) {
      throw new ModeRefused(`Your own mode (${parentName}) cannot be compared with ${tierLabel(m)}, so a worker cannot be given it: a worker never gets more freedom than its parent. Leave mode out to inherit yours.`);
    }
    if (r === null) {
      throw new ModeRefused(`${worker.displayName} does not say how permissive ${tierLabel(m)} is, so it cannot be checked against your own mode (${parentName}). Leave mode out to inherit yours.`);
    }
    if (r > parentRank) {
      const allowed = worker.modes.filter((x) => {
        const xr = rank(x);
        return xr !== null && xr <= parentRank;
      });
      throw new ModeRefused(`${tierLabel(m)} is more permissive than your own mode (${parentName}); a worker never gets more freedom than its parent. Allowed: ${listing(allowed)}.`);
    }
    return { mode: m.id, note: `Runs in ${tierLabel(m)}, as asked (no more permissive than its parent's ${parentName}).` };
  }
  if (sameInstance) {
    if (!parent.id) return { mode: null, note: `Runs in ${worker.displayName}'s default mode, as its parent.` };
    const own = worker.modes.find((m) => m.id === parent.id);
    return { mode: parent.id, note: `Runs in ${own ? tierLabel(own) : parentName}, as its parent.` };
  }
  if (worker.modes.length === 0) return defaultNote(worker, `${worker.displayName} offers no modes to choose from`);
  if (parentRank === null) {
    return defaultNote(worker, parent.info || parent.id ? `its parent's mode (${parentName}) cannot be compared with ${worker.displayName}'s modes` : "its parent's mode is not known");
  }
  // The most permissive rank the worker's provider has that is no more permissive than the parent's.
  let bestRank = -1;
  for (const m of worker.modes) {
    const r = rank(m);
    if (r !== null && r <= parentRank && r > bestRank) bestRank = r;
  }
  if (bestRank < 0) return defaultNote(worker, `${worker.displayName} has no mode as restrictive as its parent's (${parentName})`);
  const candidates = worker.modes.filter((m) => rank(m) === bestRank);
  // Within one tier: closest autonomy to the parent's, without going over it when possible.
  const parentAutonomy = rankOf(parent.info);
  const key = (m: ModeInfo): number[] => {
    const a = rankOf(m);
    const fits = byTier && parentAutonomy !== null && a !== null ? (a <= parentAutonomy ? 1 : 0) : 1;
    const closeness = byTier && parentAutonomy !== null && a !== null ? (fits ? a : -a) : 0;
    return [m.id === parent.id ? 1 : 0, fits, closeness, m.isDefault ? 1 : 0];
  };
  let best = candidates[0]!;
  for (const m of candidates.slice(1)) {
    const a = key(m);
    const b = key(best);
    const i = a.findIndex((x, j) => x !== b[j]);
    if (i >= 0 && a[i]! > b[i]!) best = m;
  }
  if (bestRank === parentRank) {
    const same = parent.info && tierLabel(best) === tierLabel(parent.info);
    return { mode: best.id, note: same ? `Runs in ${tierLabel(best)}, as its parent.` : `Runs in ${tierLabel(best)}, as its parent (which runs in ${parentName}).` };
  }
  return { mode: best.id, note: `Runs in ${tierLabel(best)}: the closest ${worker.displayName} mode to its parent's ${parentName} that is no more permissive.` };
}
