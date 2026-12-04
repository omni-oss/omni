//! Canonical project and task contribution shapes.
//!
//! These are plugin wire DTOs, not host configuration layers. The host's
//! `ProjectLayer`/`ProjectConfiguration` types carry merge syntax (`Replace`,
//! `ListConfig`, `DictConfig`) and host-only fields such as `redact` and
//! `cache.remote`; accepting them at the plugin boundary would widen the
//! contract. P04.2 owns lowering these values into those host configurations.
//!
//! Every whole-value field uses [`Presence`]: omitted keeps the lower value,
//! `null` clears, and a value replaces. There is no plugin-side merge language.

use std::collections::BTreeMap;

use config_utils::Presence;
use omni_config_types::TeraExprBoolean;
use omni_retry_config::{ConfigDuration, JitterConfiguration, RetryStrategy};
use omni_task_output_logs::LogsDisplay;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::command::Command;
use crate::error::ErrorKind;
use crate::json::StrictJson;
use crate::path::{LocalTaskName, PathPattern, WorkspacePath};

/// A project contribution payload.
///
/// The payload must be an object; `{}` is a valid project that contributes
/// nothing. Host merge/alias syntax and host-only project fields are rejected
/// as unknown fields.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ProjectContribution {
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    pub name: Presence<Option<String>>,
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    pub description: Presence<Option<String>>,
    #[serde(
        default,
        deserialize_with = "crate::json::presence_strict_map",
        skip_serializing_if = "Presence::is_absent"
    )]
    pub meta: Presence<Option<BTreeMap<String, Value>>>,
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    pub env: Presence<Option<EnvVars>>,
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    pub cache: Presence<Option<CacheContribution>>,
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    pub dependencies: Presence<Option<Vec<RootRef>>>,
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    pub output_logs: Presence<Option<OutputLogsContribution>>,
    #[serde(
        default,
        deserialize_with = "crate::json::presence_strict_map",
        skip_serializing_if = "Presence::is_absent"
    )]
    pub tasks: Presence<Option<BTreeMap<LocalTaskName, TaskContribution>>>,
}

/// The field decode for [`ProjectContribution`].
///
/// Serde's derived struct decoder also accepts a positional sequence, but the
/// contract requires a project payload to be an object. The manual
/// [`Deserialize`] impl checks the top-level JSON kind first, then decodes this
/// helper so `{}` stays valid and every field keeps its strict decoding.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct ProjectContributionWire {
    #[serde(default)]
    name: Presence<Option<String>>,
    #[serde(default)]
    description: Presence<Option<String>>,
    #[serde(default, deserialize_with = "crate::json::presence_strict_map")]
    meta: Presence<Option<BTreeMap<String, Value>>>,
    #[serde(default)]
    env: Presence<Option<EnvVars>>,
    #[serde(default)]
    cache: Presence<Option<CacheContribution>>,
    #[serde(default)]
    dependencies: Presence<Option<Vec<RootRef>>>,
    #[serde(default)]
    output_logs: Presence<Option<OutputLogsContribution>>,
    #[serde(default, deserialize_with = "crate::json::presence_strict_map")]
    tasks: Presence<Option<BTreeMap<LocalTaskName, TaskContribution>>>,
}

impl<'de> Deserialize<'de> for ProjectContribution {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Self, D::Error> {
        let value = StrictJson::deserialize(deserializer)?.into_value();
        if !value.is_object() {
            return Err(serde::de::Error::custom(
                "project contribution must be an object",
            ));
        }
        let wire: ProjectContributionWire =
            serde_json::from_value(value).map_err(serde::de::Error::custom)?;
        Ok(Self {
            name: wire.name,
            description: wire.description,
            meta: wire.meta,
            env: wire.env,
            cache: wire.cache,
            dependencies: wire.dependencies,
            output_logs: wire.output_logs,
            tasks: wire.tasks,
        })
    }
}

