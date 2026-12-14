//! egui presentation of the controller's currently visible tab.
use crate::anchors::PopupSurface as _;
use crate::{
    app::HirdApp,
    file_pane::TabKind,
    icons,
    preview_controller::{Browsers, ViewFocus},
    theme::{self, Palette},
    ux, ux_side, widgets,
};
use hird_core::{ThreadKey, attention::AttentionMap, pane_view::{self, TabGlyph, TabScope, TabStripView, TabView, Tool}};
use hird_core::design::{control, icon, line, pane, radius, row, scroll, shell, space, text};
use egui::Ui;
use hird_protocol::GitFileStatus;

pub(crate) mod target;

#[derive(Default)]
pub(crate) struct Renderer {
    #[cfg(feature = "preview")]
    pages: std::collections::HashMap<u64, hird_preview::Preview>,
    #[cfg(feature = "preview")]
    favicons: std::collections::HashMap<u64, egui::TextureHandle>,
    pub(crate) focus_address: Option<u64>,
    pub(crate) page_focus: Option<egui::Id>,
    pub(crate) file_focus: Option<egui::Id>,
    switch_hold: Option<hird_core::keys::Chord>,
    split_bounds: Option<(ThreadKey, egui::Rect, egui::Rect)>,
    split_focus: std::collections::HashMap<ThreadKey, ViewFocus>,
    /// What the tab switcher took this pass, applied at its end (`switch_apply`).
    switch_input: Option<SwitchInput>,
    edits: std::collections::HashMap<u64, String>,
    invalid_addresses: std::collections::HashSet<u64>,
    pub(crate) external_address: String,
    /// Demo screenshots: a drawn stand-in for pages the build cannot render.
    pub(crate) demo_page: bool,
    /// Casts of the browser on the target (P638): textures, touches, what was drawn this pass.
    pub(crate) target: target::TargetUi,
}

impl Renderer {
    /// Keep the last target picture behind the ended-cast notice on the same hub.
    #[cfg(feature = "hub")]
    pub(crate) fn reattach(&mut self) {
        *self = Self { target: std::mem::take(&mut self.target), ..Default::default() };
    }

    /// Whether the page of tab `id` asks one of its own dialogs (alert, confirm, prompt).
    pub(crate) fn page_dialog(&self, id: u64) -> bool {
        #[cfg(feature = "preview")]
        return self.pages.get(&id).is_some_and(|p| p.dialog().is_some());
        #[cfg(not(feature = "preview"))]
        {
            let _ = id;
            false
        }
    }

    pub(crate) fn sync(&mut self, browsers: &Browsers, visible: Option<&ThreadKey>) {
        let keep = |id: &u64| {
            browsers
                .areas
                .values()
                .any(|a| a.tabs.iter().any(|t| t.id == *id))
        };
        self.edits.retain(|id, _| keep(id));
        self.invalid_addresses.retain(|id| keep(id));
        #[cfg(feature = "preview")]
        {
            self.favicons.retain(|id, _| keep(id));
            // The full-screen Chat tab hides the pane's tab.
            let active = visible
                .and_then(|k| browsers.areas.get(k))
                .filter(|a| !(a.tabs_full_screen() && a.chat))
                .map(|a| a.active);
            self.pages.retain(|id, p| {
                if !keep(id) {
                    return false;
                }
                // A tab an agent is driving stays awake so its page renders for
                // screenshots and input, without being shown (docs/11-preview.md#agents).
                let agent = browsers
                    .areas
                    .values()
                    .flat_map(|a| a.tabs.iter())
                    .any(|t| t.id == *id && t.agent.is_some());
                if Some(*id) != active {
                    p.set_hidden(!agent);
                }
                true
            });
        }
        #[cfg(not(feature = "preview"))]
        let _ = visible;
    }
}

#[cfg(feature = "preview")]
impl Renderer {
    /// Start ready tabs that are not drawn (an agent's tab, or a tab of another thread)
    /// hidden, and keep the state of pages that are not drawn current in the controller.
    pub(crate) fn pump(&mut self, browsers: &mut Browsers, client: &mut hird_core::client::Client, visible: Option<&ThreadKey>, ctx: &egui::Context) {
        let active = visible
            .and_then(|k| browsers.areas.get(k))
            .filter(|a| !(a.tabs_full_screen() && a.chat))
            .map(|a| a.active);
        let tabs: Vec<(ThreadKey, u64, bool)> = browsers
            .areas
            .iter()
            .flat_map(|(k, a)| a.tabs.iter().map(move |t| (k.clone(), t.id, t.agent.is_some())))
            .collect();
        for (key, id, agent) in tabs {
            if !self.pages.contains_key(&id)
                && let Some(handle) = browsers.open_ready(&key, id, || {})
            {
                let url = browsers.tab(&key, id).map(|t| t.url.clone()).unwrap_or_default();
                let mut page = hird_preview::Preview::from_tab(handle, &url, ctx);
                if Some(id) != active {
                    page.set_hidden(!agent);
                }
                self.pages.insert(id, page);
            }
            let Some(p) = self.pages.get_mut(&id) else { continue };
            p.pump(ctx);
            if let Some(offset) = p.scroll_offset.take() && let Some(tab) = browsers.tab_mut(&key, id) {
                tab.snapshot_scroll = Some(offset);
            }
            for link in std::mem::take(&mut p.external_links) {
                browsers.external_link(client, &key, id, &link, Some(id) == active);
            }
            if let Some(error) = p.host_exit.take() {
                if !p.state.url.is_empty() && let Some(tab) = browsers.tab_mut(&key, id) {
                    tab.url.clone_from(&p.state.url);
                }
                self.pages.remove(&id);
                browsers.restart_browser_tab(&key, id, error, std::time::Instant::now());
                continue;
            }
            if Some(id) != active && let Some(tab) = browsers.tab_mut(&key, id) {
                tab.url.clone_from(&p.state.url);
                tab.title.clone_from(&p.state.title);
                tab.loading = p.state.loading;
                tab.back = p.state.can_go_back;
                tab.forward = p.state.can_go_forward;
                if let Some(e) = &p.state.error {
                    tab.error = Some(e.clone());
                }
            }
        }
    }
}

#[cfg(feature = "preview")]
impl crate::preview_agent::Driver for Renderer {
    fn engine(&mut self, id: u64) -> Option<&mut dyn crate::preview_agent::Engine> {
        self.pages.get_mut(&id).map(|p| &mut p.tab as &mut dyn crate::preview_agent::Engine)
    }

    fn take_replies(&mut self) -> Vec<(u64, serde_json::Value)> {
        self.pages
            .iter_mut()
            .flat_map(|(id, p)| p.responses.drain(..).filter(|v| v.get("id").is_some()).map(|v| (*id, v)))
            .collect()
    }
}

/// The tab strip's height (docs/12-files.md#tab-strip).
pub(crate) const STRIP_H: f32 = shell::TITLEBAR;
/// A toolbar's height under the strip.
pub(crate) const BAR_H: f32 = shell::TITLEBAR;
/// The chat column's minimum width beside the pane (P314), and the pane's.

/// Consume the configured switcher chord before the focused pane handles its own keys.
/// The thread whose full-screen tabs the switcher cycles now: the selected one, when it can
/// switch (not under a dialog, the Commander or Settings, the window focused).
fn switch_target(app: &HirdApp, ctx: &egui::Context) -> Option<ThreadKey> {
    let focused = ctx.input(|i| i.focused);
    app.client.state.selected_thread().filter(|key| {
        focused && !app.ui.settings && app.ui.commander.is_none() && !crate::ux_dialog::any_open(ctx) && app.browsers.can_switch_tabs(key)
    }).cloned()
}

pub(crate) fn switch_keys(app: &mut HirdApp, ctx: &egui::Context) {
    use hird_core::commands::Cmd::CycleFullscreenTabs;
    // A dialog owns the keyboard: no tab switching under it.
    let key = switch_target(app, ctx);
    app.browsers.retain_tab_switch(key.as_ref());
    let Some(key) = key else {
        app.preview_ui.switch_hold = None;
        return;
    };
    let bindings = &app.ui.bindings;
    let focused_terminal = crate::terminal_ui::focused(ctx);
    let focused_text = ctx.text_edit_focused();
    let mut hits = Vec::new();
    let mut cancelled = false;
    let switching = app.browsers.switch_tab_index(&key).is_some();
    let modifiers = ctx.input_mut(|input| {
        input.events.retain(|event| {
            let egui::Event::Key { key, pressed: true, repeat, modifiers, .. } = event else { return true };
            if switching && *key == egui::Key::Escape {
                cancelled = true;
                return false;
            }
            let chord = crate::commander::chord_of(*key, *modifiers);
            if bindings.resolve(&chord) != Some(CycleFullscreenTabs)
                || (focused_terminal && !bindings.works_in_terminal(CycleFullscreenTabs))
                || (focused_text && !focused_terminal && !chord.works_in_text()) {
                return true;
            }
            if !repeat { hits.push(chord); }
            false
        });
        input.modifiers
    });
    // It acts at the end of the pass, once its clicks have taken effect (`switch_apply`).
    app.preview_ui.switch_input = Some(SwitchInput { hits, cancelled, modifiers });
}

/// The tab switcher's keys of one pass (its target is found when it acts: `switch_apply`).
struct SwitchInput {
    hits: Vec<hird_core::keys::Chord>,
    cancelled: bool,
    modifiers: egui::Modifiers,
}

/// The tab switcher acts on what it took this pass — or stands down, when a dialog owns the
/// input by its end (`owned`: one a click opened or brought on screen).
pub(crate) fn switch_apply(app: &mut HirdApp, ctx: &egui::Context, owned: bool) {
    let Some(SwitchInput { hits, cancelled, modifiers }) = app.preview_ui.switch_input.take() else { return };
    // The target as it is now — after this pass's clicks (one may have selected another
    // thread) — never the one when the keys were taken.
    let key = switch_target(app, ctx).filter(|_| !owned);
    app.browsers.retain_tab_switch(key.as_ref());
    let Some(key) = key else {
        app.preview_ui.switch_hold = None;
        return;
    };
    if cancelled {
        app.browsers.finish_tab_switch(&key, false);
        app.preview_ui.switch_hold = None;
        return;
    }
    for chord in hits {
        app.browsers.cycle_tab(&key);
        app.preview_ui.switch_hold = Some(chord);
    }
    let held = app.preview_ui.switch_hold.as_ref().is_some_and(|chord| {
        (chord.ctrl || chord.shift || chord.alt)
            && (!chord.ctrl || modifiers.ctrl || modifiers.command)
            && (!chord.shift || modifiers.shift)
            && (!chord.alt || modifiers.alt)
    });
    if !held {
        app.browsers.finish_tab_switch(&key, true);
        app.preview_ui.switch_hold = None;
    }
}

fn tab_switch_overlay(ctx: &egui::Context, app: &HirdApp, key: &ThreadKey) {
    let Some(selected) = app.browsers.switch_tab_index(key) else { return };
    let area = &app.browsers.areas[key];
    let titles = std::iter::once("Chat".to_owned()).chain(area.tabs.iter().map(|tab| tab_info(app, area, tab).title));
    let shown = egui::Area::new(egui::Id::unique("full-screen-tab-switcher"))
        .order(egui::Order::Foreground)
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_width(340.0);
                egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                    for (index, title) in titles.enumerate() {
                        let row = egui::Frame::NONE.fill(if index == selected { app.p.selected } else { egui::Color32::TRANSPARENT })
                            .corner_radius(4).inner_margin(egui::Margin::symmetric(10, 6)).show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.add(egui::Label::new(title).truncate());
                            });
                        if index == selected { row.response.scroll_to_me(None); }
                    }
                });
            });
        });
    crate::anchors::surface(ctx, shown.response.layer_id, "pane.tab-switcher", "pane", shown.response.rect, crate::anchors::OverlayPolicy::Transient);
}

