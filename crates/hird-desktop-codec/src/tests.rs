use super::*;
use proptest::prelude::*;

fn screen(width: u16, height: u16) -> Rect {
    Rect {
        right: width,
        bottom: height,
        ..Rect::default()
    }
}

fn noise(area: Rect, mut seed: u32) -> Vec<u8> {
    let mut pixels = vec![255; area.bytes()];
    for pixel in pixels.as_chunks_mut::<4>().0 {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        pixel[..3].copy_from_slice(&seed.to_le_bytes()[..3]);
    }
    pixels
}

fn picture(enc: &mut Encoder, area: Rect, pixels: &[u8], refine: bool) -> Vec<u8> {
    enc.encode(area.right, area.bottom, area, pixels, refine)
        .unwrap()
        .unwrap()
}

fn crop(area: Rect, pixels: &[u8], tile: Rect) -> Vec<u8> {
    area.offsets(tile)
        .flat_map(|i| pixels[i..i + tile.stride()].iter().copied())
        .collect()
}

fn apply(area: Rect, pixels: &mut [u8], patch: &Patch) {
    assert_eq!((patch.width, patch.height), (area.right, area.bottom));
    assert_eq!(patch.rgba.len(), patch.area.bytes());
    for (start, row) in area
        .offsets(patch.area)
        .zip(patch.rgba.chunks_exact(patch.area.stride()))
    {
        pixels[start..start + row.len()].copy_from_slice(row);
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    #[test]
    fn lossless_round_trip(width in 1..190u16, height in 1..147u16, seed in any::<u32>(),
                           edits in prop::collection::vec((any::<u16>(), any::<u16>(), any::<u8>()), 1..12)) {
        let mut enc = Encoder::default();
        let mut dec = Decoder::default();
        let area = screen(width, height);
        let mut source = noise(area, seed);
        let mut display = dec.decode(&picture(&mut enc, area, &source, true)).unwrap().rgba;
        prop_assert_eq!(&display, &source);
        for (x, y, byte) in edits {
            let index = usize::from(y % height) * area.stride() + 4 * usize::from(x % width);
            source[index] ^= byte | 1;
            let payload = picture(&mut enc, area, &source, false);
            prop_assert_eq!(payload[6], XOR);
            prop_assert_eq!(payload[7], 1);
            apply(area, &mut display, &dec.decode(&payload).unwrap());
            prop_assert_eq!(&display, &source);
        }
        prop_assert!(enc.encode(width, height, area, &source, false).unwrap().is_none());
    }

    #[test]
    fn only_lossless_cover_enables_delta(seed in 1..u32::MAX, offset in 0..4096usize) {
        let area = screen(64, 64);
        let mut enc = Encoder::default();
        let mut dec = Decoder::default();
        let mut source = noise(area, seed);
        let initial = picture(&mut enc, area, &source, false);
        prop_assert_eq!(initial[6], JPEG);
        let patch = dec.decode(&initial).unwrap();
        prop_assert!(patch.rgba.as_chunks::<4>().0.iter().all(|p| p[3] == 255));
        prop_assert!(enc.encode(64, 64, area, &source, false).unwrap().is_none());

        source[offset * 4] ^= 1;
        let motion = picture(&mut enc, area, &source, false);
        prop_assert_eq!(motion[6], JPEG);
        dec.decode(&motion).unwrap();
        prop_assert_eq!(enc.refinement(), Some(area));
        let cover = picture(&mut enc, area, &source, true);
        prop_assert_eq!(cover[6], FULL);
        prop_assert_eq!(dec.decode(&cover).unwrap().rgba, &source[..]);
        prop_assert_eq!(enc.refinement(), None);

        source[offset * 4] ^= 1;
        let delta = picture(&mut enc, area, &source, false);
        prop_assert_eq!(delta[6], XOR);
        prop_assert_eq!(dec.decode(&delta).unwrap().rgba, source);

        let mut receiver = Decoder::default();
        prop_assert!(receiver.decode(&delta).is_err());
        receiver.decode(&initial).unwrap();
        prop_assert!(receiver.decode(&delta).is_err());
    }
}

#[test]
fn sparse_patch_preserves_a_lossy_hole_and_refines_latest_pixels() {
    let area = screen(186, 64);
    let mut source = noise(area, 42);
    let mut enc = Encoder::default();
    let mut dec = Decoder::default();
    let mut display = dec
        .decode(&picture(&mut enc, area, &source, false))
        .unwrap()
        .rgba;
    let middle = Rect {
        left: 64,
        ..screen(128, 64)
    };
    let original = crop(area, &display, middle);
    source[0] ^= 1;
    source[700] ^= 1;
    let payload = picture(&mut enc, area, &source, false);
    assert_eq!(&payload[4..8], &[2, 0, JPEG, 2]);
    assert_eq!(&payload[12..16], &[0, 0, 2, 0]);
    let patch = dec.decode(&payload).unwrap();
    assert_eq!(patch.area, area);
    apply(area, &mut display, &patch);
    assert_eq!(crop(area, &display, middle), original);

    source[256] ^= 1;
    let mut rounds = 0;
    while let Some(tile) = enc.refinement() {
        rounds += 1;
        assert!(rounds <= 3 && tile.bytes() <= 8 * TILE_BYTES);
        let payload = enc
            .encode(186, 64, tile, &crop(area, &source, tile), true)
            .unwrap()
            .unwrap();
        apply(area, &mut display, &dec.decode(&payload).unwrap());
    }
    assert_eq!(rounds, 1, "the row's approximate tiles in one refinement");
    assert_eq!(display, source);
}

#[test]
fn mixed_batches_resize_and_transparency() {
    let mut enc = Encoder::default();
    let mut dec = Decoder::default();
    for area in [screen(561, 276), screen(276, 561)] {
        let mut source = noise(area, 42);
        source[3] = 0;
        let initial = picture(&mut enc, area, &source, false);
        let mut display = dec.decode(&initial).unwrap().rgba;
        assert_eq!(&display[..4], &source[..4]);
        source[0] ^= 1;
        source[260] ^= 1;
        apply(
            area,
            &mut display,
            &dec.decode(&picture(&mut enc, area, &source, true)).unwrap(),
        );
        assert_eq!(display, source);
    }
}

#[test]
fn invalid_crops_and_sizes() {
    let mut enc = Encoder::default();
    let area = screen(128, 64);
    for bad in [
        screen(0, 1),
        screen(63, 1),
        screen(8193, 1),
        screen(1, 8193),
    ] {
        assert!(enc.encode(bad.right, bad.bottom, bad, &[], false).is_err());
    }
    assert!(
        Encoder::default()
            .encode(128, 64, screen(64, 64), &vec![0; TILE_BYTES], false)
            .is_err()
    );
    assert_eq!(
        Rect {
            left: 63,
            top: 1,
            ..screen(u16::MAX, 66)
        }
        .align(128, 64),
        area
    );
}

#[test]
fn reject_missing_duplicate_out_of_range_and_bad_lengths() {
    let area = screen(128, 64);
    let valid = picture(&mut Encoder::default(), area, &vec![0; area.bytes()], false);
    for end in 0..valid.len() {
        assert!(Decoder::default().decode(&valid[..end]).is_err());
    }
    for (i, value) in [
        (0, 0),
        (1, 33),
        (4, 1),
        (6, 3),
        (7, 0),
        (7, 33),
        (11, 255),
        (14, 0),
        (14, 2),
    ] {
        let mut bad = valid.clone();
        bad[i] = value;
        assert!(Decoder::default().decode(&bad).is_err());
    }
    let mut trailing = valid.clone();
    trailing.push(0);
    assert!(Decoder::default().decode(&trailing).is_err());
    trailing[8] += 1;
    assert!(Decoder::default().decode(&trailing).is_err());
    let mut oversized = valid[..16].to_vec();
    let compressed = zstd::bulk::compress(&vec![0; area.bytes() + 1], 1).unwrap();
    oversized[8..12].copy_from_slice(&u32::try_from(compressed.len()).unwrap().to_le_bytes());
    oversized.extend(compressed);
    assert!(Decoder::default().decode(&oversized).is_err());
}

#[test]
fn jpeg_must_match_the_group() {
    let area = screen(64, 64);
    let valid = picture(&mut Encoder::default(), area, &noise(area, 42), false);
    let sof = valid.windows(2).position(|w| w == [255, 192]).unwrap();
    for height in [1u16, 65, u16::MAX] {
        let mut bad = valid.clone();
        bad[sof + 5..sof + 7].copy_from_slice(&height.to_be_bytes());
        assert!(Decoder::default().decode(&bad).is_err());
    }
}

#[test]
fn reject_jpeg_with_trailing_image() {
    let area = screen(64, 64);
    let mut payload = picture(&mut Encoder::default(), area, &noise(area, 42), false);
    payload.extend_from_within(14..);
    let length = u32::try_from(payload.len() - 14).unwrap();
    payload[8..12].copy_from_slice(&length.to_le_bytes());
    assert!(Decoder::default().decode(&payload).is_err());
}

#[test]
fn a_resized_receiver_cannot_inherit_even_an_exact_base() {
    let mut enc = Encoder::default();
    let mut dec = Decoder::default();
    let small = screen(64, 64);
    let large = screen(128, 64);
    let mut pixels = vec![255; large.bytes()];
    let first = picture(&mut enc, large, &pixels, false);
    dec.decode(&first).unwrap();
    pixels[0] = 0;
    let mut delta = picture(&mut enc, large, &pixels, false);
    let mut resized = Encoder::default();
    let cover = picture(&mut resized, small, &pixels[..small.bytes()], false);
    dec.decode(&cover).unwrap();
    assert!(dec.decode(&delta).is_err());
    delta[..2].copy_from_slice(&64u16.to_le_bytes());
    dec.decode(&first).unwrap();
    assert!(dec.decode(&delta).is_err());
}

#[test]
fn black_to_wallpaper_can_replace_an_exact_tile_then_recover() {
    let area = screen(64, 64);
    let mut enc = Encoder::default();
    let mut dec = Decoder::default();
    let black = [0, 0, 0, 255].repeat(4096);
    let wallpaper = noise(area, 42);
    let initial = picture(&mut enc, area, &black, false);
    assert_eq!(initial[6], FULL);
    dec.decode(&initial).unwrap();
    let replace = picture(&mut enc, area, &wallpaper, false);
    assert_eq!(replace[6], JPEG);
    dec.decode(&replace).unwrap();
    let revert = picture(&mut enc, area, &black, false);
    assert_eq!(revert[6], FULL);
    assert_eq!(dec.decode(&revert).unwrap().rgba, black);
    dec.decode(&picture(&mut enc, area, &wallpaper, true))
        .unwrap();
    let fill = picture(&mut enc, area, &black, false);
    assert_eq!(fill[6], FULL);
    assert_eq!(dec.decode(&fill).unwrap().rgba, black);
}

/// On a slow link a tile that would go lossless goes as a JPEG while the screen moves, and
/// refinement still makes it exact (decision `cast-slow-link`).
#[test]
fn lean_pictures_go_jpeg_and_refinement_still_makes_them_exact() {
    let area = screen(64, 64);
    let disc = |cx: f32| -> Vec<u8> {
        let mut pixels = Vec::with_capacity(area.bytes());
        for y in 0..64 {
            for x in 0..64 {
                let d = ((x as f32 - cx).hypot(y as f32 - 32.) - 24.).clamp(0., 1.);
                let v = (40. + 215. * d) as u8;
                pixels.extend([v, v, 255, 255]);
            }
        }
        pixels
    };
    let mut usual = Encoder::default();
    picture(&mut usual, area, &disc(30.), false);
    assert_ne!(picture(&mut usual, area, &disc(36.), false)[6], JPEG, "a plain moved disc goes lossless");

    let mut lean = Encoder::default();
    let mut dec = Decoder::default();
    lean.set_lean(true);
    dec.decode(&picture(&mut lean, area, &disc(30.), false)).unwrap();
    let moved = picture(&mut lean, area, &disc(36.), false);
    assert_eq!(moved[6], JPEG, "lean: the same move goes JPEG");
    dec.decode(&moved).unwrap();
    assert!(lean.refinement().is_some(), "the tile is approximate");
    let refined = picture(&mut lean, area, &disc(36.), true);
    assert_ne!(refined[6], JPEG);
    assert_eq!(dec.decode(&refined).unwrap().rgba, disc(36.), "refinement is exact even when lean");
    assert!(lean.refinement().is_none());
}

/// Refinement takes only tiles that stayed unchanged: a tile that keeps changing (a video) is
/// left, and the quiet one beside it is refined (decision `cast-slow-link`).
#[test]
fn refinement_skips_a_changing_tile_and_takes_the_quiet_one() {
    let area = screen(128, 64);
    let mut enc = Encoder::default();
    enc.set_lean(true);
    let a = noise(area, 1);
    picture(&mut enc, area, &a, false);
    let quiet_since = std::time::Instant::now();
    // Only the left tile changes afterwards.
    let mut b = a.clone();
    let left = Rect { right: 64, ..area };
    for start in area.offsets(left) {
        for pixel in b[start..start + left.stride()].as_chunks_mut::<4>().0 {
            pixel[0] ^= 0x55;
        }
    }
    picture(&mut enc, area, &b, false);
    let run = enc.quiet_refinement(Some(quiet_since), 8).unwrap();
    assert_eq!((run.left, run.right), (64, 128), "the quiet right tile only");
    assert_eq!(enc.refinement().map(|r| (r.left, r.right)), Some((0, 128)), "without a quiet time, the first approximate");
}

/// A refinement keeps to its byte budget: image tiles are large, so it takes fewer of them
/// (decision `cast-slow-link`).
#[test]
fn a_refinement_keeps_to_its_byte_budget() {
    let area = screen(256, 64);
    let mut enc = Encoder::default();
    enc.set_lean(true);
    let image = noise(area, 7);
    picture(&mut enc, area, &image, false);
    let run = enc.refinement().unwrap();
    assert_eq!((run.left, run.right), (0, 256), "four approximate tiles in a row");
    enc.set_refine_budget(Some(4096));
    let refined = enc.encode(256, 64, run, &crop(area, &image, run), true).unwrap().unwrap();
    assert_eq!(u16::from_le_bytes([refined[4], refined[5]]), 1, "one noisy tile (~16 KB) fills 4 KB");
    let left = enc.refinement().unwrap();
    assert_eq!(left.left, 64, "the rest waits for the next refinement");
    assert_eq!(enc.rest(), Some(Rect { left: 0, top: 0, right: 256, bottom: 64 }), "its rows are what was left out");
    enc.set_refine_budget(None);
    let all = enc.encode(256, 64, left, &crop(area, &image, left), true).unwrap().unwrap();
    assert_eq!(u16::from_le_bytes([all[4], all[5]]), 3);
    assert!(enc.refinement().is_none());
}
