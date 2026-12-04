//! The sidebar: a flat list under sticky headers (no tree), virtualised.

use egui::{self, Margin, Rect, Sense, pos2, vec2};
use yaac_core::attention::AttentionMap;
use yaac_core::sidebar::{NeedsCycle, Order, RowRight, Section, SectionKind, hub_footer, needs_you, sections, title_width};
use yaac_core::thread_menu::{MenuAction, MenuEntry, thread_menu};
use yaac_core::state::Selection;

use crate::app::{Action, Menu, YaacApp};
use crate::icons;
use crate::theme::{self, size};
use crate::widgets;

const ROW: f32 = 28.0;
const ROW2: f32 = 44.0;
const HEAD: f32 = 26.0;
const HEAD_GAP: f32 = 12.0;

enum Line<'a> {
    Head(&'a Section),
    Row(&'a Section, usize),
}

pub(crate) fn window_sections(app: &YaacApp, map: &AttentionMap, now: i64) -> Vec<Section> {
    sections_for_query(app, map, now, &app.ui.search)
}

pub(crate) fn new_thread_in_section(app: &YaacApp, section: &Section) -> Option<Action> {
    if section.kind != SectionKind::Group {
        return None;
    }
    let header = section.header.as_ref()?;
    let first = &section.rows.first()?.key;
    if section.rows.iter().any(|row| row.key.target != first.target) {
        return None;
    }
    let state = &app.client.state;
    let project = state.project_of(first).filter(|p| {
        (app.ui.grouping.project || app.ui.grouping.worktree)
            && section.rows.iter().all(|row| state.project_of(&row.key) == Some(*p))
    });
    let worktree = if app.ui.grouping.worktree && project.is_some() {
        let checkout = |key| yaac_core::moving::current(state, key).and_then(|d| d.worktree);
        checkout(first).filter(|root| section.rows.iter().all(|row| checkout(&row.key).as_ref() == Some(root)))
    } else {
        None
    };
    Some(Action::NewAt {
        target: first.target.clone(),
        project: project.map(|p| p.id.clone()),
        worktree,
        folder: header.folder.as_ref().map(|(_, folder)| folder.clone()),
    })
}

pub(crate) fn sections_for_query(app: &YaacApp, map: &AttentionMap, now: i64, query: &str) -> Vec<Section> {
    let open = yaac_core::sidebar::Open { muted: app.ui.muted_open, archived: app.ui.archived_open };
    let mut sections = sections(&app.client.state, map, app.ui.grouping, app.ui.ordering, query, open, now, app.zone);
    for section in &mut sections {
        if query.trim().is_empty() && is_collapsible_group(section) && app.ui.collapsed_groups.contains(&section.id) {
            section.collapsed = !section.collapsed;
            if section.kind == SectionKind::Group
                && let Some(header) = &mut section.header
            {
                header.left = format!("{} · {}", header.left, section.count);
            }
        }
    }
    sections
}

fn is_collapsible_group(section: &Section) -> bool {
    section.header.is_some() && matches!(section.kind, SectionKind::Group | SectionKind::Pinned | SectionKind::UnplacedWorkers)
}

pub(crate) fn can_toggle_section(app: &YaacApp, section: &Section) -> bool {
    (app.ui.search.trim().is_empty() && is_collapsible_group(section))
        || matches!(section.kind, SectionKind::Muted | SectionKind::Archived)
}

pub(crate) fn toggle_section(app: &mut YaacApp, section: &Section) {
    match section.kind {
        SectionKind::Muted => app.ui.muted_open = !app.ui.muted_open,
        SectionKind::Archived => app.ui.archived_open = !app.ui.archived_open,
        _ if is_collapsible_group(section) => {
            if !app.ui.collapsed_groups.remove(&section.id) {
                app.ui.collapsed_groups.insert(section.id.clone());
            }
        }
        _ => return,
    }
    app.persist_prefs();
}

/// The hub badge and its drop-down: each saved hub (name, address, connection, a check on the
/// selected one) and **Hubs…**. Only with more than one hub saved.
#[cfg(feature = "hub")]
pub(crate) fn hub_switcher(ui: &mut egui::Ui, app: &mut YaacApp, actions: &mut Vec<Action>) {
    let Some(initial) = app.hub_badge() else { return };
    let p = app.p;
    let rows = app.hub_rows();
    let current = rows.iter().find(|h| h.selected).map(|h| h.name.clone()).unwrap_or_default();
    let r = crate::settings::hub_badge(ui, &p, &initial, true).on_hover_text(format!("Hub: {current}. Switch hub"));
    ui.add_space(-2.0);
    if r.clicked() {
        app.ui.hubs_menu = !app.ui.hubs_menu;
    }
    let mut open = app.ui.hubs_menu;
    crate::widgets::menu_popup(egui::Popup::from_response(&r), &p).kind(egui::PopupKind::Menu).open_bool(&mut open)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClick).show(|ui| {
            ui.set_min_width(280.0);
            for h in &rows {
                let (resp, rect) = widgets::menu_row(ui, &p, h.selected, true);
                let row = rect.shrink2(vec2(8.0, 3.0));
                ui.scope_builder(egui::UiBuilder::new().max_rect(row), |ui| {
                    ui.horizontal(|ui| {
                        crate::settings::hub_badge(ui, &p, &h.initial, h.selected);
                        ui.label(egui::RichText::new(&h.name).font(theme::bold(size::UI)));
                        ui.label(widgets::secondary(format!("{} · {}", h.detail, h.status), &p));
                        if h.selected {
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| ui.label("✓"));
                        }
                    });
                });
                if resp.clicked() && !h.selected {
                    actions.push(Action::SelectHub(h.index));
                }
            }
            ui.separator();
            if widgets::menu_item(ui, &p, "Hubs…", None, widgets::ItemKind::Normal).clicked() {
                actions.push(Action::SettingsPage(yaac_core::settings::Page::Hubs));
            }
        });
    app.ui.hubs_menu = open;
}