/// Decide which surfaces are present before routing keys or testing modal ownership.
pub(crate) fn fit_window(ctx: &egui::Context, app: &mut HirdApp, window_width: f32) {
    let one_view = hird_core::shell_layout::one_view(window_width);
    app.browsers.one_view = one_view;
    let Some(key) = app.client.state.selected_thread().cloned().filter(|_| !app.ui.settings) else { return };
    if !app.browsers.areas.contains_key(&key) {
        app.preview_ui.split_bounds = None;
    }
    if let Some((_, chat, pane)) = app.preview_ui.split_bounds.as_ref().filter(|(thread, _, _)| thread == &key)
        && !egui::Popup::is_any_open(ctx)
        && app.ui.commander.is_none() && app.ui.sidebar_drawer.is_none()
    {
        let focused = ctx.memory(|m| m.focused());
        let panel_focus = app.browsers.terms.panel(&key).filter(|panel| panel.open && !panel.tabs.is_empty())
            .map(|panel| panel.active).filter(|session| focused == Some(crate::terminal_ui::widget_id(*session)));
        let at = ctx.input(|i| {
            i.events.iter().find_map(|event| match event {
                egui::Event::PointerButton { pos, pressed: true, .. } => Some(*pos),
                _ => None,
            })
        }).or_else(|| focused.and_then(|id| ctx.read_response(id)).map(|response| response.rect.center()));
        let view = if let Some(session) = panel_focus {
            Some(ViewFocus::TerminalPanel(session))
        } else if at.is_some_and(|pos| pane.contains(pos)) {
            Some(ViewFocus::Pane)
        } else if at.is_some_and(|pos| chat.contains(pos)) {
            Some(ViewFocus::Conversation)
        } else {
            None
        };
        if let Some(view) = view {
            app.preview_ui.split_focus.insert(key.clone(), view);
        }
    } else if let Some(panel) = app.browsers.terms.panel(&key).filter(|panel| panel.open)
        && !app.browsers.areas.get(&key).is_some_and(|area| area.one_view)
        && ctx.memory(|m| m.has_focus(crate::terminal_ui::widget_id(panel.active)))
    {
        app.preview_ui.split_focus.insert(key.clone(), ViewFocus::TerminalPanel(panel.active));
    }
    let previous = app.preview_ui.split_focus.get(&key).copied().unwrap_or_default();
    app.browsers.fit_window(&key, one_view, previous);
}

/// What of the selected thread's panes is drawn this pass — the one rule [`layout`] and
/// `thread::show` lay them out by, asked again by the painters of the panes' own dialogs and
/// by the keyboard gate (`crate::app::Modal`), so the gate owns the input exactly when one of
/// those dialogs paints.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct OnScreen {
    /// The side pane's active tab (its id and whether it is a page or a terminal), unless a
    /// full-screen chat covers the pane.
    pub tab: Option<(u64, Option<u64>)>,
    /// The terminal panel's active session, when the thread body (and the panel) is drawn.
    pub panel: Option<u64>,
}

pub(crate) fn on_screen(app: &HirdApp) -> OnScreen {
    if app.surface() != crate::app::Surface::Shell {
        return OnScreen::default();
    }
    let hird_core::state::Selection::Thread(key) = &app.client.state.selection else {
        let panel = crate::commander::selected_terminal_key(app)
            .and_then(|key| app.browsers.terms.panel(&key))
            .filter(|p| p.open && !p.tabs.is_empty()).map(|p| p.active);
        return OnScreen { tab: None, panel };
    };
    let area = app.browsers.areas.get(key);
    // The pane: not while the chat is shown full screen over it.
    let tab = area.filter(|a| !(a.tabs_full_screen() && a.chat)).and_then(|a| a.tabs.iter().find(|t| t.id == a.active)).map(|t| {
        let terminal = if let TabKind::Terminal(sid) = t.kind { Some(sid) } else { None };
        (t.id, terminal)
    });
    // The thread body (with the panel under the composer): no pane, or a pane beside the chat,
    // or the chat full screen — not a full-screen pane.
    let body = area.is_none_or(|a| !a.tabs_full_screen() || a.chat);
    let panel = (body && !app.browsers.one_view).then(|| app.browsers.terms.panel(key).filter(|p| p.open && !p.tabs.is_empty()).map(|p| p.active)).flatten();
    OnScreen { tab, panel }
}

/// Whether terminal `session` is drawn this pass ([`on_screen`]).
pub(crate) fn terminal_on_screen(app: &HirdApp, session: u64) -> bool {
    let s = on_screen(app);
    s.panel == Some(session) || s.tab.is_some_and(|(_, t)| t == Some(session))
}

/// Whether the page of tab `id` is drawn this pass ([`on_screen`]).
#[cfg_attr(not(feature = "preview"), allow(dead_code, reason = "the page painter is the preview feature's"))]
pub(crate) fn page_on_screen(app: &HirdApp, id: u64) -> bool {
    on_screen(app).tab.is_some_and(|(t, terminal)| t == id && terminal.is_none())
}

/// Draw the side pane and return the chat rectangle: the left of the split, the area under
/// the strip when the full-screen **Chat** tab is shown, or None when another tab fills it.
pub(crate) fn layout(ui: &mut egui::Ui, app: &mut HirdApp, map: &AttentionMap, key: &ThreadKey, split_at: Option<f32>, pane_bottom: Option<f32>) -> Option<egui::Rect> {
    let full = ui.available_rect_before_wrap();
    let Some(area) = app.browsers.areas.get_mut(key) else {
        app.preview_ui.split_bounds = None;
        return Some(full);
    };
    let full_screen = area.tabs_full_screen();
    let (mut pane, chat) = if full_screen {
        (full, None)
    } else {
        let x = split_at.unwrap_or_else(|| {
            match hird_core::shell_layout::chat_split(full.width(), area.ratio, false) {
                hird_core::shell_layout::ChatSplit::Split { chat, .. } => full.left() + chat,
                hird_core::shell_layout::ChatSplit::Tabs => full.center().x,
            }
        });
        let divider = egui::Rect::from_center_size(
            egui::pos2(x, full.center().y),
            egui::vec2(6., full.height()),
        );
        let drag = ui
            .interact(
                divider,
                ui.scope_id().with(("browser-divider", key)),
                egui::Sense::drag(),
            )
            .on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
        if drag.dragged()
            && let Some(pos) = drag.interact_pointer_pos()
        {
            area.ratio = ((pos.x - full.left()) / full.width().max(1.)).clamp(0.15, 0.85);
        }
        let mut page = full;
        page.min = egui::pos2(x, ui.max_rect().top() + text::CAPTION.line);
        let mut chat = full;
        chat.max.x = x;
        (page, Some(chat))
    };
    if let Some(bottom) = pane_bottom {
        pane.max.y = pane.bottom().min(bottom);
    }
    app.preview_ui.split_bounds = chat.map(|chat| (key.clone(), chat, pane));
    let strip = egui::Rect::from_min_size(pane.min, egui::vec2(pane.width(), STRIP_H));
    ui.scope_builder(
        egui::UiBuilder::new().id_salt(("preview", key)).max_rect(strip),
        |ui| {
            ui.set_clip_rect(strip.expand2(egui::vec2(0., 1.)));
            strip_ui(ui, app, map, key, strip);
        },
    );
    let Some(area) = app.browsers.areas.get(key) else {
        // The last tab was closed: the chat takes the whole width again.
        ui.ctx().request_repaint();
        return Some(full);
    };
    if area.tabs_full_screen() != full_screen {
        ui.ctx().request_repaint();
    }
    let below = egui::Rect::from_min_max(egui::pos2(pane.left(), strip.bottom()), pane.max);
    crate::anchors::region(ui.ctx(), "pane", if area.tabs_full_screen() && area.chat { strip } else { pane });
    tab_switch_overlay(ui.ctx(), app, key);
    if area.tabs_full_screen() && area.chat {
        return Some(below);
    }
    ui.scope_builder(
        egui::UiBuilder::new().id_salt(("preview-content", key)).max_rect(below),
        |ui| {
            ui.set_clip_rect(below);
            ui.painter().rect_filled(below, 0., app.p.bg);
            draw(ui, app, key);
        },
    );
    chat
}

pub(crate) use pane_view::TabId as Entry;

/// The git mark of a worktree path from the loaded tree, if its folder is loaded.
fn git_status(tree: &crate::file_pane::FileTree, path: &str) -> Option<GitFileStatus> {
    let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
    tree.folders
        .get(dir)?
        .entries
        .iter()
        .find(|e| e.name == name)?
        .git
        .clone()
}

pub(crate) fn git_color(p: &Palette, g: &GitFileStatus) -> egui::Color32 {
    match g {
        GitFileStatus::Added | GitFileStatus::Untracked => p.git_added,
        GitFileStatus::Deleted | GitFileStatus::Conflict => p.git_deleted,
        _ => p.git_modified,
    }
}

fn tab_info(app: &HirdApp, area: &crate::preview_controller::BrowserArea, tab: &crate::preview_controller::BrowserTab) -> TabView {
    if let TabKind::Terminal(sid) = tab.kind {
        return terminal_info(app, Entry::Tab(tab.id), sid);
    }
    let title = if !tab.title.is_empty() {
        tab.title.clone()
    } else if !tab.display_address().is_empty() {
        tab.display_address().to_owned()
    } else {
        pane_view::NEW_TAB.to_owned()
    };
    let tooltip = tab.kind.path().map(str::to_owned)
        .or_else(|| (!tab.display_address().is_empty()).then(|| format!("{title}\n{}", tab.display_address())))
        .unwrap_or_else(|| title.clone());
    let glyph = match &tab.kind {
        _ if tab.loading => TabGlyph::Loading,
        TabKind::Browser if tab.artifact_name().is_some() => TabGlyph::File,
        TabKind::Browser => TabGlyph::Browser,
        TabKind::Files => TabGlyph::Folder,
        TabKind::Plan | TabKind::Markdown | TabKind::Btw(_) => TabGlyph::File,
        TabKind::File(_) => TabGlyph::File,
        TabKind::Diff(path) => TabGlyph::Diff(git_status(&area.tree, path).unwrap_or(GitFileStatus::Modified)),
        TabKind::Terminal(_) => TabGlyph::Terminal,
        TabKind::TargetBrowser(_) => TabGlyph::Browser,
    };
    TabView { id: Entry::Tab(tab.id), title, tooltip, glyph, agent: tab.agent.clone(), unseen: false, bell: false, renamable: false }
}

/// A terminal session's tab: the program's title or the shell's name; the folder on hover.
pub(crate) fn terminal_info(app: &HirdApp, id: Entry, sid: u64) -> TabView {
    let now = std::time::Instant::now();
    let (title, tooltip, unseen, bell) = match app.browsers.terms.get(sid) {
        Some(s) => {
            let title = s.title();
            let state = match &s.state {
                crate::terminal::SessionState::Exited(code) => Some(pane_view::TerminalStatus::Exited(*code)),
                crate::terminal::SessionState::Failed(error) => Some(pane_view::TerminalStatus::Failed(error.clone())),
                crate::terminal::SessionState::Reconnecting => Some(pane_view::TerminalStatus::Reconnecting),
                _ => None,
            };
            let tip = pane_view::terminal_tooltip(&title, &s.shell_name(), &s.cwd, state.as_ref());
            (title, tip, s.unseen, s.bell(now))
        }
        None => (pane_view::TERMINAL.to_owned(), pane_view::TERMINAL.to_owned(), false, false),
    };
    TabView { id, title, tooltip, glyph: TabGlyph::Terminal, agent: None, unseen, bell, renamable: true }
}

