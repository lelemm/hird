//! The hub's voice relay (docs/plan/voice.md), against the Rust fake daemon: the hub chooses
//! the transcriber (P392), `hub/voice/*` becomes `voice/*` on that target's one connection with
//! the stream renumbered, audio is forwarded under the target's credit, and the words reach
//! only the window that started.

mod support;

use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use support::{Client, FakeDaemon, Home, wait_until};
use hird_protocol::attach::{ConnectionStatus, names};
use hird_protocol::rpc::{ErrorCode, Message};
use hird_protocol::{Capability, StreamId, TargetId, methods};

/// A descriptor whose instance transcribes (`ready`) or says why not.
fn provider(instance: &str, name: &str, ready: bool) -> Value {
    let transcription = if ready {
        json!({ "format": { "format": "pcm16le", "sampleRate": 16000, "channels": 1 } })
    } else {
        json!({ "unavailable": format!("{name} needs a sign-in for dictation.") })
    };
    let capabilities = if ready { json!(["threadList", "transcription"]) } else { json!(["threadList"]) };
    json!({ "instance": instance, "kind": "fake", "displayName": name, "backend": "sdk", "store": { "key": null },
            "status": "ready", "capabilities": capabilities, "revision": 1, "transcription": transcription })
}

fn daemon_with(home: &Home, name: &str, providers: Vec<Value>) -> FakeDaemon {
    let daemon = FakeDaemon::new(name);
    daemon.set_features(vec![Capability::Transcription]);
    daemon.set_providers(providers);
    daemon.add_thread("t1");
    home.fakes.add(&daemon);
    daemon
}

fn voice_daemon(home: &Home, name: &str) -> FakeDaemon {
    daemon_with(home, name, vec![provider("pi_one", "Alpha", true)])
}

/// `hub/voice/start` once the hub knows the target's instances. A refusal for want of a
/// transcriber sends nothing to any target, so asking again is not a retry of anything.
fn start_with(c: &Client, params: &Value) -> Result<Value, hird_protocol::rpc::ErrorObject> {
    let mut last = None;
    wait_until("a transcriber", || match c.call(names::VOICE_START, params.clone()) {
        Err(e) if e.code == ErrorCode::CapabilityMissing && e.message.contains("no machine") => false,
        Err(e) if e.code == ErrorCode::CapabilityMissing && e.message.contains("connected machines") => false,
        other => {
            last = Some(other);
            true
        }
    });
    last.unwrap()
}

fn start(c: &Client, target: &TargetId) -> (StreamId, Value) {
    let r = start_with(c, &json!({ "target": target, "instance": "pi_one", "opId": "op-voice-1", "threadId": "t1", "language": "pt-BR" }))
        .expect("voice start");
    (serde_json::from_value(r["stream"].clone()).unwrap(), r)
}

/// Collects every notification a client receives, so several waits can look at them.
struct Seen {
    client: Client,
    all: Arc<Mutex<Vec<Message>>>,
}

impl Seen {
    fn new(client: Client) -> Self {
        Self { client, all: Arc::default() }
    }
    fn find(&self, method: &str) -> Option<Value> {
        self.all.lock().unwrap().extend(self.client.drain());
        self.all.lock().unwrap().iter().find_map(|m| match m {
            Message::Notification { method: m, params } if m == method => Some(params.clone()),
            _ => None,
        })
    }
    fn wait(&self, method: &str) -> Value {
        let mut found = None;
        wait_until(method, || {
            found = self.find(method);
            found.is_some()
        });
        found.unwrap()
    }
}

