//! Project contribution shapes and the documented placeholder payload.
//!
//! These are plugin wire DTOs, not host configuration layers. The host's
//! `ProjectLayer`/`ProjectConfiguration` types carry merge syntax (`Replace`,
//! `ListConfig`, `DictConfig`) and host-only fields such as `redact` and
//! `cache.remote`; accepting them at the plugin boundary would widen the
//! contract. P04.2 owns the restricted contribution types and their lowering
//! into those host configurations.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::command::Command;
use crate::json::StrictJson;
use crate::path::{LocalTaskName, WorkspacePath};

/// A project contribution payload.
///
/// This crate ships the documented placeholder payload; a later package
/// replaces the default with the restricted contribution types and their
/// validators. The restricted schema is intentionally not enforced here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct ProjectContribution<P = PlaceholderProjectPayload>(pub P);

impl<P: Default> Default for ProjectContribution<P> {
    fn default() -> Self {
        Self(P::default())
    }
}

impl<'de, P: serde::de::DeserializeOwned> Deserialize<'de>
    for ProjectContribution<P>
{
    fn deserialize<D: serde::Deserializer<'de>>(
        d: D,
    ) -> Result<Self, D::Error> {
        let value = StrictJson::deserialize(d)?.into_value();
        if !value.is_object() {
            return Err(serde::de::Error::custom(
                "project contribution must be an object",
            ));
        }
        serde_json::from_value(value)
            .map(Self)
            .map_err(serde::de::Error::custom)
    }
}

