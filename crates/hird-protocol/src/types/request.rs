//! Approvals, questions, and forms: things a harness asks the user
//! (docs/03-protocol.md#requests-approvals-and-questions).

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    DialogAnswer, DialogRequest,
    Address, ClientId, InstanceId, MeshBudget, MeshPeer, ModeId, ModelId, OpId, QuestionId, RequestId, TargetId, TargetPath, ThreadId,
    Timestamp,
};
use crate::macros::{open_enum, open_union};

open_enum! {
    /// The state of a request item. Always exactly one.
    pub enum RequestState fallback Other {
        /// Waiting for an answer.
        Pending = "pending",
        /// This UI answered; the harness has not confirmed yet.
        Submitted = "submitted",
        /// Answered; `resolution` records the answer and who gave it.
        Resolved = "resolved",
        /// No longer answerable (turn ended, interrupted, process stopped). Not an error.
        Expired = "expired",
        /// The user explicitly declined to answer.
        Dismissed = "dismissed",
        /// `hirdd` cannot tell whether the answer reached the harness. Never re-sent.
        Unknown = "unknown",
    }
}

open_enum! {
    /// What an approval is for.
    pub enum ApprovalKind fallback Unknown {
        /// Run a command.
        Command = "command",
        /// Change files.
        FileChange = "fileChange",
        /// Grant a permission.
        Permission = "permission",
        /// Anything else; `title` and `details` describe it.
        Other = "other",
        /// Exit a worker’s transient plan; its parent decides.
        WorkerPlanExit = "workerPlanExit",
    }
}

open_enum! {
    /// The nature of a decision the harness offers. The UI renders the offered decisions; it
    /// never assumes a fixed Allow/Deny pair.
    pub enum DecisionKind fallback Unknown {
        /// Allow this once.
        Allow = "allow",
        /// Allow for the rest of the session.
        AllowSession = "allowSession",
        /// Allow and remember.
        AllowAlways = "allowAlways",
        /// Deny.
        Deny = "deny",
        /// Deny and stop the turn.
        Abort = "abort",
    }
}

open_enum! {
    /// How a file is changed.
    pub enum FileChangeKind fallback Unknown {
        /// Created.
        Add = "add",
        /// Modified.
        Modify = "modify",
        /// Deleted.
        Delete = "delete",
        /// Moved.
        Rename = "rename",
    }
}

/// One decision the harness offers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalDecision {
    /// Sent back in the answer.
    pub id: String,
    /// Label to show.
    pub label: String,
    /// Its nature, for styling.
    pub kind: DecisionKind,
    /// Longer description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Whether the user may attach a reason ("deny with a reason").
    #[serde(default)]
    pub accepts_reason: bool,
}

/// One file in a file-change approval.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FileChange {
    /// The file.
    pub path: TargetPath,
    /// How it changes.
    pub change: FileChangeKind,
    /// New path, for a rename.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_path: Option<TargetPath>,
    /// Unified diff, possibly truncated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff: Option<String>,
}

/// "May I run this / change these / have this permission?"
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalRequest {
    /// What it is for.
    pub approval_kind: ApprovalKind,
    /// One-line description.
    pub title: String,
    /// The command, for a command approval.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// A short, model-generated description of the command's likely effects.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_explanation: Option<String>,
    /// The directory it would run in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<TargetPath>,
    /// The file changes, for a file-change approval.
    #[serde(default)]
    pub changes: Vec<FileChange>,
    /// The scope of the grant, for a permission approval.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    /// The harness's stated reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The decisions the harness actually offers.
    pub decisions: Vec<ApprovalDecision>,
    /// Anything else the harness sent, for a generic rendering.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
}

/// One option of a question.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct QuestionOption {
    /// Label; also what is sent back.
    pub label: String,
    /// Longer description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// A preview to show (markdown), when the harness offers one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
}

/// One normalised question.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Question {
    /// Key in the answer.
    pub id: QuestionId,
    /// Short header.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header: Option<String>,
    /// The question.
    pub text: String,
    /// Options; empty for a free-text question.
    #[serde(default)]
    pub options: Vec<QuestionOption>,
    /// May choose several options.
    #[serde(default)]
    pub multi_select: bool,
    /// May type a free-form answer instead.
    #[serde(default)]
    pub allow_other: bool,
    /// The answer must be masked and never cached on the host.
    #[serde(default)]
    pub secret: bool,
}

/// "Which of these approaches do you want?"
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct QuestionRequest {
    /// The questions, in order.
    pub questions: Vec<Question>,
}

/// A schema-driven form (MCP elicitation and the like). Until the UI renders forms it shows
/// `message` and says the form must be answered in the harness.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FormRequest {
    /// The text to show.
    pub message: String,
    /// Who asks (e.g. an MCP server name).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// JSON Schema of the requested fields, as the harness sent it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<Value>,
}

open_enum! {
    /// What an agent wants to do with other agents.
    pub enum MeshActionKind fallback Unknown {
        /// Start threads (on this or other targets).
        StartThreads = "startThreads",
        /// Message existing threads.
        Message = "message",
    }
}

