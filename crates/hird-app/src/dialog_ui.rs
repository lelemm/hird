//! External dialogs in the egui window (docs/16-external-dialogs.md, docs/07-ui.md#external-dialogs):
//! one generic renderer that walks the integrator's layout tree, used by the request card in a
//! thread and by the inbox dialog opened from Needs you. Every decision — defaults, validation,
//! the answer, its summary, the source line — comes from [`hird_core::dialogs`].
//!
//! The tree is drawn on the dialog tokens (the UX refresh, stage 3 B): type roles, 16 between a
//! column's parts, label (caption, secondary) · 4 · control, 32-high inputs, the S1 selector on
//! the shared flat menu, the checkbox and toggle from the sheet, a choice list with the check in
//! the leading slot (no radios), tables by the table rule, status text whose glyph carries the
//! tone (never tinted), no borders outside the border policy, no chevrons. In the inbox dialog
//! the tree is the body of a [`hird_core::dialog_view::DialogView`] on the dialog host ([`inbox_modal`]): the host owns
//! the frame, the keys and the focus, and the tree's buttons are its action row.

use crate::anchors::PopupSurface as _;
use egui::{Rect, Sense, Ui, pos2, vec2};
use hird_core::design::{Interaction, depth, icon, line, menu, row, space, text};
use hird_core::dialog_view::{INBOX_ACTION_PREFIX, INBOX_ID, inbox as inbox_view, inbox_layout};
use hird_core::dialogs::{self, ButtonStyle, DialogDraft, DraftValue, NEWER_HIRD};
use hird_protocol::attach::RequestLocation;
use hird_protocol::dialog_tree;
use hird_protocol::{DialogNode, DialogRequest, DialogTextStyle, DialogTextTone, RequestState};

use crate::app::{Action, HirdApp};
use crate::theme::Palette;
use crate::ux::{self, font};
use crate::ux_dialog::{self, EmbedKind, EmbeddedControl, Event};
use crate::ux_side::{self, Entry, MenuRow};

/// How the tree is drawn this pass.
struct Walk<'a> {
    p: &'a Palette,
    enabled: bool,
    /// In the dialog host: its buttons are the host's action row, not drawn in the tree.
    hosted: bool,
    pressed: Option<String>,
    file_action: Option<(String, bool)>,
    /// The controls drawn, in order, with what the host needs to know of each (its Tab order,
    /// its rules for Enter and the opening focus, their names).
    focus: Vec<EmbeddedControl>,
    /// The values that are not valid as they stand, by input id (shown under them live).
    live: std::collections::BTreeMap<String, String>,
    /// In the host: the dialog's anchor prefix (`dialog.inbox`), for each input's anchor.
    anchor: Option<String>,
}

impl Walk<'_> {
    /// Notes a control drawn: its place in the order, its kind and name; its accessible name
    /// (`name`, its label — the value, if any, is the node's own); in the host, its anchor
    /// (`<dialog>.field.<input id>`).
    fn note(&mut self, ui: &Ui, resp: &egui::Response, kind: EmbedKind, name: &str, part: Option<&str>) {
        let enabled = resp.enabled() && resp.sense.is_focusable();
        self.focus.push(EmbeddedControl { id: resp.id, kind, name: name.to_owned(), enabled });
        if !name.is_empty() {
            let label = name.to_owned();
            ui.ctx().accesskit_node_builder(resp.id, |b| b.set_label(label));
        }
        if let (Some(prefix), Some(part)) = (&self.anchor, part) {
            crate::anchors::record(ui.ctx(), format!("{prefix}.field.{part}"), crate::anchors::Anchor { visual: resp.rect, hit: Some(resp.rect), text: None });
        }
    }

    /// The problem to show under an input: the last press's, else its value's as it stands.
    fn problem<'d>(&'d self, draft: &'d DialogDraft, id: &str) -> Option<&'d String> {
        draft.problems.get(id).or_else(|| self.live.get(id))
    }
}

/// Draws the dialog's layout (in a request card); returns the id of the button pressed.
pub(crate) fn layout(ui: &mut Ui, p: &Palette, d: &DialogRequest, draft: &mut DialogDraft, salt: &str) -> (Option<String>, Option<(String, bool)>) {
    let (button, _, file) = layout_in(ui, p, d, draft, salt, false);
    (button, file)
}

/// Draws the layout; `hosted`, its buttons are left to the dialog host. Returns the button
/// pressed and the controls drawn, in order.
fn layout_in(ui: &mut Ui, p: &Palette, d: &DialogRequest, draft: &mut DialogDraft, salt: &str, hosted: bool) -> (Option<String>, Vec<EmbeddedControl>, Option<(String, bool)>) {
    let live = dialogs::value_problems(&d.layout, draft);
    let anchor = hosted.then(|| format!("dialog.{INBOX_ID}"));
    let mut w = Walk { p, enabled: dialogs::answerable(d), hosted, pressed: None, file_action: None, focus: Vec::new(), live, anchor };
    ui.spacing_mut().item_spacing = vec2(space::S, depth::DIALOG_GROUP_GAP);
    if let Some(problem) = draft.problems.get("").cloned() {
        status(ui, p, Some(&DialogTextTone::Error), &problem);
    }
    ui.push_id(("dialog", salt), |ui| node(ui, &mut w, &d.layout, draft));
    (w.pressed, w.focus, w.file_action)
}

fn number(n: Option<&serde_json::Number>) -> Option<f32> {
    #[allow(clippy::cast_possible_truncation, reason = "a UI gap in points")]
    n.and_then(serde_json::Number::as_f64).map(|v| v.clamp(0.0, 64.0) as f32)
}

