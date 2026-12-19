//! The agent mesh as it crosses the protocol (docs/10-agent-mesh.md#in-the-protocol).
//!
//! Direction matters here. `mesh/relay` and `mesh/query` are requests **`hirdd` originates**
//! and the host answers (the one exception to "the host sends requests"); `mesh/query`,
//! `mesh/deliver`, `mesh/receipt`, and `mesh/roster` are sent by the host to a target.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{
    Address, EffortId, InstanceId, MeshPeer, MessageId, ModeId, ModeInfo, ModelId, OpId, ProjectIconRepoIdentity, ProjectId,
    ProjectRef, ProviderDescriptor, Delivery, TargetId, TargetName, TargetPath, ThreadState, Timestamp, TurnId,
};
use crate::macros::{open_enum, open_union};

/// The calling agent declares its own thread's objective complete.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MeshSettleThreadParams {
    /// Stamped by hirdd from the caller's attachment, scoped to the connected target.
    pub thread_id: super::ThreadId,
    /// Deduplicates a repeated request, even after the user manually unsettles.
    pub op_id: OpId,
}

open_enum! {
    /// What a mesh message is.
    pub enum MeshMessageKind fallback Unknown {
        /// An agent's message.
        Message = "message",
        /// A worker's final answer to its parent, sent once for the turn the spawn started.
        Result = "result",
        /// HIRD itself speaking. Passive: never wakes a thread; handed over with the next turn
        /// or `wait`.
        Notice = "notice",
    }
}

/// A message between two agents. Sender and body are separate fields all the way to the
/// harness.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MeshMessage {
    /// Unique; every hop deduplicates by it.
    pub id: MessageId,
    /// Stamped by `hirdd` from the sender's attachment ticket, never by the agent. For a
    /// `notice`, the thread the notice is about.
    pub from: Address,
    /// Whether the sending harness skips approvals, stamped from its effective mode by hirdd.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender_skips_approvals: Option<bool>,
    /// The recipient.
    pub to: Address,
    /// What it is.
    pub kind: MeshMessageKind,
    /// The body. Text only.
    pub text: String,
    /// The message this replies to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_reply_to: Option<MessageId>,
    /// When the sender's `hirdd` stored it.
    pub sent_at: Timestamp,
    /// Position in the sender-to-recipient sequence (starts at 1). The recipient's dispatcher
    /// hands messages over in this order.
    pub seq: u64,
    /// The orchestration root this message belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<Address>,
    /// `queue` (absent) or `now` (docs/10-agent-mesh.md#queued-or-now).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<Delivery>,
    /// Prompt a worker once if this message from its parent starts a turn that ends silently.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report_reminder: Option<bool>,
    /// The sender's project, stamped by the sender's `hirdd` (cross-machine-projects). The
    /// recipient names it in the frame when it is not the recipient's own project. A label
    /// only: absent from an older `hirdd`, and for a sender in no registered project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender_project: Option<MeshProjectLabel>,
}

/// A thread's project as other agents are told it (cross-machine-projects).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MeshProjectLabel {
    /// The project's name.
    pub name: String,
    /// Its P481 repository identity, when known. Two projects are the same when their known
    /// identities are equal; without one, a project is only itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<ProjectIconRepoIdentity>,
}

/// Which project a hub-answered query is about (cross-machine-projects). Exactly one of the
/// two is used: `identity` (a `known` P481 identity) wins over `name`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MeshProjectSelector {
    /// The project's P481 repository identity (`known` only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<ProjectIconRepoIdentity>,
    /// The project's name, matched exactly after case folding.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// One registration of a project on one target.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MeshProjectCheckout {
    /// The target.
    pub target: TargetId,
    /// Its name.
    pub target_name: TargetName,
    /// Whether the hub is connected to it now.
    pub reachable: bool,
    /// The registration on that target.
    pub project_id: ProjectId,
    /// Its folder, absolute on that target.
    pub folder: TargetPath,
}

/// A project as the hub knows it: every registration that shares one identity.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MeshProjectInfo {
    /// The project's name (the earliest registration's).
    pub name: String,
    /// Its identity; absent for a registration without a known one (a project on its own).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<ProjectIconRepoIdentity>,
    /// Its registrations, by target name.
    pub checkouts: Vec<MeshProjectCheckout>,
}

