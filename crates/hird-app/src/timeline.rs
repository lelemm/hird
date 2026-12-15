//! The timeline at the left edge of the transcript (D153): a narrow column of short muted
//! dashes, one per prompt, the ones in view longer and brighter. Hovering a dash shows a small
//! card with that prompt's first line and time; clicking it scrolls there. Nothing here
//! animates: the column is redrawn with the transcript, which repaints only on a cause
//! (a scroll, the pointer, new items).
//!
//! What to draw comes from `hird_core::timeline`; this module only paints and hit-tests.

use crate::anchors::PopupSurface as _;
use egui::{self, Rect, Sense, pos2, vec2};
use hird_core::ThreadKey;
use hird_core::time::Zone;
use hird_core::timeline::{self as tl, Marker};
use hird_protocol::ItemId;

use crate::app::HirdApp;
use crate::theme::Palette;

/// The thread, each prompt with its top in the transcript, and the view's top, as last drawn.
pub(crate) type Drawn = (ThreadKey, Vec<(ItemId, f32)>, f32);

/// The timeline's view state.
#[derive(Debug, Default)]
pub(crate) struct TimelineUi {
    /// As last drawn: the thread, each prompt with its top in the transcript, and the view's
    /// top — what "Go to previous / next message" works from.
    pub last: Option<Drawn>,
    /// Scroll the transcript to this prompt on the next frame.
    pub go_to: Option<ItemId>,
    /// The prompt last gone to, and how many more frames to aim at it while heights settle.
    pub settle: Option<(ItemId, u8)>,
    /// Screenshots: show this dash's card as if it were hovered.
    pub force_hover: Option<usize>,
    pub force_group: Option<usize>,
    pub force_cursor: Option<usize>,
    /// Screenshots and tests: show this message's time as if it were hovered.
    pub force_stamp: Option<ItemId>,
    /// Screenshots: show this message with its source disclosed.
    pub force_source: Option<ItemId>,
    /// A screenshot pin inside an item, past the upper half of a long card.
    pub force_inset: Option<hird_core::history::Anchor>,
    /// The dashes as last drawn, in screen coordinates (tests click them).
    pub dashes: Vec<Rect>,
    /// A menu for the prompts and boundaries in one pointer cell.
    group: Option<ItemId>,
    cursor: Option<(ThreadKey, ItemId)>,
    window: Option<(ThreadKey, tl::Window)>,
    pub(crate) native_viewport: Option<(f32, f32)>,
}

impl TimelineUi {
    pub(crate) fn follow(&mut self, key: &ThreadKey) -> bool {
        self.window.as_mut().is_some_and(|(thread, window)| thread == key && window.follow())
    }
}

#[derive(Clone)]
struct WheelArea {
    key: ThreadKey,
    rect: Rect,
    layer: egui::LayerId,
}

fn wheel_area_id() -> egui::Id {
    egui::Id::unique("timeline-wheel-area")
}

fn wheel_delta_id() -> egui::Id {
    egui::Id::unique("timeline-wheel-delta")
}

pub(crate) fn clear_wheel_area(ctx: &egui::Context) {
    ctx.data_mut(|data| data.remove::<WheelArea>(wheel_area_id()));
}

/// Divert vertical notches after ordered input delivery and before egui smooths wheel
/// events. Use the pointer at each event, since a delivered segment can cross the rail.
pub(crate) fn route_wheel(ctx: &egui::Context, input: &mut egui::RawInput) {
    let area = ctx.data_mut(|data| {
        data.remove::<(ThreadKey, f32)>(wheel_delta_id());
        data.get_temp::<WheelArea>(wheel_area_id())
    });
    let Some(area) = area else { return };
    let options = ctx.options(|o| o.input_options);
    let mut pointer = ctx.input(|i| i.pointer.hover_pos());
    let mut points = 0.0;
    input.events.retain(|event| {
        match event {
            egui::Event::PointerMoved(at) | egui::Event::PointerButton { pos: at, .. } => pointer = Some(*at),
            egui::Event::PointerGone => pointer = None,
            egui::Event::MouseWheel { unit, delta, modifiers, .. }
                if !modifiers.matches_any(options.zoom_modifier)
                    && pointer.is_some_and(|pos| area.rect.contains(pos) && ctx.layer_id_at(pos) == Some(area.layer)) =>
            {
                let scale = match unit {
                    egui::MouseWheelUnit::Point => 1.0,
                    egui::MouseWheelUnit::Line => options.line_scroll_speed,
                    egui::MouseWheelUnit::Page => area.rect.height(),
                };
                points -= delta.y * scale;
                return false;
            }
            _ => {}
        }
        true
    });
    if points != 0.0 {
        ctx.data_mut(|data| data.insert_temp(wheel_delta_id(), (area.key, points)));
    }
}

fn rail_rect(col: Rect, rect: tl::Rect) -> Rect {
    Rect::from_min_size(col.min + vec2(rect.x, rect.y), vec2(rect.width, rect.height))
}

/// "Go to previous / next message" (Alt+PageUp / Alt+PageDown): the prompt before or after the
/// view, from what was last drawn.
pub(crate) fn go(app: &mut HirdApp, key: &ThreadKey, forward: bool) {
    if app.ui.timeline.follow(key) {
        app.ctx.request_repaint();
    }
    let Some((k, entries, view_top)) = &app.ui.timeline.last else { return };
    if k != key {
        return;
    }
    let tops: Vec<f32> = entries.iter().map(|(_, t)| *t).collect();
    let to = if forward { tl::next(&tops, *view_top) } else { tl::prev(&tops, *view_top) };
    if let Some(i) = to {
        app.ui.timeline.go_to = Some(entries[i].0.clone());
    } else if let Some(t) = app.client.state.transcripts.get(key)
        && let Some(prompts) = &t.prompts
    {
        let edge = if forward { entries.last() } else { entries.first() };
        let index = edge.and_then(|(id, _)| prompts.iter().position(|p| &p.item_id == id));
        let next = match (index, forward) {
            (Some(i), true) => prompts.get(i + 1),
            (Some(i), false) => i.checked_sub(1).and_then(|j| prompts.get(j)),
            (None, false) if !t.history_away => prompts.last(),
            _ => None,
        };
        if let Some(item) = next.map(|p| p.item_id.clone()) {
            app.ui.timeline.go_to = Some(item.clone());
            app.client.focus_history_item(key, item);
        }
    }
}

