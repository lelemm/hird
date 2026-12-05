import { constants as bufferConstants } from "node:buffer";
import * as fs from "node:fs";
import * as path from "node:path";
import type { Receipt } from "../protocol/generated/types.js";
import { checksumFile, type Persistence } from "../util/persist.js";
import { sha256Hex } from "../util/fsx.js";
import { RecoveryError, recoveryJson, recoveryObject } from "../util/recovery.js";
import { verifyLegacyBackup, type MeshMigration } from "./backup.js";
import { legacyAlias, matchesShortLegacyProof, outputFileSize as byteSize, shortLegacyOutput, toolOutputs,
  type ShortLegacyProof } from "./legacy-outputs.js";
import { readFormatOne, SPAWN_RESULT, TURN_REPORT, type MessageRecord } from "./store.js";
import { TransactionalMeshStore, type ReadOnly } from "./transaction-store.js";
import { meshTransactionsDir } from "./transactions.js";

type ExportedTool =
  | { source: string; destination: string; sourceBytes: bigint; bytes: bigint }
  | { destination: string; body: string; bytes: bigint };

export interface LegacyRollback {
  messageCount: number;
  settled: number;
  quarantined: number;
  deduplicated: number;
  sourceRows: number;
  receiptsOwed: number;
  pendingReports: number;
  outputs: number;
  inheritedShortOutputs: number;
}

const uncertain: Receipt = {
  status: "outcomeUnknown",
  detail: "Held during rollback to prevent a repeat. Check its original transcript before sending again.",
};

/** The operator keeps a separate copy of the stopped home. Check its mesh recovery set. */
async function verifyPreservedMesh(home: string, preserved: string, owner: Persistence): Promise<void> {
  const live = meshTransactionsDir(home);
  const saved = meshTransactionsDir(preserved);
  const names = (directory: string) => fs.readdirSync(directory).filter(name =>
    name === "snapshot.jsonl" || /^changes-[1-9][0-9]*\.jsonl$/.test(name)).sort();
  const required = names(live);
  if (JSON.stringify(required) !== JSON.stringify(names(saved))) throw new Error("mesh rollback: the preserved transaction set differs");
  for (const name of required) {
    const source = path.join(live, name);
    const copy = path.join(saved, name);
    const bytes = (await byteSize(source))!;
    if (await checksumFile(source, bytes) !== await checksumFile(copy, bytes)) {
      throw new Error(`mesh rollback: ${copy} differs from the stopped home`);
    }
  }
  for (const file of [path.join(preserved, "state.json"), ...required.map(name => path.join(saved, name))]) {
    await owner.runMaintenance(async () => {
      const handle = await fs.promises.open(file, "r");
      try { await handle.sync(); } finally { await handle.close(); }
    });
  }
  await owner.syncDirectory(saved);
  await owner.syncDirectory(path.dirname(saved));
  await owner.syncDirectory(preserved);
}

function verifyLegacyQuestions(dir: string): void {
  const file = path.join(dir, "requests.json");
  // Staged changes can supersede the primary, including when it is absent.
  // An older daemon cannot recover this ledger and its publication state.
  for (const directory of [dir, path.join(dir, "journal")]) {
    let names: string[];
    try { names = fs.readdirSync(directory); }
    catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") continue;
      throw new RecoveryError(directory, "could not verify request recovery files", error);
    }
    if (names.some(name => name === "requests.json.pending-recovery" || name.startsWith("requests.json.pending-recovery."))) {
      throw new RecoveryError(directory, "legacy rollback cannot preserve staged requests; recover the ledger with this build first");
    }
  }
  const requests = recoveryJson<unknown>(file);
  if (requests === undefined) return;
  if (!Array.isArray(requests)) throw new RecoveryError(file, "invalid request ledger");
  for (const request of requests) {
    if (!recoveryObject(request) || typeof request.requestId !== "string" || typeof request.requestKind !== "string"
      || typeof request.state !== "string") throw new RecoveryError(file, "invalid request record");
    if (request.state === "dismissed" || (request.state === "pending" && request.dismissStop)) {
      throw new RecoveryError(file, `legacy rollback cannot preserve request dismissal ${request.requestId}; recover or settle it with this build first`);
    }
    if (request.requestKind !== "question") continue;
    const question = recoveryObject(request.meshQuestion) ? request.meshQuestion : undefined;
    const recovered = recoveryObject(request.recoveredQuestion) ? request.recoveredQuestion : undefined;
    const followup = recoveryObject(recovered?.followup) ? recovered.followup : undefined;
    if (request.state === "pending" || question?.answerIntent || (followup && followup.queued !== true)) {
      throw new RecoveryError(file, `legacy rollback cannot preserve pending question ${request.requestId}; keep using this build until its answer is settled`);
    }
  }
}

