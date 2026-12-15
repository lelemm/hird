# cast-slow-link

- **Status:** Proposed
- **Section:** Egui dialog and disclosure review (2026-12-03)

**Proposed (owner's direction through his agent, 2026-12-15).** On a slow link the browser cast's tile pictures (P748) keep up with its JPEG frames. (a) The hub acknowledges each of `hirdd`'s frames once it has decoded it, whatever the viewer is doing: a newer frame replaces one still waiting, and each picture carries the newest screen. Holding the acknowledgement while the viewer was busy made every picture about 120 ms old on 1 Mbit/s; capping it at two or four frames per picture the viewer takes cost 25–60 ms of p50 there (measured), so it is not capped. (b) Three pictures may wait to be drawn, not two. (c) A viewer with paced pictures, on the desktop path too, goes lean when its link's bottleneck carries under about 400 KB/s (until over 600 KB/s), measured with probe trains: a picture's first fragments (up to four) go out together and the spacing of the first and last credits is the bottleneck's time to carry the rest, whatever the route's length or the window (the median of the last eight trains, as jitter stretches some and squeezes others); a long but fast route never goes lean, and the measured rate also bounds the pacing gap so it does not spread a picture over the round trip. Lean applies to motion (a change of four tiles or more): JPEG at quality 45 for any tile in it that is not a tiny delta. A smaller change is never lean and does not postpone refinement, so text beside a blinking caret or a clock still becomes exact; the owner chose a lossless picture at rest for the browser. Measured on 1 Mbit/s, 150–210 ms round trip, median of three runs, p50 / p95 ms, JPEG frames → tile pictures: desktop 1280×800 318 / 362 → 307 / 336 (before: 374 / 470); phone at its own pixels 1080×1700 323 / 368 → 329 / 359 (before: 381 / 457). LAN unchanged. The hub decodes every frame: 11–22% of a core per cast on 1 Mbit/s, 20–33% on a LAN.

## Reasoning

Latency is the owner's first concern for the cast. The JPEG path's link compression reuses unchanged 8×8 blocks across frames; the tile path sends whole 64×64 tiles, so on a slow link its pictures must be cheaper while they move.

## Docs

[11](../11-preview.md#browser-on-the-target), [18](../18-desktop.md)