/// Draw the column at the left of `area`. Returns the prompt or boundary selected.
#[allow(clippy::too_many_arguments, reason = "the drawing context of one column")]
pub(crate) fn show(ui: &mut egui::Ui, state: &mut TimelineUi, p: &Palette, key: &ThreadKey, area: Rect, markers: &[Marker<'_>], view: &tl::View, now: i64, zone: Zone) -> Option<ItemId> {
    use crate::{ux, ux_side};
    use hird_core::design::{menu, row, space};
    use egui::Key;

    state.dashes.clear();
    let col = Rect::from_min_max(pos2(area.left(), area.top() + tl::END_INSET), pos2(area.left() + tl::COLUMN, area.bottom() - tl::END_INSET));
    let len = markers.len();
    if state.window.as_ref().is_none_or(|(thread, _)| thread != key) {
        state.window = Some((key.clone(), tl::Window::default()));
        state.group = None;
    }
    let (_, window) = state.window.as_mut().unwrap();
    let mut rail = window.describe(markers, col.height(), view);
    ui.data_mut(|data| {
        if rail.scrollbar.is_some() {
            data.insert_temp(wheel_area_id(), WheelArea { key: key.clone(), rect: col, layer: ui.layer_id() });
        } else {
            data.remove::<WheelArea>(wheel_area_id());
        }
    });
    if rail.layout.dashes.is_empty() {
        state.group = None;
        return None;
    }
    let wheel = ui.data_mut(|data| {
        let wheel = data.get_temp::<(ThreadKey, f32)>(wheel_delta_id());
        data.remove::<(ThreadKey, f32)>(wheel_delta_id());
        wheel
    });
    if let Some((thread, points)) = wheel
        && &thread == key && window.wheel(&rail, points)
    {
        rail = window.describe(markers, col.height(), view);
        state.group = None;
    }
    let prompt = |i: usize| markers.get(i).map(|e| (e.item, e.title, e.at));
    let index_of = |id: &ItemId| markers.iter().position(|marker| marker.item == id);
    let id = egui::Id::unique(("thread-timeline", key));
    let resp = ui.interact(rail_rect(col, rail.marks), id, Sense::click());
    let focus = state.cursor.as_ref().filter(|(k, _)| k == key).and_then(|(_, item)| index_of(item));
    let visible = markers.iter().position(|entry| entry.prompt == Some(view.prompts.start));
    let mut cursor = state.force_cursor.or(focus).or(visible).unwrap_or(0)
        .clamp(rail.window.start, rail.window.end - 1);
    let mut chosen = None;
    if resp.has_focus() && state.group.is_none() {
        ui.memory_mut(|m| m.set_focus_lock_filter(id, egui::EventFilter { vertical_arrows: true, ..Default::default() }));
        let pressed = |k| ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, k));
        for (k, next) in [(Key::ArrowUp, cursor.saturating_sub(1)), (Key::ArrowDown, (cursor + 1).min(len - 1)), (Key::Home, 0), (Key::End, len - 1)] {
            if pressed(k) {
                cursor = next;
                window.reveal(&rail, cursor);
                rail = window.describe(markers, col.height(), view);
            }
        }
        if let Some((item, _, _)) = prompt(cursor) {
            if pressed(Key::Enter) {
                chosen = Some(item.clone());
            }
            if pressed(Key::Space) {
                state.group = Some(item.clone());
            }
        }
    }
    let layout = &rail.layout;
    let cells = &rail.cells;
    let cell_rect = |cell: &tl::Cell| Rect::from_min_size(
        pos2(col.left(), col.top() + cell.top), vec2(rail.marks.width, cell.height),
    );
    let hovered_cell = resp.hover_pos().and_then(|pos| cells.iter().position(|cell| cell_rect(cell).contains(pos)));
    let hovered = resp.hover_pos().and_then(|pos| {
        hovered_cell.and_then(|i| cells[i].dashes.clone().min_by(|a, b| {
            let distance = |j: usize| (pos.y - col.top() - layout.dashes[j].y).abs();
            distance(*a).total_cmp(&distance(*b))
        }))
    }).or(state.force_hover);
    if hovered_cell.is_some() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if resp.clicked_by(egui::PointerButton::Primary)
        && let Some(cell) = hovered_cell.map(|i| &cells[i])
        && let Some((item, _, _)) = prompt(cell.prompts.start)
    {
        cursor = cell.prompts.start;
        if cell.prompts.len() == 1 {
            chosen = Some(item.clone());
        } else {
            state.group = Some(item.clone());
        }
    }
    state.cursor = prompt(cursor).map(|(item, _, _)| (key.clone(), item.clone()));
    let keyboard_focus = state.force_cursor.is_some() || (resp.has_focus() && ux_side::last_input_was_key(ui.ctx()));
    let painter = ui.painter_at(col);
    let x = col.left() + tl::MARK_LEFT;
    let has_prompt = |d: &tl::Dash| markers[d.first..=d.last].iter().any(|marker| marker.prompt.is_some());
    let boundary_x = |d: &tl::Dash| col.left() + tl::boundary_x(has_prompt(d));
    for (i, d) in layout.dashes.iter().enumerate() {
        let active = keyboard_focus && (d.first..=d.last).contains(&cursor);
        let hot = hovered == Some(i);
        let y = col.top() + d.y;
        if has_prompt(d) {
            let lit = tl::lit(d, &rail.highlighted);
            let (length, color, width) = if active {
                (tl::DASH_LIT, p.focus, hird_core::design::line::FOCUS)
            } else if hot || lit {
                (tl::DASH_LIT, p.text, tl::MARK_STROKE)
            } else {
                (tl::DASH, p.text2.gamma_multiply(tl::MUTED_DASH), tl::MARK_STROKE)
            };
            painter.hline(x..=x + length, y, egui::Stroke::new(width, color));
        }
        let mut mark = Rect::from_center_size(pos2(x + tl::DASH_LIT / 2.0, y), vec2(tl::DASH_LIT + space::XS, layout.pitch));
        let mut boundaries = markers[d.first..=d.last].iter().filter(|entry| entry.prompt.is_none()).peekable();
        if boundaries.peek().is_some() {
            let hollow = Rect::from_min_size(pos2(boundary_x(d), y - tl::BOUNDARY_HEIGHT / 2.0), vec2(tl::BOUNDARY_WIDTH, tl::BOUNDARY_HEIGHT));
            let color = p.text2.gamma_multiply(tl::MUTED_BOUNDARY);
            painter.rect_stroke(hollow, 0.0, egui::Stroke::new(hird_core::design::line::HAIRLINE, color), egui::StrokeKind::Inside);
            mark = if has_prompt(d) { mark.union(hollow) } else { hollow };
            // The hollow mark is passive. Its pointer cell owns the hit.
            for entry in boundaries {
                ux_side::record_visible(ui, format!("timeline.compaction.{}", entry.item),
                    crate::anchors::Anchor { visual: hollow, hit: None, text: None });
            }
        }
        state.dashes.push(mark);
    }
    for cell in cells {
        let r = cell_rect(cell);
        if keyboard_focus && cell.prompts.contains(&cursor) {
            ux::focus_ring(&painter, r, p.focus);
        }
        let part = prompt(cell.prompts.start).map_or("", |(item, _, _)| item.as_str());
        ux_side::record_visible(ui, format!("timeline.cell.{part}"), crate::anchors::Anchor { visual: r, hit: Some(r), text: None });
    }
    crate::anchors::surface(ui.ctx(), ui.layer_id(), "timeline", "chat", col, crate::anchors::OverlayPolicy::Clear);
    ux_side::record_visible(ui, "timeline", crate::anchors::Anchor { visual: col, hit: None, text: None });
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tl::LABEL));
    #[cfg(feature = "desktop")]
    if let Some((item, title, _)) = prompt(cursor) {
        use egui::accesskit::Role;
        let active = id.with(item);
        ui.ctx().accesskit_node_builder(id, |node| {
            node.set_role(Role::ListBox);
            node.set_label(tl::LABEL);
            node.set_active_descendant(active.accesskit_id());
        });
        let _node = ui.new_child(egui::UiBuilder::new().scope_id(active).accessibility_parent(id)
            .accessibility_role(Role::ListBoxOption).max_rect(Rect::from_min_size(col.min, egui::Vec2::ZERO)));
        ui.ctx().accesskit_node_builder(active, |node| {
            node.set_role(Role::ListBoxOption);
            node.set_label(title);
            node.set_selected(true);
        });

    }
    let group = state.force_group.or_else(|| state.group.as_ref().and_then(index_of))
        .filter(|i| rail.window.contains(i));
    if let Some(i) = group {
        let range = cells.iter().find(|cell| cell.prompts.contains(&i)).map_or(i..i + 1, |cell| cell.prompts.clone());
        let anchor = cells.iter().find(|cell| cell.prompts.contains(&i)).map(cell_rect).unwrap_or(col);
        let title = tl::group_title(&markers[range.clone()]);
        let mut entries = vec![ux_side::Entry::Section { id: "prompts".into(), label: title.into() }];
        entries.extend(range.clone().filter_map(|i| prompt(i).map(|(item, title, at)| {
            let mut row = ux_side::MenuRow::new(title).id(format!("timeline.prompt.{item}"));
            row.trailing = at.map(|at| hird_core::time::message_time(now, at, zone));
            ux_side::Entry::Item(row)
        })));
        entries.push(ux_side::Entry::Scope("timeline.group".into()));
        entries.push(ux_side::Entry::Width(menu::WIDTH));
        let mut open = true;
        ux_side::placed(ux_side::popup(egui::Popup::from_response(&resp)), anchor.translate(vec2(tl::COLUMN, -row::ICON_HIT)))
            .kind(egui::PopupKind::Menu).open_bool(&mut open).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show_surface("timeline", |ui| {
                if let Some(n) = ux_side::menu_body(ui, p, id.with("group"), &entries, menu::WIDTH, id)
                    && let Some(i) = n.checked_sub(1).and_then(|n| range.clone().nth(n))
                    && let Some((item, _, _)) = prompt(i)
                {
                    chosen = Some(item.clone());
                    state.cursor = Some((key.clone(), item.clone()));
                    ui.close();
                    ui.memory_mut(|m| m.request_focus(id));
                }
            });
        if !open || chosen.is_some() {
            state.group = None;
        }
    } else {
        state.group = None;
        if let Some(i) = hovered
            && let Some(dash) = layout.dashes.get(i)
        {
            let candidate = if resp.hover_pos().is_some_and(|pos| pos.x >= boundary_x(dash)) {
                markers[dash.first..=dash.last].iter().find(|entry| entry.prompt.is_none())
            } else {
                None
            }.unwrap_or(&markers[dash.first]);
            let more = hovered_cell.and_then(|i| cells.get(i)).map_or(dash.last - dash.first, |cell| cell.prompts.len().saturating_sub(1));
            card(ui, p, pos2(col.right() + space::S, col.top() + dash.y), candidate.title, candidate.at, more, now, zone);
        }
    }
    if let Some((start, page_focus)) = window_controls(ui, p, id, col, &rail) {
        window.browse(start);
        state.group = None;
        if let Some(direction) = page_focus {
            let next = window.describe(markers, col.height(), view);
            let destination = match direction {
                PageDirection::Earlier if next.earlier.is_none() => Some(next.window.start),
                PageDirection::Later if next.later.is_none() => Some(next.window.end - 1),
                _ => None,
            };
            if let Some((item, _, _)) = destination.and_then(prompt) {
                state.cursor = Some((key.clone(), item.clone()));
                ui.memory_mut(|m| m.request_focus(id));
            }
        }
        ui.ctx().request_repaint();
    }
    if chosen.is_some() {
        window.follow();
    }
    chosen
}

