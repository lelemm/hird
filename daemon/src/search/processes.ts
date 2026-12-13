import { fork, type ChildProcess } from "node:child_process";
import { setPriority } from "node:os";
import { Worker, parentPort, workerData } from "node:worker_threads";
import { fileURLToPath } from "node:url";
import type { TextSearchParams, TextSearchResult } from "../protocol/generated/types.js";
import { search } from "./query.js";
import { indexPath, sqlite } from "./store.js";
import type { Operation, Progress } from "./indexer.js";

type Reply<T> = { id: number; value: T; error?: string };

class Calls<T> {
  private seq = 0;
  private pending = new Map<number, { resolve(value: T): void; reject(error: Error): void }>();
  private failure?: Error;

  request(send: (id: number) => void) {
    return new Promise<T>((resolve, reject) => {
      if (this.failure) return reject(this.failure);
      const id = ++this.seq;
      this.pending.set(id, { resolve, reject });
      try { send(id); } catch (error) {
        this.pending.delete(id);
        reject(error);
      }
    });
  }

  receive = ({ id, value, error }: Reply<T>) => {
    const request = this.pending.get(id);
    this.pending.delete(id);
    if (error) request?.reject(new Error(error));
    else request?.resolve(value);
  };

  fail = (error: Error) => {
    this.failure = error;
    for (const call of this.pending.values()) call.reject(error);
    this.pending.clear();
  };
}

export class Writer {
  private calls = new Calls<Progress[]>();
  readonly child: ChildProcess;
  private closed: Promise<void>;

  constructor(bundle: string) {
    this.child = fork(bundle, ["search-indexer"], {
      execPath: process.execPath, execArgv: [], stdio: ["ignore", "ignore", "inherit", "ipc"],
      windowsHide: true, serialization: "advanced",
    });
    this.child.on("message", this.calls.receive);
    this.child.on("error", this.calls.fail);
    this.closed = new Promise(resolve => this.child.once("close", () => {
      this.calls.fail(new Error("indexer exited"));
      resolve();
    }));
    if (this.child.pid) {
      try { setPriority(this.child.pid, 19); }
      catch (error) { this.child.kill(); throw error; }
    }
  }

  send(job: Operation) {
    return this.calls.request(id => this.child.send({ id, job }, error => {
      if (error) this.calls.fail(error);
    }));
  }

  async stop() {
    const kill = setTimeout(() => this.child.kill("SIGKILL"), 2000);
    if (this.child.connected) this.child.send({ job: { op: "close" } }, () => {});
    await this.closed;
    clearTimeout(kill);
  }
}

export class Reader {
  private calls = new Calls<TextSearchResult>();
  private worker: Worker;
  constructor(bundle: string, home: string) {
    this.worker = new Worker(bundle, { execArgv: [], workerData: { searchHome: home } });
    this.worker.on("message", this.calls.receive);
    this.worker.on("error", this.calls.fail);
    this.worker.on("exit", () => this.calls.fail(new Error("search reader exited")));
  }

  query(params: TextSearchParams) {
    return this.calls.request(id => this.worker.postMessage({ id, params, started: Date.now() }));
  }

  stop() { return this.worker.terminate(); }
}

export async function runReader() {
  const { DatabaseSync } = await sqlite();
  const db = new DatabaseSync(indexPath(workerData.searchHome), { readOnly: true });
  parentPort!.on("message", ({ id, params, started }) => {
    try {
      parentPort!.postMessage({ id, value: search(db, params, started) });
    } catch (error) {
      parentPort!.postMessage({ id, error: (error as Error).message });
    }
  });
}

export const bundlePath = fileURLToPath(import.meta.url.endsWith(".mjs") ? import.meta.url : new URL("../main.js", import.meta.url));
