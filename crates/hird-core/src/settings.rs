//! The settings pages as data (screens 13 and 17; docs/07-ui.md#settings): targets with their
//! state lines and actions, and provider instances per target. Nothing here branches on
//! provider kind.

use std::collections::BTreeSet;

use hird_protocol::attach::{ConnectionStatus, TargetTransport};
use hird_protocol::{BackendKind, Capability, InstanceId, ProviderKind, ProviderStatus, TargetId};

use crate::attention::Mark;
use crate::ssh_setup::SetupRecord;
use crate::state::{AppState, TargetRecord};
pub mod appearance;
pub mod auxiliary;
pub mod agent_calls;
pub mod hubs;
pub mod keyboard;
pub mod maintenance;
pub mod preferences;
pub mod skills;
pub mod targets_page;

/// The settings pages.
pub const PAGE_SELECTOR_LABEL: &str = "Page";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Page {
    /// Targets (13).
    #[default]
    Targets,
    /// The user's own browsers on targets, through HIRD's extension (P638).
    Browsers,
    /// Project registrations and icons.
    Projects,
    /// Providers (17).
    Providers,
    /// The installation-owned skill catalog.
    Skills,
    /// The user's thread tags: one list for the hub (name, colour, description).
    Tags,
    /// Appearance.
    Appearance,
    /// Window: the tray and the renderer (D127, D128).
    Window,
    /// Android: whether the hub accepts the Android client over Tailscale (P377).
    Android,
    /// Keyboard: every command's keys (D131).
    Keyboard,
    /// Terminal: copy on select, Ctrl+V, the multi-line paste question (P339).
    Terminal,
    /// Desktop request notifications.
    Notifications,
    Approvals,
    /// Hubs: the hubs this window can attach to (P412, desktop).
    Hubs,
    /// Advanced.
    Advanced,
    /// About: this HIRD's version and build, its components, the latest release.
    About,
}

impl Page {
    /// Every page, in navigation order.
    pub const ALL: [Page; 16] = [Page::Targets, Page::Browsers, Page::Projects, Page::Providers, Page::Skills, Page::Tags, Page::Approvals, Page::Appearance, Page::Window, Page::Android, Page::Keyboard, Page::Terminal, Page::Notifications, Page::Hubs, Page::Advanced, Page::About];

    /// The navigation label.
    pub fn label(self) -> &'static str {
        match self {
            Page::Targets => "Targets",
            Page::Browsers => "Browsers",
            Page::Projects => "Projects",
            Page::Providers => "Providers",
            Page::Skills => "Skills",
            Page::Tags => "Tags",
            Page::Appearance => "Appearance",
            Page::Window => "Window",
            Page::Android => "Android",
            Page::Keyboard => "Keyboard",
            Page::Terminal => "Terminal",
            Page::Approvals => "Approvals",
            Page::Notifications => "Notifications",
            Page::Hubs => "Hubs",
            Page::Advanced => "Advanced",
            Page::About => "About",
        }
    }
}

/// An action on an SSH row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SshAction {
    /// Reconnect now.
    Retry,
    /// Run Setup again.
    SetUp,
    /// Remove the key HIRD installed.
    Revoke,
    /// Revoke is not possible, and why ("HIRD installed nothing on this server").
    RevokeUnavailable(String),
    /// **Use Tailscale** (`hub/tailnet/switch`): the target is connected, its `hirdd` answers
    /// `tailnet/enroll`, and the hub knows its own tailnet node.
    UseTailscale,
    /// **Use Tailscale** is offered but must wait, and why (another tailnet operation runs).
    UseTailscaleUnavailable(String),
    /// Forget the connection (offering Revoke first when it applies).
    Remove,
}

/// One SSH connection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SshRow {
    /// The target.
    pub id: TargetId,
    /// Its name.
    pub name: String,
    /// "user@host:port".
    pub address: String,
    /// The state mark.
    pub mark: Mark,
    /// "Ready — set up by HIRD on 2026-11-20".
    pub line: String,
    /// The enable switch is shown (a connection that is set up).
    pub switch: Option<bool>,
    /// Actions, in order.
    pub actions: Vec<SshAction>,
}

/// One WSL connection: a distro and an optional user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WslRow {
    /// The target.
    pub id: TargetId,
    /// The distro.
    pub distro: String,
    /// The user, or "(default)".
    pub user: String,
    /// Enabled.
    pub enabled: bool,
    /// "second session to this distro".
    pub note: Option<String>,
    /// The mark.
    pub mark: Mark,
}

/// An action on a row of this PC's Windows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TargetAction {
    /// Reconnect now.
    Retry,
    /// **Update now** (`hub/targets/updateDaemon`): its `hirdd` is older and the hub can update it.
    UpdateNow,
    /// Its `hirdd` is older, but the hub cannot update it; why.
    UpdateUnavailable(String),
}

/// The heading of the section of the target the hub runs on (transport `local`).
pub const HUB_HEADING: &str = "Where the hub runs";
/// The badge of the target the hub runs on (P441). Its name is its machine's, which stays when
/// the hub moves; this badge moves with the hub.
pub const HUB_HERE: &str = "hub here";

/// The heading of the section of this PC's Windows.
pub const WINDOWS_HEADING: &str = "Windows";

/// This PC's Windows `hirdd`, reached from a hub in one of its WSL distros through
/// `hird.exe local-daemon` (transport `windowsInterop`, docs/15-hub-transfer.md#into-this-pcs-wsl).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowsRow {
    /// The target.
    pub id: TargetId,
    /// Its name ("This PC (Windows)" once the hub named it, P429).
    pub name: String,
    /// `hird.exe` as the hub in WSL starts it.
    pub exe: String,
    /// The state mark.
    pub mark: Mark,
    /// "Ready", "Connecting…", "Offline · HIRD for Windows was not found at …", "Off".
    pub line: String,
    /// "hirdd 0.1.0+1062 · older than this HIRD; it is updated when idle", when known.
    pub daemon: Option<String>,
    /// Enabled (the switch).
    pub enabled: bool,
    /// Actions, in order.
    pub actions: Vec<TargetAction>,
}

/// A machine of the user's tailnet, or a WSL distro on one, reached over Tailscale
/// (docs/decisions/tailnet-transport.md).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TailnetRow {
    /// The target.
    pub id: TargetId,
    /// Its name.
    pub name: String,
    /// "box.tail0.ts.net · Tailscale", "Ubuntu on box.tail0.ts.net · Tailscale",
    /// "Windows on LAPTOP · through ubuntu.tail0.ts.net · Tailscale".
    pub address: String,
    /// The state mark.
    pub mark: Mark,
    /// "Ready", "Connecting…", "Offline · box is offline on the tailnet", "Off".
    pub line: String,
    /// The `hirdd` line, when known.
    pub daemon: Option<String>,
    /// Enabled (the switch).
    pub enabled: bool,
    /// Actions, in order (Remove is added by the page).
    pub actions: Vec<TargetAction>,
    /// What the machine still needs, from the switch or add that made it a tailnet target
    /// (kept in the window's memory).
    pub warnings: Vec<hird_protocol::TailnetNeed>,
}

