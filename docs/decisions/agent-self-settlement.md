# Agent self-settlement

- **Status:** Confirmed
- **Section:** Egui dialog and disclosure review (2026-12-03)

**Confirmed (owner, 2026-12-09).** A no-argument `settle_thread` tool settles only its calling thread when its objective is complete, not merely at the end of every turn. HIRD’s instructions announce it. Settled unread threads stay in the ordinary list until read; normal completion and notification behavior is unchanged.

## Reasoning

Completed work stays visible until the user reads it.

## Docs

[10](../10-agent-mesh.md#the-tools), [07](../07-ui.md#sidebar)
