//! P629, "Tell me when it finishes": the hub tells the user once when a watched thread's turn
//! has ended and nothing it started is still going, under the rules agent calls obey.
mod support;

use std::time::Duration;

use hird_hub::client::HubClient;
use hird_protocol::attach::{ConnectionStatus, FinishedNotice, names};
use hird_protocol::rpc::Message;
use hird_protocol::{Capability, TargetId, ThreadState, ThreadSummary};
use serde_json::{Value, json};
use support::{BUILD, Client, FakeDaemon, Home, RunningHub, fake_daemon::summary, wait_until};

/// A client of `kind` (`android`, `egui`); a phone subscribes to the request feed, in the
/// background as a phone in a pocket is.
fn client(hub: &RunningHub, kind: &str) -> Client {
    let client = Client { link: HubClient::connect(&hub.socket).unwrap() };
    let background = kind == "android";
    let hello = client.call(names::HELLO, json!({
        "build": BUILD, "messageDevice": {"hostname": kind, "kind": kind}, "background": background, "indexPatches": true,
    })).unwrap();
    assert_eq!(hello["finishNotice"], true, "the hub says it keeps the watch");
    if background {
        client.call(names::NOTIFICATIONS_SUBSCRIBE, json!({})).unwrap();
    }
    client
}

/// The threads' instance (`fake`) as `provider/list` describes it; `call`: it holds voice calls.
fn provider(call: bool) -> Value {
    let mut caps = vec!["threadList"];
    if call {
        caps.push("voiceCall");
    }
    json!({ "instance": "fake", "kind": "fake", "displayName": "Fake", "backend": "sdk", "store": { "key": null },
            "status": "ready", "capabilities": caps, "revision": 1 })
}

fn rig(features: Vec<Capability>) -> (Home, FakeDaemon, RunningHub, Client, TargetId) {
    let call = features.contains(&Capability::VoiceCall);
    rig_with(features, provider(call))
}

fn rig_with(features: Vec<Capability>, instance: Value) -> (Home, FakeDaemon, RunningHub, Client, TargetId) {
    let home = Home::new();
    let daemon = FakeDaemon::new("box");
    daemon.set_features(features);
    daemon.set_providers(vec![instance]);
    daemon.add_thread("t1");
    home.fakes.add(&daemon);
    let hub = home.start();
    let settings = hub.client();
    let target = settings.add_target("box").id;
    settings.wait_status(&target, ConnectionStatus::Connected);
    wait_until("the hub's own sync", || home.cache().threads(&target).is_ok_and(|t| !t.is_empty()));
    (home, daemon, hub, settings, target)
}

fn watch(c: &Client, target: &TargetId, thread: &str, how: Value) -> Value {
    c.call("hub/view/set", json!({"target": target, "threadId": thread, "finishNotice": how})).unwrap()
}

fn row(id: &str, state: ThreadState, parent: Option<String>) -> ThreadSummary {
    let mut s = summary(id);
    s.title = format!("Task {id}");
    s.state = state;
    s.spawned_by = parent.map(|p| serde_json::from_value(json!(p)).unwrap());
    s
}

fn finished(msgs: &[Message]) -> Vec<FinishedNotice> {
    msgs.iter().filter_map(|m| match m {
        Message::Notification { method, params } if method == names::NOTIFICATIONS_FINISHED => serde_json::from_value(params.clone()).ok(),
        _ => None,
    }).collect()
}

fn rings(msgs: &[Message]) -> Vec<Value> {
    msgs.iter().filter_map(|m| match m {
        Message::Notification { method, params } if method == names::AGENT_CALL_INCOMING && params.get("id").is_some() => Some(params.clone()),
        _ => None,
    }).collect()
}

/// Enough hub ticks for a state change to be looked at.
fn settle() {
    std::thread::sleep(Duration::from_millis(400));
}

