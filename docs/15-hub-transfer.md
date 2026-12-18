# 15 — Moving the hub to another machine, and several hubs on desktop

**Confirmed** (P408, P409, P411–P413, P415, P416, P440, P452). The configuration rewrite (P410)
remains **Proposed**. P416 supersedes P414.

> **The owner's rule.** Hub transfer → the hub must be on one of the targets (Windows / WSL /
> SSH). Android usage → Tailscale with the hub.

## What the user sees

- **Settings → Advanced → Hub → Transfer hub to…** (desktop egui, Android). A drop-down lists every
  target with whether it can take the hub and why not (`hub/transfer/candidates`). Choosing one asks
  for a confirmation, then shows progress (`hub/transfer/progress`): checking, installing,
  copying (bytes), handing over, done / failed.
- When it is done every attached client (the window on the PC, the phone) is told the hub's new
  address (`hub/moved`), replaces the old hub in its saved hubs by the new one (same `hubId`), and
  attaches there. Nothing is lost: turns keep running in `hirdd` and are replayed (invariant 8).
  The phone keeps the entry's key, slot, label and data directory (device drafts, left-off marks,
  notification routing) and only changes its address ([14](14-android.md#several-hubs-p405)).
- **Several hubs on desktop (P412).** The Android model (P405/P406) comes to egui: a list
  of saved hubs — "This PC" (the local hub, local socket) plus any number of remote hubs over
  Tailscale (`AttachConfig::remote`) — a badge with the selected hub's initial left of the HIRD
  mark only when more than one is saved, a drop-down to switch, and **Settings → Hubs…** to add,
  remove and retry. Desktop keeps **one attached hub at a time** (switching detaches and attaches);
  the phone keeps running all of them for notifications. Saved hubs live in the host's own
  settings file next to the window prefs, not in the hub cache (they say which hub to attach to).
  On the desktop that is `hubs.json` in the config dir, beside `display.json`. The window's own
  drafts for a remote hub stay on the PC (P393), under `remote-hubs/<address>/`.

### In the desktop window

The window controller (`crates/hird-app`, shared by egui and Android) does all of it;
the renderers only draw ([07](07-ui.md#several-hubs-on-desktop)):
- **Transfer hub to…** asks `hub/transfer/candidates` each time Settings → Advanced is shown
  (and on **Refresh**). Ineligible targets are greyed with their reason. **Transfer hub…** is
  enabled once an eligible one is picked and no transfer runs; it asks for confirmation and sends
  one `hub/transfer/start` with a new opId. For a move to another PC, HIRD checks the routes
  from the destination before installing or copying hub state. If any enabled target would be
  lost, the progress area lists its name and reason and asks whether to proceed or cancel.
  A refusal or an unknown outcome is shown and never
  re-sent (invariant 10). Every client shows the progress, whoever started it.
- **`hub/moved`**: the attached hub's entry takes the new way in, any
  other entry for the same hub or way in is dropped, and the window attaches there. The first
  attempts fail until the new hub listens, and the normal reattach backoff (1 s, doubling, at most
  30 s) carries on. The source computer's window follows `via` ([P415](#the-pcs-window-p415)).
  An ordinary Tailscale window follows `address`, since `via` describes a route from the source. With
  `via: local` (back on this PC's Windows) the entry is This PC again, and the window waits for
  the tombstone to go before it attaches over the local socket. An older hub sends no `via`:
  the window then uses `address`, and the moved This PC entry *becomes* the remote one.
  The phone's controller only exposes it as `shell.hub.movedTo`, and only with an address (it is
  null when Tailscale does not run where the hub went). The Android app restarts that hub's
  controller on the new address.
- **At start**, a tombstone in the local hub's data dir moves This PC's entry the same way before
  anything attaches, so the window never starts a hub that has moved. A tombstone from build
  1059 (`wslDistro`, no `via`) is read as `via: wsl` for that distro.
- **Start the hub here again** is offered (Settings → Hubs, Settings → Advanced → Hub, and in place
  of the empty workspace) when the selected hub is the one that moved from this PC and has not
  answered for 20 seconds. After a confirmation it removes the tombstone
  (`remove_moved_tombstone`), turns the entry back into This PC, and attaches to the local hub,
  which starts as usual.

## Following the hub after a move (P452)

`--hub <host[:port]>` chooses the address for one window launch, in egui. A new
command-line address is temporary. The flag leaves the saved list and its selection in
`hubs.json` intact.

The old hub queues `hub/moved {hubId, address, hostName, via}` for every client that sent
`hub/hello`, including clients that did not start the transfer. The hub gives their writers time
to flush before it exits. The staged `hub.json` keeps `hubId` and adds the source's Tailscale
listener addresses to `movedFrom`. The destination reports those addresses in `hub/hello`.

The source computer's window reads its local `moved.json`. Clients also understand a
`hub_moved` answer to `hub/hello` with the same fields as the notification. The transferred hub
exits and stays stopped on its old host.

When the saved address answers nothing, the window tries the other saved direct attach routes
and any already-running local hub. The phone checks the live hellos of its other saved
controllers. A candidate must answer with the failed hub's recorded `hubId`. If the old entry
has no ID, the candidate must identify its old address in `movedFrom`. A bare address left by an
older transfer can lack both kinds of evidence. In that case it stays selected until the user
chooses another saved hub or the old endpoint answers with a move record. Discovery does not
start hubs, open new SSH or WSL sessions, or replay requests. A verified change is saved and
shown as *‹old› moved to ‹host›; switched*.

## Which targets can take the hub (P408)

`hub/transfer/candidates` answers every target with `eligible` or a `reason` (a sentence), and
for an eligible one a `warning` about phones. **Tailscale never decides.** It only decides
whether phones can reach the hub there:
- **A Linux target** (an SSH server, or a WSL distro of this PC from a Windows hub): eligible
  when it is connected, its `hirdd` has `hubHost`, there is a published hub for its arch
  (`x86_64` for now), this hub is a release build, and no hub already runs there.
- **The PC's Windows** (`windowsInterop`, the target a hub in WSL has for it, or any Windows
  target): eligible when `hirdd` there finds this exact build of HIRD installed (`hubBuild`,
  from `hird.exe hub-info`). Nothing is downloaded. Otherwise "Install HIRD on X first." or
  "HIRD on X is build B and this hub is A: install the same build there first."
- **Port 47380** is checked only when X has a Tailscale address of its own: it must be free there.
- **Warnings** (shown in the confirmation, never a refusal):
  - No Tailscale on X, or X only sees this computer's own Tailscale (WSL with mirrored
    networking): "The phone can't reach the hub there until Tailscale runs on X." Then
    `hub/moved` has an empty address. The moved hub listens as soon as Tailscale comes up there
    (it asks again every minute).
  - Another Tailscale login on X than this hub's (or this computer has no Tailscale): "The hub
    will accept only devices signed in to Tailscale as L; your phone must use that account."
    The moved hub admits devices of its own login, as always.
- Not eligible: the hub's own computer ("This is the hub's own computer."), a disconnected
  target ("Connect it first."), a `hirdd` without `hubHost` ("Update HIRD on that target
  first."), another OS ("The hub runs on Linux or Windows; X is …"). A development build cannot
  move to Linux (there is no release binary). Desktop and headless hubs can look up the
  Linux hub binary for their own release.

### Other machines on the tailnet (Proposed, P632)

**Proposed** (owner's idea, 2026-12-11). **Built, awaiting the owner's confirmation.** Only a
target can take the hub. The **Transfer hub** section (Settings → Advanced, the one place a
hub is installed on another machine) has a second group, **Other machines on your tailnet**:
the machines of this hub's own Tailscale login that are online and run Linux or Windows, from
`tailscale status --json` on the hub's computer.

- **Which machines** (`hird_hub::tailnet::parse_machines`): every `Peer` whose `UserID` is
  `Self.UserID`, or whose login is this host's login (without case); `Online` true; no ACL
  `Tags`; not `ShareeNode` (shared in from another tailnet); `OS` `linux` or `windows`; with
  at least one Tailscale address. A machine that an SSH target already names, by its
  `HostName`, its MagicDNS name or that name's first label, or one of its addresses, is left
  out. Each is listed with its name, its OS, and the host the form gets: the MagicDNS name when
  the tailnet reports MagicDNS on (`CurrentTailnet.MagicDNSEnabled`), else its first IPv4
  address. A machine that advertises SSH host keys (`sshHostKeys`) is marked *Tailscale SSH*.
- **Choosing one** opens **Add an SSH connection** ([07](07-ui.md#adding-an-ssh-connection))
  on Settings → Targets with its name and host filled in. Nothing is contacted until the user
  presses **Setup**: host-key confirmation, sign-in and key setup as for any SSH target. The
  window accepts only a host the hub listed.
- Once it is a target, everything above applies unchanged: the same eligibility, the same
  warnings, the same transfer. No second way of copying a hub is added (invariant 1).
- Tailscale lists the machines and still decides nothing about eligibility. If Tailscale is
  missing, stopped or logged out on the hub's computer, the group says so in one line and the
  targets are judged as before.
- **Protocol.** Additive: `hub/hello` answers `tailnetMachines: true`, and
  `hub/transfer/candidates` adds `tailnet: { machines: [{ name, host, os, tailscaleSsh? }],
  unavailable? }`. A window shows the group only when the hub announced it. egui and Android
  draw it from the same view (`hird_core::settings::hubs::TailnetView`).

**Tailscale SSH (the verification, 2026-12-12, Tailscale 1.104.7 and OpenSSH 10.6p2 on
Arch).** A machine with Tailscale SSH (`tailscale set --ssh`: *"run an SSH server, permitting
access per tailnet admin's declared policy"*) answers port 22 on its Tailscale addresses itself.
Its server authenticates the connection by its Tailscale identity under the tailnet's SSH
policy, not by a key or password: `tailscaled` carries the `NoClientAuth` path of its SSH
server and has no `authorized_keys` handling. OpenSSH's client tries the `none` method first, so
`ssh -o BatchMode=yes` gets in with no key when the policy's action is `accept`. **So it stands
in for the key setup with no new code:** step 2 of the setup (log in without a password) works,
the connection is ready at once, and HIRD records *access already in place* and installs no key
(nothing to revoke). Limits, from the same sources: a policy with action `check` asks for a
fresh browser sign-in (its `holdAndDelegate` / recheck path), which a batch session cannot
give, so the setup fails there and the user signs in with a password or key as for any server
(Tailscale SSH then still intercepts port 22 on the tailnet address, so use a host that reaches
the machine's own `sshd`); and the hub's later reconnects need the policy to keep accepting.
The installed CLI also names platforms where the server does not run (Synology, QNAP); the
Windows client was not inspected here. On the owner's tailnet that day no machine advertised
`sshHostKeys`. Every Linux machine answered port 22 with its own OpenSSH and refused the `none`
method, so a key setup was needed there. `tailscale ssh` to such a machine refuses outright:
it checks strictly against host keys that the machine never advertised. So HIRD fills the form
with the machine's name and uses the system `ssh`, never `tailscale ssh`. HIRD stores nothing for it (invariant 12) and opens no
extra session (invariant 1). The *Tailscale SSH* mark is information only.

## How it works (P409)

One connection per target (invariant 1) holds throughout: the old hub uses its existing `hirdd`
stream to the chosen target X for everything, and the new hub connects to targets only after the
old hub has let go of all of them.

1. **Probe** — `hubHost/probe` to `hirdd` on X: os, arch, Tailscale status (`tailscale status
   --json`: running, login name, Tailscale IPs), whether 47380 is free, whether a hub runs there.
   For a move to another PC, the [route preflight](#keeping-the-old-pcs-targets-p440) runs next.
2. **Install** — `hubHost/install {opId, url, sha256, size}`: `hirdd` on X downloads the Linux hub
   binary of **the hub's exact build** from the GitHub release (the URL and hash come from the
   release `manifest.json`, asset `hird-hub-linux-<arch>`), checks size and SHA-256, and puts it in
   `~/.local/share/hird/bin/hird` (staged, not yet started). If X cannot reach GitHub the hub
   streams the bytes it downloaded itself (same `hubHost/put` path as the files below).
3. **Copy** — `hubHost/put {opId, name, size, sha256}` + stream chunks (stream credit, like
   attachments) into a staging dir `~/.local/share/hird/transfer-<opId>/`. The destination sends
   `hubHost/putComplete` after it verifies and stages the file. The hub waits for this outcome
   before continuing. First it streams a live copy of `cache.sqlite` from a SQLite online backup.
4. **Quiesce** — the hub tells clients "moving to X" (progress `handingOver`), stops accepting
   state-changing client requests (`hub_moving` error), settles or interrupts icon operations, closes every target connection except X,
   checkpoints `relay.sqlite`, `drafts.sqlite`, `cache.sqlite`, and copies the final `relay`,
   `drafts`, the cache again (only if changed since the live copy), the family
   retention journal and durable project icon library if present, and a **rewritten `hub.json`** (P410). Agent
   messages in flight move with `relay.sqlite` (invariant 13). With the retention
   journal, the new hub also recovers active and disconnected view claims.
   The one-hour limit for disconnected views still applies. Each viewer can
   reconcile its own claims after reconnecting.
5. **Arm** — `hubHost/start {opId, armOnClose: true}`: `hirdd` validates the staging dir and
   replies; it will move staging into `~/.config/hird` and `~/.local/share/hird`, enable start at
   login (`hird autostart sync --start`, XDG autostart; plus a `systemd --user` unit with
   `KillMode=process` when systemd is there), and start `hird hub` **only when this connection closes**. So the two hubs
   never hold targets at the same time.
6. **Hand over** — the old hub writes a **tombstone** `moved.json` in its data dir (`{hubId,
   address, hostName, atMs}`), turns its own start-at-login off, sends every client `hub/moved {hubId,
   address, hostName}`, closes X, and exits. On the PC, `hird hub` (and `autostart sync --start`)
   with a tombstone does not start; the window reads it and attaches to the new address.
7. **Come back** — the new hub starts, binds its Tailscale addresses (Settings → Android "allow
   over Tailscale" is forced on for a moved hub, since every client is now remote), connects its
   targets, and clients attach with their normal reattach backoff. `hirdd` writes
   `~/.local/share/hird/transfer-<opId>.result` (`started` or the error), which `hubHost/probe`
   reports later.

**Failure.** Before step 6 any failure is reported (`failed` with the reason), staging is
deleted (`hubHost/abort`), and the old hub reconnects its targets and carries on — nothing has
moved. After step 6, if the new hub does not answer, the window on the PC says so with **Start the
hub here again** (deletes the tombstone and starts the local hub; the data on the PC is the state
of the hand-over). Steps are never retried automatically (invariant 10). Each state-changing
request carries the transfer's `opId`.

## The old hub's side, as built (`crates/hird-hub/src/core/transfer.rs`)

- **Eligibility** (`hub/transfer/candidates`): the transport first. SSH is allowed. WSL is
  allowed only when the hub's `TransferHost` names this PC's `hird.exe` for WSL, so only from
  HIRD for Windows: "Only HIRD for Windows can move the hub into WSL." `windowsInterop` is
  allowed. Then, for SSH and WSL only, a development build ("…a development build…; there is
  no release binary") and a hub whose binary supplies no release lookup ("This build of HIRD
  cannot move its hub."). Then for every target: not connected ("Connect it first."), no
  `hubHost` capability ("Update HIRD on that target first."). Only targets left after that are
  probed, on their existing connection. `judge` takes the probe as [above](#which-targets-can-take-the-hub-p408).
  `warning` adds the phone sentence; it compares logins without case and treats an address of
  this computer's own as none. While a transfer runs, every row says the hub is already moving.
- **To Windows** the install step is skipped (phase `installing` never shows). After the
  quiesce the rewrite is [`ToWindows`](#the-rewritten-hubjson-p410), and `hubHost/start`
  has `startHub: true`. `hirdd` on Windows places the files where `hird.exe hub-info` says,
  removes the PC's `moved.json`, and runs `hird.exe autostart sync --start`
  ([03](03-protocol.md#hub-transfer)).
- **Release asset**: a `TransferHost` (`hird_hub::transfer`) supplied by the `hird` binary
  (`updater::HubTransfer`). It finds the release of exactly this build and the manifest asset
  `hird-hub-linux-<arch>` (URL, SHA-256, size), and it turns start-at-login off. Builds without
  the `desktop` feature (the Linux hub itself) have no HTTP client and cannot move again yet.
- **Files put, in order**, one stream at a time, each waiting for its `hubHost/putComplete`:
  `data/cache.sqlite` (live `VACUUM INTO` through a separate read-only connection), then after
  the quiesce `data/relay.sqlite`, `data/drafts.sqlite`, `data/cache.sqlite` (only if its hash
  changed), `data/housekeeping.sqlite` if present, the durable `data/project-icons.sqlite` if present, HIRD's own keys `data/ssh/keys/<slug>/id_ed25519(.pub)` (for every server HIRD set up, whether a target uses it or not), `data/ssh/known_hosts`
  (the host keys the user confirmed), and `config/hub.json` last. The final copies are
  `VACUUM INTO` on the store thread itself, after every write queued before them. The source
  hub settles or interrupts outstanding icon operations for the final copy. Their small
  receipts follow the store so the destination can report a terminal or uncertain outcome.
  Unaccepted preview files are temporary and expire on the source.
- **During the hand-over** only reads are served (target list, status, settings, view,
  drafts and operations lists, UI state, finds, blob reads). Every other client request, including
  `hub/shutdown` and routed requests, gets `hub_moving`. `mesh/relay` and
  `mesh/deliveryReceipt` from X get `hub_moving` too: they would write `relay.sqlite` after its
  final copy, so the daemon keeps them for the new hub. The other targets are stopped with "The
  hub is moving to X." and restarted if the transfer fails.
- **Once `hubHost/start` is sent**, a connection to X that drops counts as moved, not as a
  failure. `hirdd` may have armed the new hub, and that hub starts when this connection closes.
  So the old hub writes its tombstone and stops (no two hubs). If nothing started, the window
  offers **Start the hub here again**.
- **The tombstone** is `<data>/moved.json` (`hird_hub::paths::MovedTombstone`). `run_hub`
  checks it under the hub lock and returns `HubError::Moved`, and `hird hub` exits successfully
  with a message. **Start the hub here again** is `hird hub --reclaim`, which deletes the
  tombstone and runs the hub. The window can also call
  `hird_hub::paths::remove_moved_tombstone` and then start the hub as usual.
- The hub exits with `ExitReason::Moved` after queuing `hub/moved` for every client that said
  hello, whatever its build, closing X's connection and draining the attached writers.
- **Not yet**: streaming the binary when X cannot reach GitHub; deleting HIRD's key from the PC
  after the hand-over; a time limit on an unanswered `hubHost/*` request (the transfer waits,
  and the user sees the phase it is in).

## The rewritten hub.json (P410)

- X becomes the new hub's **local** target (`transport: local`), same target id, so its threads
  keep their keys.
- Other **SSH** targets stay, with HIRD's **own generated key** (the only key HIRD keeps,
  invariant 12) copied with the hub. A target that
  used the user's own key or agent stays but is marked "Sign in again on the new hub" (HIRD never
  copies the user's keys). In `hub.json` the mark is the target's `signInAgain` field (a
  sentence).
- For a move to another PC, usable routes planned in preflight replace the transports of the
  source PC's Windows and WSL targets, keeping each target's id and enable setting. If the
  user accepts a failed route, that target keeps its id and original transport, is disabled,
  and records the reason as `movedUnreachable` and the destination host as `movedTo`. Its daemon
  keeps its journals and turns.
- **Back to the PC**: Windows becomes local when it receives the hub. The other targets on
  that PC use native WSL transports again. When a distro receives the hub, Windows uses
  `windowsInterop`. The former hub can regain its previous SSH transport and HIRD-generated
  credential. A hub that starts on a machine with no portable route back to itself requires
  explicit consent to leave that target disabled.
- A target left off this way is reported `disabled` with the detail *Turned off when the hub
  moved to ‹host›: ‹reason›. Turn it back on, or set a route to it.*, shown wherever the target
  appears, and agent requests to it are answered with that sentence (`target_offline`,
  `data.turnedOff`) (P441, [07](07-ui.md#target-names-p441)). Turning it on, or a new transport,
  removes both fields.
- **Names do not change** (P441): every target is named by its machine (host name, *‹distro› on
  ‹host›*), so a move rewrites no name and none says *local* or *the hub*; which target hosts the
  hub is its transport, `local`, shown as *hub here*.
- **Into this PC's WSL** they stay usable. The other distros keep `transport: wsl`: a hub inside
  WSL finds `wsl.exe` through interop (`/mnt/c/Windows/System32/wsl.exe`, else `wsl.exe` on
  `PATH`, else `HIRD_WSL_EXE`). The PC's local target becomes `transport: windowsInterop, exe:
  "/mnt/c/…/hird.exe"` (this PC's `hird.exe` under WSL's default automount root), same id.
- `hubId` and `clientId` are kept (clients recognise the same hub; each `hirdd` sees the same
  client); `hostName` becomes X's; `tailscaleAttach` is on.

## Keeping the old PC's targets (P440)

Before the hand-over the old hub pauses its affected source connections. It reads SSH host
keys directly in the source PC's running WSL distros. The destination's `hirdd` compares
the keys it sees over the network. HIRD uses one WSL distro whose key the destination can
see, or the PC's default distro when it finds none. If needed it uses
`wsl.exe -d <distro> -u root` to install OpenSSH with the distro's package manager and enable
its systemd service. These short WSL commands run after the affected streams close. HIRD
adds only its dedicated public key to the jump user's `authorized_keys`. It pins the distro's
host key for this identity and stages only the files it owns over the destination's existing
daemon connection.

The destination signs in with the staged key and tests every route. The SSH server's own
target uses its normal WSL startup. Other distros use `wsl.exe -d <distro> [-u <user>]`
over SSH, and the Windows target uses `hird.exe local-daemon` through interop. There is one
stream per target. Windows needs no listener, elevation or firewall configuration from HIRD.
The old hub reopens its paused streams when preflight finishes. The hand-over only starts
after success or explicit confirmation of the listed failures.

The preflight tries the PC's Tailscale address and any Tailscale address in the distro. The
destination must be able to reach the distro's SSH listener. With mirrored networking the
PC's Tailscale address can work subject to tailnet and WSL firewall policy. With default NAT
the Windows address does not forward inbound SSH by itself. A reachable Tailscale address
inside WSL works when the tailnet admits it. HIRD leaves Windows forwarding and firewall
settings alone. The WSL SSH route needs that distro running. A systemd service alone cannot
keep WSL running, and an SSH connection cannot boot a stopped distro. See
[WSL networking](https://learn.microsoft.com/windows/wsl/networking) and
[systemd in WSL](https://learn.microsoft.com/windows/wsl/systemd).

## Into this PC's WSL (P416)

**The owner's decision.** A hub that moves into WSL runs there as a **systemd system service**
(`/etc/systemd/system/hird-hub.service`), so nothing on Windows has to start it ("otherwise
the hub always depends on something starting it, like a Windows app"). **WSL is started on
demand**, and the service then starts the hub by itself. Nothing on Windows needs elevation or
raises a UAC or Firewall prompt (the owner's Windows account is not an administrator). This
replaces the Windows-side keeper of P414.

### What keeps a distro running (verified 2026-11-28, WSL 2.6.3.0, `systemd=true`)

- **A systemd service does not keep the distro running.** Microsoft's systemd page says it
  plainly: "systemd services will NOT keep your WSL instance alive. Your WSL instance will stay
  alive in the same way it did previous to this update"
  (<https://learn.microsoft.com/en-us/windows/wsl/systemd>). A distro stops a few seconds after
  its last Windows-side client (`wsl.exe`, a terminal, an interop process) goes:
  `instanceIdleTimeout`, default 15000 ms, "The number of milliseconds that a distro is idle,
  before it is shut down. Set to -1 to disable auto shutdown"; the VM follows after
  `vmIdleTimeout` (default 60000 ms, Windows 11)
  (<https://learn.microsoft.com/en-us/windows/wsl/wsl-config>). `general.instanceIdleTimeout`
  came with WSL 2.5.4 ("Introduce general.instanceIdleTimeout to control distribution
  termination timeouts", <https://github.com/microsoft/WSL/releases>). Users report the same
  on 2.6.x: "WSL2 shuts down despite active systemd service"
  (<https://github.com/microsoft/WSL/issues/13416>).
- **Nothing starts a distro by itself at Windows login.** No Microsoft page says WSL ever boots
  a distro on its own. `[boot] command` in `wsl.conf` runs "when the WSL instance starts", not at
  login. A distro starts when something on Windows runs in it: `wsl.exe`, a terminal, `\\wsl$`.
  A per-user login entry (the `HKCU\…\Run` key, no admin) running `wsl.exe -d <d> --exec
  /bin/true` would boot it, but the distro would stop again 15 s later. With
  `instanceIdleTimeout=-1` in `%UserProfile%\.wslconfig` (a per-user file, no admin) it would
  stay up, for every distro of that user. HIRD sets neither (see the owner's choice below).
- **Not tested live.** A live test would have to leave the distro with no Windows-side client,
  and the session that checked this runs inside that distro. The docs above decide it. Checked
  live, harmlessly: `wsl.exe -d Ubuntu -u root --exec id` gives `uid=0(root)` with no password
  and no elevation, and a Windows `.exe` started from a systemd-managed process with an empty
  environment (`systemd-run --user … env -i … cmd.exe /c ver`) runs: interop falls back to
  `/run/WSL/1_interop`. So a system-service hub can reach the PC's Windows `hirdd` as
  `<hird.exe> local-daemon`.
- **The owner's choice**: the hub runs while the distro runs. The window attaching starts the
  distro (its bridge is `wsl.exe`), and systemd starts the hub. Phones reach the hub over the
  distro's own Tailscale **only while the distro runs**. The transfer confirmation says so.

### How it is done

- **Eligible** only when `hirdd` in the distro reports `wsl.service` in `hubHost/probe`
  (`{ systemd, user, uid, dataDir, environment }`) with `systemd: true`. Without it the row
  says "Update HIRD in X first." With systemd off it says "The hub runs in X as a system
  service, and systemd is off there: add systemd=true under [boot] in /etc/wsl.conf, then
  restart X (wsl --terminate X)." The unit is built from the probe at that point
  (`hird_hub::transfer::system_unit`). A user name or data directory that cannot go into a
  unit fails the check, before anything moves.
- **Arm without starting.** The old hub sends `hubHost/start {opId, armOnClose: true, startHub:
  false}`. When the connection closes, `hirdd` in the distro only promotes the files, the binary
  included. It enables no start-at-login entry and starts nothing. Then it writes
  `<data>/transfer-<opId>.result` with status `placed` (atomically). `<data>` is `HIRD_DATA_DIR`,
  else `$XDG_DATA_HOME/hird`, else `~/.local/share/hird`.
- **The service's install first, then the tombstone.** In the tombstone step the old hub writes
  the unit text to `<data>/wsl-hub-<opId>.service` on Windows. Then it starts, detached, `hird
  wsl-hub install --distro <d> --data-dir <dir> --unit-file <f> --after-transfer <opId>`
  (`crates/hird-app/src/wsl_service.rs`). If that cannot start, the transfer fails and nothing
  has moved. Then come `moved.json` (`wslDistro: <d>`, `via: wsl`), start-at-login of the hub
  **off** on this PC (as for any move), `hub/moved` to every client, X closed, exit.
- **The install** runs once and has no window:
  - It waits up to 60 s for this PC's old hub to exit (its lock). So no connection to the
    distro is left when it opens its own short one (invariant 1, the same rule as SSH Setup).
  - Then it runs `wsl.exe -d <d> -u root --exec sh -c <install script> sh <unit> <dir> <opId>
    /etc/systemd/system` (`hird_hub::transfer::wsl_service_install_argv`). WSL lets the
    Windows user be root in their own distros without a password, so **no password is asked,
    sent or kept** (invariant 12).
  - The script waits up to 120 s for the result file and stops unless it says `placed`, then
    checks `<dir>/bin/hird`. It writes the unit and runs `systemctl daemon-reload` and
    `systemctl enable --now hird-hub.service`.
  - Output goes to `<data>/wsl-hub.log` on Windows. A failure is not retried (invariant 10): the
    moved hub does not answer, and the window offers **Start the hub here again**.
- **The unit** runs `<dir>/bin/hird hub` as `hirdd`'s own user (`User=`). It sets `hirdd`'s
  `HOME`, `HIRD_CONFIG_DIR`, `HIRD_DATA_DIR`, `HIRD_RUNTIME_DIR`, `HIRD_HOME` (when set) and
  `PATH`. It sets `KillMode=process` (P450) so local agents survive service restarts. So the service, `hird hub-bridge` in a WSL session and `hirdd` agree on the hub's
  socket and lock. It has `Wants=`/`After=user-runtime-dir@<uid>.service`, since the socket is
  under `/run/user/<uid>` as in a WSL session. It has `Restart=on-failure`: a crash is restarted;
  a clean exit, `hub/shutdown`, or a hub that finds its own tombstone stays stopped. A phone
  update exits with status 75 to load the new binary (P432). The unit is
  `WantedBy=multi-user.target`: every boot of the distro starts the hub.
- **Nothing on Windows keeps it.** There is no keeper and no login entry for it. `hird quit`
  leaves the hub in WSL alone. Only a keeper of an earlier build (P414), if one still runs,
  is asked to stop its hub. An update of HIRD on Windows stops it first and then brings it to
  the new build ([below](#updating-hird-with-the-hub-in-wsl-p423)). `hird autostart sync` turns the
  hub's login entry off while any tombstone exists. A login entry `hird wsl-hub --distro …`
  left from P414 does nothing.
- **The new hub** in the distro is the Linux hub (P411). It binds the distro's own Tailscale
  address, never Windows', so Windows' port 47380 stays free for a hub here again. It reaches
  the PC's Windows `hirdd` as `<hird.exe> local-daemon`
  (`hird_hub::interop::InteropConnector`): one child process per target, as always
  (invariant 1). That command starts the Windows local `hirdd connect` bridge exactly as the
  Windows hub does (`hird_hub::config::local_config`). It copies bytes between the bridge and
  its standard streams. Its Windows `hirdd` link lasts as long as the distro runs.
- **Start the hub here again** (offered as for any move). When the tombstone names a distro it
  first runs `wsl.exe -d <d> -u root --exec sh -c <remove script>`
  (`hird_hub::transfer::wsl_service_remove_argv`), on a thread of its own. That boots the
  distro if needed, then runs `systemctl disable --now hird-hub.service` (SIGTERM: the hub
  stops as on `hub/shutdown`), removes the unit and reloads systemd. It fails if the service
  still runs afterwards. Only then does the tombstone go and the local hub start. If removing
  fails, nothing else happens and the window says why. The confirmation says that the hub's
  system service in WSL is stopped and removed first and that whatever changed there since
  the move stays there.
- **Not yet**: a hub in WSL moving on to the PC's Windows leaves its unit enabled. At the next
  boot that hub finds its own tombstone and exits at once (it is not restarted), but the unit
  stays until **Start the hub here again** or a move back into WSL rewrites it. Without linger,
  logind may remove `/run/user/<uid>` once the user's last WSL session ends while the distro
  is kept up some other way (`instanceIdleTimeout=-1`). The hub's socket would go with it.

### Updating HIRD with the hub in WSL (P423)

The Windows executable is also the WSL hub's interop bridge into the Windows target.
Setup and Uninstall request the bridge to release the file through a Windows session-local
event. A window attached to its own WSL host uses the same exact-build update request as a
remote UI to service both binaries. For a legacy or unavailable hub the desktop updater
records a preflight stop through the existing P416 maintenance session. During the stop HIRD migrates the system unit to keep
agents alive and to install the rollback hooks. The window then starts Windows Setup.

When Setup has completed and Windows relaunches, the window reads the marker, verifies the
Linux hub binary from the same exact release and streams it into the distro as the hub user.
The service keeps the previous binary and checks that the new one serves the attach socket.
The Windows updater records each step. If Setup succeeded and WSL failed, it reports the split
outcome and offers **Retry**. A persisted incomplete step is shown as uncertain on the next
launch.

### Updating from a phone (P432)

Any admitted newer client can send the frozen `hub/update/request` after hello, including
from a desktop attached through `hub-bridge`. The WSL hub checks its P416 service, rollback
hooks and the Windows move record. It verifies the Windows and Linux release assets and
pauses the Windows interop target before running Setup. The hub checks the installed Windows
build before waiting for the Windows bridge to release the file. If Windows already runs the
requested build, the hub goes straight to the WSL binary step. An interop failure identifies whether it happened while reading the installed
build, waiting for the bridge, or running Setup.

An absent bridge event confirms the Windows executable has been released. The PowerShell
check exits explicitly with success in that case.

The hub waits for Windows Setup to report completion. It checks the staged Linux binary
again, preserves the previous binary, records the swap and exits for systemd. The service's
rollback checker runs independently of the replacement. Its terminal service record settles
the matching WSL step in `windows-update.json`, even after a restart, preserving the
original outcome time. This step describes the WSL hub binary. The target's `hirdd`
has its own handover and connection status. A failed WSL step leaves the
completed Windows installation in place and gives the client a recovery action. The Windows
window relaunches after the hub releases its socket. Neither route needs Windows elevation.

When Windows is uninstalled, the user can also disable and remove the service in this distro
through the P416 root session. Hub data in WSL is kept. Windows stops being reachable as a
target once its HIRD installation is removed.

## Updating a Linux hub service (P453)

A hub that moved to a Linux machine runs from `<data>/bin/hird` under `hirdd`'s user unit
`hird-hub.service` (no restart policy; `Type=exec`). When a client newer than it sends
`hub/update/request`, the hub (`hird-app/src/linux_hub_update.rs`,
`hird_hub::service_update`) downloads exactly that build's `hird-hub-linux-<arch>` next to its
binary, verifies size and SHA-256 against the manifest, runs its `--version`, gives a user unit
`Restart=on-failure` through a runtime drop-in, records the update in `<data>/hub-update.json`,
swaps the binary (keeping `bin/hird.prev`) and exits 75 for systemd to start the new build. The
new build checks that it answers on its own socket and otherwise rolls back to `bin/hird.prev`.
A system unit (a hub in WSL without a Windows target) needs its P416 `Restart=on-failure` and is
used as it is. Before the swap the hub checks that the unit's effective `KillMode` is
`process`. It writes the rollback checker `<data>/bin/hird-hub-guard` and, for a user unit
without them, adds the checker's hooks (P455). The WSL hub's system unit carries those hooks
from install: `ExecStartPre`/`ExecStartPost` and `OnFailure=hird-hub-rollback.service`. The
install script writes the rollback unit beside it, and **Start the hub here again** removes it.
Details and the client side: [install](install.md#updating-a-linux-hub-service-p453),
[17](17-updates.md#linux-hub-host-p455).

## The PC's window (P415)

The PC's window reaches a moved hub **without Tailscale**, the way it reaches the target the hub
moved to. Tailscale is the phones' way in. `hub/moved` and the tombstone carry `via`: the
target's transport as the old hub reached it (`wsl`, `ssh`), or `local` for the PC's own
Windows. The saved hub keeps it (`hubs.json`), so a later start attaches the same way.

- **A bridge per attach.** The window runs one command whose standard streams reach the hub. It
  is killed when the attach closes (`HubClient::connect_command`). The command runs `hird
  hub-bridge` there (`hird_hub::interop::serve_hub_bridge`). That copies bytes between its
  standard streams and the hub's own local socket, waiting up to 30 s for the hub to listen. So
  the hub sees an ordinary local attach on the user's own socket. An attach is no target
  connection, so invariant 1 is unaffected.
  - **WSL:** `wsl.exe -d <distro> [-u <user>] --exec sh -c '<script>'`
    (`hird_hub::transfer::wsl_bridge_script`). Starting `wsl.exe` boots a stopped distro, and
    its systemd starts the hub's service (P416). While the bridge runs, it also keeps the
    distro up. If the service is enabled but not active, the script starts it only when this
    user may do so without a password (`systemctl start --no-ask-password`). Then it runs
    `<data>/bin/hird hub-bridge`. If the bridge fails, the script writes the service's state
    (`hird-hub.service is failed…`) on standard error. Standard output is the attach stream.
  - **SSH:** the system `ssh` with the hub's own options: `BatchMode=yes` (never a prompt),
    HIRD's known hosts, and HIRD's own key for that server when it is on the PC. Else the
    user's `ssh` defaults. The remote command is `exec sh -c '<data>/bin/hird hub-bridge'`. **HIRD's own
    key stays on the PC** after the move for this bridge. It is still only the key HIRD generated
    for that server (invariant 12). If transfer reaches the destination through a WSL SSH
    hop, the bridge runs through that hop too. The source Windows window uses its native
    socket or WSL bridge on return when it recognizes the dedicated route.
- The entry is **This PC (in WSL: Ubuntu)** for a hub in this PC's WSL, else the server's name.
  Under it, how it is reached and the phones' address ("phones: no Tailscale there yet" when
  there is none). Such a hub is never started, stopped or replaced from the window (like a
  remote hub): a build mismatch says "Move it back to this PC, or install the same build there."
- **Back on Windows** (`via: local`) the entry is This PC again. The local attach waits (up to
  about 25 s) while the tombstone is still there, for `hirdd` to place the files and remove it,
  and never starts a hub itself while it exists.

## The Linux hub binary (P411)

The release builds `hird` for `x86_64-unknown-linux-gnu` with `--no-default-features --features
hub` as the stripped release asset `hird-hub-linux-x86_64` and lists it in `manifest.json`
with its size and SHA-256. `hird hub` runs headless and uses the local XDG socket and the
same Tailscale admission as on Windows (`tailscale` on `PATH`). The binary also supports
`hird quit`, `hird autostart`, `hird hub-bridge`, and `hird --version`. Run by a systemd unit,
it updates itself at a client's request ([P453](#updating-a-linux-hub-service-p453)). On Windows,
`hird hub-info` prints `{build, configDir, dataDir, runtimeDir, running, moved}` for `hirdd`.

The release embeds `hirdd.mjs`. On the new local target one stage 0 process reuses the
existing daemon and Node.js installation, with the same rules as SSH. It installs the embedded
daemon if that build is missing and reuses the pinned HIRD Node.js or an existing Node.js 22.16+ (P667)
before fetching the pinned runtime. The daemon keeps its existing journals under `~/.hird`
(or `HIRD_HOME`).

TODO: Publish a Linux aarch64 hub build.

## Contracts (names; the types are in `hird-protocol`)

Target transport: `windowsInterop { exe }`, the PC's Windows `hirdd` reached from its WSL hub.
A transferred WSL SSH route uses `ssh { host, user, via: { identity, distro, hop } }`.
The hop has kind `direct`, `wslExec { distro, user? }`, or `windowsInterop { exe }`.

**Its name and its updates** (P429, *Confirmed*). The move names it **This PC (Windows)** when it
still has the name the Windows hub seeded for its local target (`local`, `local (2)`, …) — in
the hub in WSL, *local* is the distro — and a hub starting with such a settings file renames it
the same way; a name the user chose is kept. Since P441 that name is only until it connects: it
then takes the PC's host name, and a Windows hub that already named its own target after the PC
leaves nothing to rename. Its connector declares the `hirdd` build it starts
(`Connector::daemon_build`): the hub's own daemon build, since `hird.exe local-daemon` starts
the bundle of the install, and the hub in WSL is that install's release (the move places this
build's Linux hub; an update of HIRD for Windows brings the hub to its build, P423). So an
older Windows `hirdd` is asked to hand over when idle and offers **Update now**, as any local
one. After the hand-over the next `hird.exe local-daemon` starts the newer bundle; should the
install be older after all, the old build serves again and the loop guard shows the update as
stuck, with why, without asking again. Settings → Targets lists it in its own **Windows**
section ([07 UI](07-ui.md#targets)).

Attach (window/phone ⇄ hub):
- `hub/transfer/candidates {}` → `{ candidates: [{ targetId, label, eligible, reason?, warning? }],
  tailnet?: { machines: [{ name, host, os, tailscaleSsh? }], unavailable? } }` — `tailnet` from a
  hub whose hello said `tailnetMachines: true` ([P632](#other-machines-on-the-tailnet-proposed-p632)).
- `hub/transfer/start { opId, targetId }` → `{ }` once accepted; then progress notifications.
- `hub/transfer/confirm { opId, accept }` → `{ }` once the waiting route decision is accepted.
  A mismatched or completed operation id is refused.
- notification `hub/transfer/progress { opId, targetId, phase, done?, total?, message? }`,
  phase ∈ `checking | confirmRoutes | installing | copying | handingOver | moved | failed`.
- notification `hub/moved { hubId, address, hostName, via? }` — sent just before the old hub
  exits. `address` is empty without Tailscale there; `via` is the target's transport (`wsl`,
  `ssh`) or `local` (the PC's Windows).
- error code `hub_moving` for requests refused during the hand-over.
- error codes `transfer_not_eligible`, `transfer_in_progress`, and `transfer_unavailable` for
  a transfer start that the hub cannot accept.

Daemon (hub ⇄ `hirdd` on X):
- `hubHost/probe {}` → `{ os, arch, tailscale: { running, login?, ips[] }, portFree, hubRunning, wsl?: { distro, service? }, hubBuild?, lastTransfer? }`
- `wsl.service` is `{ systemd, user, uid, dataDir, environment[] }`: what the PC needs to install the
  hub's system unit in that distro (P416). `systemd` is whether systemd is the system manager.
  `environment` holds `KEY=value` entries for the unit (`HOME`, the `HIRD_*_DIR` dirs,
  `HIRD_HOME`, `PATH`).
- `lastTransfer` is `{ opId, status, message? }` with `status` of `started`, `placed` or `failed`.
- `hubHost/reachJump { host, hostKey }` checks the WSL listener against the host key read on
  the source PC. `hubHost/checkRoute { opId, identity, host, user, command }` signs in with
  the pinned, staged key and checks the proposed hop. Both are additive under `hubHostRoutes`.
- `hubHost/install { opId, url, sha256, size }` → `{ path }`
- notification `hubHost/progress { opId, done, total }` reports download progress in bytes.
- `hubHost/put { opId, name, size, sha256 }` → `{ stream, credit }`. Send data frames on
  `stream` as credit permits.
- notification `hubHost/putComplete { stream, message? }` confirms staging on success and
  carries an error message on failure.
- `hubHost/start { opId, armOnClose, startHub }` → `{ armed: true }` (`startHub` defaults to
  `true`; `false` places the files only, for a hub in this PC's WSL, whose system service the PC
  installs as root afterwards)
- `hubHost/abort { opId }` → `{ }`
- capability `hubHost` in `initialize.features` (a `hirdd` without it is not a candidate: "Update HIRD on
  that target first").
