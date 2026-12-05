//! P04.2 canonical plugin-contribution lowering.
//!
//! P06 owns scheduling, validation and composition of canonical
//! [`omni_plugin::ProjectContribution`] values. This module turns one
//! activation's canonical contribution into the host's presence-aware
//! [`ProjectLayer`]. Plain plugin lists and maps become the host's resolved
//! `value` form (whole-value semantics); commands, cache, retry, output logs
//! and literal environment values are lowered field by field. Task keys are
//! qualified with the activation id here, after every contribution is settled.
//!
//! The lowered layer is not a raw contributor: [`crate::ComposedContribution`]
//! consumers hand it to [`omni_configurations::compose_ordered`], whose guard
//! accepts resolved plain forms and still rejects raw plugin operator
//! envelopes. `omni_configurations` never depends on `omni_plugin`.

use std::str::FromStr;
use std::sync::Arc;

use config_utils::{DictConfig, DynValue, ListConfig, Presence, Replace};
use omni_config_types::{MergeSingleOrMany, SingleOrMany};
use omni_configurations::{
    CacheKeyLayer, CacheLayer, ContributorId, EnabledDecl, EnabledScope,
    MetaConfiguration, Origin, OutputLogsLayer, OutputLogsSplitLayer,
    ProjectEnvLayer, ProjectLayer, TaskEnvLayer, TaskLayer, TaskLongFormLayer,
    TaskMap, TaskOutputLayer,
};
use omni_glob_config::MergeGlobLayer;
use omni_plugin::{
    CacheContribution, CacheKeyContribution, CacheOutputContribution, Globs,
    LocalTaskName, PathPattern, ProjectContribution, TaskContribution, TaskRef,
};
use omni_retry_config::RetryLayer;
use omni_types::{OmniPath, TaskReference};
use serde_json::Value;

/// One activation's validated contribution at one root.
#[derive(Debug, Clone, PartialEq)]
pub struct ActivationContribution {
    /// Effective activation id. P04.2 qualifies task names with this value.
    pub activation: String,
    /// Canonical manifest name. Publisher/ownership identity only; task
    /// scoping uses the effective `activation` id, not this name.
    pub canonical_name: String,
    pub contribution: ProjectContribution,
}

/// Contributions for one root in activation-list order, earlier first.
///
/// §7.3 composition uses the activation list, not dependency order or a stable
/// effective-id order. Tasks stay under their producer-local names until an
/// activation is lowered; lowering qualifies them after every contribution is
/// settled.
#[derive(Debug, Clone, PartialEq)]
pub struct ComposedContribution {
    pub root: omni_plugin::ProjectRootId,
    pub contributions: Vec<ActivationContribution>,
    /// Workspace-selected activation defaults, keyed by effective activation
    /// id. Applied at that activation's position before composition.
    pub defaults:
        std::collections::BTreeMap<String, crate::defaults::ActivationDefaults>,
    /// Workspace-selected apply layers, keyed by effective activation id.
    /// Replayed into that activation's contribution before combining.
    pub applied: std::collections::BTreeMap<
        String,
        Vec<omni_configurations::LoadedLayer>,
    >,
}

impl ComposedContribution {
    pub fn new(
        root: omni_plugin::ProjectRootId,
        contributions: Vec<ActivationContribution>,
    ) -> Self {
        Self {
            root,
            contributions,
            defaults: std::collections::BTreeMap::new(),
            applied: std::collections::BTreeMap::new(),
        }
    }

    pub fn with_applied(
        mut self,
        applied: std::collections::BTreeMap<
            String,
            Vec<omni_configurations::LoadedLayer>,
        >,
    ) -> Self {
        self.applied = applied;
        self
    }

    pub fn with_defaults(
        mut self,
        defaults: std::collections::BTreeMap<
            String,
            crate::defaults::ActivationDefaults,
        >,
    ) -> Self {
        self.defaults = defaults;
        self
    }
}

/// The P04.2 implementation supplied by the composition root.
///
/// It is generic rather than object-safe because the lowered host layer type is
/// not part of this crate. P06 never calls it; the seam exists so P04.2 and P08
/// can lower exactly what the host validated.
pub trait ContributionLowering {
    type Lowered;
    type Error;

