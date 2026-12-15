//! The browser on the target (P622, P638): a cast's frames go to the window that cast it, never
//! to another window, and `hirdd` is told to stop a cast whose window went away.

mod support;

use hird_protocol::Capability;
use hird_protocol::attach::{self, ConnectionStatus};
use hird_protocol::methods::names;
use hird_protocol::rpc::{ErrorCode, Message};
use serde_json::{Value, json};
use support::{Client, FakeDaemon, Home, wait_until};

fn notes(window: &Client, method: &str) -> Vec<Value> {
    window
        .drain()
        .into_iter()
        .filter_map(|m| match m {
            Message::Notification { method: n, params } if n == attach::names::NOTIFICATION && params["method"] == method => Some(params),
            _ => None,
        })
        .collect()
}

#[test]
fn a_cast_reaches_only_its_window_and_stops_when_the_window_goes() {
    let home = Home::new();
    let daemon = FakeDaemon::new("target");
    daemon.set_features(vec![Capability::TargetBrowser]);
    home.fakes.add(&daemon);
    let hub = home.start();
    let caster = hub.client();
    let target = caster.add_target("target").id;
    caster.wait_status(&target, ConnectionStatus::Connected);
    let other = hub.client();
    let viewport = json!({ "width": 400, "height": 800, "scale": 2.0, "mobile": true, "touch": true });

    caster
        .routed(&target, names::TARGET_BROWSER_CAST, json!({ "cast": "w1-c1", "threadId": "t1", "tab": "tb-1", "viewport": viewport }))
        .expect("cast");
    daemon.originate_notification(names::TARGET_BROWSER_FRAME, json!({ "cast": "w1-c1", "seq": 1, "data": "AAAA", "width": 400, "height": 800 }));
    daemon.originate_notification(names::TARGET_BROWSER_CAST_STATE, json!({ "cast": "w1-c1", "editable": true }));
    let mut got = Vec::new();
    wait_until("the frame at the casting window", || {
        got.extend(notes(&caster, names::TARGET_BROWSER_FRAME));
        !got.is_empty()
    });
    assert_eq!(got[0]["target"], json!(target));
    assert_eq!(got[0]["params"]["seq"], 1);
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert!(notes(&other, names::TARGET_BROWSER_FRAME).is_empty(), "frames go to the casting window only");
    assert!(notes(&other, names::TARGET_BROWSER_CAST_STATE).is_empty());

    // A frame for a cast nobody shows is not relayed, and hirdd is told to stop it.
    daemon.originate_notification(names::TARGET_BROWSER_FRAME, json!({ "cast": "unknown", "seq": 1, "data": "AA", "width": 1, "height": 1 }));
    wait_until("castClosed for the unknown cast", || {
        daemon.notes().iter().any(|(m, p)| m == names::TARGET_BROWSER_CAST_CLOSED && p["cast"] == "unknown")
    });

    // The casting window detaches: its cast stops.
    drop(caster);
    wait_until("castClosed for the window's cast", || {
        daemon.notes().iter().any(|(m, p)| m == names::TARGET_BROWSER_CAST_CLOSED && p["cast"] == "w1-c1")
    });
    daemon.originate_notification(names::TARGET_BROWSER_FRAME, json!({ "cast": "w1-c1", "seq": 2, "data": "AAAA", "width": 400, "height": 800 }));
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert!(notes(&other, names::TARGET_BROWSER_FRAME).is_empty());
}

#[test]
fn an_older_hirdd_is_not_asked_to_cast() {
    let home = Home::new();
    let daemon = FakeDaemon::new("target");
    home.fakes.add(&daemon);
    let hub = home.start();
    let window = hub.client();
    let target = window.add_target("target").id;
    window.wait_status(&target, ConnectionStatus::Connected);
    let error = window
        .routed(&target, names::TARGET_BROWSER_TABS, json!({ "threadId": "t1" }))
        .expect_err("refused");
    assert_eq!(error.code, ErrorCode::CapabilityMissing);
}

