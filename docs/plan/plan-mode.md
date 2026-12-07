# Planning mode in HIRD

**Proposed (owner request, 2026-12-07).** Design reviewed and agreed by the Fable 5.2
and GPT-6.2-Astra workers. The provider checks below are release gates, not support claims.

## User experience

- **Enter or leave Plan.** Put a Plan control beside Effort only when the current
  thread advertises the optional `planMode` capability. Off, on, and awaiting a plan
  decision are distinguishable by label and icon, not only by color. The Plan control
  always toggles the mode, even when a proposed plan awaits review; the separate
  Plan · vN button opens the revision. Leaving Plan does not implement a proposal or
  discard its history. Native pending requests still require their own response. Show an explanation
  when writing is not allowed or a change applies to the next turn. egui and Android use
  the document icon from the bundled icon font. On Android use a
  48 dp touch target and an explicit TalkBack label.
  Passive refresh failures never add Plan errors to the chat. While the target or hub is
  offline, preserve cached revisions and resume reads after reconnect; an explicit failed
  Plan change or decision still tells the user and is never retried automatically.
- **Start in Plan.** On a new thread, select a project and a harness with
  `planModeOnStart`. The same Plan icon appears beside Effort. Turn it on before
  sending to start the conversation and run the first prompt in native Plan as one
  operation. If the capability becomes unavailable, HIRD doesn't send in Default
  instead. On harnesses that use a permission mode for planning, the first prompt uses
  Plan; an explicitly selected prior mode remains available when leaving Plan.
- **Read a completed plan.** Keep a floating **Plan · vN** button in the same visual
  family as the workers pill. Keep it clear of Send and the jump-to-latest button.
  Open one **Plan** tab for the thread on its first completed proposal and once per
  newly proposed revision while that thread is foregrounded. Do not move focus away
  from a dirty composer, current keyboard interaction, or an unanswered question.
  In those cases mark the pill as unread instead. Never switch another conversation,
  another hub, or a background tab in order to open the plan.
- **Revisit and compare versions.** The dropdown lists immutable revisions newest first.
  Switching revisions in the existing tab does not create another tab or turn.
  The selected revision shows rendered Markdown or its original text (**Raw**).
  **Diff** compares the selected revision with the previous one by default. A separate
  comparison selector can choose any earlier revision. Show inserted and removed lines
  with explicit + and − markers as well as color, and keep the original revisions read-only.
  The comparison base never changes which revision a decision applies to.
  An old revision or a revision whose decision is no longer pending is view-only.
- **Decide.** At the bottom of the latest actionable proposal, show **Implement plan**
  and **Ask for changes** to the writer. Implement explicitly identifies the version
  being implemented. Ask for changes brings back the composer with a version chip; it
  preserves any draft and sends nothing until the user chooses Send. Back can leave the
  tab without discarding either the draft or the plan.
- **Answer questions in context.** Keep the existing native question cards, reply
  mechanism and notifications. A pending question takes precedence over automatic plan
  tab opening. The plan tab is not an alternative answer surface.
- **Layouts.** In egui and expanded Android use the thread side pane. On compact
  Android, Plan occupies the chat area, and Back returns to the chat. WPF can use the
  same presentation contract to reach parity rather than translating provider events.

## Capability, storage and actions

`planMode` is distinct from the existing `plan` task-list capability. Advertise it from
the target's effective per-thread capabilities, based on native support verified by the
adapter. Neither an activity checklist nor Markdown that looks like a plan is a signal.

Keep the effective mode authoritative at the harness. Mode changes carry an operation ID.
Claude uses its existing permission selector state. Leaving an explicitly assigned Plan-only
mode uses the permission flow; never infer a replacement or silently widen the tier.
Approving a native Claude proposal lets Claude Code select its asking mode (observed
as Default), rather than HIRD restoring a wider previous tier. A
toggle can restore only the previously authorized mode if still valid. Codex collaboration
Plan is guidance, not a sandbox, and its UI must not imply read-only isolation.

Record each completed proposal once in the thread's durable plan ledger, keyed by native
proposal identity. Keep the original Markdown and sequential revision order, separate from
mutable status. Include history after reconnect and restart, independent of transcript
pagination and journal retention; the UI cache is an expendable mirror, hub- and thread-scoped.
A new proposal makes earlier revisions view-only. A streamed draft may update in the
transcript, but only a complete authoritative proposal is a revision.

Serialize a decision for the exact thread, revision, and live native request, with an
operation ID. Do not auto-retry uncertain outcomes. Keep declined, approved, cancelled
and expired versions readable. If the original native request died, never send a reply
to a replacement; an explicit new message is a separate action.

A principal's genuine native approval still goes to the user. Existing P442 direct-parent
delegation for eligible transient worker plan exits is unchanged. The worker's tab says
it is awaiting its parent; ordinary questions and grants remain for the user. Plan
controls must not grant tools, alter permissions, or bypass the one-writer rule.
Untrusted Markdown cannot execute scripts or run project actions.

## Provider checks before enabling the capability

| Provider | Source of a final proposal and intended action | Gate |
| --- | --- | --- |
| Codex | The completed `item.type=plan` text, not `turn/plan/updated` or concatenated deltas. Explicit implementation opens a visible new user turn on the same thread in Default; feedback keeps the next turn in Plan. | Verify the installed app-server advertises Plan, emits the final item, and entering/exiting preserves the HIRD developer instructions, model, and selected Effort. |
| Claude Code | Native `ExitPlanMode` before it is answered, when the adapter can expose its authoritative Markdown. Implement is a single allow; changes deny with the authored feedback. | Verify the installed harness delivers the full pre-decision text and that allow/deny preserves the authorized mode/permission semantics. When unavailable, keep the existing native approval card rather than fabricating or approving a plan. |

Private probes against Codex 0.172.0 and 0.174.0 observed the final item and preserved
developer instructions, model and effort with an explicit collaboration mode. Claude Code
2.1.332 (Agent SDK 0.3.329) returned the full plan before its decision in the exercised flow;
allow returned Native Default and subsequent Write required consent, while deny kept the
turn planning and produced a new request identity on reproposal.

New clients hide the entry point for old daemons without the capability. Older clients
must retain the existing approval path, including the Claude fallback. Any downgrade of
new transcript item shapes is handled in the dialect layer.
