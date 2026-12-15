//! What sits around messages in the transcript: the user's bubble (D155), a message's time
//! shown while it is hovered (D154), and the line a finished turn folds into (D156).

use egui::{self, Margin, Rect, Sense, UiBuilder, pos2, vec2};
use hird_core::activity::Block;
use hird_core::time::Zone;
use hird_core::transcript::Transcript;
use hird_protocol::{Item, ItemBody};

use crate::theme::{self, Palette, size};

/// The widest a user's bubble gets, as a share of the column. It sits at the column's right
/// edge and hugs a short message.
pub(crate) const BUBBLE_SHARE: f32 = 0.75;
/// The bubble's inner margins: 8 × 12 (spec-shell §4).
pub(crate) const BUBBLE_MARGIN: Margin = Margin::symmetric(12, 8);
/// The line kept free under every message for its time, so showing it moves nothing.
pub(crate) const STAMP_LINE: f32 = hird_core::design::text::CAPTION.line;

/// The space a block keeps under itself for its time.
pub(crate) fn stamp_space(b: &Block) -> f32 {
    if matches!(b, Block::User { .. } | Block::Task { .. } | Block::Prose { .. }) { STAMP_LINE } else { 0.0 }
}

/// The user's bubble: the `user_bg` fill, right-aligned in the column, as wide as its text
/// (`natural`, from [`crate::markdown::natural_width`]) up to [`BUBBLE_SHARE`] of the column;
/// a message with code, a table, a paste or files takes the full share.
pub(crate) fn bubble(ui: &mut egui::Ui, p: &Palette, natural: Option<f32>, add: impl FnOnce(&mut egui::Ui)) -> Rect {
    let column = ui.available_width();
    let margin = f32::from(BUBBLE_MARGIN.left + BUBBLE_MARGIN.right);
    let max = (column * BUBBLE_SHARE).max(column.min(240.0));
    // A little slack so a measured line never wraps on rounding.
    let inner = natural.map_or(max - margin, |w| (w.ceil() + 2.0).min(max - margin)).max(16.0);
    let top = ui.cursor().min.y;
    let right = ui.max_rect().right();
    let rect = Rect::from_min_max(pos2(right - inner - margin, top), pos2(right, ui.max_rect().bottom().max(top + 1.0)));
    ui.scope_builder(UiBuilder::new().max_rect(rect), |ui| {
        egui::Frame::NONE
            .fill(p.user_bg)
            .corner_radius(8)
            .inner_margin(BUBBLE_MARGIN)
            .show(ui, |ui| {
                ui.set_width(inner);
                add(ui)
            })
            .response.rect
    }).inner
}

/// When a message was written: the user's when sent, the agent's when finished.
pub(crate) fn message_time(b: &Block, t: &Transcript) -> Option<i64> {
    let (Block::User { index } | Block::Task { index } | Block::Prose { index }) = b else { return None };
    item_time(t.items().get(*index)?)
}

pub(crate) fn item_time(item: &Item) -> Option<i64> {
    let at = match &item.body {
        ItemBody::AgentMessage(_) if item.status == hird_protocol::ItemStatus::InProgress => return None,
        ItemBody::AgentMessage(_) => item.completed_at.as_ref().or(item.started_at.as_ref()),
        ItemBody::MeshReceived(r) => item.started_at.as_ref().or(Some(&r.message.sent_at)),
        ItemBody::UserMessage(_) => item.started_at.as_ref().or(item.completed_at.as_ref()),
        _ => None,
    };
    at.and_then(hird_core::time::secs)
}

/// A message's time, small and secondary, in the line kept free under it (`drawn` is the
/// message's own rectangle). The user's sits at the right, under the bubble; the agent's at
/// the left.
pub(crate) fn stamp(ui: &egui::Ui, p: &Palette, drawn: Rect, at: i64, now: i64, zone: Zone, right: bool) -> Rect {
    let text = hird_core::time::message_time(now, at, zone);
    let g = ui.fonts_mut(|f| f.layout_no_wrap(text, theme::ui(size::SMALL - 0.5), p.text2));
    let y = drawn.bottom() + (STAMP_LINE - g.size().y) / 2.0;
    let x = if right { drawn.right() - g.size().x - 2.0 } else { drawn.left() + 2.0 };
    let r = Rect::from_min_size(pos2(x, y), g.size());
    ui.painter().galley(r.min, g, p.text2);
    r
}

/// The message's context-menu response sits under its text and inline controls. Use the
/// bubble's actual bounds for primary clicks, even though the context menu covers the row.
#[allow(clippy::too_many_arguments, reason = "timestamp layout and source state")]
pub(crate) fn source_stamp(
    ui: &egui::Ui, p: &Palette, drawn: Rect, bubble: Rect, at: i64, now: i64, zone: Zone,
    item: &Item, response: &egui::Response, source: &hird_core::message::SourceDetails,
    hovered: bool, force_expanded: bool, selecting: bool,
) {
    let mut response = response.clone();
    response.rect = bubble;
    response.interact_rect = bubble.intersect(ui.clip_rect());
    let response = crate::ux::scroll_control(ui, response);
    let id = response.id;
    let hit = response.interact_rect;
    let mut expanded = force_expanded || ui.data(|data| data.get_temp(id).unwrap_or(false));
    if source_clicked(ui, &response, selecting) {
        expanded = !expanded;
        ui.data_mut(|data| data.insert_temp(id, expanded));
    }
    let time = hird_core::time::message_time(now, at, zone);
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, expanded, source.caption(&time, true)));
    let area = Rect::from_min_max(pos2(drawn.left(), drawn.bottom()), pos2(drawn.right() - 2.0, drawn.bottom() + STAMP_LINE));
    if expanded || hovered || response.has_focus() {
        let text = source.caption(&time, expanded);
        let galley = crate::widgets::elided(ui, &text, &theme::ui(size::SMALL - 0.5), p.text2, area.width());
        if galley.elided {
            response.clone().on_hover_text(text);
        }
        let pos = pos2(area.right() - galley.size().x, area.center().y - galley.size().y / 2.0);
        ui.painter().galley(pos, galley, p.text2);
    }
    if hit.is_positive() && response.has_focus() && crate::ux_side::last_input_was_key(ui.ctx()) {
        crate::ux::focus_ring(ui.painter(), hit, p.focus);
    }
    crate::anchors::record_visible(ui.ctx(), ui.clip_rect(), format!("transcript.source.{}", item.id),
        crate::anchors::Anchor { visual: bubble.union(area), hit: Some(hit), text: None });
}

