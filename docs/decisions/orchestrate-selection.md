# Orchestrate the selected threads (orchestrate-selection)

- **Status:** Proposed
- **Section:** Agent mesh (2026-12-17)

**Proposed (owner request, 2026-12-17).** With two or more threads selected in the sidebar, the
selection's menu offers **Orchestrate these agents (N)…** (on Android, first in the selection's
⋯ sheet). It opens a new-thread draft — the user picks the project, harness, model and mode as
for any new thread — whose composer already holds an editable brief: what to coordinate, how
(read each thread first, split the work so it does not overlap, introduce agents to each other,
wait for results, ask before anything destructive) and the list of the selected threads, each
by title, exact HIRD address, machine, folder and branch. When every selected thread is in one
project, the draft starts in that project.

**The selected threads become the new thread's contacts, not its workers** (the owner's choice).
Making them workers would set their `spawnedBy`: they would leave the sidebar for the
orchestrator's Workers (D171), its messages would carry the user's authority (P442), and mode
changes would cascade over them (P356). As contacts (`peers`, **In contact with**) they stay
where they are, keep their own Agents setting, and treat the orchestrator's messages as input
from another agent.

`thread/start` takes an optional `peers` list (at most 64 addresses). `hirdd` starts the thread
as usual, then records each address as its contact — and, for a thread on the same target, the
reverse — as a first message between them would. A malformed address or the thread itself is
skipped; failing to record contacts never fails the start. A `hirdd` that predates the field
ignores it, which is harmless: the contacts form when the orchestrator first messages them.