pub(crate) fn show(ui: &mut egui::Ui, app: &mut YaacApp, map: &AttentionMap, now: i64, actions: &mut Vec<Action>) {
    let p = app.p;
    // A fresh install: just the name, a disabled search field, and the footer (screen 07).
    let fresh = yaac_core::first_run::is_first_run(&app.client.state);
    ui.horizontal(|ui| {
        ui.set_min_height(28.0);
        // Several saved hubs (P412): the selected hub's initial, attached left of the mark.
        #[cfg(feature = "hub")]
        hub_switcher(ui, app, actions);
        ui.add(egui::Label::new(egui::RichText::new("YAAC").font(theme::bold(17.0))).selectable(false));
        if !fresh {
            ui.add_space(6.0);
            crate::nav::buttons(ui, app, actions, false);
            needs_button(ui, app, map, now, actions);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                // Collapse to the strip (Ctrl+B).
                let (r, resp) = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::click());
                if resp.hovered() || resp.has_focus() {
                    ui.painter().rect_filled(r, 5.0, p.faint);
                }
                icons::sidebar(ui.painter(), r.center(), 16.0, p.text2);
                if resp.on_hover_text(crate::commander::tip(app, "Collapse the sidebar", yaac_core::commands::Cmd::ToggleSidebar)).clicked() {
                    app.ui.sidebar.toggle();
                }
                if widgets::plain(ui, &p, "New", None).on_hover_text(crate::commander::tip(app, "New thread", yaac_core::commands::Cmd::NewThread)).clicked() {
                    actions.push(Action::NewThread);
                }
            });
        }
    });
    ui.add_space(8.0);
    search_field(ui, app, !fresh);
    ui.add_space(6.0);

    // Attached to a real hub, the search goes to the hub (by id or fuzzy title, across every
    // cached target, paged); the demo filters its own list.
    if app.uses_hub_search() {
        let q = app.ui.search.clone();
        app.client.find(&q);
        if app.client.state.find.is_some() {
            find_results(ui, app, map, actions);
            footer(ui, app, actions);
            return;
        }
    }
    inbox_rows(ui, app, actions);
    let fresh = window_sections(app, map, now);
    // Rows do not jump under the pointer (D116): while it is over the list, or a row's menu
    // is open, a reorder waits until it leaves.
    let pointer = ui.ctx().pointer_hover_pos();
    // A drag of rows to another group (D144) holds it too, wherever the pointer is.
    let hold = app.ui.drag.is_some()
        || (app.shots.is_none()
            && (matches!(app.ui.menu, Some(Menu::Context(_) | Menu::Selection(_) | Menu::Header(_))) || pointer.is_some_and(|pt| app.ui.list_rect.is_some_and(|r| r.contains(pt)))));
    let secs = app.ui.steady.apply(fresh, hold);
    // The multi-selection (D138) keeps only rows still listed, in the order they are shown.
    let order: Vec<yaac_core::ThreadKey> = secs.iter().flat_map(|s| s.visible_rows().iter().map(|r| r.key.clone())).collect();
    app.ui.list_sel.retain_listed(&order);
    list_keys(ui.ctx(), app, &order);
    app.ui.list_order = order;
    let mut lines: Vec<(f32, f32, Line<'_>)> = Vec::new();
    let mut y = 0.0;
    for (i, s) in secs.iter().enumerate() {
        if s.header.is_some() {
            if i > 0 {
                y += HEAD_GAP;
            }
            lines.push((y, HEAD, Line::Head(s)));
            y += HEAD;
        }
        for (r, row) in s.visible_rows().iter().enumerate() {
            let h = if row.line2.is_some() { ROW2 } else { ROW };
            lines.push((y, h, Line::Row(s, r)));
            y += h;
        }
    }
    let total = y;
    let footer_h = if app.demo.is_some() { 74.0 } else { 40.0 };
    let bar = bar_height(ui, app);
    // The rate-limit panel (D161) docks above the footer.
    let limits_h = crate::limits_ui::height(ui, app, now, ui.available_width());
    let list_h = ui.available_height() - footer_h - limits_h - bar.unwrap_or(0.0);
    let selected = app.client.state.selected_thread().cloned();
    let mut sa = egui::ScrollArea::vertical().id_salt("sidebar-list").max_height(list_h).auto_shrink([false, false]);
    if app.ui.sidebar_to_end {
        // Held for the screenshot's settle frames (the area learns its size on the first).
        app.ui.sidebar_to_end = app.shots.is_some();
        sa = sa.vertical_scroll_offset((total - list_h).max(0.0));
    }
    app.ui.list_rows.clear();
    app.ui.list_heads.clear();
    app.ui.drop_zones.clear();
    app.ui.header_menu_drawn = false;
    let shown = sa.show_viewport(ui, |ui, view| {
        ui.set_height(total);
        let origin = ui.max_rect().top();
        let left = ui.max_rect().left();
        let width = ui.max_rect().width();
        // Rows, only those in view.
        for (ly, h, line) in &lines {
            if ly + h < view.top() || *ly > view.bottom() {
                continue;
            }
            let rect = Rect::from_min_size(pos2(left, origin + ly), vec2(width, *h));
            let id = match line {
                Line::Head(s) | Line::Row(s, _) => &s.id,
            };
            // Where each section is, for dropping dragged rows on it (D144).
            match app.ui.drop_zones.last_mut() {
                Some((last, zone)) if last == id => *zone = zone.union(rect),
                _ => app.ui.drop_zones.push((id.clone(), rect)),
            }
            match line {
                Line::Head(s) => {
                    app.ui.list_heads.push((s.id.clone(), rect));
                    header(ui, app, s, rect, actions);
                }
                Line::Row(s, r) => row(ui, app, s, *r, rect, selected.as_ref(), now, actions),
            }
        }
        // Sticky header: the section being read stays pinned until the next pushes it away.
        let heads: Vec<(f32, &Section)> = lines.iter().filter_map(|(ly, _, l)| match l { Line::Head(s) => Some((*ly, *s)), _ => None }).collect();
        if let Some(pos) = heads.iter().rposition(|(hy, _)| *hy <= view.top()) {
            let (hy, s) = heads[pos];
            if hy < view.top() {
                let next = heads.get(pos + 1).map_or(f32::INFINITY, |(n, _)| *n - HEAD_GAP);
                let top = view.top().min(next - HEAD);
                let rect = Rect::from_min_size(pos2(left, origin + top), vec2(width, HEAD));
                ui.painter().rect_filled(rect, 0.0, p.panel);
                header(ui, app, s, rect, actions);
            }
        }
    });
    app.ui.list_rect = Some(shown.inner_rect);
    // Keep the zones inside the list's visible area.
    for (_, z) in &mut app.ui.drop_zones {
        *z = z.intersect(shown.inner_rect);
    }
    drag_overlay(ui, app, &secs, actions);
    if let Some(h) = bar {
        selection_bar(ui, app, h, actions);
    }
    crate::limits_ui::show(ui, app, now);
    footer(ui, app, actions);
}

/// The bottom bar's height with one line.
const BAR_H: f32 = 34.0;

/// The bulk report's text, wrapped to the bar.
fn report_galley(ui: &egui::Ui, app: &YaacApp, text: &str, width: f32) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple(text.to_owned(), theme::ui(size::SMALL), app.p.text, (width - 62.0).max(40.0));
    job.wrap.max_rows = 3;
    ui.fonts_mut(|f| f.layout_job(job))
}

/// The bar under the list, if it shows: one line for a selection, up to three for a report.
fn bar_height(ui: &egui::Ui, app: &YaacApp) -> Option<f32> {
    if !app.ui.list_sel.is_empty() {
        return Some(BAR_H);
    }
    let Some(r) = app.client.bulk_report.as_ref() else {
        // After a move that needed no confirmation: "Moved 2 threads to api · Undo" (D144).
        return app.client.move_notice.as_ref().map(|_| BAR_H);
    };
    let g = report_galley(ui, app, &r.text, ui.available_width());
    Some(BAR_H.max(g.size().y + 22.0))
}

/// Rows being dragged to another group (D144): the group under the pointer is outlined when
/// the rows can move there, and a small label beside the pointer says what dropping does —
/// "Move to api" — or why not, with the not-allowed cursor ("A thread cannot move to another
/// machine"). Releasing moves them: at once with an Undo in the bar, or through the Move
/// dialog when a working directory would change. Esc cancels.
fn drag_overlay(ui: &egui::Ui, app: &mut YaacApp, secs: &[Section], actions: &mut Vec<Action>) {
    let Some(drag) = app.ui.drag.clone() else { return };
    let ctx = ui.ctx().clone();
    let p = app.p;
    let forced = drag.force_over.is_some();
    if !forced && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        app.ui.drag = None;
        return;
    }
    let pointer = ctx.input(|i| i.pointer.latest_pos());
    let over = drag.force_over.clone().or_else(|| pointer.and_then(|pt| app.ui.drop_zones.iter().find(|(_, r)| r.contains(pt)).map(|(id, _)| id.clone())));
    let zone = over.as_ref().and_then(|id| app.ui.drop_zones.iter().find(|(z, _)| z == id).map(|(_, r)| *r));
    let st = &app.client.state;
    let verdict = over.as_ref().and_then(|id| secs.iter().find(|s| &s.id == id)).map_or(yaac_core::moving::Drop::Nothing, |s| yaac_core::moving::drop_on(st, app.ui.grouping, s, &drag.keys));
    let what = match drag.keys.as_slice() {
        [one] => st.summary(one).map_or_else(|| "1 thread".to_owned(), |s| s.title.clone()),
        many => format!("{} threads", many.len()),
    };
    let (hint, refused) = match &verdict {
        yaac_core::moving::Drop::Move { label, confirm, .. } => (Some(if *confirm { format!("Move to {label}…") } else { format!("Move to {label}") }), false),
        yaac_core::moving::Drop::Refused(why) => (Some(why.clone()), true),
        yaac_core::moving::Drop::Nothing => (None, false),
    };
    let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("sidebar-drag")));
    if let (yaac_core::moving::Drop::Move { .. }, Some(z)) = (&verdict, zone) {
        painter.rect_stroke(z.expand2(vec2(5.0, 3.0)), 7.0, egui::Stroke::new(2.0, p.focus), egui::StrokeKind::Inside);
    }
    ctx.set_cursor_icon(if refused { egui::CursorIcon::NotAllowed } else { egui::CursorIcon::Grabbing });
    // The label beside the pointer: what is dragged, and what dropping here does.
    let at = match (forced, pointer, zone) {
        (true, _, Some(z)) => pos2(z.left() + 150.0, z.top() + 40.0),
        (_, Some(pt), _) => pt + vec2(14.0, 12.0),
        _ => return,
    };
    let title = ui.fonts_mut(|f| f.layout_no_wrap(what, theme::bold(size::SMALL), p.text));
    let hint_g = hint.map(|h| ui.fonts_mut(|f| f.layout_no_wrap(h, theme::ui(size::SMALL), if refused { p.failed } else { p.text2 })));
    let w = title.size().x.max(hint_g.as_ref().map_or(0.0, |g| g.size().x + if refused { 18.0 } else { 0.0 })).min(320.0) + 20.0;
    let h = 10.0 + title.size().y + hint_g.as_ref().map_or(0.0, |g| g.size().y + 3.0) + 8.0;
    let card = Rect::from_min_size(at, vec2(w, h));
    painter.rect_filled(card, 6.0, p.raised);
    painter.rect_stroke(card, 6.0, egui::Stroke::new(1.0, p.border), egui::StrokeKind::Inside);
    let ty = card.top() + 8.0;
    let th = title.size().y;
    painter.galley(pos2(card.left() + 10.0, ty), title, p.text);
    if let Some(g) = hint_g {
        let mut x = card.left() + 10.0;
        if refused {
            icons::blocked(&painter, pos2(x + 6.0, ty + th + 3.0 + g.size().y / 2.0), 12.0, p.failed);
            x += 18.0;
        }
        painter.galley(pos2(x, ty + th + 3.0), g, p.text2);
    }
    if forced {
        return;
    }
    if ctx.input(|i| !i.pointer.any_down()) {
        app.ui.drag = None;
        if let yaac_core::moving::Drop::Move { keys, to, label, confirm } = verdict {
            if confirm {
                actions.push(Action::OpenMove(keys, Some(to)));
            } else {
                let notice = yaac_core::moving::notice(&app.client.state, &keys, &label);
                actions.push(Action::Move(keys.into_iter().map(|k| (k, to.clone())).collect(), Some(notice)));
            }
        }
    }
}

