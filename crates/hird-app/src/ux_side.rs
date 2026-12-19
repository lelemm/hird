//! The UX refresh's primitives for the sidebar, the strip, the title bar and the Related agents
//! panel, beyond [`crate::ux`]: icon actions, the sidebar's and the dock's production rows (the
//! component rows plus what a real thread carries: the lock, the fork glyph, the pull request
//! as a bare link), the G1 group header with its menu slot, flat interactive menus, and the
//! usage-and-hub cluster.
//!
//! Same rules as `ux`: every size, gap and radius from [`hird_core::design`], every colour a
//! [`Palette`] role, each painter takes its rect and an explicit [`Interaction`]. Forced states
//! for the screenshot scenes come in through [`forced`], keyed by anchor id, and are OR-ed into
//! what the response says — the same `Interaction` the state sheets force.

use std::sync::{Arc, Mutex};

use egui::{Color32, Galley, Painter, Pos2, Rect, Stroke, Ui, Vec2, pos2, vec2};
use hird_core::attention::{Mark, ThreadDisplay};
use hird_core::design::sheet::ButtonVariant;
use hird_core::row_view::{self, MetaItem, MetaKind, RowView};
use hird_core::design::{Interaction, control, icon, line, menu, radius, row, scroll, space, text, usage};

use crate::theme::Palette;
use crate::ux::{self, Painted, font};

// ── Forced states (screenshot scenes) ────────────────────────────────────────────────────────

static FORCED: Mutex<Vec<(String, Interaction)>> = Mutex::new(Vec::new());

/// Sets the states the next scene forces, by anchor id (screenshot mode only).
pub(crate) fn set_forced(states: Vec<(String, Interaction)>) {
    if let Ok(mut f) = FORCED.lock() {
        *f = states;
    }
}

static MENU_OWNER: Mutex<Option<String>> = Mutex::new(None);

/// Which surface opened the thread's row menu (`app.ui.menu` names the thread, and its row can
/// be on screen in the sidebar, the strip, the dock and the card at once): only that one shows
/// it. `None` clears it; the first surface to draw the open menu then takes it.
pub(crate) fn set_menu_owner(salt: Option<&str>) {
    if let Ok(mut o) = MENU_OWNER.lock() {
        *o = salt.map(str::to_owned);
    }
}

/// Whether `salt`'s row shows the open row menu (claiming it when nobody has).
pub(crate) fn owns_menu(salt: &str) -> bool {
    let Ok(mut o) = MENU_OWNER.lock() else { return true };
    match o.as_deref() {
        Some(s) => s == salt,
        None => {
            *o = Some(salt.to_owned());
            true
        }
    }
}

/// Whether `salt` holds the open row menu (without claiming it).
pub(crate) fn holds_menu(salt: &str) -> bool {
    MENU_OWNER.lock().map_or(true, |o| o.as_deref().is_none_or(|s| s == salt))
}

/// The state forced on `id` in this scene; the default (nothing) outside screenshot mode.
pub(crate) fn forced(id: &str) -> Interaction {
    if !crate::anchors::enabled() {
        return Interaction::default();
    }
    FORCED.lock().ok().and_then(|f| f.iter().find(|(k, _)| k == id).map(|(_, s)| *s)).unwrap_or_default()
}

/// Both states at once: each flag set in either.
pub(crate) fn or(a: Interaction, b: Interaction) -> Interaction {
    Interaction {
        hovered: a.hovered || b.hovered,
        pressed: a.pressed || b.pressed,
        selected: a.selected || b.selected,
        focused: a.focused || b.focused,
        disabled: a.disabled || b.disabled,
        multi: a.multi || b.multi,
        unread: a.unread || b.unread,
        open: a.open || b.open,
        invalid: a.invalid || b.invalid,
    }
}

/// The state of a control from its response, with the scene's forced state for `id`.
pub(crate) fn state(resp: &egui::Response, id: &str) -> Interaction {
    or(ux::interaction(resp), forced(id))
}

fn painted(visual: Rect, hit: Rect, text: Option<Rect>) -> Painted {
    Painted { visual, hit, text }
}

// ── Text ─────────────────────────────────────────────────────────────────────────────────────

pub(crate) fn galley(ui: &Ui, s: &str, f: egui::FontId, c: Color32) -> Arc<Galley> {
    ui.fonts_mut(|fo| fo.layout_no_wrap(s.to_owned(), f, c))
}

pub(crate) fn width(ui: &Ui, s: &str, f: egui::FontId) -> f32 {
    galley(ui, s, f, Color32::WHITE).size().x
}

pub(crate) fn elided(ui: &Ui, s: &str, f: &egui::FontId, c: Color32, w: f32) -> Arc<Galley> {
    crate::widgets::elided(ui, s, f, c, w)
}

/// Draws `g` from `x`, centred in the line box that starts at `top` and is `h` high.
pub(crate) fn put(painter: &Painter, g: Arc<Galley>, x: f32, top: f32, h: f32, c: Color32) -> Rect {
    let r = Rect::from_min_size(pos2(x, top + (h - g.size().y) / 2.0), g.size());
    painter.galley(r.min, g, c);
    r
}

pub(crate) fn put_right(painter: &Painter, g: Arc<Galley>, right: f32, top: f32, h: f32, c: Color32) -> Rect {
    let x = right - g.size().x;
    put(painter, g, x, top, h, c)
}

/// Symbols the bundled UI face (Ubuntu Sans) lacks, drawn from the icon table instead: an
/// OS fallback font would draw them differently on every platform.
fn symbol_glyph(c: char) -> Option<char> {
    icon::caption_symbol(c)
}

/// Splits `s` into runs of text and symbols ([`symbol_glyph`]).
fn runs(s: &str) -> Vec<Result<String, char>> {
    let mut out: Vec<Result<String, char>> = Vec::new();
    for ch in s.chars() {
        match symbol_glyph(ch) {
            Some(g) => out.push(Err(g)),
            None => match out.last_mut() {
                Some(Ok(t)) => t.push(ch),
                _ => out.push(Ok(ch.to_string())),
            },
        }
    }
    out
}

/// A symbol glyph's advance: its size, and 2 before what follows it directly (`↑3`).
fn symbol_advance(size: f32, next: Option<&Result<String, char>>) -> f32 {
    let tight = matches!(next, Some(Ok(t)) if !t.starts_with(' '));
    size + if tight { space::HAIR } else { 0.0 }
}

/// The width of `s` as [`put_symbols`] draws it.
pub(crate) fn symbols_width(ui: &Ui, s: &str, f: &egui::FontId) -> f32 {
    let r = runs(s);
    r.iter()
        .enumerate()
        .map(|(i, run)| match run {
            Ok(t) => width(ui, t, f.clone()),
            Err(_) => symbol_advance(f.size, r.get(i + 1)),
        })
        .sum()
}

/// Draws `s` from `x` in the line box at `top`, `h` high, with every symbol the UI face lacks
/// drawn from the icon table at the text's size. Returns the ink box.
#[allow(clippy::too_many_arguments, reason = "a text's place and style")]
pub(crate) fn put_symbols(ui: &Ui, s: &str, f: &egui::FontId, c: Color32, x: f32, top: f32, h: f32) -> Rect {
    let painter = ui.painter();
    let r = runs(s);
    let mut cx = x;
    let mut ink = Rect::from_min_size(pos2(x, top + (h - f.size) / 2.0), vec2(0.0, f.size));
    for (i, run) in r.iter().enumerate() {
        match run {
            Ok(t) => {
                let b = put(painter, galley(ui, t, f.clone(), c), cx, top, h, c);
                ink = ink.union(b);
                cx = b.right();
            }
            Err(g) => {
                let b = ux::glyph(painter, pos2(cx + f.size / 2.0, top + h / 2.0), f.size, *g, c);
                ink = ink.union(b);
                cx += symbol_advance(f.size, r.get(i + 1));
            }
        }
    }
    ink
}

const BOLD_CAPTION: hird_core::design::Type = hird_core::design::Type { bold: true, ..text::CAPTION };

fn ink(p: &Palette, st: Interaction) -> Color32 {
    if st.disabled { p.unavailable } else { p.text }
}

fn ink2(p: &Palette, st: Interaction) -> Color32 {
    if st.disabled { p.unavailable } else { p.text2 }
}

/// The meta lines' glyph size.
const META_GLYPH: f32 = text::CAPTION.size;

/// The spinner in a row's 16 slot: the row's mark size.
const SPINNER: f32 = hird_core::design::mark::ROW;

/// A thread's state mark in a 16 slot centred at `c`: a glyph of the icon table, or the
/// spinner (in its speed's colour).
pub(crate) fn thread_mark(painter: &Painter, p: &Palette, c: Pos2, d: &ThreadDisplay, dim: bool) {
    let col = |m: Mark| if dim { p.unavailable } else { p.mark(m) };
    match ux::mark_glyph(d.mark) {
        Some(g) => {
            ux::glyph(painter, c, row::ICON, g, col(d.mark));
        }
        None => crate::icons::thread_mark(painter, c, SPINNER, d, p),
    }
}

// ── Icon actions and small controls ──────────────────────────────────────────────────────────

