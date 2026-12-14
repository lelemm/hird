//! Selectable text in the transcript, across items (docs/design/screens.md, "Text can be
//! selected and copied").
//!
//! egui's own label selection works within one frame's labels and drops a selection whose end
//! scrolls out of view, which the virtualised transcript does all the time. So the transcript
//! draws its text through [`SelCx`]: every galley is registered under a [`Unit`] (an item, a
//! file of a diff, a turn's summary) and a part number, painted with its share of the
//! selection, and its text remembered. The selection itself is [`hird_core::selection`]:
//! positions by item order, so units out of view still copy. Everywhere else (settings,
//! dialogs, the agents panel, cards) egui's selectable labels do the job.

use std::collections::BTreeMap;
use std::sync::Arc;

use egui::{self, Color32, Galley, Pos2, Rect, Response, Sense, Ui, text::CCursor, text_selection::CCursorRange};
use hird_core::ThreadKey;
use hird_core::selection::{Block, Clicks, Drag, Selection, TextPos, Texts, Unit, block_at, copy_text, word_at};

/// One galley drawn this frame.
#[derive(Clone, Debug)]
struct Placed {
    unit: Unit,
    part: usize,
    pos: Pos2,
    galley: Arc<Galley>,
    /// What a triple click selects here.
    block: Block,
}

impl Placed {
    fn rect(&self) -> Rect {
        Rect::from_min_size(self.pos, self.galley.size())
    }

    fn at(&self, p: Pos2) -> TextPos {
        let c = self.galley.cursor_from_pos(p - self.pos);
        TextPos::new(self.unit, self.part, c.index.0)
    }

    fn end(&self) -> TextPos {
        TextPos::new(self.unit, self.part, self.galley.text().chars().count())
    }

    /// The character under `p` (not the nearest caret: the one whose box holds the pointer).
    fn char_at(&self, p: Pos2) -> usize {
        let c = self.galley.cursor_from_pos(p - self.pos);
        let left = self.galley.pos_from_cursor(c).min.x + self.pos.x;
        if p.x < left { c.index.0.saturating_sub(1) } else { c.index.0 }
    }

    /// The word (`clicks` 2) or paragraph, line, or list item (3) under `p`.
    fn unit_at(&self, p: Pos2, clicks: u32) -> (TextPos, TextPos) {
        let text = self.galley.text();
        let at = self.char_at(p);
        let (a, b) = if clicks >= 3 { block_at(text, at, self.block) } else { word_at(text, at) };
        (TextPos::new(self.unit, self.part, a), TextPos::new(self.unit, self.part, b))
    }
}

/// The transcript's selection state (view state, per window).
#[derive(Debug, Default)]
pub(crate) struct TextSel {
    pub drag: Drag,
    thread: Option<ThreadKey>,
    frame: Vec<Placed>,
    frame_texts: Texts,
    /// Semantic index of inline links in the currently drawn transcript.
    link_index: usize,
    opened_link: Option<String>,
    /// "Open in …" rows for an `http(s)` link in this transcript, set each frame (P747).
    pub(crate) link_open: Vec<hird_core::link_open::LinkOpenRow>,
    link_choice: Option<(String, hird_core::link_open::LinkOpenChoice)>,
    pub(crate) worktree_links: Option<crate::file_pane::FileLinkContext>,
    /// The parts of every unit as last drawn.
    texts: Texts,
    /// Original and displayed positions of files moved under an open summary.
    grouped_files: Vec<(Unit, Unit)>,
    /// Units drawn as one tinted block when they lie inside a selection (cards).
    pub whole: BTreeMap<Unit, Rect>,
    /// Double and triple clicks, counted at the press.
    clicks: Clicks,
    /// How many clicks the current press is, and where it went down.
    press: (u32, Pos2),
}

impl TextSel {
    /// Start a frame of `key`'s transcript.
    pub(crate) fn begin(&mut self, key: &ThreadKey) {
        if self.thread.as_ref() != Some(key) {
            *self = Self { thread: Some(key.clone()), ..Self::default() };
        }
        self.frame.clear();
        self.frame_texts.clear();
        self.link_index = 0;
        self.opened_link = None;
        self.link_choice = None;
        self.worktree_links = None;
        self.whole.clear();
    }

