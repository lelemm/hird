//! The Commander (D130) and the window's one keyboard dispatcher (D131).
//!
//! Every key the window handles globally is looked up in the command table
//! ([`hird_core::commands`]) through the user's bindings; the scattered key checks are gone.
//! Keys that belong to one place stay there: Enter, Shift+Enter, Ctrl+Enter and Esc in the
//! composer, Enter and Esc on the focused request card, Ctrl+V and Ctrl+C in fields.
//!
//! A plain chord (F2, Delete) never fires while a text field has focus; a chord with Ctrl or
//! Alt does, except the keys text editing itself uses (Ctrl+Delete, Ctrl+A, Ctrl+←…).
//!
//! The Commander is a centred overlay: a search field over the list, rows in the shared menu
//! style (name, its explanation in the secondary colour, the key on the right). Commands that
//! take an argument continue in it as a sub-list. It draws only when a frame happens anyway and
//! asks for none of its own, so it costs nothing while it sits open.

use egui::{self, Event, Key, Modifiers, Rect, Sense, pos2, vec2};
use hird_core::ThreadKey;
pub(crate) use hird_core::commander::Row;
use hird_core::commander::{self as view, Entry};
use hird_core::commands::{self as cmds, Cmd, Ctx, StepKind, StepValue};
use hird_core::design::{commander as metric, icon, line, menu, row, scroll, space, text};
use hird_core::history::Place;
use hird_core::keys::{Chord, MouseButton};
use hird_core::state::Selection;
use hird_protocol::ItemId;

use crate::app::{Action, HirdApp};
use crate::theme::size;
use crate::{ux, ux_side};
use crate::ux_side::{MenuKeys, MenuNav};

/// The smallest and largest interface size (points of body text), as in Appearance.
pub(crate) const ZOOM_MIN: f32 = 11.0;
pub(crate) const ZOOM_MAX: f32 = 18.0;
const ZOOM_STEP: f32 = 0.5;

/// The Commander while it is open.
#[derive(Clone, Debug, Default)]
pub(crate) struct CommanderUi {
    /// What is typed.
    pub query: String,
    /// The highlighted entry, including section headers in the index.
    menu: MenuKeys,
    /// The catalogue state to return to when this step was entered from a result.
    root: Option<(String, Cmd, bool)>,
    /// A command to reveal by id when restoring the root's selection.
    cursor_at: Option<Cmd>,
    /// The widget that owned the keyboard when the palette opened.
    opener: Option<egui::Id>,
    /// Shift+Tab has moved the keyboard from the query to the step's back button.
    back_focused: bool,
    /// The command whose choice is being made, and which.
    pub step: Option<(Cmd, StepKind)>,
    /// The request card that had focus when it opened (Allow and Deny act on it only).
    card: Option<(ThreadKey, ItemId)>,
    /// Scroll the highlighted row into view on the next frame.
    reveal: bool,
    /// The keys it took this frame, before anything else could (Settings and the composer
    /// also listen for Esc and Enter).
    keys: Keys,
}

#[cfg(test)]
impl CommanderUi {
    /// Tests: the highlighted entry.
    pub(crate) fn cursor(&self) -> Option<usize> {
        self.menu.cursor
    }

    /// Tests: the query field's widget.
    pub(crate) fn query_widget() -> egui::Id {
        query_id()
    }
}

/// Arrows, Enter, Esc and Backspace-on-empty, taken by the dispatcher.
#[derive(Clone, Copy, Debug, Default)]
struct Keys {
    nav: MenuNav,
    esc: bool,
    back: bool,
}

impl CommanderUi {
    pub(crate) fn at(step: Option<(Cmd, StepKind)>, card: Option<(ThreadKey, ItemId)>) -> Self {
        Self { step, card, reveal: true, ..Self::default() }
    }

    pub(crate) fn card(&self, app: &HirdApp) -> Option<&ItemId> {
        let (thread, item) = self.card.as_ref()?;
        let state = &app.client.state;
        (!app.ui.settings && state.selected_thread() == Some(thread) && state.may_answer(thread))
            .then_some(item)
    }

    pub(crate) fn back(mut self) -> Self {
        let mut root = Self::at(None, self.card);
        root.opener = self.opener;
        if let Some((query, cmd, by_keys)) = self.root.take() {
            root.query = query;
            root.cursor_at = Some(cmd);
            root.menu.by_keys = by_keys;
        }
        root
    }

    pub(crate) fn open(step: Option<(Cmd, StepKind)>, card: Option<(ThreadKey, ItemId)>, ctx: &egui::Context) -> Self {
        let mut palette = Self::at(step, card);
        palette.opener = ctx.memory(|m| m.focused());
        palette.set_cursor_mode(ux_side::last_input_was_key(ctx));
        palette
    }

    pub(crate) fn native_cursor(&self) -> (Option<&'static str>, bool) {
        (self.cursor_at.map(|cmd| cmds::def_of(cmd).id), self.menu.by_keys)
    }

    pub(crate) fn scene_cursor(&mut self, command: Cmd, by_keys: bool) {
        self.cursor_at = Some(command);
        self.set_cursor_mode(by_keys);
    }

    pub(crate) fn set_cursor_mode(&mut self, by_keys: bool) {
        self.menu.by_keys = by_keys;
    }

    fn return_focus(&self, ctx: &egui::Context) {
        ctx.memory_mut(|m| {
            m.surrender_focus(query_id());
            m.surrender_focus(back_id());
            if let Some(id) = self.opener {
                m.request_focus(id);
            }
        });
    }
}

/// "Collapse the sidebar (Ctrl+B)": a hover text with the command's key as bound now.
pub(crate) fn tip(app: &HirdApp, text: &str, cmd: Cmd) -> String {
    let k = app.ui.bindings.label(cmd);
    if k.is_empty() { text.to_owned() } else { format!("{text} ({k})") }
}

/// The chord an egui key press is.
pub(crate) fn chord_of(key: Key, m: Modifiers) -> Chord {
    Chord::key(m.command || m.ctrl, m.shift, m.alt, key.name())
}

pub(crate) fn selected_terminal_key(app: &HirdApp) -> Option<ThreadKey> {
    if app.ui.settings { return None; }
    let st = &app.client.state;
    cmds::terminal_panel_key(st, st.selected_thread(), match st.selection {
        Selection::NewThread(id) => Some(id),
        _ => None,
    })
}