fn draw_tab_glyph(painter: &egui::Painter, c: egui::Pos2, tab: &TabView, ink: egui::Color32, p: &Palette, favicon: Option<egui::TextureId>) {
    let code = match &tab.glyph {
        TabGlyph::Provider(kind) => {
            crate::agents_ui::harness_mark(painter, c, row::ICON, kind.as_deref(), None, false, p);
            return;
        }
        TabGlyph::Browser if favicon.is_some() => {
            painter.image(
                favicon.unwrap(),
                egui::Rect::from_center_size(c, egui::Vec2::splat(row::ICON)),
                egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1., 1.)),
                egui::Color32::WHITE,
            );
            return;
        }
        TabGlyph::Browser => icon::GLOBE,
        TabGlyph::Loading => {
            icons::spinner(painter, c, row::ICON, ink);
            return;
        }
        TabGlyph::Folder => icon::FOLDER,
        TabGlyph::File => icon::FILE,
        TabGlyph::Diff(status) => {
            painter.text(c, egui::Align2::CENTER_CENTER, status.as_str(), ux::font(text::ROW_TITLE), git_color(p, status));
            return;
        }
        TabGlyph::Terminal => icon::TERMINAL,
    };
    ux::glyph(painter, c, row::ICON, code, ink);
}

/// The Chat tab's corner mark: the sidebar's attention marks (needs you, running, new).
fn chat_mark(painter: &egui::Painter, c: egui::Pos2, app: &HirdApp, map: &AttentionMap, key: &ThreadKey, under: egui::Color32) {
    let p = &app.p;
    let d = hird_core::attention::display(&app.client.state, map, key);
    painter.circle_filled(c, 5.5, under);
    match d.mark {
        hird_core::attention::Mark::NeedsYou | hird_core::attention::Mark::Paused => icons::mark(painter, c, 10., d.mark, p),
        hird_core::attention::Mark::Running => icons::thread_mark(painter, c, 10., &d, p),
        _ => {
            painter.circle_filled(c, 3.5, p.unseen);
        }
    }
}

/// The shared choices for the caption and tab-strip add buttons.
pub(crate) fn pane_menu(ui: &mut egui::Ui, app: &mut HirdApp, key: Option<&ThreadKey>, trigger: egui::Id) -> Option<pane_view::PaneChoice> {
    let p = app.p;
    let host = key.and_then(|key| app.client.browser_host(key)).cloned();
    let browser = app.browsers.reason(&app.client, key).or_else(|| {
        host.as_ref().filter(|host| !host.here).map(|_| pane_view::SWITCH_BROWSER_PC.into())
    });
    let files = match key {
        Some(k) if crate::file_pane::supported(&app.client, k) => None,
        Some(_) => Some(pane_view::FILES_UNAVAILABLE.to_owned()),
        None => Some(pane_view::OPEN_THREAD_FIRST.to_owned()),
    };
    let terminal = match key {
        Some(k) => crate::terminal::unavailable(&app.client, k),
        None => Some(pane_view::OPEN_THREAD_FIRST.to_owned()),
    };
    let shells = match (key, &terminal) {
        (Some(k), None) => match app.browsers.terms.shells(&mut app.client, &k.target) {
            crate::terminal::Shells::Ready(list) => list.as_slice(),
            _ => &[],
        },
        _ => &[],
    };
    let shells = shells.to_vec();
    let target = key.and_then(|k| target_pane(app, k));
    let shells = shells.as_slice();
    let rows = pane_view::add_pane_rows(browser, files, terminal, host.as_ref(), shells, target.as_ref());
    let mut entries: Vec<_> = rows.iter().map(|row| match row {
        pane_view::AddPaneRow::Heading { id, label } => ux_side::Entry::Section { id: id.clone(), label: label.clone() },
        pane_view::AddPaneRow::Item { id, label, reason, .. } => ux_side::Entry::Item(ux_side::MenuRow {
            disabled: reason.is_some(), reason: reason.clone(), ..ux_side::MenuRow::new(label).id(id)
        }),
    }).collect();
    entries.push(ux_side::Entry::Scope("pane.add".into()));
    let index = ux_side::menu_list(ui, &p, trigger.with("list"), &entries, pane::MENU_W, trigger)?;
    let pane_view::AddPaneRow::Item { choice, .. } = rows.get(index)? else { return None };
    Some(choice.clone())
}

/// The browser on the thread's machine for the + menu, when its `hirdd` can reach it (P638).
pub(crate) fn target_pane(app: &mut HirdApp, key: &ThreadKey) -> Option<pane_view::TargetPane> {
    if !app.client.target_browser_supported(&key.target) {
        return None;
    }
    app.client.target_browser_refresh(&key.target);
    app.client.target_browser_thread(key);
    target_menu(&app.client, key)
}

pub(crate) fn target_menu(client: &hird_core::client::Client, key: &ThreadKey) -> Option<pane_view::TargetPane> {
    if !client.target_browser_supported(&key.target) { return None; }
    let machine = client.state.target_name(&key.target);
    let tb = &client.state.target_browser;
    let thread = tb.threads.get(key);
    Some(pane_view::TargetPane {
        machine, profiles: tb.paired(&key.target),
        using: thread.and_then(|s| s.pairing.clone()),
        serves_agents: thread.is_some_and(|s| s.serves_agents == Some(true)),
    })
}

/// The "Open in …" rows for a link in `key`'s transcript (P747). `default` when the device
/// can hand a link to its default browser.
pub(crate) fn link_open_rows(app: &mut HirdApp, key: &ThreadKey, url: &str, default: bool) -> Vec<hird_core::link_open::LinkOpenRow> {
    if !hird_core::link_open::openable(url) {
        return Vec::new();
    }
    let target = target_pane(app, key);
    let here = app.browsers.reason(&app.client, Some(key)).is_none()
        && app.client.browser_host(key).is_none_or(|h| h.here);
    hird_core::link_open::link_open_rows(url, target.as_ref(), here, default)
}

/// Open a transcript link where the user chose (P747): the user's own action, so no agent grant
/// (P680) is involved. A profile's tab opens as the thread's target tab, shown in its pane.
pub(crate) fn open_link_in(app: &mut HirdApp, key: &ThreadKey, url: &str, choice: hird_core::link_open::LinkOpenChoice) {
    use hird_core::link_open::LinkOpenChoice;
    if !hird_core::link_open::openable(url) {
        return;
    }
    app.client.browser_interaction(Some(key));
    match choice {
        LinkOpenChoice::Default => app.apply(vec![crate::app::Action::OpenUrl(url.to_owned())]),
        LinkOpenChoice::Here => {
            let opened = app.browsers.new_tab(&app.client, key).and_then(|id| {
                app.browsers.navigate(&mut app.client, key, id, url).inspect_err(|_| app.browsers.close(key, id))
            });
            if let Err(e) = opened {
                app.browsers.notice = Some(e);
            }
        }
        LinkOpenChoice::Profile(pairing) => {
            let Some(p) = app.client.state.target_browser.paired(&key.target).into_iter().find(|p| p.pairing == pairing) else {
                app.browsers.notice = Some(target::NOT_CONNECTED.to_owned());
                return;
            };
            if !p.connected && p.can_open {
                app.client.target_browser_open_profile(&key.target, &p.browser, &p.dir);
            }
            if app.client.state.target_browser.threads.get(key).and_then(|s| s.pairing.as_deref()) != Some(pairing.as_str()) {
                app.client.target_browser_use(key, Some(&pairing));
            }
            app.browsers.target_new_tab(key);
            app.browsers.pending_links.retain(|l| &l.key != key);
            app.browsers.pending_links.push(crate::preview_controller::PendingLink {
                key: key.clone(), pairing, url: url.to_owned(), since: std::time::Instant::now(),
            });
            pump_links(app, std::time::Instant::now());
        }
    }
}

/// Send each waiting link once its thread uses the chosen profile and that profile is
/// connected; drop it when the user chose another or after [`LINK_WAIT`](crate::preview_controller::LINK_WAIT).
/// Returns when to look again.
pub(crate) fn pump_links(app: &mut HirdApp, now: std::time::Instant) -> Option<std::time::Duration> {
    let mut next = None;
    for link in std::mem::take(&mut app.browsers.pending_links) {
        let using = app.client.state.target_browser.threads.get(&link.key).and_then(|s| s.pairing.clone());
        let connected = app.client.state.target_browser.paired(&link.key.target).iter().any(|p| p.pairing == link.pairing && p.connected);
        if using.as_deref() == Some(link.pairing.as_str()) && connected {
            app.client.target_tab_open(&link.key, &link.url);
        } else if using.as_ref().is_some_and(|u| u != &link.pairing) {
            // The user chose another profile meanwhile.
        } else if now.duration_since(link.since) >= crate::preview_controller::LINK_WAIT {
            app.browsers.notice = Some(target::NOT_CONNECTED.to_owned());
        } else {
            next = Some(std::time::Duration::from_millis(500));
            app.browsers.pending_links.push(link);
        }
    }
    next
}

/// Act on the + menu's choice for a thread.
pub(crate) fn add_pane_tab(app: &mut HirdApp, key: &ThreadKey, choice: pane_view::PaneChoice) {
    use pane_view::PaneChoice;
    if let PaneChoice::Host(device) = choice {
        app.client.select_browser_host(key, device);
        return;
    }
    match &choice {
        PaneChoice::TargetBrowser(pairing) => {
            let profile = app.client.state.target_browser.paired(&key.target).into_iter().find(|p| &p.pairing == pairing);
            if let Some(p) = profile.as_ref().filter(|p| !p.connected && p.can_open) {
                app.client.target_browser_open_profile(&key.target, &p.browser, &p.dir);
            }
            if app.client.state.target_browser.threads.get(key).and_then(|s| s.pairing.as_deref()) != Some(pairing.as_str()) {
                app.client.target_browser_use(key, Some(pairing));
            }
            app.preview_ui.focus_address = Some(app.browsers.target_new_tab(key));
            return;
        }
        PaneChoice::TargetBrowserStop => {
            app.client.target_browser_use(key, None);
            return;
        }
        PaneChoice::TargetBrowserPair => {
            app.ui.settings = true;
            app.ui.settings_page = hird_core::settings::Page::Browsers;
            return;
        }
        _ => {}
    }
    app.client.browser_interaction(Some(key));
    match choice {
        PaneChoice::Files => {
            let _ = app.browsers.open_file_tab(&mut app.client, key, TabKind::Files, false);
        }
        PaneChoice::Browser => app.preview_ui.focus_address = app.browsers.new_tab(&app.client, key).ok(),
        PaneChoice::Terminal(shell) => {
            if let Err(e) = app.browsers.open_terminal(&app.client, key, shell) {
                app.browsers.notice = Some(e);
            }
        }
        PaneChoice::Host(_) | PaneChoice::TargetBrowser(_) | PaneChoice::TargetBrowserStop | PaneChoice::TargetBrowserPair => unreachable!(),
    }
}

enum StripAction {
    Select(Entry),
    Close(u64),
    Add(pane_view::PaneChoice),
    FullScreen(bool),
}

