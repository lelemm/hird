//! The egui terminal renderer (docs/13-terminal.md#drawing) and the Terminal tab, the panel
//! under the composer, and their input.
//!
//! The grid is **one mesh per frame**: the default background, per-row background runs, the
//! selection and search highlights, per-row glyph quads, then the cursor — all on egui's font
//! texture, so one draw call. Glyphs come from egui's own atlas: each distinct character is laid
//! out once (a one-character galley, so no ligatures), its quad cached, and cells copy it. Row
//! meshes are cached and rebuilt only for the rows [`hird_term::Frame::damaged`] lists; box
//! drawing and block characters are drawn as rectangles so they join exactly.
#![allow(clippy::cast_possible_truncation, clippy::type_complexity, clippy::needless_range_loop, clippy::chunks_exact_to_as_chunks, reason = "cell and vertex counts are small; cache keys are tuples; quads are read in fours")]
use crate::anchors::PopupSurface as _;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egui::{self, Color32, Pos2, Rect, Vec2, epaint::Vertex, pos2, vec2};
use hird_core::ThreadKey;
use hird_core::design::{control, pane, row, shell, space, text};
use hird_core::pane_view::{self, TerminalAction as MenuPick, Tool};
use hird_term::{CellSide, Color, CursorShape, Flags, Frame, Key, Mods, MouseAction, MouseButton, SelectKind, Shortcut, Theme};

use crate::app::HirdApp;
use crate::terminal::SessionState;
use crate::theme::{self, Palette, size};
use crate::{ux, ux_side, widgets};

/// Padding around the grid inside its area.
const PAD: Vec2 = vec2(8., 4.);
/// Cursor blink half-period.
const BLINK: f64 = 0.53;
/// Italic shear (x per unit of height above the baseline).
const SHEAR: f32 = 0.18;

fn focus_slot() -> egui::Id {
    egui::Id::unique("hird-terminal-focus")
}

/// Whether a terminal has keyboard focus (the dispatcher then leaves its keys alone).
pub(crate) fn focused(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<egui::Id>(focus_slot())).is_some_and(|id| ctx.memory(|m| m.has_focus(id)))
}

/// The widget id of a session's grid.
pub(crate) fn widget_id(session: u64) -> egui::Id {
    egui::Id::unique(("hird-terminal", session))
}

pub(crate) fn theme_of(p: &Palette) -> Theme {
    let base = if p.dark { Theme::DARK } else { Theme::LIGHT };
    let rgb = |c: Color32| hird_term::Rgb(c.r(), c.g(), c.b());
    Theme { bg: rgb(p.bg), fg: rgb(p.text), cursor: rgb(p.text), cursor_text: rgb(p.bg), ..base }
}

fn c32(c: hird_term::Rgb) -> Color32 {
    Color32::from_rgb(c.0, c.1, c.2)
}

/// Cell metrics at the current scale.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Metrics {
    /// Cell width and height (points); the height is a whole number of pixels.
    pub(crate) cw: f32,
    pub(crate) rh: f32,
    ppp: f32,
    /// The baseline, from the cell's top.
    base: f32,
    /// One physical pixel, in points.
    px: f32,
}

impl Metrics {
    fn snap(&self, v: f32) -> f32 {
        (v * self.ppp).round() / self.ppp
    }
    fn x(&self, col: usize) -> f32 {
        self.snap(col as f32 * self.cw)
    }
    fn line(&self) -> f32 {
        // Light lines: one pixel per point of scale, at least one pixel.
        self.snap((self.ppp.round().max(1.)) / self.ppp).max(self.px)
    }
}

pub(crate) fn font() -> egui::FontId {
    theme::mono(size::MONO)
}

/// One cached glyph: quads relative to the pen on the baseline.
#[derive(Clone, Debug)]
struct Glyph {
    quads: Vec<[(Pos2, Pos2); 4]>,
    advance: f32,
    color: bool,
}

#[derive(Default)]
struct Atlas {
    key: Option<(u32, [usize; 2], u64)>,
    // Keep the last galley alive so a rebuilt atlas cannot reuse its address.
    probe: Option<Arc<egui::Galley>>,
    metrics: Option<Metrics>,
    glyphs: HashMap<char, Option<Arc<Glyph>>>,
}

/// Cached meshes of one row: under the selection (backgrounds) and over it (glyphs, lines).
#[derive(Default, Clone)]
struct RowMesh {
    bg: egui::Mesh,
    fg: egui::Mesh,
}

#[derive(Default)]
struct Grid {
    key: Option<((u32, [usize; 2], u64), usize, usize, Theme)>,
    rows: Vec<RowMesh>,
    assembled: Option<(u64, Pos2, u64, Arc<egui::Mesh>)>,
}

/// The renderer's caches, kept in egui's memory.
#[derive(Default)]
pub(crate) struct Renderer {
    atlas: Atlas,
    grids: HashMap<u64, Grid>,
    /// Rows rebuilt and frames assembled (benchmarks and tests).
    pub(crate) rows_built: u64,
    pub(crate) assembled: u64,
}

type Shared = Arc<Mutex<Renderer>>;

pub(crate) fn renderer(ctx: &egui::Context) -> Shared {
    ctx.data_mut(|d| d.get_temp_mut_or_default::<Shared>(egui::Id::unique("hird-term-renderer")).clone())
}

impl Atlas {
    fn refresh(&mut self, ui: &egui::Ui) -> Metrics {
        let ppp = ui.ctx().pixels_per_point();
        let font = font();
        // egui clears its glyph atlas when it is 80 % full (and on option changes), at the same
        // size, together with its galley cache: a probe galley that is no longer the same one
        // means every cached quad points at stale texels.
        let (size, probe) = ui.fonts_mut(|f| {
            let g = f.layout_no_wrap("M".into(), font.clone(), Color32::WHITE);
            (f.font_image_size(), g)
        });
        let key = (ppp.to_bits(), size, Arc::as_ptr(&probe) as usize as u64);
        if self.key != Some(key) || self.metrics.is_none() {
            self.key = Some(key);
            self.probe = Some(probe);
            self.glyphs.clear();
            let (cw, row_h, galley) = ui.fonts_mut(|f| {
                let width = (' '..='~').map(|ch| f.glyph_width(&font, ch)).fold(0.0, f32::max);
                (width, f.row_height(&font), f.layout_no_wrap("M".into(), font.clone(), Color32::WHITE))
            });
            let rh = (row_h * ppp).ceil() / ppp;
            let baseline = galley.rows.first().and_then(|r| r.row.glyphs.first().map(|g| r.pos.y + g.pos.y)).unwrap_or(row_h * 0.8);
            let top = ((rh - galley.size().y) / 2. * ppp).round() / ppp;
            self.metrics = Some(Metrics { cw, rh, ppp, base: top + baseline, px: 1. / ppp });
        }
        self.metrics.expect("metrics set above")
    }

    fn glyph(&mut self, ui: &egui::Ui, c: char) -> Option<Arc<Glyph>> {
        if let Some(g) = self.glyphs.get(&c) {
            return g.clone();
        }
        let font = font();
        let (galley, tex) = ui.fonts_mut(|f| (f.layout_no_wrap(c.to_string(), font, Color32::WHITE), f.font_image_size()));
        let g = galley.rows.first().and_then(|placed| {
            let row = &placed.row;
            let first = row.glyphs.first()?;
            let baseline = placed.pos.y + first.pos.y;
            let v = &row.visuals;
            let verts = &v.mesh.vertices[v.glyph_vertex_range.clone()];
            let norm = vec2(1. / tex[0] as f32, 1. / tex[1] as f32);
            let quads = verts
                .chunks_exact(4)
                .map(|q| {
                    let f = |v: &Vertex| (pos2(v.pos.x + placed.pos.x, v.pos.y + placed.pos.y - baseline), pos2(v.uv.x * norm.x, v.uv.y * norm.y));
                    [f(&q[0]), f(&q[1]), f(&q[2]), f(&q[3])]
                })
                .collect::<Vec<_>>();
            Some(Arc::new(Glyph { quads, advance: row.glyphs.iter().map(|g| g.advance_width).sum(), color: first.is_color }))
        });
        self.glyphs.insert(c, g.clone());
        g
    }
}

// ---- mesh building ------------------------------------------------------------------------

fn rect(mesh: &mut egui::Mesh, r: Rect, color: Color32) {
    if r.width() > 0. && r.height() > 0. {
        mesh.add_colored_rect(r, color);
    }
}

/// A thick segment (diagonals, arcs).
fn segment(mesh: &mut egui::Mesh, a: Pos2, b: Pos2, w: f32, color: Color32) {
    let d = b - a;
    let len = d.length();
    if len <= 0. {
        return;
    }
    let n = vec2(-d.y, d.x) / len * (w / 2.);
    let i = mesh.vertices.len() as u32;
    for p in [a + n, b + n, b - n, a - n] {
        mesh.vertices.push(Vertex { pos: p, uv: egui::epaint::WHITE_UV, color });
    }
    mesh.indices.extend_from_slice(&[i, i + 1, i + 2, i, i + 2, i + 3]);
}

/// Pen at `pen` (baseline), glyph scaled to `fit` points wide if it is wider.
#[allow(clippy::too_many_arguments)]
fn glyph_quads(mesh: &mut egui::Mesh, g: &Glyph, pen: Pos2, fit: f32, color: Color32, italic: bool, bold: Option<f32>, m: &Metrics) {
    let sx = if g.advance > fit * 1.02 { fit / g.advance } else { 1. };
    let color = if g.color { Color32::WHITE } else { color };
    let passes: &[f32] = if bold.is_some() { &[0., 1.] } else { &[0.] };
    for &pass in passes {
        let dx = pass * bold.unwrap_or(0.);
        for q in &g.quads {
            let i = mesh.vertices.len() as u32;
            for (p, uv) in q {
                let mut x = pen.x + p.x * sx + dx;
                if italic {
                    x -= p.y * SHEAR;
                }
                let x = if italic { x } else { m.snap(x - dx) + dx };
                mesh.vertices.push(Vertex { pos: pos2(x, pen.y + p.y), uv: *uv, color });
            }
            // egui's glyph quads are left-top, right-top, left-bottom, right-bottom.
            mesh.indices.extend_from_slice(&[i, i + 1, i + 2, i + 2, i + 1, i + 3]);
        }
    }
}

