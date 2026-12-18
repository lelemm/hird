//! Hub-specific additions to the attach protocol of [`hird_protocol::attach`].
//!
//! `hird_protocol::attach` defines the core (`hub/hello`, `hub/shutdown`, targets, connection
//! state, the routing envelope) and says the hub and window packages refine it. These are the
//! refinements this hub serves. The window and the hub are always the same build, so these
//! are not versioned either.
//!
//! ## How a window follows a thread
//!
//! 1. `hub/request { target, method: "thread/subscribe", params: { threadId, epoch?, afterSeq? } }`.
//!    The hub holds the one upstream subscription (shared by every window) and answers once
//!    the thread is in the cache: `replay` with nothing to replay when the window's position
//!    is exactly the cache's; `replay` from the window's own position when the hub's ring of
//!    recent events covers it, the missed events (collapsed) sent before any live one (P617);
//!    otherwise `reset` with the cache's position.
//! 2. On `reset`, read the thread from the cache file — items and position in one read
//!    transaction ([`crate::cache::Cache::thread`]). A client on another machine sends
//!    `thread/read`; the hub answers its first page from the cache while it holds the thread
//!    live and current, else relays it to the target (P617).
//! 3. Apply `hub/notification { method: "thread/event" }` events whose position is strictly
//!    after the one you read. The hub forwards an event only after committing it, so nothing
//!    is missed and nothing is applied twice.
//! 4. [`names::THREAD_RESET`] means the hub rebuilt the thread (its journal was reset): read
//!    it from the cache again.
//!
//! `thread/ack` from a window is answered and ignored: the hub acknowledges what it has
//! committed itself.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use hird_protocol::rpc::ErrorObject;
use hird_protocol::{ClientId, JournalPosition, OpId, Sha256Hex, TargetId, ThreadId, ThreadSummary, UploadId};

use crate::settings::HubSettings;

mod ssh;
pub use ssh::*;

/// Additional attach method names.
pub mod names {
    /// Hub → capable client after hello, and all attached clients on change.
    pub const DIAGNOSTICS_CONFIG: &str = "hub/diagnostics/config";
    /// Hub → capable client, one snapshot request.
    pub const DIAGNOSTICS_REQUEST: &str = "hub/diagnostics/request";
    /// Client → hub, a bounded snapshot after reattach or in answer to a request.
    pub const DIAGNOSTICS_EVENTS: &str = "hub/diagnostics/events";
    /// Hub → window notification: a cached thread was rebuilt; re-read it from the cache.
    pub const THREAD_RESET: &str = "hub/thread/reset";
    /// Hub → window notification: the target list changed (added, renamed, removed,
    /// enabled); params are a `TargetsListResult`.
    pub const TARGETS_CHANGED: &str = "hub/targets/changed";
    /// Hub → window notification `{ target }`: a `thread/sync` page landed in the cache.
    pub const INDEX_CHANGED: &str = "hub/index/changed";
    /// Hub → window notification `{ target }`: the target's providers in the cache were replaced.
    pub const PROVIDERS_CHANGED: &str = "hub/providers/changed";
    /// Window → hub: find threads across every target in the cached index, by id or by a
    /// fuzzy title match, one page at a time ([`crate::find`]).
    pub const THREADS_FIND: &str = "hub/threads/find";
    /// Window → hub `{ query, prefix?, target?, cursor? }`: full-text hits, backfill and missed targets.
    pub const THREADS_FIND_TEXT: &str = "hub/threads/findText";
    /// Window → hub `{ id, target? }`: find a thread by id on every connected target (or one),
    /// asking each `hirdd` — which asks its harnesses — when no index has it
    /// (`thread/lookup`). Result: [`LookupResult`].
    pub const THREADS_LOOKUP: &str = "hub/threads/lookup";
    /// Window → hub `{ id }`: the target's recent connection steps, for diagnostics
    /// ([`TargetLogResult`]). Never message content.
    pub const TARGETS_LOG: &str = "hub/targets/log";
    /// Window → hub: every thread's view preferences (pin, mute, dismiss: D92), from the hub's
    /// durable store ([`ViewGetResult`]).
    pub const VIEW_GET: &str = "hub/view/get";
    /// Window → hub: change one thread's view preferences ([`ViewSetParams`] → [`ViewSetResult`]).
    pub const VIEW_SET: &str = "hub/view/set";
    /// Window → hub: change several at once, e.g. "Dismiss all" of a temporary project
    /// ([`ViewSetManyParams`] → [`ViewGetResult`] with the entries changed).
    pub const VIEW_SET_MANY: &str = "hub/view/setMany";
    /// Window → hub: which threads this window shows now ([`ViewShowingParams`] → `{}`). The
    /// hub marks a thread `unseen` when its turn ends while no window shows it (D114).
    pub const VIEW_SHOWING: &str = "hub/view/showing";
    /// Hub → window notification: view preferences changed ([`ViewChangedParams`]), so every
    /// window agrees.
    pub const VIEW_CHANGED: &str = "hub/view/changed";
    /// Window → hub: the user's thread tags, one list for every target and project
    /// ([`TagsResult`]). A thread names its tags in its view preferences (`tags`).
    pub const TAGS_GET: &str = "hub/tags/get";
    /// Window → hub: add a tag or change one ([`TagPutParams`] → [`TagPutResult`]).
    pub const TAGS_PUT: &str = "hub/tags/put";
    /// Window → hub: delete a tag ([`TagDeleteParams`] → `{}`); every thread loses it, and the
    /// changed threads arrive as `hub/view/changed`.
    pub const TAGS_DELETE: &str = "hub/tags/delete";
    /// Hub → window notification: the tag list changed ([`TagsResult`]), so every window agrees.
    pub const TAGS_CHANGED: &str = "hub/tags/changed";
    /// Hub → window notification `{ target }`: a target's discovery caps in the cache changed.
    pub const DISCOVERY_CHANGED: &str = "hub/discovery/changed";
    /// Window → hub `{ id }`: a target's projects, from the cache (`{ projects }`).
    pub const PROJECTS_LIST: &str = "hub/projects/list";
    /// Hub → window notification `{ target }`: a target's projects in the cache were replaced
    /// (on connect). Changes while connected also arrive as routed `project/updated`.
    pub const PROJECTS_CHANGED: &str = "hub/projects/changed";
    /// Window → hub: the hub's status (build, attached windows, why it is staying up, files).
    pub const STATUS: &str = "hub/status";
    /// Local-only: record that this host's hub is disabled, checkpoint and shut down.
    pub const LOCAL_RETIRE: &str = "hub/local/retire";
    /// Window → hub: read the hub settings.
    pub const SETTINGS_GET: &str = "hub/settings/get";
    /// Window → hub: change the hub settings (a patch).
    pub const SETTINGS_UPDATE: &str = "hub/settings/update";
    /// Hub → window notification ([`super::TailscaleAttach`]): whether the hub accepts attaches
    /// over Tailscale now, and where. Sent whenever it changes; `hub/status` has the current one.
    pub const TAILSCALE_STATUS: &str = "hub/tailscale/status";
    /// Window → hub: reconnect a target now (user request), skipping the backoff. Never
    /// starts a stopped WSL distro.
    pub const TARGETS_RECONNECT: &str = "hub/targets/reconnect";
    /// Window → hub: **Start it** — connect a target whose machine is not running (status
    /// `stopped`), which boots the WSL distro. `{ id }`; answered `{}` once the target is
    /// connected, or with an error carrying the reason (code `start_failed`).
    pub const TARGETS_START: &str = "hub/targets/start";
    /// Window → hub: the WSL distros installed on this PC, for Settings → Targets
    /// ([`super::WslDistrosResult`]). Asks `wsl.exe -l -v` and `-l --running -q`, which start
    /// nothing. An empty list on a host that is not Windows; code `wsl_unavailable` when there
    /// is no `wsl.exe`, `wsl_failed` (with the reason) when listing fails.
    pub const WSL_DISTROS: &str = "hub/wsl/distros";
    /// Window → hub: clear the cache ("clear cache"). Drafts are not touched.
    pub const CACHE_CLEAR: &str = "hub/cache/clear";
    /// Window → hub: store a `ui_state` value in the cache (the hub is its only writer).
    pub const UI_STATE_SET: &str = "hub/uiState/set";
    /// Window → hub: read `ui_state` values from the cache. A window on this machine reads the
    /// cache file itself; a client on another machine (the Android app) asks this.
    pub const UI_STATE_GET: &str = "hub/uiState/get";
    /// Window → hub: list drafts.
    pub const DRAFTS_LIST: &str = "hub/drafts/list";
    /// Window → hub: store a draft.
    pub const DRAFTS_PUT: &str = "hub/drafts/put";
    /// Window → hub: delete a draft.
    pub const DRAFTS_DELETE: &str = "hub/drafts/delete";
    /// Window → hub: list operations whose outcome is not yet known or was uncertain.
    pub const OPERATIONS_LIST: &str = "hub/operations/list";
    /// Window → hub: the user has seen an uncertain operation; forget it.
    pub const OPERATIONS_DISMISS: &str = "hub/operations/dismiss";
    /// Window → hub, test builds only (`HubConfig::test_methods`): drop a target's connection
    /// as if the link had died.
    pub const DEBUG_DROP_CONNECTION: &str = "hub/debug/dropConnection";

