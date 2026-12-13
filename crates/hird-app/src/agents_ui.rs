//! The agents panel in its three states: a pill floating over the thread's right edge (the
//! default), a card on hover, or docked as a fixed panel. Every state groups the related
//! agents by relation (D118) — *Spawned by*, *Workers*, *In contact with* — from one grouping
//! in core. The card and docked panel add Siblings. Arrows show only while a message is in flight,
//! and are static: an idle fleet costs no CPU.

use crate::anchors::PopupSurface as _;
use egui::{self, Align2, Rect, Sense, Stroke, Vec2, pos2, vec2};
use hird_core::agents::{AgentRow, AgentsPanel, BudgetLine, DockEntry, RanOut, Flow, Overflow, PanelInput, PanelMode, Relation, card_groups, clusters, docked_clusters, docked_entries, pill, sibling_rows};
use hird_core::agents::{
    BUDGET_H, CARD_MARGIN, CARD_W, GLYPH_H, PILL_COUNT, PILL_DENOMINATOR, SEP_H, budget_extra,
    card_offset, pill_offset, pill_travel, PILL_RIGHT,
};
use hird_core::attention::Mark;
use hird_core::hover::Region;

use hird_core::design::{Interaction, icon, row as rowm, space, text};

use crate::app::{Action, Menu, HirdApp};
use crate::theme::{self, Palette, size};
use crate::ux::{self, Painted};
use crate::ux_side;
use crate::widgets;
mod resources;
pub(crate) use resources::{telemetry_view, summary as resource_summary};

#[derive(Debug, Default)]
pub(crate) struct DockPreview {
    owner: Option<hird_core::ThreadKey>,
    hovered: Option<hird_core::ThreadKey>,
    due: Option<f64>,
    armed: bool,
}

impl DockPreview {
    pub(crate) fn target(&self, owner: &hird_core::ThreadKey) -> Option<&hird_core::ThreadKey> {
        (self.armed && self.owner.as_ref() == Some(owner)).then_some(self.hovered.as_ref()).flatten()
    }

    fn hover(&mut self, owner: Option<hird_core::ThreadKey>, hovered: Option<hird_core::ThreadKey>, now: f64, at_once: bool) {
        if self.owner != owner {
            *self = Self::default();
            self.owner = owner;
        } else {
            self.advance(now);
        }
        let hovered = hovered.filter(|key| self.owner.as_ref().is_some_and(|owner| key != owner));
        if self.hovered != hovered {
            self.hovered = hovered;
            // A touch-and-hold (`at_once`) has already waited; a pointer hovers 2 s first.
            self.due = (!self.armed && self.hovered.is_some()).then_some(if at_once { now } else { now + 2.0 });
        }
    }

    fn advance(&mut self, now: f64) -> Option<hird_core::ThreadKey> {
        if self.due.is_some_and(|due| now >= due) {
            self.due = None;
            self.armed = true;
            return self.hovered.clone();
        }
        None
    }
}

/// Update only the preview. The normal open-thread path owns navigation and read marks.
pub(crate) fn dock_hover(app: &mut HirdApp, ctx: &egui::Context, inside: bool, hovered: Option<hird_core::ThreadKey>) {
    dock_hover_at(app, ctx, inside, hovered, false);
}

/// [`dock_hover`]; `at_once` arms the preview without the 2 s hover delay (a touch and hold
/// has already waited: the Android client's `agents.hover {now: true}`).
pub(crate) fn dock_hover_at(app: &mut HirdApp, ctx: &egui::Context, inside: bool, hovered: Option<hird_core::ThreadKey>, at_once: bool) {
    let before = app.ui.dock_preview.hovered.clone().filter(|_| app.ui.dock_preview.armed);
    let owner = if inside && !app.ui.settings {
        app.client.state.selected_thread().cloned()
    } else {
        None
    };
    let now = app.started.elapsed().as_secs_f64();
    app.ui.dock_preview.hover(owner, hovered, now, at_once);
    if let Some(key) = &app.ui.dock_preview.hovered
        && app.ui.dock_preview.armed && before.as_ref() != Some(key)
    {
        app.client.watch_transcript(key);
    }
    poll_dock_hover(app, ctx);
}

pub(crate) fn poll_dock_hover(app: &mut HirdApp, ctx: &egui::Context) {
    let preview = &mut app.ui.dock_preview;
    if app.ui.settings || preview.owner.as_ref() != app.client.state.selected_thread() {
        *preview = DockPreview::default();
        return;
    }
    let now = app.started.elapsed().as_secs_f64();
    if let Some(key) = preview.advance(now) {
        app.client.watch_transcript(&key);
    }
    if let Some(due) = preview.due {
        ctx.request_repaint_after(std::time::Duration::from_secs_f64(due - now));
    }
}

/// Paint a two-point contour around the actual glyphs, leaving their open areas clear.
fn outlined_text(painter: &egui::Painter, origin: egui::Pos2, galley: std::sync::Arc<egui::Galley>, p: &Palette) {
    for step in 0..16 {
        let angle = std::f32::consts::TAU * step as f32 / 16.0;
        let offset = vec2(angle.cos(), angle.sin()) * 2.0;
        painter.galley_with_override_text_color(origin + offset, galley.clone(), p.raised);
    }
    painter.galley(origin, galley, p.text);
}

fn outlined_glyph(painter: &egui::Painter, center: egui::Pos2, size: f32, glyph: char, color: egui::Color32, p: &Palette) {
    let galley = painter.layout_no_wrap(glyph.to_string(), ux::icon_font(size), color);
    outlined_text(painter, center - galley.size() / 2.0, galley, p);
}

/// A pill member: its provider glyph, the unseen outline, and one state badge.
pub(crate) fn harness_icon(painter: &egui::Painter, c: egui::Pos2, d: f32, row: &AgentRow, unseen: bool, p: &Palette) {
    activity_ring(painter, c, d, row.display.mark == Mark::Running, unseen, p);
    harness_mark(painter, c, d, row.kind.as_deref(), row.provider.as_deref(), row.finished, p);
    if let Some((g, attention)) = hird_core::agents::pill_corner(row) {
        let col = if attention { p.failed } else { p.text };
        let corner = c + vec2(d * 0.34, d * 0.34);
        let size = text::UI.size;
        outlined_glyph(painter, corner, size, g, col, p);
    }
}

fn activity_ring(painter: &egui::Painter, c: egui::Pos2, d: f32, running: bool, unseen: bool, p: &Palette) {
    let radius = d * 0.62;
    let stroke = 1.6;
    if running {
        crate::icons::spinner_arc(painter, c, radius, stroke, if unseen { p.unseen } else { p.text2 });
    } else if unseen {
        painter.circle_stroke(c, radius, Stroke::new(stroke, p.unseen));
    }
}

/// The mark of a provider kind: its logo (in its own colour, or the text colour), dimmed when
/// `dim`; an unknown kind's initial in a circle.
pub(crate) fn harness_mark(painter: &egui::Painter, c: egui::Pos2, d: f32, kind: Option<&str>, provider: Option<&str>, dim: bool, p: &Palette) {
    match kind.and_then(crate::logos::for_kind) {
        Some((logo, own)) => {
            let color = own.unwrap_or(p.text);
            let color = if dim { color.gamma_multiply(0.45) } else { color };
            crate::logos::draw(painter, c, d * 0.9, logo, color);
        }
        None => {
            let color = if dim { p.text2.gamma_multiply(0.6) } else { p.text };
            painter.circle_stroke(c, d * 0.42, Stroke::new(1.4, color));
            let initial = provider.or(kind).and_then(|s| s.chars().next()).unwrap_or('?');
            painter.text(c, Align2::CENTER_CENTER, initial.to_uppercase().to_string(), theme::bold(d * 0.5), color);
        }
    }
}

/// A 14-point identity mark in the transcript, with a four-point gap before the name.
pub(crate) const INLINE_LOGO: f32 = text::UI.size;
pub(crate) const INLINE_NAME_INSET: f32 = INLINE_LOGO + space::XS;

pub(crate) fn inline_logo(
    ui: &egui::Ui, p: &Palette, agent: &hird_core::agentcall::InlineAgent, name: &str, logo: Rect, anchor: &str,
) {
    if agent.starting {
        crate::ux::glyph(ui.painter(), logo.center(), INLINE_LOGO, icon::WAITING, p.text2);
    } else {
        harness_mark(ui.painter(), logo.center(), INLINE_LOGO, agent.kind.as_deref(),
            agent.provider.as_deref().or(Some(name)), agent.finished, p);
    }
    crate::ux_side::record_visible(ui, format!("{anchor}.logo"), crate::anchors::Anchor {
        visual: logo, hit: None, text: None,
    });
}

/// Keep a caption's logo and its name in one measured link target.
pub(crate) fn inline_name(
    ui: &mut egui::Ui, p: &Palette, agent: &hird_core::agentcall::InlineAgent,
    name: &str, role: hird_core::design::Type, anchor: &str, linked: bool,
) -> egui::Response {
    let font = ux::font(role);
    let natural = ux_side::width(ui, name, font.clone()) + INLINE_NAME_INSET;
    let width = natural.min(ui.available_width().max(INLINE_NAME_INSET));
    let (rect, _) = ui.allocate_exact_size(vec2(width, role.line), Sense::hover());
    let logo = Rect::from_center_size(pos2(rect.left() + INLINE_LOGO / 2.0, rect.center().y), Vec2::splat(INLINE_LOGO));
    inline_logo(ui, p, agent, name, logo, anchor);
    let label = ux_side::elided(ui, name, &font, p.text, (rect.width() - INLINE_NAME_INSET).max(0.0));
    let ink = ux_side::put(ui.painter(), label, rect.left() + INLINE_NAME_INSET, rect.top(), rect.height(), p.text);
    let response = ux::interact(ui, rect, ui.scope_id().with(anchor), if linked { Sense::click() } else { Sense::hover() });
    if linked {
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Link, true, name));
        if response.hovered() || (response.has_focus() && ux::fully_visible(&response)) {
            ui.painter().hline(ink.x_range(), rect.bottom() - hird_core::design::line::HAIRLINE,
                Stroke::new(hird_core::design::line::HAIRLINE, p.text));
        }
    }
    crate::ux_side::record_visible(ui, anchor, crate::anchors::Anchor {
        visual: rect, hit: linked.then_some(rect), text: Some(ink),
    });
    if linked { response.on_hover_cursor(egui::CursorIcon::PointingHand) } else { response }
}

/// The glyph that heads a relation's cluster in the pill (D118), from the icon table.
fn relation_glyph(painter: &egui::Painter, c: egui::Pos2, relation: Relation, p: &Palette) {
    let g = relation.glyph();
    crate::ux::glyph(painter, c, hird_core::design::text::UI.size, g, p.text2);
}

fn arrow(painter: &egui::Painter, c: egui::Pos2, flow: Flow, p: &Palette) {
    outlined_glyph(painter, c, hird_core::design::text::CAPTION.size, flow.glyph(), p.text, p);
}

pub(crate) fn pill_cap_for(thread: Rect, limit: usize) -> usize {
    hird_core::agents::pill_cap_for_row(thread.height(), limit, PILL_ROW)
}

/// Replace the multi-line overflow slot used by older renderers with one glyph.
fn pill_height(layout: &hird_core::agents::PillLayout<'_>) -> f32 {
    let base = hird_core::agents::pill_height(layout) + layout.icons() as f32 * (PILL_ROW - hird_core::agents::PILL_ROW);
    if layout.more.hidden == 0 { base } else { base - hird_core::agents::more_height(&layout.more) + PILL_ROW }
}

pub(crate) fn pill_fits(thread: Rect, panel: &AgentsPanel, app: &HirdApp) -> bool {
    let extra = app.client.state.selected_thread().map_or(0.0, |k| resources::rail_height(&telemetry_view(app,k)))
        + if plan_revision(app).is_some() { 46.0 } else { 0.0 };
    let room = thread.with_max_y((thread.bottom()-extra).max(thread.top()));
    let layout = pill(panel, pill_cap_for(room,app.ui.pill_limit));
    room.height() >= pill_height(&layout) + budget_extra(panel).0 + space::S
}

