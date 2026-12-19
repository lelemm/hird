//! The thread view: header, banners, and the virtualised transcript.

use crate::anchors::PopupSurface as _;
use std::hash::{Hash, Hasher};
use std::sync::LazyLock;

use egui::{self, Margin, Panel, Rect, Sense, UiBuilder, pos2, vec2};
use hird_core::agentcall::{CallLine, InlineAgent, InlineName};
use hird_core::activity::{ActivityLine, Block, LineMark, blocks_with_wakes as blocks, thought_text};
use hird_core::diff::{FileDiff, LineKind};
use hird_core::selection::Unit;
use hird_core::shell_layout::{ChatAlignment, ChatWidth};
use hird_core::attention::{AttentionMap, Mark};
use hird_core::header::{BannerAction, BannerView, HeaderView, LinkLine, Tone};
use hird_core::transcript::Transcript;
use hird_core::ThreadKey;
use hird_protocol::{InputPart, ItemBody, ReceiptReason, ReceiptStatus};

use crate::app::{Action, HirdApp};
use crate::icons;
use crate::markdown;
use crate::seltext::SelCx;
use crate::theme::{self, Palette, size};
use crate::widgets;

static DEBUG_LAYOUT: LazyLock<bool> = LazyLock::new(|| {
    matches!(std::env::var("HIRD_DEBUG_LAYOUT").as_deref(), Ok("1" | "true"))
});

/// Title, subtitle, transcript, cards, composer and control row share this column.
pub(crate) fn column(region: Rect, preferred: ChatWidth, alignment: ChatAlignment) -> Rect {
    column_with(region, preferred, alignment, hird_core::design::space::CHAT_GUTTER)
}

/// As [`column`], with side margins of `margin` (the pill gutter while the agents pill floats).
pub(crate) fn column_with(region: Rect, preferred: ChatWidth, alignment: ChatAlignment, margin: f32) -> Rect {
    if hird_core::shell_layout::reflow_chat(region.width()) {
        use hird_core::design::{scroll, space};
        return region.with_min_x((region.left() + space::S).min(region.right()))
            .with_max_x((region.right() - scroll::GUTTER).max(region.left() + space::S));
    }
    let width = preferred.resolve(region.width(), margin);
    let x0 = region.left() + alignment.offset(region.width(), width, margin);
    Rect::from_min_max(pos2(x0, region.top()), pos2(x0 + width, region.bottom()))
}

/// The column's side margin this frame: `shell.pillGutter` on both sides while the agents pill
/// floats over the region, otherwise the chat gutter.
pub(crate) fn column_margin(ctx: &egui::Context) -> f32 {
    ctx.data(|d| d.get_temp::<f32>(egui::Id::unique("thread-column-margin"))).unwrap_or(hird_core::design::space::CHAT_GUTTER)
}

fn set_column_margin(ctx: &egui::Context, pill: bool) {
    use hird_core::design::{shell, space};
    let m = if pill { shell::PILL_GUTTER.max(space::CHAT_GUTTER) } else { space::CHAT_GUTTER };
    ctx.data_mut(|d| d.insert_temp(egui::Id::unique("thread-column-margin"), m));
}


pub(crate) fn composer_column(ui: &mut egui::Ui, preferred: ChatWidth, alignment: ChatAlignment, contents: impl FnOnce(&mut egui::Ui) -> Option<Rect>) -> Option<ChatWidth> {
    composer_column_to(ui, preferred, alignment, contents).0
}

/// Where the thread's Todo list fits beside its editor this frame: the editor's narrowed right
/// edge and the columns shown (0: folded), and the room that leaves right of the editor. `None`
/// puts the list above the composer.
fn todo_beside(ui: &egui::Ui, preferred: ChatWidth, alignment: ChatAlignment, columns: usize) -> Option<(hird_core::todo_list::Beside, f32)> {
    let bounds = ui.available_rect_before_wrap();
    if hird_core::shell_layout::reflow_chat(bounds.width()) {
        return None;
    }
    let margin = column_margin(ui.ctx());
    let column = column_with(bounds, preferred, alignment, margin);
    let min = hird_core::design::shell::COLUMN_MIN.min(column.width());
    hird_core::todo_list::beside(column.left(), column.right(), bounds.right() - margin, columns, min)
        .map(|b| (b, column.right() - b.composer_right))
}

/// As [`composer_column`], also returning the editor's rect when it drew one.
fn composer_column_to(ui: &mut egui::Ui, preferred: ChatWidth, alignment: ChatAlignment, contents: impl FnOnce(&mut egui::Ui) -> Option<Rect>) -> (Option<ChatWidth>, Option<Rect>) {
    let viewport = ui.available_width();
    let margin = column_margin(ui.ctx());
    let bounds = ui.available_rect_before_wrap();
    let column = column_with(bounds, preferred, alignment, margin);
    let width = column.width();
    let spacing = column.left() - bounds.left();
    let visible = bounds.intersect(column).intersect(ui.clip_rect());
    crate::anchors::region(ui.ctx(), "composer", visible);
    // Top-aligned: a centred row would push its contents down by part of the row's minimum
    // height (13 in scene 02), and the composer must sit 8 under the transcript.
    let editor = ui.with_layout(egui::Layout::left_to_right(egui::Align::Min), |ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.add_space(spacing);
        ui.allocate_ui_with_layout(vec2(width, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
            ui.set_width(width);
            if margin == hird_core::design::shell::PILL_GUTTER || hird_core::shell_layout::reflow_chat(bounds.width()) {
                ui.set_clip_rect(ui.clip_rect().intersect(column));
            }
            contents(ui)
        }).inner
    }).inner;
    let Some(editor) = editor else { return (None, None) };
    // The grips sit on the column's edges, at the editor's height: the editor may end short of
    // the right one, leaving room for the Todo list.
    let grips = Rect::from_min_max(pos2(column.left(), editor.top()), pos2(column.right(), editor.bottom()));
    (resize_grips(ui, grips, width, preferred, alignment, viewport, margin), Some(editor))
}

/// The grips on the composer's edges: drag to resize the chat, double-click for full width.
fn resize_grips(ui: &mut egui::Ui, editor: Rect, width: f32, preferred: ChatWidth, alignment: ChatAlignment, viewport: f32, margin: f32) -> Option<ChatWidth> {
    let mut delta = 0.0;
    let mut toggle = false;
    for (x, direction, side) in [(editor.left(), -1.0, "left"), (editor.right(), 1.0, "right")] {
        if alignment == ChatAlignment::Left && side == "left" { continue; }
        let edge = pos2(x, editor.center().y);
        let grip = ui.interact(
            Rect::from_center_size(edge, vec2(10.0, editor.height())).intersect(ui.clip_rect()),
            ui.scope_id().with(("chat-width-grip", side)),
            Sense::click_and_drag(),
        ).on_hover_and_drag_cursor(egui::CursorIcon::ResizeHorizontal)
            .on_hover_text("Resize chat and composer · Double-click to toggle full width");
        toggle |= grip.double_clicked_by(egui::PointerButton::Primary)
            || (grip.clicked() && !grip.clicked_by(egui::PointerButton::Primary));
        delta += grip.drag_delta().x * direction;
    }
    let resized = if toggle {
        preferred.toggle()
    } else if delta != 0.0 {
        let factor = if alignment == ChatAlignment::Left { 1.0 } else { 2.0 };
        ChatWidth::drag_to(width + delta * factor, viewport, margin)
    } else {
        return None;
    };
    if resized == preferred {
        return None;
    }
    ui.ctx().request_repaint();
    Some(resized)
}

pub(crate) fn show(ui: &mut egui::Ui, app: &mut HirdApp, map: &AttentionMap, key: &ThreadKey, header: Option<&HeaderView>, column: Rect, pane_bottom: Option<f32>, now: i64, actions: &mut Vec<Action>) -> bool {
    let p = app.p;
    set_column_margin(ui.ctx(), app.ui.chat_gutter);
    if let Some(header) = header {
        // The header's lines, exactly as tall as they are: a panel would keep the height it
        // had and put the scroll region off by its item spacing when a line comes or goes.
        let avail = ui.available_rect_before_wrap();
        let col = Rect::from_min_max(pos2(column.left(), avail.top()), pos2(column.right(), avail.bottom()));
        let lines = ui.scope_builder(UiBuilder::new().max_rect(col), |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let model = app.client.state.next_model_info(key).map(|model| model.display_name.as_str());
            header_view(ui, app, &p, key, header, model, actions);
            crate::dashboard_ui::switch_row(ui, app, key, actions);
        });
        // The scroll region starts right under the header's last line, across the region.
        ui.advance_cursor_after_rect(Rect::from_min_max(avail.min, pos2(avail.right(), lines.response.rect.bottom())));
        ui.add_space(-ui.spacing().item_spacing.y);
    }
    if app.ui.sidebar_tab != hird_core::schedules::SidebarTab::Desktops && app.browsers.areas.contains_key(key) {
        let split_at = app.ui.chat_column.map(|r| r.right());
        if let Some(chat) = crate::preview_ui::layout(ui, app, map, key, split_at, pane_bottom) {
            app.ui.chat_column = Some(chat);
            let mut text = chat.with_max_y(chat.bottom().min(column.bottom()));
            if let Some(dock) = app.ui.chat_dock {
                text.max.x = dock.left();
                app.ui.chat_dock = Some(Rect::from_min_max(pos2(dock.left(), chat.top()), chat.max));
            }
            return ui.scope_builder(egui::UiBuilder::new().max_rect(text), |ui| {
                ui.set_clip_rect(text);
                body(ui, app, map, key, now, actions)
            }).inner;
        }
        app.ui.chat_dock = None;
        app.ui.chat_column = None;
        false
    } else {
        let avail = ui.available_rect_before_wrap();
        let text = avail.with_max_y(avail.bottom().min(column.bottom()));
        ui.scope_builder(UiBuilder::new().max_rect(text), |ui| {
            ui.set_clip_rect(text);
            body(ui, app, map, key, now, actions)
        }).inner
    }
}

/// Leave space for the floating Related agents pill.
fn pill_gutter(app: &HirdApp, mut rect: egui::Rect) -> egui::Rect {
    if app.ui.chat_gutter {
        rect.max.x = (rect.right() - hird_core::design::shell::PILL_GUTTER).max(rect.left());
    }
    rect
}

/// Lay out the terminal above the bottom edge, leaving the rest for the composer.
pub(crate) fn terminal_panel(ui: &mut egui::Ui, app: &mut HirdApp, key: &ThreadKey) -> bool {
    let p = app.p;
    if std::mem::take(&mut app.browsers.terms.focus_composer) {
        app.ui.focus_composer = true;
    }
    // The terminal panel under the composer (P338): the whole column when maximised.
    let column = ui.available_rect_before_wrap();
    if (!app.browsers.one_view || hird_core::commands::standalone_terminal(key)) && app.browsers.terms.panel_open(key) {
        if app.browsers.terms.panel(key).is_some_and(|t| t.maximised) {
            // The floating Related agents pill keeps its gutter at the column's right edge.
            crate::terminal_ui::panel(ui, app, key, pill_gutter(app, column));
            return true;
        }
        let h = crate::terminal_ui::panel_height(app.ui.terminal.panel_share, column.height(), 130.0);
        let top = column.bottom() - h;
        let rule = hird_core::design::pane::TERMINAL_DIVIDER_RULE;
        let divider = egui::Rect::from_center_size(egui::pos2(column.center().x, top),
            egui::vec2(column.width(), hird_core::design::pane::TERMINAL_DIVIDER_HIT));
        let drag = ui.interact(divider, ui.scope_id().with(("terminal-divider", key)), egui::Sense::drag()).on_hover_cursor(egui::CursorIcon::ResizeVertical);
        if drag.dragged()
            && let Some(pos) = drag.interact_pointer_pos()
        {
            app.ui.terminal.panel_share = ((column.bottom() - pos.y) / column.height().max(1.0)).clamp(0.05, 0.95);
        }
        Panel::bottom("thread-terminal").exact_size(h).resizable(false).show_separator_line(false).frame(egui::Frame::NONE).show(ui, |ui| {
            // The full width of the column: the floating pill is kept above the panel.
            let r = ui.max_rect();
            crate::terminal_ui::panel(ui, app, key, r);
        });
        app.ui.terminal_top = Some(top);
        let y = ui.painter().round_to_pixel_center(top - rule / 2.0);
        ui.painter().hline(column.x_range(), y, egui::Stroke::new(rule, p.border));
    }
    false
}

fn body(ui: &mut egui::Ui, app: &mut HirdApp, map: &AttentionMap, key: &ThreadKey, now: i64, actions: &mut Vec<Action>) -> bool {
    if terminal_panel(ui, app, key) {
        return false;
    }
    // The whole region: while the pill floats, it sits in the column's wider margin (and left
    // of the scrollbar's gutter), so nothing is narrowed for it.
    let rest = ui.available_rect_before_wrap();
    ui.scope_builder(egui::UiBuilder::new().max_rect(rest), |ui| {
        ui.set_clip_rect(rest.intersect(ui.clip_rect()));
        transcript_and_composer(ui, app, map, key, now, actions)
    })
    .inner
}

fn transcript_and_composer(ui: &mut egui::Ui, app: &mut HirdApp, map: &AttentionMap, key: &ThreadKey, now: i64, actions: &mut Vec<Action>) -> bool {
    let p = app.p;
    let mut contents = |ui: &mut egui::Ui| {
        // The Todo list beside the editor, which narrows for it (the control row under both
        // keeps the chat's width); above the composer when there is no room. Its rows follow
        // the editor's height, as last drawn.
        let editor_height = egui::Id::unique(("composer-editor-height", key));
        let last_height = ui.ctx().data(|d| d.get_temp::<f32>(editor_height));
        let beside = crate::composer::todo_columns(ui, app, key, Some(last_height.unwrap_or(0.0)))
            .and_then(|cols| todo_beside(ui, app.ui.chat_width, app.ui.chat_alignment, cols));
        let above = beside.is_none().then(|| crate::composer::todo_columns(ui, app, key, None)).flatten();
        let reserve = beside.map_or(0.0, |(_, r)| r);
        let (width, editor) = composer_column_to(ui, app.ui.chat_width, app.ui.chat_alignment, |ui| {
            let focus = app.ui.focus_wake.take_if(|(thread, _)| thread == key);
            if let Some(wake) = hird_core::wake::sticky(&app.client.state, key) {
                let focus = focus.is_some_and(|(_, id)| id == wake.id);
                sticky_wake(ui, &p, key, wake, now, app.zone, hird_core::wake::can_stop(&app.client.state, key), focus, actions);
            }
            if let Some(r)=crate::planning::composer(app,key)["feedbackRevision"].as_u64() {
                ui.horizontal(|ui|{
                    ui.label(format!("Changes to plan v{r}"));
                    if ui.button("Cancel").clicked(){crate::planning::command(app,key,"planning.cancelChanges",&serde_json::Value::Null);}
                });
            }
            if let Some(cols) = above {
                let shown = hird_core::todo_list::columns_above(ui.available_width(), cols);
                crate::composer::todo_list(ui, app, key, shown, None);
                ui.add_space(hird_core::design::space::XS);
            }
            crate::composer::running_commands(ui, app, key, actions);
            for error in app.client.errors.iter().filter(|e| e.key.as_ref() == Some(key)) {
                crate::shell::error_notice(ui, app, error, actions);
            }
            match app.client.state.stopped_distro(&key.target) {
                // A stopped WSL distro: the composer and control row give way to one line (D96).
                Some(_) => {
                    ui.add_space(8.0);
                    ui.horizontal_wrapped(|ui| {
                        use hird_core::design::{icon, row, sheet::ButtonVariant::Quiet, space, text};
                        ui.spacing_mut().item_spacing.x = space::S;
                        crate::ux::status_glyph(ui, icon::WARNING, p.needs, row::ONE);
                        if let Some(notice) = hird_core::header::composer_connection_notice(&app.client.state, &key.target) {
                            crate::cards::role_label(ui, &notice, text::UI, p.text2);
                        }
                        let b = crate::ux::ButtonText { variant: Quiet, label: hird_core::header::START_STOPPED_TARGET, hint: None };
                        let start = crate::ux::button(ui, &p, &b, !app.client.start_target_pending(&key.target));
                        crate::ux_side::record_visible(ui, "thread.connection.start", crate::ux::Painted::same(start.rect));
                        if start.clicked() {
                            actions.push(Action::StartTarget(key.target.clone()));
                        }
                    });
                    ui.add_space(8.0);
                    None
                }
                None => crate::composer::bottom(ui, app, map, key, reserve, actions),
            }
        });
        if let Some(width) = width {
            app.ui.chat_width = width;
        }
        if let Some(editor) = editor {
            ui.ctx().data_mut(|d| d.insert_temp(editor_height, editor.height()));
        }
        if let (Some((b, _)), Some(editor)) = (beside, editor) {
            let left = editor.right() + hird_core::todo_list::BESIDE_GAP;
            let place = Rect::from_min_size(pos2(left, editor.top()), vec2(b.width(), editor.height()));
            ui.scope_builder(UiBuilder::new().max_rect(place), |ui| crate::composer::todo_list(ui, app, key, b.columns, Some(editor.height())));
        }
    };
    let height_limit = ui.available_height();
    let frame = egui::Frame::NONE.fill(p.bg).inner_margin(Margin { left: 0, right: 0, top: COMPOSER_GAP, bottom: 10 });
    let panel = Panel::bottom("thread-composer")
        .show_separator_line(false)
        .frame(frame)
        .show(ui, |ui| {
            let allocated = ui.max_rect();
            contents(ui);
            allocated
        });
    // A bottom panel starts at its previous height. If its contents changed, the panel
    // has measured its new height, but this pass still places it at the old top.
    let allocated_height = (panel.inner.height() + frame.total_margin().sum().y).min(height_limit);
    if (panel.response.rect.height() - allocated_height).abs() > 0.5 {
        ui.ctx().request_discard("the thread composer changed height");
        if !ui.ctx().will_discard() {
            ui.ctx().request_repaint();
        }
    }
    let composer_top = panel.inner.top();
    let preview = app.ui.dock_preview.target(key).cloned();
    egui::CentralPanel::no_frame().show(ui, |ui| {
        // The scroll area uses the same bounds for its extent and its clips. When the
        // composer is tall, the final transcript controls still scroll into that clip.
        let room = ui.available_rect_before_wrap();
        let room = room.with_max_y(room.bottom().min(composer_top).max(room.top()));
        if !room.is_positive() {
            return;
        }
        ui.scope_builder(egui::UiBuilder::new().max_rect(room), |ui| {
            ui.set_clip_rect(ui.clip_rect().intersect(room));
            if let Some(preview) = &preview {
                if let Some(summary) = app.client.state.summary(preview) {
                    ui.vertical_centered(|ui| ui.label(widgets::secondary(format!("Previewing {}", summary.title), &p)));
                }
                ui.push_id("docked-agent-preview", |ui| transcript(ui, app, map, preview, now, actions));
            } else if app.dashboards.mode(&app.client.state, key) == crate::dashboard::Mode::Dashboard {
                // A dashboard thread shows its dashboard here; the composer stays under it.
                crate::dashboard_ui::area(ui, app, map, key, room, actions);
            } else {
                transcript(ui, app, map, key, now, actions);
            }
        });
    });
    preview.is_some()
}

fn tone_color(p: &Palette, t: Tone) -> egui::Color32 {
    match t {
        Tone::NeedsYou => p.needs,
        Tone::Running => p.running,
        Tone::Failed => p.failed,
        Tone::Neutral => p.text2,
    }
}

/// The thread's first row, in the window's title bar (spec-shell §3): the state mark hanging
/// in the gutter (its right edge 8 left of the column), the title (20/28 bold) on the column's
/// left edge, cut before the caption buttons — `ui` ends where they begin.
pub(crate) fn title_row(ui: &mut egui::Ui, p: &Palette, h: &HeaderView, column: Rect, _actions: &mut Vec<Action>) {
    use hird_core::design::{row, text};
    let bar = ui.max_rect();
    let left = column.left();
    // The title on the column's edge; the mark hangs in the gutter, its right edge 8 left of
    // the column — drawn past the title bar's own clip, which starts further in.
    let left = left.max(bar.left());
    let mark_c = pos2(left - row::GAP - row::SLOT / 2.0, bar.center().y);
    let gutter = Rect::from_center_size(mark_c, egui::Vec2::splat(row::SLOT * 2.0));
    let painter = egui::Painter::new(ui.ctx().clone(), ui.layer_id(), ui.clip_rect().union(gutter));
    ux_mark(&painter, p, mark_c, &h.display);
    let mark_hit = Rect::from_center_size(mark_c, egui::Vec2::splat(row::SLOT));
    if let Some(tip) = &h.mark_tip {
        ui.interact(mark_hit, ui.scope_id().with("thread-mark"), Sense::hover()).on_hover_text(tip);
    }
    let font = crate::ux::font(text::TITLE);
    let g = widgets::elided(ui, &h.title, &font, p.text, (bar.right() - left).max(1.0));
    let r = Rect::from_min_size(pos2(left, bar.center().y - g.size().y / 2.0), g.size());
    ui.painter().galley(r.min, g, p.text);
    crate::anchors::record(ui.ctx(), "thread.title", crate::anchors::Anchor { visual: r, hit: None, text: Some(r) });
}

/// A thread's state mark: a glyph of the icon table, or the spinner.
fn ux_mark(painter: &egui::Painter, p: &Palette, c: egui::Pos2, d: &hird_core::attention::ThreadDisplay) {
    // In the header's gutter: the header's mark size (16).
    crate::ux::paint_mark_sized(painter, p, c, d.mark, Some(d), hird_core::design::mark::HEADER);
}

/// The header's caption lines (spec-shell §3), on the column's left edge: the state word in
/// its colour then the breadcrumb (`Running · local · api · main`), with the budget note and
/// its **Continue**; then, when the thread has a parent or a source, its line; then banners.
fn header_view(ui: &mut egui::Ui, app: &HirdApp, p: &Palette, key: &ThreadKey, h: &HeaderView, model: Option<&str>, actions: &mut Vec<Action>) {
    use hird_core::design::{space, text};
    use hird_core::header::{BUDGET_CONTINUE, BUDGET_HELP, BUDGET_REACHED, DETAILS};

    ui.spacing_mut().item_spacing.y = 0.0;
    let line = h.state_line();
    let caption = crate::ux::font(text::CAPTION);
    ui.spacing_mut().interact_size.y = text::CAPTION.line;
    let budget_note = h.budget.as_ref().map(|_| format!(" · {BUDGET_REACHED} · "));
    let measure = |label: &str| crate::ux_side::width(ui, label, caption.clone());
    let width = ui.available_width();
    let project = app.client.state.project_of(key);
    let complete = measure(&line.text()) + if project.is_some() { 16.0 } else { 0.0 } + budget_note.as_ref()
        .map_or(0.0, |note| measure(note) + measure(BUDGET_CONTINUE));
    let details = complete > width && !h.breadcrumb.is_empty();
    let budget = |ui: &mut egui::Ui, label: &str, actions: &mut Vec<Action>| {
        let Some(root) = &h.budget else { return };
        ui.add(egui::Label::new(egui::RichText::new(label).font(caption.clone()).color(p.text2)).selectable(false))
            .on_hover_text(BUDGET_HELP);
        let button = widgets::link(ui, p, BUDGET_CONTINUE, caption.clone());
        crate::ux_side::record_visible(ui, "thread.header.budget.continue", crate::ux::Painted::same(button.rect));
        if button.clicked() {
            actions.push(Action::ContinueBudget(root.clone()));
        }
    };

    let sub = ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.set_min_height(text::CAPTION.line);
        if let Some((word, tone)) = &line.state {
            ui.add(egui::Label::new(egui::RichText::new(word).font(caption.clone()).color(tone_color(p, *tone))).selectable(false));
        }
        if details {
            if line.state.is_some() {
                ui.add_space(space::S);
            }
            let response = crate::ux::quiet_link(ui, p, DETAILS, text::CAPTION.size);
            crate::ux_side::record_visible(ui, "thread.details", crate::ux::Painted::same(response.rect));
            let popup = if crate::ux::with_forced(ui.ctx(), "thread.details", Default::default()).open {
                egui::Popup::from_response(&response).open(true).kind(egui::PopupKind::Menu)
            } else {
                egui::Popup::menu(&response)
            };
            let popup = crate::ux_side::popup(popup).frame(crate::ux_side::surface_frame(p, space::M));
            crate::ux_side::placed(popup, response.rect)
                .show_surface("chat", |ui| {
                    let p = p.on_raised();
                    ui.set_max_width((hird_core::design::menu::WIDTH.min(width) - 2.0 * space::M).max(1.0));
                    for (index, value) in h.breadcrumb.iter().map(String::as_str).chain(model).enumerate() {
                        let text = crate::cards::role_label(ui, value, text::UI, p.text2).rect;
                        crate::ux_side::record_visible(ui, format!("thread.details.value.{index}"),
                            crate::anchors::Anchor { visual: text, hit: None, text: Some(text) });
                    }
                    header_links(ui, &p, h, actions);
                });
        } else {
            if let Some(project) = project.filter(|_| h.breadcrumb.len() >= 2) {
                let leading = format!("{}{} · ", if line.state.is_some() { " · " } else { "" }, h.breadcrumb[0]);
                ui.label(egui::RichText::new(leading).font(caption.clone()).color(p.text2));
                let (rect, _) = ui.allocate_exact_size(vec2(12.,12.), egui::Sense::hover());
                crate::project_icons::paint_project(ui, app, rect, &project.id, &project.name);
                ui.add_space(4.);
                ui.add(egui::Label::new(egui::RichText::new(h.breadcrumb[1..].join(" · ")).font(caption.clone()).color(p.text2)).truncate().selectable(false));
            } else {
                ui.add(egui::Label::new(egui::RichText::new(&line.rest).font(caption.clone()).color(p.text2)).truncate().selectable(false));
            }
            if let Some(note) = &budget_note {
                budget(ui, note, actions);
            }
        }
    });
    crate::ux_side::record_visible(ui, "thread.subtitle", crate::anchors::Anchor { visual: sub.response.rect, hit: None, text: Some(sub.response.rect) });
    if details && h.budget.is_some() {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = space::S;
            budget(ui, BUDGET_REACHED, actions);
        });
    }
    if !details {
        header_links(ui, p, h, actions);
    }
    for banner in &h.banners {
        paint_banner(ui, p, key, &banner.view(), actions);
    }
}

fn header_links(ui: &mut egui::Ui, p: &Palette, h: &HeaderView, actions: &mut Vec<Action>) {
    match &h.links {
        LinkLine::None => {}
        LinkLine::SpawnedBy { parent, target } => {
            ui.horizontal_wrapped(|ui| {
                // A caption line is a 16 row.
                ui.set_min_height(hird_core::design::text::CAPTION.line);
                ui.set_max_height(hird_core::design::text::CAPTION.line);
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.label(widgets::secondary("Spawned by", p));
                link_part(ui, p, &parent.title, parent.key.as_ref(), actions);
                ui.label(widgets::secondary(format!("on {target}"), p));
            });
        }
        LinkLine::Ancestry(parts) => {
            ui.horizontal_wrapped(|ui| {
                // A caption line is a 16 row.
                ui.set_min_height(hird_core::design::text::CAPTION.line);
                ui.set_max_height(hird_core::design::text::CAPTION.line);
                ui.spacing_mut().item_spacing.x = 4.0;
                for (i, part) in parts.iter().enumerate() {
                    if i > 0 {
                        ui.label(widgets::secondary("/", p));
                    }
                    match &part.key {
                        Some(_) => link_part(ui, p, &part.title, part.key.as_ref(), actions),
                        None => {
                            ui.label(egui::RichText::new(&part.title).font(theme::bold(size::SMALL)));
                        }
                    }
                }
            });
        }
        LinkLine::ForkedFrom { source, detail } => {
            ui.horizontal_wrapped(|ui| {
                // A caption line is a 16 row.
                ui.set_min_height(hird_core::design::text::CAPTION.line);
                ui.set_max_height(hird_core::design::text::CAPTION.line);
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.label(widgets::secondary("Forked from", p));
                if let Some(source_key) = &source.key {
                    let link = crate::ux::quiet_link(ui, p, &source.title, hird_core::design::text::CAPTION.size);
                    crate::ux_side::record_visible(ui, "thread.fork.source", crate::ux::Painted::same(link.rect));
                    if link.clicked() { actions.push(Action::Open(source_key.clone())); }
                } else {
                    link_part(ui, p, &source.title, None, actions);
                }
                ui.label(widgets::secondary(format!("· {detail}"), p));
            });
        }
    }
    if !h.related.is_empty() {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.label(widgets::secondary("Related", p));
            for part in &h.related {
                link_part(ui, p, &part.title, part.key.as_ref(), actions);
            }
        });
    }
}

fn paint_banner(ui: &mut egui::Ui, p: &Palette, key: &ThreadKey, banner: &BannerView, actions: &mut Vec<Action>) {
    use crate::ux::{self, GroupButton};
    use hird_core::design::{icon, radius, row, space, text};
    use hird_core::design::sheet::ButtonVariant::{Primary, Quiet};

    #[allow(clippy::cast_possible_truncation, reason = "design tokens")]
    let inset = Margin::symmetric(space::M as i8, space::S as i8);
    ui.add_space(space::S);
    let plate = egui::Frame::NONE.fill(p.faint).corner_radius(radius::CARD).inner_margin(inset).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = space::S;
            if banner.busy {
                widgets::mark(ui, p, Mark::Running, row::SLOT);
            } else {
                let ink = if banner.glyph == icon::WARNING { p.needs } else { p.text2 };
                ux::status_glyph(ui, banner.glyph, ink, text::UI.line);
            }
            ui.vertical(|ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = space::XS;
                let prefix = format!("thread.banner.{}", banner.id);
                let buttons: Vec<_> = banner.buttons.iter().map(|button| {
                    let mut b = GroupButton::new(if button.primary { Primary } else { Quiet }, &button.label, None);
                    b.enabled = button.enabled;
                    if button.action == BannerAction::TakeOver {
                        b.id = Some(egui::Id::unique(TAKE_OVER_BUTTON));
                    }
                    b
                }).collect();
                let body = |ui: &mut egui::Ui| {
                    let response = crate::cards::role_label(ui, &banner.body, text::UI, p.text);
                    crate::ux_side::record_visible(ui, format!("{prefix}.body"), crate::anchors::Anchor {
                        visual: response.rect, hit: None, text: Some(response.rect),
                    });
                };
                let mut decisions = |ui: &mut egui::Ui| {
                    for (i, resp) in ux::action_group(ui, p, &buttons, None, None).decisions {
                        let b = &banner.buttons[i];
                        crate::ux_side::record_visible(ui, format!("{prefix}.{}", b.id), crate::anchors::Anchor {
                            visual: resp.rect, hit: b.enabled.then_some(resp.rect), text: None,
                        });
                        if let Some(tip) = &b.tip {
                            let description = banner.caption.as_deref().unwrap_or(tip);
                            ui.ctx().accesskit_node_builder(resp.id, |node| node.set_description(description));
                        }
                        if resp.clicked() {
                            actions.push(match &b.action {
                                BannerAction::TakeOver => Action::TakeOver(key.clone()),
                                BannerAction::Fork => Action::OpenFork(key.clone()),
                                BannerAction::OpenParent { target, thread } => Action::Open(ThreadKey::new(target.clone(), thread.clone())),
                                BannerAction::UpdateDaemon(target) => Action::UpdateDaemon(target.clone()),
                            });
                        }
                        if let Some(tip) = &b.tip {
                            resp.on_hover_text(tip);
                        }
                    }
                };
                let inline = hird_core::shell_layout::short_view(ui.ctx().content_rect().height())
                    && banner.caption.is_none() && buttons.len() == 1
                    && crate::ux_side::width(ui, &banner.body, ux::font(text::UI))
                        + space::S + ux::button_size(ui, &buttons[0].text).x <= ui.available_width();
                if inline {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = space::S;
                        body(ui);
                        decisions(ui);
                    });
                } else {
                    body(ui);
                    if let Some(caption) = &banner.caption {
                        let line = ui.horizontal_top(|ui| {
                            ui.spacing_mut().item_spacing.x = space::S;
                            if banner.caption_failed {
                                ux::status_glyph(ui, banner.glyph, p.failed, text::CAPTION.line);
                            }
                            crate::cards::role_label(ui, caption, text::CAPTION, p.text2)
                        }).inner;
                        crate::ux_side::record_visible(ui, format!("{prefix}.caption"), crate::anchors::Anchor { visual: line.rect, hit: None, text: Some(line.rect) });
                    }
                    if !buttons.is_empty() {
                        ui.add_space(space::XS);
                        decisions(ui);
                    }
                }
            });
        });
    });
    crate::ux_side::record_visible(ui, format!("thread.banner.{}", banner.id), crate::anchors::Anchor { visual: plate.response.rect, hit: None, text: None });
}

