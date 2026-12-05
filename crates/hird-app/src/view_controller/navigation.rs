use super::*;
use crate::commander::{self, CommanderUi, Row};
use hird_core::commands::{self, Avail};

pub(super) fn command_view(app: &HirdApp) -> Value {
    let Some(ui) = &app.ui.commander else {
        return Value::Null;
    };
    let (rows, leading_check) = commander::level_rows(app, ui);
    let step = ui.step.map(|(cmd, _)| cmd);
    let view = hird_core::commander::view(step, &rows, &app.ui.bindings, leading_check);
    let (cursor, keyed) = ui.native_cursor();
    let hovered = view.entries.iter().find_map(|entry| match entry {
        hird_core::commander::Entry::Item { id, .. }
            if crate::ux_side::forced(&format!("menu.item.{id}")).hovered => Some(id),
        _ => None,
    });
    let palette = app.palette_for(&app.ctx).on_raised();
    let hex = |color: egui::Color32| format!("#{:02X}{:02X}{:02X}", color.r(), color.g(), color.b());
    json!({
        "view": view, "cursor": cursor, "keyed": keyed,
        "colors": {
            "hover": hex(palette.hover), "focus": hex(palette.focus), "disabled": hex(palette.unavailable),
        },
        "hovered": hovered,
        "backHover": crate::ux_side::forced("commander.back").hovered,
        "scrollHover": crate::ux_side::forced(commander::SCROLL_ID).hovered,
        "query": ui.query,
        "step": step.map(|cmd| commands::def_of(cmd).id),
    })
}

pub(super) fn command(
    app: &mut HirdApp,
    ctx: &egui::Context,
    cmd: &str,
    payload: &Value,
) -> Result<Option<&'static str>, String> {
    match cmd {
        "commander.open" => {
            if app.ui.commander.is_none() {
                let card = focused_card(app, payload);
                crate::ux_side::set_last_input_keys(ctx, payload["keyed"] == true);
                app.ui.commander = Some(CommanderUi::open(None, card, ctx));
            }
        }
        "commander.close" => app.ui.commander = None,
        "commander.back" => app.ui.commander = app.ui.commander.take().map(CommanderUi::back),
        "commander.query" => {
            if let Some(ui) = &mut app.ui.commander {
                ui.query = string(payload, "text").to_owned();
            }
        }
        "commander.pick" => {
            let Some(mut ui) = app.ui.commander.take() else {
                return Ok(None);
            };
            let id = string(payload, "id");
            let keyed = payload["keyed"] == true;
            let choose_first = keyed && payload.get("id").is_some_and(Value::is_null);
            let rows = commander::rows(app, &ui);
            let view = hird_core::commander::view(ui.step.map(|(cmd, _)| cmd), &rows, &app.ui.bindings, false);
            let entry = if choose_first {
                view.initial_entry(&ui.query).and_then(|index| view.entries.get(index))
            } else {
                view.entries.iter().find(|entry| {
                    matches!(entry, hird_core::commander::Entry::Item { id: key, .. } if key == id)
                })
            };
            let choice = entry.and_then(|entry| match entry {
                hird_core::commander::Entry::Item { index, reason: None, .. } => Some(*index),
                _ => None,
            });
            let mut actions = Vec::new();
            let row = choice.filter(|_| string(payload, "query") == ui.query)
                .and_then(|index| rows.into_iter().nth(index));
            if let Some(row) = row {
                if payload["request"].is_u64() && let Row::Cmd(row) = &row
                    && matches!(row.cmd, commands::Cmd::PrevMessage | commands::Cmd::NextMessage | commands::Cmd::JumpToBottom | commands::Cmd::CopySelection)
                {
                    if selected_thread(app).map(|key| key.address()).as_ref().map_or("", |address| address.as_str()) != string(payload, "threadId") {
                        app.ui.commander = Some(ui);
                        return Ok(None);
                    }
                    let id = commands::def_of(row.cmd).id;
                    commands::note_recent(&mut app.ui.recent, id);
                    return Ok(Some(id));
                }
                crate::ux_side::set_last_input_keys(ctx, keyed);
                ui.set_cursor_mode(payload["cursorKeyed"].as_bool().unwrap_or(keyed));
                commander::activate(app, ctx, ui, &row, &mut actions);
                app.apply(actions);
            } else {
                app.ui.commander = Some(ui);
            }
        }
        _ => return Err(format!("Unknown Commander action {cmd}")),
    }
    Ok(None)
}