impl ProjectContribution {
    /// Validates every task in the contribution.
    pub fn validate(&self) -> Result<(), ContributionValidationError> {
        if let Some(Some(tasks)) = self.tasks.as_value() {
            for (name, task) in tasks {
                task.validate(name)?;
            }
        }
        Ok(())
    }
}

/// A task contribution inside one activation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TaskContribution {
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    pub base: Presence<Option<bool>>,
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    pub exec: Presence<Option<Command>>,
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    pub retry_exec: Presence<Option<Command>>,
    #[serde(
        default,
        deserialize_with = "crate::json::presence_strict_map",
        skip_serializing_if = "Presence::is_absent"
    )]
    pub args: Presence<Option<BTreeMap<String, Value>>>,
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    pub dependencies: Presence<Option<Vec<TaskRef>>>,
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    pub with: Presence<Option<Vec<TaskRef>>>,
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    pub description: Presence<Option<String>>,
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    pub enabled: Presence<Option<TeraExprBoolean>>,
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    pub interactive: Presence<Option<bool>>,
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    pub persistent: Presence<Option<bool>>,
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    pub extends: Presence<Option<Vec<LocalTaskName>>>,
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    pub env: Presence<Option<EnvVars>>,
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    pub cache: Presence<Option<CacheContribution>>,
    #[serde(
        default,
        deserialize_with = "crate::json::presence_strict_map",
        skip_serializing_if = "Presence::is_absent"
    )]
    pub meta: Presence<Option<BTreeMap<String, Value>>>,
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    pub output_logs: Presence<Option<OutputLogsContribution>>,
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    pub retry: Presence<Option<RetryContribution>>,
}

impl TaskContribution {
    /// Validates the declaration-local canonical output rules for `task`.
    pub fn validate(
        &self,
        task: &LocalTaskName,
    ) -> Result<(), ContributionValidationError> {
        if let Some(Some(extends)) = self.extends.as_value()
            && extends.is_empty()
        {
            return Err(ContributionValidationError::EmptyExtends {
                task: task.clone(),
            });
        }
        Ok(())
    }
}

/// A contribution that violates the canonical output rules.
///
/// The contract classifies all of these as `invalid_output`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ContributionValidationError {
    #[error(
        "task `{task}` must not have an empty `extends` list; remove the field or name a template"
    )]
    EmptyExtends { task: LocalTaskName },
}

impl ContributionValidationError {
    /// The contract error kind for a contribution validation failure.
    pub fn error_kind(&self) -> ErrorKind {
        ErrorKind::InvalidOutput
    }
}

/// Literal environment variables contributed by a plugin.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EnvVars {
    #[serde(
        default,
        deserialize_with = "crate::json::presence_strict_map",
        skip_serializing_if = "Presence::is_absent"
    )]
    pub vars: Presence<Option<BTreeMap<String, String>>>,
}

/// Plugin cache contribution. `remote` and host list operators are excluded.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CacheContribution {
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    pub enabled: Presence<Option<bool>>,
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    pub key: Presence<CacheKeyContribution>,
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    pub output: Presence<CacheOutputContribution>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CacheKeyContribution {
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    pub defaults: Presence<Option<bool>>,
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    pub files: Presence<Option<Globs>>,
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    pub env: Presence<Option<Vec<String>>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CacheOutputContribution {
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    pub files: Presence<Option<Globs>>,
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    pub logs: Presence<Option<bool>>,
}

/// A canonical include/exclude glob pair. Each side is independently present.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Globs {
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    pub include: Presence<Vec<PathPattern>>,
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    pub exclude: Presence<Vec<PathPattern>>,
}

/// The split output-log display object accepted in plugin output.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct OutputLogsContribution {
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    pub new: Presence<Option<LogsDisplay>>,
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    pub cached: Presence<Option<LogsDisplay>>,
}

/// The field decode for [`OutputLogsContribution`].
///
/// The contract accepts only the split object in plugin output. Serde's
/// derived struct decoder also accepts positional sequences, so the manual
/// [`Deserialize`] impl checks the top-level JSON kind first.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct OutputLogsContributionWire {
    #[serde(default)]
    new: Presence<Option<LogsDisplay>>,
    #[serde(default)]
    cached: Presence<Option<LogsDisplay>>,
}

