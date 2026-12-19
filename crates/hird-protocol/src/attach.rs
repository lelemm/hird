//! The attach protocol: window ⇄ hub (docs/10-agent-mesh.md#the-hub).
//!
//! The window and the hub are always the same build — they exchange builds in `hub/hello`,
//! and a newer window replaces an older hub (`hub/shutdown`) while an older window is told to
//! update — so this protocol has **no dialects and no versions**. It uses the same frames and
//! JSON-RPC shapes as the HIRD protocol ([`crate::frame`], [`crate::rpc::Message`]).
//!
//! HIRD protocol traffic to and from a target travels in a routing envelope: the window sends
//! `hub/request` naming a target; the hub sends the inner request on that target's
//! connection (through that connection's dialect) and answers with the target's result in
//! current shape. Notifications from a target reach the window as `hub/notification`.
//!
//! This is deliberately minimal; the hub and window packages refine it.

pub mod project_icons;
pub use project_icons::*;
pub mod desktop;
mod desktop_relay;
pub use desktop_relay::*;
mod tailnet;
pub use tailnet::*;
pub use desktop::*;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::macros::{open_enum, open_union};
use crate::types::{ClientId, Empty, TargetId, TargetName};

/// The UI state key for submitted composer messages.
pub const COMPOSER_HISTORY: &str = "composerHistory";
/// The most recent messages eligible for composer recall.
pub const COMPOSER_HISTORY_LIMIT: usize = 10;
/// The maximum size in UTF-8 bytes of a message eligible for composer recall.
pub const COMPOSER_HISTORY_ENTRY_BYTES: usize = 16 * 1024;

/// Keep recall exact and bound both saved and legacy history.
pub fn history_entry(text: &str) -> bool {
    text.len() <= COMPOSER_HISTORY_ENTRY_BYTES && !text.trim().is_empty()
}

/// Read the newest valid entries from a stored history list.
pub fn history_entries(value: &Value) -> impl Iterator<Item = &str> {
    value.as_array().into_iter().flatten().filter_map(Value::as_str)
        .filter(|text| history_entry(text)).take(COMPOSER_HISTORY_LIMIT)
}

/// Append one newly submitted message to the hub's stored composer history.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComposerHistoryPush {
    pub op_id: crate::OpId,
    pub text: String,
}

/// A pending request as identified across targets and windows.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestLocation {
    pub target: TargetId,
    pub thread_id: crate::ThreadId,
    pub request_id: crate::RequestId,
}

/// Destination for a desktop action. A rejected or uncertain answer opens the card with
/// the original error so that no answer is silently retried.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NotificationOpen {
    pub location: RequestLocation,
    pub item_id: crate::ItemId,
    pub error: Option<String>,
}

/// The hub's request reminder as a list, for a client that draws its own notifications (the
/// Android client, P355): exactly the unseen requests the desktop reminder counts, oldest
/// first, with the decisions the toast offers. Sent as `hub/notifications/requests` to clients
/// that asked with `hub/notifications/subscribe`, and as that method's answer.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestFeed {
    /// Changes whenever the list or an entry changes; an answer names the revision it saw.
    pub revision: u64,
    pub items: Vec<RequestFeedItem>,
}

/// `hub/notifications/requestsPatch` (P620): a [`RequestFeed`] change for a client that holds
/// revision `base`. Applied with [`RequestFeed::apply`]; a client that holds another revision
/// subscribes again (`hub/notifications/subscribe` answers the whole list).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestFeedPatch {
    pub base: u64,
    pub revision: u64,
    /// Entries that are new or changed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub set: Vec<RequestFeedItem>,
    /// Entries that left the list.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remove: Vec<RequestLocation>,
}

impl RequestFeed {
    /// Applies `patch` if this is its base: removed entries go, a changed entry is replaced in
    /// place, a new one is added at the end, and the list is then ordered by `createdMs`
    /// (stable). False, and nothing changes, when this list is not the patch's base.
    pub fn apply(&mut self, patch: &RequestFeedPatch) -> bool {
        if self.revision != patch.base {
            return false;
        }
        self.items.retain(|i| !patch.remove.contains(&i.location));
        for item in &patch.set {
            match self.items.iter_mut().find(|i| i.location == item.location) {
                Some(old) => *old = item.clone(),
                None => self.items.push(item.clone()),
            }
        }
        self.items.sort_by_key(|i| i.created_ms);
        self.revision = patch.revision;
        true
    }

    /// The patch from this list to `next`, or `None` when applying it would not give exactly
    /// `next` (an entry that moved), so the whole list must be sent.
    pub fn diff(&self, next: &RequestFeed) -> Option<RequestFeedPatch> {
        let patch = RequestFeedPatch {
            base: self.revision,
            revision: next.revision,
            set: next.items.iter().filter(|i| !self.items.contains(i)).cloned().collect(),
            remove: self.items.iter().map(|i| &i.location).filter(|l| !next.items.iter().any(|i| &i.location == *l)).cloned().collect(),
        };
        let mut check = self.clone();
        (check.apply(&patch) && check.items == next.items).then_some(patch)
    }
}

/// One unseen request of a [`RequestFeed`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestFeedItem {
    pub location: RequestLocation,
    /// The request's journal item (where Open lands).
    pub item_id: crate::ItemId,
    /// The thread's title as the hub knows it (a worker that is no list row included).
    pub worker: String,
    /// `Approval`, `Question`, `Form`, `Login` or `Request`.
    pub kind: String,
    /// A short title (at most 64 characters).
    pub title: String,
    /// Present only for a tool approval with a plain allow and deny.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decisions: Option<FeedDecisions>,
    /// When the request was made (Unix milliseconds).
    pub created_ms: i64,
}

/// How the request reminder names a pending request: its kind (`Approval`, `Question`,
/// `Form`, `Login`, `Request`), a one-line title of at most 64 characters, and the ids of a
/// plain allow and deny when it offers both (an approval the toast and the feed can answer).
/// Shared by the hub and the demo hub so both describe a request alike.
pub fn reminder_entry(r: &crate::RequestItem) -> (&'static str, String, Option<(String, String)>) {
    use crate::{DecisionKind, RequestBody};
    let (kind, title, decisions) = match &r.body {
        RequestBody::Approval(a) => {
            let plain = |kind| a.decisions.iter().find(|d| d.kind == kind && !d.accepts_reason).map(|d| d.id.clone());
            let title = if a.details.as_ref().and_then(|d| d["kind"].as_str()) == Some("writeStdin") {
                "Send input to a running command".into()
            } else if a.command.is_some() {
                "Run a command".into()
            } else {
                a.title.clone()
            };
            ("Approval", title, plain(DecisionKind::Allow).zip(plain(DecisionKind::Deny)))
        }
        RequestBody::Form(form) if form.schema.as_ref().is_some_and(|s| s["url"].is_string()) => ("Login", form.message.clone(), None),
        RequestBody::Form(f) => ("Form", f.message.clone(), None),
        RequestBody::Question(q) => ("Question", q.questions.first().map_or_else(|| "Agent question".into(), |q| q.text.clone()), None),
        RequestBody::Dialog(d) => ("Dialog", d.title.clone(), None),
        _ => ("Request", "Input needed".into(), None),
    };
    (kind, one_line(&title, 64), decisions)
}

/// `value` on one line of at most `limit` characters (whitespace collapsed, `…` when cut).
pub fn one_line(value: &str, limit: usize) -> String {
    let mut words = value.split_whitespace();
    let first = words.next().unwrap_or_default();
    let mut chars = first.chars().chain(words.flat_map(|word| std::iter::once(' ').chain(word.chars())));
    let mut short: String = chars.by_ref().take(limit).collect();
    if chars.next().is_some() {
        short.pop();
        short.push('…');
    }
    short
}

/// The decision ids behind a feed entry's Allow once and Deny.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedDecisions {
    pub allow: String,
    pub deny: String,
}

/// `hub/notifications/respond`: what the user did on one feed entry. With no decision it is
/// the toast's Open (the entry is marked seen; the client opens it). Refused when `revision`
/// is not the current one, so a list that changed under the user's finger is never answered.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedRespondParams {
    pub revision: u64,
    pub location: RequestLocation,
    /// `allow` or `deny`; absent for Open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<String>,
}

/// Hub-owned desktop notification preferences.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct NotificationSettings {
    pub enabled: bool,
    pub sound: bool,
    pub sound_choice: NotificationSound,
    pub include_questions: bool,
}

