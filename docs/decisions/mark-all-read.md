# mark-all-read

- **Status:** Proposed
- **Section:** Egui dialog and disclosure review (2026-12-03)

**Proposed (owner request, 2026-12-15; extends D169).** Add a global **Mark all as read** open-envelope (`mail-read`) icon button beside **New** in the sidebar top bar (and collapsed strip, Android top bar, and Commander) when any thread is unread, clearing the unseen mark on every thread including workers and collapsed groups in one `hub/view/setMany`. Add **Mark all as read** to the context menu of any sidebar grouping header (machine, project, worktree, Pinned, Offline, Muted, workers, discovered groups) that contains unread threads or threads with unread descendant workers, including while collapsed, clearing both the section's threads and their unread workers together.

## Reasoning

Clear unread state across the whole workspace or one sidebar grouping without opening each thread.

## Docs

[07](../07-ui.md#sidebar)
