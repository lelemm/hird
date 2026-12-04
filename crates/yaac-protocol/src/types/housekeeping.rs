//! Verified family retention. The desktop obtains a review from the hub. The hub
//! obtains read-only scopes from the participants and owns the durable operation.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::macros::open_enum;

use super::{Address, InstanceId, OpId, Sha256Hex};

open_enum! {
    /// The ordinary thread menu's family retention action.
    pub enum ThreadFamilyAction fallback Other {
        /// Archive the complete reviewed family in the harness.
        Archive = "archive",
        /// Unarchive the complete reviewed family, including separately archived members.
        Restore = "restore",
        /// Delete the verified native family, retaining YAAC data until positive read-back.
        Delete = "delete",
    }
}

/// Read a family's current scope. The target participant resolves the root in
/// its authoritative records, even when discovery excludes it from the index.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadFamilyForecastParams {
    /// Full address of the family or of a branch that starts on this target.
    pub root: Address,
    /// The proposed action. It determines which capabilities the forecast checks.
    pub action: ThreadFamilyAction,
}

/// One participant's exact part of a forecast. The hub reconciles the branch
/// list across its connected targets before it can prepare a plan.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadFamilyForecastResult {
    /// The root of this participant's branch.
    pub root: Address,
    /// The action this branch was inspected for.
    pub action: ThreadFamilyAction,
    /// Every local member, including the branch root.
    pub members: Vec<ThreadFamilyMember>,
    /// Authoritative edges to branches outside this target.
    pub remote_branches: Vec<ThreadFamilyEdge>,
    /// Reasons this participant could not account for the full scope.
    pub blockers: Vec<ThreadFamilyBlocker>,
    /// This WSL target observes its guest volumes only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub windows_host_disk_unmeasured: Option<bool>,
}

/// Verified parent-to-worker edge for a family forecast.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadFamilyEdge {
    /// The parent in the current participant's verified scope.
    pub parent: Address,
    /// The worker named by that parent's live ownership record.
    pub worker: Address,
}

/// Physical identity and prior state of one reviewed participant.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadFamilyMember {
    /// Address within the participant's target.
    pub address: Address,
    /// Its verified parent, when the participant can attest to the relationship.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<Address>,
    /// Display title at the time of review.
    pub title: String,
    /// The provider instance that owns its native session.
    pub instance: InstanceId,
    /// The identity of that instance's physical store.
    pub store_key: String,
    /// Native session identity at the time of review.
    pub native_id: String,
    /// Native incarnation, stable across archive and restore.
    pub incarnation: String,
    /// Fingerprint of the identity, relationships and operation-relevant state.
    pub revision: Sha256Hex,
    /// Verified native archive state before the operation.
    pub archived: bool,
    /// This member's scope anchor. A single native call at the anchor covers
    /// all its listed members. For an independent session this is its address.
    pub native_scope: Address,
    /// Why the member is currently protected or cannot make this transition.
    pub blockers: Vec<ThreadFamilyBlocker>,
}

/// A specific reason that prevents this reviewed operation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadFamilyBlocker {
    /// The member or participant whose evidence is missing.
    pub address: Address,
    /// Stable reason code that clients can render generically when unknown.
    pub code: String,
    /// User-facing explanation.
    pub detail: String,
}

/// The exact epoch and plan a mutating participant command belongs to. The
/// command journal binds its op id to this reference and its canonical input.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HousekeepingCommandRef {
    /// A distinct id for this command, never reused for another input.
    pub op_id: OpId,
    /// The stable operation id that the window allocated before starting.
    pub cleanup_id: String,
    /// Root of the complete reviewed family.
    pub family: Address,
    /// Coordinator epoch, incremented if custody moves.
    pub coordinator_epoch: u64,
    /// The immutable review digest accepted by the window.
    pub plan_digest: Sha256Hex,
    /// The approved action.
    pub action: ThreadFamilyAction,
}

/// Reserve all branches of the family that this target verified.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HousekeepingReserveParams {
    /// Command identity and immutable operation scope.
    #[serde(flatten)]
    pub command: HousekeepingCommandRef,
    /// Exact scopes previously returned by this target's forecast.
    pub branches: Vec<ThreadFamilyForecastResult>,
    /// Total reviewed family size, including members on other targets.
    pub member_count: u32,
    /// False only for the direct manual action on one verified singleton.
    pub guard_headroom: bool,
    /// Global Delete addresses whose local inbox or source outbox must close.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delete_addresses: Option<Vec<Address>>,
}

