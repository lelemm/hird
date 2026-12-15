# Voice presence on interruption

- **Status:** Confirmed
- **Section:** Egui dialog and disclosure review (2026-12-03)

**Confirmed owner requirement (2026-12-09); proposed implementation.** On user disconnection, park the voice model with bounded developer-role notices rather than synthesized audio, as accepted by owner. Resume voice communication only after actual media readiness, with reconnect notices. Ordinary coding work continues.

## Reasoning

Stop unwanted speech while the user cannot hear or respond.

## Docs

[Voice calls](../plan/voice-call.md#interrupted-calls-owner-request-proposed-timing)
