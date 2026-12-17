//! **Updates** on the desktop (updates-gist): the envelope beside New opens it instead of
//! marking everything read at once. It is the Android feed in a dialog: one thread at a time —
//! every unread thread and every thread with a pending request, waiting ones first, then the
//! most recent — with the agent's gist of its last turn and what it needs. **Keep unread** moves
//! on, **Mark as read** clears that thread's mark and moves on (**Next** for a thread that is
//! only waiting), **Previous** steps back, and **Mark all as read** does what the envelope did.
//!
//! The cards come from the controller's `threadUpdates` view (the one Android draws), so both
//! clients list the same threads with the same words. The window takes no request feed, so its
//! waiting threads come from the attention map (`thread_updates::desktop_view`) and are answered
//! in the thread (**Answer**); Allow once / Deny in place shows only when a feed is there.

use std::collections::HashMap;

use egui::{Color32, Sense, Stroke, Ui, vec2};
use hird_core::attention::AttentionMap;
use hird_core::design::{line, radius, row, space, text};
use hird_core::dialog_view::{Action as DialogAction, Block, DialogView, DialogWidth, Tone};
use hird_core::key::ThreadKey;
use hird_protocol::Address;
use serde_json::Value;

use crate::app::{Action, HirdApp};
use crate::theme::Palette;
use crate::ux_dialog::{self, EmbedKind, EmbeddedControl, Event};

/// The dialog host's id.
pub(crate) const DIALOG_ID: &str = "updates";
const CARD: &str = "card";
const W_LABELS: [(&str, &str); 5] = [("what", "WHAT"), ("why", "WHY"), ("who", "WHO"), ("when", "WHEN"), ("where", "WHERE")];

/// One opening of Updates: the queue it has shown and where it is in it. A card read or
/// answered elsewhere keeps its place (its last copy) so Previous still finds it.
#[derive(Debug, Default)]
pub(crate) struct Session {
    queue: Vec<ThreadKey>,
    index: usize,
    last: HashMap<ThreadKey, Value>,
    /// Why the last answer from a card did not go (the request changed, the hub is away).
    error: Option<String>,
}

impl Session {
    /// A session whose first card is `key` (a screenshot scene).
    pub(crate) fn starting_at(key: ThreadKey) -> Self {
        Self { queue: vec![key], ..Self::default() }
    }

    /// The thread of the card shown now, if any.
    #[cfg(test)]
    pub(crate) fn current(&self) -> Option<&ThreadKey> {
        self.queue.get(self.index)
    }
}