/// The window's view of things the command table needs.
pub(crate) fn with_ctx<R>(app: &HirdApp, card: Option<&ItemId>, f: impl FnOnce(&Ctx<'_>) -> R) -> R {
    let st = &app.client.state;
    let thread = match &st.selection {
        Selection::Thread(k) if !app.ui.settings => Some(k),
        _ => None,
    };
    let draft = match &st.selection {
        Selection::NewThread(id) if !app.ui.settings => Some(*id),
        _ => None,
    };
    let exists = |p: &Place| app.place_exists(p);
    let terminal_key = cmds::terminal_panel_key(st, thread, draft);
    let shells: Vec<(String, String)> = match terminal_key.as_ref().and_then(|k| app.browsers.terms.shells.get(&k.target)) {
        Some(crate::terminal::Shells::Ready(list)) => list.iter().map(|s| (s.path.clone(), s.name.clone())).collect(),
        _ => Vec::new(),
    };
    let terminal = hird_core::commands::TerminalCtx {
        shells: &shells,
        open: terminal_key.as_ref().is_some_and(|k| app.browsers.terms.panel_open(k)),
        any: terminal_key.as_ref().and_then(|k| app.browsers.terms.panel(k)).is_some_and(|p| !p.tabs.is_empty()),
    };
    let ctx = Ctx {
        state: st,
        now: app.now(),
        thread,
        draft,
        can_back: app.ui.history.can_back(&exists),
        can_forward: app.ui.history.can_forward(&exists),
        has_tray: app.shell.has_tray(),
        grouping: app.ui.grouping,
        ordering: app.ui.ordering,
        discovery: Some(cmds::DiscoveryCtx {
            prefs: &app.ui.sidebar_discovery, folded: &app.ui.collapsed_groups,
        }),
        archived_open: app.ui.archived_open,
        docked: app.ui.panel == hird_core::agents::PanelMode::Docked,
        theme: app.ui.theme,
        zoom: (app.ui.font_size, ZOOM_MIN, ZOOM_MAX),
        host_windows: app.host_windows,
        focused_card: card,
        list_selected: app.ui.list_sel.len(),
        terminal,
        fullscreen_tabs: thread.is_some_and(|k| app.browsers.can_switch_tabs(k)),
        input: app.ui.input,
    };
    f(&ctx)
}

/// The sidebar's sections as listed now (tests: a row's id).
#[cfg(test)]
pub(crate) fn sidebar_sections(app: &HirdApp) -> Vec<hird_core::sidebar::Section> {
    let map = hird_core::attention::AttentionMap::compute(&app.client.state);
    crate::sidebar::window_sections(app, &map, app.now())
}

/// The threads in the sidebar's order, as listed now.
pub(crate) fn sidebar_order(app: &HirdApp) -> Vec<hird_core::ThreadKey> {
    if let Some(order) = crate::view_controller::sidebar_view::search_order(app) {
        return order;
    }
    let map = hird_core::attention::AttentionMap::compute(&app.client.state);
    hird_core::bulk::listed_once(crate::sidebar::window_sections(app, &map, app.now())
        .into_iter()
        .flat_map(|s| s.visible_rows().iter().chain(s.settled_rows.iter().filter(|_| crate::sidebar::settled_visible(app, &s, &app.ui.search))).map(|r| r.key.clone()).collect::<Vec<_>>()))
}

/// The keyboard, once per frame, before anything is drawn: takes the shortcuts' keys (no
/// focused field sees them); their commands run from `run_pending`.
pub(crate) fn dispatch(app: &mut HirdApp, ctx: &egui::Context) {
    // The request card that has focus (last frame's), for the Commander's Allow and Deny.
    let card = app.ui.card_focus.take();
    // Settings → Keyboard is recording a chord: the next press is that chord — while the
    // recorder is on screen; off screen, capture ends (it never takes a key unseen).
    if app.ui.set.keys.recording.is_some() {
        if !crate::keyboard::recorder_on_screen(app, ctx) {
            app.ui.set.keys.recording = None;
        } else {
            if let Some(c) = crate::keyboard::capture(app, ctx) {
                crate::keyboard::commit(app, c);
            }
            return;
        }
    }
    // A focused terminal gets every key except the terminal commands (docs/13-terminal.md#the-tab).
    let in_terminal = crate::terminal_ui::focused(ctx);
    // Ctrl+V arrives as a key (`clipboard_shortcuts` is off): see `HirdApp::paste`.
    let paste = !in_terminal && ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::V) || i.consume_key(Modifiers::NONE, Key::Paste) || (cfg!(windows) && i.consume_key(Modifiers::SHIFT, Key::Insert)));
    if paste {
        // Read when the shortcuts act (`HirdApp::run_shortcuts`), for the field that takes it then.
        app.ui.paste_pending = true;
    }
    // A dialog owns the keyboard: no window key reaches what is under it.
    if crate::ux_dialog::any_open(ctx) {
        return;
    }
    // An open preference selector owns navigation, type-ahead and Escape until it closes.
    if matches!(app.ui.menu, Some(crate::app::Menu::Preference(_) | crate::app::Menu::SettingsPages)) {
        return;
    }
    let in_text = ctx.text_edit_focused();
    if let Some(c) = &mut app.ui.commander {
        let empty_step = c.query.is_empty() && c.step.is_some();
        let back_focused = c.step.is_some() && (c.back_focused || ctx.memory(|m| m.has_focus(back_id())));
        let (keys, focus) = ctx.input_mut(|i| {
            let back_tab = i.consume_key(Modifiers::SHIFT, Key::Tab);
            let tab = i.consume_key(Modifiers::NONE, Key::Tab);
            let focus = (back_tab || tab).then(|| {
                if back_tab && c.step.is_some() && !back_focused { back_id() } else { query_id() }
            });
            let back = (back_focused && (i.consume_key(Modifiers::NONE, Key::Enter) | i.consume_key(Modifiers::NONE, Key::Space)))
                || (empty_step && i.consume_key(Modifiers::NONE, Key::Backspace));
            (Keys {
                nav: MenuNav::take(i, false),
                esc: i.consume_key(Modifiers::NONE, Key::Escape),
                back,
            }, focus)
        });
        c.keys = keys;
        if let Some(id) = focus {
            c.back_focused = id == back_id();
            ctx.memory_mut(|m| m.request_focus(id));
        }
    }
    let commander_open = app.ui.commander.is_some();
    let reading_file = !commander_open && app.preview_ui.file_focus.is_some_and(|id| ctx.memory(|m| m.has_focus(id)));
    let bindings = &app.ui.bindings;
    // Each command pressed, and whether its chord still works with the caret in a text field
    // (only then may it put the caret in the composer: a plain key pressed again must reach
    // the command, not the draft).
    let mut hits: Vec<(Cmd, bool)> = Vec::new();
    ctx.input_mut(|i| {
        i.events.retain(|e| {
            // This chord acts on the focused file selection before the global attachment shortcut.
            if reading_file && matches!(e, Event::Key { key: Key::A, modifiers, .. } if modifiers.ctrl && modifiers.shift && !modifiers.alt) {
                return true;
            }
            let (chord, repeat) = match e {
                Event::Key { key, pressed: true, modifiers, repeat, .. } => (chord_of(*key, *modifiers), *repeat),
                Event::PointerButton { button: egui::PointerButton::Extra1, pressed: true, .. } => (Chord::mouse(MouseButton::Back), false),
                Event::PointerButton { button: egui::PointerButton::Extra2, pressed: true, .. } => (Chord::mouse(MouseButton::Forward), false),
                _ => return true,
            };
            let cmd = bindings.resolve(&chord).or_else(|| if chord.shift { bindings.resolve(&chord.without_shift()) } else { None });
            let Some(cmd) = cmd else { return true };
            if in_terminal && !bindings.works_in_terminal(cmd) {
                return true;
            }
            if in_text && !chord.works_in_text() {
                return true;
            }
            // While the Commander is open its own key closes it; every other key belongs to it.
            if commander_open && cmd != Cmd::Commander {
                return true;
            }
            // Held keys repeat only where repeating means something.
            if repeat && !matches!(cmd, Cmd::NextThread | Cmd::PrevThread | Cmd::ZoomIn | Cmd::ZoomOut) {
                return false;
            }
            hits.push((cmd, chord.works_in_text()));
            false
        });
    });
    // They act right after (`run_pending`), once the paste and the tab switcher have taken theirs.
    app.ui.pending_commands.extend(hits.into_iter().map(|(cmd, type_after)| (cmd, type_after, card.clone())));
    if app.ui.menu.is_some() && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
        app.ui.menu = None;
    }
}