impl Default for NotificationSettings {
    fn default() -> Self {
        Self { enabled: true, sound: true, sound_choice: NotificationSound::Reminder, include_questions: true }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum NotificationSound { Reminder, Default }

/// An omitted action is a legacy Decline. This request does not schedule a callback.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AgentCallAction {
    #[default]
    Decline,
    CallBackIn15Minutes,
    CallBackIn30Minutes,
    CallBackIn60Minutes,
    UserWillCallBackLater,
    Unavailable,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentCallDismissParams {
    pub id: String,
    #[serde(default)]
    pub action: AgentCallAction,
}

/// Every attach method name.
pub mod names {
    pub const PROJECT_ICON_GENERATE: &str = "hub/projectIcon/generate";
    pub const PROJECT_ICON_SET_GENERATOR: &str = "hub/projectIcon/setGenerator";
    pub const PROJECT_ICON_PROGRESS: &str = "hub/projectIcon/progress";
    pub const PROJECT_ICON_LIST: &str = "hub/projectIcon/list";
    pub const PROJECT_ICON_CHANGED: &str = "hub/projectIcon/changed";
    pub const PROJECT_ICON_FILE_BEGIN: &str = "hub/projectIcon/fileBegin";
    pub const PROJECT_ICON_FILE_CHUNK: &str = "hub/projectIcon/fileChunk";
    pub const PROJECT_ICON_FILE_END: &str = "hub/projectIcon/fileEnd";
    pub const PROJECT_ICON_USE: &str = "hub/projectIcon/use";
    pub const PROJECT_ICON_REMOVE: &str = "hub/projectIcon/remove";
    pub const PROJECT_ICON_DISMISS_ALTERNATIVE: &str = "hub/projectIcon/dismissAlternative";
    pub const PROJECT_ICON_CANCEL: &str = "hub/projectIcon/cancel";
    pub const PROJECT_ICON_STATUS: &str = "hub/projectIcon/status";
    pub const PROJECT_ICON_READ: &str = "hub/projectIcon/read";

    /// Window → hub: every target's inbox ([`super::InboxListResult`]).
    pub const INBOX_LIST: &str = "hub/inbox/list";
    /// Hub → window notification: one target's whole inbox changed ([`super::TargetInbox`]).
    pub const INBOX_CHANGED: &str = "hub/inbox/changed";
    /// Window → hub. The pending cards actually visible in this focused window.
    pub const NOTIFICATIONS_VISIBLE: &str = "hub/notifications/visible";
    /// Hub → window. Open a notification at its exact request.
    pub const NOTIFICATIONS_OPEN: &str = "hub/notifications/open";
    /// Window → hub. Receive the request reminder's list ([`super::RequestFeed`]) now and
    /// whenever it changes.
    pub const NOTIFICATIONS_SUBSCRIBE: &str = "hub/notifications/subscribe";
    /// Hub → window. The request reminder's list changed ([`super::RequestFeed`]).
    pub const NOTIFICATIONS_REQUESTS: &str = "hub/notifications/requests";
    /// Hub → a window that asked for `requestFeedPatches` in its hello: the request reminder's
    /// list changed, as the entries added, changed and removed ([`super::RequestFeedPatch`],
    /// P620).
    pub const NOTIFICATIONS_REQUESTS_PATCH: &str = "hub/notifications/requestsPatch";
    /// Hub → an activityCounts subscriber (P711). A complete, coalesced snapshot.
    pub const NOTIFICATIONS_ACTIVITY: &str = "hub/notifications/activity";
    /// Window → hub. Answer or open one feed entry ([`super::FeedRespondParams`]).
    pub const NOTIFICATIONS_RESPOND: &str = "hub/notifications/respond";
    /// Hub → a window that subscribed to the request feed: a thread the user asked about
    /// finished ([`super::FinishedNotice`], P629). Sent at once, also to a window in the
    /// background; nothing else about finished threads is.
    pub const NOTIFICATIONS_FINISHED: &str = "hub/notifications/finished";
    /// Terminal open on the selected target.
    pub const TERMINAL_OPEN: &str = "hub/terminal/open";
    /// Terminal attach on the selected target.
    pub const TERMINAL_ATTACH: &str = "hub/terminal/attach";
    /// Terminal resize on the selected target.
    pub const TERMINAL_RESIZE: &str = "hub/terminal/resize";
    /// Terminal close on the selected target.
    pub const TERMINAL_CLOSE: &str = "hub/terminal/close";
    /// Terminal shells on the selected target.
    pub const TERMINAL_SHELLS: &str = "hub/terminal/shells";
    /// Terminal list on the selected target.
    pub const TERMINAL_LIST: &str = "hub/terminal/list";
    /// Terminal title on the selected target.
    pub const TERMINAL_TITLE: &str = "hub/terminal/title";
    /// Terminal exited on the selected target.
    pub const TERMINAL_EXITED: &str = "hub/terminal/exited";
    /// Terminal rename on the selected target (P343).
    pub const TERMINAL_RENAME: &str = "hub/terminal/rename";
    /// Terminal renamed on the selected target (P343).
    pub const TERMINAL_RENAMED: &str = "hub/terminal/renamed";
    /// Window → hub. Start a dictation for a composer ([`HubVoiceStartParams`] →
    /// [`HubVoiceStartResult`]): the hub chooses the transcriber
    /// ([`crate::transcription::choose`]) and answers with it and a hub-local stream. Audio
    /// follows as data frames on that stream, under credit (docs/plan/voice.md).
    pub const VOICE_START: &str = "hub/voice/start";
    /// Window → hub. No more audio: the final transcript and `hub/voice/ended` follow.
    pub const VOICE_STOP: &str = "hub/voice/stop";
    /// Window → hub. Drop the dictation and its words; `hub/voice/ended` follows.
    pub const VOICE_CANCEL: &str = "hub/voice/cancel";
    /// Hub → the window that started it. A dictation's whole text so far.
    pub const VOICE_TRANSCRIPT: &str = "hub/voice/transcript";
    /// Hub → the window that started it. The dictation is over; its stream is closed.
    pub const VOICE_ENDED: &str = "hub/voice/ended";
    /// Window → hub. Start a voice call ([`super::TargetVoiceCall`]`<VoiceCallStartParams>` →
    /// `VoiceCallStartResult`; docs/plan/voice-call.md).
    pub const VOICE_CALL_START: &str = "hub/voiceCall/start";
    /// Window → hub. End a voice call; `hub/voiceCall/state ended` follows.
    pub const VOICE_CALL_END: &str = "hub/voiceCall/end";
    /// Window → hub. Release the media peer but retain the call for a bounded grace period.
    pub const VOICE_CALL_PAUSE: &str = "hub/voiceCall/pause";
    /// Actual desktop interaction; background refresh does not send this.
    pub const USER_ACTIVITY: &str = "hub/userActivity";
    /// Hub → selected Android window: an incoming call, or null to withdraw it.
    pub const AGENT_CALL_INCOMING: &str = "hub/voiceCall/incoming";
    /// Window → hub: Answer was tapped. Reserve the invitation while preparing the offer.
    pub const AGENT_CALL_ANSWER: &str = "hub/voiceCall/answerIncoming";
    /// Window → hub: decline or dismiss the matching incoming invitation.
    pub const AGENT_CALL_DISMISS: &str = "hub/voiceCall/dismissIncoming";

    /// Window → hub. The replacement media peer is connected.
    pub const VOICE_CALL_READY: &str = "hub/voiceCall/ready";
    /// Window → hub. Request the current resumable-call snapshot.
    pub const VOICE_CALL_LIST: &str = "hub/voiceCall/list";
    /// Hub → windows. Full snapshot of interrupted calls, without SDP or transcript.
    pub const VOICE_CALL_RESUMABLE: &str = "hub/voiceCall/resumable";
    /// Hub → the starting window. The SDP answer.
    pub const VOICE_CALL_ANSWER: &str = "hub/voiceCall/answer";
    /// Hub → the starting window. The call's state; `ended` is the last message.
    pub const VOICE_CALL_STATE: &str = "hub/voiceCall/state";
    /// Hub → the starting window. What is being said.
    pub const VOICE_CALL_TRANSCRIPT: &str = "hub/voiceCall/transcript";
    /// Read the hub-owned skill catalog.
    pub const CATALOG_SKILLS: &str = "hub/catalog/skills";
    /// Create or edit a user-owned skill.
    pub const CATALOG_SKILL_SAVE: &str = "hub/catalog/skill/save";
    /// Remove a user-owned skill or override.
    pub const CATALOG_SKILL_REMOVE: &str = "hub/catalog/skill/remove";
    /// A catalog edit was committed.
    pub const CATALOG_SKILLS_CHANGED: &str = "hub/catalog/skillsChanged";
    /// Hub → window theme request.
    pub const THEME_CALL: &str = "hub/theme/call";
    /// Hub → window browser request.
    pub const BROWSER_HOST: &str = "hub/browser/host";
    pub const BROWSER_HOST_CHANGED: &str = "hub/browser/hostChanged";
    pub const BROWSER_CALL: &str = "hub/browser/call";
    /// Window → hub. Watch one dashboard (`HubDashboardWatchParams`); answers its
    /// `DashboardSnapshot`. Watching another replaces it (docs/19-dashboards.md).
    pub const DASHBOARD_WATCH: &str = "hub/dashboard/watch";
    /// Window → hub. Stop watching (`HubDashboardWatchParams`).
    pub const DASHBOARD_UNWATCH: &str = "hub/dashboard/unwatch";
    /// Hub → window. Changed metrics of the watched dashboard (`HubDashboardDelta`).
    pub const DASHBOARD_DELTA: &str = "hub/dashboard/delta";
    /// Hub → window. The watched dashboard's new spec (`HubDashboardSpec`).
    pub const DASHBOARD_SPEC: &str = "hub/dashboard/spec";
    /// Preview listener management.
    pub const PREVIEW_PROXY: &str = "hub/preview/proxy";
    /// Window → hub. A tunnel to the target over this attach connection (P380).
    pub const PREVIEW_TUNNEL: &str = "hub/preview/tunnel";
    /// Either way. A tunnel over the attach connection closed.
    pub const PREVIEW_TUNNEL_CLOSE: &str = "hub/preview/tunnelClose";
    /// Preview listener management.
    pub const PREVIEW_PROXY_CLOSE: &str = "hub/preview/proxyClose";
    /// Preview listener management.
    pub const PREVIEW_OPEN: &str = "hub/preview/open";
    /// Preview listener management.
    pub const PREVIEW_CLOSE: &str = "hub/preview/close";
    /// Preview listener management.
    pub const PREVIEW_LIST: &str = "hub/preview/list";
    /// Desktops (docs/18-desktop.md, P698). Window → hub: the hub's desktops.
    pub const DESKTOP_LIST: &str = "hub/desktop/list";
    /// Change observation on the next session, without interrupting this one.
    pub const DESKTOP_OBSERVE_TEAMS: &str = "hub/desktop/observeTeams";
    /// Off, observe or calls on the next session; only on hubs whose entries carry `teamsCalls`.
    pub const DESKTOP_TEAMS_MODE: &str = "hub/desktop/teamsMode";
    /// Hub → every window: one desktop changed or was removed.
    pub const DESKTOP_CHANGED: &str = "hub/desktop/changed";
    /// Hub → one window: its picture stream now shows another entry's session (the same
    /// machine reached another way); the window selects that entry.
    pub const DESKTOP_MOVED: &str = "hub/desktop/moved";
    /// Hub → one opted-in window: cursor state, independent of pictures.
    pub const DESKTOP_POINTER: &str = "hub/desktop/pointer";
    /// Window → hub: probe and save a typed address (`DesktopRef`), or refresh one.
    pub const DESKTOP_ADD: &str = "hub/desktop/add";
    /// Window → hub: forget a saved desktop and its pin (`DesktopRef`).
    pub const DESKTOP_REMOVE: &str = "hub/desktop/remove";
    /// Window → hub: show a desktop here, starting its session if needed.
    pub const DESKTOP_OPEN: &str = "hub/desktop/open";
    /// Window → hub: a sign-in step's answer. A secret method (it may carry a password).
    pub const DESKTOP_ANSWER: &str = "hub/desktop/answer";
    /// Window → hub (interactive): input on an open desktop.
    pub const DESKTOP_INPUT: &str = "hub/desktop/input";
    /// Window → hub: this client's area changed.
    pub const DESKTOP_RESIZE: &str = "hub/desktop/resize";
    /// Window → hub: the last picture is drawn; send the next.
    pub const DESKTOP_FRAME_ACK: &str = "hub/desktop/frameAck";
    /// Window → hub: this client no longer shows it (its stream closes).
    pub const DESKTOP_HIDE: &str = "hub/desktop/hide";
    /// Window → hub: end the desktop's session now (`DesktopRef`).
    pub const DESKTOP_DISCONNECT: &str = "hub/desktop/disconnect";
    /// Window → hub: a browser cast's pictures as a desktop picture stream (P748).
    pub const TARGET_BROWSER_PICTURES: &str = "hub/targetBrowser/pictures";
    /// Window → hub, first message: exchange builds.
    pub const HELLO: &str = "hub/hello";
    /// Hub → a window that offered compression in its hello, sent plain right before the hello
    /// answer: `{ algorithm }`. Every frame after it may be compressed, the answer included
    /// (docs/03-protocol.md#compressed-frames). `HubClient` consumes it.
    pub const COMPRESSION: &str = "hub/compression";
    /// Hub → a window that asked for `indexPatches` in its hello: the fields of one thread
    /// summary that changed ([`super::IndexPatch`], P619).
    pub const INDEX_PATCH: &str = "hub/index/patch";
    /// Window → hub: the summary of one thread as the hub last sent it, the base of its next
    /// patch ([`super::ThreadRef`] → [`super::IndexGetResult`], P619). For a patch that did
    /// not apply.
    pub const INDEX_GET: &str = "hub/index/get";
    /// Window → hub: whole summaries of some threads, for rows a packed listing sent lean
    /// ([`super::IndexRowsParams`] → [`super::IndexRowsResult`], P619).
    pub const INDEX_ROWS: &str = "hub/index/rows";
    /// Window → hub: this client is in the background or back in the foreground
    /// ([`super::ClientVisibilityParams`] → [`super::ClientVisibilityResult`], P619).
    pub const CLIENT_VISIBILITY: &str = "hub/client/visibility";
    /// Window → hub: `{}` → `{}`, answered at once, before or after the hello, by any build
    /// (P618). A client probes a link it is waiting on with it; any reply proves the link, an
    /// older hub's `method_not_found` included.
    pub const PING: &str = "hub/ping";
    /// Window → hub: store one submission in the shared composer history.
    pub const COMPOSER_HISTORY_PUSH: &str = "hub/composer/historyPush";
    /// Window → hub: ask an older hub to checkpoint its relay queue and exit.
    pub const SHUTDOWN: &str = "hub/shutdown";
    /// Client over Tailscale → hub, frozen: install a newer HIRD build on the hub's computer
    /// ([`super::HostUpdateParams`] → [`super::HostUpdateResult`]).
    pub const UPDATE_REQUEST: &str = "hub/update/request";
    /// Hub → clients, frozen: [`super::HostUpdateProgress`].
    pub const UPDATE_PROGRESS: &str = "hub/update/progress";
    /// Client → hub: list transfer targets and their eligibility ([`super::HubTransferCandidatesResult`]).
    pub const TRANSFER_CANDIDATES: &str = "hub/transfer/candidates";
    /// Client → hub: decide whether to proceed despite route failures.
    pub const TRANSFER_CONFIRM: &str = "hub/transfer/confirm";
    /// Client → hub: accept a transfer attempt ([`super::HubTransferStartParams`]).
    pub const TRANSFER_START: &str = "hub/transfer/start";
    /// Hub → clients: [`super::HubTransferProgress`].
    pub const TRANSFER_PROGRESS: &str = "hub/transfer/progress";
    /// Hub → clients: attach to the hub's new address ([`super::HubMoved`]).
    pub const MOVED: &str = "hub/moved";
    /// Window → hub: the hub's own tailnet node and the machines of its login that no target
    /// uses yet ([`super::HubTailnetMachinesResult`]).
    pub const TAILNET_MACHINES: &str = "hub/tailnet/machines";
    /// Window → hub: **Use Tailscale** on a connected SSH target
    /// ([`super::HubTailnetSwitchParams`] → [`super::HubTailnetSwitchResult`]).
    pub const TAILNET_SWITCH: &str = "hub/tailnet/switch";
    /// Window → hub: **Add machine…** through one short SSH session
    /// ([`super::HubTailnetAddParams`] → [`super::HubTailnetAddResult`]).
    pub const TAILNET_ADD: &str = "hub/tailnet/add";
    /// Window → hub: **Remove** a tailnet target, releasing it first when connected
    /// ([`super::HubTailnetRemoveParams`] → [`super::HubTailnetRemoveResult`]).
    pub const TAILNET_REMOVE: &str = "hub/tailnet/remove";
    /// Hub → windows: a step of a tailnet operation began ([`super::HubTailnetProgress`]).
    pub const TAILNET_PROGRESS: &str = "hub/tailnet/progress";
    /// Window → hub: forget a tailnet operation the hub's stop interrupted, once the user has
    /// read it ([`super::HubTailnetDismissParams`]).
    pub const TAILNET_DISMISS: &str = "hub/tailnet/dismiss";
    /// Window → hub: the read-only check of **Move to Tailscale**: every SSH target probed over
    /// its live connection, grouped by machine
    /// ([`super::HubTailnetPlanParams`] → [`super::HubTailnetPlanResult`]).
    pub const TAILNET_PLAN: &str = "hub/tailnet/plan";
    /// Window → hub: **Move to Tailscale**: move the chosen SSH targets, one machine at a time
    /// ([`super::HubTailnetMigrateParams`] → [`super::HubTailnetMigration`]). The run belongs to
    /// the hub; it answers at once and goes on.
    pub const TAILNET_MIGRATE: &str = "hub/tailnet/migrate";
    /// Window → hub: go on after the first machine failed ([`super::HubTailnetMigrationOpParams`]).
    pub const TAILNET_MIGRATE_CONTINUE: &str = "hub/tailnet/migrate/continue";
    /// Window → hub: stop the run after the machine under way ([`super::HubTailnetMigrationOpParams`]).
    pub const TAILNET_MIGRATE_STOP: &str = "hub/tailnet/migrate/stop";
    /// Hub → clients: the run changed, or was closed ([`super::HubTailnetMigrationGetResult`]).
    pub const TAILNET_MIGRATION: &str = "hub/tailnet/migration";
    /// Client → hub: the run, for a client attaching mid-run ([`super::HubTailnetMigrationGetResult`]).
    pub const TAILNET_MIGRATION_GET: &str = "hub/tailnet/migration/get";
    /// Window → hub: forget a finished run ([`super::HubTailnetMigrationOpParams`]).
    pub const TAILNET_MIGRATION_CLOSE: &str = "hub/tailnet/migration/close";
    /// Window → hub: **Back to SSH** on a moved target ([`super::HubTailnetRevertParams`] →
    /// [`super::HubTailnetRevertResult`]).
    pub const TAILNET_REVERT: &str = "hub/tailnet/revert";
    /// Window → hub: **Forget SSH route** of a moved target ([`super::HubTailnetForgetSshParams`]).
    pub const TAILNET_FORGET_SSH: &str = "hub/tailnet/forgetSsh";
    /// Window → hub: list targets.
    pub const TARGETS_LIST: &str = "hub/targets/list";
    /// Window → hub: add a target.
    pub const TARGETS_ADD: &str = "hub/targets/add";
    /// Window → hub: change a target.
    pub const TARGETS_UPDATE: &str = "hub/targets/update";
    /// Window → hub: remove a target.
    pub const TARGETS_REMOVE: &str = "hub/targets/remove";
    /// Window → hub: enable or disable a target.
    pub const TARGETS_ENABLE: &str = "hub/targets/enable";
    /// Window → hub: **Update now** — ask the target's older `hirdd` to hand over at once
    /// ([`TargetsUpdateDaemonParams`] → [`TargetsUpdateDaemonResult`]). Running turns are
    /// interrupted, marked as interrupted by an update; the hub reconnects through the normal
    /// path and the newest installed build serves. Refused unless the hub holds a newer build
    /// for that target ([`DaemonSummary::can_update`]).
    pub const TARGETS_UPDATE_DAEMON: &str = "hub/targets/updateDaemon";
    /// Hub → window notification: a target's connection state changed.
    pub const TARGET_STATE: &str = "hub/target/state";
    /// Window → hub: carry a HIRD request to a target; answered with the target's result.
    pub const REQUEST: &str = "hub/request";
    /// Review one parent and its descendants before ordinary archive or restore.
    pub const THREAD_FAMILY_FORECAST: &str = "hub/thread/familyForecast";
    /// Review a P98 bulk archive selection with one cumulative space reserve.
    pub const THREAD_FAMILY_BULK_FORECAST: &str = "hub/thread/familyBulkForecast";
    /// Accept a reviewed archive or restore family.
    pub const THREAD_FAMILY_APPLY: &str = "hub/thread/familyApply";
    /// Read a durable manual or Housekeeping family result.
    pub const HOUSEKEEPING_STATUS: &str = "hub/housekeeping/status";
    /// A durable family operation advanced.
    pub const HOUSEKEEPING_RESULT: &str = "hub/housekeeping/result";
    /// Window → hub: resize a target upload for inline display.
    /// See [`super::HubUploadPreviewParams`] and [`super::HubUploadPreviewResult`].
    pub const UPLOAD_PREVIEW: &str = "hub/upload/preview";
    /// Either way: carry a HIRD notification to or from a target.
    pub const NOTIFICATION: &str = "hub/notification";
    /// Window → hub: the plan rate limits of every account used on any target, one entry per
    /// account (D161) ([`RateLimitsGetParams`] → [`RateLimitsResult`]).
    pub const RATE_LIMITS_GET: &str = "hub/rateLimits/get";
    /// Hub → window notification: those accounts changed ([`RateLimitsResult`]).
    pub const RATE_LIMITS_CHANGED: &str = "hub/rateLimits/changed";
    /// Hub → window notification: something about a project's one name the user is told once —
    /// a later rename replaced another, or a rename the hub sent is uncertain or was refused
    /// (cross-machine-projects) ([`HubProjectNameNotice`]).
    pub const PROJECT_NAME_NOTICE: &str = "hub/projects/nameNotice";
}

/// `hub/projects/nameNotice` params: one window-wide notice, as a sentence.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubProjectNameNotice {
    pub text: String,
}

/// Largest edge the hub will produce for an inline upload preview.
pub const UPLOAD_PREVIEW_MAX_EDGE: u32 = 220;
/// Largest PNG the hub will send for an inline upload preview, before base64.
pub const UPLOAD_PREVIEW_MAX_BYTES: usize = 72 * 1024;

/// `hub/upload/preview`: a thumbnail of an image stored on a target.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubUploadPreviewParams {
    pub target: TargetId,
    pub upload_id: crate::UploadId,
    /// Upper bound on the longer edge, in pixels. Must be positive.
    pub max_edge: u32,
}

