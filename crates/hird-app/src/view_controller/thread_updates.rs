//! The Updates screen on Android (docs/decisions/updates-gist.md): one card per thread that is
//! unread or waits for the user, with the agent's own gist of its latest turn (the five W's) and
//! the thread's pending requests. The phone merges this view from every hub it is attached to,
//! so it is built by hidden controllers too, and carries no clock: times are Unix seconds.

use super::*;
use hird_core::attention::AttentionMap;
use std::collections::BTreeMap;

/// The `threadUpdates` view: `items`, those waiting for the user first, then the most recent.
pub(crate) fn view(app: &HirdApp, attention: &AttentionMap) -> Value {
    build(app, attention, false)
}

/// The same view for the desktop's Updates dialog. The window does not subscribe to the hub's
/// request feed (only the phone does), so without one the threads waiting for the user come
/// from the attention map — what Needs you lists — each with one request that names why and
/// carries no id: its card opens the thread at it (**Answer**) rather than answering in place.
pub(crate) fn desktop_view(app: &HirdApp, attention: &AttentionMap) -> Value {
    build(app, attention, true)
}

fn build(app: &HirdApp, attention: &AttentionMap, from_attention: bool) -> Value {
    let state = &app.client.state;
    let mut requests: BTreeMap<ThreadKey, Vec<Value>> = BTreeMap::new();
    if from_attention && state.hub.request_feed.is_none() {
        for (key, a) in &attention.own {
            requests.entry(key.clone()).or_default().push(json!({
                "requestId": null, "itemId": null, "kind": a.word(), "title": "Waiting for your answer in the thread.",
                "decisions": false, "createdAt": null,
            }));
        }
    }
    if let Some(feed) = &state.hub.request_feed {
        for i in feed.items.iter().filter(|i| !i.location.is_inbox()) {
            let key = ThreadKey::new(i.location.target.clone(), i.location.thread_id.clone());
            requests.entry(key).or_default().push(json!({
                "requestId": i.location.request_id, "itemId": i.item_id, "kind": i.kind, "title": i.title,
                "decisions": i.decisions.is_some(), "createdAt": i.created_ms,
            }));
        }
    }
    let mut keys: Vec<ThreadKey> = hird_core::sidebar::all_unseen_keys(state);
    keys.extend(requests.keys().filter(|k| !state.is_unseen(k)).cloned());
    // A worker waiting for the user keeps its card even before the feed arrives (or from a hub
    // without one): the attention map knows it waits.
    let is_worker = |k: &ThreadKey| state.summary(k).is_some_and(|s| s.spawned_by.is_some());
    keys.extend(attention.own.keys().filter(|k| is_worker(k) && !state.is_unseen(k) && !requests.contains_key(*k)).cloned());
    let mut items: Vec<(bool, i64, Value)> = keys.into_iter().filter_map(|key| {
        let summary = state.summary(&key)?;
        let display = hird_core::attention::display(state, attention, &key);
        let pending = requests.remove(&key).unwrap_or_default();
        let waiting = !pending.is_empty() || attention.own.contains_key(&key);
        // A worker has no card of its own: its parent posts one consolidated gist for the task.
        // Only a worker waiting for the user is listed (questions always reach the user).
        if summary.spawned_by.is_some() && !waiting {
            return None;
        }
        let updated = hird_core::time::secs(&summary.updated_at).unwrap_or(0);
        let provider = state.provider_of(&key);
        let logo = provider.and_then(|p| crate::logos::for_kind(p.kind.as_str()));
        let color = logo.and_then(|(_, color)| color).map(|c| format!("#{:02X}{:02X}{:02X}", c.r(), c.g(), c.b()));
        let gist = summary.gist.as_ref().map(|g| json!({
            "what": g.what, "why": g.why, "who": g.who, "when": g.when, "where": g.r#where,
            "questions": g.questions.clone().unwrap_or_default(),
            "at": hird_core::time::secs(&g.at),
        }));
        Some((waiting, updated, json!({
            "id": key.address(), "title": summary.title, "target": state.target_name(&key.target),
            "project": summary.project.as_ref().map(|p| &p.display_name),
            "branch": summary.branch, "model": summary.model,
            "status": display.mark.word(), "tone": sidebar_view::tone(display.mark),
            "detail": sidebar_view::detail(state, &key, &display),
            "unseen": display.unseen, "updatedAt": updated,
            "preview": summary.preview,
            "providerName": provider.map(|p| &p.display_name),
            "logo": logo.map(|(logo, _)| crate::logos::source(logo).0), "logoColor": color,
            "gist": gist, "requests": pending,
        })))
    }).collect();
    items.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
    // The controller's clock against the phone's, in whole 10 minutes: zero for a hub, the
    // story's offset in the demo. Ages are drawn by the phone, so the view stays still.
    let real = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0));
    let skew = (app.now() - real) / 600 * 600;
    json!({
        "clockSkew": skew,
        "revision": state.hub.request_feed.as_ref().map(|f| f.revision),
        "items": items.into_iter().map(|(_, _, v)| v).collect::<Vec<_>>(),
    })
}

