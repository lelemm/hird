# External dialog file inputs

- **Status:** Proposed
- **Section:** Egui dialog and disclosure review (2026-12-03)

**Proposed (owner request).** Native file selection via existing bounded upload transport, scoped to pending dialog and input. Volatile RAM only on hub and daemon; a local loopback TCP listener with an expiring one-use token delivers raw bytes after answer and releases memory after transmission or failure.

## Reasoning

No path supplied by an integrator can be read from the user's device; bytes do not enter request journals, ordinary upload deduplication or permanent storage.

## Docs

[16](../16-external-dialogs.md#file-inputs-proposed--owner-requested)