    // ── Uploads (docs/06-attachments.md) — see [`super::UploadStartParams`] ─────────────
    /// Window → hub: upload a local file, or a draft's stored clipboard bytes, to a target
    /// ([`super::UploadStartParams`] → [`super::UploadStartResult`]). The hub reads and hashes
    /// the file itself; progress and the outcome arrive as notifications.
    pub const UPLOAD_START: &str = "hub/upload/start";
    /// Window → hub: stop an upload ([`super::UploadHandleParams`] → `{}`). The outcome is
    /// still reported by `hub/upload/done`, with the error `upload_cancelled`.
    pub const UPLOAD_CANCEL: &str = "hub/upload/cancel";
    /// Window → hub: every unfinished upload ([`super::UploadListResult`]), for a window that
    /// attached while uploads were running.
    pub const UPLOAD_LIST: &str = "hub/upload/list";
    /// Hub → every window: an upload's progress ([`super::UploadProgressParams`]).
    pub const UPLOAD_PROGRESS: &str = "hub/upload/progress";
    /// Hub → every window: an upload finished, failed, or was cancelled
    /// ([`super::UploadDoneParams`]). Sent exactly once per handle.
    pub const UPLOAD_DONE: &str = "hub/upload/done";
    /// Window → hub: start storing bytes that exist only in the window's memory (a clipboard
    /// image) in the durable draft store ([`super::BlobBeginParams`] → [`super::BlobBeginResult`]).
    pub const BLOB_BEGIN: &str = "hub/drafts/blob/begin";
    /// Window → hub: the next bounded chunk of a blob ([`super::BlobAppendParams`] →
    /// [`super::BlobAppendResult`]). At most [`super::BLOB_CHUNK_MAX`] bytes before encoding.
    pub const BLOB_APPEND: &str = "hub/drafts/blob/append";
    /// Window → hub: all bytes sent ([`super::BlobRef`] → [`super::DraftBlob`]).
    pub const BLOB_END: &str = "hub/drafts/blob/end";
    /// Window → hub: the stored blobs, of one draft or all ([`super::BlobListParams`] →
    /// [`super::BlobListResult`]).
    pub const BLOB_LIST: &str = "hub/drafts/blob/list";
    /// Read a bounded piece of a complete draft blob.
    pub const BLOB_READ: &str = "hub/drafts/blob/read";
    /// Window → hub: forget a blob (its chip was removed) ([`super::BlobRef`] → `{}`).
    pub const BLOB_DELETE: &str = "hub/drafts/blob/delete";

