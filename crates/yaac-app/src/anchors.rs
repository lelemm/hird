//! Anchors: stable semantic ids and the boxes painted for them, in points (logical units),
//! written beside each screenshot as `<png name>.anchors.json` so the egui and WPF renderings
//! of one scene can be diffed. Recording is off except in screenshot mode: a painter's
//! [`record`] is one relaxed atomic load then.
//!
//! Ids: `sheet.<page>.<cell>` for the state sheets; scenes use `shell.sidebar`,
//! `thread.title`, `thread.subtitle`, `thread.transcript`, `composer`, `composer.controls`,
//! `agents.dock`, `dialog.<id>`, `sidebar.row.<key>`, `agents.row.<key>`,
//! `transcript.row.<key>`, `menu.item.<action>`.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};

use egui::{Context, Id, Rect};
use serde_json::{Value, json};

use crate::ux::Painted;

static ON: AtomicBool = AtomicBool::new(false);

type Map = BTreeMap<String, Anchor>;

/// The boxes of one anchor.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Anchor {
    pub visual: Rect,
    pub hit: Option<Rect>,
    pub text: Option<Rect>,
}

impl From<Painted> for Anchor {
    fn from(p: Painted) -> Self {
        Self { visual: p.visual, hit: Some(p.hit), text: p.text }
    }
}

fn key() -> Id {
    Id::unique("yaac-anchors")
}

/// Starts recording (screenshot mode).
pub(crate) fn enable(on: bool) {
    ON.store(on, Ordering::Relaxed);
}

pub(crate) fn enabled() -> bool {
    ON.load(Ordering::Relaxed)
}

/// Starts a new frame or scene with no anchors from earlier painting.
pub(crate) fn clear(ctx: &Context) {
    if enabled() {
        ctx.data_mut(|d| d.remove::<Map>(key()));
    }
}

/// Records `id` this frame (a later record of the same id replaces it).
pub(crate) fn record(ctx: &Context, id: impl Into<String>, a: impl Into<Anchor>) {
    if !enabled() {
        return;
    }
    let (id, a) = (id.into(), a.into());
    ctx.data_mut(|d| {
        d.get_temp_mut_or_default::<Map>(key()).insert(id, a);
    });
}

/// Records `id` only when it shows inside `view` (a row of a scrolled list).
pub(crate) fn record_visible(ctx: &Context, view: Rect, id: impl Into<String>, a: impl Into<Anchor>) {
    if !enabled() {
        return;
    }
    if let Some(anchor) = clipped(a.into(), view) {
        record(ctx, id, anchor);
    }
}

fn clipped(a: Anchor, view: Rect) -> Option<Anchor> {
    let clip = |r: Rect| {
        let visible = r.intersect(view);
        (visible.is_positive() && visible.is_finite()).then_some(visible)
    };
    Some(Anchor { visual: clip(a.visual)?, hit: a.hit.and_then(clip), text: a.text.and_then(clip) })
}

/// Forgets every anchor whose id starts with `prefix` (a list redrawn this frame).
pub(crate) fn forget(ctx: &Context, prefix: &str) {
    if !enabled() {
        return;
    }
    ctx.data_mut(|d| {
        d.get_temp_mut_or_default::<Map>(key()).retain(|id, _| !id.starts_with(prefix));
    });
}

/// What was recorded since the last [`clear`].
pub(crate) fn snapshot(ctx: &Context) -> BTreeMap<String, Anchor> {
    ctx.data(|d| d.get_temp::<Map>(key())).unwrap_or_default()
}

fn r(v: Rect, origin: egui::Pos2) -> Value {
    let q = |x: f32| (f64::from(x) * 100.0).round() / 100.0;
    json!([q(v.min.x - origin.x), q(v.min.y - origin.y), q(v.width()), q(v.height())])
}

/// The file's content: `{scene, theme, viewport: [w, h], anchors: {id: {visual, hit?, text?}}}`,
/// boxes `[x, y, w, h]` from `origin`.
pub(crate) fn to_json(scene: &str, theme: &str, viewport: [f32; 2], origin: egui::Pos2, map: &BTreeMap<String, Anchor>) -> Value {
    let clip = Rect::from_min_size(origin, egui::vec2(viewport[0], viewport[1]));
    let anchors: serde_json::Map<String, Value> = map
        .iter()
        .filter_map(|(id, a)| {
            let a = clipped(*a, clip)?;
            let mut o = serde_json::Map::new();
            o.insert("visual".into(), r(a.visual, origin));
            if let Some(h) = a.hit {
                o.insert("hit".into(), r(h, origin));
            }
            if let Some(t) = a.text {
                o.insert("text".into(), r(t, origin));
            }
            Some((id.clone(), Value::Object(o)))
        })
        .collect();
    json!({ "scene": scene, "theme": theme, "viewport": viewport, "anchors": anchors })
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{pos2, vec2};

    #[test]
    fn fresh_frame_anchors_exclude_previous_widgets_and_zero_intersections() {
        let ctx = Context::default();
        enable(true);
        let view = Rect::from_min_size(pos2(0.0, 0.0), vec2(50.0, 50.0));
        let anchor = |left, width| Anchor {
            visual: Rect::from_min_size(pos2(left, 0.0), vec2(width, 20.0)),
            hit: None,
            text: None,
        };
        record(&ctx, "stale", anchor(0.0, 20.0));
        clear(&ctx);
        record_visible(&ctx, view, "edge", anchor(50.0, 10.0));
        record(&ctx, "outside-capture", anchor(75.0, 10.0));
        record_visible(&ctx, view, "clipped", anchor(45.0, 20.0));
        let snapshot = snapshot(&ctx);
        assert!(!snapshot.contains_key("stale"));
        assert!(!snapshot.contains_key("edge"));
        let json = to_json("test", "light", [50.0, 50.0], view.min, &snapshot);
        assert_eq!(json["anchors"].as_object().unwrap().len(), 1);
        assert_eq!(json["anchors"]["clipped"]["visual"], serde_json::json!([45.0, 0.0, 5.0, 20.0]));
    }

    #[test]
    fn the_file_keeps_ids_and_boxes_from_the_origin() {
        let mut m = BTreeMap::new();
        let a = Anchor { visual: Rect::from_min_size(pos2(34.0, 44.5), vec2(280.0, 48.0)), hit: None, text: Some(Rect::from_min_size(pos2(70.0, 50.0), vec2(100.25, 17.0))) };
        m.insert("sheet.rows.sidebar-row.rest".to_owned(), a);
        let v = to_json("ux-states-rows", "dark", [1280.0, 800.0], pos2(10.0, 20.0), &m);
        assert_eq!(v["scene"], "ux-states-rows");
        assert_eq!(v["viewport"], json!([1280.0, 800.0]));
        let a = &v["anchors"]["sheet.rows.sidebar-row.rest"];
        assert_eq!(a["visual"], json!([24.0, 24.5, 280.0, 48.0]));
        assert_eq!(a["text"], json!([60.0, 30.0, 100.25, 17.0]));
        assert!(a.get("hit").is_none());
    }
}