#[derive(Clone, Copy)]
enum PageDirection {
    Earlier,
    Later,
}

/// Returns the new start and, for keyboard or assistive paging, the direction of the activated button.
fn window_controls(ui: &egui::Ui, p: &Palette, id: egui::Id, col: Rect, rail: &tl::Rail) -> Option<(usize, Option<PageDirection>)> {
    use hird_core::design::{scroll, text};

    let mut start = None;
    let painter = ui.painter_at(col);
    for (direction, name, page) in [(PageDirection::Earlier, "earlier", &rail.earlier),
        (PageDirection::Later, "later", &rail.later)] {
        let Some(page) = page else { continue };
        let rect = rail_rect(col, page.bounds);
        let response = ui.interact(rect, id.with(name), Sense::click());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &page.label));
        let color = if response.hovered() || response.has_focus() { p.text } else { p.text2 };
        painter.text(rect.center(), egui::Align2::CENTER_CENTER, tl::MORE, crate::ux::font(text::UI), color);
        if response.has_focus() {
            crate::ux::focus_ring(&painter, rect, p.focus);
        }
        if response.clicked() {
            start = Some((page.start, (!response.clicked_by(egui::PointerButton::Primary)).then_some(direction)));
        }
        if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        response.on_hover_text(&page.label);
        crate::ux_side::record_visible(ui, format!("timeline.{name}"), crate::ux::Painted::same(rect));
    }
    if let Some(bar) = rail.scrollbar {
        let track = rail_rect(col, bar.track);
        let response = ui.interact(track, id.with("scrollbar"), Sense::click_and_drag());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ScrollBar, true, tl::SCROLL_LABEL));
        let thumb = rail_rect(col, bar.thumb);
        let active = response.hovered() || response.dragged();
        let visual = if active { rail_rect(col, bar.active_thumb) } else { thumb };
        let color = if active { p.text2 } else { p.text2.gamma_multiply(scroll::REST_ALPHA) };
        painter.rect_filled(visual, visual.width() / 2.0, color);
        crate::ux_side::record_visible(ui, "timeline.scrollbar", crate::ux::Painted { visual, hit: track, text: None });
        let grab_id = id.with("thumb-grab");
        if response.drag_started() {
            let pressed = ui.input(|i| i.pointer.press_origin()).unwrap_or(thumb.center());
            let grab = if track.with_min_y(thumb.top()).with_max_y(thumb.bottom()).contains(pressed) {
                pressed.y - thumb.top()
            } else {
                thumb.height() / 2.0
            };
            ui.data_mut(|data| data.insert_temp(grab_id, grab));
        }
        if (response.dragged() || response.clicked()) && let Some(pos) = response.interact_pointer_pos() {
            let grab = if response.dragged() {
                ui.data(|data| data.get_temp::<f32>(grab_id)).unwrap_or(thumb.height() / 2.0)
            } else {
                thumb.height() / 2.0
            };
            if response.dragged() || !(thumb.top()..=thumb.bottom()).contains(&pos.y) {
                let next = bar.start_at(pos.y - col.top() - grab);
                if next != rail.window.start {
                    start = Some((next, None));
                }
            }
        }
    }
    start
}

