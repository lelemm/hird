//! egui presentation of the shared thread worktree pane.
use crate::{
    app::YaacApp,
    file_pane::{Document, TabKind},
    icons,
    theme::{self, Palette, size},
    ux, ux_side, widgets,
};
use egui::{self, Color32, RichText, Ui};
use std::{collections::BTreeMap, ops::Range};
use yaac_code::{DiffRow, DiffView, Highlighted, ScopeClass};
use yaac_core::{ThreadKey, attachments::DraftRef};
use yaac_core::design::{icon, radius, row, scroll, space, text};
use yaac_core::pane_view::{self, DiffKind as Kind, DiffRowView, DocumentAction, Tool, TreeRow};
use crate::preview_ui::pane_tool;

pub(crate) fn draw(ui: &mut Ui, app: &mut YaacApp, key: &ThreadKey, id: u64) {
    let p = app.p;
    let area = app.browsers.areas.get_mut(key).unwrap();
    let tab = area.tabs.iter().find(|t| t.id == id).unwrap();
    let kind = tab.kind.clone();
    let doc = tab.document.clone();
    let error = tab.error.clone();
    let loading = tab.loading;
    let initial_side = app.browsers.side_by_side;
    let state_id = ui
        .scope_id()
        .with((id, tab.generation, app.browsers.side_by_side));
    let mut state = ui
        .data_mut(|d| d.get_temp::<Viewer>(state_id))
        .unwrap_or_default();
    let mut jump = None;
    let tree_root = ui.scope_id().with("files-tree");
    // Shortcuts while nothing else holds the keyboard, or the viewer does.
    let free = !crate::ux_dialog::any_open(ui.ctx()) && ui.memory(|m| m.focused().is_none_or(|f| {
        Some(f) == app.preview_ui.file_focus || kind == TabKind::Files && Some(f) == state.tree_focus
    }));
    let (mut reload, mut next, mut prev) = (false, false, false);
    if free {
        ui.input_mut(|i| {
            reload = i.consume_key(egui::Modifiers::NONE, egui::Key::F5);
            prev = i.consume_key(egui::Modifiers::SHIFT, egui::Key::F7);
            next = i.consume_key(egui::Modifiers::NONE, egui::Key::F7);
        });
    }
    let (_, rest) = crate::preview_ui::toolbar(ui, &p, |ui| {
        let reload_button = |ui: &mut Ui, enabled: bool| {
            pane_tool(ui, &p, Tool::ReloadDocument, enabled).clicked()
        };
        match &kind {
            TabKind::Files => {
                let on = area.tree.show_ignored;
                if pane_tool(ui, &p, if on { Tool::HideIgnored } else { Tool::ShowIgnored }, true).clicked() {
                    area.tree.show_ignored = !on;
                }
                if pane_tool(ui, &p, Tool::RefreshTree, true).clicked() || reload {
                    area.tree.refresh();
                    ui.ctx().request_repaint();
                }
                if pane_tool(ui, &p, Tool::CollapseTree, !area.tree.expanded.is_empty()).clicked() {
                    area.tree.collapse_all();
                }
                reload = false;
            }
            TabKind::File(path) => {
                let w = (ui.available_width() - row::ICON_HIT - space::S).max(0.);
                path_label(ui, &p, path, w);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    reload |= reload_button(ui, !loading);
                });
            }
            TabKind::Diff(path) => {
                let counts = if let Some(Document::Diff(diff)) = doc.as_deref() {
                    let view = if app.browsers.side_by_side { &diff.side_by_side } else { &diff.unified };
                    Some(view.change_indices.clone())
                } else {
                    None
                };
                let n = counts.as_ref().map_or(0, Vec::len);
                // The counter starts at the first change.
                if state.change.is_none() && n > 0 {
                    state.change = Some(0);
                }
                let counter = counts.as_ref().map(|_| pane_view::diff_change_count(state.change, n));
                let font = ux::font(text::CAPTION);
                let switch_w = segmented_width(ui);
                let counter_w = counter.as_ref().map_or(0., |label| ux_side::width(ui, label, font.clone()));
                let controls = switch_w + row::ICON_HIT * 3. + space::XS * 3.;
                let spare = ui.available_width() - controls;
                let show_counter = counter.is_some() && spare >= counter_w + space::XS;
                let path_w = spare - if show_counter { counter_w + space::XS } else { 0. } - space::XS;
                if path_w > space::L {
                    path_label(ui, &p, path, path_w);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    reload |= reload_button(ui, !loading);
                    next |= pane_tool(ui, &p, Tool::NextChange, n > 0).clicked();
                    if show_counter && let Some(counter) = counter {
                        ui.add_sized([counter_w, row::ONE], egui::Label::new(RichText::new(counter).font(font).color(p.text2)).selectable(false));
                    }
                    prev |= pane_tool(ui, &p, Tool::PreviousChange, n > 0).clicked();
                    if let Some(side) = segmented(ui, &p, app.browsers.side_by_side) {
                        app.browsers.side_by_side = side;
                    }
                });
                if let Some(indices) = counts.filter(|v| !v.is_empty()) {
                    let n = indices.len();
                    for forward in [prev.then_some(false), next.then_some(true)].into_iter().flatten() {
                        let i = match (state.change, forward) {
                            (None, true) => 0,
                            (None, false) => n - 1,
                            (Some(i), true) => (i + 1) % n,
                            (Some(i), false) => (i + n - 1) % n,
                        };
                        state.change = Some(i);
                        jump = Some(state.display_index(indices[i]));
                        ui.ctx().request_repaint();
                    }
                }
            }
            TabKind::Browser | TabKind::Terminal(_) => {}
        }
    });
    if app.browsers.side_by_side != initial_side {
        ui.ctx().request_repaint();
        return;
    }
    if reload {
        app.browsers.reload_file(&mut app.client, key, id);
        ui.ctx().request_repaint();
        return;
    }
    ui.scope_builder(egui::UiBuilder::new().max_rect(rest.shrink2(egui::vec2(0., 2.))), |ui| {
        body(ui, app, key, &kind, doc, error.as_deref(), tree_root, &mut state, jump);
    });
    ui.data_mut(|d| d.insert_temp(state_id, state));
}

/// A worktree path in the secondary colour, cut at its start to fit.
fn path_label(ui: &mut Ui, p: &Palette, path: &str, width: f32) {
    let g = widgets::elided_start(ui, path, &theme::ui(size::SMALL), p.text2, width);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(g.size().x, row::ONE), egui::Sense::hover());
    ui.painter().galley(egui::pos2(rect.left(), rect.center().y - g.size().y / 2.), g, p.text2);
    resp.on_hover_text(path);
}

fn segment_width(ui: &Ui, label: &str) -> f32 {
    ux_side::width(ui, label, ux::font(text::CAPTION)) + space::S * 2.
}

fn segmented_width(ui: &Ui) -> f32 {
    segment_width(ui, pane_view::DIFF_UNIFIED) + space::XS + segment_width(ui, pane_view::DIFF_SIDE_BY_SIDE)
}

