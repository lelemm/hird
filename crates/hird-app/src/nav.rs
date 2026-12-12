//! Back and forward beside the `HIRD` title (decisions D87, D88): two small icon buttons that
//! work like a browser's. A click goes one step; holding a button (about 400 ms) or
//! right-clicking it lists the places in that direction, nearest first, to jump several at
//! once. A button with nowhere to go is drawn in the unavailable colour, does nothing, and has
//! no list.

use egui::{self, Sense};
use hird_core::design::icon;
use hird_core::history::{Entry, Place};

use crate::app::{Action, HirdApp};
use crate::theme::Palette;

/// The list's width.
const MENU_W: f32 = 260.0;

/// Hold this long to open the list.
const HOLD: f64 = 0.4;

/// One of the two buttons in `rect` (an icon action: the shaft arrow of the icon table).
pub(crate) fn button(ui: &mut egui::Ui, app: &mut HirdApp, rect: egui::Rect, forward: bool, actions: &mut Vec<Action>) {
    let p = app.p;
    let exists = |pl: &Place| app.place_exists(pl);
    let enabled = if forward { app.ui.history.can_forward(&exists) } else { app.ui.history.can_back(&exists) };
    let name = if forward { "forward" } else { "back" };
    let resp = ui.interact(rect, egui::Id::unique(("nav", name)), if enabled { Sense::click() } else { Sense::hover() });
    let tip = if forward { crate::commander::tip(app, "Forward", hird_core::commands::Cmd::Forward) } else { crate::commander::tip(app, "Back", hird_core::commands::Cmd::Back) } + " · hold for the list";
    let resp = if enabled { resp.on_hover_text(tip) } else { resp };
    let anchor = format!("sidebar.bar.{name}");
    let mut st = crate::ux_side::state(&resp, &anchor);
    st.disabled = !enabled;
    st.open = app.ui.nav_menu == Some(forward);
    let painted = crate::ux_side::icon_action(ui.painter(), &p, rect, st, if forward { icon::FORWARD } else { icon::BACK });
    crate::anchors::record(ui.ctx(), anchor, painted);
    if !enabled {
        return;
    }
    // Hold to open the list.
    if resp.is_pointer_button_down_on() {
        let now = ui.input(|i| i.time);
        let held = ui.input(|i| i.pointer.press_start_time()).map_or(0.0, |s| now - s);
        if held >= HOLD {
            if app.ui.nav_menu != Some(forward) {
                app.ui.nav_menu = Some(forward);
                app.ui.nav_sel = 0;
                app.ui.nav_held = true;
            }
        } else {
            // One wake-up when the hold would open the list; not a running loop.
            ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(HOLD - held));
        }
    }
    let shift_f10 = resp.has_focus() && ui.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, egui::Key::F10));
    if resp.secondary_clicked() || shift_f10 {
        app.ui.nav_menu = Some(forward);
        app.ui.nav_sel = 0;
    }
    if resp.clicked() {
        if app.ui.nav_held {
            app.ui.nav_held = false;
        } else {
            actions.push(Action::Nav(if forward { 1 } else { -1 }));
        }
    }
    if app.ui.nav_menu == Some(forward) {
        menu(ui, app, rect, forward, actions);
    }
}

/// How an entry reads in the list: a thread's title with its machine; Settings and drafts by
/// name.
pub(crate) fn label(app: &HirdApp, e: &Entry) -> (String, Option<String>) {
    match &e.place {
        Place::Thread(k) => {
            let st = &app.client.state;
            let title = st.summary(k).map_or_else(|| k.thread.to_string(), |s| s.title.clone());
            let machine = st.target(&k.target).map_or_else(|| k.target.to_string(), |t| t.entry.name.to_string());
            (title, Some(machine))
        }
        Place::Settings(page) => (format!("Settings · {}", page.label()), None),
        Place::Draft(id) => (app.client.state.new_threads.iter().find(|d| d.id == *id)
            .and_then(hird_core::schedules::draft_title).unwrap_or_else(|| "New thread".to_owned()), None),
    }
}