/// An icon-only action: `row::ICON_HIT` square (or `rect`), the glyph at 16 in its centre,
/// a hover/pressed plate, the focus ring; disabled, the glyph in the unavailable colour.
pub(crate) fn icon_action(painter: &Painter, p: &Palette, rect: Rect, st: Interaction, code: char) -> Painted {
    if !st.disabled {
        let fill = if st.pressed || st.open {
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
    let c = if st.disabled {
        p.unavailable
    } else if st.hovered || st.pressed || st.open {
        p.text
    } else {
        p.text2
    };
    let g = ux::glyph(painter, rect.center(), row::ICON, code, c);
    if st.focused && !st.disabled {
        ux::focus_ring(painter, rect, p.focus);
    }
    // An icon action's anchor is its hit square (stable against rasterisation); the glyph's
    // ink is its text box.
    Painted { visual: rect, hit: rect, text: Some(g) }
}

/// An `ICON_HIT` square whose left edge is `x`, centred in the line box at `cy`.
pub(crate) fn icon_hit(x: f32, cy: f32) -> Rect {
    Rect::from_min_size(pos2(x, cy - row::ICON_HIT / 2.0), Vec2::splat(row::ICON_HIT))
}

/// The wordmark: `HIRD` in the section style.
pub(crate) fn wordmark(ui: &Ui, p: &Palette, x: f32, cy: f32) -> Rect {
    let g = galley(ui, "HIRD", font(text::SECTION), p.text);
    put(ui.painter(), g, x, cy - text::SECTION.line / 2.0, text::SECTION.line, p.text)
}

/// The needs-you count: the `!` mark and the number (caption bold, failed colour), in a
/// control as wide as an icon action plus the number.
pub(crate) fn needs_width(ui: &Ui, n: usize) -> f32 {
    (row::ICON_INSET + row::ICON + space::XS + width(ui, &n.to_string(), font(BOLD_CAPTION)) + row::ICON_INSET).ceil()
}

pub(crate) fn needs_count(ui: &Ui, p: &Palette, rect: Rect, st: Interaction, n: usize) -> Painted {
    let painter = ui.painter();
    if st.pressed {
        painter.rect_filled(rect, radius::CONTROL, p.pressed);
    } else if st.hovered {
        painter.rect_filled(rect, radius::CONTROL, p.hover);
    }
    let gx = rect.left() + row::ICON_INSET;
    let g = ux::glyph(painter, pos2(gx + row::ICON / 2.0, rect.center().y), row::ICON, icon::NEEDS_YOU, p.failed);
    let t = put(painter, galley(ui, &n.to_string(), font(BOLD_CAPTION), p.failed), gx + row::ICON + space::XS, rect.center().y - text::CAPTION.line / 2.0, text::CAPTION.line, p.failed);
    if st.focused {
        ux::focus_ring(painter, rect, p.focus);
    }
    // Its text: the `!` and the number, one ink box.
    Painted { visual: rect, hit: rect, text: Some(g.union(t)) }
}

/// A quiet button sized to its label, `right`-aligned or from `left`.
/// Button widths are rounded up to a whole unit (in every renderer).
pub(crate) fn quiet_size(ui: &Ui, label: &str) -> Vec2 {
    let s = ux::button_size(ui, &ux::ButtonText { variant: ButtonVariant::Quiet, label, hint: None });
    vec2(s.x.ceil(), s.y)
}

pub(crate) fn quiet(ui: &Ui, p: &Palette, rect: Rect, st: Interaction, label: &str) -> Painted {
    ux::paint_button(ui, p, rect, st, &ux::ButtonText { variant: ButtonVariant::Quiet, label, hint: None })
}

/// A small quiet button (caption text, 24 high): `Retry`.
pub(crate) fn small_size(ui: &Ui, label: &str) -> Vec2 {
    vec2((control::PAD_X_SMALL * 2.0 + width(ui, label, font(text::CAPTION))).ceil(), control::HEIGHT_SMALL)
}

pub(crate) fn small_size_with_icon(ui: &Ui, label: &str) -> Vec2 {
    small_size(ui, label) + vec2(text::CAPTION.size + space::XS, 0.0)
}

pub(crate) fn small_button(ui: &Ui, p: &Palette, rect: Rect, st: Interaction, label: &str) -> Painted {
    paint_small_button(ui, p, rect, st, label, None)
}

pub(crate) fn small_button_with_icon(ui: &Ui, p: &Palette, rect: Rect, st: Interaction, label: &str, icon: char) -> Painted {
    paint_small_button(ui, p, rect, st, label, Some(icon))
}

fn paint_small_button(ui: &Ui, p: &Palette, rect: Rect, st: Interaction, label: &str, icon: Option<char>) -> Painted {
    let painter = ui.painter();
    if st.pressed {
        painter.rect_filled(rect, radius::CONTROL, p.pressed);
    } else if st.hovered {
        painter.rect_filled(rect, radius::CONTROL, p.hover);
    }
    let mut left = rect.left() + control::PAD_X_SMALL;
    let glyph = icon.map(|icon| {
        let size = text::CAPTION.size;
        let glyph = ux::glyph(painter, pos2(left + size / 2.0, rect.center().y), size, icon, ink(p, st));
        left += size + space::XS;
        glyph
    });
    let t = put(painter, galley(ui, label, font(text::CAPTION), ink(p, st)), left, rect.top(), rect.height(), ink(p, st));
    if st.focused && !st.disabled {
        ux::focus_ring(painter, rect, p.focus);
    }
    painted(rect, rect, Some(glyph.map_or(t, |glyph| glyph.union(t))))
}

// ── Rows from the shared projection (hird_core::row_view) ────────────────────────────────────

fn git_color(p: &Palette, kind: &str) -> Color32 {
    match kind {
        "added" => p.git_added,
        "modified" => p.git_modified,
        "deleted" => p.git_deleted,
        _ => p.text2,
    }
}

/// A meta item's width as painted.
fn meta_width(ui: &Ui, it: &MetaItem) -> f32 {
    let f = font(text::CAPTION);
    match &it.kind {
        MetaKind::Provider { .. } => META_GLYPH,
        MetaKind::Location { name } => width(ui, name, f),
        MetaKind::Branch { name } => META_GLYPH + space::XS + width(ui, name, f),
        MetaKind::Git { parts } => parts.iter().map(|g| symbols_width(ui, &g.text, &f)).sum::<f32>() + space::XS * parts.len().saturating_sub(1) as f32,
        MetaKind::Workers { count } => META_GLYPH + space::XS + width(ui, &count.to_string(), f),
        MetaKind::Pr(pr) => width(ui, &pr.text, font(BOLD_CAPTION)),
        MetaKind::PrState { text: t } | MetaKind::Model { name: t } => width(ui, t, f),
        MetaKind::Target { name } => META_GLYPH + space::XS + width(ui, name, f),
        MetaKind::Schedule { name } => META_GLYPH + space::XS + width(ui, name, f),
    }
}

/// Paints one meta item from `x` in the caption line at `top`; `room` cuts the branch.
/// Returns its box; for a pull request, the link's own box (what takes the pointer).
#[allow(clippy::too_many_arguments, reason = "an item, its place and the row's state")]
fn meta_item(ui: &Ui, p: &Palette, x: f32, top: f32, it: &MetaItem, room: Option<f32>, st: Interaction) -> Rect {
    let painter = ui.painter();
    let f = font(text::CAPTION);
    let h = text::CAPTION.line;
    let mid = top + h / 2.0;
    let c2 = ink2(p, st);
    let start = Rect::from_min_size(pos2(x, top), vec2(0.0, h));
    match &it.kind {
        MetaKind::Provider { kind, name } => {
            let c = pos2(x + META_GLYPH / 2.0, mid);
            match kind {
                Some(kind) => ux::provider_glyph(painter, c, META_GLYPH, kind, st.disabled, p),
                None => crate::agents_ui::harness_mark(painter, c, META_GLYPH, None, name.as_deref(), st.disabled, p),
            }
            Rect::from_min_size(pos2(x, top), vec2(META_GLYPH, h))
        }
        MetaKind::Location { name } => put(painter, elided(ui, name, &f, c2, room.unwrap_or_else(|| width(ui, name, f.clone())).max(0.0)), x, top, h, c2),
        MetaKind::Branch { name } => {
            ux::glyph(painter, pos2(x + META_GLYPH / 2.0, mid), META_GLYPH, icon::BRANCH, c2);
            let tx = x + META_GLYPH + space::XS;
            let w = room.unwrap_or_else(|| width(ui, name, f.clone()));
            if w > META_GLYPH {
                start.union(put(painter, elided(ui, name, &f, c2, w), tx, top, h, c2))
            } else {
                Rect::from_min_size(pos2(x, top), vec2(META_GLYPH, h))
            }
        }
        MetaKind::Git { parts } => {
            let mut r = start;
            let mut cx = x;
            for (n, g) in parts.iter().enumerate() {
                if n > 0 {
                    cx += space::XS;
                }
                let c = if st.disabled { p.unavailable } else { git_color(p, g.kind) };
                let b = put_symbols(ui, &g.text, &f, c, cx, top, h);
                cx += symbols_width(ui, &g.text, &f);
                r = r.union(b);
            }
            r
        }
        MetaKind::Schedule { name } => {
            ux::glyph(painter, pos2(x + META_GLYPH / 2.0, mid), META_GLYPH, icon::CLOCK, c2);
            start.union(put(painter, galley(ui, name, f, c2), x + META_GLYPH + space::XS, top, h, c2))
        }
        MetaKind::Workers { count } => {
            ux::glyph(painter, pos2(x + META_GLYPH / 2.0, mid), META_GLYPH, icon::PEOPLE, c2);
            start.union(put(painter, galley(ui, &count.to_string(), f, c2), x + META_GLYPH + space::XS, top, h, c2))
        }
        MetaKind::Pr(pr) => {
            let c = if pr.enabled { ink(p, st) } else { p.unavailable };
            // Its box is the caption line's (16 high), not the ink: what the link's menus hang
            // under, 4 below (the rule for a menu opened from a text link).
            let ink = put(painter, galley(ui, &pr.text, font(BOLD_CAPTION), c), x, top, h, c);
            Rect::from_min_max(pos2(ink.left(), top), pos2(ink.right(), top + h))
        }
        MetaKind::PrState { text: t } | MetaKind::Model { name: t } => put(painter, galley(ui, t, f, c2), x, top, h, c2),
        // The machine the thread runs on: a monitor before its name.
        MetaKind::Target { name } => {
            ux::glyph(painter, pos2(x + META_GLYPH / 2.0, mid), META_GLYPH, icon::MONITOR, c2);
            start.union(put(painter, galley(ui, name, f, c2), x + META_GLYPH + space::XS, top, h, c2))
        }
    }
}

/// The narrowest a branch may be: its glyph, the gap, six characters and `…`.
fn branch_min(ui: &Ui, items: &[MetaItem]) -> f32 {
    items
        .iter()
        .find_map(|it| match &it.kind {
            MetaKind::Location { name } => {
                let short: String = name.chars().take(row_view::BRANCH_MIN_CHARS).collect();
                Some(width(ui, &format!("{short}…"), font(text::CAPTION)))
            }
            MetaKind::Branch { name } => {
                let short: String = name.chars().take(row_view::BRANCH_MIN_CHARS).collect();
                Some(META_GLYPH + space::XS + width(ui, &format!("{short}…"), font(text::CAPTION)))
            }
            _ => None,
        })
        .unwrap_or(0.0)
}

/// A meta line from `x0` to `right`, fitted by [`row_view::fit`]: items leave by their drop
/// priority, then the branch ellipsizes (never below six characters), then it leaves. A
/// pull request's state words sit 4 after its link. Returns the link's box, when shown.
#[allow(clippy::too_many_arguments, reason = "a line's place, its items and the row's state")]
fn meta_line(ui: &Ui, p: &Palette, x0: f32, right: f32, top: f32, items: &[MetaItem], st: Interaction) -> (Option<Rect>, Option<Rect>) {
    let f = row_view::fit(items, right - x0, space::S, |it| meta_width(ui, it), branch_min(ui, items));
    let mut x = x0;
    let mut pr = None;
    let mut pr_more = None;
    let mut count = None;
    for (it, keep) in items.iter().zip(&f.keep) {
        if !keep {
            continue;
        }
        if matches!(it.kind, MetaKind::PrState { .. }) && pr.is_some() {
            // Right after its link.
            x -= space::S - space::XS;
        }
        let (cut, w) = match &it.kind {
            MetaKind::Branch { name } | MetaKind::Location { name } => (Some(width(ui, name, font(text::CAPTION)) - f.branch_cut), meta_width(ui, it) - f.branch_cut),
            _ => (None, meta_width(ui, it)),
        };
        let r = meta_item(ui, p, x, top, it, cut, st);
        match &it.kind {
            MetaKind::Pr(badge) => {
                pr = Some(r);
                count = (badge.more > 0).then_some(badge.more);
            }
            MetaKind::PrState { .. } if let Some(count) = count => {
                let w = width(ui, &format!("+{count}"), font(text::CAPTION));
                pr_more = Some(Rect::from_min_max(pos2(r.right() - w, top), pos2(r.right(), top + text::CAPTION.line)));
            }
            _ => {}
        }
        x += w + space::S;
    }
    (pr, pr_more)
}

/// The `⋯` slot of a row's first line, which also takes the pointer: an icon action's hit
/// square centred on the glyph, inside the row.
fn more_hit(right: f32, line_top: f32, lh: f32, rect: Rect) -> Rect {
    let c = pos2(right - row::ICON / 2.0, line_top + lh / 2.0);
    Rect::from_center_size(c, Vec2::splat(row::ICON_HIT - space::S)).intersect(rect)
}

/// The trailing slot of a first line: `text` at rest, `⋯` in its place on hover or focus
/// (when `action`). Returns (slot, ⋯ hit).
#[allow(clippy::too_many_arguments, reason = "a line's place, its text and the row's state")]
fn trailing(ui: &Ui, p: &Palette, rect: Rect, right: f32, top: f32, h: f32, text: &str, action: bool, st: Interaction) -> (Rect, Rect) {
    let painter = ui.painter();
    let g = galley(ui, text, font(text::CAPTION), ink2(p, st));
    let w = if action { g.size().x.max(row::ICON) } else { g.size().x };
    let slot = Rect::from_min_size(pos2(right - w, top), vec2(w, h));
    if action && (st.hovered || st.focused || st.open) && !st.disabled {
        ux::glyph(painter, pos2(right - row::ICON / 2.0, top + h / 2.0), row::ICON, icon::MORE, if st.open { p.text } else { p.text2 });
    } else if !text.is_empty() {
        put_right(painter, g, right, top, h, ink2(p, st));
    }
    (slot, more_hit(right, top, h, rect))
}

/// What a production row drew: the row, its `⋯` hit, the pull-request link's box, its slot.
#[derive(Clone, Copy, Debug)]
pub(crate) struct RowPainted {
    pub row: Painted,
    pub more: Rect,
    pub pr: Option<Rect>,
    pub pr_more: Option<Rect>,
    pub lead: Rect,
}

/// The display a lead mark draws (the spinner needs its speed).
fn display_of(v: &RowView) -> ThreadDisplay {
    ThreadDisplay { mark: v.lead.mark, attention: None, read_only: v.locked, unseen: v.unread, fast: v.lead.fast, ultrafast: v.lead.ultrafast }
}

/// A row from the shared projection: the sidebar's (48 with a meta line, 32 without; its
/// worker count right-aligned at the end of the meta line) and the dock's (68: the state word
/// and age, what it is doing, the meta line). Line 1: the state mark in the slot · the lock ·
/// title (bold only while unread) · the fork glyph · the unread dot in its own slot · the
/// mesh arrow and the state word · the trailing text (`⋯` in its place on hover or focus).
pub(crate) fn view_row(ui: &Ui, p: &Palette, rect: Rect, st: Interaction, v: &RowView, depth: u32) -> RowPainted {
    view_row_with_action(ui, p, rect, st, v, depth, 0.0)
}

/// Leave room for an extra title-line action without moving the meta line or the row's fill.
pub(crate) fn view_row_with_action(ui: &Ui, p: &Palette, rect: Rect, st: Interaction, v: &RowView, depth: u32, reserve: f32) -> RowPainted {
    let painter = ui.painter();
    let st = Interaction { unread: v.unread || st.unread, ..st };
    ux::row_back(painter, p, rect, st);
    let a = ux::anatomy(rect, true, depth);
    thread_mark(painter, p, a.lead.center(), &display_of(v), st.disabled);
    let lh = text::ROW_TITLE.line;
    let right = a.right - reserve;
    let (slot, more) = trailing(ui, p, rect, right, a.line_top, lh, &v.trailing, v.menu, st);
    let mut end = if slot.width() > 0.0 { slot.left() - row::GAP } else { right };
    if let Some(s) = &v.state {
        let c = match s.tone {
            Some(m) if !st.disabled => p.mark(m),
            _ => ink2(p, st),
        };
        end = put_right(painter, galley(ui, &s.text, font(text::CAPTION), c), end, a.line_top, lh, c).left() - space::XS;
    }
    if let Some(f) = v.flow {
        let g = if f == "out" { icon::MESH_OUT } else { icon::MESH_IN };
        ux::glyph(painter, pos2(end - META_GLYPH / 2.0, a.line_top + lh / 2.0), META_GLYPH, g, ink(p, st));
        end -= META_GLYPH + space::XS;
    }
    if v.state.is_some() || v.flow.is_some() {
        end -= row::GAP - space::XS;
    }
    // The unread dot (U2): its own slot, reserved on every row, so titles end at one place.
    let dot = Rect::from_min_size(pos2(end - row::UNREAD_DOT, a.line_top + (lh - row::UNREAD_DOT) / 2.0), Vec2::splat(row::UNREAD_DOT));
    if st.unread && !st.disabled {
        painter.circle_filled(dot.center(), row::UNREAD_DOT / 2.0, p.unseen);
    }
    // The title never moves: the lock (read-only), the fork glyph and the bell ("Tell me when
    // it finishes", P629) follow it, 4 apart, and
    // the title is cut before them; they never leave.
    let x = a.text_x;
    let lock_w = if v.locked { space::XS + META_GLYPH } else { 0.0 };
    let fork_w = if v.forked { space::XS + META_GLYPH } else { 0.0 };
    let bell_w = if v.bell { space::XS + META_GLYPH } else { 0.0 };
    let c = if v.quiet { ink2(p, st) } else { ink(p, st) };
    let tf = font(if st.unread { text::ROW_TITLE } else { text::UI });
    let title_r = put(painter, elided(ui, &v.title, &tf, c, dot.left() - row::GAP - x - lock_w - fork_w - bell_w), x, a.line_top, lh, c);
    let mut gx = title_r.right();
    for (on, g) in [(v.locked, icon::LOCK), (v.forked, icon::FORK), (v.bell, icon::BELL)] {
        if on {
            ux::glyph(painter, pos2(gx + space::XS + META_GLYPH / 2.0, a.line_top + lh / 2.0), META_GLYPH, g, ink2(p, st));
            gx += space::XS + META_GLYPH;
        }
    }
    let mut top = a.line_top + lh;
    if let Some(d) = &v.doing {
        put(painter, elided(ui, d, &font(text::UI), ink2(p, st), a.right - a.text_x), a.text_x, top, text::UI.line, ink2(p, st));
        top += text::UI.line;
    }
    let mut right = a.right;
    if let Some(t) = &v.meta_trailing {
        let w = meta_width(ui, t);
        meta_item(ui, p, a.right - w, top, t, None, st);
        right -= w + row::GAP;
    }
    let (pr, pr_more) = meta_line(ui, p, a.text_x, right, top, &v.meta, st);
    ux::row_front(painter, p, rect, Interaction { unread: false, ..st });
    RowPainted { row: painted(rect, rect, Some(title_r)), more, pr, pr_more, lead: a.lead }
}

/// A two-line row with a plain caption line (an inbox dialog: title, then `deployer · devbox`).
pub(crate) fn caption_row(ui: &Ui, p: &Palette, rect: Rect, st: Interaction, mark: Mark, title: &str, caption: &str) -> Painted {
    let painter = ui.painter();
    ux::row_back(painter, p, rect, st);
    let a = ux::anatomy(rect, true, 0);
    if let Some(g) = ux::mark_glyph(mark) {
        ux::glyph(painter, a.lead.center(), row::ICON, g, p.mark(mark));
    }
    let lh = text::UI.line;
    let t = put(painter, elided(ui, title, &font(text::UI), ink(p, st), a.right - a.text_x), a.text_x, a.line_top, lh, ink(p, st));
    put(painter, elided(ui, caption, &font(text::CAPTION), ink2(p, st), a.right - a.text_x), a.text_x, a.line_top + lh, text::CAPTION.line, ink2(p, st));
    ux::row_front(painter, p, rect, st);
    painted(rect, rect, Some(t))
}

/// A caption row (32): a section label in the dock (`Workers 3`), caption secondary at the
/// content edge.
pub(crate) fn caption_label(ui: &Ui, p: &Palette, rect: Rect, label: &str) -> Painted {
    let a = ux::anatomy(rect, false, 0);
    let t = put(ui.painter(), elided(ui, label, &font(text::CAPTION), p.text2, a.right - a.text_x), a.text_x, rect.top(), rect.height(), p.text2);
    painted(rect, rect, Some(t))
}

// ── The group header (G1) ────────────────────────────────────────────────────────────────────

/// A sidebar group header (G1): the name (` · n` after it while folded), a temporary
/// project's dashed mark after it; trailing, the target (`staging · offline`), the older-daemon
/// warning before it, and `Retry`. `⋯` takes the target's place on hover or focus when the
/// header has a menu. The whole header toggles; an empty group has no toggle.
#[derive(Clone, Copy, Debug)]
pub(crate) struct GroupHead<'a> {
    pub name: &'a str,
    pub project_icon: bool,
    pub count: usize,
    pub toggles: bool,
    /// Open: its rows show (the count is then not written).
    pub expanded: bool,
    pub temporary: bool,
    pub target: &'a str,
    pub connection: Option<&'a str>,
    pub older: bool,
    pub retry: bool,
    pub menu: bool,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct HeadPainted {
    pub whole: Painted,
    pub retry: Option<Rect>,
    pub more: Option<Rect>,
}

fn group_target(h: &GroupHead<'_>) -> String {
    match h.connection {
        Some(word) if !h.target.is_empty() => format!("{} · {word}", h.target),
        Some(word) => word.to_owned(),
        None => h.target.to_owned(),
    }
}

fn group_retry_hit(ui: &Ui, rect: Rect, h: &GroupHead<'_>) -> Option<Rect> {
    let right = ux::anatomy(rect, false, 0).right;
    h.retry.then(|| {
        let size = small_size(ui, "Retry");
        Rect::from_min_size(pos2(right + control::PAD_X_SMALL - size.x, rect.center().y - size.y / 2.0), size)
    })
}

pub(crate) fn group_more_hit(ui: &Ui, rect: Rect, h: &GroupHead<'_>) -> Option<Rect> {
    h.menu.then(|| {
        let a = ux::anatomy(rect, false, 0);
        let right = group_retry_hit(ui, rect, h)
            .map_or(a.right, |hit| hit.left() + control::PAD_X_SMALL - row::GAP);
        let center = pos2(right - row::ICON / 2.0, a.line_top + text::UI.line / 2.0);
        Rect::from_center_size(center, Vec2::splat(row::ICON_HIT - space::S)).intersect(rect)
    })
}

pub(crate) fn group_head(ui: &Ui, p: &Palette, rect: Rect, st: Interaction, h: &GroupHead<'_>, more_hot: bool) -> HeadPainted {
    let painter = ui.painter();
    let live = h.toggles || h.menu;
    let st = if live { st } else { Interaction { hovered: false, pressed: false, focused: false, ..st } };
    ux::row_back(painter, p, rect, Interaction { selected: false, multi: false, ..st });
    let a = ux::anatomy(rect, false, 0);
    let lh = text::UI.line;
    let cap = font(text::CAPTION);
    let retry = group_retry_hit(ui, rect, h);
    let mut right = retry.map_or(a.right, |hit| hit.left() + control::PAD_X_SMALL - row::GAP);
    let count = (h.toggles && !h.expanded && h.count > 0).then(|| format!(" · {}", h.count));
    let count_w = count.as_ref().map_or(0.0, |c| width(ui, c, cap.clone()));
    let mark_w = if h.temporary { space::XS + META_GLYPH } else { 0.0 };
    let name_x = a.text_x + if h.project_icon { 24.0 } else { 0.0 };
    let more = (more_hot || st.hovered || st.focused || st.open)
        .then(|| group_more_hit(ui, rect, h)).flatten();
    if let Some(hit) = more {
        ux::glyph(painter, hit.center(), row::ICON, icon::MORE, if st.open { p.text } else { p.text2 });
        right -= row::ICON + row::GAP;
    } else {
        let target = group_target(h);
        if !target.is_empty() {
            // Leave room for the leading name even when a target name is very long.
            let warning = if h.older { META_GLYPH + row::GAP } else { 0.0 };
            let available = right - name_x - count_w - mark_w - warning - row::GAP;
            let target_budget = available - (available / 2.0).min(width(ui, h.name, cap.clone()));
            let label = elided(ui, &target, &cap, p.text2, target_budget);
            right = put_right(painter, label, right, a.line_top, lh, p.text2).left() - row::GAP;
        }
        if h.older {
            ux::glyph(painter, pos2(right - META_GLYPH / 2.0, a.line_top + lh / 2.0), META_GLYPH, icon::WARNING, p.needs);
            right -= META_GLYPH + row::GAP;
        }
    }
    let nr = put(painter, elided(ui, h.name, &cap, p.text2, right - name_x - count_w - mark_w), name_x, a.line_top, lh, p.text2);
    let mut x = nr.right();
    // The label's text box: the name and its count as drawn (the temporary mark is not text).
    let mut label = nr;
    if let Some(c) = count {
        let cr = put(painter, galley(ui, &c, cap, p.text2), x, a.line_top, lh, p.text2);
        label = label.union(cr);
        x = cr.right();
    }
    if h.temporary {
        crate::icons::dashed_circle(painter, pos2(x + space::XS + META_GLYPH / 2.0, a.line_top + lh / 2.0), META_GLYPH * hird_core::design::drawn::dashed_circle::RADIUS, Stroke::new(1.0, p.text2));
    }
    if let Some(b) = retry {
        small_button(ui, p, b, forced("retry"), "Retry");
    }
    if st.focused {
        ux::focus_ring(painter, rect, p.focus);
    }
    HeadPainted { whole: painted(rect, rect, Some(label)), retry, more }
}

/// The quiet 28-point disclosure used in transcript and document bodies.
pub(crate) fn disclosure(ui: &Ui, p: &Palette, rect: Rect, id: egui::Id, anchor: &str, label: &str, expanded: bool) -> egui::Response {
    let response = crate::ux::interact(ui, rect, id, egui::Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    #[cfg(feature = "desktop")]
    ui.ctx().accesskit_node_builder(id, |node| node.set_expanded(expanded));
    let mut st = ux::interaction(&response);
    st.focused &= last_input_was_key(ui.ctx());
    let st = or(st, forced(anchor));
    if st.hovered || st.pressed {
        ui.painter().rect_filled(rect, radius::CONTROL, if st.pressed { p.pressed } else { p.hover });
    }
    if st.focused {
        ux::focus_ring(ui.painter(), rect, p.focus);
    }
    let ink = if st.hovered { p.text } else { p.text2 };
    let g = elided(ui, label, &ux::font(text::UI), ink, rect.width() - row::PAD_X * 2.0);
    let text = put(ui.painter(), g, rect.left() + row::PAD_X, rect.top(), row::ACTIVITY, ink);
    record_visible(ui, anchor, ux::Painted { visual: rect, hit: rect, text: Some(text) });
    response
}

// ── Menus ────────────────────────────────────────────────────────────────────────────────────

/// One entry of a flat menu.
#[derive(Clone, Debug)]
pub(crate) enum Entry {
    /// A group's caption header.
    Header(String),
    /// A caption header with its own semantic section id.
    Section { id: String, label: String },
    /// Between two groups with no header: space, never a rule.
    Gap,
    Item(MenuRow),
    /// The menu's anchor scope (`sidebar.order`): `menu.surface.<scope>`,
    /// `menu.header.<scope>[.<section>]`. No row of its own.
    Scope(String),
    /// The menu's fixed width (a list whose labels are cut to it). No row of its own.
    Width(f32),
}

#[derive(Clone, Debug, Default)]
pub(crate) struct MenuRow {
    pub label: String,
    pub project_icon: Option<crate::project_icons::MenuIcon>,
    /// A caption at the end: a shortcut, a note.
    pub trailing: Option<String>,
    /// A caption right after the label, in secondary (a model's `default`).
    pub note: Option<String>,
    /// A caption-sized icon after the label and its note (a model's image input).
    pub glyph: Option<char>,
    /// Shortcut exposed to assistive technology, when the trailing caption is a binding.
    pub shortcut: Option<String>,
    /// Alternate name for type-ahead and assistive technology, not drawn.
    pub native_label: Option<String>,
    pub checked: bool,
    pub disabled: bool,
    pub danger: bool,
    /// Why it is disabled (tooltip).
    pub reason: Option<String>,
    /// A two-line row: a caption under the label (a machine, an address).
    pub detail: Option<String>,
    /// Use the two-line row height even when this entry has only a title.
    pub two_lines: bool,
    /// Drawn with the hover fill: the keyboard's place in the list.
    pub cursor: bool,
    /// It can be checked: the menu reserves the leading check slot.
    pub checkable: bool,
    /// Its stable action id: anchored as `menu.item.<anchor>`.
    pub anchor: Option<String>,
    /// A submenu (P607): the row (no mark at its end) opens these entries beside it, and chooses nothing
    /// itself. Only [`menu_body_path`] reports a choice inside it.
    pub submenu: Vec<Entry>,
    /// Its submenu is open when the menu opens (the model picker's current harness).
    pub open_submenu: bool,
}

impl MenuRow {
    pub(crate) fn new(label: impl Into<String>) -> Self {
        Self { label: label.into(), ..Self::default() }
    }

    pub(crate) fn trailing(mut self, t: impl Into<String>) -> Self {
        self.trailing = Some(t.into());
        self
    }

    pub(crate) fn checked(mut self, on: bool) -> Self {
        self.checked = on;
        self.checkable = true;
        self
    }

    pub(crate) fn id(mut self, anchor: impl Into<String>) -> Self {
        self.anchor = Some(anchor.into());
        self
    }
}

fn entry_h(e: &Entry) -> f32 {
    match e {
        Entry::Header(_) | Entry::Section { .. } => menu::HEADER,
        Entry::Gap => space::S,
        Entry::Scope(_) | Entry::Width(_) => 0.0,
        Entry::Item(r) if r.two_lines || r.detail.is_some() => row::TWO,
        Entry::Item(_) => row::ONE,
    }
}

/// The menu's size for these entries, at least `min_w` wide.
pub(crate) fn menu_size(ui: &Ui, entries: &[Entry], min_w: f32) -> Vec2 {
    let checks = reserves_check(entries);
    if let Some(w) = entries.iter().find_map(|e| match e {
        Entry::Width(w) => Some(*w),
        _ => None,
    }) {
        let h: f32 = entries.iter().map(entry_h).sum();
        return vec2(w, h + menu::PAD * 2.0);
    }
    let w = entries
        .iter()
        .map(|e| match e {
            Entry::Header(t) | Entry::Section { label: t, .. } => row::PAD_X * 2.0 + width(ui, t, font(text::CAPTION)),
            Entry::Gap | Entry::Scope(_) | Entry::Width(_) => 0.0,
            Entry::Item(r) => {
                let lead = if checks { menu::CHECK_LEAD } else { 0.0 };
                let t = trailing_of(r).map_or(0.0, |t| menu::TRAILING_GAP + symbols_width(ui, t, &font(text::CAPTION)));
                let d = r.detail.as_ref().map_or(0.0, |d| width(ui, d, font(text::CAPTION)));
                let after = after_label_width(ui, r);
                menu::ITEM_HORIZONTAL_PADDING + lead + (symbols_width(ui, &r.label, &font(text::UI)) + after).max(d) + t
            }
        })
        .fold(min_w, f32::max);
    let h: f32 = entries.iter().map(entry_h).sum();
    vec2(w + menu::PAD * 2.0, h + menu::PAD * 2.0)
}

/// A core menu descriptor ([`hird_core::sidebar_menus::MenuView`]) as entries: its scope,
/// headers, checkable rows with their action ids (and their detail as the tooltip), gaps.
pub(crate) fn entries_from(view: &hird_core::sidebar_menus::MenuView) -> Vec<Entry> {
    use hird_core::sidebar_menus::MenuEntry as E;
    let mut out = vec![Entry::Scope(view.scope.to_owned())];
    out.extend(view.entries.iter().map(|e| match e {
        E::Header { label } => Entry::Header(label.clone()),
        E::Gap => Entry::Gap,
        E::Item { id, label, checked, trailing, detail } => Entry::Item(MenuRow {
            trailing: trailing.clone(),
            reason: detail.clone(),
            ..MenuRow::new(label.clone()).checked(*checked).id(id.clone())
        }),
    }));
    out
}

/// The action id of the row `i` chose (from [`entries_from`]).
pub(crate) fn chosen_id(entries: &[Entry], i: usize) -> Option<&str> {
    match entries.get(i) {
        Some(Entry::Item(r)) => r.anchor.as_deref(),
        _ => None,
    }
}

/// The menu reserves the leading check slot only when some row can be checked.
fn reserves_check(entries: &[Entry]) -> bool {
    entries.iter().any(|e| matches!(e, Entry::Item(r) if r.checked || r.checkable))
}

fn scope_of(entries: &[Entry]) -> Option<&str> {
    entries.iter().find_map(|e| match e {
        Entry::Scope(s) => Some(s.as_str()),
        _ => None,
    })
}

/// A flat menu laid out in `ui` (an empty frame): the popup surface, its headers and rows,
/// with the keyboard ([`menu_rows`]). `trigger` is the control that opened it: Esc closes the
/// menu and gives it the focus back. Returns the index (into `entries`) of the row chosen.
pub(crate) fn menu_body(ui: &mut Ui, p: &Palette, id: egui::Id, entries: &[Entry], min_w: f32, trigger: egui::Id) -> Option<usize> {
    top_level(menu_body_path(ui, p, id, entries, min_w, trigger))
}

/// [`menu_body`] for a menu with submenus: the chosen row's path, `[row]` or `[row, child]`.
pub(crate) fn menu_body_path(ui: &mut Ui, p: &Palette, id: egui::Id, entries: &[Entry], min_w: f32, trigger: egui::Id) -> Option<Vec<usize>> {
    // Never taller than the window less 8 at each end: beyond that its rows scroll, with the
    // painted scrollbar.
    let max_h = ui.ctx().content_rect().height() - space::S * 2.0;
    paint_menu_body(ui, p, id, entries, menu_size(ui, entries, min_w), max_h, trigger)
}

/// The action id of the row a [`menu_body_path`] path chose, at any depth.
pub(crate) fn chosen_path_id<'a>(entries: &'a [Entry], path: &[usize]) -> Option<&'a str> {
    match path {
        [i] => chosen_id(entries, *i),
        [i, rest @ ..] => match entries.get(*i) {
            Some(Entry::Item(r)) => chosen_path_id(&r.submenu, rest),
            _ => None,
        },
        [] => None,
    }
}

fn top_level(path: Option<Vec<usize>>) -> Option<usize> {
    path.and_then(|path| match path[..] {
        [i] => Some(i),
        _ => None,
    })
}

fn paint_menu_body(ui: &mut Ui, p: &Palette, id: egui::Id, entries: &[Entry], size: Vec2, max_h: f32, trigger: egui::Id) -> Option<Vec<usize>> {
    if size.y > max_h {
        let (rect, _) = ui.allocate_exact_size(vec2(size.x, max_h), egui::Sense::hover());
        ux::popup_surface(ui.painter(), p, rect);
        if let Some(scope) = scope_of(entries) {
            record_visible(ui, format!("menu.surface.{scope}"), crate::anchors::Anchor { visual: rect, hit: None, text: None });
        }
        let inner = rect.shrink(menu::PAD);
        let out = ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
            let mut area = egui::ScrollArea::vertical()
                .id_salt(id.with("scroll"))
                .max_height(inner.height())
                .auto_shrink([false, false])
                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden);
            if let Some(offset) = take_scroll(ui.ctx(), "menu.scroll") {
                area = area.vertical_scroll_offset(offset);
            }
            area.show(ui, |ui| menu_list_path(ui, p, id, entries, inner.width() - scroll::GUTTER, trigger))
        });
        scrollbar(ui, p, inner, &out.inner, "menu.scroll");
        return out.inner.inner;
    }
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    ux::popup_surface(ui.painter(), p, rect);
    if let Some(scope) = scope_of(entries) {
        crate::anchors::record(ui.ctx(), format!("menu.surface.{scope}"), crate::anchors::Anchor { visual: rect, hit: None, text: None });
    }
    menu_rows(ui, p, id, entries, rect.shrink(menu::PAD), trigger)
}

