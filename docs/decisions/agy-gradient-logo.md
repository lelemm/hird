# AGY logo in its gradient

- **Status:** Decided
- **Source:** Owner (2026-12-16)

The Antigravity (AGY) logo is drawn in its **brand gradient**, on desktop and Android, rather
than in one colour: a blue base, a green → orange → red → pink band over the top that fades out
downward, and a blue core rising up the centre (`crates/hird-app/assets/logos/agy.svg`). This
extends D98 (logos keep their brand colour). The logo's flat colour (teal `#1B9678`) stays as
the colour of AGY's limit bars and as the logo's fallback; a disabled row still draws the logo
in the unavailable colour.

## How

The gradient is data beside the logo table (`logos::paint`), kept in step with the SVG by a
test. Egui evaluates it inside the rasterised mask into a colour texture. The Android client
gets it once, as `logoPaints` in the first frame's design metrics, keyed by the logo's path,
and fills the path with the same gradients as shaders; nothing per row changes.
