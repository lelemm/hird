# Tailnet transport

- **Status:** Confirmed (owner, 2026-12-17). Targets on the tailnet are reached over Tailscale,
  not SSH, and an SSH session is used only briefly, to add a target. Unknown machines ask to
  join and wait for the user. The tailnet login is the trust boundary, and `hubs.json` records
  ownership only. The port is 47381. Servers outside the tailnet keep classic SSH. A hub move is
  a wizard that re-keys SSH servers from the new hub, with the old hub installing the new key
  over its live connection and sign-in as the fallback. The defects of 2026-12-17 are fixed in
  this work.

Supersedes, for machines on the user's tailnet, the SSH transport of
[02-architecture](../02-architecture.md#ssh), HIRD's key setup and Revoke
([P40](P40.md)–[P45](P45.md)), and the route preparation of a hub move ([P440](P440.md)).
Builds on [P632](P632.md) (tailnet machines as hub destinations).

## Why

Every machine the owner uses runs Tailscale. SSH does three jobs for a target today: it
authenticates, it carries bytes to `hirdd connect`, and it installs and starts `hirdd` on a
machine where nothing runs. Tailscale already does the first two. Only the third needs SSH,
and only once.

The SSH path is also where the defects of 2026-12-17 came from. A hub move carried a key
record without its key, so Setup refused ("Revoke it first") and Revoke could not run. A server
that accepts only keys could not be set up by password. The old hub's PC was turned off because
the new hub had no route to it. A Revoke and Remove deleted the target and every thread's
settled state. None of these exist when there is no key.

## The transport

A new transport kind, `tailnet`:

```json
{ "kind": "tailnet", "node": "<Tailscale stable node id>", "host": "<MagicDNS name>",
  "wsl": { "distro": "Ubuntu", "user": null } }
```

- **`hirdd` is resident.** `hirdd serve` already outlives the connection. It now also starts at
  login, by a user-level service. On Linux, a systemd user unit, with linger so it runs without
  a session; when linger is off, HIRD shows the command (`sudo loginctl enable-linger <user>`)
  and changes nothing itself, even where it could (owner, 2026-12-18). On macOS, a LaunchAgent. On Windows, a
  per-user logon task, as the hub's own start at login.
- **It listens on the tailnet only.** It binds exactly the addresses Tailscale reports for the
  machine, never a wildcard, on port 47381 (owner, 2026-12-17; beside the hub's 47380). As the
  hub's Android listener does, it asks `tailscale whois` about each connection before reading a
  byte from it.
- **The tailnet is the trust boundary** (owner, 2026-12-17). A node of the user's own login is
  trusted, and any other node is closed at once. Shared-in nodes and nodes of other users of
  the tailnet are not the user's own.
- **`hubs.json` says which hub a target belongs to; it is not a security check.**
  `~/.hird/hubs.json` holds the stable node ids of the hubs this machine serves. It exists
  because one tailnet may run more than one hub, and two hubs must not both drive a target
  without the user knowing. A hub of the same login that is not listed gets an answer naming the
  hub the target belongs to. It does not get the stream, and it can offer the user to add the
  machine (the join below, or the short session).
- **After that the stream is today's stream.** An accepted connection is exactly what
  `hirdd connect` serves over stdio now: the same frames and the same `initialize` handshake.
  The connection still opens no side channel (invariant 1).
- **One machine, one listener, several targets.** A Windows PC and its WSL distros are
  separate targets, but they share the PC's one Tailscale node and its addresses. Under WSL2 NAT
  a distro has no tailnet address. Under mirrored networking it sees the same addresses as
  Windows. So only the Windows side listens on 47381. Every connection starts with a header
  naming the target on that machine: `{"target": "host"}` or
  `{"target": {"wsl": {"distro": "Ubuntu", "user": null}}}`. For a WSL target, the Windows
  `hirdd` runs `wsl.exe -d <distro> [-u <user>] --` with stage 0 and bridges it. That is one TCP
  connection and one `wsl.exe` per WSL target, as the WSL transport has now. The transport's
  `node` is the PC's node for all of them, and its `wsl` field tells them apart.
- **A distro that runs its own Tailscale is its own machine.** It has its own node and is a
  plain Linux target. A `hirdd` inside WSL listens only when its own Tailscale node is up, so it
  never competes with the Windows side for the mirrored addresses.
  When that distro is the PC's node, the PC's Windows is a target behind it (owner,
  2026-12-18): transport `windows: {}`, header `{"target": "windows"}`, and the distro's
  listener runs the Windows HIRD's `hird.exe local-daemon` through WSL interop — one TCP
  connection, one interop child, nothing listening on Windows
  ([02](../02-architecture.md#tailnet), [wizard](../design/ssh-to-tailnet-wizard.md)).
- **Joining from inside WSL.** A join from a distro reaches the hub through the PC's node, so
  `whois` names the PC, and the request names the distro. If the Windows side does not run HIRD
  yet, the request says so: approving it first installs the Windows side, through WSL interop
  with the user's consent, or else asks the user to install HIRD on Windows.
- **Updates travel on the connection.** A newer `hirdd` is sent over the live stream and taken
  over by the existing hand-over (highest build wins). Stage 0 no longer runs on every
  connection.
- **The hub dials.** The hub resolves `node` to its current Tailscale address from
  `tailscale status --json`, and `host` is only for display. A machine that is offline on the
  tailnet is shown as offline, with no SSH fallback.

## Adding a target

**Add a machine** lists the online machines of the user's own tailnet login, as
[P632](P632.md) does. Choosing one runs **one short SSH session**:

1. **Sign in, once.** Whatever works without HIRD keeping anything: Tailscale SSH (no
   credentials), the user's own `ssh` setup (agent, keys, `~/.ssh/config`), a password, or a key
   file. The password and passphrase are used once in memory, as now (invariant 12). The host
   key comes from the tailnet's `sshHostKeys` when it advertises them. Otherwise the user
   confirms its fingerprint, and the confirmation lasts only for this session.
2. **Install.** Stage 0 installs the runtime and `hirdd`, writes this hub's node id into
   `~/.hird/hubs.json`, and installs and starts the service.
3. **Disconnect.** The hub then connects over the tailnet. Nothing was added to
   `authorized_keys`, so there is nothing to revoke.

Adding a target never needs a key on any machine.

### Joining from the machine (owner, 2026-12-17)

A machine can also ask to join, with no SSH at all. This is how a Windows PC without OpenSSH
Server, or any machine the user is sitting at, is added.

1. **The user installs HIRD on the machine** and points it at the hub: an install command the
   hub shows (it carries the hub's MagicDNS name), or the hub picked from the tailnet in the
   installer.
2. **Its `hirdd` knocks on the hub** at the hub's Tailscale listener (47380), with a join
   request: machine name, system, user, and the `hirdd` build.
3. **The hub checks who is knocking with `tailscale whois`.** Only a node of the hub's own login
   is heard; any other connection is closed at once, as the attach listener already does. A
   node that is already a target, or one the user denied, gets its answer at once and opens no
   new request.
4. **The request waits in standby.** It is journaled before anything else happens to it, and it
   is shown in the window and on Android as *‹machine› (‹user›, ‹system›) wants to be a target —
   Approve · Deny*. HIRD never approves, denies or drops it on its own, and it does not expire
   (invariant 8, by analogy). The knocking `hirdd` keeps one connection open and waits; if that
   connection drops, the request stays and the machine knocks again later.
5. **Approve.** On the waiting connection, the hub sends its node id. The machine writes it into
   `hubs.json` and answers. The hub saves a `tailnet` target for it and dials it as usual. The
   knock connection then ends: it is never the target's stream.
6. **Deny.** The hub records the node as denied. The machine is told so, stops knocking, and
   shows that the hub refused it. The denied node can be cleared in Settings → Targets.

The knock is a separate, small protocol on the attach listener: one request, one answer, and no
attach methods. A knocking node gets nothing from the hub but its own request's state.

**Removing a target** asks its `hirdd`, over the live connection, to drop this hub from
`hubs.json`, and offers to uninstall the service. It no longer deletes the threads' view state
(settled, pinned, muted) in the hub. That state is kept by target id and comes back if the same
machine is added again (defect 4 below).

## Moving the hub: a wizard (owner, 2026-12-17)

**Transfer hub to…** becomes a wizard. It lists every target with what the move does to it, and
it does not hand over until each one is ready or the user says to leave it behind. Each step
shows its state, and an uncertain outcome is shown, never re-sent (invariant 10).

1. **Choose the destination.** Eligibility and warnings are as now ([P408](P408.md),
   [P409](P409.md)).
2. **Tailnet targets.** The old hub sends each connected one an operation (with an op id,
   journaled) to add the new hub's node id to `hubs.json`. A target that is offline is listed as
   *Waiting*. The user can wait for it, or leave it for the new hub, which then asks for it as a
   join (above).
3. **The old hub's own PC becomes a `tailnet` target.** The old hub is local to that PC, so it
   installs the service there and authorises the new hub directly. Its threads stay under the
   same target id, and nothing is turned off (defect 7).
4. **Classic SSH targets get new keys from the new hub. No key is copied.** For each one, the
   new hub generates its own key.
   - **While the old hub is connected to the server**, the old hub appends the new public key
     to `authorized_keys` over that live connection. The proof login is then made from the new
     hub. The user types nothing, and this works for a server that accepts only keys.
   - **When the server is offline, or the old hub cannot add the line**, the user signs in from
     the new hub (password, own setup, or key file). This is the same Setup as adding the
     server.
   - **Once the new key works**, the new hub removes the old hub's line over its own
     connection, and the old key is deleted with the old hub. Each server ends with exactly one
     HIRD line.
5. **Review.** The wizard shows each target as *Ready*, *Waiting*, or *Left behind* (with why).
   **Move** hands over only after the user confirms this list.

No keys, `known_hosts` or SSH routes are copied. The [P440](P440.md) jump setup and
`transfer_routes` go away.

## The window

The desktop window attaches to a hub on another machine over the tailnet, as Android does, in
place of `ssh … hird hub-bridge`. This is the second phase; the target transport comes first.

## Existing SSH targets

While the old SSH connection is still up, the hub installs the service and authorises itself
(`tailnet/enroll`, with the target's new secret: [tailnet-hub-secret](tailnet-hub-secret.md)).
It switches only a machine of the hub's own Tailscale login, and only one host user per machine,
checked by node. Otherwise it undoes the enrolment over the same connection. It then switches the
target to `tailnet`, closes the SSH connection and connects over Tailscale. HIRD's own key goes
only once the target answers there, removed by its `hirdd` over that connection
(`sshKey/remove`), so no SSH session is ever open beside the tailnet connection (invariant 1) and a
target that does not answer keeps its way back over SSH. The built order is enrol → check →
switch → close → connect → remove the key (owner, 2026-12-18, from the review of the migration
wizard). A `hirdd` without `sshKeyRemove` keeps the earlier order: enrol → switch → close →
Revoke in its own short SSH session → connect. Each step is an explicit user action, shown with
what it will do, and recorded so that one the hub's stop cut short is shown afterwards. The
target id, threads and view state stay the same.

## Defects found on 2026-12-17, fixed in this work

1. **A key record without its key blocked Setup.** It travelled in a hub move without the key
   (fixed on `ssh-key-missing`: Setup refuses only when the key is present).
2. **A hub move carried HIRD's keys only for servers a target used.** A move now copies no
   keys at all and re-keys each server from the new hub (*Moving the hub*, step 4). The interim
   copy-all fix on `ssh-key-missing` stays until the move wizard is built (confirmed by the
   owner, 2026-12-18) and is removed with that change.
3. **The UI had no way to change a target's route.** *"Turn it back on, or set a route to it"*
   pointed at a missing action, so the user removed and re-added the target. The fix is **Change
   route** in the target's row, using `hub/targets/update`.
4. **Removing a target silently deleted its threads' settled, pinned and muted state**
   (`thread_view`). It is now kept by target id, and the Remove dialog says what it removes.
5. **A server that refuses passwords got a vague error.** The Sign in dialog now says the server
   accepts only keys and offers the user's own setup or a key file.
6. **Revoke and Remove ran together and lost the target.** Revoke no longer removes the target,
   and Remove keeps the view state (4).
7. **A hub move turned off the old hub's own PC.** See *Moving the hub*, step 2.
8. **Stale entries survive moves.** These include a disabled duplicate `local` target and a
   target left `enabled` while also flagged `movedUnreachable` and `signInAgain`. A move now
   leaves no such entries, and the hub reconciles them on start.

## Trust boundaries

([threat model](../threat-model.md) to be updated with the code)

- **A new listener on every target**, on Tailscale addresses only, authorised by
  `tailscale whois`: only the user's own login gets in. Whoever controls one of the user's
  nodes can drive the target, as they can already reach the hub's attach port today.
  `hubs.json` only keeps two hubs from both driving it.
- **HIRD stores no SSH key and changes no `authorized_keys`.** The one SSH session per added
  target uses the user's own access, used once.
- **`hubs.json` changes only** through the short setup session, an approved join, or an
  operation sent by an already authorised hub.
- **Join requests reach the hub's attach listener**, from nodes of the hub's own login only. They
  can make a request appear and nothing else. A target exists only after the user approves it.

## Invariants affected

- **1 (one connection):** it still holds. The add session runs only while no live connection
  exists, as SSH Setup does today.
- **12 (passwords and keys):** HIRD keeps no SSH key for tailnet targets.
- **14 (the hub owns the connections):** it still holds.

The wording of these invariants in `CLAUDE.md` is updated when this is confirmed.

## Servers outside the tailnet (owner, 2026-12-17)

They keep the classic SSH transport: HIRD's own key, the host key confirmed and kept, Setup
and Revoke. Once the move wizard is built, a hub move does not copy those keys. It re-keys each
server from the new hub (*Moving the hub*, step 4), so the new hub never depends on files it did
not make. Until then the interim copy of HIRD's own keys stays (confirmed by the owner,
2026-12-18).

## Open

- **To verify against the installed tools:** `tailscale whois` and `status --json` on Windows,
  and binding Tailscale addresses from a user process on macOS.
