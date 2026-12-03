import type {
  HousekeepingCommandRef,
  HousekeepingReserveParams,
  HousekeepingStatusParams,
  HousekeepingStatusResult,
  ThreadFamilyApplyParams,
  ThreadFamilyApplyResult,
  ThreadFamilyForecastParams,
  ThreadFamilyForecastResult,
  ThreadFamilyMember,
  ThreadFamilyMemberResult,
} from "../protocol/generated/types.js";
import { canonical } from "../protocol/json.js";
import { RpcError } from "../protocol/rpc.js";
import type { HarnessProvider } from "../providers/types.js";
import { allocatedBytes, assertArchiveSpace, sampleArchiveSpace, verifyArchiveGrowth, type ArchiveSpaceSample } from "./retention-space.js";
import type { RetentionJournal } from "./retention.js";
import * as fs from "node:fs";
import * as path from "node:path";

/** Keep target inspection tied to the session core. The journal itself never
 * publishes results or opens native conversations. */
export interface FamilyArchiveHooks {
  home: string;
  forecast(params: ThreadFamilyForecastParams): Promise<ThreadFamilyForecastResult>;
  provider(instance: string, storeKey: string): HarnessProvider | null | undefined;
  isOpen(address: string): boolean;
  publish(member: ThreadFamilyMember, protect: boolean): void;
}

async function readScopes(hooks: FamilyArchiveHooks, plan: HousekeepingReserveParams): Promise<ThreadFamilyMember[]> {
  const members: ThreadFamilyMember[] = [];
  for (const branch of plan.branches) {
    if (branch.action !== plan.action) throw new RpcError("invalid_params", "The scope was reviewed for a different action.");
    const observation = await hooks.forecast({ root: branch.root, action: plan.action });
    if (observation.members.length !== branch.members.length || observation.blockers.length
      || canonical(observation.remoteBranches) !== canonical(branch.remoteBranches)) {
      throw new RpcError("family_changed", observation.blockers[0]?.detail ?? "The reviewed family membership changed.");
    }
    const expected = new Map(branch.members.map((member) => [member.address, member]));
    for (const current of observation.members) {
      const prior = expected.get(current.address);
      if (!prior || prior.storeKey !== current.storeKey || prior.instance !== current.instance
        || prior.nativeId !== current.nativeId || prior.incarnation !== current.incarnation
        || prior.parent !== current.parent) {
        throw new RpcError("family_changed", `${current.title}: its identity or ownership changed.`);
      }
      members.push(current);
    }
  }
  return members;
}

function assertIdle(hooks: FamilyArchiveHooks, member: ThreadFamilyMember): void {
  const blocker = member.blockers[0];
  if (blocker) throw new RpcError(blocker.code, `${member.title}: ${blocker.detail}`);
  if (hooks.isOpen(member.address)) throw new RpcError("thread_in_use", `${member.title} still has an open view or admitted work.`);
}

function assertReviewed(prior: ThreadFamilyMember, current: ThreadFamilyMember, completed: ThreadFamilyMemberResult | undefined): void {
  if (completed ? completed.archived !== current.archived : prior.revision !== current.revision || prior.nativeScope !== current.nativeScope) {
    throw new RpcError("family_changed", `${current.title}: its activity or archive scope changed.`);
  }
}

/** A native change can settle while the user still has work to answer. Keep
 * those facts separate and never invoke another native action to hide the race. */
function recordReadBack(hooks: FamilyArchiveHooks, selected: readonly ThreadFamilyMember[], current: readonly ThreadFamilyMember[],
  archive: boolean, stopReason?: string, nativeError?: string): ThreadFamilyApplyResult {
  const observed = new Map(current.map((member) => [member.address, member]));
  const result: ThreadFamilyApplyResult = { members: [], stopReason };
  for (const prior of selected) {
    const member = observed.get(prior.address);
    if (!member) {
      result.members.push({ address: prior.address, wasArchived: prior.archived, disposition: "unresolved", reason: stopReason });
      continue;
    }
    const protect = Boolean(stopReason && member.archived);
    const outcome: ThreadFamilyMemberResult = {
      address: prior.address, wasArchived: prior.archived, archived: protect ? false : member.archived,
      disposition: stopReason ? "blocked" : member.archived !== archive ? "failed" : prior.archived === archive ? "already" : "done",
    };
    if (protect) outcome.nativeArchived = true;
    if (stopReason) {
      outcome.reason = protect ? `${stopReason} The harness archived the session. YAAC kept it visible.` : stopReason;
    } else if (outcome.disposition === "failed") outcome.reason = nativeError ?? "The harness did not make the requested change.";
    if (outcome.disposition !== "failed") {
      try { hooks.publish(member, protect); }
      catch (error) {
        outcome.disposition = "unresolved";
        outcome.reason = (error as Error).message;
      }
    }
    result.members.push(outcome);
  }
  return result;
}

