//! A fake `hirdd` in Rust, speaking the HIRD protocol well enough to exercise the hub without
//! the TypeScript daemon: `initialize`, the thread index, a journal per thread with scripted
//! events, replay from a position, `reset` with a paged, gap-free snapshot, acks, and the mesh
//! calls (`mesh/deliver`, `mesh/receipt`, `mesh/roster`, `mesh/query`, and `mesh/relay`
//! originated by the daemon).
//!
//! Its state outlives connections, as a real daemon's does: kill the connection, keep
//! emitting, and the journal holds what the hub missed.

#![allow(dead_code, unreachable_pub)]

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;
use hird_protocol::dialect::{self, CURRENT, negotiate};
use hird_protocol::frame::{Frame, FrameDecoder, encode_message_frame};
use hird_protocol::methods::names;
use hird_protocol::rpc::{ErrorCode, ErrorObject, Message, RpcId};
use hird_protocol::{
    AgentMessageItem, Control, DaemonInfo, DeltaField, Epoch, InitializeParams, InitializeResult,
    InstanceId, Item, ItemBody, ItemDeltaEvent, ItemEvent, ItemStatus, ItemUpdatedEvent,
    JournalPosition, ListThreadsReply, MeshDeliverParams, MeshMessage, MeshQueryResult,
    MeshReceiptParams, MeshRosterParams, OriginKind, Receipt, ReceiptStatus, Seq, SubscribeMode,
    SubscribeReplay, SubscribeReset, TargetFacts, TargetPath, ThreadAckParams, ThreadEvent,
    ThreadEventParams, ThreadId, ThreadReadParams, ThreadReadResult, ThreadState,
    ThreadSubscribeParams, ThreadSubscribeResult, ThreadSummary, ThreadSyncResult, Timestamp,
    TurnCompletedEvent, TurnId, TurnOrigin, TurnStartedEvent, TurnStatus,
};
use hird_transport::{BoxFuture, ChildGuard, ConnectCtx, ConnectError, Connector, Stream};

/// How a `thread/subscribe` was answered (for assertions).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Subscribed {
    /// Replay from `from` (the client's `afterSeq + 1`).
    Replay { epoch: u64, from: u64 },
    /// Reset (no position, another epoch, or before the journal's start).
    Reset { epoch: u64 },
}

#[derive(Debug)]
struct FakeThread {
    summary: ThreadSummary,
    epoch: Epoch,
    /// Events of the current epoch; `journal[i]` has seq `i + 1`.
    journal: Vec<ThreadEventParams>,
    /// The thread's items as the harness would report them (oldest first).
    items: Vec<Item>,
}

#[derive(Debug)]
struct Conn {
    tx: mpsc::UnboundedSender<Vec<u8>>,
    subs: HashSet<ThreadId>,
    abort: Option<tokio::task::AbortHandle>,
    snapshots: HashMap<u64, (Vec<Item>, JournalPosition)>,
}

#[derive(Debug, Default)]
struct State {
    /// Notifications the hub sent, by method.
    notes: Vec<(String, Value)>,
    /// `target/telemetry`'s answer; absent: the method is unknown.
    telemetry: Option<Value>,
    telemetry_reads: u64,
    desktop_probe: Option<Value>,
    desktop_probe_reads: u64,
    /// The stream compression this daemon speaks; `None`: an older daemon that ignores the offer.
    compression: Option<hird_protocol::compress::Algorithm>,
    /// What each connection agreed on in `initialize`.
    compression_by_conn: BTreeMap<u64, hird_protocol::compress::Algorithm>,
    /// `0x03` frames received from the hub, over every connection.
    compressed_in: u64,
    /// `0x03` frames written to the hub, over every connection.
    compressed_out: u64,
    features: Option<Vec<hird_protocol::Capability>>,
    /// `dashboard/*` requests from the hub, in order.
    dashboard_calls: Vec<(String, Value)>,
    /// `dashboard/list`'s dashboards.
    dashboards: Vec<Value>,
    /// `dashboard/watch` and `dashboard/get` answers, by thread.
    dashboard_snapshots: BTreeMap<String, Value>,
    threads: BTreeMap<ThreadId, FakeThread>,
    index_changes: u64,
    conns: BTreeMap<u64, Conn>,
    next_conn: u64,
    next_snapshot: u64,
    next_peer_id: i64,
    offline: bool,
    connects: u64,
    subscribes: Vec<(ThreadId, Subscribed)>,
    acks: Vec<ThreadAckParams>,
    replay_overlap: usize,
    deliver_calls: Vec<MeshMessage>,
    mode_changes: Vec<hird_protocol::ThreadSetModeParams>,
    mailbox: Vec<MeshMessage>,
    receipts: Vec<MeshReceiptParams>,
    rosters: Vec<MeshRosterParams>,
    queries: u64,
    /// The last `mesh/query` query this daemon was asked.
    last_query: Option<Value>,
    peer_answers: HashMap<i64, Result<Value, ErrorObject>>,
    page_items: usize,
    deliver_fails: bool,
    projects: Vec<hird_protocol::Project>,
    /// Every `project/rename` received; `hold_renames`: never answered (the connection drops).
    project_renames: Vec<hird_protocol::ProjectRenameParams>,
    hold_renames: bool,
    usage_reports: Vec<hird_protocol::MeshUsageParams>,
    usage_exhausted: bool,
    /// Conversations beyond the discovery caps: not in the index, found by `thread/lookup`.
    hidden: Vec<ThreadSummary>,
    lookups: Vec<String>,
    hold_mesh_reads: bool,
    text_page: Option<Value>,
    searches: Vec<Value>,
    held_mesh_reads: Vec<(u64, Message)>,
    hold_thread_open: Option<ThreadId>,
    held_thread_open: Option<(u64, Message, Vec<Message>)>,
    caps: Option<hird_protocol::DiscoveryCaps>,
    keeps: Vec<Vec<ThreadId>>,
    /// `provider/list`'s providers (default: none).
    providers: Vec<Value>,
    /// `provider/rateLimits`'s instances, and the `refresh` of each ask.
    rate_limits: Vec<Value>,
    rate_limit_asks: Vec<bool>,
    /// `provider/rateLimits` fails.
    rate_limits_fail: bool,
    request_answers: Vec<hird_protocol::RequestRespondParams>,
    request_dismissals: Vec<hird_protocol::RequestDismissParams>,
    /// The target inbox (`inbox/list`), and every `inbox/respond` received (P418).
    inbox: Vec<hird_protocol::RequestItem>,
    channels: Vec<hird_protocol::ChannelRegisteredParams>,
    inbox_answers: Vec<hird_protocol::InboxRespondParams>,
    /// Audio received per voice stream (the daemon's stream numbers).
    voice_audio: BTreeMap<u32, Vec<u8>>,
    /// Every `voice/*` request, in order: method and params as received.
    voice_calls: Vec<(String, Value)>,
    hold_voice_start: bool,
    held_voice_start: Option<(u64, Message)>,
    next_voice: u32,
    /// Every `voiceCall/*` request, in order.
    call_requests: Vec<(String, Value)>,
    /// `targetBrowser/*` requests, in order.
    target_browser: Vec<(String, Value)>,
    suppress_call_ended: bool,
    /// `hubHost/*` (moving the hub here).
    hub_host: HubHost,
    family_forecasts: BTreeMap<hird_protocol::Address, hird_protocol::ThreadFamilyForecastResult>,
    family_calls: Vec<(String, Value)>,
    family_answers: BTreeMap<String, Result<Value, ErrorObject>>,
    /// Methods recorded and never answered (an answer lost on the way).
    silent: std::collections::BTreeSet<String>,
}

