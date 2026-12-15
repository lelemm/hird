//! The hub against the **real** `hirdd` bundle on its fake provider. Runs only when
//! `daemon/dist/hirdd.mjs` exists and `node` (or `HIRD_RUNTIME`) runs; otherwise it prints
//! that it was skipped and passes.
//!
//! ASSUMPTIONS (from `daemon/src/main.ts` and `daemon/src/providers/fake/script.ts`, not yet
//! from a finished `daemon/README.md`):
//! - `HIRD_FAKE_PROVIDER=1` adds an implicit fake provider instance, listed by `provider/list`;
//! - `HIRD_HOME` moves the daemon's state, `HIRD_SOCKET` its socket, `HIRD_IDLE_TIMEOUT_MS` its
//!   idle exit (so the detached daemon this test starts goes away by itself);
//! - message lines `/fake pace <ms>` and `/fake say <text>` make the fake stream `<text>` as
//!   an agent message, slowly enough to drop the connection in the middle.
//!
//! If an assumption does not hold the test fails with a message naming it.

mod support;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::{BUILD, Home, wait_until};
use hird_hub::protocol::names as ext;
use hird_hub::{DefaultConnectors, HubConfig};
use hird_protocol::attach::ConnectionStatus;
use hird_protocol::{ItemBody, ThreadId};
use hird_transport::LocalConfig;

fn bundle() -> Option<PathBuf> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let bundle = LocalConfig::default_bundle(&root);
    bundle.is_file().then_some(bundle)
}

