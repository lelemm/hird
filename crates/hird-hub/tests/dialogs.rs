//! External dialogs through the hub (docs/16-external-dialogs.md): a fake `hirdd` registers an
//! integrator channel and raises a dialog in its target inbox; the hub lists it to windows,
//! reminds of it like any request, routes the answer back over the target's one connection,
//! and clears it when the target reports it answered.

mod support;

use serde_json::{Value, json};
use support::{FakeDaemon, Home, wait_until};
use hird_protocol::attach::{self, ConnectionStatus, InboxListResult, RequestFeed};
use hird_protocol::rpc::Message;
use hird_protocol::{
    Capability, DialogAnswer, DialogNode, DialogRequest, DialogSource, RequestBody, RequestId, RequestItem, RequestResponse,
    RequestState,
};

fn dialog(id: &str) -> RequestItem {
    let layout: DialogNode = serde_json::from_value(json!({ "type": "column", "children": [
        { "type": "text", "text": "Deploy to production?" },
        { "type": "textInput", "id": "token", "label": "Token", "secret": true, "required": true },
        { "type": "button", "id": "ok", "label": "Deploy", "kind": "primary" },
    ]}))
    .unwrap();
    RequestItem {
        dismissible: None,
        dismiss_stops_turn: None,
        request_id: RequestId::new(id),
        blocking: false,
        state: RequestState::Pending,
        resolution: None,
        body: RequestBody::Dialog(DialogRequest {
            title: "Deploy".into(),
            layout,
            source: DialogSource { channel_id: "ch1".into(), name: "deployer".into() },
            channel_open: true,
        }),
    }
}

fn inbox(c: &support::Client) -> InboxListResult {
    serde_json::from_value(c.call(attach::names::INBOX_LIST, json!({})).unwrap()).unwrap()
}