    // ── Imports from any client (P445, docs/07-ui.md#importing-from-the-phone) ──────────────
    // A theme, a font or a skill picked on a device that is not the hub's (the phone) is stored
    // by the hub exactly as an import on the hub's computer, so every client sees it. Bytes come
    // over the attach link; a font's through the draft blob store first.
    /// Client → hub: add a theme to the stored library and select it
    /// ([`super::ThemeImportParams`] → [`super::UiStateChangedParams`]). The hub validates it
    /// as the desktop does; a duplicate name keeps the existing entry and is refused.
    pub const THEMES_IMPORT: &str = "hub/themes/import";
    /// Client → hub: store a font from a complete blob ([`super::FontImportParams`] →
    /// [`super::HubFont`]). The blob is deleted whatever the outcome.
    pub const FONTS_IMPORT: &str = "hub/fonts/import";
    /// Client → hub: the fonts imported into HIRD on the hub's computer (`{}` →
    /// [`super::FontsListResult`]).
    pub const FONTS_LIST: &str = "hub/fonts/list";
    /// Client → hub: a bounded piece of an imported font ([`super::FontReadParams`] →
    /// [`super::FontReadResult`]), for a client to keep its own copy.
    pub const FONTS_READ: &str = "hub/fonts/read";
    /// Hub → every client: a font was imported; list the fonts again (`{}`).
    pub const FONTS_CHANGED: &str = "hub/fonts/changed";
    /// Hub → every client: the hub changed a stored window choice itself (a theme import)
    /// ([`super::UiStateChangedParams`]).
    pub const UI_STATE_CHANGED: &str = "hub/uiState/changed";

    // ── SSH setup, verify, and revoke (docs/02-architecture.md#setting-up-an-ssh-connection) ──
    // Each runs short `ssh` sessions from the hub, one after another, and only while the
    // server's target has no live connection (refused with `target_connected` otherwise).
    /// Window → hub: contact the server and read its host key ([`super::SshConnParams`] →
    /// [`super::SshHostKey`]). Unreachable: code `ssh_unreachable`.
    pub const SSH_REACH: &str = "hub/ssh/reach";
    /// Window → hub: the user confirmed this host key; trust it (in HIRD's own known-hosts
    /// file) and try signing in with no password ([`super::SshProbeParams`] →
    /// [`super::SshProbeResult`]).
    pub const SSH_PROBE: &str = "hub/ssh/probe";
    /// Window → hub: sign in once with a password or a key file, generate HIRD's own key,
    /// and append its public half to `authorized_keys` ([`super::SshSignInParams`] →
    /// [`super::SshInstalledKey`]). The password is used once and wiped; the session stays
    /// open until `verify` or `removeKey` decides whether the line stays.
    pub const SSH_SIGN_IN: &str = "hub/ssh/signIn";
    /// Window → hub: sign in again with HIRD's key alone ([`super::SshConnParams`] → `{}`).
    /// During setup, success keeps the line; on its own, it checks that password-less access
    /// still works.
    pub const SSH_VERIFY: &str = "hub/ssh/verify";
    /// Window → hub: after a failed verify, remove the line just added and confirm it is gone
    /// ([`super::SshConnParams`] → `{}`).
    pub const SSH_REMOVE_KEY: &str = "hub/ssh/removeKey";
    /// Window → hub: **Revoke** — close the target's connection, remove exactly HIRD's line
    /// (matched by the key itself), and delete HIRD's key ([`super::SshConnParams`] →
    /// [`super::SshRevokeResult`]). Refused with `nothing_to_revoke` when HIRD installed
    /// nothing; a no-op when it was already revoked. Unreachable: code `ssh_unreachable`,
    /// and the key is kept.
    pub const SSH_REVOKE: &str = "hub/ssh/revoke";
    /// Window → hub: the user removed HIRD's line by hand; delete HIRD's key
    /// ([`super::SshConnParams`] → `{}`).
    pub const SSH_REMOVED_BY_HAND: &str = "hub/ssh/removedByHand";
    /// Window → hub: what HIRD did on each SSH server ([`super::SshRecordsResult`]).
    pub const SSH_RECORDS: &str = "hub/ssh/records";
    /// Hub → window notification: the SSH records changed; ask `hub/ssh/records` again.
    pub const SSH_CHANGED: &str = "hub/ssh/changed";
}