/// The banner's **Take over** button (D140), by a stable id.
pub(crate) const TAKE_OVER_BUTTON: &str = "thread-take-over";

pub(crate) fn link_part(ui: &mut egui::Ui, p: &Palette, title: &str, key: Option<&ThreadKey>, actions: &mut Vec<Action>) {
    match key {
        Some(k) => {
            let link = crate::ux::quiet_link(ui, p, title, hird_core::design::text::CAPTION.size);
            crate::ux_side::record_visible(ui, format!("thread.parent.{k}"), crate::ux::Painted::same(link.rect));
            if link.clicked() {
                actions.push(Action::Open(k.clone()));
            }
        }
        None => {
            ui.label(egui::RichText::new(title).font(theme::ui(size::SMALL)).color(p.text));
        }
    }
}

#[derive(Clone)]
struct OpeningRunPin {
    thread: ThreadKey,
    item: hird_protocol::ItemId,
    part: usize,
    offset: f32,
}

#[derive(Clone)]
struct OpeningRunRow {
    item: hird_protocol::ItemId,
    part: usize,
    rect: Rect,
}

fn opening_run_rows_id() -> egui::Id {
    egui::Id::unique("transcript-opening-run-rows")
}

/// Collect only the files of open summaries. A run can also contain commands,
/// thoughts and other tools that belong in their original place.
fn group_turn_diffs(blocks: Vec<Block>) -> Vec<Block> {
    let open: std::collections::HashSet<_> = blocks.iter().filter_map(|block| match block {
        Block::TurnChanges { items, expanded: true, .. } => Some(items),
        _ => None,
    }).flatten().cloned().collect();
    if open.is_empty() {
        return blocks;
    }
    let mut result = Vec::with_capacity(blocks.len());
    let mut files = Vec::new();
    for block in blocks {
        match block {
            Block::Run { mut lines } => {
                files.extend(lines.extract_if(.., |l| l.diff.is_some() && open.contains(&l.id)));
                if !lines.is_empty() {
                    result.push(Block::Run { lines });
                }
            }
            Block::TurnChanges { expanded: true, .. } => {
                result.push(block);
                result.push(Block::Run { lines: std::mem::take(&mut files) });
            }
            _ => result.push(block),
        }
    }
    result
}

/// The review occupies the last selection slots of the turn, in display order.
fn review_start(blocks: &[Block], i: usize, t: &Transcript) -> Option<Unit> {
    let summary = blocks.get(i.checked_sub(1)?)?;
    let Block::TurnChanges { expanded: true, .. } = summary else { return None };
    let mut unit = block_unit(summary, t);
    unit.sub += 1;
    Some(unit)
}

fn line_unit(first: Unit, n: usize, line: &ActivityLine) -> Unit {
    // Normal runs start at their first item's sub-index zero. Grouped diffs
    // follow the summary in consecutive slots on the last item of the turn.
    if first.sub == 0 {
        Unit::new(line.index, line.diff.map_or(0, |d| d.file))
    } else {
        Unit::new(first.item, first.sub + n)
    }
}

fn grouped_file_units(blocks: &[Block], t: &Transcript) -> Vec<(Unit, Unit)> {
    let mut files = Vec::new();
    for (i, block) in blocks.iter().enumerate() {
        if let Block::Run { lines } = block
            && let Some(start) = review_start(blocks, i, t)
        {
            for (n, line) in lines.iter().enumerate() {
                let source = Unit::new(line.index, line.diff.expect("grouped file").file);
                files.push((source, line_unit(start, n, line)));
            }
        }
    }
    files
}

fn file_summary_id(key: &ThreadKey) -> egui::Id {
    egui::Id::unique(("transcript-file-summary", key.to_string()))
}

fn sticky_collapse_id(key: &ThreadKey) -> egui::Id {
    egui::Id::unique(("transcript-sticky-collapse", key.to_string()))
}

/// Which block this is, whatever it says now: its kind and the item it starts at. A block
/// keeps this while its item streams, so its last measured height places it until it is
/// measured again (D152).
fn block_ident(b: &Block, t: &Transcript) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    std::mem::discriminant(b).hash(&mut h);
    // A sent message is known by its op id, so its own item takes over the echo's measured
    // height when it replaces it (D165).
    let id = |i: usize, h: &mut std::collections::hash_map::DefaultHasher| match t.items().get(i).map(|x| (&x.id, &x.body)) {
        Some((_, ItemBody::UserMessage(hird_protocol::UserMessageItem { op_id: Some(op), .. }))) => ("op", op.as_str()).hash(h),
        other => other.map(|(id, _)| id).hash(h),
    };
    match b {
        Block::User { index } | Block::Task { index } | Block::Prose { index } | Block::Card { index } | Block::Wake { index } | Block::Handoff { index } | Block::Compaction { index, .. } => id(*index, &mut h),
        Block::Run { lines } => {
            if let Some(l) = lines.first() {
                l.id.hash(&mut h);
                l.diff.map(|d| d.file).hash(&mut h);
            }
        }
        Block::Copy { worker, item } => (worker, item).hash(&mut h),
        Block::Folded { first, .. } => first.hash(&mut h),
        Block::TurnChanges { turn, .. } => turn.hash(&mut h),
        Block::Worked { turn, .. } => turn.hash(&mut h),
    }
    h.finish()
}

fn opening_anchor_target(bl: &[Block], t: &Transcript, item: &hird_protocol::ItemId, offset: f32) -> Option<(usize, f32)> {
    let index = t.index_of(item)?;
    let turn = &t.items()[index].turn_id;
    let visible = bl.iter().position(|b| match b {
        Block::Folded { first, last_index, .. } => t.index_of(first)
            .is_some_and(|first| (first..=*last_index).contains(&index)),
        _ => block_items(b).contains(&index),
    });
    visible.map(|i| (i, offset)).or_else(|| {
        bl.iter().position(|b| matches!(b, Block::Worked { turn: id, .. } if id == turn)).map(|i| (i, 0.0))
    })
}

fn block_items(b: &Block) -> Vec<usize> {
    match b {
        Block::User { index } | Block::Task { index } | Block::Prose { index } | Block::Card { index } | Block::Wake { index } | Block::Handoff { index } | Block::Compaction { index, .. } => vec![*index],
        Block::Run { lines } => lines.iter().map(|l| l.index).collect(),
        Block::Copy { .. } | Block::Folded { .. } | Block::TurnChanges { .. } | Block::Worked { .. } => vec![],
    }
}

/// The unit a block's text belongs to, in reading order.
fn block_unit(b: &Block, t: &Transcript) -> Unit {
    match b {
        Block::User { index } | Block::Task { index } | Block::Prose { index } | Block::Card { index } | Block::Wake { index } | Block::Handoff { index } | Block::Compaction { index, .. } => Unit::new(*index, 0),
        Block::Run { lines } => lines.first().map_or(Unit::new(0, 0), |l| Unit::new(l.index, l.diff.map_or(0, |d| d.file))),
        Block::Copy { .. } => Unit::new(t.items().len(), 0),
        Block::Folded { first, .. } => Unit::new(t.index_of(first).unwrap_or(0), 0),
        Block::TurnChanges { turn, totals, .. } => Unit::new(t.items().iter().rposition(|i| &i.turn_id == turn).unwrap_or(0), Unit::END_OF_TURN - totals.files),
        // Right after the turn's prompt; the line itself is not selectable text.
        Block::Worked { turn, .. } => Unit::new(t.items().iter().position(|i| &i.turn_id == turn).unwrap_or(0), Unit::END_OF_TURN - 1),
    }
}

/// The raw text of a message item ("Copy message"), or `None` for other items.
fn message_text(item: &hird_protocol::Item) -> Option<String> {
    match &item.body {
        ItemBody::UserMessage(u) => Some(hird_core::message::copy_text(u)),
        ItemBody::AgentMessage(a) => Some(a.text.clone()),
        ItemBody::MeshReceived(r) => Some(r.message.text.clone()),
        ItemBody::MeshSent(s) => Some(s.message.text.clone()),
        _ => None,
    }
}

/// The text of an item's units as the transcript shows them, from the data alone: what a
/// selection copies for units that were never drawn (scrolled out of view, or skipped over).
fn item_units(blocks: &[Block], t: &Transcript, index: usize) -> Vec<(Unit, Vec<String>)> {
    let Some(item) = t.items().get(index) else { return Vec::new() };
    let md = |text: &str| {
        let parsed = markdown::parse(text);
        let refs: Vec<&markdown::Block> = parsed.iter().collect();
        markdown::plain_parts(&refs)
    };
    let mut out = Vec::new();
    for (i, b) in blocks.iter().enumerate() {
        match b {
            // What the user typed keeps its line breaks (D157), as it is drawn.
            Block::User { index: i } if *i == index && let Some(cb) = hird_core::shell_block::block(t, index) => {
                let f = hird_core::shell_block::fold(&cb.output, false);
                out.push((Unit::new(index, 0), [cb.command.clone(), f.shown.to_owned()].into_iter().filter(|s| !s.is_empty()).collect()));
            }
            Block::User { index: i } if *i == index => {
                let parsed = markdown::parse_typed(&message_text(item).unwrap_or_default());
                out.push((Unit::new(index, 0), markdown::plain_parts(&parsed.iter().collect::<Vec<_>>())));
            }
            Block::Prose { index: i } | Block::Task { index: i } if *i == index => {
                out.push((Unit::new(index, 0), md(&message_text(item).unwrap_or_default())));
            }
            Block::Handoff { index: i } if *i == index => {
                if let ItemBody::Handoff(h) = &item.body {
                    out.push((Unit::new(index, 0), md(h.transcript.as_deref().unwrap_or(""))));
                }
            }
            Block::Card { index: i } if *i == index => {
                let text = match &item.body {
                    ItemBody::Request(r) => match &r.body {
                        hird_protocol::RequestBody::Approval(a) => [Some(a.title.clone()), a.command.clone()].into_iter().flatten().collect::<Vec<_>>(),
                        _ => vec![item.kind().to_owned()],
                    },
                    ItemBody::Notice(n) => vec![n.text.clone()],
                    _ => Vec::new(),
                };
                out.push((Unit::new(index, 0), text));
            }
            Block::Compaction { index: i, summary } if *i == index => {
                if let Some((label, _, _)) = hird_core::activity::compaction(item) {
                    let mut parts = vec![label.to_owned()];
                    if let Some(line) = summary {
                        parts.push(line.text.clone());
                        if line.expanded && let ItemBody::Notice(notice) = &item.body
                            && let Some(detail) = hird_core::activity::notice_detail(notice)
                        {
                            parts.push(bounded(detail));
                        }
                    }
                    out.push((Unit::new(index, 0), parts));
                }
            }
            Block::Run { lines } => {
                let first = review_start(blocks, i, t).unwrap_or_else(|| block_unit(b, t));
                for (n, l) in lines.iter().enumerate() {
                    let unit = line_unit(first, n, l);
                    if unit.item != index { continue; }
                    let mut text = l.text.clone();
                    if let Some(d) = l.diff {
                        let (a, r) = hird_core::diff::counts(d.added, d.removed);
                        text = format!("{text}  {a} {r}");
                    }
                    // A thought is its words alone (no title line).
                    let parts = match thought_text(item).filter(|_| l.mark == LineMark::Thought) {
                        Some(thought) => md(thought),
                        None => vec![text],
                    };
                    out.push((unit, parts));
                }
            }
            Block::Folded { first, text, .. } if t.index_of(first) == Some(index) => out.push((Unit::new(index, 0), vec![text.clone()])),
            Block::TurnChanges { turn, totals, .. } if t.items().iter().rposition(|i| &i.turn_id == turn) == Some(index) => {
                let (a, r) = hird_core::diff::counts(totals.added, totals.removed);
                out.push((block_unit(b, t), vec![format!("{}  {a} {r}", totals.text())]));
            }
            _ => {}
        }
    }
    out
}

/// What a guess at a block's height needs from this pass's layout.
struct Metrics {
    width: f32,
    /// Points per character of prose, on average.
    char_w: f32,
    gap: f32,
}

impl Metrics {
    fn of(ui: &egui::Ui, width: f32) -> Self {
        const SAMPLE: &str = "The quick brown fox jumps over the lazy dog, then reads the file again.";
        let w = ui.fonts_mut(|f| f.layout_no_wrap(SAMPLE.to_owned(), theme::ui(size::PROSE), egui::Color32::WHITE).size().x);
        #[allow(clippy::cast_precision_loss, reason = "a short sample")]
        let char_w = w / SAMPLE.len() as f32;
        Self { width, char_w, gap: ui.spacing().item_spacing.y }
    }
}

/// A block's height before it is first drawn (D163, P251): from what it holds, at the
/// column's width, so the content's height and the scroll bar are near the truth. Kept per
/// block until its item or the width changes, so a long thread is not read again each frame.
fn guess(cache: &mut std::collections::HashMap<u64, (u64, f32, f32)>, ident: u64, b: &Block, t: &Transcript, m: &Metrics, flat: bool) -> f32 {
    #[allow(clippy::cast_precision_loss, reason = "a block's line count")]
    let lines = |n: usize| n as f32;
    let index = match b {
        Block::Run { lines: run } => {
            let mut height = lines(run.len()) * hird_core::design::row::ACTIVITY;
            for line in run.iter().filter(|line| !flat && line.expanded && line.mark == LineMark::Thought) {
                let Some(thought) = thought_text(&t.items()[line.index]) else { continue };
                let rev = t.item_rev(line.index);
                let mut thought_id = std::collections::hash_map::DefaultHasher::new();
                ("thought", &line.id).hash(&mut thought_id);
                let entry = cache.entry(thought_id.finish()).or_default();
                if entry.0 != rev || (entry.1 - m.width).abs() >= 0.5 {
                    let body = markdown::guess_height(thought, m.width - 30.0, m.char_w, size::PROSE, m.gap);
                    // The thought's words replace its row (no title line).
                    *entry = (rev, m.width, body + 8.0 - hird_core::design::row::ACTIVITY);
                }
                height += entry.2;
            }
            return height;
        }
        Block::Folded { .. } | Block::TurnChanges { .. } | Block::Worked { .. } => return hird_core::design::row::ACTIVITY,
        Block::Copy { .. } => return 60.0,
        Block::Wake { index } => {
            #[allow(clippy::cast_precision_loss, reason = "at most DETAIL_LINES lines")]
            let lines = hird_core::wake::run_details(&t.items()[*index]).len() as f32;
            return hird_core::wake::TRANSCRIPT_HEIGHT + lines * hird_core::wake::DETAIL_LINE;
        }
        Block::Compaction { summary, .. } => return hird_core::design::row::TWO
            + summary.as_ref().map_or(0.0, |_| hird_core::design::row::ACTIVITY),
        _ if flat => return 60.0,
        Block::User { index } | Block::Task { index } | Block::Prose { index } | Block::Handoff { index } | Block::Card { index } => *index,
    };
    let rev = t.item_rev(index);
    if let Some((r, w, h)) = cache.get(&ident)
        && *r == rev
        && (*w - m.width).abs() < 0.5
    {
        return *h;
    }
    let Some(item) = t.items().get(index) else { return 60.0 };
    let text = |w: f32, s: &str| markdown::guess_height(s, w, m.char_w, size::PROSE, m.gap);
    let h = match (b, &item.body) {
        (Block::User { index }, _) if let Some(cb) = hird_core::shell_block::block(t, *index) => {
            let f = hird_core::shell_block::fold(&cb.output, false);
            #[allow(clippy::cast_precision_loss, reason = "a few lines")]
            let rows = f.total - f.hidden;
            use hird_core::design::{control, row, space, text};
            control::HEIGHT + 2.0 * space::S + if f.total > 0 { space::XS + lines(rows) * text::MONO.line + if f.hidden > 0 { space::XS + row::ACTIVITY } else { 0.0 } } else { 0.0 }
        }
        (Block::User { .. }, _) => {
            // In its bubble (D155): its share of the column, less the bubble's margins.
            let margin = crate::messages::BUBBLE_MARGIN;
            let max = (m.width * crate::messages::BUBBLE_SHARE).max(m.width.min(240.0));
            text(max - f32::from(margin.left + margin.right), &message_text(item).unwrap_or_default()) + f32::from(margin.top + margin.bottom)
        }
        // "From …" above a frame.
        (Block::Task { .. }, _) => 24.0 + 20.0 + text(m.width - 28.0, &message_text(item).unwrap_or_default()),
        (Block::Handoff { .. }, ItemBody::Handoff(h)) => text(m.width, h.transcript.as_deref().unwrap_or("")) + 34.0,
        (Block::Card { .. }, ItemBody::ToolCall(tool)) if let Some(card) = &tool.workflow => {
            let rows = card.phases.iter().map(|phase| phase.agents.len() + 1).sum::<usize>();
            let guess_text = |s: &str| text(m.width - 28.0, s);
            60.0 + lines(rows) * 21.0
                + card.description.as_deref().map_or(0.0, guess_text)
                + card.result.as_deref().map_or(0.0, guess_text)
        }
        (Block::Card { .. }, _) => 60.0,
        _ => text(m.width, &message_text(item).unwrap_or_default()),
    };
    cache.insert(ident, (rev, m.width, h));
    h
}

/// Tests only: how one pass laid the transcript out.
#[cfg(test)]
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Geom {
    /// The scroll offset the pass drew with, and the one it ended with.
    pub drawn_offset: f32,
    pub offset: f32,
    pub content: f32,
    pub view: f32,
    /// The bottom of the last block on screen.
    pub last_bottom: Option<f32>,
    /// Items whose block was drawn, and those placed at a guessed height (not measured as
    /// they are now).
    pub drawn: Vec<usize>,
    pub estimated: Vec<usize>,
    /// Each drawn block's identity and its top relative to the top of the view.
    pub placed: Vec<(u64, f32)>,
    /// Blocks measured for the first time: the height guessed for each, and the one drawn.
    pub guessed: Vec<(f32, f32)>,
}

/// The chat pane's opening state (`docs/07-ui.md` § Opening a conversation): a block
/// centred in the pane and the chat column — the status line (with the spinner once it is
/// due), the explanation beneath it, and **Try again** after a failure. Same as Android.
#[allow(clippy::too_many_arguments)]
fn opening_status(
    ui: &mut egui::Ui, app: &HirdApp, p: &Palette, title: &str, detail: Option<&str>, failed: bool, spinner: bool,
    retry: impl FnOnce(&mut egui::Ui, &mut Vec<Action>), actions: &mut Vec<Action>,
) {
    use hird_core::design::{space, text};
    const SPINNER: f32 = 16.0;
    let room = ui.available_rect_before_wrap();
    let column = column_with(room, app.ui.chat_width, app.ui.chat_alignment, column_margin(ui.ctx()));
    let wrap = (column.width() - 2.0 * space::L).max(SPINNER);
    let title_text = egui::RichText::new(title).font(theme::ui(text::UI.size)).color(if failed { p.failed } else { p.text });
    let title_galley = egui::WidgetText::from(title_text.clone())
        .into_galley(ui, Some(egui::TextWrapMode::Wrap), wrap - if spinner { SPINNER + space::S } else { 0.0 }, egui::FontSelection::Default);
    let detail_galley = detail.filter(|d| !d.is_empty()).map(|d| {
        egui::WidgetText::from(widgets::secondary(d, p)).into_galley(ui, Some(egui::TextWrapMode::Wrap), wrap, egui::FontSelection::Default)
    });
    let row_height = title_galley.size().y.max(text::UI.line).max(if spinner { SPINNER } else { 0.0 });
    let height = row_height
        + detail_galley.as_ref().map_or(0.0, |g| space::XS + g.size().y)
        + if failed { space::XS + text::UI.line } else { 0.0 };
    // Optical centre: a little above the middle of the pane, like a dialog.
    let top = (room.center().y - height / 2.0 - space::XL).max(room.top());
    let block = Rect::from_min_size(pos2(column.left(), top), vec2(column.width(), height));
    ui.scope_builder(UiBuilder::new().max_rect(block).layout(egui::Layout::top_down(egui::Align::Center)), |ui| {
        ui.spacing_mut().item_spacing.y = space::XS;
        let row_width = title_galley.size().x + if spinner { SPINNER + space::S } else { 0.0 };
        ui.allocate_ui_with_layout(vec2(row_width, row_height), egui::Layout::left_to_right(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = space::S;
            if spinner {
                ui.add(egui::Spinner::new().size(SPINNER).color(p.text2));
            }
            ui.add(egui::Label::new(title_galley).selectable(false));
        });
        if let Some(g) = detail_galley {
            ui.add(egui::Label::new(g).selectable(false));
        }
        if failed { retry(ui, actions); }
    });
}