fn focused_card(app: &HirdApp, payload: &Value) -> Option<(ThreadKey, ItemId)> {
    let thread = selected_thread(app)?;
    let card = payload["card"].as_str()?;
    if app.ui.settings || thread.address().as_str() != payload["threadId"].as_str()? {
        return None;
    }
    Some((thread.clone(), selected_item(app, card).or_else(|| hird_core::copies::find(&app.client.state, thread, &card.into()).map(|c| c.id()))?))
}

pub(super) fn places(app: &HirdApp, forward: bool) -> Vec<Value> {
    app.ui
        .history
        .menu(forward, &|p| app.place_exists(p))
        .into_iter()
        .map(|(steps, entry)| {
            let (label, detail) = crate::nav::label(app, entry);
            json!({ "steps": steps, "label": label, "detail": detail })
        })
        .collect()
}

/// Touch routes for catalogue actions without an equivalent direct control in Android.
const ANDROID_TOUCH_COMMANDS: &[commands::Cmd] = &[
    commands::Cmd::NextUnseen,
    commands::Cmd::NewInProject,
    commands::Cmd::CheckLatest,
    commands::Cmd::ExpandAll,
    commands::Cmd::CollapseAll,
    commands::Cmd::CopyMessage,
];

pub(super) fn android_touch_commands(app: &HirdApp) -> Vec<Value> {
    commander::with_ctx(app, None, |ctx| ANDROID_TOUCH_COMMANDS.iter().filter_map(|&cmd| {
        let def = commands::def_of(cmd);
        let reason = match commands::availability(cmd, ctx) {
            Avail::Enabled => None,
            Avail::Disabled(reason) => Some(reason),
            Avail::Hidden => return None,
        };
        let label = if cmd == commands::Cmd::CopyMessage { "Copy last agent message" } else { def.name };
        Some(json!({ "id": def.id, "label": label, "enabled": reason.is_none(), "detail": reason }))
    }).collect())
}

pub(super) fn android_touch_command(app: &mut HirdApp, ctx: &egui::Context, payload: &Value) {
    if app.ui.platform != hird_core::input::Platform::Android || app.ui.settings || app.ui.commander.is_some() {
        return;
    }
    let Some(def) = commands::by_id(string(payload, "id")).filter(|d| ANDROID_TOUCH_COMMANDS.contains(&d.cmd)) else {
        return;
    };
    if selected_thread(app).map(|key| key.address()).as_ref().map(|address| address.as_str()) != payload["threadId"].as_str() {
        return;
    }
    if commander::with_ctx(app, None, |c| commands::availability(def.cmd, c)).enabled() {
        let mut actions = Vec::new();
        commander::run(app, ctx, def.cmd, None, false, &mut actions);
        app.apply(actions);
    }
}

pub(super) fn shortcuts(app: &HirdApp) -> Vec<Value> {
    use hird_core::keys::{ChordKey, MouseButton};
    commands::COMMANDS.iter().filter(|d| {
        (d.scope == commands::Scope::Global || matches!(d.cmd, commands::Cmd::NextTerminal | commands::Cmd::PrevTerminal))
            && !(app.ui.platform == hird_core::input::Platform::Android && d.cmd == commands::Cmd::Commander)
    }).flat_map(|d| {
        app.ui.bindings.chords(d.cmd).into_iter().map(move |chord| {
            let in_text = chord.works_in_text();
            let key = match chord.key {
                ChordKey::Key(key) => key,
                ChordKey::Mouse(MouseButton::Back) => "MouseBack".to_owned(),
                ChordKey::Mouse(MouseButton::Forward) => "MouseForward".to_owned(),
            };
            let repeat = matches!(d.cmd, commands::Cmd::NextThread | commands::Cmd::PrevThread | commands::Cmd::ZoomIn | commands::Cmd::ZoomOut);
            json!({ "id": d.id, "key": key, "ctrl": chord.ctrl, "shift": chord.shift, "alt": chord.alt, "inText": in_text, "inTerminal": app.ui.bindings.works_in_terminal(d.cmd), "repeat": repeat })
        })
    }).collect()
}

