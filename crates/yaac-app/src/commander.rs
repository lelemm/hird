//! The Commander (D130) and the window's one keyboard dispatcher (D131).
//!
//! Every key the window handles globally is looked up in the command table
//! ([`yaac_core::commands`]) through the user's bindings; the scattered key checks are gone.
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
use yaac_core::ThreadKey;
pub(crate) use yaac_core::commander::Row;
use yaac_core::commander::{self as view, Entry};
use yaac_core::commands::{self as cmds, Cmd, Ctx, StepKind, StepValue};
use yaac_core::design::{commander as metric, control, line, menu, radius, row, scroll, space, text};
use yaac_core::history::Place;
use yaac_core::keys::{Chord, MouseButton};
use yaac_core::state::Selection;
use yaac_protocol::ItemId;

use crate::app::{Action, YaacApp};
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

    pub(crate) fn card(&self, app: &YaacApp) -> Option<&ItemId> {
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

    fn open(step: Option<(Cmd, StepKind)>, card: Option<(ThreadKey, ItemId)>, ctx: &egui::Context) -> Self {
        let mut palette = Self::at(step, card);
        palette.opener = ctx.memory(|m| m.focused());
        palette.menu.by_keys = ux_side::last_input_was_key(ctx);
        palette
    }

    pub(crate) fn scene_cursor(&mut self, command: Cmd, by_keys: bool) {
        self.cursor_at = Some(command);
        self.menu.by_keys = by_keys;
    }

    fn return_focus(&self, ctx: &egui::Context) {
        ctx.memory_mut(|m| {
            m.surrender_focus(query_id());
            if let Some(id) = self.opener {
                m.request_focus(id);
            }
        });
    }
}

/// "Collapse the sidebar (Ctrl+B)": a hover text with the command's key as bound now.
pub(crate) fn tip(app: &YaacApp, text: &str, cmd: Cmd) -> String {
    let k = app.ui.bindings.label(cmd);
    if k.is_empty() { text.to_owned() } else { format!("{text} ({k})") }
}

/// The chord an egui key press is.
pub(crate) fn chord_of(key: Key, m: Modifiers) -> Chord {
    Chord::key(m.command || m.ctrl, m.shift, m.alt, key.name())
}

