//! Routed verification of a family whose recorded remote branch cannot answer.
mod support;

use serde_json::json;
use support::{FakeDaemon, Home};
use yaac_protocol::attach::{ConnectionStatus, names};
use yaac_protocol::methods::names as daemon;
use yaac_protocol::rpc::{ErrorCode, ErrorObject};
use yaac_protocol::{
    Address, Capability, InstanceId, Sha256Hex, ThreadFamilyAction, ThreadFamilyBlocker,
    ThreadFamilyEdge, ThreadFamilyForecastResult, ThreadFamilyMember, ThreadId,
};

fn member(address: Address, parent: Option<Address>, title: &str) -> ThreadFamilyMember {
    ThreadFamilyMember {
        address: address.clone(),
        parent,
        title: title.into(),
        instance: InstanceId::new("fixture"),
        store_key: "fixture".into(),
        native_id: format!("native-{address}"),
        incarnation: format!("incarnation-{address}"),
        revision: Sha256Hex::new("fixture"),
        archived: false,
        native_scope: address,
        blockers: vec![],
    }
}

#[test]
fn an_unreachable_remote_worker_blocks_the_whole_family_before_reserve() {
    let home = Home::new();
    let local = FakeDaemon::new("family-root");
    local.set_features(vec![Capability::ThreadFamilyRetention]);
    home.fakes.add(&local);
    let hub = home.start();
    let window = hub.client();
    let owner = window.add_target("family-root").id;
    window.wait_status(&owner, ConnectionStatus::Connected);
    let remote = window.add_target("unreachable-worker").id;
    let root = Address::new(&owner, &ThreadId::new("root"));
    let child = Address::new(&remote, &ThreadId::new("worker"));
    local.set_family_forecast(ThreadFamilyForecastResult {
        root: root.clone(),
        action: ThreadFamilyAction::Archive,
        members: vec![member(root.clone(), None, "Root fixture")],
        remote_branches: vec![ThreadFamilyEdge {
            parent: root.clone(),
            worker: child.clone(),
        }],
        blockers: vec![],
        windows_host_disk_unmeasured: None,
    });
    let review = window
        .call(
            names::THREAD_FAMILY_FORECAST,
            json!({ "root": root, "action": "archive" }),
        )
        .unwrap();
    assert!(review["digest"].is_null());
    assert_eq!(review["blockers"][0]["address"], child.as_str());
    assert_eq!(review["blockers"][0]["code"], "target_offline");
    assert!(
        review["blockers"][0]["detail"]
            .as_str()
            .unwrap()
            .contains("unreachable-worker")
    );
    assert!(window.call(names::THREAD_FAMILY_APPLY, json!({
        "cleanupId": "must-not-start", "opId": "fixture-apply", "planDigest": "a".repeat(64),
    })).is_err());
    assert!(local.family_mutations().is_empty());
    drop(window);
    hub.shutdown();
}

#[test]
fn routed_bulk_archive_reviews_the_family_once_and_skips_an_independent_blocked_root() {
    let home = Home::new();
    let local = FakeDaemon::new("bulk-family");
    local.set_features(vec![Capability::ThreadFamilyRetention]);
    home.fakes.add(&local);
    let hub = home.start();
    let window = hub.client();
    let id = window.add_target("bulk-family").id;
    window.wait_status(&id, ConnectionStatus::Connected);
    let address = |thread| Address::new(&id, &ThreadId::new(thread));
    let parent = address("parent");
    let child = address("child");
    let protected = address("protected");
    let child_row = member(child.clone(), Some(parent.clone()), "Worker");
    let mut needs_you = member(protected.clone(), None, "Independent");
    needs_you.blockers.push(ThreadFamilyBlocker {
        address: protected.clone(),
        code: "awaiting_user".into(),
        detail: "Approval pending".into(),
    });
    for (root, members) in [
        (
            parent.clone(),
            vec![member(parent.clone(), None, "Parent"), child_row.clone()],
        ),
        (child.clone(), vec![child_row]),
        (protected.clone(), vec![needs_you]),
    ] {
        local.set_family_forecast(ThreadFamilyForecastResult {
            root,
            action: ThreadFamilyAction::Archive,
            members,
            remote_branches: vec![],
            blockers: vec![],
            windows_host_disk_unmeasured: None,
        });
    }
    let review = window
        .call(
            names::THREAD_FAMILY_BULK_FORECAST,
            json!({ "roots": [child, parent, protected, child] }),
        )
        .unwrap();
    assert!(review["digest"].is_string());
    let included: Vec<_> = review["members"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["address"].as_str().unwrap())
        .collect();
    assert_eq!(included, [child.as_str(), parent.as_str()]);
    assert_eq!(review["blockers"].as_array().unwrap().len(), 1);
    assert_eq!(review["blockers"][0]["address"], protected.as_str());
    assert_eq!(
        review["blockers"][0]["detail"],
        "Skipped Independent. Approval pending"
    );
    assert!(
        local.family_mutations().is_empty(),
        "review alone made no changes"
    );
    drop(window);
    hub.shutdown();
}

