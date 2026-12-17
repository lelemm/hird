//! The composer (markdown styled in place), the control row, the fork menu, and the
//! new-thread draft.

use crate::anchors::PopupSurface as _;
use std::sync::Arc;

use egui::{self, Key, KeyboardShortcut, Modifiers, Margin, text::LayoutJob};
use hird_core::ThreadKey;
use hird_core::attention::AttentionMap;
use hird_core::controls::{Choice, ControlRow, ControlRowView, Speed, ULTRAFAST_WARNING, draft_row, thread_row};
use hird_core::attachments::{self, DraftRef, Source};
use hird_core::header::{ChipStatus, ChipView, ComposerView, composer, short_provider};
use hird_core::state::SendAs;
use hird_core::images::ImageRoute;
use hird_core::markstyle::{self, Style};
use hird_core::mode_confirm::ModeTarget;
use hird_core::compose::{self, EnterAction};
use hird_core::prefs::SendKey;

use crate::skills_ui;
use crate::app::{Action, Menu, HirdApp};
use crate::files::ThumbKey;
use crate::icons;
use crate::theme::{self, Palette, size};
use crate::widgets;

/// The composer layouter: markdown styled in place, syntax left visible, bounded work.
fn layout(ui: &egui::Ui, text: &str, wrap: f32, p: &Palette) -> Arc<egui::Galley> {
    let mut job = LayoutJob::default();
    job.wrap.max_width = wrap;
    for span in markstyle::style(text, 64 * 1024) {
        let (font, color) = match span.style {
            Style::Plain => (theme::ui(MESSAGE.size), p.text),
            Style::Marker => (theme::ui(MESSAGE.size), p.text2),
            Style::Heading(_) => (theme::bold(MESSAGE.size), p.text),
            Style::Bold => (theme::bold(MESSAGE.size), p.text),
            Style::Italic => (theme::ui(MESSAGE.size), p.text),
            Style::Code | Style::CodeBlock => (theme::mono(hird_core::design::text::MONO.size), p.text),
        };
        // The message role, 15/22 (spec-shell §5).
        let mut fmt = egui::TextFormat { font_id: font, color, line_height: Some(MESSAGE.line), ..Default::default() };
        if span.style == Style::Italic {
            fmt.italics = true;
        }
        if matches!(span.style, Style::Code | Style::CodeBlock) {
            fmt.background = p.code_bg;
        }
        job.append(&text[span.range], 0.0, fmt);
    }
    ui.fonts_mut(|f| f.layout_job(job))
}

/// The composer's text role.
const MESSAGE: hird_core::design::Type = hird_core::design::text::MESSAGE;

/// The size of a `!`-mode command in the composer.
const SHELL_MONO: f32 = size::MONO + 1.0;

/// The `!`-mode layouter: the command in mono, as typed.
fn layout_mono(ui: &egui::Ui, text: &str, wrap: f32, p: &Palette) -> Arc<egui::Galley> {
    let mut job = LayoutJob::simple(text.to_owned(), theme::mono(SHELL_MONO), p.text, wrap);
    job.wrap.max_width = wrap;
    ui.fonts_mut(|f| f.layout_job(job))
}

/// Whether the text box `id` is a `!`-mode field this frame (set by [`text_column`]).
fn shell_field_mono(ui: &egui::Ui, id: egui::Id) -> bool {
    ui.data(|d| d.get_temp::<bool>(id.with("shell-mode"))).unwrap_or(false)
}

fn track_ime(ui: &egui::Ui, composing: &mut bool) {
    ui.input(|i| {
        for e in &i.events {
            if let egui::Event::Ime(ime) = e {
                match ime {
                    egui::ImeEvent::Preedit { text, .. } => *composing = !text.is_empty(),
                    egui::ImeEvent::Commit(_) => *composing = false,
                    _ => {}
                }
            }
        }
    });
}

/// What the keyboard asked of the text box.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Submit {
    /// Nothing.
    None,
    /// Send; while a turn runs, queue (Enter, or Ctrl+Enter with that send key).
    Send,
    /// Send now (Ctrl+Enter, or Ctrl+Shift+Enter with the Ctrl+Enter send key) — D166.
    SendNow,
}

/// The text box. Returns what Enter (not Shift+Enter, never during an input-method
/// composition) asked.
#[allow(clippy::too_many_arguments, reason = "one call site per composer; a struct would only rename the arguments")]
pub(crate) fn text_box(ui: &mut egui::Ui, text: &mut String, id: egui::Id, placeholder: &str, p: &Palette, composing: &mut bool, enabled: bool, focus: &mut bool, send_key: SendKey) -> Submit {
    track_ime(ui, composing);
    let focused = ui.memory(|m| m.has_focus(id));
    let newline = match send_key {
        SendKey::Enter => KeyboardShortcut::new(Modifiers::SHIFT, Key::Enter),
        SendKey::CtrlEnter => KeyboardShortcut::new(Modifiers::NONE, Key::Enter),
    };
    // Enter is decided here with exact modifiers (egui's shortcut matching ignores an extra
    // Shift, which made Shift+Enter send). A press that sends, or that does nothing, is taken
    // out of the input so the text box does not also break the line.
    let mut send = Submit::None;
    if focused {
        ui.input_mut(|i| {
            let comp = *composing;
            i.events.retain(|e| match e {
                egui::Event::Key { key: Key::Enter, pressed: true, modifiers, .. } => {
                    match compose::enter(send_key, modifiers.shift, modifiers.command || modifiers.ctrl, comp) {
                        EnterAction::Send => {
                            if enabled {
                                send = Submit::Send;
                            }
                            false
                        }
                        EnterAction::SendNow => {
                            if enabled {
                                send = Submit::SendNow;
                            }
                            false
                        }
                        EnterAction::Newline => true,
                        EnterAction::None => comp,
                    }
                }
                _ => true,
            });
        });
    }
    let pp = *p;
    // `!` mode (P346): the command in the monospace font, no markdown styling.
    let mono = shell_field_mono(ui, id);
    let lay = move |ui: &egui::Ui, text: &str, wrap: f32, p: &Palette| if mono { layout_mono(ui, text, wrap, p) } else { layout(ui, text, wrap, p) };
    let mut layouter = move |ui: &egui::Ui, buf: &dyn egui::TextBuffer, wrap: f32| lay(ui, buf.as_str(), wrap, &pp);
    let font = if mono { theme::mono(SHELL_MONO) } else { theme::ui(MESSAGE.size) };
    // The editor and its viewport share one height. Text beyond it scrolls in place.
    let width = ui.available_width();
    let lines = if text.is_empty() { 1 } else { lay(ui, text, width, p).rows.len() };
    let short = hird_core::shell_layout::short_view(ui.ctx().content_rect().height())
        || hird_core::shell_layout::reflow_chat(width);
    let max_rows = if short { 1 } else { compose::MAX_ROWS };
    let rows = if short { 1 } else { compose::rows(lines).0 };
    // Lines are the message role's 22 (the layouter sets it); `!` mode's mono keeps its own.
    let row_h = if mono { ui.fonts_mut(|f| f.row_height(&font)) } else { MESSAGE.line };
    let height = row_h * rows as f32;
    let scrolls = lines > max_rows;
    let gutter = hird_core::design::scroll::GUTTER;
    let viewport = egui::Rect::from_min_size(ui.available_rect_before_wrap().min, egui::vec2(width, height));
    let text_width = if scrolls { (width - gutter).max(0.0) } else { width };
    let te = egui::TextEdit::multiline(text)
        .id(id)
        .frame(egui::Frame::NONE)
        // The placeholder in the text's own role (message 15/22), secondary.
        .hint_text(egui::RichText::new(placeholder).font(font.clone()).color(p.text2))
        .font(font)
        .desired_rows(rows)
        .min_size(egui::vec2(0.0, height))
        .desired_width(text_width)
        .return_key(newline)
        .interactive(enabled)
        .layouter(&mut layouter);
    // The bottom panel initially measures its children with less space than the draft
    // needs. Give the scroll area the measured height as its minimum too, so it can't
    // fall back to egui's smaller viewport and leave blank, non-editable space below it.
    const SCROLL_ANCHOR: &str = "composer.editor.scroll";
    let mut scroll = egui::ScrollArea::vertical()
        .id_salt(("composer-scroll", id))
        .max_width(text_width)
        .max_height(height)
        .min_scrolled_height(height)
        .auto_shrink([false, false])
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden);
    if let Some(offset) = crate::ux_side::take_scroll(ui.ctx(), SCROLL_ANCHOR) {
        scroll = scroll.vertical_scroll_offset(offset);
    }
    let out = scroll.show(ui, |ui| ui.add(te));
    if scrolls {
        crate::ux_side::scrollbar(ui, p, viewport, &out, SCROLL_ANCHOR);
    }
    ui.data_mut(|d| {
        d.insert_temp(id.with("scroll-offset"), out.state.clamped_offset().y);
        d.insert_temp(id.with("file-picker-anchor"), out.inner.interact_rect);
    });
    let r = out.inner;
    if *focus {
        r.request_focus();
        *focus = false;
    }
    send
}

#[derive(Clone, Default)]
struct FilePicker {
    selected: usize,
    token: Option<(usize, String)>,
    dismissed: bool,
    search_at: f64,
    requested: bool,
    scope: Option<(hird_protocol::TargetId, hird_protocol::TargetPath)>,
}

fn caret_token(ui: &egui::Ui, id: egui::Id, text: &str) -> Option<(std::ops::Range<usize>, String)> {
    let range = egui::TextEdit::load_state(ui.ctx(), id)?.cursor.char_range()?;
    if !range.is_empty() {
        return None;
    }
    let caret = text.char_indices().nth(range.primary.index.into()).map_or(text.len(), |(i, _)| i);
    compose::file_token(text, caret).map(|(range, query)| (range, query.to_owned()))
}

#[allow(clippy::too_many_arguments, reason = "the composer editor receives each enabled draft here")]
fn file_text_box(ui: &mut egui::Ui, app: &mut HirdApp, draft: &DraftRef, text: &mut String, id: egui::Id, placeholder: &str, enabled: bool) -> Submit {
    let state_id = id.with("file-picker");
    let mut picker = ui.data_mut(|data| data.get_temp::<FilePicker>(state_id)).unwrap_or_default();
    // A `!` command is not a message: no `@` file picker (its references are markdown).
    let enabled_picker = !shell_field_mono(ui, id);
    let mut choose = false;
    let mut scroll_selection = false;
    if enabled && enabled_picker && !app.ui.ime_composing && picker.token.is_some() && !picker.dismissed && ui.memory(|m| m.has_focus(id)) {
        ui.input_mut(|input| {
            input.events.retain(|event| {
                let egui::Event::Key { key, pressed: true, modifiers, .. } = event else { return true };
                if !modifiers.is_none() {
                    return true;
                }
                match key {
                    Key::Escape => picker.dismissed = true,
                    Key::ArrowDown => {
                        picker.selected = picker.selected.saturating_add(1);
                        scroll_selection = true;
                    }
                    Key::ArrowUp => {
                        picker.selected = picker.selected.saturating_sub(1);
                        scroll_selection = true;
                    }
                    Key::Enter | Key::Tab => choose = true,
                    _ => return true,
                }
                false
            });
        });
    }
    let p = app.p;
    let submit = text_box(ui, text, id, placeholder, &p, &mut app.ui.ime_composing, enabled, &mut app.ui.focus_composer, app.ui.send_key);
    if let Some(rect) = ui.data(|d| d.get_temp::<egui::Rect>(id.with("file-picker-anchor"))) {
        crate::ux_side::record_visible(ui, "composer.editor", crate::anchors::Anchor {
            visual: rect, hit: enabled.then_some(rect), text: None,
        });
    }
    let private = matches!(draft,DraftRef::Thread(k) if crate::btw::armed(app,k)) || crate::btw::has_question_prefix(text);
    let active = !private && enabled && enabled_picker && !app.ui.ime_composing && (ui.memory(|m| m.has_focus(id))
        || (picker.token.is_some() && ui.input(|i| i.pointer.any_down() || i.pointer.any_released())));
    let token = active.then(|| caret_token(ui, id, text)).flatten();
    let identity = token.as_ref().map(|(range, query)| (range.start, query.clone()));
    let now = ui.input(|input| input.time);
    let scope = identity.as_ref().and_then(|_| app.client.composer_cwd(draft));
    if identity != picker.token || scope != picker.scope {
        picker = FilePicker { token: identity, scope, search_at: now + 0.12, ..Default::default() };
        choose = false;
    }
    if let Some((range, query)) = token.filter(|_| !picker.dismissed) {
        ui.memory_mut(|m| m.set_focus_lock_filter(id, egui::EventFilter {
            tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true,
        }));
        if !picker.requested && picker.scope.is_some() {
            if now >= picker.search_at {
                app.client.search_composer_files(draft, &query);
                picker.requested = true;
            } else {
                ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(picker.search_at - now));
            }
        }
        let search = app.client.composer_files(draft).filter(|search| search.params.query == query);
        let result = search.and_then(|search| search.result.as_ref());
        let entries = result.and_then(|r| r.as_ref().ok()).map_or(&[][..], |r| r.entries.as_slice());
        picker.selected = picker.selected.min(entries.len().saturating_sub(1));
        let mut pick = choose.then(|| entries.get(picker.selected)).flatten();
        if let Some(anchor) = ui.data(|data| data.get_temp::<egui::Rect>(id.with("file-picker-anchor"))) {
            widgets::menu_popup(egui::Popup::new(state_id, ui.ctx().clone(), anchor, ui.layer_id()), &p)
                .align(egui::RectAlign::TOP_START)
                .open(true)
                .show_surface("composer", |ui| {
                    ui.set_width(340.0_f32.min(anchor.width()));
                    if entries.is_empty() {
                        let message = match (search, result) {
                            (None, _) if picker.scope.is_none() => "Choose a working directory to find files.",
                            (_, None) => "Finding files…",
                            (_, Some(Err(error))) => error,
                            (_, Some(Ok(result))) if result.truncated => "No matches in the files searched.",
                            _ => "No matching files.",
                        };
                        ui.label(widgets::secondary(message, &p));
                    }
                    if result.is_some_and(|r| r.as_ref().is_ok_and(|r| r.truncated)) && !entries.is_empty() {
                        ui.label(widgets::secondary("Keep typing to narrow the search.", &p));
                    }
                    egui::ScrollArea::vertical().max_height(180.0).show(ui, |ui| {
                        for (i, file) in entries.iter().enumerate() {
                            let response = ui.selectable_label(i == picker.selected, &file.name).on_hover_text(file.path.as_str());
                            if response.clicked() {
                                pick = Some(file);
                            }
                            if scroll_selection && i == picker.selected {
                                response.scroll_to_me(None);
                            }
                        }
                    });
                });
        }
        if let Some(file) = pick {
            let mut reference = app.client.composer_file_reference(draft, file.path.as_str());
            if text[range.end..].chars().next().is_none_or(|c| !c.is_whitespace()) {
                reference.push(' ');
            }
            let caret = text[..range.start].chars().count() + reference.chars().count();
            text.replace_range(range, &reference);
            if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), id) {
                state.cursor.set_char_range(Some(egui::text::CCursorRange::one(egui::text::CCursor::new(caret))));
                state.store(ui.ctx(), id);
            }
            ui.memory_mut(|m| m.request_focus(id));
            picker = FilePicker::default();
        }
    }
    ui.data_mut(|data| data.insert_temp(state_id, picker));
    submit
}

fn message_history_keys(ui: &mut egui::Ui, app: &mut HirdApp, draft: &DraftRef, id: egui::Id, text: &mut String) {
    let history = &app.ui.composer_history;
    let mut index = app.ui.composer_history_walk.take().and_then(|(source, index)| {
        (source == *draft && history.get(index).map(String::as_str) == Some(text.as_str())).then_some(index)
    });
    track_ime(ui, &mut app.ui.ime_composing);
    if !app.ui.ime_composing && ui.memory(|m| m.has_focus(id)) && !history.is_empty() {
        let mut changed = false;
        ui.input_mut(|input| input.events.retain(|event| {
            let egui::Event::Key { key, pressed: true, modifiers, .. } = event else { return true };
            if !modifiers.is_none() {
                return true;
            }
            let next = match (key, index) {
                (Key::ArrowUp, None) if text.is_empty() => Some(0),
                (Key::ArrowUp, Some(i)) => Some((i + 1).min(history.len() - 1)),
                (Key::ArrowDown, Some(i)) => i.checked_sub(1),
                _ => return true,
            };
            index = next;
            *text = index.map_or_else(String::new, |i| history[i].clone());
            changed = true;
            false
        }));
        if changed {
            let mut state = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
            let end = egui::text::CCursor::new(text.chars().count());
            state.cursor.set_char_range(Some(egui::text::CCursorRange::one(end)));
            state.store(ui.ctx(), id);
        }
    }
    app.ui.composer_history_walk = index.map(|i| (draft.clone(), i));
}

/// The focus id of a composer's text box.
pub(crate) fn composer_id(d: &DraftRef) -> egui::Id {
    match d {
        DraftRef::Thread(k) => egui::Id::unique(("composer", k.to_string())),
        DraftRef::New(id) => egui::Id::unique(("draft", *id)),
    }
}

