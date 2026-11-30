// Claude Code 2.1.332: the launch result ties the tool call to the on-disk run,
// the journal supplies agents, and the run record supplies the terminal result.
import * as fs from "node:fs/promises";
import * as path from "node:path";
import type { Item, WorkflowCard, WorkflowPhase, WorkflowState } from "../../protocol/generated/types.js";
import type { ItemEvent } from "./translate.js";

type Fields = Record<string, unknown>;
const obj = (value: unknown): Fields => value && typeof value === "object" && !Array.isArray(value) ? value as Fields : {};
const str = (value: unknown) => typeof value === "string" && value.trim() ? value : undefined;
const duration = (value: unknown) => typeof value === "number" && Number.isFinite(value) && value >= 0 ? Math.round(value) : undefined;
type ToolCall = Extract<Item, { kind: "toolCall" }>;

interface JournalAgent {
  id: string;
  label: string;
  phase?: string;
  state: WorkflowState;
}

export function parseWorkflowJournal(text: string): JournalAgent[] | null {
  let launched = false;
  const agents = new Map<string, JournalAgent>();
  for (const line of text.split("\n")) {
    if (!line.trim()) continue;
    let event: Fields;
    try { event = obj(JSON.parse(line)); } catch { continue; }
    if (event.type === "launched") {
      launched = true;
      continue;
    }
    const key = str(event.key);
    const id = typeof event.agentId === "string" ? event.agentId : undefined;
    if (!key || id === undefined) continue;
    const previous = agents.get(key);
    if (event.type === "started" && id) {
      agents.set(key, { id, label: str(event.label) ?? previous?.label ?? "Agent", phase: str(event.phase) ?? previous?.phase, state: "running" });
    } else if (event.type === "result" || event.type === "failed") {
      if (previous && id && previous.id !== id) continue;
      agents.set(key, { id, label: previous?.label ?? "Agent", phase: previous?.phase, state: event.type === "result" ? "done" : "failed" });
    }
  }
  return launched ? [...agents.values()] : null;
}

function workflowCall(item: Item): item is ToolCall {
  return item.kind === "toolCall" && obj(item.input).name === "Workflow";
}

function launch(item: ToolCall) {
  // The SDK's history API may discard toolUseResult. Only use these markers from
  // the launch tool result, and never follow paths supplied by the transcript.
  const text = item.output ?? "";
  const taskId = /^Workflow launched in background\. Task ID: ([a-z\d_-]+)$/mi.exec(text)?.[1];
  const runId = /^Run ID: (wf_[a-z\d_-]+)$/mi.exec(text)?.[1];
  if (!taskId || !runId) return null;
  return { taskId, runId, description: /^Summary: (.+)$/m.exec(text)?.[1] };
}

async function readJson(file: string): Promise<Fields> {
  try { return obj(JSON.parse(await fs.readFile(file, "utf8"))); } catch { return {}; }
}

async function workflowDirectory(configDir: string, sessionId: string): Promise<string | undefined> {
  if (!/^[a-z\d_-]+$/i.test(sessionId)) return;
  const projects = path.join(configDir, "projects");
  try {
    for (const project of await fs.readdir(projects, { withFileTypes: true })) {
      if (!project.isDirectory()) continue;
      const session = path.join(projects, project.name, sessionId);
      if (await fs.stat(path.join(session, "subagents", "workflows")).then(s => s.isDirectory(), () => false)) return session;
    }
  } catch { /* store temporarily unavailable */ }
}

function outcome(value: unknown): WorkflowState | undefined {
  switch (value) {
    case "completed": return "done";
    case "failed": return "failed";
    case "killed":
    case "stopped": return "stopped";
  }
}

interface Runtime {
  state?: WorkflowState;
  name?: string;
  summary?: string;
  error?: string;
  progress?: unknown[];
  canStop: boolean;
}

interface JournalSnapshot {
  stamp?: string;
  agents?: JournalAgent[] | null;
}

async function readJournal(file: string, cache?: JournalSnapshot): Promise<JournalAgent[] | null> {
  try {
    const stat = await fs.stat(file);
    const stamp = `${stat.ino}:${stat.size}:${stat.mtimeMs}`;
    if (cache?.stamp === stamp && cache.agents !== undefined) return cache.agents;
    const agents = parseWorkflowJournal(await fs.readFile(file, "utf8"));
    if (cache) Object.assign(cache, { stamp, agents });
    return agents;
  } catch {
    return null;
  }
}

