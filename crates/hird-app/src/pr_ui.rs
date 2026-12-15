//! Pull requests in the window (D119, D120): the link in a row's meta line, its menu and its
//! `+N` list, and the Create PR modal. The link's text and state words come from the shared
//! row projection ([`hird_core::row_view::PrItem`]) and the badge model ([`hird_core::pr`]);
//! this module makes the link work and turns clicks into [`Action`]s.
//!
//! The link is bare: `#33290` in bold caption text, no box (the border policy); its state
//! words after it in the secondary colour (`draft · checks running`, `merged`, `+1`).

use crate::anchors::PopupSurface as _;
use egui::{self, Rect, Sense, Stroke};
use hird_core::ThreadKey;
use hird_core::pr::{BadgeAction, BadgeClick, PrBadge, badge_menu, click, describe};

use crate::app::{Action, Menu, HirdApp};
use crate::theme::Palette;

/// The pull request as a bare link (bold caption, no box: the border policy), drawn by the
/// row's meta line in `rect`; this makes it work. It takes focus; a click (or Enter) opens it
/// in the browser, a right-click (or Shift+F10) opens its menu — Create a new PR, Copy link —
/// and asks for the list again; while the pointer is on it, the branch's other pull requests
/// are listed under it, each clickable.
#[allow(clippy::too_many_arguments, reason = "a row's link needs the row's place")]
pub(crate) fn link(ui: &mut egui::Ui, app: &mut HirdApp, key: &ThreadKey, b: &PrBadge, rect: Rect, more: Option<Rect>, salt: &str, actions: &mut Vec<Action>) {
    let p = app.p;
    let id = egui::Id::unique(("pr-link", salt, key.to_string()));
    let resp = crate::ux::interact(ui, rect, id, Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
    let st = crate::ux_side::state(&resp, &format!("pr.link.{salt}.{key}"));
    if st.hovered && b.enabled {
        ui.painter().hline(rect.x_range(), rect.bottom() - 1.0, Stroke::new(1.0, p.text));
    }
    if st.focused {
        crate::ux::focus_ring(ui.painter(), rect.expand(hird_core::design::space::HAIR * 2.0), p.focus);
    }
    let resp = resp.on_hover_text(b.tooltip());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Link, b.enabled, b.number_text()));
    if !b.others.is_empty() && resp.has_focus() {
        ui.memory_mut(|m| m.set_focus_lock_filter(id, egui::EventFilter { vertical_arrows: true, ..Default::default() }));
    }
    if resp.clicked() && b.enabled {
        match click(b) {
            BadgeClick::Open(url) => actions.push(Action::OpenUrl(url)),
            BadgeClick::Create => actions.push(Action::OpenCreatePr(key.clone())),
            BadgeClick::Nothing => {}
        }
    }
    let shift_f10 = resp.has_focus() && ui.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, egui::Key::F10));
    if resp.secondary_clicked() || shift_f10 {
        crate::ux_side::set_menu_anchor(ui.ctx(), crate::ux_side::opened_at(&resp));
        app.ui.menu = Some(Menu::PrBadge(key.clone()));
        actions.push(Action::PrRefresh(key.clone()));
    }
    if app.ui.menu == Some(Menu::PrBadge(key.clone())) {
        let mut open = true;
        let items = badge_menu(b);
        let entries: Vec<crate::ux_side::Entry> = items
            .iter()
            .map(|item| {
                let id = match item.action {
                    BadgeAction::Create => "pr.create",
                    BadgeAction::CopyLink => "pr.copyLink",
                };
                crate::ux_side::Entry::Item(crate::ux_side::MenuRow { disabled: !item.enabled, reason: item.reason.clone(), ..crate::ux_side::MenuRow::new(item.label).id(id) })
            })
            .chain(std::iter::once(crate::ux_side::Entry::Scope("pr.badge".into())))
            .collect();
        let mut picked = None;
        crate::ux_side::placed(crate::ux_side::popup(egui::Popup::from_response(&resp)), crate::ux_side::menu_anchor(ui.ctx(), rect))
            .kind(egui::PopupKind::Menu)
            .open_bool(&mut open)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClick)
            .show_surface("sidebar", |ui| {
                picked = crate::ux_side::menu_body(ui, &p, id.with("menu"), &entries, 160.0, resp.id).map(|i| items[i].action);
            });
        match picked {
            Some(BadgeAction::Create) => actions.push(Action::OpenCreatePr(key.clone())),
            Some(BadgeAction::CopyLink) => {
                if let Some(pr) = &b.primary {
                    ui.ctx().copy_text(pr.url.clone());
                }
            }
            None => {}
        }
        if !open || picked.is_some() {
            app.ui.menu = None;
        }
    }
    if !b.others.is_empty() && app.ui.menu != Some(Menu::PrBadge(key.clone())) {
        let slot = (key.clone(), salt.to_owned());
        let pointer = ui.ctx().pointer_hover_pos();
        let existing = app.ui.pr_more.as_ref().filter(|(s, _)| *s == slot).map(|(_, r)| *r);
        let over_list = existing.is_some_and(|r| pointer.is_some_and(|pt| r.expand(hird_core::design::space::XS).contains(pt)));
        let force = app.ui.pr_more_force.as_ref() == Some(key);
        let trigger = id.with("others");
        let keyboard_open = id.with("others-open");
        let mut pinned = ui.data(|d| d.get_temp::<bool>(keyboard_open)).unwrap_or(false);
        let from_primary = resp.has_focus() && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown));
        if from_primary {
            pinned = true;
        }
        let mut on_more = false;
        if let Some(more) = more {
            let extra = crate::ux::interact(ui, more, trigger, Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
            extra.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("Other pull requests ({})", b.others.len())));
            crate::ux_side::record_visible(ui, format!("pr.more.{salt}.{key}"), crate::anchors::Anchor { visual: more, hit: Some(more), text: Some(more) });
            if extra.has_focus() {
                crate::ux::focus_ring(ui.painter(), more.expand(hird_core::design::space::HAIR * 2.0), p.focus);
            }
            on_more = extra.hovered();
            if extra.clicked() {
                pinned = !pinned;
            }
        }
        if pinned && ui.input(|i| i.pointer.any_pressed()) && !on_more && !over_list {
            pinned = false;
        }
        let opened = force || pinned || on_more || resp.hovered() || over_list;
        let suppressed = id.with("others-suppressed");
        let dismissed = ui.data(|d| d.get_temp::<bool>(suppressed)).unwrap_or(false);
        if opened && (!dismissed || pinned) {
            let opener = id.with("others-opener");
            if from_primary {
                ui.data_mut(|d| d.insert_temp(opener, id));
            } else if ui.ctx().read_response(trigger).is_some_and(|r| crate::ux::scroll_control(ui, r).clicked()) {
                ui.data_mut(|d| d.insert_temp(opener, trigger));
            }
            let return_to = ui.data(|d| d.get_temp::<egui::Id>(opener)).or(more.map(|_| trigger)).unwrap_or(id);
            let (r, closed) = more_list(ui.ctx(), &p, &b.others, rect, id.with("more"), return_to, actions);
            if closed {
                app.ui.pr_more = None;
                ui.data_mut(|d| { d.insert_temp(suppressed, true); d.remove::<egui::Id>(opener); });
                pinned = false;
            } else {
                app.ui.pr_more = Some((slot, r));
            }
        } else {
            if existing.is_some() {
                app.ui.pr_more = None;
            }
            if !opened {
                ui.data_mut(|d| d.remove::<bool>(suppressed));
            }
        }
        ui.data_mut(|d| d.insert_temp(keyboard_open, pinned));
    }
}

