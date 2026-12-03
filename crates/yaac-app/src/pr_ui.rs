//! Pull requests in the window (D119, D120): the link in a row's meta line, its menu and its
//! `+N` list, and the Create PR modal. The link's text and state words come from the shared
//! row projection ([`yaac_core::row_view::PrItem`]) and the badge model ([`yaac_core::pr`]);
//! this module makes the link work and turns clicks into [`Action`]s.
//!
//! The link is bare: `#33290` in bold caption text, no box (the border policy); its state
//! words after it in the secondary colour (`draft · checks running`, `merged`, `+1`).

use egui::{self, Rect, Sense, Stroke};
use yaac_core::ThreadKey;
use yaac_core::pr::{BadgeAction, BadgeClick, PrBadge, badge_menu, click, describe};

use crate::app::{Action, Menu, YaacApp};
use crate::theme::Palette;

/// The pull request as a bare link (bold caption, no box: the border policy), drawn by the
/// row's meta line in `rect`; this makes it work. It takes focus; a click (or Enter) opens it
/// in the browser, a right-click (or Shift+F10) opens its menu — Create a new PR, Copy link —
/// and asks for the list again; while the pointer is on it, the branch's other pull requests
/// are listed under it, each clickable.
#[allow(clippy::too_many_arguments, reason = "a row's link needs the row's place")]
pub(crate) fn link(ui: &mut egui::Ui, app: &mut YaacApp, key: &ThreadKey, b: &PrBadge, rect: Rect, salt: &str, actions: &mut Vec<Action>) {
    let p = app.p;
    let id = egui::Id::unique(("pr-link", salt, key.to_string()));
    let resp = ui.interact(rect, id, Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
    let st = crate::ux_side::state(&resp, &format!("pr.link.{salt}.{key}"));
    if st.hovered && b.enabled {
        ui.painter().hline(rect.x_range(), rect.bottom() - 1.0, Stroke::new(1.0, p.text));
    }
    if st.focused {
        crate::ux::focus_ring(ui.painter(), rect.expand(yaac_core::design::space::HAIR * 2.0), p.focus);
    }
    let resp = resp.on_hover_text(b.tooltip());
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
            .show(|ui| {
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
    // The others from this branch while the pointer is on the link or on their list.
    if !b.others.is_empty() {
        let slot = (key.clone(), salt.to_owned());
        let pointer = ui.ctx().pointer_hover_pos();
        let over_list = app.ui.pr_more.as_ref().is_some_and(|(s, r)| *s == slot && pointer.is_some_and(|pt| r.expand(4.0).contains(pt)));
        let forced = app.ui.pr_more_force.as_ref() == Some(key);
        if resp.hovered() || over_list || forced {
            let r = more_list(ui.ctx(), &p, &b.others, rect, &salt_id(key, salt), actions);
            app.ui.pr_more = Some((slot, r));
        } else if app.ui.pr_more.as_ref().is_some_and(|(s, _)| *s == slot) {
            app.ui.pr_more = None;
        }
    }
}

fn salt_id(key: &ThreadKey, salt: &str) -> String {
    format!("{salt}:{key}")
}

/// The `+N` list: one row per other pull request, `#n · state · checks — title`; clicking
/// opens it. Returns the list's rectangle.
fn more_list(ctx: &egui::Context, p: &Palette, others: &[yaac_protocol::PrSummary], link: Rect, id: &str, actions: &mut Vec<Action>) -> Rect {
    use crate::ux_side::{Entry, MenuRow};
    use yaac_core::design::{menu, row};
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
    let area = egui::Area::new(egui::Id::unique(("pr-more", id))).order(egui::Order::Foreground).fixed_pos(at).show(ctx, |ui| {
        if let Some(i) = crate::ux_side::menu_body(ui, p, egui::Id::unique(("pr-more-rows", id)), &entries, menu::WIDTH, egui::Id::unique(("pr-link-more", id))) {
            if let Some(pr) = others.get(i - 1) {
                actions.push(Action::OpenUrl(pr.url.clone()));
            }
        }
    });
    area.response.rect
}

// ── The Create PR modal (D120) ─────────────────────────────────────────────────────────

/// The Create PR modal (screen 63, D120) on the dialog host (`yaac_core::pr::CreatePr::view`).
pub(crate) fn create_dialog(ctx: &egui::Context, app: &mut YaacApp, actions: &mut Vec<Action>) {
    let p = app.p;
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
    use yaac_core::demo::threads;

    fn pass(ctx: &egui::Context, app: &mut YaacApp, keys: &[(egui::Key, egui::Modifiers)]) -> Vec<Action> {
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
