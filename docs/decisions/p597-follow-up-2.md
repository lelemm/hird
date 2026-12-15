# P597 follow-up 2

- **Status:** Proposed

**Refine the Android list and Settings after release 1090.** *Proposed (owner request).* Keep all titles flush, ages and worker counts at the trailing edge of their own lines, and activity marks before the provider on the second line. Keep group actions on touch and hold. Pack adjacent empty groups together while keeping their labels and actions reachable. Use scaled 16 sp Settings body text and 14 sp secondary text, stack statuses when the column is narrow, and show a single update surface. Float the filled and outlined latest-message pill at the bottom center of the transcript. Select threads through the row’s long-press menu to keep compact status marks separate from touch actions. The Android agents rail shows active or failed agents and unread completions, while Related agents keeps the full list. Remove desktop navigation conveniences from the Android thread menu.

## Reasoning

The owner reported large gaps, small Settings text, a hard cutoff above the composer, and excess items in the agents rail and thread menu.

## Docs

[Android screens](../design/android-screens.md), [Android parity](../design/android-parity.md#android-thread-menu-omissions)