/// Renew the same fenced lease. Does not authorize another write.
pub type HousekeepingRenewParams = HousekeepingCommandRef;

/// Release unused reservations or those with reconciled native outcomes.
pub type HousekeepingReleaseParams = HousekeepingCommandRef;

/// Verify and apply one native scope already covered by the participant's lease.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadFamilyApplyParams {
    /// Command identity and immutable operation scope.
    #[serde(flatten)]
    pub command: HousekeepingCommandRef,
    /// The native scope anchor shown in the review.
    pub scope: Address,
}

/// Commit local YAAC removal after all native participant outcomes are durable.
pub type ThreadFamilyCommitDeleteParams = HousekeepingCommandRef;

/// Read durable status after a lost response. This never restarts native work.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HousekeepingStatusParams {
    /// The operation the window allocated before starting.
    pub cleanup_id: String,
    /// An optional participant command to look up within that operation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub op_id: Option<OpId>,
}

open_enum! {
    /// The settled or as-yet-unknown result for a member of the family.
    pub enum ThreadFamilyDisposition fallback Other {
        /// Read-back verified that the requested transition occurred.
        Done = "done",
        /// The member was already in the requested archive state.
        Already = "already",
        /// A guard stopped the operation. A native invocation may already have settled.
        Blocked = "blocked",
        /// Native read-back verified the transition failed.
        Failed = "failed",
        /// Native identity and its reviewed footprint were removed.
        Deleted = "deleted",
        /// Some native data was removed, with verified residuals or inaccessible parts.
        Partial = "partial",
        /// Native read-back could not establish a result.
        Unresolved = "unresolved",
    }
}

/// What the target could verify about a member after the action.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadFamilyMemberResult {
    /// Exact reviewed member address.
    pub address: Address,
    /// Observed result including prior-state-only results.
    pub disposition: ThreadFamilyDisposition,
    /// The archive state in the accepted plan.
    pub was_archived: bool,
    /// The current archive presentation in YAAC, when it could be read back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived: Option<bool>,
    /// The verified native archive state when YAAC kept a protected member visible.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_archived: Option<bool>,
    /// A human-readable error or protection detail, where applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Journaled outcome of one native scope.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadFamilyApplyResult {
    /// Every reviewed member in the native invocation.
    pub members: Vec<ThreadFamilyMemberResult>,
    /// Refuse another scope even when this scope's archive changes settled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<String>,
    /// Highest observed storage growth above the plan baseline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub store_growth_bytes: Option<u64>,
}

/// Status of a participant command or the entire family operation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HousekeepingStatusResult {
    /// Current family status.
    pub status: ThreadFamilyStatus,
    /// The member results known at this point.
    pub members: Vec<ThreadFamilyMemberResult>,
    /// Why the coordinator stopped taking further steps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<String>,
    /// Highest observed storage growth above the batch baseline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub store_growth_bytes: Option<u64>,
    /// One or more WSL participants omitted the Windows backing volume.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub windows_host_disk_unmeasured: Option<bool>,
}

impl HousekeepingStatusResult {
    /// A status without settled member results yet.
    pub fn new(status: ThreadFamilyStatus) -> Self {
        Self { status, members: Vec::new(), stop_reason: None, store_growth_bytes: None, windows_host_disk_unmeasured: None }
    }
}

open_enum! {
    /// Durable retention status; an unknown value cannot authorize work.
    pub enum ThreadFamilyStatus fallback Other {
        /// The operation is absent or its journal cannot be read.
        Unknown = "unknown",
        /// Accepted and still settling.
        Running = "running",
        /// The same reservation ledger sealed an apply command before it was admitted.
        NotStarted = "notStarted",
        /// Completed and read back.
        Complete = "complete",
        /// Settled with a blocker, failure, or partial result.
        Stopped = "stopped",
        /// A native invocation may have taken effect. Do not invoke it again.
        NeedsReconciliation = "needsReconciliation",
    }
}
