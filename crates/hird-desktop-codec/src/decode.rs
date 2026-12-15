use zstd::{bulk::Decompressor, zstd_safe};
use zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};
use zune_jpeg::JpegDecoder;

use super::{
    Error, FULL, GROUP, Grid, JPEG, MAX_DATA, MAX_PAYLOAD, Patch, Rect, SIDE, TILE_BYTES, XOR,
};

/// Receiver state for one viewer.
#[derive(Default, Debug)]
pub struct Decoder(Grid);

impl Decoder {
    /// Decode a complete picture. An error invalidates the reference and the
    /// stream must restart with a full cover.
    /// Tiles shown approximately (from a JPEG) and not yet refined.
    pub fn approximate(&self) -> usize {
        self.0.tiles.iter().filter(|t| !t.pixels.is_empty() && !t.exact).count()
    }

    /// As [Decoder::approximate], leaving out the tiles that meet `area` (one that keeps
    /// changing, say).
    pub fn approximate_outside(&self, area: Rect) -> usize {
        let grid = &self.0;
        (0..grid.tiles.len())
            .filter(|&id| {
                let t = &grid.tiles[id];
                let r = grid.rect(u16::try_from(id).unwrap_or(u16::MAX));
                let meets = r.left < area.right && area.left < r.right && r.top < area.bottom && area.top < r.bottom;
                !t.pixels.is_empty() && !t.exact && !meets
            })
            .count()
    }

    pub fn decode(&mut self, payload: &[u8]) -> Result<Patch, Error> {
        let result = self.picture(payload);
        if result.is_err() {
            self.0 = Grid::default();
        }
        result
    }

    fn picture(&mut self, mut input: &[u8]) -> Result<Patch, Error> {
        if input.len() > MAX_PAYLOAD {
            return Err(Error::Picture);
        }
        let width = u16::from_le_bytes(take(&mut input)?);
        let height = u16::from_le_bytes(take(&mut input)?);
        let mut remaining = usize::from(u16::from_le_bytes(take(&mut input)?));
        let grid = &mut self.0;
        let reset = grid.reset(width, height)?;
        if remaining == 0
            || remaining > grid.tiles.len()
            || (reset && remaining != grid.tiles.len())
        {
            return Err(Error::Picture);
        }
        let mut seen = vec![false; grid.tiles.len()];
        let mut area = Rect {
            left: width,
            top: height,
            right: 0,
            bottom: 0,
        };
        let mut decompressor = Decompressor::new().map_err(|_| Error::Picture)?;
        while remaining > 0 {
            let [mode, count] = take(&mut input)?;
            let count = usize::from(count);
            let len = u32::from_le_bytes(take(&mut input)?) as usize;
            if !matches!(mode, FULL | XOR | JPEG)
                || !(1..=GROUP.min(remaining)).contains(&count)
                || len > MAX_DATA * count
            {
                return Err(Error::Picture);
            }
            remaining -= count;
            let mut ids = Vec::with_capacity(count);
            let mut raw = 0;
            for _ in 0..count {
                let id = u16::from_le_bytes(take(&mut input)?);
                let index = usize::from(id);
                if index >= seen.len() || seen[index] || (mode == XOR && !grid.tiles[index].exact) {
                    return Err(Error::Picture);
                }
                seen[index] = true;
                ids.push(id);
                let rect = grid.rect(id);
                raw += rect.bytes();
                area.left = area.left.min(rect.left);
                area.top = area.top.min(rect.top);
                area.right = area.right.max(rect.right);
                area.bottom = area.bottom.max(rect.bottom);
            }
            let bytes = input.split_off(..len).ok_or(Error::Picture)?;
            let pixels = if mode == JPEG {
                jpeg(bytes, count)?
            } else {
                lossless(bytes, raw, &mut decompressor)?
            };
            let mut src = pixels.as_slice();
            for id in ids {
                let rect = grid.rect(id);
                let tile = &mut grid.tiles[usize::from(id)];
                tile.exact = mode != JPEG;
                if mode == JPEG {
                    let padded = src.split_off(..TILE_BYTES).ok_or(Error::Picture)?;
                    tile.pixels.clear();
                    tile.pixels.reserve_exact(rect.bytes());
                    for row in padded
                        .chunks_exact(usize::from(SIDE) * 4)
                        .take(usize::from(rect.bottom - rect.top))
                    {
                        tile.pixels.extend_from_slice(&row[..rect.stride()]);
                    }
                } else {
                    let data = src.split_off(..rect.bytes()).ok_or(Error::Picture)?;
                    if mode == XOR {
                        for (pixel, delta) in tile.pixels.iter_mut().zip(data) {
                            *pixel ^= delta;
                        }
                    } else {
                        tile.pixels.clear();
                        tile.pixels.extend_from_slice(data);
                    }
                }
            }
        }
        if !input.is_empty() {
            return Err(Error::Picture);
        }
        // Include holes from the local display, preserving even lossy pixels
        // byte for byte without depending on the sender's JPEG implementation.
        let mut rgba = vec![0; area.bytes()];
        for id in area.ids(width) {
            let rect = grid.rect(id);
            let pixels = &grid.tiles[usize::from(id)].pixels;
            for (start, row) in area.offsets(rect).zip(pixels.chunks_exact(rect.stride())) {
                rgba[start..start + rect.stride()].copy_from_slice(row);
            }
        }
        Ok(Patch {
            width,
            height,
            area,
            rgba,
        })
    }
}

fn take<const N: usize>(input: &mut &[u8]) -> Result<[u8; N], Error> {
    input
        .split_off(..N)
        .and_then(|s| s.try_into().ok())
        .ok_or(Error::Picture)
}

fn lossless(
    bytes: &[u8],
    expected: usize,
    decoder: &mut Decompressor<'_>,
) -> Result<Vec<u8>, Error> {
    if zstd_safe::find_frame_compressed_size(bytes) != Ok(bytes.len())
        || zstd_safe::get_frame_content_size(bytes).ok() != Some(Some(expected as u64))
    {
        return Err(Error::Picture);
    }
    let mut pixels = vec![0; expected];
    let written = decoder
        .decompress_to_buffer(bytes, &mut pixels[..])
        .map_err(|_| Error::Picture)?;
    if written != expected {
        return Err(Error::Picture);
    }
    Ok(pixels)
}

fn jpeg(bytes: &[u8], count: usize) -> Result<Vec<u8>, Error> {
    // Our encoder emits a single baseline image with no embedded thumbnails.
    let body = bytes.strip_suffix(&[0xff, 0xd9]).ok_or(Error::Picture)?;
    if body.windows(2).any(|pair| pair == [0xff, 0xd9]) {
        return Err(Error::Picture);
    }
    let width = usize::from(SIDE);
    let height = width * count;
    let options = DecoderOptions::default()
        .set_strict_mode(true)
        .set_max_width(width)
        .set_max_height(height)
        .jpeg_set_max_scans(1)
        .jpeg_set_out_colorspace(ColorSpace::RGBA);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(bytes), options);
    decoder.decode_headers().map_err(|_| Error::Picture)?;
    if decoder.dimensions() != Some((width, height))
        || decoder.input_colorspace() != Some(ColorSpace::YCbCr)
    {
        return Err(Error::Picture);
    }
    let mut pixels = vec![0; TILE_BYTES * count];
    decoder
        .decode_into(&mut pixels)
        .map_err(|_| Error::Picture)?;
    Ok(pixels)
}
