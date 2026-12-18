//! Threads: summaries, the index, effective capabilities, and thread-level operations
//! (docs/05-threads.md).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{
    Address, Capability, EffortId, EffortInfo, InputPart, InstanceId, ItemId, ModeId, ModeInfo, ModelId, OpId,
    PageCursor, ProjectId, Support, SyncToken, TargetPath, ThreadId, Timestamp, TurnId,
};
use crate::macros::open_enum;

open_enum! {
    /// What a thread is doing, for the sidebar.
    pub enum ThreadState fallback Unknown {
        /// Nothing running.
        Idle = "idle",
        /// A turn is running.
        Running = "running",
        /// A request (approval, question, form) is pending: an agent is blocked on the user.
        NeedsAttention = "needsAttention",
        /// The last turn failed.
        Failed = "failed",
        /// Blocked on another agent: a `wait` on other threads is in progress, or the thread
        /// has no turn of its own while its harness sub-agents still work (D188).
        Waiting = "waiting",
        /// A thread started by an agent whose last turn completed normally: its work is done.
        Done = "done",
        /// Stopped and held (docs/10-agent-mesh.md#stopping-workers): it does not start again
        /// by itself. `ThreadSummary.hold` says who stopped it.
        Stopped = "stopped",
    }
}

open_enum! {
    /// How a message reaches a thread that is running a turn
    /// (docs/10-agent-mesh.md#queued-or-now).
    pub enum Delivery fallback Unknown {
        /// Wait for the running turn to end.
        Queue = "queue",
        /// Reach it now: steered into the running turn where the harness can steer, otherwise
        /// the running turn is interrupted and a new one starts with the message.
        Now = "now",
    }
}

/// A thread that was stopped and is held: it starts again only when the one who stopped it,
/// or the user, sends it a message, or the user resumes it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadHold {
    /// The agent that stopped it; absent when the user did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<Address>,
    /// Who stopped it, for "Stopped by …".
    pub label: String,
    /// When.
    pub at: Timestamp,
}

open_enum! {
    /// Whether a chat's agent may start and message other threads without asking
    /// (docs/10-agent-mesh.md#permission-a-toggle-in-the-chat). A new chat starts on `ask`.
    pub enum AgentsPolicy fallback Unknown {
        /// The first such action in an orchestration raises a `meshPermission` request.
        Ask = "ask",
        /// No prompt; the orchestration runs within the default budget.
        Allow = "allow",
    }
}

// The enum comes from `open_enum!`, which cannot carry `#[default]`.
#[allow(clippy::derivable_impls)]
impl Default for AgentsPolicy {
    fn default() -> Self {
        AgentsPolicy::Ask
    }
}

impl AgentsPolicy {
    /// Whether agents may act without asking. A value this build does not know counts as
    /// `ask`: when unsure, ask.
    pub fn allows(&self) -> bool {
        matches!(self, AgentsPolicy::Allow)
    }
}

open_enum! {
    /// What a [`ProjectRef`] names.
    pub enum ProjectKind fallback Unknown {
        /// A project the user created: `id` names it.
        User = "user",
        /// A folder with discovered threads but no project yet; named after the folder.
        Temporary = "temporary",
    }
}

/// Where a folder sits inside a git repository (docs/05-threads.md#worktrees-that-live-somewhere-else).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RepoLocation {
    /// The repository: its shared (common) git directory. Equal for every checkout of it.
    pub repo: TargetPath,
    /// The folder relative to its checkout's root, `/`-separated: `.` for the root itself.
    pub relative: String,
    /// The checkout's root (the worktree's top-level directory).
    pub root: TargetPath,
    /// The checkout's name when it is not the repository's main checkout (`feature-x`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_name: Option<String>,
}

/// How a thread's checkout differs from origin (docs/07-ui.md#sidebar). Computed once per
/// checkout on the target, not per thread.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct GitStatus {
    /// The checked-out branch; absent on a detached head.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// What it is compared with: the branch's upstream, or the remote's default branch when it
    /// has no upstream. Absent when there is nothing to compare with (then only uncommitted
    /// changes are counted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    /// Files added relative to the base, uncommitted changes included.
    #[serde(default)]
    pub added: u32,
    /// Files modified relative to the base, uncommitted changes included.
    #[serde(default)]
    pub modified: u32,
    /// Files deleted relative to the base, uncommitted changes included.
    #[serde(default)]
    pub deleted: u32,
    /// Commits not pushed.
    #[serde(default)]
    pub ahead: u32,
    /// Commits not pulled.
    #[serde(default)]
    pub behind: u32,
    /// The checkout no longer exists on disk (a deleted worktree); the other fields are the
    /// last ones known.
    #[serde(default)]
    pub removed: bool,
    /// When this was computed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<Timestamp>,
}

open_enum! {
    /// Who may act on a thread, **from the point of view of the client receiving it**.
    pub enum Control fallback Unknown {
        /// Nobody is driving it.
        Free = "free",
        /// This client started the running turn.
        Mine = "mine",
        /// Another HIRD client attached to the same `hirdd` is driving it. Read-only.
        OtherClient = "otherClient",
        /// Another program on the target has it (a terminal session, another app). Read-only.
        External = "external",
    }
}

impl Control {
    /// Whether this client may start turns, steer, and answer requests. A control state this
    /// build does not know is treated as in use (read-only): when unsure, it is in use.
    pub fn may_act(&self) -> bool {
        matches!(self, Control::Free | Control::Mine)
    }
}

