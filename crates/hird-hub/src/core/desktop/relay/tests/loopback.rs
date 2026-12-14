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
