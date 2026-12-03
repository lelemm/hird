//! Marks and small icons, drawn with strokes so they stay crisp at any scale and are
//! recognisable in greyscale: state is a shape (and a word beside it), never a colour alone.

use std::f32::consts::TAU;

use egui::{self, Color32, Painter, Pos2, Rect, Shape, Stroke, Vec2, pos2, vec2};
use yaac_core::attention::Mark;
use yaac_core::controls::Speed;

use crate::theme::Palette;

/// Icons are drawn at Material Design's high-emphasis opacity (87%), never fully opaque —
/// the owner's choice, for every icon, mark and logo.
use yaac_core::design::drawn::spinner as spin;

pub(crate) const ICON_OPACITY: f32 = 0.87;

/// The painter an icon draws with: [`ICON_OPACITY`] applied once (an icon drawn by another
/// icon, or on an already faded painter, is not faded twice).
pub(crate) fn soft(p: &Painter) -> Painter {
    let mut q = p.clone();
    if q.opacity() >= 1.0 {
        q.multiply_opacity(ICON_OPACITY);
    }
    q
}

fn stroke(c: Color32, w: f32) -> Stroke {
    Stroke::new(w, c)
}

/// A state mark centred at `c`, `d` across.
pub(crate) fn mark(p: &Painter, c: Pos2, d: f32, m: Mark, pal: &Palette) {
    mark_with_speed(p, c, d, m, Speed::Standard, pal);
}

/// A thread's mark: as [`mark`], and a running turn in fast mode (D125) spins yellow and a
/// little faster.
pub(crate) fn thread_mark(p: &Painter, c: Pos2, d: f32, display: &yaac_core::attention::ThreadDisplay, pal: &Palette) {
    mark_running_speed(p, c, d, display.mark, display.fast, display.ultrafast, pal);
}

pub(crate) fn mark_running_speed(p: &Painter, c: Pos2, d: f32, m: Mark, fast: bool, ultrafast: bool, pal: &Palette) {
    let speed = if ultrafast { Speed::Ultrafast } else if fast { Speed::Fast } else { Speed::Standard };
    mark_with_speed(p, c, d, m, speed, pal);
}

fn mark_with_speed(p: &Painter, c: Pos2, d: f32, m: Mark, speed: Speed, pal: &Palette) {
    let p = &soft(p);
    if m == Mark::Running {
        match speed {
            Speed::Ultrafast => return spinner_turning(p, c, d, pal.ultrafast, f64::from(spin::PERIOD_ULTRAFAST)),
            Speed::Fast => return spinner_turning(p, c, d, pal.fast, SPINNER_TURN_FAST),
            Speed::Standard => {}
        }
    }
    let col = pal.mark(m);
    let r = d * 0.45;
    let w = (d * 0.11).max(1.3);
    // The symbol alone, in its colour — no circle around it (owner, D122). Idle, offline and
    // off draw nothing: the row's dimming and its words carry those.
    match m {
        Mark::Running => spinner(p, c, d, col),
        Mark::NeedsYou => exclaim(p, c, d, col),
        Mark::Paused => {
            let h = r * 0.8;
            for dx in [-r * 0.38, r * 0.38] {
                p.rect_filled(Rect::from_center_size(pos2(c.x + dx, c.y), vec2(w * 2.0, h * 2.0)), w * 0.6, col);
            }
        }
        Mark::Waiting => hourglass(p, c, d, col),
        // Waiting on its background processes (P439): the terminal prompt, `>_`.
        Mark::Background => prompt(p, c, d * 0.95, col),
        Mark::Done => {
            let s = r * 0.9;
            p.line(vec![pos2(c.x - s, c.y + s * 0.05), pos2(c.x - s * 0.25, c.y + s * 0.75), pos2(c.x + s, c.y - s * 0.7)], stroke(col, w * 1.6));
        }
        Mark::Failed => {
            let s = r * 0.75;
            p.line_segment([pos2(c.x - s, c.y - s), pos2(c.x + s, c.y + s)], stroke(col, w * 1.6));
            p.line_segment([pos2(c.x - s, c.y + s), pos2(c.x + s, c.y - s)], stroke(col, w * 1.6));
        }
        Mark::Idle | Mark::Offline | Mark::Off => {}
    }
}

/// A visible spinner redraws at about 30 frames a second.
const SPINNER_FRAME: std::time::Duration = std::time::Duration::from_millis(33);

/// Seconds per turn: slow and calm, but visibly moving.
const SPINNER_TURN: f64 = spin::PERIOD as f64;

/// Seconds per turn of a running turn in fast mode (D125): a little quicker.
pub(crate) const SPINNER_TURN_FAST: f64 = spin::PERIOD_FAST as f64;

/// Tray visibility is tracked by YAAC. The viewport reports minimization and occlusion.
pub(crate) fn set_spinner_window_hidden(ctx: &egui::Context, hidden: bool) {
    ctx.data_mut(|data| data.insert_temp(spinner_visibility_id(), hidden));
}

fn spinner_visibility_id() -> egui::Id {
    egui::Id::unique("spinner-window-hidden")
}

fn spinner_window_visible(viewport: &egui::ViewportInfo, tray_hidden: bool) -> bool {
    !tray_hidden && viewport.visible() != Some(false)
}

/// Running: a three-quarter arc turning once every [`SPINNER_TURN`] seconds. Drawing it asks for the next frame, so
/// the window repaints only while a running mark is actually painted.
pub(crate) fn spinner(p: &Painter, c: Pos2, d: f32, col: Color32) {
    spinner_turning(p, c, d, col, SPINNER_TURN);
}

/// The spinner, turning once every `turn` seconds.
pub(crate) fn spinner_turning(p: &Painter, c: Pos2, d: f32, col: Color32, turn: f64) {
    let p = &soft(p);
    let r = d * spin::RADIUS;
    let w = (d * spin::STROKE).max(spin::STROKE_MIN);
    let ctx = p.ctx();
    let tray_hidden = ctx.data(|data| data.get_temp(spinner_visibility_id())).unwrap_or(false);
    let (t, window_visible) = ctx.input(|i| (i.time, spinner_window_visible(i.viewport(), tray_hidden)));
    #[allow(clippy::cast_possible_truncation, reason = "a phase in 0..1")]
    let start = ((t / turn).fract() as f32) * TAU;
    let n = 24;
    let pts: Vec<Pos2> = (0..=n)
        .map(|i| {
            let a = start + (i as f32 / n as f32) * TAU * spin::ARC;
            pos2(c.x + r * a.cos(), c.y + r * a.sin())
        })
        .collect();
    p.add(Shape::line(pts, Stroke::new(w, col)));
    let bounds = Rect::from_center_size(c, Vec2::splat(2.0 * r + w));
    if window_visible && p.is_visible() && p.clip_rect().intersects(bounds) {
        ctx.request_repaint_after(SPINNER_FRAME);
    }
}