/// The chips above the text: a thumbnail (images) or a file mark, the name, the upload's
/// progress or error, the image routing, and a remove control.
fn chips(ui: &mut egui::Ui, app: &mut HirdApp, d: &DraftRef, chips: &[ChipView], actions: &mut Vec<Action>) {
    let p = app.p;
    // The choice belongs to the draft which received the clipboard data.
    if let Some(lp) = app.files.large_paste.as_ref().filter(|lp| &lp.draft == d) {
        use crate::{ux, ux_side};
        use hird_core::design::{space, sheet::ButtonVariant::Quiet};
        let field = composer_id(d);
        let len = lp.text.len();
        ui.label(widgets::secondary(format!("The pasted text is long ({}).", human_size(len as u64)), &p));
        let options = [attachments::LARGE_PASTE_FILE, attachments::LARGE_PASTE_TEXT, attachments::LARGE_PASTE_CANCEL];
        let ids = ["file", "text", "cancel"];
        let buttons = options.map(|label| ux::GroupButton::new(Quiet, label, None));
        let from_field = ui.memory(|m| m.has_focus(field) || (m.focused().is_none() && m.had_focus_last_frame(field)));
        let mut inside = from_field;
        let mut cancel = false;
        for (i, button) in ux::action_group(ui, &p, &buttons, None, None).decisions {
            ux_side::record_visible(ui, format!("composer.paste.large.{}", ids[i]), ux::Painted::same(button.rect));
            if button.has_focus() {
                inside = true;
                ui.memory_mut(|m| m.set_focus_lock_filter(button.id, egui::EventFilter { escape: true, ..Default::default() }));
            }
            if button.clicked() {
                if i < 2 {
                    actions.push(Action::LargePaste(i == 0));
                } else {
                    cancel = true;
                }
            }
        }
        if cancel || (inside && !crate::ux_dialog::any_open(ui.ctx()) && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))) {
            actions.push(Action::LargePasteCancel);
            ui.memory_mut(|m| m.request_focus(field));
        }
        ui.add_space(space::XS);
    }
    if let Some(n) = app.files.notice.clone() {
        ui.horizontal(|ui| {
            use hird_core::design::{icon, row};
            crate::ux::status_glyph(ui, icon::ERROR, p.failed, row::ONE);
            ui.label(widgets::secondary(n, &p));
            if crate::ux::icon_action(ui, &p, icon::CLOSE, "Dismiss", true).clicked() {
                app.files.notice = None;
            }
        });
    }
    if chips.is_empty() {
        return;
    }
    use hird_core::design::{row, scroll, space};

    let sources: Vec<_> = app.client.draft(d).into_iter().flat_map(|draft| draft.attachments.iter())
        .map(|attachment| (attachment.id, attachment.source.clone())).collect();
    let thumbnails: Vec<_> = chips.iter().map(|chip| {
        let key = match sources.iter().find(|(id, _)| *id == chip.id).and_then(|(_, source)| source.clone()) {
            Some(Source::Path { path }) => ThumbKey::Path(path),
            _ => ThumbKey::Chip(d.clone(), chip.id),
        };
        let thumbnail = app.files.thumb(&key);
        (key, thumbnail)
    }).collect();
    let plan = |room| {
        let plates: Vec<_> = chips.iter().zip(&thumbnails).map(|(chip, (_, thumb))| {
            AttachmentPlate::measure(ui, &p, chip, chip.image || thumb.is_some(), room)
        }).collect();
        let widths: Vec<_> = plates.iter().map(|plate| plate.width).collect();
        let rows = hird_core::shell_layout::wrap_rows(room, &widths, space::S, 0..plates.len());
        (plates, rows)
    };

    let room = ui.available_width();
    let (mut plates, mut rows) = plan(room);
    // Keep the attachment controls, editor and transcript in separate scroll regions.
    let limit = if hird_core::shell_layout::short_view(ui.ctx().content_rect().height()) {
        2
    } else {
        attachments::VISIBLE_ROWS
    };
    let cap = if plates.iter().any(|plate| plate.stack_actions) {
        row::THREE + row::ONE
    } else {
        f32::INFINITY
    };
    let height = |plates: &[AttachmentPlate], rows: &[Vec<usize>], limit| {
        rows.iter().take(limit).map(|row| row.iter().map(|&i| plates[i].height).fold(0.0, f32::max)).sum::<f32>()
            + space::S * rows.len().min(limit).saturating_sub(1) as f32
    };
    let scrolls = rows.len() > limit || height(&plates, &rows, limit) > cap;
    let content_width = if scrolls { room - scroll::GUTTER } else { room };
    if scrolls {
        (plates, rows) = plan(content_width);
    }
    let row_height = |row: &[usize]| row.iter().map(|&i| plates[i].height).fold(0.0, f32::max);
    let view_height = height(&plates, &rows, limit).min(cap);
    let total_height = rows.iter().map(|row| row_height(row)).sum::<f32>()
        + space::S * rows.len().saturating_sub(1) as f32;
    let mut draw_rows = |ui: &mut egui::Ui| {
        let (area, _) = ui.allocate_exact_size(egui::vec2(content_width, total_height), egui::Sense::hover());
        let mut y = area.top();
        for row in &rows {
            let mut x = area.left();
            for &i in row {
                let plate = &plates[i];
                let (key, thumbnail) = &thumbnails[i];
                let rect = egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(plate.width, plate.height));
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect).id_salt(chips[i].id));
                child.set_clip_rect(ui.clip_rect().intersect(rect));
                attachment_plate(&mut child, &p, d, &chips[i], key, thumbnail.as_ref(), plate, rect, actions);
                x += plate.width + space::S;
            }
            y += row_height(row) + space::S;
        }
    };
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        if scrolls {
            let anchor = "composer.attachments.scroll";
            let mut scroll = egui::ScrollArea::vertical().id_salt(("attachment-rows", d))
                .max_height(view_height).min_scrolled_height(view_height).auto_shrink([false, true])
                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden);
            if let Some(y) = crate::ux_side::take_scroll(ui.ctx(), anchor) {
                scroll = scroll.vertical_scroll_offset(y);
            }
            let out = scroll.show(ui, |ui| {
                let clip = ui.clip_rect();
                let content_right = ui.max_rect().left() + content_width;
                ui.set_clip_rect(clip.with_max_x(clip.right().min(content_right)));
                draw_rows(ui);
            });
            crate::ux_side::scrollbar(ui, &p, out.inner_rect, &out, anchor);
            crate::ux_side::record_visible(ui, "composer.attachments.viewport", crate::anchors::Anchor { visual: out.inner_rect, hit: None, text: None });
        } else {
            draw_rows(ui);
        }
    });
    ui.add_space(space::S);
}

struct AttachmentPlate {
    width: f32,
    height: f32,
    name_room: f32,
    caption: Option<Arc<egui::Galley>>,
    progress: Option<f32>,
    previewable: bool,
    retry: bool,
    route: bool,
    stack_actions: bool,
    action_height: f32,
}

fn attachment_choices() -> [crate::ux::GroupButton<'static>; 2] {
    use hird_core::design::sheet::ButtonVariant::Quiet;
    [crate::ux::GroupButton::new(Quiet, attachments::SEND_AS_IMAGE, None),
     crate::ux::GroupButton::new(Quiet, attachments::SEND_AS_FILE, None)]
}

fn retry_attachment_button() -> crate::ux::ButtonText<'static> {
    crate::ux::ButtonText { variant: hird_core::design::sheet::ButtonVariant::Quiet, label: attachments::RETRY, hint: None }
}

impl AttachmentPlate {
    fn measure(ui: &egui::Ui, p: &Palette, chip: &ChipView, previewable: bool, room: f32) -> Self {
        use crate::{ux, ux_side};
        use hird_core::design::{control, row, space, text};
        let retry = matches!(chip.status, ChipStatus::Failed { retry: true, .. });
        let failed = matches!(chip.status, ChipStatus::Failed { .. });
        let route = matches!(chip.status, ChipStatus::Ready) && chip.route == ImageRoute::Ask;
        let end = row::ICON_HIT * if previewable { 2.0 } else { 1.0 }
            + if retry { ux::button_size(ui, &retry_attachment_button()).x + space::XS } else { 0.0 };
        let glyph = control::HEIGHT_SMALL + space::S;
        let progress = match &chip.status { ChipStatus::Uploading { fraction, .. } => *fraction, _ => None };
        let caption = chip.status.caption().or_else(|| (chip.route == ImageRoute::AsFileCannotSee).then(|| attachments::CANNOT_SEE_IMAGE.into()));
        let error_w = if failed { text::CAPTION.size + space::XS } else { 0.0 };
        let name_width = ux_side::width(ui, &chip.name, ux::font(text::UI));
        let minimum_name = ux_side::width(ui, "mmm", ux::font(text::UI));
        let stack_actions = room < space::S * 3.0 + glyph + end + minimum_name;
        let inset = if stack_actions { space::XS } else { space::S };
        let body_inset = if stack_actions { inset } else { inset * 2.0 + control::HEIGHT_SMALL };
        let track_w = if progress.is_some() && !stack_actions { control::METER_W + space::S } else { 0.0 };
        let caption_width = caption.as_ref().map_or(0.0, |caption| ux_side::width(ui, caption, ux::font(text::CAPTION)) + track_w + error_w);
        let choices = attachment_choices().map(|choice| ux::button_size(ui, &choice.text).x);
        let route_width = if route { choices.iter().sum::<f32>() + space::XS } else { 0.0 };
        let chrome = inset + body_inset + if stack_actions { 0.0 } else { end + space::S };
        let width = (chrome + name_width.max(minimum_name))
            .max(inset + body_inset + caption_width.max(route_width)).ceil().min(room);
        let detail_room = (width - body_inset - inset).max(1.0);
        let action_height = if stack_actions {
            row::ICON_HIT * (1.0 + f32::from(u8::from(previewable)) + f32::from(u8::from(retry)))
        } else { 0.0 };
        let caption = caption.map(|caption| {
            let mut job = egui::text::LayoutJob::single_section(caption.into_owned(), egui::TextFormat {
                font_id: ux::font(text::CAPTION), color: p.text2, line_height: Some(text::CAPTION.line), ..Default::default()
            });
            job.wrap.max_width = (detail_room - error_w - track_w).max(1.0);
            job.wrap.max_rows = 2;
            job.wrap.break_anywhere = true;
            ui.fonts_mut(|f| f.layout_job(job))
        });
        let caption_h = caption.as_ref().map_or(0.0, |g| g.size().y.max(text::CAPTION.line));
        let route_h = if route {
            let sizes = attachment_choices().map(|choice| ux::button_in(ui, &choice.text, detail_room).0);
            let rows = hird_core::shell_layout::action_rows(detail_room, &sizes.map(|size| size.x), None, None).rows;
            rows.iter().map(|line| line.iter().map(|&i| sizes[i].y).fold(0.0, f32::max)).sum::<f32>()
                + rows.len().saturating_sub(1) as f32 * space::S
        } else { 0.0 };
        let height = if caption.is_some() || route {
            (row::ONE + action_height + caption_h + route_h + space::XS).max(row::TWO)
        } else { row::ONE + action_height };
        Self { width, height, name_room: (width - chrome).max(1.0), caption, progress, previewable, retry, route, stack_actions, action_height }
    }
}

#[allow(clippy::too_many_arguments, reason = "an attachment binds its draft and thumbnail to the action handlers")]
fn attachment_plate(
    ui: &mut egui::Ui, p: &Palette, draft: &DraftRef, chip: &ChipView, thumb_key: &ThumbKey,
    thumbnail: Option<&egui::TextureHandle>, plate: &AttachmentPlate, rect: egui::Rect, actions: &mut Vec<Action>,
) {
    use crate::{ux, ux_side};
    use hird_core::design::{control, icon, radius, row, space, text};

    let p = p.on_raised();
    let status = &chip.status;
    let failed = matches!(status, ChipStatus::Failed { .. });
    let error_w = if failed { text::CAPTION.size + space::XS } else { 0.0 };
    let track_w = if plate.progress.is_some() && !plate.stack_actions { control::METER_W + space::S } else { 0.0 };
    let retry_button = retry_attachment_button();
    ui.painter().rect_filled(rect, radius::CONTROL, p.raised);
    let anchor = format!("composer.attachment.{}", chip.id);
    let center_y = rect.top() + row::ONE / 2.0;
    let glyph_center = egui::pos2(rect.left() + space::S + control::HEIGHT_SMALL / 2.0, center_y);
    let inset = if plate.stack_actions { space::XS } else { space::S };
    let body_left = rect.left() + if plate.stack_actions { inset } else { space::S * 2.0 + control::HEIGHT_SMALL };
    let name = ux_side::elided(ui, &chip.name, &ux::font(text::UI), p.text, plate.name_room);
    let name_rect = ux_side::put(ui.painter(), name, body_left, rect.top(), row::ONE, p.text);
    let thumb_box = egui::Rect::from_center_size(glyph_center, egui::Vec2::splat(control::HEIGHT_SMALL));
    if plate.stack_actions {
        // There is room for the name and action labels on separate rows.
    } else if let Some(thumbnail) = thumbnail {
        let size = thumbnail.size_vec2();
        let scaled = size * (control::HEIGHT_SMALL / size.x.max(size.y).max(1.0));
        let target = egui::Rect::from_center_size(thumb_box.center(), scaled);
        ui.painter().image(thumbnail.id(), target, egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)), egui::Color32::WHITE);
    } else {
        ux::glyph(ui.painter(), glyph_center, row::ICON, if chip.image { icon::IMAGE } else { icon::FILE }, p.text2);
    }

    let mut open = false;
    if plate.previewable && !plate.stack_actions {
        let value_hit = thumb_box.union(name_rect);
        open = ui.interact(value_hit, ui.scope_id().with(("attachment-value", chip.id)), egui::Sense::CLICK)
            .on_hover_text(&chip.name).clicked();
    }
    if let Some(caption) = &plate.caption {
        let y = rect.top() + row::ONE + plate.action_height;
        if let Some(fraction) = plate.progress.filter(|_| !plate.stack_actions) {
            let track = egui::Rect::from_min_size(
                egui::pos2(body_left, y + (text::CAPTION.line - control::METER_H) / 2.0),
                egui::vec2(control::METER_W, control::METER_H),
            );
            ui.painter().rect_filled(track, control::METER_H / 2.0, p.pressed);
            ui.painter().rect_filled(track.with_max_x(track.left() + track.width() * fraction), control::METER_H / 2.0, p.text2);
        }
        if failed {
            ux::glyph(ui.painter(), egui::pos2(body_left + text::CAPTION.size / 2.0, y + text::CAPTION.line / 2.0), text::CAPTION.size, icon::ERROR, p.failed);
        }
        ui.painter().galley(egui::pos2(body_left + track_w + error_w, y), caption.clone(), p.text2);
    }
    if plate.route {
        let at = egui::pos2(body_left, rect.top() + row::ONE + plate.action_height + plate.caption.as_ref().map_or(0.0, |g| g.size().y.max(text::CAPTION.line)));
        let row_rect = egui::Rect::from_min_max(at, rect.right_bottom() - egui::vec2(inset, space::XS));
        ui.scope_builder(egui::UiBuilder::new().max_rect(row_rect).layout(egui::Layout::top_down(egui::Align::Min)), |ui| {
            for (i, r) in ux::action_group(ui, &p, &attachment_choices(), None, None).decisions {
                crate::ux_side::record_visible(ui, format!("{anchor}.route.{i}"), crate::anchors::Anchor { visual: r.rect, hit: Some(r.rect), text: None });
                if r.clicked() {
                    actions.push(Action::SendAs(draft.clone(), chip.id, if i == 0 { SendAs::Image } else { SendAs::File }));
                }
            }
        });
    }

    let mut right = rect.right() - inset;
    let mut action_top = rect.top() + row::ONE;
    let mut action = |ui: &mut egui::Ui, id: &str, code: char, tip: &str| {
        let r = if plate.stack_actions {
            let r = egui::Rect::from_min_size(egui::pos2(rect.left() + inset, action_top), egui::Vec2::splat(row::ICON_HIT));
            action_top += row::ICON_HIT;
            r
        } else {
            let r = egui::Rect::from_min_size(egui::pos2(right - row::ICON_HIT, center_y - row::ICON_HIT / 2.0), egui::Vec2::splat(row::ICON_HIT));
            right = r.left();
            r
        };
        let rb = crate::ux::interact(ui, r, ui.scope_id().with((chip.id, id)), egui::Sense::click());
        let st = ux::interaction(&rb);
        let painted = ux_side::icon_action(ui.painter(), &p, r, st, code);
        ux_side::record_visible(ui, format!("{anchor}.{id}"), painted);
        rb.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tip));
        rb.on_hover_text(tip).clicked()
    };
    let remove_tip = if status.pending() { "Remove (cancels the upload)" } else { "Remove" };
    if action(ui, "remove", icon::CLOSE, remove_tip) {
        actions.push(Action::RemoveAttachment(draft.clone(), chip.id));
    }
    if plate.previewable {
        open |= action(ui, "preview", icon::EYE, "Open image");
    }
    if open {
        let source = match thumb_key {
            ThumbKey::Path(path) => crate::images::ImageSource::Path(path.clone()),
            ThumbKey::Chip(draft, id) => crate::images::ImageSource::Draft(draft.clone(), *id),
        };
        actions.push(Action::OpenImage(source, chip.name.clone()));
    }
    if plate.retry {
        let size = ux::button_size(ui, &retry_button);
        let r = if plate.stack_actions {
            egui::Rect::from_min_size(egui::pos2(rect.left() + inset, action_top),
                egui::vec2(size.x.min(rect.width() - 2.0 * inset), row::ICON_HIT))
        } else {
            egui::Rect::from_min_size(egui::pos2(right - size.x - space::XS, center_y - size.y / 2.0), size)
        };
        let resp = crate::ux::interact(ui, r, ui.scope_id().with(("attachment-retry", chip.id)), egui::Sense::click());
        let painter = ui.painter_at(r);
        let painted = if plate.stack_actions {
            ux::row_back(&painter, &p, r, ux::interaction(&resp));
            let label = ux_side::elided(ui, retry_button.label, &ux::font(text::UI), p.text, (r.width() - space::XS).max(0.0));
            let ink = ux_side::put(&painter, label, r.left() + space::XS, r.top(), row::ICON_HIT, p.text);
            ux::row_front(&painter, &p, r, ux::interaction(&resp));
            ux::Painted { visual: r, hit: r, text: Some(ink) }
        } else {
            ux::paint_button(ui, &p, r, ux::interaction(&resp), &retry_button)
        };
        ux_side::record_visible(ui, format!("{anchor}.retry"), painted);
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, retry_button.label));
        if resp.clicked() {
            actions.push(Action::RetryAttachment(draft.clone(), chip.id));
        }
    }
    ux_side::record_visible(ui, anchor, crate::anchors::Anchor { visual: rect, hit: None, text: Some(name_rect) });
}

pub(crate) fn human_size(bytes: u64) -> String {
    #[allow(clippy::cast_precision_loss, reason = "a rounded size for people")]
    let b = bytes as f64;
    if b >= 1024.0 * 1024.0 { format!("{:.1} MB", b / 1024.0 / 1024.0) } else { format!("{:.0} KB", (b / 1024.0).ceil()) }
}

/// The attachment button: the system's file picker, several files at once.
fn attach_button(ui: &mut egui::Ui, app: &HirdApp, d: &DraftRef, actions: &mut Vec<Action>) {
    let p = app.p;
    let tip = if app.files.picking { "The file picker is open" } else { "Attach files (or drop them here, or paste)" };
    let attach = crate::ux::icon_action(ui, &p, hird_core::design::icon::ATTACH, tip, !app.files.picking);
    crate::ux_side::record_visible(ui, "composer.attach.pick", crate::anchors::Anchor {
        visual: attach.rect, hit: (!app.files.picking).then_some(attach.rect), text: None,
    });
    if attach.clicked() {
        actions.push(Action::AttachPick(d.clone()));
    }
}