/// A menu's rows in `inner` (no surface: inside a popover that has one).
pub(crate) fn menu_list(ui: &mut Ui, p: &Palette, id: egui::Id, entries: &[Entry], width: f32, trigger: egui::Id) -> Option<usize> {
    top_level(menu_list_path(ui, p, id, entries, width, trigger))
}

fn menu_list_path(ui: &mut Ui, p: &Palette, id: egui::Id, entries: &[Entry], width: f32, trigger: egui::Id) -> Option<Vec<usize>> {
    let h: f32 = entries.iter().map(entry_h).sum();
    let (rect, _) = ui.allocate_exact_size(vec2(width, h), egui::Sense::hover());
    menu_rows(ui, p, id, entries, rect, trigger)
}

/// Draw a searchable menu whose caller owns the query and consumes the navigation keys
/// before the text field. Menu entry indices include headers.
pub(crate) fn query_menu_rows(
    ui: &mut Ui, p: &Palette, id: egui::Id, entries: &[Entry], width: f32, keys: &mut MenuKeys, reveal: bool, checks: bool,
) -> Option<usize> {
    let (rect, _) = ui.allocate_exact_size(vec2(width, menu_rows_height(entries)), egui::Sense::hover());
    paint_menu_rows(ui, p, id, entries, rect, keys, MenuCursor::Query { reveal, checks })
}

