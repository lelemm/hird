//! The collapsed sidebar: a 48 strip (D94, D103, the UX refresh). The same icon table and row
//! metrics as the full sidebar: every control a 32 hit square inset 8 from the panel's edges.
//! Top to bottom: the mark (in the title-bar row), expand, New, back, forward; then the list —
//! each section's name written vertically (reading bottom to top; the pin glyph for *Pinned*),
//! which toggles the section in place and whose menu offers New thread for its checkout; one
//! provider glyph per thread with its state on the glyph's corner and the unread dot — and at
//! the foot the needs-you count, one bar per provider with the hub mark (one Usage and hub
//! button, the footer's popover), and Settings. The wheel scrolls the list. Hovering a thread
//! shows a card with everything its full row shows, with the agents card's no-flicker rule
//! (`hird_core::hover`).

use egui::{self, Rect, Sense, pos2, vec2};
use hird_core::attention::{AttentionMap, Mark};
use hird_core::commands::Cmd;
use hird_core::design::{Interaction, icon, row, space, text};
use hird_core::hover::Region;
use hird_core::sidebar::{Section, SectionKind};

use crate::app::{Action, Menu, HirdApp};
use crate::ux;
use crate::ux_side;

/// A cell: an icon action's hit square.
const CELL: f32 = row::ICON_HIT;
const CARD_W: f32 = 300.0;
/// One provider's usage at the foot: its glyph over its bar.
const USAGE_H: f32 = hird_core::design::usage::RAIL_ACCOUNT;

pub(crate) fn mark(ui: &egui::Ui, side: Rect) {
    let id = egui::Id::unique("sidebar.hird-monogram");
    let texture = ui.ctx().data(|data| data.get_temp::<egui::TextureHandle>(id)).unwrap_or_else(|| {
        let image = egui::ColorImage::from_rgba_unmultiplied([64, 64], &crate::app_icon::rgba(64));
        let texture = ui.ctx().load_texture("HIRD monogram", image, egui::TextureOptions::LINEAR);
        ui.ctx().data_mut(|data| data.insert_temp(id, texture.clone()));
        texture
    });
    let centre = pos2(side.center().x, side.top() + crate::titlebar::HEIGHT / 2.0);
    let rect = Rect::from_center_size(centre, vec2(28.0, 28.0));
    ui.painter().image(texture.id(), rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), egui::Color32::WHITE);
    crate::anchors::record(ui.ctx(), "sidebar.bar.wordmark", ux_side::passive(ux::Painted { visual: rect, hit: rect, text: None }));
}