/// Box drawing (U+2500–U+257F): weights left, right, up, down (0 none, 1 light, 2 heavy,
/// 3 double), or a special shape.
fn box_weights(c: char) -> Option<[u8; 4]> {
    const T: &str = "1100220000110022000000000000000000000000\
                     0101020101020202100110021002200201100120\
                     0210022010012001200120022002001110011120\
                     1022100221012201200212021202201110112011\
                     1022110222012202101121011102221201112021\
                     1112111211121112112121122121222111222112\
                     2122211222221222";
    let i = (c as u32).checked_sub(0x2500)? as usize;
    if i < 0x4C {
        let d = T.as_bytes().get(i * 4..i * 4 + 4)?;
        return Some([d[0] - b'0', d[1] - b'0', d[2] - b'0', d[3] - b'0']);
    }
    Some(match c {
        '═' => [3, 3, 0, 0],
        '║' => [0, 0, 3, 3],
        '╒' => [0, 3, 0, 1],
        '╓' => [0, 1, 0, 3],
        '╔' => [0, 3, 0, 3],
        '╕' => [3, 0, 0, 1],
        '╖' => [1, 0, 0, 3],
        '╗' => [3, 0, 0, 3],
        '╘' => [0, 3, 1, 0],
        '╙' => [0, 1, 3, 0],
        '╚' => [0, 3, 3, 0],
        '╛' => [3, 0, 1, 0],
        '╜' => [1, 0, 3, 0],
        '╝' => [3, 0, 3, 0],
        '╞' => [0, 3, 1, 1],
        '╟' => [0, 1, 3, 3],
        '╠' => [0, 3, 3, 3],
        '╡' => [3, 0, 1, 1],
        '╢' => [1, 0, 3, 3],
        '╣' => [3, 0, 3, 3],
        '╤' => [3, 3, 0, 1],
        '╥' => [1, 1, 0, 3],
        '╦' => [3, 3, 0, 3],
        '╧' => [3, 3, 1, 0],
        '╨' => [1, 1, 3, 0],
        '╩' => [3, 3, 3, 0],
        '╪' => [3, 3, 1, 1],
        '╫' => [1, 1, 3, 3],
        '╬' => [3, 3, 3, 3],
        '╴' => [1, 0, 0, 0],
        '╵' => [0, 0, 1, 0],
        '╶' => [0, 1, 0, 0],
        '╷' => [0, 0, 0, 1],
        '╸' => [2, 0, 0, 0],
        '╹' => [0, 0, 2, 0],
        '╺' => [0, 2, 0, 0],
        '╻' => [0, 0, 0, 2],
        '╼' => [1, 2, 0, 0],
        '╽' => [0, 0, 1, 2],
        '╾' => [2, 1, 0, 0],
        '╿' => [0, 0, 2, 1],
        _ => return None,
    })
}

/// Draw a box-drawing or block character as shapes. False when `c` is not one.
#[allow(clippy::too_many_lines)]
fn special(mesh: &mut egui::Mesh, c: char, cell: Rect, fg: Color32, bg: Color32, m: &Metrics) -> bool {
    let (l, r, t, b) = (cell.left(), cell.right(), cell.top(), cell.bottom());
    let cx = m.snap(cell.center().x - m.line() / 2.) + m.line() / 2.;
    let cy = m.snap(cell.center().y - m.line() / 2.) + m.line() / 2.;
    let light = m.line();
    let heavy = m.snap(light * 2.).max(light + m.px);
    let gap = light;
    let code = c as u32;
    // Dashed lines.
    let dashes = match c {
        '┄' | '┅' | '┆' | '┇' => Some(3),
        '┈' | '┉' | '┊' | '┋' => Some(4),
        '╌' | '╍' | '╎' | '╏' => Some(2),
        _ => None,
    };
    if let Some(n) = dashes {
        let heavy_dash = matches!(c, '┅' | '┇' | '┉' | '┋' | '╍' | '╏');
        let w = if heavy_dash { heavy } else { light };
        let vertical = matches!(c, '┆' | '┇' | '┊' | '┋' | '╎' | '╏');
        for i in 0..n {
            let f0 = i as f32 / n as f32;
            let f1 = (i as f32 + 0.6) / n as f32;
            if vertical {
                rect(mesh, Rect::from_min_max(pos2(cx - w / 2., m.snap(t + (b - t) * f0)), pos2(cx + w / 2., m.snap(t + (b - t) * f1))), fg);
            } else {
                rect(mesh, Rect::from_min_max(pos2(m.snap(l + (r - l) * f0), cy - w / 2.), pos2(m.snap(l + (r - l) * f1), cy + w / 2.)), fg);
            }
        }
        return true;
    }
    if let Some([wl, wr, wu, wd]) = box_weights(c) {
        let thick = |w: u8| if w == 2 { heavy } else { light };
        let any_double_v = wu == 3 || wd == 3;
        let any_double_h = wl == 3 || wr == 3;
        // Horizontal arms.
        for (w, left) in [(wl, true), (wr, false)] {
            if w == 0 {
                continue;
            }
            if w == 3 {
                for (y, side_up) in [(cy - gap - light / 2., true), (cy + gap + light / 2., false)] {
                    let vert = if side_up { wu } else { wd };
                    let inner = if vert == 3 { gap + light } else { -(gap + light) };
                    let stop = if left { cx - inner } else { cx + inner };
                    let stop = if vert == 0 && !any_double_v { if left { cx + light / 2. } else { cx - light / 2. } } else { stop };
                    let (x0, x1) = if left { (l, stop) } else { (stop, r) };
                    rect(mesh, Rect::from_min_max(pos2(x0, y - light / 2.), pos2(x1, y + light / 2.)), fg);
                }
            } else {
                let tw = thick(w);
                let reach = if any_double_v { gap + light * 1.5 } else { tw.max(thick(wu.max(wd))) / 2. };
                let (x0, x1) = if left { (l, cx + reach) } else { (cx - reach, r) };
                rect(mesh, Rect::from_min_max(pos2(x0, cy - tw / 2.), pos2(x1, cy + tw / 2.)), fg);
            }
        }
        // Vertical arms.
        for (w, up) in [(wu, true), (wd, false)] {
            if w == 0 {
                continue;
            }
            if w == 3 {
                for (x, side_left) in [(cx - gap - light / 2., true), (cx + gap + light / 2., false)] {
                    let horiz = if side_left { wl } else { wr };
                    let stop = if horiz == 3 {
                        if up { cy - gap - light } else { cy + gap + light }
                    } else if horiz == 0 && !any_double_h {
                        if up { cy + light / 2. } else { cy - light / 2. }
                    } else if up {
                        cy + gap + light
                    } else {
                        cy - gap - light
                    };
                    let (y0, y1) = if up { (t, stop) } else { (stop, b) };
                    rect(mesh, Rect::from_min_max(pos2(x - light / 2., y0), pos2(x + light / 2., y1)), fg);
                }
            } else {
                let tw = thick(w);
                let reach = if any_double_h { gap + light * 1.5 } else { tw.max(thick(wl.max(wr))) / 2. };
                let (y0, y1) = if up { (t, cy + reach) } else { (cy - reach, b) };
                rect(mesh, Rect::from_min_max(pos2(cx - tw / 2., y0), pos2(cx + tw / 2., y1)), fg);
            }
        }
        return true;
    }
    match c {
        // Rounded corners: a quarter circle joining two arms.
        '╭' | '╮' | '╯' | '╰' => {
            let rad = ((r - l).min(b - t) / 2.).max(1.);
            let (sx, sy) = match c {
                '╭' => (1., 1.),
                '╮' => (-1., 1.),
                '╯' => (-1., -1.),
                _ => (1., -1.),
            };
            let center = pos2(cx + sx * rad, cy + sy * rad);
            let steps = 8;
            let mut prev = pos2(cx, cy + sy * rad);
            // Straight part of the vertical arm to the cell edge.
            segment(mesh, pos2(cx, if sy > 0. { b } else { t }), prev, light, fg);
            for i in 1..=steps {
                let a = i as f32 / steps as f32 * std::f32::consts::FRAC_PI_2;
                let p = pos2(center.x - sx * rad * a.cos(), center.y - sy * rad * a.sin());
                segment(mesh, prev, p, light, fg);
                prev = p;
            }
            segment(mesh, prev, pos2(if sx > 0. { r } else { l }, cy), light, fg);
            true
        }
        '╱' => {
            segment(mesh, pos2(l, b), pos2(r, t), light, fg);
            true
        }
        '╲' => {
            segment(mesh, pos2(l, t), pos2(r, b), light, fg);
            true
        }
        '╳' => {
            segment(mesh, pos2(l, b), pos2(r, t), light, fg);
            segment(mesh, pos2(l, t), pos2(r, b), light, fg);
            true
        }
        // Block elements.
        '\u{2580}'..='\u{259F}' => {
            let h = b - t;
            let w = r - l;
            let y = |f: f32| m.snap(t + h * f);
            let x = |f: f32| m.snap(l + w * f);
            let mut fill = |x0: f32, y0: f32, x1: f32, y1: f32, col: Color32| rect(mesh, Rect::from_min_max(pos2(x0, y0), pos2(x1, y1)), col);
            match code {
                0x2580 => fill(l, t, r, y(0.5), fg),
                0x2581..=0x2588 => fill(l, y(1. - (code - 0x2580) as f32 / 8.), r, b, fg),
                0x2589..=0x258F => fill(l, t, x((0x2590 - code) as f32 / 8.), b, fg),
                0x2590 => fill(x(0.5), t, r, b, fg),
                0x2591..=0x2593 => {
                    let share = (code - 0x2590) as f32 / 4.;
                    let mixed = c32(hird_term::mix(hird_term::Rgb(bg.r(), bg.g(), bg.b()), hird_term::Rgb(fg.r(), fg.g(), fg.b()), share));
                    fill(l, t, r, b, mixed);
                }
                0x2594 => fill(l, t, r, y(1. / 8.), fg),
                0x2595 => fill(x(7. / 8.), t, r, b, fg),
                _ => {
                    // Quadrants: bits UL, UR, LL, LR.
                    let q: u8 = match code {
                        0x2596 => 0b0010,
                        0x2597 => 0b0001,
                        0x2598 => 0b1000,
                        0x2599 => 0b1011,
                        0x259A => 0b1001,
                        0x259B => 0b1110,
                        0x259C => 0b1101,
                        0x259D => 0b0100,
                        0x259E => 0b0110,
                        _ => 0b0111,
                    };
                    let (mx, my) = (x(0.5), y(0.5));
                    if q & 0b1000 != 0 {
                        fill(l, t, mx, my, fg);
                    }
                    if q & 0b0100 != 0 {
                        fill(mx, t, r, my, fg);
                    }
                    if q & 0b0010 != 0 {
                        fill(l, my, mx, b, fg);
                    }
                    if q & 0b0001 != 0 {
                        fill(mx, my, r, b, fg);
                    }
                }
            }
            true
        }
        // Powerline arrows, so they meet the next cell's background exactly.
        '\u{E0B0}' | '\u{E0B2}' => {
            let i = mesh.vertices.len() as u32;
            let pts = if c == '\u{E0B0}' { [pos2(l, t), pos2(r, cell.center().y), pos2(l, b)] } else { [pos2(r, t), pos2(l, cell.center().y), pos2(r, b)] };
            for p in pts {
                mesh.vertices.push(Vertex { pos: p, uv: egui::epaint::WHITE_UV, color: fg });
            }
            mesh.indices.extend_from_slice(&[i, i + 1, i + 2]);
            true
        }
        _ => false,
    }
}

