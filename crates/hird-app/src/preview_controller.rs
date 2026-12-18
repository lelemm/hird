//! Thread-local window state and asynchronous hub operations shared by the renderers.
use std::collections::HashMap;
use std::time::{Duration, Instant};

use serde_json::json;
use url::Url;
use hird_core::{ThreadKey, client::Client, pane_view::{HtmlPermission, HtmlPermissions}};
use hird_protocol::{PreviewPort, PreviewPortsResult, attach, rpc::RpcId};

use crate::file_pane::{Document, FileRequest, FileTree, TabKind, Work};
use std::sync::Arc;

const PORT_INTERVAL: Duration = Duration::from_secs(5);
const ARTIFACT_URL: &str = "https://artifact.invalid/document";

struct ArtifactSnapshot {
    path: std::path::PathBuf,
    name: String,
    html: Option<HtmlPermissions>,
}

#[derive(Default)]
pub(crate) struct BrowserTab {
    pub(crate) id: u64,
    pub(crate) kind: TabKind,
    /// A responsive presentation of an existing bottom-panel session.
    panel_session: bool,
    pub(crate) document: Option<Arc<Document>>,
    pub(crate) markdown: Option<crate::artifacts::MarkdownDocument>,
    pub(crate) markdown_raw: bool,
    pub(crate) markdown_selection: crate::seltext::TextSel,
    pub(crate) file_line_jump: Option<usize>,
    pub(crate) work: Option<Work>,
    pub(crate) generation: u64,
    pub(crate) url: String,
    pub(crate) title: String,
    pub(crate) loading: bool,
    pub(crate) back: bool,
    pub(crate) forward: bool,
    pub(crate) error: Option<String>,
    /// Provider kind of the agent acting on this tab, only while it acts; renderers draw its
    /// harness logo beside the title (docs/11-preview.md#the-browser-area).
    pub(crate) agent: Option<String>,
    snapshot: Option<ArtifactSnapshot>,
    #[cfg(feature = "preview")]
    pub(crate) snapshot_scroll: Option<[f64; 2]>,
    /// For an external host (Android): a navigation serial, raised by every load or history
    /// step the host must carry out, and which history step it is (`None`: load `url`).
    pub(crate) nav: u64,
    pub(crate) history: Option<String>,
    /// Set once per renderer handle, only after the hub supplies a target proxy.
    socks: Option<u16>,
    started: bool,
    #[cfg(feature = "preview")]
    retry_at: Option<Instant>,
    #[cfg(feature = "preview")]
    pub(crate) retry_delay: Option<Duration>,
    #[cfg(feature = "preview")]
    started_at: Option<Instant>,
}

impl BrowserTab {
    pub(crate) fn html_permissions(&self) -> Option<HtmlPermissions> {
        self.snapshot.as_ref()?.html
    }

    pub(crate) fn html_snapshot(&self) -> Option<(&std::path::Path, HtmlPermissions)> {
        let snapshot = self.snapshot.as_ref()?;
        Some((&snapshot.path, snapshot.html?))
    }

    pub(crate) fn artifact_name(&self) -> Option<&str> {
        let snapshot = self.snapshot.as_ref()?;
        let page = self.url.split('#').next().unwrap_or_default();
        matches!(page, ARTIFACT_URL | "about:blank" | "").then_some(snapshot.name.as_str())
    }

    pub(crate) fn display_address(&self) -> &str {
        self.artifact_name().unwrap_or(self.url.as_str())
    }

    /// Whether a renderer has taken the engine handle for this tab.
    #[cfg(feature = "preview")]
    pub(crate) fn started(&self) -> bool {
        self.started
    }
}

pub(crate) struct BrowserArea {
    pub(crate) tabs: Vec<BrowserTab>,
    pub(crate) active: u64,
    pub(crate) ratio: f32,
    pub(crate) full_screen: bool,
    /// The window cannot fit both minimum-width columns. The saved split remains intact.
    pub(crate) fitted_tabs: bool,
    pub(crate) one_view: bool,
    last_pane: Option<u64>,
    /// In full screen, the pinned **Chat** tab is shown instead of `active`, which stays the
    /// last non-chat tab for Restore (docs/12-files.md#tab-strip). False outside full screen.
    pub(crate) chat: bool,
    /// The transcript (item count, last item revision) as last seen while the chat was on
    /// screen, for the Chat tab's attention mark.
    chat_seen: Option<(usize, u64)>,
    pub(crate) tree: FileTree,
    pub(crate) ports: Vec<PreviewPort>,
    pub(crate) ports_error: Option<String>,
    /// Set by the first `preview/ports` reply (a result or an error): until then the New tab
    /// page shows a spinner instead of "No servers".
    pub(crate) ports_discovered: bool,
    pub(crate) epoch: u64,
    next_poll: Instant,
    polling: bool,
}

impl BrowserArea {
    pub(crate) fn tabs_full_screen(&self) -> bool {
        self.full_screen || self.fitted_tabs
    }

    pub(crate) fn fit_tabs(&mut self, fitted: bool) {
        if self.fitted_tabs != fitted && !self.full_screen {
            self.chat = fitted;
        }
        self.fitted_tabs = fitted;
    }
}

impl Default for BrowserArea {
    fn default() -> Self {
        Self {
            tabs: vec![],
            active: 0,
            ratio: 0.5,
            full_screen: false,
            fitted_tabs: false,
            one_view: false,
            last_pane: None,
            chat: false,
            chat_seen: None,
            tree: FileTree::default(),
            ports: vec![],
            ports_error: None,
            ports_discovered: false,
            epoch: 0,
            next_poll: Instant::now(),
            polling: false,
        }
    }
}

pub(crate) enum Pending {
    /// A `hub/preview/tunnel` for a connection of the external host's proxy.
    Tunnel(u64, u64),
    File(FileRequest),
    Proxy(ThreadKey, u64),
    External(ThreadKey, u64, Url),
    Ports(ThreadKey, u64),
}

pub(crate) struct ExternalConfirmation {
    pub(crate) serial: u64,
    thread: ThreadKey,
    tab: u64,
    pub(crate) url: Url,
}

/// A link waiting for its profile (P747).
#[derive(Clone, Debug)]
pub(crate) struct PendingLink {
    pub key: ThreadKey,
    pub pairing: String,
    pub url: String,
    pub since: Instant,
}

/// How long a link waits for its profile to connect (a profile HIRD starts connects in 1–3 s).
pub(crate) const LINK_WAIT: Duration = Duration::from_secs(30);

