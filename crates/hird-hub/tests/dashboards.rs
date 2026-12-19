//! Dashboards in the hub (docs/19-dashboards.md): a window watches one dashboard and gets its
//! snapshot, then its changes; only the watching window gets them; a reconnect pushes the fresh
//! snapshot; the last unwatch reaches the target. The Settled flag of a dashboard's owner
//! reaches its target, and `dashboardList` is answered from the hub's index.

mod support;

use hird_protocol::Capability;
use hird_protocol::attach::{ConnectionStatus, names};
use hird_protocol::rpc::{ErrorCode, ErrorObject, Message};
use hird_protocol::{Address, TargetId, ThreadId};
use serde_json::{Value, json};
use support::{FakeDaemon, Home, wait_until};

fn summary(target: &TargetId, rev: u64) -> Value {
    json!({ "id": Address::new(target, &ThreadId::new("t_dash")), "thread": "t_dash", "title": "Board", "ownerTitle": "owner",
            "metricCount": 1, "published": true, "rev": rev })
}

fn value(target: &TargetId, v: u64) -> Value {
    json!({ "value": v, "updatedAt": 1, "updatedBy": Address::new(target, &ThreadId::new("t_dash")) })
}

fn snapshot(target: &TargetId, rev: u64) -> Value {
    json!({ "thread": "t_dash", "rev": rev, "published": true, "access": [],
            "spec": { "title": "Board", "metrics": { "m": { "type": "number", "label": "M" } }, "layout": [] },
            "values": { "m": value(target, rev) } })
}

fn calls(fake: &FakeDaemon, method: &str) -> Vec<Value> {
    fake.dashboard_calls().into_iter().filter(|(m, _)| m == method).map(|(_, p)| p).collect()
}

fn notes(messages: &[Message], method: &str) -> Vec<Value> {
    messages
        .iter()
        .filter_map(|m| match m {
            Message::Notification { method: m, params } if m == method => Some(params.clone()),
            _ => None,
        })
        .collect()
}

fn answer(fake: &FakeDaemon, id: i64) -> Result<Value, ErrorObject> {
    let mut out = None;
    wait_until("the hub's answer", || {
        out = fake.peer_answer(id);
        out.is_some()
    });
    out.unwrap()
}

#[test]
fn a_watched_dashboard_reaches_only_its_window_and_comes_back_after_a_reconnect() {
    let home = Home::new();
    let fake = FakeDaemon::new("owner");
    let old = FakeDaemon::new("old");
    fake.set_features(vec![Capability::Dashboards]);
    home.fakes.add(&fake);
    home.fakes.add(&old);
    let hub = home.start();
    let w1 = hub.client();
    let w2 = hub.client();
    // Listed as soon as the target connects (the address is opaque here).
    fake.set_dashboards(vec![summary(&TargetId::new("owner"), 1)]);
    let t = w1.add_target("owner").id;
    let o = w1.add_target("old").id;
    fake.set_dashboard_snapshot("t_dash", snapshot(&t, 1));
    w1.wait_status(&t, ConnectionStatus::Connected);
    w1.wait_status(&o, ConnectionStatus::Connected);
    wait_until("the list", || !calls(&fake, "dashboard/list").is_empty());
    // The owner is not settled: the target is told so once it connects.
    wait_until("the settled flag", || calls(&fake, "dashboard/settled").iter().any(|p| p["thread"] == "t_dash" && p["settled"] == false));

    // A target without the feature refuses with a sentence.
    let e = w1.call(names::DASHBOARD_WATCH, json!({ "target": o, "thread": "t_dash" })).unwrap_err();
    assert_eq!(e.code, ErrorCode::CapabilityMissing);
    assert!(e.message.contains("old"), "{}", e.message);

    let snap = w1.call(names::DASHBOARD_WATCH, json!({ "target": t, "thread": "t_dash" })).expect("watch");
    assert_eq!(snap["rev"], 1);
    assert_eq!(snap["spec"]["title"], "Board");
    assert_eq!(calls(&fake, "dashboard/watch").len(), 1);

    // A change: a delta to the watching window only.
    w1.drain();
    w2.drain();
    fake.originate_notification("dashboard/changed", json!({ "thread": "t_dash", "rev": 2, "published": true, "summary": summary(&t, 2),
        "values": { "m": value(&t, 2) } }));
    let mut seen = Vec::new();
    wait_until("the delta", || {
        seen.extend(w1.drain());
        !notes(&seen, names::DASHBOARD_DELTA).is_empty()
    });
    let delta = &notes(&seen, names::DASHBOARD_DELTA)[0];
    assert_eq!(delta["rev"], 2);
    assert_eq!(delta["reset"], false);
    assert_eq!(delta["values"]["m"]["value"], 2);
    assert_eq!(delta["target"], json!(t));
    assert!(notes(&seen, names::DASHBOARD_SPEC).is_empty(), "no spec in that change");
    assert!(notes(&w2.drain(), names::DASHBOARD_DELTA).is_empty(), "the other window watches nothing");

    // The agent settles the owner: the target hears it.
    w1.call("hub/view/set", json!({ "target": t, "threadId": "t_dash", "settled": true })).expect("settle");
    wait_until("settled", || calls(&fake, "dashboard/settled").iter().any(|p| p["settled"] == true));

    // A reconnect: watched again, the fresh snapshot pushed whole, and the flag sent again.
    fake.set_dashboard_snapshot("t_dash", snapshot(&t, 5));
    let settled_before = calls(&fake, "dashboard/settled").len();
    fake.kill_connections();
    let mut seen = Vec::new();
    wait_until("the reset", || {
        seen.extend(w1.drain());
        notes(&seen, names::DASHBOARD_DELTA).iter().any(|d| d["reset"] == true)
    });
    let reset = notes(&seen, names::DASHBOARD_DELTA).into_iter().find(|d| d["reset"] == true).unwrap();
    assert_eq!(reset["rev"], 5);
    assert_eq!(reset["values"]["m"]["value"], 5);
    assert_eq!(notes(&seen, names::DASHBOARD_SPEC)[0]["rev"], 5);
    assert_eq!(calls(&fake, "dashboard/watch").len(), 2);
    wait_until("settled again", || calls(&fake, "dashboard/settled").len() > settled_before);
    assert_eq!(calls(&fake, "dashboard/settled").last().unwrap()["settled"], true);

    // A second watcher, then both leave: one unwatch, after the last.
    w2.call(names::DASHBOARD_WATCH, json!({ "target": t, "thread": "t_dash" })).expect("watch 2");
    w1.call(names::DASHBOARD_UNWATCH, json!({ "target": t, "thread": "t_dash" })).expect("unwatch");
    assert!(calls(&fake, "dashboard/unwatch").is_empty(), "w2 still watches");
    drop(w2);
    wait_until("the unwatch", || calls(&fake, "dashboard/unwatch").len() == 1);
}