/// Where a tailnet target is, for its caption: "‹host› · Tailscale", "‹distro› on ‹host› ·
/// Tailscale" for a WSL distro on that machine, or "Windows on ‹PC› · through ‹host› ·
/// Tailscale" for the PC's Windows behind its distro's node (`host` is then the distro's node;
/// `name`, the target's, is the PC's).
pub fn tailnet_address(t: &hird_protocol::attach::TailnetTransport, name: &str) -> String {
    let host = if t.host.trim().is_empty() { t.node.as_str() } else { t.host.trim() };
    match (&t.wsl, &t.windows) {
        (Some(w), _) => format!("{} on {host} · Tailscale", w.distro),
        (None, Some(_)) => format!("Windows on {} · through {host} · Tailscale", name.trim()),
        (None, None) => format!("{host} · Tailscale"),
    }
}

/// The Targets page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TargetsView {
    /// This computer and whether it is enabled.
    pub local: Option<(TargetId, bool)>,
    /// This PC's Windows, when the hub runs in one of its WSL distros.
    pub windows: Vec<WindowsRow>,
    /// SSH connections.
    pub ssh: Vec<SshRow>,
    /// WSL connections.
    pub wsl: Vec<WslRow>,
    /// Machines reached over Tailscale.
    pub tailnet: Vec<TailnetRow>,
    /// The hub answers `hub/tailnet/*`: the Tailscale section is shown, with **Add machine…**.
    pub tailnet_targets: bool,
    /// Why **Add machine…** and **Use Tailscale** are not offered (the hub does not know its
    /// own tailnet node, or could not list the machines), once it has answered.
    pub tailnet_unavailable: Option<String>,
}

/// Said on **Use Tailscale** and **Add machine…** while another tailnet operation runs.
pub const TAILNET_BUSY: &str = "Wait for the current Tailscale operation to finish.";

/// Whether **Use Tailscale** can be offered on this SSH target: it is connected, its `hirdd`
/// answers `tailnet/enroll`, and the hub answers `hub/tailnet/*` and knows its own node.
fn use_tailscale_offered(state: &AppState, t: &TargetRecord) -> bool {
    state.hub.tailnet_targets
        && state.tailnet.hub_known()
        && t.connected()
        && t.entry.state.daemon.as_ref().is_some_and(|d| d.tailnet_enroll)
}

/// The one-line legend under the SSH list.
pub const LEGEND: &str = "Disable keeps the connection but stops using it. Remove forgets it. Revoke removes the key HIRD installed on the server.";

fn mark_of(t: &TargetRecord) -> Mark {
    match (&t.entry.state.status, t.entry.enabled) {
        (_, false) | (ConnectionStatus::Disabled | ConnectionStatus::Stopped, _) => Mark::Off,
        (ConnectionStatus::Connected, _) => Mark::Done,
        (ConnectionStatus::Incompatible, _) => Mark::Failed,
        _ => Mark::Offline,
    }
}

fn ssh_row(state: &AppState, t: &TargetRecord, record: Option<&SetupRecord>) -> Option<SshRow> {
    let TargetTransport::Ssh(ssh) = &t.entry.transport else { return None };
    let mut address = ssh.host.clone();
    if let Some(u) = &ssh.user {
        address = format!("{u}@{address}");
    }
    if let Some(p) = ssh.port {
        address = format!("{address}:{p}");
    }
    let connected = t.connected();
    let offline_detail = || {
        let d = t.entry.state.detail.clone().unwrap_or_default();
        if d.is_empty() { "Offline".to_owned() } else { format!("Offline · {d}") }
    };
    let state_word = |suffix: String| -> String {
        if let Some(why) = t.off_detail() {
            format!("Off · {why}")
        } else if !t.entry.enabled {
            format!("Off · {suffix}")
        } else if connected {
            format!("Ready · {suffix}")
        } else {
            format!("{} · {suffix}", offline_detail())
        }
    };
    let mut actions = Vec::new();
    let retry = t.entry.enabled && !connected;
    let (mark, line, switch) = match record {
        Some(SetupRecord::InstalledByHird { date, .. }) => {
            if retry {
                actions.push(SshAction::Retry);
            }
            actions.push(SshAction::Revoke);
            (mark_of(t), state_word(format!("set up by HIRD on {date}")), Some(t.entry.enabled))
        }
        Some(SetupRecord::AlreadyInPlace { .. }) | None => {
            if retry {
                actions.push(SshAction::Retry);
            }
            actions.push(SshAction::RevokeUnavailable("HIRD installed nothing on this server".to_owned()));
            let line = if connected || !t.entry.enabled {
                state_word("access was already in place".to_owned())
            } else {
                offline_detail()
            };
            (mark_of(t), line, Some(t.entry.enabled))
        }
        Some(SetupRecord::NotSetUp) => {
            actions.push(SshAction::SetUp);
            (Mark::Off, "Not set up".to_owned(), None)
        }
        Some(SetupRecord::Revoked { date }) => {
            actions.push(SshAction::SetUp);
            (Mark::Off, format!("Not set up · HIRD's key was removed on {date}"), None)
        }
        Some(SetupRecord::RemovedByHand { date }) => {
            actions.push(SshAction::SetUp);
            (Mark::Off, format!("Not set up · removed by hand on {date}"), None)
        }
    };
    if use_tailscale_offered(state, t) {
        actions.push(if state.tailnet.busy() {
            SshAction::UseTailscaleUnavailable(TAILNET_BUSY.to_owned())
        } else {
            SshAction::UseTailscale
        });
    }
    actions.push(SshAction::Remove);
    Some(SshRow { id: t.entry.id.clone(), name: t.entry.name.to_string(), address, mark, line, switch, actions })
}

/// The state word of a target that is not SSH: "Ready", "Connecting…", "Off", "Stopped",
/// "Offline", with the hub's detail after it.
fn state_line(t: &TargetRecord) -> String {
    let word = match (&t.entry.state.status, t.entry.enabled) {
        (_, false) | (ConnectionStatus::Disabled, _) => return t.off_detail().map_or_else(|| "Off".to_owned(), |why| format!("Off · {why}")),
        (ConnectionStatus::Connected, _) => "Ready",
        (ConnectionStatus::Connecting, _) => "Connecting…",
        (ConnectionStatus::Stopped, _) => "Stopped",
        (ConnectionStatus::Incompatible, _) => "Incompatible",
        _ => "Offline",
    };
    match t.entry.state.detail.as_deref().filter(|d| !d.is_empty()) {
        Some(d) => format!("{word} · {d}"),
        None => word.to_owned(),
    }
}

