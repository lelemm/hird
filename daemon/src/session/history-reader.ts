// Full-history scans share one admission lane per daemon, independently of live
// provider events, questions and control RPCs. No retry is performed here.
import type { Item } from "../protocol/generated/types.js";
import type { HarnessProvider, NativeId } from "../providers/types.js";
import { recordTime } from "../util/load.js";

export class HistoryReader {
  private tail: Promise<void> = Promise.resolve();
  private queued = 0;
  private active = 0;

  get load() { return { queued: this.queued, active: this.active }; }

  async readInto(provider: HarnessProvider, native: NativeId, into: Item[]): Promise<void> {
    const previous = this.tail;
    let release!: () => void;
    this.tail = new Promise<void>(resolve => { release = resolve; });
    this.queued++;
    const queuedAt = performance.now();
    await previous;
    this.queued--;
    this.active++;
    recordTime("history scan queue", queuedAt);
    const start = performance.now();
    try {
      if (provider.historyPages) {
        for await (const page of provider.historyPages(native)) {
          for (const item of page) into.push(item);
        }
        return;
      }
      let cursor: string | null | undefined = null;
      for (let i = 0; i < 100000; i++) {
        const page = await provider.readThread(native, { cursor });
        for (const item of page.items) into.push(item);
        cursor = page.cursor;
        if (!cursor) return;
      }
    } finally {
      recordTime("history scan", start);
      this.active--;
      release();
    }
  }
}