/// One line of text, wrapped at the room there is, in a type role.
fn text_line(ui: &mut Ui, s: &str, t: hird_core::design::Type, c: egui::Color32) -> egui::Response {
    let g = ux_dialog::wrapped(ui, s, t, c, ui.available_width());
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), g.size().y.max(t.line)), Sense::hover());
    ui.painter().galley(r.min, g, c);
    resp
}

/// Text with a tone: the glyph in a 16 slot carries it, the text stays primary (a muted tone is
/// secondary text, no glyph).
fn status(ui: &mut Ui, p: &Palette, tone: Option<&DialogTextTone>, s: &str) {
    let glyph = match tone {
        Some(DialogTextTone::Warning) => Some((icon::WARNING, p.needs)),
        Some(DialogTextTone::Error) => Some((icon::ERROR, p.failed)),
        Some(DialogTextTone::Success) => Some((icon::CHECK, p.done)),
        _ => None,
    };
    let Some((code, c)) = glyph else {
        let ink = if matches!(tone, Some(DialogTextTone::Muted)) { p.text2 } else { p.text };
        text_line(ui, s, text::UI, ink);
        return;
    };
    let w = ui.available_width();
    let g = ux_dialog::wrapped(ui, s, text::UI, p.text, w - row::SLOT - row::GAP);
    let (r, _) = ui.allocate_exact_size(vec2(w, g.size().y.max(text::UI.line)), Sense::hover());
    ux::glyph(ui.painter(), pos2(r.left() + row::SLOT / 2.0, r.top() + text::UI.line / 2.0), row::ICON, code, c);
    ui.painter().galley(pos2(r.left() + row::SLOT + row::GAP, r.top()), g, p.text);
}

/// An input's label above it (caption, secondary; ` *` when required).
fn input_header(ui: &mut Ui, p: &Palette, n: &DialogNode) {
    if let Some(caption) = inbox_layout::caption(n) {
        text_line(ui, &caption, text::CAPTION, p.text2);
    }
}

/// Its help (caption, secondary) and its problem (caption, failed) under it.
fn input_footer(ui: &mut Ui, w: &Walk<'_>, n: &DialogNode, draft: &DialogDraft) {
    let Some(i) = dialog_tree::input(n) else { return };
    if let Some(h) = &i.help {
        text_line(ui, h, text::CAPTION, w.p.text2);
    }
    if let Some(problem) = w.problem(draft, &i.id) {
        text_line(ui, problem, text::CAPTION, w.p.failed);
    }
}

/// An input's accessible name: its label, else its id.
fn name_of(n: &DialogNode) -> String {
    dialog_tree::input(n).map(|i| i.label.clone().unwrap_or_else(|| i.id.clone())).unwrap_or_default()
}

/// An input with its label and footer, `space::LABEL_GAP` (4) apart: the group grammar.
fn labelled(ui: &mut Ui, w: &mut Walk<'_>, n: &DialogNode, draft: &mut DialogDraft, control: impl FnOnce(&mut Ui, &mut Walk<'_>, &mut DialogDraft)) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = space::LABEL_GAP;
        input_header(ui, w.p, n);
        control(ui, w, draft);
        input_footer(ui, w, n, draft);
    });
}

/// A 32-high field (or `lines` × 20 + 24) the width there is, at most 480.
#[allow(clippy::too_many_arguments, reason = "a field's draft, text and state")]
fn text_field(ui: &mut Ui, w: &mut Walk<'_>, id: &str, name: &str, draft: &mut DialogDraft, hint: &str, lines: u32, secret: bool, enabled: bool) {
    let width = ui.available_width().min(inbox_layout::FIELD_MAX);
    let (rect, _) = ui.allocate_exact_size(vec2(width, ux_dialog::field_h(lines)), Sense::hover());
    let wid = ui.scope_id().with(("field", id));
    let mut s = draft.text(id).to_owned();
    let hover = ui.interact(rect, wid.with("plate"), Sense::hover());
    let st = Interaction { hovered: hover.hovered(), invalid: w.problem(draft, id).is_some(), disabled: !enabled, ..Interaction::default() };
    let resp = ui.add_enabled_ui(enabled, |ui| ux_dialog::edit_text_with(ui, w.p, rect, wid, &mut s, hint, lines, st, secret)).inner;
    w.note(ui, &resp, EmbedKind::Field { lines }, name, Some(id));
    // Its anchor: the painted field, the editor inside it the hit.
    if let Some(prefix) = &w.anchor {
        crate::anchors::record(ui.ctx(), format!("{prefix}.field.{id}"), crate::anchors::Anchor { visual: rect, hit: Some(resp.rect), text: None });
    }
    if resp.changed() {
        draft.set(id, DraftValue::Text(s));
    }
}