open_enum! {
    /// How the recipient handled a peer message.
    pub enum DeliveryHandling fallback Unknown {
        /// Added to the recipient's running turn.
        Steered = "steered",
        /// The harness accepted it for the next boundary of its running turn.
        NextBoundary = "nextBoundary",
        /// The recipient's running turn was interrupted and a new one started with it.
        InterruptedAndDelivered = "interruptedAndDelivered",
        /// The recipient was idle; a turn started with it.
        Delivered = "delivered",
        /// It waits in the mailbox (`reason` says why).
        Queued = "queued",
    }
}

open_enum! {
    /// How far a message got.
    pub enum ReceiptStatus fallback Unknown {
        /// Stored in the recipient's mailbox on its target.
        Delivered = "delivered",
        /// Stored, and waiting; `reason` says for what.
        Queued = "queued",
        /// Could not be delivered at all; `reason` says why.
        Failed = "failed",
        /// The harness may have accepted it; it will not be sent again.
        OutcomeUnknown = "outcomeUnknown",
    }
}

open_enum! {
    /// Why a message is queued or failed.
    pub enum ReceiptReason fallback Unknown {
        /// The recipient's target is offline; the hub holds it.
        TargetOffline = "targetOffline",
        /// No hub is attached to the sender's target; it waits in the outbox.
        HubUnavailable = "hubUnavailable",
        /// The recipient is running a turn.
        RecipientBusy = "recipientBusy",
        /// The recipient is waiting on an approval or question from the user.
        AwaitingUser = "awaitingUser",
        /// Another program holds the recipient (including idle in a terminal).
        InUseElsewhere = "inUseElsewhere",
        /// The orchestration's budget ran out.
        BudgetExhausted = "budgetExhausted",
        /// No such address.
        UnknownAddress = "unknownAddress",
        /// The recipient was deleted.
        ThreadDeleted = "threadDeleted",
        /// Delete closed admission before this message could be accepted.
        RecipientDeleting = "recipient_deleting",
        /// A mesh limit was exceeded.
        LimitExceeded = "limitExceeded",
        /// The mesh policy refused it.
        PolicyDenied = "policyDenied",
        /// The recipient's target does not accept messages from other targets.
        RemoteDisallowed = "remoteDisallowed",
        /// The recipient was stopped and is held until its stopper or the user messages it.
        Stopped = "stopped",
        /// `now` was asked toward a thread that is not beneath the sender: delivered as `queue`.
        NotBeneathSender = "notBeneathSender",
    }
}

/// A delivery receipt.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Receipt {
    /// How far it got.
    pub status: ReceiptStatus,
    /// Why it is queued or failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<ReceiptReason>,
    /// Text for the agent and the user, shown as-is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// How the harness took the message, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handling: Option<DeliveryHandling>,
}

/// `mesh/relay` (target → hub): carry a message to another target. The hub answers once the
/// message is in its durable relay queue. Retried by the target until answered; the message id
/// makes a repeat harmless.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MeshRelayParams {
    /// The message.
    pub message: MeshMessage,
}

/// `mesh/deliver` (hub → target): put a message into a recipient's mailbox. The target
/// answers once it is on disk. Retried by the hub until answered.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MeshDeliverParams {
    /// The message.
    pub message: MeshMessage,
}

/// Result of `mesh/relay` and `mesh/deliver`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MeshReceiptResult {
    /// How far the message got, as far as the answering side knows.
    pub receipt: Receipt,
}

/// `mesh/receipt` (hub → source target): a relayed message moved on (for example it reached
/// the recipient's mailbox after its target came back), so the sender's `meshSent` item can
/// be updated.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MeshReceiptParams {
    /// The message.
    pub message_id: MessageId,
    /// Its new receipt.
    pub receipt: Receipt,
}

/// A filter for `listThreads`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MeshThreadFilter {
    /// Only threads in the caller's orchestration.
    #[serde(default)]
    pub mine: bool,
    /// Only threads spawned by this thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub children_of: Option<Address>,
    /// Only running threads.
    #[serde(default)]
    pub running: bool,
    /// Only threads of this project (its cross-target key or path).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// Free text matched against title and preview.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Upper bound on results.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    /// Include idle, archived, and automated threads (by default only active ones).
    #[serde(default)]
    pub include_inactive: bool,
    /// Only threads in this state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<ThreadState>,
    /// The cursor of a previous page (bound to the filter and to a snapshot of the results).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

/// `listModels`: the instances on the destination and their models.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ListModelsQuery {}

/// `listThreads`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ListThreadsQuery {
    /// The filter.
    #[serde(default)]
    pub filter: MeshThreadFilter,
}

