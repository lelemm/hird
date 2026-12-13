//! Cursor state is independent of the framebuffer. A session can have a mix of
//! viewers drawing it immediately and older viewers needing it on their tiles.
use crate::Rect;
use ironrdp_graphics::pointer::DecodedPointer;
use std::{
    collections::VecDeque,
    sync::Arc,
    time::{Duration, Instant},
};

#[derive(Debug, Clone, Default)]
pub enum Shape {
    #[default]
    Arrow,
    Hidden,
    Bitmap(Arc<DecodedPointer>),
}

impl PartialEq for Shape {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Arrow, Self::Arrow) | (Self::Hidden, Self::Hidden) => true,
            (Self::Bitmap(a), Self::Bitmap(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Cursor {
    pub position: Option<[u16; 2]>,
    /// The viewer already displaying this position, if any.
    pub source: Option<u32>,
    pub shape: Shape,
}

#[derive(Debug, Default)]
pub struct Pointer {
    pub cursor: Cursor,
    recent: VecDeque<([u16; 2], Instant)>,
}

impl Pointer {
    pub(crate) fn bitmap(&mut self, b: Arc<DecodedPointer>) {
        if !(1..=384).contains(&b.width)
            || !(1..=384).contains(&b.height)
            || b.hotspot_x >= b.width
            || b.hotspot_y >= b.height
            || b.bitmap_data.len() != usize::from(b.width) * usize::from(b.height) * 4
        {
            self.cursor.shape = Shape::Arrow;
            return;
        }
        // Repeated uncached shapes should still cost no bandwidth. Keep the
        // same Arc so per-viewer change detection never needs to scan pixels.
        if let Shape::Bitmap(old) = &self.cursor.shape
            && (Arc::ptr_eq(old, &b)
                || (old.width == b.width
                    && old.height == b.height
                    && old.hotspot_x == b.hotspot_x
                    && old.hotspot_y == b.hotspot_y
                    && old.bitmap_data == b.bitmap_data))
        {
            return;
        }
        self.cursor.shape = Shape::Bitmap(b);
    }

    pub(crate) fn local(&mut self, source: Option<u32>, point: [u16; 2], now: Instant) {
        self.cursor.source = source;
        self.cursor.position = Some(point);
        if self.recent.len() >= 256 {
            self.recent.pop_front();
        }
        self.recent.push_back((point, now));
    }

    pub(crate) fn server(&mut self, point: [u16; 2], now: Instant) {
        // RDP position PDUs carry no input sequence. Ignore even a delayed echo
        // of an earlier move, while accepting warps to other locations at once.
        while self
            .recent
            .front()
            .is_some_and(|(_, t)| now.duration_since(*t) > Duration::from_secs(2))
        {
            self.recent.pop_front();
        }
        if !self.recent.iter().any(|(p, _)| *p == point) {
            self.cursor.source = None;
            self.cursor.position = Some(point);
        }
    }
}

impl Cursor {
    fn origin(&self, bitmap: &DecodedPointer) -> Option<[i32; 2]> {
        let [x, y] = self.position?;
        Some([
            i32::from(x) - i32::from(bitmap.hotspot_x),
            i32::from(y) - i32::from(bitmap.hotspot_y),
        ])
    }

    // Like IronRDP's former software path, only bitmap cursors change legacy pixels.
    pub fn bounds(&self) -> Option<Rect> {
        let Shape::Bitmap(b) = &self.shape else {
            return None;
        };
        let [x, y] = self.origin(b)?;
        let clip = |n: i32| u16::try_from(n.max(0)).unwrap_or(u16::MAX);
        Some(Rect {
            left: clip(x),
            top: clip(y),
            right: clip(x + i32::from(b.width)),
            bottom: clip(y + i32::from(b.height)),
        })
    }

    /// Blend straight-alpha RGBA only into the legacy viewer's private tile.
    pub fn overlay(&self, tile: Rect, rgba: &mut [u8]) {
        let Shape::Bitmap(b) = &self.shape else {
            return;
        };
        let Some([ox, oy]) = self.origin(b) else {
            return;
        };
        let Some(bounds) = self.bounds() else { return };
        for y in tile.top.max(bounds.top)..tile.bottom.min(bounds.bottom) {
            for x in tile.left.max(bounds.left)..tile.right.min(bounds.right) {
                let sx = usize::try_from(i32::from(x) - ox).unwrap_or_default();
                let sy = usize::try_from(i32::from(y) - oy).unwrap_or_default();
                let src = (sy * usize::from(b.width) + sx) * 4;
                let dst = (usize::from(y - tile.top) * usize::from(tile.right - tile.left)
                    + usize::from(x - tile.left))
                    * 4;
                let alpha = u16::from(b.bitmap_data[src + 3]);
                for i in 0..3 {
                    let value = u16::from(b.bitmap_data[src + i]) * alpha
                        + u16::from(rgba[dst + i]) * (255 - alpha);
                    rgba[dst + i] = u8::try_from((value + 127) / 255).unwrap_or_default();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_echo_cannot_undo_a_move_but_server_warps_work() {
        let mut p = Pointer::default();
        let now = Instant::now();
        p.local(Some(5), [1, 2], now);
        p.local(Some(5), [3, 4], now);
        p.server([1, 2], now);
        assert_eq!(p.cursor.position, Some([3, 4]));
        assert_eq!(p.cursor.source, Some(5));
        p.server([9, 8], now);
        assert_eq!(p.cursor.position, Some([9, 8]));
        assert_eq!(p.cursor.source, None);
        p.server([1, 2], now + Duration::from_secs(3));
        assert_eq!(p.cursor.position, Some([1, 2]));
    }

    #[test]
    fn repeated_bitmaps_share_the_same_shape_and_bad_hotspots_fall_back() {
        let mut p = Pointer::default();
        let bitmap = |hotspot_x| {
            Arc::new(DecodedPointer {
                width: 1,
                height: 1,
                hotspot_x,
                hotspot_y: 0,
                bitmap_data: vec![255; 4],
            })
        };
        p.bitmap(bitmap(0));
        let first = p.cursor.shape.clone();
        assert!(matches!(&first, Shape::Bitmap(_)));
        p.bitmap(bitmap(0));
        assert_eq!(first, p.cursor.shape);
        p.bitmap(bitmap(1));
        assert_eq!(p.cursor.shape, Shape::Arrow);
    }

    #[test]
    fn legacy_overlay_clips_at_hotspot_and_blends_alpha() {
        let cursor = Cursor {
            position: Some([0, 1]),
            source: None,
            shape: Shape::Bitmap(Arc::new(DecodedPointer {
                width: 2,
                height: 1,
                hotspot_x: 1,
                hotspot_y: 0,
                bitmap_data: vec![0, 255, 0, 255, 255, 0, 0, 128],
            })),
        };
        let mut tile = [0, 0, 255, 255, 0, 0, 255, 255];
        cursor.overlay(
            Rect {
                left: 0,
                top: 1,
                right: 2,
                bottom: 2,
            },
            &mut tile,
        );
        assert_eq!(tile, [128, 0, 127, 255, 0, 0, 255, 255]);
    }
}
