# 16 — External dialogs: a channel for integrator apps

**Confirmed** (P417–P422). The owner requested external dialogs. A plugin system is not
needed yet; this is the first, narrow way for another program to reach the user through HIRD.

## What it is

An **integrator app** — any program on any target — connects to the `hirdd` of its own target and
registers a **channel**. A channel can open a **dialog** with a title and runtime layout. The
connected UIs (Windows, Android) show its content, inputs, and buttons while the integrator
waits for an answer.

```
integrator app → hirdd on its target → hub → every attached UI
integrator app ← hirdd on its target ← hub ← the UI that answered
```

## Connecting

Connect directly to the local daemon while it is running. Send one JSON-RPC object per line,
encoded as UTF-8. Each connection starts with `channel/register`.

| OS | Address |
| --- | --- |
| Linux, WSL, macOS | `~/.hird/run/channel.sock` |
| Windows | `\\.\pipe\hird-channel-<USERNAME>` |

On Unix the socket accepts only channel connections. It has mode `0600` and lives inside the
daemon's private run directory. A daemon configured with a different home places `run/channel.sock`
under that home. On Windows the plain pipe name uses the daemon's OS account name and stays the
same across daemon homes and builds. When the endpoint is already owned, a second daemon leaves
it with the owner.

Node 22.22.3's bundled libuv creates the Windows pipe with the default Windows security
descriptor. Ordinary users of other accounts can have read access under that descriptor,
but cannot open the pipe for read/write or send `channel/register`. The creator, LocalSystem,
and administrators have full control. Each connection receives results only for dialogs on
the channel it registers or resumes. [Node's libuv source](https://github.com/nodejs/node/blob/v22.22.3/deps/uv/src/win/pipe.c#L505-L513),
[Microsoft's named-pipe access rights](https://learn.microsoft.com/en-us/windows/win32/ipc/named-pipe-security-and-access-rights).

See [the example integrator](../examples/dialog-demo.mjs) for a runtime-defined dropdown.

## The integrator's side (P417)

- **`channel/register { name, description?, resume? }`** → `{ channelId }`. Save the returned
  ID and pass it as `resume` to reattach on a later connection. The original name identifies the
  dialog source. Each channel can have one live connection. Resuming a channel that is still
  attached returns `channel_busy`.
- **`dialog/open { requestId, title, layout, threadId?, nativeThreadId? }`** →
  `{ accepted: true, placement: "thread" | "inbox", threadId? }` after journaling (invariant 8).
  The integrator supplies `requestId` as the operation ID, unique within its channel. A repeated
  ID is refused with `duplicate_request`. Supply either `threadId` or `nativeThreadId`, or
  omit both. If the daemon resolves a thread, the result gives its HIRD thread ID and the
  dialog appears in that thread and in Needs you. Otherwise it appears under the target in
  Needs you and the result has `placement: "inbox"`. An ambiguous native ID goes to the inbox
  just like an unknown one.
- **Notification `dialog/result { requestId, outcome, action?, values? }`** to the channel:
  `answered` carries the button ID in `action` and the input values keyed by ID in `values`.
  The other outcomes are `cancelled` and `unknown` (see below).
  Each button yields `answered` even when its label is Cancel or it sets `submit: false`.
  Closing the dialog (×, Escape, or Back) yields `cancelled`.
- **`dialog/status { requestId }`** returns `{ state, action?, values? }`, where `state` is
  `pending`, `answered`, `cancelled`, or `unknown`. Use the integrator's request ID on
  the same channel.
- **`dialog/close { requestId }`**: the integrator withdraws a dialog it no longer needs; the UIs
  drop it and the result is `cancelled` (once).

### From a harness hook

For a Claude Code command hook, read the JSON on stdin and pass its `session_id` as
`nativeThreadId` (verified against the installed Claude Code 2.1.332). For Codex pass the
conversation's `Thread.id`. Codex's `sessionId` identifies a session tree. If the integrator
already has the HIRD thread ID, use `threadId` by itself. A native ID is used only when it
identifies exactly one HIRD thread.
[Claude Code hook input fields](https://code.claude.com/docs/en/hooks#common-input-fields).

An integrator can also learn `hirdThreadId` from HIRD's own launch hook. Use `thread.hirdThreadId`
for `thread.beforeFirstPrompt` or `child.hirdThreadId` for `worker.beforeFirstPrompt`.
Enable `thread.beforeFirstPrompt` in the launch config to receive the thread event.
A dialog opened before the new thread is registered follows the usual inbox placement.
[HIRD launch hook](10-agent-mesh.md#launch-hook).

## Runtime layout (P420)

`layout` is a tree of objects, each with a `type`. The integrator defines the contents,
input choices, and button placement when it opens the dialog.

| Types | Properties |
| --- | --- |
| `column`, `row` | `children`, `gap?` |
| `group` | `label?`, `children` |
| `divider` | |
| `text` | `text`, `style?` (body, heading, caption, code), `tone?` (normal, muted, warning, error, success) |
| `markdown` | `text` |
| `image` | `src` (HTTPS or raster data URL), `alt`, `maxHeight?` |
| `link` | `label`, `url` |
| `list` | `items` (strings) |
| `table` | `columns`, `rows` (strings) |
| `progress` | `value?` (0–1, indeterminate when absent) |
| `textInput` | `default?`, `placeholder?`, `multiline?`, `secret?`, `maxLength?` |
| `fileInput` | Native single-file selection (no default); see [File inputs](#file-inputs-proposed--owner-requested) |
| `number` | `default?`, `min?`, `max?`, `step?` |
| `checkbox`, `toggle`, `date` | `default?` (boolean or YYYY-MM-DD for dates) |
| `select`, `radio` | `options`, `default?` (choice value), `placeholder?` |
| `multiSelect` | `options`, `default?` (array of choice values) |
| `slider` | `min`, `max`, `step?`, `default?` |
| `button` | `id`, `label`, `kind?` (primary, danger, normal), `submit?`, `requires?` (input IDs) |

Every input carries `id`, `label?`, `help?`, `required?`, and `disabled?`. Options carry
`value`, `label`, and optional `detail`. A submit button validates enabled required inputs.
A button with `submit: false` skips those requirements. Both validate any supplied values and
the button's own `requires` list. Unknown nodes render a muted “This part of the dialog needs
a newer HIRD” line. An enabled unknown required input prevents submission, and a button
that names an unknown input in `requires` is unavailable with that reason. Secret inputs
cannot have defaults and their answers stay out of journals and caches.

A layout can have at most 500 nodes across 12 levels. Dialog content and answers each have a
256 KiB limit. Inline raster image data URLs have a separate 1 MiB budget across the dialog.
An oversized or invalid dialog is refused before it reaches the user. The target can have up
to 256 connected channels and 16 MiB of pending dialog records, which keeps full snapshots
within the protocol's message limit.

## How it travels (P418)

- **`hirdd`** turns `dialog/open` into an ordinary **request** with a new body kind **`dialog`**
  (`RequestBody::Dialog`), raised in the thread when the supplied ID resolves uniquely, or in a
  target-level **inbox** (a pseudo-scope the hub lists under Needs you). It is journaled before it
  is acknowledged, survives the host being away, and is never auto-answered or timed out
  (invariant 8). The request carries `source: { channelId, name }` so every UI says where it comes
  from; it is never shown as coming from an agent or from the user (invariant 13).
- **The hub** keeps the channel registry (`channelId` → `targetId`, name, connected) from `hirdd`'s
  `channel/registered|closed` notifications, and each target's inbox from `inbox/list` (read when
  a connection with `channels` is ready) and `inbox/updated`, **in memory only** — never in the
  cache file. It routes the answer back over that target's one connection (invariant 1) — the
  answer path of every other request, so it reaches the `hirdd` that raised it. No new
  connection, no side channel. Secret input values are dropped from any recorded dialog answer
  before it reaches the cache.
- **Needs attention, as any request.** A thread dialog moves its thread to `needsAttention`, so
  the thread's mark, the attention map, the Needs-you count, the tray and the reminder all count
  it, with the thread's mute rules. An inbox dialog is reminded of under "<integrator> on
  <target>" in the same reminder and feed (its `RequestLocation` carries the reserved thread id
  `~inbox`, which only the hub and its windows use) and is listed in Needs you under its target.
  Both clear when answered, dismissed or withdrawn.
- **The UIs** build the dialog at runtime from its layout tree (docs/07-ui.md#external-dialogs),
  with one shared controller for validation and the answer, plus a notification on the phone like
  any request; tapping it opens the dialog. The egui inbox places the integrator's actions
  above pinned **Dismiss** and **Later**, and validates the draft again on activation.
  A pending dialog stays open on Esc. Secret values stay out of the host cache.
- **One decision per request.** Answers carry an operation ID. The first accepted answer
  records the final decision. A later answer gets `request_not_pending`. A dropped hub
  connection can leave the UI unsure whether its operation took effect, so it never retries
  automatically (invariant 10).
- **Delivery is separate.** A disconnected dialog stays answerable and says “<name> is not
  connected · your answer will be delivered when it reconnects”. The daemon retains an open
  dialog until answered, withdrawn, or dismissed. It journals each decision before sending
  its result. On resume it emits queued results once per connection. A successful socket write
  retires the queued result. An interrupted write can cause a result to appear on a later
  connection, so integrators deduplicate by `requestId`. The redacted decision remains
  available to `dialog/status`.
- **Secret values have one delivery attempt.** Secrets can be returned through the first
  `dialog/result` or `dialog/status` that releases them. The daemon discards them before
  attempting that write and keeps any waiting values only in memory. After a daemon restart,
  a queued result or status can still report the decision and non-secret values. A later
  notification or status reply omits secrets that were released earlier.
- **Restart and deletion.** A disconnected channel can be resumed after a daemon restart.
  Deleting a thread moves its pending dialogs into the target inbox.

Channel errors use JSON-RPC 2.0 integer codes. `error.data.reason` gives the stable HIRD reason
such as `duplicate_request`, `channel_busy`, or `request_not_found`.

| Code | Meaning |
| --- | --- |
| `-32700` | Invalid JSON |
| `-32600` | Invalid JSON-RPC request |
| `-32601` | Unknown method |
| `-32602` | Invalid method parameters |
| `-32000` | Application error |

## Contracts (names; types in `hird-protocol`)

Integrator ⇄ `hirdd` (a channel connection): `channel/register`, `dialog/open`, `dialog/status`, `dialog/close`,
notification `dialog/result`.

`hirdd` ⇄ hub (daemon protocol): capability `channels`; notifications `channel/registered
{channelId, name, description?}`, `channel/closed {channelId}`; dialogs ride the existing request
events with `RequestBody::Dialog(DialogRequest { title, layout, source, channelOpen })`
and `RequestResponse::Dialog(DialogAnswer { action?, values, cancelled })`. The daemon assigns
a distinct `requestId` to the request the hub sees. The integrator's own ID is used on its
channel for open, close, and result.

A dialog in a thread uses the existing `thread/event` and `request/respond` paths. For dialogs
without a thread, `inbox/list {}` returns `{ requests, channels }` and hydrates the current
target-level inbox and channel registry on attach. `inbox/updated { request }` upserts a pending
`RequestItem` or removes a terminal one. The hub sends `inbox/respond { opId, requestId, response }`
for answers and dismissals, using the same request and answer shapes without a thread ID.

Hub ⇄ UI (attach): `hub/inbox/list` → `{ targets: [TargetInbox { target, requests, channels:
[HubChannel { channelId, name, description?, connected }] }] }`, and the notification
`hub/inbox/changed` with one target's whole `TargetInbox` whenever it changes. A window answers an
inbox dialog with a routed `inbox/respond` (`hub/request`) and a thread dialog with
`request/respond`, as any request. The reminder feed (`hub/notifications/requests`) lists inbox
dialogs with `kind: "Dialog"` and `location.threadId: "~inbox"`
(`attach::INBOX_THREAD`).

## File inputs (Proposed — owner requested)

An integrator can include a single-file input in its layout, for example
`{ "type": "fileInput", "id": "document", "label": "Choose a document", "required": true }`.
Usual input properties apply; it has no default or path property. A native picker opened by
the user selects one file. The input shows the file's name, upload state and a remove action.
The integrator gets neither the original device path nor bytes via the channel before the user
answers. Required fields need a completed upload; a selected file still uploading or failed
blocks submission until it completes or is removed. A non-submit action releases no file unless
its own `requires` explicitly names that input.

The window uses the existing attachment transport. On the hub machine it reads the chosen
path; on a remote device the bounded blob messages stage bytes **only in hub RAM**, under a
reserved dialog staging key, never in its durable draft files or SQLite. The hub takes a
complete stage once for its matching request and input, and workers send it on the target connection.
On Android the platform document picker may supply a short-lived app-cache copy of a content
URI; the window deletes that copy after reading it, never the original document.
The hub attaches `dialog: { requestId, inputId }` to `upload/begin`, where the request ID
is daemon-assigned, not the integrator ID. The target must advertise `dialogFiles`; old
renderers treat the input as unknown and cannot submit an unsupported required field.
HIRD's ordinary file uploads are unchanged. Dialog uploads use the same credited data
frames and digest validation, but scoped bytes live exclusively in RAM on the daemon.
Files for another request, input or ordinary attachment cannot be substituted.

Each dialog file is limited to 64 MiB. On both hub and daemon, dialog staging is capped
at 128 MiB and 64 files together, counting unfinished transfers. Staged bytes expire after
10 minutes; a removed input, a cancellation or withdrawal frees its bytes. Dialog decisions
remain durable, but the bytes are deliberately volatile: a daemon or hub restart loses an
unfinished file, and the user can choose it again.

### Delivering the file

For an answered file input, `dialog/result` (or `dialog/status` on the same channel) contains
a small descriptor instead of any file bytes:

```json
{
  "fileId": "u_dialog_…",
  "name": "report.pdf",
  "size": 12345,
  "sha256": "…",
  "available": true,
  "stream": {
    "host": "127.0.0.1",
    "port": 54321,
    "token": "…",
    "expiresAt": "2026-12-06T12:00:00.000Z"
  }
}
```

The integrator runs on the daemon's machine. Connect to the ephemeral TCP port on loopback
and write the exact token (64 lowercase hexadecimal characters) followed by a newline.
After authenticating, the server sends the raw file bytes, then closes the connection. There
is no framing or base64 on this socket. Verify the declared size and SHA-256 in the receiving
application before using or saving the file. Tokens are random 256-bit credentials, only
released on the registered channel that owns the answer, never stored in a journal or cache.
Unauthenticated and invalid attempts get no bytes and do not consume the offer.

This local delivery socket does not open another SSH or target connection: the existing
hub-to-daemon connection carries the upload, and only the local integrator connects to the
loopback endpoint. The first authenticated connection consumes the offer. The daemon closes
the listener at once and frees its RAM after writing the binary stream or if that connection
fails. No retry or acknowledgement is needed or possible. A second connection cannot
retrieve any bytes. An unclaimed offer expires after two minutes; authentication must arrive
within five seconds, and writing is bounded by 15 seconds of inactivity and two minutes
total. The buffer and listener are then freed. The dialog's regular result remains durable
with metadata only; after consumption, expiration or restart status reports
`available: false` and omits `stream`. A new dialog is needed for another delivery.
