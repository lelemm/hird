//! The UX refresh's primitives: rows, buttons, fields, tabs, toggles, checkboxes, selectors,
//! group headers, the worked line and its steps, show-more lines, menus and the scrollbar.
//!
//! Every size, gap, radius and line width comes from [`hird_core::design`]; every colour is a
//! [`Palette`] role (the state blends are derived roles there). Each painter takes the rectangle it
//! draws in and an explicit [`Interaction`]: production code fills it from the
//! `egui::Response` ([`interaction`]), the state sheets (`ux_sheet`) force it. Both call these
//! same functions, so a sheet shows what a screen will draw.
//!
//! Rules that bite here: no chevron, triangle or bullet for disclosure; lines only per the
//! border policy (a disabled control is muted text, never a dashed outline); hover never moves
//! anything (hover-only actions have reserved slots); the focus ring is 2 px inside the hit
//! area and independent of selection; the title has priority over metadata; regular and bold
//! faces only.

use std::sync::Arc;

use egui::{Color32, FontFamily, FontId, Galley, Painter, Pos2, Rect, Response, Stroke, StrokeKind, Ui, Vec2, pos2, vec2};
use hird_core::design::icon;
use hird_core::design::sheet::{self, ButtonVariant, Git, GitPart, GroupStyle, LeafMark, SelectorStyle, TreeNode, UnreadStyle};
use hird_core::design::{Interaction, Type, control, depth, line, menu, radius, row, scroll, space, text};

use crate::icons;
use crate::theme::Palette;

pub(crate) use hird_core::design::sheet::Axis;

// ── Basics ───────────────────────────────────────────────────────────────────────────────────

/// What a painter drew, in points: the anchors of `docs/07-ui.md`'s sheets and scenes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Painted {
    /// What can be seen: the fill, the plate, the glyph.
    pub visual: Rect,
    /// What takes the pointer.
    pub hit: Rect,
    /// The main text's ink box.
    pub text: Option<Rect>,
}

impl Painted {
    pub(crate) fn same(r: Rect) -> Self {
        Self { visual: r, hit: r, text: None }
    }

    fn with_text(mut self, t: Rect) -> Self {
        self.text = Some(t);
        self
    }
}

/// The state of a control from its response this frame. Selection, multi-selection, unread,
/// open and invalid are the caller's to add.
pub(crate) fn interaction(r: &Response) -> Interaction {
    Interaction {
        hovered: r.hovered() || (r.contains_pointer() && r.enabled()),
        pressed: r.is_pointer_button_down_on(),
        focused: r.has_focus() && fully_visible(r),
        disabled: !r.enabled(),
        ..Interaction::default()
    }
}

/// The whole hit and its inside focus ring must be inside the current clip.
pub(crate) fn fully_visible(r: &Response) -> bool {
    r.rect.is_positive() && r.interact_rect.expand(0.05).contains_rect(r.rect)
}

/// Reveal a keyboard stop, or the active row of a composite keyboard stop, in its nearest
/// scroller. The transcript uses a measured offset so its top-block anchor keeps working.
pub(crate) fn reveal_focus(ui: &Ui, id: egui::Id, rect: Rect) -> bool {
    let visible = rect.is_positive() && ui.clip_rect().expand(0.05).contains_rect(rect);
    if visible || !ui.memory(|m| m.has_focus(id)) {
        return visible;
    }
    let Some(scroll) = ui.stack().iter().find(|stack| stack.kind() == Some(egui::UiKind::ScrollArea)) else {
        return false;
    };
    if crate::thread::owns_scroll(ui.ctx(), scroll.scope_id) {
        crate::thread::reveal_control(ui, rect);
    } else {
        // Scroll a little beyond a clipped edge. Fractional viewport bounds
        // and pixel-rounded widget positions can otherwise leave a focused
        // row half a point clipped after an exact-edge reveal.
        let padding = egui::vec2(0.0, 1.0);
        ui.scroll_to_rect_animation(rect.expand2(padding), None, egui::style::ScrollAnimation::none());
    }
    false
}

/// Keep keyboard and assistive activation from clicking a clipped control. Pointer input
/// still uses egui's clipped hit, including partially visible controls the user can see.
pub(crate) fn scroll_control(ui: &Ui, mut response: Response) -> Response {
    if response.enabled() && (response.sense.is_focusable() || response.sense.senses_click() || response.sense.senses_drag()) {
        crate::thread::protect_from_jump(ui, response.interact_rect);
    }
    if !fully_visible(&response) {
        if response.gained_focus() || crate::ux_side::last_input_was_key(ui.ctx()) {
            reveal_focus(ui, response.id, response.rect);
        }
        response.flags.remove(egui::response::Flags::FAKE_PRIMARY_CLICKED);
    }
    response
}

pub(crate) fn interact(ui: &Ui, rect: Rect, id: egui::Id, sense: egui::Sense) -> Response {
    scroll_control(ui, ui.interact(rect, id, sense))
}

/// A plate may extend horizontally into the timeline or scrollbar margin. Those parts are
/// decorative. Keep the actual target and its ring inside the readable column.
pub(crate) fn trim_hit_width(ui: &Ui, rect: Rect) -> Rect {
    let clip = ui.clip_rect();
    rect.with_min_x(rect.left().max(clip.left())).with_max_x(rect.right().min(clip.right()))
}

/// Where screenshot scenes put the states they force on painters (by anchor id).
pub(crate) const FORCED: &str = "ux-forced-states";

/// The state forced on the painter of `anchor` (screenshot variants), merged into `st`.
pub(crate) fn with_forced(ctx: &egui::Context, anchor: &str, st: Interaction) -> Interaction {
    let forced = ctx.data(|d| d.get_temp::<std::collections::HashMap<String, Interaction>>(egui::Id::unique(FORCED))).and_then(|m| m.get(anchor).copied());
    match forced {
        Some(f) => Interaction {
            hovered: st.hovered || f.hovered,
            pressed: st.pressed || f.pressed,
            selected: st.selected || f.selected,
            focused: st.focused || f.focused,
            disabled: st.disabled || f.disabled,
            multi: st.multi || f.multi,
            unread: st.unread || f.unread,
            open: st.open || f.open,
            invalid: st.invalid || f.invalid,
        },
        None => st,
    }
}

/// The font of a text role.
pub(crate) fn font(t: Type) -> FontId {
    if t.bold { FontId::new(t.size, FontFamily::Name("bold".into())) } else { FontId::proportional(t.size) }
}

/// The icon face at `size`.
pub(crate) fn icon_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(crate::theme::ICONS.into()))
}

/// An icon of `hird_core::design::icon`, centred at `c`, `size` high. Returns its ink box.
pub(crate) fn glyph(painter: &Painter, c: Pos2, size: f32, code: char, color: Color32) -> Rect {
    painter.text(c, egui::Align2::CENTER_CENTER, code, icon_font(size), color)
}

/// The monospace role.
pub(crate) fn mono() -> FontId {
    FontId::monospace(text::MONO.size)
}

const BOLD_UI: Type = Type { bold: true, ..text::UI };
const BOLD_CAPTION: Type = Type { bold: true, ..text::CAPTION };

fn galley(ui: &Ui, s: &str, f: FontId, c: Color32) -> Arc<Galley> {
    ui.fonts_mut(|fo| fo.layout_no_wrap(s.to_owned(), f, c))
}

/// One line cut to `w` with an ellipsis.
fn elided(ui: &Ui, s: &str, f: &FontId, c: Color32, w: f32) -> Arc<Galley> {
    crate::widgets::elided(ui, s, f, c, w)
}

fn width(ui: &Ui, s: &str, f: FontId) -> f32 {
    galley(ui, s, f, Color32::WHITE).size().x
}

/// Draws `g` from `x`, centred in the line box that starts at `top` and is `h` high.
fn put(painter: &Painter, g: Arc<Galley>, x: f32, top: f32, h: f32, c: Color32) -> Rect {
    let r = Rect::from_min_size(pos2(x, top + (h - g.size().y) / 2.0), g.size());
    painter.galley(r.min, g, c);
    r
}

/// As [`put`], ending at `right`.
fn put_right(painter: &Painter, g: Arc<Galley>, right: f32, top: f32, h: f32, c: Color32) -> Rect {
    let x = right - g.size().x;
    put(painter, g, x, top, h, c)
}

fn ink(p: &Palette, st: Interaction) -> Color32 {
    if st.disabled { p.unavailable } else { p.text }
}

fn ink2(p: &Palette, st: Interaction) -> Color32 {
    if st.disabled { p.unavailable } else { p.text2 }
}

/// The keyboard focus ring: 2 px, inside `hit`, on the control radius.
pub(crate) fn focus_ring(painter: &Painter, hit: Rect, c: Color32) {
    painter.rect_stroke(hit, radius::CONTROL, Stroke::new(line::FOCUS, c), StrokeKind::Inside);
}

// ── Rows ─────────────────────────────────────────────────────────────────────────────────────

/// A row's fill: none at rest, hover, pressed, selected (and selected under the pointer),
/// the multi-selection tint. Disabled rows do not react.
pub(crate) fn row_fill(p: &Palette, st: Interaction) -> Option<Color32> {
    if st.disabled {
        return None;
    }
    let base = if st.multi { Some(p.multi) } else if st.selected { Some(p.selected) } else { None };
    match (base, st.pressed, st.hovered) {
        (_, true, _) => Some(p.pressed),
        (Some(_), false, true) => Some(p.selected_hover),
        (Some(b), false, false) => Some(b),
        (None, false, true) => Some(p.hover),
        (None, false, false) => None,
    }
}

/// Under the row's content: its fill and the multi-selection's left mark (D138).
pub(crate) fn row_back(painter: &Painter, p: &Palette, rect: Rect, st: Interaction) {
    if let Some(f) = row_fill(p, st) {
        painter.rect_filled(rect, radius::CONTROL, f);
    }
    if st.multi && !st.disabled {
        let bar = Rect::from_min_size(pos2(rect.left() + space::XS, rect.top() + row::PAD_Y), vec2(line::MULTI, rect.height() - row::PAD_Y * 2.0));
        painter.rect_filled(bar, line::MULTI / 2.0, p.text);
    }
}

/// Over the row's content: the unread ring (candidate U1: inside the focus ring's band, so
/// both show) and the focus ring.
pub(crate) fn row_front(painter: &Painter, p: &Palette, rect: Rect, st: Interaction) {
    row_front_with(painter, p, rect, st, UnreadStyle::U1);
}

