use image::{ExtendedColorType, codecs::jpeg::JpegEncoder};
use std::time::{Duration, Instant};
use zstd::bulk::Compressor;

use super::{Error, FULL, GROUP, Grid, JPEG, MAX_DATA, MAX_PAYLOAD, Rect, SIDE, TILE_BYTES, XOR};

/// Sender state for one viewer. The second field: lean pictures (a slow link, decision
/// `cast-slow-link`); the third: the bytes a refinement may take.
#[derive(Default, Debug)]
pub struct Encoder(Grid, bool, Option<usize>, Option<Rect>);

/// JPEG quality of a tile: the usual, and lean (a slow link, where pictures in motion should be
/// cheap; refinement makes them exact once the screen is still).
const QUALITY: u8 = 70;
/// Tiles one refinement may cover.
const REFINE_TILES: usize = 8;
const LEAN_QUALITY: u8 = 45;

impl Encoder {
    /// On a slow link, any tile that is not a tiny change goes as a lower-quality JPEG while the
    /// screen moves; refinement still makes it exact once it is still (decision `cast-slow-link`).
    pub fn set_lean(&mut self, lean: bool) {
        self.1 = lean;
    }

    /// A refinement stops adding tiles once their estimated size would pass `bytes` (it always
    /// takes one): text tiles are small, image tiles are not (decision `cast-slow-link`).
    pub fn set_refine_budget(&mut self, bytes: Option<usize>) {
        self.2 = bytes;
    }

    /// What the last refinement left out for its budget: the rows of its area from the first
    /// tile it did not take (those it took come back unchanged and are skipped).
    pub fn rest(&self) -> Option<Rect> {
        self.3
    }

    /// Approximate tiles to refresh losslessly: the first, and those right of it in its row
    /// up to [REFINE_TILES] in all (at most 128 KiB of input). A row of text comes back exact
    /// in one picture rather than a tile at a time.
    pub fn refinement(&self) -> Option<Rect> {
        self.quiet_refinement(None, REFINE_TILES)
    }

    /// As [Encoder::refinement], but only tiles unchanged since `quiet_since` (a video or a
    /// spinner keeps changing; the text beside it does not), and at most `max` of them.
    pub fn quiet_refinement(&self, quiet_since: Option<Instant>, max: usize) -> Option<Rect> {
        let grid = &self.0;
        let quiet = |t: &super::Tile| !t.exact && quiet_since.is_none_or(|q| t.changed.is_none_or(|c| c <= q));
        let first = grid.tiles.iter().position(quiet)?;
        let cols = usize::from(grid.screen.right.div_ceil(SIDE)).max(1);
        let row_end = (first / cols + 1) * cols;
        let mut last = first;
        for id in first..row_end.min(grid.tiles.len()).min(first + max.clamp(1, REFINE_TILES)) {
            let tile = &grid.tiles[id];
            if quiet(tile) {
                last = id;
            } else if !tile.exact {
                // A changing tile is not refined: the run ends before it.
                break;
            }
        }
        let (a, b) = (grid.rect(u16::try_from(first).ok()?), grid.rect(u16::try_from(last).ok()?));
        Some(Rect { left: a.left, top: a.top, right: b.right, bottom: a.bottom })
    }

    /// When the next approximate tile will have been unchanged for `quiet`, if any is left.
    pub fn refine_at(&self, quiet: Duration) -> Option<Instant> {
        self.0.tiles.iter().filter(|t| !t.exact && !t.pixels.is_empty())
            .map(|t| t.changed.map_or_else(Instant::now, |c| c + quiet)).min()
    }