fn segmented(ui: &mut Ui, p: &Palette, side: bool) -> Option<bool> {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(segmented_width(ui), row::ONE), egui::Sense::hover());
    let mut x = rect.left();
    let mut change = None;
    for (label, anchor, right) in [
        (pane_view::DIFF_UNIFIED, "pane.diff.layout.unified", false),
        (pane_view::DIFF_SIDE_BY_SIDE, "pane.diff.layout.side-by-side", true),
    ] {
        let hit = egui::Rect::from_min_size(egui::pos2(x, rect.top()), egui::vec2(segment_width(ui, label), row::ONE));
        x = hit.right() + space::XS;
        let resp = ui.interact(hit, ui.scope_id().with(anchor), egui::Sense::click());
        let mut st = ux::interaction(&resp);
        st.focused &= ux_side::last_input_was_key(ui.ctx());
        st.selected = side == right;
        let st = ux_side::or(st, ux_side::forced(anchor));
        if let Some(fill) = if st.selected { Some(p.selected) } else if st.hovered { Some(p.hover) } else { None } {
            ui.painter().rect_filled(hit, radius::CONTROL, fill);
        }
        if st.focused {
            ux::focus_ring(ui.painter(), hit, p.focus);
        }
        let ink = if st.selected || st.hovered { p.text } else { p.text2 };
        let g = ux_side::galley(ui, label, ux::font(text::CAPTION), ink);
        let label_rect = ux_side::put(ui.painter(), g.clone(), hit.center().x - g.size().x / 2., hit.top(), row::ONE, ink);
        ux_side::record_visible(ui, anchor, ux::Painted { visual: hit, hit, text: Some(label_rect) });
        resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, side == right, label));
        if resp.clicked() && right != side {
            change = Some(right);
        }
    }
    change
}

#[allow(clippy::too_many_arguments)]
fn body(ui: &mut Ui, app: &mut YaacApp, key: &ThreadKey, kind: &TabKind, doc: Option<std::sync::Arc<Document>>, error: Option<&str>, tree_root: egui::Id, state: &mut Viewer, jump: Option<usize>) {
    let p = app.p;
    if *kind == TabKind::Files {
        file_tree(ui, app, key, tree_root, state);
    } else if let Some(e) = error {
        empty_document(ui, &p, "pane.document.error", e, false, true);
    } else if let Some(doc) = doc {
        if let Document::Notice(s) = doc.as_ref() {
            empty_document(ui, &p, "pane.document.empty", s, false, false);
        } else {
            let path = kind.path().unwrap();
            app.preview_ui.file_focus = Some(ui.scope_id().with(("selection", path)));
            let side = app.browsers.side_by_side && matches!(doc.as_ref(), Document::Diff(_));
            let view = Layout { doc: &doc, side };
            if let Some(diff) = view.diff() {
                for &i in &diff.fold_indices {
                    if let Some(DiffRowView::Fold(fold)) = view.row(state, state.display_index(i))
                        && ux_side::forced(&fold.anchor()).open
                    {
                        state.expanded.insert(i, fold.count);
                    }
                }
            }
            if let Some(excerpt) = viewer(ui, &view, state, jump, &p, path) {
                let draft = DraftRef::Thread(key.clone());
                let edit = crate::composer::composer_id(&draft);
                let mut cursor = egui::TextEdit::load_state(ui.ctx(), edit).unwrap_or_default();
                let at = cursor
                    .cursor
                    .char_range()
                    .map(|r| usize::from(r.primary.index))
                    .unwrap_or_else(|| {
                        app.client
                            .draft(&draft)
                            .map_or(0, |d| d.text.chars().count())
                    });
                if crate::file_pane::insert_excerpt(
                    &mut app.client,
                    key,
                    at,
                    excerpt.label,
                    excerpt.text,
                ) {
                    let len = app
                        .client
                        .draft(&draft)
                        .and_then(|d| d.excerpts.last())
                        .map_or(0, |e| e.token.chars().count());
                    cursor
                        .cursor
                        .set_char_range(Some(egui::text::CCursorRange::one(
                            egui::text::CCursor::new(at + len),
                        )));
                    cursor.store(ui.ctx(), edit);
                    app.browsers.set_full_screen(key, false);
                    app.ui.focus_composer = true;
                }
            }
        }
    } else {
        empty_document(ui, &p, "pane.document.empty", pane_view::LOADING, true, false);
    }
}

const TREE_SCROLL: &str = "pane.files.scrollbar";

fn tree_row_id(root: egui::Id, path: &str) -> egui::Id {
    root.with(path)
}

enum TreeAction {
    Expand(String, bool),
    Open(TabKind, bool),
}

fn tree_navigation(ui: &Ui, root: egui::Id, rows: &[TreeRow]) -> (Option<usize>, Option<TreeAction>) {
    let Some(i) = rows.iter().position(|r| ui.memory(|m| m.has_focus(tree_row_id(root, &r.path)))) else {
        return (None, None);
    };
    let r = &rows[i];
    let key = ui.input_mut(|input| {
        [egui::Key::ArrowUp, egui::Key::ArrowDown, egui::Key::Home, egui::Key::End, egui::Key::ArrowRight, egui::Key::ArrowLeft]
            .into_iter().find(|key| input.consume_key(egui::Modifiers::NONE, *key))
    });
    let mut action = None;
    let target = match key {
        Some(egui::Key::ArrowUp) => i.saturating_sub(1),
        Some(egui::Key::ArrowDown) => (i + 1).min(rows.len() - 1),
        Some(egui::Key::Home) => 0,
        Some(egui::Key::End) => rows.len() - 1,
        Some(egui::Key::ArrowRight) if r.expanded && rows.get(i + 1).is_some_and(|child| child.parent == r.path) => i + 1,
        Some(egui::Key::ArrowRight) if r.expandable && !r.expanded => {
            action = Some(TreeAction::Expand(r.path.clone(), true));
            i
        }
        Some(egui::Key::ArrowLeft) if r.expanded => {
            action = Some(TreeAction::Expand(r.path.clone(), false));
            i
        }
        Some(egui::Key::ArrowLeft) => rows[..i].iter().rposition(|parent| parent.path == r.parent).unwrap_or(i),
        _ => i,
    };
    if key.is_some() {
        ui.memory_mut(|m| {
            m.move_focus(egui::FocusDirection::None);
            if target != i {
                m.request_focus(tree_row_id(root, &rows[target].path));
            }
        });
    }
    (key.map(|_| target), action)
}

