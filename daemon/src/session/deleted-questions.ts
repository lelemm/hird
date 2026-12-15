import * as fs from "node:fs";
import * as path from "node:path";
import type { DialogAnswer, DialogNode, QuestionAnswer, QuestionRequest, RequestItem, RequestResponse } from "../protocol/generated/types.js";
import { RpcError } from "../protocol/rpc.js";
import type { HarnessProvider, RaisedRequest } from "../providers/types.js";
import { sha256Hex } from "../util/fsx.js";
import { Persistence } from "../util/persist.js";
import { recoveryJson } from "../util/recovery.js";
import { parseAnswer } from "./dialog-layout.js";

interface Source {
  instance: string;
  store: string;
  native: string;
  requestId: string;
}

interface DeletedQuestion {
  source: Source;
  request: RaisedRequest;
  phase: "pending" | "offered" | "resolved" | "dismissed" | "unknown";
  answer?: RequestResponse;
  /** Once staged here, all answer fences and outcomes are written here too. */
  recoveryOwner?: true;
}

const PREFIX = "deleted-question-";
const TITLE = "From a deleted worker";
const REQUEST_KINDS = new Set(["question", "approval", "form", "meshPermission", "browserPermission"]);
const PHASES = new Set(["pending", "offered", "resolved", "dismissed", "unknown"]);

function questionId(source: Source): string {
  return PREFIX + sha256Hex(JSON.stringify([source.instance, source.store, source.native, source.requestId]));
}

function isOpen(record: DeletedQuestion): boolean {
  return record.phase !== "resolved" && record.phase !== "dismissed";
}

function labelOf(question: QuestionRequest["questions"][number]): string {
  return question.header || "Answer";
}

function layout(record: DeletedQuestion): DialogNode {
  const children: DialogNode[] = [];
  if (record.phase === "unknown") {
    children.push({ type: "text", text: "HIRD could not confirm delivery. The answer will not be sent again." });
  }
  const { request } = record;
  if (request.requestKind === "approval") {
    children.push({ type: "text", text: request.title || "Approval requested" });
    for (const text of [request.reason, request.command, request.scope, ...(request.changes ?? []).map(change => change.path)]) {
      if (text) children.push({ type: "text", text });
    }
    if (record.phase === "pending") {
      for (const [index, decision] of (request.decisions ?? []).entries()) {
        children.push({ type: "button", id: `decision${index}`, label: decision.label,
          kind: decision.kind === "deny" || decision.kind === "abort" ? "danger" : "normal" });
      }
    }
    return { type: "column", children };
  }
  if (request.requestKind !== "question") {
    children.push({ type: "text", text: request.requestKind === "form" ? request.message : "Agent mesh permission requested" });
    return { type: "column", children };
  }
  for (const [index, question] of request.questions.entries()) {
    children.push({ type: "text", text: question.text });
    if (record.phase !== "pending") continue;
    const options = (question.options ?? []).map(({ label, description }, value) => ({ value: String(value), label, detail: description }));
    const id = `q${index}`;
    if (question.secret || !options.length) {
      children.push({ type: "textInput", id, label: labelOf(question), secret: question.secret, required: true });
    } else {
      children.push({ type: question.multiSelect ? "multiSelect" : "radio", id, label: labelOf(question), options,
        required: !question.allowOther });
      if (question.allowOther) children.push({ type: "textInput", id: `${id}-other`, label: "Other" });
    }
  }
  if (record.phase === "pending") children.push({ type: "button", id: "answer", label: "Answer", kind: "primary" });
  return { type: "column", children };
}

function item(id: string, record: DeletedQuestion): RequestItem {
  return {
    requestId: id, requestKind: "dialog", title: TITLE, channelOpen: true,
    source: { channelId: "deleted-workers", name: "Deleted worker" }, layout: layout(record),
    state: record.phase === "offered" ? "submitted" : isOpen(record) ? "pending" : "resolved",
  };
}