/// Waiting: an hourglass, the symbol alone.
pub(crate) fn hourglass(p: &Painter, c: Pos2, d: f32, col: Color32) {
    let p = &soft(p);
    let r = d * 0.45;
    let w = (d * 0.1).max(1.3);
    let (x0, x1, y0, y1) = (c.x - r * 0.62, c.x + r * 0.62, c.y - r * 0.9, c.y + r * 0.9);
    p.line_segment([pos2(x0 - w * 0.3, y0), pos2(x1 + w * 0.3, y0)], stroke(col, w * 1.2));
    p.line_segment([pos2(x0 - w * 0.3, y1), pos2(x1 + w * 0.3, y1)], stroke(col, w * 1.2));
    p.line(vec![pos2(x0, y0), pos2(c.x, c.y), pos2(x1, y1)], stroke(col, w));
    p.line(vec![pos2(x1, y0), pos2(c.x, c.y), pos2(x0, y1)], stroke(col, w));
    p.add(Shape::convex_polygon(vec![pos2(x0 + r * 0.15, y1 - w * 0.6), pos2(x1 - r * 0.15, y1 - w * 0.6), pos2(c.x, c.y + r * 0.35)], col, Stroke::NONE));
}

/// The needs-you mark (D113): the exclamation symbol alone, in `col` (the failed colour) —
/// a bar tapering towards its foot, and a dot. No disc behind it.
pub(crate) fn exclaim(p: &Painter, c: Pos2, d: f32, col: Color32) {
    let p = &soft(p);
    let h = d * 0.86;
    let top = c.y - h / 2.0;
    let wt = (d * 0.2).max(2.2);
    let wb = wt * 0.6;
    let bar_bottom = top + h * 0.62;
    p.circle_filled(pos2(c.x, top + wt / 2.0), wt / 2.0, col);
    p.add(egui::Shape::convex_polygon(
        vec![pos2(c.x - wt / 2.0, top + wt / 2.0), pos2(c.x + wt / 2.0, top + wt / 2.0), pos2(c.x + wb / 2.0, bar_bottom), pos2(c.x - wb / 2.0, bar_bottom)],
        col,
        Stroke::NONE,
    ));
    p.circle_filled(pos2(c.x, bar_bottom), wb / 2.0, col);
    p.circle_filled(pos2(c.x, top + h - wt * 0.55), wt * 0.55, col);
}

/// The ordering control (D116): three bars of falling length beside a down arrow.
#[allow(dead_code, reason = "retired from the sidebar, strip, dock and title bar by the icon table; the other screens migrate scene by scene")]
pub(crate) fn order(p: &Painter, c: Pos2, d: f32, col: Color32) {
    let p = &soft(p);
    let s = Stroke::new(1.5, col);
    let x0 = c.x - d * 0.42;
    for (i, w) in [0.5_f32, 0.36, 0.22].iter().enumerate() {
        let y = c.y - d * 0.26 + i as f32 * d * 0.26;
        p.line_segment([pos2(x0, y), pos2(x0 + d * w, y)], s);
    }
    let ax = c.x + d * 0.3;
    p.line_segment([pos2(ax, c.y - d * 0.32), pos2(ax, c.y + d * 0.3)], s);
    p.line(vec![pos2(ax - d * 0.14, c.y + d * 0.15), pos2(ax, c.y + d * 0.3), pos2(ax + d * 0.14, c.y + d * 0.15)], s);
}

/// A calendar page: a rounded box, two rings at the top, a rule under the header.
pub(crate) fn calendar(p: &Painter, c: Pos2, d: f32, col: Color32) {
    let p = &soft(p);
    let s = Stroke::new((d * 0.09).max(1.2), col);
    let r = Rect::from_center_size(c + vec2(0.0, d * 0.04), vec2(d * 0.84, d * 0.74));
    p.rect_stroke(r, d * 0.12, s, egui::StrokeKind::Middle);
    p.hline(r.x_range(), r.top() + d * 0.22, s);
    for dx in [-0.2, 0.2] {
        let x = c.x + d * dx;
        p.line_segment([pos2(x, r.top() - d * 0.1), pos2(x, r.top() + d * 0.08)], s);
    }
}

/// Two opposed arrows (⇄): "in contact with" (D118).
#[allow(dead_code, reason = "retired from the sidebar, strip, dock and title bar by the icon table; the other screens migrate scene by scene")]
pub(crate) fn swap(p: &Painter, c: Pos2, d: f32, col: Color32) {
    let p = &soft(p);
    let s = Stroke::new((d * 0.1).max(1.2), col);
    let (l, r) = (c.x - d * 0.4, c.x + d * 0.4);
    let (y1, y2) = (c.y - d * 0.18, c.y + d * 0.18);
    let h = d * 0.16;
    p.line_segment([pos2(l, y1), pos2(r, y1)], s);
    p.line(vec![pos2(r - h, y1 - h), pos2(r, y1), pos2(r - h, y1 + h)], s);
    p.line_segment([pos2(l, y2), pos2(r, y2)], s);
    p.line(vec![pos2(l + h, y2 - h), pos2(l, y2), pos2(l + h, y2 + h)], s);
}

/// Refresh: an open circle with an arrowhead at its end (ask again).
pub(crate) fn refresh(p: &Painter, c: Pos2, d: f32, col: Color32) {
    let p = &soft(p);
    let r = d * 0.36;
    let s = Stroke::new((d * 0.1).max(1.2), col);
    // From the top right, counter-clockwise most of the way round, ending at the right; the
    // gap is between the two.
    let (start, sweep) = (-TAU * 0.2, TAU * 0.8);
    let n = 24;
    let pts: Vec<Pos2> = (0..=n)
        .map(|i| {
            let a = start - (i as f32 / n as f32) * sweep;
            pos2(c.x + r * a.cos(), c.y + r * a.sin())
        })
        .collect();
    p.add(Shape::line(pts, s));
    // The arrowhead at the end, pointing the way the arc travels.
    let end = start - sweep;
    let tip = pos2(c.x + r * end.cos(), c.y + r * end.sin());
    let dir = vec2(end.sin(), -end.cos());
    let side = vec2(-dir.y, dir.x);
    let h = d * 0.2;
    p.line(vec![tip - dir * h + side * h, tip, tip - dir * h - side * h], s);
}