pub(crate) fn transcript(ui: &mut egui::Ui, app: &mut HirdApp, map: &AttentionMap, key: &ThreadKey, now: i64, actions: &mut Vec<Action>) {
    let p = app.p;
    // "Open in …" for this transcript's links (P747), before the state is borrowed.
    let link_open = crate::preview_ui::link_open_rows(app, key, "https://", true);
    let state = &app.client.state;
    use hird_core::transcript::HistoryStatus;
    let t = state.transcripts.get(key);
    let has_messages = t.is_some_and(|t| !t.items().is_empty() || !t.pending().is_empty());
    let status = app.client.history_status(key);
    let spinner_id = ui.scope_id().with("opening-transcript");
    let retry = |ui: &mut egui::Ui, actions: &mut Vec<Action>| {
        let response = crate::ux::quiet_link(ui, &p, "Try again", hird_core::design::text::UI.size);
        if response.clicked() { actions.push(Action::RetryHistory(key.clone())); }
    };
    if status != HistoryStatus::Opening {
        ui.data_mut(|d| d.remove::<(ThreadKey, f64)>(spinner_id));
    }
    if !has_messages {
        let content = match status {
            HistoryStatus::Opening | HistoryStatus::Syncing => Some(("Loading conversation…", Some("Fetching the latest messages."), false)),
            HistoryStatus::Offline(reason) | HistoryStatus::Failed(reason) =>
                Some(("Could not load conversation", Some(reason), true)),
            HistoryStatus::Ready if crate::artifacts::cards(state, key, &app.ui.dismissed_artifacts).is_empty() =>
                Some(("No messages yet", None, false)),
            HistoryStatus::Ready => None,
        };
        if let Some((title, detail, can_retry)) = content {
            let show_spinner = if status == HistoryStatus::Opening {
                let time = ui.input(|i| i.time);
                let began = ui.data_mut(|d| {
                    if let Some((previous, start)) = d.get_temp::<(ThreadKey, f64)>(spinner_id) && previous == *key {
                        return start;
                    }
                    d.insert_temp(spinner_id, (key.clone(), time));
                    time
                });
                let remaining = (0.2 - (time - began)).max(0.0);
                if remaining > 0.0 {
                    ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(remaining));
                }
                remaining == 0.0
            } else { false };
            opening_status(ui, app, &p, title, detail, can_retry, show_spinner, |ui, actions| retry(ui, actions), actions);
            return;
        }
    } else {
        match status {
            HistoryStatus::Syncing => { ui.label(widgets::secondary("Syncing…", &p)); }
            HistoryStatus::Offline(reason) | HistoryStatus::Failed(reason) => {
                ui.horizontal_wrapped(|ui| {
                    ui.label(widgets::secondary(format!("Showing saved messages. {reason}"), &p));
                    retry(ui, actions);
                });
            }
            _ => {}
        }
    }
    let Some(t) = t else { return };
    let preview = state.selected_thread().is_some_and(|owner| app.ui.dock_preview.target(owner) == Some(key));
    let bl = blocks(state, map, key, &app.ui.expansion);
    // Finished turns fold into "Worked for …" and their final message (D156).
    let focus = state.focus_item.as_ref().filter(|(k, _)| k == key).map(|(_, id)| id);
    let (bl, step_counts) = hird_core::turns::collapse_with_step_counts(t, key, &bl, &app.ui.worked, &app.ui.expansion, focus);
    let bl = hird_core::copies::with_copies(state, key, bl);
    let bl = hird_core::activity::with_open_run_headers(state, map, key, &app.ui.expansion, bl);
    let bl = group_turn_diffs(bl);
    if *DEBUG_LAYOUT {
        eprintln!("transcript rect {:?} avail {}", ui.max_rect(), ui.available_width());
    }
    let column = column_with(ui.available_rect_before_wrap(), app.ui.chat_width, app.ui.chat_alignment, column_margin(ui.ctx()));
    let width = column.width();
    let x0 = column.left();
    const GAP: f32 = hird_core::design::space::L;
    // Positions from measured heights. A block whose content changed since (a streaming
    // reply) keeps its last height until it is drawn and measured again, never a guess (D152);
    // only a block never drawn is guessed at.
    let opening_anchor_id = egui::Id::unique("transcript-opening-anchor");
    let opening_anchor = ui.ctx().data(|d| d.get_temp::<(ThreadKey, hird_protocol::ItemId)>(opening_anchor_id));
    let run_pin_id = egui::Id::unique("transcript-opening-run-pin");
    let run_pin = ui.ctx().data(|d| d.get_temp::<OpeningRunPin>(run_pin_id))
        .filter(|pin| &pin.thread == key);
    let mut remapped_run = None;
    let idents: Vec<u64> = bl.iter().map(|b| block_ident(b, t)).collect();
    let mut heights = Vec::with_capacity(bl.len());
    let mut tops = Vec::with_capacity(bl.len());
    // Keep the space under the header outside the scroll extent and its hit/paint clip.
    ui.add_space(hird_core::timeline::MARGIN);
    let opening_edge = t.has_opening_edge();
    let partial_head = t.partial_head_label();
    let head_height = if partial_head.is_some() { hird_core::design::row::ACTIVITY } else { 0.0 };
    let mut y = head_height;
    let metrics = Metrics::of(ui, width);
    for (i, b) in bl.iter().enumerate() {
        tops.push(y);
        let h = match app.ui.heights.get(&idents[i]) {
            Some(h) => *h,
            None => {
                // Tests only: the flat guesses of before (D163), to see that the view holds
                // still however wrong a guess is.
                #[cfg(test)]
                let flat = app.ui.flat_guesses;
                #[cfg(not(test))]
                let flat = false;
                guess(&mut app.ui.guesses, idents[i], b, t, &metrics, flat)
            }
        };
        heights.push(h);
        // The rhythm (spec-shell §4): the larger of the two rules, never their sum; a message
        // keeps a line under it for its time (D154) inside that space.
        // The last block keeps the gap and its time line both: the room under the newest line
        // is the same whatever it is (see `total`).
        y += h + match bl.get(i + 1) {
            Some(next) => rhythm(b, next).max(crate::messages::stamp_space(b)),
            // Scrolled to the end, the last item ends 16 above the composer (24 after a user
            // bubble) — its time line inside that room — and nothing else is reserved there.
            None => last_room(b),
        };
    }
    // The same room under the last block whatever it is, so the newest line does not move
    // when a message (with its time line, D154) gives way to an activity line.
    let cards = crate::artifacts::cards(state, key, &app.ui.dismissed_artifacts);
    let artifact_browser = !cards.is_empty() && app.browsers.reason(&app.client, Some(key)).is_none();
    // Keep waiting worker requests visible at the end (P354).
    let insertion = bl.iter().rposition(|b| !matches!(b, Block::Copy { .. })).map_or(0, |i| i + 1);
    let start = tops.get(insertion).copied().unwrap_or(y);
    let mut card_y = start;
    let card_tops: Vec<_> = cards.iter().map(|card| {
        let top = card_y;
        let hash = egui::Id::unique(card.id()).value();
        card_y += app.ui.heights.get(&hash).copied().unwrap_or(80.0) + GAP;
        (top, hash)
    }).collect();
    for top in &mut tops[insertion..] { *top += card_y - start; }
    let total = y + (card_y - start);
    // egui's bars are hidden: the transcript's scrollbar is painted below (spec-shell §1, the
    // 12 gutter at the region's right end, reserved always).
    use hird_core::design::{control, space};
    // Keep context above the jump control when navigating, but paint and hit-test the
    // transcript down to the composer. The control finds a clear spot over that view.
    let available = ui.available_height();
    if app.ui.focus_card.is_some() && ui.rect_contains_pointer(ui.available_rect_before_wrap())
        && ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::MouseWheel { delta, .. } if delta.y != 0.0)))
    {
        // The reader can move past the first action even while an opening request has
        // not yet finished scrolling that action into focus.
        app.ui.focus_card = None;
        app.ui.scroll_to = None;
    }
    if let Some(item) = &app.ui.scroll_to
        && app.ui.focus_card.as_ref().is_some_and(|card| card != item)
    {
        app.ui.focus_card = None;
    }
    if !preview && app.ui.scroll_end && app.ui.scroll_to.is_none()
        && let Some(item) = &app.ui.focus_card
    {
        app.ui.scroll_to = Some(item.clone());
    }
    let summary = ui.ctx().data_mut(|d| d.remove_temp::<hird_protocol::TurnId>(file_summary_id(key)));
    let summary_index = summary.as_ref().and_then(|id| bl.iter().position(|b|
        matches!(b, Block::TurnChanges { turn, .. } if turn == id)));
    let sticky_collapse = ui.ctx().data_mut(|d| d.remove_temp::<(u64, f32)>(sticky_collapse_id(key)));
    let sticky_collapse_target = sticky_collapse.and_then(|(ident, inset)| {
        idents.iter().position(|x| *x == ident).map(|i| (i, inset))
    });
    let jumping = summary_index.is_some() || sticky_collapse_target.is_some() || app.ui.scroll_to.is_some() || app.ui.timeline.go_to.is_some()
        || app.ui.timeline.force_inset.is_some() || app.ui.restore.is_some();
    let following_end = app.ui.scroll_end || app.ui.at_end.as_ref() == Some(key);
    let was_away = app.ui.away_from_end.as_ref().is_some_and(|(thread, _)| thread == key);
    let away = t.history_away || jumping || (!following_end && was_away);
    let band_height = hird_core::timeline::JUMP_BAND;
    let can_show_jump = available >= band_height + control::HEIGHT && (t.history_away || total > available);
    let jump_band = if !preview && can_show_jump && away {
        band_height
    } else {
        0.0
    };
    let viewport_height = (available - jump_band).max(0.0);
    // Rail events have already been diverted. A smoothing tail can still move this
    // scroll area after the reader starts browsing the rail, without new transcript input.
    let zoom_modifier = ui.ctx().options(|o| o.input_options.zoom_modifier);
    let fresh_transcript_wheel = ui.input(|i| i.events.iter().any(|event| matches!(
        event,
        egui::Event::MouseWheel { delta, modifiers, source, .. }
            if *delta != egui::Vec2::ZERO && !modifiers.matches_any(zoom_modifier)
                && *source != egui::MouseWheelSource::Momentum
    )));
    let mut sa = egui::ScrollArea::vertical()
        .id_salt(("transcript", key.to_string()))
        .max_height(available)
        .min_scrolled_height(0.0)
        .animated(false)
        .auto_shrink([false, false])
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
        .stick_to_bottom(!t.history_away && following_end && !jumping);
    let drag_id = egui::Id::unique(("transcript-scroll-drag", key.to_string()));
    // An item gone to, kept in place while the heights around it are measured.
    let mut pinned: Option<(hird_protocol::ItemId, usize, f32, f32)> = None;
    let mut jumped_to_end = false;
    let dragged_to = ui.ctx().data_mut(|d| d.remove_temp::<f32>(drag_id));
    let run_correction_id = run_pin_id.with(key);
    let run_correction = ui.ctx().data_mut(|d| d.remove_temp::<f32>(run_correction_id))
        .filter(|_| !jumping && !app.ui.scroll_end);
    let layout_changed = !preview && ui.ctx().data_mut(|d| {
        let id = egui::Id::unique("transcript-layout");
        let layout = (key.clone(), ui.max_rect(), width);
        let changed = d.get_temp::<(ThreadKey, Rect, f32)>(id).is_some_and(|prior| prior != layout);
        d.insert_temp(id, layout);
        changed
    });
    let mut repositioning = jumping || dragged_to.is_some() || run_correction.is_some() || app.ui.scroll_end || layout_changed;
    let forced_offset = app.ui.timeline.force_inset.as_ref().and_then(|anchor| {
        let item = t.index_of(&anchor.item)?;
        let block = bl.iter().position(|b| block_items(b).contains(&item))?;
        Some((tops[block] + anchor.offset).max(0.0))
    });
    if let Some(offset) = dragged_to.or(forced_offset).or(run_correction) {
        sa = sa.vertical_scroll_offset(offset).stick_to_bottom(false);
    } else if preview {
        sa = sa.vertical_scroll_offset((total - ui.available_height()).max(0.0));
    } else if let Some(i) = summary_index {
        app.ui.scroll_end = false;
        sa = sa.vertical_scroll_offset(tops[i].min((total - available).max(0.0))).stick_to_bottom(false);
    } else if let Some((i, inset)) = sticky_collapse_target {
        app.ui.scroll_end = false;
        sa = sa.vertical_scroll_offset((tops[i] + inset).clamp(0.0, (total - available).max(0.0))).stick_to_bottom(false);
    } else if let Some(a) = app.ui.restore.take() {
        // Back or forward: the same lines the user was reading, even if items arrived since.
        app.ui.scroll_end = false;
        app.ui.scroll_to = None;
        if let Some(i) = t.index_of(&a.item)
            && let Some(bi) = bl.iter().position(|b| block_items(b).contains(&i))
                .or_else(|| bl.iter().position(|b| block_unit(b, t).item >= i))
        {
            sa = sa.vertical_scroll_offset((tops[bi] + a.offset).max(0.0));
        }
    } else if let Some(item) = app.ui.timeline.go_to.take() {
        // A dash of the timeline, or Go to previous / next message (D153).
        if let Some(i) = t.index_of(&item)
            && let Some(bi) = bl.iter().position(|b| block_items(b).contains(&i))
        {
            app.ui.scroll_end = false;
            // Not stuck to the bottom this frame, or the view would be pulled back there.
            sa = sa.vertical_scroll_offset(hird_core::timeline::scroll_target(tops[bi])).stick_to_bottom(false);
            // Heights measured around it may still move it: aim again for a few frames.
            app.ui.timeline.settle = Some((item.clone(), app.ui.timeline.settle.as_ref().filter(|(s, _)| *s == item).map_or(4, |(_, n)| *n)));
        } else if !t.is_loaded() {
            // Older history is still arriving: go there once it has.
            app.ui.timeline.go_to = Some(item);
        }
    } else if let Some(item) = app.ui.scroll_to.take() {
        if let Some(bi) = bl.iter().position(|b| match b {
            Block::Copy { worker, item: source } => hird_core::copies::copy_id(worker, source) == item,
            _ => t.index_of(&item).is_some_and(|i| block_items(b).contains(&i)),
        }) {
            // Its own row's top ITEM_MARGIN below the view's top, not its block's: an item
            // inside a run of tool lines sits below the run's top by as much as was measured
            // when it was last drawn. The bottom does not pull it away.
            let inner = ui.ctx().data(|d| d.get_temp::<(hird_protocol::ItemId, f32)>(pin_inner_id(key))).filter(|(i, _)| *i == item).map_or(0.0, |(_, y)| y);
            // Clamped to the extent here, not by egui, which would spring back from beyond it.
            app.ui.scroll_end = false;
            let target = tops[bi] + inner;
            let aimed = if matches!(bl[bi], Block::Card { .. } | Block::Copy { .. }) {
                // Preserve the usual context when the whole card fits with it. Larger cards
                // use more of the viewport, leaving the rest reachable with the scrollbar.
                let leading = (viewport_height - heights[bi]).clamp(0.0, hird_core::timeline::ITEM_MARGIN);
                (target - leading).max(0.0)
            } else {
                hird_core::timeline::item_target(target)
            };
            let aim = aimed.min((total - available).max(0.0));
            sa = sa.vertical_scroll_offset(aim).stick_to_bottom(false);
            ui.ctx().data_mut(|d| d.insert_temp(pin_watch_id(), item.clone()));
            pinned = Some((item, bi, inner, aim));
        } else if !t.is_loaded() || t.loading_older {
            app.ui.scroll_to = Some(item);
        }
    } else {
        // At the end, the pass starts at the end of this layout (D152): egui's stick-to-bottom
        // only moves the offset when a pass ends, so content that grew would be drawn one pass
        // late, below the view. A jump to the end goes to the end itself, not past it.
        let was_at_end = app.ui.at_end.as_ref() == Some(key);
        jumped_to_end = t.is_loaded() && std::mem::take(&mut app.ui.scroll_end);
        if jumped_to_end || was_at_end {
            sa = sa.vertical_scroll_offset((total - available).max(0.0));
        } else if let Some((_, id, off)) = app.ui.scroll_anchor.as_ref().filter(|(k, ..)| k == key)
        {
            let exact = idents.iter().position(|x| x == id).map(|i| (i, *off));
            let reshaped = || {
                let (_, item) = opening_anchor.as_ref().filter(|(thread, _)| thread == key)?;
                opening_anchor_target(&bl, t, item, *off)
            };

            // Scrolled up: the block that was at the top of the view stays where it was on
            // screen (D163). Blocks above it measured since moved it in this layout; the
            // offset moves by as much, so the content does not jump under a still offset and
            // a wheel notch moves it by a notch, however wrong a guessed height was.
            let target = exact.or_else(|| {
                if let Some((i, pin)) = run_pin.as_ref().and_then(|pin| {
                    bl.iter().position(|b| matches!(b, Block::Run { lines } if lines.iter().any(|line|
                        line.id == pin.item && line.diff.map_or(0, |diff| diff.file) == pin.part)))
                        .map(|i| (i, pin))
                }) {
                    // Measure the new in-run prefix before restoring the same row and inset.
                    remapped_run = Some(pin);
                    Some((i, *off))
                } else {
                    reshaped()
                }
            });
            if let Some((i, inset)) = target {
                let offset = (tops[i] + inset).max(0.0);
                // Cancel an elastic return to the previous layout's offset.
                repositioning |= remapped_run.is_some() || app.ui.timeline.last.as_ref().is_some_and(|(thread, _, top)| {
                    thread == key && (offset - top).abs() > 0.5
                });
                sa = sa.vertical_scroll_offset(offset);
                if remapped_run.is_some() {
                    sa = sa.stick_to_bottom(false);
                }
            }
        }
    }
    let mut changed = false;
    let mut actions_local = Vec::new();
    let original_selection = preview.then(|| std::mem::take(&mut app.ui.textsel));
    app.ui.textsel.begin(key);
    app.ui.textsel.group_files(grouped_file_units(&bl, t));
    if !preview {
        app.ui.textsel.worktree_links = crate::file_pane::FileLinkContext::for_thread(&app.client, key);
        app.ui.textsel.link_open = link_open;
    }
    let mut area = ui.max_rect();
    let mut rail_area = area;
    let mut reading = None;
    #[cfg(test)]
    let mut geom = Geom::default();
    crate::anchors::forget(ui.ctx(), "transcript.");
    // The viewport's top as the scroll area takes it, before egui rounds the content's
    // translation to the pixel grid (see `origin` below).
    let viewport_top = ui.available_rect_before_wrap().top();
    let kinetic = ui.spacing().scroll.kinetic;
    if repositioning {
        // The scroll area may remember the previous layout's bounds and start an
        // elastic return toward them. Apply the anchored offset without that velocity
        // when the layout changes or navigation specifies a new position.
        ui.spacing_mut().scroll.kinetic.rubber_band = false;
        ui.spacing_mut().scroll.kinetic.decay_time = 0.0;
    }
    let measure_run_rows = !preview && (opening_edge || run_pin.is_some());
    if measure_run_rows {
        ui.ctx().data_mut(|d| d.insert_temp(opening_run_rows_id(), Vec::<OpeningRunRow>::new()));
    }
    let mut opening_run_rows = Vec::new();
    let mut drawn_view_top = 0.0;
    let open_groups = hird_core::turns::open_groups(&bl, t);
    let mut sticky_covered = viewport_top;
    let mut sticky_rects: Vec<Rect> = Vec::new();
    let mut collapsed_sticky: Option<(u64, f32)> = None;
    let out = sa.show_viewport(ui, |ui, view| {
        drawn_view_top = view.top();
        if let Some(scroll) = ui.stack().iter().find(|stack| stack.kind() == Some(egui::UiKind::ScrollArea)) {
            ui.data_mut(|d| d.insert_temp(transcript_scroll_id(), scroll.scope_id));
        }
        #[cfg(test)]
        {
            geom.drawn_offset = view.top();
        }
        ui.set_height(total);
        let clip = ui.clip_rect();
        // The rail and transcript keep their full extent as the jump control appears.
        rail_area = clip;
        area = clip;
        if jump_band > 0.0 {
            ui.data_mut(|data| data.insert_temp(jump_targets_id(), Some(JumpTargets {
                band: clip.with_min_y(clip.bottom() - jump_band),
                layer: ui.layer_id(),
                hits: Vec::new(),
            })));
        }
        // Row plates may outdent into the side margins. Their paint and interactions stop
        // at the timeline rail on the left and the scroll track on the right.
        let right_inset = if column_margin(ui.ctx()) == hird_core::design::shell::PILL_GUTTER {
            hird_core::design::shell::PILL_GUTTER
        } else {
            hird_core::design::scroll::GUTTER
        };
        let safe = area.with_min_x((area.left() + hird_core::timeline::COLUMN).min(x0))
            .with_max_x((area.right() - right_inset).max(column.right()));
        // Blocks are placed in the same unrounded space as the offset the anchor (D163) sets:
        // the content ui's own top is `viewport_top - offset` rounded to a pixel, and a
        // fractional correction of the offset could round it a whole pixel the other way,
        // stepping the content against the wheel.
        let origin = viewport_top - view.top();
        // A failed turn pins only its **Worked for** line; its error scrolls with the content.
        let header_heights: std::borrow::Cow<'_, [f32]> = if open_groups.iter().any(|g| pins_header_only(&bl[g.header])) {
            let mut h = heights.to_vec();
            for g in &open_groups {
                if pins_header_only(&bl[g.header]) {
                    h[g.header] = hird_core::design::row::ACTIVITY;
                }
            }
            std::borrow::Cow::Owned(h)
        } else {
            std::borrow::Cow::Borrowed(&heights[..])
        };
        let sticky = hird_core::turns::sticky_headers(&open_groups, &tops, &header_heights, view.top());
        let covered = sticky.iter().flatten()
            .map(|s| (origin + s.top + s.height).max((origin + s.clip_top).max(safe.top())))
            .fold(safe.top(), f32::max);
        sticky_covered = covered;
        ui.set_clip_rect(safe.with_min_y(covered));
        if let Some(label) = partial_head.filter(|_| view.top() < head_height) {
            let rect = Rect::from_min_size(pos2(x0, origin), vec2(width, head_height));
            let response = ui.put(rect, egui::Label::new(egui::RichText::new(label).weak()).selectable(false));
            crate::anchors::record_visible(ui.ctx(), ui.clip_rect(), "transcript.partial-head",
                crate::anchors::Anchor { visual: response.rect, hit: None, text: Some(response.rect) });
        }
        for (i, b) in bl.iter().enumerate() {
            // The sticky overlay owns the header while it is pinned at the top of the view,
            // so one widget keeps keyboard focus and hover state through the transition.
            if sticky.iter().flatten().any(|s| s.header == i) {
                // A pinned failed turn leaves its error in the flow, under where its line was.
                if let Block::Worked { error: Some(e), .. } = b {
                    let at = Rect::from_min_size(pos2(x0, origin + tops[i] + hird_core::design::row::ACTIVITY), vec2(width, (heights[i] - hird_core::design::row::ACTIVITY).max(1.0)));
                    ui.scope_builder(UiBuilder::new().max_rect(at).id_salt(("worked-error", idents[i])), |ui| {
                        ui.set_width(width);
                        crate::messages::worked_error(ui, &p, e);
                    });
                }
                continue;
            }
            let top = tops[i];
            let est = heights[i];
            if top + est < view.top() - 300.0 || top > view.bottom() + 300.0 {
                continue;
            }
            let folded_parent = open_groups.iter().find_map(|g| {
                (g.end == i).then(|| match &bl[g.header] {
                    Block::Folded { first, .. } => Some(first.clone()),
                    _ => None,
                }).flatten()
            });
            let indent = if folded_parent.is_some() { hird_core::design::space::XL } else { 0.0 };
            let block_w = (width - indent).max(1.0);
            let rect = Rect::from_min_size(pos2(x0 + indent, origin + top), vec2(block_w, est.max(1.0)));
            // A message's own right-click menu: under its text (added first, so the text and
            // any link in it stay on top).
            let menu = match b {
                Block::User { index } | Block::Task { index } | Block::Prose { index } => Some(*index),
                _ => None,
            };
            let source = match b {
                Block::User { index } => t.items().get(*index)
                    .and_then(|item| hird_core::message::source_details(&app.client.state, key, item)),
                _ => None,
            };
            let message_menu = menu.map(|index| {
                let sense = if source.is_some() { Sense::click() } else { Sense::CLICK };
                let bg = ui.interact(rect, ui.scope_id().with(("message-menu", key, idents[i])), sense);
                let has_sel = app.ui.textsel.selection().is_some();
                let mut copy_sel = false;
                if let Some(shown) = crate::widgets::menu_popup(egui::Popup::context_menu(&bg), &p).show_surface("transcript", |ui| {
                    if has_sel && crate::widgets::menu_item(ui, &p, "Copy", Some("Ctrl+C"), crate::widgets::ItemKind::Normal).clicked() {
                        copy_sel = true;
                        ui.close();
                    }
                    if ui.button("Copy message").clicked() {
                        if let Some(text) = t.items().get(index).and_then(message_text) {
                            ui.ctx().copy_text(text);
                        }
                        ui.close();
                    }
                }) {
                    crate::anchors::record(ui.ctx(), "menu.surface.transcript.message", crate::anchors::Anchor {
                        visual: shown.response.rect, hit: None, text: None,
                    });
                }
                if copy_sel {
                    let text = app.ui.textsel.copy(|n| item_units(&bl, t, n));
                    ui.ctx().copy_text(text);
                }
                bg
            });
            let unit = review_start(&bl, i, t).unwrap_or_else(|| block_unit(b, t));
            // Ids by identity, so a streaming block's widgets (an open menu, a hovered link)
            // live on through its updates.
            let r = ui.scope_builder(UiBuilder::new().max_rect(rect).id_salt(("block", idents[i])), |ui| {
                ui.set_width(block_w);
                let steps = match b {
                    Block::Worked { turn, .. } => step_counts.get(turn).copied().unwrap_or_default(),
                    _ => 0,
                };
                render_block(ui, View { p, state: &app.client.state, attention: map, ui: &mut app.ui, md: &mut app.md, images: &mut app.images }, key, t, b, unit, now, app.zone, steps, &mut actions_local)
            });
            if let Some(first) = folded_parent
                && group_guide(ui, &p, r.response.rect, x0, &first)
            {
                app.ui.expansion.toggle_run(key, &first);
            }
            let h = r.response.rect.height();
            if let Block::User { index } | Block::Task { index } | Block::Prose { index } | Block::Handoff { index } = b
                && let Some(item) = t.items().get(*index)
            {
                let drawn = r.response.rect;
                crate::anchors::record_visible(ui.ctx(), ui.clip_rect(), format!("transcript.row.{}", item.id), crate::anchors::Anchor { visual: drawn, hit: None, text: None });
            }
            // Its time, while it is hovered, in the line kept free under it (D154).
            let space = crate::messages::stamp_space(b);
            if space > 0.0 {
                let drawn = r.response.rect;
                let reach = Rect::from_min_max(drawn.min, pos2(drawn.right(), drawn.bottom() + space));
                let forced = block_items(b).first().and_then(|&n| t.items().get(n)).is_some_and(|it| app.ui.timeline.force_stamp.as_ref() == Some(&it.id));
                // Screenshots show a time only where asked, not wherever the pointer rests.
                let hovered = forced || (app.shots.is_none() && ui.rect_contains_pointer(reach));
                if let Some(at) = crate::messages::message_time(b, t) {
                    if let Block::User { index } = b
                        && let Some(item) = t.items().get(*index)
                        && let Some(response) = &message_menu
                        && let Some(source) = &source
                    {
                        let expanded = app.ui.timeline.force_source.as_ref() == Some(&item.id);
                        crate::messages::source_stamp(ui, &p, drawn, r.inner.unwrap_or(drawn), at, now, app.zone,
                            item, response, source, hovered, expanded, app.ui.textsel.selection().is_some());
                    } else if hovered {
                        crate::messages::stamp(ui, &p, drawn, at, now, app.zone, matches!(b, Block::User { .. }));
                    }
                }
            }
            #[cfg(test)]
            {
                geom.drawn.push(unit.item);
                geom.placed.push((idents[i], r.response.rect.top() - safe.top()));
                if !app.ui.heights.contains_key(&idents[i]) {
                    geom.estimated.push(unit.item);
                    geom.guessed.push((heights[i], h));
                }
                if i + 1 == bl.len() {
                    geom.last_bottom = Some(r.response.rect.bottom());
                }
            }
            // Under half a point is the same height: no new layout for it.
            let moved = app.ui.heights.get(&idents[i]).is_none_or(|old| (old - h).abs() > 0.5);
            if moved {
                app.ui.heights.insert(idents[i], h);
            }
            changed |= moved;
        }
        for (card, &(top, hash)) in cards.iter().zip(&card_tops) {
            let est = app.ui.heights.get(&hash).copied().unwrap_or(80.0);
            if top + est < view.top() || top > view.bottom() { continue; }
            let rect = Rect::from_min_size(pos2(x0, origin + top), vec2(width, est));
            let response = ui.scope_builder(UiBuilder::new().max_rect(rect).id_salt(hash), |ui| {
                ui.set_width(width);
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    if let Some(at) = card.publication_time(app.zone) {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                            ui.label(widgets::secondary(at, &p).size(size::SMALL));
                            ui.add_space(8.0);
                            ui.with_layout(egui::Layout::left_to_right(egui::Align::Min), |ui| {
                                ui.add(egui::Label::new(egui::RichText::new(&card.artifact.title).strong()).wrap());
                            });
                        });
                    } else {
                        ui.strong(&card.artifact.title);
                    }
                    if let Some(source) = card.inline_image()
                        && app.images.inline(ui, &source, &card.artifact.title) {
                        actions_local.push(Action::OpenImage(source, card.artifact.title.clone()));
                    }
                    if card.worker != *key { ui.label(hird_core::copies::header(state, &card.worker).text()); }
                    if card.artifact.name != card.artifact.title { ui.label(&card.artifact.name); }
                    ui.horizontal_wrapped(|ui| {
                        for (cmd, label) in card.actions(artifact_browser) {
                            let response = ui.button(label);
                            if crate::ux::scroll_control(ui, response).clicked() {
                                actions_local.push(Action::Artifact(key.clone(), card.clone(), cmd));
                            }
                        }
                    });
                    if let Some(status) = app.artifacts.status.get(&card.id()).filter(|s| !s.is_empty()) { ui.label(status); }
                    if let Some(source) = app.artifacts.diagrams.get(&card.id()) { crate::mermaid::show(ui, source, p.dark); }
                });
            });
            let height = response.response.rect.height();
            changed |= (est - height).abs() > 0.5;
            app.ui.heights.insert(hash, height);
        }
        // Sticky group headers: inner (depth 1) first, clipped below outer (depth 0), then outer.
        for s in sticky.iter().rev().flatten() {
            let i = s.header;
            let b = &bl[i];
            let anchor_clip = safe.with_min_y((origin + s.clip_top).max(safe.top()));
            let rect = Rect::from_min_size(pos2(x0, origin + s.top), vec2(width, s.height.max(1.0)));
            let visible = rect.intersect(anchor_clip);
            if !visible.is_positive() {
                continue;
            }
            ui.set_clip_rect(anchor_clip);
            let back = Rect::from_min_max(pos2(safe.left(), rect.top()), pos2(safe.right(), rect.bottom()));
            ui.painter().rect_filled(back, 0.0, p.bg);
            let r = ui.scope_builder(UiBuilder::new().max_rect(rect).id_salt(("block", idents[i])), |ui| {
                ui.set_width(width);
                let steps = match b {
                    Block::Worked { turn, .. } => step_counts.get(turn).copied().unwrap_or_default(),
                    _ => 0,
                };
                render_sticky_group_header(ui, &mut View { p, state: &app.client.state, attention: map, ui: &mut app.ui, md: &mut app.md, images: &mut app.images }, key, t, b, steps, &mut actions_local)
            });
            let drawn = r.response.rect;
            let line = hird_core::design::line::HAIRLINE;
            let y = ui.painter().round_to_pixel_center(drawn.bottom() - line / 2.0);
            let left = (x0 - hird_core::design::space::S).max(safe.left());
            let right = (x0 + width + hird_core::design::space::S).min(safe.right());
            ui.painter().hline(left..=right, y, egui::Stroke::new(line, p.border));
            sticky_rects.push(drawn.intersect(anchor_clip));
            if r.inner {
                collapsed_sticky = Some((idents[i], -(s.top - view.top()).max(0.0)));
            }
            // A header-only pin is shorter than its block; the block keeps its measured height.
            if !pins_header_only(b) {
                let h = drawn.height();
                let moved = app.ui.heights.get(&idents[i]).is_none_or(|old| (old - h).abs() > 0.5);
                if moved {
                    app.ui.heights.insert(idents[i], h);
                }
                changed |= moved;
            }
        }
        ui.set_clip_rect(safe);
        app.ui.textsel.autoscroll(ui, safe.with_min_y(covered));
        // Where the user is reading: the first block reaching into the view.
        reading = bl.iter().enumerate().find(|(i, _)| tops[*i] + heights[*i] > view.top()).and_then(|(i, b)| {
            let item = t.items().get(block_unit(b, t).item)?.id.clone();
            Some(hird_core::history::Anchor { item, offset: view.top() - tops[i] })
        });
        ui.data_mut(|d| {
            d.remove::<egui::Id>(transcript_scroll_id());
            if measure_run_rows {
                opening_run_rows = d.remove_temp::<Vec<OpeningRunRow>>(opening_run_rows_id()).unwrap_or_default();
            }
        });
    });
    let jump_targets = ui.data_mut(|d| d.remove_temp::<Option<JumpTargets>>(jump_targets_id())).flatten();
    if repositioning {
        ui.spacing_mut().scroll.kinetic = kinetic;
    }
    if let Some((ident, inset)) = collapsed_sticky {
        ui.ctx().data_mut(|d| d.insert_temp(sticky_collapse_id(key), (ident, inset)));
        ui.ctx().request_repaint();
    }
    // Re-measure changed blocks before showing the frame.
    if changed {
        if let Some(turn) = summary {
            ui.ctx().data_mut(|d| d.insert_temp(file_summary_id(key), turn));
        }
        if let Some(collapse) = sticky_collapse {
            ui.ctx().data_mut(|d| d.insert_temp(sticky_collapse_id(key), collapse));
        }
        if jumped_to_end {
            app.ui.scroll_end = true;
        }
        ui.ctx().request_discard("a transcript block changed height");
        if !ui.ctx().will_discard() {
            ui.ctx().request_repaint();
        }
    }
    let reveal = ui.ctx().data_mut(|d| d.remove_temp::<Option<Rect>>(reveal_control_id())).flatten();
    if let Some(selection) = original_selection {
        app.ui.textsel = selection;
        return;
    }
    let view_top = out.state.clamped_offset().y;
    let view_rect = out.inner_rect.intersect(area);
    let scroll_range = (out.content_size.y - out.inner_rect.height()).max(0.0);
    let wheel_over_transcript = fresh_transcript_wheel && ui.rect_contains_pointer(view_rect);
    let wheel_moved = wheel_over_transcript
        && (view_top - drawn_view_top.clamp(0.0, scroll_range)).abs() > 0.01;
    let dragging_transcript = ui.ctx().is_being_dragged(out.id.with("area"));
    if jumping || jumped_to_end || dragged_to.is_some() || wheel_moved || dragging_transcript {
        app.ui.timeline.follow(key);
    }
    let mut correcting_run = false;
    if let Some(pin) = remapped_run
        && let Some(row) = opening_run_rows.iter().find(|row| row.item == pin.item && row.part == pin.part)
    {
        let next = (drawn_view_top + row.rect.top() - out.inner_rect.top() + pin.offset).clamp(0.0, scroll_range);
        if (next - drawn_view_top).abs() > 0.5 {
            correcting_run = true;
            ui.ctx().data_mut(|d| d.insert_temp(run_correction_id, next));
            ui.ctx().request_discard("preserve the visible row inside a prepended activity run");
            ui.ctx().request_repaint();
        }
    }
    if let Some(target) = reveal {
        let reveal_top = if sticky_rects.iter().any(|r| r.contains(target.center())) {
            view_rect.top()
        } else {
            sticky_covered.max(view_rect.top())
        };
        let reveal_bottom = view_rect.bottom() - jump_band;
        let delta = if target.top() < reveal_top { target.top() - reveal_top } else { (target.bottom() - reveal_bottom).max(0.0) };
        let next = (view_top + delta).clamp(0.0, scroll_range);
        if (next - view_top).abs() > 0.5 {
            ui.ctx().data_mut(|d| d.insert_temp(drag_id, next));
            // The control's rect is measured. Prefer it over another estimated item jump.
            pinned = None;
            app.ui.scroll_to = None;
            ui.ctx().request_discard("reveal the transcript's focused control");
            ui.ctx().request_repaint();
        }
    }
    let view_bottom = view_top + view_rect.height();
    // The scrollbar, painted in the gutter; dragging its thumb sets the next frame's offset.
    {
        use crate::ux::Axis;
        let gutter = crate::ux::gutter(view_rect, Axis::Vertical);
        let bar = ui.interact(gutter, ui.scope_id().with(("transcript-scrollbar", key.to_string())), Sense::drag());
        let content = out.content_size.y;
        let view = view_rect.height();
        let range = scroll_range;
        let st = hird_core::design::Interaction { hovered: bar.hovered() || bar.dragged(), pressed: bar.dragged(), ..Default::default() };
        let frac = if range > 0.0 { view_top / range } else { 0.0 };
        let thumb = crate::ux::paint_scrollbar(ui.painter(), &p, view_rect, Axis::Vertical, view, content, frac, st);
        if bar.dragged() && range > 0.0 {
            let track = (gutter.height() - thumb.visual.height()).max(1.0);
            let next = (view_top + bar.drag_delta().y * range / track).clamp(0.0, range);
            ui.ctx().data_mut(|d| d.insert_temp(drag_id, next));
            app.ui.scroll_end = false;
            ui.ctx().request_repaint();
        }
        crate::anchors::record(ui.ctx(), "thread.transcript", crate::anchors::Anchor { visual: view_rect, hit: Some(gutter), text: None });
    }
    // Prefetch the adjacent page before the reader reaches either edge of the window.
    if t.is_loaded() && !t.loading_older && !t.loading_newer && app.ui.timeline.go_to.is_none() {
        let remaining = (total - view_bottom).max(0.0);
        if t.newer_cursor.is_some() && remaining < 220.0 && (view_top >= 220.0 || view_top > remaining) {
            app.ui.history_page_action = Some(Action::NewerHistory(key.clone()));
        } else if t.older_cursor.is_some() && view_top < 220.0
            && (!t.opening_retry_needed() || dragged_to.is_some() || ui.input(|i| i.events.iter().any(|event| {
                (wheel_over_transcript && matches!(event, egui::Event::MouseWheel { delta, .. } if delta.y > 0.0))
                    || matches!(event, egui::Event::Key { key: egui::Key::PageUp | egui::Key::ArrowUp | egui::Key::Home, pressed: true, .. })
            })))
        {
            app.ui.history_page_action = Some(Action::OlderHistory(key.clone()));
        } else if t.newer_cursor.is_some() && remaining < 220.0 {
            app.ui.history_page_action = Some(Action::NewerHistory(key.clone()));
        }
    }
    // Dashes use the full prompt index; the loaded rows only determine the highlight.
    {
        use hird_core::timeline as timeline;
        let entries = timeline::entries(t, &bl);
        let prompt_tops: std::collections::HashMap<usize, f32> = bl
            .iter()
            .enumerate()
            .filter_map(|(bi, b)| match b {
                Block::User { index } | Block::Task { index } => Some((*index, tops[bi])),
                _ => None,
            })
            .collect();
        let etops: Vec<f32> = entries
            .iter()
            .map(|e| prompt_tops.get(&e.index).copied().unwrap_or(0.0))
            .collect();
        let visible = timeline::visible(&etops, view_top, view_bottom);
        let index = t.prompts.as_deref();
        let highlight = if let Some(index) = index {
            let id_at = |i| entries.get(i).and_then(|entry: &timeline::Entry| index.iter().position(|p| p.item_id == entry.item));
            match (id_at(visible.start), visible.end.checked_sub(1).and_then(id_at)) {
                (Some(first), Some(last)) => first..last + 1,
                _ => 0..0,
            }
        } else {
            visible
        };
        let markers = timeline::markers(t, &entries, &bl);
        let view = timeline::View {
            prompts: highlight,
            at_start: view_top <= 1.0 && t.older_cursor.is_none(),
            at_end: scroll_range - view_top <= 1.0 && !t.history_away && t.newer_cursor.is_none(),
        };
        if app.ui.sidebar_tab != hird_core::schedules::SidebarTab::Desktops && !hird_core::shell_layout::reflow_chat(rail_area.width())
            && let Some(item) = crate::timeline::show(ui, &mut app.ui.timeline, &p, key, rail_area, &markers, &view, now, app.zone)
        {
            if t.item(&item).is_none() {
                actions.push(Action::FocusHistory(key.clone(), item.clone()));
            }
            app.ui.timeline.go_to = Some(item);
            ui.ctx().request_repaint();
        }
        app.ui.timeline.last = Some((key.clone(), entries.into_iter().map(|e| e.item).zip(etops).collect(), view_top));
    }
    if view_rect.is_positive() && t.is_loaded() && t.opening_viewport_pending() {
        app.ui.history_viewport_drawn = Some(key.clone());
    }
    if matches!(app.ui.history.current().map(|e| &e.place), Some(hird_core::history::Place::Thread(k)) if k == key) && reading.is_some() {
        app.ui.history.set_anchor(reading);
    }
    // Away from the newest message (D142): remember how many messages there were when the
    // view left the bottom, and offer a way back above the composer.
    // An extra pass can reach the end of an estimated extent while an item is being
    // revealed. Wait for a frame without remeasurement before following new messages.
    let frame = ui.ctx().cumulative_frame_nr();
    let measured_id = egui::Id::unique("transcript-measured-frame");
    let measured = ui.ctx().data_mut(|data| {
        if changed {
            data.insert_temp(measured_id, (key.clone(), frame));
        }
        data.get_temp::<(ThreadKey, u64)>(measured_id)
            .is_some_and(|(thread, measured_frame)| &thread == key && measured_frame == frame)
    });
    let can_follow = !t.history_away && (!measured || (following_end && !jumping));
    let at_end = can_follow && out.state.clamped_offset().y + out.inner_rect.height() >= out.content_size.y - 8.0;
    // Exactly at the end: egui's own test for sticking to it.
    let stuck = can_follow && out.state.unclamped_offset().y + out.inner_rect.height() >= out.content_size.y - 0.5;
    app.ui.at_end = stuck.then(|| key.clone());
    // What the next pass keeps in place (D163): the block reaching into the top of the view,
    // as a browser's scroll anchoring does. Its own growth (a reply streaming into it) is
    // below its top, so it does not move what is read either.
    let top = out.state.clamped_offset().y;
    if !correcting_run {
        app.ui.scroll_anchor = if stuck {
            None
        } else {
            (0..bl.len()).find(|&i| tops[i] + heights[i] > top).map(|i| {
                if opening_edge {
                    let index = match &bl[i] {
                        Block::Folded { last_index, .. } => *last_index,
                        Block::Run { lines } => lines.last().map_or(0, |line| line.index),
                        b => block_unit(b, t).item,
                    };
                    if let Some(item) = t.items().get(index) {
                        ui.ctx().data_mut(|d| d.insert_temp(opening_anchor_id, (key.clone(), item.id.clone())));
                    }
                }
                (key.clone(), idents[i], top - tops[i])
            })
        };
        if stuck || !opening_edge {
            ui.ctx().data_mut(|d| d.remove::<(ThreadKey, hird_protocol::ItemId)>(opening_anchor_id));
        }
        if !stuck && opening_edge
            && let Some(row) = opening_run_rows.iter().find(|row| row.rect.bottom() > out.inner_rect.top()
                && row.rect.top() <= out.inner_rect.top())
        {
            let pin = OpeningRunPin { thread: key.clone(), item: row.item.clone(), part: row.part,
                offset: out.inner_rect.top() - row.rect.top() };
            ui.ctx().data_mut(|d| d.insert_temp(run_pin_id, pin));
        } else {
            ui.ctx().data_mut(|d| d.remove::<OpeningRunPin>(run_pin_id));
        }
    }
    #[cfg(test)]
    {
        geom.offset = out.state.unclamped_offset().y;
        geom.content = out.content_size.y;
        geom.view = out.inner_rect.height();
        app.ui.geom.push(geom);
    }
    if *DEBUG_LAYOUT {
        eprintln!("transcript offset {} view {} content {}", out.state.clamped_offset().y, out.inner_rect.height(), out.content_size.y);
    }
    let messages = t.message_arrivals;
    if at_end {
        app.ui.away_from_end = None;
    } else if !app.ui.away_from_end.as_ref().is_some_and(|(k, _)| k == key) {
        app.ui.away_from_end = Some((key.clone(), messages));
    }
    let mut jump_hit = None;
    if !at_end && can_show_jump && jump_band == 0.0 {
        // A wheel notch can leave the end after layout was chosen. Register the jump
        // button on the next pass, once its band is available.
        ui.ctx().request_repaint();
    } else if let Some((_, seen)) = app.ui.away_from_end.as_ref().filter(|(k, _)| k == key && jump_band > 0.0) {
        let fresh = messages.saturating_sub(*seen);
        use hird_core::timeline::{JUMP_BOTTOM, JUMP_INSET, JUMP_LATEST, JUMP_NEW_SUFFIX, JUMP_ONE};
        let text = match (t.history_away, fresh) {
            (true, _) => JUMP_LATEST.to_owned(),
            (_, 0) => JUMP_BOTTOM.to_owned(),
            (_, 1) => JUMP_ONE.to_owned(),
            (_, n) => format!("{n}{JUMP_NEW_SUFFIX}"),
        };
        let binding = app.ui.bindings.label(hird_core::commands::Cmd::JumpToBottom);
        // A quiet pill (popup fill, menu shadow) centred over the transcript's bottom edge, 12
        // above the composer (spec-shell §4).
        use hird_core::design::{depth, text as tx};
        let font = theme::ui(tx::CAPTION.size);
        let budget = (width - control::PAD_X * 2.0).max(0.0);
        let label = crate::ux_side::elided(ui, &text, &font, p.text, budget);
        let hint = (!binding.is_empty()).then(|| ui.fonts_mut(|f| f.layout_no_wrap(binding.clone(), font, p.text2)))
            .filter(|g| g.size().x + space::S + label.size().x <= budget);
        let width_hint = hint.as_ref().map_or(0.0, |g| g.size().x + space::S);
        let size = vec2(label.size().x + width_hint + control::PAD_X * 2.0, control::HEIGHT_SMALL);
        let desired = Rect::from_center_size(pos2(x0 + width / 2.0, viewport_top + available - JUMP_INSET - size.y / 2.0), size);
        if let Some(r) = jump_targets.as_ref().and_then(|targets| targets.place(desired, x0, x0 + width)) {
            jump_hit = Some(r);
            let resp = ui.interact(r, ui.scope_id().with(("jump-to-bottom", key.to_string())), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
            let st = crate::ux::interaction(&resp);
            let d = depth::MENU;
            let alpha = if p.dark { d.dark } else { d.light };
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "small positive token values")]
            let shadow = egui::epaint::Shadow { offset: [0, d.y as i8], blur: d.blur as u8, spread: 0, color: egui::Color32::from_black_alpha((alpha * 255.0) as u8) };
            ui.painter().add(shadow.as_shape(r, egui::CornerRadius::from(size.y / 2.0)));
            let raised = p.on_raised();
            let fill = if st.pressed { raised.pressed } else if st.hovered { raised.hover } else { raised.raised };
            ui.painter().rect_filled(r, size.y / 2.0, fill);
            let left = r.left() + control::PAD_X;
            let name = crate::ux_side::put(ui.painter(), label, left, r.top(), r.height(), p.text);
            let line = hint.map_or(name, |g| name.union(crate::ux_side::put(ui.painter(), g, name.right() + space::S, r.top(), r.height(), p.text2)));
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &text));
            #[cfg(feature = "desktop")]
            if !binding.is_empty() {
                ui.ctx().accesskit_node_builder(resp.id, |node| node.set_keyboard_shortcut(binding));
            }
            if st.focused {
                crate::ux::focus_ring(ui.painter(), r, p.focus);
            }
            crate::anchors::surface(ui.ctx(), ui.layer_id(), "transcript.jump", "chat", r, crate::anchors::OverlayPolicy::Clear);
            crate::anchors::record(ui.ctx(), "transcript.jump", crate::anchors::Anchor { visual: r, hit: Some(r), text: Some(line) });
            if resp.clicked() {
                actions.push(if t.history_away {
                    Action::LatestHistory(key.clone())
                } else {
                    Action::JumpToEnd(key.clone())
                });
                ui.ctx().request_repaint();
            }
        }
    }
    if app.ui.textsel.end(ui, area.with_min_y(sticky_covered.max(area.top())), jump_hit, |n| item_units(&bl, t, n)) {
        ui.ctx().request_repaint();
    }
    if let Some((url, choice)) = app.ui.textsel.take_link_choice() {
        actions_local.push(Action::OpenLinkIn(key.clone(), url, choice));
    }
    if let Some(url) = app.ui.textsel.take_opened_link() {
        if crate::browser::openable(&url) {
            actions_local.push(Action::OpenUrl(url));
        } else {
            actions_local.push(Action::OpenWorktreeLink(key.clone(), url));
        }
    }
    actions.extend(actions_local);
    // A prompt just gone to (D153): while heights around it are still being measured, aim
    // again, a few frames at most.
    // An item gone to stays pinned while heights around it change (measured blocks, a late
    // mirrored request, streamed content): aim again, a few changing frames at most.
    let pin_id = egui::Id::unique(("transcript-scroll-pin", key.to_string()));
    // Where its row was drawn inside its block; a move there aims again too.
    if let Some((item, bi, inner, aim)) = &pinned {
        ui.ctx().data_mut(|d| d.remove_temp::<hird_protocol::ItemId>(pin_watch_id()));
        if let Some(row) = ui.ctx().data_mut(|d| d.remove_temp::<f32>(pin_row_id())) {
            let drawn = row - (out.inner_rect.top() + tops[*bi] - aim);
            if (drawn - inner).abs() > 0.5 {
                ui.ctx().data_mut(|d| d.insert_temp(pin_inner_id(key), (item.clone(), drawn)));
                changed = true;
            }
        }
    }
    match pinned.map(|(item, ..)| item) {
        Some(item) if changed => {
            let left = ui.ctx().data(|d| d.get_temp::<u32>(pin_id)).unwrap_or(PIN_FRAMES);
            if left > 0 {
                ui.ctx().data_mut(|d| d.insert_temp(pin_id, left - 1));
                app.ui.scroll_to = Some(item);
                ui.ctx().request_repaint();
            }
        }
        Some(_) => {
            ui.ctx().data_mut(|d| d.remove_temp::<u32>(pin_id));
        }
        None => {}
    }
    match app.ui.timeline.settle.take() {
        Some((item, n)) if changed && n > 0 => {
            app.ui.timeline.settle = Some((item.clone(), n - 1));
            app.ui.timeline.go_to = Some(item);
        }
        _ => {}
    }
}