/// The list under a button: nearest first, at most ten; arrows and Enter choose, Escape or a
/// click elsewhere closes. A flat menu: the popup surface, two-line rows (title, machine), the
/// keyboard's place in the hover fill.
fn menu(ui: &mut egui::Ui, app: &mut HirdApp, button: egui::Rect, forward: bool, actions: &mut Vec<Action>) {
    let p: Palette = app.p;
    let exists = |pl: &Place| app.place_exists(pl);
    let rows: Vec<(isize, String, Option<String>)> =
        app.ui.history.menu(forward, &exists).into_iter().map(|(n, e)| {
            let (t, m) = label(app, e);
            (n, t, m)
        }).collect();
    // Empty, or a dialog opened over it (a dialog owns the keyboard): it closes.
    if rows.is_empty() || crate::ux_dialog::any_open(ui.ctx()) {
        app.ui.nav_menu = None;
        return;
    }
    let ctx = ui.ctx().clone();
    // The menus' keyboard (ruling D7): Up and Down wrap, Home and End, Enter or Space opens
    // the place under the cursor, Esc closes and gives the button the focus back.
    let (down, up, home, end, enter, esc) = ctx.input_mut(|i| {
        let n = egui::Modifiers::NONE;
        (
            i.consume_key(n, egui::Key::ArrowDown),
            i.consume_key(n, egui::Key::ArrowUp),
            i.consume_key(n, egui::Key::Home),
            i.consume_key(n, egui::Key::End),
            i.consume_key(n, egui::Key::Enter) | i.consume_key(n, egui::Key::Space),
            i.consume_key(n, egui::Key::Escape),
        )
    });
    let last = rows.len() - 1;
    let at = app.ui.nav_sel.min(last);
    if down {
        app.ui.nav_sel = if at == last { 0 } else { at + 1 };
    }
    if up {
        app.ui.nav_sel = if at == 0 { last } else { at - 1 };
    }
    if home {
        app.ui.nav_sel = 0;
    }
    if end {
        app.ui.nav_sel = last;
    }
    if esc {
        app.ui.nav_menu = None;
        ctx.memory_mut(|m| m.request_focus(egui::Id::unique(("nav", if forward { "forward" } else { "back" }))));
        return;
    }
    if enter {
        actions.push(Action::Nav(rows[app.ui.nav_sel.min(last)].0));
        app.ui.nav_menu = None;
        return;
    }
    let entries: Vec<crate::ux_side::Entry> = rows
        .iter()
        .enumerate()
        .map(|(i, (_, title, machine))| crate::ux_side::Entry::Item(crate::ux_side::MenuRow { detail: machine.clone(), cursor: i == app.ui.nav_sel, ..crate::ux_side::MenuRow::new(title.clone()).id(format!("history.{i}")) }))
        .collect();
    let size = crate::ux_side::menu_size(ui, &entries, MENU_W);
    let area = egui::Area::new(egui::Id::unique(("nav-menu", forward)))
        .order(egui::Order::Foreground)
        .fixed_pos(crate::ux_side::place(ctx.content_rect(), button, size))
        .show(&ctx, |ui| {
            if let Some(i) = crate::ux_side::menu_body(ui, &p, egui::Id::unique(("nav-menu-rows", forward)), &entries, MENU_W, egui::Id::unique(("nav", if forward { "forward" } else { "back" }))) {
                actions.push(Action::Nav(rows[i].0));
            }
        });
    crate::anchors::surface(&ctx, area.response.layer_id, if forward { "navigation.forward" } else { "navigation.back" },
        "titlebar", area.response.rect, crate::anchors::OverlayPolicy::Transient);
    let pressed_outside = ctx.input(|i| i.pointer.any_pressed())
        && ctx.pointer_interact_pos().is_some_and(|pos| !area.response.rect.contains(pos) && !button.contains(pos));
    if pressed_outside || actions.iter().any(|a| matches!(a, Action::Nav(_))) {
        app.ui.nav_menu = None;
    }
}
