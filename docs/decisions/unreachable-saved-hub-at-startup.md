# Unreachable saved hub at startup

- **Status:** Proposed
- **Section:** Egui dialog and disclosure review (2026-12-03)

**Proposed (owner request).** Offer local retry and saved-hub switching when the selected hub cannot be reached. Never let cached chat state authorize an operation.

## Reasoning

A stale or retired Windows hub must not trap the window or prevent switching to the live WSL hub.

## Docs

[07](../07-ui.md#recovering-from-an-unreachable-saved-hub)
