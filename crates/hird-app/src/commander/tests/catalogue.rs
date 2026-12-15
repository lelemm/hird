use super::*;
use hird_core::demo::{Scene, threads};
use hird_core::state::ViewPref;

fn play(app: &mut HirdApp, scene: Scene) {
    let hub = app.demo.as_ref().expect("demo hub");
    hub.play(scene);
    hub.drain();
    app.pump_demo();
}

pub(super) fn frame(app: &mut HirdApp, ctx: &egui::Context, mut events: Vec<Event>, actions: &mut Vec<Action>) -> egui::FullOutput {
    let releases: Vec<_> = events.iter().filter_map(|event| match event {
        Event::Key { key, modifiers, pressed: true, .. } => Some(Event::Key {
            key: *key, physical_key: None, pressed: false, repeat: false, modifiers: *modifiers,
        }),
        _ => None,
    }).collect();
    events.extend(releases);
    let screen_rect = Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1280.0, 800.0)));
    let mut out = ctx.run_ui(egui::RawInput { screen_rect, events, ..Default::default() }, |ui| {
        dispatch(app, ui.ctx());
        run_pending(app, ui.ctx(), false, actions);
        show(ui.ctx(), app, actions);
    });
    out.textures_delta.clear();
    out
}

fn enabled_fixture(app: &mut HirdApp, cmd: Cmd) -> ThreadKey {
    let key = match cmd {
        Cmd::PrevMessage | Cmd::NextMessage => {
            play(app, Scene::LongConversation);
            threads::parser()
        }
        Cmd::SendNow | Cmd::Stop => {
            play(app, Scene::QueueWhileRunning);
            threads::billing()
        }
        Cmd::AnswerQuestion => {
            play(app, Scene::RequestStates);
            threads::fix()
        }
        Cmd::ContinueBudget => {
            play(app, Scene::BudgetReached);
            threads::orchestrator()
        }
        Cmd::StartWsl => {
            play(app, Scene::Notices);
            app.host_windows = true;
            threads::orchestrator()
        }
        Cmd::AddWsl => {
            app.host_windows = true;
            threads::orchestrator()
        }
        Cmd::TakeOver | Cmd::CheckLatest => threads::handshake(),
        Cmd::Parent | Cmd::Archive | Cmd::Delete => threads::users(),
        Cmd::PrevThread => threads::fix(),
        Cmd::Dismiss | Cmd::DismissAllTemp => threads::parser(),
        Cmd::Fast => threads::billing(),
        Cmd::CreatePr | Cmd::AllowOnce | Cmd::AllowSession | Cmd::Deny => threads::fix(),
        Cmd::OpenPr | Cmd::CopyPrLink => threads::billing(),
        _ => threads::orchestrator(),
    };
    app.open(&key, None);
    if let Some(hub) = &app.demo {
        hub.drain();
    }
    app.pump_demo();
    match cmd {
        Cmd::PrevMessage | Cmd::NextMessage => {
            let markers = app.client.state.transcripts[&key].items().iter()
                .filter(|item| matches!(item.body, hird_protocol::ItemBody::UserMessage(_) | hird_protocol::ItemBody::MeshReceived(_)))
                .take(2).enumerate().map(|(i, item)| (item.id.clone(), i as f32 * 100.0)).collect();
            app.ui.timeline.last = Some((key.clone(), markers, 50.0));
        }
        Cmd::AnswerQuestion => {
            // Opening the thread can focus the pending question automatically.
            app.ui.focus_card = None;
            app.ui.scroll_to = None;
        }
        Cmd::NextUnseen | Cmd::MarkAllRead => {
            app.client.state.view.insert(threads::notes(), ViewPref { unseen: true, ..Default::default() });
        }
        Cmd::Back | Cmd::Forward | Cmd::History => {
            app.ui.history.visit(Place::Thread(threads::users()), None);
            app.ui.history.visit(Place::Thread(key.clone()), None);
            if cmd == Cmd::Forward {
                app.ui.history.jump(-1, &|_| true);
            }
        }
        Cmd::MoveSelected | Cmd::ArchiveSelected | Cmd::MuteSelected | Cmd::ClearSelection => {
            app.ui.list_order = vec![key.clone()];
            app.ui.list_sel.select_all(&app.ui.list_order);
        }
        Cmd::OpenPr | Cmd::CopyPrLink | Cmd::CreatePr => {
            app.client.forge_visible(std::slice::from_ref(&key), app.now());
            app.demo.as_ref().unwrap().drain();
            app.pump_demo();
        }
        Cmd::Pin => {
            app.client.state.view.entry(key.clone()).or_default().pinned = false;
        }
        Cmd::NewLine => app.client.state.drafts.entry(key.clone()).or_default().text.clear(),
        Cmd::ZoomReset => app.ui.font_size += ZOOM_STEP,
        Cmd::CollapseAll => {
            let t = &app.client.state.transcripts[&key];
            app.ui.worked.open_all(&key, t);
        }
        Cmd::HideToTray => app.shell.external_tray = true,
        Cmd::CycleFullscreenTabs => {
            app.browsers.insert(&key);
            app.browsers.set_full_screen(&key, true);
            app.browsers.select_chat(&key);
        }
        Cmd::NewTerminal | Cmd::NewTerminalWithShell | Cmd::ToggleTerminalPanel | Cmd::NextTerminal
        | Cmd::PrevTerminal | Cmd::MaximiseTerminalPanel => {
            let t = app.client.state.targets.iter_mut().find(|t| t.entry.id == key.target).unwrap();
            t.entry.state.daemon = Some(serde_json::from_value(serde_json::json!({
                "terminal": true, "build": "test", "older": false, "schemaHashMatches": true
            })).unwrap());
            if matches!(cmd, Cmd::NextTerminal | Cmd::PrevTerminal | Cmd::MaximiseTerminalPanel) {
                for _ in 0..2 {
                    app.browsers.terms.panel_new(&app.client, &key, None).unwrap();
                }
                let first = app.browsers.terms.panel(&key).unwrap().tabs[0];
                app.browsers.terms.panel_select(&key, first);
            }
        }
        Cmd::BrowserOnMachine => {
            // The demo target lists a paired Edge profile once its daemon says it can.
            let t = app.client.state.targets.iter_mut().find(|t| t.entry.id == key.target).unwrap();
            let mut d = t.entry.state.daemon.clone().unwrap_or_else(|| serde_json::from_value(serde_json::json!({
                "build": "test", "older": false, "schemaHashMatches": true })).unwrap());
            d.target_browser = true;
            t.entry.state.daemon = Some(d);
        }
        Cmd::Paste => {
            #[cfg(feature = "desktop")]
            { app.files.test_clipboard_image = Some((1, 1, vec![200, 60, 50, 255])); }
        }
        _ => {}
    }
    app.ui.scroll_end = false;
    key
}

