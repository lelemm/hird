# Decision log

The single place that says what is settled. Before changing a design choice, find it here.

- **Decided** — settled by the project owner. Change only by adding a new entry that supersedes it.
- **Confirmed** — a proposal the project owner has accepted.
- **Proposed** — the current recommendation; the docs are written as if it holds. Not yet confirmed.
- **Open** — needs an answer from the project owner.

## Layout

Each decision lives in its own file in `docs/decisions/`, named by its number (`D1.md`, `P752.md`, `Q1.md`, `O1.md`) or alias (`lazy-journals.md`, `open-thread-slow-disk.md`, etc.).

- **Decided (`D*.md`)** — settled by the project owner (dated entries from 2026-11-20 unless noted).
- **Proposed & Confirmed (`P*.md`, `<alias>.md`)** — how decisions are carried out, plus choices not yet confirmed. Confirmed entries keep their original IDs (including the 2026-11-30 confirmation of implemented P300–P443 proposals).
- **Resolved questions (`Q*.md`, `O*.md`)** — kept so earlier references still make sense.

## Target footprint follow-up (Proposed)

- Serialize full native-history scans, avoid repetitive Claude SDK reads, and permit
  Codex's full-history fallback only after an explicit method-not-found. Keep the
  native store authoritative and leave the existing durable journal overlay intact.
- Evaluate further native components independently before selecting a daemon
  architecture. Any newly shipped executable must be part of the same exact build
  as its daemon, with architecture-specific manifest size and SHA-256, verified
  installation through the existing target connection, compatible fallback and
  activation at the existing safe handover. No separate user install or forced
  restart of a busy target. This is a release requirement, not an implementation
  of a native bridge.

## Scaling decisions

**Confirmed (owner, 2026-12-03).**

- Keep one physical connection per bridge. Multiplex logical lanes on that connection.
- Negotiate new wire behavior as capabilities in `initialize`. Stage 0 changes no wire behavior.
- Before the acknowledgement of an event, request, operation or message that requires
  durability, wait for an fsync covering it. Writes to the same file may share an off-loop
  fsync.
- Coalesce background worker summaries at a few updates per second per thread. Deliver
  requests, failures and completions promptly. Show when information is still being fetched.
- Start the storage and diagnostic work on a separate branch from `main`, alongside the UX work.
- Build negotiated off-loop, per-frame compression for SSH and Tailscale. Keep user and control
  traffic uncompressed. *P616 proposes to supersede this bullet with one negotiated stream per
  connection and direction, keeping only secret-carrying messages uncompressed.*
- A new hub acknowledges verified durable positions. A new daemon continues using legacy
  acknowledgements for retention when paired with an old hub. Stage 0 preserves mixed-version
  behavior. Negotiate strict acknowledgement verification in stage 1.
- Qualify stage 0 at 300 workers on the owner's project and stage 1 at 1,000 workers per
  target. Run fleets of 3,000 workers across several targets.
- Before the owner's 300-worker run, verify that target startup refuses uncertain recovery,
  receipts require the complete record in a durably named file, and shutdown keeps exclusive
  ownership until the final write.
- Run the owner's 300-worker test after 0c. Before an existing format-1 mesh store migrates,
  verify available space and preserve a complete, durably published format-1 copy for recovery.
- **P551.** After restoring a target backup, run `hirdd restore --fence` before reconnecting
  the hub. The offline command takes the exclusive home claim and publishes a pending
  marker. A subsequent start changes journal epochs, and `hirdd load` shows whether the
  fence is pending or applied. Automatic detection of restores that preserve the inode
  identities is a later stage. **Confirmed (owner, 2026-12-03).**
- **P556.** When a provider can have dropped events upstream during a sustained storage
  outage, show “History may be incomplete since ‹time›” for the affected thread or provider
  subscriptions, and offer to reread the history the provider still holds. Keep turns
  running. Any questions or approvals the provider reissues still go through the normal
  request and journal barriers. **Confirmed (owner, 2026-12-03).**

