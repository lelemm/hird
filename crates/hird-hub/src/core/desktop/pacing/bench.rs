//! cargo test -p hird-hub --lib realtime_picture_latency -- --ignored --nocapture
//! Only the attach transport is real. A synthetic core echoes DATA and applies picture
//! credits. Both endpoints use the same monotonic clock. No RDP, codec or UI work.
#![cfg(unix)]

use super::*;
use crate::{
    client::HubClient,
    core::{ClientBytes, CoreEvent},
};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{Notify, mpsc};

// The shared rig also contains target-side helpers behind hird-app's "hub" feature.
#[allow(unexpected_cfgs, unreachable_pub, missing_debug_implementations)]
#[rustfmt::skip]
#[path = "../../../../../hird-app/tests/support/link.rs"]
mod link;

const PICTURE: StreamId = StreamId(1);
const CREDIT: StreamId = StreamId(0x4000_0001);
const AUDIO: StreamId = StreamId(0x9000_0001);
const CONTROL: StreamId = StreamId(0x8000_0001);
const SIZE: usize = 500 * 1024;

#[derive(Clone, Copy, Debug)]
enum Load {
    Idle,
    Legacy,
    Paced(usize),
    Adaptive,
    AdaptiveWithControl,
}

#[tokio::test]
#[ignore = "wall-clock benchmark with a shaped loopback link"]
async fn realtime_picture_latency() {
    if let Ok(sizes) = std::env::var("HIRD_TEST_WINDOWS") {
        for size in sizes.split(',') {
            let load = match size {
                "adaptive" => Load::Adaptive,
                "idle" => Load::Idle,
                "legacy" => Load::Legacy,
                "mixed" => Load::AdaptiveWithControl,
                _ => Load::Paced(size.parse().unwrap()),
            };
            tokio::time::timeout(Duration::from_secs(90), measure(true, load))
                .await
                .unwrap();
        }
        return;
    }
    for mobile in [false, true] {
        for load in [
            Load::Idle,
            Load::Legacy,
            Load::Paced(4),
            Load::Paced(8),
            Load::Paced(16),
            Load::Adaptive,
        ] {
            tokio::time::timeout(Duration::from_secs(90), measure(mobile, load))
                .await
                .expect("stalled picture or missing echo");
        }
    }
    tokio::time::timeout(
        Duration::from_secs(90),
        measure(true, Load::AdaptiveWithControl),
    )
    .await
    .unwrap();
}