async function releaseNativeViews(hooks: FamilyArchiveHooks, members: Iterable<ThreadFamilyMember>): Promise<void> {
  const nativeViews = new Map<HarnessProvider, string[]>();
  for (const member of members) {
    assertIdle(hooks, member);
    const provider = hooks.provider(member.instance, member.storeKey);
    if (!provider?.releaseArchiveViews) continue;
    const natives = nativeViews.get(provider) ?? [];
    natives.push(member.nativeId);
    nativeViews.set(provider, natives);
  }
  for (const [provider, natives] of nativeViews) await provider.releaseArchiveViews!(natives);
}

async function archiveStorage(hooks: FamilyArchiveHooks, plan: HousekeepingReserveParams): Promise<ArchiveSpaceSample[]> {
  try { return await sampleArchives(hooks, plan); }
  catch (error) {
    if (error instanceof RpcError) throw error;
    throw new RpcError("volume_unavailable", `Could not verify archive storage: ${(error as Error).message}`);
  }
}

async function sampleArchives(hooks: FamilyArchiveHooks, plan: HousekeepingReserveParams): Promise<ArchiveSpaceSample[]> {
  if (!plan.guardHeadroom) return [];
  const members = plan.branches.flatMap((branch) => branch.members);
  const perInstance = new Map<string, ThreadFamilyMember[]>();
  for (const member of members) {
    const storeMembers = perInstance.get(member.instance) ?? [];
    storeMembers.push(member);
    perInstance.set(member.instance, storeMembers);
  }
  const journal = sampleArchiveSpace(hooks.home, 64 * 1024);
  journal.members = members.map((member) => member.address);
  const journalFile = path.join(hooks.home, "housekeeping", "ops", "thread-family.jsonl");
  try {
    const file = fs.lstatSync(journalFile);
    if (!file.isFile() || String(file.dev) !== journal.device) {
      throw new RpcError("volume_unavailable", "The target journal moved to an unverified volume.");
    }
    journal.allocated = allocatedBytes(file);
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
  }
  const samples = [journal];
  for (const [key, storeMembers] of perInstance) {
    const provider = hooks.provider(key, storeMembers[0]!.storeKey);
    if (!provider?.archiveSpace) throw new RpcError("volume_unavailable", "The harness cannot verify its archive volume.");
    const addresses = storeMembers.map((member) => member.address);
    for (const sample of await provider.archiveSpace(storeMembers.map((member) => member.nativeId))) {
      samples.push({ ...sample, members: addresses });
    }
  }
  // Two configured instances can use the same physical native database.
  // Measure that allocation once, while charging each reviewed member once.
  const stores = new Map<string, ArchiveSpaceSample>();
  for (const sample of samples) {
    const key = `${sample.directory}\0${sample.perMember}\0${sample.checkpointBudget ?? 0}`;
    const prior = stores.get(key);
    if (prior) {
      if (prior.device !== sample.device || prior.spaceDevice !== sample.spaceDevice) {
        throw new RpcError("volume_unavailable", "The archive store moved between volumes.");
      }
      prior.members = [...new Set([...prior.members ?? [], ...sample.members ?? []])];
      prior.available = Math.min(prior.available, sample.available);
      prior.allocated = Math.max(prior.allocated, sample.allocated);
    } else stores.set(key, sample);
  }
  return [...stores.values()]
    .sort((a, b) => a.directory.localeCompare(b.directory) || a.perMember - b.perMember);
}

