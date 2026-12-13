# 17 — Updates across every UI and hub

**Confirmed by the owner (P454, 2026-11-30).** This page is the single target for how HIRD
updates itself. Where [install.md](install.md), [14](14-android.md) or
[15](15-hub-transfer.md) describe one platform's mechanics, they follow this page.

## The combinations

Each of the three UIs must work with a hub in each of three places:

| UI ↓ / hub → | Windows (native) | WSL (system service) | Linux over SSH/Tailscale (user or system service, or local) |
| --- | --- | --- | --- |
| Windows window (egui) | ✓ | ✓ | ✓ |
| Linux window (egui, e.g. Hyprland) | ✓ | ✓ | ✓ |
| Android app | ✓ | ✓ | ✓ |

A UI may have **several saved hubs**, on different builds. Every attach route is covered:
- the local socket on the same machine;
- `hub-bridge` into WSL;
- Tailscale.

## The rules

1. **The UI is newer than a hub.** The UI offers **Update HIRD on &lt;pc&gt;** for that hub, over
   whatever route it is attached by. The hub updates itself to the UI's exact build, using
   the mechanism for its host:
   - **Windows:** Setup.
   - **WSL:** the P423/P432 service path.
   - **Linux:** the P453 service path. A Linux hub started by the window ("On this computer") is a
     `systemd --user` service, with XDG autostart only as a fallback.

   Agents keep running through the hub's restart (P450). This works the same from every UI;
   no route is excluded.
2. **The hub updated, then its `hirdd`s.** Once a hub runs a new build, each target's `hirdd`
   updates **as soon as that target is idle**. It never interrupts a running turn. Durable pending
   requests whose original turn is known to be gone do not delay handover; the successor
   reloads them, including saved answers. A busy target
   shows "hirdd on &lt;target&gt; will update when idle", with **Update now** behind a confirmation.
   In egui the confirmation names the interrupted turns and starts on **Cancel**. Update now
   takes a click or Space on the focused button.
3. **A hub is newer than the UI.** On attach, the UI offers to update **itself** to that hub's
   exact build:
   - **Windows:** the installer (Setup).
   - **Linux window:** the in-place swap (P436).
   - **Android:** the APK, verified and installed with one tap.

   This holds with one hub or many. With several hubs on different builds, the UI goes to the
   **newest** hub's build, never older than any hub. Each older hub then falls under rule 1.
   On desktop the blocking update page keeps the message, progress, update controls and
   saved-hub navigation in a centered, width-limited card. Long messages wrap and the card
   remains scrollable in a short window. The layout does not change update eligibility or
   the selected release.