    /// A cached file must never contribute at both its activity and review positions.
    /// Reconcile the displayed layout so this also handles Collapse all and turn folding.
    pub(crate) fn group_files(&mut self, files: Vec<(Unit, Unit)>) {
        if self.grouped_files == files {
            return;
        }
        let previous: std::collections::BTreeSet<_> = self.grouped_files.iter().copied().collect();
        let current = files.iter().copied().collect();
        for &(source, review) in previous.symmetric_difference(&current) {
            self.texts.remove(&source);
            self.texts.remove(&review);
            if self.drag.selection.is_some_and(|s| [s.anchor.unit, s.focus.unit].iter()
                .any(|&unit| unit == source || unit == review))
            {
                self.drag.clear();
            }
        }
        self.grouped_files = files;
    }

    pub(crate) fn selection(&self) -> Option<Selection> {
        self.drag.selection.filter(|s| !s.is_empty())
    }

    pub(crate) fn tracks_selection_in(&self, key: &ThreadKey) -> bool {
        self.thread.as_ref() == Some(key) && self.drag.selection.is_some()
    }

    /// The transcript items (positions) the selection and the texts kept for it refer to.
    pub(crate) fn item_indices(&self) -> std::collections::BTreeSet<usize> {
        self.drag.items().chain(self.texts.keys().map(|unit| unit.item))
            .chain(self.grouped_files.iter().flat_map(|(source, review)| [source.item, review.item])).collect()
    }

    pub(crate) fn remap_items(&mut self, index: impl Fn(usize) -> Option<usize>) {
        self.drag.remap_items(&index);
        // Prepending history shifts both positions without changing their layout.
        self.grouped_files.retain_mut(|(source, review)| {
            let (Some(from), Some(to)) = (index(source.item), index(review.item)) else {
                self.texts.remove(review);
                return false;
            };
            source.item = from;
            review.item = to;
            true
        });
        self.texts = std::mem::take(&mut self.texts).into_iter().filter_map(|(mut unit, text)| {
            unit.item = index(unit.item)?;
            Some((unit, text))
        }).collect();
    }

    pub(crate) fn take_opened_link(&mut self) -> Option<String> {
        self.opened_link.take()
    }

    /// The link and the place the user chose in its menu's "Open in …" rows (P747).
    pub(crate) fn take_link_choice(&mut self) -> Option<(String, hird_core::link_open::LinkOpenChoice)> {
        self.link_choice.take()
    }

    /// The text position nearest `p`, and the word or paragraph there when a drag goes by
    /// `clicks` > 1 (just the position between rows and past the ends).
    fn nearest(&self, p: Pos2, clicks: u32) -> Option<(TextPos, (TextPos, TextPos))> {
        if self.frame.is_empty() {
            return None;
        }
        // On a row of text: the closest galley on that row.
        let on_row = self
            .frame
            .iter()
            .filter(|g| g.rect().y_range().contains(p.y))
            .min_by(|a, b| a.rect().distance_to_pos(p).total_cmp(&b.rect().distance_to_pos(p)));
        if let Some(g) = on_row {
            let t = g.at(p);
            return Some((t, if clicks > 1 { g.unit_at(p, clicks) } else { (t, t) }));
        }
        // Between rows or past the ends: the end of the last text above, or the start of the
        // first.
        let mut sorted: Vec<&Placed> = self.frame.iter().collect();
        sorted.sort_by_key(|g| (g.unit, g.part));
        let t = match sorted.iter().rev().find(|g| g.rect().top() <= p.y) {
            Some(g) => g.end(),
            None => TextPos::new(sorted[0].unit, sorted[0].part, 0),
        };
        Some((t, (t, t)))
    }

    /// Where `unit`'s first part was drawn this frame (tests drive the pointer there).
    #[cfg(test)]
    pub(crate) fn drawn(&self, unit: Unit) -> Option<Rect> {
        self.frame.iter().find(|g| g.unit == unit && g.part == 0).map(Placed::rect)
    }

    fn exact(&self, p: Pos2) -> Option<&Placed> {
        self.frame.iter().find(|g| g.rect().expand2(egui::vec2(0.0, 1.0)).contains(p))
    }

