// File metadata supplies independent read-back of a native Delete's reviewed
// footprint. The adapter still has to verify the harness's own session index.
import * as fs from "node:fs";
import * as path from "node:path";
import type { NativeDeleteObservation } from "./types.js";

interface FileIdentity {
  inode: string;
  bytes: number;
  changed: string;
  kind: "directory" | "file";
}

export interface DeleteFootprint {
  store: string;
  device: string;
  storeInode: string;
  anchor?: { name: string; inode: string };
  // Relative to the verified store. Null records a reviewed companion path
  // that was already absent before the native call.
  entries: Array<{ name: string; identity: FileIdentity | null }>;
}

function stat(location: string): fs.BigIntStats | undefined {
  try { return fs.lstatSync(location, { bigint: true }); }
  catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
    return undefined;
  }
}

function fileIdentity(metadata: fs.BigIntStats, device: string): FileIdentity {
  if (String(metadata.dev) !== device || !(metadata.isDirectory() || metadata.isFile())) {
    throw new Error("An expected native artifact is not an ordinary file or directory on its verified store.");
  }
  return {
    inode: String(metadata.ino),
    bytes: Number(metadata.size),
    changed: String(metadata.ctimeNs),
    kind: metadata.isDirectory() ? "directory" : "file",
  };
}

function within(store: string, location: string): string {
  const name = path.relative(store, location);
  if (!name || name === ".." || name.startsWith(".." + path.sep) || path.isAbsolute(name)) {
    throw new Error("A reviewed native artifact is outside its verified store.");
  }
  return name;
}

export function captureDeleteFootprint(location: string, paths: readonly string[], boundary?: string): DeleteFootprint {
  const store = fs.realpathSync(location);
  const metadata = fs.lstatSync(store, { bigint: true });
  if (!metadata.isDirectory()) throw new Error("The harness store is not an ordinary directory.");
  const device = String(metadata.dev);
  const anchor = boundary === undefined ? undefined : {
    name: within(store, boundary),
    inode: fileIdentity(fs.lstatSync(boundary, { bigint: true }), device).inode,
  };
  if (anchor && fs.realpathSync(boundary!) !== boundary) throw new Error("The native footprint boundary was redirected.");
  const entries: DeleteFootprint["entries"] = [];
  const seen = new Set<string>();
  const visit = (artifact: string) => {
    const name = within(store, artifact);
    if (anchor && !name.startsWith(anchor.name + path.sep)) throw new Error("An artifact is outside its verified footprint boundary.");
    if (seen.has(name)) return;
    seen.add(name);
    if (seen.size > 10_000) throw new Error("The native Delete footprint is too large to verify.");
    const metadata = stat(artifact);
    if (!metadata) {
      // An absent file below a redirected parent is not a verified absence.
      verifyParents(store, name, device);
      entries.push({ name, identity: null });
      return;
    }
    if (fs.realpathSync(artifact) !== artifact) throw new Error("A native artifact is at a redirected location.");
    verifyParents(store, name, device);
    const identity = fileIdentity(metadata, device);
    entries.push({ name, identity });
    if (identity.kind === "directory") {
      for (const child of fs.readdirSync(artifact).sort()) visit(path.join(artifact, child));
    }
  };
  for (const artifact of [...paths].sort()) visit(artifact);
  return { store, device, storeInode: String(metadata.ino), ...(anchor ? { anchor } : {}), entries };
}

function verifyParents(store: string, name: string, device: string): void {
  let parent = store;
  for (const component of name.split(path.sep).slice(0, -1)) {
    parent = path.join(parent, component);
    const metadata = stat(parent);
    if (!metadata) return;
    if (fileIdentity(metadata, device).kind !== "directory") {
      throw new Error("An expected native artifact's directory could not be verified.");
    }
  }
}

export interface DeleteFootprintObservation {
  present: string[];
  absent: string[];
  changed: string[];
  residualBytes: number;
}

export function readDeleteFootprint(proof: DeleteFootprint): DeleteFootprintObservation {
  const store = stat(proof.store);
  if (!store?.isDirectory() || String(store.dev) !== proof.device || String(store.ino) !== proof.storeInode
    || fs.realpathSync(proof.store) !== proof.store) {
    throw new Error("The verified native store is unavailable or changed.");
  }
  if (proof.anchor) {
    const directory = path.join(proof.store, proof.anchor.name);
    const current = stat(directory);
    if (within(proof.store, directory) !== proof.anchor.name || !current?.isDirectory() || String(current.dev) !== proof.device
      || String(current.ino) !== proof.anchor.inode || fs.realpathSync(directory) !== directory) {
      throw new Error("The verified native footprint boundary is unavailable or changed.");
    }
  }
  const observed: DeleteFootprintObservation = { present: [], absent: [], changed: [], residualBytes: 0 };
  for (const { name, identity } of proof.entries) {
    const artifact = path.join(proof.store, name);
    if (within(proof.store, artifact) !== name) throw new Error("A reviewed native artifact has an invalid location.");
    verifyParents(proof.store, name, proof.device);
    const metadata = stat(artifact);
    if (!metadata) {
      if (identity) observed.absent.push(name);
      continue;
    }
    const current = fileIdentity(metadata, proof.device);
    observed.present.push(name);
    if (current.kind === "file") observed.residualBytes += current.bytes;
    if (!identity || current.inode !== identity.inode || current.changed !== identity.changed
      || current.kind !== identity.kind || current.bytes !== identity.bytes) observed.changed.push(name);
  }
  return observed;
}

/** A missing session with even one remaining expected companion is partial. */
export function classifyDelete(footprint: DeleteFootprint, nativePresent: boolean): NativeDeleteObservation {
  const observation = readDeleteFootprint(footprint);
  if (!nativePresent && !observation.present.length) return { disposition: "removed" };
  if (nativePresent && !observation.absent.length && !observation.changed.length) return { disposition: "unchanged" };
  const remaining = observation.present.slice(0, 8).join(", ");
  const detail = remaining
    ? `Native artifacts remain (${observation.residualBytes} bytes): ${remaining}${observation.present.length > 8 ? ", …" : ""}.`
    : "The native session and its artifact observations differ.";
  return { disposition: "partial", detail };
}
