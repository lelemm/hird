//! Agent-originated calls are only delivered to the selected Android attach, with live hub policy.
mod support;

use hird_hub::client::HubClient;
use hird_protocol::{Capability, TargetId, methods::names as wire};
use hird_protocol::attach::{ConnectionStatus, names};
use hird_protocol::rpc::{ErrorCode, ErrorObject, Message};
use serde_json::{Value, json};
use support::{BUILD, Client, FakeDaemon, Home, RunningHub, wait_until};

fn client(hub: &RunningHub, kind: &str) -> Client {
    let client = Client { link: HubClient::connect(&hub.socket).unwrap() };
    client.call(names::HELLO, json!({"build": BUILD, "messageDevice": {"hostname":kind, "kind":kind}})).unwrap();
    client
}

fn request(d: &FakeDaemon, method: &str, params: Value) -> Result<Value, ErrorObject> {
    let id = d.originate(method, params).unwrap();
    wait_until(method, || d.peer_answer(id).is_some());
    d.peer_answer(id).unwrap()
}

fn proposal(op: &str, confirm: bool) -> Value {
    json!({"threadId":"t1", "opId":op, "reason":"Need confirmation", "title":"Task", "agent":"Codex", "confirm":confirm})
}

const OP: &str = "193638fe-4fe1-4e17-919c-6123503df4fa";

fn rig() -> (Home, FakeDaemon, RunningHub, Client, TargetId) {
    let home = Home::new();
    let daemon = FakeDaemon::new("box");
    daemon.set_features(vec![Capability::VoiceCall]);
    daemon.add_thread("t1");
    home.fakes.add(&daemon);
    let hub = home.start();
    let settings = hub.client();
    let target = settings.add_target("box").id;
    settings.wait_status(&target, ConnectionStatus::Connected);
    (home, daemon, hub, settings, target)
}

#[test]
fn disabled_offline_quiet_and_desktop_activity_prevent_incoming_calls() {
    let (_home, d, hub, settings, _) = rig();
    assert_eq!(request(&d, wire::AGENT_CALL_POLICY, json!({})).unwrap()["policy"], "disabled");
    assert_eq!(request(&d, wire::AGENT_CALL, proposal(OP,false)).unwrap_err().code, ErrorCode::PolicyDenied);
    settings.call("hub/settings/update", json!({"agentCallPolicy":"always"})).unwrap();
    assert_eq!(request(&d, wire::AGENT_CALL, proposal(OP,false)).unwrap_err().code, ErrorCode::TargetOffline);
    let phone = client(&hub, "android");
    let desktop = client(&hub, "egui");
    let zone = settings.call("hub/settings/update", json!({
        "timeZone":"America/Sao_Paulo",
        "agentCallQuietPeriods":[{"startMinute":0,"endMinute":720},{"startMinute":720,"endMinute":0}]
    })).unwrap();
    assert_eq!(zone["effectiveTimeZone"], "America/Sao_Paulo");
    assert_eq!(request(&d, wire::USER_TIME_ZONE, json!({})).unwrap()["timeZone"], "America/Sao_Paulo");
    assert_eq!(request(&d, wire::AGENT_CALL, proposal(OP,false)).unwrap_err().code, ErrorCode::PolicyDenied);
    assert!(settings.call("hub/settings/update", json!({"agentCallQuietPeriods":[{"startMinute":0,"endMinute":0}]})).is_err());
    assert!(settings.call("hub/settings/update", json!({"timeZone":"Invalid/Zone"})).is_err());
    settings.call("hub/settings/update", json!({"agentCallQuietPeriods":[]})).unwrap();
    desktop.call(names::USER_ACTIVITY, json!({})).unwrap();
    assert_eq!(request(&d, wire::AGENT_CALL, proposal(OP,false)).unwrap_err().code, ErrorCode::PolicyDenied);
    assert!(phone.drain().iter().all(|m| !matches!(m, Message::Notification { method, .. } if method == names::AGENT_CALL_INCOMING)));
    hub.shutdown();
}