/// Everything under the transcript of a started thread.
/// `reserve`: the room to leave right of the editor for the Todo list beside it; the control row
/// under the editor keeps the whole width.
pub(crate) fn bottom(ui: &mut egui::Ui, app: &mut HirdApp, map: &AttentionMap, key: &ThreadKey, reserve: f32, actions: &mut Vec<Action>) -> Option<egui::Rect> {
    let p = app.p;
    // Dictated words for a thread whose composer is not this one: the end of its draft.
    for k in crate::voice::settle_elsewhere(app, Some(&DraftRef::Thread(key.clone()))) {
        actions.push(Action::DraftEdited(k));
    }
    // An arriving request does not take focus: it is announced here.
    if let Some(a) = app.client.state.arrivals.last() {
        let title = app.client.state.summary(&a.key).map(|s| s.title.as_str());
        let notice = hird_core::header::request_arrival_notice(title, a.kind.word());
        let k = a.key.clone();
        ui.horizontal(|ui| {
            widgets::icon(ui, 14.0, |pa, c, d| icons::warning(pa, c, d, p.needs, p.bg));
            let r = ui.add(egui::Label::new(widgets::secondary(format!("{notice} · {} to go there", app.ui.bindings.label(hird_core::commands::Cmd::NeedsNext)), &p)).sense(egui::Sense::click()));
            crate::ux_side::record_visible(ui, "composer.request.open", crate::ux::Painted::same(r.rect));
            if r.clicked() {
                actions.push(Action::OpenRequest(k));
            }
        });
        ui.add_space(4.0);
    }
    let compacting = app.client.compacting(key);
    #[cfg(feature = "desktop")]
    crate::desktop_call::bar(ui, app, key);
    if compacting {
        ui.label(widgets::secondary("Compacting context…", &p));
    }
    let controls = thread_row(&app.client.state, key);
    if matches!(&controls, ControlRowView::Row(row) if row.fast.is_some_and(|speed| speed.ultrafast_on)) {
        composer_status(ui, &p, ULTRAFAST_WARNING, hird_core::design::icon::WARNING, p.needs);
    }
    let editor = match composer(&app.client.state, map, key) {
        ComposerView::Absent { holder_line } => {
            use hird_core::design::{icon, radius, space, text};
            #[allow(clippy::cast_possible_truncation, reason = "design tokens")]
            let inset = Margin::symmetric(space::M as i8, space::S as i8);
            let status = egui::Frame::NONE.fill(p.faint).corner_radius(radius::CARD).inner_margin(inset).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = space::S;
                    crate::ux::status_glyph(ui, icon::INFO, p.text2, text::CAPTION.line);
                    crate::cards::role_label(ui, &holder_line, text::CAPTION, p.text2).rect
                })
            });
            crate::ux_side::record_visible(ui, "composer.readOnly.status", crate::anchors::Anchor {
                visual: status.response.rect, hit: None, text: Some(status.inner.inner),
            });
            None
        }
        ComposerView::Shown { placeholder, dimmed_hint, question_hint, stop, chips: chip_views, blocked, running, send_now, editing, shell, .. } => {
            let feedback=crate::planning::composer(app,key)["feedbackRevision"].is_number();
            let running = !feedback && (running || compacting);
            // `!` mode (P346): not while a queued message is being edited.
            let shell = shell.filter(|_| !editing && !feedback);
            // A command runs and is answered; it is never sent into the running turn.
            let send_now = send_now.filter(|_| !compacting && shell.is_none());
            // A request waiting on the user dims the composer only when no turn runs; while one
            // runs, a message can still be queued behind the answer (D166).
            let dimmed = !feedback && dimmed_hint.is_some() && !running;
            // The message before is still on its way: Send and Queue wait for its answer.
            let sending = !editing && app.client.sending(key);
            let blocked = if sending { Some("The message before is still on its way.".to_owned()) } else if feedback {None} else { blocked };
            queue_strip(ui, app, key, send_now, actions);
            let d = DraftRef::Thread(key.clone());
            let id = composer_id(&d);
            let mut submit = Submit::None;
            let (queue_key, now_key) = match app.ui.send_key {
                SendKey::Enter => ("Enter", "Ctrl+Enter"),
                SendKey::CtrlEnter => ("Ctrl+Enter", "Ctrl+Shift+Enter"),
            };
            // One surface (spec-shell §5): the input fill, radius 8, padding 12; the text on
            // top, the column wide; under it one row — the hint on the left, then attach,
            // voice, the primary and the quiet actions — so the text never runs under them.
            use hird_core::design::{line as dline, radius, space, text as tx};
            #[allow(clippy::cast_possible_truncation, reason = "a token")]
            let pad = if hird_core::shell_layout::reflow_chat(ui.available_width()) { space::XS } else { space::M } as i8;
            let mut frame = egui::Frame::NONE.fill(p.faint).corner_radius(radius::CARD).inner_margin(Margin::same(pad));
            if shell.is_some() {
                frame = frame.fill(widgets::blend(p.faint, p.shell, f32::from(p.shell_tint().a()) / 255.0));
            }
            let inner = ui.scope(|ui| {
            ui.set_max_width((ui.available_width() - reserve).max(1.0));
            frame.show(ui, |ui| {
                ui.set_width(ui.available_width());
                // 12 + the text + 8 + the action row + 12: nothing else between them.
                ui.spacing_mut().item_spacing.y = 0.0;
                if dimmed {
                    ui.multiply_opacity(0.6);
                }
                if let Some(sh) = &shell
                    && shell_prompt_row(ui, &p, &sh.prompt, &sh.cwd)
                    && let Some(draft) = app.client.state.drafts.get_mut(key)
                {
                    draft.text = compose::leave_shell_mode(&draft.text);
                    actions.push(Action::DraftEdited(d.clone()));
                    app.ui.focus_composer = true;
                }
                if !editing {
                    chips(ui, app, &d, &chip_views, actions);
                    let mut remove = None;
                    if let Some(draft) = app.client.state.drafts.get(key) && !draft.excerpts.is_empty() {
                        ui.horizontal_wrapped(|ui| {
                            for (index, excerpt) in draft.excerpts.iter().enumerate() {
                                let label = format!("{} ×", excerpt.label);
                                let b = crate::ux::ButtonText { variant: hird_core::design::sheet::ButtonVariant::Quiet, label: &label, hint: None };
                                let button = crate::ux::button(ui, &p, &b, !dimmed).on_hover_text(hird_core::compose::REMOVE_EXCERPT);
                                crate::ux_side::record_visible(ui, format!("composer.excerpt.{index}.remove"), crate::anchors::Anchor {
                                    visual: button.rect, hit: (!dimmed).then_some(button.rect), text: None,
                                });
                                if button.clicked() {
                                    remove = Some(excerpt.token.clone());
                                }
                            }
                        });
                    }
                    if let Some(token) = remove && let Some(draft) = app.client.state.drafts.get_mut(key) {
                        draft.remove_excerpt(&token);
                        actions.push(Action::DraftEdited(d.clone()));
                    }
                }
                let mic = shell.is_none() && !editing && crate::voice_capture::AVAILABLE;
                let mut voice_click = None;
                #[cfg(feature = "desktop")]
                let call = shell.is_none() && !editing && crate::desktop_call::phone_offered(app, key);
                #[cfg(feature = "desktop")]
                let mut call_click = false;
                submit = text_column(ui, app, key, &d, id, &placeholder, dimmed, editing, actions);
                if mic {
                    voice_line(ui, app, &d);
                }
                ui.add_space(space::S);
                // The hint: the queue's, an edit's, `!` mode's, or why sending waits.
                let hint = if let Some(progress) = app.client.state.hub.connection_hint() {
                    Some(progress.to_owned())
                } else if editing {
                    Some("Editing a queued message".to_owned())
                } else if let Some(h) = dimmed_hint.as_ref().or(question_hint.as_ref()) {
                    Some(h.clone())
                } else if let Some(sh) = &shell {
                    Some(sh.hint.clone())
                } else if let Some(why) = blocked.clone().filter(|_| !chip_views.is_empty()) {
                    Some(why)
                } else {
                    // While a turn runs, what Queue does.
                    running.then(|| "Delivered when the running turn ends".to_owned())
                };
                let mut buttons = |ui: &mut egui::Ui, submit: &mut Submit| {
                    ui.spacing_mut().item_spacing.x = space::XS;
                    if crate::btw::armed(app,key) {
                        if ui.button("Cancel BTW").clicked(){crate::btw::cancel(app,key);}
                        if ui.button("Open BTW").clicked(){*submit=Submit::Send;}
                        return;
                    }
                    if dimmed {
                        return;
                    }
                    if editing {
                        let can = app.client.state.queue_edits.get(key).is_some_and(|e| e.input().is_some());
                        if composer_action(ui, &p, "queue.save", true, "Save", Some(queue_key), can).clicked() && can {
                            actions.push(Action::Send(key.clone()));
                        }
                        if composer_action(ui, &p, "queue.cancelEdit", false, "Cancel edit", None, true).on_hover_text("Leave it as it was (Esc)").clicked() {
                            actions.push(Action::QueueEditEnd(key.clone()));
                        }
                        return;
                    }
                    if let Some(sh) = &shell {
                        // Run (Queue run while a turn runs); no Send now, no attachments.
                        let tip = if running { "Runs when the running turn ends, then the agent answers" } else { "Run it here, then the agent answers" };
                        if running && stop && composer_action(ui, &p, "action.stop", false, "Stop", None, true).on_hover_text("Stop the running turn; nothing is sent (Esc)").clicked() {
                            actions.push(Action::Stop(key.clone()));
                        }
                        if composer_action(ui, &p, "action.run", true, sh.run_label, Some(queue_key), sh.ready).on_hover_text(tip).clicked() && sh.ready {
                            *submit = Submit::Send;
                        }
                        return;
                    }
                    let has = app.client.state.drafts.get(key).is_some_and(|x| !x.text.trim().is_empty() || !x.attachments.is_empty());
                    if !running {
                        if sending {
                            composer_button(ui, &p, false, "Sending…", None, false);
                        } else {
                            let r = composer_action(ui, &p, "action.send", true, "Send", Some("Enter"), has && blocked.is_none());
                            let r = match blocked.as_deref() {
                                Some(why) if has => r.on_hover_text(why),
                                _ => r,
                            };
                            if r.clicked() && has && blocked.is_none() {
                                *submit = Submit::Send;
                            }
                        }
                    } else {
                        if stop && composer_action(ui, &p, "action.stop", false, "Stop", None, true).on_hover_text("Stop the running turn; nothing is sent (Esc)").clicked() {
                            actions.push(Action::Stop(key.clone()));
                        }
                        if let Some(what) = send_now {
                            // Quiet, and disabled while there is nothing to send (like Send and Queue).
                            let r = composer_action(ui, &p, "action.sendNow", false, hird_core::queue::SEND_NOW, None, has && blocked.is_none()).on_hover_text(format!("{what} ({now_key})"));
                            if r.clicked() && has && blocked.is_none() {
                                *submit = Submit::SendNow;
                            }
                        }
                        let tip = "Delivered when the running turn ends";
                        let r = composer_action(ui, &p, "action.queue", true, "Queue", Some(queue_key), has && blocked.is_none());
                        let r = match blocked.as_deref() {
                            Some(why) if has => r.on_hover_text(why),
                            _ => r.on_hover_text(tip),
                        };
                        if r.clicked() && has && blocked.is_none() {
                            *submit = Submit::Send;
                        }
                    }
                    // Attachments can be prepared while a turn runs (4 from the primary: the
                    // row's own spacing).
                    #[cfg(feature = "desktop")]
                    if call {
                        call_click = crate::desktop_call::phone(ui, app, key, !dimmed);
                    }
                    voice_button(ui, app, &d, &mut voice_click);
                    attach_button(ui, app, &d, actions);
                };
                let row = ui.horizontal(|ui| {
                    ui.set_min_height(hird_core::design::control::HEIGHT);
                    let r = ui.with_layout(egui::Layout::right_to_left(egui::Align::Center).with_main_wrap(true), |ui| {
                        buttons(ui, &mut submit);
                        let actions_rect = ui.min_rect();
                        crate::anchors::record(ui.ctx(), "composer.actions", crate::anchors::Anchor { visual: actions_rect, hit: None, text: None });
                        // The hint takes what the buttons leave, on the left.
                        if let Some(h) = &hint && ui.available_width() > 0.0 {
                            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                ui.add(egui::Label::new(egui::RichText::new(h).font(theme::ui(tx::CAPTION.size)).color(p.text2)).truncate());
                            });
                        }
                    });
                    r.response.rect
                });
                let _ = row;
                voice_clicked(app, &d, voice_click);
                #[cfg(feature = "desktop")]
                if call_click { crate::desktop_call::ask(app, key); }
            })
            }).inner;
            if shell.is_some() {
                // The shell-mode bar on the left edge (P346, the border policy).
                let r = inner.response.rect;
                let bar = egui::Rect::from_min_max(r.left_top(), egui::pos2(r.left() + dline::MULTI, r.bottom()));
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "a token")]
                let rr = radius::CARD as u8;
                ui.painter().rect_filled(bar, egui::CornerRadius { nw: rr, sw: rr, ne: 0, se: 0 }, p.shell);
            }
            crate::ux_side::record_visible(ui, "composer", crate::anchors::Anchor { visual: inner.response.rect, hit: None, text: None });
            if ui.memory(|m| m.has_focus(id)) {
                ui.painter().rect_stroke(inner.response.rect, hird_core::design::radius::CARD, egui::Stroke::new(hird_core::design::line::FOCUS, p.focus), egui::StrokeKind::Inside);
            }
            let ready_shell = shell.as_ref().is_none_or(|sh| sh.ready);
            if !ready_shell {
                submit = Submit::None;
            }
            let compact_command = !feedback && !editing && app.client.draft(&d).is_some_and(|draft| compose::is_compact_command(&draft.text));
            match submit {
                Submit::None => {}
                _ if crate::btw::input(app,key).is_some()=>actions.push(Action::Send(key.clone())),
                _ if compact_command => actions.push(Action::Compact(key.clone())),
                // Saving an edit, sending, or (while a turn runs) queueing.
                Submit::Send => actions.push(Action::Send(key.clone())),
                // Send now with nothing to send does nothing (its button is disabled).
                Submit::SendNow if running && !editing && send_now.is_some() && shell.is_none() => {
                    if app.client.state.drafts.get(key).is_some_and(|x| !x.text.trim().is_empty() || !x.attachments.is_empty()) {
                        actions.push(Action::SendNow(key.clone()));
                    }
                }
                // Not offered (no turn, or a request waits): an ordinary send, or a queue.
                Submit::SendNow => actions.push(Action::Send(key.clone())),
            }
            // Esc while dictating drops the dictation (and its words), before anything else.
            if crate::voice::state(app, &d).0.active() && ui.memory(|m| m.has_focus(id)) && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
                crate::voice::cancel(app, &d);
            }
            // Esc leaves an edit; otherwise it stops the running turn from the composer.
            if (editing || stop) && ui.memory(|m| m.has_focus(id)) && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
                actions.push(if editing { Action::QueueEditEnd(key.clone()) } else { Action::Stop(key.clone()) });
            }
            Some(inner.response.rect)
        }
    };
    // The control row 4 under the composer (the column's item spacing).
    if let ControlRowView::Row(row) = controls {
        let target = Target::Thread(key.clone());
        if ui.available_width() < hird_core::design::shell::COLUMN_MIN {
            use hird_core::design::{row, space};
            egui::ScrollArea::vertical().id_salt("composer-controls").max_height(2.0 * row::ONE + space::XS)
                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                .show(ui, |ui| control_row(ui, app, &row, &target, actions));
        } else {
            control_row(ui, app, &row, &target, actions);
        }
    }
    editor
}

/// A flat menu's rows: `menu.width` outer, less its padding on each side.
const MENU_INNER: f32 = hird_core::design::menu::WIDTH - 2.0 * hird_core::design::menu::PAD;

/// A composer button: the primary (filled) when it can act now, otherwise quiet; `enabled`
/// false draws it disabled (muted, no hover).
fn composer_button(ui: &mut egui::Ui, p: &Palette, primary: bool, label: &str, hint: Option<&str>, enabled: bool) -> egui::Response {
    let variant = if primary { hird_core::design::sheet::ButtonVariant::Primary } else { hird_core::design::sheet::ButtonVariant::Quiet };
    let mut text = crate::ux::ButtonText { variant, label, hint };
    if hint.is_some() && crate::ux::button_size(ui, &text).x > ui.max_rect().width() {
        text.hint = None;
    }
    crate::ux::button_elided(ui, p, &text, enabled)
}

pub(crate) fn composer_action(ui: &mut egui::Ui, p: &Palette, id: &str, primary: bool, label: &str, hint: Option<&str>, enabled: bool) -> egui::Response {
    let response = composer_button(ui, p, primary, label, hint, enabled);
    crate::ux_side::record_visible(ui, format!("composer.{id}"), crate::anchors::Anchor {
        visual: response.rect, hit: enabled.then_some(response.rect), text: None,
    });
    response
}

/// The text box of a started thread's composer, on its draft — or, while a queued message is
/// being edited, on that edit (D166).
#[allow(clippy::too_many_arguments, reason = "the two layouts of one composer share it")]
fn text_column(ui: &mut egui::Ui, app: &mut HirdApp, key: &ThreadKey, d: &DraftRef, id: egui::Id, placeholder: &str, dimmed: bool, editing: bool, actions: &mut Vec<Action>) -> Submit {
    if editing && let Some(edit) = app.client.state.queue_edits.get(key) {
        app.ui.composer_history_walk = None;
        let mut text = edit.text.clone();
        let submit = file_text_box(ui, app, d, &mut text, id, "The queued message…", true);
        // Written back only when it changed (the state's revision, `Tracked`).
        if app.client.state.queue_edits.get(key).is_some_and(|edit| edit.text != text)
            && let Some(edit) = app.client.state.queue_edits.get_mut(key)
        {
            edit.text = text;
        }
        return submit;
    }
    // `!` mode (P346): the field shows the command without its bang, in mono.
    let shell = crate::btw::input(app,key).is_none() && hird_core::header::shell_mode(&app.client.state, key).is_some();
    ui.data_mut(|data| data.insert_temp(id.with("shell-mode"), shell));
    let comp = if shell { None } else { hird_core::skills::for_thread(&app.client.state, key) };
    let mut text = crate::btw::input(app,key).map(str::to_owned).unwrap_or_else(||app.client.state.drafts.get(key).map_or_else(String::new,|d|d.text.clone()));
    let had = text.clone();
    if shell {
        app.ui.composer_history_walk = None;
        let history = compose::shell_history(&app.client.state, key);
        let mut field = compose::shell_field(&text).to_owned();
        let leave = if dimmed { None } else { shell_keys(ui, id, &mut field, &history) };
        let submit = file_text_box(ui, app, d, &mut field, id, placeholder, !dimmed);
        text = match leave {
            Some(ShellLeave::Keep) => field,
            Some(ShellLeave::Clear) => String::new(),
            None => compose::draft_from_field(&field, true),
        };
        if text != had {
            actions.push(Action::DraftEdited(d.clone()));
        }
        store_draft(app, key, text);
        return submit;
    }
    if !dimmed {
        message_history_keys(ui, app, d, id, &mut text);
    }
    if let Some(c) = &comp && !dimmed {
        skills_ui::keys(ui, &mut app.ui.skills, id, c, &mut text, &mut app.ui.focus_composer);
    }
    if !dimmed {
        dictated_words(ui, app, d, id, &mut text);
    }
    let submit = file_text_box(ui, app, d, &mut text, id, placeholder, !dimmed);
    if let Some(c) = &comp && !dimmed {
        let p = app.p;
        skills_ui::show(ui, &mut app.ui.skills, id, c, &app.client.state, &mut text, &mut app.ui.focus_composer, &p, actions);
    }
    // A `!` typed at the very start enters `!` mode: the field then shows the rest, so the
    // caret steps back over the absorbed bang.
    if compose::is_shell_draft(&text) && !compose::is_shell_draft(&had) && shell_capable(app, key) {
        shift_caret(ui, id, -1);
        ui.ctx().request_repaint();
    }
    if text != had && crate::btw::edit(app,key,&text) {return submit;}
    if crate::btw::input(app,key).is_some(){return submit;}
    if text != had {
        actions.push(Action::DraftEdited(d.clone()));
    }
    store_draft(app, key, text);
    submit
}

/// The draft's text as the box left it. Written only when it differs: every frame comes here,
/// and a mutable borrow of the state moves its revision (the sidebar cache, `Tracked`).
fn store_draft(app: &mut HirdApp, key: &ThreadKey, text: String) {
    if app.client.state.drafts.get(key).is_some_and(|draft| draft.text == text) {
        return;
    }
    app.client.state.mutate_non_sidebar(|s| {
        s.drafts.entry(key.clone()).or_default().text = text;
    });
}