/// The `hirdd` line of a target and its update action, from the hub's report: its build,
/// whether it is older, an update under way or stuck (docs/02-architecture.md#one-serving-daemon-per-user).
fn daemon_line(t: &TargetRecord) -> (Option<String>, Option<TargetAction>) {
    use hird_protocol::attach::DaemonUpdatePhase;
    if !t.entry.enabled {
        return (None, None);
    }
    let daemon = t.entry.state.daemon.as_ref();
    let can = daemon.is_some_and(|d| d.can_update);
    match t.entry.state.update.as_ref() {
        Some(u) if u.phase == DaemonUpdatePhase::Updating => return (Some(format!("hirdd {} · updating to {}…", u.from, u.to)), None),
        Some(u) if u.phase == DaemonUpdatePhase::Stuck => {
            let why = u.detail.clone().unwrap_or_else(|| format!("not updated to {}", u.to));
            return (Some(format!("hirdd {} · {why}", u.from)), can.then_some(TargetAction::UpdateNow));
        }
        _ => {}
    }
    match daemon {
        Some(d) if d.older && d.can_update => (Some(format!("hirdd {} · older than this HIRD; it is updated when idle", d.build)), Some(TargetAction::UpdateNow)),
        Some(d) if d.older => (
            Some(format!("hirdd {} · older than this HIRD", d.build)),
            Some(TargetAction::UpdateUnavailable("The hub has no newer hirdd to start there.".to_owned())),
        ),
        Some(d) => (Some(format!("hirdd {}", d.build)), None),
        None => (None, None),
    }
}

fn windows_row(t: &TargetRecord) -> Option<WindowsRow> {
    let TargetTransport::WindowsInterop(w) = &t.entry.transport else { return None };
    let (daemon, update) = daemon_line(t);
    let mut actions = Vec::new();
    if t.entry.enabled && !t.connected() && t.entry.state.status != ConnectionStatus::Connecting {
        actions.push(TargetAction::Retry);
    }
    actions.extend(update);
    Some(WindowsRow {
        id: t.entry.id.clone(),
        name: t.entry.name.to_string(),
        exe: w.exe.clone(),
        mark: mark_of(t),
        line: state_line(t),
        daemon,
        enabled: t.entry.enabled,
        actions,
    })
}

fn tailnet_row(state: &AppState, t: &TargetRecord) -> Option<TailnetRow> {
    let TargetTransport::Tailnet(n) = &t.entry.transport else { return None };
    let (daemon, update) = daemon_line(t);
    let mut actions = Vec::new();
    if t.entry.enabled && !t.connected() && t.entry.state.status != ConnectionStatus::Connecting {
        actions.push(TargetAction::Retry);
    }
    actions.extend(update);
    Some(TailnetRow {
        id: t.entry.id.clone(),
        name: t.entry.name.to_string(),
        address: tailnet_address(n, t.entry.name.as_str()),
        mark: mark_of(t),
        line: state_line(t),
        daemon,
        enabled: t.entry.enabled,
        actions,
        warnings: state.tailnet.warnings.get(&t.entry.id).cloned().unwrap_or_default(),
    })
}

/// The Targets page.
pub fn targets_view(state: &AppState) -> TargetsView {
    let mut local = None;
    let mut windows = Vec::new();
    let mut ssh = Vec::new();
    let mut wsl = Vec::new();
    let mut tailnet = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for t in &state.targets {
        match &t.entry.transport {
            TargetTransport::Local(_) if local.is_none() => local = Some((t.entry.id.clone(), t.entry.enabled)),
            TargetTransport::Ssh(_) => ssh.extend(ssh_row(state, t, state.ssh_records.get(&t.entry.id))),
            TargetTransport::WindowsInterop(_) => windows.extend(windows_row(t)),
            TargetTransport::Tailnet(_) => tailnet.extend(tailnet_row(state, t)),
            TargetTransport::Wsl(w) => {
                let second = !seen.insert(w.distro.clone());
                wsl.push(WslRow {
                    id: t.entry.id.clone(),
                    distro: w.distro.clone(),
                    user: w.user.clone().unwrap_or_else(|| "(default)".to_owned()),
                    enabled: t.entry.enabled,
                    note: second.then(|| "second session to this distro".to_owned()),
                    mark: mark_of(t),
                });
            }
            _ => {}
        }
    }
    let tailnet_targets = state.hub.tailnet_targets;
    let tailnet_unavailable = tailnet_targets.then(|| state.tailnet.unavailable()).flatten();
    TargetsView { local, windows, ssh, wsl, tailnet, tailnet_targets, tailnet_unavailable }
}

// ── WSL: the installed distros ──────────────────────────────────────────────────────────

/// One installed WSL distro, as the hub lists it (`hub/wsl/distros`). The window never runs
/// `wsl.exe` itself.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WslDistro {
    /// Its name, as `wsl.exe -d` takes it.
    pub name: String,
    /// Windows' default distro.
    #[serde(default)]
    pub default: bool,
    /// Running now.
    #[serde(default)]
    pub running: bool,
    /// WSL version (1 or 2), when known.
    #[serde(default)]
    pub version: Option<u8>,
}

/// Where asking the hub for the installed distros stands.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum DistroPhase {
    /// Not asked since the window started.
    #[default]
    NotAsked,
    /// Asked; no answer yet.
    Loading,
    /// Answered with [`WslDistros::list`].
    Ready,
    /// Listing failed; the hub's message. The distro is typed instead.
    Failed(String),
}

/// The installed distros and the one chosen in the Add row.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WslDistros {
    /// Where the last request stands.
    pub phase: DistroPhase,
    /// The last list the hub gave.
    pub list: Vec<WslDistro>,
    /// The distro chosen in the dropdown (`None`: nothing chosen).
    pub selected: Option<String>,
}

