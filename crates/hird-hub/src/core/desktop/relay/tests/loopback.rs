//! Exercise the authenticated attach protocol and the production observer.
//! The only substitute is the RDP worker at its bounded relay interface.
use super::*;
use crate::client::HubClient;
use hird_protocol::rpc::{Message, RpcId};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::sync::Notify;

#[tokio::test]
async fn fake_peer_through_real_attach() {
    tokio::time::timeout(Duration::from_secs(15), run(1))
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "monotonic loopback timing through the production viewer and hub"]
async fn relay_observer_latency() {
    tokio::time::timeout(Duration::from_secs(30), run(200))
        .await
        .unwrap();
}

async fn run(samples: u64) {
    let tmp = tempfile::tempdir().unwrap();
    let (mut core, desk, mut events) = fixture(tmp.path());
    core.settings.hub.diagnostic_telemetry = true;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let wake = Arc::new(Notify::new());
    let signal = wake.clone();
    let mut viewer =
        HubClient::connect_tcp(listener.local_addr().unwrap(), move || signal.notify_one())
            .unwrap();
    let (socket, _) = listener.accept().await.unwrap();
    socket.set_nodelay(true).unwrap();
    let (read, write) = socket.into_split();
    let (writers, _rx) = mpsc::unbounded_channel();
    assert!(crate::server::attach(
        read,
        write,
        &core.tx,
        &writers,
        None,
        std::future::pending()
    ));
    let mut dispatch = Vec::new();
    viewer.phone_link(false, true, &mut dispatch);
    let mut opt = json!(desk);
    opt["enabled"] = true.into();
    let mut open = json!(desk);
    open.as_object_mut().unwrap().extend(json!({"width":800,"height":600,"clientPointer":true,"atomicPictures":true,"adaptiveTiles":true,"pacedPictures":true,"teamsRelay":true}).as_object().unwrap().clone());
    let mut result = Value::Null;
    for (n, (method, params)) in [
        (attach::names::HELLO, json!({"build":"test"})),
        (attach::names::DESKTOP_OBSERVE_TEAMS, opt),
        (attach::names::DESKTOP_OPEN, open),
    ]
    .into_iter()
    .enumerate()
    {
        let id = RpcId::Number(n as i64 + 1);
        viewer
            .send(Message::Request {
                id: id.clone(),
                method: method.into(),
                params,
            })
            .unwrap();
        'reply: loop {
            while let Some(message) = viewer.try_recv() {
                match message {
                    Message::Response {
                        id: returned,
                        result: response,
                    } if returned == id => {
                        result = response;
                        break 'reply;
                    }
                    Message::Error { error, .. } => panic!("request failed: {error:?}"),
                    _ => {}
                }
            }
            tokio::select! {event=events.recv()=>core.handle(event.unwrap()), ()=wake.notified()=>{}}
        }
        if method == attach::names::HELLO {
            assert_eq!(result["desktopTimeZone"], true);
        }
    }
    let opened: attach::DesktopOpenResult = serde_json::from_value(result).unwrap();
    let stream = opened.relay_stream.unwrap();
    assert!(opened.paced_pictures && viewer.pace_pictures(Some(opened.stream)));
    let peer = core.desktops.start_relay(&desk).unwrap();

    // An injected test endpoint exercises the byte return route. It never
    // sends a handshake or claims an engine. Then install the real observer.
    let tx = viewer.realtime(stream, 8, None);
    let send = tx.clone();
    let echo = viewer.listen_realtime(stream, move |bytes| {
        let frame = Frame::decode(&bytes).unwrap();
        if matches!(frame.event, Event::Data(_)) {
            send.send(bytes).unwrap();
        }
        send.send(
            Frame {
                event: Event::Ack,
                ..frame
            }
            .encode()
            .unwrap(),
        )
        .unwrap();
    });
    tx.send(
        Frame {
            channel_id: 0,
            generation: 0,
            event: Event::Ready,
        }
        .encode()
        .unwrap(),
    )
    .unwrap();
    let binary = vec![0, 255, 31, 0, 88];
    let mut elapsed = Vec::new();
    for generation in 1..=samples + 1 {
        let data = if generation == 1 {
            binary.clone()
        } else {
            br#"{"contentType":"scpie","messageName":"VMHello","requestId":3,"version":"1.2.3"}"#
                .to_vec()
        };
        let size = data.len();
        let start = std::time::Instant::now();
        assert!(peer.try_send(RelayEvent::Opened {
            channel_id: 42,
            generation
        }));
        assert!(peer.try_send(RelayEvent::Message {
            channel_id: 42,
            generation,
            data
        }));
        core.desktop_pump_relay(&desk);
        let command = loop {
            core.handle(events.recv().await.unwrap());
            if let Some(cmd) = peer.try_recv() {
                break cmd;
            }
        };
        if generation == 1 {
            assert!(
                matches!(command,RelayCommand::Send{channel_id:42,generation:1,data} if data==binary)
            );
            assert!(peer.try_send(RelayEvent::Closed {
                channel_id: 42,
                generation
            }));
            core.desktop_pump_relay(&desk);
            // Replacing the listener for this synthetic test retires the
            // echo callback without changing ownership on the hub.
            assert!(viewer.start_relay(stream, false));
        } else {
            assert!(matches!(
                command,
                RelayCommand::Close {
                    channel_id: 42,
                    generation: g
                } if g == generation
            ));
            elapsed.push(start.elapsed());
            viewer.phone_link(false, true, &mut dispatch);
            assert!(peer.try_send(RelayEvent::Closed {
                channel_id: 42,
                generation
            }));
            core.desktop_pump_relay(&desk);
            if samples > 1 && generation == samples + 1 {
                elapsed.sort_unstable();
                let p = |n: usize| elapsed[(elapsed.len() * n).div_ceil(100) - 1];
                eprintln!(
                    "loopback opening + {size} byte VMHello to Close, p50 {:?}, p95 {:?}, p99 {:?}",
                    p(50),
                    p(95),
                    p(99)
                );
                if std::env::var_os("CI").is_none() {
                    assert!(p(95) <= Duration::from_millis(10));
                }
            }
            while !viewer
                .relay_view(stream)
                .is_some_and(|v| v.status.contains("1.2.3"))
            {
                wake.notified().await;
            }
        }
    }
    if samples > 1 {
        // This is a bounded ring, so use the retained tail for hub timings.
        let report = |name: &str, mut times: Vec<i64>| {
            times.sort_unstable();
            let p = |n: usize| times[(times.len() * n).div_ceil(100) - 1];
            eprintln!(
                "{name} n={} p50/p95/p99 {}/{}/{} us",
                times.len(),
                p(50),
                p(95),
                p(99)
            );
            if std::env::var_os("CI").is_none() {
                assert!(p(95) <= 5000);
            }
        };
        let events = core.diagnostics.relay_test_events();
        for name in ["desktopRelaySent", "desktopRelayReceived"] {
            report(
                name,
                events
                    .iter()
                    .filter(|e| e.kind == name)
                    .map(|e| e.detail)
                    .collect(),
            );
        }
        report(
            "viewer dispatch",
            dispatch
                .iter()
                .filter(|e| matches!(e.kind, attach::DiagnosticKind::DesktopRelayDispatch))
                .map(|e| e.detail)
                .collect(),
        );
    }
    drop(echo);
    assert!(viewer.try_recv_data().is_none());
    viewer.stop_relay(stream);
    viewer.close();
    core.finish().0.finish().unwrap();
}

