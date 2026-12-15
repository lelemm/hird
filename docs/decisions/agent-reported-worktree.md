# Agent-reported worktree (agent-reported-worktree)

- **Status:** Proposed
- **Section:** Egui dialog and disclosure review (2026-12-03)

**Proposed (owner request, 2026-12-15).** A `set_worktree` mesh tool lets an agent that started in the project's checkout and moved into a `.wt/<name>` by shell tell HIRD so. `hirdd` checks the folder is a checkout of the project's repository and records it as the thread's placement (as a D144 move without a working-directory change), with a `moved` notice; the identity's worktree instruction asks agents to call it. A placed thread's row shows the placed checkout's branch and counts. The new-thread and move worktree lists offer only what `worktree/list` returns once it has answered; threads' checkouts stand in only before then.

## Reasoning

Threads that moved into worktrees all showed the starting checkout's branch, and removed worktrees stayed in the worktree menu forever.

## Docs

[05](../05-threads.md#worktrees-that-live-somewhere-else), [10](../10-agent-mesh.md#the-tools)
