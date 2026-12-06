//! External dialogs in the view frames (P418, docs/16-external-dialogs.md): the frame a native
//! renderer (WPF, Android) builds a dialog from — the integrator's layout tree as data, the
//! source line, and the problems of the last submit — and the commands that answer it. The
//! renderers build their controls from the tree at runtime and keep the values the user typed;
//! they send those values with the button pressed, and this controller validates and answers
//! ([`hird_core::dialogs`]). Also the inbox: its rows (Needs you) and the open inbox dialog.

use super::*;
use hird_core::dialogs::{self, DialogDraft};
use hird_core::public_extension;
use hird_protocol::attach::{self, INBOX_THREAD};
use hird_protocol::{DialogAnswer, DialogNode, DialogRequest, RequestBody, RequestId, RequestItem, RequestState, TargetId, ThreadId};

/// The dialog part of a frame: what the renderer walks. `enabled` is false once the integrator
/// has gone or the request is not this window's to answer; Dismiss stays.
pub(super) fn frame(d: &DialogRequest, target_name: &str, draft: Option<&DialogDraft>, actionable: bool) -> Value {
    json!({
        "title": d.title,
        "source": dialogs::source_line(d, target_name),
        "gone": dialogs::gone_line(d),
        "layout": d.layout,
        "enabled": actionable && dialogs::answerable(d),
        "hasButtons": !dialogs::buttons(&d.layout).is_empty(),
        "problems": draft.map(|d| json!(d.problems)).unwrap_or_else(|| json!({})),
        "newerHird": dialogs::NEWER_HIRD,
    })
}

pub(super) fn files_frame(state: &hird_core::state::AppState, target: &TargetId, request: &RequestId, frame: &mut Value) {
    let mut files = serde_json::Map::new();
    for ((t, r, id), file) in &state.dialog_files {
        if t == target && r == request {
            files.insert(id.clone(), json!({"name":file.name,"ready":file.upload_id.is_some(),"error":file.error}));
        }
    }
    frame["files"] = Value::Object(files);
}

pub(super) fn file_action(app: &mut HirdApp, target: TargetId, request: RequestId, layout: &DialogNode, act: &str) -> bool {
    let Some((verb, input)) = act.split_once(':') else { return false };
    if !matches!(verb, "dialogFilePick" | "dialogFileRemove") { return false; }
    if hird_protocol::dialog_tree::nodes(layout).iter().any(|n| matches!(n, DialogNode::FileInput(i) if i.id == input && i.disabled != Some(true))) {
        app.apply(vec![Action::DialogFile((target, request, input.to_owned()), verb == "dialogFilePick")]);
    }
    true
}

/// The answer for a renderer's `dialog:<button>` (with `values`) or `dialogDismiss`; problems
/// are kept on the draft for the next frame.
pub(super) fn answer(app: &mut HirdApp, key: (TargetId, ThreadId, RequestId), d: &DialogRequest, action: &str, p: &Value) -> Result<DialogAnswer, String> {
    if action == "dialogDismiss" {
        app.ui.dialog_drafts.remove(&key);
        return Ok(dialogs::cancel());
    }
    let Some(button) = action.strip_prefix("dialog:") else { return Err("Unknown dialog action".into()) };
    let mut draft = DialogDraft::from_wire(&d.layout, &p["values"]);
    dialogs::sync_files(&mut draft, &d.layout, &app.client.state, &key.0, &key.2);
    match dialogs::answer(&d.layout, &draft, button) {
        Ok(a) => {
            app.ui.dialog_drafts.remove(&key);
            Ok(a)
        }
        Err(problems) => {
            let first = problems.values().next().cloned().unwrap_or_default();
            draft.problems = problems;
            app.ui.dialog_drafts.insert(key, draft);
            Err(first)
        }
    }
}

