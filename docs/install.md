# Installing YAAC

## Linux desktop on Arch

Download `yaac-linux-x86_64.tar.gz` from the same release as the hub, and that release's
`manifest.json`. The archive holds the egui desktop binary, an application launcher, an icon,
`install.sh` and `uninstall.sh`. The binary targets x86_64 Linux with glibc 2.35 or later.

In a Hyprland session, use your GPU's EGL/OpenGL and Vulkan drivers (Mesa or the matching
NVIDIA userspace drivers). The file picker uses `xdg-desktop-portal` and a FileChooser
backend such as `xdg-desktop-portal-gtk`, which can run alongside
`xdg-desktop-portal-hyprland`. For rendering in software, install Mesa's CPU drivers.

### Install from zero

With `manifest.json` in the same directory as the archive:

```sh
tar -xzf yaac-linux-x86_64.tar.gz
./yaac-linux-x86_64/install.sh
```

`install.sh` runs as you, never as root (17-updates rule 6). It:

- checks the archive's size and SHA-256 against its `desktop-linux-x86_64` entry in
  `manifest.json` (using `python3` or `jq`), and checks that the binary prints that build's
  `yaac --version`. If the check fails, it installs nothing. Without a manifest beside the
  archive, it says the archive was not checked. To check it by hand, compare
  `wc -c` and `sha256sum` of the archive with the manifest entry. `--no-verify` skips the
  check.
- installs `~/.local/bin/yaac`, `$XDG_DATA_HOME/applications/yaac.desktop` and
  `$XDG_DATA_HOME/icons/hicolor/scalable/apps/yaac.svg` (`$XDG_DATA_HOME` defaults to
  `~/.local/share`). Each file is renamed into place over a temporary copy. The launcher's
  `Exec` is the binary's absolute path, so it works when the session's `PATH` lacks
  `~/.local/bin`. It never adds an argument such as `--hub`.
- copies `uninstall.sh` to `$XDG_DATA_HOME/yaac/uninstall.sh`. It records the four files in
  `$XDG_DATA_HOME/yaac/installed-files`, and the uninstaller removes only these.
- refreshes the desktop and icon caches with `update-desktop-database` and
  `gtk-update-icon-cache`, if they are installed.
- never creates, starts or restarts a hub, and never touches settings or data. It prints what
  it did and how to start YAAC: from the application launcher, or `~/.local/bin/yaac`.

If you already use `~/.local/bin/yaac` for a manually installed headless hub, the window's
binary replaces it. It is the same program with a window.

### Upgrade

