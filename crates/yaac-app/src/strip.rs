//! The collapsed sidebar: a 48 strip (D94, D103, the UX refresh). The same icon table and row
//! metrics as the full sidebar: every control a 32 hit square inset 8 from the panel's edges.
//! Top to bottom: the mark (in the title-bar row), expand, New, back, forward; then the list —
//! each section's name written vertically (reading bottom to top; the pin glyph for *Pinned*),
//! which toggles the section in place and whose menu offers New thread for its checkout; one
//! provider glyph per thread with its state on the glyph's corner and the unread dot — and at
//! the foot the needs-you count, one bar per provider with the hub mark (one Usage and hub
//! button, the footer's popover), and Settings. The wheel scrolls the list. Hovering a thread
//! shows a card with everything its full row shows, with the agents card's no-flicker rule
//! (`yaac_core::hover`).

use egui::{self, Rect, Sense, pos2, vec2};
use yaac_core::attention::{AttentionMap, Mark};
use yaac_core::commands::Cmd;
use yaac_core::design::{Interaction, icon, row, space, text};
use yaac_core::hover::Region;
use yaac_core::sidebar::{Section, SectionKind, needs_you};

use crate::app::{Action, Menu, YaacApp};
use crate::ux;
use crate::ux_side::{self, Entry, MenuRow};

/// A cell: an icon action's hit square.
const CELL: f32 = row::ICON_HIT;
const CARD_W: f32 = 300.0;
/// One provider's usage at the foot: its glyph over its bar.
const USAGE_H: f32 = 24.0;

