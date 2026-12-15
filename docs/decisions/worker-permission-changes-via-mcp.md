# Worker permission changes via MCP

- **Status:** Confirmed
- **Section:** Egui dialog and disclosure review (2026-12-03)

**Confirmed requirement (owner, 2026-12-08); deferred, not implemented.** Provide a tool for an agent to request a permission-mode change for its existing worker (e.g. `set_worker_mode`). Always require explicit user approval, showing the worker, old and requested modes, and warning that its current turn, if any, will be interrupted. Rejection leaves the worker unchanged. After approval, stop any active turn, wait for it to end, apply the selected mode, and start a new turn with an attributed HIRD notice in English: "Your permission mode has changed from <old> to <new>. Continue your previous work, if any." An idle worker needs no interruption but receives the notice in a new turn.

## Reasoning

Allow orchestrators to request permission changes without changing them autonomously.

## Docs

[10](../10-agent-mesh.md#the-workers-permission-mode)