Run the new archive's `install.sh` the same way. It is idempotent, and on an existing install
it acts as an upgrade: it says which build it replaced. An open window keeps its build until
restarted. On an upgrade it runs the new build's `yaac autostart sync`, so the app updates a
wanted local hub's login start (its systemd user unit, or the XDG entry). It does not restart
that hub. A newer window offers **Update YAAC on this computer** (rule 1). The window's own
updater ([P436](#updating-on-linux-p436)) updates the same three paths in place. It keeps the
absolute `Exec` line, so the two ways of updating can be mixed.

### Remove

```sh
~/.local/share/yaac/uninstall.sh            # keeps settings and data
~/.local/share/yaac/uninstall.sh --purge    # also deletes them, after typing "delete"
```

The archive's own `uninstall.sh` works the same way. If a hub runs or is set up on this
computer (its systemd user unit, its XDG login entry, or its socket), the uninstaller asks the
app to stop it: `yaac hub --retire` (as removing **This PC** in Settings → Hubs, which also
removes the hub's unit files), then `yaac autostart off`. The agents on the targets keep running. Only if the app cannot do that
does it disable the unit and remove the unit files YAAC writes (`yaac-hub.service`,
`yaac-hub-rollback.service`, the `60-yaac-rollback.conf` and `90-yaac-keep-agents.conf`
drop-ins) and the login entry. It
then removes the files listed in `installed-files`, and nothing else.

Settings (`$XDG_CONFIG_HOME/yaac`) and data (`$XDG_DATA_HOME/yaac`) are kept unless `--purge`
is given. `--purge` asks for confirmation, or takes `--yes` instead. It refuses if the hub
might still be running. `~/.yaac`, the agent daemon a hub uses to run agents on this computer,
is always kept, because a hub elsewhere may use this computer as an SSH target. Delete it by
hand if no hub does. Hubs on other computers are not touched.

`scripts/test-linux-install.sh` tests install, upgrade, the manifest check, uninstall and
`--purge` in a temporary `HOME`. With an extracted archive as its argument, it also installs and
removes the real binary. CI runs it on every Linux desktop build.

### Using it

Enable **Settings → Android → Allow the Android client over Tailscale** on the hub's
computer. Sign into Tailscale with the same account on Arch. Open YAAC and enter the hub's
Tailscale name or address in **Add a hub**. To open a window on a specific hub from a terminal:

```sh
"$HOME/.local/bin/yaac" --hub desk.tailnet.ts.net
```

Use `host:port` to override port 47380. The address applies to this launch only. Choose
**Run a hub on this computer** to enable a local hub on Arch. Installing the tarball or
opening the launcher for the first time leaves the local hub off until that choice is made.
The local hub then runs as the `systemd --user` unit `yaac-hub.service` from a copy of YAAC at
`<data>/bin/yaac`. Without a user manager it uses XDG autostart instead
([17](17-updates.md#on-this-computer-on-linux)).
For a per-user install, the window can [download and install updates](#updating-on-linux-p436).

For a test build from source, set the numeric id from the Windows hub's `yaac.exe --version`
when compiling. For example, to attach to `yaac 0.1.0+1067`, use workspace version `0.1.0`:

```sh
YAAC_BUILD_ID=1067 cargo build --release -p yaac-app --bin yaac
target/release/yaac --version
```

Run the build from the matching release source when available. For a local hub with embedded
daemon deployment, also build the daemon bundle with that id
(`cd daemon && npm ci && YAAC_BUILD_ID=1067 npm run build`) before running Cargo.

## Linux hub

The `yaac-hub-linux-x86_64` release asset is the stripped headless hub for x86_64 Linux
with glibc 2.35 or later.
Check its size and SHA-256 against the same release's `manifest.json`. For a manual install,
copy it into a user-owned directory on `PATH` and run it as the user whose harnesses it drives.

```sh
install -D -m 755 yaac-hub-linux-x86_64 "$HOME/.local/bin/yaac"
yaac --version
yaac hub
```

The hub uses `$XDG_CONFIG_HOME/yaac` and `$XDG_DATA_HOME/yaac` (defaulting to
`~/.config/yaac` and `~/.local/share/yaac`). Its attach socket is
`$XDG_RUNTIME_DIR/yaac/hub.sock` or `<data>/run/hub.sock` if there is no XDG runtime
directory. Use `yaac quit` to stop the hub and `yaac autostart on|off|status` to manage the
login entry. The login entry is the hub's `systemd --user` unit where the user manager answers,
else the XDG entry; `off` disables the unit but keeps it installed. `yaac hub` is an explicit
start for a manually managed hub. `yaac autostart sync --start` applies the login setting only
for a wanted local hub, and migrates an XDG entry to the unit
([17](17-updates.md#on-this-computer-on-linux)).

A hub run by a systemd unit from `<data>/bin/yaac` (what a transfer and **On this computer**
set up) is updated from any window or phone with **Update YAAC on <pc>**
([below](#updating-a-linux-hub-service-p453)); a hub started by hand is updated by hand. `hub/hello`
says which it is (`hubKind`, [17](17-updates.md#what-runs-the-hub)).

On a transferred hub, `tailscale` must be on `PATH` and signed in. The hub listens on its
Tailscale addresses on port 47380 when the Tailscale setting is enabled. On the old host,
`yaac hub` prints the new address and exits when the data directory has `moved.json`.

The Linux binary embeds the daemon. Its local target uses the same installation as an SSH target
under `~/.yaac` (or `YAAC_HOME`). It reuses the installed Node.js and daemon builds and can
install the embedded daemon and fetch the pinned Node.js when needed.

### Restarting a systemd hub

A Linux hub transferred to a host with a systemd user manager uses `yaac-hub.service`.
A hub transferred from Windows into its own WSL distro uses the system service of the same
name. Both units set `KillMode=process`. On a service restart the new hub reconnects to the
existing local `yaacd serve`, whose agents continue running and journaling.

For a Linux user service installed by an older build, run the **new** binary's migration
command before the first manual restart. It writes a drop-in under
`${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/yaac-hub.service.d/` and reloads the user
manager while the old hub is still running. The Linux in-app installer and
`yaac autostart sync` do this automatically when that user unit exists.

```sh
"$HOME/.local/bin/yaac" hub-service-migrate
systemctl --user restart yaac-hub.service
```

For a manually authored unit, include `KillMode=process` in its `[Service]` section. Check the
effective setting with `systemctl --user show -p KillMode yaac-hub.service` after reloading
systemd. The service and its children still share a cgroup, so explicitly killing the whole
cgroup, shutting down the machine or terminating the distro can stop them.

## Windows installer

**Decided** (D134): YAAC ships on Windows as an **Inno Setup** `setup.exe`, installed **per
user, without administrator rights**. The installer is `installer/yaac.iss`; it is built from
WSL with `scripts/build-installer.sh`, which builds the release `yaac.exe`
(`scripts/build-windows.sh`), reads the version from the workspace `Cargo.toml`, and writes
`dist/windows/YAAC-Setup-<version>+<id>.exe` (the build id, [02](02-architecture.md#build-ids)).
Inno Setup 6 must be installed on the Windows side
(`winget install --id JRSoftware.InnoSetup -e --scope user`); the script finds `ISCC.exe`
there, or takes `$ISCC`. Published releases are built by CI instead ([Releases](#releases)).

The window and the hub are the same `yaac.exe` (`yaac` and `yaac hub`,
[02](02-architecture.md#processes)). The window uses egui (P594). The installer includes
the Node.js runtime and `yaacd` bundle for native Windows provider discovery under **Local**. The hub also embeds the bundle it
installs inside WSL after the distro is added in **Settings → Targets → WSL**.

Windows Setup includes the x64 Mesa llvmpipe software OpenGL driver. It adds about **56 MiB**
to the installed files before installer compression. **Automatic** uses it on software-only
Windows sessions and falls back to Direct3D 12 (WARP) if Mesa cannot start. The Windows build
stages the pinned DLL with its Mesa, LLVM and zlib licence notices. A local installer build
uses `bsdtar` from `libarchive-tools` on Debian or Ubuntu WSL to extract the verified download.
The driver and provenance are under `renderers\mesa-26.3.1` within the installation folder.
See [Windows software OpenGL](02-architecture.md#windows-software-opengl-p595).

## What goes where

| What | Where |
| --- | --- |
| `yaac.exe` | `%LOCALAPPDATA%\Programs\YAAC\` — no directory page; `/DIR=<folder>` picks another |
| `yaacd.mjs`, `runtime\node.exe` and Node.js license | Beside `yaac.exe` and in its `runtime` subdirectory |
| Mesa llvmpipe WGL DLL and licence notices | `renderers\mesa-26.3.1` under the installation folder |
| Native daemon state, runtime and daemon builds | `%USERPROFILE%\.yaac\` (or `YAAC_HOME`) |
| Start menu shortcut **YAAC** | the user's Start menu programs folder |
| Desktop shortcut (optional, unticked by default) | the user's desktop |
| Uninstaller | `unins000.exe` beside `yaac.exe`, listed in *Apps & features* for this user (`HKCU\…\Uninstall\{68D966F3-0510-46E4-9581-B0279B70C15D}_is1`) |
| The hub's login entry | `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`, value `YAAC hub` = `"<install folder>\yaac.exe" hub --if-wanted` — written by YAAC itself, see below |

The installer writes nothing else. YAAC's own data stays where YAAC keeps it
([02](02-architecture.md#where-state-lives)): settings, `local-hub.json` and `display.json` in `%APPDATA%\yaac`,
the cache, drafts, relay queue, runtime cache, and YAAC's generated SSH keys and confirmed host
keys in `%LOCALAPPDATA%\yaac` (`YAAC_CONFIG_DIR` and `YAAC_DATA_DIR` move them). The startup
snapshot contains conversation text. A `YAAC_DATA_DIR` override must point to a folder
private to your Windows user.

The setup is not code-signed. Windows SmartScreen therefore says *"Windows protected your PC"*
with *Unknown publisher* on the first run of a downloaded copy; *More info → Run anyway*
continues. `yaac.exe` itself is unsigned too.

## The commands the installer uses

The installer never duplicates what YAAC knows. It runs these `yaac` commands (they work by
hand too, and read the same environment as the window and the hub, so a test profile is
honoured everywhere):

| Command | What it does |
| --- | --- |
| `yaac quit [--wait-for <exe>]` | Asks the window to close (the tray's *Quit*, through a named event beside the single-instance one), waits until it has, then sends the running hub `hub/shutdown` — it checkpoints its stores and exits; turns keep running on the targets, where `yaacd` journals everything (invariant #8) — and waits for its lock to be released. With `--wait-for`, it then waits until that file can be opened for writing (no process maps it any more). Nothing running: nothing to do. |
| `yaac autostart on\|off\|status` | Opts in and enables the login entry, removes the entry, or reports whether it is installed. |
| `yaac autostart sync [--start]` | For a wanted local hub, applies *start at login* (`always` in `hub.json`) and starts the hub detached if `--start` is given and login launch is on. A fresh profile has no login entry or hub to start. A retired or moved hub stays off. |
| `yaac hub --activate` | Enables this PC's hub and its login entry, starts it, and reuses any existing data. |
| `yaac hub --retire` | Checkpoints and stops this PC's hub and removes its login entry. Retains hub data and settings. Refuses while a move or hub update is in progress, or after the hub has moved. |
| `yaac remove-data` | Deletes YAAC's host-side folders: the config, data, and (if separate) runtime directories. Refuses while the hub runs, and leaves alone a folder that does not look like YAAC's (not named `yaac` and holding none of its files). |

A newer hub refuses `hub/shutdown` from an older build (N14), so the installer always runs
`quit` with the **installed** executable, the build the hub was started from, copied to its
temporary folder first so the installed file itself is not held open.

## Install and upgrade

1. **Before any file is replaced** (`PrepareToInstall`), Setup signals the Windows interop
   bridge to release the installed `yaac.exe`. It closes the Windows window and native hub
   with the installed build's `yaac quit`. If a legacy bridge still holds the file, the
   installer uses a short WSL maintenance session to release it and reports any error. The
   installer runs per user.
2. `yaac.exe` is copied in; the shortcuts are written.
3. `yaac autostart sync --start` runs from the installed copy. For a wanted local hub with
   login launch enabled, the entry points to the installed `yaac.exe` and the hub starts
   again. A fresh install leaves the local hub off. The window asks where to connect when
   it first opens.
4. The finish page's **Launch YAAC** (ticked) opens the window. A silent install
   (`/SILENT` or `/VERYSILENT`) does not open it, unless it was given **`/RELAUNCH`** (what the in-app
   updater passes): then the installed `yaac.exe` is started once setup has finished. A setup
   that failed runs neither.

Installing the same or another version over an existing install follows the same steps, in
the same folder (the folder of the first install is kept).

## Choosing a local hub

The first-run page offers a hub on this computer or on another computer. Later, **Settings →
Hubs** can remove or re-add **This PC**. Removing it stops the hub and disconnects its clients,
including phones over Tailscale. The hub reports its Tailscale setting and attached remote
client count for the confirmation. Running turns continue in `yaacd` on the targets.
Re-adding **This PC** reuses its settings, drafts, cache, relay queue and SSH keys.

The choice is saved per user in `local-hub.json` beside the hub settings. When upgrading an
older profile without that file, existing hub settings, stores or a login entry indicate a
wanted local hub. A move record suppresses local launch. A hub moved into WSL remains under its
existing systemd service. On Linux, removing **This PC** also disables and deletes the hub's
`systemd --user` unit, its rollback unit and YAAC's drop-ins; `<data>` (with `bin/yaac`) stays.

## Uninstall

1. If this PC's hub moved to WSL, the uninstaller asks **Also remove the YAAC hub service in
   WSL <distro>?**. The default is **No**. A silent uninstall removes the service only with
   `/REMOVEWSLHUB=yes`. The WSL hub's data is kept in either case. The Windows target becomes
   unreachable once its installation is removed.
2. The uninstaller separately asks **Also remove YAAC's settings and data?**. The default is
   **No**. A silent uninstall keeps the Windows data unless given `/REMOVEDATA=yes`.
3. It closes YAAC, releases the interop bridge and turns off the native login entry. If
   requested, it disables the WSL unit and removes its files through a short
   `wsl.exe -d <distro> -u root` session. Windows elevation is unnecessary.
4. Setup removes the program files, shortcuts and the *Apps & features* entry. The Windows
   profile remains available for reinstall unless the user selected data removal. The user's
   own SSH configuration and each target's files remain in place.

## Releases

**Decided** (D136): releases are made by GitHub Actions, `.github/workflows/release.yml`, on a
push of a tag `v*` (it must equal `v<version>` of the workspace `Cargo.toml`) or by hand
(*Run workflow*, which tags the commit `v<version>-build.<id>`). The repository is public, so
releases are read without a token. If a release run fails after reserving its build number,
use the optional `retry_build` input to reuse the next unpublished number. All checks and
builds run again.

| Job | Runs on | Does | Produces |
| --- | --- | --- | --- |
| `checks` | `ubuntu-latest` | Two parallel jobs run the full Rust workspace suite and the daemon and manifest suites. Rust test builds restore cached dependencies and use a profile without debug symbols. | test results |
| `build` | `ubuntu-latest` | Runs alongside the checks. Builds the daemon bundle and runs `scripts/build-windows.sh` with MinGW-w64 and the `x86_64-pc-windows-gnu` Rust target. It caches Cargo's release dependencies separately from the Linux test cache. | `yaac.exe` (window and hub, with `yaacd` embedded), `yaacd.mjs`, `yaacd-mcp.mjs`, the exe's `yaac.ico` |
| `linux-hub` | `ubuntu-22.04` | Uses the same build id, embeds the daemon bundle, and builds with `--no-default-features --features hub`. | `yaac-hub-linux-x86_64` |
| `linux-desktop` | `ubuntu-22.04` | Builds the desktop with ALSA dictation capture and CEF support at the same build id. Packages the binary, launcher and icon. Stage the [Linux CEF runtime](../crates/yaac-preview/README.md#dev-run-on-linux-x64) separately. | `yaac-linux-x86_64.tar.gz` |
| `installer` | `windows-latest` | `ISCC.exe installer\yaac.iss` with the same `/D` defines as `scripts/build-installer.sh`. Inno Setup 6 is preinstalled on GitHub's Windows images (actions/runner-images lists it); the job installs it with Chocolatey only if it is missing | `YAAC-Setup-<version>+<id>.exe` |
| `android` | `ubuntu-latest` | After `build`: the Rust Android targets, `cargo-ndk`, NDK 27 and the Android 36 platform (sdkmanager on the runner image), `libyaac_android.so` for `arm64-v8a` only (phones; x86_64 is for the emulator and stays out of release APKs) with the same `YAAC_BUILD_ID`, then `./gradlew assembleRelease` signed with the release key from the `ANDROID_*` secrets; the APK's versionCode and signature are checked. Cargo's Android dependencies and Gradle's are cached | `yaac-android-<version>-build.<id>.apk` |
| `release` | `ubuntu-latest` | After the checks and builds succeed, runs `scripts/make-manifest.mjs`, then `gh release create <tag> … --latest` with the job's `GITHUB_TOKEN` (`contents: write`, this job only) | the release |

A release holds `YAAC-Setup-<version>-build.<id>.exe` (asset names keep to letters, digits,
`.`, `-` and `_`, which GitHub never renames), `yaac.exe`, `yaac-hub-linux-x86_64`, `yaac-linux-x86_64.tar.gz`, `yaacd.mjs`, `yaacd-mcp.mjs`,
`yaac-android-<version>-build.<id>.apk` (the Android app; signing and updating it are in
[android/README.md](../android/README.md#releases-and-updates)), and `manifest.json`. Actions are pinned to commit SHAs.

When the dependency hash changes, each Cargo cache can restore from a compatible runner and
toolchain. Cargo checks which entries are still valid. Release executables and manifests
are collected from the current build after it runs with its own build id.

**Build ids.** Every artefact of a release carries `<version>+<id>` with
**id = 1000 + the workflow's run number** (`RELEASE_BASE` in the workflow), passed to the
build as `YAAC_BUILD_ID`. CI ids are the release ids. `scripts/build-id.sh` hands an id given
in `YAAC_BUILD_ID` straight back without touching the local counter, and refuses to count a
local build past 999, so every release is newer than every local build (P87).

### The manifest

`manifest.json`, written by `scripts/make-manifest.mjs` (`node --test
scripts/make-manifest.test.mjs` tests it; `scripts/testdata/manifest.sample.json` is the
sample the Rust parser is tested against):

```json
{
  "schema": 1,
  "version": "0.1.0",
  "build": 1005,
  "tag": "v0.1.0",
  "releasedAt": "2026-11-21T12:00:00.000Z",
  "artifacts": [
    { "name": "YAAC-Setup-0.1.0-build.1005.exe", "component": "installer", "version": "0.1.0+1005",
      "size": 9123456, "sha256": "<64 hex>", "url": "https://github.com/lelemm/yaac/releases/download/v0.1.0/YAAC-Setup-0.1.0-build.1005.exe" },
    { "name": "yaac.exe", "component": "app", … },
    { "name": "yaac-hub-linux-x86_64", "component": "hub-linux-x86_64", … },
    { "name": "yaacd.mjs", "component": "daemon", … },
    { "name": "yaacd-mcp.mjs", "component": "daemon-mcp", … },
    { "name": "yaac-android-0.1.0-build.1005.apk", "component": "android", … }
  ]
}
```

`schema` is the format: a reader uses only the schema it knows (a manifest of another one
offers no update) and ignores fields it does not know, so fields are only ever added.
`build` is the number the updater compares; each artefact's `version` is its own version with
the same build id. The Windows updater reads the installer, the Linux desktop updater reads
`desktop-linux-x86_64`, and the phone uses the `android` entry to check its download.

## Updating

**Decided** (D136, D145). The details are P87–P90 and P140–P141. A Windows build
with a numeric build id checks for updates. Development builds leave the updater off.

1. **At window startup and every 10 minutes while the window runs**, including in the
   tray, a worker sends a `GET` to `https://api.github.com/repos/lelemm/yaac/releases/latest`
   with the generic `User-Agent: yaac-updater`, then fetches that release's `manifest.json`.
   The worker uses the same 10 s timeouts for every check and sleeps between checks. Offline
   and HTTP failures are shown only in Settings → About → Components. A failed check keeps
   any existing update offer. After a rate limit the worker waits for the latest of the
   regular 10-minute interval, GitHub's reset time, and its `Retry-After` delay, when supplied.
   Click **Refresh** next to **Components** to check before the regular interval. A server
   retry delay or an installer already downloading or ready can defer that release check.
   The hub, command-line commands, and demo never make these checks. The hub fetches one
   release only when a newer phone asks for it ([below](#updating-from-the-phone)).
2. **A newer build** (`build` above this one's) puts an **update icon** in the title row
   beside Minimize: *"YAAC <version>+<id> is available · Download"*.
3. **Download** (a click): on a worker, into `%LOCALAPPDATA%\yaac\updates\` (YAAC's own
   data folder; earlier downloads there are deleted first). The icon becomes a **mini progress
   bar**, repainted only when it moves a visible step and at most ten times a second. The
   size and SHA-256 are checked against the manifest as the bytes arrive; a mismatch deletes
   the file. Only a verified installer gets **`pending.json`** (`build`, `version`, `path`,
   `sha256`, `size`, `attempted`). A failed download leaves the icon and periodic checks
   resume. Checks pause while downloading, waiting for restart, or installing. A verified
   installer stays selected even if another release is published while it waits. The
   restarted window checks for newer releases again.
4. **"Restart to update"** (a click): `pending.json` is marked `attempted`, the installer is
   started with `/SILENT /SUPPRESSMSGBOXES /NORESTART /SP- /RELAUNCH
   /LOG=<updates>\install.log`, and the window quits. Setup displays its progress window
   throughout installation. The installer closes anything left and
   stops the hub (`yaac quit`), replaces `yaac.exe`, starts the hub again (`autostart sync
   --start`, when *start at login* is on), and starts YAAC (`/RELAUNCH`).
5. **At the next start**, before the window opens:

   | `pending.json` | Then |
   | --- | --- |
   | missing | start |
   | unreadable, or its installer is outside the updates folder | delete it, start |
   | for this build or an older one (the update went in) | delete it and the installer, start |
   | newer, not yet attempted, installer still matches its hash | mark it attempted, run the installer as in 4, exit |
   | newer, but the installer no longer matches | delete it, start |
   | newer and already attempted (the installer failed) | delete it, start, and say once *"The update to YAAC … could not be installed"* with the log's path |
   | anything, and this is a development build | start, leaving it alone |

   An update can therefore be tried once; it never loops.

Settings → **About** → Components has a row **YAAC (latest release)**: the latest
release's build and whether this YAAC is behind it, or why the latest check is unavailable.
It also shows when the last check finished in local time, including after a failed check.

### Updating on Linux (P436)

**Confirmed (P436).** The Linux egui window checks GitHub at startup and every 10 minutes, with the
same title-row **Download** icon, progress bar, **Restart to update** action, and release status
under **Settings → About → Components**. Development builds skip the updater. If the running
executable or its directory cannot be updated by the current user, Components says *Updates
come from your package manager.*

- If a remote hub refuses the window because the hub runs a newer release, the mismatch
  page and title row offer that exact build, even if GitHub lists a newer release as latest.
  The update is downloaded only after a click. If the hub is older, the window says which
  build it runs and asks the user to update the hub to the window's build.
- The worker downloads `yaac-linux-x86_64.tar.gz` under `$XDG_DATA_HOME/yaac/updates` (by
  default `~/.local/share/yaac/updates`). Each executable path has its own subdirectory.
  As the bytes arrive the worker checks the manifest's size and SHA-256. The updater skips
  the archive's manual install and uninstall scripts. It extracts the
  archive into a temporary staging directory and checks that `yaac --version` prints the
  release's exact build before recording the verified archive in `pending.json`.
- **Restart to update** installs on a worker. The updater rechecks the archive, stages it,
  and atomically renames the new executable over the running executable's path. It also
  refreshes an existing launcher and icon at the paths above for the standard
  `~/.local/bin/yaac` install, preserving the launcher's `Exec` line. The window re-execs
  itself with its original arguments.
- A verified pending update can also install on the next start. YAAC marks it attempted
  before replacing files. If the attempt fails, the window reports it with the path to
  `install.log`. The same pending update is never attempted again.
- With **This PC** selected (P455), **Restart to update** updates the hub here first when it
  is a systemd service (`hubKind` `userUnit`/`systemUnit`). The window sends
  `hub/update/request` for the downloaded build and the hub takes the
  [P453 path](#updating-a-linux-hub-service-p453); agents keep running. The window restarts once
  the hub runs that build, and stays as it is if the hub's update fails. A hub started by hand
  or by XDG autostart is replaced by the restarted window and becomes the `systemd --user` unit.
  Without a user manager, installation waits until the window uses a remote hub. An update
  pending at startup is still not installed with This PC selected.
  [17](17-updates.md#a-linux-window-and-the-hub-on-the-same-computer).

### Updating with the hub in WSL

When the PC's hub runs in WSL, the interop bridge uses the installed Windows `yaac.exe`.
Setup holds a session-local event to release that bridge and keep it from opening a replacement
connection during the install. Setup also supports older bridges through the existing
[P416 maintenance session](15-hub-transfer.md#into-this-pcs-wsl-p416).

When the Windows window is attached to its WSL hub, it can ask that service to run both steps
of the exact-build update. If the hub is unavailable or predates this path, the window stages
the operation before Setup so its replacement knows which WSL service was stopped. The preflight preserves running agents, adds rollback hooks to a
legacy unit, and waits for the Windows executable to be released before starting Setup. The
updated window verifies the Linux hub binary of the same build, replaces it in WSL and restarts
the unit. If Setup finished and the WSL step failed, YAAC shows both outcomes and offers
**Retry**. After an interruption YAAC reports the uncertain step before offering recovery.

An admitted client can also request the WSL hub's update on [any attach route](17-updates.md).
If Windows already runs the requested build, this installs only the WSL hub binary.

### Updating from the phone

[The shared update coordinator](17-updates.md) offers **Update YAAC on <pc> to build <n>**
when a phone or desktop window runs a newer release build than that hub. The action sends
`hub/update/request { build, opId }` after confirmation. The local socket, `hub-bridge`, and
Tailscale all use the same request. It is part of the attach protocol's
[frozen core](09-compatibility.md#the-frozen-core) and can be used after a build mismatch.

If a hub is newer, the phone instead offers **Update YAAC on this phone to build N**.
With several saved hubs the phone targets the newest observed hub. It downloads the APK
from that exact build's manifest, checks its size and SHA-256 again before opening the
Android installer, and asks for permission to install apps if needed. Once the phone and
its hubs agree on a build, it can offer a newer GitHub release.

| Check | Refusal |
| --- | --- |
| The client said `hub/hello` first, on any attach route. | `hello_required` |
| Both builds are release builds, `<version>+<digits>`, and the requested build number is **higher** than the hub's. | `update_not_newer` |
| The host can install YAAC this way. It runs on Windows, serves that PC from WSL with a `windowsInterop` target, or runs as a supported Linux systemd service. | `update_unsupported` |
| No other update is running or installing. | `update_in_progress` |
| An exact release has a manifest with the requested build and its host's required artifacts. Lookup accepts `v<version>` and `v<version>-build.<n>` and follows the release list's pages. | `update_unavailable` |

The answer comes once the release is found: `{ build, size }`. The work runs on a thread of the
hub's own, not on its I/O thread and not in its small upload pool (a download can take minutes).
It uses the window updater's code (`yaac-app/src/updater.rs`, `HubInstaller`): the installer is
downloaded into `%LOCALAPPDATA%\yaac\hub-updates\`, separate from the window's downloads.
Its size and SHA-256 are checked against that release's manifest during download and again
just before launching Setup. Then YAAC marks `pending.json` as `attempted`. Setup is started with `/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /SP-
/RELAUNCH /LOG=<hub-updates>\install.log`. From there it is an ordinary upgrade
([Install and upgrade](#install-and-upgrade)). The installer runs `yaac quit`, which closes the
window and stops the hub. It replaces `yaac.exe` and the `yaacd` bundle, then starts the hub
again if the hub is wanted, then `/RELAUNCH` opens the window. The update record reports
completion when the new hub answers. Native Windows Setup has no rollback step.

With [the hub in this PC's WSL](15-hub-transfer.md#updating-from-a-phone-p432), the size and
download progress cover both Windows Setup and the Linux hub. The WSL hub verifies the PC's move
record and stages Setup under the Windows updates folder, separately from the desktop's pending
update. The hub releases its Windows bridge and waits up to 15 seconds for
`yaac.exe local-daemon` to clear before starting per-user Setup through Windows interop. When Setup
finishes successfully, the hub replaces its Linux binary and exits so systemd can start the new
build. The hub relaunches the Windows window after releasing its socket. Setup's
`autostart sync --start` sees the move record and keeps the Windows hub off. Setup failure is
shown with the Windows install log path. If only the WSL step fails, the client reports that
Setup finished and offers another explicit update of the WSL hub.

Every step goes to every client that said hello, whatever its build, as
`hub/update/progress { opId, build, phase, done, total, message? }`. The phases are `checking`,
`downloading`, `installing`, `succeeded` and `failed`:

- **The phone** shows the step and the download's progress. When the connection drops while
  installing, it shows *"<pc> is updating…"* and attaches again with its usual backoff, even
  though its last hello was refused. On the phone's build it is attached as usual. On the old
  build it says the update did not go in and points at `install.log` on the PC.
- **A window open on the PC** shows *"Updating YAAC to build N, requested from another device"*
  before the installer closes it, and once more when installing starts.

**One request is one attempt** (invariant 10). The hub never retries. A failed download is
reported, nothing unverified is kept, and only a new tap sends a new request with a new
operation id. A connection lost before the answer is shown as unknown, and the request is not
sent again. At the window's next start, `pending.json` works as in [Updating](#updating). For
this build it is cleaned up. If it is still older (the installer failed), the window says so
once with the log's path.

Targets follow as after any update ([below](#how-targets-get-the-new-daemon)). The new hub
carries the new `yaacd` bundle, installs it on each target on its next connection, and asks the
older serving daemon to hand over when idle. The phone's request touches nothing on a target.

### Updating a Linux hub service (P453)

**Confirmed** (owner, 2026-11-30). A hub on Linux that runs as a systemd service — the user unit
`~/.config/systemd/user/yaac-hub.service` that `yaacd` writes when the hub
[moves to a Linux machine](15-hub-transfer.md), or a system unit like the WSL hub's (P416) —
updates its own binary when asked. When a window attached to it, or the phone, runs a newer
release build, the window's **Settings → Advanced → Hub** shows **Update YAAC on <pc> to build
<n>** and the phone shows its update card. After a confirmation the client sends the same frozen
`hub/update/request`. A window on the hub's own computer may send it too. Nothing updates the
hub by itself: there is no background updater, only the button.

The hub supports it only when it is the **main process of a systemd unit** (read from
`/proc/self/cgroup` and confirmed with `systemctl [--user] show --property=MainPID`) and runs
`<data>/bin/yaac`, not a link. A hub started by hand answers `update_unsupported`. A hub in WSL
that serves its PC's Windows takes [the P432 path](15-hub-transfer.md#updating-from-a-phone-p432)
instead.

1. **Find.** The release of exactly that build and its `manifest.json`, which must list
   `yaac-hub-linux-<arch>`. A system unit must restart on failure (`Restart=on-failure` or
   `always`); without it the request is refused before anything is downloaded. So is a unit
   whose effective `KillMode` is not `process` (P455): the restart would stop the agents.
2. **Download and verify.** Into a temporary file in `<data>/bin`, checking size and SHA-256
   against the manifest as the bytes arrive; the file is closed, made executable and run with
   `--version`, which must print `yaac <build>`. Only then is it `bin/yaac.new`. A failure
   deletes it and is reported; the hub keeps running.
3. **Restart policy.** A user unit with no restart policy gets the runtime drop-in
   `$XDG_RUNTIME_DIR/systemd/user/<unit>.d/50-yaac-update.conf` (`Restart=on-failure`,
   `RestartSec=2`) and `systemctl --user daemon-reload`. It lasts until the user's manager
   stops. Only the restart policy is set; the unit's `KillMode` is never touched.
4. **Checker.** `KillMode=process` is checked again. The old build writes the rollback checker
   `<data>/bin/yaac-hub-guard`. A user unit without its hooks gets the drop-in
   `~/.config/systemd/user/yaac-hub.service.d/60-yaac-rollback.conf` and
   `yaac-hub-rollback.service`, followed by a reload
   ([17](17-updates.md#rollback-that-does-not-depend-on-the-new-build)).
5. **Record, then swap.** `<data>/hub-update.json` is written (`restarting`, with the request's
   `opId`, both builds and the unit) and synced **before** anything changes. Then `bin/yaac`
   is hard-linked to `bin/yaac.prev` and `bin/yaac.new` is renamed over `bin/yaac`, so
   `bin/yaac` is always a whole binary.
6. **Restart.** The hub says `installing`, releases its socket and lock, and exits with status
   75; systemd starts the new binary.
7. **Check.** The new build marks the record `checking` first thing, then says `hub/hello` to
   its own socket. An answer with its build within 120 s makes the record `succeeded`.
8. **Roll back.** A new build that does not answer in time, or stops with an error, renames
   `bin/yaac.prev` back over `bin/yaac` (`rolledBack`, with why) and exits 75, so systemd
   starts the old build. A new build that systemd starts again while the record still says
   `checking` (it crashed) rolls back at once. Independently of the new build, the unit's
   checker restores `bin/yaac.prev` in three cases:
   - a second start before the record settled (the build never exec'd or crashed);
   - 150 s without it settling (the build hangs; it is killed);
   - the unit failed, including the start limit (`OnFailure=`, which then starts the unit
     again).

Clients reattach as after any hub restart: the phone and a remote window with their usual
backoff. On the new build the update is done. On the old build the hub sends each client, after
its hello and for 30 minutes, `hub/update/progress { phase: "failed", message }` with why (rolled
back, or *whether the update went in is not known* when the old build finds a `restarting` or
`checking` record). Nothing is retried (invariant 10): the button can be pressed again. A window
older than the hub then updates itself ([Updating on Linux](#updating-on-linux-p436)). Agent
turns keep running on their targets; the update itself stops no process, so with a unit
`KillMode` that keeps agent processes they outlive the restart.

By hand, the same steps are: download `yaac-hub-linux-x86_64` and `manifest.json` from the
release, compare size and SHA-256, `install -m 755` it as `bin/yaac.new`, rename it over
`bin/yaac`, and `systemctl --user restart yaac-hub.service`.

Development builds read `YAAC_DEV_RELEASES_URL=http://127.0.0.1:<port>/releases/latest` to try
this against a local release server; release builds always ask GitHub over HTTPS.

### How targets get the new daemon

The updater (the window's, or the hub's at the phone's request) downloads only the installer.
Targets never download YAAC from GitHub, and the
hub opens nothing new to reach them (invariant #1): the `yaacd` bundle is embedded in
`yaac.exe` (`yaac-hub/build.rs`, `config::embedded_bundle`), and the hub installs it on a
target in-band, over that target's one connection, when the target lacks that build
(stage 0's `PUT daemon`, [02](02-architecture.md#stage-0)). So installing a new YAAC gives
the hub a new `yaacd`, and each target receives it on its next connection. A target whose
serving `yaacd` is older is shown as older (D135) and moves to the new build by the rules of
[one serving daemon per user](02-architecture.md#one-serving-daemon-per-user): when nothing
is serving, stage 0 starts the newest installed build.

The hub then moves the target over: when the serving `yaacd` has a lower build number than
the bundle it just installed, it asks it to hand over when idle (`daemon/handover`), sees the
stream end, reconnects over the same single path, and stage 0 starts the newest installed
build. **Update now** in **Settings → Advanced → Hub** and on the thread banner does the same at
once, with a confirmation when it interrupts running turns. A pair of builds is asked at most once; if the old build
comes back, the target's row in Components says so instead of asking again
([how the hub does it](02-architecture.md#one-serving-daemon-per-user), P91–P93).

`yaacd-mcp.mjs` is not installed on targets: the daemon falls back to `yaacd mcp` from its
own bundle when the small bridge is not beside it.

## Testing the installer without touching the real profile

Every path the installer's commands use comes from the environment, so a throwaway profile is

```text
YAAC_CONFIG_DIR=<tmp>\config  YAAC_DATA_DIR=<tmp>\data  YAAC_AUTOSTART_KEY=Software\YAAC-test-<n>
YAAC-Setup-<version>.exe /VERYSILENT /SUPPRESSMSGBOXES /CURRENTUSER /DIR=<tmp>\app
<tmp>\app\unins000.exe /VERYSILENT /SUPPRESSMSGBOXES [/REMOVEDATA=yes]
```

with its own hub pipe and window events (both follow the runtime directory). The Start menu
shortcut and the *Apps & features* entry cannot be redirected: they are the real user's, and
the uninstall removes them again.

Setup registers the per-user AppUserModelID `YAAC.Desktop` and puts that identity on the
Start menu shortcut. Windows uses it for the hub’s native request reminders and their
notification preferences. Uninstall removes the registration.

### Mermaid diagram runtime

Windows Setup stages the pinned Mermaid JavaScript bundle, resvg WebAssembly converter and
Ubuntu Sans faces in `runtime/mermaid`. Both windows use the private Node executable and the
host's Edge or Chrome in a temporary headless profile. Each diagram is laid out locally with
network loads disabled. The renderer uses native SVG labels and converts text to paths before
rasterization. Additional scripts such as Han use available host fonts during conversion.

For a Linux development checkout run `npm ci --prefix tools/mermaid`. Put Node 22 on PATH and
install Chromium, or set `YAAC_MERMAID_BROWSER` to its executable. Run
`node --test tools/mermaid/render.test.cjs` to check themes, exports and parser errors.


## Bundled skills

The YAAC binary in the installer includes `yaac.create-yaac-theme`. The hub offers it in
Settings → Skills on the first run. Skills added by the user and overrides of the bundled
entry persist in the hub’s durable data across updates.
