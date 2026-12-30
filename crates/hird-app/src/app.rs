//! The window: shell layout, input, and the loop that applies hub messages.
//!
//! Rendering reads the state and records [`Action`]s; they are applied after the frame's UI
//! is built, so drawing never mutates what it is drawing from. The UI thread never blocks:
//! the hub link is polled (non-blocking), and a repaint is requested only when something
//! arrived (the link's waker), the demo is streaming, or an arrow is fading.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
#[cfg(feature = "hub")]
use std::sync::Mutex;

use egui::{self, Key};
use hird_core::activity::Expansion;
use hird_core::agents::{PanelInput, PanelMode};
use hird_core::attention::AttentionMap;
use hird_core::client::Client;
use hird_core::demo::ssh::{ScriptedSsh, SshScript};
use hird_core::demo::{DEMO_CLIENT, DemoHub, Scenario, Scene};
use hird_core::fork::ForkChoice;
use hird_core::history::{Anchor, Place};
use hird_core::mode_confirm::ModeTarget;
use hird_core::permission::BudgetFields;
use hird_core::prefs::{SendKey, UiPrefs};
use hird_core::settings::Page;
use hird_core::sidebar::Grouping;
use hird_core::ssh_setup::{SetupRecord, SshSetupBackend};
use hird_core::attachments::DraftRef;
use hird_core::controls::{self, ControlRowView, FastToggle, Speed};
use hird_core::state::{AgentsPolicy, HelloOutcome, SendAs};
use hird_core::ThreadKey;
use hird_protocol::attach::TargetTransport;
use hird_protocol::{Address, ClientId, InstanceId, ItemId, ModeId, ProviderKind, QuestionId, RequestId, RequestResponse, TargetId};

#[cfg(feature = "hub")]
use crate::attach::{AttachConfig, HubAttach, LinkStatus, SharedAttach};
use crate::markdown;
use crate::screenshot::Shots;
use crate::theme::{self, Palette, ThemeChoice};

/// Which menu is open (one at a time).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Menu {
    Grouping,
    /// The sidebar's ordering (D116).
    Ordering,
    Context(ThreadKey),
    /// The menu of the sidebar's selection (D138), opened on this selected row.
    Selection(ThreadKey),
    /// A section header's menu, by section id: Archive all, Mute all (D138); a temporary
    /// project's also has Create project… and Dismiss all.
    Header(String),
    Project,
    /// The new-thread sentence's machine menu (cross-machine-projects).
    DraftMachine,
    DraftWorktree,
    Model,
    Effort,
    Speed,
    Mode,
    Agents,
    /// The WSL distro dropdown of Settings → Targets.
    WslDistro,
    /// A selector on a Settings preference row.
    Preference(hird_core::settings::preferences::SettingId),
    SettingsPages,
    Demo,
    /// A row's PR badge menu (D119): Create a new PR, Copy link.
    PrBadge(ThreadKey),
}

/// Sidebar rows being dragged to another group (D144).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct DragRows {
    /// The threads: the selection when the dragged row is in one of two or more, else the row.
    pub keys: Vec<ThreadKey>,
    /// Screenshots only: draw the drag as if the pointer were over this section.
    pub force_over: Option<String>,
}

/// The user's in-progress answers to a question card. UI memory only: never written to the
/// state or to disk, so a secret is never cached.
#[derive(Clone, Debug, Default)]
pub(crate) struct QuestionDraft {
    pub selected: BTreeMap<QuestionId, BTreeSet<String>>,
    pub other: BTreeMap<QuestionId, String>,
}

/// The fork dialog (screen 11).
#[derive(Clone, Debug)]
pub(crate) struct ForkDialog {
    pub key: ThreadKey,
    pub choice: ForkChoice,
    pub preview_open: bool,
    pub keep_children: bool,
    /// A handoff's first message, typed in the dialog.
    pub message: String,
}

/// View state that is not application state.
#[derive(Debug)]
pub(crate) struct UiState {
    /// A mouse and keyboard, or touch (the Android client's `shell.inputMode`): only the
    /// texts that name an input mechanic change.
    pub input: hird_core::input::InputMode,
    /// The desktop, or the Android app (`shell.platform`): the tray and renderer settings.
    pub platform: hird_core::input::Platform,
    pub visible_requests: Vec<hird_protocol::attach::RequestLocation>,
    pub grouping: Grouping,
    pub collapsed_groups: BTreeSet<String>,
    pub settled_open: BTreeSet<String>,
    pub sidebar_discovery: hird_core::sidebar_discovery::Prefs,
    pub search: String,
    pub desktop: crate::desktop_ui::View,
    /// **Threads | Schedules | Desktops** at the top of the sidebar (P627, P698).
    pub sidebar_tab: hird_core::schedules::SidebarTab,
    pub muted_open: bool,
    /// In-memory disclosure for this UI instance, shared by every chat.
    pub commands_expanded: bool,
    pub chat_width: hird_core::shell_layout::ChatWidth,
    pub chat_alignment: hird_core::shell_layout::ChatAlignment,
    pub pill_position: f32,
    pub pill_limit: usize,
    pub pill_drag: Option<f32>,
    pub pill_wait_for_exit: bool,
    pub ultrafast_confirm: Option<DraftRef>,
    pub question_dismiss_confirm: Option<(ThreadKey, RequestId, Option<hird_protocol::TurnId>)>,
    pub workflow_stop_confirm: Option<(ThreadKey, ItemId)>,
    /// The Archived section is open.
    pub archived_open: bool,
    /// The Mute dialog.
    pub mute: Option<hird_core::mute::MuteDialog>,
    /// Scroll the thread list to its end on the next frame (screenshots).
    pub sidebar_to_end: bool,
    /// Reveal the older results after asking for them from a project header.
    pub sidebar_older_reveal: Option<hird_core::sidebar_discovery::OlderScope>,
    /// The sidebar's width, or the strip (D94).
    pub sidebar: hird_core::strip::SidebarSize,
    /// The docked agents panel's width (D105), and its width when a drag of its edge began.
    pub agents_width: f32,
    pub agents_drag: Option<f32>,
    /// The edge's width when a drag of it began.
    pub sidebar_drag: Option<f32>,
    /// The strip's hover card: its open/close rule and the thread it shows.
    pub strip_hover: hird_core::hover::HoverCard,
    pub strip_hover_key: Option<(ThreadKey, egui::Rect)>,
    pub expansion: Expansion,
    pub panel: PanelMode,
    /// The agents card's open/close rule.
    pub hover: hird_core::hover::HoverCard,
    pub dock_preview: crate::agents_ui::DockPreview,
    /// What the floating pill drew last frame: its icons and its "more" item (D168).
    pub pill_icons: usize,
    pub pill_more: Option<egui::Rect>,
    /// The keyboard is on the pill: the index of its icon that had the focus. The card it
    /// opened stays open, Enter or Down moves the focus to the card's first control (Dock),
    /// Esc gives it back to this icon and closes the card.
    pub pill_keys: Option<usize>,
    /// The card was entered from the pill by keyboard (that icon's index): Esc goes back.
    pub card_keys: Option<usize>,
    /// Focus this pill icon when the pill is next drawn.
    pub pill_focus: Option<usize>,
    /// Focus the card's Dock when it is next drawn.
    pub card_focus_dock: bool,
    /// Esc gave the focus back to this pill icon: its focus does not open the card again until
    /// Enter or Down (or the focus moves on).
    pub pill_quiet: Option<usize>,
    /// The card opens scrolled to the agents the pill hides (the pointer came from "more").
    pub card_to_hidden: bool,
    /// The docked panel's "N finished" folds that are open, by relation (D168).
    pub dock_folds_open: [bool; 3],
    /// Siblings are outside the pill's relations and have their own dock disclosure.
    pub dock_siblings_open: bool,
    /// Scroll the docked panel to its first fold once (screenshots).
    pub dock_to_fold: bool,
    /// Open the budget duration's time-limit menu once (screenshots, P352).
    pub open_budget_menu: bool,
    pub menu: Option<Menu>,
    /// The sidebar's ordering (D116).
    pub ordering: hird_core::sidebar::Ordering,
    /// Holds a reorder back while the pointer is over the list (D116).
    pub steady: hird_core::sidebar::Steady,
    /// The sidebar list's rectangle last frame (for the hold).
    pub list_rect: Option<egui::Rect>,
    /// The Needs-you button's cycle (D117).
    pub needs_cycle: hird_core::sidebar::NeedsCycle,
    /// The Delete confirmation (D110).
    pub delete: Option<hird_core::thread_menu::DeleteDialog>,
    /// The mode confirmation's worker list is shown (30a).
    pub mode_workers_open: bool,
    /// "Open in browser…": the thread, the address typed, and why it could not open.
    pub open_address: Option<(ThreadKey, String, Option<String>)>,
    /// Screenshots only: a production dialog view shown on the host as it is (one whose real
    /// trigger needs what the demo has not: a browser engine, an Ultrafast offer).
    pub scene_dialog: Option<hird_core::dialog_view::DialogView>,
    /// The commands the window's shortcuts matched this pass, run at its end
    /// ([`HirdApp::run_shortcuts`]): each with whether it may put the caret in a composer, and
    /// the request card that had the focus.
    pub pending_commands: Vec<(hird_core::commands::Cmd, bool, Option<ItemId>)>,
    /// The destinations of the clipboard reads handed to the OS (egui's RequestPaste), in order.
    pub os_pastes: std::collections::VecDeque<Option<crate::files::PasteTarget>>,
    /// The paste chord was pressed this pass: the clipboard is read when the shortcuts act.
    pub paste_pending: bool,
    /// The Archive confirmation (D111).
    pub archive: Option<hird_core::thread_menu::ArchiveDialog>,
    /// The Tags dialog of one thread or a selection.
    pub tags: Option<hird_core::tags::TagsDialog>,
    /// Settings → Tags: the tag being written, if any.
    pub tag_draft: Option<hird_core::tags::TagDraft>,
    /// Settings → Tags: the tag whose Delete asks for a second click.
    pub tag_delete: Option<String>,
    /// Settings → Tags: the fuzzy filter over the list.
    pub tag_filter: String,
    /// **Update now**'s confirmation, while turns would be interrupted.
    pub update_now: Option<hird_core::components::UpdateNowDialog>,
    /// The bulk Archive confirmation (D138).
    pub bulk_archive: Option<hird_core::bulk::BulkArchiveDialog>,
    /// The Move dialog (D144).
    pub move_dialog: Option<hird_core::moving::MoveDialog>,
    /// Rows being dragged to another group (D144).
    pub drag: Option<DragRows>,
    /// Each section of the sidebar drawn last frame and the area it covers (header and rows),
    /// for dropping dragged rows on it.
    pub drop_zones: Vec<(String, egui::Rect)>,
    /// Section headers drawn last frame (tests find a group's header by it).
    pub list_heads: Vec<(String, egui::Rect)>,
    /// The sidebar's multi-selection (D138), window-local.
    pub list_sel: hird_core::bulk::ListSelection,
    /// Every listed sidebar row in display order, as last drawn.
    pub list_order: Vec<ThreadKey>,
    /// The section of each row of `list_order` (grouped by tag, a thread is listed under each
    /// of its tags: the section tells which of its rows was clicked).
    pub list_order_sections: Vec<String>,
    /// The sidebar rows drawn last frame and where (tests find rows by it).
    pub list_rows: Vec<(ThreadKey, egui::Rect)>,
    /// A header's menu was drawn this frame (a header can be drawn twice: in place and sticky).
    pub header_menu_drawn: bool,
    /// Keyboard focus is in the sidebar list (a row was clicked last): Esc, Ctrl+A and
    /// Shift+↑/↓ act on the selection.
    pub list_focus: bool,
    /// The `+N` list of a PR badge while it is open, and where it was drawn (D119).
    pub pr_more: Option<((ThreadKey, String), egui::Rect)>,
    /// The threads whose rows were drawn this frame (their pull requests are kept fresh).
    pub pr_visible: Vec<ThreadKey>,
    /// The last Android pull request text edit acknowledged by the controller.
    pub pr_edit_revision: u64,
    /// Screenshots only: show this sidebar row's `+N` list as if hovered.
    pub pr_more_force: Option<ThreadKey>,
    /// Screenshots only: show this account's rate-limit tooltip as if hovered (D161).
    pub limits_tip_force: Option<String>,
    /// Focus this request card's first button on the next frame.
    pub focus_card: Option<ItemId>,
    pub focus_wake: Option<(ThreadKey, String)>,
    /// Distinguishes repeated Android jumps to the same transcript item.
    pub transcript_focus_serial: u64,
    /// Scroll the transcript to this item on the next frame.
    pub scroll_to: Option<ItemId>,
    /// Scroll the transcript to the end on the next frame.
    pub scroll_end: bool,
    /// A partial opening drawn in this egui pass, acknowledged after the pass settles.
    pub history_viewport_drawn: Option<ThreadKey>,
    pub history_page_action: Option<Action>,
    /// The open thread is scrolled up from its newest message (D142): which thread, and how
    /// many live messages had arrived when the view left the bottom.
    pub away_from_end: Option<(ThreadKey, usize)>,
    /// The open thread's transcript ended its last pass scrolled to the very end: which
    /// thread, and the height of its view. The next pass starts at the end of its own layout
    /// (D152) instead of where egui's stick-to-bottom left it one pass ago.
    pub at_end: Option<ThreadKey>,
    /// The open thread's transcript ended its last pass scrolled up: which thread, the block
    /// at the top of its view (by identity) and the view's top relative to that block's. The
    /// next pass keeps that block where it was on screen, whatever was measured above it
    /// (D163, P250).
    pub scroll_anchor: Option<(ThreadKey, u64, f32)>,
    /// An input method is composing in the composer.
    pub ime_composing: bool,
    /// The skill picker over the composer (`/` and `$`).
    pub(crate) skills: crate::skills_ui::Picker,
    /// The same picker over the Android composer.
    pub(crate) view_skills: crate::skills_ui::ViewSkills,
    /// Last renderer stop receipts (composer key, local token), not hub acknowledgements.
    pub(crate) voice_stop_token: Option<(String, String)>,
    pub(crate) turn_stop_token: Option<(String, String)>,
    pub(crate) view_text: std::cell::RefCell<crate::view_controller::TextUpdates>,
    pub settings: bool,
    pub settings_page: Page,
    /// Settings → Advanced → Hub → Transfer hub to…: the destination picked, and whether the
    /// candidates were asked for while the page is shown.
    pub transfer_target: Option<TargetId>,
    pub transfer_asked: bool,
    /// The saved hubs' drop-down is open (egui).
    pub hubs_menu: bool,
    /// Settings → Hubs… → Add a hub, as typed (egui).
    pub hub_add: (String, String),
    /// egui's confirmations: Transfer, Remove this hub, Start the hub here again.
    pub transfer_confirm: Option<TargetId>,
    pub hub_remove_confirm: Option<String>,
    /// Settings → Hubs → Remove This PC, open (P435).
    #[cfg(feature = "hub")]
    pub remove_local: Option<local_choice::RemoveLocal>,
    /// Settings → Hubs… → Rename…: the hub's key and the label as typed (egui inline, Android dialog).
    pub hub_rename: Option<(String, String)>,
    pub reclaim_confirm: Option<String>,
    /// Settings → Advanced → Hub → Update HIRD on <pc>…, confirming (P453).
    pub pc_update_confirm: Option<String>,
    pub theme: ThemeChoice,
    pub themes: std::sync::Arc<hird_core::themes::Catalog>,
    pub font_size: f32,
    pub fonts: hird_core::prefs::FontPrefs,
    pub send_key: SendKey,
    /// D127: closing the window hides it to the tray.
    pub tray_on_close: bool,
    /// Settings → Terminal and the terminal panel's height (P338, P339).
    pub terminal: hird_core::prefs::TerminalPrefs,
    pub questions: HashMap<(ThreadKey, RequestId), QuestionDraft>,
    /// What the user entered in each open external dialog (P418): target, thread (or
    /// [`hird_protocol::attach::INBOX_THREAD`]), request. Secret values live only here.
    pub dialog_drafts: HashMap<(TargetId, hird_protocol::ThreadId, RequestId), hird_core::dialogs::DialogDraft>,
    /// The inbox dialog shown over the shell (opened from Needs you or a notification).
    pub inbox_dialog: Option<(TargetId, RequestId)>,
    /// Updates (updates-gist), opened from the envelope beside New.
    pub updates: Option<crate::updates_ui::Session>,
    /// The last Android draft edit acknowledged for a hosted request.
    pub inbox_edit_revision: Option<(TargetId, RequestId, u64)>,
    pub budgets: HashMap<(ThreadKey, RequestId), BudgetFields>,
    /// What the user chose about a clone in each open permission prompt (cross-machine-projects).
    pub clone_choices: HashMap<(ThreadKey, RequestId), hird_core::permission::CloneChoice>,
    /// The permission prompt whose projects folder the open folder picker is for.
    pub picker_for_prompt: Option<(ThreadKey, RequestId)>,
    /// Settings → Targets › Projects folder: the target, the folder as typed.
    pub projects_folder_edit: Option<(TargetId, String)>,
    pub focus_search: bool,
    pub sidebar_drawer: Option<crate::sidebar::Drawer>,
    /// The preceding shell pass presented the inline sidebar.
    pub sidebar_was_inline: bool,
    pub focus_composer: bool,
    pub rename: Option<(ThreadKey, String)>,
    pub create_project: Option<CreateProject>,
    /// The folder picker (P606), over what opened it.
    pub folder_picker: Option<crate::folder_picker::PickerDialog>,
    pub fork: Option<ForkDialog>,
    /// Narrow layout: the thread list is open as an overlay.
    pub threads_overlay: bool,
    /// Screenshots only: show the "Drop to attach" target as if files were dragged over.
    pub drop_preview: bool,
    /// Screenshots only: the pointer rests here (a hovered menu row).
    pub shot_pointer: Option<egui::Pos2>,
    /// Screenshots only: lay the shell out in this size instead of the window's.
    pub layout_size: Option<egui::Vec2>,
    /// Screenshots only: draw this state sheet (`hird_core::design::sheet`) instead of the shell.
    pub ux_sheet: Option<String>,
    /// Screenshots only: interaction states forced on painters, by anchor id.
    pub forced: std::collections::HashMap<String, hird_core::design::Interaction>,
    /// With a side pane open, the docked Related agents panel sits inside the chat column
    /// (docs/12-files.md#where-the-pane-sits): its width, set by the shell before the thread
    /// is drawn, and the rectangles the thread view left for it and for the floating pill.
    pub chat_dock: Option<egui::Rect>,
    pub chat_column: Option<egui::Rect>,
    /// The thread has Related agents to show beside the side pane (pill or docked panel).
    /// Reserve the floating pill’s gutter beside the transcript, composer or maximised terminal.
    pub chat_gutter: bool,
    pub compact_agents_open: Option<ThreadKey>,
    pub floating_agents_open: bool,
    /// The top of the terminal panel under the composer this frame, when it is open and not
    /// maximised: the floating pill stays above it.
    pub terminal_top: Option<f32>,
    /// The settings pages' own state.
    pub set: crate::settings::SettingsUi,
    /// Transcript block heights as last drawn, keyed by block identity, not content (D152, P200).
    pub heights: HashMap<u64, f32>,
    /// Guessed heights of transcript blocks not drawn yet, by block identity: the item's
    /// revision and the width each was guessed for (D163, P251).
    pub guesses: HashMap<u64, (u64, f32, f32)>,
    /// Tests only: the transcript's geometry, one entry per pass.
    #[cfg(test)]
    pub geom: Vec<crate::thread::Geom>,
    /// Tests only: every action applied, in order (what a control dispatched).
    #[cfg(test)]
    pub applied: Vec<Action>,
    /// Tests only: guess every unmeasured message block at a flat 60 points, as before D163.
    #[cfg(test)]
    pub flat_guesses: bool,
    /// The transcript's text selection.
    pub btw: crate::btw::Input,
    pub planning: crate::planning::Plans,
    pub textsel: crate::seltext::TextSel,
    /// Parsed diffs of file changes.
    pub diffs: crate::thread::DiffCache,
    /// Back and forward.
    pub history: hird_core::history::History,
    /// Restore this reading position in the transcript on the next frame.
    pub restore: Option<hird_core::history::Anchor>,
    /// A history button's list is open (true: forward).
    pub nav_menu: Option<bool>,
    /// The highlighted row of that list (keyboard).
    pub nav_sel: usize,
    /// A press on a history button opened its list by holding: its release is not a click.
    pub nav_held: bool,
    /// The Commander, while open (D130).
    pub commander: Option<crate::commander::CommanderUi>,
    /// The key bindings in effect (D131).
    pub bindings: hird_core::commands::Bindings,
    /// The Commander's recently used commands, most recent first.
    pub recent: Vec<String>,
    pub(crate) composer_history: Arc<[String]>,
    /// Submissions made after the in-flight history read was sent, newest first.
    pub(crate) composer_history_loading: Option<Vec<String>>,
    pub(crate) desktop_call_consent: bool,
    /// Settings → Voice call language (`""`: the device's).
    pub(crate) voice_language: String,
    pub(crate) composer_history_walk: Option<(DraftRef, usize)>,
    pub(crate) dismissed_artifacts: BTreeSet<String>,
    /// **Not now** on the Move to Tailscale card: the SSH targets then (`ui_state`).
    pub(crate) tailnet_card_dismissed: BTreeSet<String>,
    /// The request card whose button has keyboard focus (set while drawing it).
    pub card_focus: Option<ItemId>,
    /// "Quit HIRD?" is asked (Quit with the tray off).
    pub quit_confirm: bool,
    /// Finished turns whose work the user opened again (D156).
    pub worked: hird_core::turns::Opened,
    /// The timeline beside the transcript (D153).
    pub timeline: crate::timeline::TimelineUi,
}

impl UiState {
    fn new(theme: ThemeChoice) -> Self {
        Self {
            input: hird_core::input::InputMode::default(),
            platform: hird_core::input::Platform::default(),
            visible_requests: Vec::new(),
            grouping: Grouping::default(),
            collapsed_groups: BTreeSet::new(),
            settled_open: BTreeSet::new(),
            sidebar_discovery: Default::default(),
            search: String::new(),
            desktop: Default::default(),
            sidebar_tab: hird_core::schedules::SidebarTab::Threads,
            muted_open: false,
            commands_expanded: false,
            chat_width: Default::default(),
            chat_alignment: Default::default(),
            pill_position: 0.5,
            pill_limit: hird_core::agents::DEFAULT_PILL_LIMIT,
            pill_drag: None,
            pill_wait_for_exit: false,
            ultrafast_confirm: None,
            question_dismiss_confirm: None,
            workflow_stop_confirm: None,
            archived_open: false,
            mute: None,
            sidebar_to_end: false,
            sidebar_older_reveal: None,
            sidebar: hird_core::strip::SidebarSize::default(),
            agents_width: hird_core::prefs::AGENTS_DEFAULT_WIDTH,
            agents_drag: None,
            sidebar_drag: None,
            strip_hover: hird_core::hover::HoverCard::default(),
            strip_hover_key: None,
            expansion: Expansion::default(),
            panel: PanelMode::Pill,
            hover: hird_core::hover::HoverCard::default(),
            dock_preview: crate::agents_ui::DockPreview::default(),
            pill_icons: 0,
            pill_more: None,
            pill_keys: None,
            card_keys: None,
            pill_focus: None,
            card_focus_dock: false,
            pill_quiet: None,
            card_to_hidden: false,
            dock_folds_open: [false; 3],
            dock_siblings_open: false,
            dock_to_fold: false,
            open_budget_menu: false,
            menu: None,
            ordering: hird_core::sidebar::Ordering::default(),
            steady: hird_core::sidebar::Steady::default(),
            list_rect: None,
            needs_cycle: hird_core::sidebar::NeedsCycle::default(),
            delete: None,
            mode_workers_open: false,
            open_address: None,
            scene_dialog: None,
            pending_commands: Vec::new(),
            os_pastes: std::collections::VecDeque::new(),
            paste_pending: false,
            archive: None,
            tags: None,
            tag_draft: None,
            tag_delete: None,
            tag_filter: String::new(),
            update_now: None,
            bulk_archive: None,
            move_dialog: None,
            drag: None,
            drop_zones: Vec::new(),
            list_heads: Vec::new(),
            list_sel: hird_core::bulk::ListSelection::default(),
            list_order: Vec::new(),
            list_order_sections: Vec::new(),
            list_rows: Vec::new(),
            header_menu_drawn: false,
            list_focus: false,
            pr_more: None,
            pr_visible: Vec::new(),
            pr_edit_revision: 0,
            pr_more_force: None,
            limits_tip_force: None,
            focus_card: None,
            focus_wake: None,
            transcript_focus_serial: 0,
            scroll_to: None,
            scroll_end: false,
            history_viewport_drawn: None,
            history_page_action: None,
            away_from_end: None,
            at_end: None,
            scroll_anchor: None,
            ime_composing: false,
            skills: Default::default(),
            view_skills: Default::default(),
            voice_stop_token: None,
            turn_stop_token: None,
            view_text: Default::default(),
            settings: false,
            settings_page: Page::Targets,
            transfer_target: None,
            transfer_asked: false,
            hubs_menu: false,
            hub_add: (String::new(), String::new()),
            transfer_confirm: None,
            hub_remove_confirm: None,
            #[cfg(feature = "hub")]
            remove_local: None,
            hub_rename: None,
            reclaim_confirm: None,
            pc_update_confirm: None,
            theme,
            themes: Default::default(),
            font_size: theme::size::UI,
            fonts: Default::default(),
            send_key: SendKey::Enter,
            tray_on_close: true,
            terminal: hird_core::prefs::TerminalPrefs::default(),
            questions: HashMap::new(),
            dialog_drafts: HashMap::new(),
            inbox_dialog: None,
            updates: None,
            inbox_edit_revision: None,
            budgets: HashMap::new(),
            clone_choices: HashMap::new(),
            picker_for_prompt: None,
            projects_folder_edit: None,
            focus_search: false,
            sidebar_drawer: None,
            sidebar_was_inline: false,
            focus_composer: false,
            rename: None,
            create_project: None,
            folder_picker: None,
            fork: None,
            threads_overlay: false,
            drop_preview: false,
            shot_pointer: None,
            layout_size: None,
            ux_sheet: None,
            forced: std::collections::HashMap::new(),
            chat_dock: None,
            chat_gutter: false,
            compact_agents_open: None,
            floating_agents_open: false,
            terminal_top: None,
            chat_column: None,
            set: crate::settings::SettingsUi::default(),
            heights: HashMap::new(),
            guesses: HashMap::new(),
            #[cfg(test)]
            geom: Vec::new(),
            #[cfg(test)]
            applied: Vec::new(),
            #[cfg(test)]
            flat_guesses: false,
            btw: Default::default(),
            planning: Default::default(),
            textsel: crate::seltext::TextSel::default(),
            diffs: crate::thread::DiffCache::default(),
            history: hird_core::history::History::default(),
            composer_history: Default::default(),
            composer_history_loading: None,
            desktop_call_consent: false,
            voice_language: String::new(),
            composer_history_walk: None,
            dismissed_artifacts: BTreeSet::new(),
            tailnet_card_dismissed: BTreeSet::new(),
            restore: None,
            nav_menu: None,
            nav_sel: 0,
            nav_held: false,
            commander: None,
            bindings: hird_core::commands::Bindings::default(),
            recent: Vec::new(),
            card_focus: None,
            quit_confirm: false,
            worked: hird_core::turns::Opened::default(),
            timeline: crate::timeline::TimelineUi::default(),
        }
    }

    pub(crate) fn toggle_menu(&mut self, m: Menu) {
        if self.menu.as_ref() == Some(&m) {
            self.menu = None;
        } else {
            self.menu = Some(m);
        }
    }

    /// The persisted choices as they are now.
    pub(crate) fn prefs(&self) -> UiPrefs {
        UiPrefs {
            diff_side_by_side: false, // Side pane preferences are collected in persist_prefs.
            grouping: self.grouping,
            collapsed_groups: self.collapsed_groups.clone(),
            sidebar_discovery: self.sidebar_discovery.clone(),
            ordering: self.ordering,
            docked: self.panel == PanelMode::Docked,
            theme: self.theme,
            themes: self.themes.clone(),
            muted_open: self.muted_open,
            font_size: self.font_size,
            chat_alignment: self.chat_alignment,
            fonts: self.fonts.clone(),
            send_key: self.send_key,
            sidebar: self.sidebar,
            agents_width: self.agents_width,
            pill_position: self.pill_position,
            pill_limit: self.pill_limit,
            tray_on_close: self.tray_on_close,
            bindings: self.bindings.overrides.clone(),
            terminal_commands: self.bindings.in_terminal.clone(),
            recent: self.recent.clone(),
            composer_history: self.composer_history.clone(),
            desktop_call_consent: self.desktop_call_consent,
            voice_language: self.voice_language.clone(),
            dismissed_artifacts: self.dismissed_artifacts.clone(),
            tailnet_card_dismissed: self.tailnet_card_dismissed.clone(),
            terminal: self.terminal,
        }
    }

    #[cfg_attr(not(feature = "hub"), allow(dead_code))]
    fn load_prefs(&mut self, p: &UiPrefs) {
        self.grouping = p.grouping;
        self.collapsed_groups = p.collapsed_groups.clone();
        self.sidebar_discovery = p.sidebar_discovery.clone();
        self.ordering = p.ordering;
        self.panel = if p.docked { PanelMode::Docked } else { PanelMode::Pill };
        self.theme = p.theme;
        self.themes = p.themes.clone();
        self.muted_open = p.muted_open;
        self.font_size = p.font_size;
        self.chat_alignment = p.chat_alignment;
        self.fonts = p.fonts.clone();
        self.send_key = p.send_key;
        self.sidebar = p.sidebar;
        self.agents_width = p.agents_width;
        self.pill_position = p.pill_position;
        self.pill_limit = p.pill_limit;
        self.tray_on_close = p.tray_on_close;
        self.bindings.overrides = p.bindings.clone();
        self.bindings.in_terminal = p.terminal_commands.clone();
        self.recent = p.recent.clone();
        self.composer_history = p.composer_history.clone();
        self.desktop_call_consent = p.desktop_call_consent;
        self.voice_language = p.voice_language.clone();
        self.composer_history_walk = None;
        self.dismissed_artifacts = p.dismissed_artifacts.clone();
        self.tailnet_card_dismissed = p.tailnet_card_dismissed.clone();
        self.terminal = p.terminal;
    }
}

/// The Create project dialog (screen 29).
#[derive(Clone, Debug)]
pub(crate) struct CreateProject {
    pub target: TargetId,
    pub folder: String,
    pub name: String,
    /// "Use the repository root: …", when the folder is inside one.
    pub repo_root: Option<String>,
    /// The draft to put in the project once created ("New project…" from a draft).
    pub for_draft: Option<u64>,
    /// The name last suggested for the folder: a name still equal to it (or empty) follows
    /// the folder; one the user typed does not.
    pub suggested: String,
    /// Changes when the window replaces text in the fields (the picker's folder, the
    /// suggested name): a renderer drops its draft.
    pub field_revision: u32,
    /// "From: Clone a repository" (offered when the target can clone, `projectClone`).
    pub cloning: bool,
    /// The repository's URL.
    pub url: String,
    /// The folder the clone goes into.
    pub parent: String,
    /// The clone's own folder: the repository's name until the user changes it.
    pub folder_name: String,
    pub folder_name_edited: bool,
    /// The project's name when cloning: the folder's until the user changes it.
    pub clone_name: String,
    pub clone_name_edited: bool,
    /// The last clone sent, followed in `AppState::project_clones`.
    pub clone_op: Option<hird_protocol::OpId>,
    /// What that clone was sent with ([`Self::clone_details`]): an operation id is only ever
    /// asked again with the same details.
    pub clone_sent: Option<[String; 4]>,
}

impl CreateProject {
    /// A draft for `folder` on `target`, named `name`; a clone goes beside the folder.
    pub(crate) fn new(target: TargetId, folder: &str, name: String, repo_root: Option<String>) -> Self {
        Self {
            target,
            folder: folder.to_owned(),
            suggested: name.clone(),
            name,
            repo_root,
            for_draft: None,
            field_revision: 0,
            cloning: false,
            url: String::new(),
            parent: hird_core::folder_picker::parent_of(folder).filter(|_| folder.trim() != "~").unwrap_or_else(|| "~".to_owned()),
            folder_name: String::new(),
            folder_name_edited: false,
            clone_name: String::new(),
            clone_name_edited: false,
            clone_op: None,
            clone_sent: None,
        }
    }

    /// After the folder changed (typed, chosen, or `~` learned): the name follows it while the
    /// user has not typed one.
    pub(crate) fn folder_changed(&mut self, home: Option<&str>) {
        if hird_core::folder_picker::follow_name(&mut self.name, &mut self.suggested, &self.folder, home) {
            self.field_revision += 1;
        }
    }

    /// Where Browse… opens the folder picker: at the project's folder, or where the clone goes.
    pub(crate) fn browse_start(&self) -> String {
        if self.cloning { self.parent.clone() } else { self.folder.clone() }
    }

    /// The folder picker chose `path`: it fills the field Browse… was pressed beside.
    pub(crate) fn use_folder(&mut self, path: &str, home: Option<&str>) {
        if self.cloning {
            path.clone_into(&mut self.parent);
        } else {
            path.clone_into(&mut self.folder);
            self.folder_changed(home);
        }
        self.field_revision += 1;
    }

    /// Whether the target can clone into a new project.
    pub(crate) fn can_clone(&self, state: &hird_core::state::AppState) -> bool {
        state.target(&self.target).and_then(|t| t.entry.state.daemon.as_ref()).is_some_and(|d| d.project_clone)
    }

    /// The source selector chose `item`.
    pub(crate) fn choose(&mut self, selector: &str, item: &str) {
        if selector != hird_core::projects::SOURCE {
            return;
        }
        let cloning = item == hird_core::projects::SOURCE_CLONE;
        if cloning != self.cloning {
            self.cloning = cloning;
            self.field_revision += 1;
        }
    }

    /// A field's text changed. The clone's folder follows the URL, and its project name the
    /// folder, until the user types their own.
    pub(crate) fn edit(&mut self, field: &str, text: String, home: Option<&str>) {
        match field {
            "name" if self.cloning => {
                self.clone_name_edited = !text.trim().is_empty();
                self.clone_name = text;
            }
            "name" => self.name = text,
            "folder" => {
                self.folder = text;
                self.folder_changed(home);
            }
            "parent" => self.parent = text,
            "url" => {
                if !self.folder_name_edited {
                    let folder = hird_core::projects::repo_folder_name(&text);
                    if folder != self.folder_name {
                        self.folder_name = folder;
                        // A renderer that keeps its fields' drafts drops them for the new values.
                        self.field_revision += 1;
                    }
                    self.follow_folder_name();
                }
                self.url = text;
            }
            "folderName" => {
                self.folder_name_edited = !text.trim().is_empty();
                self.folder_name = text;
                self.follow_folder_name();
            }
            _ => {}
        }
    }

    /// The clone's project name follows its folder until the user types one; a change the
    /// window made is a new field revision.
    fn follow_folder_name(&mut self) {
        let name = self.folder_name.trim();
        if !self.clone_name_edited && self.clone_name != name {
            name.clone_into(&mut self.clone_name);
            self.field_revision += 1;
        }
    }

    /// The clone's details as typed: URL, where it goes, its folder, the project's name.
    pub(crate) fn clone_details(&self) -> [String; 4] {
        [self.url.trim(), self.parent.trim(), self.folder_name.trim(), self.clone_name.trim()].map(str::to_owned)
    }

    /// The operation to ask again: the last clone's, when its outcome is unknown and nothing
    /// was changed since — the target then answers with what happened instead of cloning
    /// twice. Changed details are a new clone.
    pub(crate) fn clone_to_check(&self, state: &hird_core::state::AppState) -> Option<hird_protocol::OpId> {
        use hird_core::state::CloneStatus;
        self.clone_op.clone()
            .filter(|op| matches!(state.project_clones.get(op), Some(CloneStatus::Failed { unknown: true, .. })))
            .filter(|_| self.clone_sent.as_ref() == Some(&self.clone_details()))
    }

    pub(crate) fn clone_progress<'a>(&self, state: &'a hird_core::state::AppState) -> hird_core::projects::CloneProgress<'a> {
        use hird_core::projects::CloneProgress;
        use hird_core::state::CloneStatus;
        match self.clone_op.as_ref().and_then(|op| state.project_clones.get(op)) {
            Some(CloneStatus::Running) => CloneProgress::Running,
            // "Check and clone" only while the details are the ones sent.
            Some(CloneStatus::Failed { message, unknown, .. }) => CloneProgress::Failed { message, unknown: *unknown && self.clone_to_check(state).is_some() },
            Some(CloneStatus::Done) | None => CloneProgress::Idle,
        }
    }

    /// The dialog (screen 29): from a folder, or — when the target can clone — from a repository.
    pub(crate) fn view(&self, state: &hird_core::state::AppState, moving: usize) -> hird_core::dialog_view::DialogView {
        let machine = state.target_name(&self.target);
        let can_clone = self.can_clone(state);
        if can_clone && self.cloning {
            let c = hird_core::projects::CloneView {
                machine: &machine,
                url: &self.url,
                parent: &self.parent,
                folder_name: &self.folder_name,
                name: &self.clone_name,
                progress: self.clone_progress(state),
            };
            return hird_core::projects::clone_dialog(&c);
        }
        let mut v = hird_core::projects::create_dialog(&machine, &self.folder, &self.name, self.repo_root.as_deref(), moving);
        if can_clone {
            v.body.insert(1, hird_core::projects::source_selector(false));
        }
        v
    }

    /// What pressing the primary action does now, if it can be pressed.
    pub(crate) fn submit(&self, state: &hird_core::state::AppState, moving: usize) -> Option<Action> {
        let action = if self.cloning && self.can_clone(state) { "clone" } else { "create" };
        crate::ux_dialog::allowed(&self.view(state, moving), action).then(|| if action == "clone" { Action::CloneProject } else { Action::CreateProject(self.clone()) })
    }
}

/// A sign-in code (P633): a secret, never shown in a debug print or a log.
#[derive(Clone)]
pub(crate) struct SecretCode(pub String);

impl std::fmt::Debug for SecretCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SecretCode(‹hidden›)")
    }
}

/// What the user did this frame.
#[derive(Clone, Debug)]
pub(crate) enum Action {
    Artifact(ThreadKey, crate::artifacts::ArtifactCard, crate::artifacts::Command),
    OpenImage(crate::images::ImageSource, String),
    OlderHistory(ThreadKey),
    RetryHistory(ThreadKey),
    NewerHistory(ThreadKey),
    FocusHistory(ThreadKey, ItemId),
    LatestHistory(ThreadKey),
    /// Scroll to the newest item already loaded for this transcript.
    JumpToEnd(ThreadKey),
    Open(ThreadKey),
    /// After the Commander or a key opened a thread: the caret goes to its composer when the
    /// user can type there (D149).
    TypeHere,
    OpenAt(ThreadKey, Option<ItemId>),
    OpenRequest(ThreadKey),
    /// Open Updates (updates-gist): the envelope beside New.
    OpenUpdates,
    /// Show a dialog of a target's inbox (P418).
    OpenInboxDialog(TargetId, RequestId),
    /// Answer or dismiss a dialog of a target's inbox.
    RespondInbox { target: TargetId, request: RequestId, answer: hird_protocol::DialogAnswer },
    /// Ask a target what became of an inbox dialog whose answer may not have arrived.
    CheckInbox(TargetId),
    DialogFile(hird_core::dialogs::FileKey, bool),
    DismissQuestionAsk(ThreadKey, RequestId),
    DismissQuestionCancel(ThreadKey, RequestId),
    DismissQuestionConfirm { viewing: ThreadKey, key: ThreadKey, request: RequestId, stop_turn_id: Option<hird_protocol::TurnId> },
    Respond { viewing: ThreadKey, key: ThreadKey, request: RequestId, response: RequestResponse, summary: String },
    Send(ThreadKey),
    /// Send now while a turn runs: steered or interrupting (D166).
    SendNow(ThreadKey),
    /// Open a queued message in the composer for editing.
    QueueEdit(ThreadKey, String),
    /// Leave the edit without saving.
    QueueEditEnd(ThreadKey),
    /// Toggle the running-command disclosure for this window.
    ToggleCommands,
    CommandLogs(ThreadKey, String),
    CommandStop(ThreadKey, String),
    WorkflowStopAsk(ThreadKey, ItemId),
    WorkflowStopCancel(ThreadKey, ItemId),
    WorkflowStop(ThreadKey, ItemId),
    QueueCancel(ThreadKey, String),
    /// Send a queued message now.
    QueuePromote(ThreadKey, String),
    /// A message that was not sent (D165): its text back in the composer, or sent again under
    /// a new op id, or (an unknown outcome) its bubble dismissed.
    EditSend(ThreadKey, ItemId),
    RetrySend(ThreadKey, ItemId),
    DismissSend(ThreadKey, ItemId),
    DismissError(u64, Option<ThreadKey>),
    Stop(ThreadKey),
    StartDraft(u64),
    Compact(ThreadKey),
    NewThread,
    /// **New ▸ Dashboard** (docs/19): the new-thread composer with the dashboard surface.
    NewDashboard,
    /// The header's **Dashboard | Chat** switch.
    DashboardMode(ThreadKey, crate::dashboard::Mode),
    /// **Revoke** in the watched dashboard's Access list.
    DashboardRevoke(hird_protocol::Address),
    /// The sidebar's **Threads | Schedules | Desktops** switch (P627).
    SidebarTab(hird_core::schedules::SidebarTab),
    /// **New** in the Schedules tab.
    NewSchedule,
    Desktop(Option<hird_protocol::attach::DesktopRef>),
    /// A schedule's row.
    OpenSchedule(hird_core::schedules::ScheduleKey),
    /// A schedule draft's **Save**.
    SaveSchedule(u64),
    /// **Run now**.
    RunScheduleNow(hird_core::schedules::ScheduleKey),
    /// **Pause** (true) or **Resume**.
    PauseSchedule(hird_core::schedules::ScheduleKey, bool),
    /// **Delete**.
    DeleteSchedule(hird_core::schedules::ScheduleKey),
    /// **Edit…** on a schedule proposal: open it as a schedule draft.
    EditProposal(ThreadKey, hird_protocol::RequestId),
    /// New → Project → this target (P607): Create project on it, from its home folder.
    NewProject(TargetId),
    StartFirstThread,
    NewAt {
        target: TargetId,
        project: Option<String>,
        worktree: Option<String>,
        folder: Option<String>,
    },
    /// A draft in this thread's project and target, with its harness and model.
    NewInProject(ThreadKey),
    CheckLatest(ThreadKey),
    /// **Take over** a thread another program holds (D140).
    TakeOver(ThreadKey),
    ContinueBudget(Address),
    StopWake(ThreadKey, String),
    GoToWakeSchedule(ThreadKey, hird_core::wake::Destination),
    /// Set, extend or remove an orchestration's time limit (P352); `None` removes it.
    SetTimeLimit(Address, Option<u64>),
    OpenFork(ThreadKey),
    /// Fork; a handoff carries its first message.
    Fork(ThreadKey, ForkChoice, Option<String>, bool),
    SetMuted(ThreadKey, bool),
    /// Mute until a moment (`None`: no end), from the Mute dialog.
    MuteUntil(ThreadKey, Option<i64>),
    /// Open the Mute dialog (`true`: "Change…", prefilled with the current mute).
    OpenMute(ThreadKey, bool),
    Unarchive(ThreadKey),
    ConfirmFamilyArchive,
    /// Ask before archiving (D111).
    OpenArchive(ThreadKey),
    /// Open the Tags dialog for these threads.
    OpenTags(Vec<ThreadKey>),
    /// Save the open Tags dialog.
    SaveTags,
    /// Ask before deleting (D110).
    OpenDelete(ThreadKey),
    /// Delete; `true`: the harness's session too.
    Delete(ThreadKey, bool),
    /// The Needs-you button or Ctrl+J (D117): open the next thread that needs the user.
    NeedsNext,
    Dismiss(ThreadKey, bool),
    /// A project header's thread discovery off (false) or on again (true), P428: project id.
    ProjectDiscovery(String, bool),
    SetPinned(ThreadKey, bool),
    SetSettled(ThreadKey, bool),
    CreateProject(CreateProject),
    /// Clone the repository of the open Create project dialog (it stays open while it runs).
    CloneProject,
    DraftProject(u64, String),
    /// Move a draft to its project's registration on that machine.
    DraftMachine(u64, hird_protocol::TargetId),
    DraftWorktree(u64, String),
    /// Open the New worktree dialog for a draft's project (P609).
    NewWorktree(u64),
    /// Create the New worktree dialog's worktree (`worktree/create`).
    CreateWorktree,
    Archive(ThreadKey),
    /// Ask once before archiving several threads (D138); they are in display order.
    OpenBulkArchive(Vec<ThreadKey>),
    OpenBulkDelete(Vec<ThreadKey>),
    KeepOrphans(Vec<ThreadKey>, bool),
    ForgetThread(ThreadKey),
    /// Archive these (the confirmation's eligible threads).
    BulkArchive(Vec<ThreadKey>),
    /// Open the Mute dialog once for several threads (D138).
    OpenBulkMute(Vec<ThreadKey>),
    /// A new thread to orchestrate these (docs/10-agent-mesh.md#orchestrating-existing-threads).
    Orchestrate(Vec<ThreadKey>),
    /// Mute several threads until a moment (`None`: no end), in one `hub/view/setMany`.
    MuteMany(Vec<ThreadKey>, Option<i64>),
    /// Unmute several threads, in one `hub/view/setMany`.
    UnmuteMany(Vec<ThreadKey>),
    /// Clear the related agents' unseen marks in one hub update.
    MarkRead(Vec<ThreadKey>),
    /// Unselect every sidebar row.
    ClearSelection,
    /// Open the Move dialog for these threads (D144), with a destination already chosen (a
    /// Commander choice, or a drop that changes a working directory).
    OpenMove(Vec<ThreadKey>, Option<hird_core::moving::Destination>),
    /// Move these threads; with a notice, the bar shows it with Undo.
    Move(Vec<(ThreadKey, hird_core::moving::Destination)>, Option<hird_core::moving::MoveNotice>),
    /// The bar's Undo after a move.
    UndoMove,
    /// Close the bar's move notice.
    DismissMoveNotice,
    Rename(ThreadKey, String),
    SetModel(ThreadKey, hird_protocol::ModelId),
    SetEffort(ThreadKey, hird_protocol::EffortId),
    /// Fast mode on or off for a thread's next turns (D125).
    SetFast(ThreadKey, bool),
    ChooseSpeed(DraftRef, Speed),
    ConfirmUltrafast,
    ChooseMode(ModeTarget, ModeId),
    ConfirmMode,
    ConfirmModeTree,
    CancelMode,
    SetAgents(ThreadKey, AgentsPolicy),
    /// Browse… for the projects folder a permission prompt asks for (cross-machine-projects):
    /// the prompt's thread and request, the machine, and the folder typed so far.
    PickCloneFolder(ThreadKey, RequestId, TargetId, String),
    /// **Cancel** on a `meshClone` item: its thread and clone id.
    CancelClone(ThreadKey, String),
    DraftModel(u64, InstanceId, hird_protocol::ModelId),
    DraftEffort(u64, hird_protocol::EffortId),
    /// Fast mode on or off for a new-thread draft (D125).
    DraftFast(u64, bool),
    Retry(TargetId),
    /// **Start it** on a stopped WSL distro (`hub/targets/start`).
    StartTarget(TargetId),
    RefreshComponents,
    /// **Update now** on a target's older `hirdd`: asks first when turns would be interrupted.
    UpdateDaemon(TargetId),
    /// The confirmation's Update now.
    ConfirmUpdateDaemon(TargetId),
    Panel(PanelInput),
    Settings(bool),
    SettingsPage(Page),
    /// Back (negative) or forward through the history, that many places.
    Nav(isize),
    Theme(ThemeChoice),
    TargetEnabled(TargetId, bool),
    RemoveTarget(TargetId),
    /// The confirmed **Use Tailscale** on a connected SSH target (`hub/tailnet/switch`).
    TailnetSwitch(TargetId),
    /// The confirmed **Remove** of a tailnet target (`hub/tailnet/remove`).
    TailnetRemove(TargetId),
    /// **Back to SSH** of a moved target, confirmed (`hub/tailnet/revert`).
    TailnetRevert(TargetId),
    /// **Forget SSH route**, confirmed (`hub/tailnet/forgetSsh`).
    TailnetForgetSsh(TargetId),
    AddTarget(String, TargetTransport),
    SetRecord(TargetId, SetupRecord),
    WslOn(bool),
    /// Ask the hub for the installed WSL distros again (`hub/wsl/distros`).
    LoadDistros,
    RefreshProviders(TargetId, Option<InstanceId>),
    /// Target, kind, name, socket, harness home (P300; empty: the default).
    AddInstance(TargetId, ProviderKind, String, String, String),
    /// Set an instance's harness home (P300); empty: back to the default.
    InstanceHome(TargetId, InstanceId, String),
    /// Confirm the waiting harness-home change to another store (P300).
    ConfirmInstanceHome,
    /// Keep the current harness home.
    CancelInstanceHome,
    /// Sign in, update or restart a harness's daemon (P633), on the user's click; an update
    /// or a restart asks for a confirmation first.
    Maintain(TargetId, InstanceId, hird_protocol::MaintenanceAction),
    /// Run the waiting update or restart (P633).
    ConfirmMaintenance,
    /// Do not run it.
    CancelMaintenance,
    /// Clear the maintenance line under an instance.
    DismissMaintenance(TargetId, InstanceId),
    /// The code a sign-in page showed (P633).
    SignInCode(TargetId, InstanceId, SecretCode),
    UpdateInstance(TargetId, InstanceId, String, String),
    SessionDiscovery(TargetId, bool),
    InstanceEnabled(TargetId, InstanceId, bool),
    RemoveInstance(TargetId, InstanceId),
    OutsideTools(TargetId, InstanceId, bool),
    TrustFolders(TargetId, InstanceId, bool),
    ResumeAtLimit(TargetId, InstanceId, bool),
    ModelBestUse(TargetId, InstanceId, hird_protocol::ModelId, hird_protocol::ModelId, Option<String>),
    ModelEnabled(TargetId, InstanceId, hird_protocol::ModelId, bool),
    ApprovalExplanationModel(TargetId, InstanceId, Option<hird_protocol::ModelId>),
    SetAlways(bool),
    ClearCache,
    /// Saved hubs on the desktop (P412): attach to this one instead (detaching the current).
    SelectHub(usize),
    /// Settings → Hubs… → Add: the address and an optional label.
    AddHub(String, String),
    /// Settings → Hubs… → Rename…: the hub's key and its new label ("" uses the hub's own name).
    RenameHub(String, String),
    RemoveHub(usize),
    /// P435: the first-run page's **On this computer**, and Settings → Hubs → **Run a hub on
    /// this computer**: start the hub here and add This PC.
    UseThisComputer,
    /// The first-run page's **Connect**: try the hub at this address (and label); it is saved
    /// once it answers.
    TryHub(String, String),
    /// Settings → Hubs → Remove on This PC: the confirmation opens.
    RemoveLocalOpen,
    /// The hub to switch to before This PC is removed (it is the attached hub).
    RemoveLocalSwitch(usize),
    RemoveLocalCancel,
    /// Confirmed: switch away, retire the hub here, forget This PC (its data stays).
    RemoveLocalConfirm,
    /// Attach to the selected hub again now.
    RetryHub,
    /// The hub moved away and does not answer: start it here again (docs/15-hub-transfer.md).
    ReclaimHub,
    /// Confirmed: bring the hub on another computer to this window's build
    /// (`hub/update/request`, P453). Once per click, never sent again by itself.
    UpdatePc,
    /// Settings → Advanced → Hub → Transfer hub to…: ask for the candidates again.
    TransferCandidates,
    /// The destination picked in the drop-down.
    TransferTarget(TargetId),
    /// Confirmed: move the hub to the picked target.
    TransferStart,
    TransferConfirmRoutes(bool),
    /// `skills/list` for a composer's picker; `true`: ask again (Retry).
    Skills(hird_core::skills::SkillScopeKey, bool),
    Scene(Scene),
    DemoReset,
    StreamReply,
    /// The attachment button: open the file picker for this composer.
    AttachPick(DraftRef),
    /// Files to attach (dropped, picked, or pasted as a file list).
    AttachPaths(DraftRef, Vec<String>),
    /// The × on a chip.
    RemoveAttachment(DraftRef, u64),
    /// "Send as image" / "as file" on a chip whose model's image support is unknown.
    SendAs(DraftRef, u64, SendAs),
    /// "Retry" on a failed chip.
    RetryAttachment(DraftRef, u64),
    /// A long pasted text: attach it as a file (`true`) or paste it as text.
    LargePaste(bool),
    /// The long-paste prompt's Cancel (or Esc): the paste is dropped, the draft left alone.
    LargePasteCancel,
    /// The composer's text changed: store the draft soon.
    DraftEdited(DraftRef),
    /// Open a URL in the host's default browser (a pull request, D119).
    OpenUrl(String),
    OpenWorktreeLink(ThreadKey, String),
    /// "Open in …" on a transcript link (P747).
    OpenLinkIn(ThreadKey, String, hird_core::link_open::LinkOpenChoice),
    /// Open the Create PR modal for a thread (D120).
    OpenCreatePr(ThreadKey),
    /// The modal's Create.
    CreatePr,
    /// The modal's "Ask the agent to write it".
    AskAgentPr,
    /// The modal's target branch.
    PrBase(String),
    /// A PR badge's menu was opened: ask the target again.
    PrRefresh(ThreadKey),
}

/// The time the view models are computed at.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Clock {
    /// A fixed story time (demo, screenshots): the story's "now" plus seconds since start.
    Story { base: i64, frozen: bool },
    /// Real time.
    System,
}

#[cfg(feature = "hub")]
pub(crate) mod hubs;
#[cfg(feature = "hub")]
pub(crate) mod hub_views;
#[cfg(feature = "hub")]
mod wsl_hub;
#[cfg(feature = "hub")]
pub(crate) mod local_choice;
mod startup;

/// The attachment to a real hub.
#[cfg(feature = "hub")]
pub(crate) struct HubConn {
    pub attach: Arc<Mutex<HubAttach>>,
    pub config: AttachConfig,
    shutdown_sent: bool,
    restarted: bool,
    prefs_loaded: bool,
    startup: startup::Startup,
    /// A remote hub's stored choices were asked for (`hub/uiState/get`).
    prefs_asked: bool,
    /// A remote hub's connection was lost: when to attach again, and the wait after that one.
    next_reattach: Option<std::time::Instant>,
    reattach_delay: std::time::Duration,
    /// When the device last said its network changed: for a while after, failed attempts
    /// do not stretch the wait (the VPN is still moving its tunnel to the new network).
    network_changed_at: Option<std::time::Instant>,
    wake_candidate: Option<HubAttach>,
    pub mobile_vpn: bool,
    /// Android reported no default network (`onLost`): pause background reattach timers until connectivity returns.
    pub network_offline: bool,
    /// Background reattach is paused while offline; cleared on foreground, wake, or network return.
    offline_paused: bool,
    /// Remains set while reattaching, until a fresh hello confirms the hub setting.
    telemetry: bool,
    pub events: Vec<hird_protocol::attach::DiagnosticEvent>,
    established: bool,
    /// The SSH setup backend's requests and answers (`hub/ssh/*`).
    ssh: std::rc::Rc<std::cell::RefCell<crate::ssh_hub::SshBridge>>,
    /// A hub on another machine: this device keeps its own drafts (P393).
    device_drafts: Option<crate::device_drafts::DeviceDrafts>,
    /// `hub/moved` from this hub was followed.
    moved_followed: bool,
    /// Since when this hub has not answered (for **Start the hub here again**).
    lost_since: Option<std::time::Instant>,
    follow_probe: Option<std::sync::mpsc::Receiver<(String, hird_protocol::attach::HelloResult)>>,
    /// Allow escape from cold startup even if the transport has not timed out yet.
    recovery_after: std::time::Instant,
}

#[cfg(feature = "hub")]
impl HubConn {
    fn record(&mut self, kind: hird_protocol::attach::DiagnosticKind, elapsed: std::time::Duration) {
        if self.telemetry {
            self.events.push(hird_protocol::attach::DiagnosticEvent {
                at_ms: chrono::Utc::now().timestamp_millis(), kind, value: elapsed.as_millis() as i64, detail: 0,
            });
        }
    }
}

#[cfg(feature = "hub")]
const QUIET_RECONNECT: std::time::Duration = std::time::Duration::from_secs(30);

/// How long a hub that moved away from this PC may not answer before the window offers to
/// start it here again: the new hub needs a moment to start after the hand-over.
#[cfg(feature = "hub")]
pub(crate) const RECLAIM_AFTER: std::time::Duration = std::time::Duration::from_secs(20);

#[cfg(feature = "hub")]
const HUB_RECOVERY_GRACE: std::time::Duration = std::time::Duration::from_secs(4);

/// The desktop's saved hubs (P412) and what it needs to attach to each.
#[cfg(feature = "hub")]
pub(crate) struct DeskHubs {
    pub saved: hubs::SavedHubs,
    pub(crate) yaac_restore: Option<crate::yaac_restore::Offer>,
    build_probes: Option<std::sync::mpsc::Receiver<(String, String)>>,
    next_build_probe: Option<std::time::Instant>,
    /// This PC's hub: its files, the binary, the login entry.
    pub(crate) local: AttachConfig,
    /// This PC's hub moved away (its tombstone, or a `hub/moved` the window followed).
    pub moved_here: Option<hird_hub::paths::MovedTombstone>,
    startup_move: Option<String>,
    /// Why the last Add was refused.
    pub add_error: Option<String>,
    /// **Start the hub here again** for a hub in this PC's WSL: its system service is being
    /// removed there (off the UI thread); the reclaim carries on when this answers.
    pub reclaiming: Option<std::sync::mpsc::Receiver<Result<(), String>>>,
    /// The hub in this PC's WSL is being brought to this window's build, or that failed (P423).
    pub(crate) wsl_update: Option<crate::wsl_update::Progress>,
    /// What runs `wsl.exe` and downloads the hub for that; `None`: the system's (tests inject).
    pub(crate) wsl_ops: Option<Arc<dyn crate::wsl_update::WslOps>>,
    /// This window's build, as the hub in WSL is compared with it.
    pub(crate) wsl_build: &'static str,
    /// A stop for an update was looked for at this window's start.
    wsl_checked: bool,
    /// The hub in WSL was brought to this build once by itself; again only on **Retry**.
    wsl_tried: bool,
    /// Why the hub in WSL is not brought to this build (a development build).
    wsl_note: Option<String>,
    /// What starts and retires the hub on this computer; `None`: the system's (tests inject).
    pub(crate) local_ops: Option<Arc<dyn local_choice::LocalHubOps>>,
    /// The hub on this computer is being started or retired (P435).
    pub(crate) local_job: Option<local_choice::LocalJob>,
    /// Why the last start or removal of the hub on this computer failed.
    pub(crate) local_error: Option<String>,
    /// Who uses the hub on this computer, for Remove This PC's confirmation.
    pub(crate) usage: Option<Result<crate::local_hub::LocalHubUsage, String>>,
    pub(crate) usage_rx: Option<std::sync::mpsc::Receiver<Result<crate::local_hub::LocalHubUsage, String>>>,
    /// Linux: "Restart to update" asked the hub on this computer to update to this build first
    /// (`hub/update/request`, P455); the window restarts once that hub runs it.
    #[cfg_attr(not(all(target_os = "linux", feature = "desktop")), allow(dead_code))]
    pub(crate) local_update: Option<String>,
}

#[cfg(feature = "hub")]
impl DeskHubs {
    /// The saved hubs in the local hub's config dir. A tombstone left by this PC's hub after a
    /// transfer (`moved.json`) moves This PC's entry to the new address, so the window never
    /// starts a hub that has moved. A fresh install (no `hubs.json`, no tombstone, no hub
    /// wanted here) has no hub: the first-run page asks (P435).
    pub(crate) fn new(local: AttachConfig) -> Self {
        let mut saved = hubs::SavedHubs::load(&local.paths.config_dir);
        let mut moved_here = hird_hub::paths::moved_tombstone(&local.paths).ok().flatten();
        // A choice that cannot be read is taken as wanted: today's behaviour.
        if !saved.existed() && moved_here.is_none() && !crate::local_hub::wanted(&local).unwrap_or(true) {
            saved.start_empty();
        }
        let mut startup_move = None;
        if let Some(t) = &mut moved_here {
            // A tombstone from before `via` (build 1059): a hub in WSL is still reached there.
            if t.via.is_none() {
                t.via = crate::wsl_service::via_from_old_tombstone(&local.paths);
            }
            let old = saved.current().name();
            if saved.moved(&t.hub_id, &t.address, &t.host_name, t.via.as_ref()) {
                let destination = saved.current().own_name();
                startup_move = Some(format!("Switched to {destination} after {old} moved."));
            }
        }
        let yaac_restore = crate::yaac_restore::Offer::detect(&local.paths);
        if yaac_restore.is_some() {
            saved.start_empty();
        }
        Self { saved, yaac_restore, build_probes: None, next_build_probe: None, local, moved_here, startup_move, add_error: None, reclaiming: None, wsl_update: None, wsl_ops: None, wsl_build: crate::BUILD, wsl_checked: false, wsl_tried: false, wsl_note: None,
            local_ops: None, local_job: None, local_error: None, usage: None, usage_rx: None, local_update: None }
    }

    /// Saved hubs on a local hub that is never attached (renderer tests).
    pub(crate) fn for_test(saved: hubs::SavedHubs) -> Self {
        let paths = hird_hub::HubPaths { config_dir: "c".into(), data_dir: "d".into(), runtime_dir: "r".into() };
        let local = AttachConfig { paths, exe: std::path::PathBuf::new(), autostart: None, start_timeout: std::time::Duration::from_secs(1), remote: None, bridge: None, expected_hub_id: None, client_hostname: None, startup_dir: None };
        Self { saved, yaac_restore: None, build_probes: None, next_build_probe: None, local, moved_here: None, startup_move: None, add_error: None, reclaiming: None, wsl_update: None, wsl_ops: None, wsl_build: crate::BUILD, wsl_checked: false, wsl_tried: false, wsl_note: None,
            local_ops: None, local_job: None, local_error: None, usage: None, usage_rx: None, local_update: None }
    }

    /// The attach configuration of the selected hub.
    pub(crate) fn config(&self) -> AttachConfig {
        let hub = self.saved.current();
        let mut config = self.config_for(hub);
        config.expected_hub_id.clone_from(&hub.hub_id);
        config
    }

    fn config_for(&self, hub: &hubs::SavedHub) -> AttachConfig {
        // A hub that moved to one of this PC's targets: the way this PC reaches that target.
        if let Some(bridge) = hub.bridge().and_then(|via| crate::attach::Bridge::to(via, &self.local.paths)) {
            let dir: String = hub.key().chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '_' }).collect();
            let under = |p: &std::path::Path| p.join("remote-hubs").join(&dir);
            let paths = hird_hub::HubPaths {
                config_dir: under(&self.local.paths.config_dir),
                data_dir: under(&self.local.paths.data_dir),
                runtime_dir: under(&self.local.paths.runtime_dir),
            };
            return AttachConfig::bridged(bridge, paths);
        }
        match &hub.address {
            None => self.local.clone(),
            Some(address) => {
                // This client's own files for that hub (its device drafts, P393).
                let dir: String = address.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '_' }).collect();
                let under = |p: &std::path::Path| p.join("remote-hubs").join(&dir);
                let paths = hird_hub::HubPaths {
                    config_dir: under(&self.local.paths.config_dir),
                    data_dir: under(&self.local.paths.data_dir),
                    runtime_dir: under(&self.local.paths.runtime_dir),
                };
                AttachConfig::remote(address.clone(), paths)
            }
        }
    }

    fn probe_other_hubs(&self, ctx: &egui::Context) -> Option<std::sync::mpsc::Receiver<(String, hird_protocol::attach::HelloResult)>> {
        let old = self.saved.current().clone();
        let mut candidates: Vec<_> = self.saved.hubs.iter().enumerate()
            .filter(|(index, hub)| *index != self.saved.selected && hub.bridge().is_none())
            // A recorded match is the first route to check, but still has to answer.
            .map(|(_, hub)| (old.hub_id.is_none() || old.hub_id != hub.hub_id, hub.clone(), self.config_for(hub)))
            .collect();
        if candidates.is_empty() {
            return None;
        }
        candidates.sort_by_key(|(later, _, _)| *later);
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx = ctx.clone();
        std::thread::Builder::new().name("hird-hub-follow".into()).spawn(move || {
            for (_, hub, config) in candidates {
                if let Some(hello) = crate::attach::probe_hub(&config)
                    && old.matches_hello(&hello)
                    && hub.hub_id.as_ref().is_none_or(|id| hello.hub_id.as_ref() == Some(id))
                {
                    let _ = tx.send((hub.key(), hello));
                    break;
                }
            }
            drop(tx);
            ctx.request_repaint();
        }).ok()?;
        Some(rx)
    }

    /// Refresh the last observed builds of inactive direct routes on a worker. A bridge is
    /// observed when selected, using that hub's normal attachment.
    fn poll_saved_builds(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.build_probes {
            loop {
                match rx.try_recv() {
                    Ok((key, build)) if key != self.saved.current().key() => self.saved.record_build(&key, &build),
                    Ok(_) => {}
                    Err(std::sync::mpsc::TryRecvError::Empty) => return,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => break,
                }
            }
            self.build_probes = None;
        }
        if !self.saved.several() || hird_core::update::build_number(crate::BUILD).is_none() {
            return;
        }
        let now = std::time::Instant::now();
        if let Some(at) = self.next_build_probe.filter(|at| *at > now) {
            ctx.request_repaint_after(at - now);
            return;
        }
        self.next_build_probe = Some(now + hird_core::update::CHECK_INTERVAL);
        let routes: Vec<_> = self.saved.hubs.iter().enumerate()
            .filter(|(i, hub)| *i != self.saved.selected && hub.bridge().is_none())
            .map(|(_, hub)| {
                let mut config = self.config_for(hub);
                config.expected_hub_id.clone_from(&hub.hub_id);
                (hub.key(), config)
            }).collect();
        if !routes.is_empty() {
            let (send, receive) = std::sync::mpsc::channel();
            let repaint = ctx.clone();
            if std::thread::Builder::new().name("hird-hub-builds".into()).spawn(move || {
                for (key, config) in routes {
                    if let Some(build) = crate::attach::probe_build(&config) {
                        if send.send((key, build)).is_err() { break; }
                        repaint.request_repaint();
                    }
                }
                drop(send);
                repaint.request_repaint();
            }).is_ok() {
                self.build_probes = Some(receive);
            }
        }
        ctx.request_repaint_after(hird_core::update::CHECK_INTERVAL);
    }

    #[cfg(all(target_os = "linux", feature = "desktop"))]
    pub(crate) fn local_hub_selected(&self) -> bool {
        !self.saved.needs_choice() && self.saved.current().is_local()
    }

    /// The selected hub is the one that moved away from this PC.
    pub(crate) fn on_moved_hub(&self) -> bool {
        let hub = self.saved.current();
        self.moved_here.as_ref().is_some_and(|t| !hub.is_local() && hub.hub_id.as_deref() == Some(t.hub_id.as_str()))
    }
}

/// Start the shared attach link and its SSH setup backend.
#[cfg(feature = "hub")]
fn hub_connection(config: AttachConfig, ctx: &egui::Context) -> (HubConn, crate::ssh_hub::HubSsh) {
    let link = if config.is_remote() {
        HubAttach::start_with_drafts(config.clone(), waker(ctx))
    } else {
        HubAttach::start(config.clone(), waker(ctx))
    };
    let attach = Arc::new(Mutex::new(link));
    let ssh = std::rc::Rc::new(std::cell::RefCell::new(crate::ssh_hub::SshBridge::new(ctx.clone())));
    let backend = crate::ssh_hub::HubSsh(ssh.clone());
    let startup = startup::Startup::new(&config, ctx);
    let recovery_after = std::time::Instant::now() + HUB_RECOVERY_GRACE;
    ctx.request_repaint_after(HUB_RECOVERY_GRACE);
    let conn = HubConn {
        startup, attach, config, shutdown_sent: false, restarted: false, prefs_loaded: false, prefs_asked: false,
        wake_candidate: None, mobile_vpn: false, network_offline: false, offline_paused: false, telemetry: false, events: Vec::new(), established: false,
        next_reattach: None, reattach_delay: REATTACH_FIRST, network_changed_at: None, ssh, device_drafts: None, moved_followed: false, lost_since: None, follow_probe: None, recovery_after,
    };
    (conn, backend)
}

/// A new client on the hub `config` names.
#[cfg(feature = "hub")]
fn connect_hub(config: AttachConfig, ctx: &egui::Context) -> (HubConn, Client, crate::ssh_hub::HubSsh) {
    let (conn, backend) = hub_connection(config, ctx);
    let mut client = hub_client(&conn.attach, &conn.config, ctx);
    client.expect_hub(conn.config.expected_hub_id.clone());
    client.set_compact_audio(conn.config.is_remote());
    // Remote drafts stay on this device, even while the store is being read (P393).
    if conn.config.is_remote() {
        client.keep_drafts_on_device(Vec::new());
    }
    (conn, client, backend)
}

/// The SSH setup backend of a window attached to no hub (or built without one): SSH setup is
/// the hub's (it owns every connection to a target), so every step fails with this message
/// rather than opening an SSH session from the window.
#[derive(Debug, Default)]
pub(crate) struct HubSshPending {
    queue: std::collections::VecDeque<hird_core::ssh_setup::StepReport>,
}

impl SshSetupBackend for HubSshPending {
    fn reach(&mut self, _c: &hird_core::ssh_setup::SshConn) {
        self.queue.push_back(hird_core::ssh_setup::StepReport::Reached(Err(Self::err())));
    }
    fn probe(&mut self, _c: &hird_core::ssh_setup::SshConn, _k: &hird_core::ssh_setup::HostKey) {
        self.queue.push_back(hird_core::ssh_setup::StepReport::Probed(Err(Self::err())));
    }
    fn sign_in(&mut self, _c: &hird_core::ssh_setup::SshConn, credential: hird_core::ssh_setup::Credential) {
        drop(credential);
        self.queue.push_back(hird_core::ssh_setup::StepReport::SignedIn(Err(Self::err())));
    }
    fn install_key(&mut self, _c: &hird_core::ssh_setup::SshConn) {
        self.queue.push_back(hird_core::ssh_setup::StepReport::KeyInstalled(Err(Self::err())));
    }
    fn verify(&mut self, _c: &hird_core::ssh_setup::SshConn, _k: &hird_core::ssh_setup::InstalledKey) {
        self.queue.push_back(hird_core::ssh_setup::StepReport::Verified(Err(Self::err())));
    }
    fn remove_key(&mut self, _c: &hird_core::ssh_setup::SshConn, _k: &hird_core::ssh_setup::InstalledKey) {
        self.queue.push_back(hird_core::ssh_setup::StepReport::KeyRemoved(Err(Self::err())));
    }
    fn revoke(&mut self, _c: &hird_core::ssh_setup::SshConn, _k: &hird_core::ssh_setup::InstalledKey) {
        self.queue.push_back(hird_core::ssh_setup::StepReport::Revoked(Err(Self::err())));
    }
    fn poll(&mut self) -> Option<hird_core::ssh_setup::StepReport> {
        self.queue.pop_front()
    }
}

impl HubSshPending {
    fn err() -> hird_core::ssh_setup::StepError {
        hird_core::ssh_setup::StepError::new("SSH setup needs the hub, and this window is not attached to one.")
    }
}

/// What construction needs from eframe's creation context.
struct Cc {
    egui_ctx: egui::Context,
}

/// The window.
pub(crate) struct HirdApp {
    painting_startup: bool,
    painting_hub_recovery: Option<String>,
    deferred_hub_recovery: Vec<Action>,
    startup_handoff: Option<u64>,
    startup_revision: u64,
    pub client: Client,
    pub browsers: crate::preview_controller::Browsers,
    /// Dashboard threads (docs/19): view choice, models, the renderer page.
    pub(crate) dashboards: crate::dashboard::Dashboards,
    pub preview_ui: crate::preview_ui::Renderer,
    /// Agent browser calls being carried out on this window's tabs.
    pub browser_agent: crate::preview_agent::Agent,
    pub demo: Option<DemoHub>,
    pub scenario: Scenario,
    pub ui: UiState,
    pub p: Palette,
    pub md: markdown::Cache,
    pub clock: Clock,
    pub started: std::time::Instant,
    pub shots: Option<Shots>,
    #[cfg(feature = "hub")]
    pub hub: Option<HubConn>,
    /// The saved hubs of a desktop window (P412); `None` on the phone and in the demo.
    #[cfg(feature = "hub")]
    pub(crate) desk_hubs: Option<DeskHubs>,
    /// The host is Windows (or pretends to be, `--host windows`): WSL settings are shown.
    pub host_windows: bool,
    pub ssh: Box<dyn SshSetupBackend>,
    /// The file picker, the clipboard, and thumbnails, on worker threads.
    pub files: crate::files::Files,
    dialog_picker: Option<(hird_core::dialogs::FileKey, std::sync::mpsc::Receiver<Result<Option<(String, Option<String>, Option<(u64, Vec<String>)>)>, String>>)>,
    pub artifacts: crate::artifacts::Artifacts,
    pub fonts: crate::fonts::Fonts,
    pub images: crate::images::Images,
    /// When drafts were last stored in the hub (seconds of egui time).
    drafts_flushed: f64,
    /// The host's time zone (D91): every time shown or asked for is local to this computer.
    pub zone: hird_core::time::Zone,
    /// The sidebar's projection and the attention map, kept between frames.
    pub(crate) sidebar_cache: crate::sidebar_cache::Cache,
    zone_checked: f64,
    saved_prefs: UiPrefs,
    last_tick: f64,
    pub applied: Option<Palette>,
    pub theme_import: crate::custom_themes::Import,
    /// Diagnostics: `HIRD_DEBUG_COPY=<text>` copies the text on the first frame through the
    /// same path as Copy (egui's copy command, handed to the system clipboard by egui-winit),
    /// so the clipboard can be checked from outside the window.
    debug_copy: Option<String>,
    /// The tray and what closing does (D127).
    pub shell: crate::tray::Shell,
    /// The renderer in use and the stored choice (D128).
    pub display: crate::display::DisplayState,
    /// The in-app updater (D136): the title row's update item and Components' release row.
    pub updater: crate::updater::Updater,
    pub troubleshoot: crate::troubleshoot::Troubleshoot,
    pub project_icons: crate::project_icons::ProjectIcons,
    pub catalog_settings: crate::catalog_settings::Settings,
    #[cfg(feature = "desktop")]
    pub(crate) desktop_call: crate::desktop_call::DesktopCall,
    /// Voice input: the microphone and the words waiting for a composer.
    pub(crate) voice: crate::voice::Voice,
    pub(crate) voice_call: crate::voice_call::VoiceCallUi,

    #[cfg_attr(not(feature = "hub"), allow(dead_code))]
    pub(crate) ctx: egui::Context,
}

impl std::fmt::Debug for HirdApp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("HirdApp")
    }
}

/// The host's UTC offset now. Read in the window, never in core (D91).
/// The user's systemd manager runs (its private socket exists): the hub here can run as its
/// `systemd --user` unit (P455). A file check, so the UI thread never waits on `systemctl`.
#[cfg(all(target_os = "linux", feature = "desktop", feature = "hub"))]
fn user_manager_running() -> bool {
    std::env::var_os("XDG_RUNTIME_DIR").filter(|d| !d.is_empty())
        .is_some_and(|d| std::path::Path::new(&d).join("systemd").join("private").exists())
}

pub(crate) fn host_zone() -> hird_core::time::Zone {
    hird_core::time::Zone::new(chrono::Local::now().offset().local_minus_utc())
}

/// The story's present for the demo: 2026-11-20 14:00 UTC.
pub(crate) const STORY_NOW: i64 = 1_795_197_600;

/// Points one mouse-wheel line scrolls (egui's default is 40): about five lines of transcript
/// text per notch (D139).
pub(crate) const LINE_SCROLL_SPEED: f32 = 100.0;

pub(crate) fn demo_client(scenario: Scenario) -> (Client, DemoHub) {
    let hub = DemoHub::new(scenario, STORY_NOW);
    let mut client = Client::new(Box::new(hub.clone()), crate::BUILD, ClientId::new(DEMO_CLIENT));
    client.set_warm(hub.all_threads());
    if scenario == Scenario::Fleet {
        DemoHub::apply_seams(&mut client.state);
    }
    for _ in 0..1000 {
        if !client.pump() {
            break;
        }
    }
    (client, hub)
}

#[cfg(feature = "hub")]
fn waker(ctx: &egui::Context) -> crate::attach::Waker {
    let ctx = ctx.clone();
    Arc::new(move || ctx.request_repaint())
}

/// The first wait before a lost remote hub is attached again, and the longest. The first try
/// is quick (a phone that changed network is usually reachable again at once, P618); each
/// failed try doubles the wait.
#[cfg(feature = "hub")]
const REATTACH_FIRST: std::time::Duration = std::time::Duration::from_millis(250);
#[cfg(feature = "hub")]
const REATTACH_MAX: std::time::Duration = std::time::Duration::from_secs(30);
/// Longest wait between reattach attempts while Android is hidden in the background: avoids
/// waking the mobile radio and DNS every 30 s all night when a hub is offline, while
/// foregrounding, screen-on or a network change still retries immediately.
#[cfg(feature = "hub")]
const REATTACH_MAX_BACKGROUND: std::time::Duration = std::time::Duration::from_secs(300);
/// Safety fallback retry interval while hidden and Android reports no default network (`onLost`),
/// in case Android fails to deliver a subsequent `onAvailable` callback.
#[cfg(feature = "hub")]
const OFFLINE_SAFETY_REATTACH: std::time::Duration = std::time::Duration::from_secs(1800);
/// For this long after a network change, a failed attempt is followed by another within
/// [`REATTACH_SETTLING_MAX`]: the first attempts on a new network often fail while the VPN
/// moves its tunnel, and must not push the next one out to [`REATTACH_MAX`].
#[cfg(feature = "hub")]
const NETWORK_SETTLE: std::time::Duration = std::time::Duration::from_secs(30);
#[cfg(feature = "hub")]
const REATTACH_SETTLING_MAX: std::time::Duration = std::time::Duration::from_secs(1);
/// A probe unanswered this long is said ("Checking the connection to the hub…"); most are
/// answered well before, and a shorter wait would flash it at every check.
#[cfg(feature = "hub")]
const CHECKING_AFTER: std::time::Duration = std::time::Duration::from_secs(1);

#[cfg(feature = "hub")]
fn hub_client(attach: &Arc<Mutex<HubAttach>>, config: &AttachConfig, ctx: &egui::Context) -> Client {
    use hird_protocol::{MessageClientKind, MessageDevice};
    let kind = ctx.data(|d| d.get_temp(egui::Id::unique("message-client-kind"))).unwrap_or(MessageClientKind::Egui);
    let hostname = config.client_hostname.clone().or_else(|| {
        (kind != MessageClientKind::Android).then(hird_hub::config::machine_hostname).flatten()
    });
    let device = hostname.map(|hostname| MessageDevice { hostname, kind });
    // The client id is a placeholder until `hub/hello` returns this host's own.
    // A remote link is often mobile data: streamed text in 100 ms steps (P617).
    let coalesce = config.is_remote().then_some(100);
    let mut c = Client::new_for_link(Box::new(SharedAttach(attach.clone())), crate::BUILD, ClientId::new("window"), window_run(), device, coalesce);
    if config.is_remote() {
        c.state.transcript_capacity = 3;
    }
    c
}

/// A part of operation ids unique to this window run (D159): the start time in microseconds
/// and the process id, in base 36. `hirdd` remembers operation ids, so a window that restarted
/// its count at 1 had its new messages refused ("was used for thread/archive") or, worse,
/// answered with an earlier request's outcome.
pub(crate) fn window_run() -> String {
    let micros = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_micros());
    let mut n = micros ^ (u128::from(std::process::id()) << 64);
    let mut s = Vec::new();
    while n > 0 {
        let d = u8::try_from(n % 36).unwrap_or(0);
        s.push(if d < 10 { b'0' + d } else { b'a' + d - 10 });
        n /= 36;
    }
    s.reverse();
    String::from_utf8(s).unwrap_or_default()
}

/// Every dialog the window paints on the dialog host, named by the state that opens it. The
/// keyboard gate asks [`HirdApp::dialog_requested`] — over all of them — so a dialog owns the
/// input from the pass its opening takes effect, before it is first painted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Modal {
    UltrafastConsent,
    ModeConfirm,
    Fork,
    Delete,
    Archive,
    Tags,
    BulkArchive,
    FamilyArchive,
    Move,
    Mute,
    Rename,
    CreateProject,
    FolderPicker,
    NewWorktree,
    CreatePr,
    UpdateNow,
    UpdateNotice,
    Quit,
    OpenAddress,
    ExternalLink,
    Inbox,
    Updates,
    TargetConfirmation,
    TerminalPaste,
    PageDialog,
    Scene,
}

impl HirdApp {
    /// The window's shortcuts (the Commander's dispatcher, the tab switcher, the paste chord)
    /// act on what they took this pass, each resolving its target as it is now (the input
    /// queue gives a pass at most one ownership change, so a click has already taken effect).
    pub(crate) fn run_shortcuts(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        let owned = !self.requested_dialogs().is_empty() || crate::ux_dialog::shown_this_pass(ctx);
        // The recorder, off screen, takes nothing (capture ends).
        if !crate::keyboard::recorder_on_screen(self, ctx) {
            self.ui.set.keys.recording = None;
        }
        // A paste reads the clipboard for whatever takes it now — a dialog's field included.
        if std::mem::take(&mut self.ui.paste_pending) {
            self.paste(ctx);
        }
        crate::preview_ui::switch_apply(self, ctx, owned);
        crate::commander::run_pending(self, ctx, owned, actions);
    }
}

impl Modal {
    pub(crate) const ALL: [Self; 26] = [
        Self::UltrafastConsent,
        Self::ModeConfirm,
        Self::Fork,
        Self::Delete,
        Self::Archive,
        Self::Tags,
        Self::BulkArchive,
        Self::FamilyArchive,
        Self::Move,
        Self::Mute,
        Self::Rename,
        Self::CreateProject,
        Self::FolderPicker,
        Self::NewWorktree,
        Self::CreatePr,
        Self::UpdateNow,
        Self::UpdateNotice,
        Self::Quit,
        Self::OpenAddress,
        Self::ExternalLink,
        Self::Inbox,
        Self::Updates,
        Self::TargetConfirmation,
        Self::TerminalPaste,
        Self::PageDialog,
        Self::Scene,
    ];
}

/// What the window shows under its title strip this pass — the one rule `ui` draws by, asked
/// again by the keyboard gate ([`Modal`]): the shell's dialogs paint only with the shell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Surface {
    ChooseHub,
    HubRecovery,
    Outdated,
    Settings,
    Shell,
}

impl HirdApp {
    pub(crate) fn surface(&self) -> Surface {
        #[cfg(feature = "hub")]
        if self.choosing_hub() && !self.ui.settings {
            return Surface::ChooseHub;
        }
        if matches!(self.client.state.hub.outcome, HelloOutcome::WindowOutdated { .. } | HelloOutcome::HubOutdated { .. }) && !self.ui.settings {
            Surface::Outdated
        } else if self.ui.settings {
            Surface::Settings
        } else if self.hub_recovery().is_some() {
            Surface::HubRecovery
        } else {
            Surface::Shell
        }
    }

    /// Whether dialog `m` paints this pass: the state that opens it is set **and** the
    /// condition its painter draws by holds now (the same function the painter asks) — most
    /// dialogs paint wherever the window is; the shell's with the shell; a terminal's paste
    /// question and a page's own dialog only while their pane is on screen.
    pub(crate) fn modal_requested(&self, m: Modal) -> bool {
        let ui = &self.ui;
        let state = &self.client.state;
        let shell = self.surface() == Surface::Shell;
        match m {
            Modal::UltrafastConsent => ui.ultrafast_confirm.is_some(),
            Modal::ModeConfirm => state.mode_confirm.as_ref().is_some_and(|p| hird_core::mode_confirm::still_relevant(state, p)),
            Modal::Fork => shell && ui.fork.as_ref().is_some_and(|d| hird_core::fork::view(state, &d.key, &d.choice).is_some()),
            Modal::Delete => shell && ui.delete.is_some(),
            Modal::Archive => shell && ui.archive.is_some(),
            Modal::Tags => shell && ui.tags.is_some(),
            Modal::BulkArchive => shell && ui.bulk_archive.is_some(),
            Modal::FamilyArchive => self.client.family_archive_review.is_some() || self.client.family_archive_report.is_some(),
            Modal::Move => shell && ui.move_dialog.is_some(),
            Modal::Mute => ui.mute.is_some(),
            Modal::Rename => shell && ui.rename.is_some(),
            Modal::CreateProject => shell && ui.create_project.is_some(),
            Modal::FolderPicker => ui.folder_picker.as_ref().is_some_and(|d| match d.purpose {
                crate::folder_picker::PickerFor::CreateProject => shell && ui.create_project.is_some(),
                crate::folder_picker::PickerFor::SettingsEdit => self.surface() == Surface::Settings && ui.settings_page == Page::Projects
                    && crate::settings::projects::editing_folder(self),
                crate::folder_picker::PickerFor::SettingsFlow => false,
                crate::folder_picker::PickerFor::PermissionFolder => shell && ui.picker_for_prompt.is_some(),
                crate::folder_picker::PickerFor::ProjectsFolderSetting => self.surface() == Surface::Settings && ui.settings_page == Page::Targets
                    && ui.projects_folder_edit.is_some(),
            }),
            Modal::NewWorktree => shell && state.new_worktree.is_some(),
            Modal::CreatePr => state.create_pr.is_some(),
            Modal::UpdateNow => ui.update_now.is_some(),
            Modal::UpdateNotice => self.updater.notice.is_some(),
            Modal::Quit => ui.quit_confirm,
            Modal::OpenAddress => ui.open_address.is_some(),
            Modal::ExternalLink => self.external_link_confirmation().is_some(),
            Modal::Updates => shell && ui.updates.is_some(),
            Modal::Inbox => shell && ui.inbox_dialog.as_ref().is_some_and(|(t, r)| state.inbox.request(t, r).is_some()),
            Modal::TargetConfirmation => self.surface() == Surface::Settings && ui.settings_page == Page::Targets && ui.set.confirming(),
            Modal::TerminalPaste => {
                let on = crate::preview_ui::on_screen(self);
                on.panel.into_iter().chain(on.tab.and_then(|(_, t)| t)).any(|sid| self.browsers.terms.asks_paste(sid))
            }
            Modal::PageDialog => crate::preview_ui::on_screen(self).tab.is_some_and(|(id, terminal)| terminal.is_none() && self.preview_ui.page_dialog(id)),
            Modal::Scene => ui.scene_dialog.is_some(),
        }
    }

    /// The dialog host's id for `m` (its `DialogView::id`): what the gate's debug check matches
    /// a painted dialog against.
    pub(crate) fn modal_id(&self, m: Modal) -> String {
        match m {
            Modal::UltrafastConsent => "ultrafast",
            Modal::ModeConfirm => "mode",
            Modal::Fork => "fork",
            Modal::Delete => "delete",
            Modal::Archive => "archive",
            Modal::Tags => hird_core::tags::DIALOG_ID,
            Modal::BulkArchive => "bulk-archive",
            Modal::FamilyArchive => if self.client.family_archive_review.is_some() {
                hird_core::family_archive::REVIEW_DIALOG_ID
            } else {
                hird_core::family_archive::REPORT_DIALOG_ID
            },
            Modal::Move => "move",
            Modal::Mute => "mute",
            Modal::Rename => "rename",
            Modal::CreateProject => "create-project",
            Modal::FolderPicker => hird_core::folder_picker::DIALOG_ID,
            Modal::NewWorktree => "new-worktree",
            Modal::CreatePr => "create-pr",
            Modal::UpdateNow => "update-now",
            Modal::UpdateNotice => "update-notice",
            Modal::Quit => "quit",
            Modal::OpenAddress => "open-address",
            Modal::ExternalLink => "external-link",
            Modal::Inbox => "inbox",
            Modal::Updates => crate::updates_ui::DIALOG_ID,
            Modal::TargetConfirmation => "settingsTarget",
            Modal::TerminalPaste => "paste",
            Modal::PageDialog => "page",
            Modal::Scene => return self.ui.scene_dialog.as_ref().map(|v| v.id.clone()).unwrap_or_default(),
        }
        .to_owned()
    }

    pub(crate) fn external_link_confirmation(&self) -> Option<&crate::preview_controller::ExternalConfirmation> {
        let visible = (self.surface() == Surface::Shell && !self.shell.hidden)
            .then(|| self.client.state.selected_thread()).flatten();
        self.browsers.external_confirmation(visible)
    }

    /// The dialogs that paint this pass ([`Modal`]), by their host ids: the keyboard gate's
    /// question.
    pub(crate) fn requested_dialogs(&self) -> Vec<String> {
        Modal::ALL.iter().filter(|m| self.modal_requested(**m)).map(|m| self.modal_id(*m))
            .chain(crate::settings::requested_dialogs(self)).collect()
    }
}

impl HirdApp {
    /// The computer of a hub this client reaches over Tailscale (the phone's PC), for people.
    pub(crate) fn remote_pc(&self) -> Option<String> {
        #[cfg(feature = "hub")]
        {
            self.hub.as_ref().and_then(|h| h.config.remote.as_deref()).map(|a| crate::attach::machine_name(a).to_owned())
        }
        #[cfg(not(feature = "hub"))]
        None
    }

    #[cfg(feature = "desktop")]
    pub(crate) fn new(cc: &eframe::CreationContext<'_>, launch: crate::Launch) -> Self {
        #[cfg(feature = "wgpu")]
        if let Some(rs) = &cc.wgpu_render_state
            && std::env::var_os("HIRD_DESKTOP_MEDIA").is_some()
        {
            let mut app = Self::from_ctx(&cc.egui_ctx, launch);
            app.ui.desktop.video_gpu = Some(crate::desktop_ui::native_video::install(
                &cc.egui_ctx,
                &rs.device,
                &rs.queue,
                &rs.renderer,
            ));
            return app;
        }
        Self::from_ctx(&cc.egui_ctx, launch)
    }

    /// The window on an egui context (the real one, or a headless one in tests).
    pub(crate) fn from_ctx(egui_ctx: &egui::Context, launch: crate::Launch) -> Self {
        let cc = Cc { egui_ctx: egui_ctx.clone() };
        // The window's input queue and the plugin that delivers it (`input_queue`).
        crate::input_queue::on(egui_ctx);
        // The settle bound, before the first frame (egui reads it as a frame starts): a click's
        // pass, the keys after it, a new dialog's sizing and its opening focus.
        cc.egui_ctx.options_mut(|o| o.max_passes = std::num::NonZeroUsize::new(4).expect("four"));
        theme::install_fonts(&cc.egui_ctx);
        theme::apply(&cc.egui_ctx, &Palette::DARK);
        theme::apply(&cc.egui_ctx, &Palette::LIGHT);
        // One wheel notch moves 40 points by egui's default, too little for a transcript or a
        // long thread list (owner, D139). Touchpads report pixels and are not affected.
        cc.egui_ctx.options_mut(|o| o.input_options.line_scroll_speed = LINE_SCROLL_SPEED);
        #[cfg(feature = "hub")]
        let mut hub = None;
        #[cfg(feature = "hub")]
        let desk_hubs = launch.desk_hubs.or_else(|| {
            // Headless controllers can supply a single remote attach. Only local launches
            // use the desktop's list.
            launch.attach.clone().filter(|c| !c.is_remote()).map(DeskHubs::new)
        });
        let (client, demo, scenario, clock, ssh): (Client, Option<DemoHub>, Scenario, Clock, Box<dyn SshSetupBackend>) = match launch.demo {
            Some(s) => {
                let (c, h) = demo_client(s);
                (c, Some(h), s, Clock::Story { base: STORY_NOW, frozen: launch.shots.is_some() }, Box::new(ScriptedSsh::new(SshScript::Happy)))
            }
            None => {
                #[cfg(feature = "hub")]
                {
                    let config = match &desk_hubs {
                        // This PC's hub in WSL may have been stopped for an update (P423).
                        Some(d) if d.saved.needs_choice() || d.stopped_for_update().is_some() => None,
                        Some(d) => Some(d.config()),
                        None => launch.attach,
                    };
                    if let Some(config) = config {
                        let (conn, mut c, backend) = connect_hub(config, &cc.egui_ctx);
                        if let Some(notice) = desk_hubs.as_ref().and_then(|d| d.startup_move.clone()) {
                            c.notice(notice);
                        }
                        hub = Some(conn);
                        (c, None, Scenario::Fleet, Clock::System, Box::new(backend) as Box<dyn SshSetupBackend>)
                    } else {
                        let c = Client::new(Box::new(hird_core::link::DetachedLink), crate::BUILD, ClientId::new("window"));
                        (c, None, Scenario::Fleet, Clock::System, Box::new(HubSshPending::default()) as Box<dyn SshSetupBackend>)
                    }
                }
                #[cfg(not(feature = "hub"))]
                {
                    let c = Client::new(Box::new(hird_core::link::DetachedLink), crate::BUILD, ClientId::new("window"));
                    (c, None, Scenario::Fleet, Clock::System, Box::new(HubSshPending::default()))
                }
            }
        };
        let mut client = client;
        if egui_ctx.data_mut(|data| data.remove_temp::<bool>(egui::Id::unique("mesa_fell_back"))).unwrap_or(false) {
            client.notice(crate::display::MESA_FALLBACK_NOTICE);
        }
        let ui = UiState::new(launch.theme);
        let saved_prefs = ui.prefs();
        let mut shell = launch.shell;
        shell.bind(&cc.egui_ctx);
        if launch.tray {
            shell.install_tray(&cc.egui_ctx);
        }
        let mut app = Self {
            painting_startup: false,
            painting_hub_recovery: None,
            deferred_hub_recovery: Vec::new(),
            startup_handoff: None,
            startup_revision: 0,
            client,
            demo,
            scenario,
            ui,
            p: Palette::DARK,
            md: markdown::Cache::default(),
            clock,
            started: std::time::Instant::now(),
            shots: launch.shots,
            files: crate::files::Files::new(&cc.egui_ctx),
            dialog_picker: None,
            artifacts: Default::default(),
            fonts: Default::default(),
            images: crate::images::Images::new(&cc.egui_ctx),
            drafts_flushed: 0.0,
            #[cfg(feature = "hub")]
            hub,
            #[cfg(feature = "hub")]
            desk_hubs,
            host_windows: launch.host_windows,
            ssh,
            zone: host_zone(),
            sidebar_cache: Default::default(),
            zone_checked: 0.0,
            saved_prefs,
            last_tick: 0.0,
            applied: None,
            theme_import: Default::default(),
            debug_copy: std::env::var("HIRD_DEBUG_COPY").ok().filter(|t| !t.is_empty()),
            shell,
            display: launch.display,
            browsers: Default::default(),
            dashboards: Default::default(),
            preview_ui: Default::default(),
            browser_agent: Default::default(),
            updater: launch.updater,
            troubleshoot: Default::default(),
            project_icons: Default::default(),
            catalog_settings: Default::default(),
            voice: Default::default(),
            voice_call: Default::default(),
            #[cfg(feature = "desktop")]
            desktop_call: Default::default(),
            ctx: cc.egui_ctx,
        };
        // The release check, on a worker (nothing when the updater is off).
        app.updater.start(&app.ctx);
        if app.demo.is_some() {
            app.land();
        }
        app
    }

    /// Where the demo starts: the orchestrator, or the first-run page on a fresh install.
    pub(crate) fn land(&mut self) {
        if self.scenario == Scenario::Fleet {
            self.open(&hird_core::demo::threads::orchestrator(), None);
        }
    }

    pub(crate) fn reset_demo(&mut self, scenario: Scenario) {
        let (c, h) = demo_client(scenario);
        self.browsers.reset();
        self.preview_ui = Default::default();
        self.browser_agent = Default::default();
        self.client = c;
        self.project_icons=Default::default();
        crate::project_icons::clear_textures(&self.ctx);
        self.demo = Some(h);
        self.scenario = scenario;
        self.md.clear();
        self.ui = UiState {
            input: self.ui.input,
            platform: self.ui.platform,
            layout_size: self.ui.layout_size,
            panel: self.ui.panel,
            commands_expanded: self.ui.commands_expanded,
            ..UiState::new(self.ui.theme)
        };
        self.ssh = Box::new(ScriptedSsh::new(SshScript::Happy));
        self.land();
    }

    /// Saved-hub recovery is a local navigation surface, not authority from cached threads.
    pub(crate) fn hub_recovery(&self) -> Option<String> {
        if self.painting_startup { return self.painting_hub_recovery.clone(); }
        #[cfg(feature = "hub")]
        {
            let desk = self.desk_hubs.as_ref().filter(|d| !d.saved.needs_choice() && !d.saved.pending())?;
            let hub = self.hub.as_ref()?;
            let state = &self.client.state.hub;
            let status = hub.attach.lock().map_or(LinkStatus::Closed, |link| link.status());
            if (state.attached && !state.reconnecting && status == LinkStatus::Connected)
                || matches!(state.outcome, HelloOutcome::WindowOutdated { .. } | HelloOutcome::HubOutdated { .. }) {
                return None;
            }
            if hub.established && !state.offer_recovery && !matches!(state.outcome, HelloOutcome::Rejected(_)) {
                return None;
            }
            let failed = matches!(status, LinkStatus::Failed(_) | LinkStatus::Closed)
                || matches!(state.outcome, HelloOutcome::Rejected(_));
            if !failed && std::time::Instant::now() < hub.recovery_after {
                return None;
            }
            let name = desk.saved.current().name();
            return Some(match status {
                LinkStatus::Failed(ref error) => format!("{name} · {}", crate::attach::unreachable_line(error)),
                _ => state.last_error.as_ref().map_or_else(|| format!("{name} did not answer. Retry or switch to another saved hub."),
                    |error| format!("{name} · {error}")),
            });
        }
        #[cfg(not(feature = "hub"))]
        None
    }

    /// Only controls backed by the current local hub list may bypass the stale-frame guard.
    pub(crate) fn hub_recovery_action(&self, action: &Action) -> bool {
        self.hub_recovery().is_some() && (matches!(action, Action::RetryHub | Action::SelectHub(_) | Action::SettingsPage(Page::Hubs))
            || (self.ui.settings && self.ui.settings_page == Page::Hubs && matches!(action,
                Action::Settings(false) | Action::AddHub(_, _) | Action::RenameHub(_, _))))
    }

    fn apply_deferred_hub_recovery(&mut self) {
        let mut recovery = std::mem::take(&mut self.deferred_hub_recovery);
        recovery.retain(|action| self.hub_recovery_action(action));
        if !recovery.is_empty() { self.apply(recovery); }
    }

    /// The address of the hub on another machine this window dials (`host:port`), if any.
    pub(crate) fn hub_unreachable(&self) -> bool {
        #[cfg(feature = "hub")]
        return matches!(self.client.state.hub.outcome, HelloOutcome::Rejected(_))
            || self.hub.as_ref().is_some_and(|h| h.lost_since.is_some());
        #[cfg(not(feature = "hub"))]
        false
    }

    pub(crate) fn diagnostic_events(&self) -> &[hird_protocol::attach::DiagnosticEvent] {
        #[cfg(feature = "hub")]
        if let Some(h) = &self.hub { return &h.events; }
        &[]
    }

    pub(crate) fn hub_address(&self) -> Option<&str> {
        #[cfg(feature = "hub")]
        return self.hub.as_ref().and_then(|h| h.config.remote.as_deref());
        #[cfg(not(feature = "hub"))]
        None
    }

    pub(crate) fn now(&self) -> i64 {
        match self.clock {
            Clock::Story { base, frozen: true } => base,
            Clock::Story { base, frozen: false } => base + i64::try_from(self.started.elapsed().as_secs()).unwrap_or(0),
            Clock::System => std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0)),
        }
    }

    /// Open a thread, optionally at an item; focus its pending card when it has one. A new
    /// place in the history.
    pub(crate) fn open(&mut self, key: &ThreadKey, item: Option<ItemId>) {
        let anchor = item.clone().map(|item| Anchor { item, offset: 0.0 });
        self.open_here(key, item);
        self.ui.history.visit(Place::Thread(key.clone()), anchor);
    }

    /// Settings → Targets with its WSL section came into view: ask the hub for the installed
    /// distros (the window never runs `wsl.exe` itself).
    fn wsl_section_opened(&mut self) {
        if self.ui.settings && self.ui.settings_page == Page::Targets && self.host_windows && self.client.state.wsl_on {
            self.client.load_wsl_distros();
        }
    }

    /// Whether a place in the history still exists (a deleted thread is skipped).
    pub(crate) fn place_exists(&self, p: &Place) -> bool {
        match p {
            Place::Thread(k) => self.client.state.summary(k).is_some(),
            Place::Draft(id) => self.client.state.new_threads.iter().any(|d| d.id == *id),
            Place::Settings(_) => true,
        }
    }

    /// Move `n` places in the history (negative: back) and show the place arrived at, where
    /// the user was reading.
    pub(crate) fn nav(&mut self, n: isize) {
        let mut h = std::mem::take(&mut self.ui.history);
        let exists = |p: &Place| self.place_exists(p);
        let entry = h.jump(n, &exists).cloned();
        self.ui.history = h;
        let Some(e) = entry else { return };
        self.ui.nav_menu = None;
        match e.place {
            Place::Thread(k) => {
                self.client.browser_interaction(Some(&k));
                self.open_here(&k, None);
                self.ui.focus_card = None;
                self.ui.scroll_end = e.anchor.is_none();
                self.ui.restore = e.anchor;
            }
            Place::Settings(page) => {
                self.ui.settings = true;
                self.ui.settings_page = page;
            }
            Place::Draft(id) => {
                self.client.state.selection = hird_core::state::Selection::NewThread(id);
                self.ui.settings = false;
            }
        }
    }

    /// Open a thread without touching the history (Back and Forward use this).
    fn open_here(&mut self, key: &ThreadKey, item: Option<ItemId>) {
        // A request to type belongs to the previous editor, not the thread being opened.
        if self.ui.platform == hird_core::input::Platform::Android {
            self.ui.focus_composer = false;
        }
        self.client.open(key);
        #[cfg(feature = "hub")]
        if let Some(hub) = &mut self.hub { hub.startup.changed(); }
        self.pump_demo();
        self.ui.settings = false;
        self.ui.threads_overlay = false;
        self.client.state.focus_item = item.clone().map(|i| (key.clone(), i));
        self.client.load_history_focus(key);
        self.ui.restore = None;
        self.ui.focus_wake = None;
        self.ui.scroll_to = item;
        if self.ui.scroll_to.is_none() {
            self.ui.scroll_end = true;
        }
        self.ui.question_dismiss_confirm = None;
        self.ui.focus_card = self.pending_card(key, false);
    }

    /// The caret goes to the open thread's composer (D149, P171) — only when it can be typed in:
    /// shown (not read-only, not on a stopped distro), not dimmed by a request waiting for an
    /// answer, and no card has the keyboard. Android navigation must not raise the IME.
    fn type_here(&mut self) {
        if self.ui.settings || self.ui.focus_card.is_some()
            || self.ui.platform == hird_core::input::Platform::Android
        {
            return;
        }
        let Some(key) = self.client.state.selected_thread().cloned() else { return };
        let map = hird_core::attention::AttentionMap::compute(&self.client.state);
        if let hird_core::header::ComposerView::Shown { dimmed_hint: None, .. } = hird_core::header::composer(&self.client.state, &map, &key) {
            self.ui.focus_composer = true;
        }
    }

    fn pending_card(&self, key: &ThreadKey, include_questions: bool) -> Option<ItemId> {
        if !self.client.state.may_answer(key) {
            return None;
        }
        let t = self.client.state.transcripts.get(key)?;
        t.items().iter().rev().find_map(|i| match &i.body {
            hird_protocol::ItemBody::Request(r) if r.state == hird_protocol::RequestState::Pending
                && (include_questions || !hird_core::hints::RequestKindWord::of(&r.body).leaves_composer_free()) => Some(i.id.clone()),
            hird_protocol::ItemBody::Notice(n)
                if n.notice_kind == hird_protocol::NoticeKind::BudgetExhausted
                    && hird_core::agents::root_of(&self.client.state, key)
                        .and_then(|r| self.client.state.key_of(&r))
                        // Only while it holds the thread back (D164): a running thread keeps Enter.
                        .is_some_and(|k| hird_core::attention::budget_mark(&self.client.state, &k) == Some(hird_core::attention::BudgetMark::Paused)) =>
            {
                Some(i.id.clone())
            }
            _ => None,
        })
    }

    /// The demo hub serves the same sidebar searches as a live attachment.
    pub(crate) fn uses_hub_search(&self) -> bool {
        if self.demo.is_some() { return true; }
        #[cfg(feature = "hub")]
        {
            self.hub.is_some() && self.client.state.hub.attached
        }
        #[cfg(not(feature = "hub"))]
        {
            false
        }
    }

    pub(crate) fn pump_demo(&mut self) -> bool {
        // A text selection is kept by item position: any change of the list (older pages,
        // history trimmed at the front, a card inserted) renumbers it, or it would move to
        // other messages.
        // Only the items it refers to are remembered (a frame must not copy every id).
        let selection = self.client.state.selected_thread().filter(|key| self.ui.textsel.tracks_selection_in(key)).and_then(|key| {
            let transcript = self.client.state.transcripts.get(key)?;
            let items = transcript.items();
            let used: BTreeMap<usize, Option<ItemId>> = self.ui.textsel.item_indices().into_iter()
                .map(|i| (i, items.get(i).map(|item| item.id.clone()))).collect();
            Some((key.clone(), used))
        });
        let opening = self.client.state.selected_thread().and_then(|key| {
            let transcript = self.client.state.transcripts.get(key)?;
            if !transcript.has_opening_edge() { return None; }
            let expanded = self.ui.expansion.runs.iter().any(|(thread, _)| thread == key);
            expanded.then(|| (key.clone(), transcript.partial_head.clone(), transcript.older_cursor.clone()))
        });
        let mut any = false;
        for _ in 0..1000 {
            if !self.client.pump() {
                break;
            }
            any = true;
        }
        if let Some((key, used)) = selection
            && let Some(transcript) = self.client.state.transcripts.get(&key)
            && used.iter().any(|(i, id)| transcript.items().get(*i).map(|item| &item.id) != id.as_ref())
        {
            self.ui.textsel.remap_items(|index| match used.get(&index) {
                Some(Some(id)) => transcript.index_of(id),
                // Past the end when remembered: it stays past the end.
                Some(None) | None => Some(transcript.items().len().max(index)),
            });
        }
        if let Some((key, turn, edge)) = opening
            && let Some(transcript) = self.client.state.transcripts.get(&key)
            && transcript.older_cursor != edge
        {
            if let Some(turn) = turn
                && transcript.partial_head.as_ref() != Some(&turn)
                && !self.ui.worked.is_open(&key, &turn)
                && self.ui.expansion.runs.iter().any(|(thread, id)| {
                    thread == &key && transcript.item(id).is_some_and(|item| item.turn_id == turn)
                })
            {
                self.ui.worked.toggle(&key, &turn);
            }
            let map = AttentionMap::compute(&self.client.state);
            hird_core::activity::rebase_open_runs(&self.client.state, &map, &key, &mut self.ui.expansion);
        }
        #[cfg(feature = "hub")]
        if any && let Some(hub) = &mut self.hub { hub.startup.changed(); }
        any
    }

    pub(crate) fn new_thread(&mut self) {
        let id = self.client.blank_thread();
        self.show_new_draft(id);
    }

    /// The welcome screen starts on the recommended ready target.
    pub(crate) fn start_first_thread(&mut self) {
        let st = &self.client.state;
        if let Some(target) = hird_core::first_run::preferred_start_target(st).cloned() {
            self.new_thread_at(&target, None, None, None);
        }
    }

    fn new_thread_at(&mut self, target: &TargetId, project: Option<&str>, worktree: Option<&str>, folder: Option<&str>) {
        let project = project.or_else(|| {
            if folder.is_some() {
                return None;
            }
            self.client.state.projects.iter().find(|p| &p.target == target).map(|p| p.id.as_str())
        }).map(str::to_owned);
        let id = self.client.new_thread(target.clone(), None);
        match project {
            Some(p) => {
                self.client.set_draft_project(id, &p);
                if let Some(root) = worktree {
                    self.client.set_draft_worktree(id, root);
                }
            }
            None => {
                let mut cp = crate::sidebar::create_project_for(self, target, folder.unwrap_or("~"));
                cp.for_draft = Some(id);
                self.ui.create_project = Some(cp);
            }
        }
        self.show_new_draft(id);
    }

    fn show_new_draft(&mut self, id: u64) {
        self.ui.settings = false;
        self.ui.threads_overlay = false;
        self.ui.focus_composer = true;
        self.ui.history.visit(Place::Draft(id), None);
    }

    /// Sends the clone of the open Create project dialog. After an unknown outcome the same
    /// operation id goes again, so the target answers with what happened instead of cloning
    /// twice; otherwise a new one.
    /// `~` and `~/…` in where the clone goes are resolved when the home folder is known.
    fn clone_project(&mut self) {
        let Some(cp) = self.ui.create_project.as_ref() else { return };
        let reuse = cp.clone_to_check(&self.client.state);
        let details = cp.clone_details();
        let op = reuse.unwrap_or_else(|| self.client.op_id());
        let (target, url, parent, folder, name, for_draft) =
            (cp.target.clone(), cp.url.trim().to_owned(), hird_core::folder_picker::for_target(&self.client.state, &cp.target, &cp.parent), cp.folder_name.trim().to_owned(), cp.clone_name.trim().to_owned(), cp.for_draft);
        if let Some(old) = cp.clone_op.as_ref().filter(|old| **old != op) {
            self.client.state.project_clones.remove(old);
        }
        self.client.clone_project(&target, &op, &url, &parent, &folder, &name, for_draft);
        if let Some(cp) = self.ui.create_project.as_mut() {
            cp.clone_op = Some(op);
            cp.clone_sent = Some(details);
        }
    }

    /// Closes Create project once the clone it sent made the project; says how a clone ended
    /// whose dialog was closed while it ran.
    pub(crate) fn settle_clone_dialog(&mut self) -> bool {
        if self.client.state.project_clones.is_empty() {
            return false;
        }
        let followed = self.ui.create_project.as_ref().and_then(|cp| cp.clone_op.clone());
        let before = self.client.state.project_clones.len();
        if self.client.settle_project_clones(followed.as_ref()) {
            self.ui.create_project = None;
        }
        self.client.state.project_clones.len() != before
    }

    pub(crate) fn create_project_for_draft(&mut self, id: u64, target: &TargetId) {
        let state = &self.client.state;
        if state.target(target).is_none() {
            return;
        }
        let Some(d) = state.new_threads.iter().find(|d| d.id == id) else { return };
        let folder = d.cwd.as_ref().filter(|_| d.target.as_ref() == Some(target)).map_or("~", |p| p.as_str());
        let mut project = crate::sidebar::create_project_for(self, target, folder);
        project.for_draft = Some(id);
        self.ui.create_project = Some(project);
    }

    /// New → Project → `target` (P607): Create project on a connected target, starting at its
    /// home folder.
    pub(crate) fn new_project_on(&mut self, target: &TargetId) {
        if !self.client.state.target(target).is_some_and(|t| t.connected()) {
            return;
        }
        self.ui.create_project = Some(crate::sidebar::create_project_for(self, target, "~"));
    }

    /// "New thread in this project": a draft beside the open thread, with the same harness and
    /// model (the draft's model picker can still change both).
    pub(crate) fn new_in_project(&mut self, key: &ThreadKey) {
        let instance_model = self.client.state.summary(key).map(|s| (s.instance.clone(), s.model.clone()));
        let project = self.client.state.project_of(key).map(|p| p.id.clone());
        self.new_thread_at(&key.target, project.as_deref(), None, None);
        let hird_core::state::Selection::NewThread(id) = self.client.state.selection else { return };
        if let Some((inst, Some(model))) = instance_model {
            self.draft_model(id, inst, model);
        }
    }

    /// A draft that has not chosen an instance takes the one it shows (the first ready one not
    /// at its rate limit) — when it is drawn, and before a setting that belongs to that harness
    /// (effort, mode, speed, Plan) is set — so images, skills, Plan and Send all read the same
    /// instance and a later limit cannot move the draft's settings to another harness.
    pub(crate) fn pin_draft_instance(&mut self, id: u64) {
        self.pin_draft_instance_when(id, false);
    }

    /// [`Self::pin_draft_instance`] when the draft is drawn: only once the hub knows the draft
    /// target's rate limits, so a draft drawn just after attaching, or before a target first
    /// answers, is not pinned to an instance whose limit has not arrived yet.
    pub(crate) fn pin_shown_draft_instance(&mut self, id: u64) {
        self.pin_draft_instance_when(id, true);
    }

    fn pin_draft_instance_when(&mut self, id: u64, drawn: bool) {
        let now = self.now();
        let state = &self.client.state;
        let Some(d) = state.new_threads.iter().find(|d| d.id == id && d.instance.is_none()) else { return };
        if drawn && !d.target.as_ref().is_some_and(|t| state.rate_limits.known.contains(t)) {
            return;
        }
        let Some(target) = d.target.as_ref().and_then(|t| state.target(t)) else { return };
        let Some(instance) = hird_core::controls::draft_instance(&target.providers, d, &hird_core::controls::draft_limited(state, d, now)) else { return };
        if let Some(d) = self.client.state.new_threads.iter_mut().find(|d| d.id == id) {
            d.instance = Some(instance);
        }
    }

    /// Choose a draft's instance and model — not an instance whose account has reached its rate
    /// limit: the draft keeps its own (the picker lists that instance with the reason). A
    /// schedule draft may: it runs later.
    pub(crate) fn draft_model(&mut self, id: u64, inst: InstanceId, model: hird_protocol::ModelId) {
        let now = self.now();
        let state = &self.client.state;
        let limited = state.new_threads.iter().find(|d| d.id == id)
            .is_some_and(|d| hird_core::controls::draft_limited(state, d, now)(&inst).is_some());
        if !limited {
            self.client.set_draft_model(id, inst, model);
        }
    }

    pub(crate) fn install_update(&mut self) -> Result<(), String> {
        #[cfg(all(target_os = "linux", feature = "desktop"))]
        if self.updater.is_linux() {
            return self.restart_linux_window();
        }
        // This PC's hub in WSL holds hird.exe (`local-daemon`): it is stopped first (P423).
        #[cfg(feature = "hub")]
        if self.desk_hubs.as_ref().is_some_and(|d| d.wsl_hub().is_some()) {
            return self.install_update_after_wsl_hub();
        }
        self.updater.install(&self.ctx)
    }

    /// "Restart to update" with This PC selected (P455): the hub here goes first, so a window
    /// restart never meets an older local hub. A hub run by its systemd unit is asked to update
    /// to the window's new build (`hub/update/request`, the P453 path; agents keep running) and
    /// the window restarts once it runs it ([`Self::poll_local_update`]). A hub started by hand
    /// or by an XDG entry is replaced by the restarted window, which starts it as the
    /// `systemd --user` unit with its own build (the migration). `Ok(true)`: restart now.
    #[cfg(all(target_os = "linux", feature = "desktop", feature = "hub"))]
    fn local_hub_ready_for_window_update(&mut self) -> Result<bool, String> {
        use hird_protocol::attach::HubKind;
        let label = self.updater.ready_version().ok_or("no update is ready")?;
        let hub = &self.client.state.hub;
        if hub.build.as_deref().is_some_and(|b| b == label || hird_core::update::offers_host_update(b, Some(&label))) {
            return Ok(true);
        }
        match hub.hub_kind {
            Some(HubKind::UserUnit | HubKind::SystemUnit) if hub.attached => {
                if self.desk_hubs.as_ref().is_some_and(|d| d.local_update.is_some()) {
                    return Err("The hub on this computer is already being updated.".into());
                }
                if !self.client.request_host_update_to(label.clone()) {
                    return Err("The hub on this computer is already being updated.".into());
                }
                if let Some(d) = self.desk_hubs.as_mut() {
                    d.local_update = Some(label);
                }
                Ok(false)
            }
            Some(HubKind::UserUnit | HubKind::SystemUnit) => Err("Wait for the hub on this computer to answer before restarting to update.".into()),
            _ if user_manager_running() => Ok(true),
            _ => Err("Switch to a remote hub before restarting this window to update.".into()),
        }
    }

    #[cfg(all(target_os = "linux", feature = "desktop", not(feature = "hub")))]
    fn local_hub_ready_for_window_update(&mut self) -> Result<bool, String> {
        Ok(true)
    }

    /// The hub on this computer, asked to update before this window ([`Self::
    /// local_hub_ready_for_window_update`]), runs the new build (the window is refused as
    /// older): restart to it; or it failed: say so, once (invariant 10).
    #[cfg(all(target_os = "linux", feature = "desktop", feature = "hub"))]
    pub(crate) fn poll_local_update(&mut self) {
        let Some(label) = self.desk_hubs.as_ref().and_then(|d| d.local_update.clone()) else { return };
        let hub = &self.client.state.hub;
        let failed = hub.host_update.as_ref().filter(|u| u.build == label).and_then(|u| match &u.phase {
            hird_core::state::HostUpdatePhase::Failed(why) => Some(why.clone()),
            _ => None,
        });
        let arrived = hub.build.as_deref() == Some(label.as_str());
        if failed.is_none() && !arrived {
            return;
        }
        if let Some(d) = self.desk_hubs.as_mut() {
            d.local_update = None;
        }
        let result = match failed {
            Some(why) => Err(format!("The hub on this computer was not updated, so this window was not either: {why}")),
            None => self.install_update(),
        };
        if let Err(e) = result {
            self.updater.notice = Some(e);
        }
    }

    #[cfg(all(target_os = "linux", feature = "desktop"))]
    fn restart_linux_window(&mut self) -> Result<(), String> {
        #[cfg(feature = "hub")]
        let save_hub = {
            if self.desk_hubs.as_ref().is_some_and(|d| d.local_job.is_some()) {
                return Err("Wait for the hub on this computer to start or stop before restarting to update.".into());
            }
            if self.desk_hubs.as_ref().is_some_and(|d| d.local_hub_selected()) && !self.local_hub_ready_for_window_update()? {
                return Ok(());
            }
            if self.desk_hubs.as_ref().is_some_and(|d| d.saved.pending()) {
                return Err("Wait for the hub to answer before restarting to update.".into());
            }
            self.desk_hubs.as_ref().map(|d| d.saved.restart_save())
        };
        self.client.flush_drafts();
        self.keep_device_drafts(false);
        #[cfg(feature = "hub")]
        let drafts = self.hub.as_mut().and_then(|h| h.device_drafts.as_mut())
            .and_then(|d| d.finish_writes());
        self.updater.restart_linux(move || {
            #[cfg(feature = "hub")]
            {
                if let Some(writer) = drafts {
                    let _ = writer.join();
                }
                if let Some(save) = save_hub {
                    save()?;
                }
            }
            Ok(())
        })
    }

    pub(crate) fn close_thread_views(&mut self) {
        self.save_startup(true);
        self.client.desktop_hide();
        #[cfg(feature = "hub")]
        if self.hub.as_ref().is_some_and(|hub| {
            hub.attach.lock().is_ok_and(|attach| attach.status() == LinkStatus::Connected)
        }) {
            self.client.release_views_on_exit(std::time::Duration::from_millis(500));
        }
    }

    pub(crate) fn quit_window(&mut self) {
        self.shell.quit(&self.ctx);
    }

    pub(crate) fn apply(&mut self, actions: Vec<Action>) {
        if self.startup_stale() { return; }
        #[cfg(all(target_os = "linux", feature = "desktop"))]
        if matches!(self.updater.phase, crate::updater::Phase::Installing(_)) {
            return;
        }
        #[cfg(test)]
        self.ui.applied.extend(actions.iter().cloned());
        for a in actions {
            match a {
                Action::Artifact(key, card, crate::artifacts::Command::Dismiss) => {
                    self.ui.dismissed_artifacts.insert(card.dismissal_key(&key));
                }
                Action::Artifact(key, card, command) => self.artifacts.start(&self.ctx, &mut self.client, key, card, command),
                Action::OpenImage(source, name) => self.images.open(source, name),
                Action::OlderHistory(k) => self.client.older_history(&k),
                Action::RetryHistory(k) => {
                    if self.client.state.hub.reconnecting || !self.client.state.hub.attached {
                        self.apply(vec![Action::RetryHub]);
                    } else {
                        self.client.retry_history_open(&k);
                    }
                }
                Action::NewerHistory(k) => self.client.newer_history(&k),
                Action::FocusHistory(k, item) => {
                    self.ui.focus_wake = None;
                    self.client.focus_history_item(&k, item);
                }
                Action::LatestHistory(k) => {
                    self.client.latest_history(&k);
                    self.ui.scroll_end = true;
                    self.ui.scroll_anchor = None;
                    self.ui.scroll_to = None;
                    self.ui.restore = None;
                }
                Action::JumpToEnd(k) => {
                    if self.client.state.selected_thread() == Some(&k) {
                        self.ui.scroll_end = true;
                    }
                }
                Action::Open(k) => {
                    if self.ui.sidebar_tab == hird_core::schedules::SidebarTab::Desktops {
                        self.ui.sidebar_tab = hird_core::schedules::SidebarTab::Threads;
                    }
                    self.client.browser_interaction(Some(&k));
                    self.open(&k, None);
                }
                Action::TypeHere => self.type_here(),
                Action::OpenAt(k, i) => {
                    // A pill or worker link in the chat beside a desktop: that chat follows to
                    // the opened thread, and the desktop stays (P698).
                    if self.ui.sidebar_tab == hird_core::schedules::SidebarTab::Desktops
                        && let Some(id) = self.client.desktops.selected.clone()
                    {
                        self.client.desktops.threads.insert(id, k.clone());
                    }
                    self.client.browser_interaction(Some(&k));
                    self.open(&k, i);
                }
                Action::OpenRequest(k) => {
                    if self.ui.sidebar_tab == hird_core::schedules::SidebarTab::Desktops {
                        self.ui.sidebar_tab = hird_core::schedules::SidebarTab::Threads;
                    }
                    self.ui.focus_wake = None;
                    let copy = self.client.state.selected_thread()
                        .filter(|a| !self.ui.settings && self.browsers.chat_visible(a))
                        .and_then(|a| hird_core::copies::open_copy_of(&self.client.state, a, &k));
                    let item = if let Some(copy) = copy {
                        let viewing = self.client.state.selected_thread().cloned();
                        self.client.browser_interaction(viewing.as_ref());
                        self.ui.restore = None;
                        Some(copy.id())
                    } else {
                        self.client.browser_interaction(Some(&k));
                        self.open(&k, None);
                        self.browsers.select_chat(&k);
                        self.pending_card(&k, true)
                    };
                    self.ui.scroll_to = item.clone();
                    self.ui.focus_card = item;
                }
                Action::DismissQuestionAsk(key, request) => {
                    if self.client.state.may_answer(&key) && !self.client.state.hub.reconnecting
                        && let Some(t) = self.client.state.transcripts.get(&key)
                        && let Some(stop_turn_id) = t.items().iter().find_map(|item| match &item.body {
                            hird_protocol::ItemBody::Request(r) if r.request_id == request
                                && hird_core::requests::question_dismissible(r) == Some(true) && t.dismissal(r).is_none() =>
                                Some(hird_core::requests::dismissal_stop_turn(r, &item.turn_id).cloned()),
                            _ => None,
                        })
                    {
                        self.ui.question_dismiss_confirm = Some((key, request, stop_turn_id));
                    }
                }
                Action::DismissQuestionCancel(key, request) => {
                    if self.ui.question_dismiss_confirm.as_ref().is_some_and(|(k, id, _)| k == &key && id == &request) {
                        self.ui.question_dismiss_confirm = None;
                    }
                }
                Action::DismissQuestionConfirm { viewing, key, request, stop_turn_id } => {
                    if self.ui.question_dismiss_confirm.as_ref().is_some_and(|(k, id, turn)|
                        k == &key && id == &request && turn == &stop_turn_id)
                    {
                        self.ui.question_dismiss_confirm = None;
                        self.client.browser_interaction(Some(&viewing));
                        self.client.dismiss_question(&viewing, &key, &request, stop_turn_id);
                    }
                }
                Action::Respond { viewing, key, request, response, summary } => {
                    self.client.browser_interaction(Some(&viewing));
                    self.client.respond_from(&viewing, &key, &request, &response, summary);
                    self.ui.dialog_drafts.remove(&(key.target.clone(), key.thread.clone(), request.clone()));
                    self.ui.questions.remove(&(key, request));
                }
                Action::OpenUpdates => self.ui.updates = Some(crate::updates_ui::Session::default()),
                Action::OpenInboxDialog(target, request) => self.ui.inbox_dialog = Some((target, request)),
                Action::RespondInbox { target, request, answer } => {
                    self.client.respond_inbox(&target, &request, answer);
                    self.ui.dialog_drafts.remove(&(target, hird_protocol::ThreadId::new(hird_protocol::attach::INBOX_THREAD), request));
                }
                Action::CheckInbox(target) => self.client.check_inbox(&target),
                Action::DialogFile(key, pick) => {
                    if pick { self.pick_dialog_file(key); }
                    else { self.client.clear_dialog_file(&key); }
                },
                Action::Send(k) => self.send_composer_message(&k, false),
                Action::SendNow(k) => self.send_composer_message(&k, true),
                Action::QueueEdit(k, q) => {
                    self.client.begin_queue_edit(&k, &q);
                    self.ui.focus_composer = true;
                }
                Action::QueueEditEnd(k) => {
                    self.client.end_queue_edit(&k);
                    self.ui.focus_composer = true;
                }
                Action::ToggleCommands => self.ui.commands_expanded = !self.ui.commands_expanded,
                Action::CommandLogs(key, id) => self.client.toggle_command_log(&key, &id),
                Action::CommandStop(key, id) => self.client.stop_command(&key, &id),
                Action::WorkflowStopAsk(key, id) => {
                    if hird_core::workflow::can_stop(&self.client.state, &key, &id) {
                        self.ui.workflow_stop_confirm = Some((key, id));
                    }
                }
                Action::WorkflowStopCancel(key, id) => {
                    if self.ui.workflow_stop_confirm.as_ref() == Some(&(key, id)) {
                        self.ui.workflow_stop_confirm = None;
                    }
                }
                Action::WorkflowStop(key, id) => {
                    if self.ui.workflow_stop_confirm.as_ref() == Some(&(key.clone(), id.clone())) {
                        self.ui.workflow_stop_confirm = None;
                        self.client.stop_workflow(&key, &id);
                    }
                }
                Action::QueueCancel(k, q) => self.client.queue_cancel(&k, &q),
                Action::QueuePromote(k, q) => {
                    self.client.queue_promote(&k, &q);
                    self.ui.scroll_end = true;
                }
                Action::EditSend(k, item) => {
                    if self.client.edit_send(&k, &item) {
                        self.ui.focus_composer = true;
                    }
                }
                Action::RetrySend(k, item) => {
                    self.client.retry_send(&k, &item);
                }
                Action::DismissSend(k, item) => {
                    self.client.dismiss_send(&k, &item);
                }
                Action::DismissError(id, key) => self.client.dismiss_error(id, key.as_ref()),
                Action::Stop(k) => self.client.interrupt(&k),
                Action::Compact(k) => {
                    if self.client.compact(&k) {
                        self.ui.scroll_end = true;
                    }
                }
                Action::StartDraft(id) => {
                    let message = self.client.draft(&DraftRef::New(id)).map(|draft| draft.text.clone());
                    if self.client.start_thread_at(id, Some(self.now())) {
                        self.remember_composer_message(message);
                    }
                }
                Action::NewThread => self.new_thread(),
                Action::NewDashboard => {
                    let id = self.client.new_dashboard(None, None);
                    self.show_new_draft(id);
                }
                Action::DashboardMode(key, mode) => self.dashboards.set_mode(&self.client.state, &key, mode),
                Action::DashboardRevoke(caller) => self.client.dashboard_revoke(&caller),
                Action::SidebarTab(tab) => self.ui.sidebar_tab = tab,
                Action::Desktop(key) => crate::desktop_ui::select(self, key),
                Action::NewSchedule => {
                    self.ui.sidebar_tab = hird_core::schedules::SidebarTab::Schedules;
                    let id = self.client.new_schedule();
                    self.show_new_draft(id);
                }
                Action::OpenSchedule(key) => {
                    if let Some(id) = self.client.open_schedule(&key) {
                        self.show_new_draft(id);
                    }
                }
                Action::SaveSchedule(id) => {
                    self.client.save_schedule(id);
                }
                Action::RunScheduleNow(key) => self.client.run_schedule_now(&key),
                Action::PauseSchedule(key, paused) => self.client.pause_schedule(&key, paused),
                Action::DeleteSchedule(key) => self.client.delete_schedule(&key),
                Action::EditProposal(key, request) => {
                    if let Some(id) = self.client.edit_proposal(&key, &request) {
                        // A proposal may be edited from the thread beside a desktop: a schedule
                        // draft shows in the Schedules place, not under the desktop.
                        self.ui.sidebar_tab = hird_core::schedules::SidebarTab::Schedules;
                        self.show_new_draft(id);
                    }
                }
                Action::NewProject(target) => self.new_project_on(&target),
                Action::StartFirstThread => self.start_first_thread(),
                Action::NewAt { target, project, worktree, folder } => {
                    self.new_thread_at(&target, project.as_deref(), worktree.as_deref(), folder.as_deref());
                }
                Action::NewInProject(k) => self.new_in_project(&k),
                Action::CheckLatest(k) => self.client.check_latest(&k),
                Action::TakeOver(k) => self.client.take_over(&k),
                Action::ContinueBudget(r) => self.client.continue_budget(&r),
                Action::StopWake(key, id) => self.client.stop_wake(&key, &id),
                Action::GoToWakeSchedule(key, destination) => {
                    use hird_core::wake::Destination;
                    self.client.browser_interaction(Some(&key));
                    match destination {
                        Destination::Pinned { id, open_thread } => {
                            if open_thread {
                                self.open(&key, None);
                            }
                            self.ui.focus_wake = Some((key, id));
                        }
                        Destination::Transcript(id) => self.open(&key, Some(id)),
                    }
                }
                Action::SetTimeLimit(r, secs) => self.client.set_time_limit(&r, secs),
                Action::OpenFork(k) => {
                    if let Some(choice) = hird_core::fork::default_choice(&self.client.state, &k) {
                        if self.client.state.selected_thread() != Some(&k) {
                            self.open(&k, None);
                        }
                        self.client.fork_preview(&k, &choice.instance);
                        self.ui.fork = Some(ForkDialog { key: k, choice, preview_open: true, message: String::new(), keep_children: false });
                        self.ui.menu = None;
                    }
                }
                Action::Fork(k, c, message, keep_children) => {
                    self.client.fork(&k, &c, message.as_deref(), keep_children);
                    self.ui.fork = None;
                }
                Action::SetMuted(k, m) => self.client.set_muted(&k, m),
                Action::MuteUntil(k, u) => {
                    self.client.mute_until(&k, u);
                    self.ui.mute = None;
                }
                Action::OpenMute(k, change) => {
                    let now = self.now();
                    let title = self.client.state.summary(&k).map(|s| s.title.clone()).unwrap_or_default();
                    let until = self.client.state.muted_until(&k, now);
                    self.ui.mute = Some(if change {
                        hird_core::mute::MuteDialog::prefill(k, &title, until, now, self.zone)
                    } else {
                        hird_core::mute::MuteDialog::new(k, &title, now, self.zone)
                    });
                    self.ui.menu = None;
                }
                Action::Unarchive(k) => {
                    if !self.client.review_family_archive(&k, hird_protocol::ThreadFamilyAction::Restore) {
                        self.client.unarchive(&k);
                    }
                    self.ui.menu = None;
                }
                Action::OpenTags(keys) => {
                    self.ui.tags = hird_core::tags::TagsDialog::new(&self.client.state, &keys);
                    self.ui.menu = None;
                }
                Action::SaveTags => {
                    if let Some(d) = self.ui.tags.take() {
                        for (key, tags) in d.changes(&self.client.state) {
                            self.client.set_thread_tags(&key, tags);
                        }
                    }
                }
                Action::OpenArchive(k) => {
                    if !self.client.review_family_archive(&k, hird_protocol::ThreadFamilyAction::Archive) {
                        self.ui.archive = hird_core::thread_menu::ArchiveDialog::new(&self.client.state, &k);
                    }
                    self.ui.menu = None;
                }
                Action::ConfirmFamilyArchive => {
                    let bulk = self.client.family_archive_review.as_ref().is_some_and(|review| review.bulk);
                    self.client.confirm_family_archive();
                    if bulk && self.client.family_archive_review.is_none() { self.ui.list_sel.clear(); }
                }
                Action::OpenDelete(k) => {
                    if !hird_core::thread_menu::can(&self.client.state, &k, &hird_protocol::Capability::ThreadDelete)
                        || !self.client.review_family_archive(&k, hird_protocol::ThreadFamilyAction::Delete)
                    {
                        self.ui.delete = hird_core::thread_menu::DeleteDialog::new(&self.client.state, &k);
                    }
                    self.ui.menu = None;
                }
                Action::ForgetThread(k) => {
                    self.ui.delete = hird_core::thread_menu::DeleteDialog::new(&self.client.state, &k).map(|mut dialog| {
                        if let Some(summary) = self.client.state.summary(&k) {
                            dialog.title = format!("Remove “{}” from HIRD?", summary.title);
                        }
                        dialog.harness_label = None;
                        dialog.also_in_harness = false;
                        dialog
                    });
                    self.ui.menu = None;
                }
                Action::OpenBulkDelete(keys) => {
                    self.client.review_bulk_family(&keys, hird_protocol::ThreadFamilyAction::Delete);
                    self.ui.menu = None;
                }
                Action::KeepOrphans(keys, keep) => {
                    self.client.keep_orphans(&keys, keep);
                    self.ui.menu = None;
                }
                Action::Delete(k, also) => {
                    self.client.delete(&k, also);
                    self.ui.delete = None;
                }
                Action::NeedsNext => {
                    let map = hird_core::attention::AttentionMap::compute(&self.client.state);
                    let list = hird_core::sidebar::needs_you(&self.client.state, &map, self.now());
                    let pending: Vec<_> = self.client.desktops.needs().cloned().collect();
                    if !pending.is_empty() {
                        let at = self.ui.desktop.next_need % (pending.len() + list.len());
                        self.ui.desktop.next_need = at + 1;
                        if let Some(key) = pending.get(at) {
                            self.apply(vec![Action::Desktop(Some(key.clone()))]);
                            continue;
                        }
                        self.ui.sidebar_tab = hird_core::schedules::SidebarTab::Threads;
                    }
                    match self.ui.needs_cycle.next_entry(&list) {
                        Some(e) if e.dialog.is_some() => self.apply(vec![Action::OpenInboxDialog(e.key.target, e.dialog.unwrap_or_default())]),
                        Some(e) => self.apply(vec![Action::OpenRequest(e.key)]),
                        None => {}
                    }
                }
                Action::Dismiss(k, d) => self.client.set_dismissed(&k, d),
                Action::ProjectDiscovery(id, on) => self.client.set_project_discovery(&id, on),
                Action::SetPinned(k, v) => self.client.set_pinned(&k, v),
                Action::SetSettled(k, v) => self.client.set_settled(&k, v),
                Action::CreateProject(cp) => {
                    // The draft (if any) is put in the project once the target created it.
                    let folder = hird_core::folder_picker::for_target(&self.client.state, &cp.target, &cp.folder);
                    self.client.create_project(&cp.target, &folder, cp.name.trim(), cp.for_draft);
                }
                Action::CloneProject => self.clone_project(),
                Action::DraftProject(d, p) => self.client.set_draft_project(d, &p),
                Action::DraftMachine(d, t) => self.client.set_draft_machine(d, &t),
                Action::DraftWorktree(d, root) => self.client.set_draft_worktree(d, &root),
                Action::NewWorktree(d) => {
                    self.ui.menu = None;
                    self.client.open_new_worktree(d);
                }
                Action::CreateWorktree => self.client.create_worktree(),
                Action::Archive(k) => {
                    self.client.archive(&k);
                    self.ui.archive = None;
                }
                Action::OpenBulkArchive(keys) => {
                    self.client.review_bulk_family_archive(&keys);
                    self.ui.menu = None;
                }
                Action::BulkArchive(keys) => {
                    self.client.archive_many(&keys);
                    self.ui.bulk_archive = None;
                    self.ui.list_sel.clear();
                }
                Action::OpenBulkMute(keys) => {
                    let now = self.now();
                    let plan = hird_core::bulk::plan(&self.client.state, &keys, hird_core::bulk::BulkKind::Mute, now);
                    self.ui.mute = hird_core::mute::MuteDialog::many(plan.eligible, now, self.zone);
                    self.ui.menu = None;
                }
                Action::MuteMany(keys, until) => {
                    self.client.mute_many(&keys, until);
                    self.ui.mute = None;
                    self.ui.list_sel.clear();
                }
                Action::UnmuteMany(keys) => {
                    let now = self.now();
                    let plan = hird_core::bulk::plan(&self.client.state, &keys, hird_core::bulk::BulkKind::Unmute, now);
                    self.client.unmute_many(&plan.eligible);
                    self.ui.menu = None;
                    self.ui.list_sel.clear();
                }
                Action::MarkRead(keys) => {
                    let changes: Vec<_> = keys.into_iter().collect::<BTreeSet<_>>().into_iter()
                        .map(|k| (k, hird_core::state::ViewPatch { unseen: Some(false), ..Default::default() })).collect();
                    self.client.set_view_many(&changes);
                }
                Action::ClearSelection => {
                    self.ui.list_sel.clear();
                    self.ui.menu = None;
                }
                Action::Orchestrate(keys) => {
                    self.ui.menu = None;
                    if self.client.orchestrate(&keys).is_some() {
                        self.ui.list_sel.clear();
                    }
                }
                Action::OpenMove(keys, dest) => {
                    let mut d = hird_core::moving::MoveDialog::new(&self.client.state, &keys);
                    if let Some(to) = dest
                        && d.blocked.is_none()
                    {
                        d.set_project(&to.project);
                        d.worktree = to.worktree;
                    }
                    self.ui.move_dialog = Some(d);
                    self.ui.menu = None;
                }
                Action::Move(moves, notice) => {
                    let moves: Vec<_> = moves.into_iter().map(|(k, d)| (k, Some(d))).collect();
                    self.client.move_threads(&moves, notice);
                    self.ui.move_dialog = None;
                    self.ui.list_sel.clear();
                }
                Action::UndoMove => self.client.undo_move(),
                Action::DismissMoveNotice => self.client.move_notice = None,
                Action::Rename(k, t) => self.client.rename(&k, &t),
                Action::SetModel(k, m) => self.client.set_next_model(&k, m),
                Action::SetFast(k, on) => self.client.set_fast(&k, on),
                Action::DraftFast(id, on) => {
                    self.pin_draft_instance(id);
                    self.client.set_draft_fast(id, on);
                }
                Action::ChooseSpeed(draft, speed) => {
                    if let DraftRef::New(id) = draft {
                        self.pin_draft_instance(id);
                    }
                    if self.composer_speed(&draft).is_some_and(|control| control.options().any(|s| s == speed) && control.current() != speed) {
                        let on = speed == Speed::Fast;
                        match (speed, draft) {
                            (Speed::Ultrafast, draft) => self.ui.ultrafast_confirm = Some(draft),
                            (_, DraftRef::Thread(key)) => self.client.set_fast(&key, on),
                            (_, DraftRef::New(id)) => self.client.set_draft_fast(id, on),
                        }
                    }
                }
                Action::ConfirmUltrafast => {
                    if let Some(draft) = self.ui.ultrafast_confirm.take()
                        && self.composer_speed(&draft).is_some_and(|control| control.offers_ultrafast)
                    {
                        match draft {
                            DraftRef::Thread(key) => self.client.set_ultrafast(&key),
                            DraftRef::New(id) => self.client.set_draft_ultrafast(id),
                        }
                    }
                }
                Action::SetEffort(k, e) => {
                    self.client.state.next_settings.entry(k).or_default().effort = Some(e);
                }
                Action::ChooseMode(t, m) => {
                    if let ModeTarget::Draft(id) = t {
                        self.pin_draft_instance(id);
                    }
                    self.client.choose_mode(t, m);
                }
                Action::ConfirmModeTree => self.client.confirm_mode_scope(true),
                Action::ConfirmMode => self.client.confirm_mode(),
                Action::CancelMode => self.client.cancel_mode(),
                Action::SetAgents(k, pol) => self.client.set_agents_policy(&k, pol),
                Action::DraftModel(id, inst, model) => self.draft_model(id, inst, model),
                Action::PickCloneFolder(k, request, target, start) => {
                    self.ui.picker_for_prompt = Some((k, request));
                    crate::folder_picker::ensure_home(self, &target);
                    crate::folder_picker::open(self, &target, if start.trim().is_empty() { "~" } else { &start }, crate::folder_picker::PickerFor::PermissionFolder);
                }
                Action::CancelClone(k, clone) => self.client.cancel_mesh_clone(&k, &clone),
                Action::DraftEffort(id, e) => {
                    self.pin_draft_instance(id);
                    if let Some(d) = self.client.state.new_threads.iter_mut().find(|d| d.id == id) {
                        d.effort = Some(e);
                    }
                    self.client.draft_changed(&DraftRef::New(id));
                }
                Action::Retry(t) => self.client.retry_target(&t),
                Action::StartTarget(t) => self.client.start_target(&t),
                Action::RefreshComponents => {
                    self.client.refresh_components();
                    self.updater.refresh();
                }
                Action::UpdateDaemon(t) => match hird_core::components::update_now_dialog(&self.client.state, &t) {
                    Some(d) => self.ui.update_now = Some(d),
                    None => self.client.update_daemon(&t),
                },
                Action::ConfirmUpdateDaemon(t) => {
                    self.ui.update_now = None;
                    self.client.update_daemon(&t);
                }
                Action::Panel(i) => {
                    self.ui.panel = self.ui.panel.next(i);
                    if self.ui.panel != PanelMode::Card {
                        self.ui.hover.close();
                    }
                }
                Action::Settings(open) => {
                    if !open {
                        self.ui.set.clear_cache_confirm = false;
                    }
                    self.ui.settings = open;
                    self.ui.threads_overlay = false;
                    if open {
                        self.ui.history.visit(Place::Settings(self.ui.settings_page), None);
                        self.wsl_section_opened();
                        // Move to Tailscale's card: the quiet check, at most once an hour.
                        if self.ui.settings_page == Page::Targets && self.ui.platform != hird_core::input::Platform::Android {
                            crate::settings::targets::wizard::quiet_check(self);
                        }
                    } else {
                        // Leaving Settings goes back to where the user was.
                        let exists = |p: &Place| self.place_exists(p) && !matches!(p, Place::Settings(_));
                        if self.ui.history.can_back(&exists) && matches!(self.ui.history.current().map(|e| &e.place), Some(Place::Settings(_))) {
                            self.nav(-1);
                        }
                        self.ui.settings = false;
                    }
                }
                Action::SettingsPage(p) => {
                    if p != self.ui.settings_page {
                        self.ui.set.clear_cache_confirm = false;
                    }
                    self.ui.settings = true;
                    self.ui.settings_page = p;
                    self.ui.menu = None;
                    self.ui.history.visit(Place::Settings(p), None);
                    self.wsl_section_opened();
                    if p == Page::Targets {
                        // The hub's own tailnet node and the machines it can add.
                        self.client.load_tailnet_machines();
                        // Move to Tailscale's card: the quiet check, at most once an hour.
                        if self.ui.platform != hird_core::input::Platform::Android {
                            crate::settings::targets::wizard::quiet_check(self);
                        }
                    }
                }
                Action::Nav(n) => self.nav(n),
                Action::Theme(ThemeChoice::Custom) if self.ui.themes.current().is_none() => self.import_theme(),
                Action::Theme(t) => {
                    self.ui.theme = t;
                    self.applied = None;
                }
                Action::TargetEnabled(t, e) => self.client.set_target_enabled(&t, e),
                Action::RemoveTarget(t) => self.client.remove_target(&t),
                Action::TailnetSwitch(t) => {
                    self.client.tailnet_switch(&t);
                }
                Action::TailnetRemove(t) => {
                    self.client.tailnet_remove(&t);
                }
                Action::TailnetRevert(t) => {
                    self.client.tailnet_revert(&t);
                }
                Action::TailnetForgetSsh(t) => {
                    self.client.tailnet_forget_ssh(&t);
                }
                Action::AddTarget(name, transport) => self.client.add_target(&name, &transport),
                Action::SetRecord(t, r) => {
                    // With a hub, its records win; it only needs to hear what the user did by hand.
                    #[cfg(feature = "hub")]
                    if self.hub.is_some() && matches!(r, SetupRecord::RemovedByHand { .. }) {
                        self.client.ssh_removed_by_hand(&t);
                    }
                    self.client.state.ssh_records.insert(t, r);
                }
                Action::WslOn(on) => {
                    self.client.state.wsl_on = on;
                    self.wsl_section_opened();
                }
                Action::LoadDistros => self.client.load_wsl_distros(),
                Action::RefreshProviders(t, i) => self.client.refresh_providers(&t, i.as_ref()),
                Action::AddInstance(t, kind, name, socket, home) => self.client.add_instance(&t, &kind, Some(&name), Some(&socket), Some(&home)),
                Action::InstanceHome(t, i, home) => self.client.set_instance_home(&t, &i, Some(&home), false),
                Action::ConfirmInstanceHome => self.client.confirm_instance_home(),
                Action::CancelInstanceHome => self.client.cancel_instance_home(),
                Action::Maintain(t, i, a) => self.client.maintain_instance(&t, &i, a, false),
                Action::ConfirmMaintenance => self.client.confirm_maintenance(),
                Action::CancelMaintenance => self.client.cancel_maintenance(),
                Action::DismissMaintenance(t, i) => self.client.dismiss_maintenance(&t, &i),
                Action::SignInCode(t, i, code) => self.client.send_sign_in_code(&t, &i, &code.0),
                Action::UpdateInstance(t, i, name, socket) => {
                    let name = name.trim().to_owned();
                    let socket = socket.trim().to_owned();
                    self.client.update_instance(&t, &i, Some((!name.is_empty()).then_some(name.as_str())), Some((!socket.is_empty()).then_some(socket.as_str())), None);
                }
                Action::SessionDiscovery(t, enabled) => self.client.set_session_discovery(&t, enabled),
                Action::InstanceEnabled(t, i, e) => self.client.update_instance(&t, &i, None, None, Some(e)),
                Action::RemoveInstance(t, i) => self.client.remove_instance(&t, &i),
                Action::OutsideTools(t, i, on) => self.client.set_outside_tools(&t, &i, on),
                Action::TrustFolders(t, i, on) => self.client.set_trust_folders(&t, &i, on),
                Action::ResumeAtLimit(t, i, on) => self.client.set_resume_at_limit(&t, &i, on),
                Action::ModelBestUse(target, instance, model, expected, summary) => {
                    self.client.set_model_best_use(&target, instance, model, expected, summary);
                }
                Action::ModelEnabled(target, instance, model, enabled) => {
                    self.client.set_model_enabled(&target, instance, model, enabled);
                }
                Action::ApprovalExplanationModel(target, instance, model) => {
                    self.client.set_approval_explanation_model(&target, &instance, model);
                }
                Action::SetAlways(on) => {
                    self.client.set_always(on);
                    #[cfg(feature = "hub")]
                    if let Some(h) = &self.hub
                        && let Some(a) = &h.config.autostart
                    {
                        // The login entry follows the setting (the hub keeps running either way
                        // while a window is attached). On a worker: on Linux it can be the hub's
                        // systemd unit (P455), which asks `systemctl`.
                        let a = a.clone();
                        let _ = std::thread::Builder::new().name("hird-login-entry".into()).spawn(move || {
                            let _ = if on { hird_hub::autostart::install_autostart(&a) } else { hird_hub::autostart::remove_autostart(&a) };
                        });
                    }
                }
                Action::ClearCache => {
                    self.clear_startup();
                    self.client.clear_cache();
                    self.project_icons.clear_cache();
                    crate::project_icons::clear_textures(&self.ctx);
                }
                Action::SelectHub(index) => {
                    #[cfg(feature = "hub")]
                    if self.desk_hubs.as_mut().is_some_and(|d| d.saved.select(index)) {
                        self.attach_selected_hub();
                    }
                    #[cfg(not(feature = "hub"))]
                    let _ = index;
                }
                Action::AddHub(address, label) => {
                    #[cfg(feature = "hub")]
                    if let Some(d) = &mut self.desk_hubs {
                        let first_hub = d.saved.needs_choice();
                        match d.saved.add(&address, &label, first_hub) {
                            Ok(_) => {
                                d.add_error = None;
                                if std::mem::take(&mut self.ui.set.hub_add_open) {
                                    self.ctx.memory_mut(|memory| {
                                        memory.request_focus(egui::Id::unique("settings.section.savedHubs.action.add"));
                                    });
                                }
                                if first_hub {
                                    self.attach_selected_hub();
                                }
                            }
                            Err(e) => {
                                d.add_error = Some(e);
                                self.ui.hub_add = (address, label);
                            }
                        }
                    }
                    #[cfg(not(feature = "hub"))]
                    let _ = (address, label);
                }
                Action::RenameHub(key, label) => {
                    #[cfg(feature = "hub")]
                    if let Some(d) = &mut self.desk_hubs {
                        d.saved.rename(&key, &label);
                    }
                    #[cfg(not(feature = "hub"))]
                    let _ = (key, label);
                }
                Action::RemoveHub(index) => {
                    #[cfg(feature = "hub")]
                    if self.desk_hubs.as_ref().is_some_and(|d| d.saved.hubs.get(index).is_some_and(hubs::SavedHub::is_local)) {
                        // This PC: its hub is retired, after a confirmation of its own (P435).
                        self.remove_local_open();
                    } else if let Some(d) = &mut self.desk_hubs {
                        d.saved.remove(index);
                    }
                    #[cfg(not(feature = "hub"))]
                    let _ = index;
                }
                Action::UseThisComputer => {
                    #[cfg(feature = "hub")]
                    self.use_this_computer();
                }
                Action::TryHub(address, label) => {
                    #[cfg(feature = "hub")]
                    self.try_remote_hub(address, label);
                    #[cfg(not(feature = "hub"))]
                    let _ = (address, label);
                }
                Action::RemoveLocalOpen => {
                    #[cfg(feature = "hub")]
                    self.remove_local_open();
                }
                Action::RemoveLocalSwitch(index) => {
                    #[cfg(feature = "hub")]
                    if let Some(r) = &mut self.ui.remove_local {
                        r.switch_to = Some(index);
                    }
                    #[cfg(not(feature = "hub"))]
                    let _ = index;
                }
                Action::RemoveLocalCancel => {
                    #[cfg(feature = "hub")]
                    {
                        self.ui.remove_local = None;
                    }
                }
                Action::RemoveLocalConfirm => {
                    #[cfg(feature = "hub")]
                    self.remove_local_confirm();
                }
                Action::RetryHub => {
                    #[cfg(feature = "hub")]
                    if self.retry_wsl_update() {
                    } else if self.desk_hubs.is_some() {
                        self.attach_hub(self.hub.is_some());
                    } else if self.hub.as_ref().is_some_and(|h| h.config.is_remote()) {
                        // The phone: the user asked, so a link that went silent is probed now
                        // and a waiting reattach goes at once, from the first delay again.
                        self.check_hub_link(true);
                    } else if let Some(h) = &mut self.hub {
                        h.next_reattach = Some(std::time::Instant::now());
                    }
                }
                Action::ReclaimHub => {
                    #[cfg(feature = "hub")]
                    self.reclaim_hub();
                }
                Action::UpdatePc => self.client.request_host_update(),
                Action::TransferCandidates => self.client.load_transfer_candidates(),
                Action::TransferTarget(target) => self.ui.transfer_target = Some(target),
                Action::TransferConfirmRoutes(accept) => self.client.confirm_hub_transfer(accept),
                Action::TransferStart => {
                    let eligible = self.ui.transfer_target.as_ref().filter(|t| {
                        self.client.state.hub.transfer_candidates.as_ref().and_then(|c| c.as_ref().ok())
                            .is_some_and(|list| list.iter().any(|c| &c.target_id == *t && c.eligible))
                    }).cloned();
                    if let Some(target) = eligible {
                        self.client.start_hub_transfer(&target);
                    }
                }
                Action::Skills(scope, force) => self.client.skills_list(&scope, force),
                Action::Scene(s) => {
                    if let Some(h) = &self.demo {
                        h.play(s);
                    }
                    self.pump_demo();
                    if s == hird_core::demo::Scene::Updates {
                        let unread = hird_core::demo::Scene::updates_unread().into_iter()
                            .map(|k| (k, hird_core::state::ViewPatch { unseen: Some(true), ..Default::default() })).collect::<Vec<_>>();
                        self.client.set_view_many(&unread);
                    }
                    if let Some(k) = self.client.state.selected_thread().cloned() {
                        self.ui.scroll_end = true;
                        self.ui.focus_card = self.pending_card(&k, true);
                    }
                }
                Action::DemoReset => self.reset_demo(self.scenario),
                Action::AttachPick(d) => self.files.pick(d),
                Action::AttachPaths(d, paths) => self.attach_paths(&d, paths),
                Action::RemoveAttachment(d, id) => self.client.remove_attachment(&d, id),
                Action::SendAs(d, id, c) => self.client.choose_send_as(&d, id, c),
                Action::RetryAttachment(d, id) => self.client.retry_attachment(&d, id),
                Action::LargePaste(as_file) => {
                    if let Some(lp) = self.files.large_paste.take() {
                        if as_file {
                            self.files.text_as_file(lp.draft, lp.text);
                        } else if lp.target.is_some() {
                            // An explicit choice: the text goes once into the draft that asked,
                            // over the selection its composer holds — not through the focus.
                            let selection = lp.target.as_ref().and_then(|t| t.selection);
                            self.insert_into_draft(&lp.draft, &lp.text, selection);
                        } else {
                            // The Android shell inserts it into the box that asked itself.
                            self.files.paste_events.push((None, egui::Event::Paste(lp.text)));
                            self.ctx.request_repaint();
                        }
                    }
                }
                Action::LargePasteCancel => self.files.large_paste = None,
                Action::DraftEdited(d) => self.client.draft_changed(&d),
                Action::OpenUrl(url) => {
                    // In the demo and while taking screenshots nothing leaves the window.
                    if self.demo.is_none() {
                        crate::browser::open(&url);
                    }
                }
                Action::OpenLinkIn(key, url, choice) => {
                    if self.demo.is_none() || !matches!(choice, hird_core::link_open::LinkOpenChoice::Default) {
                        crate::preview_ui::open_link_in(self, &key, &url, choice);
                    }
                }
                Action::OpenWorktreeLink(key, dest) => {
                    if let Some(file) = crate::file_pane::FileLinkContext::for_thread(&self.client, &key)
                        .and_then(|scope| scope.resolve(&dest))
                    {
                        self.client.browser_interaction(Some(&key));
                        match self.browsers.open_file_tab(&mut self.client, &key, crate::file_pane::TabKind::File(file.path), false) {
                            Ok(id) => {
                                if let Some(tab) = self.browsers.tab_mut(&key, id) {
                                    tab.file_line_jump = file.line;
                                }
                                self.ctx.request_repaint();
                            }
                            Err(error) => self.browsers.notice = Some(error),
                        }
                    }
                }
                Action::OpenCreatePr(k) => {
                    self.ui.menu = None;
                    if self.client.state.create_pr.is_none() {
                        self.ui.pr_edit_revision = 0;
                        self.client.open_create_pr(&k);
                    }
                }
                Action::CreatePr => {
                    self.client.submit_create_pr();
                }
                Action::AskAgentPr => {
                    self.client.ask_agent_for_pr();
                }
                Action::PrBase(b) => self.client.set_create_pr_base(&b),
                Action::PrRefresh(k) => {
                    let now = self.now();
                    self.client.forge_refresh(&k, now);
                }
                Action::StreamReply => {
                    if let Some(k) = self.client.state.selected_thread().cloned() {
                        self.client.state.drafts.entry(k.clone()).or_default().text =
                            "Add a regression test for the last-frame drop.".into();
                        self.client.send(&k);
                        self.ui.scroll_end = true;
                    }
                }
            }
        }
    }

    fn send_composer_message(&mut self, key: &ThreadKey, now: bool) {
        if crate::btw::submit(self,key) {return;}
        if crate::planning::feedback_send(self,key) { return; }
        self.client.browser_interaction(Some(key));
        let message = self.client.draft(&DraftRef::Thread(key.clone()))
            .filter(|draft| !hird_core::compose::is_compact_command(&draft.text)
                && !self.client.state.queue_edits.contains_key(key)
                && hird_core::header::shell_mode(&self.client.state, key).is_none())
            .map(|draft| draft.text.clone());
        let sent = if now { self.client.send_now(key) } else { self.client.send(key) };
        if sent {
            self.remember_composer_message(message);
            self.ui.scroll_end = true;
        }
    }

    /// The screen woke after a long lock. Keep the notification-only
    /// subscription until Android actually starts the activity (P703).
    #[cfg(feature = "hub")]
    pub(crate) fn screen_woke(&mut self) {
        let Some(h) = &self.hub else { return };
        if h.config.remote.is_none() || h.config.bridge.is_some() { return; }
        if self.client.state.hub.attached && let Ok(link) = h.attach.lock() {
            link.screen_woke();
            return;
        }
        // A pre-sleep connect may still be waiting for the old path.
        self.check_hub_link(true);
    }

    /// The window came back into view, or the device's network changed (P618): a hub on
    /// another machine is probed if its link was quiet (after a network change, whatever it
    /// was doing), and a waiting reattach goes at once, from the first delay again.
    pub(crate) fn check_hub_link(&mut self, network_changed: bool) {
        #[cfg(feature = "hub")]
        if let Some(h) = &mut self.hub
            && h.config.is_remote()
        {
            let connecting = h.attach.lock().is_ok_and(|a| {
                a.check_link(network_changed);
                a.status() == LinkStatus::Connecting
            });
            if network_changed {
                h.network_changed_at = Some(std::time::Instant::now());
            }
            // A lost link waiting out its backoff (up to REATTACH_MAX / REATTACH_MAX_BACKGROUND)
            // attaches again at once when the network changes or the app comes back to the front.
            // While hidden and Android still reports offline, keep the offline pause intact so a
            // screen-on wake without connectivity does not fall back into periodic retries.
            if self.shell.hidden && h.network_offline && h.offline_paused {
                return;
            }
            if h.next_reattach.is_some() || h.offline_paused {
                h.offline_paused = false;
                h.reattach_delay = REATTACH_FIRST;
                h.next_reattach = Some(std::time::Instant::now());
                self.ctx.request_repaint();
            } else if network_changed && connecting && h.config.remote.is_some() {
                // An attempt in flight went out over the old network and may wait out its
                // connect timeout for nothing: start a new one. The old one ends on its own,
                // and a connection it still makes is closed unused (no hello is ever sent on it).
                h.reattach_delay = REATTACH_FIRST;
                self.start_reattach();
                self.ctx.request_repaint();
            }
        }
        let _ = network_changed;
    }

    /// A new attach to the same hub, replacing the link the client had (lost, or an attempt
    /// abandoned). Nothing in flight is re-sent: operation ids settle it after the hello.
    #[cfg(feature = "hub")]
    fn start_reattach(&mut self) {
        let Some(h) = &mut self.hub else { return };
        let link = if h.device_drafts.is_some() {
            HubAttach::start(h.config.clone(), waker(&self.ctx))
        } else {
            HubAttach::start_with_drafts(h.config.clone(), waker(&self.ctx))
        };
        self.replace_attach(link);
    }

    #[cfg(feature = "hub")]
    fn replace_attach(&mut self, mut link: HubAttach) {
        let Some(h) = &mut self.hub else { return };
        h.wake_candidate = None;
        // The same hub on this device: its Teams consent carries over (P726).
        if let Ok(old) = h.attach.lock() {
            link.inherit_consent(&old);
        }
        let attach = Arc::new(Mutex::new(link));
        self.client.rebind(Box::new(SharedAttach(attach.clone())));
        h.attach = attach;
        h.prefs_loaded = false;
        h.prefs_asked = false;
        self.browsers.reattach();
        self.preview_ui.reattach();
        self.browser_agent = Default::default();
    }

    fn remember_composer_message(&mut self, message: Option<String>) {
        use hird_core::compose::MESSAGE_HISTORY_LIMIT;

        self.ui.composer_history_walk = None;
        let Some(text) = message.filter(|text| hird_protocol::attach::history_entry(text)) else { return };
        #[cfg(feature = "hub")]
        if self.hub.is_some() {
            self.client.push_composer_history(&text);
        }
        if let Some(newer) = &mut self.ui.composer_history_loading {
            newer.insert(0, text.clone());
            newer.truncate(MESSAGE_HISTORY_LIMIT);
        }
        self.ui.composer_history = std::iter::once(text).chain(self.ui.composer_history.iter().cloned())
            .take(MESSAGE_HISTORY_LIMIT).collect::<Vec<_>>().into();
    }

    /// The phone fetches the history only when its sheet is opened.
    pub(crate) fn load_composer_history(&mut self) {
        #[cfg(feature = "hub")]
        if self.hub.as_ref().is_some_and(|h| h.config.is_remote())
            && self.client.state.hub.attached && self.ui.composer_history_loading.is_none()
        {
            self.ui.composer_history_loading = Some(Vec::new());
            self.client.load_composer_history();
        }
    }

    /// Attach to the selected saved hub (P412), detaching the current one: a new client on a
    /// new connection, as a window started on that hub would have.
    #[cfg(feature = "hub")]
    pub(crate) fn attach_selected_hub(&mut self) {
        self.attach_hub(false);
    }

    #[cfg(feature = "hub")]
    fn attach_hub(&mut self, reconnecting: bool) {
        let Some(desk) = self.desk_hubs.as_ref().filter(|d| !d.saved.needs_choice()) else { return };
        let config = desk.config();
        self.client.flush_drafts();
        self.keep_device_drafts(true);
        let (conn, backend) = if reconnecting {
            self.client.state.hub.moved = None;
            let remote = config.is_remote();
            self.client.expect_hub(config.expected_hub_id.clone());
            let (conn, backend) = hub_connection(config, &self.ctx);
            if remote {
                self.client.state.transcript_capacity = 3;
            }
            self.client.set_compact_audio(remote);
            self.client.rebind(Box::new(SharedAttach(conn.attach.clone())));
            (conn, backend)
        } else {
            self.close_thread_views();
            // The next frame can arrive before the new hub's preferences.
            self.saved_prefs.reset_theme();
            self.ui.theme = self.saved_prefs.theme;
            self.ui.themes = self.saved_prefs.themes.clone();
            self.theme_import = Default::default();
            self.applied = None;
            let (conn, client, backend) = connect_hub(config, &self.ctx);
            self.client = client;
            self.project_icons=Default::default();
            crate::project_icons::clear_textures(&self.ctx);
            self.ui.sidebar_discovery = Default::default();
            self.saved_prefs.sidebar_discovery = Default::default();
            (conn, backend)
        };
        self.hub = Some(conn);
        self.ssh = Box::new(backend);
        if reconnecting {
            self.browsers.reattach();
            self.preview_ui.reattach();
        } else {
            self.browsers.reset();
            self.preview_ui = Default::default();
        }
        self.browser_agent = Default::default();
        self.ui.composer_history_loading = None;
        self.ui.transfer_asked = false;
        self.ui.pc_update_confirm = None;
        self.ui.transfer_target = None;
        self.ui.hubs_menu = false;
    }

    #[cfg(feature = "hub")]
    pub(crate) fn hub_change_unavailable(&self) -> Option<&'static str> {
        self.local_hub_busy().or_else(|| {
            if self.desk_hubs.as_ref().is_some_and(|desk| desk.reclaiming.is_some()) {
                Some("Wait for the hub to finish moving back to this computer.")
            } else if matches!(self.updater.phase, crate::updater::Phase::StoppingHub { .. })
                || self.desk_hubs.as_ref().and_then(|desk| desk.wsl_update.as_ref()).is_some_and(|update| !update.failed())
            {
                Some("Wait for the hub to finish updating.")
            } else {
                None
            }
        })
    }

    /// **Start the hub here again** is offered: the selected hub moved away from this PC and
    /// has not answered for [`RECLAIM_AFTER`].
    #[cfg(feature = "hub")]
    pub(crate) fn reclaim_offered(&self) -> bool {
        self.desk_hubs.as_ref().is_some_and(DeskHubs::on_moved_hub)
            && self.hub.as_ref().and_then(|h| h.lost_since).is_some_and(|t| t.elapsed() >= RECLAIM_AFTER)
    }

    /// Start the hub here again: the tombstone goes, This PC's entry comes back, and the local
    /// hub is started from the data the hand-over left here. A hub in this PC's WSL is stopped
    /// first: its system service is disabled and stopped there (`wsl.exe -u root`), so the
    /// distro never starts a second hub; that waits, so it runs on a thread of its own and
    /// [`HirdApp::reclaim_upkeep`] carries on.
    #[cfg(feature = "hub")]
    fn reclaim_hub(&mut self) {
        if !self.reclaim_offered() { return }
        let Some(d) = &mut self.desk_hubs else { return };
        if d.reclaiming.is_some() { return }
        if let Some(distro) = d.moved_here.as_ref().and_then(|t| t.wsl_distro.clone()) {
            let (tx, rx) = std::sync::mpsc::channel();
            let (paths, ctx) = (d.local.paths.clone(), self.ctx.clone());
            let started = std::thread::Builder::new().name("hird-reclaim".into()).spawn(move || {
                // A keeper of an earlier build (P414) stops its hub first.
                let result = crate::wsl_service::stop_legacy_keeper(&paths).and_then(|_| crate::wsl_service::remove(&distro));
                let _ = tx.send(result);
                ctx.request_repaint();
            });
            match started {
                Ok(_) => d.reclaiming = Some(rx),
                Err(e) => self.client.state.hub.last_error = Some(format!("Could not start the hub here: {e}")),
            }
            return;
        }
        self.reclaim_finish();
    }

    /// The hub in WSL has stopped (or could not be): finish **Start the hub here again**.
    #[cfg(feature = "hub")]
    fn reclaim_upkeep(&mut self) {
        let Some(d) = &mut self.desk_hubs else { return };
        let Some(rx) = &d.reclaiming else { return };
        let result = match rx.try_recv() {
            Ok(r) => r,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Err("the reclaim stopped".into()),
        };
        d.reclaiming = None;
        match result {
            Ok(()) => self.reclaim_finish(),
            Err(e) => self.client.state.hub.last_error = Some(format!("Could not stop the hub in WSL, so it was not started here: {e}")),
        }
    }

    #[cfg(feature = "hub")]
    fn reclaim_finish(&mut self) {
        let Some(d) = &mut self.desk_hubs else { return };
        let Some(t) = d.moved_here.clone() else { return };
        if let Err(e) = hird_hub::paths::remove_moved_tombstone(&d.local.paths) {
            self.client.state.hub.last_error = Some(format!("Could not start the hub here: {e}"));
            return;
        }
        d.saved.reclaim(&t.hub_id);
        d.moved_here = None;
        self.attach_selected_hub();
    }

    /// The hello outcomes, the old hub's replacement, and the persisted choices.
    #[cfg(feature = "hub")]
    fn hub_upkeep(&mut self) {
        self.reclaim_upkeep();
        self.wsl_hub_upkeep();
        self.local_hub_upkeep();
        let reclaim = self.reclaim_line();
        let Some(h) = &mut self.hub else { return };
        if let Some(drafts) = h.attach.lock().ok().and_then(|mut a| a.take_device_drafts()) {
            self.client.keep_drafts_on_device(drafts.stored());
            h.device_drafts = Some(drafts);
            // The link can now hand the controller its queued hub/hello result.
            self.ctx.request_repaint();
        }
        if let Some(history) = self.client.take_composer_history() {
            let newer = self.ui.composer_history_loading.take().unwrap_or_default();
            if let Ok(history) = history {
                self.ui.composer_history = newer.into_iter().chain(history)
                    .take(hird_core::compose::MESSAGE_HISTORY_LIMIT).collect::<Vec<_>>().into();
                self.ui.composer_history_walk = None;
            }
        }
        let status = h.attach.lock().map_or(LinkStatus::Closed, |a| a.status());
        // A probe left unanswered a while is said, until the hub answers or the link is given
        // up (P618): the window does not look connected while its actions wait on a dead link.
        let unanswered = h.attach.lock().ok().and_then(|a| a.link_unanswered_for());
        if let Some(d) = unanswered.filter(|d| *d < CHECKING_AFTER) {
            self.ctx.request_repaint_after(CHECKING_AFTER - d);
        }
        if status == LinkStatus::Connected {
            self.client.set_link_checking(unanswered.is_some_and(|d| d >= CHECKING_AFTER));
        }
        // Give a healthy path the first second exclusively. After that a
        // second TCP path can prove itself, without shortening P700's grace
        // when the whole VPN is down. At most one attempt per wake probe.
        if status != LinkStatus::Connected || !h.attach.lock().is_ok_and(|a| a.waking()) {
            h.wake_candidate = None;
        } else if unanswered.is_some_and(|d| d >= CHECKING_AFTER)
            && let Some(address) = &h.config.remote
        {
            let candidate = h.wake_candidate.get_or_insert_with(||
                HubAttach::wake_candidate(address.clone(), waker(&self.ctx)));
            if candidate.status() == LinkStatus::Connected
                && let Some(age) = h.attach.lock().ok().and_then(|a| a.retire_for_wake())
            {
                if h.telemetry {
                    h.events.push(hird_protocol::attach::DiagnosticEvent {
                        at_ms: chrono::Utc::now().timestamp_millis(), kind: hird_protocol::attach::DiagnosticKind::Retry,
                        value: age.as_millis() as i64, detail: 1,
                    });
                }
                h.lost_since = Some(std::time::Instant::now());
                self.ui.composer_history_loading = None;
                let winner = h.wake_candidate.take().unwrap();
                self.replace_attach(winner);
                return;
            }
        }
        if let Some(d) = &mut self.desk_hubs {
            if let Some(build) = self.client.state.hub.build.as_deref() {
                d.saved.record_build(&d.saved.current().key(), build);
            }
            // The saved entry learns the hub's name and id.
            if self.client.state.hub.attached {
                d.saved.hello(self.client.state.hub.hub_id.as_deref(), self.client.state.hub.host_name.as_deref());
            }
            // The hub moved (docs/15-hub-transfer.md): the same entry takes the new address and
            // the window attaches there; the first attempts fail until the new hub listens, and
            // the normal reattach backoff carries on from there.
            if !h.moved_followed && let Some(m) = self.client.state.hub.moved.clone() {
                h.moved_followed = true;
                let was_local = d.saved.current().is_local();
                // A Tailscale client's peer may announce a local socket or bridge on the
                // hub's own host. Only its Tailscale address is usable from this window.
                use hird_protocol::attach::{LocalTransport, SshWslHop, TargetTransport, WslTransport};
                let mut native = None;
                let mut missing_jump_key = false;
                if let Some(TargetTransport::Ssh(ssh)) = &m.via
                    && let Some(jump) = &ssh.via
                {
                    let defaults = hird_hub::ssh::SshDefaults::new(&d.local.paths.data_dir, &d.local.paths.runtime_dir, None, Vec::new());
                    missing_jump_key = !defaults.has_jump_key(jump);
                    if cfg!(windows) && !missing_jump_key && d.on_moved_hub() {
                        native = match &jump.hop {
                            SshWslHop::Direct => Some(TargetTransport::Wsl(WslTransport { distro: jump.distro.clone(), user: ssh.user.clone() })),
                            SshWslHop::WslExec(w) => Some(TargetTransport::Wsl(w.clone())),
                            SshWslHop::WindowsInterop(w) if hird_hub::transfer::windows_to_wsl_path(&d.local.exe.to_string_lossy())
                                .is_some_and(|exe| exe.eq_ignore_ascii_case(&w.exe)) => Some(TargetTransport::Local(LocalTransport {})),
                            _ => None,
                        };
                    }
                }
                let via = if native.is_some() {
                    native.as_ref()
                } else if (h.config.remote.is_some() && !d.on_moved_hub()) || missing_jump_key {
                    if hubs::normalize(&m.address).is_none() {
                        self.client.state.hub.last_error = Some("The hub moved without a Tailscale address or a bridge this window can use.".into());
                        return;
                    }
                    None
                } else {
                    m.via.as_ref()
                };
                let old = d.saved.current().name();
                if d.saved.moved_current(&m.hub_id, &m.address, &m.host_name, via) {
                    let destination = d.saved.current().own_name();
                    if d.saved.current().is_local() {
                        // Back on this PC's Windows: nothing moved away from here any more.
                        d.moved_here = None;
                    } else if was_local {
                        let at_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |t| i64::try_from(t.as_millis()).unwrap_or(0));
                        // The old hub wrote its tombstone before it said so; it also says whether
                        // the hub went into this PC's WSL.
                        let written = hird_hub::paths::moved_tombstone(&d.local.paths).ok().flatten().filter(|t| t.hub_id == m.hub_id);
                        d.moved_here = Some(written.unwrap_or(hird_hub::paths::MovedTombstone { hub_id: m.hub_id, address: m.address, host_name: m.host_name, at_ms, wsl_distro: None, via: m.via }));
                    }
                    self.attach_hub(true);
                    self.client.notice(format!("Switched to {destination} after {old} moved."));
                    return;
                }
            }
            if let Some(rx) = &h.follow_probe {
                let old = d.saved.current().name();
                loop {
                    match rx.try_recv() {
                        Ok((key, hello)) if status != LinkStatus::Connected && h.lost_since.is_some()
                            && d.saved.accept_candidate(&key, &hello) =>
                        {
                            let destination = d.saved.current().own_name();
                            self.attach_hub(true);
                            self.client.notice(format!("Switched to {destination} after {old} moved."));
                            return;
                        }
                        Ok(_) => continue,
                        Err(std::sync::mpsc::TryRecvError::Empty) => break,
                        Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                            h.follow_probe = None;
                            break;
                        }
                    }
                }
            }
        }
        // A hub on another machine (the phone over Tailscale) drops whenever the phone sleeps or
        // changes network. Attach again, waiting longer after each failure, as a local window's
        // hub supervisor would; nothing that was in flight is re-sent (operation ids decide).
        if h.config.is_remote() {
            use hird_protocol::attach::DiagnosticKind;
            let previously_enabled = h.telemetry;
            if let Some(enabled) = self.client.state.hub.diagnostic_telemetry {
                h.telemetry = enabled;
                if !enabled { h.events.clear(); }
            }
            if let Ok(link) = h.attach.lock() {
                link.phone_link(h.mobile_vpn && self.client.state.hub.attached, h.telemetry, &mut h.events);
            }
            if h.events.len() > 32 { h.events.drain(..h.events.len() - 32); }
            let lost = matches!(status, LinkStatus::Closed | LinkStatus::Failed(_));
            // A refused hello (this phone is older than the hub) is final. A hub older than the
            // phone is attached again after a drop: the phone must reach it to ask for its own
            // build (`hub/update/request`), and the hub comes back as that build after one.
            let refused = matches!(self.client.state.hub.outcome, HelloOutcome::WindowOutdated { .. });
            if status == LinkStatus::Connected {
                h.next_reattach = None;
                h.network_offline = false;
                h.offline_paused = false;
                if self.client.state.hub.attached {
                    if !previously_enabled || !h.established || h.lost_since.is_some() {
                        h.record(DiagnosticKind::Attached, h.lost_since.map_or(std::time::Duration::ZERO, |i| i.elapsed()));
                    }
                    h.established = true;
                    h.reattach_delay = REATTACH_FIRST;
                    h.lost_since = None;
                }
            }
            if lost && !refused {
                h.lost_since.get_or_insert_with(std::time::Instant::now);
            }
            if let Some(since) = h.lost_since {
                let remaining = QUIET_RECONNECT.saturating_sub(since.elapsed());
                self.client.state.hub.offer_recovery = !h.established || remaining.is_zero();
                if !self.client.state.hub.offer_recovery && !self.shell.hidden {
                    self.ctx.request_repaint_after(remaining);
                }
            }
            if lost && !refused && let Some(since) = h.lost_since {
                let now = std::time::Instant::now();
                if self.shell.hidden && h.network_offline {
                    if !h.offline_paused {
                        self.client.connection_lost();
                        self.ui.composer_history_loading = None;
                        h.offline_paused = true;
                        h.next_reattach = Some(now + OFFLINE_SAFETY_REATTACH);
                        self.ctx.request_repaint_after(OFFLINE_SAFETY_REATTACH);
                    } else if let Some(at) = h.next_reattach {
                        if now >= at {
                            h.next_reattach = Some(now + OFFLINE_SAFETY_REATTACH);
                            self.ctx.request_repaint_after(OFFLINE_SAFETY_REATTACH);
                            self.start_reattach();
                            return;
                        }
                        self.ctx.request_repaint_after(at - now);
                    }
                } else {
                    if h.offline_paused {
                        h.offline_paused = false;
                        h.reattach_delay = REATTACH_FIRST;
                        h.next_reattach = Some(now);
                    }
                    if self.desk_hubs.as_ref().is_some_and(DeskHubs::on_moved_hub) && since.elapsed() < RECLAIM_AFTER {
                        // Start the hub here again is offered once it has not answered for a while.
                        self.ctx.request_repaint_after(RECLAIM_AFTER - since.elapsed());
                    }
                    if h.next_reattach.is_none() && h.follow_probe.is_none()
                        && let Some(d) = &self.desk_hubs
                    {
                        h.follow_probe = d.probe_other_hubs(&self.ctx);
                    }
                    match h.next_reattach {
                        Some(at) if now >= at => {
                            h.next_reattach = None;
                            // A radio handoff may leave Android's default VPN and transports unchanged.
                            let settling = h.network_changed_at.is_some_and(|at| at.elapsed() < NETWORK_SETTLE)
                                || (h.established && h.mobile_vpn && since.elapsed() < NETWORK_SETTLE);
                            let max_delay = if settling {
                                REATTACH_SETTLING_MAX
                            } else if self.shell.hidden && self.ui.platform == hird_core::input::Platform::Android {
                                REATTACH_MAX_BACKGROUND
                            } else {
                                REATTACH_MAX
                            };
                            h.reattach_delay = (h.reattach_delay * 2).min(max_delay);
                            self.start_reattach();
                            return;
                        }
                        Some(at) => self.ctx.request_repaint_after(at - now),
                        None => {
                            h.record(DiagnosticKind::Retry, h.reattach_delay);
                            self.client.connection_lost();
                            self.ui.composer_history_loading = None;
                            h.next_reattach = Some(now + h.reattach_delay);
                            self.ctx.request_repaint_after(h.reattach_delay);
                        }
                    }
                }
            }
        }
        if let LinkStatus::Failed(e) = &status {
            self.client.state.hub.last_error = Some(crate::attach::unreachable_line(e));
        }
        // Where the window says it cannot reach the hub, say what can be done about a moved one.
        if let Some(line) = reclaim {
            self.client.state.hub.last_error = Some(format!("{line} Settings → Hubs → Start the hub here again."));
        }
        match self.client.state.hub.outcome.clone() {
            // Keep the existing local development-build replacement. Published builds use the
            // same explicit hub update request on every route.
            HelloOutcome::HubOutdated { ref hub_build } if !h.restarted && !h.config.is_remote()
                && !hird_core::update::offers_host_update(crate::BUILD, Some(hub_build)) => {
                if !h.shutdown_sent {
                    self.client.shutdown_hub();
                    h.shutdown_sent = true;
                }
                if self.client.state.hub.shutdown_answered || status == LinkStatus::Closed {
                    // The old hub is exiting: start this build's hub and attach again.
                    let attach = Arc::new(Mutex::new(HubAttach::restart(h.config.clone(), waker(&self.ctx))));
                    h.attach = attach.clone();
                    h.restarted = true;
                    self.browsers.reattach();
                    self.preview_ui.reattach();
                    self.browser_agent = Default::default();
                    self.client.expect_hub(h.config.expected_hub_id.clone());
                    self.client.rebind(Box::new(SharedAttach(attach)));
                }
            }
            HelloOutcome::HubOutdated { hub_build } => {
                // The coordinator offers a hub update on the current attach route.
                let note = self.desk_hubs.as_ref().and_then(|d| d.wsl_note.clone());
                #[cfg(all(target_os = "linux", feature = "desktop"))]
                let note = note.or_else(|| (h.config.is_remote() && !hub_build.is_empty()).then(||
                    crate::updater::older_hub_message(&hub_build)));
                self.client.state.hub.last_error = Some(note.or_else(|| h.config.mismatch_text_for(self.desk_hubs.is_some()))
                    .unwrap_or_else(|| format!("The running hub ({hub_build}) could not be replaced by this build.")));
            }
            HelloOutcome::WindowOutdated { message } => {
                let hub_build = self.client.state.hub.build.clone();
                let message = h.config.mismatch_text_for(self.desk_hubs.is_some()).unwrap_or(message);
                #[cfg(all(target_os = "linux", feature = "desktop"))]
                let message = if self.updater.package_managed() {
                    format!("{message} {}", crate::updater::PACKAGE_MANAGED)
                } else {
                    message
                };
                // Attach to nothing: this window is older than the hub. The refused client
                // keeps the hub's build on every platform (`refused_client`).
                let c = refused_client(message, hub_build, h.config.is_remote());
                self.browsers.reset();
                self.preview_ui = Default::default();
                self.browser_agent = Default::default();
                self.client = c;
                self.hub = None;
            }
            HelloOutcome::Attached if !h.prefs_loaded => {
                // A window on the hub's machine reads the cache file; a client on another
                // machine (the phone) asks the hub for the same values.
                let stored = if h.config.is_remote() {
                    if !h.prefs_asked {
                        use hird_core::prefs::keys;
                        let keys = keys::ALL.into_iter().filter(|&key| key != keys::COMPOSER_HISTORY).collect::<Vec<_>>();
                        self.client.load_ui_state(&keys);
                        h.prefs_asked = true;
                    }
                    self.client.take_ui_state()
                } else {
                    h.attach.lock().ok().and_then(|mut a| a.take_prefs())
                };
                if let Some(stored) = stored {
                    h.prefs_loaded = true;
                    self.apply_stored_prefs(&stored);
                }
            }
            _ => {}
        }
    }

    /// Drafts go to the hub's store at a calm pace, not on every key. What the client hands
    /// out for this device's file goes there in the same frame, whatever produced it: a
    /// message accepted forgets its stored draft without any edit to flush, and that must be
    /// on disk before the app can be stopped or start again (a sent message never comes back).
    pub(crate) fn drafts_upkeep(&mut self, ctx: &egui::Context, t: f64) {
        if self.client.drafts_dirty() {
            if t - self.drafts_flushed >= 1.0 {
                self.client.flush_drafts();
                self.drafts_flushed = t;
            } else {
                ctx.request_repaint_after(std::time::Duration::from_secs_f64(1.0 - (t - self.drafts_flushed)));
            }
        }
        if self.client.device_drafts_pending() {
            self.keep_device_drafts(false);
        }
    }

    /// Drafts this device keeps (P393): what the client changed goes to the file, now when
    /// `now` (the controller is stopping), otherwise off this thread.
    pub(crate) fn keep_device_drafts(&mut self, now: bool) {
        #[cfg(feature = "hub")]
        if let Some(d) = self.hub.as_mut().and_then(|h| h.device_drafts.as_mut()) {
            let writes = self.client.take_device_drafts();
            if now { d.absorb_now(writes) } else { d.absorb(writes) }
        }
        #[cfg(not(feature = "hub"))]
        let _ = now;
    }

    /// Window-side choices stored in the hub (read from its cache file, or with
    /// `hub/uiState/get` on another machine) become this window's.
    ///
    /// A choice made here before they arrived (the user picked a theme right after connecting)
    /// wins over the stored value: it is kept, and [`Self::persist_prefs`] sends it next.
    pub(crate) fn apply_stored_prefs(&mut self, stored: &[(String, serde_json::Value)]) {
        use hird_core::prefs::keys::{COMPOSER_HISTORY, THEME};

        let mut local = self.ui.prefs();
        local.diff_side_by_side = self.browsers.side_by_side;
        let made_here: Vec<&str> = local
            .changed(&self.saved_prefs)
            .into_iter()
            .filter(|&k| k != COMPOSER_HISTORY)
            .collect();
        let picked_builtin = local.theme != ThemeChoice::Custom && local.themes == self.saved_prefs.themes;
        let mut p = local.clone();
        // A missing theme key leaves the saved baseline, including the defaults on a new hub.
        p.theme = self.saved_prefs.theme;
        p.themes = self.saved_prefs.themes.clone();
        for (k, v) in stored {
            p.load(k, v);
        }
        self.saved_prefs = p.clone();
        for k in made_here {
            if k == THEME && picked_builtin {
                // The user changed modes, so keep the destination's catalog.
                p.theme = local.theme;
            } else {
                p.load(k, &local.value(k));
            }
        }
        self.ui.load_prefs(&p);
        self.browsers.side_by_side = p.diff_side_by_side;
        self.applied = None;
    }

    /// Send changed window-side choices to the hub (attached only; the demo keeps them in
    /// memory).
    pub(crate) fn persist_prefs(&mut self) {
        if self.startup_stale() { return; }
        let mut now = self.ui.prefs();
        now.diff_side_by_side = self.browsers.side_by_side;
        if now == self.saved_prefs {
            return;
        }
        #[cfg(feature = "hub")]
        if let Some(h) = &mut self.hub {
            // Until the hub's stored choices arrive, a change here stays pending: it is not
            // folded into `saved_prefs`, so `apply_stored_prefs` keeps it over the stored value
            // and it is sent once they are in.
            if !h.prefs_loaded {
                return;
            }
            if now.grouping == self.saved_prefs.grouping && now.ordering == self.saved_prefs.ordering {
                h.startup.changed();
            } else {
                h.startup.ordering_changed();
            }
            for k in now.changed(&self.saved_prefs) {
                if k != hird_core::prefs::keys::COMPOSER_HISTORY {
                    self.client.set_ui_state(k, &now.value(k));
                }
            }
        }
        self.saved_prefs = now;
    }

    pub(crate) fn palette_for(&self, ctx: &egui::Context) -> Palette {
        let dark = match self.ui.theme {
            ThemeChoice::Custom => return self.ui.themes.current().map(Palette::custom).unwrap_or(Palette::DARK),
            ThemeChoice::Dark => true,
            ThemeChoice::Light => false,
            ThemeChoice::System => ctx.system_theme().is_none_or(|t| t == egui::Theme::Dark),
        };
        if dark { Palette::DARK } else { Palette::LIGHT }
    }

    /// The composer of what is open, when it takes attachments: a thread this window may act
    /// on, or a new-thread draft.
    pub(crate) fn composer_speed(&self, draft: &DraftRef) -> Option<FastToggle> {
        if self.open_composer().as_ref() != Some(draft) {
            return None;
        }
        match draft {
            DraftRef::Thread(key) => match controls::thread_row(&self.client.state, key) {
                ControlRowView::Row(row) => row.fast,
                ControlRowView::Hidden => None,
            },
            DraftRef::New(id) => controls::draft_row_of(&self.client.state, *id, self.now()).and_then(|row| row.fast),
        }
    }

    pub(crate) fn open_composer(&self) -> Option<DraftRef> {
        if self.ui.sidebar_tab == hird_core::schedules::SidebarTab::Desktops
            && (!self.ui.desktop.chat_shown || self.client.desktops.thread().is_none()
                || (self.client.desktops.keyboard && self.ui.platform != hird_core::input::Platform::Android))
        {
            return None;
        }
        match &self.client.state.selection {
            hird_core::state::Selection::Thread(k) if self.client.state.may_act(k) && !self.ui.settings => Some(DraftRef::Thread(k.clone())),
            hird_core::state::Selection::NewThread(id) if !self.ui.settings => Some(DraftRef::New(*id)),
            _ => None,
        }
    }

    /// Ctrl+V: the clipboard is read off the UI thread. Into the open composer (focused, or
    /// nothing focused) a copied file list or a bitmap becomes chips; into any other field only
    /// text is pasted.
    pub(crate) fn paste(&mut self, ctx: &egui::Context) {
        let focused = ctx.memory(|m| m.focused());
        // Under a dialog nothing is attached to the composer: text goes to the focused field.
        let into = self.open_composer().filter(|d| !crate::ux_dialog::any_open(ctx) && self.requested_dialogs().is_empty() && (focused.is_none() || focused == Some(crate::composer::composer_id(d))));
        let target = self.paste_owner(ctx);
        self.paste_into(into, Some(target));
    }

    /// Inserts `text` into draft `d` over the selection its composer holds (the caret if
    /// none; the end if the composer was never drawn), and puts the caret after it.
    pub(crate) fn insert_into_draft(&mut self, d: &DraftRef, text: &str, selection: Option<(usize, usize)>) {
        let id = crate::composer::composer_id(d);
        let mut state = egui::TextEdit::load_state(&self.ctx, id).unwrap_or_default();
        let before = self.client.draft(d).map(|x| x.text.clone()).unwrap_or_default();
        let len = before.chars().count();
        // The selection when the paste was asked for (a later click may have collapsed the
        // composer's), else the composer's own, else the end.
        let current = state.cursor.char_range().map(|r| {
            let (a, b): (usize, usize) = (r.primary.index.into(), r.secondary.index.into());
            (a.min(b), a.max(b))
        });
        let (start, end) = selection.or(current).map_or((len, len), |(a, b)| (a.min(len), b.min(len)));
        if let Some(caret) = self.client.replace_in_draft(d, start, end, text) {
            // One undoable edit: Undo returns exactly the draft and selection before it.
            let was = if start == end {
                egui::text::CCursorRange::one(egui::text::CCursor::new(start))
            } else {
                egui::text::CCursorRange::two(egui::text::CCursor::new(start), egui::text::CCursor::new(end))
            };
            let mut undoer = state.undoer();
            undoer.add_undo(&(was, before));
            state.set_undoer(undoer);
            state.cursor.set_char_range(Some(egui::text::CCursorRange::one(egui::text::CCursor::new(caret))));
            state.store(&self.ctx, id);
            self.client.draft_changed(d);
            self.ctx.request_repaint();
        }
    }

    /// Who holds the keyboard now, as a paste destination: the focused widget and the dialog
    /// that owns the window.
    pub(crate) fn paste_owner(&self, ctx: &egui::Context) -> crate::files::PasteTarget {
        let focus = ctx.memory(|m| m.focused());
        // The composer's selection, if the composer holds the keyboard.
        let selection = self.open_composer().filter(|d| focus == Some(crate::composer::composer_id(d))).and_then(|d| {
            egui::TextEdit::load_state(ctx, crate::composer::composer_id(&d)).and_then(|s| s.cursor.char_range()).map(|r| {
                let (a, b): (usize, usize) = (r.primary.index.into(), r.secondary.index.into());
                (a.min(b), a.max(b))
            })
        });
        crate::files::PasteTarget { focus, dialog: crate::ux_dialog::top_open(ctx), selection }
    }

    /// Request a clipboard read for a known draft, independent of widget focus.
    pub(crate) fn paste_into(&mut self, into: Option<DraftRef>, target: Option<crate::files::PasteTarget>) {
        use chrono::{Datelike as _, Timelike as _};
        let now = chrono::Local::now();
        self.files.paste(into, target, (now.year(), now.month(), now.day(), now.hour(), now.minute()));
    }

    /// Apply what the file workers finished. Returns whether anything arrived.
    fn dialog_file_pending(&self, key: &hird_core::dialogs::FileKey) -> bool {
        let pending = |r: &hird_protocol::RequestItem| {
            r.request_id == key.1 && r.state == hird_protocol::RequestState::Pending &&
                hird_core::dialogs::of(r).is_some_and(|d| hird_protocol::dialog_tree::nodes(&d.layout).iter().any(|n|
                    matches!(n, hird_protocol::DialogNode::FileInput(i) if i.id == key.2 && i.disabled != Some(true))))
        };
        self.client.state.inbox.request(&key.0, &key.1).is_some_and(|r| pending(&r)) ||
            self.client.state.transcripts.iter().filter(|(k, _)| k.target == key.0 && self.client.state.may_answer(k)).any(|(_, t)|
                t.items().iter().any(|i| matches!(&i.body, hird_protocol::ItemBody::Request(r) if pending(r))))
    }

    fn pick_dialog_file(&mut self, key: hird_core::dialogs::FileKey) {
        if self.dialog_picker.is_some() || !self.dialog_file_pending(&key) { return; }
        let pick = crate::platform::file_picker(Some("Choose a file for the dialog"), None);
        let local_hub = self.hub_reads_paths();
        let (tx, rx) = std::sync::mpsc::channel();
        self.dialog_picker = Some((key, rx));
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let result = (|| {
                let Some(path) = pick() else { return Ok(None) };
                let name = path.file_name().ok_or("Choose a regular file")?.to_string_lossy().into_owned();
                if local_hub {
                    return Ok(Some((name, Some(path.to_string_lossy().into_owned()), None)));
                }
                use std::io::Read as _;
                use base64::Engine as _;
                // Android's native picker returns an app-cache copy of a content URI.
                // Delete that copy after encoding, including on errors. Desktop paths
                // are the user's originals and must never be deleted.
                #[cfg(target_os = "android")]
                let _temporary = tempfile::TempPath::from_path(path.clone());
                let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
                if !file.metadata().map_err(|e| e.to_string())?.is_file() { return Err("Choose a regular file".into()); }
                let mut bytes = Vec::new();
                file.take(64 * 1024 * 1024 + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
                if bytes.len() > 64 * 1024 * 1024 { return Err("Files on this device are limited to 64 MiB".into()); }
                let chunks = bytes.chunks(hird_core::attachments::BLOB_CHUNK_MAX).map(|c| base64::engine::general_purpose::STANDARD.encode(c)).collect();
                Ok(Some((name, None, Some((bytes.len() as u64, chunks)))))
            })();
            let _ = tx.send(result);
            ctx.request_repaint();
        });
    }

    fn pump_dialog_picker(&mut self) -> bool {
        let Some((_, rx)) = &self.dialog_picker else { return false };
        let result = match rx.try_recv() {
            Ok(result) => result,
            Err(std::sync::mpsc::TryRecvError::Empty) => return false,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Err("File picker closed unexpectedly.".into()),
        };
        let (key, _) = self.dialog_picker.take().unwrap();
        if self.dialog_file_pending(&key) {
            match result {
                Ok(Some((name, path, bytes))) => self.client.select_dialog_file(key, name, path, bytes),
                Ok(None) => {},
                Err(error) => {
                    self.client.clear_dialog_file(&key);
                    self.client.state.dialog_files.insert(key, hird_core::dialogs::SelectedFile { attempt: 0, name: "File".into(), handle: None, blob_id: None, upload_id: None, error: Some(error) });
                }
            }
        }
        true
    }

    fn pump_files(&mut self) -> bool {
        use crate::files::{Clip, Outcome};
        let picker_changed = self.pump_dialog_picker();
        let outcomes = self.files.poll();
        let any = picker_changed || !outcomes.is_empty();
        for o in outcomes {
            match o {
                Outcome::Picked(d, paths) => {
                    self.files.picking = false;
                    if let Some(paths) = paths {
                        let paths: Vec<String> = paths.iter().map(|p| p.to_string_lossy().into_owned()).collect();
                        self.attach_paths(&d, paths);
                    }
                }
                Outcome::Pasted(into, target, clip) => match (into, clip) {
                    (Some(d), Clip::Files(paths)) => self.attach_paths(&d, paths),
                    (Some(_), Clip::Image(enc)) => self.attach_encoded(enc),
                    (Some(d), Clip::Text(text)) if hird_core::attachments::is_large_paste(&text) => {
                        self.files.large_paste = Some(crate::files::LargePaste { draft: d, text, target });
                    }
                    (_, Clip::Text(text)) => self.files.paste_events.push((target, egui::Event::Paste(text))),
                    (_, Clip::Refused(why)) => self.files.notice = Some(hird_core::client::notice_sentence(&why)),
                    // The worker could not read the clipboard (a Wayland compositor without
                    // the data-control protocol and no XWayland): egui's own paste, which
                    // reads text through the window's connection, still works.
                    (_, Clip::Nothing) => {
                        self.ui.os_pastes.push_back(target);
                        self.ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaste);
                    }
                    // Files and bitmaps are read only for a composer.
                    (None, Clip::Files(_) | Clip::Image(_)) => {}
                },
                Outcome::Encoded(enc) => self.attach_encoded(enc),
                Outcome::Thumb(k, img) => self.files.set_thumb(k, img),
                Outcome::Notice(n) => self.files.notice = Some(hird_core::client::notice_sentence(&n)),
            }
        }
        any
    }

    /// Files by path: the hub reads them itself when it runs on this machine; otherwise
    /// (`hub_reads_paths`) they are read here and sent by their bytes.
    fn attach_paths(&mut self, d: &DraftRef, paths: Vec<String>) {
        if self.hub_reads_paths() {
            self.client.attach_files(d, &paths);
        } else {
            self.files.attach_local(d, paths);
        }
    }

    /// The hub's machine when it is another one (the Android client): what "this computer"
    /// means to it.
    pub(crate) fn hub_machine(&self) -> Option<String> {
        #[cfg(feature = "hub")]
        return self.hub.as_ref()?.config.remote.as_deref().map(|a| crate::attach::machine_name(a).to_owned());
        #[cfg(not(feature = "hub"))]
        None
    }

    /// Whether a path picked here names a file the hub can read: not on Android (a build
    /// without the desktop, its files on the phone), nor with a hub on another machine.
    fn hub_reads_paths(&self) -> bool {
        #[cfg(feature = "hub")]
        if self.hub.as_ref().is_some_and(|h| h.config.is_remote()) {
            return false;
        }
        cfg!(feature = "desktop")
    }

    fn attach_encoded(&mut self, enc: crate::files::Encoded) {
        let id = self.client.attach_bytes(&enc.draft, &enc.name, Some(&enc.media_type), enc.size, enc.chunks);
        if let (Some(id), Some(t)) = (id, enc.thumb) {
            self.files.set_thumb(crate::files::ThumbKey::Chip(enc.draft, id), Some(t));
        }
    }

    /// The keyboard: one dispatcher, through the command table (D131).
    /// The window's shortcuts take their keys (they act at the pass's end: `run_shortcuts`).
    pub(crate) fn keyboard(&mut self, ctx: &egui::Context) {
        if !crate::ux_dialog::any_open(ctx) && crate::sidebar::drawer_keys(self, ctx) {
            return;
        }
        crate::preview_ui::switch_keys(self, ctx);
        if !self.preview_ui.page_focus.is_some_and(|id| ctx.memory(|m| m.has_focus(id))) {
            crate::commander::dispatch(self, ctx);
        }
    }
}

impl HirdApp {
    pub(crate) fn tick_running_commands(&mut self, ctx: &egui::Context, key: &ThreadKey) {
        if !self.ui.commands_expanded {
            return;
        }
        let now = self.now();
        self.client.refresh_command_log(key, now);
        if !hird_core::running_commands::rows(&self.client.state, key).is_empty() {
            ctx.request_repaint_after(std::time::Duration::from_secs(1));
        }
    }

    /// **Import font…**: attached to a hub, the hub keeps the font for every client (P445).
    pub(crate) fn import_font(&mut self, role: crate::fonts::Role) {
        let hub = self.client.state.hub.attached;
        self.fonts.import(role, hub, &self.ctx);
    }

    /// Imports through the hub (P445): each outcome goes to the font or theme import it ends,
    /// and fonts the hub keeps are copied here.
    pub(crate) fn imports_upkeep(&mut self) {
        self.fonts.hub_upkeep(&mut self.client);
        for outcome in self.client.take_import_outcomes() {
            if let Some(outcome) = self.fonts.import_outcome(outcome) {
                self.theme_import_outcome(outcome);
            }
        }
        let changes = self.client.take_ui_state_changes();
        if !changes.is_empty() {
            self.apply_stored_prefs(&changes);
        }
    }

    /// The coordinator's offer for this window and every saved hub.
    pub(crate) fn update_offers(&self) -> hird_core::update::UpdateOffers {
        use hird_core::update::{HubBuild, ReleaseCheck, coordinate};
        let hub = &self.client.state.hub;
        let latest = match &self.updater.check {
            ReleaseCheck::Latest { version, build } => Some(format!("{version}+{build}")),
            _ => None,
        };
        #[cfg(feature = "hub")]
        if let Some(d) = &self.desk_hubs {
            let hubs = d.saved.hubs.iter().enumerate().map(|(i, saved)| HubBuild {
                id: saved.key(),
                name: Some(saved.name()),
                build: if i == d.saved.selected { hub.build.clone().or_else(|| saved.build.clone()) } else { saved.build.clone() },
            });
            return coordinate(self.client.build(), hubs, latest.as_deref());
        }
        let tracked = self.hub_address().is_some() || hub.build.is_some();
        let hubs = tracked.then(|| HubBuild {
            id: hub.hub_id.clone().or_else(|| self.hub_address().map(str::to_owned)).unwrap_or_else(|| "local".into()),
            name: hub.host_name.clone(),
            build: hub.build.clone(),
        });
        coordinate(self.client.build(), hubs, latest.as_deref())
    }

    pub(crate) fn upkeep(&mut self, ctx: &egui::Context) {
        // Apply everything that arrived since the last frame: a burst of events becomes one
        // repaint. Arrivals from a real hub wake the window through the link's waker.
        self.updater.poll();
        // A window hidden in the tray (or an Android app out of sight) is in the background
        // for the hub: it sends only what notifications need (P619).
        self.client.set_background(self.shell.hidden);
        #[cfg(feature = "hub")]
        if let Some(h) = &self.hub
            && let Ok(a) = h.attach.lock()
        {
            a.set_background(self.shell.hidden);
        }
        let arrived = self.pump_demo();
        crate::btw::upkeep(self,ctx.input(|i|i.focused));
        crate::planning::upkeep(self, ctx.input(|i| i.focused));
        if let Some(at) = self.client.history_prefetch_deadline() {
            ctx.request_repaint_after(at.saturating_duration_since(std::time::Instant::now()));
        }
        if let Some(open) = self.client.notification_open.pop_front() {
            if !self.client.notification_open.is_empty() { ctx.request_repaint(); }
            let (loc, item) = (open.location, open.item_id);
            if loc.is_inbox() {
                // A dialog without a thread: shown over the shell (P418).
                self.ui.inbox_dialog = Some((loc.target, loc.request_id));
            } else {
            let worker = ThreadKey::new(loc.target, loc.thread_id);
            if loc.request_id.as_str().is_empty() {
                // A thread with no request ("Tell me when it finishes", P629): open it.
                self.open(&worker, None);
                self.client.browser_interaction(Some(&worker));
                if !self.browsers.chat_visible(&worker) { self.browsers.select_chat(&worker); }
            } else {
            let copy = self.client.state.selected_thread().and_then(|ancestor| {
                hird_core::copies::copies(&self.client.state, ancestor).into_iter()
                    .find(|copy| copy.open && copy.worker == worker && copy.request == loc.request_id)
                    .map(|copy| (ancestor.clone(), copy.id()))
            });
            let (key, focus) = if let Some(copy) = copy {
                // Copy ids exist only in the renderer. The worker owns the journal item.
                self.ui.settings = false;
                self.ui.restore = None;
                copy
            } else {
                self.open(&worker, Some(item.clone()));
                (worker, item)
            };
            self.client.browser_interaction(Some(&key));
            self.ui.focus_wake = None;
            self.ui.scroll_to = Some(focus.clone());
            self.ui.focus_card = Some(focus);
            if !self.browsers.chat_visible(&key) { self.browsers.select_chat(&key); }
            }
            }
            self.shell.hidden = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
        #[cfg(feature = "hub")]
        {
            let showing_saved_shell = self.startup_frame_pending();
            self.hub_upkeep();
            self.startup_upkeep();
            if showing_saved_shell && !self.startup_frame_pending() { self.startup_handoff(); }
        }
        #[cfg(feature = "hub")]
        if let Some(desk) = &mut self.desk_hubs {
            desk.poll_saved_builds(ctx);
        }
        let offers = self.update_offers();
        let hub_build = offers.ui.as_ref().filter(|ui| ui.source == hird_core::update::UpdateSource::Hub).map(|ui| ui.build.as_str());
        let allow_latest = offers.hubs.iter().all(|h| h.relation == hird_core::update::BuildRelation::Equal);
        self.updater.follow_hub(hub_build, allow_latest);
        #[cfg(feature = "hub")]
        self.transfer_upkeep();
        #[cfg(feature = "hub")]
        let themes_ready = self.hub.as_ref().is_none_or(|h| h.prefs_loaded);
        #[cfg(not(feature = "hub"))]
        let themes_ready = true;
        if themes_ready { self.theme_upkeep(); }
        self.troubleshoot.pump(&mut self.client, ctx);
        self.catalog_settings.upkeep(&mut self.client, ctx);
        #[cfg(feature = "desktop")]
        crate::desktop_call::upkeep(self);
        crate::voice::upkeep(self);
        crate::voice_call::upkeep(self);
        #[cfg(feature = "hub")]
        if let Some(h) = &self.hub {
            self.client.ssh_zone = self.zone;
            crate::ssh_hub::SshBridge::exchange(&h.ssh, &mut self.client);
        }
        if self.ui.settings || self.ui.fonts != Default::default() {
            self.fonts.start(ctx);
        }
        self.imports_upkeep();
        if self.fonts.pump(&mut self.ui.fonts, ctx) {
            self.md.clear();
            self.ui.heights.clear();
        }
        let ssh_changed = self.ui.set.pump_ssh(self.ssh.as_mut());
        let t = ctx.input(|i| i.time);
        let files_changed = self.pump_files();
        self.artifacts.pump(ctx, &mut self.client, &mut self.browsers);
        self.images.pump(&mut self.client);
        self.drafts_upkeep(ctx, t);
        // The offset changes with daylight saving: look again once a minute (only when a
        // frame happens anyway).
        if let Some(zone) = self.client.state.hub.effective_time_zone.as_deref().and_then(hird_core::time::Zone::named) {
            self.zone = zone;
        } else if t - self.zone_checked > 60.0 || self.zone_checked == 0.0 {
            self.zone = host_zone();
            self.zone_checked = t.max(f64::MIN_POSITIVE);
        }
        // A timed mute ends by itself: one repaint when the nearest one is due, so the row
        // comes back on time without repainting meanwhile.
        let now = self.now();
        if let Some(at) = self.client.state.next_unmute(now) {
            ctx.request_repaint_after(crate::display::timer_delay(ctx, std::time::Duration::from_secs(u64::try_from(at - now).unwrap_or(0))));
        }
        if let Some(h) = &self.demo
            && h.busy()
            && self.shots.is_none()
        {
            if t - self.last_tick >= 0.035 {
                self.last_tick = t;
                let _ticked = h.tick();
                #[cfg(all(windows, feature = "renderer-benchmark"))]
                if _ticked {
                    crate::renderer_benchmark::tick();
                }
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(35));
        }
        if arrived || ssh_changed || files_changed {
            ctx.request_repaint();
        }
        // The tray (D127): show and quit requests, close-to-tray, the needs-you badge. This
        // runs while the window is hidden too (eframe calls only `logic` then).
        let state = &self.client.state;
        let desktop_needs = self.client.desktops.needs().count();
        self.shell.upkeep(ctx, self.ui.tray_on_close, || {
            let map = AttentionMap::compute(state);
            hird_core::sidebar::needs_you(state, &map, now).len() + desktop_needs
        });
    }
}

#[cfg(feature = "desktop")]
impl eframe::App for HirdApp {
    fn on_root_present(&mut self) {
        if self.display.in_use.renderer == hird_core::display::Renderer::Mesa {
            #[cfg(all(windows, feature = "renderer-benchmark"))]
            crate::renderer_benchmark::root_present();
            self.display.first_frame();
        }
    }

    /// Ctrl+C and Ctrl+X become egui's copy and cut again (the clipboard shortcuts are off so
    /// that Ctrl+V reaches the window as a key), and text read from the clipboard by a worker
    /// is pasted into the focused field.
    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw: &mut egui::RawInput) {
        if self.shots.is_none() && !self.shell.hidden && raw.focused && raw.events.iter().any(|e| matches!(e,
            egui::Event::Key { pressed: true, .. } | egui::Event::PointerButton { pressed: true, .. } |
            egui::Event::PointerMoved(_) | egui::Event::MouseWheel { .. } | egui::Event::Text(_) |
            egui::Event::WindowFocused(true) | egui::Event::AccessKitActionRequest(_))) {
            self.client.report_user_activity();
        }
        #[cfg(all(windows, feature = "renderer-benchmark"))]
        crate::renderer_benchmark::input(self, _ctx, raw);
        if !self.client.desktops.keyboard {
            for e in &mut raw.events {
                if let egui::Event::Key { key, pressed: true, modifiers, .. } = e {
                    let copy = (modifiers.command_only() && *key == Key::C) || *key == Key::Copy || (cfg!(windows) && modifiers.ctrl && *key == Key::Insert);
                    let cut = (modifiers.command_only() && *key == Key::X) || *key == Key::Cut || (cfg!(windows) && modifiers.shift && *key == Key::Delete);
                    if copy {
                        *e = egui::Event::Copy;
                    } else if cut {
                        *e = egui::Event::Cut;
                    }
                }
            }
        }
        // The OS's answers to the RequestPastes the window sent, each paired with the destination
        // queued then (validated where it is delivered: `input_queue`).
        let os = &mut self.ui.os_pastes;
        let mut tagged: Vec<(egui::Event, Option<crate::files::PasteTarget>)> =
            std::mem::take(&mut raw.events).into_iter().map(|e| {
                let target = if matches!(e, egui::Event::Paste(_)) { os.pop_front().flatten() } else { None };
                (e, target)
            }).collect();
        // The workers' replies go first — before any click of this frame moves the focus —
        // each with the destination that asked.
        let mut replies: Vec<(egui::Event, Option<crate::files::PasteTarget>)> = std::mem::take(&mut self.files.paste_events).into_iter().map(|(t, e)| (e, t)).collect();
        replies.append(&mut tagged);
        if let Some(at) = self.ui.shot_pointer.filter(|_| self.shots.is_some()) {
            replies.push((egui::Event::PointerMoved(at), None));
        }
        // Into the window's queue, in order, stamped with when they were captured; the queue's
        // plugin hands egui one segment a pass (`input_queue`).
        let focus = _ctx.memory(|m| m.focused());
        // What the user saw when making this batch: the opening the frame last returned for
        // display painted on top — not the app's state, which may already have closed it in a
        // pass whose result was never shown.
        let queue = crate::input_queue::on(_ctx);
        let mut queue = queue.lock().expect("the input queue");
        let opening = queue.presented();
        queue.push(replies, raw.time, focus, raw.screen_rect, opening.as_ref());
        raw.events.clear();
    }

    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        if self.shots.is_none() {
            crate::window_host::fit(ctx, frame);
        }
        self.client.enable_opening_history();
        self.upkeep(ctx);
        #[cfg(feature="hub")]
        self.project_icons.set_local_cache(self.hub.as_ref().filter(|h|!h.config.is_remote()).map(|h|h.config.paths.data_dir.join("cache.sqlite")));
        crate::project_icons::queue_menu_icons(ctx,self);
        if self.project_icons.tick(&mut self.client) { ctx.request_repaint(); }
        if self.project_icons.worker_pending() { ctx.request_repaint_after(std::time::Duration::from_millis(16)); }
        if let Some(at)=self.project_icons.preview.as_ref().and_then(|p|p.expires_at).filter(|at|*at>std::time::Instant::now()) {
            ctx.request_repaint_after(at.saturating_duration_since(std::time::Instant::now()));
        }
        let hidden = self.shell.hidden || ctx.input(|i| i.viewport().minimized == Some(true));
        if hidden {
            crate::desktop_ui::suspend(self);
        }
        if hidden || !ctx.input(|i| i.focused) {
            self.client.desktop_release();
            self.client.set_visible_requests(Vec::new());
        }
        let repaint = ctx.clone();
        let file_repaint = ctx.clone();
        self.browsers.set_file_wake(move || file_repaint.request_repaint());
        self.browsers.check_runtime(move || repaint.request_repaint());
        self.browsers.poll_runtime();
        let visible = self.client.state.selected_thread().filter(|_| self.ui.sidebar_tab != hird_core::schedules::SidebarTab::Desktops && !self.ui.settings && !self.shell.hidden && ctx.input(|i| i.viewport().visible() != Some(false))).cloned();
        if let Some(delay) = self.browsers.tick(&mut self.client, visible.as_ref(), std::time::Instant::now()) {
            ctx.request_repaint_after(delay);
        }
        self.preview_ui.sync(&self.browsers, visible.as_ref());
        crate::dashboard_ui::upkeep(self, ctx, visible.as_ref());
        crate::preview_ui::target::upkeep(self, visible.as_ref());
        // Agent browser calls (docs/11-preview.md#agents), on the calling thread's tabs.
        #[cfg(feature = "preview")]
        {
            self.preview_ui.pump(&mut self.browsers, &mut self.client, visible.as_ref(), ctx);
            if let Some(wait) = self.browsers.browser_retry(std::time::Instant::now()) { ctx.request_repaint_after(wait); }
        }
        #[cfg(feature = "preview")]
        let next = self.browser_agent.step(&mut self.client, &mut self.browsers, &mut self.preview_ui, std::time::Instant::now());
        #[cfg(not(feature = "preview"))]
        let next = self.browser_agent.step_view(&mut self.client, &mut self.browsers, std::time::Instant::now());
        if let Some(delay) = next {
            ctx.request_repaint_after(delay);
        }
    }

    #[cfg(feature = "glow")]
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.close_thread_views();
    }

    #[cfg(not(feature = "glow"))]
    fn on_exit(&mut self) {
        self.close_thread_views();
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let started = std::time::Instant::now();
        self.ui.history_viewport_drawn = None;
        self.ui.history_page_action = None;
        self.with_startup(|app| {
            app.paint_window(ui);
            app.finish_history_pass(ui.ctx());
        });
        self.apply_deferred_hub_recovery();

        if let Some(key) = ui.ctx().data_mut(|data| data.remove_temp::<Option<ThreadKey>>(egui::Id::unique("startup-preview")).flatten()) {
            self.preview_startup_thread(&key);
        }
        self.save_startup(false);
        self.client.observe_frame(started.elapsed());
    }
}

impl HirdApp {
    pub(crate) fn finish_history_pass(&mut self, ctx: &egui::Context) {
        let viewport = self.ui.history_viewport_drawn.take();
        let page = self.ui.history_page_action.take();
        if ctx.will_discard() { return; }
        // Near-edge paging observes the gate from before this pass. Acknowledging the
        // opening schedules another frame for the next page.
        if let Some(page) = page {
            self.apply(vec![page]);
        }
        if let Some(key) = viewport && self.client.history_viewport_ready(&key) {
            ctx.request_repaint();
        }
    }

    pub(crate) fn paint_window(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        // A cancelled drag has no drop. Also retire a release missed while the
        // sidebar was hidden, before another press can inherit the rows.
        if self.ui.drag.as_ref().is_some_and(|drag| drag.force_over.is_none())
            && ctx.dragged_id().is_none() && !ctx.input(|i| i.pointer.primary_released())
        {
            self.ui.drag = None;
        }
        crate::icons::set_spinner_window_hidden(&ctx, self.shell.hidden || self.startup_stale());
        let p = self.palette_for(&ctx);
        if self.applied != Some(p) {
            ctx.set_theme(if p.dark { egui::Theme::Dark } else { egui::Theme::Light });
            theme::apply(&ctx, &p);
            self.applied = Some(p);
        }
        if self.shots.is_none() {
            let zoom = self.ui.font_size / theme::size::UI;
            if (ctx.zoom_factor() - zoom).abs() > 0.001 {
                ctx.set_zoom_factor(zoom);
            }
        }
        self.p = p;
        // The renderer reached a frame: it did not crash the start (D128).
        if self.display.in_use.renderer != hird_core::display::Renderer::Mesa {
            self.display.first_frame();
        }
        // A few frames in, once the window and its clipboard are up.
        if ctx.cumulative_frame_nr() > 5
            && let Some(text) = self.debug_copy.take()
        {
            eprintln!("HIRD_DEBUG_COPY: copying {} characters", text.chars().count());
            ctx.copy_text(text);
        }
        if let Some(mut shots) = self.shots.take() {
            let done = shots.step(self, &ctx);
            if done {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            } else {
                self.shots = Some(shots);
            }
        }
        // Screenshot collection above reads the completed frame. The painters below
        // publish this frame's anchors afresh, including when a panel has scrolled away.
        crate::anchors::clear(&ctx);
        crate::timeline::clear_wheel_area(&ctx);
        if let Some(page) = self.ui.ux_sheet.as_deref().and_then(hird_core::design::sheet::page) {
            crate::ux_sheet::show(ui, &p, ui.max_rect().min, &page);
            return;
        }
        let window = match self.ui.layout_size {
            Some(sz) => egui::Rect::from_min_size(ui.max_rect().min, sz),
            None => ui.max_rect(),
        };
        if self.surface() == Surface::Shell {
            crate::sidebar::fit_drawer(self, &ctx, window.width());
        }
        crate::preview_ui::fit_window(&ctx, self, window.width());
        crate::desktop_ui::prepare(self, &ctx);
        // The keyboard gate: while a dialog is open, nothing but the dialog gets the keyboard.
        crate::ux_dialog::hold_keys(&ctx, &self.requested_dialogs());
        crate::ux_side::note_input(&ctx);
        let mut actions = Vec::new();
        // The Ultrafast consent is on the dialog host, which owns its keys.
        if !self.startup_input_blocked() && !self.images.is_open() {
            if !self.client.desktops.keyboard {
                self.keyboard(&ctx);
                self.run_shortcuts(&ctx, &mut actions);
            }
            crate::preview_ui::fit_window(&ctx, self, window.width());
            // A shortcut may have brought a dialog on screen (a terminal panel whose paste is
            // pending): from here the rest of the input is that dialog's.
            crate::ux_dialog::hold_keys(&ctx, &self.requested_dialogs());
        }
        let map = crate::sidebar_cache::attention(self);
        let now = self.now();
        // The window's own title strip (D104): the strip's empty part drags the window; the
        // content's widgets in it come later and win; the buttons are drawn last, on top.

        #[cfg(all(target_os = "linux", feature = "desktop", feature = "hub"))]
        if !self.startup_stale() { self.poll_local_update(); }
        let update_caption = self.updater.caption();
        let caption = crate::titlebar::layout(window, self, update_caption.is_some());
        let desktop_full = self.ui.desktop.layout.full;
        if !desktop_full { crate::titlebar::drag_area(ui, window, &caption); }
        let surface = self.surface();
        let rest = egui::Rect::from_min_max(egui::pos2(window.left(), (window.top() + caption.height).min(window.bottom())), window.max);
        let mut card_update = None;
        let previewing = if surface == Surface::ChooseHub {
            ui.painter().rect_filled(window, 0.0, p.bg);
            #[cfg(feature = "hub")]
            ui.scope_builder(egui::UiBuilder::new().max_rect(rest), |ui| crate::first_run::choose_hub(ui, self, &mut actions));
            false
        } else if surface == Surface::HubRecovery {
            ui.painter().rect_filled(window, 0.0, p.bg);
            #[cfg(feature = "hub")]
            ui.scope_builder(egui::UiBuilder::new().max_rect(rest), |ui| crate::first_run::recover_hub(ui, self, &mut actions));
            false
        } else if surface == Surface::Outdated {
            ui.painter().rect_filled(window, 0.0, p.bg);
            let message = match &self.client.state.hub.outcome {
                HelloOutcome::WindowOutdated { message } => message.clone(),
                _ => self.client.state.hub.last_error.clone().unwrap_or_else(|| "The hub runs an older build of HIRD.".into()),
            };
            ui.scope_builder(egui::UiBuilder::new().max_rect(rest), |ui| {
                let caption = self.updater.hub_caption();
                card_update = crate::first_run::update_needed(ui, self, &message, caption.as_ref(), &mut actions);
            });
            false
        } else if surface == Surface::Settings {
            if ctx.input(|i| i.focused && i.events.iter().any(|event| {
                crate::shell::browser_keyboard_input(event) || matches!(
                    event, egui::Event::PointerButton { pressed: true, .. } | egui::Event::MouseWheel { .. }
                )
            })) {
                self.client.browser_interaction(None);
            }
            crate::settings::show(ui, window, rest.top(), window.left() + caption.title_right, self, &mut actions);
            false
        } else {
            let drawer_open = self.ui.sidebar_drawer.is_some();
            let startup_read_only = self.startup_input_blocked();
            let previewing = if drawer_open || startup_read_only {
                ui.scope_builder(egui::UiBuilder::new().max_rect(window), |ui| {
                    ui.disable();
                    ui.set_opacity(1.0);
                    crate::shell::show(ui, self, window, &caption, &map, now, &mut actions)
                }).inner
            } else {
                crate::shell::show(ui, self, window, &caption, &map, now, &mut actions)
            };
            if drawer_open && !startup_read_only {
                crate::sidebar::show_drawer(ui, self, rest, &map, now, &mut actions);
            }
            previewing
        };
        if surface != Surface::Shell {
            crate::shell::window_error_notice(&ctx, self, window, &mut actions);
        }
        crate::input_queue::notice(&ctx, &p);
        if !desktop_full {
            if !self.startup_stale() && self.ui.sidebar_tab != hird_core::schedules::SidebarTab::Desktops { crate::titlebar::panes(ui, window, &caption, self); }
            crate::titlebar::buttons(ui, window, &caption, &p);
        }
        let update_action = if desktop_full || self.startup_input_blocked() { None } else {
            update_caption.and_then(|item| crate::titlebar::update(ui, window, &caption, &p, item)).or(card_update)
        };
        match update_action {
            Some(crate::updater::CaptionAction::Download) => self.updater.download(),
            // The installer closes the window and the hub itself (`hird quit`), so quitting
            // here only saves it the wait; it starts HIRD again when done (`/RELAUNCH`).
            Some(crate::updater::CaptionAction::Install) => {
                if let Err(e) = self.install_update() {
                    self.updater.notice = Some(e);
                }
            }
            None => {}
        }
        crate::dialogs::update_notice(ui.ctx(), self);
        crate::dialogs::update_now(ui.ctx(), self, &mut actions);
        crate::dialogs::mode_confirm(ui.ctx(), self, &mut actions);
        crate::dialogs::ultrafast_confirm(ui.ctx(), self, &mut actions);
        crate::dialogs::mute(ui.ctx(), self, &mut actions);
        crate::pr_ui::create_dialog(ui.ctx(), self, &mut actions);
        crate::dialogs::quit(ui.ctx(), self);
        crate::dialogs::open_address(ui.ctx(), self);
        crate::dialogs::external_link(ui.ctx(), self);
        if let Some(v) = &self.ui.scene_dialog {
            let _ = crate::ux_dialog::show(ui.ctx(), &self.p, v);
        }
        if self.modal_requested(Modal::FamilyArchive) {
            actions.clear();
            crate::dialogs::family_archive(&ctx, self, &mut actions);
        }
        // A dialog that closed this pass gives the focus back to what opened it.
        crate::ux_dialog::end_pass(ui.ctx());
        crate::commander::show(ui.ctx(), self, &mut actions);
        self.images.show(ui.ctx());
        crate::anchors::audit_foreground(&ctx, ui.layer_id());
        if previewing {
            ctx.set_cursor_icon(egui::CursorIcon::ZoomIn);
        }
        // Pull requests of the rows on screen (D119): asked when due, never polled; one calm
        // repaint when the next refresh is due.
        let visible = std::mem::take(&mut self.ui.pr_visible);
        if !visible.is_empty() && self.shots.is_none() {
            self.client.forge_visible(&visible, now);
            ctx.request_repaint_after(std::time::Duration::from_secs(u64::try_from(hird_core::pr::VISIBLE_REFRESH_SECS).unwrap_or(300)));
        }
        if self.client.poll_create_pr() | self.settle_clone_dialog() {
            ctx.request_repaint();
        }
        if self.startup_handoff == Some(ctx.cumulative_frame_nr()) {
            // Refresh widget interactions after the current frame reaches the screen.
            ctx.request_repaint();
        }
        if self.startup_input_blocked() {
            actions.retain(|action| self.hub_recovery_action(action));
        }
        if self.painting_startup {
            // Switching hubs mutates the real client. Do not switch the read-only mirror.
            self.deferred_hub_recovery.extend(actions);
        } else {
            self.apply(actions);
        }
        crate::input_queue::note_dialogs(&ctx, self.requested_dialogs());
        self.persist_prefs();
        #[cfg(all(windows, feature = "renderer-benchmark"))]
        crate::renderer_benchmark::frame(self, &ctx);
    }
}

/// The detached client a window keeps once the hub refused its hello as older
/// (`window_outdated`). It keeps the hub's build on every platform: the phone's card offers
/// exactly that build's app from `shell.hub.build`, and dropping it (as before on Android) left
/// the phone with no way to update.
pub(crate) fn refused_client(message: String, hub_build: Option<String>, remote: bool) -> Client {
    let mut c = Client::new(Box::new(hird_core::link::DetachedLink), crate::BUILD, ClientId::new("window"));
    if remote {
        c.state.hub.last_error = Some(message.clone());
    }
    c.state.hub.build = hub_build;
    c.state.hub.outcome = HelloOutcome::WindowOutdated { message };
    c
}

#[cfg(test)]
pub(crate) mod tests {
    mod perf_probe;
    #[cfg(feature = "desktop")]
    mod sidebar_cache;
    mod input_traces;

    use hird_core::demo::threads;
    use hird_core::history::{Anchor, Place};

    use super::*;
    use egui::Modifiers;

    #[test]
    fn a_discarded_transcript_pass_cannot_request_an_adjacent_page() {
        let ctx = egui::Context::default();
        ctx.options_mut(|options| options.max_passes = std::num::NonZeroUsize::new(2).unwrap());
        let mut app = demo_app(&ctx);
        let key = threads::fix();
        app.apply(vec![Action::Open(key.clone())]);
        app.pump_demo();
        app.client.state.transcripts.get_mut(&key).unwrap().older_cursor = Some("history:fixture".into());

        let mut passes = 0;
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            passes += 1;
            if passes == 1 {
                app.ui.history_page_action = Some(Action::OlderHistory(key.clone()));
                ui.ctx().request_discard("later layout changed");
            }
            app.finish_history_pass(ui.ctx());
            assert!(!app.client.state.transcripts[&key].loading_older);
        });
        output.textures_delta.clear();
        assert_eq!(passes, 2);

        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            app.ui.history_page_action = Some(Action::OlderHistory(key.clone()));
            app.finish_history_pass(ui.ctx());
        });
        output.textures_delta.clear();
        assert!(app.client.state.transcripts[&key].loading_older);
    }

    #[test]
    fn mesa_recovery_notice_is_consumed_only_after_its_footer_is_drawn() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        app.display.file.mesa_notice_pending = true;
        app.client.errors.clear();
        let room = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(960., 600.));
        let draw_footer = |app: &mut HirdApp| {
            let input = egui::RawInput { screen_rect: Some(room), ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| {
                crate::shell::window_error_notice(ui.ctx(), app, room, &mut Vec::new());
            });
            out.textures_delta.clear();
        };

        draw_footer(&mut app);
        assert!(app.display.file.mesa_notice_pending);
        app.client.notice(crate::display::MESA_FALLBACK_NOTICE);
        for _ in 0..4 {
            draw_footer(&mut app);
        }
        assert!(!app.display.file.mesa_notice_pending);
    }

    #[test]
    fn mesa_startup_marker_survives_ui_until_a_successful_present() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        let mesa = hird_core::display::Renderer::Mesa;
        app.display.in_use.renderer = mesa;
        app.display.file.starting = Some(mesa);
        window_frame(&ctx, &mut app, egui::RawInput::default());
        assert_eq!(app.display.file.starting, Some(mesa));

        eframe::App::on_root_present(&mut app);
        assert_eq!(app.display.file.starting, None);
    }

    pub(crate) fn demo_app(ctx: &egui::Context) -> HirdApp {
        let launch = crate::Launch {
            demo: Some(Scenario::Fleet),
            theme: ThemeChoice::Dark,
            shots: None,
            host_windows: false,
            #[cfg(feature = "hub")]
            attach: None,
            #[cfg(feature = "hub")]
            desk_hubs: None,
            display: crate::display::DisplayState::default(),
            shell: crate::tray::Shell::new(),
            tray: false,
            updater: crate::updater::Updater::off("tests"),
        };
        HirdApp::from_ctx(ctx, launch)
    }

    #[test]
    fn resetting_the_demo_keeps_the_android_renderer_context() {
        use hird_core::input::{InputMode, Platform};

        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        app.ui.platform = Platform::Android;
        app.ui.input = InputMode::Touch;
        app.ui.layout_size = Some(egui::vec2(412.0, 915.0));
        app.browsers.enable_external_host();
        app.browsers.external.as_mut().unwrap().isolated_html = true;

        app.reset_demo(Scenario::Fleet);

        assert_eq!(app.ui.platform, Platform::Android);
        assert_eq!(app.ui.input, InputMode::Touch);
        assert_eq!(app.ui.layout_size, Some(egui::vec2(412.0, 915.0)));
        assert!(app.browsers.external.as_ref().unwrap().isolated_html);
    }

    #[test]
    fn composer_history_keeps_the_latest_ten_submissions_across_targets() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        let keys = [threads::parser(), threads::orchestrator()];
        assert_ne!(keys[0].target, keys[1].target);
        for i in 0..12 {
            let key = &keys[i % keys.len()];
            app.client.state.drafts.entry(key.clone()).or_default().text = format!("message {i}");
            app.apply(vec![Action::Send(key.clone())]);
            // A thread takes one Send at a time: let the target answer this one.
            while app.demo.as_ref().is_some_and(|h| h.tick()) | app.pump_demo() {}
        }
        let expected: Vec<_> = (2..12).rev().map(|i| format!("message {i}")).collect();
        assert_eq!(app.ui.composer_history.as_ref(), expected.as_slice());
        let mut loaded = UiPrefs::default();
        let key = hird_core::prefs::keys::COMPOSER_HISTORY;
        loaded.load(key, &app.ui.prefs().value(key));
        assert_eq!(loaded.composer_history.as_ref(), expected.as_slice());
    }

    #[cfg(feature = "hub")]
    #[test]
    fn remote_attach_defers_composer_history_and_bounds_the_transcript_cache() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::time::{Duration, Instant};
        use serde_json::json;
        use hird_protocol::frame::{Frame, FrameDecoder, encode_message_frame};
        use hird_protocol::rpc::Message;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let dir = tempfile::tempdir().unwrap();
        let config = AttachConfig::remote(
            listener.local_addr().unwrap().to_string(),
            hird_hub::HubPaths::under(dir.path()),
        );
        let hub = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut decoder = FrameDecoder::new();
            let mut buf = [0; 4096];
            let mut state_gets = 0;
            while state_gets < 2 {
                let size = stream.read(&mut buf).unwrap();
                assert!(size > 0);
                for frame in decoder.decode(&buf[..size]).unwrap() {
                    let Frame::Message(bytes) = frame else { continue };
                    let Message::Request { id, method, params } = serde_json::from_slice(&bytes).unwrap() else { continue };
                    let result = match method.as_str() {
                        hird_protocol::attach::names::HELLO => json!({ "build": crate::BUILD, "targets": [] }),
                        hird_core::client::hub_names::UI_STATE_GET => {
                            state_gets += 1;
                            let key = hird_core::prefs::keys::COMPOSER_HISTORY;
                            if state_gets == 1 {
                                assert!(!params["keys"].as_array().unwrap().iter().any(|value| value == key));
                                json!({ "values": {} })
                            } else {
                                assert_eq!(params["keys"], json!([key]));
                                json!({ "values": { (key): ["Remember me"] } })
                            }
                        }
                        _ => json!({}),
                    };
                    let mut bytes = Vec::new();
                    encode_message_frame(&serde_json::to_vec(&Message::Response { id, result }).unwrap(), &mut bytes).unwrap();
                    stream.write_all(&bytes).unwrap();
                }
            }
        });
        let ctx = egui::Context::default();
        let launch = crate::Launch {
            demo: None,
            theme: ThemeChoice::Dark,
            shots: None,
            host_windows: false,
            attach: Some(config),
            desk_hubs: None,
            display: crate::display::DisplayState::default(),
            shell: crate::tray::Shell::new(),
            tray: false,
            updater: crate::updater::Updater::off("tests"),
        };
        let mut app = HirdApp::from_ctx(&ctx, launch);
        assert_eq!(app.client.state.transcript_capacity, 3);
        let wait = |ready: fn(&HirdApp) -> bool, app: &mut HirdApp| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while !ready(app) {
                assert!(Instant::now() < deadline, "the remote hub did not answer");
                app.client.pump();
                app.hub_upkeep();
                std::thread::sleep(Duration::from_millis(2));
            }
        };
        wait(|app| app.hub.as_ref().unwrap().prefs_loaded, &mut app);
        assert!(app.ui.composer_history.is_empty());
        app.load_composer_history();
        app.remember_composer_message(Some("Sent during the read".into()));
        wait(|app| app.ui.composer_history_loading.is_none(), &mut app);
        assert_eq!(app.ui.composer_history.as_ref(), &["Sent during the read", "Remember me"]);
        hub.join().unwrap();
    }

    /// A choice made on a remote client before the hub's stored choices arrive wins over them
    /// and is written to the hub (the CI race in `tests/two_hubs.rs`).
    #[cfg(feature = "hub")]
    #[test]
    fn a_choice_made_before_the_stored_ones_arrive_wins_and_is_written() {
        use serde_json::json;
        use hird_core::themes::Theme;

        let dawn = Theme::parse(br##"{"name":"Dawn","base":"light","colors":{"bg":"#FAF0E0"}}"##).unwrap();
        let stored = json!({ "mode": "custom", "catalog": { "selected": "Dawn", "entries": { "Dawn": dawn } } });
        let mut saved = stored.clone();
        saved["mode"] = json!("light");

        check_pending_builtin_theme(Some(json!("dark")), json!("light"));
        check_pending_builtin_theme(None, json!("light"));
        check_pending_builtin_theme(Some(stored), saved);
    }

    #[cfg(feature = "hub")]
    fn check_pending_builtin_theme(stored_theme: Option<serde_json::Value>, expected: serde_json::Value) {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::time::{Duration, Instant};
        use serde_json::json;
        use hird_core::client::hub_names;
        use hird_core::prefs::keys;
        use hird_protocol::frame::{Frame, FrameDecoder, encode_message_frame};
        use hird_protocol::rpc::Message;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let dir = tempfile::tempdir().unwrap();
        let config = AttachConfig::remote(listener.local_addr().unwrap().to_string(), hird_hub::HubPaths::under(dir.path()));
        let (asked_tx, asked_rx) = std::sync::mpsc::channel::<()>();
        let (answer_tx, answer_rx) = std::sync::mpsc::channel::<()>();
        let hub = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut decoder = FrameDecoder::new();
            let mut buf = [0; 4096];
            let mut sets = Vec::new();
            while sets.is_empty() {
                let size = stream.read(&mut buf).unwrap();
                assert!(size > 0);
                for frame in decoder.decode(&buf[..size]).unwrap() {
                    let Frame::Message(bytes) = frame else { continue };
                    let Message::Request { id, method, params } = serde_json::from_slice(&bytes).unwrap() else { continue };
                    let result = match method.as_str() {
                        hird_protocol::attach::names::HELLO => json!({ "build": crate::BUILD, "targets": [] }),
                        hub_names::UI_STATE_GET => {
                            // The hub is slow: the user chooses before it answers.
                            asked_tx.send(()).unwrap();
                            answer_rx.recv().unwrap();
                            let mut values = json!({ (keys::FONT_SIZE): 16.0 });
                            if let Some(theme) = &stored_theme {
                                values[keys::THEME] = theme.clone();
                            }
                            json!({ "values": values })
                        }
                        hub_names::UI_STATE_SET => {
                            sets.push((params["key"].clone(), params["value"].clone()));
                            json!({})
                        }
                        _ => json!({}),
                    };
                    let mut bytes = Vec::new();
                    encode_message_frame(&serde_json::to_vec(&Message::Response { id, result }).unwrap(), &mut bytes).unwrap();
                    stream.write_all(&bytes).unwrap();
                }
            }
            sets
        });
        let ctx = egui::Context::default();
        let launch = crate::Launch {
            demo: None,
            theme: ThemeChoice::Dark,
            shots: None,
            host_windows: false,
            attach: Some(config),
            desk_hubs: None,
            display: crate::display::DisplayState::default(),
            shell: crate::tray::Shell::new(),
            tray: false,
            updater: crate::updater::Updater::off("tests"),
        };
        let mut app = HirdApp::from_ctx(&ctx, launch);
        let deadline = Instant::now() + Duration::from_secs(5);
        while asked_rx.try_recv().is_err() {
            assert!(Instant::now() < deadline, "the hub was not asked for the stored choices");
            app.client.pump();
            app.hub_upkeep();
            std::thread::sleep(Duration::from_millis(2));
        }
        app.apply(vec![Action::Theme(ThemeChoice::Light)]);
        app.persist_prefs();
        answer_tx.send(()).unwrap();
        while !app.hub.as_ref().unwrap().prefs_loaded {
            assert!(Instant::now() < deadline, "the stored choices did not arrive");
            app.client.pump();
            app.hub_upkeep();
            std::thread::sleep(Duration::from_millis(2));
        }
        // The user's theme stays; a stored choice they did not touch is taken.
        assert_eq!(app.ui.theme, ThemeChoice::Light);
        assert_eq!(app.ui.font_size, 16.0);
        app.persist_prefs();
        let sets = hub.join().unwrap();
        assert_eq!(app.ui.prefs().value(keys::THEME), expected);
        assert_eq!(sets, vec![(json!(keys::THEME), expected)]);
    }

    /// A theme imported on a client of another computer's hub (the phone) is sent to the hub,
    /// which validates and keeps it; the window applies what the hub stored, not its own copy
    /// (P445). A lost answer is shown and the import is not sent again.
    #[cfg(feature = "hub")]
    #[test]
    fn a_theme_imported_on_a_remote_client_is_kept_by_the_hub_and_applied_from_its_answer() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::time::{Duration, Instant};
        use serde_json::json;
        use hird_core::client::hub_names;
        use hird_protocol::frame::{Frame, FrameDecoder, encode_message_frame};
        use hird_protocol::rpc::Message;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let dir = tempfile::tempdir().unwrap();
        let config = AttachConfig::remote(listener.local_addr().unwrap().to_string(), hird_hub::HubPaths::under(dir.path()));
        let hub = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut decoder = FrameDecoder::new();
            let mut buf = [0; 4096];
            let mut imports = Vec::new();
            loop {
                let size = stream.read(&mut buf).unwrap();
                assert!(size > 0);
                for frame in decoder.decode(&buf[..size]).unwrap() {
                    let Frame::Message(bytes) = frame else { continue };
                    let Message::Request { id, method, params } = serde_json::from_slice(&bytes).unwrap() else { continue };
                    let result = match method.as_str() {
                        hird_protocol::attach::names::HELLO => json!({ "build": crate::BUILD, "targets": [] }),
                        hub_names::UI_STATE_GET => json!({ "values": {} }),
                        hub_names::THEMES_IMPORT => {
                            imports.push(params.clone());
                            if imports.len() == 2 {
                                // The second import's answer is lost with the connection.
                                return imports;
                            }
                            let theme: serde_json::Value = serde_json::from_str(params["json"].as_str().unwrap()).unwrap();
                            // The hub's stored library, which the window takes as it is.
                            json!({ "key": "theme", "value": { "mode": "custom", "catalog": { "selected": "Harbor", "entries": { "Harbor": theme } } } })
                        }
                        _ => json!({}),
                    };
                    let mut bytes = Vec::new();
                    encode_message_frame(&serde_json::to_vec(&Message::Response { id, result }).unwrap(), &mut bytes).unwrap();
                    stream.write_all(&bytes).unwrap();
                }
            }
        });
        let ctx = egui::Context::default();
        let launch = crate::Launch {
            demo: None,
            theme: ThemeChoice::Dark,
            shots: None,
            host_windows: false,
            attach: Some(config),
            desk_hubs: None,
            display: crate::display::DisplayState::default(),
            shell: crate::tray::Shell::new(),
            tray: false,
            updater: crate::updater::Updater::off("tests"),
        };
        let mut app = HirdApp::from_ctx(&ctx, launch);
        let deadline = Instant::now() + Duration::from_secs(5);
        let step = |app: &mut HirdApp| {
            app.client.pump();
            app.hub_upkeep();
            app.theme_upkeep();
            app.imports_upkeep();
            std::thread::sleep(Duration::from_millis(2));
        };
        while !app.hub.as_ref().unwrap().prefs_loaded {
            assert!(Instant::now() < deadline, "the stored choices did not arrive");
            step(&mut app);
        }
        let theme = hird_core::themes::Theme::parse(br##"{"name":"Harbor","colors":{"bg":"#131F2B"}}"##).unwrap();
        app.theme_import.picked(Ok(Some(theme.clone())));
        step(&mut app);
        assert!(app.ui.themes.entries.is_empty(), "nothing is kept here before the hub has it");
        assert!(app.theme_import.importing());
        while app.ui.theme != ThemeChoice::Custom {
            assert!(Instant::now() < deadline, "the hub's answer was not applied");
            step(&mut app);
        }
        assert_eq!(app.ui.themes.current(), Some(&theme));
        assert!(!app.theme_import.importing());
        assert_eq!(app.theme_import.error, None);
        // The answer was what the hub stored: nothing to write back.
        assert_eq!(app.ui.prefs().value(hird_core::prefs::keys::THEME), app.saved_prefs.value(hird_core::prefs::keys::THEME));
        let dawn = hird_core::themes::Theme::parse(br#"{"name":"Dawn","base":"light","colors":{}}"#).unwrap();
        app.theme_import.picked(Ok(Some(dawn)));
        while app.theme_import.error.is_none() {
            assert!(Instant::now() < deadline, "the lost answer was not shown");
            step(&mut app);
        }
        assert!(app.theme_import.error.as_deref().unwrap().contains("may have been imported"), "{:?}", app.theme_import.error);
        let imports = hub.join().unwrap();
        assert_eq!(imports.len(), 2, "the uncertain import is not sent again");
        assert_eq!(imports[0]["json"], serde_json::to_string(&theme).unwrap());
    }

    /// A demo window that keeps its drafts on the device, in `dir` (as the phone does, P393).
    #[cfg(feature = "hub")]
    fn device_drafts_app(ctx: &egui::Context, dir: &std::path::Path) -> HirdApp {
        let mut app = demo_app(ctx);
        // Nothing listens there: only the connection's device draft store is used.
        let config = AttachConfig::remote("127.0.0.1:9".into(), hird_hub::HubPaths::under(dir));
        let drafts = crate::device_drafts::DeviceDrafts::open(&config.paths.data_dir);
        app.client.keep_drafts_on_device(drafts.stored());
        let (mut conn, _, _) = connect_hub(config, ctx);
        conn.device_drafts = Some(drafts);
        app.hub = Some(conn);
        app
    }

    /// What `drafts.json` holds once the writer is done, as a killed app leaves it (Android
    /// stops the process without the controller's last write): key → text.
    #[cfg(feature = "hub")]
    fn device_file(app: &mut HirdApp, dir: &std::path::Path) -> std::collections::BTreeMap<String, String> {
        app.hub.as_mut().unwrap().device_drafts.as_mut().unwrap().absorb_now(Vec::new());
        let paths = hird_hub::HubPaths::under(dir);
        crate::device_drafts::DeviceDrafts::open(&paths.data_dir).stored().into_iter()
            .map(|v| (v["key"].as_str().unwrap().to_owned(), v["text"].as_str().unwrap_or_default().to_owned()))
            .collect()
    }

    /// The bug seen on the phone: a long message was sent and accepted, and after the app came
    /// back it was in the composer again, ready to be sent twice. The stored draft must go
    /// when the message is accepted, without waiting for another edit or a clean stop; what
    /// was typed and not sent, before or during an outage, must stay.
    #[cfg(feature = "hub")]
    #[test]
    fn a_sent_message_never_comes_back_from_the_device_drafts() {
        let ctx = egui::Context::default();
        let dir = tempfile::tempdir().unwrap();
        let mut app = device_drafts_app(&ctx, dir.path());
        let sent = threads::fix();
        let kept = threads::parser();
        let (sent_key, kept_key) = (DraftRef::Thread(sent.clone()).store_key(), DraftRef::Thread(kept.clone()).store_key());
        app.client.open(&sent);
        app.pump_demo();
        let long = format!("# Plan\n\n```md\n````rust\nfn main() {{}}\n````\n```\n{}", "x".repeat(12 * 1024));
        for (key, text) in [(&sent, long.as_str()), (&kept, "half a thought")] {
            app.client.state.drafts.entry(key.clone()).or_default().text = text.to_owned();
            app.apply(vec![Action::DraftEdited(DraftRef::Thread(key.clone()))]);
        }
        app.drafts_upkeep(&ctx, 10.0);
        let file = device_file(&mut app, dir.path());
        assert_eq!(file.get(&sent_key).map(String::len), Some(long.len()));
        assert_eq!(file.get(&kept_key).map(String::as_str), Some("half a thought"));

        // Sent well after the last key, and accepted.
        app.apply(vec![Action::Send(sent.clone())]);
        for _ in 0..100 {
            app.pump_demo();
            if !app.demo.as_ref().unwrap().tick() { break; }
        }
        assert!(app.client.state.drafts.get(&sent).is_none_or(|d| d.is_empty()));
        assert!(app.client.state.transcripts[&sent].pending().iter().all(|p| p.state == hird_core::sending::SendState::Sent), "the send was accepted");
        app.drafts_upkeep(&ctx, 60.0);
        let file = device_file(&mut app, dir.path());
        assert!(!file.contains_key(&sent_key), "the sent message is still stored: {:?}", file.keys());
        assert_eq!(file.get(&kept_key).map(String::as_str), Some("half a thought"));

        // The link drops; what is typed meanwhile is kept too.
        app.client.connection_lost();
        app.client.state.drafts.get_mut(&kept).unwrap().text.push_str(", finished offline");
        app.apply(vec![Action::DraftEdited(DraftRef::Thread(kept.clone()))]);
        app.drafts_upkeep(&ctx, 70.0);
        let file = device_file(&mut app, dir.path());
        assert_eq!(file.get(&kept_key).map(String::as_str), Some("half a thought, finished offline"));

        // The app comes back: the sent message does not, the unsent one does.
        let again = device_drafts_app(&ctx, dir.path());
        assert!(again.client.state.drafts.get(&sent).is_none_or(|d| d.text.is_empty()));
        assert_eq!(again.client.state.drafts[&kept].text, "half a thought, finished offline");
    }

    pub(crate) fn worker_mode_dialog(ctx: &egui::Context) -> HirdApp {
        let mut app = demo_app(ctx);
        let hub = app.demo.clone().unwrap();
        hub.play(hird_core::demo::Scene::ModeChange);
        hub.drain();
        app.pump_demo();
        let root = threads::orchestrator();
        app.open(&root, None);
        app.client.choose_mode(hird_core::mode_confirm::ModeTarget::Thread(root), "bypass".into());
        assert!(app.client.state.mode_confirm.as_ref().is_some_and(|p| !p.workers.is_empty()));
        app
    }

    fn requests(app: &HirdApp, method: &str) -> usize {
        app.demo.as_ref().unwrap().requests().iter().filter(|(_, m, _)| m == method).count()
    }

    fn dialog_focus(ctx: &egui::Context, dialog: &str, part: &str) -> bool {
        ctx.memory(|m| m.focused()) == Some(egui::Id::unique(("ux-dialog", dialog)).with(part))
    }

    /// Review 2, item 2: while a dialog is open the window's own keys do nothing under it.
    #[test]
    fn a_dialog_owns_the_keyboard() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        app.apply(vec![Action::Open(threads::fix())]);
        keys(&ctx, &mut app, vec![]);
        // Without a dialog Ctrl+B does toggle the sidebar.
        let before = app.ui.sidebar.collapsed;
        keys(&ctx, &mut app, vec![press(Key::B, CTRL)]);
        assert_ne!(app.ui.sidebar.collapsed, before);
        let collapsed = app.ui.sidebar.collapsed;
        app.apply(vec![Action::OpenDelete(threads::billing())]);
        keys(&ctx, &mut app, vec![]);
        keys(&ctx, &mut app, vec![]);
        keys(&ctx, &mut app, vec![press(Key::B, CTRL)]);
        keys(&ctx, &mut app, vec![press(Key::Space, CTRL)]);
        assert_eq!(app.ui.sidebar.collapsed, collapsed, "Ctrl+B under the dialog does nothing");
        assert!(app.ui.commander.is_none(), "Ctrl+Space under the dialog does nothing");
        assert!(app.ui.delete.is_some());
    }

    /// Review 2, item 2: one terminal action per dialog: Esc and Space on the focused Delete in
    /// one batch cancel; Enter and a click on Archive in one batch archive once.
    #[test]
    fn a_dialog_ends_with_one_action_and_cancel_wins() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        app.apply(vec![Action::Open(threads::fix()), Action::OpenDelete(threads::billing())]);
        keys(&ctx, &mut app, vec![]);
        keys(&ctx, &mut app, vec![]);
        keys(&ctx, &mut app, vec![press(Key::Tab, Modifiers::SHIFT)]);
        assert!(dialog_focus(&ctx, "delete", "action.delete"));
        keys(&ctx, &mut app, vec![press(Key::Escape, Modifiers::NONE), press(Key::Space, Modifiers::NONE)]);
        assert!(app.ui.delete.is_none());
        assert_eq!(requests(&app, "thread/delete"), 0, "cancel wins the batch");

        app.apply(vec![Action::OpenArchive(threads::billing())]);
        keys(&ctx, &mut app, vec![]);
        keys(&ctx, &mut app, vec![]);
        let at = crate::ux_dialog::part_rect(&ctx, "archive", "action.archive").expect("drawn").center();
        let button = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        window_frame(&ctx, &mut app, egui::RawInput { screen_rect: screen(), events: vec![egui::Event::PointerMoved(at), button(true)], ..Default::default() });
        keys(&ctx, &mut app, vec![egui::Event::PointerMoved(at), button(false), press(Key::Enter, Modifiers::NONE)]);
        keys(&ctx, &mut app, vec![]);
        assert_eq!(requests(&app, "thread/archive"), 1, "archived once");
    }

    /// Review 2, item 3: on a focused explicit or keyless button no Enter, with or without
    /// modifiers, presses it; Space does.
    #[test]
    fn explicit_buttons_take_no_enter_in_any_combination() {
        let enters = [Modifiers::NONE, CTRL, Modifiers::SHIFT];
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        app.apply(vec![Action::Open(threads::fix()), Action::OpenDelete(threads::billing())]);
        keys(&ctx, &mut app, vec![]);
        keys(&ctx, &mut app, vec![]);
        keys(&ctx, &mut app, vec![press(Key::Tab, Modifiers::SHIFT)]);
        for m in enters {
            keys(&ctx, &mut app, vec![press(Key::Enter, m)]);
        }
        assert_eq!(requests(&app, "thread/delete"), 0);
        keys(&ctx, &mut app, vec![press(Key::Space, Modifiers::NONE)]);
        assert_eq!(requests(&app, "thread/delete"), 1);

        // A handoff fork: Send and fork focused.
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        let fix = threads::fix();
        app.apply(vec![Action::Open(fix.clone())]);
        let dest = hird_core::fork::ForkChoice { instance: "claude".into(), model: None };
        app.client.fork_preview(&fix, &dest.instance);
        app.pump_demo();
        app.ui.fork = Some(ForkDialog { key: fix, choice: dest, preview_open: true, keep_children: false, message: "Add the regression test.".into() });
        keys(&ctx, &mut app, vec![]);
        keys(&ctx, &mut app, vec![]);
        for _ in 0..12 {
            if dialog_focus(&ctx, "fork", "action.fork") {
                break;
            }
            keys(&ctx, &mut app, vec![press(Key::Tab, Modifiers::NONE)]);
        }
        assert!(dialog_focus(&ctx, "fork", "action.fork"));
        for m in enters {
            keys(&ctx, &mut app, vec![press(Key::Enter, m)]);
        }
        assert!(app.ui.fork.is_some(), "no Enter sends a handoff");
        keys(&ctx, &mut app, vec![press(Key::Space, Modifiers::NONE)]);
        assert!(app.ui.fork.is_none(), "Space on its button does");

        // Bypass for one thread: its button focused.
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        app.apply(vec![Action::Open(threads::fix())]);
        app.client.choose_mode(hird_core::mode_confirm::ModeTarget::Thread(threads::fix()), "bypass".into());
        keys(&ctx, &mut app, vec![]);
        keys(&ctx, &mut app, vec![]);
        keys(&ctx, &mut app, vec![press(Key::Tab, Modifiers::SHIFT)]);
        assert!(dialog_focus(&ctx, "mode", "action.confirm"));
        for m in enters {
            keys(&ctx, &mut app, vec![press(Key::Enter, m)]);
        }
        assert_eq!(requests(&app, "thread/setMode"), 0);
        assert!(app.client.state.mode_confirm.is_some());
    }

    /// Review 2, item 5: what is confirmed is in the accessibility tree — the dialog's name and
    /// description, and a field labelled by its group.
    #[test]
    fn a_dialog_names_and_describes_itself_to_assistive_technology() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut app = demo_app(&ctx);
        app.apply(vec![Action::Open(threads::fix()), Action::OpenDelete(threads::billing())]);
        keys(&ctx, &mut app, vec![]);
        let mut frame = eframe::Frame::_new_kittest();
        let mut out = ctx.run_ui(egui::RawInput { screen_rect: screen(), ..Default::default() }, |ui| eframe::App::ui(&mut app, ui, &mut frame));
        out.textures_delta.clear();
        let update = out.platform_output.accesskit_update.expect("a tree");
        let dialog = update.nodes.iter().map(|(_, n)| n).find(|n| n.role() == egui::accesskit::Role::Dialog).expect("a dialog node");
        assert_eq!(dialog.label(), Some("Delete “billing-service”?"));
        assert!(dialog.is_modal());
        assert!(dialog.description().is_some_and(|d| d.contains("cannot be undone")), "{:?}", dialog.description());
    }

    /// The accessibility tree a frame publishes, and a node's ancestors in it.
    fn accesskit_frame(ctx: &egui::Context, app: &mut HirdApp) -> egui::accesskit::TreeUpdate {
        let mut frame = eframe::Frame::_new_kittest();
        let mut out = ctx.run_ui(egui::RawInput { screen_rect: screen(), ..Default::default() }, |ui| eframe::App::ui(app, ui, &mut frame));
        out.textures_delta.clear();
        out.platform_output.accesskit_update.expect("a tree")
    }

    /// Whether the node labelled `label` is under the modal dialog node in `tree`.
    fn under_the_dialog(tree: &egui::accesskit::TreeUpdate, label: &str) -> bool {
        use egui::accesskit::{NodeId, Role};
        let parent: std::collections::HashMap<NodeId, NodeId> = tree.nodes.iter().flat_map(|(id, n)| n.children().iter().map(move |c| (*c, *id))).collect();
        let Some(dialog) = tree.nodes.iter().find(|(_, n)| n.role() == Role::Dialog && n.is_modal()).map(|(id, _)| *id) else { return false };
        let Some(mut at) = tree.nodes.iter().find(|(_, n)| n.label() == Some(label)).map(|(id, _)| *id) else { return false };
        while let Some(up) = parent.get(&at) {
            if *up == dialog {
                return true;
            }
            at = *up;
        }
        false
    }

    /// Review 2, round 2, item 3: the modal dialog node owns the controls, and each field is
    /// named — Mute's two Until fields apart, the handoff's message — read back from the tree.
    #[test]
    fn the_dialog_owns_its_named_fields_in_the_accessibility_tree() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut app = demo_app(&ctx);
        app.apply(vec![Action::Open(threads::fix()), Action::OpenMute(threads::billing(), false)]);
        if let Some(d) = app.ui.mute.as_mut() {
            d.choose("kind", hird_core::mute::KIND_UNTIL);
        }
        keys(&ctx, &mut app, vec![]);
        let tree = accesskit_frame(&ctx, &mut app);
        for label in ["Until date", "Until time", "Mute", "Cancel"] {
            assert!(under_the_dialog(&tree, label), "{label} under the modal dialog");
        }
        app.ui.mute = None;
        keys(&ctx, &mut app, vec![]);
        let fix = threads::fix();
        let dest = hird_core::fork::ForkChoice { instance: "claude".into(), model: None };
        app.client.fork_preview(&fix, &dest.instance);
        app.pump_demo();
        app.ui.fork = Some(ForkDialog { key: fix, choice: dest, preview_open: true, keep_children: false, message: String::new() });
        keys(&ctx, &mut app, vec![]);
        let tree = accesskit_frame(&ctx, &mut app);
        assert!(under_the_dialog(&tree, "First message to the new agent"), "the handoff's message field is named, under the dialog");
    }

    /// Review 2, item 5: a dialog opened from a row's menu gives the focus back to the row (the
    /// menu's row is gone).
    #[test]
    fn closing_a_dialog_opened_from_a_row_menu_focuses_the_row() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        app.apply(vec![Action::Open(threads::fix())]);
        let parser = threads::parser();
        let section = hird_core::sidebar::section_of(&app.client.state, app.ui.grouping, &parser).unwrap();
        app.ui.sidebar_discovery.projects_open = true;
        app.ui.sidebar_discovery.revealed_sections.insert(section);
        keys(&ctx, &mut app, vec![]);
        let section = crate::commander::sidebar_sections(&app).into_iter().find(|s| s.rows.iter().any(|r| r.key == parser)).expect("listed").id;
        let row = egui::Id::unique(("row", section.as_str(), parser.to_string()));
        ctx.memory_mut(|m| m.request_focus(row));
        keys(&ctx, &mut app, vec![]);
        assert_eq!(ctx.memory(|m| m.focused()), Some(row));
        // Shift+F10 opens its menu; End goes to its last row (Delete…), Enter chooses it.
        keys(&ctx, &mut app, vec![press(Key::F10, Modifiers::SHIFT)]);
        keys(&ctx, &mut app, vec![]);
        keys(&ctx, &mut app, vec![press(Key::End, Modifiers::NONE)]);
        keys(&ctx, &mut app, vec![press(Key::Enter, Modifiers::NONE)]);
        keys(&ctx, &mut app, vec![]);
        keys(&ctx, &mut app, vec![]);
        assert!(app.ui.delete.is_some(), "Delete… opened its confirmation");
        keys(&ctx, &mut app, vec![press(Key::Escape, Modifiers::NONE)]);
        keys(&ctx, &mut app, vec![]);
        keys(&ctx, &mut app, vec![]);
        assert!(app.ui.delete.is_none());
        assert_eq!(ctx.memory(|m| m.focused()), Some(row), "the focus is back on the row");
    }

    /// Review 2, round 2, item 1, the reviewer's batch through the full window: with Mute's
    /// amount focused at "2", End, Backspace and Enter in one frame mute nothing (the amount is
    /// empty) and leave the form open; Backspace, "5", Enter mute once, for five hours.
    #[test]
    fn a_submit_sees_the_edits_of_its_own_batch() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        app.apply(vec![Action::Open(threads::fix()), Action::OpenMute(threads::billing(), false)]);
        if let Some(d) = app.ui.mute.as_mut() {
            d.choose("kind", hird_core::mute::KIND_FOR);
        }
        keys(&ctx, &mut app, vec![]);
        keys(&ctx, &mut app, vec![]);
        assert!(dialog_focus(&ctx, "mute", "field.amount"));
        keys(&ctx, &mut app, vec![press(Key::End, Modifiers::NONE), press(Key::Backspace, Modifiers::NONE), press(Key::Enter, Modifiers::NONE)]);
        assert_eq!(app.ui.mute.as_ref().map(|d| d.amount.as_str()), Some(""), "open, with the edit");
        assert_eq!(requests(&app, "thread/setView"), 0);
        let before = app.client.state.view.get(&threads::billing()).and_then(|v| v.muted_until);
        keys(&ctx, &mut app, vec![egui::Event::Text("5".into()), press(Key::Enter, Modifiers::NONE)]);
        assert!(app.ui.mute.is_none(), "muted");
        let until = app.client.state.view.get(&threads::billing()).and_then(|v| v.muted_until);
        assert_ne!(until, before);
        let now = app.now();
        assert!(until.is_some_and(|u| (u - now - 5 * 3600).abs() < 120), "for five hours: {until:?}");
    }

    /// An integrator's Deploy dialog in the inbox (Environment required, a one-line Note, a
    /// checkbox, Deploy), open on the host.
    fn open_deploy(app: &mut HirdApp) -> hird_protocol::TargetId {
        open_inbox(app, "Deploy", &serde_json::json!({ "type": "column", "children": [
            { "type": "text", "text": "Ship the build?" },
            { "type": "select", "id": "env", "label": "Environment", "required": true,
              "options": [{ "value": "prod", "label": "Production" }, { "value": "stage", "label": "Staging" }] },
            { "type": "textInput", "id": "note", "label": "Note" },
            { "type": "checkbox", "id": "notify", "label": "Notify" },
            { "type": "button", "id": "go", "label": "Deploy", "kind": "primary" } ] }))
    }

    /// An integrator's dialog `title` with `layout`, request d1 in the inbox, open on the host.
    fn open_inbox(app: &mut HirdApp, title: &str, layout: &serde_json::Value) -> hird_protocol::TargetId {
        app.apply(vec![Action::Open(threads::fix())]);
        let target = app.client.state.targets[0].entry.id.clone();
        let request = serde_json::json!({ "requestId": "d1", "state": "pending", "requestKind": "dialog", "title": title,
            "source": { "channelId": "c1", "name": "deployer" }, "channelOpen": true, "layout": layout });
        app.client.state.inbox.replace(serde_json::from_value(serde_json::json!({ "target": target, "requests": [request], "channels": [{ "channelId": "c1", "name": "deployer", "connected": true }] })).unwrap());
        app.ui.inbox_dialog = Some((target.clone(), "d1".into()));
        target
    }

    /// The summary of the answer sent to the Deploy request, if one was.
    fn deploy_answer(app: &HirdApp, target: &hird_protocol::TargetId) -> Option<String> {
        app.client.state.inbox.answers.get(&(target.clone(), hird_protocol::RequestId::new("d1"))).map(|a| a.summary.clone())
    }

    /// Review 2, round 3, item 1: the host applies its rules to the integrator's controls. The
    /// dialog opens on the first input (Environment), not on Deploy; Deploy is disabled while
    /// the required Environment is empty — reachable by Tab, its reason `Choose an environment`
    /// read from it — and neither Enter nor Space on it sends anything; Dismiss and Later stay
    /// usable. The controls are named in the tree (the select by its label, its value apart)
    /// and anchored.
    #[test]
    fn an_integrators_required_input_disables_its_submit_with_the_reason() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        crate::anchors::enable(true);
        let mut app = demo_app(&ctx);
        let target = open_deploy(&mut app);
        for _ in 0..3 {
            keys(&ctx, &mut app, vec![]);
        }
        let env = egui::Id::unique(("ux-dialog", "inbox"));
        let focused = ctx.memory(|m| m.focused());
        assert!(focused.is_some() && focused != Some(env.with("action.b:go")), "not on Deploy");
        let tree = accesskit_frame(&ctx, &mut app);
        let node = |label: &str| tree.nodes.iter().find(|(_, n)| n.label() == Some(label) && n.role() != egui::accesskit::Role::Dialog).map(|(id, n)| (*id, n.clone()));
        let (env_id, env_node) = node("Environment").expect("the select is named by its label");
        assert_eq!(env_node.role(), egui::accesskit::Role::ComboBox);
        assert_eq!(env_node.value(), Some("Choose…"), "its value apart from its name");
        assert_eq!(focused.map(|f| f.accesskit_id()), Some(env_id), "it opens on the first input, Environment");
        assert!(under_the_dialog(&tree, "Note"), "the note field is named by its label, under the dialog");
        let (_, deploy) = node("Deploy").expect("Deploy");
        assert!(deploy.is_disabled() && deploy.placeholder() == Some("Choose an environment"), "disabled, with its reason: {deploy:?}");
        for usable in ["Dismiss", "Later"] {
            assert!(node(usable).is_some_and(|(_, n)| !n.is_disabled()), "{usable} stays usable");
        }
        let anchors = crate::anchors::snapshot(&ctx);
        for a in ["dialog.inbox.field.env", "dialog.inbox.field.note", "dialog.inbox.field.notify", "dialog.inbox.action.b:go", "dialog.inbox.reason"] {
            assert!(anchors.contains_key(a), "{a} anchored");
        }
        // Tab: Note, Notify, Deploy — reachable while disabled; Enter and Space send nothing.
        for _ in 0..3 {
            keys(&ctx, &mut app, vec![press(Key::Tab, Modifiers::NONE)]);
        }
        assert!(dialog_focus(&ctx, "inbox", "action.b:go"), "Deploy is reachable by keyboard");
        keys(&ctx, &mut app, vec![press(Key::Enter, Modifiers::NONE)]);
        keys(&ctx, &mut app, vec![press(Key::Space, Modifiers::NONE)]);
        assert_eq!(deploy_answer(&app, &target), None, "nothing is sent");
        assert!(app.ui.inbox_dialog.is_some());
    }

    /// Review 2, round 3, item 1: Environment chosen, typing in the one-line Note and Enter in
    /// the same batch submit once, with the note as typed; Enter in a multi-line field is a new
    /// line (the native rule, tested on the host's own fields).
    #[test]
    fn an_embedded_edit_and_enter_in_one_batch_submit_once_with_the_edit() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        let target = open_deploy(&mut app);
        for _ in 0..3 {
            keys(&ctx, &mut app, vec![]);
        }
        // Enter opens the select on its first row; Enter chooses Production.
        keys(&ctx, &mut app, vec![press(Key::Enter, Modifiers::NONE)]);
        keys(&ctx, &mut app, vec![]);
        keys(&ctx, &mut app, vec![press(Key::Enter, Modifiers::NONE)]);
        keys(&ctx, &mut app, vec![]);
        assert_eq!(deploy_answer(&app, &target), None, "choosing sends nothing");
        let key = (target.clone(), hird_protocol::ThreadId::new(hird_protocol::attach::INBOX_THREAD), hird_protocol::RequestId::new("d1"));
        assert_eq!(app.ui.dialog_drafts.get(&key).and_then(|d| d.choice("env")), Some("prod"), "Production chosen");
        keys(&ctx, &mut app, vec![press(Key::Tab, Modifiers::NONE)]);
        keys(&ctx, &mut app, vec![egui::Event::Text("after the freeze".into()), press(Key::Enter, Modifiers::NONE)]);
        let sent = deploy_answer(&app, &target).expect("sent");
        assert!(sent.starts_with("Deploy · Environment: Production") && sent.contains("Note: after the freeze"), "{sent}");
        assert_eq!(requests(&app, "inbox/respond"), 1, "sent once");
        keys(&ctx, &mut app, vec![]);
        keys(&ctx, &mut app, vec![press(Key::Enter, Modifiers::NONE)]);
        assert_eq!(requests(&app, "inbox/respond"), 1, "and only once");
    }

    /// Review 2, round 4, item 3: an optional part this build cannot read, required by one
    /// button's own `requires` (and that button not submitting): neither Enter nor Space on it
    /// sends anything; it says why; Dismiss still answers.
    #[test]
    fn a_button_requiring_an_unknown_part_sends_nothing() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut app = demo_app(&ctx);
        open_inbox(&mut app, "Pick a cluster", &serde_json::json!({ "type": "column", "children": [
            { "type": "clusterPicker", "id": "cluster", "label": "Cluster" },
            { "type": "button", "id": "pick", "label": "Use this cluster", "kind": "primary", "submit": false, "requires": ["cluster"] } ] }));
        for _ in 0..3 {
            keys(&ctx, &mut app, vec![]);
        }
        // Its primary is disabled: a disabled control never takes the opening focus (round 14).
        assert!(dialog_focus(&ctx, "inbox", "action.dismiss"), "it opens on its first enabled action");
        keys(&ctx, &mut app, vec![press(Key::Tab, Modifiers::SHIFT)]);
        assert!(dialog_focus(&ctx, "inbox", "action.b:pick"), "the disabled primary is still a Tab stop");
        keys(&ctx, &mut app, vec![press(Key::Enter, Modifiers::NONE)]);
        keys(&ctx, &mut app, vec![press(Key::Space, Modifiers::NONE)]);
        assert_eq!(requests(&app, "inbox/respond"), 0, "nothing the daemon would refuse leaves the app");
        let tree = accesskit_frame(&ctx, &mut app);
        let pick = tree.nodes.iter().find(|(_, n)| n.label() == Some("Use this cluster")).map(|(_, n)| n.clone()).expect("the button");
        assert!(pick.is_disabled() && pick.placeholder() == Some(format!("{} to be answered", hird_core::dialogs::NEWER_HIRD).as_str()), "{pick:?}");
        // Use this cluster → Dismiss.
        keys(&ctx, &mut app, vec![press(Key::Tab, Modifiers::NONE)]);
        keys(&ctx, &mut app, vec![press(Key::Space, Modifiers::NONE)]);
        assert_eq!(requests(&app, "inbox/respond"), 1, "Dismiss still answers (a cancellation)");
    }

    /// Review 2, round 4, item 4: a disabled input before the first editable one takes neither
    /// the opening focus nor a Tab stop: the dialog opens on Note, typing and Enter send once.
    #[test]
    fn the_opening_focus_skips_a_disabled_input() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        let target = open_inbox(&mut app, "Hand over", &serde_json::json!({ "type": "column", "children": [
            { "type": "textInput", "id": "owner", "label": "Owner", "default": "ops", "disabled": true },
            { "type": "textInput", "id": "note", "label": "Note", "required": true },
            { "type": "button", "id": "go", "label": "Hand over", "kind": "primary" } ] }));
        for _ in 0..3 {
            keys(&ctx, &mut app, vec![]);
        }
        // Tab from Note goes to Hand over, Dismiss, Later, and back to Note — never Owner.
        let first = ctx.memory(|m| m.focused());
        let mut seen = Vec::new();
        for _ in 0..4 {
            keys(&ctx, &mut app, vec![press(Key::Tab, Modifiers::NONE)]);
            seen.push(ctx.memory(|m| m.focused()));
        }
        assert_eq!(seen[3], first, "four stops: Note, Hand over, Dismiss, Later: {seen:?}");
        keys(&ctx, &mut app, vec![egui::Event::Text("on call until Friday".into()), press(Key::Enter, Modifiers::NONE)]);
        assert_eq!(requests(&app, "inbox/respond"), 1, "the opening focus was Note");
        let sent = deploy_answer(&app, &target).expect("sent");
        assert!(sent.contains("Note: on call until Friday"), "{sent}");
    }

    /// Review 2, round 4, item 1: what the keyboard gate held belongs to its pass. Esc closes
    /// Delete; an Esc and an Enter in the next frames (no dialog drawn) and empty frames after
    /// them; then Rename opens on empty input — it stays open, its title unsent: nothing held
    /// earlier is replayed into it.
    #[test]
    fn a_key_held_for_a_closed_dialog_never_reaches_a_later_one() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        let parser = threads::parser();
        app.apply(vec![Action::Open(threads::fix()), Action::OpenDelete(parser.clone())]);
        keys(&ctx, &mut app, vec![]);
        keys(&ctx, &mut app, vec![]);
        keys(&ctx, &mut app, vec![press(Key::Escape, Modifiers::NONE)]);
        assert!(app.ui.delete.is_none(), "Esc closed Delete");
        keys(&ctx, &mut app, vec![press(Key::Escape, Modifiers::NONE)]);
        keys(&ctx, &mut app, vec![press(Key::Enter, Modifiers::NONE)]);
        keys(&ctx, &mut app, vec![]);
        keys(&ctx, &mut app, vec![]);
        let renames = requests(&app, "thread/rename");
        app.ui.rename = Some((parser, "Parser, renamed".into()));
        for _ in 0..4 {
            keys(&ctx, &mut app, vec![]);
        }
        assert!(app.ui.rename.is_some(), "Rename stays open");
        assert_eq!(requests(&app, "thread/rename"), renames, "and sends nothing");
    }

    /// Review 2, round 4, item 1: every paste is gated — an image paste, a middle-click
    /// (PRIMARY) paste over the composer and a text paste under a dialog attach nothing to the
    /// composer and put nothing in it; the dialog stays open; modifier changes are held too.
    #[test]
    fn pastes_under_a_dialog_reach_nothing_under_it() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        let billing = threads::billing();
        app.apply(vec![Action::Open(billing.clone())]);
        for _ in 0..2 {
            keys(&ctx, &mut app, vec![]);
        }
        let d = DraftRef::Thread(billing);
        let composer = crate::composer::composer_id(&d);
        ctx.memory_mut(|m| m.request_focus(composer));
        keys(&ctx, &mut app, vec![]);
        let at = ctx.read_response(composer).map(|r| r.rect.center()).expect("the composer is drawn");
        let before = app.client.draft(&d).cloned();
        app.apply(vec![Action::OpenDelete(threads::parser())]);
        keys(&ctx, &mut app, vec![]);
        keys(&ctx, &mut app, vec![]);
        let image = std::sync::Arc::new(egui::ColorImage::filled([4, 4], egui::Color32::RED));
        keys(&ctx, &mut app, vec![
            egui::Event::ModifiersChanged(Modifiers::SHIFT),
            egui::Event::PointerMoved(at),
            egui::Event::PasteImage(image),
            egui::Event::MiddleClickPaste { pos: at, text: "from the primary selection".into() },
            egui::Event::Paste("pasted text".into()),
        ]);
        keys(&ctx, &mut app, vec![]);
        assert!(app.ui.delete.is_some(), "the dialog is still open");
        let after = app.client.draft(&d).cloned();
        assert_eq!(after.as_ref().map(|x| (&x.text, x.attachments.len())), before.as_ref().map(|x| (&x.text, x.attachments.len())), "the composer is untouched");
        assert!(after.is_none_or(|x| !x.text.contains("primary") && !x.text.contains("pasted")));
    }

    /// The many-actions fixtures: 28 integrator buttons, or one whose label is wider than any
    /// card (about 800 at the UI size).
    fn many_actions(long: bool) -> serde_json::Value {
        let mut children = vec![serde_json::json!({ "type": "text", "text": "The release candidate passed staging. What next?" })];
        if long {
            children.push(serde_json::json!({ "type": "button", "id": "ship", "kind": "primary",
                "label": "Ship to production now, then announce it in every release channel and page the on-call owner for each affected service" }));
            children.push(serde_json::json!({ "type": "button", "id": "hold", "label": "Hold" }));
        } else {
            for n in 0..28 {
                children.push(serde_json::json!({ "type": "button", "id": format!("a{n}"), "label": format!("Option {n} for this release"), "kind": if n == 0 { "primary" } else { "normal" } }));
            }
        }
        serde_json::json!({ "type": "column", "children": children })
    }

    /// Review 2, round 4, item 2: the footer is bounded in both axes. 28 integrator actions at
    /// 1400×900 and 960×600: the card stays in the window, the action area at most three rows
    /// (the rest scrolls), Dismiss and Later on its last row in sight; Tab reaches every action
    /// and each comes into view inside the card as it takes the focus.
    #[test]
    fn twenty_eight_actions_scroll_in_a_bounded_footer() {
        for size in [egui::vec2(1400.0, 900.0), egui::Vec2::from(crate::DESKTOP_SPLIT_FIXTURE_SIZE)] {
            let ctx = egui::Context::default();
            let mut app = demo_app(&ctx);
            open_inbox(&mut app, "Release 2.14", &many_actions(false));
            let window = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
            let frame = |app: &mut HirdApp, events: Vec<egui::Event>| window_frame(&ctx, app, egui::RawInput { screen_rect: Some(window), events, ..Default::default() });
            for _ in 0..3 {
                frame(&mut app, vec![]);
            }
            let part = |p: &str| crate::ux_dialog::part_rect(&ctx, "inbox", p);
            let card = part("card").expect("the card");
            assert!(window.contains_rect(card), "the card in the window at {size:?}: {card:?}");
            let (dismiss, later) = (part("action.dismiss").unwrap(), part("action.later").unwrap());
            assert!(card.contains_rect(dismiss) && card.contains_rect(later), "Dismiss and Later in sight at {size:?}");
            assert!((dismiss.top() - later.top()).abs() < 0.5, "on one row");
            let first = part("action.b:a0").unwrap();
            assert!(later.bottom() - first.top() <= 32.0 * 3.0 + 16.0 + 0.5, "the action area at most three rows at {size:?}: {first:?} … {later:?}");
            // Tab reaches every action in order, each brought into view in the card.
            let tab = egui::Event::Key { key: Key::Tab, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
            assert!(dialog_focus(&ctx, "inbox", "action.b:a0"), "it opens on its primary, the first action");
            let mut reached = vec![0];
            for _ in 0..40 {
                frame(&mut app, vec![tab.clone()]);
                frame(&mut app, vec![]);
                frame(&mut app, vec![]);
                let focused = ctx.memory(|m| m.focused());
                if let Some(n) = (0..28).find(|n| focused == Some(egui::Id::unique(("ux-dialog", "inbox")).with(format!("action.b:a{n}").as_str()))) {
                    let r = part(&format!("action.b:a{n}")).unwrap();
                    assert!(card.contains_rect(r) && r.bottom() <= dismiss.top() - 7.5, "a{n} in view above the pinned row at {size:?}: {r:?}");
                    if reached.last() != Some(&n) {
                        reached.push(n);
                    }
                }
                if focused == Some(egui::Id::unique(("ux-dialog", "inbox")).with("action.later")) {
                    break;
                }
            }
            assert_eq!(reached, (0..28).collect::<Vec<_>>(), "every action, in order, at {size:?}");
            assert_eq!(part("action.later"), Some(later), "Later never moved");
        }
    }

    /// Review 2, round 4, item 2: a label wider than the row wraps inside its button — at
    /// least 32 high, as wide as the row at most — and never leaves the card.
    #[test]
    fn a_label_wider_than_the_row_wraps_inside_its_button() {
        for size in [egui::vec2(1400.0, 900.0), egui::Vec2::from(crate::DESKTOP_SPLIT_FIXTURE_SIZE)] {
            let ctx = egui::Context::default();
            let mut app = demo_app(&ctx);
            open_inbox(&mut app, "Release 2.14", &many_actions(true));
            let window = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
            for _ in 0..3 {
                window_frame(&ctx, &mut app, egui::RawInput { screen_rect: Some(window), ..Default::default() });
            }
            let part = |p: &str| crate::ux_dialog::part_rect(&ctx, "inbox", p);
            let card = part("card").expect("the card");
            let ship = part("action.b:ship").expect("the long button");
            assert!(window.contains_rect(card), "the card in the window at {size:?}");
            assert!(card.contains_rect(ship), "inside the card at {size:?}: {ship:?} in {card:?}");
            assert!(ship.height() >= 52.0 - 0.5 && ship.width() <= card.width() - 48.0 + 0.5, "wrapped inside its button at {size:?}: {ship:?}");
            for p in ["action.b:hold", "action.dismiss", "action.later"] {
                assert!(card.contains_rect(part(p).unwrap()), "{p} in the card");
            }
        }
    }

    /// An assistive-technology action on the widget `id`.
    fn assistive(id: egui::Id, action: egui::accesskit::Action, value: Option<&str>) -> egui::Event {
        egui::Event::AccessKitActionRequest(egui::accesskit::ActionRequest {
            action,
            target_tree: egui::accesskit::TreeId::ROOT,
            target_node: id.accesskit_id(),
            data: value.map(|v| egui::accesskit::ActionData::Value(v.into())),
        })
    }

    fn reveal_dialog_rows(app: &mut HirdApp) {
        app.ui.sidebar_discovery.projects_open = true;
        for key in [threads::parser(), threads::handshake()] {
            let state = &app.client.state;
            let section = state.project_of(&key).map(|project| format!("g|p:{}", project.id))
                .or_else(|| hird_core::sidebar::section_of(state, app.ui.grouping, &key))
                .expect("dialog test row has a section");
            app.ui.sidebar_discovery.revealed_sections.insert(section);
        }
    }

    /// Review 2, round 5: assistive actions are scoped to the open dialog, as the pointer is.
    /// Under Delete, a Click on a sidebar row and a SetValue on the sidebar search change
    /// nothing (the thread stays, the search stays empty, the dialog stays open), and those
    /// widgets are hidden from the tree; a Click on the dialog's Cancel closes it.
    #[test]
    fn assistive_actions_under_a_dialog_reach_nothing_under_it() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut app = demo_app(&ctx);
        reveal_dialog_rows(&mut app);
        app.apply(vec![Action::Open(threads::fix())]);
        keys(&ctx, &mut app, vec![]);
        let parser = threads::parser();
        let section = crate::commander::sidebar_sections(&app).into_iter().find(|s| s.rows.iter().any(|r| r.key == parser)).expect("listed").id;
        let row = egui::Id::unique(("row", section.as_str(), parser.to_string()));
        let search = crate::sidebar::search_field_id();
        // Without a dialog the same actions reach them (the test addresses the right nodes).
        keys(&ctx, &mut app, vec![assistive(search, egui::accesskit::Action::SetValue, Some("bill"))]);
        assert_eq!(app.ui.search, "bill", "SetValue reaches the search without a dialog");
        app.ui.search.clear();
        keys(&ctx, &mut app, vec![]);
        // No warm-up: the first input after the opening already belongs to the dialog.
        let selected = app.client.state.selected_thread().cloned();
        app.apply(vec![Action::OpenDelete(threads::users())]);
        keys(&ctx, &mut app, vec![assistive(row, egui::accesskit::Action::Click, None)]);
        keys(&ctx, &mut app, vec![assistive(search, egui::accesskit::Action::SetValue, Some("parser"))]);
        keys(&ctx, &mut app, vec![]);
        assert_eq!(app.client.state.selected_thread().cloned(), selected, "the thread is unchanged");
        assert!(app.ui.search.is_empty(), "the search is empty");
        assert!(app.ui.delete.is_some(), "Delete is still open");
        let tree = accesskit_frame(&ctx, &mut app);
        let node = |id: egui::Id| tree.nodes.iter().find(|(n, _)| *n == id.accesskit_id()).map(|(_, n)| n.clone());
        assert!(node(row).is_some_and(|n| n.is_hidden()), "the row is not offered under the dialog");
        let cancel = egui::Id::unique(("ux-dialog", "delete")).with("action.cancel");
        assert!(node(cancel).is_some_and(|n| !n.is_hidden()), "the dialog's own controls are");
        keys(&ctx, &mut app, vec![assistive(cancel, egui::accesskit::Action::Click, None)]);
        keys(&ctx, &mut app, vec![]);
        assert!(app.ui.delete.is_none(), "Click on Cancel closes it");
    }

    /// Review 2, round 6: a dialog owns the input from the pass its opening takes effect, not
    /// from its first paint. Delete opened from its row menu (Shift+F10, End, Enter); the very
    /// next input carries a Click on another row, a SetValue on the composer and F2: the
    /// thread, the draft and the dialog are unchanged.
    #[test]
    fn the_input_after_the_opening_is_the_dialogs() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut app = demo_app(&ctx);
        reveal_dialog_rows(&mut app);
        let fix = threads::fix();
        app.apply(vec![Action::Open(fix.clone())]);
        keys(&ctx, &mut app, vec![]);
        let d = DraftRef::Thread(fix.clone());
        let composer = crate::composer::composer_id(&d);
        ctx.memory_mut(|m| m.request_focus(composer));
        keys(&ctx, &mut app, vec![]);
        keys(&ctx, &mut app, vec![egui::Event::Text("Original unsent draft".into())]);
        let draft = app.client.draft(&d).map(|x| x.text.clone());
        assert_eq!(draft.as_deref(), Some("Original unsent draft"));
        let parser = threads::parser();
        let section = crate::commander::sidebar_sections(&app).into_iter().find(|s| s.rows.iter().any(|r| r.key == parser)).expect("listed").id;
        let row = egui::Id::unique(("row", section.as_str(), parser.to_string()));
        ctx.memory_mut(|m| m.request_focus(row));
        keys(&ctx, &mut app, vec![]);
        keys(&ctx, &mut app, vec![press(Key::F10, Modifiers::SHIFT)]);
        keys(&ctx, &mut app, vec![press(Key::End, Modifiers::NONE)]);
        keys(&ctx, &mut app, vec![press(Key::Enter, Modifiers::NONE)]);
        assert!(app.ui.delete.is_some(), "Delete is open (not yet painted)");
        let handshake = threads::handshake();
        let other = crate::commander::sidebar_sections(&app).into_iter().find(|s| s.rows.iter().any(|r| r.key == handshake)).expect("listed").id;
        let other_row = egui::Id::unique(("row", other.as_str(), handshake.to_string()));
        keys(&ctx, &mut app, vec![
            assistive(other_row, egui::accesskit::Action::Click, None),
            assistive(composer, egui::accesskit::Action::SetValue, Some("Late value")),
            press(Key::F2, Modifiers::NONE),
        ]);
        keys(&ctx, &mut app, vec![]);
        assert_eq!(app.client.state.selected_thread(), Some(&fix), "the thread is unchanged");
        assert_eq!(app.client.draft(&d).map(|x| x.text.clone()), draft, "the draft is unchanged");
        assert!(app.ui.delete.is_some() && app.ui.rename.is_none(), "Delete open, nothing else");
    }

    /// A terminal session on `key` with a multi-line paste waiting for its question.
    fn pending_paste(app: &mut HirdApp, key: &ThreadKey) -> u64 {
        let sid = app.browsers.terms.insert(key, None, "/work".into());
        app.browsers.terms.detach_demo(sid);
        app.browsers.terms.get_mut(sid).unwrap().paste_confirm = Some("ls\nrm -rf build\n".into());
        sid
    }

    /// Review 2, round 7: a pending dialog off screen does not weaken another's opening pass.
    /// A terminal tab on the parser thread waits on its paste question while fix is selected;
    /// Delete opens from its row menu, and the very next input carries a Click on another
    /// row, a SetValue on the composer and F2: nothing changes, and the paste stays pending.
    #[test]
    fn a_hidden_pending_dialog_does_not_weaken_an_opening() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut app = demo_app(&ctx);
        reveal_dialog_rows(&mut app);
        let fix = threads::fix();
        let parser = threads::parser();
        let sid = pending_paste(&mut app, &parser);
        let tab = app.browsers.insert(&parser);
        app.browsers.tab_mut(&parser, tab).unwrap().kind = crate::file_pane::TabKind::Terminal(sid);
        app.apply(vec![Action::Open(fix.clone())]);
        keys(&ctx, &mut app, vec![]);
        let d = DraftRef::Thread(fix.clone());
        let composer = crate::composer::composer_id(&d);
        ctx.memory_mut(|m| m.request_focus(composer));
        keys(&ctx, &mut app, vec![]);
        keys(&ctx, &mut app, vec![egui::Event::Text("Original unsent draft".into())]);
        let draft = app.client.draft(&d).map(|x| x.text.clone());
        assert_eq!(draft.as_deref(), Some("Original unsent draft"), "the hidden question leaves the keyboard to the window");
        let section = crate::commander::sidebar_sections(&app).into_iter().find(|s| s.rows.iter().any(|r| r.key == parser)).expect("listed").id;
        let row = egui::Id::unique(("row", section.as_str(), parser.to_string()));
        ctx.memory_mut(|m| m.request_focus(row));
        keys(&ctx, &mut app, vec![]);
        keys(&ctx, &mut app, vec![press(Key::F10, Modifiers::SHIFT)]);
        keys(&ctx, &mut app, vec![press(Key::End, Modifiers::NONE)]);
        keys(&ctx, &mut app, vec![press(Key::Enter, Modifiers::NONE)]);
        assert!(app.ui.delete.is_some(), "Delete is open (not yet painted)");
        let handshake = threads::handshake();
        let other = crate::commander::sidebar_sections(&app).into_iter().find(|s| s.rows.iter().any(|r| r.key == handshake)).expect("listed").id;
        let other_row = egui::Id::unique(("row", other.as_str(), handshake.to_string()));
        keys(&ctx, &mut app, vec![
            assistive(other_row, egui::accesskit::Action::Click, None),
            assistive(composer, egui::accesskit::Action::SetValue, Some("Late value")),
            press(Key::F2, Modifiers::NONE),
        ]);
        keys(&ctx, &mut app, vec![]);
        assert_eq!(app.client.state.selected_thread(), Some(&fix), "the thread is unchanged");
        assert_eq!(app.client.draft(&d).map(|x| x.text.clone()), draft, "the draft is unchanged");
        assert!(app.ui.delete.is_some() && app.ui.rename.is_none(), "Delete open, nothing else");
        assert!(app.browsers.terms.asks_paste(sid), "the hidden paste is still pending");
    }

    /// Review 2, round 7: a pending dialog off screen leaves the window its keyboard. The
    /// parser thread's terminal tab waits on its paste question while fix is selected: typing
    /// reaches the composer, Ctrl+Space opens the Commander, and an assistive SetValue reaches
    /// the sidebar search.
    #[test]
    fn a_hidden_pending_dialog_leaves_the_keyboard_to_the_window() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut app = demo_app(&ctx);
        let fix = threads::fix();
        let parser = threads::parser();
        let sid = pending_paste(&mut app, &parser);
        let tab = app.browsers.insert(&parser);
        app.browsers.tab_mut(&parser, tab).unwrap().kind = crate::file_pane::TabKind::Terminal(sid);
        app.apply(vec![Action::Open(fix.clone())]);
        keys(&ctx, &mut app, vec![]);
        let d = DraftRef::Thread(fix);
        ctx.memory_mut(|m| m.request_focus(crate::composer::composer_id(&d)));
        keys(&ctx, &mut app, vec![]);
        keys(&ctx, &mut app, vec![egui::Event::Text("typed".into())]);
        assert_eq!(app.client.draft(&d).map(|x| x.text.clone()).as_deref(), Some("typed"), "the composer has the keys");
        keys(&ctx, &mut app, vec![assistive(crate::sidebar::search_field_id(), egui::accesskit::Action::SetValue, Some("bill"))]);
        assert_eq!(app.ui.search, "bill", "assistive actions reach the window");
        keys(&ctx, &mut app, vec![press(Key::Space, CTRL)]);
        assert!(app.ui.commander.is_some(), "and its shortcuts");
        assert!(app.browsers.terms.asks_paste(sid), "the paste still waits, off screen");
    }

    /// Review 2, round 7: a pending dialog that comes on screen owns the input from the pass
    /// its pane appears in. Fix's terminal panel is closed with a paste waiting; one batch
    /// opens the panel (Ctrl+`) and types "x": the shell gets nothing, the composer nothing,
    /// and the paste question is shown.
    #[test]
    fn a_pending_dialog_owns_the_input_from_the_pass_its_pane_appears() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        let fix = threads::fix();
        let sid = pending_paste(&mut app, &fix);
        with_terminals(&mut app, &fix);
        app.browsers.terms.panels.insert(fix.clone(), crate::terminal::Panel { tabs: vec![sid], active: sid, open: false, maximised: false });
        app.apply(vec![Action::Open(fix.clone())]);
        keys(&ctx, &mut app, vec![]);
        let d = DraftRef::Thread(fix.clone());
        let composer = crate::composer::composer_id(&d);
        ctx.memory_mut(|m| m.request_focus(composer));
        keys(&ctx, &mut app, vec![]);
        // Hidden, it leaves the keyboard to the window.
        keys(&ctx, &mut app, vec![egui::Event::Text("ok".into())]);
        assert_eq!(app.client.draft(&d).map(|x| x.text.clone()).as_deref(), Some("ok"));
        let typed_before = app.browsers.terms.get(sid).unwrap().last_key;
        keys(&ctx, &mut app, vec![press(Key::Backtick, CTRL), egui::Event::Text("x".into())]);
        keys(&ctx, &mut app, vec![]);
        assert!(app.browsers.terms.panel_open(&fix), "the panel is open");
        assert_eq!(app.browsers.terms.get(sid).unwrap().last_key, typed_before, "the shell got no key");
        assert_eq!(app.client.draft(&d).map(|x| x.text.clone()).as_deref(), Some("ok"), "nor the composer");
        assert!(app.browsers.terms.asks_paste(sid), "the paste still waits on its question");
        assert!(crate::ux_dialog::part_rect(&ctx, "paste", "title").is_some(), "the question is shown");
        assert!(ctx.memory(|m| m.focused()).is_some_and(|f| f == egui::Id::unique(("ux-dialog", "paste")).with("action.cancel")), "and has the focus");
    }

    #[test]
    fn terminal_shortcut_and_icon_work_without_a_started_thread() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        let fix = threads::fix();
        with_terminals(&mut app, &fix);
        crate::anchors::enable(true);
        let id = app.client.new_thread(fix.target.clone(), Some(hird_protocol::TargetPath::new("/work")));
        app.show_new_draft(id);
        for _ in 0..4 {
            keys(&ctx, &mut app, vec![]);
        }
        let key = crate::commander::selected_terminal_key(&app).unwrap();
        assert!(crate::anchors::snapshot(&ctx).contains_key("composer.controls.terminal"), "selection {:?}, surface {:?}, anchors {:?}", app.client.state.selection, app.surface(), crate::anchors::snapshot(&ctx).keys().collect::<Vec<_>>());
        keys(&ctx, &mut app, vec![press(Key::Backtick, CTRL)]);
        keys(&ctx, &mut app, vec![]);
        assert!(app.browsers.terms.panel_open(&key));
        assert_eq!(app.client.state.selection, hird_core::state::Selection::NewThread(id));
        keys(&ctx, &mut app, vec![press(Key::Backtick, CTRL)]);
        assert!(!app.browsers.terms.panel_open(&key));

        app.client.state.selection = hird_core::state::Selection::None;
        keys(&ctx, &mut app, vec![]);
        let key = crate::commander::selected_terminal_key(&app).unwrap();
        keys(&ctx, &mut app, vec![press(Key::Backtick, CTRL)]);
        keys(&ctx, &mut app, vec![]);
        assert!(app.browsers.terms.panel_open(&key));
        assert_eq!(app.client.state.selection, hird_core::state::Selection::None);
    }

    /// The machine of `key` offers terminals (the terminal toggle's own condition).
    fn with_terminals(app: &mut HirdApp, key: &ThreadKey) {
        for t in app.client.state.targets.iter_mut().filter(|t| t.entry.id == key.target) {
            t.entry.state.daemon = Some(hird_protocol::attach::DaemonSummary {
                build: "test".into(),
                older: false,
                schema_hash_matches: true,
                can_update: false,
                port_forward: false,
                file_view: false, file_bytes: false,
                terminal: true,
                budget_time_limit: false,
                project_clone: false, projects_folder: false,
                worktrees: false, target_browser: false, target_browser_suggest: false,
                worktree_base: false, schedules: false, schedule_forge_events: false, dashboards: false,
            remote_desktop: false, tailnet_enroll: false,
                terminal_unavailable_reason: None,
            });
        }
    }

    /// One frame of raw `events` through the window (and its input hook).
    fn raw(ctx: &egui::Context, app: &mut HirdApp, events: Vec<egui::Event>) {
        window_frame(ctx, app, egui::RawInput { screen_rect: screen(), events, ..Default::default() });
    }

    fn button(at: egui::Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE }
    }

    /// Fix selected with its terminal panel closed and a paste waiting on its question; the
    /// composer holds "ok". Returns the session and where the composer's terminal button is.
    fn hidden_paste_on_fix(ctx: &egui::Context, app: &mut HirdApp) -> (u64, egui::Pos2) {
        crate::anchors::enable(true);
        let fix = threads::fix();
        with_terminals(app, &fix);
        let sid = pending_paste(app, &fix);
        app.browsers.terms.panels.insert(fix.clone(), crate::terminal::Panel { tabs: vec![sid], active: sid, open: false, maximised: false });
        app.apply(vec![Action::Open(fix.clone())]);
        keys(ctx, app, vec![]);
        let d = DraftRef::Thread(fix);
        ctx.memory_mut(|m| m.request_focus(crate::composer::composer_id(&d)));
        keys(ctx, app, vec![]);
        keys(ctx, app, vec![egui::Event::Text("ok".into())]);
        keys(ctx, app, vec![]);
        let at = crate::anchors::snapshot(ctx).get("composer.controls.terminal").map(|a| a.visual.center()).expect("the terminal button is drawn");
        (sid, at)
    }

    fn paste_cancel_focused(ctx: &egui::Context) -> bool {
        ctx.memory(|m| m.focused()) == Some(egui::Id::unique(("ux-dialog", "paste")).with("action.cancel"))
    }

    /// Review 2, round 8: a click takes effect before the input after it in the same batch.
    /// With a paste pending on fix's closed panel, the composer's terminal button is pressed;
    /// its release comes with Ctrl+Down (then, separately, with Ctrl+Space) in one batch. The
    /// panel opens on fix, the thread stays, no Commander opens, and the question has Cancel.
    #[test]
    fn a_shortcut_after_a_revealing_click_is_the_dialogs() {
        for chord in [press(Key::ArrowDown, CTRL), press(Key::Space, CTRL)] {
            let ctx = egui::Context::default();
            let mut app = demo_app(&ctx);
            let (sid, at) = hidden_paste_on_fix(&ctx, &mut app);
            let fix = threads::fix();
            raw(&ctx, &mut app, vec![egui::Event::PointerMoved(at), button(at, true)]);
            raw(&ctx, &mut app, vec![button(at, false), chord.clone()]);
            raw(&ctx, &mut app, vec![]);
            assert!(app.browsers.terms.panel_open(&fix), "the panel opened on fix");
            assert_eq!(app.client.state.selected_thread(), Some(&fix), "the thread stays ({chord:?})");
            assert!(app.ui.commander.is_none(), "no Commander ({chord:?})");
            assert!(app.browsers.terms.asks_paste(sid) && paste_cancel_focused(&ctx), "the question has Cancel ({chord:?})");
        }
    }

    /// Review 2, round 8: the release with a plain "x" in one batch: neither the composer nor
    /// the shell gets it, and the question's first paint already has Cancel focused.
    #[test]
    fn a_key_after_a_revealing_click_reaches_neither_composer_nor_shell() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        let (sid, at) = hidden_paste_on_fix(&ctx, &mut app);
        let fix = threads::fix();
        let d = DraftRef::Thread(fix.clone());
        let typed_before = app.browsers.terms.get(sid).unwrap().last_key;
        raw(&ctx, &mut app, vec![egui::Event::PointerMoved(at), button(at, true)]);
        raw(&ctx, &mut app, vec![button(at, false), egui::Event::Text("x".into())]);
        assert!(app.browsers.terms.panel_open(&fix), "the click opened the panel");
        // The click's own frame: its later pass already paints the question.
        assert!(crate::ux_dialog::part_rect(&ctx, "paste", "title").is_some(), "painted in the click's frame");
        assert!(paste_cancel_focused(&ctx), "with Cancel focused on its first paint");
        assert_eq!(app.client.draft(&d).map(|x| x.text.clone()).as_deref(), Some("ok"), "the composer got nothing");
        assert_eq!(app.browsers.terms.get(sid).unwrap().last_key, typed_before, "nor the shell");
    }

    /// Review 2, round 8: a dialog opened by a pointer (the row menu's Delete…, clicked) owns
    /// the key that came with the click's release: Ctrl+Down does not switch the thread.
    #[test]
    fn a_key_after_a_click_that_opens_a_dialog_is_the_dialogs() {
        let ctx = egui::Context::default();
        crate::anchors::enable(true);
        let mut app = demo_app(&ctx);
        reveal_dialog_rows(&mut app);
        let fix = threads::fix();
        app.apply(vec![Action::Open(fix.clone())]);
        keys(&ctx, &mut app, vec![]);
        let parser = threads::parser();
        click_row(&ctx, &mut app, &parser, egui::PointerButton::Secondary, Modifiers::NONE);
        raw(&ctx, &mut app, vec![]);
        let at = crate::anchors::snapshot(&ctx).get("menu.item.delete").map(|a| a.visual.center()).expect("the row menu's Delete…");
        raw(&ctx, &mut app, vec![egui::Event::PointerMoved(at), button(at, true)]);
        raw(&ctx, &mut app, vec![button(at, false), press(Key::ArrowDown, CTRL), press(Key::F2, Modifiers::NONE)]);
        raw(&ctx, &mut app, vec![]);
        assert!(app.ui.delete.is_some(), "Delete… opened its confirmation");
        assert_eq!(app.client.state.selected_thread(), Some(&fix), "the thread stays");
        assert!(app.ui.rename.is_none(), "F2 did nothing under it");
        assert!(dialog_focus(&ctx, "delete", "action.cancel"), "Delete has Cancel");
    }

    /// Review 2, rounds 8 and 10: ordinary typing after a click in the same batch reaches its
    /// field in that frame, in order (input is never reordered).
    #[test]
    fn typing_after_a_click_in_one_batch_reaches_its_field_in_order() {
        let ctx = egui::Context::default();
        crate::anchors::enable(true);
        let mut app = demo_app(&ctx);
        let fix = threads::fix();
        app.apply(vec![Action::Open(fix.clone())]);
        keys(&ctx, &mut app, vec![]);
        keys(&ctx, &mut app, vec![]);
        let d = DraftRef::Thread(fix);
        let at = ctx.read_response(crate::composer::composer_id(&d)).map(|r| r.rect.center()).expect("the composer");
        raw(&ctx, &mut app, vec![egui::Event::PointerMoved(at), button(at, true)]);
        raw(&ctx, &mut app, vec![button(at, false), egui::Event::Text("a".into()), egui::Event::Text("b".into()), egui::Event::Text("c".into())]);
        assert_eq!(app.client.draft(&d).map(|x| x.text.clone()).as_deref(), Some("abc"), "in the same frame, in order");
        raw(&ctx, &mut app, vec![egui::Event::Text("d".into())]);
        assert_eq!(app.client.draft(&d).map(|x| x.text.clone()).as_deref(), Some("abcd"));
    }

    /// Fix open with its composer and the sidebar search drawn: their centres.
    fn composer_and_search(ctx: &egui::Context, app: &mut HirdApp) -> (DraftRef, egui::Pos2, egui::Pos2) {
        let fix = threads::fix();
        app.apply(vec![Action::Open(fix.clone())]);
        keys(ctx, app, vec![]);
        keys(ctx, app, vec![]);
        let d = DraftRef::Thread(fix);
        let composer = ctx.read_response(crate::composer::composer_id(&d)).map(|r| r.rect.center()).expect("the composer");
        let search = ctx.read_response(crate::sidebar::search_field_id()).map(|r| r.rect.center()).expect("the search");
        (d, composer, search)
    }

    /// Review 2, round 9: deferred input is delivered before a later click can move the focus.
    /// Press the composer; its release with "a"; the next frame a press on Search; its release
    /// with "b": the composer has "a", Search has "b".
    #[test]
    fn deferred_typing_lands_before_the_next_click_moves_the_focus() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        let (d, composer, search) = composer_and_search(&ctx, &mut app);
        raw(&ctx, &mut app, vec![egui::Event::PointerMoved(composer), button(composer, true)]);
        raw(&ctx, &mut app, vec![button(composer, false), egui::Event::Text("a".into())]);
        raw(&ctx, &mut app, vec![egui::Event::PointerMoved(search), button(search, true)]);
        raw(&ctx, &mut app, vec![button(search, false), egui::Event::Text("b".into())]);
        for _ in 0..3 {
            raw(&ctx, &mut app, vec![]);
        }
        assert_eq!(app.client.draft(&d).map(|x| x.text.clone()).as_deref(), Some("a"), "the composer has its letter");
        assert_eq!(app.ui.search, "b", "Search has its letter");
    }

    /// Review 2, rounds 11 and 13: the original three batches, each a whole click and a letter
    /// in one frame (move, press, release, text), alternating composer, Search, composer. On
    /// `main` (plain egui order) and on 91016cc both fields end empty: egui does not give a
    /// letter to a field a click focused in the same pass. Here the input queue delivers the
    /// letter after the click has taken effect (`input_queue`): composer "ac", Search "b".
    #[test]
    fn a_whole_click_and_a_letter_in_one_frame_reach_the_clicked_field() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        let (d, composer, search) = composer_and_search(&ctx, &mut app);
        for (at, t) in [(composer, "a"), (search, "b"), (composer, "c")] {
            raw(&ctx, &mut app, vec![egui::Event::PointerMoved(at), button(at, true), button(at, false), egui::Event::Text(t.into())]);
        }
        for _ in 0..6 {
            raw(&ctx, &mut app, vec![]);
        }
        assert_eq!(app.client.draft(&d).map(|x| x.text.clone()).as_deref(), Some("ac"), "better than main (\"\")");
        assert_eq!(app.ui.search, "b", "better than main (\"\")");
    }

    /// Review 2, round 9: three click-and-type pairs in consecutive frames, alternating fields
    /// (a press, then its release with a letter): every letter reaches the field clicked
    /// before it.
    #[test]
    fn alternating_clicks_and_typing_in_consecutive_frames_keep_every_letter() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        let (d, composer, search) = composer_and_search(&ctx, &mut app);
        // Each pair is a press, then its release with the letter, in the next frame.
        for (at, t) in [(composer, "a"), (search, "b"), (composer, "c")] {
            raw(&ctx, &mut app, vec![egui::Event::PointerMoved(at), button(at, true)]);
            raw(&ctx, &mut app, vec![button(at, false), egui::Event::Text(t.into())]);
        }
        for _ in 0..6 {
            raw(&ctx, &mut app, vec![]);
        }
        assert_eq!(app.client.draft(&d).map(|x| x.text.clone()).as_deref(), Some("ac"), "the composer's letters, in order");
        assert_eq!(app.ui.search, "b");
    }

    /// Review 2, round 9: typing with no click is never deferred — it lands in the frame it
    /// arrives in (counted in frames, not time), keys with modifiers and releases included.
    #[test]
    fn typing_without_a_click_is_never_deferred() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        let (d, composer, _) = composer_and_search(&ctx, &mut app);
        raw(&ctx, &mut app, vec![egui::Event::PointerMoved(composer), button(composer, true)]);
        raw(&ctx, &mut app, vec![button(composer, false)]);
        for (n, t) in ["a", "b", "c"].iter().enumerate() {
            raw(&ctx, &mut app, vec![
                egui::Event::ModifiersChanged(Modifiers::SHIFT),
                egui::Event::Text((*t).into()),
                egui::Event::Key { key: Key::A, physical_key: None, pressed: false, repeat: false, modifiers: Modifiers::SHIFT },
                egui::Event::ModifiersChanged(Modifiers::NONE),
            ]);
            assert_eq!(app.client.draft(&d).map(|x| x.text.chars().count()), Some(n + 1), "frame {n}: the letter landed in its own frame");
        }
    }


    /// Review 2, round 10: the reviewer's ten frames at 20 fps. Right repeats in frames 0, 2,
    /// 4, 6, 8; composer clicks pressed/released in 0/1 and 3/5; the terminal button pressed in
    /// 7 and released in 9, with Right's release and Ctrl+Down after it. The panel opens on
    /// fix, fix stays selected, and the question is on screen with Cancel.
    #[test]
    fn a_shortcut_after_a_revealing_click_at_a_human_pace_is_the_dialogs() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        let (sid, terminal) = hidden_paste_on_fix(&ctx, &mut app);
        let fix = threads::fix();
        let composer = ctx.read_response(crate::composer::composer_id(&DraftRef::Thread(fix.clone()))).map(|r| r.rect.center()).expect("the composer");
        let right = |repeat: bool| egui::Event::Key { key: Key::ArrowRight, physical_key: None, pressed: true, repeat, modifiers: Modifiers::NONE };
        let frames: Vec<Vec<egui::Event>> = vec![
            vec![egui::Event::PointerMoved(composer), button(composer, true), right(false)],
            vec![button(composer, false)],
            vec![right(true)],
            vec![button(composer, true)],
            vec![right(true)],
            vec![button(composer, false)],
            vec![right(true)],
            vec![egui::Event::PointerMoved(terminal), button(terminal, true)],
            vec![right(true)],
            vec![
                egui::Event::Key { key: Key::ArrowRight, physical_key: None, pressed: false, repeat: false, modifiers: Modifiers::NONE },
                button(terminal, false),
                press(Key::ArrowDown, CTRL),
            ],
        ];
        for events in frames {
            raw(&ctx, &mut app, events);
        }
        raw(&ctx, &mut app, vec![]);
        raw(&ctx, &mut app, vec![]);
        assert!(app.browsers.terms.panel_open(&fix), "the panel opened on fix");
        assert_eq!(app.client.state.selected_thread(), Some(&fix), "fix stays selected");
        assert!(crate::ux_dialog::part_rect(&ctx, "paste", "title").is_some() && paste_cancel_focused(&ctx), "the question is on screen, with Cancel");
        assert!(app.browsers.terms.asks_paste(sid));
    }

    /// Review 2, round 10: a click is handled with its own modifiers. Shift held through the
    /// parser row's press and release, then Shift-up and a letter in the release's batch: the
    /// range from fix to parser is selected (four rows) and fix stays open.
    #[test]
    fn a_shift_click_keeps_its_shift_when_shift_is_released_in_the_same_batch() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        reveal_dialog_rows(&mut app);
        let fix = threads::fix();
        app.apply(vec![Action::Open(fix.clone())]);
        keys(&ctx, &mut app, vec![]);
        keys(&ctx, &mut app, vec![]);
        let parser = threads::parser();
        let at = app.ui.list_rows.iter().find(|(k, _)| *k == parser).map(|(_, r)| r.center()).expect("the parser row");
        let shift_button = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::SHIFT };
        raw(&ctx, &mut app, vec![egui::Event::ModifiersChanged(Modifiers::SHIFT), egui::Event::PointerMoved(at)]);
        raw(&ctx, &mut app, vec![shift_button(true)]);
        raw(&ctx, &mut app, vec![shift_button(false), egui::Event::ModifiersChanged(Modifiers::NONE), egui::Event::Text("x".into())]);
        raw(&ctx, &mut app, vec![]);
        assert_eq!(app.client.state.selected_thread(), Some(&fix), "fix stays open");
        assert_eq!(app.ui.list_sel.len(), 4, "the range fix…parser is selected");
    }

    /// Review 2, round 11: a shortcut acting after a click acts on the click's target. Fix
    /// and parser each have two full-screen tabs (fix on its first, parser on its first);
    /// a click on the parser row with Ctrl+Tab in its release batch selects parser and cycles
    /// parser's tabs — not fix's — exactly as Ctrl+Tab one frame later does.
    #[test]
    fn a_shortcut_after_a_click_acts_on_the_clicks_target() {
        for same_batch in [true, false] {
            let ctx = egui::Context::default();
            let mut app = demo_app(&ctx);
            reveal_dialog_rows(&mut app);
            let (fix, parser) = (threads::fix(), threads::parser());
            let mut tabs = Vec::new();
            for key in [&fix, &parser] {
                let first = app.browsers.insert(key);
                let second = app.browsers.insert(key);
                app.browsers.select(key, first);
                app.browsers.set_full_screen(key, true);
                tabs.push((first, second));
            }
            app.apply(vec![Action::Open(fix.clone())]);
            keys(&ctx, &mut app, vec![]);
            keys(&ctx, &mut app, vec![]);
            let at = app.ui.list_rows.iter().find(|(k, _)| *k == parser).map(|(_, r)| r.center()).expect("the parser row");
            let tab = egui::Event::Key { key: Key::Tab, physical_key: None, pressed: true, repeat: false, modifiers: CTRL };
            raw(&ctx, &mut app, vec![egui::Event::PointerMoved(at), button(at, true)]);
            if same_batch {
                raw(&ctx, &mut app, vec![button(at, false), tab]);
            } else {
                raw(&ctx, &mut app, vec![button(at, false)]);
                raw(&ctx, &mut app, vec![tab]);
            }
            raw(&ctx, &mut app, vec![]);
            assert_eq!(app.client.state.selected_thread(), Some(&parser), "parser is selected");
            let active = |k: &ThreadKey| app.browsers.areas[k].active;
            assert_eq!((active(&fix), active(&parser)), (tabs[0].0, tabs[1].1), "fix keeps its tab, parser's cycles (same batch: {same_batch})");
        }
    }

    /// Review 2, round 11 (the audit): a command that acts after a click resolves its thread
    /// when it acts. A click on the parser row with F2 (Rename) in its release batch renames
    /// parser — the thread the click selected — not fix.
    #[test]
    fn a_command_after_a_click_resolves_its_thread_when_it_acts() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        reveal_dialog_rows(&mut app);
        let (fix, parser) = (threads::fix(), threads::parser());
        app.apply(vec![Action::Open(fix)]);
        keys(&ctx, &mut app, vec![]);
        keys(&ctx, &mut app, vec![]);
        let at = app.ui.list_rows.iter().find(|(k, _)| *k == parser).map(|(_, r)| r.center()).expect("the parser row");
        raw(&ctx, &mut app, vec![egui::Event::PointerMoved(at), button(at, true)]);
        raw(&ctx, &mut app, vec![button(at, false), press(Key::F2, Modifiers::NONE)]);
        raw(&ctx, &mut app, vec![]);
        assert_eq!(app.client.state.selected_thread(), Some(&parser));
        assert_eq!(app.ui.rename.as_ref().map(|(k, _)| k), Some(&parser), "Rename is for parser");
    }

    /// Fix open, its composer and Search drawn, clipboard reads held until the test answers.
    fn held_paste_fixture(ctx: &egui::Context, app: &mut HirdApp) -> (DraftRef, egui::Pos2, egui::Pos2) {
        app.files.held_pastes = Some(std::collections::VecDeque::new());
        composer_and_search(ctx, app)
    }

    fn click(ctx: &egui::Context, app: &mut HirdApp, at: egui::Pos2) {
        raw(ctx, app, vec![egui::Event::PointerMoved(at), button(at, true)]);
        raw(ctx, app, vec![button(at, false)]);
    }

    /// P607: the sidebar's New opens a menu — Thread, then Project, whose submenu lists the
    /// targets. Hovering Project opens it; a connected target opens Create project on it, at
    /// its home. The keyboard: Right enters the submenu, Left and Esc leave only it, Enter
    /// chooses. The collapsed strip's `+` opens the same menu.
    #[test]
    fn new_opens_a_menu_with_thread_and_a_project_submenu_of_targets() {
        use hird_core::state::Selection;
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        crate::anchors::enable(true);
        for _ in 0..2 {
            raw(&ctx, &mut app, vec![]);
        }
        let anchors = || crate::anchors::snapshot(&ctx);
        let at = |id: &str| anchors()[id].hit.unwrap().center();
        let targets = hird_core::sidebar::new_project_targets(&app.client.state);
        let on = targets.iter().find(|t| t.reason.is_none()).expect("a connected demo target").clone();
        let item = |t: &hird_core::sidebar::NewProjectTarget| format!("menu.item.{}", t.id());
        let open_menu = |app: &mut HirdApp| {
            click(&ctx, app, at("sidebar.bar.new"));
            raw(&ctx, app, vec![]);
        };

        // The pointer: hover Project, then a target.
        open_menu(&mut app);
        assert!(anchors().contains_key("menu.item.new.thread") && anchors().contains_key("menu.item.new.project"));
        assert!(!anchors().contains_key(&item(&on)), "the targets wait for the submenu");
        let project = at("menu.item.new.project");
        raw(&ctx, &mut app, vec![egui::Event::PointerMoved(project)]);
        raw(&ctx, &mut app, vec![]);
        for t in &targets {
            assert!(anchors().contains_key(&item(t)), "a row for {}", t.label);
        }
        let row = anchors()[&item(&on)].hit.unwrap();
        assert!(row.left() > anchors()["menu.item.new.project"].hit.unwrap().right(), "beside the menu, on its right");
        assert!(app.ui.create_project.is_none(), "opening the submenu chooses nothing");
        raw(&ctx, &mut app, vec![egui::Event::PointerMoved(egui::pos2(project.x + 60.0, project.y))]);
        click(&ctx, &mut app, row.center());
        raw(&ctx, &mut app, vec![]);
        let d = app.ui.create_project.as_ref().expect("Create project opened");
        assert_eq!((&d.target, d.folder.as_str(), d.for_draft), (&on.target, "~", None));
        assert!(!anchors().contains_key("menu.item.new.thread"), "the menu closed");

        // The keyboard: Down to Project, Right into it, Left and Esc out of it, Enter chooses.
        app.ui.create_project = None;
        raw(&ctx, &mut app, vec![]);
        open_menu(&mut app);
        raw(&ctx, &mut app, vec![press(Key::ArrowDown, Modifiers::NONE)]);
        raw(&ctx, &mut app, vec![press(Key::ArrowRight, Modifiers::NONE)]);
        raw(&ctx, &mut app, vec![]);
        assert!(anchors().contains_key(&item(&on)), "Right opens the submenu");
        raw(&ctx, &mut app, vec![press(Key::ArrowLeft, Modifiers::NONE)]);
        raw(&ctx, &mut app, vec![]);
        assert!(!anchors().contains_key(&item(&on)), "Left closes only the submenu");
        assert!(anchors().contains_key("menu.item.new.project"), "the menu stays open");
        raw(&ctx, &mut app, vec![press(Key::ArrowRight, Modifiers::NONE)]);
        raw(&ctx, &mut app, vec![press(Key::Escape, Modifiers::NONE)]);
        raw(&ctx, &mut app, vec![]);
        assert!(!anchors().contains_key(&item(&on)) && anchors().contains_key("menu.item.new.project"), "Esc closes only the submenu");
        raw(&ctx, &mut app, vec![press(Key::Enter, Modifiers::NONE)]);
        raw(&ctx, &mut app, vec![]);
        assert!(anchors().contains_key(&item(&targets[0])), "Enter on Project opens it too");
        assert!(app.ui.create_project.is_none());
        let first = targets.iter().find(|t| t.reason.is_none()).unwrap();
        raw(&ctx, &mut app, vec![press(Key::Enter, Modifiers::NONE)]);
        raw(&ctx, &mut app, vec![]);
        assert_eq!(app.ui.create_project.as_ref().map(|d| &d.target), Some(&first.target), "Enter chooses the first connected target");

        // Thread starts a draft.
        app.ui.create_project = None;
        raw(&ctx, &mut app, vec![]);
        open_menu(&mut app);
        click(&ctx, &mut app, at("menu.item.new.thread"));
        raw(&ctx, &mut app, vec![]);
        assert!(matches!(app.client.state.selection, Selection::NewThread(_)), "Thread starts a draft");
        assert!(app.ui.create_project.is_none());

        // The collapsed strip's + opens the same menu.
        app.ui.sidebar.toggle();
        for _ in 0..3 {
            raw(&ctx, &mut app, vec![]);
        }
        open_menu(&mut app);
        assert!(anchors().contains_key("menu.item.new.thread") && anchors().contains_key("menu.item.new.project"), "the strip's + opens New's menu");
    }

    fn answer_paste(ctx: &egui::Context, app: &mut HirdApp, text: &str) {
        app.files.complete_held_paste(crate::files::Clip::Text(text.into()));
        // What `logic` does before a frame: the worker's answer arrives.
        app.pump_files();
        for _ in 0..3 {
            raw(ctx, app, vec![]);
        }
    }

    /// Rename open on fix with its field focused.
    fn rename_open(ctx: &egui::Context, app: &mut HirdApp) {
        app.ui.rename = Some((threads::fix(), "Fix frame decoder".into()));
        for _ in 0..2 {
            raw(ctx, app, vec![]);
        }
        assert!(dialog_focus(ctx, "rename", "field.title"), "Rename opens on its field");
    }

    /// Review 2, round 12: a clipboard reply goes only to the destination that asked. Ctrl+V in
    /// Rename's field, Esc, a click in the composer (then, separately, in Search) before the
    /// reply: the reply is dropped — the draft and Search stay empty.
    #[test]
    fn a_paste_reply_after_its_dialog_closed_is_dropped() {
        for into_search in [false, true] {
            let ctx = egui::Context::default();
            let mut app = demo_app(&ctx);
            let (d, composer, search) = held_paste_fixture(&ctx, &mut app);
            rename_open(&ctx, &mut app);
            raw(&ctx, &mut app, vec![press(Key::V, CTRL)]);
            raw(&ctx, &mut app, vec![press(Key::Escape, Modifiers::NONE)]);
            raw(&ctx, &mut app, vec![]);
            assert!(app.ui.rename.is_none(), "Esc closed Rename");
            click(&ctx, &mut app, if into_search { search } else { composer });
            answer_paste(&ctx, &mut app, "clipboard-probe");
            assert!(app.client.draft(&d).is_none_or(|x| x.text.is_empty()), "the draft stays empty (search: {into_search})");
            assert!(app.ui.search.is_empty(), "Search stays empty (search: {into_search})");
        }
    }

    /// Review 2, round 13: a reply belongs to one opening of a dialog. Ctrl+V in fix's Rename,
    /// Esc, parser selected and Rename opened again (same kind, same field) before the reply:
    /// parser's title is untouched — the reply was for the closed opening.
    #[test]
    fn a_paste_reply_for_a_closed_dialog_opening_skips_the_next_one() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        held_paste_fixture(&ctx, &mut app);
        rename_open(&ctx, &mut app);
        raw(&ctx, &mut app, vec![press(Key::V, CTRL)]);
        raw(&ctx, &mut app, vec![press(Key::Escape, Modifiers::NONE)]);
        raw(&ctx, &mut app, vec![]);
        assert!(app.ui.rename.is_none(), "Esc closed fix's Rename");
        let parser = threads::parser();
        app.apply(vec![Action::Open(parser.clone())]);
        raw(&ctx, &mut app, vec![]);
        app.ui.rename = Some((parser, "Try the new parser".into()));
        for _ in 0..2 {
            raw(&ctx, &mut app, vec![]);
        }
        assert!(dialog_focus(&ctx, "rename", "field.title"), "the second Rename has the same field focused");
        answer_paste(&ctx, &mut app, "first-reply");
        assert_eq!(app.ui.rename.as_ref().map(|(_, t)| t.as_str()), Some("Try the new parser"), "the second opening is untouched");
    }

    /// Review 2, round 12: with Rename still open, the reply lands in its field, once.
    #[test]
    fn a_paste_reply_lands_once_in_the_dialog_that_asked() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        let (d, _, _) = held_paste_fixture(&ctx, &mut app);
        rename_open(&ctx, &mut app);
        raw(&ctx, &mut app, vec![press(Key::V, CTRL)]);
        answer_paste(&ctx, &mut app, "-probe");
        let title = app.ui.rename.as_ref().map(|(_, t)| t.clone()).expect("Rename still open");
        assert_eq!(title.matches("-probe").count(), 1, "once: {title:?}");
        assert!(app.client.draft(&d).is_none_or(|x| x.text.is_empty()), "nothing in the draft");
    }

    /// Review 2, round 12: a reply for the composer of a thread no longer shown is dropped.
    #[test]
    fn a_paste_reply_after_the_thread_switched_is_dropped() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        let (d, composer, _) = held_paste_fixture(&ctx, &mut app);
        click(&ctx, &mut app, composer);
        raw(&ctx, &mut app, vec![press(Key::V, CTRL)]);
        app.apply(vec![Action::Open(threads::parser())]);
        for _ in 0..2 {
            raw(&ctx, &mut app, vec![]);
        }
        let other = DraftRef::Thread(threads::parser());
        ctx.memory_mut(|m| m.request_focus(crate::composer::composer_id(&other)));
        raw(&ctx, &mut app, vec![]);
        answer_paste(&ctx, &mut app, "clipboard-probe");
        assert!(app.client.draft(&d).is_none_or(|x| x.text.is_empty()), "not into fix's draft");
        assert!(app.client.draft(&other).is_none_or(|x| x.text.is_empty()), "nor parser's");
    }

    /// Review 2, round 12: a file reply goes to the thread and composer that asked — after a
    /// switch to parser, the file still becomes a chip in fix's draft, none in parser's.
    #[test]
    fn a_file_paste_reply_goes_to_the_draft_that_asked() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        let (d, composer, _) = held_paste_fixture(&ctx, &mut app);
        click(&ctx, &mut app, composer);
        raw(&ctx, &mut app, vec![press(Key::V, CTRL)]);
        app.apply(vec![Action::Open(threads::parser())]);
        raw(&ctx, &mut app, vec![]);
        let trace = std::env::temp_dir().join("hird-paste-trace.log");
        app.files.complete_held_paste(crate::files::Clip::Files(vec![trace.to_string_lossy().into_owned()]));
        app.pump_files();
        raw(&ctx, &mut app, vec![]);
        assert_eq!(app.client.draft(&d).map(|x| x.attachments.len()), Some(1), "one chip in fix's draft");
        assert!(app.client.draft(&DraftRef::Thread(threads::parser())).is_none_or(|x| x.attachments.is_empty()), "none in parser's");
    }

    /// The centre of the anchored part `id` as last drawn.
    fn anchored_at(ctx: &egui::Context, id: &str) -> egui::Pos2 {
        crate::anchors::snapshot(ctx).get(id).map(|a| a.visual.center()).unwrap_or_else(|| panic!("{id} is drawn"))
    }

    /// Fix's composer holding "abcd" with the caret after "ab", a long paste asked for and
    /// answered: its prompt is up. Returns the draft and the pasted text.
    fn long_paste_prompt(ctx: &egui::Context, app: &mut HirdApp) -> (DraftRef, String) {
        crate::anchors::enable(true);
        let (d, composer, _) = held_paste_fixture(ctx, app);
        click(ctx, app, composer);
        raw(ctx, app, vec![egui::Event::Text("abcd".into())]);
        let mut state = egui::TextEdit::load_state(ctx, crate::composer::composer_id(&d)).unwrap_or_default();
        state.cursor.set_char_range(Some(egui::text::CCursorRange::one(egui::text::CCursor::new(2))));
        state.store(ctx, crate::composer::composer_id(&d));
        raw(ctx, app, vec![press(Key::V, CTRL)]);
        let long = "x".repeat(65_552);
        assert!(hird_core::attachments::is_large_paste(&long));
        answer_paste(ctx, app, &long);
        assert!(app.files.large_paste.is_some(), "the long-paste prompt is up");
        raw(ctx, app, vec![]);
        (d, long)
    }

    /// Review 2, round 13: the long-paste prompt's Paste as text inserts the text once, in the
    /// draft that asked, at its caret — clicked on the painted button.
    #[test]
    fn paste_as_text_inserts_once_at_the_caret_that_asked() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        let (d, long) = long_paste_prompt(&ctx, &mut app);
        let at = anchored_at(&ctx, "composer.paste.large.text");
        click(&ctx, &mut app, at);
        raw(&ctx, &mut app, vec![]);
        let want = format!("ab{long}cd");
        assert!(app.files.large_paste.is_none(), "the prompt is gone");
        assert_eq!(app.client.draft(&d).map(|x| x.text.len()), Some(want.len()), "once");
        assert_eq!(app.client.draft(&d).map(|x| x.text == want), Some(true), "at the caret");
        raw(&ctx, &mut app, vec![]);
        assert_eq!(app.client.draft(&d).map(|x| x.text.len()), Some(want.len()), "and nothing a frame later");
    }

    /// Review 2, round 13: the long-paste prompt's Cancel, or Esc, drops the paste and leaves
    /// the draft alone.
    #[test]
    fn the_long_paste_prompt_cancels_with_its_button_or_esc() {
        for by_esc in [false, true] {
            let ctx = egui::Context::default();
            let mut app = demo_app(&ctx);
            let (d, _) = long_paste_prompt(&ctx, &mut app);
            if by_esc {
                raw(&ctx, &mut app, vec![press(Key::Escape, Modifiers::NONE)]);
            } else {
                let at = anchored_at(&ctx, "composer.paste.large.cancel");
                click(&ctx, &mut app, at);
            }
            raw(&ctx, &mut app, vec![]);
            assert!(app.files.large_paste.is_none(), "the prompt is gone (Esc: {by_esc})");
            assert_eq!(app.client.draft(&d).map(|x| x.text.clone()).as_deref(), Some("abcd"), "the draft is left alone (Esc: {by_esc})");
        }
    }

    /// Review 2, round 12: two Ctrl+V before the first reply: each reply lands once, in order.
    #[test]
    fn two_pastes_before_the_first_reply_each_land_once() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        let (d, composer, _) = held_paste_fixture(&ctx, &mut app);
        click(&ctx, &mut app, composer);
        raw(&ctx, &mut app, vec![press(Key::V, CTRL)]);
        raw(&ctx, &mut app, vec![press(Key::V, CTRL)]);
        answer_paste(&ctx, &mut app, "one");
        answer_paste(&ctx, &mut app, "two");
        assert_eq!(app.client.draft(&d).map(|x| x.text.clone()).as_deref(), Some("onetwo"));
    }

    /// Settings → Keyboard recording the Commander's key, fix behind it. Returns the Back to
    /// threads button's centre.
    fn recording_commander(ctx: &egui::Context, app: &mut HirdApp) -> egui::Pos2 {
        crate::anchors::enable(true);
        app.apply(vec![Action::Open(threads::fix())]);
        app.ui.settings = true;
        app.ui.settings_page = hird_core::settings::Page::Keyboard;
        app.ui.set.keys.recording = Some(hird_core::commands::Cmd::Commander);
        for _ in 0..2 {
            raw(ctx, app, vec![]);
        }
        crate::anchors::snapshot(ctx).get("settings.back").map(|a| a.visual.center()).expect("Back to threads")
    }

    /// Review 2, round 12: the recorder never takes a key unseen. Recording the Commander's
    /// key, Back to threads closes Settings — capture ends; then parser's row menu → Delete…
    /// clicked with Backspace on the release: Delete opens and the Commander keeps its key.
    #[test]
    fn the_recorder_ends_when_its_page_leaves() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        reveal_dialog_rows(&mut app);
        let back = recording_commander(&ctx, &mut app);
        let before = app.ui.bindings.label(hird_core::commands::Cmd::Commander);
        click(&ctx, &mut app, back);
        raw(&ctx, &mut app, vec![]);
        assert!(!app.ui.settings, "Back to threads closed Settings");
        assert!(app.ui.set.keys.recording.is_none(), "capture ended with its page");
        let parser = threads::parser();
        click_row(&ctx, &mut app, &parser, egui::PointerButton::Secondary, Modifiers::NONE);
        raw(&ctx, &mut app, vec![]);
        let at = crate::anchors::snapshot(&ctx).get("menu.item.delete").map(|a| a.visual.center()).expect("the row menu's Delete…");
        raw(&ctx, &mut app, vec![egui::Event::PointerMoved(at), button(at, true)]);
        raw(&ctx, &mut app, vec![button(at, false), press(Key::Backspace, Modifiers::NONE)]);
        raw(&ctx, &mut app, vec![]);
        assert!(app.ui.delete.is_some(), "Delete opened");
        assert_eq!(app.ui.bindings.label(hird_core::commands::Cmd::Commander), before, "the Commander keeps its key");
    }

    /// Review 2, round 13: a control you cannot see is not listening. Recording the
    /// Commander's key, the Keyboard page scrolled 3,000 points so the armed chip leaves the
    /// view: capture ends; Ctrl+K then records nothing (no hidden conflict).
    #[test]
    fn the_recorder_ends_when_its_chip_scrolls_out_of_view() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        recording_commander(&ctx, &mut app);
        let before = app.ui.bindings.label(hird_core::commands::Cmd::Commander);
        assert!(app.ui.set.keys.recording.is_some(), "armed, its chip in view");
        crate::ux_side::request_scroll(&ctx, "settings.scroll", 3000.0);
        for _ in 0..3 {
            raw(&ctx, &mut app, vec![]);
        }
        assert!(app.ui.set.keys.recording.is_none(), "capture ended with the chip out of view");
        raw(&ctx, &mut app, vec![press(Key::K, CTRL)]);
        raw(&ctx, &mut app, vec![]);
        assert_eq!(app.ui.bindings.label(hird_core::commands::Cmd::Commander), before, "nothing recorded");
        assert!(app.ui.set.keys.conflict.is_none(), "no hidden conflict");
    }

    /// Review 2, round 12: a chord in the batch of the click that leaves the recorder is not
    /// recorded; it goes, once, to what holds the keys after the click. Recording the
    /// Commander's key, Back to threads released with Ctrl+K: Settings closes, nothing is
    /// recorded (no conflict), and Ctrl+K ends exactly as when it comes a frame after the click.
    #[test]
    fn a_chord_with_the_click_that_leaves_the_recorder_is_not_recorded() {
        let mut outcome = Vec::new();
        for same_batch in [true, false] {
            let ctx = egui::Context::default();
            let mut app = demo_app(&ctx);
            let back = recording_commander(&ctx, &mut app);
            let before = app.ui.bindings.label(hird_core::commands::Cmd::Commander);
            raw(&ctx, &mut app, vec![egui::Event::PointerMoved(back), button(back, true)]);
            if same_batch {
                raw(&ctx, &mut app, vec![button(back, false), press(Key::K, CTRL)]);
            } else {
                raw(&ctx, &mut app, vec![button(back, false)]);
                raw(&ctx, &mut app, vec![press(Key::K, CTRL)]);
            }
            for _ in 0..3 {
                raw(&ctx, &mut app, vec![]);
            }
            assert!(!app.ui.settings && app.ui.set.keys.recording.is_none());
            assert_eq!(app.ui.bindings.label(hird_core::commands::Cmd::Commander), before, "nothing recorded (same batch: {same_batch})");
            assert!(app.ui.set.keys.conflict.is_none(), "no hidden conflict (same batch: {same_batch})");
            outcome.push((ctx.memory(|m| m.focused()), app.ui.focus_search, app.client.state.selected_thread().cloned()));
        }
        assert_eq!(outcome[0], outcome[1], "Ctrl+K in the click's batch ends as when it comes a frame later");
    }

    /// Review 2, round 17 (measured on main: a Deny click becomes an Allow). Fix's approval
    /// card: one batch [move A, press A, release A, move B] answers A, whatever B is; a click
    /// on Deny never allows. Every pair of the card's buttons, both ways.
    #[test]
    fn an_approval_click_answers_where_it_was_made() {
        crate::anchors::enable(true);
        let ids = {
            let ctx = egui::Context::default();
            let mut app = demo_app(&ctx);
            app.apply(vec![Action::Open(threads::fix())]);
            for _ in 0..3 {
                raw(&ctx, &mut app, vec![]);
            }
            let mut ids: Vec<String> = crate::anchors::snapshot(&ctx).keys().filter(|k| k.starts_with("transcript.card.r-fix.approval:")).cloned().collect();
            ids.sort();
            ids
        };
        assert!(ids.len() >= 2 && ids.iter().any(|i| i.ends_with(":deny")) && ids.iter().any(|i| i.ends_with(":allow")), "{ids:?}");
        let answers = |app: &HirdApp| -> Vec<String> {
            app.demo.as_ref().unwrap().requests().iter().filter(|(_, m, _)| m == "request/respond").map(|(_, _, v)| v.to_string()).collect()
        };
        for a in &ids {
            for b in ids.iter().filter(|b| *b != a).map(Some).chain([None]) {
                let ctx = egui::Context::default();
                let mut app = demo_app(&ctx);
                app.apply(vec![Action::Open(threads::fix())]);
                for _ in 0..3 {
                    raw(&ctx, &mut app, vec![]);
                }
                let at = anchored_at(&ctx, a);
                let mut batch = vec![egui::Event::PointerMoved(at), button(at, true), button(at, false)];
                if let Some(b) = b {
                    batch.push(egui::Event::PointerMoved(anchored_at(&ctx, b)));
                }
                raw(&ctx, &mut app, batch);
                for _ in 0..2 {
                    raw(&ctx, &mut app, vec![]);
                }
                let sent = answers(&app);
                let decision = a.rsplit(':').next().unwrap();
                assert_eq!(sent.len(), 1, "a click on {a} then a move onto {b:?}: one answer ({sent:?})");
                assert!(sent[0].contains(&format!("\"decision\":\"{decision}\"")), "a click on {a} then a move onto {b:?} answers {decision}: {sent:?}");
            }
        }
    }

    /// Fix with its terminal panel open on a session; Search focused. Returns the session and
    /// the grid's centre.
    fn terminal_open_on_fix(ctx: &egui::Context, app: &mut HirdApp) -> (u64, egui::Pos2) {
        let fix = threads::fix();
        with_terminals(app, &fix);
        let sid = app.browsers.terms.insert(&fix, None, "/work".into());
        app.browsers.terms.detach_demo(sid);
        app.browsers.terms.panels.insert(fix.clone(), crate::terminal::Panel { tabs: vec![sid], active: sid, open: true, maximised: false });
        app.apply(vec![Action::Open(fix)]);
        for _ in 0..3 {
            raw(ctx, app, vec![]);
        }
        let search = ctx.read_response(crate::sidebar::search_field_id()).map(|r| r.rect.center()).expect("Search");
        click(ctx, app, search);
        assert_eq!(ctx.memory(|m| m.focused()), Some(crate::sidebar::search_field_id()));
        let grid = ctx.read_response(crate::terminal_ui::widget_id(sid)).map(|r| r.rect.center()).expect("the grid");
        (sid, grid)
    }

    /// Review 2, round 12: a key taken against the old focus reaches the new one, once.
    /// Search focused; a press in the terminal grid, released with Ctrl+Down: the grid has the
    /// focus and the shell gets `ESC [ 1 ; 5 B` exactly once (as when Ctrl+Down follows a frame
    /// later); the thread stays fix.
    #[test]
    fn a_key_with_the_click_that_focuses_the_terminal_reaches_the_terminal_once() {
        for same_batch in [true, false] {
            let ctx = egui::Context::default();
            let mut app = demo_app(&ctx);
            let (sid, grid) = terminal_open_on_fix(&ctx, &mut app);
            raw(&ctx, &mut app, vec![egui::Event::PointerMoved(grid), button(grid, true)]);
            if same_batch {
                raw(&ctx, &mut app, vec![button(grid, false), press(Key::ArrowDown, CTRL)]);
            } else {
                raw(&ctx, &mut app, vec![button(grid, false)]);
                raw(&ctx, &mut app, vec![press(Key::ArrowDown, CTRL)]);
            }
            for _ in 0..2 {
                raw(&ctx, &mut app, vec![]);
            }
            assert!(crate::terminal_ui::focused(&ctx), "the grid has the focus");
            assert_eq!(app.browsers.terms.get(sid).unwrap().typed_log, b"\x1b[1;5B".to_vec(), "exactly once (same batch: {same_batch})");
            assert_eq!(app.client.state.selected_thread(), Some(&threads::fix()), "the thread stays (same batch: {same_batch})");
        }
    }

    /// Review 2, round 13: no key crosses a frame, and a batch's keys keep their order. Search
    /// focused; a press in the terminal grid released with Ctrl+Down (its key-up and the Ctrl
    /// release), then `b` and an IME commit of 日: the shell gets the escape sequence first,
    /// then `b日`, all in the release frame; a click in Search the next frame changes nothing.
    #[test]
    fn a_mixed_batch_reaches_the_terminal_in_order_in_its_frame() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        let (sid, grid) = terminal_open_on_fix(&ctx, &mut app);
        let ctrl_down_up = egui::Event::Key { key: Key::ArrowDown, physical_key: None, pressed: false, repeat: false, modifiers: CTRL };
        raw(&ctx, &mut app, vec![egui::Event::PointerMoved(grid), button(grid, true)]);
        raw(&ctx, &mut app, vec![
            egui::Event::ModifiersChanged(CTRL),
            button(grid, false),
            press(Key::ArrowDown, CTRL),
            ctrl_down_up,
            egui::Event::ModifiersChanged(Modifiers::NONE),
            press(Key::B, Modifiers::NONE),
            egui::Event::Text("b".into()),
            egui::Event::Ime(egui::ImeEvent::Commit("日".into())),
        ]);
        let mut want = b"\x1b[1;5B".to_vec();
        want.extend_from_slice("b日".as_bytes());
        assert_eq!(app.browsers.terms.get(sid).unwrap().typed_log, want, "in order, in the release frame");
        let search = ctx.read_response(crate::sidebar::search_field_id()).map(|r| r.rect.center()).expect("Search");
        click(&ctx, &mut app, search);
        raw(&ctx, &mut app, vec![]);
        assert_eq!(app.browsers.terms.get(sid).unwrap().typed_log, want, "a click the next frame changes nothing");
        assert_eq!(app.client.state.selected_thread(), Some(&threads::fix()));
    }

    /// Review 2, round 13: a held key's repeat in the release batch is sent once more, its
    /// key-up sends nothing — in that frame.
    #[test]
    fn a_repeat_and_a_key_up_with_the_focusing_click_reach_the_terminal_once_each() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        let (sid, grid) = terminal_open_on_fix(&ctx, &mut app);
        raw(&ctx, &mut app, vec![egui::Event::PointerMoved(grid), button(grid, true)]);
        raw(&ctx, &mut app, vec![
            button(grid, false),
            press(Key::ArrowDown, CTRL),
            egui::Event::Key { key: Key::ArrowDown, physical_key: None, pressed: true, repeat: true, modifiers: CTRL },
            egui::Event::Key { key: Key::ArrowDown, physical_key: None, pressed: false, repeat: false, modifiers: CTRL },
        ]);
        assert_eq!(app.browsers.terms.get(sid).unwrap().typed_log, b"\x1b[1;5B\x1b[1;5B".to_vec(), "the press and its repeat, once each");
        raw(&ctx, &mut app, vec![]);
        assert_eq!(app.browsers.terms.get(sid).unwrap().typed_log.len(), 12, "nothing more a frame later");
    }

    /// Review 2, round 13: with the Commander open, nine frames running, each with a pointer
    /// button, and one Down in the first: Down moves the highlight once, in its own frame, and
    /// no input waits past any frame.
    #[test]
    fn nine_frames_with_clicks_carry_no_key_over() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        app.apply(vec![Action::Open(threads::fix())]);
        raw(&ctx, &mut app, vec![]);
        raw(&ctx, &mut app, vec![press(Key::Space, CTRL)]);
        raw(&ctx, &mut app, vec![]);
        let query = ctx.read_response(crate::commander::CommanderUi::query_widget()).map(|r| r.rect.center()).expect("the Commander's query");
        let before = app.ui.commander.as_ref().and_then(crate::commander::CommanderUi::cursor);
        let mut moved = Vec::new();
        for n in 0..9 {
            let mut events = vec![egui::Event::PointerMoved(query), button(query, n % 2 == 0)];
            if n == 0 {
                events.push(press(Key::ArrowDown, Modifiers::NONE));
            }
            raw(&ctx, &mut app, events);
            assert!(app.ui.commander.is_some(), "frame {n}: the Commander stays open");
            moved.push(app.ui.commander.as_ref().and_then(crate::commander::CommanderUi::cursor));
        }
        assert_ne!(moved[0], before, "Down moved the highlight in its own frame");
        assert!(moved.iter().all(|c| *c == moved[0]), "once, and never again: {moved:?}");
    }

    /// Review 2, round 12: the same with a text field as the winner: Search focused, a click
    /// in the composer released with F2 and a letter: the letter lands once, F2 renames
    /// nothing (a plain key is the field's), as when they follow a frame later.
    #[test]
    fn a_key_with_the_click_that_focuses_a_field_reaches_the_field_once() {
        for same_batch in [true, false] {
            let ctx = egui::Context::default();
            let mut app = demo_app(&ctx);
            let (d, composer, search) = composer_and_search(&ctx, &mut app);
            click(&ctx, &mut app, search);
            raw(&ctx, &mut app, vec![egui::Event::PointerMoved(composer), button(composer, true)]);
            let keys_ = vec![press(Key::F2, Modifiers::NONE), egui::Event::Text("q".into())];
            if same_batch {
                let mut e = vec![button(composer, false)];
                e.extend(keys_);
                raw(&ctx, &mut app, e);
            } else {
                raw(&ctx, &mut app, vec![button(composer, false)]);
                raw(&ctx, &mut app, keys_);
            }
            for _ in 0..2 {
                raw(&ctx, &mut app, vec![]);
            }
            assert_eq!(app.client.draft(&d).map(|x| x.text.clone()).as_deref(), Some("q"), "once (same batch: {same_batch})");
            assert!(app.ui.rename.is_none(), "F2 renamed nothing (same batch: {same_batch})");
        }
    }

    /// Review 2, round 12: modal ownership keeps priority over the new focus. A paste waiting
    /// on fix's closed panel; the composer's terminal button released with Ctrl+Down: the
    /// question owns the batch — the shell gets nothing, the thread stays.
    #[test]
    fn a_key_with_a_click_that_reveals_a_dialog_is_the_dialogs_not_the_terminals() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        let (sid, at) = hidden_paste_on_fix(&ctx, &mut app);
        raw(&ctx, &mut app, vec![egui::Event::PointerMoved(at), button(at, true)]);
        raw(&ctx, &mut app, vec![button(at, false), press(Key::ArrowDown, CTRL)]);
        for _ in 0..2 {
            raw(&ctx, &mut app, vec![]);
        }
        assert!(paste_cancel_focused(&ctx), "the question has the keys");
        assert!(app.browsers.terms.get(sid).unwrap().typed_log.is_empty(), "the shell got nothing");
        assert_eq!(app.client.state.selected_thread(), Some(&threads::fix()));
    }

    /// Review 2, rounds 12 and 13 — the general statement: **a key event has exactly one
    /// receiver, decided after the batch's pointer effects — the dialog that owns the window,
    /// else the widget that holds the focus then (for the keys it takes), else the shortcut
    /// dispatcher — and an asynchronous reply is delivered only to the destination that
    /// requested it.** Every source (a key in the release batch of the click that settles the
    /// receiver, a key the next frame, a clipboard reply) against every receiver (a dialog, a
    /// text field, the terminal, the chord recorder, nothing focused). Each cell starts where
    /// its effect is false, asserts it happened, and asserts nothing more happens a frame later.
    #[test]
    fn every_key_and_reply_has_exactly_one_receiver() {
        #[derive(Clone, Copy, Debug, PartialEq)]
        enum Source { ReleaseBatch, NextFrame, Reply }
        #[derive(Clone, Copy, Debug, PartialEq)]
        enum Winner { Dialog, Field, Terminal, Recorder, Nothing }
        use hird_core::commands::Cmd;
        // Everything a receiver could show, to see that nothing changes a frame later (the
        // focus is not one: a command's own follow-through may move it, e.g. into the next
        // thread's composer).
        let observe = |app: &HirdApp, sid: Option<u64>| {
            let d = DraftRef::Thread(threads::fix());
            (
                app.ui.rename.as_ref().map(|(_, t)| t.clone()),
                app.client.draft(&d).map(|x| x.text.clone()),
                app.ui.search.clone(),
                sid.and_then(|s| app.browsers.terms.get(s).map(|t| t.typed_log.clone())),
                app.ui.bindings.label(Cmd::Commander),
                app.ui.set.keys.conflict.is_some(),
                app.client.state.selected_thread().cloned(),
            )
        };
        for winner in [Winner::Dialog, Winner::Field, Winner::Terminal, Winner::Recorder, Winner::Nothing] {
            for source in [Source::ReleaseBatch, Source::NextFrame, Source::Reply] {
                let cell = format!("{winner:?} × {source:?}");
                let ctx = egui::Context::default();
                let mut app = demo_app(&ctx);
                app.files.held_pastes = Some(std::collections::VecDeque::new());
                let fix = threads::fix();
                // Settle the receiver with a click (its release carries the key in the
                // release-batch source), then send the key or ask for the paste.
                let send = |ctx: &egui::Context, app: &mut HirdApp, at: egui::Pos2, key: Vec<egui::Event>| {
                    raw(ctx, app, vec![egui::Event::PointerMoved(at), button(at, true)]);
                    match source {
                        Source::ReleaseBatch => {
                            let mut e = vec![button(at, false)];
                            e.extend(key);
                            raw(ctx, app, e);
                        }
                        Source::NextFrame | Source::Reply => {
                            raw(ctx, app, vec![button(at, false)]);
                            raw(ctx, app, key);
                        }
                    }
                };
                let ctrl_down = || vec![press(Key::ArrowDown, CTRL)];
                let ctrl_v = || vec![press(Key::V, CTRL)];
                let backspace = || press(Key::Backspace, Modifiers::NONE);
                let mut sid = None;
                match winner {
                    Winner::Dialog => {
                        composer_and_search(&ctx, &mut app);
                        rename_open(&ctx, &mut app);
                        let field = crate::ux_dialog::part_rect(&ctx, "rename", "field.title").expect("Rename's field").center();
                        let before = app.ui.rename.as_ref().map(|(_, t)| t.chars().count()).unwrap_or_default();
                        if source == Source::Reply {
                            send(&ctx, &mut app, field, ctrl_v());
                            answer_paste(&ctx, &mut app, "-P");
                            let t = app.ui.rename.as_ref().map(|(_, t)| t.clone()).unwrap_or_default();
                            assert_eq!(t.matches("-P").count(), 1, "{cell}: the reply lands once in the dialog: {t:?}");
                        } else {
                            // Backspace in its field: one character, once; Ctrl+Down: nothing.
                            let mut keys_ = vec![backspace()];
                            keys_.extend(ctrl_down());
                            send(&ctx, &mut app, field, keys_);
                            let after = app.ui.rename.as_ref().map(|(_, t)| t.chars().count()).unwrap_or_default();
                            assert_eq!(after + 1, before, "{cell}: the dialog's field took Backspace, once");
                        }
                        assert_eq!(app.client.state.selected_thread(), Some(&fix), "{cell}: the window did not act");
                    }
                    Winner::Field => {
                        let (d, composer, search) = composer_and_search(&ctx, &mut app);
                        if source == Source::Reply {
                            click(&ctx, &mut app, search);
                            send(&ctx, &mut app, composer, ctrl_v());
                            answer_paste(&ctx, &mut app, "P");
                            assert_eq!(app.client.draft(&d).map(|x| x.text.clone()).as_deref(), Some("P"), "{cell}: once, in the composer");
                            assert!(app.ui.search.is_empty(), "{cell}: not in Search");
                        } else {
                            click(&ctx, &mut app, composer);
                            raw(&ctx, &mut app, vec![egui::Event::Text("ab".into())]);
                            click(&ctx, &mut app, search);
                            // F2 (a plain key: the field's) and Backspace: one character, once.
                            send(&ctx, &mut app, composer, vec![press(Key::F2, Modifiers::NONE), backspace()]);
                            assert_eq!(app.client.draft(&d).map(|x| x.text.clone()).as_deref(), Some("a"), "{cell}: the field took Backspace, once");
                            assert!(app.ui.rename.is_none(), "{cell}: F2 was the field's, not Rename");
                        }
                        assert_eq!(app.client.state.selected_thread(), Some(&fix));
                    }
                    Winner::Terminal => {
                        let (s, grid) = terminal_open_on_fix(&ctx, &mut app);
                        sid = Some(s);
                        assert!(app.browsers.terms.get(s).unwrap().typed_log.is_empty());
                        if source == Source::Reply {
                            send(&ctx, &mut app, grid, vec![]);
                            crate::terminal_ui::complete_paste(&ctx, s, "P");
                            raw(&ctx, &mut app, vec![]);
                            assert_eq!(app.browsers.terms.get(s).unwrap().typed_log, b"P".to_vec(), "{cell}: the reply, once, in the terminal that asked");
                        } else {
                            send(&ctx, &mut app, grid, ctrl_down());
                            assert_eq!(app.browsers.terms.get(s).unwrap().typed_log, b"\x1b[1;5B".to_vec(), "{cell}: the shell gets the key once");
                        }
                        assert_eq!(app.client.state.selected_thread(), Some(&fix), "{cell}: the window did not act");
                    }
                    Winner::Recorder => {
                        recording_commander(&ctx, &mut app);
                        assert_eq!(app.ui.bindings.label(Cmd::Commander), "Ctrl+Space");
                        let blank = egui::pos2(1380.0, 880.0);
                        let chord = if source == Source::Reply { ctrl_v() } else { vec![press(Key::J, Modifiers { alt: true, ..CTRL })] };
                        send(&ctx, &mut app, blank, chord);
                        if source == Source::Reply {
                            // Ctrl+V is Paste's: the recorder takes it and flags the conflict.
                            let flagged = app.ui.set.keys.conflict.as_ref().map(|(cmd, chord, _)| (*cmd, crate::commander::chord_of(Key::V, CTRL) == *chord));
                            assert_eq!(flagged, Some((Cmd::Commander, true)), "{cell}: the recorder took Ctrl+V, once");
                        } else {
                            assert_eq!(app.ui.bindings.label(Cmd::Commander), "Ctrl+Alt+J", "{cell}: recorded once");
                        }
                        assert!(app.ui.set.keys.recording.is_none(), "{cell}: the recorder took one key");
                        assert!(app.files.held_pastes.as_ref().is_some_and(std::collections::VecDeque::is_empty), "{cell}: no clipboard read");
                    }
                    Winner::Nothing => {
                        let (d, _, _) = composer_and_search(&ctx, &mut app);
                        let row = app.ui.list_rows.iter().find(|(k, _)| *k == fix).map(|(_, r)| r.center()).expect("fix's row");
                        let order = crate::commander::sidebar_order(&app);
                        let next = order.iter().position(|k| *k == fix).and_then(|i| order.get(i + 1)).cloned();
                        if source == Source::Reply {
                            send(&ctx, &mut app, row, ctrl_v());
                            answer_paste(&ctx, &mut app, "P");
                            assert!(app.client.draft(&d).is_none_or(|x| x.text.is_empty()) && app.ui.search.is_empty(), "{cell}: no field asked; nothing receives it");
                            assert_eq!(app.client.state.selected_thread(), Some(&fix));
                        } else {
                            send(&ctx, &mut app, row, ctrl_down());
                            assert_ne!(next.as_ref(), Some(&fix));
                            assert_eq!(app.client.state.selected_thread(), next.as_ref(), "{cell}: the dispatcher moved one thread, once");
                        }
                    }
                }
                // Exactly once: nothing more a frame — and another — later.
                let settled = observe(&app, sid);
                raw(&ctx, &mut app, vec![]);
                raw(&ctx, &mut app, vec![]);
                assert_eq!(observe(&app, sid), settled, "{cell}: no second effect a frame later");
                assert!(crate::input_queue::on(&ctx).lock().expect("the input queue").is_empty(), "{cell}: nothing carried over");
            }
        }
    }

    /// Review 2, round 12: in a batch with a click, the keys the open Commander would take go to
    /// the receiver after the click. Opened from the composer holding "ab"; a backdrop click
    /// released with Down and Enter: the Commander closes and runs nothing, and the batch ends
    /// exactly as when those keys come a frame after the click.
    #[test]
    fn keys_with_the_click_that_closes_the_commander_reach_the_next_receiver() {
        let mut outcome = Vec::new();
        for same_batch in [true, false] {
            let ctx = egui::Context::default();
            let mut app = demo_app(&ctx);
            let (d, composer, _) = composer_and_search(&ctx, &mut app);
            click(&ctx, &mut app, composer);
            raw(&ctx, &mut app, vec![egui::Event::Text("ab".into())]);
            let running = app.ui.ordering.running_only;
            raw(&ctx, &mut app, vec![press(Key::Space, CTRL)]);
            raw(&ctx, &mut app, vec![]);
            assert!(app.ui.commander.is_some(), "the Commander is open");
            let backdrop = egui::pos2(1390.0, 890.0);
            let keys_ = vec![press(Key::ArrowDown, Modifiers::NONE), press(Key::Enter, Modifiers::NONE)];
            raw(&ctx, &mut app, vec![egui::Event::PointerMoved(backdrop), button(backdrop, true)]);
            if same_batch {
                let mut e = vec![button(backdrop, false)];
                e.extend(keys_);
                raw(&ctx, &mut app, e);
            } else {
                raw(&ctx, &mut app, vec![button(backdrop, false)]);
                raw(&ctx, &mut app, keys_);
            }
            for _ in 0..2 {
                raw(&ctx, &mut app, vec![]);
            }
            assert!(app.ui.commander.is_none(), "the backdrop click closed it (same batch: {same_batch})");
            assert_eq!(app.ui.ordering.running_only, running, "no Commander item ran (same batch: {same_batch})");
            outcome.push((ctx.memory(|m| m.focused()), app.client.draft(&d).map(|x| x.text.clone()), app.client.state.selected_thread().cloned(), app.ui.rename.is_some()));
        }
        assert_eq!(outcome[0], outcome[1], "the same batch ends as when the keys come a frame later");
    }

    /// Review 2, round 12: Esc with a click that closes a row menu goes to what holds the keys
    /// after the click. Search holds "in" (CI stays listed); CI's menu open; a click in Search released with
    /// Esc: the menu closes and Esc clears Search — exactly as when Esc comes a frame later.
    #[test]
    fn esc_with_the_click_that_closes_a_menu_reaches_the_next_receiver() {
        for same_batch in [true, false] {
            let ctx = egui::Context::default();
            let mut app = demo_app(&ctx);
            let (_, _, search) = composer_and_search(&ctx, &mut app);
            click(&ctx, &mut app, search);
            raw(&ctx, &mut app, vec![egui::Event::Text("in".into())]);
            assert_eq!(app.ui.search, "in");
            click_row(&ctx, &mut app, &threads::ci(), egui::PointerButton::Secondary, Modifiers::NONE);
            raw(&ctx, &mut app, vec![]);
            assert!(app.ui.menu.is_some(), "CI's menu is open");
            raw(&ctx, &mut app, vec![egui::Event::PointerMoved(search), button(search, true)]);
            if same_batch {
                raw(&ctx, &mut app, vec![button(search, false), press(Key::Escape, Modifiers::NONE)]);
            } else {
                raw(&ctx, &mut app, vec![button(search, false)]);
                raw(&ctx, &mut app, vec![press(Key::Escape, Modifiers::NONE)]);
            }
            for _ in 0..2 {
                raw(&ctx, &mut app, vec![]);
            }
            assert!(app.ui.menu.is_none(), "the menu closed (same batch: {same_batch})");
            assert_eq!(app.ui.search, "", "Esc reached Search and cleared it (same batch: {same_batch})");
        }
    }

    /// One window frame of `events`, returning its accessibility tree.
    fn frame_tree(ctx: &egui::Context, app: &mut HirdApp, events: Vec<egui::Event>) -> egui::accesskit::TreeUpdate {
        let mut input = egui::RawInput { screen_rect: screen(), events, ..Default::default() };
        eframe::App::raw_input_hook(app, ctx, &mut input);
        let mut frame = eframe::Frame::_new_kittest();
        let mut out = ctx.run_ui(input, |ui| eframe::App::ui(app, ui, &mut frame));
        out.textures_delta.clear();
        out.platform_output.accesskit_update.expect("a tree")
    }

    /// Review 2, after round 18 (chronology): activations commit in the order they were made.
    /// Delete's own button pressed, then its release and Esc in one frame: the release came
    /// first — one `thread/delete`; Esc then the release: Esc closed Delete first — nothing is
    /// sent. The same for Rename.
    #[test]
    fn activations_commit_in_the_order_they_were_made() {
        for esc_first in [false, true] {
            let ctx = egui::Context::default();
            let mut app = demo_app(&ctx);
            app.apply(vec![Action::Open(threads::fix()), Action::OpenDelete(threads::parser())]);
            for _ in 0..2 {
                raw(&ctx, &mut app, vec![]);
            }
            let at = crate::ux_dialog::part_rect(&ctx, "delete", "action.delete").expect("Delete's button").center();
            raw(&ctx, &mut app, vec![egui::Event::PointerMoved(at), button(at, true)]);
            let esc = press(Key::Escape, Modifiers::NONE);
            raw(&ctx, &mut app, if esc_first { vec![esc, button(at, false)] } else { vec![button(at, false), esc] });
            raw(&ctx, &mut app, vec![]);
            assert_eq!(requests(&app, "thread/delete"), usize::from(!esc_first), "Esc first: {esc_first}");
            assert!(app.ui.delete.is_none(), "Delete closed (Esc first: {esc_first})");
        }
        for esc_first in [false, true] {
            let ctx = egui::Context::default();
            let mut app = demo_app(&ctx);
            app.apply(vec![Action::Open(threads::fix())]);
            raw(&ctx, &mut app, vec![]);
            app.ui.rename = Some((threads::fix(), "A new title".into()));
            for _ in 0..2 {
                raw(&ctx, &mut app, vec![]);
            }
            let at = crate::ux_dialog::part_rect(&ctx, "rename", "action.rename").expect("Rename's button").center();
            raw(&ctx, &mut app, vec![egui::Event::PointerMoved(at), button(at, true)]);
            let esc = press(Key::Escape, Modifiers::NONE);
            raw(&ctx, &mut app, if esc_first { vec![esc, button(at, false)] } else { vec![button(at, false), esc] });
            raw(&ctx, &mut app, vec![]);
            assert_eq!(requests(&app, "thread/rename"), usize::from(!esc_first), "Esc first: {esc_first}");
            assert!(app.ui.rename.is_none(), "Rename closed (Esc first: {esc_first})");
        }
    }

    /// Review 2, round 14, finding 2: the OS clipboard's answer is checked where it is
    /// delivered. A composer paste fell back to the OS; the next frame holds a whole click in
    /// Search and then the OS's reply: Search stays empty (and the composer: its owner is gone).
    #[test]
    fn an_os_paste_reply_after_a_click_is_checked_after_the_click() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        let (d, composer, search) = held_paste_fixture(&ctx, &mut app);
        click(&ctx, &mut app, composer);
        raw(&ctx, &mut app, vec![press(Key::V, CTRL)]);
        app.files.complete_held_paste(crate::files::Clip::Nothing);
        app.pump_files();
        assert_eq!(app.ui.os_pastes.len(), 1, "the OS read is outstanding");
        raw(&ctx, &mut app, vec![egui::Event::PointerMoved(search), button(search, true), button(search, false), egui::Event::Paste("old-reply".into())]);
        raw(&ctx, &mut app, vec![]);
        assert!(app.ui.search.is_empty(), "not into Search");
        assert!(app.client.draft(&d).is_none_or(|x| x.text.is_empty()), "nor the composer it left");
        assert!(app.ui.os_pastes.is_empty(), "the reply was consumed");
    }

    /// Review 2, round 14, finding 3: Paste as text replaces the selection the paste was asked
    /// over, as one undoable edit: one Ctrl+Z restores exactly "abcd".
    #[test]
    fn paste_as_text_replaces_the_selection_as_one_undoable_edit() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        crate::anchors::enable(true);
        let (d, composer, _) = held_paste_fixture(&ctx, &mut app);
        click(&ctx, &mut app, composer);
        raw(&ctx, &mut app, vec![egui::Event::Text("abcd".into())]);
        let id = crate::composer::composer_id(&d);
        let mut state = egui::TextEdit::load_state(&ctx, id).unwrap_or_default();
        state.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(2), egui::text::CCursor::new(3))));
        state.store(&ctx, id);
        raw(&ctx, &mut app, vec![press(Key::V, CTRL)]);
        let long = "x".repeat(65_552);
        answer_paste(&ctx, &mut app, &long);
        raw(&ctx, &mut app, vec![]);
        let at = anchored_at(&ctx, "composer.paste.large.text");
        click(&ctx, &mut app, at);
        raw(&ctx, &mut app, vec![]);
        let want = format!("ab{long}d");
        assert_eq!(app.client.draft(&d).map(|x| x.text.len()), Some(want.len()), "the selected c was replaced");
        assert_eq!(app.client.draft(&d).map(|x| x.text == want), Some(true));
        // Past the double-click window: a click inside the prompt's former card right after
        // it closed would be its exit guard's (owner, 2026-12-03).
        for _ in 0..30 {
            raw(&ctx, &mut app, vec![]);
        }
        // Into the composer again (near its start: the long text now fills it).
        let start = ctx.read_response(crate::composer::composer_id(&d)).map(|r| r.rect.left_top() + egui::vec2(40.0, 10.0)).unwrap_or(composer);
        click(&ctx, &mut app, start);
        raw(&ctx, &mut app, vec![press(Key::Z, CTRL)]);
        raw(&ctx, &mut app, vec![]);
        assert_eq!(app.client.draft(&d).map(|x| x.text.clone()).as_deref(), Some("abcd"), "one Undo restores the draft");
    }

    /// Review 2, round 14, finding 4: the frame a dialog first appears in has its opening
    /// focus — never a disabled control. The integrator form (Environment required, so Deploy
    /// is disabled) opened in a cold window, its first frame carrying a pointer event and a
    /// key-up: that very frame's tree has the focus on Environment.
    #[test]
    fn the_first_frame_of_a_dialog_has_its_focus_on_an_enabled_control() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut app = demo_app(&ctx);
        open_deploy(&mut app);
        let p = egui::pos2(700.0, 200.0);
        let tree = frame_tree(&ctx, &mut app, vec![
            egui::Event::PointerMoved(p),
            button(p, true),
            egui::Event::Key { key: Key::A, physical_key: None, pressed: false, repeat: false, modifiers: Modifiers::NONE },
        ]);
        let focus = tree.nodes.iter().find(|(id, _)| *id == tree.focus).map(|(_, n)| n.clone()).expect("a focused node");
        assert_eq!(focus.label(), Some("Environment"), "the first frame focuses Environment: {focus:?}");
        assert!(!focus.is_disabled());
    }

    /// Review 2, round 14, finding 5, and after round 18: with one pass a frame, the input after
    /// a click waits for frames of its own and reaches what the click left — parser's menu →
    /// Delete… released with Ctrl+Down and F2: Delete opens and owns them; fix stays selected,
    /// Rename stays closed.
    #[test]
    fn with_one_pass_a_frame_the_input_after_a_click_reaches_what_it_opened() {
        let ctx = egui::Context::default();
        crate::anchors::enable(true);
        let mut app = demo_app(&ctx);
        reveal_dialog_rows(&mut app);
        let fix = threads::fix();
        app.apply(vec![Action::Open(fix.clone())]);
        keys(&ctx, &mut app, vec![]);
        click_row(&ctx, &mut app, &threads::parser(), egui::PointerButton::Secondary, Modifiers::NONE);
        raw(&ctx, &mut app, vec![]);
        let at = crate::anchors::snapshot(&ctx).get("menu.item.delete").map(|a| a.visual.center()).expect("the row menu's Delete…");
        raw(&ctx, &mut app, vec![egui::Event::PointerMoved(at), button(at, true)]);
        ctx.options_mut(|o| o.max_passes = std::num::NonZeroUsize::new(1).expect("one"));
        raw(&ctx, &mut app, vec![button(at, false), press(Key::ArrowDown, CTRL), press(Key::F2, Modifiers::NONE)]);
        raw(&ctx, &mut app, vec![]);
        assert!(app.ui.delete.is_some(), "Delete opened");
        assert_eq!(app.client.state.selected_thread(), Some(&fix), "Ctrl+Down did not act");
        assert!(app.ui.rename.is_none(), "F2 did not act");
    }

    /// The surfaces the generator and the named regressions open, ready for one frame.
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Surface { Delete, DeleteOpening, Rename, QuitOverRename, MuteCalendar, PasteQuestion, None }

    /// The parts a batch acts on: the top dialog's primary and cancel (its field, for Rename;
    /// Mute's calendar), and what is under it.
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Part { Primary, Cancel, Field, Composer, Search, Row, Scrim }

    /// Opens `surface` in a fresh window (fix selected, the composer focused); returns the
    /// dialog's host id (the top one) and the terminal session, for the paste question.
    fn open_surface(ctx: &egui::Context, app: &mut HirdApp, surface: Surface) -> (&'static str, Option<u64>) {
        let (_, composer, _) = composer_and_search(ctx, app);
        click(ctx, app, composer);
        let mut sid = None;
        let id = match surface {
            Surface::Delete | Surface::DeleteOpening => {
                app.apply(vec![Action::OpenDelete(threads::parser())]);
                "delete"
            }
            Surface::Rename => {
                app.ui.rename = Some((threads::fix(), "A new title".into()));
                "rename"
            }
            Surface::QuitOverRename => {
                app.ui.rename = Some((threads::fix(), "A new title".into()));
                for _ in 0..2 {
                    raw(ctx, app, vec![]);
                }
                app.ui.quit_confirm = true;
                "quit"
            }
            Surface::MuteCalendar => {
                app.apply(vec![Action::OpenMute(threads::billing(), false)]);
                if let Some(d) = app.ui.mute.as_mut() {
                    d.choose("kind", hird_core::mute::KIND_UNTIL);
                    d.toggle_calendar();
                }
                "mute"
            }
            Surface::PasteQuestion => {
                let (s, _) = terminal_open_on_fix(ctx, app);
                app.browsers.terms.get_mut(s).unwrap().paste_confirm = Some("ls\nrm -rf build\n".into());
                sid = Some(s);
                "paste"
            }
            Surface::None => "",
        };
        if surface != Surface::DeleteOpening {
            for _ in 0..3 {
                raw(ctx, app, vec![]);
            }
        }
        (id, sid)
    }

    /// Where `part` is for the top dialog `id` (measured on the open surface).
    fn part_at(ctx: &egui::Context, id: &str, part: Part) -> egui::Pos2 {
        let action = |a: &str| crate::ux_dialog::part_rect(ctx, id, &format!("action.{a}")).map(|r| r.center());
        let p = match (id, part) {
            (_, Part::Cancel) => action("cancel"),
            ("delete", Part::Primary) => action("delete"),
            ("rename", Part::Primary) => action("rename"),
            ("quit", Part::Primary) => action("quit"),
            ("mute", Part::Primary) => action("mute"),
            ("paste", Part::Primary) => action("paste"),
            ("rename", Part::Field) => crate::ux_dialog::part_rect(ctx, "rename", "field.title").map(|r| r.center()),
            ("mute", Part::Field) => crate::anchors::snapshot(ctx).get("dialog.mute.calendar").map(|a| a.visual.center()),
            (_, Part::Scrim) => Some(egui::pos2(1390.0, 890.0)),
            _ => None,
        };
        p.unwrap_or(egui::pos2(1390.0, 890.0))
    }

    /// The assistive node of the top dialog's `part` (its primary or cancel).
    fn part_node(id: &str, part: Part) -> egui::Id {
        let a = match (id, part) {
            (_, Part::Cancel) => "cancel",
            ("delete", _) => "delete",
            ("rename", _) => "rename",
            ("quit", _) => "quit",
            ("mute", _) => "mute",
            _ => "paste",
        };
        egui::Id::unique(("ux-dialog", id)).with(format!("action.{a}").as_str())
    }

    /// Review 2, after round 18 (chronology): Delete's release and an assistive Click on Cancel
    /// in one frame act in their order — the release first deletes once; the Click first
    /// cancels and the release then reaches nothing.
    #[test]
    fn a_release_and_an_assistive_cancel_act_in_their_order() {
        for cancel_first in [false, true] {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            let mut app = demo_app(&ctx);
            let (id, _) = open_surface(&ctx, &mut app, Surface::Delete);
            let at = part_at(&ctx, id, Part::Primary);
            raw(&ctx, &mut app, vec![egui::Event::PointerMoved(at), button(at, true)]);
            let cancel = assistive(part_node(id, Part::Cancel), egui::accesskit::Action::Click, None);
            raw(&ctx, &mut app, if cancel_first { vec![cancel, button(at, false)] } else { vec![button(at, false), cancel] });
            raw(&ctx, &mut app, vec![]);
            assert_eq!(requests(&app, "thread/delete"), usize::from(!cancel_first), "Cancel first: {cancel_first}");
            assert!(app.ui.delete.is_none(), "Delete closed (Cancel first: {cancel_first})");
        }
    }

    /// Review 2, round 15, finding 2: a release over Cancel whose press was elsewhere is not a
    /// click on Cancel. Rename's field pressed, dragged onto Cancel and released: Rename stays
    /// open with its edit. The paste question's Paste dragged onto Cancel: still pending, no
    /// bytes typed.
    #[test]
    fn a_drag_onto_cancel_cancels_nothing() {
        let ctx = egui::Context::default();
        crate::anchors::enable(true);
        let mut app = demo_app(&ctx);
        let (id, _) = open_surface(&ctx, &mut app, Surface::Rename);
        let (from, to) = (part_at(&ctx, id, Part::Field), part_at(&ctx, id, Part::Cancel));
        raw(&ctx, &mut app, vec![egui::Event::PointerMoved(from), button(from, true)]);
        raw(&ctx, &mut app, vec![egui::Event::PointerMoved(to), button(to, false)]);
        raw(&ctx, &mut app, vec![]);
        assert_eq!(app.ui.rename.as_ref().map(|(_, t)| t.as_str()), Some("A new title"), "Rename open, its edit kept");
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        let (id, sid) = open_surface(&ctx, &mut app, Surface::PasteQuestion);
        let sid = sid.expect("a session");
        let (from, to) = (part_at(&ctx, id, Part::Primary), part_at(&ctx, id, Part::Cancel));
        raw(&ctx, &mut app, vec![egui::Event::PointerMoved(from), button(from, true)]);
        raw(&ctx, &mut app, vec![egui::Event::PointerMoved(to), button(to, false)]);
        raw(&ctx, &mut app, vec![]);
        let t = app.browsers.terms.get(sid).unwrap();
        assert!(t.paste_confirm.is_some() && t.typed_log.is_empty(), "the question is still pending, nothing typed");
    }

    /// Review 2, round 15, finding 3: an Esc goes to the top-most receiving surface. With
    /// Mute's calendar open, wheel then Esc in one frame closes only the calendar.
    #[test]
    fn wheel_and_esc_close_only_the_calendar() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        open_surface(&ctx, &mut app, Surface::MuteCalendar);
        assert!(app.ui.mute.as_ref().is_some_and(|d| d.calendar_open));
        let wheel = egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: egui::vec2(0.0, -40.0), phase: egui::TouchPhase::Move, source: egui::MouseWheelSource::Wheel, modifiers: Modifiers::NONE };
        raw(&ctx, &mut app, vec![egui::Event::PointerMoved(egui::pos2(700.0, 450.0)), wheel, press(Key::Escape, Modifiers::NONE)]);
        raw(&ctx, &mut app, vec![]);
        assert!(app.ui.mute.as_ref().is_some_and(|d| !d.calendar_open), "the calendar closed; Mute stays open");
    }

    /// Review 2, round 15, finding 3: a click settles only the surface that receives it. Quit
    /// over an edited Rename: a click on Quit's Cancel closes Quit; Rename stays, its edit kept.
    #[test]
    fn a_click_on_quit_settles_only_quit_over_rename() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        let (id, _) = open_surface(&ctx, &mut app, Surface::QuitOverRename);
        let at = part_at(&ctx, id, Part::Cancel);
        click(&ctx, &mut app, at);
        raw(&ctx, &mut app, vec![]);
        assert!(!app.ui.quit_confirm && !app.shell.quitting(), "Quit cancelled");
        assert_eq!(app.ui.rename.as_ref().map(|(_, t)| t.as_str()), Some("A new title"), "Rename open, its edit kept");
        // And an Esc goes to Quit only.
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        open_surface(&ctx, &mut app, Surface::QuitOverRename);
        raw(&ctx, &mut app, vec![press(Key::Escape, Modifiers::NONE)]);
        raw(&ctx, &mut app, vec![]);
        assert!(!app.ui.quit_confirm, "Esc closed Quit");
        assert_eq!(app.ui.rename.as_ref().map(|(_, t)| t.as_str()), Some("A new title"), "and only Quit");
    }

    /// Review 2, after round 18 (chronology, the exit guard): two whole clicks on Delete's
    /// buttons in one frame act in order — Delete first deletes once, Cancel first cancels —
    /// and the second press, inside the closed card within the double-click window, is
    /// swallowed: nothing behind the dialog is clicked (fix stays selected).
    #[test]
    fn two_clicks_on_deletes_buttons_in_one_frame_act_in_order() {
        for delete_first in [true, false] {
            let ctx = egui::Context::default();
            let mut app = demo_app(&ctx);
            let (id, _) = open_surface(&ctx, &mut app, Surface::Delete);
            let (cancel, del) = (part_at(&ctx, id, Part::Cancel), part_at(&ctx, id, Part::Primary));
            let (a, b) = if delete_first { (del, cancel) } else { (cancel, del) };
            raw(&ctx, &mut app, vec![egui::Event::PointerMoved(a), button(a, true), button(a, false), egui::Event::PointerMoved(b), button(b, true), button(b, false)]);
            raw(&ctx, &mut app, vec![]);
            assert_eq!(requests(&app, "thread/delete"), usize::from(delete_first), "Delete first: {delete_first}");
            assert!(app.ui.delete.is_none(), "the first click closed Delete (Delete first: {delete_first})");
            assert_eq!(app.client.state.selected_thread(), Some(&threads::fix()), "the second press reached nothing behind (Delete first: {delete_first})");
        }
    }

    /// Review 2, round 17: a pointer click is taken only where it was made — press and release
    /// on that control — wherever the pointer goes after (egui hit-tests a frame's click at the
    /// pointer's final position). A click on Cancel, then a move onto Delete in the same batch:
    /// Delete cancels, nothing sent. A click on the scrim then a move onto Delete: nothing.
    #[test]
    fn a_click_then_a_move_onto_delete_never_deletes() {
        for from in [Part::Cancel, Part::Scrim] {
            let ctx = egui::Context::default();
            let mut app = demo_app(&ctx);
            let (id, _) = open_surface(&ctx, &mut app, Surface::Delete);
            let (a, del) = (part_at(&ctx, id, from), part_at(&ctx, id, Part::Primary));
            raw(&ctx, &mut app, vec![egui::Event::PointerMoved(a), button(a, true), button(a, false), egui::Event::PointerMoved(del)]);
            raw(&ctx, &mut app, vec![]);
            assert_eq!(requests(&app, "thread/delete"), 0, "from {from:?}: nothing deleted");
            assert_eq!(app.ui.delete.is_none(), from == Part::Cancel, "a click on Cancel cancels; one on the scrim does nothing (from {from:?})");
        }
    }

    /// Review 2, round 17: a click on Delete — with no movement, or with the pointer moving on
    /// to Cancel after the release — deletes, once (press and release were on Delete).
    #[test]
    fn a_click_on_delete_deletes_once_wherever_the_pointer_goes_after() {
        for move_after in [false, true] {
            let ctx = egui::Context::default();
            let mut app = demo_app(&ctx);
            let (id, _) = open_surface(&ctx, &mut app, Surface::Delete);
            let (del, cancel) = (part_at(&ctx, id, Part::Primary), part_at(&ctx, id, Part::Cancel));
            let mut events = vec![egui::Event::PointerMoved(del), button(del, true), button(del, false)];
            if move_after {
                events.push(egui::Event::PointerMoved(cancel));
            }
            raw(&ctx, &mut app, events);
            raw(&ctx, &mut app, vec![]);
            assert_eq!(requests(&app, "thread/delete"), 1, "once (moving after: {move_after})");
        }
    }

    /// Review 2, round 17: a double-click on Cancel cancels, once; and an assistive Cancel with
    /// a pointer double-click on Cancel cancels in either order.
    #[test]
    fn a_double_click_on_cancel_cancels_with_or_without_an_assistive_cancel() {
        for assist in [None, Some(true), Some(false)] {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            let mut app = demo_app(&ctx);
            let (id, _) = open_surface(&ctx, &mut app, Surface::Delete);
            let cancel = part_at(&ctx, id, Part::Cancel);
            let double = [egui::Event::PointerMoved(cancel), button(cancel, true), button(cancel, false), button(cancel, true), button(cancel, false)];
            let ak = assistive(part_node(id, Part::Cancel), egui::accesskit::Action::Click, None);
            let events = match assist {
                None => double.to_vec(),
                Some(true) => std::iter::once(ak).chain(double).collect(),
                Some(false) => double.into_iter().chain(std::iter::once(ak)).collect(),
            };
            raw(&ctx, &mut app, events);
            raw(&ctx, &mut app, vec![]);
            assert_eq!(requests(&app, "thread/delete"), 0, "nothing deleted (assistive first: {assist:?})");
            assert!(app.ui.delete.is_none(), "cancelled (assistive first: {assist:?})");
        }
    }

    /// Review 2, after round 18 (chronology): Delete's release, then a press on the scrim and
    /// Esc in one frame: the release came first and deletes, once; what follows reaches a
    /// closed dialog.
    #[test]
    fn a_delete_release_before_a_scrim_press_and_esc_deletes_once() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        let (id, _) = open_surface(&ctx, &mut app, Surface::Delete);
        let (del, scrim) = (part_at(&ctx, id, Part::Primary), part_at(&ctx, id, Part::Scrim));
        raw(&ctx, &mut app, vec![egui::Event::PointerMoved(del), button(del, true)]);
        raw(&ctx, &mut app, vec![button(del, false), egui::Event::PointerMoved(scrim), button(scrim, true), press(Key::Escape, Modifiers::NONE)]);
        raw(&ctx, &mut app, vec![button(scrim, false)]);
        assert_eq!(requests(&app, "thread/delete"), 1, "deleted once");
        assert!(app.ui.delete.is_none(), "Delete closed");
    }

    /// Review 2, after round 18 (owner, 2026-12-03): a double-click on a dialog's primary acts
    /// once — its first click — and the second press is swallowed by the closed dialog's exit
    /// guard, so nothing behind it is clicked. Delete and Rename alike.
    #[test]
    fn a_double_click_on_a_primary_acts_once_and_its_second_press_is_swallowed() {
        for surface in [Surface::Delete, Surface::Rename] {
            let ctx = egui::Context::default();
            let mut app = demo_app(&ctx);
            let (id, _) = open_surface(&ctx, &mut app, surface);
            let at = part_at(&ctx, id, Part::Primary);
            raw(&ctx, &mut app, vec![egui::Event::PointerMoved(at), button(at, true), button(at, false), button(at, true), button(at, false)]);
            raw(&ctx, &mut app, vec![]);
            let (method, open) = if surface == Surface::Delete { ("thread/delete", app.ui.delete.is_some()) } else { ("thread/rename", app.ui.rename.is_some()) };
            assert_eq!(requests(&app, method), 1, "{surface:?}: once");
            assert!(!open, "{surface:?}: closed");
            assert_eq!(app.client.state.selected_thread(), Some(&threads::fix()), "{surface:?}: nothing behind was clicked");
        }
    }

    /// Review 2, round 16, finding 2, and after round 18: "alpha beta" in Search, a double- or
    /// triple-click inside "alpha" grouped into any frames, then X — each grouping ends as the
    /// same clicks one per frame do: a double-click replaces the word ("X beta"), a
    /// triple-click the line ("X").
    #[test]
    fn double_and_triple_clicks_in_a_field_end_as_one_click_a_frame() {
        let run = |groups: Vec<Vec<usize>>| {
            let ctx = egui::Context::default();
            let mut app = demo_app(&ctx);
            let (_, _, search) = composer_and_search(&ctx, &mut app);
            let r = ctx.read_response(crate::sidebar::search_field_id()).expect("Search").rect;
            let at = egui::pos2(r.left() + 12.0, search.y);
            click(&ctx, &mut app, at);
            raw(&ctx, &mut app, vec![egui::Event::Text("alpha beta".into())]);
            for _ in 0..40 {
                raw(&ctx, &mut app, vec![]);
            }
            let seq = [button(at, true), button(at, false), button(at, true), button(at, false), button(at, true), button(at, false)];
            for g in groups {
                raw(&ctx, &mut app, g.iter().map(|i| seq[*i].clone()).collect());
            }
            raw(&ctx, &mut app, vec![egui::Event::Text("X".into())]);
            app.ui.search.clone()
        };
        let double = run((0..4).map(|i| vec![i]).collect());
        let triple = run((0..6).map(|i| vec![i]).collect());
        assert_eq!(double, "X beta", "a double-click replaces the word");
        assert_eq!(triple, "X", "a triple-click replaces the line");
        for (name, groups, want) in [
            ("double/1", vec![vec![0usize, 1, 2, 3]], &double),
            ("double/2", vec![vec![0, 1], vec![2, 3]], &double),
            ("double/3", vec![vec![0], vec![1, 2], vec![3]], &double),
            ("triple/1", vec![vec![0, 1, 2, 3, 4, 5]], &triple),
            ("triple/2", vec![vec![0, 1, 2], vec![3, 4, 5]], &triple),
        ] {
            assert_eq!(&run(groups), want, "{name}");
        }
    }

    /// Review 2, round 16, finding 2: the terminal panel's tab enters inline rename on a
    /// double-click, its two clicks in one frame or in separate frames.
    #[test]
    fn a_terminal_tab_double_click_renames_in_one_frame_or_two() {
        for one_frame in [true, false] {
            let ctx = egui::Context::default();
            crate::anchors::enable(true);
            let mut app = demo_app(&ctx);
            let (sid, _) = terminal_open_on_fix(&ctx, &mut app);
            // Simulated time passes 1/60 s a frame: the setup's own clicks must be more than
            // egui's double-click delay (0.3 s) behind, or this pair counts as a triple-click.
            for _ in 0..40 {
                raw(&ctx, &mut app, vec![]);
            }
            let at = crate::anchors::snapshot(&ctx).get(&format!("terminal.panel.tab.{sid}")).map(|a| a.visual.center()).expect("the terminal tab");
            raw(&ctx, &mut app, vec![egui::Event::PointerMoved(at)]);
            if one_frame {
                raw(&ctx, &mut app, vec![button(at, true), button(at, false), button(at, true), button(at, false)]);
            } else {
                raw(&ctx, &mut app, vec![button(at, true), button(at, false)]);
                raw(&ctx, &mut app, vec![button(at, true), button(at, false)]);
            }
            raw(&ctx, &mut app, vec![]);
            assert!(app.browsers.terms.renaming.as_ref().is_some_and(|r| r.session == sid), "rename is open (one frame: {one_frame})");
        }
    }

    /// Review 2, round 16, finding 3 — as on main (a598cae: "signed-reply"): an outstanding OS
    /// paste for the composer, then two clicks in that same composer and the reply in one
    /// frame: the reply lands once.
    #[test]
    fn a_paste_reply_after_two_clicks_in_its_own_composer_lands_once() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        let (d, composer, _) = held_paste_fixture(&ctx, &mut app);
        click(&ctx, &mut app, composer);
        raw(&ctx, &mut app, vec![press(Key::V, CTRL)]);
        app.files.complete_held_paste(crate::files::Clip::Nothing);
        app.pump_files();
        for _ in 0..40 {
            raw(&ctx, &mut app, vec![]);
        }
        raw(&ctx, &mut app, vec![button(composer, true), button(composer, false), button(composer, true), button(composer, false), egui::Event::Paste("signed-reply".into())]);
        raw(&ctx, &mut app, vec![]);
        assert_eq!(app.client.draft(&d).map(|x| x.text.clone()).as_deref(), Some("signed-reply"));
        assert!(app.ui.os_pastes.is_empty());
    }

    /// Review 2, round 15: a dialog whose Esc is not a cancel is unaffected. A pending
    /// integrator request (Esc never dismisses it): a click on its own button with Esc in the
    /// same frame sends that answer, once. (P33's keyless Send and fork keeps its own tests.)
    #[test]
    fn a_dialog_whose_esc_is_not_a_cancel_is_unaffected() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        open_inbox(&mut app, "Ship it?", &serde_json::json!({ "type": "column", "children": [
            { "type": "text", "text": "Ship the build?" },
            { "type": "button", "id": "go", "label": "Ship", "kind": "primary" } ] }));
        for _ in 0..3 {
            raw(&ctx, &mut app, vec![]);
        }
        let at = crate::ux_dialog::part_rect(&ctx, "inbox", "action.b:go").expect("Ship").center();
        raw(&ctx, &mut app, vec![egui::Event::PointerMoved(at), button(at, true)]);
        raw(&ctx, &mut app, vec![button(at, false), press(Key::Escape, Modifiers::NONE)]);
        raw(&ctx, &mut app, vec![]);
        assert_eq!(requests(&app, "inbox/respond"), 1, "Ship answered, once");
        let answer = app.client.state.inbox.answers.get(&(app.client.state.targets[0].entry.id.clone(), hird_protocol::RequestId::new("d1"))).map(|a| a.summary.clone());
        assert!(answer.is_some_and(|s| s.starts_with("Ship")), "the answer is Ship, not a cancellation");
    }

    /// Review 2, round 19: input captured over a dialog never acts on what its closing reveals.
    /// One batch with Esc (it closes Delete), an assistive Click on a row under it, Ctrl+Space
    /// and F2: only Esc acts — fix stays selected, no Commander, no Rename. The same events one
    /// frame apart, each captured with the revealed window on screen, act: parser is selected.
    #[test]
    fn input_captured_over_a_dialog_never_acts_on_what_its_closing_reveals() {
        for one_batch in [true, false] {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            let mut app = demo_app(&ctx);
            reveal_dialog_rows(&mut app);
            app.apply(vec![Action::Open(threads::fix())]);
            keys(&ctx, &mut app, vec![]);
            // parser's folder is listed last: scroll its row into the window first.
            for step in 0..100 {
                let list = app.ui.list_rect;
                if app.ui.list_rows.iter().any(|(k, r)| *k == threads::parser() && list.is_some_and(|l| l.shrink(80.0).contains(r.center()))) {
                    break;
                }
                crate::ux_side::request_scroll(&ctx, "sidebar.scroll", step as f32 * 40.0);
                keys(&ctx, &mut app, vec![]);
                keys(&ctx, &mut app, vec![]);
            }
            app.apply(vec![Action::OpenDelete(threads::users())]);
            keys(&ctx, &mut app, vec![]);
            keys(&ctx, &mut app, vec![]);
            let parser = threads::parser();
            let section = crate::commander::sidebar_sections(&app).into_iter().find(|s| s.rows.iter().any(|r| r.key == parser)).expect("listed").id;
            let row = egui::Id::unique(("row", section.as_str(), parser.to_string()));
            let events = vec![press(Key::Escape, Modifiers::NONE), assistive(row, egui::accesskit::Action::Click, None), press(Key::Space, CTRL), press(Key::F2, Modifiers::NONE)];
            if one_batch {
                keys(&ctx, &mut app, events);
            } else {
                keys(&ctx, &mut app, vec![events[0].clone()]);
                keys(&ctx, &mut app, vec![events[1].clone()]);
            }
            keys(&ctx, &mut app, vec![]);
            assert!(app.ui.delete.is_none(), "Esc closed Delete (one batch: {one_batch})");
            if one_batch {
                assert_eq!(app.client.state.selected_thread(), Some(&threads::fix()), "the row was not clicked");
                assert!(app.ui.commander.is_none() && app.ui.rename.is_none(), "no shortcut acted");
            } else {
                assert_eq!(app.client.state.selected_thread(), Some(&parser), "a fresh Click acts");
            }
        }
    }

    /// Review 2, round 5: with Mute's calendar open, an assistive action under the dialog is
    /// dropped (the calendar stays open); one on a dialog control outside the calendar does
    /// what a click there does — it acts on the control and closes the calendar.
    #[test]
    fn assistive_actions_with_the_calendar_open_follow_the_pointer() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut app = demo_app(&ctx);
        reveal_dialog_rows(&mut app);
        app.apply(vec![Action::Open(threads::fix()), Action::OpenMute(threads::billing(), false)]);
        if let Some(d) = app.ui.mute.as_mut() {
            d.choose("kind", hird_core::mute::KIND_UNTIL);
            d.toggle_calendar();
        }
        for _ in 0..3 {
            keys(&ctx, &mut app, vec![]);
        }
        assert!(app.ui.mute.as_ref().is_some_and(|d| d.calendar_open));
        let parser = threads::parser();
        let section = crate::commander::sidebar_sections(&app).into_iter().find(|s| s.rows.iter().any(|r| r.key == parser)).expect("listed").id;
        let row = egui::Id::unique(("row", section.as_str(), parser.to_string()));
        let selected = app.client.state.selected_thread().cloned();
        keys(&ctx, &mut app, vec![assistive(row, egui::accesskit::Action::Click, None)]);
        keys(&ctx, &mut app, vec![]);
        assert_eq!(app.client.state.selected_thread().cloned(), selected, "under the dialog: dropped");
        assert!(app.ui.mute.as_ref().is_some_and(|d| d.calendar_open), "the calendar stays open");
        // The time field, outside the calendar: it takes the value, the calendar closes.
        let time = egui::Id::unique(("ux-dialog", "mute")).with("field.time");
        keys(&ctx, &mut app, vec![assistive(time, egui::accesskit::Action::SetValue, Some("09:15"))]);
        keys(&ctx, &mut app, vec![]);
        let d = app.ui.mute.as_ref().expect("the dialog stays open");
        assert!(!d.calendar_open, "the calendar closed");
        assert_eq!(d.time, "09:15", "the field took the value");
    }

    /// Review 2, round 3, item 2: an integrator dialog with five buttons of its own wraps its
    /// footer — rows 8 apart, in order (primary first, Dismiss and Later last), every button
    /// whole inside the card and as wide as its text — in the usual window and at the smallest.
    #[test]
    fn a_five_action_footer_wraps_and_keeps_every_button() {
        for size in [egui::vec2(1400.0, 900.0), egui::Vec2::from(crate::DESKTOP_SPLIT_FIXTURE_SIZE)] {
            let ctx = egui::Context::default();
            let mut app = demo_app(&ctx);
            app.apply(vec![Action::Open(threads::fix())]);
            let target = app.client.state.targets[0].entry.id.clone();
            let request = serde_json::json!({ "requestId": "d1", "state": "pending", "requestKind": "dialog", "title": "Release 2.14",
                "source": { "channelId": "c1", "name": "deployer" }, "channelOpen": true,
                "layout": { "type": "column", "children": [
                    { "type": "text", "text": "The release candidate passed staging. What next?" },
                    { "type": "button", "id": "ship", "label": "Ship to production now", "kind": "primary" },
                    { "type": "button", "id": "canary", "label": "Start a 10% canary" },
                    { "type": "button", "id": "hold", "label": "Hold until tomorrow morning" },
                    { "type": "button", "id": "notes", "label": "Write the release notes first" },
                    { "type": "button", "id": "abort", "label": "Abort the release", "kind": "danger" } ] } });
            app.client.state.inbox.replace(serde_json::from_value(serde_json::json!({ "target": target, "requests": [request], "channels": [{ "channelId": "c1", "name": "deployer", "connected": true }] })).unwrap());
            app.ui.inbox_dialog = Some((target, "d1".into()));
            for _ in 0..3 {
                window_frame(&ctx, &mut app, egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)), ..Default::default() });
            }
            let part = |p: &str| crate::ux_dialog::part_rect(&ctx, "inbox", p);
            let card = part("card").expect("the card");
            let order = ["b:ship", "b:canary", "b:hold", "b:notes", "b:abort", "dismiss", "later"];
            let rects: Vec<egui::Rect> = order.iter().map(|n| part(&format!("action.{n}")).unwrap_or_else(|| panic!("{n} at {size:?}"))).collect();
            for (n, r) in order.iter().zip(&rects) {
                assert!(card.contains_rect(*r), "{n} whole inside the card at {size:?}: {r:?} in {card:?}");
            }
            for (i, w) in rects.windows(2).enumerate() {
                let (a, b) = (w[0], w[1]);
                let same_row = (a.top() - b.top()).abs() < 0.5;
                assert!(if same_row { b.left() >= a.right() + 7.5 } else { (b.top() - a.bottom() - 8.0).abs() < 0.5 && b.left() <= a.left() },
                    "{} then {} in reading order at {size:?}: {a:?} {b:?}", order[i], order[i + 1]);
            }
            let last = rects.iter().map(|r| r.top()).fold(f32::MIN, f32::max);
            assert!(last > rects[0].top() + 0.5, "it wraps at {size:?}: {rects:?}");
            assert!((rects[5].top() - last).abs() < 0.5 && (rects[6].top() - last).abs() < 0.5, "Dismiss and Later on the last row");
            let font = egui::FontId::proportional(hird_core::design::text::UI.size);
            let painter_w = |t: &str| ctx.fonts_mut(|f| f.layout_no_wrap(t.to_owned(), font.clone(), egui::Color32::WHITE).size().x);
            for (r, t) in rects.iter().zip(["Ship to production now", "Start a 10% canary", "Hold until tomorrow morning", "Write the release notes first", "Abort the release", "Dismiss", "Later"]) {
                assert!(r.width() > painter_w(t), "{t} is not narrower than its text at {size:?}");
            }
        }
    }

    /// Review 2, round 2, item 2: the full-screen tab switcher stands down under a dialog
    /// (Ctrl+Tab switches without one).
    #[test]
    fn the_tab_switcher_stands_down_under_a_dialog() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        let fix = threads::fix();
        app.apply(vec![Action::Open(fix.clone())]);
        let first = app.browsers.insert(&fix);
        app.browsers.insert(&fix);
        app.browsers.select(&fix, first);
        app.browsers.set_full_screen(&fix, true);
        let shown = |app: &HirdApp| (app.browsers.areas[&fix].active, app.browsers.areas[&fix].chat);
        keys(&ctx, &mut app, vec![]);
        let before = shown(&app);
        // (Pressed and released in one frame: the switch completes at once.)
        keys(&ctx, &mut app, vec![press(Key::Tab, CTRL)]);
        assert_ne!(shown(&app), before, "without a dialog Ctrl+Tab switches");
        app.apply(vec![Action::OpenDelete(threads::parser())]);
        keys(&ctx, &mut app, vec![]);
        keys(&ctx, &mut app, vec![]);
        let before = shown(&app);
        keys(&ctx, &mut app, vec![press(Key::Tab, CTRL)]);
        assert_eq!(shown(&app), before, "under a dialog it does nothing");
        assert!(app.browsers.switch_tab_index(&fix).is_none());
        assert!(app.ui.delete.is_some());
    }

    /// Review 2, after round 18 (chronology): Esc then Enter in one batch with the calendar
    /// open end exactly as in separate frames: Esc closes the calendar without choosing its
    /// cursor (the date is unchanged), then Enter acts on the dialog.
    #[test]
    fn esc_then_enter_in_the_calendar_ends_as_in_separate_frames() {
        let mut outcomes = Vec::new();
        for one_batch in [true, false] {
            let ctx = egui::Context::default();
            let mut app = demo_app(&ctx);
            app.apply(vec![Action::Open(threads::fix()), Action::OpenMute(threads::billing(), false)]);
            if let Some(d) = app.ui.mute.as_mut() {
                d.choose("kind", hird_core::mute::KIND_UNTIL);
                d.toggle_calendar();
            }
            keys(&ctx, &mut app, vec![]);
            keys(&ctx, &mut app, vec![]);
            let date = app.ui.mute.as_ref().map(|d| d.date);
            for _ in 0..8 {
                keys(&ctx, &mut app, vec![press(Key::ArrowRight, Modifiers::NONE)]);
            }
            if one_batch {
                keys(&ctx, &mut app, vec![press(Key::Escape, Modifiers::NONE), press(Key::Enter, Modifiers::NONE)]);
            } else {
                keys(&ctx, &mut app, vec![press(Key::Escape, Modifiers::NONE)]);
                keys(&ctx, &mut app, vec![press(Key::Enter, Modifiers::NONE)]);
            }
            if let Some(d) = app.ui.mute.as_ref() {
                assert!(!d.calendar_open);
                assert_eq!(Some(d.date), date, "the calendar's cursor was not chosen");
            }
            let muted = app.demo.as_ref().unwrap().requests().into_iter().filter(|(_, m, _)| m.contains("mute")).map(|(_, m, v)| format!("{m} {v}")).collect::<Vec<_>>();
            outcomes.push((app.ui.mute.as_ref().map(|d| (d.date, d.calendar_open)), muted));
        }
        assert_eq!(outcomes[0], outcomes[1], "one batch ends as separate frames do");
    }

    /// Review 2, round 3, item 3: a transcript selection under a dialog neither hears Esc nor
    /// copies on Copy (the keyboard gate holds every key for the dialog): Esc closes the dialog
    /// and the selection is still there; Copy in a dialog's field never exports the transcript.
    #[test]
    fn a_transcript_selection_under_a_dialog_hears_no_keys() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        if let Some(h) = &app.demo {
            h.play(hird_core::demo::Scene::HarnessMarkup);
            h.drain();
        }
        app.pump_demo();
        let key = threads::users();
        app.apply(vec![Action::Open(key.clone())]);
        let frame = |app: &mut HirdApp, events: Vec<egui::Event>| -> Vec<String> {
            let mut f = eframe::Frame::_new_kittest();
            let mut out = ctx.run_ui(egui::RawInput { screen_rect: screen(), events, ..Default::default() }, |ui| eframe::App::ui(app, ui, &mut f));
            out.textures_delta.clear();
            out.platform_output.commands.iter().filter_map(|c| match c {
                egui::OutputCommand::CopyText(s) => Some(s.clone()),
                _ => None,
            }).collect()
        };
        for _ in 0..3 {
            frame(&mut app, vec![]);
        }
        // Select part of a message by dragging over it.
        let t = &app.client.state.transcripts[&key];
        let index = t.items().iter().position(|i| i.id.as_str() == "um1").expect("um1");
        let unit = hird_core::selection::Unit::new(index, 0);
        let r = app.ui.textsel.drawn(unit).expect("um1 is drawn");
        let button = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        let (a, b) = (egui::pos2(r.left() + 1.0, r.top() + 6.0), egui::pos2(r.left() + 80.0, r.top() + 6.0));
        frame(&mut app, vec![egui::Event::PointerMoved(a), button(a, true)]);
        frame(&mut app, vec![egui::Event::PointerMoved(b)]);
        frame(&mut app, vec![button(b, false)]);
        let selected = app.ui.textsel.selection().expect("a selection");
        // A dialog over it: Esc with a Copy in one batch.
        app.apply(vec![Action::OpenDelete(threads::parser())]);
        frame(&mut app, vec![]);
        frame(&mut app, vec![]);
        let copied = frame(&mut app, vec![press(Key::Escape, Modifiers::NONE), egui::Event::Copy]);
        assert!(copied.is_empty(), "the transcript was not copied: {copied:?}");
        assert!(app.ui.delete.is_none(), "Esc closed the dialog");
        assert_eq!(app.ui.textsel.selection(), Some(selected), "the selection is kept");
        // Copy in a dialog's field: never the transcript's text.
        let text = app.ui.textsel.copy(|_| Vec::new());
        app.ui.rename = Some((threads::parser(), "Try the new parser".into()));
        frame(&mut app, vec![]);
        frame(&mut app, vec![]);
        let copied = frame(&mut app, vec![egui::Event::Copy]);
        assert!(!copied.contains(&text), "Copy in the field did not export the transcript: {copied:?}");
        assert_eq!(app.ui.textsel.selection(), Some(selected));
    }

    /// Granting a never-ask mode is explicit in both scopes (review 2, item 1): the dialog opens
    /// on Cancel, Enter there cancels; on "Only this thread" and on "Apply to all" no Enter (with
    /// or without Ctrl) applies anything; Space on "Only this thread" applies it to this thread.
    #[test]
    fn worker_mode_dialog_for_bypass_takes_no_enter_in_either_scope() {
        let set_mode = |app: &HirdApp| app.demo.as_ref().unwrap().requests().iter().filter(|(_, method, _)| method == "thread/setMode").count();
        let ctx = egui::Context::default();
        let mut app = worker_mode_dialog(&ctx);
        keys(&ctx, &mut app, vec![]);
        keys(&ctx, &mut app, vec![]);
        keys(&ctx, &mut app, vec![press(Key::Enter, Modifiers::NONE)]);
        assert!(app.client.state.mode_confirm.is_none(), "Enter on Cancel cancels");
        assert_eq!(set_mode(&app), 0);

        let ctx = egui::Context::default();
        let mut app = worker_mode_dialog(&ctx);
        keys(&ctx, &mut app, vec![]);
        keys(&ctx, &mut app, vec![]);
        // Cancel → Apply to all.
        keys(&ctx, &mut app, vec![press(Key::Tab, Modifiers::SHIFT)]);
        for m in [Modifiers::NONE, CTRL, Modifiers::SHIFT] {
            keys(&ctx, &mut app, vec![press(Key::Enter, m)]);
        }
        assert!(app.client.state.mode_confirm.is_some(), "no Enter applies to all");
        // → Only this thread.
        keys(&ctx, &mut app, vec![press(Key::Tab, Modifiers::SHIFT)]);
        for m in [Modifiers::NONE, CTRL, Modifiers::SHIFT] {
            keys(&ctx, &mut app, vec![press(Key::Enter, m)]);
        }
        assert!(app.client.state.mode_confirm.is_some(), "no Enter applies it to this thread");
        assert_eq!(set_mode(&app), 0);
        keys(&ctx, &mut app, vec![press(Key::Space, Modifiers::NONE)]);
        assert!(app.client.state.mode_confirm.is_none());
        assert_eq!(set_mode(&app), 1, "Space applies it, once");
    }

    #[test]
    fn back_and_forward_through_threads_settings_and_drafts() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        let (orch, fix, billing) = (threads::orchestrator(), threads::fix(), threads::billing());
        app.apply(vec![Action::Open(fix.clone())]);
        // Reading somewhere in the frame decoder.
        app.ui.history.set_anchor(Some(Anchor { item: "f3".into(), offset: 7.0 }));
        app.apply(vec![Action::Open(billing.clone())]);
        app.apply(vec![Action::Settings(true)]);
        assert!(app.ui.settings);
        // Back from Settings returns to the thread that was open.
        app.apply(vec![Action::Settings(false)]);
        assert!(!app.ui.settings);
        assert_eq!(app.client.state.selected_thread(), Some(&billing));
        app.apply(vec![Action::Nav(-1)]);
        assert_eq!(app.client.state.selected_thread(), Some(&fix));
        assert_eq!(app.ui.restore, Some(Anchor { item: "f3".into(), offset: 7.0 }), "lands where the user was reading");
        // Forward is available after going back; a new place drops it.
        let exists = |p: &Place| app.place_exists(p);
        assert!(app.ui.history.can_forward(&exists));
        app.apply(vec![Action::Open(orch.clone())]);
        let exists = |p: &Place| app.place_exists(p);
        assert!(!app.ui.history.can_forward(&exists));
        // The list jumps several steps at once: back two from the orchestrator.
        app.apply(vec![Action::Nav(-2)]);
        assert_eq!(app.client.state.selected_thread(), Some(&orch));
        let exists = |p: &Place| app.place_exists(p);
        let fwd: Vec<Place> = app.ui.history.menu(true, &exists).into_iter().map(|(_, e)| e.place.clone()).collect();
        assert_eq!(fwd, [Place::Thread(fix), Place::Thread(orch)], "the skipped entries stay forward");
    }

    #[test]
    fn the_mouse_side_buttons_and_alt_arrows_go_back_and_forward() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        let (orch, fix) = (threads::orchestrator(), threads::fix());
        app.apply(vec![Action::Open(fix.clone())]);
        assert_eq!(app.client.state.selected_thread(), Some(&fix));
        let press = |b: egui::PointerButton| egui::Event::PointerButton { pos: egui::pos2(10.0, 10.0), button: b, pressed: true, modifiers: Default::default() };
        let key = |k: Key| egui::Event::Key { key: k, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::ALT };
        for (events, want) in [
            (vec![press(egui::PointerButton::Extra1)], &orch),
            (vec![press(egui::PointerButton::Extra2)], &fix),
            (vec![key(Key::ArrowLeft)], &orch),
            (vec![key(Key::ArrowRight)], &fix),
        ] {
            let input = egui::RawInput { events, ..Default::default() };
            let mut actions = Vec::new();
            let mut out = ctx.run_ui(input, |ui| {
                app.keyboard(ui.ctx());
                app.run_shortcuts(ui.ctx(), &mut actions);
            });
            out.textures_delta.clear();
            app.apply(actions);
            assert_eq!(app.client.state.selected_thread(), Some(want));
        }
    }

    #[derive(Debug)]
    struct Dropped(std::path::PathBuf);

    impl egui::DroppedFile for Dropped {
        fn path(&self) -> &std::path::Path {
            &self.0
        }
        fn bytes(&self) -> Result<Vec<u8>, String> {
            std::fs::read(&self.0).map_err(|e| e.to_string())
        }
    }

    /// One frame of the whole window (`App::ui`), headless — then as many more as the input
    /// queue needs to deliver it all (the window repaints while input waits), so a test's
    /// batch has been handled when this returns.
    pub(crate) fn window_frame(ctx: &egui::Context, app: &mut HirdApp, mut input: egui::RawInput) {
        // As the window does: the input passes the app's hook first (into the queue).
        eframe::App::raw_input_hook(app, ctx, &mut input);
        let mut frame = eframe::Frame::_new_kittest();
        let screen = input.screen_rect;
        let mut out = ctx.run_ui(input, |ui| eframe::App::ui(app, ui, &mut frame));
        out.textures_delta.clear();
        for _ in 0..64 {
            if crate::input_queue::on(ctx).lock().expect("the input queue").is_empty() {
                return;
            }
            let mut out = ctx.run_ui(egui::RawInput { screen_rect: screen, ..Default::default() }, |ui| eframe::App::ui(app, ui, &mut frame));
            out.textures_delta.clear();
        }
        panic!("the input queue did not drain in 64 frames");
    }

    #[test]
    fn shell_approval_helper_wraps_and_opens_explanation_settings_without_answering() {
        use egui::{Event, PointerButton};
        use hird_core::design::{control, space};

        for (size, scene) in [([1280., 800.], "02"), (crate::DESKTOP_SPLIT_FIXTURE_SIZE, "02@e-pane")] {
            let ctx = egui::Context::default();
            let mut app = demo_app(&ctx);
            crate::screenshot::setup(&mut app, scene);
            crate::anchors::enable(true);
            let frame = |app: &mut HirdApp, events| {
                full_pass(&ctx, app, egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size.into())),
                    events, ..Default::default()
                });
            };
            for _ in 0..8 {
                app.pump_demo();
                frame(&mut app, vec![]);
            }
            let anchors = crate::anchors::snapshot(&ctx);
            let allow = anchors.get("transcript.card.r-index.approval:allow")
                .unwrap_or_else(|| panic!("{scene}: missing approval; anchors {:?}", anchors.keys())).hit.unwrap();
            let deny = anchors["transcript.card.r-index.approval:deny"].hit.unwrap();
            let helper = anchors["transcript.card.r-index.chooseExplanation"].hit.unwrap();
            assert_eq!(allow.height(), control::HEIGHT);
            assert_eq!(deny.left() - allow.right(), space::XS);
            assert_eq!(allow.top(), deny.top());
            assert!(!helper.intersects(allow) && !helper.intersects(deny));
            if scene.ends_with("@e-pane") {
                assert_eq!(helper.left(), allow.left());
                assert_eq!(helper.top() - allow.bottom(), space::S);
            } else {
                assert_eq!(helper.center().y, allow.center().y);
            }
            let header = anchors["thread.subtitle"].visual;
            assert_eq!(anchors["thread.transcript"].visual.top() - header.bottom(), space::L);
            let pending = |app: &HirdApp| app.client.state.transcripts[&threads::index()].items().iter().any(|item| {
                matches!(&item.body, hird_protocol::ItemBody::Request(r)
                    if r.request_id.as_str() == "r-index" && r.state == hird_protocol::RequestState::Pending)
            });
            assert!(pending(&app));
            assert!(!app.ui.settings);
            let pos = helper.center();
            frame(&mut app, vec![Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                frame(&mut app, vec![Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE }]);
            }
            assert!(app.ui.settings);
            assert_eq!(app.ui.settings_page, hird_core::settings::Page::Approvals);
            assert!(pending(&app), "opening explanation settings does not submit a decision");
        }
    }

    #[test]
    fn shell_keeps_the_composer_usable_while_confirming_a_question_dismissal() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        let key = threads::parser();
        app.open(&key, None);
        app.pump_demo();
        app.demo.as_ref().unwrap().ask_dismissible_question(&key, false);
        app.pump_demo();
        app.apply(vec![Action::Open(key.clone()), Action::TypeHere]);
        assert!(app.ui.focus_composer, "a pending question does not take the keyboard");
        app.client.state.drafts.entry(key).or_default().text = "Separate message".into();
        crate::anchors::enable(true);
        for _ in 0..6 { window_frame(&ctx, &mut app, egui::RawInput { screen_rect: screen(), ..Default::default() }); }
        let activate = |app: &mut HirdApp, step: &str| {
            let anchor = format!("transcript.card.r-dismiss.{step}");
            let at = crate::anchors::snapshot(&ctx)[&anchor].hit.unwrap().center();
            click_at(&ctx, app, at, egui::PointerButton::Primary, Modifiers::NONE);
            for _ in 0..4 { window_frame(&ctx, app, egui::RawInput { screen_rect: screen(), ..Default::default() }); }
        };
        let dismissals = |app: &HirdApp| app.demo.as_ref().unwrap().requests().into_iter()
            .filter(|(_, method, _)| method == hird_protocol::methods::names::REQUEST_DISMISS).count();
        assert!(crate::anchors::snapshot(&ctx)["composer.action.send"].hit.is_some());
        activate(&mut app, "dismiss");
        assert_eq!(dismissals(&app), 0);
        activate(&mut app, "dismissCancel");
        assert_eq!(dismissals(&app), 0);
        activate(&mut app, "dismiss");
        activate(&mut app, "dismissConfirm");
        assert_eq!(dismissals(&app), 1);
        // Headless window_frame paints only; production logic pumps the attached journal before paint.
        app.pump_demo();
        window_frame(&ctx, &mut app, egui::RawInput { screen_rect: screen(), ..Default::default() });
        assert!(!crate::anchors::snapshot(&ctx).contains_key("transcript.card.r-dismiss"));
    }

    #[test]
    fn shell_question_choices_submit_the_exact_answers_only_after_required_fields() {
        use egui::{Event, Key, PointerButton};
        use hird_protocol::{QuestionId, RequestId};

        for by_keys in [false, true] {
            let ctx = egui::Context::default();
            let mut app = demo_app(&ctx);
            crate::screenshot::setup(&mut app, "05@pending");
            crate::anchors::enable(true);
            let frame = |app: &mut HirdApp, events| {
                window_frame(&ctx, app, egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280., 900.))),
                    events, ..Default::default()
                });
            };
            let click = |app: &mut HirdApp, part: &str| {
                let id = format!("transcript.card.r-q1.question.{part}");
                let anchor = crate::anchors::snapshot(&ctx)[&id];
                let pos = anchor.visual.center();
                frame(app, vec![Event::PointerMoved(pos)]);
                for pressed in [true, false] {
                    frame(app, vec![Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE }]);
                }
            };
            let press_key = |app: &mut HirdApp, key, modifiers| {
                frame(app, vec![Event::ModifiersChanged(modifiers), Event::Key {
                    key, physical_key: None, pressed: true, repeat: false, modifiers,
                }]);
                frame(app, vec![Event::Key {
                    key, physical_key: None, pressed: false, repeat: false, modifiers,
                }, Event::ModifiersChanged(Modifiers::NONE)]);
            };
            let key = |app: &mut HirdApp, key| press_key(app, key, Modifiers::NONE);
            let tab_to = |app: &mut HirdApp, part: &str, reverse: bool| {
                let id = format!("transcript.card.r-q1.question.{part}");
                for _ in 0..16 {
                    if let Some(anchor) = crate::anchors::snapshot(&ctx).get(&id)
                        && ctx.memory(|m| m.focused()).and_then(|id| ctx.read_response(id))
                            .is_some_and(|focused| focused.rect.center().distance(anchor.visual.center()) < 1.0)
                    {
                        return;
                    }
                    press_key(app, Key::Tab, if reverse { Modifiers::SHIFT } else { Modifiers::NONE });
                }
                panic!("Tab never reached {part}");
            };
            let sent = |app: &HirdApp| {
                app.demo.as_ref().unwrap().requests().into_iter().filter(|(_, method, params)| {
                    method == "request/respond" && params["requestId"] == "r-q1"
                }).collect::<Vec<_>>()
            };
            let draft_key = (threads::fix(), RequestId::new("r-q1"));
            app.ui.focus_card = Some("q1".into());
            for _ in 0..8 {
                app.pump_demo();
                frame(&mut app, vec![]);
            }
            let submit = || crate::anchors::snapshot(&ctx)["transcript.card.r-q1.question.submit"].hit;
            assert!(submit().is_none());
            assert!(sent(&app).is_empty());
            if by_keys {
                key(&mut app, Key::ArrowDown);
                assert!(app.ui.questions[&draft_key].selected[&QuestionId::new("approach")].is_empty());
                key(&mut app, Key::Enter);
            } else {
                click(&mut app, "submit");
                assert!(sent(&app).is_empty());
                click(&mut app, "approach.option.1");
            }
            assert_eq!(app.ui.questions[&draft_key].selected[&QuestionId::new("approach")], ["Rewrite the reader".to_owned()].into_iter().collect());
            assert!(submit().is_none(), "Scope still needs an answer");
            assert!(sent(&app).is_empty());
            for part in ["scope.option.2", "scope.option.0"] {
                if by_keys {
                    tab_to(&mut app, part, part == "scope.option.0");
                    key(&mut app, Key::Space);
                } else {
                    click(&mut app, part);
                }
            }
            assert!(submit().is_some());
            assert!(sent(&app).is_empty(), "editing selections does not submit");
            if by_keys {
                tab_to(&mut app, "ownWords", false);
                key(&mut app, Key::Enter);
            } else {
                click(&mut app, "ownWords");
            }
            frame(&mut app, vec![Event::Text("Keep the length check".into())]);
            if by_keys {
                tab_to(&mut app, "submit", false);
                key(&mut app, Key::Enter);
            } else {
                click(&mut app, "submit");
            }
            let calls = sent(&app);
            assert_eq!(calls.len(), 1);
            let answers = &calls[0].2["response"]["answers"];
            assert_eq!(answers["approach"]["selected"], serde_json::json!(["Rewrite the reader"]));
            assert_eq!(answers["approach"]["other"], "Keep the length check");
            assert_eq!(answers["scope"]["selected"], serde_json::json!(["hird-protocol","hird-core"]));
        }
    }

    #[test]
    fn shell_approval_actions_send_the_provider_decision_once() {
        use egui::{Key, PointerButton};
        for decision in ["allow", "allow-thread", "deny"] {
            for keyboard in [false, true] {
                let ctx = egui::Context::default();
                let mut app = demo_app(&ctx);
                crate::screenshot::setup(&mut app, "01");
                crate::anchors::enable(true);
                let calls = |app: &HirdApp| app.demo.as_ref().unwrap().requests().into_iter().filter(|(_, method, params)| {
                    method == "request/respond" && params["requestId"] == "r-fix"
                }).map(|(_, _, params)| params).collect::<Vec<_>>();
                let frame = |app: &mut HirdApp, events| window_frame(&ctx, app, egui::RawInput { screen_rect: screen(), events, ..Default::default() });
                if keyboard {
                    app.ui.focus_card = Some("f5".into());
                }
                for _ in 0..6 {
                    app.pump_demo();
                    frame(&mut app, vec![]);
                }
                assert!(calls(&app).is_empty());
                if keyboard {
                    if decision == "allow-thread" {
                        frame(&mut app, vec![press(Key::Tab, Modifiers::NONE)]);
                    }
                    let key = if decision == "deny" { Key::Escape } else { Key::Enter };
                    frame(&mut app, vec![press(key, Modifiers::NONE)]);
                } else {
                    let anchor = format!("transcript.card.r-fix.approval:{decision}");
                    let at = crate::anchors::snapshot(&ctx)[&anchor].hit.unwrap().center();
                    click_at(&ctx, &mut app, at, PointerButton::Primary, Modifiers::NONE);
                }
                let sent = calls(&app);
                assert_eq!(sent.len(), 1, "{decision}, keyboard {keyboard}: {sent:?}");
                assert_eq!(sent[0]["threadId"], threads::fix().thread.as_str());
                assert_eq!(sent[0]["response"]["decision"], decision);
            }
        }
    }

    #[test]
    fn narrow_strip_drawer_restores_each_opener_and_preserves_the_saved_sidebar() {
        crate::anchors::enable(true);
        for (width, trigger) in [(720.0, "expand"), (720.0, "search"), (959.0, "expand"), (999.0, "search")] {
            let ctx = egui::Context::default();
            let mut app = demo_app(&ctx);
            app.ui.layout_size = Some(egui::vec2(width, 600.0));
            app.ui.sidebar.width = 345.0;
            app.ui.sidebar.collapsed = trigger == "search";
            let saved = app.ui.sidebar;
            shell_draw_fixture(&mut app, &ctx);
            assert!(app.ui.sidebar_drawer.is_none());
            assert!(!crate::anchors::snapshot(&ctx).contains_key("sidebar.search"));
            shell_press_anchor(&mut app, &ctx, &format!("sidebar.bar.{trigger}"));
            let anchors = crate::anchors::snapshot(&ctx);
            let drawer = anchors["sidebar.drawer"].visual;
            let search = anchors["sidebar.search"].hit.unwrap();
            assert_eq!(drawer, egui::Rect::from_min_max(egui::pos2(0.0, 40.0), egui::pos2(280.0, 600.0)));
            assert!(drawer.contains_rect(search));
            let regions = crate::anchors::regions(&ctx);
            assert_eq!(regions["sidebar"].width(), hird_core::strip::STRIP_WIDTH);
            assert_eq!(regions["sidebar-drawer"], drawer);
            assert_eq!(crate::anchors::owner("sidebar.search", &regions), Some("sidebar-drawer"));
            assert_eq!(crate::anchors::foreground(&ctx).surfaces["sidebar.drawer"].policy, crate::anchors::OverlayPolicy::Transient);
            assert!(ctx.memory(|m| m.has_focus(crate::sidebar::search_field_id())));
            keys(&ctx, &mut app, vec![egui::Event::Text("billing".into())]);
            assert_eq!(app.ui.search, "billing");
            keys(&ctx, &mut app, vec![press(Key::Escape, Modifiers::NONE)]);
            shell_draw_fixture(&mut app, &ctx);
            assert!(app.ui.sidebar_drawer.is_none());
            assert!(ctx.memory(|m| m.has_focus(egui::Id::unique(("strip", trigger)))));
            assert_eq!(app.ui.sidebar.width, saved.width);
            assert_eq!(app.ui.sidebar.collapsed, saved.collapsed);
        }
    }

    #[test]
    fn narrow_search_binding_focuses_the_drawer_and_returns_to_the_composer() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        app.ui.layout_size = Some(egui::vec2(999.0, 600.0));
        app.ui.focus_composer = true;
        shell_draw_fixture(&mut app, &ctx);
        let opener = ctx.memory(|m| m.focused()).expect("focused composer");
        assert!(ctx.text_edit_focused());
        assert_ne!(opener, crate::sidebar::search_field_id());
        keys(&ctx, &mut app, vec![press(Key::K, CTRL)]);
        shell_draw_fixture(&mut app, &ctx);
        assert!(app.ui.sidebar_drawer.is_some());
        assert!(ctx.memory(|m| m.has_focus(crate::sidebar::search_field_id())));
        keys(&ctx, &mut app, vec![press(Key::Escape, Modifiers::NONE)]);
        shell_draw_fixture(&mut app, &ctx);
        assert!(app.ui.sidebar_drawer.is_none());
        assert!(ctx.memory(|m| m.has_focus(opener)));
    }

    #[test]
    fn narrow_drawer_conversation_hit_opens_its_thread() {
        crate::anchors::enable(true);
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        app.ui.layout_size = Some(egui::vec2(999.0, 600.0));
        shell_draw_fixture(&mut app, &ctx);
        shell_press_anchor(&mut app, &ctx, "sidebar.bar.search");
        keys(&ctx, &mut app, vec![egui::Event::Text("auth".into())]);
        shell_draw_fixture(&mut app, &ctx);
        let hit = threads::search();
        shell_press_anchor(&mut app, &ctx, &format!("sidebar.conversation.{hit}"));
        assert_eq!(app.client.state.selected_thread(), Some(&hit));
        assert!(app.ui.sidebar_drawer.is_none());
    }

    #[test]
    fn narrow_drawer_filter_opens_the_exact_matching_thread() {
        crate::anchors::enable(true);
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        app.ui.layout_size = Some(egui::vec2(999.0, 600.0));
        let fix = threads::fix();
        assert_ne!(app.client.state.selected_thread(), Some(&fix));
        shell_draw_fixture(&mut app, &ctx);
        shell_press_anchor(&mut app, &ctx, "sidebar.bar.search");
        keys(&ctx, &mut app, vec![egui::Event::Text("Fix frame decoder".into())]);
        shell_draw_fixture(&mut app, &ctx);
        let anchors = crate::anchors::snapshot(&ctx);
        assert!(!anchors.contains_key(&format!("sidebar.row.{}", threads::orchestrator())));
        assert!(anchors.contains_key(&format!("sidebar.row.{fix}")));
        shell_press_anchor(&mut app, &ctx, &format!("sidebar.row.{fix}"));
        assert_eq!(app.client.state.selected_thread(), Some(&fix));
        assert!(app.ui.sidebar_drawer.is_none());
    }

    #[test]
    fn narrow_caption_hits_emit_the_native_window_commands() {
        crate::anchors::enable(true);
        for (maximized, id, expected) in [
            (false, "minimize", egui::ViewportCommand::Minimized(true)),
            (false, "maximize", egui::ViewportCommand::Maximized(true)),
            (true, "maximize", egui::ViewportCommand::Maximized(false)),
            (false, "close", egui::ViewportCommand::Close),
        ] {
            let ctx = egui::Context::default();
            crate::titlebar::set_compositor_managed(&ctx, false);
            let mut app = demo_app(&ctx);
            crate::screenshot::setup(&mut app, "narrow-360-update");
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(360.0, 600.0));
            let input = |events| {
                let mut input = egui::RawInput { screen_rect: Some(screen), events, ..Default::default() };
                input.viewports.entry(egui::ViewportId::ROOT).or_default().maximized = Some(maximized);
                input
            };
            assert!(!full_pass(&ctx, &mut app, input(vec![])).contains(&expected));
            let at = crate::anchors::snapshot(&ctx)[&format!("titlebar.{id}")].hit.unwrap().center();
            let point = |pressed| egui::Event::PointerButton {
                pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE,
            };
            full_pass(&ctx, &mut app, input(vec![egui::Event::PointerMoved(at)]));
            assert!(!full_pass(&ctx, &mut app, input(vec![point(true)])).contains(&expected));
            assert_eq!(full_pass(&ctx, &mut app, input(vec![point(false)]))
                .iter().filter(|cmd| **cmd == expected).count(), 1, "{id}");
        }
    }

    #[test]
    fn narrow_caption_actions_keep_their_hits_across_update_states_and_widths() {
        crate::anchors::enable(true);
        let ctx = egui::Context::default();
        crate::titlebar::set_compositor_managed(&ctx, false);
        let mut app = demo_app(&ctx);
        for size in [360.0, 540.0, 720.0, 959.0, 960.0, 999.0, 1000.0, 1280.0] {
            let mut slot = None;
            for state in ["update", "progress", "ready"] {
                crate::screenshot::setup(&mut app, &format!("narrow-960-{state}"));
                app.ui.layout_size = Some(egui::vec2(size, 600.0));
                shell_draw_fixture(&mut app, &ctx);
                let anchors = crate::anchors::snapshot(&ctx);
                for (name, i) in [("close", 0.0), ("maximize", 1.0), ("minimize", 2.0), ("update", 3.0)] {
                    let a = anchors[&format!("titlebar.{name}")];
                    assert_eq!(a.visual, egui::Rect::from_min_size(egui::pos2(size - 8.0 - (i + 1.0) * 32.0, 4.0), egui::Vec2::splat(32.0)));
                    assert_eq!(a.hit, (state != "progress" || name != "update").then_some(a.visual));
                }
                let update = anchors["titlebar.update"].visual;
                assert_eq!(*slot.get_or_insert(update), update);
            }
        }
    }

    fn shell_draw_fixture(app: &mut HirdApp, ctx: &egui::Context) {
        for _ in 0..3 {
            window_frame(ctx, app, egui::RawInput { screen_rect: screen(), ..Default::default() });
        }
    }

    fn shell_press_anchor(app: &mut HirdApp, ctx: &egui::Context, id: &str) {
        let anchors = crate::anchors::snapshot(ctx);
        let at = anchors.get(id).and_then(|a| a.hit).unwrap_or_else(|| panic!("missing hit for {id}")).center();
        click_at(ctx, app, at, egui::PointerButton::Primary, Modifiers::NONE);
        shell_draw_fixture(app, ctx);
    }

    #[test]
    fn shell_create_pr_applies_the_selected_base_and_draft_to_the_request() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        let key = threads::fix();
        app.open(&key, None);
        app.client.open_create_pr(&key);
        for _ in 0..6 { app.pump_demo(); }
        let dialog = app.client.state.create_pr.as_mut().unwrap();
        let hird_core::pr::Prepare::Ready(ready) = &mut dialog.prepare else { panic!("demo forge was not ready") };
        ready.branches = vec!["main".into(), "release-fixture".into()];
        dialog.base = "main".into();
        dialog.edited = true;
        assert!(!dialog.draft);
        crate::anchors::enable(true);
        shell_draw_fixture(&mut app, &ctx);
        shell_press_anchor(&mut app, &ctx, "dialog.create-pr.field.base");
        shell_press_anchor(&mut app, &ctx, "menu.item.pr.base.release-fixture");
        assert_eq!(app.client.state.create_pr.as_ref().unwrap().base, "release-fixture");
        assert!(!app.client.state.create_pr.as_ref().unwrap().draft);
        shell_press_anchor(&mut app, &ctx, "dialog.create-pr.field.draft");
        assert!(app.client.state.create_pr.as_ref().unwrap().draft);
        let created = |app: &HirdApp| app.demo.as_ref().unwrap().requests().into_iter().filter(|(_, method, _)| method == "forge/pr/create").collect::<Vec<_>>();
        assert!(created(&app).is_empty());
        shell_press_anchor(&mut app, &ctx, "dialog.create-pr.action.create");
        let requests = created(&app);
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].2["threadId"], key.thread.as_str());
        assert_eq!(requests[0].2["base"], "release-fixture");
        assert_eq!(requests[0].2["draft"], true);
    }

    #[test]
    fn shell_checkout_selectors_apply_the_chosen_project_and_worktree() {
        use hird_core::moving::Destination;
        use hird_core::projects::{Project, RepoLocation};
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        let key = threads::fix();
        let other = threads::billing();
        let initial = "/home/dev/move-fixture";
        let alternate = "/home/dev/move-fixture-checkout";
        let target_folder = "/home/dev/move-fixture/services";
        let expected_folder = "/home/dev/move-fixture-checkout/services";
        let repo = format!("{initial}/.git");
        let name = "move-fixture";
        app.new_thread();
        for _ in 0..6 { app.pump_demo(); }
        let draft = app.client.state.new_threads[0].id;
        let project = Project {
            id: format!("{}/{name}", key.target), wire_id: name.into(), name: "Move fixture".into(),
            target: key.target.clone(), folder: target_folder.into(), discovery: None, change_folder_supported: false, folder_missing:None, default_tier: None, identity: None, created_at: 0,
            repo: Some(RepoLocation { repo: repo.clone(), relative: "services".into(), checkout: Some("main".into()), root: initial.into() }),
        };
        app.client.state.projects.push(project.clone());
        app.client.state.threads.get_mut(&other).unwrap().summary.repo = Some(hird_protocol::RepoLocation {
            repo: repo.into(), relative: ".".into(), root: alternate.into(), worktree_name: Some("feature-fixture".into()),
        });
        app.client.set_draft_project(draft, &project.id);
        assert_eq!(app.client.state.new_threads[0].cwd.as_ref().unwrap().as_str(), target_folder);
        crate::anchors::enable(true);
        shell_draw_fixture(&mut app, &ctx);
        shell_press_anchor(&mut app, &ctx, "draft.sentence.worktree");
        shell_press_anchor(&mut app, &ctx, &format!("menu.item.worktree:{alternate}"));
        assert_eq!(app.client.state.new_threads[0].cwd.as_ref().unwrap().as_str(), expected_folder);

        app.apply(vec![Action::OpenMove(vec![key], None)]);
        let d = app.ui.move_dialog.as_mut().unwrap();
        d.project = None;
        assert!(d.destination().is_none());
        shell_draw_fixture(&mut app, &ctx);
        shell_press_anchor(&mut app, &ctx, "dialog.move.field.project");
        shell_press_anchor(&mut app, &ctx, "menu.item.move.project.move-fixture");
        let d = app.ui.move_dialog.as_ref().unwrap();
        assert_eq!(d.destination(), Some(Destination { project: name.into(), worktree: None }));
        assert_eq!(d.folder(&app.client.state).as_deref(), Some(target_folder));
        shell_press_anchor(&mut app, &ctx, "dialog.move.field.worktree");
        shell_press_anchor(&mut app, &ctx, &format!("menu.item.move.worktree.{alternate}"));
        let d = app.ui.move_dialog.as_ref().unwrap();
        assert_eq!(d.destination(), Some(Destination { project: name.into(), worktree: Some(alternate.into()) }));
        assert_eq!(d.folder(&app.client.state).as_deref(), Some(expected_folder));
    }

    #[test]
    fn shell_plan_and_command_groups_open_and_close_their_activity_details() {
        use serde_json::json;
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        let key = threads::fix();
        app.open(&key, None);
        for _ in 0..6 { app.pump_demo(); }
        let mut items = vec![serde_json::from_value(json!({
            "id":"plan-fixture", "turnId":"f-t1", "status":"completed", "kind":"plan",
            "steps":[{"text":"Read results", "state":"completed"}]
        })).unwrap(),serde_json::from_value(json!({
            "id":"prompt-fixture", "turnId":"f-t1", "status":"completed", "kind":"userMessage", "parts":[{"type":"text", "text":"Check the changes"}]
        })).unwrap()];
        for i in 0..7 {
            items.push(serde_json::from_value(json!({
                "id":format!("command-{i}"), "turnId":"f-t1", "status":"completed", "kind":"toolCall",
                "tool":"command", "title":format!("Check {i}"), "output":"Successful"
            })).unwrap());
        }
        app.client.state.transcripts.get_mut(&key).unwrap().replace_all(items, 10_000_000);
        crate::anchors::enable(true);
        shell_draw_fixture(&mut app, &ctx);
        let plan = (key.clone(), "plan-fixture".into());
        assert!(!app.ui.expansion.lines.contains(&plan));
        shell_press_anchor(&mut app, &ctx, "transcript.row.plan-fixture");
        assert!(app.ui.expansion.lines.contains(&plan));
        shell_press_anchor(&mut app, &ctx, "transcript.row.plan-fixture");
        assert!(!app.ui.expansion.lines.contains(&plan));

        let group = (key, "command-0".into());
        assert!(!app.ui.expansion.runs.contains(&group));
        assert!(!crate::anchors::snapshot(&ctx).contains_key("transcript.row.command-6"));
        shell_press_anchor(&mut app, &ctx, "transcript.row.~folded:command-0");
        assert!(app.ui.expansion.runs.contains(&group));
        assert!(crate::anchors::snapshot(&ctx).contains_key("transcript.row.command-6"));
        shell_press_anchor(&mut app, &ctx, "transcript.row.~folded:command-0");
        assert!(!app.ui.expansion.runs.contains(&group));
        assert!(!crate::anchors::snapshot(&ctx).contains_key("transcript.row.command-6"));
    }

    #[test]
    fn shell_long_diff_reveals_the_rest_for_only_that_file() {
        use serde_json::json;
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        let key = threads::fix();
        app.open(&key, None);
        for _ in 0..6 { app.pump_demo(); }
        let diff = format!("diff --git a/fixture.rs b/fixture.rs\n--- a/fixture.rs\n+++ b/fixture.rs\n@@ -1,22 +1,22 @@\n{}@@ -40,22 +40,22 @@\n{}", " unchanged\n".repeat(22), " trailing\n".repeat(22));
        let item = serde_json::from_value(json!({
            "id":"diff-fixture", "turnId":"f-t1", "status":"completed", "kind":"toolCall",
            "tool":"fileChange", "title":"Edit fixture.rs", "output":diff
        })).unwrap();
        app.client.state.transcripts.get_mut(&key).unwrap().replace_all(vec![item], 10_000_000);
        crate::anchors::enable(true);
        shell_draw_fixture(&mut app, &ctx);
        let file = (key, "diff-fixture".into(), 0);
        assert!(app.ui.expansion.rest.is_empty());
        shell_press_anchor(&mut app, &ctx, "transcript.row.diff-fixture#0");
        assert!(app.ui.expansion.files.contains(&file));
        assert!(app.ui.expansion.rest.is_empty());
        shell_press_anchor(&mut app, &ctx, "transcript.row.diff-fixture#0.more");
        assert_eq!(app.ui.expansion.rest.iter().collect::<Vec<_>>(), [&file]);
        assert!(!crate::anchors::snapshot(&ctx).contains_key("transcript.row.diff-fixture#0.more"));
    }

    #[cfg(feature = "desktop")]
    #[test]
    fn shell_attachment_picker_routes_the_native_reply_to_the_open_draft() {
        use egui::PointerButton;
        use hird_core::attachments::Source;
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        let key = threads::fix();
        app.open(&key, None);
        let path = "/home/dev/hird/notes.txt";
        app.files.test_pick_paths = Some(vec![path.into()]);
        crate::anchors::enable(true);
        for _ in 0..6 {
            app.pump_demo();
            window_frame(&ctx, &mut app, egui::RawInput { screen_rect: screen(), ..Default::default() });
        }
        assert!(app.client.state.drafts.get(&key).is_none_or(|d| d.attachments.is_empty()));
        let at = crate::anchors::snapshot(&ctx)["composer.attach.pick"].hit.unwrap().center();
        click_at(&ctx, &mut app, at, PointerButton::Primary, Modifiers::NONE);
        assert!(app.files.test_pick_paths.is_none());
        assert!(app.hub_reads_paths());
        app.pump_files();
        let attachments = &app.client.state.drafts[&key].attachments;
        assert_eq!(attachments.len(), 1);
        assert_eq!(attachments[0].name, "notes.txt");
        assert!(matches!(&attachments[0].source, Some(Source::Path { path: source }) if source == path));
    }

    #[test]
    fn shell_notices_dismiss_only_the_window_or_thread_error_clicked() {
        use egui::PointerButton;
        use hird_core::client::ClientError;
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        let key = threads::fix();
        app.open(&key, None);
        app.client.errors.extend([
            ClientError::result(71, None, "Could not refresh components.".into()),
            ClientError::result(72, Some(key.clone()), "Could not upload the document.".into()),
        ]);
        crate::anchors::enable(true);
        let draw = |app: &mut HirdApp| window_frame(&ctx, app, egui::RawInput { screen_rect: screen(), ..Default::default() });
        for _ in 0..6 { app.pump_demo(); draw(&mut app); }
        let ids = |app: &HirdApp| app.client.errors.iter().map(|e| e.id).collect::<Vec<_>>();
        assert_eq!(ids(&app), [71, 72]);
        let at = crate::anchors::snapshot(&ctx)["window.notice.71.dismiss"].hit.unwrap().center();
        click_at(&ctx, &mut app, at, PointerButton::Primary, Modifiers::NONE);
        assert_eq!(ids(&app), [72]);
        draw(&mut app);
        let at = crate::anchors::snapshot(&ctx)["thread.notice.72.dismiss"].hit.unwrap().center();
        click_at(&ctx, &mut app, at, PointerButton::Primary, Modifiers::NONE);
        assert!(ids(&app).is_empty());
    }

    #[test]
    fn shell_fork_source_link_opens_the_original_thread() {
        use egui::PointerButton;
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        let source = threads::fix();
        let fork = threads::billing();
        assert_eq!(source.target, fork.target);
        app.open(&fork, None);
        crate::anchors::enable(true);
        for _ in 0..5 { app.pump_demo(); }
        let summary = &mut app.client.state.threads.get_mut(&fork).unwrap().summary;
        summary.spawned_by = None;
        summary.forked_from = Some(source.thread.clone());
        for _ in 0..3 {
            window_frame(&ctx, &mut app, egui::RawInput { screen_rect: screen(), ..Default::default() });
        }
        assert_eq!(app.client.state.selected_thread(), Some(&fork));
        let at = crate::anchors::snapshot(&ctx)["thread.fork.source"].hit.unwrap().center();
        click_at(&ctx, &mut app, at, PointerButton::Primary, Modifiers::NONE);
        assert_eq!(app.client.state.selected_thread(), Some(&source));
    }

    #[test]
    fn shell_connection_actions_request_the_named_stopped_or_outdated_target() {
        use egui::PointerButton;
        use serde_json::json;
        use hird_protocol::attach::{ConnectionStatus, TargetTransport};
        for start in [false, true] {
            let ctx = egui::Context::default();
            let mut app = demo_app(&ctx);
            let key = threads::fix();
            app.open(&key, None);
            for _ in 0..6 { app.pump_demo(); }
            for (k, thread) in &mut app.client.state.threads {
                if k.target == key.target { thread.summary.state = hird_protocol::ThreadState::Idle; }
            }
            let target = app.client.state.targets.iter_mut().find(|t| t.entry.id == key.target).unwrap();
            let (anchor, name) = if start {
                target.entry.state.status = ConnectionStatus::Stopped;
                target.entry.transport = serde_json::from_value::<TargetTransport>(json!({"kind":"wsl","distro":"Ubuntu"})).unwrap();
                ("thread.connection.start", "hub/targets/start")
            } else {
                target.entry.state.daemon = Some(serde_json::from_value(json!({
                    "build":"older-test-fixture", "older":true, "schemaHashMatches":true, "canUpdate":true
                })).unwrap());
                ("thread.banner.olderDaemon.update", "hub/targets/updateDaemon")
            };
            crate::anchors::enable(true);
            for _ in 0..3 {
                window_frame(&ctx, &mut app, egui::RawInput { screen_rect: screen(), ..Default::default() });
            }
            let calls = |app: &HirdApp| app.demo.as_ref().unwrap().requests().into_iter().filter(|(_, method, _)| method == name).collect::<Vec<_>>();
            assert!(calls(&app).is_empty());
            assert!(app.ui.update_now.is_none());
            if start {
                assert!(!crate::anchors::snapshot(&ctx).contains_key("wsl.notice.devbox.start"), "the current thread already shows Start it");
            }
            let at = crate::anchors::snapshot(&ctx)[anchor].hit.unwrap().center();
            click_at(&ctx, &mut app, at, PointerButton::Primary, Modifiers::NONE);
            let requests = calls(&app);
            assert_eq!(requests.len(), 1);
            assert_eq!(requests[0].2, json!({"id":"devbox"}));
        }
    }

    #[test]
    fn shell_docked_dividers_reach_the_caption_and_leave_its_controls_active() {
        crate::anchors::enable(true);
        for (scene, size, divider) in [
            ("feedback-1920-dock", egui::vec2(1920.0, 900.0), Some("agents")),
            ("feedback-1920-pane", egui::vec2(1920.0, 900.0), Some("pane")),
            ("feedback-960-pane", egui::vec2(960.0, 600.0), Some("pane")),
            ("feedback-960-dock", egui::vec2(960.0, 600.0), None),
        ] {
            let ctx = egui::Context::default();
            crate::titlebar::set_compositor_managed(&ctx, false);
            let mut app = demo_app(&ctx);
            crate::screenshot::setup(&mut app, scene);
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
            let input = |events| egui::RawInput { screen_rect: Some(screen), events, ..Default::default() };
            for _ in 0..4 {
                window_frame(&ctx, &mut app, input(vec![]));
            }
            let anchors = crate::anchors::snapshot(&ctx);
            if let Some(name) = divider {
                let divider = anchors[&format!("shell.divider.{name}")];
                assert_eq!((divider.visual.top(), divider.visual.bottom()), (0.0, size.y));
                assert!(divider.hit.is_none());
                assert!(anchors["thread.title"].visual.right() < divider.visual.left());
                assert!(anchors["titlebar.add-pane"].hit.unwrap().left() > divider.visual.right());
            } else {
                assert!(!anchors.contains_key("shell.divider.agents"));
                assert!(anchors.contains_key("agents.floating.pill"));
            }
            let point = |pos, pressed| egui::Event::PointerButton {
                pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE,
            };
            let close = anchors["titlebar.close"].hit.unwrap().center();
            assert!(!full_pass(&ctx, &mut app, input(vec![egui::Event::PointerMoved(close)])).contains(&egui::ViewportCommand::Close));
            assert!(!full_pass(&ctx, &mut app, input(vec![point(close, true)])).contains(&egui::ViewportCommand::Close));
            assert!(full_pass(&ctx, &mut app, input(vec![point(close, false)])).contains(&egui::ViewportCommand::Close));
            let plus = anchors["titlebar.add-pane"].hit.unwrap().center();
            assert!(!egui::Popup::is_any_open(&ctx));
            window_frame(&ctx, &mut app, input(vec![egui::Event::PointerMoved(plus)]));
            window_frame(&ctx, &mut app, input(vec![point(plus, true)]));
            window_frame(&ctx, &mut app, input(vec![point(plus, false)]));
            assert!(egui::Popup::is_any_open(&ctx));
        }
    }

    #[test]
    fn shell_dock_divider_drag_changes_the_saved_agents_width() {
        use egui::{Event, PointerButton};
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        crate::screenshot::setup(&mut app, "02");
        app.ui.agents_width = 320.0;
        crate::anchors::enable(true);
        let frame = |app: &mut HirdApp, events| window_frame(&ctx, app, egui::RawInput { screen_rect: screen(), events, ..Default::default() });
        for _ in 0..6 { app.pump_demo(); frame(&mut app, vec![]); }
        let start = crate::anchors::snapshot(&ctx)["agents.dock.resize"].hit.unwrap().center();
        let end = start - egui::vec2(40.0, 0.0);
        frame(&mut app, vec![Event::PointerMoved(start)]);
        assert_eq!(app.ui.agents_width, 320.0);
        let button = |pos, pressed| Event::PointerButton { pos, pressed, modifiers: Modifiers::NONE, button: PointerButton::Primary };
        frame(&mut app, vec![button(start, true)]);
        frame(&mut app, vec![Event::PointerMoved(end)]);
        frame(&mut app, vec![button(end, false)]);
        assert_eq!(app.ui.agents_width, 360.0);
        assert!(app.ui.agents_drag.is_none());
    }

    #[test]
    fn wake_card_stays_above_running_commands_and_returns_to_its_transcript_position() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        crate::screenshot::setup(&mut app, "wake-active");
        crate::anchors::enable(true);
        let key = app.client.state.selected_thread().cloned().unwrap();
        let now = app.now();
        let frame = |app: &mut HirdApp| {
            for _ in 0..4 {
                window_frame(&ctx, app, egui::RawInput { screen_rect: screen(), ..Default::default() });
            }
            crate::anchors::snapshot(&ctx)
        };
        let wake = app.client.state.threads.get_mut(&key).unwrap().summary.wake.take();
        let without_schedule = frame(&mut app);
        assert!(!without_schedule.contains_key("wake.schedule.stop"));
        app.client.state.threads.get_mut(&key).unwrap().summary.wake = wake;
        let initial = frame(&mut app);
        assert_eq!(initial["thread.transcript"].visual.top(), without_schedule["thread.transcript"].visual.top());
        assert!(initial["wake.schedule.stop"].hit.is_some());
        let blocks = hird_core::activity::blocks_with_wakes(
            &app.client.state, &AttentionMap::compute(&app.client.state), &key, &app.ui.expansion,
        );
        assert!(!blocks.iter().any(|block| matches!(block, hird_core::activity::Block::Run { lines }
            if lines.iter().any(|line| line.id.as_str() == "wake-tool"))));
        let card = initial["wake.schedule.sticky"].visual;
        let stop = initial["wake.schedule.stop"].visual;
        assert!((stop.center().y - card.center().y).abs() <= 1.0, "Stop {stop:?} should center in wake card {card:?}");
        assert!(card.bottom() <= initial["composer.commands.toggle"].visual.top());
        assert!(!initial.contains_key("wake.schedule.ended"));

        let transcript = app.client.state.transcripts.get_mut(&key).unwrap();
        let id = hird_core::wake::item_id("fixture");
        let original_position = transcript.index_of(&id).unwrap();
        for n in 0..28 {
            let item = serde_json::from_value(serde_json::json!({
                "id": format!("more-{n}"), "turnId": format!("later-{n}"), "status": "completed",
                "kind": "agentMessage", "text": "New activity after the wake was scheduled.",
            })).unwrap();
            transcript.upsert(item, transcript.revision + 1);
        }
        transcript.upsert(crate::screenshot::wake_delivery_item(now), transcript.revision + 1);
        app.ui.scroll_end = true;
        let updated = frame(&mut app);
        assert_eq!(updated["wake.schedule.sticky"].visual, card);
        assert!(!updated.contains_key("wake.schedule.ended"));
        assert!(app.ui.geom.last().unwrap().offset > 0.0);

        app.client.state.threads.get_mut(&key).unwrap().summary.wake = None;
        let transcript = app.client.state.transcripts.get_mut(&key).unwrap();
        transcript.upsert(crate::screenshot::wake_schedule_item("finished", now), transcript.revision + 1);
        assert_eq!(transcript.index_of(&id), Some(original_position));
        let finished = frame(&mut app);
        assert!(!finished.contains_key("wake.schedule.sticky"));
        assert!(!finished.contains_key("wake.schedule.ended"));
        let divider = finished["wake.delivery"].visual.center();
        let press = |pressed| egui::Event::PointerButton {
            pos: divider, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE,
        };
        for events in [vec![egui::Event::PointerMoved(divider), press(true)], vec![press(false)]] {
            window_frame(&ctx, &mut app, egui::RawInput { screen_rect: screen(), events, ..Default::default() });
        }
        let original = frame(&mut app);
        let ended = original["wake.schedule.ended"].visual;
        assert!(original["thread.transcript"].visual.contains_rect(ended));
        assert!(!original.contains_key("wake.schedule.sticky"));
    }

    #[test]
    fn the_wake_divider_reaches_an_offline_card_and_has_no_link_without_a_destination() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        crate::screenshot::setup(&mut app, "wake-divider");
        crate::anchors::enable(true);
        let key = app.client.state.selected_thread().cloned().unwrap();
        let delivery = crate::screenshot::wake_delivery_item(app.now());
        let target = app.client.state.targets.iter_mut().find(|target| target.entry.id == key.target).unwrap();
        target.entry.state.status = hird_protocol::attach::ConnectionStatus::Offline;
        assert!(!hird_core::wake::can_stop(&app.client.state, &key));

        // A docked preview views the worker without selecting it. Its link opens the
        // worker's thread before focusing the worker's pinned schedule.
        app.client.state.selection = hird_core::state::Selection::Thread(threads::orchestrator());
        let preview = hird_core::wake::destination(&app.client.state, &key, &delivery);
        assert_eq!(preview, Some(hird_core::wake::Destination::Pinned { id: "fixture".into(), open_thread: true }));
        app.apply(vec![Action::GoToWakeSchedule(key.clone(), preview.unwrap())]);
        assert_eq!(app.client.state.selected_thread(), Some(&key));

        let frame = |app: &mut HirdApp, events| {
            window_frame(&ctx, app, egui::RawInput { screen_rect: screen(), events, ..Default::default() });
            crate::anchors::snapshot(&ctx)
        };
        for _ in 0..4 { frame(&mut app, vec![]); }
        let focus = crate::thread::wake_card_focus(&key, "fixture");
        assert!(ctx.memory(|memory| memory.has_focus(focus)));
        ctx.memory_mut(|memory| memory.surrender_focus(focus));
        let anchors = frame(&mut app, vec![]);
        assert!(!anchors.contains_key("wake.schedule.stop"));
        let pos = anchors["wake.delivery"].hit.expect("divider links to the offline card").center();
        for pressed in [true, false] {
            frame(&mut app, vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton {
                pos, pressed, button: egui::PointerButton::Primary, modifiers: egui::Modifiers::NONE,
            }]);
        }
        frame(&mut app, vec![]);
        assert!(ctx.memory(|memory| memory.has_focus(focus)));

        app.client.state.threads.get_mut(&key).unwrap().summary.wake = None;
        let anchors = frame(&mut app, vec![]);
        assert!(anchors["wake.delivery"].hit.is_none(), "a divider without an outcome or a pinned card is a label");
    }

    #[test]
    fn transcript_settles_after_loading_and_sending_with_running_commands() {
        use hird_protocol::{AgentMessageItem, InputPart, Item, ItemBody, ItemStatus, UserMessageItem};

        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        crate::screenshot::setup(&mut app, "143@process");
        // This regression exercises the space occupied by the expanded command rows.
        app.apply(vec![Action::ToggleCommands]);
        crate::anchors::enable(true);
        let key = app.client.state.selected_thread().cloned().unwrap();
        let now = app.now();
        let summary = &mut app.client.state.threads.get_mut(&key).unwrap().summary;
        let commands = summary.running_commands.as_mut().unwrap();
        commands[0].observed_at = hird_core::time::timestamp(now - 58);
        let mut second = commands[0].clone();
        second.id = "second-job".into();
        commands.push(second);

        let t = app.client.state.transcripts.get_mut(&key).unwrap();
        t.replace_all(Vec::new(), t.revision + 1);
        t.position = None;
        let draw = |app: &mut HirdApp, second: i64| {
            app.clock = Clock::Story { base: now + second, frozen: true };
            app.ui.geom.clear();
            window_frame(&ctx, app, egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1876.0, 1006.0))),
                ..Default::default()
            });
            crate::anchors::snapshot(&ctx)
        };
        let frame = |app: &mut HirdApp, second: i64| {
            let anchors = draw(app, second);
            let transcript = anchors["thread.transcript"].visual;
            let strip = anchors["composer.commands.toggle"].visual;
            let g = app.ui.geom.last().expect("the transcript is drawn");
            (transcript, strip, g.clone())
        };

        // While the history is cold, the opening state occupies the transcript pane.
        // The running command strip already lays out before the first history arrives.
        for _ in 0..4 {
            let opening = draw(&mut app, 0);
            assert!(!opening.contains_key("thread.transcript"));
            assert!(opening.contains_key("composer.commands.toggle"));
            assert!(app.ui.geom.is_empty());
        }
        let history = (0..60).map(|n| Item {
            id: format!("reply-{n}").into(),
            turn_id: format!("turn-{n}").into(),
            status: ItemStatus::Completed,
            started_at: None,
            completed_at: None,
            body: ItemBody::AgentMessage(AgentMessageItem {
                text: format!("Reply {n}.\n\n") + &"A paragraph from history.\n\n".repeat(n % 5 + 1),
            }),
        }).collect();
        let t = app.client.state.transcripts.get_mut(&key).unwrap();
        t.replace_all(history, t.revision + 1);
        t.position = Some(hird_protocol::JournalPosition {
            epoch: hird_protocol::Epoch(1), seq: hird_protocol::Seq(60),
        });
        let loaded = frame(&mut app, 0);
        for _ in 0..4 {
            assert_eq!(frame(&mut app, 0), loaded);
        }

        // The provider acknowledges the new prompt, then reports that one job exited.
        let t = app.client.state.transcripts.get_mut(&key).unwrap();
        t.upsert(Item {
            id: "just-sent".into(),
            turn_id: "new-turn".into(),
            status: ItemStatus::Completed,
            started_at: None,
            completed_at: None,
            body: ItemBody::UserMessage(UserMessageItem {
                parts: vec![InputPart::text("Run the next check.")],
                op_id: None,
                sent_from: None,
            }),
        }, t.revision + 1);
        app.ui.scroll_end = true;
        let sent = frame(&mut app, 1);
        let summary = &mut app.client.state.threads.get_mut(&key).unwrap().summary;
        summary.running_commands.as_mut().unwrap().truncate(1);
        let settled = frame(&mut app, 2);
        let geom = &settled.2;
        assert!(geom.view > sent.2.view, "the finished job gives its space back to the transcript on the same frame");
        assert!(geom.drawn_offset > 0.0, "the transcript overflows the viewport");
        assert!((geom.drawn_offset - (geom.content - geom.view)).abs() < 0.1, "the transcript shows the end on the first frame");
        for second in 3..=12 {
            assert_eq!(frame(&mut app, second), settled, "frame after send +{second}");
            assert_eq!(app.ui.geom.len(), 1, "stable layouts do not discard a pass");
        }
    }

    #[test]
    fn shell_running_command_controls_target_the_owning_process() {
        use egui::PointerButton;
        use serde_json::json;
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        let open_with_job = |app: &mut HirdApp, key: &ThreadKey, id: &str| {
            app.open(key, None);
            for _ in 0..6 { app.pump_demo(); }
            app.client.state.targets.iter_mut().find(|t| t.entry.id == key.target).unwrap().commands_current = true;
            app.client.state.threads.get_mut(key).unwrap().summary.running_commands = Some(
                serde_json::from_value(json!([{
                    "id": id, "command": "cargo test -p decoder", "canStop": true,
                    "observedAt": "2026-11-23T12:00:00Z"
                }])).unwrap(),
            );
        };
        let key = threads::fix();
        open_with_job(&mut app, &key, "fixtures");
        crate::anchors::enable(true);
        let frame = |app: &mut HirdApp| window_frame(&ctx, app, egui::RawInput { screen_rect: screen(), ..Default::default() });
        for _ in 0..3 { frame(&mut app); }
        let activate = |app: &mut HirdApp, action: &str| {
            let id = format!("composer.commands.{action}");
            let at = crate::anchors::snapshot(&ctx)[&id].hit.unwrap().center();
            click_at(&ctx, app, at, PointerButton::Primary, Modifiers::NONE);
            for _ in 0..4 { frame(app); }
        };
        let calls = |app: &HirdApp, method: &str| app.demo.as_ref().unwrap().requests().into_iter()
            .filter(|(_, name, _)| name == method).collect::<Vec<_>>();

        assert!(!app.ui.commands_expanded, "a new window starts collapsed");
        assert!(!crate::anchors::snapshot(&ctx).contains_key("composer.commands.fixtures.logs"));
        activate(&mut app, "toggle");
        assert!(app.ui.commands_expanded);
        assert!(!demo_app(&egui::Context::default()).ui.commands_expanded, "another window starts collapsed");

        assert!(app.client.command_log.is_none());
        assert!(calls(&app, "command/logs").is_empty());
        activate(&mut app, "fixtures.logs");
        let log = app.client.command_log.as_ref().unwrap();
        assert_eq!(log.view, key);
        assert_eq!(log.command.owner, key);
        assert_eq!(log.command.id, "fixtures");
        assert_eq!(log.title, "cargo test -p decoder");
        let requests = calls(&app, "command/logs");
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].2, json!({"threadId": key.thread, "commandId": "fixtures"}));
        activate(&mut app, "logs.close");
        assert!(app.client.command_log.is_none());

        assert!(calls(&app, "command/stop").is_empty());
        activate(&mut app, "fixtures.stop");
        let requests = calls(&app, "command/stop");
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].2["threadId"], key.thread.as_str());
        assert_eq!(requests[0].2["commandId"], "fixtures");

        let second = threads::billing();
        open_with_job(&mut app, &second, "other-job");
        for _ in 0..3 { frame(&mut app); }
        assert!(crate::anchors::snapshot(&ctx).contains_key("composer.commands.other-job.logs"));
        activate(&mut app, "toggle");
        assert!(!app.ui.commands_expanded);
        open_with_job(&mut app, &key, "fixtures");
        for _ in 0..3 { frame(&mut app); }
        assert!(!crate::anchors::snapshot(&ctx).contains_key("composer.commands.fixtures.logs"));
    }

    #[test]
    fn shell_remove_excerpt_edits_only_that_selection_in_the_draft() {
        use egui::PointerButton;
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        let key = threads::fix();
        app.open(&key, None);
        for _ in 0..6 { app.pump_demo(); }
        let draft = app.client.state.drafts.entry(key.clone()).or_default();
        draft.text = "Check ".into();
        draft.insert_excerpt(6, "reader.rs:1".into(), "first excerpt".into());
        let end = draft.text.chars().count();
        draft.insert_excerpt(end, "frame.rs:9".into(), "second excerpt".into());
        assert_eq!(draft.message_text(), "Check first excerptsecond excerpt");
        crate::anchors::enable(true);
        for _ in 0..3 {
            window_frame(&ctx, &mut app, egui::RawInput { screen_rect: screen(), ..Default::default() });
        }
        let at = crate::anchors::snapshot(&ctx)["composer.excerpt.0.remove"].hit.unwrap().center();
        click_at(&ctx, &mut app, at, PointerButton::Primary, Modifiers::NONE);
        let draft = &app.client.state.drafts[&key];
        assert_eq!(draft.text, "Check ⟦frame.rs:9⟧");
        assert_eq!(draft.message_text(), "Check second excerpt");
        assert_eq!(draft.excerpts.len(), 1);
        assert_eq!(draft.excerpts[0].label, "frame.rs:9");
    }

    #[test]
    fn shell_inspection_and_budget_review_open_without_answering_or_resuming() {
        use egui::PointerButton;
        for review in [false, true] {
            let ctx = egui::Context::default();
            let mut app = demo_app(&ctx);
            crate::screenshot::setup(&mut app, if review { "20" } else { "01" });
            app.ui.panel = hird_core::agents::PanelMode::Pill;
            crate::anchors::enable(true);
            for _ in 0..6 {
                app.pump_demo();
                window_frame(&ctx, &mut app, egui::RawInput { screen_rect: screen(), ..Default::default() });
            }
            let anchors = crate::anchors::snapshot(&ctx);
            let (anchor, expected) = if review {
                let anchor = anchors.keys().find(|s| s.starts_with("transcript.budget.") && s.ends_with(".review")).unwrap();
                (anchor.as_str(), "mesh/budget")
            } else {
                ("transcript.card.f5.command.fold", "request/respond")
            };
            let before = app.demo.as_ref().unwrap().requests().len();
            let toggle = egui::Id::unique(("approval-command", "f5"));
            assert!(!ctx.data(|d| d.get_temp::<bool>(toggle)).unwrap_or(false));
            assert_eq!(app.ui.panel, hird_core::agents::PanelMode::Pill);
            click_at(&ctx, &mut app, anchors[anchor].hit.unwrap().center(), PointerButton::Primary, Modifiers::NONE);
            if review {
                assert_eq!(app.ui.panel, hird_core::agents::PanelMode::Docked);
                assert!(app.client.state.budgets[&threads::orchestrator().address()].exhausted);
            } else {
                assert!(ctx.data(|d| d.get_temp::<bool>(toggle)).unwrap_or(false));
            }
            assert!(app.demo.as_ref().unwrap().requests().iter().skip(before).all(|(_, method, params)| {
                method != expected || (review && params["action"] == "get")
            }));
        }
    }

    #[test]
    fn shell_workflow_stop_asks_and_cancels_before_a_confirmed_stop_sends_one_request() {
        use egui::PointerButton;
        use hird_protocol::{Capability, Item, ItemId};
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        let key = threads::fix();
        app.open(&key, None);
        for _ in 0..4 { app.pump_demo(); }
        let t = app.client.state.transcripts.get_mut(&key).unwrap();
        t.effective.as_mut().unwrap().capabilities.push(Capability::WorkflowCards);
        let id = ItemId::new("workflow-fixture");
        let item: Item = serde_json::from_value(serde_json::json!({
            "id": id, "turnId": "f-t1", "status": "completed", "kind": "toolCall",
            "tool": "other", "title": "Run fixture checks",
            "workflow": {"name": "Run fixture checks", "state": "running", "canStop": true, "phases": []}
        })).unwrap();
        t.upsert(item, 10_000_000);
        app.ui.scroll_to = Some(id.clone());
        app.ui.scroll_end = false;
        crate::anchors::enable(true);
        for _ in 0..6 { window_frame(&ctx, &mut app, egui::RawInput { screen_rect: screen(), ..Default::default() }); }
        let activate = |app: &mut HirdApp, step: &str| {
            let anchor = format!("transcript.workflow.workflow-fixture.{step}");
            let at = crate::anchors::snapshot(&ctx)[&anchor].hit.unwrap().center();
            click_at(&ctx, app, at, PointerButton::Primary, Modifiers::NONE);
            window_frame(&ctx, app, egui::RawInput { screen_rect: screen(), ..Default::default() });
        };
        let calls = |app: &HirdApp| app.demo.as_ref().unwrap().requests().into_iter().filter(|(_, method, _)| method == "workflow/stop").collect::<Vec<_>>();
        assert!(app.ui.workflow_stop_confirm.is_none());
        assert!(calls(&app).is_empty());
        activate(&mut app, "stop");
        assert_eq!(app.ui.workflow_stop_confirm, Some((key.clone(), id.clone())));
        assert!(calls(&app).is_empty());
        activate(&mut app, "cancel");
        assert!(app.ui.workflow_stop_confirm.is_none());
        assert!(calls(&app).is_empty());
        activate(&mut app, "stop");
        activate(&mut app, "confirm");
        let sent = calls(&app);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].2["threadId"], key.thread.as_str());
        assert_eq!(sent[0].2["itemId"], "workflow-fixture");
    }

    #[test]
    fn shell_permission_decisions_submit_the_edited_budget_and_only_always_changes_policy() {
        use egui::{Event, Key, PointerButton};
        for command in ["allow", "deny", "always"] {
            let ctx = egui::Context::default();
            let mut app = demo_app(&ctx);
            crate::screenshot::setup(&mut app, "25@budget");
            crate::anchors::enable(true);
            let root = threads::orchestrator();
            let answers = |app: &HirdApp| app.demo.as_ref().unwrap().requests().into_iter().filter(|(_, method, params)| {
                method == "request/respond" && params["requestId"] == "r-perm"
            }).map(|(_, _, params)| params).collect::<Vec<_>>();
            let frame = |app: &mut HirdApp, events| window_frame(&ctx, app, egui::RawInput { screen_rect: screen(), events, ..Default::default() });
            for _ in 0..6 {
                app.pump_demo();
                frame(&mut app, vec![]);
            }
            let click = |app: &mut HirdApp, part: &str| {
                let id = format!("transcript.card.r-perm.{part}");
                let at = crate::anchors::snapshot(&ctx)[&id].hit.unwrap().center();
                click_at(&ctx, app, at, PointerButton::Primary, Modifiers::NONE);
            };
            let key = (root.clone(), hird_protocol::RequestId::new("r-perm"));
            assert_eq!(app.ui.budgets[&key].agent_turns, 100);
            assert!(answers(&app).is_empty());
            click(&mut app, "budget.turns");
            frame(&mut app, vec![press(Key::A, Modifiers::COMMAND), Event::Text("137".into()), press(Key::Enter, Modifiers::NONE)]);
            assert!(answers(&app).is_empty());
            assert_eq!(app.ui.budgets[&key].agent_turns, 137);
            let hub = app.demo.clone().unwrap();
            let before = hub.requests().len();
            click(&mut app, &format!("permission:{command}"));
            let calls = answers(&app);
            assert_eq!(calls.len(), 1);
            assert_eq!(calls[0]["threadId"], root.thread.as_str());
            let result = &calls[0]["response"];
            if command == "deny" {
                assert_eq!(result["decision"], "deny");
                assert!(result.get("budget").is_none());
            } else {
                assert_eq!(result["decision"], "allow");
                assert_eq!(result["budget"]["agentTurns"], 137);
                assert_eq!(result["budget"]["wallClockSecs"], 43_200);
            }
            assert_eq!(result["alwaysAllow"], command == "always");
            let changes = hub.requests().into_iter().skip(before).filter(|(_, method, p)| method == "thread/update" && p["threadId"] == root.thread.as_str() && p["agents"] == "allow").count();
            assert_eq!(changes, usize::from(command == "always"));
        }
    }

    #[test]
    fn shell_attachment_route_and_removal_change_only_the_selected_chip() {
        use hird_core::state::SendAs;

        for (path, choice) in [(0, SendAs::Image), (1, SendAs::File)] {
            let ctx = egui::Context::default();
            let mut app = demo_app(&ctx);
            crate::screenshot::setup(&mut app, "39");
            crate::anchors::enable(true);
            for _ in 0..4 {
                app.pump_demo();
                window_frame(&ctx, &mut app, egui::RawInput { screen_rect: screen(), ..Default::default() });
            }
            let draft = threads::billing();
            let chips = |app: &HirdApp| app.client.state.drafts[&draft].attachments.iter().map(|a| (a.id, a.choice)).collect::<Vec<_>>();
            assert_eq!(chips(&app), vec![(4, None), (5, None)]);
            let anchor = format!("composer.attachment.4.route.{path}");
            let pos = crate::anchors::snapshot(&ctx)[&anchor].hit.unwrap().center();
            click_at(&ctx, &mut app, pos, egui::PointerButton::Primary, Modifiers::NONE);
            assert_eq!(chips(&app), vec![(4, Some(choice)), (5, None)]);
            window_frame(&ctx, &mut app, egui::RawInput { screen_rect: screen(), ..Default::default() });
            let remove = || crate::anchors::snapshot(&ctx)["composer.attachment.4.remove"].hit.unwrap();
            let frame = |app: &mut HirdApp, events| window_frame(&ctx, app, egui::RawInput { screen_rect: screen(), events, ..Default::default() });
            let at = remove().center();
            frame(&mut app, vec![egui::Event::PointerMoved(at)]);
            let pos = remove().center();
            for pressed in [true, false] {
                frame(&mut app, vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE }]);
            }
            assert_eq!(chips(&app), vec![(5, None)]);
        }
    }

    #[test]
    fn shell_large_paste_routes_text_or_file_to_the_draft_and_can_be_cancelled() {
        use egui::{Key, PointerButton};
        use hird_core::attachments::DraftRef;

        for act in ["text", "file", "cancel", "esc"] {
            let ctx = egui::Context::default();
            let mut app = demo_app(&ctx);
            let key = threads::billing();
            let draft = DraftRef::Thread(key.clone());
            app.open(&key, None);
            for _ in 0..6 { app.pump_demo(); }
            let body = "The decoded input belongs in the billing draft.\n".repeat(500);
            let target = crate::files::PasteTarget { focus: Some(crate::composer::composer_id(&draft)), dialog: None, selection: None };
            app.files.large_paste = Some(crate::files::LargePaste { draft: draft.clone(), text: body.clone(), target: Some(target) });
            app.client.state.drafts.entry(key.clone()).or_default().text.clear();
            let frame = |app: &mut HirdApp, events| {
                window_frame(&ctx, app, egui::RawInput { screen_rect: screen(), events, ..Default::default() });
            };
            crate::anchors::enable(true);
            for _ in 0..4 { frame(&mut app, vec![]); }
            assert!(app.client.state.drafts[&key].text.is_empty());
            assert!(app.client.state.drafts[&key].attachments.is_empty());
            if act == "esc" {
                ctx.memory_mut(|m| m.request_focus(crate::composer::composer_id(&draft)));
                frame(&mut app, vec![]);
                frame(&mut app, vec![press(Key::Escape, Modifiers::NONE)]);
            } else {
                let id = format!("composer.paste.large.{act}");
                let at = crate::anchors::snapshot(&ctx)[&id].hit.unwrap().center();
                click_at(&ctx, &mut app, at, PointerButton::Primary, Modifiers::NONE);
            }
            assert!(app.files.large_paste.is_none());
            frame(&mut app, vec![]);
            if act == "file" {
                let start = std::time::Instant::now();
                while app.client.state.drafts[&key].attachments.is_empty() && start.elapsed().as_secs() < 2 {
                    app.pump_files();
                    std::thread::yield_now();
                }
                let chips = &app.client.state.drafts[&key].attachments;
                assert_eq!(chips.len(), 1);
                assert_eq!(chips[0].name, "pasted-text.txt");
                assert_eq!(chips[0].size, Some(body.len() as u64));
                assert!(app.client.state.drafts[&key].text.is_empty());
            } else {
                assert!(app.client.state.drafts[&key].attachments.is_empty());
                assert_eq!(app.client.state.drafts[&key].text, if act == "text" { body.as_str() } else { "" });
            }
        }
    }

    #[test]
    fn shell_attachment_preview_and_retry_keep_the_exact_source() {
        use egui::{Key, PointerButton};
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        crate::screenshot::setup(&mut app, "38");
        crate::anchors::enable(true);
        let frame = |app: &mut HirdApp, events| window_frame(&ctx, app, egui::RawInput { screen_rect: screen(), events, ..Default::default() });
        for _ in 0..4 { frame(&mut app, vec![]); }
        assert!(!app.images.is_open());
        let preview = crate::anchors::snapshot(&ctx)["composer.attachment.2.preview"].hit.unwrap();
        click_at(&ctx, &mut app, preview.center(), PointerButton::Primary, Modifiers::NONE);
        assert!(app.images.is_open());
        frame(&mut app, vec![]);
        frame(&mut app, vec![press(Key::Escape, Modifiers::NONE)]);
        assert!(!app.images.is_open());

        let hub = app.demo.clone().unwrap();
        let before = hub.requests().len();
        frame(&mut app, vec![]);
        let retry = crate::anchors::snapshot(&ctx)["composer.attachment.3.retry"].hit.unwrap();
        click_at(&ctx, &mut app, retry.center(), PointerButton::Primary, Modifiers::NONE);
        let sent: Vec<_> = hub.requests().into_iter().skip(before).filter(|(_, method, _)| method == "hub/upload/start").collect();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].2["path"], "/home/dev/Pictures/build-cache.tar");
        assert_eq!(sent[0].2["target"], "devbox");
    }

    #[test]
    fn shell_copy_uses_the_full_command_output_even_when_folded() {
        use egui::{Event, OutputCommand, PointerButton};
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        crate::screenshot::setup(&mut app, "144");
        crate::anchors::enable(true);
        ctx.data_mut(|d| d.insert_temp(egui::Id::unique(crate::markdown::FORCE_COPY_BUTTONS), true));
        let output = &app.client.state.transcripts[&threads::users()].item(&"bang-c".into()).unwrap().body;
        let hird_protocol::ItemBody::ToolCall(call) = output else { panic!("the fixture has a shell tool call"); };
        let expect = call.output.trim_end_matches('\n').to_owned();
        let frame = |app: &mut HirdApp, events| {
            let mut eframe = eframe::Frame::_new_kittest();
            let mut out = ctx.run_ui(egui::RawInput { screen_rect: screen(), events, ..Default::default() }, |ui| {
                eframe::App::ui(app, ui, &mut eframe);
            });
            out.textures_delta.clear();
            out.platform_output.commands
        };
        for _ in 0..6 { frame(&mut app, vec![]); }
        assert!(!app.ui.expansion.lines.contains(&(threads::users(), "bang-u".into())));
        assert!(expect.contains("test result: FAILED. 37 passed"));
        let pos = crate::anchors::snapshot(&ctx)["transcript.command.bang-u.copy"].hit.unwrap().center();
        let click = |pressed| Event::PointerButton { pos, pressed, button: PointerButton::Primary, modifiers: Modifiers::NONE };
        frame(&mut app, vec![Event::PointerMoved(pos)]);
        let before = frame(&mut app, vec![click(true)]);
        assert!(!before.iter().any(|o| matches!(o, OutputCommand::CopyText(_))));
        let after = frame(&mut app, vec![click(false)]);
        let copied: Vec<_> = after.into_iter().filter_map(|o| match o { OutputCommand::CopyText(text) => Some(text), _ => None }).collect();
        assert_eq!(copied, [expect]);
    }

    #[test]
    fn shell_command_block_expands_and_stops_the_live_turn() {
        use hird_protocol::ItemId;

        for (scene, control) in [("144", "fold"), ("143", "stop")] {
            let ctx = egui::Context::default();
            let mut app = demo_app(&ctx);
            crate::screenshot::setup(&mut app, scene);
            crate::anchors::enable(true);
            for _ in 0..8 {
                app.pump_demo();
                window_frame(&ctx, &mut app, egui::RawInput { screen_rect: screen(), ..Default::default() });
            }
            let key = threads::users();
            let interrupts = |app: &HirdApp| app.demo.as_ref().unwrap().requests().into_iter()
                .filter(|(_, name, _)| name == "turn/interrupt").map(|(_, _, params)| params).collect::<Vec<_>>();
            let expanded = |app: &HirdApp| app.ui.expansion.lines.contains(&(key.clone(), ItemId::new("bang-u")));
            assert!(!expanded(&app));
            assert!(interrupts(&app).is_empty());
            let id = format!("transcript.command.bang-u.{control}");
            let rect = crate::anchors::snapshot(&ctx)[&id].hit.unwrap();
            click_at(&ctx, &mut app, rect.center(), egui::PointerButton::Primary, Modifiers::NONE);
            if scene == "144" {
                assert!(expanded(&app));
                assert!(interrupts(&app).is_empty());
            } else {
                let calls = interrupts(&app);
                assert_eq!(calls.len(), 1);
                assert_eq!(calls[0]["threadId"], key.thread.as_str());
                assert_eq!(calls[0]["turnId"], "bang-t");
            }
        }
    }

    #[test]
    fn shell_first_run_keyboard_starts_a_draft_on_the_ready_local_target() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        crate::screenshot::setup(&mut app, "07");
        crate::anchors::enable(true);
        let frame = |app: &mut HirdApp, events| window_frame(&ctx, app, egui::RawInput { screen_rect: screen(), events, ..Default::default() });
        for _ in 0..3 {
            app.pump_demo();
            frame(&mut app, vec![]);
        }
        assert!(app.client.state.new_threads.is_empty());
        assert!(crate::anchors::snapshot(&ctx)["firstRun.start"].hit.is_some());
        ctx.memory_mut(|m| m.request_focus(egui::Id::unique(("firstRun", "start"))));
        frame(&mut app, vec![press(egui::Key::Enter, Modifiers::NONE)]);
        assert_eq!(app.client.state.new_threads.len(), 1);
        assert_eq!(app.client.state.new_threads[0].target.as_ref().map(|id| id.as_str()), Some("local"));
        assert!(matches!(app.client.state.selection, hird_core::state::Selection::NewThread(_)));
    }

    #[test]
    fn shell_draft_project_picker_changes_the_target_and_retains_the_draft_through_cancel() {
        use egui::{Key, PointerButton};
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        app.new_thread();
        crate::anchors::enable(true);
        let frame = |app: &mut HirdApp, events| window_frame(&ctx, app, egui::RawInput { screen_rect: screen(), events, ..Default::default() });
        let click = |app: &mut HirdApp, anchor: &str| {
            let rect = crate::anchors::snapshot(&ctx)[anchor].hit.unwrap();
            click_at(&ctx, app, rect.center(), PointerButton::Primary, Modifiers::NONE);
        };
        for _ in 0..4 {
            app.pump_demo();
            frame(&mut app, vec![]);
        }
        let id = app.client.state.new_threads[0].id;
        assert!(app.client.state.new_threads[0].project.is_none());
        assert!(app.client.state.new_threads[0].target.is_none());
        let expected = app.client.state.projects.iter().find(|p| p.target.as_str() == "devbox" && p.name == "hird").unwrap().id.clone();
        click(&mut app, "draft.sentence.project");
        frame(&mut app, vec![]);
        click(&mut app, &format!("menu.item.project:{expected}"));
        let draft = &app.client.state.new_threads[0];
        assert_eq!(draft.project.as_deref(), Some(expected.as_str()));
        assert_eq!(draft.target.as_ref().map(|t| t.as_str()), Some("devbox"));
        assert_eq!(draft.cwd.as_ref().map(|p| p.as_str()), Some("/home/dev/hird"));
        assert!(app.ui.create_project.is_none());
        frame(&mut app, vec![]);
        click(&mut app, "draft.sentence.project");
        frame(&mut app, vec![]);
        click(&mut app, "menu.item.new-project:devbox");
        let modal = app.ui.create_project.as_ref().unwrap();
        assert_eq!(modal.for_draft, Some(id));
        assert_eq!(modal.target.as_str(), "devbox");
        frame(&mut app, vec![]);
        frame(&mut app, vec![press(Key::Escape, Modifiers::NONE)]);
        assert!(app.ui.create_project.is_none());
        assert_eq!(app.client.state.new_threads[0].project.as_deref(), Some(expected.as_str()));
    }

    #[test]
    fn shell_welcome_refresh_and_connection_actions_open_the_expected_target_flow() {
        use egui::PointerButton;
        for (anchor, platform_windows) in [("refresh", false), ("addServer", false), ("enableWsl", true)] {
            let ctx = egui::Context::default();
            let mut app = demo_app(&ctx);
            crate::screenshot::setup(&mut app, "07");
            app.host_windows = platform_windows;
            app.client.state.wsl_on = false;
            crate::anchors::enable(true);
            for _ in 0..3 {
                app.pump_demo();
                window_frame(&ctx, &mut app, egui::RawInput { screen_rect: screen(), ..Default::default() });
            }
            assert!(!app.ui.settings);
            assert!(app.ui.set.ssh.is_none());
            assert!(!app.client.state.wsl_on);
            let hub = app.demo.clone().unwrap();
            let before = hub.requests().len();
            let id = format!("firstRun.{anchor}");
            let hit = crate::anchors::snapshot(&ctx)[&id].hit.unwrap();
            click_at(&ctx, &mut app, hit.center(), PointerButton::Primary, Modifiers::NONE);
            match anchor {
                "refresh" => {
                    let refreshed: Vec<_> = hub.requests().into_iter().skip(before)
                        .filter(|(_, method, _)| method == "provider/refresh").collect();
                    assert_eq!(refreshed.len(), 1);
                    assert_eq!(refreshed[0].0.as_ref().map(|target| target.as_str()), Some("local"));
                }
                "addServer" => {
                    assert!(app.ui.settings && app.ui.settings_page == hird_core::settings::Page::Targets);
                    assert!(app.ui.set.ssh.is_some());
                }
                _ => {
                    assert!(app.ui.settings && app.ui.settings_page == hird_core::settings::Page::Targets);
                    assert!(app.client.state.wsl_on);
                }
            }
        }
    }

    #[test]
    fn shell_markup_disclosures_open_only_the_requested_parts() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        crate::screenshot::setup(&mut app, "76");
        crate::anchors::enable(true);
        let frame = |app: &mut HirdApp| window_frame(&ctx, app, egui::RawInput { screen_rect: screen(), ..Default::default() });
        for _ in 0..8 {
            app.pump_demo();
            frame(&mut app);
        }
        let key = threads::users();
        let item = hird_protocol::ItemId::new("um1");
        let paste = (key.clone(), item.clone(), 1);
        let context = (key, item);
        assert!(!app.ui.expansion.pasted.contains(&paste));
        assert!(!app.ui.expansion.context.contains(&context));
        let anchor = crate::anchors::snapshot(&ctx)["transcript.markup.um1.paste.1"].hit.unwrap();
        click_at(&ctx, &mut app, anchor.center(), egui::PointerButton::Primary, Modifiers::NONE);
        assert!(app.ui.expansion.pasted.contains(&paste));
        assert!(!app.ui.expansion.context.contains(&context));
        frame(&mut app);
        let anchor = crate::anchors::snapshot(&ctx)["transcript.markup.um1.context"].hit.unwrap();
        click_at(&ctx, &mut app, anchor.center(), egui::PointerButton::Primary, Modifiers::NONE);
        assert!(app.ui.expansion.pasted.contains(&paste));
        assert!(app.ui.expansion.context.contains(&context));
    }

    #[test]
    fn shell_split_keeps_title_and_content_aligned_and_returns_from_compact_agents() {
        use egui::{Event, Key};
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        crate::screenshot::setup(&mut app, "02@e-pane");
        crate::anchors::enable(true);
        app.ui.pill_position = 0.73;
        let thread = threads::orchestrator();
        let ratio = app.browsers.areas[&thread].ratio;
        let frame = |app: &mut HirdApp, width, events| window_frame(&ctx, app, egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 600.0))),
            events, ..Default::default()
        });
        let snap = || crate::anchors::snapshot(&ctx);
        for _ in 0..4 {
            frame(&mut app, 960.0, vec![]);
        }
        assert_eq!(app.ui.chat_column.unwrap().width(), hird_core::shell_layout::AGENTS_FLOATING_MIN);
        assert!(!snap().contains_key("agents.compact"));
        assert_eq!(snap()["thread.title"].visual.left(), snap()["thread.subtitle"].visual.left());
        assert_eq!(snap()["thread.title"].visual.left(), snap()["composer"].visual.left());
        frame(&mut app, 1000.0, vec![]);
        assert_eq!(app.ui.chat_column.unwrap().width(), 368.0);
        assert_eq!(snap()["thread.title"].visual.left(), snap()["composer"].visual.left());
        assert_eq!(snap()["agents.compact"].hit.unwrap().size(), egui::Vec2::splat(32.0));
        assert!(app.ui.compact_agents_open.is_none());
        let trigger = egui::Id::unique(("agents-compact", &thread));
        let keys = |key| [true, false].into_iter().map(|pressed| Event::Key {
            key, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE,
        }).collect();
        for _ in 0..64 {
            if ctx.memory(|m| m.has_focus(trigger)) { break; }
            frame(&mut app, 1000.0, keys(Key::Tab));
        }
        assert!(ctx.memory(|m| m.has_focus(trigger)), "the compact trigger is reachable by Tab");
        frame(&mut app, 1000.0, keys(Key::Enter));
        frame(&mut app, 1000.0, vec![]);
        assert_eq!(app.ui.compact_agents_open, Some(thread.clone()));
        assert!(snap().contains_key("agents.compact.card"));
        frame(&mut app, 1000.0, keys(Key::Escape));
        frame(&mut app, 1000.0, vec![]);
        assert!(app.ui.compact_agents_open.is_none());
        assert!(!snap().contains_key("agents.compact.card"));
        assert!(ctx.memory(|m| m.has_focus(trigger)));
        frame(&mut app, 1000.0, keys(Key::Enter));
        assert!(app.ui.compact_agents_open.is_some());
        frame(&mut app, 1280.0, vec![]);
        assert!(app.ui.compact_agents_open.is_none());
        assert!(app.ui.floating_agents_open);
        let focused = || ctx.memory(|m| m.focused()).and_then(|id| ctx.read_response(id)).expect("a widget has focus").rect;
        assert_eq!(focused(), snap()["agents.dock-button"].hit.unwrap());
        frame(&mut app, 1280.0, keys(Key::Escape));
        frame(&mut app, 1280.0, vec![]);
        assert!(!app.ui.floating_agents_open);
        assert_eq!(focused(), snap()["agents.pill.row.0"].hit.unwrap(), "Esc focuses the visible pill");
        app.ui.sidebar.width = 380.0;
        frame(&mut app, 1000.0, vec![]);
        assert!(app.browsers.areas[&thread].fitted_tabs);
        assert!(app.browsers.chat_visible(&thread), "the split falls back to the conversation tab");
        assert!(!app.browsers.areas[&thread].full_screen);
        frame(&mut app, 1280.0, vec![]);
        assert!(!app.browsers.areas[&thread].fitted_tabs);
        assert_eq!(app.browsers.areas[&thread].ratio, ratio);
        assert_eq!(app.ui.pill_position, 0.73);
        assert_eq!(app.ui.chat_column.unwrap().width(), hird_core::shell_layout::AGENTS_FLOATING_MIN);
    }

    #[test]
    fn shell_sidebar_strip_keeps_undo_and_dismiss_reachable_without_stealing_focus() {
        use egui::Key;
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        crate::screenshot::setup(&mut app, "82");
        crate::anchors::enable(true);
        let frame = |app: &mut HirdApp, width, events| window_frame(&ctx, app, egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 600.0))),
            events, ..Default::default()
        });
        frame(&mut app, 1280.0, vec![]);
        let text = app.client.move_notice.as_ref().unwrap().text.clone();
        assert!(!crate::anchors::snapshot(&ctx).contains_key("sidebar.notice"));
        for _ in 0..8 {
            frame(&mut app, 960.0, vec![]);
        }
        let anchors = crate::anchors::snapshot(&ctx);
        assert_eq!(anchors["sidebar.notice"].visual.left() - anchors["shell.sidebar"].visual.right(), 8.0);
        assert_eq!(anchors["sidebar.move.undo"].hit.unwrap().height(), 32.0);
        assert_eq!(app.client.move_notice.as_ref().unwrap().text, text);
        let undo = egui::Id::unique("move-notice-undo");
        assert!(!ctx.memory(|m| m.has_focus(undo)));
        ctx.memory_mut(|m| m.request_focus(undo));
        frame(&mut app, 960.0, vec![]);
        assert!(ctx.memory(|m| m.has_focus(undo)), "Undo has keyboard focus");
        frame(&mut app, 960.0, vec![press(Key::Tab, Modifiers::NONE)]);
        let close = egui::Id::unique("selection-bar-close");
        assert!(ctx.memory(|m| m.has_focus(close)), "Tab moves from Undo to Dismiss");
        frame(&mut app, 960.0, vec![press(Key::Tab, Modifiers::NONE)]);
        let settings = egui::Id::unique(("strip", "settings"));
        assert!(ctx.memory(|m| m.has_focus(settings)), "Settings follows the notice");
        frame(&mut app, 960.0, vec![egui::Event::ModifiersChanged(Modifiers::SHIFT), press(Key::Tab, Modifiers::SHIFT)]);
        frame(&mut app, 960.0, vec![]);
        assert!(ctx.memory(|m| m.has_focus(close)), "Shift+Tab returns to Dismiss, was {:?}", ctx.memory(|m| m.focused()));
        let before = app.demo.as_ref().unwrap().requests().into_iter().filter(|(_, name, _)| name == "thread/move").count();
        frame(&mut app, 960.0, vec![press(Key::Escape, Modifiers::NONE)]);
        assert!(app.client.move_notice.is_none());
        assert_eq!(app.demo.as_ref().unwrap().requests().into_iter().filter(|(_, name, _)| name == "thread/move").count(), before);
    }

    /// D140: the banner's **Take over** sends `thread/takeOver` with an operation id, once;
    /// when it is answered the banner goes and the composer unlocks.
    #[test]
    fn clicking_take_over_on_the_banner_sends_thread_take_over() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        let hs = threads::handshake();
        app.apply(vec![Action::Open(hs.clone())]);
        app.pump_demo();
        assert!(!app.client.state.may_act(&hs), "held by a terminal session");
        let screen = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0)));
        for _ in 0..3 {
            window_frame(&ctx, &mut app, egui::RawInput { screen_rect: screen, ..Default::default() });
        }
        let button = ctx.read_response(egui::Id::unique(crate::thread::TAKE_OVER_BUTTON)).expect("Take over is on the banner");
        let at = button.rect.center();
        let sent = |app: &HirdApp| app.demo.as_ref().unwrap().requests().into_iter().filter(|(_, m, _)| m == "thread/takeOver").collect::<Vec<_>>();
        assert!(sent(&app).is_empty());
        for events in [
            vec![egui::Event::PointerMoved(at)],
            vec![egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE }],
            vec![egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE }],
        ] {
            window_frame(&ctx, &mut app, egui::RawInput { screen_rect: screen, events, ..Default::default() });
        }
        let reqs = sent(&app);
        assert_eq!(reqs.len(), 1, "one click, no confirmation");
        assert_eq!(reqs[0].2["threadId"], hs.thread.as_str());
        assert!(reqs[0].2["opId"].as_str().is_some_and(|o| !o.is_empty()), "an operation id");
        app.pump_demo();
        window_frame(&ctx, &mut app, egui::RawInput { screen_rect: screen, ..Default::default() });
        assert!(app.client.state.may_act(&hs), "the composer unlocks");
        let map = hird_core::attention::AttentionMap::compute(&app.client.state);
        let h = hird_core::header::header(&app.client.state, &map, &hs).unwrap();
        assert!(!h.banners.iter().any(|b| matches!(b, hird_core::header::Banner::InUseElsewhere { .. })), "the banner goes away");
    }

    /// One frame as eframe runs it while the window is shown: `logic` (the hub's messages,
    /// the demo's streaming ticks), then `ui`, in every pass.
    fn live_frame(ctx: &egui::Context, app: &mut HirdApp, input: egui::RawInput) {
        let mut frame = eframe::Frame::_new_kittest();
        let mut out = ctx.run_ui(input, |ui| {
            eframe::App::logic(app, ui.ctx(), &mut frame);
            eframe::App::ui(app, ui, &mut frame);
        });
        out.textures_delta.clear();
    }

    /// D152: while a reply streams into a thread read at its bottom, the view only ever moves
    /// forward: one frame per delta, the content never shrinks, the offset never goes back,
    /// every frame shows the end of its own layout (the newest line stays put on screen), and
    /// a block once measured is never drawn at a guess.
    #[test]
    fn a_streaming_reply_never_moves_the_view_backwards() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        let billing = threads::billing();
        app.apply(vec![Action::Open(billing.clone())]);
        let clock = std::cell::Cell::new(0.0_f64);
        // 40 ms apart: the demo hub releases one scheduled event per frame.
        let screen = || {
            clock.set(clock.get() + 0.04);
            egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 420.0))), time: Some(clock.get()), ..Default::default() }
        };
        for _ in 0..6 {
            live_frame(&ctx, &mut app, screen());
        }
        assert!(app.ui.away_from_end.is_none(), "opened at its bottom");
        app.apply(vec![Action::StreamReply]);
        // The pass each frame showed (an earlier one may have been discarded).
        let mut shown: Vec<crate::thread::Geom> = Vec::new();
        // Whether the turn was still running when each frame was drawn.
        let mut running = Vec::new();
        let mut passes = 0;
        for _ in 0..400 {
            app.ui.geom.clear();
            live_frame(&ctx, &mut app, screen());
            passes += app.ui.geom.len();
            shown.push(app.ui.geom.last().cloned().expect("the transcript was drawn"));
            running.push(app.client.state.transcripts[&billing].active_turn.is_some());
            if !app.demo.as_ref().unwrap().busy() && shown.len() > 3 {
                break;
            }
        }
        assert!(running.iter().filter(|r| **r).count() > 100, "the reply streamed over many frames");
        // Settled: nothing left to measure, so more frames lay out once and change nothing.
        let mut settled = Vec::new();
        for _ in 0..6 {
            app.ui.geom.clear();
            live_frame(&ctx, &mut app, screen());
            settled.push(app.ui.geom.len());
            shown.push(app.ui.geom.last().cloned().expect("drawn"));
            running.push(false);
        }
        eprintln!("passes per settled frame {settled:?}");
        assert!(settled[2..].iter().all(|n| *n == 1), "no pass discarded once settled: {settled:?}");
        let text: Vec<String> = shown
            .iter()
            .enumerate()
            .map(|(n, g)| format!("{n:3} drawn@{:7.1} end@{:7.1} content {:7.1} view {:5.1} last {:?} est {:?}", g.drawn_offset, g.offset, g.content, g.view, g.last_bottom, g.estimated))
            .collect();
        eprintln!("{} frames, {passes} passes\n{}", shown.len(), text.join("\n"));
        let mut problems = Vec::new();
        let mut measured: std::collections::BTreeSet<usize> = std::collections::BTreeSet::new();
        for (n, w) in shown.windows(2).enumerate() {
            let (a, b) = (&w[0], &w[1]);
            // While it streams. (When the turn ends its activity may fold up, once.)
            if !running[n + 1] {
                continue;
            }
            if let (Some(x), Some(y)) = (a.last_bottom, b.last_bottom)
                && (x - y).abs() > 0.5
            {
                problems.push(format!("frame {}: the newest line moved on screen {x} → {y}", n + 1));
            }
            if b.content < a.content - 0.5 {
                problems.push(format!("frame {}: content shrank {} → {}", n + 1, a.content, b.content));
            }
            if b.drawn_offset < a.drawn_offset - 0.5 {
                problems.push(format!("frame {}: offset went back {} → {}", n + 1, a.drawn_offset, b.drawn_offset));
            }
        }
        for (n, g) in shown.iter().enumerate() {
            // Stuck to the bottom: the frame shows the end of what it laid out.
            if (g.drawn_offset - (g.content - g.view).max(0.0)).abs() > 1.0 {
                problems.push(format!("frame {n}: drawn at {} but the end is at {}", g.drawn_offset, g.content - g.view));
            }
            if let Some(again) = g.estimated.iter().find(|i| measured.contains(*i)) {
                problems.push(format!("frame {n}: item {again} drawn at a guess after it was measured"));
            }
            measured.extend(g.drawn.iter().filter(|i| !g.estimated.contains(i)));
        }
        assert!(problems.is_empty(), "{} problems:\n{}", problems.len(), problems.join("\n"));
        assert!(app.ui.away_from_end.is_none(), "still at the bottom");
        let last = shown.last().unwrap();
        assert!(last.estimated.is_empty());
    }

    #[test]
    fn scrolled_up_offers_the_way_back_and_ctrl_end_takes_it() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        let orch = threads::orchestrator();
        app.apply(vec![Action::Open(orch.clone())]);
        // Frames 100 ms apart, as a real window draws them (smooth scrolling settles).
        let clock = std::cell::Cell::new(0.0_f64);
        let screen = || {
            clock.set(clock.get() + 0.1);
            egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 500.0))), time: Some(clock.get()), ..Default::default() }
        };
        // Settle the layout at the bottom.
        for _ in 0..4 {
            window_frame(&ctx, &mut app, screen());
        }
        assert!(app.ui.away_from_end.is_none(), "at the newest message: no button");
        // The mouse wheel over the transcript scrolls it up, away from the end.
        let mut wheel = screen();
        wheel.events.push(egui::Event::PointerMoved(egui::pos2(800.0, 120.0)));
        wheel.events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, 3.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: Modifiers::NONE,
        });
        window_frame(&ctx, &mut app, wheel);
        for _ in 0..20 {
            window_frame(&ctx, &mut app, screen());
        }
        assert!(matches!(&app.ui.away_from_end, Some((k, _)) if k == &orch), "scrolled up: the button is offered");
        // Ctrl+End jumps back, even with the caret in the composer.
        app.ui.focus_composer = true;
        window_frame(&ctx, &mut app, screen());
        let mut input = screen();
        input.events.push(egui::Event::Key { key: Key::End, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::CTRL });
        window_frame(&ctx, &mut app, input);
        for _ in 0..3 {
            window_frame(&ctx, &mut app, screen());
        }
        assert!(app.ui.away_from_end.is_none(), "back at the newest message");
    }

    /// The long conversation (D153) with answers of very different lengths: one line, a few
    /// paragraphs, a list, a code block.
    fn long_varied_app(ctx: &egui::Context) -> (HirdApp, ThreadKey) {
        let mut app = demo_app(ctx);
        if let Some(h) = &app.demo {
            h.play(hird_core::demo::Scene::LongConversation);
            h.drain();
        }
        app.pump_demo();
        let key = threads::parser();
        app.open(&key, None);
        for _ in 0..20 {
            app.pump_demo();
        }
        let t = app.client.state.transcripts.get_mut(&key).expect("the parser thread");
        let rev = t.revision + 1;
        let answers: Vec<hird_protocol::Item> = t.items().iter().filter(|i| i.id.as_str().ends_with("-a")).cloned().collect();
        let para = "The lexer now reads the input through a small buffer and hands the parser one token at a time, so a large file never has to be held in memory at once. ";
        for (n, mut item) in answers.into_iter().enumerate() {
            let text = match n % 4 {
                0 => continue,
                1 => format!("{}\n\n{}\n\n{para}", para.repeat(3), para.repeat(2)),
                2 => format!("Here is the change:\n\n```rust\n{}```\n\nAll tests pass.", "fn lex(input: &mut impl BufRead) -> Result<Token> {\n    next(input)\n}\n".repeat(6)),
                _ => format!("- {para}\n- {para}\n- {para}\n\n{}", para.repeat(4)),
            };
            item.body = hird_protocol::ItemBody::AgentMessage(hird_protocol::AgentMessageItem { text });
            t.upsert(item, rev);
        }
        (app, key)
    }

    /// Wheel notches up the long conversation from its bottom, then down from its top: what
    /// went wrong, and each block's guessed height against the one drawn.
    fn wheel_notches(flat_guesses: bool, height: f32, zoom: f32) -> (Vec<String>, Vec<(f32, f32)>) {
        let ctx = egui::Context::default();
        ctx.set_zoom_factor(zoom);
        let (mut app, _key) = long_varied_app(&ctx);
        app.ui.flat_guesses = flat_guesses;
        let clock = std::cell::Cell::new(0.0_f64);
        let screen = || {
            clock.set(clock.get() + 1.0 / 60.0);
            egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, height))), time: Some(clock.get()), ..Default::default() }
        };
        let frame = |app: &mut HirdApp, input: egui::RawInput| {
            app.ui.geom.clear();
            window_frame(&ctx, app, input);
            app.ui.geom.last().cloned().expect("the transcript was drawn")
        };
        let mut g = frame(&mut app, screen());
        for _ in 0..10 {
            g = frame(&mut app, screen());
        }
        assert!(app.ui.away_from_end.is_none(), "opened at its bottom");
        // Where each block on screen is, by identity.
        let visible = |g: &crate::thread::Geom| -> std::collections::HashMap<u64, f32> { g.placed.iter().filter(|(_, y)| *y >= 0.0 && *y < g.view).copied().collect() };
        // How far the content moved on screen from `a` to `b` (positive: up, scrolling down).
        #[allow(clippy::cast_precision_loss, reason = "a few blocks")]
        let moved = |a: &crate::thread::Geom, b: &crate::thread::Geom| -> Option<f32> {
            let (va, vb) = (visible(a), visible(b));
            let d: Vec<f32> = va.iter().filter_map(|(id, ya)| vb.get(id).map(|yb| ya - yb)).collect();
            (!d.is_empty()).then(|| d.iter().sum::<f32>() / d.len() as f32)
        };
        // Per notch: its direction (+1 up), the offset's change, the content's movement on
        // screen, and whether it ended at either end.
        let mut notches: Vec<(f32, f32, f32, bool)> = Vec::new();
        let mut problems = Vec::new();
        let mut guessed: Vec<(f32, f32)> = Vec::new();
        for dir in [1.0_f32, -1.0] {
            for _ in 0..200 {
                let before = g.clone();
                let max_offset = (before.content - before.view).max(0.0);
                if (dir > 0.0 && before.offset <= 0.5) || (dir < 0.0 && before.offset >= max_offset - 0.5) {
                    break;
                }
                let mut input = screen();
                input.events.push(egui::Event::PointerMoved(egui::pos2(900.0, 300.0)));
                input.events.push(egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Line,
                    delta: egui::vec2(0.0, dir),
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Wheel,
                    modifiers: Modifiers::NONE,
                });
                let mut prev = before.clone();
                g = frame(&mut app, input);
                for n in 0..20 {
                    if let Some(m) = moved(&prev, &g)
                        && m * dir > 0.5
                    {
                        problems.push(format!("notch {} frame {n}: the content moved {m:.1} against the wheel", notches.len()));
                    }
                    prev = g.clone();
                    g = frame(&mut app, screen());
                    guessed.extend(app.ui.geom.iter().flat_map(|x| x.guessed.iter().copied()));
                }
                let clamped = g.offset <= 0.5 || g.offset >= (g.content - g.view).max(0.0) - 0.5;
                let m = moved(&before, &g).unwrap_or(f32::NAN);
                notches.push((dir, g.offset - before.offset, m, clamped));
            }
        }
        let text: Vec<String> = notches
            .iter()
            .enumerate()
            .map(|(n, (d, off, m, c))| format!("{n:3} {} offset {off:+7.1} content {m:+7.1}{}", if *d > 0.0 { "up  " } else { "down" }, if *c { " (at an end)" } else { "" }))
            .collect();
        eprintln!("{}", text.join("\n"));
        eprintln!("guessed → drawn ({}): {:?}", if flat_guesses { "flat" } else { "from the content" }, guessed.iter().map(|(a, b)| format!("{a:.0}→{b:.0}")).collect::<Vec<_>>());
        let ups = notches.iter().filter(|n| n.0 > 0.0).count();
        assert!(ups > 20 && notches.len() - ups > 20, "a long way both ways: {ups} up, {} down", notches.len() - ups);
        for (n, (d, _, m, at_end)) in notches.iter().enumerate() {
            if !at_end && (m.is_nan() || (m + d * LINE_SCROLL_SPEED).abs() > 2.0) {
                problems.push(format!("notch {n}: the content moved {m:.1}, not {:.1}", -d * LINE_SCROLL_SPEED));
            }
        }
        (problems, guessed)
    }

    /// D163: one wheel notch moves the transcript's content on screen by the same amount
    /// wherever the view is, scrolling up from the bottom or down from the top, however wrong
    /// the guess at a block's height was before it was measured; and no frame moves it the
    /// other way. Guesses from the content are near the drawn heights.
    #[test]
    fn identical_wheel_notches_move_the_transcript_by_the_same_amount() {
        let (problems, _) = wheel_notches(true, 1000.0, 1.0);
        assert!(problems.is_empty(), "flat guesses: {} problems:\n{}", problems.len(), problems.join("\n"));
        let (problems, guessed) = wheel_notches(false, 1000.0, 1.0);
        assert!(problems.is_empty(), "guesses from the content: {} problems:\n{}", problems.len(), problems.join("\n"));
        // The same at other heights and at 125 %: a measured height replacing a guess never
        // steps the content against the wheel, whatever the content's phase on the pixel grid.
        for (height, zoom) in [(1004.0, 1.0), (873.0, 1.0), (1000.0, 1.25), (950.0, 1.25)] {
            let (problems, _) = wheel_notches(false, height, zoom);
            assert!(problems.is_empty(), "{height} high at {zoom}: {} problems:\n{}", problems.len(), problems.join("\n"));
        }
        let off: f32 = guessed.iter().map(|(g, d)| (g - d).abs()).sum();
        let drawn: f32 = guessed.iter().map(|(_, d)| d).sum();
        assert!(guessed.len() > 30 && off < drawn * 0.1, "guesses {off} off over {drawn} drawn");
    }

    #[test]
    fn dropping_a_file_on_the_thread_view_starts_its_upload() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        let billing = threads::billing();
        app.apply(vec![Action::Open(billing.clone())]);
        let screen = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0)));
        window_frame(&ctx, &mut app, egui::RawInput { screen_rect: screen, ..Default::default() });
        // Hovering shows the drop target; nothing is attached yet.
        // An absolute path on this system (the window ignores anything else).
        let trace = std::env::temp_dir().join("trace.log");
        let hover = egui::HoveredFile { path: Some(trace.clone()), mime: String::new() };
        window_frame(&ctx, &mut app, egui::RawInput { screen_rect: screen, hovered_files: vec![hover], ..Default::default() });
        let d = DraftRef::Thread(billing);
        assert!(app.client.draft(&d).is_none_or(|x| x.attachments.is_empty()));
        // Dropped (over the transcript): a chip, and its upload asked of the hub at once.
        let file: egui::DroppedFileHandle = std::sync::Arc::new(Dropped(trace.clone()));
        window_frame(&ctx, &mut app, egui::RawInput { screen_rect: screen, dropped_files: vec![file], ..Default::default() });
        let draft = app.client.draft(&d).expect("a draft");
        assert_eq!(draft.attachments.len(), 1);
        assert_eq!(draft.attachments[0].name, "trace.log");
        assert!(matches!(draft.attachments[0].source, Some(hird_core::attachments::Source::Path { ref path }) if *path == trace.to_string_lossy()));
        // The demo hub answered `hub/upload/start` with a handle: it is running.
        app.pump_demo();
        assert!(matches!(app.client.draft(&d).unwrap().attachments[0].upload, hird_core::attachments::Upload::Running { .. }));
    }

    /// Drags the pointer from `from` 30 points to the right over a few frames; returns
    /// whether the window was asked to start a move.
    fn drag_starts_window_move(ctx: &egui::Context, app: &mut HirdApp, from: egui::Pos2) -> bool {
        let screen = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0)));
        let mut moved = false;
        let steps: Vec<Vec<egui::Event>> = vec![
            vec![egui::Event::PointerMoved(from)],
            vec![egui::Event::PointerButton { pos: from, button: egui::PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE }],
            vec![egui::Event::PointerMoved(from + egui::vec2(15.0, 0.0))],
            vec![egui::Event::PointerMoved(from + egui::vec2(30.0, 0.0))],
            vec![egui::Event::PointerButton { pos: from + egui::vec2(30.0, 0.0), button: egui::PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE }],
        ];
        for events in steps {
            let mut frame = eframe::Frame::_new_kittest();
            let mut out = ctx.run_ui(egui::RawInput { screen_rect: screen, events, ..Default::default() }, |ui| eframe::App::ui(app, ui, &mut frame));
            out.textures_delta.clear();
            moved |= out.viewport_output.values().any(|v| v.commands.contains(&egui::ViewportCommand::StartDrag));
        }
        moved
    }

    #[test]
    fn compositor_managed_caption_keeps_update_without_window_buttons_or_drag() {
        crate::anchors::enable(true);
        let ctx = egui::Context::default();
        crate::titlebar::set_compositor_managed(&ctx, true);
        let mut app = demo_app(&ctx);
        crate::screenshot::setup(&mut app, "narrow-1400x900-update");
        shell_draw_fixture(&mut app, &ctx);
        let anchors = crate::anchors::snapshot(&ctx);
        for id in ["titlebar.close", "titlebar.maximize", "titlebar.minimize"] {
            assert!(!anchors.contains_key(id), "{id}");
        }
        assert_eq!(anchors["titlebar.update"].hit.unwrap().right(), 1400.0 - 8.0);
        assert!(!drag_starts_window_move(&ctx, &mut app, egui::pos2(1000.0, 20.0)));
    }

    #[test]
    fn the_title_row_drags_the_window_but_not_from_its_controls() {
        let ctx = egui::Context::default();
        crate::titlebar::set_compositor_managed(&ctx, false);
        let mut app = demo_app(&ctx);
        app.apply(vec![Action::Open(threads::billing())]);
        for _ in 0..3 {
            window_frame(&ctx, &mut app, egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0))), ..Default::default() });
        }
        // An empty part of the row, right of the thread's title: the window moves.
        assert!(drag_starts_window_move(&ctx, &mut app, egui::pos2(1000.0, 20.0)));
        // The sidebar's collapse button sits in the row: pressing it never moves the window.
        let collapsed = app.ui.sidebar.collapsed;
        assert!(!drag_starts_window_move(&ctx, &mut app, egui::pos2(255.0, 21.0)));
        assert_eq!(app.ui.sidebar.collapsed, collapsed, "a drag is not a click");
    }

    /// One whole pass as eframe runs it (`logic`, then `ui`); returns the root's commands.
    fn full_pass(ctx: &egui::Context, app: &mut HirdApp, input: egui::RawInput) -> Vec<egui::ViewportCommand> {
        let mut frame = eframe::Frame::_new_kittest();
        let mut out = ctx.run_ui(input, |ui| {
            eframe::App::logic(app, ui.ctx(), &mut frame);
            eframe::App::ui(app, ui, &mut frame);
        });
        out.textures_delta.clear();
        out.viewport_output.remove(&egui::ViewportId::ROOT).map(|v| v.commands).unwrap_or_default()
    }

    fn close_request() -> egui::RawInput {
        let mut input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0))), ..Default::default() };
        input.viewports.entry(egui::ViewportId::ROOT).or_default().events.push(egui::ViewportEvent::Close);
        input
    }

    #[test]
    fn opening_a_finished_thread_from_its_notification_shows_a_hidden_window_on_that_thread() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        app.shell.fake_tray = true;
        full_pass(&ctx, &mut app, close_request());
        assert!(app.shell.hidden);
        // "Tell me when it finishes" (P629): the hub's Open names the thread and no request.
        let key = hird_core::demo::threads::handshake();
        app.client.notification_open.push_back(hird_protocol::attach::NotificationOpen {
            location: hird_protocol::attach::RequestLocation {
                target: key.target.clone(), thread_id: key.thread.clone(), request_id: hird_protocol::RequestId::new(""),
            },
            item_id: hird_protocol::ItemId::new(""),
            error: None,
        });
        let cmds = full_pass(&ctx, &mut app, egui::RawInput::default());
        assert!(cmds.contains(&egui::ViewportCommand::Visible(true)) && cmds.contains(&egui::ViewportCommand::Focus), "{cmds:?}");
        assert!(!app.shell.hidden);
        assert_eq!(app.client.state.selected_thread(), Some(&key));
        assert!(app.ui.focus_card.is_none(), "no request card to focus");
    }

    #[test]
    fn closing_with_the_tray_option_on_hides_the_window_instead_of_quitting() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        app.shell.fake_tray = true;
        assert!(app.ui.tray_on_close, "on by default");
        // The title bar's close button and Alt+F4 both arrive as a close request.
        let cmds = full_pass(&ctx, &mut app, close_request());
        assert!(cmds.contains(&egui::ViewportCommand::CancelClose), "{cmds:?}");
        assert!(cmds.contains(&egui::ViewportCommand::Visible(false)));
        assert!(app.shell.hidden);
        // The tray's left click shows it again and brings it to the front.
        app.shell.inject(crate::tray::ShellCmd::Show);
        let cmds = full_pass(&ctx, &mut app, egui::RawInput::default());
        assert!(cmds.contains(&egui::ViewportCommand::Visible(true)) && cmds.contains(&egui::ViewportCommand::Focus), "{cmds:?}");
        assert!(!app.shell.hidden);
        // Quit in the tray menu: the close goes through.
        app.shell.inject(crate::tray::ShellCmd::Quit);
        let cmds = full_pass(&ctx, &mut app, egui::RawInput::default());
        assert!(cmds.contains(&egui::ViewportCommand::Close));
        let cmds = full_pass(&ctx, &mut app, close_request());
        assert!(!cmds.contains(&egui::ViewportCommand::CancelClose), "{cmds:?}");
    }

    #[test]
    fn closing_quits_with_the_option_off_or_without_a_tray() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        // No tray icon (Linux, or the icon could not be added): hiding would lose the window.
        let cmds = full_pass(&ctx, &mut app, close_request());
        assert!(!cmds.contains(&egui::ViewportCommand::CancelClose));
        app.shell.fake_tray = true;
        app.ui.tray_on_close = false;
        let cmds = full_pass(&ctx, &mut app, close_request());
        assert!(!cmds.contains(&egui::ViewportCommand::CancelClose) && !cmds.contains(&egui::ViewportCommand::Visible(false)));
        assert!(!app.shell.hidden);
    }

    fn screen() -> Option<egui::Rect> {
        Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0)))
    }

    /// One frame with these events; every key pressed is released at its end (else the next
    /// press of it would be a repeat).
    fn keys(ctx: &egui::Context, app: &mut HirdApp, mut events: Vec<egui::Event>) {
        let ups: Vec<egui::Event> = events
            .iter()
            .filter_map(|e| match e {
                egui::Event::Key { key, modifiers, .. } => Some(egui::Event::Key { key: *key, physical_key: None, pressed: false, repeat: false, modifiers: *modifiers }),
                _ => None,
            })
            .collect();
        events.extend(ups);
        window_frame(ctx, app, egui::RawInput { screen_rect: screen(), events, ..Default::default() });
    }

    fn press(k: Key, m: Modifiers) -> egui::Event {
        egui::Event::Key { key: k, physical_key: None, pressed: true, repeat: false, modifiers: m }
    }

    const CTRL: Modifiers = Modifiers { alt: false, ctrl: true, shift: false, mac_cmd: false, command: true };
    const CTRL_SHIFT: Modifiers = Modifiers { alt: false, ctrl: true, shift: true, mac_cmd: false, command: true };

    #[test]
    fn ctrl_space_opens_the_commander_typing_filters_and_enter_runs() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        app.apply(vec![Action::Open(threads::fix())]);
        keys(&ctx, &mut app, vec![]);
        assert!(!app.ui.ordering.running_only);
        keys(&ctx, &mut app, vec![press(Key::Space, CTRL)]);
        assert!(app.ui.commander.is_some(), "Ctrl+Space opens it");
        // The field has the caret: typing filters.
        keys(&ctx, &mut app, vec![egui::Event::Text("only running".into())]);
        assert_eq!(app.ui.commander.as_ref().map(|c| c.query.as_str()), Some("only running"));
        keys(&ctx, &mut app, vec![press(Key::Enter, Modifiers::NONE)]);
        assert!(app.ui.ordering.running_only, "Enter ran Show only running (D129)");
        assert!(app.ui.commander.is_none());
        assert_eq!(app.ui.recent.first().map(String::as_str), Some("running-only"), "remembered as recent");
        // Esc closes it without running anything.
        keys(&ctx, &mut app, vec![press(Key::Space, CTRL)]);
        keys(&ctx, &mut app, vec![press(Key::Escape, Modifiers::NONE)]);
        assert!(app.ui.commander.is_none());
        assert!(app.ui.ordering.running_only);
    }

    #[test]
    fn commander_keyboard_moves_between_results_and_activates_the_cursor() {
        use hird_core::commands::{Cmd, def_of};
        use hird_core::commander::Row;

        for movement in [Key::ArrowUp, Key::ArrowDown, Key::Home, Key::End] {
            let ctx = egui::Context::default();
            let mut app = demo_app(&ctx);
            app.apply(vec![Action::Open(threads::orchestrator())]);
            keys(&ctx, &mut app, vec![]);
            keys(&ctx, &mut app, vec![press(Key::Space, CTRL)]);
            keys(&ctx, &mut app, vec![egui::Event::Text("zoom".into())]);
            let palette = app.ui.commander.as_ref().unwrap();
            let results: Vec<Cmd> = crate::commander::rows(&app, palette).into_iter().filter_map(|row| match row {
                Row::Cmd(row) if row.avail.enabled() => Some(row.cmd),
                _ => None,
            }).collect();
            assert!(results.len() >= 3, "query has at least three enabled results");
            let expected = match movement {
                Key::ArrowUp | Key::End => *results.last().unwrap(),
                Key::ArrowDown => results[1],
                Key::Home => results[0],
                _ => unreachable!(),
            };
            if movement == Key::Home {
                keys(&ctx, &mut app, vec![press(Key::End, Modifiers::NONE)]);
            }
            keys(&ctx, &mut app, vec![press(movement, Modifiers::NONE)]);
            assert!(ctx.text_edit_focused(), "navigation keeps the query focused");
            keys(&ctx, &mut app, vec![press(Key::Enter, Modifiers::NONE)]);
            assert!(app.ui.commander.is_none(), "{movement:?}");
            assert_eq!(app.ui.recent.first().map(String::as_str), Some(def_of(expected).id), "{movement:?}");
        }
    }

    #[test]
    fn commander_escape_returns_to_the_previous_level_then_to_the_opener() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        app.apply(vec![Action::Open(threads::orchestrator())]);
        app.ui.focus_search = true;
        keys(&ctx, &mut app, vec![]);
        let opener = ctx.memory(|m| m.focused()).expect("sidebar search is focused");
        keys(&ctx, &mut app, vec![press(Key::Space, CTRL)]);
        keys(&ctx, &mut app, vec![egui::Event::Text("change model".into())]);
        keys(&ctx, &mut app, vec![press(Key::Enter, Modifiers::NONE)]);
        assert!(app.ui.commander.as_ref().unwrap().step.is_some());
        keys(&ctx, &mut app, vec![press(Key::Escape, Modifiers::NONE)]);
        let palette = app.ui.commander.as_ref().expect("Esc only removes the step");
        assert!(palette.step.is_none());
        assert_eq!(palette.query, "change model");
        keys(&ctx, &mut app, vec![press(Key::Escape, Modifiers::NONE)]);
        assert!(app.ui.commander.is_none());
        assert_eq!(ctx.memory(|m| m.focused()), Some(opener));
    }

    /// Ctrl+Space → "Find a thread…" → the thread whose title is `title`.
    fn find_and_open(ctx: &egui::Context, app: &mut HirdApp, title: &str) {
        keys(ctx, app, vec![press(Key::Space, CTRL)]);
        keys(ctx, app, vec![egui::Event::Text("Find a thread".into())]);
        keys(ctx, app, vec![press(Key::Enter, Modifiers::NONE)]);
        assert_eq!(app.ui.commander.as_ref().and_then(|c| c.step).map(|s| s.0), Some(hird_core::commands::Cmd::FindThread));
        keys(ctx, app, vec![egui::Event::Text(title.into())]);
        keys(ctx, app, vec![press(Key::Enter, Modifiers::NONE)]);
        assert!(app.ui.commander.is_none());
        for _ in 0..3 {
            keys(ctx, app, vec![]);
        }
    }

    /// D165: Enter shows the message at once as the user's bubble, "Sending…", before the hub
    /// answers; the hub's later answer replaces it in the same place, measured as it was.
    #[test]
    fn a_sent_message_is_on_screen_before_the_hub_answers_and_its_item_replaces_it() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        let billing = threads::billing();
        app.apply(vec![Action::Open(billing.clone()), Action::TypeHere]);
        for _ in 0..3 {
            keys(&ctx, &mut app, vec![]);
        }
        keys(&ctx, &mut app, vec![egui::Event::Text("Add a test for the refund race.".into())]);
        keys(&ctx, &mut app, vec![press(Key::Enter, Modifiers::NONE)]);
        assert!(app.client.state.drafts.get(&billing).is_none_or(|d| d.text.is_empty()), "the composer cleared");
        let bubble = |app: &HirdApp| {
            let t = &app.client.state.transcripts[&billing];
            let shown: Vec<(usize, ItemId)> = t
                .items()
                .iter()
                .enumerate()
                .filter(|(_, i)| matches!(&i.body, hird_protocol::ItemBody::UserMessage(u) if hird_core::message::copy_text(u) == "Add a test for the refund race."))
                .map(|(n, i)| (n, i.id.clone()))
                .collect();
            assert_eq!(shown.len(), 1, "one bubble, never two");
            shown[0].clone()
        };
        app.ui.geom.clear();
        keys(&ctx, &mut app, vec![]);
        let (at, echo) = bubble(&app);
        assert!(hird_core::sending::is_echo(&echo), "nothing has come back from the hub yet");
        assert!(app.ui.geom.iter().any(|g| g.drawn.contains(&at)), "the bubble is drawn");
        assert_eq!(app.client.state.transcripts[&billing].pending_of(&echo).and_then(|p| p.note()).as_deref(), Some("Sending…"));
        // The hub answers: the message's own item takes the echo's place.
        // (The demo hub releases it after what other threads already scheduled.)
        for _ in 0..10_000 {
            assert!(app.demo.as_ref().is_some_and(|h| h.tick()), "the answer is scheduled");
            app.pump_demo();
            if !hird_core::sending::is_echo(&bubble(&app).1) {
                break;
            }
        }
        app.ui.geom.clear();
        keys(&ctx, &mut app, vec![]);
        let (now_at, real) = bubble(&app);
        assert_eq!(now_at, at, "in place");
        assert!(!hird_core::sending::is_echo(&real));
        assert!(app.ui.geom.iter().any(|g| g.drawn.contains(&at)));
        assert!(app.ui.geom.iter().all(|g| !g.estimated.contains(&at)), "it keeps the echo's measured height: nothing jumps");
    }

    #[test]
    fn a_thread_found_in_the_commander_opens_with_the_caret_in_its_composer() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        app.apply(vec![Action::Open(threads::fix())]);
        keys(&ctx, &mut app, vec![]);
        find_and_open(&ctx, &mut app, "billing-service");
        let billing = threads::billing();
        assert_eq!(app.client.state.selected_thread(), Some(&billing));
        let id = crate::composer::composer_id(&hird_core::attachments::DraftRef::Thread(billing.clone()));
        assert_eq!(ctx.memory(|m| m.focused()), Some(id), "the caret is in billing-service's composer (D149)");
        // Typing goes straight into the draft.
        keys(&ctx, &mut app, vec![egui::Event::Text("hi".into())]);
        assert_eq!(app.client.state.drafts.get(&billing).map(|d| d.text.as_str()), Some("hi"));
        // A thread another program holds has no composer to type in: nothing takes the caret.
        find_and_open(&ctx, &mut app, "Explain the handshake");
        assert_eq!(app.client.state.selected_thread(), Some(&threads::handshake()));
        assert!(!ctx.text_edit_focused(), "read-only: no caret");
        // A thread waiting on an approval keeps the keyboard on its card.
        find_and_open(&ctx, &mut app, "Fix frame decoder");
        assert_eq!(app.client.state.selected_thread(), Some(&threads::fix()));
        assert!(!ctx.text_edit_focused(), "the approval card has the keyboard");
    }

    #[test]
    fn a_command_with_a_choice_continues_inside_the_commander() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        app.apply(vec![Action::Open(threads::fix())]);
        keys(&ctx, &mut app, vec![]);
        // Ctrl+M: the model list, in the Commander.
        keys(&ctx, &mut app, vec![press(Key::M, CTRL)]);
        let c = app.ui.commander.as_ref().expect("open at the step");
        assert_eq!(c.step.map(|s| s.0), Some(hird_core::commands::Cmd::Model));
        // Esc goes back to the whole list, a second Esc closes it.
        keys(&ctx, &mut app, vec![press(Key::Escape, Modifiers::NONE)]);
        assert!(app.ui.commander.as_ref().is_some_and(|c| c.step.is_none()));
        keys(&ctx, &mut app, vec![press(Key::Escape, Modifiers::NONE)]);
        assert!(app.ui.commander.is_none());
    }

    #[test]
    fn a_rebound_key_works_and_the_old_one_no_longer_does() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        app.apply(vec![Action::Open(threads::fix())]);
        keys(&ctx, &mut app, vec![]);
        let y = hird_core::keys::Chord::parse("Ctrl+Shift+Y").unwrap();
        assert!(app.ui.bindings.assign(hird_core::commands::Cmd::RunningOnly, y, false));
        keys(&ctx, &mut app, vec![press(Key::R, CTRL_SHIFT)]);
        assert!(!app.ui.ordering.running_only, "the old key does nothing");
        keys(&ctx, &mut app, vec![press(Key::Y, CTRL_SHIFT)]);
        assert!(app.ui.ordering.running_only, "the new key runs it");
        // The change is a window preference, stored as a difference.
        assert_eq!(app.ui.prefs().bindings.0.len(), 1);
    }

    #[test]
    fn plain_keys_do_not_fire_inside_the_composer() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        app.apply(vec![Action::Open(threads::billing())]);
        app.ui.focus_card = None;
        app.ui.focus_composer = true;
        keys(&ctx, &mut app, vec![]);
        keys(&ctx, &mut app, vec![]);
        assert!(ctx.text_edit_focused(), "the composer has the caret");
        // F2 (Rename) is a plain key: typing in the composer keeps it.
        keys(&ctx, &mut app, vec![press(Key::F2, Modifiers::NONE)]);
        assert!(app.ui.rename.is_none());
        // A chord with Ctrl still works there (Ctrl+Shift+P pins).
        let pinned = app.client.state.is_pinned(&threads::billing());
        keys(&ctx, &mut app, vec![press(Key::P, CTRL_SHIFT)]);
        assert_ne!(app.client.state.is_pinned(&threads::billing()), pinned);
        // Out of the field, F2 renames.
        ctx.memory_mut(|m| {
            if let Some(id) = m.focused() {
                m.surrender_focus(id);
            }
        });
        keys(&ctx, &mut app, vec![]);
        assert!(!ctx.text_edit_focused());
        keys(&ctx, &mut app, vec![press(Key::F2, Modifiers::NONE)]);
        assert!(app.ui.rename.is_some());
    }

    /// A click on a sidebar row (press and release on separate frames) with these modifiers.
    fn click_row(ctx: &egui::Context, app: &mut HirdApp, key: &ThreadKey, button: egui::PointerButton, m: Modifiers) {
        let rect = app.ui.list_rows.iter().find(|(k, _)| k == key).map(|(_, r)| *r).unwrap_or_else(|| panic!("{key:?} is drawn"));
        click_at(ctx, app, rect.center(), button, m);
    }

    fn click_at(ctx: &egui::Context, app: &mut HirdApp, at: egui::Pos2, button: egui::PointerButton, m: Modifiers) {
        let frame = |mut events: Vec<egui::Event>| {
            events.insert(0, egui::Event::ModifiersChanged(m));
            egui::RawInput { screen_rect: screen(), events, ..Default::default() }
        };
        window_frame(ctx, app, frame(vec![egui::Event::PointerMoved(at)]));
        window_frame(ctx, app, frame(vec![egui::Event::PointerButton { pos: at, button, pressed: true, modifiers: m }]));
        window_frame(ctx, app, frame(vec![egui::Event::PointerButton { pos: at, button, pressed: false, modifiers: m }]));
    }

    #[test]
    fn archive_selected_on_an_older_hub_leaves_both_selected_rows_unchanged() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        for key in [threads::users(), threads::billing()] {
            app.client.state.threads.get_mut(&key).unwrap().summary.spawned_by = None;
        }
        app.apply(vec![Action::Open(threads::fix())]);
        for _ in 0..3 {
            keys(&ctx, &mut app, vec![]);
        }
        let (users, billing) = (threads::users(), threads::billing());
        // Ctrl+click two rows: both selected, neither opened.
        click_row(&ctx, &mut app, &users, egui::PointerButton::Primary, CTRL);
        click_row(&ctx, &mut app, &billing, egui::PointerButton::Primary, CTRL);
        assert_eq!(app.ui.list_sel.len(), 2);
        assert_eq!(app.client.state.selected_thread(), Some(&threads::fix()), "Ctrl+click opens nothing");
        // Right-click one of them: the selection's menu.
        click_row(&ctx, &mut app, &billing, egui::PointerButton::Secondary, Modifiers::NONE);
        assert_eq!(app.ui.menu, Some(Menu::Selection(billing.clone())));
        // Its second entry, "Archive selected (2)…" (after "Orchestrate these agents (2)…"),
        // opens one confirmation for both. The menu opened at the click point (the row's
        // centre), its first row under it.
        let item = app.ui.list_rows.iter().find(|(k, _)| *k == billing).map(|(_, r)| r.center() + egui::vec2(60.0, hird_core::design::menu::PAD + hird_core::design::row::ONE * 1.5)).unwrap();
        click_at(&ctx, &mut app, item, egui::PointerButton::Primary, Modifiers::NONE);
        let review = app.client.family_archive_review.as_ref().unwrap().dialog(|_| String::new());
        assert_eq!(review.title, "Cannot archive the selected threads");
        assert_eq!(review.confirm, None);
        assert!(review.body().contains("Update the hub"));
        let hub = app.demo.clone().unwrap();
        let before = hub.requests().len();
        keys(&ctx, &mut app, vec![press(Key::Enter, Modifiers::NONE)]);
        app.pump_demo();
        assert!(hub.requests()[before..].iter().all(|(_, method, _)| method != "thread/archive"));
        assert_eq!(app.ui.list_sel.len(), 2);
        for key in [&users, &billing] { assert!(!app.client.state.summary(key).unwrap().archived); }

    }

    #[test]
    fn the_family_archive_dialog_names_the_count_and_only_its_focused_primary_submits_the_review() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        let hub = app.demo.clone().unwrap();
        let applies = || hub.requests().into_iter().filter(|(_, method, _)|
            method == hird_protocol::attach::names::THREAD_FAMILY_APPLY).map(|(_, _, params)| params).collect::<Vec<_>>();
        let root = threads::orchestrator();
        app.client.state.hub.thread_family_retention = true;
        app.apply(vec![Action::OpenArchive(root.clone())]);
        assert!(hub.requests().into_iter().any(|(_, method, params)|
            method == hird_protocol::attach::names::THREAD_FAMILY_FORECAST
            && params["root"] == root.address().as_str() && params["action"] == "archive"));
        assert!(applies().is_empty());
        crate::screenshot::family_archive_demo(&mut app, true);
        let review = app.client.family_archive_review.as_ref().unwrap().dialog(|_| "Fixture target".into());
        assert_eq!(review.title, "Cannot archive Migration coordinator yet");
        assert!(review.body().starts_with("Review billing retries has an approval waiting for you.\n\n"));
        assert_eq!(review.confirm, None);
        keys(&ctx, &mut app, vec![]);
        keys(&ctx, &mut app, vec![press(Key::Enter, Modifiers::NONE)]);
        assert!(applies().is_empty());
        assert!(hub.requests().into_iter().all(|(_, method, _)| method != "request/respond"));
        crate::screenshot::family_archive_demo(&mut app, false);
        let review = app.client.family_archive_review.as_ref().unwrap().dialog(|_| "Fixture target".into());
        assert_eq!(review.title, "Archive “Migration coordinator” and its 2 workers?");
        assert_eq!(review.groups[0].len(), 3);
        assert!(review.groups[1][0].starts_with("HIRD checks for pending work"));
        keys(&ctx, &mut app, vec![]);
        keys(&ctx, &mut app, vec![press(Key::Enter, Modifiers::NONE)]);
        assert!(applies().is_empty());
        crate::screenshot::family_archive_demo(&mut app, false);
        keys(&ctx, &mut app, vec![]);
        keys(&ctx, &mut app, vec![press(Key::Tab, Modifiers::NONE)]);
        keys(&ctx, &mut app, vec![press(Key::Space, Modifiers::NONE)]);
        let sent = applies();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0]["planDigest"], "demo");
        assert!(sent[0]["opId"].is_string() && sent[0]["cleanupId"].is_string());
    }

    #[test]
    fn a_family_delete_requires_deliberate_activation_after_review() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        let hub = app.demo.clone().unwrap();
        let applies = || hub.requests().into_iter().filter(|(_, method, _)| {
            method == hird_protocol::attach::names::THREAD_FAMILY_APPLY
        }).map(|(_, _, params)| params).collect::<Vec<_>>();
        let fixture = |app: &mut HirdApp| {
            crate::screenshot::family_archive_demo(app, false);
            let review = app.client.family_archive_review.as_mut().unwrap();
            review.selection.action = hird_protocol::ThreadFamilyAction::Delete;
            review.result.as_mut().unwrap().as_mut().unwrap().selection.action = hird_protocol::ThreadFamilyAction::Delete;
            review.dialog(|_| "Fixture target".into())
        };
        let dialog = fixture(&mut app);
        assert_eq!(dialog.title, "Delete “Migration coordinator” and its 2 workers?");
        assert!(dialog.body().contains("cannot always detect sessions opened outside HIRD"));
        assert!(applies().is_empty());
        let modal = egui::Id::unique(("ux-dialog", hird_core::family_archive::REVIEW_DIALOG_ID));
        keys(&ctx, &mut app, vec![]);
        assert!(ctx.memory(|memory| memory.has_focus(modal.with("action.cancel"))));
        keys(&ctx, &mut app, vec![press(Key::Enter, Modifiers::NONE)]);
        assert!(applies().is_empty());
        fixture(&mut app);
        keys(&ctx, &mut app, vec![]);
        keys(&ctx, &mut app, vec![press(Key::Tab, Modifiers::NONE)]);
        assert!(ctx.memory(|memory| memory.has_focus(modal.with("action.confirm"))));
        keys(&ctx, &mut app, vec![press(Key::Enter, Modifiers::NONE)]);
        assert!(applies().is_empty());
        keys(&ctx, &mut app, vec![press(Key::Space, Modifiers::NONE)]);
        let sent = applies();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0]["planDigest"], "demo");
        assert_ne!(sent[0]["cleanupId"], sent[0]["opId"]);
    }

    #[test]
    fn selected_orphan_rows_request_one_delete_review_for_exactly_those_workers() {
        use hird_protocol::attach::names::{THREAD_FAMILY_APPLY, THREAD_FAMILY_BULK_FORECAST};

        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        crate::screenshot::worker_cascade_demo(&mut app, "unfolded");
        app.client.state.hub.thread_family_retention = true;
        app.client.state.hub.thread_family_delete = true;
        let hub = app.demo.clone().unwrap();
        let users = threads::users();
        let billing = threads::billing();
        crate::anchors::enable(true);
        keys(&ctx, &mut app, vec![]);
        assert!(app.ui.list_rows.iter().any(|(key, _)| *key == threads::ci()));
        assert!(app.client.family_archive_review.is_none());
        assert!(hub.requests().iter().all(|(_, method, _)|
            method != THREAD_FAMILY_BULK_FORECAST && method != THREAD_FAMILY_APPLY));

        click_row(&ctx, &mut app, &users, egui::PointerButton::Primary, CTRL);
        click_row(&ctx, &mut app, &billing, egui::PointerButton::Primary, CTRL);
        click_row(&ctx, &mut app, &billing, egui::PointerButton::Secondary, Modifiers::NONE);
        assert_eq!(app.ui.menu, Some(Menu::Selection(billing.clone())));
        keys(&ctx, &mut app, vec![]);
        shell_press_anchor(&mut app, &ctx, "menu.item.bulk.delete");

        let requests = hub.requests();
        let forecasts: Vec<_> = requests.iter().filter(|(_, method, _)|
            method == THREAD_FAMILY_BULK_FORECAST).map(|(_, _, params)| params).collect();
        assert_eq!(forecasts.len(), 1);
        assert_eq!(*forecasts[0], serde_json::json!({
            "action": "delete",
            "roots": ["devbox/t-billing", "local/t-users"]
        }));
        assert!(requests.iter().all(|(_, method, _)| method != THREAD_FAMILY_APPLY));
    }

    /// Press on `from`, move in steps to `to`, release there: one frame per event.
    fn drag(ctx: &egui::Context, app: &mut HirdApp, from: egui::Pos2, to: egui::Pos2) {
        let frame = |events: Vec<egui::Event>| egui::RawInput { screen_rect: screen(), events, ..Default::default() };
        window_frame(ctx, app, frame(vec![egui::Event::PointerMoved(from)]));
        window_frame(ctx, app, frame(vec![egui::Event::PointerButton { pos: from, button: egui::PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE }]));
        for i in 1..=6 {
            let at = from + (to - from) * (i as f32 / 6.0);
            window_frame(ctx, app, frame(vec![egui::Event::PointerMoved(at)]));
        }
        window_frame(ctx, app, frame(vec![egui::Event::PointerButton { pos: to, button: egui::PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE }]));
        window_frame(ctx, app, frame(vec![]));
    }

    fn head_of(app: &HirdApp, of: &ThreadKey) -> egui::Pos2 {
        let id = hird_core::sidebar::section_of(&app.client.state, app.ui.grouping, of).expect("its section");
        app.ui.list_heads.iter().find(|(s, _)| *s == id).map(|(_, r)| r.center()).unwrap_or_else(|| panic!("the header of {id} is drawn"))
    }

    fn row_of(app: &HirdApp, key: &ThreadKey) -> egui::Pos2 {
        app.ui.list_rows.iter().find(|(k, _)| k == key).map(|(_, r)| r.center()).unwrap_or_else(|| panic!("{key:?} is drawn"))
    }

    fn discovery_scene(ctx: &egui::Context) -> HirdApp {
        let mut app = demo_app(ctx);
        crate::screenshot::setup(&mut app, "discovery");
        crate::anchors::enable(true);
        keys(ctx, &mut app, vec![]);
        app
    }

    fn discovery_hit(ctx: &egui::Context, id: &str) -> egui::Rect {
        crate::anchors::snapshot(ctx).get(id)
            .and_then(|anchor| anchor.hit).unwrap_or_else(|| panic!("{id} has no hit"))
    }

    /// Scrolls the sidebar until `id` is drawn: with a heading per project and per machine
    /// (cross-machine-projects), later groups sit below a short test window.
    fn sidebar_reveal(ctx: &egui::Context, app: &mut HirdApp, id: &str) {
        for step in 0..100 {
            if crate::anchors::snapshot(ctx).get(id).is_some_and(|a| a.hit.is_some()) {
                return;
            }
            crate::ux_side::request_scroll(ctx, "sidebar.scroll", step as f32 * 40.0);
            keys(ctx, app, vec![]);
            keys(ctx, app, vec![]);
        }
    }

    fn discovery_click(ctx: &egui::Context, app: &mut HirdApp, id: &str, button: egui::PointerButton) {
        click_at(ctx, app, discovery_hit(ctx, id).center(), button, Modifiers::NONE);
        keys(ctx, app, vec![]);
    }

    #[test]
    fn sidebar_machine_stays_sticky_below_its_project() {
        let ctx = egui::Context::default();
        let mut app = discovery_scene(&ctx);
        app.ui.sidebar_discovery.toggle_sessions("g|p:devbox/portal-api");
        let frame = || egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 420.0))),
            ..Default::default()
        };
        window_frame(&ctx, &mut app, frame());
        let heading = "project:devbox/portal-api";
        let find_heading = |app: &HirdApp| app.ui.list_heads.iter()
            .find(|(id, _)| id == heading).unwrap().1.top();
        let project = "sidebar.group.g|p:devbox/portal-api|m:devbox";
        let initial = find_heading(&app);
        let top = app.ui.list_rect.unwrap().top();
        let project_top = discovery_hit(&ctx, project).top();
        // Scroll into the project, beyond its full header.
        let offset = project_top - top + hird_core::design::row::ONE + 1.0;
        crate::ux_side::request_scroll(&ctx, "sidebar.scroll", offset);
        window_frame(&ctx, &mut app, frame());
        window_frame(&ctx, &mut app, frame());
        assert!(initial >= top);
        assert!((find_heading(&app) - top).abs() < 1.0);
        assert!((discovery_hit(&ctx, project).top() - top - hird_core::design::row::ONE).abs() < 1.0);
    }

    #[test]
    fn discovery_more_reveals_the_project_without_an_inline_eye() {
        use egui::{Event, PointerButton};
        let ctx = egui::Context::default();
        let mut app = discovery_scene(&ctx);
        let group = "sidebar.group.g|p:devbox/portal-api|m:devbox";
        let eye = format!("{group}.discovered");
        let more = format!("{group}.more");
        let hidden = ThreadKey::new("devbox", "portal-external-0");
        assert!(!app.ui.list_order.contains(&hidden));
        assert!(app.ui.menu.is_none());
        keys(&ctx, &mut app, vec![Event::PointerMoved(discovery_hit(&ctx, group).center())]);
        let trailing_position = discovery_hit(&ctx, &more).center();
        assert!(!crate::anchors::snapshot(&ctx).contains_key(&eye));
        keys(&ctx, &mut app, vec![Event::PointerMoved(trailing_position)]);
        assert_eq!(discovery_hit(&ctx, &more).center(), trailing_position);
        click_at(&ctx, &mut app, trailing_position, PointerButton::Primary, Modifiers::NONE);
        keys(&ctx, &mut app, vec![]);
        assert_eq!(app.ui.menu, Some(Menu::Header("g|p:devbox/portal-api|m:devbox".into())));
        assert!(!app.ui.list_order.contains(&hidden));
        discovery_click(&ctx, &mut app, "menu.item.section.discovered", PointerButton::Primary);
        assert!(app.ui.list_order.contains(&hidden));
        assert!(app.ui.menu.is_none());
    }

    #[test]
    fn discovery_strip_project_menu_reveals_a_previously_hidden_session() {
        use egui::PointerButton;
        let ctx = egui::Context::default();
        let mut app = discovery_scene(&ctx);
        app.ui.sidebar.collapsed = true;
        keys(&ctx, &mut app, vec![]);
        let hidden = ThreadKey::new("devbox", "portal-external-0");
        let row = "sidebar.row.devbox/portal-external-0";
        assert!(!crate::commander::sidebar_order(&app).contains(&hidden));
        assert!(!crate::anchors::snapshot(&ctx).contains_key(row));
        discovery_click(&ctx, &mut app, "sidebar.group.g|p:devbox/portal-api|m:devbox", PointerButton::Secondary);
        assert_eq!(app.ui.menu, Some(Menu::Header("strip:g|p:devbox/portal-api|m:devbox".into())));
        discovery_click(&ctx, &mut app, "menu.item.section.discovered", PointerButton::Primary);
        assert!(crate::commander::sidebar_order(&app).contains(&hidden));
        assert!(crate::anchors::snapshot(&ctx).contains_key(row));
    }

    #[test]
    fn discovery_machine_only_headers_offer_hidden_session_actions() {
        let ctx = egui::Context::default();
        let mut app = discovery_scene(&ctx);
        app.ui.grouping.project = false;
        keys(&ctx, &mut app, vec![]);
        let gpu = "sidebar.group.g|m:gpu-box";
        let hidden = ThreadKey::new("gpu-box", "sdk-external-0");
        assert!(!app.ui.list_order.contains(&hidden));
        assert!(!crate::anchors::snapshot(&ctx).contains_key("sidebar.group.g|m:gpu-box.discovered"));

        discovery_click(&ctx, &mut app, gpu, egui::PointerButton::Secondary);
        assert_eq!(app.ui.menu, Some(Menu::Header("g|m:gpu-box".into())));
        assert!(crate::anchors::snapshot(&ctx).contains_key("menu.item.section.discovered"));
        keys(&ctx, &mut app, vec![press(Key::Escape, Modifiers::NONE)]);
        keys(&ctx, &mut app, vec![]);
        assert!(app.ui.menu.is_none());
        ctx.memory_mut(|memory| memory.request_focus(egui::Id::unique(("header-disclosure", "g|m:gpu-box"))));
        keys(&ctx, &mut app, vec![press(Key::F10, Modifiers::SHIFT)]);
        keys(&ctx, &mut app, vec![]);
        assert_eq!(app.ui.menu, Some(Menu::Header("g|m:gpu-box".into())));
        assert!(!app.ui.list_order.contains(&hidden));
        discovery_click(&ctx, &mut app, "menu.item.section.discovered", egui::PointerButton::Primary);
        assert!(app.ui.list_order.contains(&hidden));
    }

    #[test]
    fn discovery_registered_project_reveal_survives_machine_grouping_and_hub_preference_reload() {
        use egui::PointerButton::Primary;
        use hird_core::prefs::keys::SIDEBAR_DISCOVERY;
        let ctx = egui::Context::default();
        let mut app = discovery_scene(&ctx);
        let row = ThreadKey::new("devbox", "portal-external-0");
        let group = "sidebar.group.g|p:devbox/portal-api|m:devbox";
        assert!(app.ui.grouping.machine && app.ui.grouping.project);
        assert!(!app.ui.list_order.contains(&row));
        discovery_click(&ctx, &mut app, group, egui::PointerButton::Secondary);
        discovery_click(&ctx, &mut app, "menu.item.section.discovered", Primary);
        assert!(app.ui.list_order.contains(&row));
        for expected in [false, true] {
            discovery_click(&ctx, &mut app, "sidebar.search.group", Primary);
            discovery_click(&ctx, &mut app, "menu.item.group.machine", Primary);
            assert_eq!(app.ui.grouping.machine, expected);
            assert!(app.ui.grouping.project);
            keys(&ctx, &mut app, vec![press(Key::Escape, Modifiers::NONE)]);
            assert!(app.ui.list_order.contains(&row));
        }
        let stored = app.ui.prefs().value(SIDEBAR_DISCOVERY);
        assert_eq!(stored, serde_json::json!({"projectsOpen":false,"revealedSections":["g|p:devbox/portal-api"]}));
        let other_ctx = egui::Context::default();
        let mut reloaded = discovery_scene(&other_ctx);
        reloaded.ui.grouping.machine = false;
        keys(&other_ctx, &mut reloaded, vec![]);
        assert!(!reloaded.ui.list_order.contains(&row));
        reloaded.apply_stored_prefs(&[(SIDEBAR_DISCOVERY.into(), stored)]);
        keys(&other_ctx, &mut reloaded, vec![]);
        assert!(reloaded.ui.list_order.contains(&row));
    }

    #[test]
    fn discovery_unsupported_older_is_not_retried_until_the_target_reconnects() {
        use egui::PointerButton::{Primary, Secondary};
        use hird_core::sidebar_discovery::OlderScope;
        use hird_protocol::attach::{ConnectionStatus, TargetStateParams};
        use hird_protocol::rpc::{ErrorCode, ErrorObject};
        let ctx = egui::Context::default();
        let mut app = discovery_scene(&ctx);
        app.ui.grouping.show_older = true;
        keys(&ctx, &mut app, vec![]);
        let hub = app.demo.clone().unwrap();
        let target = TargetId::new("devbox");
        let warehouse = OlderScope { target: target.clone(), folder: "/work/data/warehouse".into() };
        let api = OlderScope { target: target.clone(), folder: "/work/portal/api".into() };
        let calls = || hub.requests().iter().filter(|(_, method, _)| method == "thread/older").count();
        let group = "sidebar.group.g|p:devbox/warehouse|m:devbox";
        let fetch = format!("{group}.older.fetch");
        let status = format!("{group}.older.status");
        hub.queue_older_page(Err(ErrorObject::new(ErrorCode::MethodNotFound, "thread/older")));
        assert_eq!(calls(), 0);
        sidebar_reveal(&ctx, &mut app, &fetch);
        discovery_click(&ctx, &mut app, &fetch, Primary);
        app.pump_demo();
        keys(&ctx, &mut app, vec![]);
        assert_eq!(calls(), 1);
        assert!(crate::anchors::snapshot(&ctx).contains_key(&status));
        assert!(!crate::anchors::snapshot(&ctx).contains_key(&fetch));
        assert!(!crate::anchors::snapshot(&ctx).contains_key(
            "sidebar.group.g|p:devbox/portal-api|m:devbox.older.status"));
        app.client.fetch_sidebar_older(warehouse);
        app.client.fetch_sidebar_older(api);
        assert_eq!(calls(), 1, "no folder on that target can send a second request");
        for strip in [false, true] {
            app.ui.sidebar.collapsed = strip;
            keys(&ctx, &mut app, vec![]);
            let section = "g|p:devbox/portal-api|m:devbox";
            discovery_click(&ctx, &mut app, &format!("sidebar.group.{section}"), Secondary);
            let prefix = if strip { "strip:" } else { "" };
            assert_eq!(app.ui.menu, Some(Menu::Header(format!("{prefix}{section}"))));
            let menu = crate::anchors::snapshot(&ctx);
            assert!(menu.contains_key("menu.item.section.olderUnsupported"));
            assert!(!menu.contains_key("menu.item.section.showOlder"));
            keys(&ctx, &mut app, vec![press(Key::Escape, Modifiers::NONE)]);
            keys(&ctx, &mut app, vec![]);
        }
        let online = app.client.state.target(&target).unwrap().entry.state.clone();
        let mut offline = online.clone();
        offline.status = ConnectionStatus::Offline;
        app.client.state.apply_target_state(TargetStateParams { id: target.clone(), state: offline, enabled: true });
        app.client.state.apply_target_state(TargetStateParams { id: target, state: online, enabled: true });
        app.ui.sidebar.collapsed = false;
        keys(&ctx, &mut app, vec![]);
        assert_eq!(calls(), 1, "reconnect does not automatically resend");
        discovery_click(&ctx, &mut app, &fetch, Primary);
        assert_eq!(calls(), 2, "the next connection can be asked explicitly");
    }

    #[test]
    fn discovery_menu_and_aggregate_toggle_independently() {
        let ctx = egui::Context::default();
        let mut app = discovery_scene(&ctx);
        let section = "g|p:devbox/portal-api|m:devbox";
        let eye = format!("sidebar.group.{section}.discovered");
        let external = ThreadKey::new("devbox", "portal-external-0");
        let urgent = ThreadKey::new("devbox", "scratch-active-0");
        let dormant = ThreadKey::new("devbox", "scratch-idle-0");

        assert!(!app.ui.list_order.contains(&external));
        assert!(!app.ui.list_order.contains(&dormant));
        assert!(app.ui.list_order.contains(&urgent));
        assert!(!app.ui.sidebar_discovery.projects_open);
        assert!(!crate::anchors::snapshot(&ctx).contains_key(&eye));
        discovery_click(&ctx, &mut app, &format!("sidebar.group.{section}"), egui::PointerButton::Secondary);
        discovery_click(&ctx, &mut app, "menu.item.section.discovered", egui::PointerButton::Primary);
        assert!(app.ui.list_order.contains(&external));
        assert!(app.ui.sidebar_discovery.revealed_sections.contains("g|p:devbox/portal-api"));
        assert!(!app.ui.sidebar_discovery.projects_open);
        let caption = crate::anchors::snapshot(&ctx)[&format!("{eye}.header")];
        assert_eq!(caption.visual.height(), 24.0);
        assert_eq!(caption.text.unwrap().left(), 44.0);

        let header = discovery_hit(&ctx, &format!("sidebar.group.{section}"));
        click_at(&ctx, &mut app, header.center(), egui::PointerButton::Primary, Modifiers::NONE);
        keys(&ctx, &mut app, vec![]);
        assert!(app.ui.collapsed_groups.contains(section));
        assert!(app.ui.sidebar_discovery.revealed_sections.contains("g|p:devbox/portal-api"));
        assert!(!app.ui.list_order.contains(&external));

        discovery_click(&ctx, &mut app, &format!("sidebar.group.{section}"), egui::PointerButton::Secondary);
        discovery_click(&ctx, &mut app, "menu.item.section.discovered", egui::PointerButton::Primary);
        assert!(!app.ui.collapsed_groups.contains(section));
        assert!(app.ui.list_order.contains(&external));

        discovery_click(&ctx, &mut app, &format!("sidebar.group.{section}"), egui::PointerButton::Secondary);
        discovery_click(&ctx, &mut app, "menu.item.section.discovered", egui::PointerButton::Primary);
        assert!(!app.ui.list_order.contains(&external));
        assert!(!app.ui.sidebar_discovery.revealed_sections.contains("g|p:devbox/portal-api"));
        assert!(app.ui.list_order.contains(&urgent));

        let hit = discovery_hit(&ctx, "sidebar.group.discovered-projects");
        click_at(&ctx, &mut app, hit.center(), egui::PointerButton::Primary, Modifiers::NONE);
        keys(&ctx, &mut app, vec![]);
        assert!(app.ui.sidebar_discovery.projects_open);
        assert!(app.ui.list_order.contains(&dormant));
        assert!(app.ui.list_order.contains(&urgent));
        assert!(!app.ui.list_order.contains(&external));
    }

    #[test]
    fn discovery_commander_defaults_to_the_open_project_and_changes_its_disclosure_only() {
        let ctx = egui::Context::default();
        let mut app = discovery_scene(&ctx);
        let external = ThreadKey::new("devbox", "portal-external-0");
        assert!(!app.ui.list_order.contains(&external));
        keys(&ctx, &mut app, vec![press(Key::Space, CTRL)]);
        keys(&ctx, &mut app, vec![egui::Event::Text("show or hide discovered sessions".into())]);
        keys(&ctx, &mut app, vec![press(Key::Enter, Modifiers::NONE)]);
        assert_eq!(app.ui.commander.as_ref().and_then(|c| c.step), Some((hird_core::commands::Cmd::DiscoveredSessions, hird_core::commands::StepKind::DiscoveredSessions)));
        keys(&ctx, &mut app, vec![press(Key::Enter, Modifiers::NONE)]);
        keys(&ctx, &mut app, vec![]);
        assert!(app.ui.commander.is_none());
        assert!(app.ui.list_order.contains(&external));
        assert_eq!(app.ui.sidebar_discovery.revealed_sections.iter().map(String::as_str).collect::<Vec<_>>(),
            ["g|p:devbox/portal-api"]);
    }

    #[test]
    fn discovery_show_older_requests_the_paused_folder_pages_and_pins_through_the_hub() {
        use hird_core::sidebar_discovery::OlderScope;
        use hird_protocol::methods::names::THREAD_OLDER;
        use hird_protocol::rpc::{ErrorCode, ErrorObject};

        let ctx = egui::Context::default();
        let mut app = discovery_scene(&ctx);
        let hub = app.demo.clone().unwrap();
        let key = ThreadKey::new("devbox", "warehouse-older-fixture");
        let folder = "/work/data/warehouse";
        let scope = OlderScope { target: TargetId::new("devbox"), folder: folder.into() };
        let mut summary = app.client.state.summary(&threads::fix()).unwrap().clone();
        summary.id = key.thread.clone();
        summary.title = "Validate quarterly import".into();
        summary.cwd = folder.into();
        summary.project = None;
        summary.origin_kind = hird_protocol::OriginKind::Interactive;
        hub.queue_older_page(Err(ErrorObject::new(ErrorCode::InternalError, "The session index is temporarily busy.")));
        hub.queue_older_page(Ok(hird_protocol::ThreadOlderResult {
            threads: vec![summary.clone()], cursor: Some("old-next".into()),
        }));
        hub.queue_older_page(Ok(hird_protocol::ThreadOlderResult { threads: vec![summary], cursor: None }));
        let path = "sidebar.group.g|p:devbox/warehouse|m:devbox.older";
        let fetch = format!("{path}.fetch");
        let rpc = || hub.requests().into_iter().filter(|(_, method, _)| method == THREAD_OLDER)
            .map(|(target, _, params)| (target.unwrap().to_string(), params)).collect::<Vec<_>>();

        assert!(rpc().is_empty());
        assert!(!app.client.state.sidebar_older.contains_key(&scope));
        assert!(app.client.state.summary(&key).is_none());
        let click = |app: &mut HirdApp, id: &str| {
            click_at(&ctx, app, discovery_hit(&ctx, id).center(), egui::PointerButton::Primary, Modifiers::NONE);
            app.pump_demo();
            keys(&ctx, app, vec![]);
        };
        assert!(!crate::anchors::snapshot(&ctx).contains_key(&fetch));
        discovery_click(&ctx, &mut app, "sidebar.group.g|p:devbox/warehouse|m:devbox", egui::PointerButton::Secondary);
        assert!(!crate::anchors::snapshot(&ctx).contains_key("menu.item.section.showOlder"));
        keys(&ctx, &mut app, vec![press(Key::Escape, Modifiers::NONE)]);
        discovery_click(&ctx, &mut app, "sidebar.search.group", egui::PointerButton::Primary);
        discovery_click(&ctx, &mut app, "menu.item.group.older", egui::PointerButton::Primary);
        keys(&ctx, &mut app, vec![press(Key::Escape, Modifiers::NONE)]);
        assert!(app.ui.grouping.show_older);
        assert!(rpc().is_empty(), "revealing the controls does not fetch pages");
        sidebar_reveal(&ctx, &mut app, &fetch);
        click(&mut app, &fetch);
        assert_eq!(rpc(), vec![("devbox".into(), serde_json::json!({"folder":"/work/data/warehouse"}))]);
        assert_eq!(app.client.state.sidebar_older[&scope].error.as_ref().map(|error| error.reason.as_str()), Some("The session index is temporarily busy."));
        assert!(crate::anchors::snapshot(&ctx).contains_key(&format!("{path}.status")));
        assert!(app.client.state.sidebar_older[&scope].rows.is_empty());

        click(&mut app, &fetch);
        assert_eq!(app.client.state.sidebar_older[&scope].rows[0].id.as_str(), "warehouse-older-fixture");
        assert!(app.client.state.sidebar_older[&scope].error.is_none());
        assert!(app.client.state.summary(&key).is_none(), "results do not enter the index");
        assert!(app.client.state.find.is_none());
        click(&mut app, &fetch);
        assert_eq!(rpc(), vec![
            ("devbox".into(), serde_json::json!({"folder":"/work/data/warehouse"})),
            ("devbox".into(), serde_json::json!({"folder":"/work/data/warehouse"})),
            ("devbox".into(), serde_json::json!({"folder":"/work/data/warehouse","cursor":"old-next"})),
        ]);
        assert_eq!(app.client.state.sidebar_older[&scope].rows.len(), 1, "a repeated cursor result is deduplicated");
        assert!(app.client.state.sidebar_older[&scope].cursor.is_none());

        for enabled in [false, true] {
            discovery_click(&ctx, &mut app, "sidebar.search.group", egui::PointerButton::Primary);
            discovery_click(&ctx, &mut app, "menu.item.group.older", egui::PointerButton::Primary);
            keys(&ctx, &mut app, vec![press(Key::Escape, Modifiers::NONE)]);
            assert_eq!(app.ui.grouping.show_older, enabled);
            assert_eq!(crate::anchors::snapshot(&ctx).contains_key(&format!("{path}.result.{key}")), enabled);
            assert_eq!(rpc().len(), 3, "toggling the filter preserves loaded pages");
        }
        assert!(!app.client.state.is_pinned(&key));
        click(&mut app, &format!("{path}.result.{key}.pin"));
        assert!(app.client.state.is_pinned(&key));
        assert!(app.ui.list_order.contains(&key));
        let pins = hub.requests().into_iter().filter(|(_, method, p)| {
            method == "hub/view/set" && p.get("pinned").is_some()
        }).map(|(_, _, p)| p).collect::<Vec<_>>();
        assert_eq!(pins, [serde_json::json!({"target":"devbox","threadId":"warehouse-older-fixture","pinned":true})]);
    }

    #[test]
    fn discovery_aggregate_is_keyboard_operable_in_the_minimum_strip() {
        let ctx = egui::Context::default();
        let mut app = discovery_scene(&ctx);
        let frame = |app: &mut HirdApp, events| {
            full_pass(&ctx, app, egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, crate::DESKTOP_SPLIT_FIXTURE_SIZE.into())),
                events, ..Default::default()
            });
        };
        frame(&mut app, vec![]);
        let anchor = "sidebar.group.discovered-projects";
        // Project headers are now fixed 32-unit icon buttons (P482), not variable-height
        // vertical labels. Find the aggregate in the scroll viewport rather than hard-code
        // its old offset; require the entire target to be visible before keyboard activation.
        let hit = (0..=1000).step_by(24).find_map(|offset| {
            crate::ux_side::request_scroll(&ctx, "strip.scroll", offset as f32);
            frame(&mut app, vec![]);
            frame(&mut app, vec![]);
            let list = crate::anchors::regions(&ctx).get("strip-list").copied()?;
            let hit = crate::anchors::snapshot(&ctx).get(anchor)?.hit?;
            (hit.top()>list.top() && hit.bottom()<list.bottom()).then_some(hit)
        }).expect("the discovery aggregate can be scrolled fully into view");
        assert_eq!(hit.width(), 32.0);
        assert!(hit.height() > 32.0);
        assert_eq!(hit.left(), 8.0);
        let hidden = ThreadKey::new("devbox", "scratch-idle-0");
        assert!(!app.ui.sidebar_discovery.projects_open);
        assert!(!crate::commander::sidebar_order(&app).contains(&hidden));
        ctx.memory_mut(|memory| memory.request_focus(egui::Id::unique(anchor)));
        frame(&mut app, vec![press(Key::Space, Modifiers::NONE)]);
        frame(&mut app, vec![]);
        assert!(app.ui.sidebar_discovery.projects_open);
        assert!(crate::commander::sidebar_order(&app).contains(&hidden));
    }

    #[test]
    fn discovery_strip_project_menu_opens_an_older_result_at_the_window_minimum() {
        use egui::{Event, PointerButton};
        let ctx = egui::Context::default();
        let mut app = discovery_scene(&ctx);
        app.ui.grouping.show_older = true;
        keys(&ctx, &mut app, vec![]);
        let hub = app.demo.clone().unwrap();
        let key = ThreadKey::new("devbox", "older-strip-result");
        let mut summary = app.client.state.summary(&threads::fix()).unwrap().clone();
        summary.id = key.thread.clone();
        summary.title = "Older import checklist".into();
        summary.cwd = "/work/portal/api".into();
        summary.origin_kind = hird_protocol::OriginKind::Interactive;
        hub.queue_older_page(Ok(hird_protocol::ThreadOlderResult { threads: vec![summary], cursor: None }));

        let frame = |app: &mut HirdApp, events| {
            full_pass(&ctx, app, egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, crate::DESKTOP_SPLIT_FIXTURE_SIZE.into())),
                events, ..Default::default()
            });
        };
        let click = |app: &mut HirdApp, id: &str, button| {
            let pos = discovery_hit(&ctx, id).center();
            frame(app, vec![Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                frame(app, vec![Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE }]);
            }
            frame(app, vec![]);
        };
        frame(&mut app, vec![]);
        let section = "sidebar.group.g|p:devbox/portal-api|m:devbox";
        assert_eq!(discovery_hit(&ctx, section).width(), 32.0);
        assert_ne!(app.client.state.selected_thread(), Some(&key));
        assert!(!hub.requests().iter().any(|(_, method, _)| method == "thread/older"));
        click(&mut app, section, PointerButton::Secondary);
        click(&mut app, "menu.item.section.showOlder", PointerButton::Primary);
        assert!(app.client.state.summary(&key).is_none());
        let requests = hub.requests();
        let older: Vec<_> = requests.iter().filter(|(_, m, _)| m == "thread/older").collect();
        assert_eq!(older.len(), 1);
        assert_eq!(older[0].0.as_ref().unwrap().as_str(), "devbox");
        assert_eq!(older[0].2, serde_json::json!({"folder":"/work/portal/api"}));

        click(&mut app, "menu.item.section.older.devbox/older-strip-result", PointerButton::Primary);
        assert_eq!(app.client.state.selected_thread(), Some(&key));
        assert!(hub.requests().iter().any(|(target, method, params)| {
            target.as_ref().is_some_and(|target| target.as_str() == "devbox")
                && method == "thread/subscribe" && params["threadId"] == "older-strip-result"
        }));
    }

    #[test]
    fn discovery_dismiss_all_uses_the_hidden_siblings_of_the_displayed_folder() {
        let ctx = egui::Context::default();
        let mut app = discovery_scene(&ctx);
        let hub = app.demo.clone().unwrap();
        let urgent = ThreadKey::new("devbox", "scratch-active-0");
        let sibling = ThreadKey::new("devbox", "scratch-active-1");
        assert!(app.ui.list_order.contains(&urgent));
        assert!(!app.ui.list_order.contains(&sibling));
        assert!(!app.client.state.is_dismissed(&sibling));
        assert!(!hub.requests().iter().any(|(_, method, p)| method == "hub/view/set" && p["dismissed"] == true));

        let header = discovery_hit(&ctx, "sidebar.group.g|t:devbox:/work/integration/experiments|m:devbox");
        click_at(&ctx, &mut app, header.center(), egui::PointerButton::Secondary, Modifiers::NONE);
        keys(&ctx, &mut app, vec![]);
        let dismiss = discovery_hit(&ctx, "menu.item.section.dismissAll");
        click_at(&ctx, &mut app, dismiss.center(), egui::PointerButton::Primary, Modifiers::NONE);
        keys(&ctx, &mut app, vec![]);

        let requests = hub.requests();
        let mut dismissed: Vec<_> = requests.iter()
            .filter(|(_, method, p)| method == "hub/view/set" && p["dismissed"] == true)
            .map(|(_, _, p)| (p["target"].as_str().unwrap(), p["threadId"].as_str().unwrap())).collect();
        dismissed.sort_unstable();
        assert_eq!(dismissed, [
            ("devbox", "scratch-active-0"), ("devbox", "scratch-active-1"),
            ("devbox", "scratch-active-2"), ("devbox", "scratch-active-3"),
            ("devbox", "scratch-active-4"),
        ]);
        assert!(app.client.state.is_dismissed(&sibling));
        assert!(app.ui.list_order.contains(&urgent), "dismissal does not conceal a thread that still needs the user");
    }

    #[test]
    fn discovery_create_project_adopts_one_displayed_folder_after_cancel_sends_nothing() {
        let ctx = egui::Context::default();
        let mut app = discovery_scene(&ctx);
        let hub = app.demo.clone().unwrap();
        let folder = "/work/integration/experiments";
        let header = "sidebar.group.g|t:devbox:/work/integration/experiments|m:devbox";
        let requests = || hub.requests().into_iter().filter(|(_, method, _)| method == "project/create").collect::<Vec<_>>();
        let open = |app: &mut HirdApp| {
            click_at(&ctx, app, discovery_hit(&ctx, header).center(), egui::PointerButton::Secondary, Modifiers::NONE);
            keys(&ctx, app, vec![]);
            let create = discovery_hit(&ctx, "menu.item.section.createProject");
            click_at(&ctx, app, create.center(), egui::PointerButton::Primary, Modifiers::NONE);
            keys(&ctx, app, vec![]);
            let draft = app.ui.create_project.as_ref().unwrap();
            assert_eq!(draft.target.as_str(), "devbox");
            assert_eq!(draft.folder.trim_end_matches('/'), "/work/integration/experiments");
        };
        assert!(requests().is_empty());
        assert!(!app.client.state.projects.iter().any(|project| project.folder == folder));
        open(&mut app);
        keys(&ctx, &mut app, vec![press(Key::Escape, Modifiers::NONE)]);
        keys(&ctx, &mut app, vec![]);
        assert!(app.ui.create_project.is_none());
        assert!(requests().is_empty());
        assert!(!app.client.state.projects.iter().any(|project| project.folder == folder));

        open(&mut app);
        let submit = discovery_hit(&ctx, "dialog.create-project.action.create");
        click_at(&ctx, &mut app, submit.center(), egui::PointerButton::Primary, Modifiers::NONE);
        app.pump_demo();
        keys(&ctx, &mut app, vec![]);
        let created = requests();
        assert_eq!(created.len(), 1);
        assert_eq!(created[0].0.as_ref().unwrap().as_str(), "devbox");
        assert_eq!(created[0].2["folder"].as_str().unwrap().trim_end_matches('/'), "/work/integration/experiments");
        assert_eq!(created[0].2["name"], "experiments");
        assert!(created[0].2["opId"].as_str().is_some_and(|id| !id.is_empty()));
        assert_eq!(app.client.state.projects.iter().filter(|project| project.folder == folder).count(), 1);
        assert!(app.ui.create_project.is_none());
    }

    #[test]
    fn discovery_project_menu_toggles_p428_for_the_displayed_registration() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        app.open(&threads::fix(), None);
        crate::anchors::enable(true);
        keys(&ctx, &mut app, vec![]);
        let hub = app.demo.clone().unwrap();
        let requests = || hub.requests().into_iter()
            .filter(|(_, method, _)| method == "project/setDiscovery").collect::<Vec<_>>();
        let project = "devbox/p1";
        let group_id = hird_core::sidebar::section_of(&app.client.state, app.ui.grouping, &threads::fix()).unwrap();
        let group = &format!("sidebar.group.{group_id}");
        assert_eq!(app.client.state.project(project).unwrap().discovery, Some(true));
        assert!(requests().is_empty());
        for (index, enabled) in [false, true].into_iter().enumerate() {
            assert_eq!(app.client.state.project(project).unwrap().discovery, Some(!enabled));
            click_at(&ctx, &mut app, discovery_hit(&ctx, group).center(), egui::PointerButton::Secondary, Modifiers::NONE);
            keys(&ctx, &mut app, vec![]);
            let action = discovery_hit(&ctx, "menu.item.section.discovery");
            click_at(&ctx, &mut app, action.center(), egui::PointerButton::Primary, Modifiers::NONE);
            app.pump_demo();
            keys(&ctx, &mut app, vec![]);
            assert_eq!(app.client.state.project(project).unwrap().discovery, Some(enabled));
            let sent = requests();
            assert_eq!(sent.len(), index + 1);
            assert_eq!(sent[index].0.as_ref().unwrap().as_str(), "devbox");
            assert_eq!(sent[index].2["projectId"], "p1");
            assert_eq!(sent[index].2["enabled"], enabled);
            assert!(sent[index].2["opId"].as_str().is_some_and(|id| !id.is_empty()));
        }
    }

    #[test]
    fn conversation_hits_follow_titles_in_keyboard_order_and_open_with_enter() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        app.ui.search = "auth".into();
        keys(&ctx, &mut app, vec![]);
        let order = crate::commander::sidebar_order(&app);
        assert_eq!(order, [threads::orchestrator(), threads::search(), threads::billing()]);
        ctx.memory_mut(|m| m.request_focus(egui::Id::unique(("conversation-hit", threads::billing()))));
        keys(&ctx, &mut app, vec![press(Key::Enter, Modifiers::NONE)]);
        assert_eq!(app.client.state.selected_thread(), Some(&threads::billing()));
    }

    #[test]
    fn unresolved_worker_fold_counts_and_reveals_muted_and_archived_rows() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        crate::screenshot::worker_cascade_demo(&mut app, "folded");
        let workers = [threads::users(), threads::billing(), threads::ci()];
        let group = hird_core::sidebar::unresolved_workers_id(Some(&"devbox".into()));
        keys(&ctx, &mut app, vec![]);
        let map = hird_core::attention::AttentionMap::compute(&app.client.state);
        let sections = crate::sidebar::window_sections(&app, &map, app.now());
        let section = sections.iter().find(|section| section.id == group).unwrap();
        assert!(section.collapsed);
        assert_eq!(section.header.as_ref().unwrap().left, "Parent not found on devbox · 3");
        assert!(workers.iter().all(|worker| !app.ui.list_order.contains(worker)));
        let at = app.ui.list_heads.iter().find(|(id, _)| id == &group).unwrap().1.center();
        click_at(&ctx, &mut app, at, egui::PointerButton::Primary, Modifiers::NONE);
        keys(&ctx, &mut app, vec![]);
        assert!(workers.iter().all(|worker| app.ui.list_order.contains(worker)));
        assert!(!app.ui.muted_open && !app.ui.archived_open);

        let mut restored = demo_app(&egui::Context::default());
        crate::screenshot::worker_cascade_demo(&mut restored, "folded");
        let fold_pref = hird_core::prefs::keys::COLLAPSED_GROUPS;
        restored.apply_stored_prefs(&[(fold_pref.into(), app.ui.prefs().value(fold_pref))]);
        let restored_map = hird_core::attention::AttentionMap::compute(&restored.client.state);
        assert!(!crate::sidebar::window_sections(&restored, &restored_map, restored.now())
            .iter().find(|s| s.id == group).unwrap().collapsed);

        let at = app.ui.list_heads.iter().find(|(id, _)| id == &group).unwrap().1.center();
        click_at(&ctx, &mut app, at, egui::PointerButton::Primary, Modifiers::NONE);
        keys(&ctx, &mut app, vec![]);
        assert!(workers.iter().all(|worker| !app.ui.list_order.contains(worker)));
        // Exercise the local filter against the modified worker summaries.
        app.demo = None;
        app.ui.search = "Clean up the CI job".into();
        keys(&ctx, &mut app, vec![]);
        assert_eq!(app.ui.list_order, [threads::ci()]);
    }

    #[test]
    fn needs_you_keyboard_reaches_a_protected_worker_when_its_parent_disconnects() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        crate::screenshot::worker_cascade_demo(&mut app, "protected");
        let worker = threads::index();
        let parent_target = hird_protocol::TargetId::new("devbox");
        for status in [hird_protocol::attach::ConnectionStatus::Offline, hird_protocol::attach::ConnectionStatus::Connected] {
            let target = app.client.state.targets.iter_mut().find(|target| target.entry.id == parent_target).unwrap();
            target.entry.state.status = status;
            target.commands_current = target.connected();
            app.apply(vec![Action::Open(threads::parser())]);
            keys(&ctx, &mut app, vec![]);
            assert_ne!(app.client.state.selected_thread(), Some(&worker));
            assert!(app.ui.list_order.contains(&worker));
            keys(&ctx, &mut app, vec![press(Key::J, CTRL)]);
            assert_eq!(app.client.state.selected_thread(), Some(&worker));
        }
    }

    #[test]
    fn clicking_a_group_header_hides_its_rows_and_keeps_the_chat_open() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        let key = threads::fix();
        app.apply(vec![Action::Open(key.clone())]);
        keys(&ctx, &mut app, vec![]);
        let header = head_of(&app, &key);
        click_at(&ctx, &mut app, header, egui::PointerButton::Primary, Modifiers::NONE);
        keys(&ctx, &mut app, vec![]);
        assert!(!app.ui.list_order.contains(&key));
        assert_eq!(app.client.state.selected_thread(), Some(&key));

        let header = head_of(&app, &key);
        click_at(&ctx, &mut app, header, egui::PointerButton::Primary, Modifiers::NONE);
        keys(&ctx, &mut app, vec![]);
        assert!(app.ui.list_order.contains(&key));
    }

    fn row_drag_scene(ctx: &egui::Context) -> HirdApp {
        let mut app = demo_app(ctx);
        for key in [threads::billing(), threads::search()] {
            app.client.state.threads.get_mut(&key).unwrap().summary.spawned_by = None;
        }
        app.apply(vec![Action::Open(threads::fix())]);
        for _ in 0..3 {
            keys(ctx, &mut app, vec![]);
        }
        app
    }

    #[test]
    fn delayed_row_release_is_a_click_even_after_eguis_drag_timeout() {
        let ctx = egui::Context::default();
        let mut app = row_drag_scene(&ctx);
        let at = row_of(&app, &threads::billing());
        let near = at + egui::vec2(2.0, 1.0);
        let timeout = ctx.options(|o| o.input_options.max_click_duration);
        let start = ctx.input(|i| i.time) + 0.1;
        let frame = |app: &mut HirdApp, elapsed, event| window_frame(&ctx, app, egui::RawInput {
            screen_rect: screen(), time: Some(start + elapsed), events: vec![event], ..Default::default()
        });
        frame(&mut app, 0.0, button(at, true));
        frame(&mut app, timeout + 0.2, egui::Event::PointerMoved(near));
        assert!(app.ui.drag.is_none() && ctx.dragged_id().is_none());
        frame(&mut app, timeout + 0.4, button(near, false));
        assert_eq!(app.client.state.selected_thread(), Some(&threads::billing()));
        assert_eq!(ctx.options(|o| o.input_options.max_click_duration), timeout);
    }

    #[test]
    fn interrupted_row_drag_never_drops_and_the_next_press_clicks() {
        for interruption in [None, Some(egui::Event::PointerGone), Some(egui::Event::WindowFocused(false))] {
            let ctx = egui::Context::default();
            let mut app = row_drag_scene(&ctx);
            let from = row_of(&app, &threads::billing());
            let to = head_of(&app, &threads::fix());
            keys(&ctx, &mut app, vec![button(from, true)]);
            keys(&ctx, &mut app, vec![egui::Event::PointerMoved(to)]);
            assert!(app.ui.drag.is_some());
            if let Some(event) = interruption {
                keys(&ctx, &mut app, vec![event]);
                assert!(app.ui.drag.is_none() && ctx.dragged_id().is_none());
                keys(&ctx, &mut app, vec![button(to, false)]);
            }
            let next = row_of(&app, &threads::search());
            keys(&ctx, &mut app, vec![button(next, true), button(next, false)]);
            assert!(app.ui.drag.is_none() && app.ui.move_dialog.is_none());
            assert_eq!(app.client.state.selected_thread(), Some(&threads::search()));
            assert!(app.demo.as_ref().unwrap().requests().iter().all(|(_, m, _)| m != "thread/move"));
        }
    }

    #[test]
    fn dragging_a_row_onto_another_projects_header_sends_thread_move_with_an_undo() {
        let ctx = egui::Context::default();
        let mut app = row_drag_scene(&ctx);
        let hub = app.demo.clone().unwrap();
        let billing = threads::billing();
        let hird = app.client.state.project_of(&threads::fix()).map(|p| p.wire_id.clone()).expect("hird on devbox");
        // billing-service (Claude: no folder change) onto "hird" on the same machine: moved at
        // once, one `thread/move` with its own operation id, and an Undo in the bar.
        let before = hub.requests().len();
        let (from, to) = (row_of(&app, &billing), head_of(&app, &threads::fix()));
        drag(&ctx, &mut app, from, to);
        let moves: Vec<_> = hub.requests().into_iter().skip(before).filter(|(_, m, _)| m == "thread/move").collect();
        assert_eq!(moves.len(), 1, "{moves:?}");
        let (_, _, params) = &moves[0];
        assert_eq!(params["threadId"], billing.thread.as_str());
        assert_eq!(params["project"], hird.as_str());
        assert!(params["opId"].as_str().is_some_and(|o| !o.is_empty()));
        assert!(app.ui.drag.is_none() && app.ui.move_dialog.is_none(), "no confirmation: the folder does not change");
        app.pump_demo();
        assert_eq!(app.client.state.project_of(&billing).map(|p| p.wire_id.clone()), Some(hird));
        let notice = app.client.move_notice.clone().expect("the bar's notice");
        assert_eq!(notice.text, "Moved “billing-service” to hird");
        // Undo puts it back: the placement is forgotten (it had none).
        crate::anchors::enable(true);
        keys(&ctx, &mut app, vec![]);
        let undo = crate::anchors::snapshot(&ctx)["sidebar.move.undo"].hit.unwrap();
        assert_eq!(undo.height(), hird_core::design::control::HEIGHT);
        click_at(&ctx, &mut app, undo.center(), egui::PointerButton::Primary, Modifiers::NONE);
        let undo: Vec<_> = hub.requests().into_iter().filter(|(_, m, _)| m == "thread/move").collect();
        assert_eq!(undo.len(), 2);
        assert!(undo[1].2.get("project").is_none(), "{:?}", undo[1].2);
        app.pump_demo();
        for _ in 0..2 {
            keys(&ctx, &mut app, vec![]);
        }

        // search-service is on gpu-box: dropping it on devbox's group is refused, nothing sent.
        let n = hub.requests().len();
        let (from, to) = (row_of(&app, &threads::search()), head_of(&app, &threads::fix()));
        drag(&ctx, &mut app, from, to);
        assert!(hub.requests()[n..].iter().all(|(_, m, _)| m != "thread/move"), "another machine: refused");

        // Fix frame decoder (Codex: its folder follows) onto "api" on devbox: asks first.
        let (from, to) = (row_of(&app, &threads::fix()), head_of(&app, &billing));
        drag(&ctx, &mut app, from, to);
        let d = app.ui.move_dialog.clone().expect("the confirmation");
        assert!(d.sentence(&app.client.state).starts_with("The agent will work in /home/dev/api from its next turn"), "{}", d.sentence(&app.client.state));
        assert!(hub.requests()[n..].iter().all(|(_, m, _)| m != "thread/move"), "nothing sent before Move");
        keys(&ctx, &mut app, vec![press(Key::Enter, Modifiers::NONE)]);
        assert!(app.ui.move_dialog.is_none());
        assert_eq!(hub.requests()[n..].iter().filter(|(_, m, _)| m == "thread/move").count(), 1);
        assert!(app.client.move_notice.is_none(), "no Undo when a folder changed");
    }

    #[test]
    fn shift_click_ranges_esc_clears_and_a_plain_click_opens() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        for key in [threads::search(), threads::billing(), threads::users(), threads::index()] {
            app.client.state.threads.get_mut(&key).unwrap().summary.spawned_by = None;
        }
        app.apply(vec![Action::Open(threads::search())]);
        for _ in 0..3 {
            keys(&ctx, &mut app, vec![]);
        }
        // From the open thread down to billing-service, across two groups.
        click_row(&ctx, &mut app, &threads::billing(), egui::PointerButton::Primary, Modifiers::SHIFT);
        assert_eq!(app.ui.list_sel.in_order(&app.ui.list_order), [threads::search(), threads::ci(), threads::billing()]);
        // The bar under the list says so.
        assert!(app.ui.list_focus);
        keys(&ctx, &mut app, vec![press(Key::Escape, Modifiers::NONE)]);
        assert!(app.ui.list_sel.is_empty(), "Esc clears it");
        // Ctrl+A with focus in the list: every listed row.
        keys(&ctx, &mut app, vec![press(Key::A, CTRL)]);
        assert_eq!(app.ui.list_sel.len(), app.ui.list_order.len());
        // A plain click opens the row and clears the selection.
        click_row(&ctx, &mut app, &threads::users(), egui::PointerButton::Primary, Modifiers::NONE);
        assert!(app.ui.list_sel.is_empty());
        assert_eq!(app.client.state.selected_thread(), Some(&threads::users()));
    }

    /// A sidebar row's menu, opened by a right-click at the click point, is driven by the keys
    /// (the shared menu keyboard): it opens on its first row, Down is Rename, Enter opens it; Esc on a
    /// menu closes it without acting.
    #[test]
    fn a_row_menu_opened_by_right_click_runs_rename_from_the_keyboard() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        app.apply(vec![Action::Open(threads::fix())]);
        for _ in 0..3 {
            keys(&ctx, &mut app, vec![]);
        }
        let ci = threads::ci();
        click_row(&ctx, &mut app, &ci, egui::PointerButton::Secondary, Modifiers::NONE);
        assert_eq!(app.ui.menu, Some(Menu::Context(ci.clone())));
        keys(&ctx, &mut app, vec![press(Key::Escape, Modifiers::NONE)]);
        keys(&ctx, &mut app, vec![]);
        assert_eq!(app.ui.menu, None, "Esc closes the menu");
        assert!(app.ui.rename.is_none());
        click_row(&ctx, &mut app, &ci, egui::PointerButton::Secondary, Modifiers::NONE);
        // It opens with the cursor on its first row (Copy thread ID): Down is Rename.
        keys(&ctx, &mut app, vec![press(Key::ArrowDown, Modifiers::NONE)]);
        keys(&ctx, &mut app, vec![press(Key::Enter, Modifiers::NONE)]);
        assert_eq!(app.ui.rename.as_ref().map(|(k, _)| k), Some(&ci), "Rename for CI integration");
    }

    /// P610: with Pinned always visible the Pinned section is a band above the list: scrolling
    /// the list to its end leaves the pinned rows where they were.
    #[test]
    fn pinned_always_visible_keeps_the_pinned_band_while_the_list_scrolls() {
        crate::anchors::enable(true);
        // A short window, so that the demo's list scrolls.
        let short = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 420.0)));
        let rows_at = |ctx: &egui::Context, app: &mut HirdApp, to_end: bool| {
            app.ui.sidebar_to_end = to_end;
            for _ in 0..4 {
                window_frame(ctx, app, egui::RawInput { screen_rect: short, ..Default::default() });
            }
            app.ui.list_rows.clone()
        };
        let pinned = threads::orchestrator();
        for always in [false, true] {
            let ctx = egui::Context::default();
            let mut app = demo_app(&ctx);
            assert!(app.client.state.is_pinned(&pinned), "the demo's orchestrator is pinned");
            app.ui.ordering.pinned_visible = always;
            let top = rows_at(&ctx, &mut app, false);
            let before = top.iter().find(|(k, _)| *k == pinned).map(|(_, r)| *r).expect("the pinned row is drawn");
            let last = top.last().map(|(k, _)| k.clone());
            let end = rows_at(&ctx, &mut app, true);
            assert_ne!(end.last().map(|(k, _)| k.clone()), last, "the list scrolled to another end");
            let after = end.iter().find(|(k, _)| *k == pinned).map(|(_, r)| *r);
            if always {
                assert_eq!(after, Some(before), "the pinned row stays put");
                assert!(end.iter().filter(|(k, _)| *k != pinned).all(|(_, r)| r.top() >= before.bottom()), "the rest scrolls beneath the band");
            } else {
                assert_ne!(after, Some(before), "without it the pinned row scrolls away");
            }
        }
    }

    #[test]
    fn sidebar_hover_settle_action_does_not_open_the_thread() {
        crate::anchors::enable(true);
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        let key = threads::billing();
        app.client.state.threads.get_mut(&key).unwrap().summary.spawned_by = None;
        let opened = threads::fix();
        app.open(&opened, None);
        shell_draw_fixture(&mut app, &ctx);
        if !app.ui.list_rows.iter().any(|(k, _)| k == &key) {
            app.ui.sidebar_to_end = true;
            shell_draw_fixture(&mut app, &ctx);
        }
        let rect = app.ui.list_rows.iter().find(|(k, _)| k == &key).unwrap().1;
        raw(&ctx, &mut app, vec![egui::Event::PointerMoved(rect.center())]);
        shell_draw_fixture(&mut app, &ctx);
        shell_press_anchor(&mut app, &ctx, &format!("sidebar.row.{key}.settle"));
        assert!(app.client.state.is_settled(&key));
        assert_eq!(app.client.state.selected_thread(), Some(&opened));
    }

    #[test]
    fn shell_sidebar_thread_menu_dispatches_each_original_action_for_the_clicked_row() {
        use egui::PointerButton::Secondary;
        crate::anchors::enable(true);
        for item in ["takeOver", "createPr", "move", "pin", "unpin", "mute", "changeMute", "unmute", "archive", "unarchive"] {
            let ctx = egui::Context::default();
            let mut app = demo_app(&ctx);
            let target = match item {
                "takeOver" => threads::handshake(),
                "createPr" => threads::fix(),
                _ => threads::billing(),
            };
            app.client.state.threads.get_mut(&target).unwrap().summary.spawned_by = None;
            app.open(&target, None);
            if item == "createPr" {
                app.client.forge_visible(std::slice::from_ref(&target), app.now());
                app.pump_demo();
            }
            let now = app.now();
            let pref = app.client.state.view.entry(target.clone()).or_default();
            pref.pinned = item == "unpin";
            if item == "unarchive" {
                app.client.state.threads.get_mut(&target).unwrap().summary.archived = true;
                app.ui.archived_open = true;
            }
            if matches!(item, "changeMute" | "unmute") {
                app.client.set_muted(&target, true);
                app.ui.muted_open = true;
                app.pump_demo();
            }
            shell_draw_fixture(&mut app, &ctx);
            assert!(app.ui.menu.is_none());
            for dialog in [app.ui.archive.is_some(), app.ui.move_dialog.is_some(), app.client.state.create_pr.is_some()] {
                assert!(!dialog);
            }
            if !app.ui.list_rows.iter().any(|(key, _)| key == &target) {
                app.ui.sidebar_to_end = true;
                shell_draw_fixture(&mut app, &ctx);
            }
            assert!(app.ui.list_rows.iter().any(|(key, _)| key == &target), "{item} fixture: {target}");
            click_row(&ctx, &mut app, &target, Secondary, Modifiers::NONE);
            assert_eq!(app.ui.menu, Some(Menu::Context(target.clone())), "{item}");
            shell_draw_fixture(&mut app, &ctx);
            let before = app.ui.applied.len();
            shell_press_anchor(&mut app, &ctx, &format!("menu.item.{item}"));
            let actions = &app.ui.applied[before..];
            let got = actions.iter().filter(|a| match (item, a) {
                ("takeOver", Action::TakeOver(k)) | ("createPr", Action::OpenCreatePr(k))
                | ("archive", Action::OpenArchive(k)) => k == &target,
                ("move", Action::OpenMove(keys, None)) => keys == std::slice::from_ref(&target),
                ("pin", Action::SetPinned(k, true)) | ("unpin", Action::SetPinned(k, false))
                | ("mute", Action::OpenMute(k, false)) | ("changeMute", Action::OpenMute(k, true))
                | ("unmute", Action::SetMuted(k, false)) | ("unarchive", Action::Unarchive(k)) => k == &target,
                _ => false,
            }).count();
            assert_eq!(got, 1, "{item} on {target}: {actions:?}");
            if matches!(item, "pin" | "unpin") {
                assert_eq!(app.client.state.view[&target].pinned, item == "pin");
            }
            if item == "unmute" {
                assert!(!app.client.state.is_muted(&target, now));
            }
        }
    }

    #[test]
    fn shell_selection_menu_move_opens_with_both_selected_threads() {
        use egui::PointerButton::{Primary, Secondary};
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        let (a, b) = (threads::ci(), threads::billing());
        app.client.state.threads.get_mut(&b).unwrap().summary.spawned_by = None;
        crate::anchors::enable(true);
        shell_draw_fixture(&mut app, &ctx);
        click_row(&ctx, &mut app, &a, Primary, CTRL);
        click_row(&ctx, &mut app, &b, Primary, CTRL);
        assert!(app.ui.move_dialog.is_none());
        click_row(&ctx, &mut app, &b, Secondary, Modifiers::NONE);
        assert_eq!(app.ui.menu, Some(Menu::Selection(b.clone())));
        shell_draw_fixture(&mut app, &ctx);
        let before = app.ui.applied.len();
        shell_press_anchor(&mut app, &ctx, "menu.item.bulk.move");
        assert!(app.ui.applied[before..].iter().any(|action| match action {
            Action::OpenMove(keys, None) => keys.len() == 2 && keys.contains(&a) && keys.contains(&b),
            _ => false,
        }));
        assert!(app.ui.move_dialog.is_some());
    }

    #[test]
    fn settings_keyboard_records_flags_a_conflict_and_replaces() {
        use hird_core::commands::Cmd;
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        app.apply(vec![Action::SettingsPage(Page::Keyboard)]);
        keys(&ctx, &mut app, vec![]);
        // Recording the Commander's key: Ctrl+K belongs to Search threads.
        app.ui.set.keys.recording = Some(Cmd::Commander);
        keys(&ctx, &mut app, vec![press(Key::K, CTRL)]);
        assert_eq!(app.ui.set.keys.conflict.as_ref().map(|c| c.2), Some(Cmd::SearchThreads));
        assert_eq!(app.ui.bindings.label(Cmd::Commander), "Ctrl+Space", "nothing changes until resolved");
        assert!(app.ui.settings, "the page stays open");
        // Replace.
        let (cmd, chord, _) = app.ui.set.keys.conflict.take().unwrap();
        app.ui.bindings.assign(cmd, chord, true);
        assert_eq!(app.ui.bindings.label(Cmd::Commander), "Ctrl+K");
        assert_eq!(app.ui.bindings.label(Cmd::SearchThreads), "");
        // Esc cancels a recording without leaving Settings.
        app.ui.set.keys.recording = Some(Cmd::Rename);
        keys(&ctx, &mut app, vec![press(Key::Escape, Modifiers::NONE)]);
        assert!(app.ui.set.keys.recording.is_none() && app.ui.settings);
        assert_eq!(app.ui.bindings.label(Cmd::Rename), "F2");
    }

    /// D166 (the owner's report: "the Send button turns into STOP; I can only send again once
    /// I hit Stop"): while a turn runs, Enter queues, Ctrl+Enter sends now, and the strip's ✕
    /// cancels a queued message — each a request to `hirdd`, never a send that is dropped.
    #[test]
    fn while_a_turn_runs_enter_queues_ctrl_enter_sends_now_and_the_strip_cancels() {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        let billing = threads::billing();
        app.apply(vec![Action::Open(billing.clone())]);
        app.pump_demo();
        let hub = app.demo.clone().unwrap();
        hub.play(hird_core::demo::Scene::QueueWhileRunning);
        app.pump_demo();
        assert!(hird_core::queue::running(&app.client.state, &billing));
        app.ui.focus_composer = true;
        for _ in 0..3 {
            keys(&ctx, &mut app, vec![]);
        }
        let starts = |hub: &DemoHub| hub.requests().into_iter().filter(|(_, m, _)| m == "turn/start").map(|(_, _, p)| p).collect::<Vec<_>>();
        // Type and press Enter: queued, the composer clears, the strip shows it third.
        keys(&ctx, &mut app, vec![egui::Event::Text("Bump the crate version too.".into())]);
        keys(&ctx, &mut app, vec![press(Key::Enter, Modifiers::NONE)]);
        let sent = starts(&hub);
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert_eq!(sent[0]["delivery"], "queue");
        app.pump_demo();
        keys(&ctx, &mut app, vec![]);
        assert!(app.client.state.drafts.get(&billing).is_none_or(|d| d.text.is_empty()), "the composer clears");
        let strip: Vec<String> = hird_core::queue::strip(&app.client.state, &billing).into_iter().map(|r| r.preview).collect();
        assert_eq!(strip.last().map(String::as_str), Some("Bump the crate version too."), "{strip:?}");
        assert_eq!(strip.len(), 3);
        // Ctrl+Enter sends now (this thread cannot steer: it interrupts).
        keys(&ctx, &mut app, vec![egui::Event::Text("Use the shared retry helper.".into())]);
        keys(&ctx, &mut app, vec![press(Key::Enter, CTRL)]);
        let sent = starts(&hub);
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[1]["delivery"], "now");
        app.pump_demo();
        for _ in 0..2 {
            keys(&ctx, &mut app, vec![]);
        }
        // The strip's ✕ on the first queued message: turn/queueCancel for it.
        let first = app.client.state.transcripts[&billing].queued[0].queue_id.clone();
        let cancel = ctx.read_response(crate::composer::strip_button_id("cancel", &first)).expect("the strip shows its ✕");
        click_at(&ctx, &mut app, cancel.rect.center(), egui::PointerButton::Primary, Modifiers::NONE);
        let cancels: Vec<_> = hub.requests().into_iter().filter(|(_, m, _)| m == "turn/queueCancel").map(|(_, _, p)| p).collect();
        assert_eq!(cancels.len(), 1, "{cancels:?}");
        assert_eq!(cancels[0]["queueId"], first.as_str());
        app.pump_demo();
        assert!(app.client.state.transcripts[&billing].queued.iter().all(|q| q.queue_id != first));
    }
}
