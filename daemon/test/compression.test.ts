// Negotiated stream compression (docs/03-protocol.md#compressed-frames): the codec, and the
// daemon's side of the `initialize` negotiation with old and new hosts.

import { test } from "node:test";
import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as zlib from "node:zlib";
import {
  choose,
  CompressedFrameDecoder,
  FrameCompressor,
  KIND_COMPRESSED,
  MAX_INFLATED,
  staysPlain,
  supported,
  ZSTD_D1,
  type Algorithm,
} from "../src/protocol/compression.js";
import { encodeDataFrame, encodeMessageFrame, FrameDecoder, LENGTH_PREFIX, type Frame } from "../src/protocol/frame.js";
import { FAKE, opId, startDaemon, text, tmpHome, until, TestClient } from "./helpers.js";

const BOTH: Algorithm[] = ["zstd-d1", "zstd", "deflate"];

function event(i: number): string {
  return JSON.stringify({ method: "thread/event", params: { threadId: `019b2c4e-aaaa-bbbb-cccc-00000000000${i % 7}`, seq: 1000 + i, event: { type: "itemUpdated", item: { id: `item-${i}`, text: `delta number ${i}` } } } });
}

function wrap(payload: Buffer): Buffer {
  const head = Buffer.alloc(LENGTH_PREFIX + 1);
  head.writeUInt32LE(payload.length + 1, 0);
  head[LENGTH_PREFIX] = KIND_COMPRESSED;
  return Buffer.concat([head, payload]);
}

/** Every frame `bytes` holds, decompressing 0x03 frames in order. */
async function decodeAll(decoder: CompressedFrameDecoder, bytes: Buffer): Promise<Frame[]> {
  decoder.push(bytes);
  const out: Frame[] = [];
  for (let f = decoder.next(); f; f = decoder.next()) {
    if (f.kind === "compressed") out.push(...(await decoder.inflate(f.payload)));
    else out.push(f);
  }
  return out;
}

function decoder(algorithm: Algorithm): CompressedFrameDecoder {
  const d = new CompressedFrameDecoder();
  d.enable(algorithm);
  return d;
}

test("compression: the first offered algorithm this runtime has is chosen", () => {
  assert.deepEqual(supported(), typeof zlib.createZstdCompress === "function" ? ["zstd-d1", "zstd", "deflate"] : ["deflate"]);
  assert.ok(ZSTD_D1, "the generated dictionary is intact");
  assert.equal(choose(["zstd-d1", "zstd"], ["zstd", "deflate"]), "zstd", "a Node whose zstd takes no dictionary skips zstd-d1");
  assert.equal(choose(["lz4", "deflate", "zstd"]), "deflate");
  assert.equal(choose(["zstd", "deflate"], ["deflate"]), "deflate", "an older Node without zstd falls back");
  assert.equal(choose(["lz4"]), null);
  assert.equal(choose("zstd"), null);
});

test("compression: many messages share one stream and round-trip in order", async () => {
  for (const algorithm of BOTH) {
    const enc = new FrameCompressor(algorithm);
    const dec = decoder(algorithm);
    let raw = 0;
    let wire = 0;
    for (let i = 0; i < 300; i++) {
      const frame = encodeMessageFrame(event(i));
      const out = await enc.encode([frame]);
      raw += frame.length;
      for (const part of out) {
        wire += part.length;
        assert.equal(part[LENGTH_PREFIX], KIND_COMPRESSED);
      }
      const bytes = Buffer.concat(out);
      // Split anywhere.
      const got = [...(await decodeAll(dec, bytes.subarray(0, 3))), ...(await decodeAll(dec, bytes.subarray(3)))];
      assert.deepEqual(got, [{ kind: "message", payload: Buffer.from(event(i)) }]);
    }
    assert.ok(wire * 4 < raw, `${algorithm}: ${wire} of ${raw} bytes`);
    enc.close();
    dec.close();
  }
});

