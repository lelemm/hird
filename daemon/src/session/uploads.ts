// The upload store (docs/06-attachments.md#the-upload-folder).
//
//   <temp>/hird-<user>/uploads/
//     blobs/<full-sha256>                     the bytes, stored once
//     meta/<uploadId>.json                    name, media type, size, digest
//     threads/<thread>/<n>-<sanitised-name>   a link to the blob, under the name the agent sees
//
// The folder is private even though temp is shared: hirdd creates it user-only and refuses
// one it does not own, that others can read, or that is a link. Bytes arrive on a data
// stream under credit; credit is returned only once bytes are on disk.

import { DialogFiles, DIALOG_FILE_MAX, DIALOG_FILES_MAX, DIALOG_FILE_COUNT } from "./dialog-files.js";
import { artifactFormat } from "./artifact-format.js";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { createHash, type Hash } from "node:crypto";
import type { UploadBeginParams, UploadBeginResult, UploadEndResult, UploadReadResult } from "../protocol/generated/types.js";
import { RpcError } from "../protocol/rpc.js";
import { ReceiveWindow } from "../protocol/scheduler.js";
import { fsyncMeasuredSync, randomId, sha256Hex, syncDirectory, writeCompleteSync } from "../util/fsx.js";
import { Persistence } from "../util/persist.js";
import { natural, recoveryJson, recoveryObject, RecoveryError } from "../util/recovery.js";

export const UPLOAD_WINDOW = 256 * 1024;
export const UPLOAD_MAX_FILE = 512 * 1024 * 1024;
export const UPLOAD_MAX_CONCURRENT = 8;
/** Bytes declared by one connection's unfinished uploads, together. */
export const UPLOAD_MAX_IN_PROGRESS = 2 * 1024 * 1024 * 1024;
export const UPLOAD_READ_MAX = 512 * 1024;

export interface UploadMeta {
  uploadId: string;
  sha256: string;
  size: number;
  name: string;
  mediaType: string | null;
  dialog?: UploadBeginParams["dialog"];
}

interface Partial {
  meta: UploadMeta;
  stream: number;
  file?: string;
  fd?: number;
  bytes?: Buffer;
  expiry?: NodeJS.Timeout;
  received: number;
  hash: Hash;
  window: ReceiveWindow;
  owner: object;
}

export function sanitiseName(name: string): string {
  const base = path.basename(String(name ?? "").replace(/\\/g, "/"));
  let clean = base.replace(/[^A-Za-z0-9._-]+/g, "_").replace(/^[.]+/, "");
  if (clean.length > 100) {
    const ext = path.extname(clean).slice(0, 12);
    clean = clean.slice(0, 100 - ext.length) + ext;
  }
  return clean || "file";
}

/** Media type by content (magic bytes), not by extension. */
export function sniffMediaType(head: Buffer): string | null {
  const starts = (sig: number[], at = 0) => sig.every((b, i) => head[at + i] === b);
  if (starts([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a])) return "image/png";
  if (starts([0xff, 0xd8, 0xff])) return "image/jpeg";
  if (starts([0x47, 0x49, 0x46, 0x38])) return "image/gif";
  if (starts([0x52, 0x49, 0x46, 0x46]) && starts([0x57, 0x45, 0x42, 0x50], 8)) return "image/webp";
  if (starts([0x25, 0x50, 0x44, 0x46])) return "application/pdf";
  return null;
}

/** Creates `dir` user-only, or verifies an existing one is ours, private, and not a link. */
export function ensurePrivateDir(dir: string): void {
  try {
    fs.mkdirSync(dir, { mode: 0o700 });
  } catch (e) {
    if ((e as NodeJS.ErrnoException).code !== "EEXIST") throw e;
  }
  const st = fs.lstatSync(dir);
  if (st.isSymbolicLink() || !st.isDirectory()) throw new Error(`${dir} is not a directory hirdd can use`);
  if (typeof process.getuid === "function") {
    if (st.uid !== process.getuid()) throw new Error(`${dir} belongs to another user`);
    // Ours, not a link: make sure nobody else can read or plant files in it.
    if ((st.mode & 0o077) !== 0) fs.chmodSync(dir, 0o700);
  }
}