#[test]
fn an_older_hirdd_is_not_asked_for_address_suggestions() {
    // It reaches its browsers but predates `targetBrowserSuggest` (P737): refused at the hub,
    // so the window simply has no suggestions.
    let home = Home::new();
    let daemon = FakeDaemon::new("target");
    daemon.set_features(vec![Capability::TargetBrowser]);
    home.fakes.add(&daemon);
    let hub = home.start();
    let window = hub.client();
    let target = window.add_target("target").id;
    window.wait_status(&target, ConnectionStatus::Connected);
    let error = window
        .routed(&target, names::TARGET_BROWSER_SUGGEST, json!({ "threadId": "t1", "text": "dev" }))
        .expect_err("refused");
    assert_eq!(error.code, ErrorCode::CapabilityMissing);
}

fn jpeg_b64(w: u32, h: u32, dot: Option<(u32, u32)>) -> String {
    use base64::Engine;
    let img = image::RgbImage::from_fn(w, h, |x, y| {
        let on = dot.is_some_and(|(dx, dy)| x.abs_diff(dx) < 12 && y.abs_diff(dy) < 12);
        image::Rgb(if on { [10, 10, 10] } else { [220, 220, 220] })
    });
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(img).write_to(&mut out, image::ImageFormat::Jpeg).unwrap();
    base64::engine::general_purpose::STANDARD.encode(out.into_inner())
}

/// The picture a stream carried, decoded as a viewer would: (screen size, changed area).
fn take_picture(window: &Client, stream: hird_protocol::StreamId, decoder: &mut hird_desktop_codec::Decoder) -> ((u16, u16), (u16, u16, u16, u16)) {
    let mut payload = Vec::new();
    loop {
        let (s, bytes) = window.link.recv_data_timeout(std::time::Duration::from_secs(10)).expect("a picture");
        if s != stream {
            continue;
        }
        let end = bytes[0] == hird_protocol::attach::DesktopFrame::TILES_END;
        payload.extend_from_slice(&bytes[1..]);
        if end {
            break;
        }
    }
    let patch = decoder.decode(&payload).expect("a desktop picture");
    ((patch.width, patch.height), (patch.area.left, patch.area.top, patch.area.right, patch.area.bottom))
}

fn png_b64(w: u32, h: u32, dot: Option<(u32, u32)>) -> String {
    use base64::Engine;
    let img = image::RgbImage::from_fn(w, h, |x, y| {
        let on = dot.is_some_and(|(dx, dy)| x.abs_diff(dx) < 12 && y.abs_diff(dy) < 12);
        image::Rgb(if on { [10, 10, 10] } else { [220, 220, 220] })
    });
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(img).write_to(&mut out, image::ImageFormat::Png).unwrap();
    base64::engine::general_purpose::STANDARD.encode(out.into_inner())
}

/// The modes of a picture's groups (0 zstd, 1 XOR, 2 JPEG).
fn picture_modes(window: &Client, stream: hird_protocol::StreamId) -> Vec<u8> {
    let mut payload = Vec::new();
    loop {
        let (s, bytes) = window.link.recv_data_timeout(std::time::Duration::from_secs(10)).expect("a picture");
        if s != stream {
            continue;
        }
        let end = bytes[0] == hird_protocol::attach::DesktopFrame::TILES_END;
        payload.extend_from_slice(&bytes[1..]);
        if end {
            break;
        }
    }
    let (mut at, mut modes) = (6, Vec::new());
    while at + 6 <= payload.len() {
        let (mode, n) = (payload[at], usize::from(payload[at + 1]));
        let len = u32::from_le_bytes(payload[at + 2..at + 6].try_into().unwrap()) as usize;
        modes.push(mode);
        at += 6 + n * 2 + len;
    }
    modes
}