#[test]
fn dictation_is_relayed_on_the_one_connection_with_credit_and_renumbered_streams() {
    let home = Home::new();
    let daemon = voice_daemon(&home, "box");
    let hub = home.start();
    let c = hub.client();
    let observer = hub.client();
    let target = c.add_target("box").id;
    c.wait_status(&target, ConnectionStatus::Connected);
    let connects = daemon.connects();

    let (stream, result) = start(&c, &target);
    assert_eq!(result["target"], json!(target));
    assert_eq!(result["instance"], "pi_one");
    assert_eq!(result["label"], "Alpha on box");
    assert_eq!(result["initialCredit"], 8);
    assert_eq!(result["format"], json!({ "format": "pcm16le", "sampleRate": 16000, "channels": 1 }));
    let calls = daemon.voice_calls();
    assert_eq!(calls[0].0, methods::names::VOICE_START);
    assert_eq!(calls[0].1["threadId"], "t1");
    assert_eq!(calls[0].1["instance"], "pi_one");
    assert_eq!(calls[0].1["opId"], "op-voice-1");
    assert!(calls[0].1.get("target").is_none(), "the envelope's target stays in the hub");
    assert_ne!(stream, StreamId(7001), "the window sees a hub-local stream");

    let seen = Seen::new(c);
    seen.client.link.send_data(stream, b"hello wo".to_vec()).unwrap();
    wait_until("first audio", || daemon.voice_audio(7001) == b"hello wo");
    // More credit from the target reaches the window on its own stream number.
    daemon.originate_notification(methods::names::STREAM_CREDIT, json!({ "stream": 7001, "bytes": 4 }));
    let credit = seen.wait("stream/credit");
    assert_eq!(credit, json!({ "stream": stream, "bytes": 4 }));
    seen.client.link.send_data(stream, b"rld!".to_vec()).unwrap();
    wait_until("all audio", || daemon.voice_audio(7001) == b"hello world!");

    seen.client.call(names::VOICE_STOP, json!({ "target": target, "stream": stream, "bytes": 12 })).unwrap();
    let stop = daemon.voice_calls().pop().unwrap();
    assert_eq!(stop, (methods::names::VOICE_STOP.to_owned(), json!({ "stream": 7001, "bytes": 12 })));
    let words = seen.wait(names::VOICE_TRANSCRIPT);
    assert_eq!(words, json!({ "target": target, "stream": stream, "text": "hello world!", "final": true }));
    let ended = seen.wait(names::VOICE_ENDED);
    assert_eq!(ended, json!({ "target": target, "stream": stream }));
    assert!(
        observer.drain().iter().all(|m| !matches!(m, Message::Notification { method, .. } if method.starts_with("hub/voice/"))),
        "only the starting window hears the words"
    );
    // The stream is gone: a second stop is refused by the hub, not sent.
    let again = seen.client.call(names::VOICE_STOP, json!({ "target": target, "stream": stream, "bytes": 12 })).unwrap_err();
    assert_eq!(again.code, ErrorCode::InvalidParams);
    assert_eq!(daemon.connects(), connects, "nothing new was opened to the target");
    hub.shutdown();
}

#[test]
fn a_target_without_the_feature_offers_no_voice_and_the_envelope_is_refused() {
    let home = Home::new();
    let daemon = FakeDaemon::new("old");
    daemon.add_thread("t1");
    home.fakes.add(&daemon);
    let hub = home.start();
    let c = hub.client();
    let target = c.add_target("old").id;
    c.wait_status(&target, ConnectionStatus::Connected);
    // Its instance says it transcribes, but the connection lacks the feature: folded away.
    daemon.set_providers(vec![provider("pi_one", "Alpha", true)]);
    let e = c.call(names::VOICE_START, json!({ "target": target, "opId": "op", "threadId": "t1" })).unwrap_err();
    assert_eq!(e.code, ErrorCode::CapabilityMissing);
    let e = c.routed(&target, methods::names::VOICE_START, json!({ "opId": "op", "instance": "pi_one" })).unwrap_err();
    assert!(e.message.contains("hub voice methods"), "{e:?}");
    assert!(daemon.voice_calls().is_empty());
    hub.shutdown();
}

#[test]
fn a_window_that_leaves_cancels_its_dictation() {
    let home = Home::new();
    let daemon = voice_daemon(&home, "box");
    let hub = home.start();
    let c = hub.client();
    let target = c.add_target("box").id;
    c.wait_status(&target, ConnectionStatus::Connected);
    start(&c, &target);
    drop(c);
    wait_until("cancel on the target", || {
        daemon.voice_calls().last().is_some_and(|(m, p)| m == methods::names::VOICE_CANCEL && p["stream"] == 7001)
    });
    hub.shutdown();
}

#[test]
fn overrunning_the_credit_cancels_and_tells_the_window() {
    let home = Home::new();
    let daemon = voice_daemon(&home, "box");
    let hub = home.start();
    let c = hub.client();
    let target = c.add_target("box").id;
    c.wait_status(&target, ConnectionStatus::Connected);
    let (stream, _) = start(&c, &target);
    let seen = Seen::new(c);
    seen.client.link.send_data(stream, vec![0; 9]).unwrap();
    let ended = seen.wait(names::VOICE_ENDED);
    assert_eq!(ended["stream"], json!(stream));
    assert!(ended["error"].is_string());
    wait_until("cancel on the target", || daemon.voice_calls().iter().any(|(m, _)| m == methods::names::VOICE_CANCEL));
    assert!(daemon.voice_audio(7001).is_empty(), "nothing past the credit is forwarded");
    hub.shutdown();
}

