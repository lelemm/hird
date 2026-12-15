# pr-create-places-thread

- **Status:** Proposed
- **Section:** Egui dialog and disclosure review (2026-12-03)

**Proposed (owner request, 2026-12-15; amends PR tools worktree selection).** A successful `pr_create` whose `cwd` selects a checkout other than the one the thread is listed in lists the thread there, as `set_worktree` would (agent-reported-worktree): placement only, working directory unchanged, best effort, said in the tool's answer. The forge's own checkout for a thread without `cwd` (badges, default PR lookup) is the placed checkout while it exists, else the registered one. Nothing about PRs is stored: the badge stays derived from the checkout's branch.

## Reasoning

An agent that started in the project's own checkout and opened its PR from a `.wt/<name>` left the row on the default branch, so the badge never showed the PR it had just created.

## Docs

[10](../10-agent-mesh.md#pull-requests)
