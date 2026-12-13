use hird_protocol::attach::DesktopFrame;

/// Worker-side decode for either renderer. The payload must fill exactly the
/// announced dirty rectangle. Never size an allocation from zstd metadata.
pub(crate) fn decode(bands: &[Vec<u8>]) -> Option<(DesktopFrame, Vec<u8>)> {
    let (mut header, _) = DesktopFrame::decode(bands.first()?)?;
    if header.width == 0 || header.screen_width > 8192 || header.screen_height > 8192 {
        return None;
    }
    let mut bottom = header.y;
    for (i, band) in bands.iter().enumerate() {
        let (h, _) = DesktopFrame::decode(band)?;
        if h.height == 0 || h.y != bottom || h.x != header.x || h.width != header.width
            || h.screen_width != header.screen_width || h.screen_height != header.screen_height
            || (band[0] == DesktopFrame::KIND_MORE) != (i + 1 < bands.len())
        {
            return None;
        }
        bottom = bottom.checked_add(h.height)?;
    }
    header.height = bottom - header.y;
    let stride = usize::from(header.width) * 4;
    let mut rgba = vec![0; stride * usize::from(header.height)];
    let mut decoder = zstd::bulk::Decompressor::new().ok()?;
    for band in bands {
        let (h, payload) = DesktopFrame::decode(band)?;
        let offset = usize::from(h.y - header.y) * stride;
        let len = usize::from(h.height) * stride;
        if decoder.decompress_to_buffer(payload, &mut rgba[offset..offset + len]).ok()? != len {
            return None;
        }
    }
    Some((header, rgba))
}
#[cfg(test)]
mod frame_tests {
    use super::*;
    #[test]
    fn bands_must_fill_one_contiguous_rectangle() {
        let band = |y, more, value| {
            let mut b = Vec::new();
            DesktopFrame { screen_width: 12, screen_height: 10, x: 3, y, width: 4, height: 2 }.encode_header(&mut b);
            if more {
                b[0] = DesktopFrame::KIND_MORE;
            }
            b.extend(zstd::bulk::compress(&[value; 32], 1).unwrap());
            b
        };
        let top = band(2, true, 1);
        let bottom = band(4, false, 2);
        let (rect, rgba) = decode(&[top.clone(), bottom.clone()]).unwrap();
        assert_eq!((rect.x, rect.y, rect.width, rect.height), (3, 2, 4, 4));
        assert_eq!(rgba, [[1; 32], [2; 32]].concat());
        assert!(decode(std::slice::from_ref(&top)).is_none());
        assert!(decode(&[top.clone(), band(5, false, 2)]).is_none());
        assert!(decode(&[top.clone(), band(3, false, 2)]).is_none());
        let mut shifted = bottom;
        shifted[5] += 1;
        assert!(decode(&[top, shifted]).is_none());
    }

    #[test]
    fn bounded_dirty_region() {
        let mut b = vec![];
        DesktopFrame {
            screen_width: 80,
            screen_height: 60,
            x: 10,
            y: 20,
            width: 2,
            height: 1,
        }
        .encode_header(&mut b);
        b.extend(zstd::bulk::compress(&[0, 0, 0, 255, 1, 2, 3, 255], 1).unwrap());
        let (header, rgba) = decode(std::slice::from_ref(&b)).unwrap();
        assert_eq!([header.width, header.height], [2, 1]);
        assert_eq!(rgba[4..], [1, 2, 3, 255]);
        b[9] = 3;
        assert!(decode(std::slice::from_ref(&b)).is_none());
        b[9] = 1;
        assert!(decode(std::slice::from_ref(&b)).is_none());
    }
}
