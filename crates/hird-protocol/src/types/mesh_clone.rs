//! Cloning a project onto a machine that lacks it (cross-machine-projects, "Cloning onto a
//! machine that lacks the project"; docs/10-agent-mesh.md#cloning-the-project-onto-another-machine).
//!
//! The **caller's** `hirdd` coordinates: it asks the destination what is there
//! (`cloneCheck`), starts the clone there (`cloneStart`), follows it (`cloneStatus`), and — when
//! the destination cannot reach `origin` with its own sign-in — sends the repository as a git
//! bundle in chunks (`cloneChunk`). Every one is an ordinary `mesh/query` through the hub, over
//! the connections that already exist (invariant 1): the destination never reaches the source.
//! The destination answers them only when it announces the `meshClone` feature; the hub refuses
//! them for a target without it.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{OpId, ProjectIconRepoIdentity, TargetPath, ThreadId};
use crate::macros::open_enum;

/// The most bundle bytes one `cloneChunk` carries, before base64. The hub refuses a larger
/// chunk. Small enough that one chunk never holds the shared connection for long.
pub const CLONE_CHUNK_MAX: usize = 96 * 1024;

open_enum! {
    /// What is at `<projects folder>/<repository name>` on the destination.
    pub enum CloneExisting fallback Unknown {
        /// Nothing: the clone can go there.
        None = "none",
        /// A checkout of the same repository identity: it is registered, not cloned.
        Same = "same",
        /// A folder that is something else (another repository, or not a repository, and not
        /// empty): the user is asked for another folder name.
        Different = "different",
    }
}

/// `cloneCheck`: what the destination has for a project before anything is changed there.
/// Read-only.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CloneCheckQuery {
    /// The project's P481 identity (`known`).
    pub identity: ProjectIconRepoIdentity,
    /// The clone's folder name (the repository's name).
    pub folder_name: String,
}

/// The answer to `cloneCheck`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CloneCheckReply {
    /// The destination's projects folder. Absent: not set; the user is asked for one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projects_folder: Option<TargetPath>,
    /// A registration of the identity the destination already has (the project appeared
    /// meanwhile): the spawn goes there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registered: Option<TargetPath>,
    /// What is at `<projects folder>/<folder name>`, when there is a projects folder.
    pub existing: CloneExisting,
    /// `<projects folder>/<folder name>`, when there is a projects folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<TargetPath>,
}

/// `cloneStart`: start (or, with the same `opId`, report) a clone of the project on the
/// destination. Answered at once; the clone runs on and is followed with `cloneStatus`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CloneStartQuery {
    /// Operation id: a repeated one reports the same clone, never a second one.
    pub op_id: OpId,
    /// The project's P481 identity (`known`): the clone must have it.
    pub identity: ProjectIconRepoIdentity,
    /// The caller's `origin` URL, as its checkout has it. The clone's `origin` is set to it.
    pub url: String,
    /// The project's name, for the new registration.
    pub name: String,
    /// The clone's folder name inside the projects folder.
    pub folder_name: String,
    /// The projects folder the user chose in the prompt: saved as the destination's projects
    /// folder first. Absent: the destination's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projects_folder: Option<String>,
}

/// `cloneChunk`: the next bytes of the bundle the caller's machine made of the repository
/// (`git bundle create --all`). At most [`CLONE_CHUNK_MAX`] bytes. Chunks arrive in order; a
/// chunk at an offset already received is acknowledged again without being written twice.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CloneChunkQuery {
    /// The clone.
    pub op_id: OpId,
    /// Where these bytes start in the bundle.
    pub offset: u64,
    /// The whole bundle's size.
    pub total: u64,
    /// The bytes, base64.
    pub data: String,
}

/// `cloneStatus`: where a clone stands; with `cancel`, stop it first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CloneStatusQuery {
    /// The clone.
    pub op_id: OpId,
    /// Stop it. A clone that already finished stays finished.
    #[serde(default)]
    pub cancel: bool,
}

open_enum! {
    /// Where a clone on the destination stands.
    pub enum CloneState fallback Other {
        /// Cloning or registering now.
        Running = "running",
        /// The destination could not reach `origin` with its own sign-in: it waits for the
        /// bundle (`received` bytes so far).
        NeedsBundle = "needsBundle",
        /// Done: `folder` is the new registration.
        Done = "done",
        /// Nothing usable is there; `error` says why.
        Failed = "failed",
        /// Stopped by the user.
        Cancelled = "cancelled",
        /// It cannot be told how far it got (hirdd stopped while git ran, or git stopped half
        /// way and left a folder): `error` says what to look at. Never retried.
        Uncertain = "uncertain",
    }
}

open_enum! {
    /// How the clone got the repository.
    pub enum CloneVia fallback Other {
        /// A checkout of it was already there; only registered.
        Registered = "registered",
        /// The target's `gh` sign-in.
        Gh = "gh",
        /// The target's `az` sign-in.
        Az = "az",
        /// The target's own git credentials.
        Git = "git",
        /// A bundle from the caller's machine.
        Bundle = "bundle",
    }
}

/// The answer to `cloneStart`, `cloneChunk` and `cloneStatus`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CloneStatusReply {
    /// The clone.
    pub op_id: OpId,
    /// Where it stands.
    pub state: CloneState,
    /// What it is doing now, one line ("Cloning with gh's sign-in…").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<String>,
    /// How it got the repository, once it has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<CloneVia>,
    /// The new registration's folder, when done.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<TargetPath>,
    /// Why it failed, or what to look at when the outcome is unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Bundle bytes received so far.
    #[serde(default)]
    pub received: u64,
}

/// `mesh/cloneCancel` (window → the caller's target): **Cancel** on a `meshClone` item. A
/// clone that already finished is left as it is; the item says what happened.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MeshCloneCancelParams {
    /// Operation id.
    pub op_id: OpId,
    /// The thread whose transcript holds the item.
    pub thread_id: ThreadId,
    /// The item's `cloneId`.
    pub clone_id: String,
}
