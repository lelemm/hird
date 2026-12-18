# Thread tags

- **Status:** Proposed
- **Section:** Sidebar and thread preferences (2026-12-17)

**Owner request (2026-12-17); proposed implementation.** Threads can wear the user's tags.
A tag has a custom name, a colour and a description. There is **one list of tags** for the
hub — never scoped per project, machine or target (owner, 2026-12-17). The sidebar can group by
tag.

- The hub keeps the tag list and each thread's tag ids in its durable store beside pin and mute
  (D92): `hub/tags/get`, `hub/tags/put` (create or change, by a window-made id),
  `hub/tags/delete` (every thread loses the tag; the changed threads go out as
  `hub/view/changed`), `hub/tags/changed`, and `tags` on `hub/view/set` / `setMany` entries
  (the whole list; ids the hub does not know are dropped). The daemon never hears of tags.
- A tagged thread is kept by the user (`thread/keep`): discovery caps do not cut it.
- Group by **Tag** stands alone (it clears machine, project and worktree, and they clear it):
  one section per tag in list order, then *No tag*; a thread with several tags is listed under
  each.
- Tags are put on from the thread menu's **Tags…** and the selection's **Tag selected (n)…**;
  made, changed and deleted in Settings → **Tags**. Rows show their tags as colour dots.
- Both have a fuzzy **Filter** (owner, 2026-12-17). The dialog opens on it and is driven from
  the keyboard: ↑ ↓ move, Space ticks, Enter saves. The dialog descriptor's filtered list gains a
  checklist mode (`checks`, `dots`) for it.

## Reasoning

The project and worktree groupings say where a thread works, not what it is for. Tags let the
user file threads across machines and projects by their own categories (review, blocked,
later…), and grouping by tag turns those categories into the sidebar's sections. Keeping tags
host-side, like pin and mute, makes them work for every harness without a capability and keeps
them out of the target. One list avoids the same tag meaning different things on two machines.

## Docs

[Tags](../05-threads.md#tags) · [Sidebar grouping](../05-threads.md#sidebar-grouping)