#[test]
fn a_dropped_connection_ends_the_dictation_with_an_error() {
    let home = Home::new();
    let daemon = voice_daemon(&home, "box");
    let hub = home.start();
    let c = hub.client();
    let target = c.add_target("box").id;
    c.wait_status(&target, ConnectionStatus::Connected);
    let (stream, _) = start(&c, &target);
    let seen = Seen::new(c);
    daemon.kill_connections();
    let ended = seen.wait(names::VOICE_ENDED);
    assert_eq!(ended["stream"], json!(stream));
    assert!(ended["error"].as_str().unwrap().contains("dropped"));
    hub.shutdown();
}

#[test]
fn the_composers_own_target_is_preferred() {
    let home = Home::new();
    let near = daemon_with(&home, "near", vec![provider("pi_b", "Beta", true), provider("pi_a", "Alpha", true)]);
    let far = daemon_with(&home, "far", vec![provider("pi_c", "Gamma", true)]);
    let hub = home.start();
    let c = hub.client();
    let a = c.add_target("near").id;
    let b = c.add_target("far").id;
    c.wait_status(&a, ConnectionStatus::Connected);
    c.wait_status(&b, ConnectionStatus::Connected);
    // The thread's own instance first, though another sorts before it.
    let r = start_with(&c, &json!({ "target": a, "instance": "pi_b", "threadId": "t1", "opId": "op-1" })).expect("start");
    assert_eq!((r["target"].clone(), r["instance"].clone()), (json!(a), json!("pi_b")));
    assert_eq!(near.voice_calls()[0].1["threadId"], "t1");
    assert!(far.voice_calls().is_empty());
    hub.shutdown();
}

#[test]
fn another_connected_target_transcribes_when_the_own_one_cannot() {
    let home = Home::new();
    // The composer's target has an instance with a voice surface that is not ready.
    let own = daemon_with(&home, "own", vec![provider("pi_codex", "Codex", false)]);
    let other = daemon_with(&home, "other", vec![provider("pi_claude", "Claude", true)]);
    let hub = home.start();
    let c = hub.client();
    let a = c.add_target("own").id;
    let b = c.add_target("other").id;
    c.wait_status(&a, ConnectionStatus::Connected);
    c.wait_status(&b, ConnectionStatus::Connected);
    let connects = (own.connects(), other.connects());
    let mut r = None;
    wait_until("the other target's transcriber", || {
        r = c.call(names::VOICE_START, json!({ "target": a, "instance": "pi_codex", "threadId": "t1", "opId": "op-x" })).ok();
        r.is_some()
    });
    let r = r.unwrap();
    assert_eq!(r["target"], json!(b));
    assert_eq!(r["label"], "Claude on other");
    let (method, params) = other.voice_calls().remove(0);
    assert_eq!(method, methods::names::VOICE_START);
    assert_eq!(params["instance"], "pi_claude");
    assert!(params.get("threadId").is_none(), "another target does not know the thread");
    assert!(own.voice_calls().is_empty());
    // Audio and stop go to the transcriber's target, over its existing connection.
    let stream: StreamId = serde_json::from_value(r["stream"].clone()).unwrap();
    c.link.send_data(stream, b"hi".to_vec()).unwrap();
    wait_until("audio on the other target", || other.voice_audio(7001) == b"hi");
    c.call(names::VOICE_STOP, json!({ "target": b, "stream": stream, "bytes": 2 })).unwrap();
    assert_eq!((own.connects(), other.connects()), connects, "nothing new was opened");
    hub.shutdown();
}

#[test]
fn no_transcriber_anywhere_is_refused_with_the_reason() {
    let home = Home::new();
    let daemon = daemon_with(&home, "box", vec![provider("pi_one", "Claude", false)]);
    let hub = home.start();
    let c = hub.client();
    let target = c.add_target("box").id;
    c.wait_status(&target, ConnectionStatus::Connected);
    let mut why = String::new();
    wait_until("the reason", || {
        let e = c.call(names::VOICE_START, json!({ "target": target, "opId": "op" })).unwrap_err();
        assert_eq!(e.code, ErrorCode::CapabilityMissing);
        why = e.message;
        why.contains("sign-in")
    });
    assert_eq!(why, "No transcriber available. Claude on box: Claude needs a sign-in for dictation.");
    assert!(daemon.voice_calls().is_empty());
    hub.shutdown();
}

