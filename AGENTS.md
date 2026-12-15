# HIRD — agent guide

The guidance for coding agents working in this repository lives in [`CLAUDE.md`](CLAUDE.md).
Read it in full before making changes; it applies to every agent, not only Claude.

Short version: the design is in [`docs/`](docs/README.md), settled choices are in
[`docs/decisions/`](docs/decisions/README.md), and the invariants listed in `CLAUDE.md` are not
negotiable without a new entry in the decision log.

## Worktrees

- **Worktrees live inside the project folder, under `.wt/<name>`** (git-ignored) — never beside
  the checkout or elsewhere on the disk.
- **A worktree does not outlive its branch.** When the branch is merged, delete the worktree's
  build output (`target/`, `node_modules/`, renderer `bin/` / `obj/`) and remove the worktree
  (`git worktree remove`) in the same piece of work. The branch itself may stay.
- A worktree that is idle but not yet merged keeps its source and loses its build output.

Build directories are tens of gigabytes each: on 2026-12-03 about forty of them, beside the
checkout, filled the disk and took the machine down twice.