/// Underline, double underline, strikethrough under a run.
fn decorations(mesh: &mut egui::Mesh, flags: Flags, x0: f32, x1: f32, top: f32, color: Color32, m: &Metrics) {
    let w = m.line();
    let under = m.snap(top + m.base + w * 1.5);
    if flags.has(Flags::UNDERLINE) || flags.has(Flags::FANCY_UNDERLINE) {
        rect(mesh, Rect::from_min_max(pos2(x0, under), pos2(x1, under + w)), color);
    }
    if flags.has(Flags::DOUBLE_UNDERLINE) {
        rect(mesh, Rect::from_min_max(pos2(x0, under), pos2(x1, under + w)), color);
        rect(mesh, Rect::from_min_max(pos2(x0, under + 2. * w), pos2(x1, under + 3. * w)), color);
    }
    if flags.has(Flags::STRIKE) {
        let y = m.snap(top + m.base - m.rh * 0.28);
        rect(mesh, Rect::from_min_max(pos2(x0, y), pos2(x1, y + w)), color);
    }
}

/// One glyph (or shape) in a cell span.
#[allow(clippy::too_many_arguments)]
fn draw_char(mesh: &mut egui::Mesh, atlas: &mut Atlas, ui: &egui::Ui, ch: char, cell: Rect, fg: Color32, bg: Color32, flags: Flags, m: &Metrics) {
    if ch == ' ' {
        return;
    }
    if special(mesh, ch, cell, fg, bg, m) {
        return;
    }
    let Some(g) = atlas.glyph(ui, ch) else { return };
    let fit = cell.width();
    let shown = g.advance.min(fit);
    let pen = pos2(cell.left() + (fit - shown) / 2., cell.top() + m.base);
    let bold = flags.has(Flags::BOLD).then_some(m.px.max(0.6 / m.ppp.max(1.)));
    glyph_quads(mesh, &g, pen, fit, fg, flags.has(Flags::ITALIC), bold, m);
}

fn build_row(atlas: &mut Atlas, ui: &egui::Ui, row: &hird_term::Row, r: usize, m: &Metrics, theme: &Theme) -> RowMesh {
    let mut out = RowMesh::default();
    let top = r as f32 * m.rh;
    let bottom = top + m.rh;
    for run in row.runs() {
        if run.bg != Color::Bg {
            rect(&mut out.bg, Rect::from_min_max(pos2(m.x(run.start), top), pos2(m.x(run.start + run.len), bottom)), c32(theme.rgb(run.bg)));
        }
        if run.flags.underlined() || run.flags.has(Flags::STRIKE) {
            let fg = c32(theme.fg(run.fg, run.bg, run.flags));
            decorations(&mut out.fg, run.flags, m.x(run.start), m.x(run.start + run.len), top, fg, m);
        }
    }
    for (col, cell) in row.cells.iter().enumerate() {
        if cell.flags.has(Flags::SPACER) || cell.ch == ' ' {
            continue;
        }
        let span = if cell.flags.has(Flags::WIDE) { 2 } else { 1 };
        let rect_ = Rect::from_min_max(pos2(m.x(col), top), pos2(m.x(col + span), bottom));
        let fg = c32(theme.fg(cell.fg, cell.bg, cell.flags));
        let bg = c32(theme.rgb(cell.bg));
        draw_char(&mut out.fg, atlas, ui, cell.ch, rect_, fg, bg, cell.flags, m);
    }
    for (col, extra) in &row.combining {
        let Some(cell) = row.cells.get(*col) else { continue };
        let rect_ = Rect::from_min_max(pos2(m.x(*col), top), pos2(m.x(col + 1), bottom));
        let fg = c32(theme.fg(cell.fg, cell.bg, cell.flags));
        for ch in extra.chars() {
            draw_char(&mut out.fg, atlas, ui, ch, rect_, fg, fg, cell.flags, m);
        }
    }
    out
}

fn append(dst: &mut egui::Mesh, src: &egui::Mesh, offset: Vec2) {
    let base = dst.vertices.len() as u32;
    dst.indices.extend(src.indices.iter().map(|i| i + base));
    dst.vertices.extend(src.vertices.iter().map(|v| Vertex { pos: v.pos + offset, ..*v }));
}

/// What the grid needs from the tab beyond the frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Overlay {
    focused: bool,
    cursor_on: bool,
    link: Option<(usize, usize, usize)>,
    hide_cursor: bool,
}

impl Overlay {
    fn key(&self) -> u64 {
        let l = self.link.map_or(0, |(r, a, b)| 1 + r as u64 * 1_000_003 + a as u64 * 1009 + b as u64);
        u64::from(self.focused) | u64::from(self.cursor_on) << 1 | u64::from(self.hide_cursor) << 2 | l << 3
    }
}

/// Assemble (or reuse) the frame's one mesh.
fn grid_mesh(ui: &egui::Ui, r: &mut Renderer, session: u64, frame: &Frame, origin: Pos2, theme: &Theme, ov: &Overlay) -> Arc<egui::Mesh> {
    let m = r.atlas.refresh(ui);
    let atlas_key = r.atlas.key.expect("refreshed");
    let grid = r.grids.entry(session).or_default();
    let key = (atlas_key, frame.cols, frame.rows, *theme);
    let full = grid.key != Some(key) || frame.full || grid.rows.len() != frame.rows;
    let mut built = 0;
    if full {
        grid.key = Some(key);
        grid.rows = vec![RowMesh::default(); frame.rows];
        for (i, row) in frame.lines.iter().enumerate() {
            grid.rows[i] = build_row(&mut r.atlas, ui, row, i, &m, theme);
            built += 1;
        }
        grid.assembled = None;
    } else {
        for &i in &frame.damaged {
            if let Some(row) = frame.lines.get(i) {
                grid.rows[i] = build_row(&mut r.atlas, ui, row, i, &m, theme);
                built += 1;
            }
        }
    }
    r.rows_built += built;
    let akey = (frame.generation, origin, ov.key());
    if built == 0
        && let Some((g, o, k, mesh)) = &grid.assembled
        && (*g, *o, *k) == akey
    {
        return mesh.clone();
    }
    r.assembled += 1;
    let mut mesh = egui::Mesh::default();
    let off = origin.to_vec2();
    let size = vec2(m.x(frame.cols), frame.rows as f32 * m.rh);
    for row in &grid.rows {
        append(&mut mesh, &row.bg, off);
    }
    let cell_rect = |row: usize, a: usize, b: usize| Rect::from_min_max(pos2(m.x(a), row as f32 * m.rh) + off, pos2(m.x(b + 1), (row + 1) as f32 * m.rh) + off);
    if let Some(sel) = &frame.selection {
        for row in sel.start.0..=sel.end.0.min(frame.rows.saturating_sub(1)) {
            if let Some((a, b)) = sel.columns(row, frame.cols) {
                rect(&mut mesh, cell_rect(row, a, b), c32(theme.selection));
            }
        }
    }
    let mut recolor: Vec<(usize, usize, usize, Color32)> = Vec::new();
    if let Some(search) = &frame.search {
        for (spans, fill) in [(&search.matches, theme.search), (&search.focused.iter().copied().collect::<Vec<_>>(), theme.search_focused)] {
            for s in spans {
                for row in s.start.0..=s.end.0 {
                    if let Some((a, b)) = s.columns(row, frame.cols) {
                        rect(&mut mesh, cell_rect(row, a, b), c32(fill));
                        if fill == theme.search_focused {
                            recolor.push((row, a, b, c32(theme.search_text)));
                        }
                    }
                }
            }
        }
    }
    for row in &grid.rows {
        append(&mut mesh, &row.fg, off);
    }
    // Glyphs over the current match, in its text colour.
    for (row, a, b, color) in recolor {
        let Some(line) = frame.lines.get(row) else { continue };
        for col in a..=b.min(line.cells.len().saturating_sub(1)) {
            let cell = &line.cells[col];
            if cell.flags.has(Flags::SPACER) {
                continue;
            }
            let span = if cell.flags.has(Flags::WIDE) { 2 } else { 1 };
            draw_char(&mut mesh, &mut r.atlas, ui, cell.ch, cell_rect(row, col, col + span - 1), color, color, cell.flags, &m);
        }
    }
    if let Some((row, a, b)) = ov.link {
        let y = m.snap(row as f32 * m.rh + m.base + m.line() * 1.5) + off.y;
        let color = frame.lines.get(row).and_then(|l| l.cells.get(a)).map_or(c32(theme.fg), |c| c32(theme.fg(c.fg, c.bg, c.flags)));
        rect(&mut mesh, Rect::from_min_max(pos2(m.x(a) + off.x, y), pos2(m.x(b + 1) + off.x, y + m.line())), color);
    }
    // The cursor.
    let cur = frame.cursor;
    if cur.visible && cur.row < frame.rows && !ov.hide_cursor {
        let span = if cur.wide { 2 } else { 1 };
        let cell = cell_rect(cur.row, cur.col, cur.col + span - 1);
        let color = c32(theme.cursor);
        let w = m.snap(m.line() * 2.).max(m.px * 2.);
        let shape = if ov.focused { cur.shape } else { CursorShape::HollowBlock };
        match shape {
            CursorShape::Block if ov.cursor_on => {
                rect(&mut mesh, cell, color);
                if let Some(c) = frame.lines.get(cur.row).and_then(|l| l.cells.get(cur.col)) {
                    draw_char(&mut mesh, &mut r.atlas, ui, c.ch, cell, c32(theme.cursor_text), color, c.flags, &m);
                }
            }
            CursorShape::Bar if ov.cursor_on => rect(&mut mesh, Rect::from_min_max(cell.min, pos2(cell.left() + w, cell.bottom())), color),
            CursorShape::Underline if ov.cursor_on => rect(&mut mesh, Rect::from_min_max(pos2(cell.left(), cell.bottom() - w), cell.max), color),
            CursorShape::HollowBlock => {
                let t = m.line();
                rect(&mut mesh, Rect::from_min_max(cell.min, pos2(cell.right(), cell.top() + t)), color);
                rect(&mut mesh, Rect::from_min_max(pos2(cell.left(), cell.bottom() - t), cell.max), color);
                rect(&mut mesh, Rect::from_min_max(cell.min, pos2(cell.left() + t, cell.bottom())), color);
                rect(&mut mesh, Rect::from_min_max(pos2(cell.right() - t, cell.top()), cell.max), color);
            }
            _ => {}
        }
    }
    let _ = size;
    let mesh = Arc::new(mesh);
    grid.assembled = Some((akey.0, akey.1, akey.2, mesh.clone()));
    mesh
}

/// Forget a closed session's caches.
pub(crate) fn forget(ctx: &egui::Context, session: u64) {
    if let Ok(mut r) = renderer(ctx).lock() {
        r.grids.remove(&session);
    }
}

// ---- the grid widget ------------------------------------------------------------------------

/// Clipboard text read off the UI thread, for a session.
type Clip = Arc<Mutex<Option<(u64, String)>>>;

fn clip_slot(ctx: &egui::Context) -> Clip {
    ctx.data_mut(|d| d.get_temp_mut_or_default::<Clip>(egui::Id::unique("hird-term-clip")).clone())
}

/// Tests: the clipboard answers terminal `session`'s read with `text`.
#[cfg(test)]
pub(crate) fn complete_paste(ctx: &egui::Context, session: u64, text: &str) {
    if let Ok(mut g) = clip_slot(ctx).lock() {
        *g = Some((session, text.to_owned()));
    }
}

