//! Window-only /btw input and the temporary side-pane tab.
use crate::{app::HirdApp, file_pane::TabKind};
use hird_core::ThreadKey;
use serde_json::{Value, json};
use std::collections::HashMap;

#[derive(Default, Debug)]
pub(crate) struct Input {
    /// Even the command prefix lives outside the persistent source draft.
    text: HashMap<ThreadKey, String>,
    armed: std::collections::HashSet<ThreadKey>,
    focus: Option<String>,
}
fn question(input: &str) -> Option<&str> {
    let rest = input.strip_prefix("/btw")?;
    (rest.is_empty() || rest.starts_with(char::is_whitespace)).then(|| rest.trim_start())
}
pub(crate) fn edit(app: &mut HirdApp, k: &ThreadKey, text: &str) -> bool {
    if text.len() > 4 && question(text).is_some() {
        app.ui.btw.armed.insert(k.clone());
    }
    if !text.is_empty() && ("/btw".starts_with(text) || app.ui.btw.armed.contains(k)) {
        app.ui.btw.text.insert(k.clone(), text.into());
        return true;
    }
    app.ui.btw.armed.remove(k);
    let previous = app.ui.btw.text.remove(k);
    text.is_empty() && previous.is_some()
}
pub(crate) fn input<'a>(app: &'a HirdApp, k: &ThreadKey) -> Option<&'a str> {
    app.ui.btw.text.get(k).map(String::as_str)
}
pub(crate) fn armed(app: &HirdApp, k: &ThreadKey) -> bool {
    app.ui.btw.armed.contains(k) || input(app, k) == Some("/btw")
}
pub(crate) fn cancel(app: &mut HirdApp, k: &ThreadKey) {
    app.ui.btw.armed.remove(k);
    app.ui.btw.text.remove(k);
}
pub(crate) fn submit(app: &mut HirdApp, k: &ThreadKey) -> bool {
    let Some(text) = input(app, k) else {
        return false;
    };
    let Some(q) = question(text).or_else(|| app.ui.btw.armed.contains(k).then_some(text)) else {
        return true;
    };
    let id = match app.client.btw_new(k, q.to_owned()) {
        Ok(id) => id,
        Err(reason) => {
            app.browsers.notice = Some(reason);
            return true;
        }
    };
    let tab_id = app.browsers.insert(k);
    let tab = app.browsers.tab_mut(k, tab_id).expect("inserted BTW tab");
    tab.kind = TabKind::Btw(id.clone());
    tab.title = "BTW".into();
    app.ui.btw.focus = Some(id.clone());
    cancel(app, k);
    app.client.btw_send(&id);
    true
}
fn active(app: &HirdApp, k: &ThreadKey) -> Option<(u64, String)> {
    let area = app.browsers.areas.get(k)?;
    let tab = area
        .tabs
        .iter()
        .find(|t| !area.chat && t.id == area.active)?;
    let TabKind::Btw(id) = &tab.kind else {
        return None;
    };
    Some((tab.id, id.clone()))
}
pub(crate) fn upkeep(app: &mut HirdApp, visible: bool) {
    for id in std::mem::take(&mut app.browsers.closed_btw) {
        if let Some(s) = app.client.btw.get(&id).filter(|s| s.promoting()) {
            let k = s.source.clone();
            let tab = app.browsers.insert(&k);
            let restored = app.browsers.tab_mut(&k, tab).unwrap();
            restored.kind = TabKind::Btw(id);
            restored.title = "BTW".into();
            app.browsers.notice = Some("Wait for the promotion outcome before closing BTW.".into());
        } else {
            app.client.btw_close(&id);
        }
    }
    // Promotion removes the session only after the broker confirms the new thread id.
    let ended: Vec<_> = app
        .browsers
        .areas
        .iter()
        .flat_map(|(k, a)| {
            a.tabs.iter().filter_map(|tab| match &tab.kind {
                TabKind::Btw(id) if !app.client.btw.contains_key(id) => Some((k.clone(), tab.id)),
                _ => None,
            })
        })
        .collect();
    for (k, tab) in ended {
        app.browsers.close(&k, tab);
    }
    if visible
        && !app.ui.settings
        && let Some(k) = app.client.state.selected_thread()
        && let Some((_, id)) = active(app, k)
        && let Some(delay) = app.client.btw_poll(&id)
    {
        app.ctx.request_repaint_after(delay);
    }
}