pub(crate) fn menu_rows_height(entries: &[Entry]) -> f32 {
    entries.iter().map(entry_h).sum()
}

pub(crate) fn menu_choices(entries: &[Entry]) -> (Vec<bool>, Option<usize>) {
    let enabled = entries.iter().map(|e| matches!(e, Entry::Item(r) if !r.disabled)).collect();
    let checked = entries.iter().position(|e| matches!(e, Entry::Item(r) if r.checked && !r.disabled));
    (enabled, checked)
}

/// A menu's rows, with a cursor managed here unless a caller already marks its own rows.
/// Returns the chosen row's path: `[row]`, or `[row, child]` inside a submenu.
fn menu_rows(ui: &mut Ui, p: &Palette, id: egui::Id, entries: &[Entry], inner: Rect, trigger: egui::Id) -> Option<Vec<usize>> {
    // A dialog opened from this menu gives the focus back to its trigger.
    crate::ux_dialog::note_menu_choice(ui.ctx(), trigger);
    let external = entries.iter().any(|e| matches!(e, Entry::Item(r) if r.cursor));
    let nested = !external && entries.iter().any(|e| matches!(e, Entry::Item(r) if !r.submenu.is_empty()));
    let mut sub = if nested { Submenu::load(ui.ctx(), id) } else { Submenu::default() };
    // The click that opened the menu would count as one outside the submenu: it opens on the
    // first frame without a click.
    if nested && !sub.initial && !ui.input(|i| i.pointer.any_click())
        && let Some(i) = entries.iter().position(|e| matches!(e, Entry::Item(r) if r.open_submenu)).filter(|&i| opens_submenu(entries, i))
    {
        sub.open(i, false);
    }
    sub.initial |= nested && !ui.input(|i| i.pointer.any_click());
    // Keys for an open submenu are taken before the menu's own keyboard sees them.
    let child_nav = if nested { sub.keys_before(ui, id, entries) } else { None };
    let (enabled, checked) = menu_choices(entries);
    let mut keys = if external { MenuKeys::default() } else { menu_keys(ui, id, &enabled, checked, trigger) };
    if !external && entries.iter().any(|entry| matches!(entry, Entry::Item(row) if row.native_label.is_some())) {
        menu_type_ahead(ui, id, entries, &mut keys);
    }
    let mode = if external { MenuCursor::External } else { MenuCursor::Menu };
    let mut picked = paint_menu_rows(ui, p, id, entries, inner, &mut keys, mode).map(|i| vec![i]);
    if nested {
        let row = picked.as_ref().map(|path| path[0]);
        if let Some(i) = row.filter(|&i| opens_submenu(entries, i)) {
            // A submenu row opens its submenu; it chooses nothing.
            sub.open(i, keys.chosen == Some(i));
            picked = None;
        }
        sub.follow_cursor(ui, entries, &keys);
        if let Some(child) = sub.show(ui, p, id, entries, inner, child_nav) {
            picked = Some(child);
        }
        if picked.is_some() {
            // The parent's own click-to-close is held while a submenu is open.
            ui.close();
        }
        sub.store(ui.ctx(), id);
    }
    menu_cursor_store(ui, id, keys.cursor);
    if !external {
        ui.data_mut(|d| d.insert_temp(id.with("by-keys"), keys.by_keys));
    }
    picked
}

fn opens_submenu(entries: &[Entry], i: usize) -> bool {
    matches!(entries.get(i), Some(Entry::Item(r)) if !r.submenu.is_empty() && !r.disabled)
}

/// An entry's rect among the rows laid out from `inner.top()`.
fn entry_rect(inner: Rect, entries: &[Entry], i: usize) -> Rect {
    let top = inner.top() + entries[..i].iter().map(entry_h).sum::<f32>();
    Rect::from_min_size(pos2(inner.left(), top), vec2(inner.width(), entries.get(i).map_or(0.0, entry_h)))
}

/// The open submenu of a menu (P607): one level, beside its row. Pointer hover, Right, Enter or
/// a click on the row opens it; hovering another row or moving the menu's cursor closes it;
/// Left or Esc closes only it and gives the keyboard back to the menu.
#[derive(Clone, Copy, Debug, Default)]
struct Submenu {
    row: Option<usize>,
    /// The keyboard is in the submenu.
    keys: bool,
    /// Just opened from the keyboard: the cursor goes to its first row.
    fresh: bool,
    /// Where it was drawn last frame (for the pointer moving towards it).
    rect: Option<Rect>,
    pass: u64,
    /// The row marked `open_submenu` has had its chance to open since the menu opened.
    initial: bool,
}

