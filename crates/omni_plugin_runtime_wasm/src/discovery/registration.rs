//! Host trait implementations for one compiled Wasm plugin.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use omni_plugin::{
    CandidateContext, ErrorDetail, ErrorKind, FilterCandidatesHandler,
    FilterCandidatesRequest, FilterCandidatesResponse, InferProjectsHandler,
    InferProjectsRequest, InferProjectsResponse, LimitExceededDetail, LimitId,
    LimitScope, LimitUnit, ModuleRegistry, ObservationContext, ObserveHandler,
    ObserveRequest, ObserveResponse, OnWorkspaceHandler, OnWorkspaceRequest,
    OnWorkspaceResult, OwnedPluginServices, ProjectDiscoveryError,
    ProjectDiscoveryHandlers, ResolutionContext, ResolveDependenciesHandler,
    ResolveDependenciesRequest, ResolveDependenciesResponse,
};
use omni_plugin_configurations::{PluginHook, PluginManifest, PluginRuntime};
use omni_plugin_host::{ActivationRegistration, ArtifactIdentity};

use super::{CompiledCache, InvokeError};

/// One Wasm plugin and its hook handlers.
///
/// The handler holds the captured bytes and the shared cache, not a compiled
/// component, so cache eviction can release compiled artifacts while the
/// registration stays usable (a later invocation recompiles).
pub struct WasmProjectDiscovery {
    cache: Arc<CompiledCache>,
    entry: Arc<[u8]>,
}

impl WasmProjectDiscovery {
    pub fn new(cache: Arc<CompiledCache>, entry: Arc<[u8]>) -> Self {
        Self { cache, entry }
    }

    pub fn handlers(
        self: &Arc<Self>,
        manifest: &PluginManifest,
    ) -> ProjectDiscoveryHandlers {
        let hooks: &[PluginHook] = manifest
            .modules
            .project_discovery
            .as_ref()
            .map(|module| module.hooks.as_slice())
            .unwrap_or(&[]);
        let has = |hook: PluginHook| hooks.contains(&hook);
        ProjectDiscoveryHandlers {
            on_workspace: has(PluginHook::OnWorkspace)
                .then(|| self.clone() as Arc<dyn OnWorkspaceHandler>),
            filter_candidates: has(PluginHook::FilterCandidates)
                .then(|| self.clone() as Arc<dyn FilterCandidatesHandler>),
            infer_projects: has(PluginHook::InferProjects)
                .then(|| self.clone() as Arc<dyn InferProjectsHandler>),
            resolve_dependencies: has(PluginHook::ResolveDependencies)
                .then(|| self.clone() as Arc<dyn ResolveDependenciesHandler>),
            observe: has(PluginHook::Observe)
                .then(|| self.clone() as Arc<dyn ObserveHandler>),
        }
    }

    async fn invoke(
        &self,
        hook: PluginHook,
        request: &impl serde::Serialize,
        services: OwnedPluginServices,
        limits: &omni_plugin::Limits,
        cancellation: &dyn omni_plugin::Cancellation,
    ) -> Result<String, ProjectDiscoveryError> {
        if cancellation.is_cancelled() {
            return Err(guest("cancelled", ErrorKind::Cancelled, "cancelled"));
        }
        let request = serde_json::to_string(request).map_err(|error| {
            guest("invalid_output", ErrorKind::Internal, error.to_string())
        })?;
        let deadline = limits
            .get(LimitId::HookBatchDeadline)
            .map(Duration::from_millis)
            .unwrap_or_else(|| Duration::from_secs(5));
        let component = self
            .cache
            .get_or_compile(&self.entry)
            .map_err(|error| map_invoke(InvokeError::Runtime(error)))?;
        let response = component
            .invoke(hook, request, services, deadline)
            .await
            .map_err(map_invoke)?;
        check_output_size(&response, limits)?;
        Ok(response)
    }
}

