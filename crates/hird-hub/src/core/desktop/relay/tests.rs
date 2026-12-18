use super::super::Desk;
use super::*;
use crate::attach_writer::{self, Packet};
use crate::core::CoreEvent;
use crate::{HubConfig, HubPaths};
use hird_protocol::{DesktopEndpointKind, DesktopMethod, TargetId};
use std::path::Path;
use std::sync::Arc;
use tokio::sync::mpsc;

struct NoTargets;

impl crate::ConnectorFactory for NoTargets {
    fn connector(&self, _: &crate::settings::TargetDef) -> Result<Arc<dyn hird_transport::Connector>, String> {
        panic!("synthetic desktop must never open a target")
    }
}

/// The real core with empty temporary stores. Stop at the password step and
/// attach the synthetic endpoint in place of starting an RDP session.
fn fixture(root: &Path) -> (Core, DesktopRef, mpsc::UnboundedReceiver<CoreEvent>) {
    let paths = HubPaths::under(root);
    std::fs::create_dir_all(&paths.data_dir).unwrap();
    let stores = crate::worker::Stores {
        cache: crate::cache::Cache::open(&paths.cache_file()).unwrap(),
        drafts: crate::drafts::DraftStore::open(&paths.drafts_file()).unwrap(),
        relay: crate::relay::RelayQueue::open(&paths.relay_file()).unwrap(),
        retention: None,
        project_icons: crate::project_icons::Store::open(&root.join("icons.db")).unwrap(),
        project_listings: Default::default(),
    };
    let (tx, rx) = mpsc::unbounded_channel();
    let worker = crate::worker::Worker::start(stores, tx.clone()).unwrap();
    let pool = crate::pool::Pool::start(1, &tx).unwrap();
    let cfg = HubConfig::new("test", paths, Arc::new(NoTargets));
    let settings = crate::settings::Settings::first_run(false, false);
    let mut core = Core::new(cfg, settings, worker, pool, tx, Default::default());
    let desktop = DesktopRef {
        target: TargetId("fake".into()),
        host: "example.invalid".into(),
        port: 3389,
    };
    let mut d = Desk::new(DesktopEndpointKind::Typed, Default::default());
    d.remembered.saved = true;
    d.remembered.set_pin(DesktopMethod::Nla, "AA".into());
    d.probe = Some(super::super::tests::probe(&[DesktopMethod::Nla], "AA"));
    core.desktops_loaded().desks.insert(desktop.clone(), d);
    (core, desktop, rx)
}

fn viewer(core: &mut Core, client: u64) -> attach_writer::Receiver {
    let (tx, rx) = attach_writer::channel();
    core.handle(CoreEvent::Attached { client, tx, remote: None });
    rx
}

fn observe(core: &mut Core, desk: &DesktopRef, enabled: bool) {
    let p = attach::DesktopObserveTeamsParams {
        desktop: desk.clone(),
        enabled,
    };
    let reply = core
        .desktop_request(
            1,
            &hird_protocol::rpc::RpcId::Number(1),
            attach::names::DESKTOP_OBSERVE_TEAMS,
            serde_json::to_value(p).unwrap(),
        )
        .unwrap()
        .unwrap();
    assert_eq!(reply, serde_json::json!({}));
}

fn open(core: &mut Core, desk: &DesktopRef, client: u64, teams_relay: bool) -> attach::DesktopOpenResult {
    let params = attach::DesktopOpenParams {
        desktop: desk.clone(),
        width: 640,
        height: 480,
        scale: None,
        client_pointer: false,
        time_zone: None,
        atomic_pictures: false,
        adaptive_tiles: false,
        teams_relay,
        teams_calls: false,
        paced_pictures: false,
    };
    serde_json::from_value(core.desktop_open(client, &params).unwrap()).unwrap()
}