/// `hub/upload/preview` result, sent in the bulk queue.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubUploadPreviewResult {
    /// PNG bytes, standard base64 with padding.
    pub png_base64: String,
}

/// Terminal request or notification on the window–hub link.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TargetTerminal<P> {
    /// Selected target.
    pub target: TargetId,
    /// Corresponding target-side terminal payload.
    #[serde(flatten)]
    pub params: P,
}

/// Voice request or notification on the window–hub link: the target-side payload with the
/// target beside it, and the stream renumbered to the window's hub-local one. The target is the
/// transcriber's ([`HubVoiceStartResult::target`]), not necessarily the composer's.
pub type TargetVoice<P> = TargetTerminal<P>;

/// `hub/voice/start` params: the composer the words are for. The hub chooses who transcribes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubVoiceStartParams {
    /// Operation identity, passed on to the target's `voice/start`.
    pub op_id: crate::OpId,
    /// The composer's target, when it has one (a new-thread draft may not).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<TargetId>,
    /// The composer's instance: the thread's, or the one a draft chose.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance: Option<crate::InstanceId>,
    /// The composer's thread, when it is a thread's (context only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<crate::ThreadId>,
    /// The spoken language as a code, when the user chose one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// Encodings this window can send its audio in instead of the transcriber's own (P618):
    /// `imaAdpcm` from a window on a slow link. Additive: an older hub ignores it and answers
    /// without [`HubVoiceStartResult::encoding`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub encodings: Vec<crate::AudioEncoding>,
}

/// `hub/voice/start` result: who transcribes, and the audio stream.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubVoiceStartResult {
    /// The transcriber's target: stop, cancel and the notifications name this one.
    pub target: TargetId,
    /// The transcribing instance.
    pub instance: crate::InstanceId,
    /// "Claude on wsl: Ubuntu".
    pub label: String,
    /// The encoding the hub decodes the window's audio from, one of the window's
    /// [`HubVoiceStartParams::encodings`]. Absent: send `format` as it is. With it, the stream's
    /// credit and `hub/voice/stop`'s `bytes` count the encoded bytes (P618).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encoding: Option<crate::AudioEncoding>,
    /// The target's answer, with the stream renumbered to a hub-local one.
    #[serde(flatten)]
    pub opened: crate::VoiceStartResult,
}

/// Voice call request or notification on the window–hub link: the target-side payload with
/// the target beside it (`callId` unchanged).
pub type TargetVoiceCall<P> = TargetTerminal<P>;

/// A fresh media offer; resuming an interrupted call explicitly names its old id.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubVoiceCallStartParams {
    pub target: TargetId,
    #[serde(flatten)]
    pub start: crate::VoiceCallStartParams,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub incoming_call_id: Option<String>,
    /// This renderer reports WebRTC readiness. Do not park on older renderers.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reports_media_ready: bool,
}

/// The hub's volatile resume marker. No media descriptions or transcript text are exposed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResumableVoiceCall {
    pub target: TargetId,
    pub thread_id: crate::ThreadId,
    pub call_id: String,
    /// The harness has already ended its session; a fresh call can be started directly.
    #[serde(default)]
    pub provider_ended: bool,
}

/// A client capable of running the integrated browser.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BrowserDevice {
    Pc,
    Phone,
}

/// Browser ownership messages on the attach link.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", rename_all_fields = "camelCase", tag = "kind")]
pub enum BrowserHostUpdate {
    Register { device: BrowserDevice },
    Watch { target: TargetId, thread_id: crate::ThreadId },
    Select { target: TargetId, thread_id: crate::ThreadId, device: BrowserDevice },
    /// A local tab needs host change notices even while the thread is in the background.
    #[serde(rename = "claim")]
    Track { target: TargetId, thread_id: crate::ThreadId },
    Interact { target: TargetId, thread_id: crate::ThreadId },
    /// User input outside a thread, used by the hub's global fallback.
    Activity,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserHostState {
    pub target: TargetId,
    pub thread_id: crate::ThreadId,
    pub device: Option<BrowserDevice>,
    pub here: bool,
    pub phone_available: bool,
    pub pc_available: bool,
}

/// Fixed vocabulary for phone connection diagnostics (P700). No free-form fields.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DiagnosticEvent {
    pub at_ms: i64,
    pub kind: DiagnosticKind,
    pub value: i64,
    pub detail: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DiagnosticKind {
    Attached, Retry, Probe, Answered, RoundTrip, Timeout, Eof, ReadError, WriteError,
    DecodeError, EncodeError, App, Service, Network, Power, DesktopRelayDispatch,
}

/// `hub/notifications/activity` (P711). Attention keeps its immediate P620 path.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityCounts {
    pub running: usize,
    pub workers: usize,
    pub unread: usize,
}