#[test]
fn incoming_call_is_scoped_to_android_and_callback_is_user_attributed() {
    let (_home, d, hub, settings, target) = rig();
    settings.call("hub/settings/update", json!({"agentCallPolicy":"always"})).unwrap();
    let phone = client(&hub, "android");
    let desktop = client(&hub, "egui");
    assert_eq!(request(&d, wire::AGENT_CALL, proposal(OP,false)).unwrap()["status"],"ringing");
    let mut invite = None;
    wait_until("incoming", || {
        for m in phone.drain() {
            if let Message::Notification { method, params } = m && method == names::AGENT_CALL_INCOMING && params.is_object() {
                invite = Some(params);
            }
        }
        invite.is_some()
    });
    let p = invite.unwrap();
    let id = p["id"].as_str().unwrap();
    assert_eq!(p["title"],"Task");
    assert_eq!(p["threadId"],format!("{target}/t1"));
    let outcome = || request(&d, wire::AGENT_CALL_STATUS, json!({"threadId":"t1","opId":OP})).unwrap()["status"].clone();
    assert!(desktop.drain().iter().all(|m| !matches!(m, Message::Notification { method, .. } if method == names::AGENT_CALL_INCOMING)));
    desktop.call(names::AGENT_CALL_DISMISS, json!({"id":id,"action":"decline"})).unwrap();
    assert_eq!(outcome(),"ringing");
    phone.call(names::AGENT_CALL_DISMISS, json!({"id":id,"action":"callBackIn15Minutes"})).unwrap();
    assert_eq!(outcome(),"callBackIn15Minutes");
    assert_eq!(request(&d, wire::AGENT_CALL, proposal(OP,false)).unwrap()["status"], "callBackIn15Minutes");
    assert!(d.call_requests().is_empty(), "invitation response cannot open the microphone or start media");
    hub.shutdown();
}

#[test]
fn ask_requires_exact_hub_confirmed_authorization() {
    let (_home,d,hub,settings,target) = rig();
    settings.call("hub/settings/update", json!({"agentCallPolicy":"ask"})).unwrap();
    let phone = client(&hub, "android");
    assert_eq!(request(&d, wire::AGENT_CALL, proposal(OP,false)).unwrap()["status"],"approvalRequired");
    assert!(phone.drain().iter().all(|m| !matches!(m, Message::Notification { method, .. } if method == names::AGENT_CALL_INCOMING)));
    // Even a matching opId supplied by an agent does not grant it permission.
    assert_eq!(request(&d, wire::AGENT_CALL, proposal(OP,true)).unwrap_err().code, ErrorCode::PolicyDenied);
    let op = "193638fe-4fe2-4e17-919c-6123503df4fa";
    assert_eq!(request(&d, wire::AGENT_CALL, proposal(op,false)).unwrap()["status"], "approvalRequired");
    settings.routed(&target, wire::REQUEST_RESPOND, json!({
        "threadId":"t1", "opId":"answer", "requestId":format!("mq-{op}"),
        "response":{"requestKind":"question","answers":{"q1":{"selected":["Allow call"]}}}
    })).unwrap();
    assert_eq!(request(&d, wire::AGENT_CALL, proposal(op,true)).unwrap()["status"],"ringing");
    settings.call("hub/settings/update",json!({"agentCallPolicy":"disabled"})).unwrap();
    assert_eq!(request(&d,wire::AGENT_CALL_STATUS,json!({"threadId":"t1","opId":op})).unwrap()["status"],"withdrawn");
    hub.shutdown();
}