fn file_tree(ui: &mut Ui, app: &mut YaacApp, key: &ThreadKey, root: egui::Id, state: &mut Viewer) {
    let p = app.p;
    let area = &app.browsers.areas[key];
    let tree = &area.tree;
    let rows = pane_view::worktree_rows(&tree.folders, &tree.expanded, tree.show_ignored);
    let notes: Vec<_> = tree.errors.iter()
        .map(|(path, error)| (format!("{path} {error}"), p.failed))
        .chain(tree.folders.values().any(|f| f.truncated).then(|| (pane_view::TREE_LIMIT.to_owned(), p.text2)))
        .collect();
    if rows.is_empty() && notes.is_empty() {
        let loading = tree.folders.is_empty();
        let label = if loading { pane_view::LOADING_FILES } else { pane_view::NO_FILES };
        empty_document(ui, &p, "pane.files.empty", label, loading, false);
        return;
    }
    let (reveal, mut action) = tree_navigation(ui, root, &rows);
    let outer = ui.available_rect_before_wrap();
    let mut list = outer.with_max_x(outer.right() - scroll::GUTTER);
    list.min.y += space::XS;
    let mut scroll = egui::ScrollArea::vertical().id_salt(root)
        .animated(false).auto_shrink([false, false])
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden);
    if let Some(offset) = ux_side::take_scroll(ui.ctx(), TREE_SCROLL) {
        scroll = scroll.vertical_scroll_offset(offset);
    }
    if let Some(i) = reveal {
        let top = i as f32 * row::ONE;
        let bottom = top + row::ONE;
        if top < state.tree_scroll {
            scroll = scroll.vertical_scroll_offset(top);
        } else if bottom > state.tree_scroll + list.height() {
            scroll = scroll.vertical_scroll_offset(bottom - list.height());
        }
    }
    let response = ui.scope_builder(egui::UiBuilder::new().max_rect(list), |ui| {
        ui.set_clip_rect(ui.clip_rect().intersect(list));
        ui.spacing_mut().item_spacing.y = 0.;
        scroll.show_rows(ui, row::ONE, rows.len() + notes.len(), |ui, range| {
            ui.spacing_mut().item_spacing.y = 0.;
            for i in range {
                if let Some(item) = rows.get(i) {
                    if let Some(clicked) = tree_row(ui, &p, root, item, state) {
                        action = Some(clicked);
                    }
                } else if let Some((label, ink)) = notes.get(i - rows.len()) {
                    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), row::ONE), egui::Sense::hover());
                    let text = ux_side::elided(ui, label, &ux::font(text::CAPTION), *ink, rect.width() - space::L * 2.);
                    ux_side::put(ui.painter(), text, rect.left() + space::L, rect.top(), row::ONE, *ink);
                }
            }
        })
    }).inner;
    state.tree_scroll = response.state.clamped_offset().y;
    state.tree_focus = ui.memory(|m| m.focused()).filter(|focus| {
        rows.iter().any(|r| {
            let id = tree_row_id(root, &r.path);
            *focus == id || *focus == id.with("git")
        })
    });
    ux_side::scrollbar(ui, &p, outer.with_min_y(list.top()), &response, TREE_SCROLL);
    match action {
        Some(TreeAction::Expand(path, on)) => app.browsers.areas.get_mut(key).unwrap().tree.expand(&path, on),
        Some(TreeAction::Open(kind, duplicate)) => {
            let _ = app.browsers.open_file_tab(&mut app.client, key, kind, duplicate);
        }
        None => return,
    }
    ui.ctx().request_repaint();
}

fn tree_row(ui: &mut Ui, p: &Palette, root: egui::Id, item: &TreeRow, state: &mut Viewer) -> Option<TreeAction> {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), row::ONE), egui::Sense::hover());
    let rect = rect.shrink2(egui::vec2(row::INSET, 0.));
    let id = tree_row_id(root, &item.path);
    let anchor = item.anchor();
    let git_hit = rect.with_min_x(rect.right() - row::ICON_HIT);
    let hit = if item.git.is_some() { rect.with_max_x(git_hit.left()) } else { rect };
    let live = !item.is_folder() || item.expandable;
    let sense = if live { egui::Sense::click() } else { egui::Sense::focusable_noninteractive() };
    let response = ui.interact(hit, id, sense);
    #[cfg(feature = "desktop")]
    ui.ctx().accesskit_node_builder(id, |node| {
        node.set_role(egui::Role::TreeItem);
        node.set_label(&item.name);
        node.set_level(item.depth + 1);
        if item.expandable {
            node.set_expanded(item.expanded);
        }
        if !item.is_folder() {
            node.set_selected(state.selected.as_deref() == Some(&item.path));
        }
    });
    let mark = item.git.as_ref().map(|_| ui.interact(git_hit, id.with("git"), egui::Sense::click()));
    let mut st = ux::interaction(&response);
    st.focused &= ux_side::last_input_was_key(ui.ctx());
    st.hovered |= mark.as_ref().is_some_and(egui::Response::contains_pointer);
    st.selected = !item.is_folder() && state.selected.as_deref() == Some(item.path.as_str());
    let st = ux_side::or(st, ux_side::forced(&anchor));
    if let Some(fill) = if st.selected { Some(p.selected) } else if st.pressed { Some(p.pressed) } else if st.hovered { Some(p.hover) } else { None } {
        ui.painter().rect_filled(rect, radius::CONTROL, fill);
    }
    let x = rect.left() + row::PAD_X + item.depth as f32 * row::INDENT;
    let (glyph, glyph_ink) = if item.expanded { (icon::FOLDER_OPEN, p.text) }
        else if item.is_folder() { (icon::FOLDER, p.text2) } else { (icon::FILE, p.text2) };
    let ink = if item.ignored { p.unavailable } else { p.text };
    let name_x = x + row::SLOT + row::GAP;
    let name_right = if item.git.is_some() || item.descendants_changed { git_hit.left() } else { rect.right() - row::PAD_X };
    let mut name = None;
    if name_x < name_right {
        ux::glyph(ui.painter(), egui::pos2(x + row::SLOT / 2., rect.center().y), row::ICON, glyph,
            if item.ignored { p.unavailable } else { glyph_ink });
        let g = ux_side::elided(ui, &item.name, &ux::font(text::UI), ink, name_right - name_x);
        name = Some(ux_side::put(ui.painter(), g, name_x, rect.top(), row::ONE, ink));
    }
    if st.focused {
        ux::focus_ring(ui.painter(), rect, p.focus);
    }
    ux_side::record_visible(ui, anchor.clone(), ux::Painted { visual: rect, hit, text: name });

    if let Some((status, mark)) = item.git.as_ref().zip(mark) {
        let anchor = format!("{anchor}.git");
        let mut git_state = ux::interaction(&mark);
        git_state.focused &= ux_side::last_input_was_key(ui.ctx());
        let git_state = ux_side::or(git_state, ux_side::forced(&anchor));
        if git_state.hovered || git_state.pressed {
            ui.painter().rect_filled(git_hit, radius::CONTROL, p.pressed);
        }
        let ink = crate::preview_ui::git_color(p, status);
        let g = ux_side::galley(ui, status.as_str(), ux::font(text::CAPTION), ink);
        let label = ux_side::put(ui.painter(), g.clone(), git_hit.center().x - g.size().x / 2., git_hit.top(), row::ONE, ink);
        if git_state.focused {
            ux::focus_ring(ui.painter(), git_hit, p.focus);
        }
        let tip = pane_view::git_mark_tooltip(status);
        mark.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &tip));
        let mark = mark.on_hover_text(tip);
        ux_side::record_visible(ui, anchor, ux::Painted { visual: git_hit, hit: git_hit, text: Some(label) });
        if mark.clicked() || mark.middle_clicked() {
            state.selected = Some(item.path.clone());
            return Some(TreeAction::Open(TabKind::Diff(item.path.clone()), mark.middle_clicked()));
        }
    } else if item.descendants_changed {
        ui.painter().circle_filled(git_hit.center(), row::UNREAD_DOT / 2., p.git_modified);
    }
    let response = response.on_hover_text(&item.path);
    if item.is_folder() {
        (response.clicked() && item.expandable).then(|| TreeAction::Expand(item.path.clone(), !item.expanded))
    } else if response.clicked() || response.middle_clicked() {
        state.selected = Some(item.path.clone());
        Some(TreeAction::Open(TabKind::File(item.path.clone()), response.middle_clicked()))
    } else {
        None
    }
}

