//! The hub core: one task on the I/O thread that owns every target session, every attached
//! window, and the routing between them. Everything that can block runs on the store worker;
//! the core never waits for it — finished jobs come back as [`CoreEvent`]s.

mod attach_tunnel;
mod browser;
mod catalog_changes;
mod dashboards;
mod desktop;
mod diagnostics;
mod text_search;
mod host_update;
mod activity;
mod index_feed;
mod inbox;
mod notifications;
mod packed_index;
mod limits;
mod preview;
mod project_icon_generation;
mod retention;
mod retention_views;
mod ssh;
mod tailnet_log;
mod tailnet_migrate;
mod tailnet_plan;
mod tailnet_targets;
mod telemetry;
mod stream;
mod target_browser;
mod terminal;
mod transfer;
mod tunnel;
mod upload_preview;
mod uploads;
mod voice;
mod voice_call;
mod agent_call;
mod finish_notice;

use tunnel::TunnelOwner;
pub use uploads::UploadLimits;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use hird_protocol::attach::{
    self, ConnectionState, ConnectionStatus, DaemonSummary, DaemonUpdate, DaemonUpdatePhase, HelloParams, HelloResult, RoutedNotification, RoutedRequest,
    TargetEntry, TargetResult, TargetStateParams, TargetsAddParams, TargetsEnableParams, TargetsListResult,
    TargetsRemoveParams, TargetsUpdateDaemonParams, TargetsUpdateDaemonResult, TargetsUpdateParams,
};
use hird_protocol::dialect::{Inbound, PeerRequest};
use hird_protocol::flows::{FlowError, FlowStep, OpenThread, OpenThreadFlow, Opened, finish_page, read_older_page};
use hird_protocol::methods::{
    self, DaemonHandover, DiscoveryCapsMethod, MeshDeliver, MeshQuery, MeshReceipt, MeshRoster, MeshUsage, Ping, ProjectList, ProviderList, ThreadAck, ThreadKeep, ThreadLookup, ThreadSync, names,
};
use hird_protocol::rpc::{ErrorCode, ErrorObject, Message, RpcId};
use hird_protocol::session::{ClientSession, ReadyInfo, SessionEvent};
use hird_protocol::{
    ClientInfo, Control, DaemonHandoverParams, Epoch, HandoverState, HandoverWhen, Item, ItemBody, JournalPosition, MeshDeliverParams, MeshUsageParams, MeshMessage, MeshQueryParams, MeshReceiptParams,
    MeshRosterParams, MessageId, OpId, PageCursor, Receipt, ReceiptReason, ReceiptStatus, RequestState, RosterEntry, Seq,
    StreamCreditParams, StreamId, SubscribeMode, SubscribeReplay, SubscribeReset, SyncToken, TargetId, TargetName, ThreadAckParams,
    ThreadEvent, ThreadEventParams, ThreadId, ThreadReadParams, ThreadReadResult, ThreadState, ThreadSubscribeParams,
    ThreadSubscribeResult, ThreadSyncParams, ThreadSyncResult, ThreadUnsubscribeParams, ThreadRemovedParams, ThreadSummary,
};

use crate::cache::LiveState;
use crate::config::HubConfig;
use crate::conn::{ConnEvent, Outgoing, supervise};
use crate::load::{ControlLoad, ControlRequest, Histogram, WriterLoad};
use crate::protocol::{
    self as ext, BusyReasons, ConnectionStep, Draft, DraftKey, DraftsListResult, LookupHit, LookupParams, LookupResult, OperationRef,
    OperationsListResult, SettingsResult, SettingsUpdateParams, StatusResult, TargetLogResult, TargetRef, ThreadResetParams, UiStateSetParams,
};
use crate::find::{FindParams, Pager};
use crate::relay::{Accepted, receipt};
use crate::settings::{Settings, TargetDef, new_id};
use crate::pool::Pool;
use crate::worker::Worker;

/// One attached window.
pub(crate) type ClientKey = u64;

type Key = (TargetId, ThreadId);

/// How long a remote attach's streamed text is held when its hello does not say (P617).
const REMOTE_COALESCE_MS: u32 = 100;

#[derive(Debug)]
pub(crate) struct AckCandidate {
    key: Key,
    supervisor: u64,
    generation: u64,
    position: JournalPosition,
}

/// Internal holder of a blocked thread subscription. Attach clients are numbered from zero.
const NOTIFICATION_CLIENT: ClientKey = u64::MAX;

/// Attach DATA may carry sensitive content. Even debug-only event dumps
/// can report only its length.
pub(crate) struct ClientBytes(pub(crate) Vec<u8>);

impl std::fmt::Debug for ClientBytes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("ClientBytes").field(&self.0.len()).finish()
    }
}

/// Everything the core reacts to. Moved once through a channel; boxing the large variants
/// would only make every match clumsier.
#[allow(clippy::large_enum_variant)]
#[derive(Debug)]
pub(crate) enum CoreEvent {
    Activity(Result<attach::ActivityCounts, String>),
    NotificationAction(u64, String),
    /// Open on a finished thread's native notification (P629): the thread.
    FinishedOpen(Key),
    NotificationDestination(attach::NotificationOpen, Vec<Key>),
    PendingModes(TargetId, u64, Vec<hird_protocol::ThreadSetModeParams>),
    /// A window connected; `remote`: over Tailscale, admitted as this host's own login.
    /// Remote metadata carries the keepalive socket and current path (P620, P701).
    Attached { client: ClientKey, tx: crate::attach_writer::Sender, remote: Option<crate::tailnet::Remote> },
    /// Raw interactive input from a window.
    ClientData { client: ClientKey, stream: StreamId, bytes: ClientBytes, queued_at: Instant, permit: Option<tokio::sync::OwnedSemaphorePermit> },
    /// A message from a window.
    FromClient { client: ClientKey, message: Message, queued_at: Instant },
    LoadDumpFinished,
    /// A window went away.
    Detached { client: ClientKey, reason: crate::server::Disconnect },
    PeerPaths(crate::tailnet::PeerPaths),
    /// Something happened on a target connection (supervisor id, generation).
    Conn { target: TargetId, supervisor: u64, generation: u64, event: ConnEvent },
    /// A batch of a thread's events is committed.
    Committed { target: TargetId, thread: ThreadId, events: Vec<ThreadEventParams>, position: JournalPosition },
    /// The cache's durability barrier verified these candidate acknowledgements.
    AckCheckpoint(Result<Vec<AckCandidate>, String>),
    /// A thread's transcript was rebuilt from a snapshot.
    /// A thread's snapshot is in the cache. `serial`: the subscription that read it.
    Rebuilt { target: TargetId, thread: ThreadId, position: JournalPosition, serial: u64 },
    /// Answer a window's request.
    Reply { client: ClientKey, id: RpcId, outcome: Result<Value, ErrorObject> },
    /// A thread read the hub answered from its cache (P617); `None`: the target must answer it.
    CacheRead { client: ClientKey, id: RpcId, key: Key, params: Value, outcome: Option<Result<Value, String>> },
    ProjectIconsChanged { snapshot: attach::HubProjectIconListResult, notification: Option<Message> },
    /// `project/rename`s owed to connected targets (already marked sent) and name notices
    /// no window has shown (cross-machine-projects).
    ProjectNames { renames: Vec<crate::project_icons::NameRename>, notices: Vec<(i64, crate::project_icons::NameNotice)> },
    ProjectIconRead { client: ClientKey, id: RpcId, outcome: Result<Value, ErrorObject> },
    ProjectIconChunk { client: ClientKey, id: RpcId, outcome: Result<Value, ErrorObject> },
    FamilyStarted(Box<retention::StartResult>),
    FamilyFinished { cleanup: String, release: bool, deleted: bool },
    FamilyProgress(hird_protocol::attach::HubThreadFamilyUpdate),
    RetentionView(retention_views::Event),
    RetentionViewError(String),
    RetentionUpdate {
        update: retention::JournalUpdate,
        reply: retention::TargetReply,
    },
    RetentionTarget {
        target: TargetId,
        method: &'static str,
        input: Value,
        reply: retention::TargetReply,
    },
    /// A catalog reply, with an optional notice for the other windows.
    CatalogWindow { client: ClientKey, id: RpcId, outcome: Result<Value, ErrorObject>, changed: bool },
    /// A reply that, when it succeeded, every attached client hears about too (an import, P445).
    ReplyAndNotify { client: ClientKey, id: RpcId, outcome: Result<Value, ErrorObject>, notify: Message },
    /// A catalog response to the originating target.
    CatalogTarget { source: TargetId, generation: u64, id: RpcId, changed: bool, outcome: Result<Value, ErrorObject> },
    /// A self-settlement committed to the view store; acknowledge only after persistence.
    MeshSettled { source: TargetId, generation: u64, id: RpcId, outcome: Result<Option<ext::ThreadView>, ErrorObject> },
    IconGeneration(project_icon_generation::Event),
    /// A desktop session woke (docs/18-desktop.md).
    Desktop(desktop::Event),
    /// Send to every attached window.
    Broadcast(Message),
    /// A `mesh/relay` is stored (or recognised as a duplicate).
    RelayAccepted { source: TargetId, generation: u64, peer_id: RpcId, message: MeshMessage, accepted: Result<Accepted, String>, in_flight: u64 },
    /// Messages waiting for a destination that is now connected.
    Deliver { dest: TargetId, messages: Vec<MeshMessage>, in_flight: u64 },
    /// The recipient reported the final harness outcome for a relayed message.
    DeliveryReceipt {
        dest: TargetId,
        generation: u64,
        peer_id: RpcId,
        outcome: Result<Option<TargetId>, String>,
        params: MeshReceiptParams,
        in_flight: u64,
    },
    /// Receipts owed to sources (one that just connected, or that just became due).
    Receipts { receipts: Vec<(TargetId, MessageId, Receipt)>, in_flight: u64 },
    ProjectIconsRemoved { snapshot: attach::HubProjectIconListResult, receipts: Vec<(TargetId,MessageId,Receipt)>, in_flight:u64 },
    /// Undelivered-message notices to hand to their senders' targets now.
    Notices { deliveries: Vec<(TargetId, MeshMessage)>, in_flight: u64 },
    /// Pre-encoded reply frames (e.g. a packed listing page) ready to queue for `client`.
    PreencodedReply { client: ClientKey, kind: std::borrow::Cow<'static, str>, frames: Arc<[u8]> },
    /// The cached index of every target, searched for `hub/threads/find`.
    FindReady {
        client: ClientKey,
        id: RpcId,
        params: FindParams,
        hits: Vec<crate::find::RankedHit>,
        ambiguous: bool,
        summaries: HashMap<(TargetId, ThreadId), hird_protocol::ThreadSummary>,
    },
    TextDeadline(u64),
    TextReady { reply: text_search::Reply, result: Value },
    /// The cached index of every target, for an agent's `findThreads` / `listTargets`.
    MeshIndexError { source: TargetId, generation: u64, peer_id: RpcId, detail: String },
    /// A mesh query answered whole on the store worker (`listTargets`, `projectThreads`).
    MeshIndexAnswer { source: TargetId, generation: u64, peer_id: RpcId, outcome: Result<Value, ErrorObject> },
    MeshIndexReady {
        source: TargetId,
        generation: u64,
        peer_id: RpcId,
        query: hird_protocol::MeshQuery,
        hits: Vec<crate::find::RankedHit>,
        ambiguous: bool,
        summaries: HashMap<(TargetId, ThreadId), hird_protocol::ThreadSummary>,
        states: Vec<(TargetId, ThreadState)>,
        labels: Vec<(TargetId, crate::mesh::TargetLabels)>,
        unanswered: Vec<TargetId>,
    },
    /// The relay changed; how much is still in flight.
    InFlight(u64),
    /// A bounded batch of eligible PR-monitor candidates.
    SettleCandidates { epoch: String, candidates: Vec<Key> },
    /// View preferences changed in the durable store (D92): tell the windows, answer the
    /// window that asked (`one`: `hub/view/set`, else `hub/view/setMany`), and tell the
    /// targets which threads are kept.
    ViewsChanged { reply: Option<(ClientKey, RpcId, bool)>, views: Vec<crate::protocol::ThreadView> },
    /// Settled flags of a target's dashboard threads, read from the view store.
    DashboardSettled { target: TargetId, flags: Vec<(ThreadId, bool)> },
    /// The tag list changed (or a change was refused): answer the window that asked and, when
    /// it worked, tell every window the new list and the threads that lost a deleted tag.
    TagsChanged {
        client: ClientKey,
        id: RpcId,
        outcome: Result<Value, ErrorObject>,
        tags: Vec<crate::protocol::ThreadTag>,
        views: Vec<crate::protocol::ThreadView>,
    },
    /// Checkpoint done; answer `hub/shutdown` and stop.
    ShutdownReady { client: ClientKey, id: RpcId },
    /// Checkpoint and choice write done; answer the retirement request.
    RetireReady { client: ClientKey, id: RpcId, choice: std::io::Result<()> },
    /// A store job failed (logged; the cache is disposable).
    StoreError(String),
    /// Threads the cache evicted to stay under its cap, with a store and a retention view error
    /// of the same upkeep job.
    CacheEvicted { keys: Vec<Key>, store_error: Option<String>, retention_error: Option<String> },
    /// The snapshot of the subscription `serial` could not be stored.
    RebuildFailed { target: TargetId, thread: ThreadId, serial: u64, error: String },
    /// A commit of the subscription `serial` failed.
    CommitFailed { key: Key, serial: Option<u64>, error: String },
    /// A target's `thread/updated` batch is in the cache (P619: coalesced, patched, by visibility).
    IndexUpdatedBatch { target: TargetId, updates: Vec<(ThreadSummary, SyncToken)> },
    /// A target's `thread/removed` is in the cache.
    IndexRemoved { target: TargetId, removed: ThreadRemovedParams, was_exhausted: bool },
    /// The hub's own sync of a target is in the cache; foreground windows sync too.
    IndexChanged(TargetId),
    /// SIGINT / SIGTERM.
    Signal,
    /// An upload's draft blob was looked up: its file, name, and media type.
    UploadSource { handle: String, result: Result<uploads::UploadSource, ErrorObject> },
    /// A pool worker hashed an upload's file.
    UploadHashed { handle: String, result: Result<uploads::Hashed, ErrorObject> },
    /// An SSH setup task reported something (`hub/ssh/*`).
    Ssh(ssh::SshEvent),
    /// A pool worker read the next chunk of an upload's file.
    UploadChunk { handle: String, offset: u64, result: Result<Vec<u8>, ErrorObject> },
    /// A pool worker resized a target image for inline display.
    UploadPreviewReady { client: ClientKey, id: RpcId, outcome: Result<Value, ErrorObject> },
    /// A loopback listener or browser socket reported progress.
    Preview(preview::Event),
    /// Attaching over Tailscale changed state.
    Tailscale(crate::protocol::TailscaleAttach),
    /// The update of this computer moved on (`hub/update/request`).
    HostUpdate(host_update::Event),
    /// Moving the hub to another machine moved on (`hub/transfer/*`).
    Transfer(transfer::Event),
    /// A `hub/tailnet/*` task's report ([`tailnet_targets`]).
    Tailnet(tailnet_targets::Event),
}

/// Why the hub stopped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExitReason {
    /// Idle with no window for the idle period.
    Idle,
    /// A window asked (`hub/shutdown`).
    Shutdown,
    /// A signal.
    Signal,
    /// The hub moved to another machine (`hub/transfer/start`, docs/15-hub-transfer.md).
    Moved,
    /// The hub's binary was replaced (in WSL, P432; a Linux service, P453). Its systemd unit
    /// starts the new one.
    HostUpdated,
}

pub(crate) fn log(message: impl AsRef<str>) {
    if std::env::var_os("HIRD_HUB_LOG").is_some() {
        eprintln!("hird-hub: {}", message.as_ref());
    }
}

// ── Per-window state ──────────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hello {
    /// No `hub/hello` yet.
    None,
    /// Same build: fully attached.
    Attached,
    /// The window is newer: only `hub/shutdown` is allowed.
    HubOutdated,
    /// The window is older: nothing is allowed.
    WindowOutdated,
}

#[derive(Debug)]
struct Client {
    tx: crate::attach_writer::Sender,
    hello: Hello,
    icon_read_pending: bool,
    icon_chunk_pending: bool,
    /// Attached over Tailscale (admitted as this host's login), not the local socket.
    remote: bool,
    link: diagnostics::Link,
    view_lease: Option<String>,
    /// A later hello reclaimed this run. Old in-flight bytes can still arrive.
    dictation_superseded: bool,
    message_device: Option<hird_protocol::MessageDevice>,
    last_user_activity: Option<Instant>,
    viewer_connection: String,
    pending_views: HashMap<Key, retention_views::PendingView>,
    subs: HashSet<Key>,
    /// What the window shows (`hub/view/showing`, D114).
    showing: HashSet<Key>,
    visible_requests: Option<HashSet<attach::RequestLocation>>,
    /// Receives the request reminder's list (`hub/notifications/subscribe`).
    feed: bool,
    /// Applies `hub/notifications/requestsPatch` (P620).
    feed_patches: bool,
    /// The revision of the request list this window holds.
    feed_revision: Option<u64>,
    browser_device: Option<attach::BrowserDevice>,
    browser_watch: Option<Key>,
    /// Applies `hub/index/patch` (P619).
    index_patches: bool,
    /// Last snapshot for a client that opted in (P711).
    activity: Option<activity::Subscription>,
    /// Reads a full listing packed, served from the cache (P619).
    packed_index: bool,
    /// In the background (`hub/client/visibility`, P619).
    background: bool,
    /// The TCP socket of an attach over Tailscale, whose keepalive follows `background` (P620).
    socket: Option<socket2::Socket>,
    /// Threads whose change this window skipped in the background, with the summary it holds.
    index_stale: HashMap<Key, Option<ThreadSummary>>,
    /// Open threads whose live events this window missed in the background.
    missed_events: HashSet<Key>,
    /// Open threads it missed events of and has been told to subscribe to again: their live
    /// events stay held back until that subscription has sent the catch-up, or an event newer
    /// than the gap would arrive first and the window would refuse the catch-up behind it.
    resuming: HashSet<Key>,
    /// Held deltas, for a window that asked for coalescing (P617).
    outbox: stream::Outbox,
    /// Desktops this client currently sees as needing user attention (sign-in/cert).
    desktop_needs: HashSet<attach::DesktopRef>,
    /// Non-urgent broadcasts skipped while `background` is true, coalesced and replayed on return.
    missed: MissedBackground,
}

#[derive(Debug, Default)]
struct MissedBackground {
    rate_limits: bool,
    views: HashMap<Key, ext::ThreadView>,
    desktops: HashSet<attach::DesktopRef>,
    project_icons: bool,
    catalog_skills: bool,
    tailscale_status: bool,
    /// Ordered non-urgent notifications deferred in background; known snapshot methods carry a
    /// replacement key so only their latest state replays, while others preserve every event.
    notifications: Vec<(Option<(String, String, String)>, Message)>,
}

impl MissedBackground {
    const MAX_NOTIFICATIONS: usize = 512;

    fn push_notification(&mut self, key: Option<(String, String, String)>, msg: Message) {
        if let Some(ref k) = key {
            self.notifications.retain(|(existing, _)| existing.as_ref() != Some(k));
        }
        if self.notifications.len() >= Self::MAX_NOTIFICATIONS {
            if let Some(pos) = self.notifications.iter().position(|(k, _)| k.is_none()) {
                self.notifications.remove(pos);
            } else {
                self.notifications.remove(0);
            }
        }
        self.notifications.push((key, msg));
    }

    fn remove_notification_key(&mut self, key: &(String, String, String)) {
        self.notifications.retain(|(existing, _)| existing.as_ref() != Some(key));
    }
}

impl Client {
    /// A TCP attach's keepalive follows whether the window is in the background (P620).
    fn follow_background(&self) {
        if let Some(socket) = &self.socket {
            let idle = if self.background { crate::tailnet::BACKGROUND_KEEPALIVE_IDLE_HUB } else { crate::tailnet::KEEPALIVE_IDLE };
            let _ = crate::tailnet::keep_alive_after(&socket2::SockRef::from(socket), idle);
        }
    }

    /// Whether the window's writer has sent everything given to it.
    fn drained(&self) -> bool {
        self.tx.load.queue.pending() == 0 && self.tx.load.in_flight_bytes.load(Ordering::Relaxed) == 0
    }
}

// ── Per-target state ──────────────────────────────────────────────────────────────────────

#[derive(Debug)]
enum Pending {
    Ping(Instant),
    Telemetry,
    /// `thread/lookup` for a `thread/patched` this connection could not apply (P619).
    PatchLookup { thread: ThreadId, token: SyncToken },
    SettlePrs { thread: ThreadId, epoch: String, deadline: Instant },
    Mode { op: OpId, thread: ThreadId },
    Routed { client: ClientKey, id: RpcId, method: &'static str, op: Option<OpId>, control: Option<ControlTiming>, read: Option<ThreadId>, user_message: Option<ThreadId> },
    Open { thread: ThreadId, serial: u64, flow: Box<OpenThreadFlow> },
    Page { thread: ThreadId, serial: u64 },
    RequiredRequests { thread: ThreadId, serial: u64 },
    ProviderList,
    Sync,
    MeshQuery { source: TargetId, generation: u64, peer_id: RpcId, deadline: Option<Instant> },
    /// A peer request forwarded to another target; its answer goes back to the source.
    PeerForward { source: TargetId, generation: u64, peer_id: RpcId, method: &'static str },
    ProjectList,
    /// A `project/rename` the hub sent to keep one name per project.
    ProjectName { op: OpId },
    /// `inbox/list` after a connection is ready (P418).
    InboxList,
    Discovery,
    TextSearch(u64),
    /// One target's answer to a `thread/lookup` the hub fans out.
    Lookup { lookup: u64, deadline: Option<Instant> },
    FamilyForecast { serial: u64, root: hird_protocol::Address, parent: Option<hird_protocol::Address> },
    RetentionCall { reply: retention::TargetReply },
    Deliver { message_id: MessageId },
    Receipt { message_id: MessageId, receipt: Receipt },
    UploadBegin { handle: String },
    UploadEnd { handle: String },
    UploadCancel { handle: String },
    UploadPreview(upload_preview::PreviewRead),
    IconGeneration(project_icon_generation::Ask),
    Terminal { client: ClientKey, id: RpcId, terminal: Option<String> },
    /// A `voice/*` request from a window (or the hub's own cancel).
    Voice { client: ClientKey, id: RpcId, ask: voice::VoiceAsk },
    /// A `voiceCall/*` request from a window (or the hub's own hang-up).
    VoiceCall { client: ClientKey, id: RpcId, ask: voice_call::CallAsk },
    TunnelOpen { owner: TunnelOwner, opaque: bool },
    /// `desktop/endpoints` after the target connected.
    DesktopEndpoints,
    /// `desktop/probe`; `reply`: the window that added it.
    DesktopProbe { desktop: hird_protocol::attach::DesktopRef, reply: Option<(ClientKey, RpcId)>, attempt: Option<u64> },
    /// `desktop/entraSignIn` for a desktop that requires Entra.
    DesktopEntra { desktop: hird_protocol::attach::DesktopRef, attempt: u64 },
    /// `daemon/handover`; **Update now** answers the window that asked.
    Handover { reply: Option<(ClientKey, RpcId)> },
    /// `provider/rateLimits` (D161).
    RateLimits,
    /// `hubHost/*` for moving the hub ([`transfer`]).
    Transfer(transfer::Ask),
    /// `tailnet/enroll` or `tailnet/release` ([`tailnet_targets`]).
    Tailnet(tailnet_targets::Ask),
    /// A window's `hub/dashboard/watch`, forwarded.
    DashboardWatch { client: ClientKey, id: RpcId },
    /// `dashboard/watch` again after a reconnect: the snapshot goes to the watchers.
    DashboardRewatch,
    /// `dashboard/list` after the target connected.
    DashboardList,
    /// `dashboard/settled`.
    DashboardSettled,
    Ignore,
}

#[derive(Debug, PartialEq, Eq)]
enum Phase {
    /// `thread/subscribe` sent. Events now are from an earlier subscription: dropped.
    Subscribing,
    /// Reset: reading the snapshot. Events now are buffered and applied after it.
    Reading,
    /// Events are applied as they arrive.
    Live,
}

#[derive(Debug)]
struct Sub {
    /// Tells this subscription's responses from those of one it replaced.
    serial: u64,
    phase: Phase,
    command: OpenThread,
    epoch: Option<Epoch>,
    snapshot: Vec<Item>,
    required_requests: Vec<Item>,
    snapshot_bytes: u64,
    snapshot_position: Option<JournalPosition>,
    buffered: Vec<ThreadEventParams>,
    subscribed: Option<ThreadSubscribeResult>,
    /// Windows' `thread/subscribe` requests waiting for the thread to be in the cache.
    waiters: Vec<(ClientKey, RpcId, ThreadSubscribeParams)>,
    /// The cache holds the thread at a position consistent with this subscription.
    ready: bool,
    acked: Option<JournalPosition>,
    /// The rebuild read the thread to its first item (not cut at the rebuild cap).
    complete: bool,
}

impl Sub {
    fn needs_ack(&self, position: JournalPosition) -> bool {
        self.phase == Phase::Live
            && self.epoch == Some(position.epoch)
            && self.acked.is_none_or(|old| old.epoch != position.epoch || old.seq < position.seq)
    }
}

#[derive(Debug)]
struct Conn {
    generation: u64,
    session: ClientSession,
    writer: mpsc::UnboundedSender<Outgoing>,
    /// The writer holds one frame. The scheduler selects again on completion.
    writer_busy: bool,
    writer_load: Arc<WriterLoad>,
    kill: Option<oneshot::Sender<()>>,
    ready: bool,
    pending: HashMap<RpcId, Pending>,
    control_frames_pending: usize,
    /// Newer choices received while the store reads the previous connection's offline choices.
    modes_during_reconnect: Option<HashSet<ThreadId>>,
    terminal_streams: HashMap<StreamId, StreamId>,
    /// Target stream → hub-local stream, for windows' dictations.
    voice_streams: HashMap<StreamId, StreamId>,
    /// This connection's instances as the transcriber choice needs them (capabilities folded,
    /// models dropped): docs/plan/voice.md, P392.
    transcribers: Vec<hird_protocol::ProviderDescriptor>,
    opaque: hird_protocol::compress::OpaqueStreams,
    preview_streams: HashMap<StreamId, u64>,
    /// Target stream → attach stream, for windows' tunnels (P380).
    attach_tunnels: HashMap<StreamId, StreamId>,
    subs: HashMap<ThreadId, Sub>,
    delivering: HashSet<MessageId>,
    last_rx: Instant,
    last_ping: Instant,
    last_telemetry: Instant,
    telemetry_unsupported: bool,
    telemetry_pending: bool,
    telemetry_last: telemetry::LastReading,
    /// The hub's own sync of this connection has listed the whole index into the cache.
    index_synced: bool,
    sync_full: bool,
    legacy_retention: Option<retention::LegacyRetentionIndex>,
}

#[derive(Debug, Default)]
struct TargetLoad {
    intake: Histogram,
    decode: Histogram,
    service: Histogram,
    ping: Histogram,
    control_selection: ControlLoad,
    control_outcome: ControlLoad,
    bytes_read: u64,
}

#[derive(Debug)]
struct ControlTiming {
    kind: ControlRequest,
    queued_at: Instant,
    selected: bool,
}

fn timed_request_id(bytes: &[u8]) -> Option<RpcId> {
    use hird_protocol::frame::{KIND_MESSAGE, LENGTH_PREFIX};
    #[derive(serde::Deserialize)]
    struct Head<'a> {
        id: i64,
        method: &'a str,
    }
    if bytes.get(LENGTH_PREFIX) != Some(&KIND_MESSAGE) { return None; }
    let head: Head<'_> = serde_json::from_slice(&bytes[LENGTH_PREFIX + 1..]).ok()?;
    matches!(head.method, names::TURN_INTERRUPT | names::REQUEST_RESPOND).then_some(RpcId::Number(head.id))
}

#[derive(Debug)]
struct Target {
    load: TargetLoad,
    def: TargetDef,
    state: ConnectionState,
    supervisor: Option<(u64, JoinHandle<()>, Arc<crate::conn::Wake>)>,
    conn: Option<Conn>,
    /// The `hirdd` build this target's connector installs and starts when nothing serves
    /// ([`hird_transport::Connector::daemon_build`]); `None` when it does not know.
    daemon_build: Option<String>,
    /// The machine's host name, as `hirdd` last reported it.
    host: Option<String>,
}

impl Target {
    fn entry(&self) -> TargetEntry {
        TargetEntry {
            id: self.def.id.clone(),
            name: self.def.name.clone(),
            transport: self.def.transport.clone(),
            enabled: self.def.enabled,
            state: self.state.clone(),
            default_tier: Some(self.def.default_tier.clone().unwrap_or(hird_protocol::attach::TargetDefaultTier::HarnessDefault)),
            previous_ssh: tailnet_migrate::previous_ssh(&self.def),
        }
    }

    fn ready_conn(&mut self) -> Option<&mut Conn> {
        self.conn.as_mut().filter(|c| c.ready)
    }
}

fn state(status: ConnectionStatus, detail: Option<String>) -> ConnectionState {
    ConnectionState { status, detail, daemon: None, update: None }
}

/// The state of a target that is off: its detail says why when the hub's move turned it off
/// (P441), so every view shows that instead of a bare "off".
fn off_state(def: &TargetDef, here: &str) -> ConnectionState {
    state(ConnectionStatus::Disabled, crate::naming::moved_off_detail(&def.extra, here))
}

/// Forgets why the hub's move turned a target off (P441).
fn clear_moved_off(def: &mut TargetDef) {
    def.extra.remove(crate::naming::UNREACHABLE_FIELD);
    def.extra.remove(crate::naming::MOVED_TO_FIELD);
}

fn err(code: ErrorCode, message: impl Into<String>) -> ErrorObject {
    ErrorObject::new(code, message)
}

fn file_view_missing() -> ErrorObject {
    err(ErrorCode::CapabilityMissing, "the target daemon does not support the worktree browser (fileView)")
}

/// Why a tailnet transport naming both a WSL distro and Windows cannot be a target.
const BOTH_WSL_AND_WINDOWS: &str = "a Tailscale target is a WSL distro or Windows behind a distro, not both";

/// Refuses a transport no connector can serve: a tailnet target with both `wsl` and `windows`.
fn check_transport(transport: &attach::TargetTransport) -> Result<(), ErrorObject> {
    match transport {
        attach::TargetTransport::Tailnet(n) if n.wsl.is_some() && n.windows.is_some() => Err(err(ErrorCode::InvalidParams, BOTH_WSL_AND_WINDOWS)),
        _ => Ok(()),
    }
}

fn hub_err(code: &str, message: impl Into<String>) -> ErrorObject {
    ErrorObject::new(ErrorCode::from_wire(code), message)
}

fn to_value<T: Serialize>(value: &T) -> Value {
    serde_json::to_value(value).unwrap_or(Value::Null)
}

fn parse<T: DeserializeOwned>(params: Value) -> Result<T, ErrorObject> {
    serde_json::from_value(params).map_err(|e| err(ErrorCode::InvalidParams, e.to_string()))
}

// A build's numbered id: the `<id>` of `<version>+<id>` when it is a number (a build made by
// the build scripts, `scripts/build-id.sh`); `None` for a development build (`+dev…`) or none.
use hird_transport::bootstrap::build_number;

/// Compares builds, window against hub: by their leading `major.minor.patch`, then by their
/// build numbers when both have one. Otherwise, equal numbers with a different suffix count as
/// the window being newer (the window that was just built replaces the hub).
fn compare_builds(window: &str, hub: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering as O;
    if window == hub {
        return O::Equal;
    }
    let numbers = |b: &str| -> Vec<u64> {
        b.split(['+', '-', ' '])
            .next()
            .unwrap_or_default()
            .split('.')
            .map(|p| p.parse().unwrap_or(0))
            .collect()
    };
    match numbers(window).cmp(&numbers(hub)) {
        O::Equal => match (build_number(window), build_number(hub)) {
            (Some(w), Some(h)) if w != h => w.cmp(&h),
            _ => O::Greater,
        },
        other => other,
    }
}

/// Whether a target's `hirdd` comes from an older build than this hub: both carry a build
/// number (every artefact of one build shares it, whatever each one's own version) and the
/// daemon's is lower. A development daemon counts as older than a numbered hub (a release
/// replaces it); a development hub never calls anything older (P94).
fn daemon_build_older(daemon: &str, hub: &str) -> bool {
    match (build_number(daemon), build_number(hub)) {
        (Some(d), Some(h)) => d < h,
        (None, Some(_)) => true,
        _ => false,
    }
}

/// Whether a serving daemon may be handed over to the build `to` (the build this target's
/// connector installs and starts): only to a numbered build, strictly newer than the serving
/// one — a serving development build counts as older than any numbered one (P94). A hub
/// without a bundle, a development bundle, or the same or an older build never hands over
/// (docs/02-architecture.md#one-serving-daemon-per-user).
fn hands_over_to(serving: &str, to: Option<&str>) -> bool {
    match (build_number(serving), to.and_then(build_number)) {
        (Some(s), Some(t)) => t > s,
        (None, Some(_)) => true,
        _ => false,
    }
}

/// A hand-over the hub asked of a target's daemon, kept per target across the reconnect: the
/// loop guard. A pair of builds is asked at most once; if the same older build serves again
/// after it, the hub stops and says so ([`DaemonUpdatePhase::Stuck`]) instead of asking again
/// (CLAUDE.md, invariant 10).
#[derive(Debug)]
struct Handover {
    /// The build that was serving.
    from: String,
    /// The build that should start.
    to: String,
    /// **Update now** (`when: now`).
    forced: bool,
    /// The daemon's answer, once it came.
    answer: Option<HandoverState>,
    /// A connection closed since it was asked.
    closed: bool,
    /// The same older build served again after the hand-over: not asked again.
    stuck: Option<String>,
}

impl Handover {
    fn view(&self) -> DaemonUpdate {
        let phase = if self.stuck.is_some() {
            DaemonUpdatePhase::Stuck
        } else if self.forced || self.closed || self.answer == Some(HandoverState::Exiting) {
            DaemonUpdatePhase::Updating
        } else {
            DaemonUpdatePhase::Waiting
        };
        DaemonUpdate { from: self.from.clone(), to: self.to.clone(), phase, forced: self.forced, detail: self.stuck.clone() }
    }
}

// ── The core ──────────────────────────────────────────────────────────────────────────────

pub(crate) struct Core {
    catalog_proposals: catalog_changes::Proposals,
    verifying_migration: bool,
    cfg: HubConfig,
    settings: Settings,
    worker: Worker,
    tx: mpsc::UnboundedSender<CoreEvent>,
    clients: HashMap<ClientKey, Client>,
    diagnostics: diagnostics::Diagnostics,
    targets: BTreeMap<TargetId, Target>,
    /// Threads some window has open, and which windows.
    open: HashMap<Key, BTreeSet<ClientKey>>,
    /// The position the cache will hold once queued jobs finish.
    applied: HashMap<Key, JournalPosition>,
    /// The position the cache holds now.
    committed: HashMap<Key, JournalPosition>,
    /// Recently committed events, to catch a window up without a reset (P617).
    rings: stream::Rings,
    /// Set while a read the cache could not answer is relayed to its target.
    relay_reads: bool,
    /// Threads whose cache holds their whole history (rebuilt to the first item in this run),
    /// so a page from it lists every pending request.
    whole: HashSet<Key>,
    /// Windows sent what they missed when they subscribed: answered `replay` from their position.
    caught_up: HashMap<(ClientKey, Key), Seq>,
    tokens: HashMap<TargetId, SyncToken>,
    notifications: notifications::Notifications,
    thread_states: HashMap<Key, ThreadState>,
    /// "Tell me when it finishes" (P629).
    finish: finish_notice::FinishWatches,
    index_feed: index_feed::IndexFeed,
    activity: activity::Feed,
    /// Each target's instances whose last scan was incomplete, from the hub's own sync.
    stale_instances: HashMap<TargetId, Vec<hird_protocol::InstanceId>>,
    batch: BTreeMap<Key, Vec<ThreadEventParams>>,
    /// Per-target `thread/updated` notifications accumulated during one receive burst, committed
    /// in a single SQLite transaction.
    index_batch: BTreeMap<TargetId, Vec<(ThreadSummary, SyncToken)>>,
    in_flight: u64,
    supervisors: Arc<AtomicU64>,
    serials: u64,
    idle_since: Option<Instant>,
    last_ack: Instant,
    last_load_dump: Instant,
    load_dump_pending: bool,
    core_queue_peak: usize,
    window_intake: Histogram,
    window_control_intake: ControlLoad,
    window_service: Histogram,
    roster_cost: Histogram,
    roster_entries: u64,
    pending_acks: HashMap<Key, AckCandidate>,
    ack_checkpoint_pending: bool,
    ack_checkpoints_withheld: u64,
    last_evict: Instant,
    last_settle_poll: Option<Instant>,
    settle_cursor: HashMap<TargetId, ThreadId>,
    last_notice_sweep: Instant,
    finder: Pager,
    searches: text_search::Searches,
    /// `thread/lookup`s fanned out to targets, waiting for their answers.
    lookups: HashMap<u64, Lookup>,
    next_lookup: u64,
    retention: retention::Retention,
    /// Each target's recent connection steps (diagnostics), newest last.
    steps: HashMap<TargetId, std::collections::VecDeque<ConnectionStep>>,
    /// Threads the user keeps (pinned or muted), per target: sent as `thread/keep`.
    kept: HashMap<TargetId, BTreeSet<ThreadId>>,
    /// Threads marked unseen (D114), mirrored from the view store.
    unseen: HashSet<Key>,
    /// Uploads in progress, by handle ([`uploads`]).
    uploads: HashMap<String, uploads::Upload>,
    upload_seq: u64,
    upload_preview_slots: Arc<tokio::sync::Semaphore>,
    icon_runtime: project_icon_generation::Runtime,
    terminals: terminal::Relays,
    dashboards: dashboards::Dashboards,
    target_casts: target_browser::Casts,
    voice: voice::Relays,
    voice_calls: voice_call::Calls,
    agent_calls: agent_call::AgentCalls,
    attach_tunnels: attach_tunnel::AttachTunnels,
    desktops: desktop::Desktops,
    previews: preview::Previews,
    browser: browser::BrowserCalls,
    /// File reads and hashing.
    pool: Pool,
    /// `hub/targets/start` requests waiting for their target to end connected or not.
    starts: HashMap<TargetId, Vec<(ClientKey, RpcId)>>,
    /// SSH setup state: host keys to confirm, open install sessions.
    ssh: ssh::SshState,
    tailnet_ops: tailnet_targets::TailnetOps,
    tailnet_plans: tailnet_plan::Plans,
    tailnet_migration: tailnet_migrate::Migrations,
    /// Hand-overs asked of older daemons, per target ([`Handover`]).
    handovers: HashMap<TargetId, Handover>,
    /// Rate limits of every account on every target (D161).
    limits: limits::LimitsState,
    pub(crate) exit: Option<ExitReason>,
    shutdown_pending: bool,
    view_grants_in_flight: usize,
    retiring: bool,
    /// The hub setting `tailscaleAttach`, followed by the Tailscale listener.
    tailscale_on: tokio::sync::watch::Sender<bool>,
    /// Attaching over Tailscale now.
    tailscale: crate::protocol::TailscaleAttach,
    /// An update of this computer a phone asked for (`hub/update/request`).
    host_update: Option<host_update::Running>,
    platform_reports: host_update::PlatformReports,
    /// Moving the hub to another machine (`hub/transfer/start`).
    transfer: Option<transfer::Transfer>,
    /// `hub/transfer/candidates` requests waiting for their probes.
    candidates: HashMap<u64, transfer::Candidates>,
    transfer_serial: u64,
    /// Each target's dialog inbox and channels, in memory only (P418, [`inbox`]).
    inboxes: BTreeMap<TargetId, attach::TargetInbox>,
    /// Latest project icon snapshot broadcast, replayed to background clients returning to foreground.
    last_project_icons: Option<Message>,
}

/// Leave time for both hub legs before the calling daemon's own query deadline.
const MESH_QUERY_TIMEOUT: Duration = Duration::from_secs(8);

/// What a fanned-out lookup answers once every target has.
#[derive(Debug)]
enum LookupFor {
    /// `hub/threads/lookup`.
    Window { client: ClientKey, id: RpcId },
    /// `hub/threads/find`, whose index search found nothing for an id.
    Find { client: ClientKey, id: RpcId, params: FindParams },
    /// An agent's `findThreads`, likewise.
    Mesh { source: TargetId, generation: u64, peer_id: RpcId, query: Box<hird_protocol::MeshQuery>, labels: Vec<(TargetId, crate::mesh::TargetLabels)>, unanswered: Vec<TargetId> },
}

#[derive(Debug)]
struct Lookup {
    waiting: usize,
    found: Vec<(TargetId, hird_protocol::ThreadSummary)>,
    unreachable: Vec<TargetId>,
    answer: LookupFor,
}

/// At most this many connection steps are kept per target.
const STEPS_KEPT: usize = 50;

pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

impl std::fmt::Debug for Core {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Core").field("targets", &self.targets.len()).field("clients", &self.clients.len()).finish_non_exhaustive()
    }
}

