//! Reconnect through the attach entry point with a fresh daemon probe.

mod support;

use hird_protocol::Capability;
use hird_protocol::attach::{ConnectionStatus, names::*};
use serde_json::json;
use support::{FakeDaemon, Home, wait_until};

#[test]
fn reconnect_probes_a_failed_entry_and_reports_connecting() {
    let home = Home::new();
    let daemon = FakeDaemon::new("target");
    daemon.set_features(vec![Capability::RemoteDesktop]);
    daemon.set_desktop_probe(json!({"reach": "timeout", "methods": [], "reason": "probe timed out"}));
    home.fakes.add(&daemon);
    let hub = home.start();
    let client = hub.client();
    let target = client.add_target("target").id;
    client.wait_status(&target, ConnectionStatus::Connected);
    let desktop = json!({"target": target, "host": "rdp.test", "port": 3389});
    client.call(DESKTOP_ADD, desktop.clone()).unwrap();
    let mut params = desktop;
    params["width"] = json!(800);
    params["height"] = json!(600);

    let opened = client.call(DESKTOP_OPEN, params.clone()).unwrap();
    assert_eq!(opened["desktop"]["state"], "connecting");
    wait_until("failed reachability", || {
        let list = client.call(DESKTOP_LIST, json!({})).unwrap();
        list["desktops"][0]["failure"]["kind"] == "unreachable"
    });
    let before = daemon.desktop_probe_reads();

    // The target now reaches RDP. Refuse the methods so the test requires no real RDP host.
    daemon.set_desktop_probe(json!({"reach": "rdp", "methods": [], "reason": "no supported methods"}));
    let reopened = client.call(DESKTOP_OPEN, params).unwrap();
    assert_eq!(reopened["desktop"]["state"], "connecting");
    wait_until("the new probe's result", || {
        let list = client.call(DESKTOP_LIST, json!({})).unwrap();
        list["desktops"][0]["failure"]["kind"] == "negotiation"
    });
    assert_eq!(daemon.desktop_probe_reads(), before + 1);
}
