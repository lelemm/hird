//! Dialogs (the UX refresh, spec-stage3 §B): one host and one layout for every dialog, drawn
//! from the shared descriptor [`hird_core::dialog_view::DialogView`].
//!
//! The host dims the window with the scrim and centres a card on it: `confirm` 440 or `form`
//! 560 wide, radius 12, the popup surface with the dialog shadow, padding 24; title (view
//! title 20/28 bold) · 16 · body · 24 · actions. The card is never taller than the window less
//! 24 at each end: beyond that the body scrolls (the painted scrollbar, in the card's right
//! padding) and the title and the actions stay put. The body is blocks 16 apart (paragraphs
//! 12): groups (a caption label · 4 · a value or controls · 4 · a caption line), S1 selectors,
//! status rows, checkboxes, disclosures.
//!
//! Keys, the same in every renderer (the rules are the descriptor's): Enter presses the
//! non-destructive primary ([`DialogView::enter_action`]) — never a destructive action, also
//! when it has the focus; Esc presses Cancel, except while an agent's request is pending; Tab
//! cycles inside the dialog (it is the modal layer: nothing behind it takes the pointer or the
//! focus); the dialog opens with the focus on its first field, or on Cancel when it is
//! destructive, and gives the focus back to what had it when it closes ([`end_pass`]).
//!
//! Every size and gap is a token; every colour a [`Palette`] role. Parts are anchored
//! `dialog.<id>.title`, `.field.<name>`, `.action.<name>`.

use crate::anchors::PopupSurface as _;
use std::sync::Arc;

use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, Galley, Id, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2, pos2, vec2};
use hird_core::design::sheet::{ButtonVariant, SelectorStyle};
use hird_core::design::{Interaction, Type, control, depth, icon, line, radius, row, space, text};
use hird_core::dialog_view::{ActionKind, Block, Control, DialogView, MenuEntry, Selector, Span, Tone, Value};

use crate::theme::Palette;
use crate::ux::{self, Painted, font};
use crate::ux_side::{self, Entry, MenuRow};

const PAD: f32 = depth::DIALOG_PAD;
const GAP: f32 = depth::DIALOG_GROUP_GAP;
/// A checkbox's line: its hit area (one UI line and the focus ring's band).
const CHECK_H: f32 = text::UI.line + line::FOCUS * 2.0;

/// What the user did in a dialog this frame.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Event {
    /// An action was pressed (by the pointer, Space, Enter where allowed, or Esc).
    Action(String),
    /// A field's text changed: its name and the new text.
    Edit(String, String),
    /// A checkbox was toggled.
    Toggle(String),
    /// A selector's menu chose an item: the selector's name and the item's id.
    Choose(String, String),
    /// A disclosure was opened or closed.
    Disclose(String),
    /// A control that is not an action was pressed (an icon action, Browse…, a button in the
    /// body, a list's own action), with its box (a calendar opens under it).
    Press(String, Rect),
}

/// Which states a sheet forces on the parts of a dialog (by part: `action.cancel`), beyond
/// what the scene forces by full anchor id ([`ux_side::forced`]).
pub(crate) type Forced = [(String, Interaction)];

// ── Measuring ────────────────────────────────────────────────────────────────────────────────

/// Text laid out at `w`, its lines exactly `t.line` apart.
pub(crate) fn wrapped(ui: &Ui, s: &str, t: Type, c: Color32, w: f32) -> Arc<Galley> {
    let mut job = LayoutJob::single_section(s.to_owned(), TextFormat { font_id: font(t), color: c, line_height: Some(t.line), ..TextFormat::default() });
    job.wrap.max_width = w;
    ui.fonts_mut(|f| f.layout_job(job))
}

fn prose(ui: &Ui, spans: &[Span], c: Color32, w: f32) -> Arc<Galley> {
    let mut job = LayoutJob::default();
    for s in spans {
        let t = Type { bold: s.bold, ..text::UI };
        job.append(&s.text, 0.0, TextFormat { font_id: font(t), color: c, line_height: Some(text::UI.line), ..TextFormat::default() });
    }
    job.wrap.max_width = w;
    ui.fonts_mut(|f| f.layout_job(job))
}

/// A text's height in whole lines of its role.
fn lines_h(g: &Galley, t: Type) -> f32 {
    (g.rows.len().max(1) as f32) * t.line
}

pub(crate) fn field_h(lines: u32) -> f32 {
    control::field_height(lines)
}

/// The height of a group's controls line, and whether a field under it shows an error.
fn controls_h(controls: &[Control]) -> (f32, bool) {
    let mut h: f32 = 0.0;
    let mut error = false;
    for c in controls {
        h = h.max(match c {
            Control::Field { lines, error: e, .. } => {
                error |= e.is_some();
                field_h(*lines)
            }
            Control::Selector(_) | Control::Icon { .. } | Control::Button { .. } => control::HEIGHT,
        });
    }
    (h, error)
}

/// The height of the open block of a disclosure.
fn reveal_h(ui: &Ui, body: Option<&str>, waiting: &str, w: f32) -> f32 {
    (reveal_galley(ui, body, waiting, w - space::M * 2.0, Color32::WHITE).size().y + space::M * 2.0).min(depth::DIALOG_REVEAL)
}

/// The revealed text laid out: mono 13/20, wrapped at `w` (code surfaces wrap; no sideways
/// scrolling), or the waiting line.
fn reveal_galley(ui: &Ui, body: Option<&str>, waiting: &str, w: f32, c: Color32) -> Arc<Galley> {
    let (t, f) = match body {
        Some(b) => (b, ux::mono()),
        None => (waiting, font(text::UI)),
    };
    let mut job = LayoutJob::single_section(t.to_owned(), TextFormat { font_id: f, color: c, line_height: Some(text::MONO.line), ..TextFormat::default() });
    job.wrap.max_width = w;
    ui.fonts_mut(|fo| fo.layout_job(job))
}

/// One block's height at width `w`.
fn block_h(ui: &Ui, b: &Block, w: f32) -> f32 {
    match b {
        Block::Prose { spans } => lines_h(&prose(ui, spans, Color32::WHITE, w), text::UI),
        Block::Group { label, value, caption } => {
            let mut h = lines_h(&wrapped(ui, label, text::CAPTION, Color32::WHITE, w), text::CAPTION) + space::LABEL_GAP;
            h += match value {
                Value::Text { text: t } => lines_h(&wrapped(ui, t, text::UI, Color32::WHITE, w), text::UI),
                Value::Controls { controls } => {
                    let (ch, error) = controls_h(controls);
                    ch + if error { space::XS + text::CAPTION.line } else { 0.0 }
                }
            };
            if let Some(c) = caption {
                h += space::XS + lines_h(&wrapped(ui, c, text::CAPTION, Color32::WHITE, w), text::CAPTION);
            }
            h
        }
        Block::Selector(s) => control::HEIGHT + s.caption.as_ref().map_or(0.0, |c| space::XS + lines_h(&wrapped(ui, c, text::CAPTION, Color32::WHITE, w), text::CAPTION)),
        Block::Status { text: t, .. } => lines_h(&wrapped(ui, t, text::UI, Color32::WHITE, w - row::SLOT - row::GAP), text::UI),
        Block::Check { .. } => CHECK_H,
        Block::Disclosure { is_open, body, waiting, .. } => {
            control::HEIGHT_SMALL + if *is_open { space::S + reveal_h(ui, body.as_deref(), waiting, w) } else { 0.0 }
        }
        Block::Button { .. } => control::HEIGHT_SMALL,
        Block::List(l) => row::ONE + list_h(l),
        // What it measured last pass (a first pass measures it).
        Block::Embedded { name } => ui.data(|d| d.get_temp::<f32>(embed_h_key(name))).unwrap_or(row::TWO),
    }
}

/// A list's surface: its rows (and note) inside the menu's padding, never taller than the
/// revealed block's max height.
fn list_h(l: &hird_core::dialog_view::ListView) -> f32 {
    let rows = l.items.len() + usize::from(l.note.is_some());
    (rows.max(1) as f32 * row::ONE + hird_core::design::menu::PAD * 2.0).min(depth::DIALOG_REVEAL)
}

/// The gap above block `i` (none above the first): 12 between two paragraphs, else 16.
fn gap_above(body: &[Block], i: usize) -> f32 {
    if i == 0 {
        0.0
    } else if matches!((&body[i - 1], &body[i]), (Block::Prose { .. }, Block::Prose { .. })) {
        depth::DIALOG_PROSE_GAP
    } else {
        GAP
    }
}

fn body_h(ui: &Ui, v: &DialogView, w: f32) -> f32 {
    v.body.iter().enumerate().map(|(i, b)| gap_above(&v.body, i) + block_h(ui, b, w)).sum()
}

/// The action area's most: three rows of buttons, 8 apart. Past it the actions that are not
/// pinned scroll inside it, the pinned ones (Cancel; Dismiss and Later) on a last row that
/// never scrolls away.
const ACTIONS_MAX: f32 = control::HEIGHT * 3.0 + space::S * 2.0;

/// The action row: each button's size (a label wider than the row wraps inside its button),
/// where it goes, whether part of the row scrolls, and the reason a disabled one gives.
struct ActionsLayout {
    sizes: Vec<Vec2>,
    /// The width each label wraps at, when it does.
    wraps: Vec<Option<f32>>,
    /// Each button's place: from the area's top-left — or, for one in the scrolled part, from
    /// the scrolled content's top-left. The buttons flow into rows 8 apart, in order (primary
    /// first; Cancel, or Dismiss and Later, last), never clipped, never wider than the row.
    places: Vec<Vec2>,
    /// When the row is taller than [`ACTIONS_MAX`]: the scrolled part's view and content
    /// heights (every action that is not pinned is in it).
    scroll: Option<(f32, f32)>,
    /// The reason a disabled action gives: inline after the last button when it fits, else on
    /// a caption line under the rows; its place.
    reason: Option<(String, Pos2, bool)>,
    height: f32,
}

const REASON_MIN: f32 = 96.0;

fn button_text<'a>(a: &'a hird_core::dialog_view::Action, hint: Option<&'a str>) -> ux::ButtonText<'a> {
    let variant = match a.kind {
        ActionKind::Primary => ButtonVariant::Primary,
        ActionKind::Danger => ButtonVariant::Destructive,
        ActionKind::Quiet | ActionKind::Cancel => ButtonVariant::Quiet,
    };
    ux::ButtonText { variant, label: &a.label, hint }
}

/// Buttons of `sizes` flowed into rows `w` wide, 8 apart: their places, the height, and where
/// the last row is (its top, its height, the x after its last button).
struct Flow {
    places: Vec<Vec2>,
    height: f32,
    last_y: f32,
    last_h: f32,
    end_x: f32,
}

fn flow(sizes: &[Vec2], w: f32) -> Flow {
    let widths: Vec<_> = sizes.iter().map(|s| s.x).collect();
    let rows = hird_core::shell_layout::wrap_rows(w, &widths, space::S, 0..sizes.len());
    let mut places = Vec::with_capacity(sizes.len());
    let (mut x, mut y, mut row_h) = (0.0_f32, 0.0_f32, 0.0_f32);
    for (n, row) in rows.into_iter().enumerate() {
        if n > 0 {
            y += row_h + space::S;
            x = 0.0;
            row_h = 0.0;
        }
        for i in row {
            let s = sizes[i];
            places.push(vec2(x, y));
            x += s.x + space::S;
            row_h = row_h.max(s.y);
        }
    }
    Flow { places, height: y + row_h, last_y: y, last_h: row_h, end_x: x }
}

fn actions_layout(ui: &Ui, v: &DialogView, w: f32) -> ActionsLayout {
    let (sizes, wraps): (Vec<Vec2>, Vec<Option<f32>>) = v.actions.iter().map(|a| ux::button_in(ui, &button_text(a, v.hint(a).as_deref()), w)).unzip();
    let all = flow(&sizes, w);
    let (pinned, free): (Vec<usize>, Vec<usize>) = (0..sizes.len()).partition(|&i| v.actions[i].pinned);
    let (places, scroll, last_y, last_h, end_x, rows_h) = if all.height <= ACTIONS_MAX || free.is_empty() {
        (all.places, None, all.last_y, all.last_h, all.end_x, all.height)
    } else {
        let f = flow(&free.iter().map(|&i| sizes[i]).collect::<Vec<_>>(), w);
        let pin = flow(&pinned.iter().map(|&i| sizes[i]).collect::<Vec<_>>(), w);
        let view = if pinned.is_empty() { ACTIONS_MAX } else { (ACTIONS_MAX - space::S - pin.height).max(control::HEIGHT) };
        let top = if pinned.is_empty() { view } else { view + space::S };
        let mut places = vec![Vec2::ZERO; sizes.len()];
        for (k, &i) in free.iter().enumerate() {
            places[i] = f.places[k];
        }
        for (k, &i) in pinned.iter().enumerate() {
            places[i] = pin.places[k] + vec2(0.0, top);
        }
        let (last_y, last_h, end_x) = if pinned.is_empty() { (0.0, control::HEIGHT, w + space::S) } else { (top + pin.last_y, pin.last_h, pin.end_x) };
        (places, Some((view, f.height)), last_y, last_h, end_x, top + pin.height)
    };
    let reason = v.actions.iter().find_map(|a| a.disabled.clone()).filter(|r| !r.is_empty());
    let (reason, height) = match reason {
        Some(r) => {
            let left = end_x - space::S + space::M;
            let fits = ux_side::width(ui, &r, font(text::CAPTION)) <= (w - left).max(0.0) && w - left >= REASON_MIN;
            if fits {
                (Some((r, pos2(left, last_y + (last_h - control::HEIGHT) / 2.0), true)), rows_h)
            } else {
                (Some((r, pos2(0.0, rows_h + space::XS), false)), rows_h + space::XS + text::CAPTION.line)
            }
        }
        None => (None, rows_h),
    };
    ActionsLayout { sizes, wraps, places, scroll, reason, height }
}

/// The card's size for `v` in a window `win_h` high, and its body's view and content heights.
pub(crate) struct Size {
    pub card: Vec2,
    pub title: f32,
    pub body_view: f32,
    pub body: f32,
}

pub(crate) fn size(ui: &Ui, v: &DialogView, win_h: f32) -> Size {
    let w = v.width.units();
    let inner = w - PAD * 2.0;
    let title = lines_h(&wrapped(ui, &v.title, text::TITLE, Color32::WHITE, inner), text::TITLE);
    let body = body_h(ui, v, inner);
    let actions = actions_layout(ui, v, inner).height;
    let fixed = PAD + title + if v.body.is_empty() { 0.0 } else { GAP } + depth::DIALOG_ACTIONS_GAP + actions + PAD;
    let max = (win_h - depth::DIALOG_MARGIN * 2.0).max(fixed + text::UI.line * 2.0);
    let body_view = body.min(max - fixed);
    Size { card: vec2(w, fixed + body_view), title, body_view, body }
}

// ── States and anchors ───────────────────────────────────────────────────────────────────────

/// One control an embedded region drew: what the host needs to apply its rules to it as to a
/// native one — its widget, what kind of control it is, its accessible name.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct EmbeddedControl {
    pub id: Id,
    pub kind: EmbedKind,
    pub name: String,
    /// Whether it can be used: a disabled input is neither a Tab stop nor the opening focus.
    pub enabled: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EmbedKind {
    /// A text field of `lines` lines: one line, Enter submits the dialog (after its edit); more,
    /// Enter is a new line.
    Field { lines: u32 },
    /// An input that is not text: a select, a choice, a checkbox, a toggle, a slider. Enter
    /// presses it.
    Choice,
    /// A link or another control that is not an input.
    Other,
}

impl EmbedKind {
    fn is_input(self) -> bool {
        !matches!(self, Self::Other)
    }
}