/// `readThread`: recent messages, or the last answer, of a thread there.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReadThreadQuery {
    /// The thread.
    pub thread: Address,
    /// Only the last agent answer.
    #[serde(default)]
    pub last_answer_only: bool,
    /// Upper bound on the reply in bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_bytes: Option<u64>,
}

/// `spawnThread`: start a new thread there, as a child of the caller.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SpawnThreadQuery {
    /// Provider instance, as returned by `listModels`.
    pub instance: InstanceId,
    /// Model, as returned by `listModels`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelId>,
    /// Effort.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<EffortId>,
    /// Working directory on the destination. When absent, the destination resolves "the same
    /// project" from `projectKey`; it confirms the directory exists before starting anything.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<TargetPath>,
    /// The caller's project cross-target key (normalised remote URL). Kept for an older
    /// destination, which resolves the checkout from it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_key: Option<String>,
    /// The project's P481 repository identity (`known` only, cross-machine-projects). A
    /// current destination resolves the checkout from it — its registration of that identity —
    /// and ignores `projectKey`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_identity: Option<ProjectIconRepoIdentity>,
    /// Title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The first message.
    pub text: String,
    /// Do not send the child's final answer back to the parent.
    #[serde(default)]
    pub detached: bool,
    /// Prompt the worker once if its initial task ends without a report to its parent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report_reminder: Option<bool>,
    /// The orchestration root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<Address>,
    /// The new thread's depth of spawning (the caller's depth plus one).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub depth: Option<u32>,
    /// Every thread above the new one, nearest first (the caller, its parent, …), so the
    /// destination can tell later who is beneath whom.
    #[serde(default)]
    pub ancestors: Vec<Address>,
    /// The mode the worker is asked to run in (`spawn_thread`'s `mode`), as `listModels`
    /// lists it for that instance. Still capped at `parentMode` (D146).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<ModeId>,
    /// The caller's effective mode when it spawned, as its own provider describes it. The
    /// destination maps it onto the worker's provider by `skipsApprovals` and `autonomy`, never
    /// to anything more permissive (D146). Absent: the caller's mode is not known, and the
    /// worker starts in its harness's default mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_mode: Option<Box<ModeInfo>>,
    /// The caller as its own target describes it (title, provider, model), so that the worker
    /// is told by name who its parent is (P442). Only a label: the parent is the stamped
    /// `caller`, never this peer's `address`. Absent: an older `hirdd`; the label falls back to
    /// the address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller_peer: Option<Box<MeshPeer>>,
    /// The caller's project, for the frame of the worker's task (a label, like `callerPeer`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller_project: Option<MeshProjectLabel>,
    /// The project of the orchestration's root (the thread a person started), stamped by the
    /// caller's `hirdd`: a worker writes to dashboards as that project, never as the project
    /// it runs in (docs/19-dashboards.md, Who may write). Absent: the worker is of no project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_project: Option<super::DashboardProject>,
    /// What HIRD tells the worker about its checkout, framed as a notice from HIRD before the
    /// task (a project cloned from a bundle has no access to `origin` there,
    /// cross-machine-projects). Plain text, written by `hirdd`, never by an agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout_note: Option<String>,
}

/// `findThreads`: find threads across every target by id or fuzzy title. Answered by the hub
/// from its own thread index (no fan-out); the query's `target` is ignored.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FindThreadsQuery {
    /// An id, an id prefix (four characters or more), an address, or words of a title.
    pub query: String,
    /// Only threads of this target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub only_target: Option<TargetId>,
    /// Only threads in this state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<ThreadState>,
    /// Only threads of the project with this name (case-folded exact match), on every target
    /// it is on (cross-machine-projects).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// The cursor of a previous page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

/// A bounded page of connection events, answered by the hub.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionDiagnosticsQuery {
    /// Hub-local client number. Defaults to the most recent capable phone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<u32>,
    /// Ask the connected phone for recent events before reading.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fresh: Option<bool>,
    /// Page size (default 20, maximum 50).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    /// Continue toward older events.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

/// `searchText`: search what was said in threads across every target that announces
/// `textSearch` (P631). Answered by the hub, which asks each connected target with a deadline;
/// the query's `target` is ignored. Pages are small: at most ten threads and 4 KiB of snippets.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SearchTextQuery {
    /// Words to find (required; never read as query syntax).
    pub query: String,
    /// Treat the last word as a prefix (at least four letters).
    #[serde(default)]
    pub prefix: bool,
    /// Only threads of this target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub only_target: Option<TargetId>,
    /// Only threads of the project with this name (case-folded exact match), on every target
    /// it is on (cross-machine-projects).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// The cursor of a previous page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

