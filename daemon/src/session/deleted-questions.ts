import * as fs from "node:fs";
import * as path from "node:path";
import type { DialogNode, QuestionAnswer, QuestionRequest, RequestItem, RequestResponse } from "../protocol/generated/types.js";
import { RpcError } from "../protocol/rpc.js";
import type { HarnessProvider } from "../providers/types.js";
import { ensureDir, readJson, sha256Hex, syncDirectory, writeJsonAtomic } from "../util/fsx.js";
import { parseAnswer } from "./dialog-layout.js";

interface Source {
  instance: string;
  store: string;
  native: string;
  requestId: string;
}

interface DeletedQuestion {
  source: Source;
  request: QuestionRequest;
  phase: "pending" | "offered" | "resolved" | "dismissed" | "unknown";
  answer?: RequestResponse;
}

const PREFIX = "deleted-question-";
const TITLE = "From a deleted worker";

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
    children.push({ type: "text", text: "YAAC could not confirm delivery. The answer will not be sent again." });
  }
  for (const [index, question] of record.request.questions.entries()) {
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

/** Inbox requests for verified native removals. A durable offered answer is never resent. */
export class DeletedQuestions {
  private readonly dir: string;
  private readonly rows = new Map<string, DeletedQuestion>();
  private closed = false;

  constructor(private readonly home: string, private readonly notify: (request: RequestItem) => void) {
    this.dir = path.join(home, "deleted-questions");
    let files: string[];
    try { files = fs.readdirSync(this.dir); }
    catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return;
      throw error;
    }
    for (const file of files) {
      if (!/^deleted-question-[a-f0-9]{64}\.json$/.test(file)) continue;
      const record = readJson<DeletedQuestion>(path.join(this.dir, file));
      if (!record?.source || questionId(record.source) + ".json" !== file || !Array.isArray(record.request?.questions)
        || !["pending", "offered", "resolved", "dismissed", "unknown"].includes(record.phase)) {
        throw new Error(`Invalid deleted-worker request record: ${file}`);
      }
      this.rows.set(file.slice(0, -5), record.phase === "offered" ? { ...record, phase: "unknown" } : record);
    }
  }

  owns(id: string): boolean { return id.startsWith(PREFIX); }

  get waiting(): number {
    let count = 0;
    for (const record of this.rows.values()) if (isOpen(record)) count++;
    return count;
  }

  close(): void { this.closed = true; }

  pending(): RequestItem[] {
    return [...this.rows].flatMap(([id, record]) => isOpen(record) ? [item(id, record)] : []);
  }

  observe(source: Source, request: QuestionRequest): void {
    const id = questionId(source);
    if (!this.rows.has(id)) this.save(id, { source, request: structuredClone(request), phase: "pending" });
  }

  confirm(source: Source): void {
    const id = questionId(source);
    const record = this.rows.get(id);
    if (record?.phase === "offered" || record?.phase === "unknown") this.save(id, { ...record, phase: "resolved" });
  }

  unavailable(source: Source): void {
    const id = questionId(source);
    const record = this.rows.get(id);
    if (record?.phase === "offered") this.save(id, { ...record, phase: "unknown" });
  }

  async respond(id: string, raw: unknown, providerFor: (source: Source) => HarnessProvider | undefined): Promise<void> {
    const record = this.rows.get(id);
    if (!record || !isOpen(record)) throw new RpcError("request_not_pending", "This question has already been settled.");
    const { answer } = parseAnswer(raw, layout(record));
    if (answer.cancelled) {
      this.save(id, { ...record, phase: "dismissed" });
      return;
    }
    if (record.phase !== "pending") throw new RpcError("request_not_pending", "YAAC has already offered this answer.");
    const { source } = record;
    const provider = providerFor(source);
    if (!provider || provider.hasPendingRequest?.(source.native, source.requestId) !== true) {
      throw new RpcError("provider_unavailable", "The harness has not confirmed that it is still waiting for this answer.");
    }
    const answers = Object.fromEntries(record.request.questions.map((question, index) => {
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
    const response: RequestResponse = { requestKind: "question", answers };
    const recorded = Object.fromEntries(record.request.questions.map(({ id, secret }) => [id, secret ? { redacted: true } : answers[id]! ]));
    this.save(id, { ...record, phase: "offered", answer: { requestKind: "question", answers: recorded } });
    try {
      await provider.respond(source.native, source.requestId, response);
    } catch (error) {
      const current = this.rows.get(id)!;
      if (!isOpen(current)) return;
      if (!this.closed) this.save(id, { ...current, phase: "unknown" });
      throw new RpcError("outcome_unknown", `YAAC could not confirm delivery of the answer: ${(error as Error).message}`);
    }
  }

  private save(id: string, record: DeletedQuestion): void {
    if (this.closed) throw new RpcError("outcome_unknown", "The target is stopping.");
    ensureDir(this.dir);
    writeJsonAtomic(path.join(this.dir, `${id}.json`), record);
    syncDirectory(this.dir);
    syncDirectory(this.home);
    this.rows.set(id, record);
    this.notify(item(id, record));
  }
}
