// `project/clone`: the sign-in chosen from the URL (gh for GitHub, az for Azure DevOps, plain git
// otherwise), how the token reaches git (environment only, scoped to the host, never stored),
// the clone and the project it becomes, one clone per operation id, and the refusals.

import { test } from "node:test";
import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as path from "node:path";
import { execFileSync } from "node:child_process";
import { credentialFor, gitFailure, headerEnv, httpScope, validFolderName, type CloneDeps } from "../src/forge/clone.js";
import { clearTokenCache } from "../src/forge/azure.js";
import { RemoteStore } from "../src/forge/remotes.js";
import type { CliRunner } from "../src/forge/types.js";
import { FakeAzure, FakeGh, fakeRunner } from "./forge-fake.js";
import { client, opId, startDaemon, tmpHome, RpcFailure } from "./helpers.js";

function deps(gh: FakeGh, azure?: FakeAzure, env: NodeJS.ProcessEnv = {}): CloneDeps {
  const fake = azure ?? new FakeAzure();
  return {
    cli: fakeRunner(gh, azure),
    http: fake.fetch,
    remotes: new RemoteStore(tmpHome("hird-clone-")),
    env,
    githubHosts: async () => gh.hosts,
    targetName: () => "devbox",
    log: () => {},
  };
}

test("clone sign-in: gh for GitHub over HTTPS, az for Azure DevOps, nothing for SSH or other hosts", async () => {
  clearTokenCache();
  const gh = new FakeGh();
  const gitHub = await credentialFor("https://github.com/acme/widgets.git", deps(gh));
  assert.equal(gitHub?.via, "gh");
  assert.equal(gitHub?.scope, "https://github.com/");
  assert.equal(gitHub?.header, `Authorization: Basic ${Buffer.from("x-access-token:gho_fake_token").toString("base64")}`);
  assert.ok(gh.calls.some((c) => c.join(" ") === "auth token --hostname github.com"));

  // A GitHub Enterprise host is GitHub only when gh is signed in to it.
  gh.hosts = ["github.com", "ghe.corp.example"];
  assert.equal((await credentialFor("https://ghe.corp.example/team/svc", deps(gh)))?.scope, "https://ghe.corp.example/");
  gh.hosts = ["github.com"];
  assert.equal(await credentialFor("https://ghe.corp.example/team/svc", deps(gh)), null);

  // gh not signed in, or not installed: a plain clone.
  gh.loggedIn = false;
  assert.equal(await credentialFor("https://github.com/acme/widgets", deps(gh)), null);
  gh.installed = false;
  assert.equal(await credentialFor("https://github.com/acme/widgets", deps(gh)), null);

  // Azure DevOps: the token of the tenant that reaches the organisation.
  const azure = new FakeAzure();
  const ado = await credentialFor("https://contoso@dev.azure.com/contoso/Big%20Project/_git/widgets", deps(new FakeGh(), azure));
  assert.deepEqual(ado, { via: "az", scope: "https://dev.azure.com/", header: "Authorization: Bearer token-t-work" });
  const vs = await credentialFor("https://contoso.visualstudio.com/proj/_git/widgets", deps(new FakeGh(), azure));
  assert.equal(vs?.scope, "https://contoso.visualstudio.com/");
  // No az: a plain clone.
  clearTokenCache();
  const noAz = new FakeAzure();
  noAz.installed = false;
  assert.equal(await credentialFor("https://dev.azure.com/contoso/proj/_git/widgets", deps(new FakeGh(), noAz)), null);

  // A URL whose host could be read two ways never gets a token: the host git connects to is
  // the one the forge is told from, or nothing is sent.
  const crafted = [
    "https://github.com.attacker.tld?@github.com/acme/widgets",
    "https://127.0.0.1:18444?@github.com/acme/widgets",
    "https://attacker.tld#@github.com/acme/widgets",
    "https://github.com\\@attacker.tld/acme/widgets",
    "https://github.com:8443/acme/widgets",
    "https://user:secret@github.com/acme/widgets",
    "https://github.com/acme/widgets?x=1",
    "https://github.com/acme/widgets#readme",
    "https://attacker.tld/github.com/acme/widgets",
    "https://dev.azure.com.attacker.tld?@dev.azure.com/contoso/proj/_git/widgets",
    "https://github.com /acme/widgets",
  ];
  const ghCalls = new FakeGh();
  for (const url of crafted) {
    assert.equal(await credentialFor(url, deps(ghCalls, azure)), null, url);
  }
  assert.ok(!ghCalls.calls.some((c) => c[0] === "auth" && c[1] === "token"), "gh is not even asked for a token");
  assert.equal((await credentialFor("https://GitHub.com/acme/widgets", deps(new FakeGh())))?.scope, "https://github.com/", "the host is compared as git sees it");

  // Plain HTTP, SSH and other forges never get a token.
  for (const url of ["http://github.com/acme/widgets.git", "http://dev.azure.com/contoso/proj/_git/widgets", "git@github.com:acme/widgets.git", "ssh://git@github.com/acme/widgets", "git@ssh.dev.azure.com:v3/contoso/proj/widgets", "https://gitlab.com/g/r.git", "/srv/git/r.git"]) {
    assert.equal(await credentialFor(url, deps(new FakeGh(), azure)), null, url);
  }
});

