//! The window's application state. Pure data plus the reducers that apply hub messages to it.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use hird_protocol::attach::{ConnectionStatus, DaemonUpdatePhase, TargetEntry, TargetStateParams, TargetTransport};
use hird_protocol::{
    Address, ClientId, Control, EffortId, InstanceId, ItemId, MeshBudgetResult, ModeId, ModelId,
    FsListResult, ProviderDescriptor, ProviderInstanceConfig, SyncToken,
    ThreadForkPreviewResult, TargetId, TargetPath, ThreadEventParams, ThreadId, ThreadSummary,
    ThreadSyncResult, ProjectKind,
};

use crate::hints::{HintChange, Hints, RequestKindWord};
use crate::key::ThreadKey;
use crate::transcript::Transcript;

/// A target as the window knows it.
#[derive(Clone, Debug)]
pub struct TargetRecord {
    /// The hub's entry, including connection state.
    pub entry: TargetEntry,
    pub telemetry: Option<(std::time::Instant, hird_protocol::TargetTelemetry)>,
    /// Provider instances reported by the target (or the cache).
    pub providers: Vec<ProviderDescriptor>,
    /// The thread index token.
    pub sync_token: SyncToken,
    /// Whether a full index has been received at least once.
    pub synced: bool,
    /// The live index has caught up on this connection, so process observations are current.
    pub commands_current: bool,
    /// Instances whose last scan was incomplete.
    pub stale_instances: Vec<InstanceId>,
    /// The providers were read from the connected target in this session (not only from the
    /// cache): the model picker says "updated just now".
    pub providers_fresh: bool,
    /// The stored instance configurations (`providerInstance/list`), once asked for.
    pub instance_configs: Option<Vec<ProviderInstanceConfig>>,
    /// Automatic session discovery advertised by the target, when supported.
    pub session_discovery: Option<bool>,
    /// This connection answered thread/older with MethodNotFound.
    pub older_sessions_unsupported: bool,
    /// Previously visible threads that a full listing has yet to confirm.
    pending_full: Option<BTreeSet<ThreadId>>,
}

impl TargetRecord {
    /// A record for a hub entry.
    pub fn new(entry: TargetEntry) -> Self {
        Self {
            entry,
            telemetry: None,
            providers: Vec::new(),
            sync_token: SyncToken::default(),
            synced: false,
            commands_current: false,
            stale_instances: Vec::new(),
            providers_fresh: false,
            instance_configs: None,
            session_discovery: None,
            older_sessions_unsupported: false,
            pending_full: None,
        }
    }

    /// Whether the target is connected now.
    pub fn connected(&self) -> bool {
        self.entry.state.status == ConnectionStatus::Connected
    }

    /// Whether the hub runs on this target's machine (its transport is `local`): shown as a
    /// "hub here" badge, never in the name, which stays when the hub moves (P441).
    pub fn hosts_hub(&self) -> bool {
        matches!(self.entry.transport, TargetTransport::Local(_))
    }

    /// Why the target is off, when the hub said: "Turned off when the hub moved to box: …"
    /// (P441). Every view that shows the target shows this instead of a bare "off"/"offline".
    pub fn off_detail(&self) -> Option<&str> {
        let off = !self.entry.enabled || self.entry.state.status == ConnectionStatus::Disabled;
        self.entry.state.detail.as_deref().filter(|d| off && !d.trim().is_empty())
    }

    /// Whether the hub is restarting this target's daemon for an update.
    pub fn daemon_updating(&self) -> bool {
        self.entry.enabled && self.entry.state.update.as_ref().is_some_and(|u| u.phase == DaemonUpdatePhase::Updating)
    }

    /// "SSH", "WSL", "Windows", "Tailscale", or nothing for the local machine — for the
    /// origin row.
    pub fn transport_word(&self) -> Option<&'static str> {
        match &self.entry.transport {
            TargetTransport::Ssh(_) => Some("SSH"),
            TargetTransport::Tailnet(_) => Some("Tailscale"),
            TargetTransport::Wsl(_) => Some("WSL"),
            // The PC's Windows side, seen from a hub that moved into its WSL.
            TargetTransport::WindowsInterop(_) => Some("Windows"),
            TargetTransport::Local(_) | TargetTransport::Unknown(_) => None,
        }
    }

    /// The instance descriptor.
    pub fn provider(&self, instance: &InstanceId) -> Option<&ProviderDescriptor> {
        self.providers.iter().find(|p| &p.instance == instance)
    }
}

/// A thread in the index.
#[derive(Clone, Debug)]
pub struct ThreadRecord {
    /// The summary as last reported.
    pub summary: ThreadSummary,
    /// Ordering stamp, compared with the hints' stamp to pick the fresher source.
    pub stamp: u64,
}

/// How an image chip will be sent, when the user chose.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SendAs {
    /// As image input.
    Image,
    /// As a file path.
    File,
}

pub use crate::attachments::DraftAttachment;

/// Unsent composer content.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Draft {
    /// The text.
    pub text: String,
    /// Attachments.
    pub attachments: Vec<DraftAttachment>,
    /// Inline selection tokens and the plain text to send for each.
    pub excerpts: Vec<DraftExcerpt>,
}

/// A removable code or diff selection referenced by this draft.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DraftExcerpt {
    /// Unique inline text shown at the insertion point.
    pub token: String,
    /// Compact source path and range.
    pub label: String,
    /// Fenced selection that replaces the token at send time.
    pub formatted: String,
}

impl Draft {
    /// Insert a selection at a Unicode scalar caret position.
    pub fn insert_excerpt(&mut self, caret: usize, label: String, formatted: String) {
        let mut token = format!("⟦{label}⟧");
        let mut n = 1;
        while self.text.contains(&token) || self.excerpts.iter().any(|e| e.token == token) {
            n += 1;
            token = format!("⟦{label} · {n}⟧");
        }
        let at = self.text.char_indices().nth(caret).map_or(self.text.len(), |(i, _)| i);
        self.text.insert_str(at, &token);
        self.excerpts.push(DraftExcerpt {token,label,formatted});
    }

    /// Expand tokens against the original draft only, so selected code stays literal.
    pub fn message_text(&self) -> String {
        let mut rest = self.text.as_str();
        let mut out = String::new();
        while let Some((at, excerpt)) = self.excerpts.iter().filter(|e| !e.token.is_empty())
            .filter_map(|e| rest.find(&e.token).map(|at| (at, e))).min_by_key(|(at, _)| *at) {
            out.push_str(&rest[..at]);
            out.push_str(&excerpt.formatted);
            rest = &rest[at + excerpt.token.len()..];
        }
        out.push_str(rest);
        out
    }

    /// Remove an excerpt and its references from the composer.
    pub fn remove_excerpt(&mut self, token: &str) {
        self.text = self.text.replace(token, "");
        self.excerpts.retain(|e| e.token != token);
    }

    /// No text and no attachments: nothing to keep.
    pub fn is_empty(&self) -> bool {
        self.text.is_empty() && self.attachments.is_empty()
    }
}

