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
import type { HarnessProvider, NativeDeleteMember } from "../providers/types.js";
import { allocatedBytes, assertArchiveSpace, sampleArchiveSpace, verifyArchiveGrowth, type ArchiveSpaceSample } from "./retention-space.js";
import type { DeleteEvidence, RetentionJournal } from "./retention.js";
import * as fs from "node:fs";
import * as path from "node:path";

/** Keep target inspection tied to the session core. The journal itself never
 * publishes results or opens native conversations. */
export interface FamilyArchiveHooks {
  home: string;
  forecast(params: ThreadFamilyForecastParams, deleted?: ReadonlySet<string>,
    evidence?: Map<string, NativeDeleteMember>): Promise<ThreadFamilyForecastResult>;
  deleteWork(address: string): string;
  checkDeleteAdmission(addresses: readonly string[]): void;
  provider(instance: string, storeKey: string): HarnessProvider | null | undefined;
  isOpen(address: string): boolean;
  publish(member: ThreadFamilyMember, protect: boolean): void | Promise<void>;
}

async function readScopes(hooks: FamilyArchiveHooks, plan: HousekeepingReserveParams,
  deleted = new Set<string>(), evidence?: Map<string, NativeDeleteMember>): Promise<ThreadFamilyMember[]> {
  const members: ThreadFamilyMember[] = [];
  for (const branch of plan.branches) {
    if (branch.action !== plan.action) throw new RpcError("invalid_params", "The scope was reviewed for a different action.");
    const remaining = branch.members.filter((member) => !deleted.has(member.address));
    if (deleted.has(branch.root)) {
      if (remaining.length) throw new RpcError("family_changed", "The deleted branch still has reviewed members.");
      continue;
    }
    const observation = await hooks.forecast({ root: branch.root, action: plan.action }, deleted, evidence);
    if (observation.members.length !== remaining.length || observation.blockers.length
      || canonical(observation.remoteBranches) !== canonical(branch.remoteBranches)) {
      throw new RpcError("family_changed", observation.blockers[0]?.detail ?? "The reviewed family membership changed.");
    }
    const expected = new Map(remaining.map((member) => [member.address, member]));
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
async function recordReadBack(hooks: FamilyArchiveHooks, selected: readonly ThreadFamilyMember[], current: readonly ThreadFamilyMember[],
  archive: boolean, stopReason?: string, nativeError?: string): Promise<ThreadFamilyApplyResult> {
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
      try { await hooks.publish(member, protect); }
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

async function archiveStorage(hooks: FamilyArchiveHooks, plan: HousekeepingReserveParams, deleted = new Set<string>()): Promise<ArchiveSpaceSample[]> {
  try { return await sampleArchives(hooks, plan, deleted); }
  catch (error) {
    if (error instanceof RpcError) throw error;
    throw new RpcError("volume_unavailable", `Could not verify archive storage: ${(error as Error).message}`);
  }
}

async function sampleArchives(hooks: FamilyArchiveHooks, plan: HousekeepingReserveParams, deleted: ReadonlySet<string>): Promise<ArchiveSpaceSample[]> {
  if (!plan.guardHeadroom) return [];
  const members = plan.branches.flatMap((branch) => branch.members);
  const perInstance = new Map<string, ThreadFamilyMember[]>();
  for (const member of members) {
    const storeMembers = perInstance.get(member.instance) ?? [];
    storeMembers.push(member);
    perInstance.set(member.instance, storeMembers);
  }
  const journal = sampleArchiveSpace(hooks.home, 64 * 1024);
  journal.members = plan.deleteAddresses ?? members.map((member) => member.address);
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
    const sampleStore = plan.action === "delete" ? provider?.deleteSpace : provider?.archiveSpace;
    if (!sampleStore) throw new RpcError("volume_unavailable", "The harness cannot verify its native write volume.");
    const addresses = storeMembers.map((member) => member.address);
    const existing = storeMembers.filter((member) => !deleted.has(member.address)).map((member) => member.nativeId);
    for (const sample of await sampleStore.call(provider, existing)) {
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
  if (!Array.isArray(plan.branches) || (!plan.branches.length && plan.action !== "delete") || !Number.isSafeInteger(plan.memberCount)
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
  if (plan.action === "delete") hooks.checkDeleteAdmission(plan.deleteAddresses ?? []);
  journal.reserve(plan, space);
}

async function deleteReadBack(hooks: FamilyArchiveHooks, selected: DeleteEvidence[],
  nativeError?: string, commitStarted = false): Promise<ThreadFamilyApplyResult> {
  const members: ThreadFamilyMemberResult[] = [];
  let stopReason: string | undefined;
  for (const proof of selected) {
    const member: ThreadFamilyMemberResult = {
      address: proof.address, wasArchived: proof.observation.info.archived, disposition: "unresolved",
    };
    try {
      const provider = hooks.provider(proof.instance, proof.storeKey);
      if (!provider?.observeDelete) throw new Error("The reviewed harness store is no longer available.");
      const observed = await provider.observeDelete(proof.observation);
      if (hooks.provider(proof.instance, proof.storeKey) !== provider) {
        throw new Error("The reviewed harness store changed during Delete read-back.");
      }
      member.disposition = observed.disposition === "removed" ? "deleted" : observed.disposition === "unchanged" ? "failed" : "partial";
      member.reason = observed.detail ?? (member.disposition === "failed" ? nativeError ?? "The harness left the session unchanged." : undefined);
      try {
        const work = hooks.deleteWork(proof.address);
        if (work !== proof.work && !(commitStarted && work === "no local record")) {
          throw new Error("Work arrived while the harness was deleting this member.");
        }
      } catch (error) {
        member.reason = [member.reason, (error as Error).message, "YAAC kept the reviewed thread histories."].filter(Boolean).join(" ");
        stopReason ??= member.reason;
      }
    } catch (error) {
      member.reason = (error as Error).message;
    }
    if (member.disposition !== "deleted") stopReason ??= member.reason ?? "The native Delete was not fully verified.";
    members.push(member);
  }
  return { members, ...(stopReason ? { stopReason } : {}) };
}

function verifyDeleteCommit(hooks: FamilyArchiveHooks) {
  return async (plan: HousekeepingReserveParams, evidence: DeleteEvidence[],
    baseline: readonly ArchiveSpaceSample[], commitStarted: boolean): Promise<void> => {
    const deleted = new Set(evidence.map((member) => member.address));
    const space = await archiveStorage(hooks, plan, deleted);
    checkArchiveStorage(baseline, space, deleted);
    const current = await deleteReadBack(hooks, evidence, undefined, commitStarted);
    if (current.stopReason) throw new RpcError("outcome_unknown", current.stopReason);
    hooks.checkDeleteAdmission(plan.deleteAddresses ?? []);
  };
}

export function commitFamilyDelete(journal: RetentionJournal, hooks: FamilyArchiveHooks, command: HousekeepingCommandRef,
  publish: (evidence: DeleteEvidence[]) => Promise<void>): Promise<void> {
  return journal.commitDelete(command, verifyDeleteCommit(hooks), publish);
}

async function verifyDeletedMembers(journal: RetentionJournal, hooks: FamilyArchiveHooks, plan: HousekeepingReserveParams): Promise<Set<string>> {
  if (plan.action !== "delete") return new Set();
  const evidence = journal.verifiedDeletes(plan.cleanupId);
  const observed = await deleteReadBack(hooks, evidence);
  if (observed.stopReason) throw new RpcError("outcome_unknown", observed.stopReason);
  return new Set(evidence.map((proof) => proof.address));
}

async function prepareDelete(
  journal: RetentionJournal, hooks: FamilyArchiveHooks, plan: HousekeepingReserveParams, scope: string,
  baseline: readonly ArchiveSpaceSample[], recordSpace: (samples: ArchiveSpaceSample[]) => void,
  bindDeletion: (evidence: DeleteEvidence[]) => void,
  recordPermanentStop: (reason: string) => void,
): Promise<() => Promise<ThreadFamilyApplyResult>> {
  const deleted = await verifyDeletedMembers(journal, hooks, plan);
  const before = await archiveStorage(hooks, plan, deleted);
  checkArchiveStorage(baseline, before, deleted);
  const expected = new Map(plan.branches.flatMap((branch) => branch.members).map((member) => [member.address, member]));
  const remaining = [...expected.values()].filter((member) => !deleted.has(member.address));
  await releaseNativeViews(hooks, remaining);
  const evidence = new Map<string, NativeDeleteMember>();
  const current = await readScopes(hooks, plan, deleted, evidence);
  const selected: DeleteEvidence[] = [];
  const currentWork = new Map<string, string>();
  for (const member of current) {
    assertReviewed(expected.get(member.address)!, member, undefined);
    assertIdle(hooks, member);
    const work = hooks.deleteWork(member.address);
    currentWork.set(member.address, work);
    if (member.nativeScope !== scope) continue;
    const observation = evidence.get(member.address);
    if (!observation) throw new RpcError("family_changed", "The native Delete proof was not available.");
    selected.push({ address: member.address, instance: member.instance, storeKey: member.storeKey, observation, work });
  }
  const root = selected.find((member) => member.address === scope);
  const provider = root && hooks.provider(root.instance, root.storeKey);
  if (!root || !provider?.remove || !provider.observeDelete) {
    throw new RpcError("capability_missing", "The harness cannot verify and delete the reviewed scope.");
  }
  const affected = new Set(selected.map((member) => member.address));
  // Where the adapter can delete a leaf on its own, reaching an ancestor
  // before a descendant would authorize a larger native cascade than planned.
  for (const member of remaining) {
    if (affected.has(member.address)) continue;
    for (let parent = member.parent; parent; parent = expected.get(parent)?.parent) {
      if (affected.has(parent)) throw new RpcError("family_changed", "A reviewed descendant must settle before its parent.");
    }
  }
  bindDeletion(selected);
  return async () => {
    let nativeError: string | undefined;
    try {
      for (const [address, work] of currentWork) {
        if (hooks.deleteWork(address) !== work) throw new RpcError("family_changed", "Work arrived before native Delete.");
      }
      hooks.checkDeleteAdmission(plan.deleteAddresses ?? []);
    } catch (error) {
      const reason = (error as Error).message;
      return { stopReason: reason, members: selected.map((proof) => ({ address: proof.address,
        wasArchived: proof.observation.info.archived, disposition: "blocked", reason })) };
    }
    try { await provider.remove!(root.observation.info.native); }
    catch (error) { nativeError = (error as Error).message; }
    const result = await deleteReadBack(hooks, selected, nativeError);
    try {
      for (const [address, work] of currentWork) {
        if (!affected.has(address) && hooks.deleteWork(address) !== work) {
          throw new RpcError("retention_stopped", "Work arrived in another member during native Delete.");
        }
      }
      const settled = new Set([...deleted, ...result.members.filter((m) => m.disposition === "deleted").map((m) => m.address)]);
      const after = await archiveStorage(hooks, plan, settled);
      recordSpace(after);
      result.storeGrowthBytes = checkArchiveStorage(baseline, after, settled, { before, members: affected });
    } catch (error) {
      result.stopReason ??= (error as Error).message;
      // A recovered ledger or free-space report can be checked again.
      // A measured overrun or changed work observed inside the call stands.
      if (error instanceof RpcError && (error.code === "retention_stopped"
        || (error.code === "retention_headroom" && error.data && typeof error.data === "object" && "growthBytes" in error.data))) {
        recordPermanentStop(error.message);
      }
    }
    return result;
  };
}

/** Refresh every participant's observation before the hub selects the next
 * native scope. The executing participant rechecks locally at invocation. */
export function renewFamilyArchive(journal: RetentionJournal, hooks: FamilyArchiveHooks, command: HousekeepingCommandRef): Promise<void> {
  return journal.renew(command, async (plan, completed) => {
    const expected = new Map(plan.branches.flatMap((branch) => branch.members).map((member) => [member.address, member]));
    const deleted = await verifyDeletedMembers(journal, hooks, plan);
    await releaseNativeViews(hooks, [...expected.values()].filter((member) => !deleted.has(member.address)));
    for (const member of await readScopes(hooks, plan, deleted)) {
      assertIdle(hooks, member);
      assertReviewed(expected.get(member.address)!, member, completed.get(member.address));
    }
    if (plan.action === "delete") hooks.checkDeleteAdmission(plan.deleteAddresses ?? []);
  });
}

export function applyFamilyArchive(journal: RetentionJournal, hooks: FamilyArchiveHooks, params: ThreadFamilyApplyParams): Promise<ThreadFamilyApplyResult> {
  return journal.apply(params, async (plan, scope, settled, baseline, recordSpace, bindDeletion, recordPermanentStop) => {
    if (plan.action === "delete") return prepareDelete(journal, hooks, plan, scope, baseline, recordSpace, bindDeletion, recordPermanentStop);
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
      const result = await recordReadBack(hooks, selected, readBack, archive, stopReason, nativeError);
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
  if (!params.opId) return journal.verifyDeleteStatus(params, verifyDeleteCommit(hooks));
  return journal.reconcile(params, async (plan, scope, deletion, commitStarted) => {
    if (plan.action === "delete") {
      const result = await deleteReadBack(hooks, deletion ?? [], undefined, commitStarted);
      try { hooks.checkDeleteAdmission(plan.deleteAddresses ?? []); }
      catch (error) { result.stopReason ??= (error as Error).message; }
      return result;
    }
    const expected = plan.branches.flatMap((branch) => branch.members).filter((member) => member.nativeScope === scope);
    try {
      const observed = await readScopes(hooks, plan);
      let stopReason: string | undefined;
      for (const current of observed) {
        try { assertIdle(hooks, current); }
        catch (error) { stopReason ??= (error as Error).message; }
      }
      return await recordReadBack(hooks, expected, observed, plan.action === "archive", stopReason);
    } catch (error) {
      return { members: [], stopReason: (error as Error).message };
    }
  });
}