/// P618: a window on a slow link sends IMA ADPCM; the hub decodes it, gives the window a
/// quarter of the target's credit, and counts the stop's bytes in the target's units.
#[test]
fn a_window_sends_ima_adpcm_and_the_target_gets_pcm() {
    let home = Home::new();
    let daemon = voice_daemon(&home, "box");
    let hub = home.start();
    let c = hub.client();
    let target = c.add_target("box").id;
    c.wait_status(&target, ConnectionStatus::Connected);
    let r = start_with(&c, &json!({ "target": target, "instance": "pi_one", "opId": "op-adpcm", "threadId": "t1", "encodings": ["imaAdpcm"] }))
        .expect("voice start");
    assert_eq!(r["encoding"], "imaAdpcm");
    assert_eq!(r["initialCredit"], 2, "the target's 8 bytes of PCM are 2 encoded bytes");
    let stream: StreamId = serde_json::from_value(r["stream"].clone()).unwrap();
    assert!(daemon.voice_calls()[0].1.get("encodings").is_none(), "the target sees an ordinary start");
    let pcm: Vec<u8> = [1000i16, 2000, 3000, 2500].iter().flat_map(|s| s.to_le_bytes()).collect();
    let mut encoder = hird_protocol::adpcm::Encoder::new();
    let mut wire = Vec::new();
    encoder.encode(&pcm, &mut wire);
    assert_eq!(wire.len(), 2);
    let seen = Seen::new(c);
    seen.client.link.send_data(stream, wire.clone()).unwrap();
    let decoded = hird_protocol::adpcm::Decoder::new().decode(&wire);
    wait_until("decoded audio", || daemon.voice_audio(7001) == decoded);
    // 6 bytes of credit from the target: the window gets 1, and 2 are carried.
    daemon.originate_notification(methods::names::STREAM_CREDIT, json!({ "stream": 7001, "bytes": 6 }));
    assert_eq!(seen.wait("stream/credit"), json!({ "stream": stream, "bytes": 1 }));
    seen.client.call(names::VOICE_STOP, json!({ "target": target, "stream": stream, "bytes": 2 })).unwrap();
    let stop = daemon.voice_calls().pop().unwrap();
    assert_eq!(stop, (methods::names::VOICE_STOP.to_owned(), json!({ "stream": 7001, "bytes": 8 })));

    // Without the window asking, nothing changes.
    let other = hub.client();
    let r = start_with(&other, &json!({ "target": target, "instance": "pi_one", "opId": "op-plain" })).expect("voice start");
    assert!(r.get("encoding").is_none());
    assert_eq!(r["initialCredit"], 8);
    hub.shutdown();
}

/// P618: the same window run attaching again (its old link dead, but not yet closed here)
/// ends the old connection's dictations, so it can start the thread's dictation again.
#[test]
fn the_same_window_attaching_again_ends_its_old_dictations() {
    let home = Home::new();
    let daemon = voice_daemon(&home, "box");
    let hub = home.start();
    let hello = |lease: &str| {
        let c = support::Client { link: hird_hub::client::HubClient::connect(&hub.socket).unwrap() };
        c.call(names::HELLO, json!({ "build": support::BUILD, "viewLease": lease })).unwrap();
        c
    };
    let old = hello("run-1");
    let target = old.add_target("box").id;
    old.wait_status(&target, ConnectionStatus::Connected);
    start(&old, &target);
    let _another_window = hello("run-2");
    assert!(!daemon.voice_calls().iter().any(|(m, _)| m == methods::names::VOICE_CANCEL), "another window's hello changes nothing");
    let again = hello("run-1");
    wait_until("the old dictation cancelled", || {
        daemon.voice_calls().last().is_some_and(|(m, p)| m == methods::names::VOICE_CANCEL && p["stream"] == 7001)
    });
    // A start buffered on the old socket reaches the hub only *after* the
    // new hello. Even a repeated old hello cannot reclaim the lease.
    old.call(names::HELLO, json!({"build":support::BUILD, "viewLease":"run-1"})).unwrap();
    let e = old.call(names::VOICE_START, json!({"target":target,"threadId":"t1","opId":"stale"})).unwrap_err();
    assert_eq!(e.code, ErrorCode::PolicyDenied);
    start_with(&again, &json!({"target":target,"threadId":"t1","opId":"resume"})).unwrap();
    assert_eq!(daemon.voice_calls().len(), 3);
    assert_eq!(daemon.voice_calls()[2].1["opId"], "resume");
    drop(old);
    hub.shutdown();
}

