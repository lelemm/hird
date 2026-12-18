//! Projects the user created (docs/05-threads.md#projects): a folder on the target with a name
//! the user gave it. Stored on the target, so every host sees the same ones.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{OpId, ProjectId, RepoLocation, TargetPath, Timestamp};
use crate::macros::open_enum;

/// A project.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    /// Stable id.
    pub id: ProjectId,
    /// The name the user gave it.
    pub name: String,
    /// Its folder, absolute on the target.
    pub folder: TargetPath,
    /// Where the folder sits in a git repository, when it is in one (noted when the project
    /// is created, refreshed when the target starts).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<RepoLocation>,
    /// Normalised `origin` remote URL of that repository, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cross_target_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_repo_identity: Option<ProjectIconRepoIdentity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder_missing: Option<bool>,
    /// Creation time.
    pub created_at: Timestamp,
    /// When `project/rename` last changed the name on this target (cross-machine-projects).
    /// The hub uses it so that, of two registrations of one project renamed while apart, the
    /// later rename wins. Absent until the project is renamed, and from an older `hirdd`
    /// (the hub then uses the time it saw the new name).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub renamed_at: Option<Timestamp>,
    /// Whether `hirdd` discovers conversations HIRD did not start in this project (P428).
    /// Always sent by a `hirdd` that has `project/setDiscovery`; absent from an older one,
    /// which then offers no way to change it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discovery: Option<ProjectDiscovery>,
    /// The permission tier the project's new threads start in (P628, proposed). Always sent by
    /// a `hirdd` that has the `projectDefaultTier` feature (`harnessDefault` when none is set);
    /// absent from an older one, which then offers no way to set it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_tier: Option<ProjectDefaultTier>,
}

open_enum! {
    /// The permission tier a project's new threads start in (P628), by tier (P437) so that it
    /// reads the same for every provider. Never `fullAccess`: a mode that never asks is
    /// confirmed on one thread each time (D71, N37), so it cannot be a project's default.
    pub enum ProjectDefaultTier fallback Other {
        /// No default: a new thread starts in its harness's own default mode.
        HarnessDefault = "harnessDefault",
        /// The `ask` tier: anything that changes something asks first.
        Ask = "ask",
        /// The `auto` tier: the harness lets some changes proceed and asks about the rest.
        Auto = "auto",
    }
}

open_enum! {
    /// Thread discovery in one project (P428).
    pub enum ProjectDiscovery fallback Other {
        /// Conversations HIRD did not start are indexed under the discovery caps, as anywhere.
        Enabled = "enabled",
        /// Conversations HIRD did not start are not indexed here; ones already indexed that
        /// nothing keeps leave the index (they are not deleted from the harness).
        Disabled = "disabled",
    }
}

/// `project/list`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectListParams {}

/// `project/list` result, and `project/updated` params: every project on the target.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectListResult {
    /// The projects, by name.
    #[serde(default)]
    pub projects: Vec<Project>,
}

/// `project/create`. Every thread whose folder falls inside the new project moves under it at
/// once (each is pushed as `thread/updated`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectCreateParams {
    /// Operation id.
    pub op_id: OpId,
    /// The folder; must exist and be a directory.
    pub folder: TargetPath,
    /// The name. Free text; need not match the folder.
    pub name: String,
}

/// `project/clone`: clone a git repository into `parent/folder_name` on the target, then create
/// a project there exactly as `project/create` does. The target picks the sign-in from the
/// URL: a GitHub host uses the token of the target's own `gh`, Azure DevOps an access token
/// from the target's own `az`, anything else a plain `git clone` (the target's own git
/// credentials). A token is handed to git for this one command only and is never written to
/// the repository's configuration. Answered when the clone and the project are done.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectCloneParams {
    /// Operation id.
    pub op_id: OpId,
    /// The repository's URL, as `git clone` takes it.
    pub url: String,
    /// The folder the clone goes into; must exist and be a directory.
    pub parent: TargetPath,
    /// The clone's own folder inside `parent`: one path component that does not exist yet
    /// (or is an empty folder).
    pub folder_name: String,
    /// The project's name. Free text; need not match the folder.
    pub name: String,
}

/// `project/rename`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectRenameParams {
    /// Operation id.
    pub op_id: OpId,
    /// The project.
    pub project_id: ProjectId,
    /// The new name.
    pub name: String,
}

/// `project/delete`. The folder and the threads are untouched; the threads fall back to an
/// outer project or a temporary one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectDeleteParams {
    /// Operation id.
    pub op_id: OpId,
    /// The project.
    pub project_id: ProjectId,
}

/// `project/setDiscovery` (P428): turn thread discovery off or back on for one project. Off,
/// conversations HIRD did not start whose folder is in the project are no longer indexed, and
/// those already indexed that nothing keeps leave the index; on, the next scan (started at
/// once) brings them back under the discovery caps.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectSetDiscoveryParams {
    /// Operation id.
    pub op_id: OpId,
    /// The project.
    pub project_id: ProjectId,
    /// Discover threads in it (true) or not (false).
    pub enabled: bool,
}

