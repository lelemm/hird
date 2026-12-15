# Worker spawn speed

- **Status:** Confirmed
- **Section:** Egui dialog and disclosure review (2026-12-03)

**Confirmed requirement (owner, 2026-12-08); deferred, not implemented.** Extend HIRD worker spawning to support an optional speed (Standard, Fast, Ultrafast), validated against the destination model's advertised capabilities and exposed by `list_models`. An agent requesting any non-default speed must trigger a durable user approval notification before the worker starts; approval starts the worker at the requested speed, rejection starts it at the default speed instead. No answer means pending, not approval. The selected speed persists in the worker as for ordinary threads. Apply the same rule across targets and providers.

## Reasoning

Let agents request faster workers while keeping higher usage under the user's control.

## Docs

[10](../10-agent-mesh.md#spawning), [04](../04-providers.md#fast-mode-is-a-model-capability)
