use hird_protocol::attach::DesktopFrame;

/// Worker-side decode for either renderer. The payload must fill exactly the
/// announced dirty rectangle. Never size an allocation from zstd metadata.
pub(crate) fn decode(bytes: &[u8]) -> Option<(DesktopFrame, Vec<u8>)> {
    let (header, payload) = DesktopFrame::decode(bytes)?;
    let w = usize::from(header.width);
    let h = usize::from(header.height);
    if w == 0 || h == 0 || header.screen_width > 8192 || header.screen_height > 8192 {
        return None;
    }
    let rgba = zstd::bulk::decompress(payload, w * h * 4).ok()?;
    if rgba.len() != w * h * 4 {
        return None;
    }
    Some((header, rgba))
}
#[cfg(test)]
mod frame_tests {
    use super::*;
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
        let (header, rgba) = decode(&b).unwrap();
        assert_eq!([header.width, header.height], [2, 1]);
        assert_eq!(rgba[4..], [1, 2, 3, 255]);
        b[9] = 3;
        assert!(decode(&b).is_none());
        b[9] = 1;
        assert!(decode(&b).is_none());
    }
}
