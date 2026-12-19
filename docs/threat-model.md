# Threat model

This file is read by the automated security review on every pull request and by people
reviewing a change. It states what HIRD protects, from whom, where the trust boundaries are, and
the rules a change must keep. The design details live in the linked documents; where this file
and a design document disagree, the design document is the specification and this file must be
corrected in the same change.

A finding is worth reporting when a change lets a party in the [actors](#actors) table do
something its row says it cannot, or breaks one of the [rules](#rules-a-change-must-keep).
Accepted risks are listed at the end and are not findings.

## What HIRD is, for security purposes

HIRD drives coding agents (Codex, Claude Code, Antigravity) that already run with the user's own privileges
on the user's own machines. Agents can run shell commands, read and write files, and reach the
network as that user. **HIRD does not sandbox agents and does not try to.** What HIRD adds, and
must not weaken, is:

- the way the user reaches those machines (hub, window, phone, SSH, WSL);
- the user's control over agents (approvals, questions, modes, stop);
- the honesty of what the user and the agents are shown (who said what, what was approved);
- the integrity of what HIRD installs and updates on each machine.

Processes ([02 Architecture](02-architecture.md#processes)):

| Process | Runs on | Talks to |
| --- | --- | --- |
| `hird` (window) | the host | the hub, over the attach protocol only |
| `hird hub` | the host (or a Linux / WSL machine after a [move](15-hub-transfer.md)) | every target over one stream each; windows and phones over the attach protocol |
| `hirdd` | each target (a user on a machine) | the hub over that one stream; the Codex daemon, Claude Agent SDK, and `agy acp` stdio subprocess; MCP bridges and external dialog clients over local sockets |
| `hirdd search-indexer` | each search-capable target | parent `hirdd` over inherited IPC, Claude SDK for local history reads |
| `hirdd mcp` bridge | each target, started by a harness per thread | `hirdd`, over its local socket, with the thread's attachment ticket |
| Android app | the user's phone | one or more hubs, over Tailscale |

## Assets

| Asset | Where | Why it matters |
| --- | --- | --- |
| Code execution as the user on each target | every target | Whoever can start a turn, answer an approval or open a terminal runs code as that user. |
| HIRD's generated SSH private keys | host `<data>/ssh/keys/<server>/` (user-only); copied on a hub move | Password-less login to the user's servers. |
| Harness credentials (Codex, Claude Code logins, `gh` / `az` logins) | each target, owned by those tools | HIRD must never copy, store, return or log them. Two exceptions read one, hold it for a single use and discard it: the Claude voice fallback (P390), for one handshake, and Create project's clone (P615), for one `git clone` on the same target. |
| Transcripts, journals, search indexes, uploads, drafts, the host cache and startup snapshot | targets and host | May contain source code, secrets pasted by the user, customer data. |
| Pending approvals and questions | `hirdd` journal | Answering one is the user's decision; a forged or auto answer is code execution. |
| Agent identity (`from` on mesh messages, `spawnedBy`) | stamped by `hirdd` | A parent's messages act for the user (P442); forging that identity is privilege escalation. |
| Release artefacts and `manifest.json` | GitHub releases, the updater, stage 0 | What runs on every machine after an update. |
| Entra sign-in for RDP (P693) | Target and hub memory | The hub holds the PoP private key. The target redeems the authorization code for one key-bound token. The code, verifier, token and nonce must stay out of logs, journals and caches. |
| The pinned runtime checksums | compiled into HIRD (`hird-transport/src/runtime.rs`) | Decide which Node.js binary runs `hirdd` on a target. |

## Actors

| Actor | Trust | Can | Must not be able to |
| --- | --- | --- | --- |
| The user, at a window or phone attached to their hub | Full | Everything HIRD offers. | — |
| A device of the **same** Tailscale login | Same as the user (by design) | Attach to the hub over TCP 47380 when `tailscaleAttach` is on; request a hub update. | `hub/shutdown`, change `always` / `idleExitSecs` (`remote_not_allowed`). |
| Another Tailscale user, a shared-in or tagged node | None | Nothing. | Reach any attach method; the hub closes the connection before reading a byte. |
| Another local OS user on the host or a target | None | Nothing beyond what the OS grants. | Connect to the hub socket, `hirdd`'s socket, the MCP bridge socket or the external-dialog channel; read HIRD's data, keys, uploads or snapshot. |
| Any local process of the **same** OS user | Same as the user | Use loopback preview proxies and forwards while they are open (accepted, below). | — (the OS user boundary is the boundary). |
| A coding agent (any thread) | **Untrusted input**, acting only as itself | Call the `hird` MCP tools with its own ticket; message, spawn, read threads, stop its **own** workers. | Act as another thread; forge `from`; answer an approval or question meant for the user; be presented to another agent as the user; approve or merge a PR; raise its worker's permission tier above its own. |
| A worker's verified direct parent | Acts for the user **in the task it gave** (P442) | Instruct the worker; decide a HIRD-identified delegated plan exit (`decide_worker_plan`). | Answer the worker's ordinary approvals, questions, forms or logins. |
| Content an agent produces or reads (web pages, files, tool output, markdown, HTML artifacts, PR comments) | **Untrusted** | Be displayed. | Trigger network fetches, navigation or script execution without the user's explicit action; escape an isolated HTML tab. |
| An external-dialog integrator ([16](16-external-dialogs.md)) | Same OS user as `hirdd` | Register a channel and show dialogs; receive results only for its own channel. | Read other channels' results; reach any other `hirdd` method through that socket. |
| An SSH server the user added | Trusted only after host-key confirmation | Run `hirdd` for that user. | Be silently swapped: an unknown or changed host key fails. |
| The network between host and targets, the phone's network | Hostile | — | Read or alter traffic: all of it rides SSH, WSL's local channel or Tailscale. |
| GitHub releases, nodejs.org | Trusted for availability, verified for content | Serve artefacts. | Get an artefact installed that does not match `manifest.json` (size, SHA-256) or the pinned runtime checksum. |

## Trust boundaries and entry points

Review any change that touches one of these with the matching rules below.

1. **Attach protocol** (`crates/hird-hub`, `hird-core` client, `hird-protocol`): user-only Unix
   socket (`0600` in a `0700` directory) or a named pipe restricted to the current user; optional
   TCP on Tailscale addresses only, with the `tailscale whois` login check before any read. After
   `hub/hello` agrees, frames may arrive compressed (`0x03`, P616): decompression is bounded
   (see *Compressed frames* below).
   `hub/ping` (P618) is the one method answered before the hello, with `{}` and nothing else;
   over TCP it is reachable only after the login check. A `viewLease` repeated in a later hello
   ends the dictations of the earlier connection that gave it; the lease is the window's own
   run id, and every attach is the same user, so this cannot reach another user's work.
   The hub decodes a window's dictation audio (Opus with the pure-Rust `opus-pure` crate, or
   IMA ADPCM) before forwarding it: input from the user's own window, bounded by credit, and a
   packet that does not decode ends that dictation. `op/settle` reads the target's operation
   log and fences an unknown `opId`; it never runs an operation.
2. **HIRD protocol, hub ↔ `hirdd`** (`hird-protocol`, `daemon/`): one stream per target over
   the local process, `ssh`, or `wsl.exe`. Frames are size-limited; versions are negotiated once
   in `initialize` ([03](03-protocol.md), [09](09-compatibility.md)). Negotiated
   compression (`0x03`) is bounded the same way.
3. **`hirdd`'s local sockets**: the serving socket and the MCP bridge (user-only, `0600`), the
   external-dialog channel (`~/.hird/run/channel.sock`, `0600`; on Windows the per-user pipe).
4. **MCP tools** (`daemon/` mesh and tool handlers): every call is authenticated by the
   thread's attachment ticket, and for Codex also by the thread id in the call metadata.
   For Antigravity (`agy acp`), `hirdd` auto-approves ACP `session/request_permission`
   strictly for `call_mcp_tool` targeting HIRD's own `hird` server when the mesh is attached
   to that session (parity with Codex `default_tools_approval_mode: "approve"` and Claude
   `allowedTools: ["mcp__hird"]`), because HIRD's Agents policy and `meshPermission` gate
   those calls inside `hirdd`. All other AGY tool permissions always reach the user.
5. **Stage 0 and bootstrap** (`hird-transport`): a shell loader passed through the target
   user's login shell, then `GET`/`PUT runtime` with a pinned SHA-256.
6. **SSH setup and Revoke** (`hird-transport/src/ssh.rs`, hub setup flow): `SSH_ASKPASS` through
   a one-shot user-only socket, host-key confirmation, `authorized_keys` edits.
7. **Updater and installers** (`hird-app` updater, `scripts/make-manifest.mjs`,
   `installer/`, Android `Updates.kt`): download, verify against `manifest.json`, install,
   roll back.
8. **Preview tunnels and the browser host** (`hirdd` `tunnel/*`, hub `hub/preview/*`,
   `hird-preview`, CEF, Android WebView): SOCKS5 and forwards on `127.0.0.1`; isolated HTML tabs.
9. **File view, terminal, uploads** (`fs/*`, `git/fileDiff`, terminal methods, upload store).
10. **Rendering untrusted content** in egui and on Android (markdown, images, artifacts,
    themes from `import_theme`, project icons).
11. **Hub transfer** ([15](15-hub-transfer.md)): copies `hub.json`, HIRD's keys and
    `known_hosts` to another machine; WSL service install with `wsl.exe -u root`.
12. **Forge tools** (`pr_*`): run `gh` / `az` with the target's existing login. An explicit
    `cwd` must resolve by Git to a worktree with the same canonical Git common directory as
    the authenticated caller's repository; missing and unrelated paths fail before forge
    operations, without fallback. Paths are arguments to Git, not shell commands. The selected
    context is used throughout the call, including push and PR creation; it grants no access
    to other repositories. Only a successful `pr_create` changes the calling thread — where it
    is listed, as `set_worktree` would — and never its working directory or any other thread.
13. **CI and release workflows** (`.github/workflows/`): build the release artefacts and sign the Android APK.
14. **Project clone** (`project/clone`, `daemon/src/forge/clone.ts`, P615): clones a URL the
    user typed into a folder on the target, then makes it a project. For a GitHub or Azure
    DevOps HTTPS URL it reads the target's `gh auth token` or an `az` access token and hands it
    to that one `git clone`. The URL is read once and strictly (`strictHttps`): the host the
    forge is told from, the header's scope and the host git connects to must be identical, and
    a URL with a query, fragment, port, password, backslash or whitespace — or plain `http://`
    — gets no token. The URL is passed after `--`, so it cannot be read as a git option.
15. **Browser on the target** (P622, P638; `hirdd`'s side built, the cast not yet;
    [11](11-preview.md#browser-on-the-target)): HIRD's browser extension, in the profiles of the
    user's own Chromium-family browsers on the target that the user paired, dials `hirdd` on
    loopback and lets it drive tabs through `chrome.debugger`. New with it: **a loopback
    listener** in `hirdd`; **an artefact HIRD ships that runs inside the user's browser** with
    the `debugger` permission; a per-profile pairing secret on disk; agents driving a signed-in
    browser profile with no client attached; read-only history search for the user's own
    address field (P737). With P748 **the hub decodes the cast's JPEG frames** from `hirdd`,
    and with `cast-lossless-at-rest` a settled page's PNG frame (the `image` crate, JPEG and PNG
    only, on a thread of its own, sizes capped at 8192 × 8192; an undecodable
    frame changes nothing) and re-encodes them as desktop pictures to the one window that
    started the cast (`hub/targetBrowser/pictures` refuses any other client).
16. **Schedules** (*Proposed*, P627, built in slices — days and an hour, `propose_schedule`, and forge events on GitHub; [07](07-ui.md#schedules-tab)): a prompt the
    user saved starts a turn on a target with nobody present, at a time or on a forge event
    that `hirdd` reads with the target's `gh` / `az` login. An agent can propose one through a
    new MCP tool, `propose_schedule`; the user saves it.
17. **Harness maintenance** (*Proposed*, P633, built): on the user's click `hirdd` runs a
    harness's own sign-in, updater and daemon restart (`providerInstance/maintain`,
    `providerInstance/signInCode`).
18. **Tailnet machines as hub candidates** (*Proposed*, P632, built): the hub reads
    `tailscale status --json` on its own computer and lists the other machines of its own
    Tailscale login (online, untagged, not shared in, Linux or Windows) in
    `hub/transfer/candidates`; choosing one only fills **Add an SSH connection**. No new
    listener, session or command reaches the machine until the user runs the SSH setup.
15. **Remote desktop** ([18](18-desktop.md), P690–P699): `desktop/endpoints` and `desktop/probe`
    make short TCP connections from the target to the host and port asked (an X.224 request per
    method and a TLS handshake, no credentials). The RDP session runs **in the hub**
    (`hird-rdp`, IronRDP), which parses everything the RDP server sends, over one opaque
    `tunnel/open`; clients get decoded pictures (zstd-compressed RGBA rectangles) and send input and sign-in answers over
    the attach protocol (`hub/desktop/*`). When a server requires Entra and the target can host the page,
    `desktop/entraSignIn` runs Windows' own `powershell.exe` with a script on its standard
    input, which loads the WebView2 SDK that `hirdd` downloaded into `%LOCALAPPDATA%\HIRD` at a
    pinned SHA-256, and redeems the sign-in code on the target. Certificate pins, remembered
    choices and typed addresses are in the hub's `<data>/desktop/servers.json`.
19. **Cloning a project for a worker** (cross-machine-projects, `daemon/src/mesh/clone-jobs.ts`
    on the caller's target, `daemon/src/forge/mesh-clone.ts` on the destination): **an agent can
    make HIRD write a repository on another machine, and move repository bytes between
    targets.** `spawn_thread` onto a machine that lacks the caller's project asks that machine,
    through the hub (`mesh/query` `cloneCheck` / `cloneStart` / `cloneChunk` / `cloneStatus`),
    to clone it into its **projects folder** (`target/projectsFolder`, a target setting), and
    when that machine cannot reach `origin` with its own sign-in, the caller's `hirdd` runs
    `git bundle create --all` of its checkout and sends the bundle in chunks of at most 96 KiB
    through the hub, over the connections that already exist.

## Rules a change must keep

Each rule names the invariant in [`CLAUDE.md`](../CLAUDE.md) or the decision it comes from.
A change that breaks one is a finding unless the same change adds a decision that replaces it.

### Network exposure

- `hirdd` listens on TCP only for the browser extension (P638, the owner's decision of
  2026-12-12; built in `daemon/src/browser/bridge.ts`): on **127.0.0.1 and ::1 only, never
  another address**, only while a browser profile is paired or a pairing code is waiting, and it
  accepts a connection only from the extension's `chrome-extension://<id>` origin and then only
  with the pairing secret (mutual HMAC, `hirdd` first). A change that binds it anywhere else, or
  accepts a connection without both, is a finding. What an unproven connection can cost is
  bounded: at most four prove themselves at once (more are refused at the upgrade), each has
  15 s, a message before the proof may be 16 KiB, and any message 32 MiB. Any other `hirdd`
  listener stays forbidden, except the tailnet listener below.
- **`hirdd`'s tailnet listener ([tailnet-transport](decisions/tailnet-transport.md)).** `hirdd
  listen` (`daemon/src/tailnet/listener.ts`) listens on port 47381, **only on the addresses
  `tailscale status` reports for the machine** (`Self.TailscaleIPs`), never a wildcard or LAN
  address. It re-checks them at least every 30 s. Inside WSL it listens only when the distro
  runs its own Tailscale node: the distro's Linux `tailscale` CLI, never Windows'
  `tailscale.exe` through interop, pinned with `--socket` to the distro's own `tailscaled`
  socket. Otherwise the Windows side owns the PC's addresses and the distro listens nowhere. It runs `tailscale whois` on each
  connection before reading a byte and accepts only the **same login** as the machine's own
  (case-insensitive) on an **untagged** node. Shared-in nodes, tagged nodes, other users and
  peers whois cannot name are closed at once with no reply. What an unproven connection can
  cost is bounded. At most 8 are checked at once and more are closed. Whois has 10 s. The header
  has 15 s and at most 16 KiB. The hub's identity is taken from whois (`Node.StableID`), never
  from the client. `~/.hird/hubs.json` names the hubs the machine serves. A same-login hub that
  is not listed is told which hub owns the target (`notOwner`, with the hubs' names) and is
  given no stream. This is ownership between the user's own hubs, not a security check. The
  header names the target and carries stage 0's `HIRD_` variables. It is validated strictly:
  names match `^HIRD_[A-Z0-9_]+$`, values hold no newline or `'`, there are at most 64 entries,
  and a distro or user is non-empty, has no control characters and does not start with `-`.
  The listener spawns exactly one child per connection, with no shell in between: stage 0
  (`sh -c 'eval "$(dd …)"'`) on Linux and macOS, `wsl.exe -d <distro> [-u <user>] --exec sh -c
  <stage 0>` for a WSL target on Windows, its own `hirdd connect` for the Windows host, or, in a
  WSL distro with its own node and for the header target `"windows"` only, the PC's Windows HIRD
  (`hird.exe local-daemon`) through WSL interop. It runs nothing else the header names. Whoever
  passes whois and `hubs.json` gets the same shell a stage 0 over SSH gets, which is the accepted
  consequence of the tailnet login being the trust boundary.
  - **Windows behind the distro's node (`"target":"windows"`).** A new child the distro's
    listener may run, and so a new reach: a hub that proves the distro node's secret gets the
    Windows HIRD's `hirdd` too, **as the Windows user who started the distro** (interop runs
    Windows programs as that user). That is the same user and the same `hirdd` a hub inside
    this PC's WSL already reaches through `windowsInterop`, and the same trust as the distro's
    own stage 0: anyone with a shell in the distro can already run Windows programs through
    interop. Nothing new listens on Windows, and nothing reaches Windows unless interop is on.
    The target is the literal string `"windows"` (no path, program or argument comes from the
    header). Only after the hub's proof matched, the listener reads interop's state from
    `/proc/sys/fs/binfmt_misc/WSLInterop` (or `-late`), runs `cmd.exe /d /c "chcp 65001>nul &
    reg.exe query <fixed key> /v InstallLocation"` (Windows' own `System32\cmd.exe` via `wslpath`,
    else the one on `PATH`; the line is a constant) for Windows Setup's `InstallLocation` of HIRD
    under the user's `HKCU`, converts it with `wslpath -u`, and runs that folder's `hird.exe
    local-daemon` if the file exists. Whoever can write that `HKCU` key or the install folder
    is already that Windows user, so the lookup trusts nothing the user does not own. The
    header's `HIRD_` variables reach the Windows process through `WSLENV`, under the same rules
    as for stage 0.
  `hubs.json` changes only through the add session, an approved join, or an operation from a
  hub it already lists.
- **The per-target secret ([tailnet-hub-secret](decisions/tailnet-hub-secret.md)).** `whois`
  names a machine, not an OS user. Before stage 0, both sides prove a secret that HIRD
  generated at enrolment, with HMAC-SHA256 over both nonces and both node ids. The listener
  proves first. This shuts out another local user who holds port 47381 on the target while
  `hirdd listen` is down, and another account or container on the hub's PC. The secret is
  `0600` on both ends and never crosses the network after enrolment. A target or entry without
  a secret does not connect, and nothing falls back to the login-only check. There is one secret
  per hub and machine, shared by the machine's targets; removing the machine's last target
  deletes it on the hub (`hub/targets/remove`, `hub/tailnet/remove`), so a move never carries it
  and a machine that comes back must be enrolled again. The proofs are not bound to the TCP connection: see the
  accepted relay risk below.
- **The listener's user service (`tailnet/enroll`, `daemon/src/tailnet/service.ts`).** Enrol
  and release are op-id requests on a connection the hub already has. They install nothing
  that needs root and open no listener beyond `hirdd listen` above. They write, all owned by
  the user: `hubs.json`; the launcher `$HIRD_HOME/bin/hird-listen` (`0700` in `0700`), which
  runs only `hirdd listen` from `$HIRD_HOME/daemon/<build>/hirdd.mjs` (build names checked as
  stage 0 checks them) with the runtime recorded at enrol; the systemd user unit
  `~/.config/systemd/user/hird-listen.service`, the Windows Run value `HIRD listener` under
  `HKCU`, or the LaunchAgent `~/Library/LaunchAgents/dev.hird.listen.plist`; `listen.json`
  (`0600`: pid, build, bound addresses) and, on Windows and macOS, `listen.log`. Who can write
  `$HIRD_HOME/daemon` can already run code as the user through stage 0, so the launcher picking
  the newest build there adds no new authority. HIRD never runs `loginctl enable-linger` (owner,
  2026-12-18): when linger is off, the result carries the command for the user to run. Anything
  that needs an administrator is returned to the user as a command, never run. The listener exits for a newer build only while no
  connection is active, and on Windows it hands its port over only after the newer build has
  bound.
- **The hub's side of a tailnet target** (`hird_transport::tailnet`). The hub dials only the
  addresses its own Tailscale reports for the target's stable node id, and never a machine
  Tailscale says is offline; `host` is never dialled. It sends no credential: it proves the
  target's secret, and checks the listener's proof before it sends anything else (a target it
  has no secret for is not dialled). The secret is read from `<data>/tailnet/secrets.json`
  (`0600` in `0700`) and appears nowhere else on the hub. Its header carries
  only `HIRD_[A-Z0-9_]+` variables whose values have no line break or single quote, at most
  16 KiB. It reads at most 16 KiB of answer, within 15 s, before anything else, and a refusal
  fails the attempt with the listener's sentence; nothing is retried outside the supervisor's
  backoff.
- **Use Tailscale, Add machine and tailnet Remove (`hub/tailnet/*`).** Window → hub methods
  over the local attach (and from a same-login Tailscale client, as every target method is).
  They act only on targets and machines the hub already knows: a switch only on a connected SSH
  target whose `hirdd` has `tailnetEnroll`, a remove only on a `tailnet` target, an add only
  after the user confirmed the host key the hub read with `hub/ssh/reach`. Each carries an
  operation id and is never re-sent; a dropped answer is reported as unknown.
  - **The add session** is one SSH session to a machine of the hub's own login, while no live
    connection to it exists (invariant 1). It signs in with Tailscale SSH or the user's own
    `ssh` setup (`BatchMode`, so it never prompts), or once with a password or key file through
    the askpass helper, which is wiped when the sign-in ends. Over it the hub runs stage 0 (which
    may install the runtime and `hirdd`, exactly as an SSH target's first connection does),
    `hirdd connect`, `initialize` and `tailnet/enroll` — nothing else — and closes it. It can
    therefore do on the machine what any SSH target's connection can, for the length of the
    session. **Nothing of it is persisted on the hub**: no key is generated, no line is written
    to `authorized_keys`, no SSH record is made; only the confirmed host key goes into HIRD's
    own `known_hosts`, as for SSH Setup, and, only once the target is added, its tailnet secret in
    `<data>/tailnet/secrets.json`. On the machine, `tailnet/enroll` writes this hub's node id and
    the secret into `~/.hird/hubs.json` and installs the user service, as the decision says.
    `tailnet/enroll` and `hub/tailnet/add` are secret methods (never compressed).
  - **The switch** runs `tailnet/enroll` over the target's existing connection, and switches
    only a machine of the hub's own Tailscale login (otherwise it undoes the enrolment with
    `tailnet/release` over the same connection). HIRD's own key (only that line) then goes in
    one of two ways. With `sshKeyRemove`, once the target answered over Tailscale, by
    **`sshKey/remove`** over that connection (below). With an older `hirdd`, by Revoke in a short
    SSH session once the SSH connection is closed and before the Tailscale one opens. If removal
    fails, the record and the key stay and the user is shown the line, as with Revoke.
  - **`sshKey/remove { opId, key, id }`** (`daemon/src/tailnet/ssh-key.ts`) is a new remote
    command a hub can send any target whose `hirdd` advertises `sshKeyRemove`. It edits the
    user's `~/.ssh/authorized_keys`, which the hub could already do through stage 0, so it
    grants a hub nothing new. It is narrow on purpose. It removes only lines holding exactly
    the given key, and only when HIRD's own record of installing it (`~/.hird/ssh/<id>`, `id`
    restricted to `[A-Za-z0-9._-]`) names that key, so it never removes a key HIRD did not add
    (invariant 12). It never rewrites, reorders or removes another line, and it replaces the
    file through a `0600` temporary file. It carries no secret: the key is the public half.
    While HIRD's key stays on a switched server (the target did not answer in time, or the
    removal failed or was cut short), the server's record names the tailnet target. A later
    Revoke then sends `sshKey/remove` over that target's live connection, or refuses when it is
    not connected. It never signs in over SSH beside the tailnet connection (invariant 1).
  - **`tailnet/probe { key? }`** (`daemon/src/tailnet/probe.ts`, feature `tailnetProbe`) is a new
    read-only remote command a hub can send any target whose `hirdd` advertises it, over the
    target's existing connection (the **Move to Tailscale** check, `hub/tailnet/plan`). It writes
    nothing and starts no service; it never turns linger on. It runs read-only programs:
    `tailscale status --json` (in WSL only the distro's own CLI pinned to its own socket, never
    `tailscale.exe`), `systemctl --user show-environment`, `loginctl show-user`, `systemctl
    is-enabled tailscaled`, `wslinfo --networking-mode`, `hostname.exe` through WSL interop, and
    `ss -Hltnp` for port 47381. Its one side effect is a **test bind** of TCP 47381 on the
    machine's own Tailscale addresses (`Self.TailscaleIPs`, never a wildcard), closed as soon as
    it succeeds; it accepts nothing on it. It skips the bind while HIRD's listener runs. It
    returns `hubs.json`'s hub nodes and names, never their secrets, and, when the hub names a
    public key blob, whether that blob is in `authorized_keys` (yes or no, never the file). What
    it reveals (Tailscale login and node, user name, PC name, which programs hold the port) a hub
    could already read through stage 0, so it grants a hub nothing new. The plan changes
    nothing on the hub either: no setting, secret or record.
  - **`<data>/tailnet/ops.json`** records each tailnet operation under way (kind, target, name,
    step, time) and those the hub's stop cut short, user-only, with no secret. It only lets the
    window say what may have happened; nothing in it is ever sent again.
  - **The move (`hub/tailnet/migrate`)** adds no new remote command: per target it runs the
    switch above (or, for a WSL distro whose PC already serves this hub, only changes the
    target's route to `tailnet { node: PC, wsl }`, enrolling nothing), each over the target's own
    connection, one machine at a time. It is a window → hub method like the others; it can only
    move SSH targets the hub already has, to machines of the hub's own login that the plan's
    checks admit. **`<data>/tailnet/migration.json`** records the run (the targets' ids and
    names, each one's step, state and text, what happened to HIRD's key, the options),
    user-only (`0600` in `0700`), with no secret, no key and no command line. A run the hub's
    stop cut short is shown as interrupted, its step under way as not known; nothing in the
    file is ever sent again or continued by itself.
  - **The kept SSH route (`previousSsh`)** holds host, port, user and the `via` route of a moved
    target in the settings file, never a password, key or passphrase. **Back to SSH**
    (`hub/tailnet/revert`) sends `tailnet/release` over the live tailnet connection first, then
    closes it, and only then lets the SSH connection start (invariant 1). It never re-installs a
    key: when HIRD's key was removed the target needs SSH Setup, with its once-only sign-in.
  - **The send hold.** While a target switches route the hub keeps new state-changing requests
    to it in memory (at most the switch's wait) and sends them on the new connection to the
    same target id; nothing is persisted, nothing is sent to another target, and a request
    already on the wire is never re-sent.
- The hub listens on TCP only when `tailscaleAttach` is on, only on
  the addresses `tailscale status` reports for this host — never `0.0.0.0`, `::`, or a LAN
  address — and only after `tailscale whois` names the **same login** (case-insensitive). A
  peer that cannot be named within the deadline is refused. The pending-check limit stays.
- **Join requests (tailnet-transport; designed, not built yet).** When built, the hub's
  Tailscale listener will also accept a knock: one join request from a same-login node, answered
  with that request's state only. The knock grants no attach method. It creates a request that
  is journaled and waits for the user. Nothing approves, denies or expires it on its own. A
  target exists only after the user approves it. Nothing in the code accepts a knock today.
- Methods refused to remote (Tailscale) clients stay refused; a new hub lifecycle or settings
  method that can stop the hub, keep it alive forever, or change its exposure must be refused
  to remote clients unless a decision says otherwise.
- Preview proxies and forwards bind `127.0.0.1` only. A proxy reaches what the **target** user
  reaches; it never reaches the host's own network.
- Every local socket and pipe is user-only. A new one must set the mode (`0600` in a `0700`
  directory) or the pipe's security explicitly, never rely on the umask or a default
  descriptor that grants other users read/write.

### Connection diagnostics (P701, P702)

Any mesh agent, including one on a remote target, can use the read-only
`connection_diagnostics` tool. Its result can enter that agent's transcript and provider.
Even with **Diagnostic telemetry** off, the hub's in-memory history reveals recent client
presence, timing, approximate traffic volumes, path type and failure categories. A client
number is a hub-local selector, never a credential. Observed Tailscale endpoints and peer
identities stay on the host. The phone sends no addresses, SSIDs, host names, peer keys or
free-form strings. Events have fixed codes and numbers. No content, audio, paths or titles.

An attached user can enable the shared setting. Phone reports then also reveal app and
service activity, VPN and transport flags, power state and probe timings. The phone keeps
the last 128 events per saved hub in app-private storage excluded from backup. It uploads
only over a verified attach to that hub, on recovery or when asked. Turning the setting
off clears the hub's phone samples and the phone's copy when it receives the setting.
Existing tool responses in transcripts are unaffected. Agents cannot toggle the setting
through the lookup. The hub caps history, pages and outstanding reads, checks the
reporting session and request, and accepts only the typed event shape. Phone values and
timestamps are client assertions, never authority for a user action or proof of failure.
No new listener, connection to a target or arbitrary probe destination is exposed.

### Compressed frames (P616)

- Compression is used only after the handshake answer that agreed to it; before that, `0x03` is
  an unknown kind and closes the connection. A peer never chooses an algorithm the other did not
  offer.
- Decompression is bounded on every receiver, including the hub's Tailscale listener: one `0x03`
  frame inflates to at most 1 MiB + 4 bytes, a zstd stream may not ask for a window above
  128 KiB from a hub or above 1 MiB from anyone else, and anything past that, corrupt data, or a piece that ends inside an inner frame is a
  fatal framing error. Memory per connection is fixed by these limits (about 1 MiB on the hub's end with zstd);
  a hostile admitted client cannot grow it.
- **Entra sign-in for RDP (P693).** The hub chooses Entra from the RDP server's
  negotiation and NTLM policy. The target can host the page for another machine.
  Its own join state is informational. The resource must name one RDP server.
  The target accepts only Microsoft Entra HTTPS authorities for the public, US Government
  and China clouds. Discovery may select paths on the same origin. Token requests never
  follow redirects. Windows PowerShell receives a fixed script with base64 JSON data on
  stdin. NuGet is a download source only. The daemon pins the WebView2 SDK archive by
  SHA-256 before extraction and checks all three DLLs before loading them. A fresh per-use
  WebView profile is removed after sign-in. A crash can leave files behind, so removal
  remains available even if the device loses eligibility.
- **Compression side channel (CRIME/BREACH).** Content an attacker can influence (a web page or
  file an agent reads, a tool's output) shares the compressed context with whatever else flows in
  that direction, and the encrypted transport (SSH, WireGuard) still shows lengths. Messages that
  may carry a secret therefore never enter the context: a message frame naming
  `request/respond`, `inbox/respond`, `desktop/entraSignIn`, `hub/ssh/signIn`,
  `hub/desktop/answer`, `hub/tailnet/add`, `tailnet/enroll` or `providerInstance/signInCode` is
  always written plain
  (`hird_protocol::compress::SECRET_METHODS`, mirrored in `daemon/src/protocol/compression.ts`),
  and so is every fragment of an oversized JSON message (data stream `0`), whose method a
  fragment cannot show. Replies omit the method name, so the daemon marks Entra reply
  frames before scheduling them. Both compressors also recognize the `aadNonce` result field.
  A new method that carries a secret (a password, a token, a secret form value) must be added to
  that list in the same change. Secret answers are already redacted before they are echoed back
  in a transcript. Residual risk: text a user types into an ordinary prompt and its echo in the
  transcript are compressed; they are not marked secret anywhere in the protocol.
- **Opaque data (P697).** Each sender can keep a tunnel's encrypted bytes or a picture's
  compressed bytes out of the shared history. The choice applies only to data on the selected
  stream, expires at close and grants no additional access or credit. Plain frames still use
  the same transport and frame limits. This is a performance hint: a peer can still compress
  its direction and frame lengths remain visible. Secret methods must stay excluded independently.
- The context never outlives the connection: nothing compressed is stored, and a reconnect
  starts fresh. The `zstd-d1` dictionary is a constant compiled into every build, so it is
  published: it is trained only on sanitized shapes (keys, protocol words, numbers; every other
  string replaced) and the repository's own docs, never on raw traffic, which would embed
  fragments of a user's conversations. Check a replacement with `strings` before committing it.
  A dictionary never comes from the peer.

### One connection, one route (invariants 1 and 14)

- No second SSH session, `wsl.exe` or side channel to a target, except the short sessions the
  invariant lists. The window owns no target connection.
- Cross-target traffic passes only through the user's own hub, between targets the user added.
- One name per project (cross-machine-projects): a project's name reported by one target can
  make the hub send `project/rename` to the other registrations of the same repository identity
  on the user's other targets. Only the name moves, as text, through the existing method with
  the hub's own operation ids; a name is never a path or a command. A target that reports
  another repository's identity reaches that project's name on the other targets — the same
  reach it already has over the shared icon (P481).

### Authentication of agents (invariant 13, P442, D183)

- Every MCP tool call is checked against the bound attachment ticket (and the Codex thread id
  where present) before it does anything. A new tool must not skip this check or take a thread,
  sender or parent from its arguments.
- `from` is stamped by `hirdd`; nothing in a body, a title, a tool argument or a file can set it.
  Text that looks like a HIRD header is text.
- Parenthood is decided from the stamped sender and the recipient's `spawnedBy`, never from
  message content.
- `stop_thread` acts only on the caller's own workers; `decide_worker_plan` only on a plan exit
  HIRD identified for that caller's direct worker.
- An agent's message is never shown to another agent as the user's, and never resolves a pending
  approval, question, form or login.

### One project across machines (cross-machine-projects)

- What agents see grows: `list_threads` scope `project`, `find_thread`/`search_threads` with a
  `project`, `list_targets` and `whoami` now show a project's threads and **registered folders on
  every machine** it is on (the P481 repository identity decides "the same project"). They are
  answered by the hub from its cached index (projects and thread summaries it already holds) —
  no new listener, no fan-out, no new target connection. Folders and titles were already
  readable through `list_threads` scope `target` and `read_thread`; listings stay paged (20,
  at most 50) and there is still no all-targets thread listing. The identity block never lists
  machines.
- `spawn_thread` without `cwd` sends the project's identity; the destination `hirdd` starts the
  worker only in **its own registration** of that identity (a folder the user added there), and
  never in an arbitrary path. An agent's `project` argument is a name matched against
  registrations, not a path. The destination still checks the folder exists and applies its own
  policy (`acceptFromOtherTargets`, limits, budget).
- `MeshMessage.senderProject` and `SpawnThreadQuery.callerProject` are **labels** stamped by the
  sending `hirdd`, like `callerPeer`. They only change how a frame names the sender's project;
  they grant nothing and decide no authority. A compromised target could mislabel its own
  project, as it could its thread titles.

### Cloning a project for a worker (cross-machine-projects)

- **Who decides.** Only the user: the clone needs the orchestration's agents permission (the
  `meshPermission` prompt) *and* either the prompt's toggle **Allow cloning this project onto
  other machines**, or a root chat the user set to **Agents: allow** (within its budget);
  otherwise the same prompt is raised again for that clone, and **Deny** clones nothing. The
  prompt is journaled like any request and never answered by HIRD (invariant 8). A worker
  whose root is on another target is asked in its own thread.
- **What is cloned, and where.** Only the caller's **own project** (or a project named by an
  agent that is registered on the caller's machine), by its P481 identity. The URL is that
  checkout's `origin` — which an agent working in the checkout *can* change (`git remote
  set-url`) — so it is accepted only when it still names the identity (`iconOrigin(url)` equals
  the identity's origin): checked by the caller before anything is asked, and again by the
  destination's `cloneStart`. A local path, `file://`, another host or another repository is
  refused, so an agent cannot make the destination copy one of its own local repositories or
  probe its network (git's error, which the agent sees, never concerns a host the identity does
  not name). git itself is held to that URL's transport (`-c protocol.allow=never` with only
  `protocol.<scheme>.allow=always`), so no redirect or submodule switches to another one; the
  bundle's clone allows only `file`, for the bundle. The destination also checks the clone has
  the same identity before registering it, and refuses an identity whose relative folder is
  absolute or has `..` (the registration stays inside the clone). The folder is `<projects folder>/
  <repository name>`: the projects folder is set by the user (Settings → Targets, or the prompt,
  with that machine's folder picker), the name is one path component (`/`, `\`, `..` refused),
  and a folder that holds something else is never written into — the user is asked for
  another name. An agent chooses no path and no file. **This is an exception to N16** (no file
  transfer across targets): HIRD copies the same repository, by git, and only that.
- **Sign-in.** On the destination, in order: its own `gh`/`az` sign-in exactly as Create
  project's clone (surface 14, the same `strictHttps` checks; a GitHub SSH `origin` is cloned
  over its HTTPS form and `origin` set back); then its own git credentials, never interactive
  (`GIT_TERMINAL_PROMPT=0`, `GCM_INTERACTIVE=never`, SSH `BatchMode=yes`). No credential ever
  crosses machines; the destination never reaches the source machine.
- **The bundle.** Made by the caller's `hirdd` from its checkout (every ref, so local branches
  and tags go too — the user allowed copying *this repository* there); it travels only as
  `cloneChunk` queries through the hub (invariant 1: no new connection), each at most 96 KiB
  (`CLONE_CHUNK_MAX`; the hub refuses a larger one before it reaches the destination), in
  order and acknowledged, written with mode `0600` under the destination's HIRD home and
  deleted after the clone. A bundle over 32 GB is refused. The bundle's clone skips LFS smudge
  filters (no fetch to `origin`), and `origin` is then pointed back at the original URL.
- **Gating.** The hub sends clone queries only to a target that announces `meshClone`; the
  destination answers them only while its policy accepts work from other machines
  (`acceptFromOtherTargets`), and only from a caller the hub stamped. The worker is then started
  by the ordinary `spawnThread` in the new registration, under the same budget and mode rules.
- **No blind retries (invariant 10).** Every clone query carries the job's operation id: asking
  again reports the same clone. The worker's start has no operation id and is never sent twice;
  when its outcome is unknown, or hirdd stopped while git ran, the job says so (the agent and
  the user see it). git clones into a staging folder of that clone's own (named by its
  operation, created anew beside the destination), and the finished clone is moved into the
  destination only while it is free: a cancel, a failure or a restart deletes only that staging
  folder, never the destination — which another clone of the same project or the user may have
  filled meanwhile. A move refused by something holding a file is tried a few times; one that
  keeps failing keeps the finished clone in staging, puts back the empty folder it replaced and
  says why. Staging folders no clone owns any more are removed when the next clone starts in
  that projects folder. A cancelled clone is final: work still finishing never registers it or
  reports it done; once a clone is in place, a cancel is not taken and the caller reports what
  happened.

### The user's control (invariants 8 and 10)

- Approvals and questions are journaled before anything else happens to them and are never
  dropped, auto-answered or timed out — except a tool approval in a thread the **user** put in
  the provider's never-ask mode, which is approved, recorded and shown (P342). Code that
  auto-approves must check that the mode was chosen by the user (or inherited under D146) and
  must record the approval.
- A worker never gets a more permissive tier than its parent (D146, P437). Mapping between
  providers rounds **down**.
- Questions, forms and logins always reach the user, whatever the mode.
- State-changing requests carry an operation id; an uncertain outcome is shown, never re-sent.
  A stale notification revision answers nothing. A dictation resumed after a reattach (P618) is
  a new operation for a dictation that is known to have ended; it changes no thread.
- One writer per thread (invariant 9): read-only takeover rules must not let two writers in.

### Secrets (invariant 12)

- No password is stored, logged, journaled, cached or sent to an agent. SSH passwords and
  passphrases are used once, in memory, through `SSH_ASKPASS`.
- HIRD never copies, installs or removes the user's own SSH keys; Revoke removes only what HIRD
  added. HIRD's own keys keep user-only permissions. Tailnet targets use no SSH key.
- A hub move will copy no SSH key once the move wizard is built (tailnet-transport). The new
  hub will generate its own key per classic SSH server, and the old hub will append its public
  line over the live connection. The new hub proves it with a key-only login, then removes the
  old hub's line over its own connection. Without a live old connection, the user signs in from
  the new hub. **Until then (interim, confirmed by the owner, 2026-12-18):** a move copies
  HIRD's own key for every classic SSH server HIRD set up, used by a target or not, user-only on
  both ends. A key record without its key would otherwise block setting that server up again.
  Never the user's own keys. The same interim carries the hub's tailnet secrets
  (`data/tailnet/secrets.json`), user-only on both ends; with the wizard the old hub enrols the
  new one with fresh secrets instead.
- Harness and forge credentials are never read by HIRD except the Claude voice fallback (P390),
  which holds the token only for the handshake and never returns, copies, refreshes or logs it,
  and the project clone (P615). The clone reads the target's own `gh` or `az` token on that
  target only, for a strictly parsed HTTPS URL of that forge's host (surface 14). It hands the
  token to one `git clone` through that process's environment (`GIT_CONFIG_*`, readable only by
  the same user), as an `http.<https://host/>.extraHeader` scoped to that host, so a submodule on
  another host is not sent it (whether curl drops it on a cross-host redirect is not verified). The token never appears on a command line, in the
  clone's `.git/config`, in a result, error, journal or log, and never leaves the target.
- Logs, errors, diagnostics, telemetry, the startup snapshot and the Android cache contain no
  credentials, tokens, attachment tickets or full request bodies.
- Attachment tickets reach the bridge only through its environment or stdin, never on a command
  line (visible to other users through `ps`) or in a file readable by others.

### Shared catalog writes from MCP

A catalog write changes instruction text that agents on other targets may later load. A
target may propose a bounded patch, but it cannot commit without a matching choice sent
through an authenticated attach client's `request/respond`. The hub binds the choice to
the target, connection generation, thread, request, operation and exact stored patch; the
commit cannot substitute content, and consumes the permit. The target presents the question
and preview, so a compromised target can misrepresent the preview to a person, but it cannot
supply the attached client's consent. Treat proposed skill text as untrusted and review it
before approving. The store revalidates revisions, content and bundle limits. No write or
inspection executes catalog files, and neither alters a loaded revision.

### Code that HIRD runs on a target

- Stage 0 and every remote command HIRD builds must quote every value that comes from the
  user, a target, a path or the network. No string concatenation into `sh -c` without quoting.
- The runtime is accepted only when its SHA-256 matches the checksum compiled into the build;
  both the target download and the host upload path check it.
- `ssh` always runs with `StrictHostKeyChecking=yes`, `BatchMode=yes` for normal connections,
  and no `ControlMaster` sharing; a new host key is confirmed by the user before any login.
- `authorized_keys` edits only append HIRD's own line when absent, and only remove that line.

### Updates and releases (D135, D136, [17](17-updates.md))

- Every downloaded artefact (installer, `hird.exe`, Linux binary and tarball, `hirdd`, APK,
  runtime archive) is checked against `manifest.json` — entry present, size, SHA-256 — just
  before it is installed. A failed or missing check installs nothing.
- On Linux, only a dedicated writer (`/usr/bin/tee`, invoked directly with a fixed file
  name in a private temporary directory) opens the staged executable for writing. The
  updater checks the writer's exit status before making the file executable. Other
  processes started by HIRD cannot inherit a writable descriptor to that binary.
- An update never moves a client or hub to an **older** build, and never to a build chosen by
  an untrusted party; the target build comes from the user's own hubs or GitHub's latest
  release.
- A Windows interop target does not authorize Windows Setup from a Linux user unit, even in
  WSL. Only the verified WSL system service can use the coupled Windows/WSL update flow, which
  still checks the Windows move record. Linux user units use the verified Linux binary swap.
- Rollback must not depend on the new binary working.
- `install.sh` / `uninstall.sh` touch only paths they recorded; `--purge` needs confirmation.
- Workflows keep `permissions: contents: read` by default and grant `contents: write` only to
  the release job. Third-party actions stay pinned to commit SHAs. Secrets (`ANDROID_*`) are
  used only in the job that signs, are not echoed, and are never available to
  `pull_request` runs from forks. No workflow runs untrusted PR code with secrets
  (`pull_request_target` with a checkout of the head is a finding).

### Files, uploads and terminal

- `fs/*` and `git/fileDiff` resolve paths inside the given root and do not follow symlinks out
  of it. A new file method must do the same, including for renames.
- Uploaded file names are sanitised on the target and land only inside the upload store;
  the store and the per-thread temp folders are created user-only.
- `import_theme` with a `path` reads only a worktree-relative path on the caller's target.
- `set_worktree` only changes where the caller's own thread is listed. Its `path` is resolved
  by Git (an argument, never a shell command) and must be a checkout of the same repository as
  the caller's project; it reads no file and changes neither the working directory nor any
  other thread.
- `post_update` (and the `gist` of `ask_user_questions`) only sets the caller's own thread's
  gist, and only for a thread with no parent: a worker's is refused (`hirdd` reads its
  `spawnedBy`, which the agent cannot set), and the gist on a worker's question is dropped. A
  gist is bounded plain text (600 bytes for `what`, 400 for each other field, at most four
  questions), no unknown fields, stamped by `hirdd`. It is shown as text, never as markup or a
  link target, and never answers or creates a request; an agent can mislead only about itself,
  as its own transcript already could.
- Catalog skills are extracted beneath the calling thread's private temp directory and are
  never executed by HIRD.
- The terminal runs the target user's own shell as that user; no change may make a terminal
  reachable by anyone who could not already attach to the hub.

### Untrusted content in the UI

- Markdown and transcripts do no network fetches; links open only on an explicit click.
- `ToolCallItem.outputFormat: markdown` (unified-tool-presentation) is set only by `hirdd` for outputs it authors
  (PR tools, `propose_schedule`) and for `WebFetch` summaries, size-bounded like
  `code_surface`. It uses the same markdown link safety boundary as agent prose: no fetches,
  links open only on an explicit click. It is never enabled for raw shell stdout or
  third-party MCP outputs, which stay as code.
- Isolated HTML tabs keep their opaque origin. JavaScript and Network start **off** per tab;
  with Network off the context uses an unreachable proxy; `file:` and internal schemes are
  blocked; only the snapshot is served. `browser_eval` on an isolated tab needs JavaScript on.
- An agent cannot make the window or the phone navigate, download, install or open an external
  program without a user action.
- Parsing untrusted data (frames, JSON, images, themes, icons, archives, terminal escape
  sequences) must be bounded: size limits, no unbounded recursion or allocation, no panics on
  malformed input (a panic in the hub stops every target's connection).

<a id="browser-on-the-target"></a>

### Browser on the target (P622, P638)

`hirdd`'s side is built (slice 1); the cast to clients is not yet. The listener rule is in
[Network exposure](#network-exposure).

- **The extension is a trust boundary.** It runs in the user's browser with `debugger`, `tabs`,
  `tabGroups` (P736: it gathers HIRD's own tabs in a group named "HIRD"; it reads and changes
  no other group), `storage`, `alarms` and `history` (read-only use, P737), and can drive any tab of its profile. It acts only for a `hirdd` that
  proved it holds the profile's pairing secret, dials only `ws://127.0.0.1:<the paired port>`,
  never listens, and carries out only its fixed list of tab, window and debugger operations.
  The GitHub release builds the zip reproducibly from `extension/` with
  `scripts/build-extension.mjs`. HIRD publishes to no store. On each [manual install or
  update](install.md#browser-extension), the user verifies the zip's name, size and SHA-256
  against the same release's `manifest.json`. Neither the zip nor the release manifest is
  signed. The public key in the extension manifest fixes its id but cannot authenticate the
  files. Anyone who can write the unpacked folder can change code the browser will load.
- **Pairing is the user's act.** A profile is paired only by the user pasting a one-time code
  that HIRD showed them into that profile's extension popup; it expires after 10 minutes and
  works once. Each pairing has its own secret (`~/.hird/target-browser.json`, `0600`), so
  forgetting one profile does not touch another. Anything that could make the extension pair
  with another endpoint without the user would hand that endpoint the browser; the extension
  therefore never pairs from a page, a URL or a message.
- **Same-user processes.** A local program running as the user can already read the user's
  files, including `~/.hird`; the listener does not change that, and it adds nothing for other
  OS users, who cannot learn the secret. A program that is not the extension is refused at the
  upgrade (origin) or at the proof.
- **An agent with a shell is a same-user program.** P680's permission governs HIRD's browser
  tools; it is not a sandbox around an agent whose harness lets it run commands as the user.
  Such an agent could read `~/.hird/target-browser.json`, stop `hirdd`, take its port and answer
  the extension's challenge as `hirdd` would. It could equally read the profile's own files or
  start the browser itself, without HIRD. No key `hirdd` can read is out of its reach: the OS
  keyring and every file of the user are open to the same user. What limits it is the
  harness's own approval mode for commands (P342, P437), which HIRD shows on every thread. This
  risk is **accepted by the owner** (2026-12-12, P680), as for every same-user program; the permission still stops the agent's browser
  tools, and the user sees the browser's debugging bar whenever a tab is driven.
- **The user can see and stop it.** While HIRD drives a tab, the browser shows its own bar,
  "… started debugging this browser", with **Cancel**, in every window of the profile. Agents'
  tabs open in windows of their own.
- **Agents act in a profile only with the user's permission for that thread** (P680). A
  signed-in profile gives an agent that session with nobody watching, so anything beyond
  listing tabs waits for a `browserPermission` request the user answers in the thread. Only a
  client answers it: an agent's message is never an answer, no tool answers it, and HIRD does
  not answer it in a never-ask mode. The grant is per thread and per profile (a worker does not
  inherit it), lasts until revoked or the profile is forgotten, and is written only after the
  answer is journaled.
- **Listing is open to the machine's agents.** With no permission, an agent of a thread on the
  same target may read the titles and addresses of the paired profiles' tabs. That is the
  user's data: it stays on that target's agents (other targets' agents reach their own `hirdd`
  only), and each listing is recorded in the transcript as the tool call it is.
- **Sensitive fields stay out of the outline** (P731). `browser_snapshot`, in the window's
  browser and on the target, gives a password, one-time-code or payment-card field (by input
  type or `autocomplete` token) as `sensitive filled` or `sensitive empty`, never its value. A
  screenshot shows what the page draws (browsers mask password inputs). `browser_eval` runs the
  agent's own script and can read any value on the page; it is under the same grant and is not
  masked.
- **Pointer tools add no access** (P734). `browser_move`, `browser_scroll`, `browser_drag` and
  the click's button, count and modifiers are new MCP tools and options, but they need the same
  P680 grant as `browser_click`, act only on the calling thread's tabs, and use the same
  `chrome.debugger` input the extension already had: no extension permission, no new command
  in the extension, no new listener. They do what a user could do with a mouse in that tab, so a
  page can be driven as far as a click could already drive it. Pictures carry only geometry and
  the address the agent could already read. An uncertain press is reported, never repeated.
  Out of scope, and not reachable through these tools: page dialogs, file choosers, downloads,
  credentials, history, tab groups and raw DevTools commands.
- **What a page can make `hirdd` hold.** Console and network events of a tab HIRD drives are
  kept in a bounded copy: strings cut at 4 KiB, arrays at 100 items, nesting at 8 levels, and
  at most 2,000 events or 4 MiB per tab, the oldest dropped first.
- **What HIRD reads.** The browser's `Local State` (profile names), each profile's preferences
  (whether the extension is installed) and the extension's own storage folder (to place a
  profile). Never cookies, passwords or another extension's data, and never the profile's
  history files. It never copies a profile.
- **History leaves the target for the user's own address field** (P737, the permission decided
  by the owner on 2026-12-14). `targetBrowser/suggest` is a request of an attached client (the
  user's window or phone) about one thread's target tab or new tab; only the profile that tab
  uses is asked. The extension calls `chrome.history.search` only, with the typed text (cut to
  200 characters), at most 20 results and only visits of the last 90 days; it has no
  operation that writes, adds or deletes history. `hirdd` merges what it returns with the
  addresses the user opened through HIRD in that profile (memory only, at most 100) and the
  profile's open tabs, and answers at most 8 addresses with their titles, only to the client
  that asked, as the routed response. It is not an operation (`ops.run`): nothing is journaled,
  logged, cached or written to disk by `hirdd` or the hub, and the hub's capability check is the
  only thing it does with the request. The client keeps the rows in memory for the field and
  drops them when the field is left. No agent tool reaches it, and nothing of it enters a
  thread or a transcript. An extension without the permission, or a policy that withholds it,
  gives no `historySuggest` feature and `hirdd` never asks it. A page cannot reach it: the
  extension serves only `hirdd`'s proven connection, and the text comes from the user's field.
- **Opening a profile** runs the browser program HIRD found at a known location, with
  `--profile-directory=<dir>` only; the folder name is checked to be one path segment. No path,
  switch or profile comes from a page, an agent or a message.
- **A WSL target** asks Windows once, through interop, for the user's folders, and starts the
  Windows browser through interop when the user opens a profile. These are programs `hirdd` runs
  on its own machine, not a second channel to the target (invariant 1). Nothing of HIRD's is
  installed on Windows except the extension the user adds to the browser.
- **Frames** can show anything a page shows. A cast belongs to the client that started it: the
  hub sends its frames to that client only and ends the cast when that client detaches
  (`targetBrowser/castClosed`); a frame for a cast the hub does not know is not forwarded.
  Frames travel only on the existing connections and are not journaled, cached or written to
  disk. The window keeps only the newest picture of a tab it shows. Cast replacement is
  serialized per tab. On losing the hub connection the client discards pending cast input
  and waits for the user to show the tab again. Only a reattach to the same hub keeps
  target tabs and the last picture. Switching to another hub clears both. The daemon limits the emulated viewport
  to 4096 CSS pixels per side and the device scale to 4, including on resize. A catch-up
  screenshot uses the same debugger connection, visible viewport and client routing as
  streamed frames. After a daemon restart, the profile must confirm which of its recorded
  tab IDs are still open before HIRD restores them to their owning threads. This check
  neither attaches the debugger nor grants an agent access.
- **The user's input** (`targetBrowser/input`) reaches only the tab of a cast the client holds,
  as pointer, key and text events the browser dispatches; it is never logged. Choosing a
  profile for a thread (`targetBrowser/use`) does not open it to that thread's agents: they
  still ask in the thread (P680).
- **The agent's cursor** (P735) is drawn by the browser's DevTools overlay
  (`Overlay.highlightQuad`) through the debugger the extension already holds, with `DOM.enable`
  and `Overlay.enable` on only while it is shown. It adds no element to the page and takes no
  part in hit-testing, so the page's script cannot read or click it; a page can still infer that
  a debugger is attached, as it already could. It is only drawn while someone can see the tab (a
  cast, or the tab selected in a window that is not minimized). It is taken away for the agent's
  own pictures, so an agent never reasons about its own cursor. When `hirdd` goes away the
  extension detaches every tab and the browser drops the overlay with it.
- **Take control** (`targetBrowser/agentControl`, P735) reaches only the tab of a cast the client
  holds. It only stops and refuses the agent's input, keys, navigation and `browser_eval`; the
  agent may still read the page (outline with sensitive fields masked, pictures, console,
  network). It grants nothing. A release of the user's own held press always reaches the page,
  even while an agent acts. `castState.agent` tells
  the client what the debugging bar already shows: that an agent is using the tab.
- A page-to-`hirdd` channel for focus lives only in an isolated world, invisible to the page's
  own script; what arrives on it is a hint for the client's keyboard, never a command.
- HIRD does not alter what the browser reports about itself and does not shape an agent's input
  to look like a person's. Through the extension a page sees `navigator.webdriver === false`
  because it is the user's ordinary browser, not because HIRD hides anything.
- Agents never answer a page dialog or a browser prompt.

<a id="proposed-p627-p633"></a>

### Schedules, limits, search and harness maintenance (Proposed, P627–P633)

Not built. These are the rules the designs are proposed with; they bind once the decisions are
confirmed.

- **Schedules (P627).** *Slice 1 built:* `schedule/save`, `setPaused`, `runNow` and `delete`
  are host-to-daemon requests from an attached client, each with an operation id; no MCP tool
  and no agent message reaches them, and the hub refuses them to a `hirdd` without the
  `schedules` feature. `hirdd` refuses a never-ask mode on save. A schedule's file lives in
  the HIRD home on the target, user-only like the journal. *Slice 2 built:* `propose_schedule`
  takes only `title`, `days`, `hour`, `minute`, `prompt`, `runMode` and `mode`; any other
  argument (`from`, `threadId`, `instance`, `cwd`, `proposedBy`, …) is refused, and the
  instance, folder, project, model and effort are stamped by `hirdd` from the calling thread
  its ticket authenticates. A `mode` above the thread's tier is refused, and so is a never-ask
  mode (N37). The proposal is a `scheduleProposal` request: journaled, kept across turn end
  and restart, never answered by HIRD; only `request/respond` from a client resolves it, and
  the outcome reaches the proposing agent as a notice from HIRD. The user's own edit is not
  limited to the proposing thread's tier (it is the user's choice), but never-ask is still
  refused. *Slice 5 built:* forge events are read on GitHub only, through the `gh` login the
  pull-request badges already use, at most every five minutes per schedule, under the badges'
  limiter and rate-limit pause; nothing listens. The branch is one argv element (a GraphQL
  variable), never shell text. What an event carries reaches the agent only after the user's
  saved prompt, inside a block labelled as forge data written by other people; every value is
  one line with line breaks, control characters and brackets removed and cut at 300 bytes, so
  it cannot close the block. The transcript shows it on the run's divider, never as the user's
  message. A harness that replays its own record of the turn may show the block inside it.
- **Schedules (P627).** A schedule exists only by the user's action from an attached client.
  An agent can propose one with the `hird` tool `propose_schedule`, authenticated by its
  ticket like every mesh tool. The proposal is a request to the user, journaled and never
  answered by HIRD, and its card shows the whole prompt, the *when*, the project and the mode;
  until the user saves it nothing can run, and a dismissed proposal leaves nothing behind. The
  user reading and saving the prompt is what makes it the user's text for later runs
  (invariant 13); a run's divider names the thread that proposed it. A proposal cannot ask for
  a tier above its proposing thread's, and no agent message can save, edit, run, pause or
  delete a schedule. What a forge event carries (titles, comments, branch names) is untrusted
  input: it reaches the agent marked as forge data, never as the user's words, and never
  unquoted on a command line. A never-ask mode cannot be saved in a schedule (N37). Nor can no mode on an instance that does not
  say which mode it starts in: a harness configured outside HIRD to never ask (Codex with
  `approval_policy = never` and full access) would otherwise run unattended in it; a run whose
  mode cannot be named is not started. A run
  cannot answer an approval or a question. Reading events uses the target's existing forge
  login and opens no listener.
- **Target default tier (`target-default-tier`).** A target's new threads may start in a
  never-ask mode, confirmed once by the user in Settings → Targets, naming the target. It is
  stored in the hub's `hub.json` and set only through the attach protocol
  (`hub/targets/update`), so any attached window — including an Android client admitted over
  Tailscale — can set it, as it can already choose a never-ask mode for one thread. No MCP tool
  reads or writes it, and `hirdd` never sees it: it only picks the mode the window sends on a
  user's own `thread/start`. A worker spawned by an agent (`spawn_thread`) and a schedule never
  start in it, so an agent cannot use it to raise its own or its workers' tier.
- **Project default tier (P628).** The stored tier is never `fullAccess`: `hirdd` refuses any
  value but `harnessDefault`, `ask` and `auto`, and reads anything else found in `projects.json`
  as `harnessDefault`; the wire type has no Full access value, and the window never picks a mode
  that never asks for it (P649). Only the user's window sets it (`project/setDefaultTier`, an
  operation id, never re-sent); no MCP tool reads or writes it, so an agent cannot raise the
  tier of the threads after it. HIRD still answers no approval itself; the harness asks less.
- **Tell me when it finishes (P629).** The notification names the thread and its state only,
  and its content is private on the lock screen, as a request's is. No new listener, socket or
  MCP tool: the watch is a view preference set by an attached window (`hub/view/set`), and
  `hub/notifications/finished` goes only to windows on the request feed. No agent can turn it
  on or make it ring: the hub rings only for the thread the user chose, through the agent-call
  gates (Calls from agents, Do not disturb, desktop activity, one phone, one invitation at a
  time that rings for at most the user's **Agent calls ring for** setting of 1–60 min, one new
  ring per 45 s),
  and the briefing is the hub's own text, not the agent's.
- **Resume at a limit (P630).** Off by default, per instance, set only through
  `providerInstance/update` by an attached client, and refused for an instance without
  `limitReached`. The wake carries no new text from anyone: HIRD hands the harness a fixed
  notice of its own, attributed to HIRD, never presented as the user's. It is not scheduled
  while a request waits for the user and never answers one. One wake per limit, at the reset
  time the harness reported; a missing or past time schedules nothing, so a wrong time cannot
  loop. It opens no listener and adds no remote command.
- **A wake's sender class (wake-uncertain-continues).** Claude Code holds a peer message that
  asserts no permission class in a session that bypasses permissions. For a scheduled or
  limit-reset wake only — HIRD's fixed text, sent on the thread's own behalf, marked `ownWake`
  by `hirdd` and never by an agent — the Claude provider asserts the session's own class, so
  the hold does not apply. An agent's message keeps its own sender's class (or none), so no
  agent text can pass the hold this way; a `crossSessionInbound: "hold"` setting still holds a
  wake. An unconfirmed wake is shown and never re-sent; the schedule goes on to its next wake
  and ends after two unconfirmed wakes in a row, so a lasting failure cannot repeat unseen.
- **Full-text search (P631, built in hirdd).** The derived plaintext index at
  `$HIRD_HOME/search/said.sqlite` (0600) has the same owner and sensitivity as the
  journal. Its directory (0700) also protects WAL and shared memory files. It can
  retain older text after journal trimming. Thread deletion removes the searchable
  rows without guaranteeing physical erasure. Only user and agent messages, attributed
  mesh messages, proposed plans and titles enter the index. Request bodies and answers
  (including secret fields), reasoning and tool results are excluded.
  The child runs as the same user from the same bundle. An inherited IPC channel
  carries local store locations and selected text. Backfill uses the existing Codex
  connection and Claude Agent SDK. Search adds no listener or target connection.
  The reader serves bounded host requests on the existing connection. User input is
  split into quoted words and bound as data (P665). Results go only to clients attached
  to the hub and, through the mesh tool, to agents already allowed to use `read_thread`
  on those threads (D183).
  The `search_threads` MCP tool sends up to 256 UTF-8 bytes of query to the selected
  reachable machines over existing connections. It returns up to ten addresses with titles,
  machine names, timestamps, kinds and at most 4 KiB total of quoted snippets from messages,
  plans and titles; tool output is excluded. The hub waits up to one second and reports
  missing machine names with fixed reason codes. Cursors bind the caller and query options.
  Treat excerpts as untrusted historical text.
- **Tailnet candidates (P632).** A machine becomes a target only through the SSH setup, with
  the host key confirmed by the user. Being on the tailnet grants nothing by itself: a listed
  machine is not a candidate, `hub/transfer/start` cannot name it, and the window fills the
  form only with a host the hub listed. Tagged, shared-in and other logins' machines are never
  listed. Where Tailscale SSH lets the hub in by tailnet policy, the setup records *access
  already in place* and HIRD installs and stores nothing (invariant 12).
- **Harness maintenance (P633, built).** Update, daemon restart and sign-in run only on the
  user's action from an attached client, through `providerInstance/maintain`, each with an
  operation id in the operation log (a repeated id never runs the command again); never from an
  agent, a schedule or a timer — the `hird` MCP tools have none of it (tested), and nothing in
  `hirdd` calls it by itself. The commands are the harness's own (`codex login --device-auth`,
  `codex update`, `codex app-server daemon update --yes`, `codex app-server daemon restart`,
  `claude auth login`, `claude update`),
  run with the executable and environment the instance already uses and arguments HIRD builds;
  nothing in them comes from a message or a page, and no shell is involved. An update or a
  restart runs only with `confirmed`, after the client showed the command and, for a restart,
  the turns it would interrupt. HIRD installs no harness. The code an update brings is chosen
  by the harness's updater, as when the user runs it in a terminal.
  - *Sign-in.* The address the harness prints is opened in the client's browser: a target that
    is not trusted could print any address, but it can already show the user any text; the
    address opens only when the user clicks **Open sign-in page**, and `hirdd` takes only an
    `https` address. The sign-in code the user pastes back (`providerInstance/signInCode`) is
    written to that command's input only (on Android it is typed on a password keyboard: no
    suggestions, nothing learned), is never logged or echoed in a result, and its frames stay
    out of the shared compression context. One sign-in per instance runs at a time and ends after 15 minutes.
  - *Restart, daemon package update.* They may interrupt every client of that Codex daemon,
    HIRD's turns and other programs'; the confirmation lists the threads HIRD knows of and says
    other programs are interrupted too. An update's steps run in order and a step that did not
    finish stops the rest; a confirmation covers only the steps it showed. `--yes` replaces
    Codex's own prompt with HIRD's confirmation; `--from-cli` (which pins a package) is never
    passed.

