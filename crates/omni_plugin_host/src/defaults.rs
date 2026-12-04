//! P04.4 standard host-managed `defaults`.
//!
//! The activation `defaults` surface is deliberately narrow: task-cache
//! enablement and the `key.files`/`key.env` additive baselines. Outputs and
//! every other field are rejected, as are plain lists, bare patterns and every
//! operator except `append`. The baseline is host-owned: it is inserted beneath
//! the activation's emitted cache values and can only be replaced or removed by
//! a later authored applied/explicit layer.

use std::str::FromStr;
use std::sync::Arc;

use config_utils::{ListConfig, Presence, Replace};
use omni_config_types::MergeSingleOrMany;
use omni_configurations::{
    CacheKeyLayer, CacheLayer, ContributorId, DeclarationSource, EnabledDecl,
    EnabledScope, Origin, ProjectLayer, TaskLayer,
};
use omni_glob_config::MergeGlobLayer;
use omni_plugin::PathPattern;
use omni_types::OmniPath;
use serde_json::Value;

/// The typed activation `defaults` surface.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ActivationDefaults {
    pub enabled: Option<bool>,
    pub files: Option<DefaultsGlobs>,
    pub env: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DefaultsGlobs {
    pub include: Option<Vec<OmniPath>>,
    pub exclude: Option<Vec<OmniPath>>,
}

/// A defaults payload that is outside the supported surface.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct DefaultsError {
    pub message: String,
}

impl DefaultsError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

/// Parse the opaque workspace `defaults` value into the narrow surface.
pub fn parse_defaults(
    value: &Value,
) -> Result<ActivationDefaults, DefaultsError> {
    let mut defaults = ActivationDefaults::default();
    let object = value
        .as_object()
        .ok_or_else(|| DefaultsError::new("`defaults` must be an object"))?;
    let mut tasks = None;
    for (key, value) in object {
        match key.as_str() {
            "tasks" => tasks = Some(value),
            other => {
                return Err(DefaultsError::new(format!(
                    "unsupported `defaults` field `{other}`"
                )));
            }
        }
    }
    let Some(tasks) = tasks else {
        return Ok(defaults);
    };
    let tasks = tasks.as_object().ok_or_else(|| {
        DefaultsError::new("`defaults.tasks` must be an object")
    })?;
    for (key, value) in tasks {
        if key != "cache" {
            return Err(DefaultsError::new(format!(
                "unsupported `defaults.tasks` field `{key}`"
            )));
        }
        let cache = value.as_object().ok_or_else(|| {
            DefaultsError::new("`defaults.tasks.cache` must be an object")
        })?;
        for (key, value) in cache {
            match key.as_str() {
                "enabled" => {
                    defaults.enabled = Some(value.as_bool().ok_or_else(|| {
                        DefaultsError::new(
                            "`defaults.tasks.cache.enabled` must be a boolean",
                        )
                    })?);
                }
                "key" => parse_key(value, &mut defaults)?,
                other => {
                    return Err(DefaultsError::new(format!(
                        "unsupported `defaults.tasks.cache` field `{other}`"
                    )));
                }
            }
        }
    }
    Ok(defaults)
}

fn parse_key(
    value: &Value,
    defaults: &mut ActivationDefaults,
) -> Result<(), DefaultsError> {
    let key = value.as_object().ok_or_else(|| {
        DefaultsError::new("`defaults.tasks.cache.key` must be an object")
    })?;
    for (key, value) in key {
        match key.as_str() {
            "files" => defaults.files = Some(parse_files(value)?),
            "env" => defaults.env = Some(parse_env(value)?),
            other => {
                return Err(DefaultsError::new(format!(
                    "unsupported `defaults.tasks.cache.key` field `{other}`"
                )));
            }
        }
    }
    Ok(())
}

