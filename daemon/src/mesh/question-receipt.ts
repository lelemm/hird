import * as fs from "node:fs";
import * as path from "node:path";
import type { Persistence } from "../util/persist.js";

/** A target-local receipt owned by the thread, with no answer text or credentials. */
export interface QuestionReceipt {
  thread: string;
  answer: string;
}

function receiptPath(home: string, receipt: QuestionReceipt): string {
  if (!/^[a-f0-9]{32}$/.test(receipt.thread) || !/^[a-f0-9]{64}$/.test(receipt.answer)) {
    throw new Error("Invalid question receipt identity.");
  }
  return path.join(home, "threads", receipt.thread, `question-${receipt.answer}.ack`);
}

export function hasQuestionReceipt(home: string, receipt: QuestionReceipt): boolean {
  try {
    const stat = fs.lstatSync(receiptPath(home, receipt));
    if (!stat.isFile() || stat.size !== 0) throw new Error("Invalid question receipt.");
    return true;
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return false;
    throw error;
  }
}

/** Publish or reaffirm a receipt while the daemon owns the thread directory. */
export async function saveQuestionReceipt(home: string, receipt: QuestionReceipt, owner: Persistence): Promise<void> {
  hasQuestionReceipt(home, receipt); // Reject a corrupt existing name before publication.
  await owner.replace(receiptPath(home, receipt), "mesh question receipt", "");
}

/** Record only after the original waiter accepted the answer. Never recreate a deleted thread. */
export function recordQuestionReceipt(home: string, receipt: QuestionReceipt): void {
  const file = receiptPath(home, receipt);
  try {
    const fd = fs.openSync(file, "wx", 0o600);
    try { fs.fsyncSync(fd); }
    finally { fs.closeSync(fd); }
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "EEXIST" || !hasQuestionReceipt(home, receipt)) throw error;
  }
  if (process.platform !== "win32") {
    const dir = fs.openSync(path.dirname(file), "r");
    try { fs.fsyncSync(dir); }
    finally { fs.closeSync(dir); }
  }
}
