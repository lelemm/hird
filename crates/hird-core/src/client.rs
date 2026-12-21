//! The window's side of the attach protocol: turns user actions into hub messages, applies the
//! hub's answers and notifications to [`AppState`], and remembers what each outstanding
//! request was for. No I/O of its own: everything goes through a [`HubLink`].

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::time::Instant;

use serde_json::{Value, json};
use hird_protocol::attach::{self, HelloResult, RoutedNotification, RoutedRequest, TargetStateParams};
use hird_protocol::methods::names as m;
use hird_protocol::rpc::{ErrorCode, ErrorObject, Message, RpcId};
use hird_protocol::{
    Address, ClientId, Control, InstanceId, ItemBody, ItemId, MeshBudgetAction, MeshBudgetResult, NoticeKind,
    OpId, ProviderListResult, ProviderUpdatedParams, RequestId, RequestResponse, RequestState, SubscribeMode,
    TargetId, ThreadEvent, ThreadEventParams, ThreadId, ThreadReadResult, ThreadRemovedParams, ThreadState,
    ThreadSubscribeResult, ThreadSummary, ThreadSyncResult, ThreadUpdatedParams, Timestamp, TurnId,
};

use crate::agents::root_of;
use crate::attachments::DraftRef;
use crate::key::ThreadKey;
use crate::link::HubLink;
use crate::mode_confirm::{ModePick, ModeTarget};
use crate::sidebar_discovery::{OlderError, OlderScope, older_unavailable};
use crate::state::{AppState, Draft, ForkPreviewState, FsListingState, HelloOutcome, HostUpdate, HostUpdatePhase, HubTransferPhase, NewThreadDraft, Selection};
use crate::transcript::{PAGE_BYTES, PAGE_ITEMS};

/// The newest message text a saved startup page is read with (P617): a few screens, not a
/// full history page, since every thread whose summary changes is read again.
const STARTUP_READ_BYTES: usize = 16 * 1024;

/// Hub-side attach methods this client uses beyond `hird_protocol::attach` (the hub's own
/// additions; the names are the hub's, repeated here because this crate cannot depend on it).
pub mod hub_names {
    /// Read hub settings.
    pub const SETTINGS_GET: &str = "hub/settings/get";
    /// Change hub settings.
    pub const SETTINGS_UPDATE: &str = "hub/settings/update";
    /// Clear the cache (never drafts).
    pub const CACHE_CLEAR: &str = "hub/cache/clear";
    /// Store a `ui_state` value.
    pub const UI_STATE_SET: &str = "hub/uiState/set";
    /// Read `ui_state` values (a client on another machine than the hub).
    pub const UI_STATE_GET: &str = "hub/uiState/get";
    /// The hub changed a stored window choice itself (a theme import, P445).
    pub const UI_STATE_CHANGED: &str = "hub/uiState/changed";
    /// Imports stored by the hub for every client (P445): a theme, a font from a blob, the
    /// fonts it keeps, a piece of one, and that they changed.
    pub const THEMES_IMPORT: &str = "hub/themes/import";
    pub const FONTS_IMPORT: &str = "hub/fonts/import";
    pub const FONTS_LIST: &str = "hub/fonts/list";
    pub const FONTS_READ: &str = "hub/fonts/read";
    pub const FONTS_CHANGED: &str = "hub/fonts/changed";
    /// The draft blob store, which an imported font's bytes cross first.
    pub const BLOB_BEGIN: &str = "hub/drafts/blob/begin";
    pub const BLOB_APPEND: &str = "hub/drafts/blob/append";
    pub const BLOB_END: &str = "hub/drafts/blob/end";
    pub const BLOB_DELETE: &str = "hub/drafts/blob/delete";
    // SEAM (D92): the hub's view preferences — pin, mute (with `mutedUntil`), dismiss — kept
    // on the user's computer, not on the thread. The attach methods are being added to
    // `hird-protocol` by the daemon/hub package; until they land, their names live here and
    // the demo hub answers them. Connect at merge: move these to `attach::names` and decode
    // with the protocol's own types.
    /// Every thread's view preferences.
    pub const VIEW_GET: &str = "hub/view/get";
    /// Change one thread's view preferences.
    pub const VIEW_SET: &str = "hub/view/set";
    /// Change several threads' view preferences in one request (a bulk mute, D138).
    pub const VIEW_SET_MANY: &str = "hub/view/setMany";
    /// View preferences changed (another window, or a timed mute the hub cleared).
    pub const VIEW_CHANGED: &str = "hub/view/changed";
    /// The user's thread tags: one list for the hub (`hird_hub::protocol::names::TAGS_*`).
    pub const TAGS_GET: &str = "hub/tags/get";
    /// Add a tag or change one.
    pub const TAGS_PUT: &str = "hub/tags/put";
    /// Delete a tag (every thread loses it).
    pub const TAGS_DELETE: &str = "hub/tags/delete";
    /// The tag list changed.
    pub const TAGS_CHANGED: &str = "hub/tags/changed";
    /// Which threads this window shows (D114): the hub marks a thread unseen when its turn
    /// ends and no window shows it.
    pub const VIEW_SHOWING: &str = "hub/view/showing";
    /// SEAM: bringing an archived thread back. `hird-protocol` has `thread/archive` but no
    /// way back yet; the name is the one the daemon package is expected to add.
    pub const THREAD_UNARCHIVE: &str = "thread/unarchive";
    /// Reconnect a target now.
    pub const TARGETS_RECONNECT: &str = "hub/targets/reconnect";
    /// Start a stopped target's machine (boots the WSL distro) and connect it (D96).
    pub const TARGETS_START: &str = "hub/targets/start";
    /// The target list changed.
    pub const TARGETS_CHANGED: &str = "hub/targets/changed";
    /// A target's cached index changed.
    pub const INDEX_CHANGED: &str = "hub/index/changed";
    /// A target's cached providers changed.
    pub const PROVIDERS_CHANGED: &str = "hub/providers/changed";
    /// Find threads by id or fuzzy title across every cached target.
    pub const THREADS_FIND: &str = "hub/threads/find";
    /// One target's page of conversation matches.
    pub const THREADS_FIND_TEXT: &str = "hub/threads/findText";
    // SSH setup, verify, and revoke (`hird_hub::protocol::names::SSH_*`).
    /// Contact the server and read its host key.
    pub const SSH_REACH: &str = "hub/ssh/reach";
    /// Trust the confirmed host key and try signing in with no password.
    pub const SSH_PROBE: &str = "hub/ssh/probe";
    /// Sign in once and install HIRD's key.
    pub const SSH_SIGN_IN: &str = "hub/ssh/signIn";
    /// Sign in with HIRD's key alone.
    pub const SSH_VERIFY: &str = "hub/ssh/verify";
    /// Remove the line just added (after a failed verify).
    pub const SSH_REMOVE_KEY: &str = "hub/ssh/removeKey";
    /// Revoke HIRD's key.
    pub const SSH_REVOKE: &str = "hub/ssh/revoke";
    /// The user removed HIRD's line by hand.
    pub const SSH_REMOVED_BY_HAND: &str = "hub/ssh/removedByHand";
    /// What HIRD did on each SSH server.
    pub const SSH_RECORDS: &str = "hub/ssh/records";
    /// Those records changed.
    pub const SSH_CHANGED: &str = "hub/ssh/changed";
    /// The WSL distros installed on this PC (`hird_hub::protocol::names::WSL_DISTROS`).
    pub const WSL_DISTROS: &str = "hub/wsl/distros";
    /// A target's cached projects were replaced.
    pub const PROJECTS_CHANGED: &str = "hub/projects/changed";
    /// The window is newer than the hub.
    pub const HUB_OUTDATED: &str = "hub_outdated";
    /// The window is older than the hub.
    pub const WINDOW_OUTDATED: &str = "window_outdated";
}

/// What an outstanding request was for.
#[derive(Clone, Debug, PartialEq)]
enum Call {
    Desktop(desktops::Request, u64),
    /// The browser on the target (P638).
    TargetBrowser(target_browser::TbCall),
    /// `hub/inbox/list` (P418).
    Inboxes,
    /// `hub/dashboard/watch` (docs/19-dashboards.md).
    DashboardWatch(ThreadKey),
    /// `dashboard/activity`.
    DashboardActivity(ThreadKey),
    /// A dashboard call whose answer changes nothing here (`unwatch`, `access/answer`).
    DashboardIgnore,
    /// An import through the hub (P445, `client/imports.rs`): a theme; a font's blob begun,
    /// a piece of it, all of it; the font stored; the hub's fonts; a piece of one.
    ImportTheme(u64),
    ImportBlobBegin { token: u64, op: OpId, chunks: Vec<String> },
    ImportBlobStep(u64),
    ImportBlobEnd { token: u64, op: OpId },
    ImportFont(u64),
    FontsList,
    FontRead { id: String, offset: u64 },
    /// `inbox/respond`: an answer to an inbox dialog.
    InboxRespond { target: TargetId, request_id: RequestId },
    /// `inbox/list` asked of the target itself (Check latest status).
    InboxCheck(TargetId),
    ModeChanged { key: ThreadKey, root: ThreadKey, batch: OpId },
    Hello,
    View,
    KeepOrphans,
    /// `hub/tags/get`.
    Tags,
    /// `hub/tags/put` or `hub/tags/delete`: what the user was doing, for the error.
    TagChange(&'static str),
    Targets,
    Providers(TargetId),
    Sync { target: TargetId, connected: bool, live: BTreeSet<ThreadId> },
    /// `hub/client/visibility` (P619).
    Visibility,
    /// `hub/index/get` for a patch that did not apply (P619).
    IndexGet(ThreadKey),
    /// `hub/index/rows` for lean rows (P619).
    IndexRows(TargetId, Vec<ThreadId>),
    Subscribe(ThreadKey),
    Btw(String, btw::Operation, u64),
    Plans(ThreadKey),
    PlanRead(ThreadKey, u32),
    PlanAction(ThreadKey),
    Read(ThreadKey),
    ReadStartupPage(ThreadKey, String),
    ReadAround(ThreadKey, ItemId),
    ReadOlder(ThreadKey, String, bool),
    ReadNewer(ThreadKey, String),
    /// A turn exceeded one wire page. Keep the complete visible window until the rest arrives.
    HistoryTail { read: Box<Call>, page: Box<ThreadReadResult>, covered: HashMap<ItemId, hird_protocol::Seq> },
    Budget,
    BudgetStatus(Address),
    Respond { key: ThreadKey, request_id: RequestId, op: OpId },
    DismissQuestion { viewing: ThreadKey, key: ThreadKey, request_id: RequestId },
    /// `turn/start` or `turn/steer` of the composer's message; `op` is its echo (D165).
    TurnStart { key: ThreadKey, draft: Draft, op: OpId },
    ThreadStart { draft: NewThreadDraft },
    /// `schedule/list` of a target (P627).
    ScheduleList(TargetId),
    /// `schedule/save` of a schedule draft.
    /// `edited`: this settles an uncertain earlier save; the draft as edited is saved after it.
    ScheduleSave { draft: u64, target: TargetId, edited: bool },
    /// **Run now**, **Pause** / **Resume**, **Delete**.
    ScheduleAction { key: crate::schedules::ScheduleKey, action: ScheduleAction },
    Fork { target: TargetId },
    /// `thread/delete`.
    Delete(ThreadKey),
    FamilyArchiveReview(i64),
    FamilyArchiveStatus(String),
    Archive { key: ThreadKey, archived: bool },
    /// `thread/takeOver` (D140).
    TakeOver(ThreadKey),
    Compact { key: ThreadKey, command: Option<String> },
    FsSearch(u64),
    ImagePreview(u64),
    ImageChunk(u64),
    /// Generated artifact transfer.
    ArtifactChunk(u64),
    /// A request to stop a scheduled wake.
    WakeStop(ThreadKey),
    /// One `thread/archive` of a bulk Archive (D138).
    BulkArchive { batch: u64, key: ThreadKey },
    /// One `thread/move` (D144); `before`: the summary to put back if it is refused.
    Move { batch: u64, key: ThreadKey, before: Box<ThreadSummary> },
    ForkPreview { key: ThreadKey, instance: InstanceId },
    SessionDiscovery { target: TargetId, write: bool },
    InstanceList(TargetId),
    InstanceChanged(TargetId),
    /// A harness-home change (P300); a `store_change` refusal asks the user.
    InstanceHome { target: TargetId, instance: InstanceId, home: Option<String> },
    /// `providerInstance/maintain` (P633): an update or a restart unconfirmed asks the user.
    Maintain { target: TargetId, instance: InstanceId, action: hird_protocol::MaintenanceAction },
    /// `providerInstance/signInCode` (P633).
    SignInCode { target: TargetId, instance: InstanceId },
    FsList { target: TargetId, path: String },
    /// `skills/list` for a composer's scope.
    Skills(crate::skills::SkillScopeKey),
    HubSettings,
    AgentCallSettings,
    /// `hub/notifications/subscribe`.
    RequestFeed,
    /// `hub/uiState/get`.
    UiStateGet,
    ComposerHistoryGet,
    /// `hub/notifications/respond`: where to open the request if an answer fails.
    FeedRespond { open: attach::NotificationOpen, answered: bool },
    Explain(ThreadKey, ItemId, RequestId),
    Projects(TargetId),
    ProjectIcon(RpcId),
    ProjectIconStatus(RpcId, OpId),
    ProjectIconList,
    ProjectCreate { target: TargetId, for_draft: Option<u64> },
    /// `project/clone`: the operation, to follow it in [`AppState::project_clones`].
    ProjectClone { target: TargetId, for_draft: Option<u64>, op: OpId },
    /// `target/projectsFolder` or `target/setProjectsFolder` (cross-machine-projects).
    ProjectsFolder { target: TargetId, set: bool },
    /// `mesh/cloneCancel`.
    MeshCloneCancel,
    /// `worktree/list` for a project (window-unique id).
    WorktreeList(String),
    /// `worktree/create` from the New worktree dialog of `draft`.
    WorktreeCreate { draft: u64, project: String },
    /// `worktree/branches` for the New worktree dialog of `draft` (P613).
    WorktreeBranches { draft: u64, project: String },
    Find { query: String },
    FindText { target: TargetId, id: RpcId, more: bool },
    SidebarOlder(OlderScope),
    Shutdown,
    /// `hub/update/request` (frozen): update the hub's computer to this build.
    HostUpdate,
    /// `hub/transfer/candidates`.
    TransferCandidates,
    /// `hub/transfer/start` for this attempt.
    TransferStart(OpId),
    TransferConfirm,
    TargetChanged,
    /// **Update now** (`hub/targets/updateDaemon`) for this target.
    UpdateDaemon(TargetId),
    /// **Start it** (`hub/targets/start`) on a stopped WSL distro.
    StartTarget(TargetId),
    /// `hub/upload/start` for one attempt of one chip.
    UploadStart { draft: DraftRef, id: u64, attempt: u32 },
    DialogFileStart(crate::dialogs::FileKey, u64),
    DialogFileBlobBegin(crate::dialogs::FileKey, u64, Vec<String>),
    DialogFileBlobAppend(crate::dialogs::FileKey, u64),
    DialogFileBlobEnd(crate::dialogs::FileKey, u64, String),
    /// `hub/drafts/blob/begin`: the chunks wait here for the blob id.
    BlobBegin { draft: DraftRef, id: u64, chunks: Vec<String> },
    /// `hub/drafts/blob/append` (only a failure matters).
    BlobAppend { draft: DraftRef, id: u64 },
    /// `hub/drafts/blob/end`.
    BlobEnd { draft: DraftRef, id: u64 },
    /// `hub/upload/list` after restoring drafts.
    UploadList { restart_missing: bool },
    /// `hub/drafts/list` after attaching.
    DraftsList,
    /// `hub/rateLimits/get` (D161).
    RateLimits,
    /// A `hub/ssh/*` step: the answer goes to the setup backend under this id.
    Ssh(RpcId),
    Preview(RpcId),
    /// `hub/voice/start` for the running dictation of this composer.
    VoiceStart(crate::attachments::DraftRef),
    /// `op/settle` for a Send whose answer was lost (P618).
    OpSettle { key: ThreadKey, op: OpId },
    /// `hub/voice/stop` or `hub/voice/cancel`: only a failure matters.
    VoiceStream,
    /// `hub/voiceCall/start` for the running call with this thread.
    VoiceCallStart(ThreadKey),
    /// `hub/voiceCall/end`: the state notification says how it ended.
    VoiceCallEnd,
    Troubleshoot(RpcId),
    CatalogList,
    CatalogEdit(RpcId),
    /// `hub/ssh/records`.
    SshRecords,
    /// `hub/tailnet/machines`.
    TailnetMachines,
    /// `hub/tailnet/switch` (**Use Tailscale**) with this operation id.
    TailnetSwitch(OpId),
    /// `hub/tailnet/remove` with this operation id.
    TailnetRemove(OpId),
    /// `hub/ssh/reach` for **Add machine…**.
    TailnetReach,
    /// `hub/tailnet/add` with this operation id.
    TailnetAdd(OpId),
    /// `hub/tailnet/revert` (**Back to SSH**) with this operation id.
    TailnetRevert(OpId),
    /// `hub/tailnet/forgetSsh` for this target.
    TailnetForgetSsh(TargetId),
    /// `hub/tailnet/plan` (the read-only check of **Move to Tailscale**).
    TailnetPlan,
    /// `hub/tailnet/migrate` with this operation id.
    TailnetMigrate(OpId),
    /// `…/continue`, `…/stop` or `hub/tailnet/migration/close` of a run.
    TailnetRun(crate::tailnet_wizard::RunCallKind),
    /// `hub/tailnet/migration/get`.
    TailnetMigrationGet,
    /// `hub/wsl/distros`.
    WslDistros,
    /// `forge/prs` for a thread's row (D119).
    ForgePrs(ThreadKey),
    /// `forge/prepare` for the Create PR modal (D120).
    ForgePrepare(ThreadKey),
    /// `forge/pr/create`.
    ForgeCreate(ThreadKey),
    /// The `turn/start` of "Ask the agent to write it".
    ForgeAsk(ThreadKey),
    /// `turn/queueEdit`, `turn/queueCancel` or `turn/queuePromote` on a queued message (D166).
    Queue { key: ThreadKey, queue_id: String, op: queue::QueueOp },
    CommandLogs(crate::running_commands::CommandKey),
    CommandStop { view: ThreadKey, command: crate::running_commands::CommandKey },
    WorkflowStop { key: ThreadKey, item: ItemId },
    /// `project/setDiscovery` (P428): a failure is said, never sent again.
    ProjectDiscovery { name: String, enabled: bool },
    Ignore,
    TargetAction { target: TargetId, action: &'static str },
    /// Bookkeeping with no command outcome for the user.
    Advisory,
    Interrupt(ThreadKey),
}

impl Call {
    fn view_read_key(&self) -> Option<&ThreadKey> {
        match self {
            Self::Read(key) | Self::ReadAround(key, _) => Some(key),
            Self::HistoryTail { read, .. } => read.view_read_key(),
            _ => None,
        }
    }
}

mod btw;
/// Per-target conversation search.
pub mod text_find;
pub use btw::BtwSession;
mod forge;
mod imports;
mod notices;
pub use notices::{ClientError, NoticeTone, notice_sentence};
use notices::NoticeCondition;
pub use imports::{HubFont, ImportFailure, ImportOutcome};
mod dashboards;
mod inbox;
mod limits;
mod queue;
mod running_commands;
mod schedules;
mod desktops;
pub use schedules::ScheduleAction;
mod ssh;
mod tailnet;
mod tailnet_wizard;
mod target_browser;
mod uploads;
mod wsl;

/// Where a new-thread draft's Send is (docs/07-ui.md#composer): one Send, one operation
/// id, from the click until the thread exists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DraftStart {
    /// `thread/start` is on its way: the composer says "Starting…", its text is read-only and
    /// another Send does nothing.
    Starting,
    /// The answer was lost: the thread may or may not exist. Never sent again on its own; a
    /// Send by the user carries the same operation id, so `hirdd` answers with the thread the
    /// first one started rather than starting a second.
    Unknown,
}

/// The composer's line for [`DraftStart::Unknown`].
pub const START_UNKNOWN: &str = "HIRD lost contact while starting this thread. It may already have started; Send again checks, and opens it instead of starting another.";


/// Replies can arrive out of order, including replies from different targets.
#[derive(Default)]
struct ModeChangeResults {
    remaining: usize,
    applied: usize,
    failed: usize,
    offline: Vec<String>,
}

#[derive(Debug, Default)]
struct WindowLoad {
    pumps: u64,
    active_pumps: u64,
    messages: u64,
    max_messages: u64,
    pump_us: u64,
    max_pump_us: u64,
    frames: u64,
    frame_us: u64,
    max_frame_us: u64,
    max_pumps_per_frame: u64,
    pumps_at_frame: u64,
    stop: WindowControl<TurnId>,
    approval: WindowControl<RequestId>,
}

#[derive(Debug)]
struct WindowControl<T> {
    pending: Option<(ThreadKey, T, Instant)>,
    next_frame: Option<Instant>,
    to_event: VecDeque<u64>,
    to_frame: VecDeque<u64>,
}

impl<T> Default for WindowControl<T> {
    fn default() -> Self {
        Self { pending: None, next_frame: None, to_event: VecDeque::new(), to_frame: VecDeque::new() }
    }
}

impl<T: PartialEq> WindowControl<T> {
    fn confirm(&mut self, key: &ThreadKey, id: &T) {
        if self.pending.as_ref().is_some_and(|(thread, expected, _)| thread == key && expected == id)
            && let Some((_, _, sent)) = self.pending.take()
        {
            Self::record(&mut self.to_event, sent);
            self.next_frame = Some(sent);
        }
    }

    fn frame(&mut self) {
        if let Some(sent) = self.next_frame.take() {
            Self::record(&mut self.to_frame, sent);
        }
    }

    fn record(samples: &mut VecDeque<u64>, sent: Instant) {
        if samples.len() == 128 { samples.pop_front(); }
        samples.push_back(sent.elapsed().as_micros() as u64);
    }

    fn summarize(samples: &VecDeque<u64>) -> String {
        let mut ordered: Vec<_> = samples.iter().copied().collect();
        ordered.sort_unstable();
        let percentile = |pct: usize| ordered.get((pct * ordered.len()).div_ceil(100).saturating_sub(1)).copied().unwrap_or(0);
        format!("n={} p50={} µs p95={} µs p99={} µs max={} µs", ordered.len(), percentile(50), percentile(95), percentile(99), ordered.last().copied().unwrap_or(0))
    }
}

#[cfg(test)]
#[test]
fn control_timing_waits_for_matching_event_and_frame() {
    let thread = ThreadKey::new(TargetId::new("test-target"), ThreadId::new("test-thread"));
    let turn = TurnId::new("running-turn");
    let mut load = WindowControl::default();
    load.pending = Some((thread.clone(), turn.clone(), Instant::now()));
    load.confirm(&thread, &TurnId::new("different-turn"));
    assert!(load.to_event.is_empty());
    load.confirm(&thread, &turn);
    assert_eq!(load.to_event.len(), 1);
    assert!(load.to_frame.is_empty());
    load.frame();
    assert_eq!(load.to_frame.len(), 1);
    assert!(load.pending.is_none());
}

/// The window's attach-protocol client.
pub struct Client {
    pub desktops: crate::desktops::Desktops,
    load: WindowLoad,
    message_device: Option<hird_protocol::MessageDevice>,
    /// Asked of the hub in `hub/hello`: how long it may hold streamed text (P617).
    stream_coalesce_ms: Option<u32>,
    /// The state everything is drawn from.
    pub state: crate::tracked::Tracked<AppState>,
    host_update_op: Option<OpId>,
    link: Box<dyn HubLink>,
    next_id: i64,
    pending: HashMap<RpcId, Call>,
    unavailable: Vec<Call>,
    mode_results: HashMap<OpId, ModeChangeResults>,
    /// The operation id of each new-thread draft's Send whose outcome is not known yet (in
    /// flight, or lost): a Send again reuses it ([`DraftStart`]).
    draft_ops: HashMap<u64, OpId>,
    ops: u64,
    /// This window run's own part of every operation id (D159): ids must never repeat across
    /// runs, because `hirdd` remembers them and answers a repeated id with the old outcome.
    run: String,
    build: String,
    expected_hub_id: Option<String>,
    warm: Vec<ThreadKey>,
    startup_page: Option<(ThreadKey, Option<crate::startup::SavedPage>)>,
    /// Errors that have not been dismissed.
    pub errors: Vec<ClientError>,
    dismissed_conditions: HashSet<NoticeCondition>,
    seen_connected_targets: HashSet<TargetId>,
    opening_history_enabled: bool,
    pub btw: HashMap<String,BtwSession>,
    pub plans: HashMap<ThreadKey, hird_protocol::ThreadPlansResult>,
    pub plan_text: HashMap<(ThreadKey, u32), String>,
    plan_watch: Option<(ThreadKey, u32, bool, usize)>,
    plan_reads_waiting: HashSet<(ThreadKey, u32)>,
    resubscribe_after_read: HashSet<ThreadKey>,
    /// In the background (P619): the hub sends only what notifications need, and the index
    /// token stays where it was so coming back syncs everything skipped meanwhile.
    background: bool,
    /// The `background` the last hello told the hub. The app can come to the front (or leave it)
    /// while that hello is unanswered — over Tailscale the connect alone takes seconds — and
    /// `set_background` then only flips the flag; the attach sends the difference.
    hello_background: bool,
    /// Targets to sync again once their pending sync answers: a patch did not apply.
    resync: BTreeSet<TargetId>,
    /// Rows a packed listing sent lean (P619): fetched whole when their thread's family opens.
    lean_rows: HashSet<ThreadKey>,
    /// The hub's revision of the view list this window holds exactly (P619): a reattach asks
    /// for the list only if it changed. Forgotten on any change to the list.
    view_revision: Option<String>,
    pub family_archive_review: Option<crate::family_archive::FamilyArchiveReview>,
    pub family_archive_report: Option<crate::family_archive::FamilyArchiveReport>,
    dismissed_family_archive: Option<String>,
    next_error: u64,
    /// The composer’s most recent file lookup.
    pub composer_files: Option<ComposerFiles>,
    /// Inline previews returned by the hub. `Ok(None)` means the hub lacks this method.
    pub image_previews: Vec<(u64, Result<Option<attach::HubUploadPreviewResult>, String>)>,
    image_preview_supported: bool,
    /// Bounded image reads returned by the hub.
    pub image_chunks: Vec<(u64, Result<hird_protocol::UploadReadResult, String>)>,
    /// Generated artifact transfer.
    pub artifact_chunks: Vec<(u64, Result<hird_protocol::UploadReadResult, String>)>,
    /// The command log the user has opened in the composer.
    pub command_log: Option<crate::running_commands::CommandLog>,
    /// The last attachment id handed out.
    attach_ids: u64,
    /// Drafts changed since they were last stored in the hub.
    dirty: std::collections::BTreeSet<DraftRef>,
    /// Drafts kept on this device rather than in the hub's draft store (a client on another
    /// machine, P393): `None` for a window on the hub's machine.
    device_drafts: Option<uploads::DeviceDrafts>,
    /// Upload notifications for handles not known yet (their `hub/upload/start` answer has
    /// not arrived), oldest first, bounded.
    orphans: std::collections::VecDeque<(String, Value)>,
    /// The threads last reported to the hub as shown (`hub/view/showing`, D114); `None`
    /// until the first report after attaching.
    showing: Option<Vec<ThreadKey>>,
    visible_requests: Option<Vec<attach::RequestLocation>>,
    pub notification_open: std::collections::VecDeque<attach::NotificationOpen>,
    /// Threads the user asked about that finished (P629, `hub/notifications/finished`), newest
    /// last. Only a client subscribed to the request feed receives them.
    pub finished: std::collections::VecDeque<attach::FinishedNotice>,
    /// Subscribe to the request feed on every attach (`subscribe_request_feed`).
    request_feed: bool,
    /// Preview proxy, forward and discovery results for the window.
    project_icon_replies: Vec<(RpcId, Result<Value, String>)>,
    preview_replies: Vec<(RpcId, Result<Value, String>)>,
    troubleshoot_reply: Option<(RpcId, Result<hird_protocol::TroubleshootResult, String>)>,
    catalog_reply: Option<(RpcId, Result<Value, String>)>,
    /// Imports through the hub and the hub's fonts (P445).
    imports: imports::Imports,
    /// Window choices the hub changed itself (`hub/uiState/changed`), oldest first.
    ui_state_changes: Vec<(String, Value)>,
    terminal_notes: Vec<(String, Value)>,
    /// The running dictation (docs/plan/voice.md), and the last one's words until taken.
    dictation: Option<crate::voice::Dictation>,
    dictation_outcome: Option<crate::voice::DictationOutcome>,
    /// Send dictation audio compactly ([`Client::set_compact_audio`]).
    compact_audio: bool,
    /// Sends whose `op/settle` was asked on this connection (P618).
    settling: std::collections::HashSet<OpId>,
    /// Fresh Queue clicks during a reattach. No request has left this window.
    unsent: HashMap<ThreadKey, (Value, Call)>,
    /// The running voice call (docs/plan/voice-call.md), and the last one's end until taken.
    voice_call: Option<crate::voice_call::VoiceCall>,
    resumable_calls: HashMap<ThreadKey, (String, bool)>,
    pub incoming_agent_call: Option<Value>,
    voice_call_outcome: Option<crate::voice_call::CallOutcome>,
    /// Attach streams that are tunnels (`hub/preview/tunnel`, P380), their data and notes kept
    /// apart from the terminals'.
    tunnel_streams: std::collections::HashSet<hird_protocol::StreamId>,
    tunnel_data: Vec<(hird_protocol::StreamId, Vec<u8>)>,
    terminal_data: Vec<(hird_protocol::StreamId, Vec<u8>)>,
    tunnel_notes: Vec<(String, Value)>,
    /// The window-side choices read with `hub/uiState/get`, until taken.
    ui_state: Option<Vec<(String, Value)>>,
    composer_history: Option<Result<Vec<String>, String>>,
    /// Agent browser calls from the hub (`hub/browser/call`), not yet taken by the window.
    pub theme_calls: Vec<(RpcId, hird_protocol::ThemeCallParams)>,
    browser_calls: Vec<(RpcId, attach::BrowserCallParams)>,
    browser_device: Option<attach::BrowserDevice>,
    browser_watch: Option<ThreadKey>,
    browser_input: Option<(Option<ThreadKey>, std::time::Instant)>,
    last_user_activity: Option<Instant>,
    browser_revocations: HashSet<ThreadKey>,
    browser_hosts: HashMap<ThreadKey, attach::BrowserHostState>,
    /// Answers to `hub/ssh/*` steps, for the setup backend.
    ssh_replies: Vec<(RpcId, Result<Value, ErrorObject>)>,
    /// The hub's SSH records, once it has answered `hub/ssh/records`.
    ssh_wire: Option<Vec<ssh::SshWire>>,
    /// The host's time zone, for the dates of SSH records (D91).
    pub ssh_zone: crate::time::Zone,
    /// Bulk Archives still waiting for answers (D138).
    batches: HashMap<u64, ArchiveBatch>,
    next_batch: u64,
    /// The report of the last bulk Archive that did not simply succeed, until dismissed.
    pub bulk_report: Option<crate::bulk::BulkReport>,
    /// Moves still waiting for answers (D144), by batch: each thread's outcome.
    moves: HashMap<u64, Vec<(ThreadKey, Option<crate::bulk::Outcome>)>>,
    /// The bottom bar's notice after a move that needed no confirmation, with its Undo
    /// (D144), until dismissed or replaced.
    pub move_notice: Option<crate::moving::MoveNotice>,
}

/// The composer’s current read-only file search.
#[derive(Debug)]
pub struct ComposerFiles {
    /// Draft that requested this search.
    pub draft: DraftRef,
    /// Target serving this lookup.
    pub target: TargetId,
    /// Last requested query and working directory.
    pub params: hird_protocol::FsSearchParams,
    /// Results, or the reason the target could not search. `None` while loading.
    pub result: Option<Result<hird_protocol::FsSearchResult, String>>,
    id: u64,
}

/// A bulk Archive in flight: each thread's outcome, in the order asked; `None` while waiting.
#[derive(Clone, Debug, Default)]
struct ArchiveBatch {
    outcomes: Vec<(ThreadKey, Option<crate::bulk::Outcome>)>,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client").field("pending", &self.pending.len()).finish_non_exhaustive()
    }
}

impl Client {
    /// Attach through `link`: sends `hub/hello` at once.
    pub fn new(link: Box<dyn HubLink>, build: impl Into<String>, client_id: ClientId) -> Self {
        Self::new_for_run(link, build, client_id, String::new())
    }

    /// Attach with the process identity already set for this window's first hello.
    pub fn new_for_run(link: Box<dyn HubLink>, build: impl Into<String>, client_id: ClientId, run: String) -> Self {
        Self::new_for_device(link, build, client_id, run, None)
    }

    /// Attach with device identity in the first hello and every reconnect.
    pub fn new_for_device(
        link: Box<dyn HubLink>, build: impl Into<String>, client_id: ClientId, run: String,
        message_device: Option<hird_protocol::MessageDevice>,
    ) -> Self {
        Self::new_for_link(link, build, client_id, run, message_device, None)
    }

    /// As [`Client::new_for_device`], asking the hub to hold streamed text up to
    /// `stream_coalesce_ms` (P617) from the first hello on.
    pub fn new_for_link(
        link: Box<dyn HubLink>, build: impl Into<String>, client_id: ClientId, run: String,
        message_device: Option<hird_protocol::MessageDevice>, stream_coalesce_ms: Option<u32>,
    ) -> Self {
        let mut c = Self {
            load: WindowLoad::default(),
            message_device,
            stream_coalesce_ms,
            state: crate::tracked::Tracked::new(AppState::new()),
            host_update_op: None,
            link,
            next_id: 1,
            pending: HashMap::new(),
            unavailable: Vec::new(),
            draft_ops: HashMap::new(),
            ops: 0,
            run,
            build: build.into(),
            expected_hub_id: None,
            warm: Vec::new(),
            startup_page: None,
            errors: Vec::new(),
            dismissed_conditions: HashSet::new(),
            seen_connected_targets: HashSet::new(),
            opening_history_enabled: false,
            resubscribe_after_read: HashSet::new(),
            background: false,
            hello_background: false,
            resync: BTreeSet::new(),
            view_revision: None,
            lean_rows: HashSet::new(),
            next_error: 0,
            mode_results: HashMap::new(),
            composer_files: None,
            family_archive_review: None,
            family_archive_report: None,
            dismissed_family_archive: None,
            image_previews: Vec::new(),
            image_preview_supported: true,
            image_chunks: Vec::new(),
            artifact_chunks: Vec::new(),
            command_log: None,
            attach_ids: 0,
            dirty: std::collections::BTreeSet::new(),
            device_drafts: None,
            orphans: std::collections::VecDeque::new(),
            showing: None,
            visible_requests: None,
            notification_open: Default::default(),
            finished: Default::default(),
            request_feed: false,
            project_icon_replies: Vec::new(),
            btw: HashMap::new(),
            plans: HashMap::new(),
            plan_text: HashMap::new(),
            plan_watch: None,
            plan_reads_waiting: HashSet::new(),
            preview_replies: Vec::new(),
            troubleshoot_reply: None,
            catalog_reply: None,
            imports: Default::default(),
            ui_state_changes: Vec::new(),
            terminal_notes: Vec::new(),
            dictation: None,
            dictation_outcome: None,
            compact_audio: false,
            settling: Default::default(),
            unsent: HashMap::new(),
            voice_call: None,
            resumable_calls: HashMap::new(),
            incoming_agent_call: None,
            voice_call_outcome: None,
            tunnel_streams: Default::default(),
            desktops: Default::default(),
            tunnel_data: Vec::new(),
            terminal_data: Vec::new(),
            tunnel_notes: Vec::new(),
            ui_state: None,
            composer_history: None,
            theme_calls: Vec::new(),
            browser_calls: Vec::new(),
            browser_device: None,
            browser_watch: None,
            browser_input: None,
            last_user_activity: None,
            browser_revocations: HashSet::new(),
            browser_hosts: HashMap::new(),
            ssh_replies: Vec::new(),
            ssh_wire: None,
            ssh_zone: crate::time::Zone::UTC,
            batches: HashMap::new(),
            next_batch: 0,
            bulk_report: None,
            moves: HashMap::new(),
            move_notice: None,
        };
        c.state.client_id = Some(client_id);
        c.hello();
        c
    }

    /// Pin a saved hub's identity before processing its hello.
    pub fn expect_hub(&mut self, id: Option<String>) {
        self.expected_hub_id = id.filter(|id| !id.is_empty());
    }

    /// The pinned or last identified hub, for confirmations that must stay on one hub.
    pub fn expected_hub_id(&self) -> Option<&str> {
        self.expected_hub_id.as_deref()
    }

    /// Show a dismissible window-wide notice.
    pub fn notice(&mut self, text: impl Into<String>) {
        self.result_notice(None, text.into(), NoticeTone::Info);
    }

    fn record_hub_move(&mut self, value: Value) {
        let Ok(moved) = serde_json::from_value::<attach::HubMoved>(value) else { return };
        if !moved.hub_id.is_empty()
            && self.expected_hub_id.as_ref().is_none_or(|id| id == &moved.hub_id)
        {
            self.state.hub.moved = Some(moved);
        }
    }

    fn hello(&mut self) {
        let phone = cfg!(target_os = "android") || self.message_device.as_ref()
            .is_some_and(|d| d.kind == hird_protocol::MessageClientKind::Android);
        self.hello_background = self.background;
        let hello = attach::HelloParams {
            build: self.build.clone(),
            view_lease: (!self.run.is_empty()).then(|| self.run.clone()),
            message_device: self.message_device.clone(),
            index_patches: Some(true),
            packed_index: Some(true),
            background: self.background.then_some(true),
            request_feed_patches: Some(true),
            activity_counts: phone.then_some(true),
            connection_diagnostics: phone.then_some(true),
            // The transport (`HubClient`) adds the compression it can speak.
            compression: None,
            stream_coalesce_ms: self.stream_coalesce_ms,
        };
        self.request(attach::names::HELLO, json!(hello), Call::Hello);
    }

    fn reject_hello(&mut self, message: String) {
        self.link = Box::new(crate::link::DetachedLink);
        self.state.hub.attached = false;
        self.state.hub.last_error = Some(message.clone());
        self.state.hub.outcome = HelloOutcome::Rejected(message);
    }

    /// The attach link's probe has gone unanswered a while, or not any more (P618): while it
    /// is, an attached window says it is checking the connection. The link is given up within
    /// seconds if nothing arrives ([`Client::connection_lost`] then says so instead).
    pub fn set_link_checking(&mut self, checking: bool) {
        let was_checking = self.state.hub.link_checking;
        self.state.hub.link_checking = checking && self.state.hub.attached;
        if was_checking && !checking && self.state.hub.attached {
            self.dispatch_unsent();
        }
    }

    fn dispatch_unsent(&mut self) {
        // Drain before handing off. A later loss makes the outcome
        // uncertain and follows op/settle, never this path again.
        for (key, (params, call)) in std::mem::take(&mut self.unsent) {
            if self.state.target(&key.target).is_some_and(|t| t.connected()) && self.state.may_act(&key) {
                self.routed(&key.target, m::TURN_START, params, call);
            } else {
                self.on_error(call, &ErrorObject::new(ErrorCode::TargetOffline, "The thread is unavailable after reconnecting."));
            }
        }
    }

    /// Fail the old link's unanswered calls as uncertain while keeping the window's state.
    pub fn connection_lost(&mut self) {
        self.stop_desktop_relay();
        self.state.hub.diagnostic_request = None;
        self.state.hub.diagnostic_telemetry = None;
        self.state.hub.link_checking = false;
        self.load.stop.pending = None;
        self.load.approval.pending = None;
        for target in &mut self.state.targets {
            target.older_sessions_unsupported = false;
        }
        self.link = Box::new(crate::link::DetachedLink);
        self.state.hub.attached = false;
        self.plan_watch = None;
        self.browser_input = None;
        self.browser_revocations.extend(self.browser_hosts.keys().cloned());
        self.browser_hosts.clear();
        // Browser notifications are live only. Refresh once after reattaching, even if
        // a query had no reply. Keep thread snapshots for the ended cast until refreshed.
        let tb = &mut self.state.target_browser;
        tb.lists.clear();
        tb.asked_lists.clear();
        tb.asked_threads.clear();
        // Detaching makes the hub close these casts. Keep the last picture and the reason
        // until Show again, but never flush input or an acknowledgement to the old id.
        for cast in self.state.target_browser.casts.values_mut() {
            cast.ended.get_or_insert_with(|| "The connection to the hub was lost.".into());
            cast.input.clear();
            cast.new_viewport = None;
            cast.drawing = None;
            cast.frame = None;
        }
        self.state.hub.reconnecting = true;
        self.state.project_icons = None;
        self.state.hub.outcome = HelloOutcome::Pending;
        self.state.hub.index_pending.clear();
        self.state.hub.inbox_loaded = false;
        self.resubscribe_after_read.clear();
        for record in &mut self.state.targets {
            record.commands_current = false;
        }
        self.state.hub.activity = None;
        self.state.hub.request_feed = None;
        self.finished.clear();
        self.state.hub.last_error = Some("connection lost".into());
        if let Some(u) = self.state.hub.host_update.as_mut() {
            match u.phase {
                // The installer stops the hub: the PC is updating, attach again.
                HostUpdatePhase::Installing => u.phase = HostUpdatePhase::Restarting,
                HostUpdatePhase::Requesting if !u.requested_here => {
                    u.phase = HostUpdatePhase::Failed("The connection to the PC was lost while checking for the update.".into());
                }
                HostUpdatePhase::Downloading { .. } | HostUpdatePhase::Other(_) => {
                    u.phase = HostUpdatePhase::Failed("The connection to the PC was lost during the update: whether it went in is not known.".into());
                }
                _ => {}
            }
        }
        self.refresh_host_update_notice();
        self.settling.clear();
        let error = ErrorObject::new(ErrorCode::OutcomeUnknown, "connection lost");
        // Before the calls fail: a start in flight is not "may or may not have started" for a
        // dictation that will start again anyway.
        self.voice_suspend(&error.message);
        for (_, call) in std::mem::take(&mut self.pending) {
            if !matches!(call, Call::Hello) { self.on_error(call, &error); }
        }
        self.voice_call_finish(Some("Lost the connection to HIRD. After reconnecting, open the thread to check whether you can resume the call.".into()));
        self.resumable_calls.clear();
        self.incoming_agent_call = None;
        self.last_user_activity = None;
        self.orphans.clear();
        for file in self.state.dialog_files.values_mut().filter(|f| f.upload_id.is_none()) {
            file.error = Some("Connection lost; choose the file again.".into());
            file.handle = None;
        }
        self.browser_calls.clear();
        self.theme_calls.clear();
        self.tunnel_streams.clear();
        self.desktops = Default::default();
        self.tunnel_data.clear();
        self.tunnel_notes.clear();
        self.terminal_data.clear();
        self.terminal_notes.clear();
    }

    /// Attach again and resume from this window's index and journal positions.
    pub fn rebind(&mut self, link: Box<dyn HubLink>) {
        self.connection_lost();
        self.link = link;
        self.hello();
    }

    /// Threads to subscribe to as soon as their target's index is known, so their hints and
    /// transcripts are warm (the window's least-recently-used set from its last run).
    pub fn set_warm(&mut self, keys: Vec<ThreadKey>) {
        self.warm = keys;
    }

    /// Apply hub messages and local call failures. Returns whether anything was processed.
    pub fn pump(&mut self) -> bool {
        let started = std::time::Instant::now();
        self.load.pumps += 1;
        let mut messages = 0;
        let unavailable = std::mem::take(&mut self.unavailable);
        let mut any = !unavailable.is_empty();
        if any {
            let error = ErrorObject::new(ErrorCode::TargetOffline, "connection lost");
            for call in unavailable {
                self.on_error(call, &error);
            }
        }
        for _ in 0..100_000 {
            let Some(msg) = self.link.poll() else { break };
            any = true;
            messages += 1;
            self.handle(msg);
        }
        if any {
            // Targets may have been added or changed: show the hub's SSH records on them.
            self.map_ssh_records();
            if self.state.copies.dirty && !self.state.hub.reconnecting { self.follow_copies(); }
            let elapsed = started.elapsed().as_micros() as u64;
            self.load.active_pumps += 1;
            self.load.messages += messages;
            self.load.max_messages = self.load.max_messages.max(messages);
            self.load.pump_us += elapsed;
            self.load.max_pump_us = self.load.max_pump_us.max(elapsed);
        }
        any |= self.poll_desktop_relay();
        let plans = self.pump_planning();
        self.pump_history_prefetch(std::time::Instant::now()) || any || plans
    }

    pub fn plan_supported(&self, key: &ThreadKey) -> bool {
        self.state.transcripts.get(key).and_then(|t| t.effective.as_ref())
            .is_some_and(|e| e.capabilities.contains(&hird_protocol::Capability::PlanMode))
    }

    fn plan_target_connected(&self, key: &ThreadKey) -> bool {
        self.state.hub.attached && !self.state.hub.reconnecting
            && self.state.target(&key.target).is_some_and(|t| t.connected())
    }

    pub fn list_plans(&mut self, key: &ThreadKey) {
        if !self.plan_target_connected(key) || self.pending.values().any(|c| matches!(c, Call::Plans(k) if k == key)) { return; }
        self.routed(&key.target, m::THREAD_PLANS_LIST, json!({ "threadId": key.thread }), Call::Plans(key.clone()));
    }

    pub fn read_plan(&mut self, key: &ThreadKey, revision: u32) {
        if self.plan_text.contains_key(&(key.clone(), revision))
            || self.pending.values().any(|c| matches!(c, Call::PlanRead(k, r) if k == key && *r == revision)) { return; }
        if !self.plan_target_connected(key) {
            self.plan_reads_waiting.insert((key.clone(), revision));
            return;
        }
        self.plan_reads_waiting.remove(&(key.clone(), revision));
        self.routed(&key.target, m::THREAD_PLAN_READ, json!({ "threadId": key.thread, "revision": revision }), Call::PlanRead(key.clone(), revision));
    }

    pub fn set_plan(&mut self, key: &ThreadKey, enabled: bool) {
        if !self.plan_supported(key) { return; }
        let op = self.op_id();
        self.routed(&key.target, m::THREAD_PLAN_SET, json!({ "threadId": key.thread, "opId": op, "enabled": enabled }), Call::PlanAction(key.clone()));
    }

    pub fn decide_plan(&mut self, key: &ThreadKey, revision: u32, feedback: Option<String>) {
        if !self.plan_supported(key) { return; }
        let op = self.op_id();
        self.routed(&key.target, m::THREAD_PLAN_DECIDE,
            json!({ "threadId": key.thread, "opId": op, "revision": revision, "implement": feedback.is_none(), "feedback": feedback }),
            Call::PlanAction(key.clone()));
    }

    fn pump_planning(&mut self) -> bool {
        let next = self.state.selected_thread().filter(|k| self.plan_target_connected(k) && self.plan_supported(k))
            .and_then(|k| self.state.transcripts.get(k).map(|t| {
                let rev = t.items().iter().rev().find_map(|i| match &i.body {
                    ItemBody::ProposedPlan(p) => Some(p.revision), _ => None,
                }).unwrap_or(0);
                let requests = t.items().iter().rev().take(32)
                    .filter(|i| matches!(&i.body, ItemBody::Request(r) if r.state == RequestState::Pending)).count();
                (k.clone(), rev, t.active_turn.is_some(), requests)
            }));
        if next == self.plan_watch { return false; }
        // Don't acknowledge a newer observation behind a list fetch that might already have
        // read its snapshot. The next pump will request it after the outstanding reply.
        if next.as_ref().is_some_and(|(key, ..)| self.pending.values().any(|c| matches!(c, Call::Plans(k) if k == key))) {
            return false;
        }
        self.plan_watch = next.clone();
        if let Some((key, ..)) = next {
            self.list_plans(&key);
            true
        } else { false }
    }

    /// Records renderer-side work without blocking or scheduling another frame.
    pub fn observe_frame(&mut self, elapsed: std::time::Duration) {
        let elapsed = elapsed.as_micros() as u64;
        let load = &mut self.load;
        load.frames += 1;
        load.frame_us += elapsed;
        load.max_frame_us = load.max_frame_us.max(elapsed);
        load.max_pumps_per_frame = load.max_pumps_per_frame.max(load.pumps - load.pumps_at_frame);
        load.pumps_at_frame = load.pumps;
        load.stop.frame();
        load.approval.frame();
    }

    /// Aggregate message-pump and rendering costs for the existing diagnostic report.
    pub fn load_summary(&self) -> String {
        let load = &self.load;
        format!(
            "messages={} active pumps={} max messages/pump={} mean pump={:.1} µs max pump={} µs\nframes={} mean frame={:.1} µs max frame={} µs max pumps/frame={}\nStop send to event {}\nStop send to frame {}\nApproval send to event {}\nApproval send to frame {}",
            load.messages, load.active_pumps, load.max_messages,
            load.pump_us as f64 / load.active_pumps.max(1) as f64, load.max_pump_us,
            load.frames, load.frame_us as f64 / load.frames.max(1) as f64, load.max_frame_us,
            load.max_pumps_per_frame,
            WindowControl::<TurnId>::summarize(&load.stop.to_event),
            WindowControl::<TurnId>::summarize(&load.stop.to_frame),
            WindowControl::<RequestId>::summarize(&load.approval.to_event),
            WindowControl::<RequestId>::summarize(&load.approval.to_frame),
        )
    }

    fn request(&mut self, method: &str, params: Value, call: Call) -> RpcId {
        let id = RpcId::Number(self.next_id);
        self.next_id += 1;
        if self.state.hub.reconnecting && !matches!(call, Call::Hello) {
            // This call never reached a link, unlike the unanswered calls from the old one.
            self.unavailable.push(call);
            return id;
        }
        self.pending.insert(id.clone(), call);
        self.link.send(Message::request(id.clone(), method, params));
        id
    }

    /// Queue a preview attach request on the existing hub link.
    pub fn preview_request(&mut self, method: &str, params: Value) -> RpcId {
        self.request(method, params, Call::Preview(RpcId::Number(self.next_id)))
    }

    /// Queue an attach-protocol notification for the hub (e.g. `stream/credit` for a terminal's
    /// output stream).
    pub fn notify(&mut self, method: &str, params: Value) {
        self.link.send(Message::notification(method, params));
    }

    fn browser_host_update(&mut self, update: attach::BrowserHostUpdate) {
        self.notify(attach::names::BROWSER_HOST, json!(update));
    }

    pub fn register_browser(&mut self, device: attach::BrowserDevice) {
        if self.browser_device.replace(device) != Some(device) && self.state.hub.attached {
            self.browser_host_update(attach::BrowserHostUpdate::Register { device });
        }
    }

    pub fn watch_browser(&mut self, key: &ThreadKey) {
        if self.browser_device.is_some() && self.browser_watch.as_ref() != Some(key) {
            self.browser_watch = Some(key.clone());
            if self.state.hub.attached {
                self.browser_host_update(attach::BrowserHostUpdate::Watch { target: key.target.clone(), thread_id: key.thread.clone() });
            }
        }
    }

    pub fn browser_host(&self, key: &ThreadKey) -> Option<&attach::BrowserHostState> {
        self.browser_hosts.get(key)
    }

    pub fn track_browser_host(&mut self, key: &ThreadKey) {
        if self.state.hub.attached && self.browser_device.is_some() {
            self.browser_host_update(attach::BrowserHostUpdate::Track { target: key.target.clone(), thread_id: key.thread.clone() });
        }
    }

    /// Report human desktop input at most once every five seconds; no periodic traffic.
    pub fn report_user_activity(&mut self) {
        if !self.state.hub.attached || !self.message_device.as_ref().is_some_and(|d| d.kind == hird_protocol::MessageClientKind::Egui) {
            return;
        }
        let now = Instant::now();
        if self.last_user_activity.is_some_and(|t| now.duration_since(t) < std::time::Duration::from_secs(5)) { return; }
        self.last_user_activity = Some(now);
        self.request(attach::names::USER_ACTIVITY, json!({}), Call::Ignore);
    }

    /// Send the first input immediately, coalescing bursts in the same surface without a timer.
    pub fn browser_interaction(&mut self, key: Option<&ThreadKey>) {
        self.report_user_activity();
        if !self.state.hub.attached {
            return;
        }
        let now = std::time::Instant::now();
        if self.browser_input.as_ref().is_some_and(|(last, at)| {
            last.as_ref() == key && now.duration_since(*at) < std::time::Duration::from_millis(100)
        }) {
            return;
        }
        self.browser_input = Some((key.cloned(), now));
        self.browser_host_update(match key {
            Some(key) => attach::BrowserHostUpdate::Interact { target: key.target.clone(), thread_id: key.thread.clone() },
            None => attach::BrowserHostUpdate::Activity,
        });
    }

    pub fn take_browser_revocations(&mut self) -> HashSet<ThreadKey> {
        std::mem::take(&mut self.browser_revocations)
    }

    pub fn select_browser_host(&mut self, key: &ThreadKey, device: attach::BrowserDevice) {
        if self.state.hub.attached {
            self.browser_input = None;
            self.browser_host_update(attach::BrowserHostUpdate::Select { target: key.target.clone(), thread_id: key.thread.clone(), device });
        }
    }

    /// Terminal input on its data stream (docs/13-terminal.md). Never blocks.
    pub fn send_terminal_data(&mut self, stream: hird_protocol::StreamId, bytes: Vec<u8>) {
        self.link.send_data(stream, bytes);
    }

    /// Terminal output that has arrived, in order.
    pub fn take_terminal_data(&mut self) -> Vec<(hird_protocol::StreamId, Vec<u8>)> {
        self.sort_data();
        std::mem::take(&mut self.terminal_data)
    }

    fn sort_data(&mut self) {
        while let Some((stream, bytes)) = self.link.poll_data() {
            // The attach reader owns this range, even before open and after hide.
            if stream.0 & attach::RELAY_STREAM_BIT != 0 {
                continue;
            }
            if self.desktops.stream == Some(stream) {
                self.desktops.frames.entry(stream).or_default().push_back(bytes);
            } else if self.state.target_browser.casts.values().any(|c| c.pictures == Some(stream)) {
                self.target_picture_data(stream, bytes);
            } else if self.tunnel_streams.contains(&stream) {
                self.tunnel_data.push((stream, bytes));
            } else {
                self.terminal_data.push((stream, bytes));
            }
        }
    }

    /// A tunnel's attach stream (from a `hub/preview/tunnel` answer): its data and notes go to
    /// [`Client::take_tunnel_data`] and [`Client::take_tunnel_notes`] from now on.
    pub fn track_tunnel(&mut self, stream: hird_protocol::StreamId) {
        self.tunnel_streams.insert(stream);
    }

    /// Stop tracking a tunnel (closed either way).
    pub fn forget_tunnel(&mut self, stream: hird_protocol::StreamId) {
        self.tunnel_streams.remove(&stream);
    }

    /// Tunnel bytes that have arrived, in order.
    pub fn take_tunnel_data(&mut self) -> Vec<(hird_protocol::StreamId, Vec<u8>)> {
        self.sort_data();
        std::mem::take(&mut self.tunnel_data)
    }

    /// `stream/credit` and `hub/preview/tunnelClose` for tunnels.
    pub fn take_tunnel_notes(&mut self) -> Vec<(String, Value)> {
        std::mem::take(&mut self.tunnel_notes)
    }

    /// Bytes for a tunnel (within the credit the hub granted). Never blocks.
    pub fn send_tunnel_data(&mut self, stream: hird_protocol::StreamId, bytes: Vec<u8>) {
        self.link.send_data(stream, bytes);
    }

    // ── Voice input (docs/plan/voice.md) ─────────────────────────────────────────────────

    /// The hub is on another machine (a phone over Tailscale): dictation audio goes to it as
    /// IMA ADPCM, a quarter of the bytes, where the hub can decode it (P618).
    pub fn set_compact_audio(&mut self, on: bool) {
        self.compact_audio = on;
    }

    /// Start dictating into a composer (a thread's or a new-thread draft's). Refused while a
    /// dictation is running, or when no transcriber is available
    /// ([`crate::voice::transcriber`], whose reason is the error). The hub makes the final
    /// choice; audio pushed with [`Client::voice_audio`] before it answers is queued.
    pub fn voice_start(&mut self, key: &crate::attachments::DraftRef, language: Option<String>) -> Result<(), String> {
        if self.dictation.is_some() {
            return Err("A dictation is already running.".into());
        }
        let chosen = match crate::voice::transcriber(&self.state, key) {
            hird_protocol::transcription::Choice::Ready(t) => t,
            hird_protocol::transcription::Choice::Unavailable(why) => return Err(why),
        };
        let mut dictation = crate::voice::Dictation::new(key.clone(), chosen.target, chosen.label, chosen.format);
        dictation.language = language;
        self.dictation = Some(dictation);
        self.dictation_outcome = None;
        if self.state.hub.reconnecting {
            // Recording starts now; the dictation starts once attached again (P618).
            if let Some(d) = self.dictation.as_mut() {
                d.suspended = true;
            }
        } else {
            self.send_voice_start();
        }
        Ok(())
    }

    /// `hub/voice/start` for the running dictation, under a new operation id.
    fn send_voice_start(&mut self) {
        let Some(d) = self.dictation.as_ref() else { return };
        let (key, language) = (d.key.clone(), d.language.clone());
        let (target, instance) = crate::voice::context_of(&self.state, &key);
        let thread = match &key {
            crate::attachments::DraftRef::Thread(k) => Some(k.thread.clone()),
            crate::attachments::DraftRef::New(_) => None,
        };
        let mono = d.format.as_ref().is_some_and(|f| f.format == hird_protocol::AudioEncoding::Pcm16le && f.channels == 1);
        // Best first: Opus where it can carry the format, else IMA ADPCM (P618).
        let opus = d.format.as_ref().is_some_and(|f| hird_protocol::opus_stream::supports(f.sample_rate, f.channels));
        let encodings = match (self.compact_audio && mono, opus) {
            (false, _) => Vec::new(),
            (true, true) => vec![hird_protocol::AudioEncoding::Opus, hird_protocol::AudioEncoding::ImaAdpcm],
            (true, false) => vec![hird_protocol::AudioEncoding::ImaAdpcm],
        };
        let params = attach::HubVoiceStartParams { op_id: self.op_id(), target, instance, thread_id: thread, language, encodings };
        self.request(attach::names::VOICE_START, serde_json::to_value(&params).unwrap_or_default(), Call::VoiceStart(key));
    }

    /// The connection to the hub is gone. A dictation whose recording was kept waits, still
    /// recording; any other ends with the connection (P618).
    fn voice_suspend(&mut self, why: &str) {
        let Some(d) = self.dictation.as_mut() else { return };
        if !d.suspend() {
            self.voice_finish(Some(why.to_owned()));
        }
    }

    /// Attached again: a suspended dictation starts anew with its whole recording, a new
    /// operation (the old one ended with the old connection: the hub cancels a window's
    /// dictations when it leaves). Its transcript replaces the words shown so far.
    fn voice_resume(&mut self) {
        match self.dictation.as_mut() {
            // Started while reconnecting and recorded past what is kept: the whole recording
            // cannot be sent again (as `voice_suspend` ends one that cannot be resumed).
            Some(d) if d.suspended && d.recorded.is_none() => {
                self.voice_finish(Some("The recording was too long to send after the connection to HIRD came back.".into()));
            }
            Some(d) if d.suspended => {
                d.resume();
                self.send_voice_start();
            }
            Some(_) => self.voice_finish(Some("The connection to HIRD was interrupted.".into())),
            None => {}
        }
    }

    /// Recorded audio, in the dictation's format. Sent as credit allows; never blocks.
    pub fn voice_audio(&mut self, pcm: &[u8]) {
        if let Some(d) = self.dictation.as_mut() {
            d.push_audio(pcm);
        }
        self.voice_flush();
    }

    /// The user stopped: no more audio. The final words arrive as the dictation's outcome.
    pub fn voice_stop(&mut self) {
        let Some(d) = self.dictation.as_mut() else { return };
        d.phase = crate::voice::DictationPhase::Stopping;
        self.voice_flush();
    }

    /// Drop the dictation and its words.
    pub fn voice_cancel(&mut self) {
        let Some(d) = self.dictation.as_mut() else { return };
        if d.suspended {
            // Nothing runs anywhere: the old stream ended with the old connection.
            self.dictation = None;
            return;
        }
        match d.stream {
            Some(stream) => {
                let params = json!({ "target": d.target, "stream": stream });
                self.request(attach::names::VOICE_CANCEL, params, Call::VoiceStream);
                self.dictation = None;
            }
            None => d.cancel_on_start = true,
        }
    }

    /// The running dictation: its phase and the words so far, to show in place in the composer.
    pub fn dictation(&self) -> Option<&crate::voice::Dictation> {
        self.dictation.as_ref()
    }

    /// The finished dictation's words and error, once: insert `text` at the composer's caret.
    pub fn take_dictation_outcome(&mut self) -> Option<crate::voice::DictationOutcome> {
        self.dictation_outcome.take()
    }

    fn voice_started(&mut self, key: &crate::attachments::DraftRef, result: Value) {
        let Ok(started) = serde_json::from_value::<attach::HubVoiceStartResult>(result) else {
            self.voice_finish(Some("The hub answered the dictation start in a form this HIRD does not read.".into()));
            return;
        };
        let opened = started.opened;
        let Some(d) = self.dictation.as_mut().filter(|d| &d.key == key && d.stream.is_none()) else {
            // Nobody waits for it any more: end it on the transcriber's target.
            self.request(attach::names::VOICE_CANCEL, json!({ "target": started.target, "stream": opened.stream }), Call::VoiceStream);
            return;
        };
        d.target = started.target;
        d.label = started.label;
        d.stream = Some(opened.stream);
        d.credit = opened.initial_credit;
        d.format = Some(opened.format);
        d.encoder = d.format.as_ref().and_then(|f| crate::voice::Codec::agreed(started.encoding.as_ref(), f));
        if d.cancel_on_start {
            self.voice_cancel();
            return;
        }
        if d.phase == crate::voice::DictationPhase::Starting {
            d.phase = crate::voice::DictationPhase::Recording;
        }
        self.voice_flush();
    }

    /// Sends what the credit allows, then `hub/voice/stop` once the user has stopped.
    fn voice_flush(&mut self) {
        let Some(d) = self.dictation.as_mut() else { return };
        while let Some((stream, bytes)) = d.next_chunk() {
            self.link.send_data(stream, bytes);
        }
        if d.phase == crate::voice::DictationPhase::Stopping && !d.stop_sent && let Some(stream) = d.stream {
            d.stop_sent = true;
            let params = json!({ "target": d.target, "stream": stream, "bytes": d.total_bytes() });
            self.request(attach::names::VOICE_STOP, params, Call::VoiceStream);
        }
    }

    fn on_voice_note(&mut self, method: &str, params: &Value) {
        let Some(d) = self.dictation.as_mut() else { return };
        if params.get("target").is_some_and(|t| t != &serde_json::to_value(&d.target).unwrap_or_default())
            || d.stream.is_none_or(|s| params.get("stream") != Some(&serde_json::to_value(s).unwrap_or_default()))
        {
            return;
        }
        if method == attach::names::VOICE_TRANSCRIPT {
            if let Some(text) = params.get("text").and_then(Value::as_str) {
                d.text = text.to_owned();
            }
            d.is_final |= params.get("final").and_then(Value::as_bool) == Some(true);
            return;
        }
        let mut error = params.get("error").and_then(Value::as_str).map(str::to_owned);
        if error.is_none() && d.dropped > 0 {
            error = Some("Some of the audio was lost because the target did not keep up.".into());
        }
        self.voice_finish(error);
    }

    /// Ends the running dictation, keeping its words for the UI.
    fn voice_finish(&mut self, error: Option<String>) {
        if let Some(d) = self.dictation.take() {
            self.dictation_outcome = Some(crate::voice::DictationOutcome { key: d.key, text: d.text, error });
        }
    }

    // ── Voice call (docs/plan/voice-call.md) ─────────────────────────────────────────────

    /// Start a voice call with a thread from the renderer's complete SDP offer. Refused while a
    /// call is running in this window, or when the thread cannot call now
    /// ([`crate::voice_call::offered`]). The answer arrives in [`Client::voice_call`].
    /// `language` (a BCP-47 tag) is sent only where the thread's effective capabilities contain
    /// `voiceCallLanguage`; elsewhere the call speaks the harness's default.
    pub fn voice_call_start(&mut self, key: &ThreadKey, sdp_offer: String, language: Option<String>) -> Result<(), String> {
        self.voice_call_start_inner(key, sdp_offer, language, None)
    }

    pub fn voice_call_start_invited(&mut self, key: &ThreadKey, sdp_offer: String, language: Option<String>, invite: &str) -> Result<(), String> {
        if !self.incoming_agent_call.as_ref().is_some_and(|p| p["id"].as_str() == Some(invite) && p["threadId"].as_str() == Some(key.address().as_str())) {
            return Err("This incoming call has expired or was withdrawn.".into());
        }
        self.voice_call_start_inner(key, sdp_offer, language, Some(invite.to_owned()))
    }

    fn voice_call_start_inner(&mut self, key: &ThreadKey, sdp_offer: String, language: Option<String>, incoming_call_id: Option<String>) -> Result<(), String> {
        if self.voice_call.is_some() {
            return Err("A voice call is already running in this window.".into());
        }
        let effective = self.state.transcripts.get(key).and_then(|t| t.effective.as_ref());
        if incoming_call_id.is_none() && !crate::voice_call::offered(effective) {
            return Err("This thread cannot take a voice call.".into());
        }
        if sdp_offer.trim().is_empty() {
            return Err("The voice call has no SDP offer.".into());
        }
        let language = language.filter(|_| incoming_call_id.is_some() || crate::voice_call::speaks_language(effective));
        let op_id = self.op_id();
        let params = json!(attach::HubVoiceCallStartParams {
            target: key.target.clone(),
            start: hird_protocol::VoiceCallStartParams {
                op_id, thread_id: key.thread.clone(), sdp_offer, language, parked: None, call_reason: None,
            },
            resume_call_id: self.resumable_calls.get(key).filter(|_| incoming_call_id.is_none()).map(|(id, _)| id.clone()),
            incoming_call_id,
            reports_media_ready: true,
        });
        self.voice_call = Some(crate::voice_call::VoiceCall::new(key.clone()));
        self.voice_call_outcome = None;
        self.request(attach::names::VOICE_CALL_START, params, Call::VoiceCallStart(key.clone()));
        Ok(())
    }

    /// Hang up the running call. Its end arrives as the call's outcome.
    pub fn voice_call_end(&mut self) {
        let Some(c) = self.voice_call.as_mut() else { return };
        if c.end_sent {
            return;
        }
        c.phase = crate::voice_call::CallPhase::Ending;
        match c.call_id.clone() {
            Some(call) => {
                c.end_sent = true;
                let params = json!({ "target": c.key.target, "callId": call });
                self.request(attach::names::VOICE_CALL_END, params, Call::VoiceCallEnd);
            }
            None => c.end_on_start = true,
        }
    }

    /// Report actual media connectivity or loss, not merely SDP acceptance.
    pub fn voice_call_media(&mut self, connected: bool) {
        let Some(c) = self.voice_call.as_ref() else { return };
        if let Some(id) = &c.call_id {
            let params = json!({"target": c.key.target, "callId": id, "connected": connected});
            self.request(attach::names::VOICE_CALL_READY, params, Call::Ignore);
        }
    }

    /// Release a failed media peer without hanging up its target call.
    pub fn voice_call_pause(&mut self) {
        let Some(c) = self.voice_call.as_ref() else { return };
        if let Some(id) = &c.call_id {
            let params = json!({"target": c.key.target, "callId": id});
            self.request(attach::names::VOICE_CALL_PAUSE, params, Call::Ignore);
            self.voice_call_finish(None);
        } else {
            self.voice_call_end();
        }
    }

    pub fn voice_call_resumable(&self, key: &ThreadKey) -> bool {
        self.resumable_calls.contains_key(key)
    }

    pub fn voice_call_resume_status(&self, key: &ThreadKey) -> Option<&'static str> {
        self.resumable_calls.get(key).map(|(_, ended)| if *ended {
            "Interrupted call · Call again to resume"
        } else {
            "Ongoing call · Call again to resume"
        })
    }

    /// The running call: its phase, the SDP answer for the renderer's peer, what was said.
    pub fn voice_call(&self) -> Option<&crate::voice_call::VoiceCall> {
        self.voice_call.as_ref()
    }

    /// The finished call's error and transcript, once.
    pub fn take_voice_call_outcome(&mut self) -> Option<crate::voice_call::CallOutcome> {
        self.voice_call_outcome.take()
    }

    fn voice_call_started(&mut self, key: &ThreadKey, result: Value) {
        let Ok(started) = serde_json::from_value::<hird_protocol::VoiceCallStartResult>(result) else {
            self.voice_call_finish(Some("The target answered the call start in a form this HIRD does not read.".into()));
            return;
        };
        let Some(c) = self.voice_call.as_mut().filter(|c| &c.key == key && c.call_id.is_none()) else {
            // Nobody waits for it any more: hang up on the target.
            self.request(attach::names::VOICE_CALL_END, json!({ "target": key.target, "callId": started.call_id }), Call::VoiceCallEnd);
            return;
        };
        c.call_id = Some(started.call_id);
        if c.end_on_start {
            self.voice_call_end();
            return;
        }
        if c.phase == crate::voice_call::CallPhase::Starting {
            c.phase = crate::voice_call::CallPhase::Connecting;
        }
    }

    fn on_voice_call_note(&mut self, method: &str, params: &Value) {
        let Some(c) = self.voice_call.as_mut() else { return };
        if c.call_id.as_deref().is_none_or(|id| params.get("callId").and_then(Value::as_str) != Some(id))
            || params.get("target").and_then(Value::as_str) != Some(c.key.target.as_str())
        {
            return;
        }
        match method {
            attach::names::VOICE_CALL_ANSWER => {
                if c.answer.is_none() && let Some(sdp) = params.get("sdpAnswer").and_then(Value::as_str) {
                    c.answer = Some(sdp.to_owned());
                }
            }
            attach::names::VOICE_CALL_TRANSCRIPT => {
                let Ok(p) = serde_json::from_value::<hird_protocol::VoiceCallTranscriptParams>(params.clone()) else { return };
                if matches!(p.role, hird_protocol::VoiceCallRole::User | hird_protocol::VoiceCallRole::Assistant) {
                    c.heard(p.role, &p.text, p.is_final);
                }
            }
            _ => match params.get("state").and_then(Value::as_str) {
                Some("active") if c.phase != crate::voice_call::CallPhase::Ending => c.phase = crate::voice_call::CallPhase::Active,
                Some("ended") => {
                    let error = params.get("error").and_then(Value::as_str).map(str::to_owned);
                    self.voice_call_finish(error);
                }
                _ => {}
            },
        }
    }

    /// Ends the running call, keeping its transcript for the UI.
    fn voice_call_finish(&mut self, error: Option<String>) {
        if let Some(c) = self.voice_call.take() {
            self.voice_call_outcome = Some(crate::voice_call::CallOutcome { key: c.key, error, transcript: c.transcript });
        }
    }

    /// Terminal notifications from the hub since the last call: `hub/terminal/title`,
    /// `hub/terminal/exited`, and `stream/credit` (input credit for a terminal stream).
    pub fn take_terminal_notes(&mut self) -> Vec<(String, Value)> {
        std::mem::take(&mut self.terminal_notes)
    }

    /// Collect completed preview attach requests without waiting for the hub.
    pub fn take_preview_replies(&mut self) -> Vec<(RpcId, Result<Value, String>)> {
        std::mem::take(&mut self.preview_replies)
    }

    /// Agent browser calls the hub offered this window (docs/11-preview.md#agents). Each
    /// must be answered once with [`Client::answer_browser_call`].
    pub fn take_browser_calls(&mut self) -> Vec<(RpcId, attach::BrowserCallParams)> {
        std::mem::take(&mut self.browser_calls)
    }

    /// Answer an agent browser call. `method_not_found` makes the hub offer the call to
    /// another window.
    pub fn answer_browser_call(&mut self, id: RpcId, outcome: Result<hird_protocol::BrowserCallResult, ErrorObject>) {
        self.answer_window_call(id,outcome.map(|r| serde_json::json!(r)));
    }

    pub fn answer_window_call(&mut self,id: RpcId,outcome: Result<Value, ErrorObject>) {
        self.link.send(match outcome {
            Ok(result) => Message::Response { id, result },
            Err(error) => Message::Error { id: Some(id), error },
        });
    }

    fn routed(&mut self, target: &TargetId, method: &str, params: Value, call: Call) {
        let env = RoutedRequest { target: target.clone(), method: method.to_owned(), params };
        let value = serde_json::to_value(env).unwrap_or(Value::Null);
        self.request(attach::names::REQUEST, value, call);
    }

    /// Run an ephemeral support diagnosis on a connected target.
    pub fn troubleshoot(&mut self, target: &TargetId, params: hird_protocol::TroubleshootParams) -> RpcId {
        let id = RpcId::Number(self.next_id);
        self.routed(target, m::DIAGNOSTICS_TROUBLESHOOT, json!(params), Call::Troubleshoot(id.clone()));
        id
    }

    /// Collect the last diagnosis response without waiting for the hub.
    pub fn take_troubleshoot_reply(&mut self) -> Option<(RpcId, Result<hird_protocol::TroubleshootResult, String>)> {
        self.troubleshoot_reply.take()
    }

    /// Read the hub-owned skill index.
    pub fn catalog_list(&mut self) {
        if !self.pending.values().any(|c| *c == Call::CatalogList) {
            self.request(attach::names::CATALOG_SKILLS, json!({}), Call::CatalogList);
        }
    }

    /// Load one skill to edit on the window.
    pub fn catalog_edit(&mut self, id: &str) -> RpcId {
        self.catalog_request(attach::names::CATALOG_SKILLS, json!({ "id": id }))
    }

    /// Save the user's latest edit against the revision they opened.
    pub fn catalog_save(&mut self, skill: hird_protocol::CatalogSkillSave) -> RpcId {
        self.catalog_request(attach::names::CATALOG_SKILL_SAVE, json!(skill))
    }

    /// Remove a user-owned entry.
    pub fn catalog_remove(&mut self, skill: hird_protocol::CatalogSkillRemove) -> RpcId {
        self.catalog_request(attach::names::CATALOG_SKILL_REMOVE, json!(skill))
    }

    fn catalog_request(&mut self, method: &str, params: Value) -> RpcId {
        self.request(method, params, Call::CatalogEdit(RpcId::Number(self.next_id)))
    }

    /// Window choices the hub changed itself (a theme imported on another client), to apply
    /// as stored values.
    pub fn take_ui_state_changes(&mut self) -> Vec<(String, Value)> {
        std::mem::take(&mut self.ui_state_changes)
    }

    /// Collect an edit reply without blocking the window.
    pub fn take_catalog_reply(&mut self) -> Option<(RpcId, Result<Value, String>)> {
        self.catalog_reply.take()
    }

    /// Ask the hub to resize an image stored on a target. Returns false when this
    /// attachment has already reported that it only supports chunk reads.
    pub fn read_image_preview(&mut self, token: u64, target: &TargetId, upload_id: &hird_protocol::UploadId, max_edge: u32) -> bool {
        if !self.image_preview_supported {
            return false;
        }
        let params = attach::HubUploadPreviewParams { target: target.clone(), upload_id: upload_id.clone(), max_edge };
        self.request(attach::names::UPLOAD_PREVIEW, json!(params), Call::ImagePreview(token));
        true
    }

    /// Fetch one bounded chunk of an image stored on a connected target.
    pub fn read_image_chunk(&mut self, token: u64, target: &TargetId, id: &hird_protocol::UploadId, offset: u64) {
        self.read_upload_chunk(target, id, offset, Call::ImageChunk(token));
    }

    /// Read a published snapshot over its originating target connection.
    pub fn read_artifact_chunk(&mut self, token: u64, target: &TargetId, id: &hird_protocol::UploadId, offset: u64) {
        self.read_upload_chunk(target, id, offset, Call::ArtifactChunk(token));
    }

    fn read_upload_chunk(&mut self, target: &TargetId, id: &hird_protocol::UploadId, offset: u64, recipient: Call) {
        let params = hird_protocol::UploadReadParams { upload_id: id.clone(), offset, max_bytes: 512 * 1024 };
        self.routed(target, m::UPLOAD_READ, json!(params), recipient);
    }

    /// Fetch one bounded chunk of a clipboard image stored with the local draft.
    pub fn read_draft_image_chunk(&mut self, token: u64, id: &str, offset: u64) {
        self.request("hub/drafts/blob/read", json!({ "blobId": id, "offset": offset }), Call::ImageChunk(token));
    }

    fn apply_session_discovery(&mut self, target: &TargetId, result: Value) {
        if let Ok(result) = serde_json::from_value::<hird_protocol::DiscoveryCapsResult>(result)
            && let Some(record) = self.state.target_mut(target)
        {
            record.session_discovery = result.caps.auto_discover;
        }
    }

    /// Whether the target's discovery setting is being read or written.
    pub fn session_discovery_pending(&self, target: &TargetId) -> bool {
        self.pending.values().any(|call| matches!(call, Call::SessionDiscovery { target: t, .. } if t == target))
    }

    /// Pause or resume automatic session discovery on a connected target.
    pub fn set_session_discovery(&mut self, target: &TargetId, enabled: bool) {
        if self.session_discovery_pending(target) || !self.state.target(target)
            .is_some_and(|record| record.connected() && record.session_discovery.is_some_and(|on| on != enabled))
        {
            return;
        }
        let op = self.op_id();
        self.routed(target, m::DISCOVERY_CAPS, json!({ "opId": op, "update": { "autoDiscover": enabled } }),
            Call::SessionDiscovery { target: target.clone(), write: true });
    }

    /// A fresh operation id: this host, this window run, a counter (D159).
    pub fn op_id(&mut self) -> OpId {
        self.ops += 1;
        let me = self.state.client_id.clone().unwrap_or_default();
        if self.run.is_empty() {
            OpId::new(format!("op-{me}-{}", self.ops))
        } else {
            OpId::new(format!("op-{me}-{}-{}", self.run, self.ops))
        }
    }

    /// Sets this window run's unique part of operation ids (the window picks it at start from
    /// the clock and the process; `hird-core` has no clock). Without it — tests, the demo — the
    /// ids are only unique within one run.
    pub fn set_run(&mut self, run: impl Into<String>) {
        self.run = run.into();
    }

    // ── incoming ────────────────────────────────────────────────────────────────────────

    fn handle(&mut self, msg: Message) {
        match msg {
            Message::Response { id, result } => {
                if let Some(call) = self.pending.remove(&id) {
                    let view = call.view_read_key().filter(|key| self.resubscribe_after_read.contains(*key)).cloned();
                    self.on_result(call, result);
                    if let Some(key) = view { self.resume_subscription_after_read(&key); }
                }
            }
            Message::Error { id, error } => {
                if let Some(call) = id.and_then(|id| self.pending.remove(&id)) {
                    // After a build mismatch the hub refuses every request with the same
                    // reason. Only the hello's answer says it (as the hello outcome, which each
                    // window words for its case); the others' would repeat it as errors.
                    if !matches!(call, Call::Hello)
                        && matches!(error.code.as_str(), hub_names::HUB_OUTDATED | hub_names::WINDOW_OUTDATED)
                    {
                        return;
                    }
                    let view = call.view_read_key().filter(|key| self.resubscribe_after_read.contains(*key)).cloned();
                    self.on_error(call, &error);
                    if let Some(key) = view { self.resume_subscription_after_read(&key); }
                } else {
                    self.state.hub.last_error = Some(error.message);
                }
            }
            Message::Notification { method, params } => self.on_notification(&method, params),
            Message::Request { id, method, params } if method == attach::names::THEME_CALL => {
                match serde_json::from_value(params) {
                    Ok(call) => self.theme_calls.push((id,call)),
                    Err(e) => self.answer_window_call(id,Err(ErrorObject::new(ErrorCode::InvalidParams,e.to_string()))),
                }
            }
            Message::Request { id, method, params } if method == attach::names::BROWSER_CALL => {
                match serde_json::from_value::<attach::BrowserCallParams>(params) {
                    Ok(call) => self.browser_calls.push((id, call)),
                    Err(e) => {
                        let error = ErrorObject::new(ErrorCode::InvalidParams, format!("bad {method}: {e}"));
                        self.link.send(Message::Error { id: Some(id), error });
                    }
                }
            }
            Message::Request { id, method, .. } => {
                let err = ErrorObject::new(ErrorCode::MethodNotFound, format!("the window does not serve {method}"));
                self.link.send(Message::Error { id: Some(id), error: err });
            }
        }
    }

    fn on_result(&mut self, call: Call, result: Value) {
        match call {
            Call::TargetBrowser(c) => self.on_target_browser_result(c, result),
            Call::ProjectIcon(id) => self.project_icon_replies.push((id, Ok(result))),
            Call::ProjectIconStatus(id, op_id) => {
                // Apply status on intake, not after pump: a progress notification following
                // this response in the same pump is newer, even when it has the same stage.
                let reply=match serde_json::from_value::<Option<attach::ProjectIconOperation>>(result.clone()) {
                    Ok(Some(op)) if op.op_id==op_id => {
                        if let Some(snapshot)=self.state.project_icons.as_mut() {
                            if op.expected.is_some() || snapshot.operations.iter().any(|o|o.op_id==op_id) {
                                snapshot.operations.retain(|o|o.op_id!=op_id);
                                snapshot.operations.push(op);
                            }
                        }
                        Ok(result)
                    }
                    Ok(None) => {
                        if let Some(op)=self.state.project_icons.as_mut().and_then(|s|s.operations.iter_mut().find(|o|o.op_id==op_id)) {
                            op.state="outcomeUnknown".into(); op.staging_id=None; op.manifest=None;
                            op.error=Some("The hub no longer has a receipt. This attempt was not retried.".into());
                        }
                        Ok(result)
                    }
                    _=>Err("The hub returned an invalid operation receipt".into()),
                };
                self.project_icon_replies.push((id,reply));
            }
            Call::ProjectIconList => self.state.project_icons = serde_json::from_value(result).ok(),
            Call::FamilyArchiveReview(request_id) => {
                if let Some(review) = self.family_archive_review.as_mut().filter(|r| r.request_id == request_id) {
                    review.result = Some(serde_json::from_value(result).map_err(|_| "The hub returned an invalid family review.".into()));
                }
            }
            Call::FamilyArchiveStatus(cleanup_id) => self.finish_family_archive_status(&cleanup_id, result),
            Call::Archive { key, archived } => {
                if let Some(record) = self.state.threads.get_mut(&key) { record.summary.archived = archived; }
                if archived && self.state.view.get(&key).is_some_and(|view| view.pinned || view.muted) {
                    self.set_view(&key, crate::state::ViewPatch {
                        pinned: Some(false), muted: Some(false), muted_until: Some(None), ..Default::default()
                    });
                }
            }
            Call::ImportTheme(_) | Call::ImportBlobBegin { .. } | Call::ImportBlobStep(_) | Call::ImportBlobEnd { .. }
            | Call::ImportFont(_) | Call::FontsList | Call::FontRead { .. } => self.on_import_result(call, result),
            Call::Hello => {
                let Ok(hello) = serde_json::from_value::<HelloResult>(result) else {
                    self.reject_hello("The hub returned an invalid hello.".into());
                    return;
                };
                if let Some(expected) = &self.expected_hub_id
                    && hello.hub_id.as_ref() != Some(expected)
                {
                    self.reject_hello("This address answered as a different hub.".into());
                    return;
                }
                self.expected_hub_id = hello.hub_id.clone().filter(|id| !id.is_empty());
                self.state.hub.hub_kind = hello.hub_kind;
                self.host_update_after_hello(&hello.build);
                if hello.build != self.build {
                    // The hub accepted the hello but is another build: only `hub/shutdown` is
                    // allowed now. (An older window is refused with an error instead.)
                    self.state.hub.outcome = HelloOutcome::HubOutdated { hub_build: hello.build.clone() };
                    self.state.hub.build = Some(hello.build);
                    return;
                }
                self.state.hub.offer_recovery = false;
                let resumed = std::mem::take(&mut self.state.hub.reconnecting);
                self.state.hub.attached = true;
                // The app changed sides while the hello was unanswered: the hub still holds the
                // hello's value, and a phone back in front would get no live transcript events.
                // Sent first, so the subscriptions below are not held as missed.
                if self.background != self.hello_background {
                    self.hello_background = self.background;
                    self.request(attach::names::CLIENT_VISIBILITY,
                        json!(attach::ClientVisibilityParams { background: self.background, resume: None }), Call::Visibility);
                }
                self.state.hub.desktop_time_zone = hello.desktop_time_zone == Some(true);
                self.state.hub.thread_family_retention = hello.thread_family_retention == Some(true);
                self.state.hub.thread_family_delete = hello.thread_family_delete == Some(true);
                self.state.hub.thread_wake = hello.thread_wake == Some(true);
                self.state.hub.finish_notice = hello.finish_notice == Some(true);
                self.state.hub.tailnet_machines = hello.tailnet_machines == Some(true);
                self.state.hub.tailnet_targets = hello.tailnet_targets == Some(true);
                self.state.hub.tailnet_migrate = hello.tailnet_migrate == Some(true);
                self.state.hub.message_source = hello.message_source == Some(true);
                // Only an unsettled result is reopened on attach. A settled one was shown to the
                // window that ran it; reopening it on every attach showed it forever (owner, 2026-12-05).
                if self.family_archive_report.is_none()
                    && let Some(pending) = hello.latest_family_retention
                    && family_result_unsettled(&pending.result.status)
                    && self.dismissed_family_archive.as_ref() != Some(&pending.cleanup_id) {
                    self.family_archive_report = Some(crate::family_archive::FamilyArchiveReport {
                        cleanup_id: pending.cleanup_id, members: pending.members, result: Some(pending.result), error: None,
                    });
                }
                if let Some(report) = &self.family_archive_report {
                    self.check_family_archive(report.cleanup_id.clone());
                }
                if let Some(device) = self.browser_device {
                    self.browser_host_update(attach::BrowserHostUpdate::Register { device });
                }
                if let Some(key) = self.browser_watch.take() {
                    self.watch_browser(&key);
                }
                self.state.hub.outcome = HelloOutcome::Attached;
                self.state.hub.last_error = None;
                self.image_preview_supported = true;
                // A dictation of an earlier attachment is gone with its stream; one that kept
                // its recording starts again with it (P618).
                self.voice_resume();
                // A new media peer needs an explicit resume; discover the hub's grace-period calls.
                self.voice_call_finish(Some("The connection to HIRD was interrupted.".into()));
                self.resumable_calls.clear();
                self.incoming_agent_call = None;
                self.request(attach::names::VOICE_CALL_LIST, json!({}), Call::Ignore);
                // The hub tells the window its own client id ("answered by you").
                if let Some(id) = hello.client_id {
                    self.state.client_id = Some(id);
                }
                self.state.hub.hub_id = hello.hub_id;
                self.state.hub.host_name = hello.host_name;
                self.state.hub.moved_from = hello.moved_from;
                self.state.hub.build = Some(hello.build);
                self.project_icons_list();
                self.request(hub_names::SETTINGS_GET, json!({}), Call::HubSettings);
                let known = self.view_revision.clone().map_or_else(|| json!({}), |r| json!({ "revision": r }));
                self.request(hub_names::VIEW_GET, known, Call::View);
                self.request(hub_names::TAGS_GET, json!({}), Call::Tags);
                if self.request_feed {
                    self.request(attach::names::NOTIFICATIONS_SUBSCRIBE, json!({}), Call::RequestFeed);
                }
                // Tell the (new) hub what this window shows again.
                if let Some(cards) = self.visible_requests.take() { self.set_visible_requests(cards); }
                if let Some(keys) = self.showing.take() {
                    self.set_showing(keys);
                }
                self.restore_drafts();
                self.catalog_list();
                self.hub_fonts_may_have_changed();
                self.load_inboxes();
                self.rewatch_dashboard();
                self.load_rate_limits();
                self.load_ssh_records();
                self.load_tailnet_machines();
                self.load_tailnet_run();
                let ids: Vec<(TargetId, bool)> =
                    hello.targets.iter().map(|t| (t.id.clone(), t.state.status == attach::ConnectionStatus::Connected)).collect();
                self.state.set_targets(hello.targets);
                self.sync_target_notices();
                self.state.hub.index_pending = ids.iter().map(|(id, _)| id.clone()).collect();
                for (id, _connected) in ids {
                    // Cached index and providers are served by the hub even while offline.
                    self.load_target(&id);
                }
                if resumed {
                    self.dispatch_unsent();
                    self.check_running_uploads();
                    let gone: Vec<_> = self.state.threads.keys().filter(|key| self.state.target(&key.target).is_none()).cloned().collect();
                    for key in gone {
                        self.state.remove_thread(&key);
                    }
                    let held: Vec<_> = self.state.transcripts.keys().filter(|key|
                        !self.state.copies.detached.contains(*key) && self.state.target(&key.target).is_some()
                        && !self.pending.values().any(|call| matches!(call, Call::Subscribe(k) if k == *key))
                    ).cloned().collect();
                    for key in held {
                        self.subscribe(&key);
                    }
                }
            }
            Call::Targets => {
                if let Ok(r) = serde_json::from_value::<attach::TargetsListResult>(result) {
                    self.state.set_targets(r.targets);
                    self.sync_target_notices();
                }
            }
            Call::Providers(t) => {
                if let Ok(r) = serde_json::from_value::<ProviderListResult>(result) {
                    self.state.apply_providers(&t, r.providers, true);
                    if let Some(rec) = self.state.targets.iter_mut().find(|x| x.entry.id == t) {
                        rec.providers_fresh = rec.connected();
                    }
                }
            }
            Call::SessionDiscovery { target, .. } => self.apply_session_discovery(&target, result),
            Call::InstanceList(t) => {
                if let Ok(r) = serde_json::from_value::<hird_protocol::ProviderInstanceListResult>(result)
                    && let Some(rec) = self.state.targets.iter_mut().find(|x| x.entry.id == t)
                {
                    rec.instance_configs = Some(r.instances);
                }
            }
            Call::InstanceChanged(t) | Call::InstanceHome { target: t, .. } => {
                self.list_instances(&t);
                self.routed(&t, m::PROVIDER_LIST, json!({}), Call::Providers(t.clone()));
            }
            Call::Maintain { target, instance, action } => self.on_maintained(target, instance, action, result),
            Call::SignInCode { target, instance } => {
                self.set_code_state(&target, &instance, crate::settings::maintenance::CodeState::Sent);
            }
            Call::ForkPreview { key, instance } => {
                let state = match serde_json::from_value::<hird_protocol::ThreadForkPreviewResult>(result) {
                    Ok(r) => ForkPreviewState::Ready(r),
                    Err(e) => ForkPreviewState::Failed(format!("The preview could not be read: {e}")),
                };
                self.state.fork_previews.insert((key, instance), state);
            }
            Call::FsList { target, path } => {
                let state = match serde_json::from_value::<hird_protocol::FsListResult>(result) {
                    Ok(r) => FsListingState::Ready(r),
                    Err(e) => FsListingState::Failed(e.to_string()),
                };
                self.state.fs_reloading.remove(&(target.clone(), path.clone()));
                self.state.fs_listings.insert((target, path), state);
            }
            Call::Skills(key) => {
                let state = match serde_json::from_value::<hird_protocol::SkillsListResult>(result) {
                    Ok(r) => crate::skills::SkillsState::Ready(r.skills),
                    Err(e) => crate::skills::SkillsState::Failed(e.to_string()),
                };
                self.state.skills.insert(key, state);
            }
            Call::Explain(key, item, request) => self.finish_explanation(key, item, request, result.get("text").and_then(Value::as_str)),
            Call::Tags => {
                if let Some(tags) = crate::tags::parse_list(&result) {
                    self.state.tags = tags;
                }
            }
            // `hub/tags/changed` brings the new list to every window, this one included.
            Call::TagChange(_) => {}
            Call::View if result.get("unchanged").and_then(Value::as_bool) == Some(true) => {}
            Call::View | Call::KeepOrphans => {
                self.state.apply_view(&result);
                self.view_revision = matches!(call, Call::View)
                    .then(|| result.get("revision").and_then(Value::as_str).map(str::to_owned)).flatten();
                self.clear_shown_unseen();
            }
            Call::RequestFeed => {
                if let Ok(feed) = serde_json::from_value(result) {
                    self.state.hub.request_feed = Some(feed);
                }
            }
            Call::FeedRespond { .. } => {}
            Call::UiStateGet => {
                let values = result.get("values").and_then(Value::as_object).cloned().unwrap_or_default();
                self.ui_state = Some(values.into_iter().collect());
            }
            Call::ComposerHistoryGet => {
                let value = &result["values"][attach::COMPOSER_HISTORY];
                self.composer_history = Some(Ok(attach::history_entries(value).map(str::to_owned).collect()));
            }
            Call::HubSettings | Call::AgentCallSettings => {
                self.state.hub.explanations = result.pointer("/settings/explanations").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default();
                self.state.hub.notifications = result.pointer("/settings/notifications").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default();
                self.state.hub.time_zone = result.pointer("/settings/timeZone").and_then(Value::as_str).map(str::to_owned);
                self.state.hub.effective_time_zone = result["effectiveTimeZone"].as_str().map(str::to_owned);
                self.state.hub.agent_call_quiet_periods = result.pointer("/settings/agentCallQuietPeriods").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default();
                self.state.hub.agent_call_policy = result.pointer("/settings/agentCallPolicy").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default();
                self.state.hub.agent_call_ring_secs = result.pointer("/settings/agentCallRingSecs").and_then(Value::as_u64).and_then(|v| u32::try_from(v).ok());
                self.state.hub.diagnostic_telemetry = result.pointer("/settings/diagnosticTelemetry").and_then(Value::as_bool);
                self.state.hub.auto_settle_on_pr_merge = result.pointer("/settings/autoSettleOnPrMerge").and_then(Value::as_bool).unwrap_or(false);
                self.state.hub.always = result.get("settings").and_then(|s| s.get("always")).and_then(Value::as_bool);
                self.state.hub.tailscale_attach = result.pointer("/settings/tailscaleAttach").and_then(Value::as_bool);
                if let Some(status) = result.get("tailscale") {
                    self.state.hub.tailscale_status = crate::state::tailscale_status_line(status);
                }
            }
            call @ (Call::ScheduleList(_) | Call::ScheduleSave { .. } | Call::ScheduleAction { .. }) => self.schedule_result(call, result),
            Call::Projects(t) => {
                if let Ok(r) = serde_json::from_value::<hird_protocol::ProjectListResult>(result) {
                    self.state.set_projects(&t, r.projects);
                }
            }
            Call::ProjectCreate { target, for_draft } => {
                let Ok(r) = serde_json::from_value::<hird_protocol::ProjectResult>(result) else { return };
                let p = crate::projects::Project::from_wire(&target, r.project);
                let id = p.id.clone();
                if !self.state.projects.iter().any(|x| x.id == id) {
                    self.state.projects.push(p);
                }
                if let Some(d) = for_draft {
                    self.set_draft_project(d, &id);
                }
            }
            Call::ProjectClone { target, for_draft, op } => {
                let Ok(r) = serde_json::from_value::<hird_protocol::ProjectResult>(result) else {
                    self.state.project_clones.insert(op, crate::state::CloneStatus::Failed { message: "The machine's answer could not be read.".into(), unknown: true, shown: false });
                    return;
                };
                let p = crate::projects::Project::from_wire(&target, r.project);
                let id = p.id.clone();
                if !self.state.projects.iter().any(|x| x.id == id) {
                    self.state.projects.push(p);
                }
                if let Some(d) = for_draft {
                    self.set_draft_project(d, &id);
                }
                self.state.project_clones.insert(op, crate::state::CloneStatus::Done);
            }
            Call::ProjectsFolder { target, .. } => {
                if let Ok(r) = serde_json::from_value::<hird_protocol::ProjectsFolderResult>(result) {
                    self.state.projects_folders.insert(target, r.folder.map(|f| f.to_string()));
                }
            }
            Call::MeshCloneCancel => {}
            Call::WorktreeList(project) => {
                let list = serde_json::from_value::<hird_protocol::WorktreeListResult>(result).map(|r| r.worktrees).unwrap_or_default();
                self.state.worktrees.insert(project, list);
            }
            Call::WorktreeBranches { draft, project } => {
                let read = serde_json::from_value::<hird_protocol::WorktreeBranchesResult>(result).map_err(|_| "The machine's answer could not be read.".to_owned());
                if let Some(d) = self.state.new_worktree.as_mut().filter(|d| d.draft == draft && d.project == project) {
                    d.branches_read(read);
                }
            }
            Call::WorktreeCreate { draft, project } => {
                let Ok(r) = serde_json::from_value::<hird_protocol::WorktreeCreateResult>(result) else {
                    self.worktree_failed(draft, &project, "The machine's answer could not be read.".to_owned());
                    return;
                };
                let root = r.worktree.root.to_string();
                let list = self.state.worktrees.entry(project.clone()).or_default();
                if !list.iter().any(|w| w.root == r.worktree.root) {
                    list.push(r.worktree);
                }
                if self.state.new_worktree.as_ref().is_some_and(|d| d.draft == draft) {
                    self.state.new_worktree = None;
                }
                if self.state.new_threads.iter().any(|d| d.id == draft && d.project.as_deref() == Some(project.as_str())) {
                    self.set_draft_worktree(draft, &root);
                }
                // The listing is asked again, for the checkouts' order and branches.
                self.list_worktrees(&project);
            }
            Call::FindText { target, id, more } => self.on_find_text(&target, &id, more, result),
            Call::Find { query } => self.on_find(&query, &result),
            Call::SidebarOlder(scope) => {
                if let Some(page) = self.state.sidebar_older.get_mut(&scope) {
                    page.finish(serde_json::from_value(result)
                        .map_err(|_| OlderError { reason: "The machine's older sessions could not be read.".into(), retryable: false }));
                }
            }
            Call::Shutdown => self.state.hub.shutdown_answered = true,
            Call::HostUpdate => {
                if let Some(u) = self.state.hub.host_update.as_mut().filter(|u| u.requested_here && u.phase == HostUpdatePhase::Requesting) {
                    u.phase = HostUpdatePhase::Downloading { done: 0, total: result["size"].as_u64().unwrap_or(0) };
                }
            }
            Call::TransferCandidates => {
                let answer = serde_json::from_value::<attach::HubTransferCandidatesResult>(result);
                self.state.hub.transfer_tailnet = answer.as_ref().ok().and_then(|r| r.tailnet.clone()).filter(|_| self.state.hub.tailnet_machines);
                self.state.hub.transfer_candidates = Some(answer.map(|r| r.candidates).map_err(|_| "The hub's answer could not be read.".to_owned()));
            }
            Call::TransferStart(op) => {
                if let Some(t) = self.state.hub.transfer.as_mut().filter(|t| t.op_id.as_ref() == Some(&op) && t.phase == HubTransferPhase::Requesting) {
                    t.phase = HubTransferPhase::Checking;
                }
            }
            Call::TransferConfirm => {}
            Call::TargetChanged => {
                self.request(attach::names::TARGETS_LIST, json!({}), Call::Targets);
            }
            Call::Sync { target: t, connected, live } => {
                if !connected && self.state.target(&t).is_some_and(|target| target.connected()) {
                    return; // A fresh sync was requested on reconnect.
                }
                let Some((r, lean)) = unpack_sync(result) else {
                    self.state.hub.index_pending.remove(&t);
                    return;
                };
                let more = r.more;
                for s in &r.changed {
                    let key = ThreadKey::new(t.clone(), s.id.clone());
                    if live.contains(&s.id) { continue; }
                    if lean.contains(&s.id) { self.lean_rows.insert(key); } else { self.lean_rows.remove(&key); }
                }
                self.state.apply_sync(&t, r, &live);
                self.clear_shown_unseen();
                if connected && !more
                    && let Some(target) = self.state.target_mut(&t).filter(|target| target.connected())
                {
                    target.commands_current = true;
                }
                if more {
                    self.sync_page(&t, live);
                } else if self.resync.remove(&t) {
                    self.sync(&t);
                } else {
                    self.state.hub.index_pending.remove(&t);
                    let warm: Vec<ThreadKey> = self.warm.iter().filter(|k| k.target == t).cloned().collect();
                    for k in warm {
                        if self.state.threads.contains_key(&k) && !self.state.transcripts.contains_key(&k) {
                            self.state.transcripts.insert(k.clone(), crate::transcript::Transcript::new());
                            self.state.recent.push_back(k.clone());
                            self.subscribe(&k);
                        }
                    }
                }
            }
            Call::IndexRows(target, _) => {
                for thread in serde_json::from_value::<attach::IndexRowsResult>(result).map(|r| r.threads).unwrap_or_default() {
                    let key = ThreadKey::new(target.clone(), thread.id.clone());
                    if self.lean_rows.remove(&key) {
                        self.state.upsert_summary(&target, thread);
                    }
                }
            }
            Call::IndexGet(key) => match serde_json::from_value::<attach::IndexGetResult>(result).ok().and_then(|r| r.thread) {
                Some(thread) if thread.id == key.thread => {
                    self.lean_rows.remove(&key);
                    self.note_sync_live_change(&key.target, &key.thread);
                    self.state.upsert_summary(&key.target, thread);
                }
                _ => self.resync_target(&key.target),
            },
            Call::Visibility => {
                if let Ok(r) = serde_json::from_value::<attach::ClientVisibilityResult>(result) {
                    for t in r.resubscribe {
                        let key = ThreadKey::new(t.target, t.thread_id);
                        if self.state.transcripts.contains_key(&key) {
                            self.subscribe(&key);
                        }
                    }
                }
            }
            Call::Btw(id,op,generation) => self.btw_result(id,op,generation,Ok(result)),
            Call::Plans(key) => {
                if let Ok(plans) = serde_json::from_value::<hird_protocol::ThreadPlansResult>(result) {
                    self.plans.insert(key, plans);
                }
            }
            Call::PlanRead(key, revision) => {
                if let Ok(plan) = serde_json::from_value::<hird_protocol::ThreadPlanReadResult>(result) {
                    self.plan_reads_waiting.remove(&(key.clone(), revision));
                    self.plan_text.insert((key, revision), plan.markdown);
                }
            }
            Call::PlanAction(key) => {
                self.plan_watch = None;
                self.list_plans(&key);
            }
            Call::Subscribe(key) => {
                // The user may have left the ancestor before the worker subscription replied.
                if self.state.copies.detached.contains(&key) { return; }
                let Ok(r) = serde_json::from_value::<ThreadSubscribeResult>(result) else {
                    self.on_error(Call::Subscribe(key), &ErrorObject::new(ErrorCode::InternalError, "The target returned an invalid subscription."));
                    return;
                };
                self.clear_condition(&NoticeCondition::LiveView(key.clone()));
                let state = &mut *self.state;
                let Some(t) = state.transcripts.get_mut(&key) else { return };
                t.control = Some(r.control);
                t.control_holder = r.control_holder;
                t.take_over_blocked = r.take_over_blocked;
                t.active_turn = r.active_turn;
                t.set_queue(r.queued, t.revision + 1);
                if r.effective.is_some() {
                    t.effective = r.effective;
                }
                if r.context.is_some() {
                    t.context = r.context;
                }
                let reset = match &r.mode {
                    SubscribeMode::Replay(rp) => {
                        let hints = state.hints.entry(key.clone()).or_default();
                        hints.replay_until = Some(rp.head_seq);
                        t.position.is_none()
                    }
                    _ => true,
                };
                // A reset already loading keeps its read and the live events it buffers: a
                // second one would drop them, and the first read's answer would still win.
                if reset && t.loading.is_none() {
                    t.begin_reset();
                    self.read_page(&key, None);
                }
                self.refresh_budget_of(&key);
            }
            read @ (Call::Read(_) | Call::ReadAround(_, _) | Call::ReadOlder(_, _, _) | Call::ReadNewer(_, _)) => {
                self.on_history_page(read, None, HashMap::new(), result);
            }
            Call::HistoryTail { read, page, covered } => self.on_history_page(*read, Some(*page), covered, result),
            Call::ReadStartupPage(key, hub) => {
                let page = serde_json::from_value::<ThreadReadResult>(result).ok()
                    .map(|page| crate::startup::SavedPage::from_read(hub, &key, &page.items));
                self.startup_page = Some((key, page));
            }
            Call::Budget | Call::BudgetStatus(_) => {
                if let Ok(b) = serde_json::from_value::<MeshBudgetResult>(result) {
                    self.state.apply_budget(b);
                }
            }
            // The update's progress arrives with the target's state.
            Call::ModeChanged { key, root, batch } => {
                if let Some(s) = self.state.next_settings.get_mut(&key) { s.mode = None; }
                let offline = result.get("pending").and_then(Value::as_bool) == Some(true);
                self.mode_reply(batch, root, &key, offline, false);
            }
            Call::Respond { key, request_id, .. } => {
                self.clear_dialog_request(&key.target, &request_id);
                if let Some(answer) = self.state.transcripts.get_mut(&key).and_then(|t| t.local_answers.get_mut(&request_id)) {
                    answer.saved_op = None;
                }
            }
            Call::DismissQuestion { .. } => {} // The journal event settles the card.
            Call::Ignore | Call::TargetAction { .. } | Call::Advisory | Call::WakeStop(_) | Call::Interrupt(_) | Call::UpdateDaemon(_) | Call::StartTarget(_) => {}
            // `project/updated` brings the new state to every window.
            Call::ProjectDiscovery { .. } => {}
            Call::CatalogList => {
                if let Ok(r) = serde_json::from_value::<hird_protocol::CatalogSkillsResult>(result) {
                    self.state.catalog_skills = r.skills;
                    self.state.catalog_error = None;
                }
            }
            Call::CatalogEdit(id) => self.catalog_reply = Some((id, Ok(result))),
            Call::Desktop(r, generation) => self.desktop_reply(r, generation, Ok(result)),
            Call::Preview(id) => self.preview_replies.push((id, Ok(result))),
            Call::VoiceStart(key) => self.voice_started(&key, result),
            Call::VoiceStream => {}
            Call::VoiceCallStart(key) => self.voice_call_started(&key, result),
            Call::VoiceCallEnd => {}
            Call::Troubleshoot(id) => {
                let report = serde_json::from_value(result).map_err(|_| "The target returned an invalid diagnostic report.".to_owned());
                self.troubleshoot_reply = Some((id, report));
            }
            Call::Ssh(id) => self.ssh_replies.push((id, Ok(result))),
            Call::SshRecords => self.on_ssh_records(&result),
            Call::WslDistros => self.on_wsl_distros(result),
            c @ (Call::TailnetMachines | Call::TailnetSwitch(_) | Call::TailnetRemove(_) | Call::TailnetReach | Call::TailnetAdd(_) | Call::TailnetRevert(_)) => {
                self.on_tailnet_result(c, result);
            }
            c @ (Call::TailnetForgetSsh(_) | Call::TailnetPlan | Call::TailnetMigrate(_) | Call::TailnetRun(_) | Call::TailnetMigrationGet) => {
                self.on_wizard_result(c, result);
            }
            Call::Inboxes => self.on_inboxes(result),
            c @ (Call::DashboardWatch(_) | Call::DashboardActivity(_) | Call::DashboardIgnore) => self.on_dashboard_result(c, result),
            Call::InboxRespond { target, request_id } => self.clear_dialog_request(&target, &request_id),
            Call::InboxCheck(target) => self.on_inbox_check(&target, result),
            Call::TurnStart { key, draft, op } => {
                self.echo_answered(&key, &op, &result);
                self.sent(&DraftRef::Thread(key), &draft);
            }
            Call::OpSettle { key, op } => self.on_settled(&key, &op, result),
            Call::CommandLogs(command) => {
                if let Some(log) = self.command_log.as_mut().filter(|l| l.command == command)
                    && let Ok(result) = serde_json::from_value::<hird_protocol::CommandLogsResult>(result)
                {
                    if result.output.is_some() || log.result.is_none() {
                        log.result = Some(result);
                    }
                    log.error = None;
                }
            }
            Call::CommandStop { .. } | Call::WorkflowStop { .. } => {}
            Call::Queue { key, queue_id, .. } => self.on_queue_result(&key, &queue_id),
            Call::UploadStart { draft, id, attempt } => self.on_upload_started(&draft, id, attempt, &result),
            Call::DialogFileStart(key, attempt) => self.dialog_file_started(key, attempt, &result),
            Call::DialogFileBlobBegin(key, attempt, chunks) => self.dialog_file_blob_begun(key, attempt, chunks, &result),
            Call::DialogFileBlobAppend(..) => {},
            Call::DialogFileBlobEnd(key, attempt, blob) => self.dialog_file_upload(key, attempt, json!({"blobId": blob})),
            Call::BlobBegin { draft, id, chunks } => self.on_blob_begun(&draft, id, chunks, &result),
            Call::BlobAppend { .. } => {}
            Call::BlobEnd { draft, id } => self.on_blob_ended(&draft, id, &result),
            Call::UploadList { restart_missing } => self.on_upload_list(&result, restart_missing),
            Call::DraftsList => self.on_drafts_list(&result),
            Call::RateLimits => self.on_rate_limits(result),
            Call::ThreadStart { draft } => {
                let Some(thread_id) = result.get("threadId").and_then(Value::as_str).map(ThreadId::new) else { return };
                let Some(target) = draft.target else { return };
                let key = ThreadKey::new(target.clone(), thread_id.clone());
                if !self.state.threads.contains_key(&key) {
                    let title = draft.draft.text.lines().map(|l| l.trim_start_matches('#').trim()).find(|l| !l.is_empty()).unwrap_or("New thread").to_owned();
                    let now = Timestamp::new("");
                    let summary = ThreadSummary { schedule: None, gist: None,
                        wake: None,
                        resource_incident: None,
                        id: thread_id,
                        instance: draft.instance.clone().unwrap_or_default(),
                        title,
                        preview: String::new(),
                        cwd: draft.cwd.clone().unwrap_or_default(),
                        project: None,
                        worktree: None,
                        branch: None,
                        model: draft.model.clone(),
                        model_off: None,
                        state: ThreadState::Running,
                        control: Control::Mine,
                        control_holder: None,
                        forked_from: None,
                        related: None,
                        linked_children: None,
                        artifacts: None,
                        spawned_by: None,
                        reports_to_parent: None,
                        root: None,
                        children: 0,
                        peers: 0,
                        origin_kind: hird_protocol::OriginKind::Hird,
                        created_at: now.clone(),
                        updated_at: now,
                        archived: false,
                        repo: None,
                        git: None,
                        agents: hird_protocol::AgentsPolicy::default(),
                        native_id: None,
                        hold: None,
                        fast: draft.fast,
                        ultrafast: draft.ultrafast.then_some(true),
                        placement: None,
                        subagent: None,
                        unavailable: None,
                        permission_mode: None,
                        turn_active: None,
                        running_commands: None,
                        surface: None,
                    };
                    self.state.upsert_summary(&target, summary);
                }
                self.draft_ops.remove(&draft.id);
                self.state.new_threads.retain(|d| d.id != draft.id);
                self.sent(&DraftRef::New(draft.id), &draft.draft);
                if self.state.selection == Selection::NewThread(draft.id) {
                    self.browser_interaction(Some(&key));
                    self.open(&key);
                }
            }
            Call::Delete(key) => self.deleted(&key),
            Call::Compact { key, command } => {
                if let Some(draft) = self.state.drafts.get_mut(&key)
                    && command.as_ref() == Some(&draft.text)
                {
                    draft.text.clear();
                    self.draft_changed(&DraftRef::Thread(key));
                }
            }
            Call::ImagePreview(id) => self.image_previews.push((id, serde_json::from_value(result).map(Some).map_err(|e| e.to_string()))),
            Call::ImageChunk(id) => self.image_chunks.push((id, serde_json::from_value(result).map_err(|e| e.to_string()))),
            Call::ArtifactChunk(id) => self.artifact_chunks.push((id, serde_json::from_value(result).map_err(|e| e.to_string()))),
            Call::FsSearch(id) => self.finish_composer_search(id, serde_json::from_value(result).map_err(|e| e.to_string())),
            Call::TakeOver(key) => {
                if let Some(t) = self.state.transcripts.get_mut(&key) {
                    t.take_over = None;
                    // The control event may still be on its way: the thread is this window's now.
                    if t.control == Some(Control::External) {
                        t.control = Some(Control::Free);
                        t.control_holder = None;
                        t.take_over_blocked = None;
                    }
                    t.revision += 1;
                }
                if let Some(r) = self.state.threads.get_mut(&key)
                    && r.summary.control == Control::External
                {
                    r.summary.control = Control::Free;
                    r.summary.control_holder = None;
                }
            }
            Call::BulkArchive { batch, key } => self.archived_one(batch, &key, crate::bulk::Outcome::Ok),
            Call::Move { batch, key, .. } => {
                // The target's summary after the move (placement, project, and folder).
                if let Some(s) = result.get("thread").and_then(|t| serde_json::from_value::<ThreadSummary>(t.clone()).ok()) {
                    self.state.upsert_summary(&key.target, s);
                }
                self.moved_one(batch, &key, crate::bulk::Outcome::Ok);
            }
            c @ (Call::ForgePrs(_) | Call::ForgePrepare(_) | Call::ForgeCreate(_) | Call::ForgeAsk(_)) => self.on_forge_result(c, result),
            Call::Fork { target } => {
                if let Some(thread_id) = result.get("threadId").and_then(Value::as_str) {
                    let key = ThreadKey::new(target, thread_id);
                    self.browser_interaction(Some(&key));
                    self.open(&key);
                }
            }
        }
    }

    fn on_history_page(&mut self, read: Call, buffered: Option<ThreadReadResult>, mut covered: HashMap<ItemId, hird_protocol::Seq>, result: Value) {
        let (key, forward, edge) = match &read {
            Call::Read(key) => (key, false, None),
            Call::ReadAround(key, _) => (key, true, None),
            Call::ReadOlder(key, cursor, _) => (key, false, Some(cursor)),
            Call::ReadNewer(key, cursor) => (key, true, Some(cursor)),
            _ => unreachable!("only interactive history can be buffered"),
        };
        let Some(t) = self.state.transcripts.get(key) else { return };
        let current = match edge {
            Some(cursor) if forward => t.loading_newer && t.newer_cursor.as_ref() == Some(cursor),
            Some(cursor) => t.loading_older && t.older_cursor.as_ref() == Some(cursor)
                && (!matches!(read, Call::ReadOlder(_, _, true)) || t.opening_history.is_some()),
            None => t.loading.is_some(),
        };
        if !current { return; }
        let initial_snapshot = t.position.is_none();

        let Ok(mut page) = serde_json::from_value::<ThreadReadResult>(result) else {
            self.on_error(read, &ErrorObject::new(ErrorCode::InternalError, "The target returned an invalid history page."));
            return;
        };
        if matches!(read, Call::ReadOlder(_, _, true))
            || matches!(read, Call::ReadOlder(_, _, false)) && t.partial_head.is_some()
        {
            let opening_turn = t.partial_head.as_ref();
            let repeated = page.cursor.as_ref().is_some_and(|cursor| Some(cursor.as_str()) == edge.map(String::as_str));
            if repeated || opening_turn.is_some_and(|turn| {
                page.items.is_empty() || page.items.iter().any(|item| &item.turn_id != turn)
            }) || page.continues_turn == Some(true) && (page.items.is_empty() || page.cursor.is_none())
            {
                self.on_error(read, &ErrorObject::new(ErrorCode::InvalidParams, "The thread changed while loading history."));
                return;
            }
        }
        if matches!(read, Call::ReadOlder(_, _, true)) {
            self.apply_history_page(read, page, covered);
            return;
        }

        // Publish the wire page at the live end. Explicit seeks, copy loads and
        // refreshes still collect a whole turn before replacing the current view.
        if self.opening_history_enabled && matches!(read, Call::Read(_)) && initial_snapshot && buffered.is_none()
            && !self.state.copies.following.contains(key)
            && !self.state.focus_item.as_ref().is_some_and(|(focus, _)| focus == key)
            && let Some(cursor) = page.cursor.as_ref()
            && let Some(oldest) = page.items.last()
        {
            let key = key.clone();
            let cursor = cursor.to_string();
            let transcript = self.state.transcripts.get_mut(&key).expect("the reset transcript");
            transcript.partial_head = (page.continues_turn == Some(true)).then(|| oldest.turn_id.clone());
            transcript.opening_history = Some(crate::transcript::OpeningHistory::new());
            transcript.loading_older = true;
            Self::dedup_required_items(&mut page);
            self.apply_history_page(read, page, covered);
            self.read_opening_buffer(&key, cursor);
            return;
        }
        let resumed = buffered.is_some();
        if let Some(mut first) = buffered {
            let next_item = if forward { page.items.last() } else { page.items.first() };
            let buffered_item = first.items.last();
            let repeated = if forward { page.newer_cursor == first.newer_cursor } else { page.cursor == first.cursor };
            if page.position.epoch != first.position.epoch
                || next_item.map(|item| &item.turn_id) != buffered_item.map(|item| &item.turn_id)
                || (page.continues_turn == Some(true) && repeated)
            {
                self.on_error(read, &ErrorObject::new(ErrorCode::InvalidParams, "The thread changed while loading history."));
                return;
            }
            if page.position.seq > first.position.seq {
                covered.extend(page.items.iter().map(|item| (item.id.clone(), page.position.seq)));
            }
            if forward {
                // Buffer in traversal order, then reverse once when the entire turn is ready.
                first.items.extend(page.items.into_iter().rev());
                first.newer_cursor = page.newer_cursor;
            } else {
                first.items.append(&mut page.items);
                first.cursor = page.cursor;
            }
            first.uploads.append(&mut page.uploads);
            first.continues_turn = page.continues_turn;
            page = first;
        }

        if page.continues_turn == Some(true) {
            let cursor = if forward { &page.newer_cursor } else { &page.cursor };
            if let Some(cursor) = cursor {
                // One item, extended through the rest of its turn, so this read never pulls
                // another group into the batch.
                let params = json!({ "threadId": key.thread, "cursor": cursor, "maxItems": 1, "wholeTurns": true });
                let target = key.target.clone();
                if forward && !resumed { page.items.reverse(); }
                self.routed(&target, m::THREAD_READ, params, Call::HistoryTail { read: Box::new(read), page: Box::new(page), covered });
                return;
            }
            self.on_error(read, &ErrorObject::new(ErrorCode::InternalError, "The target did not return the rest of this turn."));
            return;
        }
        if forward && resumed { page.items.reverse(); }
        Self::dedup_required_items(&mut page);
        self.apply_history_page(read, page, covered);
    }

    fn dedup_required_items(page: &mut ThreadReadResult) {
        if let Some(required) = &mut page.required_items {
            let included: std::collections::HashSet<_> = page.items.iter().map(|item| &item.id).collect();
            required.retain(|item| !included.contains(&item.id));
        }
    }

    fn apply_history_page(&mut self, read: Call, r: ThreadReadResult, covered: HashMap<ItemId, hird_protocol::Seq>) {
        match read {
            read @ (Call::Read(_) | Call::ReadAround(_, _)) => {
                let (key, around) = match read {
                    Call::Read(key) => (key, None),
                    Call::ReadAround(key, id) => (key, Some(id)),
                    _ => unreachable!(),
                };
                let rev = self.state.next_stamp();
                let state = &mut *self.state;
                let Some(t) = state.transcripts.get_mut(&key) else { return };
                if let Some(id) = &around
                    && !r.items.iter().any(|item| &item.id == id)
                {
                    t.cancel_reset(rev);
                    if state.focus_item.as_ref() == Some(&(key.clone(), id.clone())) {
                        state.focus_item = None;
                    }
                    self.error(Some(key), "The selected message is unavailable.".to_owned());
                    return;
                }
                if r.context.is_some() {
                    t.context = r.context;
                }
                let Some(load) = t.loading.as_mut() else { return };
                load.covered_items.extend(covered);
                load.pages.extend(r.items);
                load.required.extend(r.required_items.into_iter().flatten());
                for u in r.uploads {
                    if !u.present {
                        load.missing.insert(u.upload_id);
                    }
                }
                if !t.loading_older {
                    // A successful reset replaces any cut left in the previous window.
                    t.partial_head = None;
                    t.opening_history = None;
                }
                t.older_cursor = r.cursor.map(|cursor| cursor.to_string());
                t.newer_cursor = r.newer_cursor.map(|cursor| cursor.to_string());
                t.history_away = t.newer_cursor.is_some();
                if around.is_none() || r.prompts.is_some() {
                    t.prompts = r.prompts;
                }
                let buffered = load.buffered.clone();
                t.finish_reset(r.position, rev);
                state.copies.dirty = true;
                let items = t.items().to_vec();
                let stamp = self.state.next_stamp();
                let hints = self.state.hints.entry(key.clone()).or_default();
                if around.is_none() && hints.position.is_none_or(|p| p.epoch != r.position.epoch || p.seq <= r.position.seq) {
                    hints.rebuild(&items, r.position, stamp);
                    for ev in &buffered {
                        hints.apply(ev, stamp);
                    }
                }
                self.load_history_focus(&key);
            }
            read @ (Call::ReadOlder(..) | Call::ReadNewer(..)) => {
                let (key, cursor, background) = match read {
                    Call::ReadOlder(key, cursor, background) => (key, cursor, background),
                    Call::ReadNewer(key, cursor) => (key, cursor, false),
                    _ => unreachable!(),
                };
                let newer = cursor.strip_prefix("history-newer:");
                let rev = self.state.next_stamp();
                let state = &mut *self.state;
                let Some(t) = state.transcripts.get_mut(&key) else { return };
                let (edge, loading) = if newer.is_some() { (&t.newer_cursor, &mut t.loading_newer) } else { (&t.older_cursor, &mut t.loading_older) };
                if edge.as_deref() != Some(cursor.as_str()) || !std::mem::take(loading) {
                    return;
                }
                if t.position.is_none_or(|position| position.epoch != r.position.epoch) {
                    self.latest_history(&key);
                    return;
                }
                // Only imported rows gain coverage. Existing rows keep consuming the live stream.
                t.cover_history_items(covered.into_iter().filter(|(id, _)| t.index_of(id).is_none()).collect());
                t.missing_uploads.extend(r.uploads.into_iter().filter(|u| !u.present).map(|u| u.upload_id));
                if let Some(anchor) = newer {
                    t.newer_cursor = r.newer_cursor.map(|cursor| cursor.to_string());
                    t.history_away = t.newer_cursor.is_some();
                    t.append_history(&ItemId::new(anchor), r.items, r.position.seq, rev);
                } else {
                    t.older_cursor = r.cursor.map(|cursor| cursor.to_string());
                    let completing_opening = background || t.partial_head.is_some();
                    let ids = completing_opening.then(|| r.items.iter().filter(|item| t.index_of(&item.id).is_none()).map(|item| item.id.clone()).collect::<Vec<_>>());
                    if completing_opening {
                        t.prepend_opening_history(r.items, r.continues_turn == Some(true), r.position.seq, rev);
                    } else {
                        t.prepend_history(r.items, r.position.seq, rev);
                    }
                    if let Some(ids) = ids
                        && let Some(hints) = state.hints.get_mut(&key)
                        && hints.position.is_none_or(|position| position.epoch == r.position.epoch)
                    {
                        for id in ids {
                            if let Some(item) = t.item(&id) {
                                hints.observe_snapshot_item(item, t.snapshot_item_coverage(&id));
                            }
                        }
                        hints.stamp = rev;
                    }
                    if background && t.partial_head.is_some()
                        && let Some(opening) = &mut t.opening_history
                    {
                        opening.queued = true;
                    }
                }
                self.load_history_focus(&key);
            }
            _ => unreachable!("only interactive history can be applied here"),
        }
    }

    fn on_error(&mut self, call: Call, error: &ErrorObject) {
        if let Call::Sync { target, .. } = &call {
            // Answered, if only with an error: the index is as known as it will get.
            self.state.hub.index_pending.remove(target);
        }
        if let Call::ReadAround(key, item) = &call
            && self.state.focus_item.as_ref().is_some_and(|(focused, requested)| focused == key && requested == item)
        {
            self.state.focus_item = None;
        }
        match call {
            Call::TargetBrowser(c) => self.on_target_browser_error(c, error),
            Call::Advisory => {}
            Call::Tags => {}
            Call::TagChange(what) => {
                // Lost on the way (the connection dropped): the hub may have made the change.
                let message = if error.code == ErrorCode::OutcomeUnknown {
                    format!("Could not confirm whether HIRD could {what}: {}", error.message)
                } else {
                    format!("Could not {what}: {}", error.message)
                };
                self.error(None, message);
                // What this window showed at once is not what the hub keeps: read both again.
                self.view_revision = None;
                self.request(hub_names::TAGS_GET, json!({}), Call::Tags);
                self.request(hub_names::VIEW_GET, json!({}), Call::View);
            }
            Call::IndexGet(key) => self.resync_target(&key.target),
            Call::WakeStop(key) => {
                let message = if error.code == ErrorCode::OutcomeUnknown {
                    format!("Could not confirm whether the wake schedule stopped: {}", error.message)
                } else {
                    format!("Could not stop the wake schedule: {}", error.message)
                };
                self.error(Some(key), message);
            }
            Call::Interrupt(key) => {
                if error.code == ErrorCode::TurnMismatch
                    || error.message.trim().trim_end_matches('.').eq_ignore_ascii_case("no active turn to interrupt")
                {
                    return;
                }
                self.error(Some(key), format!("Could not stop the turn: {}", error.message));
            }
            Call::Providers(target) | Call::Sync { target, .. } if error.code == ErrorCode::TargetOffline => {
                self.target_offline_notice(&target);
            }
            // A hub without rate limits (older): there is simply no panel.
            Call::RateLimits if error.code == ErrorCode::MethodNotFound => {}
            Call::Providers(_) | Call::Sync { .. } | Call::Targets | Call::View | Call::RateLimits
                | Call::BudgetStatus(_) | Call::InstanceList(_) if self.state.hub.reconnecting => {}
            Call::TargetAction { target, action } => {
                if error.code == ErrorCode::TargetOffline {
                    self.target_offline_notice(&target);
                }
                let name = self.state.target_name(&target);
                let text = if error.code == ErrorCode::OutcomeUnknown {
                    format!("Could not confirm the action to {action} on {name}: {}", error.message)
                } else {
                    format!("Could not {action} on {name}: {}", error.message)
                };
                self.error(None, text);
            }
            Call::WorktreeBranches { draft, project } => {
                if let Some(d) = self.state.new_worktree.as_mut().filter(|d| d.draft == draft && d.project == project) {
                    d.branches_read(Err(format!("Could not read the branches: {}", error.message.trim_end_matches('.')) + "."));
                }
            }
            Call::WorktreeList(project) => {
                // Answered, if only with an error: not asked again until the draft changes.
                if error.code != ErrorCode::TargetOffline {
                    self.state.worktrees.insert(project, Vec::new());
                }
            }
            Call::WorktreeCreate { draft, project } => {
                let text = if error.code == ErrorCode::OutcomeUnknown {
                    // Never sent again by itself (invariant 10): the listing shows whether it exists.
                    self.list_worktrees(&project);
                    format!("Could not confirm whether the worktree was created: {}", error.message)
                } else {
                    error.message.clone()
                };
                self.worktree_failed(draft, &project, text);
            }
            call @ (Call::ScheduleList(_) | Call::ScheduleSave { .. } | Call::ScheduleAction { .. }) => self.schedule_error(call, error),
            Call::KeepOrphans => self.error(None, error.message.clone()),
            Call::FamilyArchiveReview(request_id) => {
                if let Some(review) = self.family_archive_review.as_mut().filter(|r| r.request_id == request_id) {
                    review.result = Some(Err(error.message.clone()));
                }
            }
            Call::FamilyArchiveStatus(cleanup_id) => {
                if let Some(report) = self.family_archive_report.as_mut().filter(|r| r.cleanup_id == cleanup_id) {
                    report.error = Some(error.message.clone());
                }
            }
            Call::Archive { key, archived } => {
                let verb = if archived { "archive" } else { "restore" };
                let message = if error.code == ErrorCode::OutcomeUnknown {
                    format!("Could not verify whether the thread was changed. HIRD will not repeat the {verb}.")
                } else { format!("Could not {verb} this thread. {}", error.message) };
                self.error(Some(key), message);
            }
            Call::ImportTheme(_) | Call::ImportBlobBegin { .. } | Call::ImportBlobStep(_) | Call::ImportBlobEnd { .. }
            | Call::ImportFont(_) | Call::FontsList | Call::FontRead { .. } => self.on_import_error(call, error),
            Call::HistoryTail { read, .. } => self.on_error(*read, error),
            Call::SessionDiscovery { write: true, .. } => {
                if error.code == ErrorCode::OutcomeUnknown {
                    self.error(None, "The target disconnected while changing session discovery. Check the setting after it reconnects.");
                } else {
                    self.error(None, format!("Could not update session discovery: {}", error.message));
                }
            }
            Call::SessionDiscovery { write: false, .. } => {}
            Call::ProjectDiscovery { name, enabled } => {
                let what = if enabled { "resume" } else { "disable" };
                if error.code == ErrorCode::OutcomeUnknown {
                    self.error(None, format!("The target disconnected while changing thread discovery for {name}. Check the project's menu after it reconnects."));
                } else {
                    self.error(None, format!("Could not {what} thread discovery for {name}: {}", error.message));
                }
            }
            Call::StartTarget(target) => {
                if error.code != ErrorCode::OutcomeUnknown && self.state.target(&target).is_some_and(|t| t.connected()) {
                    return;
                }
                let name = self.state.target_name(&target);
                let text = if error.code == ErrorCode::OutcomeUnknown {
                    format!("Could not confirm whether {name} started: {}", error.message)
                } else {
                    format!("Could not start {name}: {}", error.message)
                };
                self.error(None, text);
            }
            Call::UpdateDaemon(target) => {
                let name = self.state.target_name(&target);
                // Never re-sent: the target's state shows how it went once it is back.
                let text = if error.code == ErrorCode::OutcomeUnknown {
                    format!("HIRD lost contact with {name} while asking hirdd to update. It may be updating; HIRD does not ask again.")
                } else {
                    format!("The HIRD daemon on {name} was not updated: {}", error.message)
                };
                self.error(None, text);
            }
            Call::ModeChanged { key, root, batch } => {
                let title = self.state.summary(&key).map_or(key.thread.as_str(), |s| &s.title);
                let message = format!("Mode change for {title}: {}", error.message);
                self.error(Some(root.clone()), message);
                self.mode_reply(batch, root, &key, false, true);
            }
            Call::DismissQuestion { viewing, key, request_id } => {
                let unknown = error.code == ErrorCode::OutcomeUnknown;
                let rev = self.state.next_stamp();
                let shown_on_card = self.state.transcripts.get_mut(&key).is_some_and(|t|
                    t.set_dismissal(&request_id, unknown.then_some(crate::requests::Dismissal::Unknown), rev));
                if !unknown {
                    self.error(Some(viewing), format!("The question was not dismissed: {}", error.message));
                } else if !shown_on_card {
                    // The daemon journals the decision before it delivers the decline. Even if the
                    // card already shows the journaled dismissal, disclose uncertain delivery.
                    let dismissed = self.state.transcripts.get(&key).is_some_and(|t| t.items().iter().any(|item|
                        matches!(&item.body, ItemBody::Request(r) if r.request_id == request_id && r.state == RequestState::Dismissed)));
                    let text = if dismissed { crate::requests::DISMISS_DELIVERY_UNKNOWN } else { crate::requests::DISMISS_UNKNOWN };
                    self.result_notice(Some(viewing), text.to_owned(), NoticeTone::Warning);
                }
            }
            Call::Respond { key, request_id, op } => {
                self.proposal_answer_failed(&key, &request_id, error);
                let rev = self.state.next_stamp();
                if let Some(t) = self.state.transcripts.get_mut(&key) {
                    match &error.code {
                        // Never re-sent: the card says so and offers "Check latest status".
                        ErrorCode::OutcomeUnknown => {
                            t.set_request_state(&request_id, RequestState::Unknown, rev);
                        }
                        // Someone else answered, or it expired: the harness's events will say.
                        ErrorCode::RequestNotPending => {}
                        code if code.as_str() == "question_pending" => {
                            let still_pending = t.items().iter().any(|item| matches!(&item.body,
                                ItemBody::Request(request) if request.request_id == request_id
                                    && matches!(request.state, RequestState::Pending | RequestState::Submitted)
                            ));
                            if still_pending {
                                t.set_request_state(&request_id, RequestState::Pending, rev);
                                if error.data.as_ref().and_then(|data| data["opId"].as_str()) == Some(op.as_str())
                                    && let Some(answer) = t.local_answers.get_mut(&request_id)
                                {
                                    answer.saved_op = Some(op);
                                }
                                self.error(Some(key), error.message.clone());
                            }
                        }
                        _ => {
                            t.set_request_state(&request_id, RequestState::Pending, rev);
                            t.local_answers.remove(&request_id);
                            self.error(Some(key), format!("Your answer was not sent: {}", error.message));
                        }
                    }
                }
            }
            Call::CommandLogs(command) => {
                if let Some(log) = self.command_log.as_mut().filter(|l| l.command == command) {
                    log.error = Some(error.message.clone());
                }
            }
            Call::Btw(id,op,generation) => self.btw_result(id,op,generation,Err(error)),
            // Metadata is refreshed passively for the selected thread, even outside Plan
            // mode. A read failure is not a failed user operation. Keep the cached revisions
            // and do not invalidate the watch here: a daemon still marked Connected can be
            // draining, and retrying every pump would hammer that daemon.
            Call::Plans(_) => {}
            Call::PlanRead(key, revision) if error.code == ErrorCode::TargetOffline
                || error.code == ErrorCode::OutcomeUnknown
                || !self.plan_target_connected(&key)
                || (error.code == ErrorCode::InternalError && error.message == "hirdd is stopping") =>
            {
                self.plan_reads_waiting.insert((key, revision));
            }
            Call::PlanRead(key, _) | Call::PlanAction(key) =>
                self.error(Some(key), format!("Plan: {}", error.message)),
            Call::WorkflowStop { key, .. } => {
                let message = if error.code == ErrorCode::OutcomeUnknown {
                    "The harness did not confirm whether the workflow stopped.".to_owned()
                } else {
                    error.message.clone()
                };
                self.error(Some(key), message);
            }
            Call::CommandStop { view, .. } => {
                let why = if error.code == ErrorCode::OutcomeUnknown {
                    "The harness did not confirm whether the command stopped.".to_owned()
                } else {
                    format!("Could not stop the command. {}", error.message)
                };
                self.error(Some(view), why);
            }
            Call::Queue { key, queue_id, op } => self.on_queue_error(key, &queue_id, op, error),
            Call::TurnStart { key, draft, op } => {
                // Said on the message's own bubble (D165), which offers Edit and, when nothing
                // was sent, Retry. Never re-sent on its own (invariant 10).
                let rev = self.state.next_stamp();
                let unknown = error.code == ErrorCode::OutcomeUnknown;
                let shown = self.state.transcripts.get_mut(&key).is_some_and(|t| {
                    t.update_pending(&op, rev, |p| {
                        p.state = if unknown { crate::sending::SendState::Unknown } else { crate::sending::SendState::Failed(error.message.clone()) };
                    })
                });
                if unknown {
                    self.sent(&DraftRef::Thread(key.clone()), &draft);
                    if !shown {
                        self.error(Some(key), "HIRD lost contact while sending your message. It may or may not have arrived; it will not be sent again.");
                    }
                } else if !shown {
                    // No bubble to say it on: give the text and the attachments back.
                    self.give_back(&key, draft);
                    self.error(Some(key), format!("Not sent: {}", error.message));
                }
            }
            Call::Compact { key, .. } => {
                let message = if error.code == ErrorCode::OutcomeUnknown {
                    "HIRD lost contact before the harness confirmed compaction. Check the transcript before trying again.".to_owned()
                } else {
                    format!("Could not compact context: {}", error.message)
                };
                self.error(Some(key), message);
            }
            Call::ImagePreview(id) if error.code == ErrorCode::MethodNotFound => {
                self.image_preview_supported = false;
                self.image_previews.push((id, Ok(None)));
            }
            Call::ImagePreview(id) => self.image_previews.push((id, Err(error.message.clone()))),
            Call::ImageChunk(id) => self.image_chunks.push((id, Err(error.message.clone()))),
            Call::ArtifactChunk(id) => self.artifact_chunks.push((id, Err(error.message.clone()))),
            Call::FsSearch(id) => self.finish_composer_search(id, Err(error.message.clone())),
            Call::TakeOver(key) => {
                // Shown on the banner, never retried on its own.
                let why = if error.code == ErrorCode::OutcomeUnknown {
                    "HIRD lost contact while taking the thread over. It may or may not be yours now; it will not be asked again.".to_owned()
                } else {
                    error.message.clone()
                };
                if let Some(t) = self.state.transcripts.get_mut(&key) {
                    t.take_over = Some(crate::transcript::TakeOverRequest::Failed(why));
                    t.revision += 1;
                }
            }
            Call::Delete(key) => match error.code {
                ErrorCode::OutcomeUnknown => {
                    self.error(Some(key), "HIRD lost contact while deleting the thread. It may or may not be deleted; it will not be asked again. Check the list once the target answers.");
                }
                ErrorCode::ThreadNotFound => self.deleted(&key),
                _ => self.error(Some(key), format!("Not deleted: {}", error.message)),
            },
            Call::BulkArchive { batch, key } => {
                let outcome = if error.code == ErrorCode::OutcomeUnknown { crate::bulk::Outcome::Uncertain } else { crate::bulk::Outcome::Failed(error.message.clone()) };
                self.archived_one(batch, &key, outcome);
            }
            Call::Move { batch, key, before } => {
                let outcome = if error.code == ErrorCode::OutcomeUnknown {
                    crate::bulk::Outcome::Uncertain
                } else {
                    // Refused: the row goes back where it was.
                    self.state.upsert_summary(&key.target, *before);
                    crate::bulk::Outcome::Failed(error.message.clone())
                };
                self.moved_one(batch, &key, outcome);
            }
            Call::UploadStart { draft, id, attempt } => self.upload_failed(&draft, id, attempt, error),
            Call::DialogFileStart(key, attempt) | Call::DialogFileBlobBegin(key, attempt, _) | Call::DialogFileBlobAppend(key, attempt) | Call::DialogFileBlobEnd(key, attempt, _) => {
                let state = &mut *self.state;
                if let Some(file) = state.dialog_files.get_mut(&key).filter(|f| f.attempt == attempt) {
                    file.error = Some(error.message.clone());
                    if !state.hub.reconnecting && let Some(blob) = file.blob_id.take() {
                        self.request(crate::attachments::names::BLOB_DELETE, json!({"blobId":blob}), Call::Ignore);
                    }
                }
            },
            Call::BlobBegin { draft, id, .. } | Call::BlobAppend { draft, id } | Call::BlobEnd { draft, id } => {
                self.upload_failed(&draft, id, u32::MAX, error);
            }
            Call::UploadList { .. } | Call::DraftsList => {}
            Call::ThreadStart { draft } => {
                let id = draft.id;
                if !self.state.new_threads.iter().any(|d| d.id == id) {
                    self.state.new_threads.push(draft);
                }
                // `hirdd`'s own "cannot tell" (it stopped mid-start) carries the op id and would
                // be answered again to the same id: only a lost answer keeps it for a Send again.
                let lost = error.code == ErrorCode::OutcomeUnknown
                    && error.data.as_ref().and_then(|d| d.get("opId")).is_none();
                if lost {
                    self.error(None, format!("Could not confirm whether the thread started: {}. It will not be sent again on its own; Send again to check: if it did start, HIRD opens it instead of starting another.", error.message));
                } else {
                    self.draft_ops.remove(&id);
                    if error.code == ErrorCode::OutcomeUnknown {
                        self.error(None, format!("Could not confirm whether the thread started: {}. Check the thread list before sending again.", error.message));
                    } else {
                        self.error(None, format!("The thread was not started: {}", error.message));
                    }
                }
            }
            read @ (Call::ReadOlder(..) | Call::ReadNewer(..)) => {
                let (key, cursor, background) = match read {
                    Call::ReadOlder(key, cursor, background) => (key, cursor, background),
                    Call::ReadNewer(key, cursor) => (key, cursor, false),
                    _ => unreachable!(),
                };
                let state = &mut *self.state;
                let Some(t) = state.transcripts.get_mut(&key) else { return };
                let (edge, loading) = if cursor.starts_with("history-newer:") {
                    (&mut t.newer_cursor, &mut t.loading_newer)
                } else {
                    (&mut t.older_cursor, &mut t.loading_older)
                };
                if edge.as_deref() != Some(&cursor) || !std::mem::take(loading) { return; }
                let stale_anchor = matches!(
                    (&error.code, error.message.as_str()),
                    (ErrorCode::InvalidParams, "this message is no longer in the thread" | "The thread changed while loading history.")
                        | (ErrorCode::InternalError, "the message is not cached")
                );
                if !stale_anchor && t.partial_head.is_some() {
                    if let Some(opening) = &mut t.opening_history {
                        opening.retry_needed = true;
                    }
                    if background { return; }
                    self.error(Some(key), format!("Could not load earlier history: {}", error.message));
                    return;
                }
                if background && !stale_anchor {
                    t.finish_opening_if_ready();
                    return;
                }
                if !state.hub.reconnecting {
                    *edge = None;
                }
                if stale_anchor {
                    // The cursor belongs to the previous view of the history. Refresh it once
                    // from the live end, without asking for the same page again.
                    self.latest_history(&key);
                } else if error.code == ErrorCode::TargetOffline || self.state.hub.reconnecting {
                    self.target_offline_notice(&key.target);
                } else {
                    self.error(Some(key), format!("Could not load this page of messages: {}", error.message));
                }
            }
            Call::Subscribe(key) if error.code.as_str() == "retention_journal_unavailable" => {
                // The hub cannot promise a durable live view. Its history is still readable.
                if let Some(t) = self.state.transcripts.get_mut(&key) {
                    t.begin_reset();
                }
                self.condition_notice(NoticeCondition::LiveView(key.clone()), Some(key.clone()),
                    format!("Live view unavailable: {}", error.message), NoticeTone::Warning);
                self.read_page(&key, None);
            }
            Call::ReadStartupPage(key, _) => self.startup_page = Some((key, None)),
            call @ (Call::Subscribe(_) | Call::Read(_) | Call::ReadAround(_, _)) => {
                let (key, opening) = match call {
                    Call::Subscribe(key) | Call::Read(key) => (key, true),
                    Call::ReadAround(key, _) => (key, false),
                    _ => unreachable!(),
                };
                let rev = self.state.next_stamp();
                if let Some(t) = self.state.transcripts.get_mut(&key) {
                    t.cancel_reset(rev);
                    if opening { t.history_error = Some(error.message.clone()); }
                }
                if error.code == ErrorCode::TargetOffline || self.state.hub.reconnecting {
                    self.target_offline_notice(&key.target);
                } else {
                    self.error(Some(key), format!("Could not load the thread: {}", error.message));
                }
            }
            Call::Hello => {
                self.state.hub.outcome = match error.code.as_str() {
                    hub_names::WINDOW_OUTDATED => {
                        // The refusal names the hub's build; a phone uses it to offer the
                        // matching app (docs/14-android.md, Updates).
                        self.state.hub.build = crate::update::refused_by_build(&error.message);
                        HelloOutcome::WindowOutdated { message: error.message.clone() }
                    }
                    hub_names::HUB_OUTDATED => HelloOutcome::HubOutdated { hub_build: String::new() },
                    attach::HUB_MOVED => {
                        if let Some(data) = &error.data {
                            self.record_hub_move(data.clone());
                        }
                        HelloOutcome::Pending
                    }
                    _ => {
                        self.reject_hello(error.message.clone());
                        return;
                    }
                };
                self.state.hub.last_error = Some(error.message.clone());
            }
            Call::Shutdown => self.state.hub.shutdown_answered = true,
            Call::HostUpdate => {
                if let Some(u) = self.state.hub.host_update.as_mut().filter(|u| u.requested_here && u.phase == HostUpdatePhase::Requesting) {
                    // Never sent again by itself (invariant 10): an unknown outcome is said.
                    u.phase = HostUpdatePhase::Failed(if error.code == ErrorCode::OutcomeUnknown {
                        "The connection to the PC was lost before it answered: whether the update started is not known.".into()
                    } else {
                        error.message.clone()
                    });
                }
                self.refresh_host_update_notice();
            }
            Call::TransferCandidates => {
                self.state.hub.transfer_tailnet = None;
                self.state.hub.transfer_candidates = Some(Err(error.message.clone()));
            }
            Call::TransferStart(op) => {
                if let Some(t) = self.state.hub.transfer.as_mut().filter(|t| t.op_id.as_ref() == Some(&op) && t.phase == HubTransferPhase::Requesting) {
                    // Never sent again by itself (invariant 10): an unknown outcome is said.
                    t.phase = HubTransferPhase::Failed;
                    t.message = Some(if error.code == ErrorCode::OutcomeUnknown {
                        "The connection to the hub was lost before it answered: whether the transfer started is not known.".into()
                    } else {
                        error.message.clone()
                    });
                }
            }
            Call::TransferConfirm => self.error(None, error.message.clone()),
            Call::ForkPreview { key, instance } => {
                self.state.fork_previews.insert((key, instance), ForkPreviewState::Failed(error.message.clone()));
            }
            Call::FsList { target, path } => {
                self.state.fs_reloading.remove(&(target.clone(), path.clone()));
                self.state.fs_listings.insert((target, path), FsListingState::Failed(error.message.clone()));
            }
            Call::ProjectsFolder { set: true, .. } => self.error(None, format!("The projects folder was not changed: {}", error.message)),
            Call::MeshCloneCancel => self.error(None, format!("The clone was not cancelled: {}", error.message)),
            // Shown in the dialog that started it; never sent again by itself (invariant 10).
            Call::ProjectClone { op, .. } => {
                let unknown = error.code == ErrorCode::OutcomeUnknown;
                let message = if unknown {
                    format!("Whether the clone finished is not known: {} Cloning again with the same details will not clone twice.", error.message)
                } else {
                    error.message.clone()
                };
                self.state.project_clones.insert(op, crate::state::CloneStatus::Failed { message, unknown, shown: false });
            }
            Call::Skills(key) => {
                self.state.skills.insert(key, crate::skills::SkillsState::Failed(error.message.clone()));
            }
            Call::Explain(key, item, request) => self.finish_explanation(key, item, request, None),
            Call::AgentCallSettings => self.error(None, error.message.clone()),
            Call::HubSettings | Call::Projects(_) | Call::SshRecords | Call::RequestFeed => {}
            // An older hub has no such method: nothing is stored there, and nothing is said.
            Call::UiStateGet => self.ui_state = Some(Vec::new()),
            Call::ComposerHistoryGet => self.composer_history = Some(Err(error.message.clone())),
            // An answer that did not go through opens the request with the reason, as a
            // failed toast answer does; nothing is re-sent.
            Call::FeedRespond { mut open, answered } => {
                if answered {
                    open.error = Some(error.message.clone());
                    self.error(None, error.message.clone());
                    self.notification_open.push_back(open);
                } else {
                    self.error(None, error.message.clone());
                }
            }
            // Shown under the row; never sent again by itself (invariant 10).
            Call::Maintain { target, instance, action } => {
                use crate::settings::maintenance::MaintenanceState as S;
                let next = match error.code {
                    ErrorCode::OutcomeUnknown => S::Uncertain { action, reason: Some(error.message.clone()) },
                    ErrorCode::MethodNotFound => S::Failed { action, reason: "this target's hirdd cannot do that yet.".to_owned(), output: None },
                    _ => S::Failed { action, reason: error.message.clone(), output: None },
                };
                self.state.maintenance.insert((target, instance), next);
            }
            Call::SignInCode { target, instance } => {
                use crate::settings::maintenance::CodeState;
                let next = if error.code == ErrorCode::OutcomeUnknown { CodeState::Uncertain } else { CodeState::Failed(error.message.clone()) };
                self.set_code_state(&target, &instance, next);
            }
            Call::InstanceHome { target, instance, home } => {
                if error.code == ErrorCode::StoreChange {
                    // Another store: nothing changed; the user decides (P300).
                    let data = error.data.clone().and_then(|d| serde_json::from_value::<hird_protocol::StoreChangeData>(d).ok());
                    self.state.home_confirm = Some(crate::settings::HomeConfirm {
                        target,
                        instance,
                        home,
                        current: data.as_ref().and_then(|d| d.current.as_ref()).map(ToString::to_string),
                        next: data.as_ref().and_then(|d| d.next.as_ref()).map(ToString::to_string),
                    });
                } else if error.code == ErrorCode::OutcomeUnknown {
                    self.error(None, "HIRD lost contact while changing the harness home. It may or may not have changed; it will not be asked again. Check Settings → Providers once the target answers.");
                } else {
                    self.error(None, format!("The harness home was not changed: {}", error.message));
                }
            }
            Call::CatalogList => self.state.catalog_error = Some(error.message.clone()),
            Call::CatalogEdit(id) => self.catalog_reply = Some((id, Err(error.message.clone()))),
            Call::ProjectIcon(id) | Call::ProjectIconStatus(id,_) => self.project_icon_replies.push((id, Err(if error.code == ErrorCode::OutcomeUnknown {
                format!("Outcome unknown: {}",error.message)
            } else {error.message.clone()}))),
            Call::ProjectIconList => self.state.project_icons = None,
            Call::Desktop(r, generation) => self.desktop_reply(r, generation, Err(error.message.clone())),
            Call::Preview(id) => self.preview_replies.push((id, Err(error.message.clone()))),
            Call::VoiceStart(key) => {
                if self.dictation.as_ref().is_some_and(|d| d.key == key && d.stream.is_none() && !d.suspended) {
                    let text = if error.code == ErrorCode::OutcomeUnknown {
                        format!("Voice input may or may not have started, and it was not tried again: {}", error.message)
                    } else {
                        format!("Voice input could not start: {}", error.message)
                    };
                    self.voice_finish(Some(text));
                }
            }
            Call::VoiceStream => {}
            // An older `hirdd` has no `op/settle`: the bubble stays as it was. Offline or cut
            // off: asked again after the next reconnect.
            Call::OpSettle { op, .. } => {
                if error.code != ErrorCode::MethodNotFound {
                    self.settling.remove(&op);
                }
            }
            Call::VoiceCallStart(key) => {
                if self.voice_call.as_ref().is_some_and(|c| c.key == key && c.call_id.is_none()) {
                    let text = if error.code == ErrorCode::OutcomeUnknown {
                        format!("The call may or may not have started, and it was not tried again: {}", error.message)
                    } else {
                        format!("The call could not start: {}", error.message)
                    };
                    self.voice_call_finish(Some(text));
                }
            }
            Call::VoiceCallEnd => {}
            Call::Troubleshoot(id) => self.troubleshoot_reply = Some((id, Err(error.message.clone()))),
            Call::Ssh(id) => self.ssh_replies.push((id, Err(error.clone()))),
            Call::WslDistros => self.on_wsl_distros_error(error),
            c @ (Call::TailnetMachines | Call::TailnetSwitch(_) | Call::TailnetRemove(_) | Call::TailnetReach | Call::TailnetAdd(_) | Call::TailnetRevert(_)) => {
                self.on_tailnet_error(c, error);
            }
            c @ (Call::TailnetForgetSsh(_) | Call::TailnetPlan | Call::TailnetMigrate(_) | Call::TailnetRun(_) | Call::TailnetMigrationGet) => {
                self.on_wizard_error(c, error);
            }
            Call::Inboxes | Call::InboxCheck(_) => {}
            c @ (Call::DashboardWatch(_) | Call::DashboardActivity(_) | Call::DashboardIgnore) => self.on_dashboard_error(c, error),
            Call::InboxRespond { target, request_id } => self.on_inbox_respond_error(&target, &request_id, &error),
            c @ (Call::ForgePrs(_) | Call::ForgePrepare(_) | Call::ForgeCreate(_) | Call::ForgeAsk(_)) => self.on_forge_error(c, error),
            Call::BudgetStatus(root) if error.code == ErrorCode::ThreadNotFound => {
                self.state.budgets.remove(&root);
                self.state.missing_budget_roots.insert(root);
            }
            Call::SidebarOlder(scope) => {
                if error.code == ErrorCode::MethodNotFound {
                    if let Some(target) = self.state.target_mut(&scope.target) {
                        target.older_sessions_unsupported = target.connected();
                    }
                    if let Some(page) = self.state.sidebar_older.get_mut(&scope) {
                        page.loading = false;
                        page.error = None;
                    }
                } else if let Some(page) = self.state.sidebar_older.get_mut(&scope) {
                    page.finish(Err(OlderError::from(error)));
                }
            }
            Call::FindText { target, id, more } => self.on_find_text(&target, &id, more, Value::Null),
            Call::Find { query } => {
                if let Some(f) = self.state.find.as_mut().filter(|f| f.query == query) {
                    f.loading = false;
                    f.error = Some(error.message.clone());
                }
            }
            _ => self.error(None, error.message.clone()),
        }
    }

    fn on_notification(&mut self, method: &str, params: Value) {
        if method == "hub/diagnostics/config" {
            self.state.hub.diagnostic_telemetry = params["enabled"].as_bool();
            self.state.hub.diagnostic_request = None;
            return;
        }
        if method == "hub/diagnostics/request" {
            if self.state.hub.diagnostic_telemetry == Some(true) && self.state.hub.attached {
                self.state.hub.diagnostic_request = params["requestId"].as_u64()
                    .and_then(|id| u32::try_from(id).ok()).filter(|id| *id != 0);
            }
            return;
        }
        if method == "hub/projectIcon/progress" {
            if let (Some(snapshot), Ok(op)) = (&mut self.state.project_icons,serde_json::from_value::<attach::ProjectIconOperation>(params)) {
                snapshot.operations.retain(|o|o.op_id!=op.op_id);
                snapshot.operations.push(op);
            }
            return;
        }
        if method == attach::names::PROJECT_NAME_NOTICE {
            if let Ok(n) = serde_json::from_value::<attach::HubProjectNameNotice>(params) { self.notice(n.text); }
            return;
        }
        if method == attach::names::PROJECT_ICON_CHANGED {
            if let Ok(snapshot) = serde_json::from_value(params) { self.state.project_icons = Some(snapshot); }
            return;
        }
        if method == attach::names::HOUSEKEEPING_RESULT {
            if let Ok(update) = serde_json::from_value::<attach::HubThreadFamilyUpdate>(params) {
                self.apply_family_archive_status(&update.cleanup_id, update.result);
            }
            return;
        }
        if method == "hub/modeChange/result" {
            if let (Some(target), Some(thread), Some(error)) = (params["target"].as_str(), params["thread"].as_str(), params["error"].as_str()) {
                self.error(None, format!("Mode change for {target}/{thread}: {error}"));
            }
            return;
        }
        match method {
            attach::names::UPDATE_PROGRESS => self.on_host_update_progress(params),
            attach::names::TRANSFER_PROGRESS => self.on_transfer_progress(params),
            attach::names::TAILNET_PROGRESS => self.on_tailnet_progress(params),
            attach::names::TAILNET_MIGRATION => self.on_tailnet_migration(&params),
            attach::names::MOVED => self.record_hub_move(params),
            attach::names::BROWSER_HOST_CHANGED => {
                if let Ok(state) = serde_json::from_value::<attach::BrowserHostState>(params) {
                    let key = ThreadKey { target: state.target.clone(), thread: state.thread_id.clone() };
                    let previous = self.browser_hosts.get(&key);
                    if previous.is_none_or(|old| old.here != state.here || old.device != state.device) {
                        self.browser_input = None;
                    }
                    if !state.here {
                        self.browser_revocations.insert(key.clone());
                    }
                    self.browser_hosts.insert(key, state);
                }
            }
            attach::names::CATALOG_SKILLS_CHANGED => self.catalog_list(),
            hub_names::FONTS_CHANGED => self.hub_fonts_may_have_changed(),
            hub_names::UI_STATE_CHANGED => {
                if let (Some(key), Some(value)) = (params.get("key").and_then(Value::as_str), params.get("value")) {
                    self.ui_state_changes.push((key.to_owned(), value.clone()));
                }
            }
            "hub/approvals/settings" => {
                if let Ok(models) = serde_json::from_value(params) { self.state.hub.explanations = models; }
            }
            "hub/notifications/settings" => {
                if let Ok(settings) = serde_json::from_value(params) { self.state.hub.notifications = settings; }
            }
            "hub/tailscale/status" => self.state.hub.tailscale_status = crate::state::tailscale_status_line(&params),
            attach::names::INBOX_CHANGED => self.on_inbox_changed(params),
            attach::names::DASHBOARD_SPEC => self.on_dashboard_spec(params),
            attach::names::DASHBOARD_DELTA => self.on_dashboard_delta(params),
            attach::names::NOTIFICATIONS_REQUESTS => {
                if let Ok(feed) = serde_json::from_value(params) {
                    self.state.hub.request_feed = Some(feed);
                }
            }
            attach::names::NOTIFICATIONS_ACTIVITY => {
                if let Ok(counts) = serde_json::from_value(params) {
                    self.state.hub.activity = Some(counts);
                }
            }
            attach::names::NOTIFICATIONS_REQUESTS_PATCH => {
                let Ok(patch) = serde_json::from_value::<attach::RequestFeedPatch>(params) else { return };
                let applied = self.state.hub.request_feed.as_mut().is_some_and(|feed| feed.apply(&patch));
                // Not the list it was made from (a change missed): ask for the whole list.
                if !applied && self.request_feed && !self.pending.values().any(|c| matches!(c, Call::RequestFeed)) {
                    self.request(attach::names::NOTIFICATIONS_SUBSCRIBE, json!({}), Call::RequestFeed);
                }
            }
            attach::names::NOTIFICATIONS_OPEN => {
                if let Ok(open) = serde_json::from_value::<attach::NotificationOpen>(params) {
                    if let Some(text) = &open.error { self.error(None, text.clone()); }
                    self.notification_open.push_back(open);
                }
            }
            attach::names::TARGET_STATE => {
                let Ok(p) = serde_json::from_value::<TargetStateParams>(params) else { return };
                let was = self.state.target(&p.id).map(|t| t.connected());
                let id = p.id.clone();
                let now_connected = p.state.status == attach::ConnectionStatus::Connected;
                self.state.apply_target_state(p);
                if was != Some(now_connected) && self.plan_watch.as_ref().is_some_and(|(key, ..)| key.target == id) {
                    self.plan_watch = None;
                }
                self.sync_target_notices();
                if now_connected && was == Some(false) {
                    // A page requested before this reconnect cannot mark its replacement
                    // connection’s index current. The new connection takes its own snapshot.
                    self.pending.retain(|_, call| !matches!(call, Call::Sync { target, .. } if target == &id));
                    self.load_target(&id);
                    // Transcripts whose load failed while it was away (copies' workers too).
                    let missing: Vec<_> = self.state.transcripts.keys().filter(|k| k.target == id
                        && !self.state.copies.detached.contains(*k)
                        && (self.live_view_unavailable(k) || self.needs_subscription(k))).cloned().collect();
                    for key in missing { self.retry_subscription(&key); }
                    self.resume_offline_uploads(&id);
                }
                // The entry (enabled, transport) may have changed with the state: refresh it.
                self.request(attach::names::TARGETS_LIST, json!({}), Call::Targets);
            }
            hub_names::SSH_CHANGED => self.load_ssh_records(),
            attach::names::RATE_LIMITS_CHANGED => self.on_rate_limits(params),
            hub_names::TARGETS_CHANGED => {
                if let Ok(r) = serde_json::from_value::<attach::TargetsListResult>(params) {
                    let before = self.tailnet_roster();
                    self.state.set_targets(r.targets);
                    self.sync_target_notices();
                    self.targets_changed_for_tailnet(&before);
                }
            }
            hub_names::PROJECTS_CHANGED => {
                if let Some(t) = params.get("target").and_then(Value::as_str).map(TargetId::new) {
                    self.routed(&t, m::PROJECT_LIST, json!({}), Call::Projects(t.clone()));
                }
            }
            hub_names::TAGS_CHANGED => {
                if let Some(tags) = crate::tags::parse_list(&params) {
                    self.state.tags = tags;
                }
            }
            hub_names::VIEW_CHANGED => {
                self.view_revision = None;
                self.state.apply_view(&params);
                self.clear_shown_unseen();
            }
            attach::names::INDEX_PATCH => {
                if let Ok(p) = serde_json::from_value::<attach::IndexPatch>(params) {
                    self.on_index_patch(p);
                }
            }
            hub_names::INDEX_CHANGED => {
                if let Some(t) = params.get("target").and_then(Value::as_str).map(TargetId::new) {
                    self.sync(&t);
                }
            }
            hub_names::PROVIDERS_CHANGED => {
                if let Some(t) = params.get("target").and_then(Value::as_str).map(TargetId::new) {
                    self.routed(&t, m::PROVIDER_LIST, json!({}), Call::Providers(t.clone()));
                }
            }
            attach::names::NOTIFICATION => {
                let Ok(n) = serde_json::from_value::<RoutedNotification>(params) else { return };
                self.on_routed(n);
            }
            crate::attachments::names::UPLOAD_PROGRESS | crate::attachments::names::UPLOAD_DONE => self.on_upload_note(method, &params),
            attach::names::DESKTOP_CHANGED => if let Ok(p) = serde_json::from_value(params)
                && self.desktops.changed(p) { self.desktop_list(); },
            attach::names::DESKTOP_POINTER => if let Ok(p) = serde_json::from_value(params) { self.desktop_pointer(p); },
            attach::names::DESKTOP_MOVED => if let Ok(p) = serde_json::from_value(params) { self.desktop_moved(p); },
            attach::names::PREVIEW_TUNNEL_CLOSE => self.tunnel_notes.push((method.to_owned(), params)),
            m::STREAM_CREDIT
                if params.get("stream").and_then(|s| serde_json::from_value(s.clone()).ok()).is_some_and(|s| self.tunnel_streams.contains(&s)) =>
            {
                self.tunnel_notes.push((method.to_owned(), params));
            }
            attach::names::VOICE_TRANSCRIPT | attach::names::VOICE_ENDED => self.on_voice_note(method, &params),
            attach::names::AGENT_CALL_INCOMING => {
                self.incoming_agent_call = params.is_object().then_some(params);
            }
            attach::names::NOTIFICATIONS_FINISHED => {
                if let Ok(notice) = serde_json::from_value::<attach::FinishedNotice>(params) {
                    // The newest few; a client shows each id once.
                    if self.finished.len() >= 8 { self.finished.pop_front(); }
                    self.finished.push_back(notice);
                }
            }
            "hub/timeZone" => {
                self.state.hub.time_zone = params["configured"].as_str().map(str::to_owned);
                self.state.hub.effective_time_zone = params["effective"].as_str().map(str::to_owned);
            }
            "hub/agentCall/quietPeriods" => { self.state.hub.agent_call_quiet_periods = serde_json::from_value(params).unwrap_or_default(); }
            "hub/agentCall/policy" => {
                self.state.hub.agent_call_policy = serde_json::from_value(params).unwrap_or_default();
            }
            "hub/agentCall/ringSecs" => {
                self.state.hub.agent_call_ring_secs = params.as_u64().and_then(|v| u32::try_from(v).ok());
            }
            attach::names::VOICE_CALL_RESUMABLE => {
                if let Ok(calls) = serde_json::from_value::<Vec<attach::ResumableVoiceCall>>(params) {
                    self.resumable_calls = calls.into_iter().map(|c| {
                        (ThreadKey::new(c.target, c.thread_id), (c.call_id, c.provider_ended))
                    }).collect();
                }
            }
            attach::names::VOICE_CALL_ANSWER | attach::names::VOICE_CALL_STATE | attach::names::VOICE_CALL_TRANSCRIPT => self.on_voice_call_note(method, &params),
            m::STREAM_CREDIT
                if self.dictation.as_ref().and_then(|d| d.stream).is_some_and(|s| params.get("stream") == Some(&serde_json::to_value(s).unwrap_or_default())) =>
            {
                if let Some(d) = self.dictation.as_mut() {
                    d.credit = d.credit.saturating_add(params.get("bytes").and_then(Value::as_u64).unwrap_or(0));
                }
                self.voice_flush();
            }
            attach::names::TERMINAL_TITLE | attach::names::TERMINAL_EXITED | attach::names::TERMINAL_RENAMED | m::STREAM_CREDIT => {
                self.terminal_notes.push((method.to_owned(), params));
            }
            _ => {}
        }
    }

    fn on_routed(&mut self, n: RoutedNotification) {
        let target = n.target;
        if n.method.starts_with("targetBrowser/") {
            self.on_target_browser_note(&target, &n.method, n.params);
            return;
        }
        match n.method.as_str() {
            m::TARGET_TELEMETRY => {
                if let Ok(snapshot) = serde_json::from_value::<hird_protocol::TargetTelemetry>(n.params)
                    && let Some(record) = self.state.target_mut(&target)
                {
                    record.telemetry = Some((std::time::Instant::now(), snapshot));
                }
            }
            m::DISCOVERY_UPDATED => self.apply_session_discovery(&target, n.params),
            m::THREAD_EVENT => {
                let Ok(ev) = serde_json::from_value::<ThreadEventParams>(n.params) else { return };
                let key = ThreadKey::new(target.clone(), ev.thread_id.clone());
                let stale_epoch = self
                    .state
                    .transcripts
                    .get(&key)
                    .and_then(|t| t.position)
                    .is_some_and(|p| p.epoch != ev.epoch && self.state.transcripts.get(&key).is_some_and(|t| t.loading.is_none()));
                let budget_notice = matches!(&ev.event,
                    ThreadEvent::ItemStarted(e) | ThreadEvent::ItemCompleted(e)
                        if matches!(&e.item.body, ItemBody::Notice(nn) if nn.notice_kind == NoticeKind::BudgetExhausted));
                self.state.apply_thread_event(&target, &ev);
                if !stale_epoch {
                    match &ev.event {
                        ThreadEvent::TurnCompleted(event) => self.load.stop.confirm(&key, &event.turn_id),
                        ThreadEvent::ItemUpdated(event) => {
                            if let ItemBody::Request(r) = &event.item.body
                                && matches!(r.state, RequestState::Resolved | RequestState::Expired) {
                                self.clear_dialog_request(&target, &r.request_id);
                            }
                        }
                        ThreadEvent::RequestChanged(event) if event.state == RequestState::Resolved => {
                            self.load.approval.confirm(&key, &event.request_id);
                        }
                        _ => {}
                    }
                }
                if stale_epoch {
                    // A new journal: rebuild from a snapshot.
                    if let Some(t) = self.state.transcripts.get_mut(&key) {
                        t.invalidate_position();
                    }
                    self.subscribe(&key);
                }
                if budget_notice {
                    self.refresh_budget_of(&key);
                }
            }
            m::THREAD_UPDATED => {
                if let Ok(p) = serde_json::from_value::<ThreadUpdatedParams>(n.params) {
                    let fetching = self.pending.values().any(|c| matches!(c, Call::IndexGet(k) if k.target == target));
                    if !self.note_sync_live_change(&target, &p.thread.id)
                        && !self.background
                        && !fetching
                        && let Some(t) = self.state.target_mut(&target)
                    {
                        t.sync_token = p.token;
                    }
                    self.lean_rows.remove(&ThreadKey::new(target.clone(), p.thread.id.clone()));
                    let coordinator = p.thread.resource_incident.is_some().then(|| ThreadKey::new(target.clone(), p.thread.id.clone()));
                    self.state.upsert_summary(&target, p.thread);
                    if let Some(key) = coordinator && self.showing.iter().flatten().any(|shown| *shown == key) {
                        self.mark_thread_read(&key);
                    }
                }
            }
            m::THREAD_REMOVED => {
                if let Ok(p) = serde_json::from_value::<ThreadRemovedParams>(n.params) {
                    self.note_sync_live_change(&target, &p.thread_id);
                    self.state.remove_thread(&ThreadKey::new(target, p.thread_id));
                }
            }
            m::PROJECT_UPDATED => {
                if let Ok(r) = serde_json::from_value::<hird_protocol::ProjectListResult>(n.params) {
                    self.state.set_projects(&target, r.projects);
                }
            }
            m::TARGET_PROJECTS_FOLDER_CHANGED => {
                if let Ok(r) = serde_json::from_value::<hird_protocol::ProjectsFolderResult>(n.params) {
                    self.state.projects_folders.insert(target, r.folder.map(|f| f.to_string()));
                }
            }
            m::FORGE_PRS_CHANGED => self.on_forge_changed(&target, n.params),
            m::SCHEDULE_CHANGED => self.on_schedule_changed(&target, n.params),
            // Exhausted or freed (D164): what the window shows of a budget is always current.
            m::MESH_BUDGET_CHANGED => {
                if let Ok(b) = serde_json::from_value::<MeshBudgetResult>(n.params) {
                    self.state.apply_budget(b);
                }
            }
            m::PROVIDER_UPDATED => {
                if let Ok(p) = serde_json::from_value::<ProviderUpdatedParams>(n.params) {
                    self.state.apply_providers(&target, vec![p.provider], false);
                }
            }
            m::PROVIDER_INSTANCE_MAINTENANCE => {
                if let Ok(p) = serde_json::from_value::<hird_protocol::ProviderInstanceMaintenanceParams>(n.params) {
                    self.on_maintenance_ended(target, p);
                }
            }
            _ => {}
        }
    }

    // ── outgoing ────────────────────────────────────────────────────────────────────────

    fn load_target(&mut self, target: &TargetId) {
        if self.state.target(target).is_some_and(|record| record.connected()) {
            self.settle_unknown_sends(target);
            // Retry only content reads interrupted by the previous connection, never Plan
            // decisions/toggles. This hook runs after a successful hello or target reconnect.
            let waiting: Vec<_> = self.plan_reads_waiting.iter().filter(|(key, _)| &key.target == target).cloned().collect();
            for (key, revision) in waiting {
                self.read_plan(&key, revision);
            }
            self.routed(target, m::DISCOVERY_CAPS, json!({}), Call::SessionDiscovery { target: target.clone(), write: false });
        }
        self.routed(target, m::PROVIDER_LIST, json!({}), Call::Providers(target.clone()));
        self.routed(target, m::PROJECT_LIST, json!({}), Call::Projects(target.clone()));
        if self.state.target(target).and_then(|t| t.entry.state.daemon.as_ref()).is_some_and(|d| d.projects_folder) {
            self.routed(target, m::TARGET_PROJECTS_FOLDER, json!({}), Call::ProjectsFolder { target: target.clone(), set: false });
        }
        self.load_schedules(target);
        self.sync(target);
    }

    fn sync(&mut self, target: &TargetId) {
        self.sync_page(target, BTreeSet::new());
    }

    fn sync_page(&mut self, target: &TargetId, live: BTreeSet<ThreadId>) {
        let Some(record) = self.state.target(target) else { return };
        let connected = record.connected();
        if self.pending.values().any(|call| matches!(call, Call::Sync { target: t, connected: c, .. } if t == target && *c == connected)) {
            return;
        }
        let token = record.sync_token.clone();
        let first_remote_page = token.as_str().is_empty() && self.drafts_on_device();
        let params = hird_protocol::ThreadSyncParams { token, max_bytes: first_remote_page.then_some(24 * 1024) };
        self.routed(target, m::THREAD_SYNC, json!(params), Call::Sync { target: target.clone(), connected, live });
    }

    /// `hub/index/patch` (P619): the changed fields of a thread this window holds. A patch
    /// whose result is not the summary the hub described is not applied; the target is synced
    /// from the token instead (which has not moved past the change).
    fn on_index_patch(&mut self, p: attach::IndexPatch) {
        let key = ThreadKey::new(p.target.clone(), p.thread_id.clone());
        let next = self.state.summary(&key).and_then(|base| attach::apply_index_patch(base, &p));
        let Some(next) = next else {
            // The token stays before this change until the row is fetched.
            if !self.pending.values().any(|c| matches!(c, Call::IndexGet(k) if *k == key)) {
                let params = attach::ThreadRef { target: key.target.clone(), thread_id: key.thread.clone() };
                self.request(attach::names::INDEX_GET, json!(params), Call::IndexGet(key));
            }
            return;
        };
        let params = ThreadUpdatedParams { thread: next, token: p.token, rev: None };
        let n = RoutedNotification { target: p.target, method: m::THREAD_UPDATED.to_owned(), params: json!(params) };
        self.on_routed(n);
    }

    /// Sync a target from its token, now or once its pending sync answers.
    fn resync_target(&mut self, target: &TargetId) {
        if self.pending.values().any(|call| matches!(call, Call::Sync { target: t, .. } if t == target)) {
            self.resync.insert(target.clone());
        } else {
            self.sync(target);
        }
    }

    /// The app went to the background or came back (P619): an Android app the user left, a
    /// window hidden in the tray. In the background the hub sends only requests, state
    /// changes and what notifications need; coming back, the index is synced from its token
    /// and the open threads that missed events are subscribed again.
    pub fn set_background(&mut self, background: bool) {
        if self.background == background {
            return;
        }
        self.background = background;
        if !self.state.hub.attached {
            return; // the next hello says so
        }
        let resume = if background { None } else {
            self.state.selected_thread().and_then(|key| {
                let t = self.state.transcripts.get(key)?;
                if !t.is_loaded() || self.history_opening(key) || self.needs_subscription(key) {
                    return None;
                }
                Some(attach::ResumeView {
                    target: key.target.clone(), thread_id: key.thread.clone(), position: t.position?,
                })
            })
        };
        self.request(attach::names::CLIENT_VISIBILITY, json!(attach::ClientVisibilityParams { background, resume }), Call::Visibility);
        if !background {
            let targets: Vec<TargetId> = self.state.targets.iter().filter(|t| t.connected()).map(|t| t.entry.id.clone()).collect();
            for t in targets {
                self.sync(&t);
            }
        }
    }

    /// Whether the app is in the background.
    pub fn background(&self) -> bool {
        self.background
    }

    /// A push is current for its row but may jump ahead of the page cursor.
    fn note_sync_live_change(&mut self, target: &TargetId, thread: &ThreadId) -> bool {
        let mut syncing = false;
        for call in self.pending.values_mut() {
            if let Call::Sync { target: t, live, .. } = call
                && t == target
            {
                live.insert(thread.clone());
                syncing = true;
            }
        }
        syncing
    }

    fn subscribe(&mut self, key: &ThreadKey) {
        if self.state.hub.reconnecting {
            return;
        }
        self.resubscribe_after_read.remove(key);
        if let Some(t) = self.state.transcripts.get_mut(key) {
            t.history_error = None;
        }
        let pos = self.state.transcripts.get(key).and_then(|t| t.position);
        let mut params = json!({ "threadId": key.thread });
        if let Some(p) = pos {
            params["epoch"] = json!(p.epoch);
            params["afterSeq"] = json!(p.seq);
        }
        self.routed(&key.target, m::THREAD_SUBSCRIBE, params, Call::Subscribe(key.clone()));
    }

    fn read_page(&mut self, key: &ThreadKey, cursor: Option<String>) {
        // A copy needs the outstanding requests and turn origin for the normal card.
        // thread/read includes older outstanding items alongside this newest whole turn.
        let copy = cursor.is_none() && self.state.copies.following.contains(key);
        let retry_cut = cursor.as_deref().is_some_and(|cursor| !cursor.starts_with("history-newer:"))
            && self.state.transcripts.get(key).is_some_and(|t| t.partial_head.is_some());
        let max_items = if copy || retry_cut { 1 } else { PAGE_ITEMS };
        let mut params = json!({ "threadId": key.thread, "maxBytes": PAGE_BYTES, "maxItems": max_items, "wholeTurns": true });
        let call = if let Some(cursor) = cursor {
            params["cursor"] = json!(cursor);
            if cursor.starts_with("history-newer:") { Call::ReadNewer(key.clone(), cursor) } else { Call::ReadOlder(key.clone(), cursor, false) }
        } else {
            Call::Read(key.clone())
        };
        self.routed(&key.target, m::THREAD_READ, params, call);
    }

    fn read_opening_buffer(&mut self, key: &ThreadKey, cursor: String) {
        let max_items = if self.state.transcripts[key].partial_head.is_some() { 1 } else { PAGE_ITEMS };
        let params = json!({ "threadId": key.thread, "cursor": cursor, "maxItems": max_items, "wholeTurns": true });
        self.routed(&key.target, m::THREAD_READ, params, Call::ReadOlder(key.clone(), cursor, true));
    }

    /// Enable early opening for renderers that can display a partial turn.
    pub fn enable_opening_history(&mut self) {
        self.opening_history_enabled = true;
    }

    /// Release the first-frame gate after the renderer accepts a transcript pass.
    pub fn history_viewport_ready(&mut self, key: &ThreadKey) -> bool {
        let Some(t) = self.state.transcripts.get_mut(key).filter(|t| t.is_loaded()) else { return false };
        let Some(opening) = t.opening_history.as_mut().filter(|opening| !opening.viewport_ready) else { return false };
        opening.viewport_ready = true;
        opening.resume_at = std::time::Instant::now();
        t.finish_opening_if_ready();
        true
    }

    /// Wake for the continuation or for the fallback when no frame was accepted.
    pub fn history_prefetch_deadline(&self) -> Option<std::time::Instant> {
        self.state.transcripts.values().filter_map(|t| {
            let opening = t.opening_history.as_ref()?;
            (t.is_loaded() && (opening.queued || !opening.viewport_ready)).then_some(opening.resume_at)
        }).min()
    }

    fn pump_history_prefetch(&mut self, now: std::time::Instant) -> bool {
        let mut opened_gate = false;
        let mut reads = Vec::new();
        for (key, t) in &mut self.state.transcripts {
            if !t.is_loaded() { continue; }
            let Some(opening) = t.opening_history.as_mut().filter(|opening| now >= opening.resume_at) else { continue };
            opened_gate |= !std::mem::replace(&mut opening.viewport_ready, true);
            if std::mem::take(&mut opening.queued) && let Some(cursor) = &t.older_cursor {
                t.loading_older = true;
                reads.push((key.clone(), cursor.clone()));
            }
            t.finish_opening_if_ready();
        }
        let changed = opened_gate || !reads.is_empty();
        for (key, cursor) in reads {
            self.read_opening_buffer(&key, cursor);
        }
        changed
    }

    /// Move the transcript window toward older messages.
    pub fn older_history(&mut self, key: &ThreadKey) {
        let Some(t) = self.state.transcripts.get_mut(key) else { return };
        let Some(cursor) = t.older_cursor.clone().filter(|_| t.loading.is_none() && !t.loading_older && !t.loading_newer) else { return };
        if let Some(opening) = &mut t.opening_history {
            if !opening.viewport_ready || opening.queued { return; }
            opening.retry_needed = false;
        }
        t.loading_older = true;
        self.read_page(key, Some(cursor));
    }

    pub fn newer_history(&mut self, key: &ThreadKey) {
        let Some(t) = self.state.transcripts.get_mut(key).filter(|t| !t.opening_viewport_pending()) else { return };
        let Some(cursor) = t.newer_cursor.clone().filter(|_| t.loading.is_none() && !t.loading_older && !t.loading_newer) else { return };
        t.loading_newer = true;
        self.read_page(key, Some(cursor));
    }

    pub fn focus_history_item(&mut self, key: &ThreadKey, item: ItemId) {
        self.state.focus_item = Some((key.clone(), item));
        self.load_history_focus(key);
    }

    /// Seek directly to a prompt or linked message, keeping paging for older targets.
    pub fn load_history_focus(&mut self, key: &ThreadKey) {
        let state = &mut *self.state;
        let Some((_, item)) = state.focus_item.as_ref().filter(|(k, _)| k == key) else { return };
        let Some(t) = state.transcripts.get_mut(key) else { return };
        if !t.is_loaded() || t.item(item).is_some() { return; }
        if t.prompts.is_some() {
            let item = item.clone();
            let params = json!({ "threadId": key.thread, "maxBytes": 65_536, "maxItems": 120, "wholeTurns": true, "around": item });
            t.begin_reset();
            self.routed(&key.target, m::THREAD_READ, params, Call::ReadAround(key.clone(), item));
        } else {
            self.older_history(key);
        }
    }

    /// Return to a fresh page at the live end.
    pub fn latest_history(&mut self, key: &ThreadKey) {
        if self.state.focus_item.as_ref().is_some_and(|(k, _)| k == key) {
            self.state.focus_item = None;
        }
        let Some(t) = self.state.transcripts.get_mut(key).filter(|t| t.loading.is_none()) else { return };
        t.begin_reset();
        self.read_page(key, None);
    }

    fn refresh_budget_of(&mut self, key: &ThreadKey) {
        if let Some(root) = root_of(&self.state, key) {
            self.refresh_budget(&root);
        }
    }

    /// Ask the root's target for an orchestration's budget.
    pub fn refresh_budget(&mut self, root: &Address) {
        if self.state.key_of(root).is_none() || self.state.missing_budget_roots.contains(root) {
            return;
        }
        let Some(target) = root.target() else { return };
        let op = self.op_id();
        let params = json!({ "opId": op, "root": root, "action": MeshBudgetAction::Status });
        self.routed(&target, m::MESH_BUDGET, params, Call::BudgetStatus(root.clone()));
    }

    /// "Continue": grant the orchestration another allowance.
    pub fn continue_budget(&mut self, root: &Address) {
        let Some(target) = root.target() else { return };
        let op = self.op_id();
        let params = json!({ "opId": op, "root": root, "action": MeshBudgetAction::Continue });
        self.routed(&target, m::MESH_BUDGET, params, Call::Budget);
    }

    /// Set, extend or remove the orchestration's time limit (P352): `None` removes it. Not a
    /// person acting: the clock runs on. Sent only where the root's target can do it.
    pub fn set_time_limit(&mut self, root: &Address, wall_clock_secs: Option<u64>) {
        let Some(target) = root.target() else { return };
        let op = self.op_id();
        let params = json!({ "opId": op, "root": root, "action": MeshBudgetAction::SetTimeLimit, "wallClockSecs": wall_clock_secs });
        self.routed(&target, m::MESH_BUDGET, params, Call::Budget);
    }

    /// Report pending requests whose cards are visible in the focused window.
    pub fn set_visible_requests(&mut self, mut cards: Vec<attach::RequestLocation>) {
        cards.sort();
        cards.dedup();
        if self.state.hub.reconnecting {
            self.visible_requests = Some(cards);
            return;
        }
        if self.state.hub.explanations.main.is_some() {
            for location in &cards {
                let key = ThreadKey::new(location.target.clone(), location.thread_id.clone());
                let Some(transcript) = self.state.transcripts.get_mut(&key) else { continue };
                if transcript.explanations.contains_key(&location.request_id) { continue; }
                let Some((id, tool, input)) = transcript.items().iter().find_map(|item| {
                    let ItemBody::Request(r) = &item.body else { return None };
                    if r.request_id != location.request_id || r.state != RequestState::Pending { return None; }
                    let hird_protocol::RequestBody::Approval(a) = &r.body else { return None };
                    if a.command_explanation.is_some() { return None; }
                    let (tool, input) = crate::requests::explanation_input(a)?;
                    Some((item.id.clone(), tool, input))
                }) else { continue };
                transcript.explanations.insert(location.request_id.clone(), true);
                self.routed(&location.target, m::APPROVAL_EXPLAIN,
                    json!({"tool":tool,"input":input,"models":self.state.hub.explanations}),
                    Call::Explain(key, id, location.request_id.clone()));
            }
        }
        if self.visible_requests.as_ref() != Some(&cards) {
            self.request(attach::names::NOTIFICATIONS_VISIBLE, json!(cards), Call::Advisory);
            self.visible_requests = Some(cards);
        }
    }

    /// Which threads this window shows now (the open thread, when the thread view is on
    /// screen). Reported to the hub when it changes (`hub/view/showing`), so a turn that ends
    /// in a thread no window shows is marked unseen (D114); a shown thread's mark is cleared.
    fn finish_explanation(&mut self, key: ThreadKey, id: ItemId, request: RequestId, text: Option<&str>) {
        let rev = self.state.next_stamp();
        let Some(t) = self.state.transcripts.get_mut(&key) else { return };
        let Some(mut item) = t.item(&id).cloned() else { return };
        let ItemBody::Request(r) = &mut item.body else { return };
        if r.request_id != request || r.state != RequestState::Pending { return; }
        let hird_protocol::RequestBody::Approval(a) = &mut r.body else { return };
        a.command_explanation = text.map(str::to_owned);
        t.explanations.insert(request, false);
        t.upsert(item, rev);
    }

    pub fn set_showing(&mut self, keys: Vec<ThreadKey>) {
        if self.state.hub.reconnecting {
            self.showing = Some(keys);
            return;
        }
        if self.showing.as_ref() == Some(&keys) {
            return;
        }
        let threads: Vec<Value> = keys.iter().map(|k| json!({ "target": k.target, "threadId": k.thread })).collect();
        self.request(hub_names::VIEW_SHOWING, json!({ "threads": threads }), Call::Advisory);
        self.showing = Some(keys);
        self.follow_copies();
        self.clear_shown_unseen();
    }

    fn follow_copies(&mut self) {
        self.state.copies.dirty = false;
        let workers = self.showing.iter().flatten()
            .flat_map(|ancestor| crate::copies::sources(&self.state, ancestor))
            .map(|(key, _)| key).collect();
        let previous = std::mem::replace(&mut self.state.copies.sources, workers);
        let added: Vec<_> = self.state.copies.sources.difference(&previous).cloned().collect();
        for worker in previous.difference(&self.state.copies.sources).cloned().collect::<Vec<_>>() {
            if self.state.copies.following.remove(&worker) {
                self.routed(&worker.target, m::THREAD_UNSUBSCRIBE, json!({"threadId": worker.thread}), Call::Advisory);
                if self.state.transcripts.contains_key(&worker) {
                    self.state.copies.detached.insert(worker);
                }
            }
        }
        for worker in added {
            if !self.state.transcripts.contains_key(&worker) || self.state.copies.detached.contains(&worker) {
                self.watch_transcript(&worker);
                self.state.copies.following.insert(worker);
            }
        }
        let state = &mut *self.state;
        for worker in &state.copies.sources {
            if let Some(hints) = state.hints.get(worker) {
                state.copies.shown.extend(hints.requests.iter().filter(|(_, r)| crate::hints::request_is_open(&r.state))
                    .map(|(id, _)| (worker.clone(), id.clone())));
            }
        }
    }

    /// A thread on screen is seen: its unseen mark goes (here and in the hub).
    fn clear_shown_unseen(&mut self) {
        let shown: Vec<ThreadKey> = self.showing.iter().flatten().cloned().collect();
        for key in shown {
            self.mark_thread_read(&key);
        }
    }

    fn mark_thread_read(&mut self, key: &ThreadKey) {
        if self.state.is_unseen(key) || self.state.should_settle_resource(key) {
            self.set_view(key, crate::state::ViewPatch { unseen: Some(false), ..Default::default() });
        }
    }

    /// Delete a thread (`thread/delete`, D110): HIRD's record always, the harness's session
    /// too when `also_in_harness`. One operation id; an uncertain outcome is shown, never
    /// re-sent. Once deleted, the thread leaves the list, the history, and the view
    /// preferences.
    pub fn delete(&mut self, key: &ThreadKey, also_in_harness: bool) {
        let op = self.op_id();
        let params = json!({ "opId": op, "threadId": key.thread, "alsoInHarness": also_in_harness });
        self.routed(&key.target, m::THREAD_DELETE, params, Call::Delete(key.clone()));
    }

    /// **Take over** a thread another program holds (`thread/takeOver`, D140): one click, no
    /// confirmation. The banner shows it in flight, then goes away, or shows the reason.
    pub fn take_over(&mut self, key: &ThreadKey) {
        if self.state.transcripts.get(key).is_some_and(|t| t.take_over == Some(crate::transcript::TakeOverRequest::InFlight)) {
            return;
        }
        let op = self.op_id();
        let params = json!({ "opId": op, "threadId": key.thread });
        self.routed(&key.target, m::THREAD_TAKE_OVER, params, Call::TakeOver(key.clone()));
        if let Some(t) = self.state.transcripts.get_mut(key) {
            t.take_over = Some(crate::transcript::TakeOverRequest::InFlight);
            t.revision += 1;
        }
    }

    fn deleted(&mut self, key: &ThreadKey) {
        if self.state.view.get(key).is_some_and(|v| *v != crate::state::ViewPref::default()) {
            let all_off = crate::state::ViewPatch { pinned: Some(false), settled: Some(false), muted: Some(false), muted_until: Some(None), dismissed: Some(false), unseen: Some(false) };
            self.set_view(key, all_off);
        }
        // Its tags go too (they are not in `ViewPatch`): otherwise the hub keeps the entry, keeps
        // asking the target to keep the thread, and counts it among each tag's threads.
        if self.state.view.get(key).is_some_and(|v| !v.tags.is_empty()) {
            self.set_thread_tags(key, Vec::new());
        }
        self.state.view.remove(key);
        self.view_revision = None;
        if self.state.selection == Selection::Thread(key.clone()) {
            self.state.selection = Selection::None;
        }
        self.state.remove_thread(key);
    }

    /// All index pages, visible project names, and view flags from this attach have settled.
    pub fn startup_index_ready(&self) -> bool {
        self.state.hub.attached && self.state.hub.inbox_loaded && self.state.hub.index_pending.is_empty()
            && !self.pending.values().any(|call| matches!(call, Call::View | Call::Projects(_) | Call::Providers(_)))
    }

    /// Read a single opening page for the local startup cache. This never selects,
    /// subscribes or publishes presence, and only one background read is in flight. Not while
    /// the app is in the background (P620): the saved pages are brought up to date when it
    /// comes back, and in the background each read woke the radio.
    pub fn read_startup_page(&mut self, key: &ThreadKey) -> bool {
        if !self.state.hub.attached || self.state.hub.reconnecting || self.background
            || self.pending.values().any(|call| matches!(call, Call::ReadStartupPage(..)))
        { return false; }
        let Some(hub) = self.state.hub.hub_id.clone() else { return false };
        // The saved page keeps message text only, so only messages are asked for (P617). A
        // target that does not know `messagesOnly` sends an ordinary page, filtered here.
        let params = json!({ "threadId": key.thread, "maxBytes": STARTUP_READ_BYTES, "maxItems": PAGE_ITEMS, "wholeTurns": true, "messagesOnly": true });
        self.routed(&key.target, m::THREAD_READ, params, Call::ReadStartupPage(key.clone(), hub));
        true
    }

    /// The startup page of a thread this window holds live and current, from its transcript:
    /// nothing crosses the link (P617). False when the transcript is not the live newest window.
    pub fn startup_page_from_live(&mut self, key: &ThreadKey) -> bool {
        // In the background the hub withholds the open threads' events (P620): the live
        // transcript may be behind what the summary says.
        if self.background || !self.state.hub.attached || self.state.hub.reconnecting || self.live_view_unavailable(key) { return false; }
        let Some(hub) = self.state.hub.hub_id.clone() else { return false };
        let Some(t) = self.state.transcripts.get(key) else { return false };
        if t.position.is_none() || t.loading.is_some() || t.newer_cursor.is_some() || t.history_away || t.history_error.is_some() {
            return false;
        }
        let page = crate::startup::SavedPage::from_items(hub, key, t.items().iter().rev());
        self.startup_page = Some((key.clone(), Some(page)));
        true
    }

    pub fn take_startup_page(&mut self) -> Option<(ThreadKey, Option<crate::startup::SavedPage>)> {
        self.startup_page.take()
    }

    /// Restore navigation without marking a thread or one of its requests seen.
    pub fn restore_startup_thread(&mut self, key: &ThreadKey) {
        self.state.selection = Selection::Thread(key.clone());
        self.watch_transcript(key);
    }

    /// The current transcript landed or its attempt has settled with an error.
    pub fn startup_history_ready(&self, key: &ThreadKey) -> bool {
        self.state.transcripts.get(key).is_none_or(|t| t.position.is_some())
            || !self.pending.values().any(|call| matches!(call, Call::Subscribe(thread) if thread == key)
                || call.view_read_key() == Some(key))
    }

    /// An opening snapshot/refresh, not a background prepend or a jump in history.
    pub fn history_opening(&self, key: &ThreadKey) -> bool {
        self.pending.values().any(|call| match call {
            Call::Subscribe(k) | Call::Read(k) => k == key,
            Call::HistoryTail { read, .. } => matches!(read.as_ref(), Call::Read(k) if k == key),
            _ => false,
        })
    }

    /// Shared state for the opening UI; background pagination is not an opening.
    pub fn history_status(&self, key: &ThreadKey) -> crate::transcript::HistoryStatus<'_> {
        use crate::transcript::HistoryStatus::*;
        let state = &self.state;
        let t = state.transcripts.get(key);
        let loading = || if t.is_some_and(|t| !t.items().is_empty()) { Syncing } else { Opening };
        if state.hub.reconnecting || state.hub.last_error.is_some() && !state.hub.attached {
            // The composer or hub card already owns reconnection. A history
            // retry cannot reconnect the hub and obscures the cached transcript.
            return if t.is_some_and(|t| !t.items().is_empty() || t.position.is_some()) {
                Ready
            } else {
                Opening
            };
        }
        if self.history_opening(key) { return loading(); }
        if let Some(target) = state.target(&key.target) {
            match target.entry.state.status {
                attach::ConnectionStatus::Offline | attach::ConnectionStatus::Disabled | attach::ConnectionStatus::Stopped | attach::ConnectionStatus::Incompatible =>
                    return Offline(target.entry.state.detail.as_deref().filter(|s| !s.is_empty()).unwrap_or("The target is disconnected.")),
                attach::ConnectionStatus::Connecting => return loading(),
                _ => {}
            }
        }
        if let Some(error) = t.and_then(|t| t.history_error.as_deref()) { return Failed(error); }
        if t.is_some_and(|t| t.position.is_some()) { Ready } else { Opening }
    }

    /// Retry a cold open or failed live refresh without resetting the visible cached rows.
    pub fn retry_history_open(&mut self, key: &ThreadKey) {
        if self.state.hub.reconnecting || self.history_opening(key) { return; }
        if let Some(target) = self.state.target(&key.target) {
            if target.entry.state.status == attach::ConnectionStatus::Stopped {
                self.start_target(&key.target);
                return;
            }
            if !target.connected() {
                self.retry_target(&key.target);
                return;
            }
        }
        self.watch_transcript(key);
    }

    /// Open a thread: select it, keep its transcript, subscribe if it is not loaded.
    pub fn open(&mut self, key: &ThreadKey) {
        self.state.selection = Selection::Thread(key.clone());
        self.state.clear_arrival(key);
        self.mark_thread_read(key);
        self.watch_transcript(key);
    }

    /// Route a confirmed stop for this specific workflow tool call.
    pub fn stop_workflow(&mut self, key: &ThreadKey, item: &ItemId) {
        if !crate::workflow::can_stop(&self.state, key, item)
            || self.pending.values().any(|call| matches!(call,
                Call::WorkflowStop { key: pending, item: id } if pending == key && id == item))
        {
            return;
        }
        let op = self.op_id();
        self.routed(
            &key.target,
            m::WORKFLOW_STOP,
            json!({ "opId": op, "threadId": key.thread, "itemId": item }),
            Call::WorkflowStop { key: key.clone(), item: item.clone() },
        );
    }

    /// Fetch whole the lean rows (P619) of `key`'s family: what its agents panel shows.
    fn complete_family(&mut self, key: &ThreadKey) {
        if self.lean_rows.is_empty() {
            return;
        }
        let children = self.state.children_index();
        let mut family = vec![key.clone()];
        let mut stack = vec![key.address()];
        let mut seen = BTreeSet::new();
        while let Some(a) = stack.pop() {
            if !seen.insert(a.clone()) { continue; }
            for k in children.get(&a).into_iter().flatten() {
                family.push(k.clone());
                stack.push(k.address());
            }
        }
        if let Some(parent) = self.state.summary(key).and_then(|s| s.spawned_by.clone()) {
            family.extend(children.get(&parent).into_iter().flatten().cloned());
            family.extend(self.state.key_of(&parent));
        }
        let requested: HashSet<ThreadKey> = self.pending.values()
            .filter_map(|c| match c { Call::IndexRows(t, ids) => Some(ids.iter().map(|id| ThreadKey::new(t.clone(), id.clone())).collect::<Vec<_>>()), _ => None })
            .flatten().collect();
        let mut by_target: std::collections::BTreeMap<TargetId, Vec<ThreadId>> = std::collections::BTreeMap::new();
        for k in family {
            if self.lean_rows.contains(&k) && !requested.contains(&k) {
                let ids = by_target.entry(k.target.clone()).or_default();
                if !ids.contains(&k.thread) { ids.push(k.thread); }
            }
        }
        for (target, thread_ids) in by_target {
            let params = attach::IndexRowsParams { target: target.clone(), thread_ids: thread_ids.clone() };
            self.request(attach::names::INDEX_ROWS, json!(params), Call::IndexRows(target, thread_ids));
        }
    }

    /// Load and follow a transcript while leaving selection and read state alone.
    pub fn watch_transcript(&mut self, key: &ThreadKey) {
        self.complete_family(key);
        self.state.copies.following.remove(key);
        let detached = self.state.copies.detached.remove(key);
        let fresh = !self.state.transcripts.contains_key(key);
        if fresh {
            self.state.transcripts.insert(key.clone(), crate::transcript::Transcript::new());
        }
        for old in self.state.touch(key) {
            if !self.state.hub.reconnecting {
                self.routed(&old.target, m::THREAD_UNSUBSCRIBE, json!({ "threadId": old.thread }), Call::Advisory);
            }
        }
        if fresh || detached {
            self.subscribe(key);
        } else {
            self.retry_subscription(key);
        }
    }

    /// Reopening a view or reconnecting its target recovers an incomplete load or a failed
    /// live claim. History can already be visible while the live claim still needs recovery.
    fn needs_subscription(&self, key: &ThreadKey) -> bool {
        self.state.transcripts.get(key).is_some_and(|t| {
            (t.position.is_none() && t.loading.is_none()) || t.history_error.is_some() || self.live_view_unavailable(key)
        }) && !self.pending.values().any(|call| matches!(call,
            Call::Subscribe(k) if k == key) || call.view_read_key() == Some(key))
    }

    fn retry_subscription(&mut self, key: &ThreadKey) {
        if self.needs_subscription(key) {
            self.subscribe(key);
        } else if self.live_view_unavailable(key)
            && self.pending.values().any(|call| call.view_read_key() == Some(key))
        {
            self.resubscribe_after_read.insert(key.clone());
        }
    }

    fn resume_subscription_after_read(&mut self, key: &ThreadKey) {
        if self.pending.values().any(|call| call.view_read_key() == Some(key)) {
            return;
        }
        self.resubscribe_after_read.remove(key);
        if !self.state.copies.detached.contains(key)
            && self.state.target(&key.target).is_some_and(|target| target.connected())
            && self.needs_subscription(key)
        {
            self.subscribe(key);
        }
    }

    /// Explicitly close this client's views before exiting. A transport loss alone
    /// never closes a view. A hub that never acknowledges keeps the claim protected.
    pub fn release_views_on_exit(&mut self, timeout: std::time::Duration) -> bool {
        if self.state.hub.reconnecting {
            return false;
        }
        let keys = self.state.transcripts.keys().cloned().collect::<Vec<_>>();
        let mut closing = HashSet::new();
        for key in keys {
            let envelope = RoutedRequest {
                target: key.target,
                method: m::THREAD_UNSUBSCRIBE.to_owned(),
                params: json!({ "threadId": key.thread }),
            };
            let id = self.request(attach::names::REQUEST, json!(envelope), Call::Ignore);
            closing.insert(id);
        }
        let deadline = std::time::Instant::now() + timeout;
        let mut acknowledged = true;
        while !closing.is_empty() && std::time::Instant::now() < deadline {
            match self.link.poll() {
                Some(Message::Response { id, .. }) => { closing.remove(&id); }
                Some(Message::Error { id: Some(id), .. }) if closing.remove(&id) => {
                    acknowledged = false;
                }
                Some(_) => {}
                None => std::thread::sleep(std::time::Duration::from_millis(5)),
            }
        }
        acknowledged && closing.is_empty()
    }

    /// Re-subscribe from the current position to learn the latest state of everything —
    /// "Check latest status" on an outcome-unknown card. Sends nothing else.
    pub fn check_latest(&mut self, key: &ThreadKey) {
        self.subscribe(key);
    }

    /// **Update now**: ask the hub to have the target's older `hirdd` hand over at once
    /// (running turns are interrupted, marked as interrupted by an update). Sent once; the
    /// window asks first when turns are running ([`crate::components::update_now_dialog`]).
    pub fn update_daemon(&mut self, target: &TargetId) {
        self.request(attach::names::TARGETS_UPDATE_DAEMON, json!({ "id": target }), Call::UpdateDaemon(target.clone()));
    }

    /// Ask the hub to reconnect a target now.
    pub fn retry_target(&mut self, target: &TargetId) {
        let params = json!({ "id": target, "enabled": true });
        self.request(attach::names::TARGETS_ENABLE, params, Call::Ignore);
    }

    /// **Start it** on a stopped WSL distro: the hub boots the distro and connects
    /// (`hub/targets/start`, D96). A reconnect alone never starts a stopped distro.
    pub fn start_target(&mut self, target: &TargetId) {
        if self.start_target_pending(target) {
            return;
        }
        self.request(hub_names::TARGETS_START, json!({ "id": target }), Call::StartTarget(target.clone()));
    }

    pub fn start_target_pending(&self, target: &TargetId) -> bool {
        self.pending.values().chain(&self.unavailable).any(|call| {
            matches!(call, Call::StartTarget(id) if id == target)
        })
    }

    /// Refresh the hub's component snapshot and skip the backoff for enabled,
    /// disconnected targets. The hub keeps ownership of their existing connections.
    pub fn refresh_components(&mut self) {
        use attach::ConnectionStatus;
        if !self.state.hub.attached {
            return;
        }
        let retry: Vec<_> = self.state.targets.iter()
            .filter(|t| t.entry.enabled && matches!(t.entry.state.status, ConnectionStatus::Offline | ConnectionStatus::Stopped))
            .map(|t| t.entry.id.clone())
            .collect();
        for id in retry {
            self.request(hub_names::TARGETS_RECONNECT, json!({ "id": id }), Call::Ignore);
        }
        self.request(attach::names::TARGETS_LIST, json!({}), Call::Targets);
    }

    /// Request a dismissal only once while it is in flight or its outcome is unknown.
    pub fn dismiss_question(&mut self, viewing: &ThreadKey, key: &ThreadKey, request_id: &RequestId, stop_turn_id: Option<TurnId>) {
        if self.state.hub.reconnecting || !self.state.may_answer(key) { return; }
        if self.pending.values().any(|call| matches!(call, Call::DismissQuestion { key: k, request_id: id, .. } if k == key && id == request_id)) {
            return;
        }
        let Some(t) = self.state.transcripts.get(key) else { return };
        if !t.items().iter().any(|item| matches!(&item.body, ItemBody::Request(r)
            if &r.request_id == request_id && crate::requests::question_dismissible(r) == Some(true)
                && crate::requests::dismissal_stop_turn(r, &item.turn_id) == stop_turn_id.as_ref()
                && t.dismissal(r).is_none())) {
            return;
        }
        let params = hird_protocol::RequestDismissParams {
            stop_turn_id,
            op_id: self.op_id(),
            thread_id: key.thread.clone(),
            request_id: request_id.clone(),
        };
        let rev = self.state.next_stamp();
        if let Some(t) = self.state.transcripts.get_mut(key) {
            t.set_dismissal(request_id, Some(crate::requests::Dismissal::Sending), rev);
        }
        self.routed(&key.target, m::REQUEST_DISMISS, json!(params), Call::DismissQuestion {
            viewing: viewing.clone(), key: key.clone(), request_id: request_id.clone(),
        });
    }

    /// Answer a request. The card shows "submitted" at once; a lost answer becomes "outcome
    /// unknown" and is never re-sent.
    pub fn respond(&mut self, key: &ThreadKey, request_id: &RequestId, response: &RequestResponse, summary: String) {
        self.respond_from(key, key, request_id, response, summary);
    }

    /// Answer a worker's request from the card in `view`.
    pub fn respond_from(&mut self, view: &ThreadKey, key: &ThreadKey, request_id: &RequestId, response: &RequestResponse, summary: String) {
        if !self.state.may_answer(key) { return; }
        // Two views can deliver actions for the same card before either view redraws.
        if self.state.transcripts.get(key).is_some_and(|t| t.items().iter().any(|item|
            matches!(&item.body, ItemBody::Request(r) if &r.request_id == request_id
                && (r.state != RequestState::Pending || t.dismissal(r).is_some() || crate::requests::dismissal_waiting_for_stop(r))))) {
            return;
        }
        self.state.copies.answered_in.insert((key.clone(), request_id.clone()), view.clone());
        let saved_op = self.state.transcripts.get(key)
            .and_then(|t| t.local_answers.get(request_id)?.saved_op.clone());
        let rev = self.state.next_stamp();
        if let Some(t) = self.state.transcripts.get_mut(key) {
            t.set_request_state(request_id, RequestState::Submitted, rev);
            if saved_op.is_none() {
                t.local_answers.insert(request_id.clone(), crate::transcript::LocalAnswer { summary, verb: None, saved_op: None });
            }
        }
        let op = saved_op.unwrap_or_else(|| self.op_id());
        let params = json!({ "opId": op, "threadId": key.thread, "requestId": request_id, "response": response });
        if matches!(response, RequestResponse::Approval(_)) && !self.state.hub.reconnecting {
            self.load.approval.pending = Some((key.clone(), request_id.clone(), Instant::now()));
        }
        self.routed(&key.target, m::REQUEST_RESPOND, params, Call::Respond { key: key.clone(), request_id: request_id.clone(), op });
    }

    /// Stop the displayed wake schedule. Its ID also fences the request at the daemon.
    pub fn stop_wake(&mut self, key: &ThreadKey, wake_id: &str) {
        if !self.state.hub.thread_wake
            || !self.state.summary(key).and_then(|s| s.wake.as_ref()).is_some_and(|w| w.id == wake_id)
        {
            return;
        }
        let params = hird_protocol::ThreadWakeStopParams {
            op_id: self.op_id().into(),
            thread_id: key.thread.clone(),
            wake_id: wake_id.to_owned(),
        };
        self.routed(&key.target, m::THREAD_WAKE_STOP, json!(params), Call::WakeStop(key.clone()));
    }

    /// A stop request still awaiting its response.
    pub fn interrupt_pending(&self, key: &ThreadKey) -> bool {
        self.pending.values().any(|call| matches!(call, Call::Interrupt(k) if k == key))
    }

    /// Stop the running turn (by turn id, so a late Stop never hits the next turn).
    pub fn interrupt(&mut self, key: &ThreadKey) {
        let Some(turn) = self.state.transcripts.get(key).and_then(|t| t.active_turn.clone()) else { return };
        let params = json!({ "threadId": key.thread, "turnId": turn });
        if !self.state.hub.reconnecting {
            self.load.stop.pending = Some((key.clone(), turn, Instant::now()));
        }
        self.routed(&key.target, m::TURN_INTERRUPT, params, Call::Interrupt(key.clone()));
    }

    // ── The echo of a sent message (D165) ────────────────────────────────────────────────

    /// The message appears at once, at the end of the transcript, "Sending…".
    fn echo(&mut self, key: &ThreadKey, op: &OpId, input: Vec<hird_protocol::InputPart>, draft: &Draft, method: &str, params: &Value) {
        let rev = self.state.next_stamp();
        let mut pending = crate::sending::Pending::new(op.clone(), input, draft.clone(), method, params.clone());
        // Steered: the turn it goes into is known now.
        pending.turn = params.get("turnId").and_then(Value::as_str).map(hird_protocol::TurnId::new);
        self.state.transcripts.entry(key.clone()).or_default().add_pending(pending, rev);
    }

    /// `hirdd` answered the send: queued, it leaves the transcript (the queue shows it);
    /// otherwise it waits for its own item, which replaces it.
    /// After a reattach or a target's reconnect: ask the target where each Send stands whose
    /// answer was lost (P618). `op/settle` reads the target's operation log and, for one it
    /// never received, fences it so a late copy is refused: it never sends the message again
    /// (invariant 10).
    fn settle_unknown_sends(&mut self, target: &TargetId) {
        let asks: Vec<(ThreadKey, OpId, String)> = self.state.transcripts.iter()
            .filter(|(key, _)| &key.target == target)
            .flat_map(|(key, t)| t.pending().iter()
                .filter(|p| p.state == crate::sending::SendState::Unknown)
                .map(move |p| (key.clone(), p.op.clone(), p.method.clone())))
            .filter(|(_, op, _)| !self.settling.contains(op))
            .collect();
        for (key, op, method) in asks {
            self.settling.insert(op.clone());
            let params = json!(hird_protocol::OpSettleParams { op_id: op.clone(), method });
            self.routed(target, m::OP_SETTLE, params, Call::OpSettle { key, op });
        }
    }

    /// Where a Send stands, from its target: sent, failed, or never arrived (then Retry is
    /// offered, a new operation on the user's click). Running or still unknown: unchanged.
    fn on_settled(&mut self, key: &ThreadKey, op: &OpId, result: Value) {
        use hird_protocol::OpSettleState as S;
        let Ok(settled) = serde_json::from_value::<hird_protocol::OpSettleResult>(result) else { return };
        let failed = match settled.state {
            S::Done => {
                self.echo_answered(key, op, &settled.result.unwrap_or_default());
                return;
            }
            S::Failed => settled.error.map_or_else(|| "the target refused it".to_owned(), |e| e.message),
            S::Fenced => "it did not reach the target before the connection dropped".to_owned(),
            S::Running | S::Unknown | S::Other(_) => return,
        };
        let rev = self.state.next_stamp();
        if let Some(t) = self.state.transcripts.get_mut(key) {
            t.update_pending(op, rev, |p| {
                if p.state == crate::sending::SendState::Unknown {
                    p.state = crate::sending::SendState::Failed(failed);
                }
            });
        }
    }

    fn echo_answered(&mut self, key: &ThreadKey, op: &OpId, result: &Value) {
        let rev = self.state.next_stamp();
        let Some(t) = self.state.transcripts.get_mut(key) else { return };
        if result.get("outcome").and_then(Value::as_str) == Some("queued") {
            t.remove_pending(op, rev);
            return;
        }
        let turn = result.get("turnId").and_then(Value::as_str).filter(|s| !s.is_empty()).map(hird_protocol::TurnId::new);
        t.update_pending(op, rev, |p| {
            p.state = crate::sending::SendState::Sent;
            if turn.is_some() {
                p.turn = turn;
            }
        });
        t.settle_pending(op, rev);
    }

    /// Text and attachments back in the composer: in place of an empty draft, else after it.
    fn give_back(&mut self, key: &ThreadKey, draft: Draft) {
        let slot = self.state.drafts.entry(key.clone()).or_default();
        if slot.is_empty() {
            *slot = draft;
        } else {
            if !draft.text.is_empty() {
                slot.text = format!("{}\n\n{}", slot.text, draft.message_text());
            }
            slot.attachments.extend(draft.attachments);
        }
        self.dirty.insert(DraftRef::Thread(key.clone()));
    }

    /// **Edit** on a message that was not sent (or may not have been): it leaves the
    /// transcript and its text and attachments go back to the composer.
    pub fn edit_send(&mut self, key: &ThreadKey, item: &ItemId) -> bool {
        let rev = self.state.next_stamp();
        let Some(t) = self.state.transcripts.get_mut(key) else { return false };
        let Some(op) = t.pending_of(item).filter(|p| p.settled()).map(|p| p.op.clone()) else { return false };
        let Some(p) = t.remove_pending(&op, rev) else { return false };
        self.give_back(key, p.draft);
        true
    }

    /// **Dismiss** on a message whose outcome is unknown: the bubble goes; nothing is sent.
    pub fn dismiss_send(&mut self, key: &ThreadKey, item: &ItemId) -> bool {
        let rev = self.state.next_stamp();
        let Some(t) = self.state.transcripts.get_mut(key) else { return false };
        let Some(op) = t.pending_of(item).filter(|p| p.state == crate::sending::SendState::Unknown).map(|p| p.op.clone()) else { return false };
        t.remove_pending(&op, rev).is_some()
    }

    /// **Retry** a message that was not sent: the same request under a new operation id. Only
    /// ever on the user's click, and never for an outcome that is unknown (invariant 10).
    pub fn retry_send(&mut self, key: &ThreadKey, item: &ItemId) -> bool {
        if !self.state.may_act(key) {
            return false;
        }
        let Some(old) = self.state.transcripts.get(key).and_then(|t| t.pending_of(item)).filter(|p| p.can_retry()).cloned() else { return false };
        let op = self.op_id();
        let rev = self.state.next_stamp();
        let mut params = old.params.clone();
        params["opId"] = json!(op);
        if let Some(t) = self.state.transcripts.get_mut(key) {
            t.update_pending(&old.op, rev, |p| {
                p.op = op.clone();
                p.params = params.clone();
                p.state = crate::sending::SendState::Sending;
            });
        }
        let call = Call::TurnStart { key: key.clone(), draft: old.draft, op };
        self.routed(&key.target, &old.method, params, call);
        true
    }

    /// Start a new-thread draft on a target and select it.
    pub fn new_thread(&mut self, target: TargetId, cwd: Option<hird_protocol::TargetPath>) -> u64 {
        self.new_draft(Some(target), cwd)
    }

    /// Open the new-thread composer before the user has picked a project.
    pub fn blank_thread(&mut self) -> u64 {
        self.new_draft(None, None)
    }

    fn new_draft(&mut self, target: Option<TargetId>, cwd: Option<hird_protocol::TargetPath>) -> u64 {
        let id = self.state.new_threads.iter().map(|d| d.id).max().unwrap_or(0) + 1;
        self.state.new_threads.push(NewThreadDraft {
            id,
            target,
            project: None,
            cwd,
            instance: None,
            model: None,
            effort: None,
            mode: None,
            fast: false,
            ultrafast: false,
            fast_note: None,
            plan_mode: false,
            draft: Draft::default(),
            schedule: None,
            peers: Vec::new(),
            surface: None,
        });
        self.state.selection = Selection::NewThread(id);
        id
    }

    /// **Orchestrate these agents**: a new-thread draft whose composer holds a template naming
    /// each selected thread by its address, and which starts with them as its contacts
    /// (`peers`, never workers). The user picks the harness and edits the brief before sending.
    /// When every selected thread is in one project, the draft starts there.
    pub fn orchestrate(&mut self, keys: &[ThreadKey]) -> Option<u64> {
        if keys.is_empty() {
            return None;
        }
        let projects: BTreeSet<Option<String>> = keys.iter().map(|k| self.state.project_of(k).map(|p| p.id.clone())).collect();
        let shared = match projects.into_iter().collect::<Vec<_>>().as_slice() {
            [Some(p)] => Some(p.clone()),
            _ => None,
        };
        let id = self.blank_thread();
        if let Some(p) = shared {
            self.set_draft_project(id, &p);
        }
        let text = crate::orchestrate::template(&self.state, keys);
        if let Some(d) = self.state.new_threads.iter_mut().find(|d| d.id == id) {
            d.peers = keys.iter().map(ThreadKey::address).collect();
            d.draft.text = text;
        }
        self.draft_changed(&DraftRef::New(id));
        Some(id)
    }

    /// Whether this thread advertises native context compaction.
    pub fn offers_compact(&self, key: &ThreadKey) -> bool {
        self.state.transcripts.get(key).and_then(|t| t.effective.as_ref())
            .is_some_and(|effective| effective.capabilities.contains(&hird_protocol::Capability::Compact))
    }

    /// A manual compaction request is waiting for native confirmation.
    pub fn compacting(&self, key: &ThreadKey) -> bool {
        self.pending.values().any(|call| matches!(call, Call::Compact { key: active, .. } if active == key))
    }

    /// Run native compaction without replacing the thread or sending a user message.
    pub fn compact(&mut self, key: &ThreadKey) -> bool {
        if self.compacting(key) || !self.state.may_act(key) {
            return false;
        }
        let unavailable = if !self.offers_compact(key) {
            Some("This thread does not support context compaction.")
        } else if self.state.summary(key).is_some_and(|s| s.hold.is_some()) {
            Some("The thread is stopped and held.")
        } else if crate::queue::running(&self.state, key) {
            Some("Wait for the current turn to finish before compacting context.")
        } else if crate::queue::awaiting_user(&self.state, key) {
            Some("Answer the pending request before compacting context.")
        } else {
            None
        };
        if let Some(message) = unavailable {
            self.error(Some(key.clone()), message);
            return false;
        }
        let command = self.state.drafts.get(key).filter(|draft| crate::compose::is_compact_command(&draft.text))
            .map(|draft| draft.text.clone());
        let params = hird_protocol::ThreadCompactParams { op_id: self.op_id(), thread_id: key.thread.clone() };
        self.routed(&key.target, m::THREAD_COMPACT, json!(params), Call::Compact { key: key.clone(), command });
        true
    }

    /// Resolve the working directory on the target serving this composer.
    pub fn composer_cwd(&self, draft: &DraftRef) -> Option<(TargetId, hird_protocol::TargetPath)> {
        match draft {
            DraftRef::Thread(key) => Some((key.target.clone(), self.state.summary(key)?.cwd.clone())),
            DraftRef::New(id) => {
                let draft = self.state.new_threads.iter().find(|d| d.id == *id)?;
                Some((draft.target.clone()?, draft.cwd.clone()?))
            }
        }
    }

    /// Format a picked path for the provider that will receive the message.
    pub fn composer_file_reference(&self, draft: &DraftRef, path: &str) -> String {
        use hird_protocol::{Capability, ProviderStatus, has_capability};

        let capabilities = match draft {
            DraftRef::Thread(key) => self.state.transcripts.get(key)
                .and_then(|transcript| transcript.effective.as_ref())
                .map(|effective| effective.capabilities.as_slice())
                .or_else(|| self.state.provider_of(key).map(|p| p.capabilities.as_slice())),
            DraftRef::New(id) => (|| {
                let draft = self.state.new_threads.iter().find(|draft| draft.id == *id)?;
                let target = self.state.target(draft.target.as_ref()?)?;
                let provider = match &draft.instance {
                    Some(instance) => target.provider(instance),
                    None => target.providers.iter().find(|p| p.status == ProviderStatus::Ready),
                }?;
                Some(provider.capabilities.as_slice())
            })(),
        };
        let native = capabilities.is_some_and(|caps| has_capability(caps, &Capability::NativeFileMentions));
        if native && !path.contains('"') && !path.chars().any(char::is_control) {
            return format!(r#"@"{path}""#);
        }
        crate::compose::file_reference(path)
    }

    /// Ask the existing target connection for files under this composer's working directory.
    pub fn search_composer_files(&mut self, draft: &DraftRef, query: &str) {
        let Some((target, cwd)) = self.composer_cwd(draft) else { return };
        let params = hird_protocol::FsSearchParams { cwd, query: query.to_owned() };
        if self.composer_files.as_ref().is_some_and(|search| &search.draft == draft
            && search.target == target && search.params == params && search.result.is_none()) {
            return;
        }
        let id = self.state.next_stamp();
        self.composer_files = Some(ComposerFiles { draft: draft.clone(), target: target.clone(), params: params.clone(), result: None, id });
        self.routed(&target, m::FS_SEARCH, json!(params), Call::FsSearch(id));
    }

    /// Only show results for the current draft and its current working directory.
    pub fn composer_files(&self, draft: &DraftRef) -> Option<&ComposerFiles> {
        let search = self.composer_files.as_ref()?;
        let (target, cwd) = self.composer_cwd(draft)?;
        (&search.draft == draft && search.target == target && search.params.cwd == cwd).then_some(search)
    }

    fn finish_composer_search(&mut self, id: u64, result: Result<hird_protocol::FsSearchResult, String>) {
        if let Some(search) = self.composer_files.as_mut().filter(|search| search.id == id) {
            search.result = Some(result);
        }
    }

    /// Where a new-thread draft's Send is, while its outcome is not known.
    pub fn draft_start(&self, draft_id: u64) -> Option<DraftStart> {
        let starting = |call: &Call| matches!(call, Call::ThreadStart { draft } if draft.id == draft_id);
        if self.pending.values().any(starting) || self.unavailable.iter().any(starting) {
            Some(DraftStart::Starting)
        } else {
            self.draft_ops.contains_key(&draft_id).then_some(DraftStart::Unknown)
        }
    }

    /// A message of this thread's composer is on its way (`turn/start`, or a `!command`): the
    /// composer takes no other Send until `hirdd` answers.
    pub fn sending(&self, key: &ThreadKey) -> bool {
        let sending = |call: &Call| matches!(call, Call::TurnStart { key: k, .. } if k == key);
        self.unsent.contains_key(key) || self.pending.values().any(sending) || self.unavailable.iter().any(sending)
    }

    /// Whether the exact harness that will receive the first prompt supports native Plan at start.
    /// Never for a schedule draft: a schedule does not save Plan Mode (P627).
    pub fn draft_plan_supported(&self, draft_id: u64) -> bool {
        self.state.new_threads.iter().find(|d| d.id == draft_id && d.schedule.is_none())
            .and_then(|d| {
                let target = self.state.target(d.target.as_ref()?)?;
                target.providers.iter().find(|p| p.status == hird_protocol::ProviderStatus::Ready
                    && d.instance.as_ref().is_none_or(|id| id == &p.instance))
            })
            .is_some_and(|p| p.capabilities.contains(&hird_protocol::Capability::PlanModeOnStart))
    }

    pub fn draft_plan_blocked(&self, draft_id: u64) -> Option<&'static str> {
        (self.state.new_threads.iter().any(|d| d.id == draft_id && d.plan_mode)
            && !self.draft_plan_supported(draft_id))
            .then_some("The selected harness cannot start in Plan Mode. Turn Plan off or choose a harness that supports it.")
    }

    pub fn toggle_draft_plan(&mut self, draft_id: u64) {
        if self.draft_start(draft_id).is_some() { return; }
        let supported = self.draft_plan_supported(draft_id);
        if let Some(d) = self.state.new_threads.iter_mut().find(|d| d.id == draft_id)
            && (d.plan_mode || supported)
        {
            d.plan_mode = !d.plan_mode;
            self.draft_changed(&DraftRef::New(draft_id));
        }
    }

    /// Send a draft's first message: `thread/start` creates the thread and sends it, as one
    /// operation. One Send is one operation: while it is on its way another does nothing, and
    /// after a lost answer a Send again carries the same operation id ([`DraftStart`]).
    pub fn start_thread(&mut self, draft_id: u64) -> bool {
        self.start_thread_at(draft_id, None)
    }

    /// [`Self::start_thread`] at `now` (seconds): an instance whose account has reached its rate
    /// limit is not started on — the draft falls back to another ready instance, or says why not.
    pub fn start_thread_at(&mut self, draft_id: u64, now: Option<i64>) -> bool {
        if self.state.hub.reconnecting || self.draft_start(draft_id) == Some(DraftStart::Starting) { return false; }
        let Some(draft) = self.state.new_threads.iter().find(|d| d.id == draft_id).cloned() else { return false };
        // A schedule draft's primary action saves the schedule; it starts no thread (P627).
        if draft.schedule.is_some() {
            self.save_schedule(draft_id);
            return false;
        }
        if crate::compose::is_compact_command(&draft.draft.text) {
            self.error(None, "Start the conversation before compacting context.");
            return false;
        }
        let Some(target_id) = draft.target.as_ref() else { return false };
        let Some(target) = self.state.target(target_id) else { return false };
        let limited = |i: &hird_protocol::InstanceId| now.and_then(|now| crate::controls::draft_limited(&self.state, &draft, now)(i));
        let Some(instance) = crate::controls::draft_instance(&target.providers, &draft, &limited) else {
            if let Some(why) = crate::controls::draft_limit_blocked(&target.providers, &draft, &limited) {
                self.error(None, format!("{why}. Choose another provider."));
            }
            return false;
        };
        if let Some(why) = self.draft_plan_blocked(draft_id) {
            self.error(None, why);
            return false;
        }
        let mut chosen = draft.clone();
        chosen.instance = Some(instance.clone());
        let support = crate::attachments::draft_image_support(&self.state, &chosen);
        // Excerpt tokens stand for the code they name, as in a thread's composer (`send`).
        let message = draft.draft.message_text();
        let Some(input) = crate::attachments::input_parts(&message, &draft.draft.attachments, &support, Some(target_id)) else { return false };
        let input = crate::skills::attach(&self.state, crate::skills::for_new_thread(&self.state, &chosen), input, &draft.draft.text);
        let Some(cwd) = draft.cwd.clone() else { return false };
        let op = match self.draft_ops.get(&draft_id) {
            Some(op) => op.clone(),
            None => self.op_id(),
        };
        self.draft_ops.insert(draft_id, op.clone());
        let mut params = json!({ "opId": op, "instance": instance, "cwd": cwd, "input": input });
        // Linked checkouts are resolved from their working directory. The project shortcut
        // on thread/start requires the project's registered folder.
        if let Some(p) = draft.project.as_ref().and_then(|pid| self.state.projects.iter().find(|p| &p.id == pid))
            && cwd.as_str() == p.folder
        {
            params["project"] = json!(p.wire_id);
        }
        if let Some(mdl) = &draft.model {
            params["model"] = json!(mdl);
        }
        if let Some(e) = &draft.effort {
            params["effort"] = json!(e);
        }
        // The user's choice, else the target's or the project's default tier on this instance.
        if let Some(md) = crate::project_defaults::draft_mode(&self.state, &chosen) {
            params["mode"] = json!(md);
        }
        if draft.plan_mode {
            params["planMode"] = json!(true);
        }
        if draft.fast {
            params["fast"] = json!(true);
        }
        if draft.ultrafast {
            params["ultrafast"] = json!(true);
        }
        if !draft.peers.is_empty() {
            params["peers"] = json!(draft.peers);
        }
        if let Some(surface) = &draft.surface {
            params["surface"] = json!(surface);
        }
        let mut sent = draft.clone();
        sent.instance = Some(instance);
        self.routed(target_id, m::THREAD_START, params, Call::ThreadStart { draft: sent });
        true
    }

    /// A `thread/update` patch, applied to the summary at once; the target's `thread/updated`
    /// confirms it.
    fn update_thread(&mut self, key: &ThreadKey, patch: Value, local: impl FnOnce(&mut ThreadSummary)) {
        if let Some(r) = self.state.threads.get_mut(key) {
            local(&mut r.summary);
        }
        let op = self.op_id();
        let mut params = json!({ "opId": op, "threadId": key.thread });
        if let (Some(p), Value::Object(fields)) = (params.as_object_mut(), patch) {
            p.extend(fields);
        }
        self.routed(&key.target, m::THREAD_UPDATE, params,
            Call::TargetAction { target: key.target.clone(), action: "update the thread" });
    }

    /// Change a thread's view preferences: applied at once, and stored by the hub
    /// (`hub/view/set`, see the SEAM on [`hub_names::VIEW_SET`]).
    pub fn set_view(&mut self, key: &ThreadKey, patch: crate::state::ViewPatch) {
        let params = self.view_entry(key, &patch);
        self.request(hub_names::VIEW_SET, params, Call::Ignore);
    }

    /// Change several threads' view preferences in one `hub/view/setMany` (D138): applied at
    /// once, stored by the hub as one change.
    pub fn set_view_many(&mut self, changes: &[(ThreadKey, crate::state::ViewPatch)]) {
        if changes.is_empty() {
            return;
        }
        let entries: Vec<Value> = changes.iter().map(|(k, p)| self.view_entry(k, p)).collect();
        self.request(hub_names::VIEW_SET_MANY, json!({ "entries": entries }), Call::Ignore);
    }

    /// Apply a patch locally; the wire entry for it.
    fn view_entry(&mut self, key: &ThreadKey, patch: &crate::state::ViewPatch) -> Value {
        let settled = patch.settled.or_else(|| (patch.unseen == Some(false)
            && self.state.should_settle_resource(key)).then_some(true));
        self.view_revision = None;
        let v = self.state.view.entry(key.clone()).or_default();
        let mut params = json!({ "target": key.target, "threadId": key.thread });
        if let Some(p) = patch.pinned {
            v.pinned = p;
            params["pinned"] = json!(p);
        }
        if let Some(settled) = settled {
            v.settled = settled;
            params["settled"] = json!(settled);
        }
        if let Some(m) = patch.muted {
            v.muted = m;
            params["muted"] = json!(m);
        }
        if let Some(u) = patch.muted_until {
            v.muted_until = u;
            params["mutedUntil"] = match u {
                Some(t) => json!(crate::time::format_rfc3339(t)),
                None => Value::Null,
            };
        }
        if let Some(d) = patch.dismissed {
            v.dismissed = d;
            params["dismissed"] = json!(d);
        }
        if let Some(u) = patch.unseen {
            v.unseen = u;
            params["unseen"] = json!(u);
        }
        params
    }

    /// Turn "Tell me when it finishes" on (`Some`) or off (P629): applied at once, kept by the
    /// hub with the thread's other view preferences.
    pub fn set_finish_notice(&mut self, key: &ThreadKey, notice: Option<attach::FinishNotice>) {
        if !self.state.hub.finish_notice {
            return;
        }
        self.view_revision = None;
        self.state.view.entry(key.clone()).or_default().finish_notice = notice.clone();
        self.request(hub_names::VIEW_SET, json!({ "target": key.target, "threadId": key.thread, "finishNotice": notice }), Call::Ignore);
    }

    /// Settle or unsettle without changing the underlying pin or mute.
    pub fn set_settled(&mut self, key: &ThreadKey, settled: bool) {
        self.set_view(key, crate::state::ViewPatch { settled: Some(settled), ..Default::default() });
    }

    /// Mute (with no end, or until a moment) or unmute a thread.
    pub fn set_muted(&mut self, key: &ThreadKey, muted: bool) {
        self.set_view(key, crate::state::ViewPatch { muted: Some(muted), muted_until: Some(None), ..Default::default() });
    }

    /// Mute until a moment (seconds since the epoch); `None` for no end.
    pub fn mute_until(&mut self, key: &ThreadKey, until: Option<i64>) {
        self.set_view(key, crate::state::ViewPatch { muted: Some(true), muted_until: Some(until), ..Default::default() });
    }

    /// Keep the selected orphans in the ordinary list, or return them to review.
    /// Wait for the committed view update before changing their placement.
    pub fn keep_orphans(&mut self, keys: &[ThreadKey], keep: bool) {
        if !self.state.hub.thread_family_delete || keys.is_empty() { return; }
        let entries: Vec<_> = keys.iter().map(|key|
            json!({ "target": key.target, "threadId": key.thread, "keptAsThread": keep })).collect();
        self.request(hub_names::VIEW_SET_MANY, json!({ "entries": entries }), Call::KeepOrphans);
    }

    /// Request a read-only family review from the current coordinating hub.
    pub fn review_family_archive(&mut self, key: &ThreadKey, action: hird_protocol::ThreadFamilyAction) -> bool {
        if !self.state.hub.thread_family_retention
            || action == hird_protocol::ThreadFamilyAction::Delete && !self.state.hub.thread_family_delete { return false }
        let Some(summary) = self.state.summary(key) else { return false };
        let selection = hird_protocol::ThreadFamilyForecastParams { root: key.address(), action };
        let request_id = self.next_id;
        self.family_archive_review = Some(crate::family_archive::FamilyArchiveReview {
            request_id, selection: selection.clone(), root_title: summary.title.clone(), bulk: false, result: None,
        });
        let params = serde_json::to_value(&selection).unwrap_or_default();
        self.request(attach::names::THREAD_FAMILY_FORECAST, params, Call::FamilyArchiveReview(request_id));
        true
    }

    /// Review a bulk archive as one guarded operation.
    pub fn review_bulk_family_archive(&mut self, keys: &[ThreadKey]) {
        self.review_bulk_family(keys, hird_protocol::ThreadFamilyAction::Archive);
    }

    pub fn review_bulk_family(&mut self, keys: &[ThreadKey], action: hird_protocol::ThreadFamilyAction) {
        let roots: BTreeSet<_> = keys.iter().map(ThreadKey::address).collect();
        let Some(root) = roots.first().cloned() else { return };
        let selection = hird_protocol::ThreadFamilyForecastParams { root, action: action.clone() };
        let available = self.state.hub.thread_family_retention
            && (action != hird_protocol::ThreadFamilyAction::Delete || self.state.hub.thread_family_delete);
        let request_id = self.next_id;
        self.family_archive_review = Some(crate::family_archive::FamilyArchiveReview {
            request_id, selection, root_title: String::new(), bulk: true,
            result: (!available).then(|| Err("Update the hub to review multiple conversations together.".into())),
        });
        if !available { return; }
        let params = if action == hird_protocol::ThreadFamilyAction::Archive { json!({ "roots": roots }) }
            else { json!({ "roots": roots, "action": action }) };
        self.request(attach::names::THREAD_FAMILY_BULK_FORECAST, params, Call::FamilyArchiveReview(request_id));
    }

    /// Accept only the plan whose exact scope was displayed and approved.
    pub fn confirm_family_archive(&mut self) {
        let Some(review) = self.family_archive_review.as_ref() else { return };
        let Some(Ok(forecast)) = review.result.as_ref() else { return };
        if !review.bulk && forecast.legacy_write == Some(true) && forecast.blockers.is_empty() {
            let Some(target) = review.selection.root.target() else { return };
            let Some(thread) = review.selection.root.thread() else { return };
            let action = review.selection.action.clone();
            self.family_archive_review = None;
            let key = ThreadKey::new(target, thread);
            match action {
                hird_protocol::ThreadFamilyAction::Delete => self.delete(&key, true),
                hird_protocol::ThreadFamilyAction::Archive => self.archive(&key),
                _ => self.unarchive(&key),
            }
            return;
        }
        let Some(digest) = forecast.digest.clone() else { return };
        let members = forecast.members.clone();
        let cleanup_id = self.op_id().to_string();
        let params = attach::HubThreadFamilyApplyParams { op_id: self.op_id(), cleanup_id: cleanup_id.clone(), plan_digest: digest };
        self.family_archive_review = None;
        self.family_archive_report = Some(crate::family_archive::FamilyArchiveReport {
            cleanup_id: cleanup_id.clone(), members, result: None, error: None,
        });
        self.request(attach::names::THREAD_FAMILY_APPLY, serde_json::to_value(params).unwrap_or_default(), Call::FamilyArchiveStatus(cleanup_id));
    }

    /// Read an operation's current status. This never submits a mutation again.
    pub fn check_family_archive(&mut self, cleanup_id: String) {
        self.request(attach::names::HOUSEKEEPING_STATUS, json!({ "cleanupId": cleanup_id }), Call::FamilyArchiveStatus(cleanup_id));
    }

    pub fn close_family_archive_report(&mut self) {
        if let Some(report) = self.family_archive_report.take() {
            self.dismissed_family_archive = Some(report.cleanup_id);
        }
    }

    fn finish_family_archive_status(&mut self, cleanup_id: &str, result: Value) {
        if let Ok(result) = serde_json::from_value::<hird_protocol::HousekeepingStatusResult>(result) {
            self.apply_family_archive_status(cleanup_id, result);
        }
    }

    fn apply_family_archive_status(&mut self, cleanup_id: &str, result: hird_protocol::HousekeepingStatusResult) {
        if let Some(report) = self.family_archive_report.as_mut().filter(|r| r.cleanup_id == cleanup_id) {
            if report.result.as_ref().is_some_and(|old| matches!(old.status,
                hird_protocol::ThreadFamilyStatus::Complete | hird_protocol::ThreadFamilyStatus::Stopped))
                && result.status == hird_protocol::ThreadFamilyStatus::Running
            {
                return;
            }
            report.result = Some(result);
            report.error = None;
        }
    }

    /// Archive a thread (`thread/archive`, under `threadArchive`). An archived thread is
    /// listed only under Archived, so archiving also clears its pin and its mute (D93);
    /// unarchiving does not restore them.
    pub fn archive(&mut self, key: &ThreadKey) {
        let op = self.op_id();
        let params = json!({ "opId": op, "threadId": key.thread });
        self.routed(&key.target, m::THREAD_ARCHIVE, params, Call::Archive { key: key.clone(), archived: true });
    }

    /// Mute several threads (until a moment, or with no end) in one `hub/view/setMany` (D138).
    pub fn mute_many(&mut self, keys: &[ThreadKey], until: Option<i64>) {
        let patch = crate::state::ViewPatch { muted: Some(true), muted_until: Some(until), ..Default::default() };
        let changes: Vec<_> = keys.iter().map(|k| (k.clone(), patch)).collect();
        self.set_view_many(&changes);
    }

    /// Unmute several threads in one `hub/view/setMany` (D138).
    pub fn unmute_many(&mut self, keys: &[ThreadKey]) {
        let patch = crate::state::ViewPatch { muted: Some(false), muted_until: Some(None), ..Default::default() };
        let changes: Vec<_> = keys.iter().map(|k| (k.clone(), patch)).collect();
        self.set_view_many(&changes);
    }

    /// Archive several threads (D138): one `thread/archive` per thread, each with its own
    /// operation id and routed to its own target. Nothing is re-sent: once every answer is in,
    /// the pins and mutes of those archived go in one `hub/view/setMany`, and anything that
    /// failed or whose outcome is unknown is reported once ([`Client::bulk_report`]).
    pub fn archive_many(&mut self, keys: &[ThreadKey]) {
        if keys.is_empty() {
            return;
        }
        self.next_batch += 1;
        let batch = self.next_batch;
        self.batches.insert(batch, ArchiveBatch { outcomes: keys.iter().map(|k| (k.clone(), None)).collect() });
        self.bulk_report = None;
        for key in keys {
            let op = self.op_id();
            let params = json!({ "opId": op, "threadId": key.thread });
            self.routed(&key.target, m::THREAD_ARCHIVE, params, Call::BulkArchive { batch, key: key.clone() });
        }
    }

    /// One answer of a bulk Archive; the last one finishes it.
    fn archived_one(&mut self, batch: u64, key: &ThreadKey, outcome: crate::bulk::Outcome) {
        let Some(b) = self.batches.get_mut(&batch) else { return };
        let archived = matches!(outcome, crate::bulk::Outcome::Ok);
        if let Some(slot) = b.outcomes.iter_mut().find(|(k, o)| k == key && o.is_none()) {
            slot.1 = Some(outcome);
        }
        if archived && let Some(r) = self.state.threads.get_mut(key) {
            r.summary.archived = true;
        }
        if b.outcomes.iter().any(|(_, o)| o.is_none()) {
            return;
        }
        let Some(b) = self.batches.remove(&batch) else { return };
        let off = crate::state::ViewPatch { pinned: Some(false), muted: Some(false), muted_until: Some(None), ..Default::default() };
        let clear: Vec<_> = b
            .outcomes
            .iter()
            .filter(|(k, o)| *o == Some(crate::bulk::Outcome::Ok) && self.state.view.get(k).is_some_and(|v| v.pinned || v.muted))
            .map(|(k, _)| (k.clone(), off))
            .collect();
        self.set_view_many(&clear);
        let titled: Vec<(String, crate::bulk::Outcome)> = b
            .outcomes
            .into_iter()
            .map(|(k, o)| (self.state.summary(&k).map_or_else(|| k.thread.to_string(), |s| s.title.clone()), o.unwrap_or(crate::bulk::Outcome::Uncertain)))
            .collect();
        self.bulk_report = crate::bulk::archive_report(&titled);
    }

    /// Bulk Archives still waiting for an answer.
    pub fn archives_in_flight(&self) -> usize {
        self.batches.len()
    }

    /// Move threads (D144): one `thread/move` per thread, each with its own operation id,
    /// never re-sent. Each row moves at once (the target's answer replaces it; a refusal puts
    /// it back), and anything refused or uncertain is reported once in the bar under the list.
    /// `None` for a destination forgets the placement (Undo of a thread that had none).
    /// `notice`: the bar's "Moved … · Undo" for a move that needed no confirmation.
    pub fn move_threads(&mut self, moves: &[(ThreadKey, Option<crate::moving::Destination>)], notice: Option<crate::moving::MoveNotice>) {
        // A thread no longer listed (removed since, then Undo) has nothing to move: a slot
        // for it would never be answered and the batch never reported.
        let moves: Vec<_> = moves.iter().filter(|(key, _)| self.state.summary(key).is_some()).cloned().collect();
        if moves.is_empty() {
            return;
        }
        self.next_batch += 1;
        let batch = self.next_batch;
        self.moves.insert(batch, moves.iter().map(|(k, _)| (k.clone(), None)).collect());
        self.bulk_report = None;
        self.move_notice = notice;
        for (key, dest) in &moves {
            let Some(before) = self.state.summary(key).cloned() else { continue };
            let op = self.op_id();
            let mut params = json!({ "opId": op, "threadId": key.thread });
            if let Some(d) = dest {
                params["project"] = json!(d.project);
                if let Some(w) = &d.worktree {
                    params["worktree"] = json!(w);
                }
            }
            self.routed(&key.target, m::THREAD_MOVE, params, Call::Move { batch, key: key.clone(), before: Box::new(before) });
            self.place(key, dest.as_ref());
        }
    }

    /// The row moves at once: its project (and checkout) as the target will report them.
    fn place(&mut self, key: &ThreadKey, dest: Option<&crate::moving::Destination>) {
        let project = dest.and_then(|d| self.state.projects.iter().find(|p| p.target == key.target && p.wire_id == d.project).cloned());
        let Some(r) = self.state.threads.get_mut(key) else { return };
        match (dest, project) {
            (Some(d), Some(p)) => {
                r.summary.project = Some(hird_protocol::ProjectRef {
                    path: hird_protocol::TargetPath::new(p.folder.clone()),
                    display_name: p.name.clone(),
                    cross_target_key: None,
                    kind: Some(hird_protocol::ProjectKind::User),
                    id: Some(hird_protocol::ProjectId::new(p.wire_id.clone())),
                    repo: None,
                });
                let root = d.worktree.clone().or_else(|| p.repo.as_ref().map(|x| x.root.clone()));
                let name = root.as_ref().and_then(|w| {
                    crate::moving::worktrees(&self.state, &p).into_iter().find(|c| &c.root == w).map(|c| c.label)
                });
                let r = self.state.threads.get_mut(key).expect("listed");
                r.summary.placement = Some(hird_protocol::ThreadPlacement {
                    project: hird_protocol::ProjectId::new(p.wire_id),
                    worktree: root.map(hird_protocol::TargetPath::new),
                    worktree_name: name,
                });
            }
            // Forgotten: the folder decides again (the target says which project).
            _ => r.summary.placement = None,
        }
    }

    /// One answer of a move; the last one of its batch reports what did not succeed.
    fn moved_one(&mut self, batch: u64, key: &ThreadKey, outcome: crate::bulk::Outcome) {
        let Some(b) = self.moves.get_mut(&batch) else { return };
        if let Some(slot) = b.iter_mut().find(|(k, o)| k == key && o.is_none()) {
            slot.1 = Some(outcome);
        }
        if b.iter().any(|(_, o)| o.is_none()) {
            return;
        }
        let Some(b) = self.moves.remove(&batch) else { return };
        let titled: Vec<(String, crate::bulk::Outcome)> = b
            .into_iter()
            .map(|(k, o)| (self.state.summary(&k).map_or_else(|| k.thread.to_string(), |s| s.title.clone()), o.unwrap_or(crate::bulk::Outcome::Uncertain)))
            .collect();
        if let Some(r) = crate::bulk::report("moved", &titled) {
            // Something did not move: Undo would not undo what the user sees.
            self.move_notice = None;
            self.bulk_report = Some(r);
        }
    }

    /// Undo the last move (the bar's Undo): each thread back where it was.
    pub fn undo_move(&mut self) {
        let Some(n) = self.move_notice.take() else { return };
        self.move_threads(&n.undo, None);
    }

    /// Unarchive a thread (`thread/unarchive`).
    pub fn unarchive(&mut self, key: &ThreadKey) {
        let op = self.op_id();
        let params = json!({ "opId": op, "threadId": key.thread });
        self.routed(&key.target, hub_names::THREAD_UNARCHIVE, params, Call::Archive { key: key.clone(), archived: false });
    }

    /// Rename a thread (`thread/rename`, under `threadRename`).
    pub fn rename(&mut self, key: &ThreadKey, title: &str) {
        let op = self.op_id();
        let params = json!({ "opId": op, "threadId": key.thread, "title": title });
        self.routed(&key.target, m::THREAD_RENAME, params,
            Call::TargetAction { target: key.target.clone(), action: "rename the thread" });
    }

    /// Pin or unpin a thread (a view preference kept by the hub).
    pub fn set_pinned(&mut self, key: &ThreadKey, pinned: bool) {
        self.set_view(key, crate::state::ViewPatch { pinned: Some(pinned), ..Default::default() });
    }

    /// Add a tag to the hub's one list, or change one (`hub/tags/put`). `id` is `None` for a new
    /// tag; its id is made here. The list arrives back as `hub/tags/changed`; the tag is shown
    /// at once.
    pub fn put_tag(&mut self, id: Option<&str>, name: &str, color: &str, description: &str) -> String {
        let id = match id {
            Some(id) => id.to_owned(),
            None => {
                let op = self.op_id();
                crate::tags::new_id(op.as_str())
            }
        };
        let tag = crate::tags::Tag {
            id: id.clone(),
            name: name.trim().to_owned(),
            color: color.trim().to_ascii_lowercase(),
            description: description.trim().to_owned(),
        };
        let what = match self.state.tags.iter_mut().find(|t| t.id == id) {
            Some(t) => {
                *t = tag.clone();
                "save the tag"
            }
            None => {
                self.state.tags.push(tag.clone());
                "add the tag"
            }
        };
        self.request(hub_names::TAGS_PUT, json!({ "tag": tag }), Call::TagChange(what));
        id
    }

    /// Delete a tag (`hub/tags/delete`): every thread loses it.
    pub fn delete_tag(&mut self, id: &str) {
        self.state.tags.retain(|t| t.id != id);
        let keys: Vec<ThreadKey> = self.state.view.iter().filter(|(_, v)| v.tags.iter().any(|t| t == id)).map(|(k, _)| k.clone()).collect();
        for k in keys {
            if let Some(v) = self.state.view.get_mut(&k) {
                v.tags.retain(|t| t != id);
            }
        }
        self.request(hub_names::TAGS_DELETE, json!({ "id": id }), Call::TagChange("delete the tag"));
    }

    /// Set a thread's tags, all of them (`hub/view/set` with `tags`).
    pub fn set_thread_tags(&mut self, key: &ThreadKey, tags: Vec<String>) {
        self.view_revision = None;
        let params = json!({ "target": key.target, "threadId": key.thread, "tags": &tags });
        self.state.view.entry(key.clone()).or_default().tags = tags;
        self.request(hub_names::VIEW_SET, params, Call::TagChange("tag the thread"));
    }

    /// Hide (or show again) a discovered thread in the window only.
    pub fn set_dismissed(&mut self, key: &ThreadKey, dismissed: bool) {
        self.set_view(key, crate::state::ViewPatch { dismissed: Some(dismissed), ..Default::default() });
    }

    /// Create a project from a folder on a target (`project/create`). Once created, the draft
    /// `for_draft` (if any) is put in it.
    pub fn create_project(&mut self, target: &TargetId, folder: &str, name: &str, for_draft: Option<u64>) {
        let op = self.op_id();
        let params = json!({ "opId": op, "folder": folder, "name": name });
        self.routed(target, m::PROJECT_CREATE, params, Call::ProjectCreate { target: target.clone(), for_draft });
    }

    /// Clone a repository into `parent/folder_name` on a target and make it a project
    /// (`project/clone`, under `projectClone`). `op` is the caller's, so it can follow the clone
    /// in [`AppState::project_clones`] and, after an unknown outcome, ask again with the same
    /// operation id — the target then answers with what happened instead of cloning twice.
    #[allow(clippy::too_many_arguments, reason = "the clone's details, as the dialog holds them")]
    pub fn clone_project(&mut self, target: &TargetId, op: &OpId, url: &str, parent: &str, folder_name: &str, name: &str, for_draft: Option<u64>) {
        let params = json!({ "opId": op, "url": url, "parent": parent, "folderName": folder_name, "name": name });
        self.state.project_clones.insert(op.clone(), crate::state::CloneStatus::Running);
        self.routed(target, m::PROJECT_CLONE, params, Call::ProjectClone { target: target.clone(), for_draft, op: op.clone() });
    }

    /// Sets (or, with an empty `folder`, clears) a target's projects folder (cross-machine-projects,
    /// Settings → Targets). The answer, and `target/projectsFolderChanged`, update
    /// [`AppState::projects_folders`]; a refusal is a notice.
    pub fn set_projects_folder(&mut self, target: &TargetId, folder: &str) {
        let op = self.op_id();
        let folder = folder.trim();
        let params = if folder.is_empty() { json!({ "opId": op }) } else { json!({ "opId": op, "folder": folder }) };
        self.routed(target, m::TARGET_SET_PROJECTS_FOLDER, params, Call::ProjectsFolder { target: target.clone(), set: true });
    }

    /// **Cancel** on a `meshClone` item: asks the thread's target to stop that clone.
    pub fn cancel_mesh_clone(&mut self, key: &ThreadKey, clone_id: &str) {
        let op = self.op_id();
        let params = json!({ "opId": op, "threadId": key.thread, "cloneId": clone_id });
        self.routed(&key.target, m::MESH_CLONE_CANCEL, params, Call::MeshCloneCancel);
    }

    /// **Clone onto ‹machine›…** (cross-machine-projects, for the new-thread draft): clones the
    /// repository at `url` into `target`'s projects folder as `folder_name` and makes it the
    /// project `name` there — a user action, with no agents' permission. It uses the target's own
    /// sign-in (`project/clone`); follow it with `op` in [`AppState::project_clones`]. Refused,
    /// with the reason, when the target has no projects folder (ask for one, and save it with
    /// [`Self::set_projects_folder`], first) or cannot clone.
    #[allow(clippy::too_many_arguments, reason = "the clone's details")]
    pub fn clone_onto_machine(&mut self, target: &TargetId, op: &OpId, url: &str, folder_name: &str, name: &str, for_draft: Option<u64>) -> Result<(), String> {
        let daemon = self.state.target(target).and_then(|t| t.entry.state.daemon.as_ref());
        if !daemon.is_some_and(|d| d.project_clone) {
            return Err(format!("{} cannot clone repositories; update its hirdd.", self.state.target_name(target)));
        }
        let Some(Some(parent)) = self.state.projects_folders.get(target).cloned() else {
            return Err(format!("{} has no projects folder yet.", self.state.target_name(target)));
        };
        self.clone_project(target, op, url, &parent, folder_name, name, for_draft);
        Ok(())
    }

    /// Clears the clones nobody follows any more: a dialog closed while its clone ran says how
    /// it ended as a notice (the project itself appears in the sidebar). True when `followed`
    /// (the open dialog's clone) is done; it is then cleared too.
    pub fn settle_project_clones(&mut self, followed: Option<&OpId>) -> bool {
        use crate::state::CloneStatus;
        if let Some(CloneStatus::Failed { shown, .. }) = followed.and_then(|op| self.state.project_clones.get_mut(op)) {
            *shown = true;
        }
        let ended: Vec<OpId> = self.state.project_clones.iter()
            .filter(|(op, status)| **status != CloneStatus::Running && (Some(*op) != followed || **status == CloneStatus::Done))
            .map(|(op, _)| op.clone())
            .collect();
        let mut done = false;
        for op in ended {
            match self.state.project_clones.remove(&op) {
                Some(CloneStatus::Done) => done |= Some(&op) == followed,
                Some(CloneStatus::Failed { message, shown: false, .. }) => self.error(None, format!("The repository was not cloned: {message}")),
                _ => {}
            }
        }
        done
    }

    pub fn project_icons_list(&mut self) {
        self.request(attach::names::PROJECT_ICON_LIST, json!({}), Call::ProjectIconList);
    }

    pub fn project_icon_request(&mut self, method: &str, params: &impl serde::Serialize) -> RpcId {
        let params=json!(params);
        let id=RpcId::Number(self.next_id);
        let call=if method==attach::names::PROJECT_ICON_STATUS {
            serde_json::from_value::<attach::HubProjectIconStatusParams>(params.clone()).ok()
                .map(|p|Call::ProjectIconStatus(id.clone(),p.op_id))
                .unwrap_or_else(||Call::ProjectIcon(id))
        } else {Call::ProjectIcon(id)};
        self.request(method,params,call)
    }

    pub fn project_registration_request(&mut self, target: &TargetId, method: &str, params: &impl serde::Serialize) -> RpcId {
        let id = RpcId::Number(self.next_id);
        self.routed(target, method, json!(params), Call::ProjectIcon(id.clone()));
        id
    }

    pub fn take_project_icon_response(&mut self, id: RpcId) -> Option<Result<Value, String>> {
        let index = self.project_icon_replies.iter().position(|(candidate, _)| *candidate == id)?;
        Some(self.project_icon_replies.swap_remove(index).1)
    }

    pub fn change_project_folder(&mut self, project_id: &str, folder: &str) {
        let Some(p) = self.state.projects.iter().find(|p| p.id == project_id).cloned() else { return };
        let op = self.op_id();
        self.routed(&p.target, m::PROJECT_CHANGE_FOLDER, json!({ "opId": op, "projectId": p.wire_id, "folder": folder }),
            Call::TargetAction { target: p.target.clone(), action: "change project folder" });
    }

    /// Rename a project (`project/rename`); `project/updated` brings the new list.
    pub fn rename_project(&mut self, project_id: &str, name: &str) {
        let Some(p) = self.state.projects.iter().find(|p| p.id == project_id).cloned() else { return };
        let op = self.op_id();
        let params = json!({ "opId": op, "projectId": p.wire_id, "name": name });
        self.routed(&p.target, m::PROJECT_RENAME, params,
            Call::TargetAction { target: p.target.clone(), action: "rename the project" });
    }

    /// Set the permission tier a project's new threads start in (`project/setDefaultTier`, P628);
    /// `project/updated` brings the new state. Only for a project whose `hirdd` says it can, and
    /// never Full access (the wire type has no such value). Returns the request id so a plate
    /// can keep its draft and show a failure.
    pub fn set_project_default_tier(&mut self, project_id: &str, tier: hird_protocol::ProjectDefaultTier) -> Option<RpcId> {
        let p = self.state.projects.iter().find(|p| p.id == project_id && p.default_tier.is_some()).cloned()?;
        let params = hird_protocol::ProjectSetDefaultTierParams {
            op_id: self.op_id(),
            project_id: p.wire_id.as_str().into(),
            tier,
        };
        Some(self.project_registration_request(&p.target, m::PROJECT_SET_DEFAULT_TIER, &params))
    }

    /// Turn thread discovery off or back on for a project (`project/setDiscovery`, P428);
    /// `project/updated` brings the new state. Only for a project whose `hirdd` says it can.
    pub fn set_project_discovery(&mut self, project_id: &str, enabled: bool) {
        let Some(p) = self.state.projects.iter().find(|p| p.id == project_id && p.discovery.is_some()).cloned() else { return };
        let op = self.op_id();
        let params = json!({ "opId": op, "projectId": p.wire_id, "enabled": enabled });
        self.routed(&p.target, m::PROJECT_SET_DISCOVERY, params, Call::ProjectDiscovery { name: p.name, enabled });
    }

    /// Delete a project (`project/delete`); its threads become temporary projects again.
    pub fn delete_project(&mut self, project_id: &str) {
        let Some(p) = self.state.projects.iter().find(|p| p.id == project_id).cloned() else { return };
        let op = self.op_id();
        self.routed(&p.target, m::PROJECT_DELETE, json!({ "opId": op, "projectId": p.wire_id }),
            Call::TargetAction { target: p.target.clone(), action: "delete the project" });
    }

    /// Fetch a first or next older page. This is an idempotent read, without an operation id.
    /// Any retry is explicit and uses the last cursor that was successfully applied.
    pub fn fetch_sidebar_older(&mut self, scope: OlderScope) {
        if crate::sidebar_discovery::older_unsupported(&self.state, &scope) {
            return;
        }
        let unavailable = older_unavailable(&self.state, &scope);
        let page = self.state.sidebar_older.entry(scope.clone()).or_default();
        if !page.can_fetch() {
            return;
        }
        if let Some(reason) = unavailable {
            page.error = Some(OlderError { reason: reason.into(), retryable: true });
            return;
        }
        page.error = None;
        page.loading = true;
        let params = hird_protocol::ThreadOlderParams {
            folder: Some(scope.folder.clone().into()),
            cursor: page.cursor.clone(),
            ..Default::default()
        };
        let target = scope.target.clone();
        self.routed(&target, m::THREAD_OLDER, json!(params), Call::SidebarOlder(scope));
    }

    /// Bring a result into the normal open/pin lifecycle only when the user takes it.
    pub fn admit_sidebar_older(&mut self, scope: &OlderScope, key: &ThreadKey) -> bool {
        if key.target != scope.target {
            return false;
        }
        if self.state.summary(key).is_some() {
            return true;
        }
        let Some(summary) = self.state.sidebar_older.get(scope)
            .and_then(|page| page.rows.iter().find(|row| row.id == key.thread)).cloned()
        else {
            return false;
        };
        self.state.upsert_summary(&scope.target, summary);
        true
    }

    /// Search threads through the hub (`hub/threads/find`: by id or fuzzy title, paged), when
    /// attached to a real hub. An empty query clears the results.
    pub fn find(&mut self, query: &str) {
        let q = query.trim().to_owned();
        // Called on every frame: a write only when it changes something (`Tracked`).
        if q.is_empty() {
            if self.state.find.is_some() {
                self.state.find = None;
            }
            return;
        }
        if self.state.find.as_ref().is_some_and(|f| f.query == q) {
            return;
        }
        self.state.find = Some(crate::state::FindState { query: q.clone(), loading: true, ..Default::default() });
        self.request(hub_names::THREADS_FIND, json!({ "query": q }), Call::Find { query: q });
    }

    /// The next page of the current search.
    pub fn find_more(&mut self) {
        let Some(f) = self.state.find.as_mut() else { return };
        let Some(cursor) = f.cursor.take() else { return };
        f.loading = true;
        let q = f.query.clone();
        self.request(hub_names::THREADS_FIND, json!({ "query": q, "cursor": cursor }), Call::Find { query: q });
    }

    fn on_find(&mut self, query: &str, result: &Value) {
        let Ok(page) = serde_json::from_value::<FindPage>(result.clone()) else { return };
        let mut keys = Vec::new();
        for h in page.results {
            let key = ThreadKey::new(h.target.clone(), h.thread.id.clone());
            // A match may be a thread this window has not indexed yet (another target's cache).
            if !self.state.threads.contains_key(&key) {
                self.state.upsert_summary(&h.target, h.thread);
            }
            keys.push(key);
        }
        let Some(f) = self.state.find.as_mut().filter(|f| f.query == query) else { return };
        f.results.extend(keys);
        f.total = page.total;
        f.cursor = page.cursor;
        f.loading = false;
    }

    /// Choose a draft's project, defaulting to the project's own checkout.
    pub fn set_draft_project(&mut self, draft: u64, project_id: &str) {
        let Some(p) = self.state.projects.iter().find(|p| p.id == project_id).cloned() else { return };
        let mut retarget = false;
        if let Some(d) = self.state.new_threads.iter_mut().find(|d| d.id == draft) {
            if d.target.as_ref() != Some(&p.target) {
                d.instance = None;
                d.model = None;
                d.effort = None;
                d.mode = None;
                // Fast mode was checked against the old machine's model: off until chosen again.
                d.fast = false;
                d.fast_note = None;
                d.ultrafast = false;
                retarget = true;
            }
            d.target = Some(p.target.clone());
            d.cwd = Some(p.folder.clone().into());
            d.project = Some(p.id.clone());
        }
        // The worktree selector lists what is on disk now (P609).
        self.list_worktrees(&p.id);
        // An upload id is only meaningful on the target that issued it: the attachments follow.
        if retarget {
            self.retarget_uploads(&DraftRef::New(draft));
        }
        self.dirty.insert(DraftRef::New(draft));
    }

    /// Move a draft to its project's registration on `target` (cross-machine-projects). What
    /// depends on the machine is read there again: its checkouts, its models, modes and effort.
    /// The same instance and model are kept when that machine has them; otherwise its default.
    pub fn set_draft_machine(&mut self, draft: u64, target: &TargetId) {
        let Some(d) = self.state.new_threads.iter().find(|d| d.id == draft) else { return };
        if d.target.as_ref() == Some(target) {
            return;
        }
        let Some(p) = d.project.as_deref().and_then(|id| self.state.project(id)) else { return };
        let Some(registration) = self.state.registration_on(p, target).map(|r| r.id.clone()) else { return };
        let kept = d.instance.clone().zip(d.model.clone());
        self.set_draft_project(draft, &registration);
        let Some((instance, model)) = kept else { return };
        let has = self.state.target(target).and_then(|t| t.provider(&instance)).is_some_and(|p| p.models.iter().any(|m| m.id == model));
        if has {
            self.set_draft_model(draft, instance, model);
        }
    }

    /// Choose a known checkout, keeping the project's relative folder within it.
    pub fn set_draft_worktree(&mut self, draft: u64, root: &str) {
        let Some(index) = self.state.new_threads.iter().position(|d| d.id == draft) else { return };
        let d = &self.state.new_threads[index];
        let Some(p) = self.state.projects.iter().find(|p| Some(&p.id) == d.project.as_ref()) else { return };
        let Some(worktree) = crate::moving::worktrees(&self.state, p).into_iter().find(|w| w.root == root) else { return };
        self.state.new_threads[index].cwd = Some(worktree.folder.into());
        self.draft_changed(&DraftRef::New(draft));
    }

    /// Ask a project's `hirdd` for its checkouts (`worktree/list`, P609), when it can answer
    /// and nothing is asked already. Read-only, so asking again is harmless.
    pub fn list_worktrees(&mut self, project_id: &str) {
        let Some(p) = self.state.projects.iter().find(|p| p.id == project_id) else { return };
        if !crate::worktrees::supported(&self.state, &p.target)
            || self.pending.values().any(|c| matches!(c, Call::WorktreeList(id) if id == project_id))
        {
            return;
        }
        let (target, wire) = (p.target.clone(), p.wire_id.clone());
        self.routed(&target, m::WORKTREE_LIST, json!({ "projectId": wire }), Call::WorktreeList(project_id.to_owned()));
    }

    /// [`Self::list_worktrees`] once per project: for a view that shows a project's checkouts.
    pub fn want_worktrees(&mut self, project_id: &str) {
        if !self.state.worktrees.contains_key(project_id) {
            self.list_worktrees(project_id);
        }
    }

    /// Open the New worktree dialog for a draft's project (P609).
    pub fn open_new_worktree(&mut self, draft: u64) {
        let Some(d) = self.state.new_threads.iter().find(|d| d.id == draft) else { return };
        let Some(project) = d.project.clone() else { return };
        let Some(p) = self.state.projects.iter().find(|p| p.id == project) else { return };
        if !crate::worktrees::supported(&self.state, &p.target) {
            return;
        }
        let with_base = crate::worktrees::base_supported(&self.state, &p.target);
        let (target, wire) = (p.target.clone(), p.wire_id.clone());
        self.state.new_worktree = Some(crate::worktrees::NewWorktree::new(draft, project.clone(), with_base));
        if with_base {
            // Read afresh on every opening: branches come and go between two worktrees.
            self.routed(&target, m::WORKTREE_BRANCHES, json!({ "projectId": wire }), Call::WorktreeBranches { draft, project });
        }
    }

    /// Create the dialog's worktree (`worktree/create`, with a fresh operation id). Once the
    /// target answers, the draft starts in it; an error stays in the dialog, in words.
    pub fn create_worktree(&mut self) {
        let state = &mut *self.state;
        let Some(d) = state.new_worktree.as_mut() else { return };
        if d.blocked().is_some() {
            return;
        }
        let Some(p) = state.projects.iter().find(|p| p.id == d.project) else { return };
        let (target, wire) = (p.target.clone(), p.wire_id.clone());
        d.name = d.name.trim().to_owned();
        d.status = crate::worktrees::Status::Creating;
        let (draft, project, name, base) = (d.draft, d.project.clone(), d.name.clone(), d.base_to_send());
        let op = self.op_id();
        let mut params = json!({ "opId": op, "projectId": wire, "name": name });
        if let Some(base) = base {
            params["base"] = json!(base);
        }
        self.routed(&target, m::WORKTREE_CREATE, params, Call::WorktreeCreate { draft, project });
    }

    fn worktree_failed(&mut self, draft: u64, project: &str, text: String) {
        match self.state.new_worktree.as_mut().filter(|d| d.draft == draft && d.project == project) {
            Some(d) => d.status = crate::worktrees::Status::Failed(text),
            None => self.error(None, format!("Could not create the worktree: {text}")),
        }
    }

    /// Turn fast mode on or off for a thread's next turns (D125). Sent with the next
    /// `turn/start`; the target keeps it from then on.
    pub fn set_fast(&mut self, key: &ThreadKey, on: bool) {
        let n = self.state.next_settings.entry(key.clone()).or_default();
        n.fast = Some(on);
        n.ultrafast = Some(false);
        n.fast_note = None;
    }

    /// Apply a confirmed selection to subsequent messages in this session.
    pub fn set_ultrafast(&mut self, key: &ThreadKey) {
        let n = self.state.next_settings.entry(key.clone()).or_default();
        n.fast = Some(false);
        n.ultrafast = Some(true);
        n.fast_note = None;
    }

    /// Choose the model for a thread's next message. A model without fast mode turns fast
    /// mode off, with a quiet note.
    pub fn set_next_model(&mut self, key: &ThreadKey, model: hird_protocol::ModelId) {
        let was = self.state.thread_fast(key);
        let was_ultrafast = self.state.thread_ultrafast(key);
        self.state.next_settings.entry(key.clone()).or_default().model = Some(model);
        let info = self.state.next_model_info(key).cloned();
        let (on, note) = crate::controls::reconcile_fast(info.as_ref(), was);
        let n = self.state.next_settings.entry(key.clone()).or_default();
        if on != was {
            n.fast = Some(on);
        }
        n.fast_note = note;
        if was_ultrafast && !info.as_ref().is_some_and(crate::controls::model_has_ultrafast) {
            n.ultrafast = Some(false);
            n.fast_note = Some("Ultrafast is off for this model.".to_owned());
        }
    }

    /// Turn fast mode on or off for a new-thread draft.
    pub fn set_draft_fast(&mut self, id: u64, on: bool) {
        if let Some(d) = self.state.new_threads.iter_mut().find(|d| d.id == id) {
            d.fast = on;
            d.ultrafast = false;
            d.fast_note = None;
        }
        self.draft_changed(&crate::attachments::DraftRef::New(id));
    }

    pub fn set_draft_ultrafast(&mut self, id: u64) {
        if let Some(d) = self.state.new_threads.iter_mut().find(|d| d.id == id) {
            d.fast = false;
            d.ultrafast = true;
            d.fast_note = None;
        }
        self.draft_changed(&crate::attachments::DraftRef::New(id));
    }

    /// Choose a draft's instance and model: effort is kept when the model offers it, the mode
    /// goes back to the default on another instance, and fast mode goes off (with a quiet note)
    /// when the model has none.
    pub fn set_draft_model(&mut self, id: u64, instance: hird_protocol::InstanceId, model: hird_protocol::ModelId) {
        let providers = self
            .state
            .new_threads
            .iter()
            .find(|d| d.id == id)
            .and_then(|d| self.state.target(d.target.as_ref()?))
            .map(|t| t.providers.clone())
            .unwrap_or_default();
        if let Some(d) = self.state.new_threads.iter_mut().find(|d| d.id == id) {
            let info = providers.iter().find(|p| p.instance == instance).and_then(|p| p.models.iter().find(|m| m.id == model));
            d.effort = info.and_then(|m| crate::controls::reconcile_effort(m, d.effort.as_ref()));
            let (on, note) = crate::controls::reconcile_fast(info, d.fast);
            d.fast = on;
            d.fast_note = note;
            if d.ultrafast && (d.instance.as_ref() != Some(&instance) || !info.is_some_and(crate::controls::model_has_ultrafast)) {
                d.ultrafast = false;
                d.fast_note = Some("Ultrafast is off for this model or provider.".to_owned());
            }
            if d.instance.as_ref() != Some(&instance) {
                d.mode = None;
            }
            d.instance = Some(instance);
            d.model = Some(model);
        }
        self.draft_changed(&crate::attachments::DraftRef::New(id));
    }

    /// Set a chat's agents policy (`thread/update`).
    pub fn set_agents_policy(&mut self, key: &ThreadKey, policy: crate::state::AgentsPolicy) {
        let wire = match policy {
            crate::state::AgentsPolicy::Ask => hird_protocol::AgentsPolicy::Ask,
            crate::state::AgentsPolicy::Allow => hird_protocol::AgentsPolicy::Allow,
        };
        let w = wire.clone();
        self.update_thread(key, json!({ "agents": wire }), move |s| s.agents = w);
    }

    /// Fork a thread into a destination on the same target, from its last completed turn.
    /// A native fork opens idle, with no first message yet (`thread/forkOnly`). A handoff
    /// creates the destination conversation with its first message (`thread/fork`): `message`
    /// is that message, which `hirdd` sends after the preamble pointing at the transcript.
    pub fn fork(&mut self, key: &ThreadKey, choice: &crate::fork::ForkChoice, message: Option<&str>, keep_children: bool) {
        let op = self.op_id();
        let mut params = json!({ "opId": op, "source": key.thread, "instance": choice.instance });
        if keep_children {
            if !crate::fork::can_keep_children(&self.state, key) {
                self.error(Some(key.clone()), "This target does not support keeping children on a fork.");
                return;
            }
            params["keepChildren"] = json!(true);
        }
        if let Some(mdl) = &choice.model {
            params["model"] = json!(mdl);
        }
        let method = match message.map(str::trim).filter(|t| !t.is_empty()) {
            Some(text) => {
                params["input"] = json!([{ "type": "text", "text": text }]);
                m::THREAD_FORK
            }
            None => m::THREAD_FORK_ONLY,
        };
        self.routed(&key.target, method, params, Call::Fork { target: key.target.clone() });
    }

    /// Ask what a fork into `instance` would send and where (`thread/forkPreview`). Asked once
    /// per destination; the answer is kept in [`AppState::fork_previews`].
    pub fn fork_preview(&mut self, key: &ThreadKey, instance: &InstanceId) {
        let slot = (key.clone(), instance.clone());
        if matches!(self.state.fork_previews.get(&slot), Some(ForkPreviewState::Loading | ForkPreviewState::Ready(_))) {
            return;
        }
        self.state.fork_previews.insert(slot, ForkPreviewState::Loading);
        let params = json!({ "source": key.thread, "instance": instance, "maxPreviewBytes": 4096 });
        self.routed(&key.target, m::THREAD_FORK_PREVIEW, params, Call::ForkPreview { key: key.clone(), instance: instance.clone() });
    }

    /// List a directory on a target (`fs/list`) for the folder browser; `path` empty is the
    /// home directory. The answer is kept in [`AppState::fs_listings`].
    pub fn fs_list(&mut self, target: &TargetId, path: &str) {
        let slot = (target.clone(), path.to_owned());
        if matches!(self.state.fs_listings.get(&slot), Some(FsListingState::Loading | FsListingState::Ready(_))) {
            return;
        }
        self.state.fs_listings.insert(slot, FsListingState::Loading);
        let params = if path.is_empty() { json!({}) } else { json!({ "path": path }) };
        self.routed(target, m::FS_LIST, params, Call::FsList { target: target.clone(), path: path.to_owned() });
    }

    /// As [`Self::fs_list`], asking again for a folder already listed (the folder picker
    /// navigating to it, P606): the last answer stays in place until the new one comes back.
    pub fn fs_list_fresh(&mut self, target: &TargetId, path: &str) {
        let slot = (target.clone(), path.to_owned());
        match self.state.fs_listings.get(&slot) {
            Some(FsListingState::Loading) => return,
            Some(FsListingState::Ready(_)) => {
                if !self.state.fs_reloading.insert(slot) {
                    return;
                }
            }
            _ => {
                self.state.fs_listings.insert(slot, FsListingState::Loading);
            }
        }
        let params = if path.is_empty() { json!({}) } else { json!({ "path": path }) };
        self.routed(target, m::FS_LIST, params, Call::FsList { target: target.clone(), path: path.to_owned() });
    }

    /// Asks for a composer's skills (`skills/list`) unless they are loading or loaded. `force`
    /// asks again (after a failure, or to pick up a new `SKILL.md`).
    pub fn skills_list(&mut self, scope: &crate::skills::SkillScopeKey, force: bool) {
        use crate::skills::SkillsState;
        let known = self.state.skills.get(scope);
        if matches!(known, Some(SkillsState::Loading)) || (!force && matches!(known, Some(SkillsState::Ready(_)))) {
            return;
        }
        self.state.skills.insert(scope.clone(), SkillsState::Loading);
        let params = json!({ "instance": scope.instance, "cwd": scope.cwd, "forceReload": force });
        self.routed(&scope.target, m::SKILLS_LIST, params, Call::Skills(scope.clone()));
    }

    // ── hub, targets, providers (settings) ─────────────────────────────────────────────

    /// Ask an older hub to checkpoint and exit (the window is newer). Allowed right after a
    /// `hub/hello` that found another build.
    pub fn shutdown_hub(&mut self) {
        self.request(attach::names::SHUTDOWN, json!({}), Call::Shutdown);
    }

    /// The build displayed by the window that owns this client.
    pub fn build(&self) -> &str {
        &self.build
    }

    /// Asks the hub to install this client's build on its computer (`hub/update/request`,
    /// docs/install.md#updating-from-the-phone). Once per tap: nothing while one runs, and
    /// never sent again by itself. Only when [`crate::update::offers_host_update`] holds.
    pub fn request_host_update(&mut self) {
        self.request_host_update_to(self.build.clone());
    }

    /// A desktop updating its own PC through its WSL hub can request the exact build it has
    /// selected for Windows Setup. The same request then services both installations.
    pub fn request_host_update_to(&mut self, build: String) -> bool {
        if self.state.hub.host_update.as_ref().is_some_and(|u| u.phase.active())
            || !crate::update::offers_host_update(&build, self.state.hub.build.as_deref())
        {
            return false;
        }
        let op = self.op_id();
        self.host_update_op = Some(op.clone());
        self.state.hub.host_update = Some(HostUpdate { build: build.clone(), phase: HostUpdatePhase::Requesting, requested_here: true });
        self.refresh_host_update_notice();
        self.request(attach::names::UPDATE_REQUEST, json!({ "build": build, "opId": op }), Call::HostUpdate);
        true
    }

    /// Asks the hub where it could move (`hub/transfer/candidates`); the answer replaces the
    /// last one.
    pub fn load_transfer_candidates(&mut self) {
        self.request(attach::names::TRANSFER_CANDIDATES, json!({}), Call::TransferCandidates);
    }

    /// Moves the hub to `target` (`hub/transfer/start`): once per confirmation, nothing while
    /// one runs, never sent again by itself (invariant 10).
    pub fn start_hub_transfer(&mut self, target: &TargetId) {
        if self.state.hub.transfer.as_ref().is_some_and(|t| t.phase.active()) {
            return;
        }
        let op = self.op_id();
        self.state.hub.transfer = Some(crate::state::HubTransfer {
            op_id: Some(op.clone()), target_id: target.clone(), phase: HubTransferPhase::Requesting,
            done: None, total: None, message: None,
        });
        let params = attach::HubTransferStartParams { op_id: op.clone(), target_id: target.clone() };
        self.request(attach::names::TRANSFER_START, serde_json::to_value(params).unwrap_or_default(), Call::TransferStart(op));
    }

    pub fn confirm_hub_transfer(&mut self, accept: bool) {
        let Some(op_id) = self.state.hub.transfer.as_ref().filter(|t| t.phase == HubTransferPhase::ConfirmRoutes).and_then(|t| t.op_id.clone()) else { return };
        let params = attach::HubTransferConfirmParams { op_id, accept };
        self.request(attach::names::TRANSFER_CONFIRM, serde_json::to_value(params).unwrap_or_default(), Call::TransferConfirm);
    }

    fn on_transfer_progress(&mut self, params: Value) {
        let Ok(p) = serde_json::from_value::<attach::HubTransferProgress>(params) else { return };
        let phase = HubTransferPhase::from_wire(&p.phase);
        let message = p.message.or_else(|| (phase == HubTransferPhase::Failed).then(|| "The transfer failed.".to_owned()));
        // Every client hears it: a transfer another client started is shown too.
        self.state.hub.transfer = Some(crate::state::HubTransfer {
            op_id: Some(p.op_id), target_id: p.target_id, phase, done: p.done, total: p.total, message,
        });
    }

    fn on_host_update_progress(&mut self, params: Value) {
        let Ok(p) = serde_json::from_value::<attach::HostUpdateProgress>(params) else { return };
        use attach::host_update as phase;
        if p.phase == phase::CLEARED {
            if self.host_update_op.as_ref() == Some(&p.op_id)
                && self.state.hub.host_update.as_ref().is_some_and(|u| !u.phase.active())
            {
                self.state.hub.host_update = None;
                self.host_update_op = None;
            }
            return;
        }
        let new_op = self.host_update_op.as_ref() != Some(&p.op_id);
        if new_op {
            self.clear_condition(&NoticeCondition::HostUpdate);
        }
        self.host_update_op = Some(p.op_id);
        let next = match p.phase.as_str() {
            phase::CHECKING => HostUpdatePhase::Requesting,
            phase::DOWNLOADING => HostUpdatePhase::Downloading { done: p.done, total: p.total },
            phase::INSTALLING => HostUpdatePhase::Installing,
            phase::FAILED => HostUpdatePhase::Failed(p.message.unwrap_or_else(|| "The update failed.".into())),
            phase::SUCCEEDED => HostUpdatePhase::Succeeded(p.message.unwrap_or_else(|| "The update finished.".into())),
            other => HostUpdatePhase::Other(other.to_owned()),
        };
        let requested_here = self.state.hub.host_update.as_ref().is_some_and(|u| u.requested_here && u.build == p.build);
        let changed = self.state.hub.host_update.as_ref().is_none_or(|u| std::mem::discriminant(&u.phase) != std::mem::discriminant(&next));
        if !requested_here && (changed || new_op) && let HostUpdatePhase::Failed(why) = &next {
            let number = crate::update::build_number(&p.build).map_or(p.build.clone(), |n| n.to_string());
            self.error(None, format!("The update to HIRD build {number}, requested from another device, failed: {why}"));
        }
        self.state.hub.host_update = Some(HostUpdate { build: p.build, phase: next, requested_here });
        self.refresh_host_update_notice();
    }

    /// Reconcile the update with the build reported when the hub comes back.
    fn host_update_after_hello(&mut self, hub: &str) {
        let Some(u) = self.state.hub.host_update.as_mut().filter(|u| u.phase == HostUpdatePhase::Restarting) else { return };
        if hub == u.build {
            self.state.hub.host_update = None;
        } else {
            u.phase = HostUpdatePhase::Failed(format!(
                "The PC came back on HIRD {hub}: the update did not go in. On Windows, the installer's log is install.log in HIRD's updates folder on the PC."
            ));
        }
        self.refresh_host_update_notice();
    }

    pub fn set_explanations(&mut self, models: hird_protocol::ExplanationModels) {
        self.request(hub_names::SETTINGS_UPDATE, json!({ "explanations": models }), Call::HubSettings);
        self.state.hub.explanations = models;
    }

    /// Receive the hub's request reminder as a list (`state.hub.request_feed`), now and on
    /// every later attach: for a client that draws its own notifications (Android).
    pub fn subscribe_request_feed(&mut self) {
        if self.request_feed {
            return;
        }
        self.request_feed = true;
        if self.state.hub.attached {
            self.request(attach::names::NOTIFICATIONS_SUBSCRIBE, json!({}), Call::RequestFeed);
        }
    }

    /// A feed entry's action, as the toast's: `decision` `allow` or `deny` answers it with
    /// the decision the hub offered (refused by the hub if `revision` is no longer current);
    /// `None` is Open — the request opens here at once and the hub marks it seen.
    pub fn respond_request_feed(&mut self, location: &attach::RequestLocation, revision: u64, decision: Option<&str>) -> Result<(), String> {
        let feed = self.state.hub.request_feed.as_ref().ok_or("No request list from the hub")?;
        let entry = feed.items.iter().find(|i| &i.location == location).ok_or("This request no longer needs you")?;
        if decision.is_some() && entry.decisions.is_none() {
            return Err("This request cannot be answered from a notification".into());
        }
        let open = attach::NotificationOpen { location: location.clone(), item_id: entry.item_id.clone(), error: None };
        let mut params = json!({ "revision": revision, "location": location });
        if let Some(d) = decision {
            params["decision"] = json!(d);
        } else {
            self.notification_open.push_back(open.clone());
        }
        self.request(attach::names::NOTIFICATIONS_RESPOND, params, Call::FeedRespond { open, answered: decision.is_some() });
        Ok(())
    }

    /// Ask the hub for stored window-side choices (`hub/uiState/get`); the answer arrives
    /// through [`Client::take_ui_state`]. For a client on another machine than the hub, which
    /// cannot read the hub's cache file.
    pub fn load_ui_state(&mut self, keys: &[&str]) {
        self.ui_state = None;
        self.request(hub_names::UI_STATE_GET, json!({ "keys": keys }), Call::UiStateGet);
    }

    /// The stored choices, once they have arrived (empty from a hub that has none to give).
    pub fn take_ui_state(&mut self) -> Option<Vec<(String, Value)>> {
        self.ui_state.take()
    }

    /// Fetch the composer history separately from the window's startup preferences.
    pub fn load_composer_history(&mut self) {
        self.request(hub_names::UI_STATE_GET, json!({ "keys": [attach::COMPOSER_HISTORY] }), Call::ComposerHistoryGet);
    }

    pub fn take_composer_history(&mut self) -> Option<Result<Vec<String>, String>> {
        self.composer_history.take()
    }

    /// Store one submission without replacing any messages this window has yet to read.
    pub fn push_composer_history(&mut self, text: &str) {
        if self.state.hub.attached {
            let op = self.op_id();
            self.request(attach::names::COMPOSER_HISTORY_PUSH, json!({ "opId": op, "text": text }), Call::Advisory);
        }
    }

    pub fn set_notifications(&mut self, settings: attach::NotificationSettings) {
        self.state.hub.notifications = settings;
        self.request(hub_names::SETTINGS_UPDATE, json!({ "notifications": settings }), Call::HubSettings);
    }

    /// Whether the hub keeps running and starts at login.
    pub fn set_always(&mut self, always: bool) {
        self.state.hub.always = Some(always);
        self.request(hub_names::SETTINGS_UPDATE, json!({ "always": always }), Call::HubSettings);
    }

    /// Automatically settle threads when their pull request newly merges.
    pub fn set_time_zone(&mut self, zone: &str) {
        self.request(hub_names::SETTINGS_UPDATE, json!({"timeZone": zone}), Call::AgentCallSettings);
    }

    pub fn set_agent_call_quiet_periods(&mut self, periods: Vec<hird_protocol::AgentCallQuietPeriod>) {
        self.request(hub_names::SETTINGS_UPDATE, json!({"agentCallQuietPeriods": periods}), Call::AgentCallSettings);
    }

    pub fn set_agent_call_policy(&mut self, policy: hird_protocol::AgentCallPolicy) {
        self.request(hub_names::SETTINGS_UPDATE, json!({"agentCallPolicy": policy}), Call::AgentCallSettings);
    }

    /// How long an agent call may ring, 60 to 3600 seconds (the hub rejects anything else).
    pub fn set_agent_call_ring_secs(&mut self, secs: u32) {
        self.request(hub_names::SETTINGS_UPDATE, json!({"agentCallRingSecs": secs}), Call::AgentCallSettings);
    }

    pub fn answer_agent_call(&mut self, id: &str) {
        if self.incoming_agent_call.as_ref().is_some_and(|p| p["id"].as_str() == Some(id)) {
            self.request(attach::names::AGENT_CALL_ANSWER, json!({"id": id}), Call::Ignore);
        }
    }

    pub fn dismiss_agent_call(&mut self, id: &str, action: attach::AgentCallAction) {
        if self.incoming_agent_call.as_ref().is_some_and(|p| p["id"].as_str() == Some(id)) {
            self.incoming_agent_call = None;
            self.request(attach::names::AGENT_CALL_DISMISS, json!({"id": id, "action": action}), Call::Ignore);
        }
    }

    pub fn set_auto_settle_on_pr_merge(&mut self, enabled: bool) {
        self.state.hub.auto_settle_on_pr_merge = enabled;
        self.request(hub_names::SETTINGS_UPDATE, json!({ "autoSettleOnPrMerge": enabled }), Call::HubSettings);
    }

    pub fn set_diagnostic_telemetry(&mut self, enabled: bool) {
        self.request(hub_names::SETTINGS_UPDATE, json!({ "diagnosticTelemetry": enabled }), Call::HubSettings);
    }

    /// Only a current, opted-in attach may receive a report. Re-encode a closed schema.
    pub fn report_diagnostics(&mut self, payload: &Value) {
        let hub = &mut self.state.hub;
        if hub.diagnostic_telemetry != Some(true) || !hub.attached { return; }
        let Some(id) = payload["requestId"].as_u64().and_then(|id| u32::try_from(id).ok()) else { return };
        if id != 0 && hub.diagnostic_request != Some(id) { return; }
        let Some(events) = payload["events"].as_array().filter(|events| events.len() <= 128) else { return };
        let Ok(events) = events.iter().map(|v| serde_json::from_value::<attach::DiagnosticEvent>(v.clone()))
            .collect::<Result<Vec<_>, _>>() else { return };
        if id != 0 { hub.diagnostic_request = None; }
        self.notify("hub/diagnostics/events", json!({"requestId":id, "events":events}));
    }

    /// "Allow the Android client over Tailscale": the hub also accepts attaches on this host's
    /// Tailscale addresses, from the same Tailscale login only.
    pub fn set_tailscale_attach(&mut self, on: bool) {
        self.state.hub.tailscale_attach = Some(on);
        self.request(hub_names::SETTINGS_UPDATE, json!({ "tailscaleAttach": on }), Call::HubSettings);
    }

    /// "Clear cache": the hub drops its cache (drafts are never touched), and the window
    /// reloads every target.
    pub fn clear_cache(&mut self) {
        self.view_revision = None;
        self.request(hub_names::CACHE_CLEAR, json!({}), Call::Ignore);
        self.pending.retain(|_, call| !matches!(call, Call::Sync { .. }));
        let ids: Vec<TargetId> = self.state.targets.iter().map(|t| t.entry.id.clone()).collect();
        for t in &ids {
            if let Some(rec) = self.state.targets.iter_mut().find(|x| &x.entry.id == t) {
                rec.sync_token = hird_protocol::SyncToken::default();
            }
            self.load_target(t);
        }
    }

    /// Store a window-side choice in the hub's `ui_state` (only when attached to a real hub).
    pub fn set_ui_state(&mut self, key: &str, value: &Value) {
        if self.state.hub.attached {
            self.request(hub_names::UI_STATE_SET, json!({ "key": key, "value": value }), Call::Advisory);
        }
    }

    /// Enable or disable a target (Disable keeps it but stops using it).
    pub fn set_target_enabled(&mut self, target: &TargetId, enabled: bool) {
        if let Some(t) = self.state.targets.iter_mut().find(|t| &t.entry.id == target) {
            t.entry.enabled = enabled;
        }
        let params = json!({ "id": target, "enabled": enabled });
        self.request(attach::names::TARGETS_ENABLE, params, Call::TargetChanged);
    }

    /// Set the permission tier new threads on a target start in (`hub/targets/update` with
    /// `defaultTier`, target-default-tier). Only for a hub whose entries carry `defaultTier`;
    /// returns whether it was sent. Full access is sent only after the user's confirmation, which
    /// the caller shows.
    pub fn set_target_default_tier(&mut self, target: &TargetId, tier: attach::TargetDefaultTier) -> bool {
        if !self.state.targets.iter().any(|t| &t.entry.id == target && t.entry.default_tier.is_some()) {
            return false;
        }
        // Not applied here: the window takes the hub's word only (the target list it sends back
        // on success). A refused or failed save leaves this window's copy as the hub kept it, so
        // a never-ask default can never be in force here while the hub holds another (P342).
        let params = json!({ "id": target, "defaultTier": tier });
        self.request(attach::names::TARGETS_UPDATE, params, Call::TargetChanged);
        true
    }

    /// Remove (forget) a target. Its cache rows go with it.
    pub fn remove_target(&mut self, target: &TargetId) {
        self.state.targets.retain(|t| &t.entry.id != target);
        self.state.ssh_records.remove(target);
        let keys: Vec<ThreadKey> = self.state.threads.keys().filter(|k| &k.target == target).cloned().collect();
        for k in keys {
            self.state.remove_thread(&k);
        }
        self.request(attach::names::TARGETS_REMOVE, json!({ "id": target }), Call::TargetChanged);
    }

    /// Add a target (an SSH connection once set up, or a WSL distro and user).
    pub fn add_target(&mut self, name: &str, transport: &attach::TargetTransport) {
        let params = json!({ "name": name, "transport": transport, "enabled": true });
        self.request(attach::names::TARGETS_ADD, params, Call::TargetChanged);
    }

    /// Re-probe a target's instances (one, or all) and their model lists.
    pub fn refresh_providers(&mut self, target: &TargetId, instance: Option<&InstanceId>) {
        let params = match instance {
            Some(i) => json!({ "instance": i }),
            None => json!({}),
        };
        self.routed(target, m::PROVIDER_REFRESH, params, Call::InstanceChanged(target.clone()));
    }

    /// Read a target's stored instance configurations.
    pub fn list_instances(&mut self, target: &TargetId) {
        self.routed(target, m::PROVIDER_INSTANCE_LIST, json!({}), Call::InstanceList(target.clone()));
    }

    /// Add an instance: a kind the target reports, an optional name, an optional socket.
    pub fn add_instance(&mut self, target: &TargetId, kind: &hird_protocol::ProviderKind, name: Option<&str>, socket: Option<&str>, home: Option<&str>) {
        let op = self.op_id();
        let mut params = json!({ "opId": op, "kind": kind, "enabled": true, "backend": "auto" });
        if let Some(h) = home.filter(|h| !h.trim().is_empty()) {
            params["home"] = json!(h.trim());
        }
        if let Some(n) = name.filter(|n| !n.trim().is_empty()) {
            params["name"] = json!(n.trim());
        }
        if let Some(s) = socket.filter(|s| !s.trim().is_empty()) {
            params["endpoint"] = json!({ "socket": s.trim() });
        }
        self.routed(target, m::PROVIDER_INSTANCE_ADD, params, Call::InstanceChanged(target.clone()));
    }

    /// Change an instance's name, socket, or enabled switch.
    pub fn update_instance(&mut self, target: &TargetId, id: &InstanceId, name: Option<Option<&str>>, socket: Option<Option<&str>>, enabled: Option<bool>) {
        let op = self.op_id();
        let mut params = json!({ "opId": op, "id": id });
        if let Some(n) = name {
            params["name"] = json!(n);
        }
        if let Some(s) = socket {
            params["endpoint"] = s.map_or(Value::Null, |s| json!({ "socket": s }));
        }
        if let Some(e) = enabled {
            params["enabled"] = json!(e);
        }
        self.routed(target, m::PROVIDER_INSTANCE_UPDATE, params, Call::InstanceChanged(target.clone()));
    }

    /// The per-instance switch "Trust folders HIRD works in" (D147), stored in the instance's
    /// configuration on the target.
    pub fn set_trust_folders(&mut self, target: &TargetId, id: &InstanceId, on: bool) {
        let op = self.op_id();
        if let Some(c) = self.state.targets.iter_mut().find(|t| &t.entry.id == target).and_then(|t| t.instance_configs.as_mut()).and_then(|cs| cs.iter_mut().find(|c| &c.id == id)) {
            // Shown at once; the reply replaces it with what the target stored.
            c.trust_folders = if on { None } else { Some(false) };
        }
        self.routed(target, m::PROVIDER_INSTANCE_UPDATE, json!({ "opId": op, "id": id, "trustFolders": on }), Call::InstanceChanged(target.clone()));
    }

    /// "When the limit is reached" (P630): **Resume when it resets** (`true`) or **Do nothing**,
    /// stored in the instance's configuration on the target.
    pub fn set_resume_at_limit(&mut self, target: &TargetId, id: &InstanceId, on: bool) {
        let op = self.op_id();
        let action = if on { hird_protocol::LimitAction::ResumeAtReset } else { hird_protocol::LimitAction::Nothing };
        if let Some(c) = self.state.targets.iter_mut().find(|t| &t.entry.id == target).and_then(|t| t.instance_configs.as_mut()).and_then(|cs| cs.iter_mut().find(|c| &c.id == id)) {
            // Shown at once; the reply replaces it with what the target stored.
            c.on_limit = on.then_some(hird_protocol::LimitAction::ResumeAtReset);
        }
        self.routed(target, m::PROVIDER_INSTANCE_UPDATE, json!({ "opId": op, "id": id, "onLimit": action }), Call::InstanceChanged(target.clone()));
    }

    /// Set a model recommendation on this target, or restore the generated value.
    pub fn set_model_best_use(&mut self, target: &TargetId, instance: InstanceId, model: hird_protocol::ModelId,
        expected_model: hird_protocol::ModelId, summary: Option<String>) {
        let op_id = self.op_id();
        let params = hird_protocol::ModelBestUseSetParams { op_id, instance, model, expected_model, summary };
        self.routed(target, m::PROVIDER_MODEL_BEST_USE_SET, json!(params),
            Call::TargetAction { target: target.clone(), action: "save the model recommendation" });
    }

    /// Turn one model on or off for an instance on this target.
    pub fn set_model_enabled(&mut self, target: &TargetId, instance: InstanceId, model: hird_protocol::ModelId, enabled: bool) {
        let op_id = self.op_id();
        let params = hird_protocol::ProviderInstanceSetModelEnabledParams { op_id, instance, model, enabled };
        self.routed(target, m::PROVIDER_INSTANCE_SET_MODEL_ENABLED, json!(params),
            Call::TargetAction { target: target.clone(), action: "change model availability" });
    }

    pub fn set_approval_explanation_model(&mut self, target: &TargetId, instance: &InstanceId, model: Option<hird_protocol::ModelId>) {
        let op = self.op_id();
        self.routed(target, m::PROVIDER_INSTANCE_UPDATE,
            json!({ "opId": op, "id": instance, "approvalExplanationModel": model }), Call::InstanceChanged(target.clone()));
    }

    /// Set an instance's harness home (P300); `None` or empty: back to the harness default.
    /// Editing an implicit default instance stores its configuration on the target. A home
    /// that leads to another store is refused until the user confirms it
    /// ([`AppState::home_confirm`]); `confirmed` is that confirmation, sent with a new
    /// operation id.
    pub fn set_instance_home(&mut self, target: &TargetId, id: &InstanceId, home: Option<&str>, confirmed: bool) {
        let op = self.op_id();
        let home = home.map(str::trim).filter(|h| !h.is_empty()).map(str::to_owned);
        let mut params = json!({ "opId": op, "id": id, "home": home });
        if confirmed {
            params["confirmStoreChange"] = json!(true);
        }
        self.state.home_confirm = None;
        self.routed(target, m::PROVIDER_INSTANCE_UPDATE, params, Call::InstanceHome { target: target.clone(), instance: id.clone(), home });
    }

    /// The user confirmed the waiting harness-home change (P300).
    pub fn confirm_instance_home(&mut self) {
        if let Some(c) = self.state.home_confirm.take() {
            self.set_instance_home(&c.target, &c.instance, c.home.as_deref(), true);
        }
    }

    /// The user kept the current harness home.
    pub fn cancel_instance_home(&mut self) {
        self.state.home_confirm = None;
    }

    /// Run a harness's own sign-in, updater or daemon restart on the user's click (P633).
    /// An update or a restart unconfirmed runs nothing on the target: it answers with what it
    /// would run and interrupt ([`AppState::maintain_confirm`]); `confirmed` is the user's
    /// acceptance, sent with a new operation id. A lost answer is shown as uncertain and is
    /// never sent again (invariant 10).
    pub fn maintain_instance(&mut self, target: &TargetId, instance: &InstanceId, action: hird_protocol::MaintenanceAction, confirmed: bool) {
        use crate::settings::maintenance::MaintenanceState as S;
        let key = (target.clone(), instance.clone());
        if self.state.maintenance.get(&key).is_some_and(S::running) {
            return;
        }
        self.state.maintain_confirm = None;
        let op_id = self.op_id();
        let params = hird_protocol::ProviderInstanceMaintainParams { op_id, instance: instance.clone(), action: action.clone(), confirmed };
        self.state.maintenance.insert(key, S::Running(action.clone()));
        self.routed(target, m::PROVIDER_INSTANCE_MAINTAIN, json!(params),
            Call::Maintain { target: target.clone(), instance: instance.clone(), action });
    }

    /// The user confirmed the waiting update or restart (P633).
    pub fn confirm_maintenance(&mut self) {
        if let Some(c) = self.state.maintain_confirm.take() {
            self.maintain_instance(&c.target, &c.instance, c.action, true);
        }
    }

    /// The user cancelled it: nothing ran.
    pub fn cancel_maintenance(&mut self) {
        self.state.maintain_confirm = None;
    }

    /// Clear the line under an instance's row.
    pub fn dismiss_maintenance(&mut self, target: &TargetId, instance: &InstanceId) {
        let key = (target.clone(), instance.clone());
        if !self.state.maintenance.get(&key).is_some_and(crate::settings::maintenance::MaintenanceState::running) {
            self.state.maintenance.remove(&key);
        }
    }

    /// Send the code a sign-in page showed (P633). A secret: it goes into the request and
    /// nowhere else — never logged, never kept.
    pub fn send_sign_in_code(&mut self, target: &TargetId, instance: &InstanceId, code: &str) {
        use crate::settings::maintenance::CodeState;
        let code = code.trim();
        let waiting = self.state.maintenance.get(&(target.clone(), instance.clone()))
            .is_some_and(crate::settings::maintenance::MaintenanceState::wants_code);
        if code.is_empty() || !waiting {
            return;
        }
        let op_id = self.op_id();
        let params = hird_protocol::ProviderInstanceSignInCodeParams { op_id, instance: instance.clone(), code: code.to_owned() };
        self.set_code_state(target, instance, CodeState::Sending);
        self.routed(target, m::PROVIDER_INSTANCE_SIGN_IN_CODE, json!(params),
            Call::SignInCode { target: target.clone(), instance: instance.clone() });
    }

    fn set_code_state(&mut self, target: &TargetId, instance: &InstanceId, next: crate::settings::maintenance::CodeState) {
        if let Some(crate::settings::maintenance::MaintenanceState::SignIn(w)) = self.state.maintenance.get_mut(&(target.clone(), instance.clone())) {
            w.code = next;
        }
    }

    fn on_maintained(&mut self, target: TargetId, instance: InstanceId, action: hird_protocol::MaintenanceAction, result: Value) {
        use crate::settings::maintenance::{MaintenanceConfirm, MaintenanceState as S, SignInWait};
        use hird_protocol::MaintenanceOutcomeKind as O;
        let key = (target.clone(), instance.clone());
        let r = match serde_json::from_value::<hird_protocol::ProviderInstanceMaintainResult>(result) {
            Ok(r) => r,
            Err(e) => {
                // It answered, but not in words this window reads: what happened is not known.
                self.state.maintenance.insert(key, S::Uncertain { action, reason: Some(format!("the answer could not be read: {e}")) });
                return;
            }
        };
        let next = match r.outcome {
            O::NeedsConfirmation => {
                self.state.maintenance.remove(&key);
                self.state.maintain_confirm = Some(MaintenanceConfirm {
                    target, instance, action, command: r.command, interrupts: r.interrupts, steps: r.steps });
                return;
            }
            // Several recorded steps (P674): one line each. One step reads as before.
            _ if r.steps.len() > 1 => S::Steps { action, steps: r.steps },
            O::Done => S::Done { action, output: r.output },
            O::Failed => S::Failed { action, reason: r.reason.unwrap_or_else(|| "the command did not succeed.".to_owned()), output: r.output },
            // The sign-in may already have ended: its notification can arrive before this answer
            // (the answer waits for the operation log). Then its end stays shown.
            O::SignInStarted if !matches!(self.state.maintenance.get(&key), Some(S::Running(_))) => return,
            O::SignInStarted => S::SignIn(SignInWait { url: r.url, user_code: r.user_code, accepts_code: r.accepts_code, code: Default::default() }),
            O::Uncertain | O::NotStarted | O::Other(_) => S::Uncertain { action, reason: r.reason },
        };
        // Something ran to the end: the descriptor changed.
        let done = match &next {
            S::Done { .. } => true,
            S::Steps { steps, .. } => steps.iter().any(|s| s.outcome == Some(O::Done)),
            _ => false,
        };
        self.state.maintenance.insert(key, next);
        if done {
            // The descriptor follows in `provider/updated`; read it now as well.
            self.routed(&target, m::PROVIDER_LIST, json!({}), Call::Providers(target.clone()));
        }
    }

    /// A sign-in the user started has ended (`providerInstance/maintenance`).
    fn on_maintenance_ended(&mut self, target: TargetId, p: hird_protocol::ProviderInstanceMaintenanceParams) {
        use crate::settings::maintenance::MaintenanceState as S;
        use hird_protocol::MaintenanceOutcomeKind as O;
        let action = p.action;
        let next = match p.outcome {
            O::Done => S::Done { action, output: None },
            O::Failed => S::Failed { action, reason: p.reason.unwrap_or_else(|| "the harness did not finish it.".to_owned()), output: None },
            O::Uncertain | O::NotStarted | O::Other(_) => S::Uncertain { action, reason: p.reason },
            O::NeedsConfirmation | O::SignInStarted => return,
        };
        self.state.maintenance.insert((target, p.instance), next);
    }

    /// Remove an instance.
    pub fn remove_instance(&mut self, target: &TargetId, id: &InstanceId) {
        let op = self.op_id();
        self.routed(target, m::PROVIDER_INSTANCE_REMOVE, json!({ "opId": op, "id": id }), Call::InstanceChanged(target.clone()));
    }

    /// The per-instance switch "Offer HIRD tools to sessions started outside HIRD". **SEAM:**
    /// no wire method edits a harness's own configuration yet; window-local.
    pub fn set_outside_tools(&mut self, target: &TargetId, instance: &InstanceId, on: bool) {
        let k = (target.clone(), instance.clone());
        if on {
            self.state.outside_tools.insert(k);
        } else {
            self.state.outside_tools.remove(&k);
        }
    }

    // ── modes that bypass approvals (screen 30) ────────────────────────────────────────

    /// The user chose a mode. One the provider marks `skipsApprovals` is not applied: it
    /// waits in [`AppState::mode_confirm`] for the user's confirmation.
    pub fn choose_mode(&mut self, target: ModeTarget, mode: hird_protocol::ModeId) {
        let modes = crate::mode_confirm::modes_for(&self.state, &target);
        if let Some(tree) = crate::mode_confirm::tree(&self.state, &target, &mode, &modes) {
            self.state.mode_confirm = Some(tree);
            return;
        }
        match crate::mode_confirm::pick(&modes, target, mode) {
            ModePick::Apply(t, m) => {
                self.state.mode_confirm = None;
                self.apply_mode(t, m);
            }
            ModePick::Confirm(p) => self.state.mode_confirm = Some(p),
        }
    }

    /// "Bypass permissions": apply the pending mode. The confirmation is not remembered.
    pub fn confirm_mode(&mut self) {
        self.confirm_mode_scope(false);
    }

    /// Apply the snapshot the user confirmed, with one operation id per recipient.
    pub fn confirm_mode_scope(&mut self, all: bool) {
        let Some(p) = self.state.mode_confirm.take() else { return };
        let ModeTarget::Thread(root) = &p.target else { self.apply_mode(p.target, p.mode); return };
        if p.workers.is_empty() { self.apply_mode(p.target, p.mode); return }
        let Some(source) = self.state.summary(root).cloned() else { return };
        let Some(mode) = p.chosen else { return };
        let batch = self.op_id();
        self.mode_results.insert(batch.clone(), ModeChangeResults {
            remaining: if all { 1 + p.workers.len() } else { 1 },
            ..Default::default()
        });
        for (key, interrupt) in std::iter::once((root, p.interrupt_root))
            .chain(p.workers.iter().filter(|_| all).map(|r| (&r.key, r.interrupt))) {
            let params = hird_protocol::ThreadSetModeParams { op_id: self.op_id(), thread_id: key.thread.clone(),
                source_target: root.target.clone(), source_instance: source.instance.clone(),
                source_title: source.title.clone(), mode: mode.clone(), allow_interrupt: interrupt };
            self.routed(&key.target, m::THREAD_SET_MODE, json!(params), Call::ModeChanged { key: key.clone(), root: root.clone(), batch: batch.clone() });
        }
    }

    fn mode_reply(&mut self, batch: OpId, root: ThreadKey, key: &ThreadKey, offline: bool, failed: bool) {
        let Some(result) = self.mode_results.get_mut(&batch) else { return };
        if offline {
            let title = self.state.summary(key).map_or(key.thread.as_str(), |s| &s.title);
            result.offline.push(format!("{title} on {}", self.state.target_name(&key.target)));
        } else if failed {
            result.failed += 1;
        } else {
            result.applied += 1;
        }
        result.remaining -= 1;
        if result.remaining == 0 {
            let mut result = self.mode_results.remove(&batch).unwrap();
            if !result.offline.is_empty() {
                result.offline.sort();
                self.error(Some(root), format!("Mode change: {} applied, {} pending offline ({}), {} failed.",
                    result.applied, result.offline.len(), result.offline.join(", "), result.failed));
            }
        }
    }

    /// Cancel (the default): nothing changes.
    pub fn cancel_mode(&mut self) {
        self.state.mode_confirm = None;
    }

    fn apply_mode(&mut self, target: ModeTarget, mode: hird_protocol::ModeId) {
        match target {
            ModeTarget::Thread(k) => self.state.next_settings.entry(k).or_default().mode = Some(mode),
            ModeTarget::Draft(id) => {
                if let Some(d) = self.state.new_threads.iter_mut().find(|d| d.id == id) {
                    d.mode = Some(mode);
                }
            }
        }
    }
}

/// One page of `hub/threads/find` (the parts the window uses).
#[derive(serde::Deserialize)]
struct FindPage {
    #[serde(default)]
    results: Vec<FindHit>,
    #[serde(default)]
    total: u32,
    #[serde(default)]
    cursor: Option<String>,
}

/// The hub's build in its `window_outdated` refusal: "This window (<ours>) is older than the
/// running hub (<theirs>). Update HIRD." The text is the only place a refusal carries it.
#[derive(serde::Deserialize)]
struct FindHit {
    target: TargetId,
    thread: ThreadSummary,
}

#[cfg(test)]
mod index_tests {
    use super::*;

    #[test]
    fn a_hello_refusal_or_reused_address_never_is_an_attached_hub() {
        let client = || Client::new(Box::new(crate::link::DetachedLink), "test", ClientId::new("window"));
        let mut wrong = client();
        wrong.expect_hub(Some("saved-hub".into()));
        wrong.on_result(Call::Hello, json!({"hubId":"another-hub","build":"test","targets":[]}));
        assert!(matches!(&wrong.state.hub.outcome, HelloOutcome::Rejected(reason) if reason.contains("different hub")));
        assert!(!wrong.state.hub.attached);
        assert_eq!(wrong.expected_hub_id(), Some("saved-hub"));

        let mut malformed = client();
        malformed.on_result(Call::Hello, json!({}));
        assert!(matches!(malformed.state.hub.outcome, HelloOutcome::Rejected(_)));
        let mut refused = client();
        refused.on_error(Call::Hello, &ErrorObject::new(ErrorCode::InvalidParams, "refused"));
        assert_eq!(refused.state.hub.outcome, HelloOutcome::Rejected("refused".into()));
    }

    #[test]
    fn a_settled_family_result_is_not_reopened_on_every_attach() {
        let hello = |status: &str| json!({"hubId":"hub","build":"test","targets":[],
            "latestFamilyRetention": {"cleanupId":"op-1","result":{"status":status,"members":[]}}});
        for (status, reopened) in [("complete", false), ("stopped", false), ("notStarted", false),
            ("running", true), ("needsReconciliation", true), ("unknown", true)] {
            let mut client = Client::new(Box::new(crate::link::DetachedLink), "test", ClientId::new("window"));
            client.on_result(Call::Hello, hello(status));
            assert!(client.state.hub.attached, "{status}");
            assert_eq!(client.family_archive_report.is_some(), reopened, "{status}");
        }
    }

    #[test]
    fn startup_readiness_waits_for_a_valid_inbox_list() {
        let mut client = Client::new(Box::new(crate::link::DetachedLink), "test", ClientId::new("window"));
        client.pending.clear();
        client.state.hub.attached = true;
        client.load_inboxes();
        assert!(!client.startup_index_ready());
        assert!(!client.startup_inbox_needs_retry());
        client.pending.clear();
        client.on_result(Call::Inboxes, json!({}));
        assert!(!client.startup_index_ready());
        assert!(client.startup_inbox_needs_retry());

        client.on_result(Call::Inboxes, json!({"targets":[{"target":"box","requests":[{
            "requestId":"wait","state":"pending","requestKind":"question","questions":[]
        }]}]}));
        assert!(client.startup_index_ready());
        assert!(client.state.inbox.request(&"box".into(), &"wait".into()).is_some());
        client.connection_lost();
        assert!(!client.startup_index_ready());
    }


    #[test]
    fn index_pages_are_visible_before_completion_and_keep_newer_pushes() {
        let mut client = Client::new(Box::new(crate::link::DetachedLink), "test", ClientId::new("window"));
        let target = TargetId::new("local");
        client.state.set_targets(serde_json::from_value(json!([
            {"id": target, "name": "Local", "enabled": true, "transport": {"kind": "local"}, "state": {"status": "connected"}}
        ])).unwrap());
        let summary = |id, title| json!({
            "id": id, "title": title, "instance": "fake", "cwd": "/work", "state": "idle",
            "control": "free", "originKind": "interactive", "createdAt": "2026-11-27T00:00:00Z",
            "updatedAt": "2026-11-27T00:00:00Z"
        });
        let key = |id| ThreadKey::new(target.clone(), id);
        client.state.upsert_summary(&target, serde_json::from_value(summary("stale", "Stale")).unwrap());
        client.state.hub.index_pending.insert(target.clone());
        client.sync(&target);
        let pending_sync = |c: &Client| c.pending.iter().find(|(_, call)| matches!(call, Call::Sync { .. })).unwrap().0.clone();
        let reply = |c: &mut Client, result| c.handle(Message::Response { id: pending_sync(c), result });

        reply(&mut client, json!({ "token": "page-one", "full": true, "more": true, "changed": [summary("first", "First")] }));
        assert!(client.state.summary(&key("first")).is_some());
        assert!(client.state.summary(&key("stale")).is_some());
        assert!(client.state.hub.index_pending.contains(&target));

        let next = pending_sync(&client);
        client.sync(&target);
        assert_eq!(pending_sync(&client), next, "a concurrent refresh uses the existing page request");
        client.on_notification(attach::names::NOTIFICATION, json!({
            "target": target, "method": m::THREAD_UPDATED, "params": { "thread": summary("newer", "Newer title"), "token": "live" }
        }));
        client.on_notification(attach::names::NOTIFICATION, json!({
            "target": target, "method": m::THREAD_REMOVED, "params": { "threadId": "removed", "token": "live-next" }
        }));
        assert_eq!(client.state.target(&target).unwrap().sync_token.as_str(), "page-one");
        reply(&mut client, json!({
            "token": "page-two", "changed": [summary("second", "Second"), summary("newer", "Old title"), summary("removed", "Removed")]
        }));

        assert!(client.state.summary(&key("stale")).is_none());
        assert!(client.state.summary(&key("removed")).is_none());
        assert_eq!(client.state.summary(&key("newer")).unwrap().title, "Newer title");
        assert!(client.state.summary(&key("first")).is_some());
        assert!(client.state.summary(&key("second")).is_some());
        assert!(!client.state.hub.index_pending.contains(&target));
    }

    /// P619: a patch applies when its result is what the hub described; otherwise the row is
    /// fetched and the token waits before the change.
    #[test]
    fn index_patches_apply_or_fetch_the_row() {
        let mut client = Client::new(Box::new(crate::link::DetachedLink), "test", ClientId::new("window"));
        let target = TargetId::new("local");
        client.state.set_targets(serde_json::from_value(json!([
            {"id": target, "name": "Local", "enabled": true, "transport": {"kind": "local"}, "state": {"status": "connected"}}
        ])).unwrap());
        let row: ThreadSummary = serde_json::from_value(json!({
            "id": "t1", "title": "One", "instance": "fake", "cwd": "/work", "state": "idle",
            "control": "free", "originKind": "interactive", "createdAt": "2026-11-27T00:00:00Z",
            "updatedAt": "2026-11-27T00:00:00Z"
        })).unwrap();
        let key = ThreadKey::new(target.clone(), "t1");
        client.state.upsert_summary(&target, row.clone());
        client.state.target_mut(&target).unwrap().sync_token = hird_protocol::SyncToken::new("t0");

        let mut next = row.clone();
        next.preview = "working".into();
        let (set, unset) = attach::summary_diff(&row, &next);
        let patch = |token: &str, hash: String| json!(attach::IndexPatch {
            target: target.clone(), thread_id: "t1".into(), token: hird_protocol::SyncToken::new(token), set: set.clone(), unset: unset.clone(), hash,
        });
        client.on_notification(attach::names::INDEX_PATCH, patch("t1", attach::summary_hash(&next)));
        assert_eq!(client.state.summary(&key).unwrap().preview, "working");
        assert_eq!(client.state.target(&target).unwrap().sync_token.as_str(), "t1");

        // A base the hub did not describe: nothing is applied; the row is fetched.
        client.on_notification(attach::names::INDEX_PATCH, patch("t2", "0000000000000000".into()));
        assert!(client.pending.values().any(|c| matches!(c, Call::IndexGet(k) if *k == key)));
        client.on_notification(attach::names::NOTIFICATION, json!({
            "target": target, "method": m::THREAD_UPDATED, "params": { "thread": row, "token": "t3" }
        }));
        assert_eq!(client.state.target(&target).unwrap().sync_token.as_str(), "t1", "the token waits for the fetched row");
        let id = client.pending.iter().find(|(_, c)| matches!(c, Call::IndexGet(_))).unwrap().0.clone();
        let mut fetched = next;
        fetched.title = "Fetched".into();
        client.handle(Message::Response { id, result: json!({ "thread": fetched }) });
        assert_eq!(client.state.summary(&key).unwrap().title, "Fetched");
    }

    /// P619: a packed listing fills the index; lean rows of an opened family are fetched whole.
    #[test]
    fn a_packed_listing_is_unpacked_and_an_opened_family_is_fetched_whole() {
        let mut client = Client::new(Box::new(crate::link::DetachedLink), "test", ClientId::new("window"));
        let target = TargetId::new("local");
        client.state.set_targets(serde_json::from_value(json!([
            {"id": target, "name": "Local", "enabled": true, "transport": {"kind": "local"}, "state": {"status": "connected"}}
        ])).unwrap());
        let row = |id: &str, parent: Option<&str>| -> ThreadSummary {
            let mut v = json!({
                "id": id, "title": id, "instance": "fake", "cwd": "/home/user/project", "state": "done", "preview": format!("asked {id}"),
                "model": "opus", "control": "free", "originKind": "hird", "createdAt": "2026-11-27T00:00:00Z", "updatedAt": "2026-11-27T00:00:00Z"
            });
            if let Some(p) = parent { v["spawnedBy"] = json!(format!("local/{p}")); }
            serde_json::from_value(v).unwrap()
        };
        let rows = vec![row("parent", None), row("worker", Some("parent")), row("other", None)];
        client.sync(&target);
        let id = client.pending.iter().find(|(_, c)| matches!(c, Call::Sync { .. })).unwrap().0.clone();
        client.handle(Message::Response { id, result: json!({
            "changed": [], "removed": [], "token": "t1", "more": false, "full": true, "packed": attach::pack_rows(&rows)
        }) });
        let key = |id: &str| ThreadKey::new(target.clone(), id);
        assert_eq!(client.state.summary(&key("worker")).unwrap().model, None, "listed lean");
        assert_eq!(client.state.summary(&key("worker")).unwrap().preview, "asked worker", "the sidebar filter matches the preview");
        assert_eq!(client.state.target(&target).unwrap().sync_token.as_str(), "t1");

        client.open(&key("worker"));
        let (id, ids) = client.pending.iter().find_map(|(id, c)| match c { Call::IndexRows(_, ids) => Some((id.clone(), ids.clone())), _ => None }).unwrap();
        let mut ids: Vec<&str> = ids.iter().map(ThreadId::as_str).collect();
        ids.sort_unstable();
        assert_eq!(ids, ["parent", "worker"], "the opened thread and its parent, not an unrelated thread");
        client.handle(Message::Response { id, result: json!({ "threads": [rows[0], rows[1]] }) });
        assert!(client.state.summary(&key("worker")).unwrap().model.is_some());
        assert_eq!(client.state.summary(&key("other")).unwrap().model, None);
    }

    /// P619: in the background the token does not move, so coming back syncs what was skipped.
    #[test]
    fn the_background_keeps_the_token_and_coming_back_syncs() {
        let mut client = Client::new(Box::new(crate::link::DetachedLink), "test", ClientId::new("window"));
        let target = TargetId::new("local");
        client.state.set_targets(serde_json::from_value(json!([
            {"id": target, "name": "Local", "enabled": true, "transport": {"kind": "local"}, "state": {"status": "connected"}}
        ])).unwrap());
        client.state.hub.attached = true;
        client.state.target_mut(&target).unwrap().sync_token = hird_protocol::SyncToken::new("t0");
        client.set_background(true);
        assert!(client.pending.values().any(|c| matches!(c, Call::Visibility)));
        client.on_notification(attach::names::NOTIFICATION, json!({
            "target": target, "method": m::THREAD_UPDATED, "params": { "thread": {
                "id": "t1", "title": "One", "instance": "fake", "cwd": "/work", "state": "needsAttention",
                "control": "free", "originKind": "interactive", "createdAt": "2026-11-27T00:00:00Z",
                "updatedAt": "2026-11-27T00:00:00Z" }, "token": "t5" }
        }));
        assert!(client.state.summary(&ThreadKey::new(target.clone(), "t1")).is_some(), "state changes still arrive");
        assert_eq!(client.state.target(&target).unwrap().sync_token.as_str(), "t0");
        client.set_background(false);
        assert!(client.pending.values().any(|c| matches!(c, Call::Sync { target: t, .. } if *t == target)));
    }
}

/// A `thread/sync` answer, with a packed page (P619) unpacked; and the ids of its lean rows.
fn unpack_sync(mut result: Value) -> Option<(ThreadSyncResult, HashSet<ThreadId>)> {
    let mut lean = HashSet::new();
    if let Some(packed) = result.as_object_mut().and_then(|o| o.remove("packed")) {
        let packed: attach::PackedRows = serde_json::from_value(packed).ok()?;
        let rows = attach::unpack_rows(&packed)?;
        for i in &packed.partial {
            if let Some(id) = rows.get(*i as usize).and_then(|r| r.get("id")).and_then(Value::as_str) {
                lean.insert(ThreadId::new(id));
            }
        }
        result["changed"] = Value::Array(rows);
    }
    serde_json::from_value(result).ok().map(|r| (r, lean))
}

#[cfg(test)]
mod mode_results_tests {
    use super::*;

    #[test]
    fn offline_replies_are_summarized_once_at_the_root() {
        let mut client = Client::new(Box::new(crate::link::DetachedLink), "test", ClientId::new("window"));
        let root = ThreadKey::new("local", "root");
        let remote = ThreadKey::new("remote", "leaf");
        let batch = client.op_id();
        client.mode_results.insert(batch.clone(), ModeChangeResults { remaining: 2, ..Default::default() });
        let call = |key| Call::ModeChanged { key, root: root.clone(), batch: batch.clone() };
        client.on_result(call(remote), json!({ "pending": true }));
        assert!(client.errors.is_empty());
        client.on_result(call(root.clone()), json!({}));
        assert!(client.mode_results.is_empty());
        assert_eq!(client.errors[0].key.as_ref(), Some(&root));
        assert!(client.errors[0].text.contains("1 applied, 1 pending offline (leaf on remote), 0 failed"));
    }
}

#[cfg(test)]
mod history_tests {
    use super::*;
    use crate::transcript::Transcript;
    use hird_protocol::{Epoch, JournalPosition, Seq};

    fn history_message(id: &str, text: &str) -> Value {
        json!({ "id": id, "turnId": "turn", "status": "completed", "kind": "agentMessage", "text": text })
    }

    fn history_event(client: &mut Client, key: &ThreadKey, epoch: u64, seq: u64, kind: &str, item: Value) {
        client.on_routed(RoutedNotification { target: key.target.clone(), method: m::THREAD_EVENT.to_owned(),
            params: json!({ "threadId": key.thread, "epoch": epoch, "seq": seq, "event": { "type": kind, "item": item } }),
        });
    }

    #[test]
    fn an_epoch_change_fences_updates_before_the_subscription_reply() {
        let mut client = Client::new(Box::new(crate::link::DetachedLink), "test", ClientId::new("window"));
        let key = ThreadKey::new("local", "thread");
        let mut transcript = Transcript::new();
        transcript.position = Some(JournalPosition { epoch: Epoch(3), seq: Seq(10) });
        transcript.older_cursor = Some("history:visible".into());
        client.state.transcripts.insert(key.clone(), transcript);
        history_event(&mut client, &key, 3, 11, "itemUpdated", history_message("shared", "old journal"));
        history_event(&mut client, &key, 4, 1, "itemCompleted", history_message("signal", "new journal"));
        history_event(&mut client, &key, 4, 2, "itemStarted", history_message("shared", "new journal row"));

        let transcript = &client.state.transcripts[&key];
        assert_eq!(transcript.position, Some(JournalPosition { epoch: Epoch(4), seq: Seq(2) }));
        assert!(matches!(&transcript.items()[0].body, ItemBody::AgentMessage(m) if m.text == "new journal row"));
    }

    #[test]
    fn seeking_and_paging_newer_keep_updates_after_the_snapshot_position() {
        let mut client = Client::new(Box::new(crate::link::DetachedLink), "test", ClientId::new("window"));
        client.pending.clear();
        let key = ThreadKey::new("local", "thread");
        let mut transcript = Transcript::new();
        transcript.replace_all(vec![serde_json::from_value(history_message("anchor", "latest")).unwrap()], 1);
        transcript.position = Some(JournalPosition { epoch: Epoch(3), seq: Seq(2) });
        transcript.older_cursor = Some("history:anchor".into());
        transcript.prompts = Some(vec![]);
        client.state.transcripts.insert(key.clone(), transcript);
        history_event(&mut client, &key, 3, 5, "itemUpdated", history_message("older", "held at five"));
        history_event(&mut client, &key, 3, 6, "itemUpdated", history_message("newer", "held at six"));

        client.focus_history_item(&key, "older".into());
        let seek = client.pending.drain().next().unwrap().1;
        assert!(matches!(seek, Call::ReadAround(..)));
        client.on_result(seek, json!({
            "items": [history_message("older", "old page")], "position": { "epoch": 3, "seq": 3 },
            "newerCursor": "history-newer:older",
        }));
        // A replay crossing the older snapshot cannot roll back either of the retained updates.
        history_event(&mut client, &key, 3, 4, "itemUpdated", history_message("newer", "stale replay"));
        history_event(&mut client, &key, 3, 5, "itemUpdated", history_message("older", "held at five"));
        client.newer_history(&key);
        let newer = client.pending.drain().next().unwrap().1;
        assert!(matches!(newer, Call::ReadNewer(..)));
        client.on_result(newer, json!({
            "items": [history_message("newer", "stale newer page")], "position": { "epoch": 3, "seq": 4 },
        }));

        let items = client.state.transcripts[&key].items();
        assert_eq!(items.len(), 2);
        assert!(matches!(&items[0].body, ItemBody::AgentMessage(m) if m.text == "held at five"));
        assert!(matches!(&items[1].body, ItemBody::AgentMessage(m) if m.text == "held at six"));
    }

    #[test]
    fn a_question_dismissal_has_one_fresh_operation_and_uncertainty_does_not_resend() {
        let hub = crate::demo::DemoHub::new(crate::demo::Scenario::Fleet, 1_800_000_000);
        let mut client = Client::new(Box::new(hub.clone()), "test", ClientId::new(crate::demo::DEMO_CLIENT));
        while client.pump() {}
        let key = crate::demo::threads::parser();
        let request = RequestId::new("r-dismiss");
        client.open(&key);
        client.pump();
        hub.ask_dismissible_question(&key, false);
        client.pump();
        let previous_op = client.op_id();
        hub.lose_next_answer();
        client.dismiss_question(&key, &key, &request, None);
        client.dismiss_question(&key, &key, &request, None);
        client.pump();
        let t = &client.state.transcripts[&key];
        let ItemBody::Request(r) = &t.item(&"dismiss-question".into()).unwrap().body else { panic!() };
        assert_eq!(r.state, RequestState::Pending, "don't invent an authoritative result");
        assert_eq!(t.dismissal(r), Some(crate::requests::Dismissal::Unknown));
        client.check_latest(&key);
        client.pump();
        client.dismiss_question(&key, &key, &request, None);
        let dismissals: Vec<_> = hub.requests().into_iter().filter(|(_, method, _)| method == m::REQUEST_DISMISS).collect();
        assert_eq!(dismissals.len(), 1);
        let params = &dismissals[0].2;
        assert_eq!(params["requestId"], json!(request));
        assert_eq!(params["threadId"], json!(key.thread));
        assert_ne!(params["opId"], json!(previous_op));
        assert!(params["opId"].is_string());
        assert!(params.get("response").is_none());
        assert!(params.get("stopTurnId").is_none());

        let rev = client.state.next_stamp();
        client.state.transcripts.get_mut(&key).unwrap().set_request_state(&request, RequestState::Dismissed, rev);
        client.on_error(Call::DismissQuestion { viewing: key.clone(), key: key.clone(), request_id: request },
            &ErrorObject::new(ErrorCode::OutcomeUnknown, "harness did not confirm delivery"));
        assert!(client.errors.iter().any(|notice| notice.key.as_ref() == Some(&key)
            && notice.text == crate::requests::DISMISS_DELIVERY_UNKNOWN));
    }

    #[test]
    fn a_saved_mesh_answer_reuses_the_operation_until_target_resolution() {
        let mut client = Client::new(Box::new(crate::link::DetachedLink), "test", ClientId::new("window"));
        client.state.set_targets(serde_json::from_value(json!([
            {"id":"local", "name":"Local", "enabled":true, "transport":{"kind":"local"}, "state":{"status":"connected"}}
        ])).unwrap());
        let key = ThreadKey::new("local", "chat");
        let request_id = RequestId::new("mesh-question");
        let item: hird_protocol::Item = serde_json::from_value(json!({
            "id": "question", "turnId": "turn", "kind": "request", "status": "inProgress",
            "requestId": request_id, "requestKind": "question", "questions": [],
            "state": "pending", "blocking": true
        })).unwrap();
        let mut transcript = Transcript::new();
        transcript.control = Some(Control::Free);
        transcript.replace_all(vec![item], 1);
        client.state.transcripts.insert(key.clone(), transcript);
        let state = |client: &Client| match &client.state.transcripts[&key].items()[0].body {
            ItemBody::Request(request) => request.state.clone(),
            _ => panic!("expected the mesh question"),
        };
        let response = serde_json::from_value(json!({"requestKind":"question", "answers":{"q1":{"selected":["No"]}}})).unwrap();
        client.pending.clear();
        client.respond(&key, &request_id, &response, "No".into());
        let call = client.pending.drain().find_map(|(_, call)| matches!(call, Call::Respond { .. }).then_some(call)).unwrap();
        let Call::Respond { op, .. } = &call else { unreachable!() };
        let first_op = op.clone();
        let pending = ErrorObject::new(ErrorCode::Unknown("question_pending".into()), "Your answer is saved. Waiting for the original question.")
            .with_data(json!({"opId": first_op}));
        client.on_error(call, &pending);
        assert_eq!(state(&client), RequestState::Pending);
        assert_eq!(client.errors[0].text, pending.message);

        client.respond(&key, &request_id, &response, "retry".into());
        let retry = client.pending.drain().find_map(|(_, call)| matches!(call, Call::Respond { .. }).then_some(call)).unwrap();
        assert!(matches!(&retry, Call::Respond { op, .. } if op == &first_op));
        assert_eq!(client.state.transcripts[&key].local_answers[&request_id].summary, "No");

        let rev = client.state.next_stamp();
        client.state.transcripts.get_mut(&key).unwrap().set_request_state(&request_id, RequestState::Resolved, rev);
        client.errors.clear();
        client.on_error(retry, &pending);
        assert_eq!(state(&client), RequestState::Resolved);
        assert!(client.errors.is_empty());
    }

    #[test]
    fn workflow_stop_requires_a_capable_writable_thread_and_one_running_call() {
        let mut client = Client::new(Box::new(crate::link::DetachedLink), "test", ClientId::new("window"));
        client.pending.clear();
        client.state.set_targets(serde_json::from_value(json!([
            {"id":"local", "name":"Local", "enabled":true, "transport":{"kind":"local"}, "state":{"status":"connected"}}
        ])).unwrap());
        let key = ThreadKey::new("local", "chat");
        let id = ItemId::new("workflow-call");
        let item: hird_protocol::Item = serde_json::from_value(json!({
            "id": id, "turnId": "turn", "status": "completed", "kind": "toolCall", "tool": "other", "title": "Workflow",
            "workflow": {"name": "Test workflow", "state": "running", "canStop": true,
                "phases": [{"label": "Input", "agents": [{"label": "Check", "state": "running", "durationMs": 250}]}]}
        })).unwrap();
        let mut transcript = Transcript::new();
        transcript.replace_all(vec![item.clone()], 1);
        client.state.transcripts.insert(key.clone(), transcript);
        client.stop_workflow(&key, &id);
        assert!(client.pending.is_empty());

        let transcript = client.state.transcripts.get_mut(&key).unwrap();
        transcript.effective = Some(serde_json::from_value(json!({"capabilities":["workflowCards"], "imageInput":"unknown"})).unwrap());
        transcript.control = Some(hird_protocol::Control::External);
        client.stop_workflow(&key, &id);
        assert!(client.pending.is_empty());

        client.state.transcripts.get_mut(&key).unwrap().control = Some(hird_protocol::Control::Free);
        client.stop_workflow(&key, &"different-call".into());
        client.stop_workflow(&key, &id);
        client.stop_workflow(&key, &id);
        assert_eq!(client.pending.values().filter(|call| matches!(call,
            Call::WorkflowStop { key: thread, item } if thread == &key && item == &id)).count(), 1);
        client.pending.clear();

        let mut finished = item;
        let hird_protocol::ItemBody::ToolCall(tool) = &mut finished.body else { unreachable!() };
        tool.workflow.as_mut().unwrap().state = hird_protocol::WorkflowState::Done;
        client.state.transcripts.get_mut(&key).unwrap().replace_all(vec![finished], 2);
        client.stop_workflow(&key, &id);
        assert!(client.pending.is_empty());
    }

    #[test]
    fn a_stale_page_cursor_refreshes_the_history_without_showing_an_error() {
        for cursor in ["history:missing", "history-newer:missing"] {
            let mut client = Client::new(Box::new(crate::link::DetachedLink), "test", ClientId::new("window"));
            client.pending.clear();
            let key = ThreadKey::new(TargetId::new("local"), ThreadId::new("chat"));
            let message = |id: &str| json!({
                "id": id, "turnId": "turn", "status": "completed", "kind": "agentMessage", "text": id
            });
            let mut transcript = Transcript::new();
            transcript.replace_all(vec![serde_json::from_value(message("missing")).unwrap()], 1);
            let newer = cursor.starts_with("history-newer:");
            if newer {
                transcript.newer_cursor = Some(cursor.into());
            } else {
                transcript.older_cursor = Some(cursor.into());
            }
            client.state.transcripts.insert(key.clone(), transcript);
            if newer { client.newer_history(&key); } else { client.older_history(&key); }
            let read = client.pending.drain().next().unwrap().1;
            client.on_error(read, &ErrorObject::new(ErrorCode::InvalidParams, "this message is no longer in the thread"));
            assert!(client.errors.is_empty());
            assert!(client.state.transcripts[&key].item(&ItemId::new("missing")).is_some());
            let refresh = client.pending.drain().next().unwrap().1;
            assert!(matches!(&refresh, Call::Read(k) if k == &key));
            client.on_result(refresh, json!({
                "items": [message("latest")], "position": { "epoch": 3, "seq": 1 }, "prompts": [],
            }));
            assert!(client.state.transcripts[&key].item(&ItemId::new("latest")).is_some());
            assert!(client.errors.is_empty());
            assert!(client.pending.is_empty());
        }
    }

    #[test]
    fn a_wake_divider_seeks_its_outcome_by_id_on_an_older_page() {
        let mut client = Client::new(Box::new(crate::link::DetachedLink), "test", ClientId::new("window"));
        client.pending.clear();
        let key = ThreadKey::new(TargetId::new("local"), ThreadId::new("chat"));
        let position = JournalPosition { epoch: Epoch(3), seq: Seq(1) };
        let schedule = crate::wake::item_id("fixture");
        let delivery: hird_protocol::Item = serde_json::from_value(json!({
            "id": "m_wake_fixture_1", "turnId": "wake-turn", "status": "completed",
            "kind": "notice", "noticeKind": "wake", "text": "HIRD: Scheduled wake 1 of 1 requested by this thread.",
            "details": { "type": "wakeDelivery", "scheduleId": "fixture", "ordinal": 1, "total": 1 },
        })).unwrap();
        let mut transcript = Transcript::new();
        transcript.position = Some(position);
        transcript.prompts = Some(Vec::new());
        transcript.older_cursor = Some("history:m_wake_fixture_1".into());
        transcript.replace_all(vec![delivery.clone()], 1);
        client.state.transcripts.insert(key.clone(), transcript);

        let mut legacy = delivery.clone();
        if let hird_protocol::ItemBody::Notice(notice) = &mut legacy.body {
            notice.details = None;
        }
        assert_eq!(crate::wake::destination(&client.state, &key, &legacy), None);
        assert!(client.state.transcripts[&key].item(&schedule).is_none());
        let destination = crate::wake::destination(&client.state, &key, &delivery);
        let Some(crate::wake::Destination::Transcript(id)) = destination else {
            panic!("unloaded schedule needs a history link, got {destination:?}");
        };
        assert_eq!(id, schedule);
        client.focus_history_item(&key, id);
        let read = client.pending.drain().next().unwrap().1;
        assert!(matches!(&read, Call::ReadAround(thread, item) if thread == &key && item == &schedule));
        client.on_result(read, json!({
            "items": [{
                "id": schedule, "turnId": "call-turn", "status": "completed",
                "kind": "notice", "noticeKind": "info", "text": "Wake schedule finished",
                "details": { "type": "wakeSchedule", "scheduleId": "fixture", "state": "finished", "total": 1 },
            }],
            "position": position,
            "newerCursor": "history-newer:wake-schedule:fixture",
        }));
        let outcome = client.state.transcripts[&key].item(&schedule).expect("the seek loaded the outcome");
        assert!(matches!(crate::wake::row(outcome, crate::time::Zone::UTC), Some(crate::wake::Row::Ended { .. })));
    }

    #[test]
    fn an_older_turn_stays_out_of_the_visible_window_until_its_last_chunk_arrives() {
        let mut client = Client::new(Box::new(crate::link::DetachedLink), "test", ClientId::new("window"));
        client.pending.clear();
        let key = ThreadKey::new(TargetId::new("local"), ThreadId::new("chat"));
        let position = JournalPosition { epoch: Epoch(3), seq: Seq(1) };
        let message = |id: &str, turn: &str| json!({
            "id": id, "turnId": turn, "status": "completed", "kind": "agentMessage", "text": id
        });
        let mut transcript = Transcript::new();
        transcript.position = Some(position);
        transcript.older_cursor = Some("history:visible".into());
        transcript.replace_all(vec![serde_json::from_value(message("visible", "live")).unwrap()], 1);
        client.state.transcripts.insert(key.clone(), transcript);

        client.older_history(&key);
        let read = client.pending.drain().next().unwrap().1;
        client.on_result(read, json!({
            "items": [message("old-end", "older")], "position": position,
            "cursor": "history:old-end", "continuesTurn": true,
        }));
        let t = &client.state.transcripts[&key];
        assert!(t.loading_older);
        assert_eq!(t.older_cursor.as_deref(), Some("history:visible"));
        assert_eq!(t.items().len(), 1);

        let tail = client.pending.drain().next().unwrap().1;
        client.on_result(tail, json!({
            "items": [message("old-start", "older")], "position": position, "cursor": "history:old-start",
        }));
        let t = &client.state.transcripts[&key];
        assert!(!t.loading_older);
        assert_eq!(t.older_cursor.as_deref(), Some("history:old-start"));
        assert!(t.items().iter().map(|item| item.id.as_str()).eq(["old-start", "old-end", "visible"]));
    }

    #[test]
    fn a_later_chunk_does_not_replay_deltas_already_in_its_items() {
        use hird_protocol::{DeltaField, ItemDeltaEvent};

        let mut client = Client::new(Box::new(crate::link::DetachedLink), "test", ClientId::new("window"));
        client.pending.clear();
        let key = ThreadKey::new(TargetId::new("local"), ThreadId::new("chat"));
        let mut t = Transcript::new();
        t.begin_reset();
        client.state.transcripts.insert(key.clone(), t);
        client.read_page(&key, None);
        let first = client.pending.drain().next().unwrap().1;
        client.on_result(first, json!({
            "items": [{ "id": "command", "turnId": "turn", "status": "completed", "kind": "agentMessage", "text": "End" }],
            "position": { "epoch": 3, "seq": 1 }, "cursor": "history:command", "continuesTurn": true,
        }));
        let delta = |seq, text: &str| ThreadEventParams {
            thread_id: key.thread.clone(),
            epoch: Epoch(3),
            seq: Seq(seq),
            event: ThreadEvent::ItemDelta(ItemDeltaEvent {
                item_id: ItemId::new("reply"), field: DeltaField::Text, delta: text.into(),
            }),
        };
        client.state.transcripts.get_mut(&key).unwrap().apply(&delta(2, "A"), 2);
        let tail = client.pending.drain().next().unwrap().1;
        client.on_result(tail, json!({
            "items": [{ "id": "reply", "turnId": "turn", "status": "inProgress", "kind": "agentMessage", "text": "AB" }],
            "position": { "epoch": 3, "seq": 3 },
        }));

        let t = client.state.transcripts.get_mut(&key).unwrap();
        assert!(!t.apply(&delta(3, "B"), 3), "the second page already contained this delta");
        assert!(t.apply(&delta(4, "C"), 4));
        assert!(matches!(&t.items()[0].body, ItemBody::AgentMessage(message) if message.text == "ABC"));
    }

    fn subscribes(client: &mut Client, key: &ThreadKey) -> usize {
        client.pending.drain().filter(|(_, call)| matches!(call, Call::Subscribe(k) if k == key)).count()
    }

    #[test]
    fn history_status_distinguishes_opening_empty_failure_and_a_cached_refresh() {
        use crate::transcript::HistoryStatus::*;
        let mut client = Client::new(Box::new(crate::link::DetachedLink), "test", ClientId::new("window"));
        client.pending.clear();
        let key = ThreadKey::new(TargetId::new("local"), ThreadId::new("chat"));
        let pos = JournalPosition { epoch: Epoch(1), seq: Seq(1) };
        assert_eq!(client.history_status(&key), Opening);
        client.open(&key);
        assert_eq!(client.history_status(&key), Opening);
        client.retry_history_open(&key);
        assert_eq!(subscribes(&mut client, &key), 1, "do not send a duplicate");
        client.on_error(Call::Subscribe(key.clone()), &ErrorObject::new(ErrorCode::InternalError, "read failed"));
        assert_eq!(client.history_status(&key), Failed("read failed"));
        client.retry_history_open(&key);
        assert_eq!(client.history_status(&key), Opening);
        assert_eq!(subscribes(&mut client, &key), 1);

        let t = client.state.transcripts.get_mut(&key).unwrap();
        t.begin_reset();
        t.finish_reset(pos, 1);
        assert_eq!(client.history_status(&key), Ready, "a confirmed empty conversation is ready");
        client.state.transcripts.get_mut(&key).unwrap().replace_all(vec![serde_json::from_value(json!({
            "id":"cached", "turnId":"turn", "status":"completed", "kind":"agentMessage", "text":"cached"
        })).unwrap()], 2);
        client.subscribe(&key);
        assert_eq!(client.history_status(&key), Syncing);
        assert_eq!(client.state.transcripts[&key].items().len(), 1);
        client.state.hub.reconnecting = true;
        assert_eq!(client.history_status(&key), Ready, "no second retry above cached messages");
        client.state.hub.offer_recovery = true;
        assert_eq!(client.history_status(&key), Ready, "the hub card owns Retry");
        assert_eq!(client.history_status(&ThreadKey::new(key.target.clone(), ThreadId::new("uncached"))), Opening);
        assert_eq!(client.state.transcripts[&key].items().len(), 1);
    }

    #[test]
    fn opening_a_thread_whose_load_failed_subscribes_again() {
        let mut client = Client::new(Box::new(crate::link::DetachedLink), "test", ClientId::new("window"));
        client.pending.clear();
        let key = ThreadKey::new(TargetId::new("wsl"), ThreadId::new("worker"));
        client.open(&key);
        let subscribe = client.pending.drain().find(|(_, call)| matches!(call, Call::Subscribe(_))).unwrap().1;
        // The target was briefly offline and the hub had not cached the thread yet.
        client.on_error(subscribe, &ErrorObject::new(ErrorCode::TargetOffline, "the target is not connected and the thread is not cached"));
        assert!(!client.state.transcripts[&key].is_loaded(), "nothing loaded, nothing in flight");

        client.open(&key);
        let again: Vec<_> = client.pending.drain().filter(|(_, call)| matches!(call, Call::Subscribe(k) if k == &key)).collect();
        assert_eq!(again.len(), 1, "opening it again loads it instead of showing Loading… for good");
        client.on_error(again.into_iter().next().unwrap().1, &ErrorObject::new(ErrorCode::TargetOffline, "the connection to the target dropped"));

        // A subscription already on its way is not sent twice.
        client.open(&key);
        client.open(&key);
        assert_eq!(subscribes(&mut client, &key), 1);

        // A loaded transcript is left alone.
        let mut client2 = Client::new(Box::new(crate::link::DetachedLink), "test", ClientId::new("window"));
        client2.pending.clear();
        client2.open(&key);
        let subscribe = client2.pending.drain().find(|(_, call)| matches!(call, Call::Subscribe(_))).unwrap().1;
        client2.on_result(subscribe, json!({ "mode": "reset", "epoch": 1, "headSeq": 1, "control": "free" }));
        let read = client2.pending.drain().find(|(_, call)| matches!(call, Call::Read(_))).unwrap().1;
        client2.on_result(read, json!({ "items": [], "position": { "epoch": 1, "seq": 1 }, "prompts": [] }));
        assert!(client2.state.transcripts[&key].is_loaded());
        client2.open(&key);
        assert_eq!(subscribes(&mut client2, &key), 0);
    }

    #[test]
    fn passive_plan_reads_are_quiet_and_reconnect_refreshes_once_but_actions_report_errors() {
        let mut client = Client::new(Box::new(crate::link::DetachedLink), "test", ClientId::new("window"));
        client.pending.clear();
        client.state.hub.attached = true;
        client.state.set_targets(serde_json::from_value(json!([
            {"id":"wsl", "name":"Ubuntu", "enabled":true, "transport":{"kind":"local"}, "state":{"status":"connected"}}
        ])).unwrap());
        let key = ThreadKey::new("wsl", "thread");
        let mut transcript = Transcript::new();
        transcript.effective = Some(serde_json::from_value(json!({
            "capabilities":["planMode"], "imageInput":"unknown"
        })).unwrap());
        client.state.transcripts.insert(key.clone(), transcript);
        client.state.selection = Selection::Thread(key.clone());

        let stopping = ErrorObject::new(ErrorCode::InternalError, "hirdd is stopping");
        let offline = ErrorObject::new(ErrorCode::TargetOffline, "the target is not connected");
        assert!(client.pump_planning());
        let list_id = client.pending.iter().find(|(_, call)| matches!(call, Call::Plans(k) if k == &key)).unwrap().0.clone();
        let list = client.pending.remove(&list_id).unwrap();
        client.on_error(list, &stopping);
        client.on_error(Call::Plans(key.clone()), &offline);
        assert!(client.errors.is_empty(), "background refreshes must not raise chat errors");
        assert!(!client.pump_planning(), "do not hammer a daemon still marked connected");

        client.on_notification(attach::names::TARGET_STATE, json!({
            "id":"wsl","enabled":true,"state":{"status":"connecting"}
        }));
        assert!(!client.pump_planning());
        client.list_plans(&key);
        client.read_plan(&key, 2);
        assert!(client.plan_reads_waiting.contains(&(key.clone(), 2)));
        assert!(!client.pending.values().any(|c| matches!(c, Call::Plans(_) | Call::PlanRead(..))));
        client.on_notification(attach::names::TARGET_STATE, json!({
            "id":"wsl","enabled":true,"state":{"status":"connected"}
        }));
        assert!(client.pump_planning());
        assert!(!client.pump_planning(), "one metadata refresh on reconnection");
        assert_eq!(client.pending.values().filter(|c| matches!(c, Call::Plans(_))).count(), 1);
        assert_eq!(client.pending.values().filter(|c| matches!(c, Call::PlanRead(..))).count(), 1);
        assert!(!client.errors.iter().any(|err| err.text.starts_with("Plan:")));

        client.on_error(Call::PlanAction(key.clone()), &stopping);
        assert!(client.errors.iter().any(|err| err.key.as_ref() == Some(&key) && err.text == "Plan: hirdd is stopping"));
        assert!(!client.pending.values().any(|c| matches!(c, Call::PlanAction(_))), "never retry writes");
    }

    #[test]
    fn a_reconnected_target_reloads_transcripts_that_never_loaded() {
        let mut client = Client::new(Box::new(crate::link::DetachedLink), "test", ClientId::new("window"));
        client.pending.clear();
        client.state.set_targets(serde_json::from_value(json!([
            {"id": "wsl", "name": "wsl: Ubuntu", "enabled": true, "transport": {"kind":"local"}, "state": {"status":"connecting"}}
        ])).unwrap());
        let key = ThreadKey::new(TargetId::new("wsl"), ThreadId::new("worker"));
        client.open(&key);
        let subscribe = client.pending.drain().find(|(_, call)| matches!(call, Call::Subscribe(_))).unwrap().1;
        client.on_error(subscribe, &ErrorObject::new(ErrorCode::TargetOffline, "the target is not connected and the thread is not cached"));

        client.on_notification(attach::names::TARGET_STATE, json!({ "id": "wsl", "state": { "status": "connected" }, "enabled": true }));
        assert_eq!(subscribes(&mut client, &key), 1);
    }

    #[test]
    fn a_client_without_partial_turn_support_waits_for_the_whole_turn() {
        // The shape of a finished worker: its report (outside any turn) newest, then a single
        // turn too large for one wire page, and nothing older.
        let mut client = Client::new(Box::new(crate::link::DetachedLink), "test", ClientId::new("window"));
        client.pending.clear();
        let key = ThreadKey::new(TargetId::new("wsl"), ThreadId::new("worker"));
        let mut t = Transcript::new();
        t.begin_reset();
        client.state.transcripts.insert(key.clone(), t);
        client.read_page(&key, None);
        let item = |id: &str, turn: &str| json!({ "id": id, "turnId": turn, "status": "completed", "kind": "agentMessage", "text": id });
        let position = json!({ "epoch": 1, "seq": 157 });
        let pages = [
            json!({ "items": [item("report", ""), item("c", "turn")], "position": position, "cursor": "history:c", "continuesTurn": true, "prompts": [] }),
            json!({ "items": [item("b", "turn")], "position": position, "cursor": "history:b", "newerCursor": "history-newer:b", "continuesTurn": true }),
            json!({ "items": [item("a", "turn")], "position": position, "newerCursor": "history-newer:a" }),
        ];
        for page in pages {
            assert!(!client.state.transcripts[&key].is_loaded());
            let call = client.pending.drain().next().unwrap().1;
            client.on_result(call, page);
        }
        let t = &client.state.transcripts[&key];
        assert!(t.is_loaded());
        assert!(t.items().iter().map(|item| item.id.as_str()).eq(["a", "b", "c", "report"]));
        assert!(client.pending.is_empty() && client.errors.is_empty());
    }

    #[test]
    fn opening_publishes_complete_recent_turns_and_the_partial_head() {
        let mut client = Client::new(Box::new(crate::link::DetachedLink), "test", ClientId::new("window"));
        client.enable_opening_history();
        client.pending.clear();
        let key = ThreadKey::new("local", "chat");
        let mut transcript = Transcript::new();
        transcript.begin_reset();
        client.state.transcripts.insert(key.clone(), transcript);
        let position = json!({ "epoch": 1, "seq": 5 });
        let item = |id: &str, turn: &str| json!({
            "id": id, "turnId": turn, "status": "completed", "kind": "agentMessage", "text": id,
        });
        let recent = item("recent", "new");
        let old_end = item("old-end", "old");
        client.on_result(Call::Read(key.clone()), json!({
            "items": [&recent, &old_end], "position": position, "cursor": "history:old-end",
            "continuesTurn": true, "prompts": [{ "itemId": "old-start", "title": "Start" }],
        }));
        let t = &client.state.transcripts[&key];
        assert!(t.is_loaded() && t.loading_older && !t.history_away);
        assert!(t.items().iter().map(|item| item.id.as_str()).eq(["old-end", "recent"]));
        assert_eq!(t.partial_head.as_ref().unwrap().as_str(), "old");
        assert_eq!(t.prompts.as_ref().unwrap()[0].item_id.as_str(), "old-start");
        assert_eq!(t.older_cursor.as_deref(), Some("history:old-end"));

        let older = client.pending.drain().next().unwrap().1;
        client.on_result(older, json!({
            "items": [item("old-start", "old")], "position": position, "newerCursor": "history-newer:old-start",
        }));
        let t = &client.state.transcripts[&key];
        assert!(t.items().iter().map(|item| item.id.as_str()).eq(["old-start", "old-end", "recent"]));
        assert!(!t.loading_older && !t.history_away && t.older_cursor.is_none());
        assert!(t.partial_head.is_none());
        assert_eq!(t.message_arrivals, 0);
    }

    fn opening_older_fixture(hidden: Value) -> (Client, ThreadKey) {
        let mut client = Client::new(Box::new(crate::link::DetachedLink), "test", ClientId::new("window"));
        client.enable_opening_history();
        client.pending.clear();
        let key = ThreadKey::new("local", "chat");
        let mut transcript = Transcript::new();
        transcript.begin_reset();
        client.state.transcripts.insert(key.clone(), transcript);
        let cursor = format!("history:{}", hidden["id"].as_str().unwrap());
        client.on_result(Call::Read(key.clone()), json!({
            "items": [opening_message("recent", "new", "Recent"), hidden],
            "position": {"epoch": 1, "seq": 5}, "cursor": cursor,
            "continuesTurn": true, "prompts": [],
        }));
        (client, key)
    }

    fn opening_message(id: &str, turn: &str, text: &str) -> Value {
        json!({ "id": id, "turnId": turn, "status": "completed", "kind": "agentMessage", "text": text })
    }

    fn opening_queued_message(id: &str) -> Value {
        json!({
            "id": id, "turnId": "old", "status": "completed", "kind": "meshSent",
            "to": {"address": "local/peer"}, "receipt": {"status": "queued"},
            "message": {"id":"msg", "from":"local/chat", "to":"local/peer", "kind":"message", "text":"Queued message", "sentAt":"2026-01-01T00:00:00Z", "seq":1},
        })
    }

    #[test]
    fn even_a_complete_opening_buffer_waits_for_the_first_accepted_frame() {
        let mut client = Client::new(Box::new(crate::link::DetachedLink), "test", ClientId::new("window"));
        client.enable_opening_history();
        client.pending.clear();
        let key = ThreadKey::new("local", "chat");
        let mut transcript = Transcript::new();
        transcript.begin_reset();
        client.state.transcripts.insert(key.clone(), transcript);
        let position = json!({ "epoch": 1, "seq": 5 });
        client.on_result(Call::Read(key.clone()), json!({
            "items": [opening_message("latest", "new", "Latest")],
            "position": position, "cursor": "history:latest",
        }));
        let buffer = client.pending.drain().next().unwrap().1;
        client.on_result(buffer, json!({
            "items": [opening_message("buffer", "middle", "Buffer")],
            "position": position, "cursor": "history:buffer",
        }));
        assert!(client.state.transcripts[&key].opening_viewport_pending());
        client.older_history(&key);
        assert!(client.pending.is_empty(), "the third read waits even at a complete turn boundary");
        assert!(client.history_viewport_ready(&key));
        client.older_history(&key);
        assert!(matches!(client.pending.drain().next().unwrap().1, Call::ReadOlder(..)));
    }

    #[test]
    fn a_failed_seek_preserves_a_held_completion_before_the_next_prompt() {
        let (mut client, key) = opening_older_fixture(opening_message("old-end", "old", "Opening"));
        let emit = |client: &mut Client, seq, value| {
            client.state.transcripts.get_mut(&key).unwrap().apply(&ThreadEventParams {
                thread_id: key.thread.clone(), epoch: Epoch(1), seq: Seq(seq),
                event: ThreadEvent::ItemCompleted(hird_protocol::ItemEvent { item: serde_json::from_value(value).unwrap() }),
            }, seq);
        };
        emit(&mut client, 6, opening_message("recovered", "old", "Recovered"));
        client.focus_history_item(&key, "missing".into());
        let seek = client.pending.drain().find(|(_, call)| matches!(call, Call::ReadAround(..))).unwrap().1;
        emit(&mut client, 7, json!({
            "id": "next", "turnId": "next", "kind": "userMessage", "status": "completed",
            "parts": [{ "type": "text", "text": "Next prompt" }],
        }));
        client.on_error(seek, &ErrorObject::new(ErrorCode::InvalidParams, "This message is unavailable."));
        assert!(client.state.focus_item.is_none());
        assert!(client.state.transcripts[&key].opening_viewport_pending());
        assert!(client.pump_history_prefetch(client.history_prefetch_deadline().unwrap()));
        let older = client.pending.drain().next().unwrap().1;
        client.on_result(older, json!({
            "items": [opening_message("old-start", "old", "Older")], "position": { "epoch": 1, "seq": 5 },
        }));
        let t = &client.state.transcripts[&key];
        assert!(t.items().iter().map(|item| item.id.as_str()).eq(["old-start", "old-end", "recent", "recovered", "next"]));
        assert_eq!(t.message_arrivals, 2);
        assert!(t.partial_head.is_none());
    }

    #[test]
    fn opening_restores_a_wake_outcome_when_its_anchor_arrives() {
        let (mut client, key) = opening_older_fixture(json!({
            "id": "wake-schedule:fixture", "turnId": "old", "status": "completed",
            "kind": "notice", "noticeKind": "info", "text": "Wake schedule finished",
            "details": { "type": "wakeSchedule", "scheduleId": "fixture", "state": "finished",
                "total": 1, "anchor": { "afterItemId": "call" } },
        }));
        let buffer = client.pending.drain().next().unwrap().1;
        client.on_result(buffer, json!({
            "items": [opening_message("later", "old", "Later"), opening_message("call", "old", "Call")],
            "position": { "epoch": 1, "seq": 5 },
        }));
        let transcript = &client.state.transcripts[&key];
        assert!(transcript.items().iter().map(|item| item.id.as_str()).eq(["call", "wake-schedule:fixture", "later", "recent"]));
        assert!(!transcript.history_away);
    }

    #[test]
    fn opening_preserves_delivery_hints_in_the_partial_turn() {
        let (client, key) = opening_older_fixture(opening_queued_message("old-end"));
        assert!(client.state.transcripts[&key].item(&"old-end".into()).is_some());
        assert_eq!(client.state.hints[&key].sent[&ItemId::new("old-end")].receipt.status, hird_protocol::ReceiptStatus::Queued);
    }

    #[test]
    fn an_unrelated_live_event_does_not_discard_delivery_hints_from_the_older_turn() {
        let (mut client, key) = opening_older_fixture(opening_message("old-end", "old", "Old"));
        let event = ThreadEventParams {
            thread_id: key.thread.clone(), epoch: Epoch(1), seq: Seq(6),
            event: ThreadEvent::ItemDelta(hird_protocol::ItemDeltaEvent {
                item_id: "recent".into(), field: hird_protocol::DeltaField::Text, delta: "!".into(),
            }),
        };
        client.state.hints.get_mut(&key).unwrap().apply(&event, 20);
        client.state.transcripts.get_mut(&key).unwrap().apply(&event, 20);
        let older = client.pending.drain().next().unwrap().1;
        client.on_result(older, json!({
            "items": [opening_queued_message("older-sent")],
            "position": {"epoch": 1, "seq": 5}, "newerCursor": "history-newer:old-end",
        }));
        let hints = &client.state.hints[&key];
        assert_eq!(hints.position, Some(event.position_after()));
        assert_eq!(hints.sent[&ItemId::new("older-sent")].receipt.status, hird_protocol::ReceiptStatus::Queued);
    }

    #[test]
    fn the_opening_prefetch_deduplicates_delayed_deltas_covered_by_its_snapshot() {
        let (mut client, key) = opening_older_fixture(opening_message("old-end", "old", "Old"));
        let older = client.pending.drain().next().unwrap().1;
        client.on_result(older, json!({
            "items": [opening_message("old-start", "old", "Old!")],
            "position": {"epoch": 1, "seq": 6}, "newerCursor": "history-newer:old-end",
        }));
        let event = ThreadEventParams {
            thread_id: key.thread.clone(), epoch: Epoch(1), seq: Seq(6),
            event: ThreadEvent::ItemDelta(hird_protocol::ItemDeltaEvent {
                item_id: "old-start".into(), field: hird_protocol::DeltaField::Text, delta: "!".into(),
            }),
        };
        let t = client.state.transcripts.get_mut(&key).unwrap();
        assert!(!t.apply(&event, 20));
        assert!(matches!(&t.item(&"old-start".into()).unwrap().body, ItemBody::AgentMessage(message) if message.text == "Old!"));
    }

    #[test]
    fn a_covered_receipt_event_does_not_resurrect_an_older_delivery_hint() {
        let (mut client, key) = opening_older_fixture(opening_queued_message("old-end"));
        let older = client.pending.drain().next().unwrap().1;
        let mut delivered = opening_queued_message("old-start");
        delivered["receipt"]["status"] = json!("delivered");
        client.on_result(older, json!({
            "items": [delivered], "position": {"epoch": 1, "seq": 7}, "newerCursor": "history-newer:old-end",
        }));
        let event = ThreadEventParams {
            thread_id: key.thread.clone(), epoch: Epoch(1), seq: Seq(6),
            event: ThreadEvent::ItemUpdated(hird_protocol::ItemUpdatedEvent {
                item: serde_json::from_value(opening_queued_message("old-start")).unwrap(), through_seq: None,
            }),
        };
        client.state.apply_thread_event(&key.target, &event);
        let hints = &client.state.hints[&key];
        assert_eq!(hints.position, Some(event.position_after()));
        assert!(!hints.sent.contains_key(&ItemId::new("old-start")));
    }

    #[test]
    fn a_seek_snapshot_does_not_cover_items_the_hint_observer_never_saw() {
        let (mut client, key) = opening_older_fixture(opening_message("old-end", "old", "Old"));
        client.pending.clear();
        client.state.transcripts.get_mut(&key).unwrap().begin_reset();
        client.on_result(Call::ReadAround(key.clone(), "focus".into()), json!({
            "items": [opening_message("focus", "old", "Focus")],
            "position": {"epoch": 1, "seq": 5}, "newerCursor": "history-newer:focus", "continuesTurn": true,
        }));
        let tail = client.pending.drain().next().unwrap().1;
        let mut delivered = opening_queued_message("old-end");
        delivered["receipt"]["status"] = json!("delivered");
        client.on_result(tail, json!({ "items": [delivered], "position": {"epoch": 1, "seq": 7} }));
        let event = ThreadEventParams {
            thread_id: key.thread.clone(), epoch: Epoch(1), seq: Seq(6),
            event: ThreadEvent::ItemUpdated(hird_protocol::ItemUpdatedEvent {
                item: serde_json::from_value(opening_queued_message("old-end")).unwrap(), through_seq: None,
            }),
        };
        client.state.apply_thread_event(&key.target, &event);
        let hints = &client.state.hints[&key];
        assert_eq!(hints.sent[&ItemId::new("old-end")].receipt.status, hird_protocol::ReceiptStatus::Queued);
        let t = &client.state.transcripts[&key];
        assert!(matches!(&t.item(&"old-end".into()).unwrap().body, ItemBody::MeshSent(sent)
            if sent.receipt.status == hird_protocol::ReceiptStatus::Delivered));
    }

    #[test]
    fn edits_to_the_background_turn_are_replayed_at_its_older_position() {
        let (mut client, key) = opening_older_fixture(opening_message("old-end", "old", "Old"));
        let edit = ThreadEventParams {
            thread_id: key.thread.clone(), epoch: Epoch(1), seq: Seq(6),
            event: ThreadEvent::ItemUpdated(hird_protocol::ItemUpdatedEvent {
                item: serde_json::from_value(opening_message("old-start", "old", "Edited")).unwrap(), through_seq: None,
            }),
        };
        let live = ThreadEventParams {
            thread_id: key.thread.clone(), epoch: Epoch(1), seq: Seq(7),
            event: ThreadEvent::ItemCompleted(hird_protocol::ItemEvent {
                item: serde_json::from_value(opening_message("live", "live", "Live")).unwrap(),
            }),
        };
        let t = client.state.transcripts.get_mut(&key).unwrap();
        t.apply(&edit, 20);
        t.apply(&live, 21);
        assert!(t.items().iter().map(|item| item.id.as_str()).eq(["old-end", "recent", "live"]));
        assert_eq!(t.message_arrivals, 1);

        let older = client.pending.drain().next().unwrap().1;
        client.on_result(older, json!({
            "items": [opening_message("old-start", "old", "Start")],
            "position": {"epoch": 1, "seq": 5}, "newerCursor": "history-newer:old-end",
        }));
        let t = &client.state.transcripts[&key];
        assert!(t.items().iter().map(|item| item.id.as_str()).eq(["old-start", "old-end", "recent", "live"]));
        assert!(matches!(&t.item(&"old-start".into()).unwrap().body, ItemBody::AgentMessage(message) if message.text == "Edited"));
        assert_eq!(t.message_arrivals, 1);
    }

    #[test]
    fn a_failed_opening_prefetch_leaves_older_history_available_to_scroll() {
        let (mut client, key) = opening_older_fixture(opening_message("old-end", "old", "Old"));
        let older = client.pending.drain().next().unwrap().1;
        client.on_error(older, &ErrorObject::new(ErrorCode::InternalError, "Transient fixture failure."));
        let t = &client.state.transcripts[&key];
        assert!(t.is_loaded() && !t.loading_older && t.opening_history.is_some());
        assert_eq!(t.older_cursor.as_deref(), Some("history:old-end"));
        assert_eq!(t.partial_head.as_ref().unwrap().as_str(), "old");
        assert!(client.errors.is_empty());
        assert!(client.history_viewport_ready(&key));
        client.older_history(&key);
        let retry = client.pending.drain().next().unwrap().1;
        assert!(matches!(&retry, Call::ReadOlder(k, _, false) if k == &key));
        let first_edge = json!({
            "items": [opening_message("mid", "old", "Mid")],
            "position": {"epoch": 1, "seq": 6}, "cursor": "history:mid", "continuesTurn": true,
        });
        client.on_result(retry, first_edge.clone());
        let tail = client.pending.drain().next().unwrap().1;
        client.on_error(tail, &ErrorObject::new(ErrorCode::InternalError, "Transient fixture failure."));
        let t = &client.state.transcripts[&key];
        assert_eq!(t.older_cursor.as_deref(), Some("history:old-end"));
        assert!(t.opening_retry_needed() && t.partial_head_label().is_some());

        client.older_history(&key);
        let retry = client.pending.drain().next().unwrap().1;
        client.on_result(retry, first_edge);
        let tail = client.pending.drain().next().unwrap().1;
        client.on_result(tail, json!({
            "items": [opening_message("start", "old", "Start!")], "position": {"epoch": 1, "seq": 7},
        }));
        let t = client.state.transcripts.get_mut(&key).unwrap();
        assert_eq!(t.partial_head_label(), None);
        assert!(t.older_cursor.is_none());
        let delta = |seq, id: &str| ThreadEventParams {
            thread_id: key.thread.clone(), epoch: Epoch(1), seq: Seq(seq),
            event: ThreadEvent::ItemDelta(hird_protocol::ItemDeltaEvent {
                item_id: id.into(), field: hird_protocol::DeltaField::Text, delta: "!".into(),
            }),
        };
        assert!(!t.apply(&delta(7, "start"), 20));
        assert!(t.apply(&delta(8, "mid"), 21));
        assert!(matches!(&t.item(&"start".into()).unwrap().body, ItemBody::AgentMessage(m) if m.text == "Start!"));
        assert!(matches!(&t.item(&"mid".into()).unwrap().body, ItemBody::AgentMessage(m) if m.text == "Mid!"));
    }

    #[test]
    fn an_opening_without_an_accepted_frame_after_the_deadline_advances() {
        let mut client = Client::new(Box::new(crate::link::DetachedLink), "test", ClientId::new("window"));
        client.enable_opening_history();
        client.pending.clear();
        let key = ThreadKey::new("wsl", "worker");
        let mut t = Transcript::new();
        t.begin_reset();
        client.state.transcripts.insert(key.clone(), t);
        let item = |id: &str| opening_message(id, "turn", id);
        let position = json!({ "epoch": 1, "seq": 157 });

        client.on_result(Call::Read(key.clone()), json!({
            "items": [item("end")], "position": position,
            "cursor": "history:end", "continuesTurn": true, "prompts": [],
        }));
        let t = &client.state.transcripts[&key];
        assert!(t.is_loaded());
        assert_eq!(t.items()[0].id.as_str(), "end");
        assert_eq!(t.partial_head.as_ref().unwrap().as_str(), "turn");

        let buffer = client.pending.drain().next().unwrap().1;
        client.on_result(buffer, json!({
            "items": [item("middle")], "position": position,
            "cursor": "history:middle", "continuesTurn": true,
        }));
        let t = &client.state.transcripts[&key];
        assert!(t.items().iter().map(|item| item.id.as_str()).eq(["middle", "end"]));
        assert_eq!(t.older_cursor.as_deref(), Some("history:middle"));
        assert_eq!(t.message_arrivals, 0);
        assert_eq!(t.partial_head.as_ref().unwrap().as_str(), "turn");
        assert!(client.pending.is_empty());

        let fallback = client.history_prefetch_deadline().unwrap();
        assert!(!client.pump_history_prefetch(fallback - std::time::Duration::from_nanos(1)));
        client.older_history(&key);
        assert!(client.pending.is_empty());
        assert!(client.pump_history_prefetch(fallback), "a missing frame cannot stall continuation");
        let continuation = client.pending.drain().next().unwrap().1;
        client.on_result(continuation, json!({
            "items": [item("start")], "position": position,
        }));
        let t = &client.state.transcripts[&key];
        assert!(t.items().iter().map(|item| item.id.as_str()).eq(["start", "middle", "end"]));
        assert_eq!(t.message_arrivals, 0);
        assert!(t.partial_head.is_none());
        assert!(client.pending.is_empty() && client.errors.is_empty());
    }
}

#[cfg(test)]
mod voice_tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;
    use hird_protocol::StreamId;

    #[derive(Default)]
    struct Wire {
        sent: Vec<Message>,
        data: Vec<(StreamId, Vec<u8>)>,
        inbox: std::collections::VecDeque<Message>,
    }

    struct Recording(Rc<RefCell<Wire>>);

    impl crate::link::HubLink for Recording {
        fn send(&mut self, message: Message) {
            self.0.borrow_mut().sent.push(message);
        }
        fn poll(&mut self) -> Option<Message> {
            self.0.borrow_mut().inbox.pop_front()
        }
        fn send_data(&mut self, stream: StreamId, bytes: Vec<u8>) {
            self.0.borrow_mut().data.push((stream, bytes));
        }
    }

    #[test]
    fn deliberate_exit_waits_for_an_acknowledgement_of_each_transcript_release() {
        let wire = Rc::new(RefCell::new(Wire::default()));
        let mut client = Client::new_for_run(Box::new(Recording(wire.clone())), "test", ClientId::new("window"), "owned".into());
        for (target, thread) in [("pc", "selected"), ("remote", "cached")] {
            let key = ThreadKey::new(TargetId::new(target), ThreadId::new(thread));
            client.state.transcripts.insert(key, crate::transcript::Transcript::new());
        }
        assert_eq!(wire.borrow().sent.len(), 1);
        for id in [3, 2] {
            wire.borrow_mut().inbox.push_back(Message::Response { id: RpcId::Number(id), result: json!({}) });
        }
        assert!(client.release_views_on_exit(std::time::Duration::from_millis(100)));
        let wire = wire.borrow();
        let mut routed = wire.sent.iter().skip(1).map(|m| match m {
            Message::Request { method, params, .. } => {
                assert_eq!(method, attach::names::REQUEST);
                assert_eq!(params["method"], "thread/unsubscribe");
                (params["target"].as_str().unwrap(), params["params"]["threadId"].as_str().unwrap())
            }
            other => panic!("expected a routed release, got {other:?}"),
        }).collect::<Vec<_>>();
        routed.sort();
        assert_eq!(routed, [("pc", "selected"), ("remote", "cached")]);
        assert!(wire.inbox.is_empty());
    }

    #[test]
    fn a_live_view_refused_by_the_view_journal_can_still_read_history() {
        let wire = Rc::new(RefCell::new(Wire::default()));
        let mut client = Client::new(Box::new(Recording(wire.clone())), "test", ClientId::new("window"));
        let key = ThreadKey::new(TargetId::new("pc"), ThreadId::new("history"));
        client.state.transcripts.insert(key.clone(), crate::transcript::Transcript::new());
        client.subscribe(&key);
        client.on_error(Call::Subscribe(key.clone()), &ErrorObject::new(
            ErrorCode::Unknown("retention_journal_unavailable".into()),
            "The hub could not verify this view's protection.",
        ));
        let sent = &wire.borrow().sent;
        assert_eq!(sent.len(), 3);
        let Message::Request { params, .. } = &sent[2] else { panic!("expected a history read") };
        assert_eq!(params["target"], "pc");
        assert_eq!(params["method"], "thread/read");
        assert_eq!(params["params"]["threadId"], "history");
        assert!(client.pending.values().any(|call| matches!(call, Call::Read(k) if k == &key)));
    }

    /// A descriptor whose instance transcribes (`ready`) or has a voice surface that is not ready.
    fn transcribing(instance: &str, name: &str, ready: bool) -> hird_protocol::ProviderDescriptor {
        let (caps, offer) = if ready {
            (json!(["transcription"]), json!({ "format": { "format": "pcm16le", "sampleRate": 16000, "channels": 1 } }))
        } else {
            (json!([]), json!({ "unavailable": format!("{name} needs a sign-in.") }))
        };
        serde_json::from_value(json!({ "instance": instance, "kind": "fake", "displayName": name, "backend": "sdk",
            "store": { "key": null }, "status": "ready", "capabilities": caps, "revision": 1, "transcription": offer })).unwrap()
    }

    /// Adds a connected target with these instances.
    pub(crate) fn add_target(client: &mut Client, id: &str, name: &str, providers: Vec<hird_protocol::ProviderDescriptor>) {
        use hird_protocol::attach::{ConnectionState, ConnectionStatus, LocalTransport, TargetEntry, TargetTransport};
        let mut entries: Vec<TargetEntry> = client.state.targets.iter().map(|t| t.entry.clone()).collect();
        entries.push(TargetEntry {
            id: TargetId::new(id),
            name: hird_protocol::TargetName::new(name),
            transport: TargetTransport::Local(LocalTransport {}),
            enabled: true,
            state: ConnectionState { status: ConnectionStatus::Connected, detail: None, daemon: None, update: None },
            default_tier: None,
            previous_ssh: None,
        });
        client.state.set_targets(entries);
        client.state.apply_providers(&TargetId::new(id), providers, true);
    }

    fn setup(voice: bool) -> (Client, Rc<RefCell<Wire>>, ThreadKey) {
        let wire = Rc::new(RefCell::new(Wire::default()));
        let mut client = Client::new(Box::new(Recording(wire.clone())), "test", ClientId::new("window"));
        let key = ThreadKey::new(TargetId::new("box"), ThreadId::new("t1"));
        let mut transcript = crate::transcript::Transcript::new();
        transcript.effective = Some(serde_json::from_value(json!({ "capabilities": [], "imageInput": "unknown" })).unwrap());
        client.state.transcripts.insert(key.clone(), transcript);
        add_target(&mut client, "box", "Box", vec![transcribing("pi_one", "Alpha", voice)]);
        wire.borrow_mut().sent.clear();
        (client, wire, key)
    }

    /// The thread's composer.
    fn thread(key: &ThreadKey) -> crate::attachments::DraftRef {
        crate::attachments::DraftRef::Thread(key.clone())
    }

    /// A `hub/voice/start` answer from the hub.
    fn opened(target: &str, stream: u64, credit: u64) -> Value {
        json!({ "target": target, "instance": "pi_one", "label": "Alpha on Box", "stream": stream, "initialCredit": credit,
                "format": { "format": "pcm16le", "sampleRate": 16000, "channels": 1 } })
    }

    fn last_request(wire: &Rc<RefCell<Wire>>, method: &str) -> (RpcId, Value) {
        wire.borrow().sent.iter().rev().find_map(|m| match m {
            Message::Request { id, method: m, params } if m == method => Some((id.clone(), params.clone())),
            _ => None,
        }).unwrap_or_else(|| panic!("no {method}"))
    }

    fn deliver(client: &mut Client, wire: &Rc<RefCell<Wire>>, message: Message) {
        wire.borrow_mut().inbox.push_back(message);
        client.pump();
    }

    /// A phone that reattached in the background and came to the front before the hub answered
    /// its hello: the hub holds `background: true` from that hello and withholds every live
    /// transcript event, so the attach sends the change, ahead of the resubscriptions.
    #[test]
    fn coming_to_the_front_during_the_hello_tells_the_hub() {
        let (mut client, wire, key) = setup(false);
        let targets: Vec<_> = client.state.targets.iter().map(|t| t.entry.clone()).collect();
        let visibility = |wire: &Rc<RefCell<Wire>>| wire.borrow().sent.iter().filter_map(|m| match m {
            Message::Request { method, params, .. } if method == attach::names::CLIENT_VISIBILITY => Some(params["background"].clone()),
            _ => None,
        }).collect::<Vec<_>>();
        client.set_background(true);
        client.rebind(Box::new(Recording(wire.clone())));
        let (hello, params) = last_request(&wire, attach::names::HELLO);
        assert_eq!(params["background"], true);
        client.set_background(false);
        assert!(visibility(&wire).is_empty(), "not attached: only the flag moves");
        deliver(&mut client, &wire, Message::Response { id: hello, result: json!({ "build": "test", "targets": targets }) });
        assert_eq!(visibility(&wire), [json!(false)], "the hub learns the app is in front");
        {
        let guard = wire.borrow();
        let sent = &guard.sent;
        let at = |pred: &dyn Fn(&Message) -> bool| sent.iter().position(pred);
        let vis = at(&|m| matches!(m, Message::Request { method, .. } if method == attach::names::CLIENT_VISIBILITY)).unwrap();
        if let Some(sub) = at(&|m| matches!(m, Message::Request { params, .. } if params["params"]["threadId"] == key.thread.as_str()
            && params["method"] == m::THREAD_SUBSCRIBE)) {
            assert!(vis < sub, "before the transcript is subscribed again");
        }
        }

        // Unchanged since the hello: nothing extra.
        wire.borrow_mut().sent.clear();
        client.rebind(Box::new(Recording(wire.clone())));
        let (hello, params) = last_request(&wire, attach::names::HELLO);
        assert!(params.get("background").is_none_or(Value::is_null));
        deliver(&mut client, &wire, Message::Response { id: hello, result: json!({ "build": "test", "targets": targets }) });
        assert!(visibility(&wire).is_empty());
    }

    fn setup_call(call: bool) -> (Client, Rc<RefCell<Wire>>, ThreadKey) {
        let (mut client, wire, key) = setup(false);
        if call {
            let t = client.state.transcripts.get_mut(&key).unwrap();
            t.effective.as_mut().unwrap().capabilities.push(hird_protocol::Capability::VoiceCall);
        }
        (client, wire, key)
    }

    #[test]
    fn a_call_needs_the_capability_and_runs_one_at_a_time() {
        let (mut client, wire, key) = setup_call(false);
        assert!(client.voice_call_start(&key, "v=offer".into(), None).is_err());
        assert!(wire.borrow().sent.is_empty());
        let (mut client, _, key) = setup_call(true);
        assert!(client.voice_call_start(&key, " ".into(), None).is_err(), "an offer is needed");
        assert!(client.voice_call_start(&key, "v=offer".into(), None).is_ok());
        assert!(client.voice_call_start(&key, "v=offer".into(), None).is_err(), "one call per window");
    }

    #[test]
    fn a_resume_snapshot_is_metadata_only_and_is_used_on_explicit_start() {
        let (mut client, wire, key) = setup_call(true);
        deliver(&mut client, &wire, Message::notification(attach::names::VOICE_CALL_RESUMABLE, json!([
            {"target": "box", "threadId": "t1", "callId": "old", "providerEnded": false}
        ])));
        assert!(client.voice_call_resumable(&key));
        assert_eq!(client.voice_call_resume_status(&key), Some("Ongoing call · Call again to resume"));
        assert!(client.voice_call().is_none());
        assert!(wire.borrow().sent.is_empty(), "discovery never starts a call");
        client.voice_call_start(&key, "v=new".into(), None).unwrap();
        let (id, params) = last_request(&wire, attach::names::VOICE_CALL_START);
        assert_eq!(params["resumeCallId"], "old");
        assert_eq!(params["sdpOffer"], "v=new");
        deliver(&mut client, &wire, Message::notification(attach::names::VOICE_CALL_RESUMABLE, json!([])));
        assert!(!client.voice_call_resumable(&key));
        deliver(&mut client, &wire, Message::Response { id, result: json!({"callId": "new"}) });
        client.voice_call_pause();
        assert!(client.voice_call().is_none());
        let (_, params) = last_request(&wire, attach::names::VOICE_CALL_PAUSE);
        assert_eq!(params, json!({"target":"box","callId":"new"}));
        assert!(!wire.borrow().sent.iter().any(|m| matches!(m, Message::Request { method, .. } if method == attach::names::VOICE_CALL_END)));
    }

    #[test]
    fn a_call_carries_the_language_only_where_the_thread_takes_one() {
        let (mut client, wire, key) = setup_call(true);
        client.voice_call_start(&key, "v=offer".into(), Some("pt-BR".into())).unwrap();
        let (_, params) = last_request(&wire, attach::names::VOICE_CALL_START);
        assert!(params.get("language").is_none(), "no voiceCallLanguage: nothing an older hirdd would ignore");

        let (mut client, wire, key) = setup_call(true);
        let t = client.state.transcripts.get_mut(&key).unwrap();
        t.effective.as_mut().unwrap().capabilities.push(hird_protocol::Capability::VoiceCallLanguage);
        client.voice_call_start(&key, "v=offer".into(), Some("pt-BR".into())).unwrap();
        let (_, params) = last_request(&wire, attach::names::VOICE_CALL_START);
        assert_eq!(params["language"], "pt-BR");
    }

    #[test]
    fn a_call_carries_the_offer_keeps_the_answer_and_the_words_and_ends_once() {
        let (mut client, wire, key) = setup_call(true);
        client.voice_call_start(&key, "v=offer".into(), None).unwrap();
        let (id, params) = last_request(&wire, attach::names::VOICE_CALL_START);
        assert_eq!(params["target"], "box");
        assert_eq!(params["threadId"], "t1");
        assert_eq!(params["sdpOffer"], "v=offer");
        assert!(params["opId"].is_string());
        assert_eq!(client.voice_call().unwrap().phase, crate::voice_call::CallPhase::Starting);
        deliver(&mut client, &wire, Message::Response { id, result: json!({ "callId": "c1" }) });
        assert_eq!(client.voice_call().unwrap().phase, crate::voice_call::CallPhase::Connecting);
        let note = |m: &str, p: Value| Message::notification(m, p);
        deliver(&mut client, &wire, note(attach::names::VOICE_CALL_ANSWER, json!({ "target": "box", "callId": "other", "sdpAnswer": "v=no" })));
        assert!(client.voice_call().unwrap().answer.is_none(), "another call's answer is not ours");
        deliver(&mut client, &wire, note(attach::names::VOICE_CALL_ANSWER, json!({ "target": "box", "callId": "c1", "sdpAnswer": "v=answer" })));
        deliver(&mut client, &wire, note(attach::names::VOICE_CALL_STATE, json!({ "target": "box", "callId": "c1", "state": "active" })));
        deliver(&mut client, &wire, note(attach::names::VOICE_CALL_TRANSCRIPT, json!({ "target": "box", "callId": "c1", "role": "user", "text": "run", "final": false })));
        deliver(&mut client, &wire, note(attach::names::VOICE_CALL_TRANSCRIPT, json!({ "target": "box", "callId": "c1", "role": "user", "text": "Run the tests.", "final": true })));
        let c = client.voice_call().unwrap();
        assert_eq!(c.answer.as_deref(), Some("v=answer"));
        assert_eq!(c.phase, crate::voice_call::CallPhase::Active);
        assert_eq!(c.transcript.len(), 1);
        assert_eq!(c.transcript[0].text, "Run the tests.");
        client.voice_call_end();
        client.voice_call_end();
        let ends = wire.borrow().sent.iter().filter(|m| matches!(m, Message::Request { method, .. } if method == attach::names::VOICE_CALL_END)).count();
        assert_eq!(ends, 1, "hung up once");
        let (_, end) = last_request(&wire, attach::names::VOICE_CALL_END);
        assert_eq!(end, json!({ "target": "box", "callId": "c1" }));
        deliver(&mut client, &wire, note(attach::names::VOICE_CALL_STATE, json!({ "target": "box", "callId": "c1", "state": "ended" })));
        assert!(client.voice_call().is_none());
        let outcome = client.take_voice_call_outcome().unwrap();
        assert_eq!(outcome.error, None);
        assert_eq!(outcome.transcript.len(), 1);
        assert!(client.take_voice_call_outcome().is_none());
        assert!(
            !wire.borrow().sent.iter().any(|m| matches!(m, Message::Request { method, .. } if method == attach::names::REQUEST)),
            "nothing is sent as a message by the window"
        );
    }

    #[test]
    fn hanging_up_while_starting_ends_the_call_once_it_has_an_id_and_a_failed_start_says_why() {
        let (mut client, wire, key) = setup_call(true);
        client.voice_call_start(&key, "v=offer".into(), None).unwrap();
        let (id, _) = last_request(&wire, attach::names::VOICE_CALL_START);
        client.voice_call_end();
        assert!(!wire.borrow().sent.iter().any(|m| matches!(m, Message::Request { method, .. } if method == attach::names::VOICE_CALL_END)));
        deliver(&mut client, &wire, Message::Response { id, result: json!({ "callId": "c9" }) });
        let (_, end) = last_request(&wire, attach::names::VOICE_CALL_END);
        assert_eq!(end["callId"], "c9");

        let (mut client, wire, key) = setup_call(true);
        client.voice_call_start(&key, "v=offer".into(), None).unwrap();
        let (id, _) = last_request(&wire, attach::names::VOICE_CALL_START);
        let error = ErrorObject { code: ErrorCode::OutcomeUnknown, message: "dropped".into(), data: None };
        deliver(&mut client, &wire, Message::Error { id: Some(id), error });
        let outcome = client.take_voice_call_outcome().unwrap();
        assert!(outcome.error.unwrap().contains("not tried again"), "an uncertain start is shown, never re-sent");
        assert_eq!(wire.borrow().sent.iter().filter(|m| matches!(m, Message::Request { method, .. } if method == attach::names::VOICE_CALL_START)).count(), 1);
    }

    #[test]
    fn a_ready_transcriber_anywhere_decides_whether_a_composer_can_dictate() {
        let (mut client, wire, key) = setup(false);
        let why = client.voice_start(&thread(&key), None).unwrap_err();
        assert!(why.contains("Alpha on Box: Alpha needs a sign-in."), "{why}");
        assert!(wire.borrow().sent.is_empty());
        let (mut client, _, key) = setup(true);
        assert!(client.voice_start(&thread(&key), None).is_ok());
        assert!(client.voice_start(&thread(&key), None).is_err(), "one dictation at a time");
    }

    #[test]
    fn another_targets_transcriber_serves_and_stop_goes_there() {
        let (mut client, wire, key) = setup(false);
        add_target(&mut client, "far", "wsl: Ubuntu", vec![transcribing("pi_claude", "Claude", true)]);
        client.voice_start(&thread(&key), None).unwrap();
        assert_eq!(client.dictation().unwrap().label, "Claude on wsl: Ubuntu");
        let (id, params) = last_request(&wire, attach::names::VOICE_START);
        assert_eq!(params["target"], "box", "the hub is told the composer, and chooses");
        let mut answer = opened("far", 9, 100);
        answer["instance"] = json!("pi_claude");
        answer["label"] = json!("Claude on wsl: Ubuntu");
        deliver(&mut client, &wire, Message::Response { id, result: answer });
        deliver(&mut client, &wire, Message::notification(attach::names::VOICE_TRANSCRIPT,
            json!({ "target": "box", "stream": 9, "text": "not ours", "final": false })));
        assert_eq!(client.dictation().unwrap().text, "", "a stream of another target is not this one");
        client.voice_stop();
        let (_, stop) = last_request(&wire, attach::names::VOICE_STOP);
        assert_eq!(stop["target"], "far");
    }

    #[test]
    fn a_new_thread_draft_can_dictate_without_a_target() {
        let (mut client, wire, _) = setup(true);
        let id = client.blank_thread();
        let draft = crate::attachments::DraftRef::New(id);
        client.voice_start(&draft, None).unwrap();
        let (_, params) = last_request(&wire, attach::names::VOICE_START);
        assert!(params.get("target").is_none() && params.get("threadId").is_none(), "{params}");
        assert_eq!(client.dictation().unwrap().key, draft);
    }

    /// The bytes of `n` samples of a ramp, `pcm16le`.
    fn ramp(n: i16) -> Vec<u8> {
        (0..n).flat_map(|i| i.wrapping_mul(300).to_le_bytes()).collect()
    }

    #[test]
    fn a_remote_window_sends_ima_adpcm_where_the_hub_decodes_it_and_counts_encoded_bytes() {
        let (mut client, wire, key) = setup(true);
        client.set_compact_audio(true);
        client.voice_start(&thread(&key), None).unwrap();
        let (id, params) = last_request(&wire, attach::names::VOICE_START);
        assert_eq!(params["encodings"], json!(["opus", "imaAdpcm"]), "Opus first, where it can carry the format");
        client.voice_audio(&ramp(11));
        let mut answer = opened("box", 3, 4);
        answer["encoding"] = json!("imaAdpcm");
        deliver(&mut client, &wire, Message::Response { id, result: answer });
        // Credit 4 (encoded bytes): 8 samples go, 3 wait.
        assert_eq!(wire.borrow().data.len(), 1);
        assert_eq!(wire.borrow().data[0].1.len(), 4);
        client.voice_stop();
        let (_, stop) = last_request(&wire, attach::names::VOICE_STOP);
        assert_eq!(stop["bytes"], 6, "4 sent, then 3 samples and a padded half byte");
        deliver(&mut client, &wire, Message::notification(m::STREAM_CREDIT, json!({ "stream": 3, "bytes": 100 })));
        let sent: usize = wire.borrow().data.iter().map(|(_, b)| b.len()).sum();
        assert_eq!(sent, 6);
        let wire_bytes: Vec<u8> = wire.borrow().data.iter().flat_map(|(_, b)| b.clone()).collect();
        let back = hird_protocol::adpcm::Decoder::new().decode(&wire_bytes);
        assert_eq!(back.len(), 24, "12 samples: the 11 and the padding");

        // A hub that does not decode answers without `encoding`: plain PCM.
        let (mut client, wire, key) = setup(true);
        client.set_compact_audio(true);
        client.voice_start(&thread(&key), None).unwrap();
        let (id, _) = last_request(&wire, attach::names::VOICE_START);
        client.voice_audio(&ramp(2));
        deliver(&mut client, &wire, Message::Response { id, result: opened("box", 3, 100) });
        assert_eq!(wire.borrow().data, vec![(StreamId(3), ramp(2))]);
        // A local window asks for nothing.
        let (mut client, wire, key) = setup(true);
        client.voice_start(&thread(&key), None).unwrap();
        let (_, params) = last_request(&wire, attach::names::VOICE_START);
        assert!(params.get("encodings").is_none(), "{params}");
    }

    #[test]
    fn queue_during_reconnect_is_dispatched_once_after_a_verified_hello() {
        let (mut c, wire, key) = setup(false);
        c.state.transcripts.get_mut(&key).unwrap().control = Some(hird_protocol::Control::Free);
        c.expect_hub(Some("same".into()));
        c.state.hub.hub_id = Some("same".into());
        c.state.hub.attached = true;
        c.set_link_checking(true);
        c.state.drafts.insert(key.clone(), crate::state::Draft { text: "first".into(), ..Default::default() });
        assert!(!c.send_now(&key));
        assert!(c.send(&key));
        c.connection_lost();
        c.state.drafts.insert(key.clone(), crate::state::Draft { text: "next".into(), ..Default::default() });
        assert!(!c.send(&key));
        let count = || wire.borrow().sent.iter().filter(|m| matches!(m, Message::Request { params, .. }
            if params["method"] == "turn/start")).count();
        assert_eq!(count(), 0);
        let targets: Vec<_> = c.state.targets.iter().map(|t| t.entry.clone()).collect();
        for _ in 0..2 {
            c.rebind(Box::new(Recording(wire.clone())));
            let (id, _) = last_request(&wire, attach::names::HELLO);
            deliver(&mut c, &wire, Message::Response { id, result: json!({ "build":"test", "hubId":"same", "targets":targets }) });
            assert_eq!(count(), 1);
            assert_eq!(c.state.drafts[&key].text, "next");
        }
        settle_request(&wire);
    }

    #[test]
    fn queue_during_a_probe_waits_for_progress_then_sends_once() {
        let (mut c, wire, key) = setup(false);
        c.state.hub.attached = true;
        c.state.hub.hub_id = Some("same".into());
        c.state.transcripts.get_mut(&key).unwrap().control = Some(hird_protocol::Control::Free);
        c.set_link_checking(true);
        c.state.drafts.insert(key.clone(), crate::state::Draft { text: "held".into(), ..Default::default() });
        assert!(c.send(&key));
        assert!(wire.borrow().sent.is_empty());
        c.set_link_checking(false);
        c.set_link_checking(false);
        assert_eq!(wire.borrow().sent.len(), 1);
        assert_eq!(last_request(&wire, attach::names::REQUEST).1["method"], "turn/start");
    }

    #[test]
    fn diagnostic_reports_require_consent_and_a_closed_event_vocabulary() {
        let (mut c, wire, _) = setup(false);
        c.state.hub.attached = true;
        let report = json!({"requestId":1,"events":[{"atMs":1,"kind":"probe","value":2,"detail":0}]});
        c.report_diagnostics(&report);
        c.on_notification("hub/diagnostics/config", json!({"enabled":true}));
        c.report_diagnostics(&report);
        c.on_notification("hub/diagnostics/request", json!({"requestId":1}));
        let mut invalid = report.clone();
        invalid["events"][0]["text"] = json!("forbidden");
        c.report_diagnostics(&invalid);
        assert!(wire.borrow().sent.is_empty());
        c.report_diagnostics(&report);
        c.report_diagnostics(&report);
        assert_eq!(wire.borrow().sent, [Message::notification("hub/diagnostics/events", report)]);
    }

    /// A Send whose answer was lost: after the reattach the window asks `op/settle` (P618).
    fn lost_send() -> (Client, Rc<RefCell<Wire>>, ThreadKey, OpId) {
        let (mut client, wire, key) = setup(false);
        client.state.drafts.insert(key.clone(), crate::state::Draft { text: "hello".into(), ..Default::default() });
        client.state.transcripts.get_mut(&key).unwrap().control = Some(hird_protocol::Control::Free);
        assert!(client.send(&key), "sent");
        let (_, sent) = last_request(&wire, attach::names::REQUEST);
        let op = OpId::new(sent["params"]["opId"].as_str().unwrap());
        client.rebind(Box::new(Recording(wire.clone())));
        let state = |c: &Client| c.state.transcripts[&key].pending()[0].state.clone();
        assert_eq!(state(&client), crate::sending::SendState::Unknown);
        let targets: Vec<_> = client.state.targets.iter().map(|t| t.entry.clone()).collect();
        let (hello, _) = last_request(&wire, attach::names::HELLO);
        deliver(&mut client, &wire, Message::Response { id: hello, result: json!({ "build": "test", "targets": targets }) });
        (client, wire, key, op)
    }

    fn settle_request(wire: &Rc<RefCell<Wire>>) -> (RpcId, Value) {
        wire.borrow().sent.iter().rev().find_map(|m| match m {
            Message::Request { id, method, params } if method == attach::names::REQUEST && params["method"] == m::OP_SETTLE => Some((id.clone(), params.clone())),
            _ => None,
        }).expect("an op/settle")
    }

    #[test]
    fn a_send_whose_answer_was_lost_is_settled_after_the_reattach_never_sent_again() {
        let (mut client, wire, key, op) = lost_send();
        let (id, settle) = settle_request(&wire);
        assert_eq!(settle["target"], "box");
        assert_eq!(settle["params"], json!({ "opId": op, "method": "turn/start" }));
        let turn_starts = wire.borrow().sent.iter().filter(|m| matches!(m, Message::Request { params, .. } if params["method"] == "turn/start")).count();
        assert_eq!(turn_starts, 1, "never sent again");
        // It never arrived, and now never will: Retry is offered.
        deliver(&mut client, &wire, Message::Response { id, result: json!({ "state": "fenced" }) });
        let p = client.state.transcripts[&key].pending()[0].clone();
        assert!(matches!(p.state, crate::sending::SendState::Failed(_)), "{:?}", p.state);
        assert!(p.can_retry());

        // It ran: the bubble is an ordinary sent message.
        let (mut client, wire, key, _) = lost_send();
        let (id, _) = settle_request(&wire);
        deliver(&mut client, &wire, Message::Response { id, result: json!({ "state": "done", "result": { "turnId": "turn-9" } }) });
        let p = client.state.transcripts[&key].pending()[0].clone();
        assert_eq!(p.state, crate::sending::SendState::Sent);
        assert_eq!(p.turn.as_ref().map(|t| t.as_str()), Some("turn-9"));

        // An older hirdd: unchanged, and not asked again on this connection.
        let (mut client, wire, key, _) = lost_send();
        let (id, _) = settle_request(&wire);
        deliver(&mut client, &wire, Message::Error { id: Some(id), error: ErrorObject::new(ErrorCode::MethodNotFound, "no") });
        assert_eq!(client.state.transcripts[&key].pending()[0].state, crate::sending::SendState::Unknown);
    }

    #[test]
    fn opus_goes_in_whole_20_ms_packets_and_credit_counts_the_pcm_they_decode_to() {
        let (mut client, wire, key) = setup(true);
        client.set_compact_audio(true);
        client.voice_start(&thread(&key), None).unwrap();
        let (id, _) = last_request(&wire, attach::names::VOICE_START);
        // 1.5 frames of 16 kHz audio (a frame is 320 samples, 640 bytes).
        client.voice_audio(&ramp(480));
        let mut answer = opened("box", 3, 640 * 4);
        answer["encoding"] = json!("opus");
        deliver(&mut client, &wire, Message::Response { id, result: answer });
        let sent = |w: &Rc<RefCell<Wire>>| w.borrow().data.iter().map(|(_, b)| b.clone()).collect::<Vec<_>>().concat();
        let mut decoder = hird_protocol::opus_stream::Decoder::new(16_000).unwrap();
        assert_eq!(decoder.push(&sent(&wire)).unwrap().len(), 640, "one whole frame now; the half waits");
        client.voice_stop();
        let (_, stop) = last_request(&wire, attach::names::VOICE_STOP);
        assert_eq!(stop["bytes"], 1280, "the padded last frame counts whole");
        let all = sent(&wire);
        assert!(all.len() < 300, "{} bytes for 40 ms of audio", all.len());
        let mut decoder = hird_protocol::opus_stream::Decoder::new(16_000).unwrap();
        assert_eq!(decoder.push(&all).unwrap().len(), 1280);
    }

    #[test]
    fn a_dictation_survives_a_lost_connection_and_starts_again_with_the_whole_recording() {
        let (mut client, wire, key) = setup(true);
        client.voice_start(&thread(&key), Some("pt-BR".into())).unwrap();
        let (id, first) = last_request(&wire, attach::names::VOICE_START);
        deliver(&mut client, &wire, Message::Response { id, result: opened("box", 3, 4) });
        client.voice_audio(b"0123456789");
        deliver(&mut client, &wire, Message::notification(attach::names::VOICE_TRANSCRIPT,
            json!({ "target": "box", "stream": 3, "text": "old words", "final": false })));
        // The link drops: nothing ends, the recording goes on.
        client.rebind(Box::new(Recording(wire.clone())));
        let d = client.dictation().expect("the dictation waits");
        assert!(d.suspended);
        assert_eq!(d.text, "old words", "the words so far stay until new ones replace them");
        assert!(client.take_dictation_outcome().is_none());
        client.voice_audio(b"ab");
        client.voice_stop();
        assert_eq!(wire.borrow().sent.iter().filter(|m| matches!(m, Message::Request { method, .. } if method == attach::names::VOICE_START)).count(), 1,
            "nothing is started while detached");
        // Attached again: a new start (a new operation), then everything from the beginning.
        let (hello, _) = last_request(&wire, attach::names::HELLO);
        wire.borrow_mut().data.clear();
        deliver(&mut client, &wire, Message::Response { id: hello, result: json!({ "build": "test", "targets": [] }) });
        let (id, again) = last_request(&wire, attach::names::VOICE_START);
        assert_ne!(again["opId"], first["opId"]);
        assert_eq!(again["language"], "pt-BR");
        deliver(&mut client, &wire, Message::Response { id, result: opened("box", 5, 100) });
        assert_eq!(wire.borrow().data, vec![(StreamId(5), b"0123456789ab".to_vec())]);
        let (_, stop) = last_request(&wire, attach::names::VOICE_STOP);
        assert_eq!(stop, json!({ "target": "box", "stream": 5, "bytes": 12 }));
        deliver(&mut client, &wire, Message::notification(attach::names::VOICE_TRANSCRIPT,
            json!({ "target": "box", "stream": 5, "text": "all the words", "final": true })));
        deliver(&mut client, &wire, Message::notification(attach::names::VOICE_ENDED, json!({ "target": "box", "stream": 5 })));
        assert_eq!(client.take_dictation_outcome().unwrap().text, "all the words");

        // A cancel while detached ends it at once; nothing is started later.
        let (mut client, wire, key) = setup(true);
        client.voice_start(&thread(&key), None).unwrap();
        client.rebind(Box::new(Recording(wire.clone())));
        client.voice_cancel();
        assert!(client.dictation().is_none());
        let (hello, _) = last_request(&wire, attach::names::HELLO);
        deliver(&mut client, &wire, Message::Response { id: hello, result: json!({ "build": "test", "targets": [] }) });
        assert_eq!(wire.borrow().sent.iter().filter(|m| matches!(m, Message::Request { method, .. } if method == attach::names::VOICE_START)).count(), 1);
    }

    #[test]
    fn audio_waits_for_credit_and_stop_carries_the_byte_total() {
        let (mut client, wire, key) = setup(true);
        client.voice_start(&thread(&key), Some("pt-BR".into())).unwrap();
        let (id, params) = last_request(&wire, attach::names::VOICE_START);
        assert_eq!(params["target"], "box");
        assert_eq!(params["threadId"], "t1");
        assert!(params.get("instance").is_none(), "the thread has no summary here, so no own instance");
        assert_eq!(params["language"], "pt-BR");
        assert!(params["opId"].is_string());
        client.voice_audio(b"0123456789");
        assert!(wire.borrow().data.is_empty(), "no stream yet");
        deliver(&mut client, &wire, Message::Response { id, result: opened("box", 3, 4) });
        assert_eq!(wire.borrow().data, vec![(StreamId(3), b"0123".to_vec())]);
        assert_eq!(client.dictation().unwrap().phase, crate::voice::DictationPhase::Recording);
        client.voice_stop();
        let (_, stop) = last_request(&wire, attach::names::VOICE_STOP);
        assert_eq!(stop, json!({ "target": "box", "stream": 3, "bytes": 10 }));
        client.voice_audio(b"late");
        deliver(&mut client, &wire, Message::notification(m::STREAM_CREDIT, json!({ "stream": 3, "bytes": 100 })));
        assert_eq!(wire.borrow().data.last().unwrap(), &(StreamId(3), b"456789".to_vec()), "audio after stop is not sent");
        deliver(&mut client, &wire, Message::notification(attach::names::VOICE_TRANSCRIPT,
            json!({ "target": "box", "stream": 3, "text": "olá", "final": false })));
        assert_eq!(client.dictation().unwrap().text, "olá");
        deliver(&mut client, &wire, Message::notification(attach::names::VOICE_TRANSCRIPT,
            json!({ "target": "box", "stream": 3, "text": "olá mundo", "final": true })));
        assert_eq!(client.dictation().unwrap().text, "olá mundo", "replaced, not appended");
        assert!(client.take_dictation_outcome().is_none());
        deliver(&mut client, &wire, Message::notification(attach::names::VOICE_ENDED, json!({ "target": "box", "stream": 3 })));
        assert!(client.dictation().is_none());
        let outcome = client.take_dictation_outcome().unwrap();
        assert_eq!(outcome, crate::voice::DictationOutcome { key: thread(&key), text: "olá mundo".into(), error: None });
        assert!(client.take_dictation_outcome().is_none());
        assert!(
            !wire.borrow().sent.iter().any(|m| matches!(m, Message::Request { method, .. } if method == attach::names::REQUEST)),
            "the words are never sent as a message"
        );
    }

    #[test]
    fn cancel_while_starting_cancels_once_the_stream_is_known() {
        let (mut client, wire, key) = setup(true);
        client.voice_start(&thread(&key), None).unwrap();
        let (id, _) = last_request(&wire, attach::names::VOICE_START);
        client.voice_cancel();
        deliver(&mut client, &wire, Message::Response { id, result: opened("box", 5, 4) });
        let (_, cancel) = last_request(&wire, attach::names::VOICE_CANCEL);
        assert_eq!(cancel, json!({ "target": "box", "stream": 5 }));
        assert!(client.dictation().is_none());
        assert!(client.take_dictation_outcome().is_none(), "a cancel leaves no words");
    }

    #[test]
    fn a_failed_start_ends_with_the_reason_and_is_not_retried() {
        let (mut client, wire, key) = setup(true);
        client.voice_start(&thread(&key), None).unwrap();
        let (id, _) = last_request(&wire, attach::names::VOICE_START);
        deliver(&mut client, &wire, Message::Error { id: Some(id), error: ErrorObject::new(ErrorCode::OutcomeUnknown, "connection dropped") });
        let outcome = client.take_dictation_outcome().unwrap();
        assert!(outcome.error.unwrap().contains("may or may not"));
        let starts = wire.borrow().sent.iter().filter(|m| matches!(m, Message::Request { method, .. } if method == attach::names::VOICE_START)).count();
        assert_eq!(starts, 1);
    }

    /// A target whose instance offers every harness maintenance (P633).
    fn maintainable() -> (Client, Rc<RefCell<Wire>>, TargetId, InstanceId) {
        let wire = Rc::new(RefCell::new(Wire::default()));
        let mut client = Client::new(Box::new(Recording(wire.clone())), "test", ClientId::new("window"));
        let p = serde_json::from_value(json!({ "instance": "pi_one", "kind": "fake", "displayName": "Alpha", "backend": "daemon",
            "store": { "key": null }, "status": "needsAuth", "revision": 1,
            "capabilities": ["harnessSignIn", "harnessUpdate", "harnessDaemonRestart"],
            "maintenance": { "updateAvailable": "2.0", "daemonRunning": "1.0", "daemonInstalled": "2.0",
                "updateParts": [{ "part": "cli", "command": "fake update", "from": "1.0", "to": "2.0" }] } })).unwrap();
        add_target(&mut client, "box", "Box", vec![p]);
        wire.borrow_mut().sent.clear();
        (client, wire, TargetId::new("box"), InstanceId::new("pi_one"))
    }

    fn maintains(wire: &Rc<RefCell<Wire>>, method: &str) -> Vec<(RpcId, Value)> {
        wire.borrow().sent.iter().filter_map(|m| match m {
            Message::Request { id, params, .. } if params["method"] == method => Some((id.clone(), params["params"].clone())),
            _ => None,
        }).collect()
    }

    fn row(client: &Client) -> crate::settings::InstanceRow {
        crate::settings::providers_view(&client.state, &TargetId::new("box")).unwrap().rows.remove(0)
    }

    #[test]
    fn a_restart_is_confirmed_and_sent_again_with_a_new_op_id() {
        use hird_protocol::MaintenanceAction as A;
        let (mut client, wire, target, instance) = maintainable();
        assert_eq!(row(&client).offers.len(), 3);
        client.maintain_instance(&target, &instance, A::RestartDaemon, false);
        assert!(row(&client).offers.is_empty(), "no offer while a request is in flight");
        client.maintain_instance(&target, &instance, A::RestartDaemon, false);
        let sent = maintains(&wire, m::PROVIDER_INSTANCE_MAINTAIN);
        assert_eq!(sent.len(), 1, "a second click while in flight sends nothing");
        let (id, first) = sent[0].clone();
        assert_eq!(first["confirmed"], false);
        assert_eq!(first["action"], "restartDaemon");
        deliver(&mut client, &wire, Message::Response { id, result: json!({ "outcome": "needsConfirmation",
            "command": "fake daemon restart", "interrupts": [{ "threadId": "t9", "title": "Fix tests" }, { "threadId": "t8", "elsewhere": true }] }) });
        let confirm = client.state.maintain_confirm.clone().expect("the user is asked");
        assert_eq!(confirm.interrupt_lines(), ["Fix tests", "t8 · in use elsewhere"]);
        assert_eq!(confirm.command.as_deref(), Some("fake daemon restart"));
        assert_eq!(row(&client).offers.len(), 3, "nothing runs until the user confirms");
        client.confirm_maintenance();
        assert!(client.state.maintain_confirm.is_none());
        let sent = maintains(&wire, m::PROVIDER_INSTANCE_MAINTAIN);
        assert_eq!(sent.len(), 2);
        let (id, second) = sent[1].clone();
        assert_eq!(second["confirmed"], true);
        assert_eq!(second["action"], "restartDaemon");
        assert_ne!(first["opId"], second["opId"], "a confirmed request is a new operation");
        deliver(&mut client, &wire, Message::Response { id, result: json!({ "outcome": "done", "command": "fake daemon restart" }) });
        let line = row(&client).outcome.pop().unwrap();
        assert_eq!(line.text, "Daemon restart done.");
    }

    #[test]
    fn an_update_in_two_steps_is_confirmed_once_and_reports_each_step() {
        use hird_protocol::MaintenanceAction as A;
        let (mut client, wire, target, instance) = maintainable();
        client.maintain_instance(&target, &instance, A::Update, false);
        let (id, _) = maintains(&wire, m::PROVIDER_INSTANCE_MAINTAIN).remove(0);
        let steps = json!([
            { "part": "cli", "command": "fake update", "from": "1.0", "to": "2.0" },
            { "part": "daemon", "command": "fake daemon update", "from": "1.0", "to": "2.0", "interruptsWork": true },
        ]);
        deliver(&mut client, &wire, Message::Response { id, result: json!({ "outcome": "needsConfirmation",
            "interrupts": [{ "threadId": "t9", "title": "Fix tests" }], "steps": steps }) });
        let confirm = client.state.maintain_confirm.clone().expect("one confirmation for both steps");
        assert_eq!(confirm.step_lines(), ["1. CLI 1.0 → 2.0 · fake update", "2. daemon 1.0 → 2.0 · fake daemon update"]);
        assert!(confirm.interrupts_work());
        client.confirm_maintenance();
        let sent = maintains(&wire, m::PROVIDER_INSTANCE_MAINTAIN);
        assert_eq!(sent.len(), 2);
        let (id, params) = sent[1].clone();
        assert_eq!(params["confirmed"], true);
        deliver(&mut client, &wire, Message::Response { id, result: json!({ "outcome": "failed", "steps": [
            { "part": "cli", "command": "fake update", "outcome": "failed", "reason": "exit 1", "output": "no network" },
            { "part": "daemon", "command": "fake daemon update", "outcome": "notStarted" },
        ] }) });
        let lines: Vec<_> = row(&client).outcome.into_iter().map(|l| l.text).collect();
        assert_eq!(lines, ["CLI update failed: exit 1", "Daemon update not started: the step before it did not finish."]);
        assert_eq!(maintains(&wire, m::PROVIDER_INSTANCE_MAINTAIN).len(), 2, "nothing is sent again");
    }

    #[test]
    fn cancel_sends_nothing() {
        use hird_protocol::MaintenanceAction as A;
        let (mut client, wire, target, instance) = maintainable();
        client.maintain_instance(&target, &instance, A::Update, false);
        let (id, _) = maintains(&wire, m::PROVIDER_INSTANCE_MAINTAIN).remove(0);
        deliver(&mut client, &wire, Message::Response { id, result: json!({ "outcome": "needsConfirmation", "command": "fake update" }) });
        client.cancel_maintenance();
        assert!(client.state.maintain_confirm.is_none());
        assert_eq!(maintains(&wire, m::PROVIDER_INSTANCE_MAINTAIN).len(), 1);
        assert!(row(&client).outcome.is_empty());
    }

    #[test]
    fn a_lost_answer_is_uncertain_and_never_sent_again() {
        use hird_protocol::MaintenanceAction as A;
        let (mut client, wire, target, instance) = maintainable();
        client.maintain_instance(&target, &instance, A::Update, true);
        client.connection_lost();
        let r = row(&client);
        let line = r.outcome.last().cloned().unwrap();
        assert!(line.text.contains("not known whether it ran — nothing was sent again"), "{}", line.text);
        assert_eq!(maintains(&wire, m::PROVIDER_INSTANCE_MAINTAIN).len(), 1);
        // An `uncertain` answer from the target reads the same way.
        let (mut client, wire, target, instance) = maintainable();
        client.maintain_instance(&target, &instance, A::Update, true);
        let (id, _) = maintains(&wire, m::PROVIDER_INSTANCE_MAINTAIN).remove(0);
        deliver(&mut client, &wire, Message::Response { id, result: json!({ "outcome": "uncertain", "reason": "timed out" }) });
        let line = row(&client).outcome.pop().unwrap();
        assert!(line.text.starts_with("Update: not known"));
        assert_eq!(line.detail.as_deref(), Some("timed out"));
        assert_eq!(maintains(&wire, m::PROVIDER_INSTANCE_MAINTAIN).len(), 1);
        assert_eq!(row(&client).offers.len(), 3, "the user may try again by clicking");
    }

    #[test]
    fn a_sign_in_waits_for_its_code_and_the_notification_ends_it() {
        use hird_protocol::MaintenanceAction as A;
        let (mut client, wire, target, instance) = maintainable();
        client.maintain_instance(&target, &instance, A::SignIn, false);
        let (id, params) = maintains(&wire, m::PROVIDER_INSTANCE_MAINTAIN).remove(0);
        assert_eq!(params["action"], "signIn");
        deliver(&mut client, &wire, Message::Response { id, result: json!({ "outcome": "signInStarted",
            "url": "https://example.test/device", "userCode": "ABCD-1234", "acceptsCode": true }) });
        let r = row(&client);
        assert!(r.wants_code);
        let wait = r.outcome.last().cloned().unwrap().sign_in.unwrap();
        assert_eq!(wait.url.as_deref(), Some("https://example.test/device"));
        assert_eq!(wait.user_code.as_deref(), Some("ABCD-1234"));
        client.send_sign_in_code(&target, &instance, "  secret-code ");
        let sent = maintains(&wire, m::PROVIDER_INSTANCE_SIGN_IN_CODE);
        assert_eq!(sent.len(), 1);
        let (id, params) = sent[0].clone();
        assert_eq!(params["code"], "secret-code");
        assert_eq!(params["instance"], "pi_one");
        assert!(params["opId"].is_string());
        assert!(!row(&client).wants_code, "no second code while one is on its way");
        client.send_sign_in_code(&target, &instance, "again");
        assert_eq!(maintains(&wire, m::PROVIDER_INSTANCE_SIGN_IN_CODE).len(), 1);
        deliver(&mut client, &wire, Message::Response { id, result: json!({}) });
        assert!(!format!("{:?}", client.state.maintenance).contains("secret-code"), "the code is not kept");
        client.on_routed(RoutedNotification { target: target.clone(), method: m::PROVIDER_INSTANCE_MAINTENANCE.to_owned(),
            params: json!({ "instance": "pi_one", "action": "signIn", "outcome": "done" }) });
        assert_eq!(row(&client).outcome.pop().unwrap().text, "Sign-in done.");
    }

    #[test]
    fn a_sign_in_that_ended_before_its_answer_stays_ended() {
        use hird_protocol::MaintenanceAction as A;
        let (mut client, wire, target, instance) = maintainable();
        client.maintain_instance(&target, &instance, A::SignIn, false);
        let (id, _) = maintains(&wire, m::PROVIDER_INSTANCE_MAINTAIN).remove(0);
        // The end comes first (the answer waits for the operation log on the target)…
        client.on_routed(RoutedNotification { target: target.clone(), method: m::PROVIDER_INSTANCE_MAINTENANCE.to_owned(),
            params: json!({ "instance": "pi_one", "action": "signIn", "outcome": "failed", "reason": "it exited with code 1" }) });
        // …then the answer that it started: the end stays, and no code field is offered.
        deliver(&mut client, &wire, Message::Response { id, result: json!({ "outcome": "signInStarted",
            "url": "https://example.test/device", "acceptsCode": true }) });
        let r = row(&client);
        assert!(!r.wants_code);
        assert!(r.outcome.last().unwrap().text.starts_with("Sign-in failed"), "{:?}", r.outcome);
    }

    #[test]
    fn an_offline_target_offers_nothing() {
        use hird_protocol::attach::ConnectionStatus;
        let (mut client, _, target, _) = maintainable();
        let mut entries: Vec<_> = client.state.targets.iter().map(|t| t.entry.clone()).collect();
        entries[0].state.status = ConnectionStatus::Offline;
        client.state.set_targets(entries);
        let v = crate::settings::providers_view(&client.state, &target).unwrap();
        assert!(v.rows[0].offers.is_empty());
    }

}

/// A family operation whose outcome the user still has to see: accepted but not settled, or
/// unreadable. A settled operation (complete, stopped, never started) is not reopened on attach.
fn family_result_unsettled(status: &hird_protocol::ThreadFamilyStatus) -> bool {
    matches!(
        status,
        hird_protocol::ThreadFamilyStatus::Running
            | hird_protocol::ThreadFamilyStatus::NeedsReconciliation
            | hird_protocol::ThreadFamilyStatus::Unknown
    )
}