/// What a press inside a card asks for.
enum Press {
    Open(ThreadKey),
    Answer(ThreadKey),
    Decide(ThreadKey, String, u64, &'static str),
}

/// The live `threadUpdates` items, by thread, in the controller's order.
fn live(app: &HirdApp) -> (Vec<(ThreadKey, Value)>, Option<u64>, i64) {
    let view = crate::view_controller::thread_updates::desktop_view(app, &AttentionMap::compute(&app.client.state));
    let items = view["items"].as_array().into_iter().flatten()
        .filter_map(|i| Some((ThreadKey::from_address(&Address(i["id"].as_str()?.to_owned()))?, i.clone())))
        .collect();
    (items, view["revision"].as_u64(), view["clockSkew"].as_i64().unwrap_or(0))
}

pub(crate) fn show(ctx: &egui::Context, app: &mut HirdApp, actions: &mut Vec<Action>) {
    let Some(mut s) = app.ui.updates.take() else { return };
    let (items, revision, skew) = live(app);
    for (key, item) in &items {
        s.last.insert(key.clone(), item.clone());
        if !s.queue.contains(key) {
            s.queue.push(key.clone());
        }
    }
    let live: HashMap<&ThreadKey, &Value> = items.iter().map(|(k, v)| (k, v)).collect();
    let current = s.queue.get(s.index).cloned();
    let card = current.as_ref().and_then(|k| live.get(k).copied().or_else(|| s.last.get(k)).cloned());
    // A card that left the list (read here or elsewhere) is shown as read.
    let unread = current.as_ref().and_then(|k| live.get(k)).is_some_and(|i| i["unseen"].as_bool() == Some(true));
    let any_unread = !hird_core::sidebar::all_unseen_keys(&app.client.state).is_empty();
    let remaining = s.queue.len().saturating_sub(s.index);

    let mut view = DialogView::new(DIALOG_ID, "Updates", DialogWidth::Form);
    if let Some(e) = &s.error {
        view.body.push(Block::Status { tone: Tone::Error, text: e.clone() });
    }
    // Previous only once there is a card behind; Mark all as read only while one is unread.
    let previous = (s.index > 0).then(|| DialogAction::quiet("previous", "Previous"));
    let mark_all = any_unread.then(|| DialogAction::quiet("mark-all", hird_core::sidebar::MARK_ALL_READ));
    if card.is_some() {
        view.body.push(Block::Embedded { name: CARD.into() });
        view.actions = [
            Some(DialogAction::primary("next", if unread { "Mark as read" } else { "Next" })),
            Some(DialogAction::quiet("keep", "Keep unread")),
            previous,
            mark_all,
            Some(DialogAction::close()),
        ].into_iter().flatten().collect();
    } else {
        view.body.push(Block::Status { tone: Tone::Info, text: "You're all caught up".into() });
        view.body.push(Block::prose("No unread threads and nothing waiting for you."));
        view.actions = [previous, Some(DialogAction::close())].into_iter().flatten().collect();
    }

    let p = app.p;
    let target_name = current.as_ref().map(|k| app.client.state.target_name(&k.target));
    let mut press = None;
    let mut draw = |ui: &mut Ui, _name: &str| match (&card, &current) {
        (Some(item), Some(key)) => {
            let (controls, pressed) = card_ui(ui, &p, key, item, unread, remaining, revision, skew, target_name.as_deref());
            press = press.take().or(pressed);
            controls
        }
        _ => Vec::new(),
    };
    let events = ux_dialog::show_with(ctx, &p, &view, Some(&mut draw));
    let mut keep = true;
    for e in events {
        let Event::Action(a) = e else { continue };
        match a.as_str() {
            "next" => {
                if unread && let Some(k) = &current {
                    actions.push(Action::MarkRead(vec![k.clone()]));
                }
                s.index += 1;
                s.error = None;
            }
            "keep" => {
                s.index += 1;
                s.error = None;
            }
            "previous" => {
                s.index = s.index.saturating_sub(1);
                s.error = None;
            }
            "mark-all" => {
                actions.push(Action::MarkRead(hird_core::sidebar::all_unseen_keys(&app.client.state)));
                keep = false;
            }
            _ => keep = false,
        }
    }
    match press {
        Some(Press::Open(k)) => {
            actions.push(Action::Open(k));
            keep = false;
        }
        Some(Press::Answer(k)) => {
            actions.push(Action::OpenRequest(k));
            keep = false;
        }
        Some(Press::Decide(k, request, revision, decision)) => {
            let location = hird_protocol::attach::RequestLocation { target: k.target.clone(), thread_id: k.thread.clone(), request_id: request.into() };
            app.client.browser_interaction(Some(&k));
            s.error = app.client.respond_request_feed(&location, revision, Some(decision)).err();
        }
        None => {}
    }
    if keep {
        app.ui.updates = Some(s);
    }
}

fn tone_ink(p: &Palette, tone: Option<&str>) -> Color32 {
    match tone {
        Some("needsYou") => p.needs,
        Some("running") => p.running,
        Some("failed") => p.failed,
        Some("done") => p.done,
        _ => p.text2,
    }
}

fn label(ui: &mut Ui, s: &str, t: hird_core::design::Type, c: Color32) {
    let w = ui.available_width();
    let g = ux_dialog::wrapped(ui, s, t, c, w);
    let (rect, _) = ui.allocate_exact_size(g.size(), Sense::hover());
    ui.painter().galley(rect.min, g, c);
}

fn str_of<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v[k].as_str().filter(|s| !s.is_empty())
}

/// "now", "5m", "3h", "2d" since `secs` (Unix, on the controller's clock).
fn age(secs: Option<i64>, skew: i64) -> String {
    let Some(at) = secs else { return String::new() };
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0));
    let d = (now + skew - at).max(0);
    match d {
        0..60 => "now".into(),
        60..3600 => format!("{}m", d / 60),
        3600..86_400 => format!("{}h", d / 3600),
        _ => format!("{}d", d / 86_400),
    }
}