/// What the core is started with (loaded from the stores before the runtime starts).
#[derive(Debug, Default)]
pub(crate) struct Loaded {
    pub(crate) interrupted: Vec<crate::retention_journal::ArchiveOperation>,
    pub(crate) latest_family_retention: Option<hird_protocol::attach::HubThreadFamilyUpdate>,
    pub(crate) retention_viewers: Vec<crate::retention_journal::StoredViewer>,
    pub(crate) retention_problem: Option<String>,
    pub(crate) positions: Vec<(TargetId, ThreadId, JournalPosition)>,
    pub(crate) tokens: Vec<(TargetId, SyncToken)>,
    pub(crate) states: Vec<(TargetId, ThreadId, ThreadState, Option<hird_protocol::Address>)>,
    pub(crate) in_flight: u64,
    /// Threads the user keeps (pinned or muted in the view store), per target.
    pub(crate) kept: Vec<(TargetId, ThreadId)>,
    /// Threads marked unseen in the view store.
    pub(crate) unseen: Vec<(TargetId, ThreadId)>,
    /// Threads with "Tell me when it finishes" on in the view store (P629).
    pub(crate) watched: Vec<(TargetId, ThreadId, hird_protocol::attach::FinishNotice)>,
    /// The last rate limits of every account (D161).
    pub(crate) rate_limits: crate::limits::RateLimitBook,
}

impl Core {
    pub(crate) fn new(
        cfg: HubConfig,
        settings: Settings,
        worker: Worker,
        pool: Pool,
        tx: mpsc::UnboundedSender<CoreEvent>,
        loaded: Loaded,
    ) -> Self {
        let mut parents = Vec::new();
        let thread_states = loaded.states.into_iter().map(|(target, thread, state, parent)| {
            let key = (target, thread);
            if let Some(parent) = parent
                && let (Some(target), Some(thread)) = (parent.target(), parent.thread())
            {
                parents.push((key.clone(), (target, thread)));
            }
            (key, state)
        }).collect();
        let tailnet_ops = tailnet_targets::TailnetOps::load(&cfg.paths.data_dir);
        let tailnet_migration = tailnet_migrate::Migrations::load(&cfg.paths.data_dir);
        let mut core = Self {
            catalog_proposals: Default::default(),
            verifying_migration: cfg.paths.data_dir.join(crate::paths::IMPORT_VERIFY).exists(),
            cfg,
            settings,
            worker,
            tx,
            clients: HashMap::new(),
            diagnostics: diagnostics::Diagnostics::default(),
            targets: BTreeMap::new(),
            open: HashMap::new(),
            applied: HashMap::new(),
            committed: HashMap::new(),
            rings: stream::Rings::default(),
            relay_reads: false,
            whole: HashSet::new(),
            caught_up: HashMap::new(),
            tokens: loaded.tokens.into_iter().collect(),
            notifications: Default::default(),
            thread_states,
            index_feed: Default::default(),
            activity: Default::default(),
            stale_instances: HashMap::new(),
            batch: BTreeMap::new(),
            index_batch: BTreeMap::new(),
            in_flight: loaded.in_flight,
            supervisors: Arc::new(AtomicU64::new(0)),
            serials: 0,
            idle_since: None,
            last_ack: Instant::now(),
            last_load_dump: Instant::now(),
            load_dump_pending: false,
            core_queue_peak: 0,
            window_intake: Histogram::default(),
            window_control_intake: ControlLoad::default(),
            window_service: Histogram::default(),
            roster_cost: Histogram::default(),
            roster_entries: 0,
            pending_acks: HashMap::new(),
            ack_checkpoint_pending: false,
            ack_checkpoints_withheld: 0,
            last_evict: Instant::now(),
            last_settle_poll: None,
            settle_cursor: HashMap::new(),
            last_notice_sweep: Instant::now(),
            finder: Pager::default(),
            searches: text_search::Searches::default(),
            lookups: HashMap::new(),
            next_lookup: 0,
            retention: retention::Retention::recover(
                loaded.interrupted,
                loaded.latest_family_retention,
                loaded.retention_viewers,
                loaded.retention_problem,
            ),
            steps: HashMap::new(),
            kept: HashMap::new(),
            unseen: loaded.unseen.into_iter().collect(),
            finish: finish_notice::FinishWatches::load(loaded.watched.into_iter().map(|(t, th, m)| ((t, th), m))),
            uploads: HashMap::new(),
            upload_seq: 0,
            upload_preview_slots: Arc::new(tokio::sync::Semaphore::new(upload_preview::CONCURRENT_PREVIEWS)),
            terminals: Default::default(),
            dashboards: Default::default(),
            target_casts: Default::default(),
            icon_runtime: Default::default(),
            voice: Default::default(),
            voice_calls: Default::default(),
            agent_calls: Default::default(),
            attach_tunnels: Default::default(),
            desktops: Default::default(),
            previews: preview::Previews::default(),
            browser: browser::BrowserCalls::with_parents(parents),
            pool,
            starts: HashMap::new(),
            ssh: ssh::SshState::default(),
            tailnet_ops,
            tailnet_plans: tailnet_plan::Plans::default(),
            tailnet_migration,
            handovers: HashMap::new(),
            limits: limits::LimitsState::new(loaded.rate_limits),
            exit: None,
            shutdown_pending: false,
            view_grants_in_flight: 0,
            retiring: false,
            tailscale_on: tokio::sync::watch::channel(false).0,
            tailscale: Default::default(),
            host_update: None,
            platform_reports: host_update::PlatformReports::default(),
            transfer: None,
            candidates: HashMap::new(),
            transfer_serial: 0,
            inboxes: BTreeMap::new(),
            last_project_icons: None,
        };
        core.tailscale_on.send_replace(core.settings.hub.tailscale_attach);
        for (target, thread) in loaded.kept {
            core.kept.entry(target).or_default().insert(thread);
        }
        core.finish_seed();
        for (target, thread, position) in loaded.positions {
            core.applied.insert((target.clone(), thread.clone()), position);
            core.committed.insert((target, thread), position);
        }
        let defs = core.settings.targets.clone();
        for def in defs {
            let id = def.id.clone();
            let initial = if def.enabled { state(ConnectionStatus::Connecting, None) } else { off_state(&def, &core.cfg.host_name) };
            core.targets.insert(id.clone(), Target { load: TargetLoad::default(), def, state: initial, supervisor: None, conn: None, daemon_build: None, host: None });
            core.start_target(&id);
        }
        core
    }

    /// The setting the Tailscale listener follows.
    pub(crate) fn tailscale_switch(&self) -> tokio::sync::watch::Receiver<bool> {
        self.tailscale_on.subscribe()
    }

    /// Stops every connection and hands back the worker so its queue can drain.
    pub(crate) fn finish(mut self) -> (Worker, Vec<crate::attach_writer::Sender>) {
        for target in self.targets.values_mut() {
            if let Some((_, handle, _)) = target.supervisor.take() {
                handle.abort();
            }
            target.conn = None;
        }
        if !matches!(self.exit, Some(ExitReason::Moved)) {
            // A clean stop observes when the sockets close, even if the next
            // hub does not start for hours.
            let file = self.cfg.paths.retention_file();
            let at = now_ms();
            self.worker.submit(move |stores| {
                if file.exists()
                    && let Err(error) = stores.retention(&file).and_then(|journal|
                        journal.close_view_connections(at).map_err(|error| error.to_string()))
                {
                    log(format!("Could not record the viewer disconnects: {error}"));
                }
                None
            });
        }
        let clients = self.clients.drain().map(|(_, c)| c.tx).collect();
        (self.worker, clients)
    }

    pub(crate) fn observe_queue_depth(&mut self, depth: usize) {
        self.core_queue_peak = self.core_queue_peak.max(depth);
    }

    pub(crate) fn handle(&mut self, event: CoreEvent) {
        match event {
            CoreEvent::FamilyStarted(start) => self.family_started(*start),
            CoreEvent::FamilyFinished { cleanup, release, deleted } => {
                self.retention.execution_finished(&cleanup, release);
                if release { self.family_finished(&cleanup, deleted); }
            }
            CoreEvent::FamilyProgress(notice) => self.family_progress(notice),
            CoreEvent::RetentionView(event) => self.on_retention_view(event),
            CoreEvent::RetentionViewError(reason) => self.retention.viewer_store_failed(reason),
            CoreEvent::RetentionUpdate { update, reply } => self.retention_update(update, reply),
            CoreEvent::RetentionTarget { target, method, input, reply } => self.retention_target_call(target, method, input, reply),
            CoreEvent::NotificationAction(group, action) => self.notification_action(group, &action),
            CoreEvent::FinishedOpen(key) => self.finished_open(key),
            CoreEvent::NotificationDestination(open, lineage) => self.show_notification_destination(open, &lineage),
            CoreEvent::Attached { client, tx, remote } => {
                let is_remote = remote.is_some();
                let (socket, path) = remote.map(|r| (r.socket, r.path)).unwrap_or_default();
                self.clients.insert(
                    client,
                    Client {
                        tx,
                        hello: Hello::None,
                        icon_read_pending: false,
                        icon_chunk_pending: false,
                        remote: is_remote,
                        link: diagnostics::Link::new(path),
                        view_lease: None,
                        dictation_superseded: false,
                        message_device: None,
                        last_user_activity: None,
                        viewer_connection: new_id("view"),
                        pending_views: HashMap::new(),
                        subs: HashSet::new(),
                        showing: HashSet::new(),
                        visible_requests: None,
                        feed: false,
                        feed_patches: false,
                        feed_revision: None,
                        browser_device: None,
                        outbox: stream::Outbox::default(),
                        browser_watch: None,
                        index_patches: false,
                        activity: None,
                        packed_index: false,
                        background: false,
                        socket,
                        index_stale: HashMap::new(),
                        missed_events: HashSet::new(),
                        resuming: HashSet::new(),
                        desktop_needs: HashSet::new(),
                        missed: MissedBackground::default(),
                    },
                );
            }
            CoreEvent::ClientData { client, stream, bytes: ClientBytes(bytes), queued_at, permit: _permit } => {
                let class = stream.0 & !attach::STREAM_MASK;
                if class == attach::RELAY_STREAM_BIT {
                    self.desktop_relay_received(client, stream, attach::DesktopRelayFrame::decode(&bytes), queued_at);
                } else if class == attach::PICTURE_FRAGMENT_BIT {
                    self.picture_credit(client, stream, &bytes);
                } else if class == 0 && !self.attach_tunnel_input(client, stream, bytes.clone()) && !self.voice_input(client, stream, bytes.clone()) {
                    self.terminal_input(client, stream, bytes);
                }
            }
            CoreEvent::FromClient { client, message, queued_at } => {
                let started = Instant::now();
                self.window_intake.record(started.duration_since(queued_at));
                if let Message::Request { method, params, .. } = &message
                    && method == attach::names::REQUEST
                    && let (Some(method), Some(params)) = (params.get("method").and_then(Value::as_str), params.get("params"))
                    && let Some(control) = ControlRequest::routed(method, params)
                {
                    self.window_control_intake.record(control, started.duration_since(queued_at));
                }
                self.on_client(client, message);
                self.window_service.record(started.elapsed());
            }
            CoreEvent::LoadDumpFinished => self.load_dump_pending = false,
            CoreEvent::Detached { client, reason } => {
                self.diagnostic_detach(client, reason);
                self.on_detached(client);
            }
            CoreEvent::PeerPaths(paths) => self.diagnostic_paths(&paths),
            CoreEvent::Conn { target, supervisor, generation, event } => self.on_conn(&target, supervisor, generation, event),
            CoreEvent::Committed { target, thread, events, position } => self.on_committed(&target, thread, events, position),
            CoreEvent::AckCheckpoint(result) => self.on_ack_checkpoint(result),
            CoreEvent::Rebuilt { target, thread, position, serial } => self.on_rebuilt(&target, &thread, position, serial),
            CoreEvent::Reply { client, id, outcome } => self.reply(client, id, outcome),
            CoreEvent::CacheRead { client, id, key, params, outcome } => self.cache_read_done(client, id, key, params, outcome),
            CoreEvent::ProjectIconsChanged { snapshot, notification } => {
                self.notify_project_icons(Message::notification(attach::names::PROJECT_ICON_CHANGED, to_value(&snapshot)));
                if let Some(n) = notification {
                    self.broadcast_deferred_notification(&n);
                }
            }
            CoreEvent::ProjectIconChunk {client,id,outcome} => {
                if let Some(c)=self.clients.get_mut(&client){c.icon_chunk_pending=false;}
                self.reply(client,id,outcome);
            }
            CoreEvent::ProjectIconRead { client, id, outcome } => {
                if let Some(c)=self.clients.get_mut(&client){c.icon_read_pending=false;}
                match outcome {
                    Ok(result) => {
                        let response = Message::Response { id: id.clone(), result };
                        if response.to_json().len()+5>12*1024 {
                            self.reply(client,id,Err(err(ErrorCode::LimitExceeded,"Icon frame exceeds 12 KiB")));
                        } else if let Some(c)=self.clients.get(&client){let _=c.tx.bulk_reply(response);}
                    }
                    Err(e) => self.reply(client, id, Err(e)),
                }
            },
            CoreEvent::ReplyAndNotify { client, id, outcome, notify } => {
                if outcome.is_ok() {
                    if matches!(&notify, Message::Notification { method, .. } if method == attach::names::PROJECT_ICON_CHANGED) {
                        self.notify_project_icons(notify);
                    } else {
                        self.broadcast(&notify);
                    }
                }
                self.reply(client, id, outcome);
            }
            CoreEvent::CatalogWindow { client, id, outcome, changed } => {
                if changed && outcome.is_ok() {
                    self.notify_catalog_skills();
                }
                self.reply(client, id, outcome);
            }
            CoreEvent::CatalogTarget { source, generation, id, changed, outcome } => {
                if changed && outcome.is_ok() {
                    self.notify_catalog_skills();
                }
                let method = if changed { names::CATALOG_SKILL_CHANGE } else { names::CATALOG_SKILLS };
                self.respond_peer(&source, generation, id, method, outcome);
            }
            CoreEvent::MeshSettled { source, generation, id, outcome } => {
                let outcome = outcome.map(|view| {
                    self.on_views_changed(None, view.into_iter().collect());
                    json!({})
                });
                self.respond_peer(&source, generation, id, names::MESH_SETTLE_THREAD, outcome);
            }
            CoreEvent::Broadcast(message) => self.broadcast_deferred_notification(&message),
            CoreEvent::Activity(result) => self.activity_ready(result),
            CoreEvent::PreencodedReply { client, kind, frames } => {
                if let Some(c) = self.clients.get(&client) {
                    let _ = c.tx.send_preencoded(kind, frames);
                }
            }
            CoreEvent::IndexUpdatedBatch { target, updates } => {
                for (thread, token) in updates {
                    self.index_updated(target.clone(), thread, token);
                }
            }
            CoreEvent::IndexRemoved { target, removed, was_exhausted } => self.index_removed(target, removed, was_exhausted),
            CoreEvent::IndexChanged(target) => {
                let message = Message::notification(ext::names::INDEX_CHANGED, json!({ "target": target }));
                for c in self.clients.values().filter(|c| c.hello == Hello::Attached && !c.background) {
                    let _ = c.tx.send(message.clone());
                }
            }
            CoreEvent::IconGeneration(event) => self.icon_event(event),
            CoreEvent::RelayAccepted { source, generation, peer_id, message, accepted, in_flight } => {
                self.in_flight = in_flight;
                self.on_relay_accepted(&source, generation, peer_id, message, accepted);
            }
            CoreEvent::Deliver { dest, messages, in_flight } => {
                self.in_flight = in_flight;
                for message in messages {
                    self.deliver(&dest, message);
                }
            }
            CoreEvent::DeliveryReceipt { dest, generation, peer_id, outcome, params, in_flight } => {
                self.in_flight = in_flight;
                let result = match outcome {
                    Ok(source) => {
                        if let Some(source) = source {
                            self.send_receipt(&source, params.message_id, params.receipt);
                        }
                        Ok(json!({}))
                    }
                    Err(e) => Err(err(ErrorCode::InternalError, e)),
                };
                self.respond_peer(&dest, generation, peer_id, names::MESH_DELIVERY_RECEIPT, result);
            }
            CoreEvent::ProjectIconsRemoved { snapshot, receipts, in_flight } => {
                self.notify_project_icons(Message::notification(attach::names::PROJECT_ICON_CHANGED, to_value(&snapshot)));
                self.in_flight = in_flight;
                for (source,message_id,receipt) in receipts { self.send_receipt(&source,message_id,receipt); }
            }
            CoreEvent::Receipts { receipts, in_flight } => {
                self.in_flight = in_flight;
                for (source, message_id, receipt) in receipts {
                    self.send_receipt(&source, message_id, receipt);
                }
            }
            CoreEvent::Notices { deliveries, in_flight } => {
                self.in_flight = in_flight;
                for (dest, message) in deliveries {
                    self.deliver(&dest, message);
                }
            }
            CoreEvent::FindReady { client, id, params, hits, ambiguous, summaries } => {
                self.on_find_ready(client, id, &params, hits, ambiguous, &summaries);
            }
            CoreEvent::TextDeadline(serial) => self.text_deadline(serial),
            CoreEvent::TextReady { reply, result } => self.reply_text(reply, Ok(result)),
            CoreEvent::MeshIndexError { source, generation, peer_id, detail } => {
                self.respond_peer(&source, generation, peer_id, names::MESH_QUERY, Err(err(ErrorCode::InternalError, detail)));
            }
            CoreEvent::MeshIndexAnswer { source, generation, peer_id, outcome } => {
                self.respond_peer(&source, generation, peer_id, names::MESH_QUERY, outcome);
            }
            CoreEvent::MeshIndexReady { source, generation, peer_id, query, hits, ambiguous, summaries, states, labels, unanswered } => {
                self.on_mesh_index(&source, generation, peer_id, &query, hits, ambiguous, &summaries, &states, &labels, unanswered);
            }
            CoreEvent::PendingModes(target, generation, changes) => {
                let conn = self.targets.get_mut(&target).and_then(|t| t.conn.as_mut());
                let superseded = conn.filter(|c| c.generation == generation)
                    .and_then(|c| c.modes_during_reconnect.take()).unwrap_or_default();
                for change in changes {
                    if superseded.contains(&change.thread_id) {
                        self.worker.submit(move |s| s.drafts.op_done(&change.op_id).err().map(|e| CoreEvent::StoreError(e.to_string())));
                        continue;
                    }
                    let receipt = Pending::Mode { op: change.op_id.clone(), thread: change.thread_id.clone() };
                    if !self.send::<methods::ThreadSetMode>(&target, &change, receipt) {
                        let t = target.clone();
                        let keep = self.targets.contains_key(&target);
                        self.worker.submit(move |s| {
                            let result = if keep { s.drafts.restore_unsent_mode(&t, &change) }
                                else { s.drafts.op_done(&change.op_id) };
                            result.err().map(|e| CoreEvent::StoreError(e.to_string()))
                        });
                    }
                }
                self.flush(&target);
            }
            CoreEvent::InFlight(n) => self.in_flight = n,
            CoreEvent::SettleCandidates { epoch, candidates } => self.settle_candidates(epoch, candidates),
            CoreEvent::ViewsChanged { reply, views } => self.on_views_changed(reply, views),
            CoreEvent::DashboardSettled { target, flags } => self.dashboard_settled_read_done(&target, flags),
            CoreEvent::TagsChanged { client, id, outcome, tags, views } => {
                if outcome.is_ok() {
                    self.notify_all(ext::names::TAGS_CHANGED, to_value(&ext::TagsResult { tags }));
                    self.on_views_changed(None, views);
                }
                self.reply(client, id, outcome);
            }
            CoreEvent::ShutdownReady { client, id } => {
                self.shutdown_pending = false;
                if self.installing_wsl_update() {
                    self.reply(client, id, Err(hub_err(attach::host_update::codes::IN_PROGRESS, "HIRD is installing an update on this PC.")));
                } else {
                    self.reply(client, id, Ok(json!({})));
                    self.exit = Some(ExitReason::Shutdown);
                }
            }
            CoreEvent::RetireReady { client, id, choice } => {
                self.retiring = false;
                let result = choice.map(|()| {
                    self.exit = Some(ExitReason::Shutdown);
                    json!({})
                }).map_err(|e| err(ErrorCode::InternalError, format!("could not save the local hub choice: {e}")));
                self.reply(client, id, result);
            }
            CoreEvent::StoreError(e) => log(format!("store: {e}")),
            CoreEvent::ProjectNames { renames, notices } => self.project_names(renames, notices),
            CoreEvent::CacheEvicted { keys, store_error, retention_error } => {
                if let Some(e) = store_error {
                    log(format!("store: {e}"));
                }
                self.cache_evicted(keys);
                if let Some(reason) = retention_error {
                    self.retention.viewer_store_failed(reason);
                }
            }
            CoreEvent::CommitFailed { key, serial, error } => self.commit_failed(key, serial, &error),
            CoreEvent::RebuildFailed { target, thread, serial, error } => {
                // Its windows are told instead of waiting for good, and the thread is not live
                // (no commit chases a cache that holds nothing) until it is opened again.
                log(format!("store: {error}"));
                if self.sub_mut(&target, &thread).is_some_and(|sub| sub.serial == serial) {
                    let key = (target.clone(), thread.clone());
                    self.applied.remove(&key);
                    self.committed.remove(&key);
                    self.whole.remove(&key);
                    self.rings.forget(&key);
                    let params = ThreadUnsubscribeParams { thread_id: thread.clone() };
                    self.send::<methods::ThreadUnsubscribe>(&target, &params, Pending::Ignore);
                    self.fail_sub(&target, &thread, &err(ErrorCode::InternalError, format!("the hub could not store this thread: {error}")));
                }
            }
            CoreEvent::Signal => self.exit = Some(ExitReason::Signal),
            CoreEvent::HostUpdate(event) => self.host_update_event(event),
            CoreEvent::Transfer(event) => self.transfer_event(event),
            CoreEvent::Tailnet(event) => self.tailnet_event(event),
            CoreEvent::Tailscale(status) => {
                if status != self.tailscale {
                    self.tailscale = status;
                    self.notify_tailscale();
                }
            }
            CoreEvent::UploadSource { handle, result } => self.on_upload_source(&handle, result),
            CoreEvent::UploadHashed { handle, result } => self.on_upload_hashed(&handle, result),
            CoreEvent::UploadChunk { handle, offset, result } => self.on_upload_chunk(&handle, offset, result),
            CoreEvent::UploadPreviewReady { client, id, outcome } => match outcome {
                Ok(result) => {
                    if let Some(c) = self.clients.get(&client) {
                        let _ = c.tx.bulk_reply(Message::Response { id, result });
                    }
                }
                Err(error) => self.reply(client, id, Err(error)),
            },
            CoreEvent::Preview(event) => self.preview_event(event),
            CoreEvent::Desktop(event) => self.desktop_event(event),
            CoreEvent::Ssh(event) => self.on_ssh(event),
        }
        self.flush_batches();
        self.flush_outboxes();
        self.checkpoint_acks();
    }

    // ── Windows ───────────────────────────────────────────────────────────────────────

    fn send_to(&self, client: ClientKey, message: Message) {
        if let Some(c) = self.clients.get(&client) {
            let _ = c.tx.send(message);
        }
    }

    fn project_icon_request(&mut self, client: ClientKey, id: &RpcId, method: &str, params: Value) {
        let id = id.clone();
        let method = method.to_owned();
        if method == attach::names::PROJECT_ICON_FILE_CHUNK {
            let frame = Message::request(id.clone(), &method, params.clone()).to_json();
            if frame.len()+5 > 12*1024 {
                self.reply(client,id,Err(err(ErrorCode::LimitExceeded,"Icon frame exceeds 12 KiB")));
                return;
            }
        }
        if let Some(c)=self.clients.get_mut(&client) {
            let pending=match method.as_str() {
                attach::names::PROJECT_ICON_READ=>Some(&mut c.icon_read_pending),
                attach::names::PROJECT_ICON_FILE_CHUNK=>Some(&mut c.icon_chunk_pending),
                _=>None,
            };
            if let Some(pending)=pending {
                if *pending {
                    self.reply(client,id,Err(err(ErrorCode::LimitExceeded,"One icon chunk per direction may be outstanding.")));
                    return;
                }
                *pending=true;
            }
        }
        self.worker.submit(move |s| {
            let read = if method == attach::names::PROJECT_ICON_READ { serde_json::from_value::<attach::HubProjectIconReadParams>(params.clone()).ok() } else { None };
            let outcome = s.project_icons.request(&method, params).map_err(|e| err(ErrorCode::InvalidParams,e));
            if method == attach::names::PROJECT_ICON_READ {
                if outcome.is_ok() { if let Some(p)=read { if let Some((key,digest,edge,bytes))=s.project_icons.ui_variant(&p) {
                    let _=s.cache.cache_project_icon_variant(&key,&digest,edge,&bytes);
                }}}
                return Some(CoreEvent::ProjectIconRead { client, id, outcome });
            }
            if method == attach::names::PROJECT_ICON_FILE_CHUNK {return Some(CoreEvent::ProjectIconChunk{client,id,outcome});}
            if matches!(method.as_str(), attach::names::PROJECT_ICON_USE | attach::names::PROJECT_ICON_REMOVE | attach::names::PROJECT_ICON_DISMISS_ALTERNATIVE) {
                return Some(CoreEvent::ReplyAndNotify { client,id,outcome,notify:Message::notification(attach::names::PROJECT_ICON_CHANGED,to_value(&s.project_icons.list())) });
            }
            Some(CoreEvent::Reply{client,id,outcome})
        });
    }

    fn reply(&self, client: ClientKey, id: RpcId, outcome: Result<Value, ErrorObject>) {
        let message = match outcome {
            Ok(result) => Message::Response { id, result },
            Err(error) => Message::Error { id: Some(id), error },
        };
        self.send_to(client, message);
    }

    fn broadcast(&self, message: &Message) {
        for c in self.clients.values().filter(|c| c.hello == Hello::Attached) {
            let _ = c.tx.send(message.clone());
        }
    }

    pub(super) fn broadcast_foreground(&self, message: &Message) {
        for c in self.clients.values().filter(|c| c.hello == Hello::Attached && !c.background) {
            let _ = c.tx.send(message.clone());
        }
    }

    pub(super) fn notify_rate_limits(&mut self, result: Value) {
        let message = Message::notification(attach::names::RATE_LIMITS_CHANGED, result);
        for c in self.clients.values_mut().filter(|c| c.hello == Hello::Attached) {
            if c.background {
                c.missed.rate_limits = true;
            } else {
                let _ = c.tx.send(message.clone());
            }
        }
    }

    pub(super) fn notify_desktop_changed(&mut self, desktop: &attach::DesktopRef, needs_you: bool, message: Message) {
        for c in self.clients.values_mut().filter(|c| c.hello == Hello::Attached) {
            let edge = if needs_you {
                c.desktop_needs.insert(desktop.clone())
            } else {
                c.desktop_needs.remove(desktop)
            };
            if c.background && !edge {
                c.missed.desktops.insert(desktop.clone());
            } else {
                c.missed.desktops.remove(desktop);
                let _ = c.tx.send(message.clone());
            }
        }
    }

    fn notify_project_icons(&mut self, message: Message) {
        self.last_project_icons = Some(message.clone());
        for c in self.clients.values_mut().filter(|c| c.hello == Hello::Attached) {
            if c.background {
                c.missed.project_icons = true;
            } else {
                let _ = c.tx.send(message.clone());
            }
        }
    }

    fn notify_catalog_skills(&mut self) {
        let message = Message::notification(attach::names::CATALOG_SKILLS_CHANGED, json!({}));
        for c in self.clients.values_mut().filter(|c| c.hello == Hello::Attached) {
            if c.background {
                c.missed.catalog_skills = true;
            } else {
                let _ = c.tx.send(message.clone());
            }
        }
    }

    fn notify_tailscale(&mut self) {
        let message = Message::notification(ext::names::TAILSCALE_STATUS, to_value(&self.tailscale));
        for c in self.clients.values_mut().filter(|c| c.hello == Hello::Attached) {
            if c.background {
                c.missed.tailscale_status = true;
            } else {
                let _ = c.tx.send(message.clone());
            }
        }
    }

    fn deferred_notification_key(method: &str, params: &Value) -> Option<(String, String, String)> {
        if method == attach::names::NOTIFICATION {
            let target = params["target"].as_str().unwrap_or("").to_owned();
            let inner = params["method"].as_str().unwrap_or("");
            let p = &params["params"];
            match inner {
                names::DISCOVERY_UPDATED | names::PROJECT_UPDATED | names::TARGET_BROWSER_CHANGED => {
                    Some((target, inner.to_owned(), String::new()))
                }
                names::TARGET_BROWSER_TABS_CHANGED => p
                    .get("threadId")
                    .and_then(Value::as_str)
                    .map(|t| (target, inner.to_owned(), t.to_owned())),
                names::PROVIDER_UPDATED => p
                    .get("provider")
                    .and_then(|v| v.get("instance"))
                    .and_then(Value::as_str)
                    .map(|i| (target, inner.to_owned(), i.to_owned())),
                names::PROVIDER_INSTANCE_MAINTENANCE => p
                    .get("instance")
                    .and_then(Value::as_str)
                    .map(|i| (target, inner.to_owned(), i.to_owned())),
                names::MESH_BUDGET_CHANGED => p
                    .get("root")
                    .and_then(Value::as_str)
                    .map(|r| (target, inner.to_owned(), r.to_owned())),
                names::FORGE_PRS_CHANGED => {
                    let root = p.get("root").and_then(Value::as_str)?;
                    let branch = p.get("branch").and_then(Value::as_str).unwrap_or("");
                    Some((target, inner.to_owned(), format!("{root}\0{branch}")))
                }
                names::SCHEDULE_CHANGED => {
                    let id = p
                        .get("schedule")
                        .and_then(|s| s.get("id"))
                        .or_else(|| p.get("deleted"))
                        .and_then(Value::as_str)?;
                    Some((target, inner.to_owned(), id.to_owned()))
                }
                _ => None,
            }
        } else if matches!(method, ext::names::PROVIDERS_CHANGED | ext::names::DISCOVERY_CHANGED) {
            let scope = params.get("target").and_then(Value::as_str).unwrap_or("").to_owned();
            Some((scope, method.to_owned(), String::new()))
        } else {
            None
        }
    }

    fn broadcast_deferred_notification(&mut self, message: &Message) {
        let Message::Notification { method, params } = message else {
            self.broadcast(message);
            return;
        };
        if method == attach::names::PROJECT_ICON_PROGRESS {
            self.broadcast_foreground(message);
            return;
        }
        let key = Self::deferred_notification_key(method, params);
        for c in self.clients.values_mut().filter(|c| c.hello == Hello::Attached) {
            if c.background {
                c.missed.push_notification(key.clone(), message.clone());
            } else {
                let _ = c.tx.send(message.clone());
            }
        }
    }

    /// Replays non-urgent broadcasts skipped while `client` was in the background in arrival order.
    pub(super) fn flush_missed_background(&mut self, client: ClientKey) {
        let missed = {
            let Some(c) = self.clients.get_mut(&client) else { return };
            std::mem::take(&mut c.missed)
        };
        if missed.rate_limits {
            self.send_to(client, Message::notification(attach::names::RATE_LIMITS_CHANGED, self.limits_result()));
        }
        if !missed.views.is_empty() {
            let views: Vec<_> = missed.views.into_values().collect();
            self.send_to(client, Message::notification(ext::names::VIEW_CHANGED, to_value(&ext::ViewChangedParams { views })));
        }
        for desktop in missed.desktops {
            let entry = self.desktops.entry(&desktop);
            let removed = entry.is_none().then_some(desktop);
            let params = attach::DesktopChangedParams { desktop: entry, removed };
            self.send_to(client, Message::notification(attach::names::DESKTOP_CHANGED, to_value(&params)));
        }
        if missed.project_icons && let Some(msg) = self.last_project_icons.clone() {
            self.send_to(client, msg);
        }
        if missed.catalog_skills {
            self.send_to(client, Message::notification(attach::names::CATALOG_SKILLS_CHANGED, json!({})));
        }
        if missed.tailscale_status {
            self.send_to(client, Message::notification(ext::names::TAILSCALE_STATUS, to_value(&self.tailscale)));
        }
        for (_, msg) in missed.notifications {
            self.send_to(client, msg);
        }
        self.flush_upload_progress_for(client);
    }

    fn notify_all(&self, method: &str, params: Value) {
        self.broadcast(&Message::notification(method, params));
    }

    /// A [`RoutedNotification`], built around `params` without copying it (`to_value` of the
    /// struct would copy the whole event once more, for every event of every stream).
    fn routed_notification(target: &TargetId, method: &str, params: Value) -> Message {
        let mut n = serde_json::Map::new();
        n.insert("target".to_owned(), Value::String(target.as_str().to_owned()));
        n.insert("method".to_owned(), Value::String(method.to_owned()));
        n.insert("params".to_owned(), params);
        Message::notification(attach::names::NOTIFICATION, Value::Object(n))
    }

    fn on_detached(&mut self, client: ClientKey) {
        let Some(c) = self.clients.remove(&client) else {
            return;
        };
        if c.visible_requests
            .as_ref()
            .is_some_and(|cards| !cards.is_empty())
        {
            self.notifications.reconsider(Instant::now());
        }
        self.terminal_window_closed(client);
        self.dashboards_client_gone(client);
        self.target_browser_window_closed(client);
        self.voice_window_closed(client);
        self.voice_call_window_closed(client);
        self.agent_call_window_closed(client);
        self.attach_tunnels_client_gone(client);
        self.desktops_client_gone(client);
        self.browser_window_closed(client);
        self.cancel_preview_reads(client);
        self.detach_views(client, &c);
        for key in c.subs {
            self.release(client, &key);
        }
    }

    fn on_client(&mut self, client: ClientKey, message: Message) {
        match message {
            Message::Request { id, method, params } => {
                let outcome = self.on_client_request(client, &id, &method, params);
                if let Some(outcome) = outcome {
                    self.reply(client, id, outcome);
                }
            }
            Message::Notification { method, params } if method == ext::names::DIAGNOSTICS_EVENTS => {
                self.diagnostic_events(client, params);
            }
            Message::Notification { method, params } if method == attach::names::BROWSER_HOST => {
                if let Ok(update) = parse(params) {
                    self.browser_host_update(client, update);
                }
            }
            Message::Notification { method, params } if method == names::STREAM_CREDIT => {
                if let Ok(credit) = parse::<StreamCreditParams>(params)
                    && !self.attach_tunnel_client_credit(client, &credit)
                {
                    self.terminal_output_credit(client, &credit);
                }
            }
            Message::Notification { method, params }
                if method == attach::names::NOTIFICATION && self.clients.get(&client).is_some_and(|c| c.hello == Hello::Attached) =>
            {
                self.on_client_notification(params);
            }
            Message::Response { id, result } => self.browser_answer(client, &id, Ok(result)),
            Message::Error { id: Some(id), error } => self.browser_answer(client, &id, Err(error)),
            _ => {}
        }
    }

