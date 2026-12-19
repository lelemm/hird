// `sshKey/remove` (docs/03-protocol.md#tailnet-enrolment): once a target switched to Tailscale
// answers there, the hub asks its `hirdd` to remove the SSH key HIRD installed for this user,
// over that one connection, instead of opening an SSH session beside it (invariant 1).
//
// It removes a key only when HIRD's own record of installing it (`<HIRD home>/ssh/<id>`, written
// by the SSH setup when HIRD added the line) holds the same key, so it never touches a key HIRD
// did not install. It removes every line of `~/.ssh/authorized_keys` holding exactly that key,
// as the SSH setup's revoke does, and never rewrites, reorders or removes any other line.

import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import type { SshKeyRemoveResult } from "../protocol/generated/types.js";
import { RpcError } from "../protocol/rpc.js";

export interface SshKeyDeps {
  /** HIRD's home on this machine (`~/.hird`), where the SSH setup records the key it installed. */
  hirdHome: string;
  /** The user's `authorized_keys`. */
  authorizedKeys: string;
}

export function defaultSshKeyDeps(hirdHome: string): SshKeyDeps {
  return { hirdHome, authorizedKeys: path.join(os.homedir(), ".ssh", "authorized_keys") };
}

const ID = /^[A-Za-z0-9._-]+$/;
const KEY = /^[A-Za-z0-9+/]+={0,3}$/;

/** Whether one `authorized_keys` line holds exactly this key as one of its fields. */
export function holdsKey(line: string, key: string): boolean {
  return line.split(/\s+/).includes(key);
}

export function removeSshKey(deps: SshKeyDeps, key: string, id: string): SshKeyRemoveResult {
  if (!ID.test(id) || id === "." || id === "..") throw new RpcError("invalid_params", "invalid key id");
  if (key.length < 16 || !KEY.test(key)) throw new RpcError("invalid_params", "invalid key");
  const record = path.join(deps.hirdHome, "ssh", id);
  let recorded: string;
  try {
    recorded = fs.readFileSync(record, "utf8");
  } catch {
    throw new RpcError("policy_denied", "HIRD has no record of installing this key here, so it does not remove it");
  }
  if (!recorded.split(/\r?\n/).some((l) => holdsKey(l, key))) {
    throw new RpcError("policy_denied", "HIRD's record here is for another key, so it does not remove this one");
  }
  const ak = deps.authorizedKeys;
  let text: string;
  try {
    text = fs.readFileSync(ak, "utf8");
  } catch (e) {
    if ((e as NodeJS.ErrnoException).code !== "ENOENT") throw new RpcError("internal_error", `cannot read ${ak}: ${(e as Error).message}`);
    text = "";
  }
  const lines = text.split("\n");
  const kept = lines.filter((l) => !holdsKey(l.replace(/\r$/, ""), key));
  const removed = kept.length !== lines.length;
  if (removed) {
    const next = kept.join("\n");
    // Through a symlink the target file is rewritten in place; otherwise a private temporary
    // file replaces it, so a crash never leaves it half written.
    if (fs.lstatSync(ak).isSymbolicLink()) {
      fs.writeFileSync(ak, next);
    } else {
      const tmp = `${ak}.hird-tmp.${process.pid}`;
      try {
        fs.writeFileSync(tmp, next, { mode: 0o600 });
        fs.renameSync(tmp, ak);
      } catch (e) {
        fs.rmSync(tmp, { force: true });
        throw new RpcError("internal_error", `cannot rewrite ${ak}: ${(e as Error).message}`);
      }
    }
    if (fs.readFileSync(ak, "utf8").split("\n").some((l) => holdsKey(l.replace(/\r$/, ""), key))) {
      throw new RpcError("internal_error", `the line is still in ${ak}`);
    }
  }
  fs.rmSync(record, { force: true });
  return { removed };
}