/// One thread an agent wants to start, as far as it said.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MeshThreadPlan {
    /// How many such threads.
    #[serde(default)]
    pub count: u32,
    /// Provider instance on the destination.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance: Option<InstanceId>,
    /// Provider display name ("Codex · work").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// Model, as the destination reported it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelId>,
    /// Destination target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<TargetId>,
    /// Destination target's name, as the user named it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_name: Option<String>,
}

/// One action in a permission request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MeshPermissionAction {
    /// What kind of action.
    pub action: MeshActionKind,
    /// One plain line to show as-is ("Start 3 threads: Claude on local, devbox, gpu-box").
    pub summary: String,
    /// For `startThreads`: what would be started.
    #[serde(default)]
    pub threads: Vec<MeshThreadPlan>,
    /// For `message`: the recipients.
    #[serde(default)]
    pub recipients: Vec<MeshPeer>,
}

/// "This agent wants to work with other agents" (docs/10-agent-mesh.md#permission-a-toggle-in-the-chat):
/// raised the first time an agent in an `ask` chat starts or messages another thread. The
/// answer covers the rest of that orchestration, up to the budget.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MeshPermissionRequest {
    /// What the agent wants to do.
    pub actions: Vec<MeshPermissionAction>,
    /// The budget it would work within; each field editable before answering.
    pub budget: MeshBudget,
    /// The orchestration root the answer applies to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<Address>,
    /// Offer the toggle **Allow cloning this project onto other machines**
    /// (cross-machine-projects). Absent on a request from an older `hirdd`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub offer_clone: bool,
    /// The clone this prompt asks about: a spawn needs the project on a machine that lacks it
    /// and cloning is not allowed yet, or the machine has no projects folder, or the folder
    /// the clone would go into holds something else. Answered by the same Allow / Deny.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clone: Option<MeshCloneAsk>,
}

/// The clone a permission prompt asks about (cross-machine-projects).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MeshCloneAsk {
    /// The project's name.
    pub project: String,
    /// The machine it would be cloned onto.
    pub target: TargetId,
    /// That machine's name.
    pub target_name: String,
    /// The clone's folder name (the repository's name).
    pub folder_name: String,
    /// The machine's projects folder, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projects_folder: Option<TargetPath>,
    /// The machine has no projects folder: ask for one (with that machine's folder picker).
    /// The choice becomes its projects folder.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ask_folder: bool,
    /// `<projects folder>/<folder name>` already holds something that is not this
    /// repository: ask for another folder name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflict: Option<TargetPath>,
}

/// "An agent wants to use your browser" (P680): raised by `hirdd` when an agent's browser tool
/// needs more than listing tabs in a paired browser profile on the thread's machine. The answer
/// covers that thread and that profile until the user revokes it or forgets the profile.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BrowserPermissionRequest {
    /// The pairing of the profile asked for.
    pub pairing: String,
    /// The browser's name ("Microsoft Edge").
    pub browser: String,
    /// The profile's name ("Work").
    pub profile: String,
    /// What the agent asked to do, as one plain line ("Open https://intranet/ in a new tab").
    pub summary: String,
}

/// The answer to a `browserPermission` request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BrowserPermissionAnswer {
    /// Whether the user allowed it.
    pub allow: bool,
}

open_union! {
    /// What a request asks for.
    pub enum RequestBody tag "requestKind" {
        /// An approval.
        Approval(ApprovalRequest) = "approval",
        /// Structured questions.
        Question(QuestionRequest) = "question",
        /// A schema-driven form.
        Form(FormRequest) = "form",
        /// A dialog opened by an integrator.
        Dialog(DialogRequest) = "dialog",
        /// Permission to work with other agents, with the budget.
        MeshPermission(MeshPermissionRequest) = "meshPermission",
        /// A schedule an agent proposes (`propose_schedule`, P627). Raised by `hirdd`, answered
        /// only by the user from a client.
        ScheduleProposal(super::ScheduleProposalRequest) = "scheduleProposal",
        /// Permission for an agent to use a browser profile on its machine (P680).
        BrowserPermission(BrowserPermissionRequest) = "browserPermission",
        /// An agent of another project asks to update a dashboard (docs/19-dashboards.md).
        /// Raised by `hirdd` in the owner thread, answered only by the user from a client.
        DashboardAccess(super::DashboardAccessRequest) = "dashboardAccess",
    }
}

/// The answer to one question: chosen labels and/or free text.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct QuestionAnswer {
    /// Chosen option labels.
    #[serde(default)]
    pub selected: Vec<String>,
    /// Free-form answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub other: Option<String>,
    /// Set by `hirdd` when it reports the answer to a `secret` question: the content is
    /// withheld, so it can never reach the host cache.
    #[serde(default)]
    pub redacted: bool,
}