#[test]
fn an_unknown_native_result_reads_the_original_command_status_without_repeating_apply() {
    let home = Home::new();
    let local = FakeDaemon::new("lost-ack");
    local.set_features(vec![Capability::ThreadFamilyRetention]);
    home.fakes.add(&local);
    let hub = home.start();
    let window = hub.client();
    let id = window.add_target("lost-ack").id;
    window.wait_status(&id, ConnectionStatus::Connected);
    let root = Address::new(&id, &ThreadId::new("root"));
    local.set_family_forecast(ThreadFamilyForecastResult {
        root: root.clone(),
        action: ThreadFamilyAction::Archive,
        members: vec![member(root.clone(), None, "Root")],
        remote_branches: vec![],
        blockers: vec![],
        windows_host_disk_unmeasured: Some(true),
    });
    for method in [
        daemon::HOUSEKEEPING_RESERVE,
        daemon::HOUSEKEEPING_RENEW,
        daemon::HOUSEKEEPING_RELEASE,
    ] {
        local.set_family_answer(method, Ok(json!({})));
    }
    local.set_family_answer(
        daemon::THREAD_FAMILY_APPLY,
        Err(ErrorObject::new(
            ErrorCode::OutcomeUnknown,
            "Fixture lost the acknowledgement",
        )),
    );
    assert!(local.family_mutations().is_empty());
    let cleanup = "lost-ack-fixture";
    let review = window
        .call(
            names::THREAD_FAMILY_FORECAST,
            json!({ "root": root, "action": "archive" }),
        )
        .unwrap();
    window.call(names::THREAD_FAMILY_APPLY, json!({ "cleanupId": cleanup, "opId": "fixture-apply", "planDigest": review["digest"] })).unwrap();
    let status = || {
        window
            .call(names::HOUSEKEEPING_STATUS, json!({ "cleanupId": cleanup }))
            .unwrap()
    };
    support::wait_until("the unknown operation to be journaled", || {
        status()["status"] == "needsReconciliation"
    });
    assert_eq!(status()["members"][0]["disposition"], "unresolved");
    local.set_family_answer(
        daemon::HOUSEKEEPING_STATUS,
        Ok(json!({ "status": "complete", "members": [{
        "address": root, "wasArchived": false, "archived": true, "disposition": "done",
    }] })),
    );
    support::wait_until("read-back to settle the accepted operation", || {
        status()["status"] == "complete"
    });
    assert_eq!(status()["members"][0]["archived"], true);
    let calls = local.family_calls();
    let applies: Vec<_> = calls
        .iter()
        .filter(|(method, _)| method == daemon::THREAD_FAMILY_APPLY)
        .collect();
    assert_eq!(applies.len(), 1);
    assert_eq!(applies[0].1["scope"], root.as_str());
    assert!(
        calls
            .iter()
            .any(|(method, args)| method == daemon::HOUSEKEEPING_STATUS
                && args["opId"] == applies[0].1["opId"])
    );
    let reopened = hub.client();
    let hello = reopened
        .call(names::HELLO, json!({ "build": support::BUILD }))
        .unwrap();
    assert_eq!(hello["latestFamilyRetention"]["cleanupId"], cleanup);
    assert_eq!(
        hello["latestFamilyRetention"]["result"]["status"],
        "complete"
    );
    assert_eq!(
        hello["latestFamilyRetention"]["result"]["windowsHostDiskUnmeasured"],
        true
    );
    drop(reopened);
    drop(window);
    hub.shutdown();

    let restarted = home.start();
    let from_disk = restarted.client();
    let hello = from_disk
        .call(names::HELLO, json!({ "build": support::BUILD }))
        .unwrap();
    assert_eq!(hello["latestFamilyRetention"]["cleanupId"], cleanup);
    assert_eq!(
        hello["latestFamilyRetention"]["result"]["members"][0]["address"],
        root.as_str()
    );
    assert_eq!(
        hello["latestFamilyRetention"]["result"]["windowsHostDiskUnmeasured"],
        true
    );
    assert_eq!(
        local
            .family_mutations()
            .iter()
            .filter(|method| method.as_str() == daemon::THREAD_FAMILY_APPLY)
            .count(),
        1
    );
    drop(from_disk);
    restarted.shutdown();
}