const PING: &[u8] = br#"{"contentType":"scpie","messageName":"Ping","requestId":1,"timestamp":42}"#;
const VM_HELLO: &[u8] = br#"{"contentType":"scpie","messageName":"VMHello","requestId":7,"version":"2026.47.1.10"}"#;

/// The viewer's real calls preflight (P726) behind the real attach and hub relay: Ping is
/// answered with Pong, VMHello ends in EngineStartBlocked and one Close reaches the server.
#[tokio::test]
async fn calls_preflight_through_real_attach() {
    tokio::time::timeout(Duration::from_secs(15), run_calls(1, false))
        .await
        .unwrap();
}

/// Withdrawing consent (or hiding) mid-opening drops the viewer's route; its final Closed
/// must still reach the server through the real attach writer.
#[tokio::test]
async fn calls_close_reaches_the_server_when_the_route_stops() {
    tokio::time::timeout(Duration::from_secs(15), run_calls(1, true))
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "monotonic loopback timing of the calls preflight; run on an optimized build"]
async fn relay_calls_latency() {
    tokio::time::timeout(Duration::from_secs(60), run_calls(200, false))
        .await
        .unwrap();
}

/// A viewer behind the real attach with a confirmed calls grant: its relay stream.
async fn calls_viewer(
    core: &mut Core,
    desk: &DesktopRef,
    events: &mut mpsc::UnboundedReceiver<CoreEvent>,
) -> (HubClient, Arc<Notify>, StreamId) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let wake = Arc::new(Notify::new());
    let signal = wake.clone();
    let viewer =
        HubClient::connect_tcp(listener.local_addr().unwrap(), move || signal.notify_one())
            .unwrap();
    let (socket, _) = listener.accept().await.unwrap();
    socket.set_nodelay(true).unwrap();
    let (read, write) = socket.into_split();
    let (writers, _rx) = mpsc::unbounded_channel();
    assert!(crate::server::attach(read, write, &core.tx, &writers, None, std::future::pending()));
    let mut dispatch = Vec::new();
    viewer.phone_link(false, true, &mut dispatch);
    let mut mode = json!(desk);
    mode["mode"] = "calls".into();
    let mut open = json!(desk);
    open.as_object_mut().unwrap().extend(json!({"width":800,"height":600,"clientPointer":true,"atomicPictures":true,"adaptiveTiles":true,"teamsRelay":true,"teamsCalls":true}).as_object().unwrap().clone());
    let mut result = Value::Null;
    for (n, (method, params)) in [
        (attach::names::HELLO, json!({"build":"test"})),
        (attach::names::DESKTOP_TEAMS_MODE, mode),
        (attach::names::DESKTOP_OPEN, open),
    ]
    .into_iter()
    .enumerate()
    {
        let id = RpcId::Number(n as i64 + 1);
        viewer.send(Message::Request { id: id.clone(), method: method.into(), params }).unwrap();
        'reply: loop {
            while let Some(message) = viewer.try_recv() {
                match message {
                    Message::Response { id: returned, result: response } if returned == id => {
                        result = response;
                        break 'reply;
                    }
                    Message::Error { error, .. } => panic!("request failed: {error:?}"),
                    _ => {}
                }
            }
            tokio::select! {event=events.recv()=>core.handle(event.unwrap()), ()=wake.notified()=>{}}
        }
    }
    let opened: attach::DesktopOpenResult = serde_json::from_value(result).unwrap();
    assert!(opened.teams_calls, "the hub confirms the calls grant");
    let stream = opened.relay_stream.unwrap();
    (viewer, wake, stream)
}