/// Read the clipboard on a worker thread (a clipboard read can block), then paste.
fn request_paste(ctx: &egui::Context, session: u64) {
    let slot = clip_slot(ctx);
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let text = crate::platform::clipboard_text().unwrap_or_default();
        if !text.is_empty()
            && let Ok(mut g) = slot.lock()
        {
            *g = Some((session, text));
        }
        ctx.request_repaint();
    });
}

fn map_key(key: egui::Key, shift: bool) -> Option<Key> {
    use egui::Key as E;
    Some(match key {
        E::Enter => Key::Enter,
        E::Tab => Key::Tab,
        E::Backspace => Key::Backspace,
        E::Escape => Key::Escape,
        E::ArrowUp => Key::Up,
        E::ArrowDown => Key::Down,
        E::ArrowLeft => Key::Left,
        E::ArrowRight => Key::Right,
        E::Home => Key::Home,
        E::End => Key::End,
        E::PageUp => Key::PageUp,
        E::PageDown => Key::PageDown,
        E::Insert => Key::Insert,
        E::Delete => Key::Delete,
        E::Space => Key::Char(' '),
        E::F1 => Key::F(1),
        E::F2 => Key::F(2),
        E::F3 => Key::F(3),
        E::F4 => Key::F(4),
        E::F5 => Key::F(5),
        E::F6 => Key::F(6),
        E::F7 => Key::F(7),
        E::F8 => Key::F(8),
        E::F9 => Key::F(9),
        E::F10 => Key::F(10),
        E::F11 => Key::F(11),
        E::F12 => Key::F(12),
        E::F13 => Key::F(13),
        E::F14 => Key::F(14),
        E::F15 => Key::F(15),
        E::F16 => Key::F(16),
        E::F17 => Key::F(17),
        E::F18 => Key::F(18),
        E::F19 => Key::F(19),
        E::F20 => Key::F(20),
        other => {
            let s = other.symbol_or_name();
            let mut it = s.chars();
            let (Some(c), None) = (it.next(), it.next()) else { return None };
            Key::Char(if c.is_ascii_alphabetic() && !shift { c.to_ascii_lowercase() } else { c })
        }
    })
}

/// Character keys arrive as text unless Ctrl or Alt is held.
fn is_text_key(key: Key, mods: Mods) -> bool {
    matches!(key, Key::Char(_)) && !mods.ctrl && !mods.alt
}

/// Where a pointer position falls on the grid: row, column, which half.
fn cell_at(pos: Pos2, origin: Pos2, m: &Metrics, cols: usize, rows: usize) -> (usize, usize, CellSide) {
    let x = (pos.x - origin.x) / m.cw;
    let y = (pos.y - origin.y) / m.rh;
    let col = (x.max(0.) as usize).min(cols.saturating_sub(1));
    let row = (y.max(0.) as usize).min(rows.saturating_sub(1));
    let side = if x - x.floor() > 0.5 { CellSide::Right } else { CellSide::Left };
    (row, col, side)
}

/// Per-widget input state kept between frames.
#[derive(Clone, Copy, Default)]
struct Input {
    had_focus: bool,
    wheel: f32,
    /// The last mouse report's cell and buttons, so motion is reported once per cell.
    reported: Option<(usize, usize)>,
    selecting: bool,
}

/// The grid of one session in `area`: draws it, sizes the shell to it, and takes its input.
/// `panel`: the thread whose panel shows it (Ctrl+PageUp/Down switch its tabs).
#[allow(clippy::too_many_lines)]
pub(crate) fn grid(ui: &mut egui::Ui, app: &mut HirdApp, session: u64, area: Rect, panel: Option<&ThreadKey>) {
    let ctx = ui.ctx().clone();
    let p = app.p;
    let theme = theme_of(&p);
    let wid = widget_id(session);
    let paste_pending = app.browsers.terms.get(session).is_some_and(|s| s.paste_confirm.is_some());
    let sense = if paste_pending { egui::Sense::hover() } else { egui::Sense::click_and_drag() };
    let resp = ui.interact(area, wid, sense);
    let shared = renderer(&ctx);
    let m = match shared.lock() {
        Ok(mut r) => r.atlas.refresh(ui),
        Err(_) => return,
    };
    let inner = area.shrink2(PAD);
    let origin = pos2(m.snap(inner.left()), m.snap(inner.top()));
    let fit = (((inner.width() / m.cw).floor() as u16).max(2), ((inner.height() / m.rh).floor() as u16).max(1));
    let size = app.browsers.terms.get(session).and_then(|s| s.pinned).unwrap_or(fit);
    app.browsers.terms.resize(&mut app.client, session, size.0, size.1);
    let Some(s) = app.browsers.terms.get_mut(session) else { return };
    s.term.set_theme(theme, ((m.cw * m.ppp).round() as u16, (m.rh * m.ppp).round() as u16));
    s.term.snapshot(&mut s.frame);
    let (cols, rows) = (s.frame.cols, s.frame.rows);

    // Focus.
    if app.browsers.terms.focus == Some(session) {
        app.browsers.terms.focus = None;
        resp.request_focus();
    }
    if resp.clicked() || resp.drag_started() || resp.secondary_clicked() {
        resp.request_focus();
    }
    let focused = resp.has_focus();
    let shown_focused = focused || app.browsers.terms.get(session).is_some_and(|s| s.shown_focused);
    let mut st: Input = ctx.data(|d| d.get_temp(wid)).unwrap_or_default();
    let mut out: Vec<u8> = Vec::new();
    let mut typed = false;
    if focused {
        ctx.memory_mut(|mem| mem.set_focus_lock_filter(wid, egui::EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true }));
        ctx.data_mut(|d| d.insert_temp(focus_slot(), wid));
    }
    let cycle_next = app.ui.bindings.works_in_terminal(hird_core::commands::Cmd::NextTerminal);
    let cycle_previous = app.ui.bindings.works_in_terminal(hird_core::commands::Cmd::PrevTerminal);
    let s = app.browsers.terms.get_mut(session).expect("present above");
    if focused != st.had_focus {
        if let Some(b) = s.term.focus(focused) {
            out.extend(b);
        }
        st.had_focus = focused;
    }
    let modes = s.frame.modes;
    let prefs = app.ui.terminal;
    let mut picked: Option<MenuPick> = None;
    let mut cycle: Option<bool> = None;
    let mut paste_now = false;
    // Pastes in this frame, each with how much of `out` was typed before it: sent in order.
    let mut pasted: Vec<(usize, String)> = Vec::new();

    let menu_id = egui::Popup::default_response_id(&resp);
    let keyboard_menu = focused && !paste_pending && !modes.mouse()
        && ui.input_mut(|input| input.consume_key(egui::Modifiers::SHIFT, egui::Key::F10));
    if keyboard_menu {
        ux_side::set_menu_anchor(&ctx, Rect::from_min_size(resp.rect.left_top(), Vec2::ZERO));
        egui::Popup::open_id(&ctx, menu_id);
    }

    // Keys belong to the shell when its menu is closed.
    if focused && !paste_pending && !egui::Popup::is_id_open(&ctx, menu_id) {
        let events = ui.input(|i| i.events.clone());
        let mut skip_text = false;
        for e in &events {
            match e {
                egui::Event::Key { key, pressed: true, modifiers, .. } => {
                    let mods = Mods { shift: modifiers.shift, ctrl: modifiers.ctrl || (modifiers.command && !modifiers.mac_cmd), alt: modifiers.alt, meta: modifiers.mac_cmd };
                    let Some(k) = map_key(*key, mods.shift) else { continue };
                    if mods.ctrl && mods.shift && k == Key::Char('F') {
                        picked = Some(MenuPick::Search);
                        continue;
                    }
                    if mods.ctrl && !mods.shift && !mods.alt && panel.is_some()
                        && ((k == Key::PageDown && cycle_next) || (k == Key::PageUp && cycle_previous))
                    {
                        cycle = Some(k == Key::PageDown);
                        continue;
                    }
                    if mods.shift && !mods.ctrl && !mods.alt && !modes.alt_screen && matches!(k, Key::PageUp | Key::PageDown) {
                        s.term.scroll_page(k == Key::PageUp);
                        continue;
                    }
                    match hird_term::shortcut(k, mods, s.frame.selection.is_some(), prefs.ctrl_v_to_shell) {
                        Shortcut::Copy => {
                            if let Some(text) = s.term.selection_text() {
                                ctx.copy_text(text);
                            }
                            if !mods.shift {
                                s.term.clear_selection();
                            }
                        }
                        Shortcut::Paste => paste_now = true,
                        Shortcut::Send => {
                            if is_text_key(k, mods) || (mods.ctrl && mods.alt && matches!(k, Key::Char(_))) {
                                continue;
                            }
                            if let Some(bytes) = s.term.key(k, mods) {
                                out.extend(bytes);
                                typed = true;
                                // Only Alt+char also comes as Text (egui-winit sends none
                                // with Ctrl): a flag left set would eat the next real key.
                                skip_text = matches!(k, Key::Char(_)) && !mods.ctrl;
                            }
                        }
                    }
                }
                egui::Event::Text(t) | egui::Event::Ime(egui::ImeEvent::Commit(t)) => {
                    if std::mem::take(&mut skip_text) {
                        continue;
                    }
                    out.extend(s.term.text(t));
                    typed = true;
                }
                egui::Event::Paste(t) => {
                    // Sent between the keys typed before and after it, after the frame's input.
                    pasted.push((out.len(), t.clone()));
                }
                _ => {}
            }
        }
        ui.input_mut(|i| i.events.retain(|e| !matches!(e, egui::Event::Key { .. } | egui::Event::Text(_) | egui::Event::Ime(_) | egui::Event::Paste(_))));
    }
    let s = app.browsers.terms.get_mut(session).expect("present above");

    // Mouse.
    let mods_now = ui.input(|i| i.modifiers);
    let mods = Mods { shift: mods_now.shift, ctrl: mods_now.ctrl || mods_now.command, alt: mods_now.alt, meta: false };
    let hover = (!paste_pending).then(|| resp.hover_pos()).flatten();
    let reporting = !paste_pending && modes.mouse() && !mods.shift;
    let mut link = None;
    if let Some(pos) = hover {
        let (row, col, _) = cell_at(pos, origin, &m, cols, rows);
        if let Some(l) = s.frame.link_at(row, col) {
            if mods.ctrl {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            link = l.cells.iter().find(|c| c.0 == row).copied().map(|c| (c.0, c.1, c.2));
            if resp.clicked() && mods.ctrl && !reporting {
                crate::browser::open(&l.uri);
            }
        } else {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
        }
        // The wheel.
        let dy: f32 = ui.input(|i| {
            i.events
                .iter()
                .map(|e| match e {
                    egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Line, delta, .. } => delta.y * m.rh,
                    egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Page, delta, .. } => delta.y * area.height(),
                    egui::Event::MouseWheel { delta, .. } => delta.y,
                    _ => 0.,
                })
                .sum()
        });
        if dy != 0. {
            st.wheel += dy / m.rh;
            let lines = st.wheel.trunc() as i32;
            st.wheel -= lines as f32;
            if lines != 0
                && let Some(b) = s.term.wheel(lines, row, col, mods)
            {
                out.extend(b);
            }
            ui.input_mut(|i| i.smooth_scroll_delta = Vec2::ZERO);
        }
    }
    if reporting {
        let events = ui.input(|i| i.events.clone());
        for e in &events {
            let (pos, button, action) = match e {
                egui::Event::PointerButton { pos, button, pressed, .. } if area.contains(*pos) || st.reported.is_some() => {
                    let b = match button {
                        egui::PointerButton::Primary => MouseButton::Left,
                        egui::PointerButton::Middle => MouseButton::Middle,
                        egui::PointerButton::Secondary => MouseButton::Right,
                        _ => continue,
                    };
                    (*pos, b, if *pressed { MouseAction::Press } else { MouseAction::Release })
                }
                egui::Event::PointerMoved(pos) if area.contains(*pos) => {
                    let down = ui.input(|i| i.pointer.primary_down());
                    (*pos, if down { MouseButton::Left } else { MouseButton::None }, MouseAction::Motion)
                }
                _ => continue,
            };
            let (row, col, _) = cell_at(pos, origin, &m, cols, rows);
            if action == MouseAction::Motion && st.reported == Some((row, col)) {
                continue;
            }
            if let Some(b) = s.term.mouse(button, action, row, col, mods) {
                out.extend(b);
                st.reported = Some((row, col));
            }
            if action == MouseAction::Release {
                st.reported = None;
            }
        }
    } else if let Some(pos) = resp.interact_pointer_pos() {
        let (row, col, side) = cell_at(pos, origin, &m, cols, rows);
        if resp.triple_clicked() {
            s.term.select_start(row, col, side, SelectKind::Line);
        } else if resp.double_clicked() {
            s.term.select_start(row, col, side, SelectKind::Word);
        } else if resp.drag_started_by(egui::PointerButton::Primary) {
            if mods.shift && s.frame.selection.is_some() {
                s.term.select_to(row, col, side);
            } else {
                s.term.select_start(row, col, side, if mods.alt { SelectKind::Block } else { SelectKind::Simple });
            }
            st.selecting = true;
        } else if resp.dragged_by(egui::PointerButton::Primary) && st.selecting {
            // Past the top or bottom: scroll the scrollback while selecting.
            if pos.y < area.top() {
                s.term.scroll(1);
            } else if pos.y > area.bottom() {
                s.term.scroll(-1);
            }
            s.term.select_to(row, col, side);
        } else if resp.clicked_by(egui::PointerButton::Primary) && !mods.ctrl {
            if mods.shift && s.frame.selection.is_some() {
                s.term.select_to(row, col, side);
            } else {
                s.term.clear_selection();
            }
        }
        if resp.drag_stopped() && st.selecting {
            st.selecting = false;
            if prefs.copy_on_select
                && let Some(text) = s.term.selection_text()
            {
                ctx.copy_text(text);
            }
        }
    }

    if !paste_pending && !reporting {
        if resp.secondary_clicked() {
            ux_side::set_menu_anchor(&ctx, ux_side::opened_at(&resp));
        }
        let popup = ux_side::popup(egui::Popup::context_menu(&resp));
        if let Some(context_pick) = ux_side::placed(popup, ux_side::menu_anchor(&ctx, resp.rect))
            .show_surface("terminal", |ui| {
                let mut actions = pane_view::terminal_menu(s.frame.selection.is_some(), !s.live());
                if s.key.thread.as_str().is_empty() {
                    actions.retain(|a| *a != MenuPick::AddToComposer);
                }
                let mut entries: Vec<_> = actions.iter().map(|action| {
                    let (id, label, shortcut) = action.menu();
                    ux_side::Entry::Item(ux_side::MenuRow {
                        shortcut: shortcut.map(str::to_owned), trailing: shortcut.map(str::to_owned),
                        ..ux_side::MenuRow::new(label).id(id)
                    })
                }).collect();
                entries.push(ux_side::Entry::Scope("terminal.context".into()));
                let i = ux_side::menu_body(ui, &p, menu_id.with("items"), &entries, pane::MENU_W, wid)?;
                Some(actions[i])
            }).and_then(|shown| shown.inner)
        {
            picked = Some(context_pick);
        }
    }

    // Draw.
    app.browsers.terms.mark_shown(session);
    let now = Instant::now();
    let s = app.browsers.terms.get_mut(session).expect("present above");
    let t = ctx.input(|i| i.time);
    let live = s.live();
    let blinking = focused && live && s.may_blink(now) && s.frame.cursor.visible;
    let cursor_on = !blinking || ((t / BLINK) as i64) % 2 == 0;
    if blinking {
        let next = BLINK - t % BLINK;
        ctx.request_repaint_after(Duration::from_secs_f64(next.max(0.01)));
    }
    // A shell that ended has no cursor.
    let ov = Overlay { focused: shown_focused, cursor_on, link, hide_cursor: !live };
    ui.painter().rect_filled(area, 0., c32(theme.bg));
    if let Ok(mut r) = shared.lock() {
        let mesh = grid_mesh(ui, &mut r, session, &s.frame, origin, &theme, &ov);
        ui.painter().with_clip_rect(area).add(egui::Shape::Mesh(mesh));
    }
    // A scroll position marker while scrolled back.
    if s.frame.display_offset > 0 && s.frame.history > 0 {
        let total = (s.frame.history + rows) as f32;
        let h = (area.height() * rows as f32 / total).max(16.);
        let top = area.top() + (area.height() - h) * (1. - s.frame.display_offset as f32 / s.frame.history as f32);
        ui.painter().rect_filled(Rect::from_min_size(pos2(area.right() - 5., top), vec2(3., h)), 2., widgets::blend(p.bg, p.text2, 0.6));
    }
    ctx.data_mut(|d| d.insert_temp(wid, st));

    // Act.
    if let Some(text) = app.browsers.terms.clipboard.take() {
        ctx.copy_text(text);
        app.browsers.notice = Some("Copied by the terminal".into());
    }
    let send = |app: &mut HirdApp, bytes: &[u8]| {
        if bytes.is_empty() {
            return;
        }
        if typed {
            app.browsers.terms.typed(&mut app.client, session, bytes);
        } else {
            app.browsers.terms.input(&mut app.client, session, bytes);
        }
    };
    let mut sent = 0;
    let mut held = false;
    for (at, text) in &pasted {
        send(app, &out[sent..*at]);
        sent = *at;
        app_paste(app, session, text);
        // A paste waiting for its confirmation goes first: what was typed after it in this
        // frame is not sent ahead of it (an Enter would run the line without it), and no
        // later paste replaces it. Input stops while the confirmation is open, as it does on
        // later frames.
        if app.browsers.terms.asks_paste(session) {
            held = true;
            break;
        }
    }
    if !held {
        send(app, &out[sent..]);
    }
    // The platform already delivered the clipboard: no second request for it.
    if paste_now && pasted.is_empty() {
        request_paste(&ctx, session);
    }
    // Its clipboard reply: pasted only while this terminal still holds the keyboard (focused,
    // no dialog over it); otherwise dropped — never to another destination.
    let pending = clip_slot(&ctx).lock().ok().and_then(|mut g| g.take_if(|(id, _)| *id == session));
    if let Some((_, text)) = pending
        && !paste_pending
        && resp.has_focus()
        && !crate::ux_dialog::any_open(&ctx)
    {
        app_paste(app, session, &text);
    }
    if let (Some(fwd), Some(key)) = (cycle, panel) {
        app.browsers.terms.panel_cycle(key, fwd);
    }
    if let Some(pick) = picked {
        menu_action(app, &ctx, session, pick);
    }
}