/// `listTargets`: the targets of the mesh with counts. Answered by the hub; the query's
/// `target` is ignored.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ListTargetsQuery {
    /// Also say where this project is registered, on every target (cross-machine-projects).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<MeshProjectSelector>,
}

/// `projectThreads`: `list_threads` scope `project` — one project's threads on every target
/// it is on (cross-machine-projects). Answered by the hub from its thread index (no fan-out);
/// the query's `target` is ignored.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectThreadsQuery {
    /// The project.
    pub project: MeshProjectSelector,
    /// The filter: `text`, `state`, `includeInactive`, `limit` (default 20, at most 50) and
    /// `cursor` are used; the rest is ignored.
    #[serde(default)]
    pub filter: MeshThreadFilter,
    /// Only threads of this provider (an instance id or words of its name).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
}

/// `stopThread`: interrupt a thread there. Only for the caller's own workers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct StopThreadQuery {
    /// The thread.
    pub thread: Address,
    /// Also every thread beneath it (absent: `true`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtree: Option<bool>,
    /// The agent that asked for the stop, when it is not the caller (a stop passed down a
    /// subtree across targets). Its hold names this agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<Address>,
}

/// Resolve the exact delegated plan exit of a direct worker.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WorkerPlanExitQuery {
    pub thread: Address,
    pub request_id: super::RequestId,
    pub op_id: super::OpId,
    pub proceed: bool,
}

/// `threadStates`: the current state of some threads there (used by `wait`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadStatesQuery {
    /// The threads.
    pub threads: Vec<Address>,
}

open_union! {
    /// A tool call that needs another target.
    pub enum MeshQuery tag "tool" {
        /// `list_models` there.
        ListModels(ListModelsQuery) = "listModels",
        /// `list_threads` there.
        ListThreads(ListThreadsQuery) = "listThreads",
        /// `read_thread` there.
        ReadThread(ReadThreadQuery) = "readThread",
        /// `spawn_thread` there.
        SpawnThread(SpawnThreadQuery) = "spawnThread",
        /// `stop_thread` there.
        StopThread(StopThreadQuery) = "stopThread",
        /// `decide_worker_plan` there.
        WorkerPlanExit(WorkerPlanExitQuery) = "workerPlanExit",
        /// Thread states there.
        ThreadStates(ThreadStatesQuery) = "threadStates",
        /// `find_thread` across every target (answered by the hub).
        FindThreads(FindThreadsQuery) = "findThreads",
        /// `search_threads`: what was said, across every target (answered by the hub, P631).
        SearchText(SearchTextQuery) = "searchText",
        /// `list_targets` (answered by the hub).
        ListTargets(ListTargetsQuery) = "listTargets",
        /// `list_threads` scope `project`, on every target (answered by the hub).
        ProjectThreads(ProjectThreadsQuery) = "projectThreads",
        /// `connection_diagnostics` (answered by the hub).
        ConnectionDiagnostics(ConnectionDiagnosticsQuery) = "connectionDiagnostics",
        /// What the destination has for a project it may clone (`meshClone`).
        CloneCheck(super::CloneCheckQuery) = "cloneCheck",
        /// Start a clone of the project there (`meshClone`).
        CloneStart(super::CloneStartQuery) = "cloneStart",
        /// The next bundle bytes for a clone there (`meshClone`).
        CloneChunk(super::CloneChunkQuery) = "cloneChunk",
        /// Where a clone there stands; or cancel it (`meshClone`).
        CloneStatus(super::CloneStatusQuery) = "cloneStatus",
        /// `dashboard_list` across every target (answered by the hub, docs/19-dashboards.md).
        DashboardList(super::DashboardListQuery) = "dashboardList",
        /// `dashboard_get` there.
        DashboardGet(super::DashboardGetQuery) = "dashboardGet",
        /// `dashboard_update` there.
        DashboardUpdate(super::DashboardUpdateQuery) = "dashboardUpdate",
        /// `dashboard_request_access` there.
        DashboardRequestAccess(super::DashboardRequestAccessQuery) = "dashboardRequestAccess",
    }
}

