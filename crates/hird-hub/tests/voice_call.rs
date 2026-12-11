//! The hub's voice call relay (docs/plan/voice-call.md), against the Rust fake daemon:
//! `hub/voiceCall/*` becomes `voiceCall/*` on the target's one connection, and the answer,
//! state and transcripts reach only the window that started the call.

mod support;

use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use support::{Client, FakeDaemon, Home, wait_until};
use hird_protocol::attach::{ConnectionStatus, names};
use hird_protocol::rpc::{ErrorCode, Message};
use hird_protocol::{Capability, TargetId, methods};

fn call_daemon(home: &Home, name: &str) -> FakeDaemon {
    let daemon = FakeDaemon::new(name);
    daemon.set_features(vec![Capability::VoiceCall]);
    daemon.add_thread("t1");
    home.fakes.add(&daemon);
    daemon
}

fn start(c: &Client, target: &TargetId) -> String {
    let r = c
        .call(names::VOICE_CALL_START, json!({ "target": target, "opId": "op-call-1", "threadId": "t1", "sdpOffer": "v=offer" }))
        .expect("call start");
    r["callId"].as_str().unwrap().to_owned()
}

/// Every notification a client receives, in order.
struct Seen {
    client: Client,
    all: Arc<Mutex<Vec<Message>>>,
}

impl Seen {
    fn new(client: Client) -> Self {
        Self { client, all: Arc::default() }
    }
    fn of(&self, prefix: &str) -> Vec<(String, Value)> {
        self.all.lock().unwrap().extend(self.client.drain());
        self.all
            .lock()
            .unwrap()
            .iter()
            .filter_map(|m| match m {
                Message::Notification { method, params } if method.starts_with(prefix) => Some((method.clone(), params.clone())),
                _ => None,
            })
            .collect()
    }
}

#[test]
fn a_call_is_relayed_on_the_one_connection_to_the_starting_window_only() {
    let home = Home::new();
    let daemon = call_daemon(&home, "box");
    let hub = home.start();
    let c = hub.client();
    let observer = hub.client();
    let target = c.add_target("box").id;
    c.wait_status(&target, ConnectionStatus::Connected);
    let connects = daemon.connects();

    let call = start(&c, &target);
    let sent = daemon.call_requests();
    assert_eq!(sent[0].0, methods::names::VOICE_CALL_START);
    assert_eq!(sent[0].1, json!({ "opId": "op-call-1", "threadId": "t1", "sdpOffer": "v=offer" }), "the envelope's target stays in the hub");

    let seen = Seen::new(c);
    wait_until("answer and active", || seen.of("hub/voiceCall/").len() >= 3);
    daemon.originate_notification(methods::names::VOICE_CALL_TRANSCRIPT, json!({ "callId": call, "role": "user", "text": "hi", "final": true }));
    daemon.originate_notification(methods::names::VOICE_CALL_TRANSCRIPT, json!({ "callId": "call-unknown", "role": "user", "text": "not ours", "final": true }));
    wait_until("transcript", || seen.of("hub/voiceCall/").len() >= 4);
    seen.client.call(names::VOICE_CALL_END, json!({ "target": target, "callId": call })).unwrap();
    wait_until("ended", || seen.of("hub/voiceCall/").len() >= 5);
    assert_eq!(
        seen.of("hub/voiceCall/"),
        vec![
            (names::VOICE_CALL_STATE.to_owned(), json!({ "target": target, "callId": call, "state": "connecting" })),
            (names::VOICE_CALL_ANSWER.to_owned(), json!({ "target": target, "callId": call, "sdpAnswer": "v=answer" })),
            (names::VOICE_CALL_STATE.to_owned(), json!({ "target": target, "callId": call, "state": "active" })),
            (names::VOICE_CALL_TRANSCRIPT.to_owned(), json!({ "target": target, "callId": call, "role": "user", "text": "hi", "final": true })),
            (names::VOICE_CALL_STATE.to_owned(), json!({ "target": target, "callId": call, "state": "ended" })),
        ]
    );
    assert_eq!(daemon.call_requests().last().unwrap(), &(methods::names::VOICE_CALL_END.to_owned(), json!({ "callId": call })));
    assert!(
        observer.drain().iter().all(|m| !matches!(m, Message::Notification { method, .. } if method.starts_with("hub/voiceCall/"))),
        "only the starting window hears the call"
    );
    // The call is over: a second end is answered by the hub and not sent.
    let before = daemon.call_requests().len();
    seen.client.call(names::VOICE_CALL_END, json!({ "target": target, "callId": call })).unwrap();
    assert_eq!(daemon.call_requests().len(), before);
    assert_eq!(daemon.connects(), connects, "nothing new was opened to the target");
    hub.shutdown();
}