pub(crate) fn view(app: &HirdApp, k: &ThreadKey) -> Value {
    let Some((_, id)) = active(app, k) else {
        return Value::Null;
    };
    let Some(s) = app.client.btw.get(&id).filter(|s| s.source == *k) else {
        return Value::Null;
    };
    let snap = s.snapshot.as_ref();
    json!({"id":id,"source":k.address(),"title":app.client.state.summary(k).map(|s|s.title.as_str()),
        "cutoff":snap.map(|s|&s.cutoff),"model":snap.and_then(|s|s.model.as_ref()),
        "canClose":!s.promoting(), "entries":snap.map(|s|&s.entries),"draft":s.draft,"error":s.error,
        "state":snap.map(|s|s.state.as_str()),"busy":s.busy(),"canStop":s.running() && !s.busy(),
        "canStopAndSend":s.running() && !s.busy() && !s.draft.trim().is_empty() && !s.uncertain, "canSend":s.can_send(),"canPromote":s.can_promote(),"editable":!s.busy() && !s.expired && !s.uncertain })
}
pub(crate) fn command(app: &mut HirdApp, k: &ThreadKey, cmd: &str, p: &Value) {
    if cmd == "btw.cancelCommand" {
        cancel(app, k);
        return;
    }
    let Some((tab, id)) = active(app, k) else {
        return;
    };
    if p["id"].as_str() != Some(&id) || !app.client.btw.get(&id).is_some_and(|s| s.source == *k) {
        return;
    }
    match cmd {
        "btw.edit" => {
            if let Some(text) = p["text"].as_str()
                && let Some(s) = app
                    .client
                    .btw
                    .get_mut(&id)
                    .filter(|s| !s.busy() && !s.expired && !s.uncertain)
            {
                s.draft = text.to_owned();
            }
        }
        "btw.send" => app.client.btw_send(&id),
        "btw.stopAndSend" => app.client.btw_stop_and_send(&id),
        "btw.stop" => app.client.btw_interrupt(&id),
        "btw.promote" => app.client.btw_promote(&id),
        "btw.close" => {
            app.client.btw_close(&id);
            app.browsers.close(k, tab);
        }
        _ => {}
    }
}
pub(crate) fn draw(ui: &mut egui::Ui, app: &mut HirdApp, k: &ThreadKey, id: &str) {
    let title = app
        .client
        .state
        .summary(k)
        .map(|s| s.title.clone())
        .unwrap_or_else(|| k.address().to_string());
    let Some(s) = app.client.btw.get_mut(id).filter(|s| s.source == *k) else {
        return;
    };
    ui.strong("BTW · Read-only · Not saved");
    ui.label(format!("Source: {title}"));
    if let Some(snap) = &s.snapshot {
        ui.label(format!("Through completed turn {}", snap.cutoff));
    }
    if let Some(error) = &s.error {
        ui.colored_label(app.p.failed, error);
    }
    let mut cmd = None;
    ui.horizontal_wrapped(|ui| {
        if ui
            .add_enabled(s.can_promote(), egui::Button::new("Promote to Thread"))
            .clicked()
        {
            cmd = Some("btw.promote");
        }
        if ui
            .add_enabled(!s.promoting(), egui::Button::new("Close"))
            .clicked()
        {
            cmd = Some("btw.close");
        }
    });
    let height = (ui.available_height() - 104.).max(60.);
    egui::ScrollArea::vertical()
        .max_height(height)
        .stick_to_bottom(true)
        .show(ui, |ui| {
            if let Some(snap) = &s.snapshot {
                for entry in &snap.entries {
                    ui.strong(if entry.role == "user" { "You" } else { "Agent" });
                    ui.add(egui::Label::new(&entry.text).selectable(true));
                }
            }
        });
    let editor = ui.add_enabled(
        !s.busy() && !s.expired && !s.uncertain,
        egui::TextEdit::multiline(&mut s.draft)
            .desired_rows(2)
            .desired_width(f32::INFINITY)
            .hint_text("Ask a side question…"),
    );
    if app.ui.btw.focus.as_deref() == Some(id) && editor.enabled() {
        editor.request_focus();
        app.ui.btw.focus = None;
    }
    ui.horizontal(|ui| {
        if s.running() {
            if !s.draft.trim().is_empty()
                && ui
                    .add_enabled(
                        !s.busy() && !s.uncertain,
                        egui::Button::new("Stop and send"),
                    )
                    .clicked()
            {
                cmd = Some("btw.stopAndSend");
            }

            if ui
                .add_enabled(!s.busy(), egui::Button::new("Stop BTW"))
                .clicked()
            {
                cmd = Some("btw.stop");
            }
        } else if ui
            .add_enabled(s.can_send(), egui::Button::new("Send"))
            .clicked()
        {
            cmd = Some("btw.send");
        }
    });
    if let Some(cmd) = cmd {
        command(app, k, cmd, &json!({"id":id}));
    }
}
