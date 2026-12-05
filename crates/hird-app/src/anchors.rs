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

use egui::{Context, Id, LayerId, Order, Rect};
use serde_json::{Value, json};

use crate::ux::Painted;

static ON: AtomicBool = AtomicBool::new(false);

type Map = BTreeMap<String, Anchor>;
type Regions = BTreeMap<String, Rect>;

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
    Id::unique("hird-anchors")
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
        ctx.data_mut(|d| {
            d.remove::<Map>(key());
            d.remove::<Regions>(regions_key());
            d.remove::<Foreground>(foreground_key());
        });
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

fn regions_key() -> Id {
    Id::unique("hird-anchor-regions")
}

pub(crate) fn region(ctx: &Context, id: &'static str, rect: Rect) {
    if enabled() && rect.is_finite() && rect.is_positive() {
        ctx.data_mut(|d| d.get_temp_mut_or_default::<Regions>(regions_key()).insert(id.to_owned(), rect));
    }
}

pub(crate) fn regions(ctx: &Context) -> Regions {
    ctx.data(|d| d.get_temp::<Regions>(regions_key())).unwrap_or_default()
}

/// An overlay's popup is allowed to cross regions. Its launcher still belongs to its region.
pub(crate) fn owner(id: &str, regions: &Regions) -> Option<&'static str> {
    let owner = if id == "agents.compact" && regions.contains_key("agents-strip") {
        "agents-strip"
    } else if id == "thread.title" || id == "agents.compact" || id.starts_with("titlebar.") {
        "titlebar"
    } else if id == "composer.attach.drop" {
        "chat"
    } else if id == "composer" || id.starts_with("composer.") {
        if regions.contains_key("composer") { "composer" } else { "chat" }
    } else if id.starts_with("transcript.") || id.starts_with("thread.") && !id.starts_with("thread.notice.") {
        "chat"
    } else if id.starts_with("thread.notice.") {
        if regions.contains_key("composer") { "composer" } else { "chat" }
    } else if id == "timeline" || id.starts_with("timeline.cell.") || id.starts_with("timeline.compaction.")
        || matches!(id, "timeline.earlier" | "timeline.later" | "timeline.scrollbar") {
        "chat"
    } else if matches!(id, "sidebar.move.ghost" | "sidebar.rail-preview") {
        return None;
    } else if id == "shell.sidebar" {
        "sidebar"
    } else if id.starts_with("sidebar.") {
        if regions.contains_key("sidebar-notice") &&
            matches!(id, "sidebar.notice" | "sidebar.move.undo" | "sidebar.move.dismiss" | "sidebar.report.dismiss") {
            "sidebar-notice"
        } else if regions.contains_key("sidebar-drawer") {
            "sidebar-drawer"
        } else {
            "sidebar"
        }
    } else if id.starts_with("settings.") {
        "settings"
    } else if id.starts_with("pane.") {
        "pane"
    } else if id.starts_with("wsl.notice") || id.starts_with("window.notice.") {
        "window-notices"
    } else {
        return None;
    };
    regions.contains_key(owner).then_some(owner)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OverlayPolicy {
    Clear,
    Transient,
    PaintOnly,
}