async fn run_calls(samples: u64, stop_mid: bool) {
    let tmp = tempfile::tempdir().unwrap();
    let (mut core, desk, mut events) = fixture(tmp.path());
    core.settings.hub.diagnostic_telemetry = true;
    let (mut viewer, wake, stream) = calls_viewer(&mut core, &desk, &mut events).await;
    let mut dispatch = Vec::new();
    let peer = core.desktops.start_relay(&desk).unwrap();
    assert!(viewer.start_relay(stream, true));
    macro_rules! next {
        () => {
            loop {
                if let Some(cmd) = peer.try_recv() {
                    break cmd;
                }
                tokio::select! {event=events.recv()=>core.handle(event.unwrap()), ()=tokio::time::sleep(Duration::from_millis(1))=>core.desktop_pump_relay(&desk)}
            }
        };
    }
    let mut pongs = Vec::new();
    let mut closes = Vec::new();
    for generation in 1..=samples {
        assert!(peer.try_send(RelayEvent::Opened { channel_id: 42, generation }));
        let start = std::time::Instant::now();
        assert!(peer.try_send(RelayEvent::Message { channel_id: 42, generation, data: PING.to_vec() }));
        core.desktop_pump_relay(&desk);
        let pong = next!();
        pongs.push(start.elapsed());
        assert!(
            matches!(&pong, RelayCommand::Send { channel_id: 42, generation: g, data } if *g == generation && std::str::from_utf8(data).unwrap().contains("\"Pong\""))
        );
        if stop_mid {
            // The same path as consent withdrawal, hide and driver change on the viewer.
            viewer.stop_relay(stream);
            let close = next!();
            assert!(matches!(close, RelayCommand::Close { channel_id: 42, generation: g } if g == generation));
            viewer.close();
            core.finish().0.finish().unwrap();
            return;
        }
        let start = std::time::Instant::now();
        assert!(peer.try_send(RelayEvent::Message { channel_id: 42, generation, data: VM_HELLO.to_vec() }));
        core.desktop_pump_relay(&desk);
        let close = next!();
        closes.push(start.elapsed());
        assert!(matches!(close, RelayCommand::Close { channel_id: 42, generation: g } if g == generation));
        assert!(peer.try_send(RelayEvent::Closed { channel_id: 42, generation }));
        core.desktop_pump_relay(&desk);
        while !viewer.relay_view(stream).is_some_and(|v| {
            v.status.contains("EngineStartBlocked") && v.status.contains("later.") && v.trace.is_some()
        }) {
            tokio::select! {event=events.recv()=>core.handle(event.unwrap()), ()=wake.notified()=>{}}
        }
    }
    let view = viewer.relay_view(stream).unwrap();
    assert!(!view.audio_active);
    let trace = view.trace.unwrap();
    assert!(trace.contains("EngineStartBlocked") && trace.contains("engine-start-blocked"), "{trace}");
    assert!(!trace.contains("scpie") && !trace.contains("2026.47"), "{trace}");
    if samples > 1 {
        let report = |name: &str, mut times: Vec<Duration>| {
            times.sort_unstable();
            let p = |n: usize| times[(times.len() * n).div_ceil(100) - 1];
            eprintln!("{name} n={} p50 {:?} p95 {:?} p99 {:?}", times.len(), p(50), p(95), p(99));
            p(95)
        };
        report("loopback Ping to Pong", pongs);
        report("loopback VMHello to Close", closes);
        viewer.phone_link(false, true, &mut dispatch);
        let mut times: Vec<i64> = dispatch
            .iter()
            .filter(|e| matches!(e.kind, attach::DiagnosticKind::DesktopRelayDispatch))
            .map(|e| e.detail)
            .collect();
        times.sort_unstable();
        let p95 = times[(times.len() * 95).div_ceil(100) - 1];
        eprintln!("viewer dispatch with the engine n={} p95 {p95} us", times.len());
        if std::env::var_os("CI").is_none() {
            assert!(p95 <= 5000, "viewer dispatch p95 {p95} us");
        }
    }
    viewer.stop_relay(stream);
    viewer.close();
    core.finish().0.finish().unwrap();
}

