# todo-beside-composer

- **Status:** Proposed
- **Section:** Egui dialog and disclosure review (2026-12-03)

**Proposed (owner request, 2026-12-15).** (a) On the desktop the **Todo list** is a card beside the composer, which narrows to make room down to the column minimum; steps run down columns of at most four, two columns show and more scroll sideways under an always-visible scrollbar. With no room for one column the card sits above the composer. (b) On Android the card sits over the composer, folded by default to the heading, a progress rule and the step under way; tapping shows every step. (c) Antigravity's `done` step status counts as completed. (d) Claude Code's Task tools (`TaskCreate`, `TaskUpdate`, `TaskList`) are one plan per turn, `tasks:<turn id>`, never tool calls for the writes; a task the session's board never saw created reads `Task #<id>` until the next `TaskList`.

## Reasoning

The owner found the list hard to see above the composer and an Agy list stuck at `0 of N done`. Claude Code 2.1.332 offers task tools on current models only with `CLAUDE_CODE_ENABLE_TODO_TOOLS=1`, and then the Task tools, not `TodoWrite`, which HIRD showed as bare tool calls.

## Docs

[07](../07-ui.md#todo-list), [harness surfaces](../research/harness-surfaces.md#claude-code-task-tools-verified-2026-12-15)
