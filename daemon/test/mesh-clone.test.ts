// Cloning a project for a worker of another machine, the destination's side
// (docs/decisions/cross-machine-projects.md, `forge/mesh-clone.ts`): what is there, each way
// of getting the repository in order — the target's gh sign-in, its own git credentials, a
// bundle from the caller's machine — and an existing checkout registered without cloning; one
// clone per operation id; chunks in order; cancel; and what a restart in the middle leaves.
// Local bare repositories stand in for the forge; the identity is read from `origin` as is.

import { test } from "node:test";
import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as path from "node:path";
import { execFileSync } from "node:child_process";
import { MeshClones, CLONE_CHUNK_MAX, cloneProtocol, safeRelative, type MeshCloneDeps } from "../src/forge/mesh-clone.js";
import { RemoteStore } from "../src/forge/remotes.js";
import type { CliRunner } from "../src/forge/types.js";
import type { ProjectIconRepoIdentity } from "../src/protocol/generated/types.js";
import { FakeGh, fakeRunner } from "./forge-fake.js";
import { tmpHome, until } from "./helpers.js";

const URL_SSH = "git@github.com:acme/app.git";
const URL_HTTPS = "https://github.com/acme/app.git";
const IDENTITY = { state: "known", origin: "github.com/acme/app", relativeFolder: "." } as const;

function git(cwd: string, ...args: string[]): string {
  return execFileSync("git", ["-C", cwd, "-c", "user.name=t", "-c", "user.email=t@example.invalid", ...args], { stdio: "pipe", encoding: "utf8" });
}

/** A source checkout with one commit, a bare copy of it, and a bundle of it. */
function source(home: string): { work: string; bare: string; bundle: string } {
  const work = path.join(home, "src", "app");
  fs.mkdirSync(work, { recursive: true });
  git(work, "init", "-q", "-b", "main");
  fs.writeFileSync(path.join(work, "README.md"), "hello\n");
  git(work, "add", ".");
  git(work, "commit", "-q", "-m", "first");
  const bare = path.join(home, "bare", "app.git");
  execFileSync("git", ["clone", "-q", "--bare", work, bare]);
  const bundle = path.join(home, "app.bundle");
  git(work, "bundle", "create", bundle, "--all");
  return { work, bare, bundle };
}

/** The identity as a test reads it: `origin` as written, github.com forms folded together. */
function identityOf(folder: string): Promise<ProjectIconRepoIdentity> {
  try {
    const url = git(folder, "remote", "get-url", "origin").trim();
    const m = /github\.com[:/](.+?)(\.git)?$/.exec(url);
    return Promise.resolve(m ? { state: "known", origin: `github.com/${m[1]}`, relativeFolder: "." } : { state: "absent" });
  } catch {
    return Promise.resolve({ state: "absent" });
  }
}

interface Harness {
  clones: MeshClones;
  registered: Array<{ folder: string; name: string }>;
  pf: { folder: string | null };
  deps: MeshCloneDeps;
}

function harness(home: string, cli: CliRunner, gh = new FakeGh(), projectsFolder: string | null = path.join(home, "projects")): Harness {
  if (projectsFolder) fs.mkdirSync(projectsFolder, { recursive: true });
  const registered: Array<{ folder: string; name: string }> = [];
  const pf = { folder: projectsFolder };
  const deps: MeshCloneDeps = {
    cli,
    http: async () => ({ status: 500, text: "", contentType: "" }),
    remotes: new RemoteStore(home),
    env: {},
    githubHosts: async () => gh.hosts,
    targetName: () => "gpu",
    log: () => {},
    home,
    projectsFolder: {
      get: () => pf.folder,
      set: (f) => {
        if (!fs.existsSync(f)) throw new Error(`${f} does not exist`);
        pf.folder = f;
        return f;
      },
    },
    registered: (identity) => registered.find(() => identity.origin === IDENTITY.origin)?.folder ?? null,
    identityOf,
    register: async (folder, name) => { registered.push({ folder, name }); },
  };
  return { clones: new MeshClones(deps), registered, pf, deps };
}