function nativeAnswer(request: RaisedRequest, answer: DialogAnswer): { response: RequestResponse; recorded: RequestResponse } {
  if (request.requestKind === "approval") {
    const decision = /^decision(\d+)$/.exec(answer.action ?? "");
    const offered = decision && request.decisions?.[Number(decision[1])];
    if (!offered) throw new RpcError("invalid_params", "Choose an approval decision offered by the harness.");
    const response: RequestResponse = { requestKind: "approval", decision: offered.id };
    return { response, recorded: response };
  }
  if (request.requestKind !== "question") throw new RpcError("invalid_params", "This request has no inbox answer action.");
  const answers = Object.fromEntries(request.questions.map((question, index) => {
    const value = answer.values?.[`q${index}`];
    const options = question.options ?? [];
    let selected: string[] = [];
    let other: unknown = answer.values?.[`q${index}-other`];
    if (question.secret || !options.length) {
      if (question.secret && options.length && typeof value === "string" && options.some(option => option.label === value)) selected = [value];
      else if (question.allowOther || !options.length) other = value;
    } else {
      const indices = Array.isArray(value) ? value : typeof value === "string" ? [value] : [];
      selected = indices.map(index => options[Number(index)]!.label);
    }
    if (typeof other === "string" && other.trim()) {
      return [question.id, { selected: question.multiSelect ? selected : [], other }] as const;
    }
    if (selected.length) return [question.id, { selected }] as const;
    throw new RpcError("invalid_params", `Provide an answer for ${labelOf(question)}.`);
  })) as Record<string, QuestionAnswer>;
  const publicAnswers = Object.fromEntries(request.questions.map(({ id, secret }) => [id, secret ? { redacted: true } : answers[id]! ]));
  return { response: { requestKind: "question", answers }, recorded: { requestKind: "question", answers: publicAnswers } };
}

/** Inbox requests for verified native removals. A durable offered answer is never resent. */
export class DeletedQuestions {
  private readonly dir: string;
  private readonly recoveryDir: string;
  private readonly rows = new Map<string, DeletedQuestion>();
  private readonly storageUnavailable = new Set<string>();
  private readonly unwritten = new Map<string, { record: DeletedQuestion; resolve(): void; reject(error: Error): void }>();
  private readonly edits = new Map<string, Promise<unknown>>();
  private retry: ReturnType<typeof setTimeout> | undefined;
  private recoveryTask?: Promise<void>;
  private endingRecovery = false;
  private closed = false;

  constructor(private readonly home: string, private readonly notify: (request: RequestItem) => void,
    private readonly log: (message: string) => void = () => {}, private readonly owner = new Persistence(log)) {
    this.dir = path.join(home, "deleted-questions");
    this.recoveryDir = path.join(home, "deleted-question-recovery");
    this.load(this.dir);
    this.load(this.recoveryDir);
    this.scheduleRecovery();
  }

  private load(dir: string): void {
    try {
      let files: string[];
      try { files = fs.readdirSync(dir); }
      catch (error) {
        if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
        files = [];
      }
      const loaded: Array<[string, DeletedQuestion]> = [];
      for (const file of files) {
        if (!/^deleted-question-[a-f0-9]{64}\.json$/.test(file)) continue;
        const record = recoveryJson<DeletedQuestion>(path.join(dir, file));
        if (!record?.source || questionId(record.source) + ".json" !== file
          || !REQUEST_KINDS.has(record.request?.requestKind)
          || (record.request.requestKind === "question" && !Array.isArray(record.request.questions))
          || !PHASES.has(record.phase) || (record.recoveryOwner && dir !== this.recoveryDir)) {
          throw new Error(`Invalid deleted-worker request record: ${file}`);
        }
        loaded.push([file.slice(0, -5), record.phase === "offered" ? { ...record, phase: "unknown" } : record]);
      }
      const recovered = this.storageUnavailable.delete(dir);
      for (const [id, record] of loaded) {
        const current = this.rows.get(id);
        // A staged raise can share a name with a primary rename whose fsync failed.
        // Never replace a durable answer fence or settled state with an earlier raise.
        if (current && (!isOpen(current) || (record.phase === "pending"
          && (current.phase !== "pending" || (current.recoveryOwner && dir === this.dir))))) continue;
        this.rows.set(id, record);
        if (recovered) this.notify(item(id, record));
      }
      if (recovered) this.log(`Deleted-worker request storage recovered: ${dir}.`);
    } catch (error) {
      const reason = (error as NodeJS.ErrnoException).code ?? (error instanceof SyntaxError ? "invalid JSON" : (error as Error).message);
      if (!this.storageUnavailable.has(dir)) this.log(`Deleted-worker request storage is unavailable: ${dir}: ${reason}`);
      this.storageUnavailable.add(dir);
    }
  }