/// `mesh/query`. Sent by the source `hirdd` to the hub with `target` = destination; the hub
/// forwards the same params to the destination `hirdd` and relays the answer back.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MeshQueryParams {
    /// The calling thread, stamped by its `hirdd`.
    pub caller: Address,
    /// The destination target.
    pub target: TargetId,
    /// The query.
    pub query: MeshQuery,
}

/// A thread as `listThreads` reports it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MeshThreadInfo {
    /// Address and label.
    pub peer: MeshPeer,
    /// State.
    pub state: ThreadState,
    /// Who spawned it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spawned_by: Option<Address>,
    /// Working directory.
    pub cwd: TargetPath,
    /// Project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<ProjectRef>,
}

open_enum! {
    /// Who said a transcript entry.
    pub enum TranscriptRole fallback Unknown {
        /// The user.
        User = "user",
        /// The agent.
        Agent = "agent",
        /// Another agent, through the mesh.
        Peer = "peer",
        /// HIRD.
        Notice = "notice",
    }
}

/// One entry of a `readThread` reply.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptEntry {
    /// Who.
    pub role: TranscriptRole,
    /// The text.
    pub text: String,
    /// The sending agent, for `peer`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<Address>,
}

/// One thread's state in a `threadStates` reply.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MeshThreadState {
    /// The thread.
    pub thread: Address,
    /// Its state; absent when it does not exist.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<ThreadState>,
}

/// `listModels` reply.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ListModelsReply {
    /// The same live descriptors as the model picker.
    pub providers: Vec<ProviderDescriptor>,
}

/// `listThreads` reply.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ListThreadsReply {
    /// Matching threads (one page).
    pub threads: Vec<MeshThreadInfo>,
    /// How many threads matched in all, when the answer is paged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<u32>,
    /// The next page, when there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

/// One `findThreads` match.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FoundThreadInfo {
    /// The thread.
    pub thread: MeshThreadInfo,
    /// How it matched: `id`, `nativeId`, `address`, or `title`.
    pub matched: String,
    /// Whether an id matched in full (rather than by prefix).
    #[serde(default)]
    pub exact: bool,
}

/// `findThreads` reply: one page, best first.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FindThreadsReply {
    /// This page.
    pub results: Vec<FoundThreadInfo>,
    /// How many matched in all.
    pub total: u32,
    /// The query was an id prefix that matched several threads.
    #[serde(default)]
    pub ambiguous: bool,
    /// The next page, when there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    /// Targets that were unavailable or did not answer a live lookup.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unanswered_targets: Option<Vec<TargetName>>,
}

/// One `searchText` match: the newest matching item of one thread.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FoundTextInfo {
    /// The thread.
    pub thread: MeshThreadInfo,
    /// What matched.
    pub kind: super::TextHitKind,
    /// When it was said.
    pub at: super::Timestamp,
    /// Text around the match.
    pub snippet: String,
}

/// `searchText` reply: one page, newest first.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SearchTextReply {
    /// This page.
    pub results: Vec<FoundTextInfo>,
    /// The next page, when there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    /// Targets that were not searched (offline, late, or without `textSearch`), with why.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_searched: Option<Vec<NotSearched>>,
}

/// A target a search did not reach, and why.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct NotSearched {
    /// The target's name.
    pub target: TargetName,
    /// `offline`, `late`, `unsupported` (no `textSearch`), or `failed`.
    pub reason: String,
}

/// A client selectable without exposing its name or address.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticClient {
    /// Hub-local number.
    pub client: u32,
    /// Currently attached.
    pub online: bool,
    /// Can supply phone events.
    pub capable: bool,
}

/// A connection measurement with fixed codes and numeric payloads only.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionEvent {
    /// Unix time in milliseconds.
    pub at_ms: i64,
    /// Phone or hub.
    pub source: String,
    /// Allowlisted event code.
    pub kind: String,
    /// Measurement or state code.
    pub value: i64,
    /// Secondary state code.
    pub detail: i64,
}

/// The hub's merged timeline, including retained events while offline.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionDiagnosticsReply {
    /// Selected client, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<u32>,
    /// Outcome of the requested read or refresh.
    pub status: String,
    /// Whether collection is enabled.
    pub enabled: bool,
    /// Available client numbers and capabilities.
    pub clients: Vec<DiagnosticClient>,
    /// One page of events.
    pub events: Vec<ConnectionEvent>,
    /// Present when older events are available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

/// One target in a `listTargets` reply.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TargetCount {
    /// Immutable id.
    pub id: TargetId,
    /// The user's label.
    pub name: TargetName,
    /// Whether the hub is connected to it now.
    pub reachable: bool,
    /// Threads active there (running, waiting, or needing the user), as last known.
    pub active_threads: u32,
}