fn row_front_with(painter: &Painter, p: &Palette, rect: Rect, st: Interaction, unread: UnreadStyle) {
    if st.unread && !st.disabled && unread == UnreadStyle::U1 {
        painter.rect_stroke(rect.shrink(line::FOCUS), radius::CONTROL - line::FOCUS, Stroke::new(line::HAIRLINE, p.unseen), StrokeKind::Inside);
    }
    if st.focused && !st.disabled {
        focus_ring(painter, rect, p.focus);
    }
}

/// A row's slots: `left 12 · slot 16 · 8 · text … 8 · trailing · 12`. A hover action (`⋯`)
/// takes the trailing slot's place; it has no slot of its own.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Anatomy {
    /// The leading slot, centred on the first line.
    pub lead: Rect,
    /// Where the title starts.
    pub text_x: f32,
    /// Where trailing text ends.
    pub right: f32,
    /// The first line's box.
    pub line_top: f32,
}

pub(crate) fn anatomy(rect: Rect, lead: bool, depth: u32) -> Anatomy {
    let left = rect.left() + row::PAD_X + row::INDENT * depth as f32;
    let line_top = rect.top() + row::PAD_Y;
    let slot = Rect::from_min_size(pos2(left, line_top + (text::UI.line - row::SLOT) / 2.0), Vec2::splat(row::SLOT));
    let text_x = if lead { rect.left() + row::TITLE_OFFSET + row::INDENT * depth as f32 } else { left };
    Anatomy { lead: slot, text_x, right: rect.right() - row::PAD_X, line_top }
}

/// The glyph of a state mark; the running mark is the spinner, idle ones draw nothing.
pub(crate) use hird_core::design::icon::mark_glyph;

/// A state mark centred at `c`: a glyph of the icon table at 16, or the spinner at the row's
/// mark size.
pub(crate) fn paint_mark(painter: &Painter, p: &Palette, c: Pos2, m: hird_core::attention::Mark, thread: Option<&hird_core::attention::ThreadDisplay>) {
    paint_mark_sized(painter, p, c, m, thread, SPINNER);
}

/// [`paint_mark`] with the spinner at `size` (the header's gutter: `mark::HEADER`).
pub(crate) fn paint_mark_sized(painter: &Painter, p: &Palette, c: Pos2, m: hird_core::attention::Mark, thread: Option<&hird_core::attention::ThreadDisplay>, size: f32) {
    match (mark_glyph(m), thread) {
        (Some(g), _) => {
            glyph(painter, c, row::ICON, g, p.mark(m));
        }
        (None, Some(d)) => icons::thread_mark(painter, c, size, d, p),
        (None, None) => icons::mark(painter, c, size, m, p),
    }
}

/// The trailing slot of a row's first line: `text` (the age) at rest, `⋯` in its place on
/// hover or keyboard focus when the row has More actions. The slot is as wide as the wider of
/// the two, so the title never moves. Returns the slot.
#[allow(clippy::too_many_arguments, reason = "a line's place, its text and the row's state")]
fn trailing(ui: &Ui, p: &Palette, right: f32, top: f32, h: f32, text: &str, action: bool, st: Interaction) -> Rect {
    let painter = ui.painter();
    let g = galley(ui, text, font(text::CAPTION), ink2(p, st));
    let w = if action { g.size().x.max(row::ICON) } else { g.size().x };
    let slot = Rect::from_min_size(pos2(right - w, top), vec2(w, h));
    if action && (st.hovered || st.focused) && !st.disabled {
        glyph(painter, pos2(right - row::ICON / 2.0, top + h / 2.0), row::ICON, icon::MORE, p.text2);
    } else {
        put_right(painter, g, right, top, h, ink2(p, st));
    }
    slot
}

/// What leads a row.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Lead<'a> {
    None,
    Mark(hird_core::attention::Mark),
    #[allow(dead_code, reason = "the sidebar's rows move to it in the next step")]
    Thread(&'a hird_core::attention::ThreadDisplay),
    Check(bool),
    Node(TreeNode),
}

/// The running spinner's size in the leading slot (the glyphs are 16; the spinner's ring
/// matches their ink).
const SPINNER: f32 = hird_core::design::mark::ROW;

fn paint_lead(painter: &Painter, p: &Palette, slot: Rect, lead: Lead<'_>, st: Interaction) {
    let c = slot.center();
    let mp;
    let p = if st.disabled {
        mp = muted(p);
        &mp
    } else {
        p
    };
    match lead {
        Lead::None => {}
        Lead::Mark(m) => paint_mark(painter, p, c, m, None),
        Lead::Thread(d) => paint_mark(painter, p, c, d.mark, Some(d)),
        Lead::Check(on) => {
            if on {
                glyph(painter, c, row::ICON, icon::CHECK, ink(p, st));
            }
        }
        Lead::Node(n) => {
            let g = match n {
                TreeNode::FolderOpen => icon::FOLDER_OPEN,
                TreeNode::FolderClosed => icon::FOLDER,
                TreeNode::File => icon::FILE,
            };
            // Open, the folder's glyph is in the primary ink, closed in the secondary: with no
            // chevron, the glyph is the expanded state.
            let ink = if n == TreeNode::FolderOpen { ink(p, st) } else { ink2(p, st) };
            glyph(painter, c, row::ICON, g, ink);
        }
    }
}

/// A sheet mark as the app's mark.
pub(crate) fn mark_of(m: sheet::Mark) -> hird_core::attention::Mark {
    use hird_core::attention::Mark as M;
    match m {
        sheet::Mark::Running => M::Running,
        sheet::Mark::NeedsYou => M::NeedsYou,
        sheet::Mark::Waiting => M::Waiting,
        sheet::Mark::Done => M::Done,
        sheet::Mark::Failed => M::Failed,
        sheet::Mark::Idle => M::Idle,
    }
}

/// A thread's meta line: provider glyph · branch · git summary · workers.
#[derive(Clone, Copy, Debug)]
pub(crate) struct MetaLine<'a> {
    pub provider: &'a str,
    pub branch: &'a str,
    pub git: Git,
    pub workers: u32,
}

fn git_color(p: &Palette, part: GitPart) -> Color32 {
    match part {
        GitPart::Added => p.git_added,
        GitPart::Modified => p.git_modified,
        GitPart::Deleted => p.git_deleted,
        GitPart::Ahead | GitPart::Behind => p.text2,
    }
}