/// The card's height: a heading per cluster and every row, but never taller than the thread
/// view less a margin (the list scrolls then).
fn card_height(groups: &[(&str, Vec<&AgentRow>)], thread: Rect) -> f32 {
    let rows: usize = groups.iter().map(|(_, rows)| rows.len()).sum();
    ((if rows > 0 { rows.max(3) } else { 0 }) as f32 * CARD_ROW + groups.len() as f32 * CARD_HEAD + CARD_CHROME + rowm::ONE).min((thread.height() - 2.0 * CARD_MARGIN).max(CARD_CHROME + CARD_ROW))
}

/// The pill and the base card (before telemetry is added) for headless interaction tests.
#[cfg(test)]
pub(crate) fn regions_for(thread: Rect, panel: &AgentsPanel, app: &HirdApp) -> (Rect, Rect) {
    let (pill_extra, card_extra) = budget_extra(panel);
    let plan_extra = if plan_revision(app).is_some() { 46.0 } else { 0.0 };
    let telemetry = app.client.state.selected_thread().map(|key| telemetry_view(app,key));
    let telemetry_extra = telemetry.as_ref().map_or(0.0, resources::rail_height);
    let cap = pill_cap_for(thread.with_max_y((thread.bottom() - plan_extra - telemetry_extra).max(thread.top())), app.ui.pill_limit);
    floating_regions(thread, pill_height(&pill(panel, cap)) + pill_extra + plan_extra + telemetry_extra,
        card_height(&card_groups(panel), thread) + card_extra + plan_extra, 0.5)
}

/// The pill's "more" item (D168), in `r`.
fn more_item(painter: &egui::Painter, r: Rect, m: &Overflow, p: &Palette) {
    let center = r.center();
    activity_ring(painter, center, PILL_ICON, m.running > 0, m.unseen > 0, p);
    ux::glyph(painter, center, PILL_ICON, icon::BOT, p.text2);
    if m.needs_you > 0 {
        outlined_glyph(painter, center, 12.0, icon::NEEDS_YOU, p.failed, p);
    }
    let total = painter.layout_no_wrap(m.hidden.to_string(), theme::bold(if m.alive > 0 { PILL_DENOMINATOR } else { PILL_COUNT }), p.text2);
    let right = r.right() + 2.0;
    let origin = pos2(right - total.size().x, center.y + 7.0 - total.size().y / 2.0);
    outlined_text(painter, origin, total, p);
    if m.alive > 0 {
        let alive = painter.layout_no_wrap(m.alive.to_string(), theme::bold(PILL_COUNT), p.text);
        let slash = painter.layout_no_wrap("/".into(), theme::bold(PILL_DENOMINATOR), p.text2);
        let x = origin.x - slash.size().x - 1.0;
        outlined_text(painter, pos2(x, origin.y), slash, p);
        outlined_text(painter, pos2(x - alive.size().x - 1.0, center.y + 7.0 - alive.size().y / 2.0), alive, p);
    }
}

/// The single Related agents button in the title bar when the pill would cover the chat.
pub(crate) fn compact_button(ui: &egui::Ui, app: &mut HirdApp, key: &hird_core::ThreadKey, panel: &AgentsPanel, rect: Rect) -> egui::Response {
    let view = hird_core::agents::compact_trigger(panel);
    let p = app.p;
    let id = egui::Id::unique(("agents-compact", key));
    let response = ui.interact(rect, id, Sense::click());
    let open = app.ui.compact_agents_open.as_ref() == Some(key);
    let st = Interaction { open, ..ux_side::state(&response, "agents.compact") };
    ux::row_back(ui.painter(), &p, rect, st);
    ux::row_front(ui.painter(), &p, rect, st);
    let glyph = pos2(rect.center().x, rect.top() + rowm::ICON / 2.0);
    ux::glyph(ui.painter(), glyph, rowm::ICON, icon::PEOPLE, p.text2);
    if view.attention {
        ux::glyph(ui.painter(), pos2(rect.right() - text::CAPTION.size / 2.0, glyph.y), text::CAPTION.size, icon::NEEDS_YOU, p.failed);
    }
    let g = ux_side::elided(ui, &view.count.to_string(), &ux::font(text::CAPTION), p.text2, rect.width() - space::XS);
    let x = rect.center().x - g.size().x / 2.0;
    let ink = ux_side::put(ui.painter(), g, x, rect.top() + rowm::ICON, text::CAPTION.line, p.text2);
    ux_side::record_visible(ui, "agents.compact", Painted { visual: rect, hit: rect, text: Some(ink) });
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &view.label));
    #[cfg(feature = "desktop")]
    ui.ctx().accesskit_node_builder(id, |node| node.set_expanded(open));
    if response.has_focus() {
        ui.memory_mut(|m| m.set_focus_lock_filter(id, egui::EventFilter { vertical_arrows: true, ..Default::default() }));
    }
    let down = response.has_focus() && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown));
    if response.clicked() || down {
        app.ui.compact_agents_open = if open && !down { None } else { Some(key.clone()) };
        app.ui.card_focus_dock = app.ui.compact_agents_open.is_some();
        if app.ui.compact_agents_open.is_none() {
            app.ui.panel = app.ui.panel.next(PanelInput::Leave);
            app.ui.hover.close();
        }
        ui.ctx().request_repaint();
    }
    if app.ui.open_budget_menu {
        app.ui.compact_agents_open = Some(key.clone());
    }
    response.on_hover_text(view.label)
}

/// The pill, or the card while hovered. Floats over the thread; takes no layout column.
pub(crate) fn floating(ctx: &egui::Context, app: &mut HirdApp, thread: Rect, panel: &AgentsPanel, actions: &mut Vec<Action>) {
    floating_at(ctx, app, thread, panel, None, actions);
}

pub(crate) fn floating_compact(ctx: &egui::Context, app: &mut HirdApp, thread: Rect, panel: &AgentsPanel, trigger: &egui::Response, actions: &mut Vec<Action>) {
    if app.ui.compact_agents_open.as_ref() == app.client.state.selected_thread() && app.ui.compact_agents_open.is_some() {
        floating_at(ctx, app, thread, panel, Some(trigger), actions);
    }
}

fn pill_row_id(index: usize) -> egui::Id {
    egui::Id::unique(("agents-pill-row", index))
}

/// The plan is a contextual resource, independent of the presence of workers.
fn plan_revision(app: &HirdApp) -> Option<(hird_core::ThreadKey, u64, bool)> {
    let key = app.client.state.selected_thread()?.clone();
    let plan = crate::planning::composer(app, &key);
    Some((key, plan["latest"].as_u64()?, plan["unread"].as_bool().unwrap_or(false)))
}

fn plan_button(ui: &mut egui::Ui, app: &mut HirdApp, compact: bool) {
    if let Some((key, revision, unread)) = plan_revision(app) {
        let tip = format!("Open plan v{revision}{}", if unread { " · Unread" } else { "" });
        let clicked = if compact {
            let (r, resp) = ui.allocate_exact_size(vec2(32.0, 32.0), Sense::click());
            let resp = resp.on_hover_text(&tip);
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &tip));
            let center = pos2(r.center().x, r.top()+11.0);
            ux::glyph(ui.painter(), center, 16.0, icon::FILE, if unread {app.p.text} else {app.p.text2});
            if unread { ui.painter().circle_stroke(center, 11.0, Stroke::new(1.0, app.p.unseen)); }
            let g = ui.painter().layout_no_wrap(format!("v{revision}"), theme::ui(10.0), app.p.text2);
            ui.painter().galley(pos2(r.center().x-g.size().x/2.0, r.bottom()-g.size().y), g, app.p.text2);
            resp.clicked()
        } else {
            let label = format!("Open plan v{revision}{}", if unread { " •" } else { "" });
            ui.button(egui::RichText::new(label).color(if unread { app.p.unseen } else { app.p.text2 })).on_hover_text(tip).clicked()
        };
        if clicked { crate::planning::command(app, &key, "planning.open", &serde_json::Value::Null); }
    }
}