/// Draw the strip in `side`.
pub(crate) fn show(ui: &mut egui::Ui, app: &mut YaacApp, map: &AttentionMap, now: i64, side: Rect, actions: &mut Vec<Action>) {
    let p = app.p;
    let cx = side.center().x;
    crate::anchors::record(ui.ctx(), "shell.sidebar", ux_side::passive(ux::Painted { visual: side, hit: side, text: None }));
    let cell = |y: f32| Rect::from_min_size(pos2(cx - CELL / 2.0, y), vec2(CELL, CELL));
    let button = |ui: &mut egui::Ui, r: Rect, id: &str, tip: &str, glyph: char| -> egui::Response {
        let resp = ui.interact(r, egui::Id::unique(("strip", id)), Sense::click()).on_hover_text(tip);
        let anchor = match id {
            "settings" => "sidebar.footer.settings".to_owned(),
            other => format!("sidebar.bar.{other}"),
        };
        let painted = ux_side::icon_action(ui.painter(), &p, r, ux_side::state(&resp, &anchor), glyph);
        crate::anchors::record(ui.ctx(), anchor, painted);
        resp
    };
    // The mark, in the title-bar row.
    // The same anchor ids as the full sidebar's (one id per control, whatever its form).
    let g = ux_side::galley(ui, "Y", ux::font(text::SECTION), p.text);
    let wm = ux_side::put(ui.painter(), g.clone(), cx - g.size().x / 2.0, side.top() + (crate::titlebar::HEIGHT - text::SECTION.line) / 2.0, text::SECTION.line, p.text);
    crate::anchors::record(ui.ctx(), "sidebar.bar.wordmark", ux_side::passive(ux::Painted { visual: wm, hit: wm, text: Some(wm) }));
    let mut y = side.top() + crate::titlebar::HEIGHT;
    if button(ui, cell(y), "expand", &crate::commander::tip(app, "Expand the sidebar", Cmd::ToggleSidebar), icon::SIDEBAR_OFF).clicked() {
        app.ui.sidebar.toggle();
    }
    y += CELL;
    if button(ui, cell(y), "new", &crate::commander::tip(app, "New thread", Cmd::NewThread), icon::ADD).clicked() {
        actions.push(Action::NewThread);
    }
    y += CELL;
    crate::nav::button(ui, app, cell(y), false, actions);
    y += CELL;
    crate::nav::button(ui, app, cell(y), true, actions);
    y += CELL;
    // The foot, bottom up: Settings, the usage bars with the hub mark, the needs-you count.
    let mut foot = side.bottom() - row::INSET - CELL;
    let panel = crate::limits_ui::panel(ui, app, now).unwrap_or_default();
    let usage = crate::limits_ui::usage(&panel);
    let needs = needs_you(&app.client.state, map, now).len();
    let status_height = CELL + USAGE_H * usage.len() as f32;
    let notice_bottom = foot - status_height - if needs > 0 { CELL } else { 0.0 } - space::S;
    crate::sidebar::floating_notice(ui, app, pos2(side.right() + space::S, notice_bottom), actions);
    if button(ui, cell(foot), "settings", &crate::commander::tip(app, "Settings", Cmd::Settings), icon::GEAR).clicked() {
        actions.push(Action::Settings(true));
    }
    foot = status(ui, app, &panel, &usage, cx, foot, actions);
    if needs > 0 {
        let w = ux_side::needs_width(ui, needs).min(side.width() - space::XS * 2.0);
        foot -= CELL;
        let r = Rect::from_min_size(pos2(cx - w / 2.0, foot), vec2(w, CELL));
        crate::sidebar::needs_button(ui, app, r, needs, actions);
    }
    let list = Rect::from_min_max(pos2(side.left(), y), pos2(side.right(), foot));
    let secs = crate::sidebar::sections_for_query(app, map, now, "");
    app.ui.header_menu_drawn = false;
    let mut hovered: Option<(yaac_core::ThreadKey, Rect)> = None;
    ui.scope_builder(egui::UiBuilder::new().max_rect(list).id_salt("strip-list"), |ui| {
        ui.set_clip_rect(list);
        egui::ScrollArea::vertical().id_salt("strip-scroll").auto_shrink([false, false]).scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for (i, s) in secs.iter().enumerate() {
                if i > 0 {
                    ui.add_space(space::S);
                }
                if s.header.is_some() {
                    label(ui, app, s, list.width(), actions);
                }
                for r in s.visible_rows() {
                    let (outer, resp) = ui.allocate_exact_size(vec2(list.width(), CELL), Sense::click());
                    let c = Rect::from_center_size(outer.center(), vec2(CELL, CELL));
                    let anchor = format!("sidebar.row.{}", r.key);
                    let mut st = ux_side::state(&resp, &anchor);
                    st.selected = r.selected;
                    st.unread = r.display.unseen;
                    thread_cell(ui, app, c, st, r);
                    ux_side::record_visible(ui, anchor, ux::Painted { visual: c, hit: c, text: None });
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
}

/// A thread's cell: its provider's glyph, its state on the glyph's corner (the needs-you mark
/// when it needs the user), the unread dot at the top right; the row fills.
fn thread_cell(ui: &egui::Ui, app: &YaacApp, c: Rect, st: Interaction, r: &yaac_core::sidebar::ThreadRow) {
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
fn label(ui: &mut egui::Ui, app: &mut YaacApp, s: &Section, width: f32, actions: &mut Vec<Action>) {
    let p = app.p;
    let Some(h) = &s.header else { return };
    if s.kind == SectionKind::DiscoveredProjects {
        let (outer, _) = ui.allocate_exact_size(vec2(width, CELL), Sense::hover());
        let hit = Rect::from_center_size(outer.center(), vec2(CELL, CELL));
        let anchor = "sidebar.group.discovered-projects";
        let id = egui::Id::unique(anchor);
        let label = if s.collapsed { format!("Show {} discovered projects", s.count) }
            else { format!("Hide discovered projects · {}", s.count) };
        let response = ui.interact(hit, id, Sense::click()).on_hover_text(&label);
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
        #[cfg(feature = "desktop")]
        ui.ctx().accesskit_node_builder(id, |node| node.set_expanded(!s.collapsed));
        let mut interaction = ux_side::state(&response, anchor);
        interaction.open = !s.collapsed;
        ux_side::icon_action(ui.painter(), &p, hit, interaction, icon::EYE);
        ux_side::record_visible(ui, anchor, ux::Painted { visual: hit, hit, text: None });
        if response.clicked() {
            crate::sidebar::toggle_section(app, s);
            ui.ctx().request_repaint();
        }
        return;
    }
    let name = h.left.split(" · ").next().unwrap_or(&h.left).to_owned();
    let toggles = crate::sidebar::can_toggle_section(app, s)
        && (s.count > 0 || s.discovery.as_ref().is_some_and(|d| d.count > 0));
    let sense = Sense::click();
    let (outer, resp) = if s.kind == SectionKind::Pinned {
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
    let mut st = ux_side::state(&resp, &anchor);
    if !toggles {
        st.hovered = false;
        st.pressed = false;
    }
    // The fill under the name (drawn after it: the name stays readable on the hover tones).
    if let Some(f) = ux::row_fill(&p, Interaction { selected: false, ..st }) {
        ui.painter().rect_filled(hit, yaac_core::design::radius::CONTROL, f.gamma_multiply(0.6));
    }
    if s.kind == SectionKind::Pinned {
        ux::glyph(ui.painter(), hit.center(), row::ICON, icon::PINNED, p.text2);
    }
    if st.focused {
        ux::focus_ring(ui.painter(), hit, p.focus);
    }
    ux_side::record_visible(ui, anchor, ux::Painted { visual: hit, hit, text: None });
    let state = if s.collapsed { format!("{name} · {} (folded)", s.count) } else { name.clone() };
    let resp = resp.on_hover_text(state);
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, toggles, !s.collapsed, &name));
    if toggles && resp.clicked() {
        crate::sidebar::toggle_section(app, s);
        ui.ctx().request_repaint();
    }
    if h.temporary || h.project.is_some() || s.discovery.as_ref().is_some_and(|d| d.count > 0)
        || app.client.state.header_discovery(h).is_some_and(|(_, enable, _)| enable)
    {
        let menu = Menu::Header(s.id.clone());
        let keyboard = resp.has_focus() && ui.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, egui::Key::F10));
        if resp.secondary_clicked() || keyboard {
            ux_side::set_menu_anchor(ui.ctx(), ux_side::opened_at(&resp));
            app.ui.menu = Some(menu);
        }
        crate::sidebar::header_menu(app, s, h, &resp, actions);
        return;
    }
    // New thread for the section's checkout (plan §8.6: a strip group offers it).
    let Some(new) = crate::sidebar::new_thread_in_section(app, s) else { return };
    let menu = Menu::Header(format!("strip:{}", s.id));
    let shift_f10 = resp.has_focus() && ui.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, egui::Key::F10));
    if resp.secondary_clicked() || shift_f10 {
        ux_side::set_menu_anchor(ui.ctx(), ux_side::opened_at(&resp));
        app.ui.menu = Some(menu.clone());
    }
    let mut open = app.ui.menu == Some(menu.clone());
    if !open {
        return;
    }
    let entries = [Entry::Item(MenuRow::new("New Thread").id("section.newThread")), Entry::Scope("sidebar.group-context".into())];
    let mut picked = false;
    ux_side::placed(ux_side::popup(egui::Popup::from_response(&resp)), ux_side::menu_anchor(ui.ctx(), resp.rect))
        .kind(egui::PopupKind::Menu)
        .open_bool(&mut open)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClick)
        .show(|ui| picked = ux_side::menu_body(ui, &p, egui::Id::unique(("strip-group-menu", s.id.as_str())), &entries, 180.0, resp.id).is_some());
    if picked {
        actions.push(new);
    }
    if !open && app.ui.menu == Some(menu) {
        app.ui.menu = None;
    }
}

