//! Host-service trait views and invocation contexts.

use std::collections::BTreeMap;

use async_trait::async_trait;
use omni_config_types::TeraExprBoolean;
use omni_retry_config::{ConfigDuration, JitterConfiguration, RetryStrategy};
use omni_task_output_logs::LogsDisplay;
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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

/// The effective project/task environment in the observe view.
///
/// This is a concrete map, not a contribution presence shape: loaded dotenv
/// values are never exposed and a plugin cannot use it to clear a value.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FinalEnv {
    #[serde(
        default,
        deserialize_with = "crate::json::strict_map::deserialize",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub vars: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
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

/// The effective cache in the observe view.
///
/// It carries the host-authored `remote` value and concrete masks. Plugin
/// output uses [`crate::contribution::CacheContribution`] instead, which never
/// contains `remote` and may omit fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FinalCache {
    pub enabled: bool,
    pub remote: bool,
    pub key: FinalCacheKey,
    pub output: FinalCacheOutput,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FinalCacheKey {
    pub defaults: bool,
    pub files: FinalGlobs,
    pub env: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FinalCacheOutput {
    pub files: FinalGlobs,
    pub logs: bool,
}

/// Concrete include/exclude glob sides in the observe view.
///
/// Both sides are always present, possibly empty; the host glob shorthands
/// (bare string, list, or host list operators) are not part of the contract.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FinalGlobs {
    pub include: Vec<PathPattern>,
    pub exclude: Vec<PathPattern>,
}

/// Display-only output logs in the observe view, with both facets concrete.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FinalOutputLogs {
    pub new: LogsDisplay,
    pub cached: LogsDisplay,
}

/// The effective retry settings in the observe view.
///
/// Unlike [`crate::contribution::RetryContribution`], this is a resolved value:
/// no field is empty based on an omitted-versus-cleared distinction, and an
/// absent field is simply absent until host defaults apply.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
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
                task: FinalTaskKey::parse(&task).map_err(|source| {
                    crate::hook::OutputError::InvalidTaskName { source }
                })?,
            },
            C::Upstream { task } => Self::Upstream {
                task: FinalTaskKey::parse(&task).map_err(|source| {
                    crate::hook::OutputError::InvalidTaskName { source }
                })?,
            },
            C::ExplicitProject { project, task } => Self::ExplicitProject {
                project,
                task: FinalTaskKey::parse(&task).map_err(|source| {
                    crate::hook::OutputError::InvalidTaskName { source }
                })?,
            },
            C::ProjectRoot {
                project_root, task, ..
            } => Self::ProjectRoot {
                project_root: WorkspacePath::try_from(project_root.into_path())
                    .map_err(|source| {
                        crate::hook::OutputError::InvalidProjectRoot { source }
                    })?,
                task: FinalTaskKey::parse(&task).map_err(|source| {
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
        Ok(match self {
            Self::Own { task } => C::Own {
                task: task.as_str().to_owned(),
            },
            Self::Upstream { task } => C::Upstream {
                task: task.as_str().to_owned(),
            },
            Self::ExplicitProject { project, task } => C::ExplicitProject {
                project,
                task: task.as_str().to_owned(),
            },
            Self::ProjectRoot { project_root, task } => C::ProjectRoot {
                project_root: omni_path_utils::ProjectRootId::new(
                    project_root.into_utils_workspace_path(),
                ),
                task: task.as_str().to_owned(),
                origin: origin
                    .ok_or(crate::hook::OutputError::MissingReferenceOrigin)?,
            },
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FinalProjectQueryRequest {
    pub queries: Vec<PageQuery>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FinalProjectQueryResponse {
    pub results: Vec<FinalProjectPage>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FinalProjectPage {
    pub items: Vec<FinalProject>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<Cursor>,
}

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
}

pub struct CandidateContext<'a> {
    pub index: &'a dyn IndexView,
    pub state: &'a StateSnapshot,
    pub budget: &'a dyn Budget,
    pub limits: &'a Limits,
    pub cancellation: &'a dyn Cancellation,
}

pub struct InferenceContext<'a> {
    pub inputs: &'a dyn TrackedInputs,
    pub claims: &'a dyn ClaimQueries,
    pub state: &'a StateSnapshot,
    pub limits: &'a Limits,
    pub cancellation: &'a dyn Cancellation,
    pub budget: &'a dyn Budget,
}

pub struct ResolutionContext<'a> {
    pub claims: &'a dyn ClaimQueries,
    pub catalog: &'a dyn CatalogQueries,
    pub state: &'a StateSnapshot,
    pub limits: &'a Limits,
    pub cancellation: &'a dyn Cancellation,
    pub budget: &'a dyn Budget,
}

pub struct ObservationContext<'a> {
    pub claims: &'a dyn ClaimQueries,
    pub catalog: &'a dyn CatalogQueries,
    pub final_projects: &'a dyn FinalProjectQueries,
    pub state: &'a StateSnapshot,
    pub limits: &'a Limits,
    pub cancellation: &'a dyn Cancellation,
    pub budget: &'a dyn Budget,
}