/// Draws an embedded region (`Block::Embedded`, by its name) in the `Ui` it is given — its
/// width is the body's, its height its own — and returns the controls it drew, in reading
/// order (they join the dialog's Tab order where the region stands, and its rules).
pub(crate) type Embed<'e> = &'e mut dyn FnMut(&mut Ui, &str) -> Vec<EmbeddedControl>;

fn embed_h_key(name: &str) -> Id {
    Id::unique(("ux-dialog-embed-h", name))
}

fn embed_ids_key(base: Id, name: &str) -> Id {
    base.with(("embed-ids", name))
}

struct Ctx<'a, 'e> {
    p: &'a Palette,
    /// Draws the embedded regions.
    embed: Option<Embed<'e>>,
    base: Id,
    /// The anchors' prefix: `dialog.<id>` (or a sheet cell's).
    prefix: String,
    forced: &'a Forced,
    events: Vec<Event>,
    /// Each field's accessible label (its group's label).
    labels: std::collections::HashMap<String, String>,
}

impl Ctx<'_, '_> {
    fn id(&self, part: &str) -> Id {
        self.base.with(part)
    }

    fn anchor(&self, part: &str) -> String {
        format!("{}.{part}", self.prefix)
    }

    /// The state of `part` from its response, with what the scene or the sheet forces on it.
    fn state(&self, resp: &egui::Response, part: &str) -> Interaction {
        let forced = self.forced.iter().find(|(k, _)| k == part).map(|(_, s)| *s).unwrap_or_default();
        ux_side::or(ux_side::state(resp, &self.anchor(part)), forced)
    }

    fn record(&self, ui: &Ui, part: &str, p: Painted) {
        ux_side::record_visible(ui, self.anchor(part), p);
        // Where it is, for what opens from it (a calendar under its icon): [`part_rect`].
        ui.data_mut(|d| d.insert_temp(self.id(part).with("rect"), p.hit));
    }
}

// ── The card ─────────────────────────────────────────────────────────────────────────────────

/// The dialog's surface: the dialog shadow, the popup fill, a hairline edge, radius 12.
pub(crate) fn surface(painter: &egui::Painter, p: &Palette, rect: Rect) {
    let d = depth::DIALOG;
    let alpha = if p.dark { d.dark } else { d.light };
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "small positive token values")]
    let shadow = egui::epaint::Shadow { offset: [0, d.y as i8], blur: d.blur as u8, spread: 0, color: Color32::from_black_alpha((alpha * 255.0 + 0.5) as u8) };
    painter.add(shadow.as_shape(rect, egui::CornerRadius::from(radius::MODAL)));
    painter.rect_filled(rect, radius::MODAL, p.raised);
    painter.rect_stroke(rect, radius::MODAL, Stroke::new(line::HAIRLINE, p.border), StrokeKind::Inside);
}

/// Draws `v` in the card `rect` (its size from [`size`]): its surface, title, body (scrolling
/// when `sz.body` is taller than its view) and actions. `base` keys its widgets; `prefix` its
/// anchors. Returns what the user did.
#[allow(clippy::too_many_arguments, reason = "a card, its view and how it is keyed and anchored")]
pub(crate) fn card(ui: &mut Ui, p: &Palette, rect: Rect, v: &DialogView, sz: &Size, base: Id, prefix: &str, forced: &Forced, embed: Option<Embed<'_>>) -> Vec<Event> {
    surface(ui.painter(), p, rect);
    // Everything in the card is on its raised surface: the raised hover and pressed fills.
    let p = &p.on_raised();
    let labels = v
        .body
        .iter()
        .flat_map(|b| b.controls())
        .filter_map(|n| v.field_label(n).map(|l| (n.to_owned(), l)))
        .collect();
    let mut cx = Ctx { p, embed, base, prefix: prefix.to_owned(), forced, events: Vec::new(), labels };
    crate::anchors::record(ui.ctx(), prefix.to_owned(), crate::anchors::Anchor { visual: rect, hit: None, text: None });
    let inner_w = rect.width() - PAD * 2.0;
    let left = rect.left() + PAD;
    // Title.
    let g = wrapped(ui, &v.title, text::TITLE, p.text, inner_w);
    let tr = Rect::from_min_size(pos2(left, rect.top() + PAD), g.size());
    ui.painter().galley(tr.min, g, p.text);
    crate::anchors::record(ui.ctx(), cx.anchor("title"), crate::anchors::Anchor { visual: tr, hit: None, text: Some(tr) });
    ui.data_mut(|d| d.insert_temp(base.with("title").with("rect"), tr));
    // Body.
    let body_top = rect.top() + PAD + sz.title + if v.body.is_empty() { 0.0 } else { GAP };
    let body = Rect::from_min_size(pos2(left, body_top), vec2(inner_w, sz.body_view));
    if sz.body > sz.body_view + 0.5 {
        let anchor = cx.anchor("body.scroll");
        let mut sa = egui::ScrollArea::vertical()
            .id_salt(base.with("body"))
            .max_height(sz.body_view)
            .auto_shrink([false, false])
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden);
        if let Some(y) = ux_side::take_scroll(ui.ctx(), &anchor) {
            sa = sa.vertical_scroll_offset(y);
        }
        let out = ui.scope_builder(egui::UiBuilder::new().max_rect(body), |ui| sa.show(ui, |ui| blocks(ui, &mut cx, v, inner_w))).inner;
        // A control that took the focus out of view: the body scrolls to it next pass.
        if let Some(want) = ui.data_mut(|d| {
            let w = d.get_temp::<Rect>(reveal_key());
            d.remove::<Rect>(reveal_key());
            w
        }) {
            let to = reveal_offset(out.inner_rect, out.state.clamped_offset().y, want).clamp(0.0, (sz.body - sz.body_view).max(0.0));
            if (to - out.state.clamped_offset().y).abs() > 0.5 {
                ux_side::request_scroll(ui.ctx(), &anchor, to);
            }
        }
        // The thumb in the card's right padding, beside the body.
        let area = Rect::from_min_max(body.min, pos2(rect.right(), body.bottom()));
        ux_side::scrollbar(ui, p, area, &out, &anchor);
    } else {
        ui.scope_builder(egui::UiBuilder::new().max_rect(body), |ui| blocks(ui, &mut cx, v, inner_w));
    }
    // Actions.
    let top = body.bottom() + depth::DIALOG_ACTIONS_GAP;
    actions(ui, &mut cx, v, pos2(left, top), inner_w);
    cx.events
}

fn reveal_key() -> Id {
    Id::unique("ux-dialog-reveal")
}

/// The offset that brings `want` into a view `view` scrolled to `offset`: the least move, none
/// when it shows already.
fn reveal_offset(view: Rect, offset: f32, want: Rect) -> f32 {
    if want.top() < view.top() {
        offset - (view.top() - want.top())
    } else if want.bottom() > view.bottom() {
        offset + (want.bottom() - view.bottom()).min(want.top() - view.top())
    } else {
        offset
    }
}

/// A control that has just taken the focus (as the dialog opens, or by Tab) is scrolled into
/// the body's view with 24 around it.
fn keep_in_view(ui: &Ui, resp: &egui::Response, rect: Rect) {
    if resp.gained_focus() {
        // The card scrolls its body to it after drawing it (`card`), the same way in every
        // renderer: egui's own scroll target does not reach the body past a nested area.
        ui.data_mut(|d| d.insert_temp(reveal_key(), rect.expand(space::XL)));
    }
}

fn blocks(ui: &mut Ui, cx: &mut Ctx<'_, '_>, v: &DialogView, w: f32) {
    ui.spacing_mut().item_spacing = Vec2::ZERO;
    for (i, b) in v.body.iter().enumerate() {
        let gap = gap_above(&v.body, i);
        if gap > 0.0 {
            ui.add_space(gap);
        }
        let h = block_h(ui, b, w);
        let (rect, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
        // Its own child: what a block lays out inside (a field's text) never moves the cursor
        // of the blocks under it.
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect).id_salt(("block", i)));
        block(&mut child, cx, b, rect);
    }
}

fn block(ui: &mut Ui, cx: &mut Ctx<'_, '_>, b: &Block, rect: Rect) {
    let p = cx.p;
    match b {
        Block::Prose { spans } => {
            let g = prose(ui, spans, p.text, rect.width());
            ui.painter().galley(rect.min, g, p.text);
        }
        Block::Group { label, value, caption } => {
            let g = wrapped(ui, label, text::CAPTION, p.text2, rect.width());
            let mut y = rect.top() + lines_h(&g, text::CAPTION);
            ui.painter().galley(rect.min, g, p.text2);
            y += space::LABEL_GAP;
            match value {
                Value::Text { text: t } => {
                    let g = wrapped(ui, t, text::UI, p.text, rect.width());
                    let h = lines_h(&g, text::UI);
                    ui.painter().galley(pos2(rect.left(), y), g, p.text);
                    y += h;
                }
                Value::Controls { controls } => {
                    let (h, error) = controls_h(controls);
                    controls_line(ui, cx, controls, Rect::from_min_size(pos2(rect.left(), y), vec2(rect.width(), h)));
                    y += h + if error { space::XS + text::CAPTION.line } else { 0.0 };
                }
            }
            if let Some(c) = caption {
                let g = wrapped(ui, c, text::CAPTION, p.text2, rect.width());
                ui.painter().galley(pos2(rect.left(), y + space::XS), g, p.text2);
            }
        }
        Block::Selector(s) => {
            // Its text on the body's edge: the plate reaches into the padding.
            let size = ux::selector_size(ui, &s.label, &s.value);
            let r = Rect::from_min_size(pos2(rect.left() - space::S, rect.top()), vec2(size.x.min(rect.width() + space::S), size.y));
            selector(ui, cx, s, r);
            if let Some(c) = &s.caption {
                let g = wrapped(ui, c, text::CAPTION, p.text2, rect.width());
                ui.painter().galley(pos2(rect.left(), r.bottom() + space::XS), g, p.text2);
            }
        }
        Block::Status { tone, text: t } => {
            let (code, c) = match tone {
                Tone::Info => (icon::INFO, p.text2),
                Tone::Warning => (icon::WARNING, p.needs),
                Tone::Error => (icon::ERROR, p.failed),
            };
            paint_status(ui, p, rect, t, None, |center| { ux::glyph(ui.painter(), center, row::ICON, code, c); });
        }
        Block::Check { name, label, checked, tip } => {
            // The box on the body's edge: the hit area's inset reaches into the padding.
            let hit = ux::checkbox_hit(ui, rect.left() - space::XS, rect.center().y, label);
            let part = format!("field.{name}");
            let mut resp = crate::ux::interact(ui, hit, cx.id(&part), Sense::click());
            resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, *checked, label));
            keep_in_view(ui, &resp, hit);
            let st = cx.state(&resp, &part);
            let painted = ux::paint_checkbox(ui, p, hit, st, *checked, label);
            cx.record(ui, &part, painted);
            if let Some(t) = tip {
                resp = resp.on_hover_text(t);
            }
            if resp.clicked() {
                cx.events.push(Event::Toggle(name.clone()));
            }
        }
        Block::Disclosure { name, closed, open, is_open, body, waiting } => {
            let label = if *is_open { open } else { closed };
            let size = ux_side::small_size(ui, label);
            // The verb on the body's edge, like a selector's.
            let r = Rect::from_min_size(pos2(rect.left() - control::PAD_X_SMALL, rect.top()), size);
            let part = format!("field.{name}");
            let resp = crate::ux::interact(ui, r, cx.id(&part), Sense::click());
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
            keep_in_view(ui, &resp, r);
            let st = cx.state(&resp, &part);
            let painted = ux_side::small_button(ui, p, r, st, label);
            cx.record(ui, &part, painted);
            if resp.clicked() {
                cx.events.push(Event::Disclose(name.clone()));
            }
            if *is_open {
                let top = r.bottom() + space::S;
                let block = Rect::from_min_max(pos2(rect.left(), top), pos2(rect.right(), rect.bottom()));
                reveal(ui, cx, block, body.as_deref(), waiting, name);
            }
        }
        Block::Button { name, label, caption } => {
            let size = ux_side::small_size(ui, label);
            let r = Rect::from_min_size(pos2(rect.left() - control::PAD_X_SMALL, rect.top()), size);
            let part = format!("field.{name}");
            let resp = crate::ux::interact(ui, r, cx.id(&part), Sense::click());
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
            keep_in_view(ui, &resp, r);
            let st = cx.state(&resp, &part);
            let painted = ux_side::small_button(ui, p, r, st, label);
            cx.record(ui, &part, painted);
            if let Some(c) = caption {
                let x = r.right() + space::XS;
                let g = ux_side::elided(ui, c, &font(text::CAPTION), p.text2, rect.right() - x);
                ux_side::put(ui.painter(), g, x, r.top(), r.height(), p.text2);
            }
            if resp.clicked() {
                cx.events.push(Event::Press(name.clone(), r));
            }
        }
        Block::List(l) => list(ui, cx, l, rect),
        Block::Embedded { name } => {
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_size(rect.min, vec2(rect.width(), f32::INFINITY))).id_salt(("embedded", name.as_str())));
            let controls = cx.embed.as_mut().map(|f| f(&mut child, name)).unwrap_or_default();
            let h = child.min_rect().height().max(0.0);
            let old = ui.data(|d| d.get_temp::<f32>(embed_h_key(name)));
            if old.is_none_or(|o| (o - h).abs() > 0.5) {
                ui.data_mut(|d| d.insert_temp(embed_h_key(name), h));
                ui.ctx().request_discard("a dialog's embedded region changed height");
                ui.ctx().request_repaint();
            }
            ui.data_mut(|d| d.insert_temp(embed_ids_key(cx.base, name), controls));
        }
    }
}