export class UploadStore {
  readonly root: string;
  readonly dialogFiles = new DialogFiles();
  private partials = new Map<string, Partial>();
  private byStream = new Map<number, Partial>();
  private readonly publishedBlobs = new Map<string, string>();
  private readonly publishedMetadata = new Map<string, string>();
  private nextStream = 1;

  /** Uploads and tunnels share the wire's stream-number space. */
  allocateStream(): number {
    if (this.nextStream > 0xffffffff) throw new RpcError("limit_exceeded", "data stream numbers exhausted");
    return this.nextStream++;
  }
  constructor(tempDir: string = os.tmpdir(), user: string = os.userInfo().username, private readonly persistence = new Persistence(() => {})) {
    this.root = path.join(tempDir, `hird-${sanitiseName(user)}`, "uploads");
  }

  private prepare(): void {
    this.persistence.assertWritable("upload storage");
    // The system can remove temporary directories while hirdd is still running.
    const top = path.dirname(this.root);
    fs.mkdirSync(path.dirname(top), { recursive: true });
    ensurePrivateDir(top);
    ensurePrivateDir(this.root);
    for (const d of ["blobs", "meta", "threads", "partial", "icons"]) ensurePrivateDir(path.join(this.root, d));
  }

  private blobPath(sha: string): string {
    return path.join(this.root, "blobs", sha);
  }

  private blobStat(file: string): fs.Stats | undefined {
    const stat = fs.lstatSync(file, { throwIfNoEntry: false });
    if (stat && !stat.isFile()) throw new RecoveryError(file, "expected a regular upload blob");
    return stat;
  }

  private metaPath(uploadId: string): string {
    return path.join(this.root, "meta", `${uploadId}.json`);
  }

  /** Store an image supplied by a harness without putting its bytes in the journal. */
  storeToolImage(bytes: Buffer, label: string): { uploadId: string; name: string } | null {
    const mediaType = sniffMediaType(bytes);
    if (!mediaType?.startsWith("image/")) return null;
    return this.storeSnapshot(bytes, label, mediaType, "tool");
  }

  storeArtifact(bytes: Buffer, name: string, accept: (uploadId: string) => void): { uploadId: string; name: string } {
    const ext = path.extname(name).slice(1).toLowerCase();
    const type = artifactFormat(ext, bytes, sniffMediaType(bytes));
    return this.storeSnapshot(bytes, sanitiseName(name), type, `artifact_${ext}`, accept);
  }

  private storeSnapshot(bytes: Buffer, label: string, mediaType: string, kind: string, accept?: (uploadId: string) => void) {
    this.persistence.assertWritable("upload snapshot");
    const sha256 = sha256Hex(bytes);
    const uploadId = `u_${kind}_${sha256}`;
    accept?.(uploadId);
    this.prepare();
    const blob = this.blobPath(sha256);
    if (!this.blobStat(blob)) {
      this.persistence.replaceSync(blob, "upload blob", bytes);
      this.rememberPublished(this.publishedBlobs, blob, this.blobStamp(blob, bytes.length));
    }
    const prior = this.meta(uploadId);
    if (prior && (prior.sha256 !== sha256 || prior.size !== bytes.length)) {
      throw new RecoveryError(this.metaPath(uploadId), "upload metadata does not identify the referenced blob");
    }
    const meta = prior ?? { uploadId, sha256, size: bytes.length, name: sanitiseName(label), mediaType };
    this.publishUpload(blob, meta);
    return { uploadId, name: label };
  }