async function collectToolExports(home: string, proofs: ReadonlyMap<string, ShortLegacyProof>):
  Promise<{ outputs: ExportedTool[]; inheritedShortOutputs: number }> {
  const outputs: ExportedTool[] = [];
  let inheritedShortOutputs = 0;
  const threads = path.join(home, "threads");
  for (const entry of fs.readdirSync(threads, { withFileTypes: true })) {
    if (!entry.isDirectory()) continue;
    const directory = path.join(threads, entry.name);
    verifyLegacyQuestions(directory);
    for (const [id, output] of toolOutputs(path.join(directory, "journal"), true)) {
      const alias = legacyAlias(entry.name, id);
      const destination = path.join(threads, alias);
      if ("version" in output) {
        const source = `${destination.slice(0, -4)}.${sha256Hex(output.version).slice(0, 32)}.out`;
        const sourceBytes = (await byteSize(source))!;
        if (sourceBytes < BigInt(output.bytes)) throw new RecoveryError(source, "tool body is shorter than its committed length");
        outputs.push({ source, destination, sourceBytes, bytes: BigInt(output.bytes) });
      } else {
        const bytes = BigInt(Buffer.byteLength(output.inline));
        const existing = await byteSize(destination, true);
        if (output.truncated && (output.bytes === undefined || BigInt(output.bytes) > bytes)) {
          const committed = output.bytes === undefined ? undefined : BigInt(output.bytes);
          if (existing === undefined) {
            throw new RecoveryError(destination, "legacy tool output is incomplete");
          }
          if (committed !== undefined && existing < committed) {
            if (!shortLegacyOutput(output) || !await matchesShortLegacyProof(destination, output, existing, proofs.get(alias))) {
              throw new RecoveryError(destination, "legacy tool output is incomplete");
            }
            inheritedShortOutputs++;
          }
          // Format 2 caps this implicit spool at the committed length. The old
          // reader uses the file size, so remove any tail beyond that boundary.
          if (committed !== undefined && existing > committed) {
            outputs.push({ source: destination, destination, sourceBytes: existing, bytes: committed });
          }
        } else if (existing !== undefined) {
          // The old reader checks the alias before looking at the current inline item.
          outputs.push({ destination, body: output.inline, bytes });
        }
      }
    }
  }
  return { outputs, inheritedShortOutputs };
}

function terminalInbox(record: ReadOnly<MessageRecord>): boolean {
  return record.inState === "consumed" || record.inState === "failed" || record.inState === "outcomeUnknown";
}

function mayHaveInboundRelay(record: ReadOnly<MessageRecord>): boolean {
  // Both formats mark locally routed inbox rows as local. A rejected inbound
  // envelope has neither mailbox flag, so keep its ID too.
  return !record.outbox && record.outState !== "local";
}

function mayHaveOutboundRelay(record: ReadOnly<MessageRecord>): boolean {
  return record.outbox && !record.inbox && record.outState !== "local";
}

function carryReceipt(record: MessageRecord, current: ReadOnly<MessageRecord>, quarantined: boolean, remote: boolean): void {
  record.receipt = quarantined || !current.receipt ? { ...uncertain } : { ...current.receipt };
  record.receiptPending = current.receiptPending === true
    || (quarantined && remote && current.inbox && current.message.kind !== "notice");
  if (current.noticeJournaled) record.noticeJournaled = true;
}

function keepSourceReceipt(record: MessageRecord, current: ReadOnly<MessageRecord>, pendingReport: boolean): void {
  record.outState = pendingReport ? "relayPending" : "done";
  record.sender = current.sender ?? record.sender;
  record.sentTurn = current.sentTurn ?? record.sentTurn;
  record.fallbackNotice = current.fallbackNotice ?? record.fallbackNotice;
  if (record.sentTurn !== undefined && !record.sender) {
    throw new Error(`mesh rollback: cannot recover the sender of message ${record.message.id}`);
  }
}

/** Fences previous handoffs and leaves only a pending passive report eligible to relay. */
function reconcileLegacyMail(record: MessageRecord, current: ReadOnly<MessageRecord> | undefined, pendingReport: boolean): "settled" | "quarantined" | undefined {
  const runnable = record.inbox && (record.inState === "pending" || record.inState === "dispatching" || record.inState === "offered");
  const relay = record.outbox && record.outState === "relayPending";
  const source = mayHaveOutboundRelay(record);
  const remote = mayHaveInboundRelay(record);
  if (!runnable && !relay && !remote && !source) return;
  if (!current || current.message.seq !== record.message.seq || current.message.text !== record.message.text) {
    throw new Error(`mesh rollback: cannot establish the fate of message ${record.message.id}`);
  }
  if (source) keepSourceReceipt(record, current, pendingReport);
  if (!runnable && !relay) {
    carryReceipt(record, current, false, remote);
    return;
  }
  let quarantined = false;
  if (runnable) {
    if (terminalInbox(current)) {
      record.inState = current.inState;
      record.turnId = current.turnId;
    } else {
      record.inState = "outcomeUnknown";
      quarantined = true;
    }
    delete record.offered;
  }
  if (relay && !pendingReport) {
    record.outState = "done";
    if (current.outState !== "done" && current.outState !== "relayed") quarantined = true;
  }
  carryReceipt(record, current, quarantined, remote);
  return quarantined ? "quarantined" : "settled";
}

