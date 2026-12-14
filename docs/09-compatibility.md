# 09 — Protocol compatibility

A newer HIRD must keep working with an older `hirdd` that is still busy, and an older HIRD must
keep working with a `hirdd` that another computer has already upgraded. This doc is the design
for that. It is deliberately strict, because compatibility code is the kind that rots first.

**Decided:**

- The UI never forces out an older daemon. It keeps working against it, shows a warning that
  the target is on an older version and will be updated once idle, and offers a button to take
  over immediately.
- Compatibility must not become a copy of the protocol per version, and must not become
  `if version == …` scattered through the code.
- The mechanism is object-oriented: one **dialect** object per protocol version, with **the
  newest version as the base** and each older version overriding only the steps that differed.
- The window is the **last 3 protocol versions**.

## The three rules

1. **Most changes need no version at all.** The protocol is additive by default: unknown fields
   are ignored, unknown enum values are kept and rendered generically, and new abilities are
   announced as capabilities. Adding a field, a method, an event, an item kind, or a capability
   does **not** bump the protocol version.
2. **The newer side adapts.** Whichever peer knows more versions speaks the older peer's
   version. An old build is never expected to understand the future.
3. **A version number is visible in exactly one place.** The handshake picks a dialect. Above
   the dialect layer nothing can read the negotiated version — the code there asks for
   capabilities, as it does for everything else.

The protocol version is bumped only for a change an older peer would *misread*: a removed or
renamed field, a changed meaning, a new required field, a flow that works differently.

## Negotiation

Still once per connection, in the handshake, and never on packets.

```jsonc
// UI → hirdd
{ "id": 1, "method": "initialize",
  "params": { "protocol": { "min": 5, "max": 8 }, "client": { "name": "hird", "version": "0.9.0" } } }

// hirdd → UI
{ "id": 1,
  "result": { "protocol": { "min": 3, "max": 6, "agreed": 6 }, "schemaHash": "9f2c41d0",
              "daemon": { "build": "0.7.2+a1b2c3", "stateFormat": 4 }, "target": { … } } }
```

- **Agreed version** = the lower of the two `max` values, provided it is not below either `min`.
  Here: 6. The UI then selects its dialect for 6; the daemon speaks 6 natively.
- If the ranges do not overlap, the answer is `protocol_unsupported`, naming both ranges. The
  UI says which side is too old and what to do about it.
- `schemaHash` is the hash of the **frozen baseline** of the agreed version — the snapshot
  taken when that version was introduced, which never changes afterwards. It is a diagnostic:
  a mismatch means one side has a wrong idea of what that version is. It is deliberately not a
  hash of each build's whole current schema, because two builds that speak the same version
  may legitimately differ by an optional field one of them added later.

`indexPatches` (P619) is an optional negotiated feature: the host offers it in
`clientFeatures`, and only then does `hirdd` send `thread/patched` and hold volatile index
changes. The host turns a patch back into the `thread/updated` it stands for before the
dialect decodes it, so dialect steps never see a patch. An older `hirdd` ignores the offer and
sends whole summaries; an older host never offers it.

`threadFamilyRetention` is an optional negotiated feature for family Archive and
Restore. A new hub never sends family methods to a daemon that omitted it. Its
review names an unverified participant and keeps that family unchanged. A newer
hub still routes legacy single-thread Archive, Restore or Delete after checking
its current index. A pending request, a running or waiting thread, a known
worker or uncertain state blocks the route. An older daemon cannot protect
against new work arriving after that check. An older hub can send the legacy
methods to a newer daemon, which applies the daemon-side work guards and
verifies the scope before making a native retention call. No build or provider kind
substitutes for either verification. Hub and window support for the review is
advertised separately on `hub/hello`.

