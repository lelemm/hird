# Worker speed changes via MCP

- **Status:** Confirmed
- **Section:** Egui dialog and disclosure review (2026-12-03)

**Confirmed requirement (owner, 2026-12-08); deferred, not implemented.** Provide a tool for an agent to request a speed change for an existing worker (e.g. `set_worker_speed`), using the destination model's advertised speeds. Always require explicit user approval, showing the requested change and warning that a current turn, if any, will be interrupted. Rejection leaves the worker unchanged. After approval, stop any active turn, wait for it to end, then apply the selected speed and resume in a new turn with an attributed HIRD message in English asking only to continue prior work, if any, without mentioning the old or new speed: "Please resume your previous work, if any." An idle worker requires no interruption. All approval alerts and worker messages for both tools must be in English. Approval requests must be durable and never implicitly approved by the parent or by a permission mode.

## Reasoning

Let orchestrators request speed changes while retaining user control of cost and interruption.

## Docs

[10](../10-agent-mesh.md#spawning), [04](../04-providers.md#fast-mode-is-a-model-capability)
