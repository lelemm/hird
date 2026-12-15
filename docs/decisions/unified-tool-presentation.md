# unified-tool-presentation

- **Status:** Proposed
- **Section:** Egui dialog and disclosure review (2026-12-03)

**Unified cross-harness tool-call presentation and zero-redundancy disclosure.** ***Proposed** (2026-12-15).* All harness normalization lives in `hirdd` (`tool-presentation.ts`), behind additive wire fields on `ToolCallItem` (`activeTitle`, `name`, `holdsLabel`, `quiet`, `outputFormat`, `outputRedundant`, `wakeScheduleId`) and `ToolImage` (`incidental`). The window branches only on these semantic fields (Invariants 4 and 5); `name` is read only to migrate legacy items. Failure comes from `item.status` only; `exitCode` merely decorates the title as `(exit N)`. A row has two tenses: `activeTitle` with the spinner while it runs, `title` once it finishes. A `1 line` output shows the generic **Details** on hover only. Expandability is strictly zero-redundancy: when opening would only repeat the collapsed line, the row hides **Details**, is not clickable, and stays compact — **Show raw** (and **Copy**) still reveal the raw payload from the menu or touch-and-hold. A `quiet` call (internal plumbing, such as `ToolSearch` or Agy's lazy MCP schema reads — `read_file` under `.gemini/antigravity-cli/mcp/<server>/<tool>.*`) is omitted while it runs and when it succeeds, is excluded from step and **Worked for** counts (P216), and is visible on failure. `outputFormat` (`code` or `markdown`) lets `hirdd`-authored PR and schedule outputs and `WebFetch` summaries render with the existing `markdown` primitive inside the open detail. ANSI escapes are stripped at display time only; **Show raw** and **Copy** keep the original bytes. `fold_summary` counts `tools, messages`. A markdown output holds **Details**, never a count of its source lines. The open body shows a command without its `/bin/bash -lc '…'` or `powershell -Command` wrapper, and a command recorded only as a multi-line title in full. A file line's path drops the thread's own folder, so a harness writing absolute paths in its diff headers reads like one writing relative ones. While a turn's changes show all, a file's own **Hide** closes that file alone. A background command's start reads only **Started background command**, without the command.

## Reasoning

Each harness named the same action differently, and rows opened to show nothing new. Normalizing once in the daemon keeps UI code free of provider checks and lets both renderers and Android agree. Additive fields need no handshake change.

## Docs

[screens](../design/screens.md), [07](../07-ui.md), [android](../design/android-screens.md), [threat model](../threat-model.md)