open_enum! {
    /// What the harness reports of one of its own sub-agents (D151).
    pub enum SubagentStatus fallback Unknown {
        /// It is working.
        Running = "running",
        /// It finished and handed its result back.
        Completed = "completed",
        /// It ended with an error.
        Failed = "failed",
        /// It was stopped before it finished (by the user or its parent).
        Stopped = "stopped",
    }
}

/// A conversation the **harness itself** started for one of its own agents (D151): a Claude
/// Code subagent (the `Agent` tool, a background agent, a workflow's agent) or a Codex
/// sub-agent (`spawn_agent`). Not a HIRD worker: the parent's harness runs it, inside the
/// parent's own process. Its parent is `ThreadSummary.spawnedBy`, always on the same target.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HarnessSubagent {
    /// The harness's own id for this agent, as its parent's tools name it (`AgentRef.agentId`):
    /// Claude Code's agent id, the Codex sub-agent's thread id. Opaque; for matching only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    /// The agent type or role the harness gave it ("general-purpose", "explorer"). Display
    /// only, never branched on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_type: Option<String>,
    /// What the harness last reported.
    pub status: SubagentStatus,
    /// Why HIRD cannot send to it, as a sentence for the read-only banner. Absent: it can be
    /// continued from HIRD.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_only: Option<String>,
}

open_enum! {
    /// How a thread came to exist; drives the sidebar's "hide automated" filter.
    pub enum OriginKind fallback Unknown {
        /// Started by a person in the harness's own interface.
        Interactive = "interactive",
        /// Started from HIRD (by a person or by an agent through the mesh). Always shown.
        Hird = "hird",
        /// Historical protocol-v1 spelling.
        Yaac = "yaac",
        /// Everything else (SDK, sub-agent, background worker). Hidden by default.
        Programmatic = "programmatic",
    }
}

/// The project a thread belongs to.
///
/// With `kind` present (every `ThreadSummary` from a current `hirdd`), this is a project the
/// user created (`user`, with its `id`) or a temporary one (`temporary`); `path` is then the
/// project's folder and `displayName` its name — the user's, or the folder path for a
/// temporary project. Without `kind` (`project/resolve`) it is a git identity: `path` is the
/// git common directory, or the directory itself when there is no git.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectRef {
    /// The project's folder (or the git identity; see above).
    pub path: TargetPath,
    /// The name to show.
    pub display_name: String,
    /// Normalised `origin` remote URL. Two projects with the same key on different targets are
    /// the same project. Absent: never merged across targets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cross_target_key: Option<String>,
    /// A user project or a temporary one. Absent: a git identity (`project/resolve`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<ProjectKind>,
    /// The user project, for `kind: user`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<ProjectId>,
    /// Where the project's folder sits in a git repository, when it is in one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<RepoLocation>,
}

/// The git worktree containing a working directory.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeRef {
    /// Top-level path of the worktree.
    pub path: TargetPath,
    /// Checked-out branch, when on one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
}

/// Where HIRD lists a thread that the user moved (D144): a project on the same target and,
/// optionally, one checkout of that project's repository. HIRD's own record, kept by `hirdd`
/// so every host sees it, and apart from the harness's working directory (`cwd`). While it is
/// set, `ThreadSummary.project` and `worktree` follow it rather than the folder rule.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadPlacement {
    /// The project.
    pub project: ProjectId,
    /// The checkout's root (its top-level directory), when a worktree was chosen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<TargetPath>,
    /// What the worktree level of the sidebar calls that checkout: a linked worktree's name,
    /// or the main checkout's branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_name: Option<String>,
}

/// A shell process reported running by the owning thread's harness.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunningCommand {
    /// An opaque id scoped to this owner and process run.
    pub id: String,
    /// Shell input when available, otherwise the harness description.
    pub command: String,
    /// When the harness or HIRD first observed this process run.
    pub observed_at: Timestamp,
    /// Whether the harness can stop this individual process.
    pub can_stop: bool,
    /// Same-target thread whose writer permission controls this process, if distinct.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub controller: Option<ThreadId>,
}

/// A confirmed mode change for one destination in an orchestration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadSetModeParams {
    /// Operation identity, retained across handoff.
    pub op_id: OpId,
    /// Destination conversation.
    pub thread_id: ThreadId,
    /// Target and provider that described the chosen mode.
    pub source_target: super::TargetId,
    /// Source instance on that target.
    pub source_instance: InstanceId,
    /// Source conversation title for the transcript.
    pub source_title: String,
    /// Mode selected by the user.
    pub mode: ModeInfo,
    /// The confirmation identified this recipient as needing an interruption.
    pub allow_interrupt: bool,
}

/// An immutable generated document or image published by this thread (P358).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct GeneratedArtifact {
    /// Render a raster image inside its transcript card (theme previews).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inline_preview: Option<bool>,
    /// Content-addressed snapshot, readable with upload/read on the originating target.
    pub upload_id: super::UploadId,
    /// Byte size of the published snapshot.
    pub size: u64,
    /// Suggested filename on download.
    pub name: String,
    /// Display title.
    pub title: String,
    /// When the publishing thread first presented the snapshot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published_at: Option<Timestamp>,
}