fn floating_at(ctx: &egui::Context, app: &mut HirdApp, thread: Rect, panel: &AgentsPanel, compact: Option<&egui::Response>, actions: &mut Vec<Action>) {
    if compact.is_none() && app.ui.open_budget_menu && panel.budget.is_some() {
        app.ui.floating_agents_open = true;
    }
    let card = app.ui.panel == PanelMode::Card || compact.is_some() || app.ui.floating_agents_open;
    let now = app.now();
    let all = card_groups(panel);
    if card {
        schedule_activity_ages(ctx, app, all.iter().flat_map(|(_, rows)| rows.iter().copied()), now);
    }
    let plan_extra = if plan_revision(app).is_some() { 46.0 } else { 0.0 };
    let telemetry = app.client.state.selected_thread().map(|key| telemetry_view(app,key));
    let telemetry_extra = telemetry.as_ref().map_or(0.0, resources::rail_height);
    let pl = pill(panel, pill_cap_for(thread.with_max_y((thread.bottom() - plan_extra - telemetry_extra).max(thread.top())), app.ui.pill_limit));
    let totals = hird_core::agents::RailTotals::new(panel);
    let summary = totals.description(pl.more.alive);
    let first_hidden = app.ui.card_to_hidden.then(|| {
        clusters(panel).into_iter().flat_map(|cluster| cluster.rows).find(|row| !pl.shows(row))
    }).flatten();
    let spent = panel.budget.as_ref().is_some_and(|b| b.exhausted);
    let mut open_budget_menu = card && panel.budget.is_some() && std::mem::take(&mut app.ui.open_budget_menu);
    let (pill_extra, card_extra) = budget_extra(panel);
    let pill_h = pill_height(&pl) + pill_extra + plan_extra + telemetry_extra;
    let base_h = card_height(&all, thread) + card_extra + plan_extra;
    if let Some(mut fraction) = app.ui.pill_drag.filter(|_| compact.is_none()) {
        let travel = pill_travel(thread.height(), pill_h);
        if travel > 0.0 && let Some(pointer) = ctx.pointer_interact_pos() {
            // Keep the top of the collapsed pill under the former header grip.
            fraction = ((pointer.y - hird_core::agents::PILL_DRAG_GRIP - thread.top() - hird_core::agents::PILL_EDGE) / travel).clamp(0.0, 1.0);
        }
        if ctx.input(|i| i.pointer.primary_down() && i.focused) {
            app.ui.pill_drag = Some(fraction);
            ctx.set_cursor_icon(egui::CursorIcon::ResizeVertical);
        } else {
            app.ui.pill_position = fraction;
            app.ui.pill_drag = None;
            app.ui.pill_wait_for_exit = true;
        }
    }
    let (strip, base) = floating_regions(thread, pill_h, base_h, app.ui.pill_drag.unwrap_or(app.ui.pill_position));
    let dual = telemetry.as_ref().and_then(|view| view.get("host")).is_some();
    let desired = if dual { 448.0 } else { CARD_W };
    let window = ctx.content_rect().shrink(space::S);
    let mut width = if card { desired.min(thread.width() - 2.0 * CARD_MARGIN).max(1.0) } else { PILL_W };
    let mut base = base;
    let mut compact_room = None;
    if let Some(trigger) = compact {
        let chat = thread.intersect(window);
        let room = if chat.width() >= CARD_W + space::S {
            window.with_min_x(chat.left() + space::S).with_max_x(chat.right() - space::S)
        } else {
            window
        };
        width = desired.min(room.width());
        let left = (trigger.rect.right() - width).clamp(room.left(), (room.right() - width).max(room.left()));
        let top = (thread.top() + space::S).min(room.bottom());
        base = Rect::from_min_size(pos2(left, top), vec2(width, base.height().min(room.bottom() - top)));
        compact_room = Some(room);
    } else if card {
        base.min.x = base.right() - width;
    }
    // The chat may be short (for example, above a terminal). Let the overlay use the
    // window's height, without taking the telemetry's space from the existing worker list.
    let resource_limit = (window.height() - base.height()).max(0.0);
    let detail_width = (base.width() - 2.0 * CARD_PAD).max(1.0);
    let resource_height = telemetry.as_ref().map_or(0.0, |view|
        resources::card_height(ctx, view, detail_width).min(resource_limit));
    let card_rect = grow_card(base, window, resource_height);
    let narrow_card = card && width < CARD_W;
    let pos = if card { card_rect.min } else { strip.min };
    let mut any_focus = false;
    let mut to_hidden = app.ui.card_to_hidden && card;
    let mut more_rect = None;
    let mut hovered = None;
    // The card and the pill are a raised surface: what is drawn on them (its rows, Dock) takes
    // the raised hover and pressed fills.
    let base_p = app.p;
    app.p = base_p.on_raised();
    let p = app.p;
    let area = egui::Area::new(egui::Id::unique("agents-floating")).order(egui::Order::Foreground).fixed_pos(pos);
    let area = if let Some(room) = compact_room {
        area.constrain_to(room)
    } else if !card {
        area.constrain_to(thread)
    } else {
        area
    };
    let resp = area.show(ctx, |ui| {
        if narrow_card || !card {
            ui.set_clip_rect(ui.clip_rect().intersect(if card { card_rect } else { thread }));
        }
        // The card is a popup surface (radius 8, the menu's shadow); the pill the same surface,
        // fully round.
        let pad = if card { CARD_PAD } else { PILL_PAD };
        let frame = ux_side::surface_frame(&p, pad);
        let frame = if card { frame } else { frame.corner_radius(PILL_W / 2.0) };
        frame.show(ui, |ui| {
            ui.set_width(width - pad * 2.0);
            ui.spacing_mut().item_spacing.y = 0.0;
            if card {
                if let Some(index) = app.ui.pill_keys {
                    // Keep the opener's keyboard focus until it is handed to a card control.
                    ui.interact(Rect::NOTHING, pill_row_id(index), Sense::focusable_noninteractive());
                }
                ui.set_min_height(card_rect.height() - pad * 2.0);
                ui.set_max_height(card_rect.height() - pad * 2.0);
                if narrow_card {
                    ui.add(egui::Label::new(egui::RichText::new(hird_core::agents::RELATED_AGENTS)
                        .font(ux::font(text::ROW_TITLE)).color(p.text)).truncate());
                    let dock = quiet_button(ui, &p, hird_core::agents::DOCK, "agents.dock-button").on_hover_text("Pin to the side");
                    if std::mem::take(&mut app.ui.card_focus_dock) { dock.request_focus(); }
                    any_focus |= dock.has_focus();
                    if dock.clicked() {
                        app.ui.compact_agents_open = None;
                        app.ui.floating_agents_open = false;
                        actions.push(Action::Panel(PanelInput::Dock));
                    }
                } else {
                    ui.horizontal(|ui| {
                    ui.set_min_height(rowm::ONE);
                    // The grip in the leading slot (at the content edge, 20 from the card's), the
                    // title after it.
                    ui.add_space(CARD_ROW_INSET + rowm::PAD_X);
                    ui.spacing_mut().item_spacing.x = rowm::GAP;
                    if compact.is_none() {
                        let (grip, drag) = ui.allocate_exact_size(vec2(rowm::SLOT, rowm::ONE), Sense::drag());
                        let drag = drag.on_hover_cursor(egui::CursorIcon::ResizeVertical).on_hover_text(hird_core::agents::MOVE);
                        let ink = if drag.hovered() || drag.dragged() { p.text } else { p.text2 };
                        for y in [-3.0, 0.0, 3.0] {
                            let center = grip.center() + vec2(0.0, y);
                            ui.painter().hline((center.x - 4.0)..=(center.x + 4.0), center.y, Stroke::new(1.0, ink));
                        }
                        if drag.drag_started() {
                            app.ui.pill_drag = Some(app.ui.pill_position);
                            app.ui.hover.close();
                            actions.push(Action::Panel(PanelInput::Leave));
                            ctx.request_repaint();
                        }
                    }
                    let t = ux_side::galley(ui, hird_core::agents::RELATED_AGENTS, ux::font(text::ROW_TITLE), p.text);
                    let (tr, _) = ui.allocate_exact_size(t.size(), Sense::hover());
                    ui.painter().galley(tr.min, t, p.text);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        ui.add_space(CARD_ROW_INSET);
                        let d = quiet_button(ui, &p, hird_core::agents::DOCK, "agents.dock-button").on_hover_text("Pin to the side");
                        if std::mem::take(&mut app.ui.card_focus_dock) {
                            d.request_focus();
                        }
                        any_focus |= d.has_focus();
                        if d.clicked() {
                            app.ui.compact_agents_open = None;
                            app.ui.floating_agents_open = false;
                            actions.push(Action::Panel(PanelInput::Dock));
                        }
                        });
                    });
                }
                ui.add_space(space::XS);
                // Hover replaces the rail immediately, before egui's tooltip delay.
                if compact.is_none() && totals.total > 0 {
                    ui.label(egui::RichText::new(&summary).font(ux::font(text::CAPTION)).color(p.text2));
                    ui.add_space(space::XS);
                }
                if let Some(b) = &panel.budget {
                    // Its caption lines at the content edge.
                    any_focus |= ui.horizontal(|ui| {
                        ui.add_space(CARD_ROW_INSET + rowm::PAD_X);
                        ui.vertical(|ui| budget_block(ui, &p, b, now, false, &mut open_budget_menu, actions)).inner
                    }).inner;
                    ui.add_space(space::XS);
                }
                if plan_extra > 0.0 || all.iter().flat_map(|(_, rows)| rows).any(|r|r.key.is_some() && r.display.unseen) {
                    ui.horizontal_wrapped(|ui| {
                        any_focus |= mark_all_as_read(ui, &p, all.iter().flat_map(|(_, rows)| rows.iter().copied()), actions);
                        plan_button(ui, app, false);
                    });
                }
                // The list uses the shared relation order and scrolls when taller than the card (D168).
                // Allow an entire row (including its focus ring) to fit even
                // when the floating card's viewport is rounded to screen pixels.
                let min_list_height = CARD_ROW + 2.0;
                let list_top = ui.cursor().top();
                let base_bottom = card_rect.top() + base.height();
                let rest = (base_bottom - CARD_PAD - space::XS - list_top).max(min_list_height);
                egui::ScrollArea::vertical().id_salt("agents-card").max_height(rest).min_scrolled_height(rest).auto_shrink([false, true]).scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden).show(ui, |ui| {
                    for (heading, rows) in &all {
                        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), CARD_HEAD), Sense::hover());
                        let painted = ux_side::caption_label(ui, &p, r.shrink2(vec2(CARD_ROW_INSET, 0.0)), heading);
                        ux_side::record_visible(ui, format!("agents.section.{}", section_id(heading)), ux_side::passive(painted));
                        for &row in rows {
                            let (outer, _) = ui.allocate_exact_size(vec2(ui.available_width(), CARD_ROW), Sense::hover());
                            let r = outer.shrink2(vec2(CARD_ROW_INSET, 0.0));
                            let resp = agent_row_at(ui, app, row, r, now, "card", actions);
                            if to_hidden && first_hidden.is_some_and(|hidden| {
                                std::ptr::eq(hidden, row) || (row.key.is_some() && row.key == hidden.key)
                            }) {
                                // Opened from "more": the first agent the pill hides at the top.
                                ui.scroll_to_rect(r.expand2(vec2(0.0, space::XS)), Some(egui::Align::TOP));
                                to_hidden = false;
                            }
                            any_focus |= resp.has_focus();
                            if resp.contains_pointer() {
                                hovered = row.open_key().cloned();
                            }
                        }
                    }
                    // The last row must be revealable even when a fractional
                    // viewport bottom is rounded differently from child rows.
                    ui.add_space(2.0);
                });
                if let Some(view) = &telemetry {
                    ui.add_space(space::XS);
                    resources::card_detail(ui, &p, view, detail_width, resource_limit);
                }
            } else {
                ui.vertical_centered(|ui| {
                    if spent {
                        // The budget, on the pill too (D164): its card has Continue.
                        widgets::mark(ui, &p, Mark::Paused, BUDGET_H).on_hover_text(hird_core::agents::BUDGET_PILL_TIP);
                    }
                    let mut icon = 0;
                    // Back on the pill by Esc: Enter or Down opens the card at its Dock (taken
                    // here, before the icon would read Enter as a click).
                    let reopen = app.ui.pill_quiet.is_some()
                        && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter) | i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown));
                    let mut quiet_focused = false;
                    // A parent may take the only slot. Keep one total even then.
                    let header = pl.clusters.iter().position(|c| c.relation == Relation::Workers).unwrap_or(0);
                    for (i, c) in pl.clusters.iter().enumerate() {
                        if i > 0 {
                            hairline(ui, &p);
                        }
                        let (r, resp) = ui.allocate_exact_size(vec2(32.0, GLYPH_H), Sense::hover());
                        if i == header {
                            let count = ui.painter().layout_no_wrap(totals.alive.to_string(), theme::bold(PILL_COUNT), p.text);
                            relation_glyph(ui.painter(), r.center() - vec2(count.size().x / 2.0 + 1.0, 0.0), c.relation, &p);
                            ui.painter().galley(r.center() + vec2(8.0, 0.0) - count.size() / 2.0, count, p.text);
                            resp.on_hover_text(format!("{}\n{summary}", c.relation.heading()));
                        } else {
                            relation_glyph(ui.painter(), r.center(), c.relation, &p);
                            resp.on_hover_text(c.relation.heading());
                        }
                        for row in &c.rows {
                            let (_, r) = ui.allocate_space(vec2(CELL, PILL_ROW));
                            let resp = ui.interact(r, pill_row_id(icon), Sense::click());
                            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, row.key.is_some(), &row.title));
                            let unseen = hird_core::agents::pill_unseen(&app.client.state, row);
                            #[cfg(feature = "desktop")]
                            ui.ctx().accesskit_node_builder(resp.id, |node| {
                                let description = if unseen {
                                    format!("{} · Unseen activity", row.display.mark.word())
                                } else {
                                    row.display.mark.word().to_owned()
                                };
                                node.set_description(description);
                            });
                            if app.ui.pill_focus == Some(icon) {
                                app.ui.pill_focus = None;
                                resp.request_focus();
                            }
                            let quiet = app.ui.pill_quiet == Some(icon);
                            if resp.has_focus() && quiet && !reopen {
                                // Returned here by Esc: the card stays closed.
                                quiet_focused = true;
                            } else if resp.has_focus() {
                                // The keyboard is on the pill (its card opens on focus).
                                app.ui.pill_keys = Some(icon);
                                any_focus = true;
                                if quiet {
                                    app.ui.pill_quiet = None;
                                    app.ui.card_focus_dock = true;
                                }
                            }
                            ux_side::record_visible(ui, format!("agents.pill.row.{icon}"), Painted { visual: r, hit: r, text: None });
                            icon += 1;
                            harness_icon(ui.painter(), r.center(), PILL_ICON, row, unseen, &p);
                            if let Some(f) = row.flow {
                                arrow(ui.painter(), pos2(r.right() - 5.0, r.top() + 8.0), f, &p);
                            }
                            if resp.clicked()
                                && let Some(k) = &row.key
                            {
                                actions.push(Action::Open(k.clone()));
                            }
                        }
                    }
                    if !quiet_focused && app.ui.pill_focus.is_none() {
                        app.ui.pill_quiet = None;
                    }
                    if pl.more.hidden > 0 {
                        if !pl.clusters.is_empty() {
                            hairline(ui, &p);
                        }
                        let (r, resp) = ui.allocate_exact_size(vec2(CELL, PILL_ROW), Sense::click());
                        let tip = format!("{summary}\n{} hidden agents · {} need you · {} unread", pl.more.hidden, pl.more.needs_you, pl.more.unseen);
                        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &tip));
                        if resp.has_focus() { ux::focus_ring(ui.painter(), r, p.focus); }
                        if resp.on_hover_text(tip).clicked() {
                            app.ui.card_to_hidden = true;
                            app.ui.floating_agents_open = true;
                            app.ui.card_focus_dock = true;
                            ctx.request_repaint();
                        }
                        more_item(ui.painter(), r, &pl.more, &p);
                        more_rect = Some(r);
                    }
                    if plan_extra > 0.0 {
                        hairline(ui, &p);
                        plan_button(ui, app, true);
                    }
                    if let Some(view) = &telemetry { hairline(ui, &p); resources::rail(ui, &p, view); }
                });
            }
        });
    });
    let id = if compact.is_some() { "agents.compact.card" } else if card { "agents.floating.card" } else { "agents.floating.pill" };
    let policy = if card { crate::anchors::OverlayPolicy::Transient } else { crate::anchors::OverlayPolicy::Clear };
    let surface = if card { resp.response.rect } else { resp.response.rect.intersect(thread) };
    crate::anchors::surface(ctx, resp.response.layer_id, id, "agents", surface, policy);
    if compact.is_none() {
        crate::anchors::record_visible(ctx, ctx.content_rect(), id, crate::anchors::Anchor {
            visual: surface, hit: None, text: None,
        });
    }
    app.p = base_p;
    app.ui.card_to_hidden = to_hidden;
    if let Some(trigger) = compact {
        let area = resp.response.rect;
        crate::anchors::record_visible(ctx, ctx.content_rect(), "agents.compact.card", crate::anchors::Anchor { visual: area, hit: None, text: None });
        let inside = resp.response.container_contains_pointer() && ctx.input(|i| i.focused);
        dock_hover(app, ctx, inside, hovered);
        let escape = app.ui.commander.is_none() && !crate::ux_dialog::any_open(ctx)
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        let away = !egui::Popup::is_any_open(ctx) && ctx.input(|i| {
            i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|pt| !area.contains(pt) && !trigger.rect.contains(pt))
        });
        if escape || away {
            app.ui.compact_agents_open = None;
            if app.ui.panel == PanelMode::Card {
                actions.push(Action::Panel(PanelInput::Leave));
            }
            if escape {
                trigger.request_focus();
            }
            ctx.request_repaint();
        }
        return;
    }
    if app.ui.floating_agents_open {
        let escape = !crate::ux_dialog::any_open(ctx) && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        let away = !egui::Popup::is_any_open(ctx) && ctx.input(|i| {
            i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|pt| !resp.response.rect.contains(pt))
        });
        if escape || away {
            app.ui.floating_agents_open = false;
            if app.ui.panel == PanelMode::Card {
                actions.push(Action::Panel(PanelInput::Leave));
            }
            if escape {
                app.ui.hover.close();
                app.ui.pill_focus = Some(0);
                app.ui.pill_quiet = Some(0);
            }
            ctx.request_repaint();
        }
        return;
    }
    if card {
        // From the pill by keyboard: the card holds the keys until a control in it has them.
        let opener = app.ui.pill_keys.map(pill_row_id);
        let focused_elsewhere = !any_focus && ctx.memory(|m| m.focused().is_some_and(|id| Some(id) != opener));
        if any_focus || focused_elsewhere {
            if any_focus && let Some(i) = app.ui.pill_keys.take() {
                app.ui.card_keys = Some(i);
            }
            if focused_elsewhere {
                app.ui.pill_keys = None;
                app.ui.card_keys = None;
            }
        }
        if app.ui.pill_keys.is_some() && !crate::ux_dialog::any_open(ctx) {
            any_focus = true;
            let n = egui::Modifiers::NONE;
            if ctx.input_mut(|i| i.consume_key(n, egui::Key::Enter) | i.consume_key(n, egui::Key::ArrowDown)) {
                app.ui.card_focus_dock = true;
                ctx.request_repaint();
            }
        }
        // Esc in the card entered by keyboard: back to the pill's icon, the card closed.
        if let Some(i) = app.ui.pill_keys.or(app.ui.card_keys)
            && !crate::ux_dialog::any_open(ctx)
            && ctx.input_mut(|inp| inp.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            app.ui.pill_keys = None;
            app.ui.card_keys = None;
            app.ui.pill_focus = Some(i);
            app.ui.pill_quiet = Some(i);
            app.ui.hover.close();
            actions.push(Action::Panel(PanelInput::Leave));
            ctx.request_repaint();
            any_focus = false;
        }
    } else if app.ui.pill_focus.is_none() && !any_focus {
        app.ui.pill_keys = None;
    }
    if !card {
        app.ui.pill_icons = pl.icons();
        app.ui.pill_more = more_rect;
    }
    if app.ui.pill_wait_for_exit && !ctx.pointer_hover_pos().is_some_and(|p| strip.contains(p)) {
        app.ui.pill_wait_for_exit = false;
    }
    if app.ui.pill_drag.is_some() || app.ui.pill_wait_for_exit {
        dock_hover(app, ctx, false, None);
        return;
    }
    if app.shots.is_some() {
        return;
    }
    let inside = card && resp.response.container_contains_pointer() && ctx.input(|i| i.focused);
    dock_hover(app, ctx, inside, hovered);
    // Open and close from fixed regions and a short delay (hird_core::hover), never from the
    // area's own outline, which grows and shrinks with the state.
    let pointer = ctx.pointer_hover_pos();
    let region = |r: Rect| Region::new((r.left(), r.top()), (r.right(), r.bottom()));
    let now = ctx.input(|i| i.time);
    let step = app.ui.hover.step(pointer.map(|p| (p.x, p.y)), region(strip), region(card_rect), any_focus, now);
    if let Some(s) = step.wake_in {
        // The pending close: one scheduled repaint, not a running loop.
        ctx.request_repaint_after(std::time::Duration::from_secs_f64(s));
    }
    match (app.ui.panel, step.open) {
        (PanelMode::Pill, true) => {
            // Reached from the "more" item: the card shows the hidden agents (D168).
            app.ui.card_to_hidden = pointer.is_some_and(|q| app.ui.pill_more.is_some_and(|m| m.expand(2.0).contains(q)));
            actions.push(Action::Panel(PanelInput::Enter));
            ctx.request_repaint();
        }
        (PanelMode::Card, false) => {
            app.ui.card_to_hidden = false;
            actions.push(Action::Panel(PanelInput::Leave));
            ctx.request_repaint();
        }
        _ => {}
    }
}