/// A dialog or the Commander is open: the list's keys are not the list's then.
fn modal_open(app: &YaacApp) -> bool {
    let u = &app.ui;
    u.commander.is_some()
        || app.client.family_archive_review.is_some()
        || app.client.family_archive_report.is_some()
        || u.mute.is_some()
        || u.archive.is_some()
        || u.bulk_archive.is_some()
        || u.move_dialog.is_some()
        || u.delete.is_some()
        || u.rename.is_some()
        || u.fork.is_some()
        || u.create_project.is_some()
        || u.quit_confirm
}

/// The list's keys (D138), with focus in the list: Ctrl+A selects every listed row,
/// Shift+Up/Down extend the selection, Esc clears it. A press elsewhere, or a text field
/// taking the caret, moves focus out of the list.
fn list_keys(ctx: &egui::Context, app: &mut YaacApp, order: &[yaac_core::ThreadKey]) {
    if let Some(pt) = ctx.input(|i| if i.pointer.any_pressed() { i.pointer.interact_pos() } else { None }) {
        app.ui.list_focus = app.ui.list_rect.is_some_and(|r| r.contains(pt));
    }
    if ctx.text_edit_focused() || app.ui.focus_card.is_some() {
        app.ui.list_focus = false;
    }
    if !app.ui.list_focus || modal_open(app) {
        return;
    }
    let esc_clears = app.ui.menu.is_none() && !app.ui.list_sel.is_empty();
    let (all, up, down, esc) = ctx.input_mut(|i| {
        (
            i.consume_key(egui::Modifiers::COMMAND, egui::Key::A),
            i.consume_key(egui::Modifiers::SHIFT, egui::Key::ArrowUp),
            i.consume_key(egui::Modifiers::SHIFT, egui::Key::ArrowDown),
            esc_clears && i.consume_key(egui::Modifiers::NONE, egui::Key::Escape),
        )
    });
    let open = app.client.state.selected_thread().cloned();
    if all {
        app.ui.list_sel.select_all(order);
    }
    if up {
        app.ui.list_sel.extend(order, -1, open.as_ref());
    }
    if down {
        app.ui.list_sel.extend(order, 1, open.as_ref());
    }
    if esc {
        app.ui.list_sel.clear();
    }
}

/// The bar under the list (D138): "3 selected · Archive · Mute ×" while rows are selected;
/// otherwise the report of the last bulk Archive that did not simply succeed, until closed.
fn selection_bar(ui: &mut egui::Ui, app: &mut YaacApp, height: f32, actions: &mut Vec<Action>) {
    let p = app.p;
    ui.add_space(2.0);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    let inner = rect.shrink2(vec2(0.0, 3.0));
    ui.painter().rect_filled(inner, 6.0, p.faint);
    let cy = inner.top() + (BAR_H - 6.0) / 2.0;
    let font = theme::ui(size::SMALL);
    // The close cross at the right end.
    let x_rect = Rect::from_center_size(pos2(inner.right() - 14.0, cy), vec2(22.0, 22.0));
    let close = ui.interact(x_rect, egui::Id::unique("selection-bar-close"), Sense::click());
    if close.hovered() {
        ui.painter().rect_filled(x_rect, 4.0, p.selected);
    }
    icons::close(ui.painter(), x_rect.center(), 14.0, p.text2);
    if app.ui.list_sel.is_empty() && app.client.bulk_report.is_none() {
        // "Moved 2 threads to api · Undo" (D144).
        let Some(n) = app.client.move_notice.clone() else { return };
        let undo = ui.fonts_mut(|f| f.layout_no_wrap("Undo".to_owned(), theme::bold(size::SMALL), p.text));
        let ur = Rect::from_min_size(pos2(x_rect.left() - 10.0 - undo.size().x - 12.0, cy - 11.0), vec2(undo.size().x + 12.0, 22.0));
        let text = widgets::elided(ui, &n.text, &font, p.text, (ur.left() - inner.left() - 18.0).max(10.0));
        ui.painter().galley(pos2(inner.left() + 10.0, cy - text.size().y / 2.0), text, p.text);
        let ub = ui.interact(ur, egui::Id::unique("move-notice-undo"), Sense::click());
        if ub.hovered() {
            ui.painter().rect_filled(ur, 4.0, p.selected);
        }
        let uh = undo.size().y;
        ui.painter().galley(pos2(ur.left() + 6.0, cy - uh / 2.0), undo, p.text);
        if ub.on_hover_text("Put them back where they were").clicked() {
            actions.push(Action::UndoMove);
        }
        if close.on_hover_text("Dismiss").clicked() {
            actions.push(Action::DismissMoveNotice);
        }
        return;
    }
    if app.ui.list_sel.is_empty() {
        let Some(r) = app.client.bulk_report.clone() else { return };
        icons::warning(ui.painter(), pos2(inner.left() + 14.0, cy), 13.0, p.needs, p.faint);
        let g = report_galley(ui, app, &r.text, rect.width());
        let row_h = ui.fonts_mut(|f| f.row_height(&font));
        ui.painter().galley(pos2(inner.left() + 26.0, cy - row_h / 2.0), g, p.text);
        ui.interact(Rect::from_min_max(inner.min, pos2(x_rect.left(), inner.bottom())), egui::Id::unique("selection-bar-report"), Sense::hover()).on_hover_text(r.detail.join("\n"));
        if close.on_hover_text("Dismiss").clicked() {
            app.client.bulk_report = None;
        }
        return;
    }
    let n = app.ui.list_sel.len();
    let label = ui.fonts_mut(|f| f.layout_no_wrap(format!("{n} selected"), font.clone(), p.text2));
    let mut x = inner.left() + 10.0;
    let lw = label.size().x;
    ui.painter().galley(pos2(x, cy - label.size().y / 2.0), label, p.text2);
    x += lw + 12.0;
    let keys = app.ui.list_sel.in_order(&app.ui.list_order);
    let orphans = app.client.state.hub.thread_family_delete && keys.iter().all(|key|
        yaac_core::worker_family::is_orphan(&app.client.state, key) && !yaac_core::worker_family::kept(&app.client.state, key));
    let entries = if orphans {
        [("Delete…", "selection-bar-delete", 2), ("Keep", "selection-bar-keep", 3)]
    } else { [("Archive", "selection-bar-archive", 0), ("Mute", "selection-bar-mute", 1)] };
    for (word, id, operation) in entries {
        let g = ui.fonts_mut(|f| f.layout_no_wrap(word.to_owned(), theme::bold(size::SMALL), p.text));
        let r = Rect::from_min_size(pos2(x - 6.0, cy - 11.0), vec2(g.size().x + 12.0, 22.0));
        if r.right() > x_rect.left() - 2.0 {
            break;
        }
        let resp = ui.interact(r, egui::Id::unique(id), Sense::click());
        if resp.hovered() {
            ui.painter().rect_filled(r, 4.0, p.selected);
        }
        let gw = g.size().x;
        ui.painter().galley(pos2(x, cy - g.size().y / 2.0), g, p.text);
        let (act, tip) = match operation {
            0 => (Action::OpenBulkArchive(keys.clone()), crate::commander::tip(app, "Archive the selected threads", yaac_core::commands::Cmd::ArchiveSelected)),
            1 => (Action::OpenBulkMute(keys.clone()), crate::commander::tip(app, "Mute the selected threads", yaac_core::commands::Cmd::MuteSelected)),
            2 => (Action::OpenBulkDelete(keys.clone()), "Review Delete for the selected workers".into()),
            _ => (Action::KeepOrphans(keys.clone(), true), "Keep the selected workers in the thread list".into()),
        };
        if resp.on_hover_text(tip).clicked() { actions.push(act); }
        x += gw + 16.0;
    }
    if close.on_hover_text("Clear the selection (Esc)").clicked() {
        actions.push(Action::ClearSelection);
    }
}