    fn on_client_notification(&mut self, params: Value) {
        let Ok(n) = serde_json::from_value::<RoutedNotification>(params) else { return };
        if n.method != names::STREAM_CREDIT {
            return; // the only window → target notification there is so far
        }
        let Ok(credit) = serde_json::from_value::<StreamCreditParams>(n.params) else { return };
        if let Some(conn) = self.targets.get_mut(&n.target).and_then(Target::ready_conn) {
            if conn.preview_streams.contains_key(&credit.stream) || conn.terminal_streams.contains_key(&credit.stream) || conn.voice_streams.contains_key(&credit.stream) || conn.attach_tunnels.contains_key(&credit.stream) {
                return; // The hub is the receiver on this stream.
            }
            let _ = conn.session.notify::<methods::StreamCredit>(&credit);
        }
        self.flush(&n.target);
    }

    /// Handles a window request. `None`: the answer comes later.
    fn on_client_request(&mut self, client: ClientKey, id: &RpcId, method: &str, params: Value) -> Option<Result<Value, ErrorObject>> {
        if method == attach::names::PING {
            return Some(Ok(json!({})));
        }
        let hello = self.clients.get(&client).map_or(Hello::None, |c| c.hello);
        if method == attach::names::HELLO {
            let result = self.on_hello(client, params);
            let compression = result.as_ref().ok().and_then(|r| r["compression"].as_str()).and_then(hird_protocol::compress::Algorithm::parse);
            let reports = self.cfg.host_update_report.is_some() || self.cfg.platform_update_report.is_some();
            let configure = result.is_ok() && hello == Hello::None && self.clients.get(&client).is_some_and(|c| c.link.capable);
            if compression.is_none() && !reports && !configure {
                return Some(result);
            }
            // Agreed: a plain notice names the algorithm, then everything is compressed, the
            // answer (often the largest message of an attach) included.
            if let Some(algorithm) = compression
                && let Some(c) = self.clients.get(&client)
            {
                let _ = c.tx.send(Message::notification(attach::names::COMPRESSION, json!({ "algorithm": algorithm.name() })));
                c.tx.start_compression(algorithm);
            }
            // The answer first, then how the last update ended.
            self.reply(client, id.clone(), result);
            if configure { self.diagnostic_config(client); }
            if reports {
                self.host_update_report(client);
            }
            return None;
        }
        if method == "hub/migration/commit" && matches!(hello, Hello::Attached)
                && self.clients.get(&client).is_some_and(|c| !c.remote)
                && self.settings.hub_id.as_deref().is_some_and(|id| Some(id) == params["hubId"].as_str()) {
                if self.verifying_migration && let Err(e) = std::fs::remove_file(self.cfg.paths.data_dir.join(crate::paths::IMPORT_VERIFY)) {
                    return Some(Err(err(ErrorCode::InternalError, e.to_string())));
                }
                self.verifying_migration = false;
                return Some(Ok(json!({})));
            }
        if self.verifying_migration && method != attach::names::SHUTDOWN {
            return Some(Err(err(ErrorCode::InvalidParams, "Verifying migration from YAAC. Reconnect after cutover.")));
        }
        if let Some(refused) = self.transfer_refuses(method) {
            return Some(Err(refused));
        }
        if self.retiring && matches!(method, ext::names::LOCAL_RETIRE | attach::names::SHUTDOWN | attach::names::TRANSFER_START | attach::names::UPDATE_REQUEST) {
            return Some(Err(hub_err("hub_retiring", "This PC's hub is already stopping.")));
        }
        if method == attach::names::UPDATE_REQUEST {
            // Frozen core: served whatever the client's build (docs/09-compatibility.md).
            return self.host_update_request(client, id, params);
        }
        let remote = self.clients.get(&client).is_some_and(|c| c.remote);
        if remote && method == attach::names::SHUTDOWN {
            // Whatever the builds: a phone never stops or replaces the PC's hub.
            return Some(Err(hub_err(ext::codes::REMOTE_NOT_ALLOWED, "The hub is stopped only from its own computer, never from a client over Tailscale.")));
        }
        if (self.installing_wsl_update() && method == attach::names::SHUTDOWN)
            || (self.wsl_update_running() && matches!(method, attach::names::TARGETS_ADD | attach::names::TARGETS_UPDATE | attach::names::TARGETS_REMOVE | attach::names::TARGETS_ENABLE | attach::names::TAILNET_SWITCH | attach::names::TAILNET_ADD | attach::names::TAILNET_REMOVE)) {
            return Some(Err(hub_err(attach::host_update::codes::IN_PROGRESS, "HIRD is installing an update on this PC.")));
        }
        if method == attach::names::TRANSFER_START && self.wsl_update_running() {
            return Some(Err(hub_err(attach::host_update::codes::IN_PROGRESS, "HIRD is updating the hub in WSL.")));
        }
        match (hello, method) {
            (Hello::Attached | Hello::HubOutdated, attach::names::SHUTDOWN) => {
                self.shutdown_pending = true;
                let id = id.clone();
                self.worker.submit(move |stores| {
                    stores.checkpoint();
                    Some(CoreEvent::ShutdownReady { client, id })
                });
                return None;
            }
            (Hello::Attached, _) => {}
            (Hello::None, _) => return Some(Err(hub_err(ext::codes::HELLO_REQUIRED, "send hub/hello first"))),
            (Hello::HubOutdated, _) => {
                return Some(Err(hub_err(ext::codes::HUB_OUTDATED, "the running hub is older than this window; send hub/shutdown")));
            }
            (Hello::WindowOutdated, _) => {
                return Some(Err(hub_err(ext::codes::WINDOW_OUTDATED, "this window is older than the running hub; update HIRD")));
            }
        }
        if method.starts_with("hub/projectIcon/") && self.transfer_quiesced() && !matches!(method,attach::names::PROJECT_ICON_LIST|attach::names::PROJECT_ICON_READ|attach::names::PROJECT_ICON_STATUS) {
            return Some(Err(err(ErrorCode::InvalidParams,"The hub is moving.")));
        }
        match method {
            attach::names::PROJECT_ICON_FILE_END => {
                let p=match parse(params){Ok(p)=>p,Err(e)=>return Some(Err(e))};
                self.icon_file_end(client,id,p)
            }
            attach::names::PROJECT_ICON_CANCEL if params.get("attemptId").is_some_and(|v| !v.is_null()) => {
                let p: attach::HubProjectIconCancelParams = match parse(params) { Ok(p) => p, Err(e) => return Some(Err(e)) };
                if p.staging_id.is_some(){return Some(Err(err(ErrorCode::InvalidParams,"Choose exactly one generation attempt or staging candidate.")));}
                self.icon_cancel_attempt(client, id, p.op_id, p.attempt_id.expect("attemptId validated"));
                None
            }
            "hub/projectIcon/generate" => self.icon_generate(client, id, params),
            "hub/projectIcon/setGenerator" => self.icon_set_generator(client, id, params),
            ext::names::LOCAL_RETIRE => {
                if remote {
                    return Some(Err(hub_err(ext::codes::REMOTE_NOT_ALLOWED, "This hub can only be removed from its own computer.")));
                }
                if self.transfer.is_some() {
                    return Some(Err(hub_err(attach::hub_transfer::codes::MOVING, "Wait for the hub move to finish before removing This PC.")));
                }
                if self.host_update.is_some() {
                    return Some(Err(hub_err(attach::host_update::codes::IN_PROGRESS, "Wait for the update to finish before removing This PC.")));
                }
                if self.shutdown_pending {
                    return Some(Err(hub_err("hub_stopping", "This PC's hub is already stopping.")));
                }
                if let Err(e) = parse::<ext::LocalRetireParams>(params) {
                    return Some(Err(e));
                }
                self.retiring = true;
                let paths = self.cfg.paths.clone();
                let id = id.clone();
                self.worker.submit(move |stores| {
                    stores.checkpoint();
                    let choice = crate::autostart::save_local_hub_choice(&paths, false);
                    Some(CoreEvent::RetireReady { client, id, choice })
                });
                None
            }
            method if method.starts_with("hub/projectIcon/") && !matches!(method, "hub/projectIcon/generate" | "hub/projectIcon/setGenerator") => {
                if self.transfer_quiesced() && !matches!(method, attach::names::PROJECT_ICON_LIST | attach::names::PROJECT_ICON_READ | attach::names::PROJECT_ICON_STATUS) {
                    return Some(Err(err(ErrorCode::InvalidParams, "The hub is moving.")));
                }
                self.project_icon_request(client, id, method, params);
                None
            }
            attach::names::TARGETS_LIST => Some(Ok(to_value(&TargetsListResult { targets: self.entries() }))),
            attach::names::TRANSFER_CANDIDATES => {
                self.transfer_candidates(client, id);
                None
            }
            attach::names::TRANSFER_START => self.transfer_start(client, id, params),
            attach::names::TAILNET_MACHINES
            | attach::names::TAILNET_SWITCH
            | attach::names::TAILNET_ADD
            | attach::names::TAILNET_REMOVE
            | attach::names::TAILNET_DISMISS
            | attach::names::TAILNET_PLAN
            | attach::names::TAILNET_MIGRATE
            | attach::names::TAILNET_MIGRATE_CONTINUE
            | attach::names::TAILNET_MIGRATE_STOP
            | attach::names::TAILNET_MIGRATION_GET
            | attach::names::TAILNET_MIGRATION_CLOSE
            | attach::names::TAILNET_REVERT
            | attach::names::TAILNET_FORGET_SSH => {
                self.tailnet_request(client, id, method, params)
            }
            attach::names::TRANSFER_CONFIRM => Some(self.transfer_confirm(params)),
            attach::names::RATE_LIMITS_GET => Some(parse(params).and_then(|p| self.limits_get(&p))),
            attach::names::TARGETS_ADD => Some(parse(params).and_then(|p| self.targets_add(p))),
            attach::names::TARGETS_UPDATE => Some(parse(params).and_then(|p| self.targets_update(p))),
            attach::names::TARGETS_REMOVE => Some(parse(params).and_then(|p| self.targets_remove(&p))),
            attach::names::TARGETS_ENABLE => Some(parse(params).and_then(|p| self.targets_enable(&p))),
            attach::names::REQUEST => match parse::<RoutedRequest>(params) {
                Ok(request) => self.on_routed(client, id, request),
                Err(e) => Some(Err(e)),
            },
            attach::names::THREAD_FAMILY_FORECAST => match parse(params) {
                Ok(selection) => self.start_family_forecast(client, id, selection),
                Err(error) => Some(Err(error)),
            },
            attach::names::THREAD_FAMILY_BULK_FORECAST => match parse(params) {
                Ok(selection) => self.start_bulk_family_forecast(client, id, selection),
                Err(error) => Some(Err(error)),
            },
            attach::names::THREAD_FAMILY_APPLY => match parse(params) {
                Ok(selection) => self.start_family_apply(client, id, selection),
                Err(error) => Some(Err(error)),
            },
            attach::names::HOUSEKEEPING_STATUS => match parse(params) {
                Ok(selection) => {
                    self.family_status(client, id, selection);
                    None
                }
                Err(error) => Some(Err(error)),
            },
            ext::names::TARGETS_RECONNECT => Some(parse::<TargetRef>(params).and_then(|p| {
                let t = self.targets.get(&p.id).ok_or_else(|| err(ErrorCode::TargetUnknown, "no such target"))?;
                if let Some((_, _, wake)) = &t.supervisor {
                    wake.retry();
                }
                Ok(json!({}))
            })),
            ext::names::TARGETS_START => match parse::<TargetRef>(params) {
                Ok(p) => self.targets_start(client, id, &p.id),
                Err(e) => Some(Err(e)),
            },
            attach::names::TARGETS_UPDATE_DAEMON => match parse::<TargetsUpdateDaemonParams>(params) {
                Ok(p) => self.targets_update_daemon(client, id, &p.id),
                Err(e) => Some(Err(e)),
            },
            ext::names::WSL_DISTROS => {
                self.wsl_distros(client, id);
                None
            }
            ext::names::STATUS => {
                self.dump_load(Instant::now());
                Some(Ok(to_value(&self.status())))
            }
            ext::names::THREADS_FIND_TEXT => match parse::<text_search::Params>(params) {
                Ok(p) => {
                    self.search_text(p, text_search::Reply::Window(client, id.clone()));
                    None
                }
                Err(e) => Some(Err(e)),
            },
            ext::names::THREADS_FIND => match parse::<FindParams>(params) {
                Ok(p) => {
                    self.find_threads(client, id, p);
                    None
                }
                Err(e) => Some(Err(e)),
            },
            ext::names::THREADS_LOOKUP => match parse::<LookupParams>(params) {
                Ok(p) => {
                    let targets = self.lookup_targets(p.target.as_ref());
                    self.start_lookup(&p.id, &targets, LookupFor::Window { client, id: id.clone() });
                    None
                }
                Err(e) => Some(Err(e)),
            },
            ext::names::VIEW_GET => {
                let known = parse::<ext::ViewGetParams>(params).ok().and_then(|p| p.revision);
                self.store_reply(client, id, move |s| s.drafts.views().map(|views| {
                    let revision = ext::views_revision(&views);
                    let unchanged = known.as_deref() == Some(revision.as_str());
                    to_value(&ext::ViewGetResult { views: if unchanged { vec![] } else { views }, revision: Some(revision), unchanged })
                }).map_err(|e| e.to_string()));
                None
            }
            ext::names::TAGS_GET => {
                self.store_reply(client, id, |s| s.drafts.tags().map(|tags| to_value(&ext::TagsResult { tags })).map_err(|e| e.to_string()));
                None
            }
            ext::names::TAGS_PUT => match parse::<ext::TagPutParams>(params) {
                Ok(p) => {
                    self.tags_job(client, id, move |s| {
                        let tag = s.drafts.put_tag(p.tag)?;
                        Ok((to_value(&ext::TagPutResult { tag }), Vec::new()))
                    });
                    None
                }
                Err(e) => Some(Err(e)),
            },
            ext::names::TAGS_DELETE => match parse::<ext::TagDeleteParams>(params) {
                Ok(p) => {
                    self.tags_job(client, id, move |s| Ok((json!({}), s.drafts.delete_tag(&p.id)?)));
                    None
                }
                Err(e) => Some(Err(e)),
            },
            ext::names::VIEW_SET => match parse::<ext::ViewSetParams>(params) {
                Ok(p) => {
                    self.set_views(vec![p], Some((client, id.clone(), true)));
                    None
                }
                Err(e) => Some(Err(e)),
            },
            attach::names::INBOX_LIST => Some(Ok(self.inbox_list())),
            attach::names::DASHBOARD_WATCH | attach::names::DASHBOARD_UNWATCH => self.dashboard_request(client, id, method, params),
            attach::names::INDEX_ROWS => self.index_rows(client, id, params),
            attach::names::INDEX_GET => Some(parse::<attach::ThreadRef>(params).map(|t| to_value(&self.index_get(client, &t)))),
            attach::names::CLIENT_VISIBILITY => Some(parse::<attach::ClientVisibilityParams>(params)
                .map(|p| to_value(&self.client_visibility(client, p)))),
            attach::names::NOTIFICATIONS_SUBSCRIBE => {
                if let Some(c) = self.clients.get_mut(&client) {
                    c.feed = true;
                    c.feed_revision = Some(self.notifications.feed.revision);
                }
                Some(Ok(to_value(&self.notifications.feed)))
            }
            attach::names::NOTIFICATIONS_RESPOND => match parse::<attach::FeedRespondParams>(params) {
                Ok(p) => self.feed_respond(client, id, p),
                Err(e) => Some(Err(e)),
            },
            attach::names::NOTIFICATIONS_VISIBLE => Some(parse::<HashSet<attach::RequestLocation>>(params).map(|visible| {
                self.clients.get_mut(&client).unwrap().visible_requests = Some(visible);
                self.notifications.reconsider(Instant::now());
                while let Some(open) = self.notifications.open.pop_front() {
                    self.send_to(client, Message::notification(attach::names::NOTIFICATIONS_OPEN, to_value(&open)));
                }
                json!({})
            })),
            ext::names::VIEW_SHOWING => match parse::<ext::ViewShowingParams>(params) {
                Ok(p) => {
                    if let Some(c) = self.clients.get_mut(&client) {
                        c.showing = p.threads.into_iter().map(|t| (t.target, t.thread_id)).collect();
                    }
                    Some(Ok(json!({})))
                }
                Err(e) => Some(Err(e)),
            },
            ext::names::VIEW_SET_MANY => match parse::<ext::ViewSetManyParams>(params) {
                Ok(p) => {
                    self.set_views(p.entries, Some((client, id.clone(), false)));
                    None
                }
                Err(e) => Some(Err(e)),
            },
            ext::names::TARGETS_LOG => Some(parse::<TargetRef>(params).and_then(|p| {
                if !self.targets.contains_key(&p.id) {
                    return Err(err(ErrorCode::TargetUnknown, "no such target"));
                }
                let steps = self.steps.get(&p.id).map(|s| s.iter().cloned().collect()).unwrap_or_default();
                Ok(to_value(&TargetLogResult { steps }))
            })),
            ext::names::PROJECTS_LIST => match parse::<TargetRef>(params) {
                Ok(p) => {
                    self.store_reply(client, id, move |s| {
                        s.cache.projects(&p.id).map(|projects| json!({ "projects": projects })).map_err(|e| e.to_string())
                    });
                    None
                }
                Err(e) => Some(Err(e)),
            },
            attach::names::CATALOG_SKILLS => match parse::<hird_protocol::CatalogSkillsParams>(params) {
                Ok(p) => {
                    self.store_reply(client, id, move |s| s.drafts.catalog(&p).map(|r| to_value(&r)));
                    None
                }
                Err(e) => Some(Err(e)),
            },
            attach::names::CATALOG_SKILL_SAVE => match parse::<hird_protocol::CatalogSkillSave>(params) {
                Ok(p) => {
                    let id = id.clone();
                    self.worker.submit(move |s| {
                        let outcome = s.drafts.save_catalog_skill(p).map(|r| to_value(&r))
                            .map_err(|e| err(ErrorCode::InvalidParams, e));
                        Some(CoreEvent::CatalogWindow { client, id, outcome, changed: true })
                    });
                    None
                }
                Err(e) => Some(Err(e)),
            },
            ext::names::THEMES_IMPORT => match parse::<ext::ThemeImportParams>(params) {
                Ok(p) => {
                    let id = id.clone();
                    self.worker.submit(move |s| {
                        let key = crate::imports::THEME_KEY;
                        let outcome = (|| {
                            let stored = s.cache.ui_state(key).map_err(|e| err(ErrorCode::InternalError, e.to_string()))?;
                            let value = crate::imports::import_theme(stored.as_ref(), &p.json).map_err(|e| err(ErrorCode::InvalidParams, e))?;
                            s.cache.set_ui_state(key, &value).map_err(|e| err(ErrorCode::InternalError, e.to_string()))?;
                            Ok(to_value(&ext::UiStateChangedParams { key: key.to_owned(), value }))
                        })();
                        let notify = Message::notification(ext::names::UI_STATE_CHANGED, outcome.clone().unwrap_or_default());
                        Some(CoreEvent::ReplyAndNotify { client, id, outcome, notify })
                    });
                    None
                }
                Err(e) => Some(Err(e)),
            },
            ext::names::FONTS_IMPORT => match parse::<ext::FontImportParams>(params) {
                Ok(p) => {
                    let id = id.clone();
                    let root = self.cfg.paths.data_dir.join("fonts");
                    self.worker.submit(move |s| {
                        let outcome = import_font(s, &root, &p);
                        let _ = s.drafts.blob_delete(&p.blob_id);
                        let notify = Message::notification(ext::names::FONTS_CHANGED, json!({}));
                        Some(CoreEvent::ReplyAndNotify { client, id, outcome, notify })
                    });
                    None
                }
                Err(e) => Some(Err(e)),
            },
            ext::names::FONTS_LIST => {
                let root = self.cfg.paths.data_dir.join("fonts");
                self.store_reply(client, id, move |_| Ok(to_value(&ext::FontsListResult { fonts: crate::imports::list_fonts(&root) })));
                None
            }
            ext::names::FONTS_READ => match parse::<ext::FontReadParams>(params) {
                Ok(p) => {
                    let root = self.cfg.paths.data_dir.join("fonts");
                    self.store_reply(client, id, move |_| crate::imports::read_font(&root, &p).map(|r| to_value(&r)));
                    None
                }
                Err(e) => Some(Err(e)),
            },
            attach::names::CATALOG_SKILL_REMOVE => match parse::<hird_protocol::CatalogSkillRemove>(params) {
                Ok(p) => {
                    let id = id.clone();
                    self.worker.submit(move |s| {
                        let outcome = s.drafts.remove_catalog_skill(&p).map(|()| json!({}))
                            .map_err(|e| err(ErrorCode::InvalidParams, e));
                        Some(CoreEvent::CatalogWindow { client, id, outcome, changed: true })
                    });
                    None
                }
                Err(e) => Some(Err(e)),
            },
            ext::names::SETTINGS_GET => Some(Ok(to_value(&SettingsResult { settings: self.settings.hub.clone(), effective_time_zone: self.settings.hub.effective_time_zone(), tailscale: self.tailscale.clone() }))),
            ext::names::SETTINGS_UPDATE => Some(parse::<SettingsUpdateParams>(params).and_then(|p| {
                if remote && (p.always.is_some() || p.idle_exit_secs.is_some()) {
                    // When the hub runs and exits is decided on its computer. (A phone may
                    // still turn `tailscaleAttach` off, which only ends its own access.)
                    return Err(hub_err(ext::codes::REMOTE_NOT_ALLOWED, "Whether the hub starts at login and keeps running is set on its own computer."));
                }
                if let Some(periods) = &p.agent_call_quiet_periods
                    && (periods.len() > 32 || periods.iter().any(|p| !p.valid())
                        || periods.iter().collect::<HashSet<_>>().len() != periods.len()) {
                    return Err(err(ErrorCode::InvalidParams, "Use at most 32 distinct quiet periods with different start and end times."));
                }
                if let Some(secs) = p.agent_call_ring_secs
                    && !(crate::settings::MIN_AGENT_CALL_RING_SECS..=crate::settings::MAX_AGENT_CALL_RING_SECS).contains(&secs)
                {
                    return Err(err(ErrorCode::InvalidParams, "Enter a call wait duration between 1 minute and 1 hour (60 to 3600 seconds)."));
                }
                if let Some(zone) = &p.time_zone && !zone.is_empty() && zone.parse::<chrono_tz::Tz>().is_err() {
                    return Err(err(ErrorCode::InvalidParams, "Enter an IANA time zone such as America/Sao_Paulo, or use the system time zone."));
                }
                let previous = self.settings.hub.clone();
                if let Some(zone) = &p.time_zone { self.settings.hub.time_zone = (!zone.is_empty()).then(|| zone.clone()); }
                if let Some(settings) = &p.explanations { self.settings.hub.explanations = settings.clone(); }
                if let Some(settings) = p.notifications { self.settings.hub.notifications = settings; }
                if let Some(policy) = p.agent_call_policy { self.settings.hub.agent_call_policy = policy; }
                if let Some(secs) = p.agent_call_ring_secs { self.settings.hub.agent_call_ring_secs = secs; }
                if let Some(periods) = &p.agent_call_quiet_periods { self.settings.hub.agent_call_quiet_periods = periods.clone(); }
                if let Some(on) = p.diagnostic_telemetry { self.settings.hub.diagnostic_telemetry = on; }
                if let Some(on) = p.auto_settle_on_pr_merge {
                    if on != self.settings.hub.auto_settle_on_pr_merge {
                        self.settings.hub.auto_settle_on_pr_merge = on;
                        self.settings.hub.auto_settle_epoch = on.then(|| new_id("settle"));
                        self.last_settle_poll = None;
                        self.settle_cursor.clear();
                    }
                }
                if let Some(always) = p.always {
                    self.settings.hub.always = always;
                }
                if let Some(secs) = p.idle_exit_secs {
                    self.settings.hub.idle_exit_secs = secs;
                }
                if let Some(on) = p.tailscale_attach {
                    self.settings.hub.tailscale_attach = on;
                }
                if let Err(e) = self.save_settings() {
                    self.settings.hub = previous;
                    return Err(e);
                }
                if self.settings.hub.diagnostic_telemetry != previous.diagnostic_telemetry { self.diagnostic_setting_changed(); }
                if p.time_zone.is_some() {
                    self.agent_call_quiet_changed();
                    self.broadcast(&Message::notification("hub/timeZone", json!({"configured": self.settings.hub.time_zone, "effective":self.settings.hub.effective_time_zone()})));
                }
                if p.agent_call_quiet_periods.is_some() {
                    self.agent_call_quiet_changed();
                    self.broadcast(&Message::notification("hub/agentCall/quietPeriods", to_value(&self.settings.hub.agent_call_quiet_periods)));
                }
                if p.agent_call_policy.is_some() {
                    self.agent_call_policy_changed();
                    self.broadcast(&Message::notification("hub/agentCall/policy", to_value(&self.settings.hub.agent_call_policy)));
                }
                if p.agent_call_ring_secs.is_some() {
                    self.broadcast(&Message::notification("hub/agentCall/ringSecs", to_value(&self.settings.hub.effective_agent_call_ring_secs())));
                }
                let on = self.settings.hub.tailscale_attach;
                self.tailscale_on.send_if_modified(|current| std::mem::replace(current, on) != on);
                if p.explanations.is_some() {
                    self.broadcast(&Message::notification("hub/approvals/settings", to_value(&self.settings.hub.explanations)));
                }
                if p.notifications.is_some() {
                    self.broadcast(&Message::notification("hub/notifications/settings", to_value(&self.settings.hub.notifications)));
                    self.notifications.reconsider(Instant::now());
                }
                Ok(to_value(&SettingsResult { settings: self.settings.hub.clone(), effective_time_zone: self.settings.hub.effective_time_zone(), tailscale: self.tailscale.clone() }))
            })),
            ext::names::CACHE_CLEAR => {
                self.clear_cache(client, id.clone());
                None
            }
            ext::names::UI_STATE_GET => match parse::<ext::UiStateGetParams>(params) {
                Ok(p) => {
                    self.store_reply(client, id, move |s| {
                        let mut values = serde_json::Map::new();
                        for key in p.keys {
                            if let Some(v) = s.cache.ui_state(&key).map_err(|e| e.to_string())? {
                                let v = if key == attach::COMPOSER_HISTORY {
                                    json!(attach::history_entries(&v).collect::<Vec<_>>())
                                } else {
                                    v
                                };
                                values.insert(key, v);
                            }
                        }
                        Ok(to_value(&ext::UiStateGetResult { values }))
                    });
                    None
                }
                Err(e) => Some(Err(e)),
            },
            ext::names::UI_STATE_SET => match parse::<UiStateSetParams>(params) {
                Ok(p) => {
                    self.store_reply(client, id, move |s| s.cache.set_ui_state(&p.key, &p.value).map(|()| json!({})).map_err(|e| e.to_string()));
                    None
                }
                Err(e) => Some(Err(e)),
            },
            attach::names::COMPOSER_HISTORY_PUSH => match parse::<attach::ComposerHistoryPush>(params) {
                Ok(p) if attach::history_entry(&p.text) => {
                    self.store_reply(client, id, move |s| {
                        let key = attach::COMPOSER_HISTORY;
                        let stored = s.cache.ui_state(key).map_err(|e| e.to_string())?.unwrap_or_default();
                        let history = std::iter::once(p.text.as_str()).chain(attach::history_entries(&stored))
                            .take(attach::COMPOSER_HISTORY_LIMIT).collect::<Vec<_>>();
                        s.cache.set_ui_state(key, &json!(history)).map_err(|e| e.to_string())?;
                        Ok(json!({}))
                    });
                    None
                }
                Ok(_) => Some(Err(err(ErrorCode::InvalidParams, "message is empty or too large for history"))),
                Err(e) => Some(Err(e)),
            },
            ext::names::DRAFTS_LIST => {
                self.store_reply(client, id, |s| {
                    s.drafts.list().map(|drafts| to_value(&DraftsListResult { drafts })).map_err(|e| e.to_string())
                });
                None
            }
            ext::names::DRAFTS_PUT => match parse::<Draft>(params) {
                Ok(d) => {
                    self.store_reply(client, id, move |s| s.drafts.put(&d).map(|d| to_value(&d)).map_err(|e| e.to_string()));
                    None
                }
                Err(e) => Some(Err(e)),
            },
            ext::names::DRAFTS_DELETE => match parse::<DraftKey>(params) {
                Ok(k) => {
                    self.store_reply(client, id, move |s| s.drafts.delete(&k.key).map(|()| json!({})).map_err(|e| e.to_string()));
                    None
                }
                Err(e) => Some(Err(e)),
            },
            ext::names::OPERATIONS_LIST => {
                self.store_reply(client, id, |s| {
                    s.drafts.operations().map(|operations| to_value(&OperationsListResult { operations })).map_err(|e| e.to_string())
                });
                None
            }
            ext::names::OPERATIONS_DISMISS => match parse::<OperationRef>(params) {
                Ok(o) => {
                    self.store_reply(client, id, move |s| s.drafts.op_done(&o.op_id).map(|()| json!({})).map_err(|e| e.to_string()));
                    None
                }
                Err(e) => Some(Err(e)),
            },
            ext::names::UPLOAD_START => Some(parse::<ext::UploadStartParams>(params).and_then(|p| self.upload_start(p))),
            ext::names::UPLOAD_CANCEL => Some(parse::<ext::UploadHandleParams>(params).map(|p| self.upload_cancel(&p.handle))),
            ext::names::UPLOAD_LIST => Some(Ok(self.upload_list())),
            attach::names::UPLOAD_PREVIEW => match parse(params).and_then(|p| self.upload_preview(client, id, p)) {
                Ok(()) => None,
                Err(error) => Some(Err(error)),
            },
            name if name.starts_with("hub/terminal/") => self.terminal_request(client, id, name, params),
            name if name.starts_with("hub/voice/") => self.voice_request(client, id, name, params),
            name if name.starts_with("hub/desktop/") => self.desktop_request(client, id, name, params),
            attach::names::TARGET_BROWSER_PICTURES => Some(parse::<attach::TargetBrowserPicturesParams>(params).and_then(|p| self.browser_pictures_open(client, &p))),
            attach::names::USER_ACTIVITY => { self.agent_call_user_activity(client); Some(Ok(json!({}))) },
            attach::names::AGENT_CALL_ANSWER => Some(self.agent_call_answer(client, params)),
            attach::names::AGENT_CALL_DISMISS => Some(self.agent_call_dismiss(client, params)),
            name if name.starts_with("hub/voiceCall/") => self.voice_call_request(client, id, name, params),
            attach::names::PREVIEW_TUNNEL => match parse(params) {
                Ok(p) => self.attach_tunnel_open(client, id, p),
                Err(e) => Some(Err(e)),
            },
            attach::names::PREVIEW_TUNNEL_CLOSE => Some(parse(params).map(|p| {
                self.attach_tunnel_client_close(client, &p);
                json!({})
            })),
            attach::names::PREVIEW_PROXY => Some(parse(params).and_then(|p| self.preview_proxy(p))),
            attach::names::PREVIEW_PROXY_CLOSE => Some(parse(params).and_then(|p| self.preview_proxy_close(p))),
            attach::names::PREVIEW_OPEN => Some(parse(params).and_then(|p| self.preview_open(p))),
            attach::names::PREVIEW_CLOSE => Some(parse(params).and_then(|p| self.preview_close(p))),
            attach::names::PREVIEW_LIST => Some(Ok(self.preview_list())),
            ext::names::BLOB_BEGIN => match parse::<ext::BlobBeginParams>(params) {
                Ok(p) => {
                    let max = self.cfg.uploads.max_blob;
                    self.blob_reply(client, id, move |s| {
                        let blob_id = s.drafts.blob_begin(&p.draft, &p.name, p.media_type.as_deref(), p.size, max)?;
                        Ok(to_value(&ext::BlobBeginResult { blob_id }))
                    });
                    None
                }
                Err(e) => Some(Err(e)),
            },
            ext::names::BLOB_APPEND => match parse::<ext::BlobAppendParams>(params) {
                Ok(p) => {
                    // Decoded on the store worker, not here.
                    self.blob_reply(client, id, move |s| {
                        use base64::Engine as _;
                        let bytes = base64::engine::general_purpose::STANDARD
                            .decode(p.data_base64.as_bytes())
                            .map_err(|e| crate::drafts::DraftsError::Blob { code: "invalid_params", message: format!("dataBase64: {e}") })?;
                        if bytes.len() > ext::BLOB_CHUNK_MAX {
                            return Err(crate::drafts::DraftsError::Blob {
                                code: "invalid_params",
                                message: format!("a chunk is at most {} bytes", ext::BLOB_CHUNK_MAX),
                            });
                        }
                        let received = s.drafts.blob_append(&p.blob_id, p.offset, &bytes)?;
                        Ok(to_value(&ext::BlobAppendResult { received }))
                    });
                    None
                }
                Err(e) => Some(Err(e)),
            },
            ext::names::BLOB_END => match parse::<ext::BlobRef>(params) {
                Ok(p) => {
                    self.blob_reply(client, id, move |s| Ok(to_value(&s.drafts.blob_end(&p.blob_id)?)));
                    None
                }
                Err(e) => Some(Err(e)),
            },
            ext::names::BLOB_READ => match parse::<ext::BlobReadParams>(params) {
                Ok(p) => {
                    self.blob_reply(client, id, move |stores| {
                        use base64::Engine as _;
                        use std::io::{Read, Seek, SeekFrom};
                        let Some((blob, path)) = stores.drafts.blob(&p.blob_id)? else {
                            return Ok(json!({ "present": false }));
                        };
                        if !blob.media_type.as_deref().is_some_and(|mime| mime.starts_with("image/")) {
                            return Ok(json!({ "present": false }));
                        }
                        let mut file = std::fs::File::open(path)?;
                        let offset = p.offset.min(blob.size);
                        file.seek(SeekFrom::Start(offset))?;
                        let mut bytes = vec![0; usize::try_from(blob.size - offset).map_or(ext::BLOB_CHUNK_MAX, |n| n.min(ext::BLOB_CHUNK_MAX))];
                        file.read_exact(&mut bytes)?;
                        Ok(json!({ "present": true, "size": blob.size, "mediaType": blob.media_type,
                            "more": offset + (bytes.len() as u64) < blob.size,
                            "dataBase64": base64::engine::general_purpose::STANDARD.encode(bytes) }))
                    });
                    None
                }
                Err(e) => Some(Err(e)),
            },
            ext::names::BLOB_LIST => match parse::<ext::BlobListParams>(params) {
                Ok(p) => {
                    self.blob_reply(client, id, move |s| Ok(to_value(&ext::BlobListResult { blobs: s.drafts.blobs(p.draft.as_deref())? })));
                    None
                }
                Err(e) => Some(Err(e)),
            },
            ext::names::BLOB_DELETE => match parse::<ext::BlobRef>(params) {
                Ok(p) => {
                    self.blob_reply(client, id, move |s| s.drafts.blob_delete(&p.blob_id).map(|()| json!({})));
                    None
                }
                Err(e) => Some(Err(e)),
            },
            ext::names::DEBUG_DROP_CONNECTION if self.cfg.test_methods => Some(parse::<TargetRef>(params).map(|p| {
                if let Some(kill) = self.targets.get_mut(&p.id).and_then(|t| t.conn.as_mut()).and_then(|c| c.kill.take()) {
                    let _ = kill.send(());
                }
                json!({})
            })),
            m if m.starts_with("hub/ssh/") => self.ssh_request(client, id, m, params),
            _ => Some(Err(err(ErrorCode::MethodNotFound, format!("unknown hub method {method}")))),
        }
    }

    fn store_reply(
        &self,
        client: ClientKey,
        id: &RpcId,
        job: impl FnOnce(&mut crate::worker::Stores) -> Result<Value, String> + Send + 'static,
    ) {
        let id = id.clone();
        self.worker.submit(move |stores| {
            let outcome = job(stores).map_err(|e| err(ErrorCode::InternalError, e));
            Some(CoreEvent::Reply { client, id, outcome })
        });
    }

    /// A change to the tag list in the durable store: its answer, the list after it, and the
    /// threads it changed. Refusals keep their own error code.
    fn tags_job(
        &self,
        client: ClientKey,
        id: &RpcId,
        job: impl FnOnce(&mut crate::worker::Stores) -> Result<(Value, Vec<ext::ThreadView>), crate::drafts::DraftsError> + Send + 'static,
    ) {
        let id = id.clone();
        self.worker.submit(move |stores| {
            let to_rpc = |e: crate::drafts::DraftsError| match e {
                crate::drafts::DraftsError::Blob { code, message } => hub_err(code, message),
                other => err(ErrorCode::InternalError, other.to_string()),
            };
            let done = job(stores).and_then(|(value, views)| Ok((value, views, stores.drafts.tags()?)));
            Some(match done {
                Ok((value, views, tags)) => CoreEvent::TagsChanged { client, id, outcome: Ok(value), tags, views },
                Err(e) => CoreEvent::TagsChanged { client, id, outcome: Err(to_rpc(e)), tags: Vec::new(), views: Vec::new() },
            })
        });
    }

    /// A draft-store job whose refusals keep their own error code.
    fn blob_reply(
        &self,
        client: ClientKey,
        id: &RpcId,
        job: impl FnOnce(&mut crate::worker::Stores) -> Result<Value, crate::drafts::DraftsError> + Send + 'static,
    ) {
        let id = id.clone();
        self.worker.submit(move |stores| {
            let outcome = job(stores).map_err(|e| match e {
                crate::drafts::DraftsError::Blob { code, message } => hub_err(code, message),
                other => err(ErrorCode::InternalError, other.to_string()),
            });
            Some(CoreEvent::Reply { client, id, outcome })
        });
    }

