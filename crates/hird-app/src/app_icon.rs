//! Desktop, tray and installer sizes rendered from installer/linux/hird.svg.

pub(crate) fn rgba(size: u32) -> Vec<u8> {
    let bytes: &[u8] = match size {
        16 => include_bytes!("../assets/icon/16.png"),
        24 => include_bytes!("../assets/icon/24.png"),
        32 => include_bytes!("../assets/icon/32.png"),
        48 => include_bytes!("../assets/icon/48.png"),
        64 => include_bytes!("../assets/icon/64.png"),
        256 => include_bytes!("../assets/icon/256.png"),
        _ => panic!("unsupported application icon size {size}"),
    };
    let mut reader = png::Decoder::new(bytes).read_info().expect("bundled application icon");
    let mut pixels = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut pixels).expect("bundled RGBA pixels");
    debug_assert_eq!((info.width, info.height, info.color_type), (size, size, png::ColorType::Rgba));
    pixels
}

/// The icon with a small red badge on its bottom-right corner: the tray's "some thread needs
/// you" variant (D127), in a red that reads on light and dark taskbars alike.
#[allow(dead_code, reason = "only the Windows tray uses it; build.rs includes this file too")]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "colour channels clamped to 0..=255")]
pub(crate) fn badged(size: u32) -> Vec<u8> {
    const RED: [f32; 3] = [229.0, 72.0, 77.0];
    let mut out = rgba(size);
    let s = size as f32;
    // The badge's centre and radius, and a ring of transparency around it so it reads as a
    // separate mark over the icon.
    let (cx, cy, r, ring) = (0.76 * s, 0.76 * s, 0.24 * s, 0.07 * s);
    for y in 0..size {
        for x in 0..size {
            let d = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt();
            let i = ((y * size + x) * 4) as usize;
            let dot = (r - d + 0.5).clamp(0.0, 1.0);
            let gap = (r + ring - d + 0.5).clamp(0.0, 1.0);
            // Cut the gap out of the icon, then lay the dot over it.
            let under = f32::from(out[i + 3]) * (1.0 - gap);
            let alpha = dot * 255.0 + under * (1.0 - dot);
            for c in 0..3 {
                let base = f32::from(out[i + c]);
                // Return straight RGBA, including at antialiased edges over transparency.
                out[i + c] = if alpha > 0.0 {
                    ((RED[c] * dot * 255.0 + base * under * (1.0 - dot)) / alpha).round().clamp(0.0, 255.0) as u8
                } else { 0 };
            }
            out[i + 3] = alpha.round().clamp(0.0, 255.0) as u8;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn application_icon_is_only_the_transparent_monogram_at_every_size() {
        for size in [16u32, 24, 32, 48, 64, 256] {
            let pixels = rgba(size);
            assert_eq!(pixels.len(), (size * size * 4) as usize);
            let alpha = |x: u32, y: u32| pixels[((y * size + x) * 4 + 3) as usize];
            for (x, y) in [(0, 0), (0, size - 1), (size - 1, 0), (size - 1, size - 1), (size / 2, size / 8)] {
                assert_eq!(alpha(x, y), 0, "{size}px corner or open monogram space");
            }
            assert!(pixels.chunks_exact(4).any(|pixel| pixel[3] == 255));
            assert!(pixels.chunks_exact(4).any(|pixel| (0..255).contains(&pixel[3])));
            let badge = badged(size);
            assert_eq!(badge[3], 0, "notification badge does not add a background");
        }
    }
}