fn has_effect(app: &HirdApp, cmd: Cmd, key: &ThreadKey, actions: &[Action], out: &egui::FullOutput) -> bool {
    let step = app.ui.commander.as_ref().and_then(|p| p.step);
    if let Some(expected) = cmds::def_of(cmd).step {
        return step == Some((cmd, expected));
    }
    let copied = || out.platform_output.commands.iter().find_map(|c| match c {
        egui::OutputCommand::CopyText(value) => Some(value.as_str()),
        _ => None,
    });
    let item = app.client.state.transcripts.get(key).and_then(|t| t.items().first());
    match cmd {
        Cmd::Commander => app.ui.commander.as_ref().is_some_and(|p| p.query.is_empty()),
        Cmd::SearchThreads => app.ui.focus_search,
        Cmd::GoToSchedules => app.ui.sidebar_tab == hird_core::schedules::SidebarTab::Schedules,
        Cmd::GoToDesktops => app.ui.sidebar_tab == hird_core::schedules::SidebarTab::Desktops,
        Cmd::NeedsNext => matches!(actions, [Action::NeedsNext, Action::TypeHere]),
        Cmd::JumpToBottom => app.ui.scroll_end,
        Cmd::PrevMessage | Cmd::NextMessage => {
            let (_, marks, _) = app.ui.timeline.last.as_ref().unwrap();
            app.ui.timeline.go_to.as_ref() == Some(&marks[usize::from(cmd == Cmd::NextMessage)].0)
        }
        Cmd::NextUnseen => matches!(actions, [Action::Open(k), Action::TypeHere] if k == &threads::notes()),
        Cmd::NextThread | Cmd::PrevThread => {
            let expected = cmds::step_in_list(&sidebar_order(app), Some(key), if cmd == Cmd::NextThread { 1 } else { -1 });
            matches!(actions, [Action::Open(k), Action::TypeHere] if Some(k) == expected.as_ref())
        }
        Cmd::Back => matches!(actions, [Action::Nav(-1), Action::TypeHere]),
        Cmd::Forward => matches!(actions, [Action::Nav(1), Action::TypeHere]),
        Cmd::Parent => matches!(actions, [Action::Open(k), Action::TypeHere] if k == &threads::orchestrator()),
        Cmd::Settings => matches!(actions, [Action::Settings(true)]),
        Cmd::NewThread => matches!(actions, [Action::NewThread]),
        Cmd::NewInProject => matches!(actions, [Action::NewInProject(k)] if k == key),
        Cmd::Rename => app.ui.rename.as_ref().is_some_and(|(k, _)| k == key),
        Cmd::CopyId => copied() == Some(hird_core::thread_menu::copy_id(&app.client.state, key).as_str()),
        Cmd::Pin => matches!(actions, [Action::SetPinned(k, true)] if k == key),
        Cmd::Archive => matches!(actions, [Action::OpenArchive(k)] if k == key),
        Cmd::Delete => matches!(actions, [Action::OpenDelete(k)] if k == key),
        Cmd::Dismiss => matches!(actions, [Action::Dismiss(k, true)] if k == key),
        Cmd::DismissAllTemp => actions.iter().any(|a| matches!(a, Action::Dismiss(k, true) if k == key)),
        Cmd::Fork => matches!(actions, [Action::OpenFork(k)] if k == key),
        Cmd::TakeOver => matches!(actions, [Action::TakeOver(k)] if k == key),
        Cmd::MoveSelected => matches!(actions, [Action::OpenMove(keys, None)] if keys == std::slice::from_ref(key)),
        Cmd::CheckLatest => matches!(actions, [Action::CheckLatest(k)] if k == key),
        Cmd::ContinueBudget => matches!(actions, [Action::ContinueBudget(k)] if k == &key.address()),
        Cmd::ArchiveSelected => matches!(actions, [Action::OpenBulkArchive(keys)] if keys == std::slice::from_ref(key)),
        Cmd::MuteSelected => matches!(actions, [Action::OpenBulkMute(keys)] if keys == std::slice::from_ref(key)),
        Cmd::MarkAllRead => matches!(actions, [Action::MarkRead(keys)] if keys == &[threads::notes()]),
        Cmd::ClearSelection => matches!(actions, [Action::ClearSelection]),
        Cmd::FocusComposer => app.ui.focus_composer,
        Cmd::Send => matches!(actions, [Action::Send(k)] if k == key),
        Cmd::SendNow => matches!(actions, [Action::SendNow(k)] if k == key),
        Cmd::NewLine => app.client.state.drafts[key].text == "\n",
        Cmd::Stop => matches!(actions, [Action::Stop(k)] if k == key),
        Cmd::Attach => matches!(actions, [Action::AttachPick(hird_core::attachments::DraftRef::Thread(k))] if k == key),
        Cmd::Paste => app.ui.focus_composer && app.client.state.drafts.get(key).is_some_and(|d| d.attachments.len() == 1),
        Cmd::Fast => matches!(actions, [Action::SetFast(k, _)] if k == key),
        Cmd::AllowOnce | Cmd::AllowSession | Cmd::Deny => {
            let decision = match cmd {
                Cmd::AllowOnce => "allow",
                Cmd::AllowSession => "allow-thread",
                _ => "deny",
            };
            matches!(actions, [Action::Respond { response: hird_protocol::RequestResponse::Approval(answer), .. }] if answer.decision.as_str() == decision)
        }
        Cmd::AnswerQuestion => {
            let question = ItemId::new("q1");
            app.ui.focus_card.as_ref() == Some(&question) && app.ui.scroll_to.as_ref() == Some(&question)
        }
        Cmd::OpenPr => matches!(actions, [Action::OpenUrl(url)] if !url.is_empty()),
        Cmd::CreatePr => matches!(actions, [Action::OpenCreatePr(k)] if k == key),
        Cmd::CopyPrLink => copied().is_some_and(|url| url.starts_with("https://")),
        Cmd::ToggleSidebar => app.ui.sidebar.collapsed,
        Cmd::CycleFullscreenTabs => !app.browsers.chat_visible(key),
        Cmd::Dock => matches!(actions, [Action::Panel(hird_core::agents::PanelInput::Dock)]),
        Cmd::UnseenFirst => !app.ui.ordering.unseen_first,
        Cmd::NeedsFirst => !app.ui.ordering.needs_first,
        Cmd::RunningOnly => app.ui.ordering.running_only,
        Cmd::PinnedVisible => app.ui.ordering.pinned_visible,
        Cmd::ShowDismissed => app.ui.grouping.show_dismissed,
        Cmd::ShowArchived => app.ui.archived_open,
        Cmd::ZoomIn => app.ui.font_size == size::UI + ZOOM_STEP,
        Cmd::ZoomOut => app.ui.font_size == size::UI - ZOOM_STEP,
        Cmd::ZoomReset => app.ui.font_size == size::UI,
        Cmd::ExpandAll => item.is_some_and(|i| app.ui.worked.is_open(key, &i.turn_id)),
        Cmd::CollapseAll => item.is_some_and(|i| !app.ui.worked.is_open(key, &i.turn_id)),
        Cmd::CopySelection => out.viewport_output.values().any(|v| v.commands.contains(&egui::ViewportCommand::RequestCopy)),
        Cmd::CopyMessage => copied() == cmds::last_agent_message(&app.client.state, key).as_deref(),
        Cmd::AddSsh => app.ui.set.ssh.is_some() && matches!(actions, [Action::SettingsPage(hird_core::settings::Page::Targets)]),
        Cmd::AddWsl => matches!(actions, [Action::SettingsPage(hird_core::settings::Page::Targets)]),
        Cmd::ToggleTerminalPanel | Cmd::NewTerminal => app.browsers.terms.panel(key).is_some_and(|p| p.open && p.tabs.len() == 1),
        Cmd::NextTerminal | Cmd::PrevTerminal => app.browsers.terms.panel(key).is_some_and(|p| p.active == p.tabs[1]),
        Cmd::MaximiseTerminalPanel => app.browsers.terms.panel(key).is_some_and(|p| p.maximised),
        Cmd::HideToTray => app.shell.hidden && out.viewport_output.values().any(|v| v.commands.contains(&egui::ViewportCommand::Visible(false))),
        Cmd::Quit => app.ui.quit_confirm,
        Cmd::Renderer => matches!(actions, [Action::SettingsPage(hird_core::settings::Page::Window)]),
        _ => panic!("missing observable effect for {cmd:?}"),
    }
}

