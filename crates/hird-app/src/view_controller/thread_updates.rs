//! The Updates screen on Android (docs/decisions/updates-gist.md): one card per thread that is
//! unread or waits for the user, with the agent's own gist of its latest turn (the five W's) and
//! the thread's pending requests. The phone merges this view from every hub it is attached to,
//! so it is built by hidden controllers too, and carries no clock: times are Unix seconds.

use super::*;
use hird_core::attention::AttentionMap;
use std::collections::BTreeMap;

/// The `threadUpdates` view: `items`, those waiting for the user first, then the most recent.
pub(crate) fn view(app: &HirdApp, attention: &AttentionMap) -> Value {
    let state = &app.client.state;
    let mut requests: BTreeMap<ThreadKey, Vec<Value>> = BTreeMap::new();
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
    let mut items: Vec<(bool, i64, Value)> = keys.into_iter().filter_map(|key| {
        let summary = state.summary(&key)?;
        let display = hird_core::attention::display(state, attention, &key);
        let pending = requests.remove(&key).unwrap_or_default();
        let updated = hird_core::time::secs(&summary.updated_at).unwrap_or(0);
        let provider = state.provider_of(&key);
        let logo = provider.and_then(|p| crate::logos::for_kind(p.kind.as_str()));
        let color = logo.and_then(|(_, color)| color).map(|c| format!("#{:02X}{:02X}{:02X}", c.r(), c.g(), c.b()));
        let gist = summary.gist.as_ref().map(|g| json!({
            "what": g.what, "why": g.why, "who": g.who, "when": g.when, "where": g.r#where,
            "questions": g.questions.clone().unwrap_or_default(),
            "at": hird_core::time::secs(&g.at),
        }));
        let waiting = !pending.is_empty();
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
fn updates_lists_unread_threads_with_their_gist_and_marks_one_read() {
    let ctx = egui::Context::default();
    let mut app = crate::app::tests::demo_app(&ctx);
    let users = hird_core::demo::threads::users();
    let notes = hird_core::demo::threads::notes();
    let snapshot = |app: &HirdApp| view(app, &AttentionMap::compute(&app.client.state));
    let ids = |v: &Value| v["items"].as_array().unwrap().iter().map(|i| i["id"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
    for key in hird_core::sidebar::all_unseen_keys(&app.client.state) {
        app.client.state.view.entry(key).or_default().unseen = false;
    }
    assert!(snapshot(&app)["items"].as_array().unwrap().is_empty(), "nothing unread, no request feed");

    for key in [&users, &notes] {
        app.client.state.view.entry(key.clone()).or_default().unseen = true;
    }
    let v = snapshot(&app);
    assert_eq!(ids(&v), vec![users.address().0.clone(), notes.address().0.clone()], "the most recent first");
    let first = &v["items"][0];
    assert!(first["gist"]["what"].as_str().unwrap().starts_with("Moved the users endpoints"));
    assert_eq!(first["gist"]["where"], "auth/users · 3 files");
    assert!(first["gist"]["when"].is_null(), "a W that means nothing here is absent");
    assert!(first["gist"]["at"].is_i64());
    assert_eq!(first["unseen"], true);

    // Mark as read clears that thread only; Keep unread is the phone's own (it just moves on).
    crate::view_controller::dispatch(&mut app, &ctx, &mut None, "threadUpdates.markRead", &json!({ "threadId": users.address().0 })).unwrap();
    assert!(!app.client.state.is_unseen(&users));
    assert!(app.client.state.is_unseen(&notes));
    assert_eq!(ids(&snapshot(&app)), vec![notes.address().0.clone()]);
}