/// A thread that has not sent its first message: host-only.
#[derive(Clone, Debug, PartialEq)]
pub struct NewThreadDraft {
    /// Local id.
    pub id: u64,
    /// The target, once a project or its machine has been chosen.
    pub target: Option<TargetId>,
    /// The chosen project.
    pub project: Option<String>,
    /// The working directory (the project's folder in the chosen checkout).
    pub cwd: Option<TargetPath>,
    /// The chosen instance.
    pub instance: Option<InstanceId>,
    /// The chosen model.
    pub model: Option<ModelId>,
    /// The chosen effort.
    pub effort: Option<EffortId>,
    /// The chosen mode; `None` means the harness's own default.
    pub mode: Option<ModeId>,
    /// Start the first turn in the harness’s native Plan Mode.
    pub plan_mode: bool,
    /// Fast mode (D125), offered only when the chosen model has it.
    pub fast: bool,
    pub ultrafast: bool,
    /// "Fast mode is off …": a quiet note after a model change turned fast mode off.
    pub fast_note: Option<String>,
    /// Composer content.
    pub draft: Draft,
    /// A schedule draft (P627): the *when* and run mode in front of the sentence; its primary
    /// button saves the schedule instead of starting a thread.
    pub schedule: Option<crate::schedules::ScheduleForm>,
    /// The threads this one is started to orchestrate (**Orchestrate these agents**): sent as
    /// `thread/start`'s `peers`, so they are its contacts from the start.
    pub peers: Vec<hird_protocol::Address>,
    /// The thread's main view: `Some(Dashboard)` from **New ▸ Dashboard** (sent as
    /// `thread/start`'s `surface`); `None`: the chat.
    pub surface: Option<hird_protocol::ThreadSurface>,
}

/// Selections for the next message of a started thread (sent as overrides on `turn/start`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NextSettings {
    /// Model override.
    pub model: Option<ModelId>,
    /// Effort override.
    pub effort: Option<EffortId>,
    /// Mode override.
    pub mode: Option<ModeId>,
    /// Fast mode on or off (D125); `None` keeps the thread's own setting.
    pub fast: Option<bool>,
    pub ultrafast: Option<bool>,
    /// "Fast mode is off …": a quiet note after a model change turned fast mode off.
    pub fast_note: Option<String>,
}

/// What fills the centre of the window.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Selection {
    /// Nothing yet.
    #[default]
    None,
    /// A thread.
    Thread(ThreadKey),
    /// A new-thread draft.
    NewThread(u64),
    /// Settings (a full-window page; the app keeps which page is open).
    Settings,
}

/// "index-rebuild needs an approval · Ctrl+J to go there".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Arrival {
    /// The thread.
    pub key: ThreadKey,
    /// What arrived.
    pub kind: RequestKindWord,
}

/// The sidebar search, answered by the hub across every cached target.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FindState {
    /// The query these results are for.
    pub query: String,
    /// Still asking.
    pub loading: bool,
    /// Matches so far (pages appended), as thread keys.
    pub results: Vec<ThreadKey>,
    /// More pages: the cursor to ask with.
    pub cursor: Option<String>,
    /// Total matches.
    pub total: u32,
    /// The failure, shown as-is.
    pub error: Option<String>,
}

/// Whether a chat's agent may start and message other threads without asking.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AgentsPolicy {
    /// Ask for permission (the default for a new chat).
    #[default]
    Ask,
    /// Allow without asking.
    Allow,
}

/// How `hub/hello` ended.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum HelloOutcome {
    /// Not answered yet.
    #[default]
    Pending,
    /// The peer answered, but this window could not attach.
    Rejected(String),
    /// The same build: attached.
    Attached,
    /// The window is newer than the running hub: ask it to shut down (`hub/shutdown`) and
    /// start this build's hub.
    HubOutdated {
        /// The running hub's build.
        hub_build: String,
    },
    /// The window is older than the running hub: tell the user to update HIRD, and attach
    /// to nothing.
    WindowOutdated {
        /// The hub's message, shown as-is.
        message: String,
    },
}

impl HubState {
    pub fn recovering(&self) -> bool {
        self.reconnecting || self.link_checking
    }

    /// The Retry surface supersedes the composer's single quiet progress line.
    pub fn connection_hint(&self) -> Option<&'static str> {
        if self.offer_recovery { None }
        else if self.reconnecting { Some("Reconnecting to the hub…") }
        else if self.link_checking { Some("Checking the connection to the hub…") }
        else { None }
    }
}

/// The hub attachment.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HubState {
    /// `hub/hello` completed with the same build.
    pub attached: bool,
    /// The attached hub knows how to redirect the opening viewer's RDP time zone (P741).
    pub desktop_time_zone: bool,
    /// The attached hub supports reviewed family archive and restore.
    pub thread_family_retention: bool,
    /// The hub can coordinate native Delete and keep orphan threads.
    pub thread_family_delete: bool,
    /// The hub automatically settles threads when a newly observed PR merges.
    pub auto_settle_on_pr_merge: bool,
    pub diagnostic_telemetry: Option<bool>,
    pub diagnostic_request: Option<u32>,
    pub agent_call_policy: hird_protocol::AgentCallPolicy,
    /// How long an agent call rings before it counts as unanswered (seconds); `None` from a hub
    /// that does not offer the setting.
    pub agent_call_ring_secs: Option<u32>,
    pub agent_call_quiet_periods: Vec<hird_protocol::AgentCallQuietPeriod>,
    pub time_zone: Option<String>,
    pub effective_time_zone: Option<String>,
    pub thread_wake: bool,
    /// The hub keeps "Tell me when it finishes" (P629, `hub/hello`'s `finishNotice`).
    pub finish_notice: bool,
    /// The hub lists the other machines of its tailnet for **Transfer hub** (`hub/hello`'s
    /// `tailnetMachines`, P632).
    pub tailnet_machines: bool,
    /// The hub answers `hub/tailnet/*` (`hub/hello`'s `tailnetTargets`): **Use Tailscale**,
    /// **Add machine…** and tailnet **Remove** (docs/decisions/tailnet-transport.md).
    pub tailnet_targets: bool,
    /// The hub answers `hub/tailnet/plan` and `hub/tailnet/migrate` (`hub/hello`'s
    /// `tailnetMigrate`): **Move to Tailscale**, and **Back to SSH** on moved targets.
    pub tailnet_migrate: bool,
    /// The hub supports durable sending-device stamps.
    pub message_source: bool,
    /// A lost attach is being replaced. The last target and transcript state stays visible.
    pub reconnecting: bool,
    /// The attach link's probe has gone unanswered a while (P618): the window says it is
    /// checking the connection until a byte arrives or the link is given up.
    pub link_checking: bool,
    /// The controller has exhausted quiet automatic recovery.
    pub offer_recovery: bool,
    /// How `hub/hello` ended.
    pub outcome: HelloOutcome,
    /// The hub's build.
    pub build: Option<String>,
    /// The hub install's stable id and its machine's name (`hub/hello`), once attached; `None`
    /// from an older hub.
    pub hub_id: Option<String>,
    pub host_name: Option<String>,
    /// Attach addresses of previous hosts, reported by the current hello.
    pub moved_from: Vec<String>,
    /// What runs the hub (`hub/hello`'s `hubKind`), from the last hello, also one that found
    /// another build. `None`: an older hub did not say.
    pub hub_kind: Option<hird_protocol::attach::HubKind>,
    /// The last error the hub reported, for the footer.
    pub last_error: Option<String>,
    /// The old hub answered `hub/shutdown` (it is exiting).
    pub shutdown_answered: bool,
    /// Whether the hub keeps running and starts at login (`hub/settings/get`), once known.
    pub always: Option<bool>,
    pub explanations: hird_protocol::ExplanationModels,
    pub notifications: hird_protocol::attach::NotificationSettings,
    /// The hub's request reminder as a list (`hub/notifications/subscribe`), for a client that
    /// draws its own notifications; `None` until subscribed (and from a hub without it).
    pub request_feed: Option<hird_protocol::attach::RequestFeed>,
    /// Latest activity snapshot, absent until a supporting hub sends one.
    pub activity: Option<hird_protocol::attach::ActivityCounts>,
    /// "Allow the Android client over Tailscale" (`tailscaleAttach`), once known.
    pub tailscale_attach: Option<bool>,
    /// Targets whose first thread index (`thread/sync`) has not answered since `hub/hello`:
    /// until it is empty, "no threads" may only mean "not loaded yet" (no first run).
    pub index_pending: std::collections::BTreeSet<TargetId>,
    /// A full inbox snapshot has been applied on this attach.
    pub inbox_loaded: bool,
    /// Whether the hub is listening on Tailscale now, as a line for Settings
    /// (`hub/settings/get`, then `hub/tailscale/status`).
    pub tailscale_status: Option<String>,
    /// An update of the hub's computer (`hub/update/request`): the one this client asked for,
    /// or, in a window on that computer, one the phone asked for.
    pub host_update: Option<HostUpdate>,
    /// Where the hub can move (`hub/transfer/candidates`), once asked: every target, with
    /// whether it can take the hub and why not (docs/15-hub-transfer.md).
    pub transfer_candidates: Option<Result<Vec<hird_protocol::attach::HubTransferCandidate>, String>>,
    /// The machines of the hub's tailnet that are not targets yet, from the same answer
    /// (P632). `None` from an older hub, or before it answered.
    pub transfer_tailnet: Option<hird_protocol::attach::HubTailnetMachines>,
    /// The transfer of this hub to another machine, as `hub/transfer/progress` last said.
    pub transfer: Option<HubTransfer>,
    /// The hub moved (`hub/moved`): where it is now. Kept until this client stops.
    pub moved: Option<hird_protocol::attach::HubMoved>,
}

