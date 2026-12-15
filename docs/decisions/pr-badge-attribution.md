# PR badge attribution

- **Status:** Proposed
- **Section:** Egui dialog and disclosure review (2026-12-03)

**Proposed (2026-12-09).** Suppress automatic badges on the repository default branch, even if that shared branch has historical PRs; ignore stale checkout answers and mismatched source branches. Explicit PR tools still list those PRs. The harness instructions prefer HIRD PR tools over direct forge CLI calls. Amends P48.

## Reasoning

Avoid assigning unrelated PRs to ordinary threads.

## Docs

[05](../05-threads.md#pull-requests), [10](../10-agent-mesh.md#pull-requests)