/// The warning triangle with an exclamation mark.
pub(crate) fn warning(p: &Painter, c: Pos2, d: f32, col: Color32, ink: Color32) {
    let p = &soft(p);
    let h = d * 0.9;
    let top = pos2(c.x, c.y - h * 0.52);
    let l = pos2(c.x - h * 0.56, c.y + h * 0.44);
    let rr = pos2(c.x + h * 0.56, c.y + h * 0.44);
    p.add(Shape::convex_polygon(vec![top, rr, l], col, Stroke::new(1.0, col)));
    let w = (d * 0.1).max(1.2);
    p.line_segment([pos2(c.x, c.y - h * 0.18), pos2(c.x, c.y + h * 0.14)], stroke(ink, w));
    p.circle_filled(pos2(c.x, c.y + h * 0.29), w * 0.6, ink);
}

pub(crate) fn dashed_circle(p: &Painter, c: Pos2, r: f32, s: Stroke) {
    let p = &soft(p);
    let n = yaac_core::design::drawn::dashed_circle::DASHES;
    for i in 0..n {
        let a0 = i as f32 / n as f32 * TAU;
        let a1 = a0 + TAU / n as f32 * yaac_core::design::drawn::dashed_circle::DASH;
        let pts: Vec<Pos2> = (0..=4).map(|k| {
            let a = a0 + (a1 - a0) * k as f32 / 4.0;
            c + vec2(a.cos(), a.sin()) * r
        }).collect();
        p.line(pts, s);
    }
}


pub(crate) fn info(p: &Painter, c: Pos2, d: f32, col: Color32) {
    let p = &soft(p);
    let r = d * 0.45;
    let w = (d * 0.1).max(1.2);
    p.circle_stroke(c, r, stroke(col, w));
    p.line_segment([pos2(c.x, c.y - r * 0.05), pos2(c.x, c.y + r * 0.5)], stroke(col, w));
    p.circle_filled(pos2(c.x, c.y - r * 0.42), w * 0.7, col);
}

pub(crate) fn question(p: &Painter, c: Pos2, d: f32, col: Color32) {
    let p = &soft(p);
    let r = d * 0.45;
    let w = (d * 0.1).max(1.2);
    p.circle_stroke(c, r, stroke(col, w));
    let pts: Vec<Pos2> = (0..=8)
        .map(|k| {
            let a = -std::f32::consts::PI + k as f32 / 8.0 * (std::f32::consts::PI * 1.4);
            pos2(c.x + a.cos() * r * 0.35, c.y - r * 0.2 + a.sin() * r * 0.3)
        })
        .collect();
    p.line(pts, stroke(col, w));
    p.line_segment([pos2(c.x, c.y + r * 0.05), pos2(c.x, c.y + r * 0.25)], stroke(col, w));
    p.circle_filled(pos2(c.x, c.y + r * 0.55), w * 0.6, col);
}

/// Fast mode's lightning bolt (D125), `d` tall: filled when on, an outline when off — the
/// two read apart in greyscale; the colour is the caller's (the fast yellow when on).
pub(crate) fn bolt(p: &Painter, c: Pos2, d: f32, filled: bool, col: Color32) {
    let p = &soft(p);
    use yaac_core::design::drawn::bolt;
    // The six corners of the shared table, from the top.
    let pts: Vec<Pos2> = bolt::POINTS.iter().map(|&[x, y]| pos2(c.x + x * d, c.y + y * d)).collect();
    if filled {
        // A concave outline: filled as four triangles.
        let mut mesh = egui::Mesh::default();
        for q in &pts {
            mesh.colored_vertex(*q, col);
        }
        for [a, b, t] in [[0, 1, 5], [1, 2, 5], [5, 2, 4], [2, 3, 4]] {
            mesh.add_triangle(a, b, t);
        }
        p.add(Shape::mesh(mesh));
    } else {
        p.add(Shape::closed_line(pts, Stroke::new((d * bolt::STROKE).max(bolt::STROKE_MIN), col)));
    }
}

pub(crate) fn chevron(p: &Painter, c: Pos2, d: f32, open: bool, col: Color32) {
    let p = &soft(p);
    let s = d * 0.22;
    let w = (d * 0.09).max(1.2);
    let pts = if open {
        vec![pos2(c.x - s * 1.4, c.y - s * 0.6), pos2(c.x, c.y + s * 0.8), pos2(c.x + s * 1.4, c.y - s * 0.6)]
    } else {
        vec![pos2(c.x - s * 0.6, c.y - s * 1.4), pos2(c.x + s * 0.8, c.y), pos2(c.x - s * 0.6, c.y + s * 1.4)]
    };
    p.line(pts, stroke(col, w));
}

/// ↗: "spawned by an agent", "To".
pub(crate) fn arrow_out(p: &Painter, c: Pos2, d: f32, col: Color32) {
    let p = &soft(p);
    let s = d * 0.32;
    let w = (d * 0.09).max(1.3);
    p.line_segment([pos2(c.x - s, c.y + s), pos2(c.x + s, c.y - s)], stroke(col, w));
    p.line(vec![pos2(c.x - s * 0.1, c.y - s), pos2(c.x + s, c.y - s), pos2(c.x + s, c.y + s * 0.1)], stroke(col, w));
}

/// ↙: "From".
pub(crate) fn arrow_in(p: &Painter, c: Pos2, d: f32, col: Color32) {
    let p = &soft(p);
    let s = d * 0.32;
    let w = (d * 0.09).max(1.3);
    p.line_segment([pos2(c.x + s, c.y - s), pos2(c.x - s, c.y + s)], stroke(col, w));
    p.line(vec![pos2(c.x - s, c.y - s * 0.1), pos2(c.x - s, c.y + s), pos2(c.x + s * 0.1, c.y + s)], stroke(col, w));
}

