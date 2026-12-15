# P302 follow-up 1

- **Status:** Proposed

**Running commands starts collapsed and belongs to the UI instance (Confirmed by the owner, 2026-12-05).** Toggling the composer disclosure applies to every chat in that window or Android app, including across hubs. Other windows and devices keep their own state. The choice is in-memory only; neither threads nor the hub store it, and it resets at UI startup.

## Reasoning

The owner requested one disclosure state for the UI, not a preference per chat.

## Docs

[07](../07-ui.md#running-commands), [Desktop screens](../design/screens.md#the-composers-height), [Android screens](../design/android-screens.md#a12--the-composer-while-a-turn-runs)