/// The tab strip: equal-width tabs that shrink together and then scroll, + after the last
/// tab, Full screen / Restore at the right end (docs/12-files.md#tab-strip).
fn strip_ui(ui: &mut egui::Ui, app: &mut HirdApp, map: &AttentionMap, key: &ThreadKey, strip: egui::Rect) {
    let p = app.p;
    let Some(area) = app.browsers.areas.get(key) else {
        return;
    };
    let full = area.tabs_full_screen();
    let mut infos = Vec::new();
    if full {
        let title = if area.one_view {
            pane_view::CONVERSATION.to_owned()
        } else {
            app.client.state.summary(key).map(|s| s.title.clone()).filter(|t| !t.is_empty())
                .unwrap_or_else(|| pane_view::CHAT.to_owned())
        };
        let kind = app.client.state.provider_of(key).map(|d| d.kind.as_str().to_owned());
        let tooltip = if area.one_view {
            if map.of(key).is_some() { format!("{title} · Needs you") } else { title.clone() }
        } else {
            format!("{title}\nThe chat")
        };
        infos.push(TabView { id: Entry::Chat, tooltip, title, glyph: TabGlyph::Provider(kind), agent: None, unseen: false, bell: false, renamable: false });
    }
    infos.extend(area.tabs.iter().map(|t| tab_info(app, area, t)));
    let current = if full && area.chat { Entry::Chat } else { Entry::Tab(area.active) };
    let marked = full && app.browsers.chat_marked(&app.client, map, key);
    let right = [(
        if full { Tool::RestoreSplit } else { Tool::FullScreen },
        area.fitted_tabs.then_some(hird_core::pane_view::SPLIT_NEEDS_ROOM),
        !area.fitted_tabs,
    )];
    let view = TabStripView { scope: TabScope::Pane, tabs: infos, active: current };
    let favicon = |id| {
        #[cfg(feature = "preview")]
        { app.preview_ui.favicons.get(&id).map(egui::TextureHandle::id) }
        #[cfg(not(feature = "preview"))]
        { let _ = id; None }
    };
    // A terminal tab being renamed in place (P343): its entry here, and the edit itself.
    let terminal_tabs: Vec<(u64, u64)> = area.tabs.iter().filter_map(|t| if let TabKind::Terminal(s) = t.kind { Some((t.id, s)) } else { None }).collect();
    let mut renaming = app.browsers.terms.renaming.take();
    let rename_entry = renaming.as_ref().and_then(|r| terminal_tabs.iter().find(|(_, s)| *s == r.session)).map(|(t, _)| Entry::Tab(*t));
    let chat_mark_fn = |painter: &egui::Painter, c: egui::Pos2, under: egui::Color32| chat_mark(painter, c, app, map, key, under);
    let out = tab_strip(
        ui,
        &p,
        strip,
        &view,
        marked.then_some(&chat_mark_fn as &dyn Fn(&egui::Painter, egui::Pos2, egui::Color32)),
        &right,
        Tool::NewTab,
        &favicon,
        rename_entry.zip(renaming.as_mut()),
    );
    app.browsers.terms.renaming = renaming;
    let session_of = |e: Entry| match e {
        Entry::Tab(t) => terminal_tabs.iter().find(|(tab, _)| *tab == t).map(|(_, s)| *s),
        Entry::Chat => None,
    };
    if let Some(sid) = out.rename.and_then(session_of) {
        app.browsers.terms.begin_rename(sid);
    }
    match out.rename_done {
        Some(true) => app.browsers.terms.commit_rename(&mut app.client),
        Some(false) => app.browsers.terms.cancel_rename(),
        None => {}
    }
    if let Some((Entry::Tab(tab), resp)) = &out.context {
        if let Some(sid) = session_of(Entry::Tab(*tab)) {
            match terminal_tab_menu(ui, &p, resp, None) {
                Some(pane_view::TerminalTabChoice::Rename) => app.browsers.terms.begin_rename(sid),
                Some(pane_view::TerminalTabChoice::Close) => app.browsers.close(key, *tab),
                _ => {}
            }
        } else {
            let menu = ux_side::popup(egui::Popup::context_menu(resp));
            ux_side::placed(menu, ux_side::menu_anchor(ui.ctx(), resp.rect)).show_surface("pane", |ui| {
                let rows = [
                    ux_side::Entry::Item(ux_side::MenuRow::new(pane_view::CLOSE_TAB).id(pane_view::PANE_TAB_CLOSE)),
                    ux_side::Entry::Scope("pane.tab".into()),
                ];
                if ux_side::menu_body(ui, &p, resp.id.with("list"), &rows, pane::MENU_W, resp.id) == Some(0) {
                    app.browsers.close(key, *tab);
                }
            });
        }
    }
    let mut action = None;
    if out.right == Some(0) {
        action = Some(StripAction::FullScreen(!full));
    }
    if let Some(id) = out.close {
        action = Some(StripAction::Close(id));
    } else if let Some(e) = out.select {
        action = Some(StripAction::Select(e));
    }
    let force_add = ux_side::forced(Tool::NewTab.view().0).open;
    let add_popup = if force_add {
        egui::Popup::from_response(&out.plus).open(true).kind(egui::PopupKind::Menu)
    } else {
        egui::Popup::menu(&out.plus)
    };
    if let Some(Some(choice)) = ux_side::placed(widgets::menu_popup(add_popup, &p), out.plus.rect)
        .show_surface("pane", |ui| pane_menu(ui, app, Some(key), out.plus.id))
        .map(|r| r.inner)
    {
        action = Some(StripAction::Add(choice));
    }

    let Some(action) = action else { return };
    match action {
        StripAction::Select(Entry::Chat) => app.browsers.select_chat(key),
        StripAction::Select(Entry::Tab(id)) => app.browsers.select(key, id),
        StripAction::Close(id) => app.browsers.close(key, id),
        StripAction::FullScreen(on) => app.browsers.set_full_screen(key, on),
        StripAction::Add(choice) => add_pane_tab(app, key, choice),
    }
    ui.ctx().request_repaint();
}

pub(crate) fn terminal_tab_menu(
    ui: &Ui,
    p: &Palette,
    resp: &egui::Response,
    shells: Option<&[hird_protocol::TerminalShell]>,
) -> Option<pane_view::TerminalTabChoice> {
    let popup = ux_side::popup(egui::Popup::context_menu(resp));
    ux_side::placed(popup, ux_side::menu_anchor(ui.ctx(), resp.rect)).show_surface("pane", |ui| {
        let rows = pane_view::terminal_tab_rows(shells);
        let mut entries: Vec<_> = rows.iter().map(|row| match row {
            pane_view::TerminalTabRow::Heading { label } => ux_side::Entry::Header(label.clone()),
            pane_view::TerminalTabRow::Choice { id, label, detail, .. } => ux_side::Entry::Item(ux_side::MenuRow {
                trailing: detail.clone(), shortcut: detail.clone(), ..ux_side::MenuRow::new(label).id(id)
            }),
        }).collect();
        entries.push(ux_side::Entry::Scope("terminal.tab".into()));
        let i = ux_side::menu_body(ui, p, resp.id.with("list"), &entries, pane::MENU_W, resp.id)?;
        match &rows[i] {
            pane_view::TerminalTabRow::Choice { choice, .. } => Some(choice.clone()),
            _ => None,
        }
    }).and_then(|shown| shown.inner)
}

/// The Chat tab's attention mark painter.
pub(crate) type ChatMark<'a> = &'a dyn Fn(&egui::Painter, egui::Pos2, egui::Color32);

pub(crate) type StripButton<'a> = (Tool, Option<&'a str>, bool);

/// What happened on a tab strip this frame.
pub(crate) struct StripOut {
    pub(crate) select: Option<Entry>,
    pub(crate) close: Option<u64>,
    /// A right-end button was clicked (its index).
    pub(crate) right: Option<usize>,
    /// A tab was right-clicked: its entry and response (for a context menu).
    pub(crate) context: Option<(Entry, egui::Response)>,
    /// The **+** button, for its menu or action.
    pub(crate) plus: egui::Response,
    /// Double click or F2 on a tab: rename it in place (P343).
    pub(crate) rename: Option<Entry>,
    /// The in-place rename ended: kept (Enter) or cancelled (Esc, click away).
    pub(crate) rename_done: Option<bool>,
}

/// One of the pane's icon controls, with the same action metadata on both desktops.
pub(crate) fn pane_tool(ui: &mut egui::Ui, p: &Palette, tool: Tool, enabled: bool) -> egui::Response {
    let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat(row::ICON_HIT), egui::Sense::hover());
    tool_at(ui, p, rect, tool, None, enabled)
}

pub(crate) fn tool_at(ui: &Ui, p: &Palette, rect: egui::Rect, tool: Tool, tip: Option<&str>, enabled: bool) -> egui::Response {
    let (anchor, label, glyph) = tool.view();
    let sense = if enabled { egui::Sense::click() } else { egui::Sense::hover() };
    let resp = crate::ux::interact(ui, rect, ui.scope_id().with(anchor), sense);
    let mut state = ux::interaction(&resp);
    state.disabled = !enabled;
    state.focused &= ux_side::last_input_was_key(ui.ctx());
    if matches!(tool, Tool::NewTab | Tool::BrowserMore) {
        state.open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&resp));
    }
    let state = ux_side::or(state, ux_side::forced(anchor));
    let painted = ux_side::icon_action(ui.painter(), p, rect, state, glyph);
    ux_side::record_visible(ui, anchor, painted);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
    match (tip, tool.shortcut()) {
        (None, Some(shortcut)) => resp.on_hover_text(format!("{label} ({shortcut})")),
        _ => resp.on_hover_text(tip.unwrap_or(label)),
    }
}

fn tab_focus(ui: &Ui, tabs: &[TabView], renaming: bool) -> Option<usize> {
    if renaming || egui::Popup::is_any_open(ui.ctx()) {
        return None;
    }
    let scope = ui.scope_id();
    let current = tabs.iter().position(|tab| {
        let id = scope.with(("tab", tab.id));
        ui.memory(|m| m.has_focus(id) || m.has_focus(id.with("close")))
    })?;
    let next = ui.input_mut(|input| {
        let mut take = |key| input.consume_key(egui::Modifiers::NONE, key);
        Some(if take(egui::Key::ArrowLeft) {
            current.checked_sub(1).unwrap_or(tabs.len() - 1)
        } else if take(egui::Key::ArrowRight) {
            (current + 1) % tabs.len()
        } else if take(egui::Key::Home) {
            0
        } else if take(egui::Key::End) {
            tabs.len() - 1
        } else {
            return None;
        })
    });
    if let Some(next) = next {
        ui.memory_mut(|m| {
            m.move_focus(egui::FocusDirection::None);
            m.request_focus(scope.with(("tab", tabs[next].id)));
        });
    }
    Some(next.unwrap_or(current))
}

#[derive(Clone, Copy, Default)]
struct StripScroll {
    offset: f32,
    selected: Option<(Entry, f32, f32)>,
    focused: Option<usize>,
    viewport: f32,
}

