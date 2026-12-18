# Sidebar not rebuilt per keystroke

- **Status:** Proposed (owner, 2026-12-18: on the phone "até o SEND demora pra habilitar"; the
  app must be responsive again).

The Android view controller built the whole sidebar view on every pass, typing included, and
the Android composer's edits moved the state's sidebar revision (a plain mutable borrow), so
even the cached projection was thrown away on every keystroke. With 5 000 threads one
keystroke's pass took 3.4 s in a debug build, about 2.2 s of it the sidebar; Send turns on only
when the controller has the text.

1. `composer.edit` writes the draft through `mutate_non_sidebar`, as the egui composer does.
2. A pass that only typing asked for (`composer.edit` / `composer.caret` since the last pass, no
   hub wake, timer or other command) reuses the last sidebar view while the sidebar revision,
   the minute and the selection epoch are unchanged; the frame leaves `sidebar` out. Any other
   input builds it as before. Never while the startup mirror is shown.

Measured after: 8 ms per keystroke with 5 000 threads (debug). Details:
[07 — Rendering and memory](../07-ui.md).
