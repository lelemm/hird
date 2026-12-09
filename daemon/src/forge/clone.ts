// `project/clone`: clone a git repository on the target, signed in with the target's own forge
// CLI when the URL belongs to one, then make the clone a project.
//
// Sign-in, from the URL (HTTPS only — plain HTTP never gets a token, and an SSH URL uses the
// target's own SSH setup as it is). The URL is read once, strictly (`strictHttps`): the host the
// forge is told from, the host the header is scoped to, and the host git connects to are one
// and the same, and anything a parser could read two ways gets no token:
// - GitHub (github.com, or a GitHub Enterprise host the target's `gh` is signed in to): the
//   token `gh auth token --hostname <host>` prints, sent as HTTP Basic `x-access-token:<token>`
//   (checked against gh 2.106.0 and git 2.56.1 on 2026-12-09: accepted by github.com, and a
//   wrong token is refused, so git does use the header).
// - Azure DevOps (dev.azure.com, *.visualstudio.com): a Microsoft Entra token from the target's
//   own `az`, for the tenant that reaches the organisation (the same discovery as pull requests,
//   `azure.ts`), sent as `Authorization: Bearer`. NOT verified against an installed `az` (none on
//   the development machine); Microsoft documents bearer tokens for git over HTTPS.
// - Anything else, or no sign-in available: a plain `git clone`, with whatever credentials the
//   target's git already has.
//
// The token reaches git through `GIT_CONFIG_COUNT`/`GIT_CONFIG_KEY_n`/`GIT_CONFIG_VALUE_n` —
// the environment of this one command, readable only by the user — as `http.<scheme>://<host>/
// .extraHeader`, so it is sent to that host only (not to a submodule elsewhere), never appears
// on a command line, and is never written to the clone's `.git/config`. The remote keeps the
// URL exactly as given. When a signed-in clone is refused, a plain clone is tried once: the
// target's own git credentials may reach a repository the CLI's account cannot.

import * as fs from "node:fs";
import * as path from "node:path";
import { RpcError } from "../protocol/rpc.js";
import { NotActed } from "../session/ops.js";
import { AzureAdapter } from "./azure.js";
import { parseRemote } from "./detect.js";
import type { RemoteStore } from "./remotes.js";
import { ForgeError, type CliRunner, type HttpClient } from "./types.js";

/** A clone may take a long while on a big repository; beyond this it is stopped (git cleans up). */
export const CLONE_TIMEOUT_MS = 60 * 60_000;

export interface CloneDeps {
  cli: CliRunner;
  http: HttpClient;
  remotes: RemoteStore;
  /** The environment hirdd runs with (to append to a `GIT_CONFIG_COUNT` it already has). */
  env: NodeJS.ProcessEnv;
  /** Hosts the target's `gh` is signed in to (GitHub Enterprise). */
  githubHosts: () => Promise<string[]>;
  targetName: () => string;
  log: (line: string) => void;
  timeoutMs?: number;
}

/** The sign-in a clone used. */
export type CloneSignIn = "gh" | "az" | "git";

export interface Credential {
  via: "gh" | "az";
  /** `http.<scope>.extraHeader`: `https://host[:port]/`. */
  scope: string;
  header: string;
}

function notActed(code: string, message: string): NotActed {
  return new NotActed(new RpcError(code, message));
}

/** One path component a folder can be named: not empty, not `.`/`..`, no separator. */
export function validFolderName(name: string): boolean {
  return name.length > 0 && name === name.trim() && name !== "." && name !== ".." && !/[/\\\0]/.test(name);
}

/**
 * An HTTPS URL whose host cannot be read two ways, or null. A credential is only ever attached
 * to such a URL: `https://[user@]host/path`, nothing else. Query, fragment, port, password,
 * backslash, whitespace or anything git and a URL parser could disagree on means no token —
 * `https://github.com.evil.tld?@github.com/o/r` is the host `github.com.evil.tld` to git, not
 * GitHub. The forge is then told from `https://host/path` only, so the host it names is the one
 * git connects to and the one the header is scoped to.
 */
