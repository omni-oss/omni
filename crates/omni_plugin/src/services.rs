//! Host-service trait views and invocation contexts.

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use omni_config_types::TeraExprBoolean;
use omni_retry_config::{ConfigDuration, JitterConfiguration, RetryStrategy};
use omni_task_output_logs::LogsDisplay;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::command::Command;
use crate::error::{ErrorKind, ProjectDiscoveryError};
use crate::limits::{LimitId, LimitViolation, Limits};
use crate::path::{
    FinalTaskKey, InputPath, PathPattern, ProjectRootId, WorkspacePath,
};
use crate::query::{
    CatalogQueryRequest, CatalogQueryResponse, ClaimQueryRequest,
    ClaimQueryResponse, Cursor, PageQuery,
};
use crate::state::{StateSnapshot, StateValue};

/// Restricts a derived record decoder to its object form.
///
/// Serde's derived struct decoder also accepts a positional sequence. The
/// contract's fixed records are objects, so every final observe record checks
/// the JSON kind before decoding its shadow struct.
macro_rules! object_only_deserialize {
    ($ty:ty, $wire:ident, $expecting:literal) => {
        impl<'de> Deserialize<'de> for $ty {
            fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
            where
                D: serde::Deserializer<'de>,
            {
                struct ObjectVisitor;

                impl<'de> serde::de::Visitor<'de> for ObjectVisitor {
                    type Value = $ty;

                    fn expecting(
                        &self,
                        formatter: &mut std::fmt::Formatter<'_>,
                    ) -> std::fmt::Result {
                        formatter.write_str($expecting)
                    }

                    fn visit_map<A>(
                        self,
                        map: A,
                    ) -> Result<Self::Value, A::Error>
                    where
                        A: serde::de::MapAccess<'de>,
                    {
                        $wire::deserialize(
                            serde::de::value::MapAccessDeserializer::new(map),
                        )
                    }
                }

                deserializer.deserialize_map(ObjectVisitor)
            }
        }
    };
}

fn string_only<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: DeserializeOwned,
{
    let value = String::deserialize(deserializer)?;
    serde_json::from_value(Value::String(value))
        .map_err(serde::de::Error::custom)
}