    fn lower(
        &self,
        composed: &ComposedContribution,
    ) -> Result<Self::Lowered, Self::Error>;
}

/// One activation's contribution lowered to a host layer.
#[derive(Debug, Clone)]
pub struct LoweredActivation {
    pub activation: String,
    pub canonical_name: String,
    /// The canonical contribution this layer was lowered from.
    pub contribution: ProjectContribution,
    pub layer: ProjectLayer,
    /// Plugin-tier `cache.enabled` declarations. They travel beside the layer
    /// so a later whole `cache` replacement does not confuse them with the
    /// replayed cache object.
    pub enabled: Vec<EnabledDecl>,
    /// Project dependency references as workspace-local roots. They compose
    /// before explicit project names replace them and resolve to names later.
    pub project_root_dependencies: Presence<Option<Vec<omni_plugin::RootRef>>>,
    /// Raw local task names this activation inferred, in declaration order.
    pub local_tasks: Vec<String>,
}

/// A canonical contribution that cannot be lowered.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LoweringError {
    #[error(
        "activation `{activation}` contributed an invalid task name `{task}`: {message}"
    )]
    InvalidTaskName {
        activation: String,
        task: String,
        message: String,
    },
    #[error(
        "activation `{activation}` contributed task `{task}` with an invalid path `{path}`: {message}"
    )]
    InvalidPath {
        activation: String,
        task: String,
        path: String,
        message: String,
    },
    #[error(
        "activation `{activation}` contributed task `{task}` with an invalid command: {message}"
    )]
    InvalidCommand {
        activation: String,
        task: String,
        message: String,
    },
    #[error("activation `{activation}` contributed invalid output: {message}")]
    InvalidContribution { activation: String, message: String },
    #[error(
        "plugin output `{field}` contains a null value, which the host value model cannot represent"
    )]
    NullValue { field: &'static str },
}

/// Lower one activation's canonical contribution to a host layer.
///
/// `dir` is the effective project root: rooted `@project` paths in the lowered
/// layer must resolve against it, never against a plugin artifact.
pub fn lower_activation(
    contribution: &ActivationContribution,
    dir: &OmniPath,
) -> Result<LoweredActivation, LoweringError> {
    contribution.contribution.validate().map_err(|error| {
        LoweringError::InvalidContribution {
            activation: contribution.activation.clone(),
            message: error.to_string(),
        }
    })?;

    let activation = contribution.activation.as_str();
    let mut layer = ProjectLayer::default();
    let project = &contribution.contribution;

    if let Presence::Value(name) = &project.name
        && let Some(name) = name
    {
        layer.name = Presence::Value(name.clone());
    }
    layer.description = clear(project.description.clone());
    layer.env = lower_project_env(&project.env);
    layer.meta = lower_meta(&project.meta, "project.meta")?;
    layer.output_logs = lower_project_output_logs(&project.output_logs);
    let mut enabled = Vec::new();
    layer.cache = lower_cache(&project.cache, activation)?;
    let mut local_tasks = Vec::new();
    if let Presence::Value(Some(tasks)) = &project.tasks {
        let mut map = maps::Map::default();
        for (local, task) in tasks {
            let key = qualify_task(activation, local.as_str())?;
            let mut task_enabled = Vec::new();
            let lowered = lower_task(
                activation,
                local.as_str(),
                task,
                dir,
                &mut task_enabled,
            )?;
            map.insert(key, TaskLayer::normal(lowered));
            enabled.extend(task_enabled);
            local_tasks.push(local.as_str().to_owned());
        }
        layer.tasks = Presence::Value(TaskMap::value_with_profile(map));
    }

    let mut activation_enabled = Vec::new();
    if let Presence::Value(Some(cache)) = &project.cache
        && let Presence::Value(Some(value)) = &cache.enabled
    {
        activation_enabled.push(EnabledDecl {
            scope: EnabledScope::Project,
            value: *value,
            origin: contributor_origin(activation, dir),
        });
    }
    enabled.extend(activation_enabled);

    Ok(LoweredActivation {
        activation: contribution.activation.clone(),
        canonical_name: contribution.canonical_name.clone(),
        contribution: contribution.contribution.clone(),
        layer,
        enabled,
        project_root_dependencies: project.dependencies.clone(),
        local_tasks,
    })
}