/// Shared by the side pane and the terminal panel.
#[allow(clippy::too_many_arguments)]
pub(crate) fn tab_strip(
    ui: &mut egui::Ui,
    p: &Palette,
    strip: egui::Rect,
    view: &TabStripView,
    chat_mark: Option<ChatMark<'_>>,
    right: &[StripButton<'_>],
    plus_tool: Tool,
    favicon: &dyn Fn(u64) -> Option<egui::TextureId>,
    mut renaming: Option<(Entry, &mut crate::terminal::Rename)>,
) -> StripOut {
    let tabs = &view.tabs;
    let current = view.active;
    let prefix = view.scope.anchor();
    let scope = ui.scope_id();
    ui.painter().rect_filled(strip, 0., p.panel);
    ux_side::record_visible(ui, format!("{prefix}.strip"), crate::anchors::Anchor { visual: strip, hit: None, text: None });
    let mut out_select = None;
    let mut out_close = None;
    let mut out_right = None;
    let mut out_context = None;
    let mut out_rename = None;
    let mut out_rename_done = None;

    let mut right_edge = strip.right() - space::S;
    for (i, (tool, tip, enabled)) in right.iter().enumerate() {
        let rect = egui::Rect::from_center_size(
            egui::pos2(right_edge - row::ICON_HIT / 2., strip.center().y),
            egui::Vec2::splat(row::ICON_HIT),
        );
        if tool_at(ui, p, rect, *tool, *tip, *enabled).clicked() {
            out_right = Some(i);
        }
        right_edge = rect.left() - space::XS;
    }

    let left = strip.left() + space::S;
    let room = (right_edge - row::ICON_HIT - space::XS - left).max(0.);
    let natural_width = |tab: &TabView| {
        let title = ux_side::elided(ui, &tab.title, &ux::font(text::ROW_TITLE), p.text, f32::INFINITY);
        tab.natural_width(title.size().x.ceil())
    };
    // Conversation remains a visible return while the other tabs scroll.
    let pin_width = tabs.first().filter(|tab| tab.id == Entry::Chat && tab.title == pane_view::CONVERSATION)
        .map(natural_width).map(|width| width.clamp(pane::TAB_MIN, pane::TAB_MAX))
        .filter(|width| width + pane::TAB_MIN <= room).unwrap_or(0.0);
    let pinned_count = usize::from(pin_width > 0.0);
    let scroll_left = left + pin_width;
    let scroll_room = room - pin_width;
    let whole_tabs = hird_core::shell_layout::one_view(ui.ctx().content_rect().width()) && scroll_room >= pane::TAB_MIN;
    let active = tabs.iter().position(|tab| tab.id == current).filter(|index| *index >= pinned_count);
    let measured = active.map(|i| {
        let width = natural_width(&tabs[i]);
        (i - pinned_count, if whole_tabs { width.min(scroll_room) } else { width })
    });
    let widths = pane_view::tab_widths(scroll_room, tabs.len() - pinned_count, measured);
    let mut total = 0.;
    let starts: Vec<_> = widths.iter().map(|&w| {
        let x = total;
        total += w;
        x
    }).collect();
    let view_w = total.min(scroll_room);
    let tab_area = egui::Rect::from_min_size(egui::pos2(scroll_left, strip.top()), egui::vec2(view_w, STRIP_H));
    let pinned_area = tab_area.with_min_x(left).with_max_x(scroll_left);
    let state_id = scope.with("tab-scroll");
    let previous: StripScroll = ui.data(|d| d.get_temp(state_id)).unwrap_or_default();
    let mut offset = previous.offset;
    let max_off = (total - view_w).max(0.);
    let focused = tab_focus(ui, tabs, renaming.is_some());
    let now = ui.input(|input| input.time);
    let scroll_time = state_id.with("motion");
    let mut scrolling = false;
    if max_off > 0. && ui.rect_contains_pointer(tab_area) {
        let delta = ui.input(|input| input.smooth_scroll_delta);
        if delta != egui::Vec2::ZERO {
            offset -= delta.x + delta.y;
            scrolling = true;
            ui.input_mut(|input| input.smooth_scroll_delta = egui::Vec2::ZERO);
        }
    }
    let placement = |index: usize| index.checked_sub(pinned_count).map(|i| (starts[i], widths[i]));
    let selected = active.and_then(placement).map(|(start, width)| (current, start, width));
    let reveal = active.filter(|_| selected != previous.selected || view_w != previous.viewport)
        .or_else(|| focused.filter(|_| focused != previous.focused)).and_then(placement);
    if let Some((a, width)) = reveal {
        let b = a + width;
        if a < offset || width >= view_w {
            offset = a;
        } else if b > offset + view_w {
            offset = b - view_w;
        }
    }

    let scroll_anchor = view.scope.scroll_anchor();
    let forced_scroll = ux_side::forced(&scroll_anchor);
    let scroll_hit = tab_area.with_min_y(tab_area.bottom() - scroll::THUMB_DRAG);
    let thumb = (max_off > 0. && view_w > 0.).then(|| {
        ui.interact(scroll_hit, state_id.with("thumb"), egui::Sense::click_and_drag())
    });
    if let Some(thumb) = &thumb
        && (thumb.dragged() || thumb.clicked())
        && let Some(at) = thumb.interact_pointer_pos()
    {
        let len = (view_w * view_w / total).clamp(scroll::THUMB_MIN.min(view_w), view_w);
        offset = (at.x - tab_area.left() - len / 2.) / (view_w - len).max(1.) * max_off;
        scrolling = true;
    }
    if scrolling {
        ui.data_mut(|d| d.insert_temp(scroll_time, now));
    }
    offset = offset.clamp(0., max_off);
    ui.data_mut(|d| d.insert_temp(state_id, StripScroll { offset, selected, focused, viewport: view_w }));

    ui.scope_builder(egui::UiBuilder::new().max_rect(tab_area.with_min_x(left)), |ui| {
        let strip_clip = ui.clip_rect();
        for (i, tab) in tabs.iter().enumerate() {
            let (x, width, viewport) = placement(i).map_or((left, pin_width, pinned_area),
                |(start, width)| (scroll_left + start - offset, width, tab_area));
            ui.set_clip_rect(strip_clip.intersect(viewport));
            let rect = egui::Rect::from_min_size(egui::pos2(x, strip.center().y - row::ONE / 2.), egui::vec2(width, row::ONE));
            let full = viewport.expand(0.05).contains_rect(rect);
            if (whole_tabs && !full) || !rect.intersect(viewport).is_positive() {
                continue;
            }
            let anchor = tab.id.anchor(view.scope);
            let close_anchor = format!("{anchor}.close");
            let id = scope.with(("tab", tab.id));
            let close_rect = rect.with_min_x(rect.right() - row::ICON_HIT);
            let tab_forced = ux_side::forced(&anchor);
            let close_forced = ux_side::forced(&close_anchor);
            let selected = tab.id == current || tab_forced.selected;
            // Hover cannot turn a selection target into a close target. A clipped tab
            // reserves its entire visible hit for selection.
            let show_close = tab.closable() && tab.id == current && full
                && rect.width() > 2.0 * row::ICON_HIT;
            let title_hit = if show_close { rect.with_max_x(close_rect.left()) } else { rect };
            let title_hit = if rect.width() > viewport.width() { title_hit.intersect(viewport) } else { title_hit };
            let resp = crate::ux::interact(ui, title_hit, id, egui::Sense::click());
            resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, true, tab.id == current, &tab.title));
            #[cfg(feature = "desktop")]
            if tab.id == Entry::Chat && tab.title == pane_view::CONVERSATION {
                ui.ctx().accesskit_node_builder(resp.id, |node| {
                    node.set_description(&tab.tooltip);
                    node.set_live(egui::accesskit::Live::Polite);
                });
            }
            let close = show_close.then(|| crate::ux::interact(ui, close_rect, id.with("close"), egui::Sense::click()));
            if !viewport.contains_rect(rect)
                && (resp.gained_focus() || close.as_ref().is_some_and(egui::Response::gained_focus))
            {
                ui.ctx().request_discard("reveal the focused pane tab");
                ui.ctx().request_repaint();
            }
            let mut st = ux::interaction(&resp);
            st.selected = selected;
            st.focused &= ux_side::last_input_was_key(ui.ctx());
            st.hovered |= close.as_ref().is_some_and(egui::Response::contains_pointer);
            let st = ux_side::or(st, tab_forced);
            let editing = renaming.as_ref().is_some_and(|(entry, _)| *entry == tab.id);
            if close.as_ref().is_some_and(|r| r.clicked() || r.middle_clicked()) || (tab.closable() && resp.middle_clicked()) {
                if let Entry::Tab(tab_id) = tab.id {
                    out_close = Some(tab_id);
                    if resp.has_focus() || close.as_ref().is_some_and(egui::Response::has_focus) {
                        if let Some(next) = tabs.get(i + 1).or_else(|| i.checked_sub(1).and_then(|i| tabs.get(i))) {
                            ui.memory_mut(|m| m.request_focus(scope.with(("tab", next.id))));
                        }
                    }
                }
            } else if resp.clicked() && !editing {
                out_select = Some(tab.id);
            }
            if tab.closable() && !editing {
                let keyboard_menu = resp.has_focus() && ui.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, egui::Key::F10));
                if keyboard_menu {
                    ux_side::set_menu_anchor(ui.ctx(), resp.rect);
                    egui::Popup::open_id(ui.ctx(), egui::Popup::default_response_id(&resp));
                } else if resp.secondary_clicked() {
                    ux_side::set_menu_anchor(ui.ctx(), ux_side::opened_at(&resp));
                }
                if keyboard_menu || resp.secondary_clicked() || resp.context_menu_opened() {
                    out_context = Some((tab.id, resp.clone()));
                }
                if tab.renamable && (resp.double_clicked()
                    || (resp.has_focus() && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::F2))))
                {
                    out_rename = Some(tab.id);
                }
            }
            resp.on_hover_text(&tab.tooltip);

            ux::paint_tab_surface(ui.painter(), p, rect, st);
            let under = if st.selected { p.bg } else if st.hovered { p.hover } else { p.panel };
            if tab.bell {
                ui.painter().rect_filled(rect, radius::CONTROL, p.wash(p.needs));
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
            }
            let c = egui::pos2(rect.left() + row::PAD_X + row::SLOT / 2., rect.center().y);
            let ink = if st.selected { p.text } else { p.text2 };
            let image = match tab.id {
                Entry::Tab(id) => favicon(id),
                Entry::Chat => None,
            };
            draw_tab_glyph(ui.painter(), c, tab, ink, p, image);
            if tab.unseen && !st.selected {
                let dot = c + egui::vec2(row::SLOT / 2., -row::SLOT / 2.);
                ui.painter().circle_filled(dot, row::UNREAD_DOT / 2. + space::HAIR, under);
                ui.painter().circle_filled(dot, row::UNREAD_DOT / 2., p.unseen);
            }
            if let Some(kind) = &tab.agent {
                let corner = c + egui::Vec2::splat(row::SLOT / 2.);
                ui.painter().circle_filled(corner, text::CAPTION.size / 2., under);
                crate::agents_ui::harness_mark(ui.painter(), corner, text::CAPTION.size, Some(kind.as_str()).filter(|k| !k.is_empty()), None, false, p);
            }
            if tab.id == Entry::Chat && let Some(mark) = chat_mark {
                mark(ui.painter(), c + egui::vec2(row::SLOT / 2., -row::SLOT / 2.), under);
            }

            let title_left = rect.left() + row::PAD_X + row::SLOT + row::GAP;
            let text_end = if show_close { close_rect.left() - space::S } else { rect.right() - row::PAD_X };
            let title_rect = rect.with_min_x(title_left).with_max_x(text_end);
            let title_clip = if show_close { title_rect.with_max_x(text_end.min(close_rect.left())) } else { title_rect };
            let title = if let Some((_, rename)) = renaming.as_mut().filter(|(entry, _)| *entry == tab.id) {
                let edit_id = id.with("rename");
                let field = title_clip.expand2(egui::vec2(space::XS, 0.));
                let (done, text) = rename_tab(ui, p, field, edit_id, id, rename);
                out_rename_done = done;
                ux_side::record_visible(ui, format!("{anchor}.rename"), ux::Painted { visual: field, hit: field, text });
                text
            } else {
                let font = if st.selected { ux::font(text::ROW_TITLE) } else { ux::font(text::UI) };
                let galley = ux_side::elided(ui, &tab.title, &font, ink, title_rect.width().max(0.));
                let painter = ui.painter().with_clip_rect(title_clip);
                Some(ux_side::put(&painter, galley, title_left, rect.top(), row::ONE, ink).intersect(title_clip))
                    .filter(|r| r.is_positive())
            };
            ux_side::record_visible(ui, anchor, ux::Painted { visual: rect, hit: title_hit, text: title });

            if let Some(close) = close {
                let mut close_st = ux::interaction(&close);
                close_st.focused &= ux_side::last_input_was_key(ui.ctx());
                let close_st = ux_side::or(close_st, close_forced);
                let painted = ux_side::icon_action(ui.painter(), p, close_rect, close_st, icon::CLOSE);
                ux_side::record_visible(ui, close_anchor, painted);
                close.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, pane_view::CLOSE_TAB));
                close.on_hover_text(pane_view::CLOSE_TAB_HELP);
            }
            if st.focused && !editing {
                ux::focus_ring(ui.painter(), rect, p.focus);
            }
        }
    });

    if let Some(thumb) = thumb {
        let linger = std::time::Duration::from_millis(pane::TAB_SCROLL_LINGER_MS);
        let recent = ui.data(|d| d.get_temp::<f64>(scroll_time)).is_some_and(|time| now - time < linger.as_secs_f64());
        if whole_tabs || ui.rect_contains_pointer(tab_area) || thumb.dragged() || recent || forced_scroll.hovered || forced_scroll.selected {
            let state = hird_core::design::Interaction {
                hovered: thumb.contains_pointer() || thumb.dragged() || forced_scroll.hovered,
                ..Default::default()
            };
            let painted = ux::paint_scrollbar(ui.painter(), p, tab_area, ux::Axis::Horizontal, view_w, total, offset / max_off, state);
            ux_side::record_visible(ui, scroll_anchor, ux::Painted { hit: scroll_hit, ..painted });
            if recent {
                ui.ctx().request_repaint_after(linger);
            }
        }
    }

    let plus_rect = egui::Rect::from_center_size(
        egui::pos2(tab_area.right() + space::XS + row::ICON_HIT / 2., strip.center().y), egui::Vec2::splat(row::ICON_HIT),
    );
    let plus = tool_at(ui, p, plus_rect, plus_tool, None, true);
    StripOut { select: out_select, close: out_close, right: out_right, context: out_context, plus, rename: out_rename, rename_done: out_rename_done }
}

