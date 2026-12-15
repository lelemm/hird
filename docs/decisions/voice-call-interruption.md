# Voice call interruption

- **Status:** Proposed
- **Section:** Egui dialog and disclosure review (2026-12-03)

**Proposed (owner request, 2026-12-08).** Do not hang up on client connection or active media failure. Hub retains an in-memory marker and live target call for 120 seconds; all renderers show a resume notice on the thread and the phone button requires an explicit action. A new media peer necessarily uses fresh SDP and a new provider session on the same thread; wait for the old call's definitive end, do not redial on uncertainty. Explicit End, target loss and grace expiry clear the call; provider closure during grace preserves only the resume marker. No media or transcript storage in the hub.

## Reasoning

Frequent phone connection drops should not discard the logical call; the same behavior applies to desktop.

## Docs

[Call contract](../plan/voice-call.md#interrupted-calls-owner-request-proposed-timing), [UI](../07-ui.md#interrupted-voice-calls-all-clients)