/// `hub/hello` params.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HelloParams {
    /// The window's build. If it differs from the hub's, the two are not the same build: a
    /// newer window replaces the hub, an older one tells the user to update.
    pub build: String,
    /// A window-run identifier for reclaiming that window's view lease after reconnect.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view_lease: Option<String>,
    /// Presence opts this connection in to message source attribution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_device: Option<crate::MessageDevice>,
    /// The client applies `hub/index/patch` (P619): an index change whose thread it already
    /// holds arrives as the changed fields only. Absent: every change is a whole summary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index_patches: Option<bool>,
    /// The client attaches in the background (P619); see `hub/client/visibility`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<bool>,
    /// The client applies `hub/notifications/requestsPatch` (P620): a change of the request
    /// reminder's list arrives as the entries that changed. Absent: the whole list each time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_feed_patches: Option<bool>,
    /// Send the ongoing notification's activity counts (P711).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity_counts: Option<bool>,
    /// This phone can report its private connection history when enabled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection_diagnostics: Option<bool>,
    /// Stream compression the client can send and receive in `0x03` frames, most preferred
    /// first (docs/03-protocol.md#compressed-frames). `HubClient` adds it to every hello.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compression: Option<Vec<String>>,
    /// How long the hub may hold a thread's streamed text for this window to send it in fewer,
    /// larger events (P617), in milliseconds; at most 500. A window on a slow link asks for it.
    /// Absent: as the hub decides (a remote attach gets 100 ms, the local socket none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_coalesce_ms: Option<u32>,
    /// The client reads a full index listing as [`PackedRows`] in `thread/sync`'s `packed`
    /// (P619), served by the hub from its cache.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub packed_index: Option<bool>,
}

/// The hub forwards an unchanged target telemetry reading again after this long (P619).
pub const TELEMETRY_REFRESH: std::time::Duration = std::time::Duration::from_secs(30);
/// A window treats a target telemetry reading older than this as gone.
pub const TELEMETRY_STALE: std::time::Duration = std::time::Duration::from_secs(45);

/// `hub/index/patch` (P619): one thread summary's change, as the top-level fields that differ
/// from the summary the hub last sent for that thread. `hash` is [`summary_hash`] of the whole
/// summary after the change; a client whose result hashes differently applies nothing and
/// syncs the target from its token instead, so a patch never leaves a wrong row behind.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexPatch {
    pub target: TargetId,
    pub thread_id: crate::ThreadId,
    pub token: crate::SyncToken,
    /// Fields with their new values (camelCase, as in `ThreadSummary`).
    pub set: serde_json::Map<String, Value>,
    /// Optional fields that are now absent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unset: Vec<String>,
    pub hash: String,
}

/// A stable digest of a summary as both ends serialize it (FNV-1a 64 of its JSON). The hub and
/// its windows are one build, so they serialize a `ThreadSummary` identically.
pub fn summary_hash(summary: &crate::ThreadSummary) -> String {
    struct Fnv1a(u64);
    impl std::io::Write for Fnv1a {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            let mut h = self.0;
            for &b in buf {
                h ^= u64::from(b);
                h = h.wrapping_mul(0x0100_0000_01b3);
            }
            self.0 = h;
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut hasher = Fnv1a(0xcbf2_9ce4_8422_2325);
    let _ = serde_json::to_writer(&mut hasher, summary);
    format!("{:016x}", hasher.0)
}

/// Encodes a routed notification (`hub/notification`) directly from typed `params` into attach
/// wire frames without building an intermediate `serde_json::Value`.
pub fn encode_routed_notification_frames<T: Serialize>(
    target: &TargetId,
    method: &str,
    params: &T,
    lane: Option<u8>,
) -> Result<Vec<u8>, crate::frame::FrameError> {
    #[derive(Serialize)]
    struct Inner<'a, T: Serialize> {
        method: &'a str,
        params: &'a T,
        target: &'a TargetId,
    }
    #[derive(Serialize)]
    struct Envelope<'a, T: Serialize> {
        method: &'static str,
        params: Inner<'a, T>,
    }
    let payload = serde_json::to_vec(&Envelope {
        method: names::NOTIFICATION,
        params: Inner { method, params, target },
    })
    .unwrap_or_default();
    let mut frames = Vec::with_capacity(payload.len() + 5);
    crate::message_chunks::encode_into(&payload, lane, &mut frames)?;
    Ok(frames)
}

/// Encodes any notification directly from typed `params` into attach wire frames without building
/// an intermediate `serde_json::Value`.
pub fn encode_notification_frames<T: Serialize>(
    method: &str,
    params: &T,
    lane: Option<u8>,
) -> Result<Vec<u8>, crate::frame::FrameError> {
    #[derive(Serialize)]
    struct Envelope<'a, T: Serialize> {
        method: &'a str,
        params: &'a T,
    }
    let payload = serde_json::to_vec(&Envelope { method, params }).unwrap_or_default();
    let mut frames = Vec::with_capacity(payload.len() + 5);
    crate::message_chunks::encode_into(&payload, lane, &mut frames)?;
    Ok(frames)
}

/// The top-level fields of `next` that differ from `prev`: `(set, unset)`.
pub fn summary_diff(prev: &crate::ThreadSummary, next: &crate::ThreadSummary) -> (serde_json::Map<String, Value>, Vec<String>) {
    let (Ok(Value::Object(old)), Ok(Value::Object(new))) = (serde_json::to_value(prev), serde_json::to_value(next)) else {
        return (serde_json::Map::new(), Vec::new());
    };
    let set = new.iter().filter(|(k, v)| old.get(*k) != Some(*v)).map(|(k, v)| (k.clone(), v.clone())).collect();
    let unset = old.keys().filter(|k| !new.contains_key(*k)).cloned().collect();
    (set, unset)
}

/// `base` with `patch` applied, if the result is exactly the summary the hub described.
pub fn apply_index_patch(base: &crate::ThreadSummary, patch: &IndexPatch) -> Option<crate::ThreadSummary> {
    let Ok(Value::Object(mut fields)) = serde_json::to_value(base) else { return None };
    for k in &patch.unset {
        fields.remove(k);
    }
    for (k, v) in &patch.set {
        fields.insert(k.clone(), v.clone());
    }
    let next: crate::ThreadSummary = serde_json::from_value(Value::Object(fields)).ok()?;
    (next.id == patch.thread_id && summary_hash(&next) == patch.hash).then_some(next)
}

/// `hub/client/visibility` params (P619). A client in the background (an Android app the user
/// left, a window hidden in the tray) still receives requests, the request reminder's list,
/// thread state changes and removals at once; it stops receiving the transcripts it has open,
/// target telemetry, and index changes that only touch volatile fields (activity time,
/// preview, git, running commands). Coming back, it syncs the index from its token and opens
/// again the threads the result names.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientVisibilityParams {
    pub background: bool,
    /// When returning, replay the selected live view in this round trip if possible.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume: Option<ResumeView>,
}

/// A position already applied by the returning window (P703).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResumeView {
    pub target: TargetId,
    pub thread_id: crate::ThreadId,
    pub position: crate::JournalPosition,
}

/// `hub/client/visibility` result: the open threads whose live events this client missed
/// while in the background, to subscribe again.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientVisibilityResult {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resubscribe: Vec<ThreadRef>,
}

/// `hub/index/get` result: absent when the hub has sent no summary of that thread.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexGetResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<crate::ThreadSummary>,
}

/// `hub/index/rows` params.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexRowsParams {
    pub target: TargetId,
    pub thread_ids: Vec<crate::ThreadId>,
}

/// `hub/index/rows` result: the summaries the hub has of those threads.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexRowsResult {
    #[serde(default)]
    pub threads: Vec<crate::ThreadSummary>,
}

/// A page of thread summaries packed for a window that asked for `packedIndex` (P619).
///
/// Each row is a flat list of pairs `k, v`: for `k ≥ 0`, field `keys[k]` has the value `v`;
/// for `k < 0`, field `keys[-k - 1]` has the value `shared[v]`. Inside a shared value, an
/// object `{"$": n}` stands for `shared[n]` (an earlier entry): a repeated object or a long
/// repeated string. Fields at their default ([`PACK_DEFAULTS`]) are left out and put back by
/// [`unpack_rows`]. Rows named in `partial` are lean: an inactive thread leaves out what only
/// its open view shows (model, hold, artifacts) and an archived one also its harness
/// id; the window fetches them whole (`hub/index/rows`) when it opens that family.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackedRows {
    pub keys: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shared: Vec<Value>,
    pub rows: Vec<Vec<Value>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub partial: Vec<u32>,
}