/// `listTargets` reply.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ListTargetsReply {
    /// Every target.
    pub targets: Vec<TargetCount>,
    /// The asked project's registrations, when `project` was asked for: one entry per
    /// distinct identity that matched (none when nothing did). Absent from an older hub.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projects: Option<Vec<MeshProjectInfo>>,
}

/// `projectThreads` reply: one page, most recent activity first.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectThreadsReply {
    /// This page.
    pub threads: Vec<MeshThreadInfo>,
    /// How many matched in all.
    pub total: u32,
    /// The next page, when there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    /// The project's name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The targets the project is on, by name.
    #[serde(default)]
    pub targets: Vec<TargetName>,
}

/// `readThread` reply.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReadThreadReply {
    /// Entries, oldest first.
    pub entries: Vec<TranscriptEntry>,
    /// Earlier entries were left out.
    #[serde(default)]
    pub truncated: bool,
}

/// `spawnThread` reply.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SpawnThreadReply {
    /// The new thread.
    pub thread: MeshPeer,
    /// Its first turn.
    pub turn_id: TurnId,
    /// One sentence saying which mode it runs in and why ("Runs in Bypass permissions, as its
    /// parent."), for the spawn result. Absent from an older `hirdd`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode_note: Option<String>,
}

/// `stopThread` reply.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct StopThreadReply {
    /// One per thread, the asked one first.
    #[serde(default)]
    pub results: Vec<StopResult>,
}

open_enum! {
    /// What a stop did to one thread.
    pub enum StopOutcome fallback Unknown {
        /// Its running turn ended; it is held.
        Stopped = "stopped",
        /// It was not running; it is held.
        WasNotRunning = "wasNotRunning",
        /// Its turn had not ended a few seconds after the interrupt; it is held anyway.
        DidNotRespond = "didNotRespond",
        /// It could not be reached (its machine is offline).
        Unreachable = "unreachable",
    }
}

/// One thread's stop outcome.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct StopResult {
    /// The thread.
    pub thread: Address,
    /// What happened.
    pub outcome: StopOutcome,
    /// Its title, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// More, shown as-is (e.g. whether its harness process was ended).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// `threadStates` reply.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadStatesReply {
    /// One entry per thread asked about.
    pub states: Vec<MeshThreadState>,
}

open_union! {
    /// `mesh/query` result; its `tool` matches the query's. Failures are ordinary errors
    /// (`target_offline`, `limit_exceeded`, `policy_denied`, …) with a readable message.
    pub enum MeshQueryResult tag "tool" {
        /// `listModels`.
        ListModels(ListModelsReply) = "listModels",
        /// `listThreads`.
        ListThreads(ListThreadsReply) = "listThreads",
        /// `readThread`.
        ReadThread(ReadThreadReply) = "readThread",
        /// `spawnThread`.
        SpawnThread(SpawnThreadReply) = "spawnThread",
        /// `stopThread`.
        StopThread(StopThreadReply) = "stopThread",
        /// `workerPlanExit`.
        WorkerPlanExit(super::Empty) = "workerPlanExit",
        /// `threadStates`.
        ThreadStates(ThreadStatesReply) = "threadStates",
        /// `findThreads`.
        FindThreads(FindThreadsReply) = "findThreads",
        /// `searchText`.
        SearchText(SearchTextReply) = "searchText",
        /// `listTargets`.
        ListTargets(ListTargetsReply) = "listTargets",
        /// `projectThreads`.
        ProjectThreads(ProjectThreadsReply) = "projectThreads",
        /// `connection_diagnostics` (answered by the hub).
        ConnectionDiagnostics(ConnectionDiagnosticsReply) = "connectionDiagnostics",
        /// `cloneCheck`.
        CloneCheck(super::CloneCheckReply) = "cloneCheck",
        /// `cloneStart`.
        CloneStart(super::CloneStatusReply) = "cloneStart",
        /// `cloneChunk`.
        CloneChunk(super::CloneStatusReply) = "cloneChunk",
        /// `cloneStatus`.
        CloneStatus(super::CloneStatusReply) = "cloneStatus",
        /// `dashboardList` (answered by the hub).
        DashboardList(super::DashboardListReply) = "dashboardList",
        /// `dashboardGet`.
        DashboardGet(super::DashboardToolReply) = "dashboardGet",
        /// `dashboardUpdate`.
        DashboardUpdate(super::DashboardToolReply) = "dashboardUpdate",
        /// `dashboardRequestAccess`.
        DashboardRequestAccess(super::DashboardToolReply) = "dashboardRequestAccess",
    }
}