fn parse_env(value: &Value) -> Result<Vec<String>, DefaultsError> {
    let object = value.as_object().ok_or_else(|| {
        DefaultsError::new(
            "`defaults.tasks.cache.key.env` must use the `append` envelope; a plain list is not accepted",
        )
    })?;
    let mut append = None;
    for (key, value) in object {
        if key != "append" {
            return Err(DefaultsError::new(format!(
                "forbidden defaults operator `{key}` for `key.env`; only `append` is accepted"
            )));
        }
        let list = value.as_array().ok_or_else(|| {
            DefaultsError::new(
                "`defaults.tasks.cache.key.env.append` must be a list",
            )
        })?;
        let mut names = Vec::with_capacity(list.len());
        for name in list {
            let name = name.as_str().ok_or_else(|| {
                DefaultsError::new(
                    "`defaults.tasks.cache.key.env` entries must be strings",
                )
            })?;
            if name.is_empty() || name.contains('\0') {
                return Err(DefaultsError::new(
                    "`defaults.tasks.cache.key.env` entries must not be empty or contain NUL",
                ));
            }
            names.push(name.to_owned());
        }
        append = Some(names);
    }
    append.ok_or_else(|| {
        DefaultsError::new(
            "`defaults.tasks.cache.key.env` must use the `append` envelope",
        )
    })
}

fn parse_files(value: &Value) -> Result<DefaultsGlobs, DefaultsError> {
    let object = value.as_object().ok_or_else(|| {
        DefaultsError::new(
            "`defaults.tasks.cache.key.files` must be an object; a bare pattern or plain list is not accepted",
        )
    })?;
    if object.contains_key("append") && object.len() == 1 {
        return Ok(DefaultsGlobs {
            include: Some(parse_append(object["append"].clone())?),
            exclude: None,
        });
    }
    let mut globs = DefaultsGlobs::default();
    for (key, value) in object {
        match key.as_str() {
            "include" | "exclude" => {
                let side = parse_side(value).map_err(|_| {
                    DefaultsError::new(format!(
                        "`defaults.tasks.cache.key.files.{key}` must use the `append` envelope; a bare pattern or plain list is not accepted"
                    ))
                })?;
                if key == "include" {
                    globs.include = Some(side);
                } else {
                    globs.exclude = Some(side);
                }
            }
            other => {
                return Err(DefaultsError::new(format!(
                    "forbidden defaults operator `{other}` for `key.files`; only `append` is accepted"
                )));
            }
        }
    }
    Ok(globs)
}

fn parse_side(value: &Value) -> Result<Vec<OmniPath>, DefaultsError> {
    let object = value.as_object().ok_or_else(|| {
        DefaultsError::new(
            "a defaults glob side must use the `append` envelope",
        )
    })?;
    if object.len() != 1 {
        return Err(DefaultsError::new(
            "a defaults glob side must use the `append` envelope",
        ));
    }
    match object.get("append") {
        Some(append) => parse_append(append.clone()),
        None => Err(DefaultsError::new(
            "a defaults glob side must use the `append` envelope",
        )),
    }
}

fn parse_append(value: Value) -> Result<Vec<OmniPath>, DefaultsError> {
    let list = value.as_array().ok_or_else(|| {
        DefaultsError::new(
            "a defaults glob side must be an `append` list of rooted patterns",
        )
    })?;
    let mut paths = Vec::with_capacity(list.len());
    for pattern in list {
        let pattern = pattern.as_str().ok_or_else(|| {
            DefaultsError::new("defaults glob entries must be strings")
        })?;
        let parsed = PathPattern::parse(pattern).map_err(|error| {
            DefaultsError::new(format!(
                "invalid defaults pattern `{pattern}`: {error}; paths must be rooted at `@project/` or `@workspace/`"
            ))
        })?;
        let omni = OmniPath::from_str(parsed.as_str()).map_err(|error| {
            DefaultsError::new(format!(
                "invalid defaults pattern `{pattern}`: {error}"
            ))
        })?;
        paths.push(omni);
    }
    Ok(paths)
}

