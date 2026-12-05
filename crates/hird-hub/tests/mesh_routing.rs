//! The hub's own part of agents' mesh queries (docs/10-agent-mesh.md#listing-is-scoped-and-bounded):
//! a caller must belong to the target its query came from; `findThreads` and `listTargets` are
//! answered from the index when possible; live reads are bounded even if a target goes silent.

mod support;

use serde_json::{Value, json};
use support::{FakeDaemon, Home, wait_until};
use hird_protocol::attach::ConnectionStatus;
use hird_protocol::rpc::{ErrorCode, ErrorObject};
use hird_protocol::{Address, ThreadId};

fn answer(fake: &FakeDaemon, id: i64) -> Result<Value, ErrorObject> {
    let mut out = None;
    wait_until("the hub's answer", || {
        out = fake.peer_answer(id);
        out.is_some()
    });
    out.unwrap()
}

#[test]
fn mesh_queries_are_checked_and_fleet_questions_are_answered_from_the_index() {
    let home = Home::new();
    let alpha = FakeDaemon::new("alpha");
    let beta = FakeDaemon::new("beta");
    beta.add_thread("t_ci_integration_0001");
    beta.add_thread("t_other_0002");
    home.fakes.add(&alpha);
    home.fakes.add(&beta);
    let hub = home.start();
    let c = hub.client();
    let a = c.add_target("alpha").id;
    let b = c.add_target("beta").id;
    c.wait_status(&a, ConnectionStatus::Connected);
    c.wait_status(&b, ConnectionStatus::Connected);
    wait_until("beta's index", || home.cache().threads(&b).map(|t| t.len() == 2).unwrap_or(false));
    let caller = Address::new(&a, &ThreadId::new("t_caller"));

    // A caller that is not on the reporting target is refused.
    let forged = Address::new(&b, &ThreadId::new("t_other_0002"));
    let id = alpha.originate("mesh/query", json!({ "caller": forged, "target": b, "query": { "tool": "listModels" } })).unwrap();
    assert_eq!(answer(&alpha, id).unwrap_err().code, ErrorCode::PolicyDenied);

    // find by id prefix, across targets, from the hub's own index.
    let id = alpha.originate("mesh/query", json!({ "caller": caller, "target": a, "query": { "tool": "findThreads", "query": "t_ci_int" } })).unwrap();
    let r = answer(&alpha, id).unwrap();
    assert_eq!(r["tool"], "findThreads");
    assert_eq!(r["total"], 1);
    assert_eq!(r["results"][0]["thread"]["peer"]["address"], Address::new(&b, &ThreadId::new("t_ci_integration_0001")).as_str());
    assert_eq!(r["results"][0]["thread"]["peer"]["targetName"], "beta");
    assert_eq!(r["results"][0]["matched"], "id");
    // find by fuzzy title ("thread t_ci_integration_0001" is the fake's title).
    let id = alpha.originate("mesh/query", json!({ "caller": caller, "target": a, "query": { "tool": "findThreads", "query": "thred other" } })).unwrap();
    let r = answer(&alpha, id).unwrap();
    assert_eq!(r["total"], 1, "{r}");
    assert_eq!(r["results"][0]["matched"], "title");
    // Neither question reached a daemon as a query.
    assert_eq!(beta.queries() + alpha.queries(), 0, "no fan-out to the daemons");

    // listTargets: names, reachability, counts.
    let id = alpha.originate("mesh/query", json!({ "caller": caller, "target": a, "query": { "tool": "listTargets" } })).unwrap();
    let r = answer(&alpha, id).unwrap();
    let targets = r["targets"].as_array().unwrap();
    assert_eq!(targets.len(), 2);
    assert!(targets.iter().all(|t| t["reachable"] == true && t["activeThreads"] == 0));
    assert!(targets.iter().any(|t| t["name"] == "beta"));
}

#[test]
fn mesh_reads_keep_partial_results_when_a_connected_target_does_not_answer() {
    let home = Home::new();
    let alpha = FakeDaemon::new("alpha");
    let beta = FakeDaemon::new("beta");
    let gamma = FakeDaemon::new("gamma");
    let thread = "t_hidden_1234";
    alpha.hide(support::fake_daemon::summary(thread));
    beta.hold_mesh_reads();
    gamma.set_offline(true);
    for fake in [&alpha, &beta, &gamma] {
        home.fakes.add(fake);
    }
    let hub = home.start();
    let c = hub.client();
    let a = c.add_target("alpha").id;
    let b = c.add_target("beta").id;
    let g = c.add_target("gamma").id;
    c.wait_status(&a, ConnectionStatus::Connected);
    c.wait_status(&b, ConnectionStatus::Connected);
    c.wait_status(&g, ConnectionStatus::Offline);
    let caller = Address::new(&a, &ThreadId::new("t_caller"));

    let find = alpha.originate("mesh/query", json!({
        "caller": caller, "target": a, "query": { "tool": "findThreads", "query": thread }
    })).unwrap();
    let list = alpha.originate("mesh/query", json!({
        "caller": caller, "target": b, "query": { "tool": "listThreads", "filter": {} }
    })).unwrap();
    let read = alpha.originate("mesh/query", json!({
        "caller": caller, "target": b, "query": { "tool": "readThread", "thread": Address::new(&b, &ThreadId::new(thread)) }
    })).unwrap();
    wait_until("live lookup and reads reached beta", || beta.lookups().len() == 1 && beta.queries() == 2);

    let result = answer(&alpha, find).unwrap();
    assert_eq!(result["total"], 1, "{result}");
    assert_eq!(result["results"][0]["thread"]["peer"]["address"], Address::new(&a, &ThreadId::new(thread)).as_str());
    assert_eq!(result["unansweredTargets"], json!(["beta", "gamma"]));
    for id in [list, read] {
        assert_eq!(answer(&alpha, id).unwrap_err().message, "beta did not answer.");
    }

    // Replies that cross the deadline do not close the connection or settle another request.
    beta.release_mesh_reads();
    let list = alpha.originate("mesh/query", json!({
        "caller": caller, "target": b, "query": { "tool": "listThreads", "filter": {} }
    })).unwrap();
    assert_eq!(answer(&alpha, list).unwrap()["threads"], json!([]));
    assert_eq!(beta.connects(), 1);
}