#[test]
fn only_the_claimed_invitation_supplies_the_voice_briefing() {
    let (_home, d, hub, settings, target) = rig();
    settings.call("hub/settings/update", json!({"agentCallPolicy":"always"})).unwrap();
    let phone = client(&hub, "android");
    assert_eq!(request(&d, wire::AGENT_CALL, proposal(OP,false)).unwrap()["status"], "ringing");
    let mut invite = None;
    wait_until("incoming", || {
        for m in phone.drain() {
            if let Message::Notification { method, params } = m && method == names::AGENT_CALL_INCOMING && params.is_object() {
                invite = Some(params);
            }
        }
        invite.is_some()
    });
    let id = invite.unwrap()["id"].as_str().unwrap().to_owned();
    phone.call(names::AGENT_CALL_ANSWER, json!({"id":id})).unwrap();
    // Answer must reserve the invitation before gathering ICE candidates.
    client(&hub, "egui").call(names::USER_ACTIVITY, json!({})).unwrap();
    settings.call("hub/settings/update", json!({
        "agentCallQuietPeriods":[{"startMinute":0,"endMinute":720},{"startMinute":720,"endMinute":0}]
    })).unwrap();
    let result = phone.call(names::VOICE_CALL_START, json!({
        "target":target,"threadId":"t1","opId":"start","sdpOffer":"v=offer","reportsMediaReady":true,
        "incomingCallId":id,"callReason":"renderer supplied text"
    })).unwrap();
    let sent = d.call_requests();
    assert_eq!(sent[0].0, wire::VOICE_CALL_START);
    assert_eq!(sent[0].1["callReason"], "Need confirmation");
    let ready = json!({"target":target, "callId":result["callId"], "connected":true});
    assert_eq!(status(&d), "ringing", "the provider accepted SDP but the phone is still connecting");
    assert!(client(&hub, "android").call(names::VOICE_CALL_READY, ready.clone()).is_err());
    phone.call(names::VOICE_CALL_READY, json!({"target":target,"callId":"stale","connected":true})).unwrap();
    assert_eq!(status(&d), "ringing");
    phone.call(names::VOICE_CALL_READY, ready).unwrap();
    wait_until("media confirmed", || status(&d) == "answered");
    hub.shutdown();
}

fn status(d: &FakeDaemon) -> Value {
    request(d, wire::AGENT_CALL_STATUS, json!({"threadId":"t1","opId":OP})).unwrap()["status"].clone()
}

fn connecting(d: &FakeDaemon, settings: &Client, phone: &Client, target: &TargetId) -> Value {
    settings.call("hub/settings/update", json!({"agentCallPolicy":"always"})).unwrap();
    assert_eq!(request(d, wire::AGENT_CALL, proposal(OP,false)).unwrap()["status"], "ringing");
    let mut id = None;
    wait_until("incoming", || {
        for m in phone.drain() {
            if let Message::Notification { method, params } = m && method == names::AGENT_CALL_INCOMING {
                id = Some(params["id"].clone());
            }
        }
        id.is_some()
    });
    phone.call(names::VOICE_CALL_START, json!({
        "target":target,"threadId":"t1","opId":"start","sdpOffer":"v=offer",
        "incomingCallId":id.unwrap(),"reportsMediaReady":true
    })).unwrap()["callId"].clone()
}

#[test]
fn failed_peer_or_early_provider_close_never_counts_as_answered() {
    for provider_closed in [true, false] {
        let (_home, d, hub, settings, target) = rig();
        let phone = client(&hub, "android");
        let call = connecting(&d, &settings, &phone, &target);
        if provider_closed {
            d.originate_notification(wire::VOICE_CALL_STATE, json!({"callId":call,"state":"ended"}));
        } else {
            phone.call(names::VOICE_CALL_END, json!({"target":target,"callId":call})).unwrap();
        }
        wait_until("setup failed", || status(&d) == "unavailable");
        phone.call(names::VOICE_CALL_READY, json!({"target":target,"callId":call,"connected":true})).unwrap();
        assert_eq!(status(&d), "unavailable");
        hub.shutdown();
    }
}