#[test]
fn desktop_time_zone_follows_the_initiator_through_sign_in() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut core, desk, _events) = fixture(tmp.path());
    let mut params = serde_json::to_value(&desk).unwrap();
    params["width"] = 640.into();
    params["height"] = 480.into();
    params["timeZone"] = serde_json::json!({"iana": "America/Sao_Paulo", "offsetMinutes": -180});
    let open = |core: &mut Core, client, wire| {
        let p = serde_json::from_value(wire).unwrap();
        core.desktop_open(client, &p).unwrap();
    };

    open(&mut core, 1, params.clone());
    assert_eq!(core.desktops.desks[&desk].state, attach::DesktopState::NeedsPassword);
    params["timeZone"] = serde_json::json!({"iana": "Asia/Kathmandu", "offsetMinutes": 345});
    open(&mut core, 2, params.clone());
    let zone = core.desktops.desks[&desk].time_zone.as_ref().unwrap();
    assert_eq!(zone.iana.as_deref(), Some("America/Sao_Paulo"));
    assert_eq!(zone.offset_minutes, -180);

    core.desktop_disconnect(&desk).unwrap();
    params.as_object_mut().unwrap().remove("timeZone");
    open(&mut core, 2, params);
    assert!(core.desktops.desks[&desk].time_zone.is_none());
}

fn ready(core: &mut Core, stream: StreamId) {
    core.desktop_relay_input(
        1,
        stream,
        Some(Frame {
            channel_id: 0,
            generation: 0,
            event: Event::Ready,
        }),
    );
}

fn reply(core: &mut Core, stream: StreamId, generation: u64, event: Event) {
    core.desktop_relay_input(
        1,
        stream,
        Some(Frame {
            channel_id: 9,
            generation,
            event,
        }),
    );
}

fn packet(rx: &mut attach_writer::Receiver, stream: StreamId) -> Frame {
    let Packet::Realtime(id, bytes, ..) = rx.try_recv().unwrap() else {
        panic!("expected relay packet")
    };
    assert_eq!(id, stream);
    Frame::decode(&bytes).unwrap()
}

#[test]
fn opt_in_requires_both_sides_and_is_checked_again_at_connect() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut core, desk, _events) = fixture(tmp.path());
    let _rx = viewer(&mut core, 1);
    assert!(open(&mut core, &desk, 1, true).relay_stream.is_none());
    observe(&mut core, &desk, true);
    assert!(core.desktops.start_relay(&desk).is_none());
    let mut saved = Desktops::default();
    saved.load(&core.cfg.paths.data_dir);
    assert!(saved.entry(&desk).unwrap().observe_teams);
    core.desktop_disconnect(&desk).unwrap();
    assert!(open(&mut core, &desk, 1, false).relay_stream.is_none());
    core.desktop_disconnect(&desk).unwrap();
    let owner = open(&mut core, &desk, 1, true);
    assert_eq!(owner.relay_stream.unwrap().0, owner.stream.0 | attach::RELAY_STREAM_BIT);
    observe(&mut core, &desk, false);
    assert!(core.desktops.start_relay(&desk).is_none());
    core.finish().0.finish().unwrap();
}