/// Error codes the hub adds (the `code` strings of [`hird_protocol::rpc::ErrorObject`]).
pub mod codes {
    /// The window is newer than the hub: send `hub/shutdown`, then start the newer hub.
    pub const HUB_OUTDATED: &str = "hub_outdated";
    /// The window is older than the hub: tell the user to update HIRD. Never replace the hub.
    pub const WINDOW_OUTDATED: &str = "window_outdated";
    /// `hub/hello` must be the first message.
    pub const HELLO_REQUIRED: &str = "hello_required";
    /// The hub's own lifecycle (`hub/shutdown`, start at login, the idle exit) is decided on
    /// its computer: a client attached over Tailscale never stops or replaces the hub
    /// (docs/14-android.md).
    pub const REMOTE_NOT_ALLOWED: &str = "remote_not_allowed";
    /// The method is the hub's own business and cannot be routed (`initialize`, `mesh/deliver`…).
    pub const NOT_ROUTABLE: &str = "not_routable";
    /// `hub/notifications/respond`: the request list changed since the client saw it, or the
    /// request no longer needs the user. Nothing was answered.
    pub const STALE: &str = "stale";
    /// A target name is empty or already used.
    pub const NAME_TAKEN: &str = "name_taken";
    /// The upload was cancelled (`hub/upload/cancel`).
    pub const UPLOAD_CANCELLED: &str = "upload_cancelled";
    /// The hub could not read the file to upload (missing, a directory, no permission), or it
    /// changed while it was being uploaded.
    pub const FILE_UNREADABLE: &str = "file_unreadable";
    /// No such draft blob, or it is not complete.
    pub const BLOB_NOT_FOUND: &str = "blob_not_found";
    /// `hub/targets/start` did not end connected; the message says why.
    pub const START_FAILED: &str = "start_failed";
    /// `hub/targets/updateDaemon`: this hub holds no newer `hirdd` for the target than the one
    /// serving (no bundle, a development build, or the same or an older build).
    pub const UPDATE_UNAVAILABLE: &str = "update_unavailable";
    /// `hub/wsl/distros`: this PC has no `wsl.exe`.
    pub const WSL_UNAVAILABLE: &str = "wsl_unavailable";
    /// `hub/wsl/distros`: `wsl.exe` failed; the message is its reason in plain words.
    pub const WSL_FAILED: &str = "wsl_failed";
    /// An SSH setup step was asked for while the server's target is connected (or another
    /// setup step for it is running).
    pub const TARGET_CONNECTED: &str = "target_connected";
    /// The SSH server could not be reached (or no longer accepts HIRD's key, for Revoke).
    pub const SSH_UNREACHABLE: &str = "ssh_unreachable";
    /// An SSH setup step failed; the message is the plain-words reason or the SSH error.
    pub const SSH_FAILED: &str = "ssh_failed";
    /// Revoke on a server where HIRD installed nothing.
    pub const NOTHING_TO_REVOKE: &str = "nothing_to_revoke";
    /// `hub/tailnet/add`: the server refused a sign-in without credentials; ask for a
    /// password or a key file and call it again.
    pub const SSH_SIGN_IN_NEEDED: &str = "ssh_sign_in_needed";
    /// `hub/tailnet/*`: the machine's HIRD could not be enrolled (too old, refused, or the
    /// session broke); the message says why.
    pub const TAILNET_NOT_ENROLLED: &str = "tailnet_not_enrolled";
    /// `hub/tailnet/*`: the hub cannot do it now (Tailscale does not know this hub's node, the
    /// target is not connected or not of the right kind); the message says why.
    pub const TAILNET_UNAVAILABLE: &str = "tailnet_unavailable";
}

/// `hub/thread/reset` params.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadResetParams {
    /// The target.
    pub target: TargetId,
    /// The thread.
    pub thread_id: ThreadId,
    /// The position the rebuilt cache is valid at.
    pub position: JournalPosition,
}

/// One installed WSL distro (`hub/wsl/distros`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WslDistroEntry {
    /// Its name, as `wsl.exe -d` takes it.
    pub name: String,
    /// Windows' default distro.
    pub default: bool,
    /// Running now.
    pub running: bool,
    /// WSL version (1 or 2), when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u8>,
}

/// `hub/wsl/distros` result.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WslDistrosResult {
    /// In the order `wsl.exe` lists them.
    pub distros: Vec<WslDistroEntry>,
}

/// Why the hub is staying up.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BusyReasons {
    /// Windows attached.
    pub windows: u32,
    /// Threads running or waiting for an answer, on enabled targets (last known state).
    pub active_threads: u32,
    /// Routed requests waiting for a target's answer.
    pub pending_requests: u32,
    /// Mesh messages queued in the relay, or receipts not yet handed back.
    pub messages_in_flight: u32,
    /// Uploads not yet finished.
    #[serde(default)]
    pub uploads: u32,
}

/// `hub/local/retire` params.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalRetireParams {
    /// This explicit retirement attempt.
    pub op_id: OpId,
}

/// `hub/status` result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusResult {
    /// The hub's build.
    pub build: String,
    /// The hub's process id.
    pub pid: u32,
    /// Why it is staying up.
    pub busy: BusyReasons,
    /// The hub settings.
    pub settings: HubSettings,
    /// The cache file the window reads.
    pub cache_file: String,
    /// This host's client id (as sent to every `hirdd`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<ClientId>,
    /// Attaches over Tailscale (docs/02-architecture.md#attaching-over-tailscale).
    #[serde(default)]
    pub tailscale: TailscaleAttach,
    /// Clients attached over Tailscale that have sent hello, including update-only clients.
    #[serde(default)]
    pub remote_clients: usize,
}

/// Whether the hub accepts attaches over Tailscale (`hub/status`, `hub/tailscale/status`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum TailscaleAttach {
    /// The setting is off: the hub listens only on its local socket.
    #[default]
    Off,
    /// The setting is on and the hub is asking Tailscale for this host's addresses.
    Starting,
    /// Listening on these `address:port`s, for connections from this Tailscale login only.
    Listening {
        /// The bound addresses (Tailscale IPv4 and IPv6 only).
        addresses: Vec<String>,
        /// The host's own Tailscale login, the only one accepted.
        login: String,
        /// Tailscale addresses of this host the hub could not bind yet (in use, or not yet
        /// assigned): it keeps trying them, waiting longer each time, up to a minute
        /// (docs/02-architecture.md#attaching-over-tailscale). Empty: listening on all of them.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        retrying: Vec<RetryingAddress>,
    },
    /// The setting is on but the hub cannot listen (no Tailscale, not running, not logged in,
    /// or binding failed). The hub tries again, waiting longer each time up to a minute, and
    /// whenever the setting changes.
    Unavailable {
        /// Why, for the user.
        reason: String,
    },
}