pub(super) fn shortcut(app: &mut HirdApp, ctx: &egui::Context, payload: &Value) {
    let Some(def) = commands::by_id(string(payload, "id")) else {
        return;
    };
    if app.ui.platform == hird_core::input::Platform::Android && def.cmd == commands::Cmd::Commander {
        return;
    }
    if payload["terminalFocus"] == true && !app.ui.bindings.works_in_terminal(def.cmd) { return; }
    if def.scope != commands::Scope::Global
        && !(payload["terminalFocus"] == true
            && matches!(def.cmd, commands::Cmd::NextTerminal | commands::Cmd::PrevTerminal)) {
        return;
    }
    if app.ui.commander.is_some() {
        if def.cmd == commands::Cmd::Commander {
            app.ui.commander = None;
        }
        return;
    }
    let item = focused_card(app, payload).map(|(_, item)| item);
    if commander::with_ctx(app, item.as_ref(), |c| commands::availability(def.cmd, c)).enabled() {
        let mut actions = Vec::new();
        commander::run(
            app,
            ctx,
            def.cmd,
            item,
            payload["inText"] == true,
            &mut actions,
        );
        app.apply(actions);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hird_core::demo::threads;
    use hird_protocol::{ItemBody, RequestState};

    #[test]
    fn android_touch_tool_actions_use_the_current_thread_and_keep_commander_keyboard_only() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        app.ui.platform = hird_core::input::Platform::Android;
        let thread = threads::fix();
        app.apply(vec![Action::Open(thread.clone())]);
        let item = app.client.state.transcripts[&thread].items().iter()
            .find(|item| item.id.as_str() == "f5").unwrap();
        let turn = item.turn_id.clone();
        let actions = android_touch_commands(&app);
        assert!(actions.iter().any(|a| a["id"] == "expand-all" && a["enabled"] == true));
        assert!(!actions.iter().any(|a| a["id"] == "commander"));

        let call = |app: &mut HirdApp, id, key: &ThreadKey| {
            android_touch_command(app, &ctx, &json!({ "id": id, "threadId": key.address() }));
        };
        call(&mut app, "collapse-all", &thread);
        call(&mut app, "expand-all", &threads::index());
        assert!(!app.ui.worked.is_open(&thread, &turn));
        call(&mut app, "expand-all", &thread);
        assert!(app.ui.worked.is_open(&thread, &turn));
        call(&mut app, "commander", &thread);
        shortcut(&mut app, &ctx, &json!({ "id": "commander" }));
        assert!(app.ui.commander.is_none());
        assert!(!shortcuts(&app).iter().any(|item| item["id"] == "commander"));

        let unseen = threads::notes();
        app.client.state.view.entry(unseen.clone()).or_default().unseen = true;
        app.ui.search = "no thread matches this query".into();
        call(&mut app, "next-unseen", &thread);
        assert_eq!(selected_thread(&app), Some(&unseen));
    }

    #[test]
    fn native_commander_preserves_input_mode_when_a_filtered_command_reopens() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        command(&mut app, &ctx, "commander.open", &json!({ "keyed": false })).unwrap();
        assert_eq!(command_view(&app)["keyed"], false);
        command(&mut app, &ctx, "commander.close", &Value::Null).unwrap();
        command(&mut app, &ctx, "commander.open", &json!({ "keyed": true })).unwrap();
        assert_eq!(command_view(&app)["keyed"], true);
        command(&mut app, &ctx, "commander.query", &json!({ "text": "Commander" })).unwrap();
        command(&mut app, &ctx, "commander.pick", &json!({
            "id": "commander", "query": "Commander", "keyed": true,
        })).unwrap();
        let view = command_view(&app);
        assert_eq!(view["query"], "");
        assert_eq!(view["keyed"], true);
        assert!(view["step"].is_null());
    }

    #[test]
    fn native_commander_enters_on_the_latest_query_without_a_rendered_row() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        command(&mut app, &ctx, "commander.open", &json!({ "keyed": true })).unwrap();
        command(&mut app, &ctx, "commander.query", &json!({ "text": "Commander" })).unwrap();
        command(&mut app, &ctx, "commander.pick", &json!({
            "id": null, "query": "previous query", "keyed": true,
        })).unwrap();
        assert_eq!(command_view(&app)["query"], "Commander");
        command(&mut app, &ctx, "commander.pick", &json!({
            "id": null, "query": "Commander", "keyed": true,
        })).unwrap();
        let view = command_view(&app);
        assert_eq!(view["query"], "");
        assert_eq!(view["keyed"], true);
    }

    #[test]
    fn native_commander_enter_after_clearing_a_step_query_keeps_its_current_choice() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        app.apply(vec![Action::Theme(crate::theme::ThemeChoice::Dark)]);
        command(&mut app, &ctx, "commander.open", &json!({ "keyed": true })).unwrap();
        command(&mut app, &ctx, "commander.pick", &json!({ "id": "theme", "keyed": true })).unwrap();
        assert_eq!(command_view(&app)["step"], "theme");
        command(&mut app, &ctx, "commander.query", &json!({ "text": "light" })).unwrap();
        command(&mut app, &ctx, "commander.query", &json!({ "text": "" })).unwrap();
        command(&mut app, &ctx, "commander.pick", &json!({ "id": null, "query": "", "keyed": true })).unwrap();
        assert!(app.ui.commander.is_none());
        assert_eq!(app.ui.theme, crate::theme::ThemeChoice::Dark);
    }

    #[test]
    fn native_commander_restores_pointer_cursor_after_back() {
        for keyed in [false, true] {
            let ctx = egui::Context::default();
            let mut app = crate::app::tests::demo_app(&ctx);
            app.apply(vec![Action::Open(threads::orchestrator())]);
            command(&mut app, &ctx, "commander.open", &json!({ "keyed": true })).unwrap();
            command(&mut app, &ctx, "commander.pick", &json!({
                "id": "model", "keyed": keyed, "cursorKeyed": false,
            })).unwrap();
            assert_eq!(command_view(&app)["step"], "model");
            command(&mut app, &ctx, "commander.back", &Value::Null).unwrap();
            let view = command_view(&app);
            assert_eq!(view["cursor"], "model");
            assert_eq!(view["keyed"], false);
        }
    }

    #[test]
    fn commander_keeps_the_focused_approval_scoped_to_its_thread() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let fix = threads::fix();
        let index = threads::index();
        let item_id = ItemId::from("f5");
        app.apply(vec![Action::Open(fix.clone()), Action::Open(index.clone())]);
        let transcript = app.client.state.transcripts.get_mut(&index).unwrap();
        let mut items = transcript.items().to_vec();
        let other = items.iter_mut().find(|item| item.id.as_str() == "i3").unwrap();
        other.id = item_id.clone();
        transcript.replace_all(items, 99);
        app.apply(vec![Action::Open(fix.clone())]);

        let enabled = |app: &HirdApp, id: &str| {
            command_view(app)["view"]["entries"].as_array().unwrap().iter()
                .any(|row| row["kind"] == "item" && row["id"] == id && row["reason"].is_null())
        };
        for payload in [json!({}), json!({ "card": item_id, "threadId": index.address() })] {
            command(&mut app, &ctx, "commander.open", &payload).unwrap();
            assert!(!enabled(&app, "allow-once"));
            assert!(!enabled(&app, "deny"));
            command(&mut app, &ctx, "commander.close", &Value::Null).unwrap();
        }

        let focused = json!({ "card": item_id, "threadId": fix.address() });
        command(&mut app, &ctx, "commander.open", &focused).unwrap();
        assert!(enabled(&app, "allow-once"));
        assert!(enabled(&app, "allow-session"));
        command(&mut app, &ctx, "commander.pick", &json!({ "id": "theme" })).unwrap();
        command(&mut app, &ctx, "commander.back", &Value::Null).unwrap();
        assert!(enabled(&app, "deny"));

        let deny = json!({ "id": "deny" });
        app.client.state.selection = Selection::Thread(index.clone());
        assert!(!enabled(&app, "deny"));
        command(&mut app, &ctx, "commander.pick", &deny).unwrap();
        app.client.state.selection = Selection::Thread(fix.clone());
        command(&mut app, &ctx, "commander.pick", &deny).unwrap();
        for (key, state) in [(fix, RequestState::Submitted), (index, RequestState::Pending)] {
            let item = app.client.state.transcripts.get(&key).unwrap().item(&item_id).unwrap();
            assert!(matches!(&item.body, ItemBody::Request(request) if request.state == state));
        }
    }
}