/// The agent's own short account of its latest turn, for the Updates screen (updates-gist):
/// the five W's, each present only when it means something for this turn. Written by the agent
/// through `post_update` or the `gist` of `ask_user_questions`; cleared when the next turn starts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadGist {
    /// What was done, or what is needed.
    pub what: String,
    /// Why it was done, or why it is needed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    /// Who is involved: who asked, who must act, who it waits on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub who: Option<String>,
    /// When: a deadline, a schedule, or when it happened.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
    /// Where: the branch, PR, files, machine or service concerned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub r#where: Option<String>,
    /// Questions for the user asked in plain text (not through a question tool).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub questions: Option<Vec<String>>,
    /// When the agent wrote it.
    pub at: Timestamp,
}

/// What the sidebar needs, and what the host cache stores, per thread.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadSummary {
    /// The target's pending self-wake, when supported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wake: Option<ThreadWake>,
    /// The schedule that started this thread, or that continues it (P627).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule: Option<super::ScheduleId>,
    /// The target-local hardware pressure incident coordinated by this thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_incident: Option<String>,
    /// The thread.
    pub id: ThreadId,
    /// Its provider instance. Never changes.
    pub instance: InstanceId,
    /// The harness's own conversation id (Codex `Thread.id`, the Claude session id): what a
    /// user copies from a terminal. Opaque; for finding a thread, never for routing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_id: Option<String>,
    /// Harness title, or first prompt, or user override.
    pub title: String,
    /// Short excerpt.
    #[serde(default)]
    pub preview: String,
    /// Working directory.
    pub cwd: TargetPath,
    /// Resolved repository.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<ProjectRef>,
    /// Resolved worktree.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<WorktreeRef>,
    /// Where the working directory sits in a git repository; absent outside git.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<RepoLocation>,
    /// How the thread's checkout differs from origin; absent outside git or not yet known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git: Option<GitStatus>,
    /// Branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// The model last applied, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelId>,
    /// The current model is turned off for new selections in this instance's Settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_off: Option<bool>,
    /// What it is doing.
    pub state: ThreadState,
    /// Who may act on it, relative to the receiving client.
    pub control: Control,
    /// Where it is in use when `control` is read-only (a host name, or a program), for
    /// "In use on …".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control_holder: Option<String>,
    /// The thread whose history this one began with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forked_from: Option<ThreadId>,
    /// Ordinary related conversations on this target. Never grants worker authority.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub related: Option<Vec<ThreadId>>,
    /// Existing children linked by a fork, distinct from the threads it spawned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked_children: Option<Vec<Address>>,
    /// Published documents and images. Ancestors project cards from this one record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifacts: Option<Vec<GeneratedArtifact>>,
    /// The agent's gist of its latest turn (updates-gist).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gist: Option<ThreadGist>,
    /// The agent that started this thread, possibly on another target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spawned_by: Option<Address>,
    /// Whether this HIRD worker was spawned with automatic result delivery to its parent.
    /// Absent for harness sub-agents and targets that do not report this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reports_to_parent: Option<bool>,
    /// The orchestration root this thread belongs to, when it was spawned or messaged by an
    /// agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<Address>,
    /// How many threads this one spawned. The threads themselves are found through the
    /// indexes (each child's `spawnedBy` names its parent, on any target).
    #[serde(default)]
    pub children: u32,
    /// How many threads this one has exchanged messages with, without either spawning the
    /// other.
    #[serde(default)]
    pub peers: u32,
    /// How it came to exist.
    pub origin_kind: OriginKind,
    /// Creation time.
    pub created_at: Timestamp,
    /// Last activity.
    pub updated_at: Timestamp,
    /// Archived.
    #[serde(default)]
    pub archived: bool,
    /// This chat's agents policy. Meaningful on a root thread; workers act under their
    /// root's answer.
    #[serde(default)]
    pub agents: AgentsPolicy,
    /// Set while the thread is stopped and held (state `stopped`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hold: Option<ThreadHold>,
    /// Fast mode (D125) is on for this thread: its running turn (while `state` is running)
    /// was started in fast mode, and its next turns run in it unless `turn/start` says
    /// otherwise. Only ever true while the thread's model has `fastMode`. Absent: off.
    #[serde(default)]
    pub fast: bool,
    /// Ultrafast mode is active for this session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ultrafast: Option<bool>,
    /// Where the user moved the thread in HIRD (`thread/move`, D144). Absent: it is listed
    /// where its folder puts it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement: Option<ThreadPlacement>,
    /// Set when this thread is one of the harness's own sub-agents (D151), not a HIRD worker.
    /// Its parent is `spawnedBy`. Absent: an ordinary thread (or a HIRD worker).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent: Option<HarnessSubagent>,
    /// Set when the thread cannot be used now because its instance points at another store
    /// than the one the thread is bound to (P10, P300: the instance's home or socket was
    /// changed). The reason, shown as-is. The thread is kept and works again once the instance
    /// leads back to its store. Absent: usable as far as the store goes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable: Option<String>,
    /// The mode reported for this thread, including a durable next-turn selection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<ModeId>,
    /// Whether the thread itself has a running turn, including when waiting for input.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_active: Option<bool>,
    /// Live shell processes belonging to this thread, independent of its turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub running_commands: Option<Vec<RunningCommand>>,
    /// The thread's main view; absent: the chat. `dashboard`: a dashboard thread
    /// (docs/19-dashboards.md). Set once, at `thread/start`, and kept by a fork.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surface: Option<super::ThreadSurface>,
}

