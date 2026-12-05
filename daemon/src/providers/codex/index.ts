// The Codex provider kind (`codex`). See provider.ts.

import * as os from "node:os";
import * as path from "node:path";
import type { ProviderContext, ProviderFactory } from "../types.js";
import { CodexProvider, storeKey } from "./provider.js";

export { CodexProvider, CODEX_MODES, type CodexThreadSetup, type CodexThreadSetupHook, type CodexThreadSetupRequest, type CodexOptions } from "./provider.js";

export const CODEX_KIND = "codex";

/**
 * The factory. Every target has an implicit default Codex instance (the standard
 * `~/.codex` daemon) unless `HIRD_CODEX_PROVIDER=0` — tests set that so they never probe, or
 * start, a real Codex.
 */
export const codexProviderFactory: ProviderFactory = {
  kind: CODEX_KIND,
  implicit: (env) => env.HIRD_CODEX_PROVIDER !== "0",
  create(ctx: ProviderContext): CodexProvider {
    const env = ctx.config.env ?? {};
    return new CodexProvider(ctx, {
      socket: ctx.config.endpoint?.socket ?? null,
      env,
      baseEnv: ctx.env,
    });
  },
  // The harness home (P300) is `CODEX_HOME`: the daemon's socket, store and sign-in follow it.
  home: {
    variable: "CODEX_HOME",
    defaultHome: (env) => path.join(env.HOME ?? env.USERPROFILE ?? os.homedir(), ".codex"),
    storeKey,
  },
};