/// A transfer of the hub to another machine (`hub/transfer/start`, then its progress).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HubTransfer {
    pub op_id: Option<hird_protocol::OpId>,
    pub target_id: TargetId,
    pub phase: HubTransferPhase,
    /// Bytes so far and in all while copying.
    pub done: Option<u64>,
    pub total: Option<u64>,
    /// The hub's words about this step, or why it failed.
    pub message: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HubTransferPhase {
    /// Sent; not accepted yet.
    Requesting,
    Checking,
    ConfirmRoutes,
    Installing,
    Copying,
    HandingOver,
    Moved,
    /// Refused or failed (nothing has moved before the hand-over). Never retried by itself.
    Failed,
    /// A phase this build does not know, as the hub named it.
    Other(String),
}

impl HubTransferPhase {
    /// From the wire's phase name.
    pub fn from_wire(phase: &str) -> Self {
        use hird_protocol::attach::hub_transfer as p;
        match phase {
            p::CHECKING => Self::Checking,
            p::CONFIRM_ROUTES => Self::ConfirmRoutes,
            p::INSTALLING => Self::Installing,
            p::COPYING => Self::Copying,
            p::HANDING_OVER => Self::HandingOver,
            p::MOVED => Self::Moved,
            p::FAILED => Self::Failed,
            other => Self::Other(other.to_owned()),
        }
    }

    /// Running: a second transfer is not offered.
    pub fn active(&self) -> bool {
        !matches!(self, Self::Failed | Self::Moved)
    }

    /// The step, for people.
    pub fn label(&self) -> String {
        match self {
            Self::Requesting => "Starting the transfer…".into(),
            Self::Checking => "Checking the machine…".into(),
            Self::ConfirmRoutes => "Some targets will be unreachable".into(),
            Self::Installing => "Installing HIRD there…".into(),
            Self::Copying => "Copying the hub's data…".into(),
            Self::HandingOver => "Handing over…".into(),
            Self::Moved => "The hub has moved.".into(),
            Self::Failed => "The transfer failed. Nothing has moved.".into(),
            Self::Other(phase) => phase.clone(),
        }
    }
}

/// An update of the hub's computer to another HIRD build (docs/install.md#updating-from-the-phone).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostUpdate {
    /// The build being installed.
    pub build: String,
    pub phase: HostUpdatePhase,
    /// This client asked for it (the phone); otherwise another client did.
    pub requested_here: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostUpdatePhase {
    /// Sent; the hub is looking for the release.
    Requesting,
    Downloading { done: u64, total: u64 },
    /// The installer is running on the computer.
    Installing,
    /// The connection dropped while installing: the computer is updating; the client attaches
    /// again by itself.
    Restarting,
    /// Refused or failed, with why. Nothing is tried again without a new tap.
    Failed(String),
    /// The host reported completion after the hub restarted.
    Succeeded(String),
    /// A phase this build does not know, as the hub named it.
    Other(String),
}

impl HostUpdatePhase {
    /// Running: a second tap is not offered, and a lost connection is attached again.
    pub fn active(&self) -> bool {
        !matches!(self, Self::Failed(_) | Self::Succeeded(_))
    }
}

