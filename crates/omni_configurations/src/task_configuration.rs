use config_utils::{DictConfig, DynValue, IntoInner, ListConfig, Replace};
use garde::Validate;
use merge::Merge;
use omni_command_config::CommandConfig;
use omni_config_types::{SingleOrMany, TeraExprBoolean};
use omni_core::Task;
use omni_path_utils::ProjectRootId;
use omni_retry_config::RetryConfiguration;
use omni_task_output_logs::OutputLogsConfiguration;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{CacheConfiguration, MetaConfiguration};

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
    pub exec: Option<Replace<CommandConfig>>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_exec: Option<Replace<CommandConfig>>,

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
    pub description: Option<Replace<String>>,

    #[serde(
        default = "default_if",
        alias = "if",
        skip_serializing_if = "Option::is_none"
    )]
    pub enabled: Option<TeraExprBoolean>,

    #[serde(
        default = "default_interactive",
        skip_serializing_if = "Option::is_none"
    )]
    pub interactive: Option<Replace<bool>>,

    #[serde(
        default = "default_persistent",
        skip_serializing_if = "Option::is_none"
    )]
    pub persistent: Option<Replace<bool>>,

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
    exec: Option<Replace<CommandConfig>>,
    #[serde(default)]
    retry_exec: Option<Replace<CommandConfig>>,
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
    description: Option<Replace<String>>,
    #[serde(default, alias = "if")]
    enabled: Option<TeraExprBoolean>,
    #[serde(default)]
    interactive: Option<Replace<bool>>,
    #[serde(default)]
    persistent: Option<Replace<bool>>,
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
fn default_if() -> Option<TeraExprBoolean> {
    None
}

#[inline(always)]
fn default_persistent() -> Option<Replace<bool>> {
    None
}

#[inline(always)]
fn default_interactive() -> Option<Replace<bool>> {
    None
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
            enabled: default_if(),
            interactive: default_interactive(),
            persistent: default_persistent(),
            with: ListConfig::append(vec![]),
            retry: None,
        }
    }
}

#[derive(
    Debug,
    Clone,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    JsonSchema,
    Merge,
    Default,
)]
#[serde(deny_unknown_fields)]
pub struct TaskEnvConfiguration {
    #[merge(strategy = merge::option::recurse)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vars: Option<DictConfig<Replace<String>>>,
}