fn node(ui: &mut Ui, w: &mut Walk<'_>, n: &DialogNode, draft: &mut DialogDraft) {
    let p = w.p;
    let on = |w: &Walk<'_>, i: &hird_protocol::DialogInput| w.enabled && i.disabled != Some(true);
    match n {
        DialogNode::Column(c) => {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = number(c.gap.as_ref()).unwrap_or(depth::DIALOG_GROUP_GAP);
                for child in &c.children {
                    node(ui, w, child, draft);
                }
            });
        }
        DialogNode::Row(c) => {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = number(c.gap.as_ref()).unwrap_or(space::S);
                for child in &c.children {
                    node(ui, w, child, draft);
                }
            });
        }
        DialogNode::Group(g) => {
            // A group is its label over its parts: no frame (the border policy).
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = space::LABEL_GAP;
                if let Some(l) = &g.label {
                    // Above its parts' own labels: the row title's weight.
                    text_line(ui, l, text::ROW_TITLE, p.text);
                }
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = depth::DIALOG_GROUP_GAP;
                    for child in &g.children {
                        node(ui, w, child, draft);
                    }
                });
            });
        }
        DialogNode::Divider(_) => {
            // Space, never a rule (the border policy).
            ui.add_space(space::S);
        }
        DialogNode::Text(t) => match t.style {
            Some(DialogTextStyle::Heading) => {
                text_line(ui, &t.text, text::SECTION, p.text);
            }
            Some(DialogTextStyle::Caption) => {
                text_line(ui, &t.text, text::CAPTION, p.text2);
            }
            Some(DialogTextStyle::Code) => {
                let g = ux_dialog::wrapped(ui, &t.text, text::MONO, p.text, ui.available_width() - space::M * 2.0);
                let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), g.size().y + space::M * 2.0), Sense::hover());
                ui.painter().rect_filled(r, hird_core::design::radius::CARD, p.code_bg);
                ui.painter().galley(r.min + vec2(space::M, space::M), g, p.text);
            }
            _ => status(ui, p, t.tone.as_ref(), &t.text),
        },
        DialogNode::Markdown(m) => {
            for para in m.text.split("\n\n") {
                crate::widgets::rich_inline(ui, p, para, p.text, text::UI.size);
            }
        }
        DialogNode::Image(img) => {
            // Images are not fetched by the window: the image glyph and the alternative text;
            // an HTTPS image is a link to it.
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = row::GAP;
                let (r, _) = ui.allocate_exact_size(vec2(row::SLOT, text::UI.line), Sense::hover());
                ux::glyph(ui.painter(), r.center(), row::ICON, icon::IMAGE, p.text2);
                if img.src.starts_with("https://") {
                    let r = ux::quiet_link(ui, p, &img.alt, text::UI.size);
                    w.note(ui, &r, EmbedKind::Other, "", None);
                    if r.clicked() {
                        ui.ctx().open_url(egui::OpenUrl::new_tab(&img.src));
                    }
                } else {
                    text_line(ui, &img.alt, text::UI, p.text2);
                }
            });
        }
        DialogNode::Link(l) => {
            let r = ux::quiet_link(ui, p, &l.label, text::UI.size);
            w.note(ui, &r, EmbedKind::Other, "", None);
            if r.clicked() {
                ui.ctx().open_url(egui::OpenUrl::new_tab(&l.url));
            }
        }
        DialogNode::List(l) => {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for item in &l.items {
                    text_line(ui, &format!("•  {item}"), text::UI, p.text);
                }
            });
        }
        DialogNode::Table(t) => table(ui, p, &t.columns, &t.rows),
        DialogNode::Progress(pr) => progress(ui, p, pr.value.as_ref().and_then(serde_json::Number::as_f64)),
        DialogNode::FileInput(input) => {
            labelled(ui, w, n, draft, |ui, w, draft| {
                let enabled = on(w, input);
                let label = draft.file_names.get(&input.id).map_or("Choose file…", String::as_str);
                let response = ui.add_enabled(enabled, egui::Button::new(label));
                w.note(ui, &response, EmbedKind::Choice, &name_of(n), Some(&input.id));
                if response.clicked() { w.file_action = Some((input.id.clone(), true)); }
                if draft.file_names.contains_key(&input.id) {
                    let remove = ui.add_enabled(enabled, egui::Button::new("Remove file"));
                    w.note(ui, &remove, EmbedKind::Choice, "Remove file", None);
                    if remove.clicked() { w.file_action = Some((input.id.clone(), false)); }
                }
            });
        }
        DialogNode::TextInput(t) => {
            let secret = dialog_tree::is_secret(n);
            let hint = inbox_layout::hint(n);
            let lines = inbox_layout::field_lines(n);
            let enabled = on(w, &t.input);
            let name = name_of(n);
            labelled(ui, w, n, draft, |ui, w, draft| text_field(ui, w, &t.input.id, &name, draft, hint, lines, secret, enabled));
        }
        DialogNode::Number(num) => {
            let enabled = on(w, &num.input);
            let name = name_of(n);
            labelled(ui, w, n, draft, |ui, w, draft| text_field(ui, w, &num.input.id, &name, draft, inbox_layout::hint(n), 1, false, enabled));
        }
        DialogNode::Date(dt) => {
            let enabled = on(w, &dt.input);
            let name = name_of(n);
            labelled(ui, w, n, draft, |ui, w, draft| text_field(ui, w, &dt.input.id, &name, draft, inbox_layout::hint(n), 1, false, enabled));
        }
        DialogNode::Slider(s) => {
            let enabled = on(w, &s.input);
            labelled(ui, w, n, draft, |ui, w, draft| slider(ui, w, s, draft, enabled));
        }
        DialogNode::Checkbox(c) | DialogNode::Toggle(c) => {
            let enabled = on(w, &c.input);
            let label = c.input.label.clone().unwrap_or_default();
            let toggle = matches!(n, DialogNode::Toggle(_));
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = space::LABEL_GAP;
                let v = draft.flag(&c.input.id);
                if check(ui, w, &c.input.id, &label, v, toggle, enabled) {
                    draft.set(&c.input.id, DraftValue::Bool(!v));
                }
                input_footer(ui, w, n, draft);
            });
        }
        DialogNode::Select(s) => {
            let enabled = on(w, &s.input);
            labelled(ui, w, n, draft, |ui, w, draft| select(ui, w, s, draft, enabled, inbox_layout::hint(n)));
        }
        DialogNode::Radio(s) => {
            let enabled = on(w, &s.input);
            labelled(ui, w, n, draft, |ui, w, draft| choice_list(ui, w, s, draft, enabled));
        }
        DialogNode::MultiSelect(m) => {
            let enabled = on(w, &m.input);
            labelled(ui, w, n, draft, |ui, w, draft| {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for o in &m.options {
                        let v = draft.chosen(&m.input.id, &o.value);
                        if check(ui, w, &format!("{}.{}", m.input.id, o.value), &o.label, v, false, enabled) {
                            draft.toggle_choice(&m.input.id, &o.value);
                        }
                    }
                });
            });
        }
        DialogNode::Button(b) => {
            if w.hosted {
                // The host's action row has it.
                return;
            }
            let variant = match dialogs::button_style(b) {
                ButtonStyle::Primary => hird_core::design::sheet::ButtonVariant::Primary,
                ButtonStyle::Danger => hird_core::design::sheet::ButtonVariant::Destructive,
                ButtonStyle::Normal => hird_core::design::sheet::ButtonVariant::Quiet,
            };
            let r = ux::button(ui, p, &ux::ButtonText { variant, label: &b.label, hint: None }, w.enabled);
            w.note(ui, &r, EmbedKind::Other, "", None);
            if r.clicked() {
                w.pressed = Some(b.id.clone());
            }
        }
        DialogNode::Unknown(_) => {
            text_line(ui, NEWER_HIRD, text::CAPTION, p.text2);
        }
    }
}