/// Finished dictation (docs/plan/voice.md): its words go in at the caret, once, and the caret
/// moves past them. Never sent by themselves.
fn dictated_words(ui: &egui::Ui, app: &mut HirdApp, key: &DraftRef, id: egui::Id, text: &mut String) {
    let state = egui::TextEdit::load_state(ui.ctx(), id);
    let caret = state.as_ref().and_then(|s| s.cursor.char_range()).map_or(text.chars().count(), |r| r.primary.index.into());
    let at = text.char_indices().nth(caret).map_or(text.len(), |(i, _)| i);
    let Some(words) = crate::voice::take_for(app, key, &text[..at]) else { return };
    text.insert_str(at, &words);
    let mut state = state.unwrap_or_default();
    state.cursor.set_char_range(Some(egui::text::CCursorRange::one(egui::text::CCursor::new(caret + words.chars().count()))));
    state.store(ui.ctx(), id);
    ui.ctx().request_repaint();
}

fn composer_status(ui: &mut egui::Ui, p: &Palette, note: &str, glyph: char, ink: egui::Color32) {
    use hird_core::design::{space, text};
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = space::S;
        crate::ux::status_glyph(ui, glyph, ink, text::CAPTION.line);
        ui.label(widgets::secondary(note, p));
    });
}

/// Under the text while dictating: the words heard so far, or why it failed.
fn voice_line(ui: &mut egui::Ui, app: &HirdApp, key: &DraftRef) {
    let p = app.p;
    let view = crate::voice::view(app, key);
    if let Some(why) = view["error"].as_str() {
        composer_status(ui, &p, why, hird_core::design::icon::ERROR, p.failed);
    } else if let Some(status) = view["status"].as_str().filter(|s| !s.is_empty()) {
        ui.label(widgets::secondary(status, &p).italics());
    }
}

/// What the mic button asked for this frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VoiceClick {
    Start,
    Stop,
}

/// The mic's click, once the buttons are drawn.
fn voice_clicked(app: &mut HirdApp, key: &DraftRef, click: Option<VoiceClick>) {
    match click {
        Some(VoiceClick::Start) => crate::voice::start(app, key, None),
        Some(VoiceClick::Stop) => crate::voice::stop(app, key),
        None => {}
    }
}

/// The mic (voice input), on every composer where this build can record: enabled when any
/// connected target can transcribe (P392), otherwise disabled with the reason.
fn voice_button(ui: &mut egui::Ui, app: &HirdApp, key: &DraftRef, click: &mut Option<VoiceClick>) {
    if !crate::voice_capture::AVAILABLE {
        return;
    }
    if let crate::voice::Offer::Unavailable(why) = crate::voice::offer(app, key) {
        let p = app.p;
        crate::ux::icon_action(ui, &p, hird_core::design::icon::MIC, &why, false);
        return;
    }
    let p = app.p;
    let (state, _) = crate::voice::state(app, key);
    let busy = app.client.dictation().is_some_and(|d| &d.key != key);
    #[cfg(feature = "desktop")]
    let busy = busy || crate::desktop_call::busy(app);
    if state.active() {
        // Listening: a pulse behind the stop mark, swelling with the voice.
        #[allow(clippy::cast_possible_truncation, reason = "a pulse phase; precision does not matter")]
        let t = ui.input(|i| i.time) as f32;
        let r = widgets::icon_button(ui, &p, 16.0, "Stop and put the words in the message (Esc drops them)", |pa, c, d, _| {
            let swell = 0.55 + 0.25 * (t * 6.0).sin().abs() + 0.2 * app.voice.level;
            pa.circle_filled(c, d * swell * 0.7, p.failed.gamma_multiply(0.3));
            icons::stop_square(pa, c, d, p.failed);
        });
        ui.ctx().request_repaint_after(crate::display::animation_delay(ui.ctx(), std::time::Duration::from_millis(50)));
        if r.clicked() {
            *click = Some(VoiceClick::Stop);
        }
    } else if state == crate::voice::State::Stopping {
        widgets::icon(ui, 24.0, |pa, c, d| icons::spinner(pa, c, d * 0.6, p.text2)).on_hover_text("Finishing the dictation…");
    } else {
        let view = crate::voice::view(app, key);
        let tip = if busy { "The microphone is already in use" } else { view["button"]["detail"].as_str().unwrap_or("Dictate") };
        // Why a desktop call cannot start here is the voice control's reason.
        #[cfg(feature = "desktop")]
        let tip = match key {
            DraftRef::Thread(k) => crate::desktop_call::reason(app, k).map_or_else(|| tip.to_owned(), |r| format!("{tip}\n{r}")),
            DraftRef::New(_) => tip.to_owned(),
        };
        let r = crate::ux::icon_action(ui, &p, hird_core::design::icon::MIC, &tip, !busy);
        if r.clicked() && !busy {
            *click = Some(VoiceClick::Start);
        }
    }
}

/// How a `!`-mode field is left this frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ShellLeave {
    /// Backspace at the start, or the prompt row's ×: the text stays.
    Keep,
    /// Select all and delete.
    Clear,
}

/// The thread can run a `!command` (its composer then has `!` mode).
fn shell_capable(app: &HirdApp, key: &ThreadKey) -> bool {
    let caps = app.client.state.transcripts.get(key).and_then(|t| t.effective.as_ref()).map_or(&[][..], |e| e.capabilities.as_slice());
    hird_protocol::has_capability(caps, &hird_protocol::Capability::UserShellCommand)
}

/// Move the caret of text box `id` by `by` characters.
fn shift_caret(ui: &egui::Ui, id: egui::Id, by: isize) {
    if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), id)
        && let Some(range) = state.cursor.char_range()
    {
        let at = usize::from(range.primary.index).saturating_add_signed(by);
        state.cursor.set_char_range(Some(egui::text::CCursorRange::one(egui::text::CCursor::new(at))));
        state.store(ui.ctx(), id);
    }
}

/// The keys of a focused `!`-mode field, taken before the text box sees them (P346):
/// Backspace at the very start (or deleting a whole-field selection) leaves the mode; ↑ on the
/// first line and ↓ on the last walk through the thread's earlier commands.
fn shell_keys(ui: &mut egui::Ui, id: egui::Id, field: &mut String, history: &[String]) -> Option<ShellLeave> {
    if !ui.memory(|m| m.has_focus(id)) {
        return None;
    }
    let hid = id.with("shell-history");
    let mut walk = ui.data_mut(|d| d.get_temp::<compose::ShellHistory>(hid)).unwrap_or_default();
    // The walk ends once the user edits what it put in the field.
    if walk.walking() && ui.data(|d| d.get_temp::<String>(hid.with("shown"))).as_deref() != Some(field.as_str()) {
        walk.reset();
    }
    let (a, b) = egui::TextEdit::load_state(ui.ctx(), id)
        .and_then(|s| s.cursor.char_range())
        .map_or((0, 0), |r| (usize::from(r.primary.index), usize::from(r.secondary.index)));
    let chars = field.chars().count();
    let first_line = field.find('\n').map_or(chars, |i| field[..i].chars().count());
    let last_line_start = field.rfind('\n').map_or(0, |i| field[..=i].chars().count());
    let mut leave = None;
    let mut recalled = None;
    ui.input_mut(|i| {
        i.events.retain(|e| {
            let egui::Event::Key { key, pressed: true, modifiers, .. } = e else { return true };
            match key {
                Key::Backspace | Key::Delete if leave.is_none() => {
                    let k = if *key == Key::Backspace { compose::FieldKey::Backspace } else { compose::FieldKey::Delete };
                    match compose::shell_key(k, a, b, chars) {
                        compose::ShellKey::Pass => true,
                        compose::ShellKey::LeaveKeep => {
                            leave = Some(ShellLeave::Keep);
                            false
                        }
                        compose::ShellKey::LeaveClear => {
                            leave = Some(ShellLeave::Clear);
                            false
                        }
                    }
                }
                Key::ArrowUp if modifiers.is_none() && a == b && a <= first_line && recalled.is_none() => match walk.up(history, field) {
                    Some(c) => {
                        recalled = Some(c);
                        false
                    }
                    None => true,
                },
                Key::ArrowDown if modifiers.is_none() && a == b && a >= last_line_start && walk.walking() && recalled.is_none() => match walk.down(history) {
                    Some(c) => {
                        recalled = Some(c);
                        false
                    }
                    None => true,
                },
                _ => true,
            }
        });
    });
    if let Some(c) = recalled {
        *field = c;
        let end = field.chars().count();
        let mut state = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
        state.cursor.set_char_range(Some(egui::text::CCursorRange::one(egui::text::CCursor::new(end))));
        state.store(ui.ctx(), id);
        ui.data_mut(|d| d.insert_temp(hid.with("shown"), field.clone()));
    }
    if leave.is_some() {
        walk.reset();
        ui.ctx().request_repaint();
    }
    ui.data_mut(|d| d.insert_temp(hid, walk));
    leave
}

/// The prompt row of a `!`-mode composer (P346): `>_`, where it runs, and × to leave the mode.
/// True when × was clicked.
fn shell_prompt_row(ui: &mut egui::Ui, p: &Palette, prompt: &str, cwd: &str) -> bool {
    use crate::{ux, ux_side};
    use hird_core::design::{icon, row, space, text};
    let width = ui.available_width();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S;
        ux::status_glyph(ui, icon::TERMINAL, p.shell, row::ONE);
        let room = (width - row::SLOT - row::ICON_HIT - 2.0 * space::S).max(0.0);
        let (line, hover) = ui.allocate_exact_size(egui::vec2(room, row::ONE), egui::Sense::hover());
        let g = ux_side::elided(ui, prompt, &ux::font(text::CAPTION), p.text2, room);
        let ink = ux_side::put(ui.painter(), g, line.left(), line.top(), row::ONE, p.text2);
        hover.on_hover_text(cwd);
        ux_side::record_visible(ui, "composer.shell.prompt", crate::anchors::Anchor { visual: line, text: Some(ink), hit: None });
        let close = ux::icon_action(ui, p, icon::CLOSE, hird_core::shell_block::LEAVE, true);
        ux_side::record_visible(ui, "composer.shell.leave", ux::Painted::same(close.rect));
        close.clicked()
    }).inner
}

/// The id of a queue strip button (`what`: "now", "edit", "cancel"), for tests.
pub(crate) fn strip_button_id(what: &str, queue_id: &str) -> egui::Id {
    egui::Id::unique(("queue-strip", what, queue_id))
}

/// A quiet queue-strip button, with the queue item's stable focus id.
fn strip_button(ui: &mut egui::Ui, p: &Palette, label: &str, id: egui::Id, enabled: bool) -> egui::Response {
    let b = crate::ux::ButtonText { variant: hird_core::design::sheet::ButtonVariant::Quiet, label, hint: None };
    let resp = crate::ux::button_with_id(ui, p, &b, enabled, Some(id));
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
    resp
}

fn todo_collapsed_id(key: &ThreadKey) -> egui::Id {
    egui::Id::unique(("todo-list-collapsed", key))
}

/// Columns the thread's **Todo list** needs beside an editor `height` tall (above the composer
/// when `None`), 0 while folded; `None` without an open plan.
pub(crate) fn todo_columns(ui: &egui::Ui, app: &HirdApp, key: &ThreadKey, height: Option<f32>) -> Option<usize> {
    let list = hird_core::todo_list::latest(app.client.state.transcripts.get(key)?)?;
    let collapsed = ui.ctx().data(|d| d.get_temp::<bool>(todo_collapsed_id(key))).unwrap_or(false);
    Some(if collapsed { 0 } else { hird_core::todo_list::grid_in(list.steps.len(), height).1 })
}

/// The **Todo list**: the thread's newest plan while a step is open, on the editor's own fill and
/// without a border. Beside the editor (`height` given) it is as tall as the editor, its steps
/// down as many rows as that holds, `shown` columns in view and the rest scrolling sideways;
/// folded there, it is a strip with its heading turned clockwise. Above the composer (`None`)
/// it is a card in columns of four, folded to its heading. The heading (or the strip) folds and
/// unfolds it; the state lives in this window's memory only.
pub(crate) fn todo_list(ui: &mut egui::Ui, app: &HirdApp, key: &ThreadKey, shown: usize, height: Option<f32>) {
    use crate::{icons, ux, ux_side};
    use hird_core::attention::Mark;
    use hird_core::design::{radius, space, text};
    use hird_core::todo_list::{self as todo, COLUMN_GAP, HEADING_GAP, HEADING_HEIGHT, PAD, STEP_HEIGHT, STEP_WIDTH, STRIP_WIDTH};

    let Some(t) = app.client.state.transcripts.get(key) else { return };
    let Some(list) = todo::latest(t) else { return };
    let p = app.p;
    let state_id = todo_collapsed_id(key);
    let collapsed = ui.ctx().data(|d| d.get_temp::<bool>(state_id)).unwrap_or(false);
    let label = list.heading();
    let toggle_id = egui::Id::unique(("todo-list-toggle", key));
    let bold = ux::font(hird_core::design::Type { bold: true, ..text::UI });
    let count = format!("{} of {} done", list.done, list.steps.len());
    let share = list.done as f32 / list.steps.len().max(1) as f32;
    let hover_fill = |r: &egui::Response| if r.is_pointer_button_down_on() { p.pressed } else { p.selected };

    if let (true, Some(h)) = (collapsed, height) {
        // Folded beside the editor: a strip as tall as it, the heading read top to bottom.
        let (rect, _) = ui.allocate_exact_size(egui::vec2(STRIP_WIDTH, h), egui::Sense::hover());
        let toggle = ui.interact(rect, toggle_id, egui::Sense::click()).on_hover_text("Show the steps");
        toggle.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, false, &label));
        let painter = ui.painter();
        painter.rect_filled(rect, radius::CARD, if toggle.hovered() { hover_fill(&toggle) } else { p.faint });
        let along = (rect.height() - 2.0 * PAD).max(1.0);
        let title = ux_side::elided(ui, "Todo list", &bold, p.text, along);
        let title_len = title.size().x;
        let rest = (along - title_len - space::S).max(1.0);
        let count = ux_side::elided(ui, &list.short_count(), &ux::font(text::CAPTION), p.text2, rest);
        // Turned a quarter clockwise about its top-left corner, the text runs down and its
        // height lies to the left of that corner.
        // Centred along the strip, as a whole.
        let turn = std::f32::consts::FRAC_PI_2;
        let x = rect.center().x + title.size().y / 2.0;
        let count_x = rect.center().x + count.size().y / 2.0;
        let top = (rect.center().y - (title_len + space::S + count.size().x) / 2.0).max(rect.top() + PAD);
        painter.add(egui::epaint::TextShape::new(egui::pos2(x, top), title, p.text).with_angle(turn));
        painter.add(egui::epaint::TextShape::new(egui::pos2(count_x, top + title_len + space::S), count, p.text2).with_angle(turn));
        ux_side::record_visible(ui, "composer.todo.toggle", ux::Painted::same(rect));
        if toggle.clicked() {
            ui.ctx().data_mut(|d| d.insert_temp(state_id, false));
        }
        return;
    }

    let (rows, cols) = todo::grid_in(list.steps.len(), height);
    let shown = if collapsed { 1 } else { shown.clamp(1, cols) };
    let inner_w = todo::columns_width(shown);
    #[allow(clippy::cast_possible_truncation, reason = "a token")]
    let pad = PAD as i8;
    egui::Frame::NONE
        .fill(p.faint)
        .corner_radius(radius::CARD)
        .inner_margin(egui::Margin::same(pad))
        .show(ui, |ui| {
            ui.set_width(inner_w);
            if let Some(h) = height {
                ui.set_min_height(h - 2.0 * PAD);
            }
            ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
            // The heading: the title, the count, and a progress rule under them; it folds the list.
            let (rect, _) = ui.allocate_exact_size(egui::vec2(inner_w, HEADING_HEIGHT), egui::Sense::hover());
            let toggle = ui.interact(rect, toggle_id, egui::Sense::click())
                .on_hover_text(if collapsed { "Show the steps" } else { "Hide the steps" });
            toggle.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, !collapsed, &label));
            if toggle.hovered() {
                ui.painter().rect_filled(rect, radius::CONTROL, hover_fill(&toggle));
            }
            let painter = ui.painter();
            let x0 = rect.left() + space::XS;
            let title = ux_side::elided(ui, "Todo list", &bold, p.text, inner_w);
            let ink = ux_side::put(painter, title, x0, rect.top(), HEADING_HEIGHT, p.text);
            let room = (rect.right() - ink.right() - space::S).max(1.0);
            let count = ux_side::elided(ui, &count, &ux::font(text::CAPTION), p.text2, room);
            ux_side::put(painter, count, ink.right() + space::S, rect.top(), HEADING_HEIGHT, p.text2);
            let track = egui::Rect::from_min_size(egui::pos2(rect.left(), rect.bottom() - 2.0), egui::vec2(inner_w, 2.0));
            painter.rect_filled(track, 1.0, p.border);
            painter.rect_filled(track.with_max_x(track.left() + inner_w * share), 1.0, p.running);
            ux_side::record_visible(ui, "composer.todo.toggle", ux::Painted::same(rect));
            if toggle.clicked() {
                ui.ctx().data_mut(|d| d.insert_temp(state_id, !collapsed));
            }
            if collapsed {
                return;
            }
            ui.add_space(HEADING_GAP);
            let columns = |ui: &mut egui::Ui| {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(COLUMN_GAP, 0.0);
                    for (c, chunk) in list.steps.chunks(rows).enumerate() {
                        ui.push_id(c, |ui| ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
                            ui.set_width(STEP_WIDTH);
                            for step in chunk {
                                let (rect, resp) = ui.allocate_exact_size(egui::vec2(STEP_WIDTH, STEP_HEIGHT), egui::Sense::hover());
                                let state = todo::mark(step);
                                let (mark, color) = match state {
                                    "done" => (Mark::Done, p.text2),
                                    "active" => (Mark::Running, p.text),
                                    _ => (Mark::Idle, p.text),
                                };
                                let painter = ui.painter();
                                if mark == Mark::Running {
                                    painter.rect_filled(rect, radius::CONTROL, p.hover);
                                }
                                let at = egui::pos2(rect.left() + 10.0, rect.center().y);
                                if mark == Mark::Idle {
                                    painter.circle_stroke(at, 4.5, egui::Stroke::new(1.2, p.text2));
                                } else {
                                    icons::mark(painter, at, 10.5, mark, &p);
                                }
                                let x = rect.left() + 22.0;
                                let g = ux_side::elided(ui, &step.text, &ux::font(text::UI), color, (rect.right() - x - 4.0).max(1.0));
                                let ink = ux_side::put(painter, g, x, rect.top(), STEP_HEIGHT, color);
                                if mark == Mark::Done {
                                    painter.hline(ink.x_range(), ink.center().y, egui::Stroke::new(1.0, color));
                                }
                                resp.on_hover_text(&step.text)
                                    .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, format!("{state}: {}", step.text)));
                            }
                        }));
                    }
                });
            };
            if cols > shown {
                // More columns than fit: they scroll sideways under the house scrollbar, which
                // stays in view so the hidden columns are evident. A drag on the bar moves the
                // columns from the next frame on.
                let jump = egui::Id::unique(("todo-list-jump", key));
                let mut area = egui::ScrollArea::horizontal().id_salt(("todo-list", key)).max_width(inner_w)
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden);
                if let Some(x) = ui.ctx().data_mut(|d| d.remove_temp::<f32>(jump)) {
                    area = area.horizontal_scroll_offset(x);
                }
                let out = area.show(ui, columns);
                let (gutter, bar) = ui.allocate_exact_size(egui::vec2(inner_w, todo::SCROLL_GUTTER), egui::Sense::click_and_drag());
                let (view, content) = (out.inner_rect.width(), out.content_size.x);
                let room = (content - view).max(0.0);
                let len = (gutter.width() * view / content.max(1.0)).max(hird_core::design::scroll::THUMB_MIN).min(gutter.width());
                if let Some(pos) = bar.interact_pointer_pos().filter(|_| bar.dragged() || bar.clicked()) {
                    let at = ((pos.x - gutter.left() - len / 2.0) / (gutter.width() - len).max(1.0)).clamp(0.0, 1.0);
                    ui.ctx().data_mut(|d| d.insert_temp(jump, at * room));
                    ui.ctx().request_repaint();
                }
                let at = if room > 0.0 { out.state.offset().x / room } else { 0.0 };
                // The house bar centres its thumb in a full gutter: give it one, ending at ours.
                let area = gutter.with_min_y(gutter.bottom() - hird_core::design::scroll::GUTTER);
                ux::paint_scrollbar(ui.painter(), &p, area, ux::Axis::Horizontal, view, content, at, ux::interaction(&bar));
            } else {
                columns(ui);
            }
        });
}

