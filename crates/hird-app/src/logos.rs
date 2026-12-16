//! The harness logos (decisions D97, D98): the owner's SVG marks in `assets/logos`, each a
//! single path, rasterised into an alpha mask at the size drawn (cached per size) and drawn
//! tinted. The Claude mark keeps its brand colour; the Codex mark has no colour of its own and
//! is drawn in the theme's text colour. A mark with a multi-colour paint (AGY's gradient,
//! `agy-gradient-logo`) is drawn in its own colours, its gradients evaluated inside the mask.
//! That is the one exception to the monochrome rule, and it lives here only.

use egui::{self, Color32, ColorImage, Painter, Pos2, Rect, TextureHandle, TextureOptions, pos2, vec2};

/// A logo.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Logo {
    Codex,
    Claude,
    Agy,
}

/// Provider kind → logo and its own colour (`None`: the theme's text colour). Data, looked up
/// — never a branch on the kind in UI code. A kind not listed falls back to its initial in a
/// circle.
pub(crate) const LOGOS: &[(&str, Logo, Option<Color32>)] = &[
    ("codex", Logo::Codex, None),
    ("claude", Logo::Claude, Some(Color32::from_rgb(0xD9, 0x77, 0x57))),
    ("agy", Logo::Agy, Some(Color32::from_rgb(0x1B, 0x96, 0x78))),
];

/// The logo for a provider kind, with its own colour if it has one.
pub(crate) fn for_kind(kind: &str) -> Option<(Logo, Option<Color32>)> {
    LOGOS.iter().find(|(k, _, _)| *k == kind).map(|(_, l, c)| (*l, *c))
}

const CODEX_SVG: &str = include_str!("../assets/logos/codex.svg");
const CLAUDE_SVG: &str = include_str!("../assets/logos/claude.svg");
const AGY_SVG: &str = include_str!("../assets/logos/agy.svg");

/// The path data and the view box (width, height) of a logo.
pub(crate) fn source(logo: Logo) -> (String, (f32, f32)) {
    let svg = match logo {
        Logo::Codex => CODEX_SVG,
        Logo::Claude => CLAUDE_SVG,
        Logo::Agy => AGY_SVG,
    };
    let attr = |name: &str| -> &'static str {
        let key = format!(" {name}=\"");
        svg.find(&key).map_or("", |i| {
            let rest = &svg[i + key.len()..];
            &rest[..rest.find('"').unwrap_or(rest.len())]
        })
    };
    let vb: Vec<f32> = attr("viewBox").split_whitespace().filter_map(|v| v.parse().ok()).collect();
    let size = if vb.len() == 4 { (vb[2], vb[3]) } else { (256.0, 256.0) };
    (plain_numbers(attr("d")), size)
}