/// One item of a meta line.
#[derive(Clone, Debug)]
enum Item<'a> {
    Glyph(&'a str),
    Branch(&'a str),
    Git(Vec<(GitPart, String)>),
    Workers(u32),
    /// A focusable bare link (`#33290`).
    Link(&'a str),
    Text(&'a str),
}

/// The meta line from `x0` to `right` in the caption line at `top`. Items never ellipsize
/// mid-item: while the line does not fit, whole items leave in `drop` order (indices into
/// `items`); only then does the branch — the one free-text item — ellipsize. Returns the drawn
/// text's box.
#[allow(clippy::too_many_arguments, reason = "a line's place, its items and their order")]
fn paint_meta(ui: &Ui, p: &Palette, x0: f32, right: f32, top: f32, items: &[Item<'_>], drop: &[usize], st: Interaction) -> Rect {
    let painter = ui.painter();
    let f = font(text::CAPTION);
    let h = text::CAPTION.line;
    // Meta-line glyphs are 12.
    let glyph_w = text::CAPTION.size;
    let w = |it: &Item<'_>| -> f32 {
        match it {
            Item::Glyph(_) => glyph_w,
            Item::Branch(b) => glyph_w + space::XS + width(ui, b, f.clone()),
            Item::Git(parts) => parts.iter().map(|(part, s)| git_part_width(ui, *part, s, &f)).sum::<f32>() + space::XS * parts.len().saturating_sub(1) as f32,
            Item::Workers(n) => glyph_w + space::XS + width(ui, &n.to_string(), f.clone()),
            Item::Link(s) => width(ui, s, font(BOLD_CAPTION)),
            Item::Text(s) => width(ui, s, f.clone()),
        }
    };
    let shown = |it: &Item<'_>| !matches!(it, Item::Branch(b) if b.is_empty()) && !matches!(it, Item::Git(g) if g.is_empty()) && !matches!(it, Item::Workers(0));
    let mut keep: Vec<bool> = items.iter().map(shown).collect();
    let total = |keep: &[bool]| -> f32 {
        let ws: Vec<f32> = items.iter().zip(keep).filter(|(_, k)| **k).map(|(it, _)| w(it)).collect();
        ws.iter().sum::<f32>() + space::S * ws.len().saturating_sub(1) as f32
    };
    for &i in drop {
        if x0 + total(&keep) <= right {
            break;
        }
        keep[i] = false;
    }
    let over = (x0 + total(&keep) - right).max(0.0);
    let mut x = x0;
    let mut ink_box = Rect::from_min_size(pos2(x0, top), vec2(glyph_w, h));
    let mid = top + h / 2.0;
    let c2 = ink2(p, st);
    for (it, k) in items.iter().zip(&keep) {
        if !*k {
            continue;
        }
        match it {
            Item::Glyph(kind) => {
                provider_glyph(painter, pos2(x + glyph_w / 2.0, mid), glyph_w, kind, st.disabled, p);
                x += glyph_w;
            }
            Item::Branch(b) => {
                self::glyph(painter, pos2(x + glyph_w / 2.0, mid), glyph_w, icon::BRANCH, c2);
                x += glyph_w + space::XS;
                let room = width(ui, b, f.clone()) - over;
                if room > glyph_w {
                    let r = put(painter, elided(ui, b, &f, c2, room), x, top, h, c2);
                    ink_box = ink_box.union(r);
                    x = r.right();
                }
            }
            Item::Git(parts) => {
                for (n, (part, s)) in parts.iter().enumerate() {
                    if n > 0 {
                        x += space::XS;
                    }
                    let c = if st.disabled { p.unavailable } else { git_color(p, *part) };
                    // Ahead and behind: the arrow glyph of the icon table (12 wide), 2, the count;
                    // the bundled text face has no arrows.
                    if let Some(g) = git_arrow(*part) {
                        self::glyph(painter, pos2(x + glyph_w / 2.0, mid), glyph_w, g, c);
                        x += glyph_w + space::HAIR;
                        let digits = s.trim_start_matches(['↑', '↓']);
                        let r = put(painter, galley(ui, digits, f.clone(), c), x, top, h, c);
                        ink_box = ink_box.union(r);
                        x = r.right();
                        continue;
                    }
                    let r = put(painter, galley(ui, s, f.clone(), c), x, top, h, c);
                    ink_box = ink_box.union(r);
                    x = r.right();
                }
            }
            Item::Workers(n) => {
                self::glyph(painter, pos2(x + glyph_w / 2.0, mid), glyph_w, icon::PEOPLE, c2);
                x += glyph_w + space::XS;
                let r = put(painter, galley(ui, &n.to_string(), f.clone(), c2), x, top, h, c2);
                ink_box = ink_box.union(r);
                x = r.right();
            }
            Item::Link(s) => {
                let c = ink(p, st);
                let r = put(painter, galley(ui, s, font(BOLD_CAPTION), c), x, top, h, c);
                ink_box = ink_box.union(r);
                x = r.right();
            }
            Item::Text(s) => {
                let r = put(painter, galley(ui, s, f.clone(), c2), x, top, h, c2);
                ink_box = ink_box.union(r);
                x = r.right();
            }
        }
        x += space::S;
    }
    ink_box
}

/// The glyph of a git part drawn as an arrow (ahead, behind).
fn git_arrow(part: GitPart) -> Option<char> {
    match part {
        GitPart::Ahead => Some(icon::AHEAD),
        GitPart::Behind => Some(icon::BEHIND),
        _ => None,
    }
}

/// A git part's width: an arrow part is its 12 glyph, 2, and its count.
fn git_part_width(ui: &Ui, part: GitPart, s: &str, f: &FontId) -> f32 {
    match git_arrow(part) {
        Some(_) => text::CAPTION.size + space::HAIR + width(ui, s.trim_start_matches(['↑', '↓']), f.clone()),
        None => width(ui, s, f.clone()),
    }
}

/// A row title: UI 14, regular; bold only while the thread is unseen (the title's weight
/// means unread, everywhere).
fn title_font(st: Interaction) -> FontId {
    font(if st.unread { text::ROW_TITLE } else { text::UI })
}

/// The palette with every mark muted, for a disabled row.
fn muted(p: &Palette) -> Palette {
    let u = p.unavailable;
    Palette { running: u, needs: u, failed: u, done: u, text2: u, text: u, fast: u, ultrafast: u, ..*p }
}

/// A provider's glyph, `d` across: its logo (rasterised at the exact pixel size and placed on
/// the pixel grid, so it is crisp at 1×), or for an unknown provider its initial in a ring.
pub(crate) fn provider_glyph(painter: &Painter, c: Pos2, d: f32, kind: &str, dim: bool, p: &Palette) {
    match crate::logos::for_kind(kind) {
        Some((logo, own)) => {
            let color = own.unwrap_or(p.text);
            let ink = if dim {
                crate::logos::Ink::Tint(p.unavailable.gamma_multiply(color.a() as f32 / 255.0))
            } else {
                crate::logos::Ink::Own { fallback: color, alpha: 1.0 }
            };
            crate::logos::draw_crisp(painter, c, d, logo, ink);
        }
        None => crate::agents_ui::harness_mark(painter, c, d, Some(kind), None, dim, p),
    }
}

/// A sidebar thread row (48): mark · title (bold, priority) · age, then the meta line.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ThreadRow<'a> {
    pub lead: Lead<'a>,
    pub title: &'a str,
    pub age: &'a str,
    pub meta: MetaLine<'a>,
    /// The row has More actions: `⋯` takes the age's place on hover and focus.
    pub action: bool,
    /// How unread shows (a candidate).
    pub unread: UnreadStyle,
}

pub(crate) fn sidebar_row(ui: &Ui, p: &Palette, rect: Rect, st: Interaction, r: &ThreadRow<'_>) -> Painted {
    let painter = ui.painter();
    row_back(painter, p, rect, st);
    let a = anatomy(rect, true, 0);
    paint_lead(painter, p, a.lead, r.lead, st);
    let lh = text::ROW_TITLE.line;
    let slot = trailing(ui, p, a.right, a.line_top, lh, r.age, r.action, st);
    let mut title_end = slot.left() - row::GAP;
    if r.unread == UnreadStyle::U2 {
        // Its own slot, reserved on every row, so titles end at the same place.
        let dot = Rect::from_min_size(pos2(title_end - row::UNREAD_DOT, a.line_top + (lh - row::UNREAD_DOT) / 2.0), Vec2::splat(row::UNREAD_DOT));
        if st.unread && !st.disabled {
            painter.circle_filled(dot.center(), row::UNREAD_DOT / 2.0, p.unseen);
        }
        title_end = dot.left() - row::GAP;
    }
    let tg = elided(ui, r.title, &title_font(st), ink(p, st), title_end - a.text_x);
    let title_r = put(painter, tg, a.text_x, a.line_top, lh, ink(p, st));
    let line2 = a.line_top + lh;
    // The git summary leaves before the branch is cut.
    let m = r.meta;
    let items = [Item::Glyph(m.provider), Item::Branch(m.branch), Item::Git(m.git.parts()), Item::Workers(m.workers)];
    paint_meta(ui, p, a.text_x, a.right, line2, &items, &[2], st);
    row_front_with(painter, p, rect, st, r.unread);
    Painted::same(rect).with_text(title_r)
}

/// A dock row (68): mark · title · state word · age / what it is doing / the meta line with
/// the PR link, model and target (target, then model, leave first when narrow). More actions
/// in its reserved slot.
#[derive(Clone, Copy, Debug)]
pub(crate) struct DockRow<'a> {
    pub lead: Lead<'a>,
    pub title: &'a str,
    pub status: &'a str,
    pub age: &'a str,
    pub doing: &'a str,
    pub meta: MetaLine<'a>,
    pub pr: &'a str,
    pub model: &'a str,
    pub target: &'a str,
}

pub(crate) fn dock_row(ui: &Ui, p: &Palette, rect: Rect, st: Interaction, r: &DockRow<'_>) -> Painted {
    let painter = ui.painter();
    row_back(painter, p, rect, st);
    let a = anatomy(rect, true, 0);
    paint_lead(painter, p, a.lead, r.lead, st);
    let lh = text::ROW_TITLE.line;
    // Right-aligned together: the state word, 8, the age (or `⋯` in its place).
    let slot = trailing(ui, p, a.right, a.line_top, lh, r.age, true, st);
    let status_r = put_right(painter, galley(ui, r.status, font(text::CAPTION), ink2(p, st)), slot.left() - row::GAP, a.line_top, lh, ink2(p, st));
    let title_r = put(painter, elided(ui, r.title, &title_font(st), ink(p, st), status_r.left() - row::GAP - a.text_x), a.text_x, a.line_top, lh, ink(p, st));
    let l2 = a.line_top + lh;
    put(painter, elided(ui, r.doing, &font(text::UI), ink2(p, st), a.right - a.text_x), a.text_x, l2, text::UI.line, ink2(p, st));
    let l3 = l2 + text::UI.line;
    // Narrow, the target leaves, then the model, then the workers (zero counts are never
    // shown); then the branch is cut.
    let m = r.meta;
    let items = [
        Item::Glyph(m.provider),
        Item::Branch(m.branch),
        Item::Git(m.git.parts()),
        Item::Workers(m.workers),
        Item::Link(r.pr),
        Item::Text(r.model),
        Item::Text(r.target),
    ];
    paint_meta(ui, p, a.text_x, a.right, l3, &items, &[6, 5, 3], st);
    row_front(painter, p, rect, st);
    Painted::same(rect).with_text(title_r)
}

/// A one-line row (32): menus, trees, navigation. `trailing` is caption text (a shortcut, a
/// note) or a git letter in its colour.
#[derive(Clone, Copy, Debug)]
pub(crate) struct LineRow<'a> {
    pub lead: Lead<'a>,
    pub label: &'a str,
    pub trailing: Option<(&'a str, Option<Color32>)>,
    pub depth: u32,
}

pub(crate) fn line_row(ui: &Ui, p: &Palette, rect: Rect, st: Interaction, r: &LineRow<'_>) -> Painted {
    let painter = ui.painter();
    row_back(painter, p, rect, st);
    let a = anatomy(rect, !matches!(r.lead, Lead::None), r.depth);
    paint_lead(painter, p, a.lead, r.lead, st);
    let lh = text::UI.line;
    let mut room_end = a.right;
    if let Some((t, c)) = r.trailing {
        let c = if st.disabled { p.unavailable } else { c.unwrap_or(p.text2) };
        let tr = put_right(painter, galley(ui, t, font(text::CAPTION), c), a.right, a.line_top, lh, c);
        room_end = tr.left() - row::GAP;
    }
    let lr = put(painter, elided(ui, r.label, &font(text::UI), ink(p, st), room_end - a.text_x), a.text_x, a.line_top, lh, ink(p, st));
    row_front(painter, p, rect, st);
    Painted::same(rect).with_text(lr)
}

/// A git letter's colour (`M`, `A`, `D`).
pub(crate) fn git_letter_color(p: &Palette, letter: &str) -> Color32 {
    match letter {
        "A" | "U" => p.git_added,
        "D" => p.git_deleted,
        _ => p.git_modified,
    }
}

// ── Buttons ──────────────────────────────────────────────────────────────────────────────────

/// A button: a label and an optional key hint (caption text inside, never a box).
#[derive(Clone, Copy, Debug)]
pub(crate) struct ButtonText<'a> {
    pub variant: ButtonVariant,
    pub label: &'a str,
    pub hint: Option<&'a str>,
}

/// The hint drawn as the return glyph instead of the word.
pub(crate) const RETURN: &str = "Enter";

fn button_font(v: ButtonVariant) -> FontId {
    font(if matches!(v, ButtonVariant::Primary | ButtonVariant::Destructive) { BOLD_UI } else { text::UI })
}

pub(crate) fn button_size(ui: &Ui, b: &ButtonText<'_>) -> Vec2 {
    vec2(button_width(b, |label, font| width(ui, label, font)), control::HEIGHT)
}

pub(crate) fn button_width(b: &ButtonText<'_>, mut measure: impl FnMut(&str, FontId) -> f32) -> f32 {
    let mut w = control::PAD_X * 2.0 + measure(b.label, button_font(b.variant));
    if let Some(h) = b.hint {
        w += row::GAP
            + match h.strip_suffix(RETURN) {
                Some(prefix) => measure(prefix, font(text::CAPTION)) + text::CAPTION.size,
                None => measure(h, font(text::CAPTION)),
            };
    }
    w.ceil()
}

