// A project's worktrees (P609, docs/05-threads.md#worktrees-that-live-somewhere-else):
// `worktree/list` reads `git worktree list`; `worktree/create` runs `git worktree add` at
// `<the project's checkout>/.wt/<name>` and makes sure `.wt/` is ignored through the
// repository's `info/exclude` — never a tracked file. `worktree/branches` lists what a new
// worktree can start from, and `worktree/create`'s `base` starts it there (P613).

import * as fs from "node:fs";
import * as path from "node:path";
import type { BranchInfo, RepoLocation, WorktreeBranchesResult, WorktreeInfo } from "../protocol/generated/types.js";
import { RpcError } from "../protocol/rpc.js";
import type { GitRunner } from "./git.js";

/** Where new worktrees go, relative to the project's checkout root. */
export const WORKTREE_DIR = ".wt";
/** `git worktree add` checks out a whole tree: far longer than a status query. */
export const WORKTREE_ADD_TIMEOUT_MS = 10 * 60_000;
const NAME_MAX = 100;
/** At most this many branches are listed (a repository with thousands of remote branches). */
export const BRANCH_MAX = 2000;

/** `root` joined with a `/`-separated relative folder (`.`: the root itself). */
export function folderIn(root: string, relative: string): string {
  if (!relative || relative === ".") return root;
  return path.join(root, ...relative.split("/").filter((c) => c && c !== "."));
}