/// The rasteriser reads no exponents ("3.3e-05"): write such numbers out in full.
fn plain_numbers(d: &str) -> String {
    d.split_whitespace()
        .map(|tok| match tok.parse::<f64>() {
            Ok(v) if tok.contains(['e', 'E']) => format!("{v:.6}"),
            _ => tok.to_owned(),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// A colour stop: offset along the gradient (0..=1) and an unpremultiplied RGBA colour.
pub(crate) type Stop = (f32, [u8; 4]);

/// A gradient in the logo's view-box coordinates, padded beyond its ends (SVG's default).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Gradient {
    /// Along the line from `from` to `to`.
    Linear { from: (f32, f32), to: (f32, f32), stops: &'static [Stop] },
    /// Out from `centre`, reaching the last stop at `radius` (x, y): an ellipse.
    Radial { centre: (f32, f32), radius: (f32, f32), stops: &'static [Stop] },
}

/// One fill of the logo's path: `color`, faded by the alpha of `mask` where there is one.
/// Layers are painted in order, each over the last.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Layer {
    pub color: Gradient,
    pub mask: Option<Gradient>,
}

/// The AGY mark's colours, as `assets/logos/agy.svg` draws them: a blue base; a green → orange
/// → red → pink band over the top that fades out downward; a blue core rising up the centre.
/// Keep the two in step (a test compares their colours).
const AGY_PAINT: &[Layer] = &[
    Layer { color: Gradient::Linear { from: (0.0, 0.0), to: (1.0, 0.0), stops: &[(0.0, [0x31, 0x89, 0xF5, 255])] }, mask: None },
    Layer {
        color: Gradient::Linear {
            from: (70.0, 0.0),
            to: (190.0, 0.0),
            stops: &[
                (0.0, [0x5C, 0xC8, 0x70, 255]),
                (0.3, [0xB9, 0xBE, 0x45, 255]),
                (0.5, [0xF0, 0x8A, 0x30, 255]),
                (0.7, [0xF0, 0x50, 0x3C, 255]),
                (1.0, [0xD8, 0x4A, 0x86, 255]),
            ],
        },
        mask: Some(Gradient::Linear {
            from: (0.0, 35.0),
            to: (0.0, 170.0),
            stops: &[(0.0, [255, 255, 255, 255]), (0.25, [255, 255, 255, 235]), (0.6, [255, 255, 255, 115]), (1.0, [255, 255, 255, 0])],
        }),
    },
    Layer {
        color: Gradient::Radial {
            centre: (128.0, 120.0),
            radius: (54.4, 81.6),
            stops: &[(0.0, [0x31, 0x89, 0xF5, 255]), (0.45, [0x31, 0x89, 0xF5, 217]), (1.0, [0x31, 0x89, 0xF5, 0])],
        },
        mask: None,
    },
];

/// The logo's own multi-colour paint, if it has one (else it is drawn in one colour).
pub(crate) fn paint(logo: Logo) -> Option<&'static [Layer]> {
    match logo {
        Logo::Agy => Some(AGY_PAINT),
        Logo::Codex | Logo::Claude => None,
    }
}

impl Gradient {
    /// The colour at view-box point (x, y), unpremultiplied RGBA in 0..=1.
    pub(crate) fn at(&self, x: f32, y: f32) -> [f32; 4] {
        let (t, stops) = match *self {
            Self::Linear { from, to, stops } => {
                let (vx, vy) = (to.0 - from.0, to.1 - from.1);
                let len2 = (vx * vx + vy * vy).max(f32::EPSILON);
                (((x - from.0) * vx + (y - from.1) * vy) / len2, stops)
            }
            Self::Radial { centre, radius, stops } => {
                let (u, v) = ((x - centre.0) / radius.0.max(f32::EPSILON), (y - centre.1) / radius.1.max(f32::EPSILON));
                ((u * u + v * v).sqrt(), stops)
            }
        };
        let t = t.clamp(0.0, 1.0);
        let unit = |c: [u8; 4]| c.map(|v| f32::from(v) / 255.0);
        let Some(first) = stops.first() else { return [0.0; 4] };
        if t <= first.0 {
            return unit(first.1);
        }
        for pair in stops.windows(2) {
            let ((t0, c0), (t1, c1)) = (pair[0], pair[1]);
            if t <= t1 {
                let k = if t1 > t0 { (t - t0) / (t1 - t0) } else { 1.0 };
                let (a, b) = (unit(c0), unit(c1));
                return std::array::from_fn(|i| a[i] + (b[i] - a[i]) * k);
            }
        }
        unit(stops[stops.len() - 1].1)
    }

    fn json(&self) -> serde_json::Value {
        let stops = |stops: &[Stop]| -> Vec<serde_json::Value> {
            stops.iter().map(|(t, c)| serde_json::json!([t, format!("#{:02X}{:02X}{:02X}{:02X}", c[3], c[0], c[1], c[2])])).collect()
        };
        match *self {
            Self::Linear { from, to, stops: s } => serde_json::json!({ "linear": [from.0, from.1, to.0, to.1], "stops": stops(s) }),
            Self::Radial { centre, radius, stops: s } => serde_json::json!({ "radial": [centre.0, centre.1, radius.0, radius.1], "stops": stops(s) }),
        }
    }
}

/// The multi-colour paints for the Android client, keyed by the path it is sent for a logo
/// (`source(..).0`): `[{ "d": path, "layers": [{ "color": gradient, "mask"?: gradient }] }]`. A
/// gradient is `{ "linear": [x1, y1, x2, y2] | "radial": [cx, cy, rx, ry], "stops": [[t,
/// "#AARRGGBB"]] }` in view-box coordinates. Sent once, with the design metrics.
pub(crate) fn paints_json() -> serde_json::Value {
    LOGOS
        .iter()
        .filter_map(|(_, logo, _)| {
            let layers = paint(*logo)?;
            let layers: Vec<_> = layers
                .iter()
                .map(|l| {
                    let mut v = serde_json::json!({ "color": l.color.json() });
                    if let Some(m) = l.mask {
                        v["mask"] = m.json();
                    }
                    v
                })
                .collect();
            Some(serde_json::json!({ "d": source(*logo).0, "layers": layers }))
        })
        .collect()
}

/// `logo` in its own colours, `px` pixels square, unpremultiplied RGBA: its paint's layers
/// composited inside the mask.
pub(crate) fn rgba(logo: Logo, px: u32) -> Vec<u8> {
    let coverage = mask(logo, px);
    let layers = paint(logo).unwrap_or(&[]);
    let (_, (w, h)) = source(logo);
    let s = px as f32 / w.max(h);
    let (dx, dy) = ((px as f32 - w * s) / 2.0, (px as f32 - h * s) / 2.0);
    let mut out = Vec::with_capacity(coverage.len() * 4);
    for (i, a) in coverage.iter().enumerate() {
        if *a == 0 {
            out.extend_from_slice(&[0, 0, 0, 0]);
            continue;
        }
        let (x, y) = ((i % px as usize) as f32 + 0.5, (i / px as usize) as f32 + 0.5);
        let (vx, vy) = ((x - dx) / s, (y - dy) / s);
        // Source-over, premultiplied.
        let mut acc = [0.0f32; 4];
        for layer in layers {
            let c = layer.color.at(vx, vy);
            let alpha = c[3] * layer.mask.map_or(1.0, |m| m.at(vx, vy)[3]);
            for k in 0..3 {
                acc[k] = c[k] * alpha + acc[k] * (1.0 - alpha);
            }
            acc[3] = alpha + acc[3] * (1.0 - alpha);
        }
        let alpha = acc[3] * f32::from(*a) / 255.0;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "a channel in 0..=255")]
        let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        let un = |v: f32| if acc[3] > 0.0 { v / acc[3] } else { 0.0 };
        out.extend_from_slice(&[byte(un(acc[0])), byte(un(acc[1])), byte(un(acc[2])), byte(alpha)]);
    }
    out
}