impl OverlayPolicy {
    fn name(self) -> &'static str {
        match self {
            Self::Clear => "clear",
            Self::Transient => "transient",
            Self::PaintOnly => "paint-only",
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Overlay {
    pub owner: &'static str,
    pub rect: Rect,
    pub hit: Option<Rect>,
    pub policy: OverlayPolicy,
    layer: LayerId,
}

#[derive(Clone, Default)]
pub(crate) struct Foreground {
    pub surfaces: BTreeMap<String, Overlay>,
    pub unregistered: Vec<(String, Rect)>,
}

fn foreground_key() -> Id {
    Id::unique("hird-foreground-audit")
}

/// A surface declares its paint layer and input policy at its renderer, alongside its bounds.
pub(crate) fn surface(ctx: &Context, layer: LayerId, id: impl Into<String>, owner: &'static str, rect: Rect, policy: OverlayPolicy) {
    if enabled() && rect.is_finite() && rect.is_positive() {
        let hit = (policy != OverlayPolicy::PaintOnly).then_some(rect);
        ctx.data_mut(|d| {
            d.get_temp_mut_or_default::<Foreground>(foreground_key()).surfaces.insert(id.into(), Overlay { owner, rect, hit, policy, layer });
        });
    }
}

pub(crate) fn foreground(ctx: &Context) -> Foreground {
    ctx.data(|d| d.get_temp::<Foreground>(foreground_key())).unwrap_or_default()
}

/// Record every app-owned egui popup at the point it paints, including menus whose content
/// uses a native egui widget and therefore has no HIRD menu anchor.
pub(crate) trait PopupSurface {
    fn show_surface<R>(self, owner: &'static str, content: impl FnOnce(&mut egui::Ui) -> R) -> Option<egui::InnerResponse<R>>;
}

impl PopupSurface for egui::Popup<'_> {
    fn show_surface<R>(self, owner: &'static str, content: impl FnOnce(&mut egui::Ui) -> R) -> Option<egui::InnerResponse<R>> {
        let shown = self.show(content)?;
        let response = &shown.response;
        surface(&response.ctx, response.layer_id, format!("popup.{:016x}", response.layer_id.id.value()), owner, response.rect, OverlayPolicy::Transient);
        Some(shown)
    }
}

fn undeclared_paint(
    shape: &egui::Shape, clip: Rect, transform: egui::emath::TSTransform, chat: Rect, surfaces: &[&Overlay],
) -> Rect {
    if let egui::Shape::Vec(shapes) = shape {
        return shapes.iter().map(|shape| undeclared_paint(shape, clip, transform, chat, surfaces))
            .fold(Rect::NOTHING, Rect::union);
    }
    let ink = transform.mul_rect(shape.visual_bounding_rect().intersect(clip)).intersect(chat);
    if !ink.is_positive() || !ink.is_finite() {
        return Rect::NOTHING;
    }
    // A surface's rect is its plate. Its shadow extends past that rect, and
    // glyphs and stroked edges can overshoot by a logical pixel.
    let allowance = match shape {
        egui::Shape::Rect(rect) if rect.blur_width > 0.0 => {
            hird_core::design::depth::DIALOG.y + rect.blur_width / 2.0
        }
        _ => 2.0 * hird_core::design::space::HAIR,
    };
    if surfaces.iter().any(|surface| surface.rect.expand(allowance).contains_rect(ink)) {
        Rect::NOTHING
    } else {
        ink
    }
}

/// Check actual paint, independently of the registry. egui tooltips that declare themselves
/// noninteractable in their Area are paint-only. All other later layers need a declaration.
pub(crate) fn audit_foreground(ctx: &Context, base: LayerId) {
    if !enabled() { return; }
    let regions = regions(ctx);
    let Some(chat) = regions.get("chat-surface").or_else(|| regions.get("chat")).copied() else { return };
    let mut audit = foreground(ctx);
    audit.unregistered.clear();
    let known = ctx.memory(|m| m.layer_ids().collect::<Vec<_>>());
    let base_index = known.iter().position(|layer| *layer == base);
    let mut graphics = ctx.graphics(Clone::clone);
    let mut checked_layers = known.clone();
    checked_layers.push(base);
    checked_layers.extend(audit.surfaces.values().map(|surface| surface.layer));
    checked_layers.sort_by_key(|layer| (layer.order, layer.id.value()));
    checked_layers.dedup();
    for layer in checked_layers {
        let Some(paint) = graphics.get_mut(layer) else { continue };
        if layer.order > base.order || layer.order == base.order && layer != base
            && known.iter().position(|l| *l == layer).is_none_or(|index| base_index.is_none_or(|base| index > base))
        {
            let transform = ctx.layer_transform_to_global(layer).unwrap_or_default();
            let painted = |entry: &egui::epaint::ClippedShape| {
                transform.mul_rect(entry.shape.visual_bounding_rect().intersect(entry.clip_rect))
            };
            if layer.order == Order::Tooltip && !audit.surfaces.values().any(|surface| surface.layer == layer)
                && egui::AreaState::load(ctx, layer.id).is_some_and(|area| !area.interactable)
            {
                let bounds = paint.all_entries().map(painted)
                    .filter(|rect| rect.is_positive() && rect.is_finite()).fold(Rect::NOTHING, Rect::union);
                if bounds.is_positive() {
                    audit.surfaces.insert(format!("tooltip.{:016x}", layer.id.value()), Overlay {
                        owner: "window", rect: bounds, hit: None, policy: OverlayPolicy::PaintOnly, layer,
                    });
                }
            }
            let declared: Vec<_> = audit.surfaces.values().filter(|surface| surface.layer == layer).collect();
            let unstated = paint.all_entries().map(|entry| {
                undeclared_paint(&entry.shape, entry.clip_rect, transform, chat, &declared)
            }).fold(Rect::NOTHING, Rect::union);
            if unstated.is_positive() {
                audit.unregistered.push((format!("{layer:?}"), unstated));
            }
        }
        *paint = Default::default();
    }
    // Raw layer painters do not appear in egui's area order. Inspect the remaining lists on
    // a clone. A marker at the start of each order preserves their rank through drain().
    let markers: Vec<_> = [Order::Background, Order::Middle, Order::Foreground, Order::Tooltip, Order::Debug].into_iter().map(|order| {
        let marker = LayerId::new(order, Id::unique(("foreground-audit-marker", order)));
        let rect = Rect::from_min_size(egui::pos2(-10000.0, order as u8 as f32), egui::Vec2::ZERO);
        graphics.entry(marker).add(rect, egui::Shape::Noop);
        (marker, rect)
    }).collect();
    let order: Vec<_> = markers.iter().map(|(layer, _)| *layer).collect();
    let mut later = false;
    let mut unmatched = Rect::NOTHING;
    for shape in graphics.drain(&order, &Default::default()) {
        if let Some((layer, _)) = markers.iter().find(|(_, marker)| *marker == shape.clip_rect) {
            later = layer.order >= base.order;
        } else if later {
            let rect = shape.shape.visual_bounding_rect().intersect(shape.clip_rect).intersect(chat);
            if rect.is_positive() && rect.is_finite() {
                unmatched = unmatched.union(rect);
            }
        }
    }
    if unmatched.is_positive() {
        audit.unregistered.push(("raw layer painter".into(), unmatched));
    }
    ctx.data_mut(|d| d.insert_temp(foreground_key(), audit));
}

#[cfg(test)]
pub(crate) fn chat_control(id: &str) -> bool {
    id.starts_with("thread.") || id.starts_with("transcript.") || id.starts_with("composer.")
}

fn r(v: Rect, origin: egui::Pos2) -> Value {
    let q = |x: f32| (f64::from(x) * 100.0).round() / 100.0;
    json!([q(v.min.x - origin.x), q(v.min.y - origin.y), q(v.width()), q(v.height())])
}

/// The file's content: `{scene, theme, viewport: [w, h], anchors: {id: {visual, hit?, text?}}}`,
/// boxes `[x, y, w, h]` from `origin`.
pub(crate) fn to_json(scene: &str, theme: &str, viewport: [f32; 2], origin: egui::Pos2, map: &BTreeMap<String, Anchor>, regions: &Regions, foreground: &Foreground) -> Value {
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
    let boxes: serde_json::Map<String, Value> = regions.iter()
        .filter_map(|(id, rect)| {
            let rect = rect.intersect(clip);
            rect.is_positive().then(|| (id.clone(), r(rect, origin)))
        }).collect();
    let owners: serde_json::Map<String, Value> = anchors.keys().filter_map(|id| {
        owner(id, regions).filter(|owner| boxes.contains_key(*owner)).map(|owner| (id.clone(), json!(owner)))
    }).collect();
    let surfaces: serde_json::Map<String, Value> = foreground.surfaces.iter().filter_map(|(id, surface)| {
        let rect = surface.rect.intersect(clip);
        rect.is_positive().then(|| (id.clone(), json!({
            "owner": surface.owner, "visual": r(rect, origin),
            "hit": surface.hit.map(|hit| r(hit.intersect(clip), origin)),
            "policy": surface.policy.name(),
        })))
    }).collect();
    let unregistered: Vec<_> = foreground.unregistered.iter().map(|(layer, rect)| {
        json!({ "layer": layer, "visual": r(*rect, origin) })
    }).collect();
    json!({ "scene": scene, "theme": theme, "viewport": viewport, "anchors": anchors, "regions": boxes,
        "regionOwners": owners, "overlaySurfaces": surfaces, "unregisteredForeground": unregistered })

}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{pos2, vec2};

    #[test]
    fn shell_foreground_audit_detects_unowned_area_and_raw_paint() {
        let ctx = Context::default();
        enable(true);
        let viewport = Rect::from_min_size(pos2(0.0, 0.0), vec2(300.0, 300.0));
        let size = vec2(36.0, 36.0);
        let first = Rect::from_min_size(pos2(60.0, 60.0), size);
        let second = Rect::from_min_size(pos2(160.0, 60.0), size);
        let third = Rect::from_min_size(pos2(240.0, 60.0), size);
        let area_id = Id::unique("unowned-area");
        let raw_layer = LayerId::new(Order::Foreground, Id::unique("unowned-raw-paint"));
        for _ in 0..2 {
            let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(viewport), ..Default::default() }, |ui| {
                clear(&ctx);
                region(&ctx, "chat-surface", viewport);
                let area = egui::Area::new(area_id).order(Order::Foreground).fixed_pos(first.min)
                    .show(&ctx, |ui| {
                        let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
                        ui.painter().rect_filled(rect, 0.0, egui::Color32::WHITE);
                    }).response;
                let painter = ctx.layer_painter(raw_layer);
                painter.rect_filled(second, 0.0, egui::Color32::WHITE);
                painter.rect_filled(third, 0.0, egui::Color32::WHITE);

                audit_foreground(&ctx, ui.layer_id());
                let missing = foreground(&ctx).unregistered;
                assert!(missing.iter().any(|(name, rect)| name == "raw layer painter" && rect.contains_rect(second)));
                if !missing.iter().any(|(_, rect)| *rect == first) {
                    // The first appearance of an egui Area is a non-painting sizing pass.
                    return;
                }
                assert_eq!(missing.len(), 2, "{missing:?}");
                surface(&ctx, area.layer_id, "test.area", "chat", first, OverlayPolicy::Transient);
                surface(&ctx, raw_layer, "test.raw", "chat", second, OverlayPolicy::PaintOnly);
                audit_foreground(&ctx, ui.layer_id());
                let missing = foreground(&ctx).unregistered;
                assert_eq!(missing.len(), 1, "{missing:?}");
                assert_eq!(missing[0].1, third, "another plate on the same layer also needs a declaration");
                surface(&ctx, raw_layer, "test.third", "chat", third, OverlayPolicy::Clear);
                audit_foreground(&ctx, ui.layer_id());
                assert!(foreground(&ctx).unregistered.is_empty());
            });
            out.textures_delta.clear();
        }
        assert!(foreground(&ctx).surfaces.contains_key("test.area"), "the Area painted in the settled frame");
    }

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
        let json = to_json("test", "light", [50.0, 50.0], view.min, &snapshot, &Regions::new(), &Foreground::default());
        assert_eq!(json["anchors"].as_object().unwrap().len(), 1);
        assert_eq!(json["anchors"]["clipped"]["visual"], serde_json::json!([45.0, 0.0, 5.0, 20.0]));
    }

    #[test]
    fn the_file_keeps_ids_and_boxes_from_the_origin() {
        let mut m = BTreeMap::new();
        let a = Anchor { visual: Rect::from_min_size(pos2(34.0, 44.5), vec2(280.0, 48.0)), hit: None, text: Some(Rect::from_min_size(pos2(70.0, 50.0), vec2(100.25, 17.0))) };
        m.insert("sheet.rows.sidebar-row.rest".to_owned(), a);
        let v = to_json("ux-states-rows", "dark", [1280.0, 800.0], pos2(10.0, 20.0), &m, &Regions::new(), &Foreground::default());
        assert_eq!(v["scene"], "ux-states-rows");
        assert_eq!(v["viewport"], json!([1280.0, 800.0]));
        let a = &v["anchors"]["sheet.rows.sidebar-row.rest"];
        assert_eq!(a["visual"], json!([24.0, 24.5, 280.0, 48.0]));
        assert_eq!(a["text"], json!([60.0, 30.0, 100.25, 17.0]));
        assert!(a.get("hit").is_none());
    }
}