/// A button's size in `room` wide, and the width its label wraps at when it is wider than the
/// room: the label wraps inside the button (20 lines, 12 at each side, at least 32 high) — the
/// button never grows past the room.
pub(crate) fn button_in(ui: &Ui, b: &ButtonText<'_>, room: f32) -> (Vec2, Option<f32>) {
    let size = button_size(ui, b);
    if size.x <= room {
        return (size, None);
    }
    let hint = size.x - control::PAD_X * 2.0 - width(ui, b.label, button_font(b.variant));
    let w = (room - control::PAD_X * 2.0 - hint).max(row::SLOT * 2.0);
    let g = wrapped_label(ui, b, Color32::WHITE, w);
    #[allow(clippy::cast_precision_loss, reason = "a handful of lines")]
    let lines = g.rows.len().max(1) as f32;
    let size = vec2((g.size().x + control::PAD_X * 2.0 + hint).ceil().min(room), (lines * text::UI.line + control::INPUT_PAD_Y * 2.0).max(control::HEIGHT));
    (size, Some(w))
}

/// A button's label wrapped at `w`, on the 20 line of the UI type.
fn wrapped_label(ui: &Ui, b: &ButtonText<'_>, c: Color32, w: f32) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::single_section(b.label.to_owned(), egui::TextFormat { font_id: button_font(b.variant), color: c, line_height: Some(text::UI.line), ..Default::default() });
    job.wrap.max_width = w;
    ui.fonts_mut(|f| f.layout_job(job))
}

/// Paints a button in `rect` (its size from [`button_size`]).
pub(crate) fn paint_button(ui: &Ui, p: &Palette, rect: Rect, st: Interaction, b: &ButtonText<'_>) -> Painted {
    paint_button_wrapped(ui, p, rect, st, b, None)
}

/// As [`paint_button`], its label laid out to `wrap` wide when given (a label wider than the
/// room the button has wraps inside it rather than widening its card).
pub(crate) fn paint_button_wrapped(ui: &Ui, p: &Palette, rect: Rect, st: Interaction, b: &ButtonText<'_>, wrap: Option<f32>) -> Painted {
    let painter = ui.painter();
    let solid = matches!(b.variant, ButtonVariant::Primary | ButtonVariant::Destructive);
    let filled = solid && !st.disabled;
    let (fill, fg, hint_c) = if solid {
        // Disabled, the primary keeps its plate (pressed) with a muted label.
        let (rest, hover, pressed) = if b.variant == ButtonVariant::Destructive {
            (p.failed, p.failed_hover, p.failed_pressed)
        } else {
            (p.primary, p.primary_hover, p.primary_pressed)
        };
        let fill = if st.disabled {
            Some(p.pressed)
        } else if st.pressed {
            Some(pressed)
        } else if st.hovered {
            Some(hover)
        } else {
            Some(rest)
        };
        let ink = if b.variant == ButtonVariant::Destructive { p.on_failed } else { p.on_primary };
        let fg = if st.disabled { p.unavailable } else { ink };
        (fill, fg, fg)
    } else {
        let fill = if st.disabled {
            None
        } else if st.pressed {
            Some(p.pressed)
        } else if st.hovered {
            Some(p.hover)
        } else {
            None
        };
        let fg = if st.disabled {
            p.unavailable
        } else if b.variant == ButtonVariant::Danger {
            p.failed
        } else {
            p.text
        };
        (fill, fg, if st.disabled { p.unavailable } else { p.text2 })
    };
    if let Some(f) = fill {
        painter.rect_filled(rect, radius::CONTROL, f);
    }
    let lh = text::UI.line;
    let top = rect.center().y - lh / 2.0;
    let tr = match wrap {
        Some(w) => {
            let g = wrapped_label(ui, b, fg, w);
            let r = Rect::from_min_size(pos2(rect.left() + control::PAD_X, rect.center().y - g.size().y / 2.0), g.size());
            painter.galley(r.min, g, fg);
            r
        }
        None => {
            let font = button_font(b.variant);
            let label = if b.hint.is_some() {
                galley(ui, b.label, font, fg)
            } else {
                crate::ux_side::elided(ui, b.label, &font, fg, (rect.width() - 2.0 * control::PAD_X).max(0.0))
            };
            put(painter, label, rect.left() + control::PAD_X, top, lh, fg)
        }
    };
    if let Some(h) = b.hint {
        if let Some(prefix) = h.strip_suffix(RETURN) {
            let x = if prefix.is_empty() { tr.right() + row::GAP } else { put(painter, galley(ui, prefix, font(text::CAPTION), hint_c), tr.right() + row::GAP, top, lh, hint_c).right() };
            glyph(painter, pos2(x + text::CAPTION.size / 2.0, rect.center().y), text::CAPTION.size, icon::RETURN, hint_c);
        } else {
            put(painter, galley(ui, h, font(text::CAPTION), hint_c), tr.right() + row::GAP, top, lh, hint_c);
        }
    }
    if st.focused && !st.disabled {
        // On a filled button the ring takes the button's ink, one step inside its edge, so it
        // shows against the fill.
        if filled {
            painter.rect_stroke(rect.shrink(line::FOCUS), radius::CONTROL - line::FOCUS, Stroke::new(line::FOCUS, fg), StrokeKind::Inside);
        } else {
            focus_ring(painter, rect, p.focus);
        }
    }
    Painted::same(rect).with_text(tr)
}

/// A button laid out in `ui`, with its state from the response.
#[allow(dead_code, reason = "production screens move to it scene by scene")]
pub(crate) fn button(ui: &mut Ui, p: &Palette, b: &ButtonText<'_>, enabled: bool) -> Response {
    button_with_id(ui, p, b, enabled, None)
}

/// One line in a wrapping action strip. An abbreviated label keeps its full accessible name.
pub(crate) fn button_elided(ui: &mut Ui, p: &Palette, b: &ButtonText<'_>, enabled: bool) -> Response {
    let mut size = button_size(ui, b);
    size.x = size.x.min(ui.max_rect().width());
    let response = measured_button(ui, p, b, enabled, None, (size, None));
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, b.label));
    response
}

pub(crate) fn button_with_id(ui: &mut Ui, p: &Palette, b: &ButtonText<'_>, enabled: bool, id: Option<egui::Id>) -> Response {
    let measured = button_in(ui, b, ui.max_rect().width());
    measured_button(ui, p, b, enabled, id, measured)
}

fn measured_button(ui: &mut Ui, p: &Palette, b: &ButtonText<'_>, enabled: bool, id: Option<egui::Id>, (size, wrap): (Vec2, Option<f32>)) -> Response {
    let sense = if enabled { egui::Sense::click() } else { egui::Sense::hover() };
    let (rect, resp) = if let Some(id) = id {
        let (_, rect) = ui.allocate_space(size);
        (rect, ui.interact(rect, id, sense))
    } else {
        ui.allocate_exact_size(size, sense)
    };
    let resp = scroll_control(ui, resp);
    let mut st = interaction(&resp);
    st.disabled = !enabled;
    paint_button_wrapped(ui, p, rect, st, b, wrap);
    resp
}

#[derive(Clone, Copy)]
pub(crate) struct GroupButton<'a> {
    pub text: ButtonText<'a>,
    pub enabled: bool,
    pub id: Option<egui::Id>,
}

impl<'a> GroupButton<'a> {
    pub(crate) fn new(variant: ButtonVariant, label: &'a str, hint: Option<&'a str>) -> Self {
        Self { text: ButtonText { variant, label, hint }, enabled: true, id: None }
    }
}

pub(crate) struct ActionGroup {
    pub decisions: Vec<(usize, Response)>,
    pub helper: Option<Response>,
}

/// Wraps the buttons as one action group and moves the small auxiliary action below it
/// when it cannot keep its own trailing slot.
pub(crate) fn action_group(ui: &mut Ui, p: &Palette, buttons: &[GroupButton<'_>], pair: Option<(usize, usize)>, helper: Option<&str>) -> ActionGroup {
    // A long title or code block above the actions can grow egui's layout bounds.
    // Fit the action rows to the actual interactive width of the card.
    let available = ui.available_rect_before_wrap();
    let room = (available.right().min(ui.clip_rect().right()) - available.left()).max(0.0);
    let tight = room < 2.0 * control::HEIGHT;
    let measured: Vec<_> = buttons.iter().map(|b| {
        if tight { (vec2(room, control::HEIGHT), None) } else { button_in(ui, &b.text, room) }
    }).collect();
    let widths: Vec<_> = measured.iter().map(|(size, _)| size.x).collect();
    let small = helper.map(|label| (width(ui, label, font(text::CAPTION)) + control::PAD_X_SMALL * 2.0).ceil());
    let plan = hird_core::shell_layout::action_rows(room, &widths, pair, small);
    let mut out = ActionGroup { decisions: Vec::with_capacity(buttons.len()), helper: None };
    let row_gap = (space::S - ui.spacing().item_spacing.y).max(0.0);
    for (n, row) in plan.rows.into_iter().enumerate() {
        if n > 0 {
            ui.add_space(row_gap);
        }
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = space::XS;
            for i in row {
                let mut b = buttons[i];
                if tight { b.text.hint = None; }
                let resp = measured_button(ui, p, &b.text, b.enabled, b.id, measured[i]);
                let resp = if tight { resp.on_hover_text(b.text.label) } else { resp };
                resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, b.enabled, b.text.label));
                out.decisions.push((i, resp));
            }
            if plan.helper_trailing && let Some(label) = helper {
                out.helper = Some(ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    small_button(ui, p, label)
                }).inner);
            }
        });
    }
    if !plan.helper_trailing && let Some(label) = helper {
        if !buttons.is_empty() {
            ui.add_space(row_gap);
        }
        out.helper = Some(small_button(ui, p, label));
    }
    out
}

/// An icon action (spec-shell §2): a 32 × 32 hit area, the glyph at 16 in secondary ink
/// (primary under the pointer), a hover plate, the focus ring; the tooltip names it.
pub(crate) fn icon_action(ui: &mut Ui, p: &Palette, code: char, tip: &str, enabled: bool) -> Response {
    let sense = if enabled { egui::Sense::click() } else { egui::Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(row::ICON_HIT), sense);
    let resp = scroll_control(ui, resp);
    let mut st = interaction(&resp);
    st.disabled = !enabled;
    let fill = if st.disabled { None } else if st.pressed { Some(p.pressed) } else if st.hovered { Some(p.hover) } else { None };
    if let Some(f) = fill {
        ui.painter().rect_filled(rect, radius::CONTROL, f);
    }
    let ink = if st.disabled { p.unavailable } else if st.hovered { p.text } else { p.text2 };
    glyph(ui.painter(), rect.center(), row::ICON, code, ink);
    if st.focused && !st.disabled {
        focus_ring(ui.painter(), rect, p.focus);
    }
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, tip));
    if enabled { resp.on_hover_text(tip) } else { resp.on_disabled_hover_text(tip) }
}