pub(crate) fn running_commands(ui: &mut egui::Ui, app: &mut HirdApp, key: &ThreadKey, actions: &mut Vec<Action>) {
    use crate::{ux, ux_side};
    use hird_core::design::{sheet::ButtonVariant::Quiet, space, text};
    use hird_core::running_commands::{CLOSE_LOGS, LIST_HEIGHT, LOG_HEIGHT, LOGS, STOP, STOPPING};

    app.tick_running_commands(ui.ctx(), key);
    let children = crate::sidebar_cache::children_index(app);
    let rows = hird_core::running_commands::rows_with_children(&app.client.state, key, &children);
    let log = app.client.command_log.as_ref().filter(|log| &log.view == key);
    if rows.is_empty() && log.is_none() {
        return;
    }
    let p = app.p;
    let expanded = app.ui.commands_expanded;
    let label = hird_core::running_commands::heading(rows.len(), expanded);
    let b = ux::ButtonText { variant: Quiet, label: &label, hint: None };
    let id = egui::Id::unique(("running-commands-toggle", key));
    let toggle = ux::button_with_id(ui, &p, &b, true, Some(id));
    toggle.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, expanded, &label));
    ux_side::record_visible(ui, "composer.commands.toggle", ux::Painted::same(toggle.rect));
    if toggle.clicked() {
        actions.push(Action::ToggleCommands);
    }
    if !expanded {
        return;
    }
    egui::ScrollArea::vertical().id_salt(("running-commands", key)).max_height(LIST_HEIGHT).show(ui, |ui| {
        for row in &rows {
            ui.push_id(&row.command.id, |ui| {
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let anchor = format!("composer.commands.{}", row.command.id);
                        if row.can_stop {
                            let waiting = app.client.stopping_command(&row.key());
                            let b = ux::ButtonText { variant: Quiet, label: if waiting { STOPPING } else { STOP }, hint: None };
                            let stop = ux::button(ui, &p, &b, !waiting);
                            ux_side::record_visible(ui, format!("{anchor}.stop"), crate::anchors::Anchor { visual: stop.rect, hit: (!waiting).then_some(stop.rect), text: None });
                            if stop.clicked() {
                                actions.push(Action::CommandStop(key.clone(), row.command.id.clone()));
                            }
                        }
                        let b = ux::ButtonText { variant: Quiet, label: LOGS, hint: None };
                        let logs = ux::button(ui, &p, &b, true);
                        ux_side::record_visible(ui, format!("{anchor}.logs"), ux::Painted::same(logs.rect));
                        if logs.clicked() {
                            actions.push(Action::CommandLogs(key.clone(), row.command.id.clone()));
                        }
                        ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                            let command = row.command.command.lines().next().unwrap_or("");
                            ui.add(egui::Label::new(egui::RichText::new(command).font(ux::font(text::MONO)).color(p.text2)).truncate()).on_hover_text(&row.command.command);
                            ui.add(egui::Label::new(widgets::secondary(row.detail(app.now()), &p)).truncate());
                        });
                    });
                });
            });
        }
    });
    if let Some(log) = log {
        ui.add_space(space::S);
        ui.horizontal(|ui| {
            let b = ux::ButtonText { variant: Quiet, label: CLOSE_LOGS, hint: None };
            let close = ux::button(ui, &p, &b, true);
            ux_side::record_visible(ui, "composer.commands.logs.close", ux::Painted::same(close.rect));
            if close.clicked() {
                actions.push(Action::CommandLogs(key.clone(), log.command.id.clone()));
            }
            ui.add(egui::Label::new(widgets::secondary(log.title.lines().next().unwrap_or(""), &p)).truncate());
        });
        let listed = rows.iter().any(|row| row.key() == log.command);
        if let Some(status) = log.status(listed) {
            ui.label(widgets::secondary(status, &p));
        }
        if let Some(mut output) = log.result.as_ref().and_then(|r| r.output.as_deref()).filter(|o| !o.is_empty()) {
            egui::ScrollArea::vertical().id_salt(("command-logs", &log.command.id)).max_height(LOG_HEIGHT).stick_to_bottom(true).show(ui, |ui| {
                ui.add(egui::TextEdit::multiline(&mut output).font(ux::font(text::MONO)).text_color(p.text2).desired_width(f32::INFINITY));
            });
        }
    }
    ui.add_space(space::XS);
}

/// The queued messages above the composer (D166), in delivery order: a one-line preview,
/// **Send now**, **Edit** and ✕ each. Gone when nothing waits.
fn queue_strip(ui: &mut egui::Ui, app: &HirdApp, key: &ThreadKey, send_now: Option<&'static str>, actions: &mut Vec<Action>) {
    use hird_core::design::{icon, row, space};

    let rows = hird_core::queue::strip(&app.client.state, key);
    if rows.is_empty() {
        return;
    }
    let p = app.p;
    let may = app.client.state.may_act(key);
    let when = if hird_core::queue::running(&app.client.state, key) { "sent when the turn ends" } else { "sent in order" };
    egui::Frame::NONE.inner_margin(Margin { left: space::M as i8, right: space::S as i8, top: 0, bottom: space::XS as i8 }).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(widgets::secondary(format!("Queued · {} · {when}", rows.len()), &p));
        for r in &rows {
            ui.horizontal(|ui| {
                ui.set_height(row::ONE);
                ui.spacing_mut().item_spacing.x = space::XS;
                if r.busy {
                    ui.multiply_opacity(0.5);
                }
                let free = !r.busy && may;
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let (_, rect) = ui.allocate_space(egui::Vec2::splat(row::ICON_HIT));
                    let cancel = crate::ux::interact(ui, rect, strip_button_id("cancel", &r.queue_id), if free { egui::Sense::click() } else { egui::Sense::hover() });
                    let st = hird_core::design::Interaction { disabled: !free, ..crate::ux::interaction(&cancel) };
                    let painted = crate::ux_side::icon_action(ui.painter(), &p, rect, st, icon::CLOSE);
                    crate::ux_side::record_visible(ui, format!("composer.queue.{}.cancel", r.queue_id), crate::anchors::Anchor { visual: painted.visual, hit: free.then_some(painted.hit), text: None });
                    cancel.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, free, "Cancel queued message"));
                    if cancel.on_hover_text("Cancel: it will not be sent").clicked() && free {
                        actions.push(Action::QueueCancel(key.clone(), r.queue_id.clone()));
                    }
                    if r.editing {
                        ui.label(widgets::secondary("editing below", &p));
                    } else {
                        let edit = strip_button(ui, &p, "Edit", strip_button_id("edit", &r.queue_id), free);
                        crate::ux_side::record_visible(ui, format!("composer.queue.{}.edit", r.queue_id), crate::anchors::Anchor { visual: edit.rect, hit: free.then_some(edit.rect), text: None });
                        if edit.clicked() && free {
                            actions.push(Action::QueueEdit(key.clone(), r.queue_id.clone()));
                        }
                    }
                    if let Some(what) = send_now {
                        let now = strip_button(ui, &p, hird_core::queue::SEND_NOW, strip_button_id("now", &r.queue_id), free).on_hover_text(what);
                        crate::ux_side::record_visible(ui, format!("composer.queue.{}.now", r.queue_id), crate::anchors::Anchor { visual: now.rect, hit: free.then_some(now.rect), text: None });
                        if now.clicked() && free {
                            actions.push(Action::QueuePromote(key.clone(), r.queue_id.clone()));
                        }
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        // The text gives way to the attachment count beside it.
                        let extra_w = r.extra.as_ref().map_or(0.0, |x| ui.fonts_mut(|f| f.layout_no_wrap(x.clone(), theme::ui(size::SMALL), p.text2).size().x) + 8.0);
                        ui.scope(|ui| {
                            ui.set_max_width((ui.available_width() - extra_w).max(40.0));
                            if let Some(c) = &r.shell {
                                crate::ux::status_glyph(ui, icon::TERMINAL, p.shell, row::ONE);
                                ui.add(egui::Label::new(egui::RichText::new(c).font(theme::mono(size::MONO)).color(p.text)).truncate());
                            } else {
                                ui.add(egui::Label::new(egui::RichText::new(&r.preview).font(theme::ui(size::UI)).color(p.text)).truncate());
                            }
                        });
                        if let Some(x) = &r.extra {
                            ui.label(widgets::secondary(x, &p));
                        }
                    });
                });
            });
        }
    });
}

#[derive(Clone)]
enum Target {
    Thread(ThreadKey),
    Draft(u64),
}

/// A selector of the control row (S1): its name secondary, its value primary, a plate on
/// hover, focus and while its menu is open. A glyph marks a mode that bypasses approvals.
#[allow(clippy::too_many_arguments, reason = "a selector's two tones, its states and its anchor")]
fn selector(ui: &mut egui::Ui, p: &Palette, name: &str, value: &str, open: bool, warn: bool, enabled: bool, anchor: &str) -> egui::Response {
    use hird_core::design::{row, sheet::SelectorStyle, space};
    let mut size = crate::ux::selector_size(ui, name, value);
    if warn { size.x += row::ICON + space::XS; }
    let sense = if enabled { egui::Sense::click() } else { egui::Sense::hover() };
    size.x = size.x.min(ui.max_rect().width());
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    let resp = crate::ux::scroll_control(ui, resp);
    let mut st = crate::ux::interaction(&resp);
    st.open = open;
    st.disabled = !enabled;
    let painted = crate::ux::paint_selector_with_warning(ui, p, rect, SelectorStyle::S1, st, name, value, warn);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, enabled, format!("{name} {value}")));
    crate::ux_side::record_visible(ui, format!("composer.controls.{anchor}"), crate::anchors::Anchor { visual: rect, hit: enabled.then_some(rect), text: painted.text });
    resp
}

/// A menu's rows: flat, a check in the leading slot on the current one, a caption at the end
/// (`default`). The keyboard cursor (`scope`, the shared menu keyboard: it opens on the
/// current row, Up/Down wrap, Home/End, Enter/Space choose, Esc returns to the selector) shows
/// as the hover fill. Returns the row picked.
fn menu_rows(ui: &mut egui::Ui, p: &Palette, rows: &[(String, bool, Option<String>, bool, String)], scope: &mut crate::ux_side::MenuScope) -> Option<usize> {
    menu_rows_with_projects(ui,p,rows,scope,None)
}

fn menu_rows_with_projects(ui: &mut egui::Ui, p: &Palette, rows: &[(String, bool, Option<String>, bool, String)], scope: &mut crate::ux_side::MenuScope, app: Option<&HirdApp>) -> Option<usize> {
    let p = &p.on_raised();
    let placed: Vec<(egui::Rect, egui::Response)> = rows
        .iter()
        .map(|(_, _, _, enabled, _)| ui.allocate_exact_size(egui::vec2(ui.available_width(), hird_core::design::row::ONE), if *enabled { egui::Sense::click() } else { egui::Sense::hover() }))
        .collect();
    let mut picked = None;
    for (i, ((label, checked, trailing, enabled, anchor), (rect, resp))) in rows.iter().zip(&placed).enumerate() {
        let (on, chosen) = scope.row(*enabled, *checked, resp.hovered());
        let mut st = crate::ux::interaction(resp);
        st.hovered = on;
        st.focused = on && scope.by_keys();
        st.disabled = !enabled;
        let item = hird_core::design::sheet::MenuItem { label: label.clone(), checked: *checked, trailing: trailing.clone() };
        let project = app.and_then(|app| app.client.state.project(anchor.strip_prefix("project:")?).map(|project|(app,project)));
        let painted = if let Some((app, project)) = project {
            let art=crate::project_icons::menu_icon(ui.ctx(),app,project);
            crate::ux::project_menu_item(ui,p,*rect,st,&item,&art)
        } else { crate::ux::menu_item(ui, p, *rect, st, &item) };
        crate::anchors::record(ui.ctx(), format!("menu.item.{anchor}"), crate::anchors::Anchor { visual: *rect, hit: Some(*rect), text: painted.text });
        if (resp.clicked() || chosen) && *enabled {
            picked = Some(i);
        }
    }
    picked
}

/// The model picker's entries (two levels): one row per harness (provider instance), checked
/// when it holds the selected model, opening its models beside it; an unavailable harness is
/// disabled with why; the current harness's submenu is open when the menu opens. A model row: the check, its name, `default` and the image-input glyph
/// after it in caption secondary, the effort range trailing (it leaves first when tight). The
/// footer caption says where the list was read from. Returns the entries and, per entry, the
/// group it opens.
fn model_menu_entries(m: &hird_core::controls::ModelControl, footer: Option<&str>) -> (Vec<crate::ux_side::Entry>, Vec<Option<usize>>) {
    use crate::ux_side::{Entry, MenuRow};
    let mut entries = vec![Entry::Scope("composer.model".into())];
    let mut groups = vec![None];
    for (gi, g) in m.groups.iter().enumerate() {
        let mut submenu = vec![Entry::Scope(format!("composer.model.{}", g.instance))];
        submenu.extend(g.models.iter().map(|pm| {
            let mut tip = pm.name.clone();
            if pm.is_default {
                tip.push_str(" · default");
            }
            if let Some(e) = &pm.effort_range {
                tip.push_str(&format!(" · {e}"));
            }
            Entry::Item(MenuRow {
                note: pm.is_default.then(|| "default".to_owned()),
                glyph: pm.image.is_supported().then_some(hird_core::design::icon::IMAGE),
                trailing: pm.effort_range.clone(),
                disabled: !pm.enabled,
                reason: Some(tip),
                ..MenuRow::new(pm.name.clone()).checked(pm.selected).id(format!("model:[{},{}]", g.instance, pm.id))
            })
        }));
        let selected = g.models.iter().find(|pm| pm.selected);
        let reason = g.reason.clone().or_else(|| g.models.is_empty().then(|| "No models".to_owned()));
        entries.push(Entry::Item(MenuRow {
            disabled: reason.is_some(),
            // An unavailable harness says why under its name.
            detail: reason.clone(),
            reason,
            submenu: if g.reason.is_some() { Vec::new() } else { submenu },
            open_submenu: selected.is_some(),
            ..MenuRow::new(g.name.clone()).checked(selected.is_some()).id(format!("composer.model.{}", g.instance))
        }));
        groups.push(Some(gi));
    }
    if let Some(f) = footer {
        entries.push(Entry::Gap);
        entries.push(Entry::Header(f.to_owned()));
        groups.extend([None, None]);
    }
    (entries, groups)
}

#[allow(clippy::too_many_arguments, reason = "a selector, its menu and what picking does")]
fn choice_menu<T: Clone + PartialEq>(
    ui: &mut egui::Ui,
    app: &mut HirdApp,
    menu: &Menu,
    choice: &Choice<T>,
    anchor: &str,
    id_of: impl Fn(&T) -> String,
    on_pick: impl Fn(T) -> Action,
    actions: &mut Vec<Action>,
) {
    let p = app.p;
    let open_now = app.ui.menu.as_ref() == Some(menu);
    let (name, value) = choice.parts();
    let r = selector(ui, &p, name, value, open_now, choice.warn, true, anchor);
    if r.clicked() {
        app.ui.toggle_menu(menu.clone());
    }
    let mut open = app.ui.menu.as_ref() == Some(menu);
    if let Some(shown) = crate::ux_side::placed(crate::widgets::menu_popup(egui::Popup::from_response(&r), &p).frame(crate::ux_side::surface_frame(&p, hird_core::design::menu::PAD)), r.rect)
        .kind(egui::PopupKind::Menu)
        .open_bool(&mut open)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClick)
        .show_surface("composer", |ui| {
            let mut scope = crate::ux_side::MenuScope::begin(ui, r.id.with("menu-keys"), r.id);
            ui.set_width(MENU_INNER);
            let rows: Vec<_> = choice
                .options
                .iter()
                .map(|(id, label, is_default)| (label.clone(), choice.current.as_ref() == Some(id), is_default.then(|| "default".to_owned()), true, format!("{anchor}:{}", id_of(id))))
                .collect();
            if let Some(i) = menu_rows(ui, &p, &rows, &mut scope) {
                actions.push(on_pick(choice.options[i].0.clone()));
            }
            scope.finish(ui);
        }) {
        crate::anchors::record(ui.ctx(), format!("menu.surface.{}", format!("composer.{anchor}")), crate::anchors::Anchor { visual: shown.response.rect, hit: None, text: None });
    }
    if !open && app.ui.menu.as_ref() == Some(menu) {
        app.ui.menu = None;
    }
}

/// The speed control (D125, the round-2 ruling): a 32 × 32 icon action with the bolt — off,
/// its outline in secondary; fast, filled in the fast colour; ultrafast, filled in the
/// ultrafast colour. A toggle when only fast is offered; with ultrafast too, the same button
/// opens the flat menu Standard / Fast / Ultrafast.
fn speed_action(ui: &mut egui::Ui, p: &Palette, speed: hird_core::controls::FastToggle) -> egui::Response {
    use hird_core::design::{radius, row};
    let (rect, resp) = ui.allocate_exact_size(egui::Vec2::splat(row::ICON_HIT), egui::Sense::click());
    let label = format!("Speed · {}", speed.current().label());
    let on = speed.on || speed.ultrafast_on;
    resp.widget_info(|| egui::WidgetInfo::selected(if speed.offers_ultrafast { egui::Role::Button } else { egui::Role::CheckBox }, true, on, &label));
    let st = crate::ux::interaction(&resp);
    let fill = if st.pressed { Some(p.pressed) } else if st.hovered { Some(p.hover) } else { None };
    if let Some(f) = fill {
        ui.painter().rect_filled(rect, radius::CONTROL, f);
    }
    let col = if speed.ultrafast_on { p.ultrafast } else if on { p.fast } else if st.hovered { p.text } else { p.text2 };
    icons::bolt(ui.painter(), rect.center(), row::ICON, on, col);
    if st.focused {
        crate::ux::focus_ring(ui.painter(), rect, p.focus);
    }
    crate::ux_side::record_visible(ui, "composer.controls.speed", crate::anchors::Anchor { visual: rect, hit: Some(rect), text: None });
    resp.on_hover_text(label)
}