/// The canonical task-map key of an activation-local task name.
pub fn qualify_task(
    activation: &str,
    local: &str,
) -> Result<String, LoweringError> {
    TaskReference::from_raw_components(
        false,
        None,
        Some(activation.to_owned()),
        local.to_owned(),
    )
    .map(|_| omni_configurations::scoped_task_key(activation, local))
    .map_err(|error| LoweringError::InvalidTaskName {
        activation: activation.to_owned(),
        task: local.to_owned(),
        message: error.to_string(),
    })
}

/// A canonical clear is relative to the activation's own contribution. The
/// lowered plugin layer is the lowest layer, so there is nothing below it to
/// clear: represent the clear as absence before the R09/R10 merge.
fn clear<T>(value: Presence<Option<T>>) -> Presence<Option<T>> {
    match value {
        Presence::Value(None) => Presence::Absent,
        other => other,
    }
}

fn display_task_name(
    activation: &str,
    local: &str,
) -> Result<String, LoweringError> {
    TaskReference::from_raw_components(
        false,
        None,
        Some(activation.to_owned()),
        local.to_owned(),
    )
    .map(|reference| reference.format())
    .map_err(|error| LoweringError::InvalidTaskName {
        activation: activation.to_owned(),
        task: local.to_owned(),
        message: error.to_string(),
    })
}

fn contributor_origin(activation: &str, dir: &OmniPath) -> Arc<Origin> {
    Arc::new(Origin::new(
        omni_configurations::DeclarationSource::contributor(
            ContributorId::new(activation),
        ),
        dir.clone(),
    ))
}

fn lower_project_env(
    env: &Presence<Option<omni_plugin::EnvVars>>,
) -> Presence<ProjectEnvLayer> {
    match env {
        Presence::Value(Some(env)) => {
            let vars = match &env.vars {
                Presence::Value(Some(vars)) => DictConfig::value(
                    vars.iter()
                        .map(|(k, v)| (k.clone(), Replace::new(v.clone())))
                        .collect(),
                ),
                Presence::Value(None) => {
                    DictConfig::value(maps::Map::default())
                }
                Presence::Absent => return Presence::Absent,
            };
            Presence::Value(ProjectEnvLayer {
                vars: Presence::Value(vars),
            })
        }
        Presence::Value(None) => Presence::Absent,
        Presence::Absent => Presence::Absent,
    }
}

fn lower_task_env(
    env: &Presence<Option<omni_plugin::EnvVars>>,
) -> Presence<TaskEnvLayer> {
    match env {
        Presence::Value(Some(env)) => {
            let vars = match &env.vars {
                Presence::Value(Some(vars)) => DictConfig::value(
                    vars.iter()
                        .map(|(k, v)| (k.clone(), Replace::new(v.clone())))
                        .collect(),
                ),
                Presence::Value(None) => {
                    DictConfig::value(maps::Map::default())
                }
                Presence::Absent => return Presence::Absent,
            };
            Presence::Value(TaskEnvLayer {
                vars: Presence::Value(vars),
            })
        }
        Presence::Value(None) => Presence::Absent,
        Presence::Absent => Presence::Absent,
    }
}

fn lower_meta(
    meta: &Presence<Option<std::collections::BTreeMap<String, Value>>>,
    field: &'static str,
) -> Result<Presence<MetaConfiguration>, LoweringError> {
    Ok(match meta {
        Presence::Value(Some(meta)) => {
            Presence::Value(MetaConfiguration::new(DictConfig::value(
                meta.iter()
                    .map(|(k, v)| {
                        dyn_value(v.clone(), field)
                            .map(|value| (k.clone(), value))
                    })
                    .collect::<Result<_, _>>()?,
            )))
        }
        Presence::Value(None) => Presence::Absent,
        Presence::Absent => Presence::Absent,
    })
}