/// Runs the commands the dispatcher matched this pass — none when a dialog owns the window
/// (`owned`): those keys are the dialog's.
pub(crate) fn run_pending(app: &mut HirdApp, ctx: &egui::Context, owned: bool, actions: &mut Vec<Action>) {
    let pending = std::mem::take(&mut app.ui.pending_commands);
    if owned {
        return;
    }
    for (cmd, type_after, card) in pending {
        if cmd == Cmd::Commander && let Some(palette) = app.ui.commander.take() {
            palette.return_focus(ctx);
            continue;
        }
        let avail = with_ctx(app, card.as_ref(), |c| cmds::availability(cmd, c));
        if avail.enabled() {
            run(app, ctx, cmd, card, type_after, actions);
        }
    }
}

/// Consume a configured key while a surface owns the keyboard.
pub(crate) fn consume_bound(ctx: &egui::Context, app: &HirdApp, command: Cmd) -> bool {
    ctx.input_mut(|input| {
        let count = input.events.len();
        input.events.retain(|event| {
            let Event::Key { key, pressed: true, repeat: false, modifiers, .. } = event else {
                return true;
            };
            app.ui.bindings.resolve(&chord_of(*key, *modifiers)) != Some(command)
        });
        input.events.len() != count
    })
}

/// Run a command (it is enabled). A command with a choice opens the Commander at it.
/// `type_after`: a command that opens a thread may put the caret in its composer.
pub(crate) fn run(app: &mut HirdApp, ctx: &egui::Context, cmd: Cmd, card: Option<ItemId>, type_after: bool, actions: &mut Vec<Action>) {
    let before = actions.len();
    let d = cmds::def_of(cmd);
    let thread = app.client.state.selected_thread().cloned().filter(|_| !app.ui.settings);
    let terminal_key = selected_terminal_key(app);
    // Unmute needs no choice; every other step opens in the Commander.
    let muted = thread.as_ref().is_some_and(|k| app.client.state.is_muted(k, app.now()));
    if cmd == Cmd::NewTerminalWithShell
        && let Some(k) = &terminal_key
    {
        app.browsers.terms.shells(&mut app.client, &k.target);
    }
    if let Some(step) = d.step
        && !(cmd == Cmd::Mute && muted)
    {
        app.ui.commander = Some(CommanderUi::open(Some((cmd, step)), thread.zip(card), ctx));
        return;
    }
    app.ui.menu = None;
    let st = &app.client.state;
    match cmd {
        Cmd::Commander => app.ui.commander = Some(CommanderUi::open(None, thread.zip(card), ctx)),
        Cmd::SearchThreads => {
            crate::sidebar::search(app, ctx, None);
            if app.ui.settings {
                actions.push(Action::Settings(false));
            }
        }
        Cmd::GoToDesktops => {
            app.ui.sidebar_tab = hird_core::schedules::SidebarTab::Desktops;
            if app.ui.settings { actions.push(Action::Settings(false)); }
            crate::sidebar::reveal(app, ctx, "desktops");
        }
        Cmd::GoToSchedules => {
            // The Schedules tab (P627), with the sidebar shown.
            app.ui.sidebar_tab = hird_core::schedules::SidebarTab::Schedules;
            if app.ui.settings {
                actions.push(Action::Settings(false));
            }
            // On a narrow window the strip is forced whatever `collapsed` says: open the drawer.
            crate::sidebar::reveal(app, ctx, "schedules");
        }
        Cmd::NeedsNext => actions.push(Action::NeedsNext),
        Cmd::JumpToBottom => {
            if let Some(key) = app.client.state.selected_thread().cloned()
                && app.client.state.transcripts.get(&key).is_some_and(|t| t.history_away)
            {
                app.apply(vec![Action::LatestHistory(key)]);
            } else {
                app.ui.scroll_end = true;
            }
        }
        Cmd::PrevMessage | Cmd::NextMessage => {
            if let Some(k) = &thread {
                crate::timeline::go(app, k, cmd == Cmd::NextMessage);
            }
        }
        Cmd::NextUnseen => {
            let next = cmds::next_unseen(st, &sidebar_order(app), thread.as_ref()).or_else(|| {
                if app.ui.platform != hird_core::input::Platform::Android { return None; }
                // Search, filters, and collapsed groups can hide every unseen conversation in the list.
                st.threads.iter()
                    .filter(|(key, _)| st.is_unseen(key) && Some(*key) != thread.as_ref())
                    .max_by_key(|(key, row)| (hird_core::time::secs(&row.summary.updated_at), *key))
                    .map(|(key, _)| key.clone())
            });
            if let Some(k) = next {
                actions.push(Action::Open(k));
            }
        }
        Cmd::NextThread | Cmd::PrevThread => {
            let delta = if cmd == Cmd::NextThread { 1 } else { -1 };
            // From the very row last clicked or moved to: grouped by tag, the open thread may
            // be listed under several tags, and the next row is the one after that row.
            let from_row = (app.ui.list_sel.is_empty() && crate::view_controller::sidebar_view::search_order(app).is_none())
                .then(|| thread.as_ref().and_then(|t| app.ui.list_sel.head_row(&app.ui.list_order, t)))
                .flatten();
            if let (Some(_), Some(current)) = (from_row, thread.as_ref()) {
                // The rows as they are now (the list may not have been drawn since: folded,
                // or between frames); the head follows its row to its new place.
                let map = hird_core::attention::AttentionMap::compute(&app.client.state);
                let secs = crate::sidebar::window_sections(app, &map, app.now());
                let (rows, sections) = crate::sidebar::list_rows(app, &secs);
                crate::sidebar::set_list_order(app, rows, sections);
                let order = std::mem::take(&mut app.ui.list_order);
                match app.ui.list_sel.head_row(&order, current) {
                    Some(at) => {
                        let mut i = at;
                        let next = loop {
                            let Some(j) = i.checked_add_signed(delta).filter(|j| *j < order.len()) else { break None };
                            if order[j] != *current { break Some(j) }
                            i = j;
                        };
                        if let Some(j) = next {
                            // A plain click on that row (nothing is selected): it becomes where
                            // the next step starts.
                            app.ui.list_sel.click_at(&order, j, hird_core::bulk::Click::Plain, None);
                            actions.push(Action::Open(order[j].clone()));
                        }
                        app.ui.list_order = order;
                    }
                    None => {
                        app.ui.list_order = order;
                        if let Some(k) = cmds::step_in_list(&sidebar_order(app), thread.as_ref(), delta) {
                            actions.push(Action::Open(k));
                        }
                    }
                }
            } else if let Some(k) = cmds::step_in_list(&sidebar_order(app), thread.as_ref(), delta) {
                actions.push(Action::Open(k));
            }
        }
        Cmd::Back => actions.push(Action::Nav(-1)),
        Cmd::Forward => actions.push(Action::Nav(1)),
        Cmd::Parent => {
            if let Some(k) = thread.as_ref().and_then(|k| cmds::parent_of(st, k)) {
                actions.push(Action::Open(k));
            }
        }
        Cmd::Settings => actions.push(Action::Settings(true)),
        Cmd::NewThread => actions.push(Action::NewThread),
        Cmd::NewInProject => {
            if let Some(k) = thread {
                actions.push(Action::NewInProject(k));
            }
        }
        Cmd::Rename | Cmd::CopyId => {
            if let Some(k) = thread {
                let a = if cmd == Cmd::Rename { hird_core::thread_menu::MenuAction::Rename } else { hird_core::thread_menu::MenuAction::CopyId };
                crate::sidebar::run_menu_action(app, ctx, &k, a, actions);
            }
        }
        Cmd::Pin => {
            if let Some(k) = thread {
                let on = st.is_pinned(&k);
                actions.push(Action::SetPinned(k, !on));
            }
        }
        Cmd::Mute => {
            if let Some(k) = thread {
                actions.push(Action::SetMuted(k, false));
            }
        }
        Cmd::Archive => {
            if let Some(k) = thread {
                let archived = st.summary(&k).is_some_and(|s| s.archived);
                actions.push(if archived { Action::Unarchive(k) } else { Action::OpenArchive(k) });
            }
        }
        Cmd::Delete => {
            if let Some(k) = thread {
                actions.push(Action::OpenDelete(k));
            }
        }
        Cmd::ArchiveSelected => actions.push(Action::OpenBulkArchive(app.ui.list_sel.in_order(&app.ui.list_order))),
        Cmd::MuteSelected => actions.push(Action::OpenBulkMute(app.ui.list_sel.in_order(&app.ui.list_order))),
        Cmd::MarkAllRead => {
            let unread = hird_core::sidebar::all_unseen_keys(&app.client.state);
            if !unread.is_empty() {
                actions.push(Action::MarkRead(unread));
            }
        }
        Cmd::MoveSelected => actions.push(Action::OpenMove(app.ui.list_sel.in_order(&app.ui.list_order), None)),
        Cmd::MoveThread => {
            if let Some(k) = thread {
                actions.push(Action::OpenMove(vec![k], None));
            }
        }
        Cmd::ClearSelection => actions.push(Action::ClearSelection),
        Cmd::Dismiss => {
            if let Some(k) = thread {
                let d = st.is_dismissed(&k);
                actions.push(Action::Dismiss(k, !d));
            }
        }
        Cmd::DismissAllTemp => {
            if let Some(k) = thread
                && let Some(cwd) = st.summary(&k).map(|s| s.cwd.clone())
            {
                for other in st.threads.keys() {
                    if other.target == k.target && st.project_of(other).is_none() && st.summary(other).is_some_and(|s| s.cwd == cwd) {
                        actions.push(Action::Dismiss(other.clone(), true));
                    }
                }
            }
        }
        Cmd::Fork => {
            if let Some(k) = thread {
                actions.push(Action::OpenFork(k));
            }
        }
        Cmd::TakeOver => {
            if let Some(k) = thread {
                actions.push(Action::TakeOver(k));
            }
        }
        Cmd::CheckLatest => {
            if let Some(k) = thread {
                actions.push(Action::CheckLatest(k));
            }
        }
        Cmd::ContinueBudget => {
            if let Some(r) = thread.as_ref().and_then(|k| hird_core::agents::root_of(st, k)) {
                actions.push(Action::ContinueBudget(r));
            }
        }
        Cmd::FocusComposer => app.ui.focus_composer = true,
        Cmd::Send | Cmd::SendNow => match (&thread, &st.selection) {
            (Some(k), _) if cmd == Cmd::SendNow => actions.push(Action::SendNow(k.clone())),
            (Some(k), _) => actions.push(Action::Send(k.clone())),
            (None, Selection::NewThread(id)) => actions.push(Action::StartDraft(*id)),
            _ => {}
        },
        Cmd::NewLine => {
            if let Some(k) = &thread {
                app.client.state.drafts.entry(k.clone()).or_default().text.push('\n');
            } else if let Selection::NewThread(id) = st.selection
                && let Some(d) = app.client.state.new_threads.iter_mut().find(|d| d.id == id)
            {
                d.draft.text.push('\n');
            }
            app.ui.focus_composer = true;
        }
        Cmd::Stop => {
            if let Some(k) = thread {
                actions.push(Action::Stop(k));
            }
        }
        Cmd::Attach => {
            if let Some(d) = app.open_composer() {
                actions.push(Action::AttachPick(d));
            }
        }
        Cmd::Paste => {
            app.ui.focus_composer = true;
            let target = app.paste_owner(ctx);
            app.paste_into(app.open_composer(), Some(target));
        }
        Cmd::Fast => {
            let on = with_ctx(app, None, |c| cmds::control_row(c).and_then(|r| r.fast).map(|f| f.on || f.ultrafast_on));
            match (on, &thread, &app.client.state.selection) {
                (Some(on), Some(k), _) => actions.push(Action::SetFast(k.clone(), !on)),
                (Some(on), None, Selection::NewThread(id)) => actions.push(Action::DraftFast(*id, !on)),
                _ => {}
            }
        }
        Cmd::AllowOnce | Cmd::AllowSession | Cmd::Deny => {
            let picked = with_ctx(app, card.as_ref(), |c| cmds::card_decision(c, cmd));
            if let Some((key, request, d)) = picked {
                let verb = if cmd == Cmd::Deny { "Denied" } else { "Allowed" };
                actions.push(Action::Respond {
                    viewing: thread.clone().unwrap_or_else(|| key.clone()), key,
                    request,
                    response: hird_protocol::RequestResponse::Approval(hird_protocol::ApprovalAnswer { decision: d.id.clone(), reason: None }),
                    summary: format!("{} ({verb})", d.label),
                });
            }
        }
        Cmd::AnswerQuestion => {
            if let Some(id) = with_ctx(app, None, |ctx| cmds::question_card(ctx)) {
                app.ui.scroll_to = Some(id.clone());
                app.ui.focus_card = Some(id);
            }
        }
        Cmd::OpenPr | Cmd::CopyPrLink => {
            let url = thread.as_ref().and_then(|k| hird_core::pr::badge_of(st, k)).and_then(|b| b.primary).map(|p| p.url).filter(|u| !u.is_empty());
            if let Some(url) = url {
                if cmd == Cmd::OpenPr {
                    actions.push(Action::OpenUrl(url));
                } else {
                    ctx.copy_text(url);
                }
            }
        }
        Cmd::CreatePr => {
            if let Some(k) = thread {
                actions.push(Action::OpenCreatePr(k));
            }
        }
        Cmd::ToggleSidebar => crate::sidebar::toggle(app, ctx, None),
        Cmd::Dock => {
            let docked = app.ui.panel == hird_core::agents::PanelMode::Docked;
            actions.push(Action::Panel(if docked { hird_core::agents::PanelInput::Undock } else { hird_core::agents::PanelInput::Dock }));
        }
        Cmd::UnseenFirst => app.ui.ordering.unseen_first = !app.ui.ordering.unseen_first,
        Cmd::NeedsFirst => app.ui.ordering.needs_first = !app.ui.ordering.needs_first,
        Cmd::RunningOnly => app.ui.ordering.running_only = !app.ui.ordering.running_only,
        Cmd::PinnedVisible => app.ui.ordering.pinned_visible = !app.ui.ordering.pinned_visible,
        Cmd::ShowDismissed => app.ui.grouping.show_dismissed = !app.ui.grouping.show_dismissed,
        Cmd::ShowArchived => app.ui.archived_open = !app.ui.archived_open,
        Cmd::ZoomIn => app.ui.font_size = (app.ui.font_size + ZOOM_STEP).min(ZOOM_MAX),
        Cmd::ZoomOut => app.ui.font_size = (app.ui.font_size - ZOOM_STEP).max(ZOOM_MIN),
        Cmd::ZoomReset => app.ui.font_size = size::UI,
        Cmd::ExpandAll => {
            if let Some(k) = thread {
                let map = hird_core::attention::AttentionMap::compute(&app.client.state);
                hird_core::activity::expand_all(&app.client.state, &map, &k, &mut app.ui.expansion);
                if let Some(t) = app.client.state.transcripts.get(&k) {
                    app.ui.worked.open_all(&k, t);
                }
            }
        }
        Cmd::CollapseAll => {
            if let Some(k) = thread {
                hird_core::activity::collapse_all(&app.client.state, &k, &mut app.ui.expansion);
                app.ui.worked.close_all(&k);
                if app.client.state.focus_item.as_ref().is_some_and(|(thread, _)| thread == &k) {
                    app.client.state.focus_item = None;
                    app.ui.scroll_to = None;
                }
            }
        }
        Cmd::CopySelection => ctx.send_viewport_cmd(egui::ViewportCommand::RequestCopy),
        Cmd::CopyMessage => {
            if let Some(text) = thread.as_ref().and_then(|k| cmds::last_agent_message(st, k)) {
                ctx.copy_text(text);
            }
        }
        Cmd::AddSsh => {
            actions.push(Action::SettingsPage(hird_core::settings::Page::Targets));
            app.ui.set.ssh = Some(crate::settings::SshPanel::new(app.now(), None));
            app.ui.set.revoke = None;
        }
        Cmd::AddWsl => actions.push(Action::SettingsPage(hird_core::settings::Page::Targets)),
        Cmd::Renderer => actions.push(Action::SettingsPage(hird_core::settings::Page::Window)),
        Cmd::HideToTray => app.shell.hide(ctx),
        Cmd::ToggleTerminalPanel => {
            if let Some(k) = &terminal_key
                && let Err(e) = app.browsers.toggle_terminal_panel(&app.client, k)
            {
                app.browsers.notice = Some(e);
            }
        }
        Cmd::NewTerminal => {
            if let Some(k) = &terminal_key
                && let Err(e) = app.browsers.new_panel_terminal(&app.client, k, None)
            {
                app.browsers.notice = Some(e);
            }
        }
        Cmd::NextTerminal | Cmd::PrevTerminal => {
            if let Some(k) = &terminal_key {
                app.browsers.terms.panel_cycle(k, cmd == Cmd::NextTerminal);
            }
        }
        Cmd::MaximiseTerminalPanel => {
            if let Some(k) = &terminal_key {
                app.browsers.terms.panel_maximise(k);
            }
        }
        Cmd::CycleFullscreenTabs => {
            if let Some(k) = &thread && app.browsers.cycle_tab(k) {
                app.browsers.finish_tab_switch(k, true);
            }
        }
        Cmd::Quit => {
            // With the tray in use, Quit is the tray's Quit. Without it, the window asks first.
            if app.shell.has_tray() && app.ui.tray_on_close {
                app.shell.quit(ctx);
            } else {
                app.ui.quit_confirm = true;
            }
        }
        // The steps were opened above.
        Cmd::FindThread
        | Cmd::History
        | Cmd::Related
        | Cmd::SettingsPage
        | Cmd::Model
        | Cmd::Effort
        | Cmd::Mode
        | Cmd::Agents
        | Cmd::Grouping
        | Cmd::DiscoveredSessions
        | Cmd::Order
        | Cmd::Theme
        | Cmd::Retry
        | Cmd::StartWsl
        | Cmd::TargetEnable
        | Cmd::RefreshProviders
        | Cmd::BrowserOnMachine
        | Cmd::NewTerminalWithShell => {}
    }
    // A command that went to a thread leaves the caret in its composer (D149).
    let navigates = matches!(cmd, Cmd::NeedsNext | Cmd::NextUnseen | Cmd::NextThread | Cmd::PrevThread | Cmd::Back | Cmd::Forward | Cmd::Parent);
    if navigates && type_after && actions.len() > before {
        actions.push(Action::TypeHere);
    }
}

