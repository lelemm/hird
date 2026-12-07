// The target's durable half of a family retention operation. In particular, a
// started native command without a recorded answer does not execute again.

import * as fs from "node:fs";
import * as path from "node:path";
import type {
  HousekeepingCommandRef,
  HousekeepingReserveParams,
  HousekeepingStatusParams,
  HousekeepingStatusResult,
  ThreadFamilyApplyParams,
  ThreadFamilyApplyResult,
  ThreadFamilyMember,
  ThreadFamilyMemberResult,
} from "../protocol/generated/types.js";
import type { NativeDeleteMember } from "../providers/types.js";
import { canonical } from "../protocol/json.js";
import { RpcError } from "../protocol/rpc.js";
import { ensureDir, fsyncMeasuredSync, sha256Hex, syncDirectory, writeCompleteSync } from "../util/fsx.js";
import { recoverFileLines } from "../util/recovery.js";
import type { ArchiveSpaceSample } from "./retention-space.js";

const LEASE_MS = 120_000;

/** Target-owned proof captured before a native call and retained for read-back. */
export interface DeleteEvidence {
  address: string;
  instance: string;
  storeKey: string;
  observation: NativeDeleteMember;
  work: string;
}

type Command = {
  cleanupId: string;
  opId: string;
  inputDigest: string;
};
type StepResult = {
  cleanupId: string;
  opId: string;
  result: ThreadFamilyApplyResult;
  space?: ArchiveSpaceSample[];
  permanentStop?: string;
};
type Entry =
  | (Command & { kind: "reserve"; plan: HousekeepingReserveParams; baseline: ArchiveSpaceSample[]; expires: number })
  | (Command & { kind: "renew"; expires: number })
  | (Command & { kind: "release" })
  | (Command & { kind: "apply"; scope: string; deletion?: DeleteEvidence[] })
  | (Command & { kind: "deleteCommit" })
  | { kind: "deleteCommitted"; cleanupId: string; opId: string }
  | { kind: "unstarted"; cleanupId: string; opId: string }
  | (StepResult & { kind: "result" })
  | (StepResult & { kind: "deleteObserved" });

interface Receipt {
  entry: Exclude<Entry, { kind: "result" | "deleteObserved" | "unstarted" | "deleteCommitted" }>;
  result?: ThreadFamilyApplyResult;
  observed?: ThreadFamilyApplyResult;
  changedNative?: boolean;
  permanentStop?: string;
  committed?: boolean;
}

type VerifyDelete = (plan: HousekeepingReserveParams, evidence: DeleteEvidence[],
  baseline: readonly ArchiveSpaceSample[], commitStarted: boolean) => Promise<void>;

function latest(receipt: Receipt): ThreadFamilyApplyResult | undefined {
  return receipt.observed ?? receipt.result;
}

interface Reservation {
  plan: HousekeepingReserveParams;
  baseline: ArchiveSpaceSample[];
  byAddress: Map<string, ThreadFamilyMember>;
  deleteAddresses: Set<string>;
  expires: number;
  released: boolean;
  steps: Map<string, Receipt>;
  commit?: Receipt;
}

function inputDigest(method: string, params: HousekeepingCommandRef): string {
  return sha256Hex(canonical([method, params]));
}

function validate(command: HousekeepingCommandRef): void {
  if (typeof command.cleanupId !== "string" || !command.cleanupId || typeof command.opId !== "string" || !command.opId
    || typeof command.family !== "string" || !command.family.includes("/")
    || typeof command.planDigest !== "string" || !/^[a-f0-9]{64}$/.test(command.planDigest)
    || !Number.isSafeInteger(command.coordinatorEpoch) || command.coordinatorEpoch < 1
    || (!["archive", "restore", "delete"].includes(command.action))) {
    throw new RpcError("invalid_params", "The retention command is missing its operation identity.");
  }
}

export class RetentionJournal {
  private readonly file: string;
  private readonly operations = new Map<string, Reservation>();
  private readonly receipts = new Map<string, Receipt>();
  private readonly unstarted = new Map<string, string>();
  private readonly preparing = new Map<string, string>();
  private readonly sealed = new Set<string>();
  private readonly invoking = new Set<string>();
  private readonly committing = new Map<string, { info: Command; work: Promise<void> }>();
  private readonly closedDeleteAddresses = new Map<string, string>();
  private readonly removedNatives = new Set<string>();
  private readonly retiredAddresses = new Set<string>();
  private readonly committedNativeRemovals = new Set<string>();
  private usable = true;