/// Insert the activation's baseline into the layer it inferred.
///
/// `inferred_task_keys` are the qualified task keys this activation emitted.
/// The enablement declarations travel beside the layer; the file/env entries
/// are prepended to each inferred task's cache so a plugin emitted value cannot
/// remove a baseline lockfile or environment input.
pub fn apply_activation_defaults(
    layer: &mut ProjectLayer,
    activation: &str,
    inferred_task_keys: &[String],
    defaults: &ActivationDefaults,
) -> Vec<EnabledDecl> {
    let origin = defaults_origin(activation);
    let mut enabled = Vec::new();
    if let Some(value) = defaults.enabled {
        for key in inferred_task_keys {
            enabled.push(EnabledDecl {
                scope: EnabledScope::Task(key.clone()),
                value,
                origin: Arc::clone(&origin),
            });
        }
    }
    if defaults.files.is_none() && defaults.env.is_none() {
        return enabled;
    }
    let Some(tasks) = layer.tasks.as_value_mut() else {
        return enabled;
    };
    for key in inferred_task_keys {
        let Some(TaskLayer::Normal(declarations)) =
            tasks.as_map_mut().get_mut(key)
        else {
            continue;
        };
        let Some(task) = declarations.first_task_mut() else {
            continue;
        };
        if task.cache.is_absent() {
            task.cache = Presence::Value(CacheLayer::default());
        }
        let cache = task.cache.as_value_mut().expect("cache inserted");
        if let Some(files) = &defaults.files {
            inject_files(cache, files);
        }
        if let Some(env) = &defaults.env {
            inject_env(cache, env);
        }
    }
    enabled
}

fn defaults_origin(activation: &str) -> Arc<Origin> {
    Arc::new(Origin::new(
        DeclarationSource::ActivationDefaults {
            id: ContributorId::new(activation),
        },
        OmniPath::default(),
    ))
}

fn inject_files(cache: &mut CacheLayer, files: &DefaultsGlobs) {
    let baseline_include = files.include.clone().unwrap_or_default();
    let baseline_exclude = files.exclude.clone().unwrap_or_default();
    if baseline_include.is_empty() && baseline_exclude.is_empty() {
        return;
    }
    if cache.key.is_absent() {
        cache.key = Presence::Value(CacheKeyLayer::default());
    }
    let key = cache.key.as_value_mut().expect("cache key inserted");
    let (mut include, exclude) = split_glob_sides(&key.files);
    include.splice(0..0, baseline_include);
    let mut exclude = exclude.unwrap_or_default();
    exclude.splice(0..0, baseline_exclude);
    key.files = Presence::Value(MergeGlobLayer::IncludeAndExclude {
        include: if include.is_empty() {
            Presence::Absent
        } else {
            Presence::Value(MergeSingleOrMany::List(ListConfig::value(include)))
        },
        exclude: if exclude.is_empty() {
            Presence::Absent
        } else {
            Presence::Value(MergeSingleOrMany::List(ListConfig::value(exclude)))
        },
    });
}

fn split_glob_sides(
    globs: &Presence<MergeGlobLayer<OmniPath>>,
) -> (Vec<OmniPath>, Option<Vec<OmniPath>>) {
    match globs.as_value() {
        None => (Vec::new(), None),
        Some(MergeGlobLayer::IncludeAndExclude { include, exclude }) => {
            let include = include
                .as_value()
                .map(|side| side.clone().into_vec())
                .unwrap_or_default();
            let exclude = exclude
                .as_value()
                .map(|side| side.clone().into_vec())
                .unwrap_or_default();
            (include, (!exclude.is_empty()).then_some(exclude))
        }
        Some(MergeGlobLayer::Single(path)) => (vec![path.clone()], None),
        Some(MergeGlobLayer::Many(side)) => (side.clone().into_vec(), None),
    }
}

fn inject_env(cache: &mut CacheLayer, env: &[String]) {
    if env.is_empty() {
        return;
    }
    if cache.key.is_absent() {
        cache.key = Presence::Value(CacheKeyLayer::default());
    }
    let key = cache.key.as_value_mut().expect("cache key inserted");
    let mut names: Vec<String> = env.to_vec();
    if let Presence::Value(existing) = &key.env {
        for name in existing.as_vec() {
            if !names.iter().any(|current| current == name.as_ref()) {
                names.push(name.as_ref().clone());
            }
        }
    }
    key.env = Presence::Value(ListConfig::value(
        names.into_iter().map(Replace::new).collect::<Vec<_>>(),
    ));
}