fn empty_document(ui: &mut Ui, p: &Palette, id: &str, label: &str, loading: bool, error: bool) {
    ui.add_space(space::M);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), row::ONE), egui::Sense::hover());
    let left = rect.left() + space::L;
    let ink = if error { p.failed } else { p.text2 };
    let x = if loading || error {
        let c = egui::pos2(left + row::SLOT / 2., rect.center().y);
        if loading {
            icons::spinner(ui.painter(), c, row::ICON, ink);
        } else {
            ux::glyph(ui.painter(), c, row::ICON, icon::WARNING, ink);
        }
        left + row::SLOT + row::GAP
    } else {
        left
    };
    let g = ux_side::elided(ui, label, &ux::font(text::UI), ink, (rect.right() - x - space::L).max(0.));
    let text = ux_side::put(ui.painter(), g, x, rect.top(), row::ONE, ink);
    ux_side::record_visible(ui, id, crate::anchors::Anchor { visual: rect, hit: None, text: Some(text) });
}

#[derive(Default, Clone)]
struct Viewer {
    /// The tree's selected row (the last one clicked).
    selected: Option<String>,
    tree_scroll: f32,
    tree_focus: Option<egui::Id>,
    change: Option<usize>,
    // Original folded row -> number of extra displayed rows.
    expanded: BTreeMap<usize, usize>,
    selection: Option<Selection>,
}
#[derive(Clone, Copy)]
struct Selection {
    anchor: (usize, usize),
    end: (usize, usize),
    right: bool,
}
impl Viewer {
    fn display_index(&self, base: usize) -> usize {
        base + self.expanded.range(..base).map(|(_, n)| n).sum::<usize>()
    }
    fn base(&self, display: usize) -> (usize, usize) {
        let mut index = display;
        for (&base, &extra) in &self.expanded {
            if index <= base {
                break;
            }
            if index <= base + extra {
                return (base, index - base);
            }
            index -= extra;
        }
        (index, 0)
    }
}
struct Layout<'a> {
    doc: &'a Document,
    side: bool,
}

struct Cell<'a> {
    src: &'a Highlighted,
    view: pane_view::DiffCell<'a>,
}

impl<'a> Layout<'a> {
    fn diff(&self) -> Option<&DiffView> {
        match self.doc {
            Document::Diff(d) => Some(if self.side { &d.side_by_side } else { &d.unified }),
            _ => None,
        }
    }

    fn count(&self, state: &Viewer) -> usize {
        match self.doc {
            Document::File(f) => f.lines.len(),
            Document::Diff(_) => self.diff().unwrap().rows.len() + state.expanded.values().sum::<usize>(),
            Document::Notice(_) => 0,
        }
    }

    fn row(&self, state: &Viewer, row: usize) -> Option<DiffRowView> {
        let (base, offset) = state.base(row);
        Some(match *self.diff()?.rows.get(base)? {
            DiffRow::Line { old, new } => DiffRowView::Line { old, new },
            DiffRow::Fold { old_start, new_start, .. } if offset != 0 => DiffRowView::Line {
                old: Some(old_start + offset - 1), new: Some(new_start + offset - 1),
            },
            DiffRow::Fold { count, old_start, new_start } => DiffRowView::Fold(pane_view::DiffFold {
                id: pane_view::DiffFoldId { old_start, new_start },
                count,
                expanded: state.expanded.contains_key(&base),
            }),
        })
    }

    fn row_top(&self, state: &Viewer, row: usize) -> f32 {
        let folds = self.diff().map_or(0, |view| {
            let (base, offset) = state.base(row);
            view.fold_indices.partition_point(|&fold| fold < base) + usize::from(offset > 0)
        });
        row as f32 * text::MONO.line + folds as f32 * (row::ACTIVITY - text::MONO.line)
    }

    fn row_at(&self, state: &Viewer, point: f32) -> usize {
        let mut first = 0;
        let mut end = self.count(state);
        while first < end {
            let mid = first + (end - first) / 2;
            if self.row_top(state, mid + 1) <= point {
                first = mid + 1;
            } else {
                end = mid;
            }
        }
        first
    }

    fn max_line(&self) -> usize {
        match self.doc {
            Document::File(f) => f.lines.len(),
            Document::Diff(d) => d.old.lines.len().max(d.new.lines.len()),
            Document::Notice(_) => 0,
        }
    }

    fn selected_parts(&self, state: &Viewer) -> impl Iterator<Item = (usize, Kind, &'a str)> {
        let count = self.count(state);
        state.selection.filter(|sel| sel.anchor != sel.end).into_iter().flat_map(move |sel| {
            let first = sel.anchor.0.min(sel.end.0);
            let last = sel.anchor.0.max(sel.end.0).saturating_add(1).min(count);
            (first..last).filter_map(move |row| {
                let cell = self.cell(state, row, sel.right)?;
                let text = cell.src.line_text(cell.view.line);
                Some((cell.view.line + 1, cell.view.kind, &text[sel.range(row, text.len())?]))
            })
        })
    }

    fn has_selection(&self, state: &Viewer) -> bool {
        let mut parts = self.selected_parts(state);
        parts.next().is_some_and(|(_, _, text)| !text.is_empty() || parts.next().is_some())
    }

    fn cell(&self, state: &Viewer, row: usize, right: bool) -> Option<Cell<'a>> {
        let (src, line, kind, words) = match self.doc {
            Document::File(src) => (src, row, Kind::Context, &[][..]),
            Document::Diff(d) => {
                let DiffRowView::Line { old, new } = self.row(state, row)? else { return None };
                let use_new = if self.side { right } else { new.is_some() };
                let (src, index, inline, other, change) = if use_new {
                    (&d.new, new?, &d.new_inline, old, Kind::Added)
                } else {
                    (&d.old, old?, &d.old_inline, new, Kind::Removed)
                };
                let words = inline.get(&index);
                let changed = other.is_none() || (self.side && words.is_some());
                (src, index, if changed { change } else { Kind::Context }, words.map(Vec::as_slice).unwrap_or_default())
            }
            Document::Notice(_) => return None,
        };
        Some(Cell { src, view: pane_view::DiffCell { line, kind, words: std::borrow::Cow::Borrowed(words) } })
    }


}

fn tint(p: &Palette, c: ScopeClass) -> Color32 {
    match c {
        ScopeClass::Comment | ScopeClass::Punctuation => p.text2,
        ScopeClass::String | ScopeClass::Attribute => p.git_added,
        ScopeClass::Function | ScopeClass::Link | ScopeClass::Tag => p.unseen,
        ScopeClass::Keyword | ScopeClass::Heading | ScopeClass::Type => p.git_modified,
        ScopeClass::Constant | ScopeClass::Number => p.git_deleted,
        _ => p.text,
    }
}