  begin(params: UploadBeginParams, owner: object): UploadBeginResult {
    if (!params.dialog) this.prepare();
    if (typeof params.sha256 !== "string" || !/^[0-9a-f]{64}$/.test(params.sha256)) {
      throw new RpcError("invalid_params", "sha256 must be 64 lowercase hex digits");
    }
    if (typeof params.size !== "number" || params.size < 0 || !Number.isInteger(params.size)) {
      throw new RpcError("invalid_params", "size must be a non-negative integer");
    }
    if (params.size > UPLOAD_MAX_FILE) {
      throw new RpcError("limit_exceeded", `files are limited to ${UPLOAD_MAX_FILE} bytes on this target`);
    }
    if (params.dialog) {
      const partials = [...this.partials.values()].filter(p => p.meta.dialog);
      const reserved = partials.reduce((sum, p) => sum + p.meta.size, 0);
      if (params.size > DIALOG_FILE_MAX || reserved + this.dialogFiles.size + params.size > DIALOG_FILES_MAX ||
          partials.length + this.dialogFiles.count >= DIALOG_FILE_COUNT)
        throw new RpcError("limit_exceeded", "Dialog files are limited to 64 MiB each, 128 MiB and 64 files together.");
    }
    const uploadId = randomId(params.dialog ? "u_dialog_" : "u_", 12);
    const meta: UploadMeta = {
      uploadId,
      sha256: params.sha256,
      size: params.size,
      name: sanitiseName(params.name),
      mediaType: params.mediaType ?? null,
      ...(params.dialog ? { dialog: params.dialog } : {}),
    };
    const blob = this.blobPath(params.sha256);
    if (!meta.dialog && this.blobStat(blob)) {
      this.publishUpload(blob, meta);
      return { uploadId, exists: true };
    }
    const mine = [...this.partials.values()].filter((p) => p.owner === owner);
    if (mine.length >= UPLOAD_MAX_CONCURRENT) {
      throw new RpcError("limit_exceeded", `at most ${UPLOAD_MAX_CONCURRENT} uploads at once`);
    }
    const inProgress = mine.reduce((sum, p) => sum + p.meta.size, 0);
    if (inProgress + params.size > UPLOAD_MAX_IN_PROGRESS) {
      throw new RpcError(
        "limit_exceeded",
        `unfinished uploads are limited to ${UPLOAD_MAX_IN_PROGRESS} bytes together; wait for one to finish`,
      );
    }
    const stream = this.allocateStream();
    const file = meta.dialog ? undefined : path.join(this.root, "partial", uploadId);
    const fd = file ? fs.openSync(file, "w", 0o600) : undefined;
    const partial: Partial = {
      meta,
      stream,
      file,
      fd,
      ...(meta.dialog ? {bytes: Buffer.allocUnsafe(meta.size)} : {}),
      received: 0,
      hash: createHash("sha256"),
      window: new ReceiveWindow(stream, UPLOAD_WINDOW),
      owner,
    };
    if (meta.dialog) {
      partial.expiry = setTimeout(() => this.cancel(uploadId, owner), 10 * 60_000);
      partial.expiry.unref();
    }
    this.partials.set(uploadId, partial);
    this.byStream.set(stream, partial);
    return { uploadId, exists: false, stream, credit: partial.window.initialCredit() };
  }

  /** A data frame. Throws (fatal for the connection) when the sender exceeded its credit. */
  onData(stream: number, bytes: Buffer, owner: object, grant: (stream: number, bytes: number) => void): void {
    const p = this.byStream.get(stream);
    if (!p || p.owner !== owner) return; // may cross a cancel
    if (!p.meta.dialog) this.persistence.assertWritable("upload stream");
    p.window.onReceived(bytes.length);
    if (p.received + bytes.length > p.meta.size) {
      p.received += bytes.length; // remembered as a mismatch; nothing more is written
    } else {
      try {
        if (p.bytes) bytes.copy(p.bytes, p.received);
        else writeCompleteSync(p.fd!, bytes, p.file!);
      } catch (error) {
        this.drop(p);
        try { if (p.file) fs.rmSync(p.file, { force: true }); } catch { /* retain the original failure */ }
        throw error;
      }
      p.hash.update(bytes);
      p.received += bytes.length;
    }
    const more = p.window.onConsumed(bytes.length);
    if (more !== null) grant(stream, more);
  }

  end(uploadId: string, owner: object): UploadEndResult {
    const p = this.partials.get(uploadId);
    if (!p || p.owner !== owner) throw new RpcError("upload_not_found", `no upload ${uploadId} in progress`);
    if (!p.meta.dialog) this.persistence.assertWritable("upload publication");
    this.drop(p);
    const digest = p.hash.digest("hex");
    if (p.received !== p.meta.size || digest !== p.meta.sha256) {
      if (p.file) fs.rmSync(p.file, { force: true });
      throw new RpcError(
        "upload_mismatch",
        p.received !== p.meta.size
          ? `received ${p.received} bytes, expected ${p.meta.size}`
          : "the uploaded bytes do not match the declared SHA-256",
        { received: p.received, expected: p.meta.size },
      );
    }
    if (p.bytes) {
      p.meta.mediaType = sniffMediaType(p.bytes.subarray(0,16)) ?? p.meta.mediaType;
      this.dialogFiles.put(p.meta, p.bytes);
      return { uploadId, size: p.meta.size };
    }
    const head = Buffer.alloc(16);
    const fd = fs.openSync(p.file!, "r");
    try {
      fs.readSync(fd, head, 0, 16, 0);
    } finally {
      fs.closeSync(fd);
    }
    p.meta.mediaType = sniffMediaType(head) ?? p.meta.mediaType;
    const blob = this.blobPath(p.meta.sha256);
    fs.renameSync(p.file!, blob);
    this.publishUpload(blob, p.meta, true);
    return { uploadId, size: p.meta.size };
  }

