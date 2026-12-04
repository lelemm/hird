import { Duplex, Readable } from "node:stream";

const MIB = 1024 * 1024;
const STREAM_CHUNK = 16 * 1024;
const MAX_HTTP_HEAD = 64 * 1024;

/** Raw carrier plus worst-case string, parser and projected-copy workspace. */
export function decodeCharge(bytes: number): number { return 6 * bytes + 1024; }

export class DecodeBudget {
  private bytes = 0;
  private oversized = 0;
  private peak = 0;
  private blocked = 0;
  private readonly waiters = new Set<() => void>();

  constructor(private readonly ordinaryLimit = 64 * MIB) {}

  get progress() { return { bytes: this.bytes + this.oversized, peak: this.peak, blocked: this.blocked }; }

  fitsOrdinary(bytes: number): boolean { return decodeCharge(bytes) <= this.ordinaryLimit; }

  async reserve(bytes: number, signal: AbortSignal): Promise<() => void> {
    const size = decodeCharge(bytes);
    const large = !this.fitsOrdinary(bytes);
    let waiting = false;
    try {
      while (large ? this.oversized > 0 : this.bytes + size > this.ordinaryLimit) {
        if (signal.aborted) throw new Error("provider input closed while waiting for decode space");
        if (!waiting) {
          this.blocked++;
          waiting = true;
        }
        await new Promise<void>((resolve) => {
          const wake = () => {
            signal.removeEventListener("abort", wake);
            this.waiters.delete(wake);
            resolve();
          };
          this.waiters.add(wake);
          signal.addEventListener("abort", wake, { once: true });
        });
      }
      if (signal.aborted) throw new Error("provider input closed");
      if (large) this.oversized += size;
      else this.bytes += size;
      this.peak = Math.max(this.peak, this.bytes + this.oversized);
    } finally {
      if (waiting) this.blocked--;
    }
    let released = false;
    return () => {
      if (released) return;
      released = true;
      if (large) this.oversized -= size;
      else this.bytes -= size;
      for (const wake of this.waiters) wake();
    };
  }
}

class ByteReader {
  private chunk?: Buffer;
  private readonly iterator: AsyncIterator<Buffer>;

  constructor(readable: Readable) {
    this.iterator = readable[Symbol.asyncIterator]();
  }

  async take(maximum: number): Promise<Buffer | undefined> {
    while (this.chunk === undefined || this.chunk.length === 0) {
      const read = await this.iterator.next();
      if (read.done) return undefined;
      this.chunk = Buffer.isBuffer(read.value) ? read.value : Buffer.from(read.value);
    }
    const part = this.chunk.subarray(0, maximum);
    this.chunk = this.chunk.subarray(part.length);
    return part;
  }

  async bytes(count: number): Promise<Buffer> {
    let first = await this.take(count);
    if (first?.length === count) return first;
    const parts: Buffer[] = [];
    while (first) {
      parts.push(first);
      count -= first.length;
      if (count === 0) return Buffer.concat(parts);
      first = await this.take(count);
    }
    throw new Error("provider closed during a carrier");
  }
}

/** Reserves the whole declared WebSocket message before handing its payload to ws. */
export class WebSocketInput {
  readonly stream: Duplex;
  private readonly pending: { release(): void; received(): void }[] = [];
  private readonly reserved = new Set<() => void>();
  private readonly closed = new AbortController();
  private readGate?: (payloadBytes: number, signal: AbortSignal) => Promise<void>;

  constructor(source: Duplex, private readonly budget: DecodeBudget, private readonly maximum: number) {
    const output = Readable.from(this.frames(source), { objectMode: false, highWaterMark: STREAM_CHUNK });
    this.stream = Duplex.from({ readable: output, writable: source });
    // ws releases its connection on socket close. The readable side of a composed
    // Duplex can end after the raw socket closes without closing the composed socket.
    output.once("end", () => this.stream.destroy());
    this.stream.once("close", () => this.releaseAll());
    source.once("close", () => {
      if (!source.readableEnded) {
        this.releaseAll();
        this.stream.destroy();
      }
    });
  }

  takeMessageCredit(): () => void {
    const next = this.pending.shift();
    if (!next) throw new Error("Codex decoded an unreserved message");
    next.received();
    this.reserved.delete(next.release);
    return next.release;
  }

  setReadGate(gate: (payloadBytes: number, signal: AbortSignal) => Promise<void>): void { this.readGate = gate; }

  private releaseAll(): void {
    this.closed.abort();
    for (const release of this.reserved) release();
    this.reserved.clear();
    for (const next of this.pending.splice(0)) next.received();
  }

  private expectMessage(release: () => void): Promise<void> {
    return new Promise((received) => this.pending.push({ release, received }));
  }