    /// After the frame's text is drawn: pointer input, the copy shortcut, and keeping the
    /// text of what was drawn. `area` is the transcript's visible rectangle. Returns true when
    /// the selection changed (the caller repaints).
    pub(crate) fn end(&mut self, ui: &Ui, area: Rect, overlay: Option<Rect>, data: impl FnMut(usize) -> Vec<(Unit, Vec<String>)>) -> bool {
        for (u, parts) in std::mem::take(&mut self.frame_texts) {
            self.texts.insert(u, parts);
        }
        let before = self.drag.selection;
        let (pressed, down, released, pos, copy, escape, shift, time) = ui.input(|i| {
            (
                i.pointer.primary_pressed(),
                i.pointer.primary_down(),
                i.pointer.primary_released(),
                i.pointer.interact_pos(),
                i.events.iter().any(|e| matches!(e, egui::Event::Copy | egui::Event::Cut)),
                i.key_pressed(egui::Key::Escape),
                i.modifiers.shift,
                i.time,
            )
        });
        let (delay, slop) = ui.ctx().options(|o| (o.input_options.max_double_click_delay, o.input_options.max_click_dist));
        // A press on something drawn over the transcript (its right-click menu, a popup, a
        // dialog) is not a press on the text: it neither starts nor clears a selection, so the
        // menu's Copy still has one to copy.
        let over = pos.is_some_and(|p| overlay.is_some_and(|r| r.contains(p))
            || ui.ctx().layer_id_at(p).is_some_and(|layer| layer != ui.layer_id()));
        if pressed && !over {
            let p = pos.unwrap_or_default();
            let n = self.clicks.press(time, [p.x, p.y], delay, slop);
            self.press = (n, p);
            let hit = Some(p).filter(|p| area.contains(*p)).and_then(|p| self.exact(p));
            let on_text = hit.map(|g| g.at(p));
            match (hit, on_text) {
                (Some(_), Some(t)) if shift => self.drag.shift_press(t),
                (Some(g), _) if n > 1 => {
                    let (a, b) = g.unit_at(p, n);
                    self.drag.press_unit(a, b);
                }
                _ => self.drag.press(on_text),
            }
            if on_text.is_some() {
                // One selection at a time: drop egui's own label selection.
                ui.ctx().plugin::<egui::text_selection::LabelSelectionState>().lock().clear_selection();
            }
        } else if down
            && self.drag.dragging()
            && let Some(p) = pos
            && let Some((t, unit)) = self.nearest(p, if self.drag.by_units() { self.press.0 } else { 1 })
        {
            self.drag.moved_by(t, unit);
        }
        if released {
            self.drag.release();
            let p = pos.unwrap_or(self.press.1);
            self.clicks.release(time, [p.x, p.y], p.distance(self.press.1) <= slop);
        }
        if escape && self.selection().is_some() {
            self.drag.clear();
        }
        if copy && self.selection().is_some() {
            let text = self.copy(data);
            ui.ctx().copy_text(text);
        }
        if self.drag.dragging() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
        }
        self.drag.selection != before
    }

    /// The selection as plain text, filling units that were never drawn from `data`.
    pub(crate) fn copy(&mut self, mut data: impl FnMut(usize) -> Vec<(Unit, Vec<String>)>) -> String {
        let Some(s) = self.selection() else { return String::new() };
        let (a, b) = s.ordered();
        // Every unit between the ends: drawn ones are in `texts` (exactly as drawn); the rest
        // come from the data.
        for item in a.unit.item..=b.unit.item {
            for (u, parts) in data(item) {
                self.texts.entry(u).or_insert(parts);
            }
        }
        copy_text(&s, &self.texts)
    }

    /// Whether `unit` lies wholly inside the selection (between its ends).
    pub(crate) fn covers(&self, unit: Unit) -> bool {
        self.selection().is_some_and(|s| {
            let (a, b) = s.ordered();
            a.unit < unit && unit < b.unit
        })
    }

    /// Autoscroll while a drag is held above or below the visible area.
    pub(crate) fn autoscroll(&self, ui: &Ui, area: Rect) {
        if !self.drag.dragging() {
            return;
        }
        let Some(p) = ui.input(|i| i.pointer.interact_pos()) else { return };
        let dy = if p.y < area.top() {
            (area.top() - p.y).min(40.0)
        } else if p.y > area.bottom() {
            -(p.y - area.bottom()).min(40.0)
        } else {
            0.0
        };
        if dy != 0.0 {
            ui.scroll_with_delta(egui::vec2(0.0, dy));
            ui.ctx().request_repaint();
        }
    }
}

