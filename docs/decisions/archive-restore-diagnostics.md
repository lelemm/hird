# Archive/Restore diagnostics

- **Status:** Confirmed
- **Section:** Egui dialog and disclosure review (2026-12-03)

**Confirmed by the owner, 2026-12-07.** Keep the WSL guest-only measurement and protocol metadata (P552), but omit the Windows backing-disk note from reviews, reports, and error copy. Space failures still say which checked volume blocked the operation.

## Reasoning

A successful archive should not look like it encountered a disk problem.

## Docs

[05](../05-threads.md#archive-and-delete-follow-the-family)