/// `threadUpdates.markRead {threadId}`: Mark as read clears that thread's unread mark only.
pub(super) fn mark_read(app: &HirdApp, payload: &Value) -> Option<Action> {
    let key = ThreadKey::from_address(&Address(string(payload, "threadId").to_owned()))?;
    app.client.state.is_unseen(&key).then(|| Action::MarkRead(vec![key]))
}

#[cfg(test)]
#[test]
fn desktop_updates_list_threads_waiting_for_the_user_first_without_a_feed() {
    let ctx = egui::Context::default();
    let app = crate::app::tests::demo_app(&ctx);
    assert!(app.client.state.hub.request_feed.is_none(), "the window never subscribes to the feed");
    let attention = AttentionMap::compute(&app.client.state);
    let waiting: Vec<String> = attention.own.keys().map(|k| k.address().0).collect();
    assert!(!waiting.is_empty(), "the demo has threads that need the user");
    let v = desktop_view(&app, &attention);
    let items = v["items"].as_array().unwrap();
    let first = &items[0];
    assert!(waiting.contains(&first["id"].as_str().unwrap().to_owned()), "waiting threads come first");
    let request = &first["requests"][0];
    assert_eq!(request["decisions"], false, "answered in the thread, not in place");
    assert!(request["requestId"].is_null());
    assert!(!request["kind"].as_str().unwrap().is_empty(), "it says why");
    // The phone's view keeps to the feed: no feed, no requests.
    let phone = view(&app, &attention);
    assert!(phone["items"].as_array().unwrap().iter().all(|i| i["requests"].as_array().unwrap().is_empty()));
}

#[cfg(test)]
#[test]
fn a_waiting_worker_keeps_its_card_without_a_feed_and_an_idle_one_has_none() {
    let ctx = egui::Context::default();
    let mut app = crate::app::tests::demo_app(&ctx);
    let index = hird_core::demo::threads::index();
    let users = hird_core::demo::threads::users();
    app.open(&hird_core::demo::threads::fix(), None);
    for key in hird_core::sidebar::all_unseen_keys(&app.client.state) {
        app.client.state.view.entry(key).or_default().unseen = false;
    }
    app.client.state.view.entry(users.clone()).or_default().unseen = true;
    let attention = AttentionMap::compute(&app.client.state);
    assert!(app.client.state.hub.request_feed.is_none(), "no feed yet (or a hub without one)");
    assert!(attention.own.contains_key(&index), "index-rebuild, a worker, waits for an approval");
    let ids: Vec<String> = view(&app, &attention)["items"].as_array().unwrap().iter().map(|i| i["id"].as_str().unwrap().to_owned()).collect();
    assert!(ids.contains(&index.address().0), "a waiting worker is listed on the phone too");
    assert!(!ids.contains(&users.address().0), "an unread worker that waits for nothing has no card");
}

