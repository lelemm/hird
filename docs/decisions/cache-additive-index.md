# Additive cache index (`cache-additive-index`)

- **Status:** Proposed
- **Section:** Egui dialog and disclosure review (2026-12-03)

**Proposed (2026-12-15).** The hub creates `threads_by_update` (`threads (target_id, updated_at DESC, thread_id)`) with `CREATE INDEX IF NOT EXISTS` when it opens the cache, without bumping `CACHE_SCHEMA`: an index changes no row, an older hub and the window's read-only handle ignore it, so the cache is not dropped for it. Paged listings and searches read through it.

## Reasoning

A window's packed listing read and sorted a target's whole index for every page; dropping every user's cache to add an index would cost a full resync for nothing.

## Docs

[05](../05-threads.md#cache--disposable), [02](../02-architecture.md)