/// A Tailscale address the hub is not listening on yet ([`TailscaleAttach::Listening`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RetryingAddress {
    /// The `address:port` the hub tries to bind.
    pub address: String,
    /// Why the last try failed, for the user.
    pub reason: String,
}

/// `hub/settings/update` params (a patch).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsUpdateParams {
    /// Keep running always.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub always: Option<bool>,
    /// Idle period before exit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_exit_secs: Option<u64>,
    pub explanations: Option<hird_protocol::ExplanationModels>,
    pub notifications: Option<hird_protocol::attach::NotificationSettings>,
    /// Allow the Android client over Tailscale.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tailscale_attach: Option<bool>,
    /// Allow client connection diagnostics uploads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnostic_telemetry: Option<bool>,
    /// Automatically settle threads after observing a newly merged pull request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_settle_on_pr_merge: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_call_policy: Option<hird_protocol::AgentCallPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_call_ring_secs: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_call_quiet_periods: Option<Vec<hird_protocol::AgentCallQuietPeriod>>,
    /// Empty string selects the system time zone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_zone: Option<String>,
}

/// `hub/settings/get` and `hub/settings/update` result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsResult {
    /// The settings now.
    pub settings: HubSettings,
    pub effective_time_zone: String,
    /// Attaching over Tailscale now (follows `settings.tailscaleAttach` a moment later; then
    /// `hub/tailscale/status`).
    #[serde(default)]
    pub tailscale: TailscaleAttach,
}

/// `hub/targets/reconnect` and `hub/debug/dropConnection` params.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetRef {
    /// The target.
    pub id: TargetId,
}

/// `hub/uiState/set` params.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiStateSetParams {
    /// Key.
    pub key: String,
    /// Value; `null` deletes the key.
    pub value: Value,
}

/// `hub/uiState/get` params.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiStateGetParams {
    /// The keys wanted.
    pub keys: Vec<String>,
}

/// `hub/uiState/get` result: the stored values; a key with no value is absent.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiStateGetResult {
    pub values: serde_json::Map<String, Value>,
}

/// A draft: unsent composer text and its attachments. User data, never part of the cache.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Draft {
    /// The window's key for the composer (a thread, or "new thread on target X").
    pub key: String,
    /// The target, when the draft belongs to one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<TargetId>,
    /// The thread, when the draft belongs to one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<ThreadId>,
    /// The text.
    pub text: String,
    /// Attachments, as the window describes them.
    #[serde(default)]
    pub attachments: Vec<Value>,
    /// Last change, milliseconds since the Unix epoch (set by the hub).
    #[serde(default)]
    pub updated_at_ms: i64,
}

/// `hub/drafts/list` result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftsListResult {
    /// Every draft.
    pub drafts: Vec<Draft>,
}

/// `hub/drafts/delete` params.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftKey {
    /// The draft's key.
    pub key: String,
}

/// What the hub knows about a state-changing operation it routed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OperationState {
    /// Sent; no answer yet.
    Sent,
    /// The connection dropped before the answer: it may or may not have taken effect. Shown
    /// to the user; never re-sent automatically.
    Uncertain,
}

/// A routed operation still in flight (or uncertain). Its params are never stored: they may
/// hold a secret answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Operation {
    /// The operation id.
    pub op_id: OpId,
    /// The target.
    pub target: TargetId,
    /// The method.
    pub method: String,
    /// The thread, when the params named one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<ThreadId>,
    /// State.
    pub state: OperationState,
    /// When it was sent, milliseconds since the Unix epoch.
    pub created_at_ms: i64,
}

/// `hub/operations/list` result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperationsListResult {
    /// Operations.
    pub operations: Vec<Operation>,
}

/// `hub/operations/dismiss` params.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperationRef {
    /// The operation.
    pub op_id: OpId,
}

/// `hub/threads/lookup` params.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LookupParams {
    /// The HIRD thread id or the harness's own conversation id.
    pub id: String,
    /// Only this target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<TargetId>,
}

/// One thread found by `hub/threads/lookup`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LookupHit {
    /// Its target.
    pub target: TargetId,
    /// Its summary (it is now in that target's index, and so in the cache).
    pub thread: ThreadSummary,
}

/// `hub/threads/lookup` result.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LookupResult {
    /// What was found.
    pub threads: Vec<LookupHit>,
    /// Targets that could not be asked (offline, or the lookup failed).
    #[serde(default)]
    pub unreachable: Vec<TargetId>,
}

/// One step of a target's connection, for the diagnostics view.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionStep {
    /// When, milliseconds since the Unix epoch.
    pub at_ms: i64,
    /// What: `connecting`, `opened`, `negotiated`, `ready`, `failed`, `closed`, `incompatible`,
    /// `disabled`, `offline`.
    pub step: String,
    /// Detail, shown as-is (a reason, the daemon's build). Never message content.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// `hub/targets/log` result: oldest first, at most the last 50 steps.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetLogResult {
    /// The steps.
    pub steps: Vec<ConnectionStep>,
}