impl Submenu {
    fn load(ctx: &egui::Context, id: egui::Id) -> Self {
        let stored: Self = ctx.data(|d| d.get_temp(id.with("submenu"))).unwrap_or_default();
        // A menu closed for a frame opens again with no submenu.
        if stored.pass + 1 < ctx.cumulative_pass_nr() { Self::default() } else { stored }
    }

    fn store(mut self, ctx: &egui::Context, id: egui::Id) {
        self.pass = ctx.cumulative_pass_nr();
        if self.row.is_none() {
            self.rect = None;
        }
        ctx.data_mut(|d| d.insert_temp(id.with("submenu"), self));
    }

    fn open(&mut self, row: usize, keys: bool) {
        if self.row != Some(row) || keys {
            *self = Self { row: Some(row), keys, fresh: keys, rect: None, pass: self.pass, initial: self.initial };
        }
    }

    fn close(&mut self) {
        self.row = None;
        self.keys = false;
        self.fresh = false;
    }

    /// Esc and Left close an open submenu; Right enters it, or opens the one under the cursor.
    /// While the keyboard is in it, its navigation keys are taken here.
    fn keys_before(&mut self, ui: &mut Ui, id: egui::Id, entries: &[Entry]) -> Option<MenuNav> {
        if ui.ctx().text_edit_focused() {
            return None;
        }
        let n = egui::Modifiers::NONE;
        if self.row.is_some() {
            let back = ui.input_mut(|i| i.consume_key(n, egui::Key::Escape) | i.consume_key(n, egui::Key::ArrowLeft));
            if back {
                self.close();
                // The menu's cursor stays on the row, shown as the keyboard's.
                ui.data_mut(|d| d.insert_temp(id.with("by-keys"), true));
                return None;
            }
            if self.keys {
                ui.input_mut(|i| i.consume_key(n, egui::Key::ArrowRight));
                return Some(ui.input_mut(|i| MenuNav::take(i, true)));
            }
            if ui.input_mut(|i| i.consume_key(n, egui::Key::ArrowRight)) {
                self.keys = true;
                self.fresh = true;
            }
            return None;
        }
        if let Some(row) = menu_cursor_index(ui.ctx(), id).filter(|&row| opens_submenu(entries, row))
            && ui.input_mut(|i| i.consume_key(n, egui::Key::ArrowRight))
        {
            self.open(row, true);
        }
        None
    }

    /// Hovering a submenu row opens it; hovering another row closes it unless the pointer is on
    /// its way into the submenu; the menu's keyboard cursor leaving the row closes it.
    fn follow_cursor(&mut self, ui: &Ui, entries: &[Entry], keys: &MenuKeys) {
        let Some(cursor) = keys.cursor else { return };
        let moved = ui.input(|i| i.pointer.delta() != Vec2::ZERO);
        if moved && !keys.by_keys {
            if opens_submenu(entries, cursor) {
                self.open(cursor, false);
            } else if self.row.is_some_and(|row| row != cursor)
                && !self.rect.is_some_and(|r| ui.input(|i| i.pointer.is_moving_towards_rect(&r)))
            {
                self.close();
            }
        } else if keys.by_keys && !self.keys && self.row.is_some_and(|row| row != cursor) {
            self.close();
        }
    }

    /// Draws the open submenu beside its row, flipping to the menu's left when the window has
    /// no room on its right. Returns `[row, child]` when one of its rows is chosen.
    fn show(&mut self, ui: &mut Ui, p: &Palette, id: egui::Id, entries: &[Entry], inner: Rect, nav: Option<MenuNav>) -> Option<Vec<usize>> {
        let row = self.row?;
        let Some(Entry::Item(item)) = entries.get(row) else {
            self.close();
            return None;
        };
        let children = &item.submenu;
        let ctx = ui.ctx().clone();
        let child_id = id.with(("submenu", row));
        let size = menu_size(ui, children, 0.0);
        let win = ctx.content_rect();
        let surface = inner.expand(menu::PAD);
        let anchor = entry_rect(inner, entries, row);
        let mut x = surface.right() + space::XS;
        if x + size.x > win.right() - space::S {
            x = surface.left() - space::XS - size.x;
        }
        let x = x.max(win.left() + space::S);
        let y = (anchor.top() - menu::PAD).min(win.bottom() - space::S - size.y).max(win.top() + space::S);
        let (enabled, _) = menu_choices(children);
        let stored = menu_cursor_index(&ctx, child_id);
        let first = enabled.iter().position(|e| *e);
        let cursor = if self.fresh { first } else { stored.filter(|&i| enabled.get(i) == Some(&true)) };
        let mut keys = MenuKeys { cursor, by_keys: self.keys, chosen: None, reveal: false };
        self.fresh = false;
        if let Some(nav) = nav {
            nav.apply(&mut keys, &enabled);
        }
        let parent = ui.layer_id();
        let shown = egui::Area::new(child_id)
            .kind(egui::UiKind::Menu)
            .order(egui::Order::Foreground)
            .fixed_pos(pos2(x, y))
            .constrain(false)
            .show(&ctx, |ui| {
                let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
                ux::popup_surface(ui.painter(), p, rect);
                if let Some(scope) = scope_of(children) {
                    crate::anchors::record(ui.ctx(), format!("menu.surface.{scope}"), crate::anchors::Anchor { visual: rect, hit: None, text: None });
                }
                paint_menu_rows(ui, p, child_id, children, rect.shrink(menu::PAD), &mut keys, MenuCursor::Menu)
            });
        ctx.move_to_top(shown.response.layer_id);
        let rect = shown.response.rect;
        self.rect = Some(rect);
        let hover = ctx.pointer_hover_pos();
        if hover.is_some_and(|pt| rect.contains(pt)) && ui.input(|i| i.pointer.delta() != Vec2::ZERO) {
            // The pointer in the submenu takes the keyboard there too.
            self.keys = true;
        }
        let pass = ctx.cumulative_pass_nr();
        ctx.data_mut(|d| d.insert_temp(child_id.with("cursor"), (keys.cursor, pass)));
        // The parent popup leaves click-to-close to this submenu while it is open.
        egui::containers::menu::MenuState::from_id(&ctx, parent.id, |state| state.open_item = Some(child_id));
        egui::containers::menu::MenuState::mark_shown(&ctx, child_id);
        let clicked_outside = ctx.input(|i| i.pointer.any_click())
            && hover.is_none_or(|pt| !rect.contains(pt) && !surface.contains(pt));
        if clicked_outside {
            ui.close();
        }
        #[cfg(feature = "desktop")]
        ctx.accesskit_node_builder(id.with(row), |node| node.set_expanded(true));
        shown.inner.map(|child| vec![row, child])
    }
}

fn menu_type_ahead(ui: &Ui, id: egui::Id, entries: &[Entry], keys: &mut MenuKeys) {
    let prefix = id.with("type-ahead");
    if keys.reveal {
        ui.data_mut(|data| data.remove::<(String, f64)>(prefix));
    }
    let (typed, now) = ui.input(|input| {
        let typed: String = input.events.iter().filter_map(|event| match event {
            egui::Event::Text(value) if !value.trim().is_empty() => Some(value.as_str()),
            _ => None,
        }).collect();
        (typed, input.time)
    });
    if typed.is_empty() {
        return;
    }
    let (mut query, _) = ui.data(|data| data.get_temp::<(String, f64)>(prefix))
        .filter(|(_, last)| now - last < f64::from(menu::TYPE_AHEAD_MS) / 1000.0).unwrap_or_default();
    query.push_str(&typed.to_lowercase());
    let find = |needle: &str| entries.iter().position(|entry| {
        matches!(entry, Entry::Item(row) if !row.disabled
            && (row.label.to_lowercase().starts_with(needle)
                || row.native_label.as_ref().is_some_and(|label| label.to_lowercase().starts_with(needle))))
    });
    let index = find(&query).or_else(|| {
        query = typed.to_lowercase();
        find(&query)
    });
    ui.data_mut(|data| data.insert_temp(prefix, (query, now)));
    if let Some(index) = index {
        keys.cursor = Some(index);
        keys.by_keys = true;
        keys.reveal = true;
    }
}

enum MenuCursor {
    Menu,
    External,
    Query { reveal: bool, checks: bool },
}

fn paint_menu_rows(
    ui: &mut Ui, p: &Palette, id: egui::Id, entries: &[Entry], inner: Rect, keys: &mut MenuKeys, mode: MenuCursor,
) -> Option<usize> {
    // Flat menus and the Commander both paint their rows on a raised surface.
    let p = &p.on_raised();
    let checks = match mode {
        MenuCursor::Query { checks, .. } => checks,
        _ => reserves_check(entries),
    };
    let scope = scope_of(entries);
    let headers = entries.iter().filter(|e| matches!(e, Entry::Header(_))).count();
    let query = matches!(mode, MenuCursor::Query { .. });
    let reveal = matches!(mode, MenuCursor::Query { reveal: true, .. })
        || (matches!(mode, MenuCursor::Menu) && keys.reveal);
    let external = matches!(mode, MenuCursor::External);
    let pointer_moved = ui.input(|i| i.pointer.delta() != Vec2::ZERO);
    if query && pointer_moved {
        let mut top = inner.top();
        for (i, entry) in entries.iter().enumerate() {
            let h = entry_h(entry);
            let rect = Rect::from_min_size(pos2(inner.left(), top), vec2(inner.width(), h));
            if matches!(entry, Entry::Item(m) if !m.disabled) && ui.rect_contains_pointer(rect) {
                keys.cursor = Some(i);
                keys.by_keys = false;
                break;
            }
            top += h;
        }
    }
    let mut picked = keys.chosen;
    let mut y = inner.top();
    for (i, e) in entries.iter().enumerate() {
        let h = entry_h(e);
        let r = Rect::from_min_size(pos2(inner.left(), y), vec2(inner.width(), h));
        y += h;
        match e {
            Entry::Gap | Entry::Scope(_) | Entry::Width(_) => {}
            Entry::Header(t) | Entry::Section { label: t, .. } => {
                let tr = put(ui.painter(), galley(ui, t, font(text::CAPTION), p.text2), r.left() + row::PAD_X, r.top(), r.height(), p.text2);
                if let Some(scope) = scope {
                    let anchor = match e {
                        Entry::Section { id, .. } => format!("menu.header.{scope}.{id}"),
                        _ if headers > 1 => format!("menu.header.{scope}.{}", t.to_lowercase().replace(' ', "-")),
                        _ => format!("menu.header.{scope}"),
                    };
                    let bounds = crate::anchors::Anchor { visual: r, hit: None, text: Some(tr) };
                    record_visible(ui, anchor, bounds);
                }
            }
            Entry::Item(m) => {
                if reveal && keys.cursor == Some(i) && !ui.clip_rect().contains_rect(r) {
                    ui.scroll_to_rect(r, None);
                }
                let sense = if m.disabled { egui::Sense::hover() } else { egui::Sense::click() };
                let anchor = m.anchor.as_ref().map(|a| format!("menu.item.{a}"));
                let resp = crate::ux::interact(ui, r, id.with(i), sense);
                let mut st = ux::interaction(&resp);
                if !query && st.hovered && !m.disabled && (pointer_moved || keys.cursor.is_none()) {
                    keys.cursor = Some(i);
                    keys.by_keys = false;
                }
                st.disabled = m.disabled;
                st.hovered = (!query && st.hovered) || m.cursor || (!external && keys.cursor == Some(i));
                // A scene's forced state on this row.
                if let Some(a) = &anchor {
                    st = or(st, forced(a));
                }
                st.focused = !external && keys.by_keys && keys.cursor == Some(i);
                if let Some(anchor) = &anchor {
                    st = or(st, forced(anchor));
                }
                if query || m.native_label.is_some() {
                    resp.widget_info(|| {
                        let mut info = if m.checkable {
                            egui::WidgetInfo::selected(egui::Role::ListBoxOption, !st.disabled, m.checked, &m.label)
                        } else {
                            egui::WidgetInfo::labeled(egui::Role::ListBoxOption, !st.disabled, &m.label)
                        };
                        info.hint_text.clone_from(&m.native_label);
                        info
                    });
                    #[cfg(feature = "desktop")]
                    ui.ctx().accesskit_node_builder(resp.id, |node| {
                        node.set_selected(keys.cursor == Some(i));
                        if let Some(detail) = m.detail.as_ref().or(m.native_label.as_ref()) {
                            node.set_description(detail.clone());
                        }
                        if let Some(shortcut) = &m.shortcut {
                            node.set_keyboard_shortcut(shortcut.clone());
                        }
                    });
                }
                let (painted, trailing) = menu_row(ui, p, r, st, m, checks);
                if let Some(anchor) = anchor {
                    let bounds = crate::anchors::Anchor { visual: r, hit: Some(r), text: painted.text };
                    if query {
                        if let Some(text) = trailing {
                            record_visible(ui, format!("{anchor}.shortcut"), crate::anchors::Anchor { visual: text, hit: None, text: Some(text) });
                        }
                    }
                    record_visible(ui, anchor, bounds);
                }
                if resp.clicked() && !st.disabled {
                    picked = Some(i);
                }
                if let Some(why) = &m.reason {
                    resp.on_hover_text(why);
                }
            }
        }
    }
    picked
}

