//! egui presentation of the controller's currently visible tab.
use crate::{
    app::YaacApp,
    file_pane::TabKind,
    icons,
    preview_controller::Browsers,
    theme::{self, Palette, size},
    ux, ux_side, widgets,
};
use yaac_core::{ThreadKey, attention::AttentionMap, pane_view::{self, TabGlyph, TabScope, TabStripView, TabView, Tool}};
use yaac_core::design::{control, icon, line, radius, row, scroll, shell, space, text};
use egui::Ui;
use yaac_protocol::GitFileStatus;

#[derive(Default)]
pub(crate) struct Renderer {
    #[cfg(feature = "preview")]
    pages: std::collections::HashMap<u64, yaac_preview::Preview>,
    #[cfg(feature = "preview")]
    favicons: std::collections::HashMap<u64, egui::TextureHandle>,
    pub(crate) focus_address: Option<u64>,
    pub(crate) page_focus: Option<egui::Id>,
    pub(crate) file_focus: Option<egui::Id>,
    switch_hold: Option<yaac_core::keys::Chord>,
    edits: std::collections::HashMap<u64, String>,
    pub(crate) external_address: String,
    /// Demo screenshots: a drawn stand-in for pages the build cannot render.
    pub(crate) demo_page: bool,
}

impl Renderer {
    pub(crate) fn sync(&mut self, browsers: &Browsers, visible: Option<&ThreadKey>) {
        let keep = |id: &u64| {
            browsers
                .areas
                .values()
                .any(|a| a.tabs.iter().any(|t| t.id == *id))
        };
        self.edits.retain(|id, _| keep(id));
        #[cfg(feature = "preview")]
        {
            self.favicons.retain(|id, _| keep(id));
            // The full-screen Chat tab hides the pane's tab.
            let active = visible
                .and_then(|k| browsers.areas.get(k))
                .filter(|a| !(a.full_screen && a.chat))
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
    pub(crate) fn pump(&mut self, browsers: &mut Browsers, client: &mut yaac_core::client::Client, visible: Option<&ThreadKey>, ctx: &egui::Context) {
        let active = visible
            .and_then(|k| browsers.areas.get(k))
            .filter(|a| !(a.full_screen && a.chat))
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
                let mut page = yaac_preview::Preview::from_tab(handle, &url, ctx);
                if Some(id) != active {
                    page.set_hidden(!agent);
                }
                self.pages.insert(id, page);
            }
            let Some(p) = self.pages.get_mut(&id) else { continue };
            p.pump(ctx);
            for link in std::mem::take(&mut p.external_links) {
                browsers.external_link(client, &key, &link);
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
const TAB_MIN: f32 = 110.;
const TAB_MAX: f32 = 200.;
/// The chat column's minimum width beside the pane (P314), and the pane's.
pub(crate) const CHAT_MIN: f32 = 360.;
const PANE_MIN: f32 = 280.;

/// Consume the configured switcher chord before the focused pane handles its own keys.
pub(crate) fn switch_keys(app: &mut YaacApp, ctx: &egui::Context) {
    use yaac_core::commands::Cmd::CycleFullscreenTabs;
    let key = app.client.state.selected_thread().filter(|key| {
        !app.ui.settings && app.ui.commander.is_none() && app.browsers.can_switch_tabs(key)
    }).cloned();
    let focused = ctx.input(|i| i.focused);
    let key = key.filter(|_| focused);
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

fn tab_switch_overlay(ctx: &egui::Context, app: &YaacApp, key: &ThreadKey) {
    let Some(selected) = app.browsers.switch_tab_index(key) else { return };
    let area = &app.browsers.areas[key];
    let titles = std::iter::once("Chat".to_owned()).chain(area.tabs.iter().map(|tab| tab_info(app, area, tab).title));
    egui::Area::new(egui::Id::unique("full-screen-tab-switcher"))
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
}

/// Draw the side pane and return the chat rectangle: the left of the split, the area under
/// the strip when the full-screen **Chat** tab is shown, or None when another tab fills it.
pub(crate) fn layout(ui: &mut egui::Ui, app: &mut YaacApp, map: &AttentionMap, key: &ThreadKey) -> Option<egui::Rect> {
    let full = ui.available_rect_before_wrap();
    let Some(area) = app.browsers.areas.get_mut(key) else {
        return Some(full);
    };
    let full_screen = area.full_screen;
    let (pane, chat) = if full_screen {
        (full, None)
    } else {
        // The chat column never goes below its minimum width (P314); the pane gets the rest.
        let x = (full.left() + full.width() * area.ratio)
            .min(full.right() - PANE_MIN.min(full.width() - CHAT_MIN))
            .max(full.left() + CHAT_MIN.min(full.width()));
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
        ui.painter()
            .vline(x, full.y_range(), egui::Stroke::new(1., app.p.border));
        let mut page = full;
        page.min.x = divider.right().min(full.right());
        let mut chat = full;
        chat.max.x = divider.left().max(full.left());
        (page, Some(chat))
    };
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
    if area.full_screen != full_screen {
        ui.ctx().request_repaint();
    }
    let below = egui::Rect::from_min_max(egui::pos2(pane.left(), strip.bottom()), pane.max);
    tab_switch_overlay(ui.ctx(), app, key);
    if area.full_screen && area.chat {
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

fn tab_info(app: &YaacApp, area: &crate::preview_controller::BrowserArea, tab: &crate::preview_controller::BrowserTab) -> TabView {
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
        TabKind::File(_) => TabGlyph::File,
        TabKind::Diff(path) => TabGlyph::Diff(git_status(&area.tree, path).unwrap_or(GitFileStatus::Modified)),
        TabKind::Terminal(_) => TabGlyph::Terminal,
    };
    TabView { id: Entry::Tab(tab.id), title, tooltip, glyph, agent: tab.agent.clone(), unseen: false, bell: false, renamable: false }
}

/// A terminal session's tab: the program's title or the shell's name; the folder on hover.
pub(crate) fn terminal_info(app: &YaacApp, id: Entry, sid: u64) -> TabView {
    let now = std::time::Instant::now();
    let (title, tooltip, unseen, bell) = match app.browsers.terms.get(sid) {
        Some(s) => {
            let title = s.title();
            let state = match &s.state {
                crate::terminal::SessionState::Exited(code) => format!("\nExited with code {code}"),
                crate::terminal::SessionState::Failed(e) => format!("\n{e}"),
                crate::terminal::SessionState::Reconnecting => "\nReconnecting…".to_owned(),
                _ => String::new(),
            };
            (title.clone(), format!("{title}\n{} in {}{state}", s.shell_name(), s.cwd), s.unseen, s.bell(now))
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
fn chat_mark(painter: &egui::Painter, c: egui::Pos2, app: &YaacApp, map: &AttentionMap, key: &ThreadKey, under: egui::Color32) {
    let p = &app.p;
    let d = yaac_core::attention::display(&app.client.state, map, key);
    painter.circle_filled(c, 5.5, under);
    match d.mark {
        yaac_core::attention::Mark::NeedsYou | yaac_core::attention::Mark::Paused => icons::mark(painter, c, 10., d.mark, p),
        yaac_core::attention::Mark::Running => icons::thread_mark(painter, c, 10., &d, p),
        _ => {
            painter.circle_filled(c, 3.5, p.unseen);
        }
    }
}

/// The pane's + menu rows (here and in the title bar): Browser and Files with their icons,
/// unavailable ones disabled with the reason as hover text. Returns Some(true) for Files.
/// What the pane's **+** menu chose.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PaneChoice {
    Browser,
    Files,
    /// A terminal with this shell (`None`: the default).
    Terminal(Option<yaac_protocol::TerminalShell>),
}

/// One row of the + menu: icon, label, hover reason when unavailable.
fn pane_row(ui: &mut egui::Ui, p: &Palette, label: &str, reason: Option<&str>, chevron: bool, icon: impl FnOnce(&egui::Painter, egui::Pos2, egui::Color32)) -> egui::Response {
    let enabled = reason.is_none();
    let (r, rect) = widgets::menu_row(ui, p, false, enabled);
    let ink = if enabled { p.text } else { p.unavailable };
    icon(ui.painter(), egui::pos2(rect.left() + 18., rect.center().y), ink);
    let g = ui.fonts_mut(|f| f.layout_no_wrap(label.to_owned(), theme::ui(size::UI), ink));
    ui.painter().galley(egui::pos2(rect.left() + 34., rect.center().y - g.size().y / 2.), g, ink);
    if chevron {
        icons::chevron(ui.painter(), egui::pos2(rect.right() - 14., rect.center().y), 14., false, p.text2);
    }
    match reason {
        Some(reason) => r.on_hover_text(reason),
        None => r,
    }
}

/// The side pane's **+** menu: Browser, Files, Terminal (the default shell; the other shells in
/// its submenu).
pub(crate) fn pane_menu(ui: &mut egui::Ui, app: &mut YaacApp, key: Option<&ThreadKey>) -> Option<PaneChoice> {
    let p = app.p;
    let host = key.and_then(|key| app.client.browser_host(key)).cloned();
    let browser = app.browsers.reason(&app.client, key).or_else(|| {
        host.as_ref().filter(|host| !host.here).map(|_| "Switch the browser to this PC first".into())
    });
    let files = match key {
        Some(k) if crate::file_pane::supported(&app.client, k) => None,
        Some(_) => Some("The target is offline or does not offer its files".to_owned()),
        None => Some("Open a thread first".to_owned()),
    };
    let terminal = match key {
        Some(k) => crate::terminal::unavailable(&app.client, k),
        None => Some("Open a thread first".to_owned()),
    };
    // As wide as its rows need, not as wide as the space it opens in.
    ui.set_min_width(200.);
    ui.set_max_width(220.);
    let mut pick = None;
    if pane_row(ui, &p, "Browser", browser.as_deref(), false, |pa, c, ink| icons::globe(pa, c, 16., ink)).clicked() {
        pick = Some(PaneChoice::Browser);
    }
    if let Some((key, host)) = key.zip(host.as_ref())
        && let Some(device) = host.device
    {
        use yaac_protocol::attach::BrowserDevice;
        ui.label(if device == BrowserDevice::Phone { "Browser on phone" } else { "Browser on PC" });
        let switch = if host.here && host.phone_available {
            Some(("Use phone for browser", BrowserDevice::Phone))
        } else if !host.here && host.pc_available {
            Some(("Use this PC for browser", BrowserDevice::Pc))
        } else {
            None
        };
        if let Some((label, device)) = switch
            && ui.button(label).clicked()
        {
            app.client.select_browser_host(key, device);
            ui.close();
        }
    }
    if pane_row(ui, &p, "Files", files.as_deref(), false, |pa, c, ink| icons::folder(pa, c, 17., ink)).clicked() {
        pick = Some(PaneChoice::Files);
    }
    let shells = match (key, &terminal) {
        (Some(k), None) => match app.browsers.terms.shells(&mut app.client, &k.target) {
            crate::terminal::Shells::Ready(list) => list.clone(),
            _ => Vec::new(),
        },
        _ => Vec::new(),
    };
    let r = pane_row(ui, &p, "Terminal", terminal.as_deref(), shells.len() > 1, |pa, c, ink| icons::prompt(pa, c, 16., ink));
    if r.clicked() {
        pick = Some(PaneChoice::Terminal(None));
    }
    if terminal.is_none() && shells.len() > 1 {
        egui::containers::menu::SubMenu::new().show(ui, &r, |ui| {
            ui.set_min_width(220.);
            ui.set_max_width(260.);
            for (i, shell) in shells.iter().enumerate() {
                let label = if i == 0 { format!("{} (default)", shell.name) } else { shell.name.clone() };
                if pane_row(ui, &p, &label, None, false, |pa, c, ink| icons::prompt(pa, c, 16., ink)).on_hover_text(&shell.path).clicked() {
                    pick = Some(PaneChoice::Terminal(Some(shell.clone())));
                    ui.close();
                }
            }
        });
    }
    if pick.is_some() {
        ui.close();
    }
    pick
}

/// Act on the + menu's choice for a thread.
pub(crate) fn add_pane_tab(app: &mut YaacApp, key: &ThreadKey, choice: PaneChoice) {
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
    }
}

enum StripAction {
    Select(Entry),
    Close(u64),
    Add(PaneChoice),
    FullScreen(bool),
}

/// The tab strip: equal-width tabs that shrink together and then scroll, + after the last
/// tab, Full screen / Restore at the right end (docs/12-files.md#tab-strip).
fn strip_ui(ui: &mut egui::Ui, app: &mut YaacApp, map: &AttentionMap, key: &ThreadKey, strip: egui::Rect) {
    let p = app.p;
    let Some(area) = app.browsers.areas.get(key) else {
        return;
    };
    let full = area.full_screen;
    let mut infos = Vec::new();
    if full {
        let title = app
            .client
            .state
            .summary(key)
            .map(|s| s.title.clone())
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| "Chat".to_owned());
        let kind = app.client.state.provider_of(key).map(|d| d.kind.as_str().to_owned());
        infos.push(TabView { id: Entry::Chat, tooltip: format!("{title}\nThe chat"), title, glyph: TabGlyph::Provider(kind), agent: None, unseen: false, bell: false, renamable: false });
    }
    infos.extend(area.tabs.iter().map(|t| tab_info(app, area, t)));
    let current = if full && area.chat { Entry::Chat } else { Entry::Tab(area.active) };
    let marked = full && app.browsers.chat_marked(&app.client, map, key);
    let right = [(if full { Tool::RestoreSplit } else { Tool::FullScreen }, None)];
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
    // A terminal tab's right-click menu: Rename, Close.
    if let Some((entry, resp)) = &out.context
        && let Some(sid) = session_of(*entry)
    {
        let mut pick = None;
        widgets::menu_popup(egui::Popup::context_menu(resp), &p).show(|ui| {
            ui.set_min_width(180.);
            for (label, n) in [(pane_view::RENAME_TAB, 0), (pane_view::CLOSE_TAB, 1)] {
                let (row, rr) = widgets::menu_row(ui, &p, false, true);
                let g = ui.fonts_mut(|f| f.layout_no_wrap(label.to_owned(), theme::ui(size::UI), p.text));
                ui.painter().galley(egui::pos2(rr.left() + 12., rr.center().y - g.size().y / 2.), g, p.text);
                if row.clicked() {
                    pick = Some(n);
                    ui.close();
                }
            }
        });
        match (pick, entry) {
            (Some(0), _) => app.browsers.terms.begin_rename(sid),
            (Some(1), Entry::Tab(t)) => app.browsers.close(key, *t),
            _ => {}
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
    if let Some(Some(choice)) = widgets::menu_popup(egui::Popup::menu(&out.plus), &p)
        .show(|ui| pane_menu(ui, app, Some(key)))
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

/// The Chat tab's attention mark painter.
pub(crate) type ChatMark<'a> = &'a dyn Fn(&egui::Painter, egui::Pos2, egui::Color32);

pub(crate) type StripButton<'a> = (Tool, Option<&'a str>);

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

fn tool_at(ui: &Ui, p: &Palette, rect: egui::Rect, tool: Tool, tip: Option<&str>, enabled: bool) -> egui::Response {
    let (anchor, label, glyph) = tool.view();
    let sense = if enabled { egui::Sense::click() } else { egui::Sense::hover() };
    let resp = ui.interact(rect, ui.scope_id().with(anchor), sense);
    let mut state = ux::interaction(&resp);
    state.disabled = !enabled;
    state.focused &= ux_side::last_input_was_key(ui.ctx());
    let state = ux_side::or(state, ux_side::forced(anchor));
    let painted = ux_side::icon_action(ui.painter(), p, rect, state, glyph);
    ux_side::record_visible(ui, anchor, painted);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
    resp.on_hover_text(tip.unwrap_or(label))
}

fn tab_focus(ui: &Ui, tabs: &[TabView], renaming: bool) -> Option<usize> {
    if renaming {
        return None;
    }
    let scope = ui.scope_id();
    let current = tabs.iter().position(|tab| ui.memory(|m| m.has_focus(scope.with(("tab", tab.id)))))?;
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
    for (i, (tool, tip)) in right.iter().enumerate() {
        let rect = egui::Rect::from_center_size(
            egui::pos2(right_edge - row::ICON_HIT / 2., strip.center().y),
            egui::Vec2::splat(row::ICON_HIT),
        );
        if tool_at(ui, p, rect, *tool, *tip, true).clicked() {
            out_right = Some(i);
        }
        right_edge = rect.left() - space::XS;
    }

    let left = strip.left() + space::S;
    let room = (right_edge - row::ICON_HIT - space::XS - left).max(0.);
    let active = tabs.iter().position(|tab| tab.id == current);
    let selected_font = ux::font(text::ROW_TITLE);
    let mut widths = vec![(room / tabs.len().max(1) as f32).clamp(TAB_MIN, TAB_MAX).floor(); tabs.len()];
    if let Some(i) = active {
        let padding = row::PAD_X * 2. + row::SLOT + row::GAP
            + if tabs[i].closable() { row::ICON_HIT } else { 0. };
        // The selected tab may use spare width, keeping every other tab at least 110.
        // If even the minimums overflow, retain that width and let the strip scroll.
        let others = tabs.len().saturating_sub(1) as f32;
        let maximum = (room - others * TAB_MIN).clamp(TAB_MIN, TAB_MAX);
        let need = (ux_side::width(ui, &tabs[i].title, selected_font) + padding).min(maximum);
        if need > widths[i] {
            let remaining = ((room - need) / others.max(1.))
                .clamp(TAB_MIN, TAB_MAX).floor();
            widths.fill(remaining);
            widths[i] = need;
        }
    }
    let mut total = 0.;
    let starts: Vec<_> = widths.iter().map(|&w| {
        let x = total;
        total += w;
        x
    }).collect();
    let view_w = total.min(room);
    let tab_area = egui::Rect::from_min_size(egui::pos2(left, strip.top()), egui::vec2(view_w, STRIP_H));
    let state_id = scope.with("tab-scroll");
    let (mut offset, seen, last_focus): (f32, Option<Entry>, Option<usize>) = ui.data(|d| d.get_temp(state_id)).unwrap_or_default();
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
    let reveal = focused.filter(|_| focused != last_focus).or_else(|| active.filter(|_| seen != Some(current)));
    if let Some(i) = reveal {
        let (a, b) = (starts[i], starts[i] + widths[i]);
        if a < offset || widths[i] >= view_w {
            offset = a;
        } else if b > offset + view_w {
            offset = b - view_w;
        }
    }

    let scroll_anchor = format!("{prefix}.tabs.scroll");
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
    ui.data_mut(|d| d.insert_temp(state_id, (offset, Some(current), focused)));

    ui.scope_builder(egui::UiBuilder::new().max_rect(tab_area), |ui| {
        ui.set_clip_rect(ui.clip_rect().intersect(tab_area));
        for (i, tab) in tabs.iter().enumerate() {
            let x = left + starts[i] - offset;
            let rect = egui::Rect::from_min_size(egui::pos2(x, strip.center().y - row::ONE / 2.), egui::vec2(widths[i], row::ONE));
            if !rect.intersect(tab_area).is_positive() {
                continue;
            }
            let anchor = tab.id.anchor(view.scope);
            let close_anchor = format!("{anchor}.close");
            let id = scope.with(("tab", tab.id));
            let close_rect = rect.with_min_x(rect.right() - row::ICON_HIT);
            let title_hit = if tab.closable() { rect.with_max_x(close_rect.left()) } else { rect };
            let resp = ui.interact(title_hit.intersect(tab_area), id, egui::Sense::click());
            resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, tab.id == current, &tab.title));
            let close = tab.closable().then(|| ui.interact(close_rect.intersect(tab_area), id.with("close"), egui::Sense::click()));
            let mut st = ux::interaction(&resp);
            st.selected = tab.id == current;
            st.focused &= ux_side::last_input_was_key(ui.ctx());
            st.hovered |= close.as_ref().is_some_and(egui::Response::contains_pointer);
            let st = ux_side::or(st, ux_side::forced(&anchor));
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
            if tab.renamable {
                if (resp.secondary_clicked() || resp.context_menu_opened()) && !editing {
                    out_context = Some((tab.id, resp.clone()));
                }
                if !editing && (resp.double_clicked() || (resp.has_focus() && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::F2)))) {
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
            let title_right = title_hit.right() - space::S;
            let title_rect = title_hit.with_min_x(title_left).with_max_x(title_right);
            let title = if let Some((_, rename)) = renaming.as_mut().filter(|(entry, _)| *entry == tab.id) {
                let edit_id = id.with("rename");
                let field = title_rect.expand2(egui::vec2(space::XS, 0.));
                out_rename_done = rename_tab(ui, p, field, edit_id, id, rename);
                ux_side::record_visible(ui, format!("{anchor}.rename"), ux::Painted { visual: field, hit: field, text: Some(title_rect) });
                None
            } else {
                let font = if st.selected { ux::font(text::ROW_TITLE) } else { ux::font(text::UI) };
                let galley = ux_side::elided(ui, &tab.title, &font, ink, title_rect.width().max(0.));
                Some(ux_side::put(ui.painter(), galley, title_left, rect.center().y - text::UI.line / 2., text::UI.line, ink))
            };
            ux_side::record_visible(ui, anchor, ux::Painted { visual: rect, hit: title_hit, text: title });

            if let Some(close) = close {
                let mut close_st = ux::interaction(&close);
                close_st.focused &= ux_side::last_input_was_key(ui.ctx());
                let close_st = ux_side::or(close_st, ux_side::forced(&close_anchor));
                if st.selected || st.hovered || st.focused || close.has_focus() || close_st.hovered || close_st.focused {
                    let painted = ux_side::icon_action(ui.painter(), p, close_rect, close_st, icon::CLOSE);
                    ux_side::record_visible(ui, close_anchor, painted);
                }
                close.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, pane_view::CLOSE_TAB));
                close.on_hover_text(pane_view::CLOSE_TAB_HELP);
            }
            if st.focused && !editing {
                ux::focus_ring(ui.painter(), rect, p.focus);
            }
        }
    });

    if let Some(thumb) = thumb {
        let recent = ui.data(|d| d.get_temp::<f64>(scroll_time)).is_some_and(|time| now - time < 0.6);
        if ui.rect_contains_pointer(tab_area) || thumb.dragged() || recent || forced_scroll.hovered || forced_scroll.selected {
            let state = yaac_core::design::Interaction {
                hovered: thumb.contains_pointer() || thumb.dragged() || forced_scroll.hovered,
                ..Default::default()
            };
            let painted = ux::paint_scrollbar(ui.painter(), p, tab_area, ux::Axis::Horizontal, view_w, total, offset / max_off, state);
            ux_side::record_visible(ui, scroll_anchor, ux::Painted { hit: scroll_hit, ..painted });
            if recent {
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(600));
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
) -> Option<bool> {
    let fresh = rename.fresh;
    if fresh {
        rename.fresh = false;
        ui.memory_mut(|m| m.request_focus(id));
    }
    let (enter, esc) = if ui.memory(|m| m.has_focus(id)) {
        ui.input_mut(|i| (
            i.consume_key(egui::Modifiers::NONE, egui::Key::Enter),
            i.consume_key(egui::Modifiers::NONE, egui::Key::Escape),
        ))
    } else {
        (false, false)
    };
    let resp = pane_field(ui, p, field, id, &mut rename.text, pane_view::RENAME_TAB, "", space::XS, false, true);
    if fresh && let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), id) {
        let n = rename.text.chars().count();
        state.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(n))));
        state.store(ui.ctx(), id);
    }
    if enter || esc {
        ui.memory_mut(|m| m.request_focus(tab));
        Some(enter)
    } else if !fresh && resp.lost_focus() {
        Some(false)
    } else {
        None
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn pane_field(
    ui: &mut Ui,
    p: &Palette,
    rect: egui::Rect,
    id: egui::Id,
    value: &mut String,
    label: &str,
    hint: &str,
    pad: f32,
    invalid: bool,
    interactive: bool,
) -> egui::Response {
    ui.painter().rect_filled(rect, radius::CONTROL, p.faint);
    if invalid {
        ui.painter().rect_stroke(rect, radius::CONTROL, egui::Stroke::new(line::HAIRLINE, p.failed), egui::StrokeKind::Inside);
    }
    let edit = rect.shrink2(egui::vec2(pad, control::INPUT_PAD_Y));
    let widget = egui::TextEdit::singleline(value)
        .id(id).font(ux::font(text::UI)).frame(egui::Frame::NONE).margin(egui::Margin::ZERO)
        .text_color(p.text).hint_text(egui::RichText::new(hint).color(p.text2))
        .desired_width(edit.width()).min_size(edit.size()).interactive(interactive);
    let resp = ui.put(edit, widget).on_hover_text(label);
    if resp.has_focus() {
        ux::focus_ring(ui.painter(), rect, p.focus);
    }
    resp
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

/// A rounded address field: a leading globe (the spinner while loading), the URL, a 2 px
/// progress line along its bottom while loading. Focusing it selects the whole text.
#[allow(clippy::too_many_arguments)]
fn address_field(ui: &mut egui::Ui, p: &Palette, edit: &mut String, id: egui::Id, size: egui::Vec2, font: egui::FontId, hint: &str, loading: bool, document: bool) -> egui::Response {
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    let radius = size.y / 2.;
    let focused = ui.memory(|m| m.has_focus(id));
    let fill = if focused { p.bg } else if p.dark { p.raised } else { widgets::blend(p.bg, p.selected, 0.55) };
    ui.painter().rect_filled(rect, radius, fill);
    if focused {
        ui.painter().rect_stroke(rect, radius, egui::Stroke::new(2., p.focus), egui::StrokeKind::Inside);
    }
    let ic = egui::pos2(rect.left() + radius.max(14.), rect.center().y);
    if loading {
        icons::spinner(ui.painter(), ic, 15., p.text2);
    } else if document {
        icons::file(ui.painter(), ic, 15., p.text2, false);
    } else {
        icons::globe(ui.painter(), ic, 15., p.text2);
    }
    let text_h = font.size + 6.;
    let inner = egui::Rect::from_min_max(
        egui::pos2(ic.x + 14., rect.center().y - text_h / 2.),
        egui::pos2(rect.right() - radius.max(10.), rect.center().y + text_h / 2.),
    );
    let r = ui.put(
        inner,
        egui::TextEdit::singleline(edit)
            .id(id)
            .interactive(!document)
            .frame(egui::Frame::NONE)
            .margin(egui::Margin::ZERO)
            .font(font)
            .hint_text(widgets::secondary(hint, p))
            .align(egui::Align2::LEFT_CENTER)
            .desired_width(inner.width()),
    );
    if r.gained_focus()
        && let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), id)
    {
        let end = edit.chars().count();
        state.cursor.set_char_range(Some(egui::text::CCursorRange::two(
            egui::text::CCursor::new(0),
            egui::text::CCursor::new(end),
        )));
        state.store(ui.ctx(), id);
    }
    if loading {
        // An indeterminate 2 px progress line in the primary colour.
        let track = egui::Rect::from_min_max(
            egui::pos2(rect.left() + radius, rect.bottom() - 2.),
            egui::pos2(rect.right() - radius, rect.bottom()),
        );
        let t = ui.input(|i| i.time);
        #[allow(clippy::cast_possible_truncation, reason = "a phase in 0..1")]
        let phase = ((t / 1.4).fract()) as f32;
        let seg = track.width() * 0.3;
        let x0 = track.left() - seg + (track.width() + seg) * phase;
        let bar = egui::Rect::from_min_max(egui::pos2(x0.max(track.left()), track.top()), egui::pos2((x0 + seg).min(track.right()), track.bottom()));
        if bar.width() > 0. {
            ui.painter().rect_filled(bar, 1., p.primary);
        }
        // The leading spinner already asks for the next frame while it is drawn.
    }
    if document { r.on_hover_text(edit.as_str()) } else { r }
}

fn draw(ui: &mut egui::Ui, app: &mut YaacApp, key: &ThreadKey) {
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
    let big_id = ui.scope_id().with(("address-big", id));
    let document = tab.artifact_name().is_some();
    let edit = app.preview_ui.edits.entry(id).or_default();
    let editing = ui.memory(|m| m.has_focus(address_id) || m.has_focus(big_id));
    if document || !editing {
        edit.clear();
        edit.push_str(tab.display_address());
    }
    let new_tab = tab.url.is_empty();
    // Shortcuts while the page or its address field has focus.
    let ours = editing || app.preview_ui.page_focus.is_some_and(|f| ui.memory(|m| m.has_focus(f)));
    let (mut back, mut forward, mut reload, mut inspect) = (false, false, false, false);
    if ours {
        ui.input_mut(|i| {
            back = i.consume_key(egui::Modifiers::ALT, egui::Key::ArrowLeft);
            forward = i.consume_key(egui::Modifiers::ALT, egui::Key::ArrowRight);
            reload = i.consume_key(egui::Modifiers::NONE, egui::Key::F5) | i.consume_key(egui::Modifiers::COMMAND, egui::Key::R);
            if !document && i.consume_key(egui::Modifiers::COMMAND, egui::Key::L) {
                app.preview_ui.focus_address = Some(id);
            }
        });
    }
    let (address, rest) = toolbar(ui, &p, |ui| {
        let has_page = page.is_some() || app.preview_ui.demo_page;
        back |= widgets::tool_button(ui, &p, p.bg, "Back (Alt+Left)", tab.back && has_page, false, |pa, c, d, col| icons::nav(pa, c, d, false, col)).clicked();
        forward |= widgets::tool_button(ui, &p, p.bg, "Forward (Alt+Right)", tab.forward && has_page, false, |pa, c, d, col| icons::nav(pa, c, d, true, col)).clicked();
        let stop = tab.loading;
        reload |= widgets::tool_button(ui, &p, p.bg, if stop { "Stop" } else { "Reload (F5)" }, has_page, false, |pa, c, d, col| {
            if stop {
                icons::stop_square(pa, c, d * 0.95, col);
            } else {
                icons::reload(pa, c, d, col);
            }
        })
        .clicked();
        ui.add_space(4.);
        let w = (ui.available_width() - 2. * 28. - 2. * 2. - 6.).max(40.);
        // On the New tab page the hint is in the large field only.
        let hint = if new_tab { "" } else { "Enter a URL or a port" };
        let r = address_field(ui, &p, edit, address_id, egui::vec2(w, 28.), theme::ui(size::UI), hint, tab.loading, document);
        ui.add_space(4.);
        external = widgets::tool_button(ui, &p, p.bg, "Open in browser", !document && !tab.url.is_empty(), false, icons::open_external).clicked();
        inspect |= widgets::tool_button(ui, &p, p.bg, "Inspect (F12)", has_page, false, icons::code).clicked();
        r
    });
    if app.preview_ui.focus_address == Some(id) && !new_tab && !document {
        address.request_focus();
        app.preview_ui.focus_address = None;
    }
    if !document && address.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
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
    let mut rest = rest;
    // An error: one line under the toolbar, with a close ×.
    if tab.error.is_some() {
        let line = egui::Rect::from_min_size(rest.min, egui::vec2(rest.width(), 30.));
        rest.min.y = line.bottom();
        let mut dismiss = false;
        ui.scope_builder(
            egui::UiBuilder::new().max_rect(line.shrink2(egui::vec2(10., 0.))).layout(egui::Layout::left_to_right(egui::Align::Center)),
            |ui| {
                ui.painter().rect_filled(line, 0., p.wash(p.failed));
                widgets::icon(ui, 14., |pa, c, d| icons::warning(pa, c, d, p.failed, p.bg));
                let text = tab.error.as_deref().unwrap_or_default();
                let g = widgets::elided(ui, text, &theme::ui(size::SMALL), p.failed, ui.available_width() - 34.);
                ui.add(egui::Label::new(g).selectable(false)).on_hover_text(text);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    dismiss = widgets::icon_button(ui, &p, 12., "Dismiss", icons::close).clicked();
                });
            },
        );
        if dismiss {
            tab.error = None;
        }
    }
    if new_tab {
        let big = egui::Rect::from_min_max(rest.min, rest.max);
        if let Some(input) = new_tab_page(ui, app, key, id, big, big_id) {
            navigate = Some(input);
        }
    }
    if let Some(input) = navigate {
        match app.browsers.navigate(&mut app.client, key, id, &input) {
            Ok(()) =>
            {
                #[cfg(feature = "preview")]
                if let Some(p) = app.preview_ui.pages.get(&id) {
                    p.navigate(&app.browsers.tab_mut(key, id).unwrap().url);
                }
            }
            Err(e) => app.browsers.tab_mut(key, id).unwrap().error = Some(e),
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

/// The demo's stand-in page (the same as the WPF renderer's screenshots).
fn demo_page(ui: &egui::Ui, rect: egui::Rect) {
    let painter = ui.painter_at(rect);
    let ink = egui::Color32::from_rgb(0x27, 0x33, 0x45);
    painter.rect_filled(rect, 0., egui::Color32::from_rgb(0xFC, 0xFC, 0xFD));
    painter.rect_filled(egui::Rect::from_min_size(rect.min, egui::vec2(rect.width(), 38.)), 0., egui::Color32::from_rgb(0xEE, 0xF1, 0xF5));
    let at = |x: f32, y: f32| rect.min + egui::vec2(x, y);
    painter.text(at(16., 19.), egui::Align2::LEFT_CENTER, "Project documentation", egui::FontId::proportional(12.), ink);
    painter.text(at(22., 86.), egui::Align2::LEFT_CENTER, "Authentication", theme::bold(20.), ink);
    painter.text(at(22., 117.), egui::Align2::LEFT_CENTER, "Development environment", egui::FontId::proportional(11.), ink);
    painter.hline((rect.left() + 22.)..=(rect.right() - 22.), rect.top() + 146., egui::Stroke::new(1., egui::Color32::from_rgb(0xD5, 0xDA, 0xE0)));
    painter.text(at(22., 180.), egui::Align2::LEFT_CENTER, "Getting started", egui::FontId::proportional(15.), ink);
    painter.text(at(22., 208.), egui::Align2::LEFT_CENTER, "Run the project and open the local preview.", egui::FontId::proportional(11.), ink);
}

/// The New tab page: a large address field, then the servers listening on the target.
fn new_tab_page(ui: &mut egui::Ui, app: &mut YaacApp, key: &ThreadKey, id: u64, rect: egui::Rect, big_id: egui::Id) -> Option<String> {
    let p = app.p;
    let width = 520_f32.min(rect.width() - 32.).max(120.);
    let left = rect.center().x - width / 2.;
    let mut y = rect.top() + rect.height() * 0.15;
    let mut navigate = None;
    let machine = app.client.state.target_name(&key.target);
    let folder = app
        .client
        .state
        .project_of(key)
        .map(|p| p.folder.as_str().to_owned())
        .or_else(|| app.client.state.summary(key).map(|s| s.cwd.as_str().to_owned()));
    let column = |ui: &mut egui::Ui, y: &mut f32, h: f32, add: &mut dyn FnMut(&mut egui::Ui)| {
        let r = egui::Rect::from_min_size(egui::pos2(left, *y), egui::vec2(width, h));
        ui.scope_builder(egui::UiBuilder::new().max_rect(r).layout(egui::Layout::left_to_right(egui::Align::Center)), |ui| add(ui));
        *y += h;
    };
    let edit = app.preview_ui.edits.entry(id).or_default();
    let mut field = None;
    column(ui, &mut y, 36., &mut |ui| {
        field = Some(address_field(ui, &p, edit, big_id, egui::vec2(width, 36.), theme::ui(size::PROSE), "Enter a URL or a port", false, false));
    });
    let field = field.unwrap();
    if app.preview_ui.focus_address == Some(id) {
        field.request_focus();
        app.preview_ui.focus_address = None;
    }
    if field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
        navigate = Some(edit.clone());
    }
    y += 28.;
    let area = app.browsers.areas.get(key).unwrap();
    column(ui, &mut y, 22., &mut |ui| {
        ui.add(egui::Label::new(egui::RichText::new(format!("Servers on {machine}")).font(theme::bold(size::SMALL)).color(p.text2)).selectable(false));
        if !area.ports_discovered {
            ui.add_space(6.);
            widgets::icon(ui, 12., |pa, c, d| icons::spinner(pa, c, d, p.text2));
        }
    });
    y += 4.;
    if let Some(e) = &area.ports_error {
        column(ui, &mut y, 22., &mut |ui| {
            ui.add(egui::Label::new(egui::RichText::new(e).font(theme::ui(size::SMALL)).color(p.failed)).truncate());
        });
    }
    if area.ports.is_empty() && area.ports_discovered {
        y += 6.;
        column(ui, &mut y, 22., &mut |ui| {
            ui.add(egui::Label::new(format!("No servers are listening on {machine}.")).selectable(false));
        });
        column(ui, &mut y, 20., &mut |ui| {
            ui.add(egui::Label::new(widgets::secondary("Start your dev server — it shows up here.", &p)).selectable(false));
        });
    }
    let rows_rect = egui::Rect::from_min_max(egui::pos2(left - 8., y), egui::pos2(left + width + 8., rect.bottom() - 8.));
    let ports = area.ports.clone();
    ui.scope_builder(egui::UiBuilder::new().max_rect(rows_rect), |ui| {
        egui::ScrollArea::vertical().id_salt(("ports", id)).auto_shrink([false, true]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.;
            for port in &ports {
                let url = crate::preview_controller::listener_url(port);
                let (r, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 38.), egui::Sense::click());
                let resp = resp.on_hover_text(format!("Open {url}"));
                if resp.hovered() || resp.has_focus() {
                    ui.painter().rect_filled(r, 6., widgets::hover_fill(&p, p.bg));
                }
                if resp.has_focus() {
                    ui.painter().rect_stroke(r, 6., egui::Stroke::new(2., p.focus), egui::StrokeKind::Inside);
                }
                let ink = if resp.hovered() { p.text } else { p.text2 };
                icons::globe(ui.painter(), egui::pos2(r.left() + 18., r.center().y), 16., ink);
                let host = url.trim_start_matches("http://").trim_end_matches('/').to_owned();
                let g = ui.fonts_mut(|f| f.layout_no_wrap(host, theme::mono(size::MONO), p.text));
                let mut x = r.left() + 36.;
                let gw = g.size().x;
                ui.painter().galley(egui::pos2(x, r.center().y - g.size().y / 2.), g, p.text);
                x += gw + 12.;
                let cwd = port.cwd.as_deref().map(|cwd| relative(folder.as_deref(), cwd));
                let detail = match (port.command.as_deref(), cwd) {
                    (Some(c), Some(d)) => format!("{c}  ·  {d}"),
                    (Some(c), None) => c.to_owned(),
                    (None, Some(d)) => d,
                    (None, None) => String::new(),
                };
                let room = r.right() - 30. - x;
                if room > 20. && !detail.is_empty() {
                    let g = widgets::elided(ui, &detail, &theme::ui(size::SMALL), p.text2, room);
                    ui.painter().galley(egui::pos2(x, r.center().y - g.size().y / 2.), g, p.text2);
                }
                icons::chevron(ui.painter(), egui::pos2(r.right() - 16., r.center().y), 12., false, ink);
                if resp.clicked() {
                    navigate = Some(url);
                }
            }
        });
    });
    navigate
}

