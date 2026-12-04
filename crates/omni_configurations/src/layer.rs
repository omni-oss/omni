//! Presence-aware configuration layers.
//!
//! A layer mirrors a configuration file as written: every field is optional,
//! so an omitted field is distinguishable from one set to its default, and the
//! original `append`/`prepend`/`replace`/`merge` operators are kept for replay.
//! Layers apply no defaults and enforce no required fields (such as the project
//! name); that happens when composed layers are finalized.
//!
//! Merging layers follows the same per-field rules as the eager types, with an
//! omitted field contributing nothing. A field whose eager type is optional
//! keeps three states: omitted (`Absent`), explicit `null` (`Value(None)`) and
//! a value (`Value(Some(_))`). An explicit `null` clears earlier declarations
//! within the composed layer chain; non-nullable fields reject it. `base` is a
//! per-declaration marker, so the later layer's value always replaces the
//! earlier one, as for [`crate::ProjectConfiguration`].

use std::path::Path;
use std::sync::Arc;

use config_utils::{
    DictConfig, DictConfigProfile, DuplicateKeyPolicy, DynValue, ListConfig,
    MergeDecision, Presence, Replace,
};
use enum_map::EnumMap;
use merge::Merge;
use omni_command_config::CommandConfig;
use omni_config_types::{SingleOrMany, TeraExprBoolean};
use omni_core::TaskAliases;
use omni_glob_config::MergeGlobLayer;
use omni_retry_config::RetryLayer;
use omni_task_output_logs::{
    LogsDisplay, OutputLogsConfiguration, OutputLogsSplit,
};
use omni_types::{OmniPath, Root, TaskReference};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use system_traits::FsReadAsync;

use crate::{
    CONFIGURED_TASK_CACHE_ENABLED_FALLBACK, CacheConfiguration, CacheEnabled,
    CacheEnabledSource, CacheKeyConfiguration, CacheScope, ContributorId,
    DeclarationSource, Declared, FieldOverride, FieldPath, LayerId,
    LoadConfigError, MetaConfiguration, Origin, OverrideLocation, OverrideTier,
    ProjectConfiguration, ProjectEnvConfiguration, ProjectInferenceLayer,
    RedactConfiguration, TaskConfiguration, TaskConfigurationLongForm,
    TaskDependencyConfiguration, TaskEnvConfiguration, TaskOutputConfiguration,
    Tracked, apply_tracked, resolve_plugin_tier, utils,
};

#[derive(
    Debug, Clone, Default, PartialEq, Serialize, Deserialize, Merge, JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct TaskOutputLayer {
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    #[merge(strategy = config_utils::presence::merge_present)]
    pub files: Presence<MergeGlobLayer<OmniPath>>,

    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    #[merge(strategy = config_utils::presence::replace_present)]
    pub logs: Presence<bool>,
}

#[derive(
    Debug, Clone, Default, PartialEq, Serialize, Deserialize, Merge, JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct CacheKeyLayer {
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    #[merge(strategy = config_utils::presence::replace_nullable)]
    pub defaults: Presence<Option<bool>>,

    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    #[merge(strategy = config_utils::presence::merge_present)]
    pub env: Presence<ListConfig<Replace<String>>>,

    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    #[merge(strategy = config_utils::presence::merge_present)]
    pub files: Presence<MergeGlobLayer<OmniPath>>,
}

#[derive(
    Debug, Clone, Default, PartialEq, Serialize, Deserialize, Merge, JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct CacheLayer {
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    #[merge(strategy = config_utils::presence::merge_present)]
    pub key: Presence<CacheKeyLayer>,

    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    #[merge(strategy = config_utils::presence::replace_nullable)]
    pub enabled: Presence<Option<bool>>,

    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    #[merge(strategy = config_utils::presence::replace_nullable)]
    pub remote: Presence<Option<bool>>,

    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    #[merge(strategy = config_utils::presence::merge_present)]
    pub output: Presence<TaskOutputLayer>,
}

#[derive(
    Debug, Clone, Default, PartialEq, Serialize, Deserialize, Merge, JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct ProjectEnvLayer {
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    #[merge(strategy = config_utils::presence::merge_present)]
    pub vars: Presence<DictConfig<Replace<String>>>,
}

/// The layering counterpart of [`TaskEnvConfiguration`]. Vars are normalized
/// to the same non-optional dictionary as the project's.
#[derive(
    Debug, Clone, Default, PartialEq, Serialize, Deserialize, Merge, JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct TaskEnvLayer {
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    #[merge(strategy = config_utils::presence::merge_present)]
    pub vars: Presence<DictConfig<Replace<String>>>,
}

impl TaskEnvLayer {
    pub fn into_config(self) -> TaskEnvConfiguration {
        TaskEnvConfiguration {
            vars: self.vars.into_value().unwrap_or_default(),
        }
    }
}

/// The layering counterpart of [`OutputLogsConfiguration`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputLogsLayer {
    /// Applies to both facets.
    Uniform(LogsDisplay),
    /// Per-facet declaration.
    Split(OutputLogsSplitLayer),
}

#[derive(
    Debug,
    Clone,
    Copy,
    Default,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    Merge,
    JsonSchema,
)]
pub struct OutputLogsSplitLayer {
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    #[merge(strategy = config_utils::presence::replace_nullable)]
    pub new: Presence<Option<LogsDisplay>>,
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    #[merge(strategy = config_utils::presence::replace_nullable)]
    pub cached: Presence<Option<LogsDisplay>>,
}

impl OutputLogsLayer {
    pub fn is_empty(&self) -> bool {
        match self {
            Self::Uniform(_) => false,
            Self::Split(split) => {
                split.new.is_absent() && split.cached.is_absent()
            }
        }
    }

    fn to_split_layer(self) -> OutputLogsSplitLayer {
        match self {
            Self::Uniform(display) => OutputLogsSplitLayer {
                new: Presence::Value(Some(display)),
                cached: Presence::Value(Some(display)),
            },
            Self::Split(split) => split,
        }
    }

    /// The only layer-to-eager conversion.
    pub fn into_config(self) -> OutputLogsConfiguration {
        match self {
            Self::Uniform(display) => OutputLogsConfiguration::Uniform(display),
            Self::Split(split) => {
                OutputLogsConfiguration::Split(OutputLogsSplit {
                    new: split.new.into_value().flatten(),
                    cached: split.cached.into_value().flatten(),
                })
            }
        }
    }
}

impl Serialize for OutputLogsLayer {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        match self {
            Self::Uniform(display) => display.serialize(serializer),
            Self::Split(split) => split.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for OutputLogsLayer {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        serde_untagged::UntaggedEnumVisitor::new()
            .string(|s| {
                serde_json::from_value::<LogsDisplay>(
                    serde_json::Value::String(s.to_owned()),
                )
                .map(Self::Uniform)
                .map_err(serde::de::Error::custom)
            })
            .map(|map| map.deserialize().map(Self::Split))
            .deserialize(deserializer)
    }
}

impl schemars::JsonSchema for OutputLogsLayer {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "OutputLogsLayer".into()
    }

    fn json_schema(
        generator: &mut schemars::SchemaGenerator,
    ) -> schemars::Schema {
        schemars::json_schema!({
            "oneOf": [
                generator.subschema_for::<LogsDisplay>(),
                generator.subschema_for::<OutputLogsSplitLayer>(),
            ]
        })
    }
}

impl Merge for OutputLogsLayer {
    fn merge(&mut self, other: Self) {
        let mut base = self.to_split_layer();
        base.merge(other.to_split_layer());
        *self = Self::Split(base);
    }
}

/// Deserialize an optional output-logs layer, normalizing an empty split
/// (`{}`) to absence so it neither contributes nor masks.
fn deserialize_output_logs_layer<'de, D>(
    deserializer: D,
) -> Result<Presence<Option<OutputLogsLayer>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<OutputLogsLayer>::deserialize(deserializer)?;
    Ok(match value {
        None => Presence::Value(None),
        Some(layer) if layer.is_empty() => Presence::Absent,
        Some(layer) => Presence::Value(Some(layer)),
    })
}

#[derive(
    Debug, Clone, Default, PartialEq, Serialize, Deserialize, Merge, JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct RedactLayer {
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    #[merge(strategy = config_utils::presence::replace_nullable)]
    pub mode: Presence<Option<crate::RedactMode>>,
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    #[merge(strategy = config_utils::presence::merge_nullable)]
    pub args: Presence<Option<RedactPolicyLayer>>,
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    #[merge(strategy = config_utils::presence::merge_nullable)]
    pub inputs: Presence<Option<RedactPolicyLayer>>,
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    #[merge(strategy = config_utils::presence::merge_nullable)]
    pub env: Presence<Option<RedactPolicyLayer>>,
}

impl RedactLayer {
    /// The only layer-to-eager conversion.
    pub fn into_config(self) -> RedactConfiguration {
        RedactConfiguration {
            mode: self.mode.into_value().flatten(),
            args: self.args.into_value().flatten().map(|p| p.into_config()),
            inputs: self.inputs.into_value().flatten().map(|p| p.into_config()),
            env: self.env.into_value().flatten().map(|p| p.into_config()),
        }
    }
}

/// The layering counterpart of [`crate::RedactPolicyConfiguration`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RedactPolicyLayer {
    /// Shorthand: names added to `only`. Never changes `all`.
    Only(Vec<String>),
    Detailed(RedactPolicyDetailLayer),
}

#[derive(
    Debug,
    Clone,
    Default,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    Merge,
    JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct RedactPolicyDetailLayer {
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    #[merge(strategy = config_utils::presence::replace_nullable)]
    pub all: Presence<Option<bool>>,
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    #[merge(strategy = merge_redact_names)]
    pub only: Presence<Vec<String>>,
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    #[merge(strategy = merge_redact_names)]
    pub except: Presence<Vec<String>>,
}

fn merge_redact_names(
    left: &mut Presence<Vec<String>>,
    right: Presence<Vec<String>>,
) {
    if let Presence::Value(from) = right {
        match left {
            Presence::Absent => *left = Presence::Value(from),
            Presence::Value(into) => {
                for value in from {
                    if !into.contains(&value) {
                        into.push(value);
                    }
                }
            }
        }
    }
}

impl RedactPolicyLayer {
    fn into_detail_layer(self) -> RedactPolicyDetailLayer {
        match self {
            Self::Only(only) => RedactPolicyDetailLayer {
                all: Presence::Absent,
                only: Presence::Value(only),
                except: Presence::Absent,
            },
            Self::Detailed(detail) => detail,
        }
    }

    /// The only layer-to-eager conversion.
    pub fn into_config(self) -> crate::RedactPolicyConfiguration {
        match self {
            Self::Only(only) => crate::RedactPolicyConfiguration::Only(only),
            Self::Detailed(detail) => {
                crate::RedactPolicyConfiguration::Detailed(
                    crate::RedactPolicyDetail {
                        all: detail.all.into_value().flatten(),
                        only: detail.only.into_value().unwrap_or_default(),
                        except: detail.except.into_value().unwrap_or_default(),
                    },
                )
            }
        }
    }
}

impl Serialize for RedactPolicyLayer {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        match self {
            Self::Only(only) => only.serialize(serializer),
            Self::Detailed(detail) => detail.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for RedactPolicyLayer {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        serde_untagged::UntaggedEnumVisitor::new()
            .seq(|seq| seq.deserialize().map(Self::Only))
            .map(|map| map.deserialize().map(Self::Detailed))
            .deserialize(deserializer)
    }
}

impl schemars::JsonSchema for RedactPolicyLayer {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "RedactPolicyLayer".into()
    }

    fn json_schema(
        generator: &mut schemars::SchemaGenerator,
    ) -> schemars::Schema {
        schemars::json_schema!({
            "oneOf": [
                generator.subschema_for::<Vec<String>>(),
                generator.subschema_for::<RedactPolicyDetailLayer>(),
            ]
        })
    }
}

impl Merge for RedactPolicyLayer {
    fn merge(&mut self, other: Self) {
        let mut base =
            std::mem::replace(self, Self::Only(Vec::new())).into_detail_layer();
        base.merge(other.into_detail_layer());
        *self = Self::Detailed(base);
    }
}

fn default_true() -> bool {
    true
}

fn is_true(value: &bool) -> bool {
    *value
}

#[derive(
    Debug, Clone, PartialEq, Serialize, Deserialize, Merge, JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct TaskLongFormLayer {
    /// Whether a higher layer's declaration of the same task composes with
    /// earlier declarations. Absence and `true` are equivalent; `false` either
    /// starts a fresh entry or, with no other field, suppresses it. Layer-only:
    /// it is consumed during composition and never reaches a finalized task.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    #[merge(strategy = config_utils::replace)]
    pub inherit: bool,

    /// A structural marker. `false` and absence are equivalent, so it never
    /// counts as a field that makes `inherit: false` a fresh task.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[merge(strategy = config_utils::replace)]
    pub base: bool,

    /// `extends` is the one optional field that does not gain a `null`-clear
    /// syntax: omission inherits and `[]` clears.
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    #[merge(strategy = config_utils::presence::replace_present)]
    pub extends: Presence<SingleOrMany<String>>,

    #[serde(
        default,
        alias = "command",
        skip_serializing_if = "Presence::is_absent"
    )]
    #[merge(strategy = config_utils::presence::replace_nullable)]
    pub exec: Presence<Option<CommandConfig>>,

    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    #[merge(strategy = config_utils::presence::replace_nullable)]
    pub retry_exec: Presence<Option<CommandConfig>>,

    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    #[merge(strategy = config_utils::presence::merge_present)]
    pub args: Presence<DictConfig<DynValue>>,

    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    #[merge(strategy = config_utils::presence::merge_present)]
    pub dependencies: Presence<ListConfig<TaskDependencyConfiguration>>,

    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    #[merge(strategy = config_utils::presence::merge_present)]
    pub with: Presence<ListConfig<TaskDependencyConfiguration>>,

    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    #[merge(strategy = config_utils::presence::replace_nullable)]
    pub description: Presence<Option<String>>,

    #[serde(
        default,
        alias = "if",
        skip_serializing_if = "Presence::is_absent"
    )]
    #[merge(strategy = config_utils::presence::replace_present)]
    pub enabled: Presence<TeraExprBoolean>,

    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    #[merge(strategy = config_utils::presence::replace_present)]
    pub interactive: Presence<bool>,

    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    #[merge(strategy = config_utils::presence::replace_present)]
    pub persistent: Presence<bool>,

    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    #[merge(strategy = config_utils::presence::merge_present)]
    pub env: Presence<TaskEnvLayer>,

    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    #[merge(strategy = config_utils::presence::merge_present)]
    pub redact: Presence<RedactLayer>,

    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    #[merge(strategy = config_utils::presence::merge_present)]
    pub cache: Presence<CacheLayer>,

    #[serde(
        default,
        skip_serializing_if = "Presence::is_absent",
        deserialize_with = "deserialize_output_logs_layer"
    )]
    #[merge(strategy = config_utils::presence::merge_nullable)]
    pub output_logs: Presence<Option<OutputLogsLayer>>,

    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    #[merge(strategy = config_utils::presence::merge_present)]
    pub meta: Presence<MetaConfiguration>,

    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    #[merge(strategy = config_utils::presence::merge_nullable)]
    pub retry: Presence<Option<RetryLayer>>,
}

impl Default for TaskLongFormLayer {
    fn default() -> Self {
        Self {
            inherit: true,
            base: false,
            extends: Presence::Absent,
            exec: Presence::Absent,
            retry_exec: Presence::Absent,
            args: Presence::Absent,
            dependencies: Presence::Absent,
            with: Presence::Absent,
            description: Presence::Absent,
            enabled: Presence::Absent,
            interactive: Presence::Absent,
            persistent: Presence::Absent,
            env: Presence::Absent,
            redact: Presence::Absent,
            cache: Presence::Absent,
            output_logs: Presence::Absent,
            meta: Presence::Absent,
            retry: Presence::Absent,
        }
    }
}

impl TaskLongFormLayer {
    /// Whether this declaration sets any field besides the `inherit` marker.
    fn has_fields_beyond_inherit(&self) -> bool {
        self.base
            || self.extends.is_value()
            || self.exec.is_value()
            || self.retry_exec.is_value()
            || self.args.is_value()
            || self.dependencies.is_value()
            || self.with.is_value()
            || self.description.is_value()
            || self.enabled.is_value()
            || self.interactive.is_value()
            || self.persistent.is_value()
            || self.env.is_value()
            || self.redact.is_value()
            || self.cache.is_value()
            || self.output_logs.is_value()
            || self.meta.is_value()
            || self.retry.is_value()
    }
}

/// One declaration of a task and where it came from.
#[derive(Debug, Clone, PartialEq)]
struct Declaration {
    task: Arc<TaskLongFormLayer>,
    origin: Arc<Origin>,
}

/// The ordered declarations of a composed task. The graphs can share immutable
/// declarations when they clone an extension closure. A short form that
/// joins a composition carries no origin of its own yet: it declares no
/// tracked field.
#[derive(Debug, Clone, PartialEq)]
pub struct TaskDeclarations(Vec<Declaration>);