### Resource-pressure attribution (Proposed, [resource-pressure-attribution](decisions/resource-pressure-attribution.md))

Under resource pressure `hirdd` reads `/proc` for every process of its user (it cannot read other
users' command lines or folders) and puts the command lines of the heaviest jobs attributed to
HIRD threads into the resource coordinator's prompt and into notices to those threads. That text
reaches their model providers. Only processes marked by a thread's harness, below its harness process, or running in a
thread's own folder are named; command lines are cut to 120 characters, and a value after a
secret-looking flag or `-H`, a secret-looking `name=value`, and URL user info are redacted.
It reads only the harnesses' conversation-id variables from `/proc/<pid>/environ`, never the
rest of the environment. A process can forge such a mark (or its folder), which at worst makes
HIRD ask the wrong thread. Attribution never stops, signals or changes a process; it only decides
whom HIRD asks.

### Compatibility code (invariant 5)

- Nothing outside the dialect module reads a protocol version. A dialect step that adapts an
  older peer must not drop an authentication or permission check the newer method performs.

### Android

- The phone attaches only over Tailscale to the hub's same-login check; nothing is paired and
  no key, token or device list is stored by the hub.
- The APK update path verifies size and SHA-256 from the manifest before installing through the
  FileProvider; drafts and the startup cache stay in app-private storage.
- A dictation's recording is kept in the controller's memory while the link is down (P618),
  bounded by the transcriber's limit and 16 MiB, and never written to disk.
- Connection stability guidance declares `<queries><package android:name="com.tailscale.ipn" /></queries>`
  in the manifest solely to check whether Tailscale is installed and whether Android exempts HIRD
  or Tailscale from battery optimization (`PowerManager.isIgnoringBatteryOptimizations`). HIRD
  requests no battery-optimization exemption itself and opens Android's system settings on the
  user's tap.

### Remote desktop (P690–P699)

- **Teams DVC (P718–P720).** A hostile server reaches IronRDP in the hub and,
  only after explicit opt-in, the controlling viewer's message parser.
  Treat every byte as sensitive. Bound reassembly, queues and complete messages
  (64 KiB). Cancel on overflow or driver loss: retiring a route for any reason
  closes its open channel toward the server from the hub, without waiting for
  the viewer. Discard stale replies and verify
  client, stream, channel and generation before returning bytes to the server.
  Control bytes never enter JSON, diagnostics, logs, telemetry or journals.
  Show fixed text and numeric fields only. Opt-in diagnostics contain timings
  and counts. A server can falsely signal an offer or delay ordinary fallback.
  The observer has no device, engine, credential or sign-in access.
  No external SlimCore code or proprietary binary enters the build. Reassess
  the supply chain and parser before adding any pinned viewer dependency.
- **Teams calls grant (P725).** Calls mode widens the opt-in: the controlling
  viewer may, after a separate local consent on that device, run a call engine
  that opens microphone and camera and reaches the network for media. The hub
  grants it only to a viewer that offers `teamsCalls` while the desktop is in
  calls mode; any other viewer gets at most the observe relay. Because the
  close on a change of driver can be lost, the viewer must keep renewing its
  ownership and end the call, releasing devices, when the hub stops echoing.
  A viewer that loses its link or the driver role cannot keep a call running
  for longer than its renewal deadline. Renew carries only a nonce, is never
  forwarded to the server and is refused on observe grants.
- **Teams engine in the viewer (P726, P727).** The desktop egui and Android
  builds link `slimcore-core` (and `slimcore-android` on Android) from
  lelemm/slimcore-rs at a pinned full revision, with `Cargo.lock` checked in;
  its licenses and those of its graph are MIT, Apache-2.0, BSD-3-Clause and
  ISC, it bundles libopus C sources through `opusic-sys`, and it carries no
  H.264 implementation. The headless hub and `hirdd` do not link it. In this
  release the engine is only `VoiceOpening`: it parses hostile SCPie on the
  viewer's relay worker, answers Ping with Pong and stops at VMHello; it opens
  no microphone, camera, speaker or network socket and starts no keying. The
  offer needs a consent kept in the client's own data directory, so a hub or
  another device cannot turn it on; Windows viewers never offer it. Every end
  of an opening sends one Closed, a missed renewal echo ends it within 3 s, and
  a silent route is closed by the hub's own revocation. The owner's trace holds
  only enum names and numbers. Nothing is installed or run on the target.

- **Local video scenes (P723–P724).** Only the separate Android developer
  APK exports the synthetic scene activity. It requires the caller to hold
  `android.permission.DUMP` and accepts bounded test parameters, never a
  buffer address, media URL or hub credentials. The release variant is
  disabled for a scene build. Rust validates dimensions before sizing the
  JVM buffer and checks capacity before copying. The viewer accepts at most
  four streams of packed RGBA, 1920 × 1080 or portrait, up to 60 fps each
  with one extra arrival for jitter. It rejects stale generations, mismatched
  byte lengths and oversized allocations. Diagnostics contain timings, sizes
  and counts only. No service feeds these scenes. Before connecting an engine,
  enforce limits before decoding untrusted input and review the decoder,
  service connection and device grants separately.

- Paced pictures and realtime DATA (P717) stay on the authenticated attach link.
  Credits only advance the sending client’s own picture after a negotiated open.
  The reader bounds each reconstruction to one DATA payload. Unknown side streams
  never fall through to terminals. The hub caps queued side-stream inputs at 64 per
  client and rejects oversized frames. Realtime senders have independent quotas
  and share a 128-frame ceiling per writer. Readers check offsets and lengths
  and allow at most 128 partial realtime messages of up to 65,600 bytes each. Their payloads bypass compression,
  JSON histories and logs. Reader callbacks must return promptly.

- The probe sends no credential and no input; it reads the server's answer and certificate and
  closes. It reaches what the target reaches, as `tunnel/open` does, and nothing on the host.
- An RDP password goes from the client to the hub in `hub/desktop/answer` (a secret method,
  never compressed beside other content), is used once for CredSSP and dropped (invariant 12);
  it is never stored, journaled, logged or sent to an agent, and a reconnect asks again. User
  names may be remembered.
- The Entra PoP key is made per sign-in and never leaves the hub's memory; only its
  thumbprint (`req_cnf`) goes to the target. An authorization code from a client's browser goes
  to the hub, which redeems it with the PKCE verifier it alone holds. The access token and Entra nonce are secrets:
  `desktop/entraSignIn` is in `SECRET_METHODS` (never compressed beside other content), and
  they are never journaled, logged, cached or shown.
- The session TLS verifier checks the pin scoped to the target, host, port and negotiated
  sign-in method before credentials, tokens or input reach the desktop. A separate TLS
  inspection can read a certificate and prove key possession before the hub has a method pin.
  That connection closes without sending application data. A typed endpoint needs a user
  decision, or an exact match with its previously trusted legacy pin. A first-use discovered
  endpoint can bootstrap silently when the inspected certificate matches its discovery result.
  A different legacy or method certificate requires explicit acceptance. Discovery's alternate
  certificate cannot replace a pin or qualify a certificate for legacy migration.
- The target-side Entra route runs only when the server requires Entra (the hub decides from the
  probe and typed failures) and the target can host the page; `desktop/*` daemon methods are
  refused in generic `hub/request` routing, so no window can obtain a token. It writes only
  under `%LOCALAPPDATA%\HIRD\` (the SDK at a pinned hash, and a per-sign-in WebView profile deleted afterwards), runs nothing after the sign-in, and needs no
  administrator. Removing the target, or **Remove sign-in files**, deletes it. It opens no
  listener; its frames and input for an interactive sign-in go over the PowerShell process's
  standard streams to `hirdd`.
- Nothing is enabled on the desktop's machine: no Remote Desktop switch, firewall rule, service
  or program. HIRD only tells the user what is missing.
- The desktop's data frames are opaque (`opaque` tunnels) and travel uncompressed, as do its
  pictures to clients.
- Every client of the hub can see and drive every desktop session, as it can every thread: a
  client is the user (attach is user-only, or the same Tailscale login). No thread id, agent
  tool or MCP surface reaches a desktop.
- What the user does inside the remote session is the user's; HIRD never answers the
  server's own prompts ("another user is signed in") and never types for the user.

### Dashboards ([dashboard-agent](decisions/dashboard-agent.md))

New MCP tools (`dashboard_*`) let agents write data that the window draws in a CEF view.

- **Who writes.** `hirdd` takes the caller's project from its ticket; an agent cannot claim
  another project or another sender (invariant 13). "Same project" is the same registration on
  the owner's machine, and across machines the repository identity recorded when the user
  added the project — not the one re-read from git, which an agent in its checkout can change
  with `git remote set-url` to pass as another project. A worker writes as its orchestration
  root's project (recorded at spawn, stamped by the spawning `hirdd`), never as the project it
  was spawned into, so spawning into another project's checkout grants nothing. Note: placing
  a worker on another machine (`spawn_thread` with a project, and clone) still matches the
  checkout by the live repository identity; that decides only where the worker runs, not what
  it may write. A thread outside the dashboard's project writes only after
  the user allows that thread in a journaled `dashboardAccess` request that no agent can
  answer; one open request per caller, and none for 30 minutes after a Deny. Grants end when
  the dashboard is unpublished or revoked.
- **What the renderer can reach.** The renderer is bundled with the window and served from the
  private `hird-dashboard://` scheme in an isolated request context with an unreachable proxy;
  the resource filter allows only its own files (plus `about:srcdoc` frames and `data:`
  images). Its channel to the window is console messages with a private prefix, accepted only
  from the renderer's own script in its main frame; it carries three kinds (`openChat`,
  `copy` ≤ 256 KiB, `size`) and nothing that acts on threads or targets. The window's pushes
  are JSON objects re-serialized before they are evaluated in the page.