/// What choosing a step's row does.
pub(crate) fn run_step(app: &mut HirdApp, cmd: Cmd, value: StepValue, actions: &mut Vec<Action>) {
    let st = &app.client.state;
    let thread = st.selected_thread().cloned().filter(|_| !app.ui.settings);
    let draft = match st.selection {
        Selection::NewThread(id) if !app.ui.settings => Some(id),
        _ => None,
    };
    match value {
        // A thread picked here is opened to be typed in (D149).
        StepValue::Thread(k) => actions.extend([Action::Open(k), Action::TypeHere]),
        StepValue::Nav(n) => actions.extend([Action::Nav(n), Action::TypeHere]),
        StepValue::Page(p) => actions.push(Action::SettingsPage(p)),
        StepValue::Model(inst, model) => match (thread, draft) {
            (Some(k), _) => actions.push(Action::SetModel(k, model)),
            (None, Some(id)) => actions.push(Action::DraftModel(id, inst, model)),
            _ => {}
        },
        StepValue::Effort(e) => match (thread, draft) {
            (Some(k), _) => actions.push(Action::SetEffort(k, e)),
            (None, Some(id)) => actions.push(Action::DraftEffort(id, e)),
            _ => {}
        },
        StepValue::Mode(m) => match (thread, draft) {
            (Some(k), _) => actions.push(Action::ChooseMode(hird_core::mode_confirm::ModeTarget::Thread(k), m)),
            (None, Some(id)) => actions.push(Action::ChooseMode(hird_core::mode_confirm::ModeTarget::Draft(id), m)),
            _ => {}
        },
        StepValue::Agents(pol) => {
            if let Some(k) = thread {
                actions.push(Action::SetAgents(k, pol));
            }
        }
        StepValue::MuteFor(secs) => {
            if let Some(k) = thread {
                let until = secs.map(|s| app.now() + s);
                actions.push(Action::MuteUntil(k, until));
            }
        }
        StepValue::MoveTo(dest) => {
            if let Some(k) = thread {
                actions.push(Action::OpenMove(vec![k], Some(dest)));
            }
        }
        StepValue::MuteDate => {
            if let Some(k) = thread {
                actions.push(Action::OpenMute(k, false));
            }
        }
        StepValue::Order(o) => app.ui.ordering.order = o,
        StepValue::DiscoveredSessions(section) => {
            let map = hird_core::attention::AttentionMap::compute(st);
            let selected = crate::sidebar::sections_for_query(app, &map, app.now(), "")
                .into_iter().find(|s| s.id == section
                    && (s.kind == hird_core::sidebar::SectionKind::DiscoveredSessions
                        || s.discovery.as_ref().is_some_and(|d| d.count > 0)));
            if let Some(selected) = selected {
                crate::sidebar::toggle_discovered_sessions(app, &selected);
            }
        }
        StepValue::Grouping(f) => {
            app.ui.grouping.toggle(f.level());
        }
        StepValue::Theme(t) => actions.push(Action::Theme(t)),
        StepValue::Retry(t) => actions.push(Action::Retry(t)),
        StepValue::TargetEnabled(t, on) => actions.push(Action::TargetEnabled(t, on)),
        StepValue::Refresh(t) => actions.push(Action::RefreshProviders(t, None)),
        StepValue::TargetBrowser(pairing) => {
            if let Some(k) = app.client.state.selected_thread().cloned() {
                crate::preview_ui::add_pane_tab(app, &k, hird_core::pane_view::PaneChoice::TargetBrowser(pairing));
            }
        }
        StepValue::Shell(path, name) => {
            if let Some(k) = selected_terminal_key(app)
                && let Err(e) = app.browsers.new_panel_terminal(&app.client, &k, Some(hird_protocol::TerminalShell { path, name }))
            {
                app.browsers.notice = Some(e);
            }
        }
    }
    let _ = cmd;
}