pub(crate) fn lock(p: &Painter, c: Pos2, d: f32, col: Color32) {
    let p = &soft(p);
    let w = (d * 0.09).max(1.2);
    let body = Rect::from_center_size(pos2(c.x, c.y + d * 0.14), vec2(d * 0.62, d * 0.46));
    p.rect_stroke(body, 1.5, stroke(col, w), egui::StrokeKind::Middle);
    let r = d * 0.2;
    let top = pos2(c.x, body.top() - d * 0.02);
    let pts: Vec<Pos2> = (0..=10).map(|k| {
        let a = std::f32::consts::PI + k as f32 / 10.0 * std::f32::consts::PI;
        pos2(top.x + a.cos() * r, top.y + a.sin() * r * 1.2)
    }).collect();
    p.line(pts, stroke(col, w));
}

pub(crate) fn folder(p: &Painter, c: Pos2, d: f32, col: Color32) {
    let p = &soft(p);
    let w = (d * 0.08).max(1.1);
    let r = Rect::from_center_size(c + vec2(0.0, d * 0.05), vec2(d * 0.8, d * 0.55));
    p.line(
        vec![
            pos2(r.left(), r.top() - d * 0.08),
            pos2(r.left() + d * 0.28, r.top() - d * 0.08),
            pos2(r.left() + d * 0.36, r.top()),
            pos2(r.right(), r.top()),
            r.right_bottom(),
            r.left_bottom(),
            pos2(r.left(), r.top() - d * 0.08),
        ],
        stroke(col, w),
    );
}

pub(crate) fn person(p: &Painter, c: Pos2, d: f32, col: Color32) {
    let p = &soft(p);
    let w = (d * 0.08).max(1.2);
    p.circle_stroke(pos2(c.x, c.y - d * 0.15), d * 0.17, stroke(col, w));
    let pts: Vec<Pos2> = (0..=12).map(|k| {
        let a = std::f32::consts::PI + k as f32 / 12.0 * std::f32::consts::PI;
        pos2(c.x + a.cos() * d * 0.3, c.y + d * 0.35 + a.sin() * d * 0.28)
    }).collect();
    p.line(pts, stroke(col, w));
}

pub(crate) fn people(p: &Painter, c: Pos2, d: f32, col: Color32) {
    let p = &soft(p);
    person(p, c - vec2(d * 0.12, 0.0), d * 0.85, col);
    let w = (d * 0.07).max(1.1);
    p.circle_stroke(pos2(c.x + d * 0.22, c.y - d * 0.18), d * 0.12, stroke(col, w));
}


pub(crate) fn terminal(p: &Painter, c: Pos2, d: f32, col: Color32) {
    let p = &soft(p);
    let w = (d * 0.08).max(1.1);
    let r = Rect::from_center_size(c, vec2(d * 0.8, d * 0.62));
    p.rect_stroke(r, 2.0, stroke(col, w), egui::StrokeKind::Middle);
    let s = d * 0.12;
    let a = pos2(r.left() + d * 0.14, r.center().y - s);
    p.line(vec![a, pos2(a.x + s, a.y + s), pos2(a.x, a.y + 2.0 * s)], stroke(col, w));
    p.line_segment([pos2(c.x, r.center().y + s), pos2(c.x + d * 0.2, r.center().y + s)], stroke(col, w));
}

/// A shell prompt, `>_` (terminal tabs and the composer row's Terminal button). The same path
/// as WPF's: M2 4 L6 8 L2 12 M8 12 H14 in a 16 × 16 box.
pub(crate) fn prompt(p: &Painter, c: Pos2, d: f32, col: Color32) {
    let p = &soft(p);
    let w = (d * 0.09).max(1.2);
    let at = |x: f32, y: f32| pos2(c.x + (x - 8.0) * d / 16.0, c.y + (y - 8.0) * d / 16.0);
    p.line(vec![at(2.5, 4.0), at(6.5, 8.0), at(2.5, 12.0)], stroke(col, w));
    p.line_segment([at(8.0, 12.0), at(14.0, 12.0)], stroke(col, w));
}

/// Clear: an eraser over a baseline. M3 9.5 L8 4.5 L12.5 9 L8.5 13 H6.5 Z, M9 13 H14.
pub(crate) fn clear(p: &Painter, c: Pos2, d: f32, col: Color32) {
    let p = &soft(p);
    let w = (d * 0.08).max(1.1);
    let at = |x: f32, y: f32| pos2(c.x + (x - 8.0) * d / 16.0, c.y + (y - 8.0) * d / 16.0);
    p.add(egui::Shape::closed_line(vec![at(3.0, 9.5), at(8.0, 4.5), at(12.5, 9.0), at(8.5, 13.0), at(6.5, 13.0)], stroke(col, w)));
    p.line_segment([at(5.5, 7.0), at(10.5, 11.5)], stroke(col, w));
    p.line_segment([at(9.0, 13.0), at(14.0, 13.0)], stroke(col, w));
}

pub(crate) fn file(p: &Painter, c: Pos2, d: f32, col: Color32, broken: bool) {
    let p = &soft(p);
    let w = (d * 0.08).max(1.1);
    let r = Rect::from_center_size(c, vec2(d * 0.56, d * 0.74));
    let f = d * 0.18;
    p.line(
        vec![r.left_top(), pos2(r.right() - f, r.top()), pos2(r.right(), r.top() + f), r.right_bottom(), r.left_bottom(), r.left_top()],
        stroke(col, w),
    );
    if broken {
        p.line_segment([pos2(r.left() + d * 0.1, r.center().y - d * 0.1), pos2(r.right() - d * 0.1, r.center().y + d * 0.12)], stroke(col, w));
        p.line_segment([pos2(r.left() + d * 0.1, r.center().y + d * 0.12), pos2(r.right() - d * 0.1, r.center().y - d * 0.1)], stroke(col, w));
    }
}

pub(crate) fn image(p: &Painter, c: Pos2, d: f32, col: Color32) {
    let p = &soft(p);
    let w = (d * 0.08).max(1.1);
    let r = Rect::from_center_size(c, vec2(d * 0.8, d * 0.62));
    p.rect_stroke(r, 2.0, stroke(col, w), egui::StrokeKind::Middle);
    p.line(vec![pos2(r.left() + 2.0, r.bottom() - 2.0), pos2(c.x - d * 0.05, c.y), pos2(r.right() - 2.0, r.bottom() - 2.0)], stroke(col, w));
    p.circle_filled(pos2(r.right() - d * 0.18, r.top() + d * 0.16), d * 0.06, col);
}