/// A menu's keyboard cursor this frame and what the keys chose.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct MenuKeys {
    pub cursor: Option<usize>,
    pub chosen: Option<usize>,
    /// The keyboard put the cursor where it is: the menu was opened from the keyboard, or a
    /// navigation key was pressed since. Its row gets the focus ring as well as the fill.
    pub by_keys: bool,
    reveal: bool,
}

/// Navigation consumed by either a flat menu or the dispatcher of a searchable menu.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct MenuNav {
    down: bool,
    up: bool,
    home: bool,
    end: bool,
    choose: bool,
}

impl MenuNav {
    pub(crate) fn take(input: &mut egui::InputState, space_chooses: bool) -> Self {
        let n = egui::Modifiers::NONE;
        Self {
            down: input.consume_key(n, egui::Key::ArrowDown),
            up: input.consume_key(n, egui::Key::ArrowUp),
            home: input.consume_key(n, egui::Key::Home),
            end: input.consume_key(n, egui::Key::End),
            choose: input.consume_key(n, egui::Key::Enter) | (space_chooses && input.consume_key(n, egui::Key::Space)),
        }
    }

    /// Move over enabled rows and report whether to reveal the cursor.
    pub(crate) fn apply(self, keys: &mut MenuKeys, enabled: &[bool]) -> bool {
        let live: Vec<usize> = enabled.iter().enumerate().filter(|(_, e)| **e).map(|(i, _)| i).collect();
        keys.chosen = None;
        let Some(last) = live.len().checked_sub(1) else {
            keys.cursor = None;
            return false;
        };
        let at = keys.cursor.and_then(|c| live.iter().position(|&i| i == c));
        keys.cursor = Some(live[at.unwrap_or(0)]);
        if self.down {
            keys.cursor = Some(live[at.map_or(0, |a| (a + 1) % live.len())]);
        }
        if self.up {
            keys.cursor = Some(live[at.map_or(last, |a| if a == 0 { last } else { a - 1 })]);
        }
        if self.home {
            keys.cursor = Some(live[0]);
        }
        if self.end {
            keys.cursor = Some(live[last]);
        }
        if self.choose {
            keys.chosen = keys.cursor;
        }
        let moved = self.down || self.up || self.home || self.end;
        keys.by_keys |= moved;
        moved
    }
}

pub(crate) fn last_input_was_key(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<bool>(last_input_id())).unwrap_or(false)
}

/// Notes this pass's input for the menus: whether the last thing the user did was a key
/// (a menu opened now was opened from the keyboard) or the pointer. Once per pass.
pub(crate) fn note_input(ctx: &egui::Context) {
    let (keys, pointer) = ctx.input(|i| {
        (
            i.events.iter().any(|e| matches!(e, egui::Event::Key { pressed: true, .. })),
            i.events.iter().any(|e| matches!(e, egui::Event::PointerMoved(_) | egui::Event::PointerButton { .. } | egui::Event::MouseWheel { .. } | egui::Event::Touch { .. })),
        )
    });
    if keys || pointer {
        ctx.data_mut(|d| d.insert_temp(last_input_id(), keys));
    }
}

/// Records the input mode supplied by a native renderer or a screenshot fixture.
pub(crate) fn set_last_input_keys(ctx: &egui::Context, keys: bool) {
    ctx.data_mut(|d| d.insert_temp(last_input_id(), keys));
}

fn last_input_id() -> egui::Id {
    egui::Id::unique("ux-side-last-input-keys")
}

/// Whether a menu's cursor was put where it is by the keyboard.
#[cfg(test)]
pub(crate) fn menu_by_keys(ctx: &egui::Context, id: egui::Id) -> bool {
    ctx.data(|d| d.get_temp::<bool>(id.with("by-keys"))).unwrap_or(false)
}

/// The keyboard of a menu whose rows are `enabled` (index = row): it opens with the cursor on
/// `checked`; Up and Down move it over the enabled rows, wrapping; Home and End; Enter or
/// Space chooses the row under it; Esc closes the menu and gives `trigger` the focus. Keys are
/// left alone while a text field has the caret. Store the cursor back with
/// [`menu_cursor_store`] after the pointer has moved it. One implementation for every menu.
pub(crate) fn menu_keys(ui: &mut Ui, id: egui::Id, enabled: &[bool], checked: Option<usize>, trigger: egui::Id) -> MenuKeys {
    let key = id.with("cursor");
    let pass = ui.ctx().cumulative_pass_nr();
    let stored: Option<(Option<usize>, u64)> = ui.data(|d| d.get_temp(key));
    let (mut cur, last) = stored.unwrap_or((None, 0));
    let mut by_keys = ui.data(|d| d.get_temp::<bool>(id.with("by-keys"))).unwrap_or(false);
    let activation = ui.ctx().read_response(trigger).filter(|response| response.clicked());
    let opening = activation.is_some() || stored.is_none() || last + 1 < pass;
    let opened_by_activation = activation.is_some_and(|response| !response.clicked_by(egui::PointerButton::Primary));
    if opening {
        // Let go of the trigger so Enter presses only the row. Esc gives it back.
        cur = checked.or_else(|| enabled.iter().position(|e| *e));
        by_keys = last_input_was_key(ui.ctx());
        ui.memory_mut(|m| m.surrender_focus(trigger));
    }
    let mut keys = MenuKeys { cursor: cur, by_keys, chosen: None, reveal: opening };
    if !ui.ctx().text_edit_focused() {
        let esc = ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        if esc {
            ui.close();
            ui.memory_mut(|m| m.request_focus(trigger));
        } else if enabled.iter().any(|e| *e) {
            let mut nav = ui.input_mut(|i| MenuNav::take(i, true));
            // Activation opens the menu. Only a subsequent key press chooses its cursor row.
            if opened_by_activation {
                nav.choose = false;
            }
            keys.reveal |= nav.apply(&mut keys, enabled);
        }
    }
    menu_cursor_store(ui, id, keys.cursor);
    ui.data_mut(|d| d.insert_temp(id.with("by-keys"), keys.by_keys));
    keys
}

/// The active row of an open flat menu, including its non-interactive entries.
pub(crate) fn menu_cursor_index(ctx: &egui::Context, id: egui::Id) -> Option<usize> {
    ctx.data(|data| data.get_temp::<(Option<usize>, u64)>(id.with("cursor"))).and_then(|(index, _)| index)
}

/// Keeps a menu's cursor for the next frame.
pub(crate) fn menu_cursor_store(ui: &Ui, id: egui::Id, cur: Option<usize>) {
    let pass = ui.ctx().cumulative_pass_nr();
    ui.data_mut(|d| d.insert_temp(id.with("cursor"), (cur, pass)));
}

/// A single line with symbols in the bundled icon face and the same width limit as text.
pub(crate) fn menu_text(ui: &Ui, label: &str, font: egui::FontId, color: Color32, max_width: f32) -> Arc<Galley> {
    let label = if label.chars().any(char::is_control) { hird_core::message::one_line(label) } else { label.to_owned() };
    let mut job = egui::text::LayoutJob::default();
    job.wrap = egui::text::TextWrapping { max_width: max_width.max(0.0), max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
    let mut start = 0;
    for (at, ch) in label.char_indices() {
        let Some(glyph) = icon::menu_caption_symbol(ch) else { continue };
        if start < at {
            job.append(&label[start..at], 0.0, egui::TextFormat::simple(font.clone(), color));
        }
        let icon_font = ux::icon_font(font.size);
        let glyph = glyph.to_string();
        let bearing = galley(ui, &glyph, icon_font.clone(), color).mesh_bounds.left();
        job.append(&glyph, -bearing, egui::TextFormat::simple(icon_font, color));
        start = at + ch.len_utf8();
    }
    if start < label.len() {
        job.append(&label[start..], 0.0, egui::TextFormat::simple(font, color));
    }
    ui.fonts_mut(|fonts| fonts.layout_job(job))
}

fn menu_caption(ui: &Ui, label: &str, color: Color32) -> Arc<Galley> {
    menu_text(ui, label, font(text::CAPTION), color, f32::INFINITY)
}

/// The painted row and its trailing caption's bounds, when it has one.
fn menu_row(ui: &Ui, p: &Palette, rect: Rect, st: Interaction, m: &MenuRow, checks: bool) -> (Painted, Option<Rect>) {
    let painter = ui.painter();
    ux::row_back(painter, p, rect, st);
    let a = ux::anatomy(rect, checks, 0);
    let lh = text::UI.line;
    let top = if m.detail.is_some() { a.line_top } else { rect.center().y - lh / 2.0 };
    if m.checked {
        ux::glyph(painter, pos2(a.lead.center().x, top + lh / 2.0), row::ICON, icon::CHECK, ink(p, st));
    }
    // The trailing caption leaves first when the label, its note and glyph need the room.
    let after = after_label_width(ui, m);
    let label_w = symbols_width(ui, &m.label, &font(text::UI));
    let trailing = trailing_of(m)
        .filter(|label| m.note.is_none() && m.glyph.is_none() || a.text_x + label_w + after + row::GAP + symbols_width(ui, label, &font(text::CAPTION)) <= a.right)
        .map(|label| put_right(painter, menu_caption(ui, label, ink2(p, st)), a.right, top, lh, ink2(p, st)));
    let end = trailing.map_or(a.right, |bounds| bounds.left() - row::GAP) - after;
    let c = if st.disabled {
        p.unavailable
    } else if m.danger {
        p.failed
    } else {
        p.text
    };
    let name_x = if let Some(icon)=&m.project_icon {
        let r=Rect::from_min_size(pos2(a.text_x,top+(lh-16.)/2.),vec2(16.,16.));
        crate::project_icons::paint_menu_icon(ui,p,r,icon);
        a.text_x+24.
    } else { a.text_x };
    let title = menu_text(ui, &m.label, font(text::UI), c, end - name_x);
    let title_clip = rect.with_max_x(end.max(name_x));
    let t = put(&painter.with_clip_rect(painter.clip_rect().intersect(title_clip)), title, name_x, top, lh, c).intersect(title_clip);
    let mut x = t.right();
    let note_ink = if st.disabled { p.unavailable } else { ink2(p, st) };
    if let Some(note) = &m.note {
        let r = put(painter, menu_caption(ui, note, note_ink), x + space::S, top, lh, note_ink);
        x = r.right();
    }
    if let Some(code) = m.glyph {
        ux::glyph(painter, pos2(x + space::S + text::CAPTION.size / 2.0, top + lh / 2.0), text::CAPTION.size, code, note_ink);
    }
    if let Some(d) = &m.detail {
        put(painter, elided(ui, d, &font(text::CAPTION), ink2(p, st), a.right - name_x), name_x, top + lh, text::CAPTION.line, ink2(p, st));
    }
    if st.focused && !st.disabled {
        ux::focus_ring(painter, rect, p.focus);
    }
    (painted(rect, rect, Some(t)), trailing)
}

/// The width a row's note and glyph take after its label.
fn after_label_width(ui: &Ui, m: &MenuRow) -> f32 {
    let note = m.note.as_ref().map_or(0.0, |n| space::S + symbols_width(ui, n, &font(text::CAPTION)));
    let glyph = if m.glyph.is_some() { space::S + text::CAPTION.size } else { 0.0 };
    note + glyph
}

/// The caption at a row's end, when it has one. A row that opens a submenu gets no mark: HIRD
/// draws no chevrons (the row's hover or focus opens it).
fn trailing_of(m: &MenuRow) -> Option<&str> {
    m.trailing.as_deref()
}

/// A popup with no frame of its own: [`menu_body`] paints the surface and its shadow.
pub(crate) fn popup(popup: egui::Popup<'_>) -> egui::Popup<'_> {
    popup.frame(egui::Frame::NONE).gap(space::XS)
}

/// Where a floating surface `size` big goes for `anchor` in the window `win` (the placement
/// rule of every menu and popover, in every renderer): below the anchor, left-aligned, 4
/// away; above it (4 away) when it would cross the window's bottom; then kept 8 inside the
/// window on both axes. A zero-size anchor is a point (a right-click): the surface's corner is
/// on it, flipping above it the same way.
pub(crate) fn place(win: Rect, anchor: Rect, size: Vec2) -> Pos2 {
    place_on_edge(win, anchor, size, AnchorEdge::Left)
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum AnchorEdge {
    Left,
    Right,
}

/// The same policy with a choice of the aligned edge and the surface's allowed bounds.
pub(crate) fn place_on_edge(win: Rect, anchor: Rect, size: Vec2, edge: AnchorEdge) -> Pos2 {
    let [x, y] = hird_core::sidebar::anchored_surface(
        surface_rect(win), surface_rect(anchor), [size.x, size.y], matches!(edge, AnchorEdge::Right),
    );
    pos2(x, y)
}

pub(crate) fn surface_rect(rect: Rect) -> hird_core::sidebar::SurfaceRect {
    hird_core::sidebar::SurfaceRect { left: rect.left(), top: rect.top(), width: rect.width(), height: rect.height() }
}

/// A selector menu measured before opening, with its full width capped and kept below the caption.
pub(crate) fn selector_menu(
    ui: &Ui, p: &Palette, response: &egui::Response, entries: &[Entry], edge: AnchorEdge, open: &mut bool,
) -> Option<usize> {
    let mut bounds = ui.ctx().content_rect();
    bounds.min.y += hird_core::design::shell::TITLEBAR;
    let max_h = bounds.height() - space::S * 2.0;
    let mut size = menu_size(ui, entries, 0.0);
    if size.y > max_h {
        size.x += scroll::GUTTER;
    }
    let layout = menu::SETTINGS_SELECTOR;
    size.x = size.x.clamp(layout.min_outer_width, layout.max_outer_width.unwrap_or(f32::INFINITY));
    let pos = place_on_edge(bounds, response.rect, vec2(size.x, size.y.min(max_h)), edge);
    popup(egui::Popup::from_response(response))
        .at_position(pos).align(egui::RectAlign::BOTTOM_START).align_alternatives(&[]).gap(0.0)
        .kind(egui::PopupKind::Menu).open_bool(open)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| paint_menu_body(ui, p, response.id.with("options"), entries, size, max_h, response.id))
        .and_then(|output| top_level(output.inner))
}

/// `popup` placed for `anchor` by [`place`], from its size last frame.
pub(crate) fn placed<'a>(popup: egui::Popup<'a>, anchor: Rect) -> egui::Popup<'a> {
    placed_on_edge(popup, anchor, AnchorEdge::Left)
}