fn reveal_control_id() -> egui::Id {
    egui::Id::unique("transcript-reveal-control")
}

fn transcript_scroll_id() -> egui::Id {
    egui::Id::unique("transcript-scroll-scope")
}

#[derive(Clone)]
struct JumpTargets {
    band: Rect,
    layer: egui::LayerId,
    hits: Vec<Rect>,
}

impl JumpTargets {
    /// Stay centred when clear, otherwise use the nearest opening on the same line.
    /// A busy viewport keeps all its controls and the jump shortcut still works.
    fn place(&self, desired: Rect, left: f32, right: f32) -> Option<Rect> {
        use hird_core::design::space;
        let max_left = right - desired.width();
        if max_left < left {
            return None;
        }
        let candidates = std::iter::once(desired.left()).chain(self.hits.iter().flat_map(|hit| [
            hit.left() - desired.width() - space::XS,
            hit.right() + space::XS,
        ]));
        candidates.map(|x| x.clamp(left, max_left))
            .map(|x| desired.translate(vec2(x - desired.left(), 0.0)))
            .filter(|r| self.hits.iter().all(|hit| !hit.intersect(*r).is_positive()))
            .min_by(|a, b| (a.left() - desired.left()).abs().total_cmp(&(b.left() - desired.left()).abs()))
    }
}

fn jump_targets_id() -> egui::Id {
    egui::Id::unique("transcript-jump-targets")
}

/// Record real controls from the shared interaction path during transcript layout.
pub(crate) fn protect_from_jump(ui: &egui::Ui, rect: Rect) {
    ui.data_mut(|d| {
        if let Some(targets) = d.get_temp_mut_or_default::<Option<JumpTargets>>(jump_targets_id())
            && targets.layer == ui.layer_id()
        {
            let hit = rect.intersect(targets.band);
            if hit.is_positive() {
                targets.hits.push(hit);
            }
        }
    });
}

pub(crate) fn owns_scroll(ctx: &egui::Context, scope: egui::Id) -> bool {
    ctx.data(|d| d.get_temp::<egui::Id>(transcript_scroll_id()) == Some(scope))
}

/// Bring a measured control into the interactive viewport after the current layout.
pub(crate) fn reveal_control(ui: &egui::Ui, target: Rect) {
    #[cfg(test)]
    if ui.data(|d| d.get_temp::<bool>(egui::Id::unique("test-hold-transcript-scroll")) == Some(true)) {
        return;
    }
    ui.data_mut(|d| d.insert_temp(reveal_control_id(), Some(target)));
}

/// The transcript ends this far above the composer.
#[allow(clippy::cast_possible_truncation, reason = "a token")]
const COMPOSER_GAP: i8 = hird_core::design::space::S as i8;

/// How many changing frames an item gone to is aimed at again.
const PIN_FRAMES: u32 = 12;

/// The item being gone to, whose row records where it was drawn.
fn pin_watch_id() -> egui::Id {
    egui::Id::unique("transcript-scroll-pin-watch")
}

/// Where the watched item's row was drawn, on screen.
fn pin_row_id() -> egui::Id {
    egui::Id::unique("transcript-scroll-pin-row")
}

/// The watched item's row, this far below its block's top.
fn pin_inner_id(key: &ThreadKey) -> egui::Id {
    egui::Id::unique(("transcript-scroll-pin-inner", key.to_string()))
}

/// The room under the last block: 24 whatever the block (the owner's ruling; D152, D163: the
/// newest line holds still when a message gives way to an activity line, and a page of history
/// arriving near the end never moves the content against the wheel). It holds a message's time
/// line too.
fn last_room(_b: &Block) -> f32 {
    hird_core::design::space::XL
}

/// The space between two transcript blocks (spec-shell §4): 24 around a user message, 16
/// between agent items, 0 between the rows of one activity block (an open worked line and
/// its steps, consecutive runs).
fn rhythm(prev: &Block, next: &Block) -> f32 {
    use hird_core::design::space;
    let user = |b: &Block| matches!(b, Block::User { .. });
    let rows = |b: &Block| matches!(b, Block::Run { .. } | Block::Folded { .. } | Block::TurnChanges { .. });
    if user(prev) || user(next) {
        space::XL
    } else if rows(next) && (rows(prev) || matches!(prev, Block::Worked { expanded: true, .. })) {
        0.0
    } else {
        space::L
    }
}

/// What block rendering needs, borrowed apart from the heights cache.
pub(crate) struct View<'a> {
    pub p: Palette,
    pub state: &'a hird_core::state::AppState,
    pub attention: &'a AttentionMap,
    pub ui: &'a mut crate::app::UiState,
    pub md: &'a mut markdown::Cache,
    pub images: &'a mut crate::images::Images,
}

impl View<'_> {
    /// The selection context for a unit.
    pub(crate) fn sel(&mut self, unit: Unit) -> SelCx<'_> {
        SelCx { ts: &mut self.ui.textsel, unit }
    }

    /// An open step's prose body (a thought): primary text, UI 14/20, the Markdown kept.
    fn step_prose(&mut self, ui: &mut egui::Ui, unit: Unit, key: &ThreadKey, item: &hird_protocol::Item, text: &str, actions: &mut Vec<Action>) {
        let complete = item.status != hird_protocol::ItemStatus::InProgress;
        let parsed = self.md.get(&item.id, text, complete).clone();
        let refs: Vec<&markdown::Block> = parsed.blocks().collect();
        self.chat_prose(ui, unit, key, &refs, hird_core::design::text::UI.size, actions);
    }

    fn chat_prose(&mut self, ui: &mut egui::Ui, unit: Unit, key: &ThreadKey, blocks: &[&markdown::Block], font_size: f32, actions: &mut Vec<Action>) {
        let p = self.p;
        let spacing = ui.spacing().item_spacing.y;
        ui.spacing_mut().item_spacing.y = 0.0;
        for (index, block) in blocks.iter().enumerate() {
            if index > 0 {
                let list = matches!(block, markdown::Block::Item { .. }) && matches!(blocks[index - 1], markdown::Block::Item { .. });
                ui.add_space(if list { hird_core::design::space::XS } else { hird_core::design::space::M });
            }
            let (spans, font) = match block {
                markdown::Block::Heading(level, spans) => {
                    let extra = match level { 1 => 5.0, 2 => 3.0, _ => 1.0 };
                    (spans, theme::bold(font_size + extra))
                }
                markdown::Block::Para(spans) | markdown::Block::Quote(spans) | markdown::Block::Item { spans, .. } => {
                    (spans, theme::ui(font_size))
                }
                _ => {
                    markdown::show(ui, &mut self.sel(unit), &[*block], &p, p.text, font_size);
                    continue;
                }
            };
            let refs: Vec<_> = spans.iter().map(|span| {
                if span.link.is_none() { hird_core::agentcall::references(self.state, key, &span.text) } else { Vec::new() }
            }).collect();
            if refs.iter().all(Vec::is_empty) {
                markdown::show(ui, &mut self.sel(unit), &[*block], &p, p.text, font_size);
                continue;
            }
            ui.push_id(index, |ui| ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                match block {
                    markdown::Block::Item { depth, marker, .. } => {
                        ui.add_space(6.0 + f32::from(*depth) * 18.0);
                        self.sel(unit).text(ui, &format!("{marker} "), font.clone(), p.text2);
                    }
                    markdown::Block::Quote(_) => ui.add_space(12.0),
                    _ => {}
                }
                for (span_index, (span, refs)) in spans.iter().zip(refs).enumerate() {
                    let mut start = 0;
                    for (range, pill) in refs {
                        markdown::chat_span(ui, &mut self.sel(unit), span, &span.text[start..range.start], &font, &p);
                        let (width, _, _) = pill_size(ui, &pill, &font, &p);
                        let (rect, _) = ui.allocate_exact_size(vec2(width, PILL_H), Sense::hover());
                        let anchor = format!("transcript.agent.prose.{}.{}.{index}.{span_index}.{}", unit.item, unit.sub, range.start);
                        let identity = InlineAgent::pill(self.state, self.attention, &pill);
                        draw_pill(ui, &mut self.sel(unit), &p, &pill, &identity, rect, &font, &anchor, actions);
                        start = range.end;
                    }
                    markdown::chat_span(ui, &mut self.sel(unit), span, &span.text[start..], &font, &p);
                }
            }));
        }
        ui.spacing_mut().item_spacing.y = spacing;
    }

    fn assistant_prose(&mut self, ui: &mut egui::Ui, unit: Unit, key: &ThreadKey, item: &hird_protocol::Item, text: &str, actions: &mut Vec<Action>) {
        let complete = item.status != hird_protocol::ItemStatus::InProgress;
        let parsed = self.md.get(&item.id, text, complete).clone();
        let refs: Vec<&markdown::Block> = parsed.blocks().collect();
        self.chat_prose(ui, unit, key, &refs, size::PROSE, actions);
    }

}

pub(crate) fn wake_clock(painter: &egui::Painter, center: egui::Pos2, ink: egui::Color32) {
    use hird_core::wake::{CLOCK, CLOCK_STROKE};
    let stroke = egui::Stroke::new(CLOCK_STROKE, ink);
    let radius = (CLOCK - CLOCK_STROKE) / 2.0;
    painter.circle_stroke(center, radius, stroke);
    painter.line_segment([center - vec2(0.0, radius / 2.0), center], stroke);
    painter.line_segment([center, center + vec2(radius / 2.0, radius / 4.0)], stroke);
}

pub(crate) fn wake_card_focus(key: &ThreadKey, id: &str) -> egui::Id {
    egui::Id::unique(("wake-schedule-card", key, id))
}

#[allow(clippy::too_many_arguments)]
fn sticky_wake(ui: &mut egui::Ui, p: &Palette, key: &ThreadKey, wake: &hird_protocol::ThreadWake, now: i64, zone: hird_core::time::Zone, can_stop: bool, focus: bool, actions: &mut Vec<Action>) {
    use hird_core::wake;
    let card = wake::card(wake, now, zone);
    if let Some(delay) = card.repaint_after {
        ui.ctx().request_repaint_after(std::time::Duration::from_secs(delay));
    }
    let frame = egui::Frame::new()
        .fill(p.panel)
        .stroke(egui::Stroke::new(wake::RULE, p.border))
        .corner_radius(wake::CARD_RADIUS)
        .inner_margin(Margin::symmetric(wake::CARD_PAD_X, wake::CARD_PAD_Y));
    let title_font = theme::bold(wake::CARD_TITLE.size);
    let caption_font = theme::ui(wake::CAPTION.size);
    let height = ui.fonts_mut(|fonts| {
        fonts.row_height(&title_font) + fonts.row_height(&caption_font)
    }).max(wake::CLOCK);
    let response = frame.show(ui, |ui| {
        // Give the row its two-line height before placing Stop and the clock.
        ui.allocate_ui_with_layout(vec2(ui.available_width(), height),
            egui::Layout::left_to_right(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = wake::GAP;
            let (icon, _) = ui.allocate_exact_size(vec2(wake::CLOCK, wake::CLOCK), Sense::hover());
            wake_clock(ui.painter(), icon.center(), p.text2);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if can_stop {
                    let response = widgets::link(ui, p, wake::STOP, caption_font.clone()).on_hover_text(wake::STOP_HELP);
                    crate::ux_side::record_visible(ui, "wake.schedule.stop", crate::ux::Painted::same(response.rect));
                    if response.clicked() {
                        actions.push(Action::StopWake(key.clone(), wake.id.clone()));
                    }
                }
                ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    ui.add(egui::Label::new(egui::RichText::new(card.title).font(title_font).color(p.text)).truncate());
                    ui.add(egui::Label::new(egui::RichText::new(card.timing).font(caption_font).color(p.text2)).truncate());
                });
            });
        });
    }).response;
    let card = ui.interact(response.rect, wake_card_focus(key, &wake.id), Sense::focusable_noninteractive());
    if focus {
        card.request_focus();
        card.scroll_to_me(None);
    }
    if card.has_focus() {
        widgets::focus_ring(ui, response.rect, p);
    }
    crate::ux_side::record_visible(ui, "wake.schedule.sticky", crate::ux::Painted::same(response.rect));
    ui.add_space(wake::CARD_SPACING);
}

fn wake_row(ui: &mut egui::Ui, p: &Palette, state: &hird_core::state::AppState, key: &ThreadKey, item: &hird_protocol::Item, zone: hird_core::time::Zone, actions: &mut Vec<Action>) {
    use hird_core::wake::{self, Row};
    let Some(row) = wake::row(item, zone) else { return };
    let mut run_of = None;
    let mut details = Vec::new();
    let (label, divider) = match row {
        Row::Ended { label } => (label, false),
        Row::Delivery { label, .. } => (label, true),
        Row::ScheduleRun { label, schedule, details: lines } => {
            run_of = Some(hird_core::schedules::ScheduleKey { target: key.target.clone(), id: schedule });
            details = lines;
            (label, true)
        }
    };
    // A run's divider opens its schedule while it exists (P627).
    let run_of = run_of.filter(|k| hird_core::schedules::find(state, k).is_some());
    let destination = wake::destination(state, key, item);
    let navigable = destination.is_some() || run_of.is_some();
    let sense = if navigable { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), wake::TRANSCRIPT_HEIGHT), sense);
    let response = crate::ux::scroll_control(ui, response);
    let click = navigable && (response.hovered() || response.has_focus());
    let ink = if click { p.text } else { p.text2 };
    let font = if divider { theme::bold(wake::CAPTION.size) } else { theme::ui(wake::CAPTION.size) };
    let galley = ui.painter().layout_no_wrap(label.clone(), font, ink);
    let text_width = galley.size().x;
    let content_width = wake::CLOCK + wake::GAP + text_width;
    let left = if divider { (rect.center().x - content_width / 2.0).max(rect.left()) } else { rect.left() };
    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    wake_clock(&painter, pos2(left + wake::CLOCK / 2.0, rect.center().y), ink);
    let text_at = pos2(left + wake::CLOCK + wake::GAP, rect.center().y - galley.size().y / 2.0);
    painter.galley(text_at, galley, ink);
    if divider {
        let stroke = egui::Stroke::new(wake::RULE, p.border);
        let y = painter.round_to_pixel_center(rect.center().y);
        let start = left - wake::GAP;
        let end = left + content_width + wake::GAP;
        if start > rect.left() {
            painter.hline(rect.left()..=start, y, stroke);
        }
        if end < rect.right() {
            painter.hline(end..=rect.right(), y, stroke);
        }
        let response = if navigable {
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Link, true, &label));
            response.on_hover_text(wake::OPEN_SCHEDULE_HELP).on_hover_cursor(egui::CursorIcon::PointingHand)
        } else {
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &label));
            response
        };
        let anchor: crate::anchors::Anchor = if navigable { crate::ux::Painted::same(rect).into() }
            else { crate::ux_side::passive(crate::ux::Painted::same(rect)) };
        crate::ux_side::record_visible(ui, "wake.delivery", anchor);
        if response.clicked() {
            if let Some(destination) = destination {
                actions.push(Action::GoToWakeSchedule(key.clone(), destination));
            } else if let Some(schedule) = run_of {
                actions.push(Action::SidebarTab(hird_core::schedules::SidebarTab::Schedules));
                actions.push(Action::OpenSchedule(schedule));
            }
        }
    } else {
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &label));
        crate::ux_side::record_visible(ui, "wake.schedule.ended", crate::ux::Painted::same(rect));
    }
    // What started a forge run (P627): the event's data under the divider, one muted line each,
    // so the user sees what the agent was given.
    for line in &details {
        let (line_rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), wake::DETAIL_LINE), Sense::hover());
        let galley = ui.painter().layout_no_wrap(line.clone(), theme::ui(wake::CAPTION.size), p.text2);
        let at = pos2((line_rect.center().x - galley.size().x / 2.0).max(line_rect.left()), line_rect.center().y - galley.size().y / 2.0);
        ui.painter().with_clip_rect(line_rect.intersect(ui.clip_rect())).galley(at, galley, p.text2);
    }
}