#[allow(clippy::too_many_arguments, reason = "one card's inputs")]
fn card_ui(
    ui: &mut Ui, p: &Palette, key: &ThreadKey, item: &Value, unread: bool, remaining: usize,
    revision: Option<u64>, skew: i64, target_name: Option<&str>,
) -> (Vec<EmbeddedControl>, Option<Press>) {
    let mut controls = Vec::new();
    let mut press = None;
    let mut control = |r: &egui::Response, name: &str| controls.push(EmbeddedControl { id: r.id, kind: EmbedKind::Other, name: name.into(), enabled: true });
    ui.spacing_mut().item_spacing = vec2(space::S, space::XS);
    // The thread: its state, title, and where it is.
    ui.horizontal(|ui| {
        let tone = item["tone"].as_str();
        if let Some(word) = str_of(item, "status") {
            label_line(ui, word, text::CAPTION, tone_ink(p, tone));
        }
        if unread {
            label_line(ui, "Unread", hird_core::design::Type { bold: true, ..text::CAPTION }, p.unseen);
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            label_line(ui, &if remaining == 1 { "1 left".to_owned() } else { format!("{remaining} left") }, text::CAPTION, p.text2);
            let a = age(item["updatedAt"].as_i64(), skew);
            if !a.is_empty() {
                label_line(ui, &a, text::CAPTION, p.text2);
            }
        });
    });
    label(ui, str_of(item, "title").unwrap_or("Untitled"), text::SECTION, p.text);
    let place = [target_name.or(str_of(item, "target")), str_of(item, "project"), str_of(item, "branch")].into_iter().flatten().collect::<Vec<_>>().join(" · ");
    if !place.is_empty() {
        label(ui, &place, text::CAPTION, p.text2);
    }
    let who = [str_of(item, "providerName"), str_of(item, "model"), str_of(item, "detail")].into_iter().flatten().collect::<Vec<_>>().join(" · ");
    if !who.is_empty() {
        label(ui, &who, text::CAPTION, p.text2);
    }
    ui.add_space(space::S);
    let (rule, _) = ui.allocate_exact_size(vec2(ui.available_width(), line::HAIRLINE), Sense::hover());
    ui.painter().hline(rule.x_range(), rule.center().y, Stroke::new(line::HAIRLINE, p.border));
    ui.add_space(space::S);

    // The agent's gist of its turn: the five W's it gave, in order.
    let gist = &item["gist"];
    if gist.is_object() {
        for (k, name) in W_LABELS {
            let Some(value) = str_of(gist, k) else { continue };
            ui.horizontal_top(|ui| {
                let (slot, _) = ui.allocate_exact_size(vec2(56.0, text::UI.line), Sense::hover());
                let g = ux_dialog::wrapped(ui, name, hird_core::design::Type { bold: true, ..text::CAPTION }, p.text2, slot.width());
                ui.painter().galley(egui::pos2(slot.left(), slot.center().y - g.size().y / 2.0), g, p.text2);
                ui.vertical(|ui| label(ui, value, text::UI, p.text));
            });
        }
        if let Some(at) = gist["at"].as_i64() {
            label(ui, &format!("Gist from the agent · {}", age(Some(at), skew)), text::CAPTION, p.text2);
        }
    } else {
        label(ui, "The agent left no gist for its last turn.", text::CAPTION, p.text2);
        if let Some(preview) = str_of(item, "preview") {
            label(ui, preview, text::UI, p.text);
        }
    }

    // What it needs: the questions asked in plain text, then the pending requests.
    let asked: Vec<&str> = gist["questions"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let requests = item["requests"].as_array().cloned().unwrap_or_default();
    if !asked.is_empty() || !requests.is_empty() {
        ui.add_space(space::M);
        label(ui, "Needs your answer", text::ROW_TITLE, p.text);
    }
    for (i, q) in asked.iter().enumerate() {
        request_box(ui, p, "Question", q, |ui| {
            let r = crate::widgets::plain(ui, p, "Reply", None);
            control(&r, &format!("Reply to question {}", i + 1));
            if r.clicked() {
                press = Some(Press::Open(key.clone()));
            }
        });
    }
    for r in &requests {
        let request = r["requestId"].as_str().unwrap_or_default().to_owned();
        request_box(ui, p, r["kind"].as_str().unwrap_or("Request"), r["title"].as_str().unwrap_or_default(), |ui| {
            match revision.filter(|_| r["decisions"].as_bool() == Some(true)) {
                Some(rev) => {
                    let allow = crate::widgets::primary(ui, p, "Allow once", None);
                    control(&allow, "Allow once");
                    let deny = crate::widgets::plain(ui, p, "Deny", None);
                    control(&deny, "Deny");
                    if allow.clicked() {
                        press = Some(Press::Decide(key.clone(), request.clone(), rev, "allow"));
                    } else if deny.clicked() {
                        press = Some(Press::Decide(key.clone(), request.clone(), rev, "deny"));
                    }
                }
                None => {
                    let answer = crate::widgets::primary(ui, p, "Answer", None);
                    control(&answer, "Answer");
                    if answer.clicked() {
                        press = Some(Press::Answer(key.clone()));
                    }
                }
            }
        });
    }
    ui.add_space(space::S);
    let open = crate::widgets::plain(ui, p, "Open thread", None);
    control(&open, "Open thread");
    if open.clicked() {
        press = Some(Press::Open(key.clone()));
    }
    (controls, press)
}

/// A line of text that takes only its own width (for rows).
fn label_line(ui: &mut Ui, s: &str, t: hird_core::design::Type, c: Color32) {
    let g = ui.fonts_mut(|f| f.layout_no_wrap(s.to_owned(), crate::ux::font(t), c));
    let (rect, _) = ui.allocate_exact_size(g.size(), Sense::hover());
    ui.painter().galley(rect.min, g, c);
}

/// A pending request or a question, on a raised plate with its actions under it.
fn request_box(ui: &mut Ui, p: &Palette, kind: &str, body: &str, actions: impl FnOnce(&mut Ui)) {
    ui.add_space(space::XS);
    egui::Frame::new().fill(p.raised).stroke(Stroke::new(line::HAIRLINE, p.border)).corner_radius(radius::CONTROL)
        .inner_margin(space::M).show(ui, |ui| {
            ui.set_width(ui.available_width());
            label(ui, kind, hird_core::design::Type { bold: true, ..text::CAPTION }, p.text2);
            label(ui, body, text::UI, p.text);
            ui.add_space(space::XS);
            ui.horizontal(|ui| {
                ui.set_min_height(row::ONE);
                actions(ui);
            });
        });
}