/// A settled page's lossless picture (decision `cast-lossless-at-rest`): the hub asks `hirdd`
/// for it while it draws the cast as pictures, sends what it changes losslessly, and stops
/// asking once the stream goes.
#[test]
fn a_settled_pages_lossless_picture_goes_out_lossless() {
    let home = Home::new();
    let daemon = FakeDaemon::new("target");
    daemon.set_features(vec![Capability::TargetBrowser, Capability::TargetBrowserLossless]);
    home.fakes.add(&daemon);
    let hub = home.start();
    let window = hub.client();
    let target = window.add_target("target").id;
    window.wait_status(&target, ConnectionStatus::Connected);
    let viewport = json!({ "width": 320, "height": 200, "scale": 1.0, "mobile": false, "touch": false });
    window.routed(&target, names::TARGET_BROWSER_CAST, json!({ "cast": "w1-c1", "threadId": "t1", "tab": "tb-1", "viewport": viewport })).expect("cast");
    let opened = window.call(attach::names::TARGET_BROWSER_PICTURES, json!({ "target": target, "cast": "w1-c1" })).expect("pictures");
    let stream: hird_protocol::StreamId = serde_json::from_value(opened["stream"].clone()).unwrap();
    let asked = |on: bool| daemon.target_browser_requests().iter().any(|(m, p)| m == names::TARGET_BROWSER_CAST_LOSSLESS && p["cast"] == "w1-c1" && p["lossless"] == on);
    wait_until("the hub asked for lossless pictures", || asked(true));

    daemon.originate_notification(names::TARGET_BROWSER_FRAME, json!({ "cast": "w1-c1", "seq": 1, "data": jpeg_b64(320, 200, Some((160, 100))), "width": 320, "height": 200 }));
    picture_modes(&window, stream);
    window.call(attach::names::DESKTOP_FRAME_ACK, json!({ "stream": stream })).expect("ack");
    // The same page, lossless: what it changes (the JPEG's noise) goes lossless, never JPEG.
    daemon.originate_notification(names::TARGET_BROWSER_FRAME, json!({ "cast": "w1-c1", "seq": 2, "data": png_b64(320, 200, Some((160, 100))), "width": 320, "height": 200 }));
    let modes = picture_modes(&window, stream);
    assert!(!modes.is_empty() && !modes.contains(&2), "lossless groups only: {modes:?}");

    window.call(attach::names::DESKTOP_HIDE, json!({ "stream": stream })).expect("hide");
    wait_until("the hub stopped asking", || asked(false));
}

