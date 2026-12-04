//! The timeline at the left edge of the transcript (D153): a narrow column of short muted
//! dashes, one per prompt, the ones in view longer and brighter. Hovering a dash shows a small
//! card with that prompt's first line and time; clicking it scrolls there. Nothing here
//! animates: the column is redrawn with the transcript, which repaints only on a cause
//! (a scroll, the pointer, new items).
//!
//! What to draw comes from `yaac_core::timeline`; this module only paints and hit-tests.

use crate::anchors::PopupSurface as _;
use egui::{self, Rect, Sense, pos2, vec2};
use yaac_core::ThreadKey;
use yaac_core::time::Zone;
use yaac_core::timeline::{self as tl, Marker};
use yaac_protocol::ItemId;

use crate::app::YaacApp;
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
    pub force_inset: Option<yaac_core::history::Anchor>,
    /// The dashes as last drawn, in screen coordinates (tests click them).
    pub dashes: Vec<Rect>,
    /// An expanded dash when several prompts share one mark.
    group: Option<ItemId>,
    cursor: Option<(ThreadKey, ItemId)>,
}

/// "Go to previous / next message" (Alt+PageUp / Alt+PageDown): the prompt before or after the
/// view, from what was last drawn.
pub(crate) fn go(app: &mut YaacApp, key: &ThreadKey, forward: bool) {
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

/// Draw the column at the left of `area` (the transcript's visible rectangle). `tops` are the
/// prompts' tops in the transcript; `view` its visible range. Returns the prompt clicked.
#[allow(clippy::too_many_arguments, reason = "the drawing context of one column")]
pub(crate) fn show(ui: &mut egui::Ui, state: &mut TimelineUi, p: &Palette, key: &ThreadKey, area: Rect, markers: &[Marker<'_>], in_view: std::ops::Range<usize>, now: i64, zone: Zone) -> Option<ItemId> {
    use crate::{ux, ux_side};
    use yaac_core::design::{menu, row, space};
    use egui::Key;

    state.dashes.clear();
    let col = Rect::from_min_max(pos2(area.left(), area.top() + tl::END_INSET), pos2(area.left() + tl::COLUMN, area.bottom() - tl::END_INSET));
    let len = markers.len();
    let layout = tl::marker_layout(markers, col.height());
    if layout.dashes.is_empty() {
        state.group = None;
        return None;
    }
    let prompt = |i: usize| markers.get(i).map(|e| (e.item, e.title, e.at));
    let index_of = |id: &ItemId| markers.iter().position(|marker| marker.item == id);
    let id = egui::Id::unique(("thread-timeline", key));
    let resp = ui.interact(col, id, Sense::click());
    let cells = tl::cells(&layout, col.height());
    let cell_rect = |cell: &tl::Cell| Rect::from_min_size(pos2(col.left(), col.top() + cell.top), egui::Vec2::splat(row::ICON_HIT));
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
    let focus = state.cursor.as_ref().filter(|(k, _)| k == key).and_then(|(_, item)| index_of(item));
    let visible = markers.iter().position(|entry| entry.prompt == Some(in_view.start));
    let mut cursor = state.force_cursor.or(focus).or(visible).unwrap_or(0).min(len - 1);
    let mut chosen = None;
    if resp.has_focus() && state.group.is_none() {
        ui.memory_mut(|m| m.set_focus_lock_filter(id, egui::EventFilter { vertical_arrows: true, ..Default::default() }));
        let pressed = |k| ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, k));
        for (k, next) in [(Key::ArrowUp, cursor.saturating_sub(1)), (Key::ArrowDown, (cursor + 1).min(len - 1)), (Key::Home, 0), (Key::End, len - 1)] {
            if pressed(k) { cursor = next; }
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
    let x = col.left() + space::S;
    let has_prompt = |d: &tl::Dash| markers[d.first..=d.last].iter().any(|marker| marker.prompt.is_some());
    let boundary_x = |d: &tl::Dash| x + if has_prompt(d) { tl::DASH_LIT + space::XS } else { 0.0 };
    for (i, d) in layout.dashes.iter().enumerate() {
        let active = keyboard_focus && (d.first..=d.last).contains(&cursor);
        let hot = hovered == Some(i);
        let y = col.top() + d.y;
        if has_prompt(d) {
            let lit = markers[d.first..=d.last].iter().any(|marker| marker.prompt.is_some_and(|i| in_view.contains(&i)));
            let (length, color, width) = if active {
                (tl::DASH_LIT, p.focus, yaac_core::design::line::FOCUS)
            } else if hot || lit {
                (tl::DASH_LIT, p.text, space::HAIR * 1.5)
            } else {
                (tl::DASH, p.text2.gamma_multiply(0.55), space::HAIR * 1.5)
            };
            painter.hline(x..=x + length, y, egui::Stroke::new(width, color));
        }
        let mut mark = Rect::from_center_size(pos2(x + tl::DASH_LIT / 2.0, y), vec2(tl::DASH_LIT + space::XS, layout.pitch));
        let mut boundaries = markers[d.first..=d.last].iter().filter(|entry| entry.prompt.is_none()).peekable();
        if boundaries.peek().is_some() {
            let hollow = Rect::from_min_size(pos2(boundary_x(d), y - tl::BOUNDARY_HEIGHT / 2.0), vec2(tl::BOUNDARY_WIDTH, tl::BOUNDARY_HEIGHT));
            let color = p.text2.gamma_multiply(0.45);
            painter.rect_stroke(hollow, 0.0, egui::Stroke::new(yaac_core::design::line::HAIRLINE, color), egui::StrokeKind::Inside);
            mark = if has_prompt(d) { mark.union(hollow) } else { hollow };
            // The hollow mark itself is passive. Its shared 32-point cell owns the hit.
            for entry in boundaries {
                ux_side::record_visible(ui, format!("timeline.compaction.{}", entry.item),
                    crate::anchors::Anchor { visual: hollow, hit: None, text: None });
            }
        }
        state.dashes.push(mark);
    }
    for cell in &cells {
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
    let group = state.force_group.or_else(|| state.group.as_ref().and_then(index_of));
    if let Some(i) = group {
        let range = cells.iter().find(|cell| cell.prompts.contains(&i)).map_or(i..i + 1, |cell| cell.prompts.clone());
        let anchor = cells.iter().find(|cell| cell.prompts.contains(&i)).map(cell_rect).unwrap_or(col);
        let title = if range.clone().any(|i| markers[i].prompt.is_none()) { tl::MIXED_GROUP_TITLE } else { tl::GROUP_TITLE };
        let mut entries = vec![ux_side::Entry::Section { id: "prompts".into(), label: title.into() }];
        entries.extend(range.clone().filter_map(|i| prompt(i).map(|(item, title, at)| {
            let mut row = ux_side::MenuRow::new(title).id(format!("timeline.prompt.{item}"));
            row.trailing = at.map(|at| yaac_core::time::message_time(now, at, zone));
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
    chosen
}

/// The pointer tooltip is on the popup surface and never takes the timeline's hits.
#[allow(clippy::too_many_arguments, reason = "the drawing context of one card")]
fn card(ui: &egui::Ui, p: &Palette, at: egui::Pos2, title: &str, stamp: Option<i64>, more: usize, now: i64, zone: Zone) {
    use crate::{ux, ux_side};
    use yaac_core::design::{depth, menu, radius, space, text};
    let width = menu::WIDTH;
    let mut sub = stamp.map(|a| yaac_core::time::message_time(now, a, zone)).unwrap_or_default();
    if more > 0 {
        if !sub.is_empty() { sub.push_str(" · "); }
        sub.push_str(&format!("and {more} more"));
    }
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
    use yaac_core::attention::AttentionMap;
    use yaac_core::demo::{Scene, threads};

    use crate::app::YaacApp;

    const NOW: i64 = crate::app::STORY_NOW;

    /// The long conversation of screens 100–104, open.
    fn app(ctx: &egui::Context) -> YaacApp {
        let mut app = crate::app::tests::demo_app(ctx);
        if let Some(h) = &app.demo {
            h.play(Scene::LongConversation);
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
    fn draw(app: &mut YaacApp, ctx: &egui::Context, events: Vec<Event>) -> egui::FullOutput {
        draw_at(app, ctx, events, None)
    }

    fn draw_at(app: &mut YaacApp, ctx: &egui::Context, events: Vec<Event>, time: Option<f64>) -> egui::FullOutput {
        let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 800.0))), events, time, ..Default::default() };
        let key = threads::parser();
        let mut actions = Vec::new();
        let mut out = ctx.run_ui(input, |ui| {
            crate::anchors::clear(ui.ctx());
            crate::ux_side::note_input(ui.ctx());
            let map = AttentionMap::compute(&app.client.state);
            crate::thread::transcript(ui, app, &map, &key, NOW, &mut actions);
        });
        app.apply(actions);
        app.pump_demo();
        out.textures_delta.clear();
        out
    }

    fn frame(app: &mut YaacApp, ctx: &egui::Context, events: Vec<Event>) -> Vec<(String, Rect)> {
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

    fn settle(app: &mut YaacApp, ctx: &egui::Context) -> Vec<(String, Rect)> {
        let mut last = Vec::new();
        for _ in 0..8 {
            last = frame(app, ctx, vec![]);
        }
        last
    }

    fn click(app: &mut YaacApp, ctx: &egui::Context, at: Pos2) {
        let press = |pressed| Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
        frame(app, ctx, vec![Event::PointerMoved(at)]);
        frame(app, ctx, vec![press(true)]);
        frame(app, ctx, vec![press(false)]);
    }

    fn prompt_top(app: &YaacApp, id: &yaac_protocol::ItemId) -> Option<f32> {
        let (_, entries, view_top) = app.ui.timeline.last.as_ref().expect("drawn");
        entries.iter().find(|(item, _)| item == id).map(|(_, top)| top - view_top)
    }

    fn view_tops(app: &YaacApp) -> Vec<f32> {
        let (_, entries, view_top) = app.ui.timeline.last.as_ref().unwrap();
        entries.iter().map(|(_, top)| top - view_top).collect()
    }

    #[test]
    fn clicking_a_grouped_dash_loads_and_scrolls_to_the_selected_prompt() {
        let ctx = egui::Context::default();
        let mut app = app(&ctx);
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
        let cell = crate::anchors::snapshot(&ctx).iter().filter(|(id, _)| id.starts_with("timeline.cell."))
            .filter(|(_, anchor)| anchor.hit.is_some_and(|r| r.bottom() > dashes[index].center().y))
            .min_by(|(_, a), (_, b)| a.visual.top().total_cmp(&b.visual.top())).unwrap().1.hit.unwrap().center();
        click(&mut app, &ctx, cell);
        // The cell opens the prompt list. Selecting the exact prompt is what reads it.
        frame(&mut app, &ctx, vec![]);
        assert!(app.client.state.transcripts[&key].item(&selected).is_none());
        let anchors = crate::anchors::snapshot(&ctx);
        let option = anchors.get(&menu).unwrap_or_else(|| panic!("group {:?} for {selected}: {:?}", app.ui.timeline.group, anchors.keys().filter(|k| k.starts_with("menu") || k.starts_with("timeline")).collect::<Vec<_>>())).hit.unwrap().center();
        click(&mut app, &ctx, option);
        for _ in 0..3 { settle(&mut app, &ctx); }
        let at = prompt_top(&app, &selected).expect("the position was loaded");
        assert!((-1.0..=yaac_core::timeline::MARGIN + 1.0).contains(&at), "prompt at the top of the view: {at}");
        assert!(app.demo.as_ref().unwrap().requests().iter().any(|(_, method, params)| method == "thread/read" && params["around"] == selected.as_str()));

        crate::timeline::go(&mut app, &key, true);
        settle(&mut app, &ctx);
        assert!((prompt_top(&app, &next).unwrap() - yaac_core::timeline::MARGIN).abs() < 2.0);
        crate::timeline::go(&mut app, &key, false);
        settle(&mut app, &ctx);
        assert!((prompt_top(&app, &selected).unwrap() - yaac_core::timeline::MARGIN).abs() < 5.0);
    }

    #[test]
    fn keyboard_timeline_cursor_has_an_accessible_identity_and_jumps_only_on_enter() {
        use egui::{Key, Modifiers};
        let ctx = egui::Context::default();
        let mut app = app(&ctx);
        let key = threads::parser();
        let target = yaac_protocol::ItemId::new("pl0-u");
        let focus = egui::Id::unique(("thread-timeline", &key));
        ctx.enable_accesskit();
        settle(&mut app, &ctx);
        assert!(app.client.state.transcripts[&key].item(&target).is_none());
        ctx.memory_mut(|mem| mem.request_focus(focus));
        let send = |app: &mut YaacApp, key| {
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
        assert!((0.0..=yaac_core::timeline::MARGIN + 1.0).contains(&absolute_top), "{absolute_top}");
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
        let time = yaac_core::time::message_time(NOW, NOW - 7 * 60, app.zone);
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
        use yaac_protocol::{ItemBody, ItemId, MessageClientKind, MessageDevice, MessageSource};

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
        let past_click_window = |app: &mut YaacApp| {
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
        let commands = |t: &[(String, Rect)]| t.iter().filter(|(s, _)| s.starts_with("Ran cargo test")).count();
        assert_eq!(commands(&texts), 0, "the work is folded");
        click(&mut app, &ctx, line.center());
        let opened = settle(&mut app, &ctx);
        assert!(app.ui.worked.is_open(&threads::parser(), &"p-long-31".into()));
        assert!(commands(&opened) >= 1, "the work shows again");
        assert!(opened.iter().any(|(s, _)| s == "Merged #128."), "the answer is still there");
    }
}