/** `git clone` of `url` goes to `bare` instead (a forge that is really a local folder). */
function forgeIs(url: string, bare: string, gh: FakeGh, seen: Array<{ url: string; env: NodeJS.ProcessEnv | undefined }>): CliRunner {
  const real = fakeRunner(gh, undefined, { ...process.env, GIT_ALLOW_PROTOCOL: "file" });
  return async (program, args, opts = {}) => {
    if (program === "git" && args.includes("clone")) {
      const at = args.indexOf("--");
      seen.push({ url: args[at + 1]!, env: opts.env });
      if (args[at + 1] === url) {
        // As a real clone of `url` would: origin is `url`. (The local bare repository stands in
        // for the remote, so the transport restriction for `url` is left out here.)
        const head = args.slice(0, at + 1).filter((a, i, all) => !a.startsWith("protocol.") && !(a === "-c" && all[i + 1]?.startsWith("protocol.")));
        const r = await real(program, [...head, bare, ...args.slice(at + 2)], opts);
        if (r.code === 0) git(args.at(-1)!, "remote", "set-url", "origin", url);
        return r;
      }
    }
    return real(program, args, opts);
  };
}

test("cloneCheck: the projects folder, a registration, and what the folder holds", async () => {
  const home = tmpHome("hird-mclone-");
  const none = harness(home, fakeRunner(new FakeGh()), new FakeGh(), null);
  assert.deepEqual(await none.clones.check({ identity: IDENTITY, folderName: "app" }), { existing: "none" });
  const h = harness(home, fakeRunner(new FakeGh()));
  const pf = h.pf.folder!;
  assert.deepEqual(await h.clones.check({ identity: IDENTITY, folderName: "app" }), { projectsFolder: pf, path: path.join(pf, "app"), existing: "none" });
  // The same repository already there.
  fs.mkdirSync(path.join(pf, "app"));
  git(path.join(pf, "app"), "init", "-q");
  git(path.join(pf, "app"), "remote", "add", "origin", URL_HTTPS);
  assert.equal((await h.clones.check({ identity: IDENTITY, folderName: "app" })).existing, "same");
  // Something else.
  fs.mkdirSync(path.join(pf, "other"));
  fs.writeFileSync(path.join(pf, "other", "notes.txt"), "x");
  assert.equal((await h.clones.check({ identity: IDENTITY, folderName: "other" })).existing, "different");
  await assert.rejects(h.clones.check({ identity: { state: "absent" }, folderName: "app" }), /known repository identity/);
  await assert.rejects(h.clones.check({ identity: IDENTITY, folderName: "../x" }), /one folder/);
  fs.rmSync(home, { recursive: true, force: true });
});

test("first the target's gh sign-in: an SSH origin is cloned over HTTPS with gh's token, then origin is set back", async () => {
  const home = tmpHome("hird-mclone-");
  const { bare } = source(home);
  const gh = new FakeGh();
  const seen: Array<{ url: string; env: NodeJS.ProcessEnv | undefined }> = [];
  const h = harness(home, forgeIs(URL_HTTPS, bare, gh, seen), gh);
  const r = await h.clones.start("tg_self/t1", { opId: "op-gh", identity: IDENTITY, url: URL_SSH, name: "App", folderName: "app" });
  assert.equal(r.state, "running");
  await h.clones.settled.get("op-gh");
  const op = h.clones.op("op-gh")!;
  assert.equal(op.state, "done", op.error);
  assert.equal(op.via, "gh");
  assert.equal(seen[0]!.url, URL_HTTPS, "over HTTPS");
  assert.match(String(seen[0]!.env?.GIT_CONFIG_VALUE_0), /^Authorization: Basic /, "with gh's token, in the environment only");
  assert.equal(seen[0]!.env?.GIT_TERMINAL_PROMPT, "0");
  const dest = path.join(h.pf.folder!, "app");
  assert.equal(git(dest, "remote", "get-url", "origin").trim(), URL_SSH, "origin is the caller's URL again");
  assert.doesNotMatch(fs.readFileSync(path.join(dest, ".git", "config"), "utf8"), /extraHeader|Authorization/i, "no token written");
  assert.deepEqual(h.registered, [{ folder: dest, name: "App" }]);
  // The same operation id never clones twice.
  assert.equal((await h.clones.start("tg_self/t1", { opId: "op-gh", identity: IDENTITY, url: URL_SSH, name: "App", folderName: "app" })).state, "done");
  assert.equal(seen.length, 1);
  fs.rmSync(home, { recursive: true, force: true });
});