fn app_paste(app: &mut HirdApp, session: u64, text: &str) {
    let confirmed = !app.ui.terminal.confirm_multiline_paste;
    app.browsers.terms.paste(&mut app.client, session, text, confirmed);
}

#[allow(clippy::needless_pass_by_value, reason = "a menu choice is used once")]
fn menu_action(app: &mut HirdApp, ctx: &egui::Context, session: u64, pick: MenuPick) {
    let Some(s) = app.browsers.terms.get_mut(session) else { return };
    match pick {
        MenuPick::Copy => {
            if let Some(t) = s.term.selection_text() {
                ctx.copy_text(t);
            }
        }
        MenuPick::Paste => request_paste(ctx, session),
        MenuPick::AddToComposer => {
            let key = s.key.clone();
            if let Some(ex) = s.excerpt() {
                add_to_composer(ctx, app, &key, ex);
            }
        }
        MenuPick::SearchFor => {
            let q = s.term.selection_text().unwrap_or_default().lines().next().unwrap_or_default().to_owned();
            s.term.search(&q);
            s.search = Some(q);
            ctx.memory_mut(|m| m.request_focus(search_id(session)));
        }
        MenuPick::SelectAll => s.term.select_all(),
        MenuPick::Clear => s.term.clear(),
        MenuPick::Search => {
            if s.search.is_none() {
                s.search = Some(String::new());
            }
            ctx.memory_mut(|m| m.request_focus(search_id(session)));
        }
        MenuPick::Restart => app.browsers.terms.restart(&mut app.client, session),
    }
}

/// Put an excerpt at the composer's caret (as File tabs do).
fn add_to_composer(ctx: &egui::Context, app: &mut HirdApp, key: &ThreadKey, ex: hird_code::Excerpt) {
    let draft = if let Some(id) = hird_core::commands::terminal_draft_id(key) {
        hird_core::attachments::DraftRef::New(id)
    } else if hird_core::commands::standalone_terminal(key) {
        return;
    } else {
        hird_core::attachments::DraftRef::Thread(key.clone())
    };
    let edit = crate::composer::composer_id(&draft);
    let mut cursor = egui::TextEdit::load_state(ctx, edit).unwrap_or_default();
    let at = cursor
        .cursor
        .char_range()
        .map(|r| usize::from(r.primary.index))
        .unwrap_or_else(|| app.client.draft(&draft).map_or(0, |d| d.text.chars().count()));
    let inserted = match draft {
        hird_core::attachments::DraftRef::New(id) => {
            if let Some(d) = app.client.state.new_threads.iter_mut().find(|d| d.id == id) {
                d.draft.insert_excerpt(at, ex.label, ex.text);
                app.client.draft_changed(&draft);
                true
            } else { false }
        }
        _ => crate::file_pane::insert_excerpt(&mut app.client, key, at, ex.label, ex.text),
    };
    if inserted {
        let len = app.client.draft(&draft).and_then(|d| d.excerpts.last()).map_or(0, |e| e.token.chars().count());
        cursor.cursor.set_char_range(Some(egui::text::CCursorRange::one(egui::text::CCursor::new(at + len))));
        cursor.store(ctx, edit);
        app.browsers.set_full_screen(key, false);
        // A maximised panel hides the composer: give the column back.
        if let Some(panel) = app.browsers.terms.panels.get_mut(key) {
            panel.maximised = false;
        }
        app.ui.focus_composer = true;
    }
}

fn search_id(session: u64) -> egui::Id {
    egui::Id::unique(("hird-terminal-search", session))
}

