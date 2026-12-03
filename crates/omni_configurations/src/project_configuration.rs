use config_utils::{DictConfig, EagerDictConfigProfile, ListConfig, Replace};
use garde::Validate;
use omni_config_types::SingleOrMany;
use omni_types::OmniPath;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    CacheConfiguration, MetaConfiguration, ProjectInferenceConfiguration,
    utils::list_config_default,
};

use super::TaskConfiguration;

#[derive(
    Deserialize, Serialize, JsonSchema, Clone, Debug, PartialEq, Validate,
)]
#[garde(allow_unvalidated)]
#[serde(deny_unknown_fields)]
pub struct ProjectConfiguration {
    #[serde(default)]
    pub base: bool,

    // `extends` is inheritable: an overriding layer that omits it (or sets it to
    // null) inherits the base value rather than clearing it. Clearing is done
    // explicitly with `extends: []`. This mirrors task-level `extends` and keeps
    // the whole config language on one deletion rule. `base`, by contrast, is a
    // non-inheritable structural marker and stays a plain replace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extends: Option<SingleOrMany<OmniPath>>,

    /// Effective inference controls. Defaults are skipped when serializing so
    /// an explicit-only configuration keeps its previous JSON shape.
    #[serde(
        default,
        skip_serializing_if = "ProjectInferenceConfiguration::is_default"
    )]
    pub inference: ProjectInferenceConfiguration,

    pub name: String,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,

    #[serde(default = "list_config_default::<Replace<String>>")]
    pub dependencies: ListConfig<Replace<String>>,

    #[serde(default)]
    pub env: ProjectEnvConfiguration,

    #[serde(default)]
    pub cache: CacheConfiguration,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_logs: Option<omni_task_output_logs::OutputLogsConfiguration>,

    #[serde(default)]
    pub meta: MetaConfiguration,

    /// Redaction policy for the project's tasks (`args` and `env`).
    #[serde(default)]
    pub redact: crate::RedactConfiguration,

    #[serde(default)]
    pub tasks: TaskConfigurationMap,
}

/// The finalized task map. Tasks no longer merge after finalization, so the
/// eager replace-only profile supplies `Default` without a `T: Merge` bound.
pub type TaskConfigurationMap =
    DictConfig<TaskConfiguration, EagerDictConfigProfile>;

#[derive(
    Deserialize,
    Serialize,
    JsonSchema,
    Clone,
    Debug,
    PartialEq,
    Eq,
    Default,
    Validate,
)]
#[serde(deny_unknown_fields)]
#[garde(allow_unvalidated)]
pub struct ProjectEnvConfiguration {
    #[serde(
        default,
        skip_serializing_if = "crate::utils::dict_config_is_empty"
    )]
    pub vars: DictConfig<Replace<String>>,
}

#[cfg(test)]
mod tests {
    use omni_task_output_logs::LogsDisplay;

    use super::*;

    #[test]
    fn test_schema_contains_output_logs() {
        let schema = schemars::schema_for!(ProjectConfiguration);
        let json = serde_json::to_string(&schema).unwrap();
        assert!(json.contains("output_logs"));
    }

    #[test]
    fn test_deserialize_scalar_and_split_output_logs() {
        let scalar: ProjectConfiguration =
            serde_json::from_str(r#"{"name":"p","output_logs":"never"}"#)
                .unwrap();
        assert_eq!(
            scalar.output_logs.unwrap().normalized(),
            (Some(LogsDisplay::Never), Some(LogsDisplay::Never))
        );

        let split: ProjectConfiguration = serde_json::from_str(
            r#"{"name":"p","output_logs":{"new":"all","cached":"never"}}"#,
        )
        .unwrap();
        assert_eq!(
            split.output_logs.unwrap().normalized(),
            (Some(LogsDisplay::All), Some(LogsDisplay::Never))
        );
    }

    #[test]
    fn test_deserialize_single_extends() {
        let project: ProjectConfiguration = serde_json::from_str(
            r#"{"name":"p","extends":"../base/project.omni.yaml"}"#,
        )
        .unwrap();
        assert_eq!(
            project.extends,
            Some(SingleOrMany::Single(OmniPath::new(
                "../base/project.omni.yaml"
            )))
        );
    }

    #[test]
    fn test_deserialize_list_extends() {
        let project: ProjectConfiguration = serde_json::from_str(
            r#"{"name":"p","extends":["../a.yaml","../b.yaml"]}"#,
        )
        .unwrap();
        assert_eq!(
            project.extends,
            Some(SingleOrMany::Many(vec![
                OmniPath::new("../a.yaml"),
                OmniPath::new("../b.yaml"),
            ]))
        );
    }

    #[test]
    fn test_deserialize_defaults_extends_none() {
        let project: ProjectConfiguration =
            serde_json::from_str(r#"{"name":"p"}"#).unwrap();
        assert_eq!(project.extends, None);
    }
}