/// One thread's view preferences, kept by the hub on this computer (D92): user data, in the
/// durable store beside drafts, never in the disposable cache and never on the target. A
/// thread with none has no entry.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadView {
    /// The target.
    pub target: TargetId,
    /// The thread.
    pub thread_id: ThreadId,
    /// Pinned.
    #[serde(default)]
    pub pinned: bool,
    /// Muted.
    #[serde(default)]
    pub muted: bool,
    /// A timed mute ends then (RFC 3339). The hub keeps no timer: the window compares it with
    /// the time when it draws.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub muted_until: Option<String>,
    /// Dismissed: hidden by the window. The target keeps indexing it; search still finds it.
    #[serde(default)]
    pub dismissed: bool,
    /// A turn ended while no window showed the thread (D114). Set by the hub; cleared by the
    /// window that opens it.
    #[serde(default)]
    pub unseen: bool,
    /// Keep an idle orphan in the ordinary thread list with its attribution intact.
    #[serde(default)]
    pub kept_as_thread: bool,
    /// Settled by the user, agent or merge monitor; independent of pin and mute.
    #[serde(default)]
    pub settled: bool,
    /// "Tell me when it finishes" (P629): how the hub tells the user when the thread's turn
    /// ends with nothing it started still running. On until the user turns it off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finish_notice: Option<hird_protocol::attach::FinishNotice>,
    /// The ids of the user's tags on this thread ([`ThreadTag`]), in the order they were put on.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
}

impl ThreadView {
    /// Whether the entry says anything (an empty one is removed).
    pub fn is_empty(&self) -> bool {
        !self.pinned && !self.muted && !self.dismissed && !self.unseen && !self.kept_as_thread && !self.settled && self.muted_until.is_none() && self.finish_notice.is_none() && self.tags.is_empty()
    }

    /// Kept by the user: the target's discovery caps must not cut it (`thread/keep`). A tagged
    /// thread is one the user filed, so it is kept too.
    pub fn keeps(&self) -> bool {
        self.pinned || self.muted || self.kept_as_thread || self.settled || !self.tags.is_empty()
    }
}

/// The longest tag name, in characters.
pub const TAG_NAME_MAX: usize = 40;
/// The longest tag description, in characters.
pub const TAG_DESCRIPTION_MAX: usize = 500;
/// The most tags the hub keeps.
pub const TAGS_MAX: usize = 200;

/// One of the user's thread tags: a single list for the whole hub — not per target, project or
/// machine. User data, kept in the durable store beside the view preferences.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadTag {
    /// A stable id the window makes up when it creates the tag; renaming keeps it.
    pub id: String,
    /// The name the user gave it (unique, ignoring case).
    pub name: String,
    /// Its colour, `#rrggbb`.
    pub color: String,
    /// What the tag is for (may be empty).
    #[serde(default)]
    pub description: String,
}

impl ThreadTag {
    /// The tag as it should be stored, or why it cannot be: the name and description trimmed,
    /// the colour in lower case.
    pub fn normalized(mut self) -> Result<Self, String> {
        self.id = self.id.trim().to_owned();
        self.name = self.name.trim().to_owned();
        self.description = self.description.trim().to_owned();
        self.color = self.color.trim().to_ascii_lowercase();
        if self.id.is_empty() || self.id.len() > 64 || !self.id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            return Err("A tag needs an id of letters, digits, '-' and '_'.".into());
        }
        if self.name.is_empty() {
            return Err("A tag needs a name.".into());
        }
        if self.name.chars().count() > TAG_NAME_MAX {
            return Err(format!("A tag name has at most {TAG_NAME_MAX} characters."));
        }
        if self.description.chars().count() > TAG_DESCRIPTION_MAX {
            return Err(format!("A tag description has at most {TAG_DESCRIPTION_MAX} characters."));
        }
        let hex = self.color.strip_prefix('#').unwrap_or("");
        if hex.len() != 6 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err("A tag colour is written #rrggbb.".into());
        }
        Ok(self)
    }
}

/// `hub/tags/get` result, and `hub/tags/changed` params: every tag, in the user's order.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TagsResult {
    /// The tags.
    pub tags: Vec<ThreadTag>,
}

/// `hub/tags/put` params: a new tag (an id the hub does not know) or a change to one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TagPutParams {
    /// The tag as it should be.
    pub tag: ThreadTag,
}

/// `hub/tags/put` result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TagPutResult {
    /// The tag as stored.
    pub tag: ThreadTag,
}

/// `hub/tags/delete` params.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TagDeleteParams {
    /// The tag.
    pub id: String,
}

/// `hub/view/get` result (also the `hub/view/setMany` result: the entries changed).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ViewGetResult {
    /// Every thread that has a preference.
    pub views: Vec<ThreadView>,
    /// `hub/view/get` only (P619): a digest of the whole list, to send back next time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    /// The list is the one `revision` names, which the window already holds: `views` is empty.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unchanged: bool,
}

/// `hub/view/get` params (P619): the revision the window holds, if any.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ViewGetParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
}

/// A digest of a view list (FNV-1a 64 of its JSON).
pub fn views_revision(views: &[ThreadView]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in serde_json::to_vec(views).unwrap_or_default() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:016x}")
}

/// `hub/view/set` params: a patch of one thread's view preferences.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ViewSetParams {
    /// The target.
    pub target: TargetId,
    /// The thread.
    pub thread_id: ThreadId,
    /// Pin or unpin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned: Option<bool>,
    /// Mute or unmute (`false` also clears `mutedUntil`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub muted: Option<bool>,
    /// With `muted: true`: when the mute ends; `null`: until unmuted.
    #[serde(default, skip_serializing_if = "Option::is_none", with = "double_option")]
    pub muted_until: Option<Option<String>>,
    /// Dismiss or restore.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dismissed: Option<bool>,
    /// Mark or clear "finished while nobody looked" (D114).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unseen: Option<bool>,
    /// Change an idle orphan's visibility without altering its historical attribution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kept_as_thread: Option<bool>,
    /// Settle or unsettle without changing the other preferences.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settled: Option<bool>,
    /// Turn "Tell me when it finishes" on (`notify`, `call`) or off (`null`) (P629).
    #[serde(default, skip_serializing_if = "Option::is_none", with = "double_option")]
    pub finish_notice: Option<Option<hird_protocol::attach::FinishNotice>>,
    /// The thread's tags, all of them (replaces the list; `[]` removes every tag). Ids the hub
    /// does not know are dropped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<String>>,
}

