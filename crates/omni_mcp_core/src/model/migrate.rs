use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct MigratePlanParams {}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct MigratePlanResult {
    #[serde(flatten)]
    #[schemars(flatten)]
    pub result: omni_api::MigratePlanResponse,
}