type PackedDefault = (&'static str, fn() -> Value);

/// Fields a summary always serializes, at the value [`pack_rows`] leaves out.
pub const PACK_DEFAULTS: &[PackedDefault] = &[
    ("archived", || Value::Bool(false)),
    ("fast", || Value::Bool(false)),
    ("children", || Value::from(0)),
    ("peers", || Value::from(0)),
    ("agents", || Value::from("ask")),
    ("control", || Value::from("free")),
];

/// Fields an inactive thread's lean row leaves out: only its open view shows them. The
/// preview stays: the sidebar's filter matches it (already capped at the source, P619).
#[cfg(test)]
const INACTIVE_LEAN: &[&str] = &["model", "hold", "artifacts"];
/// Fields an archived thread's lean row also leaves out.
#[cfg(test)]
const ARCHIVED_LEAN: &[&str] = &["nativeId", "reportsToParent"];
/// The shortest string shared inside a shared value.
const SHARED_STRING: usize = 16;
/// Values never shared: unique per row.
#[cfg(test)]
const UNSHARED: &[&str] = &["id", "nativeId", "title", "preview", "createdAt", "updatedAt"];

fn is_pack_default(k: &str, v: &Value) -> bool {
    match k {
        "archived" | "fast" => *v == Value::Bool(false),
        "children" | "peers" => v.as_u64() == Some(0),
        "agents" => v.as_str() == Some("ask"),
        "control" => v.as_str() == Some("free"),
        _ => false,
    }
}

fn is_unshared(k: &str) -> bool {
    matches!(k, "id" | "nativeId" | "title" | "preview" | "createdAt" | "updatedAt")
}

fn is_inactive_lean(k: &str) -> bool {
    matches!(k, "model" | "hold" | "artifacts")
}

fn is_archived_lean(k: &str) -> bool {
    matches!(k, "nativeId" | "reportsToParent")
}

/// Writes `v`'s compact JSON into `buf` only when its encoded length could be at least 8 bytes.
/// Returns `true` when `buf` holds the encoded bytes and `buf.len() >= 8`.
fn write_shareable_key(v: &Value, buf: &mut Vec<u8>) -> bool {
    match v {
        Value::Null | Value::Bool(_) => false,
        Value::Number(n) => {
            if n.as_i64().is_some_and(|x| (-999_999..10_000_000).contains(&x)) {
                return false;
            }
            buf.clear();
            let _ = serde_json::to_writer(&mut *buf, v);
            buf.len() >= 8
        }
        Value::String(s) => {
            let plain = s.bytes().all(|b| b >= 0x20 && b != b'"' && b != b'\\');
            if plain {
                if s.len() < 6 {
                    return false;
                }
                buf.clear();
                buf.reserve(s.len() + 2);
                buf.push(b'"');
                buf.extend_from_slice(s.as_bytes());
                buf.push(b'"');
                true
            } else {
                buf.clear();
                let _ = serde_json::to_writer(&mut *buf, v);
                buf.len() >= 8
            }
        }
        Value::Array(_) | Value::Object(_) => {
            buf.clear();
            let _ = serde_json::to_writer(&mut *buf, v);
            buf.len() >= 8
        }
    }
}

fn pack_object_row(
    index: usize,
    fields: serde_json::Map<String, Value>,
    active: bool,
    archived: bool,
    keys: &mut std::collections::HashMap<String, i64>,
    shared: &mut std::collections::HashMap<Vec<u8>, i64>,
    buf: &mut Vec<u8>,
    out: &mut PackedRows,
) {
    let mut lean = false;
    let mut packed = Vec::with_capacity(fields.len() * 2);
    for (k, v) in fields {
        if is_pack_default(&k, &v) {
            continue;
        }
        let dropped = (!active && is_inactive_lean(&k)) || (archived && is_archived_lean(&k));
        if dropped {
            lean |= !matches!(&v, Value::String(s) if s.is_empty());
            continue;
        }
        let ki = match keys.get(k.as_str()) {
            Some(ki) => *ki,
            None => {
                let next = keys.len() as i64;
                out.keys.push(k.clone());
                keys.insert(k.clone(), next);
                next
            }
        };
        if !is_unshared(&k) && write_shareable_key(&v, buf) {
            let si = match shared.get(buf.as_slice()) {
                Some(si) => *si,
                None => {
                    let key_bytes = buf.clone();
                    let deep = share_inside(&v, shared, &mut out.shared, buf);
                    let si = out.shared.len() as i64;
                    out.shared.push(deep);
                    shared.insert(key_bytes, si);
                    si
                }
            };
            packed.push(Value::from(-ki - 1));
            packed.push(Value::from(si));
        } else {
            packed.push(Value::from(ki));
            packed.push(v);
        }
    }
    if lean {
        out.partial.push(u32::try_from(index).expect("row index fits the wire message"));
    }
    out.rows.push(packed);
}

/// Packs `rows` for a window. Lean rows are listed in `partial`.
pub fn pack_rows(rows: &[crate::ThreadSummary]) -> PackedRows {
    use std::collections::HashMap;
    let mut out = PackedRows {
        rows: Vec::with_capacity(rows.len()),
        ..PackedRows::default()
    };
    let mut keys: HashMap<String, i64> = HashMap::with_capacity(32);
    let mut shared: HashMap<Vec<u8>, i64> = HashMap::new();
    let mut buf = Vec::with_capacity(256);
    for (i, row) in rows.iter().enumerate() {
        let Ok(Value::Object(fields)) = serde_json::to_value(row) else { continue };
        let active = row.turn_active == Some(true)
            || matches!(row.state, crate::ThreadState::Running | crate::ThreadState::NeedsAttention | crate::ThreadState::Waiting);
        pack_object_row(i, fields, active, row.archived, &mut keys, &mut shared, &mut buf, &mut out);
    }
    out
}

/// Packs raw JSON-encoded `ThreadSummary` objects directly without an intermediate
/// `ThreadSummary` deserialize/re-serialize round-trip.
pub fn pack_raw_rows(raw_rows: &[String]) -> PackedRows {
    use std::collections::HashMap;
    let mut out = PackedRows {
        rows: Vec::with_capacity(raw_rows.len()),
        ..PackedRows::default()
    };
    let mut keys: HashMap<String, i64> = HashMap::with_capacity(32);
    let mut shared: HashMap<Vec<u8>, i64> = HashMap::new();
    let mut buf = Vec::with_capacity(256);
    for (i, raw) in raw_rows.iter().enumerate() {
        let Ok(Value::Object(fields)) = serde_json::from_str::<Value>(raw) else { continue };
        let active = fields.get("turnActive") == Some(&Value::Bool(true))
            || matches!(
                fields.get("state").and_then(Value::as_str),
                Some("running" | "needsAttention" | "waiting")
            );
        let archived = fields.get("archived") == Some(&Value::Bool(true));
        pack_object_row(i, fields, active, archived, &mut keys, &mut shared, &mut buf, &mut out);
    }
    out
}

/// `v` with its repeated objects and long strings replaced by references to `table`.
fn share_inside(
    v: &Value,
    index: &mut std::collections::HashMap<Vec<u8>, i64>,
    table: &mut Vec<Value>,
    buf: &mut Vec<u8>,
) -> Value {
    let share = |v: &Value, index: &mut std::collections::HashMap<Vec<u8>, i64>, table: &mut Vec<Value>, buf: &mut Vec<u8>| {
        buf.clear();
        let _ = serde_json::to_writer(&mut *buf, v);
        let i = match index.get(buf.as_slice()) {
            Some(&i) => i,
            None => {
                let next = table.len() as i64;
                table.push(v.clone());
                index.insert(buf.clone(), next);
                next
            }
        };
        let mut ref_obj = serde_json::Map::new();
        ref_obj.insert("$".to_owned(), Value::from(i));
        Value::Object(ref_obj)
    };
    match v {
        Value::Object(fields) => {
            buf.clear();
            let _ = serde_json::to_writer(&mut *buf, v);
            if let Some(&i) = index.get(buf.as_slice()) {
                let mut ref_obj = serde_json::Map::new();
                ref_obj.insert("$".to_owned(), Value::from(i));
                return Value::Object(ref_obj);
            }
            let mut out = serde_json::Map::new();
            for (k, x) in fields {
                let val = match x {
                    Value::String(s) if s.len() >= SHARED_STRING => share(x, index, table, buf),
                    Value::Object(_) => share_inside(x, index, table, buf),
                    _ => x.clone(),
                };
                out.insert(k.clone(), val);
            }
            Value::Object(out)
        }
        _ => v.clone(),
    }
}

/// `v` with the references [`share_inside`] made replaced by the values (of `done`, the
/// entries before it).
fn resolve(v: &Value, done: &[Value]) -> Option<Value> {
    match v {
        Value::Object(fields) => {
            if fields.len() == 1
                && let Some(idx) = fields.get("$")
            {
                return done.get(usize::try_from(idx.as_u64()?).ok()?).cloned();
            }
            let mut out = serde_json::Map::new();
            for (k, x) in fields {
                out.insert(k.clone(), resolve(x, done)?);
            }
            Some(Value::Object(out))
        }
        _ => Some(v.clone()),
    }
}

/// The summaries of a [`PackedRows`], as JSON objects; `None` if it is malformed.
pub fn unpack_rows(p: &PackedRows) -> Option<Vec<Value>> {
    let mut shared = Vec::with_capacity(p.shared.len());
    for v in &p.shared {
        let value = resolve(v, &shared)?;
        shared.push(value);
    }
    let key_default_bit: Vec<u8> = p
        .keys
        .iter()
        .map(|k| match k.as_str() {
            "archived" => 1 << 0,
            "fast" => 1 << 1,
            "children" => 1 << 2,
            "peers" => 1 << 3,
            "agents" => 1 << 4,
            "control" => 1 << 5,
            _ => 0,
        })
        .collect();
    let mut out = Vec::with_capacity(p.rows.len());
    for row in &p.rows {
        let mut fields = serde_json::Map::new();
        let mut present: u8 = 0;
        for pair in row.chunks(2) {
            let [k, v] = pair else { return None };
            let k = k.as_i64()?;
            let (ki, value) = if k >= 0 {
                (usize::try_from(k).ok()?, v.clone())
            } else {
                (usize::try_from(-k - 1).ok()?, shared.get(usize::try_from(v.as_u64()?).ok()?)?.clone())
            };
            let key = p.keys.get(ki)?;
            present |= key_default_bit[ki];
            fields.insert(key.clone(), value);
        }
        if present != 0b11_1111 {
            for (bit, (k, value)) in PACK_DEFAULTS.iter().enumerate() {
                if (present & (1 << bit)) == 0 {
                    fields.insert((*k).to_owned(), value());
                }
            }
        }
        out.push(Value::Object(fields));
    }
    Some(out)
}

/// A thread on a target.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadRef {
    pub target: TargetId,
    pub thread_id: crate::ThreadId,
}

/// `hub/hello` result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HelloResult {
    /// The hub's build.
    pub build: String,
    /// The targets and their connection states.
    pub targets: Vec<TargetEntry>,
    /// This window's client id: the id the hub presents to every target, so the window can
    /// recognise its own answers ("answered by you") and its own turns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<ClientId>,
    /// This hub install's stable id (kept in its `hub.json`), so a client that saved two
    /// addresses of one hub can tell they are the same hub (docs/14-android.md#several-hubs).
    /// Absent from an older hub: the client then knows the hub by its address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hub_id: Option<String>,
    /// The hub machine's name (on Windows `COMPUTERNAME`), to label the hub. Absent from an
    /// older hub.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_name: Option<String>,
    /// The previous hosts' attach addresses, recorded during transfers.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub moved_from: Vec<String>,
    /// What runs the hub, so a client knows how it updates (docs/17-updates.md). Absent from
    /// an older hub.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hub_kind: Option<HubKind>,
    /// The hub accepts the opening viewer's time zone for an RDP session (P741).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desktop_time_zone: Option<bool>,
    /// This hub can coordinate ordinary thread family archive or restore.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_family_retention: Option<bool>,
    /// This hub can coordinate native family Delete.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_family_delete: Option<bool>,
    /// The hub can forward the attached client's device identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_source: Option<bool>,
    /// Whether this hub relays pending wake schedules and accepts Stop.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_wake: Option<bool>,
    /// The hub keeps "Tell me when it finishes" (P629): a thread view's `finishNotice`, and
    /// [`names::NOTIFICATIONS_FINISHED`]. Absent from an older hub: the menu entry is hidden.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finish_notice: Option<bool>,
    /// `hub/transfer/candidates` also lists the other machines of this hub's Tailscale login
    /// ([`HubTransferCandidatesResult::tailnet`], P632). Absent from an older hub: the client
    /// shows no such group.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tailnet_machines: Option<bool>,
    /// The hub answers `hub/tailnet/*` (**Use Tailscale**, **Add machine…**, tailnet Remove).
    /// Absent from an older hub: none of them is offered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tailnet_targets: Option<bool>,
    /// The hub answers `hub/tailnet/plan` (**Move to Tailscale**). Absent from an older hub:
    /// only **Use Tailscale…** is offered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tailnet_migrate: Option<bool>,
    /// Latest journaled family operation, including a result that settled while no window was attached.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_family_retention: Option<HubThreadFamilyUpdate>,
    /// The offered compression algorithm the hub chose. Frames after this answer may be
    /// compressed; absent (an older hub, or no offer): none either way.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compression: Option<String>,
}

/// What runs a hub (`hub/hello`'s `hubKind`, docs/17-updates.md#what-runs-the-hub).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HubKind {
    /// Started by hand or by a login entry (XDG autostart): it is updated by hand.
    Standalone,
    /// The main process of a `systemd --user` unit running `<data>/bin/hird` (P453).
    UserUnit,
    /// The main process of a system unit on Linux, outside WSL.
    SystemUnit,
    /// The system unit of a hub inside a WSL distro (P416).
    Wsl,
    /// A native Windows hub (`hird.exe`, updated by Setup).
    Windows,
    /// A kind this build does not know.
    #[serde(other)]
    Unknown,
}

// ── Updating the hub's computer from a newer client (frozen) ────────────────────────────────
//
// `hub/update/request` and `hub/update/progress` belong to the attach protocol's frozen core
// with `hub/hello` and `hub/shutdown` (docs/09-compatibility.md#the-frozen-core): any hub,
// forever, accepts them from a client of another build, so a phone that is newer than the PC
// can bring the PC up to its build. Fields are only ever added; unknown `phase` values are
// shown as they are.

/// `hub/update/request`: install HIRD `build` on the hub's computer (window, hub and the
/// `hirdd` bundle). Accepted after hello on any attach route and only for a build newer
/// than the hub's. An uncertain outcome is never sent again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostUpdateParams {
    /// The build to install, `<version>+<id>` (normally the client's own).
    pub build: String,
    /// One per tap. The same id again while that attempt runs is answered with its state.
    pub op_id: crate::OpId,
}

/// `hub/update/request` result: the release is published and carries an installer; the
/// download has started. What follows arrives as `hub/update/progress`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostUpdateResult {
    /// The build being installed.
    pub build: String,
    /// The installer's size in bytes.
    pub size: u64,
}

/// Hub → every client that sent `hub/hello`, whatever its build: how an update of the hub's
/// computer stands.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostUpdateProgress {
    pub op_id: crate::OpId,
    pub build: String,
    /// `checking` · `downloading` · `installing` (the installer is running: the hub, the
    /// window and this connection stop shortly) · `failed` · `succeeded` · `cleared`.
    /// `cleared` dismisses an expired outcome for this operation. Open: show others as they are.
    pub phase: String,
    #[serde(default)]
    pub done: u64,
    #[serde(default)]
    pub total: u64,
    /// Why it failed (`failed`), a sentence for the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// The phases of [`HostUpdateProgress`].
pub mod host_update {
    pub const CHECKING: &str = "checking";
    pub const DOWNLOADING: &str = "downloading";
    pub const INSTALLING: &str = "installing";
    pub const FAILED: &str = "failed";
    pub const SUCCEEDED: &str = "succeeded";
    pub const CLEARED: &str = "cleared";

