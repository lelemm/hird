//! P619: the thread index as the hub forwards it — patches, coalescing, background windows,
//! and target telemetry on demand.
mod support;

use std::time::Duration;

use serde_json::{Value, json};
use support::{FakeDaemon, Home, fake_daemon::summary, wait_until};
use hird_protocol::attach::{self, ConnectionStatus, IndexPatch};
use hird_protocol::methods::names;
use hird_protocol::rpc::Message;
use hird_protocol::{ThreadState, ThreadSummary};

fn routed(msg: &Message, method: &str) -> Option<Value> {
    match msg {
        Message::Notification { method: m, params } if m == attach::names::NOTIFICATION && params["method"] == method => Some(params["params"].clone()),
        _ => None,
    }
}

fn patch(msg: &Message) -> Option<IndexPatch> {
    match msg {
        Message::Notification { method, params } if method == attach::names::INDEX_PATCH => serde_json::from_value(params.clone()).ok(),
        _ => None,
    }
}

/// What a window holds of `t1` after applying `msgs` in order to `row`.
fn apply(row: &mut ThreadSummary, msgs: &[Message]) {
    for m in msgs {
        if let Some(p) = routed(m, names::THREAD_UPDATED) {
            *row = serde_json::from_value(p["thread"].clone()).unwrap();
        } else if let Some(p) = patch(m) {
            *row = attach::apply_index_patch(row, &p).expect("the patch applies to what the window holds");
        }
    }
}

fn setup(fake: &FakeDaemon, home: &Home) {
    fake.add_thread("t1");
    home.fakes.add(fake);
}

#[test]
fn a_window_that_asks_for_patches_gets_the_changed_fields_and_others_the_whole_summary() {
    let home = Home::new();
    let fake = FakeDaemon::new("t");
    setup(&fake, &home);
    let hub = home.start();
    let patched = hub.client_with(json!({ "indexPatches": true }));
    let plain = hub.client();
    let target = patched.add_target("t").id;
    patched.wait_status(&target, ConnectionStatus::Connected);
    wait_until("the hub's own sync", || home.cache().threads(&target).is_ok_and(|t| !t.is_empty()));
    let _ = (patched.drain(), plain.drain());

    let mut row = summary("t1");
    row.title = "Renamed".into();
    fake.originate_notification_thread_updated(&row);
    let mut got = Vec::new();
    wait_until("the patch", || { got.extend(patched.drain()); got.iter().any(|m| patch(m).is_some()) });
    let p = got.iter().find_map(patch).unwrap();
    assert_eq!(p.set.keys().collect::<Vec<_>>(), vec!["title"], "only the changed field travels");
    assert_eq!(p.hash, attach::summary_hash(&row));
    let mut held = summary("t1");
    apply(&mut held, &got);
    assert_eq!(held, row);

    let mut legacy = Vec::new();
    wait_until("the whole summary", || { legacy.extend(plain.drain()); legacy.iter().any(|m| routed(m, names::THREAD_UPDATED).is_some()) });
    assert!(legacy.iter().all(|m| patch(m).is_none()), "a window that did not ask gets no patches");
    hub.shutdown();
}

