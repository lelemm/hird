//! Project icon metadata and bounded attach transfers.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use crate::{TargetId, ProjectId, OpId};

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectRegistrationKey { pub target: TargetId, pub project_id: ProjectId }
pub type ProjectIconKey = String;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectIconBinding {
    pub registration: ProjectRegistrationKey,
    #[serde(default)]
    pub project_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<crate::Project>,
    pub icon_key: ProjectIconKey,
    pub binding_revision: String,
    pub membership_revision: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectIconVariant {
    pub edge: Option<u32>,
    pub width: u32,
    pub height: u32,
    pub byte_length: u64,
    pub sha256: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectIconManifest {
    pub asset_revision: String,
    pub digest: String,
    pub has_transparency: bool,
    pub variants: Vec<ProjectIconVariant>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum ProjectIconState {
    NeverSet { asset_revision: String },
    Cleared { asset_revision: String },
    Set { manifest: ProjectIconManifest },
}
impl ProjectIconState {
    pub fn asset_revision(&self) -> &str {
        match self { Self::NeverSet { asset_revision } | Self::Cleared { asset_revision } => asset_revision,
            Self::Set { manifest } => &manifest.asset_revision }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectIconAlternative {
    pub id: String,
    pub icon_key: ProjectIconKey,
    pub source_label: String,
    pub manifest: ProjectIconManifest,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectIconOperation {
    pub op_id: OpId,
    pub state: String,
    pub staging_id: Option<String>,
    pub error: Option<String>,
    #[serde(default)]
    pub manifest: Option<ProjectIconManifest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected: Option<ProjectIconExpectation>,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubProjectIconListResult {
    pub bindings: Vec<ProjectIconBinding>,
    pub states: BTreeMap<ProjectIconKey, ProjectIconState>,
    pub alternatives: Vec<ProjectIconAlternative>,
    pub operations: Vec<ProjectIconOperation>,
    #[serde(default)]
    pub generator: Option<crate::ProjectIconGenerator>,
}
pub type HubProjectIconChangedParams = HubProjectIconListResult;
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectIconExpectation {
    pub registration: ProjectRegistrationKey,
    pub binding_revision: String,
    pub membership_revision: String,
    pub asset_revision: String,
}
macro_rules! params {
    ($name:ident { $($field:ident: $ty:ty),* $(,)? }) => {
        #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(rename_all = "camelCase")]
        pub struct $name { $(pub $field: $ty),* }
    };
}
params!(HubProjectIconFileBeginParams { op_id: OpId, expected: ProjectIconExpectation, byte_length: u64, sha256: String });
params!(HubProjectIconFileBeginResult { staging_id: String });
params!(HubProjectIconFileChunkParams { op_id: OpId, staging_id: String, offset: u64, bytes: String });
params!(HubProjectIconFileEndParams { op_id: OpId, staging_id: String });
params!(HubProjectIconUseParams { op_id: OpId, expected: ProjectIconExpectation, staging_id: Option<String>, recovered_alternative_id: Option<String> });
params!(HubProjectIconRemoveParams { op_id: OpId, expected: ProjectIconExpectation });
params!(HubProjectIconDismissAlternativeParams { op_id: OpId, recovered_alternative_id: String });
params!(HubProjectIconCancelParams { op_id: OpId, staging_id: Option<String>, attempt_id: Option<OpId> });
params!(HubProjectIconStatusParams { op_id: OpId });
params!(HubProjectIconReadParams { icon_key: Option<String>, asset_revision: Option<String>, staging_id: Option<String>, recovered_alternative_id: Option<String>, edge: Option<u32>, offset: u64 });
params!(HubProjectIconReadResult { bytes: String, total: u64 });

pub type ProjectIconProgress = ProjectIconOperation;
pub type HubProjectIconProgressParams = ProjectIconOperation;
params!(HubProjectIconGenerateParams { op_id: OpId, expected: ProjectIconExpectation, generator: crate::ProjectIconGenerator, description: String });
params!(HubProjectIconSetGeneratorParams { op_id: OpId, generator: Option<crate::ProjectIconGenerator> });