/// A checkbox (or a toggle) with its label, the box on the column's edge; a long label wraps
/// in the room there is. Whether it was pressed.
fn check(ui: &mut Ui, w: &mut Walk<'_>, id: &str, label: &str, on: bool, toggle: bool, enabled: bool) -> bool {
    let left = ui.cursor().left();
    let room = ui.available_width();
    // The control's own box, and where its label starts.
    let lead = if toggle { ux::toggle_hit(0.0, 0.0).width() } else { space::XS + hird_core::design::control::CHECK };
    let text_x = lead + row::GAP;
    let c = if enabled { w.p.text } else { w.p.unavailable };
    let g = ux_dialog::wrapped(ui, label, text::UI, c, (room - text_x).max(row::SLOT));
    let line_h = text::UI.line + line::FOCUS * 2.0;
    let h = (g.size().y + line::FOCUS * 2.0).max(line_h);
    let (rect, _) = ui.allocate_exact_size(vec2((text_x + g.size().x + space::XS).min(room), h), Sense::hover());
    let cy = rect.top() + line_h / 2.0;
    let box_hit = if toggle { ux::toggle_hit(left, cy) } else { Rect::from_min_size(pos2(left, cy - line_h / 2.0), vec2(lead + space::XS, line_h)) };
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let resp = crate::ux::interact(ui, rect, ui.scope_id().with(("check", id)), sense);
    resp.widget_info(|| egui::WidgetInfo::selected(if toggle { egui::Role::Switch } else { egui::Role::CheckBox }, enabled, on, label));
    w.note(ui, &resp, EmbedKind::Choice, label, Some(id));
    let mut st = ux::interaction(&resp);
    st.disabled = !enabled;
    let focused = st.focused;
    st.focused = false;
    if toggle {
        ux::paint_toggle(ui.painter(), w.p, box_hit, st, on);
    } else {
        ux::paint_checkbox(ui, w.p, box_hit, st, on, "");
    }
    ui.painter().galley(pos2(left + text_x, rect.top() + line::FOCUS), g, c);
    if focused && enabled {
        ux::focus_ring(ui.painter(), rect, w.p.focus);
    }
    enabled && resp.clicked()
}

/// A select: an S1 selector (its value; the label is above it) opening the shared flat menu.
fn select(ui: &mut Ui, w: &mut Walk<'_>, s: &hird_protocol::DialogSelect, draft: &mut DialogDraft, enabled: bool, hint: &str) {
    let id = s.input.id.clone();
    let current = draft.choice(&id).and_then(|c| s.options.iter().find(|o| o.value == c)).map(|o| o.label.clone());
    let shown = current.unwrap_or_else(|| hint.to_owned());
    let size = ux::selector_size(ui, "", &shown);
    // Its value on the column's edge: the plate reaches into the gap before it.
    let (slot, _) = ui.allocate_exact_size(vec2(size.x - space::S, size.y), Sense::hover());
    let rect = Rect::from_min_size(pos2(slot.left() - space::S, slot.top()), size);
    let resp = crate::ux::interact(ui, rect, ui.scope_id().with(("select", &id)), if enabled { Sense::click() } else { Sense::hover() });
    // Named by its field's label; its value is its own.
    let name = s.input.label.clone().unwrap_or_else(|| id.clone());
    resp.widget_info(|| {
        let mut i = egui::WidgetInfo::labeled(egui::Role::ComboBox, enabled, &name);
        i.current_text_value = Some(shown.clone());
        i
    });
    w.note(ui, &resp, EmbedKind::Choice, &name, Some(&id));
    let popup = egui::Popup::default_response_id(&resp);
    let mut st = ux::interaction(&resp);
    st.open = egui::Popup::is_id_open(ui.ctx(), popup);
    st.disabled = !enabled;
    ux::paint_selector(ui, w.p, rect, hird_core::design::sheet::SelectorStyle::S1, st, "", &shown);
    if !enabled {
        return;
    }
    let entries: Vec<Entry> = inbox_layout::select_options(s)
        .map(|option| Entry::Item(MenuRow {
            detail: option.detail.map(str::to_owned),
            ..MenuRow::new(option.label).checked(draft.choice(&id) == Some(option.value)).id(option.id)
        }))
        .collect();
    let mut chosen = None;
    ux_side::placed(ux_side::popup(egui::Popup::menu(&resp)), rect).show_surface("dialog", |ui| {
        chosen = ux_side::menu_body(ui, w.p, resp.id.with("menu"), &entries, rect.width().max(menu::WIDTH), resp.id);
    });
    if let Some(o) = chosen.and_then(|i| s.options.get(i)) {
        draft.set(&id, DraftValue::Choice(Some(o.value.clone())));
        egui::Popup::close_id(ui.ctx(), popup);
        ui.memory_mut(|m| m.request_focus(resp.id));
    }
}