/// The inbox rows for Needs you: one per open dialog, under its target.
pub(super) fn rows(app: &HirdApp) -> Value {
    let state = &app.client.state;
    Value::Array(
        state
            .inbox
            .needing_you()
            .into_iter()
            .map(|e| {
                let target_name = state.target_name(e.target);
                let title = dialogs::inbox_title(&e.request);
                json!({
                    "id": format!("{}:{}", e.target, e.request.request_id),
                    "fallback": { "summary": title, "state": inbox_state(&e.request) },
                    "actions": [sidebar_view::action("open", "Open", true)],
                    "target": e.target, "requestId": e.request.request_id, "title": title,
                    "source": e.dialog.map(|dialog| &dialog.source.name), "targetName": target_name,
                    "detail": e.dialog.map(|dialog| dialogs::source_line(dialog, &target_name)),
                    "unsupported": e.dialog.is_none(),
                    "unknown": e.request.state == RequestState::Unknown,
                    "gone": e.dialog.is_some_and(|dialog| !dialog.channel_open),
                })
            })
            .collect(),
    )
}

/// Attach the shared presentation to the two non-input nodes that need it.
fn decorate_layout(node: &DialogNode, frame: &mut Value) {
    use hird_core::dialog_view::inbox_layout;
    match node {
        DialogNode::Table(table) => {
            frame["columnSizing"] = json!(inbox_layout::table_columns(&table.columns, &table.rows));
            frame["nativeRows"] = json!(table.rows.iter().map(|row| {
                row.iter().map(|cell| inbox_layout::table_native_text(cell)).collect::<Vec<_>>()
            }).collect::<Vec<_>>());
        }
        DialogNode::Progress(progress) => {
            frame["caption"] = json!(inbox_layout::progress_label(progress.value.as_ref().and_then(serde_json::Number::as_f64)));
        }
        _ => {
            if let Some(children) = frame.get_mut("children").and_then(Value::as_array_mut) {
                for (child, out) in hird_protocol::dialog_tree::children(node).iter().zip(children) {
                    decorate_layout(child, out);
                }
            }
        }
    }
}

fn inbox_state(request: &RequestItem) -> &'static str {
    match request.state {
        RequestState::Pending => "Waiting for you",
        RequestState::Unknown => "Outcome unknown",
        _ => "Request closed",
    }
}

fn unsupported_view(target: &TargetId, request: &RequestItem) -> Value {
    let title = dialogs::inbox_title(request);
    let mut actions = vec![];
    if let RequestBody::Unknown(variant) = &request.body
        && matches!(request.state, RequestState::Pending | RequestState::Unknown)
    {
        actions.extend(public_extension::actions(variant, None).iter().map(public_extension::Action::descriptor));
    }
    actions.push(sidebar_view::action("later", "Later", true));
    let mut presentation = hird_core::dialog_view::DialogView::new("unsupported-inbox", title, hird_core::dialog_view::DialogWidth::Confirm);
    presentation.body.push(hird_core::dialog_view::Block::prose(public_extension::ANSWER_ELSEWHERE));
    presentation.actions = vec![hird_core::dialog_view::Action::cancel()];
    json!({
        "id": format!("{target}:{}", request.request_id),
        "target": target, "requestId": request.request_id,
        "title": title, "unsupported": true, "status": inbox_state(request),
        "fallback": { "summary": title, "state": inbox_state(request) },
        "actions": actions, "answerElsewhere": public_extension::ANSWER_ELSEWHERE,
        "presentation": presentation,
        "requestLocation": (request.state == RequestState::Pending)
            .then(|| attach::RequestLocation::inbox(target.clone(), request.request_id.clone())),
    })
}