fn styled(cell: &Cell<'_>, selected: Option<Range<usize>>, p: &Palette) -> egui::text::LayoutJob {
    let s = cell.src.line_text(cell.view.line);
    let spans = &cell.src.lines[cell.view.line].spans;
    let mut edges = vec![0, s.len()];
    for r in spans
        .iter()
        .map(|s| &s.range)
        .chain(cell.view.words.iter())
        .chain(selected.as_ref())
    {
        edges.extend([r.start.min(s.len()), r.end.min(s.len())]);
    }
    edges.sort_unstable();
    edges.dedup();
    let mut job = egui::text::LayoutJob::default();
    for pair in edges.windows(2) {
        let at = pair[0];
        let span = spans
            .get(spans.partition_point(|s| s.range.end <= at))
            .filter(|s| s.range.contains(&at));
        let word = cell.view.words
            .get(cell.view.words.partition_point(|s| s.end <= at))
            .is_some_and(|r| r.contains(&at));
        let color = span.map_or(p.text, |s| tint(p, s.class));
        let background = if selected.as_ref().is_some_and(|r| r.contains(&at)) {
            p.text_selection()
        } else if word {
            if cell.view.kind == Kind::Added { p.diff_add_word } else { p.diff_del_word }
        } else {
            Color32::TRANSPARENT
        };
        job.append(
            &s[at..pair[1]],
            0.,
            egui::TextFormat {
                font_id: theme::mono(text::MONO.size),
                color,
                background,
                ..Default::default()
            },
        );
    }
    job
}
impl Selection {
    fn range(self, row: usize, len: usize) -> Option<Range<usize>> {
        let (a, b) = if self.anchor <= self.end {
            (self.anchor, self.end)
        } else {
            (self.end, self.anchor)
        };
        if row < a.0 || row > b.0 {
            return None;
        }
        Some(
            (if row == a.0 { a.1.min(len) } else { 0 })..(if row == b.0 {
                b.1.min(len)
            } else {
                len
            }),
        )
    }
}
fn viewer(
    ui: &mut Ui,
    layout: &Layout<'_>,
    state: &mut Viewer,
    jump: Option<usize>,
    p: &Palette,
    path: &str,
) -> Option<yaac_code::Excerpt> {
    ui.spacing_mut().item_spacing.y = 0.;
    ui.spacing_mut().interact_size.y = text::MONO.line;
    let outer = ui.available_rect_before_wrap();
    let content = outer.with_max_x(outer.right() - scroll::GUTTER)
        .with_max_y(outer.bottom() - scroll::GUTTER);
    let anchor = "pane.document.scrollbar";
    let mut scroll = egui::ScrollArea::vertical()
        .id_salt(("code", path, layout.side))
        .animated(false)
        .auto_shrink([false, false])
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden);
    if let Some(top) = ux_side::take_scroll(ui.ctx(), anchor).or_else(|| jump.map(|row| layout.row_top(state, row))) {
        scroll = scroll.vertical_scroll_offset(top);
    }

    let focus = ui.scope_id().with(("selection", path));
    let fold_root = focus.with("fold");
    let document = ui.interact(content, focus, egui::Sense::click());
    let mut menu_at = document.secondary_clicked().then(|| document.interact_pointer_pos()).flatten();
    let forced = ux_side::forced(pane_view::DOCUMENT_MENU);
    if forced.selected && let Some(cell) = layout.cell(state, 0, false) {
        state.selection = Some(Selection { anchor: (0, 0), end: (0, cell.src.line_text(cell.view.line).len()), right: false });
    }
    let mut toggle_fold = None;
    let mut columns = Vec::new();
    let result = ui.scope_builder(egui::UiBuilder::new().max_rect(content), |ui| {
        ui.set_clip_rect(ui.clip_rect().intersect(content));
        scroll.show_viewport(ui, |ui, viewport| {
            let end = layout.count(state);
            ui.set_height(layout.row_top(state, end));
            let first = layout.row_at(state, viewport.top());
            let last = (layout.row_at(state, viewport.bottom()) + 1).min(end);
            let origin = ui.max_rect().top();
            let visible = egui::Rect::from_x_y_ranges(ui.max_rect().x_range(), (origin + layout.row_top(state, first))..=(origin + layout.row_top(state, last)));
            ui.scope_builder(egui::UiBuilder::new().max_rect(visible), |ui| {
                let mut column = |ui: &mut Ui, right: bool| {
                    let h_anchor = if right { "pane.document.scrollbar.right" } else { "pane.document.scrollbar.left" };
                    let mut horizontal = egui::ScrollArea::horizontal().id_salt(("source-column", right))
                        .min_scrolled_width(0.)
                        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                        .auto_shrink([false, true]);
                    if let Some(offset) = ux_side::take_scroll(ui.ctx(), h_anchor) {
                        horizontal = horizontal.horizontal_scroll_offset(offset);
                    }
                    let font = ux::font(text::CAPTION);
                    let line_no_width = layout.max_line().max(1).to_string().len() as f32 * ux_side::width(ui, "0", font.clone()) + space::S;
                    let mono = theme::mono(text::MONO.size);
                    let column = horizontal.show(ui, |ui| {
                        for row in first..last {
                            let model_row = layout.row(state, row);
                            if matches!(model_row, Some(DiffRowView::Fold(_))) {
                                ui.add_space(row::ACTIVITY);
                                continue;
                            }
                            let anchor = if crate::anchors::enabled()
                                && let Some(DiffRowView::Line { old, new }) = &model_row
                            {
                                let number = |n: Option<usize>| n.map_or_else(|| "_".to_owned(), |n| (n + 1).to_string());
                                let column = if !layout.side { "unified" } else if right { "new" } else { "old" };
                                Some(format!("pane.diff.{column}.{}.{}", number(*old), number(*new)))
                            } else {
                                None
                            };
                            let top = ui.cursor().top();
                            let clip = ui.clip_rect();
                            let cell = layout.cell(state, row, right);
                            let ground = cell.as_ref().and_then(|c| match c.view.kind {
                                Kind::Added => Some(p.diff_added),
                                Kind::Removed => Some(p.diff_removed),
                                Kind::Context => None,
                            });
                            if let Some(ground) = ground {
                                let line = egui::Rect::from_min_max(egui::pos2(clip.left(), top), egui::pos2(clip.right(), top + text::MONO.line));
                                ui.painter().rect_filled(line, 0., ground);
                            }
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 0.;
                                ui.set_min_height(text::MONO.line);
                                let mut number = |line: Option<usize>, part: &str| {
                                    let (rect, _) = ui.allocate_exact_size(egui::vec2(line_no_width, text::MONO.line), egui::Sense::hover());
                                    let label = line.map(|line| {
                                        let g = ux_side::galley(ui, &(line + 1).to_string(), font.clone(), p.text2);
                                        ux_side::put_right(ui.painter(), g, rect.right() - space::XS, rect.top(), text::MONO.line, p.text2)
                                    });
                                    if let Some(anchor) = &anchor {
                                        ux_side::record_visible(ui, format!("{anchor}.number.{part}"), crate::anchors::Anchor { visual: rect, hit: None, text: label });
                                    }
                                };
                                match model_row {
                                    Some(DiffRowView::Line { old, new }) if !layout.side => { number(old, "old"); number(new, "new"); }
                                    _ => number(cell.as_ref().map(|c| c.view.line), if right { "new" } else { "old" }),
                                }

                                if layout.diff().is_some() {
                                    let (r, _) = ui.allocate_exact_size(egui::vec2(space::L, text::MONO.line), egui::Sense::hover());
                                    let sign = cell.as_ref().and_then(|c| match c.view.kind {
                                        Kind::Added => Some(("+", p.git_added)),
                                        Kind::Removed => Some(("−", p.git_deleted)),
                                        Kind::Context => None,
                                    });
                                    let label = sign.map(|(sign, ink)| ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, sign, mono.clone(), ink));
                                    if let Some(anchor) = &anchor {
                                        ux_side::record_visible(ui, format!("{anchor}.sign"), crate::anchors::Anchor { visual: r, hit: None, text: label });
                                    }
                                }
                                let Some(cell) = cell else { return };
                                let s = cell.src.line_text(cell.view.line);
                                let range = state.selection.filter(|sel| sel.right == right).and_then(|sel| sel.range(row, s.len()));
                                let galley = ui.fonts_mut(|f| f.layout_job(styled(&cell, range, p)));
                                let (rect, response) = ui.allocate_exact_size(egui::vec2(galley.size().x.max(space::S), text::MONO.line), egui::Sense::click_and_drag());
                                let pos = egui::pos2(rect.left(), rect.center().y - galley.size().y / 2.);
                                ui.painter().galley(pos, galley.clone(), p.text);
                                if let Some(at) = ui.input(|i| i.pointer.interact_pos()).filter(|pt| rect.contains(*pt) && ui.rect_contains_pointer(rect)) {
                                    let i: usize = galley.cursor_from_pos(at - pos).index.into();
                                    let byte = s.char_indices().nth(i).map_or(s.len(), |(i, _)| i);
                                    if ui.input(|i| i.pointer.primary_pressed()) {
                                        state.selection = Some(Selection { anchor: (row, byte), end: (row, byte), right });
                                        ui.memory_mut(|m| m.request_focus(focus));
                                    } else if ui.input(|i| i.pointer.primary_down()) && let Some(sel) = &mut state.selection && sel.right == right {
                                        sel.end = (row, byte);
                                    }
                                }
                                if response.secondary_clicked() {
                                    menu_at = response.interact_pointer_pos();
                                }
                            });
                        }
                    });
                    let bar = egui::Rect::from_x_y_ranges(column.inner_rect.x_range(), outer.bottom() - scroll::GUTTER..=outer.bottom());
                    columns.push(ColumnScroll {
                        anchor: h_anchor, area: bar, id: column.id, visible: column.inner_rect.width(),
                        content: column.content_size.x, offset: column.state.clamped_offset().x,
                    });
                };
                if layout.side {
                    ui.spacing_mut().item_spacing.x = space::S;
                    ui.columns(2, |ui| {
                        column(&mut ui[0], false);
                        column(&mut ui[1], true);
                    });
                } else {
                    column(ui, false);
                }
                for row in first..last {
                    if let Some(DiffRowView::Fold(fold)) = layout.row(state, row) {
                        let top = origin + layout.row_top(state, row);
                        let rect = egui::Rect::from_x_y_ranges(content.x_range(), top..=top + row::ACTIVITY)
                            .shrink2(egui::vec2(row::INSET, 0.));
                        if fold_row(ui, p, rect, fold_root, fold) {
                            toggle_fold = Some((state.base(row).0, fold));
                        }
                    }
                }
            });
        })
    }).inner;
    ux_side::scrollbar(ui, p, outer.with_max_y(content.bottom()), &result, anchor);
    for column in columns {
        column.paint(ui, p);
    }
    if let Some((base, fold)) = toggle_fold {
        if fold.expanded {
            state.expanded.remove(&base);
        } else {
            state.expanded.insert(base, fold.count);
        }
        state.selection = None;
        ui.ctx().request_repaint();
    }
    let mut action = document_menu(ui, p, &document, menu_at, forced.open, || layout.has_selection(state));
    if action.is_none() && document.has_focus() {
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::CTRL | egui::Modifiers::SHIFT, egui::Key::A)) {
            action = Some(DocumentAction::AddToComposer);
        } else if ui.input(|i| i.events.contains(&egui::Event::Copy)) {
            action = Some(DocumentAction::Copy);
        }
    }
    let action = action?;
    let parts: Vec<_> = layout.selected_parts(state).collect();
    if parts.is_empty() || matches!(parts.as_slice(), [(_, _, "")]) {
        return None;
    }
    let plain = || parts.iter().map(|(_, _, text)| *text).collect::<Vec<_>>().join("\n");
    if action == DocumentAction::Copy {
        ui.ctx().copy_text(plain());
        return None;
    }
    let first = parts.iter().map(|(line, _, _)| *line).min()?;
    let last = parts.iter().map(|(line, _, _)| *line).max()?;
    Some(match layout.doc {
        Document::File(f) => yaac_code::file_excerpt(
            path, f.language.as_ref().map(|l| l.fence.as_str()), first..=last, &plain(),
        ),
        _ => yaac_code::diff_excerpt(path, first..=last, parts.into_iter().map(|(_, kind, text)| {
            let kind = match kind {
                Kind::Context => yaac_code::DiffLineKind::Context,
                Kind::Added => yaac_code::DiffLineKind::Added,
                Kind::Removed => yaac_code::DiffLineKind::Removed,
            };
            (kind, text)
        })),
    })
}

