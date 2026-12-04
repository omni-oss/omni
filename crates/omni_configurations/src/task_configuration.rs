use config_utils::{DictConfig, DynValue, ListConfig, Replace};
use garde::Validate;
use omni_command_config::CommandConfig;
use omni_config_types::{SingleOrMany, TeraExprBoolean};
use omni_core::Task;
use omni_path_utils::ProjectRootId;
use omni_retry_config::RetryConfiguration;
use omni_task_output_logs::OutputLogsConfiguration;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{CacheConfiguration, FinalizedProject, MetaConfiguration};

use super::{TaskDependencyConfiguration, TaskReferenceOrigin};

/// The finalized, runnable task value.
///
/// A task declaration is long-form only: this is the same shape the authored
/// layer task uses, minus composition directives such as `alias` and
/// `inherit`. `TaskConfigurationLongForm` is kept as an alias for callers that
/// used the former wrapper name.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema, Validate)]
#[serde(deny_unknown_fields)]
#[garde(allow_unvalidated)]
pub struct TaskConfiguration {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub base: bool,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extends: Option<SingleOrMany<String>>,

    #[serde(
        default,
        alias = "command",
        skip_serializing_if = "Option::is_none"
    )]
    pub exec: Option<CommandConfig>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_exec: Option<CommandConfig>,

    #[serde(default)]
    pub args: DictConfig<DynValue>,

    #[serde(
        default = "super::utils::list_config_default::<TaskDependencyConfiguration>"
    )]
    pub dependencies: ListConfig<TaskDependencyConfiguration>,

    #[serde(
        default = "super::utils::list_config_default::<TaskDependencyConfiguration>"
    )]
    pub with: ListConfig<TaskDependencyConfiguration>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,

    #[serde(
        default = "default_true_if",
        alias = "if",
        skip_serializing_if = "is_default_true_if"
    )]
    pub enabled: TeraExprBoolean,

    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub interactive: bool,

    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub persistent: bool,

    #[serde(default)]
    pub env: TaskEnvConfiguration,

    /// Redaction policy for this task (`args` and `env`).
    #[serde(default)]
    pub redact: crate::RedactConfiguration,

    #[serde(default)]
    pub cache: CacheConfiguration,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_logs: Option<OutputLogsConfiguration>,

    #[serde(default)]
    pub meta: MetaConfiguration,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[garde(custom(validate_retry))]
    pub retry: Option<RetryConfiguration>,
}

/// The former name of [`TaskConfiguration`], kept as a re-export for callers.
pub type TaskConfigurationLongForm = TaskConfiguration;

/// Deserialization mirror so [`TaskConfiguration`] can reject positional
/// sequences without recursing into its own `Deserialize` implementation.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TaskConfigurationObject {
    #[serde(default)]
    base: bool,
    #[serde(default)]
    extends: Option<SingleOrMany<String>>,
    #[serde(default, alias = "command")]
    exec: Option<CommandConfig>,
    #[serde(default)]
    retry_exec: Option<CommandConfig>,
    #[serde(default)]
    args: DictConfig<DynValue>,
    #[serde(
        default = "super::utils::list_config_default::<TaskDependencyConfiguration>"
    )]
    dependencies: ListConfig<TaskDependencyConfiguration>,
    #[serde(
        default = "super::utils::list_config_default::<TaskDependencyConfiguration>"
    )]
    with: ListConfig<TaskDependencyConfiguration>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default = "default_true_if", alias = "if")]
    enabled: TeraExprBoolean,
    #[serde(default)]
    interactive: bool,
    #[serde(default)]
    persistent: bool,
    #[serde(default)]
    env: TaskEnvConfiguration,
    #[serde(default)]
    redact: crate::RedactConfiguration,
    #[serde(default)]
    cache: CacheConfiguration,
    #[serde(default)]
    output_logs: Option<OutputLogsConfiguration>,
    #[serde(default)]
    meta: MetaConfiguration,
    #[serde(default)]
    retry: Option<RetryConfiguration>,
}