/// The model / effort / mode the harness reports it is **actually** using.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AppliedSettings {
    /// Model in use.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelId>,
    /// Effort in use.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<EffortId>,
    /// Mode in use.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<ModeId>,
}

/// What a thread can do right now, computed on the target from the instance, the model, the
/// account, and the thread's state. The UI does not combine flags itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadEffective {
    /// What can be done in this thread, now.
    #[serde(default)]
    pub capabilities: Vec<Capability>,
    /// Whether the selected model can see images. Decides `image` versus `file` parts.
    pub image_input: Support,
    /// Accepted image media types, when known.
    #[serde(default)]
    pub image_formats: Vec<String>,
    /// Selectable now; empty when effort cannot be changed.
    #[serde(default)]
    pub efforts: Vec<EffortInfo>,
    /// Selectable modes.
    #[serde(default)]
    pub modes: Vec<ModeInfo>,
    /// What the harness is really using.
    #[serde(default)]
    pub applied: AppliedSettings,
}

/// An immutable proposal's identity and current decision state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PlanRevision {
    pub revision: u32,
    pub turn_id: TurnId,
    pub status: String,
    pub at: Timestamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<super::RequestId>,
}

/// List a thread's planning mode and previously proposed revisions.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadPlansListParams {
    pub thread_id: ThreadId,
}

/// Planning mode and ordered revision summaries, without their Markdown bodies.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadPlansResult {
    /// The mode to use for the next turn. Null when the provider did not report it.
    pub enabled: Option<bool>,
    /// Codex applies the selection on the next turn; Claude may be live.
    pub next_turn: bool,
    pub revisions: Vec<PlanRevision>,
}

/// Read the immutable plan body for the specified thread revision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadPlanReadParams {
    pub thread_id: ThreadId,
    pub revision: u32,
}

/// The original Markdown source of a plan revision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadPlanReadResult {
    pub markdown: String,
}

/// Set the harness planning mode for a thread without submitting a prompt.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadPlanSetParams {
    pub thread_id: ThreadId,
    pub op_id: OpId,
    pub enabled: bool,
}

/// Accept the current pending revision or send feedback to request changes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadPlanDecideParams {
    pub thread_id: ThreadId,
    pub op_id: OpId,
    pub revision: u32,
    /// True implements; false requests changes using the exact nonempty feedback.
    pub implement: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feedback: Option<String>,
}

// ── thread/sync ────────────────────────────────────────────────────────────────────────────

/// `thread/sync`: incremental thread index.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadSyncParams {
    /// The last token received; empty for a full listing.
    #[serde(default)]
    pub token: SyncToken,
    /// Upper bound on the size of the page in bytes, chosen by the client.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_bytes: Option<u64>,
}

/// `thread/sync` result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadSyncResult {
    /// Summaries added or changed since the token.
    #[serde(default)]
    pub changed: Vec<ThreadSummary>,
    /// Threads the harness positively reported gone.
    #[serde(default)]
    pub removed: Vec<ThreadId>,
    /// Token to send next time.
    pub token: SyncToken,
    /// More pages follow; call again with `token`.
    #[serde(default)]
    pub more: bool,
    /// This is (the first page of) a full listing: the client replaces its cached index for
    /// this target once the last page arrives, instead of merging.
    #[serde(default)]
    pub full: bool,
    /// Instances whose last scan failed or was incomplete. Their threads stay listed.
    #[serde(default)]
    pub stale_instances: Vec<InstanceId>,
}

/// `thread/updated` notification: one summary changed, pushed while connected.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadUpdatedParams {
    /// The new summary.
    pub thread: ThreadSummary,
    /// The index token that includes this change.
    pub token: SyncToken,
    /// Under `indexPatches` (P619): this summary's revision on this connection, the base of
    /// a later `thread/patched`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rev: Option<u64>,
}

/// `thread/patched` notification (P619, under the client feature `indexPatches`): a summary
/// change, as the top-level fields that differ from the revision `base` this connection last
/// received for the thread (in `thread/updated` or `thread/patched`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadPatchedParams {
    /// The thread.
    pub thread_id: ThreadId,
    /// The index token that includes this change.
    pub token: SyncToken,
    /// Changed fields with their new values, in the summary's wire shape.
    #[serde(default)]
    pub set: serde_json::Map<String, serde_json::Value>,
    /// Optional fields that are now absent (`hirdd` leaves the list out when it is empty).
    #[serde(default)]
    pub unset: Vec<String>,
    /// The revision this patch applies to.
    pub base: u64,
    /// The revision it makes.
    pub rev: u64,
}

/// `thread/removed` notification.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadRemovedParams {
    /// The thread.
    pub thread_id: ThreadId,
    /// The index token that includes this change.
    pub token: SyncToken,
}

// ── thread/start ───────────────────────────────────────────────────────────────────────────