/// The space between the pill's clusters, and above its "more" item (no rule: the border
/// policy).
fn hairline(ui: &mut egui::Ui, _p: &Palette) {
    ui.allocate_exact_size(vec2(CELL, SEP_H), Sense::hover());
}

/// A quiet button laid out in `ui`, recorded as `anchor`.
fn quiet_button(ui: &mut egui::Ui, p: &Palette, label: &str, anchor: &str) -> egui::Response {
    let size = ux_side::quiet_size(ui, label);
    if size.x > ui.max_rect().width() {
        let button = ux::ButtonText { variant: hird_core::design::sheet::ButtonVariant::Quiet, label, hint: None };
        let response = ux::button(ui, p, &button, true);
        ux_side::record_visible(ui, anchor, Painted::same(response.rect));
        return response;
    }
    let (r, resp) = ui.allocate_exact_size(size, Sense::click());
    let painted = ux_side::quiet(ui, p, r, ux_side::state(&resp, anchor), label);
    crate::anchors::record(ui.ctx(), anchor.to_owned(), painted);
    resp
}

/// One agent row in `rect`, painted from the shared projection
/// ([`hird_core::row_view::agent_row`]): mark · title · state word and age (`⋯` in the age's
/// place on hover or focus) / what it is doing / glyph · branch · git · workers · the pull
/// request · model · target. A click opens the agent; right-click, Shift+F10 or `⋯` its thread
/// menu (the sidebar's); the row keeps its hover fill while the menu is open (D108). The open
/// thread's own row (Siblings) is selected and inert.
pub(crate) fn agent_row_at(ui: &mut egui::Ui, app: &mut HirdApp, row: &AgentRow, rect: Rect, now: i64, salt: &str, actions: &mut Vec<Action>) -> egui::Response {
    let p = app.p;
    let link = row.open_key().cloned();
    let sense = if row.is_self || link.is_none() { Sense::hover() } else { Sense::click() };
    let id_part = link.as_ref().map_or_else(|| row.title.clone(), ToString::to_string);
    let resp = ux::interact(ui, rect, egui::Id::unique(("agent-row", salt, id_part.as_str())), sense);
    let menu_open = link.as_ref().is_some_and(|k| app.ui.menu == Some(Menu::Context(k.clone()))) && ux_side::holds_menu(salt);
    let anchor = format!("agents.row.{id_part}");
    let mut st = ux_side::state(&resp, &anchor);
    if link.is_none() || row.is_self {
        st.hovered = false;
        st.pressed = false;
    }
    st.selected = row.is_self;
    st.hovered |= menu_open;
    st.open |= menu_open;
    if let Some(k) = &link {
        app.ui.pr_visible.push(k.clone());
    }
    let badge = link.as_ref().and_then(|k| hird_core::pr::badge_of(&app.client.state, k));
    let view = hird_core::row_view::agent_row(&app.client.state, row, now);
    let painted = ux_side::view_row(ui, &p, rect, st, &view, 0);
    ux_side::record_visible(ui, anchor, painted.row);
    if let Some(key) = &row.key {
        crate::sidebar::mark_tip(ui, &app.client.state, key, &row.display, painted.lead);
    }
    if let Some(k) = &link {
        if let (Some(b), Some(r)) = (&badge, painted.pr) {
            crate::pr_ui::link(ui, app, k, b, r, painted.pr_more, salt, actions);
        }
        if !row.is_self {
            let more = ux::interact(ui, painted.more, egui::Id::unique(("agent-more", salt, k.to_string())), Sense::click());
            if more.clicked() {
                ux_side::set_menu_anchor(ui.ctx(), painted.more);
                ux_side::set_menu_owner(Some(salt));
                app.ui.toggle_menu(Menu::Context(k.clone()));
            } else if resp.clicked() {
                actions.push(Action::Open(k.clone()));
            }
            crate::sidebar::row_menu(ui, app, k, &resp, now, "sidebar.thread", salt, actions);
        }
    }
    resp
}

pub(crate) fn schedule_activity_ages<'a>(ctx: &egui::Context, app: &HirdApp, rows: impl Iterator<Item = &'a AgentRow>, now: i64) {
    if matches!(app.clock, crate::app::Clock::Story { frozen: true, .. }) {
        return;
    }
    let next = rows.filter(|row| row.updated != 0).map(|row| {
        let elapsed = now.saturating_sub(row.updated);
        if elapsed < 60 {
            60 - elapsed
        } else {
            let unit = if elapsed < 3600 { 60 } else if elapsed < 86_400 { 3600 } else { 86_400 };
            unit - elapsed % unit
        }
    }).min();
    if let Some(seconds) = next.and_then(|n| u64::try_from(n).ok()) {
        ctx.request_repaint_after(std::time::Duration::from_secs(seconds));
    }
}

/// A pill cell: an icon action's square.
const CELL: f32 = 32.0;
const PILL_ICON: f32 = 22.0;
const PILL_ROW: f32 = 32.0;
/// The pill's inner padding.
const PILL_PAD: f32 = (PILL_W - CELL) / 2.0;
const PILL_W: f32 = hird_core::agents::PILL_WIDTH;
/// The room the floating pill keeps at a chat column's right edge beside the side pane, so
/// text never runs under it (docs/12-files.md#where-the-pane-sits).
pub(crate) const PILL_GUTTER: f32 = hird_core::design::shell::PILL_GUTTER;
const _: () = assert!(PILL_GUTTER == PILL_W + 12.0 + 8.0, "the pill, its margin and 8");
const CARD_ROW: f32 = rowm::THREE;
/// A relation's heading in the card: a caption row.
const CARD_HEAD: f32 = rowm::ONE;
/// The card's padding (a menu's), and its rows' further inset: 8 from the card's edge, as in
/// the dock, so their content is at 20.
const CARD_PAD: f32 = hird_core::design::menu::PAD;
const CARD_ROW_INSET: f32 = rowm::INSET - CARD_PAD;
/// The card's title line, the gap under it, and its padding.
const CARD_CHROME: f32 = rowm::ONE + space::XS + CARD_PAD * 2.0;

/// The pill's strip and the card's region, from the layout alone: both share the thread's
/// right edge (less a 12 pt margin) and are centred on the same line.
fn floating_regions(thread: Rect, pill_h: f32, card_h: f32, fraction: f32) -> (Rect, Rect) {
    let right = thread.right() - PILL_RIGHT;
    let cy = thread.center().y + pill_offset(thread.height(), pill_h, fraction);
    let card_h = card_h.min((thread.height() - 2.0 * CARD_MARGIN).max(1.0));
    let card_y = thread.center().y + card_offset(thread.height(), card_h, cy - thread.center().y);
    let strip = Rect::from_min_max(pos2(right - PILL_W, cy - pill_h / 2.0), pos2(right, cy + pill_h / 2.0));
    let card = Rect::from_min_max(pos2(right - CARD_W, card_y - card_h / 2.0), pos2(right, card_y + card_h / 2.0));
    (strip, card)
}

/// Grow at the bottom so the controls stay put, shifting up only when the window edge
/// would otherwise hide the new content.
fn grow_card(base: Rect, window: Rect, extra: f32) -> Rect {
    let height = base.height() + extra;
    let top = base.top().min(window.bottom() - height).max(window.top());
    Rect::from_min_size(pos2(base.left(), top), vec2(base.width(), height))
}