/// Leading glyph in a status line. The caller puts the text one `space::S` after the slot.
pub(crate) fn status_glyph(ui: &mut Ui, code: char, ink: Color32, line: f32) {
    let (slot, _) = ui.allocate_exact_size(vec2(row::SLOT, line), egui::Sense::hover());
    glyph(ui.painter(), slot.center(), row::ICON, code, ink);
}

/// A small quiet button (24 high, caption text in secondary ink, padding 8): `Copy` on a code
/// block, `Retry`, a card's helper action, a disclosure's verb. Hover plate, focus ring.
pub(crate) fn small_button(ui: &mut Ui, p: &Palette, label: &str) -> Response {
    let room = ui.max_rect().width();
    let g = crate::ux_side::elided(ui, label, &font(text::CAPTION), p.text2, (room - control::PAD_X_SMALL * 2.0).max(0.0));
    let w = (g.size().x + control::PAD_X_SMALL * 2.0).ceil().min(room);
    let (rect, resp) = ui.allocate_exact_size(vec2(w, control::HEIGHT_SMALL), egui::Sense::click());
    let resp = scroll_control(ui, resp);
    let st = interaction(&resp);
    let fill = if st.pressed { Some(p.pressed) } else if st.hovered { Some(p.hover) } else { None };
    if let Some(f) = fill {
        ui.painter().rect_filled(rect, radius::CONTROL, f);
    }
    let ink = if st.hovered { p.text } else { p.text2 };
    ui.painter().galley(pos2(rect.left() + control::PAD_X_SMALL, rect.center().y - g.size().y / 2.0), g, ink);
    if st.focused {
        focus_ring(ui.painter(), rect, p.focus);
    }
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A link inside a secondary line (a caption line, an open step's body): the primary ink at
/// the line's own weight, underlined under the pointer or with keyboard focus.
pub(crate) fn quiet_link(ui: &mut Ui, p: &Palette, label: &str, size: f32) -> Response {
    let resp = ui.add(egui::Label::new(egui::RichText::new(label).font(FontId::proportional(size)).color(p.text)).selectable(false).sense(egui::Sense::click()));
    let resp = scroll_control(ui, resp);
    if resp.hovered() || (resp.has_focus() && fully_visible(&resp)) {
        let r = resp.rect;
        ui.painter().hline(r.x_range(), r.bottom() - line::HAIRLINE, Stroke::new(line::HAIRLINE, p.text));
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

// ── Fields ───────────────────────────────────────────────────────────────────────────────────

/// A one-line field: its label above (caption), the field (faint, no border at rest, the ring
/// on focus; invalid: a failed edge and its message under it).
#[derive(Clone, Copy, Debug)]
pub(crate) struct FieldText<'a> {
    pub label: &'a str,
    pub value: &'a str,
    pub placeholder: &'a str,
    pub message: Option<&'a str>,
}

/// The field's own box inside a labelled field's `rect`.
pub(crate) fn field_box(rect: Rect) -> Rect {
    Rect::from_min_size(pos2(rect.left(), rect.top() + text::CAPTION.line + space::LABEL_GAP), vec2(rect.width(), control::HEIGHT))
}

pub(crate) fn paint_field(ui: &Ui, p: &Palette, rect: Rect, st: Interaction, f: &FieldText<'_>) -> Painted {
    let painter = ui.painter();
    put(painter, galley(ui, f.label, font(text::CAPTION), ink2(p, st)), rect.left(), rect.top(), text::CAPTION.line, ink2(p, st));
    let field = field_box(rect);
    let fill = if !st.disabled && st.hovered && !st.focused { p.hover } else { p.faint };
    painter.rect_filled(field, radius::CONTROL, fill);
    let (s, c) = if f.value.is_empty() { (f.placeholder, p.text2) } else { (f.value, ink(p, st)) };
    let x = field.left() + control::INPUT_PAD_X;
    let tr = put(painter, elided(ui, s, &font(text::UI), c, field.width() - control::INPUT_PAD_X * 2.0), x, field.center().y - text::UI.line / 2.0, text::UI.line, c);
    if !st.disabled {
        if st.focused {
            focus_ring(painter, field, if st.invalid { p.failed } else { p.focus });
        } else if st.invalid {
            painter.rect_stroke(field, radius::CONTROL, Stroke::new(line::HAIRLINE, p.failed), StrokeKind::Inside);
        }
    }
    if st.invalid
        && let Some(m) = f.message
    {
        let top = field.bottom() + space::XS;
        put(painter, galley(ui, m, font(text::CAPTION), p.failed), field.left(), top, text::CAPTION.line, p.failed);
    }
    Painted { visual: field, hit: field, text: Some(tr) }
}

// ── Tabs, toggles, checkboxes ────────────────────────────────────────────────────────────────

pub(crate) fn tab_size(ui: &Ui, title: &str, closable: bool) -> Vec2 {
    let mut w = row::PAD_X * 2.0 + width(ui, title, font(BOLD_UI));
    if closable {
        w += row::GAP + row::SLOT;
    }
    vec2(w, row::ONE)
}

/// The rest, hover, pressed and selected surfaces shared by the sheet and tab strips.
pub(crate) fn paint_tab_surface(painter: &Painter, p: &Palette, rect: Rect, st: Interaction) {
    let fill = if st.selected {
        Some(p.bg)
    } else if st.pressed {
        Some(p.pressed)
    } else if st.hovered {
        Some(p.hover)
    } else {
        None
    };
    if let Some(f) = fill {
        painter.rect_filled(rect, radius::CONTROL, f);
    }
}

/// A tab: a quiet title and a close slot; the selected one takes the content's surface and is
/// bold. No rule on any side.
pub(crate) fn paint_tab(ui: &Ui, p: &Palette, rect: Rect, st: Interaction, title: &str, closable: bool) -> Painted {
    let painter = ui.painter();
    paint_tab_surface(painter, p, rect, st);
    let (t, c) = if st.selected { (BOLD_UI, ink(p, st)) } else { (text::UI, ink2(p, st)) };
    let top = rect.center().y - text::UI.line / 2.0;
    let tr = put(painter, galley(ui, title, font(t), c), rect.left() + row::PAD_X, top, text::UI.line, c);
    if closable && (st.hovered || st.selected || st.focused) {
        let slot = Rect::from_min_size(pos2(rect.right() - row::PAD_X - row::SLOT, rect.center().y - row::SLOT / 2.0), Vec2::splat(row::SLOT));
        glyph(painter, slot.center(), row::ICON, icon::CLOSE, p.text2);
    }
    if st.focused {
        focus_ring(painter, rect, p.focus);
    }
    Painted::same(rect).with_text(tr)
}

/// A toggle's hit area: its track with `space::XS` around it.
pub(crate) fn toggle_hit(left: f32, center_y: f32) -> Rect {
    Rect::from_center_size(pos2(left + control::TOGGLE_W / 2.0 + space::XS, center_y), vec2(control::TOGGLE_W + space::XS * 2.0, control::TOGGLE_H + space::XS * 2.0))
}

/// A switch: on, the primary track with an `on_primary` knob; off, the pressed track with a
/// secondary knob; disabled, the same drawing at half opacity.
pub(crate) fn paint_toggle(painter: &Painter, p: &Palette, hit: Rect, st: Interaction, on: bool) -> Painted {
    let track = Rect::from_center_size(hit.center(), vec2(control::TOGGLE_W, control::TOGGLE_H));
    let mut faded;
    let painter = if st.disabled {
        faded = painter.clone();
        faded.multiply_opacity(control::DISABLED_OPACITY);
        &faded
    } else {
        painter
    };
    let live = !st.disabled;
    let (fill, knob) = if on {
        (if live && st.hovered { p.primary_hover } else { p.primary }, p.on_primary)
    } else {
        (if live && st.hovered { p.selected_hover } else { p.pressed }, p.text2)
    };
    painter.rect_filled(track, control::TOGGLE_H / 2.0, fill);
    let r = control::TOGGLE_H / 2.0 - space::HAIR;
    let x = if on { track.right() - control::TOGGLE_H / 2.0 } else { track.left() + control::TOGGLE_H / 2.0 };
    painter.circle_filled(pos2(x, track.center().y), r, knob);
    if st.focused && !st.disabled {
        focus_ring(painter, hit, p.focus);
    }
    Painted { visual: track, hit, text: None }
}

/// A checkbox: the box at the content edge (inset `space::XS` in its hit area), the label
/// after it; the hit area hugs both and is one UI line plus the focus ring's band high. Off is
/// a neutral plate (no outline: the border policy), on the primary fill with its check.
pub(crate) fn checkbox_hit(ui: &Ui, left: f32, center_y: f32, label: &str) -> Rect {
    let w = space::XS + control::CHECK + row::GAP + width(ui, label, font(text::UI)) + space::XS;
    Rect::from_min_size(pos2(left, center_y - CHECK_HIT / 2.0), vec2(w, CHECK_HIT))
}

const CHECK_HIT: f32 = text::UI.line + line::FOCUS * 2.0;

pub(crate) fn paint_checkbox(ui: &Ui, p: &Palette, hit: Rect, st: Interaction, checked: bool, label: &str) -> Painted {
    let painter = ui.painter();
    let b = Rect::from_min_size(pos2(hit.left() + space::XS, hit.center().y - control::CHECK / 2.0), Vec2::splat(control::CHECK));
    let off = if st.disabled {
        p.hover
    } else if st.pressed {
        p.selected
    } else if st.hovered {
        p.multi
    } else {
        p.pressed
    };
    if checked {
        painter.rect_filled(b, control::CHECK_RADIUS, if st.disabled { p.unavailable } else { p.primary });
        glyph(painter, b.center(), text::CAPTION.size, icon::CHECK, if st.disabled { p.bg } else { p.on_primary });
    } else {
        painter.rect_filled(b, control::CHECK_RADIUS, off);
    }
    let lr = put(painter, galley(ui, label, font(text::UI), ink(p, st)), b.right() + row::GAP, hit.center().y - text::UI.line / 2.0, text::UI.line, ink(p, st));
    if st.focused && !st.disabled {
        focus_ring(painter, hit, p.focus);
    }
    Painted { visual: b, hit, text: Some(lr) }
}

// ── The scrollbar ────────────────────────────────────────────────────────────────────────────

/// The gutter of a scroll area `area`: the last 12 across the axis.
pub(crate) fn gutter(area: Rect, axis: Axis) -> Rect {
    match axis {
        Axis::Vertical => Rect::from_min_max(pos2(area.right() - scroll::GUTTER, area.top()), area.max),
        Axis::Horizontal => Rect::from_min_max(pos2(area.left(), area.bottom() - scroll::GUTTER), area.max),
    }
}

/// The thumb, centred in the gutter: 4 at rest, 6 with the pointer in the gutter, 8 while
/// dragged; at least 28 long; no track, no arrows. `view` and `content` are lengths along the
/// axis; `offset` is 0 (start) to 1 (end).
#[allow(clippy::too_many_arguments, reason = "an area, its axis, its lengths and its state")]
pub(crate) fn paint_scrollbar(painter: &Painter, p: &Palette, area: Rect, axis: Axis, view: f32, content: f32, offset: f32, st: Interaction) -> Painted {
    let g = gutter(area, axis);
    if content <= view {
        return Painted::same(g);
    }
    let thick = if st.pressed {
        scroll::THUMB_DRAG
    } else if st.hovered {
        scroll::THUMB_HOVER
    } else {
        scroll::THUMB_REST
    };
    let along = match axis {
        Axis::Vertical => g.height(),
        Axis::Horizontal => g.width(),
    };
    let len = (along * view / content).max(scroll::THUMB_MIN).min(along);
    let start = offset.clamp(0.0, 1.0) * (along - len);
    let thumb = match axis {
        Axis::Vertical => Rect::from_min_size(pos2(g.center().x - thick / 2.0, g.top() + start), vec2(thick, len)),
        Axis::Horizontal => Rect::from_min_size(pos2(g.left() + start, g.center().y - thick / 2.0), vec2(len, thick)),
    };
    let c = if st.hovered || st.pressed { p.text2 } else { p.text2.gamma_multiply(scroll::REST_ALPHA) };
    painter.rect_filled(thumb, thick / 2.0, c);
    Painted { visual: thumb, hit: g, text: None }
}

/// The closest egui's own scroll bars come to the spec. Not applied yet: they differ in that
/// egui has two widths (rest, and hover = drag), sticks the bar to the outer edge instead of
/// centring it in the gutter, takes the thumb's radius and colour from the widget visuals, and
/// senses hover over the bar's width, not the whole gutter.
#[allow(dead_code, reason = "kept for the decision between this and painting our own")]
pub(crate) fn scroll_style() -> egui::style::ScrollStyle {
    egui::style::ScrollStyle {
        floating: true,
        bar_width: scroll::THUMB_DRAG,
        floating_width: scroll::THUMB_REST,
        floating_allocated_width: scroll::GUTTER,
        handle_min_length: scroll::THUMB_MIN,
        bar_inner_margin: (scroll::GUTTER - scroll::THUMB_DRAG) / 2.0,
        bar_outer_margin: (scroll::GUTTER - scroll::THUMB_DRAG) / 2.0,
        foreground_color: true,
        dormant_background_opacity: 0.0,
        active_background_opacity: 0.0,
        interact_background_opacity: 0.0,
        dormant_handle_opacity: scroll::REST_ALPHA,
        active_handle_opacity: scroll::REST_ALPHA,
        interact_handle_opacity: 1.0,
        ..egui::style::ScrollStyle::floating()
    }
}

// ── Disclosure ───────────────────────────────────────────────────────────────────────────────

/// A sidebar group header: the whole header is the toggle; the count follows the name
/// (G1 `api · 3` closed, `api` open; G2 a small quiet count button `3 +` / `3 −`); the target
/// at the trailing edge (`staging · offline` and `Retry` when it is not connected). A group
/// with no threads shows its name only and does not react.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Header<'a> {
    pub style: GroupStyle,
    pub name: &'a str,
    pub count: u32,
    pub target: &'a str,
    pub connection: Option<&'a str>,
    pub retry: Option<&'a str>,
}

/// What a header drew: the whole, its count button (G2) and its Retry.
#[derive(Clone, Copy, Debug)]
pub(crate) struct HeaderPainted {
    pub whole: Painted,
    pub count: Option<Rect>,
    pub retry: Option<Rect>,
}

pub(crate) fn group_header(ui: &Ui, p: &Palette, rect: Rect, st: Interaction, h: &Header<'_>) -> HeaderPainted {
    let painter = ui.painter();
    let toggles = h.count > 0;
    let st = if toggles { st } else { Interaction { hovered: false, pressed: false, focused: false, ..st } };
    row_back(painter, p, rect, Interaction { selected: false, ..st });
    let a = anatomy(rect, false, 0);
    let lh = text::UI.line;
    let cap = font(text::CAPTION);
    // The trailing slot: target (and connection), then Retry, a small quiet button whose text
    // ends at the slot's edge.
    let mut right = a.right;
    let mut retry_r = None;
    if let Some(r) = h.retry {
        let g = galley(ui, r, font(text::CAPTION), p.text);
        let b = Rect::from_min_size(pos2(right + control::PAD_X_SMALL - g.size().x - control::PAD_X_SMALL * 2.0, rect.center().y - control::HEIGHT_SMALL / 2.0), vec2(g.size().x + control::PAD_X_SMALL * 2.0, control::HEIGHT_SMALL));
        put(painter, g, b.left() + control::PAD_X_SMALL, a.line_top, lh, p.text);
        right = b.left() + control::PAD_X_SMALL - row::GAP;
        retry_r = Some(b);
    }
    let target = match h.connection {
        Some(c) => format!("{} · {c}", h.target),
        None => h.target.to_owned(),
    };
    let tr = put_right(painter, galley(ui, &target, cap.clone(), p.text2), right, a.line_top, lh, p.text2);
    let count_w = match h.style {
        GroupStyle::G1 => width(ui, &format!(" · {}", h.count), cap.clone()),
        GroupStyle::G2 => count_button_width(ui, h.count),
    };
    let name_room = tr.left() - row::GAP - a.text_x - if toggles { count_w + row::GAP } else { 0.0 };
    let nr = put(painter, elided(ui, h.name, &font(text::CAPTION), p.text2, name_room), a.text_x, a.line_top, lh, p.text2);
    let mut count_r = None;
    if toggles {
        match h.style {
            GroupStyle::G1 => {
                if !st.open {
                    put(painter, galley(ui, &format!(" · {}", h.count), cap, p.text2), nr.right(), a.line_top, lh, p.text2);
                }
            }
            GroupStyle::G2 => {
                let b = Rect::from_min_size(pos2(nr.right() + row::GAP, rect.center().y - control::HEIGHT_SMALL / 2.0), vec2(count_w, control::HEIGHT_SMALL));
                if st.hovered || st.focused {
                    painter.rect_filled(b, radius::CONTROL, if st.pressed { p.pressed } else { p.selected });
                }
                let cr = put(painter, galley(ui, &h.count.to_string(), cap, p.text2), b.left() + control::PAD_X_SMALL, b.top(), b.height(), p.text2);
                let c = pos2(cr.right() + space::XS + SIGN / 2.0, b.center().y);
                let s = Stroke::new(line::HAIRLINE, p.text2);
                painter.line_segment([c - vec2(SIGN / 2.0, 0.0), c + vec2(SIGN / 2.0, 0.0)], s);
                if !st.open {
                    painter.line_segment([c - vec2(0.0, SIGN / 2.0), c + vec2(0.0, SIGN / 2.0)], s);
                }
                count_r = Some(b);
            }
        }
    }
    row_front(painter, p, rect, st);
    HeaderPainted { whole: Painted::same(rect).with_text(nr), count: count_r, retry: retry_r }
}

/// The + and − of a G2 count button.
const SIGN: f32 = space::S;

fn count_button_width(ui: &Ui, count: u32) -> f32 {
    control::PAD_X_SMALL + width(ui, &count.to_string(), font(text::CAPTION)) + space::XS + SIGN + control::PAD_X_SMALL
}

/// A disclosure line: `Show 12 inactive agents`, `Show transcript preview`. The whole line is
/// the toggle; no glyph; no fill while open, only under the pointer.
pub(crate) fn disclosure_line(ui: &Ui, p: &Palette, rect: Rect, st: Interaction, label: &str) -> Painted {
    let painter = ui.painter();
    row_back(painter, p, rect, Interaction { selected: false, ..st });
    let a = anatomy(rect, false, 0);
    let tr = put(painter, elided(ui, label, &font(text::UI), ink2(p, st), a.right - a.text_x), a.text_x, a.line_top, text::UI.line, ink2(p, st));
    row_front(painter, p, rect, st);
    Painted::same(rect).with_text(tr)
}

/// The text edge of an activity line: 8 inside its rect.
pub(crate) fn activity_text_x(rect: Rect) -> f32 {
    rect.left() + space::S
}

fn activity_line_top(line: Rect) -> f32 {
    line.center().y - text::UI.line / 2.0
}

/// The worked line, `Worked for 3m 18s · 3 steps`: one string, one style, 8 inside its rect
/// (`row::ACTIVITY` high). The whole line is the toggle; open, no fill — only under the pointer.
pub(crate) fn worked_line(ui: &Ui, p: &Palette, rect: Rect, st: Interaction, label: &str) -> Painted {
    worked_line_in(ui, p, rect, st, label, ink2(p, st))
}

/// As [`worked_line`], in `color` (a failed turn's line keeps the failed colour).
pub(crate) fn worked_line_in(ui: &Ui, p: &Palette, rect: Rect, st: Interaction, label: &str, color: Color32) -> Painted {
    let painter = ui.painter();
    row_back(painter, p, rect, Interaction { selected: false, ..st });
    let x = activity_text_x(rect);
    let tr = put(painter, elided(ui, label, &font(text::UI), color, rect.right() - space::S - x), x, activity_line_top(rect), text::UI.line, color);
    if st.focused {
        focus_ring(painter, trim_hit_width(ui, rect), p.focus);
    }
    Painted::same(rect).with_text(tr)
}

/// One step under an open worked line. Its rect starts where its parent's does: the leading
/// slot (a semantic mark only — failure, mesh direction — or empty) starts at the parent's
/// text edge, so its text is 24 right of the parent's. What it holds (`14 lines`,
/// `reasoning`, `Details`) follows the text, 12 after it, in caption secondary; open, it reads
/// `Hide` and the body sits under the text with the 1 px guide beside it. No fill at rest,
/// open or not; the line's fill under the pointer. `rect` is the line's, plus the body's when
/// open.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Step<'a> {
    pub mark: Option<LeafMark>,
    pub text: &'a str,
    pub holds: &'a str,
    pub hide: &'a str,
    pub body: &'a [String],
    pub mono: bool,
}

/// Paints a laid-out text where its owner wants (the selectable-text context of a row).
pub(crate) type GalleyPaint<'a> = dyn FnMut(&Ui, Pos2, Arc<Galley>, Color32) + 'a;

/// What leads a step: only semantic marks (failure, a running spinner, a mesh direction).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StepMark {
    None,
    Failed,
    Running,
    Out,
    In,
    /// A script group (P752): the shell prompt.
    Prompt,
}

