# HIRD — Many minds. One purpose.

> This is the original design introduction, written before any code existed and kept as a
> record. For what HIRD is and does today, see the [project README](../README.md); the
> specification index is [docs/README.md](README.md).

A fast, low-footprint desktop app for driving coding-agent harnesses (Codex, Claude Code, and
later others) on your local machine, over SSH, or inside WSL — from one window — and for
letting those agents **work together**: message each other, start each other, and wait for
each other, across harnesses and across machines.

> **Status: design phase.** No code yet. The design lives in [`docs/`](README.md).
> Unresolved choices are tracked in [`docs/decisions/`](decisions/README.md).

## The idea in one diagram

```
 HOST (Windows / Linux)                     TARGET (local | SSH host | WSL distro)
┌──────────────────────────┐   exactly one   ┌──────────────────────────────────────────┐
│  HIRD UI   (Rust, egui)  │   connection    │  hirdd   (TypeScript, Node)              │
│                          │◄───────────────►│   ├─ codex provider  ─► Codex daemon     │
│  sidebar · threads ·     │   per target    │   ├─ claude provider ─► Claude Agent SDK │
│  composer · local cache  │                 │   └─ (future providers)                  │
└──────────────────────────┘                 └──────────────────────────────────────────┘
```

- **Agents can reach each other.** Every thread is given tools to list, message, spawn, and wait
  for other threads — a Codex thread can hand work to Claude workers on another server. A
  headless hub on the host carries messages between machines even with the window closed.
- **One connection per target.** Everything — every provider, every thread, every file upload —
  is multiplexed over a single byte stream. Never a second SSH session, never a second `wsl.exe`.
- **Thin host, smart target.** The UI is a renderer plus a cache. `hirdd` sits next to the
  harnesses and speaks their native interfaces, so the host needs no harness SDKs at all.
- **A thread is one provider conversation.** A chat is called a **thread** and maps one-to-one
  to a conversation in its provider. You can switch models inside a thread, never providers. To
  move to another provider you **fork**.
- **Nothing is lost while you are away.** Agents keep working when the app is closed or the
  network drops. `hirdd` journals everything — including questions an agent asks you — and
  delivers it when you reconnect.
- **Nothing about models is hardcoded.** Models, effort levels, and what each model can do come
  from the target at runtime.

## Documentation

| Doc | What it covers |
| --- | --- |
| [01 Overview](01-overview.md) | Goals, non-goals, MVP scope, glossary |
| [02 Architecture](02-architecture.md) | Topology, transports, bootstrap, daemon lifecycle, security, footprint |
| [03 Protocol](03-protocol.md) | The UI ⇄ `hirdd` wire protocol |
| [04 Providers](04-providers.md) | Provider contract, capabilities, Codex and Claude mappings |
| [05 Threads](05-threads.md) | Thread identity, model switching, fork, grouping, local cache |
| [06 Attachments](06-attachments.md) | Paste, upload, and why images are special |
| [07 UI](07-ui.md) | Sidebar, thread view, composer, settings, rendering performance |
| [08 Roadmap](08-roadmap.md) | Spikes, milestones, test strategy |
| [09 Compatibility](09-compatibility.md) | How a newer HIRD works with an older daemon, and how the protocol evolves |
| [10 Agent mesh](10-agent-mesh.md) | **The main purpose:** agents messaging, spawning, and waiting for each other across harnesses and machines |
| [Screens](design/screens.md) | Every screen, with mockups and the design review |
| [Pending definitions](pending.md) | Choices made without the owner, awaiting review |
| [Decisions](decisions/README.md) | What is decided, what is proposed, what is still open |
| [Harness surfaces](research/harness-surfaces.md) | Verified facts about the Codex and Claude interfaces |
| [Codex design review](research/codex-review-2026-11-20.md) | An independent review of the first draft, kept as a record |

## Planned repository layout

```
hird/
├── Cargo.toml            # Rust workspace
├── crates/
│   ├── hird-app/         # eframe/egui binary: windows, views, input
│   ├── hird-core/        # domain model, provider contract, capabilities, app state
│   ├── hird-protocol/    # wire types + frame codec (source of truth for the protocol)
│   ├── hird-transport/   # local / SSH / WSL connectors, bootstrap, reconnect
│   └── hird-cache/       # SQLite cache
├── daemon/               # hirdd (TypeScript) — bundled to one file and embedded in the app
└── docs/
```

## Prerequisites (once code lands)

- Host build: Rust (stable, via `rustup`) and Node.js ≥ 20 for bundling `hirdd`. Neither is
  needed to *run* HIRD.
- Target runtime: only the harness CLIs you want to use (`codex`, `claude`), already signed in.
  `hirdd` is self-contained and installs itself on first connect.

## Building for Windows (from Linux or WSL)

`hird.exe` is cross-compiled; nothing has to be installed on Windows.

```sh
scripts/build-windows.sh          # → dist/windows/hird.exe
scripts/build-windows.sh --demo   # window-only build (no hub), for UI work
```

It needs `rustup` (the script adds the `x86_64-pc-windows-gnu` target if missing), the
MinGW-w64 cross compiler (`x86_64-w64-mingw32-gcc` and `-windres`; on Ubuntu the
`gcc-mingw-w64-x86-64` and `binutils-mingw-w64-x86-64` packages), and Node.js 22 with npm,
which bundles the `hirdd` daemon the hub installs into WSL distros.

From WSL, copy the exe to a Windows folder before running it (a `\\wsl.localhost` path is not
reliable), for example:

```sh
cp dist/windows/hird.exe /mnt/c/Users/<you>/AppData/Local/Temp/
/mnt/c/Users/<you>/AppData/Local/Temp/hird.exe --demo
```

`hird.exe` is a GUI program and never opens a console window; `hird.exe hub` and
`hird.exe --demo --screenshots <dir>` print to the terminal they are started from.