fn document_menu(
    ui: &Ui,
    p: &Palette,
    document: &egui::Response,
    pointer: Option<egui::Pos2>,
    force_open: bool,
    has_selection: impl FnOnce() -> bool,
) -> Option<DocumentAction> {
    let id = egui::Popup::default_response_id(document);
    let keyboard = document.has_focus()
        && ui.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, egui::Key::F10));
    let start = document.rect.left_top() + egui::vec2(row::INSET, row::ONE);
    if let Some(point) = pointer.or(keyboard.then_some(start)) {
        ux_side::set_menu_anchor(ui.ctx(), egui::Rect::from_min_size(point, egui::Vec2::ZERO));
        egui::Popup::open_id(ui.ctx(), id);
    }
    let popup = ux_side::popup(egui::Popup::from_response(document))
        .kind(egui::PopupKind::Menu)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
    let (popup, anchor) = if force_open {
        (popup.open(true), egui::Rect::from_min_size(start, egui::Vec2::ZERO))
    } else {
        (popup.open_memory(None), ux_side::menu_anchor(ui.ctx(), document.rect))
    };
    ux_side::placed(popup, anchor).show(|ui| {
        let selected = has_selection();
        let mut entries: Vec<_> = DocumentAction::MENU.iter().map(|action| {
            let (id, label, shortcut) = action.view();
            ux_side::Entry::Item(ux_side::MenuRow {
                disabled: !selected,
                reason: (!selected).then(|| pane_view::DOCUMENT_SELECTION_REQUIRED.to_owned()),
                shortcut: Some(shortcut.to_owned()),
                ..ux_side::MenuRow::new(label).id(id).trailing(shortcut)
            })
        }).collect();
        entries.push(ux_side::Entry::Scope(pane_view::DOCUMENT_MENU.to_owned()));
        let index = ux_side::menu_body(ui, p, id.with("items"), &entries, yaac_core::design::pane::MENU_W, document.id)?;
        ui.close();
        ui.memory_mut(|m| m.request_focus(document.id));
        Some(DocumentAction::MENU[index])
    }).and_then(|shown| shown.inner)
}