#[test]
fn restart_after_a_durable_pre_dispatch_intent_waits_for_the_target_and_seals_the_original_id() {
    let home = Home::new();
    let target = FakeDaemon::new("untouched-target");
    target.set_features(vec![Capability::ThreadFamilyRetention]);
    let first = home.start();
    let window = first.client();
    let id = window.add_target("untouched-target").id;
    let root = Address::new(&id, &ThreadId::new("uninvoked"));
    let root_member = member(root.clone(), None, "Untouched");
    let cleanup = "pre-dispatch-crash";
    let digest = "a".repeat(64);
    drop(window);
    first.shutdown();

    // Copy the exact durable rows that would precede dispatch. No family
    // command is sent to the fake target during setup.
    let file = home.paths().retention_file();
    let journal = rusqlite::Connection::open(file).unwrap();
    journal
        .execute_batch(
            "
        CREATE TABLE family_operations (
          cleanup_id TEXT PRIMARY KEY, accepting_op TEXT UNIQUE NOT NULL,
          plan TEXT NOT NULL, result TEXT NOT NULL
        );
        CREATE TABLE family_commands (
          op_id TEXT PRIMARY KEY, cleanup_id TEXT NOT NULL, target TEXT NOT NULL,
          method TEXT NOT NULL, input TEXT NOT NULL, outcome TEXT
        );
        CREATE INDEX family_commands_cleanup ON family_commands(cleanup_id);
        PRAGMA user_version=1;
    ",
        )
        .unwrap();
    let digest_ref = json!({
        "cleanupId": cleanup, "coordinatorEpoch": 1, "family": root,
        "planDigest": digest, "action": "archive",
    });
    let branch = json!({
        "root": root, "action": "archive", "members": [root_member], "blockers": [], "remoteBranches": [],
    });
    let plan = json!({
        "request": { "cleanupId": cleanup, "opId": "acceptance", "planDigest": digest },
        "guard_headroom": false, "branches": [branch],
    });
    journal
        .execute(
            "INSERT INTO family_operations VALUES (?1, 'acceptance', ?2, ?3)",
            rusqlite::params![
                cleanup,
                plan.to_string(),
                json!({"status": "running", "members": []}).to_string(),
            ],
        )
        .unwrap();
    let mut reserve = digest_ref.clone();
    reserve["opId"] = json!("reserved");
    reserve["branches"] = json!([branch]);
    reserve["memberCount"] = json!(1);
    reserve["guardHeadroom"] = json!(false);
    let mut apply = digest_ref;
    apply["opId"] = json!("never-dispatched");
    apply["scope"] = json!(root);
    for (method, input, outcome) in [
        (
            daemon::HOUSEKEEPING_RESERVE,
            reserve,
            Some(json!({"result": {}}).to_string()),
        ),
        (daemon::THREAD_FAMILY_APPLY, apply, None),
    ] {
        journal
            .execute(
                "INSERT INTO family_commands VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                rusqlite::params![
                    input["opId"].as_str().unwrap(),
                    cleanup,
                    id.as_str(),
                    method,
                    input.to_string(),
                    outcome,
                ],
            )
            .unwrap();
    }
    drop(journal);

    assert!(target.family_calls().is_empty());
    let hub = home.start();
    let window = hub.client();
    let status = || {
        window
            .call(names::HOUSEKEEPING_STATUS, json!({ "cleanupId": cleanup }))
            .unwrap()
    };
    support::wait_until("a named offline read-back in the durable status", || {
        let current = status();
        current["status"] == "needsReconciliation"
            && current["stopReason"]
                .as_str()
                .is_some_and(|s| s.contains("untouched-target"))
    });

    target.set_family_answer(
        daemon::HOUSEKEEPING_STATUS,
        Ok(json!({"status": "notStarted", "members": []})),
    );
    target.set_family_answer(daemon::HOUSEKEEPING_RELEASE, Ok(json!({})));
    home.fakes.add(&target);
    window
        .call(names::TARGETS_ENABLE, json!({ "id": id, "enabled": false }))
        .unwrap();
    window
        .call(names::TARGETS_ENABLE, json!({ "id": id, "enabled": true }))
        .unwrap();
    window.wait_status(&id, ConnectionStatus::Connected);
    support::wait_until("recovery settles the untouched command", || {
        status()["status"] == "stopped"
    });
    assert_eq!(status()["members"][0]["address"], root.as_str());
    assert!(status()["members"][0]["archived"].is_null());
    assert!(
        status()["stopReason"]
            .as_str()
            .unwrap()
            .contains("before a native action started")
    );
    let calls = target.family_calls();
    assert!(
        calls
            .iter()
            .any(|(method, args)| method == daemon::HOUSEKEEPING_STATUS
                && args["opId"] == "never-dispatched")
    );
    assert_eq!(target.family_mutations(), [daemon::HOUSEKEEPING_RELEASE]);
    drop(window);
    hub.shutdown();
}