/// Draw the strip in `side`.
pub(crate) fn show(ui: &mut egui::Ui, app: &mut HirdApp, map: &AttentionMap, now: i64, side: Rect, body_top: f32, forced: bool, notice_in_chat: bool,
    compact_agents: Option<(&hird_core::ThreadKey, &hird_core::agents::AgentsPanel)>, actions: &mut Vec<Action>,
) -> (Option<Rect>, Option<egui::Response>) {
    let p = app.p;
    let cx = side.center().x;
    crate::anchors::record(ui.ctx(), "shell.sidebar", ux_side::passive(ux::Painted { visual: side, hit: side, text: None }));
    let cell = |y: f32| Rect::from_min_size(pos2(cx - CELL / 2.0, y), vec2(CELL, CELL));
    let button = |ui: &mut egui::Ui, r: Rect, id: &str, tip: &str, glyph: char| -> egui::Response {
        let resp = ui.interact(r, egui::Id::unique(("strip", id)), Sense::click()).on_hover_text(tip);
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tip));
        let anchor = match id {
            "settings" => "sidebar.footer.settings".to_owned(),
            other => format!("sidebar.bar.{other}"),
        };
        let painted = ux_side::icon_action(ui.painter(), &p, r, ux_side::state(&resp, &anchor), glyph);
        crate::anchors::record(ui.ctx(), anchor, painted);
        resp
    };
    mark(ui, side);
    let mut y = body_top;
    let expand = button(ui, cell(y), "expand", &crate::commander::tip(app, "Expand the sidebar", Cmd::ToggleSidebar), icon::SIDEBAR_OFF);
    if expand.clicked() {
        crate::sidebar::toggle(app, ui.ctx(), Some(expand.id));
    }
    y += CELL;
    if forced && !hird_core::first_run::is_first_run(&app.client.state) {
        let search = button(ui, cell(y), "search", &crate::commander::tip(app, "Search threads", Cmd::SearchThreads), icon::SEARCH);
        if search.clicked() {
            crate::sidebar::search(app, ui.ctx(), Some(search.id));
        }
        y += CELL;
    }
    // The same New menu as the sidebar's bar (P607).
    let new = button(ui, cell(y), "new", hird_core::sidebar::NEW_TIP, icon::ADD);
    if app.ui.sidebar_tab == hird_core::schedules::SidebarTab::Desktops {
        if new.clicked() { actions.push(Action::Desktop(None)); }
    } else {
        crate::sidebar::new_menu_popup(app, &new, actions);
    }
    y += CELL;
    // The Schedules tab (P627): opens the sidebar (or its drawer) on the schedules.
    let schedules = button(ui, cell(y), "schedules", &crate::commander::tip(app, "Schedules", Cmd::GoToSchedules), icon::CLOCK);
    if schedules.clicked() {
        app.ui.sidebar_tab = hird_core::schedules::SidebarTab::Schedules;
        crate::sidebar::toggle(app, ui.ctx(), Some(schedules.id));
    }
    // Desktops has no cell of its own: the strip keeps its height on short windows, and the
    // drawer's switch and Go to Desktops in the Commander reach it.
    y += CELL;
    // The foot's measures (drawn below): the envelope's cell must leave the list room.
    let panel = crate::limits_ui::panel(ui, app, now).unwrap_or_default();
    let usage = crate::limits_ui::usage(&panel);
    let needs = app.needs_count(map, now);
    let status_height = CELL + USAGE_H * usage.len() as f32;
    // The envelope, while Updates has a card (an unread thread, or one waiting for the user),
    // and only while the list under it keeps at least three cells (a section's vertical label
    // fits): a short window keeps the strip's list usable, as it does by giving Desktops no
    // cell (Needs you stays in the foot).
    let updates = if app.startup_stale() { 0 } else { hird_core::sidebar::updates_count(&app.client.state, map) };
    let foot_top = side.bottom() - row::INSET - CELL - status_height - if needs > 0 { CELL } else { 0.0 };
    let below = CELL * if compact_agents.is_some() { 3.0 } else { 2.0 };
    let room = foot_top - (y + CELL + below) >= 3.0 * CELL;
    if updates > 0 && room {
        crate::sidebar::mark_all_read_button(ui, app, cell(y), updates, "strip.markRead", actions);
        y += CELL;
    }
    crate::nav::button(ui, app, cell(y), false, actions);
    y += CELL;
    crate::nav::button(ui, app, cell(y), true, actions);
    y += CELL;
    let agents = compact_agents.map(|(key, panel)| {
        let rect = cell(y);
        y += CELL;
        crate::anchors::region(ui.ctx(), "agents-strip", rect);
        crate::agents_ui::compact_button(ui, app, key, panel, rect)
    });
    // The foot, bottom up: Settings, the usage bars with the hub mark, the needs-you count.
    let mut foot = side.bottom() - row::INSET - CELL;
    let notice_bottom = if notice_in_chat {
        side.bottom() - row::INSET
    } else {
        foot - status_height - if needs > 0 { CELL } else { 0.0 } - space::S
    };
    let notice = crate::sidebar::floating_notice(ui, app, pos2(side.right() + space::S, notice_bottom), actions);
    if button(ui, cell(foot), "settings", &crate::commander::tip(app, hird_core::sidebar::SETTINGS_LABEL, Cmd::Settings), icon::GEAR).clicked() {
        actions.push(Action::Settings(true));
    }
    let body = hird_core::shell_layout::one_view(ui.ctx().content_rect().width())
        .then(|| ui.ctx().content_rect().with_min_y(body_top));
    foot = status(ui, app, &panel, &usage, cx, foot, body, actions);
    if needs > 0 {
        let w = ux_side::needs_width(ui, needs).min(hird_core::design::usage::RAIL_WIDTH);
        foot -= CELL;
        let r = Rect::from_min_size(pos2(cx - w / 2.0, foot), vec2(w, CELL));
        crate::sidebar::needs_button(ui, app, r, needs, "sidebar.bar.needs", actions);
    }
    let list = Rect::from_min_max(pos2(side.left(), y), pos2(side.right(), foot));
    crate::anchors::region(ui.ctx(), "strip-list", list);
    // One label per project, whichever machines it is on (cross-machine-projects).
    let secs = hird_core::sidebar::strip_sections(&app.client.state, map, app.ui.grouping, app.ui.ordering,
        crate::sidebar::sections_for_query(app, map, now, ""), &app.ui.collapsed_groups);
    app.ui.header_menu_drawn = false;
    let mut hovered: Option<(hird_core::ThreadKey, Rect)> = None;
    let saved = app.startup_stale();
    HirdApp::saved_scroll_ui(ui, saved, list, "strip-list", |ui| {
        ui.set_clip_rect(list);
        let mut scroll = egui::ScrollArea::vertical().id_salt("strip-scroll").animated(false).auto_shrink([false, false])
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden);
        if let Some(offset) = ux_side::take_scroll(ui.ctx(), "strip.scroll") {
            scroll = scroll.vertical_scroll_offset(offset);
        }
        scroll.show(ui, |ui| {
            if saved { ui.disable(); ui.set_opacity(1.0); }
            ui.spacing_mut().item_spacing.y = 0.0;
            for (i, s) in secs.iter().enumerate() {
                if i > 0 {
                    ui.add_space(space::S);
                }
                if s.header.is_some() {
                    label(ui, app, s, list.width(), actions);
                }
                let expanded = crate::sidebar::settled_visible(app, s, "");
                let mut rows = s.visible_rows().iter().map(Some).collect::<Vec<_>>();
                if !s.collapsed && !s.settled_rows.is_empty() {
                    rows.push(None);
                    if expanded { rows.extend(s.settled_rows.iter().map(Some)); }
                }
                for r in rows {
                    let Some(r) = r else {
                        let (rect, _) = ui.allocate_exact_size(vec2(list.width(), CELL), Sense::hover());
                        crate::sidebar::settled_header(ui, app, s, rect, actions);
                        continue;
                    };
                    let (outer, _) = ui.allocate_exact_size(vec2(list.width(), CELL), Sense::hover());
                    let resp = ux::interact(ui, outer, ui.scope_id().with(("strip-thread", &r.key)), Sense::click());
                    let c = Rect::from_center_size(outer.center(), vec2(CELL, CELL));
                    let anchor = format!("sidebar.row.{}", r.key);
                    let mut st = ux_side::state(&resp, &anchor);
                    st.selected = r.selected;
                    st.unread = r.display.unseen;
                    thread_cell(ui, app, c, st, r);
                    ux_side::record_visible(ui, anchor, ux::Painted { visual: c, hit: c, text: None });
                    if app.startup_stale() {
                        HirdApp::saved_row_input(ui, c, &r.key, &r.title);
                        continue;
                    }
                    if resp.hovered() {
                        hovered = Some((r.key.clone(), c));
                    }
                    // The card follows its icon as the strip scrolls.
                    if let Some((k, rr)) = &mut app.ui.strip_hover_key
                        && *k == r.key
                    {
                        *rr = c;
                    }
                    if resp.clicked() {
                        actions.push(if r.display.attention.is_some() { Action::OpenRequest(r.key.clone()) } else { Action::Open(r.key.clone()) });
                    }
                    crate::sidebar::row_menu(ui, app, &r.key, &resp, now, "sidebar.thread", "strip", actions);
                }
            }
        });
    });
    hover_card(ui, app, &secs, hovered.as_ref(), now, actions);
    (notice, agents)
}

