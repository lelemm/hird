use super::*;
use hird_core::agents;

pub(super) fn bubble_rect(area: Rect, anchor: Option<egui::Vec2>, signing: bool) -> Rect {
    let bounds = area.shrink(26.);
    let anchor = anchor.unwrap_or(vec2(1., 1.));
    let mut center = bounds.min + bounds.size() * anchor;
    if signing {
        center = bounds.right_bottom();
    }
    Rect::from_center_size(center, vec2(40., 40.))
}

pub(super) fn bubble(ui: &mut Ui, app: &mut HirdApp, map: &AttentionMap, area: Rect, hit: Rect) {
    let r = ui.interact(
        hit,
        egui::Id::unique("desktop-bubble"),
        Sense::click_and_drag(),
    );
    let v = &mut app.ui.desktop;
    if r.dragged()
        && let Some(p) = r.interact_pointer_pos()
    {
        let b = area.shrink(26.);
        let at = (b.clamp(p) - b.min) / b.size().max(vec2(1., 1.));
        v.layout.place_bubble(at.x, at.y);
    }
    if r.clicked() {
        v.layout.expanded = true;
        app.client.desktop_release();
    }
    let c = hit.center();
    ui.painter().circle_filled(c, 20., app.p.raised);
    ui.painter()
        .circle_stroke(c, 19.5, egui::Stroke::new(1., app.p.border));
    if let Some(row) = app
        .client
        .desktops
        .thread()
        .and_then(|k| agents::row_for(&app.client.state, map, k, 0))
    {
        crate::agents_ui::harness_icon(
            ui.painter(),
            c,
            24.,
            &row,
            agents::pill_unseen(&app.client.state, &row),
            &app.p,
        );
    } else {
        ux::glyph(
            ui.painter(),
            c,
            20.,
            hird_core::design::icon::COMMENT,
            app.p.text,
        );
    }
    r.on_hover_text("Thread");
}

fn picker(ui: &mut Ui, app: &mut HirdApp, map: &AttentionMap, now: i64) {
    ui.set_width(ui.available_width().clamp(270., 390.));
    ui.add(
        egui::TextEdit::singleline(&mut app.ui.desktop.query)
            .hint_text("Search threads")
            .desired_width(f32::INFINITY),
    );
    let selected = app.client.desktops.thread().cloned();
    let sections = crate::sidebar::sections_for_query(app, map, now, &app.ui.desktop.query);
    let mut picked = None;
    egui::ScrollArea::vertical()
        .max_height(420.)
        .show(ui, |ui| {
            for section in &sections {
                for item in section.rows.iter().chain(&section.settled_rows) {
                    let (rect, resp) = ui
                        .allocate_exact_size(vec2(ui.available_width(), row::TWO), Sense::click());
                    let mut st = ux_side::state(&resp, "desktop.thread");
                    st.selected = selected.as_ref() == Some(&item.key);
                    st.unread = item.display.unseen;
                    let mut row =
                        hird_core::row_view::sidebar_row(&app.client.state, section, item);
                    row.menu = false;
                    ux_side::view_row(ui, &app.p, rect, st, &row, 0);
                    resp.widget_info(|| {
                        egui::WidgetInfo::selected(
                            egui::Role::Button,
                            true,
                            st.selected,
                            &row.title,
                        )
                    });
                    if resp.clicked() {
                        picked = Some(item.key.clone());
                    }
                }
            }
        });
    if let (Some(key), Some(id)) = (picked, app.client.desktops.selected.clone()) {
        app.client.desktops.threads.insert(id, key.clone());
        app.open(&key, None);
        app.ui.desktop.query.clear();
        if selected.is_some() {
            ui.close();
        }
    }
}

pub(super) fn panel(
    ui: &mut Ui,
    app: &mut HirdApp,
    rect: Rect,
    map: &AttentionMap,
    now: i64,
    actions: &mut Vec<Action>,
) -> bool {
    ui.painter().rect_filled(rect, 0., app.p.bg);
    ui.painter().vline(
        rect.left(),
        rect.y_range(),
        egui::Stroke::new(1., app.p.border),
    );
    if !app.ui.desktop.layout.overlay || !app.ui.desktop.layout.full {
        let edge = Rect::from_center_size(rect.left_center(), vec2(8., rect.height()));
        let drag = ui
            .interact(edge, egui::Id::unique("desktop-divider"), Sense::drag())
            .on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
        if drag.dragged()
            && let Some(at) = drag.interact_pointer_pos()
        {
            app.ui.desktop.layout.width = Some((rect.right() - at.x).max(320.));
        }
    }
    let key = app.client.desktops.thread().cloned();
    app.client.set_showing(key.clone().into_iter().collect());
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(rect.shrink(6.))
            .id_salt("desktop-panel"),
        |ui| {
            ui.set_clip_rect(rect);
            ui.horizontal(|ui| {
                let title = key
                    .as_ref()
                    .and_then(|k| app.client.state.summary(k))
                    .map_or("Choose thread", |s| &s.title);
                let button = ui.add_sized(
                    [ui.available_width() - 112., 28.],
                    egui::Button::new(format!("{title} ▾")).truncate(),
                );
                if key.is_some() {
                    egui::Popup::menu(&button)
                        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                        .show(|ui| picker(ui, app, map, now));
                }
                let v = &mut app.ui.desktop;
                if v.layout.full
                    && ui
                        .button(if v.layout.overlay { "Dock" } else { "Undock" })
                        .clicked()
                {
                    v.layout.overlay = !v.layout.overlay;
                    v.layout.expanded = false;
                }
                if ui.button("×").clicked() {
                    if v.layout.full && v.layout.overlay {
                        v.layout.expanded = false;
                    } else {
                        v.layout.panel = false;
                    }
                }
            });
            let Some(key) = key else {
                picker(ui, app, map, now);
                return false;
            };
            app.ui.chat_column = None;
            app.ui.chat_dock = None;
            app.ui.chat_gutter = false;
            app.ui.terminal_top = None;
            let col = ui.available_rect_before_wrap();
            crate::thread::show(ui, app, map, &key, None, col, None, now, actions)
        },
    )
    .inner
}