    /// Error codes of `hub/update/request`.
    pub mod codes {
        /// Not from a client admitted over Tailscale (a window on the hub's own computer
        /// updates itself).
        pub const NOT_ALLOWED: &str = "update_not_allowed";
        /// The build is not newer than the hub's (never a downgrade), or not a release build.
        pub const NOT_NEWER: &str = "update_not_newer";
        /// This host cannot install HIRD this way (the installer is for Windows).
        pub const UNSUPPORTED: &str = "update_unsupported";
        /// No published release of that build with an installer (or GitHub could not be asked).
        pub const UNAVAILABLE: &str = "update_unavailable";
        /// Another update is already running or installing.
        pub const IN_PROGRESS: &str = "update_in_progress";
    }
}

/// `hub/transfer/candidates` params.
pub type HubTransferCandidatesParams = Empty;

/// One target in `hub/transfer/candidates`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubTransferCandidate {
    pub target_id: TargetId,
    pub label: String,
    pub eligible: bool,
    /// Why this target cannot take the hub, in words for the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// What the user should know before moving the hub there, in words for the user: phones
    /// reach a moved hub only over that machine's Tailscale (none running there, or another
    /// login than this hub's). Shown in the confirmation; it never decides eligibility.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

/// `hub/transfer/candidates` result: every target, including those that cannot take the hub.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubTransferCandidatesResult {
    pub candidates: Vec<HubTransferCandidate>,
    /// The other machines of the hub's own Tailscale login, online and running Linux or
    /// Windows, that are not targets yet (P632). Absent from an older hub. Listing one grants
    /// nothing: the user adds it through the SSH setup, and only then is it judged like any
    /// target in [`Self::candidates`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tailnet: Option<HubTailnetMachines>,
}

/// The **Other machines on your tailnet** group of `hub/transfer/candidates` (P632).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubTailnetMachines {
    pub machines: Vec<HubTailnetMachine>,
    /// Why no machine could be listed (Tailscale missing, stopped or logged out on the hub's
    /// computer), in words for the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable: Option<String>,
}

/// One machine of the hub's tailnet that is not a target yet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubTailnetMachine {
    /// Its name on the tailnet (`HostName`), to show.
    pub name: String,
    /// What the SSH form's Host field gets: the MagicDNS name when MagicDNS is on, else its
    /// first Tailscale address.
    pub host: String,
    /// The operating system Tailscale reports (`linux`, `windows`).
    pub os: String,
    /// The machine runs Tailscale SSH (it advertises SSH host keys). Information only: the
    /// SSH setup runs as for any server.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tailscale_ssh: bool,
    /// Its Tailscale stable node id (`ID`), for **Add machine…**. Empty from an older hub.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub node: String,
}

/// `hub/transfer/start` params: the selected destination and this attempt's operation id.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubTransferStartParams {
    pub op_id: crate::OpId,
    pub target_id: TargetId,
}

/// Decision on the route failures presented for this transfer attempt.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubTransferConfirmParams {
    pub op_id: crate::OpId,
    pub accept: bool,
}

/// `hub/transfer/start` result: the attempt was accepted. Progress follows separately.
pub type HubTransferStartResult = Empty;

/// `hub/transfer/progress`: the current phase of the attempt.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubTransferProgress {
    pub op_id: crate::OpId,
    pub target_id: TargetId,
    /// One of the phases in [`hub_transfer`]. Show unknown values as they are.
    pub phase: String,
    /// Bytes transferred so far, when measurable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done: Option<u64>,
    /// Total bytes, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
    /// Progress detail or a failure reason, in words for the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// The phases of [`HubTransferProgress`].
pub mod hub_transfer {
    pub const CHECKING: &str = "checking";
    pub const CONFIRM_ROUTES: &str = "confirmRoutes";
    pub const INSTALLING: &str = "installing";
    pub const COPYING: &str = "copying";
    pub const HANDING_OVER: &str = "handingOver";
    pub const MOVED: &str = "moved";
    pub const FAILED: &str = "failed";

    /// Error codes for transfer and requests that arrive during hand-over.
    pub mod codes {
        /// The hub has quiesced for hand-over and will not accept state-changing calls.
        pub const MOVING: &str = "hub_moving";
        /// The selected target cannot take the hub.
        pub const NOT_ELIGIBLE: &str = "transfer_not_eligible";
        /// A transfer attempt is already running.
        pub const IN_PROGRESS: &str = "transfer_in_progress";
        /// The hub cannot start a transfer now.
        pub const UNAVAILABLE: &str = "transfer_unavailable";
    }
}

/// `hub/hello` error code from an attach endpoint serving a move record.
pub const HUB_MOVED: &str = "hub_moved";

/// `hub/moved`: the old hub is handing over. Clients update the saved hub and reattach.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubMoved {
    pub hub_id: String,
    /// The new hub's Tailscale socket address, including its port: how phones reach it. Empty
    /// when Tailscale does not run where the hub went (phones cannot follow until it does).
    pub address: String,
    pub host_name: String,
    /// How the PC's window reaches the new hub without Tailscale: the transport of the target
    /// it moved to, as the old hub reached it (`wsl`, `ssh`), or `local` when it moved to the
    /// PC's own Windows. Absent from older hubs: the window then uses `address`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<TargetTransport>,
}

/// `hub/shutdown` params.
pub type ShutdownParams = Empty;
/// `hub/shutdown` result: sent once the relay queue is checkpointed, just before the hub exits.
pub type ShutdownResult = Empty;

open_union! {
    /// How the hub reaches a target.
    pub enum TargetTransport tag "kind" {
        /// This machine.
        Local(LocalTransport) = "local",
        /// Over SSH.
        Ssh(SshTransport) = "ssh",
        /// A WSL distribution.
        Wsl(WslTransport) = "wsl",
        /// The PC's Windows hirdd, reached from its WSL hub through Windows interop.
        WindowsInterop(WindowsInteropTransport) = "windowsInterop",
        /// A machine on the user's tailnet, reached over Tailscale on `hirdd`'s listener
        /// (docs/decisions/tailnet-transport.md).
        Tailnet(TailnetTransport) = "tailnet",
    }
}

/// The local machine.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LocalTransport {}

/// An SSH target: *user@host:port*.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SshTransport {
    /// Host name or alias.
    pub host: String,
    /// Port, when not the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// User, when not the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    /// A route installed by hub transfer through the old PC's WSL SSH server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<SshWslVia>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SshWslVia {
    /// A dedicated HIRD identity and host pin shared by this PC's routes.
    pub identity: String,
    pub distro: String,
    pub hop: SshWslHop,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum SshWslHop {
    Direct,
    WslExec(WslTransport),
    WindowsInterop(WindowsInteropTransport),
}

/// A WSL target: *user in a distro*.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WslTransport {
    /// Distribution name.
    pub distro: String,
    /// User, when not the distro's default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
}

/// A target on a machine of the user's tailnet: the machine itself, one of its WSL distros
/// (reached through the Windows side's listener, which runs `wsl.exe` for it), or the PC's
/// Windows behind a distro that is the node (the distro's listener runs the Windows HIRD's
/// `hird.exe local-daemon` through WSL interop). `wsl` and `windows` are never both set.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TailnetTransport {
    /// The machine's Tailscale stable node id (`ID` in `tailscale status --json`, e.g.
    /// `nA2Jzn16wf11CNTRL`). The hub resolves it to the machine's current addresses on every
    /// connection.
    pub node: String,
    /// The machine's MagicDNS name, for display only.
    pub host: String,
    /// A WSL distro on that machine (a Windows PC), when the target is the distro rather than
    /// the machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wsl: Option<WslTransport>,
    /// `{}` when the target is the PC's Windows behind the node, which is one of its WSL
    /// distros with its own Tailscale node (header target `"windows"`). Only offered for a node
    /// whose `hirdd` has [`crate::Capability::TailnetWindowsBridge`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub windows: Option<TailnetWindows>,
}

impl TailnetTransport {
    /// Whether the target is behind the node (a WSL distro of a Windows node, or Windows behind
    /// a distro node) rather than the node's own side, whose user keeps the hub's entry.
    pub fn behind_node(&self) -> bool {
        self.wsl.is_some() || self.windows.is_some()
    }
}

/// The marker of a tailnet target that is the PC's Windows behind its distro's node. Empty.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TailnetWindows {}

/// Windows target reached by a hub in WSL on the same PC.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WindowsInteropTransport {
    /// WSL-side path to the installed Windows HIRD executable.
    pub exe: String,
}

open_enum! {
    /// How the hub tells the user that a thread finished (P629, "Tell me when it finishes").
    pub enum FinishNotice fallback Unknown {
        /// A notification.
        Notify = "notify",
        /// A ring on the phone, under the hub's Calls from agents policy; a notification when
        /// the ring is not allowed or cannot be made.
        Call = "call",
    }
}

/// `hub/notifications/finished` params: a thread the user asked about finished (P629). It
/// names the thread and its state only.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FinishedNotice {
    /// Unique for this hub's lifetime: a window shows each notice once.
    pub id: u64,
    /// The thread.
    pub target: TargetId,
    /// The thread.
    pub thread_id: crate::ThreadId,
    /// Its title, on one line.
    pub title: String,
    /// The state it ended in (`idle`, `done`, `failed`, `stopped`).
    pub state: crate::ThreadState,
    /// The target's name, for "on <machine>".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_name: Option<String>,
    /// When it finished (Unix milliseconds).
    pub at_ms: i64,
}

open_enum! {
    /// A target connection's state.
    pub enum ConnectionStatus fallback Unknown {
        /// Being established (or re-established).
        Connecting = "connecting",
        /// Connected and the handshake succeeded.
        Connected = "connected",
        /// Not connected; retrying.
        Offline = "offline",
        /// Disabled by the user.
        Disabled = "disabled",
        /// The target's machine is not running — a stopped WSL distro — and is never started
        /// behind the user's back (D35, D96). Its threads are unusable until it runs; the window
        /// offers **Start it** (`hub/targets/start`). The detail says which distro.
        Stopped = "stopped",
        /// Connected, but no common protocol version.
        Incompatible = "incompatible",
    }
}

/// What the hub knows about the daemon on a connected target. No version numbers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DaemonSummary {
    /// Whether the daemon supports loopback preview tunnels.
    #[serde(default)]
    pub port_forward: bool,
    /// Whether the daemon supports the worktree browser and file diffs.
    #[serde(default)]
    pub file_view: bool,
    /// Bounded binary file reads.
    #[serde(default)]
    pub file_bytes: bool,
    /// Target supports interactive PTYs.
    #[serde(default)]
    pub terminal: bool,
    /// The daemon can set or remove an orchestration's time limit (`mesh/budget`
    /// `setTimeLimit`, P352).
    #[serde(default)]
    pub budget_time_limit: bool,
    /// The daemon can clone a repository into a new project (`project/clone`).
    #[serde(default)]
    pub project_clone: bool,
    /// The daemon keeps a projects folder (`target/projectsFolder`, cross-machine-projects).
    #[serde(default)]
    pub projects_folder: bool,
    /// The daemon lists and creates a project's worktrees (`worktree/list`,
    /// `worktree/create`, P609).
    #[serde(default)]
    pub worktrees: bool,
    /// The daemon reaches the target's own browsers through HIRD's extension
    /// (`targetBrowser/*`, P638).
    #[serde(default)]
    pub target_browser: bool,
    /// The daemon suggests addresses for the user's address field of a target tab
    /// (`targetBrowser/suggest`, P737).
    #[serde(default)]
    pub target_browser_suggest: bool,
    /// The daemon lists a project's branches and starts a new worktree from one
    /// (`worktree/branches`, `worktree/create`'s `base`, P613).
    #[serde(default)]
    pub worktree_base: bool,
    /// The daemon stores and fires schedules (`schedule/*`, P627).
    #[serde(default)]
    pub schedules: bool,
    /// The daemon runs schedules on forge events (P627).
    #[serde(default)]
    pub schedule_forge_events: bool,
    /// The daemon keeps dashboards (feature `dashboards`, docs/19-dashboards.md): **New ▸
    /// Dashboard** may start a dashboard thread there.
    #[serde(default)]
    pub dashboards: bool,
    /// The daemon finds and probes RDP endpoints (`desktop/endpoints`, `desktop/probe`, docs/18-desktop.md).
    #[serde(default)]
    pub remote_desktop: bool,
    /// The daemon answers `tailnet/enroll` and `tailnet/release` (feature `tailnetEnroll`):
    /// **Use Tailscale** can be offered for it.
    #[serde(default)]
    pub tailnet_enroll: bool,
    /// Reason the native terminal backend could not load.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_unavailable_reason: Option<String>,
    /// The daemon's build.
    pub build: String,
    /// The daemon is older than this build: show "will be updated when idle" and offer
    /// **Update now**.
    pub older: bool,
    /// The daemon's schema hash matched (a mismatch is a build error, for diagnostics).
    pub schema_hash_matches: bool,
    /// The hub holds a newer numbered build for this target than the one serving, so it can
    /// replace it: at idle by itself, or at once with **Update now**.
    #[serde(default)]
    pub can_update: bool,
}