#[allow(dead_code, reason = "retired from the sidebar, strip, dock and title bar by the icon table; the other screens migrate scene by scene")]
pub(crate) fn gear(p: &Painter, c: Pos2, d: f32, col: Color32) {
    let p = &soft(p);
    let w = (d * 0.09).max(1.2);
    p.circle_stroke(c, d * 0.16, stroke(col, w));
    let n = 8;
    let pts: Vec<Pos2> = (0..=n * 2).map(|i| {
        let a = i as f32 / (n * 2) as f32 * TAU;
        let r = if i % 2 == 0 { d * 0.42 } else { d * 0.32 };
        c + vec2(a.cos(), a.sin()) * r
    }).collect();
    p.line(pts, stroke(col, w));
}

pub(crate) fn search(p: &Painter, c: Pos2, d: f32, col: Color32) {
    let p = &soft(p);
    let w = (d * 0.09).max(1.2);
    let cc = c - vec2(d * 0.08, d * 0.08);
    p.circle_stroke(cc, d * 0.26, stroke(col, w));
    p.line_segment([cc + vec2(d * 0.19, d * 0.19), c + vec2(d * 0.36, d * 0.36)], stroke(col, w));
}





/// The Return key.
pub(crate) fn return_key(p: &Painter, c: Pos2, d: f32, col: Color32) {
    let p = &soft(p);
    let w = (d * 0.09).max(1.2);
    let s = d * 0.32;
    p.line(vec![pos2(c.x + s, c.y - s), pos2(c.x + s, c.y + s * 0.3), pos2(c.x - s, c.y + s * 0.3)], stroke(col, w));
    p.line(vec![pos2(c.x - s * 0.45, c.y - s * 0.2), pos2(c.x - s, c.y + s * 0.3), pos2(c.x - s * 0.45, c.y + s * 0.8)], stroke(col, w));
}

/// A git branch.
pub(crate) fn branch(p: &Painter, c: Pos2, d: f32, col: Color32) {
    let p = &soft(p);
    let w = (d * 0.09).max(1.1);
    let a = pos2(c.x - d * 0.18, c.y - d * 0.3);
    let b = pos2(c.x - d * 0.18, c.y + d * 0.3);
    let e = pos2(c.x + d * 0.22, c.y - d * 0.22);
    for q in [a, b, e] {
        p.circle_stroke(q, d * 0.09, stroke(col, w));
    }
    p.line_segment([a + vec2(0.0, d * 0.1), b - vec2(0.0, d * 0.1)], stroke(col, w));
    p.line(vec![e + vec2(0.0, d * 0.1), pos2(e.x, c.y), pos2(a.x, c.y + d * 0.16)], stroke(col, w));
}

/// Git change kinds: a small square with a plus, a dot, or a minus.
#[allow(dead_code, reason = "retired from the sidebar, strip, dock and title bar by the icon table; the other screens migrate scene by scene")]
pub(crate) fn git_square(p: &Painter, c: Pos2, d: f32, col: Color32, kind: char) {
    let p = &soft(p);
    let w = (d * 0.09).max(1.1);
    let r = Rect::from_center_size(c, Vec2::splat(d * 0.72));
    p.rect_stroke(r, 2.0, stroke(col, w), egui::StrokeKind::Middle);
    let s = d * 0.2;
    match kind {
        '+' => {
            p.line_segment([pos2(c.x - s, c.y), pos2(c.x + s, c.y)], stroke(col, w));
            p.line_segment([pos2(c.x, c.y - s), pos2(c.x, c.y + s)], stroke(col, w));
        }
        '-' => {
            p.line_segment([pos2(c.x - s, c.y), pos2(c.x + s, c.y)], stroke(col, w));
        }
        _ => {
            p.circle_filled(c, d * 0.1, col);
        }
    }
}

/// An arrow pointing up (or down).
pub(crate) fn arrow_vertical(p: &Painter, c: Pos2, d: f32, col: Color32, up: bool) {
    let p = &soft(p);
    let w = (d * 0.09).max(1.2);
    let s = d * 0.32;
    let dir = if up { -1.0 } else { 1.0 };
    p.line_segment([pos2(c.x, c.y - s * dir), pos2(c.x, c.y + s * dir)], stroke(col, w));
    p.line(vec![pos2(c.x - s * 0.7, c.y + s * dir * 0.2), pos2(c.x, c.y + s * dir), pos2(c.x + s * 0.7, c.y + s * dir * 0.2)], stroke(col, w));
}

/// An arrow pointing left.
pub(crate) fn arrow_left(p: &Painter, c: Pos2, d: f32, col: Color32) {
    let p = &soft(p);
    let w = (d * 0.09).max(1.2);
    let s = d * 0.32;
    p.line_segment([pos2(c.x - s, c.y), pos2(c.x + s, c.y)], stroke(col, w));
    p.line(vec![pos2(c.x - s * 0.2, c.y - s * 0.7), pos2(c.x - s, c.y), pos2(c.x - s * 0.2, c.y + s * 0.7)], stroke(col, w));
}

/// A fork: one stem splitting in two.
#[allow(dead_code, reason = "retired from the sidebar, strip, dock and title bar by the icon table; the other screens migrate scene by scene")]
pub(crate) fn fork(p: &Painter, c: Pos2, d: f32, col: Color32) {
    let p = &soft(p);
    let s = d * 0.36;
    let w = (d * 0.09).max(1.2);
    let base = pos2(c.x, c.y + s);
    let mid = pos2(c.x, c.y);
    p.line_segment([base, mid], stroke(col, w));
    p.line_segment([mid, pos2(c.x - s * 0.8, c.y - s)], stroke(col, w));
    p.line_segment([mid, pos2(c.x + s * 0.8, c.y - s)], stroke(col, w));
    for q in [base, pos2(c.x - s * 0.8, c.y - s), pos2(c.x + s * 0.8, c.y - s)] {
        p.circle_filled(q, w * 1.3, col);
    }
}

/// Copy: two overlapping sheets.
pub(crate) fn copy(p: &Painter, c: Pos2, d: f32, col: Color32) {
    let p = &soft(p);
    let w = (d * 0.09).max(1.1);
    let s = d * 0.5;
    let back = Rect::from_min_size(pos2(c.x - s * 0.75, c.y - s * 0.75), vec2(s, s));
    let front = Rect::from_min_size(pos2(c.x - s * 0.25, c.y - s * 0.25), vec2(s, s));
    p.line(vec![pos2(back.left(), back.bottom()), back.left_top(), pos2(back.right(), back.top())], stroke(col, w));
    p.rect_stroke(front, 1.5, stroke(col, w), egui::StrokeKind::Middle);
}

