// The agent's gist of its turn for the Updates screen (docs/decisions/updates-gist.md).
import type { ThreadGist } from "../protocol/generated/types.js";

export const POST_UPDATE = "post_update";

/**
 * What an agent is told about the gist; shared by the MCP server and the tool. Only an agent
 * with no parent posts: a worker reports to its parent, which posts one consolidated gist for
 * the whole task (the owner, 2026-12-17), so Updates holds no card per worker.
 */
export const UPDATE_INSTRUCTIONS = "If no agent spawned you (`whoami` shows no parent), before you end each turn, including when you stop to ask the user something, call the `hird` tool `post_update` with a short gist of the turn for the user's Updates screen: `what` you did or need, and `why`, `who`, `when` and `where` only when they mean something for this turn. List in `questions` anything you asked the user in plain text. When you ask through `ask_user_questions`, you may give the same gist there instead. When you delegated work, post one consolidated gist when it is done, as the outcome for the user, without each worker's details. A worker never calls `post_update`: it reports to its parent.";

/** Why a worker's `post_update` is refused. */
export const WORKER_GIST_REFUSED = "Workers do not post to Updates: report to your parent, which posts one consolidated gist when the task is done.";

const FIELD = { type: "string", maxLength: 400 } as const;
const W_FIELDS = {
  what: { ...FIELD, maxLength: 600, description: "What was done, or what you need from the user. One or two short sentences." },
  why: { ...FIELD, description: "Why it was done or is needed, when that is not obvious." },
  who: { ...FIELD, description: "Who is involved: who asked, who must act, who it waits on." },
  when: { ...FIELD, description: "A deadline, schedule, or when it happened, when it matters." },
  where: { ...FIELD, description: "The branch, PR, files, machine or service concerned." },
  questions: { type: "array", maxItems: 4, items: FIELD, description: "Questions for the user asked in plain text in your reply (not through a question tool)." },
};

/** The JSON Schema of a gist, as `post_update`'s input and `ask_user_questions`' `gist`. */
export const GIST_SCHEMA = { type: "object" as const, required: ["what"], additionalProperties: false, properties: W_FIELDS };

export class GistError extends Error {}

function text(value: unknown, field: string, limit: number): string | undefined {
  if (value === undefined || value === null) return undefined;
  if (typeof value !== "string") throw new GistError(`${field} must be a string.`);
  const t = value.trim();
  if (!t) return undefined;
  if (Buffer.byteLength(t) > limit) throw new GistError(`${field} can have up to ${limit} bytes; keep the gist short.`);
  return t;
}

/** Validates an agent's gist; `at` is stamped by hirdd. */
export function parseGist(value: unknown, at: string): ThreadGist {
  if (!value || typeof value !== "object" || Array.isArray(value)) throw new GistError("Give the gist as an object with at least `what`.");
  const v = value as Record<string, unknown>;
  const unknown = Object.keys(v).filter(k => !Object.hasOwn(W_FIELDS, k));
  if (unknown.length) throw new GistError(`Unexpected gist field ${unknown[0]}.`);
  const what = text(v.what, "what", 600);
  if (!what) throw new GistError("`what` is required.");
  const gist: ThreadGist = { what, at };
  for (const k of ["why", "who", "when", "where"] as const) {
    const t = text(v[k], k, 400);
    if (t) gist[k] = t;
  }
  if (v.questions !== undefined && v.questions !== null) {
    if (!Array.isArray(v.questions) || v.questions.length > 4) throw new GistError("questions must be a list of up to 4 strings.");
    const qs = v.questions.map((q, i) => text(q, `questions[${i}]`, 400)).filter((q): q is string => !!q);
    if (qs.length) gist.questions = qs;
  }
  return gist;
}