/// `project/setDefaultTier` (P628, proposed; under the `projectDefaultTier` feature): the
/// permission tier the project's new threads start in. HIRD answers no approval itself: the
/// tier only picks the mode a new thread's harness runs in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectSetDefaultTierParams {
    /// Operation id.
    pub op_id: OpId,
    /// The project.
    pub project_id: ProjectId,
    /// The tier; `harnessDefault` clears it. Anything else is refused.
    pub tier: ProjectDefaultTier,
}

/// Result of `project/create`, `project/rename`, `project/setDiscovery` and
/// `project/setDefaultTier`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectResult {
    /// The project after the change.
    pub project: Project,
}

/// Repository identity for icon sharing, unrelated to sidebar grouping.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "state", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum ProjectIconRepoIdentity {
    Known { origin: String, relative_folder: String },
    Absent,
    Unavailable,
}

/// Change the registered project folder without moving files or changing the registration id.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectChangeFolderParams {
    pub op_id: OpId,
    pub project_id: ProjectId,
    pub folder: TargetPath,
}

/// One checkout of a project's repository on the target (`worktree/list`, P609): the main
/// checkout or a linked worktree.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeInfo {
    /// The checkout's root (its top-level directory).
    pub root: TargetPath,
    /// The project's folder inside it: the root joined with the project's path relative to
    /// its own checkout. Where a thread started "in this worktree" works.
    pub folder: TargetPath,
    /// The checked-out branch, without `refs/heads/`; absent on a detached head.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// The repository's main checkout (not a linked worktree).
    #[serde(default)]
    pub main: bool,
}

/// `worktree/list` (P609): the checkouts of a project's repository that exist on the target
/// (`git worktree list`), the main checkout first. Read-only. Empty outside git.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeListParams {
    /// The project.
    pub project_id: ProjectId,
}

/// Result of `worktree/list`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeListResult {
    /// The checkouts, the main one first, then by path.
    #[serde(default)]
    pub worktrees: Vec<WorktreeInfo>,
}

/// One branch a new worktree can start from (`worktree/branches`, P613): a local branch
/// (`main`) or a remote-tracking one (`origin/main`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BranchInfo {
    /// Its short name: `main`, `origin/feature-x`.
    pub name: String,
    /// The remote of a remote-tracking branch (`origin`); absent for a local branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<String>,
    /// Checked out in the project's own checkout.
    #[serde(default)]
    pub head: bool,
}

/// `worktree/branches` (P613, under the `worktreeBase` feature): the branches of a project's
/// repository a new worktree can start from — local ones first, then remote-tracking ones,
/// each most recently committed first. Read-only. Empty outside git.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeBranchesParams {
    /// The project.
    pub project_id: ProjectId,
}

/// Result of `worktree/branches`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeBranchesResult {
    /// The branches, local first.
    #[serde(default)]
    pub branches: Vec<BranchInfo>,
    /// Only the first branches are listed.
    #[serde(default)]
    pub truncated: bool,
}

/// `worktree/create` (P609): add a linked worktree of a project's repository at
/// `<main checkout>/.wt/<name>` (`git worktree add`), on the branch `branch` (default: `name`) —
/// checked out when it exists, else created from the main checkout's `HEAD`, or from `base`
/// when given (P613). `hirdd` makes sure `.wt/` is ignored through the repository's
/// `info/exclude`, never a tracked file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeCreateParams {
    /// Operation id.
    pub op_id: OpId,
    /// The project.
    pub project_id: ProjectId,
    /// The worktree's folder name under `.wt/`: one path segment.
    pub name: String,
    /// The branch; absent: `name`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// The branch a new branch starts from, under the `worktreeBase` feature (P613): a full ref
    /// (`refs/heads/…`, `refs/remotes/…`) or a short `worktree/branches` name, resolved local
    /// first; absent: the checkout's `HEAD`. Naming the branch itself
    /// checks it out; naming another while the branch exists is refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
}

/// Result of `worktree/create`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeCreateResult {
    /// The new checkout.
    pub worktree: WorktreeInfo,
}

/// The target's **projects folder** (cross-machine-projects): where HIRD clones a project that
/// is not on this machine yet (`<projects folder>/<repository name>`), and what Create
/// project's **Clone into** starts from. Stored on the target; empty until the user sets it.
/// `target/projectsFolder` reads it; `target/setProjectsFolder` changes it; both answer this,
/// and `target/projectsFolderChanged` carries it to every window when it changes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectsFolderResult {
    /// The folder, absolute on the target. Absent: not set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<TargetPath>,
}

/// `target/setProjectsFolder` (`projectsFolder`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SetProjectsFolderParams {
    /// Operation id.
    pub op_id: OpId,
    /// The folder: an existing folder on the target (`~` and `~/…` allowed). Absent or empty
    /// clears it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
}
