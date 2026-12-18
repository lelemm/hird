# Move to Tailscale: a wizard from SSH to the tailnet transport

- **Status:** Proposal (design only, nothing built). Builds on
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

**Who.** Any window or phone attached to a hub whose `hub/hello` says `tailnetMigrate` (new) and
that knows its own tailnet node. A client attached over Tailscale may run it too: every step
works over connections the hub already has, and no password is needed except for **Back to SSH**
after the key was removed, which uses the same once-only sign-in as SSH Setup (the phone gives a
key file as a path on the hub's computer, as now).

**Entry points.**

1. **Settings → Targets → SSH**, header button **Move to Tailscale…**, beside **Add…**. Shown
   whenever there is at least one SSH target. When the hub cannot say which machine it is on the
   tailnet, it is unavailable with the hub's reason, as **Add machine…** is today.
2. **A card at the top of Settings → Targets**, once, when the hub has `tailnetMigrate` and at
   least one SSH target that the last check found *Ready*: *3 SSH targets can use Tailscale
   instead. HIRD then reaches them without SSH keys.* **Move to Tailscale…** · **Not now**.
   **Not now** hides it for this hub (`ui_state`, so the phone and the window agree). It comes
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
| The hub knows its own node (`Self.ID`) | hub | whole wizard unavailable | *Tailscale is not running on the hub's computer, or not signed in.* with `tailscale up` |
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

## Android

The view controller runs the whole wizard; Android only draws it, as for every other flow.

- The same five steps as full-screen pages under **Settings → Targets**, with a back arrow at
  the top left (an arrow, not a chevron) and the step line *Step 2 of 5 · Choose*.
- Machines are cards; each target in a card is a row with a switch in place of a checkbox, and
  its state and fix under it. Commands have **Copy**.
- The Review page's key option and turn counts are the same.
- Progress shows as a list; leaving the page or the app does not stop the run (it is the hub's).
  When the run ends while the app is in the background, it posts one notification: *Move to
  Tailscale finished: 2 moved, 1 stayed on SSH.*
- **Back to SSH** after the key was removed signs in with a password, or a key file given as a
  path on the hub's computer, with the existing explanation.

```
+-------------------------------+
| <-  Move to Tailscale         |
|     Step 2 of 5 · Choose      |
|                               |
|  gaming-pc · Windows          |
|  +-------------------------+  |
|  | gaming-pc (leandro) [on]|  |
|  | Ready                   |  |
|  | Ubuntu on gaming-pc [on]|  |
|  | Through gaming-pc       |  |
|  +-------------------------+  |
|                               |
|  buildsrv · Linux             |
|  +-------------------------+  |
|  | buildsrv (ci)      [off]|  |
|  | Needs a fix             |  |
|  | Without linger, HIRD's  |  |
|  | service stops when the  |  |
|  | SSH session ends.       |  |
|  | sudo loginctl enable-   |  |
|  | linger ci        [Copy] |  |
|  |            [Check again]|  |
|  +-------------------------+  |
|                               |
|       [ Next: 2 targets ]     |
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
| 1 | **`tailnet/probe {}`** (daemon, feature `tailnetProbe`), read-only. Returns `{ tailscale: { state, node?, host?, login?, userId?, tagged }, service: { kind: systemd \| launchd \| windows \| none, linger?: on \| off \| unknown }, port47381: free \| ours \| other, hubs: [{ node, name }] (no secrets), wsl?: { distro, ownNode, pcName? }, hirdKeyLine?: present \| absent \| unknown (for a line the hub names) }`. Reuses `selfStatus` and the service code in `daemon/src/tailnet/service.ts`. | `daemon/src/tailnet/`, `hird-protocol` | M |
| 2 | **`hub/tailnet/plan {}`**: probes every connected SSH target in parallel (read-only, each on its own connection), adds the hub's checks (own node, same login, peer online, one user per machine by node, capabilities, `via`), groups by machine and returns rows with state, reason and fix. Also feeds the card. | `core/tailnet_targets.rs` (new `tailnet_migrate.rs`) | M |
| 3 | **`hub/tailnet/migrate { opId, targets[], removeKey, waitIdle }`** with `hub/tailnet/migration` notifications (per target: step, state, text), `hub/tailnet/migration/get {}` for a client that attaches mid-run, and `…/stop {}` (stop after the current machine). Drives the existing switch per machine, sequentially, with the pause after a first failure. | hub core, `attach` types | L |
| 4 | **Run record on disk** (`<data>/tailnet/migration.json`): written before each step and after each answer; on start, a step under way becomes *Not known*. | hub | M |
| 5 | **New switch order:** keep secret, switch, close, connect, **verify** (first `initialize` on the tailnet connection, 60 s), then key removal. Today Revoke runs before connecting; the single **Use Tailscale…** should use the same order. | `tailnet_switch_now` and `tailnet_switched` | M |
| 6 | **`sshKey/remove { opId, line }`** (daemon, feature `sshKeyRemove`): removes exactly that line from the user's `authorized_keys` over the live connection, refuses when it is not found exactly once, and returns `{ removed, present }`. Replaces the short Revoke session for moved targets. A new remote command: threat model update. Shipped in the same `hirdd` build as `tailnetProbe`, so every target that can move can also do this. | daemon, hub, threat model | M |
| 7 | **Same-login and node-based one-user checks before enrolling**, in the single switch too (closes gaps 2 and 4 above even without the wizard). | hub | S |
| 8 | **`previousSsh` on the target** and **`hub/tailnet/revert { opId, id }`** (release over tailnet, switch back, connect over SSH or ask for Setup), plus **Forget SSH route**. Settings schema change, migrated on load. | hub settings, core | M |
| 9 | **`hub/tailnet/reroute { opId, id, pc }`**: a WSL distro reached over SSH (its own sshd, or a `via` route) becomes `tailnet` with `wsl: { distro, user }` through its PC's node. No enrolment (the PC's `hubs.json` and secret cover it). The probe's `wsl.pcName` matches it to the PC. | hub | S–M |
| 10 | **Send hold during the switch** (queue state-changing sends to that target for the switch window), as Update now does, and the running-turn count per target for Review. | hub | S |
| 11 | **Wizard in the view controller** (`hird-core`/`hird-app`): state machine over plan, migrate and migration notifications; never blocks the UI thread, all calls async, repaint only on notifications. | `crates/hird-core` | L |
| 12 | **egui pages** (five steps, the card, Back to SSH, Remove key on rows). | egui renderer | M |
| 13 | **Android pages** and the end-of-run notification. | `android/` | M |
| 14 | **`hub/hello` flag `tailnetMigrate`** so older hubs keep only **Use Tailscale…**; the card's dismissal in `ui_state`. | protocol, hub | S |
| 15 | **Docs:** decision file, 07-ui (Settings → Targets), 03-protocol (methods above), 02-architecture (*Getting a machine onto Tailscale*), threat model (`tailnet/probe`, `sshKey/remove`, `migration.json`), 14-android. | docs | S |

Rough total: about three to four weeks of work, in this order: 7 and 5 (they fix the single
switch now), 1 and 6 (one daemon build), 2, 8, 3 and 4, 10, 11 to 13, 9 last (WSL distros).

All of it branches on capabilities (`tailnetEnroll`, `tailnetProbe`, `sshKeyRemove`,
`tailnetMigrate`), never on a provider or a system name in UI code. The one-connection rule
holds throughout: every probe, enrolment and key removal goes over the target's existing
connection, and the only SSH session left (Setup on **Back to SSH** after the key was removed)
runs while no connection to that target exists.

## Open questions for the owner

1. **Remove HIRD's SSH key by default?**
   *Recommended:* yes, ticked on Review, and only after the target answers over Tailscale, over
   the tailnet connection. **Back to SSH** then needs one sign-in.
2. **Wait for running turns to finish before moving a machine?**
   *Recommended:* no. The switch is safe mid-turn (turns run on in `hirdd`, everything is
   journaled and replayed), idle machines go first, and *Wait until a machine has no running
   turns* is offered unticked.
3. **Sequential or parallel?**
   *Recommended:* sequential, one machine at a time, pausing to ask after a failure on the first
   machine and carrying on past later failures.
4. **Where is the nudge?**
   *Recommended:* only a dismissible card in Settings → Targets plus the header button and the
   per-row **Use Tailscale…**. No app-wide banner and no dialog after an update.
5. **Linger off on Linux: block or warn?**
   *Recommended:* *Needs a fix*, not ticked by default, with the command and **Check again**;
   ticking it anyway asks once. On a headless server the listener would die with the SSH session.
6. **Keep the old SSH route for Back to SSH, and for how long?**
   *Recommended:* keep it (`previousSsh`) until the user presses **Forget SSH route**; it holds
   no secret, only host, user and port.
7. **Replace the per-row Use Tailscale… with the wizard?**
   *Recommended:* keep the button and have it open the wizard with that one target, so there is
   one flow and one wording.
8. **Remove HIRD's key over the tailnet connection (new `sshKey/remove`), or keep the short
   Revoke session before connecting?**
   *Recommended:* over the tailnet connection. It allows removing the key only after the move is
   proven, without a second connection to the target. It adds a remote command, which the threat
   model has to cover.
9. **Can the phone run the wizard, or only watch it?**
   *Recommended:* run it. Nothing in it needs a file on the phone, and the run belongs to the hub.
10. **macOS targets before the macOS listener is verified?**
    *Recommended:* allow, with *Not checked on macOS yet* on the row, until the open item of
    tailnet-transport is verified on a Mac; then drop the note.
11. **Should the wizard ever run `tailscale up` or `loginctl enable-linger` for the user?**
    *Recommended:* no. It shows the command with **Copy** and **Check again**, as today. HIRD
    does not install or configure Tailscale.