/// The open inbox dialog, when one is shown (a sheet on the phone, a modal card on desktop).
pub(super) fn view(app: &HirdApp) -> Value {
    let Some((target, request_id)) = &app.ui.inbox_dialog else { return Value::Null };
    let state = &app.client.state;
    let Some(request) = state.inbox.request(target, request_id) else { return Value::Null };
    let Some(d) = dialogs::of(&request) else { return unsupported_view(target, &request); };
    let key = (target.clone(), ThreadId::new(INBOX_THREAD), request_id.clone());
    let pending = request.state == RequestState::Pending;
    let target_name = state.target_name(target);
    let draft = app.ui.dialog_drafts.get(&key);
    let mut v = frame(d, &target_name, draft, pending);
    files_frame(state, target, request_id, &mut v);
    decorate_layout(&d.layout, &mut v["layout"]);
    let mut draft = draft.cloned().unwrap_or_else(|| DialogDraft::new(&d.layout));
    dialogs::sync_files(&mut draft, &d.layout, state, target, request_id);
    let draft = &draft;
    let mut problems = dialogs::value_problems(&d.layout, draft);
    problems.extend(draft.problems.clone());
    v["problems"] = json!(problems);
    let presentation = hird_core::dialog_view::inbox(d, draft, &request.state,
        &dialogs::source_line(d, &target_name), state.inbox.local_summary(target, request_id), &target_name);
    let action_hints: serde_json::Map<String, Value> = presentation.actions.iter()
        .filter_map(|action| presentation.hint(action).map(|hint| (action.name.clone(), json!(hint))))
        .collect();
    // The host walks the wire layout, with field presentation from the same rules as egui.
    use hird_core::dialog_view::inbox_layout;
    let fields: serde_json::Map<String, Value> = hird_protocol::dialog_tree::nodes(&d.layout)
        .into_iter()
        .filter_map(|node| hird_protocol::dialog_tree::input(node).map(|input| {
            let lines = inbox_layout::field_lines(node);
            let mut view = json!({
                "caption": inbox_layout::caption(node),
                "hint": inbox_layout::hint(node),
                "lines": lines,
                "height": inbox_layout::field_height(lines),
            });
            if let DialogNode::Select(select) = node {
                view["menu"] = json!(inbox_layout::select_options(select).collect::<Vec<_>>());
            }
            (input.id.clone(), view)
        }))
        .collect();
    v["fields"] = json!(fields);
    v["initialFocus"] = json!(presentation.initial_focus());
    v["explicit"] = json!(presentation.explicit());
    v["presentation"] = json!(presentation);
    v["actionHints"] = json!(action_hints);
    let (status, tone) = match &request.state {
        RequestState::Pending => (None, "warning"),
        RequestState::Submitted => (
            Some(format!("You chose: {}\nSent · waiting for the target to confirm", state.inbox.local_summary(target, request_id).unwrap_or("your answer"))),
            "muted",
        ),
        RequestState::Unknown => (
            Some("Outcome unknown\nHIRD lost contact while sending your answer. It may or may not have arrived. Your answer will not be sent again.".to_owned()),
            "warning",
        ),
        other => (Some(other.as_str().to_owned()), "muted"),
    };
    let mut actions = vec![];
    if pending {
        actions.push(json!({ "id": "dialogDismiss", "label": "Dismiss", "enabled": true, "key": "Escape" }));
    }
    if request.state == RequestState::Unknown {
        actions.push(sidebar_view::action("checkLatest", "Check latest status", true));
    }
    actions.push(sidebar_view::action("later", "Later", true));
    v["target"] = json!(target);
    v["requestId"] = json!(request_id);
    v["editRevision"] = json!(app.ui.inbox_edit_revision.as_ref()
        .filter(|(target_id, id, _)| target_id == target && id == request_id)
        .map_or(0, |(_, _, revision)| *revision));
    v["pending"] = json!(pending);
    v["status"] = json!(status);
    v["tone"] = json!(tone);
    v["actions"] = json!(actions);
    v["requestLocation"] = json!(pending.then(|| attach::RequestLocation::inbox(target.clone(), request_id.clone())));
    v
}