/// A check mark (done; "Copied").
pub(crate) fn check(p: &Painter, c: Pos2, d: f32, col: Color32) {
    let p = &soft(p);
    let w = (d * 0.1).max(1.3);
    let s = d * 0.36;
    p.line(vec![pos2(c.x - s, c.y), pos2(c.x - s * 0.3, c.y + s * 0.7), pos2(c.x + s, c.y - s * 0.6)], stroke(col, w));
}

/// Back (‹) and forward (›): a single chevron pointing left or right.
pub(crate) fn nav(p: &Painter, c: Pos2, d: f32, forward: bool, col: Color32) {
    let p = &soft(p);
    let w = (d * 0.1).max(1.4);
    let s = d * 0.22;
    let dir = if forward { 1.0 } else { -1.0 };
    p.line(vec![pos2(c.x - s * dir * 0.6, c.y - s * 1.4), pos2(c.x + s * dir * 0.8, c.y), pos2(c.x - s * dir * 0.6, c.y + s * 1.4)], stroke(col, w));
}

/// Plus: a new thread.
pub(crate) fn plus(p: &Painter, c: Pos2, d: f32, col: Color32) {
    let p = &soft(p);
    let w = (d * 0.1).max(1.4);
    let s = d * 0.34;
    p.line_segment([pos2(c.x - s, c.y), pos2(c.x + s, c.y)], stroke(col, w));
    p.line_segment([pos2(c.x, c.y - s), pos2(c.x, c.y + s)], stroke(col, w));
}

/// The sidebar toggle: a frame with a narrow left column.
#[allow(dead_code, reason = "retired from the sidebar, strip, dock and title bar by the icon table; the other screens migrate scene by scene")]
pub(crate) fn sidebar(p: &Painter, c: Pos2, d: f32, col: Color32) {
    let p = &soft(p);
    let w = (d * 0.08).max(1.2);
    let r = Rect::from_center_size(c, vec2(d * 0.8, d * 0.66));
    p.rect_stroke(r, 2.0, stroke(col, w), egui::StrokeKind::Middle);
    let x = r.left() + r.width() * 0.34;
    p.line_segment([pos2(x, r.top()), pos2(x, r.bottom())], stroke(col, w));
}

/// A paper clip: the attachment button. One wire: up the right side, round the top, down the
/// left side, round a smaller bottom, and up the middle.
pub(crate) fn paperclip(p: &Painter, c: Pos2, d: f32, col: Color32) {
    let p = &soft(p);
    use std::f32::consts::PI;
    let w = (d * 0.08).max(1.3);
    let arc = |cx: f32, cy: f32, r: f32, from: f32, to: f32| -> Vec<Pos2> {
        (0..=10).map(|i| {
            let a = from + (to - from) * i as f32 / 10.0;
            pos2(cx + r * a.cos(), cy + r * a.sin())
        }).collect()
    };
    let (top, bot) = (c.y - d * 0.42, c.y + d * 0.42);
    let r = d * 0.2;
    let rb = d * 0.12;
    let mut pts = vec![pos2(c.x + r, c.y + d * 0.1), pos2(c.x + r, top + r)];
    pts.extend(arc(c.x, top + r, r, 0.0, -PI));
    pts.push(pos2(c.x - r, bot - rb));
    pts.extend(arc(c.x - r + rb, bot - rb, rb, PI, 0.0));
    pts.push(pos2(c.x - r + 2.0 * rb, top + r + d * 0.08));
    p.line(pts, stroke(col, w));
}

/// Three dots in a row: more actions (a section header's menu, D138).
#[allow(dead_code, reason = "retired from the sidebar, strip, dock and title bar by the icon table; the other screens migrate scene by scene")]
pub(crate) fn dots(p: &Painter, c: Pos2, d: f32, col: Color32) {
    let p = &soft(p);
    let r = (d * 0.09).max(1.2);
    for i in [-1.0, 0.0, 1.0] {
        p.circle_filled(pos2(c.x + i * d * 0.3, c.y), r, col);
    }
}

/// A small cross: remove.
pub(crate) fn close(p: &Painter, c: Pos2, d: f32, col: Color32) {
    let p = &soft(p);
    let w = (d * 0.1).max(1.3);
    let s = d * 0.26;
    p.line_segment([pos2(c.x - s, c.y - s), pos2(c.x + s, c.y + s)], stroke(col, w));
    p.line_segment([pos2(c.x - s, c.y + s), pos2(c.x + s, c.y - s)], stroke(col, w));
}

/// Not allowed: a ring with a diagonal bar (a drop that is refused, D144).
pub(crate) fn blocked(p: &Painter, c: Pos2, d: f32, col: Color32) {
    let p = &soft(p);
    let w = (d * 0.1).max(1.3);
    let r = d * 0.38;
    p.circle_stroke(c, r, stroke(col, w));
    let s = r * std::f32::consts::FRAC_1_SQRT_2;
    p.line_segment([pos2(c.x - s, c.y - s), pos2(c.x + s, c.y + s)], stroke(col, w));
}

/// A connection: two nodes joined by a link; crossed out when there is none (the hub cannot
/// be reached).
#[allow(dead_code, reason = "retired from the sidebar, strip, dock and title bar by the icon table; the other screens migrate scene by scene")]
pub(crate) fn connection(p: &Painter, c: Pos2, d: f32, col: Color32, crossed: bool) {
    let p = &soft(p);
    let w = (d * 0.08).max(1.2);
    let a = pos2(c.x - d * 0.28, c.y + d * 0.18);
    let b = pos2(c.x + d * 0.28, c.y - d * 0.18);
    p.circle_stroke(a, d * 0.12, stroke(col, w));
    p.circle_stroke(b, d * 0.12, stroke(col, w));
    let v = (b - a).normalized() * d * 0.12;
    p.line_segment([a + v, b - v], stroke(col, w));
    if crossed {
        p.line_segment([pos2(c.x - d * 0.36, c.y - d * 0.36), pos2(c.x + d * 0.36, c.y + d * 0.36)], stroke(col, w));
    }
}

/// Minimize: a short horizontal bar.
#[allow(dead_code, reason = "retired from the sidebar, strip, dock and title bar by the icon table; the other screens migrate scene by scene")]
pub(crate) fn minimize(p: &Painter, c: Pos2, d: f32, col: Color32) {
    let p = &soft(p);
    let s = d * 0.32;
    p.line_segment([pos2(c.x - s, c.y), pos2(c.x + s, c.y)], stroke(col, (d * 0.08).max(1.1)));
}