/// The same document icon as Android, painted in the bundled icon font rather than
/// relying on a Unicode symbol in the user's text font.
fn plan_action(ui: &mut egui::Ui, p: &Palette, active: bool, awaiting: bool, can_toggle: bool, next_turn: bool) -> egui::Response {
    use hird_core::design::{icon, radius, row};
    let enabled = can_toggle;
    let (rect, resp) = ui.allocate_exact_size(
        egui::Vec2::splat(row::ICON_HIT),
        if enabled { egui::Sense::click() } else { egui::Sense::hover() },
    );
    let label = if active { "Turn Plan Mode off" } else { "Turn Plan Mode on" };
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::CheckBox, enabled, active, label)
    });
    let st = crate::ux::interaction(&resp);
    let fill = match (st.pressed, st.hovered, active) {
        (true, _, _) => Some(p.pressed),
        (_, true, true) => Some(p.selected_hover),
        (_, true, false) if enabled => Some(p.hover),
        (_, _, true) => Some(p.selected),
        _ => None,
    };
    if let Some(fill) = fill {
        ui.painter().rect_filled(rect, radius::CONTROL, fill);
    }
    let ink = if !enabled { p.unavailable } else if active { p.primary }
        else if st.hovered { p.text } else { p.text2 };
    let glyph = crate::ux::glyph(ui.painter(), rect.center(), row::ICON, icon::FILE, ink);
    if awaiting {
        ui.painter().circle_filled(rect.center() + egui::vec2(9.0, -7.0), 2.0, p.needs);
    }
    if enabled && st.focused {
        crate::ux::focus_ring(ui.painter(), rect, p.focus);
    }
    crate::ux_side::record_visible(ui, "composer.controls.plan", crate::anchors::Anchor {
        visual: rect, hit: enabled.then_some(rect), text: Some(glyph),
    });
    resp.on_hover_text(if !enabled {
        "Plan Mode cannot be changed while this thread is read-only or disconnected.".into()
    } else if next_turn { format!("{label} · applies to the next message") } else { label.to_owned() })
}

/// The control row (spec-shell §5): under the composer, its first label on the composer's
/// text edge; model · effort · plan · speed · mode · agents (S1 selectors, 8 apart; plan
/// and speed are icon actions) · 16 · the context meter · 16 · Fork · the terminal. It wraps
/// to a second row when it does not fit.
fn control_row(ui: &mut egui::Ui, app: &mut HirdApp, row: &ControlRow, target: &Target, actions: &mut Vec<Action>) {
    use hird_core::design::{space, text as tx};
    let p = app.p;
    // Where the picker's list came from: the target now, or the cache.
    let footer = {
        let st = &app.client.state;
        let tid = match target {
            Target::Thread(k) => Some(k.target.clone()),
            Target::Draft(id) => st.new_threads.iter().find(|d| d.id == *id).and_then(|d| d.target.clone()),
        };
        tid.and_then(|t| st.target(&t)).map(|t| {
            let when = if t.providers_fresh { "updated just now" } else { "from the cache" };
            format!("Read from {} · {when}", t.entry.name)
        })
    };
    let right = ui.max_rect().right();
    let wrapped = ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(space::S, space::XS);
        // The first label on the composer's text edge: the selector's own padding outdents.
        ui.add_space((space::M - space::S).max(0.0));
        if let Some(m) = &row.model {
            let enabled = m.changeable || !m.groups.is_empty();
            let r = selector(ui, &p, &m.instance_label, &m.model_label, app.ui.menu == Some(Menu::Model), false, enabled, "model");
            if r.clicked() {
                app.ui.toggle_menu(Menu::Model);
            }
            let mut open = app.ui.menu == Some(Menu::Model);
            // Two levels: the harness (provider instance) first, its models in a submenu.
            let (entries, groups) = model_menu_entries(m, footer.as_deref());
            crate::ux_side::placed(crate::ux_side::popup(egui::Popup::from_response(&r)), r.rect)
                .kind(egui::PopupKind::Menu)
                .open_bool(&mut open)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClick)
                .show_surface("composer", |ui| {
                    let path = crate::ux_side::menu_body_path(ui, &p, r.id.with("model-menu"), &entries, MENU_INNER / 2.0, r.id);
                    if let Some(&[row, child]) = path.as_deref()
                        && let Some(g) = groups.get(row).copied().flatten().and_then(|g| m.groups.get(g))
                        && let Some(model) = child.checked_sub(1).and_then(|i| g.models.get(i))
                    {
                        actions.push(match target {
                            Target::Thread(k) => Action::SetModel(k.clone(), model.id.clone()),
                            Target::Draft(id) => Action::DraftModel(*id, g.instance.clone(), model.id.clone()),
                        });
                    }
                });
            if !open && app.ui.menu == Some(Menu::Model) {
                app.ui.menu = None;
            }
        }
        if let Some(e) = &row.effort {
            let t = target.clone();
            choice_menu(ui, app, &Menu::Effort, e, "effort", |id| id.to_string(), move |id| match &t {
                Target::Thread(k) => Action::SetEffort(k.clone(), id),
                Target::Draft(d) => Action::DraftEffort(*d, id),
            }, actions);
        }
        if let Target::Thread(key) = target && app.client.plan_supported(key) {
            let plan = crate::planning::composer(app, key);
            let awaiting = plan["awaiting"] == true;
            if plan_action(ui, &p, plan["enabled"] == true, awaiting, plan["canToggle"] == true, plan["nextTurn"] == true).clicked() {
                crate::planning::command(app, key, "planning.toggle", &serde_json::Value::Null);
            }
        }
        if let Target::Draft(id) = target {
            let plan = crate::planning::draft_composer(app, *id);
            if plan["available"] == true
                && plan_action(ui, &p, plan["enabled"] == true, false, plan["canToggle"] == true, true).clicked()
            {
                app.pin_draft_instance(*id);
                app.client.toggle_draft_plan(*id);
            }
        }
        if let Some(speed) = row.fast {
            let draft = match target {
                Target::Thread(k) => DraftRef::Thread(k.clone()),
                Target::Draft(id) => DraftRef::New(*id),
            };
            let trigger = speed_action(ui, &p, speed);
            if speed.offers_ultrafast {
                if trigger.clicked() {
                    app.ui.toggle_menu(Menu::Speed);
                }
                let mut open = app.ui.menu == Some(Menu::Speed);
                if let Some(shown) = crate::ux_side::placed(crate::widgets::menu_popup(egui::Popup::from_response(&trigger), &p).frame(crate::ux_side::surface_frame(&p, hird_core::design::menu::PAD)), trigger.rect)
                    .kind(egui::PopupKind::Menu).open_bool(&mut open).close_behavior(egui::PopupCloseBehavior::CloseOnClick)
                    .show_surface("composer", |ui| {
                        let mut scope = crate::ux_side::MenuScope::begin(ui, trigger.id.with("menu-keys"), trigger.id);
                        ui.set_width(MENU_INNER);
                        let options: Vec<_> = speed.options().collect();
                        let rows: Vec<_> = options.iter().map(|o| (o.label().to_owned(), speed.current() == *o, None, true, format!("speed:{}", o.id()))).collect();
                        if let Some(i) = menu_rows(ui, &p, &rows, &mut scope) {
                            actions.push(Action::ChooseSpeed(draft.clone(), options[i]));
                        }
                        scope.finish(ui);
                    }) {
                    crate::anchors::record(ui.ctx(), format!("menu.surface.{}", "composer.speed".to_owned()), crate::anchors::Anchor { visual: shown.response.rect, hit: None, text: None });
                }
                if !open && app.ui.menu == Some(Menu::Speed) {
                    app.ui.menu = None;
                }
            } else if trigger.clicked() {
                actions.push(Action::ChooseSpeed(draft, if speed.on { Speed::Standard } else { Speed::Fast }));
            }
        }
        if let Some(m) = &row.mode {
            let t = target.clone();
            choice_menu(ui, app, &Menu::Mode, m, "mode", |id| id.to_string(), move |id| match &t {
                Target::Thread(k) => Action::ChooseMode(ModeTarget::Thread(k.clone()), id),
                Target::Draft(d) => Action::ChooseMode(ModeTarget::Draft(*d), id),
            }, actions);
        }
        if let (Some(a), Target::Thread(k)) = (&row.agents, target) {
            let k = k.clone();
            choice_menu(ui, app, &Menu::Agents, a, "agents", |pol| format!("{pol:?}").to_lowercase(), move |pol| Action::SetAgents(k.clone(), pol), actions);
        }
        if let Some(pct) = row.context_percent {
            ui.add_space(space::L - space::S);
            let (r, resp) = ui.allocate_exact_size(egui::vec2(hird_core::design::control::METER_W + space::S + widgets::text_size(ui, "100%", &theme::ui(tx::CAPTION.size)).x, hird_core::design::control::HEIGHT), egui::Sense::hover());
            let m = crate::ux::paint_meter(ui, &p, r.left(), r.center().y, pct);
            resp.on_hover_text("How full the context window is");
            crate::ux_side::record_visible(ui, "composer.controls.context", crate::anchors::Anchor { visual: m.visual, hit: None, text: m.text });
        }
        if let Some(n) = &row.note {
            ui.label(widgets::secondary(n, &p));
        }
        if row.fork
            && let Target::Thread(k) = target
        {
            ui.add_space(space::L - space::S);
            let r = crate::ux::button(ui, &p, &crate::ux::ButtonText { variant: hird_core::design::sheet::ButtonVariant::Quiet, label: "Fork", hint: None }, true);
            crate::ux_side::record_visible(ui, "composer.controls.fork", crate::anchors::Anchor { visual: r.rect, hit: Some(r.rect), text: None });
            if r.clicked() {
                actions.push(Action::OpenFork(k.clone()));
            }
        }
        terminal_control(ui, app, target);
    });
    // The occupied bounds: from the row's start through its last control (both lines when it
    // wraps), not the space it was given.
    let r = wrapped.response.rect;
    let full = egui::Rect::from_min_max(egui::pos2(ui.max_rect().left(), r.top()), egui::pos2(r.right().min(right), r.bottom()));
    crate::ux_side::record_visible(ui, "composer.controls", crate::anchors::Anchor { visual: full, hit: None, text: None });
}

fn terminal_control(ui: &mut egui::Ui, app: &mut HirdApp, target: &Target) {
    let p = app.p;
    // Terminal: toggles the panel under the composer, as Ctrl+` does (P338). Hidden where
    // the machine has no terminal feature.
    let terminal_key = match target {
        Target::Thread(k) => Some(k.clone()),
        Target::Draft(id) => hird_core::commands::terminal_panel_key(&app.client.state, None, Some(*id)),
    };
    if let Some(k) = terminal_key.as_ref()
        && crate::terminal::unavailable(&app.client, k).is_none()
    {
        let on = app.browsers.terms.panel_open(k);
        let keys = app.ui.bindings.label(hird_core::commands::Cmd::ToggleTerminalPanel);
        let hover = if keys.is_empty() { "Terminal".to_owned() } else { format!("Terminal ({keys})") };
        let r = crate::ux::icon_action(ui, &p, hird_core::design::icon::TERMINAL, &hover, true);
        if on {
            ui.painter().rect_filled(r.rect, hird_core::design::radius::CONTROL, p.selected.gamma_multiply(0.6));
            crate::ux::glyph(ui.painter(), r.rect.center(), hird_core::design::row::ICON, hird_core::design::icon::TERMINAL, p.text);
        }
        crate::ux_side::record_visible(ui, "composer.controls.terminal", crate::anchors::Anchor { visual: r.rect, hit: Some(r.rect), text: None });
        if r.clicked()
            && let Err(e) = app.browsers.toggle_terminal_panel(&app.client, k)
        {
            app.browsers.notice = Some(e);
        }
    }
}

/// A new thread before its first message.
pub(crate) fn draft_view(ui: &mut egui::Ui, app: &mut HirdApp, id: u64, title_right: f32, caption_height: f32, actions: &mut Vec<Action>) {
    use hird_core::design::{radius, shell as dshell, space, text as tx};
    let p = app.p;
    // The instance the draft shows is its own from now on: images, skills, Plan and Send all
    // read it, and a later rate limit cannot move it (`new-thread-rate-limit`).
    app.pin_shown_draft_instance(id);
    let Some(d) = app.client.state.new_threads.iter().find(|d| d.id == id).cloned() else { return };
    let target_name = d.target.as_ref().map(|target| app.client.state.target_name(target));
    let preferred = app.ui.chat_width;
    let alignment = app.ui.chat_alignment;
    // A draft has no agents pill: the chat gutter on both sides.
    ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique("thread-column-margin"), space::CHAT_GUTTER));
    // The header (spec-shell §3): "New thread" on the column's edge. The project and the
    // worktree are chosen in the sentence at the centre (P608).
    #[allow(clippy::cast_possible_truncation, reason = "a token")]
    let below = space::XS as i8;
    egui::Panel::top("draft-header").show_separator_line(false).frame(egui::Frame::NONE.inner_margin(Margin { left: 0, right: 0, top: 0, bottom: below })).show(ui, |ui| {
        let col = crate::thread::column(ui.max_rect(), preferred, alignment);
        let right = title_right.min(col.right());
        let region = egui::Rect::from_min_max(egui::pos2(col.left(), ui.max_rect().top()), egui::pos2(col.right(), ui.max_rect().bottom()));
        ui.scope_builder(egui::UiBuilder::new().max_rect(region), |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let (bar, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), dshell::TITLEBAR), egui::Sense::hover());
            let title = hird_core::schedules::draft_title(&d).unwrap_or_else(|| "New thread".to_owned());
            let g = widgets::elided(ui, &title, &crate::ux::font(tx::TITLE), p.text, (right - bar.left()).max(1.0));
            let tr = egui::Rect::from_min_size(egui::pos2(bar.left(), bar.center().y - g.size().y / 2.0), g.size());
            if right > bar.left() {
                ui.painter().galley(tr.min, g, p.text);
                crate::anchors::record(ui.ctx(), "thread.title", crate::anchors::Anchor { visual: tr, hit: None, text: Some(tr) });
            }
            ui.add_space((caption_height - dshell::TITLEBAR).max(0.0));
        });
    });
    let contents = |ui: &mut egui::Ui| {
        if d.ultrafast && app.composer_speed(&DraftRef::New(id)).is_some_and(|speed| speed.ultrafast_on) {
            composer_status(ui, &p, ULTRAFAST_WARNING, hird_core::design::icon::WARNING, p.needs);
        }
        let providers = d.target.as_ref().and_then(|target| app.client.state.target(target)).map(|t| t.providers.clone()).unwrap_or_default();
        let name = d
            .instance
            .as_ref()
            .and_then(|i| providers.iter().find(|p| &p.instance == i))
            .or_else(|| providers.iter().find(|p| p.status == hird_protocol::ProviderStatus::Ready))
            .map_or("the agent".to_owned(), |p| short_provider(&p.display_name, p.name.as_deref()));
        let mut send = Submit::None;
        let dref = DraftRef::New(id);
        let eid = composer_id(&dref);
        let support = hird_core::attachments::draft_image_support(&app.client.state, &d);
        let chip_views = hird_core::attachments::chips(&d.draft.attachments, &support, d.target.as_ref());
        let plan_blocked = app.client.draft_plan_blocked(id);
        let blocked = plan_blocked.map(str::to_owned).or_else(|| hird_core::attachments::blocked(&chip_views));
        let has = !d.draft.text.trim().is_empty() || !d.draft.attachments.is_empty();
        let comp = hird_core::skills::for_new_thread(&app.client.state, &d);
        // One Send, one thread: read-only and "Starting…" until `thread/start` answers.
        let start = app.client.draft_start(id);
        let starting = start == Some(hird_core::client::DraftStart::Starting);
        let mut voice_click = None;
        for k in crate::voice::settle_elsewhere(app, Some(&dref)) {
            actions.push(Action::DraftEdited(k));
        }
        // The same one surface as a thread's composer (spec-shell §5).
        #[allow(clippy::cast_possible_truncation, reason = "a token")]
        let pad = space::M as i8;
        let inner = egui::Frame::NONE.fill(p.faint).corner_radius(radius::CARD).inner_margin(Margin::same(pad)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 0.0;
            chips(ui, app, &dref, &chip_views, actions);
            let mut text = d.draft.text.clone();
            message_history_keys(ui, app, &dref, eid, &mut text);
            if let Some(c) = &comp {
                skills_ui::keys(ui, &mut app.ui.skills, eid, c, &mut text, &mut app.ui.focus_composer);
            }
            dictated_words(ui, app, &dref, eid, &mut text);
            send = file_text_box(ui, app, &dref, &mut text, eid, &format!("Message {name}…"), !starting);
            voice_line(ui, app, &dref);
            if let Some(c) = &comp {
                skills_ui::show(ui, &mut app.ui.skills, eid, c, &app.client.state, &mut text, &mut app.ui.focus_composer, &p, actions);
            }
            let hint = if starting {
                Some("Starting the thread…".to_owned())
            } else if start == Some(hird_core::client::DraftStart::Unknown) {
                Some(hird_core::client::START_UNKNOWN.to_owned())
            } else if compose::is_compact_command(&text) {
                Some("Start the conversation before compacting context.".to_owned())
            } else {
                blocked.clone().filter(|_| plan_blocked.is_some() || !chip_views.is_empty())
            };
            if !starting && text != d.draft.text {
                let updated = app.client.state.mutate_non_sidebar(|s| {
                    if let Some(dd) = s.new_threads.iter_mut().find(|x| x.id == id) {
                        dd.draft.text = text;
                        true
                    } else {
                        false
                    }
                });
                if updated {
                    actions.push(Action::DraftEdited(dref.clone()));
                }
            }
            ui.add_space(space::S);
            let row = ui.horizontal(|ui| {
                ui.set_min_height(hird_core::design::control::HEIGHT);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = space::XS;
                    let start = ui.min_rect();
                    let _ = start;
                    let schedule_why = d.schedule.as_ref().and_then(|_| hird_core::schedules::blocked(&app.client.state, &d));
                    let why = if d.schedule.is_some() { schedule_why } else if d.target.is_none() { Some("Choose a project to start the thread.") } else { blocked.as_deref() };
                    // A schedule draft saves the schedule (P627); its prompt is the user's text.
                    let primary = if d.schedule.is_some() { hird_core::schedules::SAVE } else { "Send" };
                    if starting {
                        composer_button(ui, &p, false, "Starting…", None, false);
                    } else {
                        let r = composer_button(ui, &p, true, primary, Some("Enter"), has && why.is_none());
                        let r = match why {
                            Some(w) if has => r.on_hover_text(w),
                            _ => r,
                        };
                        if r.clicked() && has && why.is_none() {
                            send = Submit::Send;
                        }
                    }
                    voice_button(ui, app, &dref, &mut voice_click);
                    attach_button(ui, app, &dref, actions);
                    crate::anchors::record(ui.ctx(), "composer.actions", crate::anchors::Anchor { visual: ui.min_rect(), hit: None, text: None });
                    if let Some(h) = &hint {
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ui.add(egui::Label::new(egui::RichText::new(h).font(theme::ui(tx::CAPTION.size)).color(p.text2)).truncate());
                        });
                    }
                });
            });
            let _ = row;
        });
        crate::anchors::record(ui.ctx(), "composer", crate::anchors::Anchor { visual: inner.response.rect, hit: None, text: None });
        voice_clicked(app, &dref, voice_click);
        if crate::voice::state(app, &dref).0.active() && ui.memory(|m| m.has_focus(eid)) && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            crate::voice::cancel(app, &dref);
        }
        if ui.memory(|m| m.has_focus(eid)) {
            ui.painter().rect_stroke(inner.response.rect, radius::CARD, egui::Stroke::new(hird_core::design::line::FOCUS, p.focus), egui::StrokeKind::Inside);
        }
        // A new thread runs nothing yet: Send now is an ordinary send.
        if send != Submit::None && d.target.is_some() && !starting && plan_blocked.is_none() {
            actions.push(Action::StartDraft(id));
        }
        if let Some(target) = &target_name {
            let row = {
                let limited = hird_core::controls::draft_limited(&app.client.state, &d, app.now());
                hird_core::controls::draft_row_in(&providers, target, &d, hird_core::project_defaults::draft_tier(&app.client.state, &d), &limited)
            };
            control_row(ui, app, &row, &Target::Draft(id), actions);
        } else {
            terminal_control(ui, app, &Target::Draft(id));
        }
        Some(inner.response.rect)
    };
    let panel = egui::Panel::bottom("draft-composer")
        .show_separator_line(false)
        .frame(egui::Frame::NONE.inner_margin(Margin { left: 0, right: 0, top: 0, bottom: 10 }));
    if let Some(width) = panel.show(ui, |ui| crate::thread::composer_column(ui, preferred, alignment, contents)).inner {
        app.ui.chat_width = width;
    }
    let mut new_project = None;
    egui::CentralPanel::no_frame().show(ui, |ui| {
        if d.schedule.is_some() {
            // A schedule draft (P627): the *when* in front of the sentence, the run mode,
            // the header's actions and the runs under it.
            let room = ui.max_rect();
            let step = hird_core::design::control::HEIGHT * 2.0 + hird_core::design::space::S;
            let when = egui::Rect::from_min_size(egui::pos2(room.left(), room.center().y - step - hird_core::design::control::HEIGHT), egui::vec2(room.width(), hird_core::design::control::HEIGHT));
            crate::schedules_ui::when_line(ui, app, id, when);
            let below = egui::Rect::from_min_max(egui::pos2(room.left(), room.center().y + step), room.max);
            let now = chrono::Utc::now().timestamp();
            crate::schedules_ui::below(ui, app, id, now, below, actions);
        }
        new_project = draft_sentence(ui, app, &d, actions);
    });
    if let Some(target) = new_project {
        app.ui.menu = None;
        app.create_project_for_draft(id, &target);
    }
}