/// Drawing context for one unit.
#[derive(Debug)]
pub(crate) struct SelCx<'a> {
    pub ts: &'a mut TextSel,
    pub unit: Unit,
}

impl SelCx<'_> {
    /// Keep a diagram's source in a selection that spans its preview.
    pub(crate) fn diagram(&mut self, source: &str) {
        self.ts.frame_texts.entry(self.unit).or_default().push(source.to_owned());
    }

    /// Paint `galley` at `pos` with its share of the selection, and register it.
    pub(crate) fn paint(&mut self, ui: &Ui, pos: Pos2, galley: Arc<Galley>, fallback: Color32) {
        self.paint_as(ui, pos, galley, fallback, Block::Paragraph);
    }

    /// [`SelCx::paint`] for text whose triple click selects `block` (a code block's line).
    fn paint_as(&mut self, ui: &Ui, pos: Pos2, galley: Arc<Galley>, fallback: Color32, block: Block) {
        let parts = self.ts.frame_texts.entry(self.unit).or_default();
        let part = parts.len();
        parts.push(galley.text().to_owned());
        let len = galley.text().chars().count();
        let mut shown = galley.clone();
        if let Some(sel) = self.ts.selection()
            && let Some((a, b)) = sel.range_in(self.unit, part, len)
        {
            let range = CCursorRange::two(CCursor::new(egui::text::CharIndex(a)), CCursor::new(egui::text::CharIndex(b)));
            egui::text_selection::visuals::paint_text_selection(&mut shown, ui.visuals(), &range, None);
        }
        // Inline code's rounded ground under the text (and under the selection's tint).
        crate::markdown::paint_code_grounds(ui.painter(), pos, &galley, ui.visuals().code_bg_color);
        ui.painter().galley(pos, shown, fallback);
        self.ts.frame.push(Placed { unit: self.unit, part, pos, galley, block });
    }

    /// A text block in the layout (like a label), selectable.
    pub(crate) fn label(&mut self, ui: &mut Ui, galley: Arc<Galley>, fallback: Color32) -> Response {
        self.label_as(ui, galley, fallback, Block::Paragraph)
    }

    fn label_as(&mut self, ui: &mut Ui, galley: Arc<Galley>, fallback: Color32, block: Block) -> Response {
        let (rect, resp) = ui.allocate_exact_size(galley.size(), Sense::hover());
        self.paint_as(ui, rect.min, galley, fallback, block);
        resp.on_hover_cursor(egui::CursorIcon::Text)
    }

    /// A code block's text: a triple click selects one line of it.
    pub(crate) fn code(&mut self, ui: &mut Ui, mut job: egui::text::LayoutJob, fallback: Color32) -> (Response, Arc<Galley>) {
        if job.wrap.max_width.is_infinite() {
            job.wrap.max_width = ui.available_width();
        }
        let g = ui.fonts_mut(|f| f.layout_job(job));
        (self.label_as(ui, g.clone(), fallback, Block::Line), g)
    }

    /// A layout job as a selectable label, wrapped to the available width.
    pub(crate) fn job(&mut self, ui: &mut Ui, mut job: egui::text::LayoutJob, fallback: Color32) -> Response {
        if job.wrap.max_width.is_infinite() {
            job.wrap.max_width = ui.available_width();
        }
        let g = ui.fonts_mut(|f| f.layout_job(job));
        self.label(ui, g, fallback)
    }

    /// Plain text in one font and colour, wrapped, selectable.
    pub(crate) fn text(&mut self, ui: &mut Ui, text: &str, font: egui::FontId, color: Color32) -> Response {
        let w = ui.available_width();
        let g = ui.fonts_mut(|f| f.layout(text.to_owned(), font, color, w));
        self.label(ui, g, color)
    }

    /// Give one logical link a focus stop, even when its text wraps across several lines.
    pub(crate) fn inline_link(&mut self, ui: &Ui, offset: usize, url: &str, label: &str, fragments: &[(Rect, f32)], (color, prose): (Color32, bool)) {
        use crate::anchors::{self, Anchor};
        use hird_core::design::line;

        let index = self.ts.link_index;
        self.ts.link_index += 1;
        let part = self.ts.frame_texts.get(&self.unit).map_or(0, Vec::len);
        let focus = ui.scope_id().with(("transcript-link", self.unit, part, offset));
        let enabled = crate::browser::openable(url)
            || self.ts.worktree_links.as_ref().is_some_and(|scope| scope.resolve(url).is_some());
        let anchor = format!("transcript.link.{index}");
        if enabled && ui.memory(|m| m.has_focus(focus)) {
            // Android Hyperlink activates with Enter. Suppress egui's synthetic Space click.
            ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Space));
        }
        let mut hovered = false;
        let mut activated = false;
        let link_rect = fragments.iter().fold(Rect::NOTHING, |bounds, (ink, _)| {
            bounds.union(crate::ux::trim_hit_width(ui, *ink))
        });
        let keyboard_visible = ui.clip_rect().expand(0.05).contains_rect(link_rect);
        for (line, (ink, _)) in fragments.iter().filter(|(ink, _)| ink.intersect(ui.clip_rect()).is_positive()).enumerate() {
            let hit = crate::ux::trim_hit_width(ui, *ink);
            let (id, sense) = match (enabled, line) {
                (true, 0) => (focus, Sense::click()),
                (true, _) => (focus.with(line), Sense::CLICK),
                (false, _) => (focus.with(line), Sense::hover()),
            };
            let response = crate::ux::interact(ui, hit, id, sense);
            if enabled && line == 0 {
                response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Link, true, label));
                ui.ctx().accesskit_node_builder(id, |node| node.set_description(url));
                if !keyboard_visible && (response.gained_focus() || crate::ux_side::last_input_was_key(ui.ctx())) {
                    crate::ux::reveal_focus(ui, focus, link_rect);
                }
            }
            // A shift click belongs to the existing text selection, as does a drag.
            let pointer = response.clicked_by(egui::PointerButton::Primary);
            let selecting = pointer && (ui.input(|i| i.modifiers.shift) || (self.ts.drag.dragging() && self.ts.selection().is_some()));
            if enabled && response.clicked() && !selecting && (pointer || keyboard_visible) {
                response.ctx.memory_mut(|m| m.request_focus(focus));
                activated = true;
            }
            hovered |= response.hovered();
            if enabled {
                response.context_menu(|ui| {
                    let copy = ui.button("Copy link");
                    anchors::record(ui.ctx(), format!("{anchor}.copy"), Anchor {
                        visual: copy.rect, hit: Some(copy.rect), text: None,
                    });
                    if copy.clicked() {
                        ui.ctx().copy_text(url.to_owned());
                        ui.close();
                    }
                    if hird_core::link_open::openable(url) {
                        for row in &self.ts.link_open {
                            let item = ui.button(&row.label);
                            anchors::record(ui.ctx(), format!("{anchor}.{}", row.id), Anchor {
                                visual: item.rect, hit: Some(item.rect), text: None,
                            });
                            if item.clicked() {
                                self.ts.link_choice = Some((url.to_owned(), row.choice.clone()));
                                ui.close();
                            }
                        }
                    }
                });
                response.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(url);
            } else {
                response.on_hover_text(hird_core::transcript::LINK_SCHEME_REASON);
            }
            let name = if line == 0 { anchor.clone() } else { format!("{anchor}.line.{line}") };
            anchors::record_visible(ui.ctx(), ui.clip_rect(), name, Anchor {
                visual: *ink, hit: enabled.then_some(hit), text: Some(*ink),
            });
        }
        let focused = keyboard_visible && ui.memory(|m| m.has_focus(focus));
        let state = crate::ux::with_forced(ui.ctx(), &anchor, hird_core::design::Interaction { hovered, focused, ..Default::default() });
        if enabled && (prose || state.hovered || state.focused) {
            for (ink, baseline) in fragments {
                ui.painter().hline(ink.x_range(), baseline + line::HAIRLINE, egui::Stroke::new(line::HAIRLINE, color));
            }
        }
        if activated {
            self.ts.opened_link = Some(url.to_owned());
        }
    }

    /// A unit drawn by other widgets (a card): tinted as a whole while it lies inside a
    /// selection, so the user sees it will be copied.
    pub(crate) fn whole(&mut self, ui: &Ui, rect: Rect) {
        if self.ts.covers(self.unit) {
            ui.painter().rect_filled(rect, 6.0, ui.visuals().selection.bg_fill.gamma_multiply(0.6));
        }
        self.ts.whole.insert(self.unit, rect);
    }
}