#[test]
fn a_cast_can_take_its_pictures_on_the_desktop_picture_path() {
    let home = Home::new();
    let daemon = FakeDaemon::new("target");
    daemon.set_features(vec![Capability::TargetBrowser]);
    home.fakes.add(&daemon);
    let hub = home.start();
    let window = hub.client();
    let target = window.add_target("target").id;
    window.wait_status(&target, ConnectionStatus::Connected);
    let viewport = json!({ "width": 320, "height": 200, "scale": 1.0, "mobile": false, "touch": false });
    window.routed(&target, names::TARGET_BROWSER_CAST, json!({ "cast": "w1-c1", "threadId": "t1", "tab": "tb-1", "viewport": viewport })).expect("cast");
    // Only the window that cast it may take its pictures.
    let other = hub.client();
    let refused = other.call(attach::names::TARGET_BROWSER_PICTURES, json!({ "target": target, "cast": "w1-c1" })).expect_err("not its cast");
    assert_eq!(refused.code, ErrorCode::InvalidParams);
    let opened = window.call(attach::names::TARGET_BROWSER_PICTURES, json!({ "target": target, "cast": "w1-c1" })).expect("pictures");
    let stream: hird_protocol::StreamId = serde_json::from_value(opened["stream"].clone()).unwrap();
    let mut decoder = hird_desktop_codec::Decoder::default();

    // A first frame: the whole screen, as a desktop picture; the hub takes the frame itself.
    daemon.originate_notification(names::TARGET_BROWSER_FRAME, json!({ "cast": "w1-c1", "seq": 1, "data": jpeg_b64(320, 200, None), "width": 320, "height": 200 }));
    assert_eq!(take_picture(&window, stream, &mut decoder), ((320, 200), (0, 0, 320, 200)));
    assert!(notes(&window, names::TARGET_BROWSER_FRAME).is_empty(), "no JPEG frame reaches this window");
    wait_until("the hub acknowledged the frame to hirdd", || {
        daemon.target_browser_requests().iter().any(|(m, p)| m == names::TARGET_BROWSER_FRAME_ACK && p["cast"] == "w1-c1" && p["seq"] == 1)
    });

    // A second picture goes while the first is drawn, and carries only what changed.
    let acked = |seq: u64| daemon.target_browser_requests().iter().any(|(m, p)| m == names::TARGET_BROWSER_FRAME_ACK && p["cast"] == "w1-c1" && p["seq"] == seq);
    daemon.originate_notification(names::TARGET_BROWSER_FRAME, json!({ "cast": "w1-c1", "seq": 2, "data": jpeg_b64(320, 200, Some((160, 100))), "width": 320, "height": 200 }));
    let (size, (l, t, r, b)) = take_picture(&window, stream, &mut decoder);
    assert_eq!(size, (320, 200));
    assert!(l <= 148 && r >= 172 && t <= 88 && b >= 112 && (r - l) <= 192 && (b - t) <= 192, "only the tiles around the change: {l},{t}..{r},{b}");
    wait_until("the hub acknowledged the second frame", || acked(2));

    // A third goes too; with three undrawn a fourth waits for the viewer, yet `hirdd` is
    // acknowledged once the hub has decoded its frame, so the browser captures the next meanwhile.
    daemon.originate_notification(names::TARGET_BROWSER_FRAME, json!({ "cast": "w1-c1", "seq": 3, "data": jpeg_b64(320, 200, Some((40, 40))), "width": 320, "height": 200 }));
    take_picture(&window, stream, &mut decoder);
    wait_until("the hub acknowledged the third frame", || acked(3));
    daemon.originate_notification(names::TARGET_BROWSER_FRAME, json!({ "cast": "w1-c1", "seq": 4, "data": jpeg_b64(320, 200, Some((100, 150))), "width": 320, "height": 200 }));
    wait_until("the fourth frame acknowledged though the viewer is full", || acked(4));
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert!(window.link.try_recv_data().is_none(), "three pictures in flight");
    // A newer frame replaces the screen; the viewer's next picture carries the newest.
    daemon.originate_notification(names::TARGET_BROWSER_FRAME, json!({ "cast": "w1-c1", "seq": 5, "data": jpeg_b64(320, 200, Some((260, 40))), "width": 320, "height": 200 }));
    wait_until("the fifth frame acknowledged", || acked(5));
    window.call(attach::names::DESKTOP_FRAME_ACK, json!({ "stream": stream })).expect("ack");
    let (_, (l, _, r, _)) = take_picture(&window, stream, &mut decoder);
    assert!(r >= 272, "the picture holds the newest frame's change: ..{r}");
    assert!(l <= 112, "and the earlier one's, coalesced: {l}..");

    // Hiding the stream: the cast's frames go back to the window as JPEG frames, as before.
    window.call(attach::names::DESKTOP_HIDE, json!({ "stream": stream })).expect("hide");
    // The window gets the newest frame at once: a still page sends no other.
    let mut newest = Vec::new();
    wait_until("the newest frame at the window", || {
        newest.extend(notes(&window, names::TARGET_BROWSER_FRAME));
        !newest.is_empty()
    });
    assert_eq!(newest[0]["params"]["seq"], 5);
    daemon.originate_notification(names::TARGET_BROWSER_FRAME, json!({ "cast": "w1-c1", "seq": 6, "data": "AAAA", "width": 320, "height": 200 }));
    let mut got = Vec::new();
    wait_until("the JPEG frame at the window again", || {
        got.extend(notes(&window, names::TARGET_BROWSER_FRAME));
        !got.is_empty()
    });
}