    fn on_hello(&mut self, client: ClientKey, params: Value) -> Result<Value, ErrorObject> {
        let hello: HelloParams = parse(params)?;
        let order = compare_builds(&hello.build, &self.cfg.build);
        let state = match order {
            std::cmp::Ordering::Equal => Hello::Attached,
            std::cmp::Ordering::Greater => Hello::HubOutdated,
            std::cmp::Ordering::Less => Hello::WindowOutdated,
        };
        let first = self.clients.get(&client).is_some_and(|c| c.hello == Hello::None);
        if let Some(c) = self.clients.get_mut(&client) {
            c.hello = state;
            if first && state == Hello::Attached {
                c.message_device = hello.message_device.filter(|device| {
                    let name = &device.hostname;
                    !name.is_empty() && name.len() <= 253 && name.trim() == name
                        && !name.chars().any(char::is_control)
                        && matches!(device.kind, hird_protocol::MessageClientKind::Egui | hird_protocol::MessageClientKind::Android)
                });
                c.view_lease = hello.view_lease.filter(|lease| !lease.is_empty() && lease.len() <= 128 && !lease.chars().any(char::is_control));
                c.link.capable = hello.connection_diagnostics == Some(true);
                self.diagnostics.register(client, c);
                c.index_patches = hello.index_patches == Some(true);
                if hello.activity_counts == Some(true) {
                    c.activity = Some(Default::default());
                    self.activity.dirty = true;
                }
                c.packed_index = hello.packed_index == Some(true);
                c.feed_patches = hello.request_feed_patches == Some(true);
                c.background = hello.background == Some(true);
                c.desktop_needs = self.desktops.needs_you_refs();
                c.follow_background();
                let ms = hello.stream_coalesce_ms.unwrap_or(if c.remote { REMOTE_COALESCE_MS } else { 0 });
                c.outbox.window = Duration::from_millis(u64::from(ms.min(500)));
            }
        }
        if state == Hello::Attached && self.clients.get(&client).is_some_and(|c| !c.background) {
            self.send_telemetry_snapshots(client);
        }
        if first && state == Hello::Attached
            && self.clients.get(&client).is_some_and(|c| {
                c.message_device.as_ref().is_some_and(|d| d.kind == hird_protocol::MessageClientKind::Android)
            })
        {
            self.agent_call_android_attached(client);
        }
        if first && state == Hello::Attached {
            // Project name notices no window has shown yet (cross-machine-projects).
            self.worker.submit(|s| s.project_icons.name_notices().ok().filter(|n| !n.is_empty())
                .map(|notices| CoreEvent::ProjectNames { renames: Vec::new(), notices }));
        }
        // The same window run attaching again: its old connection is dead even if this hub
        // has not seen it close (a phone's stalled link, P618). Its dictations end now, so the
        // window can start them again on this connection (one per thread on a target).
        if first && state == Hello::Attached
            && let Some(lease) = self.clients.get(&client).and_then(|c| c.view_lease.clone())
        {
            let old: Vec<ClientKey> = self.clients.iter()
                .filter(|(k, c)| **k != client && c.view_lease.as_deref() == Some(lease.as_str()))
                .map(|(k, _)| *k)
                .collect();
            for k in old {
                if let Some(c) = self.clients.get_mut(&k) { c.dictation_superseded = true; }
                self.voice_window_closed(k);
            }
        }
        if state == Hello::WindowOutdated {
            return Err(hub_err(
                ext::codes::WINDOW_OUTDATED,
                format!("This window ({}) is older than the running hub ({}). Update HIRD.", hello.build, self.cfg.build),
            ));
        }
        self.idle_since = None;
        Ok(to_value(&HelloResult {
            build: self.cfg.build.clone(),
            targets: self.entries(),
            client_id: self.settings.client_id.clone(),
            hub_id: self.settings.hub_id.clone(),
            host_name: Some(self.cfg.host_name.clone()).filter(|n| !n.is_empty()),
            moved_from: self.settings.moved_from.clone(),
            hub_kind: self.cfg.hub_kind,
            desktop_time_zone: Some(true),
            thread_family_retention: Some(true),
            thread_family_delete: Some(true),
            message_source: Some(true),
            thread_wake: Some(true),
            finish_notice: Some(true),
            tailnet_machines: Some(true),
            tailnet_targets: Some(true),
            tailnet_migrate: Some(true),
            latest_family_retention: self.retention.latest_report().cloned(),
            compression: hello.compression.as_deref().and_then(hird_protocol::compress::choose).map(|a| a.name().to_owned()),
        }))
    }

    fn entries(&self) -> Vec<TargetEntry> {
        self.settings.targets.iter().filter_map(|d| self.targets.get(&d.id)).map(Target::entry).collect()
    }

    fn status(&self) -> StatusResult {
        StatusResult {
            build: self.cfg.build.clone(),
            pid: std::process::id(),
            busy: self.busy(),
            settings: self.settings.hub.clone(),
            cache_file: self.cfg.paths.cache_file().display().to_string(),
            client_id: self.settings.client_id.clone(),
            tailscale: self.tailscale.clone(),
            remote_clients: self.clients.values().filter(|c| c.remote && c.hello != Hello::None).count(),
        }
    }

    fn save_settings(&self) -> Result<(), ErrorObject> {
        self.settings.save(&self.cfg.paths.settings_file()).map_err(|e| err(ErrorCode::InternalError, e.to_string()))
    }

    fn clear_cache(&mut self, client: ClientKey, id: RpcId) {
        self.applied.clear();
        self.committed.clear();
        self.tokens.clear();
        // Every open subscription is now ahead of an empty cache: each is re-opened with no
        // position (a reset), once the cache is empty (the worker runs jobs in order).
        let hub_id=self.settings.hub_id.clone();
        self.worker.submit(move |stores| {
            let outcome = (|| {
                stores.cache.clear()?;
                stores.cache.set_project_icon_hub_id(hub_id.as_deref())?;
                stores.cache.replace_project_icon_snapshot(stores.project_icons.list())?;
                let targets: BTreeSet<_> = stores.project_icons.list().bindings.into_iter().map(|b| b.registration.target).collect();
                for target in targets { stores.cache.replace_projects(&target,&stores.project_icons.projects(&target))?; }
                Ok(json!({}))
            })().map_err(|e: crate::cache::CacheError| err(ErrorCode::InternalError, e.to_string()));
            Some(CoreEvent::Reply { client, id, outcome })
        });
        let ready: Vec<TargetId> = self.targets.iter().filter(|(_, t)| t.conn.as_ref().is_some_and(|c| c.ready)).map(|(id, _)| id.clone()).collect();
        for target in ready {
            let subscribed: Vec<ThreadId> = self.targets[&target].conn.as_ref().map(|c| c.subs.keys().cloned().collect()).unwrap_or_default();
            for thread in &subscribed {
                let params = ThreadUnsubscribeParams { thread_id: thread.clone() };
                self.send::<methods::ThreadUnsubscribe>(&target, &params, Pending::Ignore);
            }
            self.refresh_target_with(&target, true);
            self.flush(&target);
        }
    }

    // ── Target management ────────────────────────────────────────────────────────────────

    /// Names a target after the machine its `hirdd` reports, when its name is one HIRD made up
    /// (`local`, `This PC (Windows)`, `wsl: Ubuntu`; P441). The hub's own target in WSL is that
    /// distro. Saved and announced; the name then stays wherever the hub moves.
    fn name_by_host(&mut self, id: &TargetId, host: &str) {
        let Some(index) = self.settings.targets.iter().position(|t| &t.id == id) else { return };
        let before = self.settings.targets[index].clone();
        let distro = matches!(before.transport, attach::TargetTransport::Local(_)).then_some(self.cfg.wsl_distro.as_deref()).flatten();
        if !self.settings.name_by_host(index, host, distro) {
            return;
        }
        if let Err(e) = self.save_settings() {
            log(format!("cannot name target {id} after its machine: {}", e.message));
            self.settings.targets[index] = before;
            return;
        }
        let name = self.settings.targets[index].name.clone();
        if let Some(t) = self.targets.get_mut(id) {
            t.def.name = name;
        }
        self.targets_changed();
    }

    /// The error for a request to a target that is not connected, in words for the user and
    /// for an agent: a target that is off says so, and why when the hub's move turned it off
    /// (P441), never just "not connected". `data.turnedOff` marks it.
    fn not_connected(&self, dest: &TargetId) -> ErrorObject {
        let Some(t) = self.targets.get(dest) else { return err(ErrorCode::TargetUnknown, format!("no target {dest}")) };
        let name = t.def.name.as_str();
        if t.def.enabled {
            return err(ErrorCode::TargetOffline, format!("{name} is not connected"));
        }
        let message = match crate::naming::moved_off_detail(&t.def.extra, &self.cfg.host_name) {
            Some(why) => format!("{name}: {why}"),
            None => format!("{name} is turned off in HIRD (Settings → Targets)."),
        };
        let mut e = err(ErrorCode::TargetOffline, message);
        e.data = Some(json!({ "turnedOff": true }));
        e
    }

    fn targets_changed(&mut self) {
        let list = to_value(&TargetsListResult { targets: self.entries() });
        self.notify_all(ext::names::TARGETS_CHANGED, list);
        self.send_rosters();
    }

    fn set_state(&mut self, id: &TargetId, mut new: ConnectionState) {
        // An update under way stays visible across the reconnect it causes.
        new.update = self.handovers.get(id).map(Handover::view);
        self.settle_starts(id, &new);
        let Some(t) = self.targets.get_mut(id) else { return };
        if t.state == new {
            return;
        }
        self.activity.dirty = true;
        t.state = new.clone();
        let step = match new.status {
            ConnectionStatus::Connecting => "connecting",
            ConnectionStatus::Connected => "ready",
            ConnectionStatus::Offline => "offline",
            ConnectionStatus::Disabled => "disabled",
            ConnectionStatus::Incompatible => "incompatible",
            _ => "state",
        };
        let detail = new.detail.clone().or_else(|| new.daemon.as_ref().map(|d| format!("hirdd {}", d.build)));
        self.step(id, step, detail);
        let Some(t) = self.targets.get(id) else { return };
        let params = to_value(&TargetStateParams { id: id.clone(), state: new.clone(), enabled: t.def.enabled });
        self.notify_all(attach::names::TARGET_STATE, params);
        self.limits_presence(id);
        let target = id.clone();
        self.worker.submit(move |stores| stores.cache.put_target(&target, None, &new).err().map(|e| CoreEvent::StoreError(e.to_string())));
    }

    // ── View preferences (D92) ───────────────────────────────────────────────────────────

    fn set_views(&mut self, patches: Vec<ext::ViewSetParams>, reply: Option<(ClientKey, RpcId, bool)>) {
        if let Some((client, id, _)) = &reply
            && patches.iter().any(|p| self.retention.contains(&(p.target.clone(), p.thread_id.clone())))
        {
            self.reply(*client, id.clone(), Err(hub_err("family_reserved", "This thread is reserved for a family action.")));
            return;
        }
        if let Some(bad) = patches.iter().find(|p| !self.targets.contains_key(&p.target)) {
            if let Some((client, id, _)) = reply {
                self.reply(client, id, Err(err(ErrorCode::TargetUnknown, format!("no target {}", bad.target))));
            }
            return;
        }
        let has_orphans = patches.iter().any(|patch| patch.kept_as_thread.is_some());
        let online: BTreeSet<_> = if has_orphans {
            self.targets.iter().filter(|(_, target)| target.conn.as_ref().is_some_and(|conn| conn.ready))
                .map(|(target, _)| target.clone()).collect()
        } else { BTreeSet::new() };
        self.worker.submit(move |s| {
            let outcome = (|| {
                for patch in patches.iter().filter(|patch| patch.kept_as_thread.is_some()) {
                    let worker = s.cache.thread_summary(&patch.target, &patch.thread_id)
                        .map_err(|error| err(ErrorCode::InternalError, error.to_string()))?
                        .ok_or_else(|| hub_err("family_changed", "The orphan is no longer in the verified index."))?;
                    if !online.contains(&patch.target) || worker.unavailable.is_some()
                        || worker.turn_active == Some(true) || worker.control == hird_protocol::Control::External
                        || !matches!(worker.state, ThreadState::Idle | ThreadState::Done | ThreadState::Failed | ThreadState::Stopped)
                    {
                        return Err(hub_err("orphan_busy", format!("{} cannot be verified idle.", worker.title)));
                    }
                    if let Some(parent) = worker.spawned_by {
                        if let Some((target, thread)) = parent.target().zip(parent.thread()) {
                            let found = s.cache.thread_summary(&target, &thread)
                                .map_err(|error| err(ErrorCode::InternalError, error.to_string()))?;
                            if found.is_some_and(|parent| parent.archived || online.contains(&target)) {
                                return Err(hub_err("family_changed", format!("{} has a listed parent.", worker.title)));
                            }
                        }
                    } else if worker.subagent.is_none() {
                        return Err(hub_err("family_changed", format!("{} is not an orphaned worker.", worker.title)));
                    }
                }
                s.drafts.set_views(&patches).map_err(|e| err(ErrorCode::InternalError, e.to_string()))
            })();
            match outcome {
                Ok(views) => Some(CoreEvent::ViewsChanged { reply, views }),
                Err(error) => match reply {
                    Some((client, id, _)) => Some(CoreEvent::Reply { client, id, outcome: Err(error) }),
                    None => Some(CoreEvent::StoreError(error.message)),
                },
            }
        });
    }

    fn on_views_changed(&mut self, reply: Option<(ClientKey, RpcId, bool)>, views: Vec<ext::ThreadView>) {
        if let Some((client, id, one)) = reply {
            let result = if one {
                views.first().map(|v| to_value(&ext::ViewSetResult { view: v.clone() })).unwrap_or(Value::Null)
            } else {
                to_value(&ext::ViewGetResult { views: views.clone(), ..Default::default() })
            };
            self.reply(client, id, Ok(result));
        }
        let mut touched: BTreeSet<TargetId> = BTreeSet::new();
        for v in &views {
            let key = (v.target.clone(), v.thread_id.clone());
            if v.unseen {
                self.unseen.insert(key);
            } else {
                self.unseen.remove(&key);
            }
            let set = self.kept.entry(v.target.clone()).or_default();
            let changed = if v.keeps() { set.insert(v.thread_id.clone()) } else { set.remove(&v.thread_id) };
            if changed {
                touched.insert(v.target.clone());
            }
        }
        for t in touched {
            self.send_kept(&t);
        }
        self.finish_views_changed(&views);
        self.dashboards_views_changed(&views);
        if !views.is_empty() {
            self.activity.dirty = true;
            let urgent = views.iter().any(|v| {
                self.thread_states.get(&(v.target.clone(), v.thread_id.clone()))
                    == Some(&ThreadState::NeedsAttention)
                    || self.activity.budgets.contains_key(&hird_protocol::Address::new(&v.target, &v.thread_id))
            });
            let message = Message::notification(ext::names::VIEW_CHANGED, to_value(&ext::ViewChangedParams { views: views.clone() }));
            for c in self.clients.values_mut().filter(|c| c.hello == Hello::Attached) {
                if c.background && !urgent {
                    for v in &views {
                        c.missed.views.insert((v.target.clone(), v.thread_id.clone()), v.clone());
                    }
                } else {
                    if c.background {
                        for v in &views {
                            c.missed.views.remove(&(v.target.clone(), v.thread_id.clone()));
                        }
                    }
                    let _ = c.tx.send(message.clone());
                }
            }
        }
    }

    /// Tells a target which of its threads the user keeps (`thread/keep`).
    fn send_kept(&mut self, target: &TargetId) {
        let thread_ids: Vec<ThreadId> = self.kept.get(target).map(|s| s.iter().cloned().collect()).unwrap_or_default();
        self.send::<ThreadKeep>(target, &hird_protocol::ThreadKeepParams { thread_ids }, Pending::Ignore);
        self.flush(target);
    }

    /// A thread is gone from its target: its pin and mute go with it.
    fn view_thread_removed(&mut self, target: &TargetId, thread: &ThreadId) {
        let key = (target.clone(), thread.clone());
        self.activity.budgets.remove(&hird_protocol::Address::new(target, thread));
        self.notifications.labels.remove(&key);
        self.notifications.snapshot(&key, &[]);
        self.release(NOTIFICATION_CLIENT, &key);
        let watched = self.finish.is_watching(&key);
        self.finish_thread_removed(&key);
        if !self.kept.get(target).is_some_and(|s| s.contains(thread)) && !self.unseen.contains(&key) && !watched {
            return;
        }
        let (target, thread) = (target.clone(), thread.clone());
        self.worker.submit(move |s| match s.drafts.view_thread_removed(&target, &thread) {
            Ok(v) => Some(CoreEvent::ViewsChanged { reply: None, views: v.into_iter().collect() }),
            Err(e) => Some(CoreEvent::StoreError(e.to_string())),
        });
    }

    /// Records one connection step (diagnostics). Never message content.
    fn step(&mut self, id: &TargetId, step: &str, detail: Option<String>) {
        let log = self.steps.entry(id.clone()).or_default();
        log.push_back(ConnectionStep { at_ms: now_ms(), step: step.to_owned(), detail });
        while log.len() > STEPS_KEPT {
            log.pop_front();
        }
    }

    fn start_target(&mut self, id: &TargetId) {
        let Some(t) = self.targets.get_mut(id) else { return };
        if !t.def.enabled || t.supervisor.is_some() {
            return;
        }
        // SSH targets: the hub's own connector, with HIRD's key when HIRD set the server up.
        let made = match (&t.def.transport, &self.cfg.ssh) {
            (attach::TargetTransport::Ssh(s), Some(ssh)) => {
                let ident = crate::ssh::Ident::from_transport(s);
                let record = self.settings.ssh.iter().find(|e| crate::ssh::Ident::from_params(&e.conn) == ident).map(|e| &e.record);
                Ok(ssh.connector(s, record))
            }
            // Tailnet targets: the hub's own connector, which asks its Tailscale where the
            // machine is on every attempt.
            // Its secret is read here, never kept in settings or shown.
            (attach::TargetTransport::Tailnet(n), _) if n.wsl.is_some() && n.windows.is_some() => Err(BOTH_WSL_AND_WINDOWS.into()),
            (attach::TargetTransport::Tailnet(n), _) => match &self.cfg.tailnet_targets {
                Some(defaults) => {
                    let secret = crate::tailnet_secrets::SecretStore::new(&self.cfg.paths.data_dir).get(&n.node).unwrap_or_else(|e| {
                        log(format!("tailnet target {id}: {e}"));
                        None
                    });
                    Ok(defaults.connector(n, secret, self.cfg.tailnet.clone()))
                }
                None => self.cfg.connectors.connector(&t.def),
            },
            _ => self.cfg.connectors.connector(&t.def),
        };
        match made {
            Err(message) => {
                let new = state(ConnectionStatus::Offline, Some(message));
                self.set_state(id, new);
            }
            Ok(connector) => {
                t.daemon_build = connector.daemon_build();
                let sup = self.supervisors.fetch_add(1, Ordering::Relaxed) + 1;
                let notify = Arc::new(crate::conn::Wake::default());
                let core = self.tx.clone();
                let (target, name) = (id.clone(), t.def.name.as_str().to_owned());
                let backoff = self.cfg.backoff;
                let retry = notify.clone();
                // Events carry the supervisor's id, so a stopped supervisor's last events can
                // never be mistaken for the current connection's.
                let handle = tokio::spawn(supervise(sup, target, name, connector, backoff, retry, core));
                t.supervisor = Some((sup, handle, notify));
            }
        }
    }

    /// **Start it** (D96): connect a target whose machine is not running, booting it. Answered
    /// when the target ends connected or the attempt fails ([`Core::settle_starts`]).
    fn targets_start(&mut self, client: ClientKey, rid: &RpcId, id: &TargetId) -> Option<Result<Value, ErrorObject>> {
        let Some(t) = self.targets.get(id) else { return Some(Err(err(ErrorCode::TargetUnknown, "no such target"))) };
        if !t.def.enabled {
            return Some(Err(hub_err(ext::codes::START_FAILED, "the target is disabled; enable it first")));
        }
        if t.state.status == ConnectionStatus::Connected {
            return Some(Ok(json!({})));
        }
        let Some((_, _, wake)) = &t.supervisor else {
            let why = t.state.detail.clone().unwrap_or_else(|| "the target cannot be connected".into());
            return Some(Err(hub_err(ext::codes::START_FAILED, why)));
        };
        wake.start();
        self.starts.entry(id.clone()).or_default().push((client, rid.clone()));
        self.set_state(id, state(ConnectionStatus::Connecting, None));
        None
    }

    /// `hub/wsl/distros`: lists the installed distros on a task (it runs `wsl.exe`, which
    /// starts nothing) and answers when it is done.
    fn wsl_distros(&self, client: ClientKey, id: &RpcId) {
        let lister = self.cfg.wsl_distros.clone();
        let core = self.tx.clone();
        let id = id.clone();
        tokio::spawn(async move {
            let outcome = match lister.list().await {
                Ok(list) => {
                    let distros = list
                        .into_iter()
                        .map(|d| ext::WslDistroEntry { name: d.name, default: d.default, running: d.running, version: d.version })
                        .collect();
                    Ok(to_value(&ext::WslDistrosResult { distros }))
                }
                Err(hird_transport::wsl::ListError::Unavailable(_)) => {
                    Err(hub_err(ext::codes::WSL_UNAVAILABLE, "WSL is not installed on this PC"))
                }
                Err(hird_transport::wsl::ListError::Failed(m)) => Err(hub_err(ext::codes::WSL_FAILED, m)),
            };
            let _ = core.send(CoreEvent::Reply { client, id, outcome });
        });
    }

    /// Answers waiting `hub/targets/start` requests once the target's state says how the
    /// attempt ended. `stopped` does not end one: a check that was already under way when the
    /// user chose Start it may still report the machine down; the starting attempt follows.
    fn settle_starts(&mut self, id: &TargetId, new: &ConnectionState) {
        let outcome = match new.status {
            ConnectionStatus::Connected => Ok(json!({})),
            ConnectionStatus::Offline | ConnectionStatus::Incompatible | ConnectionStatus::Disabled => {
                Err(hub_err(ext::codes::START_FAILED, new.detail.clone().unwrap_or_else(|| "the target did not connect".into())))
            }
            _ => return,
        };
        for (client, rid) in self.starts.remove(id).unwrap_or_default() {
            self.reply(client, rid, outcome.clone());
        }
    }

    fn stop_target(&mut self, id: &TargetId, new: ConnectionState) -> Option<JoinHandle<()>> {
        self.handovers.remove(id);
        let t = self.targets.get_mut(id)?;
        let handle = t.supervisor.take().map(|(_, handle, _)| {
            handle.abort();
            handle
        });
        if t.conn.is_some() {
            self.on_closed(id, "the target was disabled".into());
        }
        self.set_state(id, new);
        handle
    }

    fn targets_add(&mut self, p: TargetsAddParams) -> Result<Value, ErrorObject> {
        self.targets_add_with_secret(p, None)
    }

    /// [`Self::targets_add`], keeping a tailnet target's secret (for the machine `node`) under
    /// the new id before the target is saved and started, so its first connector proves it.
    fn targets_add_with_secret(&mut self, p: TargetsAddParams, secret: Option<(&str, &hird_transport::tailnet::TailnetSecret)>) -> Result<Value, ErrorObject> {
        let name = p.name.as_str().trim();
        if name.is_empty() || !self.settings.name_is_free(name, None) {
            return Err(hub_err(ext::codes::NAME_TAKEN, format!("a target named {name:?} already exists, or the name is empty")));
        }
        check_transport(&p.transport)?;
        let def = TargetDef {
            id: TargetId::new(new_id("t")),
            name: TargetName::new(name),
            transport: p.transport,
            enabled: p.enabled,
            default_tier: None,
            extra: serde_json::Map::new(),
        };
        let secrets = crate::tailnet_secrets::SecretStore::new(&self.cfg.paths.data_dir);
        let mut previous = None;
        if let Some((node, secret)) = secret {
            let err = |e: String| hub_err(ext::codes::TAILNET_UNAVAILABLE, format!("the hub could not keep the machine's secret: {e}"));
            previous = Some(secrets.get(node).map_err(err)?);
            secrets.put(node, secret).map_err(err)?;
        }
        self.settings.targets.push(def.clone());
        if let Err(e) = self.save_settings() {
            self.settings.targets.pop();
            if let (Some((node, _)), Some(before)) = (secret, previous) {
                let _ = secrets.restore(node, before.as_ref());
            }
            return Err(e);
        }
        if let Some((node, _)) = secret {
            self.tailnet_secret_renewed(node, &def.id);
        }
        let id = def.id.clone();
        let initial = if def.enabled { state(ConnectionStatus::Connecting, None) } else { state(ConnectionStatus::Disabled, None) };
        self.targets.insert(id.clone(), Target { load: TargetLoad::default(), def, state: initial, supervisor: None, conn: None, daemon_build: None, host: None });
        self.start_target(&id);
        self.targets_changed();
        Ok(to_value(&TargetResult { target: self.targets[&id].entry() }))
    }

    fn targets_update(&mut self, p: TargetsUpdateParams) -> Result<Value, ErrorObject> {
        let index = self.settings.targets.iter().position(|t| t.id == p.id).ok_or_else(|| err(ErrorCode::TargetUnknown, "no such target"))?;
        if let Some(name) = &p.name {
            let name = name.as_str().trim();
            if name.is_empty() || !self.settings.name_is_free(name, Some(&p.id)) {
                return Err(hub_err(ext::codes::NAME_TAKEN, format!("a target named {name:?} already exists, or the name is empty")));
            }
        }
        if let Some(transport) = &p.transport {
            check_transport(transport)?;
        }
        let before = self.settings.targets[index].clone();
        if let Some(name) = &p.name {
            self.settings.targets[index].name = TargetName::new(name.as_str().trim());
        }
        let transport_changed = p.transport.as_ref().is_some_and(|t| *t != before.transport);
        if let Some(transport) = p.transport {
            self.settings.targets[index].transport = transport;
        }
        if let Some(tier) = p.default_tier {
            if matches!(tier, hird_protocol::attach::TargetDefaultTier::Other(_)) {
                self.settings.targets[index] = before;
                return Err(err(ErrorCode::InvalidParams, "unknown default tier"));
            }
            self.settings.targets[index].default_tier =
                (tier != hird_protocol::attach::TargetDefaultTier::HarnessDefault).then_some(tier);
        }
        if transport_changed {
            // A new route: the move's reason for turning it off no longer holds (P441).
            clear_moved_off(&mut self.settings.targets[index]);
        }
        if let Err(e) = self.save_settings() {
            self.settings.targets[index] = before;
            return Err(e);
        }
        let def = self.settings.targets[index].clone();
        if let Some(t) = self.targets.get_mut(&p.id) {
            t.def = def.clone();
        }
        if transport_changed && def.enabled {
            self.stop_target(&p.id, state(ConnectionStatus::Connecting, None));
            self.start_target(&p.id);
        } else if transport_changed {
            self.set_state(&p.id, off_state(&def, &self.cfg.host_name));
        }
        self.targets_changed();
        Ok(to_value(&TargetResult { target: self.targets[&p.id].entry() }))
    }

    fn targets_enable(&mut self, p: &TargetsEnableParams) -> Result<Value, ErrorObject> {
        let index = self.settings.targets.iter().position(|t| t.id == p.id).ok_or_else(|| err(ErrorCode::TargetUnknown, "no such target"))?;
        if self.settings.targets[index].enabled != p.enabled {
            let before = self.settings.targets[index].clone();
            self.settings.targets[index].enabled = p.enabled;
            // Turned back on (or off by the user): the move's reason is history (P441).
            clear_moved_off(&mut self.settings.targets[index]);
            if let Err(e) = self.save_settings() {
                self.settings.targets[index] = before;
                return Err(e);
            }
            let def = self.settings.targets[index].clone();
            if let Some(t) = self.targets.get_mut(&p.id) {
                t.def = def;
            }
            if p.enabled {
                self.set_state(&p.id, state(ConnectionStatus::Connecting, None));
                self.start_target(&p.id);
            } else {
                self.stop_target(&p.id, state(ConnectionStatus::Disabled, None));
            }
            self.targets_changed();
        } else if p.enabled {
            // Settings → Retry sends enable(true) even when the target is already enabled.
            // Wake the existing supervisor (including a blocked startup waiting for explicit
            // reconnect), not a second connection. If connector construction failed there
            // is no supervisor yet, so try constructing it again.
            let t = &self.targets[&p.id];
            if matches!(t.state.status, ConnectionStatus::Offline | ConnectionStatus::Stopped) {
                if let Some((_, _, wake)) = &t.supervisor {
                    wake.retry();
                } else {
                    self.set_state(&p.id, state(ConnectionStatus::Connecting, None));
                    self.start_target(&p.id);
                }
            }
        }
        Ok(to_value(&TargetResult { target: self.targets[&p.id].entry() }))
    }

    fn targets_remove(&mut self, p: &TargetsRemoveParams) -> Result<Value, ErrorObject> {
        let index = self.settings.targets.iter().position(|t| t.id == p.id).ok_or_else(|| err(ErrorCode::TargetUnknown, "no such target"))?;
        let removed = self.settings.targets.remove(index);
        if let Err(e) = self.save_settings() {
            self.settings.targets.insert(index, removed);
            return Err(e);
        }
        // The machine's tailnet secret goes with its last target (tailnet-hub-secret): it is never
        // moved or reused. Another target of the same machine (its host or a WSL distro) keeps it.
        if let attach::TargetTransport::Tailnet(t) = &removed.transport
            && !self.tailnet_node_in_use(&t.node)
            && let Err(e) = crate::tailnet_secrets::SecretStore::new(&self.cfg.paths.data_dir).remove(&t.node)
        {
            log(format!("tailnet: cannot forget the secret of a removed target: {e}"));
        }
        self.stop_target(&p.id, state(ConnectionStatus::Disabled, None));
        self.tailnet_unhold(&p.id, false);
        self.preview_removed(&p.id);
        self.targets.remove(&p.id);
        self.index_target_removed(&p.id);
        self.finish_target_removed(&p.id);
        self.activity.budgets.retain(|root, _| root.target().as_ref() != Some(&p.id));
        self.browser_target_removed(&p.id);
        let id = p.id.clone();
        self.notifications.remove_target(&id);
        self.inbox_target_removed(&id);
        self.open.retain(|(t, _), _| *t != id);
        for c in self.clients.values_mut() {
            c.subs.retain(|(t, _)| *t != id);
            c.resuming.retain(|(t, _)| *t != id);
            c.missed_events.retain(|(t, _)| *t != id);
        }
        self.applied.retain(|(t, _), _| *t != id);
        self.committed.retain(|(t, _), _| *t != id);
        self.thread_states.retain(|(t, _), _| *t != id);
        self.tokens.remove(&id);
        self.steps.remove(&id);
        self.kept.remove(&id);
        self.limits_forget(&id);
        self.worker.submit(move |stores| {
            // Messages that were waiting for it fail first, whatever else fails: their senders
            // are told, and nothing stays queued for a target that no longer exists.
            let receipts = stores.relay.fail_for_removed(&id).unwrap_or_else(|e| {
                log(format!("store: relay: {e}"));
                Vec::new()
            });
            let in_flight = stores.relay.in_flight().unwrap_or(0);
            for error in [
                stores.project_icons.reconcile(&id, &[]).err(),
                stores.cache.remove_target(&id).err().map(|e| e.to_string()),
                // The threads' view state (settled, pinned, muted) is kept by target id: the
                // same id coming back (a hub move, a switch) finds it again (tailnet-transport
                // defect 4).
            ].into_iter().flatten() {
                log(format!("store: {error}"));
            }
            Some(CoreEvent::ProjectIconsRemoved { snapshot: stores.project_icons.list(), receipts, in_flight })
        });
        self.targets_changed();
        Ok(json!({}))
    }

    // ── Connections ──────────────────────────────────────────────────────────────────────

    fn on_conn(&mut self, id: &TargetId, supervisor: u64, generation: u64, event: ConnEvent) {
        let Some(t) = self.targets.get_mut(id) else { return };
        if t.supervisor.as_ref().map(|(s, _, _)| *s) != Some(supervisor) {
            return; // a stopped supervisor's last words
        }
        match event {
            ConnEvent::Connecting => {
                let quiet = t.conn.is_some();
                if !quiet {
                    self.step(id, "connecting", None);
                }
                let Some(t) = self.targets.get_mut(id) else { return };
                // A stopped target stays shown as stopped while it is checked again.
                if t.conn.is_none() && !matches!(t.state.status, ConnectionStatus::Offline | ConnectionStatus::Stopped) {
                    self.set_state(id, state(ConnectionStatus::Connecting, None));
                }
            }
            ConnEvent::Failed(reason) => {
                log(format!("{id}: connect failed: {reason}"));
                self.step(id, "failed", Some(reason.clone()));
                self.set_state(id, state(ConnectionStatus::Offline, Some(reason)));
            }
            ConnEvent::Down(reason) => {
                // D35, D96: "WSL distro Ubuntu is not running". The target stays enabled and
                // its threads unusable; it connects as soon as the distro runs, or when the
                // user chooses Start it (`hub/targets/start`). The hub never starts it.
                self.set_state(id, state(ConnectionStatus::Stopped, Some(reason)));
            }
            ConnEvent::Opened { writer, kill, writer_load } => {
                let client = ClientInfo {
                    name: "hird".into(),
                    version: self.cfg.build.clone(),
                    host: Some(self.cfg.host_name.clone()),
                    id: self.settings.client_id.clone(),
                };
                let now = Instant::now();
                t.conn = Some(Conn {
                    generation,
                    session: ClientSession::new(client),
                    writer,
                    writer_busy: false,
                    writer_load,
                    kill: Some(kill),
                    ready: false,
                    modes_during_reconnect: Some(HashSet::new()),
                    pending: HashMap::new(),
                    control_frames_pending: 0,
                    terminal_streams: HashMap::new(),
                    voice_streams: HashMap::new(),
                    transcribers: Vec::new(),
                    opaque: Default::default(),
                    preview_streams: HashMap::new(),
                    attach_tunnels: HashMap::new(),
                    subs: HashMap::new(),
                    delivering: HashSet::new(),
                    last_rx: now,
                    last_ping: now,
                    last_telemetry: now,
                    telemetry_unsupported: false,
                    telemetry_pending: false,
                    telemetry_last: Default::default(),
                    index_synced: false,
                    sync_full: false,
                    legacy_retention: None,
                });
                self.step(id, "opened", None);
                self.flush(id);
            }
            ConnEvent::Bytes { bytes, queued_at } => {
                let Some(conn) = t.conn.as_mut().filter(|c| c.generation == generation) else { return };
                let started = Instant::now();
                conn.last_rx = started;
                t.load.intake.record(started.duration_since(queued_at));
                t.load.bytes_read += bytes.len() as u64;
                let result = conn.session.receive(&bytes);
                t.load.decode.record(started.elapsed());
                match result {
                    Ok(events) => {
                        for event in events {
                            let started = Instant::now();
                            self.on_session(id, event);
                            if let Some(target) = self.targets.get_mut(id) {
                                target.load.service.record(started.elapsed());
                            }
                        }
                    }
                    Err(e) => {
                        log(format!("{id}: protocol error, dropping the connection: {e}"));
                        if let Some(kill) = self.targets.get_mut(id).and_then(|t| t.conn.as_mut()).and_then(|c| c.kill.take()) {
                            let _ = kill.send(());
                        }
                    }
                }
                self.flush(id);
            }
            ConnEvent::Written { bytes, elapsed, bulk } => {
                let Some(conn) = t.conn.as_mut().filter(|c| c.generation == generation) else { return };
                conn.writer_busy = false;
                if bulk {
                    conn.session.on_written(bytes, elapsed);
                }
                self.flush(id);
            }
            ConnEvent::Closed { reason, startup_blocked } => {
                if t.conn.as_ref().is_some_and(|c| c.generation == generation) {
                    log(format!("{id}: connection closed: {reason}"));
                    if let Some(h) = self.handovers.get_mut(id) {
                        h.closed = true;
                        if startup_blocked {
                            h.stuck = Some(reason.clone());
                        }
                    }
                    self.step(id, "closed", Some(reason.clone()));
                    self.on_closed(id, reason.clone());
                    if self.targets.get(id).is_some_and(|t| t.def.enabled && t.supervisor.is_some()) {
                        self.set_state(id, state(ConnectionStatus::Offline, Some(reason)));
                    }
                }
            }
        }
    }