/// An inline selector in the new-thread sentence (P608): its value in the primary ink on a
/// faint plate, a stronger plate on hover, the focus ring, the selected plate while its menu
/// is open.
fn sentence_selector(ui: &mut egui::Ui, p: &Palette, value: &str, open: bool, enabled: bool, anchor: &str) -> egui::Response {
    use hird_core::design::{control, radius, text as tx};
    let g = ui.fonts_mut(|f| f.layout_no_wrap(value.to_owned(), theme::ui(tx::SECTION.size), if enabled { p.text } else { p.text2 }));
    let size = egui::vec2(g.size().x + control::PAD_X * 2.0, control::HEIGHT);
    let (rect, resp) = ui.allocate_exact_size(size, if enabled { egui::Sense::click() } else { egui::Sense::hover() });
    let mut st = crate::ux::interaction(&resp);
    st.open = open;
    let fill = if st.open || st.pressed { p.selected } else if st.hovered && enabled { p.hover } else { p.faint };
    ui.painter().rect_filled(rect, radius::CONTROL, fill);
    let tr = egui::Rect::from_min_size(egui::pos2(rect.left() + control::PAD_X, rect.center().y - g.size().y / 2.0), g.size());
    ui.painter().galley(tr.min, g, p.text);
    if st.focused {
        crate::ux::focus_ring(ui.painter(), rect, p.focus);
    }
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, enabled, value));
    crate::anchors::record(ui.ctx(), format!("draft.sentence.{anchor}"), crate::anchors::Anchor { visual: rect, hit: Some(rect), text: Some(tr) });
    resp
}

/// The new thread's empty state (P608): "Create a thread for ‹project› on ‹machine› in the
/// worktree ‹worktree›" (cross-machine-projects), centred, on as many lines as it needs when
/// narrow, with the machine and the folder the thread starts in under it. Returns the target
/// of a chosen "New project…".
fn draft_sentence(ui: &mut egui::Ui, app: &mut HirdApp, d: &hird_core::state::NewThreadDraft, actions: &mut Vec<Action>) -> Option<hird_protocol::TargetId> {
    use hird_core::design::{control, space, text as tx};
    use hird_core::worktrees::{JOIN, LEAD, ON};
    let p = app.p;
    if let Some(project) = &d.project {
        app.client.want_worktrees(project);
    }
    let s = hird_core::worktrees::sentence(&app.client.state, d);
    let lead = if d.schedule.is_some() { hird_core::schedules::LEAD } else { LEAD };
    let font = theme::ui(tx::SECTION.size);
    let width = |ui: &egui::Ui, t: &str| ui.fonts_mut(|f| f.layout_no_wrap(t.to_owned(), font.clone(), p.text2).size().x);
    let gap = space::S;
    // The parts: 0 lead + project, 1 "on" + machine, 2 "in the worktree" + worktree.
    let mut parts: Vec<(usize, f32)> = vec![(0, width(ui, lead) + gap + width(ui, &s.project) + control::PAD_X * 2.0 + if d.project.is_some() { 16.0 + gap } else { 0.0 })];
    if let Some(m) = &s.machine {
        parts.push((1, width(ui, ON) + gap + width(ui, m) + control::PAD_X * 2.0));
    }
    if let Some(w) = &s.worktree {
        parts.push((2, width(ui, JOIN) + gap + width(ui, w) + control::PAD_X * 2.0));
    }
    let room = ui.max_rect().shrink2(egui::vec2(space::M, 0.0));
    // Pack the parts into lines, as many on one as fit.
    let mut rows: Vec<(Vec<usize>, f32)> = Vec::new();
    for (part, w) in parts {
        match rows.last_mut() {
            Some((ps, lw)) if *lw + gap + w <= room.width() => {
                ps.push(part);
                *lw += gap + w;
            }
            _ => rows.push((vec![part], w)),
        }
    }
    let line = control::HEIGHT + space::XS;
    let detail_h = if s.detail.is_some() { tx::CAPTION.line + space::S } else { 0.0 };
    #[allow(clippy::cast_precision_loss, reason = "one to three rows")]
    let height = line * rows.len() as f32 + detail_h;
    let mut top = room.center().y - height / 2.0;
    let mut new_project = None;
    let words = |ui: &mut egui::Ui, t: &str| {
        ui.label(egui::RichText::new(t).font(font.clone()).color(p.text2));
    };
    for (ps, w) in &rows {
        let left = room.center().x - w.min(room.width()) / 2.0;
        let rect = egui::Rect::from_min_size(egui::pos2(left.max(room.left()), top), egui::vec2(w.min(room.width()), control::HEIGHT));
        ui.scope_builder(egui::UiBuilder::new().max_rect(rect).layout(egui::Layout::left_to_right(egui::Align::Center)), |ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for part in ps {
                match part {
                    0 => {
                        words(ui, lead);
                        if let Some(project) = d.project.as_deref().and_then(|id| app.client.state.project(id)) {
                            let (r, _) = ui.allocate_exact_size(egui::Vec2::splat(16.0), egui::Sense::hover());
                            crate::project_icons::paint_project(ui, app, r, &project.id, &project.name);
                        }
                        let r = sentence_selector(ui, &p, &s.project, app.ui.menu == Some(Menu::Project), true, "project");
                        if let Some(t) = project_menu(ui, app, &r, d, actions) {
                            new_project = Some(t);
                        }
                    }
                    1 => if let Some(label) = &s.machine {
                        words(ui, ON);
                        let r = sentence_selector(ui, &p, label, app.ui.menu == Some(Menu::DraftMachine), s.machines.len() > 1, "machine");
                        machine_menu(ui, app, &r, d.id, &s, actions);
                    },
                    _ => if let Some(label) = &s.worktree {
                        words(ui, JOIN);
                        let r = sentence_selector(ui, &p, label, app.ui.menu == Some(Menu::DraftWorktree), s.worktrees.len() > 1 || s.can_create || label == hird_core::worktrees::CHOOSE_WORKTREE, "worktree");
                        worktree_menu(ui, app, &r, d.id, &s, actions);
                    },
                }
            }
        });
        top += line;
    }
    if let Some(detail) = &s.detail {
        let rect = egui::Rect::from_min_size(egui::pos2(room.left(), top + space::S - space::XS), egui::vec2(room.width(), tx::CAPTION.line));
        ui.scope_builder(egui::UiBuilder::new().max_rect(rect).layout(egui::Layout::top_down(egui::Align::Center)), |ui| {
            ui.add(egui::Label::new(egui::RichText::new(detail).font(theme::ui(tx::CAPTION.size)).color(p.text2)).truncate());
        });
    }
    crate::anchors::record(ui.ctx(), "draft.sentence", crate::anchors::Anchor { visual: egui::Rect::from_min_size(egui::pos2(room.left(), room.center().y - height / 2.0), egui::vec2(room.width(), height)), hit: None, text: None });
    new_project
}

/// The sentence's machine menu (cross-machine-projects): the machines the project is on, the
/// draft's checked; a disconnected one is listed, disabled, with its reason.
fn machine_menu(ui: &mut egui::Ui, app: &mut HirdApp, r: &egui::Response, id: u64, s: &hird_core::worktrees::Sentence, actions: &mut Vec<Action>) {
    let p = app.p;
    if r.clicked() && s.machines.len() > 1 {
        app.ui.toggle_menu(Menu::DraftMachine);
    }
    let mut open = app.ui.menu == Some(Menu::DraftMachine);
    if let Some(shown) = crate::ux_side::placed(crate::widgets::menu_popup(egui::Popup::from_response(r), &p).frame(crate::ux_side::surface_frame(&p, hird_core::design::menu::PAD)), r.rect)
        .kind(egui::PopupKind::Menu).open_bool(&mut open)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClick).show_surface("composer", |ui| {
            let mut scope = crate::ux_side::MenuScope::begin(ui, r.id.with("menu-keys"), r.id);
            ui.set_width(MENU_INNER);
            let rows: Vec<_> = s.machines.iter().map(|m| (
                m.name.clone(), m.selected, m.disabled.as_ref().map(|_| "offline".to_owned()), m.disabled.is_none(), format!("machine:{}", m.target),
            )).collect();
            if let Some(i) = menu_rows(ui, &p, &rows, &mut scope) && !s.machines[i].selected {
                actions.push(Action::DraftMachine(id, s.machines[i].target.clone()));
            }
            scope.finish(ui);
        }) {
        crate::anchors::record(ui.ctx(), "menu.surface.composer.machine", crate::anchors::Anchor { visual: shown.response.rect, hit: None, text: None });
    }
    if !open && app.ui.menu == Some(Menu::DraftMachine) {
        app.ui.menu = None;
    }
}

/// The sentence's project menu: the projects (one row each, whichever machines they are on —
/// cross-machine-projects), then New project…
fn project_menu(ui: &mut egui::Ui, app: &mut HirdApp, r: &egui::Response, d: &hird_core::state::NewThreadDraft, actions: &mut Vec<Action>) -> Option<hird_protocol::TargetId> {
    let p = app.p;
    if r.clicked() {
        app.ui.toggle_menu(Menu::Project);
    }
    let id = d.id;
    let mut open = app.ui.menu == Some(Menu::Project);
    let mut new_project = None;
    if let Some(shown) = crate::ux_side::placed(crate::widgets::menu_popup(egui::Popup::from_response(r), &p).frame(crate::ux_side::surface_frame(&p, hird_core::design::menu::PAD)), r.rect).kind(egui::PopupKind::Menu).open_bool(&mut open).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show_surface("composer", |ui| {
        let mut scope = crate::ux_side::MenuScope::begin(ui, r.id.with("menu-keys"), r.id);
        ui.set_width(MENU_INNER);
        // Worked out only while the menu is open: it walks every thread once (invariant 7).
        let projects = hird_core::worktrees::projects(&app.client.state, d.project.as_deref(), d.target.as_ref());
        let rows: Vec<_> = projects.iter().map(|x| (x.name.clone(), x.selected, Some(x.machines.clone()), true, format!("project:{}", x.id))).collect();
        if let Some(i) = menu_rows_with_projects(ui, &p, &rows, &mut scope, Some(app)) {
            if !projects[i].selected {
                actions.push(Action::DraftProject(id, projects[i].id.clone()));
            }
            ui.close();
        }
        // New project…: on the draft's target, or one row per target (no submenus).
        let targets: Vec<(hird_protocol::TargetId, String)> = match &d.target {
            Some(t) => vec![(t.clone(), "New project…".to_owned())],
            None => app.client.state.targets.iter().map(|t| (t.entry.id.clone(), format!("New project on {}…", t.entry.name))).collect(),
        };
        let rows: Vec<_> = targets.iter().map(|(t, label)| (label.clone(), false, None, true, format!("new-project:{t}"))).collect();
        if let Some(i) = menu_rows(ui, &p, &rows, &mut scope) {
            new_project = Some(targets[i].0.clone());
            ui.close();
        }
        scope.finish(ui);
    }) {
        crate::anchors::record(ui.ctx(), "menu.surface.composer.project", crate::anchors::Anchor { visual: shown.response.rect, hit: None, text: None });
    }
    if !open && app.ui.menu == Some(Menu::Project) {
        app.ui.menu = None;
    }
    new_project
}

/// The sentence's worktree menu: the project's checkouts, its own first, then New worktree…
/// when its `hirdd` can create one (P609).
fn worktree_menu(ui: &mut egui::Ui, app: &mut HirdApp, r: &egui::Response, id: u64, s: &hird_core::worktrees::Sentence, actions: &mut Vec<Action>) {
    let p = app.p;
    if r.clicked() {
        app.ui.toggle_menu(Menu::DraftWorktree);
    }
    let mut open = app.ui.menu == Some(Menu::DraftWorktree);
    if let Some(shown) = crate::ux_side::placed(crate::widgets::menu_popup(egui::Popup::from_response(r), &p).frame(crate::ux_side::surface_frame(&p, hird_core::design::menu::PAD)), r.rect)
        .kind(egui::PopupKind::Menu).open_bool(&mut open)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClick).show_surface("composer", |ui| {
            let mut scope = crate::ux_side::MenuScope::begin(ui, r.id.with("menu-keys"), r.id);
            ui.set_width(MENU_INNER);
            let mut rows: Vec<_> = s.worktrees.iter().map(|(w, sel)| (w.label.clone(), *sel, None, true, format!("worktree:{}", w.root))).collect();
            if s.can_create {
                rows.push((hird_core::worktrees::NEW_WORKTREE.to_owned(), false, None, true, "worktree:new".to_owned()));
            }
            match menu_rows(ui, &p, &rows, &mut scope) {
                Some(i) if i < s.worktrees.len() => actions.push(Action::DraftWorktree(id, s.worktrees[i].0.root.clone())),
                Some(_) => actions.push(Action::NewWorktree(id)),
                None => {}
            }
            scope.finish(ui);
        }) {
        crate::anchors::record(ui.ctx(), "menu.surface.composer.worktree", crate::anchors::Anchor { visual: shown.response.rect, hit: None, text: None });
    }
    if !open && app.ui.menu == Some(Menu::DraftWorktree) {
        app.ui.menu = None;
    }
}

#[cfg(test)]
mod tests {
    //! The text box on a headless egui context with simulated keys.
    use egui::{Event, RawInput};

    use super::*;