/// The pointer tooltip is on the popup surface and never takes the timeline's hits.
#[allow(clippy::too_many_arguments, reason = "the drawing context of one card")]
fn card(ui: &egui::Ui, p: &Palette, at: egui::Pos2, title: &str, stamp: Option<i64>, more: usize, now: i64, zone: Zone) {
    use crate::{ux, ux_side};
    use hird_core::design::{depth, menu, radius, space, text};
    let width = menu::WIDTH;
    let stamp = stamp.map(|at| hird_core::time::message_time(now, at, zone));
    let sub = tl::card_detail(stamp.as_deref(), more);
    let height = space::M * 2.0 + text::UI.line + if sub.is_empty() { 0.0 } else { text::CAPTION.line };
    let win = ui.ctx().content_rect().shrink(space::S);
    let width = width.min(win.width());
    let top = pos2(at.x.clamp(win.left(), (win.right() - width).max(win.left())), (at.y - height / 2.0).clamp(win.top(), (win.bottom() - height).max(win.top())));
    let rect = Rect::from_min_size(top, vec2(width, height));
    let pnt = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("timeline-card")));
    pnt.add(ux::shadow(p, depth::MENU).as_shape(rect, egui::CornerRadius::from(radius::CARD)));
    pnt.rect_filled(rect, radius::CARD, p.raised);
    let inner = rect.shrink(space::M);
    let title = ux_side::elided(ui, title, &ux::font(text::UI), p.text, inner.width());
    let title = ux_side::put(&pnt, title, inner.left(), inner.top(), text::UI.line, p.text);
    let text_rect = if sub.is_empty() { title } else {
        let sub = ux_side::elided(ui, &sub, &ux::font(text::CAPTION), p.text2, inner.width());
        title.union(ux_side::put(&pnt, sub, inner.left(), inner.top() + text::UI.line, text::CAPTION.line, p.text2))
    };
    crate::anchors::surface(ui.ctx(), pnt.layer_id(), "timeline.tooltip", "timeline", rect, crate::anchors::OverlayPolicy::PaintOnly);
    crate::anchors::record_visible(ui.ctx(), win, "timeline.tooltip", crate::anchors::Anchor { visual: rect, hit: None, text: Some(text_rect) });
}

#[cfg(test)]
mod tests {
    use egui::{self, Event, PointerButton, Pos2, Rect, pos2, vec2};
    use hird_core::attention::AttentionMap;
    use hird_core::demo::{Scene, threads};

    use crate::app::HirdApp;

    const NOW: i64 = crate::app::STORY_NOW;

    /// The long conversation of screens 100–104, open.
    fn app(ctx: &egui::Context) -> HirdApp {
        app_with_scene(ctx, Scene::LongConversation)
    }

    fn app_with_scene(ctx: &egui::Context, scene: Scene) -> HirdApp {
        let mut app = crate::app::tests::demo_app(ctx);
        if let Some(h) = &app.demo {
            h.play(scene);
            h.drain();
        }
        app.pump_demo();
        app.open(&threads::parser(), None);
        for _ in 0..20 {
            app.pump_demo();
        }
        app
    }

    /// One frame of the transcript in a 1000 × 800 window; returns every text drawn, with
    /// where.
    fn draw(app: &mut HirdApp, ctx: &egui::Context, events: Vec<Event>) -> egui::FullOutput {
        draw_at(app, ctx, events, None)
    }