    /// Drops the connection's state: pending requests fail, subscriptions end (the threads
    /// stay open and are resubscribed on reconnect).
    fn on_closed(&mut self, id: &TargetId, _reason: String) {
        let Some(conn) = self.targets.get_mut(id).and_then(|t| t.conn.take()) else { return };
        for stream in conn.terminal_streams.values() {
            self.terminals.streams.remove(stream);
        }
        self.preview_disconnected(id);
        self.icon_disconnected(id);
        self.attach_tunnels_target_gone(id);
        self.desktops_target_gone(id);
        self.voice_target_closed(id);
        self.voice_call_target_closed(id);
        self.agent_call_target_closed(id);
        self.browser_target_closed(id);
        self.dashboards_on_closed(id);
        let was_ready = conn.ready;
        // Batched events of this connection are still valid: commit them.
        self.flush_batches();
        let mut transfer_asks = Vec::new();
        let mut renames = Vec::new();
        let mut tailnet_asks = Vec::new();
        for (_, pending) in conn.pending {
            match pending {
                Pending::ProjectName { op } => renames.push(op),
                Pending::Transfer(ask) => transfer_asks.push(ask),
                Pending::Tailnet(ask) => tailnet_asks.push(ask),
                Pending::Routed { client, id: rid, method, op, read, .. } => {
                    if let Some(thread) = read && let Some(c) = self.clients.get_mut(&client) {
                        c.outbox.read_finished(&(id.clone(), thread), None);
                    }
                    let error = if let Some(op) = op {
                        self.worker.submit(move |s| s.drafts.op_uncertain(&op).err().map(|e| CoreEvent::StoreError(e.to_string())));
                        err(ErrorCode::OutcomeUnknown, format!("the connection dropped before {method} was answered; it may or may not have taken effect"))
                    } else {
                        err(ErrorCode::TargetOffline, "the connection to the target dropped")
                    };
                    if client == NOTIFICATION_CLIENT { self.notification_answer(&rid, Some(error)); }
                    else { self.reply(client, rid, Err(error)); }
                }
                Pending::Mode { op, thread } => {
                    self.broadcast(&Message::notification("hub/modeChange/result", json!({ "target": id, "thread": thread, "error": "Connection lost. The mode change outcome is unknown." })));
                    self.worker.submit(move |s| s.drafts.op_uncertain(&op).err().map(|e| CoreEvent::StoreError(e.to_string())));
                }
                Pending::UploadPreview(read) => self.close_preview_read(read),
                Pending::IconGeneration(_) => {}, // status is read on reconnect, never retry the turn
                Pending::Terminal { client, id, .. } => self.reply(client, id, Err(err(ErrorCode::OutcomeUnknown, "target disconnected before answering terminal request"))),
                Pending::DashboardWatch { client, id } => self.reply(client, id, Err(err(ErrorCode::TargetOffline, "the connection to the target dropped"))),
                Pending::Voice { ask: voice::VoiceAsk::Quiet, .. } => {}
                Pending::Voice { client, id, ask: voice::VoiceAsk::Start(opening) } => {
                    if let Some(next) = opening.waiting {
                        self.reply(next.client, next.id, Err(err(ErrorCode::TargetOffline, "the target disconnected before dictation could resume")));
                    }
                    self.reply(client, id, Err(err(ErrorCode::OutcomeUnknown, "the connection dropped before the dictation started; it may have started and ended")));
                }
                Pending::Voice { client, id, ask: voice::VoiceAsk::Stream } => self.reply(client, id, Err(err(ErrorCode::TargetOffline, "the connection to the target dropped"))),
                Pending::VoiceCall { ask: voice_call::CallAsk::Quiet, .. } => {}
                Pending::VoiceCall { client, id, ask: voice_call::CallAsk::Start { .. } } => {
                    self.reply(client, id, Err(err(ErrorCode::OutcomeUnknown, "the connection dropped before the call started; it may have started and ended")));
                }
                Pending::VoiceCall { client, id, ask: voice_call::CallAsk::End } => self.reply(client, id, Err(err(ErrorCode::TargetOffline, "the connection to the target dropped"))),
                Pending::MeshQuery { source, generation, peer_id, deadline } => {
                    let e = if deadline.is_some() { self.mesh_no_answer(id) }
                        else { err(ErrorCode::OutcomeUnknown, "the connection dropped before the target answered; the outcome is unknown") };
                    self.respond_peer(&source, generation, peer_id, names::MESH_QUERY, Err(e));
                }
                Pending::TextSearch(serial) => self.text_answer(serial, id, None),
                Pending::Lookup { lookup, .. } => self.lookup_answered(lookup, id, None),
                Pending::FamilyForecast { serial, root, parent } => self.family_forecast_answered(
                    serial, root, parent, Err(err(ErrorCode::TargetOffline, "This family participant disconnected.")),
                ),
                Pending::RetentionCall { reply } => {
                    let _ = reply.send(Err(err(ErrorCode::OutcomeUnknown, "The participant disconnected before the retention command settled.")));
                }
                Pending::Handover { reply: Some((client, rid)) } => {
                    // Never asked again: the update shows how it went once the target is back.
                    let e = err(ErrorCode::OutcomeUnknown, "the connection dropped before hirdd answered; it may be handing over");
                    self.reply(client, rid, Err(e));
                }
                _ => {}
            }
        }
        for (thread, sub) in conn.subs {
            let key = (id.clone(), thread);
            for (client, rid, _) in sub.waiters {
                self.view_prepared(client, &key, rid, Err(err(ErrorCode::TargetOffline, "the connection to the target dropped")));
            }
        }
        if !renames.is_empty() {
            // Never sent again (invariant 10): the user is told it may not have happened.
            self.worker.submit(move |s| {
                if let Err(e) = s.project_icons.renames_uncertain(&renames) { return Some(CoreEvent::StoreError(e)); }
                s.project_icons.name_notices().map_or_else(|e| Some(CoreEvent::StoreError(e)), |notices| Some(CoreEvent::ProjectNames { renames: Vec::new(), notices }))
            });
        }
        self.uploads_on_closed(id);
        self.transfer_closed(id, &transfer_asks);
        self.tailnet_closed(id, tailnet_asks);
        if was_ready {
            self.send_rosters();
        }
    }

    /// Select one frame when the writer becomes available. An interactive frame arriving
    /// mid-write can take the next slot even when there is a backlog of bulk frames.
    fn flush(&mut self, id: &TargetId) {
        if !self.uploads.is_empty() {
            self.upload_pump(id);
        }
        if self.transfer.is_some() {
            self.transfer_pump(id);
        }
        let Some(Target { conn: Some(conn), load, .. }) = self.targets.get_mut(id) else { return };
        self.previews.grant_reads(conn);
        loop {
            let scheduler = conn.session.scheduler();
            // Preserve the immediate control path on targets without active terminals.
            // Once an interactive stream exists, pick again at every frame boundary.
            let paced = !conn.terminal_streams.is_empty() || scheduler.pending_control() == 0;
            if paced && conn.writer_busy { break; }
            let bulk = scheduler.pending_control() == 0 && !scheduler.interactive_ready();
            let Some(bytes) = conn.session.poll_transmit() else { break };
            let queued_at = Instant::now();
            let mut control = None;
            if conn.control_frames_pending > 0
                && let Some(id) = timed_request_id(&bytes)
                && let Some(Pending::Routed { control: Some(timing), .. }) = conn.pending.get_mut(&id)
                && !timing.selected
            {
                timing.selected = true;
                conn.control_frames_pending -= 1;
                load.control_selection.record(timing.kind, queued_at.duration_since(timing.queued_at));
                control = Some(timing.kind);
            }
            conn.writer_load.queue.push();
            let len = bytes.len();
            conn.writer_load.queued_bytes.fetch_add(len, Ordering::Relaxed);
            // Capture the decision before a close can release the id while this frame waits.
            let compress = conn.session.compression().filter(|_| !conn.opaque.contains_frame(&bytes));
            if conn.writer.send(Outgoing { bytes, bulk, paced, queued_at, control, compress }).is_err() {
                conn.writer_load.queue.cancel();
                conn.writer_load.queued_bytes.fetch_sub(len, Ordering::Relaxed);
                break;
            }
            if paced {
                conn.writer_busy = true;
                self.previews.grant_reads(conn);
            }
        }
    }

    fn on_session(&mut self, id: &TargetId, event: SessionEvent) {
        match event {
            SessionEvent::Ready(info) => {
                self.step(id, "negotiated", Some(format!("hirdd {}{}", info.daemon.build, if info.daemon_is_older { " (older)" } else { "" })));
                self.on_ready(id, &info);
            }
            SessionEvent::NegotiationFailed { error, .. } => {
                self.set_state(id, state(ConnectionStatus::Incompatible, Some(error.message)));
            }
            SessionEvent::Response { id: rid, method, outcome } => {
                let pending = self.targets.get_mut(id).and_then(|t| t.conn.as_mut()).and_then(|c| c.pending.remove(&rid));
                if let Some(pending) = pending {
                    self.on_response(id, pending, method, outcome);
                }
            }
            SessionEvent::Notification(inbound) => self.on_inbound(id, inbound),
            SessionEvent::PeerRequest { id: peer_id, request, .. } => self.on_peer_request(id, peer_id, request),
            SessionEvent::Data { stream, bytes } => self.target_data(id, stream, bytes),
            SessionEvent::OrphanError(e) => log(format!("{id}: daemon error without id: {}", e.code)),
        }
    }

    fn send<M: methods::Method>(&mut self, id: &TargetId, params: &M::Params, pending: Pending) -> bool {
        let Some(conn) = self.targets.get_mut(id).and_then(Target::ready_conn) else { return false };
        match conn.session.request::<M>(params) {
            Ok(rid) => {
                conn.pending.insert(rid, pending);
                true
            }
            Err(e) => {
                log(format!("{id}: cannot send {}: {e}", M::NAME));
                false
            }
        }
    }

    fn on_ready(&mut self, id: &TargetId, info: &ReadyInfo) {
        let Some(t) = self.targets.get_mut(id) else { return };
        let Some(conn) = t.conn.as_mut() else { return };
        conn.ready = true;
        if !conn.session.features().is_some_and(|features| features.allows(&hird_protocol::Capability::ThreadFamilyRetention)
            && features.allows(&hird_protocol::Capability::ThreadFamilyDelete))
        {
            conn.legacy_retention = Some(retention::LegacyRetentionIndex::default());
        }
        let generation = conn.generation;
        let terminal = conn.session.features().is_some_and(|f| f.allows(&hird_protocol::Capability::Terminal));
        let file_bytes = conn.session.features().is_some_and(|f| f.allows(&hird_protocol::Capability::FileBytes));
        let file_view = conn.session.features().is_some_and(|f| f.allows(&hird_protocol::Capability::FileView));
        let budget_time_limit = conn.session.features().is_some_and(|f| f.allows(&hird_protocol::Capability::BudgetTimeLimit));
        let project_clone = conn.session.features().is_some_and(|f| f.allows(&hird_protocol::Capability::ProjectClone));
        let projects_folder = conn.session.features().is_some_and(|f| f.allows(&hird_protocol::Capability::ProjectsFolder));
        let worktrees = conn.session.features().is_some_and(|f| f.allows(&hird_protocol::Capability::Worktrees));
        let target_browser = conn.session.features().is_some_and(|f| f.allows(&hird_protocol::Capability::TargetBrowser));
        let target_browser_suggest = conn.session.features().is_some_and(|f| f.allows(&hird_protocol::Capability::TargetBrowserSuggest));
        let worktree_base = conn.session.features().is_some_and(|f| f.allows(&hird_protocol::Capability::WorktreeBase));
        let schedules = conn.session.features().is_some_and(|f| f.allows(&hird_protocol::Capability::Schedules));
        let schedule_forge_events = conn.session.features().is_some_and(|f| f.allows(&hird_protocol::Capability::ScheduleForgeEvents));
        let dashboards = conn.session.features().is_some_and(|f| f.allows(&hird_protocol::Capability::Dashboards));
        let remote_desktop = conn.session.features().is_some_and(|f| f.allows(&hird_protocol::Capability::RemoteDesktop));
        let tailnet_enroll = conn.session.features().is_some_and(|f| f.allows(&hird_protocol::Capability::TailnetEnroll));
        let port_forward = self.preview_check(id).is_ok();
        let can_update = self.handover_on_ready(id, &info.daemon.build);
        let new = ConnectionState {
            status: ConnectionStatus::Connected,
            detail: None,
            daemon: Some(DaemonSummary {
                build: info.daemon.build.clone(),
                // Older by protocol, or by build: either way it needs updating.
                older: can_update || info.daemon_is_older || daemon_build_older(&info.daemon.build, &self.cfg.build),
                schema_hash_matches: info.schema_hash_matches,
                can_update,
                port_forward,
                file_view,
                file_bytes,
                terminal,
                budget_time_limit,
                project_clone,
                projects_folder,
                worktrees,
                target_browser,
                target_browser_suggest,
                worktree_base,
                schedules,
                schedule_forge_events,
                dashboards,
                remote_desktop,
                tailnet_enroll,
                terminal_unavailable_reason: info.terminal_unavailable_reason.clone(),
            }),
            update: None,
        };
        let facts = info.target.clone();
        if let Some(t) = self.targets.get_mut(id) {
            t.host = Some(facts.hostname.clone());
        }
        self.name_by_host(id, &facts.hostname);
        let target = id.clone();
        let stored = new.clone();
        self.worker.submit(move |s| s.cache.put_target(&target, Some(&facts), &stored).err().map(|e| CoreEvent::StoreError(e.to_string())));
        self.set_state(id, new);
        self.send_kept(id);
        self.tailnet_on_ready(id);
        let dest = id.clone();
        self.worker.submit(move |s| Some(match s.drafts.claim_modes(&dest) {
            Ok(changes) => CoreEvent::PendingModes(dest, generation, changes),
            Err(e) => CoreEvent::StoreError(e.to_string()),
        }));
        if self.cfg.notifier.is_some() {
            // An incremental index sync need not repeat threads still blocked since last exit.
            for (key, state) in &self.thread_states {
                if &key.0 == id && *state == ThreadState::NeedsAttention {
                    self.open.entry(key.clone()).or_default().insert(NOTIFICATION_CLIENT);
                }
            }
        }
        self.refresh_target(id);
        self.inbox_on_ready(id);
        self.dashboards_on_ready(id);
        self.icon_reconnected(id);
        self.send_rosters();
        self.reconcile_interrupted_families();
        // The relay: deliver what waited for this target, and hand back receipts owed to it.
        let target = id.clone();
        self.worker.submit(move |s| {
            let messages = s.relay.queued_for(&target).unwrap_or_default();
            let in_flight = s.relay.in_flight().unwrap_or(0);
            Some(CoreEvent::Deliver { dest: target, messages, in_flight })
        });
        let target = id.clone();
        self.worker.submit(move |s| {
            let receipts = s.relay.pending_receipts(&target).unwrap_or_default();
            let in_flight = s.relay.in_flight().unwrap_or(0);
            let receipts = receipts.into_iter().map(|(m, r)| (target.clone(), m, r)).collect();
            Some(CoreEvent::Receipts { receipts, in_flight })
        });
    }

    // ── Updating an older daemon (docs/02-architecture.md#one-serving-daemon-per-user) ──────

    /// A connection is ready with `serving` serving: settles a hand-over asked earlier, and
    /// asks a newer-able daemon to hand over when idle — once per pair of builds. Returns
    /// whether this hub can update the daemon ([`DaemonSummary::can_update`]).
    fn handover_on_ready(&mut self, id: &TargetId, serving: &str) -> bool {
        let to = self.targets.get(id).and_then(|t| t.daemon_build.clone());
        let newer = hands_over_to(serving, to.as_deref());
        if let Some(h) = self.handovers.get_mut(id) {
            if h.from == serving {
                // The same older build serves again after a hand-over was asked: stop here.
                if h.closed && h.stuck.is_none() {
                    let why = match h.answer {
                        Some(HandoverState::Scheduled) => format!(
                            "hirdd {} still serves after it was asked to hand over to {} when idle. If the connection only dropped, it still hands over once idle; HIRD does not ask again.",
                            h.from, h.to
                        ),
                        _ => format!("hirdd {} started again after handing over to {}. HIRD does not ask again; see the target's log (diagnostics).", h.from, h.to),
                    };
                    log(format!("{id}: {why}"));
                    h.stuck = Some(why.clone());
                    self.step(id, "update stuck", Some(why));
                }
                return newer;
            }
            // Another build serves now: the update went in (or something else replaced it).
            let done = self.handovers.remove(id).map(|h| h.from).unwrap_or_default();
            self.step(id, "updated", Some(format!("hirdd {done} -> {serving}")));
        }
        if newer && let Some(to) = to {
            self.ask_handover(id, serving.to_owned(), to, false, None);
        }
        newer
    }

    /// Sends `daemon/handover` (`now` when `forced`) and remembers it. False when it could not
    /// be sent.
    fn ask_handover(&mut self, id: &TargetId, from: String, to: String, forced: bool, reply: Option<(ClientKey, RpcId)>) -> bool {
        let when = if forced { HandoverWhen::Now } else { HandoverWhen::Idle };
        if !self.send::<DaemonHandover>(id, &DaemonHandoverParams { when }, Pending::Handover { reply }) {
            return false;
        }
        let how = if forced { "now" } else { "when idle" };
        self.step(id, "handover", Some(format!("asked hirdd {from} to hand over {how}, to {to}")));
        self.handovers.insert(id.clone(), Handover { from, to, forced, answer: None, closed: false, stuck: None });
        self.flush(id);
        true
    }

    /// The daemon answered `daemon/handover`.
    fn on_handover_answer(&mut self, id: &TargetId, reply: Option<(ClientKey, RpcId)>, outcome: Result<Value, ErrorObject>) {
        let outcome = outcome.and_then(|w| self.decode_typed::<DaemonHandover>(id, w));
        let answered = match &outcome {
            Ok(r) => {
                if let Some(h) = self.handovers.get_mut(id) {
                    h.answer = Some(r.state.clone());
                }
                self.step(id, "handover", Some(format!("hirdd answered {}", r.state.as_str())));
                Ok(to_value(&TargetsUpdateDaemonResult { state: r.state.clone() }))
            }
            Err(e) => {
                // Refused: not asked again for this pair; the window shows why.
                if let Some(h) = self.handovers.get_mut(id) {
                    h.stuck = Some(format!("hirdd {} refused to hand over: {}", h.from, e.message));
                }
                self.step(id, "handover", Some(format!("refused: {}", e.message)));
                Err(e.clone())
            }
        };
        if let Some((client, rid)) = reply {
            self.reply(client, rid, answered);
        }
        self.refresh_state(id);
    }

    /// **Update now** (`hub/targets/updateDaemon`): a forced hand-over, the user's explicit
    /// action — allowed after a stuck one too, since nothing is retried behind their back.
    fn targets_update_daemon(&mut self, client: ClientKey, rid: &RpcId, id: &TargetId) -> Option<Result<Value, ErrorObject>> {
        let Some(t) = self.targets.get(id) else { return Some(Err(err(ErrorCode::TargetUnknown, "no such target"))) };
        let name = t.def.name.as_str().to_owned();
        let daemon = t.state.daemon.as_ref().filter(|_| t.state.status == ConnectionStatus::Connected && t.conn.as_ref().is_some_and(|c| c.ready));
        let Some(daemon) = daemon else { return Some(Err(err(ErrorCode::TargetOffline, format!("{name} is not connected")))) };
        let (from, to) = (daemon.build.clone(), t.daemon_build.clone());
        let Some(to) = to.filter(|to| hands_over_to(&from, Some(to))) else {
            return Some(Err(hub_err(ext::codes::UPDATE_UNAVAILABLE, format!("this HIRD has no newer hirdd for {name} than {from}"))));
        };
        if self.handovers.get(id).is_some_and(|h| h.forced && h.stuck.is_none() && h.from == from) {
            // Already asked to hand over now: the same answer, nothing sent twice.
            return Some(Ok(to_value(&TargetsUpdateDaemonResult { state: HandoverState::Exiting })));
        }
        self.handovers.remove(id);
        if !self.ask_handover(id, from, to, true, Some((client, rid.clone()))) {
            return Some(Err(err(ErrorCode::TargetOffline, format!("{name} is not connected"))));
        }
        self.refresh_state(id);
        None
    }

    /// Sends the `project/rename`s owed to connected targets (cross-machine-projects). The
    /// store marks them sent before they are written, so none is ever sent twice.
    fn flush_project_names(&mut self) {
        let ready: Vec<TargetId> = self.targets.iter().filter(|(_, t)| t.conn.as_ref().is_some_and(|c| c.ready)).map(|(id, _)| id.clone()).collect();
        self.worker.submit(move |s| {
            let renames = match s.project_icons.take_renames(&ready) { Ok(r) => r, Err(e) => return Some(CoreEvent::StoreError(e)) };
            let notices = s.project_icons.name_notices().unwrap_or_default();
            (!renames.is_empty() || !notices.is_empty()).then_some(CoreEvent::ProjectNames { renames, notices })
        });
    }

    fn project_names(&mut self, renames: Vec<crate::project_icons::NameRename>, notices: Vec<(i64, crate::project_icons::NameNotice)>) {
        let mut unsent = Vec::new();
        for r in renames {
            let params = hird_protocol::ProjectRenameParams { op_id: r.op_id.clone(), project_id: r.project_id, name: r.name };
            if !self.send::<methods::ProjectRename>(&r.target, &params, Pending::ProjectName { op: r.op_id.clone() }) {
                unsent.push(r.op_id);
            }
        }
        if !unsent.is_empty() {
            self.worker.submit(move |s| s.project_icons.renames_unsent(&unsent).err().map(CoreEvent::StoreError));
        }
        if notices.is_empty() { return; }
        let ids: Vec<i64> = notices.iter().map(|(id, _)| *id).collect();
        // Kept until a window has shown them.
        if !self.clients.values().any(|c| c.hello == Hello::Attached) {
            self.worker.submit(move |s| { s.project_icons.name_notices_unclaimed(&ids); None });
            return;
        }
        let names: HashMap<TargetId, String> = self.settings.targets.iter().map(|d| (d.id.clone(), d.name.to_string())).collect();
        for (_, n) in notices {
            let text = n.text(|t| names.get(t).cloned().unwrap_or_else(|| "another machine".into()));
            self.notify_all(attach::names::PROJECT_NAME_NOTICE, to_value(&attach::HubProjectNameNotice { text }));
        }
        self.worker.submit(move |s| s.project_icons.name_notices_shown(&ids).err().map(CoreEvent::StoreError));
    }

    /// Broadcasts a target's state again (its update changed).
    fn refresh_state(&mut self, id: &TargetId) {
        if let Some(s) = self.targets.get(id).map(|t| t.state.clone()) {
            self.set_state(id, s);
        }
    }

    /// Providers, the thread index, and every open thread, from the stored positions.
    fn refresh_target(&mut self, id: &TargetId) {
        self.refresh_target_with(id, false);
    }

    fn refresh_target_with(&mut self, id: &TargetId, fresh: bool) {
        self.send::<ProviderList>(id, &hird_protocol::Empty {}, Pending::ProviderList);
        self.send::<ProjectList>(id, &hird_protocol::ProjectListParams {}, Pending::ProjectList);
        self.send::<DiscoveryCapsMethod>(id, &hird_protocol::DiscoveryCapsParams::default(), Pending::Discovery);
        self.desktops_target_ready(id);
        let needs_fresh_legacy_index = self.targets.get(id).and_then(|target| target.conn.as_ref())
            .and_then(|conn| conn.legacy_retention.as_ref()).is_some_and(|index| !index.current);
        let token = if needs_fresh_legacy_index { SyncToken::default() } else { self.tokens.get(id).cloned().unwrap_or_default() };
        self.send::<ThreadSync>(id, &ThreadSyncParams { token, max_bytes: Some(256 * 1024) }, Pending::Sync);
        let open: Vec<ThreadId> = self.open.keys().filter(|(t, _)| t == id).map(|(_, th)| th.clone()).collect();
        for thread in open {
            let watched = self.open.get(&(id.clone(), thread.clone())).is_some_and(|h| h.contains(&NOTIFICATION_CLIENT));
            self.start_open(id, &thread, fresh || watched);
        }
    }

    fn send_rosters(&mut self) {
        let started = Instant::now();
        let entries: Vec<RosterEntry> = self
            .settings
            .targets
            .iter()
            .map(|d| RosterEntry {
                id: d.id.clone(),
                name: d.name.clone(),
                reachable: self.targets.get(&d.id).is_some_and(|t| t.conn.as_ref().is_some_and(|c| c.ready)),
            })
            .collect();
        let ready: Vec<(TargetId, TargetName)> =
            self.targets.values().filter(|t| t.conn.as_ref().is_some_and(|c| c.ready)).map(|t| (t.def.id.clone(), t.def.name.clone())).collect();
        self.roster_entries += (entries.len() * ready.len()) as u64;
        for (id, name) in ready {
            let params = MeshRosterParams { self_id: id.clone(), self_name: name, targets: entries.clone() };
            self.send::<MeshRoster>(&id, &params, Pending::Ignore);
            self.flush(&id);
        }
        self.roster_cost.record(started.elapsed());
    }

    fn on_response(&mut self, id: &TargetId, pending: Pending, method: &'static str, outcome: Result<Value, ErrorObject>) {
        let outcome = if matches!(method, names::TUNNEL_OPEN | names::PREVIEW_PORTS)
            && outcome.as_ref().is_err_and(|e| e.code == ErrorCode::MethodNotFound)
        {
            if let Some(t) = self.targets.get(id) {
                let mut state = t.state.clone();
                if let Some(daemon) = state.daemon.as_mut() {
                    daemon.port_forward = false;
                    self.set_state(id, state);
                }
            }
            self.preview_check(id).and(outcome)
        } else if method == names::TERMINAL_RENAME && outcome.as_ref().is_err_and(|e| e.code == ErrorCode::MethodNotFound) {
            // An older hirdd without names (P343): terminals still work; the window keeps the
            // name itself.
            Err(err(ErrorCode::CapabilityMissing, "this machine's HIRD cannot name terminals yet"))
        } else if method.starts_with("terminal/") && outcome.as_ref().is_err_and(|e| e.code == ErrorCode::MethodNotFound) {
            if let Some(t) = self.targets.get(id) {
                let mut state = t.state.clone();
                if let Some(daemon) = state.daemon.as_mut() {
                    daemon.terminal = false;
                    daemon.terminal_unavailable_reason = Some(format!("the target does not implement {method}"));
                    self.set_state(id, state);
                }
            }
            Err(err(ErrorCode::CapabilityMissing, "terminal unavailable on this target"))
        } else if matches!(method, names::FS_TREE | names::FS_READ | names::GIT_FILE_DIFF)
            && outcome.as_ref().is_err_and(|e| e.code == ErrorCode::MethodNotFound)
        {
            if let Some(t) = self.targets.get(id) {
                let mut state = t.state.clone();
                if let Some(daemon) = state.daemon.as_mut() {
                    daemon.file_view = false;
                    self.set_state(id, state);
                }
            }
            Err(file_view_missing())
        } else {
            outcome
        };
        match pending {
            Pending::SettlePrs { thread, epoch, .. } => self.settle_prs_answered(id, thread, epoch, outcome),
            Pending::FamilyForecast { serial, root, parent } => {
                self.family_forecast_answered(serial, root, parent, outcome);
            }
            Pending::RetentionCall { reply } => { let _ = reply.send(outcome); }
            Pending::Routed { client, id: rid, method: m, op, control, read, user_message } => {
                if let Some(thread) = read && let Some(c) = self.clients.get_mut(&client) {
                    // Deltas are joined again, but never across the page's position.
                    let position = outcome.as_ref().ok().and_then(|r| serde_json::from_value::<JournalPosition>(r["position"].clone()).ok());
                    c.outbox.read_finished(&(id.clone(), thread), position);
                }
                if let Some(timing) = control && let Some(target) = self.targets.get_mut(id) {
                    target.load.control_outcome.record(timing.kind, timing.queued_at.elapsed());
                    if !timing.selected && let Some(conn) = target.conn.as_mut() {
                        conn.control_frames_pending = conn.control_frames_pending.saturating_sub(1);
                    }
                }
                let outcome = outcome.and_then(|wire| self.decode_current(id, m, wire));
                if m == names::MESH_BUDGET && let Ok(result) = &outcome {
                    self.activity.budget(id, result);
                }
                if outcome.is_ok() && let Some(thread) = user_message {
                    let target = id.clone();
                    self.worker.submit(move |s| match s.drafts.unsettle_on_send(&target, &thread) {
                        Ok(view) => view.map(|v| CoreEvent::ViewsChanged { reply: None, views: vec![v] }),
                        Err(e) => Some(CoreEvent::StoreError(e.to_string())),
                    });
                }
                if let Some(op) = op {
                    self.worker.submit(move |s| s.drafts.op_done(&op).err().map(|e| CoreEvent::StoreError(e.to_string())));
                }
                if client == NOTIFICATION_CLIENT {
                    self.notification_answer(&rid, outcome.err());
                    return;
                }
                if methods::request_info(m).is_some_and(|info| info.response_class == hird_protocol::schedule::Class::Bulk)
                    && let Ok(result) = outcome
                {
                    if let Some(c) = self.clients.get(&client) {
                        let _ = c.tx.bulk_reply(Message::Response { id: rid, result });
                    }
                } else if methods::request_info(m).is_some_and(|info| info.state_changing) {
                    // A Send, an approval: the user waits on it, so it does not queue behind
                    // the events already on their way to this window (P618).
                    if let Some(c) = self.clients.get(&client) {
                        let message = match outcome {
                            Ok(result) => Message::Response { id: rid, result },
                            Err(error) => Message::Error { id: Some(rid), error },
                        };
                        let _ = c.tx.op_reply(message);
                    }
                } else {
                    self.reply(client, rid, outcome);
                }
            }
            Pending::Open { thread, serial, flow } => self.on_open_response(id, thread, serial, *flow, outcome),
            Pending::RequiredRequests { thread, serial } => {
                let page = outcome.and_then(|wire| self.decode_typed::<methods::ThreadRead>(id, wire)).ok();
                if let Some(sub) = self.sub_mut(id, &thread).filter(|s| s.serial == serial) {
                    if let Some(page) = page {
                        sub.required_requests = page.required_items.unwrap_or_default();
                        sub.required_requests.extend(page.items.into_iter().filter(|i| matches!(i.body, ItemBody::Request(_))));
                    }
                    self.finish_rebuild(id, &thread);
                }
            }
            Pending::Page { thread, serial } => {
                if self.sub_mut(id, &thread).is_some_and(|s| s.serial == serial) {
                    self.on_page(id, &thread, outcome);
                }
            }
            Pending::ProviderList => {
                let Ok(result) = outcome.and_then(|w| self.decode_typed::<ProviderList>(id, w)) else { return };
                let mut providers = result.providers;
                if let Some(conn) = self.targets.get(id).and_then(|t| t.conn.as_ref()) {
                    for p in &mut providers {
                        conn.session.fold_capabilities(&mut p.capabilities);
                    }
                }
                self.limits_providers(id, &providers);
                self.voice_providers(id, &providers, true);
                let target = id.clone();
                self.worker.submit(move |s| match s.cache.replace_providers(&target, &providers) {
                    Ok(()) => Some(CoreEvent::Broadcast(Message::notification(ext::names::PROVIDERS_CHANGED, json!({ "target": target })))),
                    Err(e) => Some(CoreEvent::StoreError(e.to_string())),
                });
            }
            Pending::Sync => {
                let Ok(result) = outcome.and_then(|w| self.decode_typed::<ThreadSync>(id, w)) else { return };
                self.on_sync(id, result);
            }
            Pending::MeshQuery { source, generation, peer_id, .. } => {
                let outcome = outcome.and_then(|wire| self.decode_current(id, method, wire));
                self.respond_peer(&source, generation, peer_id, names::MESH_QUERY, outcome);
            }
            Pending::PeerForward { source, generation, peer_id, method: m } => {
                let outcome = outcome.and_then(|wire| self.decode_current(id, m, wire));
                self.respond_peer(&source, generation, peer_id, m, outcome);
            }
            Pending::InboxList => {
                if let Ok(result) = outcome.and_then(|w| self.decode_typed::<methods::InboxList>(id, w)) {
                    self.inbox_listed(id, result);
                }
            }
            Pending::ProjectList => {
                let Ok(result) = outcome.and_then(|w| self.decode_typed::<ProjectList>(id, w)) else { return };
                let target = id.clone();
                self.worker.submit(move |s| {
                    if let Err(e) = s.project_icons.reconcile(&target,&result.projects) { return Some(CoreEvent::StoreError(e)); }
                    if let Err(e) = s.cache.replace_projects(&target, &result.projects) { return Some(CoreEvent::StoreError(e.to_string())); }
                    Some(CoreEvent::ProjectIconsChanged { snapshot: s.project_icons.list(), notification: Some(Message::notification(ext::names::PROJECTS_CHANGED,json!({"target":target}))) })
                });
                self.flush_project_names();
            }
            Pending::ProjectName { op } => {
                let outcome = outcome.and_then(|w| self.decode_typed::<methods::ProjectRename>(id, w)).map(|_| ()).map_err(|e| e.message);
                self.worker.submit(move |s| {
                    if let Err(e) = s.project_icons.rename_answered(&op, outcome) { return Some(CoreEvent::StoreError(e)); }
                    s.project_icons.name_notices().map_or_else(|e| Some(CoreEvent::StoreError(e)), |notices| Some(CoreEvent::ProjectNames { renames: Vec::new(), notices }))
                });
            }
            Pending::Discovery => {
                let Ok(result) = outcome.and_then(|w| self.decode_typed::<DiscoveryCapsMethod>(id, w)) else { return };
                self.store_discovery(id, result.caps);
            }
            Pending::TextSearch(serial) => {
                let page = outcome.and_then(|w| self.decode_typed::<methods::SearchText>(id, w)).ok();
                self.text_answer(serial, id, page);
            }
            Pending::Lookup { lookup, .. } => {
                let found = outcome.and_then(|w| self.decode_typed::<ThreadLookup>(id, w)).ok().map(|r| r.threads);
                self.lookup_answered(lookup, id, found);
            }
            Pending::Handover { reply } => self.on_handover_answer(id, reply, outcome),
            Pending::Mode { op, thread } => {
                if let Err(e) = outcome {
                    self.broadcast(&Message::notification("hub/modeChange/result", json!({ "target": id, "thread": thread, "error": e.message })));
                }
                self.worker.submit(move |s| s.drafts.op_done(&op).err().map(|e| CoreEvent::StoreError(e.to_string())));
            }
            Pending::RateLimits => self.limits_answered(id, outcome),
            Pending::Transfer(ask) => self.transfer_response(id, &ask, outcome),
            Pending::Tailnet(ask) => self.tailnet_response(id, ask, outcome),
            Pending::Deliver { message_id } => self.on_delivered(id, message_id, outcome),
            Pending::UploadBegin { handle } => self.on_upload_begun(id, &handle, outcome),
            Pending::UploadEnd { handle } => self.on_upload_ended(id, &handle, outcome),
            Pending::UploadCancel { handle } => self.on_upload_cancelled(&handle),
            Pending::UploadPreview(read) => self.on_preview_chunk(id, read, outcome),
            Pending::IconGeneration(ask) => self.icon_generation_response(id, ask, outcome),
            Pending::Terminal { client, id: rid, terminal } => self.terminal_response(id, client, rid, method, terminal, outcome),
            Pending::Voice { client, id: rid, ask } => self.voice_response(id, client, rid, method, ask, outcome),
            Pending::VoiceCall { client, id: rid, ask } => self.voice_call_response(id, client, rid, method, ask, outcome),
            Pending::TunnelOpen { owner, opaque } => self.tunnel_opened(id, owner, opaque, outcome),
            Pending::DesktopEndpoints => self.desktop_endpoints_answered(id, outcome),
            Pending::DesktopProbe { desktop, reply, attempt } => self.desktop_probed(id, &desktop, reply, attempt, outcome),
            Pending::DesktopEntra { desktop, attempt } => self.desktop_entra_answered(id, &desktop, attempt, outcome),
            Pending::Receipt { message_id, receipt } => {
                if outcome.is_ok() {
                    self.worker.submit(move |s| {
                        let _ = s.relay.receipt_sent(&message_id, &receipt);
                        Some(CoreEvent::InFlight(s.relay.in_flight().unwrap_or(0)))
                    });
                }
            }
            Pending::PatchLookup { thread, token } => {
                let found = outcome.ok()
                    .and_then(|v| self.decode_typed::<methods::ThreadLookup>(id, v).ok())
                    .and_then(|r| r.threads.into_iter().find(|t| t.id == thread));
                if let Some(thread) = found {
                    // The newest token heard since, not the missed patch's: tokens never go back.
                    let token = self.tokens.get(id).cloned().unwrap_or(token);
                    self.on_inbound(id, Inbound::ThreadUpdated { thread, token });
                }
            }
            Pending::Telemetry => {
                if let Some(conn) = self.targets.get_mut(id).and_then(|t| t.conn.as_mut()) {
                    conn.telemetry_pending = false;
                    conn.telemetry_unsupported = outcome.as_ref().is_err_and(|e| e.code == ErrorCode::MethodNotFound);
                }
                if let Ok(value) = outcome {
                    self.on_telemetry(id, value);
                }
            }
            Pending::Ping(sent_at) => {
                if outcome.is_ok() && let Some(target) = self.targets.get_mut(id) {
                    target.load.ping.record(sent_at.elapsed());
                }
            }
            Pending::DashboardWatch { client, id: rid } => self.dashboard_watch_answered(id, client, rid, outcome),
            Pending::DashboardRewatch => self.dashboard_rewatch_answered(id, outcome),
            Pending::DashboardList => self.dashboard_list_answered(id, outcome),
            Pending::DashboardSettled => {
                if let Err(e) = outcome {
                    log(format!("{id}: dashboard/settled failed: {}", e.message));
                }
            }
            Pending::Ignore => {}
        }
    }

    fn decode_current(&self, id: &TargetId, method: &str, wire: Value) -> Result<Value, ErrorObject> {
        if methods::allowed_before_initialize(method) {
            return Ok(wire);
        }
        let dialect = self.targets.get(id).and_then(|t| t.conn.as_ref()).and_then(|c| c.session.dialect());
        let dialect = dialect.ok_or_else(|| err(ErrorCode::TargetOffline, "the target is not connected"))?;
        dialect.decode_result(method, wire).map_err(|e| err(ErrorCode::InternalError, e.to_string()))
    }

    fn decode_typed<M: methods::Method>(&self, id: &TargetId, wire: Value) -> Result<M::Result, ErrorObject> {
        let conn = self.targets.get(id).and_then(|t| t.conn.as_ref()).ok_or_else(|| err(ErrorCode::TargetOffline, "offline"))?;
        conn.session.decode::<M>(wire).map_err(|e| err(ErrorCode::InternalError, e.to_string()))
    }

    fn on_sync(&mut self, id: &TargetId, result: ThreadSyncResult) {
        let Some(conn) = self.targets.get_mut(id).and_then(|t| t.conn.as_mut()) else { return };
        let first_full = result.full && !conn.sync_full;
        conn.sync_full = result.full && result.more;
        if !result.more {
            conn.index_synced = true;
        }
        if let Some(index) = &mut conn.legacy_retention {
            if first_full { index.threads.clear(); }
            for removed in &result.removed { index.threads.remove(removed); }
            index.current = !result.more;
        }
        if first_full {
            self.thread_states.retain(|(t, _), _| t != id);
        }
        // A listing rebuilds states one by one: "Tell me when it finishes" looks once it is
        // whole, on the next tick, not at each row.
        self.finish.hold = true;
        for summary in &result.changed {
            self.note_state(id, summary);
        }
        self.finish.hold = false;
        for removed in &result.removed {
            let key = (id.clone(), removed.clone());
            self.thread_states.remove(&key);
            self.browser_thread_removed(&key);
            self.view_thread_removed(id, removed);
        }
        self.tokens.insert(id.clone(), result.token.clone());
        if result.more {
            let params = ThreadSyncParams { token: result.token.clone(), max_bytes: Some(256 * 1024) };
            self.send::<ThreadSync>(id, &params, Pending::Sync);
        }
        self.index_synced(id, &result.changed, &result.removed);
        self.stale_instances.insert(id.clone(), result.stale_instances.clone());
        self.flush_index_batch(id);
        let target = id.clone();
        self.worker.submit(move |s| match s.cache.apply_index(&target, &result.changed, &result.removed, &result.token, first_full) {
            Ok(()) => Some(CoreEvent::IndexChanged(target)),
            Err(e) => Some(CoreEvent::StoreError(e.to_string())),
        });
    }