impl Merge for TaskDeclarations {
    fn merge(&mut self, other: Self) {
        self.0.extend(other.0);
    }
}

impl TaskDeclarations {
    fn one(task: Box<TaskLongFormLayer>, origin: Arc<Origin>) -> Self {
        Self(vec![Declaration {
            task: Arc::from(task),
            origin,
        }])
    }

    pub(crate) fn base(&self) -> bool {
        self.0.last().is_some_and(|d| d.task.base)
    }

    /// Whether any declaration of this task came from an ordered contributor.
    pub fn has_contributor_origin(&self) -> bool {
        self.0.iter().any(|declaration| {
            declaration.origin.source.contributor_id().is_some()
        })
    }

    pub(crate) fn extends(&self) -> Option<&SingleOrMany<String>> {
        self.0.iter().rev().find_map(|d| d.task.extends.as_value())
    }

    fn len(&self) -> usize {
        self.0.len()
    }

    fn inherit_mode(&self) -> InheritMode {
        if self.len() == 1 {
            inherit_mode(self.first_task().expect("one declaration"))
        } else {
            InheritMode::Merge
        }
    }

    fn normalize_inherit(&mut self) {
        for declaration in self.iter_mut() {
            Arc::make_mut(&mut declaration.task).inherit = true;
        }
    }

    pub fn first_task(&self) -> Option<&TaskLongFormLayer> {
        self.0.first().map(|declaration| declaration.task.as_ref())
    }

    pub fn first_task_mut(&mut self) -> Option<&mut TaskLongFormLayer> {
        self.0
            .first_mut()
            .map(|declaration| Arc::make_mut(&mut declaration.task))
    }

    fn iter_mut(&mut self) -> impl Iterator<Item = &mut Declaration> {
        self.0.iter_mut()
    }

    fn fold(
        self,
        mut visit: impl FnMut(&TaskLongFormLayer, &Arc<Origin>),
    ) -> TaskLongFormLayer {
        let mut task = TaskLongFormLayer::default();
        for Declaration {
            task: declared,
            origin,
        } in self.0
        {
            let mut declared = Arc::unwrap_or_clone(declared);
            // The marker is consumed by composition; a folded task is already
            // final-shaped data and never carries an active `inherit`.
            declared.inherit = true;
            visit(&declared, &origin);
            task.merge(declared);
        }
        task
    }
}

/// An authored task entry: a normal task object or an alias object.
///
/// This is the serde/schema type for files. Task declarations are object-only;
/// anything else is an ordinary serde type error.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum TaskInput {
    Task(Box<TaskLongFormLayer>),
    Alias(TaskAliasLayer),
}

impl schemars::JsonSchema for TaskInput {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "TaskInput".into()
    }

    fn json_schema(
        generator: &mut schemars::SchemaGenerator,
    ) -> schemars::Schema {
        let task = generator.subschema_for::<TaskLongFormLayer>();
        let alias = generator.subschema_for::<TaskAliasLayer>();
        schemars::json_schema!({
            "oneOf": [task, alias]
        })
    }
}

impl TaskInput {
    fn into_layer(self) -> TaskLayer {
        match self {
            TaskInput::Task(task) => TaskLayer::Normal(TaskDeclarations::one(
                task,
                Arc::new(Origin::unattributed()),
            )),
            TaskInput::Alias(alias) => TaskLayer::Alias(alias),
        }
    }
}

/// A map that first yields an already-read key, then continues with the rest.
struct PeekedMap<'de, A: serde::de::MapAccess<'de>> {
    first: Option<String>,
    rest: A,
    _marker: std::marker::PhantomData<&'de ()>,
}

impl<'de, A: serde::de::MapAccess<'de>> serde::de::MapAccess<'de>
    for PeekedMap<'de, A>
{
    type Error = A::Error;

    fn next_key_seed<K>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, Self::Error>
    where
        K: serde::de::DeserializeSeed<'de>,
    {
        use serde::de::IntoDeserializer as _;
        match self.first.take() {
            Some(key) => {
                seed.deserialize(key.into_deserializer()).map(Some).map_err(
                    |e: serde::de::value::Error| serde::de::Error::custom(e),
                )
            }
            None => self.rest.next_key_seed(seed),
        }
    }

    fn next_value_seed<V>(&mut self, seed: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::DeserializeSeed<'de>,
    {
        self.rest.next_value_seed(seed)
    }
}

impl<'de> Deserialize<'de> for TaskInput {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct TaskInputVisitor;

        impl<'de> serde::de::Visitor<'de> for TaskInputVisitor {
            type Value = TaskInput;

            fn expecting(
                &self,
                formatter: &mut std::fmt::Formatter,
            ) -> std::fmt::Result {
                formatter.write_str("a task object or alias object")
            }

            fn visit_map<A>(self, mut map: A) -> Result<TaskInput, A::Error>
            where
                A: serde::de::MapAccess<'de>,
            {
                use serde::de::Error as _;
                let Some(first) = map.next_key::<String>()? else {
                    return TaskLongFormLayer::deserialize(
                        serde::de::value::MapAccessDeserializer::new(map),
                    )
                    .map(|task| TaskInput::Task(Box::new(task)));
                };
                if first == "alias" {
                    let target: String = map.next_value()?;
                    if let Some(other) = map.next_key::<String>()? {
                        return Err(A::Error::custom(format!(
                            "an alias entry holds only `alias`, found `{other}` beside it"
                        )));
                    }
                    return Ok(TaskInput::Alias(TaskAliasLayer {
                        alias: target,
                    }));
                }
                let peeked = PeekedMap {
                    first: Some(first),
                    rest: map,
                    _marker: std::marker::PhantomData,
                };
                TaskLongFormLayer::deserialize(
                    serde::de::value::MapAccessDeserializer::new(peeked),
                )
                .map(|task| TaskInput::Task(Box::new(task)))
            }
        }

        deserializer.deserialize_map(TaskInputVisitor)
    }
}

/// A composed task entry. A normal entry always holds one or more ordered
/// declarations; an alias names another task instead.
#[derive(Debug, Clone, PartialEq)]
pub enum TaskLayer {
    Normal(TaskDeclarations),
    /// Another name for a canonical task, not a task of its own: `{ alias:
    /// <target> }`. It is never a normal task, so it cannot also carry task
    /// settings.
    Alias(TaskAliasLayer),
}

/// The target of a [`TaskLayer::Alias`], carrying no task settings. The target
/// is a same-project reference in the shared reference grammar, decoded when the
/// composed project's alias index is built.
#[derive(
    Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct TaskAliasLayer {
    /// The task this name stands for. Write `\#`, `\:` and `\\` for a literal
    /// `#`, `:` and `\` in the task name.
    pub alias: String,
}

impl TaskLayer {
    /// Build a normal task declaration from an already lowered layer. The
    /// declaration is unattributed until a [`LoadedLayer`] composition gives
    /// it an origin.
    pub fn normal(task: TaskLongFormLayer) -> Self {
        Self::Normal(TaskDeclarations::one(
            Box::new(task),
            Arc::new(Origin::unattributed()),
        ))
    }

    /// Every normal declaration of this task, in composition order.
    pub(crate) fn long_forms(&self) -> Vec<&TaskLongFormLayer> {
        match self {
            TaskLayer::Normal(declarations) => declarations
                .0
                .iter()
                .map(|declaration| declaration.task.as_ref())
                .collect(),
            TaskLayer::Alias(_) => Vec::new(),
        }
    }

    /// Every normal declaration of this task, mutably.
    pub fn declarations_mut(&mut self) -> Vec<&mut TaskLongFormLayer> {
        self.long_forms_mut()
    }

    /// Every normal declaration of this task, mutably.
    fn long_forms_mut(&mut self) -> Vec<&mut TaskLongFormLayer> {
        match self {
            TaskLayer::Normal(declarations) => declarations
                .iter_mut()
                .map(|declaration| Arc::make_mut(&mut declaration.task))
                .collect(),
            TaskLayer::Alias(_) => Vec::new(),
        }
    }

    /// Whether this authored entry starts fresh or suppresses an earlier task.
    pub(crate) fn resets_inheritance(&self) -> bool {
        matches!(
            self,
            TaskLayer::Normal(declarations)
                if declarations.len() == 1
                    && !declarations
                        .first_task()
                        .expect("one declaration")
                        .inherit
        )
    }

    /// Resolve this task to a long-form layer without applying inherited
    /// project settings. An alias has no long form.
    pub fn into_long_form(self, _name: &str) -> Option<TaskLongFormLayer> {
        self.into_declarations()
            .map(|declarations| declarations.fold(|_, _| {}))
    }

    pub(crate) fn into_declarations(self) -> Option<TaskDeclarations> {
        match self {
            TaskLayer::Normal(declarations) => Some(declarations),
            TaskLayer::Alias(_) => None,
        }
    }

    pub(crate) fn needs_extension_resolution(&self) -> bool {
        match self {
            Self::Normal(task) => task.base() || task.extends().is_some(),
            Self::Alias(_) => false,
        }
    }

    /// Attribute declarations that composition has not attributed yet.
    fn attribute(&mut self, origin: &Arc<Origin>) {
        if let TaskLayer::Normal(declarations) = self {
            for declaration in declarations.iter_mut() {
                if declaration.origin.as_ref() == &Origin::unattributed() {
                    declaration.origin = Arc::clone(origin);
                }
            }
        }
    }
}

impl Serialize for TaskLayer {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        match self {
            TaskLayer::Alias(alias) => alias.serialize(serializer),
            TaskLayer::Normal(declarations) => {
                if declarations.len() != 1 {
                    return Err(serde::ser::Error::custom(
                        "a composed task with several declarations has no authored form",
                    ));
                }
                declarations
                    .first_task()
                    .expect("one declaration")
                    .serialize(serializer)
            }
        }
    }
}

impl<'de> Deserialize<'de> for TaskLayer {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        TaskInput::deserialize(deserializer).map(TaskInput::into_layer)
    }
}

impl schemars::JsonSchema for TaskLayer {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "TaskLayer".into()
    }

    fn json_schema(
        generator: &mut schemars::SchemaGenerator,
    ) -> schemars::Schema {
        <TaskInput as schemars::JsonSchema>::json_schema(generator)
    }
}

/// The task-map profile: key-aware entry merge, task-key decoding, duplicate
/// rejection and the authored task schema.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TaskMapProfile;

/// The project's tasks and aliases.
pub type TaskMap = DictConfig<TaskLayer, TaskMapProfile>;

impl DictConfigProfile<TaskLayer> for TaskMapProfile {
    fn merge_entry(
        _key: &str,
        base: Option<&mut TaskLayer>,
        incoming: TaskLayer,
    ) -> MergeDecision<TaskLayer> {
        match incoming {
            TaskLayer::Alias(alias) => match base {
                Some(existing) => {
                    *existing = TaskLayer::Alias(alias);
                    MergeDecision::Keep
                }
                None => MergeDecision::Replace(TaskLayer::Alias(alias)),
            },
            TaskLayer::Normal(mut declarations) => {
                match declarations.inherit_mode() {
                    InheritMode::Suppress => MergeDecision::Remove,
                    InheritMode::Fresh => {
                        declarations.normalize_inherit();
                        MergeDecision::Replace(TaskLayer::Normal(declarations))
                    }
                    InheritMode::Merge => {
                        declarations.normalize_inherit();
                        match base {
                            Some(TaskLayer::Normal(existing)) => {
                                existing.merge(declarations);
                                MergeDecision::Keep
                            }
                            Some(existing @ TaskLayer::Alias(_)) => {
                                *existing = TaskLayer::Normal(declarations);
                                MergeDecision::Keep
                            }
                            None => MergeDecision::Replace(TaskLayer::Normal(
                                declarations,
                            )),
                        }
                    }
                }
            }
        }
    }

    fn prepare_base(map: &mut maps::Map<String, TaskLayer>) {
        *map = resolve_task_entry_map(std::mem::take(map));
    }

    fn decode_key(key: String) -> Result<String, String> {
        decode_declaration_key(&key)
    }

    fn duplicate_key_policy() -> DuplicateKeyPolicy {
        DuplicateKeyPolicy::Reject
    }

    fn duplicate_key_error(first: &str, key: &str, normalized: &str) -> String {
        format!(
            "task keys `{first}` and `{key}` both name the task `{normalized}`"
        )
    }

    fn envelope_error(operator: &str, siblings: &[String]) -> String {
        format!(
            "`{operator}` must be the only key of a tasks operator object, found {} beside it",
            siblings.join(", ")
        )
    }

    fn value_error_context(key: &str, error: String) -> String {
        format!("task `{key}`: {error}")
    }

    fn schema_name() -> Option<std::borrow::Cow<'static, str>> {
        Some("TaskMap".into())
    }

    fn schema(
        generator: &mut schemars::SchemaGenerator,
    ) -> Option<schemars::Schema> {
        Some(tasks_schema(generator))
    }
}

/// The single entry-kind transition a higher task map makes over a lower one.
#[derive(Debug, Clone, PartialEq, Eq)]
enum TaskMapEffect {
    None,
    Replace {
        entries: Vec<(String, TaskEntryEffect)>,
    },
    Entries(Vec<(String, TaskEntryEffect)>),
}

impl TaskMapEffect {
    fn retains(&self, scope: &EnabledScope) -> bool {
        match (self, scope) {
            (TaskMapEffect::Replace { .. }, EnabledScope::Project) => true,
            (TaskMapEffect::Replace { .. }, EnabledScope::Task(_)) => false,
            (TaskMapEffect::Entries(entries), EnabledScope::Task(name)) => {
                !entries.iter().any(|(affected, _)| affected == name)
            }
            _ => true,
        }
    }