#[allow(clippy::too_many_arguments)]
fn render_block(ui: &mut egui::Ui, mut v: View<'_>, key: &ThreadKey, t: &Transcript, b: &Block, unit: Unit, now: i64, zone: hird_core::time::Zone, steps: usize, actions: &mut Vec<Action>) -> Option<Rect> {
    let p = v.p;
    match b {
        Block::User { index } => {
            let item = &t.items()[*index];
            // A `!command` the user ran (P346): one command block, not a bubble.
            if let Some(cb) = hird_core::shell_block::block(t, *index) {
                command_block(ui, &mut v, key, t, &cb, &item.id, unit, actions);
                return None;
            }
            let ItemBody::UserMessage(u) = &item.body else { return None };
            let context = hird_core::message::context(u);
            let context_open = v.ui.expansion.context.contains(&(key.clone(), item.id.clone()));
            if hird_core::message::context_only(u) {
                // Only what the harness added for the model: a quiet line, no bubble.
                if context_disclosure(ui, &p, &item.id, &context, context_open, true) {
                    v.ui.expansion.toggle_context(key, &item.id);
                }
                if context_open {
                    context_body(ui, &mut v.sel(unit), &p, &context);
                }
                return None;
            }
            // The bubble hugs a message that is only short typed text; anything else takes
            // the bubble's full width (D155).
            let pieces = hird_core::message::pieces(u);
            let plain = context.is_empty() && pieces.len() == 1 && !u.parts.iter().any(|x| matches!(x, InputPart::File(_) | InputPart::Image(_)));
            let natural = match pieces.first() {
                Some(hird_core::message::Piece::Typed(text)) if plain && hird_core::agentcall::references(v.state, key, text).is_empty() => {
                    let parsed = v.md.get_typed(&item.id, text).clone();
                    let refs: Vec<&markdown::Block> = parsed.blocks().collect();
                    markdown::natural_width(ui, &refs, &p, size::PROSE)
                }
                _ => None,
            };
            let bubble = crate::messages::bubble(ui, &p, natural, |ui| {
                let mut first = true;
                for (n, piece) in pieces.iter().enumerate() {
                    if !first {
                        ui.add_space(6.0);
                    }
                    first = false;
                    match piece {
                        hird_core::message::Piece::Typed(text) => {
                            // Each typed part has its own parse; a message with one part keeps
                            // the item's own cache entry.
                            let id = if n == 0 { item.id.clone() } else { hird_protocol::ItemId::new(format!("{}#{n}", item.id)) };
                            let parsed = v.md.get_typed(&id, text).clone();
                            let refs: Vec<&markdown::Block> = parsed.blocks().collect();
                            v.chat_prose(ui, unit, key, &refs, size::PROSE, actions);
                        }
                        hird_core::message::Piece::Command(text) => command_chip(ui, &mut v.sel(unit), &p, text),
                        hird_core::message::Piece::Pasted { part, text, lines, code } => {
                            let open = v.ui.expansion.pasted.contains(&(key.clone(), item.id.clone(), *part));
                            if pasted_block(ui, &mut v, unit, &item.id, *part, text, *lines, *code, open) {
                                v.ui.expansion.toggle_pasted(key, &item.id, *part);
                            }
                        }
                    }
                }
                let files: Vec<(&hird_protocol::UploadId, Option<&String>, bool)> = u
                    .parts
                    .iter()
                    .filter_map(|x| match x {
                        InputPart::File(f) => Some((&f.upload_id, f.name.as_ref(), false)),
                        InputPart::Image(i) => Some((&i.upload_id, i.name.as_ref(), true)),
                        _ => None,
                    })
                    .collect();
                if !files.is_empty() {
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        for (up, name, image) in files {
                            let gone = t.missing_uploads.contains(up);
                            // The file's own name when the part carries it.
                            let name = name.cloned().unwrap_or_else(|| upload_name(up.as_str()));
                            if image && !gone {
                                let source = crate::images::ImageSource::Target(key.target.clone(), up.clone());
                                let response = ui.button(&name).on_hover_text("Open image");
                                if crate::ux::scroll_control(ui, response).clicked() {
                                    actions.push(Action::OpenImage(source, name));
                                }
                            } else {
                                chip(ui, &p, &name, image, gone);
                            }
                        }
                    });
                }
                if !context.is_empty() {
                    ui.add_space(4.0);
                    if context_disclosure(ui, &p, &item.id, &context, context_open, false) {
                        v.ui.expansion.toggle_context(key, &item.id);
                    }
                    if context_open {
                        context_body(ui, &mut v.sel(unit), &p, &context);
                    }
                }
            });
            if let Some(pending) = t.pending_of(&item.id) {
                send_state(ui, &p, key, pending, actions);
            }
            return Some(bubble);
        }
        Block::Task { index } => {
            let item = &t.items()[*index];
            let ItemBody::MeshReceived(r) = &item.body else { return None };
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.label(widgets::secondary(hird_core::requests::WORKER_FROM, &p));
                peer_link(ui, &p, v.state, v.attention, &r.from, Some(&r.message.id), false,
                    &format!("transcript.agent.{}.from", item.id), actions);
                ui.label(widgets::secondary(hird_core::agentcall::peer_suffix(&r.from), &p));
            });
            use hird_core::design::{space, transcript};
            ui.add_space(space::XS);
            widgets::faint_frame(&p).corner_radius(transcript::TASK_RADIUS)
                .inner_margin(Margin::symmetric(transcript::TASK_PAD_X as i8, transcript::TASK_PAD_Y as i8)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                let parsed = v.md.get(&item.id, &r.message.text, true).clone();
                let refs: Vec<&markdown::Block> = parsed.blocks().collect();
                v.chat_prose(ui, unit, key, &refs, size::PROSE, actions);
            });
        }
        Block::Prose { index } => {
            let item = &t.items()[*index];
            let ItemBody::AgentMessage(a) = &item.body else { return None };
            v.assistant_prose(ui, unit, key, item, &a.text, actions);
            if item.status == hird_protocol::ItemStatus::InProgress {
                // The cursor at the end of streaming prose.
                let (r, _) = ui.allocate_exact_size(vec2(8.0, 18.0), Sense::hover());
                ui.painter().rect_filled(Rect::from_min_size(r.min, vec2(7.0, 17.0)), 1.0, p.text2);
            }
        }
        Block::Copy { worker, item } => {
            let Some(source) = v.state.transcripts.get(worker) else { return None };
            let Some(index) = source.index_of(item) else { return None };
            // A request is anchored as its card only (transcript.card.<request id>).
            ui.push_id((worker, item), |ui| crate::cards::show(ui, &mut v, key, worker, source, index, now, actions));
        }
        Block::Wake { index } => wake_row(ui, &p, v.state, key, &t.items()[*index], zone, actions),
        Block::Card { index } => {
            let top = ui.cursor().min;
            crate::cards::show(ui, &mut v, key, key, t, *index, now, actions);
            let rect = Rect::from_min_max(top, pos2(ui.max_rect().right(), ui.min_rect().bottom()));
            v.sel(unit).whole(ui, rect);
        }
        Block::Handoff { index } => {
            let item = &t.items()[*index];
            let ItemBody::Handoff(h) = &item.body else { return None };
            if let Some(text) = &h.transcript {
                let parsed = v.md.get(&item.id, text, true).clone();
                let refs: Vec<&markdown::Block> = parsed.blocks().collect();
                markdown::show(ui, &mut v.sel(unit), &refs, &p, p.text2, size::PROSE - 1.0);
            }
            ui.add_space(10.0);
            let src = v.state.summary(&ThreadKey::new(key.target.clone(), h.forked_from.clone())).map_or_else(|| h.forked_from.to_string(), |s| s.title.clone());
            let label = format!("Inherited from {src} · read-only above this line");
            let g = ui.fonts_mut(|f| f.layout_no_wrap(label, theme::ui(size::SMALL), p.text2));
            let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 20.0), Sense::hover());
            let gx = r.center().x - g.size().x / 2.0;
            ui.painter().hline(r.left()..=gx - 10.0, r.center().y, egui::Stroke::new(1.0, p.border));
            ui.painter().hline(gx + g.size().x + 10.0..=r.right(), r.center().y, egui::Stroke::new(1.0, p.border));
            ui.painter().galley(pos2(gx, r.center().y - g.size().y / 2.0), g, p.text2);
        }
        Block::Compaction { index, summary } => {
            use hird_core::design::{line, row, space, text};
            let item = &t.items()[*index];
            let Some((label, at, complete)) = hird_core::activity::compaction(item) else { return None };
            let label = at.map_or_else(|| label.to_owned(), |at| format!("{label} · {}", hird_core::time::message_time(now, at, zone)));
            let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), row::TWO), Sense::hover());
            let mut job = egui::text::LayoutJob::simple(label, theme::ui(text::CAPTION.size), p.text2, (rect.width() - 2.0 * space::M).max(0.0));
            job.wrap.max_rows = 1;
            let galley = ui.fonts_mut(|f| f.layout_job(job));
            let text_rect = Rect::from_center_size(rect.center(), galley.size());
            if complete {
                let stroke = egui::Stroke::new(line::HAIRLINE, p.border);
                for (left, right) in [(rect.left(), text_rect.left() - space::M), (text_rect.right() + space::M, rect.right())] {
                    if left < right {
                        ui.painter().hline(left..=right, rect.center().y, stroke);
                    }
                }
            }
            v.sel(unit).paint(ui, text_rect.min, galley, p.text2);
            crate::ux_side::record_visible(ui, format!("transcript.compaction.{}", item.id), crate::anchors::Anchor {
                visual: rect, hit: None, text: Some(text_rect),
            });
            if let Some(summary) = summary {
                let gap = ui.spacing().item_spacing.y;
                activity_line(ui, &mut v, key, t, summary, unit, now, gap, actions);
            }
        }
        Block::Run { lines } => {
            let prose_gap = ui.spacing().item_spacing.y;
            ui.spacing_mut().item_spacing.y = 0.0;
            let measure = ui.ctx().data(|d| d.get_temp::<Vec<OpeningRunRow>>(opening_run_rows_id()).is_some());
            let mut rows = Vec::new();
            for (n, l) in lines.iter().enumerate() {
                let rect = activity_line(ui, &mut v, key, t, l, line_unit(unit, n, l), now, prose_gap, actions);
                if measure {
                    rows.push(OpeningRunRow { item: l.id.clone(), part: l.diff.map_or(0, |diff| diff.file), rect });
                }
            }
            if measure {
                ui.ctx().data_mut(|d| d.get_temp_mut_or_default::<Vec<OpeningRunRow>>(opening_run_rows_id()).extend(rows));
            }
        }
        Block::Folded { first, text, failed, script, .. } => {
            render_folded_block(ui, &mut v, key, Some(unit), first, text, *failed, script.as_ref(), actions);
        }
        Block::TurnChanges { turn, totals, expanded, items } => {
            render_turn_changes_block(ui, &mut v, key, Some(unit), turn, totals, *expanded, items, actions);
        }
        Block::Worked { turn, text, failed, error, expanded } => {
            render_worked_block(ui, &mut v, key, t, turn, text, steps, *failed, error.as_deref(), *expanded);
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn render_turn_changes_block(
    ui: &mut egui::Ui,
    v: &mut View<'_>,
    key: &ThreadKey,
    unit: Option<Unit>,
    turn: &hird_protocol::TurnId,
    totals: &hird_core::diff::TurnTotals,
    expanded: bool,
    items: &[hird_protocol::ItemId],
    actions: &mut Vec<Action>,
) -> bool {
    let p = v.p;
    let mut sel = unit.map(|unit| v.sel(unit));
    let resp = line_row(
        ui,
        sel.as_mut(),
        &p,
        Row {
            state_mark: None,
            mark: LineMark::Tool,
            text: &totals.text(),
            highlighted: false,
            folded: true,
            counts: Some((totals.added, totals.removed)),
            failures: None,
            prompt: false,
            trailer: Some(if expanded { "hide all" } else { "show all" }),
            open: None,
            label: None,
            running: false,
            anchor: None,
            names: Vec::new(),
            context_menu: false,
        },
        actions,
    );
    crate::anchors::record_visible(ui.ctx(), ui.clip_rect(), format!("transcript.row.~changes:{turn}"), crate::anchors::Anchor { visual: resp.rect, hit: Some(resp.rect), text: None });
    if resp.clicked() {
        v.ui.expansion.toggle_turn(key, turn, items);
        ui.ctx().data_mut(|d| d.insert_temp(file_summary_id(key), turn.clone()));
        ui.ctx().request_repaint();
        return expanded;
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn render_folded_block(
    ui: &mut egui::Ui,
    v: &mut View<'_>,
    key: &ThreadKey,
    unit: Option<Unit>,
    first: &hird_protocol::ItemId,
    text: &str,
    failed: bool,
    script: Option<&hird_core::activity::ScriptGroup>,
    actions: &mut Vec<Action>,
) -> bool {
    let p = v.p;
    let open = v.ui.expansion.runs.contains(&(key.clone(), first.clone()));
    // A script group leads with the shell prompt (a spinner while one runs) and keeps
    // its failures in the failed colour after the text, not as the failed mark (P752).
    let (state_mark, failures, running) = match script {
        Some(s) => (None, s.failures(), s.running),
        None => (failed.then_some(Mark::Failed), None, false),
    };
    let mut sel = unit.map(|unit| v.sel(unit));
    let resp = line_row(
        ui,
        sel.as_mut(),
        &p,
        Row {
            state_mark,
            mark: LineMark::Other,
            text,
            highlighted: false,
            folded: true,
            counts: None,
            failures,
            prompt: script.is_some(),
            trailer: None,
            open: Some(open),
            label: open.then_some(hird_core::activity::GENERIC_HOLDS),
            running,
            anchor: None,
            names: Vec::new(),
            context_menu: false,
        },
        actions,
    );
    crate::anchors::record_visible(ui.ctx(), ui.clip_rect(), format!("transcript.row.~folded:{first}"), crate::anchors::Anchor { visual: resp.rect, hit: Some(resp.rect), text: None });
    if resp.clicked() {
        v.ui.expansion.toggle_run(key, first);
        return open;
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn render_worked_block(
    ui: &mut egui::Ui,
    v: &mut View<'_>,
    key: &ThreadKey,
    t: &Transcript,
    turn: &hird_protocol::TurnId,
    text: &str,
    steps: usize,
    failed: bool,
    error: Option<&str>,
    expanded: bool,
) -> bool {
    let p = v.p;
    if crate::messages::worked_line(ui, &p, text, steps, failed, error, expanded, turn.as_str()).clicked() {
        v.ui.worked.toggle(key, turn);
        // Closing a turn whose "show all" is open closes that too, or it would stay open.
        if expanded && v.ui.expansion.turns.contains(&(key.clone(), turn.clone())) {
            let items: Vec<hird_protocol::ItemId> = t.items().iter().filter(|i| &i.turn_id == turn).map(|i| i.id.clone()).collect();
            v.ui.expansion.toggle_turn(key, turn, &items);
            if v.ui.worked.is_open(key, turn) {
                v.ui.worked.toggle(key, turn);
            }
        }
        return expanded;
    }
    false
}

/// Draw a pinned group header (`Block::Worked`, open `Block::Folded`, or open `Block::TurnChanges`)
/// in the sticky overlay, returning `true` when clicked to collapse its group.
fn render_sticky_group_header(
    ui: &mut egui::Ui,
    v: &mut View<'_>,
    key: &ThreadKey,
    t: &Transcript,
    b: &Block,
    steps: usize,
    actions: &mut Vec<Action>,
) -> bool {
    match b {
        Block::Folded { first, text, failed, script, .. } => {
            render_folded_block(ui, v, key, None, first, text, *failed, script.as_ref(), actions)
        }
        // Only the line itself is pinned; a failed turn's error scrolls with the content.
        Block::Worked { turn, text, failed, expanded, .. } => {
            render_worked_block(ui, v, key, t, turn, text, steps, *failed, None, *expanded)
        }
        Block::TurnChanges { turn, totals, expanded, items } => {
            render_turn_changes_block(ui, v, key, None, turn, totals, *expanded, items, actions)
        }
        _ => false,
    }
}

/// A pinned header drawn shorter than its block: a failed turn's line without its error.
fn pins_header_only(b: &Block) -> bool {
    matches!(b, Block::Worked { error: Some(_), .. })
}

/// Under the echo of a sent message (D165): "Sending…" quietly in the line kept free under it
/// (nothing moves when it goes); a failed send's error with **Edit** and **Retry**; an unknown
/// outcome's sentence with **Edit** and **Dismiss** — never a Retry.
fn send_state(ui: &mut egui::Ui, p: &Palette, key: &ThreadKey, pending: &hird_core::sending::Pending, actions: &mut Vec<Action>) {
    let Some(note) = pending.note() else { return };
    let control = |ui: &mut egui::Ui, label: &str| {
        let response = widgets::plain(ui, p, label, None);
        crate::ux_side::record_visible(ui, format!("transcript.send.{}.{}", pending.item, label.to_ascii_lowercase()), crate::ux::Painted::same(response.rect));
        response
    };
    if !pending.settled() {
        let drawn = ui.min_rect();
        let g = ui.fonts_mut(|f| f.layout_no_wrap(note, theme::ui(size::SMALL - 0.5), p.text2));
        let at = pos2(drawn.right() - g.size().x - 2.0, drawn.bottom() + (crate::messages::STAMP_LINE - g.size().y) / 2.0);
        ui.painter().galley(at, g, p.text2);
        return;
    }
    ui.add_space(4.0);
    ui.with_layout(egui::Layout::top_down(egui::Align::Max), |ui| {
        ui.horizontal(|ui| {
            use hird_core::design::{icon, space, text};
            ui.spacing_mut().item_spacing.x = space::S;
            crate::ux::status_glyph(ui, if pending.can_retry() { icon::ERROR } else { icon::QUESTION }, if pending.can_retry() { p.failed } else { p.text2 }, text::CAPTION.line);
            ui.label(widgets::secondary(note, p));
        });
        ui.add_space(2.0);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if pending.can_retry() {
                if control(ui, "Retry").clicked() {
                    actions.push(Action::RetrySend(key.clone(), pending.item.clone()));
                }
            } else if control(ui, "Dismiss").clicked() {
                actions.push(Action::DismissSend(key.clone(), pending.item.clone()));
            }
            if control(ui, "Edit").clicked() {
                actions.push(Action::EditSend(key.clone(), pending.item.clone()));
            }
        });
    });
}

fn upload_name(id: &str) -> String {
    id.rsplit('/').next().unwrap_or(id).to_owned()
}

fn chip(ui: &mut egui::Ui, p: &Palette, name: &str, image: bool, gone: bool) {
    egui::Frame::NONE.fill(p.raised).corner_radius(5).inner_margin(Margin::symmetric(8, 4)).show(ui, |ui| {
        ui.horizontal(|ui| {
            let c = if gone { p.text2 } else { p.text };
            widgets::icon(ui, 15.0, |pa, ce, d| if image && !gone { icons::image(pa, ce, d, c) } else { icons::file(pa, ce, d, c, gone) });
            ui.label(egui::RichText::new(name).color(c));
            if gone {
                ui.label(widgets::secondary("· no longer on the target", p));
            }
        });
    });
}

/// A `!command` the user ran (P346): the prompt icon and the command in mono, a status badge
/// at the right (a spinner and Stop while it runs; ✓ or ✗, the exit code and the duration
/// once done), and its output below on a code surface, folded to about twelve lines.
#[allow(clippy::too_many_arguments, reason = "one block of the transcript")]
fn command_block(ui: &mut egui::Ui, v: &mut View<'_>, key: &ThreadKey, t: &Transcript, cb: &hird_core::shell_block::CommandBlock, anchor: &hird_protocol::ItemId, unit: Unit, actions: &mut Vec<Action>) {
    use crate::{ux, ux_side};
    use hird_core::design::{control, icon, radius, row, sheet::ButtonVariant::Quiet, space, text};
    use hird_core::shell_block::{HIDE, RUNNING, STOP, STOP_HINT, TRUNCATED, fold, show_all_label};

    let p = v.p.on_panel();
    let open = v.ui.expansion.lines.contains(&(key.clone(), anchor.clone()));
    let can_stop = cb.running
        && t.active_turn.as_ref() == Some(&cb.turn)
        && t.effective.as_ref().is_some_and(|e| hird_protocol::has_capability(&e.capabilities, &hird_protocol::Capability::Interrupt));
    let output = fold(&cb.output, open);
    let expandable = fold(&cb.output, false).hidden > 0;
    let id = ui.scope_id().with(("command-block", anchor));
    let raw_tool = cb.call.as_ref().and_then(|id| t.item(id)).and_then(|item| match &item.body {
        ItemBody::ToolCall(tool) if hird_core::activity::has_raw_tool_payload(tool) => Some((&item.id, tool)),
        _ => None,
    });
    let mut context = None;
    let block = egui::Frame::NONE.fill(v.p.code_bg).corner_radius(radius::CARD)
        .inner_margin(Margin::symmetric(row::PAD_X as i8, space::S as i8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = space::XS;
            ui.horizontal(|ui| {
                ui.set_height(control::HEIGHT);
                ui.spacing_mut().item_spacing.x = space::S;
                ux::status_glyph(ui, icon::TERMINAL, p.shell, control::HEIGHT);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if can_stop {
                        let button = ux::ButtonText { variant: Quiet, label: STOP, hint: None };
                        let stop = ux::button_with_id(ui, &p, &button, true, Some(id.with("stop")));
                        ux_side::record_visible(ui, format!("transcript.command.{anchor}.stop"), ux::Painted::same(stop.rect));
                        if stop.on_hover_text(STOP_HINT).clicked() {
                            actions.push(Action::Stop(key.clone()));
                        }
                    }
                    if cb.running {
                        ui.label(widgets::secondary(RUNNING, &p));
                        widgets::icon(ui, row::ICON, |pa, c, d| icons::spinner(pa, c, d, p.running));
                    } else {
                        if let Some(badge) = cb.badge() {
                            ui.label(egui::RichText::new(badge).font(ux::font(text::CAPTION)).color(p.text2));
                        }
                        if let Some(ok) = cb.ok() {
                            ux::status_glyph(ui, if ok { icon::CHECK } else { icon::CLOSE }, if ok { p.done } else { p.failed }, control::HEIGHT);
                        }
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        let g = command_text(ui, &cb.command, p.text);
                        let r = v.sel(unit).label(ui, g, p.text);
                        if raw_tool.is_some() {
                            let rect = ux::trim_hit_width(ui, r.rect.with_max_y(r.rect.top() + control::HEIGHT));
                            let response = ux::interact(ui, rect, id.with("context"), Sense::click());
                            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &cb.command));
                            if response.has_focus() && ux::fully_visible(&response) {
                                ux::focus_ring(ui.painter(), rect, p.focus);
                            }
                            ux_side::record_visible(ui, format!("transcript.command.{anchor}.context"), ux::Painted::same(rect));
                            context = Some(response);
                        }
                        if let Some(cwd) = &cb.cwd {
                            r.on_hover_text(format!("Ran in {cwd}"));
                        }
                    });
                });
            });
            if output.total > 0 {
                let start = ui.next_widget_position();
                let available = ui.available_width();
                let copy_width = markdown::copy_width(ui);
                let mut job = command_text(ui, output.shown, p.text);
                // Keep the temporary copy control clear of the first visible lines.
                if job.size().x > available - copy_width - space::S {
                    job = ui.scope(|ui| {
                        ui.set_max_width((available - copy_width - space::S).max(1.0));
                        command_text(ui, output.shown, p.text)
                    }).inner;
                }
                let painted = v.sel(unit).label(ui, job, p.text);
                let rect = egui::Rect::from_min_max(start - egui::vec2(0.0, space::S), egui::pos2(start.x + available + space::S, painted.rect.bottom()));
                if let Some(copy) = markdown::copy_button_box(ui, &p, rect, &cb.output, id.with("copy")) {
                    ux_side::record_visible(ui, format!("transcript.command.{anchor}.copy"), copy);
                }
            }
            if expandable {
                let label = if open { HIDE.to_owned() } else { show_all_label(output.total) };
                let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), row::ACTIVITY), egui::Sense::hover());
                if ux_side::disclosure(ui, &p, rect, id.with("fold"), &format!("transcript.command.{anchor}.fold"), &label, open).clicked() {
                    v.ui.expansion.toggle_line(key, anchor);
                }
            }
            if cb.truncated {
                ui.label(widgets::secondary(TRUNCATED, &p));
            }
        });
    ux_side::record_visible(ui, format!("transcript.command.{anchor}"), crate::anchors::Anchor { visual: block.response.rect, hit: None, text: None });
    if let Some((item, tool)) = raw_tool
        && let Some(context) = context
    {
        let raw_open = v.ui.expansion.raw.contains(&(key.clone(), item.clone()));
        let toggled = tool_raw_menu(ui, &p, &context, raw_open);
        if toggled {
            v.ui.expansion.toggle_raw(key, item);
        }
        if raw_open ^ toggled {
            raw_tool_detail(ui, v, unit, item, tool);
        }
    }
}

/// Monospace command and output use the same line grid.
fn command_text(ui: &egui::Ui, content: &str, ink: egui::Color32) -> std::sync::Arc<egui::Galley> {
    use hird_core::design::text;
    let format = egui::TextFormat {
        font_id: theme::mono(text::MONO.size),
        line_height: Some(text::MONO.line),
        color: ink,
        ..Default::default()
    };
    let mut job = egui::text::LayoutJob::simple_format(content.to_owned(), format);
    job.wrap.max_width = ui.available_width().max(1.0);
    ui.fonts_mut(|fonts| fonts.layout_job(job))
}

/// A command the user ran ("/model opus", "!ls"): a compact monochrome chip, its text
/// selectable.
fn command_chip(ui: &mut egui::Ui, sc: &mut SelCx<'_>, p: &Palette, text: &str) {
    ui.horizontal(|ui| {
        egui::Frame::NONE.fill(p.raised).corner_radius(5).inner_margin(Margin::symmetric(8, 3)).show(ui, |ui| {
            let font = theme::mono(size::MONO);
            let g = ui.fonts_mut(|f| f.layout(text.to_owned(), font, p.text, (ui.available_width() - 16.0).max(40.0)));
            sc.label(ui, g, p.text);
        });
    });
}

/// Pasted text in a user message: "Pasted text · N lines", collapsed; opened, the text as it
/// was pasted — plain text, or code when the paste is a fenced block. Returns true when its
/// header was clicked.
#[allow(clippy::too_many_arguments)]
fn pasted_block(ui: &mut egui::Ui, v: &mut View<'_>, unit: Unit, item: &hird_protocol::ItemId, part: usize, text: &str, lines: usize, code: bool, open: bool) -> bool {
    use hird_core::design::{radius, row, space};
    let p = v.p.on_panel();
    egui::Frame::NONE.fill(v.p.code_bg).corner_radius(radius::CARD).show(ui, |ui| {
        ui.set_width(ui.available_width());
        let anchor = format!("transcript.markup.{item}.paste.{part}");
        let id = ui.scope_id().with(("pasted", item, part));
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), row::ACTIVITY), Sense::hover());
        let clicked = crate::ux_side::disclosure(ui, &p, rect, id, &anchor, &hird_core::message::pasted_label(lines), open).clicked();
        if open {
            egui::Frame::NONE.inner_margin(Margin::symmetric(space::M as i8, space::S as i8)).show(ui, |ui| {
                if code {
                    let id = hird_protocol::ItemId::new(format!("{item}#paste{part}"));
                    let parsed = v.md.get(&id, text, true).clone();
                    let refs: Vec<&markdown::Block> = parsed.blocks().collect();
                    markdown::show(ui, &mut v.sel(unit), &refs, &p, p.text, size::PROSE);
                } else {
                    let top = ui.next_widget_position();
                    let width = ui.available_width();
                    let room = (width - markdown::copy_width(ui) - space::S).max(1.0);
                    let g = ui.fonts_mut(|f| f.layout(bounded(text), theme::ui(size::PROSE - 1.0), p.text, room));
                    let body = v.sel(unit).label(ui, g, p.text);
                    let overlay = Rect::from_min_max(top - vec2(0.0, space::S), pos2(top.x + width + space::S, body.rect.bottom()));
                    if let Some(copy) = markdown::copy_button_box(ui, &p, overlay, text, id.with("copy")) {
                        crate::ux_side::record_visible(ui, format!("{anchor}.copy"), copy);
                    }
                }
            });
        }
        clicked
    }).inner
}

/// The "Context" disclosure of a user message or of a context-only message.
fn context_disclosure(ui: &mut egui::Ui, p: &Palette, item: &hird_protocol::ItemId, ctx: &[hird_core::message::Context<'_>], open: bool, standalone: bool) -> bool {
    let label = if standalone && ctx.len() == 1 { ctx[0].label.to_owned() } else { hird_core::message::context_label(ctx.len()) };
    let id = ui.scope_id().with(("context", item));
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), hird_core::design::row::ACTIVITY), Sense::hover());
    crate::ux_side::disclosure(ui, &p.on_panel(), rect, id, &format!("transcript.markup.{item}.context"), &label, open).clicked()
}

/// What the harness added for the model, each part under its name, as plain text.
fn context_body(ui: &mut egui::Ui, sc: &mut SelCx<'_>, p: &Palette, ctx: &[hird_core::message::Context<'_>]) {
    egui::Frame::NONE.inner_margin(Margin { left: 16, right: 0, top: 2, bottom: 4 }).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 3.0;
        for (n, c) in ctx.iter().enumerate() {
            if n > 0 {
                ui.add_space(4.0);
            }
            sc.text(ui, c.label, theme::bold(size::SMALL), p.text2);
            sc.text(ui, &bounded(c.text), theme::ui(size::SMALL + 0.5), p.text2);
        }
    });
}

fn matching_mesh_item(state: &hird_core::state::AppState, key: &ThreadKey, message: &hird_protocol::MessageId) -> Option<hird_protocol::ItemId> {
    state.transcripts.get(key)?.items().iter().find_map(|i| match &i.body {
        ItemBody::MeshReceived(r) if &r.message.id == message => Some(i.id.clone()),
        ItemBody::MeshSent(s) if &s.message.id == message => Some(i.id.clone()),
        _ => None,
    })
}

/// A peer's name as a link: following it opens the other thread at the matching item.
fn peer_link(
    ui: &mut egui::Ui, p: &Palette, state: &hird_core::state::AppState, map: &AttentionMap,
    peer: &hird_protocol::MeshPeer, message: Option<&hird_protocol::MessageId>, gone: bool,
    anchor: &str, actions: &mut Vec<Action>,
) {
    let title = hird_core::agentcall::compact_label(peer.title.as_deref().unwrap_or(peer.address.as_str()));
    let key = state.key_of(&peer.address).filter(|_| !gone);
    let identity = InlineAgent::peer(state, map, peer);
    let response = crate::agents_ui::inline_name(ui, p, &identity, &title, hird_core::design::text::UI, anchor, key.is_some());
    if response.clicked() && let Some(key) = key {
        let at = message.and_then(|message| matching_mesh_item(state, &key, message));
        actions.push(Action::OpenAt(key, at));
    }
}

/// One activity line's look.
#[derive(Clone)]
struct Row<'a> {
    state_mark: Option<Mark>,
    mark: LineMark,
    text: &'a str,
    highlighted: bool,
    folded: bool,
    /// Lines added and removed, in the git colours after the text.
    counts: Option<(u32, u32)>,
    /// A script group's failures ("2 failed"), in the failed colour after the text (P752).
    failures: Option<String>,
    /// The slot holds the shell prompt (a script group, P752) unless failed or running.
    prompt: bool,
    /// A quiet word at the end ("show all").
    trailer: Option<&'a str>,
    /// The line opens to show more: `Some(true)` while it is open (D158). It then ends in
    /// `Hide`; closed, in what it holds (`label`).
    open: Option<bool>,
    /// What it holds (`14 lines`, `reasoning`, `diff`, `Details`).
    label: Option<&'a str>,
    /// A step under way: the spinner in its slot.
    running: bool,
    /// Its anchor id (forced states in screenshot variants find it by this).
    anchor: Option<&'a str>,
    /// Agent names, with their byte ranges and link destinations.
    names: Vec<InlineName>,
    context_menu: bool,
}

/// An activity row's rect in the column `ui` lays out: its fill reaches 8 beyond the column on
/// each side, so its text sits on the column's edge (spec-shell §4).
fn activity_rect(ui: &mut egui::Ui) -> Rect {
    use hird_core::design::{row as drow, space};
    let (alloc, _) = ui.allocate_exact_size(vec2(ui.available_width(), drow::ACTIVITY), Sense::hover());
    alloc.expand2(vec2(space::S, 0.0))
}

/// An activity line: one quiet row (the `ux` step line). No chevron, no dot: the slot holds a
/// semantic mark only (failure, a running spinner, a mesh direction); a line that opens ends in
/// what it holds, `Hide` while open. Its text is selectable (a drag selects; a click still
/// expands it).
#[allow(clippy::needless_pass_by_value, reason = "a row is built for this call")]
fn line_row(ui: &mut egui::Ui, mut sc: Option<&mut SelCx<'_>>, p: &Palette, row: Row<'_>, actions: &mut Vec<Action>) -> egui::Response {
    let clickable = row.folded || row.open.is_some();
    let focusable = clickable || row.context_menu;
    let rect = activity_rect(ui);
    let id = ui.auto_id_with(("activity-line", row.anchor.unwrap_or(row.text)));
    let resp = crate::ux::interact(ui, crate::ux::trim_hit_width(ui, rect), id, if focusable { Sense::click() } else { Sense::hover() });
    let mut st = if clickable { crate::ux::interaction(&resp) } else {
        hird_core::design::Interaction { focused: focusable && resp.has_focus(), ..Default::default() }
    };
    st.selected = row.highlighted;
    if let Some(a) = row.anchor {
        st = crate::ux::with_forced(ui.ctx(), a, st);
    }
    let mark = match (row.state_mark, row.mark) {
        (Some(Mark::Failed), _) => crate::ux::StepMark::Failed,
        _ if row.running => crate::ux::StepMark::Running,
        _ if row.prompt => crate::ux::StepMark::Prompt,
        (_, LineMark::Sent) => crate::ux::StepMark::Out,
        (_, LineMark::Received) => crate::ux::StepMark::In,
        _ => crate::ux::StepMark::None,
    };
    let counts = row.counts.map(|(a, r)| hird_core::diff::counts(a, r));
    let active = st.hovered || st.focused;
    let label = match row.open {
        Some(open) => row.label.map(|l| (hird_core::activity::step_label(l, open), hird_core::activity::step_label_at(l, open, active).is_some(), open)),
        None => row.trailer.or(row.label).map(|l| (l, true, false)),
    };
    let (_, names) = crate::ux::step_line(ui, p, rect, st, mark, row.text, &row.names, counts, row.failures.as_deref(), label,
        &mut |ui, at, g, c| match sc.as_deref_mut() {
            Some(sc) => sc.paint(ui, at, g, c),
            None => { ui.painter().galley(at, g, c); }
        });
    for (index, logo, label) in names {
        let peer = &row.names[index];
        let text = &row.text[peer.range.clone()];
        let anchor = format!("{}.agent.{index}", row.anchor.unwrap_or("transcript.row"));
        crate::agents_ui::inline_logo(ui, p, &peer.agent, text, logo, &anchor);
        let hit = label.union(logo);
        crate::ux_side::record_visible(ui, anchor, crate::anchors::Anchor {
            visual: hit, hit: peer.key.as_ref().map(|_| hit), text: Some(label),
        });
        #[cfg(test)]
        ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique(("test-link", text)), hit));
        if let Some(key) = &peer.key {
            let link = crate::ux::interact(ui, hit, id.with(("link", index)), Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            link.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Link, true, text));
            if link.hovered() || (link.has_focus() && crate::ux::fully_visible(&link)) {
                ui.painter().hline(label.x_range(), label.bottom(), egui::Stroke::new(hird_core::design::line::HAIRLINE, p.text));
            }
            if link.clicked() {
                actions.push(Action::OpenAt(key.clone(), peer.at.clone()));
            }
        }
    }
    if focusable {
        resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, row.open == Some(true), row.text));
    }
    if clickable {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    }
}

const PILL_H: f32 = 18.0;

/// A pill's width at `font`: logo, label, and its machine.
fn pill_size(ui: &egui::Ui, pill: &hird_core::agentcall::Pill, font: &egui::FontId, p: &Palette) -> (f32, std::sync::Arc<egui::Galley>, Option<std::sync::Arc<egui::Galley>>) {
    let label = ui.fonts_mut(|f| f.layout_no_wrap(pill.label.clone(), font.clone(), p.text));
    let machine = pill.machine.as_ref().map(|m| ui.fonts_mut(|f| f.layout_no_wrap(format!("· {m}"), font.clone(), p.text2)));
    let w = 8.0 + crate::agents_ui::INLINE_NAME_INSET + label.size().x + machine.as_ref().map_or(0.0, |g| g.size().x + 4.0) + 8.0;
    (w, label, machine)
}