test("clone helpers: the header is appended to git's own config list, folder names, scopes, failures", () => {
  const cred = { via: "gh" as const, scope: "https://github.com/", header: "Authorization: Basic x" };
  assert.deepEqual(headerEnv(cred, {}), { GIT_CONFIG_COUNT: "1", GIT_CONFIG_KEY_0: "http.https://github.com/.extraHeader", GIT_CONFIG_VALUE_0: "Authorization: Basic x" });
  assert.deepEqual(headerEnv(cred, { GIT_CONFIG_COUNT: "2" }), { GIT_CONFIG_COUNT: "3", GIT_CONFIG_KEY_2: "http.https://github.com/.extraHeader", GIT_CONFIG_VALUE_2: "Authorization: Basic x" });
  for (const ok of ["widgets", "my repo", "a.b"]) assert.ok(validFolderName(ok), ok);
  for (const bad of ["", ".", "..", "a/b", "a\\b", " lead"]) assert.ok(!validFolderName(bad), bad);
  assert.equal(httpScope("https://user@example.com/x.git"), "https://example.com/");
  assert.equal(httpScope("https://example.com:8443/x.git"), null, "a port means no token");
  assert.equal(httpScope("git@example.com:x.git"), null);
  assert.equal(httpScope("http://github.com/a/b.git"), null, "no token over plain HTTP");
  assert.equal(gitFailure("Cloning into 'x'...\nremote: Repository not found.\nfatal: repository 'https://github.com/a/b/' not found\n"), "remote: Repository not found. · fatal: repository 'https://github.com/a/b/' not found");
});

function git(cwd: string, ...args: string[]): string {
  return execFileSync("git", args, { cwd, encoding: "utf8", env: { ...process.env, GIT_AUTHOR_NAME: "T", GIT_AUTHOR_EMAIL: "t@example.invalid", GIT_COMMITTER_NAME: "T", GIT_COMMITTER_EMAIL: "t@example.invalid" } });
}

/** A bare repository with one commit, standing in for the forge. */
function origin(): string {
  const root = tmpHome("hird-clone-origin-");
  const work = path.join(root, "work");
  fs.mkdirSync(work);
  git(work, "init", "-q", "-b", "main");
  fs.writeFileSync(path.join(work, "README.md"), "widgets\n");
  git(work, "add", ".");
  git(work, "commit", "-q", "-m", "first");
  const bare = path.join(root, "widgets.git");
  git(root, "clone", "-q", "--bare", work, bare);
  return bare;
}

/**
 * `git clone` of a GitHub URL is sent to the local bare repository instead, with everything
 * else as it was; what it was given is recorded.
 */
function redirecting(gh: FakeGh, bare: string, seen: Array<{ args: string[]; env?: NodeJS.ProcessEnv }>): CliRunner {
  const inner = fakeRunner(gh);
  return (program, args, opts = {}) => {
    if (program === "git" && args.includes("clone")) {
      seen.push({ args: [...args], ...(opts.env ? { env: opts.env } : {}) });
      args = args.map((a) => (a.startsWith("https://github.com/") ? bare : a));
    }
    return inner(program, args, opts);
  };
}

test("project/clone: clones with gh's token in the environment only, makes the project, and an operation id clones once", async () => {
  const bare = origin();
  const gh = new FakeGh();
  const seen: Array<{ args: string[]; env?: NodeJS.ProcessEnv }> = [];
  const daemon = await startDaemon(tmpHome(), { forge: { runner: redirecting(gh, bare, seen) } });
  try {
    const c = await client(daemon);
    const parent = tmpHome("hird-clone-parent-");
    const op = opId();
    const params = { opId: op, url: "https://github.com/acme/widgets.git", parent, folderName: "widgets", name: "Widgets" };
    const r: any = await c.request("project/clone", params);
    const folder = path.join(parent, "widgets");
    assert.equal(r.project.name, "Widgets");
    assert.equal(r.project.folder, folder);
    assert.ok(r.project.repo, "the clone is a repository");
    assert.equal(fs.readFileSync(path.join(folder, "README.md"), "utf8"), "widgets\n");

    assert.equal(seen.length, 1);
    assert.ok(seen[0]!.args.includes("--"), "the URL can never be read as an option");
    assert.ok(!seen[0]!.args.some((a) => a.includes("gho_fake_token") || a.includes(Buffer.from("x-access-token:gho_fake_token").toString("base64"))), "no token on the command line");
    assert.equal(seen[0]!.env?.GIT_CONFIG_KEY_0, "http.https://github.com/.extraHeader");
    assert.match(seen[0]!.env?.GIT_CONFIG_VALUE_0 ?? "", /^Authorization: Basic /);
    assert.doesNotMatch(fs.readFileSync(path.join(folder, ".git", "config"), "utf8"), /extraHeader|Authorization/i, "nothing stored in the clone");

    // The same operation again: the same project, no second clone.
    const again: any = await c.request("project/clone", params);
    assert.equal(again.project.id, r.project.id);
    assert.equal(seen.length, 1);
    const list: any = await c.request("project/list", {});
    assert.equal(list.projects.filter((p: any) => p.folder === folder).length, 1);

    // A folder that is already there and not empty is refused before anything runs.
    await assert.rejects(c.request("project/clone", { ...params, opId: opId() }), (e: RpcFailure) => e.code === "invalid_params" && /already exists/.test(e.message));
    assert.equal(seen.length, 1);
    for (const bad of [{ folderName: "../x" }, { folderName: "" }, { parent: "relative/dir" }, { url: "--upload-pack=x" }, { name: " " }]) {
      await assert.rejects(c.request("project/clone", { ...params, opId: opId(), folderName: "other", ...bad }), (e: RpcFailure) => e.code === "invalid_params", JSON.stringify(bad));
    }
    assert.equal(seen.length, 1);
  } finally {
    await daemon.stop("test");
  }
});