/// The dialogs of target inboxes (P418), above every thread: no thread holds them. One row
/// each — the needs-you mark, the title, "deployer · devbox" — that opens the dialog.
fn inbox_rows(ui: &mut egui::Ui, app: &YaacApp, actions: &mut Vec<Action>) {
    let p = app.p;
    let state = &app.client.state;
    let entries = state.inbox.needing_you();
    if entries.is_empty() {
        return;
    }
    for e in entries {
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::click());
        if resp.hovered() || resp.has_focus() {
            ui.painter().rect_filled(rect, 5.0, p.faint);
        }
        icons::exclaim(ui.painter(), pos2(rect.left() + 12.0, rect.top() + 13.0), 14.0, p.failed);
        let x = rect.left() + 26.0;
        let w = rect.right() - x - 6.0;
        let title = widgets::elided(ui, &e.dialog.title, &theme::ui(size::UI), p.text, w);
        ui.painter().galley(pos2(x, rect.top() + 4.0), title, p.text);
        let line = format!("{} · {}", e.dialog.source.name, state.target_name(e.target));
        let sub = widgets::elided(ui, &line, &theme::ui(size::SMALL), p.text2, w);
        ui.painter().galley(pos2(x, rect.top() + 22.0), sub, p.text2);
        if resp.on_hover_text(yaac_core::dialogs::source_line(e.dialog, &state.target_name(e.target))).clicked() {
            actions.push(Action::OpenInboxDialog(e.target.clone(), e.request.request_id.clone()));
        }
    }
    ui.add_space(6.0);
}

/// The Needs-you button (D117): the red exclamation beside the history buttons, with the
/// count, shown only while some thread needs the user. Each press opens the next one.
pub(crate) fn needs_button(ui: &mut egui::Ui, app: &YaacApp, map: &AttentionMap, now: i64, actions: &mut Vec<Action>) {
    let n = needs_you(&app.client.state, map, now).len();
    if n == 0 {
        return;
    }
    let p = app.p;
    let count = ui.fonts_mut(|f| f.layout_no_wrap(n.to_string(), theme::bold(size::SMALL), p.failed));
    let (r, resp) = ui.allocate_exact_size(vec2(26.0 + count.size().x, 26.0), Sense::click());
    if resp.hovered() || resp.has_focus() {
        ui.painter().rect_filled(r, 5.0, p.faint);
    }
    icons::exclaim(ui.painter(), pos2(r.left() + 12.0, r.center().y), 16.0, p.failed);
    ui.painter().galley(pos2(r.left() + 22.0, r.center().y - count.size().y / 2.0), count, p.failed);
    if resp.on_hover_text(crate::commander::tip(app, &NeedsCycle::tooltip(n), yaac_core::commands::Cmd::NeedsNext)).clicked() {
        actions.push(Action::NeedsNext);
    }
}

/// The thread menu (D109) in the shared menu style; returns what was picked.
pub(crate) fn menu_entries(ui: &mut egui::Ui, p: &crate::theme::Palette, entries: &[MenuEntry]) -> Option<MenuAction> {
    let mut picked = None;
    for e in entries {
        match e {
            MenuEntry::Separator => {
                ui.separator();
            }
            MenuEntry::Item(i) => {
                let kind = if !i.enabled {
                    widgets::ItemKind::Disabled
                } else if i.danger {
                    widgets::ItemKind::Danger
                } else {
                    widgets::ItemKind::Normal
                };
                let mut r = widgets::menu_item(ui, p, i.label, None, kind);
                if let Some(why) = i.reason {
                    r = r.on_disabled_hover_text(why);
                }
                if r.clicked() {
                    picked = Some(i.action);
                }
            }
        }
    }
    picked
}

/// Does what a thread-menu entry says.
pub(crate) fn run_menu_action(app: &mut YaacApp, ctx: &egui::Context, key: &yaac_core::ThreadKey, action: MenuAction, actions: &mut Vec<Action>) {
    let k = key.clone();
    match action {
        MenuAction::CopyId => {
            ctx.copy_text(yaac_core::thread_menu::copy_id(&app.client.state, key));
        }
        MenuAction::Rename => {
            let title = app.client.state.summary(key).map(|s| s.title.clone()).unwrap_or_default();
            app.ui.rename = Some((k, title));
        }
        MenuAction::Fork => actions.push(Action::OpenFork(k)),
        MenuAction::TakeOver => actions.push(Action::TakeOver(k)),
        MenuAction::Move => actions.push(Action::OpenMove(vec![k], None)),
        MenuAction::Pin => actions.push(Action::SetPinned(k, true)),
        MenuAction::Unpin => actions.push(Action::SetPinned(k, false)),
        MenuAction::Mute => actions.push(Action::OpenMute(k, false)),
        MenuAction::ChangeMute => actions.push(Action::OpenMute(k, true)),
        MenuAction::Unmute => actions.push(Action::SetMuted(k, false)),
        MenuAction::Dismiss => actions.push(Action::Dismiss(k, true)),
        MenuAction::ShowAgain => actions.push(Action::Dismiss(k, false)),
        MenuAction::Archive => actions.push(Action::OpenArchive(k)),
        MenuAction::Unarchive => actions.push(Action::Unarchive(k)),
        MenuAction::Delete => actions.push(Action::OpenDelete(k)),
        MenuAction::Forget => actions.push(Action::ForgetThread(k)),
        MenuAction::KeepOrphan => actions.push(Action::KeepOrphans(vec![k], true)),
        MenuAction::UndoKeepOrphan => actions.push(Action::KeepOrphans(vec![k], false)),
        MenuAction::CreatePr => actions.push(Action::OpenCreatePr(k)),
    }
}

/// A row's context menu, attached to `resp`: opened by a right-click, one at a time. Returns
/// whether it is open (the row then keeps its hover colour, D108).
pub(crate) fn row_menu(ui: &egui::Ui, app: &mut YaacApp, key: &yaac_core::ThreadKey, resp: &egui::Response, now: i64, actions: &mut Vec<Action>) -> bool {
    if resp.secondary_clicked() {
        app.ui.menu = Some(Menu::Context(key.clone()));
    }
    let mut open = app.ui.menu == Some(Menu::Context(key.clone()));
    if !open {
        return false;
    }
    let p = app.p;
    let entries = thread_menu(&app.client.state, key, now);
    let mut picked = None;
    crate::widgets::menu_popup(egui::Popup::from_response(resp), &p)
        .kind(egui::PopupKind::Menu)
        .align(egui::RectAlign::RIGHT_START)
        .open_bool(&mut open)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClick)
        .show(|ui| {
            ui.set_min_width(170.0);
            picked = menu_entries(ui, &p, &entries);
        });
    if let Some(a) = picked {
        run_menu_action(app, ui.ctx(), key, a, actions);
    }
    if !open && app.ui.menu == Some(Menu::Context(key.clone())) {
        app.ui.menu = None;
    }
    open
}

/// The unseen outline (D114): a rounded cornflower border around a row.
pub(crate) fn unseen_outline(ui: &egui::Ui, rect: Rect, p: &crate::theme::Palette) {
    ui.painter().rect_stroke(rect.shrink(1.0), 6.0, egui::Stroke::new(1.5, p.unseen), egui::StrokeKind::Inside);
}

