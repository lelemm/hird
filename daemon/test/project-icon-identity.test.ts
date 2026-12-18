import { test } from "node:test";
import assert from "node:assert/strict";
import { iconOrigin } from "../src/session/project-icon-identity.js";

test("forge transport folding preserves path case; credentials and host case are not identity", () => {
  assert.equal(iconOrigin("git@github.com:Org/Repo.git"), "github.com/Org/Repo");
  assert.equal(iconOrigin("https://user:token@GITHUB.COM/Org/Repo/"), "github.com/Org/Repo");
  assert.notEqual(iconOrigin("https://github.com/org/repo"), iconOrigin("https://github.com/Org/Repo"));
  assert.notEqual(iconOrigin("https://github.com:8443/Org/Repo"), iconOrigin("https://github.com/Org/Repo"));
});
test("generic endpoints preserve path, transport, explicit SSH login and port", () => {
  assert.equal(iconOrigin("ssh://alice@git.example:2222/Repo.git"), "ssh://alice@git.example:2222/Repo.git");
  assert.notEqual(iconOrigin("ssh://bob@git.example:2222/Repo.git"), iconOrigin("ssh://alice@git.example:2222/Repo.git"));
  assert.equal(iconOrigin("https://user:secret@git.example/Repo.git"), "https://git.example/Repo.git");
  for (const url of ["git@git.example:foo", "ssh://alias/Repo", "ssh://alice@alias/Repo", "file:///work/Repo", "/work/Repo", "https://git.example/Repo?token=secret"]) {
    assert.equal(iconOrigin(url), null, url);
  }
});

import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { gitRunner } from "../src/session/git.js";
import { iconRepoIdentity } from "../src/session/project-icon-identity.js";

test("repository identity distinguishes folders, effective fetch remotes and missing origins", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "hird-icon-identity-"));
  const globalConfig = path.join(root, "empty-global-config");
  await fs.writeFile(globalConfig, "");
  const git = gitRunner({ ...process.env, GIT_CONFIG_NOSYSTEM: "1", GIT_CONFIG_GLOBAL: globalConfig });
  const run = async (args: string[]) => {
    const result = await git(root, args);
    assert.equal(result.ok, true, result.stderr);
  };
  try {
    await run(["init"]);
    const nested = path.join(root, "packages", "App");
    await fs.mkdir(nested, { recursive: true });
    assert.deepEqual(await iconRepoIdentity(git, nested), { state: "absent" });
    await run(["config", "url.https://github.com/.insteadOf", "company:"]);
    await run(["remote", "add", "origin", "company:Org/Repo.git"]);
    assert.deepEqual(await iconRepoIdentity(git, nested), { state: "known", origin: "github.com/Org/Repo", relativeFolder: "packages/App" });
    assert.deepEqual(await iconRepoIdentity(git, root), { state: "known", origin: "github.com/Org/Repo", relativeFolder: "." });
    await run(["remote", "set-url", "--add", "origin", "git@github.com:Org/Repo.git"]);
    assert.equal((await iconRepoIdentity(git, root)).state, "known");
    await run(["remote", "set-url", "--add", "origin", "https://github.com/Fork/Repo"]);
    assert.deepEqual(await iconRepoIdentity(git, root), { state: "absent" });
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("ambiguous server paths cannot collapse distinct repository identities", () => {
  for (const url of [
    "ssh://alice@git.example.com/a/../repo",
    "ssh://alice@git.example.com/a/%2e%2E/repo",
    "ssh://alice@git.example.com/a/./repo",
    "https://git.example.com/a/.%2e/repo",
    "https://git.example.com/a%2frepo",
    "https://github.com/Org/../Repo",
    "git@github.com:Org\\Repo",
    "git@github.com:Org/../Repo",
    "git@github.com:Org/Repo/extra",
  ]) assert.equal(iconOrigin(url), null, url);
  assert.equal(iconOrigin("ssh://alice@git.example.com/a/repo"), "ssh://alice@git.example.com/a/repo");
});

test("the legacy key sent to an older hirdd matches the key it derives itself (cross-machine-projects)", async () => {
  const { normaliseRemote } = await import("../src/session/fsinfo.js");
  for (const url of [
    "git@github.com:Org/Repo.git",
    "https://github.com/Org/Repo",
    "https://github.com/Org/Repo.git",
    "https://user:token@github.com/Org/Repo/",
    "ssh://git@github.com/Org/Repo.git",
    "https://git.example/Repo.git",
    "ssh://alice@git.example:2222/team/Repo.git",
    "https://dev.azure.com/org/proj/_git/repo",
  ]) {
    const id = iconOrigin(url);
    assert.ok(id, url);
    assert.equal(normaliseRemote(id), normaliseRemote(url), url);
  }
});
