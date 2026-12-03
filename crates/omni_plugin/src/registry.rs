//! Typed capability registration.

use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use omni_plugin_configurations::{
    PluginCapability, PluginHook, PluginManifest,
};

use crate::error::ProjectDiscoveryCapabilityError;
use crate::hook::{
    FilterCandidatesRequest, FilterCandidatesResponse, InferRootsRequest,
    InferRootsResponse, ObserveRequest, ObserveResponse, OnWorkspaceRequest,
    OnWorkspaceResult, ResolveDependenciesRequest, ResolveDependenciesResponse,
};
use crate::services::{
    CandidateContext, InferenceContext, ObservationContext, ResolutionContext,
    WorkspaceContext,
};

#[async_trait]
pub trait OnWorkspaceHandler: Send + Sync {
    async fn on_workspace(
        &self,
        ctx: &WorkspaceContext<'_>,
        req: OnWorkspaceRequest,
    ) -> Result<OnWorkspaceResult, ProjectDiscoveryCapabilityError>;
}

#[async_trait]
pub trait FilterCandidatesHandler: Send + Sync {
    async fn filter_candidates(
        &self,
        ctx: &CandidateContext<'_>,
        req: FilterCandidatesRequest,
    ) -> Result<FilterCandidatesResponse, ProjectDiscoveryCapabilityError>;
}

#[async_trait]
pub trait InferRootsHandler: Send + Sync {
    async fn infer_roots(
        &self,
        ctx: &InferenceContext<'_>,
        req: InferRootsRequest,
    ) -> Result<InferRootsResponse, ProjectDiscoveryCapabilityError>;
}

#[async_trait]
pub trait ResolveDependenciesHandler: Send + Sync {
    async fn resolve_dependencies(
        &self,
        ctx: &ResolutionContext<'_>,
        req: ResolveDependenciesRequest,
    ) -> Result<ResolveDependenciesResponse, ProjectDiscoveryCapabilityError>;
}

#[async_trait]
pub trait ObserveHandler: Send + Sync {
    async fn observe(
        &self,
        ctx: &ObservationContext<'_>,
        req: ObserveRequest,
    ) -> Result<ObserveResponse, ProjectDiscoveryCapabilityError>;
}

#[derive(Clone, Default)]
pub struct ProjectDiscoveryHandlers {
    pub on_workspace: Option<Arc<dyn OnWorkspaceHandler>>,
    pub filter_candidates: Option<Arc<dyn FilterCandidatesHandler>>,
    pub infer_roots: Option<Arc<dyn InferRootsHandler>>,
    pub resolve_dependencies: Option<Arc<dyn ResolveDependenciesHandler>>,
    pub observe: Option<Arc<dyn ObserveHandler>>,
}

impl ProjectDiscoveryHandlers {
    pub fn hooks(&self) -> Vec<PluginHook> {
        [
            (PluginHook::OnWorkspace, self.on_workspace.is_some()),
            (
                PluginHook::FilterCandidates,
                self.filter_candidates.is_some(),
            ),
            (PluginHook::InferRoots, self.infer_roots.is_some()),
            (
                PluginHook::ResolveDependencies,
                self.resolve_dependencies.is_some(),
            ),
            (PluginHook::Observe, self.observe.is_some()),
        ]
        .into_iter()
        .filter_map(|(hook, present)| present.then_some(hook))
        .collect()
    }

    pub fn is_empty(&self) -> bool {
        self.hooks().is_empty()
    }
}

pub struct RegisteredProjectDiscovery {
    manifest: PluginManifest,
    capability: PluginCapability,
    handlers: ProjectDiscoveryHandlers,
}

impl RegisteredProjectDiscovery {
    pub fn manifest(&self) -> &PluginManifest {
        &self.manifest
    }
    pub fn capability(&self) -> &PluginCapability {
        &self.capability
    }
    pub fn handlers(&self) -> &ProjectDiscoveryHandlers {
        &self.handlers
    }
}

#[derive(Default)]
pub struct CapabilityRegistry {
    project_discovery: Option<RegisteredProjectDiscovery>,
}