#[test]
fn notify_reaches_a_phone_in_the_background_once_the_thread_and_its_workers_end() {
    let (_home, d, hub, settings, target) = rig(vec![]);
    d.add_thread("w1");
    let phone = client(&hub, "android");
    let view = watch(&settings, &target, "t1", json!("notify"));
    assert_eq!(view["view"]["finishNotice"], "notify");
    d.originate_notification_thread_updated(&row("t1", ThreadState::Running, None));
    d.originate_notification_thread_updated(&row("w1", ThreadState::Running, Some(format!("{target}/t1"))));
    settle();
    d.originate_notification_thread_updated(&row("t1", ThreadState::Idle, None));
    settle();
    assert!(finished(&phone.drain()).is_empty(), "a worker it started is still running");

    d.originate_notification_thread_updated(&row("w1", ThreadState::Done, Some(format!("{target}/t1"))));
    let mut got = Vec::new();
    wait_until("the finished notice", || { got.extend(phone.drain()); !finished(&got).is_empty() });
    let notices = finished(&got);
    assert_eq!(notices.len(), 1);
    assert_eq!((notices[0].target.clone(), notices[0].thread_id.as_str()), (target.clone(), "t1"));
    assert_eq!(notices[0].title, "Task t1");
    assert_eq!(notices[0].state, ThreadState::Idle);
    assert_eq!(notices[0].target_name.as_deref(), Some("box"));

    // Needing the user is announced by its request, not as finished; once answered and over,
    // it is a new end, told again: the watch stays on.
    d.originate_notification_thread_updated(&row("t1", ThreadState::Running, None));
    d.originate_notification_thread_updated(&row("t1", ThreadState::NeedsAttention, None));
    settle();
    assert!(finished(&phone.drain()).is_empty(), "a thread that needs the user is not finished");
    d.originate_notification_thread_updated(&row("t1", ThreadState::Failed, None));
    let mut got = Vec::new();
    wait_until("the second notice", || { got.extend(phone.drain()); !finished(&got).is_empty() });
    assert_eq!(finished(&got)[0].state, ThreadState::Failed);

    // Turned off: nothing more.
    let view = watch(&settings, &target, "t1", Value::Null);
    assert!(view["view"].get("finishNotice").is_none());
    d.originate_notification_thread_updated(&row("t1", ThreadState::Running, None));
    settle();
    d.originate_notification_thread_updated(&row("t1", ThreadState::Idle, None));
    settle();
    assert!(finished(&phone.drain()).is_empty());
    hub.shutdown();
}

#[test]
fn an_unwatched_thread_and_a_thread_already_idle_are_not_announced() {
    let (_home, d, hub, settings, target) = rig(vec![]);
    d.add_thread("t2");
    let phone = client(&hub, "android");
    // On while idle: nothing at once.
    watch(&settings, &target, "t1", json!("notify"));
    settle();
    d.originate_notification_thread_updated(&row("t2", ThreadState::Running, None));
    settle();
    d.originate_notification_thread_updated(&row("t2", ThreadState::Done, None));
    settle();
    assert!(finished(&phone.drain()).is_empty(), "only the threads the user asked about");
    hub.shutdown();
}

#[test]
fn do_not_disturb_and_desktop_input_hold_the_notice_back() {
    let (_home, d, hub, settings, target) = rig(vec![]);
    let phone = client(&hub, "android");
    let desktop = client(&hub, "egui");
    watch(&settings, &target, "t1", json!("notify"));
    settings.call("hub/settings/update", json!({
        "agentCallQuietPeriods": [{"startMinute": 0, "endMinute": 720}, {"startMinute": 720, "endMinute": 0}],
    })).unwrap();
    d.originate_notification_thread_updated(&row("t1", ThreadState::Running, None));
    settle();
    d.originate_notification_thread_updated(&row("t1", ThreadState::Done, None));
    settle();
    assert!(finished(&phone.drain()).is_empty(), "Do not disturb");

    settings.call("hub/settings/update", json!({"agentCallQuietPeriods": []})).unwrap();
    desktop.call(names::USER_ACTIVITY, json!({})).unwrap();
    d.originate_notification_thread_updated(&row("t1", ThreadState::Running, None));
    settle();
    d.originate_notification_thread_updated(&row("t1", ThreadState::Done, None));
    settle();
    assert!(finished(&phone.drain()).is_empty(), "the user is at the desktop");
    assert!(finished(&desktop.drain()).is_empty(), "a desktop window does not subscribe to the feed");
    hub.shutdown();
}

#[test]
fn call_me_rings_the_phone_under_the_calls_policy_and_notifies_when_it_cannot() {
    let (_home, d, hub, settings, target) = rig(vec![Capability::VoiceCall]);
    let phone = client(&hub, "android");
    watch(&settings, &target, "t1", json!("call"));

    // Calls from agents is off (the default): a notification instead of a ring.
    d.originate_notification_thread_updated(&row("t1", ThreadState::Running, None));
    settle();
    d.originate_notification_thread_updated(&row("t1", ThreadState::Done, None));
    let mut got = Vec::new();
    wait_until("the fallback notice", || { got.extend(phone.drain()); !finished(&got).is_empty() });
    assert!(rings(&got).is_empty());

    // Require prior authorization: the user's own menu choice is that authorization.
    settings.call("hub/settings/update", json!({"agentCallPolicy": "ask"})).unwrap();
    d.originate_notification_thread_updated(&row("t1", ThreadState::Running, None));
    settle();
    d.originate_notification_thread_updated(&row("t1", ThreadState::Done, None));
    let mut got = Vec::new();
    wait_until("the ring", || { got.extend(phone.drain()); !rings(&got).is_empty() });
    let ring = &rings(&got)[0];
    assert_eq!(ring["threadId"], format!("{target}/t1"));
    assert_eq!(ring["title"], "Task t1");
    assert_eq!(ring["agent"], "HIRD");
    assert!(ring["reason"].as_str().unwrap().contains("finished"));
    assert!(finished(&got).is_empty(), "rung, not also notified");
    assert!(d.call_requests().is_empty(), "a ring opens no microphone and starts no media");
    phone.call(names::AGENT_CALL_DISMISS, json!({"id": ring["id"], "action": "decline"})).unwrap();

    // One ring per 45 seconds: the next end within that is a notification.
    d.originate_notification_thread_updated(&row("t1", ThreadState::Running, None));
    settle();
    d.originate_notification_thread_updated(&row("t1", ThreadState::Done, None));
    let mut got = Vec::new();
    wait_until("the notice after a recent ring", || { got.extend(phone.drain()); !finished(&got).is_empty() });
    assert!(rings(&got).is_empty(), "{:?}", rings(&got));
    hub.shutdown();
}

