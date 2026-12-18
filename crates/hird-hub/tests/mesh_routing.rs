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

#[test]
fn connection_diagnostics_refresh_is_opt_in_paged_and_survives_reattach() {
    use hird_hub::protocol::names::*;
    use hird_protocol::rpc::Message;
    let home = Home::new();
    let alpha = FakeDaemon::new("alpha");
    home.fakes.add(&alpha);
    let hub = home.start();
    let c = hub.client();
    let target = c.add_target("alpha").id;
    c.wait_status(&target, ConnectionStatus::Connected);
    let caller = Address::new(&target, &ThreadId::new("t_caller"));
    let ask = |mut q: Value| {
        q["tool"] = json!("connectionDiagnostics");
        alpha
            .originate("mesh/query", json!({"caller":caller,"target":target,"query":q}))
            .unwrap()
    };
    let read = |q| answer(&alpha, ask(q)).unwrap();
    let notification = |client: &support::Client, name: &str| {
        let mut params = None;
        wait_until(name, || {
            while let Some(message) = client.link.try_recv() {
                if let Message::Notification { method, params: p } = message
                    && method == name
                {
                    params = Some(p);
                    return true;
                }
            }
            false
        });
        params.unwrap()
    };
    let hello = json!({"connectionDiagnostics":true,"viewLease":"private-lease"});
    let phone = hub.client_with(hello.clone());
    assert_eq!(notification(&phone, DIAGNOSTICS_CONFIG)["enabled"], false);
    let report = |client: &support::Client, request: Value, events: Value| {
        client
            .link
            .send(Message::notification(
                DIAGNOSTICS_EVENTS,
                json!({"requestId":request,"events":events}),
            ))
            .unwrap();
    };
    let event = json!({"atMs":1,"kind":"timeout","value":8400,"detail":1});
    report(&phone, json!(0), json!([event]));
    phone.call(SETTINGS_GET, json!({})).unwrap();
    let disabled = read(json!({"fresh":true}));
    assert_eq!(disabled["status"], "disabled");
    assert!(!disabled.to_string().contains("timeout"));
    let id = disabled["client"].clone();
    c.call(SETTINGS_UPDATE, json!({"diagnosticTelemetry":true})).unwrap();
    assert_eq!(notification(&phone, DIAGNOSTICS_CONFIG)["enabled"], true);
    assert_eq!(notification(&c, DIAGNOSTICS_CONFIG)["enabled"], true);
    let request = ask(json!({"fresh":true}));
    let rid = notification(&phone, DIAGNOSTICS_REQUEST)["requestId"].clone();
    assert_ne!(rid, 0);
    assert_eq!(read(json!({"fresh":true}))["status"], "busy");
    report(&phone, json!(999), json!([{"atMs":9,"kind":"retry","value":44,"detail":0}]));
    report(
        &phone,
        rid.clone(),
        json!([{"atMs":9,"kind":"private-text","value":0,"detail":0}]),
    );
    report(
        &phone,
        rid.clone(),
        json!([{"atMs":9,"kind":"retry","value":0,"detail":0,"extra":"private-data"}]),
    );
    report(&phone, rid.clone(), json!(vec![event.clone(); 129]));
    report(&phone, rid, json!([event, event]));
    let fresh = answer(&alpha, request).unwrap();
    assert_eq!(fresh["status"], "fresh");
    assert_eq!(fresh["tool"], "connectionDiagnostics");
    assert!(!fresh.to_string().contains("private"));
    let events = fresh["events"].as_array().unwrap();
    assert_eq!(events.iter().filter(|e| e["source"] == "phone").count(), 1);
    assert_eq!(events.last().unwrap()["kind"], "timeout");
    let page = read(json!({"limit":1}));
    assert_eq!(page["events"].as_array().unwrap().len(), 1);
    let older = read(json!({"cursor":page["cursor"]}));
    assert_eq!(older["events"].as_array().unwrap(), &events[1..]);
    assert_eq!(
        answer(&alpha, ask(json!({"cursor":"oops"}))).unwrap_err().code,
        ErrorCode::InvalidParams
    );

    // The reader gets a deadline even if the attached phone stops answering.
    let silent = read(json!({"client":id,"fresh":true}));
    assert_eq!(silent["status"], "timeout");
    let expired = notification(&phone, DIAGNOSTICS_REQUEST)["requestId"].clone();
    let pending = ask(json!({"fresh":true}));
    notification(&phone, DIAGNOSTICS_REQUEST);
    report(&phone, expired, json!([{"atMs":9,"kind":"retry","value":44,"detail":0}]));
    phone.call(SETTINGS_GET, json!({})).unwrap();
    drop(phone);
    assert_eq!(answer(&alpha, pending).unwrap()["status"], "offline");
    let offline = read(json!({"fresh":true}));
    assert_eq!(offline["status"], "offline");
    assert!(offline.to_string().contains("peerClosed"));
    assert!(offline.to_string().contains("bytes"));
    assert!(!offline.to_string().contains("retry"));
    assert!(offline.to_string().contains("timeout"));

    let previous = hub.client_with(hello.clone());
    let phone = hub.client_with(hello);
    // A stale socket cannot report on behalf of the reattached phone.
    report(&previous, json!(0), json!([{"atMs":5,"kind":"retry","value":55,"detail":0}]));
    previous.call(SETTINGS_GET, json!({})).unwrap();
    drop(previous);
    assert_eq!(notification(&phone, DIAGNOSTICS_CONFIG)["enabled"], true);
    report(
        &phone,
        json!(0),
        json!([event,{"atMs":2,"kind":"retry","value":50,"detail":0}]),
    );
    phone.call(SETTINGS_GET, json!({})).unwrap();
    let cached = read(json!({}));
    assert_eq!(cached["client"], id);
    assert_eq!(
        cached["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["source"] == "phone")
            .count(),
        2
    );
    let request = ask(json!({"fresh":true}));
    notification(&phone, DIAGNOSTICS_REQUEST);
    c.call(SETTINGS_UPDATE, json!({"diagnosticTelemetry":false})).unwrap();
    let cancelled = answer(&alpha, request).unwrap();
    assert_eq!(cancelled["status"], "disabled");
    assert!(!cancelled.to_string().contains("phone"));
    assert_eq!(notification(&phone, DIAGNOSTICS_CONFIG)["enabled"], false);
    hub.shutdown();
}

/// One project on two targets (cross-machine-projects): the hub says where it is, lists its
/// threads on both from the index, and filters `findThreads` by its name — never asking a daemon.
#[test]
fn a_project_on_several_targets_is_listed_and_found_from_the_index() {
    let home = Home::new();
    let alpha = FakeDaemon::new("alpha");
    let beta = FakeDaemon::new("beta");
    let project = |id: &str, name: &str, folder: &str, origin: Option<&str>| -> hird_protocol::Project {
        serde_json::from_value(json!({
            "id": id, "name": name, "folder": folder, "createdAt": "2026-12-01T00:00:00Z",
            "iconRepoIdentity": origin.map_or(json!({"state": "absent"}), |o| json!({"state": "known", "origin": o, "relativeFolder": "."})),
        }))
        .unwrap()
    };
    alpha.set_projects(vec![project("pa", "App", "/home/u/app", Some("github.com/acme/app")), project("pz", "Other", "/home/u/other", None)]);
    beta.set_projects(vec![project("pb", "App", "/srv/app", Some("github.com/acme/app")), project("pw", "Web", "/srv/web", Some("github.com/acme/web"))]);
    let thread = |fake: &FakeDaemon, id: &str, project: &str, state: hird_protocol::ThreadState| {
        let mut s = support::fake_daemon::summary(id);
        s.state = state;
        s.title = format!("deploy {id}");
        s.project = Some(serde_json::from_value(json!({"kind": "user", "id": project, "path": "/x", "displayName": "App"})).unwrap());
        fake.add_thread_with(s);
    };
    thread(&alpha, "t_caller", "pa", hird_protocol::ThreadState::Running);
    thread(&alpha, "t_mine", "pa", hird_protocol::ThreadState::Running);
    thread(&beta, "t_theirs", "pb", hird_protocol::ThreadState::Running);
    thread(&beta, "t_web", "pw", hird_protocol::ThreadState::Running);
    home.fakes.add(&alpha);
    home.fakes.add(&beta);
    let hub = home.start();
    let c = hub.client();
    let a = c.add_target("alpha").id;
    let b = c.add_target("beta").id;
    c.wait_status(&a, ConnectionStatus::Connected);
    c.wait_status(&b, ConnectionStatus::Connected);
    wait_until("both indexes", || {
        home.cache().threads(&a).map(|t| t.len() == 2).unwrap_or(false) && home.cache().threads(&b).map(|t| t.len() == 2).unwrap_or(false)
            && home.cache().projects(&b).map(|p| p.len() == 2).unwrap_or(false)
    });
    let caller = Address::new(&a, &ThreadId::new("t_caller"));
    let identity = json!({"state": "known", "origin": "github.com/acme/app", "relativeFolder": "."});

    let id = alpha.originate("mesh/query", json!({ "caller": caller, "target": a, "query": { "tool": "listTargets", "project": { "identity": identity } } })).unwrap();
    let r = answer(&alpha, id).unwrap();
    let projects = r["projects"].as_array().unwrap();
    assert_eq!(projects.len(), 1);
    let folders: Vec<_> = projects[0]["checkouts"].as_array().unwrap().iter().map(|c| (c["targetName"].as_str().unwrap(), c["folder"].as_str().unwrap())).collect();
    assert_eq!(folders, [("alpha", "/home/u/app"), ("beta", "/srv/app")]);

    let id = alpha.originate("mesh/query", json!({ "caller": caller, "target": a, "query": { "tool": "projectThreads", "project": { "identity": identity } } })).unwrap();
    let r = answer(&alpha, id).unwrap();
    assert_eq!(r["tool"], "projectThreads");
    assert_eq!(r["total"], 2, "both machines, the caller left out: {r}");
    assert_eq!(r["targets"], json!(["alpha", "beta"]));
    let mut found: Vec<_> = r["threads"].as_array().unwrap().iter().map(|t| t["peer"]["address"].as_str().unwrap().to_owned()).collect();
    found.sort();
    // Target ids are random, so compare as sets: the order of the page is by activity.
    let mut want = vec![Address::new(&a, &ThreadId::new("t_mine")).as_str().to_owned(), Address::new(&b, &ThreadId::new("t_theirs")).as_str().to_owned()];
    want.sort();
    assert_eq!(found, want);

    let id = alpha.originate("mesh/query", json!({ "caller": caller, "target": a, "query": { "tool": "findThreads", "query": "deploy", "project": "app" } })).unwrap();
    let r = answer(&alpha, id).unwrap();
    assert_eq!(r["total"], 3, "the web project's thread is left out: {r}");
    assert_eq!(beta.queries() + alpha.queries(), 0, "no fan-out to the daemons");
}

/// Cloning a project for a worker (cross-machine-projects): the clone queries go only to a
/// destination that announces `meshClone`; a bundle chunk is relayed as it is up to its bound
/// and refused beyond it, before it reaches the destination; and the destination's answer
/// comes back to the caller. Nothing else carries the bytes: the same `mesh/query` relay, over
/// the connections the hub already has.
#[test]
fn clone_queries_reach_only_a_capable_destination_and_chunks_are_bounded() {
    use base64::Engine as _;
    let home = Home::new();
    let alpha = FakeDaemon::new("alpha");
    let old = FakeDaemon::new("old");
    // An older hirdd: it announces its features, without these.
    old.set_features(vec![hird_protocol::Capability::FileView]);
    let gpu = FakeDaemon::new("gpu");
    gpu.set_features(vec![hird_protocol::Capability::MeshClone, hird_protocol::Capability::ProjectsFolder]);
    home.fakes.add(&alpha);
    home.fakes.add(&old);
    home.fakes.add(&gpu);
    let hub = home.start();
    let c = hub.client();
    let a = c.add_target("alpha").id;
    let o = c.add_target("old").id;
    let g = c.add_target("gpu").id;
    for t in [&a, &o, &g] {
        c.wait_status(t, ConnectionStatus::Connected);
    }
    let caller = Address::new(&a, &ThreadId::new("t_caller"));
    let identity = json!({ "state": "known", "origin": "github.com/acme/app", "relativeFolder": "." });

    // An older destination: refused in words by the hub, never asked.
    let id = alpha.originate("mesh/query", json!({ "caller": caller, "target": o, "query": { "tool": "cloneCheck", "identity": identity, "folderName": "app" } })).unwrap();
    let e = answer(&alpha, id).unwrap_err();
    assert_eq!(e.code, ErrorCode::CapabilityMissing);
    assert!(e.message.contains("old's hirdd cannot clone a project for a worker"), "{}", e.message);
    assert_eq!(old.queries(), 0);

    // A chunk at its bound is relayed unchanged, and the answer comes back.
    let bytes = vec![7u8; hird_protocol::CLONE_CHUNK_MAX];
    let data = base64::engine::general_purpose::STANDARD.encode(&bytes);
    let id = alpha.originate("mesh/query", json!({ "caller": caller, "target": g, "query": { "tool": "cloneChunk", "opId": "cl_1", "offset": 0, "total": bytes.len() * 2, "data": data } })).unwrap();
    let r = answer(&alpha, id).unwrap();
    assert_eq!(r["tool"], "cloneChunk");
    assert_eq!(r["state"], "needsBundle");
    assert_eq!(r["received"], bytes.len());
    assert_eq!(gpu.last_query().unwrap()["data"], data, "the bytes cross unchanged");

    // One byte more is refused before it reaches the destination.
    let too_big = base64::engine::general_purpose::STANDARD.encode(vec![7u8; hird_protocol::CLONE_CHUNK_MAX + 3]);
    let before = gpu.queries();
    let id = alpha.originate("mesh/query", json!({ "caller": caller, "target": g, "query": { "tool": "cloneChunk", "opId": "cl_1", "offset": bytes.len(), "total": bytes.len() * 2, "data": too_big } })).unwrap();
    assert_eq!(answer(&alpha, id).unwrap_err().code, ErrorCode::InvalidParams);
    assert_eq!(gpu.queries(), before);

    // Start and status go through the same way; the caller must still be the source's own thread.
    let id = alpha.originate("mesh/query", json!({ "caller": caller, "target": g, "query": { "tool": "cloneStatus", "opId": "cl_1", "cancel": true } })).unwrap();
    assert_eq!(answer(&alpha, id).unwrap()["tool"], "cloneStatus");
    assert_eq!(gpu.last_query().unwrap()["cancel"], true);
    let forged = Address::new(&g, &ThreadId::new("t_x"));
    let id = alpha.originate("mesh/query", json!({ "caller": forged, "target": g, "query": { "tool": "cloneStatus", "opId": "cl_1" } })).unwrap();
    assert_eq!(answer(&alpha, id).unwrap_err().code, ErrorCode::PolicyDenied);

    // The window learns which targets keep a projects folder.
    let folder = |t: &hird_protocol::TargetId| c.targets().into_iter().find(|e| &e.id == t).and_then(|e| e.state.daemon).map(|d| d.projects_folder);
    assert_eq!(folder(&g), Some(true));
    assert_eq!(folder(&o), Some(false));
    // A window's projects folder request to a target without it is refused by the hub.
    assert_eq!(c.routed(&o, "target/projectsFolder", json!({})).unwrap_err().code, ErrorCode::CapabilityMissing);
}