    fn entries(&self) -> &[(String, TaskEntryEffect)] {
        match self {
            TaskMapEffect::None => &[],
            TaskMapEffect::Replace { entries }
            | TaskMapEffect::Entries(entries) => entries,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TaskEntryEffect {
    Reset,
    Suppress,
    Alias,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InheritMode {
    Merge,
    Fresh,
    Suppress,
}

fn inherit_mode(task: &TaskLongFormLayer) -> InheritMode {
    if task.inherit {
        InheritMode::Merge
    } else if task.has_fields_beyond_inherit() {
        InheritMode::Fresh
    } else {
        InheritMode::Suppress
    }
}

fn task_entry_effects(
    tasks: &maps::Map<String, TaskLayer>,
) -> Vec<(String, TaskEntryEffect)> {
    tasks
        .iter()
        .filter_map(|(name, task)| match task {
            TaskLayer::Alias(_) => Some((name.clone(), TaskEntryEffect::Alias)),
            TaskLayer::Normal(declarations) if declarations.len() == 1 => {
                match inherit_mode(
                    declarations.first_task().expect("one declaration"),
                ) {
                    InheritMode::Merge => None,
                    InheritMode::Fresh => {
                        Some((name.clone(), TaskEntryEffect::Reset))
                    }
                    InheritMode::Suppress => {
                        Some((name.clone(), TaskEntryEffect::Suppress))
                    }
                }
            }
            TaskLayer::Normal(_) => None,
        })
        .collect()
}

fn task_map_effect(tasks: Option<&TaskMap>) -> TaskMapEffect {
    let Some(tasks) = tasks else {
        return TaskMapEffect::None;
    };
    let entries = task_entry_effects(tasks.as_map());
    if tasks.is_replace() {
        return TaskMapEffect::Replace { entries };
    }
    if entries.is_empty() {
        TaskMapEffect::None
    } else {
        TaskMapEffect::Entries(entries)
    }
}

fn log_task_directives(
    effect: &TaskMapEffect,
    source: &DeclarationSource,
    dir: &OmniPath,
) {
    for (task, entry) in effect.entries() {
        match entry {
            TaskEntryEffect::Reset => tracing::debug!(
                task = task.as_str(),
                source = ?source,
                dir = %dir,
                "task declaration starts fresh"
            ),
            TaskEntryEffect::Suppress => tracing::debug!(
                task = task.as_str(),
                source = ?source,
                dir = %dir,
                "task declaration suppresses the task"
            ),
            TaskEntryEffect::Alias => {}
        }
    }
}

fn resolve_task_map(tasks: TaskMap) -> TaskMap {
    let replace = tasks.is_replace();
    let merge = tasks.is_merge();
    let map = resolve_task_entry_map(tasks.into_map());
    if replace {
        TaskMap::replace_with_profile(map)
    } else if merge {
        TaskMap::merge_with_profile(map)
    } else {
        TaskMap::value_with_profile(map)
    }
}

fn resolve_task_entry_map(
    map: maps::Map<String, TaskLayer>,
) -> maps::Map<String, TaskLayer> {
    let mut resolved = maps::Map::default();
    for (name, task) in map {
        match task {
            TaskLayer::Alias(alias) => {
                resolved.insert(name, TaskLayer::Alias(alias));
            }
            TaskLayer::Normal(mut declarations) => {
                if matches!(declarations.inherit_mode(), InheritMode::Suppress)
                {
                    continue;
                }
                declarations.normalize_inherit();
                resolved.insert(name, TaskLayer::Normal(declarations));
            }
        }
    }
    resolved
}

/// Merge a task map with presence semantics.
///
/// An absent incoming map is not a no-op: it resolves the accumulated base
/// again, which drops stale suppression entries (the R09.1 re-merge rule). A
/// present incoming map merges normally.
fn merge_task_map_present(
    base: &mut Presence<TaskMap>,
    other: Presence<TaskMap>,
) {
    match other {
        Presence::Absent => {
            if let Presence::Value(current) = base {
                let resolved = resolve_task_map(std::mem::replace(
                    current,
                    TaskMap::value_with_profile(maps::Map::default()),
                ));
                *current = resolved;
            }
        }
        Presence::Value(other) => match base {
            Presence::Absent => {
                *base = Presence::Value(resolve_task_map(other));
            }
            Presence::Value(base) => base.merge(other),
        },
    }
}

#[derive(
    Debug, Clone, Default, PartialEq, Serialize, Deserialize, Merge, JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct ProjectLayer {
    /// A structural marker. `false` and absence are equivalent.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[merge(strategy = config_utils::replace)]
    pub base: bool,

    /// `extends` is the one optional field that does not gain a `null`-clear
    /// syntax: omission inherits and `[]` clears.
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    #[merge(strategy = config_utils::presence::replace_present)]
    pub extends: Presence<SingleOrMany<OmniPath>>,

    /// Inference controls of the concrete file. Plain `replace` merge on the
    /// presence is deliberate: the descendant layer's value, including an
    /// absent value, wins, so a base's controls are never inherited
    /// (RFC 0024 §7.1).
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    #[merge(strategy = config_utils::replace)]
    pub inference: Presence<ProjectInferenceLayer>,

    /// Required only once layers are finalized, not when one is parsed.
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    #[merge(strategy = config_utils::presence::replace_present)]
    pub name: Presence<String>,

    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    #[merge(strategy = config_utils::presence::replace_nullable)]
    pub description: Presence<Option<String>>,

    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    #[merge(strategy = config_utils::presence::merge_present)]
    pub dependencies: Presence<ListConfig<Replace<String>>>,

    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    #[merge(strategy = config_utils::presence::merge_present)]
    pub env: Presence<ProjectEnvLayer>,

    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    #[merge(strategy = config_utils::presence::merge_present)]
    pub cache: Presence<CacheLayer>,

    #[serde(
        default,
        skip_serializing_if = "Presence::is_absent",
        deserialize_with = "deserialize_output_logs_layer"
    )]
    #[merge(strategy = config_utils::presence::merge_nullable)]
    pub output_logs: Presence<Option<OutputLogsLayer>>,

    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    #[merge(strategy = config_utils::presence::merge_present)]
    pub meta: Presence<MetaConfiguration>,

    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    #[merge(strategy = config_utils::presence::merge_present)]
    pub redact: Presence<RedactLayer>,

    /// The project's tasks and aliases, keyed by declaration key (the shared
    /// reference grammar: `\#`, `\:`, `\\` and `\^` write literal characters).
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    #[schemars(with = "TaskMap")]
    #[merge(strategy = merge_task_map_present)]
    pub tasks: Presence<TaskMap>,
}

/// Internal prefix for an authored literal task name that looks qualified.
///
/// It keeps `frontend\:\:build` distinct from the scoped key for
/// `frontend::build` without changing ordinary unqualified names.
const LITERAL_TASK_PREFIX: &str = "\0L\0";
const SCOPED_TASK_PREFIX: &str = "\0S\0";

/// The internal key for a literal unqualified task name.
pub fn literal_task_key(task: &str) -> String {
    format!("{LITERAL_TASK_PREFIX}{task}")
}

/// Split an internal literal task key into its raw unqualified name.
pub fn literal_task_key_parts(key: &str) -> Option<&str> {
    key.strip_prefix(LITERAL_TASK_PREFIX)
}

/// The internal task-map key for an activation-scoped local name.
///
/// NUL cannot occur in a validated task name, so it is a collision-free
/// separator between the activation and the raw local name. The key is
/// converted to the canonical public spelling at finalization; keeping the
/// internal form distinct lets a literal unqualified task name containing `::`
/// coexist with an activation-scoped task.
pub fn scoped_task_key(plugin: &str, task: &str) -> String {
    format!("{SCOPED_TASK_PREFIX}{plugin}\0{task}")
}

/// Split an internal scoped task key into its activation and raw local name.
pub fn scoped_task_key_parts(key: &str) -> Option<(&str, &str)> {
    let rest = key.strip_prefix(SCOPED_TASK_PREFIX)?;
    rest.split_once('\0')
}

/// The canonical public spelling of a task-map key.
pub fn display_task_key(key: &str) -> String {
    if let Some(task) = literal_task_key_parts(key) {
        return task.to_owned();
    }
    match scoped_task_key_parts(key) {
        Some((plugin, task)) => TaskReference::from_raw_components(
            false,
            None,
            Some(plugin.to_owned()),
            task.to_owned(),
        )
        .map(|reference| reference.format())
        .unwrap_or_else(|_| key.to_owned()),
        None => key.to_owned(),
    }
}

/// The canonical task-map key a same-project reference spells.
///
/// Unqualified names keep their raw spelling. A scoped name uses the internal
/// NUL-separated key so it never collides with a literal name.
pub(crate) fn canonical_task_key(reference: &TaskReference) -> String {
    match reference.plugin() {
        Some(plugin) => scoped_task_key(plugin, reference.task()),
        None if reference.task().contains("::") => {
            literal_task_key(reference.task())
        }
        None => reference.task().to_owned(),
    }
}

/// The raw task name a declaration key spells.
pub(crate) fn decode_declaration_key(key: &str) -> Result<String, String> {
    use omni_types::{ReferenceSurface, TaskReference};
    // Empty and NUL names are rejected with their own diagnostic when the
    // workspace loads, which names the project.
    if key.is_empty() || key.contains('\0') {
        return Ok(key.to_owned());
    }
    let literal = || {
        TaskReference::own(key)
            .map(|reference| reference.format())
            .unwrap_or_else(|_| key.to_owned())
    };
    let reference = TaskReference::parse(key).map_err(|e| {
        format!(
            "invalid task name `{key}`: {e}; write `{}` for a task literally named `{key}`",
            literal()
        )
    })?;
    reference
        .validate_for(ReferenceSurface::DeclarationKey)
        .map_err(|e| {
            format!(
                "invalid task name `{key}`: {e}; write `{}` for a task literally named `{key}`",
                literal()
            )
        })?;
    Ok(canonical_task_key(&reference))
}

/// The authored `tasks` shape: task objects and alias objects by name, with
/// `merge` or `replace` as the sole key of an operator object. A task literally
/// named `merge` or `replace` needs an explicit outer envelope.
fn tasks_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
    let task = generator.subschema_for::<TaskInput>();
    schemars::json_schema!({
        "description": "Tasks and aliases by name. Every task value is an object; `merge` or `replace` as the only key of this object is an operator.",
        "anyOf": [
            {
                "type": "object",
                "properties": {
                    "merge": { "type": "object", "additionalProperties": task.clone() }
                },
                "required": ["merge"],
                "additionalProperties": false
            },
            {
                "type": "object",
                "properties": {
                    "replace": { "type": "object", "additionalProperties": task.clone() }
                },
                "required": ["replace"],
                "additionalProperties": false
            },
            {
                "type": "object",
                "properties": {
                    "merge": { "not": {} },
                    "replace": { "not": {} }
                },
                "additionalProperties": task
            }
        ]
    })
}

impl CacheLayer {
    /// Resolve `@project` glob patterns against a layer's own directory.
    fn resolve_project_paths(&mut self, bases: &EnumMap<Root, &Path>) {
        let globs = self
            .key
            .as_value_mut()
            .into_iter()
            .filter_map(|key| key.files.as_value_mut())
            .chain(
                self.output
                    .as_value_mut()
                    .into_iter()
                    .filter_map(|output| output.files.as_value_mut()),
            );
        for glob in globs {
            for path in glob.iter_mut() {
                if path.is_rooted(Root::Project) {
                    path.resolve_in_place(bases);
                }
            }
        }
    }
}

impl ProjectLayer {
    /// Parse one configuration file into a layer, without defaults or any
    /// required field.
    #[allow(clippy::result_large_err)]
    pub async fn load<'a>(
        path: impl Into<&'a Path>,
        sys: &(impl FsReadAsync + Send + Sync),
    ) -> Result<Self, LoadConfigError> {
        let path = path.into();
        utils::fs::load_config_async(path, sys).await
    }

    /// Resolve the layer's `@project` cache glob patterns against the
    /// directory of the file it was read from. This is a per-layer origin: it
    /// stays with the layer when it is composed into another project.
    pub fn resolve_origin_paths(&mut self, bases: &EnumMap<Root, &Path>) {
        for cache in self.authored_cache_layers() {
            cache.resolve_project_paths(bases);
        }
    }

    fn authored_cache_layers(&mut self) -> Vec<&mut CacheLayer> {
        let mut caches = Vec::new();
        if let Some(cache) = self.cache.as_value_mut() {
            caches.push(cache);
        }
        if let Some(tasks) = self.tasks.as_value_mut() {
            for task in tasks.as_map_mut().values_mut() {
                for declaration in task.long_forms_mut() {
                    if let Some(cache) = declaration.cache.as_value_mut() {
                        caches.push(cache);
                    }
                }
            }
        }
        caches
    }
}

/// The level of a declared `cache.enabled` value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnabledScope {
    Project,
    /// A canonical task name.
    Task(String),
}

/// A `cache.enabled` declaration that travels beside a layer, so its tier comes
/// from its origin and it never merges into the replayed `cache`. A
/// `DeclarationSource::Contributor` origin is plugin tier; any other origin is
/// authored tier (an applied file).
#[derive(Debug, Clone, PartialEq)]
pub struct EnabledDecl {
    pub scope: EnabledScope,
    pub value: bool,
    pub origin: Arc<Origin>,
}

/// A project layer with the file it was read from and that file's directory.
/// The directory is the layer's path origin; the effective project root of a
/// composed project is the directory of the concrete (last) layer.
///
/// Composing layers replays values and their provenance in one operation, so
/// a tracked value (`cache.enabled`) and its [`Origin`] only change together.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct LoadedLayer {
    dir: OmniPath,
    /// The only record of where the layer came from; the file, if any, is
    /// derived from it so the two cannot disagree.
    source: DeclarationSource,
    layer: ProjectLayer,
    /// The winning project-level `cache.enabled` and who declared it.
    /// Maintained only by composition. `Cleared` records an explicit task- or
    /// project-tier `null`; it has no origin of its own.
    pub(crate) cache_enabled: Tracked<bool>,
    /// Side `cache.enabled` declarations in composition order. Never part of
    /// `layer`; empty for explicit-only composition.
    pub(crate) enabled: Vec<EnabledDecl>,
}

impl LoadedLayer {
    /// A layer read from `file`.
    pub fn from_file(
        file: OmniPath,
        dir: OmniPath,
        layer: ProjectLayer,
    ) -> Self {
        Self {
            source: DeclarationSource::file(file),
            dir,
            layer,
            cache_enabled: Tracked::Absent,
            enabled: Vec::new(),
        }
    }

    /// A layer with no file, declared by the fileless source `id`.
    pub fn fileless(id: LayerId, dir: OmniPath, layer: ProjectLayer) -> Self {
        Self {
            source: DeclarationSource::Fileless { id },
            dir,
            layer,
            cache_enabled: Tracked::Absent,
            enabled: Vec::new(),
        }
    }

    /// A layer emitted by the ordered contributor `id`.
    pub(crate) fn contributed(
        id: crate::ContributorId,
        dir: OmniPath,
        layer: ProjectLayer,
    ) -> Self {
        Self {
            source: DeclarationSource::contributor(id),
            dir,
            layer,
            cache_enabled: Tracked::Absent,
            enabled: Vec::new(),
        }
    }

    pub(crate) fn with_dir(mut self, dir: OmniPath) -> Self {
        self.dir = dir;
        self
    }

    /// A layer nothing can attribute: anonymous source, empty directory.
    pub fn unattributed(layer: ProjectLayer) -> Self {
        Self::fileless(LayerId::default(), OmniPath::default(), layer)
    }

    /// The same declaration source and directory around a different layer.
    ///
    /// Invariant: `cache_enabled` always describes `layer`. The tracked value
    /// is dropped here and re-derived from the new layer on the next
    /// composition, so a previously composed layer cannot leave a stale value.
    /// Attribute every task declaration to `source` without disturbing
    /// declarations that already carry an authoring origin.
    pub fn attribute_task_origins(
        &mut self,
        source: crate::DeclarationSource,
        dir: OmniPath,
    ) {
        let origin = Arc::new(Origin::new(source, dir));
        if let Some(tasks) = self.layer.tasks.as_value_mut() {
            for task in tasks.as_map_mut().values_mut() {
                task.attribute(&origin);
            }
        }
    }

    pub fn with_layer(mut self, layer: ProjectLayer) -> Self {
        self.layer = layer;
        self.cache_enabled = Tracked::Absent;
        self.retain_declared_side_tasks();
        self
    }

    /// The same layer with side `cache.enabled` declarations appended.
    pub(crate) fn with_enabled(
        mut self,
        decls: impl IntoIterator<Item = EnabledDecl>,
    ) -> Self {
        self.enabled.extend(decls);
        self
    }

    /// The layer as written, plus whatever composition merged into it.
    pub fn layer(&self) -> &ProjectLayer {
        &self.layer
    }

    /// Edit the layer in place. The tracked `cache.enabled` is dropped and
    /// re-derived from the edited layer on the next composition, so an edit
    /// cannot leave a stale value behind. An edit takes ownership of the
    /// setting: after merging, a re-derived `cache.enabled` is credited to
    /// this layer's file, not to the base that originally declared it.
    pub fn update_layer<R>(
        &mut self,
        edit: impl FnOnce(&mut ProjectLayer) -> R,
    ) -> R {
        self.cache_enabled = Tracked::Absent;
        let result = edit(&mut self.layer);
        self.retain_declared_side_tasks();
        result
    }

    /// The file the layer was read from; empty for a fileless layer.
    pub fn file(&self) -> &OmniPath {
        static NONE: std::sync::OnceLock<OmniPath> = std::sync::OnceLock::new();
        match self.source.file_path() {
            Some(path) => path,
            None => NONE.get_or_init(OmniPath::default),
        }
    }

    pub fn dir(&self) -> &OmniPath {
        &self.dir
    }

    pub fn source(&self) -> &DeclarationSource {
        &self.source
    }

    fn origin(&self) -> Arc<Origin> {
        Arc::new(Origin::new(self.source.clone(), self.dir.clone()))
    }

    /// Attribute everything this layer declares itself to its own origin.
    /// Declarations already attributed by an earlier composition are kept.
    fn attribute(&mut self) {
        let origin = self.origin();
        if self.cache_enabled.is_absent() {
            self.cache_enabled = match self.layer.cache.as_value() {
                Some(cache) => match &cache.enabled {
                    Presence::Value(None) => Tracked::Cleared,
                    Presence::Value(Some(enabled)) => {
                        Tracked::Value(Declared {
                            value: *enabled,
                            origin: Arc::clone(&origin),
                        })
                    }
                    Presence::Absent => Tracked::Absent,
                },
                None => Tracked::Absent,
            };
        }
        if let Some(tasks) = self.layer.tasks.as_value_mut() {
            for task in tasks.as_map_mut().values_mut() {
                task.attribute(&origin);
            }
        }
    }

    /// Drop side `cache.enabled` declarations for tasks the layer no longer
    /// declares, so an edit cannot leave an orphan behind.
    fn retain_declared_side_tasks(&mut self) {
        let declared: std::collections::HashSet<String> = self
            .layer
            .tasks
            .as_value()
            .into_iter()
            .flat_map(|tasks| tasks.as_map().keys().cloned())
            .collect();
        self.enabled.retain(|decl| match &decl.scope {
            EnabledScope::Project => true,
            EnabledScope::Task(task) => declared.contains(task),
        });
    }
}

impl Merge for LoadedLayer {
    fn merge(&mut self, mut other: Self) {
        self.attribute();
        other.attribute();
        // A higher layer that replaces the task map, resets or suppresses a
        // task, or turns one into an alias discards what earlier side
        // declarations said about those tasks. One effect decides them all.
        let effect = task_map_effect(other.layer.tasks.as_value());
        log_task_directives(&effect, other.source(), other.dir());
        apply_tracked(&mut self.cache_enabled, other.cache_enabled);
        self.enabled.retain(|decl| effect.retains(&decl.scope));
        self.enabled.extend(other.enabled);
        self.dir = other.dir;
        self.source = other.source;
        self.layer.merge(other.layer);
    }
}

impl omni_core::ExtensionGraphNode for LoadedLayer {
    type Id = OmniPath;

    fn id(&self) -> &Self::Id {
        self.file()
    }

    fn extendee_ids(&self) -> &[Self::Id] {
        match self.layer.extends.as_value() {
            Some(SingleOrMany::Single(path)) => std::slice::from_ref(path),
            Some(SingleOrMany::Many(paths)) => paths.as_slice(),
            None => &[],
        }
    }
}