pub(crate) fn placed_on_edge<'a>(popup: egui::Popup<'a>, anchor: Rect, edge: AnchorEdge) -> egui::Popup<'a> {
    let size = popup.get_expected_size().unwrap_or_default();
    let win = popup.ctx().content_rect();
    popup.at_position(place_on_edge(win, anchor, size, edge)).align(egui::RectAlign::BOTTOM_START).align_alternatives(&[]).gap(0.0)
}

/// What the next menu opened by `app.ui.menu` is anchored to: the click point after a
/// right-click (a zero-size rect), its row after Shift+F10, its `⋯` after a click on it.
pub(crate) fn set_menu_anchor(ctx: &egui::Context, r: Rect) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::unique("ux-menu-anchor"), r));
}

/// The anchor [`set_menu_anchor`] kept, or `default` (the trigger) when none is set.
pub(crate) fn menu_anchor(ctx: &egui::Context, default: Rect) -> Rect {
    ctx.data(|d| d.get_temp::<Rect>(egui::Id::unique("ux-menu-anchor"))).unwrap_or(default)
}

/// The anchor of a menu opened by this response this frame: the click point for a
/// right-click, else the response's rect.
pub(crate) fn opened_at(resp: &egui::Response) -> Rect {
    match resp.interact_pointer_pos().filter(|_| resp.secondary_clicked()) {
        Some(pt) => Rect::from_min_size(pt, Vec2::ZERO),
        None => resp.rect,
    }
}

/// A popup surface's frame for free content (the usage popover, the floating card).
pub(crate) fn surface_frame(p: &Palette, pad: f32) -> egui::Frame {
    let d = hird_core::design::depth::MENU;
    let alpha = if p.dark { d.dark } else { d.light };
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "small positive token values")]
    let shadow = egui::epaint::Shadow { offset: [0, d.y as i8], blur: d.blur as u8, spread: 0, color: Color32::from_black_alpha((alpha * 255.0) as u8) };
    // egui adds the stroke to the margin: `pad` is from the surface's outer edge.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "small positive token values")]
    let m = (pad - line::HAIRLINE) as i8;
    egui::Frame::NONE
        .fill(p.raised)
        .stroke(Stroke::new(line::HAIRLINE, p.border))
        .corner_radius(radius::CARD)
        .shadow(shadow)
        .inner_margin(egui::Margin::same(m))
}

// ── Usage and hub ────────────────────────────────────────────────────────────────────────────

/// One provider account in the footer: its glyph and its tightest window.
#[derive(Clone, Debug)]
pub(crate) struct Usage<'a> {
    pub kind: &'a str,
    pub percent: u32,
    pub segments: [hird_core::limits::Segment; 5],
    /// `100% · 53m`: shown beside the bar only from `usage::TEXT_FROM` consumed.
    pub text: &'a str,
    pub stale: bool,
}

/// From this share consumed, a bar has its text beside it.
pub(crate) const USAGE_TEXT_FROM: u32 = usage::TEXT_FROM;

/// The usage bar: five segments in a 32 × 4 box, 2 apart.
const SEG_W: f32 = usage::SEGMENT;
const SEG_GAP: f32 = usage::SEGMENT_GAP;
const BAR_W: f32 = usage::BAR_W;
const BAR_H: f32 = usage::SEGMENT;

pub(crate) use hird_core::sidebar::HubFooter as Hub;

fn usage_tone(kind: &str, p: &Palette, stale: bool) -> Color32 {
    let c = crate::limits_ui::colour(kind, p);
    if stale { c.gamma_multiply(usage::STALE) } else { c }
}

/// The segments of one bar, from `left`, centred on `cy`.
pub(crate) fn usage_bar(painter: &Painter, p: &Palette, left: f32, cy: f32, u: &Usage<'_>) -> Rect {
    use hird_core::limits::Segment;
    let tone = usage_tone(u.kind, p, u.stale);
    for (i, s) in u.segments.iter().enumerate() {
        let r = Rect::from_min_size(pos2(left + i as f32 * (SEG_W + SEG_GAP), cy - BAR_H / 2.0), vec2(SEG_W, BAR_H));
        let fill = match s {
            Segment::Full => tone,
            Segment::Partial => tone.gamma_multiply(usage::PARTIAL),
            Segment::Empty => p.pressed,
        };
        painter.rect_filled(r, usage::SEGMENT_RADIUS, fill);
    }
    Rect::from_min_size(pos2(left, cy - BAR_H / 2.0), vec2(BAR_W, BAR_H))
}

fn usage_text<'a>(u: &Usage<'a>) -> Option<&'a str> {
    (u.percent >= USAGE_TEXT_FROM).then_some(u.text)
}

/// What the footer's cluster shows in its room, by priority, stopping before it overflows:
/// (1) the hub mark; (2) the tightest limit's glyph and bar; (3) that bar's text, from 80 %
/// consumed; (4) the other providers' glyph and bar; (5) the sync counts.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Plan {
    /// Per usage entry (in the panel's order): shown.
    pub shown: Vec<bool>,
    /// The entry whose text is beside its bar.
    pub text: Option<usize>,
    pub sync: bool,
    pub width: f32,
}

/// The plan for a cluster at most `room` wide.
pub(crate) fn plan(ui: &Ui, usage: &[Usage<'_>], hub: Hub, room: f32) -> Plan {
    // A button: its width in whole units.
    let mut p = plan_items(ui, usage, hub, room);
    p.width = p.width.ceil();
    p
}

fn plan_items(ui: &Ui, usage: &[Usage<'_>], hub: Hub, room: f32) -> Plan {
    use hird_core::limits::FooterPart;

    let cap = font(text::CAPTION);
    let unit = usage::GLYPH + usage::GLYPH_GAP + BAR_W + usage::ITEM_GAP;
    // Its content starts and ends `usage::PAD` inside the plate.
    let mut p = Plan { shown: vec![false; usage.len()], text: None, sync: false, width: usage::PAD * 2.0 + usage::GLYPH };
    let shares: Vec<_> = usage.iter().map(|account| account.percent).collect();
    for part in hird_core::limits::footer_parts(&shares) {
        let part_width = match part {
            FooterPart::Account(_) => unit,
            FooterPart::AccountText(i) => usage::TEXT_GAP + width(ui, usage[i].text, cap.clone()),
            FooterPart::SyncCounts => hub.compact_counts().map(|s| usage::GLYPH_GAP + symbols_width(ui, &s, &cap)).sum(),
        };
        if p.width + part_width > room {
            break;
        }
        p.width += part_width;
        match part {
            FooterPart::Account(i) => p.shown[i] = true,
            FooterPart::AccountText(i) => p.text = Some(i),
            FooterPart::SyncCounts => p.sync = true,
        }
    }
    p
}

/// The Usage and hub button, as [`plan`] says: per provider shown its glyph and one bar (one
/// with its text), then the hub mark and the sync counts. One control: a plate on hover and
/// press, the ring on focus, open while its popover shows.
pub(crate) fn usage_cluster(ui: &Ui, p: &Palette, rect: Rect, st: Interaction, usage: &[Usage<'_>], hub: Hub, plan: &Plan) -> Painted {
    let painter = ui.painter();
    if st.pressed || st.open {
        painter.rect_filled(rect, radius::CONTROL, p.pressed);
    } else if st.hovered {
        painter.rect_filled(rect, radius::CONTROL, p.hover);
    }
    let cy = rect.center().y;
    let cap = font(text::CAPTION);
    let lh = text::CAPTION.line;
    let mut x = rect.left() + usage::PAD;
    for (i, u) in usage.iter().enumerate() {
        if !plan.shown[i] {
            continue;
        }
        ux::provider_glyph(painter, pos2(x + usage::GLYPH / 2.0, cy), usage::GLYPH, u.kind, u.stale, p);
        x += usage::GLYPH + usage::GLYPH_GAP;
        usage_bar(painter, p, x, cy, u);
        x += BAR_W;
        if plan.text == Some(i)
            && let Some(t) = usage_text(u)
        {
            x = put(painter, galley(ui, t, cap.clone(), p.failed), x + usage::TEXT_GAP, cy - lh / 2.0, lh, p.failed).right();
        }
        x += usage::ITEM_GAP;
    }
    let hub_c = if hub.reachable { p.text2 } else { p.failed };
    ux::glyph(painter, pos2(x + usage::GLYPH / 2.0, cy), usage::GLYPH, if hub.reachable { icon::CONNECTED } else { icon::DISCONNECTED }, hub_c);
    x += usage::GLYPH;
    if plan.sync {
        for s in hub.compact_counts() {
            put_symbols(ui, &s, &cap, p.text2, x + usage::GLYPH_GAP, cy - lh / 2.0, lh);
            x += usage::GLYPH_GAP + symbols_width(ui, &s, &cap);
        }
    }
    if st.focused {
        ux::focus_ring(painter, rect, p.focus);
    }
    painted(rect, rect, None)
}

// ── The scrollbar of a scroll area ───────────────────────────────────────────────────────────

/// The painted scrollbar of the vertical scroll area shown in `area` (its own bars hidden):
/// the thumb in the area's rightmost 12, 4 at rest, 6 with the pointer in the gutter, 8 while
/// dragged; dragging it scrolls (the offset wanted is kept under `key` for the area's next
/// frame: [`take_scroll`]). Nothing while the content fits.
pub(crate) fn scrollbar<R>(ui: &mut Ui, p: &Palette, area: Rect, out: &egui::scroll_area::ScrollAreaOutput<R>, anchor: &str) {
    let view = out.inner_rect.height();
    let content = out.content_size.y;
    if content <= view + 0.5 {
        return;
    }
    let gutter = ux::gutter(area, ux::Axis::Vertical);
    let resp = ui.interact(gutter, out.id.with("thumb"), egui::Sense::CLICK | egui::Sense::DRAG);
    let max = content - view;
    if (resp.dragged() || resp.clicked())
        && let Some(pt) = resp.interact_pointer_pos()
    {
        let len = (gutter.height() * view / content).max(hird_core::design::scroll::THUMB_MIN).min(gutter.height());
        let frac = ((pt.y - gutter.top() - len / 2.0) / (gutter.height() - len).max(1.0)).clamp(0.0, 1.0);
        request_scroll(ui.ctx(), anchor, frac * max);
    }
    let mut st = state(&resp, anchor);
    st.hovered |= resp.contains_pointer();
    st.pressed = resp.dragged() || st.pressed;
    let offset = if max > 0.0 { out.state.clamped_offset().y / max } else { 0.0 };
    let painted = ux::paint_scrollbar(ui.painter(), p, area, ux::Axis::Vertical, view, content, offset, st);
    crate::anchors::record(ui.ctx(), anchor.to_owned(), painted);
}

/// Apply a scrollbar's requested offset when its area is next drawn.
pub(crate) fn request_scroll(ctx: &egui::Context, anchor: &str, offset: f32) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::unique(("ux-scroll-want", anchor)), offset));
    ctx.request_repaint();
}

/// The offset the scrollbar `anchor` was dragged to, once: the scroll area applies it with
/// `vertical_scroll_offset`.
pub(crate) fn take_scroll(ctx: &egui::Context, anchor: &str) -> Option<f32> {
    ctx.data_mut(|d| d.remove_temp::<f32>(egui::Id::unique(("ux-scroll-want", anchor))))
}

