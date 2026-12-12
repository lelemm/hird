//! The window's own title row (D104): the window has no system title bar. The top row of the
//! window is the title bar — like a browser's tab strip: over the sidebar it holds HIRD, back
//! and forward, New and the collapse button; over the thread, the thread's state, title and
//! tag; at the far right, minimize, maximize or restore, and close. Every empty part of the
//! row (and the non-interactive title) drags the window, and a double click maximizes or
//! restores it; the controls in it work as usual. While the window is not maximized, its edges
//! and corners resize it. On Hyprland the compositor owns these window controls.

use crate::anchors::PopupSurface as _;
use egui::{self, Rect, Sense, ViewportCommand, pos2, vec2};
use hird_core::design::{Interaction, icon, row, shell, space};
use hird_core::shell_layout::{self, CaptionControl, CaptionLayout};

use crate::theme::Palette;
use crate::ux_side;

/// The title row's height (`shell.titlebar`).
pub(crate) const HEIGHT: f32 = shell::TITLEBAR;
/// A caption button's hit area: an icon action's.
const BUTTON_W: f32 = row::ICON_HIT;
/// Hyprland manages its own window actions and initial layout.
pub(crate) fn compositor_managed() -> bool {
    static MANAGED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *MANAGED.get_or_init(|| {
        cfg!(target_os = "linux")
            && (std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some_and(|s| !s.is_empty())
                || std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|s| s.split(':').any(|desktop| desktop.eq_ignore_ascii_case("Hyprland"))))
    })
}

/// Keep each headless window's caption independent of the desktop running the tests.
#[cfg(test)]
pub(crate) fn set_compositor_managed(ctx: &egui::Context, managed: bool) {
    ctx.data_mut(|data| data.insert_temp(egui::Id::unique("titlebar.compositor_managed"), managed));
}

fn window_is_compositor_managed(_ctx: &egui::Context) -> bool {
    #[cfg(test)]
    if let Some(managed) = _ctx.data(|data| data.get_temp(egui::Id::unique("titlebar.compositor_managed"))) {
        return managed;
    }
    compositor_managed()
}

pub(crate) fn layout(full: Rect, app: &crate::app::HirdApp, update: bool) -> CaptionLayout {
    shell_layout::caption(full.width(), !window_is_compositor_managed(&app.ctx), update,
        app.client.state.selected_thread().is_some() && !app.ui.settings)
}

fn slot_rect(full: Rect, layout: &CaptionLayout, control: CaptionControl) -> Option<Rect> {
    let slot = layout.slots.iter().find(|slot| slot.control == control)?;
    Some(Rect::from_min_size(full.min + vec2(slot.left, slot.top), vec2(BUTTON_W, BUTTON_W)).intersect(full))
}

/// How far in from the window's edge a drag resizes it.
const GRIP: f32 = 5.0;

