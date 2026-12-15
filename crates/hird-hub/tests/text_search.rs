//! Live text fan-out over the hub's existing connections.
mod support;

use hird_hub::protocol::names::THREADS_FIND_TEXT;
use hird_protocol::{Address, Capability, ThreadId, attach::ConnectionStatus, rpc::ErrorCode};
use serde_json::{Value, json};
use support::{FakeDaemon, Home, wait_until};

fn daemon(home: &Home, name: &str) -> FakeDaemon {
    let d = FakeDaemon::new(name);
    d.set_features(vec![Capability::TextSearch]);
    home.fakes.add(&d);
    d
}

fn hit(i: usize) -> Value {
    json!({"thread":format!("t{i}"), "kind":"user", "snippet":"Olá", "at":format!("2026-12-01T00:00:{i:02}Z"),
        "item":"i", "ranges":[{"start":0,"end":4}]})
}

#[test]
fn newest_first_with_cached_and_uncached_threads_and_query_bound_cursors() {
    let home = Home::new();
    let a = daemon(&home, "alpha");
    let b = daemon(&home, "beta");
    a.add_thread("t4");
    a.text_page(json!({"hits":[hit(4),hit(2)], "cursor":"target-secret", "backfill":{"indexed":4,"threads":5}}));
    b.text_page(json!({"hits":[hit(3)]}));
    let hub = home.start();
    let c = hub.client();
    let alpha = c.add_target("alpha").id;
    let beta = c.add_target("beta").id;
    c.wait_status(&alpha, ConnectionStatus::Connected);
    c.wait_status(&beta, ConnectionStatus::Connected);
    wait_until("cached title", || home.cache().threads(&alpha).unwrap().len() == 1);
    let page = c.call(THREADS_FIND_TEXT, json!({"query":"ola","prefix":true})).unwrap();
    assert_eq!(
        a.searches(),
        [json!({"query":"ola","prefix":true,"deadlineMs":700,"maxThreads":20})]
    );
    assert_eq!(page["notSearched"], json!([]));
    assert_eq!(page["backfill"], json!([{"target":alpha,"indexed":4,"threads":5}]));
    let hits = page["hits"].as_array().unwrap();
    assert_eq!(
        hits.iter().map(|h| h["thread"]["id"].as_str().unwrap()).collect::<Vec<_>>(),
        ["t4", "t3", "t2"]
    );
    assert_eq!(hits[0]["thread"]["title"], "thread t4");
    assert_eq!(hits[1]["thread"]["title"], "");
    assert_eq!(hits[1]["target"], json!(beta));
    assert_eq!(hits[1]["ranges"], hit(3)["ranges"]);
    assert!(!page.to_string().contains("target-secret"));
    let cursor = page["cursor"].as_str().unwrap();
    let next = json!({"query":"ola","prefix":true,"cursor":cursor});
    for args in [
        json!({"query":"ola","cursor":cursor}),
        json!({"query":"ola","prefix":true,"cursor":"foreign"}),
    ] {
        assert_eq!(c.call(THREADS_FIND_TEXT, args).unwrap_err().code, ErrorCode::InvalidParams);
    }
    assert!(hub.client().call(THREADS_FIND_TEXT, next.clone()).is_err());
    a.text_page(json!({"hits":[hit(2),hit(1)]}));
    let page = c.call(THREADS_FIND_TEXT, next).unwrap();
    assert_eq!(a.searches()[1]["cursor"], "target-secret");
    assert_eq!(b.searches().len(), 1);
    assert_eq!(page["hits"].as_array().unwrap().len(), 1);
    assert_eq!(page["hits"][0]["thread"]["id"], "t1");
    assert!(page.get("cursor").is_none());
}

#[test]
fn mesh_limits_the_merged_page_keeps_overflow_and_names_every_missed_machine() {
    let home = Home::new();
    let a = daemon(&home, "alpha");
    let b = daemon(&home, "beta");
    let slow = daemon(&home, "slow");
    slow.hold_mesh_reads();
    let _broken = daemon(&home, "broken");
    let old = daemon(&home, "old");
    old.set_features(vec![]);
    a.text_page(json!({"hits":(0..10).map(hit).collect::<Vec<_>>()}));
    b.text_page(json!({"hits":(10..20).map(hit).collect::<Vec<_>>()}));
    let hub = home.start();
    let c = hub.client();
    let alpha = c.add_target("alpha").id;
    c.wait_status(&alpha, ConnectionStatus::Connected);
    for name in ["beta", "old", "slow", "broken"] {
        c.wait_status(&c.add_target(name).id, ConnectionStatus::Connected);
    }
    c.call(
        "hub/targets/add",
        json!({"name":"away","transport":{"kind":"local"},"enabled":false}),
    )
    .unwrap();
    let caller = Address::new(&alpha, &ThreadId::new("caller"));
    let ask = |args: Value| {
        let id = a
            .originate("mesh/query", json!({"caller":caller,"target":alpha,"query":args}))
            .unwrap();
        let mut answer = None;
        wait_until("mesh page", || {
            answer = a.peer_answer(id);
            answer.is_some()
        });
        answer.unwrap().unwrap()
    };
    let page = ask(json!({"tool":"searchText","query":"ola"}));
    slow.release_mesh_reads();
    assert_eq!(page["tool"], "searchText");
    assert_eq!(page["results"].as_array().unwrap().len(), 10);
    assert_eq!(page["results"][0]["at"], hit(19)["at"]);
    assert_eq!(page["results"][0]["thread"]["peer"]["targetName"], "beta");
    assert_eq!(
        a.searches(),
        [json!({"query":"ola","prefix":false,"deadlineMs":700,"maxThreads":10,"maxBytes":4096})]
    );
    assert!(old.searches().is_empty());
    assert!(!page.to_string().contains("private"));
    let missed = page["notSearched"].as_array().unwrap();
    assert_eq!(missed.len(), 4);
    for (name, why) in [("old", "unsupported"), ("away", "offline"), ("slow", "late"), ("broken", "failed")] {
        assert!(missed.contains(&json!({"target":name,"reason":why})), "{page}");
    }
    let rest = ask(json!({"tool":"searchText","query":"ola","cursor":page["cursor"]}));
    assert_eq!(rest["results"].as_array().unwrap().len(), 10);
    assert_eq!(rest["results"][0]["at"], hit(9)["at"]);
    assert!(rest.get("cursor").is_none());
    assert_eq!(a.searches().len(), 1);
    let only = ask(json!({"tool":"searchText","query":"ola","onlyTarget":alpha}));
    assert!(only.get("notSearched").is_none());
    assert_eq!(b.searches().len(), 1);
}