pub(crate) fn rows(app: &HirdApp, c: &CommanderUi) -> Vec<Row> {
    level_rows(app, c).0
}

pub(crate) fn level_rows(app: &HirdApp, c: &CommanderUi) -> (Vec<Row>, bool) {
    match c.step {
        None => with_ctx(app, c.card(app), |x| {
            let checkable = view::catalogue_checks(x);
            (cmds::list(x, &c.query, &app.ui.recent).into_iter().map(Row::Cmd).collect(), checkable)
        }),
        Some((cmd, kind)) => {
            let exists = |p: &Place| app.place_exists(p);
            let mut history: Vec<(isize, String, Option<String>)> = Vec::new();
            if kind == StepKind::History {
                for forward in [false, true] {
                    for (n, e) in app.ui.history.menu(forward, &exists) {
                        let (t, m) = crate::nav::label(app, e);
                        history.push((n, t, Some(view::history_detail(forward, m.as_deref()))));
                    }
                }
            }
            let items = with_ctx(app, c.card(app), |x| cmds::step_items(kind, x, &history));
            let checkable = items.iter().any(|item| view::choice_checked(Some(cmd), item).is_some());
            (cmds::filter_step(items, &c.query).into_iter().map(Row::Step).collect(), checkable)
        }
    }
}

