/// Avoid uploading multiple full-resolution textures for small tiles. The
/// previous draw is a size hint only. Never change aspect or crop an odd row.
/// Pass the projected width in physical pixels before clipping, rounded up.
/// A zero or negative target means no reliable hint yet.
pub fn reduction(width: u32, height: u32, target: i32) -> u32 {
    for d in [4, 2] {
        if target > 0
            && width.is_multiple_of(d)
            && height.is_multiple_of(d)
            && width / d >= target as u32
        {
            return d;
        }
    }
    1
}

/// 2 × 2 box filter, same packed opaque RGBA format in both directions.
/// Input is a validated tightly packed image with even dimensions. Output
/// must have at least one quarter as many bytes. Leaves any tail untouched.
pub fn half(src: &[u8], dest: &mut [u8], width: usize) {
    assert!((2..=1920).contains(&width) && width.is_multiple_of(2));
    let stride = width * 4;
    assert!(src.len().is_multiple_of(stride * 2) && dest.len() >= src.len() / 4);
    for (pair, output) in src
        .chunks_exact(stride * 2)
        .zip(dest.chunks_exact_mut(stride / 2))
    {
        let (top, bottom) = pair.split_at(stride);
        for ((a, b), pixel) in top
            .chunks_exact(8)
            .zip(bottom.chunks_exact(8))
            .zip(output.chunks_exact_mut(4))
        {
            for i in 0..4 {
                let sum =
                    u16::from(a[i]) + u16::from(a[i + 4]) + u16::from(b[i]) + u16::from(b[i + 4]);
                pixel[i] = ((sum + 2) >> 2).to_le_bytes()[0];
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{half, reduction};

    #[test]
    fn preserve_aspect_and_resolution_when_target_or_source_changes() {
        for (target, divisor) in [
            (0, 1),
            (481, 2),
            (480, 4),
            (960, 2),
            (961, 1),
            (1920, 1),
            (2560, 1),
        ] {
            assert_eq!(reduction(1920, 1080, target), divisor);
        }
        assert_eq!(reduction(1080, 1920, 270), 4);
        assert_eq!(reduction(1280, 719, 300), 1);
        assert_eq!(reduction(1279, 720, 300), 1);
        assert_eq!(reduction(1280, 718, 300), 2);
    }

    #[test]
    fn average_four_pixels_per_channel_including_extremes_and_rounding() {
        let block = [
            [0, 255, 128, 255],
            [0, 255, 128, 255],
            [0, 255, 128, 255],
            [0, 255, 128, 255],
            [1, 255, 130, 255],
            [0, 255, 128, 255],
            [2, 255, 129, 255],
            [0, 255, 128, 255],
        ];
        let mut out = [42; 12];
        half(block.as_flattened(), &mut out, 4);
        assert_eq!(out, [0, 255, 129, 255, 1, 255, 128, 255, 42, 42, 42, 42]);

        let mut scratch = vec![0; 4 * 4];
        let white = vec![255; 16 * 4];
        half(&white, &mut scratch, 4);
        half(&scratch, &mut out, 2);
        assert_eq!(out[..4], [255; 4]);
    }
}