export function strictHttps(url: string): { host: string; scope: string; canonical: string } | null {
  const m = /^https:\/\/(?:[A-Za-z0-9._~-]+@)?([A-Za-z0-9.-]+)(\/[A-Za-z0-9._~%!$&'()*+,;=:@/-]*)$/.exec(url.trim());
  if (!m) return null;
  const host = m[1]!.toLowerCase();
  let parsed: URL;
  try {
    parsed = new URL(url.trim());
  } catch {
    return null;
  }
  if (parsed.hostname !== host || parsed.port || parsed.password || parsed.search || parsed.hash) return null;
  return { host, scope: `https://${host}/`, canonical: `https://${host}${m[2]!}` };
}

/** `https://host/` a credential for `url` would be scoped to, or null (see [`strictHttps`]). */
export function httpScope(url: string): string | null {
  return strictHttps(url)?.scope ?? null;
}

/** The forge that hosts `host` itself: GitHub's host, or Azure DevOps' (`dev.azure.com`, `*.visualstudio.com`). */
function sameHost(kind: "github" | "azureDevOps", parsedHost: string, host: string): boolean {
  if (kind === "github") return parsedHost.toLowerCase() === host;
  return host === "dev.azure.com" || /^[a-z0-9-]+\.visualstudio\.com$/.test(host);
}

/** The sign-in for `url`, or null for a plain clone. Never throws: a missing CLI is just no sign-in. */
export async function credentialFor(url: string, deps: CloneDeps): Promise<Credential | null> {
  const https = strictHttps(url);
  if (!https) return null;
  const { host, scope, canonical } = https;
  const parsed = parseRemote(canonical) ?? parseRemote(canonical, await deps.githubHosts().catch(() => []));
  if (!parsed || !sameHost(parsed.kind, parsed.host, host)) return null;
  if (parsed.kind === "github") {
    const r = await deps.cli("gh", ["auth", "token", "--hostname", host], { timeoutMs: 15_000 });
    const token = r.code === 0 ? r.stdout.trim() : "";
    if (!token) {
      deps.log(`clone: no gh sign-in for ${host}; cloning with git's own credentials`);
      return null;
    }
    return { via: "gh", scope, header: `Authorization: Basic ${Buffer.from(`x-access-token:${token}`).toString("base64")}` };
  }
  const azure = new AzureAdapter(deps.cli, deps.http, deps.remotes, { org: parsed.org, project: parsed.project, repo: parsed.repo, remote: canonical }, deps.targetName(), deps.log);
  try {
    return { via: "az", scope, header: `Authorization: Bearer ${await azure.gitToken()}` };
  } catch (e) {
    deps.log(`clone: no az token for ${parsed.org} (${e instanceof ForgeError ? e.message : String(e)}); cloning with git's own credentials`);
    return null;
  }
}

/** The environment that hands `credential` to git for one command. */
export function headerEnv(credential: Credential, env: NodeJS.ProcessEnv): NodeJS.ProcessEnv {
  const n = Number.parseInt(env.GIT_CONFIG_COUNT ?? "", 10);
  const i = Number.isFinite(n) && n > 0 ? n : 0;
  return {
    GIT_CONFIG_COUNT: String(i + 1),
    [`GIT_CONFIG_KEY_${i}`]: `http.${credential.scope}.extraHeader`,
    [`GIT_CONFIG_VALUE_${i}`]: credential.header,
  };
}

/** The line of git's output that says what went wrong. */
export function gitFailure(stderr: string): string {
  const lines = stderr.split("\n").map((l) => l.trim()).filter(Boolean);
  const fatal = lines.filter((l) => /^(fatal|error|remote):/i.test(l));
  return (fatal.length ? fatal : lines).slice(-2).join(" · ") || "git clone failed";
}

function refused(stderr: string): boolean {
  return /authentication failed|could not read username|repository not found|not found|403|401|terminal prompts disabled|access denied|permission/i.test(stderr);
}

function emptyOrMissing(dest: string): boolean {
  try {
    return fs.statSync(dest).isDirectory() && fs.readdirSync(dest).length === 0;
  } catch (e) {
    return (e as NodeJS.ErrnoException).code === "ENOENT";
  }
}

export interface CloneOutcome {
  folder: string;
  signIn: CloneSignIn;
}

/**
 * Checks the request, then clones `url` into `parent/folderName`. Anything that fails before the
 * clone exists is `NotActed` (git removes what it created when a clone fails); a failure that
 * leaves the folder behind is a recorded error naming it.
 */
export async function cloneRepository(req: { url: unknown; parent: string; folderName: unknown }, deps: CloneDeps): Promise<CloneOutcome> {
  const url = typeof req.url === "string" ? req.url.trim() : "";
  if (!url) throw notActed("invalid_params", "url is required");
  if (url.startsWith("-") || /[\s\0]/.test(url)) throw notActed("invalid_params", "that is not a repository URL");
  const folderName = typeof req.folderName === "string" ? req.folderName : "";
  if (!validFolderName(folderName)) throw notActed("invalid_params", "the folder name must be one folder, without / or \\");
  const parent = req.parent;
  if (!path.isAbsolute(parent)) throw notActed("invalid_params", "the parent folder must be an absolute path on this target");
  if (!fs.statSync(parent, { throwIfNoEntry: false })?.isDirectory()) throw notActed("invalid_params", `${parent} is not a folder on this target`);
  const dest = path.join(parent, folderName);
  if (!emptyOrMissing(dest)) throw notActed("invalid_params", `${dest} already exists and is not empty`);

  const credential = await credentialFor(url, deps);
  const clone = (env?: NodeJS.ProcessEnv) =>
    deps.cli("git", ["-c", "core.quotepath=off", "clone", "--", url, dest], {
      timeoutMs: deps.timeoutMs ?? CLONE_TIMEOUT_MS,
      maxBytes: 1024 * 1024,
      env: { GCM_INTERACTIVE: "never", ...env },
    });
  const where = deps.targetName();
  let r = await clone(credential ? headerEnv(credential, deps.env) : undefined);
  let signIn: CloneSignIn = credential?.via ?? "git";
  if (r.code !== 0 && r.failure !== "timeout" && credential && refused(r.stderr) && emptyOrMissing(dest)) {
    deps.log(`clone: ${url} was refused with the ${credential.via} sign-in; trying git's own credentials`);
    r = await clone();
    signIn = "git";
  }
  if (r.failure === "ENOENT") throw notActed("capability_missing", `git is not installed on ${where}`);
  if (r.code !== 0 && !emptyOrMissing(dest)) {
    // Git fetched but did not finish (a checkout that failed — a required LFS or smudge filter
    // — or a clone stopped half-way): the folder stays. That is not "nothing happened", so the
    // outcome is recorded, and the user is told where it is and how to go on.
    const why = r.failure === "timeout" ? "it was stopped after taking too long" : gitFailure(r.stderr);
    throw new RpcError(
      "internal_error",
      `${dest} was cloned on ${where}, but git could not finish: ${why}. The folder is left as it is: finish it there (for example install Git LFS, then run \`git checkout\`) and add it with Create project › A folder on the machine, or delete it to clone again.`,
      { folder: dest },
    );
  }
  if (r.failure === "timeout") throw notActed("internal_error", `The clone took longer than ${Math.round((deps.timeoutMs ?? CLONE_TIMEOUT_MS) / 60_000)} minutes and was stopped.`);
  if (r.code !== 0) {
    const via = credential ? ` (tried ${credential.via === "gh" ? "gh's sign-in" : "an az token"} and git's own credentials)` : "";
    throw notActed("internal_error", `Could not clone ${url} on ${where}${via}: ${gitFailure(r.stderr)}`);
  }
  deps.log(`clone: ${url} → ${dest} (${signIn})`);
  return { folder: dest, signIn };
}