#[test]
fn corrupt_retention_journal_blocks_thread_writes_while_the_hub_serves_thread_reads() {
    let home = Home::new();
    let target = FakeDaemon::new("journal-target");
    target.add_thread("thread-readable");
    target.set_features(vec![Capability::ThreadFamilyRetention]);
    home.fakes.add(&target);
    let hub = home.start();
    let client = hub.client();
    let id = client.add_target("journal-target").id;
    client.wait_status(&id, ConnectionStatus::Connected);
    let read = |c: &support::Client| {
        c.routed(
            &id,
            daemon::THREAD_READ,
            json!({
                "threadId": "thread-readable", "cursor": null,
            }),
        )
    };
    assert!(read(&client).is_ok());
    drop(client);
    hub.shutdown();
    let file = home.paths().retention_file();
    std::fs::write(&file, b"not an SQLite database").unwrap();

    let hub = home.start();
    let client = hub.client();
    client.wait_status(&id, ConnectionStatus::Connected);
    assert!(read(&client).is_ok());
    let denied = client
        .routed(
            &id,
            daemon::THREAD_ARCHIVE,
            json!({
                "threadId": "thread-readable", "opId": "cannot-authorize-this",
            }),
        )
        .unwrap_err();
    assert_eq!(denied.code.as_str(), "retention_journal_unavailable");
    assert!(
        client
            .call(
                names::HOUSEKEEPING_STATUS,
                json!({ "cleanupId": "unreadable" })
            )
            .is_err()
    );
    assert!(target.family_mutations().is_empty());
    drop(client);
    hub.shutdown();
}


