# Agent call ring wait

- **Status:** Confirmed (owner, 2026-12-16: ring for about 15 minutes, configurable in the hub's
  settings from 1 minute to 1 hour; the agent does not block on the call. 2026-12-17: the
  details below, including admission without an attached phone, no notice after a `hirdd`
  restart, the fixed choices 1–60 min and the two 45-second limits).

Supersedes the 45-second ring of [agent-initiated-voip-calls](agent-initiated-voip-calls.md).
An agent that waits longer for the user usually gains more than one that gives up: the phone
may be out of reach, or its app may be between background reconnects
([android-battery](android-battery.md)).

1. **Configurable wait.** Hub setting `agentCallRingSecs` (**Agent calls ring for**, desktop and
   Android settings), 60–3600 s, default 900. `hub/settings/update` refuses other values; a
   hand-edited file is clamped. Changes are broadcast as `hub/agentCall/ringSecs`. The
   45-second setup window after Answer and the 45-second minimum between new rings stay.
2. **The tool does not block.** `mesh/agentCall` answers `ringing` with `ringTimeoutSecs`
   (an optional field; older daemons ignore it, and an older hub's missing field means 45 s).
   `call_user` returns that at once. `hirdd` follows the operation in the background with
   read-only `mesh/agentCallStatus` lookups and delivers the terminal result as a HIRD notice
   from the thread to itself (`m_call_outcome_<opId>`), which starts a turn. Before this, the
   tool polled for up to 93 s inside a 60 s tool timeout.
3. **A dropped phone keeps the call.** Losing the ringing phone's link no longer withdraws the
   invitation; it goes at once, with the time left, to another Android client already attached
   (a phone usually reattaches before its old link is noticed closed) or else to the next
   Android attach in its wait. With no phone attached, a ring is admitted only if the hub
   listens on the tailnet or a phone attached earlier in this hub session.
4. **The phone's ring** notification times out at `ringTimeoutSecs` instead of a fixed 45 s.

## Docs

[10 — Calling the user](../10-agent-mesh.md#calling-the-user),
[voice call plan](../plan/voice-call.md), [threat model](../threat-model.md)