**Proposed.** The hub checks for changed transcript cursors every five seconds and when a
window unsubscribes or detaches. The store worker verifies these cursors after an SQLite WAL
checkpoint. The daemon checkpoints cursors separately from journal head metadata every
30 seconds when dirty. Compaction can reclaim at least 1 MiB of acknowledged events in the same rewrite.
A durable mesh put advances its pair sequence. Relationship state is saved when a peer is
first added. See [journal and replay](../03-protocol.md#journal-and-replay) and
[mesh ordering](../10-agent-mesh.md#exactly-once-in-order).

**Proposed.** Refuse to serve or certify a target when recovery cannot read its authoritative
files. Report the path through the connection bridge and target diagnostics. Discard only an
unterminated final log record when recovering an interrupted append.
The pending-work ledgers retain their verified records and fence actions that depend on
unreadable entries. Withhold a legacy downgrade certificate until the ledgers are merged.

- **[P557](P557.md)** — Persist a private Codex input origin before starting a user turn. Bind the generated client input identity to the verifi…

- **[P558](P558.md)** — Keep a bounded provider ingress log separate from session journals. A durable coverage marker precedes subscription or C…

- **[P559](P559.md)** — Publish each verified format-1 rollback copy in its own directory under `mesh-format1-backup/`. Record each input's byte…

- **[P560](P560.md)** — Publish format-2 mesh transactions as complete records in numbered segments. Snapshot from a committed cut, rotate the a…

- **[P561](P561.md)** — Submit runtime snapshots to the ordered persistence service. The turn opening waits for the snapshot's file and name bar…

- **[P562](P562.md)** — Prepare format-1 rollback offline against a separate preserved copy of the stopped format-2 home. Carry forward terminal…

- **[P563](P563.md)** — Publish authoritative thread records with the ordered persistence service. Keep the last published snapshot for external…

- **[P564](P564.md)** — Bound the wait for provider disposal during shutdown to five seconds. On failure or timeout, fence both the registry and…

**Proposed.** Use the kernel's local address reservation to hold one writer claim per target
state directory. Hold it across transport shutdown and keep the numeric PID for older builds.
Report a busy writer through the connection bridge's standard error. Hubs that recognize
the refused startup wait for an explicit reconnect. Release 1083 retains its existing backoff
for an ordinary bridge close.
When the owner reports a first-upgrade seal, wait on its claim with bounded, work-based
timing and report progress on standard error. The 35-second cap leaves time for initialize
on release 1083.

**Proposed.** Keep bounded daemon load measurements in the server's existing diagnostics
and a replaceable local dump. Update the dump at ten-second intervals and log sustained
diagnostic windows with a maximum loop delay over 100 ms. Retain timings, counts and byte
sizes. See [load diagnostics](../02-architecture.md#load-diagnostics).

**Proposed.** The hub writes its load measurements to a local file on a background worker.
`hird hub --load` collects that report and uses the existing diagnostics method for connected
targets. This keeps the attach and target messages unchanged.

**Proposed.** Use existing operation and confirmation identifiers to measure Stop and approval
phases on each process's local clock. Report bounded timing summaries for the window, hub,
and target along with SQLite commit and rewrite measurements. The diagnostics keep no payloads.

**Proposed.** Give each authoritative file one ordered writer in the daemon persistence
service. Entries selected together share that file's asynchronous sync. New append names and
authoritative replacements cross a directory barrier where supported. An uncertain failure
fences that path until recovery. Bound outstanding writes and leave room in the I/O pool for
unrelated work.

**Proposed.** Defer optional operation-log pruning when it cannot fit or publish safely.
Keep deduplicating ids in an unpruned log. If its replacement reached rename, the service
holds the new name's next operation behind its publication barrier.

**Proposed.** Publish snapshot-based effects before recording their successful operation
outcomes. Use ordered streamed replacements for growing project snapshots. A failed barrier
after rename leaves an uncertain outcome. A verified HIRD journaled turn may restore missing
Codex ownership only when its bound store and the backend's live turn identity both match.
Verify the binding before querying a recovered turn. Keep turns unclassified and approvals
pending while ownership or store identity is uncertain. Scope persisted ownership to its
verified store and deduplicate restart subscriptions on each connection.
Treat an absent recovery file and an uncertain read separately. For Claude child pruning,
confirm exit or PID reuse before rewriting the ledger. Keep the turn and child record when
process inspection fails. Report the uncertainty and retry the inspection with bounded
backoff. Keep derived index and status caches eligible for rebuilding.

**Proposed.** Keep admitted work attached to a daemon's writer claim even after its transport
disconnects. At shutdown, drain it and keep receiving provider events through detachment.
Leave new approvals pending while stopping. Seal the stores after their sources quiesce.
Apply the same admission and publication fence when initialization fails. Disposable
background work may finish later and its closed persistence owner refuses its writes.
Bind the upload store to the same owner. Invalidate parked Claude history polls at disposal
and check again before expanding tool images into local files.

**Proposed.** Open a verified clean journal's append descriptor when first needed. Reuse its
prior clean checkpoint while its replay inodes, name publication, position and leases remain
unchanged and both the root seal version and journal inode identities match. Seal inherited
legacy or copied data during stop with two asynchronous workers. Report progress in
`hirdd load` and publish clean under the writer claim after the barriers. Guard delayed
journal maintenance at publication and drain admitted cursor work before releasing the claim.
Preserve startup validation and turn reconciliation.

**Proposed.** A journal can allocate a durable entry before its per-file barrier completes.
Its committed position and listeners advance in sequence after the barrier. Replay maintenance
must leave the active inode in place while the barrier is pending.
Keep request bodies in the recovery snapshot so a surviving request can be journaled before
it is shown after restart. Publish captured output bytes and their file names before the
journal advertises a spool reference. Keep references needed by item/read when trimming.
Revalidate reused uploads when their file identities change.
Fence captured provider calls with the same generation primitive as storage. An automatic
answer that never reached the adapter returns to the pending request state during shutdown.
Serialize mesh permission decisions per root. A prepared request snapshot carries the data
for recovery, and the journal resolution authorizes applying its root update once.
Keep complete tool-output revisions until the published journal and its trim checkpoint no
longer reference them and no publication or reader can still use them.
Retire the previous streaming writer only after a replacement body's journal event is durable.
Pick up the next delta from that committed body, including from a legacy unversioned spool.
Use separate allowances under one persistence owner for incoming work and scheduled writes.
Pause pull-based providers before the input allowance fills. Detach and resubscribe Codex if
the daemon cannot admit a received frame. Reserve part of read-ahead for terminal observations
that the native subscription may never reissue. Release native turn or request identities on
the journal's confirmation and drain accepted observations during provider detachment.
If an item is refused during history recovery, keep the turn's ending pending for the next
verified history read. Use bounded error previews for oversized native endings and keep their
identities available for recovery even if the terminal queue has no room.
An admitted provider event transfers its reservation
to the journal or stays accounted in the provider lane while waiting for writable capacity.
Streamed snapshots allocate their fixed-size buffers only on active persistence workers,
allowing a snapshot and its dependent journal event to make progress when both queues are full.
A full writer queue keeps coalesced deltas accounted and their timer stays live.
Reserve both sender transcript events before committing a mesh send. A capacity refusal
leaves the mailbox unchanged. The durable message id and receipt survive a follow-up
failure and provide the data for reconstructing the sender's transcript item.

**Proposed.** Include local window pump and frame aggregates in the existing Troubleshoot
report.

**Proposed.** After an unclean restart, fence old journal epochs and retain the existing
prefix until potentially missing acknowledgement leases expire. Sync locally appended and
recovered journal data before sealing the cursor and writing the clean marker. Export an
active recovery lease in the legacy cursor format. Before returning to an older daemon,
verify the current marker using `hirdd load`. The clean stop checkpoints recovered mesh
pair sequences. Track journal durability separately for the primary and fallback files, and
record recovered gaps as a replay bound. Withhold legacy downgrade verification while such a
gap remains ahead of the physical trim boundary.

## Open

Nothing currently needs an answer from the project owner before work can continue.

A Windows-hosted hub could measure a WSL backing volume from its own local
context in a future cut. P552 applies to the current guest-only measurement.

Two choices are deliberately left to measurement rather than opinion:

- **Which private runtime** — Node.js or Bun — by spike S3 (size, memory, musl support, SDK
  compatibility).
- **Which egui backend** — `glow` or `wgpu` — by spike S1.

Choices made without the owner while work continued are listed in
[pending.md](../pending.md), each with the option taken, for review.

## Design review

The first draft was reviewed by Codex on 2026-11-20; the full text is in
[research/codex-review-2026-11-20.md](../research/codex-review-2026-11-20.md). Its factual claims
were re-tested before use.

**Adopted** into the docs: the Codex conversation key (P11); store identity and immutable
bindings (P10); request states and "resolved elsewhere" (P5); turn ids on interrupt and steer;
journal epochs, gap-free reset, and atomic client commit (P1); operation ids and
`outcome_unknown` (P7); one serving daemon and hand-over (P2); control-before-bulk scheduling
(P6); stage-0 hardening (P3); effective capabilities with an explicit unknown (P12); the
upload-store redesign (P18); fork by source/destination pair with a preview (P15); opaque
target paths (P20); durable drafts (P17); bounded rendering of giant items and a worker pool;
the diagnostics method; accessibility and input-method handling; extra spikes S7 and S8.

**Corrected** because the draft was wrong: the Codex control socket speaks WebSocket, not JSON
lines; `sessionId` is not a conversation id; the daemon can be newer than the CLI; the Codex SDK
only learns a thread's id after its first turn starts.

**Not adopted:** requiring Node.js on targets (superseded by D17); starting a private Codex
app-server instead of the shared daemon (superseded by D20); replacing an older daemon with
an exact-match protocol check (superseded by D32).

### Preview F4 — running indicator in the Related agents pill

**Proposed form (2026-12-03).** A running worker has a turning arc on its provider icon's
unseen-outline radius. The arc uses the unseen ink when both conditions apply. Hidden running
workers are counted in the overflow item's activity line. The owner confirmed the need for an
indicator on the icon.

### Egui dialog and disclosure review (2026-12-03)

- **Confirmed — pause notice.** When the input bound skips stale input, the window shows and
  announces **Some input was skipped during the pause** once without changing focus.
- **Confirmed — dialog exit on a double-click.** The first click acts. The next press within
  the toolkit's double-click interval and the former dialog rectangle is swallowed. This
  applies to every dialog closed by the pointer.
- **Confirmed — explicit actions and colour.** The danger fill is reserved for irreversible
  actions. Explicit actions open on Cancel and require a pointer click or Space on the action.
  Replace shortcut, Clear cache, Reclaim, Transfer and the remote-PC update keep the regular
  primary fill. The integrator inbox uses the shared dialog host with Dismiss and Later.
- **Confirmed — discovered projects.** Temporary folders appear under **Discovered projects**.
  Opening a discovered session reveals it temporarily. The counted eye was removed at the
  owner’s request (2026-12-09); the section menu retains the counted show/hide action.
  Pinning it or moving it to a project gives it lasting placement.
- **Proposed — dialog ownership.** The visible dialog owns keys and assistive actions. Its
  menu or calendar takes focus while open and returns it to its trigger. Closing the dialog
  restores focus to its opener. The dialog exposes its title, content and unavailable reasons.
  Actions wrap and keep Cancel, Close, Dismiss and Later within reach.
- **Proposed — ordered input.** Activation uses the opening painted in the last frame
  returned for display. The first activation finishes the dialog, and later input addressed
  to a closed opening expires. A press and release must reach the same control. Edits and
  clipboard replies keep their original destination. The queue settles layout after ownership
  changes and bounds catch-up as specified in [Input order](../07-ui.md#input-order).
- **Proposed — discovery state.** Save both disclosures per hub view, keep protected sessions
  visible, and use the project menu or Commander to reveal indexed sessions. **Show older**
  uses a separate page and cursor. Exact lookup can surface its result until that lookup ends.
- **Proposed — older-session filter (owner request, 2026-12-09).** Hide older-session controls,
  statuses and results in group sections by default; a global Show older checkbox in the
  grouping/filter menu reveals them. Keep explicit folder-scoped paging and search unchanged.
- **Proposed — floating controls.** The agents pill hands focus to the card with Enter or
  Down and restores it on Esc. Menus take focus from their trigger while open and return it
  on Esc.
