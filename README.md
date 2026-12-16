![HIRD](docs/images/hird.svg)

# HIRD

Run **Codex, Claude Code, and Antigravity (`agy`)** from one window across your computer, SSH servers, and WSL. Agents can delegate work to one another across harnesses and machines. The headless hub keeps work running when you close the window.

## How HIRD works

HIRD separates the **UI**, the **hub**, and the **targets** where agents actually run ([architecture](docs/02-architecture.md)):

```text
Desktop (Windows / Linux / WSLg) ─┐
Another desktop over Tailscale ───┼── attach ──▶  hird hub (headless)
Android phone over Tailscale ─────┘                 │      │      │  (one stream per target)
                                    ┌───────────────┘      │      └───────────────┐
                                    ▼                      ▼                      ▼
                             Target: local           Target: WSL            Target: SSH
                             hirdd (Codex,           hirdd (Codex,          hirdd (Codex,
                             Claude, Agy)            Claude, Agy)           Claude, Agy)
```

- **Target (`hirdd`)**: A user account on a machine where your repositories and harnesses (`codex`, `claude`, `agy`) live — this computer, an SSH server, or a WSL distro. On first connection, HIRD installs its self-contained target daemon (`hirdd`) under `~/.hird/`. Each target journals every thread on disk so turns keep running and nothing is lost across disconnects.
- **Hub (`hird hub`)**: The headless coordinator running on one machine you pick (your PC, a WSL distro, or a Linux server — and movable between machines with **Transfer hub**). **One hub connects to many targets** using **one multiplexed stream per target** (one SSH session or `wsl.exe` pipe carrying all threads, attachments, terminals, web previews, browser casts, remote desktops, and cross-machine agent messages). It also holds the cache, routes the cross-target agent mesh, runs schedules, and stays online when no UI is open.
- **UI (desktop & Android)**: A thin client (Windows, Linux, WSLg, or Android) that **only talks to hubs — never directly to targets**. It attaches over a local socket on the same machine, a WSL bridge, or Tailscale.
  - **Many UIs → one hub**: your Windows PC, a Linux laptop, and your Android phone can all attach to the same hub at the same time and see the same live threads, approvals, and desktops.
  - **One UI → many hubs**: a desktop window or Android app can save several hubs (for example, work and personal) and switch between them while receiving notifications from each.

## Install

