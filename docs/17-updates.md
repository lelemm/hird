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


## Windows and WSL hosts

Admission includes an optional `hubKind` in `hub/hello`. A native Windows hub reports
`windows`; a WSL system-service hub reports `wsl`. UIs use it to describe the steps of an
update before confirmation. Older hubs may omit the field.

- **Native Windows.** The hub verifies Windows Setup immediately before launch. Setup closes
  the hub and window, updates the shared per-user installation, then starts the wanted hub and
  relaunches the window. The Windows installation has no binary rollback. The update record
  shows whether Setup completed and whether the requested hub build answered on reconnect.
- **WSL.** A live WSL hub verifies both assets and clears the Windows interop bridge before
  Windows Setup. After successful Setup it replaces the Linux hub binary and restarts its
  service. A Windows desktop update that already installed the requested build needs only the
  WSL step. The service can restore the previous Linux binary on a failed startup. A failure
  after Setup identifies the Windows build as updated and offers recovery for the WSL hub.
- **Setup and Uninstall.** Both request release of the Windows interop bridge through a
  session-local event. A bridge from before the event can be released through the WSL service's
  P416 maintenance session. Uninstall offers to disable and remove that service separately,
  keeps its data, and tells the user the Windows target becomes unreachable.