/// Records the part of `id`'s anchor inside `ui`'s clip rect: what a scroll area has scrolled
/// out of view is not on screen (no anchor), and a row cut by its edge records what is painted.
pub(crate) fn record_visible(ui: &Ui, id: impl Into<String>, a: impl Into<crate::anchors::Anchor>) {
    crate::anchors::record_visible(ui.ctx(), ui.clip_rect(), id, a);
}

/// A passive label's or panel's anchor: no `hit` (only interactive regions record one).
pub(crate) fn passive(p: Painted) -> crate::anchors::Anchor {
    crate::anchors::Anchor { visual: p.visual, hit: None, text: p.text }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovery_group_header_keeps_project_name_visible_with_long_target() {
        let ctx = egui::Context::default();
        let _app = crate::app::tests::demo_app(&ctx);
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let rect = Rect::from_min_size(pos2(20.0, 20.0), vec2(200.0, row::ONE));
            let h = GroupHead {
                name: "Portal",
                project_icon: true,
                count: 4,
                toggles: true,
                expanded: false,
                temporary: false,
                target: "a-very-long-machine-name-that-cannot-fit-in-the-sidebar",
                connection: None,
                older: false,
                retry: false,
                menu: true,
            };
            let painted = group_head(ui, &Palette::DARK, rect, Interaction::default(), &h, false);
            let label = painted.whole.text.unwrap();
            let expected = width(ui, "Portal · 4", font(text::CAPTION));
            assert!((label.width() - expected).abs() < 1.0, "{label:?}");
            assert!(label.right() < rect.right());
        });
        out.textures_delta.clear();
    }

    #[test]
    fn right_anchored_selector_aligns_its_right_edge_and_clears_the_title_bar() {
        let win = Rect::from_min_max(pos2(0.0, 40.0), pos2(960.0, 600.0));
        let trigger = Rect::from_min_size(pos2(816.0, 160.0), vec2(128.0, 32.0));
        assert_eq!(place_on_edge(win, trigger, vec2(160.0, 72.0), AnchorEdge::Right), pos2(784.0, 196.0));
        assert_eq!(place_on_edge(win, trigger, vec2(280.0, 544.0), AnchorEdge::Right), pos2(664.0, 48.0));
        let low = trigger.translate(vec2(0.0, 380.0));
        assert_eq!(place_on_edge(win, low, vec2(160.0, 72.0), AnchorEdge::Right), pos2(784.0, 464.0));
    }


    fn key(k: egui::Key) -> egui::Event {
        egui::Event::Key { key: k, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE }
    }

    /// One frame of a menu with these key presses; what it chose.
    fn frame(ctx: &egui::Context, entries: &[Entry], events: Vec<egui::Event>) -> Option<usize> {
        let mut picked = None;
        let mut out = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
            picked = menu_body(ui, &Palette::DARK, egui::Id::unique("test-menu"), entries, 200.0, egui::Id::unique("test-trigger"));
        });
        out.textures_delta.clear();
        picked
    }

    #[test]
    fn commander_menu_ellipsizes_titles_with_symbols_before_the_trailing_caption() {
        let ctx = egui::Context::default();
        let _app = crate::app::tests::demo_app(&ctx);
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let p = &Palette::DARK;
            let rect = Rect::from_min_size(pos2(20.0, 20.0), vec2(180.0, row::TWO));
            let title = "Alpha → Beta → Gamma → Delta → Epsilon → Zeta";
            for caption in ["default", "Ctrl+↓"] {
                let trailing = menu_caption(ui, caption, p.text2);
                let budget = rect.width() - row::PAD_X * 2.0 - row::SLOT - row::GAP * 2.0 - trailing.size().x;
                assert!(menu_text(ui, title, font(text::UI), p.text, budget).elided);
                let item = MenuRow::new(title).trailing(caption).checked(true);
                let (painted, hint) = menu_row(ui, p, rect, Interaction::default(), &item, true);
                let hint = hint.unwrap();
                assert!(painted.text.unwrap().right() <= hint.left() - row::GAP);
                assert_eq!(hint.right(), rect.right() - row::PAD_X);
            }
        });
        out.textures_delta.clear();
    }

    #[test]
    fn a_menu_sits_under_its_trigger_flips_above_and_stays_8_inside_the_window() {
        let win = Rect::from_min_size(Pos2::ZERO, vec2(1280.0, 800.0));
        let size = vec2(200.0, 300.0);
        // Below, left-aligned, 4 away.
        let trigger = Rect::from_min_size(pos2(100.0, 40.0), vec2(32.0, 32.0));
        assert_eq!(place(win, trigger, size), pos2(100.0, 76.0));
        // Near the bottom: above, 4 away.
        let low = Rect::from_min_size(pos2(100.0, 700.0), vec2(32.0, 32.0));
        assert_eq!(place(win, low, size), pos2(100.0, 396.0));
        // At the right edge: kept 8 inside.
        let right = Rect::from_min_size(pos2(1240.0, 4.0), vec2(32.0, 32.0));
        assert_eq!(place(win, right, size).x, 1280.0 - 8.0 - 200.0);
        // A right-click: its corner on the point; flipped above it near the bottom.
        assert_eq!(place(win, Rect::from_min_size(pos2(300.0, 200.0), Vec2::ZERO), size), pos2(300.0, 200.0));
        assert_eq!(place(win, Rect::from_min_size(pos2(300.0, 600.0), Vec2::ZERO), size), pos2(300.0, 300.0));
        // Taller than the window: 8 from its top.
        assert_eq!(place(win, trigger, vec2(200.0, 900.0)).y, 8.0);
    }

    #[test]
    fn a_menu_opens_on_its_checked_row_and_the_keys_move_wrap_and_choose() {
        let entries = vec![
            Entry::Header("Order".into()),
            Entry::Item(MenuRow::new("Last message")),
            Entry::Item(MenuRow::new("A → Z").checked(true)),
            Entry::Item(MenuRow { disabled: true, ..MenuRow::new("Unavailable") }),
            Entry::Gap,
            Entry::Item(MenuRow::new("Show only running")),
        ];
        let ctx = egui::Context::default();
        // Opened: the cursor is on the checked row, so Enter chooses it.
        assert_eq!(frame(&ctx, &entries, vec![key(egui::Key::Enter)]), Some(2));
        // Down skips the disabled row and the gap; Down again wraps to the first row.
        assert_eq!(frame(&ctx, &entries, vec![key(egui::Key::ArrowDown), key(egui::Key::Enter)]), Some(5));
        assert_eq!(frame(&ctx, &entries, vec![key(egui::Key::ArrowDown), key(egui::Key::Space)]), Some(1));
        // Up wraps to the last; Home and End.
        assert_eq!(frame(&ctx, &entries, vec![key(egui::Key::ArrowUp), key(egui::Key::Enter)]), Some(5));
        assert_eq!(frame(&ctx, &entries, vec![key(egui::Key::Home), key(egui::Key::Enter)]), Some(1));
        assert_eq!(frame(&ctx, &entries, vec![key(egui::Key::End), key(egui::Key::Enter)]), Some(5));
        // Nothing pressed: nothing chosen.
        assert_eq!(frame(&ctx, &entries, Vec::new()), None);
    }

    /// The cursor row always has the fill; the focus ring only while the keyboard put it
    /// there: a pointer-opened menu has none, a navigation key turns it on, moving the pointer
    /// over the rows turns it off again.
    #[test]
    fn activating_the_trigger_does_not_also_choose_a_menu_row() {
        for activation in [egui::Key::Enter, egui::Key::Space] {
            let ctx = egui::Context::default();
            let trigger = egui::Id::unique("menu-activation-trigger");
            let menu = egui::Id::unique("menu-activation-menu");
            let entries = vec![Entry::Item(MenuRow::new("First")), Entry::Item(MenuRow::new("Second"))];
            let mut open = false;
            let mut frame = |events, focus| {
                let mut picked = None;
                let mut out = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
                    let (rect, _) = ui.allocate_exact_size(vec2(200.0, row::ONE), egui::Sense::hover());
                    let opener = ui.interact(rect, trigger, egui::Sense::click());
                    if focus {
                        opener.request_focus();
                    }
                    open |= opener.clicked();
                    if open {
                        picked = menu_body(ui, &Palette::DARK, menu, &entries, 200.0, trigger);
                    }
                });
                out.textures_delta.clear();
                picked
            };
            assert_eq!(frame(vec![], true), None);
            assert_eq!(frame(vec![key(activation)], false), None);
            assert_eq!(frame(vec![key(egui::Key::ArrowDown)], false), None);
            let release = egui::Event::Key { key: activation, physical_key: None, pressed: false, repeat: false, modifiers: egui::Modifiers::NONE };
            assert_eq!(frame(vec![release], false), None);
            assert_eq!(frame(vec![key(activation)], false), Some(1));
        }
    }

    #[test]
    fn the_focus_ring_follows_the_keyboard_and_leaves_with_the_pointer() {
        let entries = vec![Entry::Header("Order".into()), Entry::Item(MenuRow::new("Last message")), Entry::Item(MenuRow::new("A → Z"))];
        let ctx = egui::Context::default();
        let id = egui::Id::unique("test-menu");
        frame(&ctx, &entries, vec![egui::Event::PointerMoved(pos2(600.0, 600.0))]);
        assert!(!menu_by_keys(&ctx, id), "opened by the pointer: no ring");
        frame(&ctx, &entries, vec![key(egui::Key::ArrowDown)]);
        assert!(menu_by_keys(&ctx, id), "a key: the ring");
        // The pointer over the first row (the header is 24, the surface's padding 4).
        let row = pos2(60.0, menu::PAD + menu::HEADER + row::ONE / 2.0);
        frame(&ctx, &entries, vec![egui::Event::PointerMoved(row)]);
        frame(&ctx, &entries, vec![egui::Event::PointerMoved(row + vec2(0.0, 2.0))]);
        assert!(!menu_by_keys(&ctx, id), "the pointer moved the cursor: no ring");
        frame(&ctx, &entries, vec![key(egui::Key::ArrowUp)]);
        assert!(menu_by_keys(&ctx, id), "a key again: the ring");
    }
}

/// The keyboard of a menu whose rows are painted by someone else, in one or several runs (a
/// grouped menu): [`MenuScope::begin`] applies this frame's keys to the rows the menu had last
/// frame, each painted row registers through [`MenuScope::row`] (which tells it whether the
/// cursor is on it and whether it was chosen), and [`MenuScope::finish`] keeps the rows for
/// the next frame. The same keys as [`menu_keys`]: it opens on the checked row.
#[derive(Debug)]
pub(crate) struct MenuScope {
    id: egui::Id,
    cursor: Option<usize>,
    chosen: Option<usize>,
    enabled: Vec<bool>,
    opening: bool,
    by_keys: bool,
    pointer_moved: bool,
}

impl MenuScope {
    pub(crate) fn begin(ui: &mut Ui, id: egui::Id, trigger: egui::Id) -> Self {
        // A dialog opened from this menu gives the focus back to its trigger.
        crate::ux_dialog::note_menu_choice(ui.ctx(), trigger);
        let pass = ui.ctx().cumulative_pass_nr();
        let stored: Option<(Option<usize>, u64)> = ui.data(|d| d.get_temp(id.with("cursor")));
        let opening = stored.is_none_or(|(_, last)| last + 1 < pass);
        let rows: Vec<bool> = if opening { Vec::new() } else { ui.data(|d| d.get_temp(id.with("rows"))).unwrap_or_default() };
        let keys = menu_keys(ui, id, &rows, None, trigger);
        let pointer_moved = ui.input(|i| i.pointer.delta() != Vec2::ZERO);
        Self { id, cursor: if opening { None } else { keys.cursor }, chosen: keys.chosen, enabled: Vec::new(), opening, by_keys: keys.by_keys, pointer_moved }
    }

    /// Whether the cursor row also gets the focus ring (the keyboard put it there).
    pub(crate) fn by_keys(&self) -> bool {
        self.by_keys
    }

    /// The next row: whether the cursor is on it, and whether the keys chose it.
    pub(crate) fn row(&mut self, enabled: bool, checked: bool, hovered: bool) -> (bool, bool) {
        let i = self.enabled.len();
        self.enabled.push(enabled);
        if self.opening && checked && enabled && self.cursor.is_none() {
            self.cursor = Some(i);
        }
        if hovered && enabled && (self.pointer_moved || self.cursor.is_none()) {
            if self.pointer_moved {
                self.by_keys = false;
            }
            self.cursor = Some(i);
        }
        (self.cursor == Some(i), self.chosen == Some(i))
    }

    pub(crate) fn finish(mut self, ui: &Ui) {
        // Opened with nothing checked: the cursor on the first row.
        if self.opening && self.cursor.is_none() {
            self.cursor = self.enabled.iter().position(|e| *e);
        }
        ui.data_mut(|d| {
            d.insert_temp(self.id.with("rows"), self.enabled);
            d.insert_temp(self.id.with("by-keys"), self.by_keys);
        });
        menu_cursor_store(ui, self.id, self.cursor);
    }
}