Get the files from [GitHub Releases](https://github.com/lelemm/hird/releases/latest).

### Windows 10/11 (x64)

Download and run [`hird-setup.exe`](https://github.com/lelemm/hird/releases/latest/download/hird-setup.exe). It installs for your user without administrator rights and bundles Node.js, `hirdd`, and a software OpenGL fallback. Open **HIRD** from the Start menu. To add a WSL distro, go to **Settings → Targets → WSL**.

### Linux desktop (x86_64)

Download [`hird-linux-x86_64.tar.gz`](https://github.com/lelemm/hird/releases/latest/download/hird-linux-x86_64.tar.gz) and [`manifest.json`](https://github.com/lelemm/hird/releases/latest/download/manifest.json) from the same release into one directory. From that directory, run:

```sh
tar -xzf hird-linux-x86_64.tar.gz
./hird-linux-x86_64/install.sh
```

No `sudo`. Then open **HIRD** from your application launcher or run `~/.local/bin/hird`. The release needs glibc 2.35 or later. Built-in CEF web preview requires staging the Linux CEF runtime separately ([setup](crates/hird-preview/README.md#dev-run-on-linux-x64)).

### WSL (Ubuntu with WSLg)

You can run the Linux desktop UI directly inside Ubuntu on WSL 2 via WSLg (Windows 11 or Windows 10 with WSLg enabled):

1. Install the runtime libraries in Ubuntu (on Ubuntu 22.04, replace `libasound2t64` with `libasound2`):

```sh
sudo apt update
sudo apt install -y libasound2t64 libgl1 libglx-mesa0 libgl1-mesa-dri libegl1 libxkbcommon0 libxkbcommon-x11-0 xdg-desktop-portal xdg-desktop-portal-gtk
```

2. Download [`hird-linux-x86_64.tar.gz`](https://github.com/lelemm/hird/releases/latest/download/hird-linux-x86_64.tar.gz) and [`manifest.json`](https://github.com/lelemm/hird/releases/latest/download/manifest.json) from the same release into one directory inside Ubuntu, then install without `sudo`:

```sh
tar -xzf hird-linux-x86_64.tar.gz
./hird-linux-x86_64/install.sh
```

3. Launch over WSLg's XWayland display (unsetting `WAYLAND_DISPLAY` and `WAYLAND_SOCKET` avoids EGL/Zink warnings under WSLg's Weston compositor and keeps clipboard paste working):

```sh
env -u WAYLAND_DISPLAY -u WAYLAND_SOCKET DISPLAY=:0 PULSE_SERVER=unix:/mnt/wslg/PulseServer "$HOME/.local/bin/hird"
```

To detach it from the terminal under systemd:

```sh
systemd-run --user --unit=hird-egui-wsl \
  --setenv=DISPLAY=:0 \
  --setenv=PULSE_SERVER=unix:/mnt/wslg/PulseServer \
  /usr/bin/env -u WAYLAND_DISPLAY -u WAYLAND_SOCKET \
  "$HOME/.local/bin/hird"
```

Add `--hub <host:port>` to attach to a remote or Tailscale hub; without it, HIRD attaches to a local hub running in that WSL distro or lets you choose one on launch. Note that `install.sh` writes `~/.local/share/applications/hird.desktop` (per-user), which WSLg does not automatically mirror into the Windows Start menu (WSLg mirrors `/usr/share/applications/` only).

### Android 10+ (ARM64)

1. From the [same release as your hub](https://github.com/lelemm/hird/releases), download and open `hird-android-<version>-build.<id>.apk`. The app and hub must have the **same build number**.
2. On the hub, enable **Settings → Android → Allow the Android client over Tailscale**.
3. Connect the phone to the same Tailscale network (same Tailscale login). Open HIRD and enter the hub's Tailscale name or IP address. The default port is `47380`.

### Linux server or WSL: hub only

Download [`hird-hub-linux-x86_64`](https://github.com/lelemm/hird/releases/latest/download/hird-hub-linux-x86_64), verify its SHA-256 against the release's `manifest.json`, then install and run it under your own account:

```sh
install -D -m 755 hird-hub-linux-x86_64 "$HOME/.local/bin/hird"
"$HOME/.local/bin/hird" hub
```

### Browser extension (optional, Chrome / Edge)

To cast your existing browser profiles on a target (or let agents drive tabs in them), download `hird-browser-extension-<version>-<id>.zip` and `manifest.json` from the same release, verify its SHA-256, load it unpacked in Developer mode, and pair the profile under **Settings → Browsers**. For WSL targets, install it in the Windows browser. See the [browser extension guide](docs/install.md#browser-extension).

macOS can be an SSH target; there is no packaged macOS desktop app.

## First launch

On desktop, choose **Use this computer** to run a hub here, or connect to an existing hub. Install and sign in to `codex`, `claude`, or `agy` on each machine where you want agents to run (Codex and Claude Code can also be signed in and updated from **Settings → Providers**). HIRD installs its own target daemon, `hirdd`, on first connection.

![HIRD desktop showing an orchestration thread and its workers](docs/images/readme/agent-mesh-orchestrator.png)

## Features

### Multi-harness, multi-machine
- **Three harnesses, one interface**: **Codex** (app-server daemon), **Claude Code** (Agent SDK), and **Antigravity (`agy`)** (ACP) on local machines (Windows, Linux), SSH servers (Linux/macOS/POSIX), and WSL distros.
- **One connection per target**: every thread, attachment, terminal, preview tunnel, browser cast, and remote desktop multiplexes over a single SSH or WSL stream.
- **Dynamic capabilities & multiple instances**: models, effort levels, modes, rate limits, and capabilities come from the target at runtime — nothing about models is hardcoded. Targets can run multiple provider instances and custom harness homes (`CODEX_HOME`, `CLAUDE_CONFIG_DIR`), and individual models can be toggled on or off per instance.
- **Durable journaling**: `hirdd` journals every turn on disk so work continues when windows close and reconnects losslessly. Pending approvals, questions, and forms are never dropped or silently timed out.

### Agent mesh
- **Cross-harness, cross-machine orchestration** ([docs/10-agent-mesh.md](docs/10-agent-mesh.md)): every thread receives the `hird` MCP server (`list_targets`, `list_models`, `list_threads`, `find_thread`, `search_threads`, `read_thread`, `spawn_thread`, `send_message`, `wait`, `wake_me_in`, `notify_when_done`, `stop_thread`, `stop_all`, `settle_thread`, `set_worktree`, and more).
- **Durable, visible & bounded**: messages are persisted at every hop, stamped by `hirdd`, and shown in both transcripts. Orchestrations use per-thread permission prompts, turn budgets, parent-delegation authority for workers, and a **Related agents** rail with live CPU, memory, and disk telemetry for each target.

### Threads, search & productivity
- **Sidebar & organization**: threads grouped by machine, project, and worktree, with **Pinned**, **Settled**, **Archived**, **Muted**, and **Offline** sections; global and per-group **Mark all as read**; **Needs you** jump; and **Commander** quick palette.
- **Full-text search**: search transcript contents across targets from desktop and Android.
- **Rich thread controls**: fork/handoff across providers, queue or force-send/steer messages mid-turn, reviewable **Plan Mode** with diff history, **Todo list** beside the composer, sticky chat groupers, unified tool-call disclosure, **Tell me when it finishes** alerts, **auto-resume** on usage-limit resets, and **auto-settle on PR merge**.

### Workspace tools
- **Files, diffs & git** ([docs/12-files.md](docs/12-files.md)): worktree file tree with git marks, file and diff tabs, per-turn **Changed files** review, Add to composer, repository cloning, and `.wt/` worktree creation.
- **Pull requests**: create, inspect, view CI check logs, rerun failed checks, and reply to review comments on **GitHub** and **Azure DevOps** from the UI or via `pr_*` MCP tools (worktree-aware).
- **Embedded terminal** ([docs/13-terminal.md](docs/13-terminal.md)): fast target shell (PowerShell on Windows, login shell on Linux/macOS/WSL), available even before starting a thread.
- **Web preview & Browser on the target** ([docs/11-preview.md](docs/11-preview.md)): view target dev servers over the existing connection (CEF on desktop, WebView on Android), or cast your own Chrome/Edge/Chromium/Brave profiles on the target to desktop and Android with per-thread permission-gated `browser_*` tools.

### Schedules
- **Time-based & git forge schedules**: manage recurring schedules and GitHub/Azure DevOps event triggers in the **Schedules** sidebar tab on desktop and Android. Agents can propose schedules via `propose_schedule` for user confirmation.

### Remote desktop (RDP) *(proposed / active development)*
- **Desktops tab** ([docs/18-desktop.md](docs/18-desktop.md)): connect to reachable RDP desktops (including a WSL target's Windows host) from desktop and Android through IronRDP in the hub over the target's single tunnel — no admin setup or extra software on the remote host. Supports method probing (NLA, TLS, target-hosted Entra ID sign-in), certificate pinning, shared sessions across clients, dynamic Display Control resize, MS-RDPEI touch, local cursor rendering, and a docked or floating chat thread beside the desktop.

### Voice: dictation & VoIP calls
- **Cross-target dictation**: dictate into any composer using any connected target's available Codex or Claude transcriber; recordings survive transient reconnects.
- **Realtime voice calls**: talk directly with a Codex thread over WebRTC on **Android** (self-managed Telecom VoIP, foreground call service, earpiece proximity sensor, speaker/headset routing, agent-initiated `call_user` with quiet hours and presence) and on **desktop** (through the CEF media peer).

### Multi-hub, customization & updates
- **Several hubs & hub transfer** ([docs/15-hub-transfer.md](docs/15-hub-transfer.md)): attach desktop or Android to multiple hubs over Tailscale and transfer a hub between machines on your tailnet.
- **Customization**: per-project default permission tiers and project icons, **Skill catalog** (bundled skills plus user-confirmed MCP skill editing), custom window themes, and external dialogs ([docs/16-external-dialogs.md](docs/16-external-dialogs.md)).
- **Verified updates** ([docs/17-updates.md](docs/17-updates.md)): SHA-256-verified in-app updates for Windows, Linux desktop, Android, and managed Linux/WSL hub services (with automatic rollback and idle-only `hirdd` handovers).

## Known issues & limitations

- **Platforms & packaging**:
  - There is no packaged **macOS** desktop app (macOS works as an SSH target only).
  - Prebuilt releases target **Windows x64**, **Linux x86_64** (glibc 2.35+), and **Android 10+ ARM64** (`arm64-v8a`).
  - On **Linux / WSLg**, there is no system tray icon. Under WSLg specifically, Vulkan falls back to software rendering (`llvmpipe`), and clipboard image/file paste relies on XWayland because WSLg's Weston compositor lacks Wayland `data-control`.
  - Desktop windows, Android apps, and hubs must run the **same build number**; mismatched builds prompt the in-app updater. Remote Android and desktop attach requires **Tailscale** under the same Tailscale login.
- **Remote desktop (RDP)**:
  - **Not built yet**: client-browser Entra sign-in route, interactive Entra sign-in over the cast, Kerberos authentication, and explicit duplicate-desktop linking (*This is the same desktop as…*).
  - **Windows 365 / Azure Virtual Desktop**: direct classic `rdp-tcp` connections can disconnect an active Windows App gateway session without warning and open a separate session where already-open SSO apps (Teams, Outlook, Edge) cannot share the profile (`ERROR_TS_INCOMPATIBLE_SESSIONS`); warning and gateway follow-ups (P744/P745) are currently on hold ([details](docs/18-desktop.md#windows-365-and-azure-virtual-desktop-sessions)).
  - **Teams calls over RDP (experimental)**: only the DVC observer and preflight handshake are implemented (`EngineStartBlocked`). There is no working call media engine yet (no active audio call or camera); Linux capture/video is deferred pending a newer PipeWire on release builders, and Windows viewers are observe-only.
- **Browser on the target & Web preview**:
  - The Chrome/Edge extension is **not published to any store**; it must be sideloaded unpacked and updated manually per profile. Managed browser policies can block developer mode or debugger attachment.
  - Native OS **passkey / security-key prompts** cannot be operated inside a browser cast and are suppressed while HIRD's debugger is attached (requires Chromium 125+).
  - On **Linux desktop**, the CEF Web preview runtime is not bundled in the tarball and must be staged separately; desktop voice calls also require the CEF adapter.
- **Voice & dictation**:
  - Codex realtime dictation (`thread/realtime/*`) is experimental and currently requires an OpenAI **API key** sign-in; Codex voice calls also depend on Codex's experimental realtime surface.
  - Claude Code dictation relies on an `@internal` SDK request (gated on most accounts) with a fallback to Claude Code's private speech-to-text WebSocket using the local CLI OAuth token — both are upstream private surfaces and may change without notice.
  - On **Arch Linux** with PipeWire, ALSA microphone capture may pick the wrong input unless pointed at a PipeWire ALSA config ([workaround](docs/install.md#microphone-and-web-preview)).
- **Harnesses**:
  - Codex requires a version that provides `codex app-server daemon` (no SDK fallback).
  - Claude Code plan rate limits use an experimental SDK usage call (falling back to per-turn stream events if unavailable).
  - Antigravity (`agy`) via ACP has no native per-session `fullAccess` mode; HIRD's **Bypass permissions** mode maps to ACP `auto` plus HIRD automatic tool approval.
- **Hub transfer & updates**:
  - Hub transfer requires the destination machine to reach GitHub to download HIRD (streaming the binary directly is not yet implemented).
  - Moving a hub from WSL back to Windows leaves the WSL systemd unit enabled until cleaned up manually.
  - Manually started Linux hubs (`hird hub`) do not self-update in place; systemd-managed hubs update from any client.
- **Tracked engineering follow-ups** ([docs/pending.md](docs/pending.md)):
  - Under heavy synthetic CPU load, the terminal stream has been observed dropping the final few kilobytes right as a process exits.
  - A stale native deletion notice can leave a live session read-only and refuse forwarding a saved pending answer; a fresh window cannot yet re-check an unacknowledged saved mesh answer without starting a new operation.
  - Across a provider-history gap where original timestamps are lost, an updated historical item can be reordered to the live end of a paged transcript.
  - Android background notification reliability varies by device vendor battery optimization policies.

## Learn more

[Full installation guide](docs/install.md) · [Restore a YAAC profile](docs/install.md#restore-a-yaac-profile) · [Agent mesh](docs/10-agent-mesh.md) · [Web preview & browser](docs/11-preview.md) · [Android](docs/14-android.md) · [Remote desktop](docs/18-desktop.md) · [All docs](docs/README.md)

Contributing? Start with [`AGENTS.md`](AGENTS.md).
