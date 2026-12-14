//! P725: the Teams mode setting, the calls grant and ownership renewal.
use super::*;
use attach::DesktopTeamsMode as Mode;

fn set_mode(core: &mut Core, desk: &DesktopRef, mode: Mode) {
    let p = attach::DesktopTeamsModeParams { desktop: desk.clone(), mode };
    let reply = core
        .desktop_request(
            1,
            &hird_protocol::rpc::RpcId::Number(1),
            attach::names::DESKTOP_TEAMS_MODE,
            serde_json::to_value(p).unwrap(),
        )
        .unwrap()
        .unwrap();
    assert_eq!(reply, serde_json::json!({}));
}

fn open_calls(core: &mut Core, desk: &DesktopRef, client: u64, teams_calls: bool) -> attach::DesktopOpenResult {
    let params = attach::DesktopOpenParams {
        desktop: desk.clone(),
        width: 640,
        height: 480,
        scale: None,
        client_pointer: false,
        atomic_pictures: false,
        adaptive_tiles: false,
        teams_relay: true,
        teams_calls,
        desktop_audio: false,
        paced_pictures: false,
    };
    serde_json::from_value(core.desktop_open(client, &params).unwrap()).unwrap()
}

fn entry(core: &mut Core, desk: &DesktopRef) -> (bool, Option<bool>) {
    let e = core.desktops_loaded().entry(desk).unwrap();
    (e.observe_teams, e.teams_calls)
}

fn renew(core: &mut Core, stream: StreamId, generation: u64, nonce: u32) {
    reply(core, stream, generation, Event::Renew(nonce));
}

#[test]
fn calls_need_the_setting_the_offer_and_never_reach_an_older_viewer() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut core, desk, _events) = fixture(tmp.path());
    let _rx = viewer(&mut core, 1);
    // Off by default, advertised to new viewers, absent field means an older hub.
    assert_eq!(entry(&mut core, &desk), (false, Some(false)));
    set_mode(&mut core, &desk, Mode::Calls);
    assert_eq!(entry(&mut core, &desk), (true, Some(true)));
    let mut saved = Desktops::default();
    saved.load(&core.cfg.paths.data_dir);
    assert_eq!(saved.entry(&desk).unwrap().teams_calls, Some(true));

    // A viewer that does not offer calls (an older one included) observes only.
    let legacy = open(&mut core, &desk, 1, true);
    assert!(legacy.relay_stream.is_some() && !legacy.teams_calls);
    core.desktop_disconnect(&desk).unwrap();

    let granted = open_calls(&mut core, &desk, 1, true);
    assert!(granted.relay_stream.is_some() && granted.teams_calls);
    core.desktop_disconnect(&desk).unwrap();

    // Observe mode never confirms calls, even to a viewer offering them.
    set_mode(&mut core, &desk, Mode::Observe);
    let observed = open_calls(&mut core, &desk, 1, true);
    assert!(observed.relay_stream.is_some() && !observed.teams_calls);
    core.desktop_disconnect(&desk).unwrap();

    // Leaving calls before the session starts withdraws the calls grant entirely.
    set_mode(&mut core, &desk, Mode::Calls);
    assert!(open_calls(&mut core, &desk, 1, true).teams_calls);
    set_mode(&mut core, &desk, Mode::Observe);
    assert!(core.desktops.start_relay(&desk).is_none());
    core.desktop_disconnect(&desk).unwrap();

    // The older switch maps onto the mode: off clears calls too.
    set_mode(&mut core, &desk, Mode::Calls);
    observe(&mut core, &desk, false);
    assert_eq!(entry(&mut core, &desk), (false, Some(false)));
    assert!(open_calls(&mut core, &desk, 1, true).relay_stream.is_none());
    core.finish().0.finish().unwrap();
}