async function readCard(
  session: string,
  info: NonNullable<ReturnType<typeof launch>>,
  runtime?: Runtime,
  journal?: JournalSnapshot,
): Promise<WorkflowCard | null> {
  const dir = path.join(session, "subagents", "workflows", info.runId);
  const [agents, record] = await Promise.all([
    readJournal(path.join(dir, "journal.jsonl"), journal),
    readJson(path.join(session, "workflows", `${info.runId}.json`)),
  ]);
  if (!agents) return null;
  const state = outcome(record.status) ?? runtime?.state ?? (runtime ? "running" : "stopped");
  const progress = Array.isArray(record.workflowProgress) ? record.workflowProgress : runtime?.progress ?? [];
  const byAgent = new Map<string, Fields>();
  const phases = new Map<string, WorkflowPhase>();
  const phase = (label: string) => {
    let value = phases.get(label);
    if (!value) {
      value = { label, agents: [] };
      phases.set(label, value);
    }
    return value;
  };
  if (Array.isArray(record.phases)) for (const entry of record.phases) {
    const label = str(obj(entry).title);
    if (label) phase(label);
  }
  for (const value of progress) {
    const row = obj(value);
    const title = str(row.title);
    const id = str(row.agentId);
    if (row.type === "workflow_phase" && title) phase(title);
    if (row.type === "workflow_agent" && id) byAgent.set(id, row);
  }
  for (const agent of agents) {
    const timing = byAgent.get(agent.id);
    const startedAt = duration(timing?.startedAt);
    const observedAt = duration(timing?.lastProgressAt);
    let durationMs = duration(timing?.durationMs);
    if (durationMs === undefined && startedAt !== undefined) {
      const runStartedAt = duration(record.startTime);
      const runDuration = duration(record.durationMs);
      const endedAt = (state === "stopped" || state === "failed") && agent.state === "running"
        && runStartedAt !== undefined && runDuration !== undefined ? runStartedAt + runDuration : observedAt;
      if (endedAt !== undefined) durationMs = duration(endedAt - startedAt);
    }
    if (durationMs === undefined && /^a[a-f\d]+$/i.test(agent.id)) {
      const stat = await fs.stat(path.join(dir, `agent-${agent.id}.jsonl`)).catch(() => null);
      if (stat && stat.birthtimeMs > 0 && stat.mtimeMs >= stat.birthtimeMs) {
        durationMs = Math.round(stat.mtimeMs - stat.birthtimeMs);
      }
    }
    const agentState = agent.state !== "running" || state === "running" ? agent.state : state === "failed" ? "failed" : "stopped";
    phase(agent.phase ?? str(timing?.phaseTitle) ?? "Agents").agents.push({
      label: agent.label, state: agentState, ...(durationMs === undefined ? {} : { durationMs }),
    });
  }
  const description = str(record.summary) ?? info.description ?? runtime?.summary;
  const error = str(record.error)?.split(/\r?\n/, 1)[0];
  const value = state === "done" && Object.hasOwn(record, "result")
    ? (typeof record.result === "string" ? record.result : JSON.stringify(record.result, null, 2))
    : state === "failed" ? error ?? runtime?.error : undefined;
  return {
    name: str(record.workflowName) ?? runtime?.name ?? "Workflow",
    ...(description ? { description } : {}),
    state,
    phases: [...phases.values()],
    ...(value ? { result: value.slice(0, 32_000) } : {}),
    canStop: state === "running" && runtime?.canStop === true,
  };
}

export async function workflowHistory(
  configDir: string, sessionId: string, items: Item[], live?: LiveWorkflows, orphan = false,
): Promise<Item[]> {
  if (!items.some(item => workflowCall(item) && launch(item))) return items;
  const session = await workflowDirectory(configDir, sessionId);
  return Promise.all(items.map(async item => {
    if (!workflowCall(item) || item.workflow && (item.workflow.state !== "running" || live?.runtime(item.id))) return item;
    const info = launch(item);
    if (!info) return item;
    const workflow = session ? await readCard(session, info, live?.runtime(item.id) ?? (orphan ? { canStop: false } : undefined)) : null;
    if (workflow) return { ...item, workflow };
    if (!item.workflow) return item;
    const { workflow: _, ...ordinary } = item;
    return ordinary;
  }));
}

interface ActiveWorkflow extends Runtime {
  item?: ToolCall;
  journal?: JournalSnapshot;
  info?: NonNullable<ReturnType<typeof launch>>;
  taskId?: string;
  stopping?: boolean;
  published?: WorkflowCard;
  settledAt?: number;
  sent?: string;
}

export class LiveWorkflows {
  private readonly calls = new Map<string, ActiveWorkflow>();
  private readonly taskToCall = new Map<string, string>();
  private timer?: NodeJS.Timeout;
  private reading = false;
  private session?: string;
  private closed = false;