#[derive(Default)]
pub(crate) struct Browsers {
    pub(crate) closed_btw: Vec<String>,
    /// Target-browser tabs the user closed here, for `hirdd` to close (P638).
    pub(crate) closed_target: Vec<(ThreadKey, String)>,
    /// Links the user chose to open in a paired profile (P747): sent once the thread uses that
    /// profile and it is connected, or given up after [`LINK_WAIT`].
    pub(crate) pending_links: Vec<PendingLink>,
    pub(crate) areas: HashMap<ThreadKey, BrowserArea>,
    pub(crate) notice: Option<String>,
    pub(crate) external_confirmation: Option<ExternalConfirmation>,
    next_confirmation: u64,
    #[cfg(feature = "preview")]
    probe: Option<std::sync::mpsc::Receiver<Result<(), String>>>,
    #[cfg(feature = "preview")]
    checked: bool,
    #[cfg(all(any(windows, target_os = "linux"), feature = "preview"))]
    runtime_error: Option<String>,
    pub(crate) host_error: Option<String>,
    /// The engine's own startup check failed (P746): unlike `host_error`, which a tab's error
    /// also sets, this means the window cannot open a browser at all.
    pub(crate) engine_error: Option<String>,
    pub(crate) side_by_side: bool,
    pub(crate) file_wake: Option<Arc<dyn Fn() + Send + Sync>>,
    pub(crate) pending: HashMap<RpcId, Pending>,
    /// Terminal sessions: side-pane Terminal tabs and the panel under the composer.
    pub(crate) terms: crate::terminal::Terminals,
    tab_switch: Option<(ThreadKey, usize)>,
    pub(crate) one_view: bool,
    panel_tab_ids: HashMap<u64, u64>,
    next: u64,
    #[cfg(feature = "preview")]
    host: hird_preview::BrowserHost,
    /// The embedder's own browser host (Android, P380), when it has one.
    pub(crate) external: Option<crate::external_host::Host>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ViewFocus {
    #[default]
    Conversation,
    Pane,
    TerminalPanel(u64),
}

pub(crate) fn address(input: &str) -> Result<Url, String> {
    let s = input.trim();
    let number = s.strip_prefix(':').unwrap_or(s);
    let s = if !number.is_empty() && number.bytes().all(|c| c.is_ascii_digit()) {
        let port = number
            .parse::<u16>()
            .ok()
            .filter(|p| *p > 0)
            .ok_or("Invalid port")?;
        format!("http://localhost:{port}/")
    } else if s.contains("://") {
        s.to_owned()
    } else {
        format!("http://{s}")
    };
    let url = Url::parse(&s).map_err(|e| e.to_string())?;
    if url.scheme() == "file" {
        return Err("Enter an HTTP or HTTPS address. For generated HTML, open its file card or create one with present_artifact.".into());
    }
    if !matches!(url.scheme(), "http" | "https")
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err("Enter an HTTP or HTTPS address".into());
    }
    Ok(url)
}

fn target_local(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Domain(name)) => {
            let name = name.trim_end_matches('.');
            name == "localhost" || name.ends_with(".localhost")
        }
        Some(url::Host::Ipv4(ip)) => ip.is_loopback() || ip.is_unspecified() || ip.is_link_local(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback() || ip.is_unspecified() || ip.is_unicast_link_local()
            || ip.to_ipv4_mapped().is_some_and(|ip| ip.is_loopback() || ip.is_unspecified() || ip.is_link_local()),
        None => false,
    }
}

fn chat_fingerprint(t: &hird_core::transcript::Transcript) -> (usize, u64) {
    let n = t.items().len();
    (n, n.checked_sub(1).map_or(0, |i| t.item_rev(i)))
}

pub(crate) fn supported(client: &Client, key: &ThreadKey) -> bool {
    client.state.target(&key.target).is_some_and(|t| {
        t.connected()
            && t.entry
                .state
                .daemon
                .as_ref()
                .is_some_and(|d| d.port_forward)
    })
}

/// The external-link confirmation of a dashboard page has no browser tab (docs/19).
pub(crate) const DASHBOARD_TAB: u64 = u64::MAX;

impl Browsers {
    /// Opens the dashboard renderer (docs/19) in this window's browser host.
    #[cfg(feature = "preview")]
    pub(crate) fn open_dashboard(&mut self) -> hird_preview::Tab {
        self.host.open_dashboard(|| {})
    }

    /// Why no dashboard page can open in this window, if it cannot.
    #[cfg(feature = "preview")]
    pub(crate) fn dashboard_reason(&self) -> Option<String> {
        if let Some(e) = &self.engine_error {
            return Some(e.clone());
        }
        (!self.checked).then(|| "Checking the browser host…".into())
    }

    /// A Markdown link in a dashboard asks **Open in your browser?** first, like an isolated
    /// HTML tab.
    #[cfg_attr(not(feature = "preview"), allow(dead_code))]
    pub(crate) fn request_dashboard_link(&mut self, key: &ThreadKey, input: &str) {
        let Ok(url) = Url::parse(input) else { return };
        if self.external_confirmation.is_some() || !matches!(url.scheme(), "http" | "https") || url.host().is_none() {
            return;
        }
        self.next_confirmation += 1;
        self.external_confirmation = Some(ExternalConfirmation { serial: self.next_confirmation, thread: key.clone(), tab: DASHBOARD_TAB, url });
    }

    #[cfg(all(any(windows, target_os = "linux"), feature = "preview"))]
    pub(crate) fn runtime_reason(&self) -> Option<&str> {
        self.runtime_error.as_deref().or_else(|| (!self.checked).then_some("Checking the browser host…"))
    }