#[test]
#[cfg(feature = "desktop")]
fn commander_catalogue_activates_every_enabled_command_by_keyboard_and_pointer() {
    let mut failures = Vec::new();
    for def in cmds::COMMANDS {
        for pointer in [false, true] {
            let result = std::panic::catch_unwind(|| {
                let ctx = egui::Context::default();
                let mut app = crate::app::tests::demo_app(&ctx);
                let key = enabled_fixture(&mut app, def.cmd);
                if def.cmd == Cmd::BrowserOnMachine {
                    assert!(!app.client.state.target_browser.lists.contains_key(&key.target));
                    app.ui.commander = Some(CommanderUi::at(None, None));
                    frame(&mut app, &ctx, vec![], &mut Vec::new());
                    app.demo.as_ref().unwrap().drain();
                    app.pump_demo();
                }
                let mut palette = CommanderUi::at(None, None);
                if matches!(def.cmd, Cmd::AllowOnce | Cmd::AllowSession | Cmd::Deny) {
                    palette.card = Some((key.clone(), "f5".into()));
                }
                let avail = with_ctx(&app, palette.card(&app), |c| cmds::availability(def.cmd, c));
                assert!(avail.enabled(), "{:?} fixture: {avail:?}", def.cmd);
                palette.query = with_ctx(&app, palette.card(&app), |c| cmds::title(def.cmd, c));
                palette.cursor_at = Some(def.cmd);
                let view = view::view(None, &rows(&app, &palette), &app.ui.bindings, true);
                let entries = menu_entries(&view);
                let i = (0..entries.len()).find(|i| ux_side::chosen_id(&entries, *i) == Some(def.id)).unwrap();
                app.ui.commander = Some(palette);
                let mut actions = Vec::new();
                let mut before = frame(&mut app, &ctx, vec![], &mut actions);
                for _ in 0..2 {
                    before = frame(&mut app, &ctx, vec![], &mut actions);
                }
                let activation = if pointer {
                    let id = egui::Id::unique("commander").with(i);
                    let pos = ctx.read_response(id).expect("result hit area").interact_rect.center();
                    before = frame(&mut app, &ctx, vec![
                        Event::PointerMoved(pos),
                        Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE },
                    ], &mut actions);
                    Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE }
                } else {
                    Event::Key { key: Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }
                };
                if def.cmd == Cmd::Paste {
                    app.upkeep(&ctx);
                }
                assert!(!has_effect(&app, def.cmd, &key, &actions, &before),
                    "{:?} effect already present before activation (pointer={pointer})", def.cmd);
                let after = frame(&mut app, &ctx, vec![activation], &mut actions);
                if def.cmd == Cmd::Paste {
                    app.upkeep(&ctx);
                }
                assert!(has_effect(&app, def.cmd, &key, &actions, &after),
                    "{:?} had no expected effect after activation (pointer={pointer}); actions: {actions:?}", def.cmd);
            });
            if result.is_err() {
                failures.push((def.cmd, pointer));
            }
        }
    }
    assert!(failures.is_empty(), "failed activations (command, pointer): {failures:?}");
}