/// A line for Settings from the hub's Tailscale attach status (`{ state, addresses, login,
/// reason }`). `None` when the setting is off.
pub fn tailscale_status_line(status: &serde_json::Value) -> Option<String> {
    let text = |k: &str| status.get(k).and_then(serde_json::Value::as_str).unwrap_or_default().to_owned();
    match status.get("state").and_then(serde_json::Value::as_str)? {
        "starting" => Some("Looking for Tailscale on this computer…".to_owned()),
        "listening" => {
            let addresses: Vec<&str> = status.get("addresses").and_then(serde_json::Value::as_array).map(|a| a.iter().filter_map(serde_json::Value::as_str).collect()).unwrap_or_default();
            let retrying: Vec<String> = status
                .get("retrying")
                .and_then(serde_json::Value::as_array)
                .map(|r| {
                    r.iter()
                        .filter_map(|r| {
                            let address = r.get("address")?.as_str()?;
                            Some(match r.get("reason").and_then(serde_json::Value::as_str).filter(|w| !w.is_empty()) {
                                Some(why) => format!("{address} ({why})"),
                                None => address.to_owned(),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            if retrying.is_empty() {
                return Some(format!("Listening on {} for devices signed in to Tailscale as {}.", addresses.join(", "), text("login")));
            }
            // Degraded: some of this host's Tailscale addresses are not bound yet.
            let family = |v6: bool| addresses.iter().all(|a| a.parse::<std::net::SocketAddr>().is_ok_and(|a| a.is_ipv6() == v6));
            let only = if family(true) { "IPv6 only".to_owned() } else if family(false) { "IPv4 only".to_owned() } else { format!("{} only", addresses.join(", ")) };
            Some(format!(
                "Listening on {only} — retrying {}. Devices signed in to Tailscale as {} can attach on {}.",
                retrying.join(", "),
                text("login"),
                addresses.join(", ")
            ))
        }
        "unavailable" => Some(format!("Not available: {} HIRD keeps trying, at least every minute.", text("reason"))),
        _ => None,
    }
}

/// A `thread/forkPreview` in flight or answered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ForkPreviewState {
    /// Asked; no answer yet.
    Loading,
    /// The target's answer.
    Ready(ThreadForkPreviewResult),
    /// The request failed; the message is shown as-is.
    Failed(String),
}

/// An `fs/list` in flight or answered.
/// Where a `project/clone` this window asked for stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CloneStatus {
    /// Sent; the target is cloning.
    Running,
    /// The project exists.
    Done,
    /// It did not happen, or (`unknown`) it is not known whether it did. `shown`: the dialog
    /// that sent it has shown it (else it becomes a notice once nobody follows it).
    Failed { message: String, unknown: bool, shown: bool },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FsListingState {
    /// Asked; no answer yet.
    Loading,
    /// The listing.
    Ready(FsListResult),
    /// The request failed; the message is shown as-is.
    Failed(String),
}

/// Metadata recorded by [`AppState::upsert_summary`] when a single existing thread's summary
/// is updated in place, enabling O(1) / O(log N) incremental sidebar cache updates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SummaryDelta {
    pub key: ThreadKey,
    pub attention_unchanged: bool,
    pub structure_unchanged: bool,
    pub updated_at_changed: bool,
}

/// Everything the window shows, as data.
///
/// No interior mutability, anywhere inside (`Cell`, `RefCell`, locks, atomics): the client holds
/// it as a [`crate::tracked::Tracked`], whose revision only sees changes made through `&mut`,
/// and the window's caches trust that revision (docs/07-ui.md, "Rendering and memory").
#[derive(Clone, Debug, Default)]
pub struct AppState {
    /// Incremented only by [`AppState::upsert_summary`], paired with `Tracked::sidebar_revision`
    /// to prove that a single in-place summary update was the sole mutation since the last cache.
    pub summary_update_seq: u64,
    /// Details of the most recent in-place [`AppState::upsert_summary`].
    pub last_summary_update: Option<SummaryDelta>,
    /// The hub.
    pub hub: HubState,
    /// Targets, in the hub's order.
    pub targets: Vec<TargetRecord>,
    /// The thread index across targets.
    pub threads: BTreeMap<ThreadKey, ThreadRecord>,
    /// Every target's dialog inbox and this window's answers to it (P418).
    pub inbox: crate::dialogs::Inboxes,
    /// The dashboard the window watches (docs/19-dashboards.md); at most one.
    pub dashboard: Option<crate::dashboards::DashboardView>,
    pub dialog_files: BTreeMap<crate::dialogs::FileKey, crate::dialogs::SelectedFile>,
    /// Hints per thread.
    pub hints: BTreeMap<ThreadKey, Hints>,
    /// Transcripts held in memory: the open thread plus a small least-recently-used set.
    pub transcripts: BTreeMap<ThreadKey, Transcript>,
    /// Most recent first; bounds `transcripts`.
    pub recent: VecDeque<ThreadKey>,
    /// Orchestration budgets, by root.
    pub budgets: BTreeMap<Address, MeshBudgetResult>,
    /// Budget roots whose target confirmed that the thread is unavailable.
    pub missing_budget_roots: BTreeSet<Address>,
    /// Composer drafts of started threads.
    pub drafts: BTreeMap<ThreadKey, Draft>,
    /// New-thread drafts.
    pub new_threads: Vec<NewThreadDraft>,
    /// The schedules of every target that keeps them (`schedule/list`, `schedule/changed`, P627).
    pub schedules: BTreeMap<TargetId, Vec<hird_protocol::Schedule>>,
    /// Next-message settings per thread.
    pub next_settings: BTreeMap<ThreadKey, NextSettings>,
    /// A queued message being edited in a thread's composer (D166), by thread.
    pub queue_edits: BTreeMap<ThreadKey, crate::queue::QueueEdit>,
    /// The centre.
    pub selection: Selection,
    /// This window's client id, to recognise "answered by you".
    pub client_id: Option<ClientId>,
    /// Requests that arrived while the user was elsewhere.
    pub arrivals: Vec<Arrival>,
    /// The projects of every target (`project/list`, `project/updated`), with window-unique
    /// ids (see [`crate::projects::Project`]).
    pub projects: Vec<crate::projects::Project>,
    /// The checkouts each project's `hirdd` listed (`worktree/list`, P609), by window-unique
    /// project id. Absent: not asked yet.
    pub worktrees: BTreeMap<String, Vec<hird_protocol::WorktreeInfo>>,
    /// The browser on the target (P638): browsers, pairings, threads' tabs, casts.
    pub target_browser: crate::target_browser::TargetBrowserModel,
    /// The New worktree dialog (P609).
    pub new_worktree: Option<crate::worktrees::NewWorktree>,
    pub project_icons: Option<hird_protocol::attach::HubProjectIconListResult>,
    /// `hub/threads/find` results for the sidebar search, when attached to a real hub.
    pub find: Option<FindState>,
    /// Conversation matches, independent of title search.
    pub text_find: Option<crate::client::text_find::TextFindState>,
    /// Ephemeral, per-folder pages from the target's `thread/older`.
    pub sidebar_older: BTreeMap<crate::sidebar_discovery::OlderScope, crate::sidebar_discovery::Older>,
    /// What HIRD did on each SSH target during setup (when, the line it installed): from the
    /// hub's `hub/ssh/records`, per server, shown on every target of that server (window-local
    /// only with the demo hub).
    pub ssh_records: BTreeMap<TargetId, crate::ssh_setup::SetupRecord>,
    /// For a tailnet target whose machine still has the SSH key HIRD installed before **Use
    /// Tailscale** (the hub's record names the target): that server, `(host, port, user)`.
    /// Revoke then goes through the hub over the target's Tailscale connection.
    pub ssh_record_servers: BTreeMap<TargetId, (String, u16, String)>,
    /// SEAM (wire field missing): the per-instance switch "Offer HIRD tools to sessions
    /// started outside HIRD". No wire field or method exists; window-local.
    pub outside_tools: BTreeSet<(TargetId, InstanceId)>,
    /// A mode that bypasses approvals, chosen and waiting for confirmation (screen 30). Never
    /// remembered beyond the one choice.
    pub mode_confirm: Option<crate::mode_confirm::PendingModeConfirm>,
    /// A harness-home change that leads to another store, waiting for the user's
    /// confirmation (P300). Never sent again on its own.
    pub home_confirm: Option<crate::settings::HomeConfirm>,
    /// A harness update or daemon restart waiting for the user's confirmation (P633). Never
    /// sent again on its own.
    pub maintain_confirm: Option<crate::settings::maintenance::MaintenanceConfirm>,
    /// Per (target, instance): the last harness maintenance the user started there (P633),
    /// shown under the instance's row.
    pub maintenance: std::collections::HashMap<(TargetId, InstanceId), crate::settings::maintenance::MaintenanceState>,
    /// SEAM (wire field missing): the WSL master switch (off by default). The hub settings
    /// carry no such field; window-local.
    pub wsl_on: bool,
    /// The installed WSL distros (`hub/wsl/distros`) and the one chosen to add.
    pub wsl_distros: crate::settings::WslDistros,
    /// Tailnet targets: the machines the hub listed, the switch, add or remove under way, and
    /// what each machine still needs (`hub/tailnet/*`).
    pub tailnet: crate::tailnet_targets::TailnetTargets,
    /// `thread/forkPreview` answers, by source thread and destination instance.
    pub fork_previews: BTreeMap<(ThreadKey, InstanceId), ForkPreviewState>,
    /// `fs/list` answers, by target and directory asked for ("" for the home directory).
    pub fs_listings: BTreeMap<(TargetId, String), FsListingState>,
    /// `project/clone` requests from this window, by operation id.
    pub project_clones: BTreeMap<hird_protocol::OpId, CloneStatus>,
    /// Each target's projects folder (cross-machine-projects): `None` inside when it has none.
    /// Absent: not known (an older `hirdd`, or not read yet).
    pub projects_folders: BTreeMap<TargetId, Option<String>>,
    /// Listings asked for again while their last answer stays on screen.
    pub fs_reloading: std::collections::BTreeSet<(TargetId, String)>,
    /// Metadata for the installation's skills, shared across composers.
    pub catalog_skills: Vec<hird_protocol::CatalogSkillInfo>,
    /// Why the hub's skill index could not be read.
    pub catalog_error: Option<String>,
    /// `skills/list` answers, by target, instance and folder (the composer's picker).
    pub skills: BTreeMap<crate::skills::SkillScopeKey, crate::skills::SkillsState>,
    /// An item to scroll to and highlight (navigation from a To/From link or Needs you).
    pub focus_item: Option<(ThreadKey, ItemId)>,
    /// Bounded transcript cache size (open thread excluded).
    pub transcript_capacity: usize,
    /// View preferences per thread — pin, settle, mute, dismiss — kept by the hub on this computer
    /// (D92; filled from `hub/view/get`, see the SEAM in `client::hub_names`). Never read from
    /// the thread summary.
    pub view: BTreeMap<ThreadKey, ViewPref>,
    /// Pull requests of the threads' branches (D119), from `forge/prs` and `forge/prs/changed`.
    pub prs: crate::pr::PrStore,
    /// The Create PR modal (D120), while open.
    pub create_pr: Option<crate::pr::CreatePr>,
    /// Plan rate limits of every account on any target (D161), from the hub.
    pub rate_limits: crate::limits::Accounts,
    /// Request copies (P354): what [`crate::copies`] follows for the open thread.
    pub copies: crate::copies::CopyState,
    /// The user's thread tags: one list for the whole hub, in the user's order (`hub/tags/get`,
    /// `hub/tags/changed`). A thread names its tags in [`ViewPref::tags`].
    pub tags: Vec<crate::tags::Tag>,
    stamp: u64,
}

/// One thread's view preferences.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ViewPref {
    /// Pinned to the top of the list.
    pub pinned: bool,
    /// Settled, independent of pin and mute.
    #[serde(default)]
    pub settled: bool,
    /// Muted.
    pub muted: bool,
    /// Muted until this moment (seconds since the epoch); `None` with `muted`: no end.
    pub muted_until: Option<i64>,
    /// A discovered thread hidden in the window.
    pub dismissed: bool,
    /// A turn ended while no window showed the thread (D114); opening it clears this.
    pub unseen: bool,
    /// A worker retained in the ordinary thread list. Historical attribution remains.
    pub kept_as_thread: bool,
    /// "Tell me when it finishes" (P629): how the hub tells the user; `None`: off.
    #[serde(default)]
    pub finish_notice: Option<hird_protocol::attach::FinishNotice>,
    /// The ids of the user's tags on this thread, in the order they were put on.
    #[serde(default)]
    pub tags: Vec<String>,
}

/// A change to view preferences: only the fields given change.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ViewPatch {
    /// Pin or unpin.
    pub pinned: Option<bool>,
    /// Settle or unsettle.
    pub settled: Option<bool>,
    /// Mute or unmute.
    pub muted: Option<bool>,
    /// Set (or clear, with `Some(None)`) the end of a mute.
    pub muted_until: Option<Option<i64>>,
    /// Dismiss or bring back.
    pub dismissed: Option<bool>,
    /// Mark or clear "finished while nobody looked" (D114).
    pub unseen: Option<bool>,
}

impl AppState {
    /// Empty state.
    pub fn new() -> Self {
        Self { transcript_capacity: 8, ..Self::default() }
    }

    /// A fresh ordering stamp (also a revision number for UI caches).
    pub fn next_stamp(&mut self) -> u64 {
        self.stamp += 1;
        self.stamp
    }

    /// The target record.
    pub fn target(&self, id: &TargetId) -> Option<&TargetRecord> {
        self.targets.iter().find(|t| &t.entry.id == id)
    }

    pub(crate) fn target_mut(&mut self, id: &TargetId) -> Option<&mut TargetRecord> {
        self.targets.iter_mut().find(|t| &t.entry.id == id)
    }

    /// The target's display name.
    pub fn target_name(&self, id: &TargetId) -> String {
        self.target(id).map_or_else(|| id.to_string(), |t| t.entry.name.to_string())
    }

    /// A thread's summary.
    pub fn summary(&self, key: &ThreadKey) -> Option<&ThreadSummary> {
        self.threads.get(key).map(|r| &r.summary)
    }

    /// The model a thread's next message goes to: the one chosen for it, else the one the
    /// harness reports applied, else the summary's — as listed by its instance.
    pub fn next_model_info(&self, key: &ThreadKey) -> Option<&hird_protocol::ModelInfo> {
        let p = self.provider_of(key)?;
        let id = self
            .next_settings
            .get(key)
            .and_then(|n| n.model.as_ref())
            .or_else(|| self.transcripts.get(key).and_then(|t| t.effective.as_ref()).and_then(|e| e.applied.model.as_ref()))
            .or_else(|| self.summary(key).and_then(|s| s.model.as_ref()))?;
        p.find_model(id)
    }

    /// Whether a thread's next turns run in fast mode (D125): the choice made here, else what
    /// the target reports.
    pub fn thread_fast(&self, key: &ThreadKey) -> bool {
        self.next_settings
            .get(key)
            .and_then(|n| n.fast)
            .unwrap_or_else(|| self.summary(key).is_some_and(|s| s.fast))
    }

    pub fn thread_ultrafast(&self, key: &ThreadKey) -> bool {
        self.next_settings.get(key).and_then(|n| n.ultrafast)
            .unwrap_or_else(|| self.summary(key).is_some_and(|s| s.ultrafast == Some(true)))
    }

    /// The provider descriptor of a thread.
    pub fn provider_of(&self, key: &ThreadKey) -> Option<&ProviderDescriptor> {
        let summary = self.summary(key)?;
        self.target(&key.target)?.provider(&summary.instance)
    }

    /// Who may act on a thread: the subscription's report when held, else the summary's.
    /// Unknown is read-only.
    pub fn control(&self, key: &ThreadKey) -> Control {
        if let Some(c) = self.transcripts.get(key).and_then(|t| t.control.clone()) {
            return c;
        }
        self.summary(key).map_or(Control::Unknown("unknown".into()), |s| s.control.clone())
    }

    /// Where a read-only thread is in use.
    pub fn control_holder(&self, key: &ThreadKey) -> Option<String> {
        if let Some(t) = self.transcripts.get(key)
            && t.control.is_some()
        {
            return t.control_holder.clone();
        }
        self.summary(key).and_then(|s| s.control_holder.clone())
    }

    /// Whether an edit, cancel or Send now of this window is in flight for a queued message.
    pub fn queue_busy(&self, key: &ThreadKey, queue_id: &str) -> bool {
        self.transcripts.get(key).is_some_and(|t| t.queue_busy.contains(queue_id))
    }

    /// Only fresh ordinary messages can wait locally for a verified link.
    pub fn can_queue_offline(&self, key: &ThreadKey) -> bool {
        self.hub.hub_id.is_some() && !self.queue_edits.contains_key(key)
            && crate::header::shell_mode(self, key).is_none()
            && !self.drafts.get(key).is_some_and(|d| crate::compose::is_compact_command(&d.text))
    }

    /// Whether this window may send, steer, and answer on a thread.
    pub fn may_act(&self, key: &ThreadKey) -> bool {
        self.control(key).may_act() && !self.target_temporarily_unavailable(&key.target) && self.store_away(key).is_none()
    }

    /// Why the thread cannot be used while its instance leads to another store (P10, P300),
    /// as the target said; `None` when it can.
    pub fn store_away(&self, key: &ThreadKey) -> Option<String> {
        self.summary(key).and_then(|s| s.unavailable.clone())
    }

    /// Whether this window may answer a thread's approvals and questions. As `may_act`, except
    /// for a read-only harness sub-agent (D151): it is held by the agent that started it, but
    /// what it asks is the user's (D162), answered by whoever may act on its parent.
    pub fn may_answer(&self, key: &ThreadKey) -> bool {
        let Some(s) = self.summary(key) else { return self.may_act(key) };
        if s.subagent.is_none() {
            return self.may_act(key);
        }
        if self.store_away(key).is_some() {
            return false;
        }
        let listed_parent = s.spawned_by.as_ref().and_then(|address| self.key_of(address));
        match listed_parent.filter(|parent| parent.target == key.target) {
            Some(parent) => self.may_act(&parent),
            // A hidden or historical parent address does not authorize an answer. The daemon
            // resolves the live native controller independently when this request is sent.
            None => !self.target_temporarily_unavailable(&key.target),
        }
    }

    /// Whether a WSL target is enabled and has no working daemon connection.
    pub fn wsl_disconnected(&self, target: &TargetId) -> bool {
        self.target(target).is_some_and(|t| {
            t.entry.enabled && !t.connected() && matches!(t.entry.transport, TargetTransport::Wsl(_))
        })
    }

    fn target_temporarily_unavailable(&self, target: &TargetId) -> bool {
        self.wsl_disconnected(target) || self.target(target).is_some_and(TargetRecord::daemon_updating)
    }

    /// The distro name when the hub has confirmed that an enabled WSL target is stopped (D96).
    pub fn stopped_distro(&self, target: &TargetId) -> Option<String> {
        let t = self.target(target)?;
        match &t.entry.transport {
            TargetTransport::Wsl(w) if t.entry.enabled && t.entry.state.status == ConnectionStatus::Stopped => Some(w.distro.clone()),
            _ => None,
        }
    }

    /// The selected thread, when a thread is selected.
    pub fn selected_thread(&self) -> Option<&ThreadKey> {
        match &self.selection {
            Selection::Thread(k) => Some(k),
            _ => None,
        }
    }

    /// The key of the thread at a mesh address, when it is in the index.
    pub fn key_of(&self, address: &Address) -> Option<ThreadKey> {
        let key = ThreadKey::from_address(address)?;
        self.threads.contains_key(&key).then_some(key)
    }

    /// Children of each parent address, from every summary's `spawned_by`.
    pub fn children_index(&self) -> BTreeMap<Address, Vec<ThreadKey>> {
        let mut map: BTreeMap<Address, Vec<ThreadKey>> = BTreeMap::new();
        for (key, rec) in &self.threads {
            if let Some(parent) = &rec.summary.spawned_by {
                map.entry(parent.clone()).or_default().push(key.clone());
            }
        }
        map
    }

    // ── reducers ────────────────────────────────────────────────────────────────────────

    /// Replace the target list (from `hub/hello` or `hub/targets/list`).
    pub fn set_targets(&mut self, entries: Vec<TargetEntry>) {
        let mut old: Vec<TargetRecord> = std::mem::take(&mut self.targets);
        for entry in entries {
            match old.iter().position(|t| t.entry.id == entry.id) {
                Some(i) => {
                    let mut rec = old.swap_remove(i);
                    rec.entry = entry;
                    if !rec.connected() {
                        rec.older_sessions_unsupported = false;
                        rec.commands_current = false;
                        rec.telemetry = None;
                    }
                    self.targets.push(rec);
                }
                None => self.targets.push(TargetRecord::new(entry)),
            }
        }
    }

    /// `hub/target/state`.
    pub fn apply_target_state(&mut self, params: TargetStateParams) {
        if let Some(t) = self.target_mut(&params.id) {
            t.entry.state = params.state;
            t.entry.enabled = params.enabled;
            if !t.connected() {
                t.older_sessions_unsupported = false;
                t.commands_current = false;
                t.telemetry = None;
            }
        }
    }

    /// `provider/list` result, or `provider/updated`.
    pub fn apply_providers(&mut self, target: &TargetId, providers: Vec<ProviderDescriptor>, replace: bool) {
        let Some(t) = self.targets.iter_mut().find(|t| &t.entry.id == target) else { return };
        if replace {
            t.providers = providers;
        } else {
            for p in providers {
                match t.providers.iter_mut().find(|x| x.instance == p.instance) {
                    Some(slot) if slot.revision <= p.revision => *slot = p,
                    Some(_) => {}
                    None => t.providers.push(p),
                }
            }
        }
        let is_off = |instance: &InstanceId, model: &ModelId| {
            t.providers.iter().find(|p| &p.instance == instance).is_some_and(|p| p.model_is_off(model))
        };
        for draft in self.new_threads.iter_mut().filter(|d| d.target.as_ref() == Some(target)) {
            if draft.instance.as_ref().zip(draft.model.as_ref()).is_some_and(|(i, m)| is_off(i, m)) {
                draft.model = None;
                draft.effort = None;
                draft.fast = false;
                draft.ultrafast = false;
                draft.fast_note = None;
            }
        }
        for (key, next) in self.next_settings.iter_mut().filter(|(key, _)| &key.target == target) {
            if let Some(thread) = self.threads.get(key)
                && next.model.as_ref().is_some_and(|m| is_off(&thread.summary.instance, m))
            {
                next.model = None;
                next.effort = None;
                next.fast = None;
                next.ultrafast = None;
                next.fast_note = None;
            }
        }
    }

    /// A summary changed or appeared.
    pub fn upsert_summary(&mut self, target: &TargetId, summary: ThreadSummary) {
        if !self.missing_budget_roots.is_empty() {
            self.missing_budget_roots.remove(&Address::new(target, &summary.id));
        }
        let stamp = self.next_stamp();
        let key = ThreadKey::new(target.clone(), summary.id.clone());
        let delta = if let Some(prev) = self.threads.get(&key) {
            let old = &prev.summary;
            let attention_unchanged = !self.hints.contains_key(&key)
                && (self.budgets.is_empty() || !self.budgets.contains_key(&key.address()))
                && old.state == summary.state
                && old.control == summary.control
                && old.subagent == summary.subagent
                && old.reports_to_parent == summary.reports_to_parent
                && old.spawned_by == summary.spawned_by
                && old.unavailable == summary.unavailable;
            let structure_unchanged = attention_unchanged
                && old.archived == summary.archived
                && old.resource_incident == summary.resource_incident
                && old.root == summary.root
                && old.origin_kind == summary.origin_kind
                && old.turn_active == summary.turn_active
                && old.cwd == summary.cwd
                && old.project == summary.project
                && old.worktree == summary.worktree
                && old.branch == summary.branch
                && old.repo == summary.repo
                && old.placement == summary.placement;
            let updated_at_changed = old.updated_at != summary.updated_at;
            Some(SummaryDelta { key: key.clone(), attention_unchanged, structure_unchanged, updated_at_changed })
        } else {
            None
        };
        if delta.as_ref().is_none_or(|d| !d.structure_unchanged) {
            self.copies.dirty = true;
        }
        self.summary_update_seq = self.summary_update_seq.wrapping_add(1);
        self.last_summary_update = delta;
        self.threads.insert(key, ThreadRecord { summary, stamp });
    }

    /// A thread is gone.
    pub fn remove_thread(&mut self, key: &ThreadKey) {
        self.copies.dirty = true;
        self.threads.remove(key);
        self.hints.remove(key);
        // follow_copies releases any window subscription after the index changes.
        self.copies.detached.remove(key);
        self.copies.shown.retain(|(k, _)| k != key);
        self.copies.answered_in.retain(|(k, _), _| k != key);
        self.transcripts.remove(key);
        self.recent.retain(|k| k != key);
    }

    /// Show each page as it arrives. A full listing removes unconfirmed cached rows at the end.
    /// Live notifications can overtake a bulk reply and take precedence over its rows.
    pub(crate) fn apply_sync(&mut self, target: &TargetId, result: ThreadSyncResult, live: &BTreeSet<ThreadId>) {
        let previous = result.full.then(|| self.threads.keys().filter(|key| &key.target == target).map(|key| key.thread.clone()).collect());
        let Some(t) = self.target_mut(target) else { return };
        t.sync_token = result.token;
        t.stale_instances = result.stale_instances;
        if let Some(previous) = previous {
            t.pending_full = Some(previous);
        }
        if let Some(missing) = &mut t.pending_full {
            for id in result.changed.iter().map(|s| &s.id).chain(live) {
                missing.remove(id);
            }
        }
        let missing = if result.more {
            None
        } else {
            t.synced = true;
            t.pending_full.take()
        };
        for s in result.changed {
            if !live.contains(&s.id) {
                self.upsert_summary(target, s);
            }
        }
        for id in result.removed.into_iter().chain(missing.into_iter().flatten()) {
            if !live.contains(&id) {
                self.remove_thread(&ThreadKey::new(target.clone(), id));
            }
        }
    }

    /// A `thread/event` for any thread: updates its hints always, and its transcript when held.
    pub fn apply_thread_event(&mut self, target: &TargetId, event: &ThreadEventParams) {
        let key = ThreadKey::new(target.clone(), event.thread_id.clone());
        let stamp = self.next_stamp();
        self.copies.dirty |= match &event.event {
            hird_protocol::ThreadEvent::RequestChanged(_) => true,
            hird_protocol::ThreadEvent::ItemStarted(e) | hird_protocol::ThreadEvent::ItemCompleted(e) => matches!(e.item.body, hird_protocol::ItemBody::Request(_)),
            hird_protocol::ThreadEvent::ItemUpdated(e) => matches!(e.item.body, hird_protocol::ItemBody::Request(_)),
            _ => false,
        };
        let change: HintChange = self.hints.entry(key.clone()).or_default().apply(event, stamp);
        if let Some(kind) = change.arrived
            && self.selected_thread() != Some(&key)
            && self.may_answer(&key)
        {
            self.arrivals.retain(|a| a.key != key);
            self.arrivals.push(Arrival { key: key.clone(), kind });
        }
        if let Some(t) = self.transcripts.get_mut(&key) {
            t.apply(event, stamp);
        }
    }

    /// The budget of an orchestration.
    pub fn apply_budget(&mut self, result: MeshBudgetResult) {
        self.budgets.insert(result.root.clone(), result);
    }

    /// Mark a thread as recently opened, evicting old transcripts beyond the capacity. Returns
    /// the evicted threads whose transcripts were dropped: the caller lets go of their
    /// subscriptions, or the hub would go on sending their events.
    pub fn touch(&mut self, key: &ThreadKey) -> Vec<ThreadKey> {
        self.recent.retain(|k| k != key);
        self.recent.push_front(key.clone());
        let mut evicted = Vec::new();
        while self.recent.len() > self.transcript_capacity + 1 {
            let Some(index) = self.recent.iter().rposition(|k| self.selected_thread() != Some(k)
                && !self.copies.sources.contains(k) && k != key) else { break };
            if let Some(old) = self.recent.remove(index) {
                if self.transcripts.remove(&old).is_some() {
                    evicted.push(old.clone());
                }
                self.copies.shown.retain(|(k, _)| k != &old);
                self.copies.answered_in.retain(|(k, _), _| k != &old);
                self.copies.detached.remove(&old);
            }
        }
        evicted
    }

    /// Whether a thread is muted at `now`: muted with no end, or until a moment still ahead.
    /// (A timed mute needs no timer: it simply stops applying.)
    pub fn is_muted(&self, key: &ThreadKey, now: i64) -> bool {
        self.view.get(key).is_some_and(|v| v.muted && v.muted_until.is_none_or(|u| now < u))
    }

    /// When a thread's timed mute ends, if it is muted until a moment.
    pub fn muted_until(&self, key: &ThreadKey, now: i64) -> Option<i64> {
        self.view.get(key).filter(|_| self.is_muted(key, now)).and_then(|v| v.muted_until)
    }

    /// The nearest moment after `now` at which a timed mute ends: the window schedules one
    /// repaint for it, so the row comes back on time without repainting meanwhile.
    pub fn next_unmute(&self, now: i64) -> Option<i64> {
        self.view.values().filter(|v| v.muted).filter_map(|v| v.muted_until).filter(|u| *u > now).min()
    }

    /// Whether a thread is pinned (a view preference kept by the hub).
    pub fn is_pinned(&self, key: &ThreadKey) -> bool {
        self.view.get(key).is_some_and(|v| v.pinned)
    }

    /// A thread's tags that are still in the list, in the order they were put on.
    pub fn thread_tags(&self, key: &ThreadKey) -> Vec<&crate::tags::Tag> {
        let Some(v) = self.view.get(key) else { return Vec::new() };
        v.tags.iter().filter_map(|id| self.tag(id)).collect()
    }

    /// A tag by its id.
    pub fn tag(&self, id: &str) -> Option<&crate::tags::Tag> {
        self.tags.iter().find(|t| t.id == id)
    }

    /// Whether a thread wears the tag.
    pub fn has_tag(&self, key: &ThreadKey, id: &str) -> bool {
        self.view.get(key).is_some_and(|v| v.tags.iter().any(|t| t == id))
    }

    /// Whether a thread is settled.
    pub fn is_settled(&self, key: &ThreadKey) -> bool {
        self.view.get(key).is_some_and(|v| v.settled
            && self.summary(key).is_none_or(|s| s.resource_incident.is_none()
                || (s.state == hird_protocol::ThreadState::Done && !v.unseen)))
    }

    /// Coordinators settle after the user has seen their completed turn, not while in progress.
    pub(crate) fn should_settle_resource(&self, key: &ThreadKey) -> bool {
        self.summary(key).is_some_and(|s| s.resource_incident.is_some()
            && s.state == hird_protocol::ThreadState::Done && !s.archived)
            && !self.is_settled(key)
    }

    /// Whether a thread's last turn ended while no window showed it (D114).
    pub fn is_unseen(&self, key: &ThreadKey) -> bool {
        self.view.get(key).is_some_and(|v| v.unseen)
    }

    /// Whether a discovered thread is hidden in the window.
    pub fn is_dismissed(&self, key: &ThreadKey) -> bool {
        self.view.get(key).is_some_and(|v| v.dismissed)
    }

    /// Merge `hub/view/get`'s result or a `hub/view/changed` notification:
    /// `{ "threads": [ { target, threadId, pinned?, settled?, muted?, mutedUntil?, dismissed?, tags? } ] }`.
    pub fn apply_view(&mut self, v: &serde_json::Value) {
        let Some(list) = v.get("views").or_else(|| v.get("threads")).and_then(serde_json::Value::as_array) else { return };
        for t in list {
            let (Some(target), Some(thread)) = (t.get("target").and_then(serde_json::Value::as_str), t.get("threadId").and_then(serde_json::Value::as_str)) else {
                continue;
            };
            let key = ThreadKey::new(hird_protocol::TargetId::new(target), hird_protocol::ThreadId::new(thread));
            let e = self.view.entry(key).or_default();
            let b = |k: &str| t.get(k).and_then(serde_json::Value::as_bool);
            if let Some(x) = b("pinned") {
                e.pinned = x;
            }
            if let Some(x) = b("settled") {
                e.settled = x;
            }
            if let Some(x) = b("muted") {
                e.muted = x;
            }
            if let Some(x) = b("dismissed") {
                e.dismissed = x;
            }
            if let Some(x) = b("unseen") {
                e.unseen = x;
            }
            if let Some(x) = b("keptAsThread") {
                e.kept_as_thread = x;
            }
            if let Some(u) = t.get("mutedUntil") {
                e.muted_until = u.as_str().and_then(crate::time::parse_rfc3339);
            }
            // The hub sends whole entries: no `tags` is none.
            e.tags = t.get("tags").and_then(serde_json::Value::as_array)
                .map(|a| a.iter().filter_map(serde_json::Value::as_str).map(str::to_owned).collect())
                .unwrap_or_default();
            // The hub sends whole entries: no `finishNotice` is off.
            e.finish_notice = t.get("finishNotice").and_then(serde_json::Value::as_str)
                .map(hird_protocol::attach::FinishNotice::from)
                .filter(|n| !matches!(n, hird_protocol::attach::FinishNotice::Unknown(_)));
        }
    }

    /// "Tell me when it finishes" on this thread (P629), when the hub keeps it.
    pub fn finish_notice(&self, key: &ThreadKey) -> Option<&hird_protocol::attach::FinishNotice> {
        self.view.get(key).filter(|_| self.hub.finish_notice).and_then(|v| v.finish_notice.as_ref())
    }

    /// The project a thread belongs to, if any: the user project its target resolved
    /// (`ProjectRef.kind = user`); a temporary project (or none known) is `None`. A target that
    /// does not resolve projects yet falls back to the folder rule over the known projects.
    pub fn project_of(&self, key: &ThreadKey) -> Option<&crate::projects::Project> {
        self.project_of_summary(key, self.summary(key)?)
    }

    /// [`Self::project_of`] from the thread's summary already in hand.
    pub(crate) fn project_of_summary(&self, key: &ThreadKey, s: &ThreadSummary) -> Option<&crate::projects::Project> {
        match s.project.as_ref().and_then(|p| p.kind.as_ref()) {
            Some(ProjectKind::User) => {
                let id = s.project.as_ref().and_then(|p| p.id.as_ref())?;
                self.projects.iter().find(|p| p.target == key.target && p.wire_id == id.as_str())
            }
            Some(_) => None,
            None => crate::projects::project_for_wire(&self.projects, &key.target, s.cwd.as_str(), s.repo.as_ref()),
        }
    }

    /// The chat's agents policy (default: ask).
    pub fn agents_policy(&self, key: &ThreadKey) -> AgentsPolicy {
        match self.summary(key).map(|s| &s.agents) {
            Some(hird_protocol::AgentsPolicy::Allow) => AgentsPolicy::Allow,
            _ => AgentsPolicy::Ask,
        }
    }

    /// A project by its window id (`<target>/<id>`).
    pub fn project(&self, id: &str) -> Option<&crate::projects::Project> {
        self.projects.iter().find(|p| p.id == id)
    }

    /// Every registration of `p`'s project (the same P481 identity, cross-machine-projects),
    /// itself included, earliest first.
    pub fn registrations(&self, p: &crate::projects::Project) -> Vec<&crate::projects::Project> {
        let mut all: Vec<_> = self.projects.iter().filter(|q| p.same_project(q)).collect();
        all.sort_by(|a, b| a.registration_order(b));
        all
    }

    /// The registrations of the project keyed `key` ([`crate::projects::Project::key`]),
    /// earliest first.
    pub fn registrations_of_key(&self, key: &str) -> Vec<&crate::projects::Project> {
        let mut all: Vec<_> = match key.strip_prefix('@') {
            Some(identity) => self.projects.iter().filter(|p| p.identity.as_deref() == Some(identity)).collect(),
            None => self.projects.iter().filter(|p| p.id == key && p.identity.is_none()).collect(),
        };
        all.sort_by(|a, b| a.registration_order(b));
        all
    }

    /// The registration of `p`'s project on `target`, if it has one there.
    pub fn registration_on(&self, p: &crate::projects::Project, target: &TargetId) -> Option<&crate::projects::Project> {
        self.registrations(p).into_iter().find(|q| &q.target == target)
    }

    /// The name the project of `p` is shown by: its registrations' name, kept equal on every
    /// target; while they still differ, the earliest registration's.
    pub fn project_name<'a>(&'a self, p: &'a crate::projects::Project) -> &'a str {
        if p.identity.is_none() {
            return &p.name;
        }
        self.registrations(p).first().map_or(p.name.as_str(), |first| first.name.as_str())
    }

    /// The discovery item of a section header's project (P428): label, the value it sets,
    /// and the project's window id. `None` for a header that is no user project, or whose
    /// `hirdd` cannot change it.
    pub fn header_discovery(&self, header: &crate::sidebar::Header) -> Option<(&'static str, bool, String)> {
        let id = header.project.as_ref()?;
        let (label, enabled) = self.project(id)?.discovery_item()?;
        Some((label, enabled, id.clone()))
    }

    /// Replace one target's projects (from `project/list` or `project/updated`).
    pub fn set_projects(&mut self, target: &TargetId, projects: Vec<hird_protocol::Project>) {
        self.projects.retain(|p| &p.target != target);
        self.projects.extend(projects.into_iter().map(|p| crate::projects::Project::from_wire(target, p)));
    }

    /// Forget arrivals for a thread (it was opened).
    pub fn clear_arrival(&mut self, key: &ThreadKey) {
        self.arrivals.retain(|a| &a.key != key);
    }
}

#[cfg(test)]
mod tests {
    use super::tailscale_status_line;
    use serde_json::json;

    #[test]
    fn a_tailscale_listener_on_some_addresses_says_what_it_retries() {
        let full = json!({ "state": "listening", "addresses": ["100.1.2.3:47380", "[fd7a::1]:47380"], "login": "me@example.com" });
        assert_eq!(
            tailscale_status_line(&full).unwrap(),
            "Listening on 100.1.2.3:47380, [fd7a::1]:47380 for devices signed in to Tailscale as me@example.com."
        );
        let degraded = json!({
            "state": "listening", "addresses": ["[fd7a::1]:47380"], "login": "me@example.com",
            "retrying": [{ "address": "100.1.2.3:47380", "reason": "Address already in use (os error 98)" }]
        });
        let line = tailscale_status_line(&degraded).unwrap();
        assert!(line.starts_with("Listening on IPv6 only — retrying 100.1.2.3:47380 (Address already in use (os error 98))."), "{line}");
        assert!(line.contains("me@example.com"), "{line}");
        let v4 = json!({ "state": "listening", "addresses": ["100.1.2.3:47380"], "login": "l", "retrying": [{ "address": "[fd7a::1]:47380", "reason": "" }] });
        assert!(tailscale_status_line(&v4).unwrap().starts_with("Listening on IPv4 only — retrying [fd7a::1]:47380."));
    }

    #[test]
    fn an_unavailable_tailscale_says_why() {
        let line = tailscale_status_line(&json!({ "state": "unavailable", "reason": "Tailscale is not running." })).unwrap();
        assert!(line.starts_with("Not available: Tailscale is not running."), "{line}");
        assert_eq!(tailscale_status_line(&json!({ "state": "off" })), None);
    }
}

impl AppState {
    /// The server Revoke acts on for `target`: its SSH route, or, for a tailnet target whose
    /// machine still has HIRD's SSH key, the server the hub's record names.
    pub fn revoke_conn(&self, target: &TargetId) -> Option<crate::ssh_setup::SshConn> {
        let t = self.target(target)?;
        let name = t.entry.name.to_string();
        match &t.entry.transport {
            hird_protocol::attach::TargetTransport::Ssh(s) => Some(crate::ssh_setup::SshConn {
                name,
                host: s.host.clone(),
                port: s.port.unwrap_or(22),
                user: s.user.clone().unwrap_or_default(),
            }),
            hird_protocol::attach::TargetTransport::Tailnet(_) => {
                let (host, port, user) = self.ssh_record_servers.get(target)?.clone();
                Some(crate::ssh_setup::SshConn { name, host, port, user })
            }
            _ => None,
        }
    }
}