impl<'de> Deserialize<'de> for OutputLogsContribution {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Self, D::Error> {
        let value = StrictJson::deserialize(deserializer)?.into_value();
        if !value.is_object() {
            return Err(serde::de::Error::custom(
                "output_logs contribution must be an object",
            ));
        }
        let wire: OutputLogsContributionWire =
            serde_json::from_value(value).map_err(serde::de::Error::custom)?;
        Ok(Self {
            new: wire.new,
            cached: wire.cached,
        })
    }
}

/// The canonical nested retry object. Every field is optional; defaults stay
/// with the host and are never baked into plugin output.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RetryContribution {
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    pub max_retries: Presence<Option<u8>>,
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    pub strategy: Presence<Option<RetryStrategy>>,
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    pub base: Presence<Option<ConfigDuration>>,
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    pub max_delay: Presence<Option<ConfigDuration>>,
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    pub jitter: Presence<Option<JitterConfiguration>>,
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    pub step: Presence<Option<ConfigDuration>>,
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    pub factor: Presence<Option<f64>>,
}

// `factor` comes from JSON, where non-finite floats are not representable.
impl Eq for RetryContribution {}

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

/// Display-only output logs on the host's effective DTOs.
///
/// The observe `FinalProject`/`FinalTask` view keeps accepting a uniform scalar
/// and projects it to a split pair; plugin output uses
/// [`OutputLogsContribution`] and accepts the split object only.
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
        let p: ProjectContribution = serde_json::from_str("{}").unwrap();
        assert_eq!(p, ProjectContribution::default());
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
        assert!(t.args.is_value());
        assert!(t.meta.is_value());
        assert!(t.env.is_value());
    }

    #[test]
    fn output_logs_is_the_split_object_only() {
        let ok: Result<TaskContribution, _> =
            serde_json::from_str(r#"{"output_logs":{"new":"all"}}"#);
        assert!(ok.is_ok());
        let unknown: Result<TaskContribution, _> = serde_json::from_str(
            r#"{"output_logs":{"new":"all","cached_typo":"never"}}"#,
        );
        assert!(unknown.is_err());
        let scalar: Result<TaskContribution, _> =
            serde_json::from_str(r#"{"output_logs":"failed"}"#);
        assert!(scalar.is_err());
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

    #[test]
    fn extends_validation() {
        let task_name = LocalTaskName::parse("build").unwrap();
        let empty: TaskContribution =
            serde_json::from_str(r#"{"extends":[]}"#).unwrap();
        assert_eq!(
            empty.validate(&task_name),
            Err(ContributionValidationError::EmptyExtends {
                task: task_name.clone()
            })
        );
        assert_eq!(
            ContributionValidationError::EmptyExtends {
                task: task_name.clone()
            }
            .error_kind(),
            ErrorKind::InvalidOutput
        );
        let named: TaskContribution =
            serde_json::from_str(r#"{"extends":["base"]}"#).unwrap();
        assert!(named.validate(&task_name).is_ok());
    }

    #[test]
    fn output_logs_contribution_rejects_non_objects() {
        assert!(
            serde_json::from_str::<OutputLogsContribution>(r#"["failed"]"#)
                .is_err()
        );
        assert!(
            serde_json::from_str::<OutputLogsContribution>(r#""failed""#)
                .is_err()
        );
        assert!(
            serde_json::from_str::<OutputLogsContribution>(
                r#"[["never","all"]]"#
            )
            .is_err()
        );
        let split: OutputLogsContribution =
            serde_json::from_str(r#"{"new":null,"cached":"never"}"#).unwrap();
        assert_eq!(split.new, Presence::Value(None));
        assert_eq!(
            serde_json::to_value(&split).unwrap(),
            serde_json::json!({"new": null, "cached": "never"})
        );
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
            duplicate_env.contains("duplicate key `A`"),
            "{duplicate_env}"
        );
    }
}