/** Parses `git worktree list --porcelain -z`: the main checkout first; bare and prunable entries are left out. */
export function parseWorktreeList(out: string, relative: string): WorktreeInfo[] {
  const list: WorktreeInfo[] = [];
  let first = true;
  for (const record of out.split("\0\0")) {
    const fields = record.split("\0").filter((f) => f.length > 0);
    const at = fields.find((f) => f.startsWith("worktree "));
    if (!at) continue;
    const main = first;
    first = false;
    if (fields.some((f) => f === "bare" || f === "prunable" || f.startsWith("prunable "))) continue;
    const root = at.slice("worktree ".length);
    const branchRef = fields.find((f) => f.startsWith("branch "))?.slice("branch ".length);
    const info: WorktreeInfo = { root, folder: folderIn(root, relative), main };
    if (branchRef) info.branch = branchRef.replace(/^refs\/heads\//, "");
    list.push(info);
  }
  const [head, ...rest] = list;
  rest.sort((a, b) => a.root.localeCompare(b.root));
  return head ? [head, ...rest] : [];
}

export async function listWorktrees(git: GitRunner, repo: RepoLocation): Promise<WorktreeInfo[]> {
  const r = await git(repo.root, ["worktree", "list", "--porcelain", "-z"]);
  if (!r.ok) throw new RpcError("worktree_failed", humanGitError(r, "could not list the worktrees"));
  return parseWorktreeList(r.out, repo.relative);
}

/**
 * Parses `git for-each-ref --format=%(refname)%00%(HEAD)%00%(symref)` over `refs/heads` and
 * `refs/remotes`: local branches first, then remote-tracking ones, in git's order (most recently
 * committed first); a remote's `HEAD` alias is left out.
 */
export function parseBranches(out: string, max = BRANCH_MAX): WorktreeBranchesResult {
  const local: BranchInfo[] = [];
  const remote: BranchInfo[] = [];
  for (const line of out.split("\n")) {
    const [ref, head, symref] = line.split("\0");
    if (!ref || symref) continue;
    if (ref.startsWith("refs/heads/")) {
      const b: BranchInfo = { name: ref.slice("refs/heads/".length) };
      if (head === "*") b.head = true;
      local.push(b);
    } else if (ref.startsWith("refs/remotes/")) {
      const name = ref.slice("refs/remotes/".length);
      const cut = name.indexOf("/");
      if (cut <= 0 || name.endsWith("/HEAD")) continue;
      remote.push({ name, remote: name.slice(0, cut) });
    }
  }
  const all = [...local, ...remote];
  return all.length > max ? { branches: all.slice(0, max), truncated: true } : { branches: all };
}

export async function listBranches(git: GitRunner, repo: RepoLocation): Promise<WorktreeBranchesResult> {
  const r = await git(repo.root, ["for-each-ref", "--sort=-committerdate", "--format=%(refname)%00%(HEAD)%00%(symref)", "refs/heads", "refs/remotes"]);
  if (!r.ok) throw new RpcError("worktree_failed", humanGitError(r, "could not list the branches"));
  return parseBranches(r.out);
}

/** Why `name` cannot be a folder under `.wt/`; null when it can. */
export function invalidName(name: unknown): string | null {
  if (typeof name !== "string" || !name.trim()) return "Give the worktree a name.";
  if (name !== name.trim()) return "A worktree name cannot start or end with a space.";
  if (name.length > NAME_MAX) return `A worktree name has at most ${NAME_MAX} characters.`;
  if (name === "." || name === "..") return "A worktree name cannot be . or ..";
  if (name.startsWith("-")) return "A worktree name cannot start with -.";
  // eslint-disable-next-line no-control-regex
  if (/[\\/:*?"<>|\x00-\x1f]/.test(name)) return "A worktree name is one folder name: no slashes or special characters.";
  return null;
}

/** A git failure in words a person can act on. */
export function humanGitError(r: { missing?: boolean; failure?: string; stderr?: string }, fallback: string): string {
  if (r.missing) return "git is not installed on this machine.";
  if (r.failure === "timeout") return "git took too long and was stopped.";
  const line = (r.stderr ?? "").split("\n").map((l) => l.trim()).filter(Boolean)
    .map((l) => l.replace(/^(fatal|error): /, "")).find((l) => !l.startsWith("Preparing worktree")) ?? "";
  let m = /^'(.+)' is already (?:used|checked out) by worktree at '(.+)'$/.exec(line);
  if (m) return `The branch ${m[1]} is already checked out in ${m[2]}.`;
  m = /^a branch named '(.+)' already exists$/.exec(line);
  if (m) return `A branch named ${m[1]} already exists.`;
  if (/not a git repository/i.test(line)) return "This project is not in a git repository.";
  if (/invalid reference: HEAD|ambiguous argument 'HEAD'/.test(line)) return "The repository has no commits yet: commit once before creating a worktree.";
  return line ? `git ${fallback}: ${line}` : `git ${fallback}.`;
}

/**
 * Where a new branch starts when `base` is given (P613): a full ref (`refs/heads/<name>` or
 * `refs/remotes/<remote>/<name>`, which tells a local `origin/x` from the remote one), or a
 * short name — the local branch `refs/heads/<base>`, else the remote-tracking
 * `refs/remotes/<base>`. A remote branch of the same short name is tracked. `null`: no base,
 * or the base is the branch itself (checked out as it is).
 */
async function startPoint(
  git: GitRunner, repo: RepoLocation, branch: string, base: unknown, exists: boolean,
  fail: (message: string, code?: string) => CreateFailure,
): Promise<{ ref: string; track: boolean } | null> {
  if (base === undefined || base === null) return null;
  if (typeof base !== "string" || !base.trim() || base.startsWith("-")) throw fail("Choose the branch to start from.");
  const full = base.startsWith("refs/heads/") || base.startsWith("refs/remotes/");
  const shown = full ? base.replace(/^refs\/(heads|remotes)\//, "") : base;
  if ((base === branch || base === `refs/heads/${branch}`) && exists) return null;
  if (exists) throw fail(`A branch named ${branch} already exists. Start from ${branch} itself to check it out, or choose another name.`);
  const candidates = full ? [base] : [`refs/heads/${base}`, `refs/remotes/${base}`];
  for (const ref of candidates) {
    const r = await git(repo.root, ["show-ref", "--verify", "--quiet", ref]);
    if (r.missing) throw fail("git is not installed on this machine.", "worktree_failed");
    if (!r.ok) continue;
    const remote = ref.startsWith("refs/remotes/");
    return { ref, track: remote && shown.slice(shown.indexOf("/") + 1) === branch };
  }
  throw fail(`There is no branch ${shown} to start from.`);
}

/** Adds `/.wt/` to the repository's `info/exclude` unless `.wt/` is already ignored. */
async function ignoreWorktreeDir(git: GitRunner, root: string): Promise<void> {
  const ignored = await git(root, ["check-ignore", "-q", `${WORKTREE_DIR}/`]);
  if (ignored.ok) return;
  const p = await git(root, ["rev-parse", "--path-format=absolute", "--git-path", "info/exclude"]);
  if (!p.ok || !p.out.trim()) return;
  const file = p.out.trim();
  let text = "";
  try {
    text = fs.readFileSync(file, "utf8");
  } catch {
    /* absent: created below */
  }
  if (text.split(/\r?\n/).some((l) => l.trim() === `/${WORKTREE_DIR}/` || l.trim() === `${WORKTREE_DIR}/`)) return;
  fs.mkdirSync(path.dirname(file), { recursive: true });
  const sep = text.length > 0 && !text.endsWith("\n") ? "\n" : "";
  fs.appendFileSync(file, `${sep}# HIRD's worktrees (P609)\n/${WORKTREE_DIR}/\n`);
}

export interface CreateFailure {
  /** Nothing was changed on disk: safe to forget the operation. */
  notActed: boolean;
  error: RpcError;
}

/**
 * Creates `<repo.root>/.wt/<name>` on `branch` (checked out when it exists, else created from
 * the checkout's HEAD, or from `base` when given). Throws a `CreateFailure`.
 */
export async function createWorktree(git: GitRunner, longGit: GitRunner, repo: RepoLocation, name: unknown, branchArg: unknown, baseArg?: unknown): Promise<WorktreeInfo> {
  const fail = (message: string, code = "invalid_params", notActed = true): CreateFailure => ({ notActed, error: new RpcError(code, message) });
  const why = invalidName(name);
  if (why) throw fail(why);
  const folderName = name as string;
  const branch = branchArg === undefined || branchArg === null ? folderName : branchArg;
  if (typeof branch !== "string" || !branch.trim()) throw fail("The branch needs a name.");
  const ref = await git(repo.root, ["check-ref-format", "--branch", branch]);
  if (ref.missing) throw fail("git is not installed on this machine.", "worktree_failed");
  if (!ref.ok) throw fail(`${branch} is not a valid branch name.`);
  const target = path.join(repo.root, WORKTREE_DIR, folderName);
  if (fs.existsSync(target)) throw fail(`There is already a folder ${WORKTREE_DIR}/${folderName} in this project.`);
  const exists = await git(repo.root, ["show-ref", "--verify", "--quiet", `refs/heads/${branch}`]);
  const start = await startPoint(git, repo, branch, baseArg, exists.ok, fail);
  if (!exists.ok && !start) {
    const head = await git(repo.root, ["rev-parse", "--verify", "--quiet", "HEAD"]);
    if (!head.ok) throw fail("The repository has no commits yet: commit once before creating a worktree.", "worktree_failed");
  }
  try {
    await ignoreWorktreeDir(git, repo.root);
  } catch {
    /* best effort: the worktree is still created */
  }
  const args = exists.ok
    ? ["worktree", "add", target, branch]
    : start
      ? ["worktree", "add", start.track ? "--track" : "--no-track", "-b", branch, target, start.ref]
      : ["worktree", "add", "-b", branch, target, "HEAD"];
  const r = await longGit(repo.root, args);
  if (!r.ok) {
    // git removes what it started on failure; a timeout may leave a partial checkout behind.
    throw fail(humanGitError(r, "could not create the worktree"), "worktree_failed", r.failure !== "timeout");
  }
  let root = target;
  try {
    root = fs.realpathSync(target);
  } catch {
    /* keep it as given */
  }
  return { root, folder: folderIn(root, repo.relative), branch, main: false };
}
