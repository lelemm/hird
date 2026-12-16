# A fresh `agy acp` after `agy` updates itself

- **Status:** Proposed
- **Section:** Providers

**Proposed (2026-12-16).** When the `agy` executable has been replaced since the current
`agy acp --process-per-session` front started (its device, inode, size or modification time
changed), or a session open fails because the session's worker cannot be started from a missing
executable, `AgyProvider` stops sending new sessions to that front and starts a fresh one.
Sessions that are quiet in the old front are closed and resume in the new one on next use;
sessions that are busy (running turn, pending question or approval, background command) finish
in the old front, which is closed after its last session closes. A session-opening request
(`session/new`, `session/resume`, `session/load`, `session/fork`) that failed that way is sent
once more to the fresh front; a second failure reaches the user as before. While a busy session
finishes, two `agy acp` processes of the same instance may run at once.

## Reasoning

`agy` updates itself: it renames the running binary to `agy.<n>.old` and later deletes it. A
front started before that keeps starting workers from the deleted path, so every thread that
needs a new worker failed with `fork/exec …agy.<n>.old: no such file or directory` until hirdd
restarted (seen 2026-12-16, 1.5.30 → 1.5.32). The front is hirdd's own child, not a shared
daemon, so replacing it is not the harness restart invariant 11 reserves for the user; doing it
only for new sessions interrupts nothing. The single resend is not a blind retry
(invariant 10): the failed request opened no session and sent no prompt.

## Docs

[04](../04-providers.md#backend-selection), [Harness surfaces](../research/harness-surfaces.md#antigravity-cli-agy-acp-verified-2026-12-14)