open_enum! {
    /// Where the update of a target's older `hirdd` stands.
    pub enum DaemonUpdatePhase fallback Unknown {
        /// The daemon was asked to hand over when idle; it is busy (a running turn, or a
        /// request waiting for the user).
        Waiting = "waiting",
        /// The daemon is handing over (or has, and the hub is reconnecting).
        Updating = "updating",
        /// After the hand-over the same older build serves again. The hub does not ask again
        /// for this pair of builds (no blind retries); the detail says what happened.
        Stuck = "stuck",
    }
}

/// The update of a target's older `hirdd`: kept by the hub per target while it is under way,
/// across the reconnect, and cleared once the newer build serves.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DaemonUpdate {
    /// The build that was serving.
    pub from: String,
    /// The build the hub installed for it.
    pub to: String,
    /// Where it stands.
    pub phase: DaemonUpdatePhase,
    /// **Update now** (running turns interrupted), not a hand-over at idle.
    #[serde(default)]
    pub forced: bool,
    /// Text to show as-is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// A target's connection state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionState {
    /// The state.
    pub status: ConnectionStatus,
    /// Text to show as-is (why it is offline, which side is too old, …).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// The daemon, once connected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daemon: Option<DaemonSummary>,
    /// An update of the target's older `hirdd` under way (kept while it reconnects).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update: Option<DaemonUpdate>,
}

/// A target as the hub stores it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetEntry {
    /// Immutable id, assigned by the hub.
    pub id: TargetId,
    /// The user's label; unique.
    pub name: TargetName,
    /// How it is reached.
    pub transport: TargetTransport,
    /// Whether the hub keeps it connected.
    pub enabled: bool,
    /// Its connection state now.
    pub state: ConnectionState,
    /// The permission tier new threads on this target start in (target-default-tier).
    /// Always sent by a hub that keeps one (`harnessDefault` when none is set); absent from an
    /// older hub, which then offers no way to set it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_tier: Option<TargetDefaultTier>,
    /// A target moved to Tailscale (Use Tailscale, Move to Tailscale): the SSH route it had,
    /// kept for **Back to SSH** until **Forget SSH route**. It holds no secret.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_ssh: Option<SshTransport>,
}

open_enum! {
    /// The permission tier a target's new threads start in (target-default-tier), by tier
    /// (P437) so that it reads the same for every provider. Unlike a project's default it may be
    /// `fullAccess`: the user confirms that once, when saving it (the owner's decision,
    /// 2026-12-17). A worker started by an agent never gets it; schedules never do either.
    pub enum TargetDefaultTier fallback Other {
        /// No default: a new thread starts in its harness's own default mode.
        HarnessDefault = "harnessDefault",
        /// The `readOnly` tier: it changes nothing.
        ReadOnly = "readOnly",
        /// The `ask` tier: anything that changes something asks first.
        Ask = "ask",
        /// The `auto` tier: the harness lets some changes proceed and asks about the rest.
        Auto = "auto",
        /// The `fullAccess` tier: it never asks.
        FullAccess = "fullAccess",
    }
}

impl TargetDefaultTier {
    /// The mode tier a new thread starts in; `None` for the harness default or a value this
    /// build does not know (never read as a more permissive tier).
    pub fn mode_tier(&self) -> Option<crate::ModeTier> {
        Some(match self {
            Self::ReadOnly => crate::ModeTier::ReadOnly,
            Self::Ask => crate::ModeTier::Ask,
            Self::Auto => crate::ModeTier::Auto,
            Self::FullAccess => crate::ModeTier::FullAccess,
            Self::HarnessDefault | Self::Other(_) => return None,
        })
    }
}

/// `hub/targets/list` params.
pub type TargetsListParams = Empty;

/// `hub/targets/list` result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetsListResult {
    /// Every target.
    pub targets: Vec<TargetEntry>,
}

/// `hub/targets/add` params.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetsAddParams {
    /// The label; must be unique.
    pub name: TargetName,
    /// How to reach it.
    pub transport: TargetTransport,
    /// Whether to connect.
    pub enabled: bool,
}

/// Result of `hub/targets/add`, `hub/targets/update`, `hub/targets/enable`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetResult {
    /// The target after the change.
    pub target: TargetEntry,
}

/// `hub/targets/update` params: a patch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetsUpdateParams {
    /// The target.
    pub id: TargetId,
    /// New label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<TargetName>,
    /// New transport.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<TargetTransport>,
    /// New default tier for its new threads; only on a hub whose entries carry `defaultTier`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_tier: Option<TargetDefaultTier>,
}

/// `hub/targets/remove` params. Removing a target deletes its cache rows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetsRemoveParams {
    /// The target.
    pub id: TargetId,
}

/// `hub/targets/enable` params.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetsEnableParams {
    /// The target.
    pub id: TargetId,
    /// Enabled or not. Enabling an already enabled offline target is an explicit reconnect
    /// without permission to boot a stopped machine.
    pub enabled: bool,
}

/// `hub/targets/updateDaemon` params.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetsUpdateDaemonParams {
    /// The target.
    pub id: TargetId,
}

/// `hub/targets/updateDaemon` result: the daemon's answer to the hand-over.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetsUpdateDaemonResult {
    /// What the daemon does next (`exiting`).
    pub state: crate::HandoverState,
}

/// `hub/target/state` notification.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetStateParams {
    /// The target.
    pub id: TargetId,
    /// Its new state.
    pub state: ConnectionState,
    /// Whether the hub keeps it connected (the user's switch), as now.
    #[serde(default = "yes")]
    pub enabled: bool,
}

fn yes() -> bool {
    true
}

/// `hub/request` params: a HIRD request for a target. The result is the target's result in
/// current shape (or its error, passed through).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutedRequest {
    /// The target.
    pub target: TargetId,
    /// The HIRD method.
    pub method: String,
    /// Its params, in current shape.
    pub params: Value,
}

/// The hub's immutable review of a complete family across targets.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubThreadFamilyForecastResult {
    /// The reviewed root and action.
    pub selection: crate::ThreadFamilyForecastParams,
    /// Exact members in stable target/address order.
    pub members: Vec<crate::ThreadFamilyMember>,
    /// Blockers that apply to a participant or to the review as a whole.
    pub blockers: Vec<crate::ThreadFamilyBlocker>,
    /// Present only when the reviewed operation is eligible to start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest: Option<crate::Sha256Hex>,
    /// A WSL participant or coordinator can measure guest space only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub windows_host_disk_unmeasured: Option<bool>,
    /// The hub can guard a single legacy write on this older daemon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legacy_write: Option<bool>,
}

/// Roots selected for a bulk Archive review.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubThreadFamilyBulkForecastParams {
    /// Selected addresses. The hub deduplicates descendants from the live family evidence.
    pub roots: Vec<crate::Address>,
    /// Absent means Archive. Delete is only offered for an orphan selection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<crate::ThreadFamilyAction>,
}

/// Accept a family review by digest. The window allocates its operation and
/// command ids before it sends this request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubThreadFamilyApplyParams {
    /// The id of this acceptance request.
    pub op_id: crate::OpId,
    /// Stable family operation id for subsequent status reads.
    pub cleanup_id: String,
    /// The plan the window showed to the user and received confirmation for.
    pub plan_digest: crate::Sha256Hex,
}

/// Latest confirmed result for one family retention operation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubThreadFamilyUpdate {
    /// Stable operation id.
    pub cleanup_id: String,
    /// Progress and observed member outcomes.
    pub result: crate::HousekeepingStatusResult,
    /// Reviewed labels for a window that did not open the original confirmation.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub members: Vec<crate::ThreadFamilyMember>,
}

/// `hub/notification` params: a HIRD notification to or from a target.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutedNotification {
    /// The target.
    pub target: TargetId,
    /// The HIRD method.
    pub method: String,
    /// Its params, in current shape.
    pub params: Value,
}

/// `hub/rateLimits/get` params.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RateLimitsGetParams {
    /// The window shows the panel and wants fresh values: the hub asks each connected target
    /// to read its harnesses again — at most every five minutes per target — and what they
    /// answer comes as `hub/rateLimits/changed`.
    #[serde(default)]
    pub refresh: bool,
}

/// One account's rate limits, gathered from every target that uses it (D161).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountRateLimits {
    /// The account key ([`crate::RateLimitAccount::key`]); unique per provider kind.
    pub key: String,
    /// The provider kind (for the logo and colour only).
    pub kind: crate::ProviderKind,
    /// The plan as the harness names it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// The sign-in's email, for the tooltip only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    /// The windows of the most recent report about this account.
    pub windows: Vec<crate::RateLimitWindow>,
    /// When that report was made.
    pub at: crate::Timestamp,
    /// Every target that reported this account.
    pub targets: Vec<TargetId>,
    /// Every provider instance that reported this account, with its target: a new thread's
    /// picker keeps an instance whose account has reached its limit out of reach.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub instances: Vec<AccountInstance>,
    /// No connected target reports this account now: the values are the last known.
    #[serde(default)]
    pub stale: bool,
}

/// A provider instance on a target ([`AccountRateLimits::instances`]).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountInstance {
    pub target: TargetId,
    pub instance: crate::InstanceId,
}

/// `hub/rateLimits/get` result and `hub/rateLimits/changed` params.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RateLimitsResult {
    /// One entry per account that reports at least one window.
    pub accounts: Vec<AccountRateLimits>,
    /// The targets whose rate limits the hub knows: answered since the hub started (even with no
    /// reports, or with an error), have no instance with `rateLimits`, or kept from before. A target not listed (not connected yet, or not answered yet) may still turn out to
    /// be at a limit; a new-thread draft there does not take its default instance as its own
    /// yet (`new-thread-rate-limit`). Absent from an older hub.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub known: Vec<TargetId>,
}

/// `hub/preview/tunnel`: one TCP connection to `host:port` on the target, carried over this
/// attach connection's data frames instead of a hub listener (the Android client, P380). The
/// hub does one `tunnel/open` on the target and relays both ways under credit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewTunnelParams {
    pub target: TargetId,
    /// Resolved on the target; absent means `127.0.0.1`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    pub port: u16,
    /// What the client may receive before it grants more with `stream/credit`.
    pub initial_credit: u64,
}

/// `hub/preview/tunnel` result: the attach stream and what the client may send on it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewTunnelResult {
    pub stream: crate::StreamId,
    pub initial_credit: u64,
}

/// `hub/preview/tunnelClose`, either way: the tunnel on `stream` is closed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewTunnelCloseParams {
    pub stream: crate::StreamId,
}

/// Start or reuse the target’s SOCKS5 proxy.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewProxyParams {
    /// Target id.
    pub target: TargetId,
}

/// The loopback listener of the target’s SOCKS5 proxy.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewProxyResult {
    /// Local SOCKS5 port.
    pub socks_port: u16,
}

/// Start or reuse a plain forward for the system browser.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewOpenParams {
    /// Target id.
    pub target: TargetId,
    /// Target TCP port.
    pub port: u16,
    /// Target listen or loopback address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
}

/// A local forward ready for the system browser.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewOpenResult {
    /// URL the system browser can open.
    pub url: String,
    /// Local port.
    pub local_port: u16,
}

/// Close a single forwarded port.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewCloseParams {
    /// Target id.
    pub target: TargetId,
    /// Target TCP port.
    pub port: u16,
}

/// An open hub preview listener.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewListener {
    /// Target id.
    pub target: TargetId,
    /// Kind.
    pub kind: PreviewKind,
    /// Target TCP port.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// Local port.
    pub local_port: u16,
    /// Current connection count.
    pub connections: u32,
}

