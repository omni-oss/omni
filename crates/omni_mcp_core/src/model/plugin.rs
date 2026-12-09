use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct PluginListParams {}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct PluginListResult {
    #[serde(flatten)]
    #[schemars(flatten)]
    pub result: omni_api::PluginListResponse,
}

#[derive(Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct PluginInspectParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activation: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct PluginInspectResult {
    #[serde(flatten)]
    #[schemars(flatten)]
    pub result: omni_api::PluginInspectionResponse,
}