impl From<TaskConfigurationObject> for TaskConfiguration {
    fn from(value: TaskConfigurationObject) -> Self {
        Self {
            base: value.base,
            extends: value.extends,
            exec: value.exec,
            retry_exec: value.retry_exec,
            args: value.args,
            dependencies: value.dependencies,
            with: value.with,
            description: value.description,
            enabled: value.enabled,
            interactive: value.interactive,
            persistent: value.persistent,
            env: value.env,
            redact: value.redact,
            cache: value.cache,
            output_logs: value.output_logs,
            meta: value.meta,
            retry: value.retry,
        }
    }
}

impl<'de> Deserialize<'de> for TaskConfiguration {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct TaskConfigurationVisitor;

        impl<'de> serde::de::Visitor<'de> for TaskConfigurationVisitor {
            type Value = TaskConfiguration;

            fn expecting(
                &self,
                formatter: &mut std::fmt::Formatter,
            ) -> std::fmt::Result {
                formatter.write_str("a task configuration object")
            }

            fn visit_map<A>(self, map: A) -> Result<TaskConfiguration, A::Error>
            where
                A: serde::de::MapAccess<'de>,
            {
                TaskConfigurationObject::deserialize(
                    serde::de::value::MapAccessDeserializer::new(map),
                )
                .map(TaskConfiguration::from)
            }
        }

        deserializer.deserialize_map(TaskConfigurationVisitor)
    }
}

fn validate_retry(
    value: &Option<RetryConfiguration>,
    _ctx: &(),
) -> garde::Result {
    match value {
        Some(r) => r
            .check_layer()
            .map_err(|e| garde::Error::new(e.to_string())),
        None => Ok(()),
    }
}

#[inline(always)]
pub(crate) fn default_true_if() -> TeraExprBoolean {
    TeraExprBoolean::Boolean(true)
}

#[inline(always)]
fn is_default_true_if(value: &TeraExprBoolean) -> bool {
    matches!(value, TeraExprBoolean::Boolean(true))
}

impl Default for TaskConfiguration {
    fn default() -> Self {
        Self {
            base: false,
            extends: None,
            exec: None,
            retry_exec: None,
            dependencies: ListConfig::append(vec![]),
            description: None,
            args: DictConfig::default(),
            env: TaskEnvConfiguration::default(),
            redact: Default::default(),
            cache: CacheConfiguration::default(),
            output_logs: None,
            meta: MetaConfiguration::default(),
            enabled: default_true_if(),
            interactive: false,
            persistent: false,
            with: ListConfig::append(vec![]),
            retry: None,
        }
    }
}

#[derive(
    Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, Default,
)]
#[serde(deny_unknown_fields)]
pub struct TaskEnvConfiguration {
    #[serde(
        default,
        skip_serializing_if = "super::utils::dict_config_is_empty"
    )]
    pub vars: DictConfig<Replace<String>>,
}

impl TaskConfiguration {
    /// Resolve literal `::` references through the finalized task map.
    pub fn resolve_literal_task_keys(
        &mut self,
        own: &FinalizedProject,
        explicit: impl Fn(&str) -> Option<crate::TaskConfigurationMap>,
    ) {
        let empty_aliases = omni_core::TaskAliases::default();
        for reference in self
            .dependencies
            .as_vec_mut()
            .iter_mut()
            .chain(self.with.as_vec_mut())
        {
            match reference {
                crate::TaskDependencyConfiguration::OwnLiteral { task } => {
                    let mut value = crate::TaskDependencyConfiguration::OwnLiteral {
                        task: task.clone(),
                    };
                    value.resolve_literal_task_key(
                        &own.config.tasks,
                        &own.aliases,
                        |_| None,
                    );
                    *reference = value;
                }
                crate::TaskDependencyConfiguration::ExplicitProjectLiteral {
                    project,
                    task,
                } => {
                    let mut value =
                        crate::TaskDependencyConfiguration::ExplicitProjectLiteral {
                            project: project.clone(),
                            task: task.clone(),
                        };
                    if let Some(tasks) = explicit(project) {
                        value.resolve_literal_task_key(
                            &tasks,
                            &empty_aliases,
                            |_| None,
                        );
                    }
                    *reference = value;
                }
                crate::TaskDependencyConfiguration::UpstreamLiteral { task } => {
                    let mut value =
                        crate::TaskDependencyConfiguration::UpstreamLiteral {
                            task: task.clone(),
                        };
                    value.resolve_literal_task_key(
                        &own.config.tasks,
                        &own.aliases,
                        |_| None,
                    );
                    *reference = value;
                }
                _ => {}
            }
        }
    }