/// A thread's cell: its provider's glyph, its state on the glyph's corner (the needs-you mark
/// when it needs the user), the unread dot at the top right; the row fills.
fn thread_cell(ui: &egui::Ui, app: &HirdApp, c: Rect, st: Interaction, r: &hird_core::sidebar::ThreadRow) {
    let p = app.p;
    let painter = ui.painter();
    ux::row_back(painter, &p, c, st);
    let under = ux::row_fill(&p, st).unwrap_or(p.panel);
    let provider = app.client.state.provider_of(&r.key);
    let kind = provider.map(|d| d.kind.as_str().to_owned());
    let name = provider.map(|d| d.display_name.clone());
    let center = c.center();
    match kind.as_deref() {
        Some(k) => ux::provider_glyph(painter, center, row::ICON, k, false, &p),
        None => crate::agents_ui::harness_mark(painter, center, row::ICON, None, name.as_deref(), false, &p),
    }
    // The state on the glyph's lower right corner, on a disc of what is under it.
    let corner = center + vec2(row::ICON / 2.0 - space::HAIR, row::ICON / 2.0 - space::HAIR);
    let badge = text::CAPTION.size;
    if r.display.mark != Mark::Idle {
        painter.circle_filled(corner, badge / 2.0 + space::HAIR, under);
        match ux::mark_glyph(r.display.mark) {
            Some(g) => {
                ux::glyph(painter, corner, badge, g, p.mark(r.display.mark));
            }
            None => crate::icons::thread_mark(painter, corner, badge - space::HAIR, &r.display, &p),
        }
    }
    if st.unread {
        let dot = pos2(c.right() - space::XS - row::UNREAD_DOT / 2.0, c.top() + space::XS + row::UNREAD_DOT / 2.0);
        painter.circle_filled(dot, row::UNREAD_DOT / 2.0, p.unseen);
    }
    ux::row_front(painter, &p, c, Interaction { unread: false, ..st });
}