test("then the target's own git credentials, never interactive, when gh is not signed in", async () => {
  const home = tmpHome("hird-mclone-");
  const { bare } = source(home);
  const gh = new FakeGh();
  gh.loggedIn = false;
  const seen: Array<{ url: string; env: NodeJS.ProcessEnv | undefined }> = [];
  const h = harness(home, forgeIs(URL_SSH, bare, gh, seen), gh);
  await h.clones.start("tg_self/t1", { opId: "op-git", identity: IDENTITY, url: URL_SSH, name: "App", folderName: "app" });
  await h.clones.settled.get("op-git");
  const op = h.clones.op("op-git")!;
  assert.equal(op.state, "done", op.error);
  assert.equal(op.via, "git");
  assert.deepEqual(seen.map((s) => s.url), [URL_SSH]);
  assert.equal(seen[0]!.env?.GIT_TERMINAL_PROMPT, "0");
  assert.match(String(seen[0]!.env?.GIT_SSH_COMMAND), /BatchMode=yes/);
  assert.equal(seen[0]!.env?.GIT_CONFIG_COUNT, undefined, "no token");
  fs.rmSync(home, { recursive: true, force: true });
});

test("without access to origin, the bundle from the caller's machine: in order, once, then origin points back", async () => {
  const home = tmpHome("hird-mclone-");
  const { bundle, work } = source(home);
  const gh = new FakeGh();
  // gh is signed in, but neither its HTTPS clone nor this machine's git reaches the repository.
  const h = harness(home, fakeRunner(gh, undefined, { ...process.env, GIT_ALLOW_PROTOCOL: "file" }), gh);
  await h.clones.start("tg_self/t1", { opId: "op-b", identity: IDENTITY, url: URL_SSH, name: "App", folderName: "app" });
  await h.clones.settled.get("op-b");
  let s = h.clones.status({ opId: "op-b" });
  assert.equal(s.state, "needsBundle");
  assert.match(s.error!, /gpu could not reach git@github\.com:acme\/app\.git \(gh's sign-in: .*; this machine's git credentials: .*\)/);
  assert.equal(fs.readdirSync(h.pf.folder!).length, 0, "nothing left by the failed clones");

  const bytes = fs.readFileSync(bundle);
  const total = bytes.length;
  const chunk = (offset: number, n = CLONE_CHUNK_MAX) => h.clones.chunk({ opId: "op-b", offset, total, data: bytes.subarray(offset, Math.min(total, offset + n)).toString("base64") });
  // A chunk beyond what was received is not taken; the answer says where to go on from.
  const half = Math.ceil(total / 2);
  assert.equal((await chunk(half)).received, 0);
  assert.equal((await chunk(0, half)).received, half);
  // The same chunk again is acknowledged without being written twice.
  assert.equal((await chunk(0, half)).received, half);
  await assert.rejects(h.clones.chunk({ opId: "op-b", offset: half, total: total + 1, data: "AA==" }), /size changed/);
  s = await chunk(half);
  assert.equal(s.state, "running");
  await h.clones.settled.get("op-b");
  const op = h.clones.op("op-b")!;
  assert.equal(op.state, "done", op.error);
  assert.equal(op.via, "bundle");
  const dest = path.join(h.pf.folder!, "app");
  assert.equal(git(dest, "remote", "get-url", "origin").trim(), URL_SSH);
  assert.equal(git(dest, "rev-parse", "HEAD").trim(), git(work, "rev-parse", "HEAD").trim(), "the caller's commits");
  assert.equal(fs.readdirSync(path.join(home, "mesh-clones")).length, 0, "the bundle is removed");
  fs.rmSync(home, { recursive: true, force: true });
});