/// The hub's search results: one-line rows, then "More results" while there are pages left.
fn find_results(ui: &mut egui::Ui, app: &mut YaacApp, map: &AttentionMap, actions: &mut Vec<Action>) {
    let p = app.p;
    let Some(f) = app.client.state.find.clone() else { return };
    let list_h = ui.available_height() - if app.demo.is_some() { 74.0 } else { 40.0 };
    egui::ScrollArea::vertical().id_salt("find-list").max_height(list_h).auto_shrink([false, false]).show(ui, |ui| {
        if let Some(e) = &f.error {
            ui.label(egui::RichText::new(e).font(theme::ui(size::SMALL)).color(p.failed));
        }
        ui.label(widgets::secondary(if f.loading && f.results.is_empty() { "Searching…".to_owned() } else { format!("{} found", f.total) }, &p));
        ui.add_space(4.0);
        for key in &f.results {
            let st = &app.client.state;
            let Some(s) = st.summary(key) else { continue };
            let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click());
            if st.selected_thread() == Some(key) {
                ui.painter().rect_filled(rect.shrink2(vec2(0.0, 1.0)), 5.0, p.selected);
            } else if resp.hovered() {
                ui.painter().rect_filled(rect.shrink2(vec2(0.0, 1.0)), 5.0, p.faint);
            }
            let mark = yaac_core::attention::display(st, map, key).mark;
            icons::mark(ui.painter(), pos2(rect.left() + 13.0, rect.center().y), 15.0, mark, &p);
            let machine = ui.fonts_mut(|fo| fo.layout_no_wrap(st.target_name(&key.target), theme::ui(size::SMALL), p.text2));
            let rx = rect.right() - 8.0 - machine.size().x;
            ui.painter().galley(pos2(rx, rect.center().y - machine.size().y / 2.0), machine, p.text2);
            let g = widgets::elided(ui, &s.title, &theme::ui(size::UI), p.text, rx - rect.left() - 36.0);
            ui.painter().galley(pos2(rect.left() + 28.0, rect.center().y - g.size().y / 2.0), g, p.text);
            if resp.clicked() {
                actions.push(Action::Open(key.clone()));
            }
        }
        if f.results.is_empty() && !f.loading && f.error.is_none() {
            ui.label(widgets::secondary("No thread matches.", &p));
        }
        if f.cursor.is_some() && !f.loading && widgets::link(ui, &p, "More results", theme::ui(size::SMALL)).clicked() {
            app.client.find_more();
        }
    });
}

fn footer(ui: &mut egui::Ui, app: &mut YaacApp, actions: &mut Vec<Action>) {
    let p = app.p;
    // Footer: Settings, and the quiet hub status.
    ui.add_space(4.0);
    if app.demo.is_some() {
        let d = widgets::plain(ui, &p, "Demo: play the story", None);
        if d.clicked() {
            app.ui.toggle_menu(Menu::Demo);
        }
        demo_menu(ui, app, &d, actions);
    }
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::hover());
    let settings = Rect::from_min_size(rect.min, vec2(96.0, 30.0));
    let resp = ui.interact(settings, egui::Id::unique("settings-button"), Sense::click()).on_hover_text(crate::commander::tip(app, "Settings", yaac_core::commands::Cmd::Settings));
    if resp.hovered() {
        ui.painter().rect_filled(settings, 5.0, p.faint);
    }
    icons::gear(ui.painter(), pos2(settings.left() + 12.0, settings.center().y), 15.0, p.text2);
    let g = ui.fonts_mut(|f| f.layout_no_wrap("Settings".to_owned(), theme::ui(size::UI), p.text));
    ui.painter().galley(pos2(settings.left() + 26.0, settings.center().y - g.size().y / 2.0), g, p.text);
    if resp.clicked() {
        actions.push(Action::Settings(true));
    }
    // The hub as a connection icon, and the targets as counts (D106), right-aligned in what
    // is left beside Settings.
    let f = hub_footer(&app.client.state);
    let mut x = rect.right();
    let cy = rect.center().y;
    let font = theme::ui(size::SMALL);
    let mut tip = Vec::new();
    for (n, up) in [(f.down, false), (f.up, true)] {
        if !up && n == 0 {
            continue;
        }
        let g = ui.fonts_mut(|fo| fo.layout_no_wrap(n.to_string(), font.clone(), p.text2));
        x -= g.size().x;
        ui.painter().galley(pos2(x, cy - g.size().y / 2.0), g, p.text2);
        x -= 9.0;
        icons::arrow_vertical(ui.painter(), pos2(x, cy), 13.0, p.text2, up);
        x -= 14.0;
        tip.push(format!("{n} {}", if up { "connected" } else { "not connected" }));
    }
    x -= 2.0;
    icons::connection(ui.painter(), pos2(x - 8.0, cy), 15.0, p.text2, !f.reachable);
    tip.reverse();
    let hub = if f.reachable { "Hub running" } else { "The hub cannot be reached" };
    let area = Rect::from_min_max(pos2((x - 18.0).max(settings.right()), rect.top()), rect.max);
    ui.interact(area, egui::Id::unique("hub-status"), Sense::hover()).on_hover_text(format!("{hub} · targets: {}", tip.join(", ")));
    // Components older than this build (D135), found as YAAC started: "2 to update", which
    // opens the list in Settings → About. Nothing is drawn while everything is current.
    let n = yaac_core::components::outdated(&app.client.state, crate::BUILD);
    if n > 0 {
        let g = ui.fonts_mut(|fo| fo.layout_no_wrap(format!("{n} to update"), font.clone(), p.failed));
        let right = x - 22.0;
        let r = Rect::from_min_max(pos2(right - g.size().x, cy - g.size().y / 2.0), pos2(right, cy + g.size().y / 2.0));
        if r.left() > settings.right() + 4.0 {
            ui.painter().galley(r.min, g, p.failed);
            let resp = ui.interact(r, egui::Id::unique("components-outdated"), Sense::click()).on_hover_text("Some of YAAC's components are older than this build. Show them");
            if resp.clicked() {
                actions.push(Action::Settings(true));
                actions.push(Action::SettingsPage(yaac_core::settings::Page::About));
            }
        }
    }
}

pub(crate) fn search_field_id() -> egui::Id {
    egui::Id::unique("sidebar-search-field")
}

fn search_field(ui: &mut egui::Ui, app: &mut YaacApp, enabled: bool) {
    let p = app.p;
    let frame = widgets::faint_frame(&p).inner_margin(Margin { left: 30, right: 58, top: 5, bottom: 5 });
    let inner = frame.show(ui, |ui| {
        let te = egui::TextEdit::singleline(&mut app.ui.search)
            .id(search_field_id())
            .interactive(enabled)
            .frame(egui::Frame::NONE)
            .hint_text("Search…")
            .align(egui::Align2::LEFT_CENTER)
            .min_size(vec2(0.0, 22.0))
            .desired_width(ui.available_width());
        let r = ui.add(te);
        if app.ui.focus_search {
            r.request_focus();
            app.ui.focus_search = false;
        }
        r
    });
    let rect = inner.response.rect;
    icons::search(ui.painter(), pos2(rect.left() + 15.0, rect.center().y), 14.0, p.text2);
    if inner.inner.has_focus() {
        widgets::focus_ring(ui, rect, &p);
    }
    if !enabled {
        return;
    }
    // The grouping button at the right end of the field.
    let b = Rect::from_center_size(pos2(rect.right() - 16.0, rect.center().y), vec2(24.0, 22.0));
    let resp = ui.interact(b, egui::Id::unique("grouping-button"), Sense::click()).on_hover_text("Grouping");
    if resp.hovered() {
        ui.painter().rect_filled(b, 4.0, p.selected);
    }
    for (i, w) in [12.0, 8.0, 4.0].iter().enumerate() {
        let yy = b.center().y - 4.0 + i as f32 * 4.0;
        ui.painter().line_segment([pos2(b.center().x - w / 2.0, yy), pos2(b.center().x + w / 2.0, yy)], egui::Stroke::new(1.5, p.text2));
    }
    if resp.clicked() {
        app.ui.toggle_menu(Menu::Grouping);
    }
    let mut open = app.ui.menu == Some(Menu::Grouping);
    crate::widgets::menu_popup(egui::Popup::from_response(&resp), &p)
        .kind(egui::PopupKind::Menu)
        .open_bool(&mut open)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.set_min_width(180.0);
            ui.label(widgets::secondary("Group by", &p));
            let g = &mut app.ui.grouping;
            ui.checkbox(&mut g.machine, "Machine");
            ui.checkbox(&mut g.project, "Project");
            ui.checkbox(&mut g.worktree, "Worktree");
            ui.add_space(8.0);
            ui.checkbox(&mut g.show_dismissed, "Show dismissed");
        });
    if !open && app.ui.menu == Some(Menu::Grouping) {
        app.ui.menu = None;
    }
    // The ordering button beside it (D116).
    let b = Rect::from_center_size(pos2(rect.right() - 42.0, rect.center().y), vec2(24.0, 22.0));
    let resp = ui.interact(b, egui::Id::unique("ordering-button"), Sense::click()).on_hover_text("Order");
    if resp.hovered() || app.ui.menu == Some(Menu::Ordering) {
        ui.painter().rect_filled(b, 4.0, p.selected);
    }
    icons::order(ui.painter(), b.center(), 14.0, p.text2);
    if resp.clicked() {
        app.ui.toggle_menu(Menu::Ordering);
    }
    let mut open = app.ui.menu == Some(Menu::Ordering);
    crate::widgets::menu_popup(egui::Popup::from_response(&resp), &p)
        .kind(egui::PopupKind::Menu)
        .open_bool(&mut open)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.set_min_width(290.0);
            ui.label(widgets::secondary("Order", &p));
            let o = &mut app.ui.ordering;
            for choice in Order::ALL {
                if ui.radio(o.order == choice, choice.label()).clicked() {
                    o.order = choice;
                }
            }
            ui.add_space(8.0);
            ui.checkbox(&mut o.unseen_first, "Keep unseen finished threads at the top");
            ui.checkbox(&mut o.needs_first, "Keep threads that need you at the top");
            ui.add_space(8.0);
            ui.checkbox(&mut o.running_only, "Show only running");
        });
    if !open && app.ui.menu == Some(Menu::Ordering) {
        app.ui.menu = None;
    }
}