fn rename_tab(
    ui: &mut Ui,
    p: &Palette,
    field: egui::Rect,
    id: egui::Id,
    tab: egui::Id,
    rename: &mut crate::terminal::Rename,
) -> (Option<bool>, Option<egui::Rect>) {
    let fresh = rename.fresh;
    if fresh {
        rename.fresh = false;
        ui.memory_mut(|m| m.request_focus(id));
    }
    let owns_keyboard = ui.memory(|m| m.has_focus(id) || (m.focused().is_none() && m.had_focus_last_frame(id)));
    let (enter, esc) = if owns_keyboard {
        ui.input_mut(|i| (
            i.consume_key(egui::Modifiers::NONE, egui::Key::Enter),
            i.consume_key(egui::Modifiers::NONE, egui::Key::Escape),
        ))
    } else {
        (false, false)
    };
    let resp = pane_field(ui, p, field, id, &mut rename.text, PaneField {
        label: pane_view::RENAME_TAB, hint: "", padding: [space::XS; 2], invalid: false, interactive: true,
    });
    if fresh {
        select_text(ui.ctx(), id, rename.text.chars().count());
    }
    if resp.response.has_focus() {
        ui.memory_mut(|m| m.set_focus_lock_filter(id, egui::EventFilter {
            horizontal_arrows: true, escape: true, ..Default::default()
        }));
    }
    let done = if enter || esc {
        ui.memory_mut(|m| m.request_focus(tab));
        Some(enter)
    } else if !fresh && resp.response.lost_focus() {
        Some(false)
    } else {
        None
    };
    (done, resp.text)
}

pub(crate) struct PaneField<'a> {
    pub(crate) label: &'a str,
    pub(crate) hint: &'a str,
    pub(crate) padding: [f32; 2],
    pub(crate) invalid: bool,
    pub(crate) interactive: bool,
}

pub(crate) struct PaneFieldOutput {
    pub(crate) response: egui::Response,
    pub(crate) text: Option<egui::Rect>,
}

pub(crate) fn pane_field(
    ui: &mut Ui,
    p: &Palette,
    rect: egui::Rect,
    id: egui::Id,
    value: &mut String,
    spec: PaneField<'_>,
) -> PaneFieldOutput {
    ui.painter().rect_filled(rect, radius::CONTROL, p.faint);
    if spec.invalid {
        ui.painter().rect_stroke(rect, radius::CONTROL, egui::Stroke::new(line::HAIRLINE, p.failed), egui::StrokeKind::Inside);
    }
    let edit = rect.shrink2(egui::vec2(0., control::INPUT_PAD_Y))
        .with_min_x(rect.left() + spec.padding[0]).with_max_x(rect.right() - spec.padding[1]);
    if spec.interactive && ui.rect_contains_pointer(rect) && !ui.rect_contains_pointer(edit)
        && ui.input(|i| i.pointer.primary_pressed())
    {
        ui.memory_mut(|m| m.request_focus(id));
    }
    let widget = egui::TextEdit::singleline(value)
        .id(id).font(ux::font(text::UI)).frame(egui::Frame::NONE).margin(egui::Margin::ZERO)
        .text_color(p.text).hint_text(egui::RichText::new(spec.hint).color(p.text2))
        .align(egui::Align2::LEFT_CENTER)
        .desired_width(edit.width()).min_size(edit.size()).interactive(spec.interactive);
    let output = ui.scope_builder(egui::UiBuilder::new().max_rect(edit), |ui| widget.show(ui)).inner;
    let response = output.response.response.on_hover_text(spec.label);
    #[cfg(feature = "desktop")]
    ui.ctx().accesskit_node_builder(id, |node| node.set_label(spec.label));
    if response.has_focus() {
        ux::focus_ring(ui.painter(), rect, p.focus);
    }
    let text = if output.galley.is_empty() {
        let g = ux_side::galley(ui, spec.hint, ux::font(text::UI), p.text2);
        egui::Rect::from_min_size(egui::pos2(edit.left(), edit.center().y - g.size().y / 2.), g.size())
    } else {
        egui::Rect::from_min_size(output.galley_pos, output.galley.size())
    }.intersect(output.text_clip_rect);
    PaneFieldOutput { response, text: text.is_positive().then_some(text) }
}

/// A toolbar row on the content's background. Returns what `add` returned and the rest.
pub(crate) fn toolbar<R>(ui: &mut egui::Ui, p: &Palette, add: impl FnOnce(&mut egui::Ui) -> R) -> (R, egui::Rect) {
    let all = ui.max_rect();
    let bar = egui::Rect::from_min_size(all.min, egui::vec2(all.width(), BAR_H));
    ui.painter().rect_filled(bar, 0., p.bg);
    let inner = ui
        .scope_builder(
            egui::UiBuilder::new()
                .max_rect(bar.shrink2(egui::vec2(space::S, 0.)))
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
            |ui| {
                ui.spacing_mut().item_spacing.x = space::XS;
                add(ui)
            },
        )
        .inner;
    (inner, egui::Rect::from_min_max(egui::pos2(all.left(), bar.bottom()), all.max))
}

struct AddressField {
    loading: bool,
    read_only: bool,
    invalid: bool,
}

fn address_field(
    ui: &mut Ui,
    p: &Palette,
    edit: &mut String,
    id: egui::Id,
    rect: egui::Rect,
    state: AddressField,
) -> egui::Response {
    let c = egui::pos2(rect.left() + control::INPUT_PAD_X + row::SLOT / 2., rect.center().y);
    let inner_left = control::INPUT_PAD_X + row::SLOT + row::GAP;
    let r = pane_field(ui, p, rect, id, edit, PaneField {
        label: pane_view::BROWSER_ADDRESS,
        hint: pane_view::ADDRESS_PROMPT,
        padding: [inner_left, control::INPUT_PAD_X],
        invalid: state.invalid,
        interactive: !state.read_only,
    });
    if r.response.gained_focus() {
        select_text(ui.ctx(), id, edit.chars().count());
    }
    if state.loading {
        icons::spinner(ui.painter(), c, row::ICON, p.text2);
        let track = rect.shrink2(egui::vec2(radius::CONTROL, 0.)).with_min_y(rect.bottom() - line::FOCUS);
        let elapsed = ui.input(|i| i.time);
        let phase = ((elapsed / 1.4).fract()) as f32;
        let segment = track.width() * 0.3;
        let x = track.left() - segment + (track.width() + segment) * phase;
        let bar = track.with_min_x(x.max(track.left())).with_max_x((x + segment).min(track.right()));
        if bar.is_positive() {
            ui.painter().rect_filled(bar, line::HAIRLINE, p.primary);
        }
    } else {
        ux::glyph(ui.painter(), c, row::ICON, if state.read_only { icon::FILE } else { icon::GLOBE }, p.text2);
    }
    ux_side::record_visible(ui, pane_view::BROWSER_ADDRESS_ANCHOR, crate::anchors::Anchor {
        visual: rect, hit: (!state.read_only).then_some(rect), text: r.text,
    });
    if state.read_only {
        r.response.on_hover_text(edit.as_str())
    } else {
        r.response
    }
}

fn select_text(ctx: &egui::Context, id: egui::Id, chars: usize) {
    if let Some(mut state) = egui::TextEdit::load_state(ctx, id) {
        state.cursor.set_char_range(Some(egui::text::CCursorRange::two(
            egui::text::CCursor::new(0), egui::text::CCursor::new(chars),
        )));
        state.store(ctx, id);
    }
}

fn browser_tools_fit(width: f32) -> bool {
    width >= pane_view::BROWSER_TOOLS_MIN_WIDTH
}

fn browser_overflow(ui: &mut Ui, p: &Palette, rect: egui::Rect, external: bool, inspect: bool, forced_open: bool) -> Option<Tool> {
    let more = tool_at(ui, p, rect, Tool::BrowserMore, None, true);
    let tools = [(Tool::OpenExternal, external), (Tool::Inspect, inspect)];
    let mut entries: Vec<_> = tools.iter().map(|(tool, enabled)| {
        let (id, label, _) = tool.view();
        let shortcut = tool.shortcut();
        ux_side::Entry::Item(ux_side::MenuRow {
            disabled: !enabled, trailing: shortcut.clone(), shortcut,
            ..ux_side::MenuRow::new(label).id(id)
        })
    }).collect();
    entries.push(ux_side::Entry::Scope("pane.browser".into()));
    let popup = if forced_open {
        egui::Popup::from_response(&more).open(true).kind(egui::PopupKind::Menu)
    } else {
        egui::Popup::menu(&more)
    };
    ux_side::placed(ux_side::popup(popup), more.rect)
        .show_surface("pane", |ui| ux_side::menu_body(ui, p, more.id.with("list"), &entries, pane::MENU_W, more.id))
        .and_then(|shown| shown.inner).map(|i| tools[i].0)
}

fn browser_error(ui: &mut Ui, p: &Palette, rest: &mut egui::Rect, message: &str) -> bool {
    let rect = egui::Rect::from_min_size(rest.min, egui::vec2(rest.width(), row::ONE));
    rest.min.y = rect.bottom();
    let mut dismiss = false;
    ui.scope_builder(
        egui::UiBuilder::new().max_rect(rect.shrink2(egui::vec2(space::S, 0.))).layout(egui::Layout::left_to_right(egui::Align::Center)),
        |ui| {
            let (symbol, _) = ui.allocate_exact_size(egui::Vec2::splat(row::SLOT), egui::Sense::hover());
            ux::glyph(ui.painter(), symbol.center(), row::ICON, icon::WARNING, p.failed);
            let width = (ui.available_width() - row::ICON_HIT - space::XS).max(0.);
            let g = ux_side::elided(ui, message, &ux::font(text::UI), p.text, width);
            let (text, hover) = ui.allocate_exact_size(egui::vec2(width, row::ONE), egui::Sense::hover());
            let bounds = ux_side::put(ui.painter(), g, text.left(), text.top(), row::ONE, p.text);
            ux_side::record_visible(ui, "pane.browser.error", crate::anchors::Anchor { visual: rect, hit: None, text: Some(bounds) });
            hover.on_hover_text(message);
            dismiss = pane_tool(ui, p, Tool::DismissBrowserError, true).clicked();
        },
    );
    dismiss
}