/// Draws one pill with its left edge at `x` on the row centred at `cy`: the harness logo, the
/// title, the machine; a pill that opens a thread is a link (hover fill, pointing hand), one
/// that does not is drawn the same, muted. Returns its width.
#[allow(clippy::too_many_arguments)]
fn draw_pill(
    ui: &mut egui::Ui, sc: &mut SelCx<'_>, p: &Palette, pill: &hird_core::agentcall::Pill,
    identity: &InlineAgent, rect: Rect, font: &egui::FontId, anchor: &str, actions: &mut Vec<Action>,
) {
    use crate::agents_ui::{INLINE_LOGO, INLINE_NAME_INSET};
    use hird_core::design::space;
    let (_, label, machine) = pill_size(ui, pill, font, p);
    #[cfg(test)]
    ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique(("test-pill", pill.label.as_str())), rect));
    let hovered = pill.key.is_some() && ui.rect_contains_pointer(rect);
    let fill = if hovered { p.selected } else { p.faint };
    ui.painter().rect_filled(rect, PILL_H / 2.0, fill);
    let logo = Rect::from_center_size(pos2(rect.left() + space::S + INLINE_LOGO / 2.0, rect.center().y), vec2(INLINE_LOGO, INLINE_LOGO));
    crate::agents_ui::inline_logo(ui, p, identity, &pill.label, logo, anchor);
    let tx = rect.left() + space::S + INLINE_NAME_INSET;
    let ty = rect.center().y - label.size().y / 2.0;
    let ink = Rect::from_min_size(pos2(tx, ty), label.size());
    sc.paint(ui, ink.min, label, p.text);
    if let Some(m) = machine {
        sc.paint(ui, pos2(ink.right() + space::XS, ty), m, p.text2);
    }
    crate::ux_side::record_visible(ui, anchor, crate::anchors::Anchor {
        visual: rect, hit: pill.key.as_ref().map(|_| rect), text: Some(ink),
    });
    if let Some(k) = &pill.key {
        let id = ui.scope_id().with(anchor);
        let resp = crate::ux::interact(ui, rect, id, Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Link, true, &pill.label));
        if resp.has_focus() && crate::ux::fully_visible(&resp) {
            crate::ux::focus_ring(ui.painter(), rect, p.focus);
        }
        if resp.clicked() {
            actions.push(Action::OpenAt(k.clone(), pill.at.clone()));
        }
    }
}

/// An open step's body: under the step's text (the column's edge + 24), 8 below the line.
/// An open step's body: 4 above it, 8 below it (the ruling for both renderers), its text 24
/// in (the step's slot and gap).
const BODY_MARGIN: Margin = Margin { left: 24, right: 0, top: 4, bottom: 8 };

#[allow(clippy::too_many_arguments)]
fn activity_line(ui: &mut egui::Ui, v: &mut View<'_>, key: &ThreadKey, t: &Transcript, l: &ActivityLine, unit: Unit, now: i64, prose_gap: f32, actions: &mut Vec<Action>) -> Rect {
    let p = v.p;
    let item = &t.items()[l.index];
    if l.mark == LineMark::Thought && let Some(text) = thought_text(item) {
        return thought_line(ui, v, key, item, l, unit, text, prose_gap, actions);
    }
    let state_mark = if l.failed { Some(Mark::Failed) } else { None };
    let thread_cwd = v.state.summary(key).map(|s| s.cwd.as_str());
    let holds = hird_core::activity::holds_with_cwd(Some(t), thread_cwd, item, l);
    let raw_tool = match &item.body {
        ItemBody::ToolCall(tool) if l.diff.is_none_or(|d| d.file == 0) && hird_core::activity::has_raw_tool_payload(tool) => Some(tool),
        _ => None,
    };
    // One row grammar for every step (spec-shell §4): an agent call reads as one line like a
    // mesh row, its agent's name a link.
    let (text, names) = match &l.call {
        Some(call) => {
            let mut call = call.clone();
            if l.failed && let ItemBody::ToolCall(tc) = &item.body {
                call.lead = failed_call_label(tc).to_owned();
            }
            let (text, peers) = call.one_line_names();
            let names = peers.into_iter().map(|(range, pill)| InlineName {
                range, agent: InlineAgent::pill(v.state, v.attention, pill), key: pill.key.clone(), at: pill.at.clone(),
            }).collect();
            (text, names)
        }
        None if matches!(item.body, ItemBody::MeshSent(_) | ItemBody::MeshReceived(_) | ItemBody::MeshWait(_)) => {
            let message = match &item.body {
                ItemBody::MeshSent(s) => Some(&s.message.id),
                ItemBody::MeshReceived(r) => Some(&r.message.id),
                _ => None,
            };
            if let Some(mut line) = hird_core::activity::mesh_line(v.state, v.attention, item) {
                for name in &mut line.names {
                    name.at = name.key.as_ref().and_then(|peer| message.and_then(|id| matching_mesh_item(v.state, peer, id)));
                }
                (line.text, line.names)
            } else {
                (l.text.clone(), Vec::new())
            }
        }
        None => (l.text.clone(), Vec::new()),
    };
    let anchor = match l.diff {
        Some(d) => format!("transcript.row.{}#{}", l.id, d.file),
        None => format!("transcript.row.{}", l.id),
    };
    let resp = line_row(
        ui,
        Some(&mut v.sel(unit)),
        &p,
        Row {
            anchor: Some(&anchor),
            state_mark,
            mark: l.mark,
            text: &text,
            highlighted: l.highlighted,
            folded: false,
            counts: l.diff.map(|d| (d.added, d.removed)),
            failures: None,
            prompt: false,
            trailer: None,
            open: holds.as_ref().map(|_| l.expanded),
            label: holds.as_deref(),
            running: l.in_progress,
            names,
            context_menu: raw_tool.is_some(),
        },
        actions,
    );
    crate::anchors::record_visible(ui.ctx(), ui.clip_rect(), anchor, crate::anchors::Anchor {
        visual: resp.rect, hit: (holds.is_some() || raw_tool.is_some()).then_some(resp.rect), text: None,
    });
    // An item being gone to: where its row is inside its block (the first, for a diff's files).
    if ui.ctx().data(|d| d.get_temp::<hird_protocol::ItemId>(pin_watch_id())).is_some_and(|w| w == l.id) {
        ui.ctx().data_mut(|d| {
            if d.get_temp::<f32>(pin_row_id()).is_none() {
                d.insert_temp(pin_row_id(), resp.rect.top());
            }
        });
    }
    if resp.clicked() && holds.is_some() {
        match l.diff {
            Some(d) => v.ui.expansion.toggle_file(key, &l.id, d.file),
            None => v.ui.expansion.toggle_line(key, &l.id),
        }
    }
    let raw_open = v.ui.expansion.raw.contains(&(key.clone(), l.id.clone()));
    let toggle_raw = raw_tool.is_some() && tool_raw_menu(ui, &p, &resp, raw_open);
    if toggle_raw {
        v.ui.expansion.toggle_raw(key, &l.id);
    }
    if l.expanded {
        activity_detail(ui, v, key, t, l, unit, now, prose_gap, actions);
    }
    if let Some(tool) = raw_tool.filter(|_| raw_open ^ toggle_raw) {
        raw_tool_detail(ui, v, unit, &l.id, tool);
    }
    resp.rect.with_max_y(ui.next_widget_position().y.max(resp.rect.bottom()))
}

/// A thought: the brain mark in the step's slot, then its words as muted prose — no title,
/// nothing to open (thoughts-split-groups).
#[allow(clippy::too_many_arguments)]
fn thought_line(ui: &mut egui::Ui, v: &mut View<'_>, key: &ThreadKey, item: &hird_protocol::Item, l: &ActivityLine, unit: Unit, text: &str, prose_gap: f32, actions: &mut Vec<Action>) -> Rect {
    use hird_core::design::{icon, space, text as type_};
    let p = v.p;
    let top = ui.next_widget_position();
    let fill = if l.highlighted { p.selected } else { egui::Color32::TRANSPARENT };
    let r = egui::Frame::NONE.fill(fill).corner_radius(4).inner_margin(Margin { left: 0, right: 0, top: 4, bottom: 4 }).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = space::S;
            crate::ux::status_glyph(ui, icon::BRAIN, p.text2, type_::UI.line);
            ui.vertical(|ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = prose_gap;
                v.step_prose(ui, unit, key, item, text, actions);
            });
        });
    });
    let rect = r.response.rect.with_min_y(top.y);
    crate::anchors::record_visible(ui.ctx(), ui.clip_rect(), format!("transcript.row.{}", l.id), crate::anchors::Anchor { visual: rect, hit: None, text: None });
    rect
}

#[allow(clippy::too_many_arguments)]
fn activity_detail(ui: &mut egui::Ui, v: &mut View<'_>, key: &ThreadKey, t: &Transcript, l: &ActivityLine, unit: Unit, now: i64, prose_gap: f32, actions: &mut Vec<Action>) {
    let p = v.p;
    let item = &t.items()[l.index];
    let thought = thought_text(item);
    if let Some(d) = l.diff
        && let ItemBody::ToolCall(tc) = &item.body
    {
        let rest = v.ui.expansion.rest.contains(&(key.clone(), l.id.clone(), d.file));
        let files = v.ui.diffs.get(&l.id, &tc.output);
        if let Some(f) = files.get(d.file) {
            ui.add_space(hird_core::design::space::XS);
            let more = format!("transcript.row.{}#{}.more", l.id, d.file);
            if diff_view(ui, &mut v.sel(unit), &p, f, rest, ui.scope_id().with(("diff", &l.id, d.file)), &more) {
                v.ui.expansion.open_rest(key, &l.id, d.file);
            }
            ui.add_space(hird_core::design::space::S);
        }
        return;
    }
    let fill = if l.highlighted { p.selected } else { egui::Color32::TRANSPARENT };
    if let (Some(call), ItemBody::ToolCall(tc)) = (&l.call, &item.body)
        && let Some(ac) = &tc.agent_call
    {
        let body = egui::Frame::NONE.fill(fill).corner_radius(4).inner_margin(BODY_MARGIN).show(ui, |ui| {
            ui.set_width(ui.available_width());
            call_detail(ui, v, unit, t, item, tc, ac, call, actions);
            tool_images(ui, v.images, key, &tc.images, actions);
        });
        if body_guide(ui, &p, body.response.rect, &l.id) {
            v.ui.expansion.toggle_line(key, &l.id);
        }
        return;
    }
    let body = egui::Frame::NONE.fill(fill).corner_radius(4).inner_margin(BODY_MARGIN).show(ui, |ui| {
        ui.set_width(ui.available_width());
        if let Some(text) = thought {
            ui.spacing_mut().item_spacing.y = prose_gap;
            v.step_prose(ui, unit, key, item, text, actions);
            return;
        }
        ui.spacing_mut().item_spacing.y = 3.0;
        let small = theme::ui(size::SMALL + 0.5);
        let ui_font = theme::ui(hird_core::design::text::UI.size);
        let caption = theme::ui(hird_core::design::text::CAPTION.size);
        let mut sc = SelCx { ts: &mut v.ui.textsel, unit };
        match &item.body {
            ItemBody::ToolCall(tc) => {
                if let Some(command) = hird_core::activity::command_detail(tc) {
                    code_surface(ui, &mut sc, &p, &bounded(command), command, ui.scope_id().with(("in-copy", &item.id)));
                }
                // The working directory only when it is not the thread's own.
                if let Some(cwd) = hird_core::activity::cwd_detail(tc, v.state.summary(key).map(|s| s.cwd.as_str())) {
                    sc.text(ui, cwd, small.clone(), p.text2);
                }
                if let Some(output) = hird_core::activity::tool_output_detail(tc) {
                    // Terminal colour codes are dropped from what is shown; Copy keeps the bytes.
                    let out = bounded(&hird_core::activity::strip_ansi(output));
                    if tc.output_format == Some(hird_protocol::ToolOutputFormat::Markdown) {
                        // Output `hirdd` wrote itself (a PR's checks, a fetched page's summary):
                        // headings, lists and paragraphs, not one run-on line. Only open rows
                        // parse it, and `bounded` caps its size.
                        let parsed = markdown::parse(&out);
                        let refs: Vec<&markdown::Block> = parsed.iter().collect();
                        markdown::show(ui, &mut sc, &refs, &p, p.text, hird_core::design::text::UI.size);
                    } else {
                        code_surface(ui, &mut sc, &p, &out, output, ui.scope_id().with(("out-copy", &item.id)));
                    }
                }
                if tc.output_truncated {
                    sc.text(ui, &format!("Output is longer ({} bytes); the rest is on the target.", tc.output_bytes.unwrap_or(0)), small.clone(), p.text2);
                }
                // Failure is the item's status (`hirdd` decides it per harness); the exit code
                // only decorates it.
                let failed = item.status == hird_protocol::ItemStatus::Failed;
                if let Some(c) = tc.exit_code {
                    let label = match (failed, c) {
                        (false, _) => "Success".to_owned(),
                        (true, 0) => "Failed".to_owned(),
                        (true, c) => format!("Failed (exit {c})"),
                    };
                    let c = i32::from(failed);
                    use hird_core::design::{icon, text};
                    body_line(ui, text::CAPTION.line, |ui| {
                        crate::ux::status_glyph(ui, if c == 0 { icon::CHECK } else { icon::ERROR }, if c == 0 { p.done } else { p.failed }, text::CAPTION.line);
                        sc.text(ui, &label, small.clone(), p.text2);
                    });
                }
                tool_images(ui, v.images, key, &tc.images, actions);
            }
            ItemBody::MeshSent(s) => {
                // A message's body: the peer line and the message in UI 14/20, then its
                // receipt in a caption 12/16 line; nothing between them.
                ui.spacing_mut().item_spacing.y = 0.0;
                let gone = s.receipt.status == ReceiptStatus::Failed
                    && matches!(s.receipt.reason, Some(ReceiptReason::ThreadDeleted | ReceiptReason::UnknownAddress));
                body_line(ui, hird_core::design::text::UI.line, |ui| {
                    sc.text(ui, "To", ui_font.clone(), p.text2);
                    peer_link(ui, &p, v.state, v.attention, &s.to, Some(&s.message.id), gone,
                        &format!("transcript.agent.{}.to", item.id), actions);
                    sc.text(ui, &hird_core::agentcall::peer_suffix(&s.to), ui_font.clone(), p.text2);
                });
                markdown::show_inline(ui, &mut sc, &s.message.text, &ui_font, p.text, true);
                let target = s.to.target_name.clone().unwrap_or_default();
                let mut receipt = hird_core::header::receipt_text(&s.receipt.status, s.receipt.reason.as_ref(), s.receipt.detail.as_deref(), &target);
                if s.receipt.status == ReceiptStatus::Delivered
                    && s.receipt.detail.is_none()
                    && let Some(ago) = hird_core::time::ago(now, &s.message.sent_at)
                {
                    receipt.push_str(&format!(" · {ago}"));
                }
                body_line(ui, hird_core::design::text::CAPTION.line, |ui| {
                    let m = match s.receipt.status {
                        ReceiptStatus::Delivered => Mark::Done,
                        ReceiptStatus::Failed => Mark::Failed,
                        _ => Mark::Waiting,
                    };
                    widgets::mark(ui, &p, m, 12.0);
                    sc.text(ui, &receipt, caption.clone(), p.text2);
                });
            }
            ItemBody::MeshReceived(r) => {
                ui.spacing_mut().item_spacing.y = 0.0;
                body_line(ui, hird_core::design::text::UI.line, |ui| {
                    sc.text(ui, "From", ui_font.clone(), p.text2);
                    peer_link(ui, &p, v.state, v.attention, &r.from, Some(&r.message.id), false,
                    &format!("transcript.agent.{}.from", item.id), actions);
                    sc.text(ui, &hird_core::agentcall::peer_suffix(&r.from), ui_font.clone(), p.text2);
                });
                markdown::show_inline(ui, &mut sc, &r.message.text, &ui_font, p.text, true);
                if let Some(ago) = hird_core::time::ago(now, &r.message.sent_at) {
                    body_line(ui, hird_core::design::text::CAPTION.line, |ui| {
                        sc.text(ui, &format!("Sent {ago}"), caption.clone(), p.text2);
                    });
                }
            }
            ItemBody::MeshSpawn(sp) => {
                let map = AttentionMap::compute(v.state);
                for (index, th) in sp.threads.iter().enumerate() {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let k = v.state.key_of(&th.peer.address);
                        let row = k.as_ref().and_then(|k| hird_core::agents::row_for(v.state, &map, k, 0));
                        let mark = row.as_ref().map_or(Mark::Idle, |r| r.display.mark);
                        widgets::mark(ui, &p, mark, 12.0);
                        peer_link(ui, &p, v.state, v.attention, &th.peer, None, false,
                            &format!("transcript.agent.{}.worker.{index}", item.id), actions);
                        let model = th.peer.model.as_ref().map(ToString::to_string).unwrap_or_default();
                        let activity = row.map(|r| r.activity).unwrap_or_default();
                        sc.text(ui, &format!("{} · {model} · {activity}", hird_core::agentcall::peer_suffix(&th.peer).trim_start_matches("· ")), small.clone(), p.text2);
                    });
                }
            }
            ItemBody::MeshWait(w) => {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    sc.text(ui, if w.for_messages { "Ends on any message, or when these finish:" } else { "Waiting for:" }, small.clone(), p.text2);
                    for (index, target) in w.targets.iter().enumerate() {
                        peer_link(ui, &p, v.state, v.attention, &target.peer, None, false,
                            &format!("transcript.agent.{}.wait.{index}", item.id), actions);
                    }
                });
            }
            ItemBody::Notice(n) => {
                if let Some(detail) = hird_core::activity::notice_detail(n) {
                    sc.text(ui, &bounded(detail), small.clone(), p.text2);
                }
            }
            ItemBody::Plan(pl) => {
                if let Some(explanation) = &pl.explanation {
                    sc.text(ui, explanation, small.clone(), p.text2);
                }
                for s in &pl.steps {
                    ui.horizontal(|ui| {
                        let m = if s.state == hird_protocol::PlanStepState::Completed { Mark::Done } else { Mark::Idle };
                        widgets::mark(ui, &p, m, 11.0);
                        sc.text(ui, &s.text, small.clone(), p.text2);
                    });
                }
            }
            _ => {}
        }
    });
    // A guide down the open body, 12 left of its text: clicking it (or the line) closes it,
    // so the way back is in reach however long the output is (D158).
    if thought.is_some() {
        let r = body.response.rect;
        let x = r.left() + f32::from(BODY_MARGIN.left) - hird_core::design::space::M;
        ui.painter().vline(x, (r.top() + 2.0)..=(r.bottom() - 6.0), egui::Stroke::new(hird_core::design::line::HAIRLINE, p.border));
    } else if body_guide(ui, &p, body.response.rect, &l.id) {
        v.ui.expansion.toggle_line(key, &l.id);
    }
}

/// A code surface (a tool's output, a raw call's input or output): mono 13 on the role's 20
/// lines, padding 12, radius 8, `Copy` over its top right copying `copy` (the whole text when
/// `shown` is cut). One line is 12 + 20 + 12.
fn code_surface(ui: &mut egui::Ui, sc: &mut SelCx<'_>, p: &Palette, shown: &str, copy: &str, copy_id: egui::Id) {
    use hird_core::design::{radius, space, text::MONO};
    #[allow(clippy::cast_possible_truncation, reason = "a token")]
    let pad = space::M as i8;
    let fr = egui::Frame::NONE.fill(p.code_bg).corner_radius(radius::CARD).inner_margin(Margin::same(pad)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        let mut job = egui::text::LayoutJob::single_section(shown.to_owned(), egui::TextFormat { font_id: theme::mono(MONO.size), color: p.text, line_height: Some(MONO.line), ..Default::default() });
        job.wrap.max_width = ui.available_width();
        sc.job(ui, job, p.text);
    });
    markdown::copy_button(ui, p, fr.response.rect, copy, copy_id);
}

/// The guide down an open body, 12 left of its text: clicking it (or the line) closes it, so
/// the way back is in reach however long the body is (D158). True when clicked.
fn body_guide(ui: &mut egui::Ui, p: &Palette, r: Rect, id: &hird_protocol::ItemId) -> bool {
    let x = r.left() + f32::from(BODY_MARGIN.left) - hird_core::design::space::M;
    let guide = egui::Rect::from_min_max(pos2(x - hird_core::design::space::S, r.top()), pos2(x + hird_core::design::space::S, r.bottom() - 4.0));
    let g = crate::ux::interact(ui, guide, ui.scope_id().with(("collapse-guide", id)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("Collapse");
    let stroke = egui::Stroke::new(if g.hovered() { hird_core::design::line::FOCUS } else { hird_core::design::line::HAIRLINE }, if g.hovered() { p.text2 } else { p.border });
    ui.painter().vline(x, (r.top() + 2.0)..=(r.bottom() - 6.0), stroke);
    g.clicked()
}

/// The guide down an open folded run or script group, 12 left of its indented lines (and clear of
/// their 8-point hover bleed). Clicking it collapses the group.
fn group_guide(ui: &mut egui::Ui, p: &Palette, r: Rect, column_left: f32, id: &hird_protocol::ItemId) -> bool {
    use hird_core::design::{line, space};
    let x = column_left + space::XL - space::M;
    let guide = egui::Rect::from_min_max(pos2(x - space::S, r.top()), pos2(x + space::XS, r.bottom() - 4.0));
    let g = crate::ux::interact(ui, guide, ui.scope_id().with(("collapse-group-guide", id)), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text("Collapse");
    let stroke = egui::Stroke::new(if g.hovered() { line::FOCUS } else { line::HAIRLINE }, if g.hovered() { p.text2 } else { p.border });
    ui.painter().vline(x, (r.top() + 2.0)..=(r.bottom() - 4.0), stroke);
    g.clicked()
}

/// One line of an open body, `h` tall (its role's line), its parts centred on it and a word
/// space apart.
fn body_line(ui: &mut egui::Ui, h: f32, add: impl FnOnce(&mut egui::Ui)) {
    let w = ui.available_width();
    ui.allocate_ui_with_layout(vec2(w, h), egui::Layout::left_to_right(egui::Align::Center), |ui| {
        ui.set_min_height(h);
        ui.set_max_height(h);
        ui.spacing_mut().item_spacing.x = 4.0;
        add(ui);
    });
}

// ── Agent calls (D150) ──────────────────────────────────────────────────────────────────

fn failed_call_label(tc: &hird_protocol::ToolCallItem) -> &str {
    tc.input.as_ref().and_then(|input| {
        ["tool", "name"].iter().filter_map(|key| input.get(key)?.as_str()).find(|name| !name.trim().is_empty())
    }).map_or(&tc.title, |name| {
        name.strip_prefix("mcp__").and_then(|name| name.split_once("__")).map_or(name, |(_, tool)| tool)
    })
}

/// An agent call expanded: who it was with (pills), the message or task in full, the receipt
/// or reason, and what came back.
#[allow(clippy::too_many_arguments)]
fn call_detail(
    ui: &mut egui::Ui,
    v: &mut View<'_>,
    unit: Unit,
    t: &Transcript,
    item: &hird_protocol::Item,
    tc: &hird_protocol::ToolCallItem,
    ac: &hird_protocol::AgentCall,
    call: &CallLine,
    actions: &mut Vec<Action>,
) {
    let p = v.p;
    let d = hird_core::agentcall::detail(Some(t), tc, ac);
    use hird_core::design::text::{CAPTION, UI};
    // Like a message's body: the agents' line and the text in UI 14/20, the status and meta in
    // caption 12/16 lines, nothing between them.
    let small = theme::ui(CAPTION.size);
    let ui_font = theme::ui(UI.size);
    ui.spacing_mut().item_spacing.y = 0.0;
    // The agents (what the pills carried): each a link with its machine, then the model.
    if !call.pills.is_empty() {
        let interact = ui.spacing().interact_size.y;
        ui.spacing_mut().interact_size.y = UI.line;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            v.sel(unit).text(ui, &d.heading, ui_font.clone(), p.text2);
            for (n, pill) in call.pills.iter().enumerate() {
                if n > 0 {
                    ui.label(widgets::secondary(",", &p));
                }
                let agent = InlineAgent::pill(v.state, v.attention, pill);
                let anchor = format!("transcript.agent.{}.call.{n}", item.id);
                let link = crate::agents_ui::inline_name(ui, &p, &agent, &pill.label, UI, &anchor, pill.key.is_some());
                if link.clicked() && let Some(peer) = &pill.key {
                    actions.push(Action::OpenAt(peer.clone(), pill.at.clone()));
                }
                if let Some(m) = &pill.machine {
                    ui.label(egui::RichText::new(format!("· {m}")).font(ui_font.clone()).color(p.text2));
                }
            }
        });
        ui.spacing_mut().interact_size.y = interact;
    }
    if let Some(meta) = &call.meta {
        body_line(ui, CAPTION.line, |ui| {
            v.sel(unit).text(ui, meta, small.clone(), p.text2);
        });
    }
    let md = |v: &mut View<'_>, ui: &mut egui::Ui, suffix: &str, text: &str, color: egui::Color32| {
        let id = hird_protocol::ItemId::new(format!("{}#{suffix}", item.id));
        let parsed = v.md.get(&id, text, true).clone();
        let refs: Vec<&markdown::Block> = parsed.blocks().collect();
        markdown::show(ui, &mut v.sel(unit), &refs, &p, color, UI.size);
    };
    if let Some(text) = &d.text {
        md(v, ui, "call-text", text, p.text);
    }
    let failed = l_failed(item, ac);
    let status = d.status.as_deref().map(str::trim).filter(|status| !status.is_empty())
        .or_else(|| failed.then(|| first_nonempty_line(&d.raw_output)).flatten());
    if let Some(status) = status {
        body_line(ui, CAPTION.line, |ui| {
            if failed {
                crate::ux::status_glyph(ui, hird_core::design::icon::ERROR, p.failed, CAPTION.line);
            }
            v.sel(unit).text(ui, status, small.clone(), p.text2);
        });
    }
    if let Some(result) = &d.result
        && !(failed && status.is_some_and(|status| {
            result.trim() == status || (result.trim() == d.raw_output.trim() && first_nonempty_line(result) == Some(status))
        }))
    {
        body_line(ui, CAPTION.line, |ui| {
            v.sel(unit).text(ui, "Result", theme::bold(CAPTION.size), p.text2);
        });
        md(v, ui, "call-result", &bounded(result), p.text);
    }
}

fn tool_raw_menu(ui: &egui::Ui, p: &Palette, row: &egui::Response, raw_open: bool) -> bool {
    use crate::ux_side::{self, Entry, MenuRow};
    use hird_core::activity::{HIDE_RAW, RAW_ACTION, RAW_MENU, SHOW_RAW};
    let id = egui::Popup::default_response_id(row);
    let keyboard = row.has_focus() && crate::ux::fully_visible(row)
        && ui.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, egui::Key::F10));
    if keyboard || row.secondary_clicked() {
        ux_side::set_menu_anchor(ui.ctx(), ux_side::opened_at(row));
        egui::Popup::open_id(ui.ctx(), id);
        ui.memory_mut(|m| m.surrender_focus(row.id));
    }
    let popup = ux_side::popup(egui::Popup::from_response(row))
        .kind(egui::PopupKind::Menu)
        .open_memory(None)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
    let entries = [Entry::Item(MenuRow::new(if raw_open { HIDE_RAW } else { SHOW_RAW }).id(RAW_ACTION)), Entry::Scope(RAW_MENU.into())];
    ux_side::placed(popup, ux_side::menu_anchor(ui.ctx(), row.rect)).show_surface("transcript", |ui| {
        if ux_side::menu_body(ui, p, id.with("items"), &entries, 0.0, row.id).is_some() {
            ui.close();
            ui.memory_mut(|m| m.request_focus(row.id));
            true
        } else {
            false
        }
    }).is_some_and(|shown| shown.inner)
}

fn raw_tool_detail(ui: &mut egui::Ui, v: &mut View<'_>, unit: Unit, id: &hird_protocol::ItemId, tool: &hird_protocol::ToolCallItem) {
    use hird_core::design::text::CAPTION;
    let p = v.p;
    let small = theme::ui(CAPTION.size);
    let input = tool.input.as_ref().and_then(|value| serde_json::to_string_pretty(value).ok()).unwrap_or_default();
    let shown = egui::Frame::NONE.inner_margin(BODY_MARGIN).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 0.0;
        for (label, body) in [(hird_core::activity::RAW_INPUT, input.as_str()), (hird_core::activity::RAW_OUTPUT, tool.output.as_str())] {
            if body.is_empty() {
                continue;
            }
            body_line(ui, CAPTION.line, |ui| {
                v.sel(unit).text(ui, label, small.clone(), p.text2);
            });
            let copy = ui.scope_id().with(("raw-copy", id, label));
            code_surface(ui, &mut v.sel(unit), &p, body, body, copy);
        }
        if let Some(notice) = hird_core::activity::raw_truncation(tool) {
            v.sel(unit).text(ui, &notice, small, p.text2);
        }
    });
    crate::ux_side::record_visible(ui, format!("transcript.row.{id}.raw"), crate::anchors::Anchor {
        visual: shown.response.rect, hit: None, text: None,
    });
}

fn tool_images(ui: &mut egui::Ui, images: &mut crate::images::Images, key: &ThreadKey, entries: &[hird_protocol::ToolImage], actions: &mut Vec<Action>) {
    for (index, image) in entries.iter().enumerate() {
        let source = crate::images::ImageSource::Target(key.target.clone(), image.upload_id.clone());
        if ui.push_id(index, |ui| images.inline(ui, &source, &image.name)).inner {
            actions.push(Action::OpenImage(source, image.name.clone()));
        }
    }
}

fn first_nonempty_line(text: &str) -> Option<&str> {
    text.lines().map(str::trim).find(|line| !line.is_empty())
}

fn l_failed(item: &hird_protocol::Item, ac: &hird_protocol::AgentCall) -> bool {
    item.status == hird_protocol::ItemStatus::Failed || ac.outcome == Some(hird_protocol::AgentCallOutcome::Failed)
}

/// One file's unified diff, expanded in place: removed lines on a faint red ground, added on a
/// faint green one, context between, old and new line numbers in secondary text, its own copy
/// button, and "show the rest" for a long diff. Returns true when "show the rest" was chosen.
fn diff_view(ui: &mut egui::Ui, sc: &mut SelCx<'_>, p: &Palette, f: &FileDiff, rest_open: bool, id: egui::Id, more: &str) -> bool {
    let font = theme::mono(size::MONO - 1.0);
    let row_h = (size::MONO - 1.0) * 1.6;
    let (shown, hidden) = hird_core::diff::fold(f, rest_open);
    let mut open_rest = false;
    let max_no = f.hunks.iter().flat_map(|h| &h.lines).filter_map(|l| l.old.max(l.new)).max().unwrap_or(1);
    let digits = max_no.to_string().len().max(2);
    let num_w = ui.fonts_mut(|fo| fo.layout_no_wrap("0".repeat(digits), font.clone(), p.text2)).size().x;
    let fr = egui::Frame::NONE.fill(p.code_bg).corner_radius(5).inner_margin(Margin { left: 0, right: 0, top: 6, bottom: 6 }).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 0.0;
        if f.hunks.is_empty() {
            ui.horizontal(|ui| {
                ui.add_space(12.0);
                sc.text(ui, "Renamed without changes.", theme::ui(size::SMALL), p.text2);
            });
        }
        for h in &f.hunks[..shown] {
            let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), row_h), Sense::hover());
            let g = ui.fonts_mut(|fo| fo.layout_no_wrap(h.header.clone(), font.clone(), p.text2));
            sc.paint(ui, pos2(r.left() + 12.0 + 2.0 * (num_w + 10.0), r.center().y - g.size().y / 2.0), g, p.text2);
            for l in &h.lines {
                let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), row_h), Sense::hover());
                let (ground, sign, color) = match l.kind {
                    LineKind::Added => (Some(p.diff_ground(true)), "+", p.text),
                    LineKind::Removed => (Some(p.diff_ground(false)), "-", p.text),
                    LineKind::Context => (None, " ", p.text),
                    LineKind::NoNewline => (None, "", p.text2),
                };
                if let Some(c) = ground {
                    ui.painter().rect_filled(r, 0.0, c);
                }
                let pa = ui.painter();
                let cy = r.center().y;
                for (n, x) in [(l.old, r.left() + 12.0), (l.new, r.left() + 12.0 + num_w + 10.0)] {
                    if let Some(n) = n {
                        let g = ui.fonts_mut(|fo| fo.layout_no_wrap(format!("{n:>digits$}"), font.clone(), p.text2));
                        pa.galley(pos2(x, cy - g.size().y / 2.0), g, p.text2);
                    }
                }
                let x = r.left() + 12.0 + 2.0 * (num_w + 10.0);
                let g = crate::widgets::elided(ui, &format!("{sign}{}", l.text), &font, color, r.right() - x - 8.0);
                sc.paint(ui, pos2(x, cy - g.size().y / 2.0), g, color);
            }
        }
        if hidden > 0 {
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                ui.add_space(12.0 + 2.0 * (num_w + 10.0));
                let text = hird_core::diff::show_rest(hidden);
                let b = crate::ux::ButtonText { variant: hird_core::design::sheet::ButtonVariant::Quiet, label: &text, hint: None };
                let button = crate::ux::button(ui, p, &b, true);
                crate::ux_side::record_visible(ui, more, crate::ux::Painted::same(button.rect));
                open_rest = button.clicked();
            });
        }
    });
    markdown::copy_button(ui, p, fr.response.rect, &f.text, id.with("copy"));
    open_rest
}

