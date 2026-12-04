export type ProcessPresence = { state: "alive" } | { state: "gone" } | { state: "unknown"; error: unknown };

/** Preserve uncertainty. Only a definite ESRCH proves absence. */
export function inspectProcessPresence(pid: number): ProcessPresence {
  try {
    process.kill(pid, 0);
    return { state: "alive" };
  } catch (error) {
    const code = (error as NodeJS.ErrnoException).code;
    if (code === "ESRCH") return { state: "gone" };
    if (code === "EPERM") return { state: "alive" };
    return { state: "unknown", error };
  }
}