/// One target in the roster.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RosterEntry {
    /// Immutable id.
    pub id: TargetId,
    /// The user's label.
    pub name: TargetName,
    /// Whether the hub is connected to it now.
    pub reachable: bool,
}

/// `mesh/roster` (hub → target): the target's own identity and the list of targets. Sent
/// after `initialize` and whenever it changes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MeshRosterParams {
    /// This target's id.
    pub self_id: TargetId,
    /// This target's name.
    pub self_name: TargetName,
    /// Every target in the mesh, this one included.
    pub targets: Vec<RosterEntry>,
}

open_enum! {
    /// Whether spawning, cross-target sending, and reading outside one's orchestration happen
    /// freely or ask the user first (with an ordinary request card).
    pub enum MeshPolicyMode fallback Unknown {
        /// Allowed (the default).
        Allow = "allow",
        /// Ask the first time in each thread.
        AskFirst = "askFirst",
        /// Always ask.
        AlwaysAsk = "alwaysAsk",
    }
}

/// Local runaway limits, per target.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MeshLimits {
    /// Workers per thread.
    pub workers_per_thread: u32,
    /// Depth of spawning.
    pub spawn_depth: u32,
    /// Threads running at once on this target (a thread blocked in `wait` does not count).
    pub running_threads: u32,
    /// Messages between the same two threads per window.
    pub pair_messages: u32,
    /// That window, in seconds.
    pub pair_window_secs: u32,
    /// After this many seconds undelivered, the sender gets a notice.
    pub undelivered_notice_secs: u32,
}

impl Default for MeshLimits {
    /// The documented defaults (docs/10-agent-mesh.md#local-limits).
    fn default() -> Self {
        Self {
            workers_per_thread: 8,
            spawn_depth: 3,
            running_threads: 6,
            pair_messages: 30,
            pair_window_secs: 600,
            undelivered_notice_secs: 900,
        }
    }
}

/// Allowance per orchestration root, counted across all targets.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MeshBudget {
    /// Turns started by agents (not by a person).
    pub agent_turns: u32,
    /// Threads spawned in total.
    pub threads_spawned: u32,
    /// Wall-clock seconds since a person last acted on the root;
    /// [`MeshBudget::NO_TIME_LIMIT`] (the default) means no time limit.
    pub wall_clock_secs: u64,
}

impl MeshBudget {
    /// `wall_clock_secs` meaning "no time limit" (P351): the largest value every build reads
    /// as a plain number, as `threads_spawned` already uses `u32::MAX` for "unlimited".
    pub const NO_TIME_LIMIT: u64 = u32::MAX as u64;

    /// Whether the budget has a time limit at all.
    pub fn time_limited(&self) -> bool {
        self.wall_clock_secs < Self::NO_TIME_LIMIT
    }
}

impl Default for MeshBudget {
    /// The documented defaults (docs/10-agent-mesh.md#every-orchestration-has-a-root-and-a-budget):
    /// 100 agent-started turns, no time limit (P351).
    fn default() -> Self {
        Self { agent_turns: 100, threads_spawned: 20, wall_clock_secs: Self::NO_TIME_LIMIT }
    }
}

/// The mesh policy of one target.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MeshPolicy {
    /// Allow, ask first, or always ask.
    pub mode: MeshPolicyMode,
    /// Whether agents on other targets may start or message threads here at all.
    pub accept_from_other_targets: bool,
    /// Local limits.
    pub limits: MeshLimits,
    /// Budget per orchestration root.
    pub budget: MeshBudget,
}

impl Default for MeshPolicy {
    fn default() -> Self {
        Self {
            mode: MeshPolicyMode::Allow,
            accept_from_other_targets: true,
            limits: MeshLimits::default(),
            budget: MeshBudget::default(),
        }
    }
}

/// A change to some limits. Absent fields are unchanged.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MeshLimitsPatch {
    /// See [`MeshLimits`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workers_per_thread: Option<u32>,
    /// See [`MeshLimits`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spawn_depth: Option<u32>,
    /// See [`MeshLimits`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub running_threads: Option<u32>,
    /// See [`MeshLimits`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pair_messages: Option<u32>,
    /// See [`MeshLimits`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pair_window_secs: Option<u32>,
    /// See [`MeshLimits`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undelivered_notice_secs: Option<u32>,
}