fn query_id() -> egui::Id {
    egui::Id::unique("commander.query")
}

fn back_id() -> egui::Id {
    egui::Id::unique("commander.back")
}

pub(crate) const SCROLL_ID: &str = "commander.scroll";

/// The overlay, drawn after everything else.
pub(crate) fn show(ctx: &egui::Context, app: &mut HirdApp, actions: &mut Vec<Action>) {
    let Some(mut c) = app.ui.commander.take() else { return };
    if !app.ui.settings && let Some(key) = app.client.state.selected_thread().cloned() {
        app.client.target_browser_refresh(&key.target);
    }
    let Keys { nav, esc, back } = std::mem::take(&mut c.keys);
    if esc || back {
        if c.step.is_some() {
            ctx.memory_mut(|m| m.request_focus(query_id()));
            app.ui.commander = Some(c.back());
        } else {
            c.return_focus(ctx);
        }
        return;
    }

    let p = app.p;
    let screen = ctx.content_rect();
    let width = metric::WIDTH.min(screen.width() - space::L * 2.0);
    let top = screen.top() + metric::TOP;
    let max_list_height = (screen.bottom() - top - metric::BOTTOM - metric::QUERY - menu::PAD * 2.0).max(0.0);
    let id = egui::Id::unique("commander");
    let area = egui::Area::new(id)
        .kind(egui::UiKind::Modal)
        .order(egui::Order::Foreground)
        .fixed_pos(pos2(screen.center().x - width / 2.0, top))
        .default_width(width)
        .constrain(false);
    let modal = egui::Modal::new(id)
        .area(area)
        .backdrop_color(p.scrim)
        .frame(ux::dialog_frame(&p))
        .show(ctx, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.set_width(width);
            let step = c.step.map(|(cmd, _)| cmd);
            let heading = view::view(step, &[], &app.ui.bindings, false);
            let (changed, back_clicked) = paint_query(ui, &p, &mut c, &heading);
            // Filter after the edit so the results and Enter both see this frame's query.
            let (rows, leading_check) = level_rows(app, &c);
            let view = view::view(step, &rows, &app.ui.bindings, leading_check);
            let mut entries = menu_entries(&view);
            if let Some(thread)=app.client.state.selected_thread() {
                for (entry,source) in entries.iter_mut().skip(1).zip(&view.entries) {
                    if let (ux_side::Entry::Item(row),Entry::Item{index,..})=(entry,source)
                        && let Some(Row::Step(item))=rows.get(*index)
                        && let StepValue::MoveTo(dest)=&item.value
                        && let Some(project)=app.client.state.projects.iter().find(|p|p.target==thread.target&&p.wire_id==dest.project)
                    {
                        row.project_icon=Some(crate::project_icons::menu_icon(ctx,app,project));
                    }
                }
            }
            let (enabled, _) = ux_side::menu_choices(&entries);
            if let Some(cmd) = c.cursor_at.take() {
                let id = cmds::def_of(cmd).id;
                c.menu.cursor = entries.iter().enumerate().position(|(i, _)| ux_side::chosen_id(&entries, i) == Some(id));
            }
            if changed || c.menu.cursor.is_none() {
                c.menu.cursor = view.initial_entry(&c.query).map(|index| index + 1);
                c.menu.by_keys |= changed && ux_side::last_input_was_key(ctx);
                c.reveal = true;
            }
            c.reveal |= nav.apply(&mut c.menu, &enabled);
            ui.add_space(menu::PAD);
            let picked = if rows.is_empty() {
                let (rect, _) = ui.allocate_exact_size(vec2(width, row::ONE), Sense::hover());
                let g = ux_side::galley(ui, &view.empty, ux::font(text::UI), p.text2);
                let text = ux_side::put(ui.painter(), g, rect.left() + metric::QUERY_PAD, rect.top(), rect.height(), p.text2);
                ux_side::record_visible(ui, "commander.empty", crate::anchors::Anchor { visual: text, hit: None, text: Some(text) });
                None
            } else {
                paint_results(ui, &p, id, &mut c, &entries, max_list_height, changed, view.leading_check)
            };
            ui.add_space(menu::PAD);
            c.reveal = false;
            (rows, picked.and_then(|i| result_index(&view, i)), back_clicked)
        });
    let (rows, picked, back_clicked) = modal.inner;
    crate::anchors::surface(ctx, modal.response.layer_id, "commander.scrim", "window", screen, crate::anchors::OverlayPolicy::Transient);
    crate::anchors::record(ctx, "commander", crate::anchors::Anchor { visual: modal.response.rect, hit: None, text: None });
    if back_clicked {
        ctx.memory_mut(|m| m.request_focus(query_id()));
        app.ui.commander = Some(c.back());
    } else if modal.backdrop_response.clicked()
        && modal.backdrop_response.interact_pointer_pos().is_some_and(|pos| !modal.response.rect.contains(pos))
    {
        c.return_focus(ctx);
    } else if let Some(index) = picked {
        activate(app, ctx, c, &rows[index], actions);
    } else {
        app.ui.commander = Some(c);
    }
}

fn menu_entries(view: &view::View) -> Vec<ux_side::Entry> {
    let mut entries = vec![ux_side::Entry::Scope("commander".to_owned())];
    entries.extend(view.entries.iter().map(|entry| match entry {
        Entry::Section { id, label } => ux_side::Entry::Section { id: id.clone(), label: label.clone() },
        Entry::Item { id, label, detail, trailing, checked, reason, .. } => ux_side::Entry::Item(ux_side::MenuRow {
            trailing: trailing.clone(),
            shortcut: view.chip.is_none().then(|| trailing.clone()).flatten(),
            detail: detail.clone(),
            two_lines: true,
            reason: reason.clone(),
            disabled: reason.is_some(),
            checked: *checked == Some(true),
            checkable: checked.is_some(),
            ..ux_side::MenuRow::new(label.clone()).id(id.clone())
        }),
    }));
    entries
}