/// `thread/start`: create a thread **and** send its first message, as one operation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadStartParams {
    /// Sending device stamped by the hub after negotiating `messageSource`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_device: Option<super::MessageDevice>,
    /// Operation id.
    pub op_id: OpId,
    /// The provider instance. Fixed for the life of the thread.
    pub instance: InstanceId,
    /// Working directory. With `project`, it must be empty or that project's folder: the
    /// thread starts in the root of the project's folder.
    pub cwd: TargetPath,
    /// The project the thread is started in (docs/05-threads.md#projects).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<ProjectId>,
    /// The chat's agents policy from its first message; `ask` when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agents: Option<AgentsPolicy>,
    /// Model; the harness default when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelId>,
    /// Effort.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<EffortId>,
    /// Mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<ModeId>,
    /// Fast mode for the thread's turns (D125), offered under the model's `fastMode`.
    /// Absent: off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fast: Option<bool>,
    /// Use Ultrafast for the turn and subsequent turns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ultrafast: Option<bool>,
    /// Start the first turn in native Plan Mode; requires `planModeOnStart`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_mode: Option<bool>,
    /// Threads the user picked for this one to orchestrate (**Orchestrate these agents**,
    /// docs/10-agent-mesh.md#orchestrating-existing-threads): recorded at once as its contacts
    /// (`peers`), never as its workers. A `hirdd` without it ignores the field, and the
    /// contacts form when the agent first messages them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peers: Option<Vec<Address>>,
    /// The thread's main view (**New ▸ Dashboard**: `dashboard`, under the target's
    /// `dashboards` feature). Absent: the chat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surface: Option<super::ThreadSurface>,
    /// The first message.
    pub input: Vec<InputPart>,
}

/// `thread/start` result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadStartResult {
    /// The new thread.
    pub thread_id: ThreadId,
    /// Its first turn.
    pub turn_id: TurnId,
}

// ── thread/fork ────────────────────────────────────────────────────────────────────────────

open_enum! {
    /// How a fork carries history.
    pub enum ForkKind fallback Unknown {
        /// The harness forks within one conversation store. Lossless.
        Native = "native",
        /// The history is carried as a transcript file.
        Handoff = "handoff",
    }
}

/// `thread/fork`: create a new thread from an existing one, with its first message.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadForkParams {
    /// Sending device stamped by the hub after negotiating `messageSource`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_device: Option<super::MessageDevice>,
    /// Operation id.
    pub op_id: OpId,
    /// The thread to fork from. Not modified; may be in use elsewhere.
    pub source: ThreadId,
    /// Keep links to the source's current children.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep_children: Option<bool>,
    /// Destination instance, on the same target.
    pub instance: InstanceId,
    /// Model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelId>,
    /// Effort.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<EffortId>,
    /// Mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<ModeId>,
    /// Fork after this turn; the last completed turn when absent. A native fork honours it
    /// only under `threadForkAtTurn`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_turn: Option<TurnId>,
    /// The first message of the new thread.
    pub input: Vec<InputPart>,
}

/// `thread/fork` result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadForkResult {
    /// The new thread.
    pub thread_id: ThreadId,
    /// Its first turn.
    pub turn_id: TurnId,
    /// The mechanism used.
    pub fork_kind: ForkKind,
}

/// `thread/forkOnly`: create a new thread from an existing one **without** a first message.
/// The new thread is idle; its first message goes with `turn/start`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadForkOnlyParams {
    /// Operation id.
    pub op_id: OpId,
    /// The thread to fork from. Not modified; may be in use elsewhere.
    pub source: ThreadId,
    /// Keep links to the source's current children.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep_children: Option<bool>,
    /// Destination instance, on the same target.
    pub instance: InstanceId,
    /// Model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelId>,
    /// Effort.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<EffortId>,
    /// Mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<ModeId>,
    /// Fork after this turn, as in `thread/fork`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_turn: Option<TurnId>,
}

/// `thread/forkOnly` result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadForkOnlyResult {
    /// The new thread.
    pub thread_id: ThreadId,
    /// The mechanism used.
    pub fork_kind: ForkKind,
}

/// `thread/forkPreview`: what a fork would send and where, for the confirmation dialog.
/// Changes nothing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadForkPreviewParams {
    /// The thread to fork from.
    pub source: ThreadId,
    /// Destination instance.
    pub instance: InstanceId,
    /// Fork point, as in `thread/fork`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_turn: Option<TurnId>,
    /// Upper bound on the transcript preview, in bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_preview_bytes: Option<u64>,
}

/// `thread/forkPreview` result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadForkPreviewResult {
    /// The mechanism that would be used.
    pub fork_kind: ForkKind,
    /// The turn it would cut off after.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cutoff_turn: Option<TurnId>,
    /// Destination account, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub destination_account: Option<String>,
    /// Size of the full transcript, for a handoff.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript_bytes: Option<u64>,
    /// The beginning of the transcript, for a handoff.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript_preview: Option<String>,
    /// Attachments that are gone from the target and would be marked as omitted.
    #[serde(default)]
    pub omitted_attachments: Vec<String>,
    /// Why a fork is not possible, when it is not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable_reason: Option<String>,
}

// ── rename / archive / delete ─────────────────────────────────────────────────────────────

/// `thread/rename` (under `threadRename`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadRenameParams {
    /// Operation id.
    pub op_id: OpId,
    /// The thread.
    pub thread_id: ThreadId,
    /// New title.
    pub title: String,
}

/// A self-wake schedule owned by the target daemon.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadWake {
    /// Identifies this schedule, including across replacement and restart.
    pub id: String,
    /// Earliest time the next wake can run. Absent until the wake's current turn ends.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_fire_at: Option<Timestamp>,
    /// The due wake is waiting for the thread to accept a new turn.
    #[serde(default)]
    pub queued: bool,
    /// Wakes still to run.
    pub remaining: u32,
    /// Wakes requested when the schedule was created.
    pub total: u32,
    /// Why HIRD wakes the thread. Absent: the thread asked for it (`wake_me_in`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<WakeReason>,
}