/// A section's label: its name written vertically (the pin glyph for Pinned). It toggles the
/// section in place; its menu (right-click, Shift+F10) offers New thread for the section's
/// checkout.
fn label(ui: &mut egui::Ui, app: &mut HirdApp, s: &Section, width: f32, actions: &mut Vec<Action>) {
    let p = app.p;
    let Some(h) = &s.header else { return };
    let aggregate = s.kind == SectionKind::DiscoveredProjects;
    let name = if aggregate { hird_core::sidebar_discovery::STRIP_PROJECTS_LABEL.to_owned() }
        else { h.left.split(" · ").next().unwrap_or(&h.left).to_owned() };
    let toggles = crate::sidebar::can_toggle_section(app, s)
        && (s.count > 0 || !s.visible_rows().is_empty());
    let sense = if aggregate { Sense::hover() } else { Sense::click() };
    let project = h.icon.as_deref().or(h.project.as_deref()).and_then(|id| app.client.state.project(id));
    let (outer, resp) = if s.kind == SectionKind::Pinned || project.is_some() {
        ui.allocate_exact_size(vec2(width, CELL), sense)
    } else {
        let g = ux_side::elided(ui, &name, &ux::font(text::CAPTION), p.text2, 110.0);
        // Its height in whole units: the name plus 8 at each end, rounded up.
        let (outer, resp) = ui.allocate_exact_size(vec2(width, (g.size().x + space::L).ceil()), sense);
        let pos = pos2(outer.center().x - g.size().y / 2.0, outer.bottom() - space::S);
        ui.painter().add(egui::epaint::TextShape::new(pos, g, p.text2).with_angle(-std::f32::consts::FRAC_PI_2));
        (outer, resp)
    };
    let hit = Rect::from_center_size(outer.center(), vec2(CELL, outer.height()));
    let anchor = format!("sidebar.group.{}", s.id);
    let resp = if aggregate { ui.interact(hit, egui::Id::unique(&anchor), Sense::click()) } else { resp };
    let resp = ux::scroll_control(ui, resp);
    let mut st = ux_side::state(&resp, &anchor);
    if !toggles {
        st.hovered = false;
        st.pressed = false;
    }
    // The fill under the name (drawn after it: the name stays readable on the hover tones).
    if let Some(f) = ux::row_fill(&p, Interaction { selected: false, ..st }) {
        ui.painter().rect_filled(hit, hird_core::design::radius::CONTROL, f.gamma_multiply(0.6));
    }
    if s.kind == SectionKind::Pinned {
        ux::glyph(ui.painter(), hit.center(), row::ICON, icon::PINNED, p.text2);
    }
    if let Some(project) = project {
        crate::project_icons::paint_project(ui, app, Rect::from_center_size(hit.center(), vec2(20.,20.)), &project.id, &project.name);
    }
    if st.focused {
        ux::focus_ring(ui.painter(), hit, p.focus);
    }
    ux_side::record_visible(ui, anchor, ux::Painted { visual: hit, hit, text: None });
    let full_name = if aggregate {
        hird_core::sidebar_discovery::projects_label(s.count, !s.collapsed)
    } else if let SectionKind::Project(key) = &s.kind {
        // The machines it is on (cross-machine-projects).
        format!("{} · {}", h.left, hird_core::sidebar::project_machines(&app.client.state, key))
    } else if let Some(project) = project {
        let target = app.client.state.target_name(&project.target);
        format!("{} · {} · {}", h.left, target, project.folder)
    } else {
        name.clone()
    };
    let tip = if !aggregate && s.collapsed { format!("{full_name} · {} (folded)", s.count) } else { full_name.clone() };
    let resp = resp.on_hover_text(tip);
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, toggles, !s.collapsed, &full_name));
    if aggregate || project.is_some() {
        #[cfg(feature = "desktop")]
        ui.ctx().accesskit_node_builder(resp.id, |node| node.set_expanded(!s.collapsed));
        if st.focused && ui.clip_rect().intersects(hit) {
            egui::Tooltip::always_open(ui.ctx().clone(), ui.layer_id(), resp.id.with("label"), hit)
                .show(|ui| { ui.label(&full_name); });
        }
    }
    if toggles && resp.clicked() {
        crate::sidebar::toggle_section(app, s);
        ui.ctx().request_repaint();
    }
    let has_unseen = !s.unseen_keys.is_empty();
    if aggregate && !has_unseen { return; }
    let section_actions = crate::sidebar::strip_has_section_actions(app, s, h);
    if !has_unseen && !section_actions && h.project.is_none() && !crate::sidebar::offers_new_thread(app, s) {
        return;
    }
    let menu = Menu::Header(format!("strip:{}", s.id));
    let keyboard = resp.has_focus() && ui.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, egui::Key::F10));
    if resp.secondary_clicked() || keyboard {
        ux_side::set_menu_anchor(ui.ctx(), ux_side::opened_at(&resp));
        app.ui.menu = Some(menu);
    }
    crate::sidebar::header_menu(app, s, h, &resp, true, actions);
}