/// The search field in the pane toolbar or above the bottom panel's grid.
fn search_field(ui: &mut egui::Ui, app: &mut HirdApp, p: &Palette, session: u64) {
    use crate::preview_ui::{PaneField, pane_field, tool_at};
    let Some(s) = app.browsers.terms.get_mut(session) else { return };
    let Some(query) = s.search.as_mut() else { return };
    let id = search_id(session);
    let before = query.clone();
    let owns_keyboard = ui.memory(|m| m.has_focus(id) || (m.focused().is_none() && m.had_focus_last_frame(id)));
    let (older, newer, escape) = if owns_keyboard {
        ui.input_mut(|i| {
            // The plain egui pattern also matches Shift, so try the specific chord first.
            let newer = i.consume_key(egui::Modifiers::SHIFT, egui::Key::Enter);
            let older = !newer && i.consume_key(egui::Modifiers::NONE, egui::Key::Enter);
            let escape = i.consume_key(egui::Modifiers::NONE, egui::Key::Escape);
            (older, newer, escape)
        })
    } else {
        (false, false, false)
    };
    let found = s.frame.search.as_ref();
    let label = match found {
        Some(v) if v.query.is_empty() => None,
        Some(v) if !v.found => Some(pane_view::NO_TERMINAL_RESULTS.to_owned()),
        Some(v) if !v.matches.is_empty() => Some(pane_view::terminal_match_count(v.matches.len())),
        _ => None,
    };
    let bar = ui.max_rect();
    let font = ux::font(text::CAPTION);
    let count = label.as_ref().map(|label| ux_side::galley(ui, label, font, p.text2));
    let stride = row::ICON_HIT + space::XS;
    let field_right = bar.right() - stride * 3.;
    let count = count.filter(|g| field_right - bar.left() - g.size().x - space::S >= pane::ADDRESS_MIN);
    let reserve = count.as_ref().map_or(0., |g| g.size().x + space::S);
    let field_rect = Rect::from_min_max(
        pos2(bar.left(), bar.center().y - control::HEIGHT / 2.),
        pos2(field_right - reserve, bar.center().y + control::HEIGHT / 2.),
    );
    let field = pane_field(ui, p, field_rect, id, query, PaneField {
        label: pane_view::SEARCH_TERMINAL,
        hint: pane_view::SEARCH_TERMINAL,
        padding: [control::INPUT_PAD_X; 2],
        invalid: false,
        interactive: true,
    });
    if field.response.has_focus() {
        ui.memory_mut(|m| m.set_focus_lock_filter(id, egui::EventFilter {
            horizontal_arrows: true, escape: true, ..Default::default()
        }));
    }
    ux_side::record_visible(ui, "terminal.search.query", ux::Painted { visual: field_rect, hit: field_rect, text: field.text });
    if let Some(g) = count {
        let bounds = ux_side::put_right(ui.painter(), g, field_right, bar.top(), bar.height(), p.text2);
        ux_side::record_visible(ui, "terminal.search.results", crate::anchors::Anchor { visual: bounds, hit: None, text: Some(bounds) });
    }
    let click = |tool, distance: f32| {
        let rect = Rect::from_min_size(pos2(bar.right() - stride * distance + space::XS, bar.center().y - row::ICON_HIT / 2.), Vec2::splat(row::ICON_HIT));
        tool_at(ui, p, rect, tool, None, true).clicked()
    };
    let up = click(Tool::TerminalSearchPrevious, 3.);
    let down = click(Tool::TerminalSearchNext, 2.);
    let close = click(Tool::TerminalSearchClose, 1.);
    if *query != before {
        s.term.search(query);
    }
    if older || up {
        s.term.search_next(true);
        field.response.request_focus();
    }
    if newer || down {
        s.term.search_next(false);
        field.response.request_focus();
    }
    if escape || close {
        s.search = None;
        s.term.search_close();
        app.browsers.terms.focus = Some(session);
    }
}

/// An ended or reconnecting session keeps its status above the grid.
fn exited_banner(ui: &mut egui::Ui, app: &mut HirdApp, session: u64, area: Rect) {
    let p = app.p.on_panel();
    let Some(s) = app.browsers.terms.get(session) else { return };
    let status = match &s.state {
        SessionState::Exited(code) => pane_view::TerminalStatus::Exited(*code),
        SessionState::Failed(error) => pane_view::TerminalStatus::Failed(error.clone()),
        SessionState::Reconnecting => pane_view::TerminalStatus::Reconnecting,
        _ => return,
    };
    let message = status.label();
    let reconnecting = matches!(status, pane_view::TerminalStatus::Reconnecting);
    let bar = area.with_min_y(area.bottom() - shell::TITLEBAR);
    ui.painter().rect_filled(bar, 0., p.panel);
    let mut restart = false;
    ui.scope_builder(
        egui::UiBuilder::new().max_rect(bar.shrink2(vec2(space::S, 0.))).layout(egui::Layout::left_to_right(egui::Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = space::XS;
            let button = ux::ButtonText {
                label: Tool::TerminalRestart.view().1, hint: None,
                variant: hird_core::design::sheet::ButtonVariant::Quiet,
            };
            let button_size = if reconnecting { 0. } else { ux::button_size(ui, &button).x + space::XS };
            let w = (ui.available_width() - button_size).max(0.);
            let font = ux::font(text::UI);
            let g = ux_side::elided(ui, &message, &font, p.text, w);
            let (rect, hover) = ui.allocate_exact_size(vec2(w, row::ONE), egui::Sense::hover());
            let text = ux_side::put(ui.painter(), g, rect.left(), rect.top(), row::ONE, p.text);
            hover.on_hover_text(&message);
            ux_side::record_visible(ui, "terminal.status", crate::anchors::Anchor { visual: bar, hit: None, text: Some(text) });
            if !reconnecting {
                let response = ux::button(ui, &p, &button, true);
                ux_side::record_visible(ui, "terminal.status.restart", ux::Painted { visual: response.rect, hit: response.rect, text: None });
                restart = response.clicked();
            }
        },
    );
    if restart {
        app.browsers.terms.restart(&mut app.client, session);
    }
}

/// The multi-line paste question on the shared dialog host. The terminal gets focus back
/// when the decision is made.
pub(crate) fn paste_question(ctx: &egui::Context, app: &mut HirdApp, session: u64) {
    let Some(lines) = app.browsers.terms.get(session).and_then(|s| s.paste_confirm.as_deref()).map(hird_term::paste_line_count) else { return };
    let state = egui::Id::unique(("paste-dont-ask", session));
    let mut dont_ask = ctx.data(|d| d.get_temp::<bool>(state)).unwrap_or(false);
    let view = hird_core::dialog_view::paste_confirm(lines, dont_ask);
    for event in crate::ux_dialog::show(ctx, &app.p, &view) {
        match event {
            crate::ux_dialog::Event::Toggle(name) if name == "dont_ask" => {
                dont_ask = !dont_ask;
                ctx.data_mut(|d| d.insert_temp(state, dont_ask));
            }
            crate::ux_dialog::Event::Action(action) => {
                let Some(text) = app.browsers.terms.get_mut(session).and_then(|s| s.paste_confirm.take()) else { return };
                if action == "paste" {
                    if dont_ask {
                        app.ui.terminal.confirm_multiline_paste = false;
                    }
                    app.browsers.terms.paste(&mut app.client, session, &text, true);
                }
                ctx.data_mut(|d| d.remove::<bool>(state));
                app.browsers.terms.focus = Some(session);
            }
            _ => {}
        }
    }
}

/// The grid plus its overlays (exited banner, paste question, floating search).
pub(crate) fn session_view(ui: &mut egui::Ui, app: &mut HirdApp, session: u64, area: Rect, panel: Option<&ThreadKey>, floating_search: bool) {
    grid(ui, app, session, area, panel);
    if floating_search && app.browsers.terms.get(session).is_some_and(|s| s.search.is_some()) {
        let p = app.p.on_raised();
        let width = (area.width() - space::S * 2.).min(pane::TERMINAL_SEARCH_W);
        let r = Rect::from_min_size(pos2(area.right() - width - space::S, area.top() + space::S), vec2(width, shell::TITLEBAR));
        ux::popup_surface(ui.painter(), &p, r);
        ui.scope_builder(egui::UiBuilder::new().max_rect(r.shrink2(vec2(space::S, 0.))), |ui| {
            search_field(ui, app, &p, session);
        });
    }
    exited_banner(ui, app, session, area);
    if crate::preview_ui::terminal_on_screen(app, session) {
        paste_question(ui.ctx(), app, session);
    }
}

/// A side-pane Terminal tab: its controls and the shell's grid.
pub(crate) fn tab(ui: &mut egui::Ui, app: &mut HirdApp, session: u64) {
    let p = app.p;
    let Some(s) = app.browsers.terms.get(session) else {
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), row::ONE), egui::Sense::hover());
        let label = ux_side::galley(ui, pane_view::TERMINAL_ENDED, ux::font(text::UI), p.text2);
        let text = ux_side::put(ui.painter(), label, rect.left() + space::L, rect.top(), row::ONE, p.text2);
        ux_side::record_visible(ui, "terminal.empty", crate::anchors::Anchor { visual: rect, hit: None, text: Some(text) });
        return;
    };
    let label = pane_view::terminal_location(&s.shell_name(), s.folder());
    let exited = !s.live();
    let searching = s.search.is_some();
    let mut action = None;
    let (_, mut rest) = crate::preview_ui::toolbar(ui, &p, |ui| {
        let controls = if exited { 3. } else { 2. };
        let w = (ui.available_width() - controls * (row::ICON_HIT + space::XS)).max(0.);
        let g = ux_side::elided(ui, &label, &ux::font(text::CAPTION), p.text2, w);
        let (r, hover) = ui.allocate_exact_size(vec2(w, row::ONE), egui::Sense::hover());
        let text = ux_side::put(ui.painter(), g, r.left(), r.top(), row::ONE, p.text2);
        hover.on_hover_text(&label);
        ux_side::record_visible(ui, "terminal.location", crate::anchors::Anchor { visual: r, hit: None, text: Some(text) });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            use crate::preview_ui::pane_tool;
            if exited && pane_tool(ui, &p, Tool::TerminalRestart, true).clicked() {
                action = Some(MenuPick::Restart);
            }
            if pane_tool(ui, &p, Tool::TerminalClear, true).clicked() {
                action = Some(MenuPick::Clear);
            }
            if pane_tool(ui, &p, Tool::TerminalSearch, true).clicked() {
                action = Some(MenuPick::Search);
            }
        });
    });
    if searching {
        let search = Rect::from_min_size(rest.min, vec2(rest.width(), shell::TITLEBAR));
        rest.min.y = search.bottom();
        ui.scope_builder(egui::UiBuilder::new().max_rect(search.shrink2(vec2(space::S, 0.))), |ui| {
            search_field(ui, app, &p, session);
        });
    }
    session_view(ui, app, session, rest, None, false);
    if let Some(action) = action {
        menu_action(app, &ui.ctx().clone(), session, action);
    }
}

// ---- the panel under the composer (P338) ----------------------------------------------------