fn header(ui: &mut egui::Ui, app: &mut YaacApp, s: &Section, rect: Rect, actions: &mut Vec<Action>) {
    let p = app.p;
    let Some(h) = &s.header else { return };
    let font = theme::ui(size::SMALL);
    let y = rect.bottom() - 7.0;
    let mut x = rect.left() + 4.0;
    let can_toggle = can_toggle_section(app, s);
    if can_toggle {
        icons::chevron(ui.painter(), pos2(x + 5.0, y - 6.0), 12.0, !s.collapsed, p.text2);
        x += 16.0;
    }
    if h.temporary {
        icons::dashed_circle(ui.painter(), pos2(x + 6.0, y - 6.0), 5.0, egui::Stroke::new(1.2, p.text2));
        x += 16.0;
    }
    // A group's header (and Pinned's) has a menu (D138): right-click it, or the dots shown
    // while the pointer is on it. A temporary project's also offers Create project… (D-29).
    let menu = Menu::Header(s.id.clone());
    let discovery = app.client.state.header_discovery(h);
    let orphan_actions = s.kind == SectionKind::UnplacedWorkers && app.client.state.hub.thread_family_delete;
    let has_menu = h.temporary || discovery.is_some() || ((orphan_actions || matches!(s.kind, SectionKind::Group | SectionKind::Pinned)) && !s.rows.is_empty());
    let resp = ui.interact(rect, egui::Id::unique(("header", s.id.as_str(), rect.top().to_bits())), if has_menu || can_toggle { Sense::click() } else { Sense::hover() });
    if can_toggle {
        let name = format!("{} {}", if s.collapsed { "Expand" } else { "Collapse" }, h.left);
        resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, !s.collapsed, &name));
        if resp.clicked() {
            toggle_section(app, s);
            ui.ctx().request_repaint();
        }
    }
    let mut dots = None;
    if has_menu {
        let open = app.ui.menu == Some(menu.clone());
        if resp.secondary_clicked() || (orphan_actions && resp.has_focus()
            && ui.input_mut(|input| input.consume_key(egui::Modifiers::SHIFT, egui::Key::F10)))
        {
            app.ui.menu = Some(menu.clone());
        }
        let mut anchor = resp;
        if ui.rect_contains_pointer(rect) || open {
            let d = Rect::from_center_size(pos2(rect.right() - 13.0, y - 6.0), vec2(22.0, 18.0));
            let dr = ui.interact(d, egui::Id::unique(("header-dots", s.id.as_str(), rect.top().to_bits())), Sense::click()).on_hover_text("More actions");
            if dr.hovered() || open {
                ui.painter().rect_filled(d, 4.0, p.selected);
            }
            icons::dots(ui.painter(), d.center(), 14.0, p.text2);
            if dr.clicked() {
                app.ui.toggle_menu(menu);
            }
            dots = Some(d);
            anchor = dr;
        }
        header_menu(app, s, h, &anchor, actions);
    }
    let mut rx = dots.map_or(rect.right() - 4.0, |d| d.left() - 4.0);
    if h.retry {
        let g = ui.fonts_mut(|f| f.layout_no_wrap("Retry".to_owned(), font.clone(), p.text));
        let r = Rect::from_min_size(pos2(rx - g.size().x, y - g.size().y), g.size());
        ui.painter().galley(r.min, g, p.text);
        let retry = ui.interact(r, egui::Id::unique(("retry", s.id.as_str(), rect.top().to_bits())), Sense::click());
        if retry.hovered() || retry.has_focus() {
            ui.painter().hline(r.x_range(), r.bottom(), egui::Stroke::new(1.0, p.text));
        }
        if retry.clicked()
            && let Some(m) = &h.machine
            && let Some(t) = app.client.state.targets.iter().find(|t| t.entry.name.as_str() == m)
        {
            actions.push(Action::Retry(t.entry.id.clone()));
        }
        rx = r.left() - 8.0;
    }
    if let Some((mark, word)) = &h.connection {
        // Keep room for the group's own name: drop the detail when it would crowd it out.
        let full = ui.fonts_mut(|f| f.layout_no_wrap(word.clone(), font.clone(), p.text2)).size().x;
        let machine_w = h.machine.as_ref().map_or(0.0, |m| ui.fonts_mut(|f| f.layout_no_wrap(m.clone(), font.clone(), p.text2)).size().x);
        let word = if rx - full - machine_w - 30.0 - x < 90.0 { word.split(" · ").next().unwrap_or(word).to_owned() } else { word.clone() };
        let g = ui.fonts_mut(|f| f.layout_no_wrap(word, font.clone(), p.text2));
        let w = g.size().x;
        ui.painter().galley(pos2(rx - w, y - g.size().y), g, p.text2);
        rx -= w + 6.0;
        icons::mark(ui.painter(), pos2(rx - 6.0, y - 6.0), 11.0, *mark, &p);
        rx -= 16.0;
    }
    if let Some(m) = &h.machine {
        let g = ui.fonts_mut(|f| f.layout_no_wrap(m.clone(), font.clone(), p.text2));
        let gs = g.size();
        ui.painter().galley(pos2(rx - gs.x, y - gs.y), g, p.text2);
        rx -= gs.x + 6.0;
    }
    if h.older_daemon {
        icons::warning(ui.painter(), pos2(rx - 6.0, y - 6.0), 11.0, p.needs, p.panel);
        rx -= 16.0;
    }
    let color = p.text2;
    let mut job = egui::text::LayoutJob::simple_singleline(h.left.clone(), font, color);
    if let Some(sec) = job.sections.first_mut() {
        sec.format.italics = h.temporary;
    }
    job.wrap = egui::text::TextWrapping { max_width: (rx - x - 8.0).max(10.0), max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
    let g = ui.fonts_mut(|f| f.layout_job(job));
    ui.painter().galley(pos2(x, y - g.size().y), g, color);
}

