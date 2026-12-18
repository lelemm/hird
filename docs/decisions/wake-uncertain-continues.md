# An unconfirmed wake does not end its schedule (wake-uncertain-continues)

- **Status:** Confirmed (owner, 2026-12-18)
- **Section:** Agent mesh — scheduled wakes (2026-12-17)

**What happened.** On 2026-12-17 two `wake_me_in(600, 60 / 100)` schedules on a Claude Code
thread in `bypassPermissions` ended at their first wake: "HIRD could not confirm whether the
scheduled wake reached the harness. The wake schedule ended." The wake never reached the
conversation.

**Root cause.** HIRD hands a wake to Claude Code (2.1.330 and later) as a peer message (the
`cross-session-message` envelope, `origin.kind: "peer"`, from `hird`) without a sender
permission class. Claude Code 2.1.332 holds a peer message that asserts no class when the
session bypasses permissions (`peer_message_hold`, cause `no-mode-asserted`; it expires unless
a person releases it) and the model never sees it. The provider reports the hold as
`InputOutcomeUnknown`, the core as `outcome_unknown`, and `Wakes.dispatch` ended the whole
schedule as *uncertain*. In a bypass session every wake took this path.

**Decision.**

1. **A thread's own wake carries the session's own permission class.** A scheduled wake and a
   limit-reset wake (P630) are HIRD's fixed words sent on the recipient's own behalf, so the
   Claude provider asserts the class the session itself runs in: `bypass` when Claude Code last
   reported `bypassPermissions`, `prompting` otherwise. Nothing else changes: an agent's message
   still carries its sender's class (or none), and other HIRD notices assert none, leaving
   Claude Code's inbound policy in force. A `crossSessionInbound: "hold"` setting still holds a
   wake; that is the user's choice.
2. **One unconfirmed handoff does not end a schedule.** When HIRD cannot confirm that a wake
   reached the harness, it records a warning in the thread naming the wake ("wake *k* of *N*"),
   never sends that wake again (invariant 10), and goes on to the next wake, due one interval
   after the unconfirmed one. The schedule ends as *uncertain* only when that was its last wake,
   when it is a limit-reset wake (it has only one), or when the previous wake was unconfirmed
   too: two unconfirmed handoffs in a row show a cause that is not passing, and the schedule
   stops instead of filling the thread with warnings. A confirmed wake resets the count.

**Why not retry the same wake.** It may already be in the conversation (Claude Code may have
queued it, or a held message may be released later); sending it again would be a blind retry.
The next wake is a separate occurrence the thread asked for, at its own time.