    #[test]
    fn plan_mode_draws_the_bundled_document_icon_next_to_effort_when_supported() {
        use hird_core::design::icon;
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let k = hird_core::demo::threads::users();
        app.open(&k, None);
        for _ in 0..6 { app.pump_demo(); }
        crate::anchors::enable(true);
        let render = |app: &mut HirdApp, events: Vec<Event>| {
            crate::anchors::forget(&ctx, "composer.controls");
            let ControlRowView::Row(row) = thread_row(&app.client.state, &k) else {
                panic!("the demo thread has composer controls");
            };
            let mut out = ctx.run_ui(RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1000.0, 200.0))),
                events,
                ..Default::default()
            }, |ui| {
                control_row(ui, app, &row, &Target::Thread(k.clone()), &mut Vec::new());
            });
            out.textures_delta.clear();
            out
        };
        render(&mut app, vec![]);
        assert!(!crate::anchors::snapshot(&ctx).contains_key("composer.controls.plan"));

        let effective = app.client.state.transcripts.get_mut(&k).unwrap().effective.as_mut().unwrap();
        effective.capabilities.push(hird_protocol::Capability::PlanMode);
        let out = render(&mut app, vec![]);
        let anchors = crate::anchors::snapshot(&ctx);
        let effort = anchors["composer.controls.effort"].visual;
        let plan = anchors["composer.controls.plan"];
        assert!(plan.visual.left() >= effort.right());
        assert!((plan.visual.center().y - effort.center().y).abs() < 1.0);
        let expected = icon::FILE.to_string();
        assert!(out.shapes.iter().any(|shape| matches!(
            &shape.shape,
            egui::Shape::Text(text) if text.galley.text() == expected
                && text.galley.job.sections[0].format.font_id.family == egui::FontFamily::Name(theme::ICONS.into())
        )));

        // A completed proposal must not hijack the mode toggle into opening the review tab.
        app.client.plans.insert(k.clone(), serde_json::from_value(serde_json::json!({
            "enabled": true, "nextTurn": true,
            "revisions": [{"revision": 1, "turnId": "plan-turn", "status": "proposed", "at": "2026-12-07T00:00:00Z"}]
        })).unwrap());
        assert_eq!(crate::planning::composer(&app, &k)["awaiting"], true);
        assert_eq!(crate::planning::composer(&app, &k)["canToggle"], true);
        render(&mut app, vec![]);
        let pos = plan.hit.unwrap().center();
        render(&mut app, vec![Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            render(&mut app, vec![Event::PointerButton {
                pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE,
            }]);
        }
        assert!(!crate::planning::active(&app, &k), "Plan toggle must not open the review pane");
    }

    #[test]
    fn a_shown_draft_takes_its_default_instance_only_once_the_rate_limits_are_known() {
        use hird_protocol::attach::{AccountInstance, AccountRateLimits};
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        for _ in 0..6 { app.pump_demo(); }
        let local = hird_protocol::TargetId::new("local");
        let target = app.client.state.targets.iter_mut().find(|t| t.entry.id == local).unwrap();
        for p in &mut target.providers {
            p.status = hird_protocol::ProviderStatus::Ready;
        }
        assert!(target.providers.len() >= 2, "two ready instances on local");
        let (first, second) = (target.providers[0].instance.clone(), target.providers[1].instance.clone());
        let id = app.client.new_thread("local".into(), Some("/home/dev/api".into()));
        let instance = |app: &HirdApp| app.client.state.new_threads.iter().find(|d| d.id == id).unwrap().instance.clone();
        // Attached, targets ready, the limits not answered yet: drawing the draft pins nothing.
        app.client.state.rate_limits.accounts.clear();
        app.client.state.rate_limits.known.clear();
        app.pin_shown_draft_instance(id);
        assert_eq!(instance(&app), None);
        // Other targets answered, this one not yet: still nothing.
        app.client.state.rate_limits.known = vec![hird_protocol::TargetId::new("devbox")];
        app.pin_shown_draft_instance(id);
        assert_eq!(instance(&app), None);
        // Its limits arrive with the first instance's account at 100%: the default is the other.
        app.client.state.rate_limits.accounts = vec![AccountRateLimits {
            key: "k".into(),
            kind: hird_protocol::ProviderKind::new("any"),
            label: None,
            email: None,
            windows: vec![hird_protocol::RateLimitWindow {
                id: "session".into(),
                label: "5h".into(),
                scope: None,
                used_percent: 100,
                resets_at: Some(hird_protocol::Timestamp::new("2999-01-01T00:00:00Z")),
                window_minutes: Some(300),
            }],
            at: hird_protocol::Timestamp::new("2026-12-17T12:00:00Z"),
            targets: vec![local.clone()],
            instances: vec![AccountInstance { target: local.clone(), instance: first }],
            stale: false,
        }];
        app.client.state.rate_limits.known.push(local);
        app.pin_shown_draft_instance(id);
        assert_eq!(instance(&app), Some(second));
    }

    #[test]
    fn plan_mode_first_message_control_requires_native_start_capability() {
        use hird_protocol::Capability;
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        for _ in 0..6 { app.pump_demo(); }
        let id = app.client.new_thread("local".into(), Some("/home/dev/api".into()));
        fn provider(app: &mut HirdApp) -> &mut hird_protocol::ProviderDescriptor {
            app.client.state.targets.iter_mut().find(|t| t.entry.id.as_str() == "local").unwrap()
                .providers.iter_mut().find(|p| p.status == hird_protocol::ProviderStatus::Ready).unwrap()
        }
        provider(&mut app).capabilities.push(Capability::PlanMode);
        assert_eq!(crate::planning::draft_composer(&app, id)["available"], false);
        app.client.toggle_draft_plan(id);
        assert_eq!(crate::planning::draft_composer(&app, id)["enabled"], false);

        provider(&mut app).capabilities.push(Capability::PlanModeOnStart);
        crate::anchors::enable(true);
        let row = hird_core::controls::draft_row_of(&app.client.state, id, app.now()).unwrap();
        let mut out = ctx.run_ui(RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1000.0, 200.0))),
            ..Default::default()
        }, |ui| {
            control_row(ui, &mut app, &row, &Target::Draft(id), &mut Vec::new());
        });
        out.textures_delta.clear();
        assert!(crate::anchors::snapshot(&ctx)["composer.controls.plan"].hit.is_some());

        let draft = DraftRef::New(id);
        app.client.state.new_threads.iter_mut().find(|d| d.id == id).unwrap().draft.text = "Keep this first prompt.".into();
        app.client.toggle_draft_plan(id);
        assert_eq!(crate::planning::draft_composer(&app, id)["enabled"], true);
        assert_eq!(app.client.draft(&draft).unwrap().text, "Keep this first prompt.");
        provider(&mut app).capabilities.retain(|cap| *cap != Capability::PlanModeOnStart);
        assert!(!app.client.start_thread(id), "never fall back to a normal turn");
        app.client.toggle_draft_plan(id);
        assert!(app.client.draft_plan_blocked(id).is_none());
    }

    fn key(k: Key, modifiers: Modifiers) -> Event {
        Event::Key { key: k, physical_key: None, pressed: true, repeat: false, modifiers }
    }

    /// One frame of the text box (focused) with `events`; returns (sent, text, height).
    fn frame(ctx: &egui::Context, text: &mut String, events: Vec<Event>, composing: bool) -> (Submit, f32) {
        let input = RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(720.0, 600.0))),
            events,
            ..Default::default()
        };
        let id = egui::Id::unique("composer-test");
        let mut sent = Submit::None;
        let mut h = 0.0;
        let mut out = ctx.run_ui(input, |ui| {
            ui.memory_mut(|m| m.request_focus(id));
            let mut ime = composing;
            let mut focus = false;
            let top = ui.cursor().top();
            sent = text_box(ui, text, id, "Message", &Palette::DARK, &mut ime, true, &mut focus, SendKey::Enter);
            h = ui.min_rect().bottom() - top;
        });
        out.textures_delta.clear();
        (sent, h)
    }

    #[test]
    fn dictated_words_go_in_at_the_caret_once() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let key = DraftRef::Thread(hird_core::demo::threads::fix());
        let id = egui::Id::new("dictation-field");
        let mut text = String::from("fix it");
        // The caret after "fix".
        let mut state = egui::text_edit::TextEditState::default();
        state.cursor.set_char_range(Some(egui::text::CCursorRange::one(egui::text::CCursor::new(3))));
        state.store(&ctx, id);
        crate::voice::finished(&mut app, &key, "the parser");
        for _ in 0..2 {
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| dictated_words(ui, &mut app, &key, id, &mut text));
            out.textures_delta.clear();
        }
        assert_eq!(text, "fix the parser it");
        let caret = egui::TextEdit::load_state(&ctx, id).and_then(|s| s.cursor.char_range()).map(|r| usize::from(r.primary.index));
        assert_eq!(caret, Some(14));
    }

    #[test]
    fn shift_enter_breaks_the_line_and_enter_sends() {
        let ctx = egui::Context::default();
        let mut text = String::new();
        frame(&ctx, &mut text, vec![], false);
        frame(&ctx, &mut text, vec![Event::Text("one".into())], false);
        let (sent, _) = frame(&ctx, &mut text, vec![key(Key::Enter, Modifiers::SHIFT)], false);
        assert_eq!(sent, Submit::None, "Shift+Enter must not send");
        frame(&ctx, &mut text, vec![Event::Text("two".into())], false);
        assert_eq!(text, "one\ntwo");
        // Enter while an input method composes belongs to the input method.
        let (sent, _) = frame(&ctx, &mut text, vec![key(Key::Enter, Modifiers::NONE)], true);
        assert_eq!(sent, Submit::None);
        let (sent, _) = frame(&ctx, &mut text, vec![key(Key::Enter, Modifiers::NONE)], false);
        assert_eq!(sent, Submit::Send, "Enter sends");
        assert_eq!(text, "one\ntwo", "and adds no line break");
        let (sent, _) = frame(&ctx, &mut text, vec![key(Key::Enter, Modifiers::COMMAND)], false);
        assert_eq!(sent, Submit::SendNow, "Ctrl+Enter sends now");
        assert_eq!(text, "one\ntwo");
    }

    #[test]
    fn file_picker_tab_inserts_a_target_path_at_the_caret() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let thread = hird_core::demo::threads::users();
        let draft = DraftRef::Thread(thread.clone());
        let id = composer_id(&draft);
        let cwd = app.client.state.summary(&thread).unwrap().cwd.to_string();
        let mut text = "Read  later".to_owned();
        let mut at = 0.0;
        let mut draw = |events, initial: bool| {
            at += 0.15;
            let input = RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(600.0, 400.0))),
                time: Some(at),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                if initial {
                    ui.memory_mut(|m| m.request_focus(id));
                    let mut state = egui::text_edit::TextEditState::default();
                    state.cursor.set_char_range(Some(egui::text::CCursorRange::one(egui::text::CCursor::new(5))));
                    state.store(ui.ctx(), id);
                }
                assert_eq!(file_text_box(ui, &mut app, &draft, &mut text, id, "Message", true), Submit::None);
            });
            out.textures_delta.clear();
            app.client.pump();
        };
        draw(vec![], true);
        draw(vec![Event::Text("@notes".into())], false);
        draw(vec![], false);
        draw(vec![], false);
        draw(vec![key(Key::Tab, Modifiers::NONE)], false);
        assert_eq!(text, format!("Read `{cwd}/docs/design notes.md` later"));
    }

    #[test]
    fn bang_enters_shell_mode_and_backspace_at_the_start_leaves_it_keeping_the_text() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let k = hird_core::demo::threads::users();
        if let Some(e) = app.client.state.transcripts.get_mut(&k).and_then(|t| t.effective.as_mut()) {
            e.capabilities.push(hird_protocol::Capability::UserShellCommand);
        }
        let d = DraftRef::Thread(k.clone());
        let id = composer_id(&d);
        let mut at = 0.0;
        let mut draw = |app: &mut HirdApp, events: Vec<Event>, caret: Option<usize>| {
            at += 0.05;
            let input = RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(600.0, 400.0))), time: Some(at), events, ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| {
                ui.memory_mut(|m| m.request_focus(id));
                if let Some(c) = caret {
                    let mut state = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
                    state.cursor.set_char_range(Some(egui::text::CCursorRange::one(egui::text::CCursor::new(c))));
                    state.store(ui.ctx(), id);
                }
                text_column(ui, app, &k, &d, id, "Message", false, false, &mut Vec::new());
            });
            out.textures_delta.clear();
        };
        let text = |app: &HirdApp| app.client.state.drafts.get(&k).map(|x| x.text.clone()).unwrap_or_default();
        let caret = |ctx: &egui::Context| egui::TextEdit::load_state(ctx, id).and_then(|s| s.cursor.char_range()).map(|r| usize::from(r.primary.index));
        app.client.state.drafts.entry(k.clone()).or_default().text = "ls -la".into();
        draw(&mut app, vec![], Some(0));
        // `!` at the start enters the mode; the field drops the bang and the caret stays before `ls`.
        draw(&mut app, vec![Event::Text("!".into())], None);
        assert_eq!(text(&app), "!ls -la");
        assert_eq!(caret(&ctx), Some(0));
        draw(&mut app, vec![], None);
        assert_eq!(ctx.data(|x| x.get_temp::<bool>(id.with("shell-mode"))), Some(true), "the field is in `!` mode");
        // Typing in the mode writes after the bang.
        draw(&mut app, vec![Event::Text("x".into())], Some(6));
        assert_eq!(text(&app), "!ls -lax");
        // Backspace mid-text edits; at the very start it leaves the mode, keeping the text.
        draw(&mut app, vec![key(Key::Backspace, Modifiers::NONE)], Some(7));
        assert_eq!(text(&app), "!ls -la");
        draw(&mut app, vec![key(Key::Backspace, Modifiers::NONE)], Some(0));
        assert_eq!(text(&app), "ls -la");
        // And `!` again re-enters it; select all + delete clears and leaves.
        draw(&mut app, vec![], Some(0));
        draw(&mut app, vec![Event::Text("!".into())], None);
        assert_eq!(text(&app), "!ls -la");
        draw(&mut app, vec![], None);
        let input = RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(600.0, 400.0))), time: Some(9.0), ..Default::default() };
        let mut out = ctx.run_ui(input, |ui| {
            let mut state = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
            state.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(6))));
            state.store(ui.ctx(), id);
        });
        out.textures_delta.clear();
        draw(&mut app, vec![key(Key::Delete, Modifiers::NONE)], None);
        assert_eq!(text(&app), "");
    }

    #[test]
    fn up_in_shell_mode_recalls_earlier_commands_newest_first() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let k = hird_core::demo::threads::users();
        let t = app.client.state.transcripts.get_mut(&k).unwrap();
        if let Some(e) = t.effective.as_mut() {
            e.capabilities.push(hird_protocol::Capability::UserShellCommand);
        }
        for (n, c) in ["cargo build", "cargo test"].iter().enumerate() {
            let body = hird_protocol::ItemBody::UserMessage(hird_protocol::UserMessageItem {
                parts: vec![hird_protocol::InputPart::Text(hird_protocol::TextPart { text: format!("!{c}"), role: Some(hird_protocol::TextRole::Command), label: None })],
                op_id: None,
                sent_from: None,
            });
            let item = hird_protocol::Item { id: format!("h{n}").into(), turn_id: format!("ht{n}").into(), status: hird_protocol::ItemStatus::Completed, started_at: None, completed_at: None, body };
            t.upsert(item, 1_000_000 + n as u64);
        }
        app.client.state.drafts.entry(k.clone()).or_default().text = "!".into();
        let d = DraftRef::Thread(k.clone());
        let id = composer_id(&d);
        let mut at = 0.0;
        let mut draw = |app: &mut HirdApp, events: Vec<Event>| {
            at += 0.05;
            let input = RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(600.0, 400.0))), time: Some(at), events, ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| {
                ui.memory_mut(|m| m.request_focus(id));
                text_column(ui, app, &k, &d, id, "Message", false, false, &mut Vec::new());
            });
            out.textures_delta.clear();
        };
        let text = |app: &HirdApp| app.client.state.drafts.get(&k).map(|x| x.text.clone()).unwrap_or_default();
        draw(&mut app, vec![]);
        draw(&mut app, vec![key(Key::ArrowUp, Modifiers::NONE)]);
        assert_eq!(text(&app), "!cargo test");
        draw(&mut app, vec![key(Key::ArrowUp, Modifiers::NONE)]);
        assert_eq!(text(&app), "!cargo build");
        draw(&mut app, vec![key(Key::ArrowDown, Modifiers::NONE)]);
        assert_eq!(text(&app), "!cargo test");
        draw(&mut app, vec![key(Key::ArrowDown, Modifiers::NONE)]);
        assert_eq!(text(&app), "!", "back to what was typed");
    }

    #[test]
    fn past_five_lines_the_caret_stays_in_view() {
        let ctx = egui::Context::default();
        let mut text = String::new();
        frame(&ctx, &mut text, vec![], false);
        let id = egui::Id::unique("composer-test");
        let offset = |ctx: &egui::Context| ctx.data(|d| d.get_temp::<f32>(id.with("scroll-offset"))).unwrap_or(0.0);
        let mut last = 0.0;
        for i in 1..=9 {
            frame(&ctx, &mut text, vec![Event::Text(format!("line {i}"))], false);
            frame(&ctx, &mut text, vec![key(Key::Enter, Modifiers::SHIFT)], false);
            let o = offset(&ctx);
            if i >= 5 {
                assert!(o > last, "line {i}: the box scrolled to the caret ({o} after {last})");
            }
            last = o;
        }
        assert_eq!(text.lines().count(), 9);
    }

    #[test]
    fn grows_a_line_at_a_time_to_five_then_stops() {
        let ctx = egui::Context::default();
        let mut text = String::new();
        let mut heights = Vec::new();
        for lines in 1..=8 {
            text = (1..=lines).map(|i| format!("line {i}")).collect::<Vec<_>>().join("\n");
            frame(&ctx, &mut text, vec![], false);
            let (_, h) = frame(&ctx, &mut text, vec![], false);
            heights.push(h);
        }
        // 1 to 3 lines: the same three-line box (spec-shell §5); then one step per line to
        // five; then flat.
        assert!((heights[0] - heights[1]).abs() < 1.0 && (heights[1] - heights[2]).abs() < 1.0, "{heights:?}");
        for w in heights[2..5].windows(2) {
            assert!(w[1] > w[0] + 5.0, "{heights:?}");
        }
        for w in heights[4..].windows(2) {
            assert!((w[1] - w[0]).abs() < 1.0, "{heights:?}");
        }
        // Back to empty: three lines again.
        text.clear();
        frame(&ctx, &mut text, vec![], false);
        let (_, h) = frame(&ctx, &mut text, vec![], false);
        assert!((h - heights[0]).abs() < 1.0);
    }

    /// The skill picker over the text box: `/` lists, arrows move, Enter picks (and does not
    /// send), Esc closes, and a path never opens it.
    #[test]
    fn skill_picker_opens_on_a_leading_slash_and_a_pick_replaces_the_trigger() {
        use hird_core::skills::{Composer, SkillCaps, SkillScopeKey, SkillsState};
        use hird_protocol::{InstanceId, SkillInfo, TargetId};
        let scope = SkillScopeKey { target: TargetId::new("t"), instance: InstanceId::new("i"), cwd: "/w".into() };
        let comp = Composer { scope: scope.clone(), caps: SkillCaps { skills: true, inline: true }, provider: "Codex".into(), builtins: vec![] };
        let skill = |n: &str| SkillInfo { name: n.into(), description: "d".into(), path: format!("/s/{n}/SKILL.md"), scope: None, argument_hint: None };
        let mut state = hird_core::state::AppState::default();
        state.skills.insert(scope, SkillsState::Ready(vec![skill("plan"), skill("planet"), skill("lint")]));
        let ctx = egui::Context::default();
        let id = egui::Id::unique("skills-test");
        let mut picker = skills_ui::Picker::default();
        let mut text = String::new();
        let run = |text: &mut String, picker: &mut skills_ui::Picker, events: Vec<Event>| -> (Submit, Vec<Action>) {
            let input = RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(600.0, 400.0))), events, ..Default::default() };
            let mut sent = Submit::None;
            let mut actions = Vec::new();
            let mut out = ctx.run_ui(input, |ui| {
                ui.memory_mut(|m| m.request_focus(id));
                let (mut ime, mut focus) = (false, false);
                skills_ui::keys(ui, picker, id, &comp, text, &mut focus);
                sent = text_box(ui, text, id, "Message", &Palette::DARK, &mut ime, true, &mut focus, SendKey::Enter);
                skills_ui::show(ui, picker, id, &comp, &state, text, &mut focus, &Palette::DARK, &mut actions);
            });
            out.textures_delta.clear();
            (sent, actions)
        };
        run(&mut text, &mut picker, vec![]);
        run(&mut text, &mut picker, vec![Event::Text("/pl".into())]);
        assert_eq!(text, "/pl");
        run(&mut text, &mut picker, vec![]);
        // Down moves to the second row; Enter picks it and does not send.
        run(&mut text, &mut picker, vec![key(Key::ArrowDown, Modifiers::NONE)]);
        let (sent, _) = run(&mut text, &mut picker, vec![key(Key::Enter, Modifiers::NONE)]);
        assert_eq!(sent, Submit::None, "Enter picked a skill; it did not send");
        assert_eq!(text, "$planet ", "Codex names the skill inline");
        // The picker is closed now: Enter sends.
        run(&mut text, &mut picker, vec![]);
        let (sent, _) = run(&mut text, &mut picker, vec![key(Key::Enter, Modifiers::NONE)]);
        assert_eq!(sent, Submit::Send);

        // Esc closes the picker and keeps the text; a path never opens one.
        let mut text = String::new();
        run(&mut text, &mut picker, vec![Event::Text("/li".into())]);
        run(&mut text, &mut picker, vec![]);
        run(&mut text, &mut picker, vec![key(Key::Escape, Modifiers::NONE)]);
        assert_eq!(text, "/li");
        let (sent, _) = run(&mut text, &mut picker, vec![key(Key::Enter, Modifiers::NONE)]);
        assert_eq!(sent, Submit::Send, "a dismissed picker no longer takes Enter");
        let mut text = String::new();
        run(&mut text, &mut picker, vec![Event::Text("/home/me".into())]);
        run(&mut text, &mut picker, vec![]);
        let (sent, _) = run(&mut text, &mut picker, vec![key(Key::Enter, Modifiers::NONE)]);
        assert_eq!((sent, text.as_str()), (Submit::Send, "/home/me"));
    }
    #[test]
    fn message_history_reaches_older_messages_then_returns_to_an_empty_composer() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        app.ui.composer_history = vec!["newest".into(), "oldest\nsecond line".into()].into();
        let draft = DraftRef::New(1);
        let id = composer_id(&draft);
        let mut text = String::new();
        let mut press = |text: &mut String, key, modifiers| {
            let input = egui::RawInput { events: vec![egui::Event::Key {
                key, physical_key: None, pressed: true, repeat: false, modifiers,
            }], ..Default::default() };
            let mut output = ctx.run_ui(input, |ui| {
                ui.memory_mut(|memory| memory.request_focus(id));
                message_history_keys(ui, &mut app, &draft, id, text);
            });
            output.textures_delta.clear();
        };
        press(&mut text, Key::ArrowUp, Modifiers::NONE);
        assert_eq!(text, "newest");
        press(&mut text, Key::ArrowUp, Modifiers::NONE);
        press(&mut text, Key::ArrowUp, Modifiers::NONE);
        assert_eq!(text, "oldest\nsecond line");
        press(&mut text, Key::ArrowDown, Modifiers::NONE);
        assert_eq!(text, "newest");
        press(&mut text, Key::ArrowDown, Modifiers::NONE);
        assert!(text.is_empty());
        press(&mut text, Key::ArrowUp, Modifiers::SHIFT);
        assert!(text.is_empty());
        press(&mut text, Key::ArrowUp, Modifiers::NONE);
        text.push('!');
        press(&mut text, Key::ArrowDown, Modifiers::NONE);
        assert_eq!(text, "newest!");
    }
}