/// An alpha mask of `logo`, `px` pixels square, the mark centred and fitted.
pub(crate) fn mask(logo: Logo, px: u32) -> Vec<u8> {
    let (d, (w, h)) = source(logo);
    let s = px as f32 / w.max(h);
    let (dx, dy) = ((px as f32 - w * s) / 2.0, (px as f32 - h * s) / 2.0);
    let t = zeno::Transform::scale(s, s).then_translate(dx, dy);
    let (data, place) = zeno::Mask::new(d.as_str()).transform(Some(t)).size(px, px).render();
    // Copy into a px × px buffer at the mask's placement.
    let mut out = vec![0u8; (px * px) as usize];
    for y in 0..place.height {
        for x in 0..place.width {
            let (tx, ty) = (place.left + x as i32, place.top + y as i32);
            if tx >= 0 && ty >= 0 && (tx as u32) < px && (ty as u32) < px {
                out[(ty as u32 * px + tx as u32) as usize] = data[(y * place.width + x) as usize];
            }
        }
    }
    out
}

/// How a logo is coloured when drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Ink {
    /// In its own colours: its gradient when it has one ([`paint`]), else its mask tinted
    /// `fallback` (its own colour, or the text colour). `alpha` fades the whole mark.
    Own { fallback: Color32, alpha: f32 },
    /// A flat tint over the mask, whatever the logo's own colours (an unavailable row).
    Tint(Color32),
}