const HIDE_SIDE_PAD: f32 = space::XS;

fn activity_disclosure(painter: &Painter, p: &Palette, label: Arc<Galley>, x: f32, top: f32, height: f32, ink: Color32, hide: bool) {
    if hide {
        let chip = Rect::from_min_size(
            pos2(x, top + (height - label.size().y) / 2.0),
            vec2(label.size().x + 2.0 * HIDE_SIDE_PAD, label.size().y),
        ).expand2(vec2(0.0, 1.0));
        painter.rect_filled(chip, 3.0, p.selected);
    }
    let inset = if hide { HIDE_SIDE_PAD } else { 0.0 };
    put(painter, label, x + inset, top, height, ink);
}

/// One activity row's line (`row::ACTIVITY` high), for production: its fill under the pointer
/// (or `selected` for a highlighted line), the slot with its semantic mark, the text, then
/// inline diff counts (8 after it) and the label (12 after: what it holds, `Hide` while open,
/// a verb) — the text is cut first, the counts and the label never. The label turns primary
/// under the pointer. Returns the line and the text's box; the body, when open, starts at
/// [`step_text_x`].
#[allow(clippy::too_many_arguments, reason = "a step's parts: mark, text and its link, counts, label")]
pub(crate) fn step_line(
    ui: &Ui,
    p: &Palette,
    rect: Rect,
    st: Interaction,
    mark: StepMark,
    label_text: &str,
    names: &[hird_core::agentcall::InlineName],
    counts: Option<(String, String)>,
    failures: Option<&str>,
    label: Option<(&str, bool, bool)>,
    paint: &mut GalleyPaint<'_>,
) -> (Painted, Vec<(usize, Rect, Rect)>) {
    let painter = ui.painter();
    row_back(painter, p, rect, st);
    let slot = Rect::from_min_size(pos2(activity_text_x(rect), rect.center().y - row::SLOT / 2.0), Vec2::splat(row::SLOT));
    match mark {
        StepMark::None => {}
        StepMark::Failed => {
            glyph(painter, slot.center(), row::ICON, icon::FAILED, p.failed);
        }
        StepMark::Running => icons::spinner(painter, slot.center(), SPINNER, p.running),
        StepMark::Out => {
            glyph(painter, slot.center(), row::ICON, icon::MESH_OUT, p.text2);
        }
        StepMark::In => {
            glyph(painter, slot.center(), row::ICON, icon::MESH_IN, p.text2);
        }
        StepMark::Prompt => {
            glyph(painter, slot.center(), row::ICON, icon::TERMINAL, p.text2);
        }
    }
    let top = activity_line_top(rect);
    let lh = text::UI.line;
    let x = slot.right() + row::GAP;
    let cap = font(text::CAPTION);
    let count_g = counts.map(|(a, r)| (galley(ui, &a, cap.clone(), p.git_added), galley(ui, &r, cap.clone(), p.git_deleted)));
    // A script group's failures ("2 failed", P752), in the failed colour after the text.
    let failures_g = failures.map(|f| {
        let fmt = |c| egui::TextFormat { font_id: font(text::UI), color: c, ..Default::default() };
        let mut job = egui::text::LayoutJob::default();
        job.append("· ", 0.0, fmt(p.text2));
        job.append(f, 0.0, fmt(p.failed));
        ui.fonts_mut(|fonts| fonts.layout_job(job))
    });
    let label_c = if st.hovered && !st.disabled { p.text } else { p.text2 };
    // A hidden label (the generic `Details` at rest) keeps its width: nothing moves.
    let label_g = label.map(|(l, shown, hide)| (galley(ui, l, cap.clone(), label_c), shown, hide));
    let mut tail = 0.0;
    if let Some((a, r)) = &count_g {
        tail += space::S + a.size().x + space::XS + r.size().x;
    }
    if let Some(f) = &failures_g {
        tail += space::XS + f.size().x;
    }
    if let Some((l, _, hide)) = &label_g {
        tail += space::M + l.size().x + if *hide { 2.0 * HIDE_SIDE_PAD } else { 0.0 };
    }
    // Only the mark is in the failed colour; the text stays muted (owner, 2026-12-05).
    let ink = ink2(p, st);
    let room = (rect.right() - space::S - tail - x).max(row::SLOT);
    // One layout job keeps selection and copy intact. Leading space makes room for each
    // logo without inserting a character into the selected text.
    let g = if names.is_empty() {
        elided(ui, label_text, &font(text::UI), ink, room)
    } else {
        let fmt = |c| egui::TextFormat { font_id: font(text::UI), color: c, ..Default::default() };
        let mut job = egui::text::LayoutJob::default();
        let mut start = 0;
        for name in names {
            let range = &name.range;
            job.append(&label_text[start..range.start], 0.0, fmt(p.text2));
            job.append(&label_text[range.clone()], crate::agents_ui::INLINE_NAME_INSET, fmt(if st.disabled { p.unavailable } else { p.text }));
            start = range.end;
        }
        job.append(&label_text[start..], 0.0, fmt(p.text2));
        job.wrap = egui::text::TextWrapping { max_width: room, max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
        ui.fonts_mut(|f| f.layout_job(job))
    };
    let tr = Rect::from_min_size(pos2(x, top + (lh - g.size().y) / 2.0), g.size());
    let positions = g.rows.first().map_or_else(Vec::new, |row| {
        names.iter().enumerate().filter_map(|(i, name)| {
            let start = label_text[..name.range.start].chars().count();
            let span = &label_text[name.range.clone()];
            let first = row.glyphs.get(start)?;
            if Some(first.chr) != span.chars().next() {
                return None;
            }
            let last = row.glyphs.get(start + span.chars().count().saturating_sub(1)).or_else(|| row.glyphs.last())?;
            let left = tr.left() + row.pos.x + first.pos.x;
            let right = tr.left() + row.pos.x + last.pos.x + last.advance_width;
            let logo = Rect::from_center_size(pos2(left - space::XS - crate::agents_ui::INLINE_LOGO / 2.0, rect.center().y),
                Vec2::splat(crate::agents_ui::INLINE_LOGO));
            let text = Rect::from_min_max(pos2(left, top), pos2(right, top + lh));
            Some((i, logo, text))
        }).collect()
    });
    paint(ui, tr.min, g, ink);
    let mut cx = tr.right();
    if let Some((a, r)) = count_g {
        let ar = put(painter, a, cx + space::S, top, lh, p.git_added);
        let rr = put(painter, r, ar.right() + space::XS, top, lh, p.git_deleted);
        cx = rr.right();
    }
    if let Some(f) = failures_g {
        cx = put(painter, f, cx + space::XS, top, lh, p.failed).right();
    }
    if let Some((l, true, hide)) = label_g {
        activity_disclosure(painter, p, l, cx + space::M, top, lh, label_c, hide);
    }
    if st.focused && !st.disabled {
        focus_ring(painter, trim_hit_width(ui, rect), p.focus);
    }
    (Painted { visual: rect, hit: rect, text: Some(tr) }, positions)
}

/// Where an activity row's text starts: 8 inside, a 16 slot, 8.
pub(crate) fn step_text_x(rect: Rect) -> f32 {
    activity_text_x(rect) + row::SLOT + row::GAP
}

/// The guide beside an open step's body (D158): 12 left of the text.
pub(crate) fn step_guide_x(rect: Rect) -> f32 {
    step_text_x(rect) - space::M
}

pub(crate) fn activity_step(ui: &Ui, p: &Palette, rect: Rect, st: Interaction, s: &Step<'_>) -> Painted {
    let painter = ui.painter();
    let line_rect = Rect::from_min_size(rect.min, vec2(rect.width(), row::ACTIVITY));
    row_back(painter, p, line_rect, Interaction { selected: false, ..st });
    let slot = Rect::from_min_size(pos2(activity_text_x(rect), line_rect.center().y - row::SLOT / 2.0), Vec2::splat(row::SLOT));
    if let Some(m) = s.mark {
        let (g, c) = match m {
            LeafMark::Failed => (icon::FAILED, p.failed),
            LeafMark::Out => (icon::MESH_OUT, p.text2),
            LeafMark::In => (icon::MESH_IN, p.text2),
        };
        glyph(painter, slot.center(), row::ICON, g, c);
    }
    let lh = text::UI.line;
    let top = activity_line_top(line_rect);
    let text_x = slot.right() + row::GAP;
    // The generic `Details` only under the pointer or focus; its width stays reserved.
    let end = if st.open { s.hide } else { s.holds };
    let shown = !end.is_empty() && hird_core::activity::step_label_at(s.holds, st.open, st.hovered || st.focused).is_some();
    let eg = galley(ui, end, font(text::CAPTION), p.text2);
    let pad = if st.open { 2.0 * HIDE_SIDE_PAD } else { 0.0 };
    let tail = if end.is_empty() { 0.0 } else { eg.size().x + space::M + pad };
    let room = line_rect.right() - space::S - tail - text_x;
    let tr = put(painter, elided(ui, s.text, &font(text::UI), ink2(p, st), room), text_x, top, lh, ink2(p, st));
    if shown {
        activity_disclosure(painter, p, eg, tr.right() + space::M, top, lh, p.text2, st.open);
    }
    if st.open && !s.body.is_empty() {
        // An open step's body: 4 above it, 8 below it.
        let btop = line_rect.bottom() + space::XS;
        let bottom = btop + text::UI.line * s.body.len() as f32;
        let gx = step_guide_x(rect);
        painter.line_segment([pos2(gx, btop), pos2(gx, bottom)], Stroke::new(line::HAIRLINE, p.border));
        let f = if s.mono { mono() } else { font(text::UI) };
        for (i, l) in s.body.iter().enumerate() {
            // The body is primary text: prose 14/20, output mono 13/20.
            put(painter, galley(ui, l, f.clone(), p.text), text_x, btop + text::UI.line * i as f32, text::UI.line, p.text);
        }
    }
    if st.focused {
        focus_ring(painter, line_rect, p.focus);
    }
    Painted { visual: rect, hit: line_rect, text: Some(tr) }
}

// ── Selectors and the composer's control row ─────────────────────────────────────────────────

pub(crate) fn selector_size(ui: &Ui, label: &str, value: &str) -> Vec2 {
    let f = font(text::UI);
    vec2(space::S * 2.0 + width(ui, label, f.clone()) + if label.is_empty() { 0.0 } else { space::XS } + width(ui, value, f), control::HEIGHT)
}

/// A selector: label (secondary) and value (primary). S1: a plate only on hover, focus or
/// open; S2: a neutral plate always. No chevron.
pub(crate) fn paint_selector(ui: &Ui, p: &Palette, rect: Rect, style: SelectorStyle, st: Interaction, label: &str, value: &str) -> Painted {
    paint_selector_with_warning(ui, p, rect, style, st, label, value, false)
}

#[allow(clippy::too_many_arguments, reason = "the warning is bound to the selector's displayed value")]
pub(crate) fn paint_selector_with_warning(ui: &Ui, p: &Palette, rect: Rect, style: SelectorStyle, st: Interaction, label: &str, value: &str, warning: bool) -> Painted {
    let painter = ui.painter();
    paint_selector_plate(painter, p, rect, style, st);
    let lh = text::UI.line;
    let top = rect.center().y - lh / 2.0;
    let f = font(text::UI);
    let left = rect.left() + space::S;
    let right = rect.right() - space::S;
    let gap = if label.is_empty() { 0.0 } else { space::XS };
    let warning_room = if warning { row::ICON + space::XS } else { 0.0 };
    let minimum_value = width(ui, value, f.clone()).min(width(ui, "mmm", f.clone()));
    let label_room = (right - left - gap - warning_room - minimum_value).max(0.0);
    let lr = put(painter, elided(ui, label, &f, ink2(p, st), label_room), left, top, lh, ink2(p, st));
    let mut value_x = lr.right() + gap;
    if warning {
        glyph(painter, pos2(value_x + row::ICON / 2.0, rect.center().y), row::ICON, icon::WARNING, if st.disabled { p.unavailable } else { p.needs });
        value_x += row::ICON + space::XS;
    }
    let vr = put(painter, elided(ui, value, &f, ink(p, st), (right - value_x).max(0.0)), value_x, top, lh, ink(p, st));
    Painted::same(rect).with_text(lr.union(vr))
}

/// The state treatment of a selector, independent of how its value is aligned.
pub(crate) fn paint_selector_plate(painter: &Painter, p: &Palette, rect: Rect, style: SelectorStyle, st: Interaction) {
    let plate = if st.disabled {
        (style == SelectorStyle::S2).then_some(p.faint)
    } else if st.open || st.pressed {
        Some(p.selected)
    } else if st.hovered {
        Some(p.hover)
    } else if style == SelectorStyle::S2 || st.focused {
        Some(p.faint)
    } else {
        None
    };
    if let Some(f) = plate {
        painter.rect_filled(rect, radius::CONTROL, f);
    }
    if st.focused && !st.disabled {
        focus_ring(painter, rect, p.focus);
    }
}

/// The static context meter: a bar and the percentage. Returns its box.
pub(crate) fn paint_meter(ui: &Ui, p: &Palette, left: f32, center_y: f32, percent: u8) -> Painted {
    let painter = ui.painter();
    let bar = Rect::from_min_size(pos2(left, center_y - control::METER_H / 2.0), vec2(control::METER_W, control::METER_H));
    painter.rect_filled(bar, control::METER_H / 2.0, p.pressed);
    let filled = Rect::from_min_size(bar.min, vec2(control::METER_W * f32::from(percent.min(100)) / 100.0, control::METER_H));
    painter.rect_filled(filled, control::METER_H / 2.0, p.text2);
    let tr = put(painter, galley(ui, &format!("{percent}%"), font(text::CAPTION), p.text2), bar.right() + space::S, center_y - text::UI.line / 2.0, text::UI.line, p.text2);
    let whole = bar.union(tr);
    Painted { visual: whole, hit: whole, text: Some(tr) }
}

/// The control row as the sheet prints it: selectors, then (16) the meter, then (8) Fork.
/// Returns each part by id: the selectors', `meter`, `fork`.
pub(crate) fn control_row(ui: &Ui, p: &Palette, rect: Rect, r: &sheet::ControlRow) -> Vec<(String, Painted)> {
    let mut out = Vec::new();
    let mut x = rect.left();
    for s in &r.selectors {
        let size = selector_size(ui, &s.label, &s.value);
        let sr = Rect::from_min_size(pos2(x, rect.center().y - size.y / 2.0), size);
        out.push((s.id.clone(), paint_selector(ui, p, sr, r.style, s.state, &s.label, &s.value)));
        x = sr.right() + space::S;
    }
    x += space::L - space::S;
    let m = paint_meter(ui, p, x, rect.center().y, r.context);
    out.push(("meter".to_owned(), m));
    let fork = ButtonText { variant: ButtonVariant::Quiet, label: &r.fork, hint: None };
    let size = button_size(ui, &fork);
    let fr = Rect::from_min_size(pos2(m.visual.right() + space::S, rect.center().y - size.y / 2.0), size);
    out.push(("fork".to_owned(), paint_button(ui, p, fr, Interaction::default(), &fork)));
    out
}

pub(crate) fn shadow(p: &Palette, d: hird_core::design::Shadow) -> egui::epaint::Shadow {
    let alpha = if p.dark { d.dark } else { d.light };
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "small positive token values")]
    egui::epaint::Shadow { offset: [0, d.y as i8], blur: d.blur as u8, spread: 0, color: Color32::from_black_alpha((alpha * 255.0) as u8) }
}