#[derive(Debug, thiserror::Error)]
pub enum RegistryError {
    #[error("a project discovery handler is already registered")]
    AlreadyRegistered,
    #[error("invalid plugin manifest: {0}")]
    Manifest(omni_plugin_configurations::ManifestValidationError),
    #[error("manifest has no project_discovery capability")]
    MissingManifestCapability,
    #[error("manifest has more than one project_discovery capability")]
    MultipleProjectDiscoveryCapabilities,
    #[error("capability `{name}` is not project_discovery")]
    NotProjectDiscovery { name: String },
    #[error("invalid API range `{value}`: {source}")]
    InvalidApiRange {
        value: String,
        source: semver::Error,
    },
    #[error("no handlers were registered")]
    EmptyHandlerSet,
    #[error("hook {0:?} is declared more than once")]
    DuplicateDeclaredHook(PluginHook),
    #[error("declared hook {0:?} has no registered handler")]
    DeclaredHookNotRegistered(PluginHook),
    #[error("registered hook {0:?} was not declared")]
    RegisteredHookNotDeclared(PluginHook),
    #[error("invalid participation: {reason}")]
    InvalidParticipation { reason: String },
    #[error("unsupported plugin runtime: {runtime:?}")]
    UnsupportedRuntime {
        runtime: omni_plugin_configurations::PluginRuntime,
    },
}

impl CapabilityRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register_project_discovery(
        &mut self,
        manifest: PluginManifest,
        handlers: ProjectDiscoveryHandlers,
    ) -> Result<(), RegistryError> {
        if self.project_discovery.is_some() {
            return Err(RegistryError::AlreadyRegistered);
        }
        manifest.validate().map_err(RegistryError::Manifest)?;
        if manifest.runtime != omni_plugin_configurations::PluginRuntime::Native
        {
            return Err(RegistryError::UnsupportedRuntime {
                runtime: manifest.runtime,
            });
        }
        let mut found = manifest
            .capabilities
            .iter()
            .filter(|c| c.name == "project_discovery");
        let Some(capability) = found.next().cloned() else {
            return Err(RegistryError::MissingManifestCapability);
        };
        if found.next().is_some() {
            return Err(RegistryError::MultipleProjectDiscoveryCapabilities);
        }
        if handlers.is_empty() {
            return Err(RegistryError::EmptyHandlerSet);
        }
        semver::VersionReq::parse(&capability.api).map_err(|source| {
            RegistryError::InvalidApiRange {
                value: capability.api.clone(),
                source,
            }
        })?;
        let declared: HashSet<PluginHook> =
            capability.hooks.iter().copied().collect();
        if declared.len() != capability.hooks.len() {
            for hook in &capability.hooks {
                if capability.hooks.iter().filter(|h| *h == hook).count() > 1 {
                    return Err(RegistryError::DuplicateDeclaredHook(*hook));
                }
            }
        }
        let registered = handlers.hooks();
        for hook in [
            PluginHook::OnWorkspace,
            PluginHook::FilterCandidates,
            PluginHook::InferRoots,
            PluginHook::ResolveDependencies,
            PluginHook::Observe,
        ] {
            if declared.contains(&hook) && !registered.contains(&hook) {
                return Err(RegistryError::DeclaredHookNotRegistered(hook));
            }
            if registered.contains(&hook) && !declared.contains(&hook) {
                return Err(RegistryError::RegisteredHookNotDeclared(hook));
            }
        }
        if declared.contains(&PluginHook::ResolveDependencies)
            && !declared.contains(&PluginHook::InferRoots)
        {
            let valid = capability.participation.as_ref().is_some_and(|p| {
                p.mode
                    == omni_plugin_configurations::ParticipationMode::ResolutionOnly
                    && p.roots.is_some()
            });
            if !valid {
                return Err(RegistryError::InvalidParticipation {
                    reason:
                        "resolve_dependencies without infer_roots requires \
                             resolution_only participation with roots"
                            .into(),
                });
            }
        }
        if let Some(participation) = &capability.participation
            && participation.mode
                == omni_plugin_configurations::ParticipationMode::ResolutionOnly
            && (!declared.contains(&PluginHook::ResolveDependencies)
                || declared.contains(&PluginHook::InferRoots)
                || participation.roots.is_none())
        {
            return Err(RegistryError::InvalidParticipation {
                reason: "invalid resolution_only participation".into(),
            });
        }
        self.project_discovery = Some(RegisteredProjectDiscovery {
            manifest,
            capability,
            handlers,
        });
        Ok(())
    }

    pub fn project_discovery(&self) -> Option<&RegisteredProjectDiscovery> {
        self.project_discovery.as_ref()
    }
}