/// The integrator's choice row, also used by request cards. Its focus/activation policy
/// comes from the parent so a group can own one keyboard stop or expose its rows individually.
#[allow(clippy::too_many_arguments, reason = "the choice's appearance, state and interaction")]
pub(crate) fn choice_row(
    ui: &mut Ui, p: &Palette, id: egui::Id, label: &str, detail: Option<&str>,
    chosen: bool, enabled: bool, multi: bool, active: bool, sense: Sense,
) -> (egui::Response, egui::Rect) {
    let room = ui.available_width();
    let left = ui.cursor().left() - row::INSET;
    let text_x = left + row::PAD_X + row::SLOT + row::GAP;
    let tw = (left + room + row::INSET - row::PAD_X - text_x).max(row::SLOT);
    let c = if enabled { p.text } else { p.unavailable };
    let lg = ux_dialog::wrapped(ui, label, text::UI, c, tw);
    let dg = detail.map(|d| ux_dialog::wrapped(ui, d, text::CAPTION, p.text2, tw));
    let lh = lg.size().y.max(text::UI.line);
    let content = lh + dg.as_ref().map_or(0.0, |g| g.size().y);
    let h = (content + row::PAD_Y * 2.0).max(if dg.is_some() { row::TWO } else { row::ONE });
    let (alloc, _) = ui.allocate_exact_size(vec2(room, h), Sense::hover());
    let rect = Rect::from_min_max(pos2(left, alloc.top()), pos2(alloc.right(), alloc.bottom()));
    let resp = crate::ux::interact(ui, rect, id, if enabled { sense } else { Sense::hover() });
    resp.widget_info(|| egui::WidgetInfo::selected(if multi { egui::Role::CheckBox } else { egui::Role::RadioButton }, enabled, chosen, label));
    if let Some(detail) = detail {
        ui.ctx().accesskit_node_builder(resp.id, |b| b.set_description(detail));
    }
    let mut st = ux::interaction(&resp);
    st.disabled = !enabled;
    st.focused |= active && ux::fully_visible(&resp);
    ux::row_back(ui.painter(), p, rect, st);
    let top = rect.top() + row::PAD_Y;
    if multi {
        let center = top + text::UI.line / 2.0;
        let hit = Rect::from_center_size(pos2(left + row::PAD_X - space::XS + row::SLOT / 2.0, center), vec2(row::SLOT, row::ONE));
        ux::paint_checkbox(ui, p, hit, hird_core::design::Interaction { focused: false, ..st }, chosen, "");
    } else if chosen {
        ux::glyph(ui.painter(), pos2(left + row::PAD_X + row::SLOT / 2.0, top + text::UI.line / 2.0), row::ICON, icon::CHECK, c);
    }
    let ink = Rect::from_min_size(pos2(text_x, top), lg.size());
    ui.painter().galley(ink.min, lg, c);
    if let Some(g) = dg {
        ui.painter().galley(pos2(text_x, top + lh), g, p.text2);
    }
    ux::row_front(ui.painter(), p, rect, st);
    (resp, ink)
}

fn choice_list(ui: &mut Ui, w: &mut Walk<'_>, s: &hird_protocol::DialogSelect, draft: &mut DialogDraft, enabled: bool) {
    let id = s.input.id.clone();
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        for o in &s.options {
            let row = ui.scope_id().with(("choice", &id, &o.value));
            let chosen = draft.choice(&id) == Some(o.value.as_str());
            let (resp, _) = choice_row(ui, w.p, row, &o.label, o.detail.as_deref(), chosen, enabled, false, false, Sense::click());
            w.note(ui, &resp, EmbedKind::Choice, &o.label, Some(&format!("{id}.{}", o.value)));
            if enabled && resp.clicked() {
                draft.set(&id, DraftValue::Choice(Some(o.value.clone())));
            }
        }
    });
}