#[test]
fn route_is_exclusive_until_driver_change_hide_or_disconnect() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut core, desk, _events) = fixture(tmp.path());
    let mut other = viewer(&mut core, 2);
    observe(&mut core, &desk, true);
    for reason in 0..5 {
        let mut rx = viewer(&mut core, 1);
        let owner = open(&mut core, &desk, 1, true);
        let stream = owner.relay_stream.unwrap();
        let second = open(&mut core, &desk, 2, true);
        assert!(second.relay_stream.is_none());
        let peer = core.desktops.start_relay(&desk).unwrap();
        observe(&mut core, &desk, false);
        assert!(peer.try_send(RelayEvent::Opened {
            channel_id: 9,
            generation: 1
        }));
        core.desktop_pump_relay(&desk);
        assert!(rx.try_recv().is_none());
        core.desktop_relay_input(2, stream, None);
        ready(&mut core, stream);
        assert_eq!(packet(&mut rx, stream).event, Event::Opened);
        assert!(other.try_recv().is_none());
        let data = Event::Data(vec![7]);
        core.desktop_relay_input(
            2,
            stream,
            Some(Frame {
                channel_id: 9,
                generation: 1,
                event: data.clone(),
            }),
        );
        reply(&mut core, StreamId(second.stream.0 | attach::RELAY_STREAM_BIT), 1, data.clone());
        reply(&mut core, stream, 2, data.clone());
        assert!(peer.try_recv().is_none());
        reply(&mut core, stream, 1, data);
        assert!(matches!(peer.try_recv(), Some(RelayCommand::Send { channel_id: 9, generation: 1, data }) if data == [7]));
        assert!(peer.try_send(RelayEvent::Message {
            channel_id: 9,
            generation: 1,
            data: vec![5]
        }));
        core.desktop_pump_relay(&desk);
        match reason {
            0 => {
                core.desktop_resize(
                    2,
                    &attach::DesktopResizeParams {
                        stream: second.stream,
                        width: 800,
                        height: 600,
                        scale: None,
                    },
                )
                .unwrap();
            }
            1 => core.desktop_hide(owner.stream),
            2 => core.desktops_client_gone(1),
            3 => core.desktops_target_gone(&desk.target),
            _ => {
                core.desktop_disconnect(&desk).unwrap();
            }
        }
        assert!(core.desktops.desks[&desk].relay.is_none());
        // The hub itself closes the opening toward the server, whatever the viewer sends.
        assert!(
            matches!(peer.try_recv(), Some(RelayCommand::Close { channel_id: 9, generation: 1 })),
            "retire path {reason} did not close the opening"
        );
        assert!(peer.try_recv().is_none());
        let mut bytes = Vec::new();
        rx.try_recv().unwrap().encode(&mut bytes).unwrap();
        assert!(bytes.is_empty(), "revoked queued payload reached the wire");
        if reason == 0 {
            assert_eq!(packet(&mut rx, stream).event, Event::Closed);
        }
        core.desktop_disconnect(&desk).unwrap();
        observe(&mut core, &desk, true);
    }
    core.finish().0.finish().unwrap();
}

#[test]
fn eight_unacked_frames_across_openings_revoke_only_the_relay_on_overflow() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut core, desk, _events) = fixture(tmp.path());
    let mut rx = viewer(&mut core, 1);
    observe(&mut core, &desk, true);
    let owner = open(&mut core, &desk, 1, true);
    let stream = owner.relay_stream.unwrap();
    let endpoint = core.desktops.start_relay(&desk).unwrap();
    ready(&mut core, stream);
    for generation in 1..=2 {
        assert!(endpoint.try_send(RelayEvent::Opened { channel_id: 9, generation }));
        core.desktop_pump_relay(&desk);
        assert_eq!(packet(&mut rx, stream).event, Event::Opened);
        if generation == 1 {
            reply(&mut core, stream, generation, Event::Closed);
            assert!(matches!(endpoint.try_recv(), Some(RelayCommand::Close { generation: 1, .. })));
            assert!(endpoint.try_send(RelayEvent::Closed { channel_id: 9, generation }));
            core.desktop_pump_relay(&desk);
            assert_eq!(packet(&mut rx, stream).event, Event::Closed);
            reply(&mut core, stream, generation, Event::Ack);
        }
    }
    // The close for the first opening is still outstanding.
    reply(&mut core, stream, 2, Event::Ack);
    reply(&mut core, stream, 1, Event::Data(vec![1]));
    assert!(endpoint.try_recv().is_none());
    for _ in 2..WINDOW {
        assert!(endpoint.try_send(RelayEvent::Message {
            channel_id: 9,
            generation: 2,
            data: vec![5]
        }));
        core.desktop_pump_relay(&desk);
        assert_eq!(packet(&mut rx, stream).event, Event::Data(vec![5]));
    }
    assert!(endpoint.try_send(RelayEvent::Message {
        channel_id: 9,
        generation: 2,
        data: vec![6]
    }));
    core.desktop_pump_relay(&desk);
    assert!(rx.try_recv().is_none());
    assert!(core.desktops.desks[&desk].relay.is_none());
    assert!(matches!(endpoint.try_recv(), Some(RelayCommand::Close { channel_id: 9, generation: 2 })));
    assert!(endpoint.try_recv().is_none());
    assert!(core.desktops.viewers.contains_key(&owner.stream));
    core.finish().0.finish().unwrap();
}