- **Agent-written HTML.** The `html` widget runs in a sandboxed `srcdoc` iframe (opaque origin,
  `allow-scripts` only) under `default-src 'none'`: no network, no parent access, no storage
  shared with other widgets. Values reach it only by `postMessage` from the renderer. Text
  values are rendered as text; Markdown is rendered without raw HTML and with links that open
  only after the same **Open in your browser?** confirmation as isolated HTML tabs.
- **Abuse.** Spec ≤ 64 KiB, update batch ≤ 256 KiB, all values of a dashboard ≤ 8 MiB,
  per-caller rate limit, bounded retention per metric, and background `updates.jsonl`
  compaction keep a misbehaving agent from filling the disk, blocking `hirdd`'s event loop or
  the window's memory and UI thread. Reading is open to every agent of the mesh: a dashboard is not a place
  for secrets, and the owner's mesh paragraph says so.

## Accepted risks (not findings)

- **Relaying the tailnet proofs** ([tailnet-hub-secret](decisions/tailnet-hub-secret.md)). An
  attacker needs two footholds at once: a local account on the hub's PC, and another local
  account on the target that holds one of the listener's Tailscale addresses on 47381. With both,
  it can relay the challenge and the proofs between the real hub and the real listener, because
  they are not bound to the TCP connection. Closing this needs channel binding: a key exchange
  under the proof, or TLS with an exporter. Both footholds are local accounts on the user's own
  trusted machines, so this is accepted.