/// A slider: egui's, on the palette (the track the pressed neutral, the handle primary), the
/// value after it in caption text.
fn slider(ui: &mut Ui, w: &mut Walk<'_>, s: &hird_protocol::DialogSlider, draft: &mut DialogDraft, enabled: bool) {
    let min = s.min.as_f64().unwrap_or(0.0);
    let max = s.max.as_f64().unwrap_or(min).max(min);
    let mut v = draft.text(&s.input.id).parse::<f64>().unwrap_or(min);
    let mut sl = egui::Slider::new(&mut v, min..=max).show_value(true)
        .handle_shape(egui::style::HandleShape::Rect { aspect_ratio: inbox_layout::SLIDER_THUMB_ASPECT });
    let step = s.step.as_ref().and_then(serde_json::Number::as_f64).filter(|st| *st > 0.0);
    if let Some(step) = step {
        sl = sl.step_by(step);
    }
    // Whole steps show whole values.
    if step.is_none_or(|st| st.fract() == 0.0) && min.fract() == 0.0 {
        sl = sl.fixed_decimals(0);
    }
    let r = ui
        .scope(|ui| {
            let vis = &mut ui.visuals_mut().widgets;
            vis.inactive.bg_fill = w.p.pressed;
            vis.inactive.fg_stroke.color = w.p.text;
            vis.hovered.bg_fill = w.p.hover;
            vis.active.bg_fill = w.p.primary;
            let radius = egui::CornerRadius::same(inbox_layout::SLIDER_THUMB_RADIUS);
            vis.inactive.corner_radius = radius;
            vis.hovered.corner_radius = radius;
            vis.active.corner_radius = radius;
            let width = (ui.available_width() - inbox_layout::SLIDER_RESERVE).clamp(inbox_layout::SLIDER_MIN, inbox_layout::SLIDER_MAX);
            let spacing = ui.spacing_mut();
            spacing.slider_width = width;
            spacing.slider_rail_height = inbox_layout::SLIDER_RAIL;
            spacing.interact_size = vec2(inbox_layout::SLIDER_READOUT, inbox_layout::INTERACTIVE_HEIGHT);
            ui.add_enabled(enabled, sl)
        })
        .inner;
    w.note(ui, &r, EmbedKind::Choice, &s.input.label.clone().unwrap_or_else(|| s.input.id.clone()), Some(&s.input.id));
    if r.changed() {
        let text = if v.fract() == 0.0 && v.abs() < 1e15 { format!("{v:.0}") } else { v.to_string() };
        draft.set(&s.input.id, DraftValue::Text(text));
    }
}

/// A progress bar: a 4-high track (the pressed neutral) the width there is (at most 480), the
/// value's share in the primary text colour, the percentage after it in caption; no value: the
/// track alone with "Working…".
pub(crate) fn progress(ui: &mut Ui, p: &Palette, value: Option<f64>) {
    let width = ui.available_width().min(inbox_layout::FIELD_MAX);
    let (rect, _) = ui.allocate_exact_size(vec2(width, text::UI.line), Sense::hover());
    let label = inbox_layout::progress_label(value);
    let lw = ux_side::width(ui, &label, font(text::CAPTION));
    let track = Rect::from_center_size(pos2(rect.left() + (width - lw - space::S) / 2.0, rect.center().y), vec2(width - lw - space::S, hird_core::design::control::METER_H));
    ui.painter().rect_filled(track, track.height() / 2.0, p.pressed);
    if let Some(v) = value {
        #[allow(clippy::cast_possible_truncation, reason = "a fraction for drawing")]
        let f = v.clamp(0.0, 1.0) as f32;
        ui.painter().rect_filled(Rect::from_min_size(track.min, vec2(track.width() * f, track.height())), track.height() / 2.0, p.text);
    }
    ux_side::put(ui.painter(), ux_side::galley(ui, &label, font(text::CAPTION), p.text2), track.right() + space::S, rect.top(), rect.height(), p.text2);
}

/// A table by the table rule (spec-shell §4, the stage-2 ruling): content-sized columns capped
/// at an equal share, the last takes the rest, 12 between columns, rows 16 apart, the header
/// bold with one hairline under it (the border policy's named exception), no other lines.
fn table(ui: &mut Ui, p: &Palette, columns: &[String], rows: &[Vec<String>]) {
    const GAP: f32 = inbox_layout::TABLE_COLUMN_GAP;
    const ROW_PAD: f32 = inbox_layout::TABLE_ROW_PAD;
    let width = ui.available_width();
    let sizing = inbox_layout::table_columns(columns, rows);
    let n = sizing.equal_shares;
    let bold = hird_core::design::Type { bold: true, ..text::UI };
    let cell = |r: &[String], c: usize| r.get(c).cloned().unwrap_or_default();
    let natural = |c: usize| -> f32 {
        let mut x = if columns.is_empty() { 0.0 } else { ux_side::width(ui, &cell(columns, c), font(bold)) };
        for r in rows {
            x = x.max(ux_side::width(ui, &cell(r, c), font(text::UI)));
        }
        x.ceil()
    };
    let widths = sizing.widths(width, natural);
    let lay = |ui: &Ui, r: &[String], t: hird_core::design::Type| -> Vec<_> { (0..n).map(|c| ux_dialog::wrapped(ui, &cell(r, c), t, p.text, widths[c])).collect() };
    let mut laid = Vec::new();
    if !columns.is_empty() {
        laid.push((lay(ui, columns, bold), true));
    }
    for r in rows {
        laid.push((lay(ui, r, text::UI), false));
    }
    let heights: Vec<f32> = laid.iter().map(|(gs, _)| gs.iter().map(|g| g.size().y).fold(text::UI.line, f32::max)).collect();
    #[allow(clippy::cast_precision_loss, reason = "a table's rows")]
    let total = heights.iter().sum::<f32>() + 2.0 * ROW_PAD * heights.len().saturating_sub(1) as f32;
    let (rect, _) = ui.allocate_exact_size(vec2(width, total), Sense::hover());
    let mut y = rect.top();
    for (i, ((gs, header), h)) in laid.into_iter().zip(&heights).enumerate() {
        let mut x = rect.left();
        for (c, g) in gs.into_iter().enumerate() {
            ui.painter().galley(pos2(x, y), g, p.text);
            x += widths[c] + GAP;
        }
        y += h;
        if header {
            ui.painter().hline(rect.x_range(), y + ROW_PAD, egui::Stroke::new(line::HAIRLINE, p.border));
        }
        if i + 1 < heights.len() {
            y += 2.0 * ROW_PAD;
        }
    }
}