/// A change to the budget. Absent fields are unchanged.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MeshBudgetPatch {
    /// See [`MeshBudget`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_turns: Option<u32>,
    /// See [`MeshBudget`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threads_spawned: Option<u32>,
    /// See [`MeshBudget`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wall_clock_secs: Option<u64>,
}

/// A change to the policy. Absent fields are unchanged, so an older client never erases
/// settings it does not know.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MeshPolicyUpdate {
    /// New mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<MeshPolicyMode>,
    /// New remote switch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accept_from_other_targets: Option<bool>,
    /// Limit changes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limits: Option<MeshLimitsPatch>,
    /// Budget changes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget: Option<MeshBudgetPatch>,
}

/// `mesh/policy`: read the policy, and change it when `update` is present (then `opId` is
/// required).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MeshPolicyParams {
    /// Operation id, required with `update`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub op_id: Option<OpId>,
    /// The change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update: Option<MeshPolicyUpdate>,
}

/// `mesh/policy` result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MeshPolicyResult {
    /// The policy now in force.
    pub policy: MeshPolicy,
}

open_enum! {
    /// What `mesh/budget` does.
    pub enum MeshBudgetAction fallback Unknown {
        /// Report the budget.
        Status = "status",
        /// "Continue": grant another allowance and reset the clock.
        Continue = "continue",
        /// Set the root's time limit to `wallClockSecs` (P352): a person adding hours, or
        /// removing the limit (`null`). Unlike **Continue** it does not reset the clock. Only
        /// sent to a target that advertises [`Capability::BudgetTimeLimit`](super::Capability).
        SetTimeLimit = "setTimeLimit",
    }
}

/// `mesh/budget`: read or continue an orchestration's budget. Sent to the target of the root.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MeshBudgetParams {
    /// Operation id (`continue` changes state).
    pub op_id: OpId,
    /// The orchestration root.
    pub root: Address,
    /// What to do.
    pub action: MeshBudgetAction,
    /// `setTimeLimit`: the new limit, in seconds since a person last acted on the root;
    /// `null` removes the limit. Required (as a number or `null`) for `setTimeLimit`, absent
    /// otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none", with = "crate::types::double_option")]
    #[schemars(with = "Option<u64>")]
    pub wall_clock_secs: Option<Option<u64>>,
}

/// How much of a budget is used.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MeshBudgetUsage {
    /// Agent-started turns so far.
    pub agent_turns: u32,
    /// Threads spawned so far.
    pub threads_spawned: u32,
    /// Seconds since a person last acted on the root.
    pub wall_clock_secs: u64,
}

/// `mesh/budget` result, and `mesh/budget/changed` (D164).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MeshBudgetResult {
    /// The root.
    pub root: Address,
    /// The current allowance.
    pub allowance: MeshBudget,
    /// What is used of it.
    pub used: MeshBudgetUsage,
    /// Whether it has run out (messages are stored but not dispatched).
    pub exhausted: bool,
    /// Messages of this root stored but held back by the budget: the agent-started turns
    /// waiting for **Continue**. Absent from an older target (then `exhausted` alone says it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held: Option<u32>,
    /// When a person last acted on the root, so a window can show the time since without
    /// asking again (P352). Absent from an older target (then `used.wallClockSecs` says it,
    /// as of the report).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acted_at: Option<Timestamp>,
}

/// `mesh/usage` (target → hub → the root's target): what this target has spent against an
/// orchestration root that lives on another target. Counts are **cumulative** for this target
/// and root, so a repeated or reordered report is harmless: the root's target keeps the
/// highest count it has seen from each target.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MeshUsageParams {
    /// The orchestration root; its target owns the budget.
    pub root: Address,
    /// The reporting target. Checked by the hub against the connection it arrived on.
    pub source: TargetId,
    /// Agent-started turns on the reporting target against this root, in total.
    #[serde(default)]
    pub agent_turns: u32,
    /// Threads spawned on the reporting target against this root, in total.
    #[serde(default)]
    pub threads_spawned: u32,
}

/// `mesh/usage` result, from the root's target.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MeshUsageResult {
    /// The root's budget has run out: dispatch nothing more for it until it is continued.
    #[serde(default)]
    pub exhausted: bool,
    /// The root's usage across all targets, when the root's target reports it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used: Option<MeshBudgetUsage>,
}