/// Temporary payload shape. The field names and aliases here are the contract
/// shape, not the final restricted schema.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PlaceholderProjectPayload {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(
        default,
        with = "crate::json::strict_value_map_opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub meta: Option<BTreeMap<String, Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env: Option<EnvVars>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache: Option<CachePlaceholder>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dependencies: Option<Append<RootRef>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_logs: Option<OutputLogsView>,
    #[serde(
        default,
        deserialize_with = "crate::json::strict_map::deserialize_opt"
    )]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tasks: Option<BTreeMap<LocalTaskName, TaskContribution>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CachePlaceholder {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(
        with = "crate::json::strict_value_opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub key: Option<Value>,
    #[serde(
        with = "crate::json::strict_value_opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub output: Option<Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TaskContribution {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base: Option<bool>,
    pub exec: Option<Command>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_exec: Option<Command>,
    #[serde(
        default,
        with = "crate::json::strict_value_map_opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub args: Option<BTreeMap<String, Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dependencies: Option<Append<TaskRef>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub with: Option<Append<TaskRef>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(
        with = "crate::json::strict_value_opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub enabled: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interactive: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub persistent: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extends: Option<Vec<LocalTaskName>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env: Option<EnvVars>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache: Option<CachePlaceholder>,
    #[serde(
        default,
        with = "crate::json::strict_value_map_opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub meta: Option<BTreeMap<String, Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_logs: Option<OutputLogsView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_retries: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_interval: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Append<T> {
    pub append: Vec<T>,
}

impl<T> Default for Append<T> {
    fn default() -> Self {
        Self { append: Vec::new() }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RootRef {
    pub project_root: WorkspacePath,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum TaskRef {
    Own {
        task: LocalTaskName,
    },
    Upstream {
        task: LocalTaskName,
    },
    ProjectRoot {
        project_root: WorkspacePath,
        task: LocalTaskName,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EnvVars {
    #[serde(
        default,
        deserialize_with = "crate::json::strict_map::deserialize_opt"
    )]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vars: Option<BTreeMap<String, String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct OutputLogsView(pub omni_task_output_logs::OutputLogsConfiguration);

impl<'de> Deserialize<'de> for OutputLogsView {
    fn deserialize<D: serde::Deserializer<'de>>(
        d: D,
    ) -> Result<Self, D::Error> {
        let value = StrictJson::deserialize(d)?.into_value();
        if let serde_json::Value::Object(map) = &value
            && let Some(key) =
                map.keys().find(|key| *key != "new" && *key != "cached")
        {
            return Err(serde::de::Error::custom(format!(
                "unknown field `{key}`"
            )));
        }
        let configuration =
            serde_json::from_value(value).map_err(serde::de::Error::custom)?;
        Ok(Self(configuration))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepted_empty_project() {
        let p: PlaceholderProjectPayload = serde_json::from_str("{}").unwrap();
        assert_eq!(p, PlaceholderProjectPayload::default());
    }

    #[test]
    fn task_alias_duplicate_and_unknown() {
        let ok: Result<TaskContribution, _> =
            serde_json::from_str(r#"{"base":true,"enabled":false}"#);
        assert!(ok.is_ok());
        let dup: Result<TaskContribution, _> =
            serde_json::from_str(r#"{"enabled":false,"if":false}"#);
        assert!(dup.is_err());
        let unknown: Result<TaskContribution, _> =
            serde_json::from_str(r#"{"redact":{}}"#);
        assert!(unknown.is_err());
        let command_alias: Result<TaskContribution, _> =
            serde_json::from_str(r#"{"command":["pnpm"]}"#);
        assert!(command_alias.is_err());
        let condition_alias: Result<TaskContribution, _> =
            serde_json::from_str(r#"{"if":false}"#);
        assert!(condition_alias.is_err());
    }

    #[test]
    fn dynamic_maps() {
        let t: TaskContribution = serde_json::from_str(
            r#"{"args":{"any key: with spaces/and/slashes":1},"meta":{"x-anything":{"n":1}},"env":{"vars":{"NODE_ENV":"production"}}}"#,
        )
        .unwrap();
        assert!(t.args.is_some());
        assert!(t.meta.is_some());
        assert!(t.env.is_some());
    }

    #[test]
    fn output_logs_split_is_closed() {
        let ok: Result<TaskContribution, _> =
            serde_json::from_str(r#"{"output_logs":{"new":"all"}}"#);
        assert!(ok.is_ok());
        let unknown: Result<TaskContribution, _> = serde_json::from_str(
            r#"{"output_logs":{"new":"all","cached_typo":"never"}}"#,
        );
        assert!(unknown.is_err());
        let scalar: Result<TaskContribution, _> =
            serde_json::from_str(r#"{"output_logs":"failed"}"#);
        assert!(scalar.is_ok());
    }

    #[test]
    fn accepted_project_payload_is_an_object() {
        let project = serde_json::from_str::<crate::hook::InferenceOutcome>(
            r#"{"accepted":{"project":{}}}"#,
        );
        assert!(project.is_ok());
        let sequence = serde_json::from_str::<crate::hook::InferenceOutcome>(
            r#"{"accepted":{"project":[]}}"#,
        );
        assert!(sequence.is_err());
    }

    #[test]
    fn cache_remote_rejected() {
        let c: Result<TaskContribution, _> =
            serde_json::from_str(r#"{"cache":{"remote":false}}"#);
        assert!(c.is_err());
    }
}

#[cfg(test)]
mod strict_map_tests {
    use super::*;

    #[test]
    fn duplicate_dynamic_keys_rejected() {
        let duplicate_args = serde_json::from_str::<TaskContribution>(
            r#"{"args":{"a":1,"a":2}}"#,
        )
        .unwrap_err()
        .to_string();
        assert!(
            duplicate_args.contains("duplicate key `a`"),
            "{duplicate_args}"
        );
        let duplicate_meta = serde_json::from_str::<TaskContribution>(
            r#"{"meta":{"a":1,"a":2}}"#,
        )
        .unwrap_err()
        .to_string();
        assert!(
            duplicate_meta.contains("duplicate key `a`"),
            "{duplicate_meta}"
        );
        let duplicate_env = serde_json::from_str::<TaskContribution>(
            r#"{"env":{"vars":{"A":"1","A":"2"}}}"#,
        )
        .unwrap_err()
        .to_string();
        assert!(
            duplicate_env.contains("invalid entry: found duplicate key"),
            "{duplicate_env}"
        );
    }
}