/// The row's draggable part. Called before the content, so the content's own widgets in the
/// strip take precedence; [`buttons`] is called after it, so the buttons are on top.
pub(crate) fn drag_area(ui: &mut egui::Ui, full: Rect, layout: &CaptionLayout) {
    if window_is_compositor_managed(ui.ctx()) {
        return;
    }
    if !ui.input(|i| i.viewport().maximized.unwrap_or(false)) {
        resize_edges(ui, full);
    }
    let bar = if layout.title_right >= BUTTON_W {
        Rect::from_min_size(full.min, vec2(layout.title_right, HEIGHT))
    } else {
        // The space beneath the slots is still a drag target when they fill the first row.
        Rect::from_min_max(pos2(full.left(), full.top() + (HEIGHT + BUTTON_W) / 2.0), pos2(full.right(), full.top() + HEIGHT))
    };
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

/// The three window buttons at the top right (glyphs of the icon table, 32 hit areas), and
/// the resize edges.
pub(crate) fn buttons(ui: &mut egui::Ui, full: Rect, layout: &CaptionLayout, p: &Palette) {
    crate::anchors::region(ui.ctx(), "titlebar", full.with_max_y((full.top() + layout.height).min(full.bottom())));
    if window_is_compositor_managed(ui.ctx()) {
        return;
    }
    let ctx = ui.ctx().clone();
    let maximized = ui.input(|i| i.viewport().maximized.unwrap_or(false));
    let button = |control: CaptionControl, id: &str, tip: &str, glyph: char| -> bool {
        let Some(r) = slot_rect(full, layout, control) else { return false };
        let resp = ui.interact(r, egui::Id::unique(("title-button", id)), Sense::click()).on_hover_text(tip);
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tip));
        let anchor = format!("titlebar.{id}");
        let st = ux_side::state(&resp, &anchor);
        let painted = ux_side::icon_action(ui.painter(), p, r, st, glyph);
        crate::anchors::record(ui.ctx(), anchor, painted);
        resp.clicked()
    };
    if button(CaptionControl::Close, "close", "Close", icon::CLOSE) {
        ctx.send_viewport_cmd(ViewportCommand::Close);
    }
    let tip = if maximized { "Restore" } else { "Maximize" };
    if button(CaptionControl::Maximize, "maximize", tip, if maximized { icon::RESTORE } else { icon::MAXIMIZE }) {
        ctx.send_viewport_cmd(ViewportCommand::Maximized(!maximized));
    }
    if button(CaptionControl::Minimize, "minimize", "Minimize", icon::MINIMIZE) {
        ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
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
pub(crate) fn update(ui: &mut egui::Ui, full: Rect, layout: &CaptionLayout, p: &Palette, caption: crate::updater::Caption) -> Option<crate::updater::CaptionAction> {
    use crate::updater::CaptionAction;
    let r = slot_rect(full, layout, CaptionControl::Update)?;
    let w = r.width();
    let clickable = caption.action.is_some();
    crate::settings::guard_explicit(ui, "title-update", matches!(caption.action, Some(CaptionAction::Install)));
    let resp = ui.interact(r, egui::Id::unique("title-update"), if clickable { Sense::click() } else { Sense::hover() }).on_hover_text(&caption.tooltip);
    let painted = |glyph| ux_side::icon_action(ui.painter(), p, r, ux_side::state(&resp, "titlebar.update"), glyph);
    resp.widget_info(|| {
        let role = if clickable { egui::Role::Button } else { egui::Role::ProgressIndicator };
        let mut info = egui::WidgetInfo::labeled(role, true, &caption.tooltip);
        info.value = (!clickable).then_some(caption.progress);
        info
    });
    let paint = match caption.action {
        Some(CaptionAction::Download) => painted(icon::DOWNLOAD).into(),
        Some(CaptionAction::Install) => painted(icon::REFRESH).into(),
        None => {
            let track = Rect::from_center_size(r.center(), vec2((w - space::M).max(0.0), space::XS));
            ui.painter().rect_filled(track, 2.0, p.border);
            #[allow(clippy::cast_possible_truncation, reason = "a fraction in 0..=1")]
            let progress = caption.progress as f32;
            let fill = Rect::from_min_size(track.min, vec2(track.width() * progress, track.height()));
            ui.painter().rect_filled(fill, 2.0, p.text2);
            ux_side::passive(crate::ux::Painted { visual: r, hit: r, text: None })
        }
    };
    crate::anchors::record(ui.ctx(), "titlebar.update", paint);
    if resp.clicked() { caption.action } else { None }
}

/// Pane menu immediately before the native-style caption controls.
pub(crate) fn panes(ui: &mut egui::Ui, full: Rect, layout: &CaptionLayout, app: &mut crate::app::HirdApp) {
    let Some(rect) = slot_rect(full, layout, CaptionControl::AddPane) else { return };
    let plus = ui.interact(rect, egui::Id::unique("title-panes"), Sense::click()).on_hover_text("Add a side pane tab");
    plus.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Add a side pane tab"));
    let open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&plus));
    let st = ux_side::or(ux_side::state(&plus, "titlebar.add-pane"), Interaction { open, ..Interaction::default() });
    let painted = ux_side::icon_action(ui.painter(), &app.p, rect, st, icon::ADD);
    crate::anchors::record(ui.ctx(), "titlebar.add-pane", painted);
    // At the window's right edge: the placement rule keeps it 8 inside the window.
    ux_side::placed(crate::widgets::menu_popup(egui::Popup::menu(&plus), &app.p), plus.rect).show_surface("titlebar", |ui| {
        let key = app.client.state.selected_thread().filter(|_| !app.ui.settings).cloned();
        let reason = app.browsers.reason(&app.client, key.as_ref());
        if let (Some(choice), Some(key)) = (crate::preview_ui::pane_menu(ui, app, key.as_ref(), plus.id), &key) {
            crate::preview_ui::add_pane_tab(app, key, choice);
        }
        if reason.is_some() && let Some(key) = key.filter(|k| crate::preview_controller::supported(&app.client, k)) {
            // An address to open outside: its own dialog (`dialogs::open_address`).
            if ui.button("Open in browser…").clicked() {
                app.ui.open_address = Some((key, app.preview_ui.external_address.clone(), None));
                ui.close();
            }
        }
        if let Some(e) = &app.browsers.notice { ui.label(e); }
    });
}