#[test]
fn volatile_changes_wait_and_an_urgent_one_sends_them_first_in_order() {
    let home = Home::new();
    let fake = FakeDaemon::new("t");
    setup(&fake, &home);
    let hub = home.start();
    let c = hub.client_with(json!({ "indexPatches": true }));
    let target = c.add_target("t").id;
    c.wait_status(&target, ConnectionStatus::Connected);
    wait_until("the hub's own sync", || home.cache().threads(&target).is_ok_and(|t| !t.is_empty()));
    let _ = c.drain();

    let mut row = summary("t1");
    for n in 1..=5 {
        row.preview = format!("step {n}");
        row.updated_at = format!("2026-12-10T00:00:0{n}.000Z").into();
        fake.originate_notification_thread_updated(&row);
    }
    row.state = ThreadState::NeedsAttention;
    fake.originate_notification_thread_updated(&row);

    let mut got = Vec::new();
    wait_until("the urgent change", || {
        got.extend(c.drain());
        got.iter().filter_map(patch).any(|p| p.set.contains_key("state"))
    });
    let patches: Vec<IndexPatch> = got.iter().filter_map(patch).collect();
    let last = patches.last().unwrap();
    assert!(last.set.contains_key("state"), "the urgent change is the last one sent");
    assert_eq!(last.token.as_str(), "fake:7", "the window's token ends at the newest change");
    let mut held = summary("t1");
    apply(&mut held, &got);
    assert_eq!(held, row);
    if std::env::var_os("CI").is_none() {
        assert!(patches.len() < 6, "volatile changes were coalesced ({} sent for 6 changes)", patches.len());
    }
    hub.shutdown();
}

#[test]
fn a_window_in_the_background_gets_needs_you_but_not_volatile_changes_nor_telemetry() {
    let home = Home::new();
    let fake = FakeDaemon::new("t");
    fake.set_telemetry(json!({ "sampledAt": 1, "cpuKind": "psi", "cpuPressure": 3.0, "volumes": [] }));
    setup(&fake, &home);
    let mut config = home.config();
    config.telemetry_interval = Duration::from_millis(100);
    let hub = home.start_with(config);
    let bg = hub.client_with(json!({ "indexPatches": true, "background": true }));
    let target = bg.add_target("t").id;
    bg.wait_status(&target, ConnectionStatus::Connected);
    wait_until("the hub's own sync", || home.cache().threads(&target).is_ok_and(|t| !t.is_empty()));
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(fake.telemetry_reads(), 0, "no window shows telemetry: it is not read");
    let _ = bg.drain();

    let mut row = summary("t1");
    row.preview = "busy".into();
    fake.originate_notification_thread_updated(&row);
    row.state = ThreadState::NeedsAttention;
    fake.originate_notification_thread_updated(&row);
    let mut got = Vec::new();
    wait_until("the state change", || { got.extend(bg.drain()); got.iter().any(|m| patch(m).is_some()) });
    let patches: Vec<IndexPatch> = got.iter().filter_map(patch).collect();
    assert_eq!(patches.len(), 1, "the volatile change alone was not sent");
    assert_eq!(patches[0].set["state"], "needsAttention");
    assert_eq!(patches[0].set["preview"], "busy", "the skipped change comes with the next one");
    let mut held = summary("t1");
    apply(&mut held, &got);
    assert_eq!(held, row);
    assert!(got.iter().all(|m| routed(m, names::TARGET_TELEMETRY).is_none()));

    // Back in the foreground: telemetry is read and sent.
    let r = bg.call(attach::names::CLIENT_VISIBILITY, json!({ "background": false })).unwrap();
    assert_eq!(r, json!({}));
    let mut fg = Vec::new();
    wait_until("telemetry", || { fg.extend(bg.drain()); fg.iter().any(|m| routed(m, names::TARGET_TELEMETRY).is_some()) });
    assert!(fake.telemetry_reads() > 0);
    hub.shutdown();
}