/// A list inside the dialog: its header line (where it is, mono; its action as a small button
/// at the end), then its rows on a code surface that scrolls. One Tab stop: with the focus on
/// it, Up and Down move its cursor (the hover fill and the ring), Enter chooses the row.
fn list(ui: &mut Ui, cx: &mut Ctx<'_, '_>, l: &hird_core::dialog_view::ListView, rect: Rect) {
    use hird_core::design::menu;
    let p = cx.p;
    let head = Rect::from_min_size(rect.min, vec2(rect.width(), row::ONE));
    let mut right = head.right();
    if let Some((name, label)) = &l.action {
        let size = ux_side::small_size(ui, label);
        let r = Rect::from_min_size(pos2(head.right() - size.x + control::PAD_X_SMALL, head.center().y - size.y / 2.0), size);
        let part = format!("field.{name}");
        let resp = crate::ux::interact(ui, r, cx.id(&part), Sense::click());
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
        keep_in_view(ui, &resp, r);
        let st = cx.state(&resp, &part);
        let painted = ux_side::small_button(ui, p, r, st, label);
        cx.record(ui, &part, painted);
        if resp.clicked() {
            cx.events.push(Event::Press(name.clone(), r));
        }
        right = r.left() - space::S;
    }
    let g = ux_side::elided(ui, &l.header, &ux::mono(), p.text, right - head.left());
    ux_side::put(ui.painter(), g, head.left(), head.top(), head.height(), p.text);
    // The surface and its rows.
    let surface = Rect::from_min_max(pos2(rect.left(), head.bottom()), rect.max);
    ui.painter().rect_filled(surface, radius::CARD, p.code_bg);
    let part = format!("field.{}", l.name);
    let focus = ui.interact(surface, cx.id(&part), Sense::focusable_noninteractive());
    focus.widget_info(|| egui::WidgetInfo::labeled(egui::Role::List, true, &l.header));
    let cursor_id = list_cursor(cx.base, &l.name);
    let mut cursor: Option<usize> = ui.data(|d| d.get_temp(cursor_id)).filter(|c: &usize| *c < l.items.len());
    // Its filter field: has the keys (see `show_with`); an edit of it puts the cursor away.
    let query = l.query.as_ref().filter(|q| ui.memory(|m| m.has_focus(cx.id(&format!("field.{q}")))));
    if l.query.as_ref().is_some_and(|q| cx.events.iter().any(|e| matches!(e, Event::Edit(n, _) if n == q))) {
        cursor = None;
    }
    let mut chosen = None;
    let mut toggled = None;
    // A checklist's Enter is the dialog's (Save); Space ticks the row under the cursor.
    let checklist = l.checks.is_some();
    if focus.has_focus() && !l.items.is_empty() {
        let (up, down, enter, space) = ui.input_mut(|i| {
            (i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp), i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown),
                !checklist && i.consume_key(egui::Modifiers::NONE, egui::Key::Enter),
                checklist && i.consume_key(egui::Modifiers::NONE, egui::Key::Space))
        });
        if space {
            toggled = cursor;
        }
        if up || down {
            // egui's own focus move for the arrow: the list has it.
            ui.memory_mut(|m| m.move_focus(egui::FocusDirection::None));
            let n = l.items.len();
            cursor = Some(match cursor {
                None => 0,
                Some(c) if down => (c + 1) % n,
                Some(c) => (c + n - 1) % n,
            });
        }
        if enter {
            chosen = cursor.or(Some(0));
        }
    }
    let inner = surface.shrink(menu::PAD);
    let anchor = cx.anchor(&format!("{part}.scroll"));
    let mut sa = egui::ScrollArea::vertical()
        .id_salt(cx.id(&anchor))
        .max_height(inner.height())
        .auto_shrink([false, false])
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden);
    if let Some(y) = ux_side::take_scroll(ui.ctx(), &anchor) {
        sa = sa.vertical_scroll_offset(y);
    }
    let rows = l.items.len() + usize::from(l.note.is_some());
    let out = ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
        sa.show(ui, |ui| {
            let (area, _) = ui.allocate_exact_size(vec2(inner.width(), rows.max(1) as f32 * row::ONE), Sense::hover());
            for (i, (id, label)) in l.items.iter().enumerate() {
                let r = Rect::from_min_size(pos2(area.left(), area.top() + row::ONE * i as f32), vec2(area.width(), row::ONE));
                let resp = crate::ux::interact(ui, r, cx.id(&format!("{part}.{id}")), Sense::click());
                if resp.hovered() {
                    cursor = Some(i);
                }
                let st = Interaction { hovered: resp.hovered() || cursor == Some(i), pressed: resp.is_pointer_button_down_on(), focused: focus.has_focus() && cursor == Some(i), ..Interaction::default() };
                let check = l.checks.as_ref().and_then(|c| c.get(i).copied());
                let lead = check.map_or(ux::Lead::None, ux::Lead::Check);
                ux::line_row(ui, p, r, st, &ux::LineRow { lead, label, trailing: None, depth: 0 });
                if let Some(on) = check {
                    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, on, label));
                }
                if let Some([red, green, blue]) = l.dots.get(i).and_then(|c| hird_core::tags::parse_color(c)) {
                    ui.painter().circle_filled(pos2(r.right() - row::PAD_X - 5.0, r.center().y), 5.0, Color32::from_rgb(red, green, blue));
                }
                if cursor == Some(i) && (focus.has_focus() || query.is_some()) {
                    ui.scroll_to_rect_animation(r, None, egui::style::ScrollAnimation::none());
                }
                if resp.clicked() {
                    if checklist { toggled = Some(i) } else { chosen = Some(i) }
                }
            }
            if let Some(note) = &l.note {
                let r = Rect::from_min_size(pos2(area.left(), area.top() + row::ONE * l.items.len() as f32), vec2(area.width(), row::ONE));
                let g = ux_side::elided(ui, note, &font(text::UI), p.text2, r.width() - row::PAD_X * 2.0);
                ux_side::put(ui.painter(), g, r.left() + row::PAD_X, r.top(), r.height(), p.text2);
            }
        })
    });
    if out.inner.content_size.y > inner.height() + 0.5 {
        let area = Rect::from_min_max(inner.min, pos2(surface.right(), inner.bottom()));
        ux_side::scrollbar(ui, p, area, &out.inner, &anchor);
    }
    ui.data_mut(|d| d.insert_temp(cursor_id, cursor.unwrap_or(usize::MAX)));
    if let Some(i) = chosen {
        cx.events.push(Event::Choose(l.name.clone(), l.items[i].0.clone()));
        ui.data_mut(|d| d.remove::<usize>(cursor_id));
    }
    if let Some((id, _)) = toggled.and_then(|i| l.items.get(i)) {
        cx.events.push(Event::Toggle(id.clone()));
    }
    cx.record(ui, &part, Painted { visual: surface, hit: surface, text: None });
}

/// Where a list keeps its cursor (the row Up, Down and the pointer last marked).
fn list_cursor(base: Id, list: &str) -> Id {
    base.with(format!("field.{list}").as_str()).with("cursor")
}

/// Status text stays primary. A secondary detail is aligned with the text, beyond the glyph.
pub(crate) fn paint_status(ui: &Ui, p: &Palette, rect: Rect, t: &str, detail: Option<&str>, glyph: impl FnOnce(Pos2)) -> f32 {
    let center = rect.left_top() + vec2(row::SLOT / 2.0, text::UI.line / 2.0);
    glyph(center);
    let indent = row::SLOT + row::GAP;
    let width = rect.width() - indent;
    let text = wrapped(ui, t, text::UI, p.text, width);
    let mut height = lines_h(&text, text::UI);
    let start = rect.left_top() + vec2(indent, 0.0);
    ui.painter().galley(start, text, p.text);
    if let Some(detail) = detail {
        let caption = wrapped(ui, detail, text::CAPTION, p.text2, width);
        let top = height + space::LABEL_GAP;
        height = top + lines_h(&caption, text::CAPTION);
        ui.painter().galley(start + vec2(0.0, top), caption, p.text2);
    }
    height
}

/// The code surface for a complete value such as a fingerprint or public key. The value
/// wraps at the available width, leaving a slot for the optional overlaid Copy button.
pub(crate) fn wrapped_code(ui: &mut Ui, p: &Palette, anchor: &str, body: &str, copy: Option<(&str, &str)>) -> Option<egui::Response> {
    let width = ui.available_width();
    let button_size = copy.map(|(_, label)| ux_side::small_size(ui, label));
    let reserve = button_size.map_or(0.0, |size| size.x + space::S);
    let text_width = (width - 2.0 * space::M - reserve).max(1.0);
    let mut job = LayoutJob::single_section(body.to_owned(), TextFormat {
        font_id: ux::mono(), color: p.text, line_height: Some(text::MONO.line), ..Default::default()
    });
    job.wrap.max_width = text_width;
    let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
    let size = vec2(width, 2.0 * space::M + lines_h(&galley, text::MONO));
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().rect_filled(rect, radius::CARD, p.code_bg);
    let ink = Rect::from_min_size(rect.left_top() + Vec2::splat(space::M), vec2(text_width, galley.size().y));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(ink));
    child.set_clip_rect(ink.intersect(ui.clip_rect()));
    child.add(egui::Label::new(galley).selectable(true));
    ux_side::record_visible(ui, anchor, crate::anchors::Anchor { visual: rect, hit: None, text: Some(ink) });

    let ((id, label), size) = copy.zip(button_size)?;
    let hit = Rect::from_min_size(pos2(rect.right() - space::S - size.x, rect.top() + space::S), size);
    let response = crate::ux::interact(ui, hit, Id::unique(id), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    let st = ux_side::state(&response, id);
    let mut ink = *p;
    if !st.hovered && !st.focused {
        ink.text = p.text2;
    }
    ux_side::record_visible(ui, id, ux_side::small_button(ui, &ink, hit, st, label));
    if response.gained_focus() {
        response.scroll_to_me(None);
    }
    Some(response)
}

/// The revealed block: a code surface (radius 8, padding 12, mono 13/20) that scrolls past
/// its max height.
fn reveal(ui: &mut Ui, cx: &mut Ctx<'_, '_>, rect: Rect, body: Option<&str>, waiting: &str, name: &str) {
    let p = cx.p;
    ui.painter().rect_filled(rect, radius::CARD, p.code_bg);
    let inner = rect.shrink(space::M);
    let anchor = cx.anchor(&format!("field.{name}.reveal"));
    let c = if body.is_some() { p.text } else { p.text2 };
    let g = reveal_galley(ui, body, waiting, inner.width(), c);
    let content = g.size().y;
    let mut sa = egui::ScrollArea::vertical()
        .id_salt(cx.id(&anchor))
        .max_height(inner.height())
        .auto_shrink([false, false])
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden);
    if let Some(y) = ux_side::take_scroll(ui.ctx(), &anchor) {
        sa = sa.vertical_scroll_offset(y);
    }
    let out = ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
        sa.show(ui, |ui| {
            let (r, _) = ui.allocate_exact_size(g.size(), Sense::hover());
            ui.painter().galley(r.min, g, c);
        })
    });
    if content > inner.height() + 0.5 {
        // The thumb in the block's own right padding.
        let area = Rect::from_min_max(pos2(inner.left(), inner.top()), pos2(rect.right(), inner.bottom()));
        ux_side::scrollbar(ui, p, area, &out.inner, &anchor);
    }
    // Only what shows: the body's view cuts it when it scrolls.
    ux_side::record_visible(ui, anchor, crate::anchors::Anchor { visual: rect, hit: None, text: None });
}

/// A group's controls in one line: fields with a width keep it, the others share the rest.
fn controls_line(ui: &mut Ui, cx: &mut Ctx<'_, '_>, controls: &[Control], rect: Rect) {
    let fixed: f32 = controls
        .iter()
        .map(|c| match c {
            Control::Field { width: Some(w), .. } => *w,
            Control::Field { width: None, .. } => 0.0,
            Control::Selector(s) => ux::selector_size(ui, &s.label, &s.value).x,
            Control::Icon { .. } => row::ICON_HIT,
            Control::Button { label, .. } => ux_side::quiet_size(ui, label).x,
        })
        .sum();
    let flexible = controls.iter().filter(|c| matches!(c, Control::Field { width: None, .. })).count().max(1);
    let gaps = space::S * controls.len().saturating_sub(1) as f32;
    let share = ((rect.width() - fixed - gaps) / flexible as f32).max(row::SLOT * 2.0);
    let mut x = rect.left();
    for c in controls {
        match c {
            Control::Field { name, value, placeholder, lines, width, error } => {
                let w = width.unwrap_or(share);
                let r = Rect::from_min_size(pos2(x, rect.top()), vec2(w, field_h(*lines)));
                field(ui, cx, r, name, value, placeholder, *lines, error.as_deref());
                x += w;
            }
            Control::Selector(s) => {
                let size = ux::selector_size(ui, &s.label, &s.value);
                let r = Rect::from_min_size(pos2(x, rect.top()), size);
                selector(ui, cx, s, r);
                x += size.x;
            }
            Control::Icon { name, icon: code, tip } => {
                let r = Rect::from_min_size(pos2(x, rect.top()), Vec2::splat(row::ICON_HIT));
                let part = format!("field.{name}");
                let resp = crate::ux::interact(ui, r, cx.id(&part), Sense::click());
                resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tip));
                keep_in_view(ui, &resp, r);
                let st = cx.state(&resp, &part);
                let painted = ux_side::icon_action(ui.painter(), cx.p, r, st, *code);
                cx.record(ui, &part, painted);
                if resp.on_hover_text(tip).clicked() {
                    cx.events.push(Event::Press(name.clone(), r));
                }
                x += row::ICON_HIT;
            }
            Control::Button { name, label } => {
                let size = ux_side::quiet_size(ui, label);
                let r = Rect::from_min_size(pos2(x, rect.top()), size);
                let part = format!("field.{name}");
                let resp = crate::ux::interact(ui, r, cx.id(&part), Sense::click());
                resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
                keep_in_view(ui, &resp, r);
                let st = cx.state(&resp, &part);
                let painted = ux_side::quiet(ui, cx.p, r, st, label);
                cx.record(ui, &part, painted);
                if resp.clicked() {
                    cx.events.push(Event::Press(name.clone(), r));
                }
                x += size.x;
            }
        }
        x += space::S;
    }
}

/// The text layouter of a dialog's field: UI 14, lines 20 apart.
fn field_layout(ui: &Ui, s: &str, wrap: f32, c: Color32, multiline: bool) -> Arc<Galley> {
    let mut job = LayoutJob::single_section(s.to_owned(), TextFormat {
        font_id: font(text::UI), color: c, line_height: Some(text::UI.line), ..TextFormat::default()
    });
    // A custom layouter must honor single-line mode for fixed-height fields.
    job.wrap.max_width = if multiline { wrap } else { f32::INFINITY };
    job.break_on_newline = multiline;
    job.keep_trailing_whitespace = true;
    ui.fonts_mut(|f| f.layout_job(job))
}

#[allow(clippy::too_many_arguments, reason = "a field's name, text and state")]
fn field(ui: &mut Ui, cx: &mut Ctx<'_, '_>, rect: Rect, name: &str, value: &str, placeholder: &str, lines: u32, error: Option<&str>) {
    let p = cx.p;
    let part = format!("field.{name}");
    let id = cx.id(&part);
    let hover = ui.interact(rect, id.with("plate"), Sense::hover());
    let focused = ui.memory(|m| m.has_focus(id));
    let mut st = cx.state(&hover, &part);
    st.focused |= focused;
    st.invalid |= error.is_some();
    let mut s = value.to_owned();
    let resp = edit_text(ui, p, rect, id, &mut s, placeholder, lines, st);
    // Its accessible label is its group's.
    if let Some(label) = cx.labels.get(name).cloned() {
        ui.ctx().accesskit_node_builder(resp.id, |b| b.set_label(label));
    }
    keep_in_view(ui, &resp, rect);
    if resp.changed() {
        cx.events.push(Event::Edit(name.to_owned(), s));
    }
    if let Some(m) = error {
        let g = wrapped(ui, m, text::CAPTION, p.failed, rect.width());
        ui.painter().galley(pos2(rect.left(), rect.bottom() + space::XS), g, p.failed);
    }
    let pad_y = if lines <= 1 { control::INPUT_PAD_Y } else { space::M };
    let inner = rect.shrink2(vec2(control::INPUT_PAD_X, pad_y));
    let text = if value.is_empty() { None } else { Some(Rect::from_min_size(inner.min, vec2(ux_side::width(ui, value, font(text::UI)).min(inner.width()), text::UI.line))) };
    cx.record(ui, &part, Painted { visual: rect, hit: rect, text });
}

/// Field chrome shared by dialog inputs and inline settings fields, including secret buffers.
pub(crate) fn field_plate(ui: &Ui, p: &Palette, rect: Rect, st: Interaction) {
    let fill = if st.hovered && !st.focused { p.hover } else { p.faint };
    ui.painter().rect_filled(rect, radius::CONTROL, fill);
}

pub(crate) fn field_edge(ui: &Ui, p: &Palette, rect: Rect, st: Interaction) {
    if st.focused {
        ux::focus_ring(ui.painter(), rect, if st.invalid { p.failed } else { p.focus });
    } else if st.invalid {
        ui.painter().rect_stroke(rect, radius::CONTROL, Stroke::new(line::HAIRLINE, p.failed), StrokeKind::Inside);
    }
}

#[allow(clippy::too_many_arguments, reason = "the field's draft binding and visual state")]
pub(crate) fn edit_text(ui: &mut Ui, p: &Palette, rect: Rect, id: Id, value: &mut String, placeholder: &str, lines: u32, st: Interaction) -> egui::Response {
    edit_text_with(ui, p, rect, id, value, placeholder, lines, st, false)
}