#[test]
fn routed_delete_closes_the_source_gateway_before_dispatch_and_commits_only_verified_removal() {
    let home = Home::new();
    let local = FakeDaemon::new("delete-owner");
    let gateway = FakeDaemon::new("delete-sender");
    for target in [&local, &gateway] {
        target.set_features(vec![Capability::ThreadFamilyRetention, Capability::ThreadFamilyDelete]);
        home.fakes.add(target);
    }
    let hub = home.start();
    let window = hub.client();
    let owner = window.add_target("delete-owner").id;
    let sender = window.add_target("delete-sender").id;
    window.wait_status(&owner, ConnectionStatus::Connected);
    window.wait_status(&sender, ConnectionStatus::Connected);
    let root = Address::new(&owner, &ThreadId::new("root"));
    local.set_family_forecast(ThreadFamilyForecastResult {
        root: root.clone(),
        action: ThreadFamilyAction::Delete,
        members: vec![member(root.clone(), None, "Delete fixture")],
        remote_branches: vec![],
        blockers: vec![],
        windows_host_disk_unmeasured: None,
    });
    for target in [&local, &gateway] {
        for method in [daemon::HOUSEKEEPING_RESERVE, daemon::HOUSEKEEPING_RENEW,
            daemon::THREAD_FAMILY_COMMIT_DELETE, daemon::HOUSEKEEPING_RELEASE] {
            target.set_family_answer(method, Ok(json!({})));
        }
        target.set_family_answer(daemon::HOUSEKEEPING_STATUS, Ok(json!({ "status": "complete", "members": [] })));
    }
    local.set_family_answer(daemon::THREAD_FAMILY_APPLY, Ok(json!({
        "members": [{ "address": root, "wasArchived": false, "disposition": "deleted" }],
    })));
    let review = window.call(names::THREAD_FAMILY_FORECAST, json!({ "root": root, "action": "delete" })).unwrap();
    assert!(review["digest"].is_string());
    assert!(local.family_mutations().is_empty() && gateway.family_mutations().is_empty());
    window.call(names::TARGETS_ENABLE, json!({ "id": sender, "enabled": false })).unwrap();
    window.wait_status(&sender, ConnectionStatus::Disabled);
    let legacy = window.routed(&owner, daemon::THREAD_DELETE, json!({
        "threadId": "root", "opId": "disabled-singleton", "alsoInHarness": true,
    })).unwrap_err();
    assert_eq!(legacy.code.as_str(), "admission_unavailable");
    assert!(legacy.message.contains("delete-sender"));
    let refused = window.call(names::THREAD_FAMILY_APPLY, json!({ "cleanupId": "disabled-after-review",
        "opId": "disabled-apply", "planDigest": review["digest"] })).unwrap_err();
    assert_eq!(refused.code.as_str(), "admission_unavailable");
    assert!(refused.message.contains("delete-sender"));
    let blocked = window.call(names::THREAD_FAMILY_FORECAST, json!({ "root": root, "action": "delete" })).unwrap();
    assert!(blocked["digest"].is_null());
    assert_eq!(blocked["blockers"][0]["code"], "admission_unavailable");
    assert!(local.family_mutations().is_empty() && gateway.family_mutations().is_empty());
    window.call(names::TARGETS_ENABLE, json!({ "id": sender, "enabled": true })).unwrap();
    window.wait_status(&sender, ConnectionStatus::Connected);
    let review = window.call(names::THREAD_FAMILY_FORECAST, json!({ "root": root, "action": "delete" })).unwrap();
    assert!(review["digest"].is_string());
    let cleanup = "delete-fixture";
    window.call(names::THREAD_FAMILY_APPLY, json!({ "cleanupId": cleanup, "opId": "fixture-delete",
        "planDigest": review["digest"] })).unwrap();
    support::wait_until("Delete settles", || {
        window.call(names::HOUSEKEEPING_STATUS, json!({ "cleanupId": cleanup })).unwrap()["status"] == "complete"
    });
    let gateway_calls = gateway.family_calls();
    let (name, reserve) = gateway_calls.first().unwrap();
    assert_eq!(name, daemon::HOUSEKEEPING_RESERVE);
    assert_eq!(reserve["branches"], json!([]));
    assert_eq!(reserve["deleteAddresses"], json!([root]));
    assert!(gateway_calls.iter().all(|(method, _)| method != daemon::THREAD_FAMILY_APPLY));
    let verified = gateway_calls.iter().position(|(method, params)|
        method == daemon::HOUSEKEEPING_STATUS && params["cleanupId"] == cleanup && params["opId"].is_null()).unwrap();
    let committed = gateway_calls.iter().position(|(method, _)|
        method == daemon::THREAD_FAMILY_COMMIT_DELETE).unwrap();
    assert!(verified < committed);
    assert_eq!(gateway_calls.iter().filter(|(method, params)|
        method == daemon::HOUSEKEEPING_STATUS && params["opId"].is_null()).count(), 2);
    let native_calls = local.family_mutations();
    let native = native_calls.iter().position(|method| method == daemon::THREAD_FAMILY_APPLY).unwrap();
    let commit = native_calls.iter().position(|method| method == daemon::THREAD_FAMILY_COMMIT_DELETE).unwrap();
    assert!(native < commit);
    assert_eq!(native_calls.iter().filter(|method| method.as_str() == daemon::THREAD_FAMILY_APPLY).count(), 1);
    drop(window);
    hub.shutdown();
}

