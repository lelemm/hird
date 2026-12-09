// A project's worktrees (P609): `worktree/list` and `worktree/create` against a real git
// repository, the `.wt/` default, `info/exclude`, opId replay and git errors in words.

import { test } from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import * as fs from "node:fs";
import * as path from "node:path";
import { client, opId, RpcFailure, startDaemon, TestClient, tmpHome } from "./helpers.js";
import { humanGitError, invalidName, parseWorktreeList } from "../src/session/worktrees.js";

function git(cwd: string, ...args: string[]): string {
  return execFileSync("git", ["-c", "user.email=t@example.invalid", "-c", "user.name=T", "-c", "commit.gpgsign=false", ...args], { cwd, encoding: "utf8" }).trim();
}

function repo(home: string, commit = true): { root: string; sub: string } {
  const root = path.join(home, "work", "mono");
  const sub = path.join(root, "services", "billing");
  fs.mkdirSync(sub, { recursive: true });
  git(root, "init", "-q", "-b", "main");
  if (commit) {
    fs.writeFileSync(path.join(sub, "README.md"), "billing\n");
    git(root, "add", ".");
    git(root, "commit", "-q", "-m", "init");
  }
  return { root: fs.realpathSync(root), sub: fs.realpathSync(sub) };
}

async function project(c: TestClient, folder: string): Promise<string> {
  const r: any = await c.request("project/create", { opId: opId(), folder, name: path.basename(folder) });
  return r.project.id;
}

const code = (c: string, text?: RegExp) => (e: unknown) => e instanceof RpcFailure && e.code === c && (!text || text.test(e.message));

test("hirdd advertises worktrees", async () => {
  const home = tmpHome("ywt-");
  const d = await startDaemon(home);
  const c = await TestClient.connect(d.socketPath);
  try {
    const r: any = await c.initialize("c_feat", "host");
    assert.ok((r.features as string[]).includes("worktrees"));
  } finally {
    await c.close();
    await d.stop("test");
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("worktree/create adds <checkout>/.wt/<name> on a new branch, ignores .wt/ in info/exclude, and worktree/list shows it", async () => {
  const home = tmpHome("ywt-");
  const d = await startDaemon(home);
  const c = await client(d);
  try {
    const { root, sub } = repo(home);
    const projectId = await project(c, sub);
    let list: any = await c.request("worktree/list", { projectId });
    assert.deepEqual(list.worktrees, [{ root, folder: sub, branch: "main", main: true }]);

    const op = opId();
    const created: any = await c.request("worktree/create", { opId: op, projectId, name: "fix-login" });
    const wt = path.join(root, ".wt", "fix-login");
    assert.deepEqual(created.worktree, { root: wt, folder: path.join(wt, "services", "billing"), branch: "fix-login", main: false });
    assert.ok(fs.existsSync(path.join(wt, "services", "billing", "README.md")));
    assert.equal(git(wt, "symbolic-ref", "--short", "HEAD"), "fix-login");
    // Ignored without touching a tracked file.
    assert.match(fs.readFileSync(path.join(root, ".git", "info", "exclude"), "utf8"), /^\/\.wt\/$/m);
    assert.equal(git(root, "status", "--porcelain"), "");
    assert.ok(!fs.existsSync(path.join(root, ".gitignore")));

    // The same opId is answered from the record, not run again.
    const again: any = await c.request("worktree/create", { opId: op, projectId, name: "fix-login" });
    assert.deepEqual(again, created);

    list = await c.request("worktree/list", { projectId });
    assert.deepEqual(list.worktrees.map((w: any) => [w.root, w.branch, w.main]), [[root, "main", true], [wt, "fix-login", false]]);

    // A second one does not add the exclude line twice; an existing branch is checked out.
    git(root, "branch", "later");
    const second: any = await c.request("worktree/create", { opId: opId(), projectId, name: "later-work", branch: "later" });
    assert.equal(second.worktree.branch, "later");
    assert.equal(fs.readFileSync(path.join(root, ".git", "info", "exclude"), "utf8").match(/^\/\.wt\/$/gm)?.length, 1);

    // Errors, in words; nothing created.
    await assert.rejects(c.request("worktree/create", { opId: opId(), projectId, name: "fix-login" }), code("invalid_params", /already a folder \.wt\/fix-login/));
    await assert.rejects(c.request("worktree/create", { opId: opId(), projectId, name: "other", branch: "fix-login" }), code("worktree_failed", /fix-login is already checked out in/));
    await assert.rejects(c.request("worktree/create", { opId: opId(), projectId, name: "a/b" }), code("invalid_params", /one folder name/));
    await assert.rejects(c.request("worktree/create", { opId: opId(), projectId, name: "x", branch: "bad..name" }), code("invalid_params", /not a valid branch name/));
    await assert.rejects(c.request("worktree/create", { opId: opId(), projectId: "pj_nope", name: "x" }), code("invalid_params"));
    await assert.rejects(c.request("worktree/create", { projectId, name: "x" }), code("invalid_params"));
    assert.deepEqual(fs.readdirSync(path.join(root, ".wt")).sort(), ["fix-login", "later-work"]);
  } finally {
    await c.close();
    await d.stop("test");
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("outside git the list is empty and create says why; a repository without commits says so", async () => {
  const home = tmpHome("ywt-");
  const d = await startDaemon(home);
  const c = await client(d);
  try {
    const plain = path.join(home, "work", "plain");
    fs.mkdirSync(plain, { recursive: true });
    const plainId = await project(c, fs.realpathSync(plain));
    assert.deepEqual(await c.request("worktree/list", { projectId: plainId }), { worktrees: [] });
    await assert.rejects(c.request("worktree/create", { opId: opId(), projectId: plainId, name: "x" }), code("invalid_params", /not in a git repository/));
    const { sub } = repo(home, false);
    const emptyId = await project(c, sub);
    await assert.rejects(c.request("worktree/create", { opId: opId(), projectId: emptyId, name: "x" }), code("worktree_failed", /no commits yet/));
  } finally {
    await c.close();
    await d.stop("test");
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("the porcelain list, names and git messages", () => {
  const out = "worktree /r\0HEAD 1\0branch refs/heads/main\0\0worktree /r/.wt/z\0HEAD 2\0detached\0\0worktree /r/.wt/a\0HEAD 3\0branch refs/heads/feat/a\0\0worktree /gone\0HEAD 4\0prunable gitdir file points to non-existent location\0\0";
  assert.deepEqual(parseWorktreeList(out, "sub"), [
    { root: "/r", folder: path.join("/r", "sub"), branch: "main", main: true },
    { root: "/r/.wt/a", folder: path.join("/r/.wt/a", "sub"), branch: "feat/a", main: false },
    { root: "/r/.wt/z", folder: path.join("/r/.wt/z", "sub"), main: false },
  ]);
  assert.equal(invalidName("ok-name_1.2"), null);
  for (const bad of ["", " x", "..", "-x", "a/b", "a\\b", "x".repeat(101)]) assert.ok(invalidName(bad), bad);
  assert.equal(humanGitError({ missing: true }, "x"), "git is not installed on this machine.");
  assert.equal(humanGitError({ stderr: "Preparing worktree (new branch 'a')\nfatal: a branch named 'a' already exists\n" }, "could not"), "A branch named a already exists.");
  assert.equal(humanGitError({ stderr: "fatal: something odd\n" }, "could not create the worktree"), "git could not create the worktree: something odd");
});