/// The window's view of things the command table needs.
pub(crate) fn with_ctx<R>(app: &YaacApp, card: Option<&ItemId>, f: impl FnOnce(&Ctx<'_>) -> R) -> R {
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
    let shells: Vec<(String, String)> = match thread.and_then(|k| app.browsers.terms.shells.get(&k.target)) {
        Some(crate::terminal::Shells::Ready(list)) => list.iter().map(|s| (s.path.clone(), s.name.clone())).collect(),
        _ => Vec::new(),
    };
    let terminal = yaac_core::commands::TerminalCtx {
        shells: &shells,
        open: thread.is_some_and(|k| app.browsers.terms.panel_open(k)),
        any: thread.and_then(|k| app.browsers.terms.panel(k)).is_some_and(|p| !p.tabs.is_empty()),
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
        archived_open: app.ui.archived_open,
        docked: app.ui.panel == yaac_core::agents::PanelMode::Docked,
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

/// The threads in the sidebar's order, as listed now.
pub(crate) fn sidebar_order(app: &YaacApp) -> Vec<yaac_core::ThreadKey> {
    let map = yaac_core::attention::AttentionMap::compute(&app.client.state);
    let open = yaac_core::sidebar::Open { muted: app.ui.muted_open, archived: app.ui.archived_open };
    yaac_core::sidebar::sections(&app.client.state, &map, app.ui.grouping, app.ui.ordering, &app.ui.search, open, app.now(), app.zone)
        .into_iter()
        .flat_map(|s| s.rows.into_iter().map(|r| r.key))
        .collect()
}

/// The keyboard, once per frame, before anything is drawn.
pub(crate) fn dispatch(app: &mut YaacApp, ctx: &egui::Context, actions: &mut Vec<Action>) {
    // The request card that has focus (last frame's), for the Commander's Allow and Deny.
    let card = app.ui.card_focus.take();
    // Settings → Keyboard is recording a chord: the next press is that chord.
    if app.ui.set.keys.recording.is_some() {
        crate::keyboard::capture(app, ctx);
        return;
    }
    // A focused terminal gets every key except the terminal commands (docs/13-terminal.md#the-tab).
    let in_terminal = crate::terminal_ui::focused(ctx);
    // Ctrl+V arrives as a key (`clipboard_shortcuts` is off): see `YaacApp::paste`.
    let paste = !in_terminal && ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::V) || i.consume_key(Modifiers::NONE, Key::Paste) || (cfg!(windows) && i.consume_key(Modifiers::SHIFT, Key::Insert)));
    if paste {
        app.paste(ctx);
    }
    let in_text = ctx.text_edit_focused();
    if let Some(c) = &mut app.ui.commander {
        let empty_step = c.query.is_empty() && c.step.is_some();
        c.keys = ctx.input_mut(|i| {
            // The search keeps the caret while the menu owns navigation.
            i.consume_key(Modifiers::NONE, Key::Tab);
            i.consume_key(Modifiers::SHIFT, Key::Tab);
            Keys {
                nav: MenuNav::take(i, false),
                esc: i.consume_key(Modifiers::NONE, Key::Escape),
                back: empty_step && i.consume_key(Modifiers::NONE, Key::Backspace),
            }
        });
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
    for (cmd, type_after) in hits {
        if cmd == Cmd::Commander && let Some(palette) = app.ui.commander.take() {
            palette.return_focus(ctx);
            continue;
        }
        let card = card.clone();
        let avail = with_ctx(app, card.as_ref(), |c| cmds::availability(cmd, c));
        if avail.enabled() {
            run(app, ctx, cmd, card, type_after, actions);
        }
    }
    if app.ui.menu.is_some() && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
        app.ui.menu = None;
    }
}

/// Run a command (it is enabled). A command with a choice opens the Commander at it.
/// `type_after`: a command that opens a thread may put the caret in its composer.
pub(crate) fn run(app: &mut YaacApp, ctx: &egui::Context, cmd: Cmd, card: Option<ItemId>, type_after: bool, actions: &mut Vec<Action>) {
    let before = actions.len();
    let d = cmds::def_of(cmd);
    let thread = app.client.state.selected_thread().cloned().filter(|_| !app.ui.settings);
    // Unmute needs no choice; every other step opens in the Commander.
    let muted = thread.as_ref().is_some_and(|k| app.client.state.is_muted(k, app.now()));
    if cmd == Cmd::NewTerminalWithShell
        && let Some(k) = &thread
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
            if app.ui.sidebar.collapsed {
                app.ui.sidebar.toggle();
            }
            app.ui.focus_search = true;
            if app.ui.settings {
                actions.push(Action::Settings(false));
            }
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
            if let Some(k) = cmds::next_unseen(st, &sidebar_order(app), thread.as_ref()) {
                actions.push(Action::Open(k));
            }
        }
        Cmd::NextThread | Cmd::PrevThread => {
            let delta = if cmd == Cmd::NextThread { 1 } else { -1 };
            if let Some(k) = cmds::step_in_list(&sidebar_order(app), thread.as_ref(), delta) {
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
                let a = if cmd == Cmd::Rename { yaac_core::thread_menu::MenuAction::Rename } else { yaac_core::thread_menu::MenuAction::CopyId };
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
            if let Some(r) = thread.as_ref().and_then(|k| yaac_core::agents::root_of(st, k)) {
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
            app.paste(ctx);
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
                    response: yaac_protocol::RequestResponse::Approval(yaac_protocol::ApprovalAnswer { decision: d.id.clone(), reason: None }),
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
            let url = thread.as_ref().and_then(|k| yaac_core::pr::badge_of(st, k)).and_then(|b| b.primary).map(|p| p.url).filter(|u| !u.is_empty());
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
        Cmd::ToggleSidebar => app.ui.sidebar.toggle(),
        Cmd::Dock => {
            let docked = app.ui.panel == yaac_core::agents::PanelMode::Docked;
            actions.push(Action::Panel(if docked { yaac_core::agents::PanelInput::Undock } else { yaac_core::agents::PanelInput::Dock }));
        }
        Cmd::UnseenFirst => app.ui.ordering.unseen_first = !app.ui.ordering.unseen_first,
        Cmd::NeedsFirst => app.ui.ordering.needs_first = !app.ui.ordering.needs_first,
        Cmd::RunningOnly => app.ui.ordering.running_only = !app.ui.ordering.running_only,
        Cmd::ShowDismissed => app.ui.grouping.show_dismissed = !app.ui.grouping.show_dismissed,
        Cmd::ShowArchived => app.ui.archived_open = !app.ui.archived_open,
        Cmd::ZoomIn => app.ui.font_size = (app.ui.font_size + ZOOM_STEP).min(ZOOM_MAX),
        Cmd::ZoomOut => app.ui.font_size = (app.ui.font_size - ZOOM_STEP).max(ZOOM_MIN),
        Cmd::ZoomReset => app.ui.font_size = size::UI,
        Cmd::ExpandAll => {
            if let Some(k) = thread {
                let map = yaac_core::attention::AttentionMap::compute(&app.client.state);
                yaac_core::activity::expand_all(&app.client.state, &map, &k, &mut app.ui.expansion);
                if let Some(t) = app.client.state.transcripts.get(&k) {
                    app.ui.worked.open_all(&k, t);
                }
            }
        }
        Cmd::CollapseAll => {
            if let Some(k) = thread {
                yaac_core::activity::collapse_all(&app.client.state, &k, &mut app.ui.expansion);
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
            actions.push(Action::SettingsPage(yaac_core::settings::Page::Targets));
            app.ui.set.ssh = Some(crate::settings::SshPanel::new(app.now(), None));
            app.ui.set.revoke = None;
        }
        Cmd::AddWsl => actions.push(Action::SettingsPage(yaac_core::settings::Page::Targets)),
        Cmd::Renderer => actions.push(Action::SettingsPage(yaac_core::settings::Page::Window)),
        Cmd::HideToTray => app.shell.hide(ctx),
        Cmd::ToggleTerminalPanel => {
            if let Some(k) = &thread
                && let Err(e) = app.browsers.toggle_terminal_panel(&app.client, k)
            {
                app.browsers.notice = Some(e);
            }
        }
        Cmd::NewTerminal => {
            if let Some(k) = &thread
                && let Err(e) = app.browsers.new_panel_terminal(&app.client, k, None)
            {
                app.browsers.notice = Some(e);
            }
        }
        Cmd::NextTerminal | Cmd::PrevTerminal => {
            if let Some(k) = &thread {
                app.browsers.terms.panel_cycle(k, cmd == Cmd::NextTerminal);
            }
        }
        Cmd::MaximiseTerminalPanel => {
            if let Some(k) = &thread {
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
        | Cmd::Order
        | Cmd::Theme
        | Cmd::Retry
        | Cmd::StartWsl
        | Cmd::TargetEnable
        | Cmd::RefreshProviders
        | Cmd::NewTerminalWithShell => {}
    }
    // A command that went to a thread leaves the caret in its composer (D149).
    let navigates = matches!(cmd, Cmd::NeedsNext | Cmd::NextUnseen | Cmd::NextThread | Cmd::PrevThread | Cmd::Back | Cmd::Forward | Cmd::Parent);
    if navigates && type_after && actions.len() > before {
        actions.push(Action::TypeHere);
    }
}

/// What choosing a step's row does.
pub(crate) fn run_step(app: &mut YaacApp, cmd: Cmd, value: StepValue, actions: &mut Vec<Action>) {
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
            (Some(k), _) => actions.push(Action::ChooseMode(yaac_core::mode_confirm::ModeTarget::Thread(k), m)),
            (None, Some(id)) => actions.push(Action::ChooseMode(yaac_core::mode_confirm::ModeTarget::Draft(id), m)),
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
        StepValue::Grouping(f) => {
            let g = &mut app.ui.grouping;
            match f {
                cmds::GroupField::Machine => g.machine = !g.machine,
                cmds::GroupField::Project => g.project = !g.project,
                cmds::GroupField::Worktree => g.worktree = !g.worktree,
            }
        }
        StepValue::Theme(t) => actions.push(Action::Theme(t)),
        StepValue::Retry(t) => actions.push(Action::Retry(t)),
        StepValue::TargetEnabled(t, on) => actions.push(Action::TargetEnabled(t, on)),
        StepValue::Refresh(t) => actions.push(Action::RefreshProviders(t, None)),
        StepValue::Shell(path, name) => {
            if let Some(k) = thread
                && let Err(e) = app.browsers.new_panel_terminal(&app.client, &k, Some(yaac_protocol::TerminalShell { path, name }))
            {
                app.browsers.notice = Some(e);
            }
        }
    }
    let _ = cmd;
}

pub(crate) fn rows(app: &YaacApp, c: &CommanderUi) -> Vec<Row> {
    match c.step {
        None => with_ctx(app, c.card(app), |x| cmds::list(x, &c.query, &app.ui.recent)).into_iter().map(Row::Cmd).collect(),
        Some((_, kind)) => {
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
            cmds::filter_step(items, &c.query).into_iter().map(Row::Step).collect()
        }
    }
}

fn query_id() -> egui::Id {
    egui::Id::unique("commander.query")
}

pub(crate) const SCROLL_ID: &str = "commander.scroll";

/// The overlay, drawn after everything else.
pub(crate) fn show(ctx: &egui::Context, app: &mut YaacApp, actions: &mut Vec<Action>) {
    let Some(mut c) = app.ui.commander.take() else { return };
    let Keys { nav, esc, back } = std::mem::take(&mut c.keys);
    if esc || back {
        if c.step.is_some() {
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
            let heading = view::view(step, &[], &app.ui.bindings);
            let changed = paint_query(ui, &p, &mut c, &heading);
            // Filter after the edit so the results and Enter both see this frame's query.
            let rows = rows(app, &c);
            let view = view::view(step, &rows, &app.ui.bindings);
            let entries = menu_entries(&view);
            let (enabled, checked) = ux_side::menu_choices(&entries);
            if let Some(cmd) = c.cursor_at.take() {
                let id = cmds::def_of(cmd).id;
                c.menu.cursor = entries.iter().enumerate().position(|(i, _)| ux_side::chosen_id(&entries, i) == Some(id));
            }
            if changed || c.menu.cursor.is_none() {
                let current = checked.filter(|_| c.step.is_some() && c.query.is_empty());
                c.menu.cursor = current.or_else(|| enabled.iter().position(|e| *e));
                c.menu.by_keys |= changed && ux_side::last_input_was_key(ctx);
                c.reveal = true;
            }
            c.reveal |= nav.apply(&mut c.menu, &enabled);
            ui.add_space(menu::PAD);
            let picked = if rows.is_empty() {
                let (rect, _) = ui.allocate_exact_size(vec2(width, row::ONE), Sense::hover());
                let g = ux_side::galley(ui, &view.empty, ux::font(text::UI), p.text2);
                ux_side::put(ui.painter(), g, rect.left() + metric::QUERY_PAD, rect.top(), rect.height(), p.text2);
                None
            } else {
                paint_results(ui, &p, id, &mut c, &entries, max_list_height, changed)
            };
            ui.add_space(menu::PAD);
            c.reveal = false;
            (rows, picked.and_then(|i| result_index(&view, i)))
        });
    let (rows, picked) = modal.inner;
    crate::anchors::record(ctx, "commander", crate::anchors::Anchor { visual: modal.response.rect, hit: None, text: None });
    if modal.backdrop_response.clicked() {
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

fn paint_query(ui: &mut egui::Ui, p: &crate::theme::Palette, c: &mut CommanderUi, view: &view::View) -> bool {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), metric::QUERY), Sense::hover());
    let mut x = rect.left() + metric::QUERY_PAD;
    if let Some(chip) = &view.chip {
        let g = ux_side::galley(ui, chip, ux::font(text::CAPTION), p.text2);
        let width = g.size().x + space::S * 2.0;
        let plate = Rect::from_min_size(pos2(x, rect.center().y - control::HEIGHT_SMALL / 2.0), vec2(width, control::HEIGHT_SMALL));
        ui.painter().rect_filled(plate, radius::CONTROL, p.faint);
        ux_side::put(ui.painter(), g, x + space::S, plate.top(), plate.height(), p.text2);
        x = plate.right() + space::S;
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
    ui.memory_mut(|m| {
        if !m.has_focus(query_id()) {
            m.request_focus(query_id());
        }
    });
    let output = edit.show(&mut query_ui);
    if !output.response.has_focus() {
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
    output.response.changed()
}

fn paint_results(
    ui: &mut egui::Ui, p: &crate::theme::Palette, id: egui::Id, c: &mut CommanderUi, entries: &[ux_side::Entry],
    max_height: f32, query_changed: bool,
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
    let mut list_ui = ui.new_child(egui::UiBuilder::new().max_rect(list));
    list_ui.set_clip_rect(ui.clip_rect().intersect(list));
    list_ui.spacing_mut().scroll.fade.strength = 0.0;
    let out = scroll.show(&mut list_ui, |ui| ux_side::query_menu_rows(ui, p, id, entries, list.width(), &mut c.menu, c.reveal));
    ux_side::scrollbar(ui, p, area, &out, SCROLL_ID);
    out.inner
}

fn activate(app: &mut YaacApp, ctx: &egui::Context, c: CommanderUi, row: &Row, actions: &mut Vec<Action>) {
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
        use yaac_core::demo::threads;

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
                dispatch(&mut app, ui.ctx(), &mut actions);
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
    fn every_catalogue_entry_uses_its_command_dispatch() {
        // Fixture all routes as enabled here. The real catalogue is context-dependent:
        // a thread cannot be writable, read-only and waiting for approval simultaneously.
        let rows: Vec<_> = cmds::COMMANDS.iter().scan(None, |group, def| {
            let heading = (*group != Some(def.group)).then(|| def.group.label());
            *group = Some(def.group);
            Some(Row::Cmd(cmds::ListRow {
                cmd: def.cmd, name: def.name.to_owned(), heading, avail: cmds::Avail::Enabled, checked: None,
            }))
        }).collect();
        let view = view::view(None, &rows, &cmds::Bindings::default());
        let entries = menu_entries(&view);
        let (enabled, _) = ux_side::menu_choices(&entries);
        let ctx = egui::Context::default();
        let mut menu = MenuKeys { cursor: enabled.iter().position(|enabled| *enabled), ..MenuKeys::default() };
        let event = |key| Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
        for (i, def) in cmds::COMMANDS.iter().enumerate() {
            let mut events = vec![event(Key::Enter)];
            if i > 0 {
                events.push(event(Key::ArrowDown));
            }
            let mut app = crate::app::tests::demo_app(&ctx);
            let mut run = ctx.run_ui(egui::RawInput { events, ..egui::RawInput::default() }, |ui| {
                let nav = ui.input_mut(|input| MenuNav::take(input, false));
                nav.apply(&mut menu, &enabled);
                let entry = menu.chosen.expect("Enter picked a command");
                assert_eq!(ux_side::chosen_id(&entries, entry), Some(def.id));
                let result = result_index(&view, entry).expect("the menu item maps to a command");
                activate(&mut app, ui.ctx(), CommanderUi::default(), &rows[result], &mut Vec::new());
                assert_eq!(app.ui.recent.first().map(String::as_str), Some(def.id));
            });
            run.textures_delta.clear();
        }
    }
}