/// A server's folder relative to the project when inside it.
fn relative(root: Option<&str>, cwd: &str) -> String {
    match root.filter(|root| yaac_core::projects::contains(root, cwd)) {
        Some(root) => {
            let rest = cwd[root.len().min(cwd.len())..].trim_start_matches(['/', '\\']);
            if rest.is_empty() { "project root".to_owned() } else { rest.to_owned() }
        }
        None => cwd.to_owned(),
    }
}

#[cfg(feature = "preview")]
fn page_ui(ui: &mut egui::Ui, app: &mut YaacApp, key: &ThreadKey, id: u64) {
    if let Some(handle) = app.browsers.open_ready(key, id, || {}) {
        let tab = app.browsers.tab_mut(key, id).unwrap();
        app.preview_ui.pages.insert(
            id,
            yaac_preview::Preview::from_tab(handle, &tab.url, ui.ctx()),
        );
    }
    if let Some(p) = app.preview_ui.pages.get_mut(&id) {
        p.devtools_title = format!(
            "DevTools · {} · {}",
            p.state.title,
            app.client.state.target_name(&key.target)
        );
        let frame = p.ui(ui);
        app.preview_ui.page_focus = Some(frame.id);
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
    fn pane_tabs_move_keyboard_focus_then_activate_the_focused_tab() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let thread = yaac_core::demo::threads::orchestrator();
        let first = app.browsers.insert(&thread);
        let middle = app.browsers.insert(&thread);
        let last = app.browsers.insert(&thread);
        app.browsers.select(&thread, first);
        let frame = |app: &mut YaacApp, events, focus: Option<u64>| {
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
