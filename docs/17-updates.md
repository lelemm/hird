# 17 — Updates across every UI and hub

**Confirmed by the owner (P454, 2026-11-30).** This page is the single target for how YAAC
updates itself. Where [install.md](install.md), [14](14-android.md) or
[15](15-hub-transfer.md) describe one platform's mechanics, they follow this page.

## The combinations

Each of the three UIs must work with a hub in each of three places:

| UI ↓ / hub → | Windows (native) | WSL (system service) | Linux over SSH/Tailscale (user or system service, or local) |
| --- | --- | --- | --- |
| Windows window (egui or WPF) | ✓ | ✓ | ✓ |
| Linux window (egui, e.g. Hyprland) | ✓ | ✓ | ✓ |
| Android app | ✓ | ✓ | ✓ |

A UI may have **several saved hubs**, on different builds. Every attach route is covered:
- the local socket on the same machine;
- `hub-bridge` into WSL;
- Tailscale.

## The rules

1. **The UI is newer than a hub.** The UI offers **Update YAAC on &lt;pc&gt;** for that hub, over
   whatever route it is attached by. The hub updates itself to the UI's exact build, using
   the mechanism for its host:
   - **Windows:** Setup.
   - **WSL:** the P423/P432 service path.
   - **Linux:** the P453 service path. A Linux hub started by the window ("On this computer") is a
     `systemd --user` service, with XDG autostart only as a fallback.

   Agents keep running through the hub's restart (P450). This works the same from every UI;
   no route is excluded.
2. **The hub updated, then its `yaacd`s.** Once a hub runs a new build, each target's `yaacd`
   updates **as soon as that target is idle**. It never interrupts a running turn. A busy target
   shows "yaacd on &lt;target&gt; will update when idle", with **Update now** behind a confirmation.
3. **A hub is newer than the UI.** On attach, the UI offers to update **itself** to that hub's
   exact build:
   - **Windows:** the installer (Setup).
   - **Linux window:** the in-place swap (P436).
   - **Android:** the APK, verified and installed with one tap.

   This holds with one hub or many. With several hubs on different builds, the UI goes to the
   **newest** hub's build, never older than any hub. Each older hub then falls under rule 1.
4. **Everything is on the same build, and GitHub has a newer release.** The UI offers
   **Update YAAC** to that release. After it restarts it is newer than its hubs, so rule 1
   offers each hub's update, one click each, with a confirmation if agents are running.
   - **Windows:** the installer updates the window AND a native hub on the same PC together,
     because they are the same `yaac.exe`. A hub in WSL or elsewhere still goes through rule 1.
5. **Same checks everywhere.**
   - **Exact build:** one resolver finds a build by its id, whatever the tag form
     (`v<version>` or `v<version>-build.<id>`).
   - **Verification:** every download is checked against `manifest.json` (entry present, size,
     sha256) just before it is installed. A failed check stops with an error; nothing is
     installed unverified.
   - **No blind retries (invariant 10):** each step's outcome is recorded and shown. An
     uncertain outcome is shown as uncertain, and the user decides.
   - **Rollback:** a hub whose new build doesn't start or doesn't answer goes back to the
     previous binary on its own. A checker that doesn't depend on the new binary does this.
     For Linux services that is the unit's own recovery hook.
6. **Install and remove.**
   - **Windows:** the installer.
   - **Linux:** the tarball ships `install.sh`/`uninstall.sh` (per user: binary, `.desktop`, icon,
     hub unit). Removing YAAC keeps data unless the user asks otherwise.
   - **Uninstalling on Windows with the hub moved into WSL** offers to remove that WSL hub
     service too. Data is kept by default, and the uninstaller says that the Windows target
     stops being reachable.

## Linux hub host (P455)

**Proposed (P455; it implements rules 1, 5 and 6 above for a hub on Linux).** Code:
`crates/yaac-hub/src/hub_service.rs`, `crates/yaac-hub/src/autostart.rs`,
`crates/yaac-app/src/local_hub.rs`, `crates/yaac-app/src/linux_hub_update.rs`.

### What runs the hub

`hub/hello` says what runs the hub in `hubKind`. Clients use it to pick the update mechanism.
An older hub leaves it out, and an unknown value reads as `unknown`.

| `hubKind` | The hub is… | Updated by |
| --- | --- | --- |
| `standalone` | started by hand, by the window, or by an XDG login entry | hand; a window here migrates it (below) |
| `userUnit` | the main process of a `systemd --user` unit | P453 |
| `systemUnit` | the main process of a system unit on Linux, outside WSL | P453 |
| `wsl` | the system unit of a hub inside a WSL distro (P416) | P423/P432, or P453 without a Windows target |
| `windows` | a native Windows hub | Setup |

A Linux hub reads its kind from `/proc/self/cgroup`. A system unit inside WSL is `wsl`.
A Windows hub sets `windows`.

### On this computer, on Linux

**On this computer** and **Run a hub on this computer** run the hub as the `systemd --user`
unit `~/.config/systemd/user/yaac-hub.service`. This is the unit name that transferred hubs
use (P450/P453):
- `ExecStart=<data>/bin/yaac hub --if-wanted` with the profile's directories, `HOME` and
  `PATH`.