#[test]
fn a_history_view_protects_the_next_family_even_after_disconnect_and_hub_restart() {
    let home = Home::new();
    let local = FakeDaemon::new("delete-reader");
    local.add_thread("root");
    local.turn("root", "retained", 1);
    local.set_features(vec![Capability::ThreadFamilyRetention, Capability::ThreadFamilyDelete]);
    for method in [daemon::HOUSEKEEPING_RESERVE, daemon::HOUSEKEEPING_RENEW, daemon::HOUSEKEEPING_RELEASE] {
        local.set_family_answer(method, Ok(json!({})));
    }
    local.set_family_answer(daemon::THREAD_FAMILY_APPLY, Err(ErrorObject::new(
        ErrorCode::OutcomeUnknown, "The disposition is under review.",
    )));
    local.set_family_answer(daemon::HOUSEKEEPING_STATUS, Ok(json!({ "status": "needsReconciliation", "members": [] })));
    home.fakes.add(&local);
    let hub = home.start();
    let first = hub.client();
    let target = first.add_target("delete-reader").id;
    first.wait_status(&target, ConnectionStatus::Connected);
    let root = Address::new(&target, &ThreadId::new("root"));
    local.set_family_forecast(ThreadFamilyForecastResult {
        root: root.clone(), action: ThreadFamilyAction::Delete,
        members: vec![member(root.clone(), None, "Retained thread")],
        remote_branches: vec![], blockers: vec![], windows_host_disk_unmeasured: None,
    });
    let forecast = |client: &support::Client| client.call(
        names::THREAD_FAMILY_FORECAST, json!({ "root": root, "action": "delete" }),
    ).unwrap();
    let initial = forecast(&first);
    assert!(initial["digest"].is_string());
    let cleanup = "reader-first";
    first.call(names::THREAD_FAMILY_APPLY, json!({ "cleanupId": cleanup, "opId": "reader-command",
        "planDigest": initial["digest"] })).unwrap();
    let status = || first.call(names::HOUSEKEEPING_STATUS, json!({ "cleanupId": cleanup })).unwrap();
    support::wait_until("the original Delete is awaiting read-back", || status()["status"] == "needsReconciliation");
    let reader_lease = "retained-history-window";
    let attach_reader = |hub: &support::RunningHub| {
        let reader = support::Client { link: yaac_hub::client::HubClient::connect(&hub.socket).unwrap() };
        reader.call(names::HELLO, json!({ "build": support::BUILD, "viewLease": reader_lease })).unwrap();
        reader
    };
    let reader = attach_reader(&hub);
    let open = reader.routed(&target, daemon::THREAD_SUBSCRIBE, json!({ "threadId": "root" })).unwrap();
    assert_eq!(open["control"], "external");
    local.set_family_answer(daemon::HOUSEKEEPING_STATUS, Ok(json!({
        "status": "stopped",
        "members": [{ "address": root, "wasArchived": false, "disposition": "failed" }],
    })));
    support::wait_until("the unchanged thread is released", || status()["status"] == "stopped");
    let assert_blocked = |client: &support::Client| {
        let review = forecast(client);
        assert!(review["digest"].is_null(), "{review}");
        assert_eq!(review["blockers"][0]["code"], "open_view");
        assert_eq!(review["blockers"][0]["address"], root.as_str());
    };
    assert_blocked(&first);
    drop(reader);
    drop(first);
    hub.shutdown();

    let hub = home.start();
    let first = hub.client();
    first.wait_status(&target, ConnectionStatus::Connected);
    assert_blocked(&first);
    let releasing = attach_reader(&hub);
    releasing.routed(&target, daemon::THREAD_UNSUBSCRIBE, json!({ "threadId": "root" })).unwrap();
    assert!(forecast(&first)["digest"].is_string());
    assert_eq!(local.family_calls().iter().filter(|(method, _)| method == daemon::THREAD_FAMILY_APPLY).count(), 1);
    drop(releasing);
    drop(first);
    hub.shutdown();
}