#[test]
fn the_watch_survives_a_hub_restart_and_goes_with_its_thread() {
    let home = Home::new();
    let d = FakeDaemon::new("box");
    d.add_thread("t1");
    home.fakes.add(&d);
    let hub = home.start();
    let settings = hub.client();
    let target = settings.add_target("box").id;
    settings.wait_status(&target, ConnectionStatus::Connected);
    wait_until("sync", || home.cache().threads(&target).is_ok_and(|t| !t.is_empty()));
    watch(&settings, &target, "t1", json!("notify"));
    d.originate_notification_thread_updated(&row("t1", ThreadState::Running, None));
    settle();
    hub.shutdown();

    let hub = home.start();
    let settings = hub.client();
    settings.wait_status(&target, ConnectionStatus::Connected);
    let views = settings.call("hub/view/get", json!({})).unwrap();
    assert_eq!(views["views"][0]["finishNotice"], "notify");
    let phone = client(&hub, "android");
    // It finished while the hub was away: told once the hub hears of it.
    d.originate_notification_thread_updated(&row("t1", ThreadState::Done, None));
    let mut got = Vec::new();
    wait_until("the notice after a restart", || { got.extend(phone.drain()); !finished(&got).is_empty() });

    d.remove_thread("t1");
    wait_until("the watch goes with the thread", || {
        settings.call("hub/view/get", json!({})).unwrap()["views"].as_array().is_some_and(|v| v.is_empty())
    });
    hub.shutdown();
}

#[test]
fn an_end_followed_at_once_by_the_next_turn_is_still_told() {
    let (_home, d, hub, settings, target) = rig(vec![]);
    let phone = client(&hub, "android");
    watch(&settings, &target, "t1", json!("notify"));
    for _ in 0..3 {
        d.originate_notification_thread_updated(&row("t1", ThreadState::Running, None));
        d.originate_notification_thread_updated(&row("t1", ThreadState::Done, None));
    }
    d.originate_notification_thread_updated(&row("t1", ThreadState::Running, None));
    let mut got = Vec::new();
    wait_until("three notices", || { got.extend(phone.drain()); finished(&got).len() >= 3 });
    settle();
    got.extend(phone.drain());
    assert_eq!(finished(&got).len(), 3, "one per end, none while it runs");
    hub.shutdown();
}

#[test]
fn call_me_notifies_when_the_threads_harness_cannot_hold_a_call() {
    // The connection offers calls, but the thread's own instance does not: `voiceCall/start`
    // would refuse it after the user answered, so the hub does not ring.
    let (_home, d, hub, settings, target) = rig_with(vec![Capability::VoiceCall], provider(false));
    settings.call("hub/settings/update", json!({"agentCallPolicy": "always"})).unwrap();
    let phone = client(&hub, "android");
    watch(&settings, &target, "t1", json!("call"));
    d.originate_notification_thread_updated(&row("t1", ThreadState::Running, None));
    settle();
    d.originate_notification_thread_updated(&row("t1", ThreadState::Done, None));
    let mut got = Vec::new();
    wait_until("the notice instead of a ring", || { got.extend(phone.drain()); !finished(&got).is_empty() });
    assert!(rings(&got).is_empty(), "no ring for a thread that cannot hold the call");
    hub.shutdown();
}

#[test]
fn a_family_whose_last_running_worker_is_removed_has_finished() {
    let (_home, d, hub, settings, target) = rig(vec![]);
    d.add_thread("w1");
    let phone = client(&hub, "android");
    watch(&settings, &target, "t1", json!("notify"));
    d.originate_notification_thread_updated(&row("t1", ThreadState::Running, None));
    d.originate_notification_thread_updated(&row("w1", ThreadState::Running, Some(format!("{target}/t1"))));
    settle();
    d.originate_notification_thread_updated(&row("t1", ThreadState::Idle, None));
    settle();
    assert!(finished(&phone.drain()).is_empty(), "its worker still runs");
    d.remove_thread("w1");
    let mut got = Vec::new();
    wait_until("the notice once the worker is gone", || { got.extend(phone.drain()); !finished(&got).is_empty() });
    assert_eq!(finished(&got)[0].thread_id.as_str(), "t1");
    hub.shutdown();
}
