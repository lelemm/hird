# `open-thread-slow-disk` — opening a thread does not wait on the disk's backlog

- **Status:** Proposed
- **Section:** Egui dialog and disclosure review (2026-12-03)

**Proposed (owner request, 2026-12-15).** (1) The first `thread/read` of a thread no longer waits for the thread's provider events still being handled. Each of them waits for its own journal sync before the next is handled, so on a slow disk a busy turn builds a backlog, and the read waited for all of it (measured with 150 ms syncs and a turn of tool calls: 5.4 s → 150 ms). Those events are journaled after the page's position and reach the subscriber live. Only a projection that merges the harness's own history (an incomplete journal, a provider gap, a wake without its opening) still waits for them, so an item is not taken from the harness while its event is in flight. The read, and the projection, wait only for the journal entries reserved when they started to be published (`Journal.drainReserved`), not for the append queue to be empty, which a turn that keeps appending can re-arm with every sync. Everything published before the read is still in its page. (2) A journal whose records are not in memory (`lazy-journals`) is read for `thread/read`, `thread/subscribe` and projections off the event loop (`Journal.preload`: asynchronous `lstat`/`readFile`/`lstat`); only the parse runs on the loop. The bytes are used only if the replay file's identity still matches and there is no fallback file; otherwise the synchronous read runs as before, and a file another program changed still fences the epoch. (3) Frequent small state files stop calling `fsync` on the event loop: Claude Code's `claude/threads.json` (saved at every turn start) and `keep.json` go through the persistence queue in submission order. Callers that answered after a durable save still await it; the two that cannot wait (an attachment folder learned while building a query, a plan-mode exit the harness reports) queue it and log a failure. Codex's state file, Claude Code's child-process record, journal metadata and request checkpoints stay synchronous: their order against other writes is part of recovery.

## Reasoning

On a disk under pressure (`hirdd-load.txt`: journal fsync p99 8.4 s, max 19.6 s; synchronous fsyncs up to 7.5 s on the event loop; a host message waited up to 25 s before dispatch) opening a running thread stayed on "Loading conversation…" while the history scan itself took at most 1.5 s. Provider events are still handled one sync at a time; batching their syncs would shorten the backlog itself, but their order against request and turn barriers is part of recovery and is left for a separate change.

## Docs

[02](../02-architecture.md#footprint-budget), [03](../03-protocol.md#journal-and-replay)
