//! Shared labels, actions and display data for the side pane and terminal panel.
//! The controllers retain tab, worktree, document and terminal state.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

use serde::{Deserialize, Serialize};
use hird_protocol::{FsTreeEntryKind, FsTreeResult, GitFileStatus, PreviewPort};

use crate::design::{icon, pane, row, space};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TabId {
    Chat,
    Tab(u64),
}

impl TabId {
    pub fn anchor(self, strip: TabScope) -> String {
        let strip = strip.anchor();
        match self {
            Self::Chat => format!("{strip}.tab.chat"),
            Self::Tab(id) => format!("{strip}.tab.{id}"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TabScope {
    Pane,
    Terminal,
}

pub const SPLIT_NEEDS_ROOM: &str = "Widen the window to show both columns";

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserDemoPage {
    pub background: [u8; 3],
    pub header_fill: [u8; 3],
    pub ink: [u8; 3],
    pub rule_ink: [u8; 3],
    pub header_height: f32,
    pub rule_inset: f32,
    pub rule_y: f32,
    pub rule_width: f32,
    pub text: [BrowserDemoText; 5],
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserDemoText {
    pub label: &'static str,
    pub left: f32,
    pub center_y: f32,
    pub size: f32,
    pub bold: bool,
}

pub const BROWSER_DEMO_TITLE: &str = "Project documentation";

/// Screenshot fixture for the browser's loaded page.
pub const BROWSER_DEMO_PAGE: BrowserDemoPage = BrowserDemoPage {
    background: [0xFC, 0xFC, 0xFD],
    header_fill: [0xEE, 0xF1, 0xF5],
    ink: [0x27, 0x33, 0x45],
    rule_ink: [0xD5, 0xDA, 0xE0],
    header_height: 38.0,
    rule_inset: 22.0,
    rule_y: 146.0,
    rule_width: 1.0,
    text: [
        BrowserDemoText { label: BROWSER_DEMO_TITLE, left: 16.0, center_y: 19.0, size: 12.0, bold: false },
        BrowserDemoText { label: "Authentication", left: 22.0, center_y: 86.0, size: 20.0, bold: true },
        BrowserDemoText { label: "Development environment", left: 22.0, center_y: 117.0, size: 11.0, bold: false },
        BrowserDemoText { label: "Getting started", left: 22.0, center_y: 180.0, size: 15.0, bold: false },
        BrowserDemoText { label: "Run the project and open the local preview.", left: 22.0, center_y: 208.0, size: 11.0, bold: false },
    ],
};

impl TabScope {
    pub const fn anchor(self) -> &'static str {
        match self {
            Self::Pane => "pane",
            Self::Terminal => "terminal.panel",
        }
    }

    pub fn scroll_anchor(self) -> String {
        format!("{}.tabs.scroll", self.anchor())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TabGlyph {
    Provider(Option<String>),
    Browser,
    Loading,
    Folder,
    File,
    Diff(GitFileStatus),
    Terminal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TabView {
    pub id: TabId,
    pub title: String,
    pub tooltip: String,
    pub glyph: TabGlyph,
    pub agent: Option<String>,
    pub unseen: bool,
    pub bell: bool,
    pub renamable: bool,
}

impl TabView {
    pub fn closable(&self) -> bool {
        self.id != TabId::Chat
    }

    /// Width of a selected tab, given the measured width of its title in the selected font.
    pub fn natural_width(&self, title_width: f32) -> f32 {
        let trailing = if self.closable() { row::ICON_HIT + space::S } else { row::PAD_X };
        row::PAD_X + row::SLOT + row::GAP + title_width + trailing
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TabStripView {
    pub scope: TabScope,
    pub tabs: Vec<TabView>,
    pub active: TabId,
}

/// The selected tab gets its natural width first. A minimum-size share may overflow the
/// viewport, in which case the renderer scrolls the strip.
pub fn tab_widths(room: f32, count: usize, active: Option<(usize, f32)>) -> Vec<f32> {
    let active = active.filter(|(i, _)| *i < count).map(|(i, w)| (i, w.clamp(pane::TAB_MIN, pane::TAB_MAX)));
    let rest = count - usize::from(active.is_some());
    let remaining = room - active.map_or(0., |(_, w)| w);
    let share = (remaining / rest.max(1) as f32).clamp(pane::TAB_MIN, pane::TAB_MAX);
    let mut widths = vec![share; count];
    if let Some((i, w)) = active {
        widths[i] = w;
    }
    widths
}

#[cfg(test)]
#[test]
fn pane_tab_widths_reserve_the_active_title_before_sharing_space() {
    for (natural, selected) in [(170., 170.), (240., pane::TAB_MAX)] {
        let widths = tab_widths(470., 4, Some((1, natural)));
        assert_eq!(widths, [pane::TAB_MIN, selected, pane::TAB_MIN, pane::TAB_MIN]);
        assert!(widths.iter().sum::<f32>() > 470.);
    }
    assert_eq!(tab_widths(620., 4, Some((1, 170.))), [150., 170., 150., 150.]);
    assert_eq!(tab_widths(800., 4, Some((1, 90.))), [pane::TAB_MAX, pane::TAB_MIN, pane::TAB_MAX, pane::TAB_MAX]);
}

pub const NEW_TAB: &str = "New tab";
pub const CHAT: &str = "Chat";
pub const CONVERSATION: &str = "Conversation";
pub const CLOSE_TAB: &str = "Close tab";
pub const PANE_TAB_CLOSE: &str = "pane.tab.close";
pub const CLOSE_TAB_HELP: &str = "Close tab (middle-click)";
pub const RENAME_TAB: &str = "Rename";
pub const TERMINAL: &str = "Terminal";
pub const CLOSE_TERMINAL: &str = "Close terminal";
pub const NEW_TERMINAL_WITH_SHELL: &str = "New terminal with shell";
pub const LOADING_SHELLS: &str = "Loading shells…";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Tool {
    NewTab,
    FullScreen,
    RestoreSplit,
    NewTerminal,
    CloseTerminalPanel,
    MaximiseTerminalPanel,
    RestoreTerminalPanel,
    Back,
    Forward,
    ReloadPage,
    StopPage,
    OpenExternal,
    Inspect,
    BrowserMore,
    DismissBrowserError,
    ShowIgnored,
    HideIgnored,
    RefreshTree,
    CollapseTree,
    ReloadDocument,
    NextChange,
    PreviousChange,
    TerminalSearch,
    TerminalSearchPrevious,
    TerminalSearchNext,
    TerminalSearchClose,
    TerminalClear,
    TerminalRestart,
}

impl Tool {
    pub fn shortcut(self) -> Option<String> {
        match self {
            Self::Inspect => crate::keys::Chord::parse(INSPECT_BINDING).map(|c| c.to_string()),
            _ => None,
        }
    }

    pub const fn view(self) -> (&'static str, &'static str, char) {
        match self {
            Self::NewTab => ("pane.add", NEW_TAB, icon::ADD),
            Self::FullScreen => ("pane.fullscreen", "Full screen", icon::SCREEN_FULL),
            Self::RestoreSplit => ("pane.fullscreen", "Restore", icon::SCREEN_NORMAL),
            Self::NewTerminal => ("terminal.panel.add", "New terminal", icon::ADD),
            Self::CloseTerminalPanel => ("terminal.panel.hide", "Close panel", icon::CLOSE),
            Self::MaximiseTerminalPanel => (
                "terminal.panel.maximise",
                "Maximise panel",
                icon::SCREEN_FULL,
            ),
            Self::RestoreTerminalPanel => (
                "terminal.panel.maximise",
                "Restore panel",
                icon::SCREEN_NORMAL,
            ),
            Self::Back => ("pane.browser.back", "Back (Alt+Left)", icon::BACK),
            Self::Forward => ("pane.browser.forward", "Forward (Alt+Right)", icon::FORWARD),
            Self::ReloadPage => ("pane.browser.reload", "Reload (F5)", icon::REFRESH),
            Self::StopPage => ("pane.browser.stop", "Stop", icon::STOP),
            Self::OpenExternal => (
                "pane.browser.external",
                "Open in browser",
                icon::OPEN_EXTERNAL,
            ),
            Self::Inspect => ("pane.browser.inspect", "Inspect", icon::CODE),
            Self::BrowserMore => ("pane.browser.more", "More browser actions", icon::MORE),
            Self::DismissBrowserError => ("pane.browser.error.dismiss", "Dismiss", icon::CLOSE),
            Self::ShowIgnored => ("pane.files.ignored", "Show ignored files", icon::EYE),
            Self::HideIgnored => ("pane.files.ignored", "Hide ignored files", icon::EYE_CLOSED),
            Self::RefreshTree => ("pane.files.refresh", "Refresh (F5)", icon::REFRESH),
            Self::CollapseTree => (
                "pane.files.collapse.all",
                "Collapse all",
                icon::COLLAPSE_ALL,
            ),
            Self::ReloadDocument => ("pane.document.reload", "Reload (F5)", icon::REFRESH),
            Self::NextChange => ("pane.diff.next", "Next change (F7)", icon::DOWN),
            Self::PreviousChange => ("pane.diff.previous", "Previous change (Shift+F7)", icon::UP),
            Self::TerminalSearch => (
                "terminal.search.open",
                "Search (Ctrl+Shift+F)",
                icon::SEARCH,
            ),
            Self::TerminalSearchPrevious => {
                ("terminal.search.previous", "Older match (Enter)", icon::UP)
            }
            Self::TerminalSearchNext => (
                "terminal.search.next",
                "Newer match (Shift+Enter)",
                icon::DOWN,
            ),
            Self::TerminalSearchClose => {
                ("terminal.search.close", "Close search (Esc)", icon::CLOSE)
            }
            Self::TerminalClear => ("terminal.clear", "Clear", icon::CLEAR),
            Self::TerminalRestart => ("terminal.restart", "Restart", icon::REFRESH),
        }
    }
}

pub const SWITCH_BROWSER_PC: &str = "Switch the browser to this PC first";
pub const FILES_UNAVAILABLE: &str = "The target is offline or does not offer its files";
pub const OPEN_THREAD_FIRST: &str = "Open a thread first";
pub const INSPECT_BINDING: &str = "F12";
pub const BROWSER_ADDRESS: &str = "Address";
pub const BROWSER_ADDRESS_ANCHOR: &str = "pane.browser.address";
pub const BROWSER_LEADING_TOOLS: [Tool; 3] = [Tool::Back, Tool::Forward, Tool::ReloadPage];
pub const BROWSER_TRAILING_TOOLS: [Tool; 2] = [Tool::OpenExternal, Tool::Inspect];

pub fn browser_toolbar_focus_order() -> impl Iterator<Item = &'static str> {
    BROWSER_LEADING_TOOLS.into_iter().map(|tool| tool.view().0)
        .chain(std::iter::once(BROWSER_ADDRESS_ANCHOR))
        .chain(BROWSER_TRAILING_TOOLS.into_iter().map(|tool| tool.view().0))
        .chain(std::iter::once(Tool::BrowserMore.view().0))
        .chain(HtmlPermissions::TOGGLES.into_iter().map(HtmlPermission::anchor))
}
/// Permissions explicitly granted by the user to one isolated HTML snapshot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HtmlPermissions {
    pub javascript: bool,
    pub network: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HtmlPermission {
    Javascript,
    Network,
}

impl HtmlPermission {
    pub const fn anchor(self) -> &'static str {
        match self {
            Self::Javascript => "pane.browser.html.javascript",
            Self::Network => "pane.browser.html.network",
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HtmlToggle {
    pub id: &'static str,
    pub action: &'static str,
    pub label: &'static str,
    pub hint: &'static str,
    pub enabled: bool,
}

impl HtmlPermissions {
    pub const TOGGLES: [HtmlPermission; 2] = [HtmlPermission::Javascript, HtmlPermission::Network];

    /// Returns whether the permissions changed, so duplicate UI commands leave the page alone.
    pub fn set(&mut self, permission: HtmlPermission, enabled: bool) -> bool {
        let state = match permission {
            HtmlPermission::Javascript => &mut self.javascript,
            HtmlPermission::Network => &mut self.network,
        };
        std::mem::replace(state, enabled) != enabled
    }

    pub fn toggle(self, permission: HtmlPermission) -> HtmlToggle {
        let (action, label, hint, enabled) = match permission {
            HtmlPermission::Javascript => (
                "javascript", "JavaScript", "Run scripts in this HTML tab", self.javascript,
            ),
            HtmlPermission::Network => (
                "network", "Network", "Load remote resources in this HTML tab", self.network,
            ),
        };
        HtmlToggle { id: permission.anchor(), action, label, hint, enabled }
    }
}

#[cfg(test)]
#[test]
fn html_permission_descriptors_report_independent_grants() {
    let mut permissions = HtmlPermissions::default();
    let [javascript, network] = HtmlPermissions::TOGGLES;
    let controls = HtmlPermissions::TOGGLES.map(|permission| permissions.toggle(permission));
    assert!(browser_toolbar_focus_order().collect::<Vec<_>>().ends_with(&[javascript.anchor(), network.anchor()]));
    assert_eq!(controls.each_ref().map(|toggle| (toggle.label, toggle.enabled)),
        [("JavaScript", false), ("Network", false)]);
    for (permission, control) in HtmlPermissions::TOGGLES.into_iter().zip(controls) {
        assert_eq!(serde_json::from_value::<HtmlPermission>(serde_json::json!(control.action)).unwrap(), permission);
        assert!(!control.hint.is_empty());
    }
    assert!(permissions.set(javascript, true));
    assert!(!permissions.set(javascript, true));
    assert!(permissions.toggle(javascript).enabled);
    assert!(!permissions.toggle(network).enabled);
    assert!(permissions.set(network, true));
    assert!(permissions.set(javascript, false));
    assert!(!permissions.toggle(javascript).enabled);
    assert!(permissions.toggle(network).enabled);
}

pub const ADDRESS_PROMPT: &str = "Enter a URL or a port";
pub const BROWSER_TOOLS_MIN_WIDTH: f32 = 5.0 * (row::ICON_HIT + space::XS) + pane::ADDRESS_MIN;
pub const START_SERVER: &str = "Start your dev server — it shows up here.";
pub const LOADING: &str = "Loading…";
pub const LOADING_FILES: &str = "Loading files…";
pub const NO_FILES: &str = "No files to show.";
pub const TREE_LIMIT: &str = "Listing limited to 5,000 entries per folder.";
pub const COPY: &str = "Copy";
pub const ADD_TO_COMPOSER: &str = "Add to composer";
pub const DOCUMENT_MENU: &str = "pane.document";
pub const DOCUMENT_SELECTION_REQUIRED: &str = "Select text in the document first.";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DocumentAction {
    Copy,
    AddToComposer,
}

impl DocumentAction {
    pub const MENU: [Self; 2] = [Self::Copy, Self::AddToComposer];

    pub const fn view(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Copy => ("pane.document.copy", COPY, "Ctrl+C"),
            Self::AddToComposer => ("pane.document.add", ADD_TO_COMPOSER, "Ctrl+Shift+A"),
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffMode {
    pub label: &'static str,
    pub anchor: &'static str,
    pub side_by_side: bool,
}

pub const DIFF_MODES: [DiffMode; 2] = [
    DiffMode { label: "Unified", anchor: "pane.diff.layout.unified", side_by_side: false },
    DiffMode { label: "Side by side", anchor: "pane.diff.layout.side-by-side", side_by_side: true },
];
pub const SEARCH_TERMINAL: &str = "Search";
pub const NO_TERMINAL_RESULTS: &str = "No results";
pub const TERMINAL_ENDED: &str = "This terminal has ended.";

pub fn servers_title(machine: &str) -> String {
    format!("Servers on {machine}")
}

pub fn no_servers(machine: &str) -> String {
    format!("No servers are listening on {machine}.")
}

pub fn listener_url(port: &PreviewPort) -> String {
    let host = match port.host.as_str() {
        "::" | "::1" => "[::1]",
        "0.0.0.0" | "127.0.0.1" => "localhost",
        host => host,
    };
    format!("http://{host}:{}/", port.port)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerView {
    pub title: String,
    pub detail: String,
    pub url: String,
}

impl ServerView {
    pub fn anchor(&self) -> String {
        format!("pane.browser.server.{}", self.title)
    }

    pub fn accessible_label(&self) -> String {
        if self.detail.is_empty() { self.title.clone() } else { format!("{} · {}", self.title, self.detail) }
    }

    pub fn new(port: &PreviewPort, root: Option<&str>) -> Self {
        let url = listener_url(port);
        let title = url
            .trim_start_matches("http://")
            .trim_end_matches('/')
            .to_owned();
        let cwd = port.cwd.as_deref().map(|cwd| {
            match root.filter(|root| crate::projects::contains(root, cwd)) {
                Some(root) => {
                    let rest = cwd[root.len().min(cwd.len())..].trim_start_matches(['/', '\\']);
                    if rest.is_empty() {
                        "project root"
                    } else {
                        rest
                    }
                }
                None => cwd,
            }
        });
        let detail = [port.command.as_deref(), cwd]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");
        Self { title, detail, url }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TreeRow {
    pub path: String,
    pub parent: String,
    pub name: String,
    pub depth: usize,
    pub kind: FsTreeEntryKind,
    pub expanded: bool,
    pub expandable: bool,
    pub ignored: bool,
    pub git: Option<GitFileStatus>,
    pub descendants_changed: bool,
}

impl TreeRow {
    pub fn is_folder(&self) -> bool {
        self.kind == FsTreeEntryKind::Dir
    }

    pub fn anchor(&self) -> String {
        format!("pane.files.row.{}", self.path)
    }
}

pub fn worktree_rows(
    folders: &HashMap<String, FsTreeResult>,
    expanded: &HashSet<String>,
    show_ignored: bool,
) -> Vec<TreeRow> {
    fn add(
        rows: &mut Vec<TreeRow>,
        folders: &HashMap<String, FsTreeResult>,
        expanded: &HashSet<String>,
        show_ignored: bool,
        dir: &str,
        depth: usize,
    ) {
        let Some(folder) = folders.get(dir) else {
            return;
        };
        for entry in folder.entries.iter().filter(|e| show_ignored || !e.ignored) {
            let path = if dir.is_empty() {
                entry.name.clone()
            } else {
                format!("{dir}/{}", entry.name)
            };
            let expandable = entry.kind == FsTreeEntryKind::Dir
                && folders.get(&path).is_none_or(|f| {
                    f.truncated || f.entries.iter().any(|e| show_ignored || !e.ignored)
                });
            let open = expandable && expanded.contains(&path);
            rows.push(TreeRow {
                path: path.clone(),
                parent: dir.to_owned(),
                name: entry.name.clone(),
                depth,
                kind: entry.kind.clone(),
                expanded: open,
                expandable,
                ignored: entry.ignored,
                git: entry.git.clone(),
                descendants_changed: entry.changed,
            });
            if open {
                add(rows, folders, expanded, show_ignored, &path, depth + 1);
            }
        }
    }

    let mut rows = Vec::new();
    add(&mut rows, folders, expanded, show_ignored, "", 0);
    rows
}

pub fn git_mark_tooltip(status: &GitFileStatus) -> String {
    let state = match status {
        GitFileStatus::Modified => "Modified",
        GitFileStatus::Added => "Added",
        GitFileStatus::Deleted => "Deleted",
        GitFileStatus::Renamed => "Renamed",
        GitFileStatus::Untracked => "Untracked",
        GitFileStatus::Conflict => "Conflict",
        _ => "Changed",
    };
    format!("{state}\nShow the diff")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DiffKind {
    Context,
    Added,
    Removed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffCell<'a> {
    /// Zero-based line in the source document.
    pub line: usize,
    pub kind: DiffKind,
    /// Byte ranges in this line only.
    pub words: Cow<'a, [Range<usize>]>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffFoldId {
    pub old_start: usize,
    pub new_start: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffFold {
    pub id: DiffFoldId,
    pub count: usize,
    pub expanded: bool,
}

impl DiffFold {
    pub fn label(self) -> String {
        let action = if self.expanded { "Hide" } else { "Show" };
        let noun = if self.count == 1 { "line" } else { "lines" };
        format!("{action} {} unchanged {noun}", self.count)
    }

    pub fn anchor(self) -> String {
        format!("pane.diff.fold.{}.{}", self.id.old_start, self.id.new_start)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DiffRowView {
    Line {
        old: Option<usize>,
        new: Option<usize>,
    },
    Fold(DiffFold),
}

pub fn line_number_digits(lines: usize) -> u32 {
    lines.max(1).ilog10() + 1
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum DocumentInk {
    Text,
    Muted,
    Added,
    Modified,
    Deleted,
    Link,
}

pub fn document_ink(scope: &str) -> DocumentInk {
    match scope {
        "comment" | "punctuation" => DocumentInk::Muted,
        "string" | "attribute" => DocumentInk::Added,
        "keyword" | "heading" | "type" => DocumentInk::Modified,
        "constant" | "number" => DocumentInk::Deleted,
        "function" | "link" | "tag" => DocumentInk::Link,
        _ => DocumentInk::Text,
    }
}

pub fn diff_change_count(current: Option<usize>, total: usize) -> String {
    format!("{} of {total}", current.map_or(0, |i| i + 1))
}

pub fn terminal_match_count(count: usize) -> String {
    format!("{count} here")
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PaneChoice {
    Browser,
    Files,
    Terminal(Option<hird_protocol::TerminalShell>),
    Host(hird_protocol::attach::BrowserDevice),
    /// A new tab in this paired profile of the user's own browser on the thread's machine (P638).
    TargetBrowser(String),
    /// The thread stops using the browser on its machine (its tabs there close).
    TargetBrowserStop,
    /// Settings → Browsers, to pair a profile.
    TargetBrowserPair,
}

/// The browser on the thread's machine, for the + menu (P638).
#[derive(Clone, Debug, Default)]
pub struct TargetPane {
    /// The machine's name.
    pub machine: String,
    /// Its paired profiles.
    pub profiles: Vec<crate::target_browser::PairedProfile>,
    /// The pairing the thread uses.
    pub using: Option<String>,
    /// Agents' calls go to a profile there without a choice (P746): offer the device's browser.
    pub serves_agents: bool,
}

/// Words of the browser on the target.
pub const TARGET_BROWSER_STOP: &str = "Use this device's browser instead";
pub const TARGET_BROWSER_PAIR: &str = "Pair a browser profile…";
pub const TARGET_BROWSER_NOT_RUNNING: &str = "Not running on the machine";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum AddPaneRow {
    Heading { id: String, label: String },
    Item { id: String, label: String, choice: PaneChoice, reason: Option<String> },
}

impl AddPaneRow {
    fn item(id: &str, label: &str, choice: PaneChoice, reason: Option<String>) -> Self {
        Self::Item { id: id.to_owned(), label: label.to_owned(), choice, reason }
    }

    fn heading(id: &str, label: &str) -> Self {
        Self::Heading { id: id.to_owned(), label: label.to_owned() }
    }
}

pub fn add_pane_rows(
    browser: Option<String>,
    files: Option<String>,
    terminal: Option<String>,
    host: Option<&hird_protocol::attach::BrowserHostState>,
    shells: &[hird_protocol::TerminalShell],
    target: Option<&TargetPane>,
) -> Vec<AddPaneRow> {
    use hird_protocol::attach::BrowserDevice;
    let mut rows = vec![AddPaneRow::item("pane.tab.browser", "Browser", PaneChoice::Browser, browser)];
    if let Some(host) = host && let Some(device) = host.device {
        let label = match device {
            BrowserDevice::Pc => "Browser on PC",
            BrowserDevice::Phone => "Browser on phone",
        };
        rows.push(AddPaneRow::heading("host", label));
        let switch = if host.here && host.phone_available {
            Some(("Use phone for browser", BrowserDevice::Phone))
        } else if !host.here && host.pc_available {
            Some(("Use this PC for browser", BrowserDevice::Pc))
        } else {
            None
        };
        if let Some((label, device)) = switch {
            rows.push(AddPaneRow::item("pane.browser.host", label, PaneChoice::Host(device), None));
        }
    }
    if let Some(t) = target {
        rows.push(AddPaneRow::heading("target-browser", &format!("Browsers on {}", t.machine)));
        for (i, p) in t.profiles.iter().enumerate() {
            let reason = (!p.connected && !p.can_open).then(|| TARGET_BROWSER_NOT_RUNNING.to_owned());
            rows.push(AddPaneRow::item(&format!("pane.tab.target.{i}"), &p.label, PaneChoice::TargetBrowser(p.pairing.clone()), reason));
        }
        if t.using.is_some() || t.serves_agents {
            rows.push(AddPaneRow::item("pane.tab.target.stop", TARGET_BROWSER_STOP, PaneChoice::TargetBrowserStop, None));
        }
        rows.push(AddPaneRow::item("pane.tab.target.pair", TARGET_BROWSER_PAIR, PaneChoice::TargetBrowserPair, None));
    }
    rows.push(AddPaneRow::item("pane.tab.files", "Files", PaneChoice::Files, files));
    let available = terminal.is_none();
    rows.push(AddPaneRow::item("pane.tab.terminal", TERMINAL, PaneChoice::Terminal(None), terminal));
    if available && shells.len() > 1 {
        rows.push(AddPaneRow::heading("shells", NEW_TERMINAL_WITH_SHELL));
        for (i, shell) in shells.iter().enumerate() {
            rows.push(AddPaneRow::item(
                &format!("pane.tab.terminal.shell.{i}"),
                &shell_label(shell, i == 0),
                PaneChoice::Terminal(Some(shell.clone())),
                None,
            ));
        }
    }
    rows
}

pub fn shell_label(shell: &hird_protocol::TerminalShell, default: bool) -> String {
    if default { format!("{} (default)", shell.name) } else { shell.name.clone() }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TerminalStatus {
    Exited(i32),
    Failed(String),
    Reconnecting,
}

impl TerminalStatus {
    pub fn label(&self) -> String {
        match self {
            Self::Exited(code) => format!("Process exited with code {code}"),
            Self::Failed(error) => format!("The terminal could not start: {error}"),
            Self::Reconnecting => "Reconnecting… the shell keeps running on the machine".to_owned(),
        }
    }
}

pub fn terminal_location(shell: &str, folder: &str) -> String {
    format!("{shell} · {folder}")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TerminalAction {
    Copy,
    Paste,
    AddToComposer,
    SearchFor,
    SelectAll,
    Clear,
    Search,
    Restart,
}

impl TerminalAction {
    pub const fn menu(self) -> (&'static str, &'static str, Option<&'static str>) {
        match self {
            Self::Copy => ("terminal.copy", COPY, Some("Ctrl+Shift+C")),
            Self::Paste => ("terminal.paste", "Paste", Some("Ctrl+Shift+V")),
            Self::AddToComposer => ("terminal.add", ADD_TO_COMPOSER, None),
            Self::SearchFor => ("terminal.search.selection", "Search for this", None),
            Self::SelectAll => ("terminal.select.all", "Select all", None),
            Self::Clear => ("terminal.clear", "Clear", None),
            Self::Search => ("terminal.search.open", SEARCH_TERMINAL, Some("Ctrl+Shift+F")),
            Self::Restart => ("terminal.restart", "Restart", None),
        }
    }
}

pub fn terminal_menu(has_selection: bool, ended: bool) -> Vec<TerminalAction> {
    use TerminalAction as A;
    let mut actions = if has_selection { vec![A::Copy, A::AddToComposer, A::SearchFor] } else { vec![A::Paste] };
    actions.extend([A::SelectAll, A::Search, A::Clear]);
    if ended {
        actions.push(A::Restart);
    }
    actions
}

pub fn terminal_tooltip(title: &str, shell: &str, cwd: &str, status: Option<&TerminalStatus>) -> String {
    let mut label = format!("{title}\n{shell} in {cwd}");
    if let Some(status) = status {
        use std::fmt::Write;
        let _ = write!(label, "\n{}", status.label());
    }
    label
}


#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TerminalTabChoice {
    Rename,
    New(hird_protocol::TerminalShell),
    Close,
}

pub fn terminal_tab_rows(shells: Option<&[hird_protocol::TerminalShell]>) -> Vec<TerminalTabRow> {
    let mut rows = vec![TerminalTabRow::Choice {
        id: "terminal.tab.rename".to_owned(), label: RENAME_TAB.to_owned(), choice: TerminalTabChoice::Rename, detail: Some("F2".to_owned()),
    }];
    if let Some(shells) = shells {
        rows.push(TerminalTabRow::Heading { label: NEW_TERMINAL_WITH_SHELL.to_owned() });
        if shells.is_empty() {
            rows.push(TerminalTabRow::Heading { label: LOADING_SHELLS.to_owned() });
        }
        for (i, shell) in shells.iter().enumerate() {
            rows.push(TerminalTabRow::Choice {
                id: format!("terminal.panel.new.shell.{i}"),
                label: shell_label(shell, i == 0),
                choice: TerminalTabChoice::New(shell.clone()),
                detail: None,
            });
        }
    }
    rows.push(TerminalTabRow::Choice {
        id: "terminal.tab.close".to_owned(),
        label: if shells.is_some() { CLOSE_TERMINAL } else { CLOSE_TAB }.to_owned(),
        choice: TerminalTabChoice::Close,
        detail: None,
    });
    rows
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum TerminalTabRow {
    Heading { label: String },
    Choice { id: String, label: String, choice: TerminalTabChoice, detail: Option<String> },
}