/** Called with both homes offline. The caller publishes the legacy root only after this returns. */
export async function prepareLegacyRollback(home: string, preserved: string, migration: MeshMigration, owner: Persistence): Promise<LegacyRollback> {
  await verifyPreservedMesh(home, preserved, owner);
  const { backup, shortToolOutputs } = await verifyLegacyBackup(home, migration);
  const legacy = readFormatOne(backup);
  const current = await TransactionalMeshStore.open(home, owner, true);
  const records = current.all();
  const pendingReports = new Set<string>();
  for (const result of records) {
    if (!result.outbox || !result.fallbackNotice || !result.message.id.startsWith(SPAWN_RESULT)) continue;
    const report = current.get(TURN_REPORT + result.message.id.slice(SPAWN_RESULT.length));
    if (report?.outbox && !report.inbox && report.outState === "relayPending" && report.message.kind === "notice"
      && report.message.text === result.fallbackNotice) pendingReports.add(report.message.id);
  }
  let settled = 0;
  let quarantined = 0;
  for (const record of legacy.records.values()) {
    const outcome = reconcileLegacyMail(record, current.get(record.message.id), pendingReports.has(record.message.id));
    if (outcome === "settled") settled++;
    if (outcome === "quarantined") quarantined++;
  }
  let deduplicated = 0;
  let sourceRows = 0;
  for (const incoming of records) {
    if (legacy.records.has(incoming.message.id)) continue;
    if (mayHaveOutboundRelay(incoming)) {
      const pendingReport = pendingReports.has(incoming.message.id);
      const record: MessageRecord = {
        message: structuredClone(incoming.message), inbox: false, outbox: true, storedAt: incoming.storedAt,
      };
      // The original handoff stays disabled. Its P438 fallback is a passive
      // notice with an independent stable ID and can safely finish forwarding.
      keepSourceReceipt(record, incoming, pendingReport);
      const uncertainHandoff = incoming.outState === "relayPending" && !pendingReport;
      carryReceipt(record, incoming, uncertainHandoff, false);
      legacy.records.set(record.message.id, record);
      sourceRows++;
      if (uncertainHandoff) quarantined++;
      continue;
    }
    if (!mayHaveInboundRelay(incoming)) continue;
    // A hub may still hold this envelope if its handoff reply was lost. Keep
    // the ID and its receipt without putting it back into a legacy mailbox.
    const uncertainHandoff = incoming.inbox && !terminalInbox(incoming);
    const record: MessageRecord = {
      message: structuredClone(incoming.message), inbox: false, outbox: false, outState: "done",
      inState: uncertainHandoff ? "outcomeUnknown" : incoming.inState, storedAt: incoming.storedAt,
    };
    carryReceipt(record, incoming, uncertainHandoff, true);
    legacy.records.set(record.message.id, record);
    deduplicated++;
    if (uncertainHandoff) quarantined++;
  }
  const receiptsOwed = [...legacy.records.values()].filter(record => record.receiptPending).length;
  for (const [pair, position] of Object.entries(current.state.seqs)) {
    legacy.state.seqs[pair] = Math.max(legacy.state.seqs[pair] ?? 0, position);
  }

  function* mailbox() {
    for (const rec of legacy.records.values()) yield `${JSON.stringify({ op: "put", rec })}\n`;
  }
  const state = JSON.stringify(legacy.state);
  const { outputs, inheritedShortOutputs } = await collectToolExports(home, shortToolOutputs);
  const available = await fs.promises.statfs(home, { bigint: true });
  let mailboxBytes = 0n;
  for (const row of mailbox()) mailboxBytes += BigInt(Buffer.byteLength(row));
  if (mailboxBytes > BigInt(bufferConstants.MAX_STRING_LENGTH)) {
    throw new Error("mesh rollback: the mailbox exceeds the legacy reader's UTF-8 string limit");
  }
  let required = BigInt(Buffer.byteLength(state)) + mailboxBytes + 1024n * 1024n;
  for (const body of outputs) required += body.bytes;
  if (available.bsize * available.bavail < required) throw new Error(`mesh rollback: ${required} free bytes required for the export`);

  for (const output of outputs) {
    if ("source" in output) {
      await owner.copyVerified(output.source, output.destination, "legacy tool body", output.sourceBytes, output.bytes);
    } else await owner.replaceStream(output.destination, "legacy inline tool body", [output.body]);
  }
  await owner.replaceStream(path.join(home, "mesh", "messages.jsonl"), "legacy mesh mailbox", mailbox());
  await owner.replaceStream(path.join(home, "mesh", "state.json"), "legacy mesh state", [state]);
  return { messageCount: legacy.records.size - deduplicated - sourceRows, settled, quarantined, deduplicated, sourceRows,
    receiptsOwed, pendingReports: pendingReports.size, outputs: outputs.length, inheritedShortOutputs };
}
