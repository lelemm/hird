# HIRD documentation

Read in order the first time; each doc stands alone afterwards.

1. [Overview](01-overview.md) — what we are building and what we are not
2. [Architecture](02-architecture.md) — processes, connections, lifecycle
3. [Protocol](03-protocol.md) — the UI ⇄ `hirdd` wire protocol
4. [Providers](04-providers.md) — the provider contract and capability model
5. [Threads](05-threads.md) — identity, fork, grouping, cache
6. [Attachments](06-attachments.md) — files and images
7. [UI](07-ui.md) — the app surface and rendering budget
8. [Roadmap](08-roadmap.md) — spikes, milestones, testing
9. [Compatibility](09-compatibility.md) — protocol versions, dialects, upgrading a busy daemon
10. [Agent mesh](10-agent-mesh.md) — **the main purpose**: agents working together across
    harnesses and machines. Read this one even if you read nothing else.
11. [Web preview](11-preview.md) — see a dev server on a target live, through a tunnel on its one connection
12. [Files and diffs](12-files.md) — the worktree tree with git marks, file and diff tabs, Add to composer
13. [Terminal](13-terminal.md) — a fast terminal tab on the target: PowerShell on Windows, the login shell on Linux
14. [Android](14-android.md) — *Confirmed, post-MVP*: a second client of the hub over Tailscale
15. [Hub transfer](15-hub-transfer.md) — *Confirmed*: move the hub to another target and switch between saved hubs on desktop
16. [External dialogs](16-external-dialogs.md) — *Confirmed*: a local channel for apps to request user input
17. [Updates](17-updates.md) — *Confirmed*: one update experience for every UI and hub
18. [Remote desktop](18-desktop.md) — *Proposed*: an RDP desktop the target reaches, in a tab, signing in the way the server accepts
19. [Dashboards](19-dashboards.md) — *Proposed*: a dashboard agent whose live dashboard other agents feed through MCP
20. [Installing HIRD](install.md) — Linux desktop and hub, and the Windows per-user setup

Reference:

- [Decisions](decisions/README.md) — the decision log (`docs/decisions/`). **Check here before changing a design choice.**
- [Third-party notices](third-party.md) — SlimCore and its native media dependencies.
- [Threat model](threat-model.md) — assets, actors, trust boundaries and the security rules every
  pull request is reviewed against.
- [Pending definitions](pending.md) — choices made without the owner, awaiting review.
- [Plan Mode](plan/plan-mode.md) — native planning, revision history and Diff review.
- [Ephemeral BTW](plan/btw.md) — proposed side-chat behavior and adapter isolation gates.
- [Screens](design/screens.md) — every screen, its mockups, and the design review.
- [Move to Tailscale](design/ssh-to-tailnet-wizard.md) — proposal: a wizard that moves SSH targets to the tailnet transport.
- [Harness surfaces](research/harness-surfaces.md) — what Codex and Claude Code actually expose,
  verified against installed versions.
- [Browser on the target spike](research/browser-on-target-spike.md) — what Chrome and Edge's
  DevTools, a phone's link and a Wayland desktop allow, measured for P622–P625.
- [Project icon research](research/project-icons.md) — native image tools, temporary sessions,
  and the current image pipeline.
- [Codex design review](research/codex-review-2026-11-20.md) — an independent review of the
  first draft. Historical; the numbered docs are current.
- [Original introduction](introduction.md) — the design-phase introduction that was the
  project README before any code existed. Historical; the numbered docs are current.

## Conventions used in these docs

- **Decided** — settled; change only through the decision log.
- **Confirmed** — a proposal the project owner has accepted.
- **Proposed** — the current recommendation, not yet confirmed by the project owner.
- **Open** — a question without an answer yet.
- **Verify** — an assumption about third-party behaviour that a spike must confirm before we
  build on it.

Method names, type names, and package versions quoted from Codex or Claude Code were read from
the installed tools on 2026-11-20 (see the research doc). Both harnesses move fast: re-check
before relying on a detail.