impl LoadedLayer {
    /// Apply defaults and validate this layer alone as an eager configuration.
    pub fn finalize(self) -> Result<ProjectConfiguration, MissingProjectName> {
        self.layer.finalize()
    }
}

/// A composed project: the default-filled configuration plus the cache each
/// task ends up with once project-level settings are inherited.
#[derive(Debug, Clone, PartialEq)]
pub struct FinalizedProject {
    pub config: ProjectConfiguration,
    /// The concrete (last) layer's file; `None` when it has none. Location is
    /// not part of the authored configuration.
    pub file: Option<OmniPath>,
    /// The concrete layer's directory: the project's root directory.
    pub dir: OmniPath,
    /// Effective cache per task name. Empty for `base` projects, which run no
    /// tasks.
    pub task_cache: maps::Map<String, CacheConfiguration>,
    /// Each task's effective `cache.enabled` with the tier that decided it. The
    /// value always equals what `task_cache` resolves; this adds the origin,
    /// which the plain `cache.enabled` value loses once layers are merged.
    pub task_cache_enabled: maps::Map<String, CacheEnabled>,
    /// Files that supplied effective authored `cache.enabled` settings.
    /// Defaults and declarations without a loaded file have no entry.
    pub task_cache_enabled_file: maps::Map<String, Arc<OmniPath>>,
    /// The origin of each task's effective authored `cache.enabled`, whether
    /// or not it is a file. A host fallback has no entry.
    pub task_cache_enabled_origin: maps::Map<String, Arc<Origin>>,
    /// The level (task or project) of each task's `cache.enabled` when the plugin
    /// tier decided it. Authored decisions carry it in their source instead.
    pub task_cache_enabled_scope: maps::Map<String, CacheScope>,
    /// The contributors a later one overrode for each task's effective
    /// `cache.enabled`, in contributor order. Empty unless a plugin
    /// composition was attached; ids and applied files only, never values.
    pub task_cache_enabled_overridden: maps::Map<String, Vec<OverriddenDecl>>,
    /// Tasks whose effective authored `cache.enabled` came from a declaration
    /// a plugin activation applied (a side declaration), not from an explicit
    /// layer. Attribution needs this: both paths report an authored tier.
    pub task_cache_enabled_applied: maps::Map<String, bool>,
    /// Each task's effective `meta`: the project's, with every declaration of
    /// the task replayed over it. Empty for `base` projects.
    pub task_meta: maps::Map<String, MetaConfiguration>,
    /// The project's aliases, flattened to canonical task names. Empty for
    /// `base` projects: their aliases are only validated once composed into a
    /// concrete project. Aliases are not tasks and never appear in `config`.
    pub aliases: TaskAliases,
    /// Public spellings reserved by activation-scoped tasks. A literal
    /// same-spelling reference must use its escaped key, and a literal-only
    /// project keeps the raw spelling.
    pub scoped_displays: std::collections::BTreeSet<String>,
    /// Internal task or alias key to its final public spelling. Literal
    /// resolution reads this directly instead of recomputing escapes, so
    /// colliding literal spellings keep their own identity in any declaration
    /// order.
    pub task_identity: std::collections::BTreeMap<String, String>,
}

/// One contributor whose `cache.enabled` value lost to a later one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverriddenDecl {
    pub contributor: ContributorId,
    /// The applied file that declared the overridden value, when the value came
    /// from one. A plugin-emitted or fileless declaration has none.
    pub file: Option<Arc<OmniPath>>,
}

/// Record for `project` which contributors a later one overrode for its
/// `cache.enabled` decisions. `overrides` and `locations` come from the same
/// `Composed`; a record is attributed only to a task whose decision it made
/// (same project root, same field and tier, not masked by an explicit layer).
pub fn attach_cache_enabled_overrides(
    project: &mut FinalizedProject,
    overrides: &[FieldOverride],
    locations: &[OverrideLocation],
) {
    let root = project.dir.clone();
    for record in overrides {
        if record.masked_by_explicit
            || record.overridden.is_empty()
            || record.root != root
        {
            continue;
        }
        let tasks: Vec<String> = project
            .task_cache_enabled
            .iter()
            .filter(|(task, enabled)| decides(record, task, enabled, project))
            .map(|(task, _)| task.clone())
            .collect();
        let lost: Vec<OverriddenDecl> = record
            .overridden
            .iter()
            .map(|contributor| OverriddenDecl {
                contributor: contributor.clone(),
                file: locations
                    .iter()
                    .find(|location| {
                        location.field == record.field
                            && location.tier == record.tier
                            && &location.contributor == contributor
                    })
                    .and_then(|location| {
                        location.origin.source.file_path().map(Arc::clone)
                    }),
            })
            .collect();
        for task in tasks {
            project
                .task_cache_enabled_overridden
                .insert(task, lost.clone());
        }
    }
}

/// Whether `record` is the decision of `task`'s effective `cache.enabled`.
fn decides(
    record: &FieldOverride,
    task: &str,
    enabled: &CacheEnabled,
    project: &FinalizedProject,
) -> bool {
    // An authored decision is attributable only when the applied slot supplied
    // it: an explicit layer (including one reached through `extends`) decides
    // the value in every other authored case.
    let applied = || {
        project
            .task_cache_enabled_applied
            .get(task)
            .copied()
            .unwrap_or(false)
    };
    let (field, tier) = match enabled.source {
        CacheEnabledSource::Plugin => {
            match project.task_cache_enabled_scope.get(task) {
                Some(CacheScope::Task) => (
                    FieldPath::TaskCacheEnabled(task.to_owned()),
                    OverrideTier::Emitted,
                ),
                Some(CacheScope::Project) => {
                    (FieldPath::ProjectCacheEnabled, OverrideTier::Emitted)
                }
                None => return false,
            }
        }
        CacheEnabledSource::TaskExplicit if applied() => (
            FieldPath::TaskCacheEnabled(task.to_owned()),
            OverrideTier::Applied,
        ),
        CacheEnabledSource::ProjectExplicit if applied() => {
            (FieldPath::ProjectCacheEnabled, OverrideTier::Applied)
        }
        _ => return false,
    };
    record.field == field && record.tier == tier
}

/// Why a composed project cannot be finalized.
#[derive(Debug, thiserror::Error)]
pub enum FinalizeError {
    #[error(transparent)]
    MissingName(#[from] MissingProjectName),
    #[error(transparent)]
    TaskExtension(#[from] crate::TaskExtensionError),
    #[error(transparent)]
    TaskAlias(#[from] crate::TaskAliasError),
    #[error("invalid inference controls: {message}")]
    InvalidInferenceControls { message: String },
    #[error(
        "internal error: replayed `cache.enabled` provenance disagrees with the merged value for task `{task}`"
    )]
    ProvenanceMismatch { task: String },
    #[error(
        "task-level `cache.enabled` declaration names task `{task}`, which the composed project does not declare"
    )]
    OrphanCacheEnabled { task: String },
}

/// Side `cache.enabled` declarations folded into per-tier slots: the last
/// declaration of a slot, in composition order, wins.
#[derive(Clone, Copy)]
enum SideTier {
    Plugin,
    Defaults,
    Applied,
}

#[derive(Default)]
struct SideSlots {
    plugin_project: Option<Declared<bool>>,
    defaults_project: Option<Declared<bool>>,
    applied_project: Option<Declared<bool>>,
    plugin_tasks: std::collections::HashMap<String, Declared<bool>>,
    defaults_tasks: std::collections::HashMap<String, Declared<bool>>,
    applied_tasks: std::collections::HashMap<String, Declared<bool>>,
}

struct TaskSideSlots<'a> {
    plugin_task: Option<&'a Declared<bool>>,
    plugin_project: Option<&'a Declared<bool>>,
    defaults_task: Option<&'a Declared<bool>>,
    defaults_project: Option<&'a Declared<bool>>,
    applied_task: Option<&'a Declared<bool>>,
    applied_project: Option<&'a Declared<bool>>,
}

impl TaskSideSlots<'_> {
    fn is_empty(&self) -> bool {
        self.plugin_task.is_none()
            && self.plugin_project.is_none()
            && self.defaults_task.is_none()
            && self.defaults_project.is_none()
            && self.applied_task.is_none()
            && self.applied_project.is_none()
    }
}

impl SideSlots {
    fn fold(decls: Vec<EnabledDecl>) -> Self {
        let mut slots = Self::default();
        for decl in decls {
            let tier = if decl.origin.source.contributor_id().is_some() {
                SideTier::Plugin
            } else if decl.origin.source.is_activation_defaults() {
                SideTier::Defaults
            } else {
                SideTier::Applied
            };
            let declared = Declared {
                value: decl.value,
                origin: decl.origin,
            };
            match (decl.scope, tier) {
                (EnabledScope::Project, SideTier::Plugin) => {
                    slots.plugin_project = Some(declared)
                }
                (EnabledScope::Project, SideTier::Defaults) => {
                    slots.defaults_project = Some(declared)
                }
                (EnabledScope::Project, SideTier::Applied) => {
                    slots.applied_project = Some(declared)
                }
                (EnabledScope::Task(name), SideTier::Plugin) => {
                    slots.plugin_tasks.insert(name, declared);
                }
                (EnabledScope::Task(name), SideTier::Defaults) => {
                    slots.defaults_tasks.insert(name, declared);
                }
                (EnabledScope::Task(name), SideTier::Applied) => {
                    slots.applied_tasks.insert(name, declared);
                }
            }
        }
        slots
    }

    fn for_task(&self, name: &str) -> TaskSideSlots<'_> {
        TaskSideSlots {
            plugin_task: self.plugin_tasks.get(name),
            plugin_project: self.plugin_project.as_ref(),
            defaults_task: self.defaults_tasks.get(name),
            defaults_project: self.defaults_project.as_ref(),
            applied_task: self.applied_tasks.get(name),
            applied_project: self.applied_project.as_ref(),
        }
    }

    fn task_names(&self) -> impl Iterator<Item = &String> {
        self.plugin_tasks
            .keys()
            .chain(self.defaults_tasks.keys())
            .chain(self.applied_tasks.keys())
    }
}

impl LoadedLayer {
    /// Finalize a fully composed layer: resolve task extensions and inherit
    /// project-level cache settings into each task on the presence-aware
    /// layers, and only then apply defaults and validate the name.
    pub fn finalize_composed(
        mut self,
    ) -> Result<FinalizedProject, FinalizeError> {
        self.attribute();
        let file = self.source.file_path().map(|p| (**p).clone());
        let directive_source = self.source.clone();
        let directive_dir = self.dir.clone();
        let LoadedLayer {
            dir,
            mut layer,
            cache_enabled: project_declared,
            enabled: side_decls,
            ..
        } = self;
        let side_slots = SideSlots::fold(side_decls);
        if let Presence::Value(inference) = &layer.inference {
            inference.validate().map_err(|message| {
                FinalizeError::InvalidInferenceControls { message }
            })?;
        }
        if layer.name.is_absent() {
            return Err(MissingProjectName.into());
        }
        let mut task_cache = maps::Map::default();
        let mut task_cache_enabled = maps::Map::default();
        let mut task_cache_enabled_file = maps::Map::default();
        let mut task_cache_enabled_origin = maps::Map::default();
        let mut task_cache_enabled_scope = maps::Map::default();
        let mut task_cache_enabled_applied = maps::Map::default();
        let mut task_meta = maps::Map::default();
        let mut aliases = TaskAliases::default();
        let mut provenance_mismatch: Option<String> = None;
        log_task_directives(
            &task_map_effect(layer.tasks.as_value()),
            &directive_source,
            &directive_dir,
        );
        let project_cache = layer.cache.clone();
        let resolved_tasks = std::mem::take(&mut layer.tasks)
            .into_value()
            .map(resolve_task_map);
        let declared_tasks = resolved_tasks
            .as_ref()
            .map(|tasks| {
                tasks
                    .as_map()
                    .iter()
                    .filter(|(_, task)| !matches!(task, TaskLayer::Alias(_)))
                    .map(|(name, _)| name.clone())
                    .collect::<std::collections::HashSet<_>>()
            })
            .unwrap_or_default();
        if let Some(orphan) = side_slots
            .task_names()
            .find(|name| !declared_tasks.contains(*name))
        {
            return Err(FinalizeError::OrphanCacheEnabled {
                task: orphan.to_owned(),
            });
        }
        let mut scoped_displays = std::collections::BTreeSet::new();
        let mut task_identity: std::collections::BTreeMap<String, String> =
            std::collections::BTreeMap::new();
        let tasks = if layer.base {
            resolved_tasks.map(finalize_tasks).unwrap_or_default()
        } else if let Some(mut tasks) = resolved_tasks {
            let project_name =
                layer.name.as_value().cloned().unwrap_or_default();
            crate::task_alias::generate_automatic_aliases(
                &project_name,
                &mut tasks,
            )?;
            let declared = crate::task_alias::take_aliases(&mut tasks);
            let task_names = tasks.keys().cloned().collect();
            let canonical = crate::task_alias::resolve_aliases(
                &project_name,
                &declared,
                &task_names,
            )?;
            let inferred_tasks: std::collections::HashSet<String> = tasks
                .iter()
                .filter(|(_, task)| {
                    matches!(
                        task,
                        TaskLayer::Normal(declarations)
                            if declarations.has_contributor_origin()
                    )
                })
                .map(|(name, _)| name.clone())
                .collect();
            let resolved_extensions =
                crate::task_extension::resolve_task_layer_extensions(
                    &mut tasks, &canonical,
                )?;
            aliases = crate::task_alias::finish_aliases(
                &project_name,
                canonical,
                |target| tasks.as_map().contains_key(target),
            )?;
            let task_display_keys = display_keys_for_tasks(&tasks);
            scoped_displays = scoped_display_keys(&tasks);
            let mut used_keys: std::collections::HashSet<String> =
                task_display_keys.values().cloned().collect();
            let alias_display_keys = display_keys_for_aliases(
                &aliases,
                &scoped_displays,
                &mut used_keys,
            );
            task_identity = task_display_keys.clone();
            task_identity.extend(alias_display_keys.clone());
            aliases = TaskAliases::new(
                aliases
                    .iter()
                    .map(|(alias, canonical)| {
                        (
                            alias_display_keys
                                .get(alias)
                                .cloned()
                                .unwrap_or_else(|| {
                                    display_task_key_with(
                                        alias,
                                        &scoped_displays,
                                    )
                                }),
                            task_display_keys
                                .get(canonical)
                                .cloned()
                                .unwrap_or_else(|| {
                                    display_task_key_with(
                                        canonical,
                                        &scoped_displays,
                                    )
                                }),
                        )
                    })
                    .collect(),
            );
            finalize_tasks_with_keys(tasks, &task_display_keys, |name, task| {
                // Seed the task cache from the project cache and fold every task
                // declaration over it. Nullable leaves are restored from the
                // project afterwards, so a task `null` never clears a project
                // value. Only the three leaves are restored, never the whole
                // `key`/`files` subtree.
                let mut cache = project_cache.clone().into_value();
                let mut meta = layer.meta.as_value().cloned();
                let mut task_enabled: Tracked<bool> = Tracked::Absent;
                let inferred_task = inferred_tasks.contains(name);
                let host_fallback = if inferred_task {
                    crate::INFERRED_TASK_CACHE_ENABLED_FALLBACK
                } else {
                    CONFIGURED_TASK_CACHE_ENABLED_FALLBACK
                };
                let task = task.finalize_with(
                    resolved_extensions,
                    |patch, origin| {
                        if let Presence::Value(patch_cache) = &patch.cache {
                            match &mut cache {
                                Some(cache) => cache.merge(patch_cache.clone()),
                                None => cache = Some(patch_cache.clone()),
                            }
                            apply_tracked(
                                &mut task_enabled,
                                match &patch_cache.enabled {
                                    Presence::Absent => Tracked::Absent,
                                    Presence::Value(None) => Tracked::Cleared,
                                    Presence::Value(Some(enabled)) => {
                                        Tracked::Value(Declared {
                                            value: *enabled,
                                            origin: Arc::clone(origin),
                                        })
                                    }
                                },
                            );
                        }
                        match &patch.meta {
                            Presence::Value(patch_meta) => match &mut meta {
                                Some(meta) => meta.merge(patch_meta.clone()),
                                None => meta = Some(patch_meta.clone()),
                            },
                            Presence::Absent => {}
                        }
                    },
                )?;
                restore_task_cache_leaves(&mut cache, &project_cache);
                // The value and tier the program uses come from the replayed
                // declarations. The merged value must agree with them.
                let replay_decided = task_enabled
                    .declared()
                    .or_else(|| project_declared.declared())
                    .map(|declared| {
                        let source = if task_enabled.declared().is_some() {
                            if declared.origin.source.contributor_id().is_some()
                            {
                                CacheEnabledSource::Plugin
                            } else {
                                CacheEnabledSource::TaskExplicit
                            }
                        } else {
                            CacheEnabledSource::ProjectExplicit
                        };
                        (source, declared.clone())
                    });
                let merged = cache
                    .as_ref()
                    .and_then(|cache| cache.enabled.as_value().copied())
                    .flatten();
                if replay_decided.as_ref().map(|(_, declared)| declared.value)
                    != merged
                {
                    provenance_mismatch.get_or_insert_with(|| name.to_owned());
                }
                let side = side_slots.for_task(name);
                let decided = if side.is_empty() {
                    replay_decided.map(|(source, declared)| {
                        (source, declared, None, false)
                    })
                } else {
                    // Side declarations take part: authored is the replayed
                    // (explicit) value, else the applied one; the plugin tier
                    // resolves task over project before it competes.
                    let task_auth = match &task_enabled {
                        Tracked::Value(declared)
                            if declared
                                .origin
                                .source
                                .contributor_id()
                                .is_none() =>
                        {
                            Some(declared.clone())
                        }
                        Tracked::Value(_)
                        | Tracked::Absent
                        | Tracked::Cleared => side.applied_task.cloned(),
                    };
                    let project_auth = match &project_declared {
                        Tracked::Value(declared) => Some(declared.clone()),
                        Tracked::Absent | Tracked::Cleared => {
                            side.applied_project.cloned()
                        }
                    };
                    let replayed_plugin = match &task_enabled {
                        Tracked::Value(declared)
                            if declared
                                .origin
                                .source
                                .contributor_id()
                                .is_some() =>
                        {
                            Some(declared.clone())
                        }
                        Tracked::Value(_)
                        | Tracked::Absent
                        | Tracked::Cleared => None,
                    };
                    let plugin = resolve_plugin_tier(
                        side.plugin_task.cloned().or(replayed_plugin),
                        side.plugin_project.cloned(),
                    );
                    let defaults = side.defaults_task.or(side.defaults_project);
                    let resolved = CacheEnabled::resolve(
                        [
                            (
                                CacheEnabledSource::TaskExplicit,
                                task_auth.as_ref().map(|d| d.value),
                            ),
                            (
                                CacheEnabledSource::ProjectExplicit,
                                project_auth.as_ref().map(|d| d.value),
                            ),
                            (
                                CacheEnabledSource::Plugin,
                                plugin.as_ref().map(|(_, d)| d.value),
                            ),
                            (
                                CacheEnabledSource::ActivationDefaults,
                                defaults.map(|d| d.value),
                            ),
                        ],
                        host_fallback,
                    );
                    let winner = match resolved.source {
                        CacheEnabledSource::TaskExplicit => {
                            task_auth.map(|d| (d, None))
                        }
                        CacheEnabledSource::ProjectExplicit => {
                            project_auth.map(|d| (d, None))
                        }
                        CacheEnabledSource::Plugin => {
                            plugin.map(|(scope, d)| (d, Some(scope)))
                        }
                        CacheEnabledSource::ActivationDefaults => {
                            defaults.cloned().map(|d| (d, None))
                        }
                        _ => None,
                    };
                    let from_applied = match resolved.source {
                        CacheEnabledSource::TaskExplicit => !matches!(
                            &task_enabled,
                            Tracked::Value(declared)
                                if declared
                                    .origin
                                    .source
                                    .contributor_id()
                                    .is_none()
                        ),
                        CacheEnabledSource::ProjectExplicit => {
                            !matches!(project_declared, Tracked::Value(_))
                        }
                        _ => false,
                    };
                    winner.map(|(declared, scope)| {
                        // The merged `cache` holds replayed values only, so
                        // write the decided value into the effective cache.
                        cache.get_or_insert_with(Default::default).enabled =
                            Presence::Value(Some(declared.value));
                        (resolved.source, declared, scope, from_applied)
                    })
                };
                let display_name =
                    task_display_keys.get(name).cloned().unwrap_or_else(|| {
                        display_task_key_with(name, &scoped_displays)
                    });
                let enabled = match decided {
                    Some((source, declared, scope, from_applied)) => {
                        if from_applied {
                            task_cache_enabled_applied
                                .insert(display_name.clone(), true);
                        }
                        if let Some(file) = declared.origin.source.file_path() {
                            task_cache_enabled_file
                                .insert(display_name.clone(), Arc::clone(file));
                        }
                        if let Some(scope) = scope {
                            task_cache_enabled_scope
                                .insert(display_name.clone(), scope);
                        }
                        task_cache_enabled_origin
                            .insert(display_name.clone(), declared.origin);
                        CacheEnabled {
                            value: declared.value,
                            source,
                        }
                    }
                    None => CacheEnabled {
                        value: host_fallback,
                        source: CacheEnabledSource::HostFallback,
                    },
                };
                task_cache.insert(
                    display_name.clone(),
                    finalize_task_cache(
                        cache.unwrap_or_default(),
                        inferred_task,
                    ),
                );
                task_meta
                    .insert(display_name.clone(), meta.unwrap_or_default());
                task_cache_enabled.insert(display_name, enabled);
                Some(task)
            })
        } else {
            crate::TaskConfigurationMap::default()
        };
        if let Some(task) = provenance_mismatch {
            return Err(FinalizeError::ProvenanceMismatch { task });
        }
        Ok(FinalizedProject {
            config: layer.finalize_with_tasks(tasks)?,
            file,
            dir,
            task_cache,
            task_cache_enabled,
            task_cache_enabled_file,
            task_cache_enabled_origin,
            task_cache_enabled_scope,
            task_cache_enabled_overridden: maps::Map::default(),
            task_cache_enabled_applied,
            task_meta,
            aliases,
            scoped_displays,
            task_identity,
        })
    }
}