/// Distro names compare without case, as Windows does.
fn same_distro(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

fn has_target(targets: &[TargetRecord], distro: &str) -> bool {
    targets.iter().any(|t| matches!(&t.entry.transport, TargetTransport::Wsl(w) if same_distro(&w.distro, distro)))
}

/// The distro to select once a list arrives: the one already chosen, if it is still
/// installed; else Windows' default distro, unless a WSL target for it exists already (for
/// any user) — then nothing, so the user picks another.
pub fn choose_distro(list: &[WslDistro], targets: &[TargetRecord], current: Option<&str>) -> Option<String> {
    if let Some(c) = current.and_then(|c| list.iter().find(|d| same_distro(&d.name, c))) {
        return Some(c.name.clone());
    }
    list.iter().find(|d| d.default).filter(|d| !has_target(targets, &d.name)).map(|d| d.name.clone())
}

/// One entry of the distro dropdown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DistroOption {
    /// The distro's name.
    pub name: String,
    /// "Ubuntu · default".
    pub label: String,
    /// "running", "stopped".
    pub state: &'static str,
    /// A WSL target for it exists already. Still selectable: another user opens a second
    /// session to it.
    pub added: bool,
}

/// The placeholder of the dropdown when nothing is chosen.
pub const CHOOSE_DISTRO: &str = "Choose a distro";

/// The distro control of the WSL Add row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DistroPicker {
    /// The hub is listing them: the dropdown says "Loading…".
    Loading,
    /// A dropdown of the installed distros, with the one chosen (`None`: [`CHOOSE_DISTRO`]).
    Choose {
        /// Every installed distro, in the order `wsl.exe` lists them.
        options: Vec<DistroOption>,
        /// The chosen one.
        selected: Option<String>,
    },
    /// No list to choose from: the distro is typed, and this says why.
    Typed {
        /// The hub's message, or "No distros were found".
        message: String,
    },
}

/// The distro control of the WSL Add row, from what the hub last said.
pub fn distro_picker(state: &AppState) -> DistroPicker {
    let d = &state.wsl_distros;
    match &d.phase {
        DistroPhase::NotAsked | DistroPhase::Loading => DistroPicker::Loading,
        DistroPhase::Failed(m) => DistroPicker::Typed { message: m.clone() },
        DistroPhase::Ready if d.list.is_empty() => DistroPicker::Typed { message: "No distros were found".to_owned() },
        DistroPhase::Ready => DistroPicker::Choose {
            options: d
                .list
                .iter()
                .map(|x| DistroOption {
                    name: x.name.clone(),
                    label: if x.default { format!("{} · default", x.name) } else { x.name.clone() },
                    state: if x.running { "running" } else { "stopped" },
                    added: has_target(&state.targets, &x.name),
                })
                .collect(),
            selected: d.selected.clone(),
        },
    }
}

/// One provider instance on the Providers page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstanceRow {
    /// The instance.
    pub instance: InstanceId,
    /// "Codex · work".
    pub name: String,
    /// The name stored for editing, without the harness prefix.
    pub config_name: String,
    /// Done when ready, needs-you otherwise.
    pub mark: Mark,
    /// "Ready", or "Not signed in — run `claude` in a terminal on this computer".
    pub status: String,
    /// Facts in order: version and backend, socket, how the daemon was found, models, account.
    pub facts: Vec<String>,
    /// The socket path, shown in monospace, when the instance has an explicit one.
    pub socket: Option<String>,
    /// The instance has a stored configuration the user can edit and remove.
    pub editable: bool,
    /// Its configuration is enabled.
    pub enabled: bool,
    /// The "Offer HIRD tools to sessions started outside HIRD" switch.
    pub outside_tools: bool,
    /// The "Trust folders HIRD works in" switch (D147): shown only when the instance reports
    /// `folderTrust`; on unless its stored configuration turns it off.
    pub trust_folders: Option<bool>,
    /// "When the limit is reached" (P630): shown only when the instance reports
    /// `limitReached`; `true` is **Resume when it resets**, `false` **Do nothing** (the default).
    pub resume_at_limit: Option<bool>,
    /// The "Harness home" setting (P300): shown only when the instance reports
    /// `configurableHome`.
    pub home: Option<HomeField>,
    /// Available model guidance editors on this instance.
    pub model_guidance: Vec<ModelGuidanceRow>,
    /// Sign in, update, restart its daemon (P633): from capabilities, `maintenance` and status.
    pub offers: Vec<maintenance::MaintenanceOffer>,
    /// The last maintenance the user started here, under the row: one line, or one per step
    /// (an update of the CLI then the daemon's package, P674). The last line carries a waiting
    /// sign-in.
    pub outcome: Vec<maintenance::OutcomeLine>,
    /// A sign-in waits for the code its page shows: the field is shown.
    pub wants_code: bool,
}

impl InstanceRow {
    /// Short status on the row; put longer detail with the identifying caption.
    pub fn status_phrase(&self) -> &str {
        self.status.split_once(" · ").map_or(self.status.as_str(), |(word, _)| word)
    }

    /// The distinguishing socket/account and model count precede build details.
    pub fn caption(&self) -> String {
        let detail = self.status.split_once(" · ").map(|(_, detail)| detail);
        self.socket.as_deref().into_iter()
            .chain(self.facts.iter().filter(|s| s.starts_with("account:")).map(String::as_str))
            .chain(self.facts.iter().filter(|s| s.ends_with(" model") || s.ends_with(" models")).map(String::as_str))
            .chain(detail)
            .chain(self.facts.iter().filter(|s| !s.starts_with("account:") && !s.ends_with(" model") && !s.ends_with(" models")).map(String::as_str))
            .collect::<Vec<_>>().join(" · ")
    }
}

/// The model identity and current guidance shown in Settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelGuidanceRow {
    /// The model alias or ID displayed by the harness.
    pub id: hird_protocol::ModelId,
    /// Its stable identity for an override.
    pub specific: hird_protocol::ModelId,
    /// The model name.
    pub name: String,
    /// Generated or user-edited recommendation.
    pub best_use: Option<hird_protocol::ModelBestUse>,
    /// Whether this provider supports editing model guidance.
    pub guidance_editable: bool,
    /// Whether the model is on, when the target supports the switch.
    pub enabled: Option<bool>,
    /// Whether the model explains approvals, when this choice is offered.
    pub explains_approvals: Option<bool>,
}

impl ModelGuidanceRow {
    /// The current recommendation, including the empty state.
    pub fn summary(&self) -> &str {
        self.best_use.as_ref().map_or("No guidance yet", |hint| &hint.summary)
    }

    /// Whether a manual edit is active.
    pub fn custom(&self) -> bool {
        self.best_use.as_ref().is_some_and(|hint| hint.custom)
    }

    /// Guidance and provenance share the row caption.
    pub fn caption(&self) -> String {
        if !self.guidance_editable {
            return String::new();
        }
        let provenance = self.provenance();
        if provenance.is_empty() { self.summary().to_owned() } else { format!("{} · {provenance}", self.summary()) }
    }