fn texture(ctx: &egui::Context, logo: Logo, px: u32, painted: bool) -> TextureHandle {
    let id = egui::Id::unique(("logo", logo, px, painted));
    if let Some(t) = ctx.data(|d| d.get_temp::<TextureHandle>(id)) {
        return t;
    }
    let rgba = if painted { rgba(logo, px) } else { mask(logo, px).iter().flat_map(|a| [255, 255, 255, *a]).collect() };
    let img = ColorImage::from_rgba_unmultiplied([px as usize, px as usize], &rgba);
    let t = ctx.load_texture(format!("logo-{logo:?}-{px}-{painted}"), img, TextureOptions::LINEAR);
    ctx.data_mut(|d| d.insert_temp(id, t.clone()));
    t
}

/// The texture and the tint for `ink`.
fn inked(ctx: &egui::Context, logo: Logo, px: u32, ink: Ink) -> (TextureHandle, Color32) {
    match ink {
        Ink::Own { alpha, .. } if paint(logo).is_some() => {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "an alpha in 0..=255")]
            let a = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
            (texture(ctx, logo, px, true), Color32::from_white_alpha(a))
        }
        Ink::Own { fallback, alpha } => (texture(ctx, logo, px, false), fallback.gamma_multiply(alpha)),
        Ink::Tint(color) => (texture(ctx, logo, px, false), color),
    }
}

/// Draw `logo` centred at `c`, `d` points across, in `ink`.
pub(crate) fn draw(painter: &Painter, c: Pos2, d: f32, logo: Logo, ink: Ink) {
    let painter = &crate::icons::soft(painter);
    let ppp = painter.ctx().pixels_per_point();
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "an icon's size in pixels")]
    let px = ((d * ppp).round() as u32).clamp(8, 256);
    let (tex, tint) = inked(painter.ctx(), logo, px, ink);
    let rect = Rect::from_center_size(c, vec2(d, d));
    painter.image(tex.id(), rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), tint);
}