#[test]
fn late_dictation_start_is_cancelled_before_the_reattach_starts_again() {
    let home = Home::new();
    let daemon = voice_daemon(&home, "box");
    let hub = home.start();
    let old = hub.client_with(json!({"viewLease":"run"}));
    let target = old.add_target("box").id;
    old.wait_status(&target, ConnectionStatus::Connected);
    // Wait for the provider list before delaying the next start.
    start_with(&old, &json!({"target":target,"opId":"warmup"})).unwrap();
    daemon.hold_voice_start();
    let send = |c: &Client, op: &str| {
        let id = c.link.next_id();
        c.link.send(Message::request(id.clone(), names::VOICE_START,
            json!({"target":target,"threadId":"t1","opId":op}))).unwrap();
        id
    };
    let first = send(&old,"first");
    wait_until("old start at daemon", || daemon.voice_start_waiting());
    let again = hub.client_with(json!({"viewLease":"run"}));
    let next = send(&again,"next");
    // A request on the same priority lane follows the replacement in order.
    again.call(names::PING,json!({})).unwrap();
    assert!(!daemon.voice_calls().iter().any(|(_,p)| p["opId"]=="next"));
    daemon.release_voice_start();
    wait_until("old socket refused", || old.drain().iter().any(|m|
        matches!(m, Message::Error {id:Some(id), error} if *id == first && error.code == ErrorCode::PolicyDenied)));
    wait_until("new socket started", || again.drain().iter().any(|m|
        matches!(m, Message::Response {id, ..} if *id == next)));
    let calls = daemon.voice_calls();
    assert_eq!(calls.len(),5);
    assert_eq!(calls[3].0,methods::names::VOICE_CANCEL);
    assert_eq!(calls[3].1["stream"],7002);
    assert_eq!(calls[4].1["opId"],"next");
    hub.shutdown();
}

/// P618: Opus first where the window offers it; the hub decodes it, and credit and the stop's
/// bytes count the PCM the packets decode to, as the target's do.
#[test]
fn a_window_sends_opus_and_the_target_gets_pcm() {
    let home = Home::new();
    let daemon = voice_daemon(&home, "box");
    let hub = home.start();
    let c = hub.client();
    let target = c.add_target("box").id;
    c.wait_status(&target, ConnectionStatus::Connected);
    let r = start_with(&c, &json!({ "target": target, "instance": "pi_one", "opId": "op-opus", "threadId": "t1", "encodings": ["opus", "imaAdpcm"] }))
        .expect("voice start");
    assert_eq!(r["encoding"], "opus");
    assert_eq!(r["initialCredit"], 8, "credit is in the target's PCM bytes, unchanged");
    let stream: StreamId = serde_json::from_value(r["stream"].clone()).unwrap();
    // The fake target grants 8 bytes up front; more lets one 20 ms frame (640 bytes) through.
    daemon.originate_notification(methods::names::STREAM_CREDIT, json!({ "stream": 7001, "bytes": 1000 }));
    let seen = Seen::new(c);
    assert_eq!(seen.wait("stream/credit"), json!({ "stream": stream, "bytes": 1000 }));
    let mut encoder = hird_protocol::opus_stream::Encoder::new(16_000).unwrap();
    let mut wire = Vec::new();
    encoder.encode_frame(&[0u8; 640], &mut wire).unwrap();
    // Split across two data frames, as credit-sized chunks can be.
    seen.client.link.send_data(stream, wire[..3].to_vec()).unwrap();
    seen.client.link.send_data(stream, wire[3..].to_vec()).unwrap();
    wait_until("decoded audio", || daemon.voice_audio(7001).len() == 640);
    seen.client.call(names::VOICE_STOP, json!({ "target": target, "stream": stream, "bytes": 640 })).unwrap();
    let stop = daemon.voice_calls().pop().unwrap();
    assert_eq!(stop, (methods::names::VOICE_STOP.to_owned(), json!({ "stream": 7001, "bytes": 640 })));

    // Garbage ends the dictation and tells the window.
    let other = hub.client();
    let r = start_with(&other, &json!({ "target": target, "instance": "pi_one", "opId": "op-bad", "encodings": ["opus"] })).expect("voice start");
    let bad: StreamId = serde_json::from_value(r["stream"].clone()).unwrap();
    let seen = Seen::new(other);
    seen.client.link.send_data(bad, vec![0, 0]).unwrap();
    assert!(seen.wait(names::VOICE_ENDED)["error"].is_string());
    hub.shutdown();
}