#[test]
fn dashboard_list_is_answered_from_the_index() {
    let home = Home::new();
    let fake = FakeDaemon::new("owner");
    let old = FakeDaemon::new("old");
    fake.set_features(vec![Capability::Dashboards]);
    home.fakes.add(&fake);
    home.fakes.add(&old);
    let hub = home.start();
    let c = hub.client();
    let mut draft = summary(&TargetId::new("owner"), 1);
    draft["thread"] = json!("t_draft");
    draft["published"] = json!(false);
    fake.set_dashboards(vec![summary(&TargetId::new("owner"), 1), draft]);
    let t = c.add_target("owner").id;
    let o = c.add_target("old").id;
    c.wait_status(&t, ConnectionStatus::Connected);
    c.wait_status(&o, ConnectionStatus::Connected);
    wait_until("the list", || !calls(&fake, "dashboard/list").is_empty());
    let caller = Address::new(&o, &ThreadId::new("t_caller"));
    let ask = |query: Value| {
        let mut r = Value::Null;
        wait_until("the dashboard indexed", || {
            let id = old.originate("mesh/query", json!({ "caller": caller, "target": o, "query": query.clone() })).unwrap();
            r = answer(&old, id).unwrap();
            r["dashboards"].as_array().is_some_and(|d| !d.is_empty())
        });
        r
    };
    let r = ask(json!({ "tool": "dashboardList", "caller": { "title": "me", "machine": "old" }, "all": true }));
    assert_eq!(r["tool"], "dashboardList");
    let listed = r["dashboards"].as_array().unwrap();
    assert_eq!(listed.len(), 1, "published only: {r}");
    assert_eq!(listed[0]["machine"], "owner");
    assert_eq!(listed[0]["write"], false);
    assert_eq!(r["unreachable"], json!(["old"]));
    assert_eq!(fake.queries(), 0, "no fan-out");

    // A point-to-point dashboard query to a target without the feature is refused.
    let dash = Address::new(&o, &ThreadId::new("t_x"));
    let id = old
        .originate("mesh/query", json!({ "caller": caller, "target": o, "query": { "tool": "dashboardGet", "dashboard": dash,
            "caller": { "title": "me", "machine": "old" } } }))
        .unwrap();
    assert_eq!(answer(&old, id).unwrap_err().code, ErrorCode::CapabilityMissing);
}
