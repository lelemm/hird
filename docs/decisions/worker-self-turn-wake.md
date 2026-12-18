# worker-self-turn-wake

- **Status:** Confirmed by the owner, 2026-12-18 (revises P438)

**The report of a worker turn its own harness started wakes the parent.** Claude Code ends a
turn while a background task or monitor it started is still running, and starts a new turn by
itself when that work finishes. HIRD journals such a turn with the origin `harness`. When it
ends and the worker sent its parent no message during it, the turn report (P438) is a waking
notice: it starts a parent turn, under the parent orchestration's budget, like a report
reminder. Its id is `m_turn_report_wake_` followed by the same per-worker-and-turn hash, so it
is still deduplicated and an older target relays it as an ordinary passive notice.

Reports of every other turn stay passive, as P438 says: turns a person starts in the worker,
turns from the parent's messages, and harness turns in which the worker already messaged the
parent (that message woke it).

A `harness` turn does not count as a person acting in the worker: it keeps the worker's
current orchestration root and does not reset the root's human-activity clock.

## Reasoning

On the owner's machine a Claude worker ended its first turn with "the Monitor is watching
the builds", so its first-task result reached the parent early. Its later turns, each started
by Claude Code when the Monitor reported, ended with passive notices only, including the final
report. The parent, told the worker was still working, never woke to act on it.

## Docs

[10](../10-agent-mesh.md#when-a-worker-finishes-a-turn-p438-confirmed),
[03](../03-protocol.md)