#[test]
fn protocol_error_closes_the_opening_toward_the_server() {
    let bad = [
        None,
        Some(Event::Opened),
        Some(Event::Oversized(1)),
        // Renew on an observe grant.
        Some(Event::Renew(1)),
    ];
    for event in bad {
        let tmp = tempfile::tempdir().unwrap();
        let (mut core, desk, _events) = fixture(tmp.path());
        let mut rx = viewer(&mut core, 1);
        observe(&mut core, &desk, true);
        let stream = open(&mut core, &desk, 1, true).relay_stream.unwrap();
        let peer = core.desktops.start_relay(&desk).unwrap();
        ready(&mut core, stream);
        assert!(peer.try_send(RelayEvent::Opened { channel_id: 9, generation: 1 }));
        core.desktop_pump_relay(&desk);
        assert_eq!(packet(&mut rx, stream).event, Event::Opened);
        core.desktop_relay_input(1, stream, event.map(|event| Frame { channel_id: 9, generation: 1, event }));
        assert!(core.desktops.desks[&desk].relay.is_none());
        assert!(matches!(peer.try_recv(), Some(RelayCommand::Close { channel_id: 9, generation: 1 })));
        assert!(peer.try_recv().is_none());
        core.finish().0.finish().unwrap();
    }
}

#[test]
fn retiring_a_route_never_closes_twice_or_without_an_opening() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut core, desk, _events) = fixture(tmp.path());
    let mut rx = viewer(&mut core, 1);
    observe(&mut core, &desk, true);
    let owner = open(&mut core, &desk, 1, true);
    let stream = owner.relay_stream.unwrap();
    let peer = core.desktops.start_relay(&desk).unwrap();
    ready(&mut core, stream);
    assert!(peer.try_send(RelayEvent::Opened { channel_id: 9, generation: 1 }));
    core.desktop_pump_relay(&desk);
    assert_eq!(packet(&mut rx, stream).event, Event::Opened);
    // The viewer's own Closed already started the close: retiring adds nothing.
    reply(&mut core, stream, 1, Event::Closed);
    assert!(matches!(peer.try_recv(), Some(RelayCommand::Close { channel_id: 9, generation: 1 })));
    core.desktop_hide(owner.stream);
    assert!(core.desktops.desks[&desk].relay.is_none());
    assert!(peer.try_recv().is_none());
    // A route retired after the server closed has nothing to close.
    core.desktop_disconnect(&desk).unwrap();
    let mut rx = viewer(&mut core, 1);
    let owner = open(&mut core, &desk, 1, true);
    let stream = owner.relay_stream.unwrap();
    let peer = core.desktops.start_relay(&desk).unwrap();
    ready(&mut core, stream);
    assert!(peer.try_send(RelayEvent::Opened { channel_id: 9, generation: 2 }));
    assert!(peer.try_send(RelayEvent::Closed { channel_id: 9, generation: 2 }));
    core.desktop_pump_relay(&desk);
    assert_eq!(packet(&mut rx, stream).event, Event::Opened);
    assert_eq!(packet(&mut rx, stream).event, Event::Closed);
    core.desktop_hide(owner.stream);
    assert!(peer.try_recv().is_none());
    core.finish().0.finish().unwrap();
}

