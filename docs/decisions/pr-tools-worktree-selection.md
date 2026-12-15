# PR tools worktree selection

- **Status:** Proposed
- **Section:** Egui dialog and disclosure review (2026-12-03)

**Proposed (owner request, 2026-12-09; amends P52).** All seven PR MCP tools accept optional `cwd` within the caller's local Git repository, validated by the canonical Git common directory. The thread's registered checkout remains the default. Use the same resolved context for PR lookup, preparation, push and creation; report the checkout and branch and never fall back after an invalid override. The thread and its sidebar badge are not moved — except after a successful `pr_create` (pr-create-places-thread).

## Reasoning

Prevent PR operations against the wrong branch when an agent works in another worktree.

## Docs

[10](../10-agent-mesh.md#pull-requests)