/// The budget in the card and the docked panel (P352): both limits — "41 of 100 agent turns",
/// "14 h since you acted (limit 12 h)", whose right-click menu sets or extends the time limit —
/// and, when it has run out, which limit did with **Continue** (D164). Whether it holds focus.
fn budget_block(ui: &mut egui::Ui, p: &Palette, b: &BudgetLine, now: i64, docked: bool, open_menu: &mut bool, actions: &mut Vec<Action>) -> bool {
    // Each line exactly BUDGET_H tall: the card's height is laid out from it (budget_extra).
    ui.scope(|ui| {
        ui.spacing_mut().interact_size.y = BUDGET_H;
        budget_lines(ui, p, b, now, docked, open_menu, actions)
    })
    .inner
}

fn budget_lines(ui: &mut egui::Ui, p: &Palette, b: &BudgetLine, now: i64, docked: bool, open_menu: &mut bool, actions: &mut Vec<Action>) -> bool {
    if let Some(secs) = b.next_change(now) {
        ui.ctx().request_repaint_after(std::time::Duration::from_secs(secs));
    }
    // The limit that ran out in the needs-you colour, the other one quiet.
    let ran_out = b.ran_out();
    let reached = |limit: RanOut| ran_out.is_some_and(|r| r == limit || r == RanOut::Unknown);
    let font = theme::ui(size::SMALL);
    let mut focus = false;
    ui.horizontal(|ui| {
        if reached(RanOut::Turns) {
            crate::ux::status_glyph(ui, hird_core::design::icon::PAUSED, p.needs, text::CAPTION.line);
        }
        ui.add(egui::Label::new(egui::RichText::new(b.turns_text()).font(font.clone()).color(p.text2)).truncate().selectable(false));
    });
    let menu = b.time_menu(now);
    let title = b.time_text(now);
    let slot = if reached(RanOut::Time) { rowm::SLOT + space::S } else { 0.0 };
    let width = (ux_side::width(ui, &title, font) + space::S + slot).min(ui.available_width()).max(0.0);
    let (_, rect) = ui.allocate_space(vec2(width, rowm::ONE));
    let trigger = ui.interact(rect, ui.scope_id().with("budget-time"), Sense::click());
    let st = ux_side::state(&trigger, "agents.budget.time");
    crate::ux::row_back(ui.painter(), p, rect, st);
    crate::ux::row_front(ui.painter(), p, rect, st);
    if reached(RanOut::Time) {
        crate::ux::glyph(ui.painter(), pos2(rect.left() + rowm::SLOT / 2.0, rect.center().y), rowm::ICON, hird_core::design::icon::PAUSED, p.needs);
    }
    let g = ux_side::elided(ui, &title, &crate::ux::font(text::CAPTION), p.text2, rect.width() - slot);
    let label = ux_side::put(ui.painter(), g, rect.left() + slot, rect.top(), rowm::ONE, p.text2);
    ux_side::record_visible(ui, "agents.budget.time", Painted { visual: rect, hit: rect, text: Some(label) });
    trigger.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &title));
    focus |= trigger.has_focus();
    focus |= time_limit_menu(ui, &trigger.on_hover_text(menu.title), p, b, &menu, now, std::mem::take(open_menu), actions);
    if let Some(reached) = b.reached() {
        use hird_core::design::icon;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = space::S;
            if docked {
                crate::ux::status_glyph(ui, icon::PAUSED, p.needs, rowm::ONE);
            }
            ui.label(egui::RichText::new(format!("{reached} ·")).font(crate::ux::font(text::CAPTION)).color(p.text2));
            let r = quiet_button(ui, p, hird_core::agents::CONTINUE, "agents.budget.continue")
                .on_hover_text(hird_core::agents::CONTINUE_HINT);
            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, hird_core::agents::CONTINUE));
            focus |= r.has_focus();
            if r.clicked() {
                actions.push(Action::ContinueBudget(b.root.clone()));
            }
        });
    }
    focus
}

/// The time limit menu changes the allowance without resuming the orchestration.
#[allow(clippy::too_many_arguments, reason = "the popup binds the trigger to the root and its current clock")]
fn time_limit_menu(ui: &egui::Ui, trigger: &egui::Response, p: &Palette, b: &BudgetLine, menu: &hird_core::agents::TimeLimitMenu, now: i64, open: bool, actions: &mut Vec<Action>) -> bool {
    use crate::ux::{self, ButtonText};
    use crate::ux_side::{Entry, MenuRow};
    use hird_core::design::{control, menu as dm, sheet::ButtonVariant::Quiet};
    let id = egui::Popup::default_response_id(trigger);
    let keyboard = trigger.has_focus()
        && ui.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, egui::Key::F10));
    let anchor_id = id.with("pointer");
    if open || trigger.clicked() || trigger.secondary_clicked() || keyboard {
        let pointer = trigger.secondary_clicked().then(|| ux_side::opened_at(trigger));
        ui.data_mut(|d| d.insert_temp(anchor_id, pointer));
        egui::Popup::open_id(ui.ctx(), id);
    }
    let anchor = ui.data(|d| d.get_temp::<Option<Rect>>(anchor_id)).flatten().unwrap_or(trigger.rect);
    let popup = ux_side::popup(egui::Popup::from_response(trigger))
        .kind(egui::PopupKind::Menu)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .open_memory(None);
    ux_side::placed(popup, anchor).show_surface("agents", |ui| {
        let mut entries = vec![
            Entry::Scope("agents.budget.time".into()),
            Entry::Section { id: "limit".into(), label: menu.title.into() },
        ];
        if let Some(why) = menu.unavailable {
            entries.push(Entry::Item(MenuRow { disabled: true, reason: Some(why.into()), ..MenuRow::new(menu.title).id("agents.budget.unavailable") }));
            entries.push(Entry::Width(dm::WIDTH));
            ux_side::menu_body(ui, p, id.with("rows"), &entries, dm::WIDTH, trigger.id);
            return;
        }
        entries.extend(menu.choices.iter().enumerate().map(|(i, choice)| {
            Entry::Item(MenuRow::new(&choice.label).trailing(&choice.detail).id(format!("agents.budget.choice.{i}")))
        }));
        let height = ux_side::menu_rows_height(&entries) + 2.0 * dm::PAD + space::S + control::HEIGHT;
        let (rect, _) = ui.allocate_exact_size(vec2(dm::WIDTH, height), Sense::hover());
        ux::popup_surface(ui.painter(), p, rect);
        ux_side::record_visible(ui, "menu.surface.agents.budget.time", crate::anchors::Anchor { visual: rect, hit: None, text: None });
        let inner = rect.shrink(dm::PAD);
        let p = p.on_raised();
        let dismiss = |ui: &mut egui::Ui| {
            ui.close();
            ui.memory_mut(|m| m.request_focus(trigger.id));
        };
        ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
                dismiss(ui);
                return;
            }
            let field = id.with("hours");
            let add = id.with("add");
            let add_key = ui.memory(|m| m.has_focus(add))
                && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter) || i.consume_key(egui::Modifiers::NONE, egui::Key::Space));
            if let Some(i) = ux_side::menu_list(ui, &p, id.with("rows"), &entries, inner.width(), trigger.id)
                && let Some(choice) = i.checked_sub(2).and_then(|i| menu.choices.get(i))
            {
                actions.push(Action::SetTimeLimit(b.root.clone(), choice.wall_clock_secs));
                dismiss(ui);
                return;
            }
            ui.add_space(space::S);
            let mut hours = ui.data(|d| d.get_temp::<String>(field)).unwrap_or_else(|| "2".into());
            let value = hours.trim().parse::<u32>().ok().filter(|h| (1..=10_000).contains(h));
            let spec = ButtonText { variant: Quiet, label: hird_core::agents::ADD_HOURS, hint: None };
            let size = ux::button_size(ui, &spec);
            let (bounds, _) = ui.allocate_exact_size(vec2(inner.width(), control::HEIGHT), Sense::hover());
            let button = Rect::from_min_size(pos2(bounds.right() - size.x, bounds.top()), size);
            let field_rect = bounds.with_max_x(button.left() - space::S);
            let st = Interaction { invalid: value.is_none(), ..Default::default() };
            let edit = crate::ux_dialog::edit_text(ui, &p, field_rect, field, &mut hours, hird_core::agents::HOURS, 1, st);
            edit.widget_info(|| egui::WidgetInfo::text_edit(true, &hours, &hours, hird_core::agents::HOURS));
            ux_side::record_visible(ui, "agents.budget.hours", crate::anchors::Anchor { visual: field_rect, hit: Some(edit.rect), text: None });
            let enabled = value.is_some();
            let submit = ui.interact(button, add, if enabled { Sense::click() } else { Sense::hover() });
            submit.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, spec.label));
            let painted = ux::paint_button(ui, &p, button, Interaction { disabled: !enabled, ..ux::interaction(&submit) }, &spec);
            ux_side::record_visible(ui, "agents.budget.add", crate::anchors::Anchor { visual: button, hit: value.map(|_| button), text: painted.text });
            if (submit.clicked() || add_key) && let Some(hours) = value {
                actions.push(Action::SetTimeLimit(b.root.clone(), Some(b.added(now, hours))));
                dismiss(ui);
            }
            ui.data_mut(|d| d.insert_temp(field, hours));
        });
    }).is_some()
}

fn mark_all_as_read<'a>(ui: &mut egui::Ui, p: &Palette, rows: impl Iterator<Item = &'a AgentRow>, actions: &mut Vec<Action>) -> bool {
    let unseen: Vec<_> = rows.filter(|row| row.display.unseen).filter_map(|row| row.key.as_ref()).collect();
    if unseen.is_empty() {
        return false;
    }
    let button = quiet_button(ui, p, hird_core::agents::MARK_READ, "agents.mark-read");
    if button.clicked() {
        actions.push(Action::MarkRead(unseen.into_iter().cloned().collect()));
    }
    button.has_focus()
}