/// The foot's Usage and hub button: one bar per provider (its glyph over it), then the hub
/// mark, ending at `bottom`; it opens the footer's popover. Returns its top.
fn status(ui: &mut egui::Ui, app: &mut YaacApp, panel: &yaac_core::limits::Panel, usage: &[ux_side::Usage<'_>], cx: f32, bottom: f32, actions: &mut Vec<Action>) -> f32 {
    let p = app.p;
    // As wide as the needs-you count above it: the strip less 4 on each side.
    let h = CELL + USAGE_H * usage.len() as f32;
    let half = CELL / 2.0 + space::XS;
    let rect = Rect::from_min_max(pos2(cx - half, bottom - h), pos2(cx + half, bottom));
    let resp = ui.interact(rect, egui::Id::unique("strip-status"), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Usage and hub"));
    let popup_id = egui::Popup::default_response_id(&resp);
    let open = egui::Popup::is_id_open(ui.ctx(), popup_id);
    let st = ux_side::or(ux_side::state(&resp, "sidebar.footer.status"), Interaction { open, ..Interaction::default() });
    let painter = ui.painter();
    if st.pressed || st.open {
        painter.rect_filled(rect, yaac_core::design::radius::CONTROL, p.pressed);
    } else if st.hovered {
        painter.rect_filled(rect, yaac_core::design::radius::CONTROL, p.hover);
    }
    let mut y = rect.top();
    for u in usage {
        ux::provider_glyph(painter, pos2(cx, y + space::XS + text::CAPTION.size / 2.0), text::CAPTION.size, u.kind, u.stale, &p);
        ux_side::usage_bar(painter, &p, cx - yaac_core::design::usage::BAR_W / 2.0, y + USAGE_H - space::XS - yaac_core::design::usage::SEGMENT / 2.0, u);
        y += USAGE_H;
    }
    let f = yaac_core::sidebar::hub_footer(&app.client.state);
    ux::glyph(painter, pos2(cx, y + CELL / 2.0), row::ICON, if f.reachable { icon::CONNECTED } else { icon::DISCONNECTED }, if f.reachable { p.text2 } else { p.failed });
    if st.focused {
        ux::focus_ring(painter, rect, p.focus);
    }
    crate::anchors::record(ui.ctx(), "sidebar.footer.status", ux::Painted { visual: rect, hit: rect, text: None });
    let resp = resp.on_hover_text(if f.reachable { "Usage and hub: hub running" } else { "Usage and hub: the hub cannot be reached" });
    let mut demo = false;
    ux_side::placed(ux_side::popup(egui::Popup::from_toggle_button_response(&resp)), resp.rect).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
        ux_side::surface_frame(&p, space::S).show(ui, |ui| {
            demo = crate::sidebar::status_popover(ui, app, panel, resp.id, actions);
        });
    });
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
    yaac_core::design::menu::PAD
}