/// P725 through the real attach and hub relay: once the hub stops echoing Renew for an
/// opening, the viewer's calls endpoint ends it within its renewal deadline and the
/// server sees one Close for that opening.
#[tokio::test]
async fn calls_renewal_timeout_closes_through_real_attach() {
    use hird_core::desktop_relay::calls::{RENEW_EVERY, RENEW_TIMEOUT};
    tokio::time::timeout(Duration::from_secs(20), async {
        let tmp = tempfile::tempdir().unwrap();
        let (mut core, desk, mut events) = fixture(tmp.path());
        let (mut viewer, wake, stream) = calls_viewer(&mut core, &desk, &mut events).await;
        let peer = core.desktops.start_relay(&desk).unwrap();
        assert!(viewer.start_relay(stream, true));
        assert!(peer.try_send(RelayEvent::Opened { channel_id: 42, generation: 1 }));
        assert!(peer.try_send(RelayEvent::Message { channel_id: 42, generation: 1, data: PING.to_vec() }));
        core.desktop_pump_relay(&desk);
        let echoed = |core: &Core| core.desktops.desks[&desk].relay.as_ref().unwrap().echoed;
        // Ownership is confirmed while the hub echoes: Pong, then at least one echoed Renew.
        let mut pong = false;
        while !pong || echoed(&core) == 0 {
            if let Some(cmd) = peer.try_recv() {
                assert!(matches!(&cmd, RelayCommand::Send { channel_id: 42, generation: 1, data } if std::str::from_utf8(data).unwrap().contains("\"Pong\"")));
                pong = true;
            }
            tokio::select! {event=events.recv()=>core.handle(event.unwrap()), ()=tokio::time::sleep(Duration::from_millis(1))=>core.desktop_pump_relay(&desk)}
        }
        core.desktops.desks.get_mut(&desk).unwrap().relay.as_mut().unwrap().mute_renewals = true;
        let muted = std::time::Instant::now();
        let close = loop {
            if let Some(cmd) = peer.try_recv() {
                break cmd;
            }
            tokio::select! {event=events.recv()=>core.handle(event.unwrap()), ()=tokio::time::sleep(Duration::from_millis(1))=>core.desktop_pump_relay(&desk)}
        };
        let elapsed = muted.elapsed();
        assert!(matches!(close, RelayCommand::Close { channel_id: 42, generation: 1 }));
        // The newest unechoed renewal was sent at most one period before the mute.
        assert!(elapsed >= RENEW_TIMEOUT - RENEW_EVERY, "closed after {elapsed:?}");
        if std::env::var_os("CI").is_none() {
            assert!(elapsed <= RENEW_EVERY + RENEW_TIMEOUT + Duration::from_millis(500), "closed after {elapsed:?}");
        }
        while !viewer.relay_view(stream).is_some_and(|v| v.status.contains("stopped confirming")) {
            tokio::select! {event=events.recv()=>core.handle(event.unwrap()), ()=wake.notified()=>{}}
        }
        assert!(peer.try_recv().is_none());
        viewer.stop_relay(stream);
        viewer.close();
        core.finish().0.finish().unwrap();
    })
    .await
    .unwrap();
}
