# todo-beside-composer

- **Status:** Proposed
- **Section:** Egui dialog and disclosure review (2026-12-03)

**Proposed (owner request, 2026-12-15; refined 2026-12-16).** (a) On the desktop the **Todo list** is a card beside the composer's editor, on the editor's fill and without a border, exactly as tall as the editor. Only the editor narrows to make room, down to the column minimum; the control row under it keeps the chat's width and runs under the card. Steps run down as many rows as the editor's height holds; two columns show and more scroll sideways under an always-visible scrollbar. Folded, the card is a strip with its heading turned clockwise. With no room for even the strip the card sits above the composer, in columns of four. (b) On Android the card sits over the composer, folded by default to the heading, a progress rule and the step under way; tapping shows every step. (c) Antigravity's `done` step status counts as completed. (d) Claude Code's Task tools (`TaskCreate`, `TaskUpdate`, `TaskList`) are one plan per turn, `tasks:<turn id>`, never tool calls for the writes; a task the session's board never saw created reads `Task #<id>` until the next `TaskList`.

## Reasoning

The owner found the list hard to see above the composer and an Agy list stuck at `0 of N done`; then asked for the control row to use the room under the card, a vertical strip when folded, and the editor's borderless fill. Claude Code 2.1.332 offers task tools on current models only with `CLAUDE_CODE_ENABLE_TODO_TOOLS=1`, and then the Task tools, not `TodoWrite`, which HIRD showed as bare tool calls.

## Docs

[07](../07-ui.md#todo-list), [harness surfaces](../research/harness-surfaces.md#claude-code-task-tools-verified-2026-12-15)
