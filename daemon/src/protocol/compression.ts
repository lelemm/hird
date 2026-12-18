// Negotiated stream compression (docs/03-protocol.md#compressed-frames), mirrored by
// crates/hird-protocol/src/compress.rs.
//
// The host offers algorithms in `initialize`, most preferred first (`compression: ["zstd",
// "deflate"]`); this daemon confirms the first one its Node runtime has. After that a sender may
// wrap the frames it writes in `0x03` frames. All `0x03` payloads in one direction form ONE
// compressed stream that lives as long as the connection; each payload ends with a flush, so
// every `0x03` frame decompresses to whole `0x01`/`0x02` frames. Plain frames stay legal at any
// time. Frames carrying a secret never enter the shared context (`staysPlain`).
//
// Node has no synchronous streaming zlib, so both directions use its streams, which run on the
// libuv thread pool: compressing never blocks the event loop. One call at a time per stream
// keeps the wire order.

import * as zlib from "node:zlib";
import { FRAME_KIND_COMPRESSED, FRAME_KIND_DATA, FRAME_KIND_MESSAGE } from "./generated/constants.js";
import { FrameDecoder, FrameError, LENGTH_PREFIX, MAX_FRAME_LEN, type Frame } from "./frame.js";
import { ZSTD_D1_BASE64, ZSTD_D1_ID } from "./generated/zstd-d1.js";

/** `zstd-d1` is zstd with the built-in dictionary; a new dictionary gets a new name. */
export type Algorithm = "zstd-d1" | "zstd" | "deflate";

export const KIND_COMPRESSED = FRAME_KIND_COMPRESSED;
/** How this daemon tunes zstd toward the hub (compress.rs `DAEMON_TO_HUB`): a 128 KiB window
 * keeps the hub's decoder near 600 KiB; smaller tables than level 3's cost 0.1 % of ratio. */
export const ZSTD_LEVEL = 3;
export const ZSTD_WINDOW_LOG = 17;
export const ZSTD_HASH_LOG = 16;
export const ZSTD_CHAIN_LOG = 15;
/** The largest window accepted from the host (1 MiB): bounds the decoder's memory. */
export const ZSTD_WINDOW_LOG_MAX = 20;

/** The `zstd-d1` dictionary, checked: zstd's magic, its id, 64 KiB. Null means a broken build. */
export const ZSTD_D1: Buffer | null = (() => {
  const bytes = Buffer.from(ZSTD_D1_BASE64, "base64");
  return bytes.length === 64 * 1024 && bytes.readUInt32LE(0) === 0xec30a437 && bytes.readUInt32LE(4) === ZSTD_D1_ID ? bytes : null;
})();
/** One `0x03` frame never decompresses to more than one largest inner frame. */
export const MAX_INFLATED = LENGTH_PREFIX + MAX_FRAME_LEN;
/** Inner frames larger than this travel plain: their compressed form always fits one frame. */
export const MAX_COMPRESS_INPUT = MAX_FRAME_LEN - 16 * 1024;
/** Frames written together share one `0x03` frame up to this many raw bytes. */
export const GROUP_LIMIT = 16 * 1024;
const TAIL = Buffer.from([0x00, 0x00, 0xff, 0xff]);
const SECRET_METHODS = ['"desktop/entraSignIn"', '"request/respond"', '"inbox/respond"', '"hub/ssh/signIn"', '"providerInstance/signInCode"', '"tailnet/enroll"'];

/** Whether this Node's zstd takes a dictionary (newer than its first zstd release): tried once. */
function dictionariesWork(): boolean {
  if (!ZSTD_D1) return false;
  try {
    const sample = Buffer.from('{"method":"thread/event","params":{"epoch":1}}');
    const packed = zlib.zstdCompressSync(sample, { dictionary: ZSTD_D1 } as zlib.ZstdOptions);
    const plain = zlib.zstdCompressSync(sample);
    return packed.length < plain.length && zlib.zstdDecompressSync(packed, { dictionary: ZSTD_D1 } as zlib.ZstdOptions).equals(sample);
  } catch {
    return false;
  }
}

let available: Algorithm[] | null = null;

/** What this runtime can speak, most preferred first. zstd needs Node 22.15 or later; a
 * stage-0 system Node may be older, so this is probed, never assumed. */
export function supported(): Algorithm[] {
  if (!available) {
    const zstd = typeof zlib.createZstdCompress === "function" && typeof zlib.createZstdDecompress === "function";
    available = zstd ? [...(dictionariesWork() ? ["zstd-d1" as const] : []), "zstd", "deflate"] : ["deflate"];
  }
  return available;
}