#[test]
fn renewal_is_echoed_only_for_the_current_opening_of_a_calls_grant() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut core, desk, _events) = fixture(tmp.path());
    let mut rx = viewer(&mut core, 1);
    set_mode(&mut core, &desk, Mode::Calls);
    let owner = open_calls(&mut core, &desk, 1, true);
    let stream = owner.relay_stream.unwrap();
    let peer = core.desktops.start_relay(&desk).unwrap();
    ready(&mut core, stream);
    // Before any opening there is nothing to own.
    renew(&mut core, stream, 1, 1);
    assert!(rx.try_recv().is_none());
    assert!(peer.try_send(RelayEvent::Opened { channel_id: 9, generation: 1 }));
    core.desktop_pump_relay(&desk);
    assert_eq!(packet(&mut rx, stream).event, Event::Opened);
    reply(&mut core, stream, 1, Event::Ack);

    renew(&mut core, stream, 1, 7);
    assert_eq!(packet(&mut rx, stream), Frame { channel_id: 9, generation: 1, event: Event::Renew(7) });
    reply(&mut core, stream, 1, Event::Ack);
    // A stale generation gets silence, and Renew never reaches the server.
    renew(&mut core, stream, 2, 8);
    assert!(rx.try_recv().is_none());
    assert!(peer.try_recv().is_none());

    // With the window full the echo waits for room instead of revoking the route.
    for _ in 0..WINDOW {
        assert!(peer.try_send(RelayEvent::Message { channel_id: 9, generation: 1, data: vec![5] }));
        core.desktop_pump_relay(&desk);
        assert_eq!(packet(&mut rx, stream).event, Event::Data(vec![5]));
    }
    renew(&mut core, stream, 1, 9);
    assert!(rx.try_recv().is_none());
    assert!(core.desktops.desks[&desk].relay.is_some());
    reply(&mut core, stream, 1, Event::Ack);
    assert_eq!(packet(&mut rx, stream).event, Event::Renew(9));

    // After a viewer-requested close, renewal goes unanswered.
    reply(&mut core, stream, 1, Event::Closed);
    assert!(matches!(peer.try_recv(), Some(RelayCommand::Close { generation: 1, .. })));
    renew(&mut core, stream, 1, 10);
    assert!(rx.try_recv().is_none());
    core.finish().0.finish().unwrap();
}

#[test]
fn renewal_ends_with_the_drivers_grant_and_is_refused_on_observe_grants() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut core, desk, _events) = fixture(tmp.path());
    let mut rx = viewer(&mut core, 1);
    let _other = viewer(&mut core, 2);
    set_mode(&mut core, &desk, Mode::Calls);
    let owner = open_calls(&mut core, &desk, 1, true);
    let stream = owner.relay_stream.unwrap();
    let second = open_calls(&mut core, &desk, 2, true);
    assert!(second.relay_stream.is_none() && !second.teams_calls);
    let peer = core.desktops.start_relay(&desk).unwrap();
    ready(&mut core, stream);
    assert!(peer.try_send(RelayEvent::Opened { channel_id: 9, generation: 1 }));
    core.desktop_pump_relay(&desk);
    assert_eq!(packet(&mut rx, stream).event, Event::Opened);
    // The other viewer takes over driving: the grant is gone and nothing is echoed.
    core.desktop_resize(2, &attach::DesktopResizeParams { stream: second.stream, width: 800, height: 600, scale: None }).unwrap();
    assert!(core.desktops.desks[&desk].relay.is_none());
    while rx.try_recv().is_some() {}
    renew(&mut core, stream, 1, 1);
    assert!(rx.try_recv().is_none());
    core.desktop_disconnect(&desk).unwrap();

    // Renew on an observe-only grant is a protocol error that ends only the relay.
    set_mode(&mut core, &desk, Mode::Observe);
    let observed = open_calls(&mut core, &desk, 1, true);
    let stream = observed.relay_stream.unwrap();
    let peer = core.desktops.start_relay(&desk).unwrap();
    ready(&mut core, stream);
    assert!(peer.try_send(RelayEvent::Opened { channel_id: 9, generation: 1 }));
    core.desktop_pump_relay(&desk);
    renew(&mut core, stream, 1, 1);
    assert!(core.desktops.desks[&desk].relay.is_none());
    assert!(core.desktops.viewers.contains_key(&observed.stream));
    core.finish().0.finish().unwrap();
}

#[test]
fn renewal_is_decided_after_queued_lifecycle_events() {
    for reopen in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let (mut core, desk, _events) = fixture(tmp.path());
        let mut rx = viewer(&mut core, 1);
        set_mode(&mut core, &desk, Mode::Calls);
        let owner = open_calls(&mut core, &desk, 1, true);
        let stream = owner.relay_stream.unwrap();
        let peer = core.desktops.start_relay(&desk).unwrap();
        ready(&mut core, stream);
        assert!(peer.try_send(RelayEvent::Opened { channel_id: 9, generation: 1 }));
        core.desktop_pump_relay(&desk);
        assert_eq!(packet(&mut rx, stream).event, Event::Opened);
        reply(&mut core, stream, 1, Event::Ack);
        // The server closes (and maybe reopens) before the hub's next wake, and the
        // viewer's Renew for the old opening arrives first.
        assert!(peer.try_send(RelayEvent::Closed { channel_id: 9, generation: 1 }));
        if reopen {
            assert!(peer.try_send(RelayEvent::Opened { channel_id: 9, generation: 2 }));
        }
        renew(&mut core, stream, 1, 5);
        assert_eq!(packet(&mut rx, stream), Frame { channel_id: 9, generation: 1, event: Event::Closed });
        if reopen {
            assert_eq!(packet(&mut rx, stream), Frame { channel_id: 9, generation: 2, event: Event::Opened });
        }
        assert!(rx.try_recv().is_none(), "a closed opening was renewed");
        core.finish().0.finish().unwrap();
    }
}