/// The terminal panel: the side pane's tab strip (every tab a terminal; + adds one with the
/// default shell; Maximise / Restore and Close panel at the right end), then the active
/// terminal.
pub(crate) fn panel(ui: &mut egui::Ui, app: &mut HirdApp, key: &ThreadKey, rect: Rect) {
    let p = app.p;
    let Some(panel) = app.browsers.terms.panel(key).cloned() else { return };
    let strip = Rect::from_min_size(rect.min, vec2(rect.width(), crate::preview_ui::STRIP_H));
    let infos: Vec<_> = panel.tabs.iter().map(|id| crate::preview_ui::terminal_info(app, crate::preview_ui::Entry::Tab(*id), *id)).collect();
    let max = panel.maximised;
    use hird_core::pane_view::{TabScope, TabStripView};
    let close_hover = {
        let keys = app.ui.bindings.label(hird_core::commands::Cmd::ToggleTerminalPanel);
        let (_, label, _) = Tool::CloseTerminalPanel.view();
        if keys.is_empty() { label.to_owned() } else { format!("{label} ({keys})") }
    };
    let right = [(Tool::CloseTerminalPanel, Some(close_hover.as_str()), true),
        (if max { Tool::RestoreTerminalPanel } else { Tool::MaximiseTerminalPanel }, None, true)];
    let view = TabStripView { scope: TabScope::Terminal, tabs: infos, active: crate::preview_ui::Entry::Tab(panel.active) };
    let mut renaming = app.browsers.terms.renaming.take();
    let rename_entry = renaming.as_ref().filter(|r| panel.tabs.contains(&r.session)).map(|r| crate::preview_ui::Entry::Tab(r.session));
    let out = ui
        .scope_builder(egui::UiBuilder::new().id_salt(("terminal-panel-strip", key)).max_rect(strip), |ui| {
            ui.set_clip_rect(strip.expand2(vec2(0., 1.)));
            crate::preview_ui::tab_strip(ui, &p, strip, &view, None, &right, Tool::NewTerminal, &|_| None, rename_entry.zip(renaming.as_mut()))
        })
        .inner;
    app.browsers.terms.renaming = renaming;
    if let Some(crate::preview_ui::Entry::Tab(id)) = out.rename {
        app.browsers.terms.begin_rename(id);
    }
    match out.rename_done {
        Some(true) => app.browsers.terms.commit_rename(&mut app.client),
        Some(false) => app.browsers.terms.cancel_rename(),
        None => {}
    }
    let mut new_shell: Option<Option<hird_protocol::TerminalShell>> = None;
    if out.plus.clicked() {
        new_shell = Some(None);
    }
    if let Some((crate::preview_ui::Entry::Tab(tab), resp)) = &out.context {
        let shells = match app.browsers.terms.shells(&mut app.client, &key.target) {
            crate::terminal::Shells::Ready(list) => list.as_slice(),
            _ => &[],
        };
        match crate::preview_ui::terminal_tab_menu(ui, &p, resp, Some(shells)) {
            Some(pane_view::TerminalTabChoice::Rename) => app.browsers.terms.begin_rename(*tab),
            Some(pane_view::TerminalTabChoice::New(shell)) => new_shell = Some(Some(shell)),
            Some(pane_view::TerminalTabChoice::Close) => {
                app.browsers.terms.close(&mut app.client, *tab);
                forget(ui.ctx(), *tab);
            }
            None => {}
        }
    }
    if let Some(id) = out.close {
        app.browsers.terms.close(&mut app.client, id);
        forget(ui.ctx(), id);
        if !app.browsers.terms.panel_open(key) {
            app.browsers.terms.focus_composer = true;
        }
    } else if let Some(crate::preview_ui::Entry::Tab(id)) = out.select {
        app.browsers.terms.panel_select(key, id);
    }
    match out.right {
        Some(0) => {
            let _ = app.browsers.terms.toggle_panel(&app.client, key);
        }
        Some(1) => app.browsers.terms.panel_maximise(key),
        _ => {}
    }
    if let Some(shell) = new_shell
        && let Err(e) = app.browsers.terms.panel_new(&app.client, key, shell)
    {
        app.browsers.notice = Some(e);
    }
    let Some(active) = app.browsers.terms.panel(key).filter(|p| p.open).map(|p| p.active) else { return };
    let below = Rect::from_min_max(pos2(rect.left(), strip.bottom()), rect.max);
    ui.scope_builder(egui::UiBuilder::new().id_salt(("terminal-panel", key, active)).max_rect(below), |ui| {
        ui.set_clip_rect(below);
        session_view(ui, app, active, below, Some(key), true);
    });
}