fn lower_args(
    args: &Presence<Option<std::collections::BTreeMap<String, Value>>>,
) -> Result<Presence<DictConfig<DynValue>>, LoweringError> {
    Ok(match args {
        Presence::Value(Some(args)) => Presence::Value(DictConfig::value(
            args.iter()
                .map(|(k, v)| {
                    dyn_value(v.clone(), "task.args")
                        .map(|value| (k.clone(), value))
                })
                .collect::<Result<_, _>>()?,
        )),
        Presence::Value(None) => Presence::Absent,
        Presence::Absent => Presence::Absent,
    })
}

fn dyn_value(
    value: Value,
    field: &'static str,
) -> Result<DynValue, LoweringError> {
    Ok(match value {
        Value::Bool(value) => DynValue::Boolean(value),
        Value::Number(number) => match number.as_i64() {
            Some(value) => DynValue::Integer(value),
            None => DynValue::Float(number.as_f64().unwrap_or_default()),
        },
        Value::String(value) => DynValue::String(value),
        Value::Array(items) => DynValue::List(ListConfig::value(
            items
                .into_iter()
                .map(|item| dyn_value(item, field))
                .collect::<Result<_, _>>()?,
        )),
        Value::Object(map) => DynValue::Dict(DictConfig::value(
            map.into_iter()
                .map(|(k, v)| dyn_value(v, field).map(|value| (k, value)))
                .collect::<Result<_, _>>()?,
        )),
        Value::Null => return Err(LoweringError::NullValue { field }),
    })
}

fn lower_project_output_logs(
    logs: &Presence<Option<omni_plugin::OutputLogsContribution>>,
) -> Presence<Option<OutputLogsLayer>> {
    match logs {
        Presence::Value(Some(logs)) => {
            let split = OutputLogsSplitLayer {
                new: clear(logs.new),
                cached: clear(logs.cached),
            };
            if split.new.is_absent() && split.cached.is_absent() {
                Presence::Absent
            } else {
                Presence::Value(Some(OutputLogsLayer::Split(split)))
            }
        }
        Presence::Value(None) => Presence::Absent,
        Presence::Absent => Presence::Absent,
    }
}

fn lower_task_output_logs(
    logs: &Presence<Option<omni_plugin::OutputLogsContribution>>,
) -> Presence<Option<OutputLogsLayer>> {
    lower_project_output_logs(logs)
}

fn lower_retry(
    retry: &Presence<Option<omni_plugin::RetryContribution>>,
) -> Presence<Option<RetryLayer>> {
    match retry {
        Presence::Value(Some(retry)) => Presence::Value(Some(RetryLayer {
            max_retries: clear(retry.max_retries),
            strategy: clear(retry.strategy),
            base: clear(retry.base),
            max_delay: clear(retry.max_delay),
            jitter: clear(retry.jitter),
            step: clear(retry.step),
            factor: clear(retry.factor),
        })),
        Presence::Value(None) => Presence::Absent,
        Presence::Absent => Presence::Absent,
    }
}

fn lower_cache(
    cache: &Presence<Option<CacheContribution>>,
    activation: &str,
) -> Result<Presence<CacheLayer>, LoweringError> {
    Ok(match cache {
        Presence::Absent => Presence::Absent,
        Presence::Value(None) => Presence::Absent,
        Presence::Value(Some(cache)) => {
            let key = match &cache.key {
                Presence::Value(key) => Some(lower_cache_key(key, activation)?),
                Presence::Absent => None,
            };
            let output = match &cache.output {
                Presence::Value(output) => {
                    Some(lower_cache_output(output, activation)?)
                }
                Presence::Absent => None,
            };
            Presence::Value(CacheLayer {
                key: key.map(Presence::Value).unwrap_or(Presence::Absent),
                enabled: Presence::Absent,
                remote: Presence::Absent,
                output: output.map(Presence::Value).unwrap_or(Presence::Absent),
            })
        }
    })
}

fn lower_cache_key(
    key: &CacheKeyContribution,
    activation: &str,
) -> Result<CacheKeyLayer, LoweringError> {
    Ok(CacheKeyLayer {
        defaults: clear(key.defaults),
        env: match &key.env {
            Presence::Value(Some(env)) => Presence::Value(ListConfig::value(
                env.iter().map(|name| Replace::new(name.clone())).collect(),
            )),
            Presence::Value(None) => {
                Presence::Value(ListConfig::value(Vec::new()))
            }
            Presence::Absent => Presence::Absent,
        },
        files: lower_globs(&key.files, activation)?,
    })
}