fn fold_row(ui: &Ui, p: &Palette, rect: egui::Rect, root: egui::Id, fold: pane_view::DiffFold) -> bool {
    let anchor = fold.anchor();
    let id = root.with(fold.id);
    let response = ui.interact(rect, id, egui::Sense::click());
    let label = fold.label();
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
    #[cfg(feature = "desktop")]
    ui.ctx().accesskit_node_builder(id, |node| node.set_expanded(fold.expanded));
    let mut st = ux::interaction(&response);
    st.focused &= ux_side::last_input_was_key(ui.ctx());
    let st = ux_side::or(st, ux_side::forced(&anchor));
    if st.hovered || st.pressed {
        ui.painter().rect_filled(rect, radius::CONTROL, if st.pressed { p.pressed } else { p.hover });
    }
    if st.focused {
        ux::focus_ring(ui.painter(), rect, p.focus);
    }
    let ink = if st.hovered { p.text } else { p.text2 };
    let g = ux_side::elided(ui, &label, &ux::font(text::UI), ink, rect.width() - row::PAD_X * 2.);
    let text = ux_side::put(ui.painter(), g, rect.left() + row::PAD_X, rect.top(), row::ACTIVITY, ink);
    ux_side::record_visible(ui, anchor, ux::Painted { visual: rect, hit: rect, text: Some(text) });
    response.clicked()
}

struct ColumnScroll {
    area: egui::Rect,
    id: egui::Id,
    anchor: &'static str,
    visible: f32,
    content: f32,
    offset: f32,
}

impl ColumnScroll {
    fn paint(self, ui: &Ui, p: &Palette) {
        let Self { area, id, anchor, visible, content, offset } = self;
        if content <= visible || !area.is_positive() {
            return;
        }
        let resp = ui.interact(area, id.with("thumb"), egui::Sense::click_and_drag());
        let limit = content - visible;
        if (resp.dragged() || resp.clicked()) && let Some(at) = resp.interact_pointer_pos() {
            let size = (area.width() * visible / content).max(scroll::THUMB_MIN).min(area.width());
            let fraction = (at.x - area.left() - size / 2.) / (area.width() - size).max(1.);
            ux_side::request_scroll(ui.ctx(), anchor, fraction.clamp(0., 1.) * limit);
        }
        let st = ux_side::state(&resp, anchor);
        let painted = ux::paint_scrollbar(ui.painter(), p, area, ux::Axis::Horizontal, visible, content, offset / limit, st);
        ux_side::record_visible(ui, anchor, painted);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Key, Modifiers, PointerButton, Pos2};