#[cfg(test)]
#[test]
fn the_envelope_count_is_the_dialogs_card_count() {
    let ctx = egui::Context::default();
    let mut app = crate::app::tests::demo_app(&ctx);
    let check = |app: &HirdApp, why: &str| {
        let map = AttentionMap::compute(&app.client.state);
        let cards = desktop_view(app, &map)["items"].as_array().unwrap().len();
        assert_eq!(hird_core::sidebar::updates_count(&app.client.state, &map), cards, "{why}");
    };
    check(&app, "the demo as it starts");
    for key in hird_core::sidebar::all_unseen_keys(&app.client.state) {
        app.client.state.view.entry(key).or_default().unseen = false;
    }
    check(&app, "nothing unread: the waiting threads");
    for key in [hird_core::demo::threads::users(), hird_core::demo::threads::notes(), hird_core::demo::threads::index()] {
        app.client.state.view.entry(key).or_default().unseen = true;
    }
    check(&app, "an idle worker, a root and a waiting worker unread");
}

#[cfg(test)]
#[test]
fn updates_lists_unread_threads_with_their_gist_and_marks_one_read() {
    let ctx = egui::Context::default();
    let mut app = crate::app::tests::demo_app(&ctx);
    let orch = hird_core::demo::threads::orchestrator();
    let users = hird_core::demo::threads::users();
    let notes = hird_core::demo::threads::notes();
    // The window shows the orchestrator at first, and a shown thread is never unread.
    app.open(&hird_core::demo::threads::fix(), None);
    let snapshot = |app: &HirdApp| view(app, &AttentionMap::compute(&app.client.state));
    // index-rebuild, a worker, waits for an approval: listed first whatever is unread (the
    // test above); set aside here, where the unread threads are what is checked.
    let waiting = hird_core::demo::threads::index().address().0;
    let ids = |v: &Value| v["items"].as_array().unwrap().iter().map(|i| i["id"].as_str().unwrap().to_owned()).filter(|id| *id != waiting).collect::<Vec<_>>();
    for key in hird_core::sidebar::all_unseen_keys(&app.client.state) {
        app.client.state.view.entry(key).or_default().unseen = false;
    }
    assert!(ids(&snapshot(&app)).is_empty(), "nothing unread, no request feed: only the waiting worker");

    for key in [&orch, &users, &notes] {
        app.client.state.view.entry(key.clone()).or_default().unseen = true;
    }
    let v = snapshot(&app);
    // users-service is the orchestrator's worker: no card of its own, the orchestrator's gist
    // consolidates its work.
    assert_eq!(ids(&v), vec![orch.address().0, notes.address().0], "the most recent first, no worker");
    let first = v["items"].as_array().unwrap().iter().find(|i| i["id"] == orch.address().0).unwrap();
    assert!(first["gist"]["what"].as_str().unwrap().starts_with("Users and billing moved"));
    assert_eq!(first["gist"]["where"], "auth/users · auth/billing");
    assert!(first["gist"]["at"].is_i64());
    let second = v["items"].as_array().unwrap().iter().find(|i| i["id"] == notes.address().0).unwrap();
    assert_eq!(second["unseen"], true, "a finished unread thread is marked unread");
    assert!(second["gist"]["why"].is_null(), "a W that means nothing here is absent");

    // Mark as read clears that thread only; Keep unread is the phone's own (it just moves on).
    crate::view_controller::dispatch(&mut app, &ctx, &mut None, "threadUpdates.markRead", &json!({ "threadId": orch.address().0 })).unwrap();
    assert!(!app.client.state.is_unseen(&orch));
    assert!(app.client.state.is_unseen(&notes));
    assert_eq!(ids(&snapshot(&app)), vec![notes.address().0]);
}