/// A section header's menu (D138): Archive all (N)…, Mute all… over the rows listed in the
/// section now (filters and "Show only running" apply), with the same confirmation and
/// skipping as a selection; a temporary project's starts with Create project… and Dismiss all.
fn header_menu(app: &mut YaacApp, s: &Section, h: &yaac_core::sidebar::Header, resp: &egui::Response, actions: &mut Vec<Action>) {
    let menu = Menu::Header(s.id.clone());
    let mut open = app.ui.menu == Some(menu.clone());
    if !open || app.ui.header_menu_drawn {
        return;
    }
    app.ui.header_menu_drawn = true;
    let p = app.p;
    let keys: Vec<yaac_core::ThreadKey> = s.rows.iter().map(|r| r.key.clone()).collect();
    let new_thread = new_thread_in_section(app, s);
    let discovery = app.client.state.header_discovery(h);
    let mut create = None;
    crate::widgets::menu_popup(egui::Popup::from_response(resp), &p)
        .kind(egui::PopupKind::Menu)
        .align(egui::RectAlign::BOTTOM_END)
        .open_bool(&mut open)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClick)
        .show(|ui| {
            ui.set_min_width(180.0);
            let new_thread_shown = new_thread.is_some();
            if let Some(new_thread) = new_thread
                && widgets::menu_item(ui, &p, "New Thread", None, widgets::ItemKind::Normal).clicked()
            {
                actions.push(new_thread);
            }
            if h.temporary {
                if widgets::menu_item(ui, &p, "Create project…", None, widgets::ItemKind::Normal).clicked() {
                    create = h.folder.clone();
                }
                // Hide every thread of this folder in the window ("Show dismissed" lists them
                // again).
                if widgets::menu_item(ui, &p, "Dismiss all", None, widgets::ItemKind::Normal).clicked() {
                    for k in &keys {
                        actions.push(Action::Dismiss(k.clone(), true));
                    }
                }
                if !keys.is_empty() {
                    ui.separator();
                }
            }
            if !keys.is_empty() && s.kind == SectionKind::UnplacedWorkers && app.client.state.hub.thread_family_delete {
                if widgets::menu_item(ui, &p, &format!("Delete all ({})…", keys.len()), None, widgets::ItemKind::Danger).clicked() {
                    actions.push(Action::OpenBulkDelete(keys.clone()));
                }
                if widgets::menu_item(ui, &p, "Keep all as threads", None, widgets::ItemKind::Normal).clicked() {
                    actions.push(Action::KeepOrphans(keys.clone(), true));
                }
            } else if !keys.is_empty() {
                if widgets::menu_item(ui, &p, &format!("Archive all ({})…", keys.len()), None, widgets::ItemKind::Normal).clicked() {
                    actions.push(Action::OpenBulkArchive(keys.clone()));
                }
                if widgets::menu_item(ui, &p, "Mute all…", None, widgets::ItemKind::Normal).clicked() {
                    actions.push(Action::OpenBulkMute(keys.clone()));
                }
            }
            // A user project's thread discovery (P428), last.
            if let Some((label, on, id)) = &discovery {
                if !keys.is_empty() || new_thread_shown {
                    ui.separator();
                }
                if widgets::menu_item(ui, &p, label, None, widgets::ItemKind::Normal).clicked() {
                    actions.push(Action::ProjectDiscovery(id.clone(), *on));
                }
            }
        });
    if let Some((target, folder)) = create {
        app.ui.create_project = Some(create_project_for(app, &target, &folder));
    }
    if !open && app.ui.menu == Some(menu) {
        app.ui.menu = None;
    }
}

/// The Create project dialog, prefilled from a temporary project's folder.
pub(crate) fn create_project_for(app: &YaacApp, target: &yaac_protocol::TargetId, folder: &str) -> crate::app::CreateProject {
    // Suggest the repository root when a thread in this folder knows its repository.
    let repo_root = app
        .client
        .state
        .threads
        .iter()
        .filter(|(k, r)| &k.target == target && r.summary.cwd.as_str() == folder)
        .find_map(|(_, r)| r.summary.project.as_ref())
        .map(|p| p.path.as_str().trim_end_matches("/.git").to_owned())
        .filter(|root| root != folder);
    crate::app::CreateProject {
        target: target.clone(),
        folder: folder.to_owned(),
        name: yaac_core::projects::suggested_name(folder),
        repo_root,
        for_draft: None,
        browse: None,
        field_revision: 0,
    }
}

#[allow(clippy::too_many_arguments, reason = "a row is drawn from all of these")]
pub(crate) fn row(ui: &mut egui::Ui, app: &mut YaacApp, s: &Section, r: usize, rect: Rect, selected: Option<&yaac_core::ThreadKey>, now: i64, actions: &mut Vec<Action>) {
    let p = app.p;
    let row = &s.rows[r];
    let id = egui::Id::unique(("row", s.id.as_str(), row.key.to_string()));
    // A row can be dragged to another group (D144) while the grouping has a project or
    // worktree level; an archived one cannot move.
    let draggable = yaac_core::moving::can_drag(app.ui.grouping) && !row.archived;
    let resp = ui.interact(rect, id, if draggable { Sense::click_and_drag() } else { Sense::click() });
    if draggable && resp.drag_started() {
        let keys = if app.ui.list_sel.len() >= 2 && app.ui.list_sel.contains(&row.key) { app.ui.list_sel.in_order(&app.ui.list_order) } else { vec![row.key.clone()] };
        app.ui.drag = Some(crate::app::DragRows { keys, force_over: None });
        app.ui.menu = None;
    }
    let is_sel = selected == Some(&row.key) && app.client.state.selection == Selection::Thread(row.key.clone());
    let multi = app.ui.list_sel.contains(&row.key);
    app.ui.list_rows.push((row.key.clone(), rect));
    let fill_rect = rect.shrink2(vec2(0.0, 1.0));
    // While its menu is open the row keeps its hover colour (D108).
    let menu_open = app.ui.menu == Some(Menu::Context(row.key.clone())) || app.ui.menu == Some(Menu::Selection(row.key.clone()));
    if multi {
        // In the multi-selection (D138): its own tint and a bar at the left edge, so it reads
        // apart from the open thread and from hover.
        ui.painter().rect_filled(fill_rect, 5.0, p.multi);
        let bar = Rect::from_min_size(pos2(fill_rect.left() + 1.0, fill_rect.top() + 5.0), vec2(3.0, fill_rect.height() - 10.0));
        ui.painter().rect_filled(bar, 1.5, p.text);
    } else if is_sel {
        ui.painter().rect_filled(fill_rect, 5.0, p.selected);
    } else if resp.hovered() || menu_open {
        ui.painter().rect_filled(fill_rect, 5.0, p.faint);
    }
    if row.display.unseen && !is_sel && !multi {
        unseen_outline(ui, fill_rect, &p);
    }
    let cy = rect.top() + 14.0;
    icons::thread_mark(ui.painter(), pos2(rect.left() + 13.0, cy), 15.0, &row.display, &p);
    mark_tip(ui, &app.client.state, &row.key, &row.display, Rect::from_center_size(pos2(rect.left() + 13.0, cy), egui::Vec2::splat(18.0)));
    let mut title_x = rect.left() + 28.0;
    if row.display.read_only {
        icons::lock(ui.painter(), pos2(title_x + 5.0, cy), 12.0, p.text2);
        title_x += 14.0;
    }
    // Right side.
    let font = theme::ui(size::SMALL);
    let right_text = match &row.right {
        RowRight::Age(a) => a.clone(),
        RowRight::Machine { name, muted } => if *muted { format!("{name} · muted") } else { name.clone() },
        RowRight::Until(u) => u.clone(),
        RowRight::WorkerFlags(flags) => (*flags).to_owned(),
    };
    let g = ui.fonts_mut(|f| f.layout_no_wrap(right_text, font.clone(), p.text2));
    let rx = rect.right() - 8.0 - g.size().x;
    ui.painter().galley(pos2(rx, cy - g.size().y / 2.0), g, p.text2);
    // The PR badge (D119, on line 1 before the time): the title gives way, never the badge.
    app.ui.pr_visible.push(row.key.clone());
    let mut title_end = rx;
    if let Some(b) = yaac_core::pr::badge_of(&app.client.state, &row.key) {
        title_end = crate::pr_ui::badge(ui, app, &row.key, &b, rx - 6.0, cy, "side", actions) - 2.0;
    }
    if let Some(l2) = &row.line2 {
        // Line 2: the harness logo, the branch, then file counts in git colours, then commits
        // ahead and behind; the workers sit at the right edge, under the time. Every count
        // only when non-zero. Narrow, the branch is ellipsised and every mark stays (D115).
        let y2 = rect.top() + 32.0;
        let mut right = rect.right() - 8.0;
        if l2.workers > 0 {
            let g = ui.fonts_mut(|f| f.layout_no_wrap(l2.workers.to_string(), font.clone(), p.text2));
            right -= g.size().x;
            ui.painter().galley(pos2(right, y2 - g.size().y / 2.0), g, p.text2);
            right -= 16.0;
            icons::people(ui.painter(), pos2(right + 7.0, y2), 13.0, p.text2);
            right -= 6.0;
        }
        let small = theme::ui(size::SMALL - 0.5);
        git_marks(ui, &p, l2, title_x, y2, right, &small);
    }
    let color = if s.kind == SectionKind::Muted { p.text2 } else { p.text };
    let forked = app.client.state.summary(&row.key).is_some_and(|s| s.forked_from.is_some());
    let tw_room = title_width(title_end - title_x, &[if forked { 18.0 } else { 0.0 }], 8.0);
    let tg = widgets::elided(ui, &row.title, &theme::ui(size::UI), color, tw_room.max(1.0));
    let tw = tg.size().x;
    ui.painter().galley(pos2(title_x, cy - tg.size().y / 2.0), tg, color);
    if forked {
        icons::fork(ui.painter(), pos2(title_x + tw + 10.0, cy), 12.0, p.text2);
    }
    if resp.clicked() {
        // Ctrl+click toggles the row in the selection, Shift+click selects the range from the
        // anchor; a plain click opens the thread and clears the selection (D138).
        let m = ui.input(|i| i.modifiers);
        let click = if m.command || m.ctrl {
            yaac_core::bulk::Click::Toggle
        } else if m.shift {
            yaac_core::bulk::Click::Range
        } else {
            yaac_core::bulk::Click::Plain
        };
        let order = std::mem::take(&mut app.ui.list_order);
        let open = app.ui.list_sel.click(&order, &row.key, click, selected);
        app.ui.list_order = order;
        app.ui.list_focus = true;
        if open {
            let needs = row.display.attention.is_some();
            actions.push(if needs { Action::OpenRequest(row.key.clone()) } else { Action::Open(row.key.clone()) });
        }
    }
    let key = row.key.clone();
    // Right-clicking a row of a selection of two or more opens the selection's menu.
    if app.ui.list_sel.len() >= 2 && app.ui.list_sel.contains(&key) {
        selection_menu(app, &key, &resp, now, actions);
    } else {
        row_menu(ui, app, &key, &resp, now, actions);
    }
}

