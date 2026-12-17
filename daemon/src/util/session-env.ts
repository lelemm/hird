// The login session that started hirdd is not the session its children run in.
//
// `hirdd serve` is started by whichever connection reached the target first (an SSH session from
// the hub, a WSL shell, a local shell) and outlives it. The variables that describe that one
// session (`SSH_CONNECTION`, `SSH_CLIENT`, `SSH_TTY`) would otherwise reach every harness, terminal
// and `!` command for as long as the daemon runs, long after the session ended. Tools read them to
// decide where they run: Antigravity (`agy`) keeps its sign-in in a different store when it sees
// an SSH session, so an account signed in at the desktop looked signed out once the hub reached
// the PC over SSH.

/** Variables that describe the connection that started hirdd, not the user's environment. */
export const CONNECTION_SESSION_VARS = ["SSH_CONNECTION", "SSH_CLIENT", "SSH_TTY"] as const;

/** Removes the starting connection's session variables. Returns the names it removed. */
export function forgetStartingSession(env: NodeJS.ProcessEnv = process.env): string[] {
  const removed: string[] = [];
  for (const name of CONNECTION_SESSION_VARS) {
    if (name in env) {
      delete env[name];
      removed.push(name);
    }
  }
  return removed;
}