/// Docked (spec-shell §6), in the whole of `ui`'s rect: the header row (40) with "Related
/// agents" at 20 and Undock right, in the tab order; Mark all as read; the budget's caption
/// lines; then the sections — Spawned by first, Siblings, Workers n, In contact with n — each a
/// caption row over its 68 rows, the quiet ones behind `Show 12 inactive agents` ↔ `Show
/// fewer`. Scrolls as one list with the painted scrollbar. Returns the row under the pointer.
pub(crate) fn docked(ui: &mut egui::Ui, app: &mut HirdApp, panel: &AgentsPanel, actions: &mut Vec<Action>) -> Option<hird_core::ThreadKey> {
    let p = app.p;
    let now = app.now();
    schedule_activity_ages(ui.ctx(), app, panel.all().chain(&panel.siblings), now);
    let area = ui.max_rect();
    let inset = rowm::INSET;
    let content_x = area.left() + inset + rowm::PAD_X;
    // The header row.
    let head = Rect::from_min_size(area.min, vec2(area.width(), hird_core::design::shell::TITLEBAR));
    let tg = ux_side::galley(ui, hird_core::agents::RELATED_AGENTS, ux::font(text::SECTION), p.text);
    let tr = ux_side::put(ui.painter(), tg, content_x, head.center().y - text::SECTION.line / 2.0, text::SECTION.line, p.text);
    crate::anchors::record(ui.ctx(), "agents.title", ux_side::passive(Painted { visual: tr, hit: tr, text: Some(tr) }));
    let size = ux_side::quiet_size(ui, hird_core::agents::UNDOCK);
    let ur = Rect::from_min_size(pos2(head.right() - inset - size.x, head.center().y - size.y / 2.0), size);
    let resp = ui.interact(ur, egui::Id::unique("agents-undock"), Sense::click()).on_hover_text(hird_core::agents::UNDOCK_TIP);
    let painted = ux_side::quiet(ui, &p, ur, ux_side::state(&resp, "agents.undock"), hird_core::agents::UNDOCK);
    crate::anchors::record(ui.ctx(), "agents.undock", painted);
    if resp.clicked() {
        actions.push(Action::Panel(PanelInput::Undock));
    }
    let mut y = head.bottom();
    // Reserve the complete action row, including its hover surface, above the budget.
    let unread: Vec<hird_core::ThreadKey> = panel.all().chain(&panel.siblings).filter(|r| r.display.unseen).filter_map(|r| r.key.clone()).collect();
    let budget_right = area.right() - inset - rowm::PAD_X;
    if !unread.is_empty() {
        let label = hird_core::agents::MARK_READ;
        let size = ux_side::small_size(ui, label);
        let r = Rect::from_min_size(pos2(area.right() - inset - size.x, y), size);
        let resp = ui.interact(r, egui::Id::unique("agents-mark-read"), Sense::click());
        let painted = ux_side::small_button(ui, &p, r, ux_side::state(&resp, "agents.mark-read"), label);
        crate::anchors::record(ui.ctx(), "agents.mark-read", painted);
        if resp.clicked() {
            actions.push(Action::MarkRead(unread));
        }
        y = r.bottom() + space::XS;
    }
    if let Some(b) = &panel.budget {
        // One or two caption lines at the content edge; truncated, so a narrow panel never
        // grows past its edge (D115).
        let r = Rect::from_min_max(pos2(content_x, y), pos2(budget_right, area.bottom()));
        let mut open = std::mem::take(&mut app.ui.open_budget_menu);
        let used = ui.scope_builder(egui::UiBuilder::new().max_rect(r), |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            budget_block(ui, &p, b, now, true, &mut open, actions);
        }).response.rect;
        y = used.bottom();
    }
    if plan_revision(app).is_some() {
        let r = Rect::from_min_max(pos2(content_x, y), area.max);
        let shown = ui.scope_builder(egui::UiBuilder::new().max_rect(r), |ui| plan_button(ui, app, false));
        y = shown.response.rect.bottom();
    }
    let telemetry = app.client.state.selected_thread().map(|key| telemetry_view(app,key));
    // Match the bottom gutter to the two sides; the footer still grows upward.
    let bounds = area.shrink(inset).with_min_y(y);
    let footer_top = telemetry.as_ref().map_or(bounds.bottom(), |view|
        resources::footer(ui, &p, view, bounds, CARD_ROW + CARD_HEAD, "agents.dock.resources"));
    let list = Rect::from_min_max(pos2(area.left(), y), pos2(area.right(), footer_top));
    let groups = docked_clusters(panel);
    let mut hovered = None;
    let mut first = true;
    let mut parent_open = None;
    let shown = ui.scope_builder(egui::UiBuilder::new().max_rect(list).id_salt("agents-docked-list"), |ui| {
        ui.set_clip_rect(list);
        let mut sa = egui::ScrollArea::vertical().id_salt("agents-docked").auto_shrink([false, false]).scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden);
        if let Some(v) = ux_side::take_scroll(ui.ctx(), "agents.scroll") {
            sa = sa.vertical_scroll_offset(v);
        }
        sa.show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let w = ui.available_width();
            let section = |ui: &mut egui::Ui, label: &str, id: &str, first: &mut bool| {
                if !*first {
                    ui.add_space(space::S);
                }
                *first = false;
                let (r, _) = ui.allocate_exact_size(vec2(w, rowm::ONE), Sense::hover());
                let painted = ux_side::caption_label(ui, &p, r.shrink2(vec2(inset, 0.0)), label);
                ux_side::record_visible(ui, format!("agents.section.{id}"), ux_side::passive(painted));
            };
            let mut rows = |ui: &mut egui::Ui, app: &mut HirdApp, list: &[&AgentRow], hovered: &mut Option<hird_core::ThreadKey>| {
                for row in list {
                    // Inset 8 from the panel's edges: the content at 20, with the labels.
                    let (outer, _) = ui.allocate_exact_size(vec2(w, rowm::THREE), Sense::hover());
                    let resp = agent_row_at(ui, app, row, outer.shrink2(vec2(inset, 0.0)), now, "dock", actions);
                    if resp.contains_pointer() {
                        *hovered = row.open_key().cloned();
                    }
                }
            };
            // Spawned by: one caption row at the top — "Spawned by you", or "Spawned by" and
            // the parent as a link — and the root's line when the root is not the parent. 8
            // above it, as above every section.
            first = false;
            ui.add_space(space::S);
            let sb = hird_core::row_view::spawned_by(panel);
            let (r, _) = ui.allocate_exact_size(vec2(w, rowm::ONE), Sense::hover());
            let painted = ux_side::caption_label(ui, &p, r.shrink2(vec2(inset, 0.0)), &sb.text);
            ux_side::record_visible(ui, "agents.section.spawned-by", ux_side::passive(painted));
            if let (Some(title), Some(t)) = (&sb.link, painted.text) {
                let room = r.right() - inset - rowm::PAD_X - t.right() - space::XS;
                let g = ux_side::elided(ui, title, &ux::font(hird_core::design::Type { bold: true, ..text::CAPTION }), p.text, room);
                let lr = ux_side::put(ui.painter(), g, t.right() + space::XS, r.top(), r.height(), p.text);
                let resp = ui.interact(lr, egui::Id::unique("agents-spawned-by"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
                let st = ux_side::state(&resp, "agents.spawned-by.link");
                if st.hovered {
                    ui.painter().hline(lr.x_range(), lr.bottom() - 1.0, Stroke::new(1.0, p.text));
                }
                if st.focused {
                    ux::focus_ring(ui.painter(), lr.expand(space::HAIR * 2.0), p.focus);
                }
                crate::anchors::record(ui.ctx(), "agents.spawned-by.link", Painted { visual: lr, hit: lr, text: Some(lr) });
                if resp.clicked() {
                    parent_open.clone_from(&sb.key);
                }
                if resp.contains_pointer() {
                    hovered = sb.key.clone();
                }
            }
            if let Some(root) = &sb.root {
                caption_line(ui, &p, w, root);
            }
            let mut dock_rows = |ui: &mut egui::Ui, app: &mut HirdApp, list: &[&AgentRow], id: &str, relation: Option<Relation>, hovered: &mut Option<hird_core::ThreadKey>| {
                fn fold_open(app: &mut HirdApp, relation: Option<Relation>) -> &mut bool {
                    match relation {
                        Some(relation) => &mut app.ui.dock_folds_open[relation as usize],
                        None => &mut app.ui.dock_siblings_open,
                    }
                }
                for entry in docked_entries(list) {
                    match entry {
                        DockEntry::Row(row) => rows(ui, app, &[row], hovered),
                        DockEntry::Fold { rows: quiet, word } => {
                            let open = *fold_open(app, relation);
                            if open {
                                rows(ui, app, &quiet, hovered);
                            }
                            let label = if open { hird_core::agents::SHOW_FEWER.to_owned() } else {
                                hird_core::agents::fold_label(quiet.len(), if relation.is_none() { "inactive" } else { word })
                            };
                            let (_, outer) = ui.allocate_space(vec2(w, rowm::ONE));
                            let r = outer.shrink2(vec2(inset, 0.0));
                            let anchor = format!("agents.fold.{id}");
                            let resp = ux::interact(ui, r, egui::Id::unique(&anchor), Sense::click());
                            let mut st = ux_side::state(&resp, &anchor);
                            st.open = open;
                            let painted = ux::disclosure_line(ui, &p, r, st, &label);
                            crate::anchors::record(ui.ctx(), anchor, painted);
                            resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, open, &label));
                            if std::mem::take(&mut app.ui.dock_to_fold) {
                                resp.scroll_to_me(Some(egui::Align::BOTTOM));
                            }
                            if resp.clicked() {
                                *fold_open(app, relation) = !open;
                            }
                        }
                    }
                }
            };
            let siblings = sibling_rows(panel);
            if !siblings.is_empty() {
                section(ui, hird_core::agents::SIBLINGS, "siblings", &mut first);
                dock_rows(ui, app, &siblings, "siblings", None, &mut hovered);
            }
            for c in groups.iter().filter(|g| g.relation != Relation::SpawnedBy) {
                let count = if c.relation == Relation::Workers { panel.direct_workers } else { c.rows.len() };
                let id = match c.relation {
                    Relation::Workers => "workers",
                    Relation::InContact => "in-contact",
                    Relation::SpawnedBy => "spawned-by",
                };
                section(ui, &hird_core::agents::section_heading(c.relation, count), id, &mut first);
                dock_rows(ui, app, &c.rows, id, Some(c.relation), &mut hovered);
            }
            ui.add_space(space::S);
        })
    }).inner;
    ux_side::scrollbar(ui, &p, list, &shown, "agents.scroll");
    if let Some(k) = parent_open {
        actions.push(Action::Open(k));
    }
    hovered
}

/// A section's anchor id: `spawned-by`, `siblings`, `workers`, `in-contact`.
fn section_id(heading: &str) -> String {
    match heading {
        "In contact with" => "in-contact".to_owned(),
        other => other.to_lowercase().replace(' ', "-"),
    }
}

/// A caption line at the content edge (16): "root: …", "started by you".
fn caption_line(ui: &mut egui::Ui, p: &Palette, w: f32, s: &str) {
    let (r, _) = ui.allocate_exact_size(vec2(w, text::CAPTION.line + space::XS), Sense::hover());
    let x = r.left() + rowm::INSET + rowm::PAD_X;
    let g = ux_side::elided(ui, s, &ux::font(text::CAPTION), p.text2, r.right() - rowm::INSET - rowm::PAD_X - x);
    ux_side::put(ui.painter(), g, x, r.top(), text::CAPTION.line, p.text2);
}

#[cfg(test)]
mod hover_tests {
    use super::DockPreview;
    use hird_core::ThreadKey;

    #[test]
    fn a_touch_and_hold_arms_the_preview_at_once_and_a_pointer_waits() {
        let (owner, row) = (ThreadKey::new("t", "owner"), ThreadKey::new("t", "row"));
        let mut p = DockPreview::default();
        p.hover(Some(owner.clone()), Some(row.clone()), 10.0, false);
        assert_eq!(p.advance(10.5), None, "a pointer hovers 2 s first");
        assert_eq!(p.advance(12.0), Some(row.clone()));
        let mut p = DockPreview::default();
        p.hover(Some(owner.clone()), Some(row.clone()), 10.0, true);
        assert_eq!(p.advance(10.0), Some(row));
        assert_eq!(p.target(&owner), Some(&ThreadKey::new("t", "row")));
    }
}

#[cfg(test)]
mod tests {
    //! The real widget on a headless egui context, with the demo fleet and simulated pointer
    //! positions: the card must not flicker, and must not keep the window repainting.
    use egui::{Event, Pos2, RawInput, ViewportId, vec2};
    use hird_core::agents::agents_panel;
    use hird_core::attention::AttentionMap;

    use super::*;

    fn app(ctx: &egui::Context) -> HirdApp {
        let launch = crate::Launch {
            demo: Some(hird_core::demo::Scenario::Fleet),
            theme: crate::theme::ThemeChoice::Dark,
            shots: None,
            host_windows: false,
            #[cfg(feature = "hub")]
            attach: None,
            #[cfg(feature = "hub")]
            desk_hubs: None,
            display: crate::display::DisplayState::default(),
            shell: crate::tray::Shell::new(),
            tray: false,
            updater: crate::updater::Updater::off("tests"),
        };
        let mut app = HirdApp::from_ctx(ctx, launch);
        app.clock = crate::app::Clock::Story { base: app.now(), frozen: true };
        app
    }

    /// One frame with the pointer at `p`; returns the panel mode after it and the repaint
    /// delay egui was asked for.
    fn frame(ctx: &egui::Context, app: &mut HirdApp, thread: Rect, p: Option<Pos2>, t: f64) -> (PanelMode, std::time::Duration) {
        // An event only when the pointer moves (a frame without input is what an idle window
        // sees).
        let last: Option<Pos2> = ctx.input(|i| i.pointer.latest_pos());
        let events = match p {
            Some(p) if last != Some(p) => vec![Event::PointerMoved(p)],
            Some(_) => vec![],
            None => vec![Event::PointerGone],
        };
        event_frame(ctx, app, thread, events, t)
    }