  constructor(
    private readonly configDir: string,
    private readonly sessionId: string,
    private readonly emit: (event: ItemEvent) => void,
    private readonly stopTask: (id: string) => Promise<void>,
    private readonly supportsStop: () => boolean,
  ) {}

  runtime(id: string): Runtime | undefined { return this.calls.get(id); }

  observe(event: ItemEvent): void {
    if (!("item" in event) || !workflowCall(event.item)) return;
    const info = launch(event.item);
    if (!info) return;
    const call = this.calls.get(event.item.id) ?? { canStop: false };
    call.item = event.item;
    call.info = info;
    call.journal ??= {};
    this.calls.set(event.item.id, call);
    this.taskToCall.set(info.taskId, event.item.id);
    this.schedule(0);
  }

  task(event: Fields): void {
    const task = str(event.task_id);
    if (!task) return;
    const workflowStart = event.subtype === "task_started" && event.task_type === "local_workflow";
    const id = (workflowStart ? str(event.tool_use_id) : undefined) ?? this.taskToCall.get(task);
    if (!id) return;
    const call = this.calls.get(id) ?? { canStop: false };
    this.calls.set(id, call);
    if (workflowStart) {
      this.taskToCall.set(task, id);
      call.taskId = task;
      call.name = str(event.workflow_name);
      call.summary = str(event.description);
      call.canStop = this.supportsStop();
    }
    if (Array.isArray(event.workflow_progress)) call.progress = event.workflow_progress;
    const terminal = outcome(obj(event.patch).status ?? event.status);
    if (terminal) {
      call.state = terminal;
      call.canStop = false;
      call.settledAt ??= Date.now();
      if (terminal === "failed") call.error = str(obj(event.patch).error) ?? str(event.summary) ?? call.error;
    }
    this.schedule(0);
  }

  close(): void {
    if (!this.calls.size) return;
    this.closed = true;
    if (this.timer) clearTimeout(this.timer);
    this.timer = undefined;
    for (const call of this.calls.values()) {
      call.state ??= "stopped";
      call.canStop = false;
    }
    void this.refresh();
  }

  async stop(id: string): Promise<boolean> {
    const call = this.calls.get(id);
    if (this.closed || !call?.info || !call.published?.canStop || !call.canStop || call.taskId !== call.info.taskId || call.stopping) return false;
    call.stopping = true;
    try {
      await this.stopTask(call.taskId);
      call.canStop = false;
      this.schedule(0);
    } catch (error) {
      call.stopping = false;
      throw error;
    }
    return true;
  }

  private schedule(ms: number): void {
    if (this.timer || this.closed) return;
    this.timer = setTimeout(() => {
      this.timer = undefined;
      void this.refresh();
    }, ms);
    this.timer.unref();
  }

  private async refresh(): Promise<void> {
    if (this.reading) return;
    this.reading = true;
    try {
      this.session ??= await workflowDirectory(this.configDir, this.sessionId);
      for (const [id, call] of this.calls) {
        if (this.session && call.item && call.info) {
          const workflow = await readCard(this.session, call.info, call, call.journal);
          if (workflow) {
            // An SDK edge can arrive while a disk read is in flight.
            if (workflow.state === "running" && call.state) {
              if (!this.closed) {
                this.schedule(0);
                continue;
              }
              workflow.state = call.state;
              for (const phase of workflow.phases) for (const agent of phase.agents) {
                if (agent.state === "running") agent.state = "stopped";
              }
            }
            if (!call.canStop) workflow.canStop = false;
            const signature = JSON.stringify(workflow);
            if (signature !== call.sent) {
              call.sent = signature;
              call.published = workflow;
              this.emit({ type: "itemUpdated", item: { ...call.item, workflow } });
            }
            if (workflow.state !== "running") {
              call.canStop = false;
              call.settledAt ??= Date.now();
            }
          } else if (call.published) {
            call.published = undefined;
            call.sent = undefined;
            this.emit({ type: "itemUpdated", item: call.item });
          }
        }
        // Allow the terminal record to land after the SDK's final notification.
        if (this.closed || call.settledAt !== undefined && Date.now() - call.settledAt >= 2_000) {
          this.calls.delete(id);
          for (const task of [call.taskId, call.info?.taskId]) {
            if (task && this.taskToCall.get(task) === id) this.taskToCall.delete(task);
          }
        }
      }
    } finally {
      this.reading = false;
      if ([...this.calls.values()].some(call => call.info)) this.schedule(400);
    }
  }
}