/// Reject a normalized guest response larger than the transport byte cap before
/// the host decodes or commits it.
fn check_output_size(
    response: &str,
    limits: &omni_plugin::Limits,
) -> Result<(), ProjectDiscoveryError> {
    let max = limits.require(LimitId::MaxOutputBytes).map_err(|missing| {
        ProjectDiscoveryError {
            kind: ErrorKind::Internal,
            message: format!("missing host limit `{}`", missing.limit),
            root: None,
            path: None,
            detail: None,
            format: None,
            version: None,
        }
    })?;
    let observed = response.len() as u64;
    if observed <= max {
        return Ok(());
    }
    let detail = LimitExceededDetail {
        limit: LimitId::MaxOutputBytes,
        scope: LimitScope::Transport,
        unit: LimitUnit::Bytes,
        configured: max,
        observed,
        attempt: None,
    };
    Err(ProjectDiscoveryError {
        kind: ErrorKind::LimitExceeded,
        message: format!(
            "plugin output is {observed} bytes, over the {max}-byte limit"
        ),
        root: None,
        path: None,
        detail: Some(ErrorDetail::limit_exceeded(&detail)),
        format: None,
        version: None,
    })
}

fn guest(
    kind: &str,
    error_kind: ErrorKind,
    message: impl Into<String>,
) -> ProjectDiscoveryError {
    let _ = kind;
    ProjectDiscoveryError {
        kind: error_kind,
        message: message.into(),
        root: None,
        path: None,
        detail: None,
        format: None,
        version: None,
    }
}

fn map_invoke(error: InvokeError) -> ProjectDiscoveryError {
    match error {
        InvokeError::Runtime(runtime) => {
            let kind = match runtime {
                crate::engine::RuntimeError::Deadline => ErrorKind::Timeout,
                crate::engine::RuntimeError::Cancelled => ErrorKind::Cancelled,
                crate::engine::RuntimeError::FuelExhausted
                | crate::engine::RuntimeError::MemoryExhausted
                | crate::engine::RuntimeError::ComponentTooLarge { .. } => {
                    ErrorKind::LimitExceeded
                }
                _ => ErrorKind::Internal,
            };
            guest("runtime", kind, runtime.to_string())
        }
        InvokeError::Guest { kind, message } => {
            let mapped = match kind.as_str() {
                "malformed_input" => ErrorKind::MalformedInput,
                "unsupported_input" => ErrorKind::UnsupportedInput,
                "internal" => ErrorKind::Internal,
                _ => ErrorKind::Internal,
            };
            guest(&kind, mapped, message)
        }
    }
}

#[async_trait]
impl OnWorkspaceHandler for WasmProjectDiscovery {
    async fn on_workspace(
        &self,
        ctx: &omni_plugin::WorkspaceContext<'_>,
        req: OnWorkspaceRequest,
    ) -> Result<OnWorkspaceResult, ProjectDiscoveryError> {
        let response = self
            .invoke(
                PluginHook::OnWorkspace,
                &req,
                ctx.owned.clone().unwrap_or_default(),
                ctx.limits,
                ctx.cancellation,
            )
            .await?;
        serde_json::from_str(&response).map_err(|error| {
            guest(
                "invalid_output",
                ErrorKind::InvalidOutput,
                error.to_string(),
            )
        })
    }
}

#[async_trait]
impl FilterCandidatesHandler for WasmProjectDiscovery {
    async fn filter_candidates(
        &self,
        ctx: &CandidateContext<'_>,
        req: FilterCandidatesRequest,
    ) -> Result<FilterCandidatesResponse, ProjectDiscoveryError> {
        let response = self
            .invoke(
                PluginHook::FilterCandidates,
                &req,
                ctx.owned.clone().unwrap_or_default(),
                ctx.limits,
                ctx.cancellation,
            )
            .await?;
        serde_json::from_str(&response).map_err(|error| {
            guest(
                "invalid_output",
                ErrorKind::InvalidOutput,
                error.to_string(),
            )
        })
    }
}