/// Frame of an in-window dialog surface, with its popup fill and modal shadow.
pub(crate) fn dialog_frame(p: &Palette) -> egui::Frame {
    egui::Frame::NONE.fill(p.raised).corner_radius(radius::MODAL).shadow(shadow(p, depth::DIALOG))
}

/// A floating surface: the menu shadow, the popup fill, a hairline edge.
pub(crate) fn popup_surface(painter: &Painter, p: &Palette, rect: Rect) {
    painter.add(shadow(p, depth::MENU).as_shape(rect, egui::CornerRadius::from(radius::CARD)));
    painter.rect_filled(rect, radius::CARD, p.raised);
    painter.rect_stroke(rect, radius::CARD, Stroke::new(line::HAIRLINE, p.border), StrokeKind::Inside);
}

/// A flat menu grouped by headers. `state(i)` is the i-th item's state. Returns each item's
/// painted box, in order.
pub(crate) fn paint_menu(ui: &Ui, p: &Palette, rect: Rect, m: &sheet::Menu, state: impl Fn(usize) -> Interaction) -> Vec<Painted> {
    let painter = ui.painter();
    popup_surface(painter, p, rect);
    // Its rows are on the raised surface.
    let p = &p.on_raised();
    let inner = rect.shrink(menu::PAD);
    let mut y = inner.top();
    let mut out = Vec::new();
    let mut i = 0;
    for g in &m.groups {
        put(painter, galley(ui, &g.title, font(text::CAPTION), p.text2), inner.left() + row::PAD_X, y, menu::HEADER, p.text2);
        y += menu::HEADER;
        for item in &g.items {
            let r = Rect::from_min_size(pos2(inner.left(), y), vec2(inner.width(), row::ONE));
            out.push(menu_item(ui, p, r, state(i), item));
            y += row::ONE;
            i += 1;
        }
    }
    out
}