#[test]
fn dropped_phone_can_resume_without_claiming_the_original_invite_connected() {
    let (_home, d, hub, settings, target) = rig();
    let phone = client(&hub, "android");
    let call = connecting(&d, &settings, &phone, &target);
    drop(phone);
    wait_until("lost phone", || status(&d) == "outcomeUnknown");
    let fresh = client(&hub, "android");
    fresh.call(names::VOICE_CALL_LIST, json!({})).unwrap();
    wait_until("resume marker", || fresh.drain().iter().any(|m| matches!(m,
        Message::Notification { method, params } if method == names::VOICE_CALL_RESUMABLE && params[0]["callId"] == call)));
    let resumed = fresh.call(names::VOICE_CALL_START, json!({
        "target":target,"threadId":"t1","opId":"resume","sdpOffer":"v=fresh","resumeCallId":call,"reportsMediaReady":true
    })).unwrap();
    assert_ne!(resumed["callId"], call);
    fresh.call(names::VOICE_CALL_READY, json!({"target":target,"callId":resumed["callId"],"connected":true})).unwrap();
    assert_eq!(status(&d), "outcomeUnknown");
    hub.shutdown();
}

fn incoming(phone: &Client) -> Option<Value> {
    phone.drain().into_iter().rev().find_map(|m| match m {
        Message::Notification { method, params } if method == names::AGENT_CALL_INCOMING && params.is_object() => Some(params),
        _ => None,
    })
}

#[test]
fn ring_wait_is_configurable_and_survives_a_phone_reconnect() {
    let (_home, d, hub, settings, _) = rig();
    settings.call("hub/settings/update", json!({"agentCallPolicy":"always"})).unwrap();
    // Default: 15 minutes. Bounds: 1 minute to 1 hour.
    assert_eq!(settings.call("hub/settings/get", json!({})).unwrap()["settings"]["agentCallRingSecs"], 900);
    assert!(settings.call("hub/settings/update", json!({"agentCallRingSecs":59})).is_err());
    assert!(settings.call("hub/settings/update", json!({"agentCallRingSecs":3601})).is_err());
    settings.call("hub/settings/update", json!({"agentCallRingSecs":600})).unwrap();
    assert_eq!(settings.call("hub/settings/get", json!({})).unwrap()["settings"]["agentCallRingSecs"], 600);

    let phone = client(&hub, "android");
    let admitted = request(&d, wire::AGENT_CALL, proposal(OP,false)).unwrap();
    assert_eq!(admitted["status"], "ringing");
    assert_eq!(admitted["ringTimeoutSecs"], 600, "the agent learns how long the phone may ring");
    let mut first = None;
    wait_until("incoming", || { first = first.take().or_else(|| incoming(&phone)); first.is_some() });
    let first = first.unwrap();
    assert!(first["ringTimeoutSecs"].as_u64().unwrap() <= 600);

    // The phone drops while it rings: the call keeps ringing for its wait, not withdrawn.
    drop(phone);
    let status = || request(&d, wire::AGENT_CALL_STATUS, json!({"threadId":"t1","opId":OP})).unwrap()["status"].clone();
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert_eq!(status(), "ringing");
    // It reconnects and rings again with the same invitation.
    let phone = client(&hub, "android");
    let mut again = None;
    wait_until("incoming again", || { again = again.take().or_else(|| incoming(&phone)); again.is_some() });
    assert_eq!(again.unwrap()["id"], first["id"]);
    phone.call(names::AGENT_CALL_DISMISS, json!({"id":first["id"],"action":"decline"})).unwrap();
    assert_eq!(status(), "declined");
    hub.shutdown();
}

#[test]
fn a_phone_that_reattaches_before_its_old_link_closes_still_rings() {
    let (_home, d, hub, settings, _) = rig();
    settings.call("hub/settings/update", json!({"agentCallPolicy":"always"})).unwrap();
    let old = client(&hub, "android");
    assert_eq!(request(&d, wire::AGENT_CALL, proposal(OP,false)).unwrap()["status"], "ringing");
    let mut first = None;
    wait_until("incoming", || { first = first.take().or_else(|| incoming(&old)); first.is_some() });
    // The new link attaches while the hub still has the old one.
    let new = client(&hub, "android");
    drop(old);
    let mut again = None;
    wait_until("incoming on the new link", || { again = again.take().or_else(|| incoming(&new)); again.is_some() });
    assert_eq!(again.unwrap()["id"], first.unwrap()["id"]);
    hub.shutdown();
}