#[cfg(test)]
mod tests {
    //! Driven through a headless egui context with simulated pointer and key events.
    use egui::{Event, FontId, OutputCommand, PointerButton, RawInput, pos2, vec2};

    use super::*;

    const TEXTS: [&str; 6] = [
        "First message, about the frame decoder.",
        "Ran cargo test · passed",
        "Third item in the middle.",
        "Fourth item: the length prefix counts the kind byte.",
        "Fifth item.",
        "Sixth and last item of the transcript.",
    ];

    fn key() -> ThreadKey {
        ThreadKey::new(hird_protocol::TargetId::new("local"), hird_protocol::ThreadId::new("t"))
    }

    /// One frame drawing `units` (a virtualised window onto TEXTS) with `events`.
    fn frame(ctx: &egui::Context, ts: &mut TextSel, units: &[usize], events: Vec<Event>, t: f64) -> egui::FullOutput {
        frame_with(ctx, ts, units, events, t, egui::Modifiers::NONE)
    }

    fn frame_with(ctx: &egui::Context, ts: &mut TextSel, units: &[usize], mut events: Vec<Event>, t: f64, modifiers: egui::Modifiers) -> egui::FullOutput {
        events.insert(0, Event::ModifiersChanged(modifiers));
        let input = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))), events, time: Some(t), ..Default::default() };
        let mut out = ctx.run_ui(input, |ui| {
            ts.begin(&key());
            for &i in units {
                SelCx { ts, unit: Unit::new(i, 0) }.text(ui, TEXTS[i], FontId::proportional(14.0), Color32::WHITE);
                ui.add_space(8.0);
            }
            let area = ui.max_rect();
            ts.end(ui, area, None, |n| vec![(Unit::new(n, 0), vec![TEXTS[n].to_owned()])]);
        });
        out.textures_delta.clear();
        out
    }

    #[test]
    fn context_menu_copies_destination_and_does_not_open_it() {
        const DEST: &str = "https://example.com/source?q=one%20two#anchor";
        let ctx = egui::Context::default();
        let mut ts = TextSel::default();
        crate::anchors::enable(true);
        let at = pos2(80.0, 25.0);
        let mut draw = |events| {
            let mut out = ctx.run_ui(RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(640.0, 480.0))),
                events, ..Default::default()
            }, |ui| {
                ts.begin(&key());
                let rect = Rect::from_center_size(at, vec2(100.0, 20.0));
                SelCx { ts: &mut ts, unit: Unit::new(0, 0) }.inline_link(
                    ui, 0, DEST, "different displayed label", &[(rect, rect.bottom())], (Color32::WHITE, true),
                );
            });
            out.textures_delta.clear();
            assert!(ts.take_opened_link().is_none());
            copied(&out)
        };
        let button = |pos, button, pressed| Event::PointerButton {
            pos, button, pressed, modifiers: Default::default(),
        };
        draw(vec![]);
        draw(vec![Event::PointerMoved(at)]);
        draw(vec![button(at, PointerButton::Secondary, true)]);
        draw(vec![button(at, PointerButton::Secondary, false)]);
        draw(vec![]);
        let copy = crate::anchors::snapshot(&ctx)["transcript.link.0.copy"].visual.center();
        draw(vec![Event::PointerMoved(copy)]);
        draw(vec![button(copy, PointerButton::Primary, true)]);
        assert_eq!(draw(vec![button(copy, PointerButton::Primary, false)]).as_deref(), Some(DEST));
    }

    fn placed(ts: &TextSel, unit: usize) -> Rect {
        ts.frame.iter().find(|g| g.unit.item == unit).map(Placed::rect).unwrap()
    }

    fn press(p: Pos2, pressed: bool) -> Event {
        Event::PointerButton { pos: p, button: PointerButton::Primary, pressed, modifiers: Default::default() }
    }

    fn copied(out: &egui::FullOutput) -> Option<String> {
        out.platform_output.commands.iter().find_map(|c| match c {
            OutputCommand::CopyText(s) => Some(s.clone()),
            _ => None,
        })
    }

    #[test]
    fn a_drag_across_items_copies_them_in_reading_order_even_after_they_scroll_away() {
        let ctx = egui::Context::default();
        let mut ts = TextSel::default();
        // Units 0..=3 are on screen.
        frame(&ctx, &mut ts, &[0, 1, 2, 3], vec![], 0.0);
        let r0 = placed(&ts, 0);
        // Press in the middle of the first message.
        let start = pos2(r0.left() + r0.width() * 0.45, r0.center().y);
        frame(&ctx, &mut ts, &[0, 1, 2, 3], vec![Event::PointerMoved(start), press(start, true)], 0.1);
        // The list scrolls: units 0 and 1 leave the view, 4 and 5 arrive. Drag into unit 5.
        frame(&ctx, &mut ts, &[2, 3, 4, 5], vec![], 0.2);
        let r5 = placed(&ts, 5);
        let end = pos2(r5.left() + r5.width() * 0.3, r5.center().y);
        frame(&ctx, &mut ts, &[2, 3, 4, 5], vec![Event::PointerMoved(end)], 0.3);
        frame(&ctx, &mut ts, &[2, 3, 4, 5], vec![press(end, false)], 0.4);
        let sel = ts.selection().expect("a selection");
        assert_eq!((sel.anchor.unit.item, sel.focus.unit.item), (0, 5));
        let out = frame(&ctx, &mut ts, &[2, 3, 4, 5], vec![Event::Copy], 0.5);
        let text = copied(&out).expect("Ctrl+C copies");
        let (a, b) = (sel.anchor.ch, sel.focus.ch);
        let first: String = TEXTS[0].chars().skip(a).collect();
        let last: String = TEXTS[5].chars().take(b).collect();
        let want = [first, TEXTS[1].into(), TEXTS[2].into(), TEXTS[3].into(), TEXTS[4].into(), last].join("\n\n");
        assert_eq!(text, want);
        assert!(a > 0 && b > 0 && b < TEXTS[5].chars().count(), "both ends are mid-item");
    }

    #[test]
    fn a_click_selects_nothing_and_escape_clears() {
        let ctx = egui::Context::default();
        let mut ts = TextSel::default();
        frame(&ctx, &mut ts, &[0, 1, 2], vec![], 0.0);
        let r1 = placed(&ts, 1);
        let p = r1.center();
        frame(&ctx, &mut ts, &[0, 1, 2], vec![Event::PointerMoved(p), press(p, true)], 0.1);
        frame(&ctx, &mut ts, &[0, 1, 2], vec![press(p, false)], 0.2);
        assert!(ts.selection().is_none(), "a click is a click");
        let out = frame(&ctx, &mut ts, &[0, 1, 2], vec![Event::Copy], 0.3);
        assert_eq!(copied(&out), None);
        // Select within one item, then press Escape.
        let a = pos2(r1.left() + 2.0, r1.center().y);
        frame(&ctx, &mut ts, &[0, 1, 2], vec![Event::PointerMoved(a), press(a, true)], 0.4);
        frame(&ctx, &mut ts, &[0, 1, 2], vec![Event::PointerMoved(p)], 0.5);
        frame(&ctx, &mut ts, &[0, 1, 2], vec![press(p, false)], 0.6);
        assert!(ts.selection().is_some());
        let esc = Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() };
        frame(&ctx, &mut ts, &[0, 1, 2], vec![esc], 0.7);
        assert!(ts.selection().is_none());
    }

    /// The middle of character `ch` of `unit`'s first part, as drawn.
    fn char_pos(ts: &TextSel, unit: usize, ch: usize) -> Pos2 {
        let g = ts.frame.iter().find(|g| g.unit.item == unit).unwrap();
        let a = g.galley.pos_from_cursor(CCursor::new(egui::text::CharIndex(ch)));
        let b = g.galley.pos_from_cursor(CCursor::new(egui::text::CharIndex(ch + 1)));
        g.pos + vec2((a.min.x + b.min.x) / 2.0, a.center().y)
    }

    fn click(ctx: &egui::Context, ts: &mut TextSel, units: &[usize], p: Pos2, n: usize, t: f64, shift: bool) {
        let modifiers = egui::Modifiers { shift, ..Default::default() };
        for k in 0..n {
            #[allow(clippy::cast_precision_loss, reason = "a few clicks")]
            let t = t + k as f64 * 0.1;
            let down = Event::PointerButton { pos: p, button: PointerButton::Primary, pressed: true, modifiers };
            let up = Event::PointerButton { pos: p, button: PointerButton::Primary, pressed: false, modifiers };
            frame_with(ctx, ts, units, vec![Event::PointerMoved(p), down], t, modifiers);
            frame_with(ctx, ts, units, vec![up], t + 0.03, modifiers);
        }
    }

    fn selected(ctx: &egui::Context, ts: &mut TextSel, units: &[usize], t: f64) -> Option<String> {
        copied(&frame(ctx, ts, units, vec![Event::Copy], t))
    }

    #[test]
    fn a_double_click_selects_the_word_a_triple_click_the_paragraph_and_shift_extends() {
        let ctx = egui::Context::default();
        let mut ts = TextSel::default();
        let units = [0, 1, 2, 3];
        frame(&ctx, &mut ts, &units, vec![], 0.0);
        // "Fourth item: the length prefix ..." — "length" starts at 17.
        let p = char_pos(&ts, 3, 19);
        click(&ctx, &mut ts, &units, p, 2, 1.0, false);
        assert_eq!(selected(&ctx, &mut ts, &units, 1.5).as_deref(), Some("length"));
        // A third click (in time) selects the paragraph.
        click(&ctx, &mut ts, &units, p, 3, 3.0, false);
        assert_eq!(selected(&ctx, &mut ts, &units, 3.5).as_deref(), Some(TEXTS[3]));
        // Double-click "decoder" in the first message, then shift-click into the third.
        let w = char_pos(&ts, 0, 32);
        click(&ctx, &mut ts, &units, w, 2, 5.0, false);
        assert_eq!(selected(&ctx, &mut ts, &units, 5.5).as_deref(), Some("decoder"));
        let e = char_pos(&ts, 2, 5);
        click(&ctx, &mut ts, &units, e, 1, 7.0, true);
        let got = selected(&ctx, &mut ts, &units, 7.5).unwrap();
        assert!(got.starts_with("decoder.\n\nRan cargo test") && got.ends_with("\n\nThird"), "{got:?}");
        // Slow clicks are single clicks: no selection.
        click(&ctx, &mut ts, &units, p, 1, 9.0, false);
        click(&ctx, &mut ts, &units, p, 1, 10.0, false);
        assert!(ts.selection().is_none());
    }

    #[test]
    fn a_triple_click_in_a_code_block_selects_the_line() {
        const CODE: &str = "fn main() {\n    let x = 1;\n}";
        let ctx = egui::Context::default();
        let mut ts = TextSel::default();
        let draw = |ctx: &egui::Context, ts: &mut TextSel, events: Vec<Event>, t: f64| {
            let input = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))), events, time: Some(t), ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| {
                ts.begin(&key());
                let mut job = egui::text::LayoutJob::default();
                job.append(CODE, 0.0, egui::TextFormat { font_id: FontId::monospace(14.0), color: Color32::WHITE, ..Default::default() });
                SelCx { ts, unit: Unit::new(0, 0) }.code(ui, job, Color32::WHITE);
                let area = ui.max_rect();
                ts.end(ui, area, None, |_| vec![(Unit::new(0, 0), vec![CODE.to_owned()])]);
            });
            out.textures_delta.clear();
            copied(&out)
        };
        draw(&ctx, &mut ts, vec![], 0.0);
        let p = char_pos(&ts, 0, 18);
        for k in 0..3 {
            let t = 1.0 + f64::from(k) * 0.1;
            draw(&ctx, &mut ts, vec![Event::PointerMoved(p), press(p, true)], t);
            draw(&ctx, &mut ts, vec![press(p, false)], t + 0.03);
        }
        assert_eq!(draw(&ctx, &mut ts, vec![Event::Copy], 2.0).as_deref(), Some("    let x = 1;"));
        // Two clicks: the identifier.
        for k in 0..2 {
            let t = 4.0 + f64::from(k) * 0.1;
            draw(&ctx, &mut ts, vec![Event::PointerMoved(p), press(p, true)], t);
            draw(&ctx, &mut ts, vec![press(p, false)], t + 0.03);
        }
        assert_eq!(draw(&ctx, &mut ts, vec![Event::Copy], 5.0).as_deref(), Some("let"));
    }
}