/// As [`edit_text`]; a `secret` field is masked while it is typed.
#[allow(clippy::too_many_arguments, reason = "a field's box, text and state")]
pub(crate) fn edit_text_with(ui: &mut Ui, p: &Palette, rect: Rect, id: Id, value: &mut String, placeholder: &str, lines: u32, st: Interaction, secret: bool) -> egui::Response {
    edit_text_inner(ui, p, rect, id, value, placeholder, lines, st, false, secret)
}

/// An inline question answer. Size the plate from the editor as laid out in this pass,
/// including text that wraps after a keystroke or paste.
pub(crate) fn question_answer(ui: &mut Ui, p: &Palette, id: Id, value: &mut String, placeholder: &str, secret: bool) -> (egui::Response, Rect) {
    if secret {
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), control::HEIGHT), Sense::hover());
        let hover = ui.interact(rect, id.with("plate"), Sense::hover());
        let response = edit_text_with(ui, p, rect, id, value, placeholder, 1, ux::interaction(&hover), true);
        return (response, rect);
    }

    let mut frame = egui::Frame::NONE.corner_radius(radius::CONTROL)
        .inner_margin(vec2(control::INPUT_PAD_X, control::INPUT_PAD_Y))
        .begin(ui);
    let content = &mut frame.content_ui;
    let width = content.available_width();
    let editor_width = (width - hird_core::design::scroll::GUTTER).max(1.0);
    let pixels_per_point = content.pixels_per_point();
    let row_height = (text::UI.line * pixels_per_point).round() / pixels_per_point;
    let max_height = row_height * control::QUESTION_ANSWER_MAX_ROWS as f32;
    // Start with room for the full viewport even near the transcript's clipping edge.
    // Auto-shrink reduces the allocated height to the editor's height when it fits.
    let mut area = egui::ScrollArea::vertical().id_salt(id.with("scroll"))
        .max_width(editor_width).max_height(max_height).min_scrolled_height(max_height)
        .auto_shrink([false, true]).animated(false)
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden);
    let scroll = format!("field.scroll.{id:?}");
    if let Some(offset) = ux_side::take_scroll(ui.ctx(), &scroll) {
        area = area.vertical_scroll_offset(offset);
    }
    let out = area.show_viewport(content, |ui, viewport| {
        // End editing at bare Enter, after applying any edits that preceded it in this pass.
        let after_enter = ui.memory(|mem| mem.has_focus(id)).then(|| ui.input_mut(|input| {
            let end = input.events.iter().position(|event| matches!(event,
                egui::Event::Key { key: egui::Key::Enter, pressed: true, modifiers, .. }
                if !modifiers.shift && modifiers.matches_logically(egui::Modifiers::NONE)
            ))?;
            Some(input.events.split_off(end))
        })).flatten();
        let mut layouter = |ui: &Ui, buf: &dyn egui::TextBuffer, wrap| field_layout(ui, buf.as_str(), wrap, p.text, true);
        // TextEdit's built-in hint defers laying out a paste into an empty buffer.
        let editor = egui::TextEdit::multiline(value).id(id).frame(egui::Frame::NONE).margin(egui::Margin::ZERO)
            .font(font(text::UI)).desired_rows(1).min_size(vec2(0.0, text::UI.line))
            .desired_width(editor_width).return_key(egui::KeyboardShortcut::new(egui::Modifiers::SHIFT, egui::Key::Enter))
            .layouter(&mut layouter).show(ui);
        if let Some(events) = after_enter {
            ui.input_mut(|input| input.events.extend(events.into_iter().skip(1)));
            editor.response.response.surrender_focus();
        }
        if value.is_empty() {
            let hint = field_layout(ui, placeholder, f32::INFINITY, p.text2, false);
            // The empty galley's clip is zero-width. Clip the hint to the editor instead.
            ui.painter_at(editor.response.response.rect).galley(editor.galley_pos, hint, p.text2);
        }
        (editor, viewport.min.y)
    });
    let (editor, drawn_offset) = &out.inner;
    let response = &editor.response.response;
    if response.changed() {
        let max_offset = (out.content_size.y - max_height).max(0.0);
        let mut offset = drawn_offset.clamp(0.0, max_offset);
        if let Some(cursor) = editor.state.cursor.char_range() {
            let caret = editor.galley.pos_from_cursor(cursor.primary);
            offset = offset.min(caret.top()).max(caret.bottom() - max_height).clamp(0.0, max_offset);
        }
        if (offset - drawn_offset).abs() > 0.5 / pixels_per_point {
            // ScrollArea positions its children before it knows the edited height. Settle
            // the new offset in the same frame so the caret and shortened drafts stay visible.
            ux_side::request_scroll(ui.ctx(), &scroll, offset);
            ui.ctx().request_discard("settle the edited question answer's scroll offset");
        }
    }
    content.set_min_width(width);
    let plate = frame.allocate_space(ui);
    let st = ux::interaction(&plate);
    frame.frame.fill = if st.hovered && !response.has_focus() { p.hover } else { p.faint };
    frame.paint(ui);
    let track = out.inner_rect.with_max_x(plate.rect.right() - control::INPUT_PAD_X);
    ux_side::scrollbar(ui, p, track, &out, &scroll);
    finish_field(ui, p, plate.rect, response, st);
    (out.inner.0.response.response, plate.rect)
}

/// A soft-wrapping view of a one-line value.
pub(crate) fn edit_wrapping_line(ui: &mut Ui, p: &Palette, rect: Rect, id: Id, value: &mut String, st: Interaction) -> egui::Response {
    let focused = ui.memory(|memory| memory.has_focus(id));
    let advance = focused && ui.input_mut(|input| {
        for event in &mut input.events {
            if let egui::Event::Paste(text) | egui::Event::Text(text) = event {
                if text.contains(['\r', '\n']) {
                    *text = text.replace("\r\n", " ").replace(['\r', '\n'], " ");
                }
            }
        }
        input.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
    });
    let response = edit_text_inner(ui, p, rect, id, value, "", 3, st, true, false);
    if advance {
        response.surrender_focus();
        ui.memory_mut(|memory| memory.move_focus(egui::FocusDirection::Next));
    }
    response
}

#[allow(clippy::too_many_arguments, reason = "the field's draft binding and visual state")]
fn edit_text_inner(ui: &mut Ui, p: &Palette, rect: Rect, id: Id, value: &mut String, placeholder: &str, lines: u32, st: Interaction, wrapping_line: bool, secret: bool) -> egui::Response {
    field_plate(ui, p, rect, st);
    let pad_y = if lines <= 1 { control::INPUT_PAD_Y } else { space::M };
    let inner = rect.shrink2(vec2(control::INPUT_PAD_X, pad_y));
    let mut layouter = |ui: &Ui, buf: &dyn egui::TextBuffer, wrap: f32| {
        if secret {
            // A custom layouter replaces egui's default password masking.
            let masked = "•".repeat(buf.as_str().chars().count());
            field_layout(ui, &masked, wrap, p.text, lines > 1)
        } else {
            field_layout(ui, buf.as_str(), wrap, p.text, lines > 1)
        }
    };
    let hint = egui::RichText::new(placeholder).font(font(text::UI)).color(p.text2);
    let mut edit = |ui: &mut Ui, width: f32| {
        let editor = if lines <= 1 {
            egui::TextEdit::singleline(&mut *value)
        } else {
            let editor = egui::TextEdit::multiline(&mut *value).desired_rows(lines as usize);
            if wrapping_line { editor.return_key(None) } else { editor }
        };
        editor.password(secret).id(id).frame(egui::Frame::NONE).margin(egui::Margin::ZERO)
            .desired_width(width).hint_text(hint.clone()).layouter(&mut layouter).show(ui).response.response
    };
    let resp = if lines <= 1 {
        ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| edit(ui, inner.width())).inner
    } else {
        let width = (inner.width() - hird_core::design::scroll::GUTTER).max(1.0);
        let view = inner.with_max_x(inner.left() + width);
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(view));
        child.set_clip_rect(ui.clip_rect().intersect(view));
        let mut area = egui::ScrollArea::vertical().id_salt(id.with("scroll"))
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
            .min_scrolled_height(view.height()).max_height(view.height()).auto_shrink([false, false]);
        let scroll = format!("field.scroll.{id:?}");
        if let Some(offset) = ux_side::take_scroll(ui.ctx(), &scroll) {
            area = area.vertical_scroll_offset(offset);
        }
        let out = area.show(&mut child, |ui| edit(ui, width));
        ux_side::scrollbar(ui, p, inner, &out, &scroll);
        out.inner
    };
    finish_field(ui, p, rect, &resp, st);
    resp
}

fn finish_field(ui: &Ui, p: &Palette, rect: Rect, resp: &egui::Response, mut st: Interaction) {
    let visible = ui.clip_rect().expand(0.05).contains_rect(rect);
    if resp.enabled() {
        crate::thread::protect_from_jump(ui, rect.intersect(ui.clip_rect()));
    }
    if !visible && (resp.gained_focus() || ux_side::last_input_was_key(ui.ctx())) {
        ux::reveal_focus(ui, resp.id, rect);
    }
    st.focused |= resp.has_focus() && visible;
    field_edge(ui, p, rect, st);
}

/// A selector (S1) and the flat menu it opens.
fn selector(ui: &mut Ui, cx: &mut Ctx<'_, '_>, s: &Selector, rect: Rect) {
    let p = cx.p;
    let part = format!("field.{}", s.name);
    let enabled = !s.menu.is_empty();
    let resp = crate::ux::interact(ui, rect, cx.id(&part), if enabled { Sense::click() } else { Sense::hover() });
    // Named by its label; its value is its own.
    resp.widget_info(|| {
        let mut i = egui::WidgetInfo::labeled(egui::Role::ComboBox, enabled, &s.label);
        i.current_text_value = Some(s.value.clone());
        i
    });
    keep_in_view(ui, &resp, rect);
    let popup_id = egui::Popup::default_response_id(&resp);
    let mut st = cx.state(&resp, &part);
    // A scene opens it from the keyboard.
    if st.open && enabled && !egui::Popup::is_id_open(ui.ctx(), popup_id) && crate::anchors::enabled() {
        ux_side::set_last_input_keys(ui.ctx(), true);
        egui::Popup::open_id(ui.ctx(), popup_id);
    }
    st.open = egui::Popup::is_id_open(ui.ctx(), popup_id);
    st.disabled = !enabled;
    let painted = ux::paint_selector(ui, p, rect, SelectorStyle::S1, st, &s.label, &s.value);
    cx.record(ui, &part, painted);
    let resp = match &s.reason {
        Some(r) if !enabled => resp.on_disabled_hover_text(r),
        _ => resp,
    };
    if !enabled {
        return;
    }
    if resp.clicked() {
        // The key that opened the menu is not also the menu's: it would choose its checked row
        // and close it in the same pass.
        ui.input_mut(|i| {
            i.consume_key(egui::Modifiers::NONE, egui::Key::Enter);
            i.consume_key(egui::Modifiers::NONE, egui::Key::Space);
        });
    }
    let mut entries = entries(cx, s);
    if s.name=="project" {
        if let Some(art)=ui.data(|d|d.get_temp::<std::collections::HashMap<String,crate::project_icons::MenuIcon>>(Id::new("move-project-icons"))) {
            for entry in &mut entries {
                if let Entry::Item(row)=entry {row.project_icon=row.anchor.as_ref().and_then(|id|art.get(id).cloned());}
            }
        }
    }
    let mut chosen = None;
    let min_w = rect.width().max(hird_core::design::menu::WIDTH);
    ux_side::placed(ux_side::popup(egui::Popup::menu(&resp)), rect).show_surface("dialog", |ui| {
        chosen = ux_side::menu_body(ui, p, cx.id(&format!("{part}.menu")), &entries, min_w, resp.id);
    });
    if let Some(i) = chosen
        && let Some(Entry::Item(m)) = entries.get(i)
        && let Some(id) = &m.anchor
    {
        cx.events.push(Event::Choose(s.name.clone(), id.clone()));
        egui::Popup::close_id(ui.ctx(), popup_id);
        ui.memory_mut(|m| m.request_focus(resp.id));
    }
}

fn entries(cx: &Ctx<'_, '_>, s: &Selector) -> Vec<Entry> {
    let mut out = vec![Entry::Scope(format!("{}.{}", cx.prefix, s.name))];
    out.extend(s.menu.iter().map(|e| match e {
        MenuEntry::Header { label } => Entry::Header(label.clone()),
        MenuEntry::Item { id, label, checked, trailing, detail, disabled } => Entry::Item(MenuRow {
            trailing: trailing.clone(),
            detail: detail.clone(),
            disabled: disabled.is_some(),
            reason: disabled.clone(),
            ..MenuRow::new(label.clone()).checked(*checked).id(id.clone())
        }),
    }));
    out
}

/// The action row from `at`: primary first, 8 between buttons; a disabled action's reason
/// after the row (12 after it), or on a caption line under it when it does not fit.
fn actions_reveal_key() -> Id {
    Id::unique("ux-dialog-actions-reveal")
}

/// One action's button in `r`: its state, look, anchor, reason and press. `scrolled`: it is
/// in the scrolled part of the row, which brings it into view when it takes the focus.
fn action_button(ui: &mut Ui, cx: &mut Ctx<'_, '_>, v: &DialogView, a: &hird_core::dialog_view::Action, r: Rect, wrap: Option<f32>, scrolled: bool) {
    let p = cx.p;
    let part = format!("action.{}", a.name);
    let hint = v.hint(a);
    let bt = button_text(a, hint.as_deref());
    // A disabled action keeps the focus (its reason is read from it), never the click.
    let sense = if a.enabled() { Sense::click() } else { Sense::focusable_noninteractive() };
    let mut resp = crate::ux::interact(ui, r, cx.id(&part), sense);
    resp.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::Role::Button, a.enabled(), &a.label);
        if let Some(why) = &a.disabled {
            info.hint_text = Some(why.clone());
        }
        info
    });
    if scrolled && resp.gained_focus() {
        ui.data_mut(|d| d.insert_temp(actions_reveal_key(), r));
    }
    let mut st = cx.state(&resp, &part);
    st.disabled |= !a.enabled();
    let mut painted = ux::paint_button_wrapped(ui, p, r, st, &bt, wrap);
    if st.focused && st.disabled {
        ux::focus_ring(ui.painter(), r, p.focus);
    }
    painted.hit = r;
    cx.record(ui, &part, painted);
    if let Some(why) = &a.disabled {
        resp = resp.on_hover_text(why);
    }
    if a.enabled() && resp.clicked() {
        cx.events.push(Event::Action(a.name.clone()));
    }
}