/** The first offered algorithm this runtime speaks, or null. */
export function choose(offered: unknown, available: readonly Algorithm[] = supported()): Algorithm | null {
  if (!Array.isArray(offered)) return null;
  for (const name of offered) if (available.includes(name as Algorithm)) return name as Algorithm;
  return null;
}

// RPC responses (including errors) omit the method name. Preserve it as a
// sensitivity flag until the scheduler hands the frame to the compressor.
const secretReplies = new WeakSet<Buffer>();
export function markSecret(frame: Buffer): void {
  secretReplies.add(frame);
}

/** Whether an encoded frame must stay out of the shared context: a message naming a method
 * whose messages may carry a secret (an answer to a secret question, a password), or a
 * fragment of an oversized JSON message (data stream 0), which cannot be told apart from its
 * message's method. Opaque data streams bypass the compressor too (P697). */
export function staysPlain(frame: Buffer, opaque?: ReadonlySet<number>): boolean {
  if (secretReplies.has(frame)) return true;
  if (frame[LENGTH_PREFIX] === FRAME_KIND_DATA) {
    if (frame.length < LENGTH_PREFIX + 5) return false;
    const stream = frame.readUInt32LE(LENGTH_PREFIX + 1);
    return stream === 0 || opaque?.has(stream) === true;
  }
  if (frame[LENGTH_PREFIX] !== FRAME_KIND_MESSAGE) return false;
  const body = frame.subarray(LENGTH_PREFIX + 1);
  // Replies omit the method. Also protect a routed Entra result.
  return body.includes('"aadNonce"') || SECRET_METHODS.some((m) => body.includes(m));
}

/** One zlib or zstd stream used call by call: each call's input in, each call's output out. */
class Engine {
  private readonly stream: import("node:stream").Transform;
  private parts: Buffer[] = [];
  private length = 0;
  private limit = Number.POSITIVE_INFINITY;
  private failure: FrameError | null = null;
  /** The pending call's completion. */
  private settle: ((failure: FrameError | null) => void) | null = null;

  constructor(algorithm: Algorithm, compress: boolean) {
    const c = zlib.constants;
    if (algorithm !== "deflate") {
      const dictionary = algorithm === "zstd-d1" ? { dictionary: ZSTD_D1! } : {};
      this.stream = compress
        ? zlib.createZstdCompress({
            flush: c.ZSTD_e_flush,
            params: { [c.ZSTD_c_compressionLevel]: ZSTD_LEVEL, [c.ZSTD_c_windowLog]: ZSTD_WINDOW_LOG, [c.ZSTD_c_hashLog]: ZSTD_HASH_LOG, [c.ZSTD_c_chainLog]: ZSTD_CHAIN_LOG, [c.ZSTD_c_checksumFlag]: 0, [c.ZSTD_c_contentSizeFlag]: 0 },
            ...dictionary,
          } as zlib.ZstdOptions)
        : zlib.createZstdDecompress({ params: { [c.ZSTD_d_windowLogMax]: ZSTD_WINDOW_LOG_MAX }, ...dictionary } as zlib.ZstdOptions);
    } else {
      this.stream = compress
        ? zlib.createDeflateRaw({ level: 1, flush: c.Z_SYNC_FLUSH })
        : zlib.createInflateRaw({ flush: c.Z_SYNC_FLUSH });
    }
    this.stream.on("data", (chunk: Buffer) => {
      this.length += chunk.length;
      if (this.length > this.limit) {
        this.fail(new FrameError("invalidCompressed", "a compressed frame decompresses past the limit"));
        return;
      }
      this.parts.push(chunk);
    });
    this.stream.on("error", (e: Error) => this.fail(new FrameError("invalidCompressed", `invalid compressed frame: ${e.message}`)));
    this.stream.on("close", () => this.fail(new FrameError("invalidCompressed", "the compressed stream closed")));
  }

  /** The stream is unusable from now on; a pending call fails at once. */
  private fail(failure: FrameError): void {
    this.failure ??= failure;
    if (!this.stream.destroyed) this.stream.destroy();
    this.settle?.(this.failure);
  }

  /** Runs `input` through the stream; resolves with what came out. Never call it twice at once. */
  run(input: Buffer, limit = Number.POSITIVE_INFINITY): Promise<Buffer> {
    this.parts = [];
    this.length = 0;
    this.limit = limit;
    return new Promise((resolve, reject) => {
      this.settle = (failure) => {
        this.settle = null;
        if (failure) reject(failure);
        else resolve(this.parts.length === 1 ? this.parts[0]! : Buffer.concat(this.parts, this.length));
      };
      if (this.failure) {
        this.settle(this.failure);
        return;
      }
      // The write callback comes after the chunk is processed and all its output pushed. Pushed
      // output may still sit in the readable buffer, to be emitted on a later tick: wait until it
      // is, so every call returns exactly its own output.
      const drained = () => {
        if (this.failure || this.stream.readableLength === 0) this.settle?.(this.failure);
        else setImmediate(drained);
      };
      this.stream.write(input, (e) => {
        if (e) this.settle?.(this.failure ?? new FrameError("invalidCompressed", `invalid compressed frame: ${e.message}`));
        else drained();
      });
    });
  }