    /// Where the displayed guidance came from.
    pub fn provenance(&self) -> &str {
        match &self.best_use {
            Some(hint) if hint.custom => "User-edited",
            Some(_) => "Generated",
            None => "",
        }
    }
}

/// An instance's harness home on the Providers page (P300).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HomeField {
    /// The home the instance's configuration sets; `None`: the harness default.
    pub set: Option<String>,
    /// The home in use now, as the instance reports it: the field's placeholder.
    pub effective: Option<String>,
}

impl HomeField {
    pub fn display_path(&self) -> &str {
        self.set.as_deref().or(self.effective.as_deref()).unwrap_or("Harness default")
    }

    /// The placeholder of an empty field: the folder in use, or the default in words.
    pub fn placeholder(&self) -> String {
        self.effective.as_ref().map_or_else(|| "Harness default".to_owned(), |e| format!("Default · {e}"))
    }

    /// The one-line summary under the instance: "Home · /home/me/.codex (default)".
    pub fn line(&self) -> String {
        match (&self.set, &self.effective) {
            (Some(s), _) => format!("Home · {s}"),
            (None, Some(e)) => format!("Home · {e} (default)"),
            (None, None) => "Home · harness default".to_owned(),
        }
    }
}

/// A harness-home change that leads to another store, waiting for the user (P300).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HomeConfirm {
    /// The target.
    pub target: TargetId,
    /// The instance.
    pub instance: InstanceId,
    /// The home asked for; `None`: back to the harness default.
    pub home: Option<String>,
    /// The home in use now, as the target said.
    pub current: Option<String>,
    /// The home asked for, as the target resolved it.
    pub next: Option<String>,
}

impl HomeConfirm {
    /// The question.
    pub fn text(&self) -> String {
        let next = self.next.clone().or_else(|| self.home.clone()).unwrap_or_else(|| "the harness default".to_owned());
        let current = self.current.clone().unwrap_or_else(|| "the current home".to_owned());
        format!(
            "{next} is another store than {current}. This instance's threads stay with {current} and show as unavailable until the home is changed back. Change the home?"
        )
    }

    pub fn dialog(&self, unavailable: Option<String>) -> crate::dialog_view::DialogView {
        use crate::dialog_view::{Action, Block, DialogView, DialogWidth};

        let mut dialog = DialogView::new("providerHome", "Change harness home?", DialogWidth::Confirm);
        dialog.body.push(Block::prose(self.text()));
        dialog.actions.push(Action::primary("change", "Change home").explicit(true).disabled(unavailable));
        let mut cancel = Action::cancel();
        "Keep current".clone_into(&mut cancel.label);
        dialog.actions.push(cancel);
        dialog
    }
}

pub const PROVIDER_CONNECTION: &str = "Connection";
pub const ADD_PROVIDER_INSTANCE: &str = "Add instance";
pub const PROVIDER_OFFLINE_CAPTION: &str = "Not connected · showing what was last read.";
pub const NO_PROVIDER_KIND: &str = "This target has not reported a harness kind.";
pub const PROVIDER_DISCOVERY: &str = "Automatic session discovery";
pub const PROVIDER_DISCOVERY_CAPTION: &str = "Look for sessions started directly in the target’s harnesses.";
pub const PROVIDER_DISCOVERY_PENDING: &str = "Wait for the current change to finish.";
pub const PROVIDER_DISCOVERY_LOADING: &str = "Reading session discovery…";
pub const PROVIDER_DISCOVERY_UNAVAILABLE: &str = "Session discovery settings require an updated target daemon.";

pub const PROVIDER_TOOLS: &str = "Offer HIRD tools outside HIRD";
pub const PROVIDER_TOOLS_CAPTION: &str = "Edits this harness’s own configuration.";
pub const PROVIDER_TRUST: &str = "Trust folders HIRD works in";
pub const PROVIDER_TRUST_CAPTION: &str = "Trust project folders when HIRD starts a thread there.";
/// "When the limit is reached" (P630), drawn as a switch: off is **Do nothing**.
pub const PROVIDER_LIMIT: &str = "Resume when the limit resets";
pub const PROVIDER_LIMIT_CAPTION: &str = "When this account reaches its usage limit, a thread it stopped resumes once at the reset. Off: do nothing.";
pub const PROVIDER_HOME: &str = "Harness home";
pub const PROVIDER_ADD_LABEL: &str = "Add";
pub const PROVIDER_CANCEL_LABEL: &str = "Cancel";
pub const PROVIDER_ADD_REQUIREMENT: &str = "Choose a kind and enter a name, socket, or harness home.";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ProviderFieldId {
    Kind,
    Name,
    Socket,
    Home,
}

impl ProviderFieldId {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Kind => "kind",
            Self::Name => "name",
            Self::Socket => "socket",
            Self::Home => "home",
        }
    }
}

#[derive(Clone, Copy)]
pub struct ProviderField {
    pub id: ProviderFieldId,
    pub label: &'static str,
    pub placeholder: &'static str,
    pub compact_label: &'static str,
    pub compact_placeholder: &'static str,
}

pub const PROVIDER_KIND_FIELD: ProviderField = ProviderField {
    id: ProviderFieldId::Kind, label: "Kind", placeholder: "Choose a kind",
    compact_label: "Kind", compact_placeholder: "",
};

const PROVIDER_ADD_TEXT_FIELDS: [ProviderField; 3] = [
    ProviderField { id: ProviderFieldId::Name, label: "Name", placeholder: "Optional",
        compact_label: "Name (optional)", compact_placeholder: "Name" },
    ProviderField { id: ProviderFieldId::Socket, label: "Socket", placeholder: "/path/to/control.sock",
        compact_label: "Socket (optional)", compact_placeholder: "/path/to/control.sock" },
    ProviderField { id: ProviderFieldId::Home, label: PROVIDER_HOME, placeholder: "Optional",
        compact_label: "Harness home (optional)", compact_placeholder: "Harness default" },
];

pub fn provider_add_text_fields(home_available: bool) -> impl Iterator<Item = ProviderField> {
    PROVIDER_ADD_TEXT_FIELDS.into_iter().filter(move |field| field.id != ProviderFieldId::Home || home_available)
}

pub fn provider_add_ready(kind_selected: bool, values: [&str; 3]) -> bool {
    kind_selected && values.iter().any(|value| !value.trim().is_empty())
}

pub fn provider_attention_title(target: &str) -> String {
    format!("{target} · needs attention")
}

pub fn provider_guidance_label(count: usize) -> String {
    format!("Model guidance · {count} {}", if count == 1 { "model" } else { "models" })
}

pub const PROVIDER_INSTANCE_CONTROLS: [(&str, &str); 3] =
    [("refresh", "Refresh"), ("edit", "Edit"), ("remove", "Remove")];