test("a folder that is already the repository is registered without cloning; another is refused", async () => {
  const home = tmpHome("hird-mclone-");
  const calls: string[][] = [];
  const cli: CliRunner = async (program, args, opts) => { calls.push([program, ...args]); return fakeRunner(new FakeGh())(program, args, opts); };
  const h = harness(home, cli);
  const dest = path.join(h.pf.folder!, "app");
  fs.mkdirSync(dest);
  git(dest, "init", "-q");
  git(dest, "remote", "add", "origin", URL_HTTPS);
  await h.clones.start("tg_self/t1", { opId: "op-same", identity: IDENTITY, url: URL_SSH, name: "App", folderName: "app" });
  await h.clones.settled.get("op-same");
  assert.equal(h.clones.op("op-same")!.state, "done");
  assert.equal(h.clones.op("op-same")!.via, "registered");
  assert.ok(!calls.some((c) => c.includes("clone")), "no clone");

  const other = path.join(h.pf.folder!, "other");
  fs.mkdirSync(other);
  fs.writeFileSync(path.join(other, "x"), "x");
  await h.clones.start("tg_self/t1", { opId: "op-other", identity: IDENTITY, url: URL_SSH, name: "App", folderName: "other" });
  await h.clones.settled.get("op-other");
  assert.equal(h.clones.op("op-other")!.state, "failed");
  assert.match(h.clones.op("op-other")!.error!, /already exists on gpu and is not this repository/);
  assert.ok(fs.existsSync(path.join(other, "x")), "left untouched");
  fs.rmSync(home, { recursive: true, force: true });
});

test("the projects folder chosen in the prompt is saved first; without one the clone is refused", async () => {
  const home = tmpHome("hird-mclone-");
  const h = harness(home, fakeRunner(new FakeGh()), new FakeGh(), null);
  await assert.rejects(h.clones.start("tg_self/t1", { opId: "op-nf", identity: IDENTITY, url: URL_SSH, name: "App", folderName: "app" }), /gpu has no projects folder/);
  const chosen = path.join(home, "code");
  fs.mkdirSync(chosen);
  const r = await h.clones.start("tg_self/t1", { opId: "op-pf", identity: IDENTITY, url: URL_SSH, name: "App", folderName: "app", projectsFolder: chosen });
  assert.equal(h.pf.folder, chosen);
  assert.equal(r.opId, "op-pf");
  await h.clones.settled.get("op-pf");
  fs.rmSync(home, { recursive: true, force: true });
});

test("cancel stops the clone and removes only its own staging; a restart in the middle is never run again", async () => {
  const home = tmpHome("hird-mclone-");
  const gh = new FakeGh();
  gh.loggedIn = false;
  // A clone that hangs until it is stopped.
  let into = "";
  const slow: CliRunner = async (program, args, opts = {}) => {
    if (program === "git" && args.includes("clone")) {
      into = args.at(-1)!;
      fs.mkdirSync(path.join(into, ".git"), { recursive: true });
      await until(() => (opts.signal?.aborted ? true : null), "the cancel", 10_000);
      return { code: null, stdout: "", stderr: "", failure: "aborted" };
    }
    return fakeRunner(gh)(program, args, opts);
  };
  const h = harness(home, slow, gh);
  await h.clones.start("tg_self/t1", { opId: "op-c", identity: IDENTITY, url: URL_SSH, name: "App", folderName: "app" });
  const dest = path.join(h.pf.folder!, "app");
  await until(() => (into && fs.existsSync(path.join(into, ".git")) ? true : null), "the clone to begin");
  assert.notEqual(into, dest, "git clones into the clone's own staging folder, not into the destination");
  assert.equal(path.dirname(into), h.pf.folder);
  // Meanwhile the user (or another clone) fills the destination.
  fs.mkdirSync(dest);
  fs.writeFileSync(path.join(dest, "mine.txt"), "keep me");
  assert.equal(h.clones.status({ opId: "op-c", cancel: true }).state, "cancelled");
  await h.clones.settled.get("op-c");
  await until(() => (!fs.existsSync(into) ? true : null), "the staging folder removed");
  assert.equal(fs.readFileSync(path.join(dest, "mine.txt"), "utf8"), "keep me", "the destination is never touched");
  assert.equal(h.registered.length, 0);

  // hirdd stopped while a clone ran: reported, never run again; only staging is removed.
  const file = path.join(home, "mesh-clones.json");
  const saved = JSON.parse(fs.readFileSync(file, "utf8"));
  saved.ops["op-r"] = { ...saved.ops["op-c"], opId: "op-r", state: "running", step: "Cloning…", error: undefined };
  saved.ops["op-r2"] = { ...saved.ops["op-c"], opId: "op-r2", state: "running", step: "Adding it as a project…", moved: true, error: undefined, dest: path.join(h.pf.folder!, "half") };
  const leftover = path.join(h.pf.folder!, ".app.hird-clone-op-r");
  fs.mkdirSync(path.join(leftover, ".git"), { recursive: true });
  fs.mkdirSync(path.join(h.pf.folder!, "half", ".git"), { recursive: true });
  fs.writeFileSync(file, JSON.stringify(saved));
  const again = harness(home, slow, gh);
  assert.equal(again.clones.op("op-r")!.state, "failed");
  assert.match(again.clones.op("op-r")!.error!, /stopped before the clone finished; nothing was left behind/);
  assert.ok(!fs.existsSync(leftover), "its unfinished staging is removed");
  assert.equal(fs.readFileSync(path.join(dest, "mine.txt"), "utf8"), "keep me");
  assert.equal(again.clones.op("op-r2")!.state, "uncertain");
  assert.match(again.clones.op("op-r2")!.error!, /stopped while adding .*half as a project/);
  assert.ok(fs.existsSync(path.join(h.pf.folder!, "half")), "a moved clone is left for the user");
  fs.rmSync(home, { recursive: true, force: true });
});