    fn on_inbound(&mut self, id: &TargetId, inbound: Inbound) {
        match inbound {
            Inbound::ThreadEvent(event) => self.on_thread_event(id, event),
            Inbound::ProjectIconProgress(p) => self.icon_progress(id, p),
            Inbound::ThreadUpdated { thread, token } => {
                self.note_state(id, &thread);
                self.tokens.insert(id.clone(), token.clone());
                self.index_batch.entry(id.clone()).or_default().push((thread, token));
            }
            Inbound::ThreadPatchMissed { thread_id, token } => {
                log(format!("{id}: a summary patch of {thread_id} did not apply; reading the thread again"));
                let params = hird_protocol::ThreadLookupParams { id: thread_id.as_str().to_owned(), instance: None };
                self.send::<methods::ThreadLookup>(id, &params, Pending::PatchLookup { thread: thread_id, token });
                self.flush(id);
            }
            Inbound::ThreadRemoved(p) => {
                self.flush_index_batch(id);
                let key = (id.clone(), p.thread_id.clone());
                if let Some(legacy) = self.targets.get_mut(id).and_then(|target| target.conn.as_mut()).and_then(|conn| conn.legacy_retention.as_mut()) {
                    legacy.threads.remove(&p.thread_id);
                }
                let was_exhausted = self.activity.budgets.contains_key(&hird_protocol::Address::new(id, &p.thread_id));
                self.thread_states.remove(&key);
                self.browser_thread_removed(&key);
                self.view_thread_removed(id, &p.thread_id);
                self.tokens.insert(id.clone(), p.token.clone());
                let target = id.clone();
                self.worker.submit(move |s| match s.cache.apply_index(&target, &[], std::slice::from_ref(&p.thread_id), &p.token, false) {
                    Ok(()) => Some(CoreEvent::IndexRemoved { target, removed: p, was_exhausted }),
                    Err(e) => Some(CoreEvent::StoreError(e.to_string())),
                });
            }
            Inbound::ProviderUpdated(mut p) => {
                if let Some(conn) = self.targets.get(id).and_then(|t| t.conn.as_ref()) {
                    conn.session.fold_capabilities(&mut p.provider.capabilities);
                }
                self.voice_providers(id, std::slice::from_ref(&p.provider), false);
                self.limits_provider_updated(id, &p.provider);
                let target = id.clone();
                self.worker.submit(move |s| match s.cache.put_provider(&target, &p.provider) {
                    Ok(()) => Some(CoreEvent::Broadcast(Self::routed_notification(&target, names::PROVIDER_UPDATED, to_value(&p)))),
                    Err(e) => Some(CoreEvent::StoreError(e.to_string())),
                });
            }
            Inbound::ProjectUpdated(p) => {
                let target = id.clone();
                self.worker.submit(move |s| {
                    if let Err(e) = s.project_icons.reconcile(&target,&p.projects) { return Some(CoreEvent::StoreError(e)); }
                    if let Err(e) = s.cache.replace_projects(&target, &p.projects) { return Some(CoreEvent::StoreError(e.to_string())); }
                    Some(CoreEvent::ProjectIconsChanged { snapshot: s.project_icons.list(), notification: Some(Self::routed_notification(&target,names::PROJECT_UPDATED,to_value(&p))) })
                });
                self.flush_project_names();
            }
            Inbound::StreamCredit(p) => {
                if !self.attach_tunnel_target_credit(id, &p) && !self.voice_input_credit(id, &p) {
                    self.terminal_input_credit(id, &p);
                }
            }
            Inbound::Other { method, params } if matches!(method.as_str(), names::VOICE_TRANSCRIPT | names::VOICE_ENDED) => {
                self.voice_event(id, &method, params);
            }
            Inbound::Other { method, params } if matches!(method.as_str(), names::VOICE_CALL_ANSWER | names::VOICE_CALL_STATE | names::VOICE_CALL_TRANSCRIPT) => {
                self.voice_call_event(id, &method, params);
            }
            Inbound::Other { method, params } if matches!(method.as_str(), names::TARGET_BROWSER_FRAME | names::TARGET_BROWSER_CAST_STATE) => {
                self.target_browser_note(id, &method, params);
            }
            Inbound::Other { method, params } if matches!(method.as_str(), names::TERMINAL_TITLE | names::TERMINAL_EXITED | names::TERMINAL_RENAMED) => {
                self.terminal_event(id, &method, params);
            }
            Inbound::TunnelClose(p) => {
                if !self.attach_tunnel_remote_closed(id, p.stream) && !self.desktop_tunnel_closed(id, p.stream) {
                    self.preview_remote_close(id, p.stream);
                }
            }
            Inbound::Other { method, params } if matches!(method.as_str(), names::HUB_HOST_PROGRESS | names::HUB_HOST_PUT_COMPLETE) => {
                self.transfer_notification(id, &method, params);
            }
            Inbound::Other { method, params } if method == names::PROVIDER_RATE_LIMITS_UPDATED => self.limits_updated(id, params),
            Inbound::Other { method, params } if method == names::DASHBOARD_CHANGED => self.dashboard_changed(id, params),
            Inbound::Other { method, params } if method == names::DISCOVERY_UPDATED => {
                if let Ok(p) = serde_json::from_value::<hird_protocol::DiscoveryCapsResult>(params.clone()) {
                    self.store_discovery(id, p.caps);
                }
                let msg = Self::routed_notification(id, &method, params);
                self.broadcast_deferred_notification(&msg);
            }
            Inbound::Other { method, params } => {
                if method == names::MESH_BUDGET_CHANGED {
                    let exhausted_edge = self.activity.budget(id, &params);
                    let msg = Self::routed_notification(id, &method, params);
                    if let Some((root, now_exhausted)) = exhausted_edge {
                        let key = (id.as_str().to_owned(), method.clone(), root.as_str().to_owned());
                        for c in self.clients.values_mut().filter(|c| c.hello == Hello::Attached) {
                            c.missed.remove_notification_key(&key);
                        }
                        self.broadcast(&msg);
                        if now_exhausted
                            && let (Some(target), Some(thread_id)) = (root.target(), root.thread())
                        {
                            self.flush_stale_root_for_background(&target, &thread_id);
                        }
                    } else {
                        self.broadcast_deferred_notification(&msg);
                    }
                } else if !self.inbox_notification(id, &method, &params) {
                    let msg = Self::routed_notification(id, &method, params);
                    self.broadcast_deferred_notification(&msg);
                }
            }
        }
    }

    // ── Threads: subscription, replay, reset ─────────────────────────────────────────────

    /// Subscribes upstream from the stored position (or none, forcing a reset).
    fn start_open(&mut self, id: &TargetId, thread: &ThreadId, fresh: bool) {
        let key = (id.clone(), thread.clone());
        let after = if fresh { None } else { self.applied.get(&key).copied() };
        let cap = self.cfg.rebuild_cap_bytes;
        self.serials += 1;
        let serial = self.serials;
        let Some(conn) = self.targets.get_mut(id).and_then(Target::ready_conn) else { return };
        let waiters = conn.subs.remove(thread).map(|s| s.waiters).unwrap_or_default();
        let command = OpenThread { thread_id: thread.clone(), after, page_bytes: Some(cap.min(256 * 1024)) };
        match OpenThreadFlow::start(&mut conn.session, command.clone()) {
            Ok(flow) => {
                if let Some(rid) = flow.waiting().cloned() {
                    conn.pending.insert(rid, Pending::Open { thread: thread.clone(), serial, flow: Box::new(flow) });
                }
                conn.subs.insert(
                    thread.clone(),
                    Sub {
                        serial,
                        phase: Phase::Subscribing,
                        command,
                        epoch: None,
                        snapshot: Vec::new(),
                        required_requests: Vec::new(),
                        snapshot_bytes: 0,
                        snapshot_position: None,
                        buffered: Vec::new(),
                        subscribed: None,
                        waiters,
                        ready: false,
                        acked: None,
                        complete: false,
                    },
                );
            }
            Err(e) => log(format!("{id}: cannot subscribe: {e}")),
        }
    }

    fn sub_mut(&mut self, id: &TargetId, thread: &ThreadId) -> Option<&mut Sub> {
        self.targets.get_mut(id)?.conn.as_mut()?.subs.get_mut(thread)
    }

    fn on_open_response(
        &mut self,
        id: &TargetId,
        thread: ThreadId,
        serial: u64,
        mut flow: OpenThreadFlow,
        outcome: Result<Value, ErrorObject>,
    ) {
        let Some(conn) = self.targets.get_mut(id).and_then(|t| t.conn.as_mut()) else { return };
        let current = conn.subs.get(&thread).map(|s| s.serial);
        if current.is_some_and(|s| s != serial) {
            return; // replaced by a newer subscription, which will be answered on its own
        }
        let step = flow.on_response(&mut conn.session, outcome);
        if current.is_none() {
            // Released while subscribing: let go upstream too.
            if matches!(step, Ok(FlowStep::Done(_) | FlowStep::Waiting(_))) {
                let params = ThreadUnsubscribeParams { thread_id: thread };
                self.send::<methods::ThreadUnsubscribe>(id, &params, Pending::Ignore);
            }
            return;
        }
        match step {
            Err(FlowError::Remote(e)) => self.fail_sub(id, &thread, &e),
            Err(other) => self.fail_sub(id, &thread, &err(ErrorCode::InternalError, other.to_string())),
            Ok(FlowStep::Waiting(rid)) => {
                // Subscribed with a reset; the first snapshot page is on its way.
                conn.pending.insert(rid, Pending::Open { thread: thread.clone(), serial, flow: Box::new(flow) });
                if let Some(sub) = conn.subs.get_mut(&thread) {
                    sub.phase = Phase::Reading;
                }
            }
            Ok(FlowStep::Done(Opened { subscribed, snapshot: None })) => self.on_replay(id, &thread, subscribed),
            Ok(FlowStep::Done(Opened { subscribed, snapshot: Some(snapshot) })) => {
                let Some(sub) = self.sub_mut(id, &thread) else { return };
                sub.phase = Phase::Reading;
                sub.epoch = Some(snapshot.position.epoch);
                sub.subscribed = Some(subscribed);
                sub.snapshot_position = Some(snapshot.position);
                sub.snapshot_bytes = serde_json::to_vec(&snapshot.items).map_or(0, |v| v.len() as u64);
                sub.snapshot = snapshot.items;
                self.next_page_or_finish(id, &thread, snapshot.cursor);
            }
        }
    }

    /// The cache dropped these threads' items and positions: what the core remembers of them
    /// goes too, or a later open would replay from a position the cache no longer continues
    /// and every commit would fail with a journal gap. One a window opened meanwhile (after
    /// the eviction job was queued) is read again from a snapshot.
    fn cache_evicted(&mut self, keys: Vec<Key>) {
        for key in keys {
            self.applied.remove(&key);
            self.committed.remove(&key);
            self.whole.remove(&key);
            self.rings.forget(&key);
            let (id, thread) = &key;
            if self.open.contains_key(&key) && self.sub_mut(id, thread).is_some() {
                log(format!("{id}: {thread} was evicted from the cache while open; rebuilding"));
                let params = ThreadUnsubscribeParams { thread_id: thread.clone() };
                self.send::<methods::ThreadUnsubscribe>(id, &params, Pending::Ignore);
                self.start_open(id, thread, true);
            }
        }
    }

    fn on_replay(&mut self, id: &TargetId, thread: &ThreadId, subscribed: ThreadSubscribeResult) {
        let key = (id.clone(), thread.clone());
        let stored = self.applied.get(&key).copied();
        let ok = match &subscribed.mode {
            SubscribeMode::Replay(r) => stored.is_some_and(|p| p.epoch == r.epoch && r.from_seq.0 <= p.seq.0 + 1),
            _ => false,
        };
        if !ok {
            // The daemon offered a replay this cache cannot continue (a gap, another epoch):
            // rebuild from a snapshot instead.
            log(format!("{id}: replay does not continue the cache; rebuilding"));
            let params = ThreadUnsubscribeParams { thread_id: thread.clone() };
            self.send::<methods::ThreadUnsubscribe>(id, &params, Pending::Ignore);
            self.start_open(id, thread, true);
            return;
        }
        let SubscribeMode::Replay(SubscribeReplay { epoch, .. }) = subscribed.mode else { return };
        let live = LiveState::from_subscribed(&subscribed);
        let Some(sub) = self.sub_mut(id, thread) else { return };
        sub.phase = Phase::Live;
        sub.epoch = Some(epoch);
        sub.buffered.clear();
        sub.subscribed = Some(subscribed);
        sub.ready = true;
        let (target, th) = key;
        self.worker.submit(move |s| s.cache.set_live(&target, &th, &live).err().map(|e| CoreEvent::StoreError(e.to_string())));
        self.answer_waiters(id, thread);
    }

    fn next_page_or_finish(&mut self, id: &TargetId, thread: &ThreadId, cursor: Option<PageCursor>) {
        let cap = self.cfg.rebuild_cap_bytes;
        let watching = self.open.get(&(id.clone(), thread.clone())).is_some_and(|h| h.contains(&NOTIFICATION_CLIENT));
        let Some(conn) = self.targets.get_mut(id).and_then(Target::ready_conn) else { return };
        let Some(sub) = conn.subs.get_mut(thread) else { return };
        // A bounded cache rebuild can stop before reaching an old, still-open card.
        // An interactive read returns requiredItems independently of the history page size.
        if watching && cursor.is_some() && sub.snapshot_bytes >= cap {
            let serial = sub.serial;
            let p = ThreadReadParams { thread_id: thread.clone(), cursor: None, max_bytes: Some(4096), max_items: Some(1), around: None, whole_turns: None, messages_only: None };
            if self.send::<methods::ThreadRead>(id, &p, Pending::RequiredRequests { thread: thread.clone(), serial }) { return; }
            self.finish_rebuild(id, thread);
            return;
        }
        sub.complete = cursor.is_none();
        if let Some(cursor) = cursor
            && sub.snapshot_bytes < cap
        {
            match read_older_page(&mut conn.session, &sub.command, &cursor) {
                Ok(rid) => {
                    conn.pending.insert(rid, Pending::Page { thread: thread.clone(), serial: sub.serial });
                    return;
                }
                Err(e) => log(format!("{id}: cannot read the next page: {e}")),
            }
        }
        self.finish_rebuild(id, thread);
    }

    fn on_page(&mut self, id: &TargetId, thread: &ThreadId, outcome: Result<Value, ErrorObject>) {
        let page = match outcome {
            Ok(wire) => {
                let Some(conn) = self.targets.get(id).and_then(|t| t.conn.as_ref()) else { return };
                finish_page(&conn.session, wire).ok()
            }
            Err(_) => None,
        };
        let Some(sub) = self.sub_mut(id, thread) else { return };
        match page {
            // A page from another snapshot cannot be mixed in: keep what is consistent.
            Some(page) if Some(page.position) == sub.snapshot_position => {
                sub.snapshot_bytes += serde_json::to_vec(&page.items).map_or(0, |v| v.len() as u64);
                sub.snapshot.extend(page.items);
                self.next_page_or_finish(id, thread, page.cursor);
            }
            _ => self.finish_rebuild(id, thread),
        }
    }

    /// Commits the snapshot (items and position in one transaction), then applies what was
    /// buffered while reading it.
    fn finish_rebuild(&mut self, id: &TargetId, thread: &ThreadId) {
        let key = (id.clone(), thread.clone());
        self.flush_batch(&key);
        let Some(sub) = self.sub_mut(id, thread) else { return };
        let Some(position) = sub.snapshot_position else { return };
        let serial = sub.serial;
        let required_requests = std::mem::take(&mut sub.required_requests);
        let complete = std::mem::take(&mut sub.complete);
        let mut items = std::mem::take(&mut sub.snapshot);
        items.reverse(); // pages are newest first
        let live = sub.subscribed.as_ref().map(LiveState::from_subscribed).unwrap_or_default();
        sub.phase = Phase::Live;
        let buffered = std::mem::take(&mut sub.buffered);
        let (target, th) = (key.0.clone(), key.1.clone());
        if self.cfg.notifier.is_some() {
            self.notifications.snapshot(&key, items.iter().chain(&required_requests));
        }
        self.worker.submit(move |s| match s.cache.replace_thread(&target, &th, &items, position, &live) {
            Ok(()) => Some(CoreEvent::Rebuilt { target, thread: th, position, serial }),
            Err(e) => Some(CoreEvent::RebuildFailed { target, thread: th, serial, error: e.to_string() }),
        });
        if complete { self.whole.insert(key.clone()); } else { self.whole.remove(&key); }
        self.applied.insert(key, position);
        for event in buffered {
            self.on_thread_event(id, event);
        }
    }

    fn on_rebuilt(&mut self, target: &TargetId, thread: &ThreadId, position: JournalPosition, serial: u64) {
        let key = (target.clone(), thread.clone());
        let newer = self.committed.get(&key).is_none_or(|c| c.epoch != position.epoch || c.seq <= position.seq);
        if newer {
            self.committed.insert(key.clone(), position);
            self.rings.reset(&key, position);
        }
        // Windows told to read again are not caught up from before the rebuild.
        self.caught_up.retain(|(_, k), _| *k != key);
        let params = to_value(&ThreadResetParams { target: target.clone(), thread_id: thread.clone(), position });
        let message = Message::notification(ext::names::THREAD_RESET, params);
        for client in self.open.get(&key).into_iter().flatten() {
            self.send_to(*client, message.clone());
        }
        // A subscription started since (the thread was dropped from the cache and is read
        // again) is answered by its own rebuild, not this one.
        match self.sub_mut(target, thread) {
            Some(sub) if sub.serial == serial => sub.ready = true,
            Some(_) => return,
            None => {}
        }
        self.answer_waiters(target, thread);
    }

    fn on_thread_event(&mut self, id: &TargetId, event: ThreadEventParams) {
        let key = (id.clone(), event.thread_id.clone());
        let applied = self.applied.get(&key).copied();
        let Some(sub) = self.sub_mut(id, &key.1) else { return };
        match sub.phase {
            Phase::Subscribing => return,
            Phase::Reading => {
                sub.buffered.push(event);
                return;
            }
            Phase::Live => {}
        }
        if sub.epoch != Some(event.epoch) {
            return; // another journal; the subscription result decides
        }
        // Keep control and effective capabilities current for later window answers.
        if let Some(subscribed) = sub.subscribed.as_mut() {
            match &event.event {
                ThreadEvent::ControlChanged(c) => {
                    subscribed.control = c.control.clone();
                    subscribed.control_holder = c.holder.clone();
                    subscribed.take_over_blocked = c.take_over_blocked.clone();
                    subscribed.active_turn = c.active_turn.clone();
                }
                ThreadEvent::SettingsChanged(s) => subscribed.effective = Some(s.effective.clone()),
                ThreadEvent::QueueChanged(q) => {
                    let mut queue = subscribed.queued.take().unwrap_or_default();
                    crate::cache::apply::apply_queue(&mut queue, q);
                    subscribed.queued = (!queue.is_empty()).then_some(queue);
                }
                ThreadEvent::HoldChanged(h) => subscribed.hold = h.hold.clone(),
                _ => {}
            }
        }
        let after = event.position_after();
        if let Some(p) = applied
            && p.epoch == event.epoch
        {
            if after.seq <= p.seq {
                return; // already applied: a replay overlap or a duplicate
            }
            if event.seq.0 > p.seq.0 + 1 {
                // A gap: never skip events. Resubscribe from what is stored.
                log(format!("{id}: gap in the journal (have {}, got {}); resubscribing", p.seq.0, event.seq.0));
                self.flush_batch(&key);
                let params = ThreadUnsubscribeParams { thread_id: key.1.clone() };
                self.send::<methods::ThreadUnsubscribe>(id, &params, Pending::Ignore);
                self.start_open(id, &key.1, false);
                return;
            }
        }
        if self.cfg.notifier.is_some() {
            match &event.event {
                ThreadEvent::ItemStarted(e) | ThreadEvent::ItemCompleted(e) => self.notifications.observe(&key, &e.item, Instant::now()),
                ThreadEvent::ItemUpdated(e) => self.notifications.observe(&key, &e.item, Instant::now()),
                ThreadEvent::RequestChanged(e) if e.state != RequestState::Pending => self.notifications.resolve(&attach::RequestLocation {
                    target: key.0.clone(), thread_id: key.1.clone(), request_id: e.request_id.clone()
                }),
                _ => {}
            }
        }
        self.applied.insert(key.clone(), after);
        self.batch.entry(key).or_default().push(event);
    }

    fn flush_batch(&mut self, key: &Key) {
        let Some(events) = self.batch.remove(key) else { return };
        self.submit_commit(key.clone(), events);
    }

    fn flush_index_batch(&mut self, target: &TargetId) {
        let Some(updates) = self.index_batch.remove(target) else { return };
        if updates.is_empty() {
            return;
        }
        let target = target.clone();
        self.worker.submit(move |s| {
            let changed: Vec<ThreadSummary> = updates.iter().map(|(t, _)| t.clone()).collect();
            let last_token = updates.last().map(|(_, tok)| tok.clone()).unwrap_or_default();
            match s.cache.apply_index(&target, &changed, &[], &last_token, false) {
                Ok(()) => Some(CoreEvent::IndexUpdatedBatch { target, updates }),
                Err(e) => Some(CoreEvent::StoreError(e.to_string())),
            }
        });
    }

    fn flush_batches(&mut self) {
        let batch = std::mem::take(&mut self.batch);
        for (key, events) in batch {
            self.submit_commit(key, events);
        }
        let index_batch = std::mem::take(&mut self.index_batch);
        for (target, updates) in index_batch {
            if updates.is_empty() {
                continue;
            }
            self.worker.submit(move |s| {
                let changed: Vec<ThreadSummary> = updates.iter().map(|(t, _)| t.clone()).collect();
                let last_token = updates.last().map(|(_, tok)| tok.clone()).unwrap_or_default();
                match s.cache.apply_index(&target, &changed, &[], &last_token, false) {
                    Ok(()) => Some(CoreEvent::IndexUpdatedBatch { target, updates }),
                    Err(e) => Some(CoreEvent::StoreError(e.to_string())),
                }
            });
        }
    }

    fn submit_commit(&self, (target, thread): Key, events: Vec<ThreadEventParams>) {
        let Some(position) = events.last().map(ThreadEventParams::position_after) else { return };
        let serial = self.targets.get(&target).and_then(|t| t.conn.as_ref()).and_then(|c| c.subs.get(&thread)).map(|s| s.serial);
        self.worker.submit(move |s| match s.cache.commit_events(&target, &thread, &events, position) {
            Ok(()) => Some(CoreEvent::Committed { target, thread, events, position }),
            Err(e) => Some(CoreEvent::CommitFailed { key: (target, thread), serial, error: e.to_string() }),
        });
    }

    /// A commit failed: the positions the core moved ahead no longer match the cache, and every
    /// later commit of the thread would fail with a gap. The subscription that made it reads the
    /// thread again, once: the commits queued behind it fail too, under the same serial, and
    /// are only logged.
    fn commit_failed(&mut self, key: Key, serial: Option<u64>, error: &str) {
        log(format!("store: {error}"));
        let (id, thread) = &key;
        let current = self.sub_mut(id, thread).map(|sub| sub.serial);
        if serial.is_some() && current == serial {
            self.cache_evicted(vec![key]);
        } else if current.is_none() {
            self.applied.remove(&key);
            self.committed.remove(&key);
            self.whole.remove(&key);
            self.rings.forget(&key);
        }
    }

    fn on_committed(&mut self, target: &TargetId, thread: ThreadId, events: Vec<ThreadEventParams>, position: JournalPosition) {
        let key = (target.clone(), thread);
        let before = self.committed.insert(key.clone(), position);
        self.rings.push(&key, before, &events);
        let Some(clients) = self.open.get(&key) else { return };
        let now = Instant::now();
        let mut direct = Vec::new();
        let mut held = Vec::new();
        for client in clients {
            match self.clients.get_mut(client) {
                // A window in the background misses them; it subscribes again when it comes back.
                Some(c) if c.background => { c.missed_events.insert(key.clone()); }
                // Back in front but not yet caught up: its resubscription sends these.
                Some(c) if c.resuming.contains(&key) => {}
                Some(c) if c.outbox.coalesces() => held.push(*client),
                _ => direct.push(*client),
            }
        }
        if !direct.is_empty() {
            for event in &events {
                if let Ok(frames) = attach::encode_routed_notification_frames(target, names::THREAD_EVENT, event, Some(0)) {
                    let frames: Arc<[u8]> = Arc::from(frames);
                    let kind = hird_protocol::wire_stats::thread_event_key(&event.event);
                    for client in &direct {
                        if let Some(c) = self.clients.get(client) {
                            let _ = c.tx.send_preencoded(kind.clone(), frames.clone());
                        }
                    }
                } else {
                    let message = Self::routed_notification(target, names::THREAD_EVENT, to_value(event));
                    for client in &direct {
                        self.send_to(*client, message.clone());
                    }
                }
            }
        }
        for client in held {
            let Some(c) = self.clients.get_mut(&client) else { continue };
            let out: Vec<_> = events.iter().flat_map(|event| c.outbox.offer(&key, event.clone(), now)).collect();
            self.send_thread_events(client, target, out);
        }
    }

    fn send_thread_events(&self, client: ClientKey, target: &TargetId, events: Vec<ThreadEventParams>) {
        for event in events {
            self.send_to(client, Self::routed_notification(target, names::THREAD_EVENT, to_value(&event)));
        }
    }

    /// Sends the deltas each coalescing window held, once due (P617).
    fn flush_outboxes(&mut self) {
        let now = Instant::now();
        let due: Vec<ClientKey> = self.clients.iter().filter(|(_, c)| c.outbox.due(now, c.drained())).map(|(k, _)| *k).collect();
        for client in due {
            let Some(c) = self.clients.get_mut(&client) else { continue };
            let held: Vec<_> = c.outbox.keys().into_iter().map(|key| { let events = c.outbox.take(&key); (key, events) }).collect();
            for (key, events) in held {
                self.send_thread_events(client, &key.0, events);
            }
        }
    }

    /// A window subscribing at a position the hub's ring covers is sent what it missed now,
    /// and answered `replay` (P617). Must run before the window joins the thread's holders'
    /// live events, so nothing it is sent can arrive ahead of what it missed.
    fn catch_up(&mut self, client: ClientKey, key: &Key, request: &ThreadSubscribeParams) {
        let (Some(epoch), Some(after)) = (request.epoch, request.after_seq) else { return };
        if self.replay_since(client, key, JournalPosition { epoch, seq: after }) {
            self.caught_up.insert((client, key.clone()), after);
        }
    }

    /// Replay only a complete gap. Both subscribe and the foreground transition
    /// run on the core loop, before newer live events can pass the replay.
    fn replay_since(&mut self, client: ClientKey, key: &Key, position: JournalPosition) -> bool {
        let Some(head) = self.committed.get(key).copied() else { return false };
        if head.epoch != position.epoch || position.seq >= head.seq { return false; }
        let Some(missed) = self.rings.since(key, position.epoch, position.seq, head) else { return false };
        if let Some(c) = self.clients.get_mut(&client) {
            c.outbox.replayed(key, head.seq);
        }
        self.send_thread_events(client, &key.0, missed);
        true
    }

    /// The answer to a window's subscription: `replay` from its own position when it was
    /// caught up, else as [`window_mode`] decides.
    fn answer_mode(&mut self, client: ClientKey, key: &Key, result: &mut ThreadSubscribeResult) {
        let Some(after) = self.caught_up.remove(&(client, key.clone())) else { return };
        let head = match &result.mode {
            SubscribeMode::Replay(r) => JournalPosition { epoch: r.epoch, seq: r.head_seq },
            SubscribeMode::Reset(r) => JournalPosition { epoch: r.epoch, seq: r.head_seq },
            _ => return,
        };
        if self.committed.get(key).is_some_and(|c| c.epoch == head.epoch) {
            result.mode = SubscribeMode::Replay(SubscribeReplay { epoch: head.epoch, from_seq: Seq(after.0 + 1), head_seq: head.seq });
        }
    }

    fn fail_sub(&mut self, id: &TargetId, thread: &ThreadId, error: &ErrorObject) {
        let Some(sub) = self.targets.get_mut(id).and_then(|t| t.conn.as_mut()).and_then(|c| c.subs.remove(thread)) else { return };
        let key = (id.clone(), thread.clone());
        for (client, rid, _) in sub.waiters {
            self.view_prepared(client, &key, rid, Err(error.clone()));
        }
    }

    fn answer_waiters(&mut self, id: &TargetId, thread: &ThreadId) {
        let key = (id.clone(), thread.clone());
        let position = self.committed.get(&key).or_else(|| self.applied.get(&key)).copied();
        let Some(sub) = self.sub_mut(id, thread) else { return };
        if !sub.ready {
            return;
        }
        let waiters = std::mem::take(&mut sub.waiters);
        let subscribed = sub.subscribed.clone();
        let epoch = sub.epoch;
        for (client, rid, request) in waiters {
            let mut result = window_answer(subscribed.as_ref(), position, epoch, &request);
            self.answer_mode(client, &key, &mut result);
            self.view_prepared(client, &key, rid, Ok(to_value(&result)));
        }
    }

    /// A window opens a thread.
    fn window_subscribe(&mut self, client: ClientKey, rid: &RpcId, target: &TargetId, params: Value) -> Option<Result<Value, ErrorObject>> {
        let request: ThreadSubscribeParams = match parse(params) {
            Ok(r) => r,
            Err(e) => return Some(Err(e)),
        };
        let key = (target.clone(), request.thread_id.clone());
        let connected = self
            .targets
            .get(target)
            .is_some_and(|t| t.conn.as_ref().is_some_and(|c| c.ready));
        if !connected && !self.committed.contains_key(&key) {
            return Some(Err(err(
                ErrorCode::TargetOffline,
                "the target is not connected and the thread is not cached",
            )));
        }
        self.claim_view(client, key, rid.clone(), request)
    }

    fn subscribe_held_view(
        &mut self,
        client: ClientKey,
        rid: &RpcId,
        key: &Key,
        request: ThreadSubscribeParams,
    ) -> Option<Result<Value, ErrorObject>> {
        let target = &key.0;
        let connected = self
            .targets
            .get(target)
            .is_some_and(|t| t.conn.as_ref().is_some_and(|c| c.ready));
        if !connected {
            // Offline: answer from the cache if the thread is there; it is resubscribed
            // upstream when the target connects.
            let Some(position) = self.committed.get(key).copied() else {
                return Some(Err(err(
                    ErrorCode::TargetOffline,
                    "the target is not connected and the thread is not cached",
                )));
            };
            self.catch_up(client, key, &request);
            let caught_up = self.caught_up.remove(&(client, key.clone()));
            self.hold(client, key);
            let rid = rid.clone();
            let key = key.clone();
            self.worker.submit(move |s| {
                let live = s.cache.thread(&key.0, &key.1).ok().flatten().map(|t| t.live).unwrap_or_default();
                let mode = match caught_up {
                    Some(after) => SubscribeMode::Replay(SubscribeReplay { epoch: position.epoch, from_seq: Seq(after.0 + 1), head_seq: position.seq }),
                    None => window_mode(position, &request),
                };
                let result = ThreadSubscribeResult {
                    mode,
                    // Last known; the target is offline, so the window cannot act on it anyway.
                    control: live.control.unwrap_or(Control::Free),
                    control_holder: live.control_holder,
                    take_over_blocked: None,
                    active_turn: live.active_turn,
                    effective: live.effective,
                    context: live.context,
                    tokens: live.tokens,
                    queued: (!live.queued.is_empty()).then_some(live.queued),
                    hold: live.hold,
                };
                Some(CoreEvent::RetentionView(retention_views::Event::Prepared {
                    client, key, id: rid, result: to_value(&result),
                }))
            });
            return None;
        }
        self.catch_up(client, key, &request);
        self.hold(client, key);
        let touch = key.clone();
        self.worker.submit(move |s| s.cache.touch(&touch.0, &touch.1).err().map(|e| CoreEvent::StoreError(e.to_string())));
        let has_sub = self.sub_mut(target, &request.thread_id).is_some();
        if !has_sub {
            self.start_open(target, &request.thread_id, false);
        }
        let Some(sub) = self.sub_mut(target, &request.thread_id) else {
            return Some(Err(err(ErrorCode::InternalError, "could not subscribe")));
        };
        sub.waiters.push((client, rid.clone(), request));
        let thread = key.1.clone();
        self.answer_waiters(target, &thread);
        None
    }

    fn hold(&mut self, client: ClientKey, key: &Key) {
        self.open.entry(key.clone()).or_default().insert(client);
        if let Some(c) = self.clients.get_mut(&client) {
            c.subs.insert(key.clone());
            // Its catch-up (or the answer's reset) is sent: live events may follow it again.
            c.resuming.remove(key);
        }
    }

    /// A window lets go of a thread; the last one to let go ends the upstream subscription.
    fn release(&mut self, client: ClientKey, key: &Key) {
        self.retention.release_window_view(client, key);
        self.caught_up.remove(&(client, key.clone()));
        if let Some(c) = self.clients.get_mut(&client) {
            c.subs.remove(key);
            c.resuming.remove(key);
            c.outbox.released(key);
        }
        let Some(holders) = self.open.get_mut(key) else { return };
        holders.remove(&client);
        let last = holders.is_empty();
        let (target, thread) = key;
        if let Some(t) = self.targets.get(target)
            && let Some(ack) = self.ack_candidate(t, thread)
        {
            self.pending_acks.insert(key.clone(), ack);
        }
        if last {
            self.open.remove(key);
            self.flush_batch(key);
            let removed = self.targets.get_mut(target).and_then(|t| t.conn.as_mut()).and_then(|c| c.subs.remove(thread));
            if removed.is_some() {
                self.send::<methods::ThreadUnsubscribe>(target, &ThreadUnsubscribeParams { thread_id: thread.clone() }, Pending::Ignore);
            }
        }
        self.flush(target);
    }

    // ── The routing envelope ─────────────────────────────────────────────────────────────

