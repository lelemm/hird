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