/// The Providers page for one target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProvidersView {
    /// The target.
    pub target: TargetId,
    /// Its name.
    pub target_name: String,
    /// Not connected: the rows come from the cache.
    pub offline: bool,
    /// Instances.
    pub rows: Vec<InstanceRow>,
    /// The kinds the Add form offers: those this target's (and every known target's) hirdd
    /// reports. Never a list in the window.
    pub kinds: Vec<ProviderKind>,
    /// The kinds whose instances report `configurableHome` (P300): the Add form offers a
    /// harness home for them.
    pub home_kinds: Vec<ProviderKind>,
}

impl ProvidersView {
    pub fn offline_reason(&self) -> Option<String> {
        self.offline.then(|| format!("{} is offline.", self.target_name))
    }
}


fn status_word(s: &ProviderStatus) -> &'static str {
    match s {
        ProviderStatus::Ready => "Ready",
        ProviderStatus::NeedsAuth => "Not signed in",
        ProviderStatus::NotInstalled => "Not installed",
        ProviderStatus::TooOld => "Too old",
        ProviderStatus::Unreachable => "Unreachable",
        ProviderStatus::StartFailed => "Could not start",
        ProviderStatus::AccessDenied => "Access denied",
        ProviderStatus::Disabled => "Disabled",
        ProviderStatus::Probing => "Checking…",
        ProviderStatus::Unknown(_) => "Unknown state",
    }
}

/// The Providers page for `target`.
pub fn providers_view(state: &AppState, target: &TargetId) -> Option<ProvidersView> {
    let t = state.target(target)?;
    let configs = t.instance_configs.as_deref().unwrap_or(&[]);
    let rows = t
        .providers
        .iter()
        .map(|p| {
            let config = configs.iter().find(|c| c.id == p.instance);
            let socket = config.and_then(|c| c.endpoint.as_ref()).and_then(|e| e.socket.as_ref()).map(ToString::to_string);
            let mut facts = Vec::new();
            let version = p.harness_version.clone().unwrap_or_default();
            match &p.backend {
                BackendKind::Daemon => facts.push(format!("daemon {version}").trim().to_owned()),
                BackendKind::Sdk => {
                    if !version.is_empty() {
                        facts.push(version);
                    }
                    facts.push("SDK".to_owned());
                }
                BackendKind::Acp => {
                    if !version.is_empty() {
                        facts.push(version);
                    }
                    facts.push("ACP".to_owned());
                }
                BackendKind::Unknown(b) => facts.push(format!("{b} {version}").trim().to_owned()),
            }
            // SEAM (wire field missing): whether hirdd found the daemon running or started it
            // is not in `ProviderDescriptor`; shown once the descriptor carries it.
            if p.models_complete && !p.models.is_empty() {
                let n = p.models.iter().filter(|m| !m.hidden).count();
                facts.push(format!("{n} model{}", if n == 1 { "" } else { "s" }));
            }
            if let Some(a) = &p.store.account {
                facts.push(format!("account: {a}"));
            }
            // Not installed: how the harness says to install it; HIRD never installs one (P633).
            let detail = maintenance::install_hint(p).or(p.status_message.as_deref());
            let status = match (&p.status, detail) {
                (ProviderStatus::Ready, _) | (_, None) => status_word(&p.status).to_owned(),
                (_, Some(m)) => format!("{} · {m}", status_word(&p.status)),
            };
            let last = state.maintenance.get(&(target.clone(), p.instance.clone()));
            let guidance_editable = p.capabilities.contains(&Capability::ModelBestUse);
            let availability = p.capabilities.contains(&Capability::ModelAvailability);
            let explanations = p.capabilities.contains(&Capability::CommandExplanations);
            let mut model_guidance = Vec::new();
            if guidance_editable || availability || explanations {
                model_guidance.extend(p.models.iter().map(|model| (model, true))
                    .chain(p.disabled_models.iter().map(|model| (model, false)))
                    .map(|(model, enabled)| ModelGuidanceRow {
                        id: model.id.clone(),
                        specific: model.resolved_model.as_ref().unwrap_or(&model.id).clone(),
                        name: model.display_name.clone(),
                        best_use: model.best_use.clone(),
                        guidance_editable,
                        enabled: availability.then_some(enabled),
                        explains_approvals: (explanations && !model.hidden).then(|| p.approval_explanation_model.as_ref() == Some(&model.id)),
                    }));
                if availability {
                    model_guidance.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
                }
            }
            InstanceRow {
                instance: p.instance.clone(),
                name: p.display_name.clone(),
                config_name: config.and_then(|c| c.name.clone()).unwrap_or_default(),
                mark: if p.status == ProviderStatus::Ready { Mark::Done } else if p.status == ProviderStatus::Disabled { Mark::Off } else { Mark::NeedsYou },
                status,
                facts,
                socket,
                editable: config.is_some_and(|c| !c.implicit),
                enabled: config.is_none_or(|c| c.enabled),
                outside_tools: state.outside_tools.contains(&(target.clone(), p.instance.clone())),
                trust_folders: p.capabilities.contains(&Capability::FolderTrust).then(|| config.is_none_or(|c| c.trust_folders != Some(false))),
                resume_at_limit: p.capabilities.contains(&Capability::LimitReached)
                    .then(|| config.is_some_and(|c| c.on_limit == Some(hird_protocol::LimitAction::ResumeAtReset))),
                home: p.capabilities.contains(&Capability::ConfigurableHome).then(|| HomeField {
                    set: config.and_then(|c| c.home.as_ref()).map(ToString::to_string),
                    effective: p.store.home.as_ref().map(ToString::to_string),
                }),
                model_guidance,
                offers: maintenance::offers(p, last.is_some_and(maintenance::MaintenanceState::running), !t.connected()),
                outcome: last.map(maintenance::MaintenanceState::lines).unwrap_or_default(),
                wants_code: t.connected() && last.is_some_and(maintenance::MaintenanceState::wants_code),
            }
        })
        .collect();
    let mut kinds: Vec<ProviderKind> = Vec::new();
    for k in t.providers.iter().map(|p| &p.kind).chain(state.targets.iter().flat_map(|t| t.providers.iter().map(|p| &p.kind))) {
        if !kinds.contains(k) {
            kinds.push(k.clone());
        }
    }
    let mut home_kinds: Vec<ProviderKind> = Vec::new();
    for p in t.providers.iter().filter(|p| p.capabilities.contains(&Capability::ConfigurableHome)) {
        if !home_kinds.contains(&p.kind) {
            home_kinds.push(p.kind.clone());
        }
    }
    Some(ProvidersView { target: target.clone(), target_name: t.entry.name.to_string(), offline: !t.connected(), rows, kinds, home_kinds })
}