    fn on_routed(&mut self, client: ClientKey, rid: &RpcId, request: RoutedRequest) -> Option<Result<Value, ErrorObject>> {
        let target = request.target.clone();
        if !self.targets.contains_key(&target) {
            return Some(Err(err(ErrorCode::TargetUnknown, format!("no target {target}"))));
        }
        // A target switching route (Use Tailscale, Move to Tailscale, Back to SSH): a new
        // state-changing request waits for its new connection instead of failing.
        if self.tailnet_held(client, rid, &request) {
            return None;
        }
        let method = request.method.as_str();
        if matches!(method, names::TARGET_BROWSER_CAST | names::TARGET_BROWSER_UNCAST) {
            let params = request.params.clone();
            self.target_browser_routed(client, &target, method, &params);
        }
        if self.transfer_quiesced()
            && matches!(method, names::THREAD_SUBSCRIBE | names::THREAD_UNSUBSCRIBE)
        {
            return Some(Err(hub_err(
                attach::hub_transfer::codes::MOVING,
                "Reconnect to the new hub before changing views.",
            )));
        }
        let thread = request
            .params
            .get("threadId")
            .or_else(|| request.params.get("source"))
            .and_then(Value::as_str);
        if thread.is_some()
            && method != names::THREAD_WAKE_STOP
            && methods::request_info(method).is_some_and(|info| info.state_changing)
            && let Err(error) = self.retention.verify_admission()
        {
            return Some(Err(error));
        }
        if let Some(thread) = thread
            && method != names::THREAD_WAKE_STOP
            && (method == names::THREAD_SUBSCRIBE || methods::request_info(method).is_some_and(|info| info.state_changing))
            && self.retention.contains(&(target.clone(), ThreadId::new(thread)))
            && !(matches!(method, names::THREAD_SUBSCRIBE | names::REQUEST_RESPOND)
                && self.retention.deleting(&(target.clone(), ThreadId::new(thread))))
        {
            return Some(Err(hub_err("family_reserved", "This thread is reserved for a family action.")));
        }
        match method {
            names::THREAD_ARCHIVE | names::THREAD_UNARCHIVE | names::THREAD_DELETE => {
                if method == names::THREAD_DELETE && request.params["alsoInHarness"].as_bool() == Some(true)
                    && let Err(error) = self.check_native_singleton_route(&target)
                {
                    return Some(Err(error));
                }
                if let Some(thread) = thread
                    && let Err(error) =
                        self.check_legacy_retention(client, &target, &ThreadId::new(thread))
                {
                    return Some(Err(error));
                }
            }
            name if name.starts_with("terminal/") => return Some(Err(hub_err(ext::codes::NOT_ROUTABLE, "use the hub terminal methods"))),
            name if name.starts_with("voice/") => return Some(Err(hub_err(ext::codes::NOT_ROUTABLE, "use the hub voice methods"))),
            // Desktops belong to the hub (P698); an Entra token never reaches a window.
            name if name.starts_with("desktop/") => return Some(Err(hub_err(ext::codes::NOT_ROUTABLE, "use the hub desktop methods"))),
            name if name.starts_with("voiceCall/") => return Some(Err(hub_err(ext::codes::NOT_ROUTABLE, "use the hub voice call methods"))),
            names::INITIALIZE | names::MESH_RELAY | names::MESH_DELIVER | names::MESH_RECEIPT | names::MESH_DELIVERY_RECEIPT | names::MESH_ROSTER | names::TUNNEL_OPEN => {
                return Some(Err(hub_err(ext::codes::NOT_ROUTABLE, format!("{method} is handled by the hub itself"))));
            }
            names::THREAD_FAMILY_FORECAST | names::THREAD_FAMILY_APPLY | names::THREAD_FAMILY_COMMIT_DELETE
            | names::HOUSEKEEPING_RESERVE | names::HOUSEKEEPING_RENEW
            | names::HOUSEKEEPING_RELEASE | names::HOUSEKEEPING_STATUS => {
                return Some(Err(hub_err(ext::codes::NOT_ROUTABLE, "use the hub family review")));
            }
            names::PREVIEW_PORTS => {
                if let Err(error) = self.preview_check(&target) {
                    return Some(Err(error));
                }
            }
            names::THREAD_SYNC if self.serves_packed_sync(client, &target, &request.params) => {
                self.packed_sync(client, rid, &target, &request.params);
                return None;
            }
            names::THREAD_SUBSCRIBE => {
                let outcome = self.window_subscribe(client, rid, &target, request.params);
                self.flush(&target);
                return outcome;
            }
            names::THREAD_UNSUBSCRIBE => {
                let Ok(p) = parse::<ThreadUnsubscribeParams>(request.params) else {
                    return Some(Err(err(ErrorCode::InvalidParams, "threadId missing")));
                };
                self.close_view(client, &(target, p.thread_id), rid.clone());
                return None;
            }
            names::THREAD_ACK => return Some(Ok(json!({}))), // the hub acknowledges what it committed
            _ => {}
        }
        let Some(info) = methods::request_info(method) else {
            return Some(Err(err(ErrorCode::MethodNotFound, format!("unknown method {method}"))));
        };
        if method == names::THREAD_READ && self.cfg.cache_reads && !self.relay_reads && self.read_from_hub_cache(client, rid, &target, &request.params) {
            return None;
        }
        let connected = self.targets.get(&target).is_some_and(|t| t.conn.as_ref().is_some_and(|c| c.ready));
        if !connected {
            if method == names::THREAD_SET_MODE {
                let change = match parse::<hird_protocol::ThreadSetModeParams>(request.params) {
                    Ok(p) => p, Err(e) => return Some(Err(e)),
                };
                self.store_reply(client, rid, move |s| s.drafts.queue_mode(&target, &change)
                    .map(|()| json!({ "pending": true })).map_err(|e| e.to_string()));
                return None;
            }
            if let Some(outcome) = self.answer_offline(client, rid, &target, info.name, request.params.clone()) {
                return outcome;
            }
            let frozen = methods::allowed_before_initialize(method);
            if !(frozen && self.targets.get(&target).is_some_and(|t| t.conn.is_some())) {
                return Some(Err(err(ErrorCode::TargetOffline, "the target is not connected")));
            }
        }
        let mutation = info.state_changing
            || info.name == names::DISCOVERY_CAPS && request.params.get("update").is_some_and(|update| !update.is_null());
        let op = mutation.then(|| request.params.get("opId").and_then(Value::as_str).map(OpId::new)).flatten();
        let thread = request.params.get("threadId").and_then(Value::as_str).map(ThreadId::new);
        let Some(conn) = self.targets.get_mut(&target).and_then(|t| t.conn.as_mut()) else {
            return Some(Err(err(ErrorCode::TargetOffline, "the target is not connected")));
        };
        if matches!(method, names::FS_TREE | names::FS_READ | names::GIT_FILE_DIFF)
            && !conn.session.features().is_some_and(|f| f.allows(&hird_protocol::Capability::FileView))
        {
            return Some(Err(file_view_missing()));
        }
        if method == names::FS_READ_BYTES && !conn.session.features().is_some_and(|f| f.allows(&hird_protocol::Capability::FileBytes)) {
            return Some(Err(err(ErrorCode::CapabilityMissing, "Target cannot read binary files")));
        }
        if method == names::PROJECT_CHANGE_FOLDER && !conn.session.features().is_some_and(|f| f.allows(&hird_protocol::Capability::ProjectChangeFolder)) {
            return Some(Err(err(ErrorCode::CapabilityMissing, "This target does not support changing project folders.")));
        }
        if method == names::PROJECT_SET_DEFAULT_TIER && !conn.session.features().is_some_and(|f| f.allows(&hird_protocol::Capability::ProjectDefaultTier)) {
            return Some(Err(err(ErrorCode::CapabilityMissing, "This target's hirdd cannot keep a project's default mode; update it first.")));
        }
        if matches!(method, names::TARGET_PROJECTS_FOLDER | names::TARGET_SET_PROJECTS_FOLDER)
            && !conn.session.features().is_some_and(|f| f.allows(&hird_protocol::Capability::ProjectsFolder))
        {
            return Some(Err(err(ErrorCode::CapabilityMissing, "This target's hirdd has no projects folder; update it first.")));
        }
        if method == names::MESH_CLONE_CANCEL && !conn.session.features().is_some_and(|f| f.allows(&hird_protocol::Capability::MeshClone)) {
            return Some(Err(err(ErrorCode::CapabilityMissing, "This target's hirdd cannot clone projects for workers; update it first.")));
        }
        if method == names::PROJECT_CLONE && !conn.session.features().is_some_and(|f| f.allows(&hird_protocol::Capability::ProjectClone)) {
            return Some(Err(err(ErrorCode::CapabilityMissing, "This target's hirdd cannot clone repositories; update it first.")));
        }
        if method.starts_with("targetBrowser/")
            && !conn.session.features().is_some_and(|f| f.allows(&hird_protocol::Capability::TargetBrowser))
        {
            return Some(Err(err(ErrorCode::CapabilityMissing, "This machine's hirdd cannot reach its browsers yet; update it.")));
        }
        if method == names::TARGET_BROWSER_SUGGEST
            && !conn.session.features().is_some_and(|f| f.allows(&hird_protocol::Capability::TargetBrowserSuggest))
        {
            return Some(Err(err(ErrorCode::CapabilityMissing, "This machine's hirdd cannot suggest addresses yet; update it.")));
        }
        if matches!(method, names::WORKTREE_LIST | names::WORKTREE_CREATE)
            && !conn.session.features().is_some_and(|f| f.allows(&hird_protocol::Capability::Worktrees))
        {
            return Some(Err(err(ErrorCode::CapabilityMissing, "This machine's hirdd cannot list or create worktrees yet; update it.")));
        }
        // An older hirdd would ignore `base` and start the branch from HEAD: refused instead (P613).
        if (method == names::WORKTREE_BRANCHES || (method == names::WORKTREE_CREATE && request.params.get("base").is_some_and(|b| !b.is_null())))
            && !conn.session.features().is_some_and(|f| f.allows(&hird_protocol::Capability::WorktreeBase))
        {
            return Some(Err(err(ErrorCode::CapabilityMissing, "This machine's hirdd cannot start a worktree from another branch yet; update it.")));
        }
        if method.starts_with("schedule/")
            && !conn.session.features().is_some_and(|f| f.allows(&hird_protocol::Capability::Schedules))
        {
            return Some(Err(err(ErrorCode::CapabilityMissing, "This machine's hirdd cannot keep schedules yet; update it.")));
        }
        if method == names::REQUEST_DISMISS
            && !conn.session.features().is_some_and(|f| f.allows(&hird_protocol::Capability::RequestDismiss))
        {
            return Some(Err(err(ErrorCode::CapabilityMissing, "This target does not support dismissing questions.")));
        }
        if method == names::THREAD_WAKE_STOP
            && !conn.session.features().is_some_and(|f| f.allows(&hird_protocol::Capability::ThreadWake))
        {
            return Some(Err(err(ErrorCode::CapabilityMissing, "This target does not support scheduled wakes.")));
        }
        if method == names::THREAD_SET_MODE
            && let (Some(newer), Some(thread)) = (conn.modes_during_reconnect.as_mut(), thread.as_ref()) {
            newer.insert(thread.clone());
        }
        let control = ControlRequest::routed(info.name, &request.params).map(|kind| ControlTiming {
            kind, queued_at: Instant::now(), selected: false,
        });
        let catalog_answer = (method == names::REQUEST_RESPOND)
            .then(|| serde_json::from_value::<hird_protocol::RequestRespondParams>(request.params.clone()).ok())
            .flatten();
        let mut params = request.params;
        if let Some(fields) = params.as_object_mut() {
            // Routed requests cannot supply their own attribution. This reserved extension
            // comes from the attach socket that submitted the request.
            fields.remove("messageDevice");
            if matches!(method, names::THREAD_START | names::THREAD_FORK | names::TURN_START
                | names::TURN_STEER | names::TURN_SHELL_COMMAND | names::REQUEST_RESPOND
                | names::THREAD_PLAN_DECIDE)
                && conn.session.features().is_some_and(|f| f.allows(&hird_protocol::Capability::MessageSource))
                && let Some(device) = self.clients.get(&client).and_then(|c| c.message_device.as_ref())
            {
                fields.insert("messageDevice".into(), to_value(device));
            }
        }
        match conn.session.request_value(info.name, params) {
            Ok(id) => {
                if control.is_some() { conn.control_frames_pending += 1; }
                // A page of a thread a coalescing window holds: no joins until its position is known.
                let read = (info.name == names::THREAD_READ).then(|| thread.clone()).flatten()
                    .filter(|_| self.clients.get(&client).is_some_and(|c| c.outbox.coalesces()));
                if let Some(thread) = &read && let Some(c) = self.clients.get_mut(&client) {
                    c.outbox.read_started(&(target.clone(), thread.clone()));
                }
                // Agent messages and wake-ups can also start turns. Only window sends reopen a thread.
                let user_message = matches!(info.name, names::TURN_START | names::TURN_STEER | names::TURN_SHELL_COMMAND)
                    .then(|| thread.clone()).flatten();
                conn.pending.insert(id, Pending::Routed { client, id: rid.clone(), method: info.name, op: op.clone(), control, read, user_message });
                if let Some(op) = op {
                    let (t, m) = (target.clone(), info.name);
                    self.worker.submit(move |s| s.drafts.op_sent(&op, &t, m, thread.as_ref()).err().map(|e| CoreEvent::StoreError(e.to_string())));
                }
                if let Some(answer) = catalog_answer {
                    self.agent_calls.answer(&target, conn.generation, &answer);
                    self.catalog_proposals.answer(&target, conn.generation, answer);
                }
                self.flush(&target);
                None
            }
            Err(e) => Some(Err(err(ErrorCode::InvalidParams, e.to_string()))),
        }
    }

    /// A thread's newest page, answered from the cache when the hub holds the thread live and
    /// its cache is at the head of what the target sent (P617): the window is spared a round
    /// trip to the target and the target link carries nothing. The page and its position come
    /// from one read of the cache, so the window misses nothing that follows. False: relay it.
    fn read_from_hub_cache(&mut self, client: ClientKey, rid: &RpcId, target: &TargetId, params: &Value) -> bool {
        let Ok(p) = serde_json::from_value::<ThreadReadParams>(params.clone()) else { return false };
        if p.cursor.is_some() || p.around.is_some() || p.max_items.is_none() {
            return false; // only a first interactive page
        }
        let key = (target.clone(), p.thread_id.clone());
        let Some(committed) = self.committed.get(&key).copied() else { return false };
        let current = self.whole.contains(&key) && self.applied.get(&key) == Some(&committed) && !self.batch.contains_key(&key)
            && !self.retention.contains(&key)
            && self.targets.get(target).and_then(|t| t.conn.as_ref()).is_some_and(|c| c.ready)
            && self.targets.get(target).and_then(|t| t.conn.as_ref()).and_then(|c| c.subs.get(&p.thread_id))
                .is_some_and(|sub| sub.ready && matches!(sub.phase, Phase::Live) && sub.epoch == Some(committed.epoch));
        if !current {
            return false;
        }
        if let Some(c) = self.clients.get_mut(&client).filter(|c| c.outbox.coalesces()) {
            c.outbox.read_started(&key);
        }
        let (id, params) = (rid.clone(), params.clone());
        self.worker.submit(move |s| {
            let outcome = read_from_cache(&mut s.cache, &key.0, &p);
            // Attachment presence is the target's to say: a page that has any goes there.
            let outcome = match outcome {
                Ok(v) if v.to_string().contains("\"uploadId\"") => None,
                Err(_) => None,
                ok => Some(ok),
            };
            Some(CoreEvent::CacheRead { client, id, key, params, outcome })
        });
        true
    }

    fn cache_read_done(&mut self, client: ClientKey, id: RpcId, key: Key, params: Value, outcome: Option<Result<Value, String>>) {
        let position = outcome.as_ref().and_then(|o| o.as_ref().ok())
            .and_then(|r| serde_json::from_value::<JournalPosition>(r["position"].clone()).ok());
        if let Some(c) = self.clients.get_mut(&client).filter(|c| c.outbox.coalesces()) {
            c.outbox.read_finished(&key, position);
        }
        match outcome {
            Some(outcome) => self.reply(client, id, outcome.map_err(|e| err(ErrorCode::InternalError, e))),
            None => {
                self.relay_reads = true;
                let routed = RoutedRequest { target: key.0, method: names::THREAD_READ.to_owned(), params };
                if let Some(outcome) = self.on_routed(client, &id, routed) {
                    self.reply(client, id, outcome);
                }
                self.relay_reads = false;
            }
        }
    }

    /// While a target is offline, the index, providers, projects, and cached transcripts are served from
    /// the cache. `None`: not answerable from the cache.
    fn answer_offline(&self, client: ClientKey, rid: &RpcId, target: &TargetId, method: &str, params: Value) -> Option<Option<Result<Value, ErrorObject>>> {
        let target = target.clone();
        let id = rid.clone();
        let reply = move |outcome: Result<Value, String>| Some(CoreEvent::Reply { client, id, outcome: outcome.map_err(|e| err(ErrorCode::InternalError, e)) });
        match method {
            names::PROVIDER_LIST => {
                self.worker.submit(move |s| reply(s.cache.providers(&target).map(|providers| json!({ "providers": providers })).map_err(|e| e.to_string())));
            }
            // The projects, so an offline target's threads keep their project names (they
            // would otherwise fall back to their folders).
            names::PROJECT_LIST => {
                self.worker.submit(move |s| reply(s.cache.projects(&target).map(|projects| json!({ "projects": projects })).map_err(|e| e.to_string())));
            }
            names::THREAD_SYNC => {
                self.worker.submit(move |s| {
                    reply((|| {
                        let token = s.cache.sync_token(&target)?.unwrap_or_default();
                        let current = !token.as_str().is_empty() && params.get("token").and_then(Value::as_str) == Some(token.as_str());
                        let changed = if current { vec![] } else { s.cache.threads(&target)? };
                        Ok(to_value(&ThreadSyncResult { changed, removed: vec![], token, more: false, full: !current, stale_instances: vec![] }))
                    })().map_err(|e: crate::cache::CacheError| e.to_string()))
                });
            }
            names::THREAD_READ => {
                let Ok(p) = serde_json::from_value::<ThreadReadParams>(params) else { return None };
                self.worker.submit(move |s| reply(read_from_cache(&mut s.cache, &target, &p)));
            }
            _ => return None,
        }
        Some(None)
    }

    // ── The mesh relay ───────────────────────────────────────────────────────────────────

    fn on_peer_request(&mut self, source: &TargetId, peer_id: RpcId, request: PeerRequest) {
        let generation = self.targets.get(source).and_then(|t| t.conn.as_ref()).map_or(0, |c| c.generation);
        if self.transfer_quiesced() {
            // The relay is being copied to the new hub: nothing more is written to it here.
            // The daemon keeps the message in its outbox and sends it to the new hub.
            let method = match &request {
                PeerRequest::AgentCall(_) => Some(names::AGENT_CALL),
                PeerRequest::CatalogSkillChange(_) => Some(names::CATALOG_SKILL_CHANGE),
                PeerRequest::MeshSettleThread(_) => Some(names::MESH_SETTLE_THREAD),
                PeerRequest::MeshRelay(_) => Some(names::MESH_RELAY),
                PeerRequest::MeshDeliveryReceipt(_) => Some(names::MESH_DELIVERY_RECEIPT),
                _ => None,
            };
            if let Some(method) = method {
                let e = hub_err(hird_protocol::attach::hub_transfer::codes::MOVING, "The hub is moving to another machine; send this again once it is there.");
                self.respond_peer(source, generation, peer_id, method, Err(e));
                return;
            }
        }
        match request {
            PeerRequest::MeshRelay(params) => {
                let message = params.message;
                if message.from.target().as_ref() != Some(source) {
                    let e = err(ErrorCode::PolicyDenied, "the sender's address does not belong to this target");
                    self.respond_peer(source, generation, peer_id, names::MESH_RELAY, Err(e));
                    return;
                }
                let dest = message.to.target().filter(|d| self.targets.contains_key(d));
                let online = dest.as_ref().is_some_and(|d| self.targets.get(d).is_some_and(|t| t.conn.as_ref().is_some_and(|c| c.ready)));
                let failure = message.to.target().zip(message.to.thread()).filter(|key| self.retention.deleting(key))
                    .map(|_| crate::relay::receipt(ReceiptStatus::Failed, Some(ReceiptReason::RecipientDeleting),
                        Some("The recipient is reserved for Delete.".into())));
                let source = source.clone();
                self.worker.submit(move |s| {
                    let accepted = s.relay.accept_with_failure(&source, dest.as_ref(), &message, online, failure).map_err(|e| e.to_string());
                    let in_flight = s.relay.in_flight().unwrap_or(0);
                    Some(CoreEvent::RelayAccepted { source, generation, peer_id, message, accepted, in_flight })
                });
            }
            PeerRequest::MeshDeliveryReceipt(params) => {
                if !matches!(params.receipt.status, ReceiptStatus::Delivered | ReceiptStatus::Failed | ReceiptStatus::OutcomeUnknown) {
                    let e = err(ErrorCode::InvalidParams, "a final delivery receipt is required");
                    self.respond_peer(source, generation, peer_id, names::MESH_DELIVERY_RECEIPT, Err(e));
                    return;
                }
                let dest = source.clone();
                self.worker.submit(move |s| {
                    let outcome = s.relay.record_outcome(&dest, &params.message_id, &params.receipt).map_err(|e| e.to_string());
                    let in_flight = s.relay.in_flight().unwrap_or(0);
                    Some(CoreEvent::DeliveryReceipt { dest, generation, peer_id, outcome, params, in_flight })
                });
            }
            PeerRequest::MeshQuery(params) => self.route_query(source, generation, peer_id, &params),
            PeerRequest::MeshUsage(params) => self.route_usage(source, generation, peer_id, &params),
            PeerRequest::CatalogSkills(params) => {
                let source = source.clone();
                self.worker.submit(move |s| {
                    let outcome = s.drafts.catalog(&params).map(|r| to_value(&r))
                        .map_err(|e| err(ErrorCode::InvalidParams, e));
                    Some(CoreEvent::CatalogTarget { source, generation, id: peer_id, changed: false, outcome })
                });
            }
            PeerRequest::UserTimeZone(_) => self.respond_peer(source, generation, peer_id, names::USER_TIME_ZONE,
                Ok(to_value(&hird_protocol::UserTimeZoneResult { time_zone: self.settings.hub.effective_time_zone() }))),
            PeerRequest::AgentCallPolicy(_) => self.respond_peer(source, generation, peer_id, names::AGENT_CALL_POLICY,
                Ok(to_value(&hird_protocol::AgentCallPolicyResult { policy: self.settings.hub.agent_call_policy }))),
            PeerRequest::AgentCall(params) => self.agent_call_request(source, generation, peer_id, params),
            PeerRequest::AgentCallStatus(params) => self.agent_call_status_request(source, generation, peer_id, params),
            PeerRequest::MeshSettleThread(params) => {
                let key = (source.clone(), params.thread_id.clone());
                if self.retention.contains(&key) {
                    self.respond_peer(source, generation, peer_id, names::MESH_SETTLE_THREAD,
                        Err(hub_err("family_reserved", "This thread is reserved for a family action.")));
                    return;
                }
                let unseen = !self.clients.values().any(|c| c.hello == Hello::Attached && c.showing.contains(&key));
                let source = source.clone();
                self.worker.submit(move |s| {
                    let outcome = s.drafts.mesh_settle(&source, &params.thread_id, &params.op_id, unseen)
                        .map_err(|e| err(ErrorCode::InternalError, e.to_string()));
                    Some(CoreEvent::MeshSettled { source, generation, id: peer_id, outcome })
                });
            }
            PeerRequest::CatalogSkillChange(params) => self.catalog_change(source, generation, peer_id, params),
            PeerRequest::ThemeCall(params) => self.route_theme(source, generation, peer_id, params),
            PeerRequest::BrowserCall(params) => self.route_browser(source, generation, peer_id, params),
            PeerRequest::ProjectIconResolve(p) => self.icon_resolve(source, generation, peer_id, p),
            PeerRequest::ProjectIconRead(p) => self.icon_read(source, generation, peer_id, p),
            PeerRequest::Other { .. } => {} // the session already answered method_not_found
        }
    }

    fn respond_peer(&mut self, target: &TargetId, generation: u64, peer_id: RpcId, method: &str, outcome: Result<Value, ErrorObject>) {
        let Some(conn) = self.targets.get_mut(target).and_then(|t| t.conn.as_mut()).filter(|c| c.generation == generation) else { return };
        if let Err(e) = conn.session.respond(peer_id, method, outcome) {
            log(format!("{target}: cannot answer {method}: {e}"));
        }
        self.flush(target);
    }

    fn on_relay_accepted(&mut self, source: &TargetId, generation: u64, peer_id: RpcId, message: MeshMessage, accepted: Result<Accepted, String>) {
        match accepted {
            Err(e) => {
                // Not stored: do not acknowledge. The source retries until it is.
                self.respond_peer(source, generation, peer_id, names::MESH_RELAY, Err(err(ErrorCode::InternalError, e)));
            }
            Ok(accepted) => {
                let result = to_value(&hird_protocol::MeshReceiptResult { receipt: accepted.receipt });
                self.respond_peer(source, generation, peer_id, names::MESH_RELAY, Ok(result));
                if accepted.fresh
                    && let Some(dest) = message.to.target()
                {
                    self.deliver(&dest, message);
                }
            }
        }
    }

    fn deliver(&mut self, dest: &TargetId, message: MeshMessage) {
        if self.retention.verify_admission().is_err() { return; }
        if message.to.thread().is_some_and(|thread| self.retention.contains(&(dest.clone(), thread))) {
            return; // Leave already accepted work in the durable relay until release.
        }
        let Some(conn) = self.targets.get_mut(dest).and_then(Target::ready_conn) else { return };
        if !conn.delivering.insert(message.id.clone()) {
            return; // already on its way on this connection
        }
        let message_id = message.id.clone();
        if !self.send::<MeshDeliver>(dest, &MeshDeliverParams { message }, Pending::Deliver { message_id: message_id.clone() })
            && let Some(conn) = self.targets.get_mut(dest).and_then(|t| t.conn.as_mut())
        {
            conn.delivering.remove(&message_id);
        }
        self.flush(dest);
    }

    fn on_delivered(&mut self, dest: &TargetId, message_id: MessageId, outcome: Result<Value, ErrorObject>) {
        if let Some(conn) = self.targets.get_mut(dest).and_then(|t| t.conn.as_mut()) {
            conn.delivering.remove(&message_id);
        }
        let receipt = match outcome {
            Ok(wire) => match self.decode_typed::<MeshDeliver>(dest, wire) {
                Ok(result) => result.receipt,
                Err(_) => return, // undecodable: stays queued, retried on reconnect
            },
            Err(e) => {
                let permanent = matches!(
                    e.code,
                    ErrorCode::ThreadNotFound | ErrorCode::InvalidParams | ErrorCode::MethodNotFound | ErrorCode::PolicyDenied
                );
                if !permanent {
                    return; // stays queued; delivered again when the destination reconnects
                }
                let reason = match e.code {
                    ErrorCode::ThreadNotFound => ReceiptReason::UnknownAddress,
                    ErrorCode::PolicyDenied => ReceiptReason::PolicyDenied,
                    _ => ReceiptReason::RemoteDisallowed,
                };
                receipt(ReceiptStatus::Failed, Some(reason), Some(e.message))
            }
        };
        self.worker.submit(move |s| {
            let source = match s.relay.finish(&message_id, &receipt) {
                Ok(source) => source,
                Err(e) => return Some(CoreEvent::StoreError(e.to_string())),
            };
            let in_flight = s.relay.in_flight().unwrap_or(0);
            match source {
                Some(source) => Some(CoreEvent::Receipts { receipts: vec![(source, message_id, receipt)], in_flight }),
                None => Some(CoreEvent::InFlight(in_flight)),
            }
        });
    }

    fn send_receipt(&mut self, source: &TargetId, message_id: MessageId, receipt: Receipt) {
        let params = MeshReceiptParams { message_id: message_id.clone(), receipt: receipt.clone() };
        self.send::<MeshReceipt>(source, &params, Pending::Receipt { message_id, receipt });
        self.flush(source);
    }

    fn route_query(&mut self, source: &TargetId, generation: u64, peer_id: RpcId, params: &MeshQueryParams) {
        // The caller is stamped by its own hirdd: it must be a thread of the connection's target.
        if params.caller.target().as_ref() != Some(source) {
            let e = err(ErrorCode::PolicyDenied, "the calling thread does not belong to this target");
            self.respond_peer(source, generation, peer_id, names::MESH_QUERY, Err(e));
            return;
        }
        if let hird_protocol::MeshQuery::ConnectionDiagnostics(query) = &params.query {
            self.diagnostic_query(source, generation, peer_id, query);
            return;
        }
        if let hird_protocol::MeshQuery::SearchText(q) = &params.query {
            let reply = text_search::Reply::Mesh(params.caller.clone(), generation, peer_id);
            self.search_text(q.into(), reply);
            return;
        }
        // Questions about the whole fleet are answered here, from the hub's own index.
        if matches!(params.query,
            hird_protocol::MeshQuery::FindThreads(_) | hird_protocol::MeshQuery::ListTargets(_) | hird_protocol::MeshQuery::ProjectThreads(_))
        {
            self.mesh_index_query(source, generation, peer_id, params.caller.clone(), params.query.clone());
            return;
        }
        if let hird_protocol::MeshQuery::DashboardList(q) = &params.query {
            let reply = self.dashboard_list_query(q);
            self.respond_peer(source, generation, peer_id, names::MESH_QUERY, Ok(reply));
            return;
        }
        let dest = params.target.clone();
        if !self.targets.contains_key(&dest) {
            self.respond_peer(source, generation, peer_id, names::MESH_QUERY, Err(err(ErrorCode::TargetUnknown, format!("no target {dest}"))));
            return;
        }
        // Cloning a project for a worker (cross-machine-projects): only to a destination that
        // can, and a chunk of the bundle only up to its bound.
        if let Some(e) = self.clone_query_refused(&dest, &params.query).or_else(|| self.dashboard_query_refused(&dest, &params.query)) {
            self.respond_peer(source, generation, peer_id, names::MESH_QUERY, Err(e));
            return;
        }
        let deadline = matches!(params.query,
            hird_protocol::MeshQuery::ListThreads(_) | hird_protocol::MeshQuery::ReadThread(_)
                | hird_protocol::MeshQuery::ListModels(_) | hird_protocol::MeshQuery::ThreadStates(_)
                // Each is idempotent by its operation id: the caller asks again later.
                | hird_protocol::MeshQuery::CloneCheck(_) | hird_protocol::MeshQuery::CloneStart(_)
                | hird_protocol::MeshQuery::CloneChunk(_) | hird_protocol::MeshQuery::CloneStatus(_)
                // Read-only. `dashboardUpdate` and `dashboardRequestAccess` change state: no
                // deadline, so an uncertain outcome is never asked again by the hub.
                | hird_protocol::MeshQuery::DashboardGet(_))
            .then(|| Instant::now() + MESH_QUERY_TIMEOUT);
        let pending = Pending::MeshQuery { source: source.clone(), generation, peer_id: peer_id.clone(), deadline };
        if !self.send::<MeshQuery>(&dest, params, pending) {
            let e = self.not_connected(&dest);
            self.respond_peer(source, generation, peer_id, names::MESH_QUERY, Err(e));
            return;
        }
        self.flush(&dest);
    }

    /// Why a clone query to `dest` is refused here, if it is: the destination does not announce
    /// `meshClone`, or a `cloneChunk` carries more than [`hird_protocol::CLONE_CHUNK_MAX`] bytes.
    fn clone_query_refused(&self, dest: &TargetId, query: &hird_protocol::MeshQuery) -> Option<ErrorObject> {
        use hird_protocol::MeshQuery as Q;
        if !matches!(query, Q::CloneCheck(_) | Q::CloneStart(_) | Q::CloneChunk(_) | Q::CloneStatus(_)) {
            return None;
        }
        if let Q::CloneChunk(c) = query
            && c.data.len() > hird_protocol::CLONE_CHUNK_MAX.div_ceil(3) * 4
        {
            return Some(err(ErrorCode::InvalidParams, format!("a bundle chunk carries at most {} bytes", hird_protocol::CLONE_CHUNK_MAX)));
        }
        let conn = self.targets.get(dest).and_then(|t| t.conn.as_ref())?;
        if conn.session.features().is_some_and(|f| f.allows(&hird_protocol::Capability::MeshClone)) {
            return None;
        }
        let name = self.targets.get(dest).map_or(dest.as_str(), |t| t.def.name.as_str());
        Some(err(ErrorCode::CapabilityMissing, format!("{name}'s hirdd cannot clone a project for a worker; update it first.")))
    }

    fn mesh_no_answer(&self, dest: &TargetId) -> ErrorObject {
        let name = self.targets.get(dest).map_or(dest.as_str(), |t| t.def.name.as_str());
        err(ErrorCode::Unknown("target_timeout".into()), format!("{name} did not answer."))
    }

    fn expire_mesh_queries(&mut self, now: Instant) {
        let mut expired = Vec::new();
        for (target, conn) in self.targets.iter_mut().filter_map(|(t, state)| Some((t, state.conn.as_mut()?))) {
            let ids: Vec<_> = conn.pending.iter().filter_map(|(id, request)| match request {
                Pending::MeshQuery { deadline: Some(deadline), .. } | Pending::Lookup { deadline: Some(deadline), .. }
                    if *deadline <= now => Some(id.clone()),
                _ => None,
            }).collect();
            for id in ids {
                conn.session.abandon_request(&id);
                if let Some(request) = conn.pending.remove(&id) {
                    expired.push((target.clone(), request));
                }
            }
        }
        for (target, request) in expired {
            match request {
                Pending::Lookup { lookup, .. } => self.lookup_answered(lookup, &target, None),
                Pending::MeshQuery { source, generation, peer_id, .. } => {
                    self.respond_peer(&source, generation, peer_id, names::MESH_QUERY, Err(self.mesh_no_answer(&target)));
                }
                _ => {}
            }
        }
    }

    /// `mesh/usage`: a target's spending against a root on another target, forwarded to the
    /// root's target, whose answer (exhausted or not) goes back to the reporter. Counts are
    /// cumulative, so a report that fails is simply sent again later by the reporter.
    fn route_usage(&mut self, source: &TargetId, generation: u64, peer_id: RpcId, params: &MeshUsageParams) {
        if &params.source != source {
            let e = err(ErrorCode::PolicyDenied, "the reporting target does not match the connection");
            self.respond_peer(source, generation, peer_id, names::MESH_USAGE, Err(e));
            return;
        }
        let Some(dest) = params.root.target().filter(|d| self.targets.contains_key(d)) else {
            let e = err(ErrorCode::TargetUnknown, format!("the root {} is on no known target", params.root));
            self.respond_peer(source, generation, peer_id, names::MESH_USAGE, Err(e));
            return;
        };
        if &dest == source {
            let e = err(ErrorCode::InvalidParams, "the root is on the reporting target itself; it counts its own usage");
            self.respond_peer(source, generation, peer_id, names::MESH_USAGE, Err(e));
            return;
        }
        let pending = Pending::PeerForward { source: source.clone(), generation, peer_id: peer_id.clone(), method: names::MESH_USAGE };
        if !self.send::<MeshUsage>(&dest, params, pending) {
            let e = self.not_connected(&dest);
            self.respond_peer(source, generation, peer_id, names::MESH_USAGE, Err(e));
            return;
        }
        self.flush(&dest);
    }

    /// Messages that have waited undelivered past the limit: a passive notice to each sender,
    /// once. It is a `notice` message (it never starts a turn), carried by the relay like any
    /// other, so it reaches a sender whose target is offline when it comes back.
    fn notice_undelivered(&mut self) {
        let limit = self.cfg.undelivered_notice;
        let ready: Vec<TargetId> = self.targets.iter().filter(|(_, t)| t.conn.as_ref().is_some_and(|c| c.ready)).map(|(id, _)| id.clone()).collect();
        self.worker.submit(move |s| {
            let overdue = match s.relay.overdue(limit) {
                Ok(o) => o,
                Err(e) => return Some(CoreEvent::StoreError(e.to_string())),
            };
            let mut deliver: Vec<(TargetId, MeshMessage)> = Vec::new();
            for (source, message) in overdue {
                let notice = crate::relay::undelivered_notice(&message, limit);
                let online = ready.contains(&source);
                match s.relay.accept(&crate::relay::system_source(), Some(&source), &notice, online) {
                    Ok(a) if a.fresh && online => deliver.push((source, notice)),
                    Ok(_) => {}
                    Err(e) => return Some(CoreEvent::StoreError(e.to_string())),
                }
                let _ = s.relay.mark_noticed(&message.id);
            }
            let in_flight = s.relay.in_flight().unwrap_or(0);
            Some(CoreEvent::Notices { deliveries: deliver, in_flight })
        });
    }