function checkArchiveStorage(
  baseline: readonly ArchiveSpaceSample[],
  current: readonly ArchiveSpaceSample[],
  completed: ReadonlySet<string>,
  step?: { before: readonly ArchiveSpaceSample[]; members: ReadonlySet<string> },
): number {
  if (!baseline.length && !current.length) return 0;
  if (baseline.length !== current.length) throw new RpcError("volume_unavailable", "The verified archive volumes have changed.");
  const byDevice = new Map<string, { initial: number; before: number; now: number; budget: number; pending: number; step: number; checkpoint: number; stepCheckpoint: number; sample: ArchiveSpaceSample }>();
  for (const [index, sample] of current.entries()) {
    const initial = baseline[index]!;
    const before = step?.before[index];
    if (sample.directory !== initial.directory || sample.device !== initial.device || sample.perMember !== initial.perMember
      || sample.checkpointBudget !== initial.checkpointBudget || sample.spaceDevice !== initial.spaceDevice || sample.measuredDirectory !== initial.measuredDirectory
      || (step && (!before || sample.device !== before.device || sample.directory !== before.directory
        || sample.spaceDevice !== before.spaceDevice || sample.measuredDirectory !== before.measuredDirectory))) {
      throw new RpcError("volume_unavailable", `The archive volume changed for ${sample.directory}.`);
    }
    const volume = byDevice.get(sample.spaceDevice) ?? { initial: 0, before: 0, now: 0, budget: 0, pending: 0, step: 0, checkpoint: 0, stepCheckpoint: 0, sample };
    if (sample.available < volume.sample.available) volume.sample = sample;
    volume.initial += initial.allocated;
    volume.before += before?.allocated ?? 0;
    volume.now += sample.allocated;
    const allowance = sample.checkpointBudget ?? 0;
    volume.checkpoint += allowance;
    if (sample.members?.some((member) => step?.members.has(member))) volume.stepCheckpoint += allowance;
    for (const member of sample.members ?? []) {
      if (completed.has(member)) volume.budget += sample.perMember;
      else volume.pending += sample.perMember;
      if (step?.members.has(member)) volume.step += sample.perMember;
    }
    byDevice.set(sample.spaceDevice, volume);
  }
  let growth = 0;
  for (const volume of byDevice.values()) {
    // Reserve one journal write to settle each outstanding observation, even
    // after all native scopes have returned and their lease is being released.
    const journalSettlement = 64 * 1024;
    const cumulative = Math.max(0, volume.now - volume.initial);
    assertArchiveSpace(volume.sample, volume.pending + volume.checkpoint + journalSettlement);
    if (step) verifyArchiveGrowth(volume.sample.directory, Math.max(0, volume.now - volume.before), volume.step + volume.stepCheckpoint);
    verifyArchiveGrowth(volume.sample.directory, cumulative, volume.budget + volume.checkpoint + journalSettlement);
    growth += cumulative;
  }
  return growth;
}

export async function reserveFamilyArchive(journal: RetentionJournal, hooks: FamilyArchiveHooks, plan: HousekeepingReserveParams): Promise<void> {
  if (journal.isAcceptedReserve(plan)) return;
  if (!Array.isArray(plan.branches) || !plan.branches.length || !Number.isSafeInteger(plan.memberCount)
    || plan.memberCount < 1 || (plan.memberCount !== 1 && !plan.guardHeadroom)) {
    throw new RpcError("invalid_params", "The complete reviewed target scopes are required.");
  }
  const expected = new Map(plan.branches.flatMap((branch) => branch.members).map((member) => [member.address, member]));
  const space = await archiveStorage(hooks, plan);
  checkArchiveStorage(space, space, new Set());
  const current = await readScopes(hooks, plan);
  for (const member of current) {
    assertIdle(hooks, member);
    assertReviewed(expected.get(member.address)!, member, undefined);
  }
  journal.reserve(plan, space);
}

/** Refresh every participant's observation before the hub selects the next
 * native scope. The executing participant rechecks locally at invocation. */