`requestDismiss` is negotiated in `initialize`. The target only includes the
per-item dismissal availability for peers that opt in. The hub does not route
`request/dismiss` to a target that did not advertise it. Earlier windows
ignore the optional availability and can show the new terminal state
generically. The request ledger stores a settled dismissal as legacy
`expired` plus an explicit dismissal marker, so an older rollback reader
will not treat the question or its discarded answer as pending. Rollback
refuses an outstanding dismissal Stop intent.

### The frozen core

A small part of the protocol can never change, because it is what makes negotiation and upgrade
possible between *any* two builds. It is version 1 forever:

- the [frame format](03-protocol.md#framing) and the JSON-RPC message shapes;
- `initialize` and its `protocol` range, and the `protocol_unsupported` error;
- the error object (`code`, `message`, `data`);
- `daemon/status` — build, protocol range, state format, and what it is busy with;
- `daemon/handover` — ask the daemon to step aside, when idle or now.

`daemon/status` and `daemon/handover` are valid even after a failed negotiation. That is what
lets a UI that cannot speak an ancient daemon's protocol still upgrade it. `daemon/handover` is
idempotent, and defined down to what the daemon answers before it closes the connection.

The frozen core is pinned by a **byte-level fixture**: a recorded exchange of bootstrap line,
frames, `initialize`, a failed negotiation, and the two calls permitted after it. Every build,
forever, must reproduce it exactly.

Optional initialize fields can negotiate extensions after that response. For example,
[`messageChunks`](03-protocol.md#oversized-json-messages) uses ordinary data frames for
oversized JSON only when both peers opt in. A peer that omits the field still receives the
original one-frame messages.

[`compression`](03-protocol.md#compressed-frames) is negotiated the same way, in both
`initialize` and `hub/hello`: the client lists what it speaks, the server answers with one, and
`0x03` frames flow only after that agreement (on the attach link, after the hub's plain
`hub/compression` notice, so the hello answer itself may be compressed — only for a client that
offered). A peer of either side that omits the field keeps plain frames; the frame format and
the frozen exchanges are unchanged for it. Algorithms are names (`zstd-d1`, `zstd`,
`deflate`); a new dictionary or setting that an older peer could not read is a new name.

**The attach protocol's frozen core.** The window and the hub are the same build, so the attach
protocol has no dialects. A client of another build still needs a few messages that every hub
understands, forever. These are frozen in the same way as the daemon's core: the names, the
fields listed, and the meaning never change, and fields are only added.

- `hub/hello { build }`, answered with `{ build, … }` or refused with `window_outdated`, which
  names the hub's build in its text;
- `hub/shutdown`, which a hub of an older build accepts from a newer window on its own computer;
- `hub/update/request { build, opId }` → `{ build, size }`, and the hub → client notification
  `hub/update/progress { opId, build, phase, done, total, message? }`. A hub accepts these
  after any `hello`, whatever the client's build, so a phone newer than the PC can bring the PC
  up to its build. The rules are fixed: only from a client admitted over Tailscale, only for a
  published release build newer than the hub's, and one attempt per request. The error codes
  are `update_not_allowed`, `update_not_newer`, `update_unsupported`, `update_unavailable` and
  `update_in_progress`. Unknown `phase` values are shown as they are. The details are in
  [install](install.md#updating-from-the-phone).

Everything else a mismatched client sends is refused with `hub_outdated` or `window_outdated`.
The types live in `hird_protocol::attach` beside `HelloParams`. `crates/hird-hub/tests/host_update.rs`
pins this behaviour.

Within an accepted attach, the hub advertises `desktopTimeZone: true` in `hub/hello` (P734).
A viewer sends optional `timeZone` in `hub/desktop/open` only after that advertisement.
Older viewers omit the field and get the legacy RDP time zone data. The attach build gate
still applies.

The [stage-0 bootstrap line](02-architecture.md#stage-0) is frozen in the same spirit: it is a
list of `key=value` tokens, new keys may be added, and unknown keys are ignored.

## Dialects

A **dialect** is the object that translates between the wire, at one protocol version, and the
version-free model the rest of the program uses.

```
            ┌──────────────── everything else ────────────────┐
            │  app state · UI · cache · providers · journal   │   knows no version numbers
            └──────────────────────┬──────────────────────────┘
                                   │  domain commands and events
                        ┌──────────▼──────────┐
                        │       Dialect       │   chosen once, at the handshake
                        └──────────┬──────────┘
                                   │  wire messages at the agreed version
                             framing · stream
```

A dialect does four things:

- **encode** a domain command into one or more wire requests;
- **decode** wire responses and notifications into domain results and events;
- run the few **flows** that span several messages (start a thread, open a thread);
- report which wire-level **features** this version has. Missing ones are folded into the
  thread's effective capabilities, so the UI greys a control out for the usual reason — a
  capability is absent — without ever knowing a version was involved.

### Newest is the base

The current protocol is **one complete dialect**, readable top to bottom. Each older version is
a small dialect that inherits from the next-newer one and overrides only what was different
back then.

```ts
// daemon/src/protocol/dialect.ts — the CURRENT protocol (v8). The whole of it lives here.
class Dialect {
  startThread(cmd: StartThread): Promise<Started> {
    const request = this.buildStart(cmd);        // small named steps …
    return this.sendStart(request);              // … are the override points
  }
  protected buildStart(cmd: StartThread): StartRequest { /* … */ }
  protected sendStart(req: StartRequest): Promise<Started> { /* v8: one combined call */ }
  decodeSummary(wire: unknown): ThreadSummary { /* … */ }
}

// daemon/src/protocol/v7.ts — only what v7 did differently from v8
class DialectV7 extends Dialect {
  protected override sendStart(req: StartRequest) { /* create the thread, then the first turn */ }
}

// daemon/src/protocol/v6.ts — only what v6 did differently from v7
class DialectV6 extends DialectV7 {
  override decodeSummary(wire: unknown) { /* the field had its old name */ }
}
```

`DialectV6` behaves like v8, minus the v8 change (inherited from `DialectV7`), minus the v7
change (its own override). Nothing is copied.

Why this direction, rather than "version 1 is the base and each version extends it":

| | Newest is the base | Oldest is the base |
| --- | --- | --- |
| "What does the protocol do today?" | Read one class. | Walk the whole chain. |
| Retiring an old version | Delete its file. Nothing else changes. | Fold it into its successor — a squash. |
| Where the hot path lives | In the base class. | In the most-derived class. |
| Where new work happens | In the base class. Old dialects are frozen and only ever shrink in number. | A new class per version, forever. |

### In Rust

Rust has no class inheritance, and it does not need it here. A dialect is a **table of
functions**, and struct-update syntax is exactly "inherit everything, override these":

```rust
// hird-protocol/src/dialect/mod.rs
pub struct Dialect {
    pub build_start:    fn(&StartThread) -> StartRequest,
    pub send_start:     fn(&Session, StartRequest) -> BoxFuture<'_, Result<Started>>,
    pub decode_summary: fn(&RawValue) -> Result<ThreadSummary>,
    pub features:       fn() -> FeatureSet,
    // … one entry per overridable step
}

pub const CURRENT: Dialect = Dialect {                       // v8, complete
    build_start: current::build_start,
    send_start: current::send_start,
    decode_summary: current::decode_summary,
    features: current::features,
};
pub const V7: Dialect = Dialect { send_start: v7::send_start, ..CURRENT };
pub const V6: Dialect = Dialect { decode_summary: v6::decode_summary, ..V7 };

/// The only function in the program that looks at a protocol version number.
pub fn select(agreed: u16) -> Option<&'static Dialect> { /* 8 → CURRENT, 7 → V7, 6 → V6, 5 → V5 */ }
```

The flows (`start_thread`, `open_thread`, …) are ordinary functions that take a `&Dialect` and
call its steps. Two rules keep the table honest as versions accumulate:

- **A step takes domain values in and produces wire values out** (or the reverse). Its
  signature never mentions a current wire *struct*, because an old dialect must be able to
  produce a shape the current types no longer have. The wire side of a step is a raw JSON
  value.
- **A step that calls other steps is given the selected `&Dialect`** and calls through it, so
  an older dialect's overrides are honoured all the way down.

The cost is one indirect call per step.

Both sides carry a chain, because both kinds of skew happen:

| Situation | Who adapts | Chain used |
| --- | --- | --- |
| New UI, older daemon still running | The UI | Rust, client role |
| Old UI, daemon already upgraded by another computer | The daemon, for that one connection | TypeScript, server role |

## Making an incompatible change

This is the procedure. Each step is small on purpose.

**0. Check that a bump is needed.** Can the change be additive — a new optional field, a new
method, a new capability? Then do that, and stop here. Most changes stop here.

**1. Bump the version.** Raise `PROTOCOL_VERSION` from *n* to *n+1* and freeze a baseline for
the new version, `protocol/schema/v<n+1>.json`. The baseline of *n* already exists — it was
written when *n* was introduced, and it never changes afterwards. Baselines are generated and
never edited: they are test data, not a second copy of the protocol.

**2. Split, do not rewrite.** If the behaviour that must change sits in the middle of a larger
method, extract exactly that part into its own named step. This is a pure refactoring — no
behaviour changes, all tests pass unchanged — and it is committed on its own.

```ts
// before                                   // after step 2 — same behaviour
openThread(id) {                            openThread(id) {
  const sub = await this.subscribe(id);       const sub = await this.subscribe(id);
  const page = await this.send('thread/read', const page = await this.readFirstPage(id, sub);
                 { id, limit: 50 });          return this.assemble(sub, page);
  return this.assemble(sub, page);          }
}                                           protected readFirstPage(id, sub) {
                                              return this.send('thread/read', { id, limit: 50 });
                                            }
```

**3. Move the old behaviour into the outgoing version's dialect.** Create `DialectV<n>`,
extending the current dialect, overriding only that step with the body it has *right now* —
moved, not retyped. Re-parent the previous old dialect onto the new one (a one-line change).

```ts
class DialectV7 extends Dialect {
  protected override readFirstPage(id, sub) {
    return this.send('thread/read', { id, limit: 50 });            // what v7 did
  }
}
class DialectV6 extends DialectV7 { /* unchanged; was `extends Dialect` */ }
```

**4. Change the step in the current dialect** to the new behaviour.

```ts
protected readFirstPage(id, sub) {
  return this.send('thread/read', { id, atSeq: sub.headSeq, maxBytes: 262144 });   // v8
}
```

**5. Do the mirror change on the other side.** A wire change has a client half (Rust) and a
server half (TypeScript). Each gets the same four steps in its own chain.

**6. Record a fixture.** Add a recorded conversation at version *n* to the compatibility suite
(below). Run it.

**7. Retire what fell out of the window.** If there are now more than three older dialects,
delete the oldest: its dialect file, its schema snapshot, its fixtures. Nothing else references
them.

If the wire shape of a message changed, the old dialect needs the old shape as a type. It
defines **only that message**, next to the override that uses it. Every other message keeps
using the current types.

## What is not allowed

These are the ways compatibility layers go bad. Each is enforced by review, and where possible
by the build.

| Not allowed | Instead |
| --- | --- |
| Reading the negotiated version outside the dialect module. (It is private to that module; the rest of the program cannot name it.) | Ask the dialect for a step, or check a capability. |
| `if (version >= 7) … else …` inside any method, including inside a dialect. | Split the method; override the step. |
| An old dialect that overrides a whole large method to change one line of it. | Split first (step 2), then override the small step. |
| Copying the set of message types into a `v7/` folder. | Old dialects declare only the shapes that actually differed. |
| An old dialect calling into another old dialect by name. | Rely on inheritance order only. |
| Fixing a bug by editing an old dialect's behaviour. | Old dialects reproduce history. Fix the current dialect; an old peer keeps its old bug. |
| A bump to get a feature out. | Capabilities announce features. Bumps are for incompatibility. |

## Tests

Compatibility that is not tested is a rumour.

- **Schema snapshots.** `protocol/schema/v<n>.json` for every supported version. CI diffs the
  current schema against the latest snapshot and fails if it changed incompatibly without a
  version bump.
- **Fixtures.** For each supported version, recorded wire conversations covering every flow.
  Each side's dialect for that version is replayed against them and must produce the same
  domain commands and events as when they were recorded.
- **Real old builds, both ways.** CI keeps the released `hirdd` bundle **and** the released
  hub of each supported protocol version. It runs the current hub against each old daemon, and
  each old hub against the current daemon, end to end on the fake provider — including a
  failed negotiation, a duplicated relay, and a hand-over that lands in the middle of an
  acknowledgement. A recording cannot stand in for an old peer here: it would not reproduce
  that peer's parser, scheduling, or reconnect behaviour.
- **The window.** A test asserts exactly four dialects exist (current plus three), so retiring
  is not forgotten.
- **The ban.** A check fails the build if the negotiated version is referenced outside the
  dialect module.

## Upgrading a daemon without interrupting it

There is at most one serving `hirdd` per user on a target
([architecture](02-architecture.md#one-serving-daemon-per-user)), and daemons only ever move
forward.

**A newer UI meets an older daemon that is running:**

1. Stage 0 reports the build that is serving. The UI installs its own newer build alongside —
   uploaded, verified, **not started** — and attaches to the daemon that is running.
2. The handshake agrees on the older version. The UI selects that dialect and works normally.
3. The target shows a warning: *"This target is running an older HIRD daemon (0.7). It will be
   updated when it is idle."* with a button, **Update now**.
4. The UI calls `daemon/handover { when: "idle" }`. Once the daemon has no running turn, live
   shell command, or pending request still requiring this daemon, it exits — attached clients
   do not hold it back. Durable orphaned requests remain pending for the successor. The
   connection drops, the UI reconnects, stage 0 finds nothing serving and starts the newest installed
   build, which migrates the on-disk state. The warning disappears. A successor waits
   up to 35 seconds for a known previous writer to release its state, reporting this
   wait to the bridge so that single connection attempt can remain open for up to 39 seconds,
   including the successor’s startup. It does not hold the legacy
   startup lock during the extended wait. If the writer does not release its state
   within the bound, startup refuses, the hub reports the stuck handover, and the
   user can select **Retry** in Settings → Targets. The daemon log records the
   elapsed time of each completed shutdown phase, including session quiescence,
   journal closure and state publication.
5. **Update now** is `daemon/handover { when: "now" }`. Running turns are interrupted, and
   marked as interrupted by an update — never silently — then the same hand-over happens.

Features the older protocol lacks are simply absent until the hand-over: their capabilities are
missing, so their controls are disabled, with the reason shown.

**An older UI meets a newer daemon** (another computer upgraded it): the older UI attaches to
the serving daemon, which selects an older dialect for that one connection. The daemon is never
downgraded: when nothing is serving, stage 0 starts the **newest** installed build, whatever
the connecting UI asked for.

**Outside the window:**

| Situation | What the user sees |
| --- | --- |
| The daemon is older than anything this UI can speak | "The daemon on this target is too old for this HIRD." Wait for it to go idle, or **Update now**. Both work, because `daemon/handover` is in the frozen core. |
| The UI is older than anything the daemon can speak | "This HIRD is too old for the daemon on this target. Update HIRD." Nothing on the target is changed. |

### On-disk state

The daemon's **state format** is separate from the protocol version. A newer daemon
migrates older state when it takes over. An older daemon refuses a home whose format it
cannot read.

### Restoring format 1

Moving to format 2 requires a complete format-1 copy under the target's exclusive home
claim. The daemon checks free space before copying, verifies each file's byte count
and SHA-256, and publishes the copy and its manifest durably. The original format-1
files stay in place. The newer marker is published after the format-2 snapshot and
active segment are durable. If the copy or migration fails, startup reports the
reason and leaves the original format-1 files intact.

**Rollback discards the live mailbox entries, relationships and budget changes made after
migration.** It keeps delivery dispositions for older messages, deduplication records for
incoming relays, the source links needed to apply new receipts, terminal receipts owed
to the hub, and pair sequence watermarks.
Thread journals are retained. The new-message count in `hirdd load`
counts puts. It omits changes to older deliveries, receipts, policy, tickets and budgets.

1. Disconnect the hub from the target and stop the format-2 daemon cleanly. Run its
   `hirdd load` and confirm `daemon stop seal: verified`.
2. Preserve and sync a separate complete copy of the stopped format-2 home. Keep this
   copy if you re-upgrade after rollback. A new migration can replace the old
   format-2 working transaction files.
3. Run the current format-2 build's
   `hirdd restore --format-1 --preserved-home <copy>` against the original home.
   It verifies the rollback manifest and the preserved mesh image, carries forward
   terminal delivery dispositions, and marks uncertain or still-pending legacy mail
   `outcomeUnknown`. An incoming envelope retried by the hub returns the retained
   receipt without calling the provider again. An outstanding terminal receipt is
   forwarded on reconnect until the hub acknowledges it. The old sender can apply its
   first terminal receipt after rollback without forwarding the original message again.
   A remote worker's passive fallback report retains its own stable ID and can finish
   delivery if the original result was refused or uncertain.
   Until then, an older transcript can still show its previous receipt, even when the
   export lists the unconfirmed handoff as quarantined. `hirdd load` reports how many
   IDs and receipt obligations the export carried forward.
   The restore command publishes
   committed full tool bodies under the legacy filenames and selects the format-1
   marker with a pending epoch fence. For a backup with an absent original marker,
   it produces that format-1 marker itself. A verification, space or write failure
   leaves format 2 selected.
   If a legacy tool output alias was already short when the format-1 backup was taken,
   the command can retain it byte for byte. The migration records its checksum, size
   and journal reference before writing format 2. The restore must verify all three
   against that backup. Its report counts these aliases separately, since the full
   output was already unavailable in the legacy reader.
   Migration omits optional proof when the alias or its journal history cannot be
   verified. Missing proof leaves the format-2 upgrade available. The restore still
   requires proof for each short alias it needs and refuses a replay gap that the
   legacy reader cannot recover from.
   The restore also refuses while a P584 question or its saved answer still needs
   delivery through the newer request ledger. Keep using the newer daemon until
   the answer is settled so the older build cannot discard it on startup. If request
   recovery files are still present, recover the ledger with the newer build first.
4. Start and stop **29e50191** with providers disabled and the hub still disconnected.
   Run its `hirdd load` and check that the fence was applied and that it verifies the
   legacy checkpoint. Connect the legacy daemon after both lines appear.

### Native family Delete

The target and hub negotiate `threadFamilyDelete` in `initialize` alongside
`threadFamilyRetention`. The Delete action uses the verified family forecast,
reservation, renew, apply and status methods. `thread/familyCommitDelete`
commits the local HIRD removals after the coordinator has settled every native
member. A target status query with the original native command ID rechecks an
outstanding Delete result without changing its original receipt. With only the
cleanup ID, the target checks its complete reservation before local commit.
The local check follows outstanding record writes. If a provider request arrived,
the target retains the affected history and withholds the local commit receipt.
After a restart, the coordinator rechecks the participants before finishing an
outstanding local commit. A hub announces the feature to its windows with `threadFamilyDelete`
in `hub/hello`. Earlier peers continue to use the negotiated archive and
restore methods. A current hub keeps the P554 fallback for older targets,
and refuses a legacy native Delete when a known source is unreachable. A
current target that belongs to a hub requires the coordinated Delete path.
Neither restriction changes confirmed local-only removal. A bulk Delete never
falls back to a series of older writes.