#[test]
fn go_to_schedules_opens_the_drawer_when_a_narrow_window_forces_the_strip() {
    let ctx = egui::Context::default();
    let mut app = crate::app::tests::demo_app(&ctx);
    // Wide enough sidebar state says "expanded", but the window forces the strip.
    app.ui.sidebar.collapsed = false;
    app.ui.layout_size = Some(vec2(hird_core::design::shell::SIDEBAR_INLINE_FROM - 1.0, 600.0));
    let mut actions = Vec::new();
    run(&mut app, &ctx, Cmd::GoToSchedules, None, false, &mut actions);
    assert_eq!(app.ui.sidebar_tab, hird_core::schedules::SidebarTab::Schedules);
    assert!(app.ui.sidebar_drawer.is_some(), "the drawer shows the Schedules tab");
    // A wide window shows the inline sidebar and opens no drawer.
    let mut app = crate::app::tests::demo_app(&ctx);
    app.ui.sidebar.collapsed = true;
    app.ui.layout_size = Some(vec2(hird_core::design::shell::SIDEBAR_INLINE_FROM + 200.0, 800.0));
    run(&mut app, &ctx, Cmd::GoToSchedules, None, false, &mut actions);
    assert!(!app.ui.sidebar.collapsed);
    assert!(app.ui.sidebar_drawer.is_none());
}