test("two clones into one folder: the first is placed, the second registers it or leaves it alone, and its cancel never deletes it", async () => {
  const home = tmpHome("hird-mclone-");
  const { bundle } = source(home);
  const gh = new FakeGh();
  gh.loggedIn = false;
  const h = harness(home, fakeRunner(gh, undefined, { ...process.env, GIT_ALLOW_PROTOCOL: "file" }), gh);
  const start = (opId: string) => h.clones.start("tg_self/t1", { opId, identity: IDENTITY, url: URL_SSH, name: "App", folderName: "app" });
  for (const id of ["op-a", "op-b", "op-c"]) {
    await start(id);
    await h.clones.settled.get(id);
    assert.equal(h.clones.op(id)!.state, "needsBundle");
  }
  const bytes = fs.readFileSync(bundle);
  const send = async (opId: string) => {
    for (let offset = 0; offset < bytes.length; offset += CLONE_CHUNK_MAX) {
      await h.clones.chunk({ opId, offset, total: bytes.length, data: bytes.subarray(offset, offset + CLONE_CHUNK_MAX).toString("base64") });
    }
    await h.clones.settled.get(opId);
  };
  await send("op-a");
  const dest = path.join(h.pf.folder!, "app");
  assert.equal(h.clones.op("op-a")!.state, "done");
  assert.equal(h.clones.op("op-a")!.folder, dest);
  const head = git(dest, "rev-parse", "HEAD").trim();

  // B, still waiting for its bundle, is cancelled: A's clone and project stay.
  assert.equal(h.clones.status({ opId: "op-b", cancel: true }).state, "cancelled");
  await h.clones.settled.get("op-b");
  assert.equal(git(dest, "rev-parse", "HEAD").trim(), head, "the first clone is untouched");

  // C's bundle arrives after A placed its clone: it registers what is there, once.
  await send("op-c");
  assert.equal(h.clones.op("op-c")!.state, "done");
  assert.equal(h.clones.op("op-c")!.via, "registered");
  assert.equal(h.registered.length, 1, "registered once");
  assert.deepEqual(fs.readdirSync(h.pf.folder!).sort(), ["app"], "no staging folder left");
  fs.rmSync(home, { recursive: true, force: true });
});

test("a destination filled with something else while a clone ran is left alone; the clone fails and is removed", async () => {
  const home = tmpHome("hird-mclone-");
  const { bundle } = source(home);
  const gh = new FakeGh();
  gh.loggedIn = false;
  const h = harness(home, fakeRunner(gh, undefined, { ...process.env, GIT_ALLOW_PROTOCOL: "file" }), gh);
  await h.clones.start("tg_self/t1", { opId: "op-f", identity: IDENTITY, url: URL_SSH, name: "App", folderName: "app" });
  await h.clones.settled.get("op-f");
  const dest = path.join(h.pf.folder!, "app");
  fs.mkdirSync(dest);
  fs.writeFileSync(path.join(dest, "mine.txt"), "keep me");
  const bytes = fs.readFileSync(bundle);
  for (let offset = 0; offset < bytes.length; offset += CLONE_CHUNK_MAX) {
    await h.clones.chunk({ opId: "op-f", offset, total: bytes.length, data: bytes.subarray(offset, offset + CLONE_CHUNK_MAX).toString("base64") });
  }
  await h.clones.settled.get("op-f");
  assert.equal(h.clones.op("op-f")!.state, "failed");
  assert.match(h.clones.op("op-f")!.error!, /was filled on gpu while this clone ran/);
  assert.deepEqual(fs.readdirSync(dest), ["mine.txt"]);
  assert.deepEqual(fs.readdirSync(h.pf.folder!), ["app"], "its staging is removed");
  assert.equal(h.registered.length, 0);
  fs.rmSync(home, { recursive: true, force: true });
});