fn agent_text(items: &[hird_protocol::Item]) -> String {
    items
        .iter()
        .filter_map(|i| match &i.body {
            ItemBody::AgentMessage(m) => Some(m.text.clone()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("")
}

#[test]
fn a_turn_on_the_real_daemon_survives_a_dropped_connection() {
    let Some(bundle) = bundle() else {
        eprintln!("SKIPPED: daemon/dist/hirdd.mjs does not exist (build the daemon to run this test)");
        return;
    };
    let runtime = std::env::var_os("HIRD_RUNTIME").unwrap_or_else(|| "node".into());
    if std::process::Command::new(&runtime).arg("--version").output().is_err() {
        eprintln!("SKIPPED: the runtime {runtime:?} does not run");
        return;
    }

    let home = Home::new();
    let daemon_home = home.dir.path().join("target-home");
    std::fs::create_dir_all(&daemon_home).unwrap();
    let local = LocalConfig { runtime, bundle, env: vec![], inherit_stderr: false, build: None, install_files: vec![] }
        .with_env("HIRD_FAKE_PROVIDER", "1")
        // Never let this test probe or start the user's real harnesses.
        .with_env("HIRD_CODEX_PROVIDER", "0")
        .with_env("HIRD_CLAUDE_PROVIDER", "0")
        .with_env("HIRD_AGY_PROVIDER", "0")
        .with_env("HIRD_HOME", daemon_home.join(".hird"))
        .with_env("HIRD_SOCKET", home.dir.path().join("d.sock"))
        .with_env("HIRD_IDLE_TIMEOUT_MS", "3000")
        .with_env("HOME", &daemon_home);
    let mut config = HubConfig::new(BUILD, home.paths(), Arc::new(DefaultConnectors { local, wsl: Default::default() }));
    config.seed_local_target = false;
    config.test_methods = true;
    config.handle_signals = false;
    config.backoff = hird_hub::Backoff { initial: Duration::from_millis(50), max: Duration::from_millis(500) };
    let hub = home.start_with(config);
    let c = support::Client { link: hird_hub::client::HubClient::connect(&hub.socket).unwrap() };
    let hello = c.call("hub/hello", json!({
        "build": BUILD, "messageDevice": { "hostname": "test-workstation", "kind": "egui" }
    })).unwrap();
    assert_eq!(hello["messageSource"], true);
    let target = c.add_target("local").id;
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let t = c.targets().into_iter().find(|t| t.id == target).unwrap();
        if t.state.status == ConnectionStatus::Connected {
            break;
        }
        assert!(Instant::now() < deadline, "the real daemon never connected: {:?}", t.state);
        std::thread::sleep(Duration::from_millis(50));
    }

    let providers = c.routed(&target, "provider/list", json!({})).expect("provider/list");
    let instance = providers["providers"]
        .as_array()
        .and_then(|p| p.first())
        .and_then(|p| p["instance"].as_str())
        .map(str::to_owned)
        .expect("ASSUMPTION: HIRD_FAKE_PROVIDER=1 lists a provider instance");

    let words: Vec<String> = (0..120).map(|i| format!("word{i}")).collect();
    let text = format!("/fake pace 15\n/fake say {}", words.join(" "));
    let started = c
        .routed(&target, "thread/start", json!({
            "opId": "op-real-1",
            "instance": instance,
            "cwd": daemon_home.display().to_string(),
            "input": [{ "type": "text", "text": text }],
            "messageDevice": { "hostname": "forged-in-request", "kind": "android" }
        }))
        .expect("thread/start");
    let thread = started["threadId"].as_str().expect("threadId").to_owned();
    c.subscribe(&target, &thread);

    let cached = |home: &Home| -> Option<(String, Value)> {
        let t = home.cache().thread(&target, &ThreadId::new(&thread)).ok()??;
        Some((agent_text(&t.items), serde_json::to_value(&t.live).ok()?))
    };
    // Drop the connection while the message is streaming.
    wait_until("streaming started", || cached(&home).is_some_and(|(t, _)| t.contains("word5")));
    c.call(ext::DEBUG_DROP_CONNECTION, json!({ "id": target })).unwrap();
    c.wait_status(&target, ConnectionStatus::Offline);
    c.wait_status(&target, ConnectionStatus::Connected);

    wait_until("turn completed in the cache", || cached(&home).is_some_and(|(t, live)| t.contains("word119") && live.get("lastTurn").is_some()));
    let (cached_text, _) = cached(&home).unwrap();
    let read = c.routed(&target, "thread/read", json!({ "threadId": thread })).expect("thread/read");
    let items: Vec<hird_protocol::Item> = serde_json::from_value(read["items"].clone()).unwrap();
    assert!(items.iter().any(|item| matches!(&item.body, ItemBody::UserMessage(message)
        if matches!(&message.sent_from, Some(hird_protocol::MessageSource::Device { device, .. })
            if device.hostname == "test-workstation" && device.kind == hird_protocol::MessageClientKind::Egui))));
    let mut items = items;
    items.reverse();
    assert_eq!(cached_text, agent_text(&items), "the cache matches the daemon: nothing lost, nothing doubled");
    assert_eq!(cached_text.matches("word119").count(), 1, "no text applied twice");
    for w in &words {
        assert!(cached_text.contains(w.as_str()), "{w} reached the cache");
    }
    drop(c);
    hub.shutdown();
}

#[test]
fn manual_family_archive_restore_and_delete_survive_the_confirming_window_closing() {
    let Some(bundle) = bundle() else {
        eprintln!("SKIPPED: build daemon/dist/hirdd.mjs to run this test");
        return;
    };
    let runtime = std::env::var_os("HIRD_RUNTIME").unwrap_or_else(|| "node".into());
    if std::process::Command::new(&runtime).arg("--version").output().is_err() {
        eprintln!("SKIPPED: the runtime does not run");
        return;
    }
    let home = Home::new();
    let target_home = home.dir.path().join("target");
    std::fs::create_dir_all(&target_home).unwrap();
    let local = LocalConfig { runtime, bundle, env: vec![], inherit_stderr: false, build: None, install_files: vec![] }
        .with_env("HIRD_FAKE_PROVIDER", "1")
        .with_env("HIRD_CODEX_PROVIDER", "0")
        .with_env("HIRD_CLAUDE_PROVIDER", "0")
        .with_env("HIRD_AGY_PROVIDER", "0")
        .with_env("HIRD_HOME", target_home.join(".hird"))
        .with_env("HIRD_SOCKET", home.dir.path().join("d.sock"))
        .with_env("HIRD_IDLE_TIMEOUT_MS", "3000")
        .with_env("HOME", &target_home);
    let mut config = home.config();
    config.connectors = Arc::new(DefaultConnectors { local, wsl: Default::default() });
    let hub = home.start_with(config);
    let first = hub.client();
    let target = first.add_target("local").id;
    first.wait_status(&target, ConnectionStatus::Connected);
    let providers = first.routed(&target, "provider/list", json!({})).unwrap();
    let instance = providers["providers"][0]["instance"].as_str().unwrap();
    let start = first.routed(&target, "thread/start", json!({
        "opId": "fixture-start-family", "instance": instance, "cwd": target_home,
        "input": [{ "type": "text", "text": "/fake subagent Explore | Family worker fixture | Finished." }],
    })).unwrap();
    let thread = start["threadId"].as_str().unwrap();
    let root = hird_protocol::Address::new(&target, &ThreadId::new(thread));
    let visible = |c: &support::Client| c.routed(&target, "thread/sync", json!({ "token": "" })).unwrap();
    wait_until("native child and idle parent", || {
        let page = visible(&first);
        let rows = page["changed"].as_array().unwrap();
        rows.iter().any(|r| r["title"] == "Family worker fixture" && r["state"] == "done")
            && rows.iter().any(|r| r["id"] == thread && r["state"] == "idle")
    });
    let initial = visible(&first);
    let child = initial["changed"].as_array().unwrap().iter().find(|r| r["title"] == "Family worker fixture").unwrap();
    let child_addr = hird_protocol::Address::new(&target, &ThreadId::new(child["id"].as_str().unwrap()));
    first.subscribe(&target, thread);
    let other = hub.client();
    other.subscribe(&target, thread);
    let forecast = hird_protocol::attach::names::THREAD_FAMILY_FORECAST;
    let blocked = first.call(forecast, json!({ "root": root, "action": "archive" })).unwrap();
    assert!(blocked["digest"].is_null());
    assert_eq!(blocked["blockers"][0]["code"], "open_view");
    other.routed(&target, "thread/unsubscribe", json!({ "threadId": thread })).unwrap();
    drop(other);
    first.routed(&target, "thread/unsubscribe", json!({ "threadId": thread })).unwrap();
    let apply = hird_protocol::attach::names::THREAD_FAMILY_APPLY;
    let status = hird_protocol::attach::names::HOUSEKEEPING_STATUS;
    let child_review = first.call(forecast, json!({ "root": child_addr, "action": "archive" })).unwrap();
    assert_eq!(child_review["members"].as_array().unwrap().len(), 1);
    assert_eq!(child_review["members"][0]["archived"], false);
    let child_accept = json!({ "cleanupId": "fixture-archive-child", "opId": "apply-child", "planDigest": child_review["digest"] });
    first.call(apply, child_accept).unwrap();
    wait_until("the separately archived child", || first.call(status, json!({ "cleanupId": "fixture-archive-child" })).ok()
        .is_some_and(|result| result["status"] == "complete" && result["members"][0]["archived"] == true));
    let confirming_window = || {
        let window = support::Client { link: hird_hub::client::HubClient::connect(&hub.socket).unwrap() };
        window.call(hird_protocol::attach::names::HELLO, json!({
            "build": BUILD, "viewLease": "retention-fixture-window",
        })).unwrap();
        window
    };
    for (action, archive) in [("archive", true), ("restore", false)] {
        let window = confirming_window();
        // The hub must release this window's view before reserving the family.
        window.subscribe(&target, thread);
        for row in visible(&window)["changed"].as_array().unwrap() {
            if row["id"] == thread {
                assert_eq!(row["archived"].as_bool().unwrap_or(false), !archive);
            } else if row["title"] == "Family worker fixture" {
                assert_eq!(row["archived"], true, "the child is already archived before either family transition");
            }
        }
        let review = window.call(forecast, json!({ "root": root, "action": action })).unwrap();
        assert_eq!(review["members"].as_array().unwrap().len(), 2);
        assert!(review["digest"].is_string(), "{review}");
        let cleanup = format!("fixture-{action}");
        let acceptance = json!({ "cleanupId": cleanup, "opId": format!("apply-{action}"), "planDigest": review["digest"] });
        assert_eq!(window.call(apply, acceptance.clone()).unwrap()["status"], "running");
        drop(window);
        let observer = hub.client();
        wait_until(action, || observer.call(status, json!({ "cleanupId": cleanup })).ok()
            .is_some_and(|result| result["status"] == "complete"));
        let result = observer.call(apply, acceptance).unwrap();
        assert_eq!(result["status"], "complete");
        for address in [&root, &child_addr] {
            let row = result["members"].as_array().unwrap().iter().find(|member| member["address"] == address.as_str()).unwrap();
            assert_eq!(row["archived"], archive);
            assert_eq!(row["disposition"], if archive && address == &child_addr { "already" } else { "done" });
        }
        let next_action = if archive { "restore" } else { "archive" };
        let blocked = observer.call(forecast, json!({ "root": root, "action": next_action })).unwrap();
        assert!(blocked["digest"].is_null(), "{blocked}");
        assert_eq!(blocked["blockers"][0]["code"], "open_view");
        assert_eq!(blocked["blockers"][0]["address"], root.as_str());
        // A completed family change does not release the initiating view
        // after its disconnected owner returns.
        confirming_window().routed(&target, "thread/unsubscribe", json!({ "threadId": thread })).unwrap();
        let unblocked = observer.call(forecast, json!({ "root": root, "action": next_action })).unwrap();
        assert!(unblocked["digest"].is_string(), "{unblocked}");
    }
    let window = confirming_window();
    window.subscribe(&target, thread);
    let review = window.call(forecast, json!({ "root": root, "action": "delete" })).unwrap();
    let reviewed = review["members"].as_array().unwrap();
    assert_eq!(reviewed.len(), 2);
    for address in [&root, &child_addr] {
        assert!(reviewed.iter().any(|row| row["address"] == address.as_str()));
    }
    assert!(review["digest"].is_string(), "{review}");
    let cleanup = "fixture-delete";
    let acceptance = json!({ "cleanupId": cleanup, "opId": "apply-delete", "planDigest": review["digest"] });
    assert_eq!(window.call(apply, acceptance.clone()).unwrap()["status"], "running");
    drop(window);
    wait_until("the daemon commits the reviewed Delete", || first.call(status, json!({ "cleanupId": cleanup })).ok()
        .is_some_and(|result| result["status"] == "complete"));
    let result = first.call(apply, acceptance).unwrap();
    let members = result["members"].as_array().unwrap();
    assert_eq!(members.len(), 2);
    assert!(members.iter().all(|row| row["disposition"] == "deleted"));
    let listing = visible(&first);
    let rows = listing["changed"].as_array().unwrap();
    assert!(rows.iter().all(|row| row["id"] != thread && row["id"] != child["id"]));
    drop(first);
    hub.shutdown();
}