  private async *frames(source: Duplex): AsyncGenerator<Buffer> {
    const reader = new ByteReader(source);
    const delimiter = [13, 10, 13, 10];
    const head = Buffer.alloc(MAX_HTTP_HEAD);
    let matched = 0;
    let end = 0;
    for (; end < head.length; end++) {
      const byte = (await reader.bytes(1))[0]!;
      head[end] = byte;
      matched = byte === delimiter[matched] ? matched + 1 : byte === delimiter[0] ? 1 : 0;
      if (matched === delimiter.length) break;
    }
    if (matched !== delimiter.length) throw new Error("Codex WebSocket handshake is too large");
    const response = head.subarray(0, end + 1);
    yield response;
    if (!response.toString("latin1", 0, 16).startsWith("HTTP/1.1 101")) return;

    let fragmented: { bytes: number; release: () => void } | undefined;
    for (;;) {
      const first = await reader.take(1);
      if (!first) return;
      const second = await reader.bytes(1);
      const flags = first[0]!;
      const kind = flags & 15;
      const fin = (flags & 128) !== 0;
      let receipt: Promise<void> | undefined;
      let length = second[0]! & 127;
      let extension: Buffer | undefined;
      if (length === 126) {
        extension = await reader.bytes(2);
        length = extension.readUInt16BE();
      } else if (length === 127) {
        extension = await reader.bytes(8);
        const size = extension.readBigUInt64BE();
        if (size > BigInt(this.maximum)) throw new Error("Codex carrier exceeds its supported size");
        length = Number(size);
      }
      // ws validates the full protocol. Reject flags that would invalidate the accounting
      // before passing them on, including compressed or masked frames from a native server.
      if ((flags & 112) !== 0 || (second[0]! & 128) !== 0 || length > this.maximum) throw new Error("invalid Codex WebSocket carrier");
      if (kind === 1 || kind === 2) {
        if (fragmented) throw new Error("Codex interrupted a fragmented message");
        await this.readGate?.(fin ? length : this.maximum, this.closed.signal);
        const release = await this.budget.reserve(fin ? length : this.maximum, this.closed.signal);
        this.reserved.add(release);
        if (fin) receipt = this.expectMessage(release);
        else fragmented = { bytes: length, release };
      } else if (kind === 0) {
        if (!fragmented || fragmented.bytes + length > this.maximum) throw new Error("invalid Codex fragmented message");
        fragmented.bytes += length;
        if (fin) {
          receipt = this.expectMessage(fragmented.release);
          fragmented = undefined;
        }
      } else if (kind < 8 || kind > 10 || !fin || length > 125) {
        throw new Error("invalid Codex WebSocket control frame");
      }
      yield extension ? Buffer.concat([first, second, extension]) : Buffer.concat([first, second]);
      for (let left = length; left > 0;) {
        const chunk = await reader.take(Math.min(STREAM_CHUNK, left));
        if (!chunk) throw new Error("Codex closed during a WebSocket payload");
        left -= chunk.length;
        yield chunk;
      }
      await receipt;
    }
  }
}

function sdkForwards(frame: { type?: string; subtype?: string; sdk_host_only?: boolean }): boolean {
  const { type, subtype } = frame;
  return !!type && type !== "control_request" && type !== "control_response" && type !== "control_cancel_request"
    && type !== "keep_alive" && type !== "transcript_mirror"
    && !(type === "system" && subtype === "session_state_changed" && frame.sdk_host_only);
}

/** The Agent SDK reads stdout independently of its public iterator. Keep that buffer charged. */
export class ClaudeStdoutInput {
  readonly stream: Readable;
  private readonly pending: { type: string; release(): void }[] = [];
  private readonly closed = new AbortController();

  constructor(source: Readable, private readonly budget: DecodeBudget, private readonly maximum: number,
    private readonly waitUntilReadable: (payloadBytes?: number, signal?: AbortSignal) => Promise<void>) {
    this.stream = Readable.from(this.lines(source), { objectMode: false, highWaterMark: STREAM_CHUNK });
    this.stream.once("close", () => {
      if (!this.stream.readableEnded) this.close();
    });
    source.once("error", (error) => this.stream.destroy(error));
  }

  consumed(type: string): void {
    const head = this.pending[0];
    if (!head || head.type !== type) throw new Error(`Claude SDK changed the order of provider stdout messages (${type})`);
    this.pending.shift();
    head.release();
  }

  close(): void {
    this.closed.abort();
    for (const next of this.pending.splice(0)) next.release();
  }

  private async *lines(source: Readable): AsyncGenerator<Buffer> {
    const reader = new ByteReader(source);
    let carry: Buffer | undefined;
    for (;;) {
      await this.waitUntilReadable(undefined, this.closed.signal);
      let chunk = carry?.length ? carry : await reader.take(STREAM_CHUNK);
      if (!chunk) return;
      // NDJSON has no declared length. Use the single maximum-carrier slot to find its
      // newline, then hand a charge for the actual size to the consumer.
      let release = await this.budget.reserve(this.maximum, this.closed.signal);
      let transferred = false;
      try {
        const parts: Buffer[] = [];
        let size = 0;
        carry = undefined;
        while (chunk) {
          const end = chunk.indexOf(10);
          const part = end < 0 ? chunk : chunk.subarray(0, end + 1);
          size += part.length;
          if (size > this.maximum) throw new Error("Claude stdout carrier exceeds its supported size");
          parts.push(part);
          if (end >= 0) {
            carry = chunk.subarray(end + 1);
            break;
          }
          chunk = await reader.take(STREAM_CHUNK);
        }
        await this.waitUntilReadable(size, this.closed.signal);
        if (this.budget.fitsOrdinary(size) && !this.budget.fitsOrdinary(this.maximum)) {
          const sized = await this.budget.reserve(size, this.closed.signal);
          release();
          release = sized;
        }
        const line = parts.length === 1 ? parts[0]! : Buffer.concat(parts, size);
        let frame: { type?: string; subtype?: string; sdk_host_only?: boolean } | undefined;
        try { frame = JSON.parse(line.toString("utf8")) ?? undefined; }
        catch { /* The SDK ignores non-JSON stdout. Preserve that behavior. */ }
        if (frame && sdkForwards(frame)) {
          this.pending.push({ type: frame.type!, release });
          transferred = true;
        }
        yield line;
        // Allow the SDK reader to dispatch control callbacks while this charge still exists.
        if (!transferred) await new Promise<void>((resume) => setImmediate(resume));
      } finally {
        if (!transferred) release();
      }
    }
  }
}