/// Maximize: a square; restore: two overlapping squares.
pub(crate) fn maximize(p: &Painter, c: Pos2, d: f32, col: Color32, restore: bool) {
    let p = &soft(p);
    let w = (d * 0.08).max(1.1);
    let s = d * 0.56;
    if restore {
        let o = d * 0.1;
        let front = Rect::from_center_size(pos2(c.x - o, c.y + o), Vec2::splat(s * 0.85));
        p.rect_stroke(front, 1.0, stroke(col, w), egui::StrokeKind::Middle);
        let back = front.translate(vec2(2.0 * o, -2.0 * o));
        p.line(vec![pos2(back.left(), front.top()), back.left_top(), back.right_top(), back.right_bottom(), pos2(front.right(), back.bottom())], stroke(col, w));
    } else {
        p.rect_stroke(Rect::from_center_size(c, Vec2::splat(s)), 1.0, stroke(col, w), egui::StrokeKind::Middle);
    }
}

/// A push pin, tilted: the Pinned section in the strip.
#[allow(dead_code, reason = "retired from the sidebar, strip, dock and title bar by the icon table; the other screens migrate scene by scene")]
pub(crate) fn pin(p: &Painter, c: Pos2, d: f32, col: Color32) {
    let p = &soft(p);
    let w = (d * 0.08).max(1.2);
    // Drawn upright around the origin, then turned 45°.
    let (sin, cos) = (std::f32::consts::FRAC_PI_4.sin(), std::f32::consts::FRAC_PI_4.cos());
    let t = |x: f32, y: f32| pos2(c.x + x * cos - y * sin, c.y + x * sin + y * cos);
    let (hw, bw) = (d * 0.16, d * 0.3);
    let head = vec![t(-hw, -d * 0.42), t(hw, -d * 0.42), t(hw, -d * 0.12), t(bw, d * 0.04), t(-bw, d * 0.04), t(-hw, -d * 0.12), t(-hw, -d * 0.42)];
    p.line(head, stroke(col, w));
    p.line_segment([t(0.0, d * 0.04), t(0.0, d * 0.44)], stroke(col, w));
}

/// An update to download: an arrow down onto a tray.
#[allow(dead_code, reason = "retired from the sidebar, strip, dock and title bar by the icon table; the other screens migrate scene by scene")]
pub(crate) fn download(p: &Painter, c: Pos2, d: f32, col: Color32) {
    let p = &soft(p);
    let w = (d * 0.09).max(1.2);
    let s = d * 0.3;
    p.line_segment([pos2(c.x, c.y - s * 1.1), pos2(c.x, c.y + s * 0.45)], stroke(col, w));
    p.line(vec![pos2(c.x - s * 0.6, c.y - s * 0.1), pos2(c.x, c.y + s * 0.5), pos2(c.x + s * 0.6, c.y - s * 0.1)], stroke(col, w));
    p.line(vec![pos2(c.x - s * 1.1, c.y + s * 0.4), pos2(c.x - s * 1.1, c.y + s * 1.05), pos2(c.x + s * 1.1, c.y + s * 1.05), pos2(c.x + s * 1.1, c.y + s * 0.4)], stroke(col, w));
}

/// A small filled square: a stopped turn (D167).
pub(crate) fn stop_square(p: &Painter, c: Pos2, d: f32, col: Color32) {
    let p = &soft(p);
    p.rect_filled(Rect::from_center_size(c, Vec2::splat(d * 0.5)), 2.0, col);
}

/// Reload: a circular arrow, open at the top right, its head pointing on round.
pub(crate) fn reload(p: &Painter, c: Pos2, d: f32, col: Color32) {
    let p = &soft(p);
    let r = d * 0.34;
    let s = Stroke::new((d * 0.085).max(1.3), col);
    // Clockwise from the top (−90°) round to about 45° short of a full turn.
    let (start, sweep) = (-TAU * 0.22, TAU * 0.82);
    let n = 28;
    let pts: Vec<Pos2> = (0..=n)
        .map(|i| {
            let a = start + (i as f32 / n as f32) * sweep;
            pos2(c.x + r * a.cos(), c.y + r * a.sin())
        })
        .collect();
    let end = start + sweep;
    p.add(Shape::line(pts, s));
    // A filled head at the end, pointing along the arc.
    let tip = pos2(c.x + r * end.cos(), c.y + r * end.sin());
    let dir = vec2(-end.sin(), end.cos());
    let side = vec2(-dir.y, dir.x);
    let h = d * 0.2;
    p.add(Shape::convex_polygon(vec![tip + dir * h * 0.9, tip - side * h * 0.75, tip + side * h * 0.75], col, Stroke::NONE));
}

/// A globe: a web page without a favicon, and the address field's leading mark.
pub(crate) fn globe(p: &Painter, c: Pos2, d: f32, col: Color32) {
    let p = &soft(p);
    let w = (d * 0.075).max(1.1);
    let r = d * 0.4;
    p.circle_stroke(c, r, stroke(col, w));
    // The meridian: an ellipse half as wide.
    let n = 24;
    let ellipse: Vec<Pos2> = (0..=n)
        .map(|i| {
            let a = i as f32 / n as f32 * TAU;
            pos2(c.x + r * 0.45 * a.cos(), c.y + r * a.sin())
        })
        .collect();
    p.add(Shape::line(ellipse, stroke(col, w)));
    p.line_segment([pos2(c.x - r, c.y), pos2(c.x + r, c.y)], stroke(col, w));
}

/// An eye: show what is hidden (Show ignored).
pub(crate) fn eye(p: &Painter, c: Pos2, d: f32, col: Color32) {
    let p = &soft(p);
    let w = (d * 0.08).max(1.2);
    let (rx, ry) = (d * 0.44, d * 0.27);
    let n = 12;
    let lid = |sign: f32| -> Vec<Pos2> {
        (0..=n)
            .map(|i| {
                let t = i as f32 / n as f32 * std::f32::consts::PI;
                pos2(c.x - rx * t.cos(), c.y + sign * ry * t.sin())
            })
            .collect()
    };
    p.line(lid(-1.0), stroke(col, w));
    p.line(lid(1.0), stroke(col, w));
    p.circle_stroke(c, d * 0.13, stroke(col, w));
}