fn optional_string_only<'de, D, T>(
    deserializer: D,
) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: DeserializeOwned,
{
    let value = Option::<String>::deserialize(deserializer)?;
    match value {
        Some(value) => serde_json::from_value(Value::String(value))
            .map(Some)
            .map_err(serde::de::Error::custom),
        None => Ok(None),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RootStateMirror {
    pub root: ProjectRootId,
    pub state: Option<StateValue>,
}

#[async_trait]
pub trait TrackedInputs: Send + Sync {
    async fn read(
        &self,
        request: ReadRequest,
    ) -> Result<ReadObservation, ProjectDiscoveryError>;
    async fn exists(
        &self,
        request: ExistsRequest,
    ) -> Result<bool, ProjectDiscoveryError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadRequest {
    pub root: ProjectRootId,
    pub path: InputPath,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadObservation {
    Found { path: WorkspacePath, bytes: Vec<u8> },
    Missing { path: WorkspacePath },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExistsRequest {
    pub root: ProjectRootId,
    pub path: InputPath,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReadKind {
    File,
    Directory,
    Fifo,
    Device,
    SymlinkOrReparse,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadClassification {
    Found,
    Missing,
    Denied,
    Unavailable,
    LimitExceeded,
    Containment,
}

impl ReadClassification {
    pub fn error_kind(self) -> Option<ErrorKind> {
        match self {
            Self::Found | Self::Missing => None,
            Self::Denied => Some(ErrorKind::ReadDenied),
            Self::Unavailable | Self::Containment => {
                Some(ErrorKind::InputUnavailable)
            }
            Self::LimitExceeded => Some(ErrorKind::LimitExceeded),
        }
    }
}

pub fn classify_read(
    authorized: bool,
    exists: bool,
    kind: Option<ReadKind>,
    unreadable: bool,
    containment_escape: bool,
    bytes: u64,
    budget_remaining: u64,
) -> ReadClassification {
    if !authorized {
        return ReadClassification::Denied;
    }
    if containment_escape {
        return ReadClassification::Containment;
    }
    if !exists {
        return ReadClassification::Missing;
    }
    match kind {
        Some(ReadKind::SymlinkOrReparse) => {
            return ReadClassification::Containment;
        }
        Some(ReadKind::Fifo)
        | Some(ReadKind::Device)
        | Some(ReadKind::Directory) => return ReadClassification::Unavailable,
        Some(ReadKind::File) => {}
        None => return ReadClassification::Unavailable,
    }
    if unreadable {
        return ReadClassification::Unavailable;
    }
    if bytes > budget_remaining {
        return ReadClassification::LimitExceeded;
    }
    ReadClassification::Found
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrackedObservation {
    Found { digest: String },
    Missing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Revalidation {
    Unchanged,
    Created,
    Deleted,
    Changed,
}

impl Revalidation {
    pub fn reuse_valid(self) -> bool {
        self == Self::Unchanged
    }
}

pub fn revalidate(
    previous: &TrackedObservation,
    current: Option<&str>,
) -> Revalidation {
    match (previous, current) {
        (TrackedObservation::Missing, None) => Revalidation::Unchanged,
        (TrackedObservation::Missing, Some(_)) => Revalidation::Created,
        (TrackedObservation::Found { .. }, None) => Revalidation::Deleted,
        (TrackedObservation::Found { digest }, Some(current)) => {
            if digest == current {
                Revalidation::Unchanged
            } else {
                Revalidation::Changed
            }
        }
    }
}

#[async_trait]
pub trait IndexView: Send + Sync {
    async fn list(
        &self,
        request: ListRequest,
    ) -> Result<ListObservation, ProjectDiscoveryError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListRequest {
    pub root: ProjectRootId,
    pub prefix: Option<WorkspacePath>,
    pub kinds: Vec<IndexKind>,
    pub depth: u8,
    pub limit: u16,
    pub cursor: Option<Cursor>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum IndexKind {
    File,
    Dir,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListObservation {
    pub entries: Vec<IndexEntry>,
    pub next: Option<Cursor>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexEntry {
    pub path: WorkspacePath,
    pub kind: IndexKind,
}

#[async_trait]
pub trait ClaimQueries: Send + Sync {
    async fn claims(
        &self,
        request: ClaimQueryRequest,
    ) -> Result<ClaimQueryResponse, ProjectDiscoveryError>;
}

#[async_trait]
pub trait CatalogQueries: Send + Sync {
    async fn catalog(
        &self,
        request: CatalogQueryRequest,
    ) -> Result<CatalogQueryResponse, ProjectDiscoveryError>;
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FinalProject {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(
        default,
        with = "crate::json::strict_value_map_opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub meta: Option<BTreeMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<FinalEnv>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache: Option<FinalCache>,
    #[serde(default)]
    pub dependencies: Vec<crate::contribution::RootRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_logs: Option<FinalOutputLogs>,
    #[serde(deserialize_with = "crate::json::strict_map::deserialize")]
    pub tasks: BTreeMap<FinalTaskKey, FinalTask>,
}

#[derive(Deserialize)]
#[serde(remote = "FinalProject", deny_unknown_fields)]
struct FinalProjectObject {
    name: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default, with = "crate::json::strict_value_map_opt")]
    meta: Option<BTreeMap<String, Value>>,
    #[serde(default)]
    env: Option<FinalEnv>,
    #[serde(default)]
    cache: Option<FinalCache>,
    #[serde(default)]
    dependencies: Vec<crate::contribution::RootRef>,
    #[serde(default)]
    output_logs: Option<FinalOutputLogs>,
    #[serde(deserialize_with = "crate::json::strict_map::deserialize")]
    tasks: BTreeMap<FinalTaskKey, FinalTask>,
}

object_only_deserialize!(
    FinalProject,
    FinalProjectObject,
    "a final project object"
);

/// The effective project/task environment in the observe view.
///
/// This is a concrete map, not a contribution presence shape: loaded dotenv
/// values are never exposed and a plugin cannot use it to clear a value.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct FinalEnv {
    #[serde(
        default,
        deserialize_with = "crate::json::strict_map::deserialize",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub vars: BTreeMap<String, String>,
}

#[derive(Default, Deserialize)]
#[serde(remote = "FinalEnv", default, deny_unknown_fields)]
struct FinalEnvObject {
    #[serde(
        default,
        deserialize_with = "crate::json::strict_map::deserialize"
    )]
    vars: BTreeMap<String, String>,
}

object_only_deserialize!(FinalEnv, FinalEnvObject, "a final env object");

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct FinalTask {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exec: Option<Command>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_exec: Option<Command>,
    #[serde(
        default,
        with = "crate::json::strict_value_map_opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub args: Option<BTreeMap<String, Value>>,
    pub dependencies: Vec<FinalTaskDependency>,
    pub with: Vec<FinalTaskDependency>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<TeraExprBoolean>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interactive: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub persistent: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env: Option<FinalEnv>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache: Option<FinalCache>,
    #[serde(
        default,
        with = "crate::json::strict_value_map_opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub meta: Option<BTreeMap<String, Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_logs: Option<FinalOutputLogs>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry: Option<FinalRetry>,
}

#[derive(Default, Deserialize)]
#[serde(remote = "FinalTask", default, deny_unknown_fields)]
struct FinalTaskObject {
    #[serde(default)]
    exec: Option<Command>,
    #[serde(default)]
    retry_exec: Option<Command>,
    #[serde(default, with = "crate::json::strict_value_map_opt")]
    args: Option<BTreeMap<String, Value>>,
    #[serde(default)]
    dependencies: Vec<FinalTaskDependency>,
    #[serde(default)]
    with: Vec<FinalTaskDependency>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    enabled: Option<TeraExprBoolean>,
    #[serde(default)]
    interactive: Option<bool>,
    #[serde(default)]
    persistent: Option<bool>,
    #[serde(default)]
    env: Option<FinalEnv>,
    #[serde(default)]
    cache: Option<FinalCache>,
    #[serde(default, with = "crate::json::strict_value_map_opt")]
    meta: Option<BTreeMap<String, Value>>,
    #[serde(default)]
    output_logs: Option<FinalOutputLogs>,
    #[serde(default)]
    retry: Option<FinalRetry>,
}

object_only_deserialize!(FinalTask, FinalTaskObject, "a final task object");

/// The effective cache in the observe view.
///
/// It carries the host-authored `remote` value and concrete masks. Plugin
/// output uses [`crate::contribution::CacheContribution`] instead, which never
/// contains `remote` and may omit fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FinalCache {
    pub enabled: bool,
    pub remote: bool,
    pub key: FinalCacheKey,
    pub output: FinalCacheOutput,
}

#[derive(Deserialize)]
#[serde(remote = "FinalCache", deny_unknown_fields)]
struct FinalCacheObject {
    enabled: bool,
    remote: bool,
    key: FinalCacheKey,
    output: FinalCacheOutput,
}

object_only_deserialize!(FinalCache, FinalCacheObject, "a final cache object");

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FinalCacheKey {
    pub defaults: bool,
    pub files: FinalGlobs,
    pub env: Vec<String>,
}

#[derive(Deserialize)]
#[serde(remote = "FinalCacheKey", deny_unknown_fields)]
struct FinalCacheKeyObject {
    defaults: bool,
    files: FinalGlobs,
    env: Vec<String>,
}

object_only_deserialize!(
    FinalCacheKey,
    FinalCacheKeyObject,
    "a final cache key object"
);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FinalCacheOutput {
    pub files: FinalGlobs,
    pub logs: bool,
}

#[derive(Deserialize)]
#[serde(remote = "FinalCacheOutput", deny_unknown_fields)]
struct FinalCacheOutputObject {
    files: FinalGlobs,
    logs: bool,
}

object_only_deserialize!(
    FinalCacheOutput,
    FinalCacheOutputObject,
    "a final cache output object"
);

/// Concrete include/exclude glob sides in the observe view.
///
/// Both sides are always present, possibly empty; the host glob shorthands
/// (bare string, list, or host list operators) are not part of the contract.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FinalGlobs {
    pub include: Vec<PathPattern>,
    pub exclude: Vec<PathPattern>,
}

#[derive(Deserialize)]
#[serde(remote = "FinalGlobs", deny_unknown_fields)]
struct FinalGlobsObject {
    include: Vec<PathPattern>,
    exclude: Vec<PathPattern>,
}

object_only_deserialize!(FinalGlobs, FinalGlobsObject, "a final globs object");

/// Display-only output logs in the observe view, with both facets concrete.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FinalOutputLogs {
    pub new: LogsDisplay,
    pub cached: LogsDisplay,
}

#[derive(Deserialize)]
#[serde(remote = "FinalOutputLogs", deny_unknown_fields)]
struct FinalOutputLogsObject {
    #[serde(deserialize_with = "string_only")]
    new: LogsDisplay,
    #[serde(deserialize_with = "string_only")]
    cached: LogsDisplay,
}

object_only_deserialize!(
    FinalOutputLogs,
    FinalOutputLogsObject,
    "a final output logs object"
);

/// The effective retry settings in the observe view.
///
/// Unlike [`crate::contribution::RetryContribution`], this is a resolved value:
/// no field is empty based on an omitted-versus-cleared distinction, and an
/// absent field is simply absent until host defaults apply.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct FinalRetry {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_retries: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub strategy: Option<RetryStrategy>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base: Option<ConfigDuration>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_delay: Option<ConfigDuration>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub jitter: Option<JitterConfiguration>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step: Option<ConfigDuration>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub factor: Option<f64>,
}

// No `Eq`: `factor` is an unrestricted `f64`, so a native caller can hold a
// NaN and break reflexivity. `PartialEq` is the strongest sound bound.

#[derive(Default, Deserialize)]
#[serde(remote = "FinalRetry", default, deny_unknown_fields)]
struct FinalRetryObject {
    #[serde(default)]
    max_retries: Option<u8>,
    #[serde(default, deserialize_with = "optional_string_only")]
    strategy: Option<RetryStrategy>,
    #[serde(default)]
    base: Option<ConfigDuration>,
    #[serde(default)]
    max_delay: Option<ConfigDuration>,
    #[serde(default, deserialize_with = "optional_string_only")]
    jitter: Option<JitterConfiguration>,
    #[serde(default)]
    step: Option<ConfigDuration>,
    #[serde(default)]
    factor: Option<f64>,
}

object_only_deserialize!(FinalRetry, FinalRetryObject, "a final retry object");

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum FinalTaskDependency {
    Own {
        task: FinalTaskKey,
    },
    Upstream {
        task: FinalTaskKey,
    },
    ExplicitProject {
        project: String,
        task: FinalTaskKey,
    },
    ProjectRoot {
        project_root: WorkspacePath,
        task: FinalTaskKey,
    },
}

impl TryFrom<omni_configurations::TaskDependencyConfiguration>
    for FinalTaskDependency
{
    type Error = crate::hook::OutputError;

    fn try_from(
        value: omni_configurations::TaskDependencyConfiguration,
    ) -> Result<Self, Self::Error> {
        use omni_configurations::TaskDependencyConfiguration as C;
        Ok(match value {
            C::Own { task } => Self::Own {
                task: FinalTaskKey::parse(&omni_configurations::task_key_for(
                    None, &task,
                ))
                .map_err(|source| {
                    crate::hook::OutputError::InvalidTaskName { source }
                })?,
            },
            C::Upstream { task, .. } => Self::Upstream {
                task: FinalTaskKey::parse(&omni_configurations::task_key_for(
                    None, &task,
                ))
                .map_err(|source| {
                    crate::hook::OutputError::InvalidTaskName { source }
                })?,
            },
            C::ExplicitProject { project, task } => Self::ExplicitProject {
                project,
                task: FinalTaskKey::parse(&omni_configurations::task_key_for(
                    None, &task,
                ))
                .map_err(|source| {
                    crate::hook::OutputError::InvalidTaskName { source }
                })?,
            },
            C::ProjectRoot {
                project_root,
                task,
                plugin,
                ..
            } => Self::ProjectRoot {
                project_root: WorkspacePath::try_from(project_root.into_path())
                    .map_err(|source| {
                        crate::hook::OutputError::InvalidProjectRoot { source }
                    })?,
                task: FinalTaskKey::parse(&omni_configurations::task_key_for(
                    plugin.as_deref(),
                    &task,
                ))
                .map_err(|source| {
                    crate::hook::OutputError::InvalidTaskName { source }
                })?,
            },
            C::ScopedOwn { plugin, task } => Self::Own {
                task: FinalTaskKey::parse(&omni_configurations::task_key_for(
                    Some(&plugin),
                    &task,
                ))
                .map_err(|source| {
                    crate::hook::OutputError::InvalidTaskName { source }
                })?,
            },
            C::ScopedUpstream { plugin, task } => Self::Upstream {
                task: FinalTaskKey::parse(&omni_configurations::task_key_for(
                    Some(&plugin),
                    &task,
                ))
                .map_err(|source| {
                    crate::hook::OutputError::InvalidTaskName { source }
                })?,
            },
            C::ScopedExplicitProject {
                project,
                plugin,
                task,
            } => Self::ExplicitProject {
                project,
                task: FinalTaskKey::parse(&omni_configurations::task_key_for(
                    Some(&plugin),
                    &task,
                ))
                .map_err(|source| {
                    crate::hook::OutputError::InvalidTaskName { source }
                })?,
            },
        })
    }
}

impl FinalTaskDependency {
    pub fn into_configuration(
        self,
        origin: Option<omni_configurations::TaskReferenceOrigin>,
    ) -> Result<
        omni_configurations::TaskDependencyConfiguration,
        crate::hook::OutputError,
    > {
        use omni_configurations::TaskDependencyConfiguration as C;
        let parse = |task: &FinalTaskKey| {
            task.as_str().parse::<C>().map_err(|error| {
                crate::hook::OutputError::InvalidTaskReference {
                    reference: task.as_str().to_owned(),
                    message: error.to_string(),
                }
            })
        };
        let split = |task: &FinalTaskKey| match parse(task)? {
            C::Own { task } => Ok((None, task)),
            C::ScopedOwn { plugin, task } => Ok((Some(plugin), task)),
            other => Err(crate::hook::OutputError::InvalidTaskReference {
                reference: task.as_str().to_owned(),
                message: format!(
                    "expected an own-task reference, found {other}"
                ),
            }),
        };
        Ok(match self {
            Self::Own { task } => match split(&task)? {
                (Some(plugin), task) => C::ScopedOwn { plugin, task },
                (None, task) => C::Own { task },
            },
            Self::Upstream { task } => match split(&task)? {
                (Some(plugin), task) => C::ScopedUpstream { plugin, task },
                (None, task) => C::Upstream { task },
            },
            Self::ExplicitProject { project, task } => match split(&task)? {
                (Some(plugin), task) => C::ScopedExplicitProject {
                    project,
                    plugin,
                    task,
                },
                (None, task) => C::ExplicitProject { project, task },
            },
            Self::ProjectRoot { project_root, task } => {
                let (plugin, task) = split(&task)?;
                C::ProjectRoot {
                    project_root: omni_path_utils::ProjectRootId::new(
                        project_root.into_utils_workspace_path(),
                    ),
                    task,
                    origin: origin.ok_or(
                        crate::hook::OutputError::MissingReferenceOrigin,
                    )?,
                    plugin,
                }
            }
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FinalProjectQueryRequest {
    pub queries: Vec<PageQuery>,
}

#[derive(Deserialize)]
#[serde(remote = "FinalProjectQueryRequest", deny_unknown_fields)]
struct FinalProjectQueryRequestObject {
    queries: Vec<PageQuery>,
}

object_only_deserialize!(
    FinalProjectQueryRequest,
    FinalProjectQueryRequestObject,
    "a final project query request object"
);

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FinalProjectQueryResponse {
    pub results: Vec<FinalProjectPage>,
}

#[derive(Deserialize)]
#[serde(remote = "FinalProjectQueryResponse", deny_unknown_fields)]
struct FinalProjectQueryResponseObject {
    results: Vec<FinalProjectPage>,
}

object_only_deserialize!(
    FinalProjectQueryResponse,
    FinalProjectQueryResponseObject,
    "a final project query response object"
);

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FinalProjectPage {
    pub items: Vec<FinalProject>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<Cursor>,
}

#[derive(Deserialize)]
#[serde(remote = "FinalProjectPage", deny_unknown_fields)]
struct FinalProjectPageObject {
    items: Vec<FinalProject>,
    #[serde(default)]
    next: Option<Cursor>,
}

object_only_deserialize!(
    FinalProjectPage,
    FinalProjectPageObject,
    "a final project page object"
);

#[async_trait]
pub trait FinalProjectQueries: Send + Sync {
    async fn final_projects(
        &self,
        request: FinalProjectQueryRequest,
    ) -> Result<FinalProjectQueryResponse, ProjectDiscoveryError>;
}

#[async_trait]
pub trait Cancellation: Send + Sync {
    fn is_cancelled(&self) -> bool;
    async fn cancelled(&self);
}

pub struct NeverCancelled;

#[async_trait]
impl Cancellation for NeverCancelled {
    fn is_cancelled(&self) -> bool {
        false
    }
    async fn cancelled(&self) {
        std::future::pending::<()>().await
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum BudgetError {
    #[error("missing limit `{0}`")]
    MissingLimit(LimitId),
    #[error("limit {0} was exceeded")]
    Exceeded(LimitViolation),
}

#[async_trait]
pub trait Budget: Send + Sync {
    async fn remaining(&self, limit: LimitId) -> Result<u64, BudgetError>;
    async fn check(
        &self,
        limit: LimitId,
        amount: u64,
    ) -> Result<u64, BudgetError>;
}

pub struct WorkspaceContext<'a> {
    pub limits: &'a Limits,
    pub cancellation: &'a dyn Cancellation,
    pub state: &'a StateSnapshot,
    /// Owned handles for runtimes that need to keep an invocation across a
    /// cached store/instance. Native handlers use the borrowed fields above.
    pub owned: Option<OwnedPluginServices>,
}

pub struct CandidateContext<'a> {
    pub index: &'a dyn IndexView,
    pub state: &'a StateSnapshot,
    pub budget: &'a dyn Budget,
    pub limits: &'a Limits,
    pub cancellation: &'a dyn Cancellation,
    pub owned: Option<OwnedPluginServices>,
}

pub struct InferenceContext<'a> {
    pub inputs: &'a dyn TrackedInputs,
    pub claims: &'a dyn ClaimQueries,
    pub state: &'a StateSnapshot,
    pub limits: &'a Limits,
    pub cancellation: &'a dyn Cancellation,
    pub budget: &'a dyn Budget,
    pub owned: Option<OwnedPluginServices>,
}

pub struct ResolutionContext<'a> {
    pub claims: &'a dyn ClaimQueries,
    pub catalog: &'a dyn CatalogQueries,
    pub state: &'a StateSnapshot,
    pub limits: &'a Limits,
    pub cancellation: &'a dyn Cancellation,
    pub budget: &'a dyn Budget,
    pub owned: Option<OwnedPluginServices>,
}

pub struct ObservationContext<'a> {
    pub claims: &'a dyn ClaimQueries,
    pub catalog: &'a dyn CatalogQueries,
    pub final_projects: &'a dyn FinalProjectQueries,
    pub state: &'a StateSnapshot,
    pub limits: &'a Limits,
    pub cancellation: &'a dyn Cancellation,
    pub budget: &'a dyn Budget,
    pub owned: Option<OwnedPluginServices>,
}

/// Owned service handles for cached-instance runtimes.
///
/// Every entry is optional because each hook exposes a different subset. A
/// runtime copies only the handles that its stage is authorized to use.
#[derive(Clone, Default)]
pub struct OwnedPluginServices {
    pub inputs: Option<Arc<dyn TrackedInputs>>,
    pub index: Option<Arc<dyn IndexView>>,
    pub claims: Option<Arc<dyn ClaimQueries>>,
    pub catalog: Option<Arc<dyn CatalogQueries>>,
    pub final_projects: Option<Arc<dyn FinalProjectQueries>>,
    pub budget: Option<Arc<dyn Budget>>,
    pub cancellation: Option<Arc<dyn Cancellation>>,
    pub state: Option<Arc<StateSnapshot>>,
    pub limits: Option<Arc<Limits>>,
}

#[cfg(test)]
mod scoped_dependency_tests {
    use super::*;

    #[test]
    fn non_scoped_literal_dependencies_use_the_canonical_escaped_key() {
        use omni_configurations::TaskDependencyConfiguration as C;
        let cases = [
            (
                C::Own {
                    task: "frontend::build".into(),
                },
                FinalTaskDependency::Own {
                    task: FinalTaskKey::parse(r"frontend\:\:build").unwrap(),
                },
            ),
            (
                C::Upstream {
                    task: "frontend::build".into(),
                },
                FinalTaskDependency::Upstream {
                    task: FinalTaskKey::parse(r"frontend\:\:build").unwrap(),
                },
            ),
            (
                C::ExplicitProject {
                    project: "lib".into(),
                    task: "frontend::build".into(),
                },
                FinalTaskDependency::ExplicitProject {
                    project: "lib".into(),
                    task: FinalTaskKey::parse(r"frontend\:\:build").unwrap(),
                },
            ),
        ];
        for (configuration, expected) in cases {
            assert_eq!(
                FinalTaskDependency::try_from(configuration).unwrap(),
                expected
            );
        }
    }

    #[test]
    fn scoped_dependencies_use_the_canonical_escaped_key() {
        let own = FinalTaskDependency::try_from(
            omni_configurations::TaskDependencyConfiguration::ScopedOwn {
                plugin: "frontend".into(),
                task: "build::debug".into(),
            },
        )
        .unwrap();
        assert_eq!(
            own,
            FinalTaskDependency::Own {
                task: FinalTaskKey::parse(r"frontend::build\:\:debug").unwrap()
            }
        );

        let root = FinalTaskDependency::try_from(
            omni_configurations::TaskDependencyConfiguration::ProjectRoot {
                project_root: omni_path_utils::ProjectRootId::new(
                    omni_path_utils::WorkspacePath::parse("packages/shared")
                        .unwrap(),
                ),
                task: "build".into(),
                origin: omni_configurations::TaskReferenceOrigin {
                    task: "run".into(),
                    file: None,
                },
                plugin: Some("frontend".into()),
            },
        )
        .unwrap();
        assert_eq!(
            root,
            FinalTaskDependency::ProjectRoot {
                project_root: WorkspacePath::parse("packages/shared").unwrap(),
                task: FinalTaskKey::parse("frontend::build").unwrap(),
            }
        );
    }
}

#[cfg(test)]
mod dependency_round_trip_tests {
    use super::*;

    #[test]
    fn final_dependencies_round_trip_canonical_task_keys() {
        let origin = omni_configurations::TaskReferenceOrigin {
            task: "run".into(),
            file: None,
        };
        let configurations = [
            omni_configurations::TaskDependencyConfiguration::Own {
                task: "frontend::build".into(),
            },
            omni_configurations::TaskDependencyConfiguration::ScopedOwn {
                plugin: "frontend".into(),
                task: "build::debug".into(),
            },
            omni_configurations::TaskDependencyConfiguration::Upstream {
                task: "frontend::build".into(),
            },
            omni_configurations::TaskDependencyConfiguration::ScopedUpstream {
                plugin: "frontend".into(),
                task: "build".into(),
            },
            omni_configurations::TaskDependencyConfiguration::ExplicitProject {
                project: "lib".into(),
                task: "frontend::build".into(),
            },
            omni_configurations::TaskDependencyConfiguration::ScopedExplicitProject {
                project: "lib".into(),
                plugin: "frontend".into(),
                task: "build".into(),
            },
            omni_configurations::TaskDependencyConfiguration::ProjectRoot {
                project_root: omni_path_utils::ProjectRootId::new(
                    omni_path_utils::WorkspacePath::parse("packages/shared")
                        .unwrap(),
                ),
                task: "build".into(),
                origin: origin.clone(),
                plugin: Some("frontend".into()),
            },
        ];
        for configuration in configurations {
            let final_dependency =
                FinalTaskDependency::try_from(configuration.clone()).unwrap();
            assert_eq!(
                final_dependency
                    .into_configuration(Some(origin.clone()))
                    .unwrap(),
                configuration
            );
        }
    }
}