fn lower_cache_output(
    output: &CacheOutputContribution,
    activation: &str,
) -> Result<TaskOutputLayer, LoweringError> {
    Ok(TaskOutputLayer {
        files: lower_globs(&output.files, activation)?,
        logs: match output.logs {
            Presence::Value(Some(logs)) => Presence::Value(logs),
            Presence::Value(None) | Presence::Absent => Presence::Absent,
        },
    })
}

fn lower_globs(
    globs: &Presence<Option<Globs>>,
    activation: &str,
) -> Result<Presence<MergeGlobLayer<OmniPath>>, LoweringError> {
    Ok(match globs {
        Presence::Absent => Presence::Absent,
        Presence::Value(None) => {
            Presence::Value(MergeGlobLayer::IncludeAndExclude {
                include: Presence::Value(MergeSingleOrMany::List(
                    ListConfig::value(Vec::new()),
                )),
                exclude: Presence::Value(MergeSingleOrMany::List(
                    ListConfig::value(Vec::new()),
                )),
            })
        }
        Presence::Value(Some(globs)) => {
            Presence::Value(MergeGlobLayer::IncludeAndExclude {
                include: lower_glob_side(&globs.include, activation)?,
                exclude: lower_glob_side(&globs.exclude, activation)?,
            })
        }
    })
}

fn lower_glob_side(
    side: &Presence<Vec<PathPattern>>,
    activation: &str,
) -> Result<Presence<MergeSingleOrMany<OmniPath>>, LoweringError> {
    match side {
        Presence::Absent => Ok(Presence::Absent),
        Presence::Value(patterns) => {
            let paths: Vec<OmniPath> = patterns
                .iter()
                .map(|pattern| {
                    OmniPath::<omni_types::Root>::from_str(pattern.as_str())
                        .map_err(|error| LoweringError::InvalidPath {
                            activation: activation.to_owned(),
                            task: String::new(),
                            path: pattern.as_str().to_owned(),
                            message: error.to_string(),
                        })
                })
                .collect::<Result<Vec<_>, _>>()?;
            Ok(Presence::Value(MergeSingleOrMany::List(ListConfig::value(
                paths,
            ))))
        }
    }
}

fn lower_task(
    activation: &str,
    local: &str,
    task: &TaskContribution,
    dir: &OmniPath,
    enabled: &mut Vec<EnabledDecl>,
) -> Result<TaskLongFormLayer, LoweringError> {
    let key = qualify_task(activation, local)?;
    if let Presence::Value(Some(cache)) = &task.cache
        && let Presence::Value(Some(value)) = &cache.enabled
    {
        enabled.push(EnabledDecl {
            scope: EnabledScope::Task(key.clone()),
            value: *value,
            origin: contributor_origin(activation, dir),
        });
    }
    let mut cache = lower_cache(&task.cache, activation)?;
    if let Presence::Value(Some(contribution)) = &task.cache
        && let Presence::Value(Some(value)) = &contribution.enabled
        && let Presence::Value(layer) = &mut cache
    {
        layer.enabled = Presence::Value(Some(*value));
    }

    Ok(TaskLongFormLayer {
        base: matches!(&task.base, Presence::Value(Some(true))),
        exec: match &task.exec {
            Presence::Value(Some(command)) => {
                Presence::Value(Some(command.clone().into()))
            }
            Presence::Value(None) | Presence::Absent => Presence::Absent,
        },
        retry_exec: match &task.retry_exec {
            Presence::Value(Some(command)) => {
                Presence::Value(Some(command.clone().into()))
            }
            Presence::Value(None) | Presence::Absent => Presence::Absent,
        },
        args: lower_args(&task.args)?,
        dependencies: lower_task_refs(&task.dependencies, activation, local)?,
        with: lower_task_refs(&task.with, activation, local)?,
        description: clear(task.description.clone()),
        enabled: match &task.enabled {
            Presence::Value(Some(value)) => Presence::Value(value.clone()),
            Presence::Value(None) | Presence::Absent => Presence::Absent,
        },
        interactive: match task.interactive {
            Presence::Value(Some(value)) => Presence::Value(value),
            Presence::Value(None) | Presence::Absent => Presence::Absent,
        },
        persistent: match task.persistent {
            Presence::Value(Some(value)) => Presence::Value(value),
            Presence::Value(None) | Presence::Absent => Presence::Absent,
        },
        extends: lower_extends(&task.extends, activation)?,
        env: lower_task_env(&task.env),
        cache,
        meta: lower_meta(&task.meta, "task.meta")?,
        output_logs: lower_task_output_logs(&task.output_logs),
        retry: lower_retry(&task.retry),
        ..Default::default()
    })
}