open_enum! {
    /// Why a schedule wakes its thread, when it was not the thread's own `wake_me_in`.
    pub enum WakeReason fallback Unknown {
        /// The thread's turn stopped on its account's usage limit and its instance resumes at
        /// the reset (P630). One wake, at the reset time the harness reported.
        LimitReset = "limitReset",
    }
}

/// `thread/wakeStop` stops the indicated schedule, including a wake queued for delivery.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadWakeStopParams {
    pub op_id: OpId,
    pub thread_id: ThreadId,
    pub wake_id: String,
}

/// `thread/archive` (under `threadArchive`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadArchiveParams {
    /// Operation id.
    pub op_id: OpId,
    /// The thread.
    pub thread_id: ThreadId,
}

/// `thread/update`: HIRD's own settings of a thread — not the harness's, and not the host's view
/// preferences (pin, mute, dismiss live in the hub: D92). A patch:
/// absent fields are unchanged. Stored on the target; the change is pushed as `thread/updated`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadUpdateParams {
    /// Operation id.
    pub op_id: OpId,
    /// The thread.
    pub thread_id: ThreadId,
    /// The chat's agents policy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agents: Option<AgentsPolicy>,
    /// `false`: resume a stopped thread (release its hold) without sending it anything.
    /// `true`: hold it (it starts nothing by itself until released).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held: Option<bool>,
}

/// `thread/update` result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadUpdateResult {
    /// The summary after the change.
    pub thread: ThreadSummary,
}

/// `thread/delete` (D110): `hirdd` always removes its own record of the thread and its
/// journal; with `alsoInHarness` (offered only under `threadDelete`) it first asks the
/// provider to delete its own session too.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadDeleteParams {
    /// Operation id.
    pub op_id: OpId,
    /// The thread.
    pub thread_id: ThreadId,
    /// Also delete the session in the harness (under `threadDelete`). Absent: `false` — only
    /// HIRD's record goes, the harness keeps its session.
    #[serde(default)]
    pub also_in_harness: bool,
}

/// `thread/compact`: request native context compaction on an idle thread.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadCompactParams {
    /// The operation id (deduplicates this request).
    pub op_id: OpId,
    /// The conversation to compact.
    pub thread_id: ThreadId,
}

/// `thread/takeOver` (D140): continue here a thread another program holds. `hirdd` stops
/// treating that holder's presence as making the thread read-only, journals a notice, and
/// keeps the takeover (across restarts) until a *different* holder appears or the holder
/// goes away. The other program is not stopped. Refused with `thread_in_use` when the
/// harness will not let go (the reason is the message), and with `capability_missing`
/// without `threadTakeOver`. A thread nobody else holds is answered with success.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadTakeOverParams {
    /// Operation id.
    pub op_id: OpId,
    /// The thread.
    pub thread_id: ThreadId,
    /// "Interrupt and take over" (P387, under `threadTakeOverInterrupt`): when the holder is
    /// running a turn, interrupt it first (what Esc or Ctrl+C would do there; a background
    /// session is stopped), wait for it to go idle, then take over. Only on the user's
    /// explicit, confirmed request. Without it a busy holder refuses the takeover.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interrupt: Option<bool>,
}

/// `thread/checkControl` (P388, under `threadCheckControl`): ask the harness again, now,
/// whether the thread is in use elsewhere. Changes nothing; the answer arrives as the
/// thread's `controlChanged` event when it differs from what was shown.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadCheckControlParams {
    /// The thread.
    pub thread_id: ThreadId,
}

/// `thread/move` (D144): list the thread under another project (and optionally one of that
/// project's checkouts) **on the same target**. HIRD's own placement always changes; where the
/// thread's provider has `threadMoveWorkingDirectory`, the agent also works in that project's
/// folder (or the same place in the chosen checkout) from its next turn. A running thread may
/// be moved; the change applies from its next turn. Refused for an archived thread and for one
/// in use elsewhere.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadMoveParams {
    /// Operation id.
    pub op_id: OpId,
    /// The thread.
    pub thread_id: ThreadId,
    /// The project to list it under. Absent: forget the placement; the thread goes back to
    /// where its folder puts it, and its working directory is left as it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<ProjectId>,
    /// A checkout of the project's repository (its root), for the worktree level. Absent: the
    /// project's own folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<TargetPath>,
}

/// `thread/move` result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadMoveResult {
    /// The summary after the move.
    pub thread: ThreadSummary,
    /// The folder the agent works in from its next turn, when the move changed it. Absent:
    /// the working directory is unchanged (only where HIRD lists the thread moved).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub working_directory: Option<TargetPath>,
}

// ── turns ─────────────────────────────────────────────────────────────────────────────────

/// `turn/start`: send a user message to an existing thread.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TurnStartParams {
    /// Sending device stamped by the hub after negotiating `messageSource`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_device: Option<super::MessageDevice>,
    /// Operation id.
    pub op_id: OpId,
    /// The thread.
    pub thread_id: ThreadId,
    /// The message.
    pub input: Vec<InputPart>,
    /// Model override (under `modelSwitch`). Sticks for later turns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelId>,
    /// Effort override (under `effortSwitch`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<EffortId>,
    /// Mode override (under `modes`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<ModeId>,
    /// Fast mode on or off (D125), under the model's `fastMode`. Sticks for later turns, like
    /// `model`. Absent: the thread's current setting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fast: Option<bool>,
    /// Use Ultrafast for the turn and subsequent turns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ultrafast: Option<bool>,
    /// What to do while a turn is running (docs/07-ui.md#composer). Absent: refuse with
    /// `turn_in_progress`, as before. `queue`: kept by `hirdd` (durably, in order, ahead of
    /// queued agent messages) and delivered when the turn ends. `now`: steered into the
    /// running turn under `steer`, otherwise the turn is interrupted and a new one starts with
    /// it. While the thread waits on a request for the user, only `queue` is accepted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<Delivery>,
}