  owns(id: string): boolean { return id.startsWith(PREFIX); }

  get waiting(): number {
    let count = 0;
    for (const record of this.rows.values()) if (isOpen(record)) count++;
    return count + this.unwritten.size;
  }

  async endRecovery(): Promise<void> {
    this.endingRecovery = true;
    clearTimeout(this.retry);
    this.retry = undefined;
    await this.recoveryTask;
    await this.flushRaises();
    for (const pending of this.unwritten.values()) pending.reject(new Error("Storage is still unavailable for a deleted-worker request."));
    this.unwritten.clear();
  }

  close(): void {
    this.closed = true;
    clearTimeout(this.retry);
  }

  private edit<T>(id: string, fn: () => Promise<T>): Promise<T> {
    const previous = this.edits.get(id) ?? Promise.resolve();
    const editing = previous.catch(() => {}).then(fn);
    this.edits.set(id, editing);
    const finish = () => { if (this.edits.get(id) === editing) this.edits.delete(id); };
    void editing.then(finish, finish);
    return editing;
  }

  pending(): RequestItem[] {
    return [...this.rows].flatMap(([id, record]) => isOpen(record) ? [item(id, record)] : []);
  }

  observe(source: Source, request: RaisedRequest): Promise<void> {
    const id = questionId(source);
    return this.edit(id, async () => {
      if (this.closed) throw new Error("The deleted-worker store is closed.");
      if (this.rows.has(id)) return;
      const record: DeletedQuestion = { source, request: structuredClone(request), phase: "pending" };
      if (await this.writeRaise(id, record)) return;
      if (this.endingRecovery) throw new Error("Storage is unavailable for a deleted-worker request during shutdown.");
      this.log(`Deleted-worker request ${id} is waiting for storage.`);
      await new Promise<void>((resolve, reject) => {
        this.unwritten.set(id, { record, resolve, reject });
        this.scheduleRecovery();
      });
    });
  }

  private async writeRaise(id: string, record: DeletedQuestion): Promise<boolean> {
    try {
      if (this.storageUnavailable.has(this.dir)) throw new Error("Primary store recovery is pending.");
      await this.write(this.dir, id, record, true);
    } catch {
      // A successful primary read ruled out a previous offer for this id.
      if (this.storageUnavailable.has(this.recoveryDir)) return false;
      const staged: DeletedQuestion = this.storageUnavailable.has(this.dir) ? record : { ...record, recoveryOwner: true };
      try { await this.write(this.recoveryDir, id, staged, true); }
      catch { return false; }
      record = staged;
    }
    this.publish(id, record);
    return true;
  }

  private async flushRaises(): Promise<void> {
    for (const [id, pending] of this.unwritten) {
      if (this.rows.has(id) || await this.writeRaise(id, pending.record)) {
        this.unwritten.delete(id);
        pending.resolve();
      }
    }
  }