fn status_mark(stale: bool, hub: hird_core::sidebar::HubFooter) -> (char, &'static str) {
    if stale {
        (icon::REFRESH, crate::sidebar::SAVED_VIEW_STATUS)
    } else {
        (if hub.reachable { icon::CONNECTED } else { icon::DISCONNECTED }, hub.rail_help())
    }
}

#[cfg(test)]
#[test]
fn a_saved_strip_has_its_own_status_mark_and_description() {
    let offline = hird_core::sidebar::HubFooter { reachable: false, up: 0, down: 1 };
    assert_eq!(status_mark(true, offline), (icon::REFRESH, crate::sidebar::SAVED_VIEW_STATUS));
    assert_eq!(status_mark(false, offline).0, icon::DISCONNECTED);
}

/// The foot's Usage and hub button: one bar per provider (its glyph over it), then the hub
/// mark, ending at `bottom`; it opens the footer's popover. Returns its top.
fn status(ui: &mut egui::Ui, app: &mut HirdApp, panel: &hird_core::limits::Panel, usage: &[ux_side::Usage<'_>], cx: f32, bottom: f32, body: Option<Rect>, actions: &mut Vec<Action>) -> f32 {
    let p = app.p;
    // As wide as the needs-you count above it: the strip less 4 on each side.
    let h = CELL + USAGE_H * usage.len() as f32;
    let half = hird_core::design::usage::RAIL_WIDTH / 2.0;
    let rect = Rect::from_min_max(pos2(cx - half, bottom - h), pos2(cx + half, bottom));
    let resp = ui.interact(rect, egui::Id::unique("strip-status"), Sense::click());
    let stale = app.startup_stale();
    let label = if stale { crate::sidebar::SAVED_VIEW_STATUS } else { hird_core::sidebar::STATUS_LABEL };
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, !stale, label));
    let popup_id = egui::Popup::default_response_id(&resp);
    let open = egui::Popup::is_id_open(ui.ctx(), popup_id);
    let st = ux_side::or(ux_side::state(&resp, "sidebar.footer.status"), Interaction { open, ..Interaction::default() });
    let painter = ui.painter();
    if st.pressed || st.open {
        painter.rect_filled(rect, hird_core::design::radius::CONTROL, p.pressed);
    } else if st.hovered {
        painter.rect_filled(rect, hird_core::design::radius::CONTROL, p.hover);
    }
    let mut y = rect.top();
    for u in usage {
        ux::provider_glyph(painter, pos2(cx, y + space::XS + text::CAPTION.size / 2.0), text::CAPTION.size, u.kind, u.stale, &p);
        ux_side::usage_bar(painter, &p, cx - hird_core::design::usage::BAR_W / 2.0, y + USAGE_H - space::XS - hird_core::design::usage::SEGMENT / 2.0, u);
        y += USAGE_H;
    }
    let f = hird_core::sidebar::hub_footer(&app.client.state);
    let (mark, help) = status_mark(stale, f);
    ux::glyph(painter, pos2(cx, y + CELL / 2.0), row::ICON, mark, if stale || f.reachable { p.text2 } else { p.failed });
    if st.focused {
        ux::focus_ring(painter, rect, p.focus);
    }
    crate::anchors::record(ui.ctx(), "sidebar.footer.status", ux::Painted { visual: rect, hit: rect, text: None });
    let resp = if stale { resp.on_disabled_hover_text(help) } else { resp.on_hover_text(help) };
    let demo = crate::sidebar::show_status_popover(ui, app, panel, &resp, body, actions);
    if demo {
        crate::sidebar::open_demo(ui.ctx(), app);
        egui::Popup::close_id(ui.ctx(), popup_id);
    }
    if app.demo.is_some() {
        crate::sidebar::demo_menu(ui, app, &resp, actions);
    }
    rect.top()
}