/// The background mark's detail on hover (P439): how many processes, and the command when
/// there is one. Hover only, so the row under it still takes the click.
pub(crate) fn mark_tip(ui: &egui::Ui, state: &yaac_core::state::AppState, key: &yaac_core::ThreadKey, display: &yaac_core::attention::ThreadDisplay, at: Rect) {
    if display.mark != yaac_core::attention::Mark::Background {
        return;
    }
    if let Some(tip) = yaac_core::attention::background_tip(state, key) {
        ui.interact(at, egui::Id::unique(("mark-tip", key.to_string())), Sense::hover()).on_hover_text(tip);
    }
}

/// The selection's menu (D138), opened by right-clicking one of its rows: Archive selected
/// (N)…, Mute selected (N)…, Unmute selected when any is muted, Clear selection.
fn selection_menu(app: &mut YaacApp, key: &yaac_core::ThreadKey, resp: &egui::Response, now: i64, actions: &mut Vec<Action>) {
    if resp.secondary_clicked() {
        app.ui.menu = Some(Menu::Selection(key.clone()));
    }
    let mut open = app.ui.menu == Some(Menu::Selection(key.clone()));
    if !open {
        return;
    }
    let p = app.p;
    let keys = app.ui.list_sel.in_order(&app.ui.list_order);
    let n = keys.len();
    let any_muted = keys.iter().any(|k| app.client.state.is_muted(k, now));
    crate::widgets::menu_popup(egui::Popup::from_response(resp), &p)
        .kind(egui::PopupKind::Menu)
        .align(egui::RectAlign::RIGHT_START)
        .open_bool(&mut open)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClick)
        .show(|ui| {
            ui.set_min_width(190.0);
            if app.client.state.hub.thread_family_delete && keys.iter().all(|key|
                yaac_core::worker_family::is_orphan(&app.client.state, key) && !yaac_core::worker_family::kept(&app.client.state, key))
            {
                if widgets::menu_item(ui, &p, &format!("Delete selected ({n})…"), None, widgets::ItemKind::Danger).clicked() {
                    actions.push(Action::OpenBulkDelete(keys.clone()));
                }
                if widgets::menu_item(ui, &p, "Keep as threads", None, widgets::ItemKind::Normal).clicked() {
                    actions.push(Action::KeepOrphans(keys.clone(), true));
                }
            }
            if widgets::menu_item(ui, &p, &format!("Archive selected ({n})…"), None, widgets::ItemKind::Normal).clicked() {
                actions.push(Action::OpenBulkArchive(keys.clone()));
            }
            if widgets::menu_item(ui, &p, &format!("Mute selected ({n})…"), None, widgets::ItemKind::Normal).clicked() {
                actions.push(Action::OpenBulkMute(keys.clone()));
            }
            if any_muted && widgets::menu_item(ui, &p, "Unmute selected", None, widgets::ItemKind::Normal).clicked() {
                actions.push(Action::UnmuteMany(keys.clone()));
            }
            if widgets::menu_item(ui, &p, &format!("Move selected ({n})…"), None, widgets::ItemKind::Normal).clicked() {
                actions.push(Action::OpenMove(keys.clone(), None));
            }
            ui.separator();
            if widgets::menu_item(ui, &p, "Clear selection", Some("Esc"), widgets::ItemKind::Normal).clicked() {
                actions.push(Action::ClearSelection);
            }
        });
    if !open && app.ui.menu == Some(Menu::Selection(key.clone())) {
        app.ui.menu = None;
    }
}

/// A row's git line from `x` to `right` (D115): the harness logo, the branch (ellipsised to
/// the room left), then every non-zero count — which always keeps its place.
pub(crate) fn git_marks(ui: &egui::Ui, p: &crate::theme::Palette, l2: &yaac_core::sidebar::Line2, x0: f32, y2: f32, right: f32, small: &egui::FontId) {
    let count = |n: u32| ui.fonts_mut(|f| f.layout_no_wrap(n.to_string(), small.clone(), p.text2)).size().x;
    let parts: [(u32, egui::Color32, u8, f32); 5] = [
        (l2.added, p.git_added, b'+', 12.0),
        (l2.modified, p.git_modified, b'.', 12.0),
        (l2.deleted, p.git_deleted, b'-', 12.0),
        (l2.ahead, p.text2, b'u', 12.0),
        (l2.behind, p.text2, b'd', 12.0),
    ];
    let widths: Vec<f32> = parts.iter().filter(|q| q.0 > 0).map(|q| q.3 + count(q.0) + 7.0).collect();
    let tail: f32 = widths.iter().sum();
    let mut x = x0;
    crate::agents_ui::harness_mark(ui.painter(), pos2(x + 6.0, y2), 13.0, l2.kind.as_deref(), None, false, p);
    x += 17.0;
    if !l2.branch.is_empty() {
        let room = title_width(right - x, &[13.0, tail], 8.0);
        if room > 12.0 {
            icons::branch(ui.painter(), pos2(x + 5.0, y2), 12.0, p.text2);
            x += 13.0;
            let g = widgets::elided(ui, &l2.branch, small, p.text2, room);
            let gw = g.size().x;
            ui.painter().galley(pos2(x, y2 - g.size().y / 2.0), g, p.text2);
            x += gw + 8.0;
        }
    }
    // The counts never give way: when the row is too narrow even for them, they keep the
    // right end and the branch is what disappears.
    x = x.min(right - tail).max(x0 + 17.0);
    for (n, col, kind, w) in parts {
        if n == 0 {
            continue;
        }
        match kind {
            b'u' => icons::arrow_vertical(ui.painter(), pos2(x + 5.0, y2), 11.0, col, true),
            b'd' => icons::arrow_vertical(ui.painter(), pos2(x + 5.0, y2), 11.0, col, false),
            k => icons::git_square(ui.painter(), pos2(x + 5.0, y2), 12.0, col, k as char),
        }
        x += w;
        let g = ui.fonts_mut(|f| f.layout_no_wrap(n.to_string(), small.clone(), col));
        let gw = g.size().x;
        ui.painter().galley(pos2(x, y2 - g.size().y / 2.0), g, col);
        x += gw + 7.0;
    }
}

fn demo_menu(ui: &mut egui::Ui, app: &mut YaacApp, resp: &egui::Response, actions: &mut Vec<Action>) {
    let mut open = app.ui.menu == Some(Menu::Demo);
    crate::widgets::menu_popup(egui::Popup::from_response(resp), &app.p)
        .kind(egui::PopupKind::Menu)
        .align(egui::RectAlign::TOP_START)
        .open_bool(&mut open)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClick)
        .show(|ui| {
            ui.set_min_width(320.0);
            ui.label(widgets::secondary("Demo: play the next moment of the story", &app.p));
            for s in yaac_core::demo::Scene::ALL {
                if ui.button(s.label()).clicked() {
                    actions.push(Action::Scene(s));
                }
            }
            if ui.button("Stream a reply in this thread").clicked() {
                actions.push(Action::StreamReply);
            }
            if ui.button("Start the story again").clicked() {
                actions.push(Action::DemoReset);
            }
        });
    if !open && app.ui.menu == Some(Menu::Demo) {
        app.ui.menu = None;
    }
    let _ = ui;
}