#[test]
fn a_fresh_window_can_read_partial_delete_history_and_reconcile_without_another_native_apply() {
    let home = Home::new();
    let local = FakeDaemon::new("delete-history");
    let gateway = FakeDaemon::new("delete-check");
    local.add_thread("root");
    let retained_text = local.turn("root", "retained", 2);
    for target in [&local, &gateway] {
        target.set_features(vec![Capability::ThreadFamilyRetention, Capability::ThreadFamilyDelete]);
        for method in [daemon::HOUSEKEEPING_RESERVE, daemon::HOUSEKEEPING_RENEW,
            daemon::THREAD_FAMILY_COMMIT_DELETE, daemon::HOUSEKEEPING_RELEASE] {
            target.set_family_answer(method, Ok(json!({})));
        }
        home.fakes.add(target);
    }
    let hub = home.start();
    let window = hub.client();
    let owner = window.add_target("delete-history").id;
    let sender = window.add_target("delete-check").id;
    window.wait_status(&owner, ConnectionStatus::Connected);
    window.wait_status(&sender, ConnectionStatus::Connected);
    let root = Address::new(&owner, &ThreadId::new("root"));
    local.set_family_forecast(ThreadFamilyForecastResult {
        root: root.clone(),
        action: ThreadFamilyAction::Delete,
        members: vec![member(root.clone(), None, "Retained transcript")],
        remote_branches: vec![],
        blockers: vec![],
        windows_host_disk_unmeasured: None,
    });
    let partial = json!({ "address": root, "wasArchived": false, "disposition": "partial", "reason": "A companion remains." });
    local.set_family_answer(daemon::THREAD_FAMILY_APPLY, Ok(json!({ "members": [partial], "stopReason": "A companion remains." })));
    local.set_family_answer(daemon::HOUSEKEEPING_STATUS, Ok(json!({ "status": "stopped", "members": [partial], "stopReason": "A companion remains." })));
    let review = window.call(names::THREAD_FAMILY_FORECAST, json!({ "root": root, "action": "delete" })).unwrap();
    let cleanup = "delete-history-fixture";
    window.call(names::THREAD_FAMILY_APPLY, json!({ "cleanupId": cleanup, "opId": "partial-delete",
        "planDigest": review["digest"] })).unwrap();
    let status = |c: &support::Client| c.call(names::HOUSEKEEPING_STATUS, json!({ "cleanupId": cleanup })).unwrap();
    support::wait_until("The partial report holds the family", || {
        let report = status(&window);
        report["status"] == "needsReconciliation" && report["members"][0]["disposition"] == "partial"
    });
    assert!(local.family_calls().iter().all(|(method, _)| method != daemon::THREAD_FAMILY_COMMIT_DELETE));

    let observer = hub.client();
    let open = observer.routed(&owner, daemon::THREAD_SUBSCRIBE, json!({ "threadId": "root" })).unwrap();
    assert_eq!(open["control"], "external");
    assert!(open["takeOverBlocked"].as_str().unwrap().contains("history is read-only"));
    let history = observer.routed(&owner, daemon::THREAD_READ, json!({ "threadId": "root" })).unwrap();
    assert!(history["items"].as_array().unwrap().iter().any(|item| item["text"] == retained_text));
    let denied = observer.routed(&owner, daemon::THREAD_DELETE, json!({
        "threadId": "root", "opId": "invalid-attempt", "alsoInHarness": false,
    })).unwrap_err();
    assert_eq!(denied.code.as_str(), "family_reserved");

    let deleted = json!({ "address": root, "wasArchived": false, "disposition": "deleted" });
    local.set_family_answer(daemon::HOUSEKEEPING_STATUS, Ok(json!({ "status": "complete", "members": [deleted] })));
    gateway.set_family_answer(daemon::HOUSEKEEPING_STATUS, Ok(json!({ "status": "needsReconciliation", "members": [],
        "stopReason": "The source outbox cannot be verified." })));
    support::wait_until("Reconciliation checks the source before commit", || {
        status(&observer)["stopReason"].as_str().is_some_and(|reason| reason.contains("source outbox"))
    });
    assert!(local.family_calls().iter().all(|(method, _)| method != daemon::THREAD_FAMILY_COMMIT_DELETE));
    gateway.set_family_answer(daemon::HOUSEKEEPING_STATUS, Ok(json!({ "status": "complete", "members": [] })));
    support::wait_until("The original reviewed Delete settles", || status(&observer)["status"] == "complete");
    let calls = local.family_calls();
    let expected = calls.iter().find(|(method, _)| method == daemon::THREAD_FAMILY_APPLY).unwrap().1["opId"].clone();
    assert!(calls.iter().any(|(method, params)| method == daemon::HOUSEKEEPING_STATUS && params["opId"] == expected));
    assert_eq!(calls.iter().filter(|(method, _)| method == daemon::THREAD_FAMILY_APPLY).count(), 1);
    assert_eq!(calls.iter().filter(|(method, _)| method == daemon::THREAD_FAMILY_COMMIT_DELETE).count(), 1);
    drop(observer);
    drop(window);
    hub.shutdown();
}


