//! The window's own title row (D104): the window has no system title bar. The top row of the
//! window is the title bar — like a browser's tab strip: over the sidebar it holds YAAC, back
//! and forward, New and the collapse button; over the thread, the thread's state, title and
//! tag; at the far right, minimize, maximize or restore, and close. Every empty part of the
//! row (and the non-interactive title) drags the window, and a double click maximizes or
//! restores it; the controls in it work as usual. While the window is not maximized, its edges
//! and corners resize it. On Hyprland the compositor owns these window controls.

use egui::{self, Rect, Sense, ViewportCommand, pos2, vec2};

use crate::icons;
use crate::theme::Palette;

/// The title row's height.
pub(crate) const HEIGHT: f32 = 42.0;
const BUTTON_W: f32 = 44.0;
/// Hyprland manages its own window actions and initial layout.
pub(crate) fn compositor_managed() -> bool {
    static MANAGED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *MANAGED.get_or_init(|| {
        cfg!(target_os = "linux")
            && (std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some_and(|s| !s.is_empty())
                || std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|s| s.split(':').any(|desktop| desktop.eq_ignore_ascii_case("Hyprland"))))
    })
}

/// The panes button and any window controls next to it.
pub(crate) fn thread_controls_width() -> f32 {
    if compositor_managed() { BUTTON_W } else { 4.0 * BUTTON_W }
}
/// How far in from the window's edge a drag resizes it.
const GRIP: f32 = 5.0;

/// The row's draggable part. Called before the content, so the content's own widgets in the
/// strip take precedence; [`buttons`] is called after it, so the buttons are on top.
pub(crate) fn drag_area(ui: &mut egui::Ui, full: Rect) {
    if compositor_managed() {
        return;
    }
    let bar = Rect::from_min_size(full.min, vec2(full.width() - thread_controls_width(), HEIGHT));
    let resp = ui.interact(bar, egui::Id::unique("title-drag"), Sense::click_and_drag());
    let maximized = ui.input(|i| i.viewport().maximized.unwrap_or(false));
    if resp.double_clicked() {
        ui.ctx().send_viewport_cmd(ViewportCommand::Maximized(!maximized));
    } else if resp.drag_started_by(egui::PointerButton::Primary) {
        // A press on a control in the row (a button senses clicks, not drags, so egui hands
        // the drag to the row underneath) never moves the window.
        let origin = ui.input(|i| i.pointer.press_origin());
        let on_control = origin.is_some_and(|o| {
            ui.ctx().interactive_rects_last_pass().iter().any(|r| r.contains(o) && r.area() < bar.area() * 0.5)
        });
        if !on_control {
            ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
        }
    }
}

/// The three buttons at the top right, and the resize edges.
pub(crate) fn buttons(ui: &mut egui::Ui, full: Rect, p: &Palette) {
    if compositor_managed() {
        return;
    }
    let ctx = ui.ctx().clone();
    let maximized = ui.input(|i| i.viewport().maximized.unwrap_or(false));
    let mut x = full.right();
    let mut button = |id: &str, tip: &str, close: bool, draw: &dyn Fn(&egui::Painter, egui::Pos2, egui::Color32)| -> bool {
        x -= BUTTON_W;
        let r = Rect::from_min_size(pos2(x, full.top()), vec2(BUTTON_W, HEIGHT));
        let resp = ui.interact(r, egui::Id::unique(("title-button", id)), Sense::click()).on_hover_text(tip);
        let hot = resp.hovered() || resp.has_focus();
        let ink = if close && hot {
            ui.painter().rect_filled(r, 0.0, p.failed);
            egui::Color32::WHITE
        } else {
            if hot {
                ui.painter().rect_filled(r, 0.0, p.faint);
            }
            if hot { p.text } else { p.text2 }
        };
        draw(ui.painter(), r.center(), ink);
        resp.clicked()
    };
    if button("close", "Close", true, &|pa, c, ink| icons::close(pa, c, 16.0, ink)) {
        ctx.send_viewport_cmd(ViewportCommand::Close);
    }
    let tip = if maximized { "Restore" } else { "Maximize" };
    if button("max", tip, false, &|pa, c, ink| icons::maximize(pa, c, 15.0, ink, maximized)) {
        ctx.send_viewport_cmd(ViewportCommand::Maximized(!maximized));
    }
    if button("min", "Minimize", false, &|pa, c, ink| icons::minimize(pa, c, 15.0, ink)) {
        ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
    }
    if !maximized {
        resize_edges(ui, full);
    }
}