    /// An agent's `findThreads`, `listTargets` or `projectThreads`: read the cached index off
    /// the core thread.
    fn mesh_index_query(&mut self, source: &TargetId, generation: u64, peer_id: RpcId, caller: hird_protocol::Address, query: hird_protocol::MeshQuery) {
        let targets: Vec<(TargetId, Option<TargetName>, bool)> = self
            .settings
            .targets
            .iter()
            .map(|d| (d.id.clone(), Some(d.name.clone()), self.targets.get(&d.id).is_some_and(|t| t.conn.as_ref().is_some_and(|c| c.ready))))
            .collect();
        let source = source.clone();
        // A search uses the in-memory index and loads only the page's summaries; a target listing
        // aggregates state counts in SQLite without decoding summaries; a project listing decodes
        // only that project's rows.
        let now = Instant::now();
        let find_req = match &query {
            hird_protocol::MeshQuery::FindThreads(q) => {
                let params = crate::mesh::find_params(q);
                let cursor_rows = params.cursor.as_ref().map(|_| self.finder.cursor_rows(&params, now));
                Some((params, cursor_rows))
            }
            _ => None,
        };
        self.worker.submit(move |s| {
            let mut labels = Vec::new();
            let mut unanswered = Vec::new();
            let mut states = Vec::new();
            let mut search_targets = Vec::new();
            // Every target's registrations, for anything about a project (cross-machine-projects).
            let wants_projects = match &query {
                hird_protocol::MeshQuery::FindThreads(q) => q.project.is_some(),
                hird_protocol::MeshQuery::ListTargets(q) => q.project.is_some(),
                hird_protocol::MeshQuery::ProjectThreads(_) => true,
                _ => false,
            };
            let mut fleet = Vec::new();
            for (t, name, reachable) in &targets {
                if wants_projects {
                    fleet.push(crate::mesh::TargetProjects {
                        target: t.clone(),
                        name: name.clone().unwrap_or_else(|| TargetName::new(t.as_str())),
                        reachable: *reachable,
                        projects: s.cache.projects(t).unwrap_or_default(),
                    });
                }
                if matches!(&query, hird_protocol::MeshQuery::FindThreads(q) if q.only_target.as_ref().is_some_and(|only| only != t)) {
                    continue;
                }
                match &query {
                    hird_protocol::MeshQuery::FindThreads(_) => {
                        if !reachable {
                            unanswered.push(t.clone());
                        }
                        search_targets.push(t.clone());
                    }
                    hird_protocol::MeshQuery::ListTargets(_) => match s.cache.thread_state_counts(t) {
                        Ok(counts) => {
                            for (st, n) in counts {
                                for _ in 0..n {
                                    states.push((t.clone(), st.clone()));
                                }
                            }
                        }
                        Err(e) => {
                            return Some(CoreEvent::MeshIndexError { source, generation, peer_id, detail: e.to_string() });
                        }
                    },
                    _ => {}
                }
                let providers = s.cache.providers(t).unwrap_or_default();
                labels.push((t.clone(), crate::mesh::TargetLabels { name: name.clone(), reachable: *reachable, providers }));
            }
            let label = |t: &TargetId| labels.iter().find(|(id, _)| id == t).map(|(_, l): &(TargetId, crate::mesh::TargetLabels)| l.clone());
            match &query {
                hird_protocol::MeshQuery::ListTargets(q) => {
                    let named: Vec<(TargetId, TargetName, bool)> =
                        labels.iter().map(|(id, l)| (id.clone(), l.name.clone().unwrap_or_else(|| TargetName::new(id.as_str())), l.reachable)).collect();
                    let mut reply = crate::mesh::targets_reply(&named, &states);
                    reply.projects = q.project.as_ref().map(|sel| crate::mesh::project_groups(&fleet, sel));
                    let outcome = Ok(to_value(&hird_protocol::MeshQueryResult::ListTargets(reply)));
                    return Some(CoreEvent::MeshIndexAnswer { source, generation, peer_id, outcome });
                }
                hird_protocol::MeshQuery::ProjectThreads(q) => {
                    let groups = crate::mesh::project_groups(&fleet, &q.project);
                    if groups.len() > 1 {
                        let names: Vec<String> = groups
                            .iter()
                            .take(10)
                            .map(|g| format!("{} ({})", g.name, g.checkouts.iter().map(|c| c.target_name.as_str()).collect::<Vec<_>>().join(", ")))
                            .collect();
                        let e = err(ErrorCode::InvalidParams, format!("Several projects have that name: {}.", names.join("; ")));
                        return Some(CoreEvent::MeshIndexAnswer { source, generation, peer_id, outcome: Err(e) });
                    }
                    let mut threads = Vec::new();
                    if q.filter.cursor.as_deref().is_none_or(str::is_empty) {
                        for c in groups.first().map(|g| g.checkouts.as_slice()).unwrap_or_default() {
                            match s.cache.threads_of_project(&c.target, &c.project_id) {
                                Ok(rows) => threads.extend(rows.into_iter().map(|r| (c.target.clone(), r))),
                                Err(e) => return Some(CoreEvent::MeshIndexError { source, generation, peer_id, detail: e.to_string() }),
                            }
                        }
                    }
                    let cache = &s.cache;
                    let current = |t: &TargetId, th: &ThreadId| cache.thread_summary(t, th).ok().flatten();
                    let outcome = crate::mesh::project_threads_page(
                        &mut s.project_listings, &caller, q, groups.first(), move || threads, &current, &label, chrono::Utc::now(), Instant::now(),
                    )
                        .map(|reply| to_value(&hird_protocol::MeshQueryResult::ProjectThreads(reply)))
                        .map_err(|e| err(ErrorCode::InvalidParams, e.to_string()));
                    return Some(CoreEvent::MeshIndexAnswer { source, generation, peer_id, outcome });
                }
                _ => {}
            }
            // `find_thread`'s `project`: only the threads of that project's registrations.
            let only = match &query {
                hird_protocol::MeshQuery::FindThreads(q) => q.project.as_deref().map(|name| {
                    let mut only = HashSet::new();
                    for (t, project) in crate::mesh::registrations_named(&fleet, name) {
                        for th in s.cache.thread_ids_of_project(&t, &project).unwrap_or_default() {
                            only.insert((t.clone(), th));
                        }
                    }
                    only
                }),
                _ => None,
            };
            let (hits, ambiguous, summaries) = if let Some((params, cursor_rows)) = find_req {
                match s.cache.search_threads(&search_targets, &params, cursor_rows.as_deref(), only.as_ref()) {
                    Ok(res) => res,
                    Err(e) => {
                        log(format!("cannot search the mesh index: {e}"));
                        unanswered.extend(search_targets);
                        (Vec::new(), false, HashMap::new())
                    }
                }
            } else {
                (Vec::new(), false, HashMap::new())
            };
            Some(CoreEvent::MeshIndexReady { source, generation, peer_id, query, hits, ambiguous, summaries, states, labels, unanswered })
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn on_mesh_index(
        &mut self,
        source: &TargetId,
        generation: u64,
        peer_id: RpcId,
        query: &hird_protocol::MeshQuery,
        hits: Vec<crate::find::RankedHit>,
        ambiguous: bool,
        summaries: &HashMap<(TargetId, ThreadId), hird_protocol::ThreadSummary>,
        states: &[(TargetId, ThreadState)],
        labels: &[(TargetId, crate::mesh::TargetLabels)],
        mut unanswered: Vec<TargetId>,
    ) {
        if let hird_protocol::MeshQuery::FindThreads(q) = query {
            let params = crate::mesh::find_params(q);
            // A `project` filter is answered from the cached index only: a live lookup by id
            // cannot tell the project of a thread the index does not hold.
            if params.cursor.is_none()
                && q.project.is_none()
                && crate::find::looks_like_exact_id(&params.query)
                && hits.is_empty()
            {
                let targets = self.lookup_targets(params.target.as_ref());
                // The live search can cover a target whose cache failed, but cannot cover
                // disconnected targets. Label those alongside any later timeouts.
                unanswered = labels.iter().filter(|(id, _)| !targets.contains(id)).map(|(id, _)| id.clone()).collect();
                if !targets.is_empty() {
                    let answer = LookupFor::Mesh { source: source.clone(), generation, peer_id, query: Box::new(query.clone()), labels: labels.to_vec(), unanswered };
                    self.start_lookup(params.query.trim(), &targets, answer);
                    return;
                }
            }
        }
        let outcome = match query {
            hird_protocol::MeshQuery::FindThreads(q) => self
                .finder
                .page_preranked(hits, ambiguous, summaries, &crate::mesh::find_params(q), Instant::now(), unanswered)
                .map(|page| {
                    let label = |t: &TargetId| labels.iter().find(|(id, _)| id == t).map(|(_, l)| l.clone());
                    to_value(&hird_protocol::MeshQueryResult::FindThreads(crate::mesh::find_reply(&page, &label)))
                })
                .map_err(|e| err(ErrorCode::InvalidParams, e.to_string())),
            _ => {
                let targets: Vec<(TargetId, TargetName, bool)> =
                    labels.iter().map(|(id, l)| (id.clone(), l.name.clone().unwrap_or_else(|| TargetName::new(id.as_str())), l.reachable)).collect();
                Ok(to_value(&hird_protocol::MeshQueryResult::ListTargets(crate::mesh::targets_reply(&targets, states))))
            }
        };
        self.respond_peer(source, generation, peer_id, names::MESH_QUERY, outcome);
    }

    /// `hub/threads/find`: the cached index of every target, searched and paged.
    fn find_threads(&mut self, client: ClientKey, id: &RpcId, params: FindParams) {
        let id = id.clone();
        let targets: Vec<TargetId> = self.targets.keys().cloned().collect();
        let cursor_rows = params.cursor.as_ref().map(|_| self.finder.cursor_rows(&params, Instant::now()));
        self.worker.submit(move |s| {
            match s.cache.search_threads(&targets, &params, cursor_rows.as_deref(), None) {
                Ok((hits, ambiguous, summaries)) => Some(CoreEvent::FindReady { client, id, params, hits, ambiguous, summaries }),
                Err(e) => Some(CoreEvent::Reply { client, id, outcome: Err(err(ErrorCode::InternalError, e.to_string())) }),
            }
        });
    }

    fn on_find_ready(
        &mut self,
        client: ClientKey,
        id: RpcId,
        params: &FindParams,
        hits: Vec<crate::find::RankedHit>,
        ambiguous: bool,
        summaries: &HashMap<(TargetId, ThreadId), hird_protocol::ThreadSummary>,
    ) {
        let outcome = self.finder.page_preranked(hits, ambiguous, summaries, params, Instant::now(), Vec::new());
        // An exact-looking id no index has: ask the targets (and their harnesses) directly.
        if let Ok(page) = &outcome
            && page.results.is_empty()
            && params.cursor.is_none()
            && crate::find::looks_like_exact_id(&params.query)
        {
            let targets = self.lookup_targets(params.target.as_ref());
            if !targets.is_empty() {
                let query = params.query.trim().to_owned();
                self.start_lookup(&query, &targets, LookupFor::Find { client, id, params: params.clone() });
                return;
            }
        }
        self.reply(client, id, outcome.map(|r| to_value(&r)).map_err(|e| err(ErrorCode::InvalidParams, e.to_string())));
    }

    /// The connected targets a lookup goes to (one, or all).
    fn lookup_targets(&self, only: Option<&TargetId>) -> Vec<TargetId> {
        self.targets
            .iter()
            .filter(|(id, t)| only.is_none_or(|o| o == *id) && t.conn.as_ref().is_some_and(|c| c.ready))
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// Sends `thread/lookup` to each target; `answer` is given what they found.
    fn start_lookup(&mut self, id: &str, targets: &[TargetId], answer: LookupFor) {
        self.next_lookup += 1;
        let lookup = self.next_lookup;
        let params = hird_protocol::ThreadLookupParams { id: id.to_owned(), instance: None };
        let deadline = matches!(answer, LookupFor::Mesh { .. }).then(|| Instant::now() + MESH_QUERY_TIMEOUT);
        let mut state = Lookup { waiting: 0, found: Vec::new(), unreachable: Vec::new(), answer };
        for t in targets {
            if self.send::<ThreadLookup>(t, &params, Pending::Lookup { lookup, deadline }) {
                state.waiting += 1;
                self.flush(t);
            } else {
                state.unreachable.push(t.clone());
            }
        }
        self.lookups.insert(lookup, state);
        if self.lookups.get(&lookup).is_some_and(|l| l.waiting == 0) {
            self.finish_lookup(lookup);
        }
    }

    /// One target answered a lookup (`None`: it could not).
    fn lookup_answered(&mut self, lookup: u64, target: &TargetId, found: Option<Vec<hird_protocol::ThreadSummary>>) {
        let Some(state) = self.lookups.get_mut(&lookup) else { return };
        state.waiting = state.waiting.saturating_sub(1);
        match found {
            Some(threads) => state.found.extend(threads.into_iter().map(|t| (target.clone(), t))),
            None => state.unreachable.push(target.clone()),
        }
        if state.waiting == 0 {
            self.finish_lookup(lookup);
        }
    }

    fn finish_lookup(&mut self, lookup: u64) {
        let Some(state) = self.lookups.remove(&lookup) else { return };
        // What was brought into a target's index reaches the cache through its `thread/updated`.
        match state.answer {
            LookupFor::Window { client, id } => {
                let threads = state.found.into_iter().map(|(target, thread)| LookupHit { target, thread }).collect();
                self.reply(client, id, Ok(to_value(&LookupResult { threads, unreachable: state.unreachable })));
            }
            LookupFor::Find { client, id, params } => {
                let outcome = self
                    .finder
                    .page(&state.found, &params, Instant::now())
                    .map(|r| to_value(&r))
                    .map_err(|e| err(ErrorCode::InvalidParams, e.to_string()));
                self.reply(client, id, outcome);
            }
            LookupFor::Mesh { source, generation, peer_id, query, labels, mut unanswered } => {
                unanswered.extend(state.unreachable);
                let hird_protocol::MeshQuery::FindThreads(q) = query.as_ref() else { return };
                let outcome = self
                    .finder
                    .page_with_unanswered(&state.found, &crate::mesh::find_params(q), Instant::now(), unanswered)
                    .map(|page| {
                        let label = |t: &TargetId| labels.iter().find(|(id, _)| id == t).map(|(_, l)| l.clone());
                        to_value(&hird_protocol::MeshQueryResult::FindThreads(crate::mesh::find_reply(&page, &label)))
                    })
                    .map_err(|e| err(ErrorCode::InvalidParams, e.to_string()));
                self.respond_peer(&source, generation, peer_id, names::MESH_QUERY, outcome);
            }
        }
    }

    /// Keeps a target's discovery caps in the cache.
    fn store_discovery(&mut self, id: &TargetId, caps: hird_protocol::DiscoveryCaps) {
        let target = id.clone();
        self.worker.submit(move |s| match s.cache.put_discovery(&target, &caps) {
            Ok(()) => Some(CoreEvent::Broadcast(Message::notification(ext::names::DISCOVERY_CHANGED, json!({ "target": target })))),
            Err(e) => Some(CoreEvent::StoreError(e.to_string())),
        });
    }

    /// Watch the journal of every blocked thread, including while its window is closed.
    fn note_state(&mut self, target: &TargetId, summary: &hird_protocol::ThreadSummary) {
        let key = (target.clone(), summary.id.clone());
        if let Some(legacy) = self.targets.get_mut(target).and_then(|target| target.conn.as_mut()).and_then(|conn| conn.legacy_retention.as_mut()) {
            legacy.threads.insert(summary.id.clone(), summary.into());
        }
        self.browser_lineage(key.clone(), summary.spawned_by.as_ref());
        let before = self.thread_states.insert(key.clone(), summary.state.clone());
        self.finish_noted(&key);
        if before.as_ref().is_some_and(turn_going) && !turn_going(&summary.state) {
            self.turn_ended(key.clone());
        }
        if self.cfg.notifier.is_none() { return; }
        if summary.state == ThreadState::NeedsAttention {
            let target_name = self.targets.get(target).map_or(target.as_str(), |t| t.def.name.as_str());
            self.notifications.labels.insert(key.clone(), format!("{} on {target_name}", summary.title));
            self.open.entry(key).or_default().insert(NOTIFICATION_CLIENT);
            if self.sub_mut(target, &summary.id).is_none() { self.start_open(target, &summary.id, true); }
        } else if self.open.get(&key).is_some_and(|holders| holders.contains(&NOTIFICATION_CLIENT)) {
            self.notifications.labels.remove(&key);
            self.notifications.snapshot(&key, &[]);
            self.release(NOTIFICATION_CLIENT, &key);
        }
    }

    /// A thread's turn ended (D114): with no attached window showing it, it is marked unseen,
    /// kept like pin and mute so every window and the next start agree.
    fn turn_ended(&mut self, key: Key) {
        if self.unseen.contains(&key) {
            return;
        }
        let shown = self.clients.values().any(|c| c.hello == Hello::Attached && c.showing.contains(&key));
        if shown {
            return;
        }
        self.unseen.insert(key.clone());
        let (target, thread_id) = key;
        self.set_views(vec![ext::ViewSetParams { target, thread_id, unseen: Some(true), ..Default::default() }], None);
    }

    // ── Timers and lifecycle ─────────────────────────────────────────────────────────────

    fn busy(&self) -> BusyReasons {
        let enabled: HashSet<&TargetId> = self.targets.values().filter(|t| t.def.enabled).map(|t| &t.def.id).collect();
        let active = self
            .thread_states
            .iter()
            .filter(|((t, _), s)| enabled.contains(t) && matches!(s, ThreadState::Running | ThreadState::NeedsAttention))
            .count();
        let pending = self
            .targets
            .values()
            .filter_map(|t| t.conn.as_ref())
            .flat_map(|c| c.pending.values())
            .filter(|p| matches!(p, Pending::Routed { .. } | Pending::MeshQuery { .. }))
            .count();
        BusyReasons {
            windows: u32::try_from(self.clients.len()).unwrap_or(u32::MAX),
            active_threads: u32::try_from(active).unwrap_or(u32::MAX),
            pending_requests: u32::try_from(pending + self.voice_calls.len()).unwrap_or(u32::MAX),
            messages_in_flight: u32::try_from(self.in_flight).unwrap_or(u32::MAX),
            uploads: u32::try_from(self.uploads_active()).unwrap_or(u32::MAX),
        }
    }

    fn settle_epoch(&self) -> Option<String> {
        self.settings.hub.auto_settle_on_pr_merge.then(|| self.settings.hub.auto_settle_epoch.clone()
            .unwrap_or_else(|| "initial".to_owned()))
    }

    /// One bounded read per ready target at a time, independently of attached windows.
    /// The target's forge cache coalesces repeated branch requests and handles rate limits.
    fn poll_settle_prs(&mut self, now: Instant) {
        let Some(epoch) = self.settle_epoch() else { return };
        if self.transfer_quiesced() || self.last_settle_poll.is_some_and(|t| now.duration_since(t) < Duration::from_secs(5)) { return; }
        self.last_settle_poll = Some(now);
        let mut ready = Vec::new();
        for (target, state) in &mut self.targets {
            if let Some(conn) = state.conn.as_mut().filter(|c| c.ready) {
                conn.pending.retain(|_, request| !matches!(request, Pending::SettlePrs { deadline, .. } if now >= *deadline));
                if !conn.pending.values().any(|p| matches!(p, Pending::SettlePrs { .. })) {
                    ready.push(target.clone());
                }
            }
        }
        if ready.is_empty() { return; }
        let cursors = self.settle_cursor.clone();
        self.worker.submit(move |s| {
            let mut candidates = Vec::new();
            for target in ready {
                match s.cache.settle_candidate(&target, cursors.get(&target)) {
                    Ok(Some(thread)) => candidates.push((target, thread)),
                    Ok(None) => {},
                    Err(e) => return Some(CoreEvent::StoreError(e.to_string())),
                }
            }
            Some(CoreEvent::SettleCandidates { epoch, candidates })
        });
    }

    fn settle_candidates(&mut self, epoch: String, candidates: Vec<Key>) {
        if self.settle_epoch().as_deref() != Some(&epoch) || self.transfer_quiesced() { return; }
        for (target, thread) in candidates {
            self.settle_cursor.insert(target.clone(), thread.clone());
            if self.retention.contains(&(target.clone(), thread.clone())) { continue; }
            if self.targets.get(&target).and_then(|t| t.conn.as_ref()).is_some_and(|c|
                c.pending.values().any(|p| matches!(p, Pending::SettlePrs { .. }))) { continue; }
            if self.send::<methods::ForgePrs>(&target, &hird_protocol::ForgePrsParams { thread_id: thread.clone(), refresh: false },
                Pending::SettlePrs { thread, epoch: epoch.clone(), deadline: Instant::now() + Duration::from_secs(120) }) {
                self.flush(&target);
            }
        }
    }

    fn settle_prs_answered(&mut self, target: &TargetId, thread: ThreadId, epoch: String, outcome: Result<Value, ErrorObject>) {
        if self.settle_epoch().as_deref() != Some(&epoch) || self.transfer_quiesced()
            || self.retention.contains(&(target.clone(), thread.clone())) { return; }
        let Ok(result) = outcome.and_then(|value| parse::<hird_protocol::ForgePrsResult>(value)) else { return };
        let target = target.clone();
        self.worker.submit(move |s| {
            let outcome = (|| {
                let summary = s.cache.thread_summary(&target, &thread).map_err(|e| e.to_string())?;
                // Never apply an answer for a branch the thread has since left.
                if !summary.is_some_and(|t| !t.archived && t.unavailable.is_none()
                    && t.git.as_ref().is_some_and(|g| !g.removed && g.branch == result.branch)
                    && t.repo.as_ref().is_none_or(|r| r.root == result.root)) { return Ok(None); }
                s.drafts.observe_prs(&target, &thread, &epoch, &result).map_err(|e| e.to_string())
            })();
            match outcome {
                Ok(Some(view)) => Some(CoreEvent::ViewsChanged { reply: None, views: vec![view] }),
                Ok(None) => None,
                Err(e) => Some(CoreEvent::StoreError(e)),
            }
        });
    }

    /// The request reminder's list changed: to every window that subscribed, as a patch from
    /// the revision it holds when it asked for patches (P620), else whole.
    fn send_request_feed(&mut self) {
        let feed = &self.notifications.feed;
        let sent = std::mem::replace(&mut self.notifications.feed_sent, feed.clone());
        let patch = sent.diff(feed).map(|p| Message::notification(attach::names::NOTIFICATIONS_REQUESTS_PATCH, to_value(&p)));
        let full = Message::notification(attach::names::NOTIFICATIONS_REQUESTS, to_value(feed));
        for c in self.clients.values_mut().filter(|c| c.feed) {
            let message = match &patch {
                Some(p) if c.feed_patches && c.feed_revision == Some(sent.revision) => p.clone(),
                _ => full.clone(),
            };
            c.feed_revision = Some(feed.revision);
            let _ = c.tx.send(message);
        }
    }

    pub(crate) fn tick(&mut self) {
        self.flush_outboxes();
        let now = Instant::now();
        self.tailnet_hold_tick(now);
        self.migration_tick();
        self.poll_platform_update_report(now);
        self.poll_settle_prs(now);
        self.notifications.flush(now, self.settings.hub.notifications,
            |loc| self.clients.values().any(|c| c.visible_requests.as_ref().is_some_and(|v| v.contains(loc))),
            self.cfg.notifier.as_deref(), &self.tx);
        if std::mem::take(&mut self.notifications.feed_changed) {
            self.send_request_feed();
        }
        self.index_tick(now);
        self.activity_tick(now);
        self.voice_call_tick(now);
        self.desktops_tick(now);
        self.agent_call_tick(now);
        self.finish_tick();
        self.expire_browser_calls(now);
        self.expire_preview_reads(now);
        self.icon_tick(now);
        self.expire_mesh_queries(now);
        self.searches.expire(now);
        self.diagnostic_tick(now);
        self.expire_family_forecasts(now);
        self.poll_family_read_back(now);
        // Acknowledge what is committed.
        if now.duration_since(self.last_ack) >= self.cfg.ack_interval {
            self.last_ack = now;
            self.send_acks();
        }
        if now.duration_since(self.last_load_dump) >= Duration::from_secs(10) {
            self.dump_load(now);
        }
        // Liveness: ping quiet connections; drop dead ones.
        let telemetry_wanted = self.telemetry_wanted();
        let ids: Vec<TargetId> = self.targets.keys().cloned().collect();
        for id in &ids {
            let Some(conn) = self.targets.get_mut(id).and_then(|t| t.conn.as_mut()) else { continue };
            if now.duration_since(conn.last_rx) >= self.cfg.dead_after {
                log(format!("{id}: no traffic for {:?}; reconnecting", self.cfg.dead_after));
                if let Some(kill) = conn.kill.take() {
                    let _ = kill.send(());
                }
                continue;
            }
            if telemetry_wanted && conn.ready && !conn.telemetry_unsupported && !conn.telemetry_pending && now.duration_since(conn.last_telemetry) >= self.cfg.telemetry_interval {
                conn.last_telemetry = now;
                conn.telemetry_pending = true;
                let sent = self.send::<methods::TargetTelemetryGet>(id, &hird_protocol::Empty {}, Pending::Telemetry);
                if !sent {
                    if let Some(conn) = self.targets.get_mut(id).and_then(|t| t.conn.as_mut()) { conn.telemetry_pending = false; }
                }
                self.flush(id);
                continue;
            }
            if conn.ready && now.duration_since(conn.last_ping) >= self.cfg.ping_interval {
                conn.last_ping = now;
                self.send::<Ping>(id, &hird_protocol::Empty {}, Pending::Ping(now));
                self.flush(id);
            }
        }
        // Senders of messages that have waited too long are told so, once.
        if now.duration_since(self.last_notice_sweep) >= self.cfg.notice_sweep {
            self.last_notice_sweep = now;
            self.notice_undelivered();
        }
        // Bound the cache and expire device draft blobs.
        if now.duration_since(self.last_evict) >= Duration::from_secs(60) {
            self.last_evict = now;
            self.expire_dialog_uploads(now);
            let expired_at = now_ms();
            self.retention.prune_expired_views(expired_at);
            let expire_views = self.transfer.as_ref().is_none_or(|t| !t.snapshot_started)
                .then(|| self.cfg.paths.retention_file());
            let protected: Vec<Key> = self.open.keys().cloned().collect();
            let uploading = self.uploads.values().filter_map(|u| u.blob_id.clone()).collect();
            let cap = self.cfg.cache_cap_bytes;
            self.worker.submit(move |s| {
                let _ = s.relay.purge_finished();
                let blobs = s.drafts.expire_device_blobs(&uploading);
                let cache = s.cache.evict(cap, &protected);
                if let Some(file) = expire_views.filter(|file| file.exists())
                    && let Err(error) = s.retention(&file).and_then(|journal|
                        journal.prune_expired_views(expired_at).map_err(|e| e.to_string()))
                {
                    // The evicted threads are forgotten by the core all the same.
                    if let Ok(keys) = &cache && !keys.is_empty() {
                        return Some(CoreEvent::CacheEvicted { keys: keys.clone(), store_error: None, retention_error: Some(error) });
                    }
                    return Some(CoreEvent::RetentionViewError(error));
                }
                let error = blobs.err().map(|e| e.to_string()).or_else(|| cache.as_ref().err().map(ToString::to_string));
                match cache {
                    Ok(keys) if !keys.is_empty() => Some(CoreEvent::CacheEvicted { keys, store_error: error, retention_error: None }),
                    _ => error.map(CoreEvent::StoreError),
                }
            });
        }
        // Lifecycle.
        let busy = self.busy();
        let idle = busy == BusyReasons::default();
        if self.settings.hub.always
            || !idle
            || self.wsl_update_running()
            || self.retention.executing()
        {
            self.idle_since = None;
            return;
        }
        let since = *self.idle_since.get_or_insert(now);
        let limit = self.cfg.idle_exit.unwrap_or(Duration::from_secs(self.settings.hub.idle_exit_secs));
        if now.duration_since(since) >= limit {
            log("idle: exiting");
            self.exit = Some(ExitReason::Idle);
        }
    }

    fn dump_load(&mut self, now: Instant) {
        if self.load_dump_pending {
            return;
        }
        self.last_load_dump = now;
        self.load_dump_pending = true;
        let targets: Vec<_> = self.targets.values().map(|t| {
            let subs = t.conn.as_ref().map_or(0, |c| c.subs.len());
            let watched = t.conn.as_ref().map_or(0, |c| c.subs.keys().filter(|thread| {
                self.open.get(&(t.def.id.clone(), (*thread).clone())).is_some_and(|holders| holders.contains(&NOTIFICATION_CLIENT))
            }).count());
            json!({
                "target": t.def.id,
                "intakeAge": t.load.intake.snapshot(),
                "bytesRead": t.load.bytes_read,
                "byKind": t.conn.as_ref().map(|c| c.session.wire_stats().snapshot(20)),
                "decodePerRead": t.load.decode.snapshot(),
                "servicePerMessage": t.load.service.snapshot(),
                "pingRoundTrip": t.load.ping.snapshot(),
                "controlRoutingToWriter": t.load.control_selection.snapshot(),
                "controlRoutingToOutcome": t.load.control_outcome.snapshot(),
                "writer": t.conn.as_ref().map(|c| c.writer_load.snapshot()),
                "subscriptions": subs,
                "notificationSubscriptions": watched,
            })
        }).collect();
        let windows: Vec<_> = self.clients.values().take(32).map(|c| c.tx.load.snapshot()).collect();
        let report = json!({
            "atMs": now_ms(),
            "coreQueuePeak": self.core_queue_peak,
            "ackCheckpointsWithheld": self.ack_checkpoints_withheld,
            "windowIntakeAge": self.window_intake.snapshot(),
            "windowControlIntakeAge": self.window_control_intake.snapshot(),
            "windowServicePerMessage": self.window_service.snapshot(),
            "store": self.worker.load(),
            "roster": { "broadcastDuration": self.roster_cost.snapshot(), "entriesSent": self.roster_entries },
            "targets": targets,
            "windowWriters": windows,
        });
        let path = self.cfg.paths.data_dir.join("hub-load.json");
        self.pool.submit(move || {
            if let Err(error) = crate::load::write_dump(&path, &report) {
                log(format!("load: could not write diagnostics: {error}"));
            }
            Some(CoreEvent::LoadDumpFinished)
        });
    }

    fn ack_candidate(&self, target: &Target, thread: &ThreadId) -> Option<AckCandidate> {
        let conn = target.conn.as_ref().filter(|c| c.ready)?;
        let key = (target.def.id.clone(), thread.clone());
        let position = self.committed.get(&key).copied()?;
        let supervisor = target.supervisor.as_ref()?.0;
        conn.subs.get(thread)?.needs_ack(position).then_some(AckCandidate {
            key, supervisor, generation: conn.generation, position,
        })
    }

    fn send_acks(&mut self) {
        let acks: Vec<_> = self.targets.values().flat_map(|target| {
            target.conn.iter().flat_map(|conn| conn.subs.keys().filter_map(|thread| self.ack_candidate(target, thread)))
        }).collect();
        self.pending_acks.extend(acks.into_iter().map(|ack| (ack.key.clone(), ack)));
        self.checkpoint_acks();
    }

    fn checkpoint_acks(&mut self) {
        if self.ack_checkpoint_pending || self.pending_acks.is_empty() {
            return;
        }
        self.ack_checkpoint_pending = true;
        let candidates = std::mem::take(&mut self.pending_acks);
        self.worker.submit(move |stores| {
            let verified = (|| {
                if !stores.cache.sync_ack_positions().map_err(|e| e.to_string())? {
                    return Err("cache WAL checkpoint was incomplete".to_owned());
                }
                let mut verified = Vec::with_capacity(candidates.len());
                for candidate in candidates.into_values() {
                    let (target, thread) = &candidate.key;
                    if stores.cache.holds_position(target, thread, candidate.position).map_err(|e| e.to_string())? {
                        verified.push(candidate);
                    }
                }
                Ok(verified)
            })();
            Some(CoreEvent::AckCheckpoint(verified))
        });
    }

    fn on_ack_checkpoint(&mut self, result: Result<Vec<AckCandidate>, String>) {
        self.ack_checkpoint_pending = false;
        let acks = match result {
            Ok(acks) => acks,
            Err(error) => {
                self.ack_checkpoints_withheld += 1;
                log(format!("store: withholding journal acknowledgements: {error}"));
                return;
            }
        };
        let mut flush = BTreeSet::new();
        for AckCandidate { key, supervisor, generation, position } in acks {
            if self.committed.get(&key).is_none_or(|p| p.epoch != position.epoch || p.seq < position.seq) {
                continue;
            }
            let (id, thread) = key;
            let Some(target) = self.targets.get(&id) else { continue };
            let Some(conn) = target.conn.as_ref() else { continue };
            if target.supervisor.as_ref().is_none_or(|s| s.0 != supervisor)
                || conn.generation != generation
                || conn.subs.get(&thread).is_some_and(|sub| !sub.needs_ack(position))
            {
                continue;
            }
            let params = ThreadAckParams { thread_id: thread, epoch: position.epoch, seq: position.seq };
            if self.send::<ThreadAck>(&id, &params, Pending::Ignore) {
                if let Some(sub) = self.sub_mut(&id, &params.thread_id) {
                    sub.acked = Some(position);
                }
                flush.insert(id);
            }
        }
        for id in flush {
            self.flush(&id);
        }
    }
}

/// Answers a window's `thread/subscribe` relative to what the cache holds.
/// A turn is under way in this state (running, blocked on the user, or waiting on another
/// agent); its end is the move to any other state.
fn turn_going(state: &ThreadState) -> bool {
    matches!(state, ThreadState::Running | ThreadState::NeedsAttention | ThreadState::Waiting)
}

fn window_answer(
    subscribed: Option<&ThreadSubscribeResult>,
    position: Option<JournalPosition>,
    epoch: Option<Epoch>,
    request: &ThreadSubscribeParams,
) -> ThreadSubscribeResult {
    let position = position.unwrap_or(JournalPosition { epoch: epoch.unwrap_or_default(), seq: Seq(0) });
    ThreadSubscribeResult {
        mode: window_mode(position, request),
        control: subscribed.map_or(Control::Free, |s| s.control.clone()),
        control_holder: subscribed.and_then(|s| s.control_holder.clone()),
        take_over_blocked: subscribed.and_then(|s| s.take_over_blocked.clone()),
        active_turn: subscribed.and_then(|s| s.active_turn.clone()),
        effective: subscribed.and_then(|s| s.effective.clone()),
        context: subscribed.and_then(|s| s.context.clone()),
        tokens: subscribed.and_then(|s| s.tokens.clone()),
        queued: subscribed.and_then(|s| s.queued.clone()),
        hold: subscribed.and_then(|s| s.hold.clone()),
    }
}

fn window_mode(position: JournalPosition, request: &ThreadSubscribeParams) -> SubscribeMode {
    if request.epoch == Some(position.epoch) && request.after_seq == Some(position.seq) {
        SubscribeMode::Replay(SubscribeReplay { epoch: position.epoch, from_seq: Seq(position.seq.0 + 1), head_seq: position.seq })
    } else {
        SubscribeMode::Reset(SubscribeReset { epoch: position.epoch, head_seq: position.seq })
    }
}

/// `thread/read` served from the cache while the target is offline: pages newest first,
/// bounded by bytes, all valid at the cached position.
fn read_from_cache(cache: &mut crate::cache::Cache, target: &TargetId, p: &ThreadReadParams) -> Result<Value, String> {
    let cached = cache.thread(target, &p.thread_id).map_err(|e| e.to_string())?;
    let Some(mut cached) = cached else { return Err("the thread is not cached".into()) };
    if p.messages_only == Some(true) {
        // A saved startup page: messages only, like the target's (P617).
        cached.items.retain(|item| matches!(item.body, ItemBody::UserMessage(_) | ItemBody::AgentMessage(_)));
        let page = hird_protocol::cached_history_page(&cached.items, p)?;
        return Ok(to_value(&ThreadReadResult { items: page.items, position: cached.position, cursor: None, newer_cursor: None,
            continues_turn: None, prompts: None, required_items: None, uploads: vec![], context: None }));
    }
    let cursor = p.cursor.as_ref().map(PageCursor::as_str);
    let interactive = p.around.is_some() || cursor.is_some_and(|c| c.starts_with("history:") || c.starts_with("history-newer:"))
        || (cursor.is_none() && p.max_items.is_some());
    let first_page = cursor.is_none() && p.around.is_none();
    let position = cached.position;
    let context = cursor.is_none().then(|| cached.live.context.clone()).flatten();
    if interactive {
        let hird_protocol::CachedHistoryPage { items, older: cursor, newer: newer_cursor, continues_turn } =
            hird_protocol::cached_history_page(&cached.items, p)?;
        let prompts = if first_page {
            let spawned = cache.thread_summary(target, &p.thread_id).map_err(|e| e.to_string())?.is_some_and(|s| s.spawned_by.is_some());
            Some(hird_protocol::TimelinePrompt::index(&cached.items, spawned))
        } else {
            None
        };
        let required_items = p.cursor.is_none().then(|| {
            cached.items.iter().filter(|item|
                matches!(&item.body, ItemBody::Request(request) if matches!(request.state, RequestState::Pending | RequestState::Submitted))
                    && !items.iter().any(|present| present.id == item.id)
            ).cloned().collect::<Vec<_>>()
        }).filter(|items| !items.is_empty());
        return Ok(to_value(&ThreadReadResult { items, position, cursor, newer_cursor, continues_turn: continues_turn.then_some(true), prompts, required_items, uploads: vec![], context }));
    }

    let skip = cursor.and_then(|c| c.strip_prefix("hubcache:")).and_then(|n| n.parse().ok()).unwrap_or(0);
    let max = p.max_bytes.unwrap_or(64 * 1024).max(1);
    let mut items = Vec::new();
    let mut bytes = 0u64;
    for item in cached.items.iter().rev().skip(skip) {
        let len = serde_json::to_vec(item).map_or(0, |v| v.len() as u64);
        if !items.is_empty() && bytes + len > max { break; }
        bytes += len;
        items.push(item.clone());
    }
    let next = skip + items.len();
    let cursor = (next < cached.items.len()).then(|| PageCursor::new(format!("hubcache:{next}")));
    Ok(to_value(&ThreadReadResult { items, position, cursor, newer_cursor: None, continues_turn: None, prompts: None, required_items: None, uploads: vec![], context }))
}

/// `hub/fonts/import`: the blob, stored for this operation, validated and kept as the desktop's
/// Import font… keeps it (P445).
fn import_font(s: &mut crate::worker::Stores, root: &std::path::Path, p: &ext::FontImportParams) -> Result<Value, ErrorObject> {
    let refused = |m: &str| err(ErrorCode::InvalidParams, m);
    let (blob, path) = s.drafts.blob(&p.blob_id).map_err(|e| err(ErrorCode::InternalError, e.to_string()))?
        .ok_or_else(|| hub_err(ext::codes::BLOB_NOT_FOUND, "The font's bytes did not reach the hub. Import it again."))?;
    if blob.draft != ext::import_blob_key(&p.op_id) {
        return Err(refused("This blob is not this import's."));
    }
    crate::imports::font_extension(&blob.name).map_err(|e| refused(&e))?;
    if blob.size > crate::imports::MAX_FONT_BYTES {
        return Err(refused("Font files can be up to 64 MiB."));
    }
    let bytes = std::fs::read(path).map_err(|e| err(ErrorCode::InternalError, e.to_string()))?;
    crate::imports::store_font(root, &blob.name, &bytes).map(|font| to_value(&font)).map_err(|e| refused(&e))
}

#[cfg(test)]
mod routed_notification_tests {
    use super::Core;
    use hird_protocol::attach::{self, RoutedNotification};
    use hird_protocol::rpc::Message;
    use hird_protocol::TargetId;

    #[test]
    fn a_routed_notification_is_byte_for_byte_the_serialized_struct() {
        let target = TargetId::new("tg_\"x\"");
        let params = serde_json::json!({ "threadId": "t1", "epoch": 1, "seq": 9,
            "event": { "type": "itemDelta", "itemId": "i", "delta": "é \n \u{1}" } });
        let built = Core::routed_notification(&target, "thread/event", params.clone());
        let n = RoutedNotification { target, method: "thread/event".into(), params };
        let reference = Message::notification(attach::names::NOTIFICATION, serde_json::to_value(&n).unwrap());
        assert_eq!(built.to_json(), reference.to_json());
    }
}

#[cfg(test)]
mod build_tests {
    use std::cmp::Ordering as O;

    use super::{compare_builds, daemon_build_older, hands_over_to, timed_request_id};

    #[test]
    fn control_writer_timing_matches_a_request_and_ignores_an_equal_reply_id() {
        use hird_protocol::frame::Frame;
        use hird_protocol::rpc::RpcId;

        let control = Frame::Message(br#"{"id":7,"method":"turn/interrupt","params":{}}"#.to_vec()).encode().unwrap();
        let reply = Frame::Message(br#"{"id":7,"result":{}}"#.to_vec()).encode().unwrap();
        assert_eq!(timed_request_id(&control), Some(RpcId::Number(7)));
        assert_eq!(timed_request_id(&reply), None);
    }

    #[test]
    fn numbered_builds_order_by_their_number() {
        assert_eq!(compare_builds("0.1.0+42", "0.1.0+42"), O::Equal);
        assert_eq!(compare_builds("0.1.0+43", "0.1.0+42"), O::Greater, "a newer window replaces the hub");
        assert_eq!(compare_builds("0.1.0+41", "0.1.0+42"), O::Less, "an older window is refused");
        // The version still comes first.
        assert_eq!(compare_builds("0.2.0+1", "0.1.0+99"), O::Greater);
        assert_eq!(compare_builds("0.1.0+99", "0.2.0+1"), O::Less);
        // Development builds (and builds from before ids) have no order: the window wins.
        assert_eq!(compare_builds("0.1.0+dev.ab12", "0.1.0+dev.cd34"), O::Greater);
        assert_eq!(compare_builds("0.1.0+dev.ab12", "0.1.0+42"), O::Greater);
        assert_eq!(compare_builds("0.1.0+42", "0.1.0"), O::Greater);
    }

    #[test]
    fn a_daemon_is_older_only_by_a_lower_build_number() {
        // The daemon's own version may differ from the app's; the build number is shared.
        assert!(daemon_build_older("0.1.0+41", "0.1.0+42"));
        assert!(daemon_build_older("0.3.0+41", "0.1.0+42"));
        assert!(!daemon_build_older("0.1.0+42", "0.1.0+42"));
        assert!(!daemon_build_older("0.1.0+43", "0.1.0+42"));
        assert!(daemon_build_older("0.1.0+dev", "0.1.0+42"), "a release replaces a development daemon (P94)");
        assert!(!daemon_build_older("0.1.0+41", "0.1.0+dev.ab12"));
    }

    #[test]
    fn a_daemon_is_handed_over_only_to_a_newer_numbered_build() {
        // The connector names its install folder, `<version>+<id>-<sha16>`.
        assert!(hands_over_to("0.1.0+41", Some("0.1.0+42-0123456789abcdef")));
        assert!(hands_over_to("0.1.0+9", Some("0.1.0+10-0123456789abcdef")), "numbers, not text");
        assert!(!hands_over_to("0.1.0+42", Some("0.1.0+42-0123456789abcdef")), "the same build");
        assert!(!hands_over_to("0.1.0+43", Some("0.1.0+42-0123456789abcdef")), "an older bundle");
        assert!(!hands_over_to("0.1.0+41", None), "no bundle");
        assert!(!hands_over_to("0.1.0+41", Some("0.1.0-0123456789abcdef")), "a development bundle");
        assert!(hands_over_to("0.1.0+dev", Some("0.1.0+42-0123456789abcdef")), "a development daemon gives way to a release (P94)");
    }
}

