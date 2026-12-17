# A target's default permission tier

- **Status:** Proposed
- **Source:** Owner (2026-12-17)

**A target sets the permission tier its new threads start in, Full access included.** Settings →
Targets → a target row's **Defaults…** opens a plate with **New threads start in**: **Harness
default**, **Read only**, **Ask**, **Auto** or **Full access**, by tier (P437), so it reads the
same for every provider. *Owner's decisions, 2026-12-17:* Full access may be a target's default,
**confirmed once** when it is saved (a confirmation naming the target, Cancel the default
button), not on each thread; and **the target's default wins over its project's** (P628).

This is a recorded exception to N37 ("asked every time the mode is chosen, per thread, never
remembered") for one case only: a new thread the user starts on that target. Everything else in
N37 stays: a worker started by an agent never gets the mode this way (it starts on its own
machine in that machine's harness default, N8; the mesh prompt cannot grant it), a schedule never
runs in a never-ask mode (a schedule saved from a draft on such a target takes the project's
default instead), and choosing a never-ask mode on a thread's own mode control still asks each
time. A draft on the target shows the mode in its control, in the failed colour, before it is
sent, and the row's caption says *Starts in Full access*.

## How

- Stored by the hub with the target (`TargetDef.defaultTier` in `hub.json`; none means the
  harness default). `TargetEntry.defaultTier` is always sent by a hub that keeps one
  (`harnessDefault` when none is set); an older hub sends none and the window offers no
  **Defaults…**. Set with `hub/targets/update { id, defaultTier }`; an unknown value is refused.
- The window picks the mode by tier from the instance's declared modes (`project_defaults::mode_in`):
  Full access is a mode that never asks (`ModeInfo::never_asks`), the harness default first;
  Read only and Ask the lowest declared autonomy, Auto the highest (P649). An instance with no
  mode of the tier starts in its harness default, and the draft says so.
- One descriptor (`hird-core::target_defaults`) serves the egui plate and Android's panel; on
  Android, Save carries the client's own confirmation when it saves Full access.

## Reasoning

A machine the user keeps for unattended work (a disposable VM, a sandbox) is where every
approval is an interruption; the same user would otherwise confirm the same choice on every
thread there.

## Docs

[07](../07-ui.md#targets), [14](../14-android.md), [threat model](../threat-model.md)