/// Kind of local listener.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PreviewKind {
    /// Target-wide SOCKS5 listener.
    Proxy,
    /// A single forwarded port.
    Forward,
}
/// Close a proxy on the target.
pub type PreviewProxyCloseParams = PreviewProxyParams;
/// Every open listener.
pub type PreviewListResult = Vec<PreviewListener>;
/// Closing a proxy has no result fields.
pub type PreviewProxyCloseResult = Empty;
/// Closing a forward has no result fields.
pub type PreviewCloseResult = Empty;
/// Listing listeners takes no arguments.
pub type PreviewListParams = Empty;

/// Hub → window. The hub supplies the source connection’s target.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserCallParams {
    /// Source target.
    pub target: TargetId,
    /// Thread and action from its daemon.
    #[serde(flatten)]
    pub call: crate::BrowserCallParams,
}

/// The window’s reply passes through the hub.
pub type BrowserCallResult = crate::BrowserCallResult;

// ── Target inboxes and integrator channels (docs/16-external-dialogs.md, P418) ──────────────

/// The thread id a [`RequestLocation`] carries for a request in a target's inbox (a dialog an
/// integrator opened without a thread). Only the hub and its windows use it, for the reminder,
/// the feed and the visible-cards report; it is never sent to a target, which answers inbox
/// requests through `inbox/respond`. No thread id a harness makes starts with `~`.
pub const INBOX_THREAD: &str = "~inbox";

impl RequestLocation {
    /// The location of a request in `target`'s inbox.
    pub fn inbox(target: TargetId, request_id: crate::RequestId) -> Self {
        Self { target, thread_id: crate::ThreadId::new(INBOX_THREAD), request_id }
    }

    /// Whether this is a request in a target's inbox rather than in a thread.
    pub fn is_inbox(&self) -> bool {
        self.thread_id.as_str() == INBOX_THREAD
    }
}

/// One integrator channel of a target, as the hub last heard of it (`channel/registered`,
/// `channel/closed`, `inbox/list`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubChannel {
    pub channel_id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The integrator is still connected to its `hirdd`.
    pub connected: bool,
}

/// One target's inbox as the hub holds it: the open dialogs raised without a thread, and the
/// target's channels. Kept in the hub's memory only, never in the cache file.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetInbox {
    pub target: TargetId,
    /// Open requests, oldest first. Terminal ones are dropped.
    #[serde(default)]
    pub requests: Vec<crate::RequestItem>,
    #[serde(default)]
    pub channels: Vec<HubChannel>,
}

/// `hub/inbox/list`'s answer: every target's inbox.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InboxListResult {
    pub targets: Vec<TargetInbox>,
}

#[cfg(test)]
mod index_patch_tests {
    use super::*;
    use crate::ThreadSummary;

    fn row() -> ThreadSummary {
        serde_json::from_value(serde_json::json!({
            "id": "t1", "title": "One", "instance": "fake", "cwd": "/home/user/project", "state": "idle",
            "control": "free", "originKind": "interactive", "createdAt": "2026-11-27T00:00:00Z",
            "updatedAt": "2026-11-27T00:00:00Z", "branch": "main",
            "hold": { "by": "target/a-long-parent-thread-id", "label": "Held for review", "at": "2026-11-27T00:00:00Z" }
        })).unwrap()
    }

    fn patch_of(prev: &ThreadSummary, next: &ThreadSummary) -> IndexPatch {
        let (set, unset) = summary_diff(prev, next);
        IndexPatch { target: TargetId::new("t"), thread_id: next.id.clone(), token: crate::SyncToken::new("x"), set, unset, hash: summary_hash(next) }
    }

    #[test]
    fn a_patch_carries_changed_and_removed_fields_and_rebuilds_the_summary() {
        let prev = row();
        let mut next = prev.clone();
        next.preview = "working".into();
        next.branch = None;
        let p = patch_of(&prev, &next);
        assert_eq!(p.set.keys().map(String::as_str).collect::<Vec<_>>(), ["preview"]);
        assert_eq!(p.unset, ["branch"]);
        assert_eq!(apply_index_patch(&prev, &p), Some(next));
    }

    #[test]
    fn a_patch_on_another_base_is_refused() {
        let prev = row();
        let mut next = prev.clone();
        next.preview = "working".into();
        let p = patch_of(&prev, &next);
        let mut other = prev;
        other.title = "Renamed elsewhere".into();
        assert_eq!(apply_index_patch(&other, &p), None, "the title would be wrong");
    }

    #[test]
    fn packed_rows_unpack_to_the_same_summaries_except_lean_fields() {
        let mut running = row();
        running.id = "t2".into();
        running.state = crate::ThreadState::Running;
        running.preview = "working".into();
        let mut idle = row();
        idle.preview = "said hello".into();
        let mut archived = row();
        archived.id = "t3".into();
        archived.archived = true;
        archived.model = Some("opus".into());
        let rows = vec![running.clone(), idle.clone(), archived.clone()];
        let packed = pack_rows(&rows);
        assert_eq!(packed.partial, [1, 2]);
        let back: Vec<ThreadSummary> = unpack_rows(&packed).unwrap().into_iter().map(|v| serde_json::from_value(v).unwrap()).collect();
        assert_eq!(back[0], running, "an active row is whole");
        let mut lean_idle = idle;
        lean_idle.hold = None;
        assert_eq!(back[1], lean_idle);
        assert_eq!(back[1].hold, None, "an inactive row's hold is left for its open view");
        let mut lean_archived = archived;
        lean_archived.model = None;
        lean_archived.hold = None;
        lean_archived.native_id = None;
        assert_eq!(back[2], lean_archived);
        // The shared folder, project and branch are sent once.
        // The folder all three share is sent once.
        let text = serde_json::to_string(&packed).unwrap();
        assert_eq!(text.matches("/home/user/project").count(), 1, "{text}");
    }

    #[test]
    fn the_hash_is_stable_across_a_round_trip() {
        let s = row();
        let back: ThreadSummary = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(summary_hash(&s), summary_hash(&back));
    }

    /// [`pack_rows`] before it skipped the unshared fields' text, kept as the reference.
    #[allow(clippy::cast_possible_truncation, reason = "a copy of the original, casts included")]
    fn pack_rows_reference(rows: &[ThreadSummary]) -> PackedRows {
        use std::collections::HashMap;
        let mut out = PackedRows::default();
        let mut keys: HashMap<String, i64> = HashMap::new();
        let mut shared: HashMap<Vec<u8>, i64> = HashMap::new();
        let mut buf = Vec::new();
        for (i, row) in rows.iter().enumerate() {
            let Ok(Value::Object(fields)) = serde_json::to_value(row) else { continue };
            let active = row.turn_active == Some(true)
                || matches!(row.state, crate::ThreadState::Running | crate::ThreadState::NeedsAttention | crate::ThreadState::Waiting);
            let mut lean = false;
            let mut packed = Vec::with_capacity(fields.len() * 2);
            for (k, v) in fields {
                if PACK_DEFAULTS.iter().any(|(d, value)| *d == k && value() == v) {
                    continue;
                }
                let dropped = (!active && INACTIVE_LEAN.contains(&k.as_str())) || (row.archived && ARCHIVED_LEAN.contains(&k.as_str()));
                if dropped {
                    lean |= v != Value::String(String::new());
                    continue;
                }
                let next = keys.len() as i64;
                let ki = *keys.entry(k.clone()).or_insert_with(|| { out.keys.push(k.clone()); next });
                let text = serde_json::to_vec(&v).unwrap_or_default();
                if text.len() >= 8 && !UNSHARED.contains(&k.as_str()) {
                    let si = match shared.get(&text) {
                        Some(si) => *si,
                        None => {
                            let deep = share_inside(&v, &mut shared, &mut out.shared, &mut buf);
                            let si = out.shared.len() as i64;
                            out.shared.push(deep);
                            shared.insert(text, si);
                            si
                        }
                    };
                    packed.push(Value::from(-ki - 1));
                    packed.push(Value::from(si));
                } else {
                    packed.push(Value::from(ki));
                    packed.push(v);
                }
            }
            if lean {
                out.partial.push(i as u32);
            }
            out.rows.push(packed);
        }
        out
    }

    /// Rows that touch every branch of packing: defaults at and off their value, lean
    /// fields empty and set, short and long values, repeated objects and strings, unshared
    /// fields that repeat.
    fn varied_rows() -> Vec<ThreadSummary> {
        (0..64)
            .map(|i| {
                let mut v = serde_json::to_value(row()).unwrap();
                v["id"] = format!("t{i}").into();
                v["title"] = if i % 5 == 0 { "Same long title for several".into() } else { format!("Title {i}").into() };
                v["preview"] = if i % 7 == 0 { "".into() } else { format!("preview of {i} with some text").into() };
                v["state"] = ["idle", "running", "needsAttention", "waiting", "idle"][i % 5].into();
                v["archived"] = (i % 6 == 0).into();
                v["fast"] = (i % 9 == 0).into();
                v["children"] = (i % 4).into();
                v["agents"] = if i % 8 == 0 { "allow".into() } else { "ask".into() };
                v["control"] = if i % 10 == 0 { "held".into() } else { "free".into() };
                v["branch"] = if i % 2 == 0 { "main".into() } else { format!("feature/a-long-branch-{}", i % 3).into() };
                v["cwd"] = format!("/home/user/project-{}", i % 3).into();
                if i % 3 == 0 {
                    v["project"] = serde_json::json!({ "path": format!("/home/user/project-{}/.git", i % 3), "displayName": "project" });
                    v["spawnedBy"] = format!("target/parent-thread-{}", i % 2).into();
                }
                if i % 4 == 1 {
                    v["model"] = "a-model-name".into();
                    v["nativeId"] = format!("native-{i}").into();
                    v["turnActive"] = true.into();
                }
                serde_json::from_value(v).unwrap()
            })
            .collect()
    }

    #[test]
    fn packing_matches_the_reference_exactly() {
        let rows = varied_rows();
        let packed = pack_rows(&rows);
        let reference = pack_rows_reference(&rows);
        assert_eq!(packed, reference);
        assert_eq!(serde_json::to_vec(&packed).unwrap(), serde_json::to_vec(&reference).unwrap());
        let raw: Vec<String> = rows.iter().map(|r| serde_json::to_string(r).unwrap()).collect();
        assert_eq!(pack_raw_rows(&raw), packed);
        assert!(!packed.partial.is_empty() && !packed.shared.is_empty());
    }
}

#[cfg(test)]
mod request_feed_patch_tests {
    use super::*;

    fn item(id: &str, created_ms: i64, title: &str) -> RequestFeedItem {
        RequestFeedItem {
            location: RequestLocation { target: TargetId::new("t"), thread_id: crate::ThreadId::new("th"), request_id: crate::RequestId::new(id) },
            item_id: crate::ItemId::new(id),
            worker: "w".into(),
            kind: "Approval".into(),
            title: title.into(),
            decisions: None,
            created_ms,
        }
    }

    #[test]
    fn a_patch_carries_only_what_changed_and_rebuilds_the_list() {
        let old = RequestFeed { revision: 4, items: vec![item("a", 1, "A"), item("b", 2, "B"), item("c", 3, "C")] };
        let new = RequestFeed { revision: 5, items: vec![item("a", 1, "A"), item("c", 3, "C2"), item("d", 4, "D")] };
        let patch = old.diff(&new).expect("a patch");
        assert_eq!((patch.base, patch.revision), (4, 5));
        assert_eq!(patch.set, vec![item("c", 3, "C2"), item("d", 4, "D")]);
        assert_eq!(patch.remove, vec![item("b", 2, "B").location]);
        let mut held = old;
        assert!(held.apply(&patch));
        assert_eq!(held, new);
        // Not its base: nothing changes.
        assert!(!held.apply(&patch));
        assert_eq!(held, new);
    }

    #[test]
    fn an_order_a_patch_cannot_rebuild_sends_the_whole_list() {
        // The same creation time, the new entry ahead of an old one: a client cannot tell.
        let old = RequestFeed { revision: 1, items: vec![item("a", 5, "A")] };
        let new = RequestFeed { revision: 2, items: vec![item("b", 5, "B"), item("a", 5, "A")] };
        assert!(old.diff(&new).is_none());
    }
}
