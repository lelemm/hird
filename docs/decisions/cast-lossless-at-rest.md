# cast-lossless-at-rest

- **Status:** Proposed
- **Section:** Egui dialog and disclosure review (2026-12-03)

**Proposed (the owner's choice through his agent, 2026-12-15).** A browser cast on the desktop picture path is lossless once its page settles: the hub asks `hirdd` (`targetBrowser/castLossless`, capability `targetBrowserLossless`) while it draws the cast as pictures; once nothing has gone out for 500 ms and nothing is undrawn, `hirdd` sends one PNG of the page as the next frame, and the hub sends the tiles it changes losslessly, in runs within the refinement budget beside any change. The hub compares each JPEG with the previous JPEG, not with its screen, so after the lossless picture a JPEG where only a caret blinked changes only the caret's tile; a window leaving the picture path is sent the last JPEG, never the PNG. One per settle: a repaint of the same page sends nothing, a page that changes again soon after a lossless picture waits twice as long for the next (up to 8 s), and an animation or a video never settles. While moving, pictures stay as they are. Measured on a LAN: capture 32–37 ms, PNG about 15 KB at 1280 × 800 (44–51 ms, 19 KB at 1080 × 1700); the page lossless 0.9 s (1.4 s) after the last move.

## Reasoning

The screencast's JPEG (quality 70) rings around text and icons, and the tile path reproduces it exactly; the owner chose lossless at rest over a higher JPEG quality in motion.

## Docs

[11](../11-preview.md#browser-on-the-target), [03](../03-protocol.md)
