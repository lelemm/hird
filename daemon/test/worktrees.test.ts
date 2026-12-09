// A project's worktrees (P609): `worktree/list` and `worktree/create` against a real git
// repository, the `.wt/` default, `info/exclude`, opId replay and git errors in words.

import { test } from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import * as fs from "node:fs";
import * as path from "node:path";
import { client, opId, RpcFailure, startDaemon, TestClient, tmpHome } from "./helpers.js";
import { humanGitError, invalidName, parseBranches, parseWorktreeList } from "../src/session/worktrees.js";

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
    assert.ok((r.features as string[]).includes("worktreeBase"));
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

test("worktree/branches lists local then remote branches, and create starts from a base (P613)", async () => {
  const home = tmpHome("ywt-");
  const d = await startDaemon(home);
  const c = await client(d);
  try {
    const { root, sub } = repo(home);
    const projectId = await project(c, sub);
    // A remote with two branches, fetched: origin/main, origin/feature-x (and origin/HEAD, left out).
    const upstream = path.join(home, "work", "upstream");
    git(path.dirname(upstream), "clone", "-q", root, upstream);
    git(upstream, "checkout", "-q", "-b", "feature-x");
    fs.writeFileSync(path.join(upstream, "feature.txt"), "x\n");
    git(upstream, "add", ".");
    git(upstream, "commit", "-q", "-m", "feature");
    git(root, "remote", "add", "origin", upstream);
    git(root, "fetch", "-q", "origin");
    git(root, "remote", "set-head", "origin", "main");
    git(root, "branch", "older");

    const r: any = await c.request("worktree/branches", { projectId });
    const names = r.branches.map((b: any) => b.name);
    assert.deepEqual(names.slice(0, 2).sort(), ["main", "older"], "local first");
    assert.deepEqual(names.slice(2).sort(), ["origin/feature-x", "origin/main"], "then remote, without origin/HEAD");
    assert.equal(r.branches.find((b: any) => b.name === "main").head, true);
    assert.equal(r.branches.find((b: any) => b.name === "origin/main").remote, "origin");
    assert.equal(r.truncated, undefined);

    // A new branch from a remote one of the same name tracks it.
    const fx: any = await c.request("worktree/create", { opId: opId(), projectId, name: "feature-x", base: "origin/feature-x" });
    const fxRoot = path.join(root, ".wt", "feature-x");
    assert.equal(fx.worktree.branch, "feature-x");
    assert.ok(fs.existsSync(path.join(fxRoot, "feature.txt")));
    assert.equal(git(root, "rev-parse", "--abbrev-ref", "feature-x@{upstream}"), "origin/feature-x");
    // Another name does not track: its upstream would be a different branch.
    await c.request("worktree/create", { opId: opId(), projectId, name: "spike", base: "origin/feature-x" });
    assert.throws(() => git(root, "rev-parse", "--abbrev-ref", "spike@{upstream}"));
    assert.equal(git(root, "rev-parse", "spike"), git(root, "rev-parse", "origin/feature-x"));
    // A local base.
    await c.request("worktree/create", { opId: opId(), projectId, name: "from-older", base: "older" });
    assert.equal(git(root, "rev-parse", "from-older"), git(root, "rev-parse", "older"));
    // A local branch named like the remote one: the full ref tells them apart.
    git(root, "branch", "origin/feature-x", "main");
    await c.request("worktree/create", { opId: opId(), projectId, name: "from-remote", base: "refs/remotes/origin/feature-x" });
    assert.equal(git(root, "rev-parse", "from-remote"), git(root, "rev-parse", "refs/remotes/origin/feature-x"));
    await c.request("worktree/create", { opId: opId(), projectId, name: "from-local", base: "refs/heads/origin/feature-x" });
    assert.equal(git(root, "rev-parse", "from-local"), git(root, "rev-parse", "main"));
    assert.notEqual(git(root, "rev-parse", "from-local"), git(root, "rev-parse", "from-remote"));
    // The branch itself as the base: checked out as it is.
    const self: any = await c.request("worktree/create", { opId: opId(), projectId, name: "older", base: "older" });
    assert.equal(self.worktree.branch, "older");

    // Refusals, in words; nothing created.
    await assert.rejects(c.request("worktree/create", { opId: opId(), projectId, name: "nope", base: "origin/missing" }), code("invalid_params", /no branch origin\/missing/));
    await assert.rejects(c.request("worktree/create", { opId: opId(), projectId, name: "x", branch: "spike", base: "main" }), code("invalid_params", /branch named spike already exists/));
    await assert.rejects(c.request("worktree/create", { opId: opId(), projectId, name: "y", base: "-x" }), code("invalid_params", /Choose the branch/));
    await assert.rejects(c.request("worktree/create", { opId: opId(), projectId, name: "z", base: "refs/remotes/origin/nope" }), code("invalid_params", /no branch origin\/nope/));
    assert.deepEqual(fs.readdirSync(path.join(root, ".wt")).sort(), ["feature-x", "from-local", "from-older", "from-remote", "older", "spike"]);

    // Outside git: no branches.
    const plain = path.join(home, "work", "plain");
    fs.mkdirSync(plain, { recursive: true });
    const plainId = await project(c, fs.realpathSync(plain));
    assert.deepEqual(await c.request("worktree/branches", { projectId: plainId }), { branches: [] });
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
  const refs = ["refs/heads/main\0*\0", "refs/heads/feat/a\0 \0", "refs/remotes/origin/HEAD\0 \0refs/remotes/origin/main", "refs/remotes/origin/main\0 \0", "refs/remotes/up/feat/a\0 \0", "refs/tags/v1\0 \0", ""].join("\n");
  assert.deepEqual(parseBranches(refs), { branches: [
    { name: "main", head: true }, { name: "feat/a" }, { name: "origin/main", remote: "origin" }, { name: "up/feat/a", remote: "up" },
  ] });
  assert.deepEqual(parseBranches(refs, 2), { branches: [{ name: "main", head: true }, { name: "feat/a" }], truncated: true });
  assert.equal(invalidName("ok-name_1.2"), null);
  for (const bad of ["", " x", "..", "-x", "a/b", "a\\b", "x".repeat(101)]) assert.ok(invalidName(bad), bad);
  assert.equal(humanGitError({ missing: true }, "x"), "git is not installed on this machine.");
  assert.equal(humanGitError({ stderr: "Preparing worktree (new branch 'a')\nfatal: a branch named 'a' already exists\n" }, "could not"), "A branch named a already exists.");
  assert.equal(humanGitError({ stderr: "fatal: something odd\n" }, "could not create the worktree"), "git could not create the worktree: something odd");
});