fn actions(ui: &mut Ui, cx: &mut Ctx<'_, '_>, v: &DialogView, at: Pos2, w: f32) {
    let p = cx.p;
    let lay = actions_layout(ui, v, w);
    let scrolled = |a: &hird_core::dialog_view::Action| lay.scroll.is_some() && !a.pinned;
    for (i, a) in v.actions.iter().enumerate().filter(|(_, a)| !scrolled(a)) {
        action_button(ui, cx, v, a, Rect::from_min_size(at + lay.places[i], lay.sizes[i]), lay.wraps[i], false);
    }
    if let Some((view_h, content_h)) = lay.scroll {
        // Past three rows: the actions that are not pinned scroll in their own view, with the
        // standard thumb in the card's right padding; a button Tab reaches comes into view.
        let area = Rect::from_min_size(at, vec2(w, view_h));
        let anchor = cx.anchor("actions.scroll");
        let mut sa = egui::ScrollArea::vertical()
            .id_salt(cx.base.with("actions"))
            .max_height(view_h)
            .auto_shrink([false, false])
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden);
        if let Some(y) = ux_side::take_scroll(ui.ctx(), &anchor) {
            sa = sa.vertical_scroll_offset(y);
        }
        let out = ui
            .scope_builder(egui::UiBuilder::new().max_rect(area), |ui| {
                sa.show(ui, |ui| {
                    let (content, _) = ui.allocate_exact_size(vec2(w, content_h), Sense::hover());
                    for (i, a) in v.actions.iter().enumerate().filter(|(_, a)| scrolled(a)) {
                        action_button(ui, cx, v, a, Rect::from_min_size(content.min + lay.places[i], lay.sizes[i]), lay.wraps[i], true);
                    }
                })
            })
            .inner;
        if let Some(want) = ui.data_mut(|d| {
            let w = d.get_temp::<Rect>(actions_reveal_key());
            d.remove::<Rect>(actions_reveal_key());
            w
        }) {
            let to = reveal_offset(out.inner_rect, out.state.clamped_offset().y, want).clamp(0.0, (content_h - view_h).max(0.0));
            if (to - out.state.clamped_offset().y).abs() > 0.5 {
                ux_side::request_scroll(ui.ctx(), &anchor, to);
            }
        }
        let bar = Rect::from_min_max(area.min, pos2(at.x + w + PAD, area.bottom()));
        ux_side::scrollbar(ui, p, bar, &out, &anchor);
    }
    if let Some((reason, place, inline)) = &lay.reason {
        let c = p.text2;
        let room = if *inline { w - place.x } else { w };
        let h = if *inline { control::HEIGHT } else { text::CAPTION.line };
        let g = ux_side::elided(ui, reason, &font(text::CAPTION), c, room);
        let r = ux_side::put(ui.painter(), g, at.x + place.x, at.y + place.y, h, c);
        crate::anchors::record(ui.ctx(), cx.anchor("reason"), crate::anchors::Anchor { visual: r, hit: None, text: Some(r) });
    }
}

// ── The host ─────────────────────────────────────────────────────────────────────────────────

/// A floating surface of the dialog `dialog` (its calendar) holds the focus: the dialog stops
/// giving the focus it opens with.
pub(crate) fn yield_focus(ctx: &egui::Context, dialog: &str) {
    ctx.data_mut(|d| {
        if let Some(o) = d.get_temp_mut_or_default::<Open>(open_key()).iter_mut().find(|o| o.id == dialog) {
            o.want = None;
        }
    });
}

/// Where the part (`field.calendar`) of the live dialog `dialog` was drawn last pass.
pub(crate) fn part_rect(ctx: &egui::Context, dialog: &str, part: &str) -> Option<Rect> {
    ctx.data(|d| d.get_temp::<Rect>(Id::unique(("ux-dialog", dialog)).with(part).with("rect")))
}

/// An open dialog: its id, what had the focus when it opened, the pass it was last shown in,
/// and the part still waiting for the focus it opens with (egui draws a new area invisibly
/// on its first pass, where nothing can take the focus).
#[derive(Clone, Debug)]
struct OpenDialog {
    id: String,
    /// This opening's identity: a dialog of the same kind opened again is another instance
    /// (an asynchronous reply bound to the first is not for it).
    instance: u64,
    opener: Option<Id>,
    last: u64,
    /// The opening focus is not in place yet (until it is, or the user moves the focus).
    opening: bool,
    /// The action that cancels it (Esc's), if any.
    cancel: Option<String>,
    want: Option<Id>,
    /// What had the focus inside it last pass (egui drops the focus on any Esc; one the
    /// dialog does not act on leaves it where it was).
    held: Option<Id>,
    /// The window no longer asks for it (its state closed): drawn again, it is a new opening.
    ended: bool,
}

type Open = Vec<OpenDialog>;

fn open_key() -> Id {
    Id::unique("ux-dialog-open")
}

/// The dialog's focusable parts in Tab order: its body's controls, then its actions.
fn tab_order(ctx: &egui::Context, v: &DialogView, base: Id) -> Vec<Id> {
    let mut out: Vec<Id> = Vec::new();
    for b in &v.body {
        match b {
            Block::Selector(s) if s.menu.is_empty() => {}
            // An embedded region's controls, as it drew them last pass.
            Block::Embedded { name } => out.extend(ctx.data(|d| d.get_temp::<Vec<EmbeddedControl>>(embed_ids_key(base, name))).unwrap_or_default().into_iter().filter(|c| c.enabled).map(|c| c.id)),
            b => out.extend(b.controls().into_iter().map(|n| base.with(format!("field.{n}").as_str()))),
        }
    }
    out.extend(v.actions.iter().map(|a| base.with(format!("action.{}", a.name).as_str())));
    out
}

/// The controls the dialog's embedded regions drew last pass, in order.
fn embedded(ctx: &egui::Context, v: &DialogView, base: Id) -> Vec<EmbeddedControl> {
    v.body
        .iter()
        .filter_map(|b| if let Block::Embedded { name } = b { Some(name) } else { None })
        .flat_map(|name| ctx.data(|d| d.get_temp::<Vec<EmbeddedControl>>(embed_ids_key(base, name))).unwrap_or_default())
        .collect()
}

/// What the dialog opens on: the descriptor's rule ([`DialogView::initial_focus`]); a dialog
/// with no field of its own but an enabled embedded input opens on the first one (unless it
/// needs explicit activation: then Cancel, as always).
fn opening_focus(ctx: &egui::Context, v: &DialogView, base: Id) -> Option<Id> {
    let native_field = v.body.iter().any(|b| matches!(b, Block::Group { value: Value::Controls { controls }, .. } if controls.iter().any(|c| matches!(c, Control::Field { .. }))));
    if !v.explicit() && !native_field
        && let Some(c) = embedded(ctx, v, base).into_iter().find(|c| c.kind.is_input() && c.enabled)
    {
        return Some(c.id);
    }
    v.initial_focus().map(|part| base.with(part.as_str()))
}

/// Shows the dialog `v` over the window: the scrim, the card, the keys. Returns what the user
/// did; the caller applies it (and stops calling this when the dialog closes).
pub(crate) fn show(ctx: &egui::Context, p: &Palette, v: &DialogView) -> Vec<Event> {
    show_with(ctx, p, v, None)
}

/// As [`show`], drawing the dialog's embedded regions with `embed`.
pub(crate) fn show_with(ctx: &egui::Context, p: &Palette, v: &DialogView, mut embed: Option<Embed<'_>>) -> Vec<Event> {
    // The keyboard the gate held, for the top-most dialog only (one under another hears none).
    if is_top(ctx, &v.id) {
        claim_keys(ctx);
    }
    let base = Id::unique(("ux-dialog", v.id.as_str()));
    let pass = ctx.cumulative_pass_nr();
    let win = ctx.content_rect();
    let mut events = Vec::new();
    let focused = ctx.memory(|m| m.focused());
    let tabbed = ctx.input(|i| i.key_pressed(egui::Key::Tab));
    let escaped = ctx.input(|i| i.key_pressed(egui::Key::Escape));
    // Opening: note what has the focus, and give it to the first field (or Cancel) until it
    // holds (or the user moves it).
    let mut fresh = false;
    // Opened from a menu's row (gone with the menu): the menu's trigger is the opener.
    let trigger = ctx.data(|d| d.get_temp::<(Id, u64)>(menu_trigger_key())).filter(|(_, at)| at + 2 >= pass).map(|(t, _)| t);
    let opening = opening_focus(ctx, v, base);
    let mut continued = false;
    let mut still_opening = false;
    let mut instance = 0;
    // The identity the next opening gets.
    let next_instance = ctx.data(|d| d.get_temp::<u64>(Id::unique("ux-dialog-instances"))).unwrap_or(0) + 1;
    // An embedded region tells its controls once it has drawn: until then the opening focus is
    // not settled (it may be one of them).
    let measured = v.body.iter().all(|b| match b {
        Block::Embedded { name } => ctx.data(|d| d.get_temp::<Vec<EmbeddedControl>>(embed_ids_key(base, name)).is_some()),
        _ => true,
    });
    let want = ctx.data_mut(|d| {
        let open = d.get_temp_mut_or_default::<Open>(open_key());
        let i = match open.iter().position(|o| o.id == v.id) {
            Some(i) if open[i].last + 1 >= pass && !open[i].ended => i,
            found => {
                if let Some(i) = found {
                    open.remove(i);
                }
                open.push(OpenDialog { id: v.id.clone(), instance: next_instance, opener: trigger.or(focused), last: pass, opening: true, cancel: None, want: None, held: None, ended: false });
                fresh = true;
                open.len() - 1
            }
        };
        let o = &mut open[i];
        instance = o.instance;
        continued = !fresh && o.last + 1 == pass;
        o.last = pass;
        o.cancel = v.esc_action().map(str::to_owned);
        // Opening: the focus goes to its target once the layout is measured (an embedded
        // region has told its controls), never to a disabled control; it is in place when it
        // holds at a pass's start — or the user moved it.
        if tabbed {
            o.opening = false;
        }
        o.want = None;
        if o.opening && measured {
            match opening {
                // In place, or nothing to focus: opened.
                Some(t) if focused == Some(t) => o.opening = false,
                None => o.opening = false,
                target => o.want = target,
            }
        }
        still_opening = o.opening;
        // An Esc this pass dropped the focus (egui does on any Esc): back where it was, unless
        // the dialog closes on it.
        if focused.is_none() && escaped && v.esc_action().is_none() && !o.opening {
            return o.held;
        }
        if focused.is_some() {
            o.held = focused;
        }
        o.want
    });
    if fresh {
        ctx.data_mut(|d| d.insert_temp(Id::unique("ux-dialog-instances"), next_instance));
    }
    // The opening this card is drawn for (its buttons bind a pointer click to it).
    if continued {
        ctx.data_mut(|d| {
            let c = d.get_temp_mut_or_default::<(u64, Vec<String>)>(continued_key());
            if c.0 != pass {
                *c = (pass, Vec::new());
            }
            c.1.push(v.id.clone());
        });
    }
    if let Some(w) = want {
        ctx.memory_mut(|m| m.request_focus(w));
    }
    if fresh {
        // A menu left open behind it closes (it would draw over the scrim).
        egui::Popup::close_all(ctx);
    }
    // The settle loop: until the opening focus holds, the frame is drawn again (to egui's
    // pass bound) — the frame returned has the dialog with its focus in place.
    if still_opening {
        ctx.request_discard("a dialog's opening focus is not in place yet");
    }
    // Tab and Shift+Tab move through the dialog's parts in the descriptor's order (the same in
    // every renderer), wrapping at both ends; nothing behind the dialog takes the focus.
    let order = tab_order(ctx, v, base);
    if !order.is_empty() && !egui::Popup::is_any_open(ctx) {
        let focused = ctx.memory(|m| m.focused());
        let at = focused.and_then(|f| order.iter().position(|o| *o == f));
        let n = order.len();
        // Shift first: egui's NONE pattern ignores Shift and would take Shift+Tab as Tab.
        let back = ctx.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, egui::Key::Tab));
        let tab = !back && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Tab));
        let to = if tab {
            Some(at.map_or(0, |a| (a + 1) % n))
        } else if back {
            Some(at.map_or(n - 1, |a| (a + n - 1) % n))
        } else {
            None
        };
        if let Some(to) = to {
            // egui's own move for this Tab is cancelled: the dialog has made it.
            ctx.memory_mut(|m| {
                m.request_focus(order[to]);
                m.move_focus(egui::FocusDirection::None);
            });
        }
    }
    let menu_open = egui::Popup::is_any_open(ctx);
    let focused = ctx.memory(|m| m.focused());
    let is = |part: String| focused == Some(base.with(part.as_str()));
    // Esc: Cancel — unless a menu inside has it, or the dialog waits on an agent's request.
    if !menu_open
        && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        && let Some(a) = v.esc_action()
    {
        events.push(Event::Action(a.to_owned()));
    }
    // A list's filter field drives the list (P613, P614): Up and Down move its cursor and Enter
    // chooses the row under it — taken before the field (which would move its caret) and before
    // the dialog's Enter. With no cursor, Enter stays the dialog's.
    if !menu_open {
        for l in v.body.iter().filter_map(|b| if let Block::List(l) = b { Some(l) } else { None }) {
            if l.items.is_empty() || !l.query.as_ref().is_some_and(|q| is(format!("field.{q}"))) {
                continue;
            }
            let cursor_id = list_cursor(base, &l.name);
            let n = l.items.len();
            let mut cursor: Option<usize> = ctx.data(|d| d.get_temp(cursor_id)).filter(|c: &usize| *c < n);
            let (up, down) = ctx.input_mut(|i| (i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp), i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown)));
            if up || down {
                cursor = Some(match cursor {
                    None if down => 0,
                    None => n - 1,
                    Some(c) if down => (c + 1) % n,
                    Some(c) => (c + n - 1) % n,
                });
                ctx.data_mut(|d| d.insert_temp(cursor_id, cursor.unwrap_or(usize::MAX)));
            }
            if l.checks.is_some() {
                // A checklist (the Tags dialog): Space ticks the row under the cursor — taken
                // from the field, which would type it — and Enter stays the dialog's (Save).
                // With no cursor, Space types into the filter.
                if let Some(c) = cursor
                    && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Space))
                {
                    ctx.input_mut(|i| i.events.retain(|e| !matches!(e, egui::Event::Text(t) if t == " ")));
                    events.push(Event::Toggle(l.items[c].0.clone()));
                }
            } else if let Some(c) = cursor
                && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter))
            {
                events.push(Event::Choose(l.name.clone(), l.items[c].0.clone()));
                ctx.data_mut(|d| d.remove::<usize>(cursor_id));
            }
        }
    }
    // An action that needs explicit activation (or only its button) is never pressed by Enter,
    // with or without modifiers, even with the focus on it (egui would click a focused button):
    // Space presses it.
    let explicit_focused = v.actions.iter().any(|a| (a.explicit || a.keyless) && is(format!("action.{}", a.name)));
    if explicit_focused {
        ctx.input_mut(|i| i.events.retain(|e| !matches!(e, egui::Event::Key { key: egui::Key::Enter, pressed: true, .. })));
    }
    // Space with Ctrl, Alt or Cmd is a chord, not a press: it presses no button of the dialog
    // (and, the dialog owning the keyboard, does nothing else either).
    ctx.input_mut(|i| {
        i.events.retain(|e| !matches!(e, egui::Event::Key { key: egui::Key::Space, pressed: true, modifiers, .. } if modifiers.ctrl || modifiers.alt || modifiers.command || modifiers.mac_cmd));
    });
    // Enter: the non-destructive primary — unless a menu has it, a multi-line field takes it as
    // a new line, or another control has the focus (Enter presses that one).
    if !menu_open && ctx.input(|i| i.key_pressed(egui::Key::Enter) && i.modifiers.is_none()) {
        // Single-line fields take Enter as the dialog's; every other part presses itself.
        let emb = embedded(ctx, v, base);
        let in_field = v.body.iter().any(|b| match b {
            Block::Group { value: Value::Controls { controls }, .. } => controls.iter().any(|c| matches!(c, Control::Field { name, lines, .. } if *lines <= 1 && is(format!("field.{name}")))),
            _ => false,
        }) || emb.iter().any(|c| matches!(c.kind, EmbedKind::Field { lines } if lines <= 1) && Some(c.id) == focused);
        let other = !in_field && tab_order(ctx, v, base).into_iter().any(|id| Some(id) == focused) && !v.enter_candidate().is_some_and(|a| is(format!("action.{a}")));
        let multiline = v.body.iter().any(|b| match b {
            Block::Group { value: Value::Controls { controls }, .. } => controls.iter().any(|c| matches!(c, Control::Field { name, lines, .. } if *lines > 1 && is(format!("field.{name}")))),
            _ => false,
        }) || emb.iter().any(|c| matches!(c.kind, EmbedKind::Field { lines } if lines > 1) && Some(c.id) == focused);
        let bare = !v.enter_chord().ctrl;
        if !multiline && !other {
            // The candidate, enabled or not: the caller checks it after this batch's edits.
            if let Some(a) = v.enter_candidate().filter(|_| bare) {
                ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
                events.push(Event::Action(a.to_owned()));
            } else if v.explicit() {
                ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
            }
        }
    }
    // Ctrl+Enter: the primary of a dialog that opens in a field of several lines (where Enter
    // breaks the line), from anywhere in it.
    if !menu_open
        && v.enter_chord().ctrl
        && let Some(a) = v.enter_candidate()
        && ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter))
    {
        events.push(Event::Action(a.to_owned()));
    }
    let area = egui::Area::new(base).order(egui::Order::Foreground).fixed_pos(win.min).interactable(true).kind(egui::UiKind::Modal);
    ctx.memory_mut(|m| m.set_modal_layer(area.layer()));
    area.show(ctx, |ui| {
        crate::anchors::surface(ctx, ui.layer_id(), format!("dialog.{}.scrim", v.id), "dialog", win, crate::anchors::OverlayPolicy::Transient);
        ui.painter().rect_filled(win, 0.0, p.scrim);
        // The scrim takes the pointer (never the focus).
        let _ = ui.interact(win, base.with("scrim"), Sense::CLICK | Sense::DRAG);
        let sz = size(ui, v, win.height());
        let ppp = ui.ctx().pixels_per_point();
        let min = win.center() - sz.card / 2.0;
        let rect = Rect::from_min_size(pos2((min.x * ppp).round() / ppp, (min.y * ppp).round() / ppp), sz.card);
        ui.data_mut(|d| d.insert_temp(base.with("card").with("rect"), rect));
        // The card is drawn in its own Ui, whose node is the modal dialog — named, described —
        // and owns every control of the card (egui parents a widget's node to its Ui's).
        ui.scope_builder(egui::UiBuilder::new().max_rect(rect).id_salt("dialog-node"), |ui| {
            let node = ui.unique_id();
            let (name, description) = (v.accessible_name().to_owned(), v.accessible_description());
            ui.ctx().accesskit_node_builder(node, |b| {
                b.set_role(egui::accesskit::Role::Dialog);
                b.set_modal();
                b.set_label(name);
                if !description.is_empty() {
                    b.set_description(description);
                }
            });
            events.extend(card(ui, p, rect, v, &sz, base, &format!("dialog.{}", v.id), &[], embed.take()));
        });
    });
    settle(v, events)
}

