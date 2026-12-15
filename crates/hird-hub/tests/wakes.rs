//! The hub caches and forwards wake state and gates Stop on the target's feature.
mod support;

use serde_json::json;
use support::{FakeDaemon, Home, fake_daemon::summary, wait_until};
use hird_protocol::{Capability, ThreadWake};
use hird_protocol::attach::{self, ConnectionStatus};
use hird_protocol::methods::names;
use hird_protocol::rpc::{ErrorCode, Message};

#[test]
fn a_pending_wake_reaches_the_cache_and_window_and_stop_reaches_the_target() {
    let home = Home::new();
    let current = FakeDaemon::new("current");
    current.set_features(vec![Capability::ThreadWake]);
    current.add_thread("t1");
    let legacy = FakeDaemon::new("legacy");
    legacy.add_thread("t1");
    home.fakes.add(&current);
    home.fakes.add(&legacy);

    let hub = home.start();
    let c = hub.client();
    let target = c.add_target("current").id;
    let old = c.add_target("legacy").id;
    c.wait_status(&target, ConnectionStatus::Connected);
    c.wait_status(&old, ConnectionStatus::Connected);

    let mut row = summary("t1");
    let wake = ThreadWake {
        id: "wake-1".into(),
        next_fire_at: Some("2026-12-04T17:00:00.000Z".into()),
        remaining: 2,
        total: 3,
        queued: false,
        reason: None,
    };
    row.wake = Some(wake.clone());
    current.originate_notification_thread_updated(&row);
    wait_until("wake notification", || c.drain().iter().any(|msg| {
        matches!(msg, Message::Notification { method, params }
            if method == attach::names::NOTIFICATION && params["method"] == names::THREAD_UPDATED
            && params["params"]["thread"]["wake"] == json!(wake))
    }));
    assert_eq!(home.cache().threads(&target).unwrap()[0].wake, Some(wake));

    let stop = json!({ "threadId": "t1", "wakeId": "wake-1", "opId": "stop-1" });
    assert_eq!(c.routed(&old, names::THREAD_WAKE_STOP, stop.clone()).unwrap_err().code, ErrorCode::CapabilityMissing);
    assert_eq!(c.routed(&target, names::THREAD_WAKE_STOP, stop).unwrap(), json!({}));

    wait_until("wake removed from cache", || {
        home.cache().threads(&target).unwrap().iter().any(|row| row.wake.is_none())
    });
    hub.shutdown();
}