/// Collapse all: two chevrons pointing up, one above the other.
pub(crate) fn collapse_all(p: &Painter, c: Pos2, d: f32, col: Color32) {
    let p = &soft(p);
    let w = (d * 0.09).max(1.3);
    let s = d * 0.3;
    for dy in [-d * 0.14, d * 0.14] {
        let y = c.y + dy;
        p.line(vec![pos2(c.x - s, y + s * 0.5), pos2(c.x, y - s * 0.5), pos2(c.x + s, y + s * 0.5)], stroke(col, w));
    }
}

/// Code brackets, `</>`: Inspect (the page's DevTools).
pub(crate) fn code(p: &Painter, c: Pos2, d: f32, col: Color32) {
    let p = &soft(p);
    let w = (d * 0.08).max(1.2);
    let s = d * 0.24;
    let (l, r) = (c.x - d * 0.2, c.x + d * 0.2);
    p.line(vec![pos2(l, c.y - s), pos2(l - s, c.y), pos2(l, c.y + s)], stroke(col, w));
    p.line(vec![pos2(r, c.y - s), pos2(r + s, c.y), pos2(r, c.y + s)], stroke(col, w));
    p.line_segment([pos2(c.x + d * 0.08, c.y - s * 1.2), pos2(c.x - d * 0.08, c.y + s * 1.2)], stroke(col, w));
}

/// An arrow out of a box: open elsewhere (Open in browser).
pub(crate) fn open_external(p: &Painter, c: Pos2, d: f32, col: Color32) {
    let p = &soft(p);
    let w = (d * 0.08).max(1.2);
    let r = Rect::from_center_size(c + vec2(-d * 0.04, d * 0.04), Vec2::splat(d * 0.64));
    let gap = d * 0.26;
    p.line(
        vec![pos2(r.right() - gap, r.top()), r.left_top(), r.left_bottom(), r.right_bottom(), pos2(r.right(), r.top() + gap)],
        stroke(col, w),
    );
    let tip = pos2(r.right() + d * 0.06, r.top() - d * 0.06);
    let h = d * 0.24;
    p.line_segment([pos2(c.x - d * 0.02, c.y + d * 0.02), tip], stroke(col, w));
    p.line(vec![pos2(tip.x - h, tip.y), tip, pos2(tip.x, tip.y + h)], stroke(col, w));
}

/// An open folder: the back with its tab, and the front leaning open (an expanded folder).
pub(crate) fn folder_open(p: &Painter, c: Pos2, d: f32, col: Color32) {
    let p = &soft(p);
    let w = (d * 0.08).max(1.1);
    let r = Rect::from_center_size(c + vec2(0.0, d * 0.05), vec2(d * 0.8, d * 0.55));
    p.line(
        vec![
            pos2(r.left() + d * 0.06, r.bottom()),
            r.left_bottom(),
            pos2(r.left(), r.top() - d * 0.08),
            pos2(r.left() + d * 0.28, r.top() - d * 0.08),
            pos2(r.left() + d * 0.36, r.top()),
            pos2(r.right() - d * 0.06, r.top()),
            pos2(r.right() - d * 0.06, r.top() + d * 0.14),
        ],
        stroke(col, w),
    );
    let lip = r.top() + d * 0.14;
    p.line(
        vec![
            pos2(r.left() + d * 0.1, lip),
            pos2(r.right() + d * 0.08, lip),
            pos2(r.right() - d * 0.06, r.bottom()),
            r.left_bottom(),
            pos2(r.left() + d * 0.1, lip),
        ],
        stroke(col, w),
    );
}

/// A file's git change: a small rounded square in the mark's colour with its letter
/// (`M`, `A`, `D`, `R`, `U`, `!`), the icon of a Diff tab.
pub(crate) fn git_letter(p: &Painter, c: Pos2, d: f32, col: Color32, letter: &str) {
    let p = &soft(p);
    let r = Rect::from_center_size(c, Vec2::splat(d * 0.8));
    p.rect_stroke(r, 3.0, stroke(col, (d * 0.07).max(1.1)), egui::StrokeKind::Inside);
    p.text(c + vec2(0.0, 0.5), egui::Align2::CENTER_CENTER, letter, crate::theme::bold(d * 0.56), col);
}

#[cfg(test)]
mod spinner_tests {
    use super::*;

    #[test]
    fn spinner_uses_window_visibility_independent_of_focus() {
        let mut viewport = egui::ViewportInfo { focused: Some(false), ..Default::default() };
        assert!(spinner_window_visible(&viewport, false));
        assert!(!spinner_window_visible(&viewport, true));
        viewport.minimized = Some(true);
        assert!(!spinner_window_visible(&viewport, false));
        viewport.minimized = Some(false);
        viewport.occluded = Some(true);
        assert!(!spinner_window_visible(&viewport, false));
        viewport.occluded = Some(false);
        assert!(spinner_window_visible(&viewport, false));
    }
}

/// The handset for a voice call.
#[cfg(feature = "desktop")]
pub(crate) fn phone(p: &Painter, c: Pos2, d: f32, col: Color32) {
    let handset = [
        (-0.38, -0.41), (-0.16, -0.41), (-0.08, -0.18), (-0.20, -0.09),
        (-0.08, 0.08), (0.09, 0.20), (0.18, 0.08), (0.41, 0.16),
        (0.41, 0.38), (0.29, 0.42), (0.05, 0.35), (-0.14, 0.23),
        (-0.32, 0.04), (-0.42, -0.26), (-0.38, -0.41),
    ];
    soft(p).line(handset.into_iter().map(|(x, y)| c + vec2(x * d, y * d)).collect(), stroke(col, 1.4));
}

/// The microphone (voice input): a capsule on a cradle and a stand.
pub(crate) fn mic(p: &Painter, c: Pos2, d: f32, col: Color32) {
    let p = &soft(p);
    let w = (d * 0.09).max(1.2);
    let capsule = Rect::from_center_size(pos2(c.x, c.y - d * 0.12), vec2(d * 0.3, d * 0.5));
    p.rect_stroke(capsule, d * 0.15, stroke(col, w), egui::StrokeKind::Middle);
    let r = d * 0.27;
    let mid = pos2(c.x, c.y - d * 0.06);
    let cradle: Vec<Pos2> = (0..=12).map(|k| {
        let a = k as f32 / 12.0 * std::f32::consts::PI;
        pos2(mid.x + a.cos() * r, mid.y + a.sin() * r)
    }).collect();
    p.line(cradle, stroke(col, w));
    p.line_segment([pos2(c.x, mid.y + r), pos2(c.x, c.y + d * 0.42)], stroke(col, w));
}