    pub(crate) fn poll_runtime(&mut self) -> bool {
        #[cfg(feature = "preview")]
        if let Some(result) = self.probe.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.host_error = result.err();
            self.engine_error.clone_from(&self.host_error);
            #[cfg(any(windows, target_os = "linux"))]
            { self.runtime_error.clone_from(&self.host_error); }
            self.checked = true;
            self.probe = None;
            return true;
        }
        false
    }

    pub(crate) fn check_runtime(&mut self, wake: impl FnOnce() + Send + 'static) {
        #[cfg(feature = "preview")]
        if !self.checked && self.probe.is_none() {
            let (tx, rx) = std::sync::mpsc::channel();
            self.probe = Some(rx);
            std::thread::spawn(move || {
                let _ = tx.send(hird_preview::runtime_available());
                wake();
            });
        }
        #[cfg(not(feature = "preview"))]
        let _ = wake;
    }

    pub(crate) fn reason(&self, client: &Client, key: Option<&ThreadKey>) -> Option<String> {
        if self.external.is_some() {
            let Some(key) = key else { return Some("Open a thread first".into()) };
            return (!supported(client, key)).then(|| "The target is offline or lacks port forwarding".into());
        }
        if !cfg!(feature = "preview") {
            return Some("This build has no browser host".into());
        }
        if let Some(e) = &self.host_error {
            return Some(e.clone());
        }
        #[cfg(feature = "preview")]
        if !self.checked {
            return Some("Checking browser host…".into());
        }
        let Some(key) = key else {
            return Some("Open a thread first".into());
        };
        (!supported(client, key)).then(|| "The target is offline or lacks port forwarding".into())
    }

    pub(crate) fn new_tab(&mut self, client: &Client, key: &ThreadKey) -> Result<u64, String> {
        if let Some(reason) = self.reason(client, Some(key)) {
            return Err(reason);
        }
        Ok(self.insert(key))
    }

    pub(crate) fn insert(&mut self, key: &ThreadKey) -> u64 {
        self.next += 1;
        let area = self.areas.entry(key.clone()).or_default();
        if area.tabs.is_empty() {
            area.epoch = self.next;
        }
        area.tabs.push(BrowserTab {
            id: self.next,
            ..Default::default()
        });
        area.active = self.next;
        area.last_pane = Some(self.next);
        area.chat = false;
        if self.one_view {
            area.one_view = true;
            area.fitted_tabs = true;
        }
        self.next
    }

    /// Reuse the tab strip on small windows. Panel tabs are presentations of the same
    /// terminal sessions, and dropping a presentation has no terminal side effects.
    pub(crate) fn fit_window(&mut self, key: &ThreadKey, one_view: bool, previous: ViewFocus) {
        self.one_view = one_view;
        self.panel_tab_ids.retain(|session, _| self.terms.get(*session).is_some());
        let panel = self.terms.panel(key).filter(|panel| one_view && panel.open);
        let tabs: Vec<_> = panel.into_iter().flat_map(|panel| &panel.tabs).copied()
            .filter(|session| !self.terms.closing.contains(session)).collect();
        if tabs.is_empty() && !self.areas.contains_key(key) {
            return;
        }
        let area = self.areas.entry(key.clone()).or_default();
        let was_one_view = area.one_view;
        let old_active = area.active;
        area.tabs.retain(|tab| !tab.panel_session || matches!(tab.kind, TabKind::Terminal(session) if tabs.contains(&session)));
        for session in tabs {
            let id = *self.panel_tab_ids.entry(session).or_insert_with(|| {
                self.next += 1;
                self.next
            });
            if area.tabs.iter().all(|tab| tab.id != id) {
                area.tabs.push(BrowserTab { id, kind: TabKind::Terminal(session), panel_session: true, ..Default::default() });
            }
        }
        let active = |id| area.tabs.iter().any(|tab| tab.id == id);
        if !active(old_active) {
            area.active = area.last_pane.filter(|id| active(*id)).or_else(|| area.tabs.first().map(|tab| tab.id)).unwrap_or(0);
            if was_one_view {
                area.chat = true;
            }
        }
        area.one_view = one_view;
        if !one_view {
            if was_one_view {
                area.fit_tabs(false);
            }
        } else {
            let to_panel = self.terms.focus.and_then(|sid| self.panel_tab_ids.get(&sid).copied())
                .filter(|id| active(*id));
            let match_view = match previous {
                ViewFocus::TerminalPanel(session) => self.panel_tab_ids.get(&session).copied().filter(|id| active(*id)),
                ViewFocus::Pane => area.tabs.iter().find(|tab| tab.id == old_active && !tab.panel_session)
                    .map(|tab| tab.id).or_else(|| area.last_pane.filter(|id| active(*id))),
                ViewFocus::Conversation => None,
            };
            if let Some(id) = to_panel.or_else(|| (!was_one_view && !area.full_screen).then_some(match_view).flatten()) {
                area.active = id;
                area.chat = false;
            } else if !was_one_view && !area.full_screen {
                area.chat = true;
            }
            area.fitted_tabs = true;
        }
        if area.tabs.is_empty() {
            self.areas.remove(key);
        }
    }

    /// **+ → Terminal** in the side pane: a Terminal tab with a new session (the default shell
    /// unless one of `terminal/shells` is given).
    pub(crate) fn open_terminal(&mut self, client: &Client, key: &ThreadKey, shell: Option<hird_protocol::TerminalShell>) -> Result<u64, String> {
        let session = self.terms.create(client, key, shell)?;
        Ok(self.terminal_tab(key, session))
    }

    /// **Toggle terminal panel** for a thread. The panel lives in the chat column, so when a
    /// non-Chat tab fills the window the Chat tab is shown with it.
    pub(crate) fn toggle_terminal_panel(&mut self, client: &Client, key: &ThreadKey) -> Result<bool, String> {
        let open = self.terms.toggle_panel(client, key)?;
        if open {
            self.show_chat_for_panel(key);
        }
        Ok(open)
    }

    /// **New terminal** in the panel (opening it), with a shell or the default.
    pub(crate) fn new_panel_terminal(&mut self, client: &Client, key: &ThreadKey, shell: Option<hird_protocol::TerminalShell>) -> Result<u64, String> {
        let id = self.terms.panel_new(client, key, shell)?;
        self.show_chat_for_panel(key);
        Ok(id)
    }

    fn show_chat_for_panel(&mut self, key: &ThreadKey) {
        if self.areas.get(key).is_some_and(|a| a.tabs_full_screen() && !a.chat) {
            self.select_chat(key);
        }
    }

    /// A side-pane tab showing an existing session.
    pub(crate) fn terminal_tab(&mut self, key: &ThreadKey, session: u64) -> u64 {
        let id = self.insert(key);
        let tab = self.tab_mut(key, id).expect("tab just inserted");
        tab.kind = TabKind::Terminal(session);
        id
    }

    /// Replacing the link to the same hub invalidates local hosts and tunnels. Target tabs
    /// belong to hirdd. Keep their ids and selection until the fresh thread snapshot arrives.
    #[cfg(any(feature = "hub", test))]
    pub(crate) fn reattach(&mut self) {
        let areas = std::mem::take(&mut self.areas);
        let next = self.next;
        self.reset();
        self.next = next;
        for (key, mut area) in areas {
            area.tabs.retain(|tab| matches!(tab.kind, TabKind::TargetBrowser(_)));
            let Some(first) = area.tabs.first() else { continue };
            let active = if area.tabs.iter().any(|t| t.id == area.active) { area.active } else { first.id };
            self.areas.insert(key, BrowserArea {
                tabs: area.tabs, active, last_pane: Some(active), ratio: area.ratio, full_screen: area.full_screen,
                fitted_tabs: area.fitted_tabs, one_view: area.one_view, chat: area.chat, epoch: area.epoch,
                ..Default::default()
            });
        }
    }

    /// Mirror a thread's tabs in the browser on its target (P638) into its area: one tab per
    /// `hirdd` tab, titled from it. A new-tab placeholder becomes the first tab that appears;
    /// other new tabs (an agent's) are added without changing the user's view. Tabs gone there
    /// go here too; when the thread stops using the target, its placeholders go as well.
    pub(crate) fn sync_target(&mut self, key: &ThreadKey, state: Option<&hird_protocol::TargetBrowserThreadState>) {
        // No snapshot yet (reattaching or waiting for `use`) says nothing about closed tabs.
        let Some(state) = state else { return };
        let using = state.pairing.is_some();
        let remote = &state.tabs;
        let known = |area: &BrowserArea| area.tabs.iter().any(|t| matches!(t.kind, TabKind::TargetBrowser(_)));
        if remote.is_empty() && !self.areas.get(key).is_some_and(known) {
            return;
        }
        // Gone there, or a placeholder of a thread that stopped using the target.
        let gone: Vec<u64> = self.areas.get(key).map(|area| area.tabs.iter().filter(|t| match &t.kind {
            TabKind::TargetBrowser(name) if name.is_empty() => !using,
            TabKind::TargetBrowser(name) => !remote.iter().any(|r| &r.tab == name),
            _ => false,
        }).map(|t| t.id).collect()).unwrap_or_default();
        for id in gone {
            self.close(key, id);
        }
        // Closed there already: nothing to ask `hirdd`.
        self.closed_target.retain(|(k, name)| k != key || remote.iter().any(|r| &r.tab == name));
        for r in remote {
            let here = self.areas.get(key).and_then(|a| a.tabs.iter().find(|t| t.kind == TabKind::TargetBrowser(r.tab.clone())).map(|t| t.id));
            let id = match here {
                Some(id) => id,
                None => {
                    let placeholder = self.areas.get(key).and_then(|a| a.tabs.iter().find(|t| t.kind == TabKind::TargetBrowser(String::new())).map(|t| t.id));
                    match placeholder {
                        Some(id) => id,
                        None => {
                            let active = self.areas.get(key).filter(|a| !a.tabs.is_empty()).map(|a| (a.active, a.last_pane, a.chat));
                            let id = self.insert(key);
                            if let Some((active, last_pane, chat)) = active {
                                let area = self.areas.get_mut(key).expect("area just used");
                                area.active = active;
                                area.last_pane = last_pane;
                                area.chat = chat;
                            }
                            id
                        }
                    }
                }
            };
            if let Some(tab) = self.tab_mut(key, id) {
                tab.kind = TabKind::TargetBrowser(r.tab.clone());
                tab.title = r.title.clone();
                tab.url = r.url.clone();
                tab.loading = r.loading;
            }
        }
    }

    /// A new tab in the thread's browser on its target: a placeholder until the user enters an
    /// address (P638).
    pub(crate) fn target_new_tab(&mut self, key: &ThreadKey) -> u64 {
        if let Some(id) = self.areas.get(key).and_then(|a| a.tabs.iter().find(|t| t.kind == TabKind::TargetBrowser(String::new())).map(|t| t.id)) {
            if let Some(area) = self.areas.get_mut(key) {
                area.active = id;
                area.chat = false;
            }
            return id;
        }
        let id = self.insert(key);
        if let Some(tab) = self.tab_mut(key, id) {
            tab.kind = TabKind::TargetBrowser(String::new());
        }
        id
    }

    /// An agent's tab: added after the thread's tabs without changing the active tab (the
    /// user's view), except that a thread's first tab opens its browser area.
    pub(crate) fn open_background(&mut self, client: &mut Client, key: &ThreadKey, input: &str) -> Result<u64, String> {
        if let Some(reason) = self.reason(client, Some(key)) {
            return Err(reason);
        }
        address(input)?;
        let active = self.areas.get(key).filter(|a| !a.tabs.is_empty()).map(|a| (a.active, a.last_pane, a.chat));
        let id = self.insert(key);
        if let Some((active, last_pane, chat)) = active {
            let area = self.areas.get_mut(key).expect("area just used");
            area.active = active;
            area.last_pane = last_pane;
            area.chat = chat;
        }
        if let Err(e) = self.navigate(client, key, id, input) {
            self.close(key, id);
            return Err(e);
        }
        Ok(id)
    }

    /// Demo screenshots: no port or tree requests for this area for an hour.
    pub(crate) fn hold_requests(&mut self, client: &Client, key: &ThreadKey) {
        let turn = client.state.transcripts.get(key).and_then(|t| t.last_completed_turn.clone());
        if let Some(area) = self.areas.get_mut(key) {
            area.next_poll = Instant::now() + Duration::from_secs(3600);
            area.ports_discovered = true;
            area.tree.hold(turn);
        }
    }

    pub(crate) fn tab(&self, key: &ThreadKey, id: u64) -> Option<&BrowserTab> {
        self.areas.get(key)?.tabs.iter().find(|t| t.id == id)
    }

    pub(crate) fn tab_mut(&mut self, key: &ThreadKey, id: u64) -> Option<&mut BrowserTab> {
        self.areas
            .get_mut(key)?
            .tabs
            .iter_mut()
            .find(|t| t.id == id)
    }

    /// Full screen on or off. Opening it keeps the tab that was active; Restore goes back to
    /// the split with the last non-chat tab on the right.
    pub(crate) fn set_full_screen(&mut self, key: &ThreadKey, on: bool) {
        self.finish_tab_switch(key, false);
        if let Some(area) = self.areas.get_mut(key) {
            area.full_screen = on;
            area.chat = !on && area.fitted_tabs;
        }
    }

    /// Show a pane tab (leaving the Chat tab in full screen).
    pub(crate) fn select(&mut self, key: &ThreadKey, id: u64) {
        self.finish_tab_switch(key, false);
        if let Some(area) = self.areas.get_mut(key)
            && area.tabs.iter().any(|t| t.id == id)
        {
            area.active = id;
            if let Some(tab) = area.tabs.iter().find(|tab| tab.id == id) {
                if tab.panel_session && let TabKind::Terminal(session) = tab.kind {
                    self.terms.panel_select(key, session);
                }
                if !tab.panel_session {
                    area.last_pane = Some(id);
                }
            }
            area.chat = false;
        }
    }

    /// Show the pinned Chat tab; only in full screen (in the split the chat is always shown).
    pub(crate) fn select_chat(&mut self, key: &ThreadKey) {
        self.finish_tab_switch(key, false);
        if let Some(area) = self.areas.get_mut(key).filter(|a| a.tabs_full_screen()) {
            area.chat = true;
        }
    }

    pub(crate) fn can_switch_tabs(&self, key: &ThreadKey) -> bool {
        self.areas.get(key).is_some_and(|a| a.tabs_full_screen() && !a.tabs.is_empty())
    }

    pub(crate) fn cycle_tab(&mut self, key: &ThreadKey) -> bool {
        let Some(area) = self.areas.get(key).filter(|a| a.tabs_full_screen() && !a.tabs.is_empty()) else { return false };
        let current = self.switch_tab_index(key).unwrap_or_else(|| {
            if area.chat { 0 } else { area.tabs.iter().position(|tab| tab.id == area.active).map_or(0, |i| i + 1) }
        });
        self.tab_switch = Some((key.clone(), (current + 1) % (area.tabs.len() + 1)));
        true
    }

    pub(crate) fn switch_tab_index(&self, key: &ThreadKey) -> Option<usize> {
        self.tab_switch.as_ref().filter(|(thread, _)| thread == key).map(|(_, index)| *index)
    }

    pub(crate) fn retain_tab_switch(&mut self, key: Option<&ThreadKey>) {
        if self.tab_switch.as_ref().is_some_and(|(thread, _)| Some(thread) != key || !self.can_switch_tabs(thread)) {
            self.tab_switch = None;
        }
    }

    pub(crate) fn finish_tab_switch(&mut self, key: &ThreadKey, activate: bool) {
        let Some(index) = self.switch_tab_index(key) else { return };
        self.tab_switch = None;
        if activate && self.can_switch_tabs(key) {
            if index == 0 {
                self.select_chat(key);
            } else if let Some(tab) = self.areas[key].tabs.get(index - 1) {
                self.select(key, tab.id);
            }
        }
    }

    /// Whether the thread's chat is on screen: no pane, the split, or the Chat tab.
    pub(crate) fn chat_visible(&self, key: &ThreadKey) -> bool {
        self.areas.get(key).is_none_or(|a| !a.tabs_full_screen() || a.chat)
    }

    /// The Chat tab's attention mark: while another tab is shown in full screen, the thread
    /// runs (an agent acting), needs the user, or has new transcript items since the chat was
    /// last on screen.
    pub(crate) fn chat_marked(&self, client: &Client, map: &hird_core::attention::AttentionMap, key: &ThreadKey) -> bool {
        if self.chat_visible(key) {
            return false;
        }
        let transcript = client.state.transcripts.get(key);
        map.of(key).is_some()
            || transcript.is_some_and(|t| t.active_turn.is_some())
            || self.areas.get(key).and_then(|a| a.chat_seen) != transcript.map(chat_fingerprint)
    }

    pub(crate) fn close(&mut self, key: &ThreadKey, id: u64) {
        self.finish_tab_switch(key, false);
        let Some(area) = self.areas.get_mut(key) else {
            return;
        };
        let Some(index) = area.tabs.iter().position(|t| t.id == id) else {
            return;
        };
        if let TabKind::Terminal(session) = area.tabs[index].kind {
            self.terms.closing.push(session);
        }
        if let TabKind::Btw(id)=&area.tabs[index].kind {self.closed_btw.push(id.clone());}
        if let TabKind::TargetBrowser(name) = &area.tabs[index].kind && !name.is_empty() {
            self.closed_target.push((key.clone(), name.clone()));
        }
        area.tabs.remove(index);
        if area.tabs.is_empty() {
            self.areas.remove(key);
        } else if area.active == id {
            area.active = area.tabs[index.min(area.tabs.len() - 1)].id;
        }
    }

    pub(crate) fn open_markdown(&mut self, key: &ThreadKey, name: String, source: crate::artifacts::MarkdownDocument) -> u64 {
        let id = self.insert(key);
        let tab = self.tab_mut(key, id).expect("new tab");
        tab.kind = TabKind::Markdown;
        tab.title = name;
        tab.markdown = Some(source);
        id
    }

    /// Open only a snapshot prepared by the host; normal navigation still validates user input.
    pub(crate) fn artifact(&mut self, client: &mut Client, key: &ThreadKey, file: &std::path::Path, name: String) -> Result<(), String> {
        let html = file.extension().and_then(|ext| ext.to_str())
            .filter(|ext| matches!(*ext, "html" | "htm"))
            .map(|_| HtmlPermissions::default());
        let id = if let Some(host) = &self.external {
            if html.is_none() || !host.isolated_html {
                return Err("This WebView cannot open an isolated HTML snapshot.".into());
            }
            self.insert(key)
        } else {
            if client.browser_host(key).is_some_and(|host| !host.here) {
                return Err("Open the HTML document with the system file viewer".into());
            }
            self.new_tab(client, key)?
        };
        client.track_browser_host(key);
        let url = Url::parse(ARTIFACT_URL).expect("static document URL");
        self.tab_mut(key, id).expect("new tab").snapshot = Some(ArtifactSnapshot {
            path: file.to_owned(), name, html,
        });
        self.load_url(client, key, id, url)
    }

    /// UI command for the active tab. Agent tools never enter this path.
    pub(crate) fn set_html_permission(
        &mut self, key: &ThreadKey, id: u64, permission: HtmlPermission, enabled: bool,
    ) -> bool {
        let Some(area) = self.areas.get_mut(key).filter(|area| !area.chat && area.active == id) else {
            return false;
        };
        let Some(tab) = area.tabs.iter_mut().find(|tab| tab.id == id) else { return false };
        let Some(permissions) = tab.snapshot.as_mut().and_then(|snapshot| snapshot.html.as_mut()) else {
            return false;
        };
        if !permissions.set(permission, enabled) { return false }
        if self.external.is_some() {
            tab.nav += 1;
            tab.history = None;
            tab.loading = true;
            tab.error = None;
        }
        if tab.started || tab.socks.is_some() {
            tab.started = false;
            tab.loading = true;
            tab.error = None;
            tab.back = false;
            tab.forward = false;
        }
        true
    }

    pub(crate) fn navigate(
        &mut self,
        client: &mut Client,
        key: &ThreadKey,
        id: u64,
        input: &str,
    ) -> Result<(), String> {
        if !supported(client, key) {
            return Err("Target port forwarding unavailable".into());
        }
        if self.tab(key, id).is_some_and(|tab| tab.html_permissions().is_some()) {
            return Err("This HTML tab is confined to its document".into());
        }
        let url = address(input)?;
        if client.browser_host(key).is_some_and(|host| !host.here) {
            return Err("Switch the browser to this device first".into());
        }
        client.track_browser_host(key);
        self.load_url(client, key, id, url)
    }

    fn load_url(&mut self, client: &mut Client, key: &ThreadKey, id: u64, url: Url) -> Result<(), String> {
        let external = self.external.is_some();
        let tab = self.tab_mut(key, id).ok_or("Tab closed")?;
        tab.url = url.to_string();
        tab.error = None;
        if external {
            // The host loads it through the controller's own proxy (`external_host`).
            tab.nav += 1;
            tab.history = None;
            tab.loading = true;
            return Ok(());
        }
        if !tab.started
            && tab.socks.is_none()
            && !self
                .pending
                .values()
                .any(|v| matches!(v, Pending::Proxy(k,i) if k==key && *i==id))
        {
            let rpc =
                client.preview_request(attach::names::PREVIEW_PROXY, json!({"target":key.target}));
            self.pending.insert(rpc, Pending::Proxy(key.clone(), id));
        }
        Ok(())
    }

    #[cfg(feature = "preview")]
    pub(crate) fn open_ready(
        &mut self,
        key: &ThreadKey,
        id: u64,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Option<hird_preview::Tab> {
        let tab = self.tab_mut(key, id)?;
        let now = Instant::now();
        if tab.started || tab.retry_at.is_some_and(|retry| retry > now) { return None; }
        let socks = tab.socks?;
        tab.started = true;
        tab.retry_at = None;
        tab.started_at = Some(now);
        tab.error = None;
        let url = tab.url.clone();
        let snapshot = tab.snapshot.as_ref().map(|snapshot| snapshot.path.clone());
        let html = tab.html_permissions().map(|permissions| hird_preview::wire::HtmlOptions {
            javascript: permissions.javascript,
            network: permissions.network,
            scroll: tab.snapshot_scroll,
        });
        Some(self.host.open_document(&url, Some(socks), snapshot, html, wake))
    }

    #[cfg(feature = "preview")]
    pub(crate) fn restart_browser_tab(&mut self, key: &ThreadKey, id: u64, error: String, now: Instant) {
        let Some(tab) = self.tab_mut(key, id) else { return };
        let stable = tab.started_at.is_some_and(|opened| now.saturating_duration_since(opened) >= Duration::from_secs(30));
        let delay = tab.retry_delay.filter(|_| !stable).map_or(Duration::from_millis(250), |last| (last * 2).min(Duration::from_secs(10)));
        tab.started = false;
        tab.loading = true;
        tab.back = false;
        tab.forward = false;
        tab.retry_delay = Some(delay);
        tab.retry_at = Some(now + delay);
        tab.error = Some(format!("Restarting the browser · {error}"));
    }

    #[cfg(feature = "preview")]
    pub(crate) fn browser_retry(&self, now: Instant) -> Option<Duration> {
        self.areas.values().flat_map(|area| &area.tabs).filter_map(|tab| tab.retry_at)
            .min().map(|retry| retry.saturating_duration_since(now))
    }

    pub(crate) fn external(
        &mut self,
        client: &mut Client,
        key: &ThreadKey,
        id: u64,
    ) -> Result<(), String> {
        let input = self.tab_mut(key, id).ok_or("Tab closed")?.url.clone();
        if self.external.is_some() {
            let url = address(&input)?;
            if target_local(&url) {
                return Err("Open this target address in the integrated browser".into());
            }
            crate::browser::open(url.as_str());
            return Ok(());
        }
        self.forward(client, key, id, &input)
    }

    pub(crate) fn external_address(
        &mut self,
        client: &mut Client,
        key: &ThreadKey,
        input: &str,
    ) -> Result<(), String> {
        self.forward(client, key, 0, input)
    }

    #[cfg(feature = "preview")]
    pub(crate) fn external_link(&mut self, client: &mut Client, key: &ThreadKey, id: u64, input: &str, shown: bool) {
        let Ok(url) = Url::parse(input) else { return };
        if !matches!(url.scheme(), "http" | "https") { return; }
        let Some(tab) = self.tab(key, id) else { return };
        if tab.html_permissions().is_some() {
            if shown { self.request_external_confirmation(key, id, url); }
        } else {
            self.open_external_link(client, key, &url);
        }
    }

    pub(crate) fn external_html_link(&mut self, key: &ThreadKey, id: u64, nav: u64, input: &str) {
        if self.external.is_some() && self.tab(key, id).is_some_and(|tab| tab.nav == nav && tab.html_permissions().is_some())
            && let Ok(url) = Url::parse(input)
        {
            self.request_external_confirmation(key, id, url);
        }
    }

    fn request_external_confirmation(&mut self, key: &ThreadKey, id: u64, url: Url) {
        if self.external_confirmation.is_some() || !self.is_active_tab(key, id)
            || !matches!(url.scheme(), "http" | "https") || url.host().is_none()
        {
            return;
        }
        self.next_confirmation += 1;
        self.external_confirmation = Some(ExternalConfirmation {
            serial: self.next_confirmation, thread: key.clone(), tab: id, url,
        });
    }

    fn is_active_tab(&self, key: &ThreadKey, id: u64) -> bool {
        if id == DASHBOARD_TAB {
            return true;
        }
        self.areas.get(key).is_some_and(|area| !area.chat && area.active == id)
    }

    pub(crate) fn external_confirmation(&self, visible: Option<&ThreadKey>) -> Option<&ExternalConfirmation> {
        self.external_confirmation.as_ref()
            .filter(|request| Some(&request.thread) == visible && self.is_active_tab(&request.thread, request.tab))
    }

    pub(crate) fn answer_external_link(&mut self, client: &mut Client, accept: bool) {
        if let Some(request) = self.external_confirmation.take()
            && accept && self.is_active_tab(&request.thread, request.tab)
        {
            if self.external.is_some() {
                // The native phone browser handles the confirmed URL directly.
                crate::browser::open_confirmed(request.url.as_str());
            } else {
                self.open_external_link(client, &request.thread, &request.url);
            }
        }
    }

    fn open_external_link(&mut self, client: &mut Client, key: &ThreadKey, url: &Url) {
        if target_local(url) {
            if let Err(error) = self.external_address(client, key, url.as_str()) { self.notice = Some(error); }
        } else {
            crate::browser::open(url.as_str());
        }
    }

    fn forward(
        &mut self,
        client: &mut Client,
        key: &ThreadKey,
        id: u64,
        input: &str,
    ) -> Result<(), String> {
        if !supported(client, key) {
            return Err("Target port forwarding unavailable".into());
        }
        let url = address(input)?;
        let host = url
            .host_str()
            .ok_or("No server address")?
            .trim_matches(['[', ']']);
        self.notice = None;
        let rpc = client.preview_request(
            attach::names::PREVIEW_OPEN,
            json!({"target":key.target,"host":host,"port":url.port_or_known_default()}),
        );
        self.pending
            .insert(rpc, Pending::External(key.clone(), id, url));
        Ok(())
    }

    pub(crate) fn tick(&mut self, client: &mut Client, visible: Option<&ThreadKey>, now: Instant) -> Option<Duration> {
        if self.external_confirmation(visible).is_none() {
            self.external_confirmation = None;
        }
        if self.external.is_some() {
            client.register_browser(attach::BrowserDevice::Phone);
        }
        #[cfg(feature = "preview")]
        if self.external.is_none() && self.checked && self.host_error.is_none() {
            client.register_browser(attach::BrowserDevice::Pc);
        }
        if let Some(key) = visible {
            client.watch_browser(key);
        }
        // Closing loaded tabs revokes their local page state when another client takes over.
        // Keep empty new-tab pages so the user can still inspect and change the host.
        let handoffs = client.take_browser_revocations();
        let revoked: Vec<_> = self.areas.iter().filter(|(key, _)| {
            client.state.hub.reconnecting || handoffs.contains(key) || client.browser_host(key).is_some_and(|s| !s.here)
        })
            .flat_map(|(key, area)| area.tabs.iter().filter(|t| t.kind == TabKind::Browser && !t.url.is_empty())
                .map(move |t| (key.clone(), t.id)))
            .collect();
        for (key, id) in revoked {
            self.close(&key, id);
        }
        // Replies first (a terminal's stream becomes known), then the terminals' output, which
        // may have arrived in the same batch.
        let wake = self.file_wake.clone();
        self.external_tick(client, visible, wake, now);
        let rest = self.tick_pane(client, visible, now);
        let terms = self.terms.tick(client, now);
        match (terms, rest) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    fn tick_pane(
        &mut self,
        client: &mut Client,
        visible: Option<&ThreadKey>,
        now: Instant,
    ) -> Option<Duration> {
        for (id, result) in client.take_preview_replies() {
            let Some(pending) = self.pending.remove(&id) else {
                self.terms.on_reply(client, &id, result);
                continue;
            };
            match Some(pending) {
                Some(Pending::Tunnel(instance, conn)) => {
                    let code = result.as_ref().err().filter(|e| e.to_lowercase().contains("refused")).map(|_| "connection_refused");
                    if let Some(proxy) = self.external.as_mut().and_then(|h| h.proxy.as_mut()).filter(|p| p.id() == instance) {
                        proxy.opened(client, conn, result, code);
                    } else if let Ok(value) = result
                        && let Ok(opened) = serde_json::from_value::<attach::PreviewTunnelResult>(value)
                    {
                        client.preview_request(attach::names::PREVIEW_TUNNEL_CLOSE, json!({ "stream": opened.stream }));
                    }
                }
                Some(Pending::File(request)) => self.file_reply(client, request, result),
                Some(Pending::Proxy(k, id)) => {
                    if let Some(tab) = self.tab_mut(&k, id) {
                        match result.and_then(|v| {
                            serde_json::from_value::<attach::PreviewProxyResult>(v)
                                .map_err(|e| e.to_string())
                        }) {
                            Ok(proxy) => tab.socks = Some(proxy.socks_port),
                            Err(e) => tab.error = Some(e),
                        }
                    }
                }
                Some(Pending::External(k, id, mut url)) => {
                    match result.and_then(|v| {
                        serde_json::from_value::<attach::PreviewOpenResult>(v)
                            .map_err(|e| e.to_string())
                    }) {
                        Ok(forward) => {
                            let _ = url.set_host(Some("127.0.0.1"));
                            let _ = url.set_port(Some(forward.local_port));
                            crate::browser::open(url.as_str());
                        }
                        Err(e) => {
                            if let Some(tab) = self.tab_mut(&k, id) {
                                tab.error = Some(e)
                            } else {
                                self.notice = Some(e)
                            }
                        }
                    }
                }
                Some(Pending::Ports(k, epoch)) => {
                    if let Some(area) = self
                        .areas
                        .get_mut(&k)
                        .filter(|a| a.polling && a.epoch == epoch)
                    {
                        area.polling = false;
                        area.ports_discovered = true;
                        match result.and_then(|v| {
                            serde_json::from_value::<PreviewPortsResult>(v)
                                .map_err(|e| e.to_string())
                        }) {
                            Ok(mut r) => {
                                let folder = client
                                    .state
                                    .project_of(&k)
                                    .map(|p| p.folder.as_str())
                                    .or_else(|| client.state.summary(&k).map(|s| s.cwd.as_str()));
                                r.ports.sort_by_key(|p| {
                                    (
                                        !folder.zip(p.cwd.as_deref()).is_some_and(|(root, cwd)| {
                                            hird_core::projects::contains(root, cwd)
                                        }),
                                        p.port,
                                    )
                                });
                                area.ports = r.ports;
                                area.ports_error = None;
                            }
                            Err(e) => area.ports_error = Some(e),
                        }
                    }
                }
                _ => {}
            }
        }
        self.finish_file_jobs();
        if let Some(key) = visible
            && self.chat_visible(key)
            && let Some(area) = self.areas.get_mut(key)
        {
            area.chat_seen = client.state.transcripts.get(key).map(chat_fingerprint);
        }
        // The Chat tab hides the pane's tab: no tree or port polling while it is shown.
        let visible = visible.filter(|k| self.areas.get(k).is_none_or(|a| !(a.tabs_full_screen() && a.chat)));
        if let Some(key) = visible && self.areas.get(key).and_then(|a| self.tab(key,a.active)).is_some_and(|t| t.kind != TabKind::Browser) {
            return self.tick_files(client,key,now);
        }
        let key = visible.filter(|k| supported(client, k))?;
        let area = self.areas.get_mut(key)?;
        if area.polling {
            return None;
        }
        if now >= area.next_poll {
            let rpc = client.preview_request(
                attach::names::REQUEST,
                json!({"target":key.target,"method":hird_protocol::methods::names::PREVIEW_PORTS,"params":{}}),
            );
            self.pending
                .insert(rpc, Pending::Ports(key.clone(), area.epoch));
            area.polling = true;
            area.next_poll = now + PORT_INTERVAL;
            return None;
        }
        Some(area.next_poll.saturating_duration_since(now))
    }
}

#[cfg(all(test, feature = "preview"))]
impl Browsers {
    /// Pretend the browser host was found.
    pub(crate) fn assume_host(&mut self) {
        self.checked = true;
    }

    /// A tab whose engine a (fake) renderer already holds.
    pub(crate) fn started_tab(&mut self, key: &ThreadKey, url: &str) -> u64 {
        let id = self.insert(key);
        let tab = self.tab_mut(key, id).unwrap();
        tab.url = url.into();
        tab.started = true;
        id
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hird_core::demo::{Scenario, threads};

    #[test]
    fn target_tabs_survive_same_hub_reattach_only() {
        let mut browsers = Browsers::default();
        let key = ThreadKey::new("machine", "thread");
        let local = browsers.insert(&key);
        let first = browsers.insert(&key);
        browsers.tab_mut(&key, first).unwrap().kind = TabKind::TargetBrowser("first".into());
        let second = browsers.insert(&key);
        browsers.tab_mut(&key, second).unwrap().kind = TabKind::TargetBrowser("second".into());
        browsers.fit_window(&key, true, ViewFocus::Pane);
        browsers.select(&key, second);
        let other = ThreadKey::new("machine", "other");
        let last = browsers.insert(&other);

        browsers.reattach();
        browsers.sync_target(&key, None);
        assert!(browsers.tab(&key, local).is_none());
        assert!(!browsers.areas.contains_key(&other));
        assert_eq!(browsers.areas[&key].active, second);
        assert!(!browsers.areas[&key].chat);
        assert!(browsers.areas[&key].one_view);
        assert!(browsers.insert(&other) > last);
        assert!(browsers.closed_target.is_empty());

        let state = hird_protocol::TargetBrowserThreadState {
            thread_id: "thread".into(), pairing: None, connected: true, connected_tabs: None, serves_agents: None,
            tabs: vec![hird_protocol::BrowserTab { tab: "second".into(), url: "http://x/".into(), title: "Back".into(), loading: false }],
        };
        browsers.sync_target(&key, Some(&state));
        assert!(browsers.tab(&key, first).is_none());
        assert_eq!(browsers.tab(&key, second).unwrap().title, "Back");
        assert!(browsers.closed_target.is_empty());

        browsers.reset(); // Another hub starts with no tabs, even for an identical thread key.
        assert!(browsers.areas.is_empty());
    }

    #[test]
    fn target_placeholder_waits_for_the_thread_state_and_becomes_its_first_tab() {
        use hird_protocol::{BrowserTab as Remote, TargetBrowserThreadState as State};
        let mut browsers = Browsers::default();
        let key = ThreadKey::new("devbox", "th");
        let id = browsers.target_new_tab(&key);
        // The answer to `use` has not come yet: the placeholder stays.
        browsers.sync_target(&key, None);
        assert_eq!(browsers.areas[&key].tabs.len(), 1);
        let state = |pairing: Option<&str>, tabs: Vec<Remote>| State {
            thread_id: "th".into(), pairing: pairing.map(Into::into), connected: true, connected_tabs: None, tabs, serves_agents: None };
        let tab = Remote { tab: "tb-1".into(), url: "http://x/".into(), title: "X".into(), loading: false };
        browsers.sync_target(&key, Some(&state(Some("p"), vec![tab])));
        let t = &browsers.areas[&key].tabs[0];
        assert_eq!((t.id, t.kind.clone(), t.title.as_str()), (id, TabKind::TargetBrowser("tb-1".into()), "X"));
        // The thread stops using the target: its tabs there go.
        browsers.target_new_tab(&key);
        browsers.sync_target(&key, Some(&state(None, vec![])));
        assert!(!browsers.areas.contains_key(&key));
    }

    #[test]
    fn area_lifetime_and_ids_are_thread_scoped() {
        let mut browsers = Browsers::default();
        let a = ThreadKey::new("alpha", "same");
        let b = ThreadKey::new("beta", "same");
        let first = browsers.insert(&a);
        let second = browsers.insert(&a);
        let other = browsers.insert(&b);
        browsers.close(&a, other);
        assert!(browsers.tab_mut(&b, first).is_none());
        assert_eq!(browsers.areas[&b].active, other);
        browsers.close(&a, second);
        assert_eq!(browsers.areas[&a].active, first);
        browsers.close(&a, first);
        assert!(!browsers.areas.contains_key(&a));
        assert_eq!(browsers.areas[&b].tabs.len(), 1);
    }

    #[test]
    fn full_screen_switcher_keeps_the_current_tab_until_confirmation() {
        let mut browsers = Browsers::default();
        let key = ThreadKey::new("local", "chat");
        let first = browsers.insert(&key);
        let second = browsers.insert(&key);
        browsers.select(&key, first);
        assert!(!browsers.cycle_tab(&key));

        browsers.set_full_screen(&key, true);
        assert!(browsers.cycle_tab(&key));
        assert_eq!(browsers.switch_tab_index(&key), Some(2));
        assert_eq!(browsers.areas[&key].active, first);
        browsers.finish_tab_switch(&key, false);
        assert_eq!(browsers.areas[&key].active, first);

        browsers.cycle_tab(&key);
        browsers.finish_tab_switch(&key, true);
        assert_eq!(browsers.areas[&key].active, second);
        browsers.cycle_tab(&key);
        browsers.finish_tab_switch(&key, true);
        assert!(browsers.areas[&key].chat);
    }

    #[cfg(feature = "preview")]
    #[test]
    fn browser_host_exit_preserves_the_tab_and_backs_off() {
        let mut browsers = Browsers::default();
        let key = ThreadKey::new("local", "chat");
        let id = browsers.insert(&key);
        let now = Instant::now();
        let tab = browsers.tab_mut(&key, id).unwrap();
        tab.url = "http://localhost:5173/report".into();
        tab.socks = Some(12000);
        tab.started = true;
        tab.started_at = Some(now);

        browsers.restart_browser_tab(&key, id, "crash".into(), now);
        let tab = browsers.tab(&key, id).unwrap();
        assert_eq!(tab.url, "http://localhost:5173/report");
        assert_eq!(tab.socks, Some(12000));
        assert!(!tab.started);
        assert_eq!(browsers.browser_retry(now), Some(Duration::from_millis(250)));

        browsers.restart_browser_tab(&key, id, "crash again".into(), now);
        assert_eq!(browsers.browser_retry(now), Some(Duration::from_millis(500)));
    }

    #[test]
    fn target_addresses() {
        for input in ["5173", ":5173", "localhost:5173", " 5173 "] {
            assert_eq!(address(input).unwrap().as_str(), "http://localhost:5173/");
        }
        assert_eq!(
            address("[::1]:5173/x").unwrap().as_str(),
            "http://[::1]:5173/x"
        );
        for input in ["0", "65536", "file:///etc", ""] {
            assert!(address(input).is_err());
        }
    }

    #[test]
    fn external_html_requires_isolation_and_confirms_only_the_current_snapshot_generation() {
        let key = hird_core::demo::threads::orchestrator();
        let (mut client, _) = crate::app::demo_client(hird_core::demo::Scenario::Fleet);
        let mut browsers = Browsers::default();
        browsers.enable_external_host();
        let file = std::path::Path::new("example.html");
        assert!(browsers.artifact(&mut client, &key, file, "report.html".into()).is_err());
        browsers.external.as_mut().unwrap().isolated_html = true;
        browsers.artifact(&mut client, &key, file, "report.html".into()).unwrap();
        let id = browsers.areas[&key].active;
        let tab = browsers.tab(&key, id).unwrap();
        assert_eq!(tab.html_permissions(), Some(HtmlPermissions::default()));
        let first = tab.nav;
        assert!(browsers.set_html_permission(&key, id, HtmlPermission::Javascript, true));
        let current = browsers.tab(&key, id).unwrap().nav;
        assert!(current > first);
        browsers.external_html_link(&key, id, first, "https://example.org/link");
        browsers.external_html_link(&key, id, current, "file:///elsewhere");
        assert!(browsers.external_confirmation(Some(&key)).is_none());
        browsers.external_html_link(&key, id, current, "https://example.org/link");
        assert_eq!(browsers.external_confirmation(Some(&key)).unwrap().url.as_str(), "https://example.org/link");
        browsers.answer_external_link(&mut client, false);
        assert!(browsers.external_confirmation(Some(&key)).is_none());
    }

    #[test]
    fn external_confirmation_keeps_the_url_until_cancel_and_rejects_stale_tabs() {
        let key = hird_core::demo::threads::orchestrator();
        let (mut client, _) = crate::app::demo_client(hird_core::demo::Scenario::Fleet);
        let mut browsers = Browsers::default();
        let id = browsers.insert(&key);
        let first = Url::parse("http://localhost:3101/first").unwrap();
        let second = Url::parse("http://localhost:3101/second").unwrap();
        browsers.request_external_confirmation(&key, id, first.clone());
        browsers.request_external_confirmation(&key, id, second.clone());
        assert_eq!(browsers.external_confirmation(Some(&key)).unwrap().url, first);
        assert!(browsers.pending.is_empty());
        browsers.answer_external_link(&mut client, false);
        assert!(browsers.external_confirmation(Some(&key)).is_none());

        browsers.request_external_confirmation(&key, id, second);
        browsers.insert(&key);
        assert!(browsers.external_confirmation(Some(&key)).is_none());
        browsers.answer_external_link(&mut client, true);
        assert!(browsers.pending.is_empty());
        assert!(browsers.notice.is_none());
    }

    #[test]
    fn only_the_selected_html_tab_accepts_user_permissions() {
        use HtmlPermission::{Javascript, Network};
        let key = hird_core::demo::threads::orchestrator();
        let mut browsers = Browsers::default();
        let html = browsers.insert(&key);
        let second = browsers.insert(&key);
        let regular = browsers.insert(&key);
        for id in [html, second] {
            let tab = browsers.tab_mut(&key, id).unwrap();
            tab.snapshot = Some(ArtifactSnapshot {
                path: "snapshot.htm".into(), name: "demo.htm".into(),
                html: Some(HtmlPermissions::default()),
            });
            tab.started = true;
        }

        assert!(!browsers.set_html_permission(&key, regular, Javascript, true));
        assert!(!browsers.set_html_permission(&key, html, Javascript, true));
        browsers.select(&key, html);
        assert!(browsers.set_html_permission(&key, html, Javascript, true));
        assert!(!browsers.set_html_permission(&key, html, Javascript, true));
        assert!(!browsers.tab(&key, html).unwrap().started);
        assert!(browsers.set_html_permission(&key, html, Network, true));
        assert!(browsers.set_html_permission(&key, html, Javascript, false));
        assert_eq!(browsers.tab(&key, html).unwrap().html_permissions(),
            Some(HtmlPermissions { javascript: false, network: true }));
        assert_eq!(browsers.tab(&key, second).unwrap().html_permissions(), Some(HtmlPermissions::default()));
        assert!(browsers.tab(&key, regular).unwrap().html_permissions().is_none());
    }

    #[test]
    fn generated_document_displays_its_original_filename() {
        let mut tab = BrowserTab {
            snapshot: Some(ArtifactSnapshot {
                path: "HIRD-document-123.txt".into(),
                name: "runbook.md".into(),
                html: None,
            }),
            ..BrowserTab::default()
        };
        for page in ["about:blank".into(), ARTIFACT_URL.into(), format!("{ARTIFACT_URL}#overview")] {
            tab.url = page;
            assert_eq!(tab.display_address(), "runbook.md");
        }
        tab.url = "https://example.com/guide".into();
        assert_eq!(tab.display_address(), "https://example.com/guide");
    }

    #[test]
    fn poll_only_for_visible_supported_area_and_wait_for_reply() {
        let (mut client, _) = crate::app::demo_client(Scenario::Fleet);
        let key = threads::orchestrator();
        let mut b = Browsers::default();
        let id = b.insert(&key);
        let now = Instant::now();
        let daemon = |c: &mut Client, supported| {
            c.state
                .targets
                .iter_mut()
                .find(|t| t.entry.id == key.target)
                .unwrap()
                .entry
                .state
                .daemon = Some(attach::DaemonSummary {
                build: "test".into(),
                older: false,
                schema_hash_matches: true,
                can_update: false,
                port_forward: supported,
                file_view: false, file_bytes: false,
                terminal: false,
                budget_time_limit: false,
                project_clone: false, projects_folder: false,
                worktrees: false, target_browser: false, target_browser_suggest: false,
                worktree_base: false, schedules: false, schedule_forge_events: false, dashboards: false,
            remote_desktop: false, tailnet_enroll: false,
                terminal_unavailable_reason: None,
            });
        };
        daemon(&mut client, false);
        assert!(b.navigate(&mut client, &key, id, "5173").is_err());
        b.tick(&mut client, Some(&key), now);
        assert!(b.pending.is_empty());
        daemon(&mut client, true);
        b.tick(&mut client, None, now);
        assert!(b.pending.is_empty());
        b.tick(&mut client, Some(&key), now);
        assert_eq!(b.pending.len(), 1);
        b.tick(&mut client, Some(&key), now + PORT_INTERVAL);
        assert_eq!(b.pending.len(), 1);
        client.pump();
        assert_eq!(b.tick(&mut client, Some(&key), now), Some(PORT_INTERVAL));
    }

    #[cfg(feature = "preview")]
    #[test]
    fn title_menu_opens_new_tab_in_the_selected_thread() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let key = threads::orchestrator();
        app.browsers.checked = true;
        let target = app
            .client
            .state
            .targets
            .iter_mut()
            .find(|t| t.entry.id == key.target)
            .unwrap();
        target.entry.state.daemon = Some(attach::DaemonSummary {
            build: "test".into(),
            older: false,
            schema_hash_matches: true,
            can_update: false,
            port_forward: true,
            file_view: false, file_bytes: false,
            terminal: false,
            budget_time_limit: false,
            project_clone: false, projects_folder: false,
            worktrees: false, target_browser: false, target_browser_suggest: false,
            worktree_base: false, schedules: false, schedule_forge_events: false, dashboards: false,
            remote_desktop: false, tailnet_enroll: false,
            terminal_unavailable_reason: None,
        });
        let mut draw = |events| {
            let mut frame = eframe::Frame::_new_kittest();
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1400., 900.),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| eframe::App::ui(&mut app, ui, &mut frame),
            );
            out.textures_delta.clear();
            out.shapes
                .into_iter()
                .filter_map(|s| match s.shape {
                    egui::Shape::Text(t) => {
                        Some((t.galley.text().to_owned(), t.pos + t.galley.size() / 2.))
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        fn click(
            draw: &mut impl FnMut(Vec<egui::Event>) -> Vec<(String, egui::Pos2)>,
            pos: egui::Pos2,
        ) {
            draw(vec![egui::Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                draw(vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }]);
            }
        }
        draw(vec![]);
        click(&mut draw, egui::pos2(1246., 21.));
        let (_, browser) = draw(vec![])
            .into_iter()
            .find(|(text, _)| text == "Browser")
            .expect("Browser menu item");
        click(&mut draw, browser);
        let labels = draw(vec![]);
        assert!(
            labels
                .iter()
                .any(|(text, pos)| text.starts_with("Servers on ") && pos.x > 700.)
        );
        assert!(app.browsers.areas.contains_key(&key));
    }

    #[test]
    fn egui_full_screen_restores_split_and_last_close_restores_chat() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let key = threads::orchestrator();
        let id = app.browsers.insert(&key);
        app.browsers.areas.get_mut(&key).unwrap().ratio = 0.37;
        let render = |app: &mut crate::app::HirdApp| {
            let mut chat = None;
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1000., 600.),
                    )),
                    ..Default::default()
                },
                |ui| {
                    let map = hird_core::attention::AttentionMap::compute(&app.client.state);
                    chat = crate::preview_ui::layout(ui, app, &map, &key, None, None);
                },
            );
            output.textures_delta.clear();
            chat
        };
        let split = render(&mut app).unwrap();
        app.browsers.areas.get_mut(&key).unwrap().full_screen = true;
        assert!(render(&mut app).is_none());
        app.browsers.areas.get_mut(&key).unwrap().full_screen = false;
        assert_eq!(render(&mut app), Some(split));
        app.browsers.close(&key, id);
        assert!(render(&mut app).unwrap().width() > split.width() * 2.);
    }
}