#[test]
fn a_target_without_the_feature_refuses_calls_and_the_envelope_is_refused() {
    let home = Home::new();
    let daemon = FakeDaemon::new("old");
    daemon.add_thread("t1");
    home.fakes.add(&daemon);
    let hub = home.start();
    let c = hub.client();
    let target = c.add_target("old").id;
    c.wait_status(&target, ConnectionStatus::Connected);
    let e = c.call(names::VOICE_CALL_START, json!({ "target": target, "opId": "op", "threadId": "t1", "sdpOffer": "v=offer" })).unwrap_err();
    assert_eq!(e.code, ErrorCode::CapabilityMissing);
    let e = c.routed(&target, methods::names::VOICE_CALL_START, json!({ "opId": "op", "threadId": "t1", "sdpOffer": "v=offer" })).unwrap_err();
    assert!(e.message.contains("hub voice call methods"), "{e:?}");
    assert!(daemon.call_requests().is_empty());
    hub.shutdown();
}

#[test]
fn a_disconnected_window_leaves_a_resumable_call_and_only_explicit_resume_replaces_it() {
    let home = Home::new();
    let daemon = call_daemon(&home, "box");
    let hub = home.start();
    let c = hub.client();
    let other = Seen::new(hub.client());
    let target = c.add_target("box").id;
    c.wait_status(&target, ConnectionStatus::Connected);
    let call = start(&c, &target);
    let e = other.client.call(names::VOICE_CALL_END, json!({ "target": target, "callId": call })).unwrap_err();
    assert_eq!(e.code, ErrorCode::InvalidParams);
    drop(c);
    wait_until("resumable", || other.of(names::VOICE_CALL_RESUMABLE).iter().any(|(_, p)| p[0]["callId"] == call.as_str()));
    assert_eq!(daemon.call_requests().len(), 1, "disconnect does not end the target call");

    let fresh = Seen::new(hub.client());
    fresh.client.call(names::VOICE_CALL_LIST, json!({})).unwrap();
    wait_until("snapshot after reconnect", || fresh.of(names::VOICE_CALL_RESUMABLE).iter().any(|(_, p)| p[0]["callId"] == call.as_str()));
    let result = fresh.client.call(names::VOICE_CALL_START, json!({
        "target": target, "opId": "op-resume", "threadId": "t1", "sdpOffer": "v=fresh", "resumeCallId": call
    })).unwrap();
    assert_ne!(result["callId"], call);
    let sent = daemon.call_requests();
    assert_eq!(sent[1], (methods::names::VOICE_CALL_END.into(), json!({"callId": call})));
    assert_eq!(sent[2], (methods::names::VOICE_CALL_START.into(), json!({"opId": "op-resume", "threadId": "t1", "sdpOffer": "v=fresh"})));
    wait_until("new call active", || fresh.of(names::VOICE_CALL_STATE).iter().any(|(_, p)| p["callId"] == result["callId"] && p["state"] == "active"));
    let stale = other.client.call(names::VOICE_CALL_START, json!({
        "target": target, "opId": "op-stale", "threadId": "t1", "sdpOffer": "v=stale", "resumeCallId": call
    })).unwrap_err();
    assert_eq!(stale.code, ErrorCode::InvalidParams);
    fresh.client.call(names::VOICE_CALL_END, json!({"target": target, "callId": result["callId"]})).unwrap();
    assert_eq!(daemon.call_requests().len(), 4);
    hub.shutdown();
}