  private blobStamp(file: string, expectedSize: number): string {
    const stat = this.blobStat(file);
    if (!stat || stat.size !== expectedSize) throw new RecoveryError(file, "upload blob is missing or has the wrong size");
    return this.fileStamp(stat);
  }

  private fileStamp(stat: fs.Stats): string {
    return `${stat.dev}/${stat.ino}/${stat.size}/${stat.mtimeMs}/${stat.ctimeMs}`;
  }

  private rememberPublished(cache: Map<string, string>, file: string, stamp: string): void {
    if (cache.size >= 512 && !cache.has(file)) cache.delete(cache.keys().next().value!);
    cache.set(file, stamp);
  }

  private publishUpload(blob: string, meta: UploadMeta, verifiedBytes = false): void {
    this.persistence.assertWritable("upload publication");
    const stamp = this.blobStamp(blob, meta.size);
    if (this.publishedBlobs.get(blob) !== stamp) {
      const fd = fs.openSync(blob, "r+");
      try {
        if (!verifiedBytes) {
          const hash = createHash("sha256");
          const chunk = Buffer.alloc(Math.min(128 * 1024, meta.size));
          for (let offset = 0; offset < meta.size;) {
            const count = fs.readSync(fd, chunk, 0, Math.min(chunk.length, meta.size - offset), offset);
            if (!count) throw new RecoveryError(blob, "upload blob ended before its recorded size");
            hash.update(chunk.subarray(0, count));
            offset += count;
          }
          if (hash.digest("hex") !== meta.sha256) throw new RecoveryError(blob, "upload blob does not match its recorded hash");
        }
        if (this.fileStamp(fs.fstatSync(fd)) !== stamp || this.blobStamp(blob, meta.size) !== stamp) {
          throw new RecoveryError(blob, "upload blob changed during validation");
        }
        fsyncMeasuredSync(fd, "upload blob");
      } finally {
        fs.closeSync(fd);
      }
      syncDirectory(path.dirname(blob));
      this.rememberPublished(this.publishedBlobs, blob, stamp);
    }
    const file = this.metaPath(meta.uploadId);
    const current = fs.lstatSync(file, { throwIfNoEntry: false });
    if (current && this.publishedMetadata.get(file) === this.fileStamp(current)) return;
    this.persistence.replaceSync(file, "upload metadata", JSON.stringify(meta), true,
      [this.root, path.dirname(this.root), path.dirname(path.dirname(this.root))]);
    this.rememberPublished(this.publishedMetadata, file, this.fileStamp(fs.lstatSync(file)));
  }

  cancel(uploadId: string, owner: object): void {
    const p = this.partials.get(uploadId);
    if (!p || p.owner !== owner) return;
    if (!p.meta.dialog) this.persistence.assertWritable("upload cancellation");
    this.drop(p);
    if (p.file) fs.rmSync(p.file, { force: true });
  }

  private drop(p: Partial): void {
    this.partials.delete(p.meta.uploadId);
    this.byStream.delete(p.stream);
    if (p.expiry) clearTimeout(p.expiry);
    try {
      if (p.fd !== undefined) fs.closeSync(p.fd);
    } catch {
      /* closed */
    }
  }

  /** Removes the partial uploads of a dropped connection. */
  dropOwner(owner: object): void {
    for (const p of [...this.partials.values()]) if (p.owner === owner) this.cancel(p.meta.uploadId, owner);
  }