fn draw(ui: &mut egui::Ui, app: &mut HirdApp, key: &ThreadKey) {
    let p = app.p;
    let area = app.browsers.areas.get_mut(key).unwrap();
    let id = area.active;
    let Some(tab) = area.tabs.iter_mut().find(|t| t.id == id) else {
        return;
    };
    if let TabKind::Terminal(sid) = tab.kind {
        ui.push_id(id, |ui| crate::terminal_ui::tab(ui, app, sid));
        return;
    }
    if let TabKind::TargetBrowser(name) = tab.kind.clone() {
        ui.push_id(id, |ui| target::draw(ui, app, key, id, &name));
        return;
    }
    if let TabKind::Btw(id)=tab.kind.clone(){crate::btw::draw(ui,app,key,&id);return;}
    if tab.kind == TabKind::Plan {crate::planning::draw(ui,app,key);return;}
    if tab.kind == TabKind::Markdown {
        let Some(doc) = tab.markdown.as_ref() else { return };
        let text = doc.text.as_str();
        ui.horizontal(|ui| {
            if ui.selectable_label(!tab.markdown_raw, "Markdown").clicked() { tab.markdown_raw = false; }
            if ui.selectable_label(tab.markdown_raw, "Raw").clicked() { tab.markdown_raw = true; }
            if ui.button("Copy").clicked() { ui.ctx().copy_text(text.to_owned()); }
        });
        egui::ScrollArea::vertical().id_salt(("artifact-markdown", id, tab.markdown_raw)).show(ui, |ui| {
            if tab.markdown_raw {
                ui.add(egui::Label::new(egui::RichText::new(text).monospace()).selectable(true));
            } else {
                let blocks = doc.blocks.iter().collect::<Vec<_>>();
                tab.markdown_selection.begin(key);
                let mut sc = crate::seltext::SelCx {
                    ts: &mut tab.markdown_selection,
                    unit: hird_core::selection::Unit::new(0, 0),
                };
                crate::markdown::show(ui, &mut sc, &blocks, &p, p.text, 14.);
                if tab.markdown_selection.end(ui, ui.clip_rect(), None, |_| vec![]) {
                    ui.ctx().request_repaint();
                }
            }
        });
        if let Some(url) = tab.markdown_selection.take_opened_link() {
            app.apply(vec![crate::app::Action::OpenUrl(url)]);
        }
        return;
    }
    if tab.kind != TabKind::Browser {
        ui.push_id(id, |ui| crate::file_pane_ui::draw(ui, app, key, id));
        return;
    }
    #[cfg(feature = "preview")]
    let page = app.preview_ui.pages.get(&id);
    #[cfg(not(feature = "preview"))]
    let page: Option<&()> = None;
    let mut navigate = None;
    let mut external = false;
    let address_id = ui.scope_id().with(("address", id));
    let server_root = ui.scope_id().with(("servers", id));
    let document = tab.artifact_name().is_some();
    let html_permissions = tab.html_permissions();
    let edit = app.preview_ui.edits.entry(id).or_default();
    let editing = ui.memory(|m| m.has_focus(address_id));
    let invalid = app.preview_ui.invalid_addresses.contains(&id);
    if document || !editing && !invalid {
        edit.clear();
        edit.push_str(tab.display_address());
    }
    let new_tab = tab.url.is_empty();
    let server_focused = new_tab && area.ports.iter().any(|port| {
        let url = pane_view::listener_url(port);
        ui.memory(|m| m.has_focus(server_root.with(&url)))
    });
    // Shortcuts stay local to the browser, so Ctrl+L still focuses the composer elsewhere.
    let page_focused = app.preview_ui.page_focus.is_some_and(|f| ui.memory(|m| m.has_focus(f)));
    let ours = editing || server_focused || page_focused;
    let (mut back, mut forward, mut reload, mut inspect) = (false, false, false, false);
    let (mut submit, mut cancel) = (false, false);
    if ours {
        ui.input_mut(|i| {
            back = i.consume_key(egui::Modifiers::ALT, egui::Key::ArrowLeft);
            forward = i.consume_key(egui::Modifiers::ALT, egui::Key::ArrowRight);
            reload = i.consume_key(egui::Modifiers::NONE, egui::Key::F5) | i.consume_key(egui::Modifiers::COMMAND, egui::Key::R);
            if page_focused && let Some(key) = egui::Key::from_name(pane_view::INSPECT_BINDING) {
                inspect = i.consume_key(egui::Modifiers::NONE, key);
            }
            if !document && i.consume_key(egui::Modifiers::COMMAND, egui::Key::L) {
                app.preview_ui.focus_address = Some(id);
            }
            if editing {
                submit = i.consume_key(egui::Modifiers::NONE, egui::Key::Enter);
                cancel = i.consume_key(egui::Modifiers::NONE, egui::Key::Escape);
            }
        });
    }
    if cancel {
        edit.clear();
        edit.push_str(tab.display_address());
        if app.preview_ui.invalid_addresses.remove(&id) {
            tab.error = None;
        }
        ui.memory_mut(|m| m.surrender_focus(address_id));
    }
    let focus_address = app.preview_ui.focus_address == Some(id) && !document;
    if focus_address {
        app.preview_ui.focus_address = None;
        ui.memory_mut(|m| m.request_focus(address_id));
    }
    let field = AddressField { loading: tab.loading, read_only: document, invalid: invalid && !cancel };
    let (address, mut rest) = if new_tab {
        let mut rest = ui.max_rect();
        let rect = egui::Rect::from_min_size(rest.min + egui::Vec2::splat(space::L), egui::vec2(rest.width() - space::L * 2., control::HEIGHT));
        rest.min.y = rect.bottom();
        let resp = address_field(ui, &p, edit, address_id, rect, field);
        (resp, rest)
    } else {
        toolbar(ui, &p, |ui| {
            let has_page = page.is_some() || app.preview_ui.demo_page;
            let force = ux_side::forced(Tool::BrowserMore.view().0).open;
            let row = ui.max_rect();
            let fits = browser_tools_fit(row.width()) && !force;
            let can_open = !document;
            let hit = |x| egui::Rect::from_min_size(
                egui::pos2(x, row.center().y - row::ICON_HIT / 2.),
                egui::Vec2::splat(row::ICON_HIT),
            );
            let stride = row::ICON_HIT + space::XS;
            let [back_tool, forward_tool, reload_tool] = pane_view::BROWSER_LEADING_TOOLS;
            back |= tool_at(ui, &p, hit(row.left()), back_tool, None, tab.back && has_page).clicked();
            forward |= tool_at(ui, &p, hit(row.left() + stride), forward_tool, None, tab.forward && has_page).clicked();
            reload |= tool_at(ui, &p, hit(row.left() + stride * 2.), if tab.loading { Tool::StopPage } else { reload_tool }, None, has_page).clicked();
            let address_left = row.left() + stride * pane_view::BROWSER_LEADING_TOOLS.len() as f32;
            let right = hit(row.right() - row::ICON_HIT);
            let trailing = if fits { 2. } else { 1. };
            let field_rect = row.shrink2(egui::vec2(0., (BAR_H - control::HEIGHT) / 2.))
                .with_min_x(address_left).with_max_x(row.right() - trailing * stride);
            let r = address_field(ui, &p, edit, address_id, field_rect, field);
            if fits {
                let [external_tool, inspect_tool] = pane_view::BROWSER_TRAILING_TOOLS;
                external = tool_at(ui, &p, right.translate(egui::vec2(-stride, 0.)), external_tool, None, can_open).clicked();
                inspect |= tool_at(ui, &p, right, inspect_tool, None, has_page).clicked();
            } else {
                match browser_overflow(ui, &p, right, can_open, has_page, force) {
                    Some(Tool::OpenExternal) => external = true,
                    Some(Tool::Inspect) => inspect = true,
                    _ => {}
                }
            }
            r
        })
    };
    if focus_address {
        select_text(ui.ctx(), address_id, edit.chars().count());
    }
    if submit && !cancel && !document {
        address.surrender_focus();
        navigate = Some(edit.clone());
    }
    #[cfg(feature = "preview")]
    if let Some(pg) = page {
        if back {
            pg.back();
        }
        if forward {
            pg.forward();
        }
        if reload {
            if tab.loading { pg.stop() } else { pg.reload() }
        }
        if inspect {
            pg.inspect(None);
        }
    }
    #[cfg(not(feature = "preview"))]
    let _ = (back, forward, reload, inspect);
    if let Some(permissions) = html_permissions {
        let (changed, next) = ui.scope_builder(egui::UiBuilder::new().max_rect(rest), |ui| {
            toolbar(ui, &p, |ui| {
                let mut left = ui.max_rect().left();
                let mut changed = None;
                for permission in pane_view::HtmlPermissions::TOGGLES {
                    let toggle = permissions.toggle(permission);
                    let hit = ux::checkbox_hit(ui, left, ui.max_rect().center().y, toggle.label);
                    let resp = ux::interact(ui, hit, ui.scope_id().with((id, toggle.id)), egui::Sense::click());
                    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, toggle.enabled, toggle.label));
                    let painted = ux::paint_checkbox(ui, &p, hit, ux::interaction(&resp), toggle.enabled, toggle.label);
                    ux_side::record_visible(ui, toggle.id, painted);
                    if resp.on_hover_text(toggle.hint).clicked() {
                        changed = Some((permission, !toggle.enabled));
                    }
                    left = hit.right() + space::S;
                }
                changed
            })
        }).inner;
        rest = next;
        if let Some((permission, enabled)) = changed {
            if app.browsers.set_html_permission(key, id, permission, enabled) {
                #[cfg(feature = "preview")]
                {
                    app.preview_ui.pages.remove(&id);
                    app.preview_ui.favicons.remove(&id);
                }
                ui.ctx().request_repaint();
            }
            return;
        }
    }
    if let Some(message) = &tab.error
        && browser_error(ui, &p, &mut rest, message)
    {
        tab.error = None;
        app.preview_ui.invalid_addresses.remove(&id);
    }
    if new_tab && let Some(server) = server_list(ui, app, key, rest, server_root) {
        navigate = Some(server);
    }
    if let Some(input) = navigate {
        match app.browsers.navigate(&mut app.client, key, id, &input) {
            Ok(()) => {
                app.preview_ui.invalid_addresses.remove(&id);
                #[cfg(feature = "preview")]
                if let Some(p) = app.preview_ui.pages.get(&id) {
                    p.navigate(&app.browsers.tab_mut(key, id).unwrap().url);
                }
            }
            Err(error) => {
                if crate::preview_controller::address(&input).is_err() {
                    app.preview_ui.invalid_addresses.insert(id);
                    app.preview_ui.focus_address = Some(id);
                }
                app.browsers.tab_mut(key, id).unwrap().error = Some(error);
            }
        }
        ui.ctx().request_repaint();
    }
    if external && let Err(e) = app.browsers.external(&mut app.client, key, id) {
        app.browsers.tab_mut(key, id).unwrap().error = Some(e);
    }
    #[cfg(feature = "preview")]
    if !new_tab && !app.preview_ui.demo_page {
        ui.scope_builder(egui::UiBuilder::new().max_rect(rest), |ui| page_ui(ui, app, key, id));
    }
    if !new_tab && app.preview_ui.demo_page {
        demo_page(ui, rest);
    }
}

fn demo_page(ui: &egui::Ui, rect: egui::Rect) {
    let view = hird_core::pane_view::BROWSER_DEMO_PAGE;
    let painter = ui.painter_at(rect);
    let color = |[r, g, b]: [u8; 3]| egui::Color32::from_rgb(r, g, b);
    painter.rect_filled(rect, 0., color(view.background));
    let header = egui::Rect::from_min_size(rect.min, egui::vec2(rect.width(), view.header_height));
    painter.rect_filled(header, 0., color(view.header_fill));
    painter.hline((rect.left() + view.rule_inset)..=(rect.right() - view.rule_inset), rect.top() + view.rule_y,
        egui::Stroke::new(view.rule_width, color(view.rule_ink)));
    for label in view.text {
        let font = if label.bold { theme::bold(label.size) } else { egui::FontId::proportional(label.size) };
        painter.text(rect.min + egui::vec2(label.left, label.center_y), egui::Align2::LEFT_CENTER,
            label.label, font, color(view.ink));
    }
}