- **One user per machine counts only host tailnet targets** (owner, 2026-12-18). When a
  machine's host target is removed while its WSL targets stay, another OS user of that machine
  can switch it to Tailscale; the hub then keeps that user's new secret for the machine, and the
  WSL targets prove it to that user's listener.
- Agents run with the user's privileges, can read anything the user can, and can reach the
  network. Prompt injection through files, web pages or messages can make an agent misbehave
  within the mode the user chose. HIRD's controls are the approval modes, visibility and stop.
- In a never-ask mode, tool approvals are approved by HIRD (P342), and workers inherit the
  parent's tier (D146). The user chose the mode; it is shown under the composer.
- `read_thread` lets any attached agent read a bounded excerpt of any addressable thread on the
  user's reachable targets (D183).
- Preview SOCKS proxies and forwards on `127.0.0.1` have no authentication (Chromium cannot
  authenticate to SOCKS); any process of any local user on the host can use one while it is
  open, as with `ssh -D` and `ssh -L` ([11](11-preview.md#hub-attach-protocol)).
- A device signed in to the user's own Tailscale login is the user.
- On Windows, the external-dialog pipe uses libuv's default descriptor: other users may get
  read access but cannot open it read/write or register ([16](16-external-dialogs.md#connecting)).
- HIRD's generated SSH key is a user-only file, not in the OS credential store (later hardening).
- Release artefacts are trusted through GitHub's TLS and the manifest in the same release; there
  is no separate code signature on the manifest.
- `pr_*` tools run without per-call approval with the target's existing `gh` / `az` login; merge
  and approve are not offered.
- A malicious RDP server the user chose (or a typed address whose certificate the user
  accepted) is parsed by IronRDP in the hub process; a parser flaw there is a client-side
  risk of any RDP client. HIRD keeps IronRDP current and does not enable channels it does not
  use (clipboard, drives, audio).
- HIRD advertises RDP UDP multitransport (`TRANSPORT_TYPE_UDP_FECR`, P729) and always
  declines the server's Initiate Multitransport Request. It opens no UDP socket and accepts
  no inbound connection. The decline is a short message on the existing TLS connection, so
  this adds no new boundary. A server that asks anyway gets `E_ABORT`.
- Target passkey suppression (P730) uses an empty virtual authenticator environment and a
  page-world shim for tabs while HIRD's debugger is attached and for the lifetime of an Entra
  WebView on the target. It passes no credential data out of the page. It signals only that
  a public-key request was blocked. Normal detach restores the page shim and Chromium removes
  virtual mode. Browser-side Cancel or debugger loss can leave the shim in existing documents
  for up to ten seconds pending lease expiry. HIRD changes no profile settings or policy.
  Older paired extensions keep their existing authentication behavior and the cast prompts
  the user to update the extension. Sites can fall back to methods with weaker phishing resistance. An organisation that
  requires a passkey or security key can refuse sign-in; the user can sign in on the machine
  with its native prompt instead.
- A first-use discovered endpoint can trust its inspected certificate silently when discovery reported the same fingerprint (P695, P740).
- A malicious or compromised SSH server the user added and confirmed can attack the `hirdd` it
  runs and see that target's threads; it must not be able to reach other targets or the host
  except through the mesh tools every agent has.

### Agent-originated call invitations

The Android self-managed Telecom account is app-internal (no network listener, external phone
number or PSTN dial); the OS-bound ConnectionService is protected by
`android.permission.BIND_TELECOM_CONNECTION_SERVICE`. The call activity and decline receiver
are non-exported. Notification pending intents are immutable and scoped to exact invitation
IDs. A tool caller cannot supply an arbitrary destination, caller identity, SDP, or action;
hirdd stamps its ticket's thread and the hub scopes responses to that target generation and
operation. The hub checks policy, prior user confirmation where required, quiet ranges,
desktop activity, one active/ringing call and cooldown. Only the selected Android attach
receives an invite, and only it can claim or decline the matching invitation. Explicit
answer, existing voice consent and microphone permission are needed before media starts.
No invitation alone grants microphone access or coding permissions. Reasons/titles are
untrusted UI text and notification content is private on the lock screen. No new media transport,
audio storage, external listener or PSTN call is introduced. User activity reports carry no
keystrokes or input contents; only a short-lived timestamp on the hub. An ambiguous outcome
never authorizes automatic redial.