  meta(uploadId: string): UploadMeta | null {
    if (uploadId.startsWith("u_dialog_")) return this.dialogFiles.meta(uploadId);
    if (!/^u_[A-Za-z0-9_-]+$/.test(uploadId)) return null;
    const file = this.metaPath(uploadId);
    const record = recoveryJson<UploadMeta>(file);
    if (record === undefined) return null;
    if (!recoveryObject(record) || record.uploadId !== uploadId || typeof record.sha256 !== "string" || !/^[0-9a-f]{64}$/.test(record.sha256) ||
      !natural(record.size) || typeof record.name !== "string" || sanitiseName(record.name) !== record.name ||
      (record.mediaType != null && typeof record.mediaType !== "string")) throw new RecoveryError(file, "invalid upload metadata");
    return { ...record, mediaType: record.mediaType ?? null };
  }

  present(uploadId: string): boolean {
    const m = this.meta(uploadId);
    return !!m && (!!m.dialog || !!this.blobStat(this.blobPath(m.sha256)));
  }

  /** A generation output has its own leased file, not a shared attachment blob. */
  storeProjectIcon(bytes: Buffer): UploadMeta {
    this.prepare();
    const uploadId = randomId("icon_", 16);
    const sha256 = sha256Hex(bytes);
    this.persistence.replaceSync(path.join(this.root, "icons", uploadId), "project icon temporary upload", bytes);
    return { uploadId, sha256, size: bytes.length, name: "project-icon.png", mediaType: "image/png" };
  }

  private iconDirectory(): string | undefined {
    const dir = path.join(this.root, "icons");
    for (const part of [path.dirname(this.root), this.root, dir]) {
      const stat = fs.lstatSync(part, { throwIfNoEntry: false });
      if (!stat) return;
      if (!stat.isDirectory() || stat.isSymbolicLink() ||
          (typeof process.getuid === "function" && (stat.uid !== process.getuid() || (stat.mode & 0o077) !== 0)))
        return; // Never follow a replaced temporary directory.
    }
    return dir;
  }

  reapProjectIcons(): void {
    const dir = this.iconDirectory();
    if (!dir) return;
    let names: string[];
    try { names = fs.readdirSync(dir); } catch (e) {
      if ((e as NodeJS.ErrnoException).code === "ENOENT") return;
      throw e;
    }
    // On most starts the upload root has not been created.
    for (const id of names) {
      if (!/^icon_[A-Za-z0-9_-]{22}$/.test(id)) continue;
      const stat = fs.lstatSync(path.join(dir, id), { throwIfNoEntry: false });
      if (stat?.isFile() && Date.now() - stat.mtimeMs > 15 * 60_000) this.releaseProjectIcon(id);
    }
  }

  releaseProjectIcon(uploadId: string): void {
    const dir = this.iconDirectory();
    if (dir && /^icon_[A-Za-z0-9_-]{22}$/.test(uploadId)) fs.rmSync(path.join(dir, uploadId), { force: true });
  }

  private readProjectIcon(uploadId: string, offset: number, maxBytes: number): UploadReadResult {
    const dir = this.iconDirectory();
    if (!dir || !/^icon_[A-Za-z0-9_-]{22}$/.test(uploadId)) return { present: false };
    const file = path.join(dir, uploadId);
    const stat = fs.lstatSync(file, { throwIfNoEntry: false });
    if (!stat?.isFile() || Date.now() - stat.mtimeMs > 15 * 60_000) {
      this.releaseProjectIcon(uploadId);
      return { present: false };
    }
    if (!Number.isSafeInteger(offset) || offset < 0 || offset > stat.size || !Number.isSafeInteger(maxBytes) || maxBytes < 1)
      throw new RpcError("invalid_params", "Invalid project icon read range.");
    const n = Math.min(8192, maxBytes, stat.size - offset);
    const fd = fs.openSync(file, fs.constants.O_RDONLY | (fs.constants.O_NOFOLLOW ?? 0));
    try {
      const opened = fs.fstatSync(fd);
      if (!opened.isFile() || opened.dev !== stat.dev || opened.ino !== stat.ino || opened.size !== stat.size)
        throw new RpcError("upload_not_found", "Project icon output changed.");
      const bytes = Buffer.alloc(n);
      if (fs.readSync(fd, bytes, 0, n, offset) !== n) throw new RpcError("upload_not_found", "Project icon output changed.");
      return { present: true, size: stat.size, mediaType: "image/png", dataBase64: bytes.toString("base64"), more: offset + n < stat.size };
    } finally { fs.closeSync(fd); }
  }