    #[cfg(feature = "desktop")]
    #[test]
    fn pane_files_keyboard_expands_moves_and_opens_a_file_or_diff() {
        for git in [false, true] {
            let ctx = egui::Context::default();
            let mut app = crate::app::tests::demo_app(&ctx);
            crate::screenshot::pane(&mut app, "wide-files");
            let thread = yaac_core::demo::threads::orchestrator();
            let root = egui::Id::unique("test-files-tree");
            app.browsers.areas.get_mut(&thread).unwrap().tree.collapse_all();
            let selected = app.browsers.areas[&thread].active;
            let mut state = Viewer::default();
            let mut frame = |app: &mut YaacApp, key: Option<Key>, focus: Option<egui::Id>| {
                let events = key.map_or_else(Vec::new, |key| [true, false].into_iter().map(|pressed| Event::Key {
                    key, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE,
                }).collect());
                let mut out = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
                    if let Some(id) = focus {
                        ui.memory_mut(|m| m.request_focus(id));
                    }
                    ux_side::note_input(ui.ctx());
                    file_tree(ui, app, &thread, root, &mut state);
                });
                out.textures_delta.clear();
            };
            let folder = tree_row_id(root, "src");
            let child = tree_row_id(root, "src/app.rs");
            frame(&mut app, None, Some(folder));
            assert!(!app.browsers.areas[&thread].tree.expanded.contains("src"));
            frame(&mut app, Some(Key::ArrowRight), None);
            assert!(app.browsers.areas[&thread].tree.expanded.contains("src"));
            frame(&mut app, Some(Key::ArrowRight), None);
            assert!(ctx.memory(|m| m.has_focus(child)));
            frame(&mut app, Some(Key::ArrowLeft), None);
            assert!(ctx.memory(|m| m.has_focus(folder)));
            frame(&mut app, Some(Key::Space), None);
            assert!(!app.browsers.areas[&thread].tree.expanded.contains("src"));
            frame(&mut app, Some(Key::ArrowRight), None);
            frame(&mut app, Some(Key::ArrowDown), None);
            assert!(ctx.memory(|m| m.has_focus(child)));
            if git {
                frame(&mut app, None, Some(child.with("git")));
            }
            assert_eq!(app.browsers.areas[&thread].active, selected);
            let kind = if git { TabKind::Diff("src/app.rs".into()) } else { TabKind::File("src/app.rs".into()) };
            // The fixture already has a diff tab, so the Git mark must select it. The file
            // path must instead open a new tab.
            frame(&mut app, Some(Key::Enter), None);
            let area = &app.browsers.areas[&thread];
            assert_ne!(area.active, selected);
            assert!(area.tabs.iter().any(|tab| tab.id == area.active && tab.kind == kind));
        }
    }

    #[test]
    fn pane_diff_keyboard_expands_and_refolds_the_same_control() {
        let ctx = egui::Context::default();
        let source = || Highlighted {
            text: "a\nb\nc\nd".into(),
            language: None,
            lines: [0..1, 2..3, 4..5, 6..7].into_iter()
                .map(|range| yaac_code::Line { range, spans: vec![] }).collect(),
        };
        let doc = Document::Diff(Box::new(yaac_code::Diff {
            old: source(), new: source(), old_inline: BTreeMap::new(), new_inline: BTreeMap::new(),
            unified: DiffView {
                rows: vec![
                    DiffRow::Line { old: Some(0), new: Some(0) },
                    DiffRow::Fold { old_start: 1, new_start: 1, count: 2 },
                    DiffRow::Line { old: Some(3), new: Some(3) },
                ],
                change_indices: vec![],
                fold_indices: vec![1],
            },
            side_by_side: DiffView::default(),
        }));
        let layout = Layout { doc: &doc, side: false };
        let mut state = Viewer::default();
        let frame = |state: &mut Viewer, requested: Option<Key>, focus: bool| {
            let events = requested.map_or_else(Vec::new, |key| [true, false].into_iter().map(|pressed| Event::Key {
                key, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE,
            }).collect());
            let mut id = egui::Id::NULL;
            let mut out = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
                ux_side::note_input(ui.ctx());
                id = ui.scope_id().with(("selection", "src/app.rs")).with("fold")
                    .with(pane_view::DiffFoldId { old_start: 1, new_start: 1 });
                if focus {
                    ui.memory_mut(|m| m.request_focus(id));
                }
                viewer(ui, &layout, state, None, &Palette::DARK, "src/app.rs");
            });
            out.textures_delta.clear();
            id
        };
        let id = frame(&mut state, None, true);
        assert!(state.expanded.is_empty());
        frame(&mut state, Some(Key::Enter), false);
        assert_eq!(state.expanded.get(&1), Some(&2));
        assert_eq!(layout.count(&state), 5);
        assert_eq!(layout.row_top(&state, 2), text::MONO.line + row::ACTIVITY);
        assert!(ctx.memory(|m| m.has_focus(id)));
        frame(&mut state, Some(Key::Space), false);
        assert!(state.expanded.is_empty());
        assert_eq!(layout.count(&state), 3);
        assert!(ctx.memory(|m| m.has_focus(id)));
    }

    #[cfg(feature = "desktop")]
    #[test]
    fn pane_document_menu_disables_empty_actions_copies_exact_text_and_inserts_the_excerpt() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let thread = yaac_core::demo::threads::orchestrator();
        app.open(&thread, None);
        let draft = DraftRef::Thread(thread.clone());
        let path = "src/main.rs";
        let kind = TabKind::File(path.into());
        let doc = std::sync::Arc::new(Document::File(Highlighted {
            text: "alpha\nbravo".into(),
            language: None,
            lines: [0..5, 6..11].into_iter().map(|range| yaac_code::Line { range, spans: vec![] }).collect(),
        }));
        let frame = |app: &mut YaacApp, state: &mut Viewer, events| {
            let mut focus = egui::Id::NULL;
            let mut output = ctx.run_ui(egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(800., 500.))),
                events,
                ..Default::default()
            }, |ui| {
                ux_side::note_input(ui.ctx());
                focus = ui.scope_id().with(("selection", path));
                body(ui, app, &thread, &kind, Some(doc.clone()), None, focus.with("files-tree"), state, None);
            });
            output.textures_delta.clear();
            let copied: Vec<_> = output.platform_output.commands.into_iter().filter_map(|cmd| match cmd {
                egui::OutputCommand::CopyText(text) => Some(text),
                _ => None,
            }).collect();
            (focus, copied)
        };
        let press = |key, modifiers| [true, false].into_iter().map(|pressed| Event::Key {
            key, physical_key: None, pressed, repeat: false, modifiers,
        }).collect();
        let mut state = Viewer::default();
        let (focus, _) = frame(&mut app, &mut state, vec![]);
        let popup = egui::Popup::default_response_id(&ctx.read_response(focus).unwrap());

        let at = Pos2::new(34., 10.);
        for pressed in [true, false] {
            frame(&mut app, &mut state, vec![
                Event::PointerMoved(at),
                Event::PointerButton { pos: at, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE },
            ]);
        }
        assert!(egui::Popup::is_id_open(&ctx, popup), "right-click opens the document's menu");
        for key in [Key::ArrowDown, Key::Enter] {
            let (_, copied) = frame(&mut app, &mut state, press(key, Modifiers::NONE));
            assert!(copied.is_empty());
            assert!(app.client.draft(&draft).is_none_or(|d| d.excerpts.is_empty()));
            assert!(egui::Popup::is_id_open(&ctx, popup), "empty selection cannot activate and close the menu");
        }
        for index in 0..DocumentAction::MENU.len() {
            let at = ctx.read_response(popup.with("items").with(index)).unwrap().rect.center();
            for pressed in [true, false] {
                let (_, copied) = frame(&mut app, &mut state, vec![
                    Event::PointerMoved(at),
                    Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE },
                ]);
                assert!(copied.is_empty());
                assert!(app.client.draft(&draft).is_none_or(|d| d.excerpts.is_empty()));
                assert!(egui::Popup::is_id_open(&ctx, popup), "clicking a disabled action keeps the menu open");
            }
        }
        frame(&mut app, &mut state, press(Key::Escape, Modifiers::NONE));
        assert!(!egui::Popup::is_id_open(&ctx, popup));
        assert!(ctx.memory(|m| m.has_focus(focus)), "Esc returns to the document even with both rows disabled");

        state.selection = Some(Selection { anchor: (0, 2), end: (1, 3), right: false });
        let (_, opening) = frame(&mut app, &mut state, press(Key::F10, Modifiers::SHIFT));
        assert!(opening.is_empty());
        assert!(egui::Popup::is_id_open(&ctx, popup));
        let (_, copied) = frame(&mut app, &mut state, press(Key::Enter, Modifiers::NONE));
        assert_eq!(copied, ["pha\nbra"]);
        assert!(app.client.draft(&draft).is_none_or(|d| d.excerpts.is_empty()));

        frame(&mut app, &mut state, press(Key::F10, Modifiers::SHIFT));
        assert!(egui::Popup::is_id_open(&ctx, popup));
        frame(&mut app, &mut state, press(Key::End, Modifiers::NONE));
        let (_, copied) = frame(&mut app, &mut state, press(Key::Enter, Modifiers::NONE));
        assert!(copied.is_empty());
        let excerpts = &app.client.draft(&draft).unwrap().excerpts;
        assert_eq!(excerpts.len(), 1);
        assert_eq!(excerpts[0].label, "main.rs:1–2");
        assert_eq!(excerpts[0].formatted, "src/main.rs:1–2\n```\npha\nbra\n```\n");
        assert!(app.ui.focus_composer);
    }

    #[test]
    fn drag_then_shortcut_in_virtual_file_view_adds_exact_selection() {
        let ctx = egui::Context::default();
        let file = Highlighted {
            text: "alpha\nbravo".into(),
            language: None,
            lines: vec![
                yaac_code::Line {
                    range: 0..5,
                    spans: vec![],
                },
                yaac_code::Line {
                    range: 6..11,
                    spans: vec![],
                },
            ],
        };
        let doc = Document::File(file);
        let layout = Layout {
            doc: &doc,
            side: false,
        };
        let mut state = Viewer::default();
        let mut selected = None;
        let mut render = |events: Vec<Event>| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        Pos2::ZERO,
                        egui::vec2(800., 500.),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| {
                    if let Some(s) =
                        viewer(ui, &layout, &mut state, None, &Palette::DARK, "src/main.rs")
                    {
                        selected = Some(s);
                    }
                },
            );
            out.textures_delta.clear();
            out.shapes
                .into_iter()
                .filter_map(|s| {
                    let egui::Shape::Text(t) = s.shape else {
                        return None;
                    };
                    let text = t.galley.text();
                    (text == "alpha" || text == "bravo")
                        .then(|| (text.to_owned(), t.pos, t.galley.size()))
                })
                .collect::<Vec<_>>()
        };
        let lines = render(vec![]);
        let pos = |line: &str, n: usize| {
            let (_, p, size) = lines
                .iter()
                .find(|(s, _, _)| s == line)
                .expect("visible source line");
            *p + egui::vec2(size.x / 5. * n as f32, size.y / 2.)
        };
        let a = pos("alpha", 2);
        let b = pos("bravo", 3);
        render(vec![
            Event::PointerMoved(a),
            Event::PointerButton {
                pos: a,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        ]);
        render(vec![Event::PointerMoved(b)]);
        render(vec![Event::PointerButton {
            pos: b,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }]);
        render(vec![Event::Key {
            key: Key::A,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::CTRL | Modifiers::SHIFT,
        }]);
        let selected = selected.expect("Ctrl+Shift+A inserts the dragged range");
        assert_eq!(selected.label, "main.rs:1–2");
        assert!(selected.text.contains("pha\nbra"), "{selected:?}");
    }
}