/// `inbox.open {target, requestId}`, `inbox.action {target, requestId, action, values?}`,
/// `inbox.close {}` (Later: hidden, still in Needs you).
pub(super) fn command(app: &mut HirdApp, name: &str, p: &Value) -> Result<(), String> {
    let target = TargetId::new(string(p, "target"));
    let request_id = RequestId::new(string(p, "requestId"));
    match name {
        "inbox.open" => {
            app.ui.inbox_edit_revision = None;
            app.apply(vec![Action::OpenInboxDialog(target, request_id)]);
            Ok(())
        }
        "inbox.close" => {
            app.ui.inbox_edit_revision = None;
            app.ui.inbox_dialog = None;
            Ok(())
        }
        "inbox.edit" => {
            if !app.ui.inbox_dialog.as_ref().is_some_and(|(open_target, open_request)| {
                open_target == &target && open_request == &request_id
            }) {
                return Ok(());
            }
            let Some(revision) = p["revision"].as_u64() else { return Ok(()) };
            if app.ui.inbox_edit_revision.as_ref().is_some_and(|(last_target, last_request, last_revision)| {
                last_target == &target && last_request == &request_id && *last_revision >= revision
            }) {
                return Ok(());
            }
            let Some(request) = app.client.state.inbox.request(&target, &request_id) else { return Ok(()) };
            if request.state != RequestState::Pending {
                return Ok(());
            }
            let Some(d) = dialogs::of(&request) else { return Ok(()) };
            let key = (target.clone(), ThreadId::new(INBOX_THREAD), request_id.clone());
            let draft = app.ui.dialog_drafts.entry(key).or_insert_with(|| DialogDraft::new(&d.layout));
            if draft.edit_from_wire(&d.layout, string(p, "id"), &p["value"]) {
                app.ui.inbox_edit_revision = Some((target, request_id, revision));
            }
            Ok(())
        }
        "inbox.action" => {
            let act = string(p, "action");
            match act {
                "later" => {
                    if app.ui.inbox_dialog.as_ref() != Some(&(target, request_id)) {
                        return Err("This inbox request is no longer open.".into());
                    }
                    app.ui.inbox_edit_revision = None;
                    app.ui.inbox_dialog = None;
                    return Ok(());
                }
                "checkLatest" => {
                    app.apply(vec![Action::CheckInbox(target)]);
                    return Ok(());
                }
                _ => {}
            }
            let Some(request) = app.client.state.inbox.request(&target, &request_id) else {
                return if public_extension::is_action(act) { Err("This request is no longer available.".into()) } else { Ok(()) };
            };
            if public_extension::is_action(act) {
                let RequestBody::Unknown(variant) = &request.body else { return Err("This action is unavailable.".into()); };
                if !matches!(request.state, RequestState::Pending | RequestState::Unknown) {
                    return Err("This request action is no longer available.".into());
                }
                let actions = public_extension::actions(variant, None);
                let action = actions.iter().find(|a| a.id == act);
                if action.is_some_and(|a| matches!(a.operation, Some(public_extension::Operation::Refresh))) {
                    app.apply(vec![Action::CheckInbox(target)]);
                    return Ok(());
                }
                return Err(action.and_then(|a| a.reason).unwrap_or("This action is unavailable.").into());
            }
            let Some(d) = dialogs::of(&request).cloned() else { return Ok(()) };
            if request.state != RequestState::Pending {
                return Ok(());
            }
            if file_action(app, target.clone(), request_id.clone(), &d.layout, act) { return Ok(()); }
            let key = (target.clone(), ThreadId::new(INBOX_THREAD), request_id.clone());
            let answer = answer(app, key, &d, act, p)?;
            if answer.cancelled {
                app.ui.inbox_dialog = None;
            }
            app.apply(vec![Action::RespondInbox { target, request: request_id, answer }]);
            Ok(())
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hird_core::attention::AttentionMap;

    fn dialog(id: &str, open: bool) -> Value {
        json!({ "requestId": id, "state": "pending", "requestKind": "dialog", "title": "Deploy",
            "source": { "channelId": "c1", "name": "deployer" }, "channelOpen": open,
            "layout": { "type": "column", "children": [
                { "type": "text", "text": "Ship the build?" },
                { "type": "select", "id": "env", "label": "Environment", "required": true,
                  "options": [{ "value": "prod", "label": "Production" }, { "value": "stage", "label": "Staging" }] },
                { "type": "textInput", "id": "token", "label": "Token", "secret": true },
                { "type": "sparkles", "id": "future" },
                { "type": "button", "id": "go", "label": "Deploy", "kind": "primary" } ] } })
    }

    fn with_inbox(app: &mut HirdApp, open: bool) -> TargetId {
        let target = app.client.state.targets[0].entry.id.clone();
        app.client.state.inbox.replace(serde_json::from_value(json!({
            "target": target, "requests": [dialog("d1", open)], "channels": [{ "channelId": "c1", "name": "deployer", "connected": open }] })).unwrap());
        target
    }

    #[test]
    fn an_unknown_inbox_request_stays_in_needs_you_and_uses_a_generic_sheet() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let target = app.client.state.targets[0].entry.id.clone();
        app.client.state.inbox.replace(serde_json::from_value(json!({
            "target": target, "channels": [], "requests": [{
                "requestId": "future", "requestKind": "futureInbox", "state": "pending",
                "publicSummary": "Pick a rollout region", "secret": "do not disclose",
                "publicActions": [{"id":"latest","label":"Check latest","kind":"refresh","enabled":true}]
            }],
        })).unwrap());
        let listed = rows(&app);
        assert_eq!(listed[0]["title"], "Pick a rollout region");
        assert_eq!(listed[0]["unsupported"], true);
        app.apply(vec![Action::NeedsNext]);
        let sheet = view(&app);
        assert_eq!(sheet["requestId"], "future");
        assert_eq!(sheet["fallback"]["summary"], "Pick a rollout region");
        assert_eq!(sheet["answerElsewhere"], public_extension::ANSWER_ELSEWHERE);
        assert_eq!(sheet["actions"][0]["id"], "public:latest");
        assert!(!sheet.to_string().contains("do not disclose"));
        assert!(command(&mut app, "inbox.action", &json!({
            "target": target, "requestId": "future", "action": "public:forged",
        })).is_err());
        assert!(command(&mut app, "inbox.action", &json!({
            "target": target, "requestId": "old-request", "action": "later",
        })).is_err());
        assert_eq!(view(&app)["requestId"], "future");
    }

    #[test]
    fn an_inbox_dialog_is_listed_opened_validated_and_answered_from_frames() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let target = with_inbox(&mut app, true);
        let listed = rows(&app);
        assert_eq!(listed[0]["title"], "Deploy");
        assert_eq!(listed[0]["source"], "deployer");
        assert_eq!(view(&app), Value::Null, "not shown until opened");

        command(&mut app, "inbox.open", &json!({ "target": target, "requestId": "d1" })).unwrap();
        let v = view(&app);
        assert_eq!(v["title"], "Deploy");
        assert!(v["source"].as_str().unwrap().starts_with("From deployer on "));
        assert_eq!(v["layout"]["children"][1]["type"], "select", "the tree travels as data");
        assert_eq!(v["layout"]["children"][3]["type"], "sparkles", "unknown parts are kept for the renderer's muted line");
        assert_eq!(v["enabled"], true);
        assert_eq!(v["fields"]["env"]["caption"], "Environment *");
        assert_eq!(v["fields"]["env"]["hint"], "Choose…");
        assert_eq!(v["fields"]["env"]["menu"][0]["id"], "dialog.select.env.prod");
        assert_eq!(v["fields"]["env"]["menu"][0]["value"], "prod");
        assert_eq!(v["fields"]["token"]["height"], hird_core::design::control::HEIGHT);
        assert!(v["fields"]["future"].is_null());
        assert_eq!(v["requestLocation"]["threadId"], hird_protocol::attach::INBOX_THREAD);

        // A required choice missing: refused here, the problem comes back in the frame.
        let err = command(&mut app, "inbox.action", &json!({ "target": target, "requestId": "d1", "action": "dialog:go", "values": { "token": "s3cret" } }));
        assert!(err.is_err());
        assert_eq!(view(&app)["problems"]["env"], "Environment is required");
        assert!(app.client.state.inbox.answers.is_empty());

        command(&mut app, "inbox.action", &json!({ "target": target, "requestId": "d1", "action": "dialog:go", "values": { "env": "prod", "token": "s3cret" } })).unwrap();
        let sent = app.client.state.inbox.answers.values().next().expect("answered").clone();
        assert!(sent.summary.starts_with("Deploy · Environment: Production"), "{}", sent.summary);
        assert!(!sent.summary.contains("s3cret"));
        assert!(app.demo.as_ref().unwrap().requests().iter().any(|(t, method, p)| t.as_ref() == Some(&target)
            && method == "inbox/respond" && p["response"]["action"] == "go" && p["opId"].is_string()));
        assert!(view(&app)["status"].as_str().unwrap().starts_with("You chose: Deploy"));
        assert!(rows(&app).as_array().unwrap().is_empty(), "a submitted dialog leaves Needs you");
    }

    #[test]
    fn inbox_edits_update_the_blocked_reason_without_answering_or_rebuilding_fields() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let target = with_inbox(&mut app, true);
        command(&mut app, "inbox.open", &json!({ "target": target, "requestId": "d1" })).unwrap();
        let before = view(&app);
        assert!(before["presentation"]["actions"][0]["disabled"].is_string());
        for (revision, id, value) in [(1, "env", "prod"), (2, "token", "local draft")] {
            command(&mut app, "inbox.edit", &json!({
                "target": target, "requestId": "d1", "revision": revision, "id": id, "value": value
            })).unwrap();
        }
        let ready = view(&app);
        assert_eq!(ready["editRevision"], 2);
        assert_eq!(ready["layout"], before["layout"]);
        assert_eq!(ready["fields"], before["fields"]);
        assert!(ready["presentation"]["actions"][0]["disabled"].is_null());
        assert!(app.client.state.inbox.answers.is_empty());

        command(&mut app, "inbox.edit", &json!({
            "target": target, "requestId": "d1", "revision": 1, "id": "env", "value": null
        })).unwrap();
        assert_eq!(view(&app), ready, "an older edit cannot change the active revision");

        command(&mut app, "inbox.edit", &json!({
            "target": target, "requestId": "d1", "revision": 3, "id": "env", "value": null
        })).unwrap();
        let blocked = view(&app);
        assert_eq!(blocked["editRevision"], 3);
        assert!(blocked["presentation"]["actions"][0]["disabled"].is_string());
        assert!(!blocked.to_string().contains("local draft"), "the view never returns typed secrets");
        command(&mut app, "inbox.action", &json!({ "target": target, "requestId": "d1", "action": "later" })).unwrap();
        assert!(view(&app).is_null());
        command(&mut app, "inbox.open", &json!({ "target": target, "requestId": "d1" })).unwrap();
        assert_eq!(view(&app)["editRevision"], 0);
        assert_eq!(view(&app)["presentation"]["actions"], blocked["presentation"]["actions"], "reopen preserves the current draft");
    }

    #[test]
    fn a_dialog_whose_integrator_is_away_says_so_and_still_answers() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let target = with_inbox(&mut app, false);
        command(&mut app, "inbox.open", &json!({ "target": target, "requestId": "d1" })).unwrap();
        let v = view(&app);
        assert_eq!(v["gone"], "deployer is not connected · your answer will be delivered when it reconnects");
        assert_eq!(v["enabled"], true);
        command(&mut app, "inbox.action", &json!({ "target": target, "requestId": "d1", "action": "dialogDismiss" })).unwrap();
        assert_eq!(app.client.state.inbox.answers.values().next().unwrap().summary, "Dismissed");
        assert_eq!(view(&app), Value::Null, "closing it closes the card");
    }

    #[test]
    fn a_dialog_in_a_thread_is_a_dialog_row_with_its_layout() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let key = hird_core::demo::threads::parser();
        app.apply(vec![Action::Open(key.clone())]);
        let transcript = app.client.state.transcripts.get(&key).unwrap();
        let mut item = transcript.items()[0].clone();
        item.body = hird_protocol::ItemBody::Request(serde_json::from_value(dialog("d1", true)).unwrap());
        let map = AttentionMap::compute(&app.client.state);
        let mut md = super::super::markdown_view::MarkdownView::default();
        let row = super::super::transcript::render_for_tests(&app, &map, &key, transcript, &item, &mut md).unwrap();
        assert_eq!(row["kind"], "dialog");
        assert_eq!(row["title"], "Deploy");
        assert_eq!(row["dialog"]["layout"]["children"][4]["id"], "go");
        assert!(row["dialog"]["source"].as_str().unwrap().starts_with("From deployer on "));
        assert!(row["actions"].as_array().unwrap().iter().any(|a| a["id"] == "dialogDismiss"));
        assert_eq!(row["requestLocation"]["requestId"], "d1");
    }
}
