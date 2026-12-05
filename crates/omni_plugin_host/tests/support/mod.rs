//! Shared in-process mock plugin helpers.
//!
//! No runtime engine, builtin or adapter is imported: every handler is a typed
//! Rust closure, which is exactly the native composition-root seam.

#![allow(clippy::result_large_err)]
#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use omni_plugin::{
    Budget, Cancellation, CandidateContext, CandidateDisposition, Claim,
    ClaimQuery, ClaimQueryRequest, DependencyResolution, EnvelopeSupport,
    FeatureSet, FilterCandidatesHandler, FilterCandidatesRequest,
    FilterCandidatesResponse, FilterCandidatesResult, HostSupport,
    InferProjectsHandler, InferProjectsRequest, InferProjectsResponse,
    InferProjectsResult, InferenceContext, InferenceOutcome, InspectionEntry,
    Limits, ModuleRegistry, ObservationContext, ObserveHandler, ObserveRequest,
    ObserveResponse, OnWorkspaceHandler, OnWorkspaceRequest, OnWorkspaceResult,
    PackageSystem, PackageSystemCore, ProjectContribution,
    ProjectDiscoveryError, ProjectDiscoveryHandlers, ProjectRootId,
    RegisteredProjectDiscovery, RequestedDependency, ResolutionContext,
    ResolveDependenciesHandler, ResolveDependenciesRequest,
    ResolveDependenciesResponse, WorkspacePath,
};
use omni_plugin_configurations::{PluginManifest, PluginRuntime};
use omni_plugin_host::{
    ActivationRegistration, BatchConfig, BudgetConfig, HostConfig,
};
use semver::Version;

pub fn root(value: &str) -> ProjectRootId {
    ProjectRootId::try_from(value.to_owned()).expect("valid root")
}

pub fn path(value: &str) -> WorkspacePath {
    WorkspacePath::parse(value).expect("valid path")
}

pub fn path_pattern(value: &str) -> omni_plugin::PathPattern {
    omni_plugin::PathPattern::parse(value).expect("valid pattern")
}

pub fn core_system(value: &str) -> PackageSystem {
    match value {
        "npm" => PackageSystem::Core(PackageSystemCore::Npm),
        "cargo" => PackageSystem::Core(PackageSystemCore::Cargo),
        other => PackageSystem::from(
            omni_plugin_configurations::PackageSystemId::try_from(other)
                .expect("valid package system"),
        ),
    }
}

pub fn identity_claim(
    system: PackageSystem,
    name: &str,
    root_value: &str,
) -> Claim {
    Claim::PackageIdentity {
        package_system: system,
        name: name.into(),
        project_root: path(root_value),
        version: None,
    }
}

pub fn dependency_claim(
    system: PackageSystem,
    source_root: &str,
    name: &str,
) -> Claim {
    Claim::PackageDependency {
        package_system: system,
        source_root: path(source_root),
        dependency_name: name.into(),
        requested: RequestedDependency {
            package_name: None,
            version: None,
            source: None,
        },
        resolution: DependencyResolution::External {},
    }
}

pub fn test_limits() -> Limits {
    let mut limits = Limits::new();
    for (limit, value) in [
        (omni_plugin::LimitId::MaxPathBytes, 1024),
        (omni_plugin::LimitId::MaxTaskNameBytes, 256),
        (omni_plugin::LimitId::MaxStateBytes, 4096),
        (omni_plugin::LimitId::MaxNoticeBytes, 4096),
        (omni_plugin::LimitId::MaxNoticesPerResponse, 16),
        (omni_plugin::LimitId::MaxClaimsPerRoot, 16),
        (omni_plugin::LimitId::MaxClaimBytes, 8192),
        (omni_plugin::LimitId::MaxClaimsTotal, 128),
        (omni_plugin::LimitId::MaxPackageNameBytes, 256),
        (omni_plugin::LimitId::MaxPackageSystemBytes, 256),
        (omni_plugin::LimitId::MaxVersionBytes, 128),
        (omni_plugin::LimitId::MaxQueriesPerCall, 16),
        (omni_plugin::LimitId::MaxPageSize, 50),
        (omni_plugin::LimitId::MaxPageBytes, 1 << 20),
        (omni_plugin::LimitId::MaxPriorContributionsPerRoot, 8),
        (omni_plugin::LimitId::MaxPriorContributionBytes, 1 << 16),
        (omni_plugin::LimitId::MaxInspectionEntries, 16),
        (omni_plugin::LimitId::MaxInspectionBytes, 4096),
        (omni_plugin::LimitId::MaxIndexEntries, 64),
        (omni_plugin::LimitId::MaxIndexDepth, 8),
        (omni_plugin::LimitId::MaxOutputBytes, 1 << 20),
    ] {
        limits.set(limit, value).unwrap();
    }
    limits
}