/// The `+N` list: one row per other pull request, `#n · state · checks — title`; clicking
/// opens it. Returns the list's rectangle.
fn more_list(ctx: &egui::Context, p: &Palette, others: &[hird_protocol::PrSummary], link: Rect, id: egui::Id, trigger: egui::Id, actions: &mut Vec<Action>) -> (Rect, bool) {
    use crate::ux_side::{Entry, MenuRow};
    use hird_core::design::{menu, row};
    // A flat menu 280 wide (the model picker's): each title cut with "…", whole in its tooltip.
    let mut entries = vec![Entry::Header("Also from this branch".into())];
    entries.extend(others.iter().map(|pr| {
        let text = format!("{} · {}", describe(pr), pr.title);
        Entry::Item(MenuRow { reason: Some(text.clone()), ..MenuRow::new(text).id(format!("pr.openOther.{}", pr.number)) })
    }));
    entries.push(Entry::Width(menu::WIDTH));
    entries.push(Entry::Scope("pr.others".into()));
    let size = egui::vec2(menu::WIDTH, menu::HEADER + row::ONE * others.len() as f32 + menu::PAD * 2.0);
    let at = crate::ux_side::place(ctx.content_rect(), link, size);
    let area = egui::Area::new(id).order(egui::Order::Foreground).fixed_pos(at).show(ctx, |ui| {
        if let Some(i) = crate::ux_side::menu_body(ui, p, id.with("rows"), &entries, menu::WIDTH, trigger) {
            if let Some(pr) = others.get(i - 1) {
                actions.push(Action::OpenUrl(pr.url.clone()));
                ui.close();
                ui.memory_mut(|m| m.request_focus(trigger));
            }
        }
        ui.should_close()
    });
    crate::anchors::surface(ctx, area.response.layer_id, "pr.others", "sidebar", area.response.rect, crate::anchors::OverlayPolicy::Transient);
    (area.response.rect, area.inner)
}