#[test]
fn relay_payload_never_enters_logs_or_diagnostics() {
    const FLAG: &str = "HIRD_RELAY_CAPTURE";
    const SECRET: &[u8] = b"private-relay-marker";
    if std::env::var_os(FLAG).is_none() {
        let name = module_path!().split_once("::").unwrap().1;
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                &format!("{name}::relay_payload_never_enters_logs_or_diagnostics"),
                "--nocapture",
            ])
            .env(FLAG, "1")
            .env("HIRD_HUB_LOG", "1")
            .output()
            .unwrap();
        assert!(out.status.success(), "relay capture child failed");
        let log = String::from_utf8_lossy(&out.stderr);
        assert!(log.contains("captured relay"));
        for stream in [out.stdout, out.stderr] {
            let text = String::from_utf8_lossy(&stream);
            assert!(!text.contains(std::str::from_utf8(SECRET).unwrap()));
            assert!(!text.contains(&format!("{SECRET:?}")[1..]));
        }
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let (mut core, desk, _events) = fixture(tmp.path());
    let mut rx = viewer(&mut core, 1);
    core.settings.hub.diagnostic_telemetry = true;
    core.diagnostics.register(1, core.clients.get_mut(&1).unwrap());
    observe(&mut core, &desk, true);
    let stream = open(&mut core, &desk, 1, true).relay_stream.unwrap();
    let peer = core.desktops.start_relay(&desk).unwrap();
    ready(&mut core, stream);
    assert!(peer.try_send(RelayEvent::Opened {
        channel_id: 9,
        generation: 1
    }));
    assert!(peer.try_send(RelayEvent::Message {
        channel_id: 9,
        generation: 1,
        data: SECRET.to_vec()
    }));
    core.desktop_pump_relay(&desk);
    assert_eq!(packet(&mut rx, stream).event, Event::Opened);
    let sent = rx.try_recv().unwrap();
    let frame = Frame {
        channel_id: 9,
        generation: 1,
        event: Event::Data(SECRET.to_vec()),
    };
    let permit = Arc::new(tokio::sync::Semaphore::new(1)).try_acquire_owned().unwrap();
    let input = CoreEvent::ClientData {
        client: 1,
        stream,
        bytes: crate::core::ClientBytes(frame.encode().unwrap()),
        queued_at: Instant::now(),
        permit: Some(permit),
    };
    crate::core::log(format!("captured relay {sent:?} {input:?} {:?}", core.desktops));
    core.handle(input);
    assert!(matches!(peer.try_recv(), Some(RelayCommand::Send { data, .. }) if data == SECRET));
    let events = core.diagnostics.relay_test_events();
    crate::core::log(format!("{events:?}"));
    for kind in ["desktopRelaySent", "desktopRelayReceived"] {
        assert!(
            events
                .iter()
                .any(|e| e.kind == kind && e.value == SECRET.len() as i64 && e.detail >= 0)
        );
    }
    core.finish().0.finish().unwrap();
}

#[test]
fn stale_command_during_server_reopen_does_not_cancel_the_next_generation() {
    let mut relay = Relay::new(1, StreamId(1), false);
    let (handle, endpoint) = hird_rdp::relay_pair(CHANNEL, attach::MAX_RELAY_MESSAGE);
    relay.handle = Some(handle);
    relay.ready = true;
    assert!(endpoint.try_send(RelayEvent::Opened {
        channel_id: 9,
        generation: 1
    }));
    relay.pump(|_, _, _| Ok(())).unwrap();
    assert!(endpoint.try_send(RelayEvent::Closed {
        channel_id: 9,
        generation: 1
    }));
    assert!(endpoint.try_send(RelayEvent::Opened {
        channel_id: 9,
        generation: 2
    }));
    let command = |generation| Frame {
        channel_id: 9,
        generation,
        event: Event::Data(vec![7]),
    };
    assert!(relay.input(command(1)));
    assert!(endpoint.try_recv().is_none());
    relay.pump(|_, _, _| Ok(())).unwrap();
    assert!(relay.input(command(2)));
    assert!(matches!(endpoint.try_recv(), Some(RelayCommand::Send { generation: 2, .. })));
    // The synthetic worker never drains this burst. Its queue overflow must
    // replace every pending payload with a single close for this generation.
    for _ in 0..32 {
        assert!(relay.input(command(2)));
    }
    assert!(matches!(endpoint.try_recv(), Some(RelayCommand::Close { generation: 2, .. })));
    assert!(endpoint.try_recv().is_none());
}

mod loopback;
mod calls;

#[test]
fn missing_ready_or_stalled_dispatch_ends_only_the_relay() {
    for installed in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let (mut core, desk, _events) = fixture(tmp.path());
        let _rx = viewer(&mut core, 1);
        observe(&mut core, &desk, true);
        let owner = open(&mut core, &desk, 1, true);
        let peer = core.desktops.start_relay(&desk).unwrap();
        if installed {
            ready(&mut core, owner.relay_stream.unwrap());
            core.desktops_tick(Instant::now() + STALL);
        }
        assert!(peer.try_send(RelayEvent::Opened {channel_id: 9, generation: 1}));
        core.desktop_pump_relay(&desk);
        core.desktops_tick(Instant::now() + STALL);
        assert!(matches!(peer.try_recv(), Some(RelayCommand::Close {channel_id: 9, generation: 1})));
        assert!(core.desktops.viewers.contains_key(&owner.stream));
        core.finish().0.finish().unwrap();
    }
}