4. **Everything is on the same build, and GitHub has a newer release.** The UI offers
   **Update HIRD** to that release. After it restarts it is newer than its hubs, so rule 1
   offers each hub's update, one click each, with a confirmation if agents are running.
   - **Windows:** the installer updates the window AND a native hub on the same PC together,
     because they are the same `hird.exe`. A hub in WSL or elsewhere still goes through rule 1.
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
     `manifest.json` when it is beside it. It installs `~/.local/bin/hird`, the `.desktop` (with
     the binary's absolute `Exec`, no arguments) and the icon, and records them in
     `$XDG_DATA_HOME/hird/installed-files`. Run again, it upgrades, and the P436 updater keeps
     updating the same paths. The hub unit is the app's: on an upgrade `install.sh` runs
     `hird autostart sync`, and `uninstall.sh` runs `hird hub --retire` and `hird autostart off`.
     Only if the app cannot do that does it remove HIRD's unit files itself. `uninstall.sh`
     removes only the listed files. Removing HIRD keeps data unless the user asks otherwise:
     `--purge`, confirmed. Hubs on other computers are not touched. CI runs both scripts in a
     temporary `HOME`.
   - **Uninstalling on Windows with the hub moved into WSL** offers to remove that WSL hub
     service too. Data is kept by default, and the uninstaller says that the Windows target
     stops being reachable.

## Browser extension

The optional `browser-extension` zip carries the GitHub release's build id. The release
manifest (`manifest.json`) lists its size and SHA-256. The zip sits outside the UI, hub and
daemon update sequence. Neither HIRD nor the browser updates an unpacked install. [Verify the new zip](install.md#browser-extension),
replace the contents of the original folder and click **Reload** in each profile's extensions
page. The manifest key keeps the id stable and the pairing stays in the profile. HIRD does
not publish the extension to any store.

## Coordinator contract

`hird_core::update` owns the build comparison and exact release lookup. The lookup returns the
release and its validated manifest for a complete `<version>+<id>` label. Installers select their
platform component from that manifest and check the file's size and SHA-256 again immediately
before installation. The hub installers keep using the shared `updater::find_manifest` or
`updater::find_build` entry points. Android calls `NativeController.resolveUpdate(build)` on the
update worker, passing an exact label or null for latest. On success it receives
`{build, name, url, size, sha256}` from the manifest's `android` entry.

The controller exposes `shell.updates` with `ui` (null or `{build, source}`, with source
`hub` or `github`), `hubs` (each `{id, name, build, relation, offer}`, with relation
`uiBehind`, `hubBehind`, `equal`, or `unknown`; offer is null or the exact build to request),
and `daemons` (each `{id, name, status, canUpdateNow, requiresConfirmation, confirm}`;
`requiresConfirmation` holds only while turns run on the target, and `confirm` is then the
`{title, text}` to ask with, saying how many turns **Update now** interrupts).
The existing hub progress row and update commands carry the request outcome and confirmation.
A successful hub update remains in Settings for inspection. On Android, the automatic
update overlay excludes completed successes with no new offer, while real offers,
in-progress updates and failures stay visible.
`hub/update/request {build, opId}` is the same frozen request after hello on every route, including
when hello reports a mismatch. Unsupported hosts return a reason.

An update warning is active for up to 30 minutes after its outcome was recorded. The hub
re-reads the record when a client connects. Windows and WSL hubs also recheck active warnings
while clients are connected. On Windows with a WSL hub, it uses the installed `hird.exe` version and the
running WSL hub build. If both reach or exceed the requested build, the open About view shows
the verified outcome in place of the failure. If only the WSL hub reaches it, About says
Windows is still pending. Expiration clears the warning for that operation. Reconciliation
keeps the original update records for diagnosis.


Android runs one controller per saved hub. It passes their `shell.hub` records (with the saved
slot as `id` if needed) to `NativeController.updateOffers(ownBuild, hubsJson, latestBuild)`.
The result has the same `ui` and `hubs` fields. Its UI action updates this phone to `ui.build`
and each hub action goes to that hub's controller. Daemon rows and actions come from the
individual controller's `shell.updates.daemons`. After confirmation, Android sends
`updates.daemonNow {id}` to that controller. When any known hub is newer, the UI offer uses
the highest hub build. Older hubs can be updated after the UI reaches that build. With equal
hub builds a newer verified GitHub release can be offered to the UI.

The desktop keeps the last observed build for each saved route. It refreshes inactive local
socket and Tailscale routes in the background and observes a bridged hub through its normal
attach when selected. Unknown builds cannot establish that every saved hub is equal.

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
  service. The Windows window can send the same request over its bridge. If Windows already
  runs the requested build, the operation needs only the WSL step. The service can restore the previous Linux binary on a failed startup. A failure
  after Setup identifies the Windows build as updated and offers recovery for the WSL hub.
  After an offline YAAC import, the Windows move record can be missing in HIRD. When updating,
  the WSL hub may copy the legacy Windows move record only if its hub ID and distro match, and
  Windows HIRD has that same WSL route selected. An existing HIRD move record is never
  overwritten. Setup must use the installed Windows HIRD executable, not the cached migration
  bridge under `.hird/daemon/`.
- **Setup and Uninstall.** Both request release of the Windows interop bridge through a
  session-local event. A bridge from before the event can be released through the WSL service's
  P416 maintenance session. Uninstall offers to disable and remove that service separately,
  keeps its data, and tells the user the Windows target becomes unreachable.

## The Android app

The phone's cards for each rule, with one hub or several, are described in
[14](14-android.md) (Updates) and [android/README.md](../android/README.md#releases-and-updates).
The owner's report that led to this page: a phone older than its updated PC said only that the
builds differ. Its refused controller dropped the hub's build (the copy was Linux-only), so no
card could name the build to install. Every client now keeps it (`refused_client`, tested in
`a_refused_older_client_still_reports_the_hubs_build` and `UpdateCardsTest`).

## Linux hub host (P455)

**Confirmed by the owner, 2026-11-30 (P455; it implements rules 1, 5 and 6 above for a hub on Linux).** Code:
`crates/hird-hub/src/hub_service.rs`, `crates/hird-hub/src/autostart.rs`,
`crates/hird-app/src/local_hub.rs`, `crates/hird-app/src/linux_hub_update.rs`.

### What runs the hub

`hub/hello` says what runs the hub in `hubKind`. Clients use it to pick the update mechanism.
An older hub leaves it out, and an unknown value reads as `unknown`.

| `hubKind` | The hub is… | Updated by |
| --- | --- | --- |
| `standalone` | started by hand, by the window, or by an XDG login entry | hand; a window here migrates it (below) |
| `userUnit` | the main process of a `systemd --user` unit, including in WSL | P453 |
| `systemUnit` | the main process of a system unit on Linux, outside WSL | P453 |
| `wsl` | the system unit of a hub inside a WSL distro (P416) | P423/P432, or P453 without a Windows target |
| `windows` | a native Windows hub | Setup |

A Linux hub reads its kind from `/proc/self/cgroup` and verifies the unit's main PID.
A system unit inside WSL is `wsl`; a user unit there remains `userUnit`, even
with a `windowsInterop` target. Updating that user unit replaces only the Linux
hub binary and never runs Windows Setup. A separately managed Windows daemon
bundle remains the responsibility of its launcher or installer.
A Windows hub sets `windows`.

Linux stages executable files for both the desktop and hub with `/usr/bin/tee` (coreutils).
The writer exits before HIRD checks the version or replaces the installed file. This keeps
concurrent process launches from holding the file open for writing and blocking its first
execution (`ETXTBSY`).

### On this computer, on Linux

**On this computer** and **Run a hub on this computer** run the hub as the `systemd --user`
unit `~/.config/systemd/user/hird-hub.service`. This is the unit name that transferred hubs
use (P450/P453):
- `ExecStart=<data>/bin/hird hub --if-wanted` with the profile's directories, `HOME` and
  `PATH`.
- `Type=exec`, `KillMode=process`, `Restart=on-failure`, `RestartSec=2`.
- The rollback checker's hooks (below).
- `WantedBy=default.target`.

`<data>/bin/hird` is a copy of the window's binary, made when the unit is first installed. The
hub updates that copy itself through P453. The window's own binary is never what the service
runs, so window and hub update independently.

- **Start at login** enables or disables the unit. With it off, the unit stays installed and
  the window starts it on demand. The hub still exits when idle, cleanly, and is not
  restarted.
- **A newer window meets an older stopped hub.** It puts its own build at `bin/hird` before
  starting the unit. It never does this to a hub that is newer, and never while an update of
  `bin/hird` is waiting for its check.
- **Fallback:** only when `systemctl --user show-environment` fails (no user manager) does
  HIRD use the XDG entry `~/.config/autostart/hird-hub.desktop` and start the hub as a
  detached child, as before.
- **Scratch profiles:** a profile set with `HIRD_CONFIG_DIR`/`HIRD_DATA_DIR`/`HIRD_RUNTIME_DIR`
  other than the defaults also uses the fallback. It never takes over the user's one
  `hird-hub.service`.
- **Migration.** An existing XDG-started local hub moves to the unit on its next start
  (`hird autostart sync`, the installer, or the window starting it). The unit is installed,
  enabled if the XDG entry was there, and the XDG entry is removed.
- **Remove This PC** stops the hub (`hub/local/retire`). It then disables and deletes:
  - the unit and its rollback unit;
  - HIRD's drop-ins (`60-hird-rollback.conf`, `90-hird-keep-agents.conf`).

  The data directory stays, `bin/hird` included.
- **`hird autostart off`** only disables the unit at login.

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

Every hub unit HIRD writes carries the checker. That is the local hub's user unit and the WSL
hub's system unit; a user unit `hirdd` wrote before this build gets the
`hird-hub.service.d/60-hird-rollback.conf` drop-in from the hub before its next update. The
checker is `<data>/bin/hird-hub-guard`, a POSIX `sh` script that the **old** build writes just
before the swap. It reads only `hub-update.json` (`state`, `opId`), renames
`bin/hird.prev` back over `bin/hird`, and writes what it did to `<data>/hub-update.guard`. It
never runs the new binary. Its hooks:

| Hook | Covers |
| --- | --- |
| `ExecStartPre=-…guard pre` | counts the new build's starts. A second start while the record is still `restarting`/`checking` restores `hird.prev`: the binary never exec'd, or it crashed before its self-check. |
| `ExecStartPost=-…guard post` | the record has not settled 150 s after the start, which is longer than the build's own 120 s check: restore `hird.prev` and `SIGKILL` the main process, so the unit restarts on the old build. This covers a hang. `TimeoutStartSec=300` covers the wait. |
| `OnFailure=hird-hub-rollback.service` | the unit failed, including systemd's start limit. The checker runs as `ExecCondition` (as the hub's user); when it rolled back, the unit is `reset-failed` and started again. Only those two fixed `systemctl` commands run with the manager's rights (`+`). On systemd 255 `OnFailure=` also fires on a failure that is about to auto-restart, so this hook usually acts first. |

The old build, back, turns the checker's note into the record's `rolledBack` with why. Every
client then hears it as `hub/update/progress {phase: failed}` for 30 minutes (P453). Nothing is
retried.

**Before the swap**, the hub also checks that the unit's **effective** `KillMode` is
`process`, both before downloading and right before the swap. Otherwise it refuses and names
the fix (`hird hub-service-migrate` for a user unit). This covers user and system units.

A WSL system unit installed before this build gets the checker from a root session.
`hub_service::add_guard_script` adds the drop-in and the rollback unit. Without it, such a unit
keeps only the new build's own check.

Live test: `crates/hird-app/tests/hub_update_rollback.rs` (`--ignored`). It uses a scratch user
unit, a temporary HOME, and a "new" `bin/hird` that never execs, crashes, hangs, or hits the
start limit; each time the previous build comes back, answers, and records `rolledBack`.