fn card_rect(icon: Rect) -> Rect {
    Rect::from_min_size(pos2(icon.right() + space::M, icon.center().y - row::TWO / 2.0 - menu_pad()), vec2(CARD_W, row::TWO + menu_pad() * 2.0))
}

fn menu_pad() -> f32 {
    hird_core::design::menu::PAD
}

/// The card beside a hovered icon: the thread's full row on the popup surface. Opens on the
/// icon; stays while the pointer is over the card or the icon; closes a quarter of a second
/// after leaving both.
fn hover_card(ui: &mut egui::Ui, app: &mut HirdApp, secs: &[Section], hovered: Option<&(hird_core::ThreadKey, Rect)>, now: i64, actions: &mut Vec<Action>) {
    let ctx = ui.ctx().clone();
    if let Some((k, r)) = hovered
        && app.ui.strip_hover_key.as_ref().is_none_or(|(hk, _)| hk != k)
    {
        // A new icon: the card moves to it at once.
        app.ui.strip_hover_key = Some((k.clone(), *r));
        app.ui.strip_hover.open();
    }
    let Some((key, icon)) = app.ui.strip_hover_key.clone() else { return };
    let card = card_rect(icon);
    let region = |r: Rect| Region::new((r.left(), r.top()), (r.right(), r.bottom()));
    let pointer = ctx.pointer_hover_pos().map(|p| (p.x, p.y));
    let forced = app.shots.is_some();
    let step = if forced {
        hird_core::hover::HoverStep { open: true, wake_in: None }
    } else {
        app.ui.strip_hover.step(pointer, region(icon), region(card), false, ctx.input(|i| i.time))
    };
    if let Some(s) = step.wake_in {
        ctx.request_repaint_after(crate::display::timer_delay(&ctx, std::time::Duration::from_secs_f64(s)));
    }
    if !step.open {
        app.ui.strip_hover_key = None;
        ctx.request_repaint();
        return;
    }
    let Some((section, row)) = secs.iter().find_map(|s| s.rows.iter().chain(&s.settled_rows).find(|r| r.key == key).map(|r| (s,r))) else { return };
    let p = app.p;
    let shown = egui::Area::new(egui::Id::unique("strip-card")).order(egui::Order::Foreground).fixed_pos(card.min).show(&ctx, |ui| {
        ux_side::surface_frame(&p, menu_pad()).show(ui, |ui| {
            let w = CARD_W - menu_pad() * 2.0;
            ui.set_width(w);
            let h = if row.line2.is_some() { row::TWO } else { row::ONE };
            let (r, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
            crate::sidebar::thread_row(ui, app, section, row, r, None, now, actions, 0);
        });
    });
    crate::anchors::surface(&ctx, shown.response.layer_id, "sidebar.rail-preview", "sidebar", shown.response.rect, crate::anchors::OverlayPolicy::Transient);
    // The card is a surface; its row records its own hit.
    crate::anchors::record(&ctx, "sidebar.rail-preview", crate::anchors::Anchor { visual: shown.response.rect, hit: None, text: None });
}