fn result_index(view: &view::View, entry_index: usize) -> Option<usize> {
    // The first menu entry records its anchor scope and has no source row.
    match view.entries.get(entry_index.checked_sub(1)?) {
        Some(Entry::Item { index, .. }) => Some(*index),
        _ => None,
    }
}

fn paint_query(ui: &mut egui::Ui, p: &crate::theme::Palette, c: &mut CommanderUi, view: &view::View) -> (bool, bool) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), metric::QUERY), Sense::hover());
    let mut x = rect.left() + metric::QUERY_PAD;
    let mut back_clicked = false;
    if let Some(chip) = &view.chip {
        let p = &p.on_raised();
        let size = ux_side::small_size_with_icon(ui, chip);
        let plate = Rect::from_min_size(pos2(x, rect.center().y - size.y / 2.0), size);
        let response = ui.interact(plate, back_id(), Sense::click());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("← {chip}")));
        if response.has_focus() {
            ui.memory_mut(|m| m.set_focus_lock_filter(back_id(), egui::EventFilter { tab: true, escape: true, ..Default::default() }));
        }
        let state = ux_side::state(&response, "commander.back");
        let painted = ux_side::small_button_with_icon(ui, p, plate, state, chip, icon::BACK);
        ux_side::record_visible(ui, "commander.back", painted);
        x = plate.right() + space::S;
        back_clicked = response.clicked();
    }

    let field = Rect::from_min_max(pos2(x, rect.top()), pos2(rect.right() - metric::QUERY_PAD, rect.bottom()));
    ui.visuals_mut().text_cursor.blink = false;
    let edit = egui::TextEdit::singleline(&mut c.query)
        .id(query_id())
        .hint_text(egui::RichText::new(view.placeholder.as_str()).font(ux::font(text::UI)))
        .font(ux::font(text::UI))
        .text_color(p.text)
        .align(egui::Align2::LEFT_CENTER)
        .event_filter(egui::EventFilter { horizontal_arrows: true, vertical_arrows: true, escape: true, tab: true })
        .frame(egui::Frame::NONE)
        .margin(egui::Margin::ZERO)
        .min_size(field.size())
        .desired_width(field.width());
    let mut query_ui = ui.new_child(egui::UiBuilder::new().max_rect(field));
    let back_focused = view.chip.is_some() && (c.back_focused || ui.memory(|m| m.has_focus(back_id())));
    ui.memory_mut(|m| {
        let focus = if back_focused { back_id() } else { query_id() };
        if !m.has_focus(focus) {
            m.request_focus(focus);
        }
    });
    let output = edit.show(&mut query_ui);
    if output.response.clicked() {
        c.back_focused = false;
    }
    if !back_focused && !output.response.has_focus() {
        // The first pass of an Area only measures it. Keep the caret for its visible pass.
        output.response.request_focus();
    }
    let bounds = if c.query.is_empty() {
        // TextEdit paints its hint separately from the editable galley.
        let hint = ux_side::galley(ui, &view.placeholder, ux::font(text::UI), p.text2);
        Rect::from_min_size(pos2(field.left(), field.center().y - hint.size().y / 2.0), hint.size())
    } else {
        Rect::from_min_size(output.galley_pos, output.galley.size())
    };
    ux_side::record_visible(ui, "commander.query", crate::anchors::Anchor { visual: field, hit: Some(field), text: Some(bounds.intersect(field)) });
    ui.painter().hline(rect.x_range(), rect.bottom() - line::HAIRLINE / 2.0, egui::Stroke::new(line::HAIRLINE, p.border));
    (output.response.changed(), back_clicked)
}

fn paint_results(
    ui: &mut egui::Ui, p: &crate::theme::Palette, id: egui::Id, c: &mut CommanderUi, entries: &[ux_side::Entry],
    max_height: f32, query_changed: bool, leading_check: bool,
) -> Option<usize> {
    let height = ux_side::menu_rows_height(entries).min(max_height);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    let area = rect.shrink2(vec2(menu::PAD, 0.0));
    let list = area.with_max_x(area.right() - scroll::GUTTER);
    let mut scroll = egui::ScrollArea::vertical()
        .id_salt((id, c.step.map(|(cmd, _)| cmd)))
        .max_height(height)
        .min_scrolled_height(0.0)
        .animated(false)
        .auto_shrink([false, false])
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden);
    if let Some(offset) = ux_side::take_scroll(ui.ctx(), SCROLL_ID).or(query_changed.then_some(0.0)) {
        scroll = scroll.vertical_scroll_offset(offset);
    }
    let results_id = id.with("results");
    let mut list_ui = ui.new_child(egui::UiBuilder::new().scope_id(results_id).max_rect(list).accessibility_role(egui::Role::ListBox));
    list_ui.set_clip_rect(ui.clip_rect().intersect(list));
    list_ui.spacing_mut().scroll.fade.strength = 0.0;
    let out = scroll.show(&mut list_ui, |ui| ux_side::query_menu_rows(ui, p, id, entries, list.width(), &mut c.menu, c.reveal, leading_check));
    #[cfg(feature = "desktop")]
    if let Some(active) = c.menu.cursor {
        ui.ctx().accesskit_node_builder(query_id(), |node| {
            node.set_role(egui::Role::EditableComboBox);
            node.set_expanded(true);
            node.push_controlled(results_id.accesskit_id());
            node.set_active_descendant(id.with(active).accesskit_id());
        });
    }
    ux_side::scrollbar(ui, p, area, &out, SCROLL_ID);
    out.inner
}

