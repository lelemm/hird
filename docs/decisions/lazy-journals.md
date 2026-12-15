# `lazy-journals` — journals on demand

- **Status:** Proposed
- **Section:** Egui dialog and disclosure review (2026-12-03)

**Proposed (owner request via the performance review, 2026-12-15).** `hirdd` keeps a thread's journal records in memory only while the thread is in use: a running turn, an open request, a subscriber, a write, maintenance or a pending projection. A journal sealed by a clean stop whose seal still matches its files opens with only its metadata, cursors and request checkpoints; its records are read on first use. Start reads the last turn boundary from the end of the file, not the whole journal. An idle journal drops its records after 60 s unused, or sooner beyond 16 idle resident journals, least recently used first (`journalIdleMs`, `journalResidentMax`); dropping writes nothing and keeps the same journal object, epoch and positions. A reread checks the file's identity; a change it did not make fences the epoch. Unclean starts and Windows (which fences on every open) still open every journal in full at start and drop idle ones later. A sealed journal's unreadable or invalid records are reported when it is first read, not at start.

## Reasoning

Resident memory grew with every thread's history (measured: 732 threads, 352 MB of journals, 671 MB RSS against a 60 MB idle budget).

## Docs

[02](../02-architecture.md#footprint-budget), [03](../03-protocol.md#journal-and-replay)