/// Answer to an approval.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalAnswer {
    /// The chosen `ApprovalDecision.id`.
    pub decision: String,
    /// A reason, when the decision accepts one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Answers to a question request.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct QuestionAnswers {
    /// Question id → answer.
    pub answers: BTreeMap<QuestionId, QuestionAnswer>,
}

/// Answer to a form.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FormAnswer {
    /// Field values, shaped by the form's schema.
    pub values: serde_json::Map<String, Value>,
}

open_enum! {
    /// The answer to a permission request.
    pub enum MeshPermissionDecision fallback Unknown {
        /// Allowed, within the budget given with it.
        Allow = "allow",
        /// Denied: the agent gets an error it can read and carries on alone.
        Deny = "deny",
    }
}

/// Answer to a permission request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MeshPermissionAnswer {
    /// Allow or deny.
    pub decision: MeshPermissionDecision,
    /// The budget as the user edited it; the proposed one when absent. Ignored with `deny`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget: Option<MeshBudget>,
    /// Also switch this chat to `allow` (no further prompts in it). Only with `allow`.
    #[serde(default)]
    pub always_allow: bool,
    /// **Allow cloning this project onto other machines** was on: the rest of the
    /// orchestration may clone without asking again (cross-machine-projects). Only with
    /// `allow`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allow_clone: bool,
    /// The projects folder chosen for the clone's machine (when the request asked for one).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projects_folder: Option<String>,
    /// Another folder name for the clone (when the request's folder held something else).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder_name: Option<String>,
}

open_union! {
    /// An answer to a request. Its `requestKind` matches the request's.
    pub enum RequestResponse tag "requestKind" {
        /// Answers an approval.
        Approval(ApprovalAnswer) = "approval",
        /// Answers questions.
        Question(QuestionAnswers) = "question",
        /// Answers a form.
        Form(FormAnswer) = "form",
        /// Answers an integrator dialog.
        Dialog(DialogAnswer) = "dialog",
        /// Answers a permission request.
        MeshPermission(MeshPermissionAnswer) = "meshPermission",
        /// Answers a schedule proposal.
        ScheduleProposal(super::ScheduleProposalAnswer) = "scheduleProposal",
        /// Answers a browser permission request.
        BrowserPermission(BrowserPermissionAnswer) = "browserPermission",
        /// Answers a dashboard access request.
        DashboardAccess(super::DashboardAccessAnswer) = "dashboardAccess",
    }
}

open_enum! {
    /// Who answered a request.
    pub enum AnsweredBy fallback Unknown {
        /// A HIRD client; `clientId` says which (compare with your own to show "you").
        Client = "client",
        /// Somewhere HIRD cannot see — for example the harness's own terminal.
        Elsewhere = "elsewhere",
        /// `hirdd` itself, automatically: a tool approval in a thread whose mode never asks
        /// (P342). `automatic` says which mode.
        Hirdd = "hirdd",
        /// The worker’s verified spawning agent, for a delegated plan exit only.
        Parent = "parent",
    }
}

/// Why `hirdd` answered a request itself (P342): the thread was in a mode that never asks.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AutomaticResolution {
    /// The thread's mode when the harness asked (a mode the provider marks `skipsApprovals`).
    pub mode: ModeId,
    /// That mode's display name, as the provider reported it ("Bypass permissions").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode_name: Option<String>,
}

/// How a request was resolved.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RequestResolution {
    /// Who answered.
    pub by: AnsweredBy,
    /// The answering client, when `by` is `client`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<ClientId>,
    /// The answering client's host name, for "answered on …".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_host: Option<String>,
    /// The answer, when known. Secret answers are redacted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<RequestResponse>,
    /// When.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<Timestamp>,
    /// Set when `by` is `hirdd`: the mode that made it automatic.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub automatic: Option<AutomaticResolution>,
}

/// `request/respond`: answer a pending request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RequestRespondParams {
    /// Sending device stamped by the hub after negotiating `messageSource`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_device: Option<super::MessageDevice>,
    /// Operation id.
    pub op_id: OpId,
    /// The thread.
    pub thread_id: ThreadId,
    /// The request.
    pub request_id: RequestId,
    /// The answer.
    pub response: RequestResponse,
}

/// `request/dismiss`: explicitly decline a question or form.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RequestDismissParams {
    pub op_id: OpId,
    pub thread_id: ThreadId,
    pub request_id: RequestId,
    /// The exact asking turn the user confirmed may be stopped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_turn_id: Option<super::TurnId>,
}

/// One live model selection for optional explanations.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ExplanationModel {
    pub instance: InstanceId,
    pub model: ModelId,
}

/// Shared window preferences, stored in hub settings.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ExplanationModels {
    pub main: Option<ExplanationModel>,
    pub fallback: Option<ExplanationModel>,
}

/// An isolated, read-only description of untrusted tool input.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct ApprovalExplainParams {
    pub tool: String,
    pub input: String,
    pub models: ExplanationModels,
}

/// Plain-language description, absent when both chosen models were unavailable.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct ApprovalExplainResult {
    pub text: Option<String>,
}
