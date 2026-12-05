//! Project icon generation and agent export over the target connection.
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use super::{Address, InstanceId, ModelId, OpId, ProjectId, TargetId};
use crate::macros::open_enum;

pub const PROJECT_ICON_CHUNK: u32 = 8192;

/// A generator choice bound to a target, provider instance, backend and model.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectIconGenerator {
    pub target: TargetId,
    pub instance: InstanceId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend_id: Option<String>,
    pub model: ModelId,
}

/// Start one private native image-generation attempt; opId makes acceptance idempotent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectIconGenerateParams {
    pub op_id: OpId,
    pub instance: InstanceId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend_id: Option<String>,
    pub model: ModelId,
    pub description: String,
}
/// Read an existing generation receipt without retrying a turn.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectIconStatusParams {
    pub op_id: OpId,
}
pub type ProjectIconReleaseParams = ProjectIconCancelParams;
/// Cancel or release an existing attempt using a distinct mutation operation id.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectIconCancelParams {
    pub op_id: OpId,
    pub attempt_id: OpId,
}

open_enum! {
    /// Target-side generation state, including terminal uncertainty and lease expiry.
    pub enum ProjectIconOperationStage fallback Unknown {
        Starting = "starting",
        Generating = "generating",
        Preparing = "preparing",
        Ready = "ready",
        Failed = "failed",
        Cancelled = "cancelled",
        OutcomeUnknown = "outcomeUnknown",
        Expired = "expired",
    }
}

/// Verified native output staged privately on the generating daemon for bounded upload reads.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectIconOutput {
    pub upload_id: String,
    pub size: u64,
    pub sha256: String,
}

/// Target-side operation receipt and progress; a ready attempt carries native output metadata.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectIconOperation {
    pub op_id: OpId,
    pub stage: ProjectIconOperationStage,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<ProjectIconOutput>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub staging_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
}
pub type ProjectIconProgressParams = ProjectIconOperation;

/// Select a known registration by target and id, or exact name with optional target.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectIconSelector {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<TargetId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<ProjectId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}
/// Resolve active artwork on the hub for the authenticated caller and optional filter/cursor.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectIconResolveParams {
    pub caller: Address,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<ProjectIconSelector>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}
/// A labelled registration matching the selector.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectIconMatch {
    pub target: TargetId,
    pub id: ProjectId,
    pub name: String,
}
/// A normalized PNG variant offered for export, with dimensions, length and SHA-256.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectIconExportVariant {
    pub variant: String,
    pub width: u32,
    pub height: u32,
    pub size: u64,
    pub sha256: String,
}
/// Resolution result, ambiguity page, monogram or bounded caller-bound artwork handle.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectIconResolveResult {
    pub matches: Vec<ProjectIconMatch>,
    pub total: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handle: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monogram: Option<String>,
    #[serde(default)]
    pub variants: Vec<ProjectIconExportVariant>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
}
/// Read a bounded byte range from a resolved icon variant as the authenticated caller.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectIconReadParams {
    pub caller: Address,
    pub handle: String,
    pub variant: String,
    pub offset: u64,
    pub limit: u32,
}
/// Base64 bytes from the requested icon variant and whether more remain.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectIconReadResult {
    pub data_base64: String,
    pub more: bool,
}