#[async_trait]
impl InferProjectsHandler for WasmProjectDiscovery {
    async fn infer_projects(
        &self,
        ctx: &omni_plugin::InferenceContext<'_>,
        req: InferProjectsRequest,
    ) -> Result<InferProjectsResponse, ProjectDiscoveryError> {
        let response = self
            .invoke(
                PluginHook::InferProjects,
                &req,
                ctx.owned.clone().unwrap_or_default(),
                ctx.limits,
                ctx.cancellation,
            )
            .await?;
        serde_json::from_str(&response).map_err(|error| {
            guest(
                "invalid_output",
                ErrorKind::InvalidOutput,
                error.to_string(),
            )
        })
    }
}

#[async_trait]
impl ResolveDependenciesHandler for WasmProjectDiscovery {
    async fn resolve_dependencies(
        &self,
        ctx: &ResolutionContext<'_>,
        req: ResolveDependenciesRequest,
    ) -> Result<ResolveDependenciesResponse, ProjectDiscoveryError> {
        let response = self
            .invoke(
                PluginHook::ResolveDependencies,
                &req,
                ctx.owned.clone().unwrap_or_default(),
                ctx.limits,
                ctx.cancellation,
            )
            .await?;
        serde_json::from_str(&response).map_err(|error| {
            guest(
                "invalid_output",
                ErrorKind::InvalidOutput,
                error.to_string(),
            )
        })
    }
}

#[async_trait]
impl ObserveHandler for WasmProjectDiscovery {
    async fn observe(
        &self,
        ctx: &ObservationContext<'_>,
        req: ObserveRequest,
    ) -> Result<ObserveResponse, ProjectDiscoveryError> {
        let response = self
            .invoke(
                PluginHook::Observe,
                &req,
                ctx.owned.clone().unwrap_or_default(),
                ctx.limits,
                ctx.cancellation,
            )
            .await?;
        serde_json::from_str(&response).map_err(|error| {
            guest(
                "invalid_output",
                ErrorKind::InvalidOutput,
                error.to_string(),
            )
        })
    }
}

/// Build a host registration for a captured Wasm artifact.
pub fn registration(
    manifest: PluginManifest,
    cache: Arc<CompiledCache>,
    entry: Arc<[u8]>,
    source: omni_plugin_configurations::ArtifactSourceIdentity,
    artifact: &omni_plugin_configurations::CapturedArtifact,
) -> Result<ActivationRegistration, WasmRegistrationError> {
    if manifest.runtime != PluginRuntime::Wasm {
        return Err(WasmRegistrationError::Runtime(manifest.runtime));
    }
    let discovery = Arc::new(WasmProjectDiscovery::new(cache, entry));
    let handlers = discovery.handlers(&manifest);
    let mut registry = ModuleRegistry::new();
    registry
        .register_project_discovery_with_runtime(
            manifest.clone(),
            handlers,
            PluginRuntime::Wasm,
        )
        .map_err(|error| {
            WasmRegistrationError::Registration(error.to_string())
        })?;
    let registered = registry.project_discovery().ok_or_else(|| {
        WasmRegistrationError::Registration("no module".into())
    })?;
    let (manifest_bytes, modules, entry) = artifact.identity_inputs();
    let modules: Vec<(String, Vec<u8>)> = modules
        .map(|(path, bytes)| (path, bytes.to_vec()))
        .collect();
    let identity = ArtifactIdentity::from_captured_source(
        source,
        manifest_bytes,
        modules,
        entry,
    );
    Ok(
        ActivationRegistration::new(registered)
            .with_artifact_identity(identity),
    )
}

#[derive(Debug, thiserror::Error)]
pub enum WasmRegistrationError {
    #[error("plugin runtime is {0:?}, not Wasm")]
    Runtime(PluginRuntime),
    #[error("plugin registration failed: {0}")]
    Registration(String),
}
