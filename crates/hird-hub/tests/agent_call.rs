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
    phone.call(names::VOICE_CALL_START, json!({
        "target":target,"threadId":"t1","opId":"start","sdpOffer":"v=offer",
        "incomingCallId":id,"callReason":"renderer supplied text"
    })).unwrap();
    let sent = d.call_requests();
    assert_eq!(sent[0].0, wire::VOICE_CALL_START);
    assert_eq!(sent[0].1["callReason"], "Need confirmation");
    hub.shutdown();
}
