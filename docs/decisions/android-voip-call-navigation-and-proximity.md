# Android VoIP call navigation and proximity

- **Status:** Confirmed
- **Section:** Egui dialog and disclosure review (2026-12-03)

**Confirmed (owner request, 2026-12-10).** A minimize chevron/Back opens the calling chat while the call remains alive; a single top-of-app banner restores the call. Use labeled icon controls and the live voice transcript in the standalone activity. Only the built-in earpiece route enables the native proximity screen-off wake lock; release on route change or call termination.

## Reasoning

Let the user switch between voice and chat and prevent accidental face touches.

## Docs

[07](../07-ui.md#voice-calls-on-android), [Voice calls](../plan/voice-call.md#agent-initiated-calls-to-android-owner-request)
