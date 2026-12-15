// The Antigravity (AGY) provider kind (`agy`). Drives `agy acp` (ACP v1 over stdio).

import type { ProviderContext, ProviderFactory } from "../types.js";
import { AGY_EXECUTABLE_VAR, AGY_HOME_VAR, agyChildEnv, defaultAgyHome, findAgyExecutable } from "./acp.js";
import {
  AGY_IDLE_MS_VAR,
  AGY_KIND,
  AGY_MAX_LIVE_VAR,
  AgyProvider,
  agyStoreKey,
  DEFAULT_AGY_IDLE_MS,
  DEFAULT_AGY_MAX_LIVE,
  type AgyProviderOptions,
} from "./provider.js";

export { AGY_KIND, AgyProvider, agyStoreKey, type AgyProviderOptions };
export { AGY_EXECUTABLE_VAR, AGY_HOME_VAR, defaultAgyHome, findAgyExecutable } from "./acp.js";

function intVar(v: string | undefined, fallback: number): number {
  const n = v === undefined ? Number.NaN : Number.parseInt(v, 10);
  return Number.isFinite(n) && n >= 0 ? n : fallback;
}

/**
 * The Antigravity provider factory. An implicit default instance exists when `agy` can be found
 * from the daemon's environment and `HIRD_AGY_PROVIDER` is not `0`.
 */
export const agyProviderFactory: ProviderFactory = {
  kind: AGY_KIND,
  implicit: (env) => env.HIRD_AGY_PROVIDER !== "0" && findAgyExecutable(env) !== null,
  create(ctx: ProviderContext): AgyProvider {
    const cfg = ctx.config.env ?? {};
    const base = ctx.env;
    const merged = { ...base, ...cfg };
    const executable = findAgyExecutable(merged, cfg[AGY_EXECUTABLE_VAR] ?? null);
    const homeDir = cfg[AGY_HOME_VAR] && cfg[AGY_HOME_VAR]!.length > 0
      ? cfg[AGY_HOME_VAR]!
      : base[AGY_HOME_VAR] && base[AGY_HOME_VAR]!.length > 0
        ? base[AGY_HOME_VAR]!
        : defaultAgyHome(merged);
    return new AgyProvider({
      executable,
      env: agyChildEnv(base, cfg, executable),
      homeDir,
      stateDir: ctx.stateDir,
      idleMs: intVar(cfg[AGY_IDLE_MS_VAR] ?? base[AGY_IDLE_MS_VAR], DEFAULT_AGY_IDLE_MS),
      maxLive: intVar(cfg[AGY_MAX_LIVE_VAR] ?? base[AGY_MAX_LIVE_VAR], DEFAULT_AGY_MAX_LIVE) || DEFAULT_AGY_MAX_LIVE,
      storeToolImage: ctx.storeToolImage,
      log: ctx.log,
    });
  },
  home: {
    variable: AGY_HOME_VAR,
    defaultHome: defaultAgyHome,
    storeKey: agyStoreKey,
  },
};