/// `turn/shellCommand` (P344, under `userShellCommand`): a `!command` the user typed in this
/// thread's composer. `hirdd` runs it on the target in the thread's folder (through the harness
/// where it can), records it in the conversation as the harness's own `!` does, and starts the
/// turn in which the agent answers it — all as one turn. The transcript gets a `userMessage`
/// whose one part is the text `!command` (role `command`, carrying `opId`), then a `toolCall`
/// (`tool: command`, `source: userShell`) with the live output, then the answer. Refused for a
/// thread without the capability (`capability_missing`). Only a client sends this; an agent's
/// message that starts with `!` is plain text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TurnShellCommandParams {
    /// Sending device stamped by the hub after negotiating `messageSource`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_device: Option<super::MessageDevice>,
    /// Operation id.
    pub op_id: OpId,
    /// The thread.
    pub thread_id: ThreadId,
    /// The command line, without the leading `!`, as typed (quoting and operators kept).
    pub command: String,
    /// While a turn is running: absent refuses with `turn_in_progress`; `queue` keeps it in the
    /// thread's queue (D166) and runs it when the turn ends. `now` is not accepted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<Delivery>,
}

open_enum! {
    /// What `turn/start` did.
    pub enum TurnStartOutcome fallback Unknown {
        /// A new turn started (`turnId`).
        Started = "started",
        /// Queued behind the running turn (`queueId`); `turnId` is empty.
        Queued = "queued",
        /// Added to the running turn (`turnId` is that turn).
        Steered = "steered",
        /// The running turn was interrupted and a new one started with the message (`turnId`).
        InterruptedAndStarted = "interruptedAndStarted",
    }
}

/// `turn/start` result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TurnStartResult {
    /// The new turn (the running turn when steered; empty when queued).
    pub turn_id: TurnId,
    /// What happened; absent from a `hirdd` that predates `delivery` (then: started).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<TurnStartOutcome>,
    /// The queued message, when queued.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue_id: Option<String>,
}

open_enum! {
    /// Where an operation stands on the target ([`OpSettleResult`], P618).
    pub enum OpSettleState fallback Other {
        /// It ran: `result` is what it returned.
        Done = "done",
        /// It ran and failed, or was refused: `error` says why.
        Failed = "failed",
        /// It is running now; its outcome follows as usual.
        Running = "running",
        /// It never reached the target, and now never will: a late copy is refused.
        Fenced = "fenced",
        /// It began and the target cannot tell how it ended (`outcome_unknown`).
        Unknown = "unknown",
    }
}

/// `op/settle` params (P618): settle the outcome of an operation whose answer was lost.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct OpSettleParams {
    /// The operation's id.
    pub op_id: crate::OpId,
    /// The method it was sent with (`turn/start`, …).
    pub method: String,
}

/// `op/settle` result: never runs the operation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct OpSettleResult {
    pub state: OpSettleState,
    /// With `done`: the operation's own result.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<serde_json::Value>,
    /// With `failed`: the operation's own error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<crate::rpc::ErrorObject>,
}

/// A user message waiting in a thread's queue for the running turn to end.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct QueuedMessage {
    /// Its id in the queue.
    pub queue_id: String,
    /// The message.
    pub input: Vec<InputPart>,
    /// When it was queued.
    pub queued_at: Timestamp,
    /// Model override for the turn it starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelId>,
    /// Effort override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<EffortId>,
    /// Mode override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<ModeId>,
    /// Fast mode for the turn it starts (and after).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fast: Option<bool>,
    /// Use Ultrafast for the turn and subsequent turns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ultrafast: Option<bool>,
    /// Set when the entry is a `!command` (`turn/shellCommand`, P344): the command, without the
    /// `!`. `input` then holds the text `!command` for display. Absent for a message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell_command: Option<String>,
}

/// `turn/queueEdit`: replace a queued message's text and attachments before it is delivered.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TurnQueueEditParams {
    /// Operation id.
    pub op_id: OpId,
    /// The thread.
    pub thread_id: ThreadId,
    /// The queued message.
    pub queue_id: String,
    /// The new message.
    pub input: Vec<InputPart>,
}

/// `turn/queueCancel`: remove a queued message before it is delivered.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TurnQueueCancelParams {
    /// Operation id.
    pub op_id: OpId,
    /// The thread.
    pub thread_id: ThreadId,
    /// The queued message.
    pub queue_id: String,
}

/// `turn/interrupt`. Takes the turn id, so a late Stop can never hit the next turn.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TurnInterruptParams {
    /// The thread.
    pub thread_id: ThreadId,
    /// The turn to stop.
    pub turn_id: TurnId,
    /// Also hold the thread (state `stopped`): queued messages and agent messages wait until
    /// the user sends it a message or resumes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hold: Option<bool>,
}