/// As [`draw`], crisp at any scale: the mask is rasterised at the drawn size in whole pixels
/// and placed on the pixel grid, so no resampling blurs it.
pub(crate) fn draw_crisp(painter: &Painter, c: Pos2, d: f32, logo: Logo, ink: Ink) {
    let painter = &crate::icons::soft(painter);
    let ppp = painter.ctx().pixels_per_point();
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "an icon's size in pixels")]
    let px = ((d * ppp).round() as u32).clamp(8, 256);
    let (tex, tint) = inked(painter.ctx(), logo, px, ink);
    let size = px as f32 / ppp;
    let min = c - vec2(size, size) / 2.0;
    let min = pos2((min.x * ppp).round() / ppp, (min.y * ppp).round() / ppp);
    let rect = Rect::from_min_size(min, vec2(size, size));
    painter.image(tex.id(), rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), tint);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Palette;

    #[test]
    fn all_marks_rasterise_centred_and_inside() {
        for logo in [Logo::Codex, Logo::Claude, Logo::Agy] {
            let px = 64u32;
            let m = mask(logo, px);
            let covered = m.iter().filter(|a| **a > 128).count();
            if std::env::var_os("LOGO_ASCII").is_some() {
                for row in m.chunks(px as usize) {
                    eprintln!("{}", row.iter().map(|a| if *a > 128 { '#' } else if *a > 0 { '.' } else { ' ' }).collect::<String>());
                }
            }
            assert!(covered > 300, "{logo:?}: {covered} pixels");
            // Roughly centred: the coverage's centre of mass is near the middle.
            let (mut sx, mut sy, mut n) = (0.0, 0.0, 0.0);
            for (i, a) in m.iter().enumerate() {
                let w = f64::from(*a);
                let (x, y) = (i % px as usize, i / px as usize);
                sx += x as f64 * w;
                sy += y as f64 * w;
                n += w;
            }
            let (cx, cy) = (sx / n, sy / n);
            assert!((cx - 32.0).abs() < 6.0 && (cy - 32.0).abs() < 6.0, "{logo:?}: centre {cx:.1},{cy:.1}");
        }
    }

    #[test]
    fn the_brand_colour_is_only_claudes_and_its_contrast_is_measured() {
        assert_eq!(for_kind("codex").map(|x| x.1), Some(None), "Codex is drawn in the text colour");
        assert!(for_kind("gemini").is_none(), "unknown kinds fall back to an initial");
        let orange = for_kind("claude").and_then(|x| x.1).unwrap();
        let agy = for_kind("agy").and_then(|x| x.1).unwrap();
        // Recorded, not enforced (D98: report rather than change the colour). An icon is a
        // graphical object: WCAG asks 3 : 1 of those.
        for p in [Palette::DARK, Palette::LIGHT] {
            for (name, s) in [("panel", p.panel), ("raised", p.raised), ("selected", p.selected), ("window", p.bg)] {
                let r = crate::theme::contrast(orange, s);
                eprintln!("claude orange on {} {name}: {r:.2}", if p.dark { "dark" } else { "light" });
                assert!(r >= 2.5, "{name}: {r:.2}");
                let r_agy = crate::theme::contrast(agy, s);
                eprintln!("agy teal on {} {name}: {r_agy:.2}", if p.dark { "dark" } else { "light" });
                assert!(r_agy >= 3.0, "agy {name}: {r_agy:.2}");
            }
        }
    }

    #[test]
    fn agy_is_painted_like_its_svg() {
        let layers = paint(Logo::Agy).unwrap();
        // Every colour of the paint is in the SVG file, so the two stay in step.
        for layer in layers {
            for g in [Some(layer.color), layer.mask].into_iter().flatten() {
                let (Gradient::Linear { stops, .. } | Gradient::Radial { stops, .. }) = g;
                for (_, c) in stops {
                    if *c == [255, 255, 255, c[3]] {
                        continue;
                    }
                    let hex = format!("#{:02X}{:02X}{:02X}", c[0], c[1], c[2]);
                    assert!(AGY_SVG.contains(&hex), "{hex} is not in agy.svg");
                }
            }
        }
        let px = 64;
        let img = rgba(Logo::Agy, px);
        let at = |x: u32, y: u32| {
            let i = ((y * px + x) * 4) as usize;
            [img[i], img[i + 1], img[i + 2], img[i + 3]]
        };
        // The legs are blue; the top is warm; outside the mark is clear.
        let leg = at(6, 57);
        assert!(leg[3] > 200 && leg[2] > leg[0] + 80, "leg {leg:?}");
        let top = at(36, 10);
        assert!(top[3] > 200 && top[0] > top[2], "top {top:?}");
        assert_eq!(at(1, 1)[3], 0);
        // Codex and Claude have no paint; the Android client gets AGY's, keyed by its path.
        assert!(paint(Logo::Codex).is_none() && paint(Logo::Claude).is_none());
        let json = paints_json();
        assert_eq!(json.as_array().map(Vec::len), Some(1));
        assert_eq!(json[0]["d"], source(Logo::Agy).0);
        assert_eq!(json[0]["layers"][1]["mask"]["linear"][3], 170.0);
        assert_eq!(json[0]["layers"][0]["color"]["stops"][0][1], "#FF3189F5");
    }

}