pub(crate) fn activate(app: &mut HirdApp, ctx: &egui::Context, c: CommanderUi, row: &Row, actions: &mut Vec<Action>) {
    match row {
        Row::Cmd(r) if r.avail.enabled() => {
            let cmd = r.cmd;
            let card = c.card(app).cloned();
            cmds::note_recent(&mut app.ui.recent, cmds::def_of(cmd).id);
            c.return_focus(ctx);
            run(app, ctx, cmd, card, true, actions);
            if let Some(next) = &mut app.ui.commander {
                next.opener = c.opener;
                next.root = next.step.is_some().then_some((c.query, cmd, c.menu.by_keys));
            }
        }
        Row::Step(s) if s.reason.is_none() => {
            let (cmd, kind) = c.step.expect("choices appear only in a step");
            run_step(app, cmd, s.value.clone(), actions);
            if kind == StepKind::Grouping {
                // Grouping toggles several at once: the list stays open on it.
                app.ui.commander = Some(c);
            } else {
                c.return_focus(ctx);
            }
        }
        _ => app.ui.commander = Some(c),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(feature = "desktop")]
    fn a_disabled_provider_exposes_its_reason_and_enter_does_not_choose_it() {
        use crate::app::tests::demo_app;
        use hird_core::demo::threads;

        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut app = demo_app(&ctx);
        app.apply(vec![Action::Open(threads::orchestrator())]);
        let mut palette = CommanderUi::at(Some((Cmd::Model, StepKind::Model)), None);
        let (label, reason) = rows(&app, &palette).into_iter().find_map(|row| match row {
            Row::Step(item) => item.reason.map(|reason| (item.label, reason)),
            _ => None,
        }).expect("demo includes another provider");
        palette.query = label.clone();
        app.ui.commander = Some(palette);

        let mut announced = false;
        for events in [Vec::new(), Vec::new(), vec![Event::Key {
            key: Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE,
        }]] {
            let screen_rect = Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1280.0, 800.0)));
            let mut output = ctx.run_ui(egui::RawInput { screen_rect, events, ..egui::RawInput::default() }, |ui| {
                let mut actions = Vec::new();
                dispatch(&mut app, ui.ctx());
                run_pending(&mut app, ui.ctx(), false, &mut actions);
                show(ui.ctx(), &mut app, &mut actions);
                assert!(actions.is_empty());
            });
            if let Some(update) = &output.platform_output.accesskit_update {
                announced |= update.nodes.iter().any(|(_, node)| {
                    node.label() == Some(label.as_str()) && node.description() == Some(reason.as_str()) && node.is_disabled()
                });
            }
            output.textures_delta.clear();
        }
        assert!(announced, "the disabled row exposes its displayed reason");
        assert_eq!(app.ui.commander.as_ref().and_then(|palette| palette.step), Some((Cmd::Model, StepKind::Model)));
    }

    #[test]
    #[cfg(feature = "desktop")]
    fn commander_pastes_a_bitmap_into_the_composer_from_sidebar_search() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let target = hird_core::demo::threads::orchestrator();
        app.open(&target, None);
        app.ui.focus_search = true;
        app.files.test_clipboard_image = Some((1, 1, vec![200, 60, 50, 255]));
        let mut frame = |events| {
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1280.0, 800.0))), events, ..Default::default() };
            crate::app::tests::window_frame(&ctx, &mut app, input);
        };
        let ctrl = Modifiers { ctrl: true, command: true, ..Modifiers::NONE };
        let key = |key, modifiers| Event::Key { key, modifiers, physical_key: None, pressed: true, repeat: false };
        frame(vec![]);
        let opener = ctx.memory(|m| m.focused()).expect("sidebar search has focus");
        let draft = hird_core::attachments::DraftRef::Thread(target.clone());
        assert_ne!(opener, crate::composer::composer_id(&draft));
        frame(vec![key(Key::Space, ctrl)]);
        frame(vec![Event::Text("Paste".into())]);
        frame(vec![key(Key::Enter, Modifiers::NONE)]);
        frame(vec![]);
        app.upkeep(&ctx);
        assert!(app.ui.commander.is_none());
        let attachments = &app.client.state.drafts[&target].attachments;
        assert_eq!(attachments.len(), 1);
        assert_eq!(attachments[0].media_type.as_deref(), Some("image/png"));
    }

    #[test]
    #[cfg(feature = "desktop")]
    fn commander_announces_the_keyboard_cursor_and_the_checked_choice() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut app = crate::app::tests::demo_app(&ctx);
        app.open(&hird_core::demo::threads::orchestrator(), None);
        app.ui.commander = Some(CommanderUi::at(Some((Cmd::Model, StepKind::Model)), None));
        let mut actions = Vec::new();
        catalogue::frame(&mut app, &ctx, vec![], &mut actions);
        let frame = catalogue::frame(&mut app, &ctx, vec![], &mut actions);
        let tree = frame.platform_output.accesskit_update.unwrap();
        let query = query_id().accesskit_id();
        assert_eq!(tree.focus, query);
        let active = tree.nodes.iter().find(|(id, _)| *id == query).unwrap().1.active_descendant().unwrap();
        let row = &tree.nodes.iter().find(|(id, _)| *id == active).unwrap().1;
        assert_eq!(row.toggled(), Some(egui::accesskit::Toggled::True));
        assert!(row.description().is_some_and(|s| s.contains("effort")));
        let next = Event::Key { key: Key::ArrowDown, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
        let frame = catalogue::frame(&mut app, &ctx, vec![next], &mut actions);
        let tree = frame.platform_output.accesskit_update.unwrap();
        assert_eq!(tree.focus, query);
        let changed = tree.nodes.iter().find(|(id, _)| *id == query).unwrap().1.active_descendant().unwrap();
        assert_ne!(changed, active);
        let row = &tree.nodes.iter().find(|(id, _)| *id == changed).unwrap().1;
        assert!(row.label().is_some_and(|s| !s.is_empty()));
        assert_eq!(row.is_selected(), Some(true));

        let mut palette = CommanderUi::at(None, None);
        palette.query = "Jump to the bottom".into();
        app.ui.commander = Some(palette);
        let frame = catalogue::frame(&mut app, &ctx, vec![], &mut actions);
        let tree = frame.platform_output.accesskit_update.unwrap();
        assert!(tree.nodes.iter().any(|(_, n)| n.label() == Some("Jump to the bottom") && n.keyboard_shortcut() == Some("Ctrl+End")));
    }

    #[test]
    fn commander_find_thread_checks_the_open_thread_below_the_first_result() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let palette = CommanderUi::at(Some((Cmd::FindThread, StepKind::Thread)), None);
        let known = rows(&app, &palette);
        let Row::Step(item) = &known[1] else { panic!("thread choice") };
        let StepValue::Thread(thread) = &item.value else { panic!("thread value") };
        app.open(thread, None);
        let shown = rows(&app, &palette);
        let view = view::view(Some(Cmd::FindThread), &shown, &app.ui.bindings, true);
        let checked = view.entries.iter().position(|entry| matches!(entry, Entry::Item { checked: Some(true), .. })).unwrap();
        assert!(checked > 0);
        app.ui.commander = Some(palette);
        let mut actions = Vec::new();
        catalogue::frame(&mut app, &ctx, vec![], &mut actions);
        let enter = Event::Key { key: Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
        catalogue::frame(&mut app, &ctx, vec![enter], &mut actions);
        assert!(matches!(actions.as_slice(), [Action::Open(picked), Action::TypeHere] if picked == thread));
    }

    #[test]
    fn commander_back_button_returns_to_the_same_root_result_by_pointer_or_shift_tab() {
        for pointer in [false, true] {
            let ctx = egui::Context::default();
            let mut app = crate::app::tests::demo_app(&ctx);
            app.open(&hird_core::demo::threads::orchestrator(), None);
            let mut root = CommanderUi::at(None, None);
            root.query = "change model".into();
            app.ui.commander = Some(root);
            let mut actions = Vec::new();
            let key = |key, modifiers| Event::Key { key, modifiers, physical_key: None, pressed: true, repeat: false };
            for events in [vec![], vec![], vec![key(Key::Enter, Modifiers::NONE)], vec![]] {
                catalogue::frame(&mut app, &ctx, events, &mut actions);
            }
            assert_eq!(ctx.memory(|m| m.focused()), Some(query_id()));
            if pointer {
                let pos = ctx.read_response(back_id()).unwrap().interact_rect.center();
                for pressed in [true, false] {
                    let button = Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
                    catalogue::frame(&mut app, &ctx, vec![Event::PointerMoved(pos), button], &mut actions);
                }
            } else {
                catalogue::frame(&mut app, &ctx, vec![key(Key::Tab, Modifiers::SHIFT)], &mut actions);
                assert_eq!(ctx.memory(|m| m.focused()), Some(back_id()));
                assert_eq!(app.ui.commander.as_ref().and_then(|c| c.step), Some((Cmd::Model, StepKind::Model)));
                catalogue::frame(&mut app, &ctx, vec![key(Key::Enter, Modifiers::NONE)], &mut actions);
            }
            let palette = app.ui.commander.as_ref().unwrap_or_else(|| panic!("back closed the palette (pointer={pointer})"));
            assert_eq!(palette.query, "change model", "pointer={pointer}");
            assert_eq!(palette.cursor_at, Some(Cmd::Model));
            assert!(palette.step.is_none());
        }
    }

    mod catalogue;
}