/// Parsed diffs of file-change items, kept while their output is unchanged.
#[derive(Debug, Default)]
pub(crate) struct DiffCache {
    items: std::collections::HashMap<hird_protocol::ItemId, (usize, std::rc::Rc<Vec<FileDiff>>)>,
}

impl DiffCache {
    pub(crate) fn get(&mut self, id: &hird_protocol::ItemId, output: &str) -> std::rc::Rc<Vec<FileDiff>> {
        if let Some((len, d)) = self.items.get(id)
            && *len == output.len()
        {
            return d.clone();
        }
        let d = std::rc::Rc::new(hird_core::diff::parse(output).unwrap_or_default());
        self.items.insert(id.clone(), (output.len(), d.clone()));
        d
    }
}

/// A bounded head and tail of a large output.
fn bounded(s: &str) -> String {
    const HEAD: usize = 3000;
    const TAIL: usize = 1500;
    if s.len() <= HEAD + TAIL {
        return s.to_owned();
    }
    let mut h = HEAD;
    while !s.is_char_boundary(h) {
        h -= 1;
    }
    let mut t = s.len() - TAIL;
    while !s.is_char_boundary(t) {
        t += 1;
    }
    format!("{}\n… {} bytes not shown …\n{}", &s[..h], t - h, &s[t..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jump_placement_yields_to_interactive_content() {
        let band = Rect::from_min_max(pos2(0.0, 100.0), pos2(400.0, 136.0));
        let desired = Rect::from_center_size(pos2(200.0, 118.0), vec2(140.0, 24.0));
        let mut targets = JumpTargets { band, layer: egui::LayerId::background(), hits: Vec::new() };
        assert_eq!(targets.place(desired, 0.0, 400.0), Some(desired));
        let control = Rect::from_center_size(desired.center(), vec2(32.0, 32.0));
        targets.hits.push(control);
        let moved = targets.place(desired, 0.0, 400.0).unwrap();
        assert!(band.contains_rect(moved));
        assert!(!moved.intersect(control).is_positive());
        targets.hits.push(band);
        assert!(targets.place(desired, 0.0, 400.0).is_none());
    }
    use hird_core::demo::{Scene, threads};

    #[test]
    fn thread_title_uses_the_caption_width_left_by_the_status() {
        let ctx = egui::Context::default();
        let app = crate::app::tests::demo_app(&ctx);
        let mut header = hird_core::header::header(
            &app.client.state, &AttentionMap::compute(&app.client.state), &threads::orchestrator(),
        ).expect("orchestrator header");
        header.title = "Complete the orchestration permission-mode rollout".into();
        header.tag = Some(("Running".into(), Tone::Running));
        for (width, elided) in [(620.0, false), (250.0, true)] {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(width, crate::titlebar::HEIGHT))),
                ..Default::default()
            };
            // The column starts after the mark's gutter (16 + 8).
            let column = Rect::from_min_max(pos2(24.0, 0.0), pos2(width, crate::titlebar::HEIGHT));
            let mut output = ctx.run_ui(input, |ui| title_row(ui, &Palette::DARK, &header, column, &mut Vec::new()));
            output.textures_delta.clear();
            let text = output.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == header.title => Some(&text.galley),
                _ => None,
            }).expect("the title is drawn");
            assert_eq!(text.elided, elided, "caption width {width}");
            // The state is words on the caption line under the title now (spec-shell §3), not
            // a tag beside it: the title has the row to itself.
            assert!(!output.shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == "Running")));
        }
    }

    #[test]
    fn chat_opening_draws_loading_error_or_confirmed_empty_text() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let key = ThreadKey::new("local", "cold-conversation");
        app.client.state.hub.attached = true;
        app.client.state.hub.reconnecting = false;
        app.client.state.transcripts.insert(key.clone(), Transcript::new());
        let draw = |app: &mut HirdApp| {
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(680.0, 480.0))), ..Default::default() };
            let map = AttentionMap::compute(&app.client.state);
            let mut output = ctx.run_ui(input, |ui| transcript(ui, app, &map, &key, 0, &mut Vec::new()));
            output.textures_delta.clear();
            output.shapes.into_iter().filter_map(|s| {
                if let egui::Shape::Text(t) = s.shape { Some(t.galley.text().to_owned()) } else { None }
            }).collect::<Vec<_>>()
        };
        let opening = draw(&mut app);
        assert!(opening.iter().any(|s| s == "Loading conversation…"));
        assert!(opening.iter().any(|s| s == "Fetching the latest messages."));
        // Centred in the pane, the explanation beneath the status line (docs/07-ui.md).
        let mut placed = |text: &str| {
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(680.0, 480.0))), ..Default::default() };
            let map = AttentionMap::compute(&app.client.state);
            let mut output = ctx.run_ui(input, |ui| transcript(ui, &mut app, &map, &key, 0, &mut Vec::new()));
            output.textures_delta.clear();
            output.shapes.into_iter().find_map(|s| match s.shape {
                egui::Shape::Text(t) if t.galley.text() == text => Some(t.galley.rect.translate(t.pos.to_vec2())),
                _ => None,
            }).expect("drawn")
        };
        let (status, detail) = (placed("Loading conversation…"), placed("Fetching the latest messages."));
        let mid = 340.0;
        // Both lines share the chat column's centre (no spinner yet: it waits 200 ms).
        assert!((status.center().x - detail.center().x).abs() < 1.0, "{status:?} {detail:?}");
        assert!((detail.center().x - mid).abs() < 12.0, "detail centred: {detail:?}");
        assert!(detail.top() >= status.bottom() && detail.top() - status.bottom() < 12.0, "{status:?} {detail:?}");
        assert!(status.top() > 120.0 && detail.bottom() < 300.0, "middle of the pane: {status:?} {detail:?}");
        assert!(!opening.iter().any(|s| s == "No messages yet"));
        app.client.state.transcripts.get_mut(&key).unwrap().history_error = Some("Target did not answer.".into());
        let failed = draw(&mut app);
        assert!(failed.iter().any(|s| s == "Target did not answer."));
        assert!(failed.iter().any(|s| s == "Try again"));
        let t = app.client.state.transcripts.get_mut(&key).unwrap();
        t.history_error = None;
        t.position = Some(hird_protocol::JournalPosition { epoch: hird_protocol::Epoch(1), seq: hird_protocol::Seq(0) });
        assert!(draw(&mut app).iter().any(|s| s == "No messages yet"));
    }

    #[test]
    fn artifact_card_draws_explicit_host_actions_in_egui() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let key = threads::users();
        app.apply(vec![Action::Open(key.clone())]);
        app.pump_demo();
        app.zone = hird_core::time::Zone::new(-3 * 3600);
        app.client.state.threads.get_mut(&key).unwrap().summary.artifacts = Some(vec![hird_protocol::GeneratedArtifact {
            inline_preview: None,
            upload_id: "u_artifact_md_test".into(), name: "report.md".into(), size: 12, title: "Generated report".into(),
            published_at: Some("2026-11-25T18:34:00Z".into()),
        }]);
        let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 8000.0))), ..Default::default() };
        let map = AttentionMap::compute(&app.client.state);
        let mut out = ctx.run_ui(input, |ui| transcript(ui, &mut app, &map, &key, 0, &mut Vec::new()));
        out.textures_delta.clear();
        for label in ["Generated report", "Download…", "Open", "Open Markdown reader", "Dismiss"] {
            assert!(out.shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(line) if line.galley.text() == label)), "{label}");
        }
        let label_at = |label: &str| out.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.text() == label => Some(text.pos),
            _ => None,
        }).unwrap();
        let title = label_at("Generated report");
        let published = label_at("2026-11-25 · 15:34");
        assert!(published.x > title.x && (published.y - title.y).abs() < 5.0);
        assert!(!app.demo.as_ref().unwrap().requests().iter().any(|(_, method, _)| method == "upload/read"));
    }

    #[test]
    fn mirrored_approval_has_worker_header_and_reports_worker_visibility() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let root = threads::orchestrator();
        let worker = threads::index();
        app.apply(vec![Action::Open(root.clone())]);
        app.client.set_showing(vec![root.clone()]);
        app.pump_demo();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let view = View { p: Palette::DARK, state: &app.client.state, attention: &AttentionMap::compute(&app.client.state), ui: &mut app.ui, md: &mut app.md, images: &mut app.images };
            render_block(ui, view, &root, &app.client.state.transcripts[&root],
                &Block::Copy { worker: worker.clone(), item: "i3".into() }, Unit::new(0, 0), 0, app.zone, 0, &mut Vec::new());
        });
        output.textures_delta.clear();
        // The origin line, one run in three parts: the worker's name between them is its link.
        let origin = hird_core::copies::origin(&app.client.state, &worker);
        let (range, _) = &origin.link;
        for part in [&origin.text[..range.start], &origin.text[range.clone()], &origin.text[range.end..]] {
            assert!(output.shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(line) if line.galley.text() == part)), "{part}");
        }
        assert!(app.ui.visible_requests.iter().any(|r| r.target == worker.target && r.thread_id == worker.thread));
    }

    /// The owner's screenshot: a long question ran off the card and the card grew past the
    /// transcript column. Every request card's free text wraps within the column it is given.
    #[test]
    fn request_cards_wrap_long_text_within_the_column() {
        use hird_protocol::{ApprovalRequest, ApprovalDecision, DecisionKind, Question, QuestionId, QuestionOption, QuestionRequest, RequestBody, RequestItem, RequestState};
        let long = "Phone imports (P445): the worker also changed the PC. When the PC window is attached to a hub, its Import JSON… and Import font… now go through the hub too, so a PC import and a phone import land in the same place. Keep that?";
        let question = RequestBody::Question(QuestionRequest { questions: vec![Question {
            id: QuestionId::new("pc"),
            header: Some("PC imports".into()),
            text: long.into(),
            options: vec![QuestionOption { label: format!("Keep it · {long}"), description: Some(format!("Description · {long}")), preview: None }],
            multi_select: false,
            allow_other: true,
            secret: false,
        }] });
        let decision = |id: &str, kind| ApprovalDecision { id: id.into(), label: format!("{id} · {}", &long[..60]), kind, description: None, accepts_reason: false };
        let approval = RequestBody::Approval(ApprovalRequest {
            approval_kind: hird_protocol::ApprovalKind::Command,
            title: format!("Run command · {long}"),
            command: Some(format!("echo {long}")),
            command_explanation: Some(format!("Explanation · {long}")),
            cwd: Some(hird_protocol::TargetPath::new(format!("/home/someone/{}", "very-long-folder-name/".repeat(12)))),
            changes: vec![],
            scope: Some(format!("Scope · {long}")),
            reason: Some(format!("Reason · {long}")),
            decisions: vec![decision("Allow", DecisionKind::Allow), decision("Allow for session", DecisionKind::AllowSession), decision("Deny", DecisionKind::Deny)],
            details: None,
        });
        let layout = serde_json::from_value(serde_json::json!({ "type": "column", "children": [
            { "type": "text", "text": format!("Text · {long}") },
            { "type": "text", "text": format!("Code · {long}"), "style": "code" },
            { "type": "markdown", "text": format!("Markdown · `code` {long}") },
            { "type": "radio", "id": "pick", "label": format!("Radio · {long}"),
              "options": [{ "value": "a", "label": format!("Choice · {long}"), "detail": format!("Detail · {long}") }] },
            { "type": "toggle", "id": "on", "label": format!("Toggle · {long}") },
            { "type": "table", "columns": ["Name", "Value"], "rows": [["wide", format!("Cell · {long}")]] },
            { "type": "row", "children": [{ "type": "button", "id": "go", "label": format!("Button · {}", &long[..90]), "kind": "primary" }] },
        ]})).unwrap();
        let dialog = RequestBody::Dialog(hird_protocol::DialogRequest {
            title: format!("Dialog · {long}"), layout,
            source: hird_protocol::DialogSource { channel_id: "c1".into(), name: "deployer".into() }, channel_open: true,
        });
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let key = threads::users();
        app.apply(vec![Action::Open(key.clone())]);
        app.pump_demo();
        for (id, body) in [("wrap-question", question), ("wrap-approval", approval), ("wrap-dialog", dialog)] {
            let t = app.client.state.transcripts.get_mut(&key).unwrap();
            let mut item = t.items().last().unwrap().clone();
            item.id = id.into();
            item.status = hird_protocol::ItemStatus::InProgress;
            item.body = ItemBody::Request(RequestItem { dismiss_stops_turn: None, dismissible: None, request_id: hird_protocol::RequestId::new(id), blocking: true, state: RequestState::Pending, resolution: None, body });
            let rev = t.revision + 1;
            t.upsert(item, rev);
            let index = t.index_of(&id.into()).unwrap();
            let column = Rect::from_min_size(pos2(100.0, 0.0), vec2(520.0, 4000.0));
            let mut card = Rect::NOTHING;
            let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1920.0, 4000.0))), ..Default::default() }, |ui| {
                ui.scope_builder(UiBuilder::new().max_rect(column), |ui| {
                    ui.set_width(column.width());
                    let view = View { p: Palette::DARK, state: &app.client.state, attention: &AttentionMap::compute(&app.client.state), ui: &mut app.ui, md: &mut app.md, images: &mut app.images };
                    render_block(ui, view, &key, &app.client.state.transcripts[&key], &Block::Card { index }, Unit::new(0, 0), 0, app.zone, 0, &mut Vec::new());
                    card = ui.min_rect();
                });
            });
            out.textures_delta.clear();
            let texts: Vec<_> = out.shapes.iter().filter_map(|s| match &s.shape { egui::Shape::Text(t) if !t.galley.text().is_empty() && t.visual_bounding_rect().is_finite() => Some(t), _ => None }).collect();
            for t in &texts {
                assert!(t.visual_bounding_rect().right() <= column.right() + 0.5, "{id}: {:?} runs past the column to {:?}", t.galley.text(), t.visual_bounding_rect());
            }
            assert!(card.right() <= column.right() + 0.5, "{id}: the card grew to {} past the column's {}", card.right(), column.right());
            let wrapped = |needle: &str| texts.iter().any(|t| t.galley.text().contains(needle) && t.galley.rows.len() > 1);
            match id {
                "wrap-question" => {
                    assert!(wrapped("Phone imports (P445)"), "the question wraps");
                    assert!(texts.iter().any(|t| t.galley.text() == "PC imports"), "the header chip is drawn");
                    assert!(wrapped("Keep it ·"), "the option wraps");
                    assert!(wrapped("Description ·"), "the option's description is shown and wraps");
                }
                "wrap-dialog" => {
                    for needle in ["Dialog ·", "Text ·", "Code ·", "Radio ·", "Choice ·", "Detail ·", "Toggle ·", "Button ·", "Cell ·"] {
                        assert!(wrapped(needle), "{needle} wraps");
                    }
                }
                _ => {
                    for needle in ["Allow for session ·", "Explanation ·", "Reason ·", "Scope ·", "/home/someone/"] {
                        assert!(wrapped(needle), "{needle} wraps");
                    }
                }
            }
        }
    }

    #[test]
    fn a_single_typed_part_keeps_line_breaks_when_the_bubble_is_measured() {
        let text = "First line\nSecond line\nThird line";
        let item = serde_json::from_value(serde_json::json!({
            "id": "typed-lines", "turnId": "turn", "status": "completed", "kind": "userMessage",
            "parts": [{ "type": "text", "text": text }],
        })).expect("a user message");
        let mut transcript = Transcript::new();
        transcript.upsert(item, 1);
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let view = View { p: Palette::DARK, state: &app.client.state, attention: &AttentionMap::compute(&app.client.state), ui: &mut app.ui, md: &mut app.md, images: &mut app.images };
            render_block(ui, view, &threads::users(), &transcript, &Block::User { index: 0 }, Unit::new(0, 0), 0, app.zone, 0, &mut Vec::new());
        });
        output.textures_delta.clear();
        assert!(output.shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(line)
            if line.galley.text() == text && line.galley.rows.len() == 3)));
    }

    #[test]
    fn failed_agent_call_keeps_the_tool_label_and_wraps_one_error_summary() {
        let reason = "The directory service could not finish this request. ".repeat(20);
        let raw_output = format!("{}\n{}", reason.trim(), "More diagnostic information\n".repeat(160));
        let item: hird_protocol::Item = serde_json::from_value(serde_json::json!({
            "id": "failed-call",
            "turnId": "turn",
            "status": "failed",
            "kind": "toolCall",
            "tool": "mcp",
            "title": "Looked up agents",
            "input": { "tool": "list_workers", "arguments": { "scope": "project" } },
            "output": raw_output,
            "agentCall": { "kind": "list", "outcome": "failed", "detail": reason, "result": raw_output },
        })).expect("a failed call");
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let key = threads::orchestrator();
        let mut t = Transcript::new();
        t.upsert(item.clone(), 1);
        let map = AttentionMap::compute(&app.client.state);
        let mut line = hird_core::activity::line_of(&app.client.state, &map, &key, 0, &item).expect("activity line");
        let mut draw = |line: &ActivityLine, width, raw| {
            if raw {
                app.ui.expansion.toggle_raw(&key, &item.id);
            }
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(width, 2000.0))), ..Default::default() };
            let mut output = ctx.run_ui(input, |ui| {
                let mut view = View { p: Palette::DARK, state: &app.client.state, attention: &AttentionMap::compute(&app.client.state), ui: &mut app.ui, md: &mut app.md, images: &mut app.images };
                activity_line(ui, &mut view, &key, &t, line, Unit::new(line.index, 0), 0, 0.0, &mut Vec::new());
            });
            output.textures_delta.clear();
            output.shapes.into_iter().filter_map(|shape| {
                let egui::Shape::Text(text) = shape.shape else { return None };
                Some((text, shape.clip_rect))
            }).collect::<Vec<_>>()
        };
        for width in [132.0, 360.0] {
            let closed = draw(&line, width, false);
            // The line's text gives way first; what it holds is never cut (spec-shell §4).
            let label = closed.iter().find(|(text, _)| text.galley.text().starts_with("list_")).expect("tool label");
            assert_eq!(label.0.galley.elided, width < 200.0, "width {width}");
            // The generic "Details" shows on hover or focus only; its width stays reserved.
            assert!(!closed.iter().any(|(text, _)| text.galley.text() == "Details"));
            // Words start right of the slot (its mark is a glyph of the icon font).
            let words = |text: &egui::epaint::TextShape| !text.galley.text().chars().all(|c| ('\u{E000}'..='\u{F8FF}').contains(&c));
            assert!(closed.iter().filter(|(text, _)| words(text)).all(|(text, clip)| text.pos.x >= clip.left() + 22.0 && text.pos.x + text.galley.size().x <= clip.right()));
            assert!(!closed.iter().any(|(text, _)| text.galley.text().contains(reason.trim())));
        }
        line.expanded = true;
        let expanded = draw(&line, 360.0, false);
        assert!(!expanded.iter().any(|(text, _)| text.galley.text().contains("raw call")));
        let summaries: Vec<_> = expanded.iter().filter(|(text, _)| text.galley.text().contains(reason.trim())).collect();
        assert_eq!(summaries.len(), 1);
        assert!(summaries[0].0.galley.rows.len() > 1);
        let raw = draw(&line, 360.0, true);
        assert!(raw.iter().any(|(text, _)| text.galley.text() == raw_output));
        assert!(raw.iter().any(|(text, _)| text.galley.text().contains("\"scope\": \"project\"")));
    }

    #[test]
    fn the_composer_column_is_centered_at_the_chat_width() {
        let ctx = egui::Context::default();
        let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 600.0))), ..Default::default() };
        let mut output = ctx.run_ui(input, |ui| {
            let viewport = ui.available_rect_before_wrap();
            for (preferred, width, left) in [
                (ChatWidth::Points(100.0), 320.0, 340.0),
                (ChatWidth::Points(620.0), 620.0, 190.0),
                (ChatWidth::Full, 944.0, 32.0),
            ] {
                composer_column(ui, preferred, ChatAlignment::Centered, |ui| {
                    assert!((ui.available_width() - width).abs() < 1.0);
                    assert!((ui.max_rect().left() - viewport.left() - left).abs() < 1.0);
                    Some(ui.label("Composer").rect)
                });
            }
        });
        output.textures_delta.clear();
    }

    #[test]
    fn hide_disclosure_uses_muted_fill_and_secondary_ink() {
        let ctx = egui::Context::default();
        let palette = Palette::DARK;
        for (label, hide) in [("Hide", true), ("14 lines", false)] {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                let rect = activity_rect(ui);
                crate::ux::step_line(ui, &palette, rect, Default::default(), crate::ux::StepMark::None,
                    "9 steps · 8 commands", &[], None, None, Some((label, true, hide)),
                    &mut |ui, at, g, ink| { ui.painter().galley(at, g, ink); });
            });
            let ink = palette.text2;
            assert!(output.shapes.iter().any(|shape| matches!(
                &shape.shape, egui::Shape::Text(t) if t.galley.text() == label && t.fallback_color == ink
            )));
            assert_eq!(output.shapes.iter().any(|shape| matches!(
                &shape.shape, egui::Shape::Rect(r) if r.fill == palette.selected && r.corner_radius == egui::CornerRadius::same(3)
            )), hide);
            output.textures_delta.clear();
        }
    }

    #[test]
    fn left_aligned_composer_column_matches_the_transcript_and_keeps_its_width() {
        let ctx = egui::Context::default();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1200.0, 600.0))),
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| {
            let region = ui.available_rect_before_wrap();
            let width = ChatWidth::Points(620.0);
            let centered = column(region, width, ChatAlignment::Centered);
            let left = column(region, width, ChatAlignment::Left);
            assert!(left.left() < centered.left());
            assert_eq!(left.width(), centered.width());
            composer_column(ui, width, ChatAlignment::Left, |ui| {
                assert_eq!(ui.max_rect().left(), left.left());
                assert_eq!(ui.available_width(), left.width());
                Some(ui.label("Composer").rect)
            });
            let narrow = region.with_max_x(region.left() + 250.0);
            assert_eq!(column(narrow, width, ChatAlignment::Centered), column(narrow, width, ChatAlignment::Left));
        });
        output.textures_delta.clear();
    }

    #[test]
    fn either_composer_edge_resizes_the_centered_column() {
        for (right, direction) in [(false, -1.0), (true, 1.0)] {
            let ctx = egui::Context::default();
            let mut width = ChatWidth::Points(620.0);
            let mut editor = Rect::NOTHING;
            let mut frame = |events| {
                let input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 600.0))),
                    events,
                    ..Default::default()
                };
                let mut output = ctx.run_ui(input, |ui| {
                    if let Some(next) = composer_column(ui, width, ChatAlignment::Centered, |ui| {
                        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 60.0), Sense::hover());
                        editor = rect;
                        Some(rect)
                    }) {
                        width = next;
                    }
                });
                output.textures_delta.clear();
                (editor, width)
            };
            let (rect, _) = frame(Vec::new());
            let edge = pos2(if right { rect.right() } else { rect.left() }, rect.top() + 8.0);
            frame(vec![egui::Event::PointerMoved(edge), egui::Event::PointerButton {
                pos: edge, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE,
            }]);
            let (_, widened) = frame(vec![egui::Event::PointerMoved(edge + vec2(direction * 24.0, 0.0))]);
            assert_eq!(widened, ChatWidth::Points(668.0));
            let (wide, narrowed) = frame(vec![egui::Event::PointerMoved(edge + vec2(direction * 12.0, 0.0))]);
            assert_eq!(narrowed, ChatWidth::Points(644.0));
            assert!((wide.center().x - rect.center().x).abs() < 0.1);
        }
    }

    #[test]
    fn chat_width_grip_reaches_full_width_toggles_and_survives_resize() {
        let ctx = egui::Context::default();
        let mut preferred = ChatWidth::default();
        let mut editor = Rect::NOTHING;
        let mut time = 0.0;
        let mut frame = |width, events| {
            time += 0.04;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(width, 600.0))),
                time: Some(time),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                if let Some(next) = composer_column(ui, preferred, ChatAlignment::Centered, |ui| {
                    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 60.0), Sense::hover());
                    editor = rect;
                    Some(rect)
                }) {
                    preferred = next;
                }
            });
            output.textures_delta.clear();
            (editor, preferred)
        };
        let click = |pos, pressed| egui::Event::PointerButton {
            pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE,
        };
        let (start, _) = frame(1920.0, vec![]);
        assert_eq!(start.width(), 800.0);
        let grip = pos2(start.right(), start.center().y);
        frame(1920.0, vec![egui::Event::PointerMoved(grip)]);
        frame(1920.0, vec![click(grip, true)]);
        let edge = pos2(1910.0, grip.y);
        assert_eq!(frame(1920.0, vec![egui::Event::PointerMoved(edge)]).1, ChatWidth::Full);
        frame(1920.0, vec![click(edge, false)]);

        assert_eq!(frame(960.0, vec![]).0.width(), 904.0);
        let (full, mode) = frame(2560.0, vec![]);
        assert_eq!(mode, ChatWidth::Full);
        assert_eq!((full.left(), full.right()), (32.0, 2536.0));
        for (old, new) in [(ChatWidth::Full, ChatWidth::default()), (ChatWidth::default(), ChatWidth::Full)] {
            for _ in 0..16 {
                frame(2560.0, vec![]);
            }
            let (rect, mode) = frame(2560.0, vec![]);
            assert_eq!(mode, old);
            let at = pos2(rect.right(), rect.center().y);
            frame(2560.0, vec![egui::Event::PointerMoved(at)]);
            for _ in 0..2 {
                frame(2560.0, vec![click(at, true)]);
                frame(2560.0, vec![click(at, false)]);
            }
            assert_eq!(frame(2560.0, vec![]).1, new);
        }
    }

    #[test]
    fn a_reply_folded_into_worked_anchors_at_the_groups_top() {
        let mut transcript = Transcript::new();
        let reply = serde_json::from_value(serde_json::json!({
            "id": "interim", "turnId": "finished", "status": "completed",
            "kind": "agentMessage", "text": "An interim reply",
        })).unwrap();
        transcript.replace_all(vec![reply], 1);
        let interim = "interim".into();
        assert_eq!(opening_anchor_target(&[Block::Prose { index: 0 }], &transcript, &interim, 44.0), Some((0, 44.0)));
        let folded = [Block::Worked {
            turn: "finished".into(), text: "Worked".into(), failed: false, error: None, expanded: false,
        }];
        assert_eq!(opening_anchor_target(&folded, &transcript, &interim, 44.0), Some((0, 0.0)));
    }

    #[test]
    fn prepending_to_an_expanded_run_keeps_the_visible_row_at_its_pixel_offset() {
        crate::anchors::enable(true);
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        crate::screenshot::setup(&mut app, "101");
        let key = app.client.state.selected_thread().cloned().unwrap();
        let tool = |n: usize| -> hird_protocol::Item {
            serde_json::from_value(serde_json::json!({
                "id": format!("opening-tool-{n}"), "turnId": "opening", "status": "completed",
                "kind": "toolCall", "tool": "other", "title": format!("Tool {n}"), "output": "Output",
            })).unwrap()
        };
        let t = app.client.state.transcripts.get_mut(&key).unwrap();
        t.replace_all((10..36).map(tool).collect(), t.revision + 1);
        t.partial_head = Some("opening".into());
        app.ui.expansion.toggle_run(&key, &"opening-tool-10".into());
        app.ui.scroll_to = None;
        app.ui.scroll_end = false;
        app.ui.at_end = None;
        let frame = |app: &mut HirdApp| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(600.0, 240.0))),
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                crate::anchors::clear(ui.ctx());
                let map = AttentionMap::compute(&app.client.state);
                let now = app.now();
                transcript(ui, app, &map, &key, now, &mut Vec::new());
            });
            output.textures_delta.clear();
        };
        frame(&mut app);
        let drag_id = egui::Id::unique(("transcript-scroll-drag", key.to_string()));
        ctx.data_mut(|d| d.insert_temp(drag_id, 157.0_f32));
        frame(&mut app);
        let pin_id = egui::Id::unique("transcript-opening-run-pin");
        let before = ctx.data(|d| d.get_temp::<OpeningRunPin>(pin_id)).expect("an open run row pins the viewport");
        assert!(before.offset > 0.5);
        let t = app.client.state.transcripts.get_mut(&key).unwrap();
        t.prepend_history((0..10).rev().map(tool).collect(), hird_protocol::Seq(0), t.revision + 1);
        let state = &app.client.state;
        hird_core::activity::rebase_open_runs(state, &AttentionMap::compute(state), &key, &mut app.ui.expansion);
        assert!(app.ui.expansion.runs.contains(&(key.clone(), "opening-tool-0".into())));
        frame(&mut app);
        let after = ctx.data(|d| d.get_temp::<OpeningRunPin>(pin_id)).expect("the same run is still open");
        assert_eq!(after.item, before.item);
        assert!((after.offset - before.offset).abs() <= 0.5);
    }

    #[test]
    fn timeline_uses_the_unshortened_view_on_both_sides_of_the_jump_threshold() {
        crate::anchors::enable(true);
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        crate::screenshot::setup(&mut app, "101");
        let key = app.client.state.selected_thread().cloned().unwrap();
        app.ui.scroll_end = false;
        let t = app.client.state.transcripts.get_mut(&key).unwrap();
        // Isolate the viewport-height threshold from the independent collision rule.
        t.replace_all(vec![hird_protocol::Item {
            id: "long-prose".into(), turn_id: "long-prose".into(), status: hird_protocol::ItemStatus::Completed,
            started_at: None, completed_at: None,
            body: ItemBody::AgentMessage(hird_protocol::AgentMessageItem { text: "A paragraph in the timeline.\n\n".repeat(30) }),
        }], t.revision + 1);
        t.prompts = Some((0..5).map(|i| hird_protocol::TimelinePrompt {
            item_id: format!("earlier-{i}").into(), title: format!("Earlier prompt {i}"), at: None,
        }).collect());
        t.history_away = true;
        let mut previous: Option<Rect> = None;
        for (available, jump) in [(67.0, false), (68.0, true), (67.0, false)] {
            let height = available + hird_core::timeline::MARGIN;
            for _ in 0..4 {
                let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(600.0, height))), ..Default::default() };
                let mut output = ctx.run_ui(input, |ui| {
                    crate::anchors::clear(ui.ctx());
                    let map = AttentionMap::compute(&app.client.state);
                    let now = app.now();
                    transcript(ui, &mut app, &map, &key, now, &mut Vec::new());
                });
                output.textures_delta.clear();
            }
            let anchors = crate::anchors::snapshot(&ctx);
            let rail = anchors.get("timeline").unwrap_or_else(|| panic!("rail absent at {available}")).visual;
            assert_eq!(anchors.contains_key("transcript.jump"), jump);
            if let Some(prev) = previous {
                assert_eq!(rail.top(), prev.top());
                assert_eq!((rail.bottom() - prev.bottom()).abs(), 1.0);
            }
            previous = Some(rail);
        }
    }

    /// The users-service transcript of screens 76–77, drawn once; returns each user block's
    /// measured height by item id.
    fn draw(app: &mut HirdApp, ctx: &egui::Context) -> std::collections::HashMap<String, f32> {
        let key = threads::users();
        let mut actions = Vec::new();
        let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 4000.0))), ..Default::default() };
        let mut out = ctx.run_ui(input, |ui| {
            let map = AttentionMap::compute(&app.client.state);
            transcript(ui, app, &map, &key, 0, &mut actions);
        });
        out.textures_delta.clear();
        let t = &app.client.state.transcripts[&key];
        let bl = blocks(&app.client.state, &AttentionMap::compute(&app.client.state), &key, &app.ui.expansion);
        bl.iter()
            .filter_map(|b| match b {
                Block::User { index } => {
                    let h = block_ident(b, t);
                    app.ui.heights.get(&h).map(|v| (t.items()[*index].id.to_string(), *v))
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_paste_opens_in_place_context_is_hidden_and_copy_leaves_it_out() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        if let Some(h) = &app.demo {
            h.play(Scene::HarnessMarkup);
            h.drain();
        }
        app.pump_demo();
        let key = threads::users();
        app.open(&key, None);
        let t = &app.client.state.transcripts[&key];
        let um1 = t.items().iter().find(|i| i.id.as_str() == "um1").expect("um1").clone();
        let um3 = t.items().iter().find(|i| i.id.as_str() == "um3").expect("um3").clone();
        // Copy message: typed text and the paste, never the reminder; a command copies as typed.
        let copied = message_text(&um1).expect("text");
        assert!(copied.starts_with("The migration drops the last batch. Here is the log:\n\nINFO  migrate: batch 1/4"));
        assert!(copied.ends_with("Why does the retry skip it?"));
        assert!(!copied.contains("phone"), "context is not copied");
        assert_eq!(message_text(&um3).as_deref(), Some("/model opus-5.5"));
        // Collapsed, the 12-line paste is one row; opened, it is taller by its lines; the
        // context opens under it too.
        let closed = draw(&mut app, &ctx)["um1"];
        app.ui.expansion.toggle_pasted(&key, &"um1".into(), 1);
        let pasted = draw(&mut app, &ctx)["um1"];
        assert!(pasted > closed + 150.0, "{closed} → {pasted}");
        app.ui.expansion.toggle_context(&key, &"um1".into());
        let both = draw(&mut app, &ctx)["um1"];
        assert!(both > pasted + 20.0, "{pasted} → {both}");
        app.ui.expansion.toggle_pasted(&key, &"um1".into(), 1);
        app.ui.expansion.toggle_context(&key, &"um1".into());
        assert!((draw(&mut app, &ctx)["um1"] - closed).abs() < 0.5);
    }

    #[test]
    fn the_menu_copy_copies_the_selection() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        if let Some(h) = &app.demo {
            h.play(Scene::HarnessMarkup);
            h.drain();
        }
        app.pump_demo();
        let key = threads::users();
        app.open(&key, None);
        let frame = |app: &mut HirdApp, events: Vec<egui::Event>| {
            let mut actions = Vec::new();
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 4000.0))), events, ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| {
                let map = AttentionMap::compute(&app.client.state);
                transcript(ui, app, &map, &key, 0, &mut actions);
            });
            out.textures_delta.clear();
            out.platform_output.commands.iter().find_map(|c| match c {
                egui::OutputCommand::CopyText(s) => Some(s.clone()),
                _ => None,
            })
        };
        for _ in 0..3 {
            frame(&mut app, Vec::new());
        }
        let t = &app.client.state.transcripts[&key];
        let index = t.items().iter().position(|i| i.id.as_str() == "um1").expect("um1");
        let unit = Unit::new(index, 0);
        let r = app.ui.textsel.drawn(unit).expect("um1 is drawn");
        let button = |pos, button, pressed| egui::Event::PointerButton { pos, button, pressed, modifiers: egui::Modifiers::NONE };
        // Drag across part of the first line.
        let (a, b) = (pos2(r.left() + 1.0, r.top() + 6.0), pos2(r.left() + 120.0, r.top() + 6.0));
        frame(&mut app, vec![egui::Event::PointerMoved(a), button(a, egui::PointerButton::Primary, true)]);
        frame(&mut app, vec![egui::Event::PointerMoved(b)]);
        frame(&mut app, vec![button(b, egui::PointerButton::Primary, false)]);
        let sel = app.ui.textsel.selection().expect("a selection");
        let want: String = "The migration drops the last batch.".chars().take(sel.focus.ch).collect();
        assert!(want.len() > 5, "{want:?}");
        // Right-click on it: the message menu opens over the transcript.
        frame(&mut app, vec![button(b, egui::PointerButton::Secondary, true)]);
        frame(&mut app, vec![button(b, egui::PointerButton::Secondary, false)]);
        frame(&mut app, Vec::new());
        assert!(app.ui.textsel.selection().is_some(), "a right-click keeps the selection");
        let menu = ctx
            .memory(|m| m.layer_ids().filter(|l| l.order == egui::Order::Foreground).find_map(|l| m.area_rect(l.id)))
            .expect("the menu is open");
        // Its first row is "Copy".
        let at = pos2(menu.center().x, menu.top() + 4.0 + 13.0);
        frame(&mut app, vec![egui::Event::PointerMoved(at)]);
        let pressed = frame(&mut app, vec![button(at, egui::PointerButton::Primary, true)]);
        let released = frame(&mut app, vec![button(at, egui::PointerButton::Primary, false)]);
        assert_eq!(pressed.or(released).as_deref(), Some(want.as_str()), "Copy copies the selection");
    }

    #[test]
    fn turn_changes_click_keeps_summary_and_first_diff_together_across_a_long_reply() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let key = threads::parser();
        app.open(&key, None);
        let t = app.client.state.transcripts.get_mut(&key).unwrap();
        let mut items = t.items().to_vec();
        let edit = items.iter_mut().find(|item| item.id.as_str() == "parser-3").unwrap();
        let ItemBody::ToolCall(tool) = &mut edit.body else { unreachable!() };
        tool.tool = hird_protocol::ToolKind::FileChange;
        tool.exit_code = None;
        tool.output = ["first", "second"].map(|path| {
            format!("--- a/{path}\n+++ b/{path}\n@@ -1 +1,30 @@\n-before\n{}", "+after\n".repeat(30))
        }).concat();
        let answer = items.iter_mut().find(|item| item.id.as_str() == "parser-12").unwrap();
        let ItemBody::AgentMessage(message) = &mut answer.body else { unreachable!() };
        message.text = "A long answer.\n\n".repeat(60);
        t.replace_all(items, 99);

        // The command next to the edit stays before the reply. Selection and
        // offscreen copy follow the new visual order, including both files.
        let mut expansion = hird_core::activity::Expansion::default();
        expansion.turns.insert((key.clone(), "p-t1".into()));
        let state = &app.client.state;
        let t = &state.transcripts[&key];
        let review = group_turn_diffs(blocks(state, &AttentionMap::compute(state), &key, &expansion));
        let units = item_units(&review, t, t.items().len() - 1);
        assert_eq!(units.len(), 4);
        assert!(units.windows(2).all(|pair| pair[0].0 < pair[1].0));
        assert!(units[1].1[0].starts_with("Changed 2 files"));
        assert!(units[2].1[0].contains("first"));
        assert!(units[3].1[0].contains("second"));
        assert!(item_units(&review, t, 2).is_empty());
        assert_eq!(item_units(&review, t, 3).len(), 1);

        // Copy across the same turn before grouping, while grouped and after
        // hiding. Include the following item so the old review slots are in range.
        let mut selection = crate::seltext::TextSel::default();
        expansion.turns.clear();
        expansion.runs.insert((key.clone(), "parser-3".into()));
        let activity = blocks(state, &AttentionMap::compute(state), &key, &expansion);
        let pos = |i| hird_core::selection::TextPos::new(Unit::new(i, 0), 0, 0);
        for layout in [&activity, &review, &activity] {
            selection.begin(&key);
            selection.group_files(grouped_file_units(layout, t));
            selection.drag.select(pos(0), pos(t.items().len()));
            let copied = selection.copy(|index| item_units(layout, t, index));
            for title in [&units[2].1[0], &units[3].1[0]] {
                assert_eq!(copied.matches(title.as_str()).count(), 1);
            }
        }

        app.ui.scroll_end = true;
        crate::anchors::enable(true);
        let mut frame = |events| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 320.0))),
                events, ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                crate::anchors::clear(ui.ctx());
                let map = AttentionMap::compute(&app.client.state);
                transcript(ui, &mut app, &map, &key, 0, &mut Vec::new());
            });
            output.textures_delta.clear();
        };
        let summary = "transcript.row.~changes:p-t1";
        let file = "transcript.row.parser-3#0";
        for expanded in [true, false] {
            for _ in 0..8 { frame(vec![]); }
            let at = crate::anchors::snapshot(&ctx)[summary].visual.center();
            frame(vec![egui::Event::PointerMoved(at)]);
            for pressed in [true, false] {
                frame(vec![egui::Event::PointerButton {
                    pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE,
                }]);
            }
            for _ in 0..8 { frame(vec![]); }
            let found = crate::anchors::snapshot(&ctx);
            let heading = found[summary].visual;
            assert!(found["thread.transcript"].visual.contains_rect(heading));
            assert_eq!(found.contains_key(file), expanded);
            if expanded {
                let gap = found[file].visual.top() - heading.bottom();
                assert!((0.0..=hird_core::design::space::L).contains(&gap), "gap {gap}");
            }
        }
        assert!(app.ui.expansion.turns.is_empty());
    }

    /// Going to an item puts its top `timeline::ITEM_MARGIN` below the view's top, and keeps it
    /// there while the heights around it are measured: sticking to the bottom never wins.
    #[test]
    fn going_to_an_item_pins_it_below_the_top_of_the_view() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        if let Some(h) = &app.demo {
            h.play(Scene::AgentCalls);
            h.drain();
        }
        app.pump_demo();
        let key = threads::orchestrator();
        app.open(&key, None);
        app.ui.scroll_to = Some("ac1".into());
        app.ui.scroll_end = false;
        crate::anchors::enable(true);
        for _ in 0..24 {
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 260.0))), ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| {
                let map = AttentionMap::compute(&app.client.state);
                transcript(ui, &mut app, &map, &key, 0, &mut Vec::new());
            });
            out.textures_delta.clear();
        }
        let found = crate::anchors::snapshot(&ctx);
        let view = found.get("thread.transcript").expect("the transcript").visual;
        let row = found.get("transcript.row.ac1").expect("ac1 is in view").visual;
        let at = row.top() - view.top();
        assert!((at - hird_core::timeline::ITEM_MARGIN).abs() < 1.0, "ac1 is {at} below the view's top");
    }

    #[test]
    fn an_indexed_agent_reference_in_prose_opens_the_named_thread() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let caller = threads::orchestrator();
        let billing = threads::billing();
        let named = ThreadKey::new(billing.target.clone(), "hird-01234567-89ab-cdef-0123-456789abcdef");
        let mut summary = app.client.state.summary(&billing).unwrap().clone();
        summary.id = named.thread.clone();
        app.client.state.upsert_summary(&named.target, summary);
        let prose = markdown::parse(&format!("Review **{}** for the result.", named.address()));
        let blocks: Vec<_> = prose.iter().collect();
        let mut frame = |events| {
            let mut actions = Vec::new();
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(850.0, 600.0))),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                let mut view = View {
                    p: Palette::DARK,
                    state: &app.client.state,
                    attention: &AttentionMap::compute(&app.client.state),
                    ui: &mut app.ui,
                    md: &mut app.md,
                    images: &mut app.images,
                };
                view.chat_prose(ui, Unit::new(0, 0), &caller, &blocks, size::PROSE, &mut actions);
            });
            output.textures_delta.clear();
            actions
        };
        frame(Vec::new());
        let rect: Rect = ctx.data(|d| d.get_temp(egui::Id::unique(("test-pill", "billing-service")))).expect("the prose reference is a pill");
        let pos = pos2(rect.left() + hird_core::design::space::S + crate::agents_ui::INLINE_LOGO / 2.0, rect.center().y);
        frame(vec![egui::Event::PointerMoved(pos)]);
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        assert!(frame(vec![button(true), button(false)]).iter().any(|action| {
            matches!(action, Action::OpenAt(key, _) if key == &named)
        }));
    }

    #[test]
    fn clicking_a_pill_opens_that_thread_and_clicking_the_line_expands_it() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        if let Some(h) = &app.demo {
            h.play(Scene::AgentCalls);
            h.drain();
        }
        app.pump_demo();
        let key = threads::orchestrator();
        app.open(&key, None);
        let frame = |app: &mut HirdApp, events: Vec<egui::Event>| {
            let mut actions = Vec::new();
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 4000.0))), events, ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| {
                let map = AttentionMap::compute(&app.client.state);
                transcript(ui, app, &map, &key, 0, &mut actions);
            });
            out.textures_delta.clear();
            actions
        };
        for _ in 0..3 {
            frame(&mut app, Vec::new());
        }
        let rect: Rect = ctx.data(|d| d.get_temp(egui::Id::unique(("test-link", "billing-service")))).expect("the billing-service link was drawn");
        let at = rect.center();
        let click = |at: egui::Pos2| {
            vec![
                egui::Event::PointerMoved(at),
                egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE },
                egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE },
            ]
        };
        frame(&mut app, vec![egui::Event::PointerMoved(at)]);
        let actions = frame(&mut app, click(at));
        assert!(
            actions.iter().any(|a| matches!(a, Action::OpenAt(k, _) if *k == threads::billing())),
            "the pill opens billing-service"
        );
        // The last billing-service pill drawn is the wait line's ("reported back").
        assert!(!app.ui.expansion.lines.contains(&(key.clone(), "ac5".into())), "a pill click does not expand the line");
        // Beside the pill, the row expands to the full message.
        let beside = pos2(rect.right() + 200.0, at.y);
        frame(&mut app, vec![egui::Event::PointerMoved(beside)]);
        frame(&mut app, click(beside));
        assert!(app.ui.expansion.lines.contains(&(key.clone(), "ac5".into())), "the line opens");
    }

    #[test]
    fn sticky_group_headers_pin_stack_exit_and_collapse_in_place() {
        use hird_protocol::{Epoch, Item, ItemBody, ItemId, ItemStatus, JournalPosition, Seq, TargetId, ThreadId, ToolCallItem, ToolKind, TurnId, UserMessageItem};
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let key = ThreadKey::new(TargetId::new("local"), ThreadId::new("sticky-test"));
        let mut t = Transcript::new();
        let mut seq = 1u64;
        let mut push = |id: &str, turn: &str, body: ItemBody, at: i64| {
            t.upsert(Item {
                id: ItemId::new(id),
                turn_id: TurnId::new(turn),
                status: ItemStatus::Completed,
                body,
                started_at: Some(hird_core::time::timestamp(at)),
                completed_at: Some(hird_core::time::timestamp(at + 1)),
            }, seq);
            seq += 1;
        };
        let user_msg = |text: &str| ItemBody::UserMessage(UserMessageItem {
            parts: vec![InputPart::text(text)], op_id: None, sent_from: None,
        });
        let tool_cmd = |title: &str| ItemBody::ToolCall(ToolCallItem {
            tool: ToolKind::Command, title: title.to_owned(), input: None, output: String::new(),
            output_truncated: false, output_bytes: None, exit_code: Some(0), cwd: None,
            agent_call: None, workflow: None, skill: None, images: Vec::new(), source: None, duration_ms: None,
            active_title: None, name: None, holds_label: None, quiet: false, output_format: None, output_redundant: false, wake_schedule_id: None,
        });
        let prose = |text: &str| ItemBody::AgentMessage(hird_protocol::AgentMessageItem { text: text.to_owned() });

        // Turn 1 (finished): user prompt, 12 non-script commands (folds into Block::Folded), then long final prose.
        push("u1", "t1", user_msg("Investigate the sticky headers"), 1000);
        for n in 1..=12 {
            push(&format!("c{n}"), "t1", tool_cmd(&format!("Checked step {n}")), 1000 + n);
        }
        let long_reply = (1..=30).map(|i| format!("Final reply paragraph {i} with enough content to scroll well past the group.")).collect::<Vec<_>>().join("\n\n");
        push("a1", "t1", prose(&long_reply), 1030);
        t.position = Some(JournalPosition { epoch: Epoch(1), seq: Seq(seq) });

        app.client.state.transcripts.insert(key.clone(), t);
        app.ui.worked.toggle(&key, &TurnId::new("t1"));
        app.ui.expansion.toggle_run(&key, &ItemId::new("c1"));
        app.ui.scroll_end = false;
        app.ui.at_end = None;
        crate::anchors::enable(true);

        let run = |app: &mut HirdApp, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(900.0, 220.0))),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                let map = AttentionMap::compute(&app.client.state);
                transcript(ui, app, &map, &key, 0, &mut Vec::new());
            });
            out.textures_delta.clear();
        };

        // Measure blocks first at top.
        for _ in 0..4 {
            run(&mut app, Vec::new());
        }

        // Scroll into the middle of the 12-step run (past both Worked and Folded headers).
        let drag_id = egui::Id::unique(("transcript-scroll-drag", key.to_string()));
        ctx.data_mut(|d| d.insert_temp(drag_id, 220.0_f32));
        for _ in 0..3 {
            run(&mut app, Vec::new());
        }
        let found = crate::anchors::snapshot(&ctx);
        let view = found.get("thread.transcript").expect("transcript anchor").visual;
        let worked = found.get("transcript.row.~worked:t1").expect("sticky worked header").visual;
        let folded = found.get("transcript.row.~folded:c1").expect("sticky folded header").visual;
        assert!((worked.top() - view.top()).abs() < 1.5, "worked pinned at top: worked={worked:?} view={view:?}");
        assert!((folded.top() - worked.bottom()).abs() < 1.5, "folded pinned directly below worked: folded={folded:?} worked={worked:?}");

        // Scroll well past the end of the group into the final prose: both sticky headers exit.
        ctx.data_mut(|d| d.insert_temp(drag_id, 900.0_f32));
        for _ in 0..3 {
            run(&mut app, Vec::new());
        }
        let found = crate::anchors::snapshot(&ctx);
        assert!(!found.contains_key("transcript.row.~worked:t1"), "worked exited after group ended");
        assert!(!found.contains_key("transcript.row.~folded:c1"), "folded exited after group ended");

        // Scroll back into the group and click the sticky Folded header to collapse it.
        ctx.data_mut(|d| d.insert_temp(drag_id, 220.0_f32));
        for _ in 0..3 {
            run(&mut app, Vec::new());
        }
        let found = crate::anchors::snapshot(&ctx);
        let folded = found.get("transcript.row.~folded:c1").expect("sticky folded header").visual;
        let at = folded.center();
        run(&mut app, vec![egui::Event::PointerMoved(at)]);
        run(&mut app, vec![
            egui::Event::PointerMoved(at),
            egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE },
            egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE },
        ]);
        assert!(!app.ui.expansion.runs.contains(&(key.clone(), ItemId::new("c1"))), "clicking sticky folded header closes the group");
        for _ in 0..3 {
            run(&mut app, Vec::new());
        }
        let after = crate::anchors::snapshot(&ctx);
        let collapsed = after.get("transcript.row.~folded:c1").expect("collapsed folded row stays visible in place").visual;
        let view = after.get("thread.transcript").expect("transcript anchor").visual;
        assert!(collapsed.top() >= view.top() - 1.0 && collapsed.bottom() <= view.bottom() + 1.0,
            "collapsed header stays in viewport: collapsed={collapsed:?} view={view:?}");
    }

    #[test]
    fn sticky_script_group_header_pins_while_scrolling_scripts_and_exits_after() {
        use hird_protocol::{Epoch, Item, ItemBody, ItemId, ItemStatus, JournalPosition, Seq, TargetId, ThreadId, ToolCallItem, ToolKind, TurnId, UserMessageItem};
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let key = ThreadKey::new(TargetId::new("local"), ThreadId::new("sticky-scripts"));
        let mut t = Transcript::new();
        let mut seq = 1u64;
        let mut push = |id: &str, body: ItemBody| {
            t.upsert(Item {
                id: ItemId::new(id),
                turn_id: TurnId::new("t1"),
                status: ItemStatus::Completed,
                body,
                started_at: None,
                completed_at: None,
            }, seq);
            seq += 1;
        };
        push("u1", ItemBody::UserMessage(UserMessageItem {
            parts: vec![InputPart::text("Run scripts")], op_id: None, sent_from: None,
        }));
        for n in 1..=10 {
            push(&format!("s{n}"), ItemBody::ToolCall(ToolCallItem {
                tool: ToolKind::Command,
                title: format!("Ran `bash -c 'echo step {n}'`"),
                input: Some(serde_json::json!({ "command": format!("bash -c 'echo step {n}'") })),
                output: String::new(), output_truncated: false, output_bytes: None,
                exit_code: Some(0), cwd: None, agent_call: None, workflow: None,
                skill: None, images: Vec::new(), source: None, duration_ms: None,
            active_title: None, name: None, holds_label: None, quiet: false, output_format: None, output_redundant: false, wake_schedule_id: None,
            }));
        }
        let trailing = (1..=25).map(|i| format!("Following line {i} after the script group.")).collect::<Vec<_>>().join("\n\n");
        push("a1", ItemBody::AgentMessage(hird_protocol::AgentMessageItem { text: trailing }));
        t.active_turn = Some(TurnId::new("t1"));
        t.position = Some(JournalPosition { epoch: Epoch(1), seq: Seq(seq) });

        app.client.state.transcripts.insert(key.clone(), t);
        app.ui.expansion.toggle_run(&key, &ItemId::new("s1"));
        app.ui.scroll_end = false;
        app.ui.at_end = None;
        crate::anchors::enable(true);

        let run = |app: &mut HirdApp| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(900.0, 200.0))),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                let map = AttentionMap::compute(&app.client.state);
                transcript(ui, app, &map, &key, 0, &mut Vec::new());
            });
            out.textures_delta.clear();
        };

        for _ in 0..4 {
            run(&mut app);
        }
        let drag_id = egui::Id::unique(("transcript-scroll-drag", key.to_string()));
        ctx.data_mut(|d| d.insert_temp(drag_id, 180.0_f32));
        for _ in 0..3 {
            run(&mut app);
        }
        let found = crate::anchors::snapshot(&ctx);
        let view = found.get("thread.transcript").expect("transcript anchor").visual;
        let scripts = found.get("transcript.row.~folded:s1").expect("sticky script group header").visual;
        assert!((scripts.top() - view.top()).abs() < 1.5, "script group header pinned at top: scripts={scripts:?} view={view:?}");

        ctx.data_mut(|d| d.insert_temp(drag_id, 700.0_f32));
        for _ in 0..3 {
            run(&mut app);
        }
        let found = crate::anchors::snapshot(&ctx);
        assert!(!found.contains_key("transcript.row.~folded:s1"), "script group header exited after scripts ended");
    }

    #[test]
    fn sticky_failed_turn_pins_its_line_without_its_error() {
        use hird_protocol::{Epoch, Item, ItemBody, ItemId, ItemStatus, JournalPosition, Seq, TargetId, ThreadId, ToolCallItem, ToolKind, TurnId, UserMessageItem};
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let key = ThreadKey::new(TargetId::new("local"), ThreadId::new("sticky-failed"));
        let mut t = Transcript::new();
        let mut seq = 1u64;
        let mut push = |id: &str, turn: &str, body: ItemBody, at: i64| {
            t.upsert(Item {
                id: ItemId::new(id),
                turn_id: TurnId::new(turn),
                status: ItemStatus::Completed,
                body,
                started_at: Some(hird_core::time::timestamp(at)),
                completed_at: Some(hird_core::time::timestamp(at + 1)),
            }, seq);
            seq += 1;
        };
        let user_msg = |text: &str| ItemBody::UserMessage(UserMessageItem {
            parts: vec![InputPart::text(text)], op_id: None, sent_from: None,
        });
        let tool_cmd = |title: &str| ItemBody::ToolCall(ToolCallItem {
            tool: ToolKind::Command, title: title.to_owned(), input: None, output: String::new(),
            output_truncated: false, output_bytes: None, exit_code: Some(0), cwd: None,
            agent_call: None, workflow: None, skill: None, images: Vec::new(), source: None, duration_ms: None,
            active_title: None, name: None, holds_label: None, quiet: false, output_format: None, output_redundant: false, wake_schedule_id: None,
        });
        let prose = |text: &str| ItemBody::AgentMessage(hird_protocol::AgentMessageItem { text: text.to_owned() });

        // Turn 1 (finished): user prompt, 12 non-script commands (folds into Block::Folded), then long final prose.
        push("u1", "t1", user_msg("Investigate the sticky headers"), 1000);
        for n in 1..=12 {
            push(&format!("c{n}"), "t1", tool_cmd(&format!("Checked step {n}")), 1000 + n);
        }
        let long_reply = (1..=30).map(|i| format!("Final reply paragraph {i} with enough content to scroll well past the group.")).collect::<Vec<_>>().join("\n\n");
        push("a1", "t1", prose(&long_reply), 1030);
        t.position = Some(JournalPosition { epoch: Epoch(1), seq: Seq(seq) });
        let error = (1..=6).map(|i| format!("error line {i}")).collect::<Vec<_>>().join("\n");
        t.turns.entry(TurnId::new("t1")).or_default().ended = Some(hird_core::turns::TurnEnd {
            status: hird_protocol::TurnStatus::Failed, at: None, error: Some(error),
        });

        app.client.state.transcripts.insert(key.clone(), t);
        app.ui.worked.toggle(&key, &TurnId::new("t1"));
        app.ui.expansion.toggle_run(&key, &ItemId::new("c1"));
        app.ui.scroll_end = false;
        app.ui.at_end = None;
        crate::anchors::enable(true);

        let run = |app: &mut HirdApp, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(900.0, 220.0))),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                let map = AttentionMap::compute(&app.client.state);
                transcript(ui, app, &map, &key, 0, &mut Vec::new());
            });
            out.textures_delta.clear();
        };

        // Measure blocks first at top.
        for _ in 0..4 {
            run(&mut app, Vec::new());
        }

        // Scroll into the middle of the 12-step run (past both Worked and Folded headers).
        let drag_id = egui::Id::unique(("transcript-scroll-drag", key.to_string()));
        ctx.data_mut(|d| d.insert_temp(drag_id, 220.0_f32));
        for _ in 0..3 {
            run(&mut app, Vec::new());
        }
        let found = crate::anchors::snapshot(&ctx);
        let view = found.get("thread.transcript").expect("transcript anchor").visual;
        let worked = found.get("transcript.row.~worked:t1").expect("sticky worked header").visual;
        let folded = found.get("transcript.row.~folded:c1").expect("sticky folded header").visual;
        assert!((worked.top() - view.top()).abs() < 1.5, "worked pinned at top: worked={worked:?} view={view:?}");
        assert!((folded.top() - worked.bottom()).abs() < 1.5, "only the failed line is pinned, so the folded header sits right below it: folded={folded:?} worked={worked:?}");
    }

    #[test]
    fn open_folded_run_indents_its_lines_and_collapses_via_guide() {
        use hird_core::design::space;
        use hird_protocol::{Epoch, Item, ItemBody, ItemId, ItemStatus, JournalPosition, Seq, TargetId, ThreadId, ToolCallItem, ToolKind, TurnId, UserMessageItem};
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let key = ThreadKey::new(TargetId::new("local"), ThreadId::new("indent-test"));
        let mut t = Transcript::new();
        let mut seq = 1u64;
        let mut push = |id: &str, body: ItemBody, status: ItemStatus| {
            t.upsert(Item {
                id: ItemId::new(id),
                turn_id: TurnId::new("t1"),
                status,
                body,
                started_at: None,
                completed_at: None,
            }, seq);
            seq += 1;
        };
        let make_tool = |tool: ToolKind, title: &str, input: Option<serde_json::Value>| ItemBody::ToolCall(ToolCallItem {
            tool,
            title: title.to_owned(),
            active_title: Some(title.to_owned()),
            input,
            output: "ok".to_owned(),
            output_truncated: false, output_bytes: None, exit_code: None, cwd: None,
            agent_call: None, workflow: None, skill: None, images: Vec::new(), source: None,
            duration_ms: None, name: None, holds_label: None, quiet: false,
            output_format: None, output_redundant: false, wake_schedule_id: None,
        });
        push("u1", ItemBody::UserMessage(UserMessageItem {
            parts: vec![InputPart::text("Run it")], op_id: None, sent_from: None,
        }), ItemStatus::Completed);
        push("s1", make_tool(ToolKind::Command, "Commit the merge", Some(serde_json::json!({ "command": "bash -lc 'git commit -m ok'" }))), ItemStatus::InProgress);
        push("r1", make_tool(ToolKind::Other, "Read Cargo.toml", None), ItemStatus::Completed);
        t.active_turn = Some(TurnId::new("t1"));
        t.position = Some(JournalPosition { epoch: Epoch(1), seq: Seq(seq) });

        app.client.state.transcripts.insert(key.clone(), t);
        app.ui.expansion.toggle_run(&key, &ItemId::new("s1"));
        app.ui.scroll_end = false;
        app.ui.at_end = None;
        crate::anchors::enable(true);

        let run = |app: &mut HirdApp, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(900.0, 320.0))),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                crate::anchors::clear(ui.ctx());
                let map = AttentionMap::compute(&app.client.state);
                transcript(ui, app, &map, &key, 0, &mut Vec::new());
            });
            out.textures_delta.clear();
        };

        for _ in 0..4 {
            run(&mut app, Vec::new());
        }
        let found = crate::anchors::snapshot(&ctx);
        let header = found.get("transcript.row.~folded:s1").expect("open script group header").visual;
        let child = found.get("transcript.row.s1").expect("indented script child row").visual;
        let standalone = found.get("transcript.row.r1").expect("standalone row").visual;

        assert!((child.left() - (header.left() + space::XL)).abs() < 1.0,
            "child row should be indented by space::XL: header={header:?} child={child:?}");
        assert!((child.right() - header.right()).abs() < 1.0,
            "child row should keep the column right edge: header={header:?} child={child:?}");
        assert!((standalone.left() - header.left()).abs() < 1.0,
            "standalone row outside the group should not be indented: header={header:?} standalone={standalone:?}");

        // Clicking the collapse guide at column_left + space::XL - space::M closes the group.
        let column_left = header.left() + space::S;
        let guide_pos = pos2(column_left + space::XL - space::M, child.center().y);
        run(&mut app, vec![egui::Event::PointerMoved(guide_pos)]);
        for pressed in [true, false] {
            run(&mut app, vec![egui::Event::PointerButton {
                pos: guide_pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE,
            }]);
        }
        assert!(!app.ui.expansion.runs.contains(&(key.clone(), ItemId::new("s1"))),
            "clicking the group guide should collapse the open folded run");
    }
}
