import * as path from "node:path";
import * as fs from "node:fs";
import type { GitRunner } from "./git.js";
import type { ProjectIconRepoIdentity } from "../protocol/generated/types.js";

/** Conservative identity; only fixed-login documented GitHub forms cross transports. */
export function iconOrigin(raw: string): string | null {
  const scp = /^git@github\.com:([^/].*)$/i.exec(raw);
  if (scp) {
    if (!/^[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+$/.test(scp[1]!)) return null;
    raw = "ssh://git@github.com/" + scp[1];
  }
  // WHATWG URL resolves literal and percent-encoded dot segments and treats
  // backslashes as separators for special schemes. A remote server may not.
  // Reject unsupported spellings instead of collapsing distinct repositories.
  const parts = /^[a-z]+:\/\/[^/]+(\/[^?#]*)$/i.exec(raw);
  if (!parts || /[\\\s\x00-\x1f\x7f]/.test(raw) ||
      /(?:^|\/)(?:\.|%2e){1,2}(?:\/|$)/i.test(parts[1]!) ||
      /%/.test(parts[1]!)) return null;
  let url: URL;
  try { url = new URL(raw); } catch { return null; }
  const host = url.hostname.toLowerCase();
  if (url.pathname !== parts[1] || !host || url.search || url.hash || !url.pathname.startsWith("/") || url.pathname === "/") return null;
  if (host === "github.com" && (url.protocol === "https:" && !url.port || url.protocol === "ssh:" && (!url.port || url.port === "22") && url.username === "git")) {
    const name = url.pathname.replace(/\/$/, "").replace(/\.git$/, "");
    if (/^\/[^/]+\/[^/]+$/.test(name)) return "github.com" + name;
    return null;
  }
  if (url.protocol === "ssh:") {
    if (!url.username || url.password || !host.includes(".") && !host.includes(":") || url.pathname.startsWith("/~")) return null;
    return "ssh://" + url.username + "@" + host + (url.port && url.port !== "22" ? ":" + url.port : "") + url.pathname;
  }
  if (url.protocol !== "https:" && url.protocol !== "http:" && url.protocol !== "git:") return null;
  return url.protocol + "//" + host + (url.port ? ":" + url.port : "") + url.pathname;
}

export async function iconRepoIdentity(git: GitRunner, folder: string): Promise<ProjectIconRepoIdentity> {
  try {
    const real = await fs.promises.realpath(folder);
    const top = await git(real, ["rev-parse", "--show-toplevel"]);
    if (!top.ok) return { state: !top.failure && /not a git repository/i.test(top.stderr ?? "") ? "absent" : "unavailable" };
    const root = await fs.promises.realpath(top.out.trim());
    const relativeFolder = path.relative(root, real).split(path.sep).join("/") || ".";
    const links = await git(root, ["ls-files", "--stage", "-z"]);
    if (!links.ok) return { state: "unavailable" };
    if (links.out.split("\0").some(line => {
      const m = /^160000 .*?\t(.*)$/s.exec(line);
      return m && (relativeFolder === m[1] || relativeFolder.startsWith(m[1] + "/"));
    })) return { state: "absent" };
    const origins = await git(root, ["remote", "get-url", "--all", "origin"]);
    if (!origins.ok) return { state: !origins.failure && /no such remote/i.test(origins.stderr ?? "") ? "absent" : "unavailable" };
    const ids = origins.out.trim().split(/\r?\n/).map(iconOrigin);
    if (!ids[0] || ids.some(id => id !== ids[0])) return { state: "absent" };
    return { state: "known", origin: ids[0], relativeFolder };
  } catch { return { state: "unavailable" }; }
}