export function renewFamilyArchive(journal: RetentionJournal, hooks: FamilyArchiveHooks, command: HousekeepingCommandRef): Promise<void> {
  return journal.renew(command, async (plan, completed) => {
    const expected = new Map(plan.branches.flatMap((branch) => branch.members).map((member) => [member.address, member]));
    await releaseNativeViews(hooks, expected.values());
    for (const member of await readScopes(hooks, plan)) {
      assertIdle(hooks, member);
      assertReviewed(expected.get(member.address)!, member, completed.get(member.address));
    }
  });
}

export function applyFamilyArchive(journal: RetentionJournal, hooks: FamilyArchiveHooks, params: ThreadFamilyApplyParams): Promise<ThreadFamilyApplyResult> {
  return journal.apply(params, async (plan, scope, settled, baseline, recordSpace) => {
    const expected = new Map(plan.branches.flatMap((branch) => branch.members).map((member) => [member.address, member]));
    const completed = new Map(settled.map((member) => [member.address, member]));
    const selected = [...expected.values()].filter((member) => member.nativeScope === scope);
    const before = await archiveStorage(hooks, plan);
    checkArchiveStorage(baseline, before, new Set(completed.keys()));
    // The window and the provider hold distinct subscriptions. Release only
    // our native views of the bound store, under the local reservation.
    await releaseNativeViews(hooks, expected.values());
    const current = await readScopes(hooks, plan);
    for (const member of current) {
      assertIdle(hooks, member);
      assertReviewed(expected.get(member.address)!, member, completed.get(member.address));
    }
    const root = current.find((member) => member.address === scope);
    if (!root || !selected.length) throw new RpcError("family_changed", "The native archive scope changed.");
    const provider = hooks.provider(root.instance, root.storeKey);
    const archive = plan.action === "archive";
    const perform = archive ? provider?.archive : provider?.unarchive;
    const invoke = selected.some((member) => member.archived !== archive);
    if (invoke && (!provider || !perform)) throw new RpcError("capability_missing", "This native scope cannot make the archive transition.");
    return async () => {
      let nativeError: string | undefined;
      if (invoke) {
        try { await perform!.call(provider, root.nativeId); } catch (error) { nativeError = (error as Error).message; }
      }
      let stopReason: string | undefined;
      let readBack: ThreadFamilyMember[] = [];
      try {
        readBack = await readScopes(hooks, plan);
      } catch (error) {
        stopReason = (error as Error).message;
      }
      const selectedAddresses = new Set(selected.map((member) => member.address));
      for (const current of readBack) {
        const prior = expected.get(current.address)!;
        try {
          assertIdle(hooks, current);
          if (!selectedAddresses.has(current.address)) assertReviewed(prior, current, completed.get(current.address));
        } catch (error) {
          stopReason ??= (error as Error).message;
        }
      }
      const result = recordReadBack(hooks, selected, readBack, archive, stopReason, nativeError);
      try {
        const after = await archiveStorage(hooks, plan);
        recordSpace(after);
        result.storeGrowthBytes = checkArchiveStorage(baseline, after,
          new Set([...completed.keys(), ...selectedAddresses]), { before, members: selectedAddresses });
      } catch (error) {
        result.stopReason ??= (error as Error).message;
        if (error instanceof RpcError && error.data && typeof error.data === "object"
          && "growthBytes" in error.data && typeof error.data.growthBytes === "number") {
          result.storeGrowthBytes = error.data.growthBytes;
        }
      }
      return result;
    };
  });
}

export function familyArchiveStatus(
  journal: RetentionJournal, hooks: FamilyArchiveHooks, params: HousekeepingStatusParams,
): Promise<HousekeepingStatusResult> {
  return journal.reconcile(params, async (plan, scope) => {
    const expected = plan.branches.flatMap((branch) => branch.members).filter((member) => member.nativeScope === scope);
    try {
      const observed = await readScopes(hooks, plan);
      let stopReason: string | undefined;
      for (const current of observed) {
        try { assertIdle(hooks, current); }
        catch (error) { stopReason ??= (error as Error).message; }
      }
      return recordReadBack(hooks, expected, observed, plan.action === "archive", stopReason);
    } catch (error) {
      return { members: [], stopReason: (error as Error).message };
    }
  });
}
