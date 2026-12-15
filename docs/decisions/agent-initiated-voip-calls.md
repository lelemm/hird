# Agent-initiated VoIP calls

- **Status:** Confirmed
- **Section:** Egui dialog and disclosure review (2026-12-03)

**Confirmed owner requirements (2026-12-09); proposed implementation.** A hub-governed `call_user` MCP tool rings a connected Android client through its self-managed Telecom VoIP account, with caller/hub/thread identity, hub palette, explicit answer and ongoing standalone call UI. Disabled by default; prior user-confirmed per-thread authorization or allow when needed. Suppress calls while a desktop client of that hub has human activity within 120 seconds and during editable daily quiet ranges. Timed decline choices pass a user instruction to the agent to reuse `wake_me_in`; no new automatic dial scheduler.

## Reasoning

Enable a voice escalation without opening the conversation or disrupting an available user.

## Docs

[Voice calls](../plan/voice-call.md#agent-initiated-calls-to-android-owner-request)