#[test]
fn peer_failure_can_pause_without_disconnecting_and_hangup_still_ends() {
    let home = Home::new();
    let daemon = call_daemon(&home, "box");
    let hub = home.start();
    let c = Seen::new(hub.client());
    let target = c.client.add_target("box").id;
    c.client.wait_status(&target, ConnectionStatus::Connected);
    let call = start(&c.client, &target);
    c.client.call(names::VOICE_CALL_PAUSE, json!({"target": target, "callId": call})).unwrap();
    wait_until("paused", || c.of(names::VOICE_CALL_RESUMABLE).iter().any(|(_, p)| p[0]["callId"] == call.as_str()));
    assert_eq!(daemon.call_requests().len(), 1);
    let r = c.client.call(names::VOICE_CALL_START, json!({
        "target": target, "opId": "resume", "threadId": "t1", "sdpOffer": "v=fresh", "resumeCallId": call
    })).unwrap();
    c.client.call(names::VOICE_CALL_END, json!({"target": target, "callId": r["callId"]})).unwrap();
    wait_until("ended", || c.of(names::VOICE_CALL_STATE).iter().any(|(_, p)| p["callId"] == r["callId"] && p["state"] == "ended"));
    c.client.call(names::VOICE_CALL_LIST, json!({})).unwrap();
    wait_until("no resumable call", || c.of(names::VOICE_CALL_RESUMABLE).last().is_some_and(|(_, p)| p == &json!([])));
    hub.shutdown();
}

#[test]
fn a_dropped_target_connection_ends_the_call_for_its_window() {
    let home = Home::new();
    let daemon = call_daemon(&home, "box");
    let hub = home.start();
    let c = hub.client();
    let target = c.add_target("box").id;
    c.wait_status(&target, ConnectionStatus::Connected);
    let call = start(&c, &target);
    let seen = Seen::new(c);
    wait_until("active", || seen.of("hub/voiceCall/").len() >= 3);
    daemon.kill_connections();
    wait_until("ended", || {
        seen.of(names::VOICE_CALL_STATE).iter().any(|(_, p)| p["state"] == "ended" && p["callId"] == call.as_str() && p["error"].is_string())
    });
    hub.shutdown();
}

#[test]
fn an_unclaimed_call_is_ended_by_the_grace_timeout() {
    let home = Home::new();
    let daemon = call_daemon(&home, "box");
    let mut config = home.config();
    config.voice_call_grace = std::time::Duration::from_millis(500);
    let hub = home.start_with(config);
    let c = hub.client();
    let other = Seen::new(hub.client());
    let target = c.add_target("box").id;
    c.wait_status(&target, ConnectionStatus::Connected);
    let call = start(&c, &target);
    drop(c);
    wait_until("grace elapsed and target was asked to stop", || daemon.call_requests().iter().any(|(m, p)| m == methods::names::VOICE_CALL_END && p["callId"] == call.as_str()));
    other.client.call(names::VOICE_CALL_LIST, json!({})).unwrap();
    wait_until("no stale resume after expiry", || other.of(names::VOICE_CALL_RESUMABLE).last().is_some_and(|(_, p)| p == &json!([])));
    hub.shutdown();
}