/// The card beside a hovered icon: the thread's full row on the popup surface. Opens on the
/// icon; stays while the pointer is over the card or the icon; closes a quarter of a second
/// after leaving both.
fn hover_card(ui: &mut egui::Ui, app: &mut YaacApp, secs: &[Section], hovered: Option<&(yaac_core::ThreadKey, Rect)>, now: i64, actions: &mut Vec<Action>) {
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
        yaac_core::hover::HoverStep { open: true, wake_in: None }
    } else {
        app.ui.strip_hover.step(pointer, region(icon), region(card), false, ctx.input(|i| i.time))
    };
    if let Some(s) = step.wake_in {
        ctx.request_repaint_after(std::time::Duration::from_secs_f64(s));
    }
    if !step.open {
        app.ui.strip_hover_key = None;
        ctx.request_repaint();
        return;
    }
    let Some((si, ri)) = secs.iter().enumerate().find_map(|(si, s)| s.rows.iter().position(|r| r.key == key).map(|ri| (si, ri))) else { return };
    let p = app.p;
    let shown = egui::Area::new(egui::Id::unique("strip-card")).order(egui::Order::Foreground).fixed_pos(card.min).show(&ctx, |ui| {
        ux_side::surface_frame(&p, menu_pad()).show(ui, |ui| {
            let w = CARD_W - menu_pad() * 2.0;
            ui.set_width(w);
            let h = if secs[si].rows[ri].line2.is_some() { row::TWO } else { row::ONE };
            let (r, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
            crate::sidebar::row(ui, app, &secs[si], ri, r, None, now, actions);
        });
    });
    // The card is a surface; its row records its own hit.
    crate::anchors::record(&ctx, "sidebar.rail-preview", crate::anchors::Anchor { visual: shown.response.rect, hit: None, text: None });
}