fn changed(messages: &[Message]) -> Vec<Value> {
    messages
        .iter()
        .filter_map(|m| match m {
            Message::Notification { method, params } if method == attach::names::INBOX_CHANGED => Some(params.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn an_inbox_dialog_is_listed_reminded_answered_once_and_cleared() {
    let home = Home::new();
    let fake = FakeDaemon::new("alpha");
    fake.set_features(vec![Capability::Channels]);
    home.fakes.add(&fake);
    let hub = home.start();
    let c = hub.client();
    let feed: RequestFeed = serde_json::from_value(c.call(attach::names::NOTIFICATIONS_SUBSCRIBE, json!({})).unwrap()).unwrap();
    assert!(feed.items.is_empty());
    let target = c.add_target("alpha").id;
    c.wait_status(&target, ConnectionStatus::Connected);

    fake.register_channel("ch1", "deployer");
    fake.raise_inbox(dialog("d1"));
    wait_until("the inbox lists the dialog", || inbox(&c).targets.iter().any(|t| t.target == target && t.requests.len() == 1));
    let listed = inbox(&c);
    let t = listed.targets.iter().find(|t| t.target == target).unwrap();
    assert_eq!(t.channels.len(), 1);
    assert!(t.channels[0].connected);
    assert_eq!(t.channels[0].name, "deployer");

    // Windows were told, and the reminder feed counts it under "<integrator> on <target>".
    let mut seen = Vec::new();
    wait_until("the feed has the dialog", || {
        seen.extend(c.drain());
        seen.iter().any(|m| matches!(m, Message::Notification { method, params }
            if method == attach::names::NOTIFICATIONS_REQUESTS && params["items"].as_array().is_some_and(|i| i.len() == 1)))
    });
    assert!(!changed(&seen).is_empty(), "hub/inbox/changed was sent");
    let feed: RequestFeed = serde_json::from_value(c.call(attach::names::NOTIFICATIONS_SUBSCRIBE, json!({})).unwrap()).unwrap();
    let entry = &feed.items[0];
    assert!(entry.location.is_inbox());
    assert_eq!(entry.location.request_id, RequestId::new("d1"));
    assert_eq!(entry.kind, "Dialog");
    assert_eq!(entry.title, "Deploy");
    assert_eq!(entry.worker, "deployer on alpha");

    // The answer goes over the target's connection as `inbox/respond`, with its op id.
    let response = RequestResponse::Dialog(DialogAnswer {
        action: Some("ok".into()),
        values: serde_json::from_value(json!({ "token": "hunter2" })).unwrap(),
        cancelled: false,
    });
    c.routed(&target, "inbox/respond", json!({ "opId": "op-1", "requestId": "d1", "response": response })).expect("answered");
    assert_eq!(fake.inbox_answers().len(), 1);
    assert_eq!(fake.inbox_answers()[0].op_id.as_str(), "op-1");

    // A second answer is refused by the target, never re-sent by the hub.
    let again = c.routed(&target, "inbox/respond", json!({ "opId": "op-2", "requestId": "d1", "response": response }));
    assert!(again.is_err());
    assert_eq!(fake.inbox_answers().len(), 1);

    // Answered: gone from the inbox and from the reminder.
    wait_until("the inbox is empty", || inbox(&c).targets.iter().all(|t| t.requests.is_empty()));
    wait_until("the feed is empty", || {
        let feed: RequestFeed = serde_json::from_value(c.call(attach::names::NOTIFICATIONS_SUBSCRIBE, json!({})).unwrap()).unwrap();
        feed.items.is_empty()
    });

    // The integrator leaves: the registry says so.
    fake.originate_notification("channel/closed", json!({ "channelId": "ch1" }));
    wait_until("the channel is closed", || inbox(&c).targets.iter().any(|t| t.channels.iter().any(|ch| !ch.connected)));
}

#[test]
fn a_reconnect_rereads_the_inbox() {
    let home = Home::new();
    let fake = FakeDaemon::new("alpha");
    fake.set_features(vec![Capability::Channels]);
    home.fakes.add(&fake);
    fake.register_channel("ch1", "deployer");
    fake.raise_inbox(dialog("d1"));
    let hub = home.start();
    let c = hub.client();
    let target = c.add_target("alpha").id;
    c.wait_status(&target, ConnectionStatus::Connected);
    wait_until("listed at connect", || inbox(&c).targets.iter().any(|t| t.requests.len() == 1 && t.channels.len() == 1));
    fake.kill_connections();
    fake.raise_inbox(dialog("d2"));
    wait_until("both after reconnect", || inbox(&c).targets.iter().any(|t| t.requests.len() == 2));
}

#[test]
fn dialog_files_require_a_target_that_advertises_scoped_uploads() {
    let home = Home::new();
    let old = FakeDaemon::new("old");
    old.set_features(vec![Capability::Channels]);
    home.fakes.add(&old);
    let hub = home.start();
    let c = hub.client();
    let target = c.add_target("old").id;
    c.wait_status(&target, ConnectionStatus::Connected);
    let source = home.dir.path().join("selected.txt");
    std::fs::write(&source, b"selected bytes").unwrap();
    let result = c.call(hird_hub::protocol::names::UPLOAD_START, json!({
        "target":target, "path":source, "dialog":{"requestId":"dialog-test","inputId":"document"}
    }));
    assert_eq!(result.unwrap_err().code, hird_protocol::rpc::ErrorCode::CapabilityMissing);
    assert_eq!(std::fs::read(source).unwrap(), b"selected bytes");
}

/// P620: a window that asks for `requestFeedPatches` gets each change of the reminder's list as
/// the entries that changed, from the revision it holds; others still get the whole list.
#[test]
fn the_reminder_list_reaches_a_window_that_asks_as_patches() {
    let home = Home::new();
    let fake = FakeDaemon::new("alpha");
    fake.set_features(vec![Capability::Channels]);
    home.fakes.add(&fake);
    let hub = home.start();
    let patched = hub.client_with(json!({ "requestFeedPatches": true }));
    let plain = hub.client();
    let mut held: RequestFeed = serde_json::from_value(patched.call(attach::names::NOTIFICATIONS_SUBSCRIBE, json!({})).unwrap()).unwrap();
    plain.call(attach::names::NOTIFICATIONS_SUBSCRIBE, json!({})).unwrap();
    let target = patched.add_target("alpha").id;
    patched.wait_status(&target, ConnectionStatus::Connected);
    fake.register_channel("ch1", "deployer");
    let patches = |msgs: &[Message]| -> Vec<attach::RequestFeedPatch> {
        msgs.iter().filter_map(|m| match m {
            Message::Notification { method, params } if method == attach::names::NOTIFICATIONS_REQUESTS_PATCH => serde_json::from_value(params.clone()).ok(),
            _ => None,
        }).collect()
    };
    let wholes = |msgs: &[Message]| msgs.iter().filter(|m| matches!(m, Message::Notification { method, .. } if method == attach::names::NOTIFICATIONS_REQUESTS)).count();

    let (mut seen, mut plain_seen) = (Vec::new(), Vec::new());
    fake.raise_inbox(dialog("d1"));
    wait_until("the first patch", || { seen.extend(patched.drain()); !patches(&seen).is_empty() });
    fake.raise_inbox(dialog("d2"));
    wait_until("the second patch", || { seen.extend(patched.drain()); patches(&seen).len() >= 2 });
    let got = patches(&seen);
    assert_eq!(wholes(&seen), 0, "no whole list to a window that applies patches");
    assert_eq!((got[0].base, got[0].set.len(), got[0].remove.len()), (held.revision, 1, 0));
    assert_eq!(got[1].set.len(), 1, "only the new entry: {:?}", got[1]);
    assert_eq!(got[1].set[0].location.request_id, RequestId::new("d2"));
    for p in &got {
        assert!(held.apply(p), "each patch applies to what the window holds");
    }
    let current: RequestFeed = serde_json::from_value(plain.call(attach::names::NOTIFICATIONS_SUBSCRIBE, json!({})).unwrap()).unwrap();
    assert_eq!(held, current);
    wait_until("the plain window's lists", || { plain_seen.extend(plain.drain()); wholes(&plain_seen) >= 2 });
    assert!(patches(&plain_seen).is_empty());
    hub.shutdown();
}