/// The browser's one address field is above this list on a new tab.
fn server_list(ui: &mut Ui, app: &HirdApp, key: &ThreadKey, rect: egui::Rect, root: egui::Id) -> Option<String> {
    let p = &app.p;
    let area = &app.browsers.areas[key];
    let machine = app.client.state.target_name(&key.target);
    let folder = app.client.state.project_of(key).map(|p| p.folder.as_str())
        .or_else(|| app.client.state.summary(key).map(|s| s.cwd.as_str()));
    let heading = pane_view::servers_title(&machine);
    let mut next = None;
    let rect = rect.with_min_y(rect.top() + space::M);
    ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
        ui.set_clip_rect(ui.clip_rect().intersect(rect));
        ui.spacing_mut().item_spacing.y = 0.;
        let (header, _) = ui.allocate_exact_size(egui::vec2(rect.width(), hird_core::design::menu::HEADER), egui::Sense::hover());
        let left = rect.left() + space::L;
        let g = ux_side::galley(ui, &heading, ux::font(text::CAPTION), p.text2);
        let label = ux_side::put(ui.painter(), g, left, header.top(), header.height(), p.text2);
        if !area.ports_discovered {
            icons::spinner(ui.painter(), egui::pos2(label.right() + space::M, header.center().y), text::CAPTION.size, p.text2);
        }
        ux_side::record_visible(ui, "pane.browser.servers", crate::anchors::Anchor { visual: header, hit: None, text: Some(label) });
        ui.add_space(space::XS);
        if let Some(error) = &area.ports_error {
            server_text(ui, p, "pane.browser.servers.error", error, p.failed);
        } else if area.ports.is_empty() && area.ports_discovered {
            server_text(ui, p, "pane.browser.servers.empty", &pane_view::no_servers(&machine), p.text2);
            server_text(ui, p, "pane.browser.servers.start", pane_view::START_SERVER, p.text2);
        } else if !area.ports.is_empty() {
            let area = ui.available_rect_before_wrap();
            let inside = area.with_max_x(area.right() - scroll::GUTTER);
            let anchor = "pane.browser.servers.scroll";
            let mut list = egui::ScrollArea::vertical().auto_shrink([false, false])
                .animated(false).scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden);
            if let Some(offset) = ux_side::take_scroll(ui.ctx(), anchor) {
                list = list.vertical_scroll_offset(offset);
            }
            let out = ui.scope_builder(egui::UiBuilder::new().max_rect(inside), |ui| {
                ui.set_clip_rect(ui.clip_rect().intersect(inside));
                list.show_rows(ui, row::TWO, app.browsers.areas[key].ports.len(), |ui, rows| {
                    for i in rows {
                        let server = pane_view::ServerView::new(&app.browsers.areas[key].ports[i], folder);
                        if server_row(ui, p, root, &server) {
                            next = Some(server.url);
                        }
                    }
                })
            }).inner;
            ux_side::scrollbar(ui, p, area, &out, anchor);
        }
    });
    next
}

fn server_text(ui: &mut Ui, p: &Palette, id: &str, text: &str, ink: egui::Color32) {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), text::UI.line), egui::Sense::hover());
    let g = ux_side::elided(ui, text, &ux::font(text::UI), ink, rect.width() - space::L * 2.);
    let label = ux_side::put(ui.painter(), g, rect.left() + space::L, rect.top(), text::UI.line, ink);
    ux_side::record_visible(ui, id, crate::anchors::Anchor { visual: rect, hit: None, text: Some(label) });
    if ink == p.failed {
        resp.on_hover_text(text);
    }
}

fn server_row(ui: &mut Ui, p: &Palette, root: egui::Id, server: &pane_view::ServerView) -> bool {
    let (body, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), row::TWO), egui::Sense::hover());
    let rect = body.shrink2(egui::vec2(space::XS, 0.));
    let id = root.with(&server.url);
    let anchor = server.anchor();
    let response = crate::ux::interact(ui, rect, id, egui::Sense::click());
    let mut st = ux::interaction(&response);
    st.focused &= ux_side::last_input_was_key(ui.ctx());
    let st = ux_side::or(st, ux_side::forced(&anchor));
    if st.pressed || st.hovered {
        ui.painter().rect_filled(rect, radius::CONTROL, if st.pressed { p.pressed } else { p.hover });
    }
    if st.focused {
        ux::focus_ring(ui.painter(), rect, p.focus);
    }
    let left = rect.left() + row::PAD_X;
    let title_top = if server.detail.is_empty() { rect.center().y - text::UI.line / 2. } else { rect.top() + row::PAD_Y };
    ux::glyph(ui.painter(), egui::pos2(left + row::SLOT / 2., title_top + text::UI.line / 2.), row::ICON, icon::GLOBE, p.text2);
    let x = left + row::SLOT + row::GAP;
    let width = (rect.right() - row::PAD_X - x).max(0.);
    let title = ux_side::elided(ui, &server.title, &ux::font(text::UI), p.text, width);
    let title = ux_side::put(ui.painter(), title, x, title_top, text::UI.line, p.text);
    let bounds = if server.detail.is_empty() { title } else {
        let detail = ux_side::elided(ui, &server.detail, &ux::font(text::CAPTION), p.text2, width);
        title.union(ux_side::put(ui.painter(), detail, x, title_top + text::UI.line, text::CAPTION.line, p.text2))
    };
    let spoken = server.accessible_label();
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &spoken));
    ux_side::record_visible(ui, anchor, ux::Painted { visual: rect, hit: rect, text: Some(bounds) });
    response.on_hover_text(spoken).clicked()
}

#[cfg(feature = "preview")]
fn page_ui(ui: &mut egui::Ui, app: &mut HirdApp, key: &ThreadKey, id: u64) {
    if let Some(handle) = app.browsers.open_ready(key, id, || {}) {
        let tab = app.browsers.tab_mut(key, id).unwrap();
        app.preview_ui.pages.insert(
            id,
            hird_preview::Preview::from_tab(handle, &tab.url, ui.ctx()),
        );
    }
    // The page's dialog paints by the rule the keyboard gate asks (`page_on_screen`).
    let on = page_on_screen(app, id);
    if let Some(p) = app.preview_ui.pages.get_mut(&id) {
        p.devtools_title = format!(
            "DevTools · {} · {}",
            p.state.title,
            app.client.state.target_name(&key.target)
        );
        p.external_dialogs = true;
        let frame = p.ui(ui);
        app.preview_ui.page_focus = Some(frame.id);
        // The page's own dialog (alert, confirm, prompt) on the window's dialog host.
        if let Some((kind, message, text)) = p.dialog().filter(|_| on) {
            let origin = p.state.url.split("://").nth(1).and_then(|r| r.split('/').next()).unwrap_or_default().to_owned();
            let view = hird_core::dialog_view::page_dialog(kind, &origin, message, text);
            for e in crate::ux_dialog::show(ui.ctx(), &app.p, &view) {
                match e {
                    crate::ux_dialog::Event::Edit(_, t) => p.set_dialog_text(t),
                    crate::ux_dialog::Event::Action(a) => p.answer_dialog(a == "ok"),
                    _ => {}
                }
            }
        }
        let png = std::mem::take(&mut p.state.favicon);
        if !png.is_empty()
            && let Some(image) = favicon(&png)
        {
            app.preview_ui.favicons.insert(
                id,
                ui.ctx()
                    .load_texture(format!("favicon-{id}"), image, Default::default()),
            );
            ui.ctx().request_repaint();
        }
        let tab = app.browsers.tab_mut(key, id).unwrap();
        if let Some(offset) = p.scroll_offset.take() {
            tab.snapshot_scroll = Some(offset);
        }
        if tab.url != p.state.url
            || tab.title != p.state.title
            || tab.loading != p.state.loading
            || tab.back != p.state.can_go_back
            || tab.forward != p.state.can_go_forward
            || p.state
                .error
                .as_ref()
                .is_some_and(|error| tab.error.as_ref() != Some(error))
        {
            ui.ctx().request_repaint();
        }
        tab.url.clone_from(&p.state.url);
        tab.title.clone_from(&p.state.title);
        tab.loading = p.state.loading;
        tab.back = p.state.can_go_back;
        tab.forward = p.state.can_go_forward;
        if let Some(e) = &p.state.error {
            tab.error = Some(e.clone());
            app.browsers.host_error = Some(e.clone());
        }
    }
}

#[cfg(feature = "preview")]
fn favicon(bytes: &[u8]) -> Option<egui::ColorImage> {
    let mut reader =
        image::ImageReader::with_format(std::io::Cursor::new(bytes), image::ImageFormat::Png);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(256);
    limits.max_image_height = Some(256);
    limits.max_alloc = Some(1024 * 1024);
    reader.limits(limits);
    let img = reader.decode().ok()?.thumbnail(24, 24).to_rgba8();
    Some(egui::ColorImage::from_rgba_unmultiplied(
        [img.width() as usize, img.height() as usize],
        img.as_raw(),
    ))
}

#[cfg(all(test, feature = "desktop"))]
mod pane_tests {
    use super::*;
    use egui::{Event, Key, Modifiers};

    fn key(key: Key) -> Vec<Event> {
        [true, false].into_iter().map(|pressed| Event::Key {
            key, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE,
        }).collect()
    }

    #[test]
    fn pane_browser_keyboard_opens_a_server_and_submits_or_cancels_an_address() {
        for from_server in [true, false] {
            let ctx = egui::Context::default();
            let mut app = crate::app::tests::demo_app(&ctx);
            crate::screenshot::pane(&mut app, "wide-servers");
            let thread = hird_core::demo::threads::orchestrator();
            let active = app.browsers.areas[&thread].active;
            let focus = |scope: egui::Id| scope.with(("servers", active)).with("http://localhost:5173/".to_owned());
            let frame = |app: &mut HirdApp, events, first: bool| {
                let mut out = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
                    if first {
                        ui.memory_mut(|m| m.request_focus(focus(ui.scope_id())));
                    }
                    ux_side::note_input(ui.ctx());
                    draw(ui, app, &thread);
                });
                out.textures_delta.clear();
            };
            frame(&mut app, vec![], true);
            assert!(app.browsers.tab_mut(&thread, active).unwrap().url.is_empty());
            if from_server {
                frame(&mut app, key(Key::Enter), false);
                assert_eq!(app.browsers.tab_mut(&thread, active).unwrap().url, "http://localhost:5173/");
            } else {
                let locate = [true, false].into_iter().map(|pressed| Event::Key {
                    key: Key::L, physical_key: None, pressed, repeat: false, modifiers: Modifiers::COMMAND,
                }).collect();
                frame(&mut app, locate, false);
                frame(&mut app, vec![Event::Text("8000".into())], false);
                assert_eq!(app.preview_ui.edits[&active], "8000");
                frame(&mut app, key(Key::Escape), false);
                assert!(app.browsers.tab_mut(&thread, active).unwrap().url.is_empty());
                app.preview_ui.focus_address = Some(active);
                frame(&mut app, vec![], false);
                frame(&mut app, vec![Event::Text("9000".into())], false);
                assert!(app.browsers.tab_mut(&thread, active).unwrap().url.is_empty());
                frame(&mut app, key(Key::Enter), false);
                assert_eq!(app.browsers.tab_mut(&thread, active).unwrap().url, "http://localhost:9000/");
            }
        }
    }

    #[test]
    fn pane_tabs_move_keyboard_focus_then_activate_the_focused_tab() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let thread = hird_core::demo::threads::orchestrator();
        let first = app.browsers.insert(&thread);
        let middle = app.browsers.insert(&thread);
        let last = app.browsers.insert(&thread);
        app.browsers.select(&thread, first);
        let frame = |app: &mut HirdApp, events, focus: Option<u64>| {
            let mut scope = egui::Id::NULL;
            let mut out = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
                scope = ui.scope_id();
                if let Some(id) = focus {
                    ui.memory_mut(|m| m.request_focus(scope.with(("tab", Entry::Tab(id)))));
                }
                ux_side::note_input(ui.ctx());
                let rect = egui::Rect::from_min_size(ui.min_rect().min, egui::vec2(320., STRIP_H));
                let map = AttentionMap::default();
                strip_ui(ui, app, &map, &thread, rect);
            });
            out.textures_delta.clear();
            scope
        };
        let scope = frame(&mut app, vec![], Some(first));
        for (key, wanted) in [(Key::ArrowRight, middle), (Key::End, last), (Key::Home, first), (Key::ArrowLeft, last)] {
            frame(&mut app, self::key(key), None);
            assert!(ctx.memory(|m| m.has_focus(scope.with(("tab", Entry::Tab(wanted))))), "{key:?}");
            assert_eq!(app.browsers.areas[&thread].active, first, "navigation alone does not activate a tab");
        }
        assert_ne!(app.browsers.areas[&thread].active, last);
        frame(&mut app, key(Key::Enter), None);
        assert_eq!(app.browsers.areas[&thread].active, last);
    }
}
