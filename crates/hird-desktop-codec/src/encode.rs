use image::{ExtendedColorType, codecs::jpeg::JpegEncoder};
use zstd::bulk::Compressor;

use super::{Error, FULL, GROUP, Grid, JPEG, MAX_DATA, MAX_PAYLOAD, Rect, SIDE, TILE_BYTES, XOR};

/// Sender state for one viewer.
#[derive(Default, Debug)]
pub struct Encoder(Grid);

impl Encoder {
    /// One approximate tile to refresh losslessly (at most 16 KiB of input).
    pub fn refinement(&self) -> Option<Rect> {
        let id = self.0.tiles.iter().position(|t| !t.exact)?;
        Some(self.0.rect(u16::try_from(id).ok()?))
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

            let batch = if tile.exact {
                &mut batches[usize::from(XOR)]
            } else if !refine && photo(&source, &mut compressor, &mut trial)? {
                &mut batches[usize::from(JPEG)]
            } else {
                &mut batches[usize::from(FULL)]
            };
            match batch.mode {
                XOR => batch
                    .data
                    .extend(source.iter().zip(&tile.pixels).map(|(a, b)| a ^ b)),
                JPEG => batch.push_rgb(rect, &source),
                _ => batch.data.extend_from_slice(&source),
            }
            tile.exact = batch.mode != JPEG;
            tile.pixels.clear();
            tile.pixels.extend_from_slice(&source);
            count += 1;
            batch.ids.push(id);
            if batch.ids.len() == GROUP {
                batch.flush(&mut output, &mut compressor)?;
            }
        }
        if count == 0 {
            return Ok(None);
        }
        for batch in &mut batches {
            batch.flush(&mut output, &mut compressor)?;
        }
        output[4..6].copy_from_slice(&count.to_le_bytes());
        Ok(Some(output))
    }
}

// Small edge tiles, transparency, flat fills and compressible glyphs stay exact.
// Reuse one zstd context and trial buffer across the entire picture.
fn photo(
    source: &[u8],
    compressor: &mut Compressor<'_>,
    trial: &mut Vec<u8>,
) -> Result<bool, Error> {
    if source.len() < TILE_BYTES / 4 || source.as_chunks::<4>().0.iter().any(|p| p[3] != 255) {
        return Ok(false);
    }
    trial.clear();
    let size = compressor
        .compress_to_buffer(source, trial)
        .map_err(|_| Error::Compression)?;
    Ok(size > 1536)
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
    ) -> Result<(), Error> {
        if self.ids.is_empty() {
            return Ok(());
        }
        let count = u8::try_from(self.ids.len()).map_err(|_| Error::Compression)?;
        let bytes = if self.mode == JPEG {
            let mut bytes = Vec::new();
            let side = u32::from(SIDE);
            JpegEncoder::new_with_quality(&mut bytes, 70)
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