/// P620: in the background only what can change the "needs you" count goes out: a thread
/// that starts or stops needing the user. A worker's running, done, a new title wait for the
/// return (an orchestration root's busy flips do go out: its budget mark depends on them).
#[test]
fn a_window_in_the_background_gets_only_changes_of_the_needs_you_count() {
    let home = Home::new();
    let fake = FakeDaemon::new("t");
    setup(&fake, &home);
    let hub = home.start();
    let bg = hub.client_with(json!({ "indexPatches": true, "background": true }));
    let target = bg.add_target("t").id;
    bg.wait_status(&target, ConnectionStatus::Connected);
    wait_until("the hub's own sync", || home.cache().threads(&target).is_ok_and(|t| !t.is_empty()));
    std::thread::sleep(Duration::from_millis(300));
    let _ = bg.drain();
    let index = |msgs: &[Message]| msgs.iter().filter(|m| patch(m).is_some() || routed(m, names::THREAD_UPDATED).is_some()).count();

    let mut row = summary("t1");
    row.spawned_by = Some(serde_json::from_value(json!("tcadadcac6b0f07345f094192/hird-parent")).unwrap());
    fake.originate_notification_thread_updated(&row);
    std::thread::sleep(Duration::from_millis(300));
    let _ = bg.drain();
    row.state = ThreadState::Running;
    row.control = hird_protocol::Control::Mine;
    fake.originate_notification_thread_updated(&row);
    row.title = "Renamed".into();
    fake.originate_notification_thread_updated(&row);
    row.state = ThreadState::Done;
    row.control = hird_protocol::Control::Free;
    fake.originate_notification_thread_updated(&row);
    std::thread::sleep(Duration::from_millis(800));
    assert_eq!(index(&bg.drain()), 0, "a turn, its writer and a title do not change the count");

    row.state = ThreadState::NeedsAttention;
    fake.originate_notification_thread_updated(&row);
    let mut got = Vec::new();
    wait_until("needs you", || { got.extend(bg.drain()); index(&got) == 1 });
    row.state = ThreadState::Running;
    fake.originate_notification_thread_updated(&row);
    wait_until("no longer needs you", || { got.extend(bg.drain()); index(&got) == 2 });
    let mut held = summary("t1");
    apply(&mut held, &got);
    assert_eq!(held, row, "each change is a patch from what the window holds");
    hub.shutdown();
}

#[test]
fn an_unchanged_reading_is_not_sent_again_until_the_refresh() {
    let home = Home::new();
    let fake = FakeDaemon::new("t");
    fake.set_telemetry(json!({ "sampledAt": 1, "cpuKind": "psi", "cpuPressure": 3.2, "volumes": [] }));
    setup(&fake, &home);
    let mut config = home.config();
    config.telemetry_interval = Duration::from_millis(50);
    let hub = home.start_with(config);
    let c = hub.client();
    let target = c.add_target("t").id;
    c.wait_status(&target, ConnectionStatus::Connected);
    wait_until("several reads", || fake.telemetry_reads() >= 6);
    let sent = c.drain().iter().filter(|m| routed(m, names::TARGET_TELEMETRY).is_some()).count();
    assert_eq!(sent, 1, "the same percentages are sent once");
    fake.set_telemetry(json!({ "sampledAt": 2, "cpuKind": "psi", "cpuPressure": 9.0, "volumes": [] }));
    wait_until("the change", || c.drain().iter().any(|m| routed(m, names::TARGET_TELEMETRY).is_some_and(|p| p["cpuPressure"] == 9.0)));
    // A window that attaches now gets the latest reading at once.
    let late = hub.client();
    wait_until("the latest reading", || late.drain().iter().any(|m| routed(m, names::TARGET_TELEMETRY).is_some()));
    hub.shutdown();
}

#[test]
fn returning_view_replays_in_the_visibility_round_trip_or_falls_back_on_a_gap() {
    let home = Home::new();
    let fake = FakeDaemon::new("t");
    setup(&fake, &home);
    let hub = home.start();
    let c = hub.client();
    let target = c.add_target("t").id;
    c.wait_status(&target, ConnectionStatus::Connected);
    c.subscribe(&target, "t1");
    let emit = |id| fake.emit("t1", hird_protocol::ThreadEvent::ItemStarted(hird_protocol::ItemEvent {
        item: support::fake_daemon::agent_item(id, "u1", "hi", hird_protocol::ItemStatus::Completed),
    }));
    let event_seqs = || c.drain().iter().filter_map(|m| routed(m, names::THREAD_EVENT))
        .filter_map(|e| e["seq"].as_u64()).collect::<Vec<_>>();
    let hide = || c.call(attach::names::CLIENT_VISIBILITY, json!({ "background": true })).unwrap();
    let show = |position| c.call(attach::names::CLIENT_VISIBILITY, json!({
        "background": false, "resume": { "target": target, "threadId": "t1", "position": position }
    })).unwrap();
    let pos = fake.head("t1");
    hide();
    let seq = emit("a1");
    wait_until("committed", || fake.acks().iter().any(|a| a.seq.0 == seq));
    assert!(event_seqs().is_empty());
    assert_eq!(show(pos), json!({}));
    assert_eq!(event_seqs(), [seq], "caught up by the visibility response");
    let live = emit("a2");
    wait_until("live without resubscribe", || event_seqs() == [live]);
    hide();
    let seq = emit("a3");
    wait_until("new event committed", || fake.acks().iter().any(|a| a.seq.0 == seq));
    let stale = hird_protocol::JournalPosition { epoch: hird_protocol::Epoch(pos.epoch.0 + 1), ..pos };
    assert_eq!(show(stale)["resubscribe"], json!([{ "target": target, "threadId": "t1" }]));
    assert!(event_seqs().is_empty());
    hub.shutdown();
}

