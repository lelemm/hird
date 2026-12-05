//! Project icon generation and agent export over the target connection.
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use super::{Address, InstanceId, ModelId, OpId, ProjectId, TargetId};
use crate::macros::open_enum;

pub const PROJECT_ICON_CHUNK: u32 = 8192;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectIconGenerator {
    pub target: TargetId,
    pub instance: InstanceId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend_id: Option<String>,
    pub model: ModelId,
}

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
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectIconStatusParams {
    pub op_id: OpId,
}
pub type ProjectIconReleaseParams = ProjectIconCancelParams;
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectIconCancelParams {
    pub op_id: OpId,
    pub attempt_id: OpId,
}

open_enum! {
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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectIconOutput {
    pub upload_id: String,
    pub size: u64,
    pub sha256: String,
}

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
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectIconResolveParams {
    pub caller: Address,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<ProjectIconSelector>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectIconMatch {
    pub target: TargetId,
    pub id: ProjectId,
    pub name: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectIconExportVariant {
    pub variant: String,
    pub width: u32,
    pub height: u32,
    pub size: u64,
    pub sha256: String,
}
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
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectIconReadParams {
    pub caller: Address,
    pub handle: String,
    pub variant: String,
    pub offset: u64,
    pub limit: u32,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectIconReadResult {
    pub data_base64: String,
    pub more: bool,
}
