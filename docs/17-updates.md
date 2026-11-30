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
   - **Linux:** the tarball ships `install.sh`/`uninstall.sh`, per user, no root
     ([install](install.md#install-from-zero)). `install.sh` checks the archive against
     `manifest.json` when it is beside it. It installs `~/.local/bin/yaac`, the `.desktop` (with
     the binary's absolute `Exec`, no arguments) and the icon, and records them in
     `$XDG_DATA_HOME/yaac/installed-files`. Run again, it upgrades, and the P436 updater keeps
     updating the same paths. The hub unit is the app's: on an upgrade `install.sh` runs
     `yaac autostart sync`, and `uninstall.sh` runs `yaac hub --retire` and `yaac autostart off`.
     Only if the app cannot do that does it remove YAAC's unit files itself. `uninstall.sh`
     removes only the listed files. Removing YAAC keeps data unless the user asks otherwise:
     `--purge`, confirmed. Hubs on other computers are not touched. CI runs both scripts in a
     temporary `HOME`.
   - **Uninstalling on Windows with the hub moved into WSL** offers to remove that WSL hub
     service too. Data is kept by default, and the uninstaller says that the Windows target
     stops being reachable.