/// A kind's label for the Add form: the display name of an instance of that kind without its
/// instance name, else the kind as the target spells it.
pub fn kind_label(state: &AppState, kind: &ProviderKind) -> String {
    state
        .targets
        .iter()
        .flat_map(|t| t.providers.iter())
        .find(|p| &p.kind == kind && p.name.is_none())
        .map_or_else(|| kind.as_str().to_owned(), |p| p.display_name.clone())
}

/// The diagnostics of one target: what the connection and each provider reported.
pub fn diagnostics(state: &AppState, target: &TargetId) -> Vec<(String, String)> {
    let Some(t) = state.target(target) else { return Vec::new() };
    let mut out = vec![
        ("Connection".to_owned(), t.entry.state.status.as_str().to_owned()),
        ("Enabled".to_owned(), if t.entry.enabled { "yes" } else { "no" }.to_owned()),
    ];
    if let Some(d) = &t.entry.state.detail {
        out.push(("Detail".to_owned(), d.clone()));
    }
    if let Some(d) = &t.entry.state.daemon {
        let mut v = d.build.clone();
        if d.older {
            v.push_str(" · older than this HIRD; it will be updated when idle");
        }
        out.push(("hirdd".to_owned(), v));
        if !d.schema_hash_matches {
            out.push(("Schema".to_owned(), "does not match this build".to_owned()));
        }
    }
    out.push(("Threads indexed".to_owned(), state.threads.keys().filter(|k| &k.target == target).count().to_string()));
    if !t.stale_instances.is_empty() {
        out.push(("Incomplete scan".to_owned(), t.stale_instances.iter().map(ToString::to_string).collect::<Vec<_>>().join(", ")));
    }
    for p in &t.providers {
        let mut v = status_word(&p.status).to_owned();
        if let Some(m) = &p.status_message {
            v.push_str(" · ");
            v.push_str(m);
        }
        out.push((p.display_name.clone(), v));
    }
    out
}