  close(): void {
    this.failure ??= new FrameError("invalidCompressed", "closed");
    this.stream.destroy();
  }
}

/** Wraps complete encoded frames in `0x03` frames. One per connection and direction. */
export class FrameCompressor {
  private readonly engine: Engine;
  private opaque = new Set<number>();

  /** Keep this stream's data outside the shared context until close (P697). */
  setOpaque(stream: number, opaque: boolean): void {
    if (this.opaque.has(stream) === opaque) return;
    // An in-flight encode may still be awaiting a flush before reaching this stream.
    this.opaque = new Set(this.opaque);
    if (opaque) this.opaque.add(stream);
    else this.opaque.delete(stream);
  }

  constructor(readonly algorithm: Algorithm) {
    this.engine = new Engine(algorithm, true);
  }

  /** The wire form of `frames` (each one complete encoded `0x01`/`0x02` frame), in order. */
  async encode(frames: readonly Buffer[]): Promise<Buffer[]> {
    const opaque = this.opaque;
    const out: Buffer[] = [];
    let group: Buffer[] = [];
    let groupLen = 0;
    const flush = async () => {
      if (groupLen > 0) out.push(await this.compress(group.length === 1 ? group[0]! : Buffer.concat(group, groupLen)));
      group = [];
      groupLen = 0;
    };
    for (const frame of frames) {
      if (frame.length === 0) continue;
      if (frame.length > MAX_COMPRESS_INPUT || staysPlain(frame, opaque)) {
        await flush();
        out.push(frame);
        continue;
      }
      if (groupLen > 0 && groupLen + frame.length > GROUP_LIMIT) await flush();
      group.push(frame);
      groupLen += frame.length;
    }
    await flush();
    return out;
  }

  private async compress(raw: Buffer): Promise<Buffer> {
    let body = await this.engine.run(raw);
    if (this.algorithm === "deflate") {
      if (body.length < TAIL.length || !body.subarray(body.length - TAIL.length).equals(TAIL)) {
        throw new FrameError("invalidCompressed", "deflate did not end with a sync flush");
      }
      body = body.subarray(0, body.length - TAIL.length);
    }
    const len = 1 + body.length;
    if (len > MAX_FRAME_LEN) throw new FrameError("oversize", `frame of ${len} bytes exceeds the ${MAX_FRAME_LEN}-byte limit`);
    const out = Buffer.allocUnsafe(LENGTH_PREFIX + len);
    out.writeUInt32LE(len, 0);
    out[LENGTH_PREFIX] = KIND_COMPRESSED;
    body.copy(out, LENGTH_PREFIX + 1);
    return out;
  }

  close(): void {
    this.engine.close();
  }
}

/**
 * The frame decoder with optional `0x03` support. `next` returns plain frames and, once
 * enabled, compressed payloads to pass to `inflate`, which resolves with their inner frames.
 * Every error is fatal: close the connection.
 */
export class CompressedFrameDecoder {
  private readonly outer = new FrameDecoder();
  private readonly inner = new FrameDecoder();
  private engine: Engine | null = null;
  private algorithm: Algorithm | null = null;

  /** Accept `0x03` frames of `algorithm` from now on (this side agreed in the handshake). */
  enable(algorithm: Algorithm): void {
    this.algorithm ??= algorithm;
  }

  get enabled(): boolean {
    return this.algorithm !== null;
  }

  push(bytes: Buffer): void {
    this.outer.push(bytes);
  }

  /** The next plain frame or compressed payload; null when more bytes are needed. */
  next(): Frame | { kind: "compressed"; payload: Buffer } | null {
    return this.outer.nextOuter(this.algorithm !== null);
  }

  /** The inner frames of one `0x03` payload, in order. Never call it twice at once. */
  async inflate(payload: Buffer): Promise<Frame[]> {
    if (payload.length === 0) throw new FrameError("invalidCompressed", "empty compressed frame");
    this.engine ??= new Engine(this.algorithm!, false);
    const input = this.algorithm === "deflate" ? Buffer.concat([payload, TAIL]) : payload;
    const raw = await this.engine.run(input, MAX_INFLATED);
    const frames = this.inner.decode(raw);
    if (this.inner.pending !== 0) throw new FrameError("invalidCompressed", "a compressed frame ended inside an inner frame");
    return frames;
  }

  close(): void {
    this.engine?.close();
  }
}