- `Type=exec`, `KillMode=process`, `Restart=on-failure`, `RestartSec=2`.
- The rollback checker's hooks (below).
- `WantedBy=default.target`.

`<data>/bin/yaac` is a copy of the window's binary, made when the unit is first installed. The
hub updates that copy itself through P453. The window's own binary is never what the service
runs, so window and hub update independently.

- **Start at login** enables or disables the unit. With it off, the unit stays installed and
  the window starts it on demand. The hub still exits when idle, cleanly, and is not
  restarted.
- **A newer window meets an older stopped hub.** It puts its own build at `bin/yaac` before
  starting the unit. It never does this to a hub that is newer, and never while an update of
  `bin/yaac` is waiting for its check.
- **Fallback:** only when `systemctl --user show-environment` fails (no user manager) does
  YAAC use the XDG entry `~/.config/autostart/yaac-hub.desktop` and start the hub as a
  detached child, as before.
- **Scratch profiles:** a profile set with `YAAC_CONFIG_DIR`/`YAAC_DATA_DIR`/`YAAC_RUNTIME_DIR`
  other than the defaults also uses the fallback. It never takes over the user's one
  `yaac-hub.service`.
- **Migration.** An existing XDG-started local hub moves to the unit on its next start
  (`yaac autostart sync`, the installer, or the window starting it). The unit is installed,
  enabled if the XDG entry was there, and the XDG entry is removed.
- **Remove This PC** stops the hub (`hub/local/retire`). It then disables and deletes:
  - the unit and its rollback unit;
  - YAAC's drop-ins (`60-yaac-rollback.conf`, `90-yaac-keep-agents.conf`).

  The data directory stays, `bin/yaac` included.
- **`yaac autostart off`** only disables the unit at login.

### A Linux window and the hub on the same computer

**Restart to update** with **This PC** selected no longer refuses:
- **The hub is `userUnit` or `systemUnit` and older than the downloaded update.** The window
  sends `hub/update/request` for that exact build over the local socket. The hub takes the
  P453 path: it downloads and verifies, swaps, and exits 75, and the unit starts the new build.
  Agents keep running (P450). The window, now older than its hub, is refused at reattach. It
  then installs its own verified update (P436), re-execs, and attaches to the hub on the same
  build. A failed hub update is shown, and the window does not restart (invariant 10).
- **The hub is `standalone`** (started by hand or XDG) and the user manager runs. The window
  restarts. The new build finds the old hub and replaces it as before (`hub/shutdown`), and
  starts it as the unit with its own build: that is the migration.
- **Without a user manager** the old answer stays: switch to a remote hub first.

### Rollback that does not depend on the new build

Every hub unit YAAC writes carries the checker. That is the local hub's user unit and the WSL
hub's system unit; a user unit `yaacd` wrote before this build gets the
`yaac-hub.service.d/60-yaac-rollback.conf` drop-in from the hub before its next update. The
checker is `<data>/bin/yaac-hub-guard`, a POSIX `sh` script that the **old** build writes just
before the swap. It reads only `hub-update.json` (`state`, `opId`), renames
`bin/yaac.prev` back over `bin/yaac`, and writes what it did to `<data>/hub-update.guard`. It
never runs the new binary. Its hooks:

| Hook | Covers |
| --- | --- |
| `ExecStartPre=-…guard pre` | counts the new build's starts. A second start while the record is still `restarting`/`checking` restores `yaac.prev`: the binary never exec'd, or it crashed before its self-check. |
| `ExecStartPost=-…guard post` | the record has not settled 150 s after the start, which is longer than the build's own 120 s check: restore `yaac.prev` and `SIGKILL` the main process, so the unit restarts on the old build. This covers a hang. `TimeoutStartSec=300` covers the wait. |
| `OnFailure=yaac-hub-rollback.service` | the unit failed, including systemd's start limit. The checker runs as `ExecCondition` (as the hub's user); when it rolled back, the unit is `reset-failed` and started again. Only those two fixed `systemctl` commands run with the manager's rights (`+`). On systemd 255 `OnFailure=` also fires on a failure that is about to auto-restart, so this hook usually acts first. |

The old build, back, turns the checker's note into the record's `rolledBack` with why. Every
client then hears it as `hub/update/progress {phase: failed}` for 30 minutes (P453). Nothing is
retried.

**Before the swap**, the hub also checks that the unit's **effective** `KillMode` is
`process`, both before downloading and right before the swap. Otherwise it refuses and names
the fix (`yaac hub-service-migrate` for a user unit). This covers user and system units.

A WSL system unit installed before this build gets the checker from a root session.
`hub_service::add_guard_script` adds the drop-in and the rollback unit. Without it, such a unit
keeps only the new build's own check.

Live test: `crates/yaac-app/tests/hub_update_rollback.rs` (`--ignored`). It uses a scratch user
unit, a temporary HOME, and a "new" `bin/yaac` that never execs, crashes, hangs, or hits the
start limit; each time the previous build comes back, answers, and records `rolledBack`.