async fn measure(mobile: bool, load: Load) {
    let (events, mut core) = mpsc::unbounded_channel();
    let (writers, _handles) = mpsc::unbounded_channel();
    let wake = Arc::new(Notify::new());
    let reader_wake = wake.clone();
    let connect =
        move |address| HubClient::connect_tcp(address, move || reader_wake.notify_one()).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let proxy;
    let mut client;
    if mobile {
        let socket = dir.path().join("attach");
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        let link = link::Link::start(socket, link::Shape::mobile());
        client = connect(link.address.parse().unwrap());
        proxy = Some(link);
        let (rx, tx) = listener.accept().await.unwrap().0.into_split();
        assert!(crate::server::attach(
            rx,
            tx,
            &events,
            &writers,
            None,
            std::future::pending()
        ));
    } else {
        proxy = None;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        client = connect(listener.local_addr().unwrap());
        let (socket, _) = listener.accept().await.unwrap();
        socket.set_nodelay(true).unwrap();
        let (rx, tx) = socket.into_split();
        assert!(crate::server::attach(
            rx,
            tx,
            &events,
            &writers,
            None,
            std::future::pending()
        ));
    }
    let Some(CoreEvent::Attached { tx, .. }) = core.recv().await else {
        panic!("missing attach")
    };
    let window = match load {
        Load::Paced(kib) => Some(kib),
        Load::Adaptive | Load::AdaptiveWithControl => Some(0),
        _ => None,
    };
    let mut pictures = if let Some(kib) = window {
        let mut pictures = if kib == 0 {
            Pictures::adaptive(PICTURE)
        } else {
            Pictures::new(PICTURE, kib * 1024 / PICTURE_FRAGMENT_BYTES)
        };
        assert!(client.pace_pictures(Some(PICTURE)));
        let Some(CoreEvent::ClientData {
            stream: CREDIT,
            bytes: ClientBytes(bytes),
            ..
        }) = core.recv().await
        else {
            panic!("missing ready")
        };
        pictures.credit(&tx, &bytes);
        Some(pictures)
    } else {
        None
    };

    let up = client.realtime(AUDIO, 128, None);
    let down = tx.realtime(AUDIO, 128, None);
    let (echo, mut echoes) = mpsc::unbounded_channel();
    let control_up = client.realtime(CONTROL, 1, None);
    let control_down = tx.realtime(CONTROL, 1, None);
    let control_echo = echo.clone();
    let _control_guard = client.listen_realtime(CONTROL, move |bytes| {
        control_echo.send((Instant::now(), bytes)).unwrap();
    });
    let _guard = client.listen_realtime(AUDIO, move |bytes| {
        echo.send((Instant::now(), bytes)).unwrap();
    });

    // Insert a single large control packet at 200 ms in the extra mobile trial.
    let control = matches!(load, Load::AdaptiveWithControl).then_some(10);
    let mut control_start = None;
    let mut control_turn = None;
    let mut control_end = None;
    let probe = |sent: &mut Vec<Instant>| {
        let mut bytes = vec![0; 128];
        bytes[..8].copy_from_slice(&u64::try_from(sent.len()).unwrap().to_le_bytes());
        sent.push(Instant::now());
        assert!(up.send(bytes).is_ok());
    };
    let mut sent = Vec::new();
    let mut echoed = Vec::new();
    let mut received = Vec::new();
    let mut flights = Vec::new();
    let picture = vec![4; SIZE]; // One opaque final piece.
    // Loopback finishes too quickly for periodic probes. Repeat one flight at a time
    // and send a probe on submission. On mobile keep sending at 50 Hz independently
    // of the echo, including when the unpaced picture blocks replies for seconds.
    for _ in 0..if mobile { 1 } else { 100 } {
        let mut waiting = !matches!(load, Load::Idle);
        let payload = picture.clone();
        let start = Instant::now();
        if let Some(pictures) = &mut pictures {
            pictures.send(&tx, payload).unwrap();
        } else if waiting {
            tx.opaque_data(PICTURE, payload).unwrap();
        }
        let mut ticks = tokio::time::interval(Duration::from_millis(20));
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        ticks.reset();
        probe(&mut sent);
        let mut probing = mobile;
        while probing
            || waiting
            || received.len() < sent.len()
            || control_start.is_some() && control_end.is_none()
        {
            if control == Some(sent.len()) && control_start.is_none() {
                control_start = Some(Instant::now());
                control_up.send(vec![3; 65536]).unwrap();
            }
            tokio::select! {
                _ = ticks.tick(), if probing => {
                    probe(&mut sent);
                    probing = waiting || sent.len() < 200;
                }
                event = core.recv() => match event {
                    Some(CoreEvent::ClientData { stream: AUDIO, bytes: ClientBytes(bytes), .. }) => {
                        echoed.push(Instant::now());
                        assert!(down.send(bytes).is_ok());
                    }
                    Some(CoreEvent::ClientData { stream: CONTROL, bytes: ClientBytes(bytes), .. }) => {
                        control_turn=Some(Instant::now());
                        assert!(bytes == vec![3;65536]);
                        control_down.send(bytes).unwrap();
                    }
                    Some(CoreEvent::ClientData { stream: CREDIT, bytes: ClientBytes(bytes), .. }) => {
                        pictures.as_mut().unwrap().credit(&tx, &bytes);
                    }
                    other => panic!("unexpected event {other:?}"),
                },
                _ = wake.notified() => {
                    if let Some((stream, bytes)) = client.try_recv_data() {
                        flights.push(start.elapsed());
                        assert!(waiting);
                        assert_eq!(stream, PICTURE);
                        assert!(bytes == picture);
                        waiting = false;
                        probing = false;
                    }
                }
                Some((at, bytes)) = echoes.recv() => {
                    if bytes.len()==65536 {
                        assert!(bytes == vec![3;65536]);
                        control_end=Some(at);
                        continue;
                    }
                    assert_eq!(bytes.len(),128);
                    assert_eq!(u64::from_le_bytes(bytes[..8].try_into().unwrap()), received.len() as u64);
                    received.push(at);
                }
            }
        }
    }
    client.close();
    if let Some(proxy) = proxy {
        proxy.drop_all();
    }

    assert_eq!(received.len(), echoed.len());
    if let Some(a) = control_start {
        let (b, c) = (control_turn.unwrap(), control_end.unwrap());
        eprintln!(
            "64 KiB control up {:.3?}, down {:.3?}, RTT {:.3?}",
            b - a,
            c - b,
            c - a
        );
    }
    let report = |from: &[Instant], to: &[Instant]| {
        let mut times: Vec<_> = from.iter().zip(to).map(|(a, b)| *b - *a).collect();
        times.sort_unstable();
        let p = |pct: usize| times[(pct * times.len()).div_ceil(100) - 1];
        (p(50), p(95))
    };
    let link = if mobile { "mobile" } else { "local" };
    let rtt = report(&sent, &received);
    let mean = flights
        .iter()
        .sum::<Duration>()
        .checked_div(u32::try_from(flights.len()).unwrap());
    eprintln!(
        "{link} {load:?} (KiB), n={}, p50/p95 up {:.3?}, down {:.3?}, RTT {rtt:.3?}, mean 500 KiB picture {mean:.3?}",
        sent.len(),
        report(&sent, &echoed),
        report(&echoed, &received)
    );
    if !mobile && std::env::var_os("CI").is_none() && !matches!(load, Load::Legacy) {
        assert!(rtt.1 <= Duration::from_millis(10), "local p95 {rtt:?}");
    }
}