    pub fn into_task<E>(
        self,
        mut resolve_root: impl FnMut(
            &'static str,
            &ProjectRootId,
            &str,
            &TaskReferenceOrigin,
        ) -> Result<String, E>,
    ) -> Result<Task, E> {
        let TaskConfiguration {
            exec: command,
            retry_exec: retry_command,
            dependencies,
            description,
            enabled,
            interactive,
            persistent,
            with,
            retry,
            ..
        } = self;

        let mut lower =
            |field: &'static str,
             refs: ListConfig<TaskDependencyConfiguration>| {
                refs.into_vec()
                    .into_iter()
                    .map(|reference| {
                        reference.lower(|root, task, origin| {
                            resolve_root(field, root, task, origin)
                        })
                    })
                    .collect::<Result<Vec<_>, _>>()
            };
        let dependencies = lower("dependencies", dependencies)?;
        let with = lower("with", with)?;

        Ok(Task::new(
            command,
            retry_command,
            dependencies,
            description,
            enabled,
            interactive,
            persistent,
            with,
            retry.unwrap_or_default(),
        ))
    }

    /// Lower a task without a project catalog. Internal root references require
    /// [`TaskConfiguration::into_task`] with a resolver instead.
    pub fn get_task(&self, _name: &str) -> Result<Task, UnresolvedTaskRoot> {
        self.clone().into_task(|_, root, task, _| {
            Err(UnresolvedTaskRoot {
                root: root.clone(),
                task: task.to_owned(),
            })
        })
    }

    pub fn cache(&self) -> Option<&CacheConfiguration> {
        Some(&self.cache)
    }

    pub fn output_logs(&self) -> Option<&OutputLogsConfiguration> {
        self.output_logs.as_ref()
    }

    pub fn args(&self) -> Option<&DictConfig<DynValue>> {
        Some(&self.args)
    }

    pub fn redact(&self) -> Option<&crate::RedactConfiguration> {
        Some(&self.redact)
    }

    pub fn env(&self) -> Option<&TaskEnvConfiguration> {
        Some(&self.env)
    }