    fn event_frame(ctx: &egui::Context, app: &mut HirdApp, thread: Rect, events: Vec<Event>, t: f64) -> (PanelMode, std::time::Duration) {
        let input = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 1000.0))), events, time: Some(t), ..Default::default() };
        let mut actions = Vec::new();
        let mut out = ctx.run_ui(input, |ui| {
            let map = AttentionMap::compute(&app.client.state);
            let key = app.client.state.selected_thread().cloned().unwrap();
            let panel = agents_panel(&app.client.state, &map, &key).unwrap();
            floating(ui.ctx(), app, thread, &panel, &mut actions);
        });
        out.textures_delta.clear();
        app.apply(actions);
        (app.ui.panel, out.viewport_output[&ViewportId::ROOT].repaint_delay)
    }

    #[test]
    fn floating_pill_draws_the_marks_from_live_index_and_view_notifications() {
        crate::anchors::enable(true);
        let ctx = egui::Context::default();
        let mut app = app(&ctx);
        crate::screenshot::live_pill_notifications(&mut app);
        let map = AttentionMap::compute(&app.client.state);
        let root = app.client.state.selected_thread().unwrap();
        let panel = agents_panel(&app.client.state, &map, root).unwrap();
        let thread = Rect::from_min_max(pos2(280.0, 40.0), pos2(1280.0, 900.0));
        let groups = docked_clusters(&panel);
        let docked: Vec<_> = groups.iter().flat_map(|cluster| &cluster.rows).copied().collect();
        let layout = pill(&panel, pill_cap_for(thread, app.ui.pill_limit));
        let rows: Vec<_> = layout.clusters.iter().flat_map(|cluster| &cluster.rows).copied().collect();
        let expectations = [
            ("live-unseen", Mark::Done, true, None),
            ("live-approval", Mark::NeedsYou, false, Some(icon::NEEDS_YOU)),
            ("live-waiting", Mark::Waiting, false, Some(icon::WAITING)),
            ("live-background", Mark::Background, false, Some(icon::BACKGROUND)),
            ("live-running", Mark::Running, false, None),
            ("live-finished", Mark::Done, false, None),
        ];
        assert_eq!((rows.len(), docked.len()), (3, 6));
        assert!(layout.more.unseen > 0);
        let mut frame = |time| ctx.run_ui(RawInput {
            screen_rect: Some(Rect::from_min_max(Pos2::ZERO, thread.max)), time: Some(time), ..Default::default()
        }, |ui| {
            crate::anchors::clear(ui.ctx());
            floating(ui.ctx(), &mut app, thread, &panel, &mut Vec::new());
        });
        for i in 0..8 {
            frame(f64::from(i) * 0.1).textures_delta.clear();
        }
        let mut paint = frame(0.9);
        paint.textures_delta.clear();
        let anchors = crate::anchors::snapshot(&ctx);
        let pill_layer = anchors["agents.floating.pill"].visual;
        let p = app.p;
        for (name, mark, unseen, corner) in expectations {
            let docked_row = docked.iter().find(|row| row.key.as_ref().unwrap().thread.as_str() == name).unwrap();
            assert_eq!((docked_row.display.mark, docked_row.display.unseen), (mark, unseen));
            let Some(index) = rows.iter().position(|row| row.key.as_ref().unwrap().thread.as_str() == name) else { continue; };
            let row = rows[index];
            assert_eq!((row.display.mark, row.display.unseen), (mark, unseen), "{name}");
            assert_eq!(docked.iter().find(|r| r.key == row.key).unwrap().display, row.display);
            let hit = anchors[&format!("agents.pill.row.{index}")].hit.unwrap();
            assert!(pill_layer.contains_rect(hit));
            let ring = paint.shapes.iter().any(|shape| match &shape.shape {
                egui::Shape::Circle(circle) => circle.center == hit.center() && circle.stroke.color == p.unseen
                    && circle.stroke.width > 0.0 && shape.clip_rect.contains_rect(circle.visual_bounding_rect()),
                _ => false,
            });
            assert_eq!(ring, unseen, "{name} unseen outline at {hit:?}");
            let running = paint.shapes.iter().any(|shape| match &shape.shape {
                egui::Shape::Path(path) if path.points.len() > 2 => path.points.iter().all(|point| {
                    ((point.distance(hit.center()) - PILL_ICON * 0.62).abs() < 0.1) && shape.clip_rect.contains(*point)
                }),
                _ => false,
            });
            assert_eq!(running, mark == Mark::Running, "{name} running arc");
            if let Some(corner) = corner {
                assert!(paint.shapes.iter().any(|shape| match &shape.shape {
                    egui::Shape::Text(text) => text.galley.text() == corner.to_string()
                        && hit.contains(text.visual_bounding_rect().center())
                        && shape.clip_rect.contains_rect(text.visual_bounding_rect()),
                    _ => false,
                }), "{name} visible corner glyph");
            }
        }
    }

    #[test]
    fn floating_card_expands_telemetry_without_taking_room_from_agents() {
        crate::anchors::enable(true);
        let ctx = egui::Context::default();
        ctx.global_style_mut(|style| style.animation_time = 0.0);
        let mut app = app(&ctx);
        let key = app.client.state.selected_thread().cloned().unwrap();
        app.client.state.hub.attached = true;
        app.client.state.hub.reconnecting = false;
        let target = app.client.state.targets.iter_mut().find(|t| t.entry.id == key.target).unwrap();
        target.telemetry = Some((std::time::Instant::now(), serde_json::from_value(serde_json::json!({
            "sampledAt": 1, "cpuKind": "psi", "cpuPressure": 10.0,
            "volumes": [
                {"paths":["/"],"total":100,"available":6},
                {"paths":["/boot"],"total":100,"available":84},
                {"paths":["/storage"],"total":100,"available":64}
            ]
        })).unwrap()));
        app.ui.panel = PanelMode::Card;
        let thread = Rect::from_min_max(pos2(280.0, 40.0), pos2(1600.0, 322.0));
        let mut run = |events| {
            let mut out = ctx.run_ui(RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 1000.0))),
                events,
                ..Default::default()
            }, |ui| {
                let map = AttentionMap::compute(&app.client.state);
                let panel = agents_panel(&app.client.state, &map, &key).unwrap();
                floating(ui.ctx(), &mut app, thread, &panel, &mut Vec::new());
            });
            out.textures_delta.clear();
            out
        };
        for _ in 0..4 { run(vec![]); }
        let output = run(vec![]);
        let anchors = crate::anchors::snapshot(&ctx);
        let closed_card = anchors["agents.floating.card"].visual;
        let closed_resources = anchors["agents.card.resources"].visual;
        let at = output.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(t) if t.galley.text() == "Show 2 more volumes" => {
                assert!(shape.clip_rect.contains_rect(t.visual_bounding_rect()));
                Some(t.pos + t.galley.size() / 2.0)
            }
            _ => None,
        }).expect("disclosure is visible even with a short chat");
        run(vec![Event::PointerMoved(at)]);
        for pressed in [true, false] {
            run(vec![Event::PointerButton {
                pos: at, button: egui::PointerButton::Primary, pressed,
                modifiers: egui::Modifiers::NONE,
            }]);
        }
        for _ in 0..4 { run(vec![]); }
        let output = run(vec![]);
        let anchors = crate::anchors::snapshot(&ctx);
        let open_card = anchors["agents.floating.card"].visual;
        let open_resources = anchors["agents.card.resources"].visual;
        assert!(open_card.height() > closed_card.height() + 50.0);
        assert!(((open_resources.top() - open_card.top()) - (closed_resources.top() - closed_card.top())).abs() < 1.0);
        assert!(open_card.bottom() > thread.bottom());
        assert!(output.shapes.iter().any(|shape| matches!(&shape.shape,
            egui::Shape::Text(t) if t.galley.text() == "/storage"
                && shape.clip_rect.contains_rect(t.visual_bounding_rect())
                && open_card.contains_rect(t.visual_bounding_rect()))));
    }

    #[test]
    fn dragging_the_grip_moves_the_compact_pill_to_both_edges() {
        let ctx = egui::Context::default();
        let mut app = app(&ctx);
        let thread = Rect::from_min_max(pos2(280.0, 40.0), pos2(1600.0, 740.0));
        let map = AttentionMap::compute(&app.client.state);
        let panel = agents_panel(&app.client.state, &map, app.client.state.selected_thread().unwrap()).unwrap();
        let (strip, card) = regions_for(thread, &panel, &app);
        // The grip in the card header's leading slot: padding 8, then the row's 12; the header
        // row is 32 high.
        let grip = card.min + vec2(rowm::INSET + rowm::PAD_X + rowm::SLOT / 2.0, CARD_PAD + rowm::ONE / 2.0);
        for i in 0..5 {
            frame(&ctx, &mut app, thread, Some(strip.center()), f64::from(i) / 10.0);
        }
        let button = |pressed, pos| Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        frame(&ctx, &mut app, thread, Some(grip), 0.5);
        event_frame(&ctx, &mut app, thread, vec![button(true, grip)], 0.6);
        let top = pos2(grip.x, thread.top());
        frame(&ctx, &mut app, thread, Some(top), 0.7);
        frame(&ctx, &mut app, thread, Some(top), 0.8);
        assert_eq!(app.ui.panel, PanelMode::Pill);
        assert_eq!(app.ui.pill_drag, Some(0.0));
        let bottom = pos2(strip.center().x, thread.bottom() - 5.0);
        frame(&ctx, &mut app, thread, Some(bottom), 0.9);
        event_frame(&ctx, &mut app, thread, vec![button(false, bottom)], 1.0);
        assert_eq!(app.ui.pill_position, 1.0);
        assert_eq!(app.ui.panel, PanelMode::Pill);
        for fraction in [0.0, 1.0] {
            let (pill, card) = floating_regions(thread, 150.0, thread.height(), fraction);
            assert_eq!(pill.top(), if fraction == 0.0 { 44.0 } else { 586.0 });
            assert!(thread.contains_rect(card));
        }
        frame(&ctx, &mut app, thread, Some(grip), 1.1);
        frame(&ctx, &mut app, thread, Some(bottom), 1.2);
        assert_eq!(app.ui.panel, PanelMode::Card);
    }

    #[test]
    fn the_card_stays_open_while_the_pointer_moves_over_it_and_closes_once_after_leaving() {
        let ctx = egui::Context::default();
        let mut app = app(&ctx);
        let thread = Rect::from_min_max(pos2(280.0, 0.0), pos2(1600.0, 1000.0));
        // The card's rows draw their state marks; a running agent's spinner turns, which is a
        // reason to repaint. This test is about the hover rule's own repaints: nothing runs.
        for r in app.client.state.threads.values_mut() {
            if r.summary.state == hird_protocol::ThreadState::Running {
                r.summary.state = hird_protocol::ThreadState::Idle;
            }
        }
        let panel = {
            let map = AttentionMap::compute(&app.client.state);
            agents_panel(&app.client.state, &map, app.client.state.selected_thread().unwrap()).unwrap()
        };
        let (strip, card) = regions_for(thread, &panel, &app);
        // Idle, pointer far away: the pill, and (once egui's first-frame layout passes are
        // done) nothing keeps the window awake.
        for i in 0..10 {
            frame(&ctx, &mut app, thread, Some(pos2(600.0, 500.0)), f64::from(i) * 0.1 - 2.0);
        }
        let (mode, delay) = frame(&ctx, &mut app, thread, Some(pos2(600.0, 500.0)), 0.0);
        assert_eq!(mode, PanelMode::Pill);
        assert!(delay > std::time::Duration::from_secs(60), "idle repaints: {delay:?}");
        // Onto the pill: the card opens.
        let (mode, _) = frame(&ctx, &mut app, thread, Some(strip.center()), 0.1);
        assert_eq!(mode, PanelMode::Card);
        // Across the card, frame by frame, including over parts far from the pill: it never
        // closes (the owner's flicker).
        let mut t = 0.1;
        for i in 0..40 {
            t += 0.016;
            let f = i as f32 / 39.0;
            let p = pos2(card.left() + 4.0 + (card.width() - 8.0) * (1.0 - f), card.top() + 4.0 + (card.height() - 8.0) * f);
            let (mode, _) = frame(&ctx, &mut app, thread, Some(p), t);
            assert_eq!(mode, PanelMode::Card, "closed at {p:?}");
        }
        // Resting over a row starts the preview timer. The preview itself needs no timer.
        let mut d = std::time::Duration::ZERO;
        for k in 0..5 {
            let (mode, delay) = frame(&ctx, &mut app, thread, Some(card.center()), t + 0.1 * f64::from(k) + 0.1);
            assert_eq!(mode, PanelMode::Card);
            d = delay;
        }
        assert!(d <= std::time::Duration::from_secs(2), "{d:?}");
        let owner = app.client.state.selected_thread().cloned().unwrap();
        assert_eq!(app.ui.dock_preview.target(&owner), None);
        t += 0.6;
        app.started -= std::time::Duration::from_secs(2);
        for k in 0..3 {
            d = frame(&ctx, &mut app, thread, Some(card.center()), t + 0.1 * f64::from(k)).1;
        }
        assert!(app.ui.dock_preview.target(&owner).is_some());
        assert!(d > std::time::Duration::from_secs(60), "{d:?}");
        t += 0.3;
        // Out: still open for a quarter of a second, with one scheduled repaint to close it.
        let (mode, _) = frame(&ctx, &mut app, thread, Some(pos2(600.0, 500.0)), t + 0.01);
        assert_eq!(mode, PanelMode::Card);
        assert_eq!(app.ui.dock_preview.target(&owner), None);
        // (The frame of the move and egui's hover-out pass repaint for themselves; after that
        // the window is woken only by the pending close.)
        frame(&ctx, &mut app, thread, Some(pos2(600.0, 500.0)), t + 0.05);
        let (mode, delay) = frame(&ctx, &mut app, thread, Some(pos2(600.0, 500.0)), t + 0.1);
        assert_eq!(mode, PanelMode::Card);
        assert!(delay <= std::time::Duration::from_millis(250) && delay > std::time::Duration::ZERO, "{delay:?}");
        let (mode, _) = frame(&ctx, &mut app, thread, Some(pos2(600.0, 500.0)), t + 0.2);
        assert_eq!(mode, PanelMode::Card);
        let (mode, _) = frame(&ctx, &mut app, thread, Some(pos2(600.0, 500.0)), t + 0.3);
        assert_eq!(mode, PanelMode::Pill);
        // Closed and idle again: once egui's own short layout and fade passes are over, no
        // repaint is pending.
        let mut delay = std::time::Duration::ZERO;
        for i in 0..6 {
            delay = frame(&ctx, &mut app, thread, Some(pos2(600.0, 500.0)), t + 0.4 + f64::from(i) * 0.2).1;
        }
        assert!(delay > std::time::Duration::from_secs(60), "{delay:?}");
    }

    /// D168: an orchestrator with 30 related agents draws at most `PILL_MAX` icons and one
    /// overflow glyph with count 27. Hover opens the card at the first hidden agent.
    #[test]
    fn thirty_agents_draw_at_most_the_cap_and_more_opens_the_card_at_the_hidden_ones() {
        let ctx = egui::Context::default();
        let mut app = app(&ctx);
        if let Some(h) = app.demo.clone() {
            h.play(hird_core::demo::Scene::ManyAgents);
            h.drain();
        }
        app.pump_demo();
        app.open(&hird_core::demo::threads::orchestrator(), None);
        let thread = Rect::from_min_max(pos2(280.0, 0.0), pos2(1600.0, 1000.0));
        let mut more_text = false;
        for i in 0..4 {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 1000.0))),
                events: vec![Event::PointerMoved(pos2(600.0, 500.0))],
                time: Some(f64::from(i) * 0.1),
                ..Default::default()
            };
            let mut actions = Vec::new();
            let mut out = ctx.run_ui(input, |ui| {
                let map = AttentionMap::compute(&app.client.state);
                let key = app.client.state.selected_thread().cloned().unwrap();
                let panel = agents_panel(&app.client.state, &map, &key).unwrap();
                assert_eq!(panel.all().count(), 30);
                floating(ui.ctx(), &mut app, thread, &panel, &mut actions);
            });
            out.textures_delta.clear();
            more_text = out.shapes.iter().any(|c| matches!(&c.shape, egui::Shape::Text(t) if t.galley.text() == "27"));
            app.apply(actions);
        }
        assert_eq!(app.ui.panel, PanelMode::Pill);
        assert_eq!(app.ui.pill_icons, hird_core::agents::DEFAULT_PILL_LIMIT);
        assert!(more_text, "the overflow icon carries the bare count 27");
        let more = app.ui.pill_more.expect("the more item");
        // The pill fits the view, and the card does too (it scrolls).
        let panel = {
            let map = AttentionMap::compute(&app.client.state);
            agents_panel(&app.client.state, &map, app.client.state.selected_thread().unwrap()).unwrap()
        };
        let (strip, card) = regions_for(thread, &panel, &app);
        assert!(strip.height() < thread.height() * 0.6 && strip.contains(more.center()));
        assert!(card.top() >= thread.top() && card.bottom() <= thread.bottom());
        // Onto "more": the card opens, asked to show the hidden agents, and does on its next
        // frame.
        let (mode, _) = frame(&ctx, &mut app, thread, Some(more.center()), 1.0);
        assert_eq!(mode, PanelMode::Card);
        assert!(app.ui.card_to_hidden);
        let (mode, _) = frame(&ctx, &mut app, thread, Some(more.center()), 1.05);
        assert_eq!(mode, PanelMode::Card);
        assert!(!app.ui.card_to_hidden, "scrolled to the first hidden agent");
    }

    #[test]
    fn mark_all_as_read_clears_related_unseen_marks_in_one_update() {
        use hird_core::state::ViewPatch;

        let ctx = egui::Context::default();
        let mut app = app(&ctx);
        let demo = app.demo.clone().unwrap();
        demo.play(hird_core::demo::Scene::ManyAgents);
        demo.drain();
        app.pump_demo();
        let root = hird_core::demo::threads::orchestrator();
        app.open(&root, None);
        let related = {
            let map = AttentionMap::compute(&app.client.state);
            let panel = agents_panel(&app.client.state, &map, &root).unwrap();
            panel.all().filter(|row| row.display.mark == Mark::Done).filter_map(|row| row.key.clone()).collect::<Vec<_>>()
        };
        assert!(related.len() > hird_core::agents::PILL_MAX);
        // A failed agent has the same unread border and is included in the batch.
        app.client.state.threads.get_mut(&related[0]).unwrap().summary.state = hird_protocol::ThreadState::Failed;
        let unrelated = hird_core::demo::threads::fix();
        assert!(!related.contains(&unrelated));
        for key in related.iter().chain(std::iter::once(&unrelated)) {
            app.client.set_view(key, ViewPatch { unseen: Some(true), pinned: Some(true), ..Default::default() });
        }
        app.pump_demo();
        let request_start = demo.requests().len();
        let thread = Rect::from_min_max(pos2(280.0, 0.0), pos2(1600.0, 440.0));
        let mut draw = |events| {
            let input = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 1000.0))), events, ..Default::default() };
            let mut actions = Vec::new();
            let mut out = ctx.run_ui(input, |ui| {
                let map = AttentionMap::compute(&app.client.state);
                let panel = agents_panel(&app.client.state, &map, &root).unwrap();
                floating(ui.ctx(), &mut app, thread, &panel, &mut actions);
            });
            out.textures_delta.clear();
            app.apply(actions);
            out.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == hird_core::agents::MARK_READ => Some(t.pos + t.galley.size() / 2.0),
                _ => None,
            })
        };
        draw(vec![Event::PointerMoved(pos2(1566.0, 220.0))]);
        draw(Vec::new());
        let at = draw(Vec::new()).expect("Mark all as read is in the card header");
        draw(vec![Event::PointerMoved(at)]);
        for pressed in [true, false] {
            draw(vec![Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE }]);
        }
        assert!(draw(Vec::new()).is_none(), "all related agents are read");
        app.pump_demo();
        assert_eq!(app.client.state.selected_thread(), Some(&root));
        assert!(app.client.state.is_unseen(&unrelated));
        for key in &related {
            let view = &app.client.state.view[key];
            assert!(!view.unseen && view.pinned);
        }
        let requests = demo.requests();
        let updates: Vec<_> = requests[request_start..].iter().filter(|(_, method, _)| method == hird_core::client::hub_names::VIEW_SET_MANY).collect();
        assert_eq!(updates.len(), 1);
        let entries = updates[0].2["entries"].as_array().unwrap();
        assert_eq!(entries.len(), related.len());
        assert!(entries.iter().all(|entry| entry["unseen"] == false && entry.get("pinned").is_none()));
    }

    #[test]
    fn docked_spawned_by_is_the_first_section_and_scrolls_with_the_list() {
        fn text_y(shapes: &[egui::epaint::ClippedShape], text: &str) -> f32 {
            shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(label) if label.galley.text() == text => Some(label.pos.y),
                _ => None,
            }).unwrap_or_else(|| panic!("{text} was not drawn"))
        }

        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let key = hird_core::demo::threads::users();
        let map = AttentionMap::compute(&app.client.state);
        let mut panel = agents_panel(&app.client.state, &map, &key).unwrap();
        let mut example = panel.contacts.iter().chain(&panel.siblings).next().unwrap().clone();
        example.display.mark = Mark::Running;
        panel.workers = vec![example; 20];
        panel.siblings.clear();
        let mut render = |events| {
            let mut output = ctx.run_ui(RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(380.0, 300.0))),
                events,
                ..Default::default()
            }, |ui| {
                docked(ui, &mut app, &panel, &mut Vec::new());
            });
            output.textures_delta.clear();
            output
        };
        render(vec![Event::PointerMoved(pos2(130.0, 110.0))]);
        let before = render(vec![]);
        let parent = text_y(&before.shapes, "Spawned by");
        let workers = text_y(&before.shapes, &format!("Workers {}", panel.direct_workers));
        assert!(parent < workers, "Spawned by is at the top: {parent} vs {workers}");
        render(vec![Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point, delta: vec2(0.0, -25.0),
            modifiers: egui::Modifiers::NONE, phase: egui::TouchPhase::Move, source: egui::MouseWheelSource::Wheel,
        }]);
        let settled = render(vec![]);
        // It is a section like the others: the list scrolls it away with the rest.
        let moved = parent - text_y(&settled.shapes, "Spawned by");
        assert!(moved > 0.0, "it scrolled");
        assert_eq!(workers - text_y(&settled.shapes, &format!("Workers {}", panel.direct_workers)), moved);
    }

    #[test]
    fn docked_telemetry_has_equal_side_and_bottom_gutters() {
        crate::anchors::enable(true);
        let ctx = egui::Context::default();
        let mut app = app(&ctx);
        let key = app.client.state.selected_thread().cloned().unwrap();
        let panel = agents_panel(&app.client.state, &AttentionMap::compute(&app.client.state), &key).unwrap();
        let dock = Rect::from_min_max(pos2(20.0, 20.0), pos2(320.0, 480.0));
        for _ in 0..3 {
            let mut output = ctx.run_ui(RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400.0, 520.0))),
                ..Default::default()
            }, |ui| {
                ui.scope_builder(egui::UiBuilder::new().max_rect(dock), |ui| {
                    docked(ui, &mut app, &panel, &mut Vec::new());
                });
            });
            output.textures_delta.clear();
        }
        let card = crate::anchors::snapshot(&ctx)["agents.dock.resources"].visual;
        assert_eq!(card.left() - dock.left(), rowm::INSET);
        assert_eq!(dock.right() - card.right(), rowm::INSET);
        assert_eq!(dock.bottom() - card.bottom(), rowm::INSET);
    }

    #[test]
    fn docked_preview_waits_then_switches_rows_without_selecting_or_marking_read() {
        use hird_core::demo::threads;
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let owner = threads::orchestrator();
        let first = threads::users();
        let second = threads::billing();
        app.open(&owner, None);
        app.ui.panel = PanelMode::Docked;
        app.client.state.view.entry(first.clone()).or_default().unseen = true;
        dock_hover(&mut app, &ctx, true, Some(first.clone()));
        assert_eq!(app.ui.dock_preview.target(&owner), None);
        app.started -= std::time::Duration::from_secs(2);
        poll_dock_hover(&mut app, &ctx);
        assert_eq!(app.ui.dock_preview.target(&owner), Some(&first));
        assert!(app.client.state.transcripts.contains_key(&first));
        dock_hover(&mut app, &ctx, true, None);
        assert_eq!(app.ui.dock_preview.target(&owner), None);
        dock_hover(&mut app, &ctx, true, Some(second.clone()));
        assert_eq!(app.ui.dock_preview.target(&owner), Some(&second));
        assert_eq!(app.client.state.selected_thread(), Some(&owner));
        assert!(app.client.state.is_unseen(&first));
        dock_hover(&mut app, &ctx, false, None);
        dock_hover(&mut app, &ctx, true, Some(second));
        assert_eq!(app.ui.dock_preview.target(&owner), None);
    }
}

#[cfg(test)]
mod budget_tests;