test("compression: plain and compressed frames interleave; secrets and large frames stay plain", async () => {
  const secret = encodeMessageFrame(JSON.stringify({ id: 3, method: "request/respond", params: { answer: "hunter2" } }));
  assert.ok(staysPlain(secret));
  assert.ok(staysPlain(encodeMessageFrame(JSON.stringify({ id: 4, method: "tailnet/enroll", params: { hub: { secret: "00" } } }))), "the tailnet secret");
  assert.ok(staysPlain(encodeMessageFrame('{"id":1,"method":"desktop/entraSignIn"}')));
  assert.ok(staysPlain(encodeMessageFrame('{"id":1,"result":{"aadNonce":"private","accessToken":"private"}}')));
  assert.ok(!staysPlain(encodeMessageFrame(event(1))));
  // A fragment of an oversized message (stream 0) cannot be told apart from its method.
  assert.ok(staysPlain(encodeDataFrame(0, Buffer.from("\x00partial secret"))));
  assert.ok(!staysPlain(encodeDataFrame(7, Buffer.from("bytes"))));
  for (const algorithm of BOTH) {
    const enc = new FrameCompressor(algorithm);
    const big = encodeDataFrame(5, Buffer.alloc(1024 * 1024 - 100, 7));
    const out = await enc.encode([encodeMessageFrame(event(1)), secret, encodeDataFrame(9, Buffer.from("tty")), big, encodeMessageFrame(event(2))]);
    const wire = Buffer.concat([encodeMessageFrame("plain-before"), ...out]);
    assert.ok(wire.includes("hunter2"), "the secret is never in the shared context");
    const kinds = out.map((f) => f[LENGTH_PREFIX]);
    assert.deepEqual(kinds, [KIND_COMPRESSED, 0x01, KIND_COMPRESSED, 0x02, KIND_COMPRESSED]);
    const got = await decodeAll(decoder(algorithm), wire);
    assert.deepEqual(got.map((f) => (f.kind === "message" ? f.payload.toString().slice(0, 12) : `${f.stream}:${f.bytes.length}`)), [
      "plain-before", event(1).slice(0, 12), secret.subarray(5).toString().slice(0, 12), "9:3", `5:${1024 * 1024 - 100}`, event(2).slice(0, 12),
    ]);
    enc.close();
  }
});

test("compression: opaque data stays plain across async flushes, and the id can be reused", async () => {
  const tunnel = encodeDataFrame(257, Buffer.from("encrypted"));
  const preview = encodeDataFrame(1, Buffer.from("preview"));
  const before = encodeMessageFrame(event(1));
  const after = encodeMessageFrame(event(2));
  for (const algorithm of BOTH) {
    const enc = new FrameCompressor(algorithm);
    const dec = decoder(algorithm);
    enc.setOpaque(257, true);
    const pending = enc.encode([before, tunnel, preview, tunnel, after]);
    enc.setOpaque(257, false); // close while the first flush is pending
    const parts = [...await pending, ...await enc.encode([tunnel])];
    assert.deepEqual(parts.map(f => f[LENGTH_PREFIX]), [KIND_COMPRESSED, 2, KIND_COMPRESSED, 2, KIND_COMPRESSED, KIND_COMPRESSED]);
    const expected = new FrameDecoder().decode(Buffer.concat([before, tunnel, preview, tunnel, after, tunnel]));
    assert.deepEqual(await decodeAll(dec, Buffer.concat(parts)), expected);
    enc.close();
    dec.close();
  }
});

test("compression: refused unless agreed, bombs and torn frames are fatal", async () => {
  for (const algorithm of BOTH) {
    const enc = new FrameCompressor(algorithm);
    const [frame] = await enc.encode([encodeMessageFrame(event(1))]);
    assert.throws(() => new FrameDecoder().decode(frame!), /unknown frame kind 0x03/);
    const off = new CompressedFrameDecoder();
    off.push(frame!);
    assert.throws(() => off.next(), /unknown frame kind 0x03/);

    // Twice the largest inner frame, of zeros.
    const zeros = Buffer.alloc(2 * MAX_INFLATED);
    const dict = algorithm === "zstd-d1" ? { dictionary: ZSTD_D1! } : {};
    const bomb = algorithm !== "deflate"
      ? zlib.zstdCompressSync(zeros, { params: { [zlib.constants.ZSTD_c_windowLog]: 19, [zlib.constants.ZSTD_c_contentSizeFlag]: 0 }, ...dict } as zlib.ZstdOptions)
      : zlib.deflateRawSync(zeros, { finishFlush: zlib.constants.Z_SYNC_FLUSH }).subarray(0, -4);
    await assert.rejects(decodeAll(decoder(algorithm), wrap(bomb)), /past the limit/);
    if (algorithm !== "deflate") {
      // A window above 1 MiB is refused before anything is decompressed.
      const wide = zlib.zstdCompressSync(zeros, dict as zlib.ZstdOptions);
      await assert.rejects(decodeAll(decoder(algorithm), wrap(wide)), /too much memory/);
    }

    // A 0x03 frame that ends inside an inner frame.
    const whole = encodeMessageFrame("a whole message");
    const torn = algorithm !== "deflate"
      ? zlib.zstdCompressSync(whole.subarray(0, whole.length - 3), dict as zlib.ZstdOptions)
      : zlib.deflateRawSync(whole.subarray(0, whole.length - 3), { finishFlush: zlib.constants.Z_SYNC_FLUSH }).subarray(0, -4);
    await assert.rejects(decodeAll(decoder(algorithm), wrap(torn)), /inside an inner frame/);

    // A connection torn in the middle of a 0x03 frame yields nothing partial.
    const two = Buffer.concat(await enc.encode([encodeMessageFrame(event(1))]));
    const d = decoder(algorithm);
    await decodeAll(d, Buffer.concat(await new FrameCompressor(algorithm).encode([encodeMessageFrame(event(0))])));
    const partial = await decodeAll(d, two.subarray(0, two.length - 2));
    assert.deepEqual(partial, []);
    enc.close();
  }
});