  constructor(private readonly home: string, log: (line: string) => void, private readonly now = Date.now,
    private readonly requireOwner = () => {}) {
    this.file = path.join(home, "housekeeping", "ops", "thread-family.jsonl");
    try {
      const exists = recoverFileLines(this.file, row => this.replay(row as Entry), () => {
        this.usable = false;
        log("Family retention journal ends in a partial record. Review is required before another operation.");
      }, false);
      if (exists && this.usable) {
        // Windows FlushFileBuffers requires a writable handle even when the log is unchanged.
        const fd = fs.openSync(this.file, "r+");
        try { fsyncMeasuredSync(fd, "housekeeping/ops/thread-family.jsonl"); }
        finally { fs.closeSync(fd); }
        this.syncNames(path.dirname(this.file));
      }
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "ENOENT") {
        this.usable = false;
        log(`Family retention journal is unavailable: ${(error as Error).message}`);
      }
    }
  }

  private replay(entry: Entry): void {
    if (entry.kind === "reserve") {
      const byAddress = new Map(entry.plan.branches.flatMap((branch) => branch.members.map((member) => [member.address, member] as const)));
      const deleteAddresses = new Set(entry.plan.deleteAddresses ?? []);
      this.operations.set(entry.cleanupId, { plan: entry.plan, baseline: entry.baseline, byAddress,
        deleteAddresses, expires: entry.expires, released: false, steps: new Map() });
      for (const address of deleteAddresses) this.closedDeleteAddresses.set(address, entry.cleanupId);
      this.receipts.set(entry.opId, { entry });
      return;
    }
    const operation = this.operations.get(entry.cleanupId);
    if (!operation) throw new Error("A retention command has no reservation.");
    if (entry.kind === "unstarted") {
      if (this.receipts.has(entry.opId)) throw new Error("An admitted retention command cannot be sealed as unstarted.");
      this.unstarted.set(entry.opId, entry.cleanupId);
      this.sealed.add(entry.cleanupId);
      return;
    }
    if (entry.kind === "deleteCommitted") {
      if (operation.commit?.entry.opId !== entry.opId) throw new Error("A Delete commit has no durable intent.");
      operation.commit.committed = true;
      for (const address of operation.deleteAddresses) this.retiredAddresses.add(address);
      for (const proof of this.verifiedDeletes(entry.cleanupId)) {
        this.committedNativeRemovals.add(JSON.stringify([proof.instance, proof.storeKey, proof.observation.info.native]));
      }
      return;
    }
    if (entry.kind === "result" || entry.kind === "deleteObserved") {
      const receipt = this.receipts.get(entry.opId);
      if (receipt?.entry.kind !== "apply" || receipt.entry.cleanupId !== entry.cleanupId) {
        throw new Error("A retention result has no native command.");
      }
      if (entry.kind === "result") {
        receipt.result = entry.result;
        receipt.permanentStop = entry.permanentStop;
      } else receipt.observed = entry.result;
      if (receipt.entry.deletion) {
        receipt.changedNative ||= entry.result.members.some((member) => member.disposition === "deleted" || member.disposition === "partial");
        const removed = new Set(entry.result.members.filter((member) => member.disposition === "deleted").map((member) => member.address));
        for (const proof of receipt.entry.deletion) {
          const key = this.nativeProofKey(proof.instance, proof.storeKey, proof.observation.info.native, proof.observation.info.createdAt);
          if (removed.has(proof.address)) this.removedNatives.add(key);
          else this.removedNatives.delete(key);
        }
      }
      return;
    }
    const receipt = { entry };
    if (entry.kind === "renew") operation.expires = entry.expires;
    else if (entry.kind === "release") {
      operation.released = true;
      for (const address of operation.deleteAddresses) this.closedDeleteAddresses.delete(address);
    }
    else if (entry.kind === "apply") operation.steps.set(entry.scope, receipt);
    else if (entry.kind === "deleteCommit") operation.commit = receipt;
    else throw new Error("The retention journal contains an unsupported record.");
    this.receipts.set(entry.opId, receipt);
  }

  private write(entry: Entry): void {
    if (!this.usable) throw new RpcError("retention_journal_unavailable", "The target could not verify its retention journal.");
    try {
      this.requireOwner();
      const directory = path.dirname(this.file);
      ensureDir(directory);
      const newFile = !fs.existsSync(this.file);
      const fd = fs.openSync(this.file, "a", 0o600);
      try {
        writeCompleteSync(fd, JSON.stringify(entry) + "\n", this.file);
        fsyncMeasuredSync(fd, "housekeeping/ops/thread-family.jsonl");
      } finally {
        fs.closeSync(fd);
      }
      if (newFile) this.syncNames(directory);
      this.replay(entry);
    } catch (error) {
      this.usable = false;
      throw new RpcError("retention_journal_unavailable", `The target could not journal this step: ${(error as Error).message}`);
    }
  }

  private syncNames(directory: string): void {
    for (let parent = directory; ; parent = path.dirname(parent)) {
      syncDirectory(parent);
      if (parent === this.home || path.dirname(parent) === parent) break;
    }
  }

  private duplicate(method: string, command: HousekeepingCommandRef): { info: Command; receipt?: Receipt } {
    validate(command);
    const info = { cleanupId: command.cleanupId, opId: command.opId, inputDigest: inputDigest(method, command) };
    if (this.unstarted.has(command.opId)) throw new RpcError("retention_stopped", "This command was sealed before it could start.");
    const receipt = this.receipts.get(command.opId);
    if (receipt && receipt.entry.inputDigest !== info.inputDigest) {
      throw new RpcError("invalid_params", "The operation id belongs to another command.", { reason: "op_id_conflict" });
    }
    return { info, ...(receipt ? { receipt } : {}) };
  }

  private unsettled(operation: Reservation): boolean {
    return [...this.preparing.values()].includes(operation.plan.cleanupId)
      || Boolean(operation.commit && !operation.commit.committed)
      || [...operation.steps.values()].some((step) => {
        const result = latest(step);
        return !result || result.members.some((m) => m.disposition === "unresolved");
      });
  }

  private holds(operation: Reservation): boolean {
    // The lease controls starting a new invocation. Another target may still
    // be inside a native call. Only an explicit release opens admission again.
    return !operation.released;
  }

  get admissionUncertain(): boolean { return !this.usable; }

  fenced(address: string, knownOnly = false): boolean {
    if (!knownOnly && !this.usable) return true;
    for (const operation of this.operations.values()) {
      if (this.holds(operation) && (operation.byAddress.has(address) || operation.deleteAddresses.has(address))) return true;
    }
    return false;
  }

  isAcceptedReserve(plan: HousekeepingReserveParams): boolean {
    return this.duplicate("reserve", plan).receipt != null;
  }

  reserve(plan: HousekeepingReserveParams, baseline: ArchiveSpaceSample[]): void {
    const { info, receipt } = this.duplicate("reserve", plan);
    if (receipt) return;
    const old = this.operations.get(plan.cleanupId);
    if (old) {
      throw new RpcError("family_reserved", "This operation already reserved a family. Reconcile it before reserving again.");
    }
    const members = plan.branches.flatMap((branch) => branch.members);
    const gateways = new Set(plan.deleteAddresses ?? []);
    const deletion = plan.action === "delete";
    if ((!members.length && !deletion) || members.length > plan.memberCount || (plan.memberCount !== 1 && !plan.guardHeadroom)
      || (plan.guardHeadroom && !baseline.length) || new Set(members.map((m) => m.address)).size !== members.length
      || (deletion && (gateways.size !== plan.memberCount || members.some((member) => !gateways.has(member.address))))
      || (!deletion && gateways.size)) {
      throw new RpcError("invalid_params", "A verified, non-overlapping target scope is required.");
    }
    if (members.some((m) => this.fenced(m.address)) || [...gateways].some((address) => this.fenced(address))) throw new RpcError("family_reserved", "A member is reserved by another family operation.");
    this.write({ ...info, kind: "reserve", plan, baseline, expires: this.now() + LEASE_MS });
  }

  private matching(command: HousekeepingCommandRef, allowExpiry = false): Reservation {
    const operation = this.operations.get(command.cleanupId);
    if (!operation || operation.released || operation.plan.coordinatorEpoch !== command.coordinatorEpoch
      || operation.plan.planDigest !== command.planDigest || operation.plan.action !== command.action
      || operation.plan.family !== command.family || (!allowExpiry && operation.expires <= this.now())) {
      throw new RpcError("family_reservation_lost", "The current coordinator no longer holds this family reservation.");
    }
    return operation;
  }

  async renew(command: HousekeepingCommandRef, check: (plan: HousekeepingReserveParams,
    completed: ReadonlyMap<string, ThreadFamilyMemberResult>) => Promise<void>): Promise<void> {
    const { info, receipt } = this.duplicate("renew", command);
    if (receipt) return;
    const operation = this.matching(command);
    if (this.unsettled(operation)) throw new RpcError("outcome_unknown", "The native command still needs reconciliation.");
    const count = operation.steps.size;
    const completed = new Map([...operation.steps.values()].flatMap((step) =>
      (step.result?.members ?? []).map((member) => [member.address, member] as const)));
    await check(operation.plan, completed);
    if (this.matching(command) !== operation || operation.steps.size !== count || this.receipts.has(command.opId)) {
      throw new RpcError("family_changed", "The verified reservation changed during its renewal.");
    }
    this.write({ ...info, kind: "renew", expires: this.now() + LEASE_MS });
  }

  verifiedDeletes(cleanup: string): DeleteEvidence[] {
    const operation = this.operations.get(cleanup);
    if (!operation) return [];
    return [...operation.steps.values()].flatMap((step) =>
      step.entry.kind === "apply" ? (step.entry.deletion ?? []).filter((proof) =>
        latest(step)?.members.some((member) => member.address === proof.address && member.disposition === "deleted")) : []);
  }

  private deleteProof(operation: Reservation): DeleteEvidence[] {
    const evidence = this.verifiedDeletes(operation.plan.cleanupId);
    if (evidence.length !== operation.byAddress.size
      || [...operation.steps.values()].some((step) => !latest(step) || latest(step)?.stopReason)) {
      throw new RpcError("retention_stopped", "This participant has not verified all native removals.");
    }
    return evidence;
  }

  private async verifyDelete(operation: Reservation, verify: VerifyDelete): Promise<DeleteEvidence[]> {
    const evidence = this.deleteProof(operation);
    await verify(operation.plan, evidence, operation.baseline, Boolean(operation.commit));
    if (!this.usable) throw new RpcError("retention_journal_unavailable", "The target could not verify its retention journal.");
    if (operation.released) throw new RpcError("family_reservation_lost", "The Delete reservation has been released.");
    this.deleteProof(operation);
    return evidence;
  }

  async verifyDeleteStatus(params: HousekeepingStatusParams, verify: VerifyDelete): Promise<HousekeepingStatusResult> {
    const status = this.status(params);
    const operation = this.operations.get(params.cleanupId);
    if (operation?.plan.action !== "delete") return status;
    if (operation.released) return { ...status, status: "unknown" };
    try {
      await this.verifyDelete(operation, verify);
      return { ...status, status: "complete" };
    } catch (error) {
      return { ...status, status: "needsReconciliation", stopReason: (error as Error).message };
    }
  }

  async commitDelete(command: HousekeepingCommandRef, verify: VerifyDelete,
    publish: (evidence: DeleteEvidence[]) => Promise<void>): Promise<void> {
    const { info, receipt } = this.duplicate("deleteCommit", command);
    if (receipt?.committed) return;
    const inflight = this.committing.get(info.cleanupId);
    if (inflight) {
      if (info.inputDigest === inflight.info.inputDigest) return inflight.work;
      throw new RpcError("retention_stopped", "Another local Delete commit is in progress for this family.");
    }
    const work = this.finishDeleteCommit(command, info, verify, publish);
    this.committing.set(info.cleanupId, { info, work });
    try { await work; }
    finally { this.committing.delete(info.cleanupId); }
  }

  private async finishDeleteCommit(command: HousekeepingCommandRef, info: Command, verify: VerifyDelete,
    publish: (evidence: DeleteEvidence[]) => Promise<void>): Promise<void> {
    const operation = this.matching(command, true);
    if (operation.plan.action !== "delete"
      || (operation.commit && operation.commit.entry.opId !== command.opId)) {
      throw new RpcError("retention_stopped", "This participant has not verified all native removals.");
    }
    const evidence = await this.verifyDelete(operation, verify);
    this.duplicate("deleteCommit", command);
    if (operation.commit?.entry.opId === command.opId && operation.commit.committed) return;
    if (this.matching(command, true) !== operation || (operation.commit && operation.commit.entry.opId !== command.opId)) {
      throw new RpcError("family_changed", "The reserved Delete changed before its local commit.");
    }
    if (!operation.commit) this.write({ ...info, kind: "deleteCommit" });
    await publish(evidence);
    this.write({ kind: "deleteCommitted", cleanupId: command.cleanupId, opId: command.opId });
  }

  get hasClosedDeletes(): boolean { return this.closedDeleteAddresses.size > 0; }

  deleteReservation(address: string): string | undefined {
    return this.closedDeleteAddresses.get(address);
  }

  retiredAddress(address: string): boolean {
    return this.retiredAddresses.has(address);
  }

  committedNativeDelete(instance: string, storeKey: string | null | undefined, native: string): boolean {
    return this.committedNativeRemovals.has(JSON.stringify([instance, storeKey, native]));
  }

  private nativeProofKey(instance: string, storeKey: string | null | undefined, native: string, incarnation: string | undefined): string {
    return JSON.stringify([instance, storeKey, native, incarnation]);
  }

  deletedNative(instance: string, storeKey: string | null | undefined, native: string, incarnation: string | undefined): boolean {
    return this.removedNatives.has(this.nativeProofKey(instance, storeKey, native, incarnation));
  }

  release(command: HousekeepingCommandRef): string[] {
    const { info, receipt } = this.duplicate("release", command);
    if (receipt) return [];
    const operation = this.matching(command, true);
    if (this.unsettled(operation) || (operation.plan.action === "delete" && !operation.commit?.committed
      && [...operation.steps.values()].some((step) => step.changedNative))) {
      throw new RpcError("outcome_unknown", "Reconcile the native step before releasing the family.");
    }
    this.write({ ...info, kind: "release" });
    return [...operation.byAddress.keys()];
  }

  async apply(
    params: ThreadFamilyApplyParams,
    prepare: (plan: HousekeepingReserveParams, scope: string, done: readonly ThreadFamilyMemberResult[],
      baseline: readonly ArchiveSpaceSample[], observe: (samples: ArchiveSpaceSample[]) => void,
      bindDeletion: (evidence: DeleteEvidence[]) => void, recordPermanentStop: (reason: string) => void,
    ) => Promise<() => Promise<ThreadFamilyApplyResult>>,
  ): Promise<ThreadFamilyApplyResult> {
    const { info, receipt } = this.duplicate("apply", params);
    if (receipt) {
      if (receipt.result) return receipt.result;
      throw new RpcError("outcome_unknown", "The native command is already in progress or needs reconciliation. Read its status.");
    }
    const operation = this.matching(params);
    if (this.sealed.has(params.cleanupId) || this.unsettled(operation) || operation.steps.has(params.scope) || [...operation.steps.values()].some((s) =>
      s.result?.stopReason || s.result?.members.some((m) => !["done", "already", "deleted"].includes(m.disposition)))) {
      throw new RpcError("retention_stopped", "This family operation cannot start another native step.");
    }
    if (!operation.byAddress.has(params.scope) || ![...operation.byAddress.values()].some((m) => m.nativeScope === params.scope)) {
      throw new RpcError("invalid_params", "The native scope was not in the reviewed family.");
    }
    const done = [...operation.steps.values()].flatMap((s) => s.result?.members ?? []);
    const settledScopes = operation.steps.size;
    let space: ArchiveSpaceSample[] | undefined;
    let deletion: DeleteEvidence[] | undefined;
    let permanentStop: string | undefined;
    let invoke: () => Promise<ThreadFamilyApplyResult>;
    this.preparing.set(params.opId, params.cleanupId);
    try {
      invoke = await prepare(operation.plan, params.scope, done, operation.baseline,
        (observed) => { space = observed; }, (evidence) => { deletion = evidence; }, (reason) => { permanentStop = reason; });
    } finally {
      this.preparing.delete(params.opId);
    }
    // Prepare may have yielded while the lease expired or another command acquired the step.
    if (this.matching(params) !== operation || this.receipts.has(params.opId)
      || this.sealed.has(params.cleanupId) || this.unsettled(operation) || operation.steps.size !== settledScopes) {
      throw new RpcError("family_changed", "The family changed while the native step was being checked.");
    }
    if (operation.plan.action === "delete" && !deletion?.length) {
      throw new RpcError("retention_stopped", "The native Delete footprint was not verified.");
    }
    this.write({ ...info, kind: "apply", scope: params.scope, ...(deletion ? { deletion } : {}) });
    this.invoking.add(params.opId);
    try {
      const result = await invoke();
      this.write({ kind: "result", cleanupId: params.cleanupId, opId: params.opId, result, space, permanentStop });
      return result;
    } finally {
      this.invoking.delete(params.opId);
    }
  }

  async reconcile(
    params: HousekeepingStatusParams,
    readBack: (plan: HousekeepingReserveParams, scope: string,
      deletion: DeleteEvidence[] | undefined, commitStarted: boolean) => Promise<ThreadFamilyApplyResult>,
  ): Promise<HousekeepingStatusResult> {
    const opId = params.opId;
    const operation = this.operations.get(params.cleanupId);
    const receipt = opId ? this.receipts.get(opId) : undefined;
    if (opId && operation && !receipt && !this.unstarted.has(opId) && !this.preparing.has(opId)) {
      // Closing the intent is durable too. A delayed frame cannot start it
      // after the coordinator has used the missing receipt to settle the step.
      this.write({ kind: "unstarted", cleanupId: params.cleanupId, opId });
    }
    const previous = receipt && latest(receipt);
    const activeDelete = operation?.plan.action === "delete" && !operation.released && !operation.commit?.committed;
    const settled = previous && !previous.members.some((m) =>
      m.disposition === "unresolved" || (activeDelete && (m.disposition === "deleted" || m.disposition === "partial")));
    if (!opId || !operation || receipt?.entry.kind !== "apply" || receipt.entry.cleanupId !== params.cleanupId
      || this.invoking.has(opId) || settled) {
      return this.status(params);
    }
    this.invoking.add(opId);
    try {
      const result = await readBack(operation.plan, receipt.entry.scope, receipt.entry.deletion, Boolean(operation.commit));
      if (activeDelete && previous && result.members.length) {
        result.storeGrowthBytes = previous.storeGrowthBytes;
        for (const member of result.members) {
          const prior = previous.members.find((m) => m.address === member.address);
          if (member.disposition === "failed" && receipt.changedNative) {
            member.disposition = "unresolved";
            member.reason = "The reviewed native session was present again during Delete read-back.";
            result.stopReason = member.reason;
          }
          if (prior?.disposition === "deleted" && member.disposition === "partial") {
            member.disposition = "unresolved";
            member.reason ??= "The verified native footprint changed after Delete.";
          }
        }
        result.stopReason ??= receipt.permanentStop;
        if (canonical(result) !== canonical(previous)) {
          this.write({ kind: "deleteObserved", cleanupId: params.cleanupId, opId, result });
        }
      } else if (result.members.length && !result.members.some((m) => m.disposition === "unresolved")) {
        this.write({ kind: "result", cleanupId: params.cleanupId, opId, result });
      }
    } finally {
      this.invoking.delete(opId);
    }
    return this.status(params);
  }

  status(params: HousekeepingStatusParams): HousekeepingStatusResult {
    if (!this.usable) throw new RpcError("retention_journal_unavailable", "The target could not verify its retention journal.");
    const operation = this.operations.get(params.cleanupId);
    if (!operation) return { status: "unknown", members: [] };
    if (params.opId && this.unstarted.get(params.opId) === params.cleanupId) return { status: "notStarted", members: [] };
    if (params.opId && this.preparing.get(params.opId) === params.cleanupId) return { status: "running", members: [] };
    const receipt = params.opId ? this.receipts.get(params.opId) : null;
    if (params.opId && receipt?.entry.cleanupId !== params.cleanupId) return { status: "unknown", members: [] };
    if (receipt?.entry.kind === "deleteCommit") {
      return { status: receipt.committed ? "complete" : "needsReconciliation", members: [] };
    }
    const steps = receipt ? [receipt] : [...operation.steps.values()];
    const members = steps.flatMap((step) => latest(step)?.members ?? []);
    const growth = Math.max(0, ...steps.map((step) => latest(step)?.storeGrowthBytes ?? 0));
    const stopReason = steps.map(latest).find((result) => result?.stopReason)?.stopReason;
    const details = { members, ...(growth ? { storeGrowthBytes: growth } : {}), ...(stopReason ? { stopReason } : {}) };
    if (steps.some((step) => step.entry.kind === "apply" && (!latest(step) || latest(step)?.members.some((m) => m.disposition === "unresolved")))) {
      return { status: "needsReconciliation", ...details };
    }
    if (stopReason
      || members.some((member) => member.disposition === "blocked" || member.disposition === "failed" || member.disposition === "partial")) return { status: "stopped", ...details };
    return { status: operation.released || (receipt?.entry.kind === "apply" && receipt.result) ? "complete" : "running", ...details };
  }
}