/// `hub/view/set` result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ViewSetResult {
    /// The entry after the change.
    pub view: ThreadView,
}

/// `hub/view/setMany` params.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ViewSetManyParams {
    /// The changes.
    pub entries: Vec<ViewSetParams>,
}

/// One thread a window shows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShownThread {
    /// The target.
    pub target: TargetId,
    /// The thread.
    pub thread_id: ThreadId,
}

/// `hub/view/showing` params: everything this window shows now (replaces the last report).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ViewShowingParams {
    /// The threads on screen.
    #[serde(default)]
    pub threads: Vec<ShownThread>,
}

/// `hub/view/changed` params: the entries as they are now (an empty one was cleared).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ViewChangedParams {
    /// The changed entries.
    pub views: Vec<ThreadView>,
}

// ── Uploads ───────────────────────────────────────────────────────────────────────────────
//
// The window never opens a connection to a target and never puts a file into a JSON message
// (docs/06-attachments.md). It names the file; the hub, on the same computer, reads it,
// hashes it on its worker pool, and sends it on the target's one connection as bulk data
// under credit, behind control traffic. Bytes that exist only in the window's memory (a
// clipboard image) are first stored in the hub's durable draft store as a *blob*, in bounded
// chunks, and uploaded from there — so they survive a hub restart and can be sent again when
// the draft's target changes.
//
// ```text
// hub/drafts/blob/begin { draft, name, size, mediaType? }      → { blobId }      (clipboard only)
// hub/drafts/blob/append { blobId, offset, dataBase64 } …      → { received }
// hub/drafts/blob/end { blobId }                               → DraftBlob
// hub/upload/start { target, draft?, path | blobId, name?, mediaType? } → { handle }
//   ← hub/upload/progress { handle, target, draft?, uploadId?, phase, sent, total } …
//   ← hub/upload/done { handle, target, draft?, uploadId?, name, size, mediaType?, sha256?, skipped, error? }
// turn/start { input: [ { type: "image" | "file", uploadId, name, mediaType } … ] } (hub/request)
// ```
//
// An `uploadId` is only meaningful on the target that issued it: when a draft's target
// changes, the window calls `hub/upload/start` again for the new target (content addressing
// makes a repeat cheap: `skipped` says no bytes were sent).

/// The largest chunk `hub/drafts/blob/append` accepts, before base64.
pub const BLOB_CHUNK_MAX: usize = 512 * 1024;

/// `hub/upload/start` params. Exactly one of `path` and `blobId`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UploadStartParams {
    /// The target to upload to.
    pub target: TargetId,
    /// The window's key for the composer the attachment belongs to (as in [`Draft::key`]).
    /// Carried back in progress and done notifications; nothing else.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<String>,
    /// An absolute path to a file on this computer. The hub reads it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// A blob in the draft store (`hub/drafts/blob/*`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blob_id: Option<String>,
    /// The name the agent sees. Default: the file's name, or the blob's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The media type, when the window knows better than the hub's sniffing (which recognises
    /// PNG, JPEG, GIF, WebP and PDF by content). The target sniffs again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_type: Option<String>,
    /// A file chosen for a pending external dialog.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dialog: Option<hird_protocol::DialogUploadScope>,
}

/// `hub/upload/start` result: the hub's handle for this upload. Errors found later (the file
/// is unreadable, too large, the target dropped) arrive in `hub/upload/done`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UploadStartResult {
    /// The handle (`hu_…`), unique within this hub's run.
    pub handle: String,
}

/// `hub/upload/cancel` params.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UploadHandleParams {
    /// The handle.
    pub handle: String,
}

/// Where an upload is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum UploadPhase {
    /// The hub is reading the file to compute its SHA-256.
    Hashing,
    /// Waiting for a free upload slot on the target.
    Queued,
    /// `upload/begin` sent.
    Beginning,
    /// Sending bytes.
    Sending,
    /// All bytes sent; the target is verifying them (`upload/end`).
    Verifying,
}

/// `hub/upload/progress` params (also each entry of `hub/upload/list`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UploadProgressParams {
    /// The handle.
    pub handle: String,
    /// The target.
    pub target: TargetId,
    /// The draft, as given to `hub/upload/start`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<String>,
    /// The target's id for the upload, once `upload/begin` has answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upload_id: Option<UploadId>,
    /// The phase.
    pub phase: UploadPhase,
    /// Bytes handed to the connection so far.
    pub sent: u64,
    /// The file's size (0 until it is known).
    pub total: u64,
}

/// `hub/upload/list` result.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UploadListResult {
    /// Unfinished uploads, oldest first.
    pub uploads: Vec<UploadProgressParams>,
}

/// `hub/upload/done` params: exactly one per handle.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UploadDoneParams {
    /// The handle.
    pub handle: String,
    /// The target.
    pub target: TargetId,
    /// The draft, as given to `hub/upload/start`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<String>,
    /// On success: the id to put in `image` and `file` input parts on this target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upload_id: Option<UploadId>,
    /// The name sent (the target sanitises it; `name` in the journaled part is the final one).
    pub name: String,
    /// Bytes.
    pub size: u64,
    /// The media type the hub determined (by content), or the window's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_type: Option<String>,
    /// The content's full SHA-256, once computed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<Sha256Hex>,
    /// The target already had this content: no bytes were sent.
    #[serde(default)]
    pub skipped: bool,
    /// Why it failed: `limit_exceeded`, `file_unreadable`, `blob_not_found`, `target_offline`,
    /// `upload_mismatch`, `upload_cancelled`, or a target's error passed through. The message
    /// is meant to be shown as-is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorObject>,
}

