//! One encoder and decoder per viewer on a reliable ordered stream. Deliver
//! every returned picture once, even if new damage has already arrived. Start
//! both ends fresh on reconnect or error. A size change resets the grid.
//!
//! The encoder remembers source pixels, the decoder remembers displayed pixels.
//! These agree only for exact tiles. Even an apparently perfect JPEG cannot be
//! used as a delta base. At idle, take a fresh crop of [Encoder::refinement]
//! and encode with `refine = true` to bring a run of up to eight tiles in a row back to exact.
//!
//! # Picture format
//!
//! All integers are little endian. Width, height and changed tile count (three
//! u16s) precede groups until that count is exhausted. A group contains a mode
//! byte, a tile count byte (1..=32), a u32 compressed byte length, a list of
//! tile IDs (one u16 per tile), then the compressed bytes. IDs are zero-based
//! row-major on a 64×64 grid, unique within the picture. The first picture
//! and a resize must cover the whole grid.
//!
//! * 0 and 1 carry one content-sized zstd frame of consecutive tightly packed RGBA tiles,
//!   clipped at screen edges. Mode 0 replaces pixels, mode 1 XORs them with
//!   the previous exact pixels. Both leave the tile exact.
//! * 2 carries one opaque JPEG, tiles stacked vertically in ID list order,
//!   each padded to 64×64. Discard padding and mark the tiles approximate.
//!
//! Group data is capped at 16,512 bytes per tile including compression overhead.
//! Each endpoint retains one RGBA screen plus tile metadata. A patch may span
//! the full screen, but scratch pixel buffers are bounded by group size.

mod decode;
mod encode;

pub use decode::Decoder;
pub use encode::Encoder;

const SIDE: u16 = 64;
const LIMIT: u16 = 8192;
const TILE_BYTES: usize = 64 * 64 * 4;
const GROUP: usize = 32;
const MAX_DATA: usize = TILE_BYTES + 128;
const FULL: u8 = 0;
const XOR: u8 = 1;
const JPEG: u8 = 2;

/// Maximum picture length, including the worst case of one group per tile.
pub const MAX_PAYLOAD: usize = 6 + 128 * 128 * (8 + MAX_DATA);

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid desktop dimensions, crop or pixel count")]
    Crop,
    #[error("invalid desktop picture")]
    Picture,
    #[error("desktop compression failed")]
    Compression,
}

/// Screen pixel coordinates with exclusive right and bottom edges.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub left: u16,
    pub top: u16,
    pub right: u16,
    pub bottom: u16,
}

impl Rect {
    /// Round damage out to whole tiles, clipping to the screen.
    pub fn align(self, width: u16, height: u16) -> Self {
        if self.left >= self.right.min(width) || self.top >= self.bottom.min(height) {
            return Self::default();
        }
        Self {
            left: self.left / SIDE * SIDE,
            top: self.top / SIDE * SIDE,
            right: self.right.div_ceil(SIDE).saturating_mul(SIDE).min(width),
            bottom: self.bottom.div_ceil(SIDE).saturating_mul(SIDE).min(height),
        }
    }

    fn stride(self) -> usize {
        usize::from(self.right - self.left) * 4
    }

    fn bytes(self) -> usize {
        self.stride() * usize::from(self.bottom - self.top)
    }

    // Byte offsets in a packed crop for the rows of a contained tile.
    fn offsets(self, tile: Rect) -> impl Iterator<Item = usize> {
        (tile.top..tile.bottom).map(move |y| {
            usize::from(y - self.top) * self.stride() + usize::from(tile.left - self.left) * 4
        })
    }

    fn ids(self, width: u16) -> impl Iterator<Item = u16> {
        let cols = width.div_ceil(SIDE);
        (self.top / SIDE..self.bottom.div_ceil(SIDE)).flat_map(move |y| {
            (self.left / SIDE..self.right.div_ceil(SIDE)).map(move |x| y * cols + x)
        })
    }
}

/// A single upload. Width and height describe the screen. RGBA is tightly
/// packed within `area`, including the displayed pixels in any gaps.
#[derive(Debug)]
pub struct Patch {
    pub width: u16,
    pub height: u16,
    pub area: Rect,
    pub rgba: Vec<u8>,
}

#[derive(Default, Debug)]
struct Tile {
    // Empty until first cover.
    pixels: Vec<u8>,
    exact: bool,
    /// When the encoder last sent it changed (encoder only): refinement waits for it to be quiet.
    changed: Option<std::time::Instant>,
}

#[derive(Default, Debug)]
struct Grid {
    screen: Rect,
    tiles: Vec<Tile>,
}

impl Grid {
    fn reset(&mut self, width: u16, height: u16) -> Result<bool, Error> {
        if !(1..=LIMIT).contains(&width) || !(1..=LIMIT).contains(&height) {
            return Err(Error::Crop);
        }
        let screen = Rect {
            right: width,
            bottom: height,
            ..Rect::default()
        };
        if self.screen == screen {
            return Ok(false);
        }
        self.screen = screen;
        self.tiles.clear();
        let count = width.div_ceil(SIDE) * height.div_ceil(SIDE);
        self.tiles.resize_with(count.into(), Tile::default);
        Ok(true)
    }

    fn rect(&self, id: u16) -> Rect {
        let cols = self.screen.right.div_ceil(SIDE);
        let left = id % cols * SIDE;
        let top = id / cols * SIDE;
        Rect {
            left,
            top,
            right: (left + SIDE).min(self.screen.right),
            bottom: (top + SIDE).min(self.screen.bottom),
        }
    }
}

#[cfg(test)]
mod tests;
