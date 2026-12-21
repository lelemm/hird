# 14 — Android

**Confirmed** (P372, P373, P375, P403, P405, P406, P445, P452). Post-MVP ([01](01-overview.md#mvp-scope)).
Full Windows parity (P374) remains **Proposed**.

## Connecting after YAAC

The HIRD app has its own Android storage. Restore or set up HIRD on the hub
computer first, then enter that hub's Tailscale address on the first connection
screen. Existing conversations are available through the restored hub.

You can also select a YAAC or HIRD `hubs.json` backup with **Import saved
hub addresses**. Review the addresses before connecting. The import copies
addresses and labels into new Android entries. Phone-local drafts and settings
remain in YAAC. A local-only desktop entry without a network address is skipped.

## Questions and forms (P600)

Android shows the same **Don't answer** action, reason when unavailable,
and confirmation as egui, including **Don't answer and stop turn** when required.
Both use the shared controller and the active hub's routed operation; a lost acknowledgement shows an uncertain outcome and
**Check latest status**, never a resend. Dismissed items stop counting toward
**Needs you** and leave one line in chat: **Question dismissed by you**. A pending
question or form does not disable the **Send**, **Queue**, or **Send now** actions
that would otherwise be available. Older peers that lack the capability
do not show the dismissal action.

## What it is (P372)

The Android app is **a second client of the hub** and uses the same attach protocol as the
Windows window. The hub still owns every target connection and stays the only writer of the cache
(invariants 1 and 14). The phone never connects to a target.

```
 hird (Windows window) ──local attach──►  hird hub  ──one stream each──►  hirdd on every target
 Android client ────attach over Tailscale──►  (the same hub)
```

**Reaching the hub (P373).** The phone reaches the hub over **Tailscale**. It has no pairing step
of its own and no QR code: the phone and the hub host are on the same tailnet, and the attach is
the one the window uses, carried over that network instead of the local socket. The hub binds
only its Tailscale addresses, and admits only devices of its own Tailscale login, checked with
`tailscale whois` before anything is read. So the local socket's guarantees (user-only, the same
owner) hold for the phone too. It is off until the user turns on **Settings → Android → Allow
the Android client over Tailscale** ([02](02-architecture.md#attaching-over-tailscale), P377).
The hub keeps trying every one of its Tailscale addresses it could not bind yet, and picks up
ones that appear later; until then it says *Listening on IPv6 only — retrying 100.x…*. The
phone's connect (the same `HubClient::connect_tcp`) never keeps a connection to itself, and an
unreachable hub is shown as *Could not reach the hub:* and why, once (P451).

**Versions.** The window and the hub are always the same build, but a phone updates on its
own. When the builds differ, the attach adapts through the dialect layer, as `hirdd` does
([09](09-compatibility.md)). A phone never stops, replaces or restarts the hub. The hub enforces
this: `hub/shutdown` and the start-at-login and idle-exit settings are refused from a client
over Tailscale (`remote_not_allowed`). The phone shows that setting read-only. When it is newer
than a hub, it can ask that PC to install the phone's build with the frozen `hub/update/request`
([09](09-compatibility.md#the-frozen-core), [install](install.md#updating-from-the-phone)).

**Updates** follow [17](17-updates.md) (P454). The phone works the same with one saved hub or
several. Every saved hub's controller reports its build, and the controller's coordinator
(`NativeController.updateOffers`) decides what to offer. The phone draws the result as cards at
the bottom of the window and in **Settings → Check for updates**:
- **A hub is newer (rule 3): Update HIRD on this phone to build N.** N is the newest hub's build,
  never older than any hub. One tap downloads that exact APK, checks it against the release's
  `manifest.json`, and opens the system installer. The first time, the card walks through
  Android's "Install unknown apps" for HIRD, and the installer opens on return. A phone refused
  by its hub (`window_outdated`) shows this card over the *Update HIRD* page. The refused
  controller keeps the hub's build for this; it used to drop it, and the phone could then only
  say the builds differ.
- **This phone is newer than a hub (rule 1): Update HIRD on <pc>**, one card per older hub, for
  any kind of hub (Windows, WSL, a Linux service). The button, its confirmation and each step
  are the hub's own row (`shell.hub.pcUpdate`, P403/P432/P453). A hub that cannot update says
  why. The outcome stays on the card, and nothing is retried.
- **All on one build, GitHub newer (rule 4): Update HIRD on this phone** to that release first.
  The phone checks the latest release once per start and on Check for updates. Afterwards each
  hub gets its card under rule 1.
- **hirdd waiting (rule 2):** after a hub update, each target whose `hirdd` waits for idle shows
  *hirdd on <target> will update when idle*. **Update now** asks first when it would interrupt
  a turn (`shell.updates.daemons`, `updates.daemonNow`).

**Check for updates** reports progress and distinguishes a failed GitHub check, an up-to-date
app, and an available release that the coordinated flow cannot offer yet (for example, a saved
hub hasn't answered). When the check fails or the release cannot be offered, Settings links
to the official releases. A failed refresh keeps the last verified offer, and the hub build
still takes precedence under rule 3.

**Later** hides the cards until the offer changes. A download never hides. Nothing is
downloaded, installed or requested without a tap. Details in
[android/README.md](../android/README.md#releases-and-updates).

**Two clients, one owner.** The window and the phone are the same user. Everything that already
holds for two attached windows holds here too: an action carries an operation id, a request is
resolved once, and a late tap on an old card cannot answer a newer request.

## How it is built (P376)

The app embeds **the Rust window controller** as a native library. Compose draws the JSON
view frames and sends commands back through JNI. Shared behavior lives
in one place, and parity comes by construction. The controller attaches to the hub over
Tailscale. The plan is in [plan/android.md](plan/android.md).

## Parity (P374)

The parity goal is to offer **the features of the Windows client that make sense on a phone**,
plus controls for its own device behavior. The design work is how each feature is delivered on a
small touch screen.
Features with no use on a phone (diagnostics and troubleshooting, desktop renderer and window mechanics,
desktop-only developer tooling) are marked *not needed on Android* in the list, each with its
reason. This was the owner's call. The full list, with sources, is in
[design/android-parity.md](design/android-parity.md). The screens, and the mapping from desktop
mechanics to touch, are in [design/android-screens.md](design/android-screens.md). The generated
mockups are in [design/mockups/android/](design/mockups/android/).

The mechanics that do not exist on a phone map to Android mechanics that do the same job (P375):

| Desktop | Android |
| --- | --- |
| Hover | Touch and hold |
| Right-click | Touch and hold, which opens the menu as a bottom sheet |
| Ctrl / Shift selection | A tap on the state mark; Select range and Select all |
| Keyboard, Commander (P599) | **Ctrl+Space** on a hardware keyboard opens Commander. [Touch routes](design/android-parity.md#commander-and-touch-routes) use the thread list, menus, cards, composer and Settings. |
| Back and forward | The system Back gesture; Forward and the history lists in ⋮ |
| The tray | "Keep running in the background": a foreground service with the ongoing activity summary (P711) and **Quit** |
| Sticky toasts | High-importance notifications with the same actions |
| An integrator's dialog over the window (P418) | A dialog in a thread is its card, built from the layout tree (`DialogLayout`); one without a thread opens as a sheet from its row above the thread list or from its notification; Back or × closes it (a cancellation), **Later** hides it |
| Side pane and divider | Tabs at compact width; the split at expanded width |
| File pickers, drag and drop | The Android system pickers, and the share sheet |

On a phone, Back from a thread opened in the agent list returns to that list when it reaches
the thread that opened the visit. After opening a parent from Related agents or its shortcut,
Back returns to the source thread and reopens its Related agents sheet.

Medium and expanded widths (foldables, tablets) use the desktop's own narrow-window rules, and
at expanded width the desktop layout as it is.

**Proposed (P626).** A phone held sideways gets a layout of its own, chosen by height as well
as width; see [form factors](design/android-screens.md#form-factors). It is built, apart from
the cast browser tab (P622 is not built), checked on the phone and tablet emulators (what was
and was not checked is listed there), and stays Proposed until the owner confirms it.

### Keep the screen on (P431)

**Settings → Keep the screen on while HIRD is open** is below the page list with the other
phone settings. It defaults to off. Turning it on immediately keeps the screen from timing out
while the activity is resumed, which uses more battery. Turning it off or leaving the activity
restores the normal screen timeout. The activity uses Android's window flag. One preference is
stored on the phone and used across all hubs, including when switching between them.

### Connection stability

Setup and the hub conversation list show one battery hint when Android optimizes HIRD or
an installed Tailscale. Dismissing it applies across hubs on this phone. **Settings → Advanced
→ Connection stability** keeps both statuses and shortcuts available. The checks run again
on return from system settings. Each shortcut opens the app details page where the user
can choose a battery policy. If unavailable, HIRD tries the Android battery optimization list.
The check covers the Android power allowlist only. Manufacturer controls can differ.
HIRD queries only the Tailscale package for this feature and requests no exemption itself.

## Reviewing changed files

On Android, **Changed N files**, the line counts and **Show all** sit together.
Tapping the row brings the summary into view with the turn’s diffs directly below it
in edit order. **Hide all** restores the usual conversation order and folding.

## Search in the thread list

Below the title and ID matches, **In conversations** shows the same [search results](07-ui.md#sidebar)
as desktop. The controller splits snippets into highlighted and plain runs and supplies local
times, machine status and **Load more**. Tapping a match opens the thread.

## Updates (updates-gist)

**Proposed.** **Updates**, at the end of the *Threads | Schedules* row with the count of cards,
opens a feed of one thread at a time from **every saved hub** (no switching), each card in its
own hub's theme. A card shows the thread (state, title, hub when several are saved, machine,
project, branch, harness, model, age), then the agent's **gist** of its last turn — **WHAT**,
**WHY**, **WHO**, **WHEN**, **WHERE**, only those the agent gave — and what it needs: the
questions it asked in plain text (**Reply** opens the thread) and its pending requests as cards
of their own (an approval with a plain allow and deny is answered in place with **Allow once** /
**Deny**; a question or form opens the thread at it with **Answer**). Without a gist the card
says so and shows the thread's preview. The top bar has **Close**, **Previous** and **N left**;
the bottom bar **Keep unread** (moves on) and **Mark as read** (clears that thread's unread mark,
then moves on; **Next** for a thread that is only waiting). The queue holds every unread thread
and every thread with a pending request — waiting ones first, then the most recent; a worker's
thread only while it waits for the user, since its parent posts one consolidated gist — and keeps
the cards it has shown, so Previous finds a card read elsewhere meanwhile. When it runs out:
*You're all caught up*. While Updates is open the hubs not shown leave the background mode
(P619) so their marks and gists stay current. The gist comes from the agent
([10](10-agent-mesh.md#the-tools), `post_update`); the decision is
[updates-gist](decisions/updates-gist.md).

## Resource coordination in the thread list

Desktop and Android share the sidebar projection: resource coordinators appear in
**Resource coordination** above Pinned until Done and read, then move to **Settled**.

## Projects across machines in the thread list

The thread list follows `hird-core`'s grouping, **Project › Machine › Worktree**
(cross-machine-projects): one section per machine of a project, a project's sections together,
each named by the project with its machine beside it. A row names its machine on its second
line unless a heading above it already does. The new-thread sentence reads "Create a thread for ‹project› on ‹machine› in the worktree
‹worktree›"; its machine selector opens as a sheet listing the machines the project is on, a
disconnected one disabled with its reason.

## Move to Tailscale: the phone follows a run (owner, 2026-12-18)

**Move to Tailscale** ([design](design/ssh-to-tailnet-wizard.md#android-follows-the-run-starts-nothing-owner-2026-12-18))
starts and is driven on the desktop. The phone starts nothing: Settings → Targets has no **Move
to Tailscale…**, no readiness card, and no **Use Tailscale…** on SSH rows when the hub has
`tailnetMigrate` (an older hub keeps its single **Use Tailscale…**). Under the SSH section it
says *Move SSH targets to Tailscale from HIRD on your computer.* when the hub has
`tailnetMigrate` and an SSH target. **Back to SSH** and **Forget SSH route** on moved rows are
desktop only too.

While the hub has a run (under way, paused, finished or interrupted, until it is closed on the
desktop), a card at the top of Settings → Targets reads it from the hub
(`hub/tailnet/migration/get` on attach, then the `hub/tailnet/migration` notifications):
*Moving to Tailscale · ‹done› of ‹n›* with the target under way and its step, *Moving to
Tailscale is waiting for an answer on your computer.* while paused, or the end (*Move to
Tailscale finished: 2 moved, 1 stayed on SSH.*, or *The move to Tailscale stopped when the hub
restarted. …*). **Open** shows one read-only page: every target's state and reason as on the
desktop's Move and Done pages, with no button but **Back**, and *Open HIRD on your computer to
change anything here.* (*… to go back to SSH or move the rest.* once it ended). Both are drawn
by the generic Settings renderer from the view controller's sections.

When a run ends while the app is attached and in the background (or another hub is on screen),
it posts one notification on its own channel (*Move to Tailscale*): the title *Move to
Tailscale finished* (or *stopped* when the hub restarted) and the counts, *2 moved, 1 stayed on
SSH.* A tap opens the
app. The shell frame carries the run as `tailnetMove { key, over, title?, text? }` for this.

## Project icons in the thread list

**Confirmed (owner, 2026-12-03), P476.** Android shows project icons in its thread list
and thread headers in the same package. **Proposed (P482, P487).** Each project section gives its
icon or monogram a 20 dp slot before the project name. The phone fetches bounded variants
from its active hub, caches them by hub and resolved asset identity, and applies the same binding, revision
and removal semantics as desktop. A missing asset draws the monogram in the same space.
Switching hubs cannot reuse a different hub's icon. Thread list changes keep their scroll
position. Settings → Projects on Android provides the same registrations, discovery and file-icon actions as desktop. Generation and preview are also included. P605 uses a modal dialog over Settings for icon actions, generation and review. The device picker remains available; **Choose from the project folder…** opens an in-app rooted target browser (not SAF), with the same availability, size and review rules as desktop.

When opening a thread, Android [shows the conversation’s loading state](07-ui.md#opening-a-conversation)
from the tap, before the controller replies. Cached messages remain readable during a refresh.

## The link (P393)

The phone's link is often mobile data, so the attach carries only what is on screen:

- **Drafts stay on the phone.** Typing sends nothing over the link: the composer's drafts are
  the phone's own, kept on the device ([06](06-attachments.md#drafts-across-a-restart)), never
  in the hub's draft store and never shown in another client.
- **Reconnection keeps the user's place.** After the phone sleeps or changes network the
  controller attaches again by itself; the open thread stays open (its transcript is read
  again once attached) and its composer keeps what was typed, including during the outage.
- **Only open threads stream.** The hub sends a thread's events only to clients that
  subscribed to it; a transcript evicted from the client's small recently-used set lets go of
  its subscription.
- **The sidebar fills a page at a time.** A phone starting without an index requests a 24 KiB
  first page from each connected target. It can show those rows while the rest of the index
  arrives (P400).
- **The link is compressed (Proposed, P616).** The phone offers zstd in `hub/hello`; once the hub
  agrees, both directions are one compressed stream per connection
  ([03](03-protocol.md#compressed-frames)), started fresh on every reconnect. Answers to secret
  questions travel uncompressed.
- **Streamed text in 100 ms steps (P617).** The phone asks the hub (`streamCoalesceMs`) to
  hold a thread's streamed text up to 100 ms, and longer while the link has not drained after
  a stall, and to send it joined. Requests, approvals and item and turn boundaries are never
  held ([03](03-protocol.md#between-the-hub-and-a-window-on-a-slow-link-p617)).
- **Back from a network change without a re-read (P617).** The hub keeps the latest events
  of each thread; the phone, subscribing again at its own position, is sent only what it
  missed, collapsed, and keeps its transcript.
- **Saved pages are text, read when a thread settles (P617).** Refreshing the saved startup
  pages asks for user and agent messages only (16 KiB), waits until a thread's turn has ended
  and it has been unchanged for 20 s, and uses the phone's own live transcript when it has
  one. A thread the hub holds live is read from the hub's cache, not the target.

Measured with `crates/hird-app/tests/remote_link.rs` (`--ignored`): the Android controller
through a 75 ms-each-way, 1 Mbit/s loopback proxy to a real hub and `hirdd` (fake provider).
Echo of a key in the controller: about 3 ms at the 90th percentile, independent of the link.
Typing 59 keys: 0 bytes on the link (about 1.4 KB before P393). Idle: 0 bytes. Streaming a
400-word answer in the open thread: about 19 KB down.

With compression (P616, measured 2026-12-10 against the same build without it, with P619
and the `zstd-d1` dictionary): a 20 MB tool output in an unopened thread, 39.3 KB → 2.5 KB
down; opening that thread 41.6 KB → 2.0 KB; streaming the 400-word answer 23.4 KB → 2.0 KB
down; attaching to a listed thread 7.7 KB → 3.2 KB both ways; reconnecting while typing
10.2 KB → 3.8 KB; idle 5 s 425 B → 229 B. Over the whole run, 129.6 KB → 14.4 KB (−89 %), the
same as the first cut with 512 KiB windows: the hub's per-client memory cap (about 1 MiB) costs
about what the dictionary and the compressed hello answer win back.

`crates/hird-app/tests/link_traffic.rs` (`--ignored`) breaks the bytes down per method and
event kind on both links, plain and on the wire (it inflates `0x03` frames), with 40 threads
and text drawn at random from a few hundred words, through a proxy that can also stall
(200 ms – 2 s) and drop the link (`tests/support/link.rs`). Against the build before P616,
P617 and P619, on the wire, phone link down: attach 42 → 5.3 KB; a 2000-word answer
287 → 11 KB; a turn with 8 commands 325 → 12.5 KB; 8 workers streaming while the phone views
one thread 307 → 4.8 KB; a 5 s drop mid-stream 265 → 20 KB; the workers again on a link with
3 stalls 396 → 31 KB; all scenarios together 1.72 MB → 93 KB (−94.6%), and the target link
1.59 MB → 103 KB (−93.5%). With the target 150 ms away each way, opening a thread the phone
had not opened takes about 1.1 s instead of 1.4–1.65 s, because its page comes from the hub.

**Dictation, Send and a link that stalls (P618).** Dictation audio goes to the hub as Opus
(else IMA ADPCM), encoded by the shared controller from what the app records, and the hub
hands the transcriber the PCM it asked for. The answer to a Send is written ahead of the
events already queued for the phone, and a Send left as "may or may not have arrived" is
settled after the reattach (`op/settle`): sent, or failed with Retry. A
recorded chunk no longer rebuilds the controller's views. A link that stops carrying bytes
while the phone waits for an answer is normally given up after about 8.5 s and attached again, and a
network change (Android's default-network callback, `shell.network`: a new default network,
or, under a VPN such as Tailscale, whose default network stays the same, a change of the
transports it reports, Wi-Fi to mobile data or back) probes the link — even
one that was receiving a reply a moment ago, since the old path may be gone — and retries a
waiting reattach at once; so does coming back to the foreground. After a network change the
link gets 12 s rather than 6 to answer (the tunnel is moving), an attach attempt in flight is
restarted on the new network, and failed attempts in the next 30 s are retried within 1 s.
An **established cellular VPN** session gets 22 s from its probe (P700), including
when the underlying radio switches without a callback. Any incoming byte cancels the
probe, even part of a compressed frame. A delayed watchdog still queues a real probe
before starting that budget. EOF and I/O failures end the connection immediately.
For 30 s after a cellular VPN loss, retry delays are also capped at 1 s even without a callback.
A truly silent path can thus take 24.5 s to give up after a send. Initial attempts keep
their ordinary timeouts. Signal-strength changes alone do not trigger probes.

While automatic recovery runs, only the composer hint says **Checking the connection
to the hub…** or **Reconnecting to the hub…**. An established connection gets 30 s
from loss to complete another hello before the Retry surface replaces the hint.
A rejected hello or failed initial attach still offers recovery immediately. A fresh
ordinary message queued while checking or reattaching waits in this controller
(one per thread) for first dispatch on progress from the verified link or a new hello
from the same hub. Send now, shell commands, compaction
and edits of the target's queue wait for connectivity. An already dispatched message
is never resent. A dictation keeps recording through a drop and is
transcribed whole after the reattach. Measured with `crates/hird-app/tests/remote_latency.rs`
(`--ignored`; same 75 ms / 1 Mbit/s proxy, a 120-turn thread open, the fake transcriber):

| | Before | After |
| --- | --- | --- |
| Link bytes up for 5 s of dictation | 160.8 KB | 12.1 KB (Opus; 40.8 KB as ADPCM) |
| Controller time per audio chunk (debug build, PC) | 2.3 ms | 0.11 ms (0.6 ms with Opus encoding) |
| Words at the caret after Stop | 0.19 s | 0.17 s |
| Send: bubble shown / "Sending…" gone | 3 ms / 0.17 s | unchanged |
| Link stalled with a Send in flight: given up | never (TCP: minutes) | 7.5–8.5 s |
| Reattached after the link is back | — | 0.09–0.16 s |
| Reattached after a clean drop | 1.16 s | 0.41 s |
| Drop in the middle of a dictation | dictation lost | all words, 0.17 s after Stop |
| A Send whose answer was lost | "may or may not have arrived", for good | settled after the reattach |

**Field evidence (P700, 2026-12-12, São Paulo).** Sampling the POCO’s TCP socket
once per second from 19:17:40 through 19:27:40 showed four replacements. Each
followed data queued without acknowledgements for 9–13 s. Tailscale repeatedly
reported relay then direct contact at the same carrier endpoint. A 22 s stall also
recovered. The last TCP connection survived the move to the LAN at 19:22:45.
The owner saw a fall from 5G to 3G+ during the trouble. These observations support
a radio interruption but cannot establish why the tunnel lost traffic or which end
closed each socket. With a surviving socket buffered dictation and stream bytes
continue in order. A new socket restarts dictation from the retained recording
and catches up the transcript from its journal position (P617–P618).

**Emulator check (P700).** With 250–300 ms each way and the debug cellular VPN
hint, a deterministic 16 s pause during dictation previously caused a second
hello at 8.85 s and two starts competing for the same recording. The updated
phone kept its connection and sent audio at 16.39 s. A 26 s pause instead
produced a hello at 24.83 s and a successful replacement start at 26.33 s.
The hub rejected the delayed start on the old socket. After a forced TCP close
the first post-hello request took 0.82 s (previously 0.89 s). These are single
observations on the shaped proxy, with random stalls disabled for the timed
pauses. They do not measure a real radio switch.

### Connection history (P702)

In **Settings → Advanced → Hub**, enable **Diagnostic telemetry** to collect phone
events for this hub. The setting is shared across its clients and defaults to off.
Advanced shows the local history. The newest 128 events survive a restart, separately
for each saved hub. The phone records probes and their first byte and ping round trip,
transport failures, reconnect attempts, Android network capabilities and VPN owner
when visible, power state and app/service lifecycle. A VPN flag says what Android saw.
It cannot establish that the peer was reachable, and Android can hide VPN ownership.
No periodic ping is added. After recovery the phone sends the ring to the same hub.
A [fresh agent lookup](10-agent-mesh.md#connection-diagnostics) also requests it.
The hub merges both clocks, so compare event order cautiously if device clocks differ.
See [what agents can learn](threat-model.md#connection-diagnostics-p701-p702).


## In the background (P619, P620)

When the app stops (`onStop`), and for every saved hub that is not the one shown, the hub
controller tells its hub it is in the background (`shell.visible` → `hub/client/visibility`,
[02](02-architecture.md#index-forwarding-and-background-windows-p619)). A phone in the
background is a long-lived, mostly idle link kept by the foreground service, where each send
wakes the radio for seconds. So it gets only what changes something it shows outside the app
(P620):

| What | When it arrives in the background |
| --- | --- |
| A request that needs the user, one answered elsewhere (its notification goes), a change of a request's text | At once, as a patch of the request list (`hub/notifications/requestsPatch`): the entries that changed, with the location, kind, short title, worker and the allow/deny ids the notification's buttons need |
| The "N need you" count | At once: the index changes that can move it — a thread starts or stops needing the user, its writer changes, a new thread already needs the user, or a turn/writer change of an orchestration root whose budget is exhausted — as patches |
| Running threads, running workers and finished unread threads (P711) | A changed `hub/notifications/activity` snapshot at most once every 60 s (only projected while a subscriber is in the background; foreground computes from its sidebar), with no extra index rows |
| An agent calling the user (`call_user`), the phone's own voice call | At once |
| A thread the user asked about finished (P629, **Tell me when it finishes**): `hub/notifications/finished`, or its ring | At once; nothing about other finished threads |
| A hub moving, the answer to a notification's Allow once / Deny | At once |
| Everything else of the index (running, done, titles, previews, git, non-exhausted root turns, non-attention removals), non-urgent hub broadcasts (rate limits, non-attention view updates, desktop updates not crossing `NeedsYou`, icons, skills, Tailscale status, discovery/PR/schedule/browser updates), target telemetry, live events of open conversations, `hub/index/changed` | Not sent; deferred hub broadcasts replay in arrival order (and active upload progress sends a fresh snapshot) while the phone syncs from its token when it comes back |
| The phone's own saved-page refreshes | Not made; they resume in front |

The controller does not rebuild its views for a message that changes none of the above: in
the background it builds only the `shell` view (skipping `sidebar`, `transcript`, `composer`,
`agents`, `settings`, browser/files/terminal JSON, and background startup-cache writes — so a
cold kill in the background reopens the last foreground snapshot) and only when the request
list, the counts, an incoming call, the voice call or the hub's own entry (name, connection,
a move) changed, or when the app sent a command. The Android transport blocks indefinitely on
`NativeController.waitFrame(handle, -1)` instead of polling on a 500 ms timer, eliminating
idle JNI wakeups. Notification observers watch only the `shell` request/summary slices (plus
notification permission state) and deduplicate `NotificationManager.notify` Binder IPC calls,
and open WebViews in `BrowserHost` call `onPause()` and `pauseTimers()` when the app is
backgrounded without an active agent browser call (resuming both on return or an agent call).

The hello carries the side the app was on when the attach started. Over Tailscale the connect
and the hello take seconds, and an attach started in the background (a screen-on wake, a
network change) is often still unanswered when the user opens the app. `shell.visible` then
only moves the controller's own flag, so the controller compares it with what its hello said
once the hello is answered, and sends `hub/client/visibility` for the difference before it
subscribes to its threads again. Without that the hub kept the phone in the background and
withheld every live event of the open thread until the app went out of sight and back.

The attach's TCP keepalive waits 15 minutes on the phone's end (20 on the hub's) in the
background and 30 s in the foreground ([02](02-architecture.md#attaching-over-tailscale),
[foreground-keepalive](decisions/foreground-keepalive.md)): with Tailscale each probe restarts
45 s of its own 3-second heartbeat, so short intervals keep the radio awake. That is wanted
while the screen is on and the app in front (the path stays warm, sends answer at once) and
avoided in the background. A request still arrives at once on a live link; a hub machine that died
silently is noticed within about 15 minutes, a network change probes immediately (P618), and
unlocking the screen wakes the link (P703). While Android is hidden and disconnected, reattach
backoff caps at 5 minutes instead of 30 s and pauses to a 30-minute safety fallback while
Android reports no default network (`onLost`), rechecking `activeNetwork` on screen-on and
resuming immediately when connectivity returns or the app comes back to the foreground.

On `onStart` the controller syncs each target's index from the token it had and
requests the selected conversation's missing events in the same round trip.
The last screen stays usable while this runs.

The foreground service shows **HIRD** with “2 need you · 3 running · 8 workers running ·
4 finished unread”. Zero parts disappear. With all four zero it says “Keeping your agents
in reach”. The sidebar's running filter includes waiting and background processes.
A worker has a spawning parent or is a native subagent. The unread count includes idle,
done and failed rows marked unseen. The counts cover the unfiltered list and workers,
excluding archived and dismissed threads. In front the controller uses its current sidebar.
In the background it uses the hub's three counts and still updates “need you” immediately.
Rust sums saved hubs for the collapsed notification and names each in the expanded text.
Tapping opens HIRD and **Quit** stops it. Updates stay silent on the low-importance
private channel and respect lock-screen redaction.

Measured with `crates/hird-app/tests/link_traffic.rs` (`a_phone_in_the_background`,
`--ignored`): the Android controller in the background over the lossy proxy (75 ms each way,
1 Mbit/s, stalls of 0.2–2 s), ten workers and the open thread running 214 turns in 126 s, one
approval every 20 s answered on another client 6 s later. Before → after P620:

| | Before (P619) | After (P620) |
| --- | --- | --- |
| Bytes on the wire, both ways, per hour of that load | 801 KB (5.9 MB uncompressed) | 46 KB (219 KB uncompressed) |
| Frames on the link | 497 | 25 |
| Wake-ups (sends more than 2 s apart) per hour of that load | 571 | 343 — each one a request appearing or leaving |
| Idle in the background, per hour | 60 wake-ups, 309 KB (saved-page reads) | none |
| View frames the controller built | 201 (25 MB of JSON) | 23 (1.7 MB) |
| A request on the phone after it reaches the hub's list | 11–102 ms | 8–94 ms |
| `call_user` → the phone rings | 143 ms | 131 ms |
| Back in front: open thread / list current | 0.35–0.48 s / 0.22 s | 0.41–0.72 s / 0.03–0.23 s |

Remeasured for P711 on top of #55 with the same ignored test and a fresh fake-provider
bundle. With a gap over 2 s defining a wake-up, busy traffic went from 21,600 B in
128 s (610 KB/h, 593 wakes/h) to 21,553 B in 126 s (614 KB/h, 655 wakes/h).
The three activity messages used 75 B on the wire and started three bursts. The test's
ten concurrent “workers” are started as ordinary threads, so P620 already sent their
root transitions in both runs. The first idle minute went from zero to one trailing
31 B snapshot of the final counts (1,860 B/h and 60 wakes/h if extrapolated). No
timer repeats it. A 60 s interval would halve the upper bound on activity sends from
120 to 60 per hour at the cost of another 30 s of lag.

Not in those numbers (below the application): the TCP keepalive. Before P620, both ends probed every
30 s, and each probe kept Tailscale's 3-second heartbeat going for 45 s, so the radio of an
idle phone never rested; P620 raised that to 5 minutes from the phone and 10 from the hub, and
the battery follow-up raised background keepalive further to 15 minutes from the phone and 20
from the hub (30 s in the foreground, where a warm path is worth it), each followed by at most
45 s of heartbeat.

A fresh phone's first index is packed by the hub (P619,
[02](02-architecture.md#index-forwarding-and-background-windows-p619)): on a live hub of 833
threads, 289 KB instead of 3.01 MB, with the rows' sidebar fields intact (measured before inactive rows kept their capped preview for the sidebar filter, which adds up to 200 characters per row before compression).

### Screen off and unlock (P703)

When HIRD was on screen at lock, the first screen-on signal after at least 10 s
off sends `shell.wake` to the selected hub controller. The phone measures sleep
with `elapsedRealtime`, which includes deep sleep. The normal Rust quiet clock
can exclude suspend time. Android may send the screen-off broadcast just before
or after `onStop`, so the receiver also accepts a stop within the previous 2 s.
User-present and activity start are fallbacks for the same wake. Screen-on alone
does not show content, mark anything read or switch the hub to foreground traffic.

A waiting reconnect goes immediately. An established link gets a single
`hub/ping`. After a second of silence, while the composer quietly indicates a
check, try one new TCP path to that same address. It must answer a ping within
3 s of connecting and beat the first incoming byte on the existing link.
Failure leaves the original watchdog and its cellular VPN grace intact.
On success the normal verified hello takes over. The phone never sends a
second copy of an uncertain operation. No periodic application ping, wake lock
or background alarm is added.

At actual foregrounding, the phone includes the selected transcript position in
`hub/client/visibility`. A complete replay from the hub ring saves a round trip
even when the socket stayed healthy. An incomplete replay falls back to the
existing subscribe/reset path. See [index forwarding](02-architecture.md#index-forwarding-and-background-windows-p619).

**What the phone can show.** Compare screen off, Doze, network, screen on,
probe, first byte, round trip and any retry/attach in [connection history](#connection-history-p702).
A [foreground service and battery exemption](https://developer.android.com/training/monitoring-device-state/doze-standby)
reduce Android restrictions. They do not pin the
[mobile radio](https://developer.android.com/develop/connectivity/network-ops/network-access-optimization)
in its active state. Android's [always-on VPN](https://developer.android.com/develop/connectivity/vpn#always-on)
can keep the VPN service running. Tailscale still manages peer connectivity,
including [relay fallback and path discovery](https://tailscale.com/docs/reference/derp-servers).
A relay observation or a fresh handshake alone cannot identify why a packet was delayed.

## Startup

A returning phone shows the selected hub's last saved list or the newest saved conversation
page while it connects. The private cache can contain text pasted into titles or messages.
**Updating…** marks the read-only view. Its saved conversation scrolls; a tap, press or long
press inside it does nothing (the chat pane consumes the press before anything in it sees it,
and lets a drag through). Selecting a saved conversation opens its local
page if available. The client fills missing pages in the background after attaching. The phone keeps the order of surviving groups and
threads as the live index arrives, then replaces changed sections together. If the hub is
unreachable, Retry and Hubs remain available over the saved view. If the address answers
as a different hub or refuses the hello, the app discards the saved view and shows the
connection outcome. It waits for the current inbox before replacing the saved Needs you
count. Shares received during refresh wait for a current destination picker. The app marks
the restored conversation seen once the current conversation is actually on screen.
Open section menus carry the revision of their offered actions. A discovery action names
the requested setting, and a changed section asks the user to reopen its menu. [Startup snapshot](02-architecture.md#startup-snapshot-p598)

## Several hubs (P405)

The phone can be attached to **several hubs at once**: the home PC and the work PC, say. Each
hub is a separate attach with its own controller, as if each had its own phone. Nothing about one
hub reaches another, and each hub still sees one ordinary client.

- **One controller per hub.** The app starts one `NativeController` per saved hub, each with
  its hub's address and its **own `dataDir`** (the device drafts of P393 live there). A second live
  controller on a `dataDir` already in use is refused; one that is still stopping there (Retry, a
  hub move) is waited for, up to 10 s, so its last drafts are written before the new one reads them. The platform hooks (pickers, clipboard,
  opening links) are shared, and each call blocks the controller that made it, so its answer
  returns to that controller.
- **Each hub's own choices.** Each controller asks its own hub for the stored choices
  (`hub/uiState/get`), such as the theme, and writes them back there. Two hubs can have two
  themes. A choice made before the stored ones arrive (right after connecting, or while
  reattaching) wins: it is kept over the stored value and written to the hub once they are in.
- **Which hub is which.** `hub/hello` names the hub: `hubId` (stable per hub install) and
  `hostName` (the PC's name) ([02](02-architecture.md#attaching-over-tailscale)). The shell view
  shows them as `hub.id`, `hub.name` and `hub.address` (the address the controller dials). The app
  remembers the identity and host name when a saved hub answers. Two saved
  addresses that answer with the same `hubId` are one hub. An older hub sends neither field, and
  the phone then knows that hub by its address. **A label the user gave the hub wins (P427):**
  it is the hub's name everywhere, and `hub.name` (else the host) is then shown beside it as the
  hub's own name; without a label, `hub.name` is the name.
- **On screen (P406).** One hub is shown at a time, with its own list, threads, Settings and
  theme; the others run hidden (`shell.visible` hidden: their hubs stream no open thread). A badge
  with the selected hub's initial is attached left of the HIRD mark, only when more than one hub
  is saved; a drop-down switches between hubs and shows each hub's name, address, connection and
  which one is selected. **Settings → Hubs…** adds, renames, removes and retries hubs (a long press on a row of the
  drop-down renames too). Every hub's requests
  raise notifications, tagged with the hub's name; opening one switches to its hub and opens the
  thread, and its Allow once / Deny go to that hub. A call stays with its hub when another is
  selected. Details in [07](07-ui.md#several-hubs-on-android).
- **When the hub moves (P412, P452).** A hub moved to another machine ([15](15-hub-transfer.md)) sends
  `hub/moved {hubId, address, hostName}` before it exits; the controller shows it as
  `shell.hub.movedTo`. The phone then changes that saved hub's address to the new one and keeps
  everything else: its key (the address it was first saved with), slot, label, data directory
  (device drafts) and left-off marks, so its notifications keep their ids and their routing. Another
  saved hub at the new address, or answering with the same `hubId`, is the same hub: it is merged
  in (its label is used when the moved one has none; its attach and data go) and the selection
  follows. The hub's controller is then started again on the new address and attaches once the new
  hub is up; a call on that hub ends with the old controller. A stale endpoint can also answer
  with its move record. If the address cannot be reached, the app checks other saved
  controllers' current hellos for its recorded `hubId`, or the recorded old address when that
  entry has no ID. It follows a verified match and shows *‹old› moved to ‹host›; switched*.
  Transfer itself is in **Settings → Advanced → Hub**, as on the PC.
- **Cost.** Each saved hub is an attach and a controller kept running (some MB of native memory
  and the radio waking for its frames) whether or not it is shown — the price of its
  notifications. Remove a hub you no longer use.

## Browser (Confirmed, P444)

Open **+ → Browser** in a thread. Android uses system WebView tabs in the shared side pane.
The hub routes agent browser tools to the capable attached client where the user last
interacted with that thread. A worker without input of its own follows its parent's host.
**Browser on phone** and **Browser on PC** show the current host and offer a switch.
Interaction on the other device moves the host back. Loopback previews travel through the hub on the target's existing
connection. Public pages use Android's network. See [Web preview](11-preview.md#android-p380-and-p444)
and [host selection](11-preview.md#host-selection-confirmed-p444).

### Browser on the target (P622, P625, P638, P680, P681)

In a thread’s **+** menu, **Browsers on ‹machine›** lists the paired profiles from the
shared controller. Choose a profile and enter an address, or choose **Pair a browser profile…**
to open **Settings → Browsers**. That page shows the extension and connection status,
a one-time code with Copy and the time left, Open for stopped profiles that can be launched,
Forget and each permitted thread with Revoke. **Use this device's browser instead** closes
the thread’s tabs on the machine. Choosing a profile gives the agent no permission. Its
request appears in **Needs you** and in the conversation with Allow and Deny. The composer
stays available while the request waits. Answering a copy in a parent conversation gives
the decision to the worker that asked.

Pressing **Go** or Enter finishes editing the target address. The field then follows the
page through redirects. The toolbar offers **Stop loading** while the page loads and
**Reload** once it finishes. Each tab follows its own profile’s connection. After a
cast ends, **Show again** starts a new one once that profile is connected.

While the user types a target address, the shared controller suggests addresses from that
profile (P737): its history when the paired extension offers it, else the addresses opened
through HIRD and its open tabs. The rows lie over the cast, so the page keeps its size, and
show the title above the address. A tap opens one. Leaving the field drops them. An older
`hirdd` gives none. See [Address suggestions](11-preview.md#address-suggestions-p737).

Only the visible target tab casts, on the desktop picture path (P748): the controller puts
one whole tile picture at a time in a second native slot beside the desktop's and wakes the
frame reader (`castTile`), which decodes it there; the cast pane composites it and
acknowledges it after drawing (`browser.targetTileDrawn`). A picture it cannot decode, or a
hub without the path, returns the cast to one JPEG at a time in a separate `castFrame` view,
decoded off the UI thread and acknowledged after drawing.
A page the browser on the target cannot draw at all, or an ended cast, shows a message over the
last picture; a covered or minimized window keeps casting (P732). The page gets the
pane's own pixels at scale 1, as a remote desktop does (owner, 2026-12-14): sharp, laid out as
wide as the pane has pixels, so the page's text is small. The viewport is still mobile. Each pointer event chooses
touch or mouse by tool type. Finger samples carry all remaining points, and scroll sends wheel
deltas. Android batches input once per display frame with the original event times, including
historical moves. The target replays the spacing. A band of the cast up to 200 dp tall (Android's limit per edge), around
the last touch and at first in the middle, is kept from the system's side-edge Back gesture, so
a drag that starts at the screen's edge reaches the page; the rest of the screen keeps the
gesture.

An editable page field opens the keyboard. **Keyboard** in the toolbar also opens it.
The keyboard covers the picture without moving or resizing the viewport. Composing text,
committed text and key events travel separately. See [Browser on the target](11-preview.md#browser-on-the-target).

### Open in … on a link (Proposed, P747)

A long press on a link in the transcript opens a menu: **Copy link**, then for an `http(s)`
link the controller's "Open in …" rows (`browser.linkOpen`, `{id, label}`), the same rows as
egui's ([07](07-ui.md)). A row is sent as `transcript.openLink {threadId, url, id}`; the
controller opens it in the thread's browser on its machine or in the phone's own browser, and
**Open in default browser** (`link.open.default`) is opened by the app itself. A tap still opens
the link as before.

## Importing from the phone (Confirmed, P445)

In Appearance, **Export theme…** beside each custom theme opens the Storage Access Framework
create-document picker with `application/json` and the suggested theme filename. The controller
writes the standalone theme definition already received from the hub over the existing attach.
Cancelling the picker leaves the library unchanged.

Themes, fonts and skill folders can be imported from the phone's own storage, as on the PC:
**Settings → Appearance → Import JSON…** and **Import font…**, and **Settings → Skills → Import
folder…**. Each opens Android's system picker (the Storage Access Framework): a document picker
for a theme or a font, a folder picker for a skill. The phone sends what was picked to the hub
over the attach it already has — no other connection (invariants 1 and 14) — and the hub
validates it with the desktop's rules and stores it exactly where an import on the PC goes, so
every client has it:

| Import | Sent as | The hub keeps it | Other clients |
| --- | --- | --- | --- |
| Theme | `hub/themes/import` with the file's text | in the `theme` window choice, selected | `hub/uiState/changed` |
| Font | the bytes in the draft blob store (`import/<opId>`), then `hub/fonts/import` | `<data>/fonts/<sha256>/font.<ext>` | `hub/fonts/changed`; a PC on another computer copies it (`hub/fonts/read`) |
| Skill folder | the bundle in `hub/catalog/skill/save` | the skill catalog (P370) | `hub/catalog/skillsChanged` |

Each import carries an operation id. A refusal shows the hub's words; an answer lost with the
connection says the import may or may not have been stored, and HIRD never sends it again by
itself (invariant 10). The phone draws only with its bundled fonts, so it never downloads a font
file: it lists the hub's fonts by family (the controller starts with `customFonts: false`), and
choosing one sets the shared font choice the PCs draw with. The picked skill folder is copied without `.git` and only up to the
catalog's limits, so a larger one is refused with the desktop's message. The details are in
[07 → Importing from the phone](07-ui.md#importing-from-the-phone).

**SSH key files are not taken from the phone.** HIRD never copies the user's own keys
(invariant 12). In an SSH sign-in on the phone, the key file is a path on the hub's computer,
where the hub reads it, and the field says so.

## Proposed additions (P627–P629)

- **Schedules (P627).** The thread list has the same **Threads | Schedules** tabs as the
  desktop sidebar. A schedule opens as the draft screen, and its hour uses the system time
  picker ([07](07-ui.md#schedules-tab)). **Built (slice 3).** **Threads | Schedules** sit as text
  tabs under the top bar (the chosen one bold, the other muted); in the Schedules tab the list
  is the schedules grouped by project (the clock mark, the title, the next run; the *when* on
  the second line), **+** starts a schedule, and a tap opens its draft screen: "Every
  ‹weekday› at ‹08:00› ‹zone›," above the new-thread sentence, the hour through the system
  time picker (`android.app.TimePickerDialog`, 12- or 24-hour as the phone is set), the days
  from a sheet of the three sets and the seven days, then the run mode, the title, **Run now**
  · **Pause** · **Delete** and **Runs**; **Save** is the composer's primary button. An agent's
  proposal is a card like the desktop's (the whole prompt; **Save schedule**, **Edit…**,
  **Dismiss**), and it leaves the composer free. The frames are `scheduleTabs`,
  `schedulesTab` and `schedules` in the sidebar frame and `schedule` in a draft's composer
  frame (`view_controller/schedules.rs`).
- **Project defaults (P628).** **Defaults…** in Settings → Projects opens as a modal dialog
  over Settings, as the icon actions do ([07](07-ui.md#projects)). *Built:* the dialog lists the
  tiers as radio rows with their lines, from the same descriptor as the egui plate; the row's
  status says *Starts in Auto*.
- **Target defaults (`target-default-tier`).** **Defaults…** on a target row in Settings →
  Targets opens a panel under its section with the five tiers as radio rows, from the same
  descriptor as the egui plate. Saving Full access carries the client's own confirmation
  (*Use Full access*); a submit whose choice differs from the one confirmed is refused. The row's
  line begins with *Starts in Full access* (or the tier chosen).
- **Tell me when it finishes (P629).** Built. In a thread's menu (the action sheet shows
  **Notify**, **Call me** and **Turn off** under it); the row shows a bell. Its notification
  or ring reaches a phone in the background at once ([07](07-ui.md#tell-me-when-it-finishes)).
  The notification ("‹title› finished", "Done · on ‹machine›") is on its own channel,
  *Threads that finished*; on the lock screen it reads only "A thread finished". A tap opens
  the thread. Nothing is shown for the thread on screen while the app is in front.
  Measured with `link_traffic.rs` (`a_phone_in_the_background`, 2026-12-12, the load above):
  with nothing watched the background link carries the same as before it (21.6 KB both ways
  on the wire in 127 s, against 21.9 KB on the base; most of it the roots' busy/idle patches
  of this rig, whose ten "workers" are roots); with `HIRD_LT_WATCH=3` (three workers watched,
  57 turn ends) 57 notices arrive, 1.8 KB on the wire (about 32 B each), and the wake-ups an
  hour stay as they were (598 against 593), since a notice rides the burst of the turn's end.

## Open points

- Delivering notifications in the background: Android's limits on foreground services must be
  checked on real phones.

### Stop actions

Android queues JNI commands on a single background writer (including dictation audio
and its final stop), in submission order. Stop dictation shows *Transcribing…* locally
and turn Stop shows *Stopping…* before the controller processes either command; the
controller echoes the local stop token so stale frames cannot re-enable the buttons.
The voice call changes to its ended phase locally and queues its end command without
waiting for the hub.

### Settled threads

Android shares the hub’s Settle / Unsettle flag, one global counted Settled disclosure
(without chevrons), and Archive all / Delete all confirmation flows. Settled and Archived
use ordinary thread rows with project and worktree context. Unseen settled threads
stay in the ordinary list until read. The hub setting
**Auto settle on PR merge** is shared with desktop. See [sidebar](07-ui.md#sidebar).

### Contextual rail

The agents pill also contains the plan revision (with the existing unread state) and compact
target resources. The shared Appearance setting chooses a maximum of 1–7 individual agent
shortcuts (default 3); smaller viewports condense them into the overflow. Related agents displays
the expanded target resource list in its footer, including every measured volume.

The compact rail identifies each platform by icon and shows CPU, memory and disk icons beside numeric percentages; disk shows I/O pressure (Windows busy-time estimate), with capacity separately in the detailed volume list.
Segmented meters remain in the expanded resource footer.
CPU pressure, Memory and Disk pressure readings are centered within their columns. A short chat folds hardware into the sheet and retains a small square
for warnings. The workers branch shows the total alive across the rail. The overflow harness
turns an arc while any hidden agent runs and keeps its unread ring and centered attention
mark. Its count shows the hidden agents alive (running, waiting or needing you) over all
hidden agents, including read completions, as **8**/30. With none alive only the muted
total remains. Touch and hold the branch or overflow for the controller's activity summary.
When a short viewport folds the entire group into the harness, every live agent counts
as hidden. Tapping it opens the first hidden agent.
The bounded resource footer uses the full width for one target. For WSL with a related
Windows host, tabs switch between readings. The project volume and a distinct Git worktree volume remain visible with right-aligned Project location and Worktree location labels. Extra volumes expand below these using text-only Show more / Show fewer volumes actions, without chevrons. Short sheets use Show / Hide target resources.
The footer respects the navigation inset and scrolls independently of the agent list.

### VoIP incoming and ongoing calls

HIRD's self-managed Telecom account uses the phone's normal call notification surface.
The dedicated incoming and ongoing call activity is independent of the conversation screen
and uses the selected call's hub palette. The user chooses Answer, Decline, a retry delay
(15/30/60 minutes), or “I'll call back later.” Answer is the only action that can start media,
with microphone permission and first-call consent; the foreground phone-call service keeps an
active call available from the notification after leaving the app. Android's notification and
full-screen permissions govern how the incoming call appears. Quiet hours, timezone and
agent-call policy are saved in the hub, not this phone. See [agent calls](plan/voice-call.md#agent-initiated-calls-to-android-owner-request).

The Android call service completes its foreground-service promotion before opening WebRTC
audio or refreshing the ongoing call notification. Notification updates are scoped to the
exact Telecom call ID; cancellation before promotion still completes the service handshake
without starting media. If the OS rejects CallStyle, use a conventional call notification
with the same controls. Incoming rings without full-screen permission also use conventional
Answer and Decline actions; a rejected notification must not crash the app.

Answer from Telecom or the notification enters the same call activity, including over
the lock screen. After the activity resumes with consent and microphone permission,
the phone accepts the Telecom connection, sends `shell.answerAgentCall` for that
invitation and starts the foreground service. This reserves setup time before ICE
gathering. A tap on the notification body only opens the screen. The call stays on
**Connecting…** until both ICE and the WebRTC event channel are ready. Only then
does Android send `shell.voiceCallReady` with `connected: true`.

Both directions send a fresh local `attemptId` on `shell.voiceCallStart` and use it
for readiness, pause and end commands. The
controller echoes it in `shell.voiceCall`, so the phone can ignore an earlier call’s
answer or failure while still showing an identical refusal of the new call. A
disconnect before media connects leaves an explanation visible. After minimizing,
a failure appears across the app. Tap it for details and **Open chat** to return
to the calling thread. A short loss of an active ICE path shows **Reconnecting…**
on the call screen, banner and notification. Recovery uses the same peer. After
20 seconds of loss or a definitive media failure the phone releases the peer and
asks the hub to pause the call. When the hub offers a resume marker, tap the
phone in that thread to resume. HIRD never redials automatically.

## Desktops (P698)

The third tab in the list opens [Desktops](18-desktop.md). The controller sends the
same target groups, reachable methods, certificate, sign-in state and remembered user name
as on egui. The password field lives only in the sign-in form and clears on submission.
One tile at a time crosses JNI in a direct buffer. The Android frame reader
decodes it off the UI thread. Drawing the changed rectangle triggers its acknowledgement.
Leaving the desktop or backgrounding the window releases input and hides the stream.

The desktop's sign-in options carry the Teams setting (P725, P728): **Off**,
**Observe Teams media offer** or **Use this device for Teams calls
(experimental)**, applied at the next connection. The projection gives
`teamsMode`, `teamsCallsAvailable` (the hub can grant calls, this build has the
engine, not Windows), `teamsHelp`, `teamsStatus`, `teamsLocalConsent`,
`teamsAudioActive`, `teamsMuted`, `teamsCamera`, `teamsGeneration` (a decimal
string) and, after an opening, `teamsTrace`. `desktop.teamsMode {id, mode}` and
`desktop.teamsConsent {granted}` work before a session opens; the consent is kept
on the phone, not on the hub. `desktop.teamsMute` and `desktop.teamsCamera` carry
`stream` and `generation`; with no call running they only explain why. See
[18](18-desktop.md#observe-teams-media-offer-p718p720-proposed).

Pointer mode starts with a virtual arrow. Move a finger to move the arrow, tap to click,
hold and drag to drag, tap with two fingers to right-click, drag two fingers to scroll
and pinch for local zoom. A mouse uses absolute coordinates. A desktop offering real
touch has a Touch mode switch. Keys opens the keyboard. Tap Ctrl, Alt or Win once for
the next key, twice to hold it and again to release it. Fn shows the extended key row.

On a portrait phone a docked thread uses the lower 40% initially. Drag the divider to
resize it. Float turns the thread into a draggable bubble and opens it as a bottom sheet.
On a short landscape phone the desktop starts in full screen. Its menu opens the keyboard,
the list or the thread panel, which docks or floats at the right. Expanded windows keep the
list beside the desktop outside full screen. The chat uses the existing thread screen.
The keyboard covers the picture and the view follows the cursor. The controller requests
a new remote size only for a change of desktop area or density that lasts 300 ms.

Teams media settings are in the desktop's sign-in options and connected menu. Choosing
**Use this device for Teams calls (experimental)** sets the desktop's mode. Turning on
**Allow this device to answer Teams' media offer** can request microphone permission and grants local
consent for this viewer. The active Teams bar is scoped to a call generation. Its camera starts off and only
**Turn camera on** can request camera permission. Permission results are bound to the
desktop stream, call generation and foreground viewer that requested them. Backgrounding
or switching hubs hides an active local Teams viewer. The desktop menu copies the
controller's sanitized Teams trace only when the user chooses to copy it.

The Android media adapter uses system MediaCodec for Baseline H.264 Annex B and
the pinned SlimCore Android audio and Camera2 provider. Capture additionally requires
call-local consent and transient audio focus, and loss of focus invalidates the device
lease. The current opening ends before device startup. The adapter's
`teams-media` instrumentation mode exercises the AVC path with a generated I420
image and checks that a host without a call grant refuses all device opens.

Checked against Windows 11 on the phone and tablet emulators in both orientations. The
server reported 1080 × 2090 on the portrait phone and 2268 × 1080 in landscape with the
cutout inset. The tablet reported 1600 × 2360 in portrait and 1880 × 1400 beside the list
in landscape. Windows drew a taskbar about 120 physical pixels tall on the phone and
96 on the tablet, consistent with scaling for the two screen densities. The virtual
pointer opened Start in all four layouts. A direct touch also opened Start on the tablet.

### Viewer-local video test

This developer build opens a synthetic scene in the real Compose desktop pane.
Its separate app ID and manifest have no launcher and no connection to a hub.
Use a test device with USB debugging, or `yaac-phone` on the Android emulator.
Set `ANDROID_HOME`, `ANDROID_NDK_HOME` and `ANDROID_SERIAL` to the SDK, NDK
and chosen adb device. Install the matching Rust Android target and cargo-ndk.
From the repository root run the following for an x86-64 emulator.
For a phone replace `x86_64` with `arm64-v8a` and use the aarch64-linux-android target.

```sh
export CARGO_BUILD_JOBS=2 CARGO_PROFILE_RELEASE_LTO=false
export CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 CARGO_PROFILE_RELEASE_OPT_LEVEL=2
cargo ndk -t x86_64 -P 29 -o android/app/build/media-jni build --release --locked -p hird-android --features media-scene
(cd android && ./gradlew --max-workers=2 -PmediaScene :app:assembleDebug)
adb -s "$ANDROID_SERIAL" install -r android/app/build/outputs/apk/debug/app-debug.apk
adb -s "$ANDROID_SERIAL" shell am start -S -n dev.hird.android.media/dev.hird.android.ui.MediaScene --ei seconds 60 --ei streams 4 --ez dock true
```

For the [emulator measurements](18-desktop.md#android-measurements-on-yaac-phone-rust-release-opt-level-2-lto-off-16-codegen-units-non-debuggable-apk),
the API 36 AVD used host graphics (NVIDIA RTX 2060), two cores and 2048 MiB RAM.
Gradle built the non-debuggable scene offline with `-x :app:lintVitalDebug` because
the lint plugin was absent from the local cache. This flag only applies to the
measurement build. For the small filter correctness tests run
`cargo test --locked -p hird-core --lib desktop_media::reduce::tests`.

The [scene gestures](design/android-screens.md#desktop-video-test-scenes-developer-build-only)
exercise both placements. Use `--ez script true` for two seconds of normal video,
two seconds of transposed frames in bursts of four, four seconds of silence
(“Paused” after two), two seconds of resumed video, then removal. Add
`--ez busy true` to keep changing the desktop. Two pre-encoded lossless 1280 × 720
pictures alternate through the adaptive decoder, the same JNI tile buffer and
`DesktopTile`, the view store and `DesktopView`. The worker waits for each real draw
acknowledgement. No RDP server or network timing is involved.

The benchmark passes `--ez diagnosticTelemetry true` for this isolated scene.
By default there is no media telemetry. Only elapsed times, sizes and counts are
reported, never pixels. Run on demand with the screen unlocked and the app in front.

```sh
python3 android/media-bench.py
python3 android/media-bench.py --case 720 30 1 0 --seconds 1800
adb -s "$ANDROID_SERIAL" uninstall dev.hird.android.media
```

Read the output on the host. The default matrix runs three seconds of warm-up
and ten seconds of measurement per case. The four case arguments are video
height, requested fps, stream count and busy desktop (0/1). A zero-stream
case is the baseline for that desktop. All durations are p50/p95/p99 in ms.

* `latency` measures Rust publication to display. The worker calibrates
  `Instant` against `System.nanoTime` before starting, using the midpoint
  of the shortest of eight calls. Match the draw inside the frame’s
  `DrawStart..SyncQueued` interval in `dumpsys gfxinfo … framestats`.
  Match its `GpuCompleted` timestamp exactly to the frame-ready fence in
  `dumpsys SurfaceFlinger --latency` and use that row’s actual present time.
  If absent, use a valid `DisplayPresentTime` from gfxinfo. A dash means
  no matching timestamp. The emulator result ends at guest composition.
  Screen scanout, source generation and decoding before publication are excluded.
* `match` counts matched draws over committed draws. `n` spans first to last
  committed sequence per slot. Gaps are `skipped`. `displayed` counts unique
  sequences with matched timestamps, and `unknown` counts committed sequences
  without a match. Compare with requested fps × streams × seconds to see
  source pacing shortfalls too. After timing, PixelCopy checks the last stable
  frame’s sequence and millisecond timestamp in every slot. A mismatch fails the run.
* `frameCommitCallback` ends when Android delivers the frame-commit callback, which
  can run late. `overlay` times placement and draw recording on the main thread.
  `main` covers the whole window’s DrawStart to SyncQueued interval.
  `desktop` is the rate of full pictures acknowledged after drawing.
* `CPU` is process CPU as a percentage of one core, including the synthetic
  generator and diagnostics. `PSS` gives median and maximum sampled proportional
  memory in MiB (`dumpsys meminfo --local`, every two seconds, once a minute
  for long runs). Subtract the matching zero-stream baseline. `GC` gives total
  and blocking collections. Compare the first and last five minutes of the
  soak as well as its memory series. Android versions and vendors vary in
  which display timestamps are accessible to adb. Record the refresh rate,
  display size, battery and thermal state when comparing phones.

The desktop’s own Canvas keeps the video under the cursor. A worker copies
each newest RGBA buffer to an Android bitmap and invalidates only on change.
It can box-filter by two or four if both dimensions divide evenly and the
previous mapped width fits that resolution. A zoom or resize changes the
hint for the next frame. Rendering and clipping always use current geometry.
A view holds at most one pending bitmap and one drawn bitmap per slot.
RenderThread and the garbage collector can retain older allocations.