/// What the fake does and saw for `hubHost/*`.
#[derive(Debug, Default)]
pub struct HubHost {
    /// `hubHost/probe`'s answer (default: [`default_probe`]).
    pub probe: Option<Value>,
    /// Every request, in order: method and params.
    pub calls: Vec<(String, Value)>,
    /// Files received and verified, by name, in order of completion (a re-put replaces).
    pub staged: Vec<(String, Vec<u8>)>,
    /// One route command containing this text is refused by the destination.
    pub fail_route: Option<(String, String)>,
    /// A put of this name completes with this error.
    pub fail_put: Option<(String, String)>,
    /// Hold the answer to `hubHost/start` until [`FakeDaemon::release_start`].
    pub hold_start: bool,
    held_start: Option<(u64, RpcId)>,
    /// Whether each of these other daemons was connected when `hubHost/start` arrived.
    pub watch: Vec<FakeDaemon>,
    pub connected_at_start: Vec<(String, bool)>,
    streams: HashMap<u32, (String, u64, String, Vec<u8>)>,
    next_stream: u32,
}

/// A target that can take the hub: Linux, Tailscale up as `me@example.com` at 100.64.0.7.
pub fn default_probe() -> Value {
    json!({ "os": "linux", "arch": "x86_64", "tailscale": { "running": true, "login": "me@example.com", "ips": ["100.64.0.7"] }, "portFree": true, "hubRunning": false })
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest as _;
    sha2::Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A fake daemon. Cheap to clone; clones share state.
#[derive(Clone, Debug)]
pub struct FakeDaemon {
    name: String,
    state: Arc<Mutex<State>>,
}

fn frame(message: &Message) -> Vec<u8> {
    let mut out = Vec::new();
    encode_message_frame(&message.to_json(), &mut out).expect("frame");
    out
}

pub fn summary(id: &str) -> ThreadSummary {
    ThreadSummary { schedule: None, gist: None,
        wake: None,
        resource_incident: None,
        id: ThreadId::new(id),
        instance: InstanceId::new("fake"),
        native_id: Some(format!("native-{id}")),
        title: format!("thread {id}"),
        preview: String::new(),
        cwd: TargetPath::new("/work"),
        project: None,
        worktree: None,
        repo: None,
        git: None,
        branch: None,
        model: None,
        model_off: None,
        state: ThreadState::Idle,
        control: Control::Free,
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
        origin_kind: OriginKind::Hird,
        created_at: Timestamp::new("2026-01-01T00:00:00Z"),
        updated_at: Timestamp::new("2026-01-01T00:00:00Z"),
        archived: false,
        agents: hird_protocol::AgentsPolicy::Ask,
        hold: None,
        fast: false,
        ultrafast: None,
        placement: None,
        subagent: None,
        unavailable: None,
        permission_mode: None,
        turn_active: None,
        running_commands: None,
        surface: None,
    }
}

pub fn agent_item(id: &str, turn: &str, text: &str, status: ItemStatus) -> Item {
    Item {
        id: hird_protocol::ItemId::new(id),
        turn_id: TurnId::new(turn),
        status,
        started_at: None,
        completed_at: None,
        body: ItemBody::AgentMessage(AgentMessageItem {
            text: text.to_owned(),
        }),
    }
}

impl FakeDaemon {
    pub fn set_family_forecast(&self, forecast: hird_protocol::ThreadFamilyForecastResult) {
        self.lock()
            .family_forecasts
            .insert(forecast.root.clone(), forecast);
    }

    pub fn family_mutations(&self) -> Vec<String> {
        self.lock()
            .family_calls
            .iter()
            .filter(|(method, _)| method != names::HOUSEKEEPING_STATUS)
            .map(|(method, _)| method.clone())
            .collect()
    }

    pub fn set_family_answer(&self, method: &str, outcome: Result<Value, ErrorObject>) {
        self.lock().family_answers.insert(method.into(), outcome);
    }

    /// `method` is recorded but never answered, until set back.
    pub fn set_silent(&self, method: &str, silent: bool) {
        let mut s = self.lock();
        if silent {
            s.silent.insert(method.into());
        } else {
            s.silent.remove(method);
        }
    }

    pub fn family_calls(&self) -> Vec<(String, Value)> {
        self.lock().family_calls.clone()
    }
    pub fn new(name: &str) -> Self {
        let state = State {
            page_items: 2,
            ..State::default()
        };
        Self {
            name: name.to_owned(),
            state: Arc::new(Mutex::new(state)),
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().expect("fake state")
    }

    // ── Scripting ──────────────────────────────────────────────────────────────────────

    /// Answers `target/telemetry` with `reading` from now on.
    pub fn set_telemetry(&self, reading: Value) {
        self.lock().telemetry = Some(reading);
    }

    /// How many times `target/telemetry` was read.
    pub fn telemetry_reads(&self) -> u64 {
        self.lock().telemetry_reads
    }

    pub fn set_desktop_probe(&self, probe: Value) {
        self.lock().desktop_probe = Some(probe);
    }

    pub fn desktop_probe_reads(&self) -> u64 {
        self.lock().desktop_probe_reads
    }

    pub fn set_features(&self, features: Vec<hird_protocol::Capability>) {
        self.lock().features = Some(features);
    }

    /// Adds a thread (idle, empty).
    pub fn add_thread(&self, id: &str) {
        let mut s = self.lock();
        s.index_changes += 1;
        s.threads.insert(
            ThreadId::new(id),
            FakeThread {
                summary: summary(id),
                epoch: Epoch(1),
                journal: Vec::new(),
                items: Vec::new(),
            },
        );
    }

    /// Adds a thread with this summary (idle, empty journal), without telling connections.
    pub fn add_thread_with(&self, summary: ThreadSummary) {
        let mut s = self.lock();
        s.index_changes += 1;
        s.threads.insert(
            summary.id.clone(),
            FakeThread { summary, epoch: Epoch(1), journal: Vec::new(), items: Vec::new() },
        );
    }

    pub fn add_worker(&self, id: &str, parent: hird_protocol::Address) {
        self.add_thread(id);
        self.lock().threads.get_mut(&ThreadId::new(id)).unwrap().summary.spawned_by = Some(parent);
    }

    /// Appends one event to the thread's journal and sends it to subscribed connections.
    /// Returns its seq.
    pub fn emit(&self, thread: &str, event: ThreadEvent) -> u64 {
        let mut s = self.lock();
        let id = ThreadId::new(thread);
        let t = s.threads.get_mut(&id).expect("thread");
        let seq = t.journal.len() as u64 + 1;
        let params = ThreadEventParams {
            thread_id: id.clone(),
            epoch: t.epoch,
            seq: Seq(seq),
            event,
        };
        apply(&mut t.items, &params.event);
        t.journal.push(params.clone());
        let message =
            Message::notification(names::THREAD_EVENT, serde_json::to_value(&params).unwrap());
        let bytes = frame(&message);
        for conn in s.conns.values() {
            if conn.subs.contains(&id) {
                let _ = conn.tx.send(bytes.clone());
            }
        }
        seq
    }

    /// A whole turn: started, an agent message streamed in `deltas` pieces, completed.
    /// Returns the message text.
    pub fn turn(&self, thread: &str, turn: &str, deltas: usize) -> String {
        self.emit(
            thread,
            ThreadEvent::TurnStarted(TurnStartedEvent {
                turn_id: TurnId::new(turn),
                origin: TurnOrigin::User,
                at: None,
            }),
        );
        let item = format!("{turn}-msg");
        self.emit(
            thread,
            ThreadEvent::ItemStarted(ItemEvent {
                item: agent_item(&item, turn, "", ItemStatus::InProgress),
            }),
        );
        let mut text = String::new();
        for i in 0..deltas {
            let delta = format!("{turn}.{i};");
            text.push_str(&delta);
            self.emit(
                thread,
                ThreadEvent::ItemDelta(ItemDeltaEvent {
                    item_id: hird_protocol::ItemId::new(&item),
                    field: DeltaField::Text,
                    delta,
                }),
            );
        }
        self.emit(
            thread,
            ThreadEvent::ItemCompleted(ItemEvent {
                item: agent_item(&item, turn, &text, ItemStatus::Completed),
            }),
        );
        self.emit(
            thread,
            ThreadEvent::TurnCompleted(TurnCompletedEvent {
                turn_id: TurnId::new(turn),
                status: TurnStatus::Completed,
                usage: None,
                error: None,
                at: None,
            }),
        );
        text
    }

    /// Starts a new journal for the thread (as after corruption or an unmigratable state
    /// change): old positions get a `reset`.
    pub fn new_epoch(&self, thread: &str) {
        let mut s = self.lock();
        let t = s.threads.get_mut(&ThreadId::new(thread)).expect("thread");
        t.epoch = Epoch(t.epoch.0 + 1);
        t.journal.clear();
    }

    /// The thread's head position.
    pub fn head(&self, thread: &str) -> JournalPosition {
        let s = self.lock();
        let t = &s.threads[&ThreadId::new(thread)];
        JournalPosition {
            epoch: t.epoch,
            seq: Seq(t.journal.len() as u64),
        }
    }

    /// The thread's items as the harness has them.
    pub fn items(&self, thread: &str) -> Vec<Item> {
        self.lock().threads[&ThreadId::new(thread)].items.clone()
    }

    /// Speaks `algorithm` when the hub offers it (default: an older daemon without compression).
    pub fn set_compression(&self, algorithm: Option<hird_protocol::compress::Algorithm>) {
        self.lock().compression = algorithm;
    }

    /// `0x03` frames received and sent so far.
    pub fn compressed_frames(&self) -> (u64, u64) {
        let s = self.lock();
        (s.compressed_in, s.compressed_out)
    }

    /// Drops every live connection, mid-stream (as a dying link would).
    pub fn kill_connections(&self) {
        let mut s = self.lock();
        for (_, conn) in std::mem::take(&mut s.conns) {
            if let Some(abort) = conn.abort {
                abort.abort();
            }
        }
    }

    /// While offline, every connect fails and live connections are dropped.
    pub fn set_offline(&self, offline: bool) {
        self.lock().offline = offline;
        if offline {
            self.kill_connections();
        }
    }

    pub fn mode_changes(&self) -> Vec<hird_protocol::ThreadSetModeParams> {
        self.lock().mode_changes.clone()
    }

    pub fn set_deliver_fails(&self, fails: bool) {
        self.lock().deliver_fails = fails;
    }

    /// `hubHost/*` state, to set up or inspect.
    pub fn hub_host<R>(&self, f: impl FnOnce(&mut HubHost) -> R) -> R {
        f(&mut self.lock().hub_host)
    }

    /// Answers a held `hubHost/start`.
    pub fn release_start(&self) {
        let mut s = self.lock();
        let Some((conn, id)) = s.hub_host.held_start.take() else {
            return;
        };
        if let Some(c) = s.conns.get(&conn) {
            let _ = c.tx.send(frame(&Message::Response {
                id,
                result: json!({ "armed": true }),
            }));
        }
    }

    pub fn connected(&self) -> bool {
        !self.lock().conns.is_empty()
    }

    pub fn connects(&self) -> u64 {
        self.lock().connects
    }

    /// Raises a dialog in the target inbox and tells live connections (`inbox/updated`).
    pub fn raise_inbox(&self, request: hird_protocol::RequestItem) {
        self.lock().inbox.push(request.clone());
        self.originate_notification(names::INBOX_UPDATED, json!({ "request": request }));
    }

    /// Registers a channel (as `hirdd channel` would) and tells live connections.
    pub fn register_channel(&self, id: &str, name: &str) {
        let c = hird_protocol::ChannelRegisteredParams {
            channel_id: id.into(),
            name: name.into(),
            description: None,
        };
        self.lock().channels.push(c.clone());
        self.originate_notification(names::CHANNEL_REGISTERED, serde_json::to_value(c).unwrap());
    }

    /// Every `inbox/respond` received.
    pub fn inbox_answers(&self) -> Vec<hird_protocol::InboxRespondParams> {
        self.lock().inbox_answers.clone()
    }

    pub fn request_dismissals(&self) -> Vec<hird_protocol::RequestDismissParams> {
        self.lock().request_dismissals.clone()
    }

    pub fn request_answers(&self) -> Vec<hird_protocol::RequestRespondParams> {
        self.lock().request_answers.clone()
    }

    pub fn subscribes(&self) -> Vec<(ThreadId, Subscribed)> {
        self.lock().subscribes.clone()
    }

    pub fn acks(&self) -> Vec<ThreadAckParams> {
        self.lock().acks.clone()
    }

    pub fn replay_with_overlap(&self, events: usize) {
        let mut s = self.lock();
        s.acks.clear();
        s.replay_overlap = events;
    }

    pub fn deliver_calls(&self) -> Vec<MeshMessage> {
        self.lock().deliver_calls.clone()
    }

    pub fn mailbox(&self) -> Vec<MeshMessage> {
        self.lock().mailbox.clone()
    }

    pub fn receipts(&self) -> Vec<MeshReceiptParams> {
        self.lock().receipts.clone()
    }

    pub fn rosters(&self) -> Vec<MeshRosterParams> {
        self.lock().rosters.clone()
    }

    pub fn set_projects(&self, projects: Vec<hird_protocol::Project>) {
        self.lock().projects = projects;
    }

    pub fn projects(&self) -> Vec<hird_protocol::Project> {
        self.lock().projects.clone()
    }

    /// Every `project/rename` received.
    pub fn project_renames(&self) -> Vec<hird_protocol::ProjectRenameParams> {
        self.lock().project_renames.clone()
    }

    /// Leave `project/rename` unanswered (it is still recorded).
    pub fn hold_project_renames(&self, hold: bool) {
        self.lock().hold_renames = hold;
    }

    /// What `provider/list` answers.
    pub fn set_providers(&self, providers: Vec<Value>) {
        self.lock().providers = providers;
    }

    /// What `provider/rateLimits` answers.
    pub fn set_rate_limits(&self, instances: Vec<Value>) {
        self.lock().rate_limits = instances;
    }

    /// `provider/rateLimits` answers with an error from now on.
    pub fn fail_rate_limits(&self) {
        self.lock().rate_limits_fail = true;
    }

    /// The `refresh` flag of each `provider/rateLimits` asked.
    pub fn rate_limit_asks(&self) -> Vec<bool> {
        self.lock().rate_limit_asks.clone()
    }

    /// Sends `project/updated` on every connection.
    pub fn originate_projects_updated(&self) {
        let s = self.lock();
        let params = json!({ "projects": s.projects });
        for c in s.conns.values() {
            let _ = c.tx.send(frame(&Message::notification(
                names::PROJECT_UPDATED,
                params.clone(),
            )));
        }
    }

    pub fn usage_reports(&self) -> Vec<hird_protocol::MeshUsageParams> {
        self.lock().usage_reports.clone()
    }

    pub fn set_usage_exhausted(&self, exhausted: bool) {
        self.lock().usage_exhausted = exhausted;
    }

    pub fn queries(&self) -> u64 {
        self.lock().queries
    }

    /// The last `mesh/query` query (its `query` object) this daemon was asked.
    pub fn last_query(&self) -> Option<Value> {
        self.lock().last_query.clone()
    }

    /// A conversation beyond the discovery caps: not listed, found only by `thread/lookup`.
    pub fn hide(&self, summary: ThreadSummary) {
        self.lock().hidden.push(summary);
    }

    /// The ids `thread/lookup` was asked for.
    pub fn lookups(&self) -> Vec<String> {
        self.lock().lookups.clone()
    }

    pub fn text_page(&self, page: Value) {
        self.lock().text_page = Some(page);
    }

    pub fn searches(&self) -> Vec<Value> {
        self.lock().searches.clone()
    }

    /// Hold mesh read replies while the target remains available for other traffic.
    pub fn hold_mesh_reads(&self) {
        self.lock().hold_mesh_reads = true;
    }

    pub fn release_mesh_reads(&self) {
        let mut s = self.lock();
        s.hold_mesh_reads = false;
        for (conn_id, reply) in std::mem::take(&mut s.held_mesh_reads) {
            if let Some(conn) = s.conns.get(&conn_id) {
                let _ = conn.tx.send(frame(&reply));
            }
        }
    }

    pub fn hold_thread_open(&self, thread: &str) {
        self.lock().hold_thread_open = Some(ThreadId::new(thread));
    }

    pub fn thread_open_waiting(&self) -> bool {
        self.lock().held_thread_open.is_some()
    }

    pub fn release_thread_open(&self) {
        let mut s = self.lock();
        s.hold_thread_open = None;
        if let Some((id, reply, notices)) = s.held_thread_open.take()
            && let Some(conn) = s.conns.get(&id)
        {
            let _ = conn.tx.send(frame(&reply));
            for notice in notices {
                let _ = conn.tx.send(frame(&notice));
            }
        }
    }

    /// Every `thread/keep` received, in order.
    pub fn keeps(&self) -> Vec<Vec<ThreadId>> {
        self.lock().keeps.clone()
    }

    /// Removes a thread and pushes `thread/removed` to live connections.
    pub fn remove_thread(&self, id: &str) {
        let mut s = self.lock();
        s.threads.remove(&ThreadId::new(id));
        s.index_changes += 1;
        let token = hird_protocol::SyncToken::new(format!("fake:{}", s.index_changes));
        let bytes = frame(&Message::notification(
            names::THREAD_REMOVED,
            json!({ "threadId": id, "token": token }),
        ));
        for conn in s.conns.values() {
            let _ = conn.tx.send(bytes.clone());
        }
    }

    /// The caps `discovery/caps` answers with.
    pub fn set_caps(&self, caps: hird_protocol::DiscoveryCaps) {
        self.lock().caps = Some(caps);
    }

    /// Pushes a notification to live connections.
    /// Notifications the hub sent this daemon.
    pub fn notes(&self) -> Vec<(String, Value)> {
        self.lock().notes.clone()
    }

    /// What `dashboard/list` answers (`DashboardSummary` values).
    pub fn set_dashboards(&self, dashboards: Vec<Value>) {
        self.lock().dashboards = dashboards;
    }

    /// What `dashboard/watch` and `dashboard/get` answer for a thread (`DashboardSnapshot`).
    pub fn set_dashboard_snapshot(&self, thread: &str, snapshot: Value) {
        self.lock().dashboard_snapshots.insert(thread.into(), snapshot);
    }

    /// The `dashboard/*` requests the hub sent.
    pub fn dashboard_calls(&self) -> Vec<(String, Value)> {
        self.lock().dashboard_calls.clone()
    }

    pub fn originate_notification(&self, method: &str, params: Value) {
        let s = self.lock();
        let bytes = frame(&Message::notification(method, params));
        for conn in s.conns.values() {
            let _ = conn.tx.send(bytes.clone());
        }
    }

    /// Changes a thread's summary and pushes `thread/updated` to live connections.
    pub fn originate_notification_thread_updated(&self, summary: &ThreadSummary) {
        let mut s = self.lock();
        s.index_changes += 1;
        let token = hird_protocol::SyncToken::new(format!("fake:{}", s.index_changes));
        if let Some(t) = s.threads.get_mut(&summary.id) {
            t.summary = summary.clone();
        }
        let bytes = frame(&Message::notification(
            names::THREAD_UPDATED,
            json!({ "thread": summary, "token": token }),
        ));
        for conn in s.conns.values() {
            let _ = conn.tx.send(bytes.clone());
        }
    }

    /// Audio received on a voice stream (daemon numbering).
    pub fn voice_audio(&self, stream: u32) -> Vec<u8> {
        self.lock()
            .voice_audio
            .get(&stream)
            .cloned()
            .unwrap_or_default()
    }

    pub fn suppress_call_ended(&self) {
        self.lock().suppress_call_ended = true;
    }

    /// Every `voiceCall/*` request received.
    pub fn target_browser_requests(&self) -> Vec<(String, Value)> {
        self.lock().target_browser.clone()
    }

    pub fn call_requests(&self) -> Vec<(String, Value)> {
        self.lock().call_requests.clone()
    }

    /// Hold the next start after the daemon has allocated its stream.
    pub fn hold_voice_start(&self) {
        self.lock().hold_voice_start = true;
    }

    pub fn voice_start_waiting(&self) -> bool {
        self.lock().held_voice_start.is_some()
    }

    pub fn release_voice_start(&self) {
        let mut s = self.lock();
        if let Some((conn_id, reply)) = s.held_voice_start.take()
            && let Some(conn) = s.conns.get(&conn_id)
        {
            let _ = conn.tx.send(frame(&reply));
        }
    }

    /// Every `voice/*` request received.
    pub fn voice_calls(&self) -> Vec<(String, Value)> {
        self.lock().voice_calls.clone()
    }

    /// Sends a daemon-originated request on the live connection; returns its id.
    pub fn originate(&self, method: &str, params: Value) -> Option<i64> {
        let mut s = self.lock();
        s.next_peer_id += 1;
        let id = s.next_peer_id;
        let bytes = frame(&Message::request(RpcId::Number(id), method, params));
        let conn = s.conns.values().next()?;
        conn.tx.send(bytes).ok()?;
        Some(id)
    }

    /// The hub's answer to a request this daemon originated.
    pub fn peer_answer(&self, id: i64) -> Option<Result<Value, ErrorObject>> {
        self.lock().peer_answers.get(&id).cloned()
    }

    /// `mesh/relay` as the daemon's outbox would send it.
    pub fn relay(&self, message: &MeshMessage) -> Option<i64> {
        self.originate(names::MESH_RELAY, json!({ "message": message }))
    }

    // ── Serving ────────────────────────────────────────────────────────────────────────

    fn open(&self) -> Result<Stream, ConnectError> {
        let (hub_side, daemon_side) = tokio::io::duplex(16 * 1024);
        let (tx, rx) = mpsc::unbounded_channel();
        let conn_id = {
            let mut s = self.lock();
            if s.offline {
                return Err(ConnectError::Other(format!("{} is offline", self.name)));
            }
            s.connects += 1;
            s.next_conn += 1;
            let id = s.next_conn;
            s.conns.insert(
                id,
                Conn {
                    tx: tx.clone(),
                    subs: HashSet::new(),
                    abort: None,
                    snapshots: HashMap::new(),
                },
            );
            id
        };
        let me = self.clone();
        let task = tokio::spawn(async move { me.serve(conn_id, daemon_side, tx, rx).await });
        if let Some(conn) = self.lock().conns.get_mut(&conn_id) {
            conn.abort = Some(task.abort_handle());
        }
        let (reader, writer) = tokio::io::split(hub_side);
        Ok(Stream {
            reader: Box::new(reader),
            writer: Box::new(writer),
            child: ChildGuard::none(),
        })
    }

    async fn serve(
        self,
        conn_id: u64,
        stream: tokio::io::DuplexStream,
        tx: mpsc::UnboundedSender<Vec<u8>>,
        mut rx: mpsc::UnboundedReceiver<Vec<u8>>,
    ) {
        let (mut reader, mut writer) = tokio::io::split(stream);
        let mut decoder = hird_protocol::compress::Decoder::new();
        // Fresh with every connection, like the real daemon's.
        let mut encoder: Option<hird_protocol::compress::Encoder> = None;
        let mut buf = vec![0u8; 16 * 1024];
        loop {
            tokio::select! {
                read = reader.read(&mut buf) => {
                    let n = match read { Ok(0) | Err(_) => break, Ok(n) => n };
                    let compressed = {
                        let mut d = FrameDecoder::new();
                        d.push(&buf[..n]);
                        std::iter::from_fn(|| d.next_outer(true).ok().flatten())
                            .filter(|f| matches!(f, hird_protocol::frame::Outer::Compressed(_)))
                            .count() as u64
                    };
                    self.lock().compressed_in += compressed;
                    decoder.push(&buf[..n]);
                    loop {
                        let f = match decoder.next_frame() {
                            Ok(Some(f)) => f,
                            Ok(None) => break,
                            // A broken frame ends the connection, as in the real daemon.
                            Err(_) => { self.lock().conns.remove(&conn_id); return; }
                        };
                        match f {
                            Frame::Message(payload) => {
                                if let Ok(message) = Message::from_json(&payload) {
                                    self.on_message(conn_id, message, &tx);
                                }
                                // Agreed in this `initialize`: the hub may compress after the answer.
                                if let Some(algorithm) = self.lock().compression_by_conn.get(&conn_id) {
                                    decoder.enable(*algorithm);
                                }
                            }
                            Frame::Data { stream, bytes } => {
                                let mut s = self.lock();
                                if let Some(audio) = s.voice_audio.get_mut(&stream.0) {
                                    audio.extend(bytes);
                                } else if let Some(put) = s.hub_host.streams.get_mut(&stream.0) {
                                    put.3.extend(bytes);
                                    if put.3.len() as u64 >= put.1 {
                                        let (name, _, sha, data) = s.hub_host.streams.remove(&stream.0).unwrap();
                                        let message = (sha256_hex(&data) != sha).then(|| "the file does not match the declared SHA-256".to_owned());
                                        if message.is_none() {
                                            s.hub_host.staged.retain(|(n, _)| n != &name);
                                            s.hub_host.staged.push((name, data));
                                        }
                                        let _ = tx.send(frame(&Message::notification(names::HUB_HOST_PUT_COMPLETE, json!({ "stream": stream.0, "message": message }))));
                                    }
                                }
                            }
                        }
                    }
                }
                out = rx.recv() => {
                    let Some(bytes) = out else { break };
                    // An empty write is the marker queued right after an agreeing answer.
                    if bytes.is_empty() {
                        if let Some(algorithm) = self.lock().compression_by_conn.get(&conn_id) {
                            encoder = Some(hird_protocol::compress::Encoder::new(*algorithm, hird_protocol::compress::DAEMON_TO_HUB));
                        }
                        continue;
                    }
                    let bytes = match encoder.as_mut() {
                        Some(encoder) => {
                            let mut wire = Vec::new();
                            if encoder.encode(&bytes, &mut wire).is_err() { break; }
                            self.lock().compressed_out += 1;
                            wire
                        }
                        None => bytes,
                    };
                    if writer.write_all(&bytes).await.is_err() { break; }
                }
            }
        }
        self.lock().conns.remove(&conn_id);
    }

    fn on_message(&self, conn_id: u64, message: Message, tx: &mpsc::UnboundedSender<Vec<u8>>) {
        match message {
            Message::Request { id, method, params } => {
                let mut out = Vec::new();
                if method == names::HUB_HOST_START && self.lock().hub_host.hold_start {
                    let mut s = self.lock();
                    s.hub_host.calls.push((method, params));
                    s.hub_host.held_start = Some((conn_id, id));
                    let watch = s.hub_host.watch.clone();
                    drop(s);
                    let seen: Vec<(String, bool)> = watch
                        .iter()
                        .map(|d| (d.name().to_owned(), d.connected()))
                        .collect();
                    self.lock().hub_host.connected_at_start = seen;
                    return;
                }
                let hold = method == names::THREAD_SUBSCRIBE && self.lock().hold_thread_open
                    .as_ref().is_some_and(|thread| params["threadId"].as_str() == Some(thread.as_str()));
                let outcome = self.on_request(conn_id, &method, params, &mut out);
                let reply = match outcome {
                    Ok(result) => Message::Response { id, result },
                    Err(error) => Message::Error {
                        id: Some(id),
                        error,
                    },
                };
                if hold {
                    self.lock().held_thread_open = Some((conn_id, reply, out));
                    return;
                }
                if method == names::VOICE_START {
                    let mut s = self.lock();
                    if std::mem::take(&mut s.hold_voice_start) {
                        s.held_voice_start = Some((conn_id, reply));
                        return;
                    }
                }
                if method == names::PROJECT_RENAME && self.lock().hold_renames {
                    return;
                }
                if self.lock().silent.contains(&method) {
                    return;
                }
                if matches!(method.as_str(), names::THREAD_LOOKUP | names::MESH_QUERY | names::SEARCH_TEXT) {
                    let mut s = self.lock();
                    if s.hold_mesh_reads {
                        s.held_mesh_reads.push((conn_id, reply));
                        return;
                    }
                }
                let _ = tx.send(frame(&reply));
                if method == names::INITIALIZE && self.lock().compression_by_conn.contains_key(&conn_id) {
                    let _ = tx.send(Vec::new());
                }
                for m in out {
                    let _ = tx.send(frame(&m));
                }
            }
            Message::Response {
                id: RpcId::Number(n),
                result,
            } => {
                self.lock().peer_answers.insert(n, Ok(result));
            }
            Message::Notification { method, params } => {
                self.lock().notes.push((method, params));
            }
            Message::Error {
                id: Some(RpcId::Number(n)),
                error,
            } => {
                self.lock().peer_answers.insert(n, Err(error));
            }
            _ => {}
        }
    }

    /// Answers a request; `out` gets messages to send right after the answer (replayed
    /// events).
    fn on_request(
        &self,
        conn_id: u64,
        method: &str,
        params: Value,
        out: &mut Vec<Message>,
    ) -> Result<Value, ErrorObject> {
        let bad = |e: serde_json::Error| ErrorObject::new(ErrorCode::InvalidParams, e.to_string());
        let mut s = self.lock();
        match method {
            names::THREAD_FAMILY_FORECAST => {
                let params: hird_protocol::ThreadFamilyForecastParams =
                    serde_json::from_value(params).map_err(bad)?;
                s.family_forecasts
                    .get(&params.root)
                    .map(|p| serde_json::to_value(p).unwrap())
                    .ok_or_else(|| ErrorObject::new(ErrorCode::ThreadNotFound, "no fixture family"))
            }
            names::HOUSEKEEPING_RESERVE
            | names::HOUSEKEEPING_RENEW
            | names::THREAD_FAMILY_APPLY
            | names::THREAD_FAMILY_COMMIT_DELETE
            | names::HOUSEKEEPING_RELEASE
            | names::HOUSEKEEPING_STATUS => {
                s.family_calls.push((method.into(), params));
                s.family_answers.get(method).cloned().unwrap_or_else(|| {
                    Err(ErrorObject::new(
                        ErrorCode::InvalidRequest,
                        "this fixture must not mutate a family",
                    ))
                })
            }
            names::TAILNET_ENROLL | names::TAILNET_RELEASE | names::SSH_KEY_REMOVE | names::TAILNET_PROBE => {
                // Answered as set with `set_family_answer`; recorded in `family_calls`.
                s.family_calls.push((method.into(), params));
                s.family_answers.get(method).cloned().unwrap_or_else(|| {
                    Err(ErrorObject::new(ErrorCode::MethodNotFound, format!("{method} is not set up in this fixture")))
                })
            }
            names::INITIALIZE => {
                let p: InitializeParams = serde_json::from_value(params).map_err(bad)?;
                let negotiated =
                    negotiate(dialect::SUPPORTED, p.protocol).map_err(|e| e.to_error_object())?;
                // `s` is this request's lock on the state.
                let agreed = s.compression.filter(|a| p.compression.as_deref().is_some_and(|o| o.iter().any(|n| n == a.name())));
                if let Some(a) = agreed {
                    s.compression_by_conn.insert(conn_id, a);
                }
                let result = InitializeResult {
                    message_chunks: None,
                    compression: agreed.map(|a| a.name().to_owned()),
                    terminal_unavailable_reason: None,
                    features: s.features.clone(),
                    protocol: negotiated.answer(),
                    schema_hash: CURRENT.schema_hash().to_owned(),
                    daemon: DaemonInfo {
                        build: format!("fake-{}", self.name),
                        state_format: 1,
                    },
                    target: TargetFacts {
                        os: "linux".into(),
                        arch: "x86_64".into(),
                        hostname: self.name.clone(),
                        user: "tester".into(),
                        home: TargetPath::new("/home/tester"),
                    },
                };
                Ok(serde_json::to_value(result).unwrap())
            }
            names::PING => Ok(json!({})),
            names::DESKTOP_ENDPOINTS if s.desktop_probe.is_some() => Ok(json!({"endpoints": []})),
            names::DESKTOP_PROBE if s.desktop_probe.is_some() => {
                s.desktop_probe_reads += 1;
                Ok(s.desktop_probe.clone().unwrap())
            }
            names::TARGET_TELEMETRY if s.telemetry.is_some() => {
                s.telemetry_reads += 1;
                Ok(s.telemetry.clone().unwrap_or_default())
            }
            m if m.starts_with("hubHost/") => {
                s.hub_host.calls.push((m.to_owned(), params.clone()));
                match m {
                    names::HUB_HOST_PROBE => {
                        Ok(s.hub_host.probe.clone().unwrap_or_else(default_probe))
                    }
                    names::HUB_HOST_REACH_JUMP => Ok(json!({})),
                    names::HUB_HOST_CHECK_ROUTE => {
                        if let Some((_, reason)) =
                            s.hub_host.fail_route.as_ref().filter(|(needle, _)| {
                                params["command"]
                                    .as_str()
                                    .is_some_and(|cmd| cmd.contains(needle))
                            })
                        {
                            Err(ErrorObject::new(ErrorCode::InternalError, reason))
                        } else {
                            Ok(json!({}))
                        }
                    }
                    names::HUB_HOST_INSTALL => {
                        out.push(Message::notification(names::HUB_HOST_PROGRESS, json!({ "opId": params["opId"], "done": params["size"], "total": params["size"] })));
                        Ok(json!({ "path": "/home/tester/.local/share/hird/bin/hird" }))
                    }
                    names::HUB_HOST_PUT => {
                        let name = params["name"].as_str().unwrap_or_default().to_owned();
                        let size = params["size"].as_u64().unwrap_or(0);
                        let sha = params["sha256"].as_str().unwrap_or_default().to_owned();
                        s.hub_host.next_stream += 1;
                        let stream = 9000 + s.hub_host.next_stream;
                        if let Some((_, message)) =
                            s.hub_host.fail_put.clone().filter(|(n, _)| *n == name)
                        {
                            out.push(Message::notification(
                                names::HUB_HOST_PUT_COMPLETE,
                                json!({ "stream": stream, "message": message }),
                            ));
                        } else if size == 0 {
                            let ok = sha256_hex(&[]) == sha;
                            if ok {
                                s.hub_host.staged.push((name, Vec::new()));
                            }
                            out.push(Message::notification(
                                names::HUB_HOST_PUT_COMPLETE,
                                json!({ "stream": stream, "message": (!ok).then_some("bad hash") }),
                            ));
                        } else {
                            s.hub_host
                                .streams
                                .insert(stream, (name, size, sha, Vec::new()));
                        }
                        Ok(json!({ "stream": stream, "credit": size.max(1) }))
                    }
                    names::HUB_HOST_START => {
                        let seen: Vec<(String, bool)> = s
                            .hub_host
                            .watch
                            .iter()
                            .map(|d| (d.name().to_owned(), d.connected()))
                            .collect();
                        s.hub_host.connected_at_start = seen;
                        Ok(json!({ "armed": true }))
                    }
                    names::HUB_HOST_ABORT => {
                        s.hub_host.streams.clear();
                        Ok(json!({}))
                    }
                    other => Err(ErrorObject::new(
                        ErrorCode::MethodNotFound,
                        format!("fake daemon: unknown method {other}"),
                    )),
                }
            }
            names::VOICE_START | names::VOICE_STOP | names::VOICE_CANCEL => {
                s.voice_calls.push((method.to_owned(), params.clone()));
                match method {
                    names::VOICE_START => {
                        s.next_voice += 1;
                        let stream = 7000 + s.next_voice;
                        s.voice_audio.insert(stream, Vec::new());
                        Ok(
                            json!({ "stream": stream, "initialCredit": 8, "format": { "format": "pcm16le", "sampleRate": 16000, "channels": 1 } }),
                        )
                    }
                    names::VOICE_STOP => {
                        let text = String::from_utf8_lossy(
                            s.voice_audio
                                .get(&(params["stream"].as_u64().unwrap_or(0) as u32))
                                .map_or(&[][..], |a| a),
                        )
                        .into_owned();
                        out.push(Message::notification(
                            names::VOICE_TRANSCRIPT,
                            json!({ "stream": params["stream"], "text": text, "final": true }),
                        ));
                        out.push(Message::notification(
                            names::VOICE_ENDED,
                            json!({ "stream": params["stream"] }),
                        ));
                        Ok(json!({}))
                    }
                    _ => {
                        out.push(Message::notification(
                            names::VOICE_ENDED,
                            json!({ "stream": params["stream"] }),
                        ));
                        Ok(json!({}))
                    }
                }
            }
            names::VOICE_CALL_PRESENCE => {
                s.call_requests.push((method.to_owned(), params));
                Ok(json!({}))
            }
            names::VOICE_CALL_START | names::VOICE_CALL_END => {
                s.call_requests.push((method.to_owned(), params.clone()));
                if method == names::VOICE_CALL_START {
                    let call = format!("call-{}", s.call_requests.len());
                    out.push(Message::notification(
                        names::VOICE_CALL_STATE,
                        json!({ "callId": call, "state": "connecting" }),
                    ));
                    out.push(Message::notification(
                        names::VOICE_CALL_ANSWER,
                        json!({ "callId": call, "sdpAnswer": "v=answer" }),
                    ));
                    out.push(Message::notification(
                        names::VOICE_CALL_STATE,
                        json!({ "callId": call, "state": "active" }),
                    ));
                    Ok(json!({ "callId": call }))
                } else {
                    if !s.suppress_call_ended {
                        out.push(Message::notification(
                            names::VOICE_CALL_STATE,
                            json!({ "callId": params["callId"], "state": "ended" }),
                        ));
                    }
                    Ok(json!({}))
                }
            }
            names::FS_TREE
                if s.features.as_ref().is_some_and(|features| {
                    features.contains(&hird_protocol::Capability::FileView)
                }) =>
            {
                Ok(json!({ "entries": [], "repo": true, "truncated": false }))
            }
            names::PROVIDER_LIST => Ok(json!({ "providers": s.providers })),
            names::PROVIDER_RATE_LIMITS => {
                s.rate_limit_asks
                    .push(params["refresh"].as_bool().unwrap_or(false));
                if s.rate_limits_fail {
                    Err(ErrorObject::new(ErrorCode::InternalError, "the harness could not be read"))
                } else {
                    Ok(json!({ "instances": s.rate_limits }))
                }
            }
            names::THREAD_SYNC => {
                // A full listing, paged by `maxBytes` like the daemon's when it does not fit
                // (an index of thousands of threads); a small index is one page.
                let skip = params["token"]
                    .as_str()
                    .and_then(|t| t.strip_prefix("fakepage:"))
                    .and_then(|n| n.parse::<usize>().ok())
                    .unwrap_or(0);
                let max_bytes = params["maxBytes"].as_u64().map_or(usize::MAX, |n| n as usize);
                let mut changed = Vec::new();
                let mut bytes = 0;
                for t in s.threads.values().skip(skip) {
                    let size = serde_json::to_vec(&t.summary).unwrap().len();
                    if !changed.is_empty() && bytes + size > max_bytes {
                        break;
                    }
                    bytes += size;
                    changed.push(t.summary.clone());
                }
                let next = skip + changed.len();
                let more = next < s.threads.len();
                let token = if more { format!("fakepage:{next}") } else { format!("fake:{}", s.index_changes) };
                let result = ThreadSyncResult {
                    changed,
                    removed: vec![],
                    token: hird_protocol::SyncToken::new(token),
                    more,
                    full: true,
                    stale_instances: vec![],
                };
                Ok(serde_json::to_value(result).unwrap())
            }
            names::THREAD_SUBSCRIBE => {
                let p: ThreadSubscribeParams = serde_json::from_value(params).map_err(bad)?;
                let t = s
                    .threads
                    .get(&p.thread_id)
                    .ok_or_else(|| ErrorObject::new(ErrorCode::ThreadNotFound, "no such thread"))?;
                let head = t.journal.len() as u64;
                let replay = p.epoch == Some(t.epoch) && p.after_seq.is_some_and(|a| a.0 <= head);
                let (mode, logged) = if replay {
                    let after = p.after_seq.map_or(0, |a| a.0);
                    let start = usize::try_from(after).unwrap().saturating_sub(s.replay_overlap);
                    for e in &t.journal[start..] {
                        out.push(Message::notification(
                            names::THREAD_EVENT,
                            serde_json::to_value(e).unwrap(),
                        ));
                    }
                    (
                        SubscribeMode::Replay(SubscribeReplay {
                            epoch: t.epoch,
                            from_seq: Seq(after + 1),
                            head_seq: Seq(head),
                        }),
                        Subscribed::Replay {
                            epoch: t.epoch.0,
                            from: after + 1,
                        },
                    )
                } else {
                    (
                        SubscribeMode::Reset(SubscribeReset {
                            epoch: t.epoch,
                            head_seq: Seq(head),
                        }),
                        Subscribed::Reset { epoch: t.epoch.0 },
                    )
                };
                let result = ThreadSubscribeResult {
                    mode,
                    control: Control::Free,
                    control_holder: None,
                    take_over_blocked: None,
                    active_turn: None,
                    effective: None,
                    context: None,
                    tokens: None,
                    queued: None,
                    hold: None,
                };
                s.subscribes.push((p.thread_id.clone(), logged));
                if let Some(conn) = s.conns.get_mut(&conn_id) {
                    conn.subs.insert(p.thread_id);
                }
                Ok(serde_json::to_value(result).unwrap())
            }
            names::THREAD_WAKE_STOP => {
                let p: hird_protocol::ThreadWakeStopParams = serde_json::from_value(params).map_err(bad)?;
                let t = s.threads.get_mut(&p.thread_id)
                    .ok_or_else(|| ErrorObject::new(ErrorCode::ThreadNotFound, "no such thread"))?;
                if t.summary.wake.as_ref().is_some_and(|w| w.id == p.wake_id) {
                    t.summary.wake = None;
                    let thread = t.summary.clone();
                    s.index_changes += 1;
                    let token = hird_protocol::SyncToken::new(format!("fake:{}", s.index_changes));
                    out.push(Message::notification(names::THREAD_UPDATED, json!({ "thread": thread, "token": token })));
                }
                Ok(json!({}))
            }
            names::THREAD_UNSUBSCRIBE => {
                let id = params
                    .get("threadId")
                    .and_then(Value::as_str)
                    .map(ThreadId::new);
                if let (Some(id), Some(conn)) = (id, s.conns.get_mut(&conn_id)) {
                    conn.subs.remove(&id);
                }
                Ok(json!({}))
            }
            names::THREAD_READ => {
                let p: ThreadReadParams = serde_json::from_value(params).map_err(bad)?;
                let page = s.page_items;
                let (snap_id, offset) = match &p.cursor {
                    Some(c) => {
                        let (a, b) = c.as_str().split_once(':').unwrap();
                        (a.parse::<u64>().unwrap(), b.parse::<usize>().unwrap())
                    }
                    None => {
                        let t = s.threads.get(&p.thread_id).ok_or_else(|| {
                            ErrorObject::new(ErrorCode::ThreadNotFound, "no such thread")
                        })?;
                        let snapshot = (
                            t.items.iter().rev().cloned().collect::<Vec<_>>(),
                            JournalPosition {
                                epoch: t.epoch,
                                seq: Seq(t.journal.len() as u64),
                            },
                        );
                        s.next_snapshot += 1;
                        let id = s.next_snapshot;
                        s.conns
                            .get_mut(&conn_id)
                            .unwrap()
                            .snapshots
                            .insert(id, snapshot);
                        (id, 0)
                    }
                };
                let (items, position) = s.conns[&conn_id].snapshots[&snap_id].clone();
                let end = (offset + page).min(items.len());
                let cursor = (end < items.len())
                    .then(|| hird_protocol::PageCursor::new(format!("{snap_id}:{end}")));
                let result = ThreadReadResult {
                    items: items[offset..end].to_vec(),
                    position,
                    cursor,
                    newer_cursor: None,
                    continues_turn: None,
                    prompts: None,
                    required_items: None,
                    uploads: vec![],
                    context: None,
                };
                Ok(serde_json::to_value(result).unwrap())
            }
            names::INBOX_LIST => Ok(json!({ "requests": s.inbox, "channels": s.channels })),
            names::INBOX_RESPOND => {
                let p: hird_protocol::InboxRespondParams =
                    serde_json::from_value(params).map_err(bad)?;
                let Some(at) = s.inbox.iter().position(|r| {
                    r.request_id == p.request_id && r.state == hird_protocol::RequestState::Pending
                }) else {
                    return Err(ErrorObject::new(
                        ErrorCode::RequestNotPending,
                        "already answered",
                    ));
                };
                let mut request = s.inbox.remove(at);
                request.state = hird_protocol::RequestState::Resolved;
                s.inbox_answers.push(p);
                out.push(Message::notification(
                    names::INBOX_UPDATED,
                    json!({ "request": request }),
                ));
                Ok(json!({}))
            }
            names::REQUEST_DISMISS => {
                s.request_dismissals
                    .push(serde_json::from_value(params).map_err(bad)?);
                Ok(json!({}))
            }
            names::REQUEST_RESPOND => {
                s.request_answers
                    .push(serde_json::from_value(params).map_err(bad)?);
                Ok(json!({}))
            }
            names::THREAD_ACK => {
                let p: ThreadAckParams = serde_json::from_value(params).map_err(bad)?;
                s.acks.push(p);
                Ok(json!({}))
            }
            names::MESH_ROSTER => {
                s.rosters.push(serde_json::from_value(params).map_err(bad)?);
                Ok(json!({}))
            }
            names::MESH_RECEIPT => {
                s.receipts
                    .push(serde_json::from_value(params).map_err(bad)?);
                Ok(json!({}))
            }
            names::MESH_DELIVER => {
                let p: MeshDeliverParams = serde_json::from_value(params).map_err(bad)?;
                if s.deliver_fails {
                    return Err(ErrorObject::new(ErrorCode::InternalError, "disk full"));
                }
                s.deliver_calls.push(p.message.clone());
                if !s.mailbox.iter().any(|m| m.id == p.message.id) {
                    s.mailbox.push(p.message);
                }
                let receipt = Receipt {
                    status: ReceiptStatus::Delivered,
                    reason: None,
                    detail: None,
                    handling: None,
                };
                Ok(json!({ "receipt": receipt }))
            }
            names::PROJECT_LIST => Ok(json!({ "projects": s.projects })),
            names::PROJECT_RENAME => {
                let p: hird_protocol::ProjectRenameParams = serde_json::from_value(params).map_err(bad)?;
                s.project_renames.push(p.clone());
                if s.hold_renames {
                    return Ok(Value::Null);
                }
                let Some(project) = s.projects.iter_mut().find(|x| x.id == p.project_id) else {
                    return Err(ErrorObject::new(ErrorCode::InvalidParams, "no such project"));
                };
                project.name = p.name;
                project.renamed_at = Some(hird_protocol::Timestamp::new("2026-12-17T12:00:00Z"));
                let project = project.clone();
                let update = frame(&Message::notification(names::PROJECT_UPDATED, json!({ "projects": s.projects })));
                for c in s.conns.values() {
                    let _ = c.tx.send(update.clone());
                }
                Ok(json!({ "project": project }))
            }
            names::THREAD_SET_MODE => {
                s.mode_changes
                    .push(serde_json::from_value(params).map_err(bad)?);
                Ok(json!({}))
            }
            names::THREAD_KEEP => {
                let p: hird_protocol::ThreadKeepParams =
                    serde_json::from_value(params).map_err(bad)?;
                s.keeps.push(p.thread_ids);
                Ok(json!({}))
            }
            names::DISCOVERY_CAPS => Ok(json!({ "caps": s.caps.clone().unwrap_or_default() })),
            names::SEARCH_TEXT => {
                s.searches.push(params);
                s.text_page.clone().ok_or_else(|| ErrorObject::new(ErrorCode::InternalError, "private index error"))
            }
            names::THREAD_LOOKUP => {
                let p: hird_protocol::ThreadLookupParams =
                    serde_json::from_value(params).map_err(bad)?;
                s.lookups.push(p.id.clone());
                let found: Vec<ThreadSummary> = s
                    .hidden
                    .iter()
                    .filter(|t| {
                        t.id.as_str() == p.id || t.native_id.as_deref() == Some(p.id.as_str())
                    })
                    .cloned()
                    .collect();
                Ok(json!({ "threads": found }))
            }
            names::MESH_USAGE => {
                let p: hird_protocol::MeshUsageParams =
                    serde_json::from_value(params).map_err(bad)?;
                s.usage_reports.push(p);
                Ok(json!({ "exhausted": s.usage_exhausted }))
            }
            names::MESH_QUERY => {
                s.queries += 1;
                let query = params.get("query").cloned().unwrap_or(Value::Null);
                s.last_query = Some(query.clone());
                // A clone query (cross-machine-projects): its status, the chunk counted as received.
                if let Some(tool) = query["tool"].as_str().filter(|t| t.starts_with("clone") && *t != "cloneCheck") {
                    let received = query["offset"].as_u64().unwrap_or(0)
                        + query["data"].as_str().map_or(0, |d| (d.len() / 4 * 3) as u64);
                    return Ok(json!({ "tool": tool, "opId": query["opId"], "state": "needsBundle", "received": received }));
                }
                Ok(
                    serde_json::to_value(MeshQueryResult::ListThreads(ListThreadsReply {
                        threads: vec![],
                        ..Default::default()
                    }))
                    .unwrap(),
                )
            }
            other if other.starts_with("dashboard/") => {
                s.dashboard_calls.push((other.to_owned(), params.clone()));
                let thread = params["thread"].as_str().unwrap_or_default().to_owned();
                match other {
                    names::DASHBOARD_LIST => Ok(json!({ "dashboards": s.dashboards })),
                    names::DASHBOARD_WATCH | names::DASHBOARD_GET => s
                        .dashboard_snapshots
                        .get(&thread)
                        .cloned()
                        .ok_or_else(|| ErrorObject::new(ErrorCode::ThreadNotFound, "no such dashboard")),
                    _ => Ok(json!({})),
                }
            }
            other if other.starts_with("targetBrowser/") => {
                s.target_browser.push((other.to_owned(), params));
                Ok(json!({}))
            }
            other => Err(ErrorObject::new(
                ErrorCode::MethodNotFound,
                format!("fake daemon: unknown method {other}"),
            )),
        }
    }
}

fn apply(items: &mut Vec<Item>, event: &ThreadEvent) {
    let upsert =
        |items: &mut Vec<Item>, item: &Item| match items.iter_mut().find(|i| i.id == item.id) {
            Some(existing) => *existing = item.clone(),
            None => items.push(item.clone()),
        };
    match event {
        ThreadEvent::ItemStarted(e) | ThreadEvent::ItemCompleted(e) => upsert(items, &e.item),
        ThreadEvent::ItemUpdated(ItemUpdatedEvent { item, .. }) => upsert(items, item),
        ThreadEvent::RequestChanged(e) => {
            if let Some(item) = items.iter_mut().find(|i| i.id == e.item_id)
                && let ItemBody::Request(request) = &mut item.body
            {
                request.state = e.state.clone();
                request.resolution = e.resolution.clone();
                if e.dismissible.is_some() || e.state != hird_protocol::RequestState::Pending {
                    request.dismissible = e.dismissible;
                }
                if e.dismiss_stops_turn.is_some() || e.state != hird_protocol::RequestState::Pending {
                    request.dismiss_stops_turn = e.dismiss_stops_turn;
                }
            }
        }
        ThreadEvent::ItemDelta(d) => {
            if let Some(Item {
                body: ItemBody::AgentMessage(m),
                ..
            }) = items.iter_mut().find(|i| i.id == d.item_id)
            {
                m.text.push_str(&d.delta);
            }
        }
        _ => {}
    }
}

impl Connector for FakeDaemon {
    fn connect<'a>(&'a self, _ctx: &'a ConnectCtx) -> BoxFuture<'a, Result<Stream, ConnectError>> {
        Box::pin(async move { self.open() })
    }

    fn describe(&self) -> String {
        format!("fake daemon {}", self.name)
    }
}