/// Without a system frame the window is resized from thin zones along its edges and corners.
fn resize_edges(ui: &mut egui::Ui, full: Rect) {
    use egui::{CursorIcon as C, ResizeDirection as D};
    let (l, r, t, b) = (full.left(), full.right(), full.top(), full.bottom());
    let g = GRIP;
    let zones = [
        (Rect::from_min_max(pos2(l, t), pos2(l + 2.0 * g, t + 2.0 * g)), D::NorthWest, C::ResizeNorthWest),
        (Rect::from_min_max(pos2(r - 2.0 * g, t), pos2(r, t + 2.0 * g)), D::NorthEast, C::ResizeNorthEast),
        (Rect::from_min_max(pos2(l, b - 2.0 * g), pos2(l + 2.0 * g, b)), D::SouthWest, C::ResizeSouthWest),
        (Rect::from_min_max(pos2(r - 2.0 * g, b - 2.0 * g), pos2(r, b)), D::SouthEast, C::ResizeSouthEast),
        (Rect::from_min_max(pos2(l + 2.0 * g, t), pos2(r - 2.0 * g, t + g)), D::North, C::ResizeNorth),
        (Rect::from_min_max(pos2(l + 2.0 * g, b - g), pos2(r - 2.0 * g, b)), D::South, C::ResizeSouth),
        (Rect::from_min_max(pos2(l, t + 2.0 * g), pos2(l + g, b - 2.0 * g)), D::West, C::ResizeWest),
        (Rect::from_min_max(pos2(r - g, t + 2.0 * g), pos2(r, b - 2.0 * g)), D::East, C::ResizeEast),
    ];
    for (i, (zone, dir, cursor)) in zones.into_iter().enumerate() {
        let resp = ui.interact(zone, egui::Id::unique(("window-edge", i)), Sense::drag()).on_hover_cursor(cursor);
        if resp.drag_started_by(egui::PointerButton::Primary) {
            ui.ctx().send_viewport_cmd(ViewportCommand::BeginResize(dir));
        }
    }
}

/// The update item (D136), left of the window buttons: an update icon while a newer release
/// is offered, a mini progress bar while it downloads, "Restart to update" once it is
/// verified. Calm and monochrome, like the window buttons. Nothing while there is no update.
pub(crate) fn update(ui: &mut egui::Ui, full: Rect, p: &Palette, u: &crate::updater::Updater) -> Option<crate::updater::CaptionAction> {
    use crate::updater::CaptionAction;
    let caption = u.caption()?;
    let w = u.title_width();
    let r = Rect::from_min_size(pos2(full.right() - thread_controls_width() - w, full.top()), vec2(w, HEIGHT));
    let clickable = caption.action.is_some();
    let resp = ui.interact(r, egui::Id::unique("title-update"), if clickable { Sense::click() } else { Sense::hover() }).on_hover_text(caption.tooltip);
    let hot = clickable && (resp.hovered() || resp.has_focus());
    if hot {
        ui.painter().rect_filled(r, 0.0, p.faint);
    }
    let ink = if hot { p.text } else { p.text2 };
    let c = r.center();
    match caption.action {
        Some(CaptionAction::Download) => icons::download(ui.painter(), c, 16.0, ink),
        Some(CaptionAction::Install) => icons::refresh(ui.painter(), c, 16.0, ink),
        None => {
            let track = Rect::from_center_size(c, vec2(w - 16.0, 4.0));
            ui.painter().rect_filled(track, 2.0, p.border);
            #[allow(clippy::cast_possible_truncation, reason = "a fraction in 0..=1")]
            let progress = caption.progress as f32;
            let fill = Rect::from_min_size(track.min, vec2(track.width() * progress, track.height()));
            ui.painter().rect_filled(fill, 2.0, p.text2);
        }
    }
    if resp.clicked() { caption.action } else { None }
}

/// Pane menu immediately before the native-style caption controls.
pub(crate) fn panes(ui: &mut egui::Ui, full: Rect, app: &mut crate::app::YaacApp) {
    // Side pane tabs belong to a thread: with none open (a fresh start, Settings) there is
    // nothing to add one to, so the button is not shown.
    if app.client.state.selected_thread().is_none() || app.ui.settings {
        return;
    }
    let rect = Rect::from_min_size(pos2(full.right() - thread_controls_width(), full.top()), vec2(BUTTON_W, HEIGHT));
    let plus = ui.interact(rect, egui::Id::unique("title-panes"), Sense::click()).on_hover_text("Add a side pane tab");
    let hot = plus.hovered() || plus.has_focus();
    if hot {
        ui.painter().rect_filled(rect, 0.0, app.p.faint);
    }
    icons::plus(ui.painter(), rect.center(), 16.0, if hot { app.p.text } else { app.p.text2 });
    crate::widgets::menu_popup(egui::Popup::menu(&plus), &app.p).show(|ui| {
        let key = app.client.state.selected_thread().filter(|_| !app.ui.settings).cloned();
        let reason = app.browsers.reason(&app.client, key.as_ref());
        if let (Some(choice), Some(key)) = (crate::preview_ui::pane_menu(ui, app, key.as_ref()), &key) {
            crate::preview_ui::add_pane_tab(app, key, choice);
        }
        if reason.is_some() && let Some(key) = key.filter(|k| crate::preview_controller::supported(&app.client, k)) {
            ui.add(egui::TextEdit::singleline(&mut app.preview_ui.external_address).hint_text("URL or port"));
            if ui.button("Open in browser").clicked() {
                match app.browsers.external_address(&mut app.client, &key, &app.preview_ui.external_address) {
                    Ok(()) => ui.close(),
                    Err(e) => app.browsers.notice = Some(e),
                }
            }
        }
        if let Some(e) = &app.browsers.notice { ui.label(e); }
    });
}