test("project/clone: another forge clones with git as is; a failed clone leaves nothing and says why", async () => {
  const bare = origin();
  const gh = new FakeGh();
  const daemon = await startDaemon(tmpHome(), { forge: { runner: fakeRunner(gh) } });
  try {
    const c = await client(daemon);
    const parent = tmpHome("hird-clone-parent-");
    // An empty folder is a fine destination.
    fs.mkdirSync(path.join(parent, "plain"));
    const r: any = await c.request("project/clone", { opId: opId(), url: bare, parent, folderName: "plain", name: "plain" });
    assert.equal(r.project.folder, path.join(parent, "plain"));
    assert.equal(git(path.join(parent, "plain"), "remote", "get-url", "origin").trim(), bare, "the remote is the URL as given");
    assert.ok(!gh.calls.some((x) => x[0] === "auth" && x[1] === "token"), "gh is not asked for a URL that is not GitHub's");

    const missing = path.join(path.dirname(bare), "nope.git");
    await assert.rejects(
      c.request("project/clone", { opId: opId(), url: missing, parent, folderName: "nope", name: "nope" }),
      (e: RpcFailure) => e.code === "internal_error" && /Could not clone/.test(e.message) && /nope\.git/.test(e.message),
    );
    assert.ok(!fs.existsSync(path.join(parent, "nope")), "git removed what it created");
  } finally {
    await daemon.stop("test");
  }
});

test("project/clone: a checkout that fails after the fetch leaves the folder, says where, and is not 'nothing happened'", async () => {
  // A file under a required smudge filter that fails: git fetches, then cannot check it out.
  const root = tmpHome("hird-clone-lfs-");
  const work = path.join(root, "work");
  fs.mkdirSync(work);
  git(work, "init", "-q", "-b", "main");
  fs.writeFileSync(path.join(work, ".gitattributes"), "*.bin filter=broken\n");
  fs.writeFileSync(path.join(work, "data.bin"), "payload\n");
  git(work, "add", ".");
  git(work, "commit", "-q", "-m", "first");
  const bare = path.join(root, "lfs.git");
  git(root, "clone", "-q", "--bare", work, bare);
  const inner = fakeRunner(new FakeGh());
  const runner: CliRunner = (program, args, opts = {}) => inner(program, args, program === "git" && args.includes("clone")
    ? { ...opts, env: { ...opts.env, GIT_CONFIG_COUNT: "2", GIT_CONFIG_KEY_0: "filter.broken.smudge", GIT_CONFIG_VALUE_0: "false", GIT_CONFIG_KEY_1: "filter.broken.required", GIT_CONFIG_VALUE_1: "true" } }
    : opts);
  const daemon = await startDaemon(tmpHome(), { forge: { runner } });
  try {
    const c = await client(daemon);
    const parent = tmpHome("hird-clone-parent-");
    const dest = path.join(parent, "lfs");
    const params = { opId: opId(), url: bare, parent, folderName: "lfs", name: "lfs" };
    const check = (e: RpcFailure) => e.code === "internal_error" && e.message.includes(`${dest} was cloned`) && /delete it to clone again/.test(e.message);
    await assert.rejects(c.request("project/clone", params), check);
    assert.ok(fs.existsSync(path.join(dest, ".git")), "the folder git made is still there");
    // Recorded: the same operation answers the same, and clones nothing again.
    await assert.rejects(c.request("project/clone", params), check);
    const list: any = await c.request("project/list", {});
    assert.equal(list.projects.filter((p: any) => p.folder === dest).length, 0);
  } finally {
    await daemon.stop("test");
  }
});
