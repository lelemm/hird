# Updates and the agent's gist (updates-gist)

- **Status:** Proposed
- **Section:** Android (2026-12-17)

**Proposed (owner request, 2026-12-17).** Android gets **Updates**, a feed of cards in the
manner of a phone chat app's "updates": one thread at a time, from **every saved hub at once**
(no hub switching), each card drawn in **its own hub's theme**. A card shows the thread (state,
title, hub, machine, project, branch, harness, model, age), the agent's **gist** of its last
turn, and what it needs from the user. The top bar has **Close**, **Previous** (an icon) and
**N left**; the bottom bar has **Keep unread** (moves on) and **Mark as read** (clears that
thread's unread mark and moves on; **Next** when the thread is only waiting). The queue is
every unread thread plus every thread with a pending request, waiting ones first, then the most
recent — except a worker's thread, which is listed only while it waits for the user.

**The gist is written by the agent itself** (the owner's choice over a deterministic or
side-model summary). It follows the five W's — **WHAT** (required), **WHY**, **WHO**, **WHEN**,
**WHERE** — each given only when it means something for the turn, plus `questions` the agent
asked in plain text. It reaches HIRD two ways:

- the mesh tool **`post_update`**, which the server instructions ask every agent **with no
  parent** to call once before it ends each turn, including when it stops to ask the user
  something;
- an optional **`gist`** argument of HIRD's own `ask_user_questions` (same shape), so a turn
  that ends in a question tool posts its gist with it. Claude Code's native `AskUserQuestion`
  has a fixed schema, so a Claude agent posts with `post_update` before asking.

**Only agents with no parent post (owner, 2026-12-17).** A worker never posts: it reports to its
parent, and the agent at the top of the task posts **one consolidated gist** when the work it
delegated is done — the outcome for the user, without what each worker did. `hirdd` refuses a
worker's `post_update` (by its `spawnedBy`) and drops the `gist` of a worker's
`ask_user_questions` (the question itself still reaches the user). Updates lists no card for a
worker, except while it waits for the user.

`hirdd` validates the gist (byte limits, no unknown fields), stamps `at`, keeps it on the
thread record and projects it as `ThreadSummary.gist`; a new turn clears it, so a card never
shows the previous turn's gist as current. Without a gist, the card says so and shows the
thread's preview. Pending requests appear as their own cards: an approval with a plain allow
and deny is answered in place (Allow once / Deny, through the request feed, naming its
revision); other questions, forms and plain-text questions open the thread at that point
(**Answer** / **Reply**).

The controller builds the `threadUpdates` view (also while hidden: its content is part of the
background digest); the phone merges every hub's. While Updates is open, the hubs that are not
shown leave the background mode, so their unread marks and gists stay current, and return to
it when Updates closes.

**Desktop (owner request, 2026-12-17).** The envelope beside **New** (and in the collapsed
strip, or **Updates** in the `⋯` menu of a narrow bar) opens the same feed as a dialog, from the
same `threadUpdates` view, instead of marking everything read at once; the dialog's **Mark all
as read** does what the envelope did. The desktop has one hub, so the cards keep the window's
theme. The window does not subscribe to the hub's request feed, so its waiting threads are those
*Needs you* lists, and their requests are answered in the thread (**Answer** opens it at the
pending card), not in place ([07](../07-ui.md)).

## Reasoning

Catching up on many agents across several PCs meant opening each thread, on each hub, and
reading the transcript to learn what happened and what was being asked. The agent knows best
what it did and what it needs; a short structured gist is cheap for it to write once per turn
and needs no extra model call, transcript upload or summarisation that could distort.

## Docs

[14](../14-android.md#updates-updates-gist), [07](../07-ui.md), [10](../10-agent-mesh.md#the-tools),
[05](../05-threads.md#thread-summary), [threat model](../threat-model.md)