    /// Supply the whole screen on start and resize, otherwise an aligned crop
    /// with tightly packed RGBA rows. Returns None if no tiles need sending.
    /// Refinement forces lossless cover even for unchanged approximate tiles.
    pub fn encode(
        &mut self,
        width: u16,
        height: u16,
        area: Rect,
        rgba: &[u8],
        refine: bool,
    ) -> Result<Option<Vec<u8>>, Error> {
        let (lean, budget) = (self.1, self.2);
        self.3 = None;
        let mut spent = 0usize;
        let grid = &mut self.0;
        let reset = grid.reset(width, height)?;
        if (reset && area != grid.screen)
            || area.align(width, height) != area
            || area == Rect::default()
            || rgba.len() != area.bytes()
        {
            if reset {
                *grid = Grid::default();
            }
            return Err(Error::Crop);
        }
        let mut output = Vec::new();
        output.extend(width.to_le_bytes());
        output.extend(height.to_le_bytes());
        output.extend([0, 0]);
        let mut count = 0u16;
        let mut compressor = Compressor::new(1).map_err(|_| Error::Compression)?;
        let mut trial = Vec::with_capacity(zstd::compress_bound(TILE_BYTES));
        let mut source = Vec::with_capacity(TILE_BYTES);
        let mut delta = Vec::with_capacity(TILE_BYTES);
        let mut sample = Vec::with_capacity(TILE_BYTES / 4);
        let mut batches = [Batch::new(FULL), Batch::new(XOR), Batch::new(JPEG)];

        for id in area.ids(width) {
            let rect = grid.rect(id);
            let tile = &mut grid.tiles[usize::from(id)];
            source.clear();
            for start in area.offsets(rect) {
                source.extend_from_slice(&rgba[start..start + rect.stride()]);
            }
            if source == tile.pixels && (!refine || tile.exact) {
                continue;
            }

            // At most two quarter-tile probes, never a trial JPEG. A tiny
            // delta wins immediately. Otherwise even an exact tile can be
            // replaced (e.g. the first wallpaper after an all-black frame).
            let mut estimate = |bytes: &[u8]| -> Result<usize, Error> {
                sample.clear();
                for block in bytes.chunks(1024) {
                    sample.extend_from_slice(&block[..block.len().min(256)]);
                }
                trial.clear();
                compressor
                    .compress_to_buffer(&sample, &mut trial)
                    .map_err(|_| Error::Compression)
            };
            // Estimate the number of repeated words for flat fills and text.
            // Avoid JPEG around glyph edges even if they are expensive.
            let runs = |data: &[u8]| data.chunks_exact(64).filter(|s| s[..4] == s[4..8]).count();
            let plain_runs = runs(&source);
            let flat = plain_runs * 100 > (source.len() / 64) * 55;
            let xor = if tile.exact {
                delta.clear();
                delta.extend(source.iter().zip(&tile.pixels).map(|(a, b)| a ^ b));
                if flat {
                    if runs(&delta) + 3 >= plain_runs {
                        0
                    } else {
                        usize::MAX
                    }
                } else {
                    estimate(&delta)?
                }
            } else {
                usize::MAX
            };
            // The probes compress a quarter of the tile: four times that is its estimated size.
            let (mode, cost) = if xor < 128 {
                (XOR, xor.saturating_mul(4))
            } else {
                let plain = estimate(&source)?;
                if !refine
                    && (lean || xor.min(plain) > if flat { 1152 } else { 640 })
                    && source.len() >= TILE_BYTES / 4
                    && source.as_chunks::<4>().0.iter().all(|p| p[3] == 255)
                {
                    (JPEG, 0)
                } else if xor <= plain {
                    (XOR, xor.saturating_mul(4))
                } else {
                    (FULL, plain.saturating_mul(4))
                }
            };
            if refine && count > 0 && budget.is_some_and(|b| spent.saturating_add(cost) > b) {
                // The rest stays approximate for the next refinement.
                self.3 = Some(Rect { left: area.left, top: rect.top, right: area.right, bottom: area.bottom });
                break;
            }
            spent = spent.saturating_add(cost);
            let batch = &mut batches[usize::from(mode)];
            match batch.mode {
                XOR => batch.data.extend_from_slice(&delta),
                JPEG => batch.push_rgb(rect, &source),
                _ => batch.data.extend_from_slice(&source),
            }
            tile.exact = batch.mode != JPEG;
            if source != tile.pixels {
                tile.changed = Some(Instant::now());
            }
            tile.pixels.clear();
            tile.pixels.extend_from_slice(&source);
            count += 1;
            batch.ids.push(id);
            if batch.ids.len() == GROUP {
                batch.flush(&mut output, &mut compressor, if lean { LEAN_QUALITY } else { QUALITY })?;
            }
        }
        if count == 0 {
            return Ok(None);
        }
        for batch in &mut batches {
            batch.flush(&mut output, &mut compressor, if lean { LEAN_QUALITY } else { QUALITY })?;
        }
        output[4..6].copy_from_slice(&count.to_le_bytes());
        Ok(Some(output))
    }
}

struct Batch {
    mode: u8,
    ids: Vec<u16>,
    data: Vec<u8>,
}

impl Batch {
    fn new(mode: u8) -> Self {
        Self {
            mode,
            ids: Vec::new(),
            data: Vec::new(),
        }
    }

    fn push_rgb(&mut self, rect: Rect, source: &[u8]) {
        let start = self.data.len();
        self.data.resize(start + TILE_BYTES / 4 * 3, 0);
        for (row, dst) in source
            .chunks_exact(rect.stride())
            .zip(self.data[start..].chunks_exact_mut(usize::from(SIDE) * 3))
        {
            for (pixel, rgb) in row
                .as_chunks::<4>()
                .0
                .iter()
                .zip(dst.as_chunks_mut::<3>().0)
            {
                rgb.copy_from_slice(&pixel[..3]);
            }
        }
    }

    fn flush(
        &mut self,
        output: &mut Vec<u8>,
        compressor: &mut Compressor<'_>,
        quality: u8,
    ) -> Result<(), Error> {
        if self.ids.is_empty() {
            return Ok(());
        }
        let count = u8::try_from(self.ids.len()).map_err(|_| Error::Compression)?;
        let bytes = if self.mode == JPEG {
            let mut bytes = Vec::new();
            let side = u32::from(SIDE);
            JpegEncoder::new_with_quality(&mut bytes, quality)
                .encode(
                    &self.data,
                    side,
                    side * u32::from(count),
                    ExtendedColorType::Rgb8,
                )
                .map_err(|_| Error::Compression)?;
            bytes
        } else {
            compressor
                .compress(&self.data)
                .map_err(|_| Error::Compression)?
        };
        if bytes.len() > MAX_DATA * self.ids.len() {
            return Err(Error::Compression);
        }
        let len = u32::try_from(bytes.len()).map_err(|_| Error::Compression)?;
        // Avoid Vec doubling a nearly full maximum-sized picture.
        let additional = 6 + 2 * self.ids.len() + bytes.len();
        if output.capacity() > MAX_PAYLOAD / 2 && additional > output.capacity() - output.len() {
            output.reserve_exact(MAX_PAYLOAD - output.len());
        }
        output.extend([self.mode, count]);
        output.extend(len.to_le_bytes());
        for id in self.ids.drain(..) {
            output.extend(id.to_le_bytes());
        }
        output.extend_from_slice(&bytes);
        self.data.clear();
        Ok(())
    }
}