/// Explanations run on the card's target. An instance/model pair appears once across
/// connected targets that currently offer it.
pub fn explanation_choices(state: &AppState) -> Vec<(hird_protocol::ExplanationModel, String)> {
    let mut choices = Vec::new();
    for target in state.targets.iter().filter(|t| t.connected()) {
        for provider in &target.providers {
            if provider.status != ProviderStatus::Ready || !provider.capabilities.contains(&Capability::CommandExplanations) { continue; }
            for model in provider.models.iter().filter(|m| !m.hidden) {
                let value = hird_protocol::ExplanationModel { instance: provider.instance.clone(), model: model.id.clone() };
                if !choices.iter().any(|(v, _)| v == &value) {
                    choices.push((value, format!("{} · {}", provider.display_name, model.display_name)));
                }
            }
        }
    }
    choices
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use hird_protocol::attach::TargetEntry;

    use super::{TargetAction, WindowsRow, targets_view};
    use crate::attention::Mark;
    use crate::state::AppState;

    fn windows(state: serde_json::Value, enabled: bool) -> TargetEntry {
        serde_json::from_value(json!({
            "id": "tw", "name": "This PC (Windows)", "transport": { "kind": "windowsInterop", "exe": "/mnt/c/HIRD/hird.exe" },
            "enabled": enabled, "state": state
        }))
        .unwrap()
    }

    fn row(state: serde_json::Value, enabled: bool) -> WindowsRow {
        let mut s = AppState::new();
        let local: TargetEntry =
            serde_json::from_value(json!({ "id": "tl", "name": "Ubuntu", "transport": { "kind": "local" }, "enabled": true, "state": { "status": "connected" } })).unwrap();
        s.set_targets(vec![local, windows(state, enabled)]);
        let v = targets_view(&s);
        assert_eq!(v.local.as_ref().map(|l| l.0.as_str()), Some("tl"), "the distro is this hub's own computer");
        assert!(v.ssh.is_empty() && v.wsl.is_empty());
        assert_eq!(v.windows.len(), 1, "the PC's Windows is listed, not dropped");
        v.windows.into_iter().next().unwrap()
    }

    fn daemon(build: &str, older: bool, can_update: bool) -> serde_json::Value {
        json!({ "build": build, "older": older, "canUpdate": can_update, "schemaHashMatches": true })
    }

    #[test]
    fn tailnet_targets_are_listed_by_host_and_distro_with_their_state() {
        let mut s = AppState::new();
        let entry = |id: &str, name: &str, transport: serde_json::Value, state: serde_json::Value| -> TargetEntry {
            serde_json::from_value(json!({ "id": id, "name": name, "transport": transport, "enabled": true, "state": state })).unwrap()
        };
        s.set_targets(vec![
            entry("t1", "box", json!({ "kind": "tailnet", "node": "nBox", "host": "box.tail0.ts.net" }), json!({ "status": "connected" })),
            entry(
                "t2",
                "Ubuntu on box",
                json!({ "kind": "tailnet", "node": "nBox", "host": "box.tail0.ts.net", "wsl": { "distro": "Ubuntu" } }),
                json!({ "status": "offline", "detail": "box.tail0.ts.net is offline on the tailnet" }),
            ),
            entry("t3", "LAPTOP", json!({ "kind": "tailnet", "node": "nUbu", "host": "ubuntu.tail0.ts.net", "windows": {} }), json!({ "status": "connected" })),
        ]);
        let v = targets_view(&s);
        assert!(v.ssh.is_empty() && v.wsl.is_empty() && v.windows.is_empty(), "tailnet targets are their own group");
        let rows: Vec<_> = v.tailnet.iter().map(|r| (r.address.as_str(), r.line.as_str(), r.actions.clone())).collect();
        assert_eq!(rows, [
            ("box.tail0.ts.net · Tailscale", "Ready", vec![]),
            ("Ubuntu on box.tail0.ts.net · Tailscale", "Offline · box.tail0.ts.net is offline on the tailnet", vec![TargetAction::Retry]),
            ("Windows on LAPTOP · through ubuntu.tail0.ts.net · Tailscale", "Ready", vec![]),
        ]);
        assert_eq!(s.targets[0].transport_word(), Some("Tailscale"));
    }

    fn ssh_entry(status: &str, tailnet_enroll: bool) -> TargetEntry {
        serde_json::from_value(json!({
            "id": "s1", "name": "box", "transport": { "kind": "ssh", "host": "box.example.com" }, "enabled": true,
            "state": { "status": status, "daemon": { "build": "b", "older": false, "canUpdate": false, "schemaHashMatches": true, "tailnetEnroll": tailnet_enroll } }
        }))
        .unwrap()
    }

    fn hub_on_tailnet(known: bool) -> hird_protocol::attach::HubTailnetMachinesResult {
        hird_protocol::attach::HubTailnetMachinesResult {
            interrupted: Vec::new(),
            hub: known.then(|| hird_protocol::TailnetHub { node: "nHub".into(), name: "hub".into() }),
            tailnet: hird_protocol::attach::HubTailnetMachines {
                machines: Vec::new(),
                unavailable: (!known).then(|| "Tailscale is not running on this host.".into()),
            },
        }
    }

    #[test]
    fn use_tailscale_is_offered_only_when_the_target_its_hirdd_and_the_hub_can_switch() {
        use super::SshAction;
        let offered = |s: &AppState| targets_view(s).ssh[0].actions.iter().any(|a| matches!(a, SshAction::UseTailscale));
        let mut s = AppState::new();
        s.set_targets(vec![ssh_entry("connected", true)]);
        assert!(!offered(&s), "the hub did not say it answers hub/tailnet/*");
        assert!(!targets_view(&s).tailnet_targets);
        s.hub.tailnet_targets = true;
        assert!(!offered(&s), "the hub has not said which machine it is yet");
        assert_eq!(targets_view(&s).tailnet_unavailable, None, "nothing to say before it answers");
        s.tailnet.machines = Some(Ok(hub_on_tailnet(false)));
        assert!(!offered(&s), "Tailscale cannot say which node the hub is");
        assert_eq!(targets_view(&s).tailnet_unavailable.as_deref(), Some("Tailscale is not running on this host."));
        s.tailnet.machines = Some(Ok(hub_on_tailnet(true)));
        assert!(offered(&s));
        assert_eq!(targets_view(&s).tailnet_unavailable, None);
        let actions = &targets_view(&s).ssh[0].actions;
        assert!(matches!(actions.last(), Some(SshAction::Remove)), "Remove stays last: {actions:?}");

        s.set_targets(vec![ssh_entry("offline", true)]);
        assert!(!offered(&s), "only a connected target");
        s.set_targets(vec![ssh_entry("connected", false)]);
        assert!(!offered(&s), "its hirdd does not answer tailnet/enroll");

        s.set_targets(vec![ssh_entry("connected", true)]);
        s.tailnet.op = Some(crate::tailnet_targets::TailnetOp {
            op_id: hird_protocol::OpId::new("op-1"), kind: crate::tailnet_targets::TailnetOpKind::Remove,
            target: hird_protocol::TargetId::new("t9"), name: "other".into(), progress: None, outcome: None,
        });
        assert!(targets_view(&s).ssh[0].actions.iter().any(|a| matches!(a, SshAction::UseTailscaleUnavailable(why) if why == super::TAILNET_BUSY)));
    }

    #[test]
    fn a_tailnet_row_carries_what_its_machine_still_needs() {
        let mut s = AppState::new();
        let entry: TargetEntry = serde_json::from_value(json!({ "id": "t1", "name": "box",
            "transport": { "kind": "tailnet", "node": "nBox", "host": "box.tail0.ts.net" }, "enabled": true, "state": { "status": "connected" } })).unwrap();
        s.set_targets(vec![entry]);
        assert!(targets_view(&s).tailnet[0].warnings.is_empty());
        let need = hird_protocol::TailnetNeed { kind: "linger".into(), message: "The service stops when you log out.".into(), command: Some("sudo loginctl enable-linger me".into()) };
        s.tailnet.warnings.insert(hird_protocol::TargetId::new("t1"), vec![need.clone()]);
        assert_eq!(targets_view(&s).tailnet[0].warnings, [need]);
    }

    #[test]
    fn the_pcs_windows_target_is_listed_with_its_state_and_hirdd() {
        let r = row(json!({ "status": "connected", "daemon": daemon("0.1.0+1064", false, false) }), true);
        assert_eq!((r.name.as_str(), r.exe.as_str()), ("This PC (Windows)", "/mnt/c/HIRD/hird.exe"));
        assert_eq!((r.mark, r.line.as_str(), r.enabled), (Mark::Done, "Ready", true));
        assert_eq!(r.daemon.as_deref(), Some("hirdd 0.1.0+1064"));
        assert!(r.actions.is_empty());
    }

    #[test]
    fn an_older_windows_hirdd_offers_update_now_or_says_why_not() {
        let r = row(json!({ "status": "connected", "daemon": daemon("0.1.0+1062", true, true) }), true);
        assert_eq!(r.daemon.as_deref(), Some("hirdd 0.1.0+1062 · older than this HIRD; it is updated when idle"));
        assert_eq!(r.actions, [TargetAction::UpdateNow]);
        let r = row(json!({ "status": "connected", "daemon": daemon("0.1.0+1062", true, false) }), true);
        assert_eq!(r.daemon.as_deref(), Some("hirdd 0.1.0+1062 · older than this HIRD"));
        assert!(matches!(r.actions.as_slice(), [TargetAction::UpdateUnavailable(why)] if !why.is_empty()), "{:?}", r.actions);
        let r = row(json!({ "status": "connecting", "daemon": daemon("0.1.0+1062", true, true),
            "update": { "from": "0.1.0+1062", "to": "0.1.0+1064", "phase": "updating" } }), true);
        assert_eq!(r.daemon.as_deref(), Some("hirdd 0.1.0+1062 · updating to 0.1.0+1064…"));
        assert!(r.actions.is_empty(), "nothing to retry or update while it updates");
        let r = row(json!({ "status": "connected", "daemon": daemon("0.1.0+1062", true, true),
            "update": { "from": "0.1.0+1062", "to": "0.1.0+1064", "phase": "stuck", "detail": "hirdd 0.1.0+1062 started again" } }), true);
        assert_eq!(r.daemon.as_deref(), Some("hirdd 0.1.0+1062 · hirdd 0.1.0+1062 started again"));
        assert_eq!(r.actions, [TargetAction::UpdateNow], "Update now stays the user's choice");
    }

    #[test]
    fn an_offline_windows_target_offers_retry_and_an_off_one_only_its_switch() {
        let r = row(json!({ "status": "offline", "detail": "HIRD for Windows was not found at /mnt/c/HIRD/hird.exe" }), true);
        assert_eq!(r.mark, Mark::Offline);
        assert_eq!(r.line, "Offline · HIRD for Windows was not found at /mnt/c/HIRD/hird.exe");
        assert_eq!(r.actions, [TargetAction::Retry]);
        assert_eq!(r.daemon, None);
        let r = row(json!({ "status": "disabled" }), false);
        assert_eq!((r.mark, r.line.as_str(), r.enabled), (Mark::Off, "Off", false));
        assert!(r.actions.is_empty());
    }
}