/// The panel's height in a chat column of `column` points (the divider's share, clamped).
pub(crate) fn panel_height(share: f32, column: f32, composer: f32) -> f32 {
    let max = (column - composer - pane::TERMINAL_TRANSCRIPT_MIN).max(pane::TERMINAL_PANEL_MIN);
    (share * column).clamp(pane::TERMINAL_PANEL_MIN, max)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    const AREA: Rect = Rect { min: Pos2 { x: 0., y: 0. }, max: Pos2 { x: 1100., y: 700. } };

    struct Rig {
        ctx: egui::Context,
        app: HirdApp,
        id: u64,
    }

    impl Rig {
        fn new() -> Self {
            let ctx = egui::Context::default();
            let mut app = crate::app::tests::demo_app(&ctx);
            let key = hird_core::demo::threads::orchestrator();
            let id = app.browsers.terms.insert(&key, None, "/work".into());
            app.browsers.terms.detach_demo(id);
            let mut rig = Self { ctx, app, id };
            // Fonts and layout settle; the first frame sizes the grid, which the terminal's
            // own thread applies, so a second frame draws the settled grid.
            rig.frame();
            rig.frame();
            rig
        }

        /// Waits until the terminal's thread has parsed everything fed to it and applied any
        /// resize, so a test frame never races it (CI machines are slower than a laptop).
        fn settle(&mut self) {
            let deadline = Instant::now() + Duration::from_secs(5);
            while !self.session().term.idle() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(1));
            }
        }

        /// One frame: run the grid, then tessellate (what a real frame costs on the CPU).
        /// Returns the meshes painted and the time it took.
        fn frame(&mut self) -> (usize, Duration) {
            self.settle();
            let start = Instant::now();
            let id = self.id;
            let app = &mut self.app;
            let mut out = self.ctx.run_ui(
                egui::RawInput { screen_rect: Some(AREA), ..Default::default() },
                |ui| grid(ui, app, id, AREA, None),
            );
            let meshes = out.shapes.iter().filter(|s| matches!(s.shape, egui::Shape::Mesh(_))).count();
            let ppp = out.pixels_per_point;
            let _ = self.ctx.tessellate(std::mem::take(&mut out.shapes), ppp);
            out.textures_delta.clear();
            (meshes, start.elapsed())
        }

        fn session(&mut self) -> &mut crate::terminal::Session {
            self.app.browsers.terms.get_mut(self.id).unwrap()
        }

        fn stats(&self) -> (u64, u64) {
            let r = renderer(&self.ctx);
            let r = r.lock().unwrap();
            (r.rows_built, r.assembled)
        }
    }

    /// The multi-line paste question on the dialog host, by keyboard: it opens on Cancel, Enter
    /// on Paste does nothing, Space on "Don't ask again" ticks it, Space on Paste pastes and
    /// turns the question off.
    #[test]
    fn the_paste_question_opens_on_cancel_and_pastes_only_explicitly() {
        let mut rig = Rig::new();
        rig.session().paste_confirm = Some("ls\nrm -rf build\n".into());
        let key = |k: egui::Key, modifiers: egui::Modifiers| egui::Event::Key { key: k, physical_key: None, pressed: true, repeat: false, modifiers };
        let mut pass = |rig: &mut Rig, events: Vec<egui::Event>| {
            let id = rig.id;
            let app = &mut rig.app;
            rig.ctx
                .run_ui(egui::RawInput { screen_rect: Some(AREA), events, ..Default::default() }, |ui| {
                    paste_question(ui.ctx(), app, id);
                    crate::ux_dialog::end_pass(ui.ctx());
                })
                .textures_delta
                .clear();
        };
        let at = |rig: &Rig, part: &str| rig.ctx.memory(|m| m.focused()) == Some(egui::Id::unique(("ux-dialog", "paste")).with(part));
        pass(&mut rig, vec![]);
        pass(&mut rig, vec![]);
        assert!(at(&rig, "action.cancel"), "it opens on Cancel");
        pass(&mut rig, vec![key(egui::Key::Tab, egui::Modifiers::SHIFT)]);
        assert!(at(&rig, "action.paste"));
        pass(&mut rig, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
        assert!(rig.session().paste_confirm.is_some(), "Enter does not paste");
        pass(&mut rig, vec![key(egui::Key::Tab, egui::Modifiers::SHIFT)]);
        pass(&mut rig, vec![key(egui::Key::Space, egui::Modifiers::NONE)]);
        pass(&mut rig, vec![key(egui::Key::Tab, egui::Modifiers::NONE)]);
        assert!(at(&rig, "action.paste"));
        pass(&mut rig, vec![key(egui::Key::Space, egui::Modifiers::NONE)]);
        assert!(rig.session().paste_confirm.is_none(), "Space on Paste pastes");
        assert!(!rig.app.ui.terminal.confirm_multiline_paste, "and Don't ask again turned the question off");
    }

    #[test]
    fn pane_terminal_panel_keys_select_rename_close_and_resize_tabs() {
        let mut rig = Rig::new();
        let first = rig.id;
        let thread = rig.session().key.clone();
        let second = rig.app.browsers.terms.insert(&thread, None, "/another".into());
        rig.app.browsers.terms.detach_demo(second);
        rig.app.browsers.terms.panels.insert(thread.clone(), crate::terminal::Panel {
            tabs: vec![first, second], active: first, open: true, maximised: false,
        });
        let ctx = rig.ctx.clone();
        let button = |id| ("tab", crate::preview_ui::Entry::Tab(id));
        let frame = |rig: &mut Rig, events, focus: Option<egui::Id>| -> egui::Id {
            let mut id = egui::Id::NULL;
            let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(AREA), events, ..Default::default() }, |ui| {
                id = ui.scope_id().with(egui::IdSalt::new(("terminal-panel-strip", &thread)));
                if let Some(focus) = focus {
                    ui.memory_mut(|m| m.request_focus(focus));
                }
                ux_side::note_input(ui.ctx());
                if rig.app.browsers.terms.panel_open(&thread) {
                    panel(ui, &mut rig.app, &thread, AREA);
                }
            });
            out.textures_delta.clear();
            id
        };
        let key = |key| [true, false].into_iter().map(|pressed| egui::Event::Key {
            key, physical_key: None, pressed, repeat: false, modifiers: egui::Modifiers::NONE,
        }).collect();
        let scope = frame(&mut rig, vec![], None);
        let first_button = scope.with(button(first));
        let second_button = scope.with(button(second));

        frame(&mut rig, key(egui::Key::ArrowRight), Some(first_button));
        assert_eq!(rig.app.browsers.terms.panels[&thread].active, first);
        assert!(ctx.memory(|m| m.has_focus(second_button)));
        frame(&mut rig, key(egui::Key::Enter), None);
        assert_eq!(rig.app.browsers.terms.panels[&thread].active, second);

        assert!(rig.app.browsers.terms.get(second).unwrap().name.is_none());
        frame(&mut rig, key(egui::Key::F2), Some(second_button));
        assert_eq!(rig.app.browsers.terms.renaming.as_ref().unwrap().session, second);
        frame(&mut rig, vec![], None);
        frame(&mut rig, vec![egui::Event::Text("cancelled name".into())], None);
        frame(&mut rig, key(egui::Key::Escape), None);
        assert!(rig.app.browsers.terms.renaming.is_none());
        assert!(rig.app.browsers.terms.get(second).unwrap().name.is_none());
        assert!(ctx.memory(|m| m.has_focus(second_button)));

        frame(&mut rig, key(egui::Key::F2), None);
        frame(&mut rig, vec![], None);
        frame(&mut rig, vec![egui::Event::Text("build watch".into())], None);
        frame(&mut rig, key(egui::Key::Enter), None);
        assert_eq!(rig.app.browsers.terms.get(second).unwrap().name.as_deref(), Some("build watch"));

        let maximise = scope.with(Tool::MaximiseTerminalPanel.view().0);
        assert!(!rig.app.browsers.terms.panels[&thread].maximised);
        frame(&mut rig, key(egui::Key::Enter), Some(maximise));
        assert!(rig.app.browsers.terms.panels[&thread].maximised);
        frame(&mut rig, key(egui::Key::Enter), Some(maximise));
        assert!(!rig.app.browsers.terms.panels[&thread].maximised);

        assert!(rig.app.browsers.terms.get(second).is_some());
        frame(&mut rig, key(egui::Key::Enter), Some(second_button.with("close")));
        assert!(rig.app.browsers.terms.get(second).is_none());
        assert_eq!(rig.app.browsers.terms.panels[&thread].active, first);
        assert!(rig.app.browsers.terms.panel_open(&thread));
        frame(&mut rig, key(egui::Key::Enter), Some(scope.with(Tool::CloseTerminalPanel.view().0)));
        assert!(!rig.app.browsers.terms.panel_open(&thread));
        assert!(rig.app.browsers.terms.get(first).is_some(), "hiding a panel leaves its terminal running");
    }

    #[test]
    fn pane_terminal_search_keyboard_changes_match_direction_and_restores_grid_focus() {
        let mut rig = Rig::new();
        rig.session().term.feed(b"alpha a\r\nalpha b\r\nalpha c\r\n$ ");
        rig.settle();
        let id = rig.id;
        let ctx = rig.ctx.clone();
        let key = |key, modifiers| [true, false].into_iter().map(|pressed| egui::Event::Key {
            key, physical_key: None, pressed, repeat: false, modifiers,
        }).collect();
        let frame = |rig: &mut Rig, events| {
            rig.settle();
            let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(AREA), events, ..Default::default() }, |ui| {
                ux_side::note_input(ui.ctx());
                session_view(ui, &mut rig.app, id, AREA, None, true);
            });
            out.textures_delta.clear();
        };
        ctx.memory_mut(|m| m.request_focus(widget_id(id)));
        assert!(rig.session().search.is_none());
        frame(&mut rig, key(egui::Key::F, egui::Modifiers::CTRL | egui::Modifiers::SHIFT));
        assert_eq!(rig.session().search.as_deref(), Some(""));
        frame(&mut rig, vec![egui::Event::Text("alpha".to_owned())]);
        assert_eq!(rig.session().search.as_deref(), Some("alpha"));
        frame(&mut rig, vec![]);
        let current = rig.session().frame.search.as_ref().unwrap().focused.expect("one of three matches");
        frame(&mut rig, key(egui::Key::Enter, egui::Modifiers::NONE));
        frame(&mut rig, vec![]);
        let older = rig.session().frame.search.as_ref().unwrap().focused.expect("another match");
        assert_ne!(current, older);
        frame(&mut rig, key(egui::Key::Enter, egui::Modifiers::SHIFT));
        frame(&mut rig, vec![]);
        assert_eq!(rig.session().frame.search.as_ref().unwrap().focused, Some(current));
        frame(&mut rig, key(egui::Key::Escape, egui::Modifiers::NONE));
        assert!(rig.session().search.is_none());
        frame(&mut rig, vec![]);
        assert!(ctx.memory(|m| m.has_focus(widget_id(id))));
    }

    #[test]
    fn the_grid_is_one_mesh_and_only_damaged_rows_are_rebuilt() {
        let mut rig = Rig::new();
        rig.session().term.feed(b"$ echo hi\r\nhi\r\n$ ");
        let (meshes, _) = rig.frame();
        assert_eq!(meshes, 1, "one mesh for the whole grid");
        let (built, assembled) = rig.stats();
        // Nothing changed: nothing rebuilt, the assembled mesh reused.
        rig.frame();
        assert_eq!(rig.stats(), (built, assembled));
        // A keystroke's echo rebuilds its one row.
        rig.session().term.feed(b"l");
        rig.frame();
        assert_eq!(rig.stats().0, built + 1);
        // Switching between two dark palettes invalidates already painted glyphs.
        rig.app.p.text = Color32::from_rgb(121, 222, 113);
        rig.frame();
        assert!(rig.stats().0 > built + 1);
    }

    #[test]
    fn an_echo_is_on_screen_in_the_frame_after_its_bytes() {
        let mut rig = Rig::new();
        rig.session().term.feed(b"$ ");
        rig.frame();
        let start = Instant::now();
        rig.session().term.feed(b"x");
        rig.frame();
        let elapsed = start.elapsed();
        let row = rig.session().frame.lines[0].text();
        assert_eq!(row.trim_end(), "$ x", "drawn in the very next frame");
        eprintln!("bytes → painted mesh: {elapsed:?}");
    }

    #[test]
    fn the_grid_fits_the_area_and_tells_the_session() {
        let mut rig = Rig::new();
        rig.frame();
        let (cols, rows) = rig.session().size().unwrap();
        let m = renderer(&rig.ctx).lock().unwrap().atlas.metrics.unwrap();
        assert_eq!(u32::from(cols), ((AREA.width() - 2. * PAD.x) / m.cw).floor() as u32);
        assert_eq!(u32::from(rows), ((AREA.height() - 2. * PAD.y) / m.rh).floor() as u32);
        assert_eq!((rig.session().frame.cols, rig.session().frame.rows), (usize::from(cols), usize::from(rows)));
    }

    #[test]
    fn box_drawing_is_shapes_not_glyphs() {
        let mut m = egui::Mesh::default();
        let metrics = Metrics { cw: 8., rh: 16., ppp: 1., base: 12., px: 1. };
        let cell = Rect::from_min_size(Pos2::ZERO, vec2(8., 16.));
        for c in ['─', '│', '┼', '╔', '╬', '╭', '█', '▀', '░', '\u{E0B0}', '┄'] {
            let before = m.vertices.len();
            assert!(special(&mut m, c, cell, Color32::WHITE, Color32::BLACK, &metrics), "{c}");
            assert!(m.vertices.len() > before, "{c} drew something");
            assert!(m.vertices[before..].iter().all(|v| v.uv == egui::epaint::WHITE_UV), "{c} is untextured");
        }
        assert!(!special(&mut m, 'a', cell, Color32::WHITE, Color32::BLACK, &metrics));
        // A horizontal line spans the cell exactly, so neighbours join.
        let mut h = egui::Mesh::default();
        special(&mut h, '─', cell, Color32::WHITE, Color32::BLACK, &metrics);
        let xs: Vec<f32> = h.vertices.iter().map(|v| v.pos.x).collect();
        assert_eq!(xs.iter().copied().fold(f32::MAX, f32::min), 0.);
        assert_eq!(xs.iter().copied().fold(f32::MIN, f32::max), 8.);
    }

    fn cpu_seconds() -> f64 {
        // utime + stime of this process, in clock ticks (Linux).
        let stat = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
        let after = stat.rsplit_once(')').map_or("", |(_, r)| r);
        let f: Vec<&str> = after.split_whitespace().collect();
        let ticks = |i: usize| f.get(i).and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.);
        (ticks(11) + ticks(12)) / 100.
    }

    /// 100 MB streamed through the emulator and the renderer at 1 Gbit/s (`cat` of a big file
    /// over a fast link), one frame per 16 ms of link time: frame times and CPU.
    /// `cargo test -p hird-app --release --lib terminal_ui::tests::flood -- --ignored --nocapture`
    #[test]
    #[ignore = "benchmark"]
    fn flood() {
        let mut rig = Rig::new();
        let mut line = Vec::new();
        for i in 0..4000 {
            line.extend_from_slice(format!("\x1b[3{}m{i:>6}\x1b[0m src/session.rs:{i}: \x1b[1mwarning\x1b[0m: unused variable `idle` ── consider `_idle` ──────────\r\n", i % 8).as_bytes());
        }
        let total = 100usize << 20;
        let per_frame = 2 * 1024 * 1024; // 125 MB/s × 16 ms
        let mut sent = 0;
        let mut times = Vec::new();
        let cpu0 = cpu_seconds();
        let wall = Instant::now();
        while sent < total {
            let mut budget = per_frame.min(total - sent);
            // Arrives in 16 KiB pieces, as the target flushes them.
            while budget > 0 {
                let off = sent % line.len();
                let n = (line.len() - off).min(16 * 1024).min(budget);
                rig.session().term.feed(&line[off..off + n]);
                sent += n;
                budget -= n;
            }
            let (_, t) = rig.frame();
            times.push(t);
        }
        while !rig.session().term.idle() {
            let (_, t) = rig.frame();
            times.push(t);
        }
        let wall = wall.elapsed().as_secs_f64();
        let cpu = cpu_seconds() - cpu0;
        times.sort();
        let pct = |p: f64| times[((times.len() - 1) as f64 * p) as usize];
        eprintln!(
            "flood: {} MB in {wall:.2} s ({:.0} MB/s), {} frames; frame time p50 {:?}, p99 {:?}, max {:?}; CPU {cpu:.2} s ({:.0} % of one core)",
            total >> 20,
            (total >> 20) as f64 / wall,
            times.len(),
            pct(0.5),
            pct(0.99),
            times.last().unwrap(),
            cpu / wall * 100.
        );
        assert!(*times.last().unwrap() < Duration::from_millis(16), "every frame under 16 ms");
        // Typing while idle: bytes to painted mesh.
        let mut worst = Duration::ZERO;
        for _ in 0..200 {
            let start = Instant::now();
            rig.session().term.feed(b"k");
            rig.frame();
            worst = worst.max(start.elapsed());
        }
        eprintln!("typing: echo bytes → painted and tessellated, worst of 200: {worst:?}");
    }
}

#[cfg(test)]
mod focus_tests {
    use super::*;

    #[test]
    fn a_requested_focus_sticks() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let key = hird_core::demo::threads::orchestrator();
        let id = app.browsers.terms.insert(&key, None, "/work".into());
        app.browsers.terms.detach_demo(id);
        let area = Rect::from_min_size(Pos2::ZERO, vec2(600., 400.));
        for i in 0..5 {
            let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(area), ..Default::default() }, |ui| grid(ui, &mut app, id, area, None));
            out.textures_delta.clear();
            eprintln!("frame {i}: focused {}", ctx.memory(|m| m.has_focus(widget_id(id))));
        }
        assert!(ctx.memory(|m| m.has_focus(widget_id(id))));
    }
}
