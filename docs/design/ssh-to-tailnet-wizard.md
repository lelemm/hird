# Move to Tailscale: a wizard from SSH to the tailnet transport

- **Status:** Being built. The owner answered every open question on 2026-12-18 (see the end).
  **Built (part 2a):** the read-only check: `tailnet/probe` on the daemon (feature
  `tailnetProbe`, item 1) and `hub/tailnet/plan` on the hub with `hub/hello` `tailnetMigrate`
  (items 2 and 14 without the card), including the node-per-machine decision of
  *Tailscale on Windows and in the distro* (the choice is `choices` on the plan).
  **Built (part 2b), on the hub:** the move (`hub/tailnet/migrate`, `…/continue`, `…/stop`,
  `hub/tailnet/migration` and `…/get`, `…/close`; item 3), the run record
  (`<data>/tailnet/migration.json`; item 4), `previousSsh`, **Back to SSH**
  (`hub/tailnet/revert`) and **Forget SSH route** (`hub/tailnet/forgetSsh`; item 8), the reroute
  of a distro through its PC inside the move (item 9; no separate `hub/tailnet/reroute`: the
  single-target case is a move of that one target), the send hold and the running-turn count on
  plan rows (item 10). **Built (part 2c):** Windows behind a distro's node (item 9b): the
  distro listener's `{"target":"windows"}` through interop, the transport's `windows: {}`, the
  feature `tailnetWindowsBridge`, the probe's `wsl.windowsHird`, and the move's reroute of such
  a row once its distro serves this hub. **Built (part 2d):** the window and phone pages (items
  11 to 13, and the card's dismissal of 14): the model in `crates/hird-core/src/tailnet_wizard.rs`
  and its client, the egui wizard and card, **Back to SSH** and **Forget SSH route** on moved
  rows, and the phone's read-only run card, page and end-of-run notification
  ([07](../07-ui.md), [14](../14-android.md)). **Check again** runs the whole read-only check
  again (the hub has no per-target probe). Not built yet: **Change node…**. Known limit of the plan: a PC side that
  already serves this hub is recognised by its node (a distro's probe) or by its Tailscale
  HostName being the PC's name; one renamed on Tailscale is not, since the hub records no PC on
  a tailnet target. Builds on
  [tailnet-transport](../decisions/tailnet-transport.md) and
  [tailnet-hub-secret](../decisions/tailnet-hub-secret.md), and on what #164 and #171 built
  (`crates/hird-hub/src/core/tailnet_targets.rs`, `daemon/src/tailnet/`, the window's
  **Use Tailscale…**, **Add machine…** and tailnet **Remove**). Once the owner answers the
  questions at the end, the choices go into `docs/decisions/tailnet-migration-wizard.md` as
  *Proposed*, and 07-ui, 03-protocol, 02-architecture and the threat model are updated with the
  code.

## Why

**Use Tailscale…** moves one SSH target at a time. It is a button on a row, and it fails late.
It enrols the machine first and finds out afterwards that the machine is another user's
Tailscale target, or is on another tailnet login, or has no linger. A user with eight SSH
targets would have to click it eight times, read eight results, and keep track of which moved.

The wizard does the same switch for many targets at once. It checks every target first, with
nothing written. It says plainly which can move, which need a fix (and what fix), and which
cannot move and why. Then it moves the chosen ones one machine at a time and checks that each
one really connects over Tailscale. Only after that does it remove HIRD's SSH key. A target that
fails stays on SSH. A target that moved and then does not connect can go back to SSH in one
click.

## What the current code does, and where the wizard needs more

`hub/tailnet/switch` (one target) does: refuse unless the target is SSH, not `via`, connected,
with `tailnetEnroll`, and its host name is not already a host tailnet target, then
`tailnet/enroll` on the live connection. If the machine says `listening`, it keeps the secret,
changes the transport under the same id, closes SSH, **revokes HIRD's key in a short SSH session
before the tailnet connection exists** (invariant 1), and only then connects over Tailscale.

The gaps that matter for a wizard:

1. **No read-only check.** Every fact about the machine (Tailscale running, signed in, which
   login, node id, linger, service manager, WSL) is learned only by enrolling. A preflight must
   not write anything, so it needs its own method.
2. **No same-login check.** Nothing compares the machine's Tailscale login with the hub's
   before switching. A machine on another tailnet enrols, switches, and then is never found
   (*offline on the tailnet*), with its SSH key already gone.
3. **The key goes before the proof.** Revoke runs before the first tailnet connection. If the
   hub then cannot reach port 47381 (a Tailscale ACL, a firewall, a listener that died with the
   SSH session because linger is off), the target is dark and the way back needs a fresh sign-in.
4. **One user per machine is checked by host name.** Two SSH targets with different names for
   the same machine (an IP and a MagicDNS name) pass the name check and are caught only after
   enrolling, by the undo.
5. **Operations live in memory.** A hub restart in the middle loses the operation; the window
   only sees *outcome unknown*. A batch needs a record on disk to resume from.
6. **No way back.** Once switched, the SSH route is gone from the target definition. Going back
   means editing the route by hand (and Change route is not built yet, defect 3).
7. **WSL distros behind a Windows PC** are not covered. A `via` target is refused. A distro
   reached over its own SSH server cannot enrol: its probe says it has no Tailscale node of its
   own. After the PC moves, such a distro should become `tailnet` with `wsl: { distro, user }`
   through the PC, and there is no method for that.

## The flow at a glance

```
 Settings · Targets ─ Move to Tailscale… ─┐
 Card "N SSH targets can use Tailscale" ──┤
 Row "Use Tailscale…" (preselects one) ───┘
          │
   1 Check   read-only probe of every SSH target, grouped by machine   (nothing written)
   2 Choose  Ready ones ticked; Needs a fix shows the fix; Cannot move says why
   3 Review  what happens, running turns, "Remove HIRD's SSH key afterwards" (on)
   4 Move    one machine at a time: enrol, switch, connect, verify, remove key
   5 Done    per target: Moved · Stayed on SSH · Not known; Back to SSH where needed
```

## Who sees it, and where it starts

**Who.** The desktop window, attached to a hub whose `hub/hello` says `tailnetMigrate` (new) and
that knows its own tailnet node. That includes a window attached over Tailscale to a hub on
another computer: every step works over connections the hub already has. No password is needed
except for **Back to SSH** after the key was removed, which uses the same once-only sign-in as SSH
Setup. **The phone only follows a run** (owner, 2026-12-18): it shows progress and results, and
starts nothing (see *Android*).

**Entry points.**

1. **Settings → Targets → SSH**, header button **Move to Tailscale…**, beside **Add…**. Shown
   whenever there is at least one SSH target. When the hub cannot say which machine it is on the
   tailnet, it is unavailable with the hub's reason, as **Add machine…** is today.
2. **A card at the top of Settings → Targets**, once, when the hub has `tailnetMigrate` and at
   least one SSH target that the last check found *Ready*: *3 SSH targets can use Tailscale
   instead. HIRD then reaches them without SSH keys.* **Move to Tailscale…** · **Not now**.
   **Not now** hides it for this hub (`ui_state`, so every window agrees). The card is desktop only. It comes
   back only when a new SSH target is added. The check behind the card is the same read-only
   probe, run quietly when the page opens, never more than once an hour.
3. **Use Tailscale…** on an SSH row stays, and opens the wizard with that target alone ticked.
   One flow for one target or ten, so there is one set of rules and wording.

**Not proposed:** a banner across the app, or a dialog on first start after an update. The
move is useful but not urgent, and the SSH targets keep working. A nudge outside Settings would
interrupt people in the middle of their work for an admin task.

## Step 1 — Check

The wizard opens on the check, which starts at once. For every SSH target the hub runs a
read-only probe over its live connection (new `tailnet/probe` on the daemon, below), and
compares what it learns with its own Tailscale status. Nothing is written anywhere. Targets
that are not connected cannot be probed and are listed as such.

Targets are **grouped by machine**: by the node id the probe returns, or, for targets not
probed, by host name. A Windows PC shows its WSL distros under it.

### What is checked, and the fix for each

| Check | Where | Result if it fails | Fix shown |
| --- | --- | --- | --- |
| The hub knows its own node (`Self.ID`) | hub | whole wizard unavailable | *Tailscale is not running on the hub's computer, or not signed in.* with `tailscale up`; when `tailscale status` only timed out, *Tailscale on the hub's computer did not answer in time. Check again in a moment.* |
| The target is connected | hub | **Offline** | *Connect it first.* **Retry** on the row |
| Its `hirdd` has `tailnetEnroll` (and `tailnetProbe`) | hub, from `initialize` features | **Needs a fix** | *Update HIRD on ‹name› first.* **Update now** inline (the existing `hub/targets/updateDaemon`, which asks only when turns would be interrupted) |
| Tailscale installed on the machine | probe | **Needs a fix** | *Install Tailscale on ‹name› and sign in as ‹login›.* with the download link |
| Tailscale running and signed in | probe | **Needs a fix** | *Tailscale is not running / not signed in on ‹name›.* with `sudo tailscale up` (Linux) or `tailscale up` |
| **Same login as the hub** (machine's `Self.UserID` and login name equal the hub's; not tagged; not shared in) | probe + hub | **Cannot move** | *‹name› is signed in to Tailscale as ‹other›, the hub as ‹login›. Sign it in as ‹login›, or keep it on SSH.* |
| The hub sees the machine as an online peer of its login | hub (`tailscale status`) | **Needs a fix** | *The hub does not see ‹name› on the tailnet yet.* **Check again** |
| A service can keep the listener running | probe | **Needs a fix** or **Cannot move** | Linux with no answering `systemctl --user`: *Cannot move: ‹name› has no systemd user manager.* macOS LaunchAgent and Windows sign-in start: no check needed, notes below |
| **Linger** (Linux) | probe (`loginctl show-user`) | **Needs a fix** | *Without linger, HIRD's service on ‹name› stops when the SSH session ends, and the move would leave it unreachable.* with `sudo loginctl enable-linger ‹user›` and **Check again**. Ticking it anyway asks once: *Move anyway? ‹name› may be offline until someone signs in there.* |
| **One host user per machine** (by node id) | hub | **Choose one** | *‹machine› has two SSH targets, ‹a› (alice) and ‹b› (bob). Only one user per machine can use Tailscale.* The group shows a choice between them; the other stays on SSH. If the machine already has a tailnet host target: *‹machine› already uses Tailscale as ‹name›; ‹b› stays on SSH.* |
| Port 47381 is free, or held by HIRD's own listener | probe | **Needs a fix** | *Another program on ‹name› uses port 47381.* with the process when the system says it |
| `hubs.json` lists another hub | probe | warning only | *‹name› also serves the hub on ‹other›. Both will be able to reach it.* |
| WSL distro with no Tailscale node of its own | probe | **Through its PC** | Listed under its PC. It moves after the PC does, as a distro of that PC. If the PC is not a target: *Add ‹PC› first (install HIRD on Windows, or Add machine…), then move this distro.* |
| A `via` route (hub-transfer WSL route, P440) | hub | **Through its PC** | as above |
| macOS | probe | warning only | *Not checked on macOS yet.* until the open item of tailnet-transport (binding Tailscale addresses from a user process) is verified |
| Windows | probe | warning only | *HIRD's service on ‹name› starts when you sign in to Windows. While nobody is signed in there, ‹name› is offline.* |

### Three kinds of target, and how each moves

Before it judges anything else, the check sorts every target into one of three kinds. The kind
decides which listener serves it, which `hubs.json` holds this hub's entry, and where the secret
lives. The row says the kind in plain words.

**What the probe asks, on the target, over its live connection** (all read-only):

- **Inside WSL?** `/proc/sys/fs/binfmt_misc/WSLInterop` exists, or `WSL_DISTRO_NAME` is set
  (`runningInWsl()` today). If so, the distro's name (`WSL_DISTRO_NAME`), the Linux user it runs
  as, and the networking mode (`wslinfo --networking-mode`: `nat` or `mirrored`).
- **A Tailscale node of its own?** In WSL, only the distro's own Linux `tailscale` CLI pinned to
  the distro's own `tailscaled` socket counts (`wslOwnTailscale()` today: never anything under
  `/mnt/`, never a `.exe`). The evidence is `tailscale --socket=… status --json` answering
  `BackendState: Running` with a `Self.ID`. A CLI or socket that exists but is not running is
  *installed, not running*, not a node.
- **Which PC is it on?** In WSL, the PC's name from `hostname.exe` through interop (read-only),
  else the distro's hostname, which WSL sets to the PC's name unless `wsl.conf` overrides it.
- **Can 47381 be bound here?** A test bind on the addresses the machine would listen on, closed
  at once. Under mirrored networking a port Windows already holds fails here too, which `ss` on
  Linux cannot see.

**What the hub adds:** its own login and node, the online peers of its login (OS, HostName,
`ID`), and the targets it already has. A distro's PC is the Windows peer of the hub's login
whose HostName matches the PC name the probe gave. The match is confirmed once the PC's own
HIRD (a Windows target of this hub) lists that distro.

#### 1. A machine with Tailscale on it (Linux, macOS, Windows)

- **Evidence:** not inside WSL, and the machine's `tailscale status` is `Running` with a
  `Self.ID` of the hub's login.
- **Row:** *‹name› · Linux · its own Tailscale* (or macOS, Windows).
- **How it moves:** `tailnet/enroll` over the SSH connection. The listener is `hirdd listen` on
  that machine, a systemd user unit (Linux), a LaunchAgent (macOS) or a start-at-sign-in entry
  (Windows). This hub's entry and the secret go in that user's `~/.hird/hubs.json`. The hub keeps
  its copy in `secrets.json` under the machine's node. Transport:
  `{ kind: tailnet, node: <machine>, host }`.
- **Typical blocks:** Tailscale not installed, not running, or another login; linger off
  (Linux); no systemd user manager; 47381 held by another program; the machine already a
  Tailscale target as another user (one user per machine); on Windows, offline while nobody is
  signed in.

#### 2. A WSL distro reached through its PC's Tailscale

- **Evidence:** inside WSL; **no** node of its own signed in to the hub's login (installed but
  stopped or signed in elsewhere counts as none); and the hub sees the PC (a Windows peer of its
  login with the PC's name). That is, Windows is the machine's node (below).
- **Row:** *Ubuntu on ‹PC› · through ‹PC›*, listed under the PC's group.
- **How it moves:** nothing is installed in the distro. The listener is the **Windows** side's
  `hirdd listen`. For a connection whose header names `{ wsl: { distro, user } }`, it runs
  `wsl.exe -d <distro> -u <user> --exec sh -c <stage 0>` and bridges it to the distro's `hirdd`.
  This hub's entry and the secret are in the **Windows user's** `hubs.json`, and the hub's
  `secrets.json` keeps one secret under the **PC's** node, shared with the PC's own target. The
  move is a reroute (`hub/tailnet/reroute`): transport
  `{ kind: tailnet, node: <PC>, host: <PC>, wsl: { distro, user } }`, same id, no enrolment.
  The user is the Linux user the SSH target logs in as.
- **Needs first:** the PC's Windows side must already serve this hub, which means the PC is a
  Tailscale target of this hub. If it is an SSH target, it moves in the same run, before its
  distros. If it is not a target, the row says *Add ‹PC› first, then move this distro.* (Add
  machine… needs OpenSSH Server on Windows; otherwise HIRD has to be installed on Windows. See
  open question 12.)
- **Typical blocks:** Tailscale on Windows missing, stopped or another login; the PC not a HIRD
  target; nobody signed in to Windows (the listener starts at sign-in); the PC already a
  Tailscale target as another Windows user (one user per machine: the distros of that PC go
  through that user's listener, so `wsl.exe` runs as that Windows user and must see the distro).
- **What it gains:** the Windows listener's `wsl.exe` **starts the distro** when the hub
  connects. A stopped distro wakes up when the hub dials, as with the WSL transport today. No
  linger or systemd is needed in the distro.

#### 3. A WSL distro with its own Tailscale node

- **Evidence:** inside WSL; the distro's own `tailscaled` is `Running` with a `Self.ID` of the
  hub's login; and that node is **not** the PC's (`Self.ID` differs from the Windows peer's
  `ID`, and the peer list shows the distro as a Linux node of its own).
- **Row:** *‹distro-node› · Linux in WSL · its own Tailscale*. The machine's group is headed
  by this node, and Windows, when it is a target, is listed behind it (see below).
- **How it moves:** as kind 1, inside the distro: `tailnet/enroll`, the listener as a systemd
  user unit in the distro, this hub's entry and secret in the distro user's `~/.hird/hubs.json`,
  and `secrets.json` under the **distro's** node. Transport `{ kind: tailnet, node: <distro> }`
  with no `wsl` field. It is a host target, so one user per distro-node.
- **Typical blocks:**
  - **A stopped distro is a machine that is off** (owner, 2026-12-18). WSL stops an idle
    distro and nothing starts it at Windows sign-in
    ([15](../15-hub-transfer.md#what-keeps-a-distro-running-verified-2026-11-28-wsl-2630-systemdtrue)).
    HIRD does nothing special about it: while the distro is stopped its node is offline on the
    tailnet, and its targets are *Offline*, as for any machine that is off.
  - no `systemd=true` in `wsl.conf` (no user manager for the listener's unit): *Needs a fix*;
  - linger off: *Needs a fix*, as on any Linux machine;
  - the distro's `tailscaled` not enabled at boot (`systemctl is-enabled tailscaled`): the node
    does not come back when the distro starts. *Needs a fix*, with `sudo systemctl enable
    tailscaled`;
  - under mirrored networking, 47381 already held by the Windows listener (the test bind fails):
    *Port 47381 is in use by Windows on this PC.*

### Tailscale on Windows and in the distro: one node per machine

**The model.** A machine has **one tailnet node that serves this hub**, with **N targets behind
it**. The node's side runs the one listener on 47381. This hub's entry and **the secret**
live in that side's user's `hubs.json`. The hub keeps one secret per node in `secrets.json`, and
every target behind the node proves the same secret. A Windows PC with WSL is one machine: its
Windows side and its distros are targets behind whichever side is the node. A target's transport
names the node, plus where the target is behind it:

| Node | Targets behind it | Transport of each |
| --- | --- | --- |
| a Linux or macOS machine | its one host user | `{ node }` |
| Windows | Windows itself, and any distro | `{ node: PC }`, `{ node: PC, wsl: { distro, user } }` |
| a distro with its own Tailscale | the distro, and **Windows** (proposed below) | `{ node: D }`, `{ node: D, windows: {} }` |

**Signed in, not installed.** Tailscale may be installed on both sides with only one of them
signed in to the hub's tailnet. Installed counts for nothing. A side **is a candidate node**
only when its `tailscale status` says `Running`, its login is the hub's login, it is not
tagged, and the hub sees its node as an online peer of its own login. Each side's evidence:

- **The distro:** the probe over the distro's connection, from the distro's own CLI and socket
  only (`wslOwnTailscale()`).
- **Windows:** the probe over the Windows target's connection, when Windows is a target of this
  hub (SSH, `windowsInterop` or local). Otherwise, the hub's peer list: a Windows peer of its
  login whose HostName is the PC's name. A Windows Tailscale that is signed in to another login
  is invisible to the hub then. The row says only *Windows on ‹PC› is not on your tailnet*.

**Which side is the node.** The wizard decides per machine:

1. **Only one side is a candidate:** that side is the node. Everything on the machine moves
   behind it.
2. **Both are:** **Windows** by default (owner, 2026-12-18). It starts the distro on demand through `wsl.exe`. It
   starts at Windows sign-in. It needs no systemd or linger in the distro. It cannot fight a
   distro listener for 47381 under mirrored networking. The machine's group offers the other
   side as a choice:
   `( ) Windows (recommended)   ( ) Ubuntu's own Tailscale`.
   The side not chosen gets no listener for this hub: the wizard never enrols it.
3. **Neither is:** the machine's targets *Cannot move*. The row reads *Sign in to Tailscale as
   ‹login› on Windows (recommended) or in ‹distro›.* When a side is signed in to another login,
   it adds *‹side› is signed in as ‹other›.*

Never two nodes for one machine in this hub. A distro that later gets its own login does not
change the route by itself. Changing sides is an explicit **Change node…** on the machine's
group. It enrols the new side, reroutes every target behind it, then releases the old side. The
order is the same as a move, one connection per target throughout.

**Windows behind the distro's node (WSL on the tailnet, Windows not): in the first version**
(decided by the owner, 2026-12-18). It is the mirror of the existing bridge, and HIRD already
has its parts:

- The distro listener accepts a new header target, `{"target":"windows"}`. For it, it runs the
  Windows HIRD's `hird.exe local-daemon` through WSL interop and bridges the connection to it.
  The executable is found by the same rule as the `windowsInterop` transport (`exe`, the
  WSL-side path of the installed Windows HIRD). A hub inside WSL already reaches the PC's
  Windows `hirdd` this way (15-hub-transfer, *What keeps a distro running*: interop works even
  from a systemd service). It is one TCP connection and one interop child, as `wsl.exe` is one
  child the other way. That holds invariant 1. Nothing is listening on the Windows side.
- Interop runs as the Windows user who started the distro. So the Windows target behind the
  distro's node is **that** Windows user, and one user per machine holds.
- The hub's transport is `{ kind: tailnet, node: D, host, windows: {} }`, with the same id as
  the Windows target had. The proof and secret are the distro node's.
- **What the wizard shows for it:** *Windows on ‹PC› · through ‹distro›*, listed under the
  distro's node. It is *Ready* when the distro has its own node of the hub's login, interop is on
  (`/proc/sys/fs/binfmt_misc/WSLInterop`), and the Windows HIRD is installed with a
  `local-daemon` the distro can run. Otherwise it *Needs a fix*: *Turn on interop in ‹distro›*
  or *Install HIRD on Windows on ‹PC›*.
- **Order in the run:** the distro first (enrolled and verified), then the
  Windows target is rerouted to `{ node: D, windows: {} }` and verified, as any move. If the
  distro does not move, Windows stays on SSH and says why.

**Built (part 2c, `wizard-windows-bridge`):** the listener and transport side of this bridge.
The distro's `hirdd listen` accepts `{"target":"windows"}` only inside WSL with its own node,
and only after the hub's proof (the distro node's secret). It then checks interop
(`WSLInterop`/`WSLInterop-late` reads `enabled`), finds the Windows HIRD from Windows Setup's
`InstallLocation` (`reg.exe query HKCU\…\Uninstall\{D4E51E77-…}_is1` inside `cmd.exe` after
`chcp 65001`, so a non-ASCII path survives; then `wslpath -u`; at most 10 s, remembered 5
minutes), and
bridges one `hird.exe local-daemon` child with `"stage0":false, "os":"windows"`. It refuses with
`unavailable` (*Windows interop is off in this distro…*, *HIRD is not installed on Windows on
this PC…*) or `badRequest` (not a WSL distro). The hub's `TailnetTransport` has `windows: {}`
(never with `wsl`: `hub/targets/add`/`update` refuse that), the connector sends the header, the
Targets row reads *Windows on ‹PC› · through ‹distro-node› · Tailscale*, and a distro's `hirdd`
advertises `tailnetWindowsBridge` so the wizard knows it can serve it. Not built here: the
wizard's probe, plan and reroute that pick this route ([02](../02-architecture.md#tailnet)).
Verified 2026-12-18 in a Windows 11 VM (WSL 3.0.5, an Ubuntu 24.04 WSL2 distro, HIRD
0.1.0+1067 from Windows Setup): this listener code in the distro, with only `tailscale` faked,
proved the secret, ran `hird.exe local-daemon` through interop, and the Windows `hirdd` answered
`initialize`; interop off, `hird.exe` missing, `InstallLocation` missing and `reg.exe` off `PATH`
each behaved as above. Checked again after the UTF-8 fix with HIRD installed in
`C:\Programas\Instalação\HIRD` (OEM code page 437): plain `reg.exe` through the pipe wrote
`Instala\x87ao`, the `chcp 65001` query read the path whole, the lookup took about 0.2 s, and a
second connection used the remembered `hird.exe`. Not verified: two real tailnet nodes, and the listener as the distro's
systemd user service.

**While the distro is stopped** (its node offline on the tailnet), the distro's targets and the
Windows target behind it are simply *Offline*, as any machine that is off. Turns on Windows keep
running in its detached `hirdd serve` and are replayed when the distro is back. There is no SSH
fallback, and nothing in HIRD starts or keeps the distro running.

- **Why Windows as the node is still better when both can be:** with the distro as the node,
  the whole machine (Windows too) is reachable only while the distro happens to run. With Windows as the node, `wsl.exe` starts a distro only when the hub connects to it, and
  Windows needs nothing running in WSL. That is why rule 2 prefers Windows (decided, question 13).


The four states, and how each row reads:

- **Ready** — ticked by default.
- **Needs a fix** — not ticked. The fix is on the row, with **Copy** for a command, and
  **Check again** re-probes only that target.
- **Cannot move** — not tickable. The reason is on the row. It stays on SSH.
- **Offline** — not tickable until it connects. The wizard re-checks it by itself when the
  hub reports it connected.

### Mockup — desktop, Check and Choose (one page)

The check and the choice are the same page: the list fills in as answers arrive, and the ticks
appear as rows become *Ready*.

```
+-- Move to Tailscale ----------------------------------------------------------+
|  1 Check   2 Choose   3 Review   4 Move   5 Done                              |
|                                                                               |
|  HIRD will reach these machines over Tailscale (signed in as leandro@)       |
|  instead of SSH. Nothing changes until you press Move.                        |
|                                                                               |
|  devbox  ·  Linux  ·  devbox.tail1234.ts.net                                  |
|   [x] devbox (leandro)                         Ready                          |
|                                                                               |
|  buildsrv  ·  Linux                                                           |
|   [ ] buildsrv (ci)                            Needs a fix                    |
|       Without linger, HIRD's service stops when the SSH session ends.         |
|       sudo loginctl enable-linger ci                     [Copy] [Check again] |
|                                                                               |
|  gaming-pc  ·  Windows                                                        |
|   [x] gaming-pc (leandro)                      Ready                          |
|       Starts when you sign in to Windows.                                     |
|   [x] Ubuntu on gaming-pc                      Through gaming-pc              |
|                                                                               |
|  nas  ·  Linux                                                                |
|   ( ) nas (admin)      ( ) nas (backup)        Choose one                     |
|       Only one user per machine can use Tailscale.                            |
|                                                                               |
|  vps-frankfurt                                                                |
|   [-] vps-frankfurt (root)                     Cannot move                    |
|       Signed in to Tailscale as work@, the hub as leandro@.                   |
|                                                                               |
|  old-laptop                                                                   |
|   [-] old-laptop (leandro)                     Offline · connect it first     |
|                                                                               |
|                              Checked 4 of 6 · 2 offline                       |
|                                              [Cancel]   [Next: 3 targets]    |
+-------------------------------------------------------------------------------+
```

`[-]` is a box that cannot be ticked. No chevrons, no disclosure triangles: every group is
always open, and a long list scrolls.

## Step 2 — Choose

- **Default:** every *Ready* target is ticked; nothing else. A WSL distro *Through its PC* is
  ticked with its PC, and can be unticked alone. Unticking the PC unticks its distros (they
  cannot move without it) and says so on the distro's row.
- **Grouping by machine** is the unit the user thinks in, and the unit of the rules: one
  secret per machine, one host user per machine, distros through their PC.
- **Select all ready** and **Clear** sit above the list when there are more than five rows.
- **Next** is labelled with the count: *Next: 3 targets*.

## Step 3 — Review

One screen that says what will happen, before anything does.

```
+-- Move to Tailscale ----------------------------------------------------------+
|  1 Check   2 Choose   3 Review   4 Move   5 Done                              |
|                                                                               |
|  For each machine, one at a time, HIRD:                                       |
|    - installs its service there, which starts at login,                       |
|    - switches the targets to Tailscale and reconnects,                        |
|    - checks that they answer over Tailscale.                                  |
|  Threads, projects and settings stay the same.                                |
|                                                                               |
|  devbox            2 turns running: they keep running and show again          |
|                    when it reconnects, a few seconds later.                   |
|  gaming-pc         idle                                                       |
|  Ubuntu on gaming-pc   idle                                                   |
|                                                                               |
|  [x] Remove HIRD's SSH key from each machine once it works over Tailscale     |
|      devbox and gaming-pc have a key HIRD installed. Your own keys are        |
|      never touched. You can still go back to SSH by signing in once.          |
|                                                                               |
|                                              [Back]   [Move 3 targets]       |
+-------------------------------------------------------------------------------+
```

- **Running turns** are counted per target (as **Update now** does). They are not a reason to
  wait: see *Running turns* below.
- The **key** line appears only when HIRD installed a key on at least one chosen server. It
  names those servers. A server whose key another SSH target still uses says *kept: ‹other›
  still uses it*.

## Step 4 — Move

### Order

1. **One machine at a time**, in the list's order, with idle machines first and machines with
   running turns last. Within a machine, the host target first, then its WSL distros.
2. **Sequential**, not parallel. Each machine takes a few seconds; ten machines take a minute
   or two. Sequential keeps the progress readable, keeps the hub's single tailnet operation per
   target simple, and means a mistake that affects every machine (a Tailscale ACL that blocks
   port 47381 from the hub) is found on the first one, not on all of them at once.
3. **Stop and ask after the first failure.** If the first machine fails, the wizard pauses:
   *devbox did not move: ‹reason›. Move the others anyway?* **Continue** · **Stop here**. After a
   success, later failures do not pause the batch: the failed machine stays on SSH and the next
   one starts.
4. **Stop after this one** is always offered while it runs. It finishes the machine under way
   (a machine is never left half switched by a stop) and leaves the rest *Not started*.

### Steps for one machine (new order)

```
 probe again ─► enrol over SSH ─► listening? ── no ──► Stayed on SSH (needs shown)
                                     │ yes
                                     ▼
          keep secret, keep the SSH route as "previous", switch transport (same id)
                                     ▼
               close SSH ─► connect over Tailscale ─► initialize answered?
                                     │ yes                     │ no, within 60 s
                                     ▼                         ▼
            remove HIRD's key over the Tailscale connection   Not connected yet
            (when chosen and HIRD installed one)              [Back to SSH] [Wait]
                                     ▼
                                  Moved
```

1. **Probe again**, just before. The state may have changed since step 1. A target that is no
   longer *Ready* is skipped with its new reason.
2. **Enrol** with `tailnet/enroll` on the live SSH connection, exactly as today.
3. **Switch** the transport under the same id. New: the SSH route is kept on the target as
   `previousSsh` (host, user, port, the HIRD key record's id), so **Back to SSH** needs no
   typing.
4. **Close SSH and connect over Tailscale.** The hub holds new state-changing requests to that
   target while it switches, as it does during **Update now**: a message, a new turn or an
   answer the user sends in those seconds waits in the hub's queue and goes out on the new
   connection. Nothing in flight is re-sent: a request that was on the wire when SSH closed and
   got no answer is shown as *not known* in its thread, as after any dropped connection
   (invariant 10).
5. **Verify**: the target is *Ready* over Tailscale, meaning the proof passed and `initialize`
   answered. The hub gives it 60 seconds. Then: *gaming-pc does not answer over Tailscale yet.*
   **Back to SSH** · **Wait**. Waiting does not block the next machine: the wizard goes on, and
   this one is listed as *Not connected yet* until it connects or the user goes back.
6. **Remove HIRD's key** (when chosen and HIRD installed one), **after** the verify, **over the
   tailnet connection**. The target's `hirdd` removes the exact line HIRD recorded from its own
   `~/.ssh/authorized_keys` (new daemon method, below). No SSH session is opened, so there is
   never a second connection to the target (invariant 1). If the line is not there, or
   `authorized_keys` changed in a way that makes the line ambiguous, nothing is removed and the
   result shows the line with **Copy**, as Revoke's *Could not revoke* does.

When the key is not removed (the user unticked it, or another target still uses it), the key and
its record stay; **Remove key** is then offered on the moved target's row in Settings.

### Running turns: switch now, do not wait for idle

A switch is safe in the middle of a turn. `hirdd serve` is detached and outlives any connection
to it. Turns, the Codex daemon and Claude sessions keep running while the hub has no connection,
and every event is journaled on the target (invariant 8). After the switch, the new connection
reaches the same `hirdd serve` (the hand-over keeps the highest build), and the hub replays from
its last acknowledged event. To the user it looks like a few seconds of *Connecting…*, the same
as a network blip.

What the switch can cost:

- **A request on the wire when SSH closes** is shown as *not known*, never re-sent. The send
  hold above makes this rare: only a request already sent and still waiting for its answer at
  that moment.
- **A question or approval asked in those seconds** is journaled on the target and appears
  when the new connection replays. It is never dropped or answered by HIRD.
- **If the Tailscale connection never comes up**, the turns still run, but the user does not see
  them, and approvals wait, until the target connects or goes back to SSH. This is why the key
  goes only after the verify, and why **Back to SSH** is one click.

So the wizard does not wait for idle by default. It orders idle machines first, says how many
turns are running on each, and offers on the Review page, unticked, *Wait until a machine has
no running turns before moving it.* With it ticked, a busy machine shows *Waiting for 2 turns to
finish* and moves once it is idle. It never stops a turn.

### Progress — desktop

```
+-- Move to Tailscale ----------------------------------------------------------+
|  1 Check   2 Choose   3 Review   4 Move   5 Done                              |
|                                                                               |
|  gaming-pc               Moved · removed HIRD's key                          |
|  Ubuntu on gaming-pc     Moved                                               |
|  devbox                  Checking it answers over Tailscale...               |
|                          enrol  ok   switch  ok   connect  ...   key  -      |
|                                                                               |
|  You can close this window. The move carries on in the hub, and              |
|  Settings · Targets shows where it is.                                       |
|                                                                               |
|                                              [Stop after this one]           |
+-------------------------------------------------------------------------------+
```

- The step texts come from `hub/tailnet/progress`, as now, with a target id added.
- The run belongs to the hub, not to the window. Closing the wizard, the window, or the phone
  app does not stop it. Every attached client sees the same progress, and reopening the wizard
  shows the run where it is.

## Step 5 — Done

```
+-- Move to Tailscale ----------------------------------------------------------+
|  1 Check   2 Choose   3 Review   4 Move   5 Done                              |
|                                                                               |
|  2 moved, 1 stayed on SSH.                                                    |
|                                                                               |
|  gaming-pc               Moved · Ready over Tailscale · HIRD's key removed   |
|  Ubuntu on gaming-pc     Moved · Ready over Tailscale                        |
|  devbox                  Stayed on SSH                                       |
|                          Tailscale on devbox is signed in as work@.          |
|                          Nothing was changed.                                |
|                                                                               |
|  Still to do on gaming-pc:                                                   |
|    HIRD's service starts when you sign in to Windows.                         |
|                                                                               |
|                                              [Check again]   [Close]          |
+-------------------------------------------------------------------------------+
```

Per target, one of:

- **Moved** — Ready over Tailscale, with what happened to the key (removed, kept and why, or
  the line to remove by hand with **Copy**).
- **Not connected yet** — switched, not answering over Tailscale. **Back to SSH** · **Wait**.
- **Stayed on SSH** — with the reason, and *Nothing was changed.*
- **Not known** — the answer was lost (see below). **Check** finds out without sending the
  change again.
- **Not started** — stopped before it, or offline. It can be moved later from the same wizard.

The machine's remaining `needs` stay as warning lines on the target's row in Settings, as the
single switch does now.

## Failure, uncertain outcomes, and resuming

### Each failure leaves the target on SSH

Every step before the switch writes nothing on the hub. A failed or refused enrolment leaves
the target on SSH (the daemon already restores the previous `hubs.json` entry when an enrolment
fails or does not listen). After the switch, the way back is **Back to SSH**.

### Uncertain outcomes are shown, never re-sent (invariant 10)

The batch is one operation id, and each machine's step has its own id derived from it
(`‹batch›-‹target›-enroll`, `…-key`). When an answer is lost (the SSH connection dropped while
`tailnet/enroll` was out, or the hub restarted):

- that target is **Not known**: *The connection to devbox dropped before it answered. devbox
  may serve this hub over Tailscale now. Nothing was switched.*
- the batch goes on to the next machine. It does not send anything to that target again.
- **Check** runs the read-only probe once the target is reachable. The probe says whether
  `hubs.json` lists this hub and whether the listener runs, so the user learns what happened
  without anything being re-sent. The result then reads *devbox serves this hub but was not
  switched.* with **Move devbox** (a new operation, which enrols again with a fresh secret:
  idempotent on the machine, and a choice the user made, not a retry).

A lost answer to the key removal is the same: *HIRD may have removed its key from devbox.*
**Check** reads `authorized_keys` for the line through the probe.

### Resuming a half-done move

The run is recorded on the hub's disk (`<data>/tailnet/migration.json`, user-only, no secrets):
the batch id, the chosen targets, each one's step and outcome, and the options. It is written
before each step is sent and after each answer.

- **Hub restart in the middle.** The step under way becomes *Not known*. The rest stay *Not
  started*. The next time Settings → Targets opens, the card reads *The move to Tailscale
  stopped when the hub restarted. 2 moved, 1 not known, 3 not started.* **Open** shows the Done
  page with **Check** and **Move the rest**. Nothing continues by itself.
- **Closing the wizard** does not stop or pause the run (it belongs to the hub).
- **A finished run** is kept until the user closes its Done page or starts a new run, so a
  phone that was away can still read what happened.

## Removing HIRD's SSH key: on by default, after it works

**Recommendation: on by default**, as a visible ticked box on Review, and only after the
target answers over Tailscale.

- The point of the move is that HIRD keeps no SSH key for tailnet targets
  ([tailnet-transport](../decisions/tailnet-transport.md)). A key left behind is access the user
  forgot about.
- Removing it after the verify, and over the tailnet connection, means the user never loses the
  target to the key removal, and invariant 1 holds without a short SSH session.
- Only HIRD's own line goes, matched exactly. The user's own keys are never touched
  (invariant 12).
- When another SSH target still uses the key, it is kept, and the Done page says which one.

Wording on Review: *Remove HIRD's SSH key from each machine once it works over Tailscale.* Under
it: *‹servers› have a key HIRD installed. Your own keys are never touched. You can still go back
to SSH by signing in once.*

## Verifying it worked

- **In the wizard:** each target's row says *Ready over Tailscale* only after the proof passed
  and `initialize` answered on the new connection.
- **Afterwards, in Settings → Targets:** the target leaves the SSH section and appears under
  **Tailscale** with *‹host› · Tailscale*, its `hirdd` line, and its warnings.
- **In threads:** the same threads, under the same target, with running turns streaming again.
  Nothing new to look for: if the target is *Ready*, it worked.
- **After a reboot of the machine:** the listener should start at login. The Done page's
  remaining `needs` (linger, Windows sign-in) say when it will not.

## Going back to SSH

**Back to SSH** sits on every moved target's row in Settings → Targets → Tailscale while the
target keeps a `previousSsh` route (and on the wizard's Done page). It asks first: *HIRD stops
serving this hub over Tailscale on ‹name› and reconnects over SSH. The threads stay the same.*

1. If connected over Tailscale, `tailnet/release` for this hub on the live connection (the
   service is uninstalled when no other hub uses it). If not connected, the machine is not told,
   and the result says it still lists this hub.
2. The transport becomes the kept SSH route, under the same id. The tailnet secret is deleted
   when this was the machine's last tailnet target, as Remove does today.
3. The hub connects over SSH. If HIRD's key is still there, that is all. If it was removed, the
   row shows SSH **Set up…** as for a new server: the user's own SSH setup, Tailscale SSH, a
   password or a key file, used once.

Order matters for invariant 1: release first, over the live tailnet connection; then close it;
only then does any SSH session start.

**Forget SSH route** on the same row drops `previousSsh` when the user no longer wants the way
back. It is never dropped by HIRD on its own.

## Android: follows the run, starts nothing (owner, 2026-12-18)

The wizard runs on the desktop. The phone shows a run's progress and its results, read from the
hub (`hub/tailnet/migration/get` and the `hub/tailnet/migration` notifications). It has no
Check, Choose or Review pages and sends no `hub/tailnet/*` request for the wizard. The view
controller exposes the run read-only to Android.

- **No entry points on the phone.** No **Move to Tailscale…**, no card, and no **Use
  Tailscale…** on rows. Settings → Targets on the phone says, under the SSH section, *Move SSH
  targets to Tailscale from HIRD on your computer.* only when the hub has `tailnetMigrate` and
  an SSH target.
- **While a run is under way**, a card at the top of Settings → Targets shows it: *Moving to
  Tailscale · 2 of 5*, and the target under way with its step text. Tapping it opens one
  read-only page with every target's state, as on the desktop's Move page, without **Stop after
  this one**.
- **When it ends**, the page shows the Done list (Moved, Not connected yet, Stayed on SSH, Not
  known, Not started), each with its reason. Actions that change something (**Back to SSH**,
  **Check**, **Move the rest**, **Remove key**) are not offered. The page says *Open HIRD on
  your computer to go back to SSH or move the rest.* If the app is in the background when the
  run ends, it posts one notification: *Move to Tailscale finished: 2 moved, 1 stayed on SSH.*
- **Rows afterwards** show the moved targets under Tailscale with their warnings, as for any
  tailnet target. **Back to SSH** and **Forget SSH route** are desktop only.

```
+-------------------------------+
| <-  Move to Tailscale         |
|     Started on your computer  |
|                               |
|  gaming-pc                    |
|    Moved · HIRD's key removed |
|  Ubuntu on gaming-pc          |
|    Moved                      |
|  devbox                       |
|    Checking it answers over   |
|    Tailscale...               |
|  buildsrv                     |
|    Not started                |
|                               |
|  Open HIRD on your computer   |
|  to change anything here.     |
+-------------------------------+
```

## Copy and wording

Short, plain, the target's name in every sentence that is about it, no jargon where a plain word
works. *Tailscale*, not *tailnet transport*. *Move*, not *migrate*. *HIRD's SSH key*, never just
*the key*. No chevrons or disclosure triangles anywhere (groups are always open).

| Where | Text |
| --- | --- |
| Header button | **Move to Tailscale…** |
| Card | *3 SSH targets can use Tailscale instead. HIRD then reaches them without SSH keys.* **Move to Tailscale…** · **Not now** |
| Wizard intro | *HIRD will reach these machines over Tailscale (signed in as ‹login›) instead of SSH. Nothing changes until you press Move.* |
| Ready | *Ready* |
| Linger | *Without linger, HIRD's service on ‹name› stops when the SSH session ends.* |
| Other login | *‹name› is signed in to Tailscale as ‹other›, the hub as ‹login›.* |
| One user | *Only one user per machine can use Tailscale.* |
| Distro | *Through ‹PC›* · *Add ‹PC› first, then move this distro.* |
| Old HIRD | *Update HIRD on ‹name› first.* **Update now** |
| Offline | *Offline · connect it first* |
| Turns | *2 turns running: they keep running and show again when it reconnects.* |
| Key | *Remove HIRD's SSH key from each machine once it works over Tailscale.* |
| Moved | *Moved · Ready over Tailscale · HIRD's key removed* |
| Stayed | *Stayed on SSH. ‹reason›. Nothing was changed.* |
| Not connected | *‹name› does not answer over Tailscale yet.* **Back to SSH** · **Wait** |
| Not known | *The connection to ‹name› dropped before it answered. ‹name› may serve this hub over Tailscale now. Nothing was switched.* **Check** |
| Back to SSH | *HIRD stops serving this hub over Tailscale on ‹name› and reconnects over SSH. The threads stay the same.* |

## What is missing, and rough size

Sizes: **S** under a day, **M** one to three days, **L** a week or more, each with tests and
docs.

| # | What | Where | Size |
| --- | --- | --- | --- |
| 1 | **Built (2a).** **`tailnet/probe {}`** (daemon, feature `tailnetProbe`), read-only. Returns `{ tailscale: { state, node?, host?, login?, userId?, tagged }, service: { kind: systemd \| launchd \| windows \| none, linger?: on \| off \| unknown }, port47381: free \| ours \| other \| windows (test bind on the would-be addresses), hubs: [{ node, name }] (no secrets), wsl?: { distro, user, networkingMode, pcName?, ownNode?: { state, node?, login? } }, hirdKeyLine?: present \| absent \| unknown (for a line the hub names) }`. As built, the shape is in [03](../03-protocol.md#tailnet-enrolment): `port { state, holder? }`, `key`, `user` and `hostname` at the top, `wsl.interop` and `wsl.tailscaledAtBoot`; inside WSL `tailscale` is the distro's own node. | `daemon/src/tailnet/probe.ts`, `hird-protocol` | M |
| 2 | **Built (2a)**, without the card. **`hub/tailnet/plan {}`**: probes every connected SSH target in parallel (read-only, each on its own connection), adds the hub's checks (own node, same login, peer online, one user per machine by node, capabilities, `via`), groups by machine and returns rows with state, reason and fix. Also feeds the card. | `core/tailnet_plan.rs` | M |
| 3 | **`hub/tailnet/migrate { opId, targets[], removeKey, waitIdle }`** with `hub/tailnet/migration` notifications (per target: step, state, text), `hub/tailnet/migration/get {}` for a client that attaches mid-run, and `…/stop {}` (stop after the current machine). Drives the existing switch per machine, sequentially, with the pause after a first failure. | hub core, `attach` types | L |
| 4 | **Run record on disk** (`<data>/tailnet/migration.json`): written before each step and after each answer; on start, a step under way becomes *Not known*. | hub | M |
| 5 | **New switch order:** keep secret, switch, close, connect, **verify** (first `initialize` on the tailnet connection, 60 s), then key removal. Today Revoke runs before connecting; the single **Use Tailscale…** should use the same order. | `tailnet_switch_now` and `tailnet_switched` | M |
| 6 | **`sshKey/remove { opId, line }`** (daemon, feature `sshKeyRemove`): removes exactly that line from the user's `authorized_keys` over the live connection, refuses when it is not found exactly once, and returns `{ removed, present }`. Replaces the short Revoke session for moved targets. A new remote command: threat model update. Shipped in the same `hirdd` build as `tailnetProbe`, so every target that can move can also do this. | daemon, hub, threat model | M |
| 7 | **Same-login and node-based one-user checks before enrolling**, in the single switch too (closes gaps 2 and 4 above even without the wizard). | hub | S |
| 8 | **`previousSsh` on the target** and **`hub/tailnet/revert { opId, id }`** (release over tailnet, switch back, connect over SSH or ask for Setup), plus **Forget SSH route**. Settings schema change, migrated on load. | hub settings, core | M |
| 9 | **`hub/tailnet/reroute { opId, id, pc }`**: a WSL distro reached over SSH (its own sshd, or a `via` route) becomes `tailnet` with `wsl: { distro, user }` through its PC's node. No enrolment (the PC's `hubs.json` and secret cover it). The probe's `wsl.pcName` matches it to the PC, confirmed by the PC's HIRD listing the distro. Also the kind 2/3 choice for a distro with both. | hub | S–M |
| 9b | **Node per machine:** decide the node side (rules above), **Change node…**, and the reverse bridge `{"target":"windows"}` in the distro listener with transport field `windows: {}` (threat model: a new child the listener may run). First version (owner, 2026-12-18). A stopped distro is just offline. | daemon listener, hub, protocol | M |
| 10 | **Send hold during the switch** (queue state-changing sends to that target for the switch window), as Update now does, and the running-turn count per target for Review. | hub | S |
| 11 | **Wizard in the view controller** (`hird-core`/`hird-app`): state machine over plan, migrate and migration notifications; never blocks the UI thread, all calls async, repaint only on notifications. | `crates/hird-core` | L |
| 12 | **egui pages** (five steps, the card, Back to SSH, Remove key on rows). | egui renderer | M |
| 13 | **Android: the read-only run page**, the run card and the end-of-run notification (the phone only follows, owner 2026-12-18). | `android/` | S–M |
| 14 | **Flag built (2a); the card's dismissal not yet.** **`hub/hello` flag `tailnetMigrate`** so older hubs keep only **Use Tailscale…**; the card's dismissal in `ui_state`. | protocol, hub | S |
| 15 | **Docs:** decision file, 07-ui (Settings → Targets), 03-protocol (methods above), 02-architecture (*Getting a machine onto Tailscale*), threat model (`tailnet/probe`, `sshKey/remove`, `migration.json`), 14-android. | docs | S |

Rough total: about three to four weeks of work, in this order: 7 and 5 (they fix the single
switch now), 1 and 6 (one daemon build), 2, 8, 3 and 4, 10, 11 to 13, 9 last (WSL distros).

All of it branches on capabilities (`tailnetEnroll`, `tailnetProbe`, `sshKeyRemove`,
`tailnetMigrate`), never on a provider or a system name in UI code. The one-connection rule
holds throughout: every probe, enrolment and key removal goes over the target's existing
connection, and the only SSH session left (Setup on **Back to SSH** after the key was removed)
runs while no connection to that target exists.

## Questions, answered by the owner (2026-12-18)

Every question below is decided. Each answer follows the proposal's recommendation, except 9 (the phone only follows) and 14
(the reverse bridge is in the first version).

1. **Remove HIRD's SSH key by default?**
   *Decided (owner, 2026-12-18):* yes, ticked on Review, and only after the target answers over Tailscale, over
   the tailnet connection. **Back to SSH** then needs one sign-in.
2. **Wait for running turns to finish before moving a machine?**
   *Decided (owner, 2026-12-18):* no. The switch is safe mid-turn (turns run on in `hirdd`, everything is
   journaled and replayed), idle machines go first, and *Wait until a machine has no running
   turns* is offered unticked.
3. **Sequential or parallel?**
   *Decided (owner, 2026-12-18):* sequential, one machine at a time, pausing to ask after a failure on the first
   machine and carrying on past later failures.
4. **Where is the nudge?**
   *Decided (owner, 2026-12-18):* only a dismissible card in Settings → Targets plus the header button and the
   per-row **Use Tailscale…**. No app-wide banner and no dialog after an update.
5. **Linger off on Linux: block or warn?**
   *Decided (owner, 2026-12-18):* *Needs a fix*, not ticked by default, with the command and **Check again**;
   ticking it anyway asks once. On a headless server the listener would die with the SSH session.
6. **Keep the old SSH route for Back to SSH, and for how long?**
   *Decided (owner, 2026-12-18):* keep it (`previousSsh`) until the user presses **Forget SSH route**; it holds
   no secret, only host, user and port.
7. **Replace the per-row Use Tailscale… with the wizard?**
   *Decided (owner, 2026-12-18):* keep the button and have it open the wizard with that one target, so there is
   one flow and one wording.
8. **Remove HIRD's key over the tailnet connection (new `sshKey/remove`), or keep the short
   Revoke session before connecting?**
   *Decided (owner, 2026-12-18):* over the tailnet connection. It allows removing the key only after the move is
   proven, without a second connection to the target. It adds a remote command, which the threat
   model has to cover.
9. **Can the phone run the wizard, or only watch it?**
   *Decided (owner, 2026-12-18):* the phone **only follows**. The wizard is started and driven
   on the desktop; Android shows progress and results and changes nothing (*Android*, above).
10. **macOS targets before the macOS listener is verified?**
    *Decided (owner, 2026-12-18):* allow, with *Not checked on macOS yet* on the row, until the open item of
    tailnet-transport is verified on a Mac; then drop the note.
11. **Should the wizard ever run `tailscale up` or `loginctl enable-linger` for the user?**
    *Decided (owner, 2026-12-18):* no. It shows the command with **Copy** and **Check again**, as today. HIRD
    does not install or configure Tailscale.
12. **A distro whose PC is not a HIRD target: how does the Windows side get set up?**
    *Decided (owner, 2026-12-18):* the row says *Add ‹PC› first*, through Add machine… (OpenSSH on Windows) or,
    once it is built, the join from the machine. A later option is to install the Windows side
    through WSL interop over the distro's live connection, with the user's consent, as the
    tailnet-transport join already foresees. It is not part of the first version.
13. **Tailscale signed in on both Windows and the distro: which side is the node?**
    *Decided (owner, 2026-12-18):* Windows by default, with the distro's own Tailscale as an explicit choice on
    the machine's group. Only signed-in sides of the hub's login count, and never two nodes per
    machine.
14. **Windows behind the distro's node (`{"target":"windows"}` through interop): build it in
    the first version?** *Decided (owner, 2026-12-18): yes, in the first version.*
    A stopped distro is treated as a machine that is off: its targets, and Windows behind it,
    are *Offline*. HIRD neither wakes nor keeps it running.

## Choices made while building the move (part 2b) — *Proposed*

These fill gaps the questions above did not settle. They stand until the owner confirms or
changes them.

1. **What counts as a failure on the first machine.** Any of its targets ending *Stayed on SSH*,
   *Not known* or *Not connected yet* pauses the run, including a target that the re-probe found
   no longer *Ready*. A target that is *Offline* at its turn is *Not started* and does not pause.
2. **Moving a *Needs a fix* row anyway.** The hub moves only *Ready* and *Choose one* rows, plus
   the *Needs a fix* rows the window lists in `anyway` (the user answered *Move anyway?*). Every
   other *Needs a fix* row stays on SSH with its fixes as the reason.
3. **No separate `hub/tailnet/reroute`.** The reroute of a distro is a step of the move; moving
   one distro alone is a move of that one target (it needs its PC to be a tailnet target of this
   hub already).
4. **The notification carries the whole run** (`hub/tailnet/migration { migration? }`), small
   enough to resend on every change, and without `migration` once the run is closed, so every
   client agrees without diffing.
5. **A *Not connected yet* target that connects later** becomes *Moved* in the kept run (HIRD's
   key stays, as the switch kept it).
6. **The hold** applies to requests routed to the target (`hub/request`) that change state; reads
   still fail at once as *not connected*, as during any reconnect.

## Choices made while building the pages (part 2d) — *Proposed*

1. **The wizard takes the Targets page** while it is open (no separate window or dialog), with
   the steps in words. Closing it never stops a run.
2. **Check again re-runs the whole read-only check.** `hub/tailnet/plan` has no single-target
   form; the user's ticks stay, and the list stays on screen until the new answer arrives.
3. **Which *Needs a fix* rows can be moved anyway:** those whose every fix is a command the user
   runs (linger off, Tailscale not running or not signed in), after *Move ‹name› anyway?*. A row
   that needs **Update now**, a connection or the hub to see it on the tailnet cannot.
4. **Use Tailscale… with `only`:** opened from a row, only that target is ticked, even a PC's
   distros (they can be ticked by hand). **Move the rest** ticks only the targets the run did not
   start.
5. **Not now** stores the SSH targets of that moment (`ui_state` `tailnetCardDismissed`); the card
   comes back when an SSH target that is not in the list is added. A run's card (under way,
   finished, interrupted) is always shown, whatever **Not now** said.
6. **The phone's notification** is posted for a run that ends while the app is attached; a run
   that had already ended when the app attached posts nothing. (A move takes seconds, so it
   often starts and ends while the phone is in the background.)

**Found while testing part 2d (not fixed here).** A dev hub whose local target runs `hirdd` with
its own `HIRD_HOME` but the real `HOME` discovers the same harness sessions as the live hub
(`~/.claude`, and likely Codex and Agy) and resumes them when a mesh message or its resource
coordinator addresses them. That gave two writers on one conversation (invariant 9). In the test,
the dev hub's coordinator introduced itself into live sessions and resumed them for one turn each.
A dev or test hub on a machine that also runs a live hub needs `HOME` (or the harnesses' config
dirs) under its own temporary folder as well; the product should probably refuse to resume a
session another hub already holds.