#[test]
fn keeping_an_idle_orphan_persists_in_the_hub_without_rewriting_its_parent() {
    let home = Home::new();
    let local = FakeDaemon::new("kept-worker");
    let original = Address::new(&"unavailable-parent-target".into(), &ThreadId::new("original-parent"));
    local.add_worker("orphan", original.clone());
    local.add_thread("ordinary");
    home.fakes.add(&local);
    let hub = home.start();
    let window = hub.client();
    let target = window.add_target("kept-worker").id;
    window.wait_status(&target, ConnectionStatus::Connected);
    let views = |window: &support::Client| window.call("hub/view/get", json!({})).unwrap();
    assert!(views(&window)["views"].as_array().unwrap().is_empty());
    let patch = |thread, keep| json!({ "entries": [{ "target": target, "threadId": thread, "keptAsThread": keep }] });
    assert!(window.call("hub/view/setMany", patch("ordinary", true)).is_err());
    window.call("hub/view/setMany", patch("orphan", true)).unwrap();
    assert_eq!(views(&window)["views"][0]["keptAsThread"], true);
    drop(window);
    hub.shutdown();

    let hub = home.start();
    let window = hub.client();
    window.wait_status(&target, ConnectionStatus::Connected);
    assert_eq!(views(&window)["views"][0]["keptAsThread"], true);
    let read = window.routed(&target, daemon::THREAD_SYNC, json!({ "token": "" })).unwrap();
    let row = read["changed"].as_array().unwrap().iter().find(|row| row["id"] == "orphan").unwrap();
    assert_eq!(row["spawnedBy"], original.as_str());
    window.call("hub/view/setMany", patch("orphan", false)).unwrap();
    assert!(views(&window)["views"].as_array().unwrap().is_empty());
    drop(window);
    hub.shutdown();
}