pub fn host_config() -> HostConfig {
    HostConfig {
        support: HostSupport {
            envelopes: vec![EnvelopeSupport {
                envelope: Version::new(0, 1, 0),
                discovery_apis: vec![Version::new(0, 1, 0)],
            }],
            feature_sets: vec![FeatureSet(Vec::new())],
            modules: BTreeMap::from([(
                "project_discovery".to_owned(),
                vec![Version::new(0, 1, 0)],
            )]),
        },
        limits: test_limits(),
        budgets: BudgetConfig::new(100_000, 100_000, 64, 8),
        batches: BatchConfig {
            max_roots: 2,
            max_bytes: 1 << 20,
            max_concurrency: 2,
        },
        identity: omni_plugin_host::identity::HostIdentityInputs {
            permission_profile: Some("test-permissions".into()),
            input_limits: "test-input-limits".into(),
        },
    }
}

pub fn manifest(name: &str, module: serde_json::Value) -> PluginManifest {
    let value = serde_json::json!({
        "name": name,
        "version": "1.0.0",
        "protocol": ">=0.1.0, <0.2.0",
        "runtime": "native",
        "entry": "plugin.wasm",
        "modules": { "project_discovery": module },
    });
    let manifest: PluginManifest =
        serde_json::from_value(value).expect("valid manifest");
    assert_eq!(manifest.runtime, PluginRuntime::Native);
    manifest
}

pub fn module(
    hooks: &[&str],
    publishes: &[&str],
    consumes: &[&str],
    claims_publishes: &[&str],
    claims_consumes: &[&str],
    dependencies: serde_json::Value,
) -> serde_json::Value {
    serde_json::json!({
        "api": ">=0.1.0, <0.2.0",
        "hooks": hooks,
        "claims": {
            "publishes": claims_publishes,
            "consumes": claims_consumes,
        },
        "package_systems": {
            "publishes": publishes,
            "consumes": consumes,
        },
        "dependencies": dependencies,
    })
}

/// Register one manifest + handler set and return the activation registration.
pub fn activation(
    name: &str,
    module: serde_json::Value,
    handlers: ProjectDiscoveryHandlers,
) -> ActivationRegistration {
    activation_with_id(name, None, module, handlers)
}

pub fn activation_with_id(
    name: &str,
    id: Option<&str>,
    module: serde_json::Value,
    handlers: ProjectDiscoveryHandlers,
) -> ActivationRegistration {
    let manifest = manifest(name, module);
    let mut registry = ModuleRegistry::new();
    registry
        .register_project_discovery(manifest, handlers)
        .expect("register mock plugin");
    let registered: &RegisteredProjectDiscovery =
        registry.project_discovery().expect("registered");
    ActivationRegistration::with_declared_id(registered, id)
}

/// The common mock activation used by scheduling and budget tests.
pub fn infer_activation(
    name: &str,
    handler: Arc<InferFn>,
) -> ActivationRegistration {
    activation(
        name,
        module(
            &["infer-projects"],
            &["cargo"],
            &[],
            &["package-identity"],
            &[],
            serde_json::json!({}),
        ),
        Mock::with_infer(handler).handlers(),
    )
}

pub type FilterFn =
    dyn Fn(&FilterCandidatesRequest) -> FilterCandidatesResponse + Send + Sync;
pub type InferFn = dyn Fn(
        &InferProjectsRequest,
    ) -> Result<InferProjectsResponse, ProjectDiscoveryError>
    + Send
    + Sync;
pub type WorkspaceFn =
    dyn Fn(&OnWorkspaceRequest) -> OnWorkspaceResult + Send + Sync;