/// A menu row: a check in the leading slot when chosen, the label, a caption at the end.
pub(crate) fn menu_item(ui: &Ui, p: &Palette, rect: Rect, st: Interaction, item: &sheet::MenuItem) -> Painted {
    line_row(ui, p, rect, st, &LineRow { lead: Lead::Check(item.checked), label: &item.label, trailing: item.trailing.as_deref().map(|t| (t, None)), depth: 0 })
}

/// A project choice keeps the menu's usual check slot and adds a distinct artwork slot.
pub(crate) fn project_menu_item(ui:&Ui,p:&Palette,rect:Rect,st:Interaction,item:&sheet::MenuItem,art:&crate::project_icons::MenuIcon)->Painted {
    let painter=ui.painter();
    row_back(painter,p,rect,st);
    let a=anatomy(rect,true,0);
    paint_lead(painter,p,a.lead,Lead::Check(item.checked),st);
    let icon=Rect::from_center_size(pos2(a.text_x+8.,rect.center().y),Vec2::splat(16.));
    crate::project_icons::paint_menu_icon(ui,p,icon,art);
    let x=a.text_x+24.;
    let lr=put(painter,elided(ui,&item.label,&font(text::UI),ink(p,st),a.right-x),x,a.line_top,text::UI.line,ink(p,st));
    row_front(painter,p,rect,st);
    Painted::same(rect).with_text(lr)
}

// ── The sidebar's top ────────────────────────────────────────────────────────────────────────

/// The search field with Order and Group inside its end, and New beside it. Returns the
/// parts: `search`, `order`, `group`, `new`.
pub(crate) fn sidebar_top(ui: &Ui, p: &Palette, rect: Rect, t: &sheet::SidebarTop) -> Vec<(String, Painted)> {
    let painter = ui.painter();
    let new = ButtonText { variant: ButtonVariant::Quiet, label: &t.new, hint: None };
    let nsize = button_size(ui, &new);
    let nr = Rect::from_min_size(pos2(rect.right() - nsize.x, rect.top()), nsize);
    let field = Rect::from_min_max(rect.min, pos2(nr.left() - space::S, rect.top() + control::HEIGHT));
    painter.rect_filled(field, radius::CONTROL, p.faint);
    let lead = Rect::from_min_size(pos2(field.left() + control::INPUT_PAD_X, field.center().y - row::SLOT / 2.0), Vec2::splat(row::SLOT));
    glyph(painter, lead.center(), row::ICON, icon::SEARCH, p.text2);
    let hit = control::HEIGHT;
    let group = Rect::from_min_size(pos2(field.right() - hit, field.top()), Vec2::splat(hit));
    let order = Rect::from_min_size(pos2(group.left() - hit, field.top()), Vec2::splat(hit));
    glyph(painter, order.center(), row::ICON, icon::ORDER, p.text2);
    glyph(painter, group.center(), row::ICON, icon::GROUP, p.text2);
    let tr = put(painter, elided(ui, &t.placeholder, &font(text::UI), p.text2, order.left() - lead.right() - row::GAP * 2.0), lead.right() + row::GAP, field.center().y - text::UI.line / 2.0, text::UI.line, p.text2);
    let np = paint_button(ui, p, nr, Interaction::default(), &new);
    vec![
        ("search".to_owned(), Painted { visual: field, hit: field, text: Some(tr) }),
        ("order".to_owned(), Painted::same(order)),
        ("group".to_owned(), Painted::same(group)),
        ("new".to_owned(), np),
    ]
}