/// The lines above the layout in a request card: who asks, and whether it is still there.
pub(crate) fn source(ui: &mut Ui, p: &Palette, d: &DialogRequest, target_name: &str) {
    ui.label(crate::widgets::secondary(dialogs::source_line(d, target_name), p));
    if let Some(gone) = dialogs::gone_line(d) {
        ui.label(egui::RichText::new(gone).color(p.needs));
    }
}

/// Validates the press of `button` and gives the answer, or keeps the problems on the draft.
pub(crate) fn press(d: &DialogRequest, draft: &mut DialogDraft, button: &str) -> Option<hird_protocol::DialogAnswer> {
    match dialogs::answer(&d.layout, draft, button) {
        Ok(a) => Some(a),
        Err(problems) => {
            draft.problems = problems;
            None
        }
    }
}

/// The dialog of a target's inbox, opened from Needs you or a notification, on the dialog host
/// ([`inbox_view`]): the integrator's layout restyled to the dialog tokens in its body, its
/// buttons in the action row. **Dismiss** tells the integrator it was cancelled; **Later** only
/// hides it (it stays in Needs you); Esc does neither — a pending request is never dismissed by
/// a key.
pub(crate) fn inbox_modal(ctx: &egui::Context, app: &mut HirdApp, actions: &mut Vec<Action>) {
    let Some((target, request_id)) = app.ui.inbox_dialog.clone() else { return };
    let Some(request) = app.client.state.inbox.request(&target, &request_id) else {
        // Answered, withdrawn, or gone with its target.
        app.ui.inbox_dialog = None;
        return;
    };
    let Some(d) = dialogs::of(&request).cloned() else {
        use hird_core::dialog_view::{Action as DialogAction, Block, DialogView, DialogWidth};
        let mut view = DialogView::new("unsupported-inbox", dialogs::inbox_title(&request), DialogWidth::Confirm);
        view.body.push(Block::prose(hird_core::public_extension::ANSWER_ELSEWHERE));
        view.actions = vec![DialogAction::cancel()];
        if !ux_dialog::show_with(ctx, &app.p, &view, None).is_empty() { app.ui.inbox_dialog = None; }
        return;
    };
    let p = app.p;
    let target_name = app.client.state.target_name(&target);
    let key = (target.clone(), hird_protocol::ThreadId::new(hird_protocol::attach::INBOX_THREAD), request_id.clone());
    let mut draft = app.ui.dialog_drafts.remove(&key).unwrap_or_else(|| DialogDraft::new(&d.layout));
    dialogs::sync_files(&mut draft, &d.layout, &app.client.state, &target, &request_id);
    let summary = app.client.state.inbox.local_summary(&target, &request_id).map(str::to_owned);
    let source_line = dialogs::source_line(&d, &target_name);
    let view = inbox_view(&d, &draft, &request.state, &source_line, summary.as_deref(), &target_name);
    let mut pressed = None;
    let mut file_action = None;
    let mut draw = |ui: &mut Ui, _name: &str| {
        let (b, focus, file) = layout_in(ui, &p, &d, &mut draft, request_id.as_str(), true);
        pressed = pressed.take().or(b);
        file_action = file_action.take().or(file);
        focus
    };
    let events = ux_dialog::show_with(ctx, &p, &view, Some(&mut draw));
    if let Some((id, pick)) = file_action {
        actions.push(Action::DialogFile((target.clone(), request_id.clone(), id), pick));
    }
    let mut keep = true;
    let pending = request.state == RequestState::Pending;
    for e in events {
        match e {
            Event::Action(a) => match a.strip_prefix(INBOX_ACTION_PREFIX) {
                // Checked against the draft with this batch's edits (they come first): Enter
                // in a field submits the value it just took, once.
                Some(button) if ux_dialog::allowed(&inbox_view(&d, &draft, &request.state, &source_line, summary.as_deref(), &target_name), &a) => {
                    if let Some(answer) = press(&d, &mut draft, button) {
                        actions.push(Action::RespondInbox { target: target.clone(), request: request_id.clone(), answer });
                    }
                }
                // Not available yet: the button says why.
                Some(_) => {}
                None if a == "dismiss" => {
                    if pending {
                        actions.push(Action::RespondInbox { target: target.clone(), request: request_id.clone(), answer: dialogs::cancel() });
                    }
                    keep = false;
                }
                None => keep = false,
            },
            Event::Press(..) => actions.push(Action::CheckInbox(target.clone())),
            _ => {}
        }
    }
    if pending {
        app.ui.visible_requests.push(RequestLocation::inbox(target, request_id));
    }
    app.ui.dialog_drafts.insert(key, draft);
    if !keep {
        app.ui.inbox_dialog = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const N: egui::Modifiers = egui::Modifiers::NONE;

    fn with_inbox(app: &mut HirdApp) -> hird_protocol::TargetId {
        let target = app.client.state.targets[0].entry.id.clone();
        let request = json!({ "requestId": "d1", "state": "pending", "requestKind": "dialog", "title": "Deploy",
            "source": { "channelId": "c1", "name": "deployer" }, "channelOpen": true,
            "layout": { "type": "column", "children": [
                { "type": "text", "text": "Ship the build?" },
                { "type": "select", "id": "env", "label": "Environment", "required": true,
                  "options": [{ "value": "prod", "label": "Production" }, { "value": "stage", "label": "Staging" }] },
                { "type": "textInput", "id": "note", "label": "Note" },
                { "type": "checkbox", "id": "notify", "label": "Notify" },
                { "type": "button", "id": "go", "label": "Deploy", "kind": "primary" } ] } });
        app.client.state.inbox.replace(serde_json::from_value(json!({ "target": target, "requests": [request], "channels": [{ "channelId": "c1", "name": "deployer", "connected": true }] })).unwrap());
        app.ui.inbox_dialog = Some((target.clone(), "d1".into()));
        target
    }

    fn pass(ctx: &egui::Context, app: &mut HirdApp, keys: &[(egui::Key, egui::Modifiers)]) -> Vec<Action> {
        let mut acts = Vec::new();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1280.0, 800.0))),
            events: keys.iter().map(|(k, m)| egui::Event::Key { key: *k, physical_key: None, pressed: true, repeat: false, modifiers: *m }).collect(),
            ..Default::default()
        };
        ctx.run_ui(input, |ui| {
            inbox_modal(ui.ctx(), app, &mut acts);
            ux_dialog::end_pass(ui.ctx());
        })
        .textures_delta
        .clear();
        acts
    }

    fn responds(acts: &[Action]) -> Vec<&hird_protocol::DialogAnswer> {
        acts.iter().filter_map(|a| if let Action::RespondInbox { answer, .. } = a { Some(answer) } else { None }).collect()
    }

    /// An integrator's pending dialog on the host: it opens on its first input (the select);
    /// Esc does nothing (it is a pending request); Tab goes through the embedded layout in
    /// reading order, then the actions, and wraps; Deploy, disabled while the required choice
    /// is missing, still takes the focus and Enter on it sends nothing; Later hides it without
    /// an answer; Dismiss tells the integrator it was cancelled.
    #[test]
    fn an_integrator_dialog_on_the_host_by_keyboard() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        with_inbox(&mut app);
        for _ in 0..3 {
            pass(&ctx, &mut app, &[]);
        }
        let base = egui::Id::unique(("ux-dialog", "inbox"));
        let first = ctx.memory(|m| m.focused());
        assert!(first.is_some() && first != Some(base.with("action.b:go")), "it opens on its first input");
        let acts = pass(&ctx, &mut app, &[(egui::Key::Escape, N)]);
        assert!(responds(&acts).is_empty() && app.ui.inbox_dialog.is_some(), "Esc never dismisses a pending request");
        assert_eq!(ctx.memory(|m| m.focused()), first, "and the focus stays");
        // The select → the note, the checkbox → Deploy → Dismiss → Later → (wrap) the select.
        let mut seen = Vec::new();
        for _ in 0..6 {
            pass(&ctx, &mut app, &[(egui::Key::Tab, N)]);
            seen.push(ctx.memory(|m| m.focused()));
        }
        assert!(seen[..2].iter().all(|f| f.is_some() && *f != first), "the layout's controls come next: {seen:?}");
        assert_eq!(seen[2], Some(base.with("action.b:go")));
        assert_eq!(seen[3], Some(base.with("action.dismiss")));
        assert_eq!(seen[4], Some(base.with("action.later")));
        assert_eq!(seen[5], first, "then back to the select: {seen:?}");
        // Deploy: the required choice is missing — disabled, focusable, Enter sends nothing.
        for _ in 0..3 {
            pass(&ctx, &mut app, &[(egui::Key::Tab, N)]);
        }
        assert_eq!(ctx.memory(|m| m.focused()), Some(base.with("action.b:go")));
        let acts = pass(&ctx, &mut app, &[(egui::Key::Enter, N)]);
        assert!(responds(&acts).is_empty());
        // Later (Deploy → Dismiss → Later): hidden, no answer.
        pass(&ctx, &mut app, &[(egui::Key::Tab, N)]);
        pass(&ctx, &mut app, &[(egui::Key::Tab, N)]);
        assert_eq!(ctx.memory(|m| m.focused()), Some(base.with("action.later")));
        let acts = pass(&ctx, &mut app, &[(egui::Key::Space, N)]);
        assert!(responds(&acts).is_empty() && app.ui.inbox_dialog.is_none(), "Later answers nothing");
        // Dismiss: a cancellation.
        pass(&ctx, &mut app, &[]);
        with_inbox(&mut app);
        for _ in 0..3 {
            pass(&ctx, &mut app, &[]);
        }
        // The select → the note, the checkbox, Deploy, Dismiss.
        for _ in 0..4 {
            pass(&ctx, &mut app, &[(egui::Key::Tab, N)]);
        }
        assert_eq!(ctx.memory(|m| m.focused()), Some(base.with("action.dismiss")));
        let acts = pass(&ctx, &mut app, &[(egui::Key::Space, N)]);
        assert!(matches!(responds(&acts).as_slice(), [a] if a.cancelled), "{acts:?}");
    }

    /// An integrator's button it declares dangerous takes the danger look and is explicit; its
    /// others are regular (the owner's rule, with the table in hird-core's dialog_actions test).
    #[test]
    fn an_integrators_danger_button_is_the_danger_look_and_explicit() {
        let d: DialogRequest = serde_json::from_value(json!({ "title": "Review", "source": { "channelId": "c1", "name": "ci" }, "channelOpen": true,
            "layout": { "type": "column", "children": [
                { "type": "button", "id": "send", "label": "Send", "kind": "primary" },
                { "type": "button", "id": "reject", "label": "Fail the build", "kind": "danger" } ] } })).unwrap();
        let v = inbox_view(&d, &DialogDraft::new(&d.layout), &RequestState::Pending, "From ci", None, "local");
        let of = |n: &str| v.actions.iter().find(|a| a.name == n).map(|a| (a.kind == hird_core::dialog_view::ActionKind::Danger, a.explicit));
        assert_eq!(of("b:reject"), Some((true, true)));
        assert_eq!(of("b:send"), Some((false, false)));
    }

}
