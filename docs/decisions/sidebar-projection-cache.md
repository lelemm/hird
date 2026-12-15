# Sidebar projection cache (`sidebar-projection-cache`)

- **Status:** Proposed
- **Section:** Egui dialog and disclosure review (2026-12-03)

**Proposed (performance round, 2026-12-15).** The window keeps the sidebar's projection and attention map between frames, keyed by the client state's revision, the window's sidebar inputs compared by value, and the clock to the second. The client's `state` becomes `Tracked<AppState>`, whose revision moves on every mutable borrow, so invalidation never depends on call sites; `AppState` must hold no interior mutability. Per-frame code borrows the state mutably only to change it.

## Reasoning

With 5 000 threads the projection cost ~10 ms of every frame although nothing had changed; a flag-based invalidation would have to be remembered at ~150 mutation sites.

## Docs

[07](../07-ui.md#rendering-and-memory)
