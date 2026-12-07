# /btw — a temporary read-only conversation

**Proposed (owner request, 2026-12-07).** Fable 5.2 and GPT-6.2-Astra both
confirmed v1 including E1–E5. This is a design and an enablement checklist, not
a claim that the slash command is available.

## Interaction

`/btw <question>` opens a **BTW · read-only · not saved** tab belonging to the
source chat. **/btw** is offered in the composer's slash menu when the thread
supports side chat, even while the provider's skills load. A new BTW opens
selected in the full-screen tab strip, with **Chat** pinned beside it. Focus
moves to the BTW composer. The egui tab uses ordinary chat bubbles, Markdown
and a bottom composer with follow-ups and Stop. On compact Android, Back
returns to the source. The header identifies the source and offers **Promote to
Thread**; close the session with its tab. Sending while a BTW turn is running can stop and send
explicitly; it never stops or steers the origin. No uploads, shell commands from
the composer or writable tools. Keep the origin's draft intact, including when
the command is cancelled, and do not add the slash command to its history.

The cutoff is the last completed turn in the source at open time. Codex rejects
a new BTW while the source is running or its idle state cannot be verified;
the user can retry once the turn has ended. The latest native finalized turn
(completed, interrupted, or failed) is used rather than a cached projection;
unfinished history entries are excluded. Claude's private snapshot may use
an earlier completed turn while the source continues. The model starts with
the source's model. A BTW is not a thread in the
mesh, list, index, search, recents or Related Agents. It is not a new writer for
the original conversation.

## Lifetime and transport

- Keep the input, output, session state and private token in RAM. The harness
  may log technical identifiers, but not the prompts, responses or a stored
  side transcript. Only its creating window holds the token needed to reattach.
  The same live client can reconnect. If the client process or target daemon restarts,
  the tab can say **Nothing was saved**, but cannot restore the conversation.
- Proposed bounds: four BTW sessions per target, expiring after 30 minutes
  with no viewer, never during active work. Force-close is scoped to the
  disposable session; late events are ignored.
- Add optional `sideChat` capability only for proven adapters. Use a distinct
  protocol family with session-scoped start, send, interrupt, close, get and
  promote. The window polls bounded volatile snapshots; there are no persistent
  side events and no use of the ordinary upload, mesh or draft routes. Limit
  questions to 8 KiB and the complete snapshot to 120 KiB in JSON encoding.

## Promotion

While idle, **Promote to Thread** explicitly authorizes storage. Fork the
persistent native source at the same completed-turn cutoff, carry the complete
BTW exchange with attribution into the real thread, and compute a new title
from the BTW exchange. The new thread and the original are **Related** in both
directions, not parent/worker and not a grant of authority. Do not end the
volatile tab until the new identity and relationship are confirmed.

Retain the entire exchange (including above the usual 48 KiB handoff summary);
the promoted thread has an attributed handoff item and a durable transcript
file. It opens idle. Its first standard user turn receives the quoted context,
not a synthetic advance of the new conversation. The operation has an ID. If a fork might have started but its identity is unknown, retain
evidence, report **Outcome unknown**, and never blindly retry. Only a proved
no-effect failure can remove recovery material. A busy BTW explains why it
cannot be promoted yet.

## Native routes verified

Start from the actual terminal implementations rather than assuming a slash
command is a user message the HIRD provider can forward.

**Claude Code 2.1.332 / Agent SDK 0.3.329.** The SDK query has a runtime
`askSideQuestion(question, { history, signal })` method that issues the
`side_question` control request. It is absent from the public `Query` type
and the advertised slash-command list in the test. A live disposable query
returned the source marker on its first lateral call and used a side-only
marker on the second call with an in-memory history entry of the form
`{ question, response }`. Using `answer` instead is rejected by this runtime.
The main event counts did not change across the side calls, and a subsequent
main turn did not know the side marker. Aborting one lateral request returned
`AbortError`; the main query still answered. The
[documented command](https://code.claude.com/docs/en/interactive-mode#side-questions-with-btw)
does not run tools. The native response is a single result, not a streaming
assistant turn; the HIRD tab can turn repeated calls into follow-ups by owning
its own volatile history. Treat this as a runtime-probed adapter seam, not
a public SDK contract. Do not use the main query's interrupt for **Stop**.
A call on the live source reads its current context, so it does not guarantee
the same cutoff across later calls if the source advances. To preserve the
agreed fixed cutoff, the native question was also tested on a freshly opened
query with `resumeSessionAt`, `forkSession: true`, and `persistSession: false`,
without sending a normal user turn. It answered from the older of two
distinct completed markers and the stored source transcript was unchanged.
Do not silently fall back to a regular Claude turn.

**Codex CLI 0.174.0.** The
[TUI native side flow](https://github.com/openai/codex/blob/rust-v0.174.0/codex-rs/tui/src/app_server_session.rs#L1502-L1640)
uses the app-server's `thread/fork` and `thread/inject_items` for a context
boundary, not a separate `/btw` RPC. The temporary branch sets `ephemeral`;
its normal permission handling can inherit the source, which HIRD must not
do. Disposable app-servers (0.172.0 and 0.174.0) with a loopback model fixture
verified this sequence with a synthetic side boundary, explicit last-turn cutoff,
`read-only`, and approval policy `never`. The server reported read-only
and no sandbox network access. Two side turns shared their prior exchange
without seeing the later origin turn; the next origin turn did not see either
side prompt. Unsubscribe succeeded, and no side prompt marker was found in
the temporary state directory. This proves the integration path, not that all
harness tools are disabled. The boundary is model context, not enforcement.
HIRD injects a bounded recent text history from completed turns into a fresh
ephemeral Codex session. Files, images, and other non-text inputs are not
loaded; omission markers describe them without including their paths or bytes.
If the history exceeds the window, the oldest text is omitted with a marker.
The cutoff and sandbox checks still apply.
Use child-scoped events and `turn/interrupt`; do not forward the literal slash
command as normal origin input.

## Adapter policy

- **Claude:** use `askSideQuestion` on a private, unsaved snapshot with no normal
  input, tools or MCP. Refuse if managed policy cannot be ruled out before opening
  the snapshot, or if the runtime reports hooks still enabled. A normal login can
  still update technical profile state; this is not a stored side transcript.
- **Codex:** a direct ephemeral fork inherits dynamic tools from its source, so
  it is not used for HIRD BTW. Instead, read the completed native turns through
  the fixed cutoff, and inject attributed history into a fresh ephemeral
  app-server thread with no execution environments or inherited dynamic tools.
  The read-only, no-network sandbox and never-ask policy apply at both start and
  turn admission. Disable shell, agents, MCP and hook/tool extensions and verify
  returned state before submitting any question. Refuse unsupported versions or
  uncertain managed settings, non-text input, and history that is incomplete or
  over budget instead of silently dropping it. Actual model metadata can still
  advertise `apply_patch`; a harmless write canary with a real model catalog
  was rejected on 0.172.0 and 0.174.0 without creating a file or asking for
  approval, because the session has no usable environment.
- Do not deliver provider events from a BTW into the ordinary thread index, user
  approval flow or journals. Do not implement ephemerality as persistent fork
  followed by deletion, and do not enforce read-only behavior through prompting.