/// `hub/drafts/blob/begin` params.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlobBeginParams {
    /// The draft (composer key) it belongs to; deleting the draft deletes its blobs.
    pub draft: String,
    /// The name it will be uploaded under (e.g. `screenshot-2026-11-20-1405.png`).
    pub name: String,
    /// The media type, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_type: Option<String>,
    /// Total bytes that will be appended.
    pub size: u64,
}

/// `hub/drafts/blob/begin` result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlobBeginResult {
    /// The blob (`b_…`).
    pub blob_id: String,
}

/// `hub/drafts/blob/append` params. Chunks must arrive in order (`offset` = bytes so far).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlobAppendParams {
    /// The blob.
    pub blob_id: String,
    /// Where this chunk starts.
    pub offset: u64,
    /// The bytes, standard base64 with padding; at most [`BLOB_CHUNK_MAX`] before encoding.
    pub data_base64: String,
}

impl BlobAppendParams {
    /// Splits `bytes` into append requests of at most [`BLOB_CHUNK_MAX`] bytes each.
    pub fn chunks<'a>(blob_id: &'a str, bytes: &'a [u8]) -> impl Iterator<Item = BlobAppendParams> + 'a {
        use base64::Engine as _;
        bytes.chunks(BLOB_CHUNK_MAX).enumerate().map(move |(i, chunk)| BlobAppendParams {
            blob_id: blob_id.to_owned(),
            offset: (i * BLOB_CHUNK_MAX) as u64,
            data_base64: base64::engine::general_purpose::STANDARD.encode(chunk),
        })
    }
}

/// `hub/drafts/blob/append` result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlobAppendResult {
    /// Bytes stored so far.
    pub received: u64,
}

/// `hub/drafts/blob/end` and `hub/drafts/blob/delete` params.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlobRef {
    /// The blob.
    pub blob_id: String,
}

/// The next chunk of a draft blob for local preview.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlobReadParams {
    /// The complete draft blob.
    pub blob_id: String,
    /// The next byte offset.
    pub offset: u64,
}

/// A complete blob in the draft store (`hub/drafts/blob/end` result).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftBlob {
    /// The blob.
    pub blob_id: String,
    /// Its draft.
    pub draft: String,
    /// Its name.
    pub name: String,
    /// Its media type, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_type: Option<String>,
    /// Bytes.
    pub size: u64,
    /// Full SHA-256.
    pub sha256: Sha256Hex,
}

/// `hub/drafts/blob/list` params.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlobListParams {
    /// Only this draft's blobs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<String>,
}

/// `hub/drafts/blob/list` result.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlobListResult {
    /// Complete blobs, oldest first.
    pub blobs: Vec<DraftBlob>,
}

/// The draft key a client stores an import's bytes under (`hub/drafts/blob/begin`):
/// `import/<opId>`. Such blobs belong to no draft; the hub deletes one when it is imported,
/// and sweeps the ones left behind as it does a device's.
pub fn import_blob_key(op: &OpId) -> String {
    format!("import/{}", op.as_str())
}

/// `hub/themes/import` params.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThemeImportParams {
    /// The operation (invariant 10): a result that never arrived is shown as unknown, and the
    /// import is not sent again by itself.
    pub op_id: OpId,
    /// The theme file's text (UTF-8 JSON, at most 16 KiB).
    pub json: String,
}

/// `hub/uiState/changed` params, and the `hub/themes/import` result: a stored window choice
/// and its new value.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiStateChangedParams {
    /// Key (`theme`).
    pub key: String,
    /// The stored value.
    pub value: Value,
}

/// `hub/fonts/import` params.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FontImportParams {
    /// The operation; also the blob's key ([`import_blob_key`]).
    pub op_id: OpId,
    /// A complete blob holding the font file; its name gives the extension.
    pub blob_id: String,
}

/// A font imported into HIRD on the hub's computer: `<data>/fonts/<id>/<file>`, as the
/// desktop's Import font… stores it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubFont {
    /// The folder: the file's SHA-256, lowercase hex.
    pub id: String,
    /// The file in it (`font.ttf`, `font.otf`, `font.ttc`).
    pub file: String,
    /// Bytes.
    pub size: u64,
    /// The families in the file (each face's first name), so a client that does not draw
    /// custom fonts can list them without copying the file.
    #[serde(default)]
    pub families: Vec<String>,
}

/// `hub/fonts/list` result.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FontsListResult {
    /// Every imported font, by id.
    pub fonts: Vec<HubFont>,
}

/// `hub/fonts/read` params.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FontReadParams {
    /// The font's id.
    pub id: String,
    /// Its file.
    pub file: String,
    /// The first byte wanted.
    pub offset: u64,
}

/// `hub/fonts/read` result: at most [`BLOB_CHUNK_MAX`] bytes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FontReadResult {
    /// The bytes from `offset`, standard base64.
    pub data_base64: String,
    /// The file's size.
    pub size: u64,
}

/// Absent = `None`, `null` = `Some(None)`, a value = `Some(Some(value))`.
mod double_option {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub(super) fn serialize<T: Serialize, S: Serializer>(value: &Option<Option<T>>, serializer: S) -> Result<S::Ok, S::Error> {
        match value {
            Some(inner) => inner.serialize(serializer),
            None => serializer.serialize_none(),
        }
    }

    pub(super) fn deserialize<'de, T: Deserialize<'de>, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Option<T>>, D::Error> {
        Option::<T>::deserialize(deserializer).map(Some)
    }
}