  private scheduleRecovery(): void {
    if (this.retry || this.recoveryTask || this.closed || this.endingRecovery || !(this.unwritten.size || this.storageUnavailable.size)) return;
    this.retry = setTimeout(() => {
      this.retry = undefined;
      for (const dir of [...this.storageUnavailable]) this.load(dir);
      const task = this.flushRaises().catch(error => this.log(`Deleted-worker storage recovery failed: ${error}`));
      this.recoveryTask = task;
      void task.then(() => {
        this.recoveryTask = undefined;
        this.scheduleRecovery();
      });
    }, 500);
    this.retry.unref();
  }

  confirm(source: Source): Promise<void> {
    const id = questionId(source);
    return this.edit(id, async () => {
      const record = this.rows.get(id);
      if (record?.phase === "offered" || record?.phase === "unknown") await this.save(id, { ...record, phase: "resolved" });
    });
  }

  unavailable(source: Source): Promise<void> {
    const id = questionId(source);
    return this.edit(id, async () => {
      const record = this.rows.get(id);
      if (record?.phase === "offered") await this.save(id, { ...record, phase: "unknown" });
    });
  }

  async respond(id: string, raw: unknown, providerFor: (source: Source) => HarnessProvider | undefined): Promise<void> {
    const offer = await this.edit(id, async () => {
      const record = this.rows.get(id);
      if (!record || !isOpen(record)) throw new RpcError("request_not_pending", "This question has already been settled.");
      const { answer } = parseAnswer(raw, layout(record));
      if (!record.recoveryOwner && (this.storageUnavailable.has(this.dir) || this.storageUnavailable.has(this.recoveryDir))) {
        throw new RpcError("pending_work_unknown", "HIRD is recovering this request's storage. Try again after storage recovers.");
      }
      if (answer.cancelled) {
        await this.save(id, { ...record, phase: "dismissed" });
        return undefined;
      }
      if (record.phase !== "pending") throw new RpcError("request_not_pending", "HIRD has already offered this answer.");
      const { source } = record;
      const provider = providerFor(source);
      if (!provider || provider.hasPendingRequest?.(source.native, source.requestId) !== true) {
        throw new RpcError("provider_unavailable", "The harness has not confirmed that it is still waiting for this answer.");
      }
      const { response, recorded } = nativeAnswer(record.request, answer);
      await this.save(id, { ...record, phase: "offered", answer: recorded });
      return { source, provider, response };
    });
    if (!offer) return;
    const { provider, source, response } = offer;
    try {
      if (providerFor(source) !== provider || provider.hasPendingRequest?.(source.native, source.requestId) !== true) {
        throw new Error("The original harness no longer confirms it is waiting.");
      }
      await provider.respond(source.native, source.requestId, response);
    } catch (error) {
      const settled = await this.edit(id, async () => {
        const current = this.rows.get(id)!;
        if (!isOpen(current)) return true;
        if (!this.closed) await this.save(id, { ...current, phase: "unknown" });
        return false;
      });
      if (settled) return;
      throw new RpcError("outcome_unknown", `HIRD could not confirm delivery of the answer: ${(error as Error).message}`);
    }
  }

  private async save(id: string, record: DeletedQuestion): Promise<void> {
    await this.write(record.recoveryOwner ? this.recoveryDir : this.dir, id, record, false);
    this.publish(id, record);
  }

  private async write(dir: string, id: string, record: DeletedQuestion, recoverable: boolean): Promise<void> {
    if (this.closed) throw new RpcError("outcome_unknown", "The target is stopping.");
    await this.owner.runMaintenance(async () => { await fs.promises.mkdir(dir, { recursive: true, mode: 0o700 }); });
    await this.owner.replace(path.join(dir, `${id}.json`), "deleted-worker request", JSON.stringify(record), true, recoverable);
    await this.owner.syncDirectory(this.home);
  }

  private publish(id: string, record: DeletedQuestion): void {
    this.rows.set(id, record);
    this.notify(item(id, record));
  }
}