#[test]
fn a_provider_close_during_grace_keeps_a_resume_marker_but_does_not_send_stop_again() {
    let home = Home::new();
    let daemon = call_daemon(&home, "box");
    let hub = home.start();
    let c = Seen::new(hub.client());
    let target = c.client.add_target("box").id;
    c.client.wait_status(&target, ConnectionStatus::Connected);
    let call = start(&c.client, &target);
    c.client.call(names::VOICE_CALL_PAUSE, json!({"target": target, "callId": call})).unwrap();
    daemon.originate_notification(methods::names::VOICE_CALL_STATE, json!({"callId": call, "state": "ended", "error": "media closed"}));
    wait_until("provider ended but resume available", || c.of(names::VOICE_CALL_RESUMABLE).iter().any(|(_, p)| p[0]["providerEnded"] == true));
    let r = c.client.call(names::VOICE_CALL_START, json!({
        "target": target, "opId": "op-resume-ended", "threadId": "t1", "sdpOffer": "v=fresh", "resumeCallId": call
    })).unwrap();
    assert_ne!(r["callId"], call);
    assert_eq!(daemon.call_requests().len(), 2);
    assert_eq!(daemon.call_requests()[1].0, methods::names::VOICE_CALL_START);
    hub.shutdown();
}

#[test]
fn resume_never_starts_a_new_call_if_the_old_end_is_uncertain() {
    let home = Home::new();
    let daemon = call_daemon(&home, "box");
    daemon.suppress_call_ended();
    let mut config = home.config();
    config.voice_call_stop_limit = std::time::Duration::from_millis(500);
    let hub = home.start_with(config);
    let c = hub.client();
    let target = c.add_target("box").id;
    c.wait_status(&target, ConnectionStatus::Connected);
    let call = start(&c, &target);
    c.call(names::VOICE_CALL_PAUSE, json!({"target": target, "callId": call})).unwrap();
    let error = c.call(names::VOICE_CALL_START, json!({
        "target": target, "opId": "no-retry", "threadId": "t1", "sdpOffer": "v=fresh", "resumeCallId": call
    })).unwrap_err();
    assert_eq!(error.code, ErrorCode::OutcomeUnknown);
    assert_eq!(daemon.call_requests().len(), 2, "only the original start and the end, no new start");
    hub.shutdown();
}

#[test]
fn disconnected_user_is_parked_and_only_ready_releases_the_replacement() {
    let home = Home::new();
    let daemon = call_daemon(&home, "box");
    daemon.set_features(vec![Capability::VoiceCall, Capability::VoiceCallPresence]);
    let hub = home.start();
    let c = Seen::new(hub.client());
    let target = c.client.add_target("box").id;
    c.client.wait_status(&target, ConnectionStatus::Connected);
    let call = start(&c.client, &target);
    wait_until("active", || c.of(names::VOICE_CALL_STATE).iter().any(|(_, p)| p["state"] == "active"));
    c.client.call(names::VOICE_CALL_PAUSE, json!({"target":target,"callId":call})).unwrap();
    wait_until("park notice", || daemon.call_requests().iter().any(|(m,p)| m == methods::names::VOICE_CALL_PRESENCE && p["callId"] == call && p["connected"] == false));
    let r = c.client.call(names::VOICE_CALL_START, json!({"target":target,"threadId":"t1","opId":"resume","sdpOffer":"v=fresh","resumeCallId":call,"reportsMediaReady":true})).unwrap();
    let replacement = r["callId"].as_str().unwrap();
    wait_until("replacement SDP", || c.of(names::VOICE_CALL_STATE).iter().any(|(_, p)| p["state"] == "active" && p["callId"] == replacement));
    assert!(daemon.call_requests().iter().any(|(m,p)| m == methods::names::VOICE_CALL_START && p["parked"] == true));
    assert!(!daemon.call_requests().iter().any(|(m,p)| m == methods::names::VOICE_CALL_PRESENCE && p["connected"] == true));
    c.client.call(names::VOICE_CALL_READY, json!({"target":target,"callId":replacement})).unwrap();
    wait_until("resume notice", || daemon.call_requests().iter().any(|(m,p)| m == methods::names::VOICE_CALL_PRESENCE && p["callId"] == replacement && p["connected"] == true));
    c.client.call(names::VOICE_CALL_END, json!({"target":target,"callId":replacement})).unwrap();
    hub.shutdown();
}