#[test]
fn a_window_in_the_background_misses_live_events_and_is_told_to_subscribe_again() {
    let home = Home::new();
    let fake = FakeDaemon::new("t");
    setup(&fake, &home);
    let hub = home.start();
    let c = hub.client();
    let target = c.add_target("t").id;
    c.wait_status(&target, ConnectionStatus::Connected);
    c.subscribe(&target, "t1");
    assert_eq!(c.call(attach::names::CLIENT_VISIBILITY, json!({ "background": true })).unwrap(), json!({}));
    let _ = c.drain();
    fake.emit("t1", hird_protocol::ThreadEvent::ItemStarted(hird_protocol::ItemEvent {
        item: support::fake_daemon::agent_item("a1", "u1", "hi", hird_protocol::ItemStatus::Completed),
    }));
    std::thread::sleep(Duration::from_millis(300));
    assert!(c.drain().iter().all(|m| routed(m, names::THREAD_EVENT).is_none()), "no live events in the background");
    let r: attach::ClientVisibilityResult =
        serde_json::from_value(c.call(attach::names::CLIENT_VISIBILITY, json!({ "background": false })).unwrap()).unwrap();
    assert_eq!(r.resubscribe, vec![attach::ThreadRef { target: target.clone(), thread_id: "t1".into() }]);
    // Until it subscribes again, its live events stay held: one newer than the gap would
    // arrive ahead of the catch-up, and the window would then refuse the catch-up.
    fake.emit("t1", hird_protocol::ThreadEvent::ItemStarted(hird_protocol::ItemEvent {
        item: support::fake_daemon::agent_item("a2", "u1", "again", hird_protocol::ItemStatus::Completed),
    }));
    std::thread::sleep(Duration::from_millis(300));
    assert!(c.drain().iter().all(|m| routed(m, names::THREAD_EVENT).is_none()), "held until the resubscription");
    c.subscribe(&target, "t1");
    let _ = c.drain();
    fake.emit("t1", hird_protocol::ThreadEvent::ItemStarted(hird_protocol::ItemEvent {
        item: support::fake_daemon::agent_item("a3", "u1", "live", hird_protocol::ItemStatus::Completed),
    }));
    wait_until("live again", || c.drain().iter().any(|m| routed(m, names::THREAD_EVENT).is_some()));
    hub.shutdown();
}

