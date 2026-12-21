# 02 — Architecture

## Processes

```
HOST                                              TARGET
┌───────────────────────────────┐                ┌─────────────────────────────────────────────┐
│ hird  (the window — optional) │                │ hirdd  (one per target, per user)           │
│  UI thread (egui) paints      │                │                                             │
│  reads the cache, attaches    │                │  session layer   frames, journal, uploads   │
│        │ local socket         │                │  thread registry bindings, lineage, index   │
│        ▼                      │                │  mesh            mailbox, outbox, MCP server│
│ hird hub  (headless, stays up)│                │  provider instances                         │
│  I/O thread (async)           │  one stream    │   ├ codex "default"  ──► codex daemon sock A│
│   ├ connection: local  ───────┼────────────────┤   ├ codex "work"     ──► codex daemon sock B│
│   ├ connection: ssh A  ───────┼──► (other      │   └ claude "default" ──► Claude Agent SDK   │
│   └ connection: wsl X  ───────┼──►  targets)   │                                             │
│  mesh router + relay queue    │                │  journal, mailbox, uploads (on disk)        │
│  workers (small, bounded)     │                └─────────────────────────────────────────────┘
│  cache writer (SQLite)        │
└───────────────────────────────┘
```

On targets with [conversation search](05-threads.md#full-text-search-p631), `hirdd`
forks the same Node executable and bundle as `search-indexer` at priority 19.
That child owns SQLite writes and parses Claude session snapshots. It batches
completed items about once a second, restarts after an unexpected exit and exits
when its parent disconnects. One normal-priority worker thread reads through its
own read-only SQLite connection, so a query need not wait for the low-priority
writer. The database uses WAL and synchronous NORMAL. The 5,000-thread budget
is 250 MB on disk, 30 CPU seconds to fill from text and 3 ms p99 main-loop
delay during indexing. A failed startup probe leaves search unavailable.

The host runs up to two processes from one binary:

- **`hird hub`** — headless. It owns the connection to every target, routes messages between
  agents on different targets, and writes the cache. It keeps running when the window is
  closed, so agents on different machines can go on working together
  ([10 Agent mesh](10-agent-mesh.md#the-hub)).
- **`hird`** — the window. It attaches to the hub over a user-only local socket, reads the
  cache for window preferences, and paints. It can also attach over Tailscale. On Windows,
  closing hides the window in the system tray by default (D127, [07](07-ui.md#the-tray)).
  The Linux window closes normally. The hub continues running.

The hub owns desktop request notifications (P355). It retains a subscription on the existing
target connection for each thread that needs attention. The journal supplies the request id,
item id, offered decisions and resolution. Each window reports the request identities actually
visible in its focused transcript through `hub/notifications/visible`, including copies with the
originating worker's identity. Desktop actions return to the hub. Open uses the attach link
to navigate to the item, starting the window if needed. A decision uses the originating
thread's ordinary `request/respond` path with a fresh operation id. Notification preferences
live in `hub.json` and apply while every window is closed. The hub keeps a single ordered list of unseen target, thread and request ids,
and updates one native reminder as the list changes. The same WinRT tag/group or freedesktop
replacement id survives the transition between a single approval and a fleet summary.
The journal creation time orders known requests, with arrival order breaking ties.
Every rendered set of actions carries a revision so a late click cannot answer a different
request. Open consumes the oldest entry without answering it.

A client that raises its own notifications (the Android app, P379) subscribes to that same
list with `hub/notifications/subscribe` and receives it again as `hub/notifications/requests`
whenever it changes: a revision, and per entry the location (target, thread, request id), the
journal item, the worker's title, the kind, a short title, the plain allow/deny decision ids
when the toast would offer them, and the creation time. Nested workers that are no list row
are included, as in the reminder. `hub/notifications/respond {revision, location, decision?}`
is the toast's action on one entry. A client that says `requestFeedPatches: true` in its hello
gets each later change as `hub/notifications/requestsPatch {base, revision, set, remove}`
instead: the entries that are new or changed and the locations that left, from the revision
it holds (it then orders the list by creation time). A list a patch cannot rebuild exactly is
sent whole, and a client that holds another revision subscribes again (P620). A subscribed
client also receives `hub/notifications/finished {id, target, threadId, title, state,
targetName, atMs}` when a thread the user asked about finishes (**Tell me when it finishes**,
P629, [07](07-ui.md#tell-me-when-it-finishes)), at once and in the background too.
A stale revision is refused (`stale`) and nothing is
answered. A decision goes out on the toast's `request/respond` path with a fresh operation
id, and its outcome answers the call. Without a decision it is Open: the entry is marked seen
and the client opens the request itself.

A client attached over Tailscale reads the window-side choices the hub keeps (`ui_state`:
grouping, theme, dismissed artifact cards, …) with `hub/uiState/get`, since the cache file is
on the hub's machine ([05](05-threads.md)). The phone and desktop share these choices. The
phone reads the composer history when the user opens the history sheet.

Inside the window the UI thread never blocks on I/O: it reads an in-memory state snapshot and
paints. Inside the hub one I/O thread owns every connection and decodes frames; anything that
can block — SQLite writes, hashing a pasted file, decoding an image — runs on a small bounded
worker pool, so one slow disk operation cannot stall every target at once.

The window and the hub are always the same build: a newer window restarts an older hub, which
is safe because the hub holds no work of its own — turns live in `hirdd` on the targets and
are journaled there.

### Startup snapshot (P598)

A returning egui or Android window reads a small, versioned shell snapshot from its own
storage for the selected hub. The cache worker reads it independently of the attach and
atomically replaces it after a current shell has been painted. Android stores it in the
app's cache directory, one slot per saved hub. A missing, incompatible, oversized or
unreadable file takes the ordinary attach path.

The saved shell includes every non-archived conversation in the known index, project
groups, their visible ordering, pin and unread flags, attention counts, and the last
selected conversation. The selected conversation's newest page is stored with the
shell. The other pages use separate files, loaded only when the reader opens that
conversation. Once the current shell is ready, the client fills missing pages and
refreshes changed ones a page at a time through the attach protocol (P617): a running
conversation waits until its turn settles, one the window holds live is saved from its own
transcript without a read, and any other is read with `messagesOnly` and 16 KiB, so only
user and agent text crosses the link. None is read while the window is in the background
(P620); they catch up when it comes back. Live
conversation views manage subscriptions and seen status separately. Files for removed or archived
conversations expire when the reconciled shell is saved.

The saved page takes ordinary user and agent text from the newest history window
under the P596 initial limits of 120 items and 64 KiB of text per conversation. The shell has a separate 32 MiB
limit.
The snapshot stores display metadata, thread titles and a limited portion of ordinary
user and agent message text of the kind already stored in the hub's local transcript
cache. A title or message can contain sensitive text pasted by the user. The projection
omits connection credentials, account metadata, structured request bodies and answers,
tool data, attachments, drafts and journal positions. On Unix the snapshot file has
mode 0600, and Android stores it inside the app-private cache directory. Windows
stores it in the user's local application data directory by default. On Windows,
any override via `HIRD_DATA_DIR` must point to a directory private to that user. The hub's
cache remains hub-owned.

A saved frame allows switching between saved conversations. That navigation stays
local until the selection can be checked against the current index. All actions
that change hub state wait for a fresh view. The real controller attaches through the ordinary protocol
and applies replies and notifications in the background. The controller publishes the
current shell together once the index, projects, view preferences, inbox and initial
conversation load are ready. A removed row disappears and a new row follows existing rows
in its section. Surviving sections and rows keep their saved relative positions during
reconciliation. The next live ordering change uses the normal ordering, including
attention and unread priority. Android receives the changed sidebar
sections and the ordinary transcript delta. The first saved frame sends each provider logo
once and excludes row menus. There is no startup transition animation.
Commands from the saved frame expire even if they arrive after the switch. Native request
notifications use the live feed and its existing revision checks throughout.

#### Startup measurements

The expanded cache was tested with 120 non-archived conversations, each with a
120-item newest page. The cached pages occupy 7.03 MB in total. The first frame
reads the shell and its selected page. The other bodies stay on disk until opened.

| Current startup check | First row without cache | First row from cache | Populated layouts in the first 2 s |
| --- | ---: | ---: | ---: |
| egui OpenGL on WSL Xvfb, median of three cold processes | 706 ms | 104 ms | 3 → 2 |
| Android native controller on WSL, two messages per page | 602–604 ms | 35–42 ms | 3 → 2 |

The egui measurement excludes a project-only frame in the baseline. At handoff
the cached row order was preserved apart from the removed row. Text brightened
as the live controls became available, with the same rows and positions. The
native controller measurement observes serialized frames before Compose. In the
full 120-page test its first saved shell arrived after 36–37 ms, and an unopened
saved page was emitted about 155 ms after selection, before the refreshed index
arrived. The fixture confirmed that warming those pages issued only history reads.

The earlier startup measurements below used the same delayed index without the
full set of conversation pages.

The synthetic attach fixture has 120 conversations in three projects. It staggers three
index pages and changes two sidebar identities between the saved and current revisions.
The first meaningful frame has at least one conversation row. The layout count includes
that first populated layout and subsequent distinct populated layouts in the first two
seconds.

| Earlier surface and method | First row before | First row from snapshot | Populated layouts before → after |
| --- | ---: | ---: | ---: |
| egui OpenGL on WSL Xvfb, median of three cold processes | 688 ms | 67 ms | 3 → 2 |
| Android controller with its JVM frame merger, cold controller | 614 ms | 101 ms in the controlled run | 4 → 2 |

For egui, the baseline is main at `d689740b`. The same 1200 × 800 viewport is sampled
from the displayed X11 window. Its baseline also shows a project-only menu before the
first thread page. The Android comparison replays timed, synthetic attach frames through
the real Kotlin merger. It measures delivery and merging of the shell, without the
Android process launch or Compose presentation. The empty-cache run exercises the
baseline path in the same controller binary.

An Arch API 36 KVM run used the earlier APK source `9ff996c8` and three paired cold
launches. From the host issuing `adb shell am start` to its first observation of sidebar
data, the medians were 2,203 ms with no cache and 2,521 ms with a cache. The emulator
screenshots captured the saved list marked **Updating…**, and every warm trial preserved
the order of surviving rows when the changed data arrived. Polling the controller output
measured host observation of the first and settled views. It did not timestamp Compose
presentation or enumerate intermediate layouts within two seconds.
[Arch evidence](https://github.com/lelemm/hird/tree/9240dba3e26d7123965e5c8789f5eb7a575ed4e3/.exp/result/android/startup)

The subsequent compact frame reduced the first saved Android frame in the same fixture
from 694 kB to 121 kB. The WSL controller and JVM numbers above include that change.
A separate review run on a loaded WSL host measured 271 ms saved against 614 ms
empty. These measurements describe their test conditions.

A second Arch run with compact APK source `f59eaa04` used the same host observation
method and three paired launches. The median first projection was 1,248 ms empty and
894 ms saved. The three empty starts showed 1, 2 and 3 populated layouts by two seconds.
Each saved start showed one. Each saved reconciliation preserved the surviving row order
while removing one row and adding one. A screenshot verifies the painted **Updating…**
list. The host frame records establish the reconciliation and its order.
[Compact APK evidence](https://github.com/lelemm/hird/tree/1d2cf66f5c03897bb10f693fc58a6e3164ec7be6/.exp/result/android/startup/compacted-f59eaa04)

The Android controller fixture can be run on demand with
`cargo test -p hird-app --no-default-features --features glow,hub --test startup_snapshot -- --ignored --nocapture`.
Set `HIRD_STARTUP_TRACE` to a disposable file for that test and then for
`./gradlew --offline :app:testDebugUnitTest` to include the Kotlin merge timings.

### Restarting the hub

Both the Linux user service and the WSL system service use `KillMode=process` (P450).
Systemd signals only the main hub PID. On shutdown the hub releases its socket and lock and
drops its connection bridges. If the hub crashes, those bridges lose their streams. The
detached `hirdd serve` owns a separate target socket and inherits neither the hub's listener
nor its lock. It and the Codex daemon, Claude sessions and MCP bridges continue running
while the new hub connects through a new bridge to the same target socket. Journals supply
events recorded during that gap.

Windows uses a detached per-user startup and a separate `hirdd serve` as well. Closing the
hub drops its `hirdd connect` child. In a hub hosted in WSL, `hird.exe local-daemon` is the
Windows-side connection bridge, so it also exits when that stream closes. This frees the
installed executable for Setup while the Windows target's `hirdd serve` and its agents keep
running. [Hub service migration](install.md#restarting-a-systemd-hub)

On Windows both are one `hird.exe`, installed per user by an Inno Setup installer that stops
the window and the hub before an upgrade. Setup restores a wanted local hub with login
launch enabled through the per-user `Run` value `HIRD hub`. A fresh install leaves the
local hub off until the user enables it ([Installing HIRD](install.md)).

### Diagnosing target daemon crashes

A `hirdd connect` bridge starts the daemon under a small detached watcher. The watcher
outlives the original bridge, continues draining the daemon's stderr and records an unexpected
exit without restarting it. The next bridge connects or starts a daemon as usual. On the
affected target, check `~/.hird/logs/hirdd-crashes.log` (under `HIRD_HOME` if overridden).
Each JSON line records the time, build, PID, exit code or signal, and up to 24 KiB of stderr.
The log is private to the user and rotates at 512 KiB with one backup (`.1`). Clean exits
and handled startup refusals don't count as crashes. An explicit `hirdd serve` without a bridge
also records uncaught JavaScript exceptions, but needs its own service supervisor for native
crashes or signals. If WSL or the entire machine stops, the watcher may stop with it and
cannot record that exit.

### Index forwarding and background windows (P619)

The hub forwards each target's thread index to its windows itself, after its cache holds the
change (`crates/hird-hub/src/core/index_feed.rs`):

- **Coalescing.** A change that touches only volatile fields (activity time, preview, git,
  branch, repo, running commands, artifacts, related and child counts, wake, model) waits up to
  500 ms with the target's other held changes and leaves with them, the newest summary of each
  thread once. Any other change, and every removal, flushes what the target holds and goes out
  at once, after it. Held changes leave in the order the target made them, so a window's sync
  token never claims a change it has not received.
- **Patches.** A window that says `indexPatches: true` in `hub/hello` gets the change of a
  thread the hub already sent as `hub/index/patch { target, threadId, token, set, unset, hash }`:
  the top-level fields that differ, and `summary_hash` of the result. The window applies it only
  if the result has that hash; otherwise it asks `hub/index/get { target, threadId }` for the
  row the hub last sent, and its sync token waits until the answer. Windows that do not ask get
  whole summaries as before.
- **Background.** `hub/client/visibility { background }` (or `background` in the hello; a
  window that changed sides while its hello was unanswered sends the visibility once it is): a
  window in the background gets at once what changes a notification it shows (P620): the
  request reminder's list (as patches when it asked), an incoming agent call and its own
  calls, removals of threads that needed attention or had an exhausted budget, and the index
  changes that can move its "N need you" count — a thread that starts or stops needing the
  user, a change of its writer, a new thread that already needs the user, and a turn or writer
  change of an orchestration root whose budget is currently exhausted (when a root's budget
  becomes exhausted, the hub flushes its latest summary immediately so `budget_mark` stays
  exact). Every other index change (running, done, titles, volatile fields, non-exhausted root
  turns) and non-attention removal waits for its return; for a thread whose change it skipped,
  the next one is a patch from what it holds. Non-urgent hub broadcasts (rate limits, view
  changes for threads not needing attention or exhausted budgets, desktop updates that do not
  enter or leave `NeedsYou`, project icons, skill catalog, Tailscale status, discovery/provider
  updates, forge PR/schedule/target-browser/maintenance updates, and `mesh/budget/changed`
  events that do not flip exhaustion) are likewise deferred and replayed in arrival order
  (coalescing only known snapshot methods) on foreground return; upload progress is sent only
  in foreground with a current snapshot replayed for active uploads on return, and icon
  generation progress is foreground-only. It gets no target telemetry, no `hub/index/changed`, and
  no live events of the threads it has open. Its sync token does not move meanwhile. Coming
  back, it syncs every connected target from that token. On foregrounding, the optional
  `resume` field carries `{ target, threadId, position: { epoch, seq } }` for the selected,
  loaded conversation (P703). If that client was already subscribed, missed events and the
  hub's ring covers the gap, the hub sends the replay before answering visibility. Other
  missed threads stay in `resubscribe`, including an epoch mismatch or an incomplete ring.
  Live events stay held until each gap is covered in order. The desktop window is in the
  background while hidden in the tray, an Android hub controller while the app is stopped or
  the hub is not the one shown.
- **Ongoing notification (P711).** A phone opts in with `activityCounts: true` in
  `hub/hello`. Only that client gets `hub/notifications/activity { running, workers, unread }`.
  The first snapshot establishes support. After that, the hub only projects and pushes
  activity updates while at least one opted-in client is in the background (foreground clients
  compute counts from their sidebar), coalescing index, connection and view changes at most
  once every 60 s (above Tailscale's 45 s `sessionActiveTimeout` so periodic counts do not
  pin the radio awake) and reusing the cached snapshot on backgrounding when clean. The
  projection uses exhausted orchestration budgets from existing `mesh/budget` replies and
  `mesh/budget/changed` events, so a paused root stays out of the unread count. It sends only
  changed totals after the initial snapshot, with no index rows, sync token changes or idle
  sends. Attention still follows the immediate P620 path above. A hub without this extension
  ignores the option and the client keeps the previous wording.
- **Telemetry on demand.** Target telemetry is read only while a window is in the foreground,
  and forwarded only on a change of what a window shows or every 30 s
  ([03](03-protocol.md#target-telemetry)).
- **First listing.** A window that says `packedIndex: true` in its hello gets its full
  `thread/sync` listing (empty token) from the hub's cache once the hub's own sync of that
  connection is done, or while the target is offline. Pages run newest first, limited by the
  window's `maxBytes` before packing (its first page stays small), each in the answer's
  `packed` (`attach::PackedRows`: a key table, values repeated across rows — and long strings
  and objects inside them — sent once, defaults left out) with `changed` empty. A continuation
  token `hubpage:…` continues after the last row by order; the last page names the snapshot's
  token, so the next incremental sync goes to the target from there. Each page reads only its
  own rows, from the cache's newest-first index of each target's threads. An inactive thread's row
  is lean — no model, hold or artifacts (the capped preview stays: the sidebar filter matches it) — and an archived one also has no harness id
  or `reportsToParent`; every field a sidebar row draws stays. The window fetches the family of
  a thread it opens whole with `hub/index/rows { target, threadIds }`.
- **View list.** `hub/view/get { revision? }` answers `{ views: [], revision, unchanged: true }`
  when the window already holds that revision of the list, so a reattach over a lossy link does
  not fetch it again.

### Attaching over Tailscale

The [Android client](14-android.md) and [desktop window](07-ui.md#several-hubs-on-desktop)
attach to the hub from another device (P373, P377, P412, P434). When
the hub setting **`tailscaleAttach`** is on (**Settings → Android → Allow the Android
client over Tailscale**, [07](07-ui.md#android); off by default), the hub also accepts attaches
over TCP, on **port 47380** (`hird_hub::tailnet::TAILSCALE_ATTACH_PORT`), as well as on its
local socket:

- **Where it listens.** The hub asks Tailscale for this host's addresses (`tailscale status
  --json`: `Self.TailscaleIPs`) and binds each one, IPv4 and IPv6. It binds **only** those
  addresses, never `0.0.0.0` or `::`, so the port cannot be reached from any other network.
- **Who may attach.** For every accepted connection, before reading a byte from it, the hub runs
  `tailscale whois --json <peer address>` and `tailscale status --json`. It admits the
  connection only when the peer's `UserProfile.LoginName` equals this host's own login
  (`User[Self.UserID].LoginName`), compared without regard to case (logins are e-mail names). Any other peer — another user's device, a shared-in node, a
  tagged device, or one Tailscale cannot name within ten seconds — is closed at once, without a
  message. The refusal is logged with the peer's address. At most eight connections wait for
  this check at once; more are closed.
- **What it carries.** An admitted connection is an ordinary attach: the same frames, the same
  methods, the same `hub/hello` build rule as the local socket. `HubClient` offers [stream compression](03-protocol.md#compressed-frames)
  in every hello; once the hub agrees, both directions use `0x03` frames. The exception: only a client
  admitted here may send the frozen `hub/update/request`, which asks the hub to install a newer
  build on this computer ([install](install.md#updating-from-the-phone)). For the hub's direct
  lifecycle controls, a client admitted here is refused
  `hub/shutdown` whatever the builds, and `hub/settings/update` with `always` or
  `idleExitSecs`, with `remote_not_allowed`. It may still turn `tailscaleAttach` off, which
  only ends its own access. The client side is
  `HubClient::connect_tcp`. The hello result also names the hub, so a phone that knows
  several hubs can label them and see that two saved addresses reach the same one: `hubId`, a
  random id the hub makes on its first start and keeps in `hub.json`, and `hostName`, the
  hub machine's name (`COMPUTERNAME` on Windows). Both are additive; an older hub sends neither
  and the phone knows it by its address ([14](14-android.md#several-hubs-p405)). Both ends turn on TCP keepalive (idle 30 s, then 3 probes 10 s
  apart; the platform's defaults where it cannot set them). In the foreground this stays below
  Tailscale's 45 s heartbeat window on purpose: the path to the hub stays warm while the user
  is looking, and a dead link is noticed within about a minute
  ([foreground-keepalive](decisions/foreground-keepalive.md)). While the window is in the background the first
  probe waits 15 minutes on the client's end and 20 on the hub's (P620): nothing inside the
  tailnet needs a keepalive against NAT, and Tailscale keeps its own heartbeat (a disco ping
  every 3 s on a direct path) running for 45 s after every packet, so short probes kept the
  phone's radio awake. A request still reaches a live link at once; a hub machine that died
  silently is noticed within about 15 minutes, and the hub reaps a vanished phone within about
  20 minutes (a network change is checked at once, P618, and screen-on wakes the link, P703). That covers an idle link only: TCP keepalive
  says nothing while data is in flight, when TCP retransmits for many minutes instead. So the
  client also watches its own link while it waits for something. An established phone
  session on a mobile VPN allows extra time for the path to recover
  ([reconnection](#reconnection), P618, P700). Nothing is paired and nothing is stored: Tailscale already
  authenticates both devices, and the hub keeps no key, token or list of devices (invariant 12).
- **Reattaching.** The phone keeps its client state when the connection drops. In-flight calls
  fail with `connection lost` and their uncertain operations are never sent again. A dictation
  is the exception: its recording is kept and sent to a new dictation after the hello (P618,
  [voice plan](plan/voice.md#audio-on-the-attach-link-p618)). The next
  hello syncs the index with the last token and restores live subscriptions using each retained
  transcript's epoch and sequence. The hub can reuse positions it still recognises and falls
  back to a snapshot when needed. The phone keeps three recent transcripts alongside the open
  one and releases the subscription when it evicts a transcript.
- **When it changes.** Turning the setting off stops listening and closes every connection it
  let in. While the setting is on and Tailscale is missing, stopped, logged out, or the
  addresses cannot be bound, the hub reports why and tries again — after 1 s, then twice as
  long each time, up to a minute — and whenever the setting is turned on again (P451).
- **Every address, not some.** The hub keeps trying each of this host's Tailscale addresses it
  is not listening on yet, on the same schedule, while it listens on the others: an address can
  be in use (EADDRINUSE), or not assigned yet because the hub started before `tailscaled` was
  ready. Once it listens on all of them it asks Tailscale again every minute, so an address that
  appears later is bound and one that goes away is let go. The listening sockets are bound with
  `SO_REUSEADDR` on Unix, so an old connection in `TIME_WAIT` never blocks a bind (Windows does
  not need it and the option means something else there). Each try is one bind and, at most
  once a minute while nothing is missing, one `tailscale status`: no busy loop.
- **Status.** The state (`off`, `starting`, `listening` with the addresses and login,
  `unavailable` with the reason) is in `hub/status` and in the `hub/settings/get` and
  `hub/settings/update` answers (`tailscale`), and each change is sent as `hub/tailscale/status`.
  A degraded listener is `listening` with `retrying`: the `address:port`s it is still trying and
  why the last try failed (an additive field; an older window ignores it). The window shows it
  as *Listening on IPv6 only — retrying 100.x.y.z:47380 (Address already in use).*
- **A client never connects to itself.** The hub's port lies in Linux's ephemeral range
  (32768–60999). With the hub down on the same machine, a client's connect to the host's own
  Tailscale address can pick 47380 as its source port and connect to itself (TCP simultaneous
  open). That socket would hold the port and keep the hub from binding it. `HubClient::connect_tcp`
  checks after every connect: a connection whose local and peer addresses are the same is reset
  at once (no `TIME_WAIT` left) and reported as *nothing is listening*, like a refused connect.
  The window's next try waits as usual (1 s, doubling to 30 s).

The `tailscale` command is the one on `PATH`; on Windows the hub also tries
`C:\Program Files\Tailscale\tailscale.exe`, and on macOS the app bundle's `Tailscale`. It runs
with no console window. These are local commands on the host: no connection to a target is
opened for them (invariant 1).

### Connection diagnostics (P701)

The hub keeps a short history in RAM for up to 16 clients. Each gets up to 256 hub
observations and 256 phone events. A new client replaces the oldest disconnected client,
preferring to evict clients without phone support. A reconnect with the same view lease
reuses the history and the hub-local number. A process-local hash matches leases. The
numbers are only meaningful until this hub exits.

The hub records admission and successful hello, byte counts in both directions, writer
stalls and disconnect causes even when phone reporting is off. It samples active links
once a second and records changed byte totals every 30 seconds and on detach. A write
lasting at least a second or queued work without write progress can indicate backpressure.
A socket timeout may reflect TCP keepalive or unacknowledged data. The OS does not
always distinguish them. A frame above the receive limit or an out-of-memory I/O failure
is recorded as `memoryCap`. A stalled writer alone never triggers a diagnostic disconnect.

The listener projects its existing Tailscale admission and periodic status reads onto
the connected peer, matching the live socket by IP. Inactive peers have an unknown
path. For active peers, a current endpoint suggests a direct path. Otherwise a relay
without a peer relay suggests DERP. These samples cannot prove which path carried a
particular packet. Changes to path or last handshake
produce an event. No address, relay name, device identity or raw status enters the ring.

**Diagnostic telemetry** (`diagnosticTelemetry`, off by default) permits a capable phone
to contribute events after attach and on request. Disabling it immediately cancels
pending reads and clears phone events on this hub. The [agent tool](10-agent-mesh.md#connection-diagnostics)
can still read the hub observations. It cannot enable uploads. The [protocol](03-protocol.md#connection-diagnostics-p701)
keeps both the request and the answer on existing connections. Events carry fixed codes
and numeric measurements only. No message content, file paths, audio, keys or error text
are copied. The history disappears when the hub exits.

### Moving the hub

**Confirmed (P408, P409, P411–P413, P415, P416).** Desktop and phone clients can move the hub to one of its targets: a
Linux SSH server, one of this PC's WSL distros, or this PC's Windows. Tailscale is only how phones
reach it; the PC's window reaches it through the target's own path (`wsl.exe` or `ssh` to `hird
hub-bridge`, [15](15-hub-transfer.md#the-pcs-window-p415)). The hub uses the target's existing daemon connection for the install and data transfer.
The destination starts when the old hub closes this connection, after the old hub releases its
other target connections. In WSL the new hub runs as a systemd system service, which the PC installs as root through
`wsl.exe -u root` once the old hub has exited. The service starts with the distro, which WSL
starts on demand ([15](15-hub-transfer.md#into-this-pcs-wsl-p416)). Client methods follow the usual `hub/hello` build check.

| Attach message | Purpose |
| --- | --- |
| `hub/transfer/candidates {}` | Lists every target with its ID, label, eligibility and a reason when it cannot host the hub; from a hub that announces `tailnetMachines`, also the other machines of its Tailscale login that are not targets yet (P632, [15](15-hub-transfer.md#other-machines-on-the-tailnet-proposed-p632)). |
| `hub/transfer/start { opId, targetId }` | Starts one confirmed attempt and returns `{}` upon acceptance. |
| `hub/transfer/progress { opId, targetId, phase, done?, total?, message? }` | Reports checking, installing, copying, handing over, moved or failed. Byte counts are optional. |
| `hub/moved { hubId, address, hostName }` | Tells clients where to reattach and which saved hub to update. |

During hand-over the old hub refuses state-changing client requests with `hub_moving`. The PC
records the move in `moved.json` and uses it on the next launch. Desktop clients keep one active
attach and save their hubs in local window settings. [Hub transfer](15-hub-transfer.md)

## The single-connection rule

**Decided.** For each target the host holds exactly one open connection, and it is a plain
byte stream: the standard input and output of one child process. The hub holds it; the window
never opens a connection of its own.

| Target | The one child process | Notes |
| --- | --- | --- |
| Local (Windows) | `<private runtime> hirdd.mjs connect` | Direct launch. |
| Local (Linux hub) | `sh -c <stage 0>` | The shell replaces itself with `hirdd connect` using the same installs as SSH. |
| SSH | `ssh -T … -- <host> <one-line stage 0 loader>` | One SSH session, one exec channel, no PTY, no connection sharing. |
| WSL | `wsl.exe -d <distro> [-u <user>] --exec <bootstrap>` | One `wsl.exe` per enabled WSL connection. |
| Tailnet | No child: one TCP connection over Tailscale to the machine's `hirdd` on port 47381 | A header, an answer, then stage 0 or the protocol ([Tailnet](#tailnet)). |

For [full-text search](05-threads.md#full-text-search-proposed-p631), the hub multiplexes
one `search/text` request on each selected connection advertising `textSearch`. It sends
them concurrently, gives each daemon 700 ms and stops waiting at one second. Late answers
are discarded. The store worker joins the matches to cached summaries by target and thread
id, without loading transcripts.

### What a target is

A target is **a user on a machine**: `local`, *user@host:port* over SSH, *user in a distro*
on WSL, or a machine (or a distro on it) of the user's tailnet. `hirdd` runs as that user, sees that user's harness sign-ins and conversations, and
keeps its state in that user's home directory.

So two connections to the same machine as different users are two targets, each with its own
one connection and its own `hirdd`. That is the only way one machine ever gets more than one
connection, and it is deliberate — the two users share nothing. The settings UI warns when a
second user is added for a WSL distro, because every extra `wsl.exe` session is exactly what
the single-connection rule exists to keep to a minimum.

Everything is multiplexed inside that stream by the [HIRD protocol](03-protocol.md): requests for
every provider instance, event streams for every thread, and binary file uploads. Nothing in
the design may open a second channel "just for" uploads, health checks, or directory listings.
Even the "test connection" button in settings reuses the live connection when there is one.

Consequences worth stating:

- The fan-out to harnesses happens **on the target**, between `hirdd` and local sockets or child
  processes. Ten Codex daemons on one host are still one connection from the hub.
- **Agents on different targets talk through that same connection.** A message from a thread
  on one target to a thread on another goes target → hub → target, on the two existing
  streams. Targets never connect to each other.
- Installing or upgrading `hirdd` on a target must also happen in-band on that same stream
  (see [Bootstrap](#bootstrap)).
- **One stream means one queue, so the queue needs priorities.** Over a slow link, a single
  large frame can hold the wire for seconds. Stop, approve, and other control messages must not
  wait behind an upload or a long history page. The protocol therefore schedules control traffic
  ahead of bulk traffic in *both* directions and keeps bulk chunks small
  ([protocol: scheduling](03-protocol.md#scheduling-and-flow-control)).

## Transports

The transport layer has one job: produce a reliable, binary-clean, bidirectional byte stream to
a `hirdd` on the target, and report when it drops.

```rust
// hird-transport (sketch)
pub trait Connector: Send {
    /// Spawns the one child process for this target and completes the bootstrap handshake.
    fn connect(&self, ctx: &ConnectCtx) -> BoxFuture<'_, Result<Stream, ConnectError>>;
}

pub struct Stream {
    pub reader: Box<dyn AsyncRead + Send + Unpin>,
    pub writer: Box<dyn AsyncWrite + Send + Unpin>,
    pub child: ChildGuard, // kills the child when dropped
}
```

### Local

The hub registers a Local target for the current Windows user, including on upgrade from
a build that did not register one. A disabled Local target stays disabled. The Windows
installer includes the private runtime and daemon bundle. On first connection the hub copies
them into versioned directories under the native daemon's home before spawning the runtime
directly. The copies let a serving daemon and its tool bridges outlive installer upgrades.

The Windows daemon's bridge uses a local named pipe with TLS pre-shared-key authentication
in both directions. The key is created under the start-up lock and stored in the daemon's
Windows user profile, including when the daemon's home is configured on another drive.
The same bridge reconnects to an already serving daemon. POSIX
daemons use the user-only Unix socket.

### SSH

**Decided:** HIRD drives the system OpenSSH client (`ssh`, `ssh.exe`) as the one child process.

- It honours `~/.ssh/config`, agents, `ProxyJump`, hardware keys, `known_hosts`, and every
  corporate quirk already solved on the user's machine.
- Windows has shipped `ssh.exe` since Windows 10 1809.
- Prompts happen only during [Setup](#setting-up-an-ssh-connection): the password or key
  passphrase is answered through `SSH_ASKPASS`, which points at the HIRD binary, so it comes
  from HIRD's own window. A new host key is confirmed in the window before any login.

Invocation shape (`hird-transport`, `ssh.rs`):

```
ssh -T -o ControlMaster=no -o ControlPath=none -o EscapeChar=none -o ServerAliveInterval=15
    -o StrictHostKeyChecking=yes -o UserKnownHostsFile="<HIRD's known_hosts>" ~/.ssh/known_hosts …
    -o BatchMode=yes [-o IdentitiesOnly=yes -o IdentityFile=<HIRD's key>] [-p <port>] [-l <user>]
    -- <host> "exec sh -c 'eval \"\$(dd bs=1 count=<n> 2>/dev/null)\"' hird-stage0 'HIRD_…=…'"
```

- `-T` and `EscapeChar=none` keep the stream binary-clean; `ControlMaster=no` and
  `ControlPath=none` keep it from sharing (or offering) a multiplexed master connection.
- **A normal connection never prompts** (`BatchMode=yes`). It uses HIRD's own key when HIRD
  set the server up, otherwise whatever the user's `ssh` is set up with (agent, config, keys).
  A refused login, an unknown host key, or a changed one fails with a plain-words message.
- **The remote command is a one-line loader** and stage 0 itself is the first thing written on
  standard input (P38): the command passes through the user's login shell, whatever it is.
- Reconnection is the hub's supervisor's, with capped backoff, as for every transport.

**Verified on Linux** against OpenSSH 9.6 (a throwaway `sshd` in the tests). On Windows the
same arguments go to `ssh.exe` with no console window; that path is built but not yet run
against a server.

**Decided:** SSH targets are POSIX machines — Linux, including musl distributions; macOS works
as a side effect. Windows machines reached over SSH are not supported in the MVP. Windows is
supported as the local machine and through WSL.

The `Connector` trait keeps room for an embedded SSH client later, for machines without `ssh`.

#### Setting up an SSH connection

**Decided:** adding an SSH connection is a guided setup that ends in password-less access, and
HIRD can undo what it set up.

A connection is **host**, **port**, and **user** (plus a display name). With a host and a
valid port, **Setup** reaches the server and asks the user to confirm its host key. Then:

```
 Setup
   │
   ▼
 1. Try to log in with no password          ssh -o BatchMode=yes …
   │
   ├─ works ──────────────────────────────► READY · access was already in place
   │                                          (Revoke is disabled: HIRD installed nothing)
   ▼ fails
 2. Ask for a password — or a key file (PEM)
   │
   ▼
 Connect
   │
 3. Log in with what was given ── fails ──► show the SSH error; let the user try again
   │
   ▼ works — and in that same session:
 4. Install a HIRD key for this user         append one line to ~/.ssh/authorized_keys
   │
   ▼
 5. Log in again with the HIRD key only  ── fails ──► say why; remove the line just added
   │
   ▼ works
 READY · set up by HIRD                      (Revoke is enabled)
```

How each step works:

- **Host key first.** On the very first contact the server's host-key fingerprint is shown and
  must be accepted. A host key that later *changes* stops the connection with a clear warning;
  HIRD never accepts a changed key on its own.
- **The key is HIRD's own.** Step 4 does not reuse the user's personal keys. HIRD generates a
  dedicated key pair for this one connection (Ed25519), keeps the private half in its data
  directory readable only by the user, and installs the public half on the server with a
  comment identifying it: `hird:<this machine>:<connection id>`. From then on the connection
  uses that key and nothing else (`-i <key> -o IdentitiesOnly=yes`).
- **The password is used once and never stored.** It lives in memory for the length of step 3,
  reaches `ssh` through the askpass callback, and is wiped. It is never written to settings,
  the cache, or a log.
- **A key file (PEM) is treated the same way.** It is used for the step-3 login only, and HIRD
  then installs its own key. The connection never depends on a file the user might move, and
  Revoke has exactly one thing to remove. If the file has a passphrase, it is asked for once.
- **Installing is careful.** The remote command creates `~/.ssh` (mode `0700`) and
  `authorized_keys` (mode `0600`) if missing, and appends the line only if it is not already
  there. It never rewrites or reorders existing entries.
- **Step 5 is the proof.** Some servers accept passwords but not keys, or keep authorised keys
  somewhere else. If the key login fails, HIRD says so, removes the line it added, and leaves
  the connection not set up rather than half-working.

**Revoke** undoes step 4 and is available only when HIRD performed it:

1. Close the live connection to that target.
2. Log in with the HIRD key and remove exactly the line holding that public key — matched by
   the key itself, not by its comment — writing the file atomically.
3. Delete the local key pair, and mark the connection as not set up.

If password-less access already existed before Setup (step 1 succeeded), HIRD installed nothing
and Revoke is disabled: there is nothing of HIRD's to remove, and removing the user's own
access would be wrong. Each connection records which case it is.

If the server cannot be reached when Revoke is pressed, HIRD says the server still holds the
key, shows the exact line to remove by hand, and keeps the local key until the user confirms.
Removing a connection from settings offers Revoke first when it applies.

**The single-connection rule still holds.** Setup and Revoke use a few short SSH sessions, one
after another, and only while the target has no live connection. They are never open alongside
it. The last step of Setup can simply become the target's one live connection.

Hosts that are already configured — an alias in `~/.ssh/config`, an agent, a jump host — go
through the same Setup button: step 1 succeeds and the connection is ready. Settings can import
hosts from `~/.ssh/config` to pre-fill the form.

##### How the hub does it

Setup, Verify, and Revoke are the hub's (`hub/ssh/*`, in `hird-hub`'s `protocol` and `ssh`
modules); the window only sends the steps and shows their answers (P45).

| Step | Sessions |
| --- | --- |
| Reach | `ssh -G` resolves the target host, port, and any `HostKeyAlias`. A short `ssh` connection to that address uses the system client's default key exchange and prefers Ed25519, followed by ECDSA and RSA with SHA-2. It offers no credentials and opens no session channel. It captures the key in a temporary HIRD-owned `known_hosts` file and shows its `SHA256:` fingerprint for confirmation (P433). |
| Confirm + probe | The confirmed key goes into **HIRD's own** `known_hosts` (`<data>/ssh/known_hosts`), never the user's (P40). Then `ssh BatchMode=yes … echo` with the user's own setup: works → *already in place*, recorded, Revoke stays disabled. |
| Sign in + install | `ssh-keygen` makes HIRD's Ed25519 key (`<data>/ssh/keys/<server>/id_ed25519`, user-only). One session signs in with the password (`PubkeyAuthentication=no`) or the key file (`IdentitiesOnly=yes`), and runs the install script: `~/.ssh` `0700` and `authorized_keys` `0600` if missing, the line appended only if its key is absent. The session then **waits** (P42). Sign in is refused (*Revoke it first*) while HIRD's key for the server is on this hub; a record whose key is not here (lost before a hub move) does not block it, and the new key's record replaces it. |
| Proof | A second login with HIRD's key alone. Works → the waiting session is told `KEEP` and records the line in `~/.hird/ssh/<id>` on the server; fails → `REMOVE`, and the line is removed and its absence checked. If the hub goes away, the session ends and the server removes the line itself. |
| Revoke | The target's connection is closed first. A login with HIRD's key runs the revoke script: every line in which some field equals HIRD's key is dropped, the file is rewritten atomically (temporary file, `mv`), and the key's absence is checked; then HIRD's key and record are deleted. Unreachable, or HIRD's key no longer accepted → `ssh_unreachable`, the key is kept, and the window shows the line to remove by hand. Revoking twice is a no-op; Revoke where access was already in place is refused (`nothing_to_revoke`). |

**The password never touches a disk.** The window moves it from its zeroised buffer into the
one `hub/ssh/signIn` request. The hub moves it into a zeroised buffer and serves it once, over
a one-shot user-only local socket, to the `SSH_ASKPASS` helper (the `hird` binary itself,
which `ssh` runs with the socket's path and a random token in its environment — never the
secret). The secret is wiped as soon as the sign-in is over (P41). The attach protocol's
frame buffers and the JSON value of that one request are transient and not zeroised.

**The single-connection rule is enforced by the hub** (P44): a setup step is refused with
`target_connected` while the server has a connection open or being opened, and a connection
attempt waits out a running setup step. The record of what HIRD did is kept per server in
`hub.json` (P43), so it applies to every target of that server.

**Verified on Linux** (OpenSSH 9.6): a throwaway `sshd` runs the whole matrix in
`crates/hird-hub/tests/ssh_setup.rs` — key-file setup, verify, revoke leaving exactly the
original lines, revoke again, access already in place, a failed proof, setup refused while
connected, and a turn end to end. A non-root `sshd` cannot check passwords, so the password
case puts a stand-in in front of `ssh` that asks `SSH_ASKPASS` exactly as `ssh` does.

**Verify (spike S9):** the askpass flow for a password and a key passphrase through
`ssh.exe` on Windows, with no terminal attached (Linux is verified).

### WSL

Only offered on Windows hosts, and **off by default**. When the user turns it on, the hub
lists the installed distros (`hub/wsl/distros`, from `wsl.exe -l -v` and `-l --running -q`,
which start nothing; note: they print UTF-16LE) and the user adds the ones they want from a
dropdown that starts on Windows' default distro.

**Decided:** a WSL connection is a **distro** plus an **optional user**. A distro can have
several Linux users, each with its own home directory, harness sign-ins, and conversations.
Left empty, the connection runs as the distro's default user; filled in, it runs as that user
(`wsl.exe -d <distro> -u <user> --exec …`). The user field is validated against the distro
when the connection is tested.

Each enabled WSL connection gets one long-lived `wsl.exe` child. The same distro may be added
more than once with different users; see [what a target is](#what-a-target-is).

Before stage 0, that child can fill in `CODEX_HOME` and `CLAUDE_CONFIG_DIR` from exports in
the selected user's `~/.bashrc`. It runs the file in an isolated interactive Bash with no
terminal, discards its output, and gives it two seconds plus one second to terminate.
Inherited values take precedence. If Bash or `timeout` is unavailable or the profile times
out, startup continues with the inherited environment. A daemon
started by the bridge inherits these directories. An already serving daemon keeps the
environment it started with until it exits or hands over through the normal update path.
These values are only the daemon's environment: an instance's own harness home (`home`, P300,
[04](04-providers.md#harness-home)) wins over them, and so does the variable in its `env`.

Two things to prove before building on WSL (spikes S2 and S8):

- **Binary-clean pipes.** Standard input and output through `wsl.exe` must pass arbitrary bytes
  in both directions, with no newline or encoding translation. If they do not, a text-safe
  encoding is selected for that transport — and it must be selected *before* any binary install
  bytes are sent, not negotiated afterwards.
- **Lifetime.** WSL can shut a distro down, which stops `hirdd` and any turn running in it.
  How and when that happens is what the spike measures.

**Decided:** HIRD does not keep a distro alive artificially, and it does not start one behind
the user's back. When a WSL distro that has an enabled connection is down, the host shows a
notification — *"WSL distro Ubuntu is not running"* — with **one action: Start it** (HIRD
connects, which boots the distro). It is not a choice between starting and disabling (D96):
while the distro is down, **its threads stay visible but are disabled** — readable from the
cache, with the composer and every action unavailable and a single line in its place, "Ubuntu
is not running · Start it". Pressing Start it — on the notification or in any of its threads
— boots the distro, HIRD connects, and the threads become responsive again by themselves.
Turning a WSL connection off remains a setting on the Targets page, not something offered
here. Turns that were running when the distro stopped are shown as interrupted, with
everything the harness had saved.

Because merely running `wsl.exe -d <distro>` boots a distro, the automatic reconnect logic does
not apply to WSL as it does to SSH: HIRD first checks the distro's state with
`wsl.exe -l -v`, which does not start anything, and reconnects by itself only when the distro
is already running.

### Tailnet

Machines on the user's own tailnet are reached over Tailscale, not SSH
([tailnet-transport](decisions/tailnet-transport.md)). The target's transport is
`{"kind":"tailnet","node":"<stable node id>","host":"<MagicDNS name>"}`, with
`"wsl":{"distro":…,"user":…}` for a WSL distro on that machine (a Windows PC), which is reached
through the PC's own listener.

The hub builds the connector itself (`hird_transport::tailnet::TailnetConnector`, from
`HubConfig::tailnet_targets`), as it does for SSH. On every attempt:

1. **Where is the machine.** The hub asks its Tailscale (`tailscale status --json`, through
   the `Tailnet` trait) for the peer whose `ID` is `node`. A peer that is not `Online` is not
   dialled: the target is shown offline with *‹host› is offline on the tailnet*, and the
   supervisor tries again with its usual backoff. There is no SSH fallback. `host` is only
   for display.
2. **Dial.** It connects to each of the machine's Tailscale addresses in turn on port 47381
   (20 s each), with the same TCP keepalive as an attach over Tailscale. The listener asks
   `tailscale whois` who is connecting before reading a byte. Before it dials, the hub reads
   the machine's secret from `<data>/tailnet/secrets.json` (`0600` in `0700`, keyed by the
   machine's node id and shared by every target of that machine, read when the target's
   connector is built) and its
   own stable node id (`Self.ID`). A target with no secret for its node is not dialled: *HIRD
   has no secret for this machine; use Use Tailscale or Add machine again.*
3. **Header.** One line of JSON, at most 16 KiB:
   `{"target":"host"|"windows"|{"wsl":{"distro":"Ubuntu","user":null}},"env":{"HIRD_…":"…"},"stage0Bytes":<n>,"nonce":N_h}`.
   `"windows"` is the PC's Windows behind a WSL distro that is the node (transport
   `windows: {}`); the hub sends it only for such a target. `env` carries only `HIRD_[A-Z0-9_]+` names with values free of line breaks and single
   quotes (the rule of the SSH remote command); `stage0Bytes` is the length of the stage 0
   program; `nonce` is 32 random bytes, hex.
4. **Proof** ([tailnet-hub-secret](decisions/tailnet-hub-secret.md)). The listener answers
   `{"challenge":{"nonce":N_l,"proof":…}}`. The hub checks that proof in constant time; on a
   mismatch it closes and says *This machine's listener could not prove it is HIRD's; another
   program may hold port 47381.*, sending nothing more. Otherwise it sends `{"proof":…}`. Each
   line is read within 15 s and at most 16 KiB.
5. **Answer.** One line of JSON within 15 s, at most 16 KiB.
   `{"ok":true,"os":…,"stage0":true|false}` goes on. `{"error":{"code","message","hubs"}}`
   (`notOwner`, `notSetUp`, `noSecret`, `badProof`, `badRequest`, `unavailable`) fails the
   attempt with the listener's own sentence, and `notOwner` names the hubs the machine serves.
   An error may also come instead of the challenge. `noSecret` and `badProof` tell the user to
   use **Use Tailscale** or **Add machine** again.
6. **Stage 0 or not.** With `"stage0":true` the listener runs `sh -c 'eval "$(dd bs=1
   count=<n> 2>/dev/null)"' hird-stage0 'HIRD_…=…'…` as argv, with no shell in between (for a
   WSL target behind `wsl.exe -d <distro> [-u <user>] --`), and bridges the connection to it.
   The hub then does exactly what the SSH connector does: it writes the program first and runs
   [stage 0](#stage-0) to the hand-over. With `"stage0":false` (a native Windows machine, or
   `"target":"windows"`, for which the distro's listener runs the Windows HIRD's
   `hird.exe local-daemon` through WSL interop) the listener already runs an installed
   `hirdd connect`, and the connection is the protocol stream at once.

The TCP connection is the target's one connection: no child, no second channel.

#### Getting a machine onto Tailscale

The hub runs these steps itself, over connections it owns, through the attach methods
`hub/tailnet/*` ([03](03-protocol.md#tailnet-enrolment)). Each carries the window's operation
id; every step is announced with `hub/tailnet/progress`, and an answer lost with a dropped
connection is reported as unknown, never sent again.

- **Use Tailscale** (`hub/tailnet/switch`) on an SSH target that is connected and whose
  `hirdd` has the `tailnetEnroll` feature, when Tailscale tells the hub its own node
  (`Self.ID`):
  1. **Before anything is sent**, the hub reads its own login's machines from Tailscale
     (`tailscale status --json`: this host and every untagged, not shared-in peer of the same
     login, any system). When the SSH host names one of them (by name, MagicDNS name or address)
     and that machine already has another host tailnet target, the switch is refused (one user
     per machine, by node).
  2. `tailnet/enroll { opId, hub: { node, name, secret } }` on the live SSH connection, with a
     fresh secret from the OS CSPRNG ([tailnet-hub-secret](decisions/tailnet-hub-secret.md)).
     If the machine answers `listening: false`, or refuses, nothing changes, no secret is kept,
     and the reason (its `needs`, or the error) is shown.
  3. **The machine must be of the hub's own login.** The hub reads its login's machines again
     and looks for the node the machine answered with. A machine signed in to another login (or
     tagged, or shared in) could never be reached: its listener admits only its own login. So
     is a machine that already has another user's host tailnet target. In either case the hub
     sends `tailnet/release` over the same connection to undo the enrolment, keeps no secret,
     and says why, with *Nothing was switched*.
  4. The hub keeps the secret in `<data>/tailnet/secrets.json` under the machine's node,
     replacing an earlier one; the machine's other running tailnet targets reconnect with it. The target's transport becomes `{ kind: "tailnet", node, host }` under the
     **same id**, so its threads and their view state stay; its SSH route is kept as
     `previousSsh` for **Back to SSH** (below). The SSH connection is closed.
  5. The hub connects over Tailscale and **waits for the target to answer there**
     (`initialize`), at most a minute. The answer says whether it did (`connected`). It carries
     the machine's `needs` (for example `linger`, with the command the user can run), which the
     window shows as warnings on the row. HIRD runs none of them.
  6. **HIRD's SSH key.** If HIRD installed its key on that server and no other target still
     reaches the server over SSH with it (then it is kept, and the window says so):
     - When the target's `hirdd` has `sshKeyRemove`, the key is removed **only once the target
       answered over Tailscale, and over that connection**: `sshKey/remove { opId, key, id }`.
       `hirdd` removes every line of `~/.ssh/authorized_keys` holding exactly that key, and only
       if its own record of installing it (`~/.hird/ssh/<id>`) names the same key; then the hub
       deletes its copy of the key and records it as revoked. No SSH session is opened beside the
       Tailscale connection (invariant 1). A target that does not answer within the minute keeps
       the key, so it can still be reached over SSH; the window says so. A refusal, or an answer
       lost with the connection, shows the complete line to remove by hand. While the key stays,
       the server's SSH record names the tailnet target (`tailnet`), the target's row offers
       **Revoke**, and `hub/ssh/revoke` sends `sshKey/remove` over that target's connection; when
       it is not connected, Revoke is refused rather than signing in over SSH beside it.
     - With an older `hirdd`, Revoke runs before the Tailscale connection, in its own short SSH
       session while no live connection exists. If Revoke cannot remove the line (or SSH is not
       available in this hub), the switch still goes on and the window shows the complete line to
       remove by hand, as Revoke does; the record stays until it is gone.

  Every step is recorded in `<data>/tailnet/ops.json` (`0600` in `0700`; no secret) as it
  begins, for **Use Tailscale**, **Add machine…** and **Remove** alike, and the record goes when
  the operation answers. An operation still recorded when the hub starts was cut short by its
  stop: `hub/tailnet/machines` lists it under `interrupted`, with what may have happened at the
  step it reached, until a window dismisses it (`hub/tailnet/dismiss`). Nothing of it is sent
  again (invariant 10).
- **Add machine…** (`hub/tailnet/add`) for a machine `hub/tailnet/machines` lists: an online
  machine of the hub's own Tailscale login that no target uses yet (by name, address or node
  id). The window first reads and confirms the host key with `hub/ssh/reach` as SSH Setup does;
  the confirmed key goes into HIRD's `known_hosts`. Then the hub runs **one short SSH session**,
  only while no live connection to that server exists: it signs in with Tailscale SSH or the
  user's own `ssh` setup (`BatchMode`, never prompting), or, after the server refused that
  (`ssh_sign_in_needed`), with the password or key file the user then gives, used once through
  the askpass helper and wiped. That session runs stage 0 and `hirdd connect`, then `initialize`
  and `tailnet/enroll` (with a fresh secret), and closes. HIRD generates no SSH key, writes
  nothing to `authorized_keys` and records no SSH key, so there is nothing to revoke. Only if the
  machine says `listening` does the hub add a `tailnet` target (`hub/targets/add`), keep the
  machine's secret before the target first connects, and connect. A machine with no SSH
  server must join from the machine itself ([tailnet-transport](decisions/tailnet-transport.md#joining-from-the-machine-owner-2026-12-17)).
- **Remove** (`hub/tailnet/remove`) of a `tailnet` target: when it is connected and has the
  feature, `tailnet/release { opId, node }` first, then the target is forgotten. When it is not
  connected (or cannot be told), it is forgotten anyway and the window says the machine still
  lists this hub in its `~/.hird/hubs.json`. When another target of the same machine stays (its
  host or a WSL distro on it), the machine is not told and the window says why. A WSL target is
  never asked to release (the entry is in the host side's `hubs.json`): removing it last
  forgets it and says the machine still lists this hub. The hub deletes the machine's secret
  with its last tailnet target. A machine has at most one host tailnet target (one user per
  machine over Tailscale, [tailnet-hub-secret](decisions/tailnet-hub-secret.md)); Use Tailscale
  and Add machine refuse a second.

- **Move to Tailscale: the check** (`hub/tailnet/plan`, `hub/hello` `tailnetMigrate`;
  [design](design/ssh-to-tailnet-wizard.md#step-1--check)). Read only: nothing is written on the
  hub or on any target. The hub sends `tailnet/probe` to every connected SSH target whose
  `hirdd` has `tailnetEnroll` and `tailnetProbe`, each over its own live connection (invariant 1),
  all at once, and reads its own login's machines (`tailscale status --json`). It waits at most
  20 seconds; a target that has not answered is shown as such, and nothing is sent again.
  `tailnet/probe` reads the machine's own Tailscale (in WSL only the distro's own), the service
  manager and linger, `hubs.json` (no secrets), WSL facts (distro, networking mode, the PC's
  name from interop `hostname.exe`) and whether 47381 can be bound (a test bind, closed at once).
  The hub then:
  1. groups the targets by machine: by the node the probe names, by the PC's name for WSL
     distros and Windows, else by the SSH host (a host that names a machine of the login goes to
     that node);
  2. on a PC with WSL distros, picks the **one node** that serves this hub: only a side signed in
     to the hub's login, untagged, that the hub sees online counts. Windows alone or a distro
     alone is the node; both: Windows, unless the window chose the distro (`choices`); neither:
     every target of the PC *Cannot move*. A side that **already serves this hub** stays the
     node, online or not, and no other is offered: an existing tailnet target belongs to the PC
     when its node is a distro's own node a probe named, or the hub's own peer whose HostName is
     the PC's name (Windows, or a distro node, which WSL names after the PC). A side renamed on
     Tailscale away from the PC's name is not recognised (known limit; the hub records no PC on
     a tailnet target);
  3. judges every row: Tailscale missing, stopped or signed out, the hub not seeing the peer,
     linger off, port 47381 held → *Needs a fix* with the command (HIRD runs none); another
     login, a tagged node, no systemd user manager → *Cannot move*; not connected → *Offline*;
     an older `hirdd` → *Update HIRD first*; a distro behind its PC's Windows node, or Windows
     behind a distro's node → *Through ‹side›* once that side can move; two host users of one
     node → *Choose one*, or *Cannot move* when the node already has a host tailnet target.
     Windows sign-in, macOS and another hub in `hubs.json` are warnings.

- **Move to Tailscale: the move** (`hub/tailnet/migrate`;
  [design](design/ssh-to-tailnet-wizard.md#step-4--move)). The run belongs to the hub, not to a
  window: closing the window does not stop it, and every client sees it
  (`hub/tailnet/migration`, `…/get` for one attaching mid-run). The hub:
  1. checks the chosen targets as the plan does (same probe, same rules, the window's node
     choices) and orders them: **one machine at a time**, machines with no running turns first;
     within a machine its own target (host, or a distro with its own node) before the distros
     behind it;
  2. for each machine: with *Wait until a machine has no running turns* it waits until the
     machine is idle (it never stops a turn); probes the machine's targets **again**, just
     before; and moves each target that is still *Ready* (or *Choose one*, or *Needs a fix* the
     user chose to move anyway). A host goes through the steps of **Use Tailscale** above, with
     its own operation id derived from the run's. A WSL distro reached over SSH (its own `sshd`,
     or a `via` route) whose PC is now a tailnet target of this hub is **rerouted**: its
     transport becomes `tailnet { node: PC, host, wsl: { distro, user } }` under the same id, the
     user being the Linux user the probe saw. Nothing is enrolled in the distro: the PC's
     `hubs.json` entry and secret already cover it. HIRD's key on the distro's `sshd` goes over
     the new connection, as for a switch. Windows behind a distro's node is not moved yet (it
     needs the reverse bridge) and says so;
  3. after the **first** machine, if any of its targets did not move, pauses and asks
     (`continue` / `stop`); later failures do not pause. **Stop** finishes the machine under way;
     the rest stay *Not started*;
  4. writes the run to `<data>/tailnet/migration.json` (`0600` in `0700`, no secret) before each
     step and after each answer. An answer lost with a dropped connection makes that target *Not
     known*; nothing is sent to it again and the run goes on. When the hub starts with a run
     still under way in that file, the run is *Interrupted*: the step under way is *Not known*
     (only a probe under way counts as *Not started*), the rest *Not started*, and nothing
     continues by itself. A finished run is kept until a window closes it or starts another.
- **The kept SSH route.** Every switch to Tailscale (Use Tailscale, the move, a reroute) keeps
  the target's SSH route (`host`, `port`, `user`, `via`; the SSH record of HIRD's key is found by
  the same host, port and user) as `previousSsh` in the target's settings, until **Forget SSH
  route** (`hub/tailnet/forgetSsh`). HIRD never drops it on its own. Older builds keep it as a
  field they do not know.
- **Back to SSH** (`hub/tailnet/revert`) on a tailnet target with `previousSsh`: when it is the
  machine's last tailnet target of this hub and not a distro behind its PC, `tailnet/release`
  over the **live tailnet connection** first (not connected: the machine is not told and the
  answer says it still lists this hub); then the transport becomes the kept SSH route under the
  same id; the machine's secret goes with its last tailnet target; the SSH record's link to the
  tailnet target is cleared; the tailnet connection is closed, and only then does the SSH
  connection start (invariant 1). If HIRD's key was removed, the answer says so (`setupNeeded`)
  and the row needs SSH **Set up…** (one sign-in).
- **The send hold.** From the moment a target's route changes (switch, reroute, Back to SSH)
  until it connects again, at most the switch's wait, new state-changing requests routed to it
  wait in the hub and then go out on the new connection; if it does not connect in time, they
  fail as not sent. A request already on the wire when the old connection closed is shown as not
  known, never re-sent.

Removing any target keeps its threads' view state (settled, pinned, muted) in the drafts store
under the target id, so the same id coming back finds it again.

### Paths

A path on a target is not a path on the host. A Windows path, a WSL path, and a remote Linux
path follow different rules even when they name the same disk. Target paths therefore travel as
an opaque `TargetPath` value that only `hirdd` on that target interprets. The host never parses,
joins, or normalises them, and never stores them in a host `PathBuf`.

## Bootstrap

Getting `hirdd` onto a target without a second connection, and without requiring anything to be
installed there first.

### What gets installed

**Decided:** `hirdd` is self-contained. A target needs the harness CLIs it wants to use and a
POSIX shell — not Node.js, not npm.

`hirdd` on a target is two artefacts under `~/.hird/`, installed and upgraded independently:

| Artefact | Path on the target | Size | Changes |
| --- | --- | --- | --- |
| **Runtime** — a private, pinned JavaScript runtime binary | `~/.hird/runtime/<runtime-version>/` | tens of MB | Rarely: only when we move to a new runtime version. |
| **Daemon** — `hirdd` bundled into a single JavaScript file | `~/.hird/daemon/<build>/hirdd.mjs` | target: under 3 MB | Every HIRD release. |

Splitting them keeps the common case cheap: a HIRD update re-sends a few megabytes, not the
runtime. The runtime is private to HIRD — it is never put on `PATH` and never touches a Node
installation the user already has. A system Node is deliberately **not** used even when present,
so every target runs the exact runtime we tested.

The daemon bundle contains the Claude Agent SDK's JavaScript and a client for the Codex
app-server protocol, but no harness binaries. It drives the `codex` and `claude` already
installed and signed in on the target.

Which runtime (Node.js or Bun) is decided by spike S3 on size, memory, musl support, and SDK
compatibility.

### How the runtime gets there

**Decided:** fetched on demand. The installer carries only the runtime for the host's own
platform, so the local target always works offline.

When a remote target has no runtime (or the wrong version), in this order:

1. **The target downloads it itself** from the runtime's official distribution, using `curl` or
   `wget` there, and verifies it against a checksum pinned inside the HIRD build. This is the
   fast path: the bytes never cross the SSH link.
2. **If the target cannot** (no internet, no download tool, checksum mismatch), the **host**
   obtains the same artefact, verifies the same pinned checksum, caches it, and uploads it
   in-band over the existing connection, with a progress bar.

The checksum is compiled into HIRD per runtime version and platform, so neither path can be
tricked into running something else.

*Proposed detail:* for step 2 the host downloads by running the operating system's own `curl`
(present on Windows 10+ and on practically every Linux desktop). (The window now links one
HTTPS client for [the updater](#the-updater); the runtime fetch has not moved to it.)

**Built (P39):** the runtime is **Node.js 22.22.3**, `.tar.gz` builds from nodejs.org (musl
builds from the Node.js project's unofficial-builds site), checksums in
`hird-transport/src/runtime.rs`. The target downloads with `curl` or `wget` and checks the
archive with `sha256sum` or `shasum`; the host caches its verified copy in
`<data>/runtime-cache/` and sends it with `PUT runtime`. Both paths were run once against the
real nodejs.org; the tests use a fake archive served from a temporary folder. Until spike S3
decides otherwise, a **Node.js 22.16+ already installed for the user is used** when HIRD's
own is not there (P39 departs from P4 here); `HIRD_SYSTEM_NODE=0` makes stage 0 ignore it.
**22.16 is the floor** (owner's decision, 2026-12-13, P667): it is the first Node.js 22 with
SQLite FTS5, which full-text search needs. Stage 0 passes over an older Node.js, exactly as if
there were none, so the host installs HIRD's pinned runtime into `~/.hird/runtime/` on the
next connect. Nothing is asked of the user and the system Node.js is left alone. A platform
with no pinned build (anything outside Linux glibc x64/arm64/armv7, Linux musl x64/arm64 and
macOS x64/arm64) needs a Node.js 22.16+ of its own; until it has one, connecting fails with
a message that says so.

### Stage 0

The command the transport runs on a remote target (or locally on the Linux hub) is a tiny
POSIX shell program, *stage 0*. It
does as little as possible: report what is there, get a runtime in place, and hand over to it.

```
target → host   <any shell start-up noise — ignored up to the marker>
target → host   HIRD0 os=<uname -s> arch=<uname -m> libc=<glibc|musl> runtime=<node-version|none> daemon=<builds|none> serving=<build|none> found=<older node|none> private=<name|none> fetch=<curl|wget|none>
host → target   GET runtime <name> <url> <sha256>             # target downloads it itself …
          or    PUT runtime <name> <byte-count> <sha256>      # … or receives exactly that many bytes (if GET failed)
target → host   OK runtime | ERR <reason>
host → target   PUT daemon <build> <byte-count> <sha256>      # only if missing
host → target   RUN node <build>                              # the installed build with the highest build number
target          exec that build's bridge, which attaches to the daemon that is serving or starts itself:
                ~/.hird/runtime/<version>/<bin> ~/.hird/daemon/<build>/hirdd.mjs connect
                ── from this byte on, the stream is the HIRD protocol ──
```

Rules that make this robust:

- **The host looks for the marker.** Login scripts sometimes print to standard output even
  without a terminal. The host discards bytes until it sees the `HIRD0` line, within a bounded
  size and time, and shows what it discarded if the marker never comes.
- **The shell hands over early.** As soon as a runtime exists, stage 0 execs it, and that one
  process owns standard input for the rest of the install and for the session. Shell tools read
  bytes only for the very first runtime upload.
- **Installs are atomic and exclusive.** Files are written to a private temporary name, fully
  verified, then renamed into place, under an install lock. Two hosts connecting at once, or a
  connection that dies mid-upload, cannot leave a half-installed runtime or daemon.
- **Install is not replace.** The UI ships the daemon build it was compiled with and makes
  sure it is installed. If an older daemon is already serving, the UI attaches to that one and
  the new build waits its turn ([one serving daemon](#one-serving-daemon-per-user)). The
  protocol version is negotiated in the
  [`initialize` handshake](03-protocol.md#versioning-and-compatibility).
- **The line format is frozen and additive.** It is a list of `key=value` tokens; new keys may
  appear and unknown ones are ignored, so any HIRD can read any stage 0.
- **Failure is explicit.** Unsupported OS or architecture, full disk, hash mismatch, download
  refused: each is a specific error on that target, not a dead connection.

On the local target there is no shell stage.

**Verify (spike S3):** that the Claude Agent SDK survives being bundled into one file with its
harness binary left out; that the chosen runtime runs that bundle on glibc and musl Linux and on
Windows; that the handshake works under `dash`, `bash`, and `busybox`, with a noisy login
script, a non-login `PATH`, an interrupted install, and two simultaneous installs.

## Daemon lifecycle

**Decided:** a running turn survives the UI closing and the connection dropping, and `hirdd`
keeps collecting everything the host will need when it reconnects.

So `hirdd` is a persistent, per-user daemon on the target, and the connection merely attaches
to it:

```
ssh/wsl/local child ──► hirdd connect   (a small stdio ⇄ socket bridge)
                              │
                              ▼
                        hirdd serve     (the daemon; listens on a user-only Unix socket /
                                         Windows named pipe; started on demand, detached)
```

`hirdd connect` attaches to the running daemon, starting it first if needed. This is the same
shape Codex itself uses.

**`hirdd listen` (the tailnet transport, [tailnet-transport](decisions/tailnet-transport.md)).**
On a target reached over Tailscale, the hub dials TCP port **47381** instead of running an SSH
or `wsl.exe` child. `hirdd listen` (`daemon/src/tailnet/listener.ts`) binds that port on exactly
the addresses `tailscale status --json` reports in `Self.TailscaleIPs`, never a wildcard or LAN
address. It re-checks them every 30 s and binds new ones and closes vanished ones. While
Tailscale does not answer, it retries from 2 s, doubling up to 30 s. Inside WSL it listens only
when the distro runs its own Tailscale node. That means a Linux `tailscale` CLI in the distro
(never Windows' `tailscale.exe` through interop, nothing under `/mnt/`) and the distro's own
`tailscaled` socket (`/run/tailscale/tailscaled.sock`), which every status and whois call is
pinned to with `--socket`. Without that node the Windows side owns the PC's addresses, so it
listens nowhere and looks again every 30 s. Each connection then goes through these steps:

1. **Whois, before a byte is read.** `tailscale whois --json <ip>:<port>` (`[ipv6]:port`) must
   name this machine's own login (`User[Self.UserID].LoginName`, case-insensitive) and an
   untagged node. Anything else is closed with no reply. At most 8 connections are checked at
   once and more are closed. Whois has 10 s. The hub's identity is whois's `Node.StableID` and
   `Node.Name`, never anything the client sends.
2. **One header line** from the hub (UTF-8 JSON, `\n`-terminated, at most 16 KiB, within 15 s):
   `{"target":"host"|"windows"|{"wsl":{"distro":…,"user":…|null}},"env":{"HIRD_…":"…"},"stage0Bytes":n,"nonce":N_h}`.
   The target is exactly one of these shapes (`"Windows"`, `{"windows":{}}` and the like are a
   `badRequest`). Env names match `^HIRD_[A-Z0-9_]+$`, values hold no `\n`, `\r` or `'`, and there are at most
   64. `stage0Bytes` is an integer from 1 to 65536. `nonce` is 64 hex digits. A distro or user
   is non-empty, has no control characters and does not start with `-`.
3. **Ownership.** `~/.hird/hubs.json` (`{"hubs":[{"node":"<StableID>","name":"…","secret":"<64 hex>"}]}`,
   `0600` in `0700`) must list the hub's node. A missing file gets `notSetUp`, an unlisted hub
   gets `notOwner` with the listed hubs' names, and an entry without a secret gets `noSecret`.
   A malformed header gets `badRequest`.
4. **Proof** ([tailnet-hub-secret](decisions/tailnet-hub-secret.md)). The listener sends
   `{"challenge":{"nonce":N_l,"proof":HMAC("hird-tailnet listener\n"+H+"\n"+T+"\n"+N_h+"\n"+N_l)}}`,
   where `H` is whois's `Node.StableID`, `T` this machine's `Self.ID`, `N_l` 32 random bytes
   (hex) and `HMAC` HMAC-SHA256 keyed with the entry's secret. The hub's
   `{"proof":HMAC("hird-tailnet hub\n"+H+"\n"+T+"\n"+N_l+"\n"+N_h)}` line must arrive within
   the same 15 s as the header and match in constant time (`crypto.timingSafeEqual`), or the
   reply is `badProof`. Nothing is started before the proof matches. The secret is never logged.
5. **One reply line**: `{"ok":true,"os":"linux"|"windows"|"darwin","stage0":bool}`, or
   `{"error":{"code":"notOwner"|"notSetUp"|"noSecret"|"badProof"|"badRequest"|"unavailable","message":…,"hubs":[…]}}`
   and the connection is closed.
6. **One child, bridged.** On Linux and macOS this is stage 0, spawned without a shell in
   between: `sh -c 'eval "$(dd bs=1 count=<n> 2>/dev/null)"' hird-stage0 'HIRD_…=…' …`. The hub
   then sends stage 0 and the dialogue continues as over SSH. On Windows, the host target runs
   this installation's own `hirdd connect` (`stage0:false`, with the header's `HIRD_` variables
   added to its environment). A WSL target runs `wsl.exe -d <distro> [-u <user>] --exec sh -c
   <same program> hird-stage0 …`, which is `--exec` as in the WSL transport, so no login shell
   re-splits the program. A WSL target on Linux or macOS is a `badRequest`.
   **Windows behind the distro's node** (`"target":"windows"`, in a WSL distro with its own
   Tailscale node only; anywhere else a `badRequest`). Only after the hub's proof matched, the
   listener looks for the PC's Windows HIRD by the rule of the `windowsInterop` transport (the
   WSL-side path of the installed `hird.exe`): WSL interop must be on
   (`/proc/sys/fs/binfmt_misc/WSLInterop` or `WSLInterop-late` reads `enabled`), and
   `reg.exe query HKCU\…\Uninstall\{D4E51E77-CEB5-41FA-9AE5-81FBD3469914}_is1 /v
   InstallLocation` (Windows Setup's record, [install](install.md#what-goes-where)) must name a
   folder whose `hird.exe`, as `wslpath -u` gives it, exists. The query runs as `cmd.exe /d /c
   "chcp 65001>nul & reg.exe query …"`, so the path arrives in UTF-8 (through a pipe `reg.exe`
   alone writes the OEM code page, which would garble `C:\Users\João\…`). `cmd.exe` is Windows'
   own (`wslpath -u C:\Windows\System32`, run from that folder), else the one on `PATH`. Each
   interop call has 4 s, each `wslpath` 2 s, and the whole lookup 10 s, inside the hub's 15 s
   wait for the reply. A found `hird.exe` is remembered for 5 minutes while the file exists; a
   refusal is not. Otherwise the reply is `unavailable` with *Windows interop is off in this
   distro…*, *HIRD is not installed on Windows on this PC…* or *…did not say in time…*. The child is that
   `hird.exe local-daemon` (`stage0:false`, `os:"windows"`): the Windows HIRD's bridge to its
   own `hirdd`, as a hub in this PC's WSL reaches it ([15](15-hub-transfer.md#what-keeps-a-distro-running-verified-2026-11-28-wsl-2630-systemdtrue)).
   The header's `HIRD_` variables are added to its environment and named in `WSLENV`, so they
   reach the Windows process. It runs as the Windows user who started the distro. One TCP
   connection is one interop child, and nothing listens on Windows. The proof is the distro
   node's (`T` is the distro's `Self.ID`, the secret its `hubs.json` entry). While the distro
   is stopped its node is offline, so Windows behind it is *Offline* too: nothing starts or
   keeps the distro running. A `hirdd` in a WSL distro with the tailnet listener advertises
   `tailnetWindowsBridge`. Socket and child are
   piped both ways, and bytes that came after the hub's proof line go to the child first. The child's
   standard error goes to `hirdd listen`'s log, at most 16 KiB per connection. When the socket
   closes the child is killed, and when the child ends the socket is closed.

**The listener as a user service (`tailnet/enroll`, `daemon/src/tailnet/service.ts`).** The
hub asks a target to serve it over Tailscale with `tailnet/enroll`
([protocol](03-protocol.md#tailnet-enrolment)). `hirdd` checks Tailscale (`tailscale status
--json`, with the WSL rule above: inside WSL only the distro's own node), adds the hub to
`hubs.json` with its secret (the same node replaces its name and secret), then installs and starts `hirdd listen` as a
service **of this user, never root**:

- **Linux** (and a WSL distro with its own node): a systemd user unit,
  `~/.config/systemd/user/hird-listen.service` (`HIRD_LISTEN_UNIT` renames it, for tests),
  with `Restart=always`, `RestartSec=5`, `KillMode=process` (a `hirdd serve` started from a
  bridged connection outlives the listener) and `HIRD_HOME` only when it is not the default.
  Its `ExecStart` is a launcher, `$HIRD_HOME/bin/hird-listen` (`0700`), which runs the newest
  installed `$HIRD_HOME/daemon/<build>/hirdd.mjs` in stage 0's order (the highest build number;
  a development build runs itself) with the runtime that enrolled it, as `hirdd listen`. Then
  `systemctl --user daemon-reload` (when a file changed) and `enable --now`. A running listener
  is never restarted by enrol: it may carry the very connection. Linger is read with `loginctl
  show-user`; when it is off, HIRD changes nothing and the result carries a `linger` need with
  `sudo loginctl enable-linger <user>` (owner, 2026-12-18: HIRD never turns linger on itself).
  Without a user manager the result carries a `service` need.
- **Windows:** the per-user Run value `HIRD listener` under
  `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`, quoted as the hub's own:
  `"<runtime>" "<newest bundle>" listen` (plus `--home <dir>` for a non-default home), and the
  listener started detached at once, its output in `$HIRD_HOME/listen.log`.
- **macOS** (not yet tried on a Mac): a LaunchAgent, `~/Library/LaunchAgents/dev.hird.listen.plist`,
  running the launcher with `KeepAlive` and `AbandonProcessGroup`, loaded with `launchctl
  bootstrap gui/<uid>` (or `kickstart` when it is loaded already).

While bound, the listener writes `$HIRD_HOME/listen.json` (`{pid, build, addresses, atMs}`,
`0600`) and removes it when nothing is bound or it stops. Enrol waits up to 10 s for that file
with a live pid and answers `listening` accordingly. `needs` are warnings: the hub switches the
target as soon as `listening` is true.

**Self-update.** Every 60 s, while no connection is being checked or bridged, the listener
looks for a newer installed build than its own (the order above). Under the Linux unit or the
LaunchAgent (`HIRD_LISTEN_SUPERVISED=1`) it exits, and the service manager starts the launcher
again, which runs the newest. On Windows it closes its sockets, starts the newer build
detached, and exits once that one has written `listen.json`; only then does the Run value name
the newer build. If the newer one does not bind within 20 s, the old one binds again and does
not try that build again. A listener started by hand is never asked to exit. At start,
`hirdd serve` with a hub in `hubs.json` checks that the service definition names a runtime and
a build that exist, and rewrites the launcher (or the Run value) when not, without restarting
a running listener.

**Release.** `tailnet/release` removes the hub. When none is left it deletes `hubs.json`,
disables and removes the unit (or the Run value, or the LaunchAgent) and the launcher, and
stops the listener about 2 s after answering, since the answer may travel through it.

If the previous daemon is sealing inherited journals after an upgrade, the successor waits
for its writer claim. It reports `hirdd startup sealing: N/M` on standard error while it waits.
The wait scales with the remaining work and caps at 35 seconds, leaving room to initialize
within the release hub's 45-second silence limit. The release window shows Connecting… while
the bridge waits. An expired wait reports the completed and total journals on standard error.
A hub that recognizes daemon startup refusals shows the reason and waits for an explicit
reconnect. Release 1083 treats the failed bridge as an ordinary closed connection and retains
its backoff behavior. The window may alternate between Connecting… and Offline until the
claim is released. These attempts check ownership without repeating the predecessor's seal.
`hirdd load` on the target reports the predecessor's seal progress.

**Umask.** Stage 0 runs under `umask 077`, so what it installs stays private, and passes the
user's previous umask on in `HIRD_USER_UMASK`. `hirdd serve` restores it before it starts
anything, so the harnesses, terminals and `!` commands it launches create files as the user's
own shell would (644/755 under the usual 022) — before this, every file an agent wrote through
HIRD came out 600/700. `hirdd`'s own state stays private regardless: its directories are made
with an explicit 0700 and its socket, pid file and uploads with an explicit 0600. A Codex daemon
that was already running keeps the umask it started with until Codex restarts it (invariant 11).

**The starting session.** `hirdd serve` outlives the connection that started it. At start it drops
that connection's `SSH_CONNECTION`, `SSH_CLIENT` and `SSH_TTY`, so the harnesses, terminals and `!`
commands it launches do not believe they run inside an SSH session that may no longer exist.
Antigravity (`agy`) reads them to choose where its sign-in is stored: with them, an account
signed in at the PC looked signed out once a hub on another machine reached that PC over SSH.
`SSH_AUTH_SOCK` is kept.

### While no host is attached

`hirdd` behaves exactly as if a host were watching:

- It keeps consuming every provider's event stream — **including keeping its upstream
  subscription to each running thread**. A harness is never blocked, slowed, cancelled, or
  unloaded because nobody is connected.
- Every event is appended to that thread's **journal** — an on-disk, per-thread log with
  sequence numbers ([protocol: journal and replay](03-protocol.md#journal-and-replay)). The
  journal is what makes "nothing is lost" true even if `hirdd` itself restarts. An unclean
  restart keeps surviving entries and issues a new journal epoch, so the host rebuilds
  a transcript whose old positions could be ambiguous.
- Before serving, `hirdd` reads the persisted thread records, journal, operation log and
  mailbox. An unreadable file, a file that changes during recovery, or a malformed complete
  record blocks startup. `hirdd serve`, the connection bridge, and `hirdd load` report the
  affected file. The failed startup cannot certify a clean stop. A journal sealed by a clean
  stop whose seal still matches its files is the exception (`lazy-journals`): startup reads
  only its metadata and the end of its file, and its records are checked when they are first
  read; an error there fails that thread's operation and leaves the files as they are.
- **Journals on demand** (`lazy-journals`, Proposed). A thread's journal records stay in
  memory only while it is in use — a running turn, an open request, a subscriber, a write,
  journal maintenance or a projection being built. Otherwise they leave memory after 60 s
  unused, or sooner when more than 16 idle journals are resident (least recently used first);
  the next use reads them again from the replay file. Leaving memory writes nothing and keeps
  the journal's epoch, positions, cursors and request checkpoints, so no client notices. A
  reread checks the file's identity first; if another program changed it, the epoch is fenced
  and clients rebuild. After an unclean start, and on Windows, every journal is opened in full
  at start as before and dropped later when idle.
- **Opening a thread on a slow disk** (`open-thread-slow-disk`, Proposed). A thread's first read
  reads a cold journal off the event loop, does not wait for the provider events still being
  handled (they follow live), and waits only for the journal entries reserved when it arrived,
  never for a streaming turn's later syncs. Small state files written at every turn
  (Claude Code's thread settings, the kept-thread list) go through the
  persistence queue instead of an `fsync` on the event loop.
- Approvals and questions stay **pending**. The agent waits; `hirdd` never answers for the user
  and never times a request out on its own — the one exception is a tool approval in a thread
  whose mode never asks, which `hirdd` approves and records as automatic
  ([P342](03-protocol.md#tool-approvals-in-a-never-ask-mode-p342)). When the host returns, the thread shows as needing
  attention.
- Thread-index changes (new sessions, renames, state changes) accumulate behind the sync token,
  so the sidebar catches up in one exchange.

What survives what: closing the UI, losing the network, and `hirdd` restarting are all survived.
The target machine (or WSL distro) shutting down, or the harness process itself dying, is not — the thread then
shows the turn as interrupted (or failed, with the harness's reason), with whatever the harness saved. Never
as still running: a turn no harness process runs is ended, and its prompt is never lost from the journal
(each turn's opening is fsynced) ([threads](05-threads.md#a-turn-whose-harness-is-gone-p425), P425).

**A harness process that outlives `hirdd` is still `hirdd`'s** (P385). `hirdd` dying
uncleanly (a crash, a SIGKILL) does not stop the Claude Code processes it started: one that was
mid-turn finishes the turn and writes its session. So `hirdd` keeps the pid and start time of
each process it starts in `providers/<instance>/children.json`; the next `hirdd` adopts those
still running with the same start time — never reported as another program, their turns still
running, what they save imported into the thread, their end completing the turn (and returning a
worker's result to its parent). Only the user's **Stop** ends one. Codex turns run in the Codex
daemon and are re-attached to (`runningTurn`) instead. See
[threads](05-threads.md#after-hirdd-restarts-p385).

### One serving daemon per user

On a target there is at most **one** writer for a user's daemon state directory. A kernel-held
claim covers startup, serving, and shutdown regardless of how many hosts connect. The daemon
uses the existing startup lock when checking or replacing the transport socket.

**Decided:** a newer UI never forces out an older daemon. It attaches to whatever is serving,
speaks that daemon's protocol version, shows a warning that the target is on an older version
and will be updated once idle, and offers a button to update it immediately.

- **Daemons only move forward.** When nothing is serving, stage 0 starts the newest build
  installed on the target, whatever the connecting UI asked for. An older UI is then served by
  a newer daemon, which adapts to it.
- **Upgrade happens at idle.** The UI installs its newer build alongside and asks the running
  daemon to hand over when idle. With no running turn, live shell command, or pending request
  that still needs this daemon, the old daemon exits. The next connection starts the new
  one, which migrates the on-disk state forward. Durable orphaned requests whose turn is known
  to have ended remain pending and are reloaded by the successor. Live requests, including
  HIRD-owned mesh permission prompts that outlive a turn, and unverified request storage
  still block handover.
- **"Update now"** interrupts running turns — marked as interrupted by an update — and hands
  over at once.

**How the hub does it** (*Proposed*, P91–P93). The hub is the UI side here: it owns the
connections (invariant #14).

- **Which build is newer.** Each target's connector names the build it installs and starts
  (`Connector::daemon_build`): for WSL and SSH, the hub's embedded bundle, whose install
  folder is `<version>+<id>-<sha16>` (the build id is in the folder name since P92); for the
  local target, only a build the configuration declares; for the PC's Windows from a hub in
  its WSL (`windowsInterop`), the hub's own daemon build (P429). The hub hands over only to a
  **strictly higher build number** than the serving daemon's; a serving development build
  counts as older than any numbered one, so a release replaces it (P94). No bundle, a
  development bundle, or the same or an older build: no hand-over, and no **Update now**
  (`DaemonSummary.canUpdate` is false).
- **"Newest" in stage 0.** The host chooses what `RUN` starts: of the installed builds, the
  one with the highest build number (its own on a tie); its `hirdd connect` attaches to
  whatever serves, or starts itself when nothing does. A development bundle runs itself, as
  before build numbers. So an older HIRD never starts an older daemon over a newer one.
- **At idle.** When a target connects and its daemon can be updated, the hub sends
  `daemon/handover { when: "idle" }` once. The daemon exits once it has no running turn, live
  shell command, or pending request. A pending approval or question stays pending and holds
  the daemon. It
  flushes its journals and marks its state clean first. The hub sees the stream end and
  reconnects through its normal path — the same one connection, never a side channel
  (invariant #1) — and stage 0 starts the newest build, which migrates the state. A starting
  `hirdd` waits up to 8 s for the writer to release the state directory. The running daemon
  holds a local kernel claim through its final writes, including after its transport stops
  accepting connections. The lock carries no traffic. A legacy daemon can also hold the
  directory through its live PID. If the writer stays busy, the target and update screens
  show the reason and the hub waits for an explicit reconnect.
- **The loop guard** (invariant #10). The hub remembers, per target, the pair of builds it
  asked for. It asks a pair at most once per hub run. If after the reconnect the same older
  build serves again (the new build did not start, or the connector started the old one), or
  the daemon refused, it stops: the update shows as **stuck** with the reason, in the banner,
  in Components, and in the target's connection log; it is not asked again. A different
  build serving clears it. The memory is the hub's, in memory only: a restarted hub may ask
  once more. **Update now** stays available, since it is the user's own action.
- **Update now** is `hub/targets/updateDaemon`, sent as `daemon/handover { when: "now" }`.
  It asks first only when turns are in progress on that target, with how many: "*N* turns
  are in progress on devbox. Updating now interrupts them…". Each interrupted turn is marked
  *interrupted because hirdd was updated*; requests waiting in those turns end as expired
  (journaled, visible); a mesh permission prompt is hirdd's own and survives. The window
  shows the answer only through the target's state; a lost answer is reported, never re-sent.
- **What the window shows.** The hub keeps the update in the target's state
  (`ConnectionState.update`: `waiting`, `updating`, `stuck`) across the reconnect: the
  banner says *"devbox is running an older HIRD daemon (…). It will be updated when idle."*
  with **Update now**, then *"Updating hirdd on devbox…"*; Settings → Advanced → Components
  shows *updating to …* or the stuck reason, and the new build once it serves.
- Three things are versioned separately and all visible in diagnostics: the **protocol
  version** (what is spoken on the wire, negotiated in the handshake), the **build** (which
  code is running), and the **state format** (what is on disk).

The full design — negotiation, the frozen core, how each side adapts without version checks —
is [09 Compatibility](09-compatibility.md).

### Build ids

**Decided (D135):** every build carries one **build id**, an increasing number, appended to
each component's own version: `<version>+<id>`. All artefacts of one build share it — the
window and the hub (one `hird.exe`), the `hirdd` bundle the hub installs on targets, and the
installer (`hird-setup.exe`, file version `<numeric version>.<id>`).

- `scripts/build-id.sh` allocates the next number once per build (counter in `.build/counter`,
  not committed); `scripts/build-windows.sh` passes it as `HIRD_BUILD_ID` to `npm run build`
  (the daemon) and to `cargo build` (window and hub), and writes it beside the exe for
  `scripts/build-installer.sh`.
- A build made without the scripts — a plain `cargo build`, tests — is a **development build**:
  `+dev.<hash of its sources>` for the window and hub, `+dev` for the daemon. Development
  builds are told apart but have no order among themselves; a numbered build counts as newer
  than a development daemon (P94).
- **Checked when HIRD starts, not when it is built.** The window compares itself with the hub
  at `hub/hello`: a hub of an older build (or a different development build) is replaced by
  this build's hub; a window older than the hub is told to update. The hub compares each
  target's serving `hirdd` with its own build as it connects, and reports a daemon of a lower
  build number as **older** (`DaemonSummary.older`, also set when the daemon only speaks an
  older protocol). The window gathers these answers — window, hub, and `hirdd` on each enabled
  target — into **Settings → About → Components**, and the footer shows "N to update" while
  any is older.
- Updating an older daemon follows the rules above (at idle, or **Update now**; the hub's
  side is *How the hub does it*). Build ids are build identity, not the protocol version: no protocol
  behaviour depends on them (CLAUDE.md, invariant 5).
- Release builds are numbered by CI: id = 1000 + the release workflow's run number; local
  ids stay at or below 999 (P87, [install](install.md#releases)).

### The updater

**Decided (D136, D145):** on Windows the window updates HIRD from the repository's GitHub releases
([install](install.md#updating)). The flow lives in `hird-app/src/updater.rs`, with decisions
in `hird-core/src/update.rs` (manifest, build comparison, the start-up decision table, check
scheduling, progress throttling). The title-row item lives in `hird-app/src/titlebar.rs`.
The start-up step runs in `hird_app::run` before the window is created.

- **Network use while running:** the window checks `api.github.com` for the latest release at
  startup and 10 minutes after each check finishes, including while in the tray. The same
  worker fetches the release's `manifest.json` from GitHub's download host with the existing
  10 s timeouts. Requests carry a generic `User-Agent: hird-updater` and no personal data.
  Failures are silent, and rate limits postpone the next check until GitHub's reset time or
  retry delay if either is later than the normal interval. **Refresh** in About checks
  on demand using the same worker. It honors an active server retry delay and pauses for an
  installer download or a verified installer waiting for restart. The hub never makes these
  requests. Targets get the new `hirdd` from the updated hub over their existing connection
  (invariant #1, [install](install.md#how-targets-get-the-new-daemon)).
- **Downloading** the installer happens only on a click, on a worker; progress repaints are
  throttled (a visible step, at most ten a second). The installer is verified (size,
  SHA-256 from the manifest) before `pending.json` is written.
- **Installing** never happens behind the user's back: on *Restart to update*, or at the next
  start when a verified update is waiting. Each update is tried once (`attempted`); a failed
  one starts the old build and says so once.
- **The worker sleeps between checks** and requests one repaint when a check finishes. The
  window takes the result without blocking (invariant #7), including when hidden. The worker
  serializes checks and downloads and suspends checks while a verified installer is waiting
  or installing. At startup, verification of a waiting installer runs before the window
  exists.

### Staying small

- An idle runtime process on the target (target: under 60 MB resident). `hirdd` exits by itself
  after a configurable idle period once no client is attached, no turn or shell command is
  running, no request is pending, and no scheduled wake or unpaused schedule (P627) is waiting
  to fire. The idle period starts only once the daemon is ready to answer `initialize`.
  The journal is on disk, so exiting loses nothing.
  - *Attached* means a connection that has finished `initialize`. A connection that has not (a
    liveness probe, a client still in its handshake) neither holds the daemon nor restarts the
    idle period; it gets a short grace to finish its handshake (10 s from when it was
    accepted or the daemon became ready, whichever came later) and is closed by the exit after that.
  - A *running turn* holds the daemon until the harness reports it ended, with or without a
    host. A *live shell command* holds it while its harness reports the process running. A
    *pending request* holds it: an
    approval or a question until it is answered, resolved elsewhere, or expires with its turn;
    a mesh permission prompt, which outlives its turn, until the user answers it. HIRD never
    times a request out to be able to exit.
  - Nothing else counts as activity: journal writes, uploads (a dropped connection discards its
    partial uploads), mail waiting in the outbox for the hub (on disk, sent when a hub returns),
    and open provider connections (a Codex daemon is left running) do not hold the daemon.
  - During stop the daemon waits at most 5 s for provider disposal and 2 s for git-status work.
    It drains storage already admitted before releasing ownership. If provider disposal
    cannot be verified, the next start recovers as it would after a crash.
- Idle SDK-backed threads are evicted: their harness process is closed after an idle timeout and
  transparently resumed on the next message.
- Journals retain unacknowledged and recent events. Batched trimming and a per-thread ceiling
  bound their disk use.

Detaching correctly is platform-specific — surviving the SSH session's cleanup on Linux, a job
object on Windows, a distro shutdown on WSL. Each is specified and tested on its own (spike S8).

## Reconnection

1. The transport notices the stream closed (EOF, child exit, or missed heartbeats). A window
   attached over TCP (the phone over Tailscale) also notices a link that stopped carrying
   bytes without closing (P618, P700). After a send followed by 2.5 s of silence, the
   client issues one `hub/ping`. Returning to the foreground probes a link quiet for
   10 s. A network change (`shell.network`) probes immediately, even if a reply was
   streaming over the old path. An idle link needs no periodic ping.

   The timeout starts when the probe is issued, even if suspension delayed that probe.
   Any byte from the hub cancels it. Ordinary probes allow 6 s and network changes
   allow 12 s. On a mobile VPN, only after a successful hello, both allow 22 s for
   the tunnel to recover. That gives about 24.5 s from a silent send or 22 s from an
   explicit network change. Continued silence closes the socket and starts reattachment.

   On [screen wake](14-android.md#screen-off-and-unlock-p703), the selected phone
   controller can race a silent TCP socket with one candidate to the same saved hub.
   The candidate sends only `hub/ping` before promotion. TCP connect alone proves too
   little on a proxied path. The first incoming byte on the existing link disarms
   promotion under the watchdog lock. A winning candidate uses the normal rebind,
   hello identity and build checks, operation settlement and replay. There is still
   one attached view and no additional target connection.

   Returning to the foreground or changing network immediately restarts a waiting
   reattach from its first delay. A network change also replaces an in-flight attempt.
   The old attempt finishes on its own and any connection it makes closes without a
   hello. The first remote retry waits 250 ms. Subsequent delays double up to 30 s (5 minutes
   on Android while hidden in the background; paused to a 30-minute safety fallback while
   Android reports no default network, resuming immediately when connectivity returns or the
   app opens), capped at 1 s for 30 s following a network change. During a probe or a brief
   reconnect, a quiet composer hint replaces the dismissible notice. **Retry** appears
   after 30 s of unsuccessful reattachment.
2. The target is marked *offline* in the UI. Its threads stay visible from cache, read-only.
   While it is offline the hub answers `provider/list`, `project/list`, `thread/sync` and
   `thread/read` from its cache, so the threads keep their project names (P621).
3. The connector retries with capped exponential backoff, and immediately on user request or
   when the OS reports the network is back. Settings → Targets → **Retry** sends
   `hub/targets/enable` with `enabled: true` even for an already enabled offline target.
   This wakes the existing connection supervisor, including one waiting after a refused
   startup, or creates it if connector construction previously failed. It never opens a
   second connection or interrupts a connected target. (WSL is the exception: a stopped
   distro is not restarted automatically — see [WSL](#wsl).)
4. After the handshake, the UI resubscribes to its threads with the last sequence number it
   saw, and `hirdd` replays everything after it from the journal. Work that happened while the
   host was away — finished turns, new approvals — appears as if the UI had been watching.
   A thread whose first load failed while the target was away (offline and not cached, or the
   connection dropped mid-load) is subscribed again then, and again whenever it is opened.

## Where state lives

| State | Lives on | Why |
| --- | --- | --- |
| Conversation transcripts | The **harness** (Codex rollouts, Claude session files) | Single source of truth. `hirdd` does not keep a second transcript. |
| Thread registry: instance bindings, fork lineage, title overrides, provider-instance config | **Target**, in `~/.hird/` | It describes things on that machine, and a second host should see the same picture. |
| Journals | **Target**, in `~/.hird/` | Durable replay for host cursors. Pending requests in surviving threads remain readable from local records while provider metadata is unavailable. |
| Thread index | **Target**, in `~/.hird/index.json` | A derived cache of the target's thread records and pending work. |
| Requests from deleted workers | **Target**, in `~/.hird/deleted-questions/` with first-write recovery in `deleted-question-recovery/` | The native binding, raised request, offered answer and terminal state. A staged record keeps its answer fence and terminal state in the recovery store. Startup retries unavailable stores while other threads remain available. Publication uses the session writer and its directory barriers. Secret values stay out of the saved answer. |
| Uploaded attachments | **Target**, in the system temp directory | The harness reads them there; the operating system cleans them up. |
| Fork handoff transcripts | **Target**, in `~/.hird/` | A forked thread's inherited history must outlive a reboot. |
| Targets (SSH and WSL connections, how each SSH connection was set up), appearance, UI preferences | **Host** settings file | They describe this host's view of the world. |
| HIRD-generated SSH keys, one per server that HIRD set up | **Host**, `<data>/ssh/keys/<server>/` (user-only) | Needed to connect; removed on Revoke. |
| Host keys the user confirmed during SSH setup | **Host**, `<data>/ssh/known_hosts` | Checked before the user's own `known_hosts`, which HIRD never writes. |
| What HIRD did on each SSH server | **Host** settings file (`ssh`); **target**, `~/.hird/ssh/<id>` | Revoke must know whether there is anything of HIRD's to remove. |
| The private runtime archives the host fetched | **Host**, `<data>/runtime-cache/` | Verified against the pinned checksum; sent to targets that cannot download. Safe to delete. |
| **Drafts** — unsent text and attachments | **Host**, in their own durable store | User-authored data. Never part of the disposable cache. |
| Agent-to-agent messages in transit | **Target** outbox and mailbox; **host** relay queue | Each hop stores a message on disk before acknowledging it ([10](10-agent-mesh.md#durability-hop-by-hop)). |
| Thread index, model lists, opened transcripts | **Host** cache (SQLite), written by the hub, read by the window | Speed only. Always safe to delete. |
| The renderer choice and its start marker | **Host**, `<config>/display.json`, written by the window | Needed before the window exists, and must survive "clear cache" so a crashing renderer stays skipped. |

### Project icon storage and footprint

**Confirmed (owner, 2026-12-03), P477.** The hub owns icons and supplies a local cache.
**Proposed (P484, P487).** Durable user-only `<data>/project-icons.sqlite` holds
registration bindings by `(TargetId, ProjectId)`, revisioned manifests by shared repository
identity and relative project path (or the registration fallback), PNG variants by digest,
recoverable alternatives, explicit-clear markers and bounded operation receipts. It deduplicates identical blobs.
The same file holds [one name per project](05-threads.md#one-name-per-project)
(cross-machine-projects): the project's name per repository identity, whether the one-off
name migration ran, the owed `project/rename`s with their operation ids and states (queued,
sent, answered, uncertain), and name notices until a window has shown them. These tables are
created when missing and do not change the file's `user_version`.
The hub commits binding changes, members, manifests and references together. A move away from
a shared icon can keep a second reference to the same blob without copying the bytes.

Candidate input and output use private staging files and a short lease. A recoverable
alternative survives independently of that lease and the disposable cache. It pins its bytes
until explicitly chosen or dismissed. If the last registration leaves before a review, the
alternative stays in the Settings recovery list with its source labels. It can be dismissed
there or used from a registration that later joins the same identity. Explicitly removing a
target drops its registration bindings only. Asset collection releases bytes only when no
active manifest, recovered alternative or temporary lease references them. A connection
drop keeps the bindings. **Clear cache** clears only the disposable data. The hub includes
accepted manifests, bindings, clear markers, alternatives and receipts in the final consistent
[hub transfer](15-hub-transfer.md) with target IDs intact.

The hub normalises the full source to a metadata-free, oriented PNG with alpha. This
**original** retains the native pixel dimensions after orientation and the original aspect
ratio. The hub bounds both the decoded source and the normalised PNG (4,096 per edge,
16 Mi pixels, 8 MiB encoded); if the normalised image exceeds the byte budget the
preview explains the limit. Derived square PNGs are 12, 16, 20, 24, 32, 40, 48, 64, 128, 256 and 512 pixels.
The larger variants support app packaging and are fetched on demand. The worker fits without crop into transparent padding and resizes in
premultiplied alpha to avoid colour fringes. Each desktop placement uses the smallest
sufficient 12–64 pixel variant for its slot and display scale, capped at 64. 512 is for
export. For upscaling a small source the preview shows the result at display size.
The store allows at most 9.5 MiB of image payload per icon (8 MiB original plus 1.5 MiB
for variants), and caps distinct accepted and recovered blobs at 256 MiB across the hub.
Private staging has a separate 64 MiB aggregate limit and a 15-minute lease per preview.
Each target limits HIRD's in-flight icon staging to 32 MiB, including partial transfers.
It reports a full store before replacing any current icon. A replacement is checked
against its projected net cost. Reconciling identities reuses existing blobs and never
discards an alternative to satisfy the limit.

The hub writes registration-to-asset mappings and manifests to `<data>/cache.sqlite`.
When introducing the library, the version-3 cache is migrated additively so that last-known
offline project registrations remain available; the library records each seeded or authoritative
target catalog even when empty, and subsequent cache resets rebuild mappings from the library.
The durable catalog commits before the disposable project rows, so a stale cache cannot resurrect
a removed registration after a crash.
Its lazy, size-bounded UI variants are keyed by hub identity, resolved asset key, digest and
edge. Several registrations share a cached variant. A local
window opens the cache read-only and recovers missing entries through attach. A remote
window or Android client fills a disposable per-hub icon cache using bounded attach reads.
It has no direct access to the hub's file. The hub is authoritative on reconnect. A change event, newer manifest,
registration rebinding or removal, hub switch or Clear cache invalidates the relevant cache
view. An asset change updates every registration bound to it. Late worker results are
discarded if the requested binding, asset key or revision changed. Keep up to 4 MiB
of encoded UI PNGs per cache, evicting least recently used entries, and decode only visible
icons and the open preview. At most 64 decoded UI images at 64 × 64 RGBA use 1 MiB of CPU buffers and 1 MiB of GPU
textures in the worst case.
An extra icon preview with all four variants at up to 2× costs under 36 KiB per side;
dark and light previews reuse textures. Cold startup reads metadata and draws
monograms until required images arrive. Idle windows wait for changes, and idle hubs
keep no decoded project icons.

One normalisation worker per hub bounds concurrent full-size decoding. One 16 Mi-pixel
RGBA raster uses 64 MiB while processing, plus bounded encoder/decoder scratch and input
buffers. Review measures the active peak as well as the existing under-20 MB idle hub,
under-80 MB idle window, and under-300 ms startup budgets below. Reuse the compiled image
crate, the worker pool and the bulk writer; the slice measures binary/bundle deltas
against the actual pre-feature baselines and the 20 MB and 3 MB goals, and runs the
same slow-link control latency check against 250 ms p95 using the encoded frame budget.
Measure the worker's peak live raster and encoder-buffer copies. Cached assets and previews stay outside the window paint path.

## Security and privacy

- `hirdd` listens on TCP only for the browser extension of
  [P638](decisions/P638.md) (owner's decision, 2026-12-12; details *Proposed*): on 127.0.0.1 and ::1
  only, while a browser profile is paired, authenticated by the pairing secret and the
  extension's origin ([threat model](threat-model.md#network-exposure)). The hub listens on TCP only when the user turns on
  [attaching over Tailscale](#attaching-over-tailscale): then only on this host's Tailscale
  addresses, and only for devices of the same Tailscale login. Otherwise each socket is a Unix
  socket (mode `0600`, in a `0700` directory) or a Windows named pipe restricted to the current
  user. All remote access to targets rides on SSH or WSL, which already authenticate the user.
- The host stores no harness credentials and **no passwords**. For the narrow Claude voice
  fallback, `hirdd` may read Claude Code's current OAuth access token from Claude Code's own
  credential source (P390), holds it only for the WebSocket handshake, and never copies,
  refreshes, returns or logs it. The only SSH secret the host keeps is
  the private half of a key that HIRD itself generated for one connection during
  [setup](#setting-up-an-ssh-connection) — user-only file permissions, never the user's own
  keys, and deleted on Revoke. Protecting it with the operating system's credential store is a
  later hardening step.
- Agents run tools. Approval prompts from a harness are surfaced to the user and are never
  auto-answered by HIRD — except a tool approval in a thread the user put in the provider's
  never-ask mode, which HIRD approves, records and shows (P342). "Skip approvals" modes are available only where the provider offers
  them, and the active mode is always visible under the composer.
- Uploaded file names are sanitised on the target. Uploads can only land inside the upload
  store.
- Anything rendered from an agent is untrusted: markdown rendering does no network fetches, and
  links open only on explicit click.
- The window's only internet traffic is [the updater](#the-updater)'s release check (and an
  installer download the user asked for): no personal data, a generic User-Agent, and every
  installer checked against the release manifest's SHA-256 before it is kept or run.
- **The host cache contains conversation content** — previews, transcripts, tool output,
  thumbnails. It lives in the user's private data directory with user-only permissions.
  Removing a target from settings deletes that target's cached data, and "clear cache" removes
  all of it. Diagnostic logs never contain message content.

## Load diagnostics

Settings → Advanced → Diagnostics shows connection information. The load measurements
are also available from the target's existing `diagnostics/get` method, in its `load` section,
and in `logs/hirdd-load.txt` beneath its daemon state directory. The target replaces the file
every ten seconds. It logs the heaviest synchronous disk stores in a window where the
maximum observed event-loop delay exceeded 100 ms. The `load` section combines 10-second
event-loop and CPU samples with process-lifetime timing histograms, counters, and current
journal and transport sizes. The interval can lag when the loop is blocked.
Runtime snapshots are written asynchronously in submission order. The turn opening
waits for its runtime file and directory barrier before it can be published. After
a turn ends, the journal keeps the durable ending while the runtime snapshot catches
up. A newer snapshot cannot be replaced by completion of an older write.
Thread record replacements use the same ordered service. The roster and mesh readers
use published records. A new thread's record, journal metadata and directory names
reach disk before its open state can be observed. Provider observations collected during
that publication are applied after its opening in their original order.
If mandatory bookkeeping fails after the harness accepts a new conversation, the
operation log retains its uncertain outcome under the original operation ID.
Queued user input has one edit lane per thread. It streams each new ledger snapshot
through the ordered persistence service. A durable dispatch marker precedes the
harness call, including when a user promotes a queued message. Recovery keeps a
handoff without a confirmed outcome visible as uncertain and withholds another send.
The queue hooks wake an existing mesh wait after the ledger and queue event are
durable. Reopening a paused queue can wake the wait if an entry remains.
The format-1 migration backup also records existing short legacy tool outputs.
Rollback verifies their reference, length and checksum before retaining them.
The operation ledger streams its retained snapshot during startup or an idle maintenance
window. Calls admitted during rotation wait for the selected writer. Diagnostics report
the retained count and whether maintenance is waiting, rotating or stalled.
The thread index writes a coalesced cache asynchronously at most every two seconds.
A clean stop syncs its final file before certifying its checksum and inode. When
that checkpoint cannot be verified, the next daemon builds a fresh generation
from the durable thread records and pending work before clients can sync.
A sealed journal with no events can keep both replay files absent through startup.
Pending requests keep their thread discoverable and readable from its local records
even when native metadata is missing and the provider is offline.
The journal maintenance worker processes one thread at a time, after a turn or when a
busy journal crosses a byte threshold. It streams a committed prefix through the same
ordered writer, then publishes the replacement name before removing any replay data from
the in-memory view. New events wait in the accounted append queue during that swap.
Before publishing a trim, the journal checksums unresolved request bodies and
publishes an independent `requests.checkpoint.json` beside its replay files.
The request ledger supplies the authoritative card. When that ledger cannot
supply the body, the journal uses a verified checkpoint and applies its newer
replay state. Damage to the optional checkpoint cannot prevent startup.
An unreadable pending card still flags Needs you and shows that its body is
unavailable. When a legacy ledger supplies the request ID without its body,
the unreadable card keeps that ID. An answer requires a verified request body
and record.
Each target connection keeps a ready set of subscriptions with unsent events. The pump
visits them in round-robin order and retains new wakes while its writer is backpressured.

Full native-history scans for transcript reconstruction and handoff rendering share
one admission slot per daemon. They do not share the live provider event or interactive
control queues. Providers that expose item paging use that paging; Codex falls back to
a full read only when its RPC explicitly reports method-not-found. Transient failures
do not initiate an unbounded full read. Claude's SDK pages messages, not HIRD items.
The full scan reads and translates one native snapshot, preserving cross-message tool
results and turn identities, then restores display metadata in batches of 200. This
avoids rereading and mapping the entire session for every item page. The snapshot and
projection still require memory proportional to the conversation; they are not a
bounded projection cache. Large tool-output previews encode only a bounded prefix;
the existing full-output persistence barriers are unchanged.

Run `hirdd load` on a target to print its latest sample with the current downgrade status.
The latest sample also reports the daemon's used and allocated V8 heap, external and
array-buffer bytes, active and queued history scans, their queue and execution
durations, and counts of loaded projections and their items. These are counts, not
a measurement of the byte size of all projections.
The command reads the current durable stop marker and checks that the daemon has released
the state directory. For a format-2 store it gives the migration time and path to the
verified format-1 copy. The sample counts new mesh puts since migration. The
offline format-1 restore uses a separate preserved home and certifies reconciliation
of the legacy mailbox, incoming relay IDs, sender receipt links, outstanding terminal
receipts and legacy tool-body filenames before it selects the legacy storage marker.
After restoring a backup, keep the hub disconnected and run `hirdd restore --fence` on
the stopped target. The command takes the home writer claim and durably records a pending
reset. Running it again before startup keeps the same request. `hirdd load` shows when the
reset was requested or applied. If the command dies while holding its startup lock, the
next holder of the kernel claim clears that lock and reports it in `hirdd load`.
Start a build that understands the fence before reconnecting
the hub. To return to a legacy daemon from format 2, use the
[format-1 restore procedure](09-compatibility.md#restoring-format-1).

Run `hird hub --load` on the machine serving the hub to collect its latest sample and request
each connected target's load section over the regular target connection. The command uses
the existing hub and writes JSON to standard output. The hub also replaces `hub-load.json`
in the hub data directory every ten seconds. Its report includes target intake age, decode
and service time, ping round trips, bytes written, writer queue age, per-window attach queue
depth, store worker execution and queue age, and roster fan-out. Each target and each window
writer also lists its heaviest frames by method and thread event kind (`byKind`: frames and
bytes each way, P617). It uses counts, bytes, durations, method names and target identifiers.

The cache metrics report SQLite event commit and WAL checkpoint timings, plus rewritten item
rows and bytes after applying deltas. The hub samples Stop and approval intake, routing,
writer selection, and writes. The target measures provider invocation and confirmation.

The Troubleshoot report includes message pump and frame time. For a matching Stop or approval
event it records time from sending to receiving the event and to issuing a frame. In egui the
frame is built on the UI thread. For Android it is the controller's view update.
Each process measures its durations on its own clock.

The daemon's ordered persistence service groups writes for one file behind that file's data
barrier. It handles short writes at known byte offsets, publishes authoritative replacements in
order, and fences a file after an uncertain write or sync failure. The stores determine which
effects can follow a completed barrier. The daemon keeps ownership through the final drain.
Provider disposal ends the captured adapter generation before teardown begins. A continuation
that was waiting for a journal barrier cannot invoke that adapter after teardown.
The live journal, transcript snapshots and thread summaries publish request state after both
the request snapshot and journal barriers. Successive provider inputs for a thread wait for
its pending requests and turn transitions. The daemon holds turns through the journaled
completion and its report bookkeeping before continuing idle dispatch. Tool output spools
sync their bytes and names before a journal entry advertises the extended output. Reused
uploads verify the existing content-addressed inode and its metadata before returning a
reference. Closing journals drains pending barriers and seals modified replay files off the loop.
Output maintenance reclaims versioned spools after replay names and metadata are durably
published, preserving referenced versions and work in flight. The daemon load report samples
the retained bytes.
The owner accounts for incoming provider and mesh payloads before they enter a queue. Its
64 MiB input allowance includes up to 8 MiB already decoded by an adapter while it stops
pulling. This allowance is separate from the 64 MiB writer budget. An admitted provider event
can transfer its credit to the journal until the file's barrier releases it. If a projection
needs more credit, it stays in its already-accounted provider lane until the journal can admit
it. The active persistence workers use fixed-size encoding buffers for streamed snapshots, so
a snapshot can supply the prerequisite for a journal entry even when both queues are full.
Providers that pull their input pause at the input watermark. If Codex saturates admission,
hirdd detaches only its connection and uses the verified store and thread subscription to
recover native items and pending requests. A separate part of the read-ahead allowance keeps
closed-turn and resolved-request observations through the detach. Their native identities
remain owned until the session journal confirms the transition. When a recovered item is
refused, the next verified history read completes the items before their turn's ending is
published. An unavailable history read can be retried with backoff on the existing verified
subscription. An oversized native error uses a bounded preview with a truncation marker. Shutdown
drains accepted observations while the journal is open. If native history is still missing, the
next start can recover from the original store using the recorded turn identity. The load report
shows current and peak input bytes and admission refusals.
Operation-log compaction at startup uses that writer's replacement path and completes the
directory barrier before the daemon opens the log for new operations. A repaired tail also
crosses a recovery barrier. The dispatcher bounds batch copies and rotates between files.
Session and ingress writers share an fsync limit. The default pool allows three syncs at
once, leaving one worker available for other I/O. Load diagnostics include fsync queue time.
Startup pruning defers when the retained operation records exceed the replacement budget or
the temporary write fails. The original log and its operation ids stay active in that case.
If rename succeeds and directory sync fails, the active writer carries that directory
barrier into its next durable append or clean close.

The operation log records a successful end after the effect's own publication barrier.
Project changes publish a complete snapshot with bounded buffers before returning or
broadcasting it. Authoritative thread, provider and mesh snapshots also sync their directory
entries before relying on the new names. Codex may recover a missing ownership entry from a
HIRD journaled turn when the bound store and live harness both confirm that identity.
Cold Codex recovery verifies the store binding and a journaled HIRD turn before probing.
It checks the returned native thread id and joins an owned turn once per connection.
A mismatched or unreachable backend leaves the original turn and pending requests open.
If the verified native history is temporarily unavailable, the daemon schedules another
read. It follows the provider’s history cursor in bounded batches until it finds the
retained turn, and commits its items before its ending.
The daemon records a stable Codex input origin before starting a user turn. On recovery,
it can recognize that turn's input echo and preserve a separately identified external
input in the same conversation.
Provider coverage is published under `provider-ingress/` before Codex subscriptions or
Claude query stdout can supply observations. Incoming carriers reserve decode workspace.
When storage is slow, the daemon can keep receiving into a bounded, ordered ingress log.
The ingress writer syncs its own files independently of the session journal. Both use the
same storage volume. The applied cursor advances after destination barriers and permits
reclaiming the covered segments. `hirdd load` reports reserved bytes, committed and
applied positions, and possible history gaps.
Native plan proposals are persisted and replayed through this same ingress path before
reclaiming their covered records; a restart preserves both the proposal and the turn ending.
The provider registry captures the emitting adapter and its store before admitting an
observation. Queued and buffered observations keep that binding across a provider
reconfiguration. A pending request belongs to the store that raised it.
The request ledger durably admits a change in an immutable recovery segment before it
replaces `requests.json`. The ordinary request path publishes both files asynchronously.
An unreadable primary or segment fences family retention and keeps verified records
available. If the ledger paths fail, an already observed request can use the separate
journal recovery directory. While all paths are unavailable, its input charge stays held
until a durable copy exists or shutdown leaves ingress application pending.
Family Delete drains outstanding record writes before its final local check. A request
in the provider carrier, the thread input queue, or the pending ledger blocks removal.
The final check and local cutoff execute together. The provider's receipt for a raised
request follows the request ledger and journal barriers.
For a recovered question, the ledger keeps both the original request identity and its
saved answer. A live mesh tool receives the answer after the offer is durable. The
daemon verifies its receipt before resolving the question. A detached question uses a
stable queue entry and a durable handoff marker before a follow-up turn can start.
Codex notifications that become transcript notices get a unique item ID at observation.
Ingress records keep that ID through replay, so a later notice in the same turn or idle
thread appears as a separate item after restart.

If the provider can have dropped events upstream during an outage, the daemon retains
the last verified prefix and shows “History may be incomplete since ‹time›” for the
affected coverage. Reopening a thread can reread history the provider still has.
Questions reissued by the provider follow the usual request and journal barriers.
Codex continues running independently of the target connection.
Recovery treats a missing file as first use or an absent optional snapshot. Uncertain reads
of authoritative files stop recovery before serving or rewriting them. Claude also requires
verified process-exit or PID-reuse evidence before removing a child from its ledger.
An inspection failure leaves the last verified ownership and turn in place. The orphan
poller reports the failure and backs off, and Stop withholds signals until it can verify
the PID. A legacy daemon whose PID cannot be inspected prevents a successor from serving.

On shutdown the daemon closes admission, stops scheduling new deliveries and drains accepted
operations through their outcome. It keeps provider listeners and journals active through
provider teardown, so requests and final output delivered in that interval reach the journal.
Codex teardown detaches the HIRD connection. Claude Code teardown closes HIRD-owned queries
and waits for their final events. If teardown fails or exceeds its wait, the daemon closes
both adapter admission paths, drains accepted facts, and records an unverified stop in
`hirdd load`. An open native coverage record remains recoverable. The clean marker follows
the journal and store barriers, and the writer claim is released last. The load report
includes the serving Node version.
Failed initialization closes input sources and the persistence owner before releasing the
same claim. A late cache result still belongs to the closed owner and cannot publish through
it after a successor takes over.
Provider-owned uploads use that same owner for blob and metadata publication. A finished
Claude orphan poll checks its source again before translating history into transcript items
or writing tool images. Claude query consumers finish under the old claim.

Startup verifies existing journal replay data. An idle primary can open for append when it
first receives an event. Reusing a seal requires both a clean root that records this seal
format and matching journal file identities. The first clean stop after upgrading from a
legacy writer, and clean stops after restoring a copy or returning from a legacy writer,
seal any inherited journals. Two workers flush the replay data and publish its metadata
off the event loop. `hirdd load` reports progress, and the root stays unclean until the
work finishes. An unverified lineage or a cursor ahead of the recovered head starts a new
epoch. Changes to positions, leases, replay coverage, recovered data or file names
also require their own barriers before a clean marker.
After an interrupted seal, a matching replay inode stamp preserves that inode's data
barrier. Recovery still changes epochs and republishes the journal metadata and names.
Journal maintenance checks the home writer claim and the journal's lifetime before
replacing files. A closing writer drains admitted cursor maintenance, including its
temporary file cleanup, before releasing the home.

## Window input and frames

The egui host tags each platform input batch with its capture time, currently focused widget
and the dialog opening painted on top in the last frame returned for display. The ordered
queue cuts before and after ownership changes such as pointer presses and releases, focus,
assistive actions and activation keys. Pointer movement, wheel, zoom and edits remain in
order between them. A change that affects ownership gets a settling update before the next
activation reaches the toolkit. Queue delivery compares the original opening with the live
opening, so an activation captured against a dialog that has already closed expires.

Events in one platform batch share its capture time. Gesture timing uses that time at
delivery. A batch's reported size applies after its input. Past 100 ms of queue age, later
passes in one frame can catch up within an 8 ms budget. The queue applies its bound at 500 ms,
when hidden, or above 256 queued events. See [Input order](07-ui.md#input-order) for what the
user sees.

## Footprint budget

Targets to hold ourselves to, measured from the first milestone onward. These are goals, not
measurements.

| Metric | Budget |
| --- | --- |
| Host binary, stripped | under 20 MB |
| Window resident memory, idle, 5 000 cached threads | under 80 MB |
| Hub resident memory, window closed | under 20 MB |
| Host CPU, idle | 0 % (no repaint without input or events) |
| Cold start to interactive sidebar | under 300 ms |
| Streaming repaint rate | capped at display refresh; deltas coalesced |
| Stop / approve latency while an upload is running | under 250 ms at the 95th percentile on a slow link |
| `hirdd` daemon bundle (sent on each HIRD update) | under 3 MB |
| `hirdd` runtime (once per target per runtime version) | as small as the chosen runtime allows; shown with progress |
| `hirdd` resident memory, idle | under 60 MB |

Journal records count toward `hirdd`'s memory only for threads in use (`lazy-journals`): before,
every journal opened at start stayed in memory (1 000 threads with 540 MiB of journals:
about 730 MB resident). Measurements are in `daemon/experiments/README.md`.

Stream compression ([P616](03-protocol.md#compressed-frames)) costs memory per connection,
created only once negotiated and freed with the connection. Each sender sizes its zstd window for
its receiver ([03](03-protocol.md#compressed-frames)), so the hub's end of a connection stays
near 1 MiB: 878 KiB per target (a 605 KiB decoder for `hirdd`'s 128 KiB window, a 273 KiB
encoder) and about 1.4 MiB per attached window or phone (a level-3 encoder of about 1.25 MiB, a
157 KiB decoder), plus 406 KiB once for the shared `zstd-d1` dictionary tables. Three targets and
two clients: about 5.8 MiB of the hub's 20 MB budget (measured `ZSTD_sizeof` of the contexts after use; the
first cut, a 512 KiB window both ways, cost 2.6 MiB per end, 13 MiB for the same five). `hirdd`
holds 1.5 MiB per hub connection, the phone about 1 MiB. With deflate, about 300 KiB and
50 KiB. A decompressed `0x03` frame
needs at most one more 1 MiB frame buffer, the same bound as an ordinary frame. `hirdd`'s side
runs on Node's thread pool.

Memory is measured for the whole local process tree — the window, the hub, its `ssh` or
`wsl.exe` children, and the local `hirdd` — not one binary alone.

Design choices that serve the budget:

- **One small network stack, in the window only, for the updater.** The UI talks to targets only
  through the hub over pipes. Its one HTTP client is [the updater](#the-updater)'s: `ureq` with
  rustls on *ring* and the webpki root store (no OpenSSL, no system TLS), used on worker
  threads and only by a Windows build (P89). `hird hub` never calls it. Measured cost: the
  release `hird.exe` grew from 18.42 MB to 19.60 MB (+1.18 MB), inside the 20 MB budget with
  little room left.
- **One small async runtime** on a single I/O thread, plus a small bounded worker pool — in
  the hub. The window links no async runtime at all beyond what its one local socket needs.
- **One binary, two modes.** `hird hub` loads no window, GPU, or font code, so the part that
  stays running is the small part.
- **On-demand syntax colours.** The window's background jobs load `two-face`'s syntax set
  on the first text job for a File or Diff tab. The compressed grammar asset is 959 011 bytes.
  In five fresh WSL process runs with the release profile on an Intel Core i9-14900HX,
  an empty Rust file loaded the syntax set in a median 1.68 ms and added 2.75 MiB of RSS.
  Highlighting a 10 000-line, 538 kB Rust sample then took a median 1.09 s and added
  11 MiB of RSS, including first-use Rust regex compilation and the returned spans.
  A Windows GNU release size probe built the same `hird.exe` with default features and
  `preview` twice, using a temporary entry point to link the text engine in the second build.
  It measured 31 142 400 bytes before and 33 733 120 bytes after (+2.59 MB).
  Both builds exceeded the 20 MB host binary target above.
- **Reactive repaint.** egui repaints on input or on an explicit request from the I/O thread.
- **Bounded memory by construction.** Only open threads hold transcripts in memory; everything
  else is rows in SQLite. See [07 UI](07-ui.md#rendering-and-memory).
- **egui on desktop.** *Automatic* starts with OpenGL through wgpu on Windows (D132) and glow
  on Linux, with wgpu Vulkan and software available as fallbacks (P434). Use `--renderer <id>`
  to select an egui graphics backend for one launch. [The renderer](#the-renderer)

**Web preview.** The optional `preview` feature loads Chromium in a dedicated browser host on
the first tab. The Rust controller releases that process after the last tab closes. The hub
and ordinary window do not load the CEF library. On Linux the helper uses the HIRD executable
with a subprocess flag. On Windows the CEF sandbox bootstrap loads the matching HIRD adapter
DLL. The pinned minimal x64 downloads are 333 MB for Linux and 175 MB for Windows (compressed,
decimal). The staged Windows runtime occupies approximately 441 MB. Runtime files are excluded
from the stripped HIRD executable budget. Active-preview memory belongs in whole-tree
measurements. The helper publishes premultiplied BGRA through shared memory and sends a pipe
notification when a surface changes. The egui adapter updates the showing viewport's texture
through the common texture API for glow, wgpu and software. [Web preview](11-preview.md#the-browser-host)

**Desktop voice calls (P391).** The Windows controller starts a separate offscreen CEF
host for the duration of a call. It uses the browser runtime already shipped by the installer
and publishes no paint surfaces. The existing Chromium stack supplies WebRTC, Opus and audio
processing. A stripped Windows GNU release at `05d77f5` with `preview` and the embedded daemon
measured 36 220 416 bytes before the desktop call work, above the 20 MB target. Standalone
Windows GNU probes using bundled libopus measured 2.08 MB with str0m/Windows CNG and 3.36 MB with
webrtc-rs/Tokio/ring. Those are standalone sizes. The Windows adapter DLL grew by 56 648 bytes.
The browser runtime is loaded only during a call or an open Browser tab.
[Desktop call host](11-preview.md#desktop-voice-calls)

### The renderer

D128. The egui window can draw with OpenGL through `glow`, or with `wgpu` on Direct3D 12, Vulkan or
OpenGL; and in software — on Windows Direct3D 12 on **WARP**, Microsoft's software rasteriser
that every Windows has, so HIRD runs in VMs without a GPU such as Windows 365; elsewhere
wgpu's CPU adapter (lavapipe for Vulkan, llvmpipe for OpenGL).

At start, before any window exists, the window reads its **display file**
(`<config>/display.json`, written by the window itself — it is not the hub's cache, and it is
needed before the attach): the user's choice, and a start marker. Then:

| Last start | First try | If it fails to initialise |
| --- | --- | --- |
| reached its first frame, or first start | the choice | software |
| the choice never reached a first frame (crashed or killed) | software | the choice |
| the choice is software | software | *Automatic* |

On Linux, a glow start that fails to initialise tries wgpu Vulkan, then wgpu software.
If glow failed to reach its first frame on the preceding start, the next start begins with
wgpu Vulkan.

"Fails to initialise" is eframe returning an error — no adapter, no device, no OpenGL context
— and the retry happens in the same process (eframe keeps its event loop for a second
window). The marker "starting with X" is written before X is initialised and cleared after the
first frame, so a driver that takes the whole process down is caught at the next start; that
renderer is then skipped until the user selects **Try it again** (P72), so a crash cannot become
a loop. On wgpu the adapter is picked by HIRD: hardware first (discrete, integrated, virtual),
the CPU adapter only for software — or when it is all there is, and then Settings says
"software". What runs is recorded and shown in Settings → Window ([07](07-ui.md#display)).

`HIRD_RENDERER=<id>` or `--renderer <id>` (`auto`, `dx12`, `vulkan`, `wgpu-gl`, `glow`,
`software`) overrides the choice for one start. `HIRD_RENDERER_FAIL=1` makes the first attempt
fail to exercise the fallback.

Building `wgpu` in costs **3.3 MB** of executable: the Windows release `hird.exe` is 14.6 MB with
`glow` only and 17.9 MB with both (still under the 20 MB budget). The tray adds four small
crates on Windows (`tray-icon`, `muda`, `keyboard-types`, `crossbeam-channel`).

Footprint per renderer, measured on a Windows 11 laptop with an integrated and a dedicated GPU, the
window maximised, 12 s to settle, then CPU time over 15 s (`Get-Process` TotalProcessorTime)
and memory at the end. *Idle* is the demo's first-run page (`--demo fresh`), where nothing
moves; *busy* is the demo fleet (`--demo`), whose streaming turns and spinners repaint
continuously.

| Renderer | Adapter picked | CPU idle | CPU busy | Working set (idle) | Private bytes (idle) |
| --- | --- | --- | --- | --- | --- |
| OpenGL (glow) | the default OpenGL driver | 0.1 % | 18.8 % | 163 MB | 88 MB |
| Direct3D 12 | dedicated GPU | 0.1 % | 2.5 % | 247 MB | 427 MB |
| Vulkan | dedicated GPU | 0.3 % | 2.3 % | 199 MB | 418 MB |
| OpenGL (wgpu) | integrated GPU | 0.1 % | 3.5 % | 196 MB | 59 MB |
| Software (WARP) | Microsoft Basic Render Driver | 0.1 % | **~2 300 %** (23 cores) | 145 MB | 360 MB |

(CPU percentages are of one core.) Idle is zero for every renderer, as the reactive repaint
promises. While something animates, software rendering is expensive — WARP spreads each frame
over every core — which is acceptable for a fallback that exists to make HIRD usable on a
machine with no GPU, and is a reason to keep animations few and slow. `glow` costs more CPU per
repaint than wgpu on this machine. These measurements predate the Windows default change in
D132. A window hidden in the tray used 0 ms of CPU over 15 s while the demo fleet streamed
(it had used 25 % visible). On WSLg the only Vulkan adapter is lavapipe ("llvmpipe"), so
*Vulkan* and *Software* both run on the CPU there, and Settings says so.

### Windows software OpenGL (P595)

On Windows, **Automatic** reads DXGI adapter descriptions and software flags without creating
a D3D device. At the console, available DXGI hardware keeps the D132 renderer plan. With no
DXGI hardware, HIRD checks a system WGL context on a test window. Remote Desktop also checks
that context even when DXGI lists hardware, since the session can expose a software GL path
on a machine with a GPU. A usable hardware WGL context keeps D132, including on hybrid systems.
Explicit renderer choices take precedence. The process caches the probe result. The GPU-less
console VM covers software selection. The remote policy still needs hardware-accelerated and
software-only RDP guest tests.

Glutin and wgpu resolve native WGL calls from System32. For software OpenGL, HIRD verifies
the installed `renderers/mesa-26.3.1/opengl32.dll` against the pinned SHA-256 and prevents
writes or replacement while the DLL is in use. Glutin resolves WGL operations from that
module, with dependency search limited to the renderer directory and System32. Verification,
loading and binding are one-time startup costs before the event loop runs. HIRD logs the GL
driver identity, requires llvmpipe and tests a hidden present before creating the app.
A verification, driver or context failure tries DX12 WARP. The first successful application
swap clears the startup marker. If the first swap fails or startup crashes, the next launch
starts on WARP. The one-time notice stays pending until drawn in the footer,
including across a failed WARP startup. Settings retains the fallback reason.

Mesa uses swap interval zero so an immediate input frame can be submitted without waiting
for the monitor's refresh interval. Before loading Mesa, HIRD removes any inherited
`WGL_SWAP_INTERVAL` from its process environment. If the effective WGL interval still
reads back as nonzero, HIRD logs the value and tries WARP for that launch. The event loop
schedules follow-up frames at most
30 times a second per window. The
first key, IME, pointer button or wheel event following 66 ms of input quiet can render
immediately and consumes a frame slot so the next follow-up waits for the next slot.
Visible app animations such as the spinner request updates at 15 Hz and use
elapsed time for their phase. Passive age labels and timer updates wake at most once a
second. Interactive deadlines can wake sooner, including the focused terminal cursor's
530 ms blink. With no pending work, input or visible animation, the loop sleeps.

### Windows compatibility

Windows uses egui (P594). Unknown saved renderer ids use **Automatic**; unknown
start and crash markers are ignored.

The controller loop reads JSON commands from a queue and writes one JSON view frame
per line. The Android app
(`crates/hird-android`, P376) runs the same loop in-process through
`hird_app::view_protocol::ViewController`: commands and frames cross JNI over channels, and the
last frame is `{"stopped": {"error": …}}`. That build leaves out the `desktop` feature (eframe
and winit, file dialogs, the system clipboard, the system font scan, the updater's HTTPS client,
the preview host); what those did for the controller goes through
`hird_app::platform::PlatformHooks`, which the embedder fills (P378). Its attach is to a hub by
address over Tailscale (`AttachConfig::remote`), which it never starts, stops or replaces.

## Resource pressure and persistence latency

The owner requested an autonomous target-local resource coordinator (2026-12-09).
Pressure means stalled work, not merely CPU utilisation or used disk capacity.
On Linux the machine-wide PSI CPU, memory and I/O readings detect contention
caused by both HIRD and unrelated processes. The detector samples PSI some avg10 every five seconds. It requires 24 consecutive
high CPU samples (about 120 seconds), 12 high I/O samples (about 60 seconds),
or 6 high memory samples (about 30 seconds). Thresholds are CPU 50/15%,
I/O 25/5%, memory 10/2% (high/recovery). Recovery requires 12 consecutive
quiet samples (about 60 seconds). Missing metrics
are not zero. Non-Linux equivalents remain to be implemented.

The Linux target daemon samples without an attached host. When it has active
or measurably heavy HIRD-controlled threads and an available provider advertises Full access, it
fences one coordinator launch durably before sending it to that provider. An
uncertain launch is not retried, even after restart, until a new pressure
episode. The coordinator has its own root thread, with no parent delegation.
The detector writes one HIRD-authored notice per eligible active or heavy local thread,
including the coordinator address, into the mesh and transcript. It attempts
steering or the provider's native mid-turn delivery; if neither is possible,
the notice is visible immediately and stays queued for the next supported
boundary instead of silently stopping the turn.

Whether a thread has a turn running is not evidence of cost: a harness's
background job (a build started with `run_in_background`, say) keeps running
after the turn ends, while HIRD shows the thread idle. So while any PSI reading
is above its high level, and during an incident, the daemon also reads
`/proc/*/stat` every sample and attributes CPU time and resident memory over the
interval to threads ([resource-pressure-attribution](decisions/resource-pressure-attribution.md),
Proposed). Every harness marks the commands it runs with the conversation id in
an environment variable (`processEnvKeys`: `CODEX_THREAD_ID`,
`ANTIGRAVITY_CONVERSATION_ID`, `CLAUDE_CODE_SESSION_ID`;
[verified](research/harness-surfaces.md#which-conversation-a-process-belongs-to-verified-2026-12-16)),
which survives `nohup`, `setsid` and reparenting; a mark naming a native
subagent counts for the thread that runs it. A process carrying a mark belongs
to that thread; when a harness runs inside another thread's shell, the inner
mark wins. Without a mark, a process descending from a harness process that
serves one conversation (`processRoots`, Claude Code) belongs to that thread.
Anything else is matched by working folder to the most specific thread folder,
never the home folder; a folder shared by more than three threads is reported
as unclear. A thread with at
least half a core or 1 GiB attributed joins the notified threads even when
idle; its notice states the measured load and job. The coordinator's prompt
lists the measured threads, the total and the unattributed remainder, so load
is called "outside HIRD" only when it is. Job names are the outermost non-shell
command below the harness, truncated and with likely credentials redacted. One
scan of about 1,500 processes takes about 60 ms and runs only under pressure.

The coordinator asks what work is in progress, identifies costly workloads,
and introduces their threads to one another to negotiate resource-intensive
time slots. Workers use their normal mesh permissions when reaching out to
other workers. Outside workloads have priority; agents adapt to the resources
left over. The coordinator can stop only a notified HIRD-owned local turn,
with a reason and after a delivered request to cooperate. This cannot recurse
through workers, force-stop a harness, take over a foreign session, or clear
an outstanding question or approval. Once the incident ends or the
coordinator finishes, the elevated mesh scope expires. The coordinator is
visible above Pinned until Done and read, when it moves to Settled.

Separately, measure and improve the HIRD control and durable event pipeline:
provider ingress commit, processed versus checkpointed position, age of oldest
unapplied event, journal publication, hub queue, UI receipt, and send-operation
latency. A 2026-12-09 trace showed provider completion at 12:35:58, ingress receipt
by 12:36:06, and incomplete UI rendering at 12:39. The cursor had hundreds of
committed but unapplied events. Multi-second fsync stalls and synchronous
event-loop stalls compounded the backlog. Cursor replacement coalesces at up
to 100 ms, flushing sooner when 512 processed events await checkpointing, and
appends already batch. The cursor still covers only a durably applied prefix;
shutdown flushes it and recovery retains the same replay and deduplication rules.
The operation log for control requests has bounded priority over queued ordinary
jobs and fsyncs: after four foreground dispatches with ordinary work waiting,
normal work gets a turn. It cannot preempt a running sync, or change the ordering
or durability of any file. Remove unnecessary synchronous I/O from the daemon's
live path. Never publish an uncommitted
approval or weaken the journal/deduplication guarantees.