pub type ResolveFn = dyn Fn(&ResolveDependenciesRequest) -> ResolveDependenciesResponse
    + Send
    + Sync;
pub type ObserveFn = dyn Fn(&ObserveRequest) -> ObserveResponse + Send + Sync;

#[derive(Clone, Default)]
pub struct Mock {
    pub filter: Option<Arc<FilterFn>>,
    pub infer: Option<Arc<InferFn>>,
    pub workspace: Option<Arc<WorkspaceFn>>,
    pub resolve: Option<Arc<ResolveFn>>,
    pub observe: Option<Arc<ObserveFn>>,
}

impl Mock {
    pub fn with_infer(infer: Arc<InferFn>) -> Self {
        Self {
            infer: Some(infer),
            ..Self::default()
        }
    }

    pub fn with_filter(filter: Arc<FilterFn>) -> Self {
        Self {
            filter: Some(filter),
            ..Self::default()
        }
    }

    pub fn handlers(&self) -> ProjectDiscoveryHandlers {
        ProjectDiscoveryHandlers {
            on_workspace: self.workspace.as_ref().map(|_| {
                Arc::new(WorkspaceMock(self.clone()))
                    as Arc<dyn OnWorkspaceHandler>
            }),
            filter_candidates: self.filter.as_ref().map(|_| {
                Arc::new(FilterMock(self.clone()))
                    as Arc<dyn FilterCandidatesHandler>
            }),
            infer_projects: self.infer.as_ref().map(|_| {
                Arc::new(InferMock(self.clone()))
                    as Arc<dyn InferProjectsHandler>
            }),
            resolve_dependencies: self.resolve.as_ref().map(|_| {
                Arc::new(ResolveMock(self.clone()))
                    as Arc<dyn ResolveDependenciesHandler>
            }),
            observe: self.observe.as_ref().map(|_| {
                Arc::new(ObserveMock(self.clone())) as Arc<dyn ObserveHandler>
            }),
        }
    }
}

pub struct FilterMock(pub Mock);

#[async_trait]
impl FilterCandidatesHandler for FilterMock {
    async fn filter_candidates(
        &self,
        _ctx: &CandidateContext<'_>,
        req: FilterCandidatesRequest,
    ) -> Result<FilterCandidatesResponse, ProjectDiscoveryError> {
        Ok((self.0.filter.as_ref().expect("filter configured"))(&req))
    }
}

pub struct InferMock(pub Mock);

#[async_trait]
impl InferProjectsHandler for InferMock {
    async fn infer_projects(
        &self,
        _ctx: &InferenceContext<'_>,
        req: InferProjectsRequest,
    ) -> Result<InferProjectsResponse, ProjectDiscoveryError> {
        (self.0.infer.as_ref().expect("infer configured"))(&req)
    }
}

pub struct WorkspaceMock(pub Mock);

#[async_trait]
impl OnWorkspaceHandler for WorkspaceMock {
    async fn on_workspace(
        &self,
        _ctx: &omni_plugin::WorkspaceContext<'_>,
        req: OnWorkspaceRequest,
    ) -> Result<OnWorkspaceResult, ProjectDiscoveryError> {
        Ok((self.0.workspace.as_ref().expect("workspace configured"))(
            &req,
        ))
    }
}

pub struct ResolveMock(pub Mock);

#[async_trait]
impl ResolveDependenciesHandler for ResolveMock {
    async fn resolve_dependencies(
        &self,
        _ctx: &ResolutionContext<'_>,
        req: ResolveDependenciesRequest,
    ) -> Result<ResolveDependenciesResponse, ProjectDiscoveryError> {
        Ok((self.0.resolve.as_ref().expect("resolve configured"))(&req))
    }
}

pub struct ObserveMock(pub Mock);

#[async_trait]
impl ObserveHandler for ObserveMock {
    async fn observe(
        &self,
        _ctx: &ObservationContext<'_>,
        req: ObserveRequest,
    ) -> Result<ObserveResponse, ProjectDiscoveryError> {
        Ok((self.0.observe.as_ref().expect("observe configured"))(&req))
    }
}

