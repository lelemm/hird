# sticky-group-headers

- **Status:** Proposed
- **Section:** Egui dialog and disclosure review (2026-12-03)

**Proposed (owner request, 2026-12-15).** Open chat message groupers — finished-turn **Worked for** summaries, opened activity-run folds (`N steps · …`), opened script groups (`Ran N <lang> scripts`, P752), and expanded **Changed N files** diff groups — stick to the top of the transcript viewport (`position: sticky`) while scrolling through their collapsible body, stacking an open inner run beneath an open **Worked for** header and sliding off normally once the group's body ends. A failed turn pins only its **Worked for** line; its error scrolls with the content. A turn's work ends before its **Changed N files** footer, including diffs grouped under it. Clicking a pinned header collapses its group and anchors the collapsed row in place. Egui computes the spans from its blocks (`hird_core::turns::open_groups`); Android computes the same spans from the projected rows (`workedGroup` from the view controller, `foldRun`, the turn's diff rows).

## Reasoning

Long opened groups scrolled their header (and **Hide** toggle) off screen, making it unclear which group was open or where to close it.

## Docs

[07](../07-ui.md#thread-view)
