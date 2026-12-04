import { sha256Hex } from "../util/fsx.js";

/** Stable within a native turn so a later occurrence can update the journaled notice. */
export function hookGroupId(turnId: string, hook: string, reason: string): string {
  return `notice:hook-stop:${sha256Hex(JSON.stringify([turnId, hook, reason]))}`;
}