/// Default decliner used by many fixtures.
pub fn decline_all(req: &InferProjectsRequest) -> InferProjectsResponse {
    InferProjectsResponse {
        results: req
            .roots
            .iter()
            .map(|root| InferProjectsResult {
                root: root.root.clone(),
                outcome: InferenceOutcome::Declined {},
                state: omni_plugin::StateUpdate::Keep {},
                claims: Vec::new(),
                notices: Vec::new(),
            })
            .collect(),
    }
}

pub fn accept_all_empty(
    req: &InferProjectsRequest,
) -> Result<InferProjectsResponse, ProjectDiscoveryError> {
    Ok(InferProjectsResponse {
        results: req
            .roots
            .iter()
            .map(|root| InferProjectsResult {
                root: root.root.clone(),
                outcome: InferenceOutcome::Accepted {
                    project: Box::new(ProjectContribution::default()),
                },
                state: omni_plugin::StateUpdate::Keep {},
                claims: Vec::new(),
                notices: Vec::new(),
            })
            .collect(),
    })
}

pub fn keep_all(req: &FilterCandidatesRequest) -> FilterCandidatesResponse {
    FilterCandidatesResponse {
        results: req
            .roots
            .iter()
            .map(|root| FilterCandidatesResult {
                root: root.root.clone(),
                disposition: CandidateDisposition::Kept,
                extra_inputs: Vec::new(),
                state: omni_plugin::StateUpdate::Keep {},
                notices: Vec::new(),
            })
            .collect(),
    }
}

pub fn notice(code: &str, message: &str) -> omni_plugin::Notice {
    omni_plugin::Notice {
        code: code.into(),
        severity: omni_plugin::NoticeSeverity::Info,
        message: message.into(),
        path: None,
    }
}

pub fn inspection(
    key: &str,
    value: omni_plugin::InspectionValue,
) -> InspectionEntry {
    InspectionEntry {
        root: None,
        key: key.into(),
        value,
    }
}

pub fn root_set(values: &[&str]) -> BTreeSet<ProjectRootId> {
    values.iter().map(|value| root(value)).collect()
}

pub struct ToggleCancellation {
    cancelled: AtomicBool,
    notify: tokio::sync::Notify,
}

impl ToggleCancellation {
    pub fn new(cancelled: bool) -> Self {
        Self {
            cancelled: AtomicBool::new(cancelled),
            notify: tokio::sync::Notify::new(),
        }
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
        // `notify_one` stores a permit for a waiter that has not polled yet.
        self.notify.notify_one();
    }
}

#[async_trait]
impl Cancellation for ToggleCancellation {
    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    async fn cancelled(&self) {
        if self.is_cancelled() {
            return;
        }
        let notified = self.notify.notified();
        futures::pin_mut!(notified);
        if self.is_cancelled() {
            return;
        }
        notified.await;
    }
}

/// A handler that records the requests it saw.
pub struct RecordingInfer {
    pub calls: Arc<Mutex<Vec<InferProjectsRequest>>>,
    pub inner: Arc<InferFn>,
}

#[async_trait]
impl InferProjectsHandler for RecordingInfer {
    async fn infer_projects(
        &self,
        _ctx: &InferenceContext<'_>,
        req: InferProjectsRequest,
    ) -> Result<InferProjectsResponse, ProjectDiscoveryError> {
        self.calls.lock().unwrap().push(req.clone());
        (self.inner)(&req)
    }
}

pub fn error(
    kind: omni_plugin::ErrorKind,
    message: &str,
) -> ProjectDiscoveryError {
    ProjectDiscoveryError {
        kind,
        message: message.into(),
        root: None,
        path: None,
        detail: None,
        format: None,
        version: None,
    }
}

pub fn claim_query(
    scope: omni_plugin::ClaimScope,
    page_limit: u16,
) -> ClaimQuery {
    ClaimQuery::PackageIdentity {
        scope,
        filter: omni_plugin::PackageIdentitySelector::default(),
        page: omni_plugin::Page {
            limit: page_limit,
            cursor: None,
        },
    }
}

pub fn query_request(queries: Vec<ClaimQuery>) -> ClaimQueryRequest {
    ClaimQueryRequest { queries }
}

#[allow(dead_code)]
fn _budget_trait(_: &dyn Budget) {}