test("only the repository the identity names: no local path, no other host, no other transport, nothing outside the clone", async () => {
  const home = tmpHome("hird-mclone-");
  const { bare } = source(home);
  const h = harness(home, fakeRunner(new FakeGh()));
  for (const url of [`file://${bare}`, bare, "http://10.0.0.5/acme/app.git", "ssh://attacker.example/acme/app.git", "https://github.com/acme/other.git"]) {
    await assert.rejects(h.clones.start("tg_self/t1", { opId: `op-${url}`, identity: IDENTITY, url, name: "App", folderName: "app" }), /not the project's repository/, url);
  }
  // A relative folder that would leave the clone is no identity at all.
  for (const relativeFolder of ["../..", "a/../../b", "/etc", "a\\b", ""]) {
    await assert.rejects(h.clones.start("tg_self/t1", { opId: `op-rel-${relativeFolder}`, identity: { ...IDENTITY, relativeFolder }, url: URL_HTTPS, name: "App", folderName: "app" }), /known repository identity/, relativeFolder);
    await assert.rejects(h.clones.check({ identity: { ...IDENTITY, relativeFolder }, folderName: "app" }), /known repository identity/);
  }
  assert.ok(safeRelative(".") && safeRelative("services/api"));
  assert.equal(fs.readdirSync(h.pf.folder!).length, 0, "nothing was cloned");

  // git itself is held to the URL's transport: a local repository is refused even if asked for.
  assert.deepEqual(cloneProtocol(URL_SSH), ["-c", "protocol.allow=never", "-c", "protocol.ssh.allow=always"]);
  assert.deepEqual(cloneProtocol(URL_HTTPS), ["-c", "protocol.allow=never", "-c", "protocol.https.allow=always"]);
  assert.deepEqual(cloneProtocol(`file://${bare}`), ["-c", "protocol.allow=never"]);
  assert.deepEqual(cloneProtocol(bare), ["-c", "protocol.allow=never"]);
  const refused = (() => {
    try {
      execFileSync("git", [...cloneProtocol(URL_HTTPS), "clone", "-q", "--", bare, path.join(home, "out")], { stdio: "pipe", env: { ...process.env, GIT_ALLOW_PROTOCOL: "" } });
      return null;
    } catch (e) {
      return String((e as { stderr?: Buffer }).stderr ?? e);
    }
  })();
  assert.match(String(refused), /transport 'file' not allowed/);
  fs.rmSync(home, { recursive: true, force: true });
});

test("a cancel before the clone is placed is final; once it is placed, the cancel is not taken and it finishes", async () => {
  const home = tmpHome("hird-mclone-");
  const { bare } = source(home);
  const gh = new FakeGh();
  const seen: Array<{ url: string; env: NodeJS.ProcessEnv | undefined }> = [];
  const inner = forgeIs(URL_HTTPS, bare, gh, seen);
  // Pointing origin back (after gh's HTTPS clone) waits until the test lets it go.
  let release!: () => void;
  let gate = new Promise<void>((r) => { release = r; });
  let setting = false;
  const cli: CliRunner = async (program, args, opts) => {
    if (args.includes("set-url")) { setting = true; await gate; }
    return inner(program, args, opts);
  };
  const h = harness(home, cli, gh);
  await h.clones.start("tg_self/t1", { opId: "op-race", identity: IDENTITY, url: URL_SSH, name: "App", folderName: "app" });
  await until(() => (setting ? true : null), "the clone to be finishing");
  assert.equal(h.clones.status({ opId: "op-race", cancel: true }).state, "cancelled");
  release();
  await h.clones.settled.get("op-race");
  const dest = path.join(h.pf.folder!, "app");
  await until(() => (fs.readdirSync(h.pf.folder!).length === 0 ? true : null), "the staging removed");
  assert.equal(h.clones.op("op-race")!.state, "cancelled", "never done after a cancel");
  assert.ok(!fs.existsSync(dest));
  assert.deepEqual(h.registered, [], "nothing registered");

  // Placed and being added: the cancel is not taken; the clone finishes and says so.
  setting = false;
  gate = Promise.resolve();
  let reading!: () => void;
  const read = new Promise<void>((r) => { reading = r; });
  let releaseRead!: () => void;
  const held = new Promise<void>((r) => { releaseRead = r; });
  h.deps.identityOf = async (folder) => { reading(); await held; return identityOf(folder); };
  await h.clones.start("tg_self/t1", { opId: "op-late", identity: IDENTITY, url: URL_SSH, name: "App", folderName: "app" });
  await read;
  assert.equal(h.clones.status({ opId: "op-late", cancel: true }).state, "running", "too late to cancel");
  releaseRead();
  await h.clones.settled.get("op-late");
  assert.equal(h.clones.op("op-late")!.state, "done");
  assert.deepEqual(h.registered, [{ folder: dest, name: "App" }]);
  fs.rmSync(home, { recursive: true, force: true });
});

/** A destination that cannot reach origin, waiting for a bundle; and sending it the bundle. */
function bundled(home: string, rename?: (from: string, to: string) => void) {
  const { bundle } = source(home);
  const gh = new FakeGh();
  gh.loggedIn = false;
  const h = harness(home, fakeRunner(gh, undefined, { ...process.env, GIT_ALLOW_PROTOCOL: "file" }), gh);
  if (rename) h.deps.rename = rename;
  const bytes = fs.readFileSync(bundle);
  const start = async (opId: string, folderName = "app") => {
    await h.clones.start("tg_self/t1", { opId, identity: IDENTITY, url: URL_SSH, name: "App", folderName });
    await h.clones.settled.get(opId);
  };
  const send = async (opId: string) => {
    for (let offset = 0; offset < bytes.length; offset += CLONE_CHUNK_MAX) {
      await h.clones.chunk({ opId, offset, total: bytes.length, data: bytes.subarray(offset, offset + CLONE_CHUNK_MAX).toString("base64") });
    }
    await h.clones.settled.get(opId);
  };
  return { h, start, send };
}

test("a move refused by something holding a file is tried again; one that keeps failing keeps the clone and says so", async () => {
  const home = tmpHome("hird-mclone-");
  const busy = (n: number) => {
    let left = n;
    return (from: string, to: string) => {
      if (left-- > 0) throw Object.assign(new Error("EPERM: operation not permitted, rename"), { code: "EPERM" });
      fs.renameSync(from, to);
    };
  };
  // Refused twice, then it goes.
  const once = bundled(path.join(home, "a"), busy(2));
  await once.start("op-retry");
  await once.send("op-retry");
  assert.equal(once.h.clones.op("op-retry")!.state, "done", once.h.clones.op("op-retry")!.error);

  // Always refused, the destination an empty folder the user made: the clone is kept, the
  // empty folder is put back, and the real reason is told — not "filled".
  const always = bundled(path.join(home, "b"), busy(99));
  await always.start("op-stuck");
  const dest = path.join(always.h.pf.folder!, "app");
  fs.mkdirSync(dest);
  await always.send("op-stuck");
  const op = always.h.clones.op("op-stuck")!;
  assert.equal(op.state, "uncertain");
  assert.match(op.error!, /could not be moved to .*app \(EPERM/);
  assert.doesNotMatch(op.error!, /filled/);
  const staging = path.join(always.h.pf.folder!, ".app.hird-clone-op-stuck");
  assert.ok(fs.existsSync(path.join(staging, "README.md")), "the finished clone is kept");
  assert.deepEqual(fs.readdirSync(dest), [], "the empty folder is back");
  assert.equal(always.h.registered.length, 0);
  // The user was told to move it: the next clone into this projects folder never sweeps it,
  // also after hirdd restarts.
  await always.start("op-next", "other");
  assert.ok(fs.existsSync(path.join(staging, "README.md")), "a kept clone is not swept");
  const again = harness(path.join(home, "b"), fakeRunner(new FakeGh()));
  assert.equal(again.clones.op("op-stuck")!.state, "uncertain");
  await again.clones.start("tg_self/t1", { opId: "op-later", identity: IDENTITY, url: URL_SSH, name: "App", folderName: "later" });
  await again.clones.settled.get("op-later");
  assert.ok(fs.existsSync(path.join(staging, "README.md")), "nor after a restart");
  // Weeks later (past the time finished clones are remembered): still kept while it is there.
  const file = path.join(home, "b", "mesh-clones.json");
  const saved = JSON.parse(fs.readFileSync(file, "utf8"));
  saved.ops["op-stuck"].updatedAt = new Date(Date.now() - 60 * 24 * 3600 * 1000).toISOString();
  fs.writeFileSync(file, JSON.stringify(saved));
  const later = harness(path.join(home, "b"), fakeRunner(new FakeGh()));
  assert.equal(later.clones.op("op-stuck")?.state, "uncertain", "a kept clone is not forgotten");
  await later.clones.start("tg_self/t1", { opId: "op-weeks", identity: IDENTITY, url: URL_SSH, name: "App", folderName: "weeks" });
  await later.clones.settled.get("op-weeks");
  assert.ok(fs.existsSync(path.join(staging, "README.md")), "nor swept weeks later");
  // Once the user moved it away, the old op is forgotten.
  fs.rmSync(staging, { recursive: true, force: true });
  const gone = harness(path.join(home, "b"), fakeRunner(new FakeGh()));
  assert.equal(gone.clones.op("op-stuck"), undefined);
  fs.rmSync(home, { recursive: true, force: true });
});

test("hirdd stopped between moving the clone into place and recording it: uncertain, never 'nothing was left'", async () => {
  const home = tmpHome("hird-mclone-");
  const { h, start } = bundled(home);
  await start("op-m");
  const file = path.join(home, "mesh-clones.json");
  const saved = JSON.parse(fs.readFileSync(file, "utf8"));
  // The move happened (the clone is in dest, the staging is gone), `moved` was not saved.
  saved.ops["op-m"] = { ...saved.ops["op-m"], state: "running", step: "Moving it into place…" };
  fs.mkdirSync(path.join(h.pf.folder!, "app", ".git"), { recursive: true });
  fs.writeFileSync(file, JSON.stringify(saved));
  const again = harness(home, fakeRunner(new FakeGh()));
  assert.equal(again.clones.op("op-m")!.state, "uncertain");
  assert.match(again.clones.op("op-m")!.error!, /stopped while moving the clone into .*app\. It may be there/);
  assert.ok(fs.existsSync(path.join(h.pf.folder!, "app", ".git")), "left for the user");
  fs.rmSync(home, { recursive: true, force: true });
});

test("a second clone of the project placed in another folder is not dropped silently", async () => {
  const home = tmpHome("hird-mclone-");
  const { h, start, send } = bundled(home);
  await start("op-1", "app");
  await start("op-2", "app-b");
  await send("op-1");
  await send("op-2");
  const first = path.join(h.pf.folder!, "app");
  const second = path.join(h.pf.folder!, "app-b");
  const op = h.clones.op("op-2")!;
  assert.equal(op.state, "done");
  assert.equal(op.folder, first, "the worker starts in the registered checkout");
  assert.match(op.error!, new RegExp(`The second clone was left in .*app-b: delete it, or add it as a project`));
  assert.ok(fs.existsSync(path.join(second, "README.md")));
  assert.deepEqual(h.registered, [{ folder: first, name: "App" }]);
  fs.rmSync(home, { recursive: true, force: true });
});

test("staging folders no clone owns any more are removed when a clone starts there", async () => {
  const home = tmpHome("hird-mclone-");
  const { h, start } = bundled(home);
  const orphan = path.join(h.pf.folder!, ".app.hird-clone-op-gone");
  fs.mkdirSync(path.join(orphan, ".git"), { recursive: true });
  fs.mkdirSync(path.join(h.pf.folder!, ".config"));
  await start("op-new");
  assert.ok(!fs.existsSync(orphan), "an orphaned staging folder is removed");
  assert.ok(fs.existsSync(path.join(h.pf.folder!, ".config")), "anything else is left alone");
  fs.rmSync(home, { recursive: true, force: true });
});