/// `turn/steer` (under `steer`): add input to the running turn.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TurnSteerParams {
    /// Sending device stamped by the hub after negotiating `messageSource`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_device: Option<super::MessageDevice>,
    /// Operation id.
    pub op_id: OpId,
    /// The thread.
    pub thread_id: ThreadId,
    /// The turn the client expects to be running; `turn_mismatch` otherwise.
    pub turn_id: TurnId,
    /// The input to add.
    pub input: Vec<InputPart>,
}

// ── Discovery: caps, older threads, lookup by id, dismiss all ─────────────────────────────

/// The discovery caps of a target (docs/05-threads.md#discovery-is-capped-by-age-and-by-number).
/// A conversation HIRD did not create is indexed only if it was active within `maxAgeDays` and
/// is among the `maxThreads` most recent of its provider instance. 0 turns that cap off.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveryCaps {
    /// Whether the target automatically scans harness sessions. Absent on older daemons.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_discover: Option<bool>,
    /// Whether the caps apply at all.
    pub enabled: bool,
    /// Age cap, in days of inactivity (0: none).
    pub max_age_days: u32,
    /// Number cap, per provider instance (0: none).
    pub max_threads: u32,
}

impl Default for DiscoveryCaps {
    /// The documented defaults: 30 days, 50 per instance.
    fn default() -> Self {
        Self { auto_discover: Some(true), enabled: true, max_age_days: 30, max_threads: 50 }
    }
}

/// A change to the caps. Absent fields are unchanged.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveryCapsUpdate {
    /// See [`DiscoveryCaps`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_discover: Option<bool>,
    /// See [`DiscoveryCaps`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// See [`DiscoveryCaps`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_age_days: Option<u32>,
    /// See [`DiscoveryCaps`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_threads: Option<u32>,
}

/// `discovery/caps`: read the caps, and change them when `update` is present (then `opId` is
/// required). A change rescans every instance by the new caps.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveryCapsParams {
    /// Operation id, required with `update`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub op_id: Option<OpId>,
    /// The change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update: Option<DiscoveryCapsUpdate>,
}

/// `discovery/caps` result, and the `discovery/updated` notification.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveryCapsResult {
    /// The caps in force.
    pub caps: DiscoveryCaps,
}

/// `thread/older`: conversations beyond the discovery caps, newest first, a page at a time
/// ("Show older", "Search older threads on …"). Not indexed unless opened, pinned, or active.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadOlderParams {
    /// Only this provider instance.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance: Option<InstanceId>,
    /// Only threads of the project with this folder (`ProjectRef.path`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<TargetPath>,
    /// Only threads whose title contains these words, or whose id starts with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    /// From a previous page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<PageCursor>,
    /// Page size (default 20, at most 100).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

/// `thread/older` result.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadOlderResult {
    /// Summaries, newest first. Their ids work with every thread method.
    #[serde(default)]
    pub threads: Vec<ThreadSummary>,
    /// The next page, when there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<PageCursor>,
}

/// `thread/lookup`: find a thread by id — the HIRD thread id or the harness's own
/// conversation id — asking the harness directly when the index does not have it, and bringing
/// it into the index.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadLookupParams {
    /// The id.
    pub id: String,
    /// Only this provider instance.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance: Option<InstanceId>,
}

/// `thread/lookup` result.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadLookupResult {
    /// The threads with that id (normally one).
    #[serde(default)]
    pub threads: Vec<ThreadSummary>,
}

/// `thread/keep`: the threads the user keeps on the host (pinned or muted there). The discovery
/// caps never cut them. Replaces the previous set; the daemon learns nothing about why.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadKeepParams {
    /// Every thread to keep.
    #[serde(default)]
    pub thread_ids: Vec<ThreadId>,
}

/// `command/logs`: a bounded output tail for a process on its owning thread.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CommandLogsParams {
    pub thread_id: ThreadId,
    pub command_id: String,
}

/// The available output tail and whether its beginning was clipped.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CommandLogsResult {
    /// Absent when the harness has not exposed an output stream.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    #[serde(default)]
    pub truncated: bool,
}

/// `workflow/stop`: stop the workflow launched by a transcript tool call.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowStopParams {
    pub op_id: OpId,
    pub thread_id: ThreadId,
    pub item_id: ItemId,
}

/// `command/stop`: stop one process on its owning thread.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CommandStopParams {
    pub op_id: OpId,
    pub thread_id: ThreadId,
    pub command_id: String,
}

/// Ephemeral side chat; the opaque owner and id are generated by the creating window.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BtwAccess {
    pub btw_id: String,
    pub owner: String,
}

/// Open an ephemeral side chat on the source thread's last completed turn.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BtwStartParams {
    pub btw_id: String,
    pub owner: String,
    pub thread_id: ThreadId,
    pub text: String,
}

/// Send a follow-up to an idle side chat, not to the source thread.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BtwSendParams {
    pub btw_id: String,
    pub owner: String,
    pub text: String,
}

/// Promote an idle side chat to a persistent thread, idempotently by operation ID.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BtwPromoteParams {
    pub btw_id: String,
    pub owner: String,
    pub op_id: OpId,
}

/// The persistent thread created by side-chat promotion.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BtwPromoteResult {
    pub thread_id: ThreadId,
}

/// One attributed message in the in-memory side chat.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BtwEntry {
    pub role: String,
    pub text: String,
}

/// The current side chat, scoped to its creating window and fixed context cutoff.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BtwSnapshot {
    pub btw_id: String,
    pub thread_id: ThreadId,
    pub cutoff: TurnId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelId>,
    pub state: String,
    pub entries: Vec<BtwEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}