test("compression: an older host gets plain frames; a newer one a compressed stream both ways, fresh on every connection", async () => {
  const home = tmpHome();
  const daemon = await startDaemon(home);
  try {
    // An older host offers nothing: no compression either way.
    const old = await TestClient.connect(daemon.socketPath);
    const oldInit = await old.initialize("c_old", "old-host");
    assert.equal(oldInit.compression, undefined);
    assert.deepEqual(await old.request("ping"), {});
    // The plain decoder refuses 0x03, so this reads only if every frame is plain.
    assert.ok(new FrameDecoder().decode(Buffer.concat(old.rawIn)).length >= 2);
    await old.close();

    for (let round = 0; round < 2; round++) {
      const c = await TestClient.connect(daemon.socketPath);
      const init = await c.initialize("c_new", "new-host", true, [], ["zstd-d1", "zstd", "deflate"]);
      assert.equal(init.compression, supported()[0]);
      // Requests go compressed; answers come back compressed.
      const started: any = await c.request("thread/start", { opId: opId(), instance: FAKE, cwd: home, input: text("/fake say hello compressed world") });
      // From the start of its journal: the turn may already be over (a subscription without a
      // position does not replay it).
      await c.request("thread/subscribe", { threadId: started.threadId, epoch: daemon.core.position(started.threadId).epoch, afterSeq: 0 });
      await c.waitEvent((e) => e.threadId === started.threadId && e.event.type === "turnCompleted", "turn completed");
      assert.deepEqual(await c.request("ping"), {});
      const wire = Buffer.concat(c.rawIn);
      const outer = new FrameDecoder();
      outer.push(wire);
      const kinds: number[] = [];
      for (let f = outer.nextOuter(true); f; f = outer.nextOuter(true)) kinds.push(f.kind === "compressed" ? 3 : f.kind === "message" ? 1 : 2);
      assert.equal(kinds[0], 1, "the initialize answer is plain");
      assert.ok(kinds.slice(1).every((k) => k === 3), `everything after it is compressed: ${kinds.join(",")}`);
      assert.ok(c.rawOut.length > 2);
      await c.close();
    }
  } finally {
    await daemon.stop("test");
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("compression: a broken 0x03 frame from the host closes the connection", async () => {
  const home = tmpHome();
  const daemon = await startDaemon(home);
  try {
    const c = await TestClient.connect(daemon.socketPath);
    await c.initialize("c_bad", "host", false, [], ["deflate"]);
    c.sendRaw(wrap(Buffer.from([0xff, 0xff, 0xff, 0x01, 0x02])));
    await c.waitClosed();
    await until(() => c.closed, "closed");
  } finally {
    await daemon.stop("test");
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("compression: every call returns exactly its own output, whatever the sizes", async () => {
  for (const algorithm of BOTH) {
    const enc = new FrameCompressor(algorithm);
    const dec = decoder(algorithm);
    let seed = 7;
    const rand = (n: number) => (seed = (seed * 1103515245 + 12345) >>> 0) % n;
    for (let i = 0; i < 400; i++) {
      // Text from a few bytes to 200 KB: large outputs overflow the stream's buffer.
      const size = [20, 300, 5_000, 70_000, 200_000][rand(5)]!;
      const payload = Array.from({ length: Math.ceil(size / 12) }, () => `w${rand(5000)} `).join("").slice(0, size);
      const wire = Buffer.concat(await enc.encode([encodeMessageFrame(payload)]));
      assert.deepEqual(await decodeAll(dec, wire), [{ kind: "message", payload: Buffer.from(payload) }], `${algorithm} #${i}`);
    }
    enc.close();
    dec.close();
  }
});