// ── The Create PR modal (D120) ─────────────────────────────────────────────────────────

/// The Create PR modal (screen 63, D120) on the dialog host (`hird_core::pr::CreatePr::view`).
pub(crate) fn create_dialog(ctx: &egui::Context, app: &mut HirdApp, actions: &mut Vec<Action>) {
    let p = app.p;
    // Every frame: without the modal, the state (and its revision) is left alone.
    if app.client.state.create_pr.is_none() { return; }
    let Some(mut d) = app.client.state.create_pr.take() else { return };
    let view = d.view(&app.client.state);
    let mut keep = true;
    for e in crate::ux_dialog::show(ctx, &p, &view) {
        use crate::ux_dialog::Event;
        match e {
            Event::Choose(_, item) => {
                if let Some(b) = item.strip_prefix("pr.base.") {
                    actions.push(Action::PrBase(b.to_owned()));
                }
            }
            Event::Edit(name, text) => {
                if name == "title" {
                    d.title = text;
                } else {
                    d.body = text;
                }
                d.edited = true;
            }
            Event::Toggle(_) => d.draft = !d.draft,
            Event::Press(..) => actions.push(Action::AskAgentPr),
            Event::Action(a) if a == "create" => {
                if d.create_blocked().is_none() {
                    actions.push(Action::CreatePr);
                }
            }
            Event::Action(_) => keep = d.creating,
            Event::Disclose(_) => {}
        }
    }
    if keep {
        app.client.state.create_pr = Some(d);
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use hird_core::demo::threads;

    fn pass(ctx: &egui::Context, app: &mut HirdApp, keys: &[(egui::Key, egui::Modifiers)]) -> Vec<Action> {
        let mut acts = Vec::new();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 800.0))),
            events: keys.iter().map(|(k, m)| egui::Event::Key { key: *k, physical_key: None, pressed: true, repeat: false, modifiers: *m }).collect(),
            ..Default::default()
        };
        ctx.run_ui(input, |ui| {
            create_dialog(ui.ctx(), app, &mut acts);
            crate::ux_dialog::end_pass(ui.ctx());
        })
        .textures_delta
        .clear();
        acts
    }

    #[test]
    fn alternate_pull_request_opens_by_keyboard_and_escape_returns_to_the_count() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        crate::screenshot::setup(&mut app, "61");
        app.ui.pr_more_force = None;
        let key = threads::billing();
        let badge = hird_core::pr::badge_of(&app.client.state, &key).unwrap();
        let primary_id = egui::Id::unique(("pr-link", "test", key.to_string()));
        let trigger = primary_id.with("others");
        let frame = |app: &mut HirdApp, keypress: Option<egui::Key>, show_count: bool| {
            let events = keypress.into_iter().flat_map(|key| [true, false].map(|pressed| egui::Event::Key {
                key, physical_key: None, pressed, repeat: false, modifiers: egui::Modifiers::NONE,
            })).collect();
            let mut actions = Vec::new();
            ctx.run_ui(egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0))),
                events, ..Default::default()
            }, |ui| {
                crate::ux_side::note_input(ui.ctx());
                let primary = Rect::from_min_size(egui::pos2(100.0, 100.0), egui::vec2(40.0, 16.0));
                let more = Rect::from_min_size(egui::pos2(176.0, 100.0), egui::vec2(20.0, 16.0));
                link(ui, app, &key, &badge, primary, show_count.then_some(more), "test", &mut actions);
            }).textures_delta.clear();
            actions
        };
        frame(&mut app, None::<egui::Key>, true);
        assert!(app.ui.pr_more.is_none());
        ctx.memory_mut(|m| m.request_focus(trigger));
        assert!(frame(&mut app, Some(egui::Key::Enter), true).is_empty());
        assert!(app.ui.pr_more.is_some());
        assert!(frame(&mut app, Some(egui::Key::Escape), true).is_empty());
        assert!(app.ui.pr_more.is_none());
        assert!(ctx.memory(|m| m.has_focus(trigger)));
        frame(&mut app, Some(egui::Key::Enter), true);
        let actions = frame(&mut app, Some(egui::Key::Enter), true);
        assert!(matches!(actions.as_slice(), [Action::OpenUrl(url)] if url == "https://github.com/acme/platform/pull/33301"), "{actions:?}");
        assert!(app.ui.pr_more.is_none());

        // When there is no room for the count, the primary link still exposes the alternatives.
        ctx.memory_mut(|m| m.request_focus(primary_id));
        frame(&mut app, None, false);
        assert!(frame(&mut app, Some(egui::Key::ArrowDown), false).is_empty());
        assert!(app.ui.pr_more.is_some());
        frame(&mut app, Some(egui::Key::Escape), false);
        assert!(app.ui.pr_more.is_none());
        assert!(ctx.memory(|m| m.has_focus(primary_id)));
    }

    #[test]
    fn pull_request_context_menu_refreshes_the_branch_and_copies_the_primary_url() {
        use egui::{Event, Key, Modifiers, OutputCommand, PointerButton};
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        crate::screenshot::setup(&mut app, "60");
        crate::anchors::enable(true);
        let key = threads::billing();
        let badge = hird_core::pr::badge_of(&app.client.state, &key).unwrap();
        let at = egui::pos2(120.0, 100.0);
        let primary = Rect::from_center_size(at, egui::vec2(40.0, 16.0));
        let draw = |app: &mut HirdApp, events| {
            let mut actions = Vec::new();
            let mut output = ctx.run_ui(egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0))),
                events, ..Default::default()
            }, |ui| {
                crate::anchors::clear(ui.ctx());
                crate::ux_side::note_input(ui.ctx());
                link(ui, app, &key, &badge, primary, None, "test", &mut actions);
            });
            output.textures_delta.clear();
            (actions, output.platform_output.commands)
        };
        for _ in 0..2 { assert!(draw(&mut app, vec![]).0.is_empty()); }
        assert!(app.ui.menu.is_none());
        draw(&mut app, vec![Event::PointerMoved(at)]);
        let right = |pressed| Event::PointerButton { pos: at, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE };
        draw(&mut app, vec![right(true)]);
        let (opened, outputs) = draw(&mut app, vec![right(false)]);
        assert!(matches!(opened.as_slice(), [Action::PrRefresh(k)] if k == &key), "{opened:?}");
        assert!(outputs.iter().all(|o| !matches!(o, OutputCommand::CopyText(_))));
        assert_eq!(app.ui.menu, Some(Menu::PrBadge(key.clone())));
        let press = |key| [true, false].into_iter().map(|pressed| Event::Key {
            key, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE,
        }).collect();
        draw(&mut app, press(Key::End));
        let (actions, out) = draw(&mut app, press(Key::Enter));
        assert!(actions.is_empty());
        let copied: Vec<_> = out.into_iter().filter_map(|o| if let OutputCommand::CopyText(s) = o { Some(s) } else { None }).collect();
        assert_eq!(copied, ["https://github.com/acme/platform/pull/33343"]);
        assert!(app.ui.menu.is_none());
    }

    /// Create PR by keyboard: it opens in the title; Enter there creates; the description
    /// takes Enter as a new line; Esc cancels.
    #[test]
    fn create_pr_by_keyboard() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        app.open(&threads::fix(), None);
        app.client.open_create_pr(&threads::fix());
        if let Some(h) = &app.demo {
            h.drain();
        }
        app.pump_demo();
        assert!(app.client.state.create_pr.as_ref().is_some_and(|d| d.create_blocked().is_none()), "ready to create");
        for _ in 0..2 {
            pass(&ctx, &mut app, &[]);
        }
        let at = |part: &str| ctx.memory(|m| m.focused()) == Some(egui::Id::unique(("ux-dialog", "create-pr")).with(part));
        assert!(at("field.title"), "it opens in the title");
        // The description: Enter is a new line there.
        pass(&ctx, &mut app, &[(egui::Key::Tab, egui::Modifiers::NONE)]);
        assert!(at("field.body"));
        let acts = pass(&ctx, &mut app, &[(egui::Key::Enter, egui::Modifiers::NONE)]);
        assert!(acts.is_empty(), "{acts:?}");
        pass(&ctx, &mut app, &[(egui::Key::Tab, egui::Modifiers::SHIFT)]);
        let acts = pass(&ctx, &mut app, &[(egui::Key::Enter, egui::Modifiers::NONE)]);
        assert!(matches!(acts.as_slice(), [Action::CreatePr]), "{acts:?}");
        pass(&ctx, &mut app, &[(egui::Key::Escape, egui::Modifiers::NONE)]);
        assert!(app.client.state.create_pr.is_none(), "Esc cancels");
    }
}