/// **A dialog's outcome comes from its activations, in the order they were made.** The
/// window's input queue gives a pass at most one ownership change (`input_queue`), so a pass
/// holds at most one activation of this dialog's controls — egui's own click (press and
/// release on the control, the release still over it), a keyboard activation of the focused
/// control, an assistive action on its node, Esc delivered to it; the first one closes the
/// dialog and what follows reaches what is then on screen. Should a pass still hold two
/// (a control's own events), [`DialogView::settle`] decides — cancelling wins. The terminal
/// action is emitted **last**: every edit of the same input comes before it, so the caller
/// applies them, then checks the action against the updated draft ([`allowed`]).
fn settle(v: &DialogView, events: Vec<Event>) -> Vec<Event> {
    let pressed: Vec<String> = events.iter().filter_map(|e| if let Event::Action(a) = e { Some(a.clone()) } else { None }).collect();
    let mut out: Vec<Event> = events.into_iter().filter(|e| !matches!(e, Event::Action(_))).collect();
    let names: Vec<&str> = pressed.iter().map(String::as_str).collect();
    out.extend(v.settle(&names).map(|a| Event::Action(a.to_owned())));
    out
}

/// Whether dialog `id` is the top-most open one (the latest opening shown last pass or this
/// one), or not open yet (an opening is on top of what was there): only the top-most surface
/// receives the keys — an Esc or Enter settles only it.
pub(crate) fn is_top(ctx: &egui::Context, id: &str) -> bool {
    let pass = ctx.cumulative_pass_nr();
    ctx.data(|d| d.get_temp::<Open>(open_key())).is_none_or(|o| {
        let live: Vec<&OpenDialog> = o.iter().filter(|o| o.last + 1 >= pass && !o.ended).collect();
        match live.iter().find(|o| o.id == id) {
            None => true,
            Some(me) => live.iter().all(|o| o.instance <= me.instance),
        }
    })
}

/// Whether `action` can be pressed in `v` — the view built again from the draft after this
/// pass's edits: a press that an edit of the same batch made invalid does nothing.
pub(crate) fn allowed(v: &DialogView, action: &str) -> bool {
    v.actions.iter().any(|a| a.name == action && a.enabled())
}

/// Whether a dialog is open (shown last pass or this one): while one is, the window's own
/// keys stand down (the dialog owns the keyboard).
pub(crate) fn any_open(ctx: &egui::Context) -> bool {
    let pass = ctx.cumulative_pass_nr();
    ctx.data(|d| d.get_temp::<Open>(open_key())).is_some_and(|o| o.iter().any(|o| o.last + 1 >= pass))
}

/// The dialog on top of the window (shown last pass or this one): its host id and the
/// identity of this opening.
pub(crate) fn top_open(ctx: &egui::Context) -> Option<(String, u64)> {
    let pass = ctx.cumulative_pass_nr();
    ctx.data(|d| d.get_temp::<Open>(open_key())).and_then(|o| o.iter().rev().find(|o| o.last + 1 >= pass && !o.ended).map(|o| (o.id.clone(), o.instance)))
}

/// Once the window has applied a pass's actions: the dialogs it still asks for. An opening it
/// no longer asks for has ended — closed in this pass even if it was drawn in it — so the same
/// dialog drawn again is a new opening (a new instance, its own opening focus), and nothing
/// captured for the old one reaches it.
pub(crate) fn note_requested(ctx: &egui::Context, requested: &[String]) {
    ctx.data_mut(|d| {
        for o in d.get_temp_mut_or_default::<Open>(open_key()).iter_mut().filter(|o| !requested.contains(&o.id)) {
            o.ended = true;
        }
    });
}

/// The top-most dialog opening drawn in this pass (what this pass paints over the window).
pub(crate) fn drawn_top(ctx: &egui::Context) -> Option<(String, u64)> {
    let pass = ctx.cumulative_pass_nr();
    ctx.data(|d| d.get_temp::<Open>(open_key())).and_then(|o| o.iter().rev().find(|o| o.last == pass).map(|o| (o.id.clone(), o.instance)))
}

/// Whether a dialog was painted in this pass.
pub(crate) fn shown_this_pass(ctx: &egui::Context) -> bool {
    let pass = ctx.cumulative_pass_nr();
    ctx.data(|d| d.get_temp::<Open>(open_key())).is_some_and(|o| o.iter().any(|o| o.last == pass))
}

// ── The keyboard gate ────────────────────────────────────────────────────────────────────────

fn held_key() -> Id {
    Id::unique("ux-dialog-held-keys")
}

/// Whether the gate holds `e` while a dialog is open: every input that is not the pointer's —
/// a key (pressed or released), text, IME composition, a modifier change, a copy or cut, and
/// every paste (text, an image, the middle-click PRIMARY paste, whatever its source). The
/// pointer, the window's focus and assistive-technology requests pass: the modal layer already
/// keeps the pointer from what is under the dialog.
fn gated(e: &egui::Event) -> bool {
    use egui::Event as E;
    match e {
        E::Key { .. } | E::Text(_) | E::Ime(_) | E::ModifiersChanged(_) | E::Copy | E::Cut | E::Paste(_) | E::PasteImage(_) | E::MiddleClickPaste { .. } => true,
        E::PointerMoved(_)
        | E::MouseMoved(_)
        | E::PointerButton { .. }
        | E::PointerGone
        | E::Zoom(_)
        | E::Rotate(_)
        | E::Touch { .. }
        | E::MouseWheel { .. }
        | E::WindowFocused(_)
        | E::AccessKitActionRequest(_) => false,
    }
}

/// The layer of the widget assistive technology addresses as `node`, as laid out in the last
/// pass (or this one so far): `None` for a node no widget has now — one published earlier.
pub(crate) fn node_layer(ctx: &egui::Context, node: egui::accesskit::NodeId) -> Option<egui::LayerId> {
    ctx.viewport(|v| {
        [&v.prev_pass.widgets, &v.this_pass.widgets]
            .into_iter()
            .find_map(|w| w.layers().find_map(|(layer, rects)| rects.iter().any(|r| r.id.accesskit_id() == node).then_some(*layer)))
    })
}

/// Whether an assistive action on `node` reaches it while a dialog is open: by the pointer's
/// rule, only on the modal layer or above it (the dialog, a menu or the calendar it opened).
fn reaches(ctx: &egui::Context, node: egui::accesskit::NodeId) -> bool {
    node_layer(ctx, node).is_some_and(|layer| ctx.memory(|m| m.is_above_modal_layer(layer)))
}

/// The gate's allow-list: the paste chord still reaches the window's paste dispatcher, which
/// reads the clipboard for a dialog's field only (it attaches nothing to a composer while a
/// dialog is open); the text comes back as a paste event — held, and given to the dialog.
fn is_paste_chord(e: &egui::Event) -> bool {
    matches!(e, egui::Event::Key { key: egui::Key::V, modifiers, .. } if modifiers.command && !modifiers.alt)
        || matches!(e, egui::Event::Key { key: egui::Key::Paste, .. })
        || matches!(e, egui::Event::Key { key: egui::Key::Insert, modifiers, .. } if modifiers.shift)
}

/// The window's widgets under an open dialog are hidden from assistive technology this pass:
/// the dialog (and what it opens above it) is the only part offered. The pass's own dialog
/// node marks the modality; this takes the rest out of the tree.
fn hide_under(ctx: &egui::Context) {
    let under: Vec<Id> = ctx.viewport(|v| {
        v.this_pass.widgets.layers().flat_map(|(_, rects)| rects.iter().map(|r| (r.id, r.layer_id))).collect::<Vec<_>>()
    })
    .into_iter()
    .filter(|(id, layer)| ctx.has_accesskit_node(*id) && !ctx.memory(|m| m.is_above_modal_layer(*layer)))
    .map(|(id, _)| id)
    .collect();
    for id in under {
        ctx.accesskit_node_builder(id, egui::accesskit::Node::set_hidden);
    }
}

/// What the gate decided in a pass: the dialogs that paint in it (by host id, from the app's
/// dialog state and each one's paint condition, [`crate::app::Modal`]) and whether it held
/// the input.
#[derive(Clone, Default)]
struct Gate {
    pass: u64,
    requested: Vec<String>,
    open: bool,
}

fn gate_key() -> Id {
    Id::unique("ux-dialog-gate")
}

/// What the gate held, for the pass that held it: each event with its place in the input.
#[derive(Clone, Default)]
struct Held {
    pass: u64,
    events: Vec<(usize, egui::Event)>,
}

/// **The one gate for the keyboard while a dialog is open.** Called first thing in the
/// window's frame with the dialogs that paint in it (`requested`, by host id): when there is
/// one, every input event that is not the pointer's leaves the input ([`gated`]), held for the
/// dialog — from the pass its opening takes effect, before its first paint, to the pass it
/// closes in. Called again after the window's shortcuts (one may bring a dialog on screen):
/// from there the rest of the pass's input is held. Nothing drawn before or around the dialog can read
/// or consume one it never sees — no shortcut, no selection, no shell handler, whether or not
/// it checks for a dialog. The dialog drawn in this pass takes them back ([`claim_keys`]).
/// Held events belong to this pass: what no dialog claims is dropped at its end
/// ([`end_pass`]) — never replayed into a later pass or a later dialog.
pub(crate) fn hold_keys(ctx: &egui::Context, requested: &[String]) {
    let pass = ctx.cumulative_pass_nr();
    let prior = ctx.data(|d| d.get_temp::<Gate>(gate_key())).filter(|g| g.pass == pass);
    if prior.is_none() {
        ctx.data_mut(|d| d.remove::<Held>(held_key()));
    }
    let mut all = prior.as_ref().map(|g| g.requested.clone()).unwrap_or_default();
    all.extend(requested.iter().filter(|r| !all.contains(r)).cloned().collect::<Vec<_>>());
    let held_already = prior.as_ref().is_some_and(|g| g.open);
    // A dialog owns the input exactly while one paints: no memory of earlier passes — a hidden
    // pending dialog neither takes the window's keyboard nor delays another's opening.
    let open = !all.is_empty();
    ctx.data_mut(|d| d.insert_temp(gate_key(), Gate { pass, requested: all, open }));
    if !open || held_already {
        return;
    }
    // Assistive actions are scoped to the dialog, as the pointer is: one addressed to a node
    // under it — or to a node no widget has any more — is dropped. In the pass a dialog opens
    // nothing of it is drawn yet: every one is dropped.
    let modal_known = ctx.memory(|m| m.top_modal_layer().is_some());
    let targets: Vec<egui::accesskit::NodeId> = ctx.input(|i| {
        i.events.iter().filter_map(|e| if let egui::Event::AccessKitActionRequest(r) = e { Some(r.target_node) } else { None }).collect()
    });
    let refused: Vec<egui::accesskit::NodeId> = targets.into_iter().filter(|n| !modal_known || !reaches(ctx, *n)).collect();
    if !refused.is_empty() {
        ctx.input_mut(|i| i.events.retain(|e| !matches!(e, egui::Event::AccessKitActionRequest(r) if refused.contains(&r.target_node))));
    }
    let events: Vec<(usize, egui::Event)> = ctx.input_mut(|i| {
        let mut held = Vec::new();
        let mut rest = Vec::new();
        for (n, e) in std::mem::take(&mut i.events).into_iter().enumerate() {
            if gated(&e) && !is_paste_chord(&e) {
                held.push((n, e));
            } else {
                rest.push(e);
            }
        }
        i.events = rest;
        held
    });
    if !events.is_empty() {
        ctx.data_mut(|d| d.insert_temp(held_key(), Held { pass, events }));
    }
}

/// Gives the held events back, in their places among the rest, to the open dialog about to
/// read them — only in the pass that held them. The host calls it as it draws a dialog; a
/// dialog that reads keys before it is drawn (the calendar) calls it first.
pub(crate) fn claim_keys(ctx: &egui::Context) {
    let pass = ctx.cumulative_pass_nr();
    let held = ctx.data_mut(|d| {
        let h = d.get_temp::<Held>(held_key());
        d.remove::<Held>(held_key());
        h
    });
    let Some(held) = held.filter(|h| h.pass == pass) else { return };
    ctx.input_mut(|i| {
        for (n, e) in held.events {
            let at = n.min(i.events.len());
            i.events.insert(at, e);
        }
    });
    // The menus learn whether the last input was a key from what they can see.
    ux_side::note_input(ctx);
}


/// Notes that the menu of `trigger` (a row, a button) is open this pass: a dialog one of its
/// rows opens gives the focus back to the trigger, the menu's row being gone.
pub(crate) fn note_menu_choice(ctx: &egui::Context, trigger: Id) {
    let pass = ctx.cumulative_pass_nr();
    ctx.data_mut(|d| d.insert_temp(menu_trigger_key(), (trigger, pass)));
}

fn continued_key() -> Id {
    Id::unique("ux-dialog-continued")
}

fn menu_trigger_key() -> Id {
    Id::unique("ux-dialog-menu-trigger")
}