/// A second press in the selection system's click window can select by word or line.
/// Wait out that window before opening details from a pointer click.
fn source_clicked(ui: &egui::Ui, response: &egui::Response, selecting: bool) -> bool {
    use std::time::Duration;

    let press_id = response.id.with("source-press");
    let pending_id = response.id.with("source-pending");
    let hit = response.interact_rect;
    let (pressed, down, released, pos, now, unmodified) = ui.input(|i| (
        i.pointer.primary_pressed(), i.pointer.primary_down(), i.pointer.primary_released(),
        i.pointer.interact_pos(), i.time, i.modifiers.is_none(),
    ));
    let (delay, slop) = ui.ctx().options(|o| (o.input_options.max_double_click_delay, o.input_options.max_click_dist));
    let primary = egui::PointerButton::Primary;
    let click = response.clicked_by(primary);
    let explicit = response.clicked() && !click;
    let single = click && unmodified
        && !response.double_clicked_by(primary) && !response.triple_clicked_by(primary);
    let click_pos = response.interact_pointer_pos().filter(|pos| hit.contains(*pos));
    let (confirmed, queued, next) = ui.data_mut(|data| {
        let mut pending = data.remove_temp::<Vec<(f64, egui::Pos2)>>(pending_id).unwrap_or_default();
        if selecting || explicit {
            pending.clear();
        }
        if pressed {
            data.insert_temp(press_id, pos.is_some_and(|pos| hit.contains(pos)));
        }
        let count = pending.len();
        pending.retain(|(deadline, original)| {
            !(pressed && now < *deadline && pos.is_some_and(|pos| original.distance(pos) <= slop))
        });
        let repeated_press = count != pending.len();
        let count = pending.len();
        if !down {
            pending.retain(|(deadline, _)| now < *deadline);
        }
        let confirmed = (count - pending.len()) % 2 != 0;
        let queued = single && !selecting && !explicit && !repeated_press
            && data.get_temp(press_id).unwrap_or(false) && click_pos.is_some();
        if let Some(pos) = click_pos.filter(|_| queued) {
            pending.push((now + delay, pos));
        }
        if released {
            data.remove::<bool>(press_id);
        }
        let next = pending.iter().find_map(|(deadline, _)| (*deadline > now).then_some(*deadline));
        if !pending.is_empty() {
            data.insert_temp(pending_id, pending);
        }
        (confirmed, queued, next)
    });
    if let Some(deadline) = next {
        ui.ctx().request_repaint_after(Duration::from_secs_f64(deadline - now));
    }
    if queued {
        response.request_focus();
    }
    if explicit {
        response.request_focus();
    }
    explicit || confirmed
}

/// `Worked for 3m 18s · 3 steps`: the folded work of a finished turn, a 28-high row whose text
/// sits on the column's edge (its fill reaches 8 beyond it); the whole row is the toggle, no
/// glyph. A failed turn's line is in the failed colour and its error stays under it.
#[allow(clippy::too_many_arguments, reason = "the folded turn's facts")]
pub(crate) fn worked_line(ui: &mut egui::Ui, p: &Palette, text: &str, steps: usize, failed: bool, error: Option<&str>, expanded: bool, key: &str) -> egui::Response {
    use hird_core::design::{row, space};
    let (alloc, _) = ui.allocate_exact_size(vec2(ui.available_width(), row::ACTIVITY), Sense::hover());
    let rect = alloc.expand2(vec2(space::S, 0.0));
    let resp = crate::ux::interact(ui, crate::ux::trim_hit_width(ui, rect), ui.scope_id().with(("worked", key)), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let st = crate::ux::with_forced(ui.ctx(), &format!("transcript.row.~worked:{key}"), crate::ux::interaction(&resp));
    // The accessible name keeps what it holds; the line shows the generic part on hover only.
    let full = hird_core::turns::worked_label(text, steps);
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, expanded, &full));
    let label = hird_core::turns::worked_label_at(text, steps, st.hovered || st.focused);
    let color = if failed { p.failed } else { p.text2 };
    let painted = crate::ux::worked_line_in(ui, p, rect, st, &label, color);
    crate::anchors::record_visible(ui.ctx(), ui.clip_rect(), format!("transcript.row.~worked:{key}"), painted);
    if let Some(e) = error {
        worked_error(ui, p, e);
    }
    resp
}

/// A failed turn's error under its **Worked for** line. While the line is pinned at the top of
/// the transcript (sticky), the error keeps scrolling with the content below it.
pub(crate) fn worked_error(ui: &mut egui::Ui, p: &Palette, error: &str) -> egui::Response {
    ui.label(egui::RichText::new(error).font(theme::ui(hird_core::design::text::UI.size)).color(p.failed))
}