/// Restore a task's three nullable cache leaves from the project base when the
/// task layer did not contribute a value. The fold can leave `Value(None)` from
/// a task clear; restoring from the project keeps the project value. Nested
/// `key` maps and glob sides are never copied whole.
fn restore_task_cache_leaves(
    cache: &mut Option<CacheLayer>,
    project: &Presence<CacheLayer>,
) {
    let Some(cache) = cache else { return };
    let Some(project) = project.as_value() else {
        return;
    };
    if !cache.remote.declares_some() {
        cache.remote = project.remote;
    }
    if !cache.enabled.declares_some() {
        cache.enabled = project.enabled;
    }
    if let Some(project_key) = project.key.as_value() {
        let key = cache
            .key
            .as_value_mut()
            .expect("a project key means the seeded task key exists");
        if !key.defaults.declares_some() {
            key.defaults = project_key.defaults;
        }
    }
}

/// A project layer has no `name`, which every finalized project requires.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("project configuration has no `name`")]
pub struct MissingProjectName;

impl TaskOutputLayer {
    /// Fill every omitted field with its default.
    pub fn finalize(self) -> TaskOutputConfiguration {
        TaskOutputConfiguration {
            files: self
                .files
                .into_value()
                .map(MergeGlobLayer::into_config)
                .unwrap_or_else(utils::merge_glob_config_default),
            logs: self.logs.into_value().unwrap_or(true),
        }
    }
}

impl CacheKeyLayer {
    /// Fill every omitted field with its default.
    pub fn finalize(self) -> CacheKeyConfiguration {
        CacheKeyConfiguration {
            defaults: self.defaults.into_value().flatten(),
            env: self
                .env
                .into_value()
                .unwrap_or_else(utils::list_config_default),
            files: self
                .files
                .into_value()
                .map(MergeGlobLayer::into_config)
                .unwrap_or_else(utils::merge_glob_config_default),
        }
    }
}

impl CacheLayer {
    /// Fill every omitted field with its default.
    pub fn finalize(self) -> CacheConfiguration {
        CacheConfiguration {
            key: self
                .key
                .into_value()
                .map(CacheKeyLayer::finalize)
                .unwrap_or_default(),
            enabled: self.enabled.into_value().flatten(),
            remote: self.remote.into_value().flatten(),
            output: self
                .output
                .into_value()
                .map(TaskOutputLayer::finalize)
                .unwrap_or_default(),
        }
    }
}

impl ProjectEnvLayer {
    pub fn finalize(self) -> ProjectEnvConfiguration {
        ProjectEnvConfiguration {
            vars: self.vars.into_value().unwrap_or_default(),
        }
    }
}

impl TaskLongFormLayer {
    /// Fill every omitted field with its default.
    pub fn finalize(self) -> TaskConfigurationLongForm {
        TaskConfigurationLongForm {
            base: self.base,
            extends: self.extends.into_value(),
            exec: self.exec.into_value().flatten(),
            retry_exec: self.retry_exec.into_value().flatten(),
            args: self.args.into_value().unwrap_or_default(),
            dependencies: self
                .dependencies
                .into_value()
                .unwrap_or_else(utils::list_config_default),
            with: self
                .with
                .into_value()
                .unwrap_or_else(utils::list_config_default),
            description: self.description.into_value().flatten(),
            enabled: self
                .enabled
                .into_value()
                .unwrap_or_else(crate::task_configuration::default_true_if),
            interactive: self.interactive.into_value().unwrap_or(false),
            persistent: self.persistent.into_value().unwrap_or(false),
            env: self
                .env
                .into_value()
                .map(TaskEnvLayer::into_config)
                .unwrap_or_default(),
            redact: self
                .redact
                .into_value()
                .map(RedactLayer::into_config)
                .unwrap_or_default(),
            cache: self
                .cache
                .into_value()
                .map(CacheLayer::finalize)
                .unwrap_or_default(),
            output_logs: self
                .output_logs
                .into_value()
                .flatten()
                .map(OutputLogsLayer::into_config),
            meta: self.meta.into_value().unwrap_or_default(),
            retry: self
                .retry
                .into_value()
                .flatten()
                .map(RetryLayer::into_config),
        }
    }
}

impl TaskLayer {
    /// Finalize this entry. An alias has no eager task form yet and yields
    /// `None`.
    pub fn finalize(self) -> Option<TaskConfiguration> {
        self.finalize_with(false, |_, _| {})
    }

    fn finalize_with(
        self,
        resolved_extensions: bool,
        visit: impl FnMut(&TaskLongFormLayer, &Arc<Origin>),
    ) -> Option<TaskConfiguration> {
        let mut task = match self {
            TaskLayer::Normal(declarations) => declarations.fold(visit),
            TaskLayer::Alias(_) => return None,
        };
        if resolved_extensions {
            task.base = false;
            task.extends = Presence::Absent;
        }
        Some(task.finalize())
    }
}

fn display_keys_for_tasks(
    tasks: &TaskMap,
) -> std::collections::BTreeMap<String, String> {
    let scoped_displays = scoped_display_keys(tasks);
    let mut used = std::collections::HashSet::new();
    let mut keys = std::collections::BTreeMap::new();
    for key in tasks.as_map().keys() {
        keys.insert(
            key.clone(),
            allocate_display(key, &scoped_displays, &mut used),
        );
    }
    keys
}

/// Allocate one unique public key, re-escaping while another identity already
/// owns the candidate. The first candidate preserves the raw or canonical
/// spelling, so only real collisions change it.
fn allocate_display(
    key: &str,
    scoped_displays: &std::collections::BTreeSet<String>,
    used: &mut std::collections::HashSet<String>,
) -> String {
    let mut display = display_task_key_with(key, scoped_displays);
    while used.contains(&display) {
        display = TaskReference::from_raw_components(
            false,
            None,
            None,
            display.clone(),
        )
        .map(|reference| reference.format())
        .unwrap_or(display);
    }
    used.insert(display.clone());
    display
}

/// Allocate alias keys in the same namespace as task keys, after every task
/// key is reserved. A literal alias keeps its raw spelling unless a task or a
/// scoped display already owns it.
fn display_keys_for_aliases(
    aliases: &TaskAliases,
    scoped_displays: &std::collections::BTreeSet<String>,
    used: &mut std::collections::HashSet<String>,
) -> std::collections::BTreeMap<String, String> {
    let mut keys = std::collections::BTreeMap::new();
    for (alias, _) in aliases.iter() {
        keys.insert(
            alias.to_owned(),
            allocate_display(alias, scoped_displays, used),
        );
    }
    keys
}

fn scoped_display_keys(tasks: &TaskMap) -> std::collections::BTreeSet<String> {
    tasks
        .as_map()
        .keys()
        .filter(|key| scoped_task_key_parts(key).is_some())
        .map(|key| display_task_key(key))
        .collect()
}

pub(crate) fn display_task_key_with(
    key: &str,
    scoped_displays: &std::collections::BTreeSet<String>,
) -> String {
    if let Some(raw) = literal_task_key_parts(key) {
        let raw = raw.to_owned();
        if scoped_displays.contains(&raw) {
            return TaskReference::from_raw_components(false, None, None, raw)
                .map(|reference| reference.format())
                .unwrap_or_else(|_| key.to_owned());
        }
        return raw;
    }
    let Some((_, _)) = scoped_task_key_parts(key) else {
        let raw = key.to_owned();
        if scoped_displays.contains(&raw) {
            return TaskReference::from_raw_components(false, None, None, raw)
                .map(|reference| reference.format())
                .unwrap_or_else(|_| key.to_owned());
        }
        return raw;
    };
    display_task_key(key)
}

fn finalize_tasks(tasks: TaskMap) -> crate::TaskConfigurationMap {
    finalize_tasks_with(tasks, |_, layer| layer.finalize())
}

fn finalize_task_cache(
    cache: CacheLayer,
    dedupe_env: bool,
) -> crate::CacheConfiguration {
    let mut cache = cache.finalize();
    if dedupe_env {
        // A plugin-inferred task may receive a baseline env entry directly above
        // the same name the plugin already supplies. Collapse that
        // composition-introduced repeat; explicit-only tasks keep their
        // ordered input unchanged.
        let mut seen = std::collections::HashSet::new();
        cache
            .key
            .env
            .as_vec_mut()
            .retain(|name| seen.insert(name.as_ref().clone()));
    }
    cache
}

fn finalize_tasks_with(
    tasks: TaskMap,
    task: impl FnMut(&str, TaskLayer) -> Option<TaskConfiguration>,
) -> crate::TaskConfigurationMap {
    let display_keys = display_keys_for_tasks(&tasks);
    finalize_tasks_with_keys(tasks, &display_keys, task)
}

fn finalize_tasks_with_keys(
    tasks: TaskMap,
    display_keys: &std::collections::BTreeMap<String, String>,
    mut task: impl FnMut(&str, TaskLayer) -> Option<TaskConfiguration>,
) -> crate::TaskConfigurationMap {
    let mut finalize = |map: maps::Map<String, TaskLayer>| {
        map.into_iter()
            .filter_map(|(k, v)| {
                let task = task(&k, v)?;
                Some((
                    display_keys.get(&k).cloned().unwrap_or_else(|| k.clone()),
                    task,
                ))
            })
            .collect()
    };
    let replace = tasks.is_replace();
    let merge = tasks.is_merge();
    let map = finalize(tasks.into_map());
    if replace {
        crate::TaskConfigurationMap::eager_replace(map)
    } else if merge {
        crate::TaskConfigurationMap::eager_merge(map)
    } else {
        crate::TaskConfigurationMap::eager_value(map)
    }
}

impl ProjectLayer {
    /// Apply defaults and enforce the required `name`, producing the eager
    /// configuration. The project's location is not part of it.
    pub fn finalize(
        mut self,
    ) -> Result<ProjectConfiguration, MissingProjectName> {
        log_task_directives(
            &task_map_effect(self.tasks.as_value()),
            &DeclarationSource::default(),
            &OmniPath::default(),
        );
        let tasks = std::mem::take(&mut self.tasks)
            .into_value()
            .map(resolve_task_map)
            .map(finalize_tasks)
            .unwrap_or_default();
        self.finalize_with_tasks(tasks)
    }

