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
    // Use two 16-bit lanes per word. The sum of four channels fits
    // in each lane, so rounding cannot carry into the neighbouring lane.
    const CHANNELS: u32 = 0x00ff_00ff;
    let average = |sum: u32| ((sum + 0x0002_0002) >> 2) & CHANNELS;
    for (pair, output) in src
        .chunks_exact(stride * 2)
        .zip(dest.chunks_exact_mut(stride / 2))
    {
        let (top, bottom) = pair.split_at(stride);
        for ((top, bottom), pixel) in top
            .as_chunks::<8>()
            .0
            .iter()
            .zip(bottom.as_chunks::<8>().0)
            .zip(output.as_chunks_mut::<4>().0)
        {
            let top = top.as_chunks::<4>().0;
            let bottom = bottom.as_chunks::<4>().0;
            let [top_left, top_right, bottom_left, bottom_right] =
                [top[0], top[1], bottom[0], bottom[1]].map(u32::from_le_bytes);
            let red_blue = (top_left & CHANNELS)
                + (top_right & CHANNELS)
                + (bottom_left & CHANNELS)
                + (bottom_right & CHANNELS);
            let green_alpha = ((top_left >> 8) & CHANNELS)
                + ((top_right >> 8) & CHANNELS)
                + ((bottom_left >> 8) & CHANNELS)
                + ((bottom_right >> 8) & CHANNELS);
            *pixel = (average(red_blue) | (average(green_alpha) << 8)).to_le_bytes();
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
