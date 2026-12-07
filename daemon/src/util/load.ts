// Bounded, process-local measurements. Keys are operation classes, never paths, IDs or payloads.
import { monitorEventLoopDelay } from "node:perf_hooks";

const MAX_SERIES = 512;
const BUCKETS = 32;

class Duration {
  private readonly buckets = new Float64Array(BUCKETS);
  count = 0;
  totalMs = 0;
  maxMs = 0;

  add(ms: number): void {
    const microseconds = Math.max(1, ms * 1000);
    const bucket = Math.min(BUCKETS - 1, Math.ceil(Math.log2(microseconds)));
    this.buckets[bucket]!++;
    this.count++;
    this.totalMs += ms;
    this.maxMs = Math.max(this.maxMs, ms);
  }

  private percentile(p: number): number {
    const threshold = Math.ceil(this.count * p);
    let count = 0;
    for (let i = 0; i < BUCKETS; i++) {
      count += this.buckets[i]!;
      if (count >= threshold) return Math.min((2 ** i) / 1000, this.maxMs);
    }
    return this.maxMs;
  }

  line(): string {
    return `count=${this.count} total=${this.totalMs.toFixed(1)} ms p50=${this.percentile(0.50).toFixed(3)} p95=${this.percentile(0.95).toFixed(3)} p99=${this.percentile(0.99).toFixed(3)} max=${this.maxMs.toFixed(3)} ms`;
  }
}

function capped<T>(map: Map<string, T>, key: string, create: () => T): T {
  let value = map.get(key);
  if (value) return value;
  // Many method names can arrive from a peer. Overflow has a fixed, separate slot.
  if (map.size >= MAX_SERIES) key = "other";
  value = map.get(key);
  if (value) return value;
  value = create();
  map.set(key, value);
  return value;
}

const times = new Map<string, Duration>();
const traffic = new Map<string, { count: number; bytes: number }>();
const counts = new Map<string, { count: number }>();

export function recordTime(key: string, since: number): void {
  capped(times, key, () => new Duration()).add(performance.now() - since);
}

export function recordBytes(key: string, bytes: number): void {
  const metric = capped(traffic, key, () => ({ count: 0, bytes: 0 }));
  metric.count++;
  metric.bytes += bytes;
}

export function recordCount(key: string): void {
  capped(counts, key, () => ({ count: 0 })).count++;
}

function loopLine(loop: ReturnType<typeof monitorEventLoopDelay>): string {
  if (loop.count === 0) return "event loop delay: no samples";
  const ms = (ns: number) => (ns / 1e6).toFixed(1);
  return `event loop delay ms: p50=${ms(loop.percentile(50))} p95=${ms(loop.percentile(95))} p99=${ms(loop.percentile(99))} max=${ms(loop.max)}`;
}

export function monitorLoad(log: (line: string) => void, dump: (lines: string[]) => void) {
  const loop = monitorEventLoopDelay({ resolution: 10 });
  loop.enable();
  let previous = loopLine(loop);
  let utilisation = performance.eventLoopUtilization();
  let cpu = process.cpuUsage();
  let pageFaults = process.resourceUsage().majorPageFault;
  let resources = "no completed sample";
  const disk = new Map<string, number>();
  const lines = () => [
    `previous 10 s: ${previous}`,
    `current window: ${loopLine(loop)}`,
    `previous 10 s process: ${resources}`,
    ...[...times].map(([name, value]) => `${name}: ${value.line()}`),
    ...[...traffic].map(([name, value]) => `${name}: count=${value.count} bytes=${value.bytes}`),
    ...[...counts].map(([name, value]) => `${name}: count=${value.count}`),
  ];
  const timer = setInterval(() => {
    previous = loopLine(loop);
    const nextUtilisation = performance.eventLoopUtilization();
    const used = performance.eventLoopUtilization(nextUtilisation, utilisation).utilization;
    utilisation = nextUtilisation;
    const consumed = process.cpuUsage(cpu);
    cpu = process.cpuUsage();
    const nextPageFaults = process.resourceUsage().majorPageFault;
    const memory = process.memoryUsage();
    resources = `event loop utilisation=${(used * 100).toFixed(1)}% user CPU ms=${(consumed.user / 1000).toFixed(1)} system CPU ms=${(consumed.system / 1000).toFixed(1)} RSS bytes=${memory.rss} heap used bytes=${memory.heapUsed} heap total bytes=${memory.heapTotal} external bytes=${memory.external} array buffers bytes=${memory.arrayBuffers} major page faults=${nextPageFaults - pageFaults}`;
    pageFaults = nextPageFaults;
    const top = [...times].filter(([name]) => name.startsWith("sync fsync ")).map(([name, metric]) => {
      const elapsed = metric.totalMs - (disk.get(name) ?? 0);
      disk.set(name, metric.totalMs);
      return { name, elapsed };
    });
    if (loop.count > 0 && loop.max > 100e6) {
      const stores = top.sort((a, b) => b.elapsed - a.elapsed).slice(0, 3)
        .map(({ name, elapsed }) => `${name}=${elapsed.toFixed(1)} ms`).join(", ");
      log(`load (10 s): ${previous}; ${stores}`);
    }
    loop.reset();
    dump(lines());
  }, 10_000);
  timer.unref();
  return {
    lines,
    stop: () => { clearInterval(timer); loop.disable(); },
  };
}
