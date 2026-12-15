// `set_worktree` (agent-reported-worktree): an agent that started in the project's own checkout
// and works in a `.wt/<name>` it made tells HIRD so; the thread is listed there, with that
// checkout's branch and counts, and its working directory is left alone.

import { test } from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import * as fs from "node:fs";
import * as path from "node:path";
import { client, opId, readAll, startDaemon, startThread, tmpHome, until, waitTurnDone } from "./helpers.js";
import type { Item } from "../src/protocol/generated/types.js";

test("set_worktree lists the thread in the checkout the agent reports, without moving its folder", async () => {
  const home = tmpHome();
  const daemon = await startDaemon(home);
  const c = await client(daemon);
  const repo = path.join(home, "work", "app");
  fs.mkdirSync(repo, { recursive: true });
  const git = (cwd: string, ...args: string[]) => execFileSync("git", ["-C", cwd, "-c", "user.name=t", "-c", "user.email=t@example.invalid", ...args], { stdio: "pipe" });
  git(repo, "init", "-q", "-b", "main");
  fs.writeFileSync(path.join(repo, "x.txt"), "x");
  git(repo, "add", ".");
  git(repo, "commit", "-q", "-m", "init");
  const real = fs.realpathSync(repo);
  const r: any = await c.request("project/create", { opId: opId(), folder: real, name: "App" });
  const projectId = r.project.id;
  const { threadId, turnId } = await startThread(c, "/fake say hi", { cwd: real });
  await c.request("thread/subscribe", { threadId, epoch: 1, afterSeq: 0 });
  await waitTurnDone(c, threadId, turnId);
  const rt = daemon.core.thread(threadId)!;
  await until(() => daemon.core.summaryOf(rt).git?.branch === "main" || null, "the main checkout's status");

  // The agent makes a worktree with a change in it, then reports it (relative to its folder).
  git(real, "worktree", "add", "-q", "-b", "feature-x", path.join(real, ".wt", "feature-x"));
  const wt = path.join(real, ".wt", "feature-x");
  fs.writeFileSync(path.join(wt, "new.txt"), "n");
  const done = await daemon.core.agentSetWorktree(rt, ".wt/feature-x");
  assert.deepEqual(done, { root: wt, label: "feature-x", branch: "feature-x" });
  const s = daemon.core.summaryOf(rt);
  assert.equal(s.cwd, real, "the working directory is the agent's own");
  assert.equal(s.project?.id, projectId);
  assert.equal(s.placement?.worktree, wt);
  assert.equal(s.placement?.worktreeName, "feature-x");
  const placed = await until(() => {
    const now = daemon.core.summaryOf(rt);
    return now.git?.branch === "feature-x" ? now : null;
  }, "the reported checkout's status");
  assert.equal(placed.branch, "feature-x");
  assert.equal(placed.git?.added, 1, "the reported checkout's counts, not the main one's");

  // Reporting the same checkout again changes nothing and adds no second notice.
  await daemon.core.agentSetWorktree(rt, wt);
  const items: Item[] = (await readAll(c, threadId)).flatMap((p) => p.items);
  const moved = items.filter((i) => i.kind === "notice" && (i as any).noticeKind === "moved").map((i) => (i as any).text);
  assert.deepEqual(moved, ["The agent reports working in feature-x · listed there in HIRD"]);

  // A folder outside the repository, or one that does not exist, is refused.
  const elsewhere = path.join(home, "work", "elsewhere");
  fs.mkdirSync(elsewhere, { recursive: true });
  await assert.rejects(daemon.core.agentSetWorktree(rt, elsewhere), /not inside a git repository/);
  await assert.rejects(daemon.core.agentSetWorktree(rt, path.join(real, ".wt", "nope")), /does not exist/);
  const other = path.join(home, "work", "other");
  fs.mkdirSync(other, { recursive: true });
  git(other, "init", "-q", "-b", "main");
  await assert.rejects(daemon.core.agentSetWorktree(rt, other), /another repository/);

  // Back in the project's own checkout.
  await daemon.core.agentSetWorktree(rt, real);
  assert.equal(daemon.core.summaryOf(rt).placement?.worktree, real);
  assert.equal(daemon.core.summaryOf(rt).git?.branch, "main");
  await c.close();
  await daemon.stop("test");
});