  read(uploadId: string, offset: number, maxBytes: number): UploadReadResult {
    if (uploadId.startsWith("u_dialog_")) return { present: false };
    if (uploadId.startsWith("icon_")) return this.readProjectIcon(uploadId, offset, maxBytes);
    const m = this.meta(uploadId);
    const blob = m ? this.blobPath(m.sha256) : null;
    const stat = blob ? this.blobStat(blob) : undefined;
    if (!m || !blob || !stat) return { present: false };
    const size = stat.size;
    const start = Math.max(0, Math.min(offset, size));
    const n = Math.max(0, Math.min(maxBytes, UPLOAD_READ_MAX, size - start));
    const buf = Buffer.alloc(n);
    const fd = fs.openSync(blob, "r");
    try {
      const opened = fs.fstatSync(fd);
      if (opened.dev !== stat.dev || opened.ino !== stat.ino || opened.size !== size || fs.readSync(fd, buf, 0, n, start) !== n) {
        throw new RecoveryError(blob, "upload blob changed or ended during read");
      }
    } finally {
      fs.closeSync(fd);
    }
    return { present: true, size, mediaType: m.mediaType, dataBase64: buf.toString("base64"), more: start + n < size };
  }

  discardDialogFile(uploadId: string): void { this.dialogFiles.discard(uploadId); }

  discardDialog(requestId: string, keep: ReadonlySet<string> = new Set()): void {
    for (const p of [...this.partials.values()]) {
      if (p.meta.dialog?.requestId === requestId) this.cancel(p.meta.uploadId, p.owner);
    }
    this.dialogFiles.discardRequest(requestId, keep);
  }

  closeDialogFiles(): void {
    for (const p of [...this.partials.values()]) if (p.meta.dialog) this.cancel(p.meta.uploadId, p.owner);
    this.dialogFiles.close();
  }

  /** Links an upload into a thread's folder under its own name; returns the path the agent sees. */
  /** A thread's attachment folder, created (empty until something is attached). */
  threadDir(threadKey: string): string {
    this.prepare();
    const dir = path.join(this.root, "threads", sha256Hex(threadKey).slice(0, 24));
    ensurePrivateDir(dir);
    return dir;
  }

  linkForThread(threadKey: string, uploadId: string): { path: string; meta: UploadMeta } {
    const dir = this.threadDir(threadKey);
    const m = this.meta(uploadId);
    if (!m) throw new RpcError("upload_not_found", `no upload ${uploadId} on this target`);
    if (m.dialog) throw new RpcError("upload_not_found", "This upload belongs to an external dialog.");
    const blob = this.blobPath(m.sha256);
    const stat = this.blobStat(blob);
    if (!stat) throw new RpcError("upload_not_found", `${m.name} is no longer on the target; attach it again`);
    const existing = fs.readdirSync(dir);
    const same = existing.find((f) => f.endsWith(`-${m.name}`) && fs.statSync(path.join(dir, f)).ino === stat.ino);
    if (same) return { path: path.join(dir, same), meta: m };
    // Numbered past every name in use (a deleted attachment leaves a gap, so the count is
    // not free). Never written through an existing path: that file is another blob's link,
    // and a message must keep referring to the bytes that were attached.
    let n = existing.reduce((max, f) => Math.max(max, Number(/^(\d+)-/.exec(f)?.[1] ?? 0)), existing.length);
    for (;;) {
      const target = path.join(dir, `${++n}-${m.name}`);
      try {
        fs.linkSync(blob, target);
        return { path: target, meta: m };
      } catch (error) {
        const code = (error as NodeJS.ErrnoException).code;
        if (code === "EEXIST") continue;
        if (code !== "EXDEV" && code !== "EPERM" && code !== "EMLINK" && code !== "ENOTSUP") throw error;
      }
      try {
        fs.copyFileSync(blob, target, fs.constants.COPYFILE_EXCL);
        return { path: target, meta: m };
      } catch (error) {
        if ((error as NodeJS.ErrnoException).code !== "EEXIST") throw error;
      }
    }
  }

  removeThread(threadKey: string): void {
    this.persistence.assertWritable("thread uploads");
    fs.rmSync(path.join(this.root, "threads", sha256Hex(threadKey).slice(0, 24)), { recursive: true, force: true });
  }
}