impl TaskConfiguration {
    /// Lower this configuration into an executable [`Task`].
    /// The caller resolves root references against the finalized runnable
    /// projects, given the field (`dependencies` or `with`) and contributor.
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
            command.map(|x| x.into_inner()),
            retry_command.map(|x| x.into_inner()),
            dependencies,
            description.map(|e| e.into_inner()),
            enabled.unwrap_or(true.into()),
            interactive.map(|e| e.into_inner()).unwrap_or(false),
            persistent.map(|e| e.into_inner()).unwrap_or(false),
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

impl Merge for TaskConfiguration {
    fn merge(&mut self, other: Self) {
        let TaskConfiguration {
            base: b_base,
            extends: b_extends,
            dependencies: b_dep,
            exec: b_cmd,
            retry_exec: b_retry_cmd,
            description: b_desc,
            env: b_env,
            redact: b_redact,
            cache: b_cache,
            output_logs: b_output_logs,
            meta: b_meta,
            enabled: b_enabled,
            interactive: b_interactive,
            persistent: b_persistent,
            with: b_with,
            retry: b_retry,
            args: b_args,
        } = other;

        // `base` is a per-declaration structural marker ("is this block a
        // template?"), not inheritable data, so it is always replaced and never
        // inherited through `extends`. Inheriting it would make a concrete task
        // that extends a `base: true` template itself become a dropped template.
        self.base = b_base;
        // Unlike `base`, `extends` is inheritable: an overriding layer that omits
        // it (or sets it to null) must NOT clear the base's `extends`, otherwise
        // partially overriding a task (e.g. only to tweak an env var) silently
        // drops its inherited task extension. Only replace when the override
        // actually provides one, matching how `exec`/`enabled`/`description`/etc.
        // behave via `option::recurse`.
        config_utils::replace_if_some(&mut self.extends, b_extends);
        self.dependencies.merge(b_dep);
        merge::option::recurse(&mut self.exec, b_cmd);
        merge::option::recurse(&mut self.retry_exec, b_retry_cmd);
        merge::option::recurse(&mut self.description, b_desc);
        self.env.merge(b_env);
        self.redact.merge(b_redact);
        self.cache.merge(b_cache);
        merge::option::recurse(&mut self.output_logs, b_output_logs);
        self.meta.merge(b_meta);
        self.args.merge(b_args);
        merge::option::recurse(&mut self.enabled, b_enabled);
        merge::option::recurse(&mut self.interactive, b_interactive);
        merge::option::recurse(&mut self.persistent, b_persistent);
        self.with.merge(b_with);
        merge::option::recurse(&mut self.retry, b_retry);
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use omni_retry_config::ConfigDuration;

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
        assert_eq!(
            task.exec,
            Some(Replace::new(CommandConfig::Shell("echo hi".into())))
        );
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
        assert_eq!(
            task.exec,
            Some(Replace::new(CommandConfig::Shell("echo hi".into())))
        );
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
    fn test_merge_long_form() {
        let a_tdc = TaskDependencyConfiguration::Own {
            task: "task1".to_string(),
        };

        let mut a = TaskConfiguration {
            exec: Some(Replace::new(CommandConfig::Shell("a".to_string()))),
            dependencies: ListConfig::value(vec![a_tdc.clone()]),
            description: Some(Replace::new(String::from("a description"))),
            env: Default::default(),
            cache: Default::default(),
            meta: Default::default(),
            interactive: Some(Replace::new(false)),
            persistent: Some(Replace::new(true)),
            enabled: Some(true.into()),
            with: ListConfig::append(vec![]),
            retry: Some(RetryConfiguration {
                max_retries: Some(Replace::new(1)),
                base: Some(Replace::new(ConfigDuration(Duration::from_secs(
                    1,
                )))),
                ..Default::default()
            }),
            ..Default::default()
        };

        let b_tdc = TaskDependencyConfiguration::ExplicitProject {
            project: "project1".to_string(),
            task: "task2".to_string(),
        };

        let b = TaskConfiguration {
            exec: Some(Replace::new(CommandConfig::Shell("b".to_string()))),
            dependencies: ListConfig::append(vec![b_tdc.clone()]),
            description: None,
            env: Default::default(),
            cache: Default::default(),
            meta: Default::default(),
            interactive: Some(Replace::new(true)),
            persistent: Some(Replace::new(false)),
            enabled: None,
            with: ListConfig::append(vec![]),
            retry: Some(RetryConfiguration {
                max_retries: Some(Replace::new(3)),
                base: Some(Replace::new(ConfigDuration(Duration::from_secs(
                    2,
                )))),
                ..Default::default()
            }),
            ..Default::default()
        };

        a.merge(b);

        // Merging two configs normalizes each glob field into an explicit
        // include/exclude pair, so the merged cache is default-merged-default
        // rather than the bare default.
        let mut merged_cache = CacheConfiguration::default();
        merged_cache.merge(CacheConfiguration::default());

        assert_eq!(
            a,
            TaskConfiguration {
                exec: Some(Replace::new(CommandConfig::Shell("b".to_string()))),
                dependencies: ListConfig::append(vec![a_tdc, b_tdc]),
                description: Some(Replace::new(String::from("a description"))),
                env: Default::default(),
                cache: merged_cache,
                meta: Default::default(),
                interactive: Some(Replace::new(true)),
                persistent: Some(Replace::new(false)),
                enabled: Some(true.into()),
                with: ListConfig::append(vec![]),
                retry: Some(RetryConfiguration {
                    max_retries: Some(Replace::new(3)),
                    base: Some(Replace::new(ConfigDuration(
                        Duration::from_secs(2),
                    ))),
                    ..Default::default()
                }),
                ..Default::default()
            }
        );
    }

    #[test]
    fn test_merge_output_logs_per_facet() {
        use omni_task_output_logs::{
            LogsDisplay, OutputLogsConfiguration, OutputLogsSplit,
        };

        let mut a = TaskConfiguration {
            output_logs: Some(OutputLogsConfiguration::Uniform(
                LogsDisplay::Failed,
            )),
            ..Default::default()
        };

        let b = TaskConfiguration {
            output_logs: Some(OutputLogsConfiguration::Split(
                OutputLogsSplit {
                    new: Some(LogsDisplay::All),
                    cached: None,
                },
            )),
            ..Default::default()
        };

        a.merge(b);

        assert_eq!(
            a.output_logs().unwrap().normalized(),
            (Some(LogsDisplay::All), Some(LogsDisplay::Failed))
        );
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
    fn test_merge_extends_cleared_with_empty_list() {
        // An explicit empty list is the escape hatch to clear an inherited
        // `extends` (omission/null inherits instead).
        let mut a = TaskConfiguration {
            extends: Some(SingleOrMany::Single("x".to_string())),
            ..Default::default()
        };

        let b = TaskConfiguration {
            extends: Some(SingleOrMany::Many(vec![])),
            ..Default::default()
        };

        a.merge(b);

        assert_eq!(a.extends, Some(SingleOrMany::Many(vec![])));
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
            exec: Some(Replace::new(CommandConfig::Shell(
                "echo hi".to_string(),
            ))),
            ..Default::default()
        };

        let json = serde_json::to_string(&original).unwrap();
        let round_tripped: TaskConfiguration =
            serde_json::from_str(&json).unwrap();

        assert_eq!(original, round_tripped);
    }

    #[test]
    fn test_merge_extends_kept_when_override_omits() {
        // `extends` must survive when the overriding layer does not specify it,
        // so partially overriding a task never silently drops its inherited
        // task extension.
        let mut a = TaskConfiguration {
            base: true,
            extends: Some(SingleOrMany::Single("x".to_string())),
            ..Default::default()
        };

        let b = TaskConfiguration {
            base: false,
            extends: None,
            ..Default::default()
        };

        a.merge(b);

        // `base` is still replaced wholesale by the overriding layer.
        assert!(!a.base);
        // `extends` is retained because the override omitted it.
        assert_eq!(a.extends, Some(SingleOrMany::Single("x".to_string())));
    }

    #[test]
    fn test_merge_extends_replaced_when_override_present() {
        // When the override provides its own `extends`, it replaces the base's.
        let mut a = TaskConfiguration {
            extends: Some(SingleOrMany::Single("x".to_string())),
            ..Default::default()
        };

        let b = TaskConfiguration {
            extends: Some(SingleOrMany::Single("y".to_string())),
            ..Default::default()
        };

        a.merge(b);

        assert_eq!(a.extends, Some(SingleOrMany::Single("y".to_string())));
    }
}