fn lower_extends(
    extends: &Presence<Option<Vec<LocalTaskName>>>,
    activation: &str,
) -> Result<Presence<SingleOrMany<String>>, LoweringError> {
    match extends {
        Presence::Value(Some(items)) => {
            let qualified = items
                .iter()
                .map(|item| display_task_name(activation, item.as_str()))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(Presence::Value(SingleOrMany::Many(qualified)))
        }
        Presence::Value(None) => Ok(Presence::Absent),
        Presence::Absent => Ok(Presence::Absent),
    }
}

fn lower_task_refs(
    refs: &Presence<Option<Vec<TaskRef>>>,
    activation: &str,
    local: &str,
) -> Result<
    Presence<ListConfig<omni_configurations::TaskDependencyConfiguration>>,
    LoweringError,
> {
    let Some(refs) = refs.as_value() else {
        return Ok(Presence::Absent);
    };
    let Some(refs) = refs else {
        return Ok(Presence::Value(ListConfig::value(Vec::new())));
    };
    let lowered = refs
        .iter()
        .map(|task_ref| lower_task_ref(task_ref, activation, local))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Presence::Value(ListConfig::value(lowered)))
}

fn lower_task_ref(
    task_ref: &TaskRef,
    activation: &str,
    local: &str,
) -> Result<omni_configurations::TaskDependencyConfiguration, LoweringError> {
    use omni_configurations::TaskDependencyConfiguration as Dep;
    Ok(match task_ref {
        TaskRef::Own { task } => {
            validate_local(activation, task.as_str())?;
            Dep::ScopedOwn {
                plugin: activation.to_owned(),
                task: task.as_str().to_owned(),
            }
        }
        TaskRef::Upstream { task } => {
            validate_local(activation, task.as_str())?;
            Dep::ScopedUpstream {
                plugin: activation.to_owned(),
                task: task.as_str().to_owned(),
            }
        }
        TaskRef::ProjectRoot { project_root, task } => {
            validate_local(activation, task.as_str())?;
            Dep::ProjectRoot {
                project_root: omni_path_utils::ProjectRootId::new(
                    project_root.clone().into_utils_workspace_path(),
                ),
                task: task.as_str().to_owned(),
                origin: omni_configurations::TaskReferenceOrigin {
                    task: display_task_name(activation, local)?,
                    file: None,
                },
                plugin: Some(activation.to_owned()),
            }
        }
    })
}

fn validate_local(activation: &str, task: &str) -> Result<(), LoweringError> {
    if task.is_empty() || task.contains('\0') {
        return Err(LoweringError::InvalidTaskName {
            activation: activation.to_owned(),
            task: task.to_owned(),
            message: "a task name must not be empty or contain NUL".to_owned(),
        });
    }
    Ok(())
}

/// Deterministic helper for tests: the project-root references a contribution
/// declares, in order. Explicit project names live in `layer.dependencies`.
pub fn project_root_dependencies(
    contribution: &ActivationContribution,
) -> Vec<String> {
    contribution
        .contribution
        .dependencies
        .as_value()
        .and_then(|deps| deps.as_ref())
        .into_iter()
        .flat_map(|deps| deps.iter())
        .map(|root| root.project_root.as_str().to_owned())
        .collect()
}

/// Command lowering is fallible only when a native caller builds a
/// non-representable host command; canonical plugin commands always lower.
pub type PluginFieldOverride = omni_configurations::FieldOverride;