/// Bytes a window receives for index churn: N workers, each with a turn of volatile changes
/// between a start and an end. Prints the totals per kind of window. Run on demand:
/// `cargo test -p hird-hub --test index_feed -- --ignored --nocapture`.
#[test]
#[ignore = "measurement (P619): prints bytes; timing shapes the coalescing"]
fn measure_index_churn_bytes() {
    const WORKERS: usize = 10;
    const STEPS: usize = 20;
    let home = Home::new();
    let fake = FakeDaemon::new("t");
    for w in 0..WORKERS { fake.add_thread(&format!("w{w}")); }
    home.fakes.add(&fake);
    let hub = home.start();
    let legacy = hub.client();
    let patched = hub.client_with(json!({ "indexPatches": true }));
    let background = hub.client_with(json!({ "indexPatches": true, "background": true }));
    let target = legacy.add_target("t").id;
    legacy.wait_status(&target, ConnectionStatus::Connected);
    wait_until("the hub's own sync", || home.cache().threads(&target).is_ok_and(|t| t.len() == WORKERS));
    // Shaped like a median worker row of a live hub (P619 measurements), with a capped preview.
    let row = |w: usize| {
        let p = |n: usize| "x".repeat(n);
        let mut v = serde_json::to_value(summary(&format!("w{w}"))).unwrap();
        let extra = json!({
            "title": format!("Worker {w}: {}", p(18)), "preview": p(200), "cwd": format!("/home/user/{}", p(44)),
            "project": { "path": p(33), "displayName": p(11), "crossTargetKey": p(29), "kind": "repo", "id": p(15),
                "repo": { "repo": p(38), "relative": ".", "root": p(33) } },
            "worktree": { "path": p(55), "branch": p(19) },
            "repo": { "repo": p(38), "relative": ".", "root": p(55), "worktreeName": p(17) },
            "git": { "branch": p(19), "base": p(11), "added": 29927, "modified": 1055, "deleted": 29, "ahead": 10433, "behind": 0, "removed": false, "at": "2026-12-10T00:00:00Z" },
            "branch": p(19), "model": "opus", "spawnedBy": format!("{target}/{}", p(41)), "reportsToParent": true,
            "root": format!("{target}/{}", p(41)), "hold": { "by": format!("{target}/{}", p(41)), "label": p(88), "at": "2026-12-10T00:00:00Z" },
        });
        v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        serde_json::from_value::<ThreadSummary>(v).unwrap()
    };
    // Before P619 every change went to every window whole, with the harness's uncapped preview
    // (2.4 KB on average on the live hub measured).
    let mut before = 0usize;
    for w in 0..WORKERS { fake.originate_notification_thread_updated(&row(w)); }
    std::thread::sleep(Duration::from_millis(1200));
    let _ = (legacy.drain(), patched.drain(), background.drain());
    let mut changes = 0;
    for step in 1..=STEPS + 1 {
        for w in 0..WORKERS {
            let mut s = row(w);
            s.state = if step == 0 || step > STEPS { ThreadState::Idle } else { ThreadState::Running };
            s.turn_active = Some((1..=STEPS).contains(&step));
            s.updated_at = format!("2026-12-10T00:00:{:02}.000Z", step).into();
            fake.originate_notification_thread_updated(&s);
            changes += 1;
            let mut old = s.clone();
            old.preview = "x".repeat(2437);
            before += Message::notification(attach::names::NOTIFICATION, json!({ "target": target, "method": names::THREAD_UPDATED,
                "params": { "thread": old, "token": "idx3:12345" } })).to_json().len();
        }
        // MEASURE_GAP_MS: time between a worker's changes (default 100 ms, a busy turn).
        let gap = std::env::var("MEASURE_GAP_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(100);
        std::thread::sleep(Duration::from_millis(gap));
    }
    std::thread::sleep(Duration::from_millis(1200));
    let bytes = |c: &support::Client| {
        let msgs = c.drain();
        if std::env::var_os("SHOW").is_some() { for m in msgs.iter().take(3) { println!("{}", String::from_utf8_lossy(&m.to_json())); } println!("{} messages", msgs.len()); }
        msgs.iter().map(|m| m.to_json().len()).sum::<usize>()
    };
    let (l, p, b) = (bytes(&legacy), bytes(&patched), bytes(&background));
    let pct = |n: usize| 100.0 * n as f64 / before as f64;
    println!("index churn: {changes} changes; before P619 {before} B; whole summaries {l} B ({:.1}%); patches {p} B ({:.1}%); background {b} B ({:.1}%)",
        pct(l), pct(p), pct(b));
    hub.shutdown();
}

#[test]
fn a_reattach_gets_the_view_list_only_when_it_changed() {
    let home = Home::new();
    let fake = FakeDaemon::new("t");
    setup(&fake, &home);
    let hub = home.start();
    let c = hub.client();
    let t = c.add_target("t").id;
    c.call("hub/view/set", json!({ "target": t, "threadId": "a", "pinned": true })).unwrap();
    let first = c.call("hub/view/get", json!({})).unwrap();
    assert_eq!(first["views"].as_array().map(Vec::len), Some(1));
    let revision = first["revision"].as_str().unwrap().to_owned();
    let again = c.call("hub/view/get", json!({ "revision": revision })).unwrap();
    assert_eq!(again, json!({ "views": [], "revision": revision, "unchanged": true }));
    c.call("hub/view/set", json!({ "target": t, "threadId": "b", "muted": true })).unwrap();
    let changed = c.call("hub/view/get", json!({ "revision": revision })).unwrap();
    assert_eq!(changed["views"].as_array().map(Vec::len), Some(2));
    assert_ne!(changed["revision"], json!(revision));
    hub.shutdown();
}

#[test]
fn a_packed_full_listing_comes_from_the_cache_in_pages_and_lean_rows_can_be_fetched_whole() {
    let home = Home::new();
    let fake = FakeDaemon::new("t");
    for i in 0..30 {
        fake.add_thread(&format!("r{i:02}"));
        let mut s = summary(&format!("r{i:02}"));
        s.preview = format!("first prompt of r{i:02}");
        s.updated_at = format!("2026-12-{:02}T00:00:00.000Z", 1 + i % 28).into();
        s.archived = i % 3 == 0;
        s.model = Some("opus".into());
        if i == 7 { s.state = ThreadState::Running; }
        fake.originate_notification_thread_updated(&s);
    }
    home.fakes.add(&fake);
    let hub = home.start();
    let c = hub.client_with(json!({ "packedIndex": true }));
    let target = c.add_target("t").id;
    c.wait_status(&target, ConnectionStatus::Connected);
    wait_until("the hub's own sync", || home.cache().threads(&target).is_ok_and(|t| t.len() == 30));

    let mut token = String::new();
    let mut rows: Vec<ThreadSummary> = Vec::new();
    let mut lean = Vec::new();
    let mut pages = 0;
    loop {
        let r = c.routed(&target, names::THREAD_SYNC, json!({ "token": token, "maxBytes": 2048 })).unwrap();
        assert_eq!(r["full"], pages == 0, "only the first page is a full listing");
        assert_eq!(r["changed"], json!([]));
        let packed: attach::PackedRows = serde_json::from_value(r["packed"].clone()).unwrap();
        let page: Vec<ThreadSummary> = attach::unpack_rows(&packed).unwrap().into_iter().map(|v| serde_json::from_value(v).unwrap()).collect();
        lean.extend(packed.partial.iter().map(|i| page[*i as usize].id.clone()));
        rows.extend(page);
        pages += 1;
        token = r["token"].as_str().unwrap().to_owned();
        if r["more"] != true { break; }
    }
    assert!(pages > 1);
    assert!(!token.starts_with("hubpage:"), "the last page names the snapshot's own token");
    assert_eq!(rows.len(), 30);
    assert!(rows.windows(2).all(|w| w[0].updated_at.as_str() >= w[1].updated_at.as_str()), "newest first");
    let running = rows.iter().find(|r| r.id.as_str() == "r07").unwrap();
    assert_eq!(running.preview, "first prompt of r07", "an active row keeps its preview");
    assert!(!lean.iter().any(|id| id.as_str() == "r07"));
    let archived = rows.iter().find(|r| r.id.as_str() == "r00").unwrap();
    assert_eq!(archived.model, None, "an archived row is a stub");
    assert_eq!(archived.preview, "first prompt of r00", "the capped preview stays: the sidebar filter matches it");

    let whole: attach::IndexRowsResult = serde_json::from_value(
        c.call(attach::names::INDEX_ROWS, json!({ "target": target, "threadIds": ["r00", "r01"] })).unwrap()).unwrap();
    assert_eq!(whole.threads.len(), 2);
    assert!(whole.threads.iter().all(|t| t.model.as_ref().map(|m| m.as_str()) == Some("opus") && t.preview.starts_with("first prompt")));

    // A window that did not ask gets the target's own listing.
    let plain = hub.client();
    let r = plain.routed(&target, names::THREAD_SYNC, json!({ "token": "" })).unwrap();
    assert!(r.get("packed").is_none());
    assert_eq!(r["changed"].as_array().map(Vec::len), Some(30));
    hub.shutdown();
}

#[test]
fn ordinary_root_turns_stay_quiet_in_background_until_budget_exhausted() {
    let home = Home::new();
    let fake = FakeDaemon::new("t");
    setup(&fake, &home);
    let hub = home.start();
    let bg = hub.client_with(json!({ "indexPatches": true, "background": true }));
    let target = bg.add_target("t").id;
    bg.wait_status(&target, ConnectionStatus::Connected);
    wait_until("the hub's own sync", || home.cache().threads(&target).is_ok_and(|t| !t.is_empty()));
    std::thread::sleep(Duration::from_millis(300));
    let _ = bg.drain();
    let index = |msgs: &[Message]| msgs.iter().filter(|m| patch(m).is_some() || routed(m, names::THREAD_UPDATED).is_some()).count();

    // Ordinary root thread (no spawned_by, no exhausted budget): turn flips stay quiet.
    let mut row = summary("t1");
    row.state = ThreadState::Running;
    row.control = hird_protocol::Control::Mine;
    fake.originate_notification_thread_updated(&row);
    row.state = ThreadState::Done;
    row.control = hird_protocol::Control::Free;
    fake.originate_notification_thread_updated(&row);
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(index(&bg.drain()), 0, "ordinary root turn flips do not wake a background client");

    // Exhausting the root's budget forwards the budget event and flushes its latest summary.
    let budget = hird_protocol::MeshBudgetResult {
        root: hird_protocol::Address::new(&target, &"t1".into()),
        allowance: Default::default(),
        used: Default::default(),
        exhausted: true,
        held: Some(1),
        acted_at: None,
    };
    fake.originate_notification(
        names::MESH_BUDGET_CHANGED,
        serde_json::to_value(&budget).unwrap(),
    );
    let mut got = Vec::new();
    wait_until("exhausted budget flush", || {
        got.extend(bg.drain());
        got.iter().any(|m| routed(m, names::MESH_BUDGET_CHANGED).is_some()) && index(&got) >= 1
    });
    let _ = bg.drain();

    // While exhausted, root busy flips reach the background client immediately.
    row.state = ThreadState::Running;
    fake.originate_notification_thread_updated(&row);
    wait_until("exhausted root running", || index(&bg.drain()) >= 1);
    row.state = ThreadState::Done;
    fake.originate_notification_thread_updated(&row);
    wait_until("exhausted root done", || index(&bg.drain()) >= 1);
    hub.shutdown();
}

#[test]
fn non_urgent_hub_broadcasts_and_non_attention_removals_wait_until_foreground() {
    let home = Home::new();
    let fake = FakeDaemon::new("t");
    setup(&fake, &home);
    let hub = home.start();
    let bg = hub.client_with(json!({ "indexPatches": true, "background": true }));
    let fg = hub.client();
    let target = bg.add_target("t").id;
    bg.wait_status(&target, ConnectionStatus::Connected);
    wait_until("the hub's own sync", || home.cache().threads(&target).is_ok_and(|t| !t.is_empty()));
    std::thread::sleep(Duration::from_millis(300));
    let _ = (bg.drain(), fg.drain());

    // View change on an idle (non-attention) thread is deferred while in the background.
    fg.call("hub/view/set", json!({ "target": target, "threadId": "t1", "pinned": true })).unwrap();
    // Removal of a non-attention, non-exhausted thread is also skipped in the background.
    fake.originate_notification(names::THREAD_REMOVED, json!({ "threadId": "t1", "token": "fake:99" }));
    std::thread::sleep(Duration::from_millis(400));
    let during_bg = bg.drain();
    assert!(
        during_bg.iter().all(|m| !matches!(m, Message::Notification { method, .. } if method == "hub/view/changed")),
        "non-attention view change must wait for foreground",
    );
    assert!(
        during_bg.iter().all(|m| routed(m, names::THREAD_REMOVED).is_none()),
        "non-attention thread removal must wait for foreground sync",
    );

    // Returning to foreground replays the deferred view change coalesced.
    bg.call(attach::names::CLIENT_VISIBILITY, json!({ "background": false })).unwrap();
    let mut after_fg = Vec::new();
    wait_until("replayed view change", || {
        after_fg.extend(bg.drain());
        after_fg.iter().any(|m| matches!(m, Message::Notification { method, .. } if method == "hub/view/changed"))
    });
    hub.shutdown();
}

#[test]
fn deferred_schedule_and_pr_changes_preserve_distinct_entries_in_order() {
    let home = Home::new();
    let fake = FakeDaemon::new("t");
    setup(&fake, &home);
    let hub = home.start();
    let bg = hub.client_with(json!({ "indexPatches": true, "background": true }));
    let target = bg.add_target("t").id;
    bg.wait_status(&target, ConnectionStatus::Connected);
    wait_until("the hub's own sync", || home.cache().threads(&target).is_ok_and(|t| !t.is_empty()));
    std::thread::sleep(Duration::from_millis(300));
    let _ = bg.drain();

    // Two distinct schedules and two branches on the same repo root must not collide.
    fake.originate_notification(names::SCHEDULE_CHANGED, json!({ "schedule": { "id": "s1", "name": "A1" } }));
    fake.originate_notification(names::SCHEDULE_CHANGED, json!({ "schedule": { "id": "s2", "name": "B" } }));
    fake.originate_notification(names::SCHEDULE_CHANGED, json!({ "schedule": { "id": "s1", "name": "A2" } }));
    fake.originate_notification(names::FORGE_PRS_CHANGED, json!({ "root": "/repo", "branch": "main", "prs": [] }));
    fake.originate_notification(names::FORGE_PRS_CHANGED, json!({ "root": "/repo", "branch": "feat", "prs": [] }));
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        bg.drain().iter().all(|m| routed(m, names::SCHEDULE_CHANGED).is_none() && routed(m, names::FORGE_PRS_CHANGED).is_none()),
        "deferred notifications wait while in background",
    );

    bg.call(attach::names::CLIENT_VISIBILITY, json!({ "background": false })).unwrap();
    let mut got = Vec::new();
    wait_until("replayed schedules and prs", || {
        got.extend(bg.drain());
        got.iter().filter(|m| routed(m, names::SCHEDULE_CHANGED).is_some()).count() >= 2
            && got.iter().filter(|m| routed(m, names::FORGE_PRS_CHANGED).is_some()).count() >= 2
    });
    let schedules: Vec<(String, String)> = got
        .iter()
        .filter_map(|m| routed(m, names::SCHEDULE_CHANGED))
        .map(|p| (
            p["schedule"]["id"].as_str().unwrap().to_owned(),
            p["schedule"]["name"].as_str().unwrap().to_owned(),
        ))
        .collect();
    assert_eq!(schedules, vec![("s2".into(), "B".into()), ("s1".into(), "A2".into())], "distinct schedules kept and coalesced in arrival order");
    let branches: Vec<String> = got
        .iter()
        .filter_map(|m| routed(m, names::FORGE_PRS_CHANGED))
        .map(|p| p["branch"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(branches, vec!["main".to_owned(), "feat".to_owned()], "distinct PR branches kept in order");
    hub.shutdown();
}