    fn draw_at(app: &mut HirdApp, ctx: &egui::Context, events: Vec<Event>, time: Option<f64>) -> egui::FullOutput {
        let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 800.0))), events, time, ..Default::default() };
        let key = threads::parser();
        let mut actions = Vec::new();
        let mut out = ctx.run_ui(input, |ui| {
            crate::anchors::clear(ui.ctx());
            crate::ux_side::note_input(ui.ctx());
            let map = AttentionMap::compute(&app.client.state);
            crate::thread::transcript(ui, app, &map, &key, NOW, &mut actions);
            app.finish_history_pass(ui.ctx());
        });
        app.apply(actions);
        app.pump_demo();
        out.textures_delta.clear();
        out
    }

    fn frame(app: &mut HirdApp, ctx: &egui::Context, events: Vec<Event>) -> Vec<(String, Rect)> {
        painted_text(draw(app, ctx, events))
    }

    fn painted_text(mut out: egui::FullOutput) -> Vec<(String, Rect)> {
        let mut texts = Vec::new();
        for c in std::mem::take(&mut out.shapes) {
            if let egui::epaint::Shape::Text(t) = c.shape {
                texts.push((t.galley.text().to_owned(), t.visual_bounding_rect()));
            }
        }
        texts
    }

    fn settle(app: &mut HirdApp, ctx: &egui::Context) -> Vec<(String, Rect)> {
        let mut last = Vec::new();
        for _ in 0..8 {
            last = frame(app, ctx, vec![]);
        }
        last
    }

    fn click(app: &mut HirdApp, ctx: &egui::Context, at: Pos2) {
        let press = |pressed| Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
        frame(app, ctx, vec![Event::PointerMoved(at)]);
        frame(app, ctx, vec![press(true)]);
        frame(app, ctx, vec![press(false)]);
    }

    fn prompt_top(app: &HirdApp, id: &hird_protocol::ItemId) -> Option<f32> {
        let (_, entries, view_top) = app.ui.timeline.last.as_ref().expect("drawn");
        entries.iter().find(|(item, _)| item == id).map(|(_, top)| top - view_top)
    }

    fn view_tops(app: &HirdApp) -> Vec<f32> {
        let (_, entries, view_top) = app.ui.timeline.last.as_ref().unwrap();
        entries.iter().map(|(_, top)| top - view_top).collect()
    }

    fn wheel(delta: f32) -> Event {
        Event::MouseWheel { unit: egui::MouseWheelUnit::Line, delta: vec2(0.0, delta),
            modifiers: egui::Modifiers::NONE, phase: egui::TouchPhase::Move, source: egui::MouseWheelSource::Wheel }
    }

    fn grow_last_reply(app: &mut HirdApp) {
        let transcript = app.client.state.transcripts.get_mut(&threads::parser()).unwrap();
        let mut reply = transcript.item(&"pl191-a".into()).unwrap().clone();
        reply.body = hird_protocol::ItemBody::AgentMessage(hird_protocol::AgentMessageItem {
            text: "Another paragraph arrives from the agent.\n\n".repeat(60),
        });
        transcript.upsert(reply, transcript.revision + 1);
    }

    #[test]
    fn live_output_preserves_rail_browsing_until_a_transcript_scroll() {
        let ctx = egui::Context::default();
        let mut app = app_with_scene(&ctx, Scene::TimelineWindow(192));
        crate::anchors::enable(true);
        settle(&mut app, &ctx);
        let bottom = crate::anchors::snapshot(&ctx);
        click(&mut app, &ctx, bottom["timeline.earlier"].hit.unwrap().center());
        settle(&mut app, &ctx);
        let view = view_tops(&app);
        let thumb = || crate::anchors::snapshot(&ctx)["timeline.scrollbar"].visual;
        let browsed = thumb();
        grow_last_reply(&mut app);
        settle(&mut app, &ctx);
        assert_ne!(view_tops(&app), view, "live output advances the pinned viewport");
        assert_eq!(thumb(), browsed);
        frame(&mut app, &ctx, vec![Event::PointerMoved(pos2(500.0, 300.0)), wheel(2.0)]);
        settle(&mut app, &ctx);
        assert!(thumb().top() > browsed.top());
    }

    #[test]
    fn smoothing_from_an_earlier_transcript_notch_preserves_rail_browsing() {
        let ctx = egui::Context::default();
        let mut app = app_with_scene(&ctx, Scene::TimelineWindow(192));
        crate::anchors::enable(true);
        settle(&mut app, &ctx);
        let anchors = crate::anchors::snapshot(&ctx);
        let rail = anchors["timeline"].visual.center();
        let transcript = pos2(500.0, rail.y);
        let thumb = || crate::anchors::snapshot(&ctx)["timeline.scrollbar"].visual;
        let time = ctx.input(|i| i.time);
        draw_at(&mut app, &ctx, vec![Event::PointerMoved(transcript), wheel(3.0)], Some(time + 0.01));
        assert!(ctx.input(|i| i.is_scrolling()));
        draw_at(&mut app, &ctx, vec![Event::PointerMoved(rail), wheel(12.0)], Some(time + 0.02));
        let browsed = thumb();
        assert!(browsed.top() < anchors["timeline.scrollbar"].visual.top());

        let view = view_tops(&app);
        draw_at(&mut app, &ctx, vec![], Some(time + 0.03));
        assert_ne!(view_tops(&app), view, "the earlier notch still moves the transcript");
        assert_eq!(thumb(), browsed, "the earlier notch cannot take back the rail");

        draw_at(&mut app, &ctx, vec![Event::PointerMoved(transcript), wheel(3.0)], Some(time + 0.04));
        assert!(thumb().top() > browsed.top(), "a fresh transcript notch resumes following");
    }

    #[test]
    fn next_message_resumes_following_without_a_jump_target() {
        let ctx = egui::Context::default();
        let mut app = app_with_scene(&ctx, Scene::TimelineWindow(192));
        crate::anchors::enable(true);
        grow_last_reply(&mut app);
        settle(&mut app, &ctx);
        let bottom = crate::anchors::snapshot(&ctx);
        click(&mut app, &ctx, bottom["timeline.earlier"].hit.unwrap().center());
        settle(&mut app, &ctx);
        assert!(crate::anchors::snapshot(&ctx).contains_key("timeline.later"));
        let view = view_tops(&app);
        crate::timeline::go(&mut app, &threads::parser(), true);
        assert!(app.ui.timeline.go_to.is_none());
        settle(&mut app, &ctx);
        assert!(!crate::anchors::snapshot(&ctx).contains_key("timeline.later"));
        assert_eq!(view_tops(&app), view);
    }

    #[test]
    fn wheel_events_in_one_segment_keep_their_original_recipients() {
        let ctx = egui::Context::default();
        let mut app = app_with_scene(&ctx, Scene::TimelineWindow(192));
        crate::anchors::enable(true);
        settle(&mut app, &ctx);
        let area = crate::anchors::snapshot(&ctx)["timeline"].visual;
        let events = vec![
            Event::PointerMoved(area.center()), wheel(1.0),
            Event::PointerMoved(pos2(500.0, area.center().y)), wheel(2.0),
            Event::PointerMoved(area.center()), wheel(4.0),
        ];
        let input = egui::RawInput { events, ..Default::default() };
        let _ = ctx.run_ui(input, |ui| {
            let wheel_events: Vec<_> = ui.input(|i| i.events.iter().filter_map(|event| match event {
                Event::MouseWheel { delta, .. } => Some(delta.y),
                _ => None,
            }).collect());
            assert_eq!(wheel_events, [2.0]);
            let (_, points) = ui.data(|d| d.get_temp::<(hird_core::ThreadKey, f32)>(super::wheel_delta_id())).unwrap();
            let line = ctx.options(|o| o.input_options.line_scroll_speed);
            assert_eq!(points, -5.0 * line);
        });
    }

    #[test]
    fn keyboard_paging_that_removes_its_button_focuses_the_nearest_dash() {
        let ctx = egui::Context::default();
        let mut app = app_with_scene(&ctx, Scene::TimelineWindow(192));
        crate::anchors::enable(true);
        settle(&mut app, &ctx);
        let key = threads::parser();
        let rail = egui::Id::unique(("thread-timeline", &key));
        let prompts = app.client.state.transcripts[&key].prompts.as_ref().unwrap();
        let last_start = prompts.len() - app.ui.timeline.dashes.len();
        let edges = [(1, "earlier", prompts.first().unwrap().item_id.clone()),
            (last_start - 1, "later", prompts.last().unwrap().item_id.clone())];
        for (start, edge, item) in edges {
            app.ui.timeline.window.as_mut().unwrap().1.browse(start);
            settle(&mut app, &ctx);
            let button = rail.with(edge);
            ctx.memory_mut(|m| m.request_focus(button));
            frame(&mut app, &ctx, vec![Event::Key { key: egui::Key::Space, physical_key: None,
                pressed: true, repeat: false, modifiers: egui::Modifiers::NONE }]);
            frame(&mut app, &ctx, vec![Event::Key { key: egui::Key::Space, physical_key: None,
                pressed: false, repeat: false, modifiers: egui::Modifiers::NONE }]);
            assert!(!crate::anchors::snapshot(&ctx).contains_key(&format!("timeline.{edge}")));
            assert!(ctx.memory(|m| m.has_focus(rail)));
            assert_eq!(app.ui.timeline.cursor.as_ref().unwrap().1, item);
        }
    }

    #[test]
    fn the_windowed_rail_pages_and_drags_without_scrolling_the_transcript() {
        let ctx = egui::Context::default();
        let mut app = app_with_scene(&ctx, Scene::TimelineWindow(192));
        crate::anchors::enable(true);
        settle(&mut app, &ctx);
        let view = view_tops(&app);
        let anchors = crate::anchors::snapshot(&ctx);
        assert!(!anchors.contains_key("timeline.later"));
        let earlier = anchors["timeline.earlier"].hit.unwrap().center();
        let bottom = anchors["timeline.scrollbar"].visual;
        let transcript = &app.client.state.transcripts[&threads::parser()];
        assert!(app.ui.timeline.dashes.len() < transcript.prompts.as_ref().unwrap().len());

        click(&mut app, &ctx, earlier);
        settle(&mut app, &ctx);
        let anchors = crate::anchors::snapshot(&ctx);
        assert!(anchors.contains_key("timeline.earlier") && anchors.contains_key("timeline.later"));
        let thumb = anchors["timeline.scrollbar"].visual;
        assert!(thumb.top() < bottom.top());
        assert_eq!(view_tops(&app), view);

        frame(&mut app, &ctx, vec![
            Event::PointerMoved(earlier), wheel(1.0),
        ]);
        let anchors = crate::anchors::snapshot(&ctx);
        assert!(anchors["timeline.scrollbar"].visual.top() < thumb.top());
        assert_eq!(view_tops(&app), view);
        assert!(!ctx.input(|i| i.is_scrolling()), "a rail notch never enters egui wheel smoothing");

        let bar = anchors["timeline.scrollbar"];
        frame(&mut app, &ctx, vec![Event::PointerMoved(pos2(500.0, earlier.y))]);
        settle(&mut app, &ctx);
        assert_eq!(view_tops(&app), view, "wheel smoothing stays with the rail");
        let from = bar.visual.center();
        let to = pos2(from.x, bar.hit.unwrap().top());
        let button = |pos, pressed| Event::PointerButton {
            pos, button: PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE,
        };
        frame(&mut app, &ctx, vec![Event::PointerMoved(from), button(from, true)]);
        frame(&mut app, &ctx, vec![Event::PointerMoved(to)]);
        frame(&mut app, &ctx, vec![button(to, false)]);
        settle(&mut app, &ctx);
        let anchors = crate::anchors::snapshot(&ctx);
        assert!(!anchors.contains_key("timeline.earlier"));
        assert!(anchors.contains_key("timeline.later"));
        assert_eq!(view_tops(&app), view);

        crate::timeline::go(&mut app, &threads::parser(), false);
        settle(&mut app, &ctx);
        assert_ne!(view_tops(&app), view);
        let rail = crate::anchors::snapshot(&ctx);
        assert!(rail["timeline.scrollbar"].visual.top() > anchors["timeline.scrollbar"].visual.top());
    }

    fn with_unloaded_prompts(ctx: &egui::Context) -> HirdApp {
        let mut app = app(ctx);
        settle(&mut app, ctx);
        // Opening prefetch already filled this small fixture. Keep only its recent turns
        // locally so these navigation tests still exercise a real thread/read around request.
        let rev = app.client.state.next_stamp();
        let transcript = app.client.state.transcripts.get_mut(&threads::parser()).unwrap();
        let first = transcript.index_of(&hird_protocol::ItemId::new("pl24-u")).unwrap();
        let recent = transcript.items()[first..].to_vec();
        transcript.replace_all(recent, rev);
        app.ui.scroll_end = true;
        app
    }

    #[test]
    fn clicking_a_grouped_dash_loads_and_scrolls_to_the_selected_prompt() {
        let ctx = egui::Context::default();
        let mut app = with_unloaded_prompts(&ctx);
        crate::anchors::enable(true);
        settle(&mut app, &ctx);
        let dashes = app.ui.timeline.dashes.clone();
        let key = threads::parser();
        let transcript = &app.client.state.transcripts[&key];
        let prompts = transcript.prompts.as_ref().unwrap();
        let index = prompts.windows(2).rposition(|pair| transcript.item(&pair[0].item_id).is_none()).expect("an unloaded prompt");
        let selected = prompts[index].item_id.clone();
        let next = prompts[index + 1].item_id.clone();
        assert_eq!(dashes.len(), prompts.len());
        assert!(transcript.item(&selected).is_none(), "the dash exists before its message is loaded");
        let items = transcript.items();
        let oldest_turn = items.iter().take_while(|item| item.turn_id == items[0].turn_id).count();
        assert!(items.len() - oldest_turn < 120, "only the boundary turn can extend the page");

        let menu = format!("menu.item.timeline.prompt.{selected}");
        assert!(!crate::anchors::snapshot(&ctx).contains_key(&menu));
        click(&mut app, &ctx, dashes[index].center());
        // The cell opens the prompt list. Selecting the exact prompt is what reads it.
        frame(&mut app, &ctx, vec![]);
        assert!(app.client.state.transcripts[&key].item(&selected).is_none());
        let anchors = crate::anchors::snapshot(&ctx);
        let option = anchors.get(&menu).unwrap_or_else(|| panic!("group {:?} for {selected}: {:?}", app.ui.timeline.group, anchors.keys().filter(|k| k.starts_with("menu") || k.starts_with("timeline")).collect::<Vec<_>>())).hit.unwrap().center();
        click(&mut app, &ctx, option);
        for _ in 0..3 { settle(&mut app, &ctx); }
        let at = prompt_top(&app, &selected).expect("the position was loaded");
        assert!((-1.0..=hird_core::timeline::MARGIN + 1.0).contains(&at), "prompt at the top of the view: {at}");
        assert!(app.demo.as_ref().unwrap().requests().iter().any(|(_, method, params)| method == "thread/read" && params["around"] == selected.as_str()));

        crate::timeline::go(&mut app, &key, true);
        settle(&mut app, &ctx);
        assert!((prompt_top(&app, &next).unwrap() - hird_core::timeline::MARGIN).abs() < 2.0);
        crate::timeline::go(&mut app, &key, false);
        settle(&mut app, &ctx);
        assert!((prompt_top(&app, &selected).unwrap() - hird_core::timeline::MARGIN).abs() < 5.0);
    }

    #[test]
    fn keyboard_timeline_cursor_has_an_accessible_identity_and_jumps_only_on_enter() {
        use egui::{Key, Modifiers};
        let ctx = egui::Context::default();
        let mut app = with_unloaded_prompts(&ctx);
        let key = threads::parser();
        let target = hird_protocol::ItemId::new("pl0-u");
        let focus = egui::Id::unique(("thread-timeline", &key));
        ctx.enable_accesskit();
        settle(&mut app, &ctx);
        assert!(app.client.state.transcripts[&key].item(&target).is_none());
        ctx.memory_mut(|mem| mem.request_focus(focus));
        let send = |app: &mut HirdApp, key| {
            frame(app, &ctx, [true, false].into_iter().map(|pressed| Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE }).collect());
        };
        send(&mut app, Key::End);
        send(&mut app, Key::Home);
        send(&mut app, Key::ArrowDown);
        send(&mut app, Key::ArrowDown);
        let up = [true, false].into_iter().map(|pressed| Event::Key {
            key: Key::ArrowUp, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE,
        }).collect();
        let out = draw(&mut app, &ctx, up);
        assert_eq!(app.ui.timeline.cursor.as_ref().map(|(_, id)| id), Some(&target));
        #[cfg(feature = "desktop")]
        {
            let update = out.platform_output.accesskit_update.unwrap();
            let node = update.nodes.iter().find(|(id, _)| *id == focus.accesskit_id()).unwrap();
            let active = focus.with(&target).accesskit_id();
            assert_eq!(node.1.active_descendant(), Some(active));
            let option = update.nodes.iter().find(|(id, _)| *id == active).unwrap();
            assert_eq!(option.1.role(), egui::accesskit::Role::ListBoxOption);
            assert!(option.1.label().is_some_and(|label| !label.is_empty()));
        }
        #[cfg(not(feature = "desktop"))]
        let _ = out;
        assert!(app.client.state.transcripts[&key].item(&target).is_none());
        assert!(ctx.memory(|m| m.has_focus(focus)), "focus before Space {:?}", ctx.memory(|m| m.focused()));
        send(&mut app, Key::Space);
        assert!(app.ui.timeline.group.is_some(), "focus after Space {:?}, jump {:?}, anchors {:?}", ctx.memory(|m| m.focused()), app.ui.timeline.go_to, crate::anchors::snapshot(&ctx).keys().filter(|id| id.starts_with("menu")).collect::<Vec<_>>());
        send(&mut app, Key::Escape);
        assert!(app.ui.timeline.group.is_none());
        assert!(ctx.memory(|m| m.has_focus(focus)));
        send(&mut app, Key::Enter);
        settle(&mut app, &ctx);
        assert!(app.demo.as_ref().unwrap().requests().iter().any(|(_, method, params)| method == "thread/read" && params["around"] == "pl0-u"));
        let absolute_top = prompt_top(&app, &target).unwrap();
        assert!((0.0..=hird_core::timeline::MARGIN + 1.0).contains(&absolute_top), "{absolute_top}");
    }

    #[test]
    fn hovering_a_message_shows_its_time_without_moving_anything() {
        let ctx = egui::Context::default();
        let mut app = app(&ctx);
        let texts = settle(&mut app, &ctx);
        let tops = view_tops(&app);
        let (_, bubble) = texts.iter().find(|(s, _)| s == "Merge it when CI is green.").expect("the last prompt").clone();
        // Away from it: no time under it.
        let away = frame(&mut app, &ctx, vec![Event::PointerMoved(pos2(500.0, 5.0))]);
        let time = hird_core::time::message_time(NOW, NOW - 7 * 60, app.zone);
        assert!(!away.iter().any(|(s, _)| *s == time), "{time} shown without hover");
        let over = frame(&mut app, &ctx, vec![Event::PointerMoved(bubble.center())]);
        let shown = frame(&mut app, &ctx, vec![Event::PointerMoved(bubble.center())]);
        let stamp = shown.iter().chain(&over).find(|(s, _)| *s == time).map(|(_, r)| *r).expect("the time under the hovered message");
        assert!(stamp.top() >= bubble.bottom(), "under the message");
        assert!((stamp.right() - bubble.right()).abs() < 24.0, "under the bubble's right edge");
        // The same text, in the same places.
        assert_eq!(view_tops(&app), tops);
        let (_, again) = shown.iter().find(|(s, _)| s == "Merge it when CI is green.").expect("still there");
        assert_eq!(*again, bubble);
    }

    #[test]
    fn message_source_discloses_the_renderer_without_moving_the_message() {
        use hird_protocol::{ItemBody, ItemId, MessageClientKind, MessageDevice, MessageSource};

        let ctx = egui::Context::default();
        let mut app = app(&ctx);
        settle(&mut app, &ctx);
        let key = threads::parser();
        let id = ItemId::new("pl31-u");
        let state = &mut app.client.state;
        let client_id = state.client_id.clone().unwrap();
        let t = state.transcripts.get_mut(&key).unwrap();
        let mut item = t.item(&id).unwrap().clone();
        let ItemBody::UserMessage(message) = &mut item.body else { panic!("expected a prompt") };
        message.sent_from = Some(MessageSource::Device {
            device: MessageDevice { hostname: "workstation".into(), kind: MessageClientKind::Egui },
            client_id,
        });
        t.upsert(item, t.revision + 1);
        let texts = settle(&mut app, &ctx);
        assert!(!texts.iter().any(|(s, _)| s.contains("Sent from")), "older hub");
        app.client.state.hub.message_source = true;
        let texts = settle(&mut app, &ctx);
        let bubble = texts.iter().find(|(s, _)| s == "Merge it when CI is green.").unwrap().1;
        let tops = view_tops(&app);
        let hover = frame(&mut app, &ctx, vec![Event::PointerMoved(bubble.center())]);
        assert!(hover.iter().any(|(s, _)| s.ends_with("Sent from workstation")));
        let past_click_window = |app: &mut HirdApp| {
            let now = ctx.input(|i| i.time);
            let delay = ctx.options(|o| o.input_options.max_double_click_delay);
            painted_text(draw_at(app, &ctx, vec![], Some(now + delay + 0.01)))
        };
        let short = |texts: &[(String, Rect)]| texts.iter().any(|(s, _)| s.ends_with("Sent from workstation"));
        let long = |texts: &[(String, Rect)]| texts.iter().any(|(s, _)| s.ends_with("Sent from workstation (egui)"));
        ctx.enable_accesskit();
        click(&mut app, &ctx, bubble.center());
        assert!(short(&frame(&mut app, &ctx, vec![])));
        assert!(long(&past_click_window(&mut app)));
        assert!(long(&frame(&mut app, &ctx, vec![Event::PointerMoved(pos2(500.0, 5.0))])));
        let bubble_focus = ctx.memory(|m| m.focused()).unwrap();
        let space = |pressed| Event::Key {
            key: egui::Key::Space, physical_key: None, pressed, repeat: false, modifiers: egui::Modifiers::NONE,
        };
        frame(&mut app, &ctx, vec![space(true), space(false)]);
        assert!(short(&frame(&mut app, &ctx, vec![Event::PointerMoved(bubble.center())])));

        let word = pos2(bubble.left() + 20.0, bubble.center().y);
        for _ in 0..2 {
            click(&mut app, &ctx, word);
        }
        assert!(short(&past_click_window(&mut app)), "selecting a word keeps the source collapsed");
        let (start, end) = app.ui.textsel.selection().unwrap().ordered();
        assert!(end.ch - start.ch < "Merge it when CI is green.".len());

        #[cfg(feature = "desktop")]
        {
            use egui::accesskit::{Action, ActionRequest, TreeId};
            let activate = Event::AccessKitActionRequest(ActionRequest {
                action: Action::Click, target_tree: TreeId::ROOT, target_node: bubble_focus.accesskit_id(), data: None,
            });
            assert!(long(&frame(&mut app, &ctx, vec![activate])));
        }
        #[cfg(not(feature = "desktop"))]
        {
            ctx.memory_mut(|m| m.request_focus(bubble_focus));
            assert!(long(&frame(&mut app, &ctx, vec![space(true), space(false)])));
        }

        for _ in 0..3 {
            click(&mut app, &ctx, word);
        }
        assert!(long(&past_click_window(&mut app)), "selecting the paragraph keeps the source expanded");
        let (start, end) = app.ui.textsel.selection().unwrap().ordered();
        assert_eq!(end.ch - start.ch, "Merge it when CI is green.".len());
        ctx.memory_mut(|m| m.request_focus(bubble_focus));
        assert!(short(&frame(&mut app, &ctx, vec![space(true), space(false)])));

        let start = pos2(bubble.left() + 4.0, bubble.center().y);
        let end = pos2(bubble.right() - 4.0, bubble.center().y);
        let button = |pos, pressed| Event::PointerButton {
            pos, button: PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE,
        };
        frame(&mut app, &ctx, vec![Event::PointerMoved(start), button(start, true)]);
        frame(&mut app, &ctx, vec![Event::PointerMoved(end)]);
        let dragged = frame(&mut app, &ctx, vec![button(end, false)]);
        assert!(app.ui.textsel.selection().is_some());
        assert!(dragged.iter().any(|(s, _)| s.ends_with("Sent from workstation")));
        assert_eq!(view_tops(&app), tops);
    }

    #[test]
    fn a_finished_turn_shows_worked_for_and_opens_on_click() {
        let ctx = egui::Context::default();
        let mut app = app(&ctx);
        let texts = settle(&mut app, &ctx);
        // The newest turn: one line and its answer; its commands are hidden.
        let (_, line) = texts.iter().rev().find(|(s, _)| s.starts_with("Worked for")).expect("a Worked for line").clone();
        assert!(texts.iter().any(|(s, _)| s == "Merged #128."));
        // A command, or the script group it folds into ("Ran 1 bash script").
        let commands = |t: &[(String, Rect)]| t.iter().filter(|(s, _)| s.starts_with("Ran cargo test") || s.contains("bash script")).count();
        assert_eq!(commands(&texts), 0, "the work is folded");
        click(&mut app, &ctx, line.center());
        let opened = settle(&mut app, &ctx);
        assert!(app.ui.worked.is_open(&threads::parser(), &"p-long-31".into()));
        assert!(commands(&opened) >= 1, "the work shows again");
        assert!(opened.iter().any(|(s, _)| s == "Merged #128."), "the answer is still there");
    }
}