    fn finalize_with_tasks(
        self,
        tasks: crate::TaskConfigurationMap,
    ) -> Result<ProjectConfiguration, MissingProjectName> {
        Ok(ProjectConfiguration {
            base: self.base,
            extends: self.extends.into_value(),
            inference: self
                .inference
                .into_value()
                .unwrap_or_default()
                .finalize(),
            name: self.name.into_value().ok_or(MissingProjectName)?,
            description: self.description.into_value().flatten(),
            dependencies: self
                .dependencies
                .into_value()
                .unwrap_or_else(utils::list_config_default),
            env: self
                .env
                .into_value()
                .map(ProjectEnvLayer::finalize)
                .unwrap_or_default(),
            cache: self
                .cache
                .into_value()
                .map(CacheLayer::finalize)
                .unwrap_or_default(),
            output_logs: self
                .output_logs
                .into_value()
                .flatten()
                .map(OutputLogsLayer::into_config),
            meta: self.meta.into_value().unwrap_or_default(),
            redact: self
                .redact
                .into_value()
                .map(RedactLayer::into_config)
                .unwrap_or_default(),
            tasks,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ProjectConfiguration, utils::list_config_default};

    fn layer(json: &str) -> ProjectLayer {
        serde_json::from_str(json).unwrap()
    }

    fn eager(json: &str) -> ProjectConfiguration {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn a_corrupted_loaded_layer_is_an_error_not_a_panic() {
        let mut loaded = LoadedLayer::from_file(
            OmniPath::new("p.yaml"),
            OmniPath::default(),
            layer(
                r#"{"name":"p","cache":{"enabled":true},"tasks":{"t":{"exec":"x"}}}"#,
            ),
        );
        loaded.cache_enabled = Tracked::Value(Declared {
            value: false,
            origin: Arc::new(Origin::new(
                DeclarationSource::file(OmniPath::new("other.yaml")),
                OmniPath::default(),
            )),
        });
        assert!(matches!(
            loaded.finalize_composed(),
            Err(FinalizeError::ProvenanceMismatch { ref task }) if task == "t"
        ));
    }

    #[test]
    fn a_corrupted_cleared_side_channel_is_a_mismatch() {
        let mut loaded = LoadedLayer::from_file(
            OmniPath::new("p.yaml"),
            OmniPath::default(),
            layer(
                r#"{"name":"p","cache":{"enabled":true},"tasks":{"t":{"exec":"x"}}}"#,
            ),
        );
        loaded.cache_enabled = Tracked::Cleared;
        assert!(matches!(
            loaded.finalize_composed(),
            Err(FinalizeError::ProvenanceMismatch { ref task }) if task == "t"
        ));
    }

    #[test]
    fn editing_a_merged_layer_cannot_cause_a_provenance_mismatch() {
        let merged = || {
            let mut base = LoadedLayer::from_file(
                OmniPath::new("base.yaml"),
                OmniPath::default(),
                layer(r#"{"cache":{"enabled":true}}"#),
            );
            base.merge(LoadedLayer::from_file(
                OmniPath::new("p.yaml"),
                OmniPath::default(),
                layer(r#"{"name":"p","tasks":{"t":{"exec":"x"}}}"#),
            ));
            base
        };

        let unchanged = merged();
        let declared = unchanged.cache_enabled.clone().into_declared().unwrap();
        assert!(declared.value);
        assert_eq!(
            declared.origin.source.file_path(),
            Some(&Arc::new(OmniPath::new("base.yaml")))
        );
        assert!(unchanged.finalize_composed().is_ok());

        let mut edited = merged();
        edited.update_layer(|layer| {
            layer.cache.as_value_mut().unwrap().enabled =
                Presence::Value(Some(false));
        });
        assert!(edited.cache_enabled.is_absent());
        let finalized = edited.finalize_composed().unwrap();
        assert_eq!(finalized.config.cache.enabled, Some(false));
    }

    #[test]
    fn with_layer_drops_a_stale_tracked_value() {
        let mut loaded = LoadedLayer::from_file(
            OmniPath::new("p.yaml"),
            OmniPath::default(),
            layer(
                r#"{"name":"p","cache":{"enabled":true},"tasks":{"t":{"exec":"x"}}}"#,
            ),
        );
        loaded.attribute();
        assert!(!loaded.cache_enabled.is_absent());
        let loaded = loaded.with_layer(layer(r#"{"name":"p"}"#));
        assert!(loaded.cache_enabled.is_absent());
    }

    #[test]
    fn edit_and_clear_rederive_tracked_cache_enabled() {
        let mut loaded = LoadedLayer::unattributed(layer(
            r#"{"name":"p","cache":{"enabled":true},"tasks":{"t":{"exec":"x"}}}"#,
        ));
        loaded.attribute();
        assert!(matches!(loaded.cache_enabled, Tracked::Value(_)));

        loaded.update_layer(|layer| {
            layer.cache.as_value_mut().unwrap().enabled = Presence::Absent;
        });
        assert!(loaded.cache_enabled.is_absent());
        loaded.merge(LoadedLayer::unattributed(layer(r#"{}"#)));
        assert!(loaded.cache_enabled.is_absent());

        let mut retained = LoadedLayer::unattributed(layer(
            r#"{"name":"p","cache":{"enabled":true},"tasks":{"t":{"exec":"x"}}}"#,
        ));
        retained.update_layer(|layer| {
            layer.cache.as_value_mut().unwrap().enabled = Presence::Value(None);
        });
        assert!(retained.cache_enabled.is_absent());
        retained.merge(LoadedLayer::unattributed(layer(r#"{}"#)));
        assert!(retained.cache_enabled.is_cleared());
    }

    #[test]
    fn edits_drop_side_enabled_declarations_for_removed_tasks() {
        let decl = || EnabledDecl {
            scope: EnabledScope::Task("t".into()),
            value: true,
            origin: Arc::new(Origin::new(
                DeclarationSource::file(OmniPath::new("a.yaml")),
                OmniPath::default(),
            )),
        };
        let loaded = LoadedLayer::unattributed(layer(
            r#"{"name":"p","tasks":{"t":{"exec":"x"}}}"#,
        ))
        .with_enabled([decl()]);
        assert_eq!(loaded.enabled.len(), 1);
        let loaded = loaded.with_layer(layer(r#"{"name":"p"}"#));
        assert!(loaded.enabled.is_empty());

        let mut loaded = LoadedLayer::unattributed(layer(
            r#"{"name":"p","tasks":{"t":{"exec":"x"}}}"#,
        ))
        .with_enabled([decl()]);
        loaded.update_layer(|layer| {
            layer.tasks = Presence::Absent;
        });
        assert!(loaded.enabled.is_empty());
    }

    #[test]
    fn empty_layer_parses_with_every_field_absent() {
        assert_eq!(layer("{}"), ProjectLayer::default());
        assert!(serde_json::from_str::<ProjectConfiguration>("{}").is_err());
    }

    #[test]
    fn non_nullable_layer_fields_reject_null() {
        for json in [
            r#"{"name":null}"#,
            r#"{"cache":null}"#,
            r#"{"dependencies":null}"#,
            r#"{"env":null}"#,
            r#"{"redact":null}"#,
            r#"{"extends":null}"#,
            r#"{"cache":{"key":{"files":{"include":null}}}}"#,
            r#"{"tasks":null}"#,
            r#"{"meta":null}"#,
            r#"{"cache":{"key":null}}"#,
            r#"{"cache":{"output":null}}"#,
            r#"{"cache":{"output":{"logs":null}}}"#,
            r#"{"tasks":{"t":{"args":null}}}"#,
            r#"{"tasks":{"t":{"enabled":null}}}"#,
            r#"{"tasks":{"t":{"interactive":null}}}"#,
            r#"{"tasks":{"t":{"persistent":null}}}"#,
            r#"{"tasks":{"t":{"meta":null}}}"#,
            r#"{"tasks":{"t":{"exec":{"command":null}}}}"#,
        ] {
            assert!(
                serde_json::from_str::<ProjectLayer>(json).is_err(),
                "{json}"
            );
        }
    }

    #[test]
    fn nullable_layer_fields_keep_absent_null_and_value_distinct() {
        let absent = layer("{}");
        assert!(absent.description.is_absent());
        assert!(absent.cache.is_absent());

        let cleared = layer(
            r#"{"description":null,"cache":{"enabled":null,
            "remote":null,"key":{"defaults":null}}}"#,
        );
        assert_eq!(cleared.description, Presence::Value(None));
        let cache = cleared.cache.into_value().unwrap();
        assert_eq!(cache.enabled, Presence::Value(None));
        assert_eq!(cache.remote, Presence::Value(None));
        assert_eq!(
            cache.key.into_value().unwrap().defaults,
            Presence::Value(None)
        );

        let valued = layer(
            r#"{"description":"d","cache":{"enabled":true,
            "remote":false,"key":{"defaults":true}}}"#,
        );
        assert_eq!(valued.description, Presence::Value(Some("d".to_string())));
        let cache = valued.cache.into_value().unwrap();
        assert_eq!(cache.enabled, Presence::Value(Some(true)));
        assert_eq!(cache.remote, Presence::Value(Some(false)));
        assert_eq!(
            cache.key.into_value().unwrap().defaults,
            Presence::Value(Some(true))
        );
    }

    #[test]
    fn explicit_defaults_are_present() {
        let l = layer(
            r#"{"base":false,"dependencies":[],"cache":{"enabled":true,
            "key":{"defaults":false,"env":[],"files":[]},
            "output":{"files":[],"logs":true}},
            "env":{"vars":{}},"meta":{},"tasks":{}}"#,
        );
        assert!(!l.base);
        assert_eq!(l.dependencies, Presence::Value(ListConfig::value(vec![])));
        let cache = l.cache.into_value().unwrap();
        assert_eq!(cache.enabled, Presence::Value(Some(true)));
        let key = cache.key.into_value().unwrap();
        assert_eq!(key.defaults, Presence::Value(Some(false)));
        assert_eq!(key.env, Presence::Value(ListConfig::value(vec![])));
        assert!(key.files.is_value());
        let out = cache.output.into_value().unwrap();
        assert!(out.files.is_value());
        assert_eq!(out.logs, Presence::Value(true));
        assert!(l.env.into_value().unwrap().vars.is_value());
        assert!(l.meta.is_value());
        assert!(l.tasks.is_value());
    }

    #[test]
    fn omitted_nested_fields_stay_absent() {
        let l = layer(r#"{"cache":{"key":{"env":["A"]}}}"#);
        let cache = l.cache.into_value().unwrap();
        assert!(cache.enabled.is_absent() && cache.output.is_absent());
        let key = cache.key.into_value().unwrap();
        assert!(key.defaults.is_absent() && key.files.is_absent());
    }

    #[test]
    fn glob_sides_keep_their_presence() {
        let l = layer(r#"{"cache":{"key":{"files":{"exclude":["x"]}}}}"#);
        let files = l
            .cache
            .into_value()
            .unwrap()
            .key
            .into_value()
            .unwrap()
            .files
            .into_value()
            .unwrap();
        assert!(matches!(
            files,
            MergeGlobLayer::IncludeAndExclude {
                include: Presence::Absent,
                exclude: Presence::Value(_)
            }
        ));
    }

    #[test]
    fn list_and_dict_operators_are_kept() {
        let l = layer(
            r#"{"dependencies":{"prepend":["a"]},
            "env":{"vars":{"replace":{"A":"1"}}},
            "cache":{"key":{"env":{"replace":["X"]}}}}"#,
        );
        assert!(l.dependencies.into_value().unwrap().is_prepend());
        assert!(
            l.env
                .into_value()
                .unwrap()
                .vars
                .into_value()
                .unwrap()
                .is_replace()
        );
        assert!(
            l.cache
                .into_value()
                .unwrap()
                .key
                .into_value()
                .unwrap()
                .env
                .into_value()
                .unwrap()
                .is_replace()
        );
    }

    #[test]
    fn mixed_operator_envelope_is_rejected() {
        assert!(
            serde_json::from_str::<ProjectLayer>(
                r#"{"dependencies":{"append":[],"replace":["x"]}}"#
            )
            .is_err()
        );
    }

    #[test]
    fn unknown_fields_are_rejected() {
        assert!(
            serde_json::from_str::<ProjectLayer>(r#"{"bogus":1}"#).is_err()
        );
        assert!(
            serde_json::from_str::<ProjectLayer>(r#"{"cache":{"bogus":1}}"#)
                .is_err()
        );
    }

    #[test]
    fn tasks_are_object_only_and_aliases_parse() {
        let l = layer(
            r#"{"tasks":{"a":{"exec":"echo hi"},
            "b":{"exec":["x","y"]},
            "c":{"command":"c","if":"true","cache":{"enabled":false}},
            "d":{"alias":"a"}}}"#,
        );
        let tasks = l.tasks.as_value().unwrap().as_map();
        let TaskLayer::Normal(a) = &tasks["a"] else {
            panic!("normal task")
        };
        assert_eq!(
            a.first_task().unwrap().exec,
            Presence::Value(Some(CommandConfig::Shell("echo hi".into())))
        );
        let TaskLayer::Normal(c) = &tasks["c"] else {
            panic!("normal task")
        };
        let c = c.first_task().unwrap();
        assert!(c.exec.is_value() && c.enabled.is_value());
        assert!(c.interactive.is_absent() && c.retry.is_absent());
        assert!(matches!(tasks["d"], TaskLayer::Alias(_)));
    }

    #[test]
    fn an_orphan_task_side_declaration_fails_finalization() {
        let loaded = LoadedLayer::unattributed(layer(
            r#"{"name":"p","tasks":{"t":{"inherit":false}}}"#,
        ))
        .with_enabled([EnabledDecl {
            scope: EnabledScope::Task("t".into()),
            value: true,
            origin: Arc::new(Origin::new(
                DeclarationSource::file(OmniPath::new("a.yaml")),
                OmniPath::default(),
            )),
        }]);
        assert!(matches!(
            loaded.finalize_composed(),
            Err(FinalizeError::OrphanCacheEnabled { task }) if task == "t"
        ));
    }

    #[test]
    fn duplicate_plain_task_keys_are_rejected_before_insertion() {
        let error = serde_json::from_str::<ProjectLayer>(
            r#"{"tasks":{"t":{"exec":"first"},"t":{"exec":"second"}}}"#,
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("both name"), "{error}");
    }

    #[test]
    fn reserved_task_names_still_reject_shorthand_values() {
        let error = serde_json::from_str::<ProjectLayer>(
            r#"{"tasks":{"merge":"echo"}}"#,
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("task `merge`"), "{error}");
        assert!(
            error.contains("expected a task object or alias object"),
            "{error}"
        );
    }

    #[test]
    fn a_higher_layer_without_tasks_still_resolves_the_lower_map() {
        let mut lower = layer(r#"{"tasks":{"t":{"inherit":false}}}"#);
        lower.merge(layer(r#"{"name":"p"}"#));
        assert!(lower.tasks.as_value().unwrap().as_map().is_empty());
    }

    #[test]
    fn absent_and_explicit_empty_tasks_round_trip() {
        let absent = layer(r#"{"name":"p"}"#);
        assert!(absent.tasks.is_absent());
        let absent_json = serde_json::to_string(&absent).unwrap();
        assert!(!absent_json.contains("\"tasks\""), "{absent_json}");
        assert_eq!(layer(&absent_json), absent);

        let empty = layer(r#"{"name":"p","tasks":{}}"#);
        assert!(empty.tasks.as_value().unwrap().as_map().is_empty());
        let empty_json = serde_json::to_string(&empty).unwrap();
        assert!(empty_json.contains("\"tasks\":{}"), "{empty_json}");
        assert_eq!(layer(&empty_json), empty);
    }

    #[test]
    fn task_map_keeps_authored_order_in_value_and_operator_maps() {
        for json in [
            r#"{"tasks":{"z":{"exec":"z"},"a":{"exec":"a"}}}"#,
            r#"{"tasks":{"merge":{"z":{"exec":"z"},"a":{"exec":"a"}}}}"#,
        ] {
            let keys = layer(json)
                .tasks
                .as_value()
                .unwrap()
                .as_map()
                .keys()
                .cloned()
                .collect::<Vec<_>>();
            assert_eq!(keys, ["z", "a"], "{json}");
        }
    }

    #[test]
    fn layer_schema_nullability_follows_the_eager_field() {
        let schema =
            serde_json::to_value(schemars::schema_for!(ProjectLayer)).unwrap();
        let text = schema.to_string();
        assert!(text.contains("DictConfigOf"), "{text}");
        assert!(text.contains("ListConfigOf"), "{text}");

        let props = &schema["properties"];
        assert!(!props["name"].to_string().contains("\"null\""));
        assert!(
            props["description"].to_string().contains("\"null\""),
            "{}",
            props["description"]
        );
        assert!(!props["tasks"].to_string().contains("\"null\""));
        assert!(!props["extends"].to_string().contains("\"null\""));

        let cache = &schema["$defs"]["CacheLayer"]["properties"];
        assert!(cache["enabled"].to_string().contains("\"null\""));
        assert!(cache["remote"].to_string().contains("\"null\""));
        assert!(!cache["key"].to_string().contains("\"null\""));
        let key = &schema["$defs"]["CacheKeyLayer"]["properties"];
        assert!(key["defaults"].to_string().contains("\"null\""));
        assert!(!key["env"].to_string().contains("\"null\""));

        let task = &schema["$defs"]["TaskLongFormLayer"]["properties"];
        assert!(task["retry"].to_string().contains("\"null\""));
        assert!(!task["cache"].to_string().contains("\"null\""));
        assert!(!task["env"].to_string().contains("\"null\""));
        for field in ["enabled", "interactive", "persistent"] {
            assert!(
                !task[field].to_string().contains("\"null\""),
                "task `{field}` must reject null: {}",
                task[field]
            );
        }

        let glob = schema["$defs"]["MergeGlobLayer"]["anyOf"]
            .as_array()
            .expect("MergeGlobLayer anyOf");
        let object = glob
            .iter()
            .find(|branch| branch["properties"]["include"].is_object())
            .expect("include/exclude object arm");
        assert!(
            object.get("required").is_none()
                || !object["required"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|side| side == "include" || side == "exclude"),
            "glob sides must be optional: {object}"
        );
    }

    #[test]
    fn authored_tasks_schema_excludes_plain_operator_named_entries() {
        let schema = tasks_schema(&mut schemars::SchemaGenerator::default());
        let value = serde_json::to_value(schema).unwrap();
        let branch = &value["anyOf"][2];
        assert_eq!(
            branch["properties"]["merge"],
            serde_json::json!({"not": {}})
        );
        assert_eq!(
            branch["properties"]["replace"],
            serde_json::json!({"not": {}})
        );
    }

    #[test]
    fn authored_schema_has_inherit_and_the_finalized_schema_does_not() {
        let authored =
            serde_json::to_string(&schemars::schema_for!(ProjectLayer))
                .unwrap();
        assert!(authored.contains("\"inherit\""), "{authored}");
        assert!(authored.contains("TaskInput"), "{authored}");
        assert!(authored.contains("\"oneOf\""), "{authored}");
        assert!(!authored.contains("ShortForm"), "{authored}");

        let schema: serde_json::Value =
            serde_json::from_str(&authored).unwrap();
        let tasks = &schema["properties"]["tasks"];
        assert!(
            !tasks.to_string().contains("\"null\""),
            "tasks must stay non-nullable: {tasks}"
        );
        assert!(schema["$defs"]["TaskMap"].is_object(), "{schema}");
        for name in ["TaskInput", "TaskLongFormLayer", "TaskAliasLayer"] {
            assert!(
                schema["$defs"][name].is_object(),
                "missing {name}: {schema}"
            );
        }
        let defs = schema["$defs"].as_object().unwrap();
        assert!(
            !defs.keys().any(|name| name.contains("Repr")),
            "private representation leaked into the schema: {defs:?}"
        );

        let finalized = serde_json::to_string(&schemars::schema_for!(
            crate::TaskConfiguration
        ))
        .unwrap();
        assert!(!finalized.contains("\"inherit\""), "{finalized}");
    }

    #[test]
    fn shorthand_task_values_are_rejected_as_invalid_shapes() {
        for json in [
            r#"{"tasks":{"build":"cargo build"}}"#,
            r#"{"tasks":{"build":["cargo","build"]}}"#,
        ] {
            let error = serde_json::from_str::<ProjectLayer>(json).unwrap_err();
            let message = error.to_string();
            assert!(message.contains("task `build`"), "{message}");
            assert!(
                message.contains("expected a task object or alias object"),
                "{message}"
            );
        }
    }

    #[test]
    fn absent_field_does_not_override_on_merge() {
        let mut base = layer(
            r#"{"name":"a","cache":{"enabled":false,"key":{"defaults":false}}}"#,
        );
        base.merge(layer(r#"{"cache":{"key":{"env":["E"]}}}"#));
        let cache = base.cache.into_value().unwrap();
        assert_eq!(cache.enabled, Presence::Value(Some(false)));
        assert_eq!(
            cache.key.into_value().unwrap().defaults,
            Presence::Value(Some(false))
        );
        assert_eq!(base.name.as_value().map(String::as_str), Some("a"));
    }

    #[test]
    fn explicit_default_overrides_on_merge() {
        let mut base = layer(r#"{"cache":{"key":{"defaults":false}}}"#);
        base.merge(layer(r#"{"cache":{"key":{"defaults":true}}}"#));
        assert_eq!(
            base.cache
                .into_value()
                .unwrap()
                .key
                .into_value()
                .unwrap()
                .defaults,
            Presence::Value(Some(true))
        );
    }

    #[test]
    fn base_is_replaced_not_inherited() {
        let mut l = layer(r#"{"base":true}"#);
        l.merge(layer(r#"{"name":"c"}"#));
        assert!(!l.base);
    }

    #[test]
    fn composed_task_declarations_stay_out_of_the_config_format() {
        let first = serde_json::json!({"dependencies": {"replace": []}});
        let mut composed =
            layer(&format!(r#"{{"tasks":{{"build":{first}}}}}"#));
        assert_eq!(
            serde_json::to_value(&composed).unwrap()["tasks"]["build"],
            first
        );

        let append = serde_json::json!({"append": ["lint"]});
        let higher = serde_json::json!({
            "tasks": {"build": {"dependencies": append.clone()}}
        });
        composed.merge(layer(&higher.to_string()));
        assert!(serde_json::to_value(&composed).is_err());
        let tasks = std::mem::take(&mut composed.tasks).into_value().unwrap();
        let mut map = resolve_task_map(tasks).into_map();
        let TaskLayer::Normal(declarations) =
            map.shift_remove("build").unwrap()
        else {
            panic!("normal task")
        };
        let finalized =
            serde_json::to_value(declarations.fold(|_, _| {}).finalize())
                .unwrap();
        assert_eq!(finalized["dependencies"], append);
    }

    fn finalized(json: &str) -> ProjectConfiguration {
        layer(json).finalize().unwrap()
    }

    #[test]
    fn finalizing_a_single_layer_equals_eager_deserialization() {
        let docs = [
            r#"{"name":"a"}"#,
            r#"{"name":"a","base":true,"extends":["x.yaml","y.yaml"],
            "description":"d","dependencies":{"prepend":["p"]},
            "env":{"vars":{"A":"1"}},"output_logs":"never",
            "meta":{"k":"v"},
            "cache":{"enabled":false,"key":{"defaults":false,"env":["E"],
                     "files":{"include":["i"]}},
                     "output":{"files":"o","logs":false}},
            "tasks":{"s":{"exec":"echo hi"},"a":{"exec":["x","y"]},
              "t":{"exec":"c","dependencies":["^t"],"with":["w"],
                   "args":{"k":1},"enabled":"true","interactive":true,
                   "cache":{"key":{"env":["T"]},"output":{"logs":false}},
                   "env":{"vars":{"B":"2"}}}}}"#,
            r#"{"name":"a","dependencies":[],"env":{},"cache":{},
            "tasks":{"replace":{"t":{}}}}"#,
        ];
        for doc in docs {
            assert_eq!(finalized(doc), eager(doc), "{doc}");
        }
    }

    #[test]
    fn finalize_applies_defaults_for_omissions() {
        let c = finalized(r#"{"name":"a","cache":{"output":{"files":"o"}}}"#);
        assert!(!c.base);
        assert!(c.cache.output.logs);
        assert_eq!(c.dependencies, list_config_default());
    }

    #[test]
    fn finalize_requires_a_name() {
        let err = layer(r#"{"base":true}"#).finalize().unwrap_err();
        assert_eq!(err, MissingProjectName);
    }

    #[test]
    fn loaded_layer_merge_takes_the_later_origin() {
        let mut a = LoadedLayer::from_file(
            OmniPath::new("a/p.yaml"),
            OmniPath::new("a"),
            layer(r#"{"name":"a","base":true}"#),
        );
        a.merge(LoadedLayer::from_file(
            OmniPath::new("b/p.yaml"),
            OmniPath::new("b"),
            layer(r#"{"description":"d"}"#),
        ));
        assert_eq!(a.file(), &OmniPath::new("b/p.yaml"));
        assert_eq!(a.dir(), &OmniPath::new("b"));
        assert_eq!(a.layer.name.as_value().map(String::as_str), Some("a"));
        assert!(!a.layer.base);
    }

    fn composed(docs: &[&str]) -> FinalizedProject {
        let mut it = docs.iter().map(|d| LoadedLayer::unattributed(layer(d)));
        let mut acc = it.next().unwrap();
        for next in it {
            acc.merge(next);
        }
        acc.finalize_composed().unwrap()
    }

    #[test]
    fn omitted_logs_survive_composition_and_task_inheritance() {
        let out = composed(&[
            r#"{"name":"a","cache":{"output":{"logs":false}},
            "tasks":{"t":{"exec":"x"},"s":{"exec":"echo"}}}"#,
            r#"{"cache":{"key":{"env":["E"]}},
            "tasks":{"t":{"cache":{"key":{"env":["T"]}}}}}"#,
        ]);
        assert!(!out.config.cache.output.logs);
        assert!(!out.task_cache["t"].output.logs);
        assert!(!out.task_cache["s"].output.logs);
    }

    #[test]
    fn project_cache_remote_false_is_inherited_and_a_task_can_override_it() {
        let out = composed(&[
            r#"{"name":"a","cache":{"remote":false},
            "tasks":{"t":{"exec":"x"},"s":{"exec":"echo"},
                     "u":{"exec":"y","cache":{"remote":true}}}}"#,
            r#"{"tasks":{"t":{"cache":{"key":{"env":["T"]}}}}}"#,
        ]);
        assert_eq!(out.task_cache["t"].remote, Some(false));
        assert_eq!(out.task_cache["s"].remote, Some(false));
        assert_eq!(out.task_cache["u"].remote, Some(true));
    }

    #[test]
    fn explicit_task_default_overrides_the_project_value() {
        let out =
            composed(&[r#"{"name":"a","cache":{"output":{"logs":false}},
            "tasks":{"t":{"cache":{"output":{"logs":true}}}}}"#]);
        assert!(out.task_cache["t"].output.logs);
    }

    #[test]
    fn project_to_task_cache_keeps_per_side_glob_presence() {
        let out = composed(&[
            r#"{"name":"a","cache":{"key":{"files":{"include":["i"],
            "exclude":["x"]}}},
            "tasks":{"t":{"cache":{"key":{"files":{"include":{"append":["j"]}}}}}}}"#,
        ]);
        let files = out.task_cache["t"].key.files.clone().normalize();
        assert_eq!(files.exclude.len(), 1);
        assert_eq!(files.include.len(), 2);
    }

    #[test]
    fn extendee_ids_normalize_forms() {
        use omni_core::ExtensionGraphNode;

        let ids = |json: &str| {
            LoadedLayer::unattributed(layer(json))
                .extendee_ids()
                .to_vec()
        };
        assert_eq!(
            ids(r#"{"name":"p","extends":"a.yaml"}"#),
            [OmniPath::new("a.yaml")]
        );
        assert_eq!(
            ids(r#"{"name":"p","extends":["a.yaml","b.yaml"]}"#),
            [OmniPath::new("a.yaml"), OmniPath::new("b.yaml")]
        );
        assert!(ids(r#"{"name":"p"}"#).is_empty());
    }

    #[test]
    fn base_projects_run_no_tasks_and_skip_task_resolution() {
        let out = composed(&[
            r#"{"name":"a","base":true,"tasks":{"t":{"extends":"gone"}}}"#,
        ]);
        assert!(out.task_cache.is_empty());
        assert!(out.config.tasks.as_map().contains_key("t"));
    }

    #[test]
    fn unknown_task_extendee_fails_composition() {
        let l = LoadedLayer::unattributed(layer(
            r#"{"name":"a","tasks":{"t":{"extends":"gone"}}}"#,
        ));
        assert!(matches!(
            l.finalize_composed(),
            Err(FinalizeError::TaskExtension(_))
        ));
    }

    #[test]
    fn task_nulls_keep_project_cache_values_and_do_not_mismatch() {
        let out = composed(&[
            r#"{"name":"a","cache":{"enabled":false,"remote":false,
            "key":{"defaults":false,"env":["PROJECT"],
            "files":{"include":["src/**"],"exclude":["generated/**"]}}},
            "tasks":{"t":{"exec":"x"}}}"#,
            r#"{"tasks":{"t":{"cache":{"enabled":null,"remote":null,
            "key":{"defaults":null}}}}}"#,
        ]);
        let cache = &out.task_cache["t"];
        assert_eq!(cache.enabled, Some(false));
        assert_eq!(cache.remote, Some(false));
        assert_eq!(cache.key.defaults, Some(false));
        assert_eq!(cache.key.env.to_vec_inner(), ["PROJECT"]);
        let files = cache.key.files.clone().normalize();
        assert_eq!(files.include.len(), 1);
        assert_eq!(files.exclude.len(), 1);
        assert!(out.task_cache_enabled.contains_key("t"));
    }

    #[test]
    fn task_null_defaults_keeps_project_env_and_files() {
        let out = composed(&[
            r#"{"name":"a","cache":{"key":{"env":["PROJECT"],
            "files":["src/**"]}},"tasks":{"t":{"exec":"x"}}}"#,
            r#"{"tasks":{"t":{"cache":{"key":{"defaults":null}}}}}"#,
        ]);
        let key = &out.task_cache["t"].key;
        assert_eq!(key.env.to_vec_inner(), ["PROJECT"]);
        assert_eq!(key.files.clone().normalize().include.len(), 1);
    }

    #[test]
    fn a_task_replace_barrier_is_not_resurrected_by_the_project() {
        let out = composed(&[
            r#"{"name":"a","cache":{"key":{"env":["PROJECT"]}},
            "tasks":{"t":{"exec":"x"}}}"#,
            r#"{"tasks":{"t":{"cache":{"key":{"env":{"replace":[]}}}}}}"#,
            r#"{"tasks":{"t":{"cache":{"key":{"env":{"append":["NEW"]}}}}}}"#,
        ]);
        assert_eq!(
            out.task_cache["t"].key.env.to_vec_inner(),
            vec!["NEW".to_string()]
        );
    }

    #[test]
    fn glob_include_append_keeps_the_project_exclude_side() {
        let out = composed(&[
            r#"{"name":"a","cache":{"key":{"files":{"include":["src/**"],
            "exclude":["generated/**"]}}},"tasks":{"t":{"exec":"x"}}}"#,
            r#"{"tasks":{"t":{"cache":{"key":{"files":
            {"include":{"append":["extra/**"]}}}}}}}"#,
        ]);
        let files = out.task_cache["t"].key.files.clone().normalize();
        assert_eq!(files.include.len(), 2);
        assert_eq!(files.exclude.len(), 1);
    }

    #[test]
    fn glob_bare_append_folds_into_the_include_side() {
        let out = composed(&[
            r#"{"name":"a","cache":{"key":{"files":{"include":["src/**"],
            "exclude":["generated/**"]}}},"tasks":{"t":{"exec":"x"}}}"#,
            r#"{"tasks":{"t":{"cache":{"key":{"files":
            {"append":["extra/**"]}}}}}}"#,
        ]);
        let files = out.task_cache["t"].key.files.clone().normalize();
        assert_eq!(files.include.len(), 2);
        assert_eq!(files.exclude.len(), 1);
    }

    #[test]
    fn glob_side_null_is_rejected_and_replace_clears_the_side() {
        assert!(
            serde_json::from_str::<ProjectLayer>(
                r#"{"cache":{"key":{"files":{"include":null}}}}"#
            )
            .is_err()
        );
        let out = composed(&[
            r#"{"name":"a","cache":{"key":{"files":{"include":["src/**"],
            "exclude":["generated/**"]}}},"tasks":{"t":{"exec":"x"}}}"#,
            r#"{"tasks":{"t":{"cache":{"key":{"files":
            {"include":{"replace":[]}}}}}}}"#,
        ]);
        let files = out.task_cache["t"].key.files.clone().normalize();
        assert!(files.include.is_empty());
        assert_eq!(files.exclude.len(), 1);
    }

    #[test]
    fn output_logs_null_clears_only_the_task_layer() {
        let out = composed(&[r#"{"name":"a","output_logs":"failed",
            "tasks":{"t":{"exec":"x","output_logs":{"new":"all"}},
            "u":{"exec":"y","output_logs":null}}}"#]);
        let t = out.config.tasks.as_map()["t"].output_logs.unwrap();
        assert_eq!(t.normalized().0, Some(LogsDisplay::All));
        assert!(out.config.tasks.as_map()["u"].output_logs.is_none());
        assert!(out.config.output_logs.is_some());
    }

    #[test]
    fn output_logs_empty_split_is_absent_but_a_facet_clear_is_present() {
        let empty = layer(r#"{"tasks":{"t":{"output_logs":{}}}}"#);
        let TaskLayer::Normal(declarations) =
            &empty.tasks.as_value().unwrap().as_map()["t"]
        else {
            panic!("normal task")
        };
        assert!(declarations.first_task().unwrap().output_logs.is_absent());

        let cleared = layer(r#"{"tasks":{"t":{"output_logs":{"new":null}}}}"#);
        let TaskLayer::Normal(declarations) =
            &cleared.tasks.as_value().unwrap().as_map()["t"]
        else {
            panic!("normal task")
        };
        assert!(matches!(
            declarations.first_task().unwrap().output_logs,
            Presence::Value(Some(OutputLogsLayer::Split(_)))
        ));
    }

    #[test]
    fn output_logs_keeps_the_eager_unknown_field_behavior() {
        let out =
            composed(&[r#"{"name":"a","tasks":{"t":{"exec":"x","output_logs":
            {"new":"all","unknown":1}}}}"#]);
        let logs = out.config.tasks.as_map()["t"].output_logs.unwrap();
        assert_eq!(logs.normalized().0, Some(LogsDisplay::All));
    }

    #[test]
    fn redaction_names_reject_null_and_the_outer_policy_accepts_it() {
        for json in [
            r#"{"redact":{"env":{"only":null}}}"#,
            r#"{"redact":{"env":{"except":null}}}"#,
        ] {
            assert!(
                serde_json::from_str::<ProjectLayer>(json).is_err(),
                "{json}"
            );
        }
        let cleared = layer(r#"{"redact":{"args":null}}"#);
        let redact = cleared.redact.into_value().unwrap();
        assert_eq!(redact.args, Presence::Value(None));
    }

    #[test]
    fn env_vars_reject_null_for_projects_and_tasks() {
        assert!(
            serde_json::from_str::<ProjectLayer>(r#"{"env":{"vars":null}}"#)
                .is_err()
        );
        assert!(
            serde_json::from_str::<ProjectLayer>(
                r#"{"tasks":{"t":{"env":{"vars":null}}}}"#
            )
            .is_err()
        );
    }

    #[test]
    fn two_explicit_layers_can_clear_description() {
        let out = composed(&[
            r#"{"name":"a","description":"x","tasks":{"t":{"exec":"x"}}}"#,
            r#"{"description":null}"#,
        ]);
        assert!(out.config.description.is_none());
    }

    #[test]
    fn redact_mode_and_inputs_null_are_absence_equivalent() {
        let cleared = layer(r#"{"redact":{"mode":null,"inputs":null}}"#);
        let redact = cleared.redact.into_value().unwrap();
        assert_eq!(redact.mode, Presence::Value(None));
        assert_eq!(redact.inputs, Presence::Value(None));

        let out = composed(&[
            r#"{"name":"a","tasks":{"t":{"exec":"x","redact":{"mode":"all"}}}}"#,
        ]);
        assert_eq!(
            out.config.tasks.as_map()["t"].redact.mode,
            Some(crate::RedactMode::All)
        );
        assert!(out.config.tasks.as_map()["t"].redact.check(false).is_err());
    }

    #[test]
    fn an_extends_template_value_is_cleared_by_a_task_null() {
        let out = composed(&[
            r#"{"name":"a","tasks":{"tpl":{"base":true,"exec":"t",
            "description":"template"},"t":{"extends":"tpl"}}}"#,
            r#"{"tasks":{"t":{"description":null}}}"#,
        ]);
        assert!(out.config.tasks.as_map()["t"].description.is_none());
    }

    #[test]
    fn redaction_only_names_union_across_layers() {
        let out = composed(&[
            r#"{"name":"a","redact":{"env":["SECRET"]},"tasks":{"t":{"exec":"x"}}}"#,
            r#"{"redact":{"env":{"only":["OTHER"]}}}"#,
        ]);
        let env = out.config.redact.env.unwrap().detail();
        assert_eq!(env.only, vec!["SECRET", "OTHER"]);
    }

    #[test]
    fn task_redact_clear_keeps_the_project_policy() {
        let out = composed(&[r#"{"name":"a","redact":{"env":["SECRET"]},
            "tasks":{"t":{"exec":"x","redact":{"env":["TASK"]}},
            "u":{"exec":"y","redact":{"env":null}}}}"#]);
        let t = out.config.tasks.as_map()["t"].redact.env.as_ref().unwrap();
        assert_eq!(t.detail().only, vec!["TASK"]);
        assert!(out.config.tasks.as_map()["u"].redact.env.is_none());
        assert!(out.config.redact.env.is_some());
    }

    #[test]
    fn redaction_all_null_clears_the_facet() {
        let mut first =
            layer(r#"{"redact":{"env":{"all":true,"only":["A"]}}}"#);
        first.merge(layer(r#"{"redact":{"env":{"all":null}}}"#));
        let env = first.redact.into_value().unwrap().env;
        let Presence::Value(Some(policy)) = env else {
            panic!("policy present")
        };
        let RedactPolicyLayer::Detailed(detail) = policy else {
            panic!("detailed")
        };
        assert_eq!(detail.all, Presence::Value(None));
        assert_eq!(detail.only, Presence::Value(vec!["A".to_string()]));
    }

    #[test]
    fn env_vars_absent_empty_and_replace_round_trip() {
        let absent = layer(r#"{"name":"a"}"#);
        assert!(!serde_json::to_string(&absent).unwrap().contains("env"));

        let empty = layer(r#"{"name":"a","env":{"vars":{}}}"#);
        let json = serde_json::to_string(&empty).unwrap();
        assert!(json.contains(r#""env":{"vars":{}}"#), "{json}");
        assert_eq!(layer(&json), empty);

        let replace = layer(r#"{"name":"a","env":{"vars":{"replace":{}}}}"#);
        let json = serde_json::to_string(&replace).unwrap();
        assert!(json.contains(r#""env":{"vars":{"replace":{}}}"#), "{json}");
        assert_eq!(layer(&json), replace);

        let finalized = empty.finalize().unwrap();
        assert!(!serde_json::to_string(&finalized).unwrap().contains("vars"));
    }

    #[test]
    fn inherit_false_with_a_null_exec_is_a_fresh_commandless_task() {
        let out = composed(&[
            r#"{"name":"a","tasks":{"t":{"exec":"old"}}}"#,
            r#"{"tasks":{"t":{"inherit":false,"exec":null}}}"#,
        ]);
        let t = &out.config.tasks.as_map()["t"];
        assert!(t.exec.is_none());
        assert!(!t.base);
    }

    #[test]
    fn inherit_false_base_markers_are_fresh_or_suppressing() {
        // A fresh template replaces the earlier task, then resolves: the
        // extender sees no inherited command instead of the earlier one.
        let fresh = composed(&[
            r#"{"name":"a","tasks":{"t":{"exec":"old"}}}"#,
            r#"{"tasks":{"t":{"inherit":false,"base":true},
            "u":{"extends":"t"}}}"#,
        ]);
        assert!(!fresh.config.tasks.as_map().contains_key("t"));
        assert!(fresh.config.tasks.as_map()["u"].exec.is_none());

        let suppressed = composed(&[
            r#"{"name":"a","tasks":{"t":{"exec":"old"}}}"#,
            r#"{"tasks":{"t":{"inherit":false,"base":false}}}"#,
        ]);
        assert!(!suppressed.config.tasks.as_map().contains_key("t"));
    }

    #[test]
    fn explicit_project_enabled_then_clear_does_not_mismatch() {
        let out = composed(&[
            r#"{"name":"a","cache":{"enabled":true},"tasks":{"t":{"exec":"x"}}}"#,
            r#"{"cache":{"enabled":null}}"#,
        ]);
        assert!(out.config.cache.enabled.is_none());
        assert_eq!(
            out.task_cache_enabled["t"].source,
            CacheEnabledSource::HostFallback
        );
    }

    mod side_enabled {
        use super::*;
        use crate::ContributorId;

        fn plugin(id: &str) -> Arc<Origin> {
            Arc::new(Origin::new(
                DeclarationSource::contributor(ContributorId::new(id)),
                OmniPath::default(),
            ))
        }

        fn applied(file: &str) -> Arc<Origin> {
            Arc::new(Origin::new(
                DeclarationSource::file(OmniPath::new(file)),
                OmniPath::default(),
            ))
        }

        fn task_decl(
            task: &str,
            value: bool,
            origin: Arc<Origin>,
        ) -> EnabledDecl {
            EnabledDecl {
                scope: EnabledScope::Task(task.into()),
                value,
                origin,
            }
        }

        fn project_decl(value: bool, origin: Arc<Origin>) -> EnabledDecl {
            EnabledDecl {
                scope: EnabledScope::Project,
                value,
                origin,
            }
        }

        /// The explicit layer is `doc`; `decls` are side declarations.
        fn finalize(doc: &str, decls: Vec<EnabledDecl>) -> FinalizedProject {
            LoadedLayer::unattributed(layer(doc))
                .with_enabled(decls)
                .finalize_composed()
                .unwrap()
        }

        fn decided(p: &FinalizedProject) -> (bool, CacheEnabledSource) {
            let d = p.task_cache_enabled["t"];
            (d.value, d.source)
        }

        fn effective(p: &FinalizedProject) -> Option<bool> {
            p.task_cache["t"].enabled
        }

        const BARE: &str = r#"{"name":"a","tasks":{"t":{"exec":"echo"}}}"#;
        const PROJECT_FALSE: &str = r#"{"name":"a","cache":{"enabled":false},"tasks":{"t":{"exec":"echo"}}}"#;

        use CacheEnabledSource::*;

        #[test]
        fn c01_row3_plugin_task_false() {
            let p = finalize(BARE, vec![task_decl("t", false, plugin("a"))]);
            assert_eq!(decided(&p), (false, Plugin));
            assert_eq!(effective(&p), Some(false));
            assert_eq!(p.task_cache_enabled_scope["t"], CacheScope::Task);
        }

        #[test]
        fn c01_row4_plugin_task_true() {
            let p = finalize(BARE, vec![task_decl("t", true, plugin("a"))]);
            assert_eq!(decided(&p), (true, Plugin));
            assert_eq!(effective(&p), Some(true));
        }

        #[test]
        fn c01_row5_plugin_project_false() {
            let p = finalize(BARE, vec![project_decl(false, plugin("a"))]);
            assert_eq!(decided(&p), (false, Plugin));
            assert_eq!(p.task_cache_enabled_scope["t"], CacheScope::Project);
        }

        #[test]
        fn c01_row6_plugin_task_beats_plugin_project() {
            let p = finalize(
                BARE,
                vec![
                    task_decl("t", true, plugin("a")),
                    project_decl(false, plugin("a")),
                ],
            );
            assert_eq!(decided(&p), (true, Plugin));
            assert_eq!(p.task_cache_enabled_scope["t"], CacheScope::Task);
        }

        #[test]
        fn c01_row7_authored_project_beats_plugin_task() {
            let p = finalize(
                PROJECT_FALSE,
                vec![
                    task_decl("t", true, plugin("a")),
                    project_decl(true, plugin("a")),
                ],
            );
            assert_eq!(decided(&p), (false, ProjectExplicit));
            assert_eq!(effective(&p), Some(false));
            assert!(p.task_cache_enabled_scope.is_empty());
        }

        #[test]
        fn c01_row8_authored_task_beats_everything() {
            let p = finalize(
                r#"{"name":"a","cache":{"enabled":true},"tasks":{"t":{"exec":"x","cache":{"enabled":false}}}}"#,
                vec![
                    task_decl("t", true, plugin("a")),
                    project_decl(true, plugin("a")),
                ],
            );
            assert_eq!(decided(&p), (false, TaskExplicit));
            assert_eq!(effective(&p), Some(false));
        }

        #[test]
        fn c01_row9_authored_task_true_over_false_project_and_plugins() {
            let p = finalize(
                r#"{"name":"a","cache":{"enabled":false},"tasks":{"t":{"exec":"x","cache":{"enabled":true}}}}"#,
                vec![
                    task_decl("t", false, plugin("a")),
                    project_decl(false, plugin("a")),
                ],
            );
            assert_eq!(decided(&p), (true, TaskExplicit));
        }

        #[test]
        fn an_applied_task_value_beats_an_explicit_project_value() {
            let p = finalize(
                PROJECT_FALSE,
                vec![task_decl("t", true, applied("apply.yaml"))],
            );
            assert_eq!(decided(&p), (true, TaskExplicit));
            // The replayed project value is replaced in the effective cache.
            assert_eq!(effective(&p), Some(true));
            assert!(p.task_cache_enabled_scope.is_empty());
            assert!(p.task_cache_enabled_file.contains_key("t"));
        }

        #[test]
        fn an_explicit_task_value_beats_an_applied_task_value() {
            let p = finalize(
                r#"{"name":"a","tasks":{"t":{"exec":"x","cache":{"enabled":false}}}}"#,
                vec![task_decl("t", true, applied("apply.yaml"))],
            );
            assert_eq!(decided(&p), (false, TaskExplicit));
            assert_eq!(effective(&p), Some(false));
        }

        #[test]
        fn an_explicit_project_value_beats_an_applied_project_value() {
            let p = finalize(
                PROJECT_FALSE,
                vec![project_decl(true, applied("apply.yaml"))],
            );
            assert_eq!(decided(&p), (false, ProjectExplicit));
        }

        #[test]
        fn an_applied_project_value_beats_a_plugin_task_value() {
            let p = finalize(
                BARE,
                vec![
                    task_decl("t", true, plugin("a")),
                    project_decl(false, applied("apply.yaml")),
                ],
            );
            assert_eq!(decided(&p), (false, ProjectExplicit));
        }

        #[test]
        fn the_later_plugin_wins_within_a_tier_and_scope() {
            let forward = finalize(
                BARE,
                vec![
                    project_decl(true, plugin("a")),
                    project_decl(false, plugin("b")),
                ],
            );
            assert_eq!(decided(&forward), (false, Plugin));
            let reversed = finalize(
                BARE,
                vec![
                    project_decl(false, plugin("b")),
                    project_decl(true, plugin("a")),
                ],
            );
            assert_eq!(decided(&reversed), (true, Plugin));
        }

        #[test]
        fn an_earlier_plugin_task_beats_a_later_plugin_project() {
            let p = finalize(
                BARE,
                vec![
                    task_decl("t", true, plugin("a")),
                    project_decl(false, plugin("b")),
                ],
            );
            assert_eq!(decided(&p), (true, Plugin));
        }

        #[test]
        fn a_plugin_decision_has_an_origin_and_no_file() {
            let p = finalize(BARE, vec![task_decl("t", true, plugin("a"))]);
            assert!(!p.task_cache_enabled_file.contains_key("t"));
            let origin = &p.task_cache_enabled_origin["t"];
            assert_eq!(origin.source.contributor_id().unwrap().as_str(), "a");
        }

        #[test]
        fn a_side_declaration_for_another_task_changes_nothing() {
            let p = finalize(
                r#"{"name":"a","tasks":{"t":{"exec":"echo"},"u":{"exec":"echo"}}}"#,
                vec![task_decl("u", false, plugin("a"))],
            );
            assert_eq!(decided(&p), (true, HostFallback));
            assert_eq!(effective(&p), None);
            assert_eq!(p.task_cache_enabled["u"].source, Plugin);
        }

        #[test]
        fn side_declarations_are_not_inherited_through_task_extends() {
            let p = finalize(
                r#"{"name":"a","tasks":{"base":{"base":true,"exec":"x"},"t":{"extends":"base","exec":"y"}}}"#,
                vec![task_decl("base", false, plugin("a"))],
            );
            assert_eq!(decided(&p), (true, HostFallback));
        }

        #[test]
        fn without_side_declarations_the_host_fallback_keeps_none() {
            let p = finalize(BARE, vec![]);
            assert_eq!(decided(&p), (true, HostFallback));
            assert_eq!(effective(&p), None);
        }

        #[test]
        fn merging_layers_keeps_side_declarations_in_order() {
            let mut a = LoadedLayer::unattributed(layer(BARE))
                .with_enabled([project_decl(true, plugin("a"))]);
            a.merge(
                LoadedLayer::unattributed(layer("{}"))
                    .with_enabled([project_decl(false, plugin("b"))]),
            );
            let p = a.finalize_composed().unwrap();
            assert_eq!(decided(&p), (false, Plugin));
        }
        #[test]
        fn a_task_enabled_clear_lets_an_applied_task_declaration_decide() {
            // The second layer clears the explicit task tier; the applied
            // declaration still decides.
            let p = {
                let mut loaded = LoadedLayer::unattributed(layer(
                    r#"{"name":"a","tasks":{"t":{"exec":"x","cache":{"enabled":true}}}}"#,
                ));
                loaded.merge(LoadedLayer::unattributed(layer(
                    r#"{"tasks":{"t":{"cache":{"enabled":null}}}}"#,
                )));
                loaded
                    .with_enabled([task_decl(
                        "t",
                        false,
                        applied("apply.yaml"),
                    )])
                    .finalize_composed()
                    .unwrap()
            };
            assert_eq!(decided(&p), (false, TaskExplicit));
            assert!(p.task_cache_enabled_applied.contains_key("t"));
            assert!(p.task_cache_enabled_file.contains_key("t"));
            assert_eq!(effective(&p), Some(false));
        }

        #[test]
        fn a_task_enabled_clear_without_applied_or_plugin_falls_back() {
            let p = {
                let mut loaded = LoadedLayer::unattributed(layer(
                    r#"{"name":"a","tasks":{"t":{"exec":"x","cache":{"enabled":true}}}}"#,
                ));
                loaded.merge(LoadedLayer::unattributed(layer(
                    r#"{"tasks":{"t":{"cache":{"enabled":null}}}}"#,
                )));
                loaded.finalize_composed().unwrap()
            };
            assert_eq!(decided(&p), (true, HostFallback));
        }

        #[test]
        fn a_task_enabled_clear_falls_back_to_the_project_tier() {
            let p = {
                let mut loaded = LoadedLayer::unattributed(layer(
                    r#"{"name":"a","cache":{"enabled":false},
                    "tasks":{"t":{"exec":"x","cache":{"enabled":true}}}}"#,
                ));
                loaded.merge(LoadedLayer::unattributed(layer(
                    r#"{"tasks":{"t":{"cache":{"enabled":null}}}}"#,
                )));
                loaded.finalize_composed().unwrap()
            };
            assert_eq!(decided(&p), (false, ProjectExplicit));
        }

        #[test]
        fn a_project_enabled_clear_lets_an_applied_project_declaration_decide()
        {
            let p = {
                let mut loaded = LoadedLayer::unattributed(layer(
                    r#"{"name":"a","cache":{"enabled":true},
                    "tasks":{"t":{"exec":"x"}}}"#,
                ));
                loaded.merge(LoadedLayer::unattributed(layer(
                    r#"{"cache":{"enabled":null}}"#,
                )));
                loaded
                    .with_enabled([project_decl(false, applied("apply.yaml"))])
                    .finalize_composed()
                    .unwrap()
            };
            assert_eq!(decided(&p), (false, ProjectExplicit));
            assert!(p.task_cache_enabled_applied.contains_key("t"));
        }
    }
}