/// Once per pass, after every dialog has been shown: a dialog that was open and was not shown
/// this pass has closed, and what had the focus before it opened gets it back; what the
/// keyboard gate held and no dialog claimed is dropped.
pub(crate) fn end_pass(ctx: &egui::Context) {
    let pass = ctx.cumulative_pass_nr();
    // What the gate held and no dialog claimed is dropped: it belonged to this pass.
    ctx.data_mut(|d| d.remove::<Held>(held_key()));
    let shown = ctx.data(|d| d.get_temp::<Open>(open_key())).is_some_and(|o| o.iter().any(|o| o.last == pass));
    let gate = ctx.data(|d| d.get_temp::<Gate>(gate_key())).filter(|g| g.pass == pass);
    if shown || gate.as_ref().is_some_and(|g| g.open) {
        // The input the dialog had (also a batch that closed it) is its own: nothing drawn
        // after it this pass reads it.
        ctx.input_mut(|i| i.events.retain(|e| !gated(e) && !matches!(e, egui::Event::AccessKitActionRequest(_))));
    }
    if shown {
        hide_under(ctx);
    }
    // A dialog painted in this pass and the one before was open at this pass's start: the
    // gate must have known it — a dialog `Modal` does not name would get no opening frame.
    let continued = ctx.data(|d| d.get_temp::<(u64, Vec<String>)>(continued_key())).filter(|c| c.0 == pass).map(|c| c.1).unwrap_or_default();
    if let Some(g) = &gate {
        for id in &continued {
            debug_assert!(g.requested.contains(id), "dialog {id:?} is painted but crate::app::Modal did not request it at the gate");
        }
    }
    // The exit guard (owner, 2026-12-03): a pointer release on a dialog shown this pass arms
    // its card; if the dialog has closed when the next press comes, within the double-click
    // window, that press (and its release) is swallowed — a double-click's second click never
    // lands on what was behind the dialog (`input_queue`).
    if ctx.input(|i| i.pointer.primary_released()) {
        let (t, window) = (ctx.input(|i| i.time), ctx.options(|o| o.input_options.max_double_click_delay));
        let shown: Vec<String> = ctx.data(|d| d.get_temp::<Open>(open_key())).unwrap_or_default().into_iter().filter(|o| o.last == pass).map(|o| o.id).collect();
        for id in shown {
            if let Some(card) = part_rect(ctx, &id, "card") {
                crate::input_queue::arm(ctx, id, card, t + window);
            }
        }
    }
    let closed: Vec<Option<Id>> = ctx.data_mut(|d| {
        let open = d.get_temp_mut_or_default::<Open>(open_key());
        let (gone, kept): (Vec<_>, Vec<_>) = std::mem::take(open).into_iter().partition(|o| o.last < pass);
        *open = kept;
        gone.into_iter().map(|o| o.opener).collect()
    });
    for opener in closed.into_iter().flatten() {
        ctx.memory_mut(|m| m.request_focus(opener));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hird_core::dialog_view::{Action, DialogWidth};

    fn key(k: egui::Key) -> egui::Event {
        modified_key(k, egui::Modifiers::NONE)
    }

    fn modified_key(k: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key { key: k, physical_key: None, pressed: true, repeat: false, modifiers }
    }

    fn input(events: Vec<egui::Event>) -> egui::RawInput {
        egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280.0, 800.0))), events, ..Default::default() }
    }

    fn question_frame(ctx: &egui::Context, id: Id, answer: &mut String, events: Vec<egui::Event>) -> (Rect, Id, egui::FullOutput) {
        let mut frame = Rect::NOTHING;
        let mut submit = Id::NULL;
        let mut output = ctx.run_ui(input(events), |ui| {
            ui.set_width(275.0);
            frame = question_answer(ui, &Palette::DARK, id, answer, "Your answer…", false).1;
            assert!(ui.next_widget_position().y >= frame.bottom());
            submit = ux::button(ui, &Palette::DARK, &ux::ButtonText {
                variant: hird_core::design::sheet::ButtonVariant::Primary,
                label: hird_core::requests::QUESTION_SUBMIT,
                hint: Some("Enter"),
            }, true).id;
        });
        output.textures_delta.clear();
        (frame, submit, output)
    }

    fn painted_answer<'a>(output: &'a egui::FullOutput, answer: &str) -> (&'a egui::epaint::TextShape, Rect) {
        output.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(t) if t.galley.text() == answer => Some((t, shape.clip_rect)),
            _ => None,
        }).expect("the text editor painted the current answer")
    }

    #[test]
    fn question_answer_shows_each_empty_hint_with_and_without_focus() {
        use hird_core::requests::{QUESTION_OTHER_PLACEHOLDER, QUESTION_TEXT_PLACEHOLDER};
        for hint in [QUESTION_TEXT_PLACEHOLDER, QUESTION_OTHER_PLACEHOLDER] {
            let ctx = egui::Context::default();
            ctx.set_pixels_per_point(1.0);
            let id = Id::unique(hint);
            let mut answer = String::new();
            for focused in [false, true] {
                if focused {
                    ctx.memory_mut(|memory| memory.request_focus(id));
                }
                let mut frame = Rect::NOTHING;
                let mut output = ctx.run_ui(input(vec![]), |ui| {
                    ui.set_width(275.0);
                    let (response, rect) = question_answer(ui, &Palette::DARK, id, &mut answer, hint, false);
                    assert_eq!(response.has_focus(), focused);
                    frame = rect;
                });
                output.textures_delta.clear();
                let (text, clip) = painted_answer(&output, hint);
                let ink = text.visual_bounding_rect();
                assert!(ink.is_positive());
                assert!(frame.contains_rect(ink));
                assert!(clip.contains_rect(ink), "hint {hint:?} with focus {focused} is clipped by {clip:?}");
            }
        }
    }

    #[test]
    fn question_answer_grows_with_wrapped_text_and_clips_at_the_scroll_limit() {
        let ctx = egui::Context::default();
        let id = Id::unique("question-answer");
        let mut answer = String::from("Yes, ");
        ctx.memory_mut(|m| m.request_focus(id));
        let mut draw = |events| {
            let (frame, _, output) = question_frame(&ctx, id, &mut answer, events);
            let (text, clip) = painted_answer(&output, &answer);
            (frame, text.visual_bounding_rect(), clip, text.galley.rows.len())
        };

        let (initial, _, _, _) = draw(vec![]);
        assert_eq!(initial.height(), control::HEIGHT);
        let (grown, ink, clip, rows) = draw(vec![egui::Event::Paste(
            "here is an answer that wraps across multiple lines inside the question card.".into(),
        )]);
        assert!((2..control::QUESTION_ANSWER_MAX_ROWS as usize).contains(&rows));
        assert!(grown.height() > initial.height());
        assert!(grown.contains_rect(ink));
        assert!(clip.contains_rect(ink));

        let (capped, ink, clip, rows) = draw(vec![egui::Event::Paste(" More details.".repeat(100))]);
        assert!(rows > control::QUESTION_ANSWER_MAX_ROWS as usize);
        assert_eq!(capped.height(), text::UI.line * control::QUESTION_ANSWER_MAX_ROWS as f32 + 2.0 * control::INPUT_PAD_Y);
        assert!(ink.height() > capped.height());
        assert!(capped.contains_rect(ink.intersect(clip)));

        ux_side::request_scroll(&ctx, &format!("field.scroll.{id:?}"), 40.0);
        let (scrolled, after, clip, _) = draw(vec![]);
        assert_eq!(scrolled, capped);
        assert!(after.top() > ink.top());
        assert!(scrolled.contains_rect(after.intersect(clip)));
    }

    #[test]
    fn question_answer_enter_ends_editing_and_shift_enter_inserts_a_line_break() {
        let ctx = egui::Context::default();
        let id = Id::unique("answer-enter");
        let mut answer = String::from("First");
        ctx.memory_mut(|m| m.request_focus(id));
        question_frame(&ctx, id, &mut answer, vec![]);
        question_frame(&ctx, id, &mut answer, vec![modified_key(egui::Key::Enter, egui::Modifiers::SHIFT)]);
        assert!(ctx.memory(|m| m.has_focus(id)));
        assert_eq!(answer, "First\n");
        question_frame(&ctx, id, &mut answer, vec![
            egui::Event::Text("Second".into()),
            key(egui::Key::Enter),
            egui::Event::Text("After Enter".into()),
        ]);
        assert!(!ctx.memory(|m| m.has_focus(id)));
        assert_eq!(answer, "First\nSecond");
    }

    #[test]
    fn question_answer_tab_skips_the_scrollbar_and_focuses_send_answers() {
        let ctx = egui::Context::default();
        let id = Id::unique("answer-tab");
        let mut answer = "Many rows\n".repeat(20);
        ctx.memory_mut(|m| m.request_focus(id));
        question_frame(&ctx, id, &mut answer, vec![]);
        let (_, submit, _) = question_frame(&ctx, id, &mut answer, vec![key(egui::Key::Tab)]);
        assert!(ctx.memory(|m| m.has_focus(submit)));
    }

    #[test]
    fn question_answer_first_paste_and_later_edits_keep_the_caret_visible() {
        let ctx = egui::Context::default();
        let id = Id::unique("answer-paste");
        let mut answer = String::new();
        ctx.memory_mut(|m| m.request_focus(id));
        question_frame(&ctx, id, &mut answer, vec![]);
        let paste = format!("{}last line", "A pasted line.\n".repeat(25));
        for event in [egui::Event::Paste(paste), modified_key(egui::Key::Enter, egui::Modifiers::SHIFT)] {
            let (frame, _, output) = question_frame(&ctx, id, &mut answer, vec![event]);
            let (text, clip) = painted_answer(&output, &answer);
            let cursor = egui::TextEdit::load_state(&ctx, id).unwrap().cursor.char_range().unwrap().primary;
            assert_eq!(usize::from(cursor.index), answer.chars().count());
            let caret = text.galley.pos_from_cursor(cursor).translate(text.pos.to_vec2());
            assert!(frame.contains_rect(caret));
            assert!(clip.expand(0.5).contains_rect(caret), "caret {caret:?} outside {clip:?}");
        }
    }

    #[test]
    fn question_answer_replacement_clamps_a_scrolled_offset_before_painting() {
        let ctx = egui::Context::default();
        let id = Id::unique("answer-replace");
        let mut answer = "An old line.\n".repeat(25);
        ctx.memory_mut(|m| m.request_focus(id));
        ux_side::request_scroll(&ctx, &format!("field.scroll.{id:?}"), 200.0);
        let (frame, _, output) = question_frame(&ctx, id, &mut answer, vec![]);
        assert!(painted_answer(&output, &answer).0.pos.y < frame.top());
        let (frame, _, output) = question_frame(&ctx, id, &mut answer, vec![
            modified_key(egui::Key::A, egui::Modifiers::COMMAND),
            egui::Event::Paste("Short replacement".into()),
        ]);
        assert_eq!(answer, "Short replacement");
        assert_eq!(frame.height(), control::HEIGHT);
        let (text, clip) = painted_answer(&output, &answer);
        assert!(frame.contains_rect(text.visual_bounding_rect()));
        assert!(clip.contains_rect(text.visual_bounding_rect()));
    }

    #[test]
    fn question_answer_five_rows_fit_in_the_viewport_at_fractional_scaling() {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.03);
        let id = Id::unique("answer-rounded");
        let mut answer = "One\nTwo\nThree\nFour\nFive".to_owned();
        let (frame, _, output) = question_frame(&ctx, id, &mut answer, vec![]);
        let (text, clip) = painted_answer(&output, &answer);
        assert_eq!(text.galley.rows.len(), control::QUESTION_ANSWER_MAX_ROWS as usize);
        assert!((clip.bottom() - text.pos.y + 0.01) >= text.galley.size().y);
        assert!(frame.contains_rect(text.visual_bounding_rect()));
        let has_thumb = |output: &egui::FullOutput| {
            let thumb = Palette::DARK.text2.gamma_multiply(hird_core::design::scroll::REST_ALPHA);
            output.shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Rect(rect) if rect.fill == thumb))
        };
        assert!(!has_thumb(&output));
        answer.push_str("\nSix");
        let (_, _, output) = question_frame(&ctx, id, &mut answer, vec![]);
        assert!(has_thumb(&output));
    }

    #[test]
    fn a_fixed_one_line_field_keeps_wide_text_on_one_row() {
        let ctx = egui::Context::default();
        let mut value = "A long value in an external form field. ".repeat(8);
        let mut frame = Rect::NOTHING;
        let mut output = ctx.run_ui(input(vec![]), |ui| {
            let id = Id::unique("one-line-field");
            ui.memory_mut(|m| m.request_focus(id));
            frame = ui.allocate_exact_size(vec2(200.0, control::HEIGHT), Sense::hover()).0;
            edit_text(ui, &Palette::DARK, frame, id, &mut value, "", 1, Interaction::default());
        });
        output.textures_delta.clear();
        let (text, clip) = output.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(t) if t.galley.text() == value => Some((t, shape.clip_rect)),
            _ => None,
        }).expect("the text editor painted the value");
        assert_eq!(text.galley.rows.len(), 1);
        assert!(text.galley.size().x > frame.width());
        assert!(frame.contains_rect(text.visual_bounding_rect().intersect(clip)));
    }

    /// Review 2, round 4, item 1: with a dialog open the gate takes every input that is not
    /// the pointer's — keys, text, IME, modifier changes, copy, and each kind of paste — and
    /// lets the pointer and the paste chord through; the dialog drawn in the same pass gets
    /// them back in their places; one not claimed in its pass is gone in the next.
    #[test]
    fn the_gate_holds_all_but_the_pointer_for_its_pass_only() {
        let ctx = egui::Context::default();
        let v = DialogView::new("gate", "Gate", DialogWidth::Confirm);
        ctx.run_ui(input(vec![]), |ui| {
            let _ = show(ui.ctx(), &Palette::DARK, &v);
        }).textures_delta.clear();
        let image = std::sync::Arc::new(egui::ColorImage::filled([2, 2], egui::Color32::RED));
        let chord = egui::Event::Key { key: egui::Key::V, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::COMMAND };
        let events = vec![
            egui::Event::ModifiersChanged(egui::Modifiers::SHIFT),
            key(egui::Key::Escape),
            egui::Event::PointerMoved(pos2(10.0, 10.0)),
            egui::Event::Text("a".into()),
            egui::Event::Ime(egui::ImeEvent::Commit("k".into())),
            egui::Event::Copy,
            egui::Event::Paste("p".into()),
            egui::Event::PasteImage(image),
            egui::Event::MiddleClickPaste { pos: pos2(10.0, 10.0), text: "m".into() },
            chord,
        ];
        let kind = |e: &egui::Event| format!("{e:?}").chars().take_while(|c| c.is_alphanumeric()).collect::<String>();
        let (mut seen, mut back) = (Vec::new(), Vec::new());
        ctx.run_ui(input(events.clone()), |ui| {
            hold_keys(ui.ctx(), &["gate".to_owned()]);
            seen = ui.input(|i| i.events.iter().map(kind).collect::<Vec<_>>());
            claim_keys(ui.ctx());
            back = ui.input(|i| i.events.iter().map(kind).collect::<Vec<_>>());
            let _ = show(ui.ctx(), &Palette::DARK, &v);
            end_pass(ui.ctx());
        }).textures_delta.clear();
        assert_eq!(seen, vec!["PointerMoved".to_owned(), "Key".to_owned()], "only the pointer and the paste chord pass the gate");
        assert_eq!(back, events.iter().map(kind).collect::<Vec<_>>(), "given back in their places");
        // Held and not claimed in its pass: dropped, not given to the next pass's dialog.
        let mut later = Vec::new();
        ctx.run_ui(input(vec![key(egui::Key::Enter)]), |ui| {
            hold_keys(ui.ctx(), &["gate".to_owned()]);
            end_pass(ui.ctx());
        }).textures_delta.clear();
        ctx.run_ui(input(vec![]), |ui| {
            hold_keys(ui.ctx(), &[]);
            claim_keys(ui.ctx());
            later = ui.input(|i| i.events.iter().map(kind).collect::<Vec<_>>());
        }).textures_delta.clear();
        assert!(later.is_empty(), "nothing replayed: {later:?}");
    }

    fn delete() -> DialogView {
        let mut v = DialogView::new("t-delete", "Delete “Fix frame decoder”?", DialogWidth::Confirm);
        v.body = vec![Block::prose("Its transcript is removed."), Block::Check { name: "harness".into(), label: "Also delete the session".into(), checked: true, tip: None }];
        v.actions = vec![Action::danger("delete", "Delete"), Action::cancel()];
        v
    }

    fn create() -> DialogView {
        let mut v = DialogView::new("t-create", "New project", DialogWidth::Form);
        v.body = vec![Block::field("Name", "name", "api", "billing-service")];
        v.actions = vec![Action::primary("create", "Create"), Action::cancel()];
        v
    }

    /// One pass: an opener button behind, and the dialog when `open`. Returns its events.
    fn pass(ctx: &egui::Context, v: Option<&DialogView>, events: Vec<egui::Event>) -> Vec<Event> {
        let p = crate::theme::Palette::DARK;
        let mut out = Vec::new();
        ctx.run_ui(input(events), |ui| {
            let _ = ui.add(egui::Button::new("Open").sense(Sense::click()));
            if let Some(v) = v {
                out = show(ui.ctx(), &p, v);
            }
            end_pass(ui.ctx());
        })
        .textures_delta
        .clear();
        out
    }

    fn focused_part(ctx: &egui::Context, v: &DialogView) -> Option<String> {
        let f = ctx.memory(|m| m.focused())?;
        let base = Id::unique(("ux-dialog", v.id.as_str()));
        let mut parts: Vec<String> = v.body.iter().flat_map(|b| b.controls()).map(|n| format!("field.{n}")).collect();
        parts.extend(v.actions.iter().map(|a| format!("action.{}", a.name)));
        parts.into_iter().find(|part| base.with(part.as_str()) == f)
    }

    #[test]
    fn a_destructive_confirmation_opens_on_cancel_and_enter_never_confirms_it() {
        let ctx = egui::Context::default();
        let v = delete();
        pass(&ctx, None, vec![]);
        for _ in 0..2 {
            pass(&ctx, Some(&v), vec![]);
        }
        assert_eq!(focused_part(&ctx, &v).as_deref(), Some("action.cancel"));
        // Tab to Delete, then Enter: nothing.
        let mut at = Vec::new();
        for _ in 0..4 {
            pass(&ctx, Some(&v), vec![key(egui::Key::Tab)]);
            at.push(focused_part(&ctx, &v));
            if at.last().is_some_and(|f| f.as_deref() == Some("action.delete")) {
                break;
            }
        }
        assert_eq!(focused_part(&ctx, &v).as_deref(), Some("action.delete"), "Tab reaches Delete: {at:?}");
        let ev = pass(&ctx, Some(&v), vec![key(egui::Key::Enter)]);
        assert!(ev.is_empty(), "Enter on Delete does nothing: {ev:?}");
        // Space on it presses it.
        let ev = pass(&ctx, Some(&v), vec![key(egui::Key::Space)]);
        assert_eq!(ev, vec![Event::Action("delete".into())]);
    }

    /// P613, P614: a list's filter field opens with the focus; Up and Down move the list's
    /// cursor from there and Enter chooses its row; with no cursor Enter is the dialog's; an
    /// edit of the filter puts the cursor away.
    #[test]
    fn a_filter_field_drives_its_list() {
        use hird_core::dialog_view::{Control, ListView, Value};
        let ctx = egui::Context::default();
        let mut v = DialogView::new("t-filter", "Choose", DialogWidth::Form);
        v.body = vec![
            Block::field("Name", "name", "", "x"),
            Block::Group { label: "Filter".into(), value: Value::Controls { controls: vec![Control::Field { name: "q".into(), value: String::new(), placeholder: String::new(), lines: 1, width: None, error: None }] }, caption: None },
            Block::List(ListView { name: "rows".into(), header: "Rows".into(), action: None, items: vec![("a".into(), "A".into()), ("b".into(), "B".into()), ("c".into(), "C".into())], note: None, query: Some("q".into()), checks: None, dots: Vec::new() }),
        ];
        v.focus = Some("q".into());
        v.actions = vec![Action::primary("go", "Go"), Action::cancel()];
        pass(&ctx, Some(&v), vec![]);
        pass(&ctx, Some(&v), vec![]);
        assert_eq!(focused_part(&ctx, &v).as_deref(), Some("field.q"), "it opens on the filter");
        assert_eq!(pass(&ctx, Some(&v), vec![key(egui::Key::Enter)]), vec![Event::Action("go".into())], "no cursor: the dialog's Enter");
        assert!(pass(&ctx, Some(&v), vec![key(egui::Key::ArrowDown)]).is_empty());
        assert!(pass(&ctx, Some(&v), vec![key(egui::Key::ArrowDown)]).is_empty());
        assert_eq!(focused_part(&ctx, &v).as_deref(), Some("field.q"), "the focus stays in the filter");
        assert_eq!(pass(&ctx, Some(&v), vec![key(egui::Key::Enter)]), vec![Event::Choose("rows".into(), "b".into())]);
        // Up from no cursor: the last row; typing puts the cursor away.
        assert!(pass(&ctx, Some(&v), vec![key(egui::Key::ArrowUp)]).is_empty());
        let ev = pass(&ctx, Some(&v), vec![egui::Event::Text("z".into())]);
        assert_eq!(ev, vec![Event::Edit("q".into(), "z".into())]);
        assert_eq!(pass(&ctx, Some(&v), vec![key(egui::Key::Enter)]), vec![Event::Action("go".into())]);
    }

    /// The Tags dialog's checklist: from its filter, Up and Down move the cursor and Space
    /// ticks the row under it (not typed into the filter); with no cursor Space types; Enter
    /// is always the dialog's (Save), never the list's.
    #[test]
    fn a_checklist_is_ticked_with_space_from_its_filter_and_enter_saves() {
        use hird_core::dialog_view::{Control, ListView, Value};
        let ctx = egui::Context::default();
        let mut v = DialogView::new("t-checklist", "Tags", DialogWidth::Confirm);
        v.body = vec![
            Block::Group { label: "Filter".into(), value: Value::Controls { controls: vec![Control::Field { name: "q".into(), value: String::new(), placeholder: String::new(), lines: 1, width: None, error: None }] }, caption: None },
            Block::List(ListView { name: "tags".into(), header: "Tags".into(), action: None, items: vec![("a".into(), "Bug".into()), ("b".into(), "Review".into())], note: None, query: Some("q".into()), checks: Some(vec![false, true]), dots: vec!["#ff0000".into(), "#00ff00".into()] }),
        ];
        v.focus = Some("q".into());
        v.actions = vec![Action::primary("save", "Save"), Action::cancel()];
        pass(&ctx, Some(&v), vec![]);
        pass(&ctx, Some(&v), vec![]);
        assert_eq!(focused_part(&ctx, &v).as_deref(), Some("field.q"));
        let space = || vec![key(egui::Key::Space), egui::Event::Text(" ".into())];
        assert_eq!(pass(&ctx, Some(&v), space()), vec![Event::Edit("q".into(), " ".into())], "no cursor: Space types");
        assert!(pass(&ctx, Some(&v), vec![key(egui::Key::ArrowDown)]).is_empty());
        assert!(pass(&ctx, Some(&v), vec![key(egui::Key::ArrowDown)]).is_empty());
        assert_eq!(pass(&ctx, Some(&v), space()), vec![Event::Toggle("b".into())], "Space ticks the row under the cursor");
        assert_eq!(focused_part(&ctx, &v).as_deref(), Some("field.q"), "the focus stays in the filter");
        assert_eq!(pass(&ctx, Some(&v), vec![key(egui::Key::Enter)]), vec![Event::Action("save".into())], "Enter saves");
    }

    #[test]
    fn tab_stays_inside_the_dialog() {
        let ctx = egui::Context::default();
        let v = delete();
        pass(&ctx, None, vec![]);
        pass(&ctx, Some(&v), vec![]);
        let mut seen = Vec::new();
        for _ in 0..8 {
            pass(&ctx, Some(&v), vec![key(egui::Key::Tab)]);
            seen.push(focused_part(&ctx, &v));
        }
        assert!(seen.iter().all(Option::is_some), "the focus never leaves the dialog: {seen:?}");
        for part in ["field.harness", "action.delete", "action.cancel"] {
            assert!(seen.iter().any(|s| s.as_deref() == Some(part)), "{part} is reached: {seen:?}");
        }
    }

    #[test]
    fn esc_cancels_and_the_focus_returns_to_the_opener() {
        let ctx = egui::Context::default();
        let v = create();
        // The opener has the focus when the dialog opens.
        let mut opener = None;
        ctx.run_ui(input(vec![]), |ui| {
            let r = ui.add(egui::Button::new("Open").sense(Sense::click()));
            r.request_focus();
            opener = Some(r.id);
        })
        .textures_delta
        .clear();
        assert_eq!(ctx.memory(|m| m.focused()), opener);
        pass(&ctx, Some(&v), vec![]);
        pass(&ctx, Some(&v), vec![]);
        assert_eq!(focused_part(&ctx, &v).as_deref(), Some("field.name"), "a form opens on its first field");
        let ev = pass(&ctx, Some(&v), vec![key(egui::Key::Escape)]);
        assert_eq!(ev, vec![Event::Action("cancel".into())]);
        pass(&ctx, None, vec![]);
        pass(&ctx, None, vec![]);
        assert_eq!(ctx.memory(|m| m.focused()), opener, "the focus is back on the opener");
    }

    #[test]
    fn enter_confirms_a_form_but_not_from_cancel_and_not_while_disabled() {
        let ctx = egui::Context::default();
        let mut v = create();
        pass(&ctx, Some(&v), vec![]);
        pass(&ctx, Some(&v), vec![]);
        let ev = pass(&ctx, Some(&v), vec![key(egui::Key::Enter)]);
        assert_eq!(ev, vec![Event::Action("create".into())], "Enter in the field confirms");
        v.actions[0] = Action::primary("create", "Create").disabled(Some("Name it first"));
        let ev = pass(&ctx, Some(&v), vec![key(egui::Key::Enter)]);
        // Enter asks for the primary whatever its state (an edit of the same batch may change
        // it); the caller's check on the updated draft is what refuses it.
        assert_eq!(ev, vec![Event::Action("create".into())]);
        assert!(!allowed(&v, "create"), "a disabled primary is not pressed");
    }

    #[test]
    fn esc_never_dismisses_a_pending_request() {
        let ctx = egui::Context::default();
        let mut v = create();
        v.keeps_on_esc = true;
        pass(&ctx, Some(&v), vec![]);
        let ev = pass(&ctx, Some(&v), vec![key(egui::Key::Escape)]);
        assert!(ev.is_empty(), "{ev:?}");
    }

    #[test]
    fn the_wheel_over_the_preview_scrolls_it_then_the_body() {
        let ctx = egui::Context::default();
        let p = crate::theme::Palette::DARK;
        let mut v = DialogView::new("t-scroll", "Fork this thread", DialogWidth::Form);
        let preview: String = (1..=30).map(|i| format!("line {i}\n")).collect();
        v.body.push(Block::Disclosure { name: "preview".into(), closed: "Show".into(), open: "Hide".into(), is_open: true, body: Some(preview), waiting: String::new() });
        v.body.push(Block::field("Next", "next", "", ""));
        for i in 0..30 {
            v.body.push(Block::prose(format!("Paragraph {i} of a body long enough to scroll inside the card.")));
        }
        v.actions = vec![Action::primary("ok", "OK"), Action::cancel()];
        let mut t = 0.0;
        let mut frame = |events: Vec<egui::Event>| {
            t += 1.0 / 60.0;
            let raw = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280.0, 600.0))), time: Some(t), events, ..Default::default() };
            ctx.run_ui(raw, |ui| {
                let _ = show(ui.ctx(), &p, &v);
            })
            .textures_delta
            .clear();
        };
        for _ in 0..3 {
            frame(vec![]);
        }
        let verb = || part_rect(&ctx, "t-scroll", "field.preview").expect("drawn").top();
        let start = verb();
        let (title, ok) = (part_rect(&ctx, "t-scroll", "title"), part_rect(&ctx, "t-scroll", "action.ok"));
        // The pointer over the preview's block, under its verb.
        let at = pos2(640.0, start + control::HEIGHT_SMALL + space::S + 40.0);
        let wheel = || egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: vec2(0.0, -40.0), phase: egui::TouchPhase::Move, modifiers: egui::Modifiers::NONE, source: egui::MouseWheelSource::Wheel };
        frame(vec![egui::Event::PointerMoved(at)]);
        // The first notch scrolls the preview: the body holds still.
        frame(vec![egui::Event::PointerMoved(at), wheel()]);
        for _ in 0..10 {
            frame(vec![egui::Event::PointerMoved(at)]);
        }
        assert!((verb() - start).abs() < 0.5, "the body moved while the preview could scroll: {} -> {}", start, verb());
        // Past the preview's end the wheel goes on to the body.
        for _ in 0..30 {
            frame(vec![egui::Event::PointerMoved(at), wheel()]);
        }
        for _ in 0..10 {
            frame(vec![egui::Event::PointerMoved(at)]);
        }
        assert!(verb() < start - 1.0, "the body scrolled once the preview was at its end: {} -> {}", start, verb());
        // The title and the actions held still; the field under the preview (it had the focus
        // as the dialog opened, now scrolled out of view) comes back into view when the focus
        // returns to it: Tab to OK, Shift+Tab back.
        assert_eq!(part_rect(&ctx, "t-scroll", "title"), title);
        assert_eq!(part_rect(&ctx, "t-scroll", "action.ok"), ok);
        let tab = |modifiers| egui::Event::Key { key: egui::Key::Tab, physical_key: None, pressed: true, repeat: false, modifiers };
        frame(vec![tab(egui::Modifiers::NONE)]);
        frame(vec![]);
        frame(vec![tab(egui::Modifiers::SHIFT)]);
        for _ in 0..10 {
            frame(vec![]);
        }
        let field = part_rect(&ctx, "t-scroll", "field.next").expect("drawn");
        let body_bottom = ok.expect("drawn").top() - hird_core::design::depth::DIALOG_ACTIONS_GAP;
        assert!(field.bottom() <= body_bottom + 0.5 && field.top() >= title.expect("drawn").bottom(), "the focused field is in view: {field:?}");
        assert_eq!(part_rect(&ctx, "t-scroll", "title"), title);
    }


    /// A page's dialogs on the host: an alert's OK by Enter or Esc; a confirm's Esc cancels and
    /// its Enter accepts; a prompt's edit comes before its OK in the same batch.
    #[test]
    fn page_dialogs_answer_ok_or_cancel() {
        use hird_core::dialog_view::page_dialog;
        for (k, want) in [(egui::Key::Enter, "ok"), (egui::Key::Escape, "ok")] {
            let ctx = egui::Context::default();
            let v = page_dialog(0, "localhost:5173", "Saved.", "");
            pass(&ctx, Some(&v), vec![]);
            pass(&ctx, Some(&v), vec![]);
            assert_eq!(pass(&ctx, Some(&v), vec![key(k)]), vec![Event::Action(want.into())], "alert, {k:?}");
        }
        for (k, want) in [(egui::Key::Escape, "cancel"), (egui::Key::Enter, "ok")] {
            let ctx = egui::Context::default();
            let v = page_dialog(1, "localhost:5173", "Leave?", "");
            pass(&ctx, Some(&v), vec![]);
            pass(&ctx, Some(&v), vec![]);
            assert_eq!(pass(&ctx, Some(&v), vec![key(k)]), vec![Event::Action(want.into())], "confirm, {k:?}");
        }
        let ctx = egui::Context::default();
        let v = page_dialog(2, "localhost:5173", "Your name?", "An");
        pass(&ctx, Some(&v), vec![]);
        pass(&ctx, Some(&v), vec![]);
        let ev = pass(&ctx, Some(&v), vec![key(egui::Key::End), egui::Event::Text("a".into()), key(egui::Key::Enter)]);
        assert_eq!(ev, vec![Event::Edit("answer".into(), "Ana".into()), Event::Action("ok".into())], "the edit first, then OK");
    }

}
