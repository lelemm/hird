# thoughts-split-groups

- **Status:** Proposed
- **Section:** Egui dialog and disclosure review (2026-12-03)

**Thoughts never sit inside activity groupers (amends P752).** ***Proposed** (2026-12-15).* A visible `Reasoning` item (`Thought for Xs`, or reasoning with text) always stays outside `Block::Folded` and splits both script groups (P752) and folded activity runs. A silent thought shorter than `SILENT_THOUGHT_SHOWN_AFTER` (D148) produces no line and does not split. A lone script is a script group of one (`Ran 1 bash script`), except one that failed or was declined, which stays a line of its own so its outcome shows.

## Reasoning

Folding a thought into a group hid the agent's reasoning behind a count, and the group's text no longer matched what happened between its commands.

## Docs

[screens](../design/screens.md), [07](../07-ui.md)