    pub fn meta(&self) -> Option<&MetaConfiguration> {
        Some(&self.meta)
    }
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error(
    "cannot lower internal reference to task `{task}` at project root `{root}` without a project catalog"
)]
pub struct UnresolvedTaskRoot {
    root: ProjectRootId,
    task: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shorthand_string_input_is_rejected() {
        assert!(
            serde_json::from_str::<TaskConfiguration>(r#""echo hi""#).is_err()
        );
    }

    #[test]
    fn shorthand_sequence_input_is_rejected() {
        for input in [r#"["echo", "hi"]"#, "[]", "[true]"] {
            assert!(
                serde_json::from_str::<TaskConfiguration>(input).is_err(),
                "{input}"
            );
        }
    }

    #[test]
    fn object_task_input_parses() {
        let task: TaskConfiguration =
            serde_json::from_str(r#"{"exec": "echo hi"}"#).unwrap();
        assert_eq!(task.exec, Some(CommandConfig::Shell("echo hi".into())));
    }

    #[test]
    fn duplicate_task_fields_are_rejected() {
        assert!(
            serde_json::from_str::<TaskConfiguration>(
                r#"{"exec":"echo first","exec":"echo second"}"#
            )
            .is_err()
        );
    }

    #[test]
    fn command_alias_parses() {
        let task: TaskConfiguration =
            serde_json::from_str(r#"{"command": "echo hi"}"#).unwrap();
        assert_eq!(task.exec, Some(CommandConfig::Shell("echo hi".into())));
    }

    #[test]
    fn lowering_without_a_catalog_rejects_an_internal_reference() {
        let root = ProjectRootId::new(
            omni_path_utils::WorkspacePath::parse("packages/shared").unwrap(),
        );
        let config = TaskConfiguration {
            with: ListConfig::append(vec![
                TaskDependencyConfiguration::ProjectRoot {
                    project_root: root.clone(),
                    task: "watch".into(),
                    origin: TaskReferenceOrigin {
                        task: "run".into(),
                        file: None,
                    },
                    plugin: None,
                },
            ]),
            ..Default::default()
        };
        assert_eq!(
            config.get_task("run"),
            Err(UnresolvedTaskRoot {
                root,
                task: "watch".into(),
            })
        );
    }

    #[test]
    fn task_holding_root_references_serializes_and_is_rejected_as_input() {
        let reference = |task: &str| TaskDependencyConfiguration::ProjectRoot {
            project_root: ProjectRootId::new(
                omni_path_utils::WorkspacePath::parse("packages/shared")
                    .unwrap(),
            ),
            task: task.into(),
            origin: TaskReferenceOrigin {
                task: "run".into(),
                file: None,
            },
            plugin: None,
        };
        let config = TaskConfiguration {
            dependencies: ListConfig::append(vec![reference("build")]),
            with: ListConfig::append(vec![reference("watch")]),
            ..Default::default()
        };
        let json = serde_json::to_string(&config).unwrap();
        assert!(json.contains("$internal_project_root"), "{json}");
        assert!(json.contains("build") && json.contains("watch"), "{json}");
        assert!(serde_json::from_str::<TaskConfiguration>(&json).is_err());
    }

    #[test]
    fn test_task_long_form_rejects_unknown_field() {
        let result = serde_json::from_str::<TaskConfiguration>(
            r#"{"exec": "echo hi", "bogus": 1}"#,
        );
        assert!(result.is_err());
    }

    #[test]
    fn test_task_env_rejects_unknown_field() {
        let result = serde_json::from_str::<TaskEnvConfiguration>(
            r#"{"vars": {}, "bogus": 1}"#,
        );
        assert!(result.is_err());
    }

    #[test]
    fn test_meta_configuration_accepts_arbitrary_keys() {
        // MetaConfiguration is a catch-all (#[serde(transparent)] over
        // DictConfig<DynValue>) and must accept arbitrary unknown keys.
        let result = serde_json::from_str::<MetaConfiguration>(
            r#"{"anything": 1, "custom_key": "value"}"#,
        );
        assert!(result.is_ok());
    }

    #[test]
    fn test_long_form_deserializes_base_and_single_extends() {
        let long: TaskConfiguration = serde_json::from_str(
            r#"{"exec": "echo hi", "base": true, "extends": "other"}"#,
        )
        .unwrap();

        assert!(long.base);
        assert_eq!(
            long.extends,
            Some(SingleOrMany::Single("other".to_string()))
        );
    }

    #[test]
    fn test_long_form_deserializes_extends_list() {
        let long: TaskConfiguration = serde_json::from_str(
            r#"{"exec": "echo hi", "extends": ["a", "b"]}"#,
        )
        .unwrap();

        assert!(!long.base);
        assert_eq!(
            long.extends,
            Some(SingleOrMany::Many(vec!["a".to_string(), "b".to_string()]))
        );
    }

    #[test]
    fn test_long_form_defaults_base_false_extends_none() {
        let long: TaskConfiguration =
            serde_json::from_str(r#"{"exec": "echo hi"}"#).unwrap();

        assert!(!long.base);
        assert_eq!(long.extends, None);
    }

    #[test]
    fn test_long_form_base_extends_round_trip() {
        let original = TaskConfiguration {
            base: true,
            extends: Some(SingleOrMany::Many(vec![
                "a".to_string(),
                "b".to_string(),
            ])),
            exec: Some(CommandConfig::Shell("echo hi".to_string())),
            ..Default::default()
        };

        let json = serde_json::to_string(&original).unwrap();
        let round_tripped: TaskConfiguration =
            serde_json::from_str(&json).unwrap();

        assert_eq!(original, round_tripped);
    }
}
