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
    composing: bool,
    selection: HashMap<String, crate::seltext::TextSel>,
}
fn question(input: &str) -> Option<&str> {
    if !input.get(..4)?.eq_ignore_ascii_case("/btw") {
        return None;
    }
    let rest = &input[4..];
    (rest.is_empty() || rest.starts_with(char::is_whitespace)).then(|| rest.trim_start())
}
pub(crate) fn has_question_prefix(input: &str) -> bool {
    input.len() > 4 && question(input).is_some()
}
pub(crate) fn edit(app: &mut HirdApp, k: &ThreadKey, text: &str) -> bool {
    if has_question_prefix(text) {
        app.ui.btw.armed.insert(k.clone());
    }
    if !text.is_empty() && ("/btw".get(..text.len()).is_some_and(|prefix| prefix.eq_ignore_ascii_case(text)) || app.ui.btw.armed.contains(k)) {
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
    app.ui.btw.armed.contains(k) || input(app, k).is_some_and(|text| text.eq_ignore_ascii_case("/btw"))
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
    app.browsers.set_full_screen(k, true);
    app.browsers.select(k, tab_id);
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
        app.ui.btw.selection.remove(&id);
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
/// Render the same transcript column and message bubble as the main chat, with a
/// separate editor and selection so this tab never touches the source draft.
pub(crate) fn draw(ui: &mut egui::Ui, app: &mut HirdApp, k: &ThreadKey, id: &str) {
    use crate::{composer::{self, Submit}, markdown, seltext::SelCx, theme, widgets};
    use hird_core::{design::{line, radius, space, text}, prefs::SendKey, selection::Unit};

    let title = app.client.state.summary(k).map(|s| s.title.clone())
        .unwrap_or_else(|| k.address().to_string());
    let Some(s) = app.client.btw.get_mut(id).filter(|s| s.source == *k) else { return };
    let p = app.p;
    let width = app.ui.chat_width;
    let alignment = app.ui.chat_alignment;
    let send_key = app.ui.send_key;
    let (send_hint, interrupt_hint) = match send_key {
        SendKey::Enter => ("Enter", "Ctrl+Enter"),
        SendKey::CtrlEnter => ("Ctrl+Enter", "Ctrl+Shift+Enter"),
    };
    let editing = !s.busy() && !s.expired && !s.uncertain;
    let mut command_name = None;

    let column = |ui: &mut egui::Ui, contents: &mut dyn FnMut(&mut egui::Ui)| {
        let rect = crate::thread::column(ui.available_rect_before_wrap(), width, alignment);
        ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
            ui.set_width(rect.width());
            contents(ui);
        });
    };
    egui::Panel::top(egui::Id::unique(("btw-header", id))).show_separator_line(false)
        .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(0, 8)))
        .show(ui, |ui| column(ui, &mut |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(egui::RichText::new("BTW").font(theme::bold(text::TITLE.size)).color(p.text));
                ui.label(widgets::secondary("Read-only · Not saved", &p));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add_enabled_ui(s.can_promote(), |ui| widgets::plain(ui, &p, "Promote to Thread", None))
                        .inner.clicked()
                    {
                        command_name = Some("btw.promote");
                    }
                });
            });
            ui.add(egui::Label::new(widgets::secondary(format!("From {title}"), &p)).truncate());
            let model = s.snapshot.as_ref().and_then(|snapshot| snapshot.model.as_ref());
            let info = if let Some(model) = model {
                format!("{model} · Uses completed turns; some source context may be omitted.")
            } else {
                "Uses completed turns; some source context may be omitted.".into()
            };
            ui.label(widgets::secondary(info, &p));
        }));

    let editor_id = egui::Id::unique(("btw-editor", id));
    let mut focus = editing && app.ui.btw.focus.as_deref() == Some(id);
    if focus { app.ui.btw.focus = None; }
    egui::Panel::bottom(egui::Id::unique(("btw-composer", id))).show_separator_line(false)
        .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(0, 10)))
        .show(ui, |ui| column(ui, &mut |ui| {
            if let Some(error) = &s.error {
                ui.label(egui::RichText::new(error).color(p.failed));
                ui.add_space(space::XS);
            }
            let editor_frame = egui::Frame::NONE.fill(p.faint).corner_radius(radius::CARD)
                .inner_margin(egui::Margin::symmetric(12, 8)).show(ui, |ui| {
                    let submit = composer::text_box(ui, &mut s.draft, editor_id, "Message in BTW…",
                        &p, &mut app.ui.btw.composing, editing, &mut focus, send_key);
                    ui.add_space(space::XS);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if s.running() {
                            if composer::composer_action(ui, &p, "btw.stop", false, "Stop", None, !s.busy()).clicked() {
                                command_name = Some("btw.stop");
                            }
                            let can_interrupt = editing && !s.draft.trim().is_empty();
                            if composer::composer_action(ui, &p, "btw.stopAndSend", false, "Stop and send", Some(interrupt_hint), can_interrupt)
                                .clicked() || can_interrupt && submit == Submit::SendNow
                            {
                                command_name = Some("btw.stopAndSend");
                            }
                        } else if composer::composer_action(ui, &p, "btw.send", true, "Send", Some(send_hint), s.can_send())
                            .clicked() || s.can_send() && submit != Submit::None
                        {
                            command_name = Some("btw.send");
                        }
                    });
                });
            if ui.memory(|memory| memory.has_focus(editor_id)) {
                ui.painter().rect_stroke(editor_frame.response.rect, radius::CARD,
                    egui::Stroke::new(line::FOCUS, p.focus), egui::StrokeKind::Inside);
            }
            crate::ux_side::record_visible(ui, "btw.composer", crate::anchors::Anchor {
                visual: editor_frame.response.rect, hit: None, text: None,
            });
        }));

    let selection = app.ui.btw.selection.entry(id.to_owned()).or_default();
    selection.begin(k);
    let scroll = egui::ScrollArea::vertical().id_salt(("btw-history", id))
        .auto_shrink([false, false]).stick_to_bottom(true).show(ui, |ui| {
            column(ui, &mut |ui| {
                ui.add_space(space::M);
                if let Some(snap) = &s.snapshot {
                    for (index, entry) in snap.entries.iter().enumerate() {
                        let user = entry.role == "user";
                        let blocks = if user { markdown::parse_typed(&entry.text) } else { markdown::parse(&entry.text) };
                        let refs: Vec<_> = blocks.iter().collect();
                        let mut sel = SelCx { ts: selection, unit: Unit::new(index, 0) };
                        if user {
                            let natural = markdown::natural_width(ui, &refs, &p, text::MESSAGE.size);
                            crate::messages::bubble(ui, &p, natural, |ui| {
                                markdown::show(ui, &mut sel, &refs, &p, p.text, text::MESSAGE.size);
                            });
                        } else {
                            markdown::show(ui, &mut sel, &refs, &p, p.text, text::MESSAGE.size);
                        }
                        ui.add_space(space::L);
                    }
                } else if !s.busy() && s.error.is_none() {
                    ui.label(widgets::secondary("Ask a side question. Your main chat stays unchanged.", &p));
                }
                if s.running() || s.busy() {
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new().size(14.0));
                        ui.label(widgets::secondary(if s.promoting() { "Promoting…" } else { "Thinking…" }, &p));
                    });
                }
            });
        });
    let entries = s.snapshot.as_ref().map_or(&[][..], |snap| snap.entries.as_slice());
    if selection.end(ui, scroll.inner_rect, None, |index| {
        entries.get(index).map_or_else(Vec::new, |entry| {
            let blocks = if entry.role == "user" { markdown::parse_typed(&entry.text) } else { markdown::parse(&entry.text) };
            vec![(Unit::new(index, 0), markdown::plain_parts(&blocks.iter().collect::<Vec<_>>()))]
        })
    }) {
        ui.ctx().request_repaint();
    }
    if let Some(url) = selection.take_opened_link() {
        app.apply(vec![crate::app::Action::OpenUrl(url)]);
    }
    if let Some(cmd) = command_name {
        command(app, k, cmd, &json!({"id":id}));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_btw_fills_the_pane_and_focuses_the_private_chat_composer() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let key = hird_core::demo::threads::fix();
        app.open(&key, None);
        for _ in 0..6 { app.pump_demo(); }
        app.client.state.transcripts.get_mut(&key).unwrap().effective.as_mut().unwrap()
            .capabilities.push(hird_protocol::Capability::SideChat);
        assert!(edit(&mut app, &key, "/BTW "));
        assert!(submit(&mut app, &key));
        let (tab, id) = active(&app, &key).expect("the BTW tab is selected");
        app.client.btw.get_mut(&id).unwrap().snapshot = Some(hird_protocol::BtwSnapshot {
            btw_id: id.clone(), thread_id: key.thread.clone(), cutoff: "finished".into(),
            model: None, state: "idle".into(), error: None, entries: vec![
                hird_protocol::BtwEntry { role: "user".into(), text: "A side question".into() },
                hird_protocol::BtwEntry { role: "assistant".into(), text: "**Answer**".into() },
            ],
        });
        crate::anchors::enable(true);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 800.0));
        for _ in 0..4 {
            crate::app::tests::window_frame(&ctx, &mut app, egui::RawInput {
                screen_rect: Some(screen), ..Default::default()
            });
        }
        let anchors = crate::anchors::snapshot(&ctx);
        assert!(anchors["btw.composer"].visual.bottom() > 660.0);
        assert!(ctx.memory(|m| m.has_focus(egui::Id::unique(("btw-editor", id.as_str())))));
        assert!(app.browsers.areas[&key].tabs_full_screen());
        assert_eq!(app.browsers.areas[&key].active, tab);
        assert!(!app.browsers.areas[&key].chat);
        app.browsers.select_chat(&key);
        assert!(app.browsers.areas[&key].chat);
        assert!(active(&app, &key).is_none());
    }
}
